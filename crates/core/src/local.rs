//! Notes kept only on this device until the user signs in.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use api_types::{NewEntry, UpdateEntry};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::offline::{read_audio, read_json, replace_file, write_json};
use crate::{
    EntryAudio, EntryAudioEdit, EntryDraft, EntryPhoto, EntryPhotoEdit, FieldlogError, LogEntry, OfflineError,
    OfflineStore, PendingSave, parse_entry_id,
};

static ACCESS: Mutex<()> = Mutex::new(());

/// A device-only notebook with the same note operations as [`crate::FieldlogClient`].
///
/// Apps use it as the backend for local-only mode, so the same list, editor, and offline queue work
/// without an account.
/// Notes stay in an app-private directory and are never sent anywhere
/// until [`Self::confirm_transfer`] records a choice to move them to a signed-in account.
/// Failures use [`FieldlogError`] like a backend:
/// a missing note is a `404` server error and unavailable storage is a `500` server error.
#[derive(uniffi::Object)]
pub struct LocalNotebook {
    directory: PathBuf,
    local_store: Arc<OfflineStore>,
}

/// A saved note. Each of its photos is a JPEG file named after the photo's ID,
/// and its audio clip an M4A file named after the clip's ID.
#[derive(Serialize, Deserialize)]
struct StoredNote {
    #[serde(flatten)]
    entry: LogEntry,
}

#[derive(Default, Serialize, Deserialize)]
struct Transfers {
    destinations: BTreeMap<String, Vec<SelectedNote>>,
}

#[derive(Serialize, Deserialize)]
struct SelectedNote {
    /// Destination mutation identity allocated at confirmation and reused across interruptions.
    request_id: Uuid,
    /// Local note identifier selected for transfer.
    id: String,
    /// Revision of the local note snapshot at transfer selection time.
    revision: u64,
    /// Timestamp when the local note was originally created.
    created_at: SystemTime,
}

#[uniffi::export]
impl LocalNotebook {
    /// Open the device-only notebook in a private application directory.
    ///
    /// # Errors
    /// Returns [`OfflineError::Storage`] if the directory cannot be created.
    #[uniffi::constructor]
    pub fn new(directory: &str) -> Result<Arc<Self>, OfflineError> {
        let local_store = OfflineStore::new_local(directory)?;
        let directory = Path::new(directory).join("local-notes-v1");
        let _access = lock()?;
        fs::create_dir_all(&directory).map_err(|_| OfflineError::Storage)?;
        let notebook = Self { directory, local_store };
        notebook.clean_photos()?;
        Ok(Arc::new(notebook))
    }

    /// List notes, newest first.
    ///
    /// # Errors
    /// Returns a server error if local storage cannot be read.
    pub fn list_entries(&self) -> Result<Vec<LogEntry>, FieldlogError> {
        let _access = lock().map_err(|_| storage_error())?;
        let mut entries: Vec<LogEntry> = self.entries()?.into_iter().map(|note| note.entry).collect();
        crate::sort_newest_first(&mut entries);
        Ok(entries)
    }

    /// Create a note with normalized JPEGs in display order and an optional audio clip.
    /// Repeating a request ID returns the note it already created.
    ///
    /// # Errors
    /// Returns [`FieldlogError::InvalidInput`] for an invalid draft, request ID, JPEG, or clip, or too many photos,
    /// or a server error if local storage fails.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "UniFFI lowers byte array lists as an owned value"
    )]
    pub fn save_entry_with_media(
        &self,
        draft: EntryDraft,
        request_id: &str,
        jpegs: Vec<Vec<u8>>,
        audio: Option<Vec<u8>>,
    ) -> Result<LogEntry, FieldlogError> {
        let _access = lock().map_err(|_| storage_error())?;
        self.create(draft, request_id, &jpegs, audio.as_deref())
    }
}

impl LocalNotebook {
    /// Replay a queued delete. A missing note counts as deleted, and a changed one is a conflict.
    pub(crate) fn send_queued_delete(&self, upload: &crate::offline::QueuedUpload) -> Result<(), FieldlogError> {
        let Some(entry_id) = upload.entry_id.map(|id| id.to_string()) else {
            return Err(missing());
        };
        // One lock covers the revision check and the removal, so an edit cannot land between them.
        let _access = lock().map_err(|_| storage_error())?;
        let entries = self.entries()?;
        match entries
            .iter()
            .find(|entry| entry.id == entry_id)
            .map(|entry| entry.revision)
        {
            None => Ok(()),
            Some(revision) if upload.base_revision.is_some_and(|base| base != revision) => {
                Err(FieldlogError::Conflict {
                    detail: "The local note changed since this delete was queued.".into(),
                })
            }
            Some(_) => self.remove_entry(entries, &entry_id),
        }
    }

    pub(crate) fn send_queued_upload(&self, upload: &crate::offline::QueuedUpload) -> Result<LogEntry, FieldlogError> {
        let _access = lock().map_err(|_| storage_error())?;
        let photo = upload.photo_edit().map_err(|_| storage_error())?;
        let audio = upload.audio_edit().map_err(|_| storage_error())?;
        if let Some(entry_id) = upload.entry_id {
            self.update(
                &entry_id.to_string(),
                upload.draft.clone(),
                photo,
                &audio,
                upload.base_revision,
                true,
            )
        } else {
            self.create(
                upload.draft.clone(),
                &upload.request_id.to_string(),
                &created_photos(photo)?,
                created_audio(&audio)?,
            )
        }
    }

    fn create(
        &self,
        draft: EntryDraft,
        request_id: &str,
        jpegs: &[Vec<u8>],
        audio: Option<&[u8]>,
    ) -> Result<LogEntry, FieldlogError> {
        let id = parse_entry_id(request_id)?;
        let observed_at = draft.observed_at.or_else(|| crate::submission_time(id));
        let content = NewEntry::try_from(draft)?.normalized()?;
        EntryPhotoEdit::check_photos(0, jpegs)?;
        let duration_ms = audio.map(crate::upload::validate_upload_audio).transpose()?;
        let mut entries = self.entries()?;
        if let Some(existing) = entries.iter().find(|entry| entry.id == id.to_string()) {
            return Ok(existing.entry.clone());
        }
        let photos = jpegs
            .iter()
            .map(|jpeg| self.stage_photo(jpeg))
            .collect::<Result<Vec<_>, _>>()?;
        let audio = audio
            .zip(duration_ms)
            .map(|(clip, duration_ms)| self.stage_audio(clip, duration_ms))
            .transpose()?;
        let entry = LogEntry {
            id: id.to_string(),
            revision: 1,
            title: content.title,
            note: content.note,
            created_at: observed_at.unwrap_or_else(SystemTime::now),
            observed_at: None,
            location: content.location.map(Into::into),
            photos,
            tags: content.tags,
            audio,
        };
        entries.push(StoredNote { entry: entry.clone() });
        self.write_entries(&entries)?;
        Ok(entry)
    }
}

#[uniffi::export]
impl LocalNotebook {
    /// Replace a note's content and change its photos and audio clip.
    /// See [`crate::FieldlogClient::update_entry_with_media`] for `base_revision`.
    ///
    /// # Errors
    /// Returns [`FieldlogError::InvalidInput`] for invalid input, a `404` server error for a missing note,
    /// [`FieldlogError::Conflict`] for a stale revision, or a server error if local storage fails.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "UniFFI lowers enums with byte arrays as an owned value"
    )]
    pub fn update_entry_with_media(
        &self,
        id: &str,
        draft: EntryDraft,
        photo: EntryPhotoEdit,
        audio: EntryAudioEdit,
        base_revision: Option<u64>,
    ) -> Result<LogEntry, FieldlogError> {
        let _access = lock().map_err(|_| storage_error())?;
        self.update(id, draft, photo, &audio, base_revision, false)
    }
}

impl LocalNotebook {
    fn update(
        &self,
        id: &str,
        draft: EntryDraft,
        photo: EntryPhotoEdit,
        audio: &EntryAudioEdit,
        base_revision: Option<u64>,
        recovering: bool,
    ) -> Result<LogEntry, FieldlogError> {
        let id = parse_entry_id(id)?;
        let content = UpdateEntry::try_from(draft)?.normalized()?;
        let request = photo.into_request()?;
        let duration_ms = audio.clip().map(crate::upload::validate_upload_audio).transpose()?;
        let mut entries = self.entries()?;
        let entry = entries
            .iter_mut()
            .find(|entry| entry.id == id.to_string())
            .ok_or_else(missing)?;
        // Local replay may have committed before its queue removal. Recognize only the exact submitted state.
        if recovering
            && base_revision.is_none_or(|base| base.checked_add(1) == Some(entry.revision))
            && entry.title == content.title
            && entry.note == content.note
            && entry.location == content.location.map(Into::into)
            && entry.tags == content.tags
            && self.shows_photos(entry, &request)
            && self.shows_audio(entry, audio)
        {
            return Ok(entry.clone());
        }
        if base_revision.is_some_and(|base| base != entry.revision) {
            return Err(FieldlogError::Conflict {
                detail: "The local note changed since this edit started.".into(),
            });
        }
        let mut removed = Vec::new();
        if let Some(keep) = &request.keep_photo_ids {
            let mut kept = Vec::with_capacity(keep.len().saturating_add(request.add.len()));
            for id in keep {
                let photo = entry
                    .photos
                    .iter()
                    .find(|photo| photo.id == id.to_string())
                    .ok_or_else(|| FieldlogError::InvalidInput {
                        detail: "The note has no photo with this ID.".into(),
                    })?;
                kept.push(photo.clone());
            }
            removed = entry
                .photos
                .iter()
                .filter(|photo| !kept.contains(photo))
                .filter_map(|photo| Uuid::parse_str(&photo.id).ok())
                .collect();
            entry.photos = kept;
        }
        if entry.photos.len().saturating_add(request.add.len()) > api_types::MAX_PHOTOS_PER_ENTRY {
            return Err(api_types::ValidationError::InvalidPhotoList.into());
        }
        for jpeg in &request.add {
            let staged = self.stage_photo(jpeg)?;
            entry.photos.push(staged);
        }
        let removed_audio = if audio.keep_audio().is_some() {
            entry.audio.take().and_then(|old| Uuid::parse_str(&old.id).ok())
        } else {
            None
        };
        if let Some((clip, duration_ms)) = audio.clip().zip(duration_ms) {
            entry.audio = Some(self.stage_audio(clip, duration_ms)?);
        }
        entry.title = content.title;
        entry.note = content.note;
        entry.location = content.location.map(Into::into);
        entry.tags = content.tags;
        // A local note's creation time is its field time.
        if let Some(observed_at) = content.observed_at {
            entry.created_at = SystemTime::try_from(observed_at).map_err(|_| storage_error())?;
        }
        entry.revision = entry.revision.saturating_add(1);
        let updated = entry.clone();
        self.write_entries(&entries)?;
        for id in removed {
            let _ = self.remove_photo(id);
        }
        if let Some(id) = removed_audio {
            let _ = self.remove_audio(id);
        }
        Ok(updated)
    }

    /// Whether a note already shows exactly the audio clip an edit asks for.
    fn shows_audio(&self, entry: &LogEntry, audio: &EntryAudioEdit) -> bool {
        match (audio, &entry.audio) {
            (EntryAudioEdit::Keep, _) | (EntryAudioEdit::Remove, None) => true,
            (EntryAudioEdit::Replace { clip }, Some(saved)) => Uuid::parse_str(&saved.id)
                .is_ok_and(|id| read_audio(&self.audio_path(id)).is_ok_and(|bytes| bytes == *clip)),
            (EntryAudioEdit::Remove, Some(_)) | (EntryAudioEdit::Replace { .. }, None) => false,
        }
    }

    /// Whether a note already shows exactly the photos an edit asks for.
    fn shows_photos(&self, entry: &LogEntry, request: &crate::types::PhotoRequest) -> bool {
        let kept = request.keep_photo_ids.as_ref().map_or(entry.photos.len(), Vec::len);
        let kept_match = request.keep_photo_ids.as_ref().is_none_or(|keep| {
            keep.iter()
                .zip(&entry.photos)
                .all(|(id, photo)| photo.id == id.to_string())
        });
        kept_match
            && entry.photos.len() == kept.saturating_add(request.add.len())
            && entry.photos.iter().skip(kept).zip(&request.add).all(|(photo, jpeg)| {
                Uuid::parse_str(&photo.id)
                    .is_ok_and(|id| crate::offline::read_photo(&self.photo_path(id)).is_ok_and(|bytes| bytes == *jpeg))
            })
    }
}

#[uniffi::export]
impl LocalNotebook {
    /// Read one of a note's JPEGs.
    ///
    /// # Errors
    /// Returns a `404` server error if the note or photo is missing,
    /// or a server error if local storage fails.
    pub fn entry_photo(&self, entry_id: &str, photo_id: &str) -> Result<Vec<u8>, FieldlogError> {
        let entry_id = parse_entry_id(entry_id)?;
        let photo_id = parse_entry_id(photo_id)?;
        let _access = lock().map_err(|_| storage_error())?;
        let found = self
            .entries()?
            .into_iter()
            .find(|entry| entry.id == entry_id.to_string())
            .is_some_and(|entry| entry.photos.iter().any(|photo| photo.id == photo_id.to_string()));
        if !found {
            return Err(missing());
        }
        crate::offline::read_photo(&self.photo_path(photo_id)).map_err(|_| storage_error())
    }

    /// Read a note's audio clip.
    ///
    /// # Errors
    /// Returns a `404` server error if the note or clip is missing,
    /// or a server error if local storage fails.
    pub fn entry_audio(&self, entry_id: &str, audio_id: &str) -> Result<Vec<u8>, FieldlogError> {
        let entry_id = parse_entry_id(entry_id)?;
        let audio_id = parse_entry_id(audio_id)?;
        let _access = lock().map_err(|_| storage_error())?;
        let found = self
            .entries()?
            .into_iter()
            .find(|entry| entry.id == entry_id.to_string())
            .is_some_and(|entry| {
                entry
                    .audio
                    .as_ref()
                    .is_some_and(|audio| audio.id == audio_id.to_string())
            });
        if !found {
            return Err(missing());
        }
        read_audio(&self.audio_path(audio_id)).map_err(|_| storage_error())
    }

    /// Delete a note, its photos, and its audio clip.
    ///
    /// # Errors
    /// Returns a `404` server error if the note is missing, or a server error if local storage fails.
    pub fn delete_entry(&self, id: &str) -> Result<(), FieldlogError> {
        let id = parse_entry_id(id)?.to_string();
        let _access = lock().map_err(|_| storage_error())?;
        self.remove_entry(self.entries()?, &id)
    }

    /// Confirm the choice to move currently saved, unreserved notes to this signed-in account.
    /// Applies submitted local writes first, leaves unfinished drafts alone, and queues the first batch.
    /// Returns the number of source notes moved, not the total selected.
    ///
    /// # Errors
    /// Returns [`OfflineError`] for a non-account destination, an unresolved local write, or a storage failure.
    #[expect(clippy::needless_pass_by_value, reason = "UniFFI passes object handles by value")]
    pub fn confirm_transfer(&self, store: Arc<OfflineStore>) -> Result<u32, OfflineError> {
        let key = store.account_key.as_ref().ok_or(OfflineError::InvalidInput)?;
        let _access = lock()?;
        store.ensure_available()?;
        self.reconcile_local()?;
        let mut transfers: Transfers = read_json(&self.transfer_path())?;
        let mut entries: Vec<StoredNote> = read_json(&self.entries_path())?;
        entries.sort_by_key(|note| note.created_at);
        let selected: Vec<_> = entries
            .into_iter()
            .filter(|note| !transfers.destinations.values().flatten().any(|item| item.id == note.id))
            .map(|entry| SelectedNote {
                request_id: Uuid::now_v7(),
                id: entry.id.clone(),
                revision: entry.revision,
                created_at: entry.created_at,
            })
            .collect();
        transfers.destinations.entry(key.clone()).or_default().extend(selected);
        write_json(&self.transfer_path(), &transfers)?;
        self.resume(&store, transfers, key)
    }

    /// Resume only notes already selected for this backend and account, stopping when its queue is full.
    /// Returns zero when no matching transfer exists. It never selects more notes or consumes an editor draft.
    ///
    /// # Errors
    /// Returns [`OfflineError`] if either store cannot be read or updated.
    #[expect(clippy::needless_pass_by_value, reason = "UniFFI passes object handles by value")]
    pub fn move_to(&self, store: Arc<OfflineStore>) -> Result<u32, OfflineError> {
        let Some(key) = &store.account_key else { return Ok(0) };
        let _access = lock()?;
        let transfers: Transfers = read_json(&self.transfer_path())?;
        if !transfers.destinations.contains_key(key) {
            return Ok(0);
        }
        // A local edit submitted between batches must survive instead of being stranded without its source.
        self.reconcile_local()?;
        self.resume(&store, transfers, key)
    }

    /// Release the notes still waiting to move to this store's account, for example when the user signs out.
    ///
    /// Released notes stay on this device and another account can take them.
    /// Notes already queued in the account's store stay there.
    ///
    /// # Errors
    /// Returns [`OfflineError`] if the transfer record cannot be read or updated.
    #[expect(clippy::needless_pass_by_value, reason = "UniFFI passes object handles by value")]
    pub fn release_transfer(&self, store: Arc<OfflineStore>) -> Result<(), OfflineError> {
        let Some(key) = &store.account_key else { return Ok(()) };
        let _access = lock()?;
        let mut transfers: Transfers = read_json(&self.transfer_path())?;
        if transfers.destinations.remove(key).is_some() {
            write_json(&self.transfer_path(), &transfers)?;
        }
        Ok(())
    }
}

impl LocalNotebook {
    fn transfer_path(&self) -> PathBuf {
        self.directory.join("transfers.json")
    }

    fn reconcile_local(&self) -> Result<(), OfflineError> {
        for row in self.local_store.pending_metadata()? {
            let save = self
                .local_store
                .pending_save(&row.request_id)?
                .ok_or(OfflineError::Storage)?;
            if let Some(id) = save.entry_id {
                self.update(&id, save.draft, save.photo, &save.audio, save.base_revision, true)
            } else {
                created_photos(save.photo)
                    .and_then(|jpegs| self.create(save.draft, &save.request_id, &jpegs, created_audio(&save.audio)?))
            }
            .map_err(|error| match error {
                FieldlogError::Server { status: 500, .. } => OfflineError::Storage,
                _ => OfflineError::InvalidInput,
            })?;
            self.local_store.remove_pending(&save.request_id)?;
        }
        Ok(())
    }

    fn resume(&self, store: &OfflineStore, mut transfers: Transfers, key: &str) -> Result<u32, OfflineError> {
        let Some(selection) = transfers.destinations.remove(key) else {
            return Ok(0);
        };
        // Invalidate before changing the source so interruption cannot leave moved notes visible offline.
        self.local_store.cache_entries(Vec::new())?;
        let mut entries: Vec<StoredNote> = read_json(&self.entries_path())?;
        let mut moved = 0_u32;
        let mut remaining = selection.into_iter().peekable();
        while let Some(selected) = remaining.peek() {
            let Some(entry) = entries.iter().find(|note| {
                note.id == selected.id && note.revision == selected.revision && note.created_at == selected.created_at
            }) else {
                // Deleted or edited since confirmation. Never import the replacement implicitly.
                store.finish_import(selected.request_id)?;
                remaining.next();
                continue;
            };
            let photos = photo_ids(entry);
            let photo_paths: Vec<PathBuf> = photos.iter().map(|id| self.photo_path(*id)).collect();
            let audio = audio_id(entry);
            let audio_path = audio.map(|id| self.audio_path(id));
            let save = PendingSave {
                request_id: selected.request_id.to_string(),
                entry_id: None,
                draft: EntryDraft {
                    observed_at: Some(entry.created_at),
                    title: entry.title.clone(),
                    note: entry.note.clone(),
                    location: entry.location,
                    tags: entry.tags.clone(),
                },
                photo: EntryPhotoEdit::Keep,
                audio: EntryAudioEdit::Keep,
                base_revision: None,
                is_delete: false,
            };
            match store.queue_import_with_media_files(save, &photo_paths, audio_path.as_deref()) {
                Ok(()) => {}
                Err(OfflineError::QueueFull) => break,
                Err(error) => return Err(error),
            }
            entries.retain(|note| note.id != selected.id);
            write_json(&self.entries_path(), &entries)?;
            for id in photos {
                self.remove_photo(id)?;
            }
            if let Some(id) = audio {
                self.remove_audio(id)?;
            }
            store.finish_import(selected.request_id)?;
            remaining.next();
            moved = moved.saturating_add(1);
        }
        if remaining.peek().is_some() {
            transfers.destinations.insert(key.to_owned(), remaining.collect());
        }
        write_json(&self.transfer_path(), &transfers)?;
        Ok(moved)
    }

    /// Remove one note from `entries`, save the rest, and drop the note's draft and media files.
    /// The caller holds the notebook lock and passes the notes it read under it.
    fn remove_entry(&self, mut entries: Vec<StoredNote>, id: &str) -> Result<(), FieldlogError> {
        let index = entries.iter().position(|entry| entry.id == id).ok_or_else(missing)?;
        let removed = entries.remove(index);
        self.write_entries(&entries)?;
        self.local_store
            .remove_draft(Some(id.to_owned()))
            .map_err(|_| storage_error())?;
        for id in photo_ids(&removed) {
            let _ = self.remove_photo(id);
        }
        if let Some(id) = audio_id(&removed) {
            let _ = self.remove_audio(id);
        }
        Ok(())
    }

    fn remove_photo(&self, id: Uuid) -> Result<(), OfflineError> {
        remove_if_present(&self.photo_path(id))
    }

    fn remove_audio(&self, id: Uuid) -> Result<(), OfflineError> {
        remove_if_present(&self.audio_path(id))
    }
}

impl LocalNotebook {
    fn entries(&self) -> Result<Vec<StoredNote>, FieldlogError> {
        read_json(&self.entries_path()).map_err(|_| storage_error())
    }

    fn write_entries(&self, entries: &Vec<StoredNote>) -> Result<(), FieldlogError> {
        write_json(&self.entries_path(), entries).map_err(|_| storage_error())
    }

    fn clean_photos(&self) -> Result<(), OfflineError> {
        let entries: Vec<StoredNote> = read_json(&self.entries_path())?;
        clean_orphans(&self.directory, &entries)
    }

    fn stage_photo(&self, jpeg: &[u8]) -> Result<EntryPhoto, FieldlogError> {
        let id = Uuid::now_v7();
        replace_file(&self.photo_path(id), |file| std::io::Write::write_all(file, jpeg))
            .map_err(|_| storage_error())?;
        Ok(EntryPhoto {
            id: id.to_string(),
            byte_size: u32::try_from(jpeg.len()).unwrap_or(u32::MAX),
        })
    }

    fn stage_audio(&self, clip: &[u8], duration_ms: u32) -> Result<EntryAudio, FieldlogError> {
        let id = Uuid::now_v7();
        replace_file(&self.audio_path(id), |file| std::io::Write::write_all(file, clip))
            .map_err(|_| storage_error())?;
        Ok(EntryAudio {
            id: id.to_string(),
            byte_size: u32::try_from(clip.len()).unwrap_or(u32::MAX),
            duration_ms,
        })
    }

    fn entries_path(&self) -> PathBuf {
        self.directory.join("entries.json")
    }

    fn photo_path(&self, id: Uuid) -> PathBuf {
        self.directory.join(format!("{id}.jpeg"))
    }

    fn audio_path(&self, id: Uuid) -> PathBuf {
        self.directory.join(format!("{id}.m4a"))
    }
}

impl std::ops::Deref for StoredNote {
    type Target = LogEntry;
    fn deref(&self) -> &LogEntry {
        &self.entry
    }
}

impl std::ops::DerefMut for StoredNote {
    fn deref_mut(&mut self) -> &mut LogEntry {
        &mut self.entry
    }
}

/// Remove only the unfinished transfer explicitly assigned to this destination.
/// Unselected guest notes and unrelated destinations remain untouched.
pub fn purge_transfer(root: &Path, key: &str) -> Result<(), OfflineError> {
    let _access = lock()?;
    let directory = root.join("local-notes-v1");
    let path = directory.join("transfers.json");
    let mut transfers: Transfers = read_json(&path)?;
    let Some(selection) = transfers.destinations.remove(key) else {
        return Ok(());
    };
    let entries_path = directory.join("entries.json");
    let mut entries: Vec<StoredNote> = read_json(&entries_path)?;
    for item in selection {
        if let Some(entry) = entries.iter().find(|entry| entry.id == item.id)
            && (entry.revision != item.revision || entry.created_at != item.created_at)
        {
            continue;
        }
        entries.retain(|entry| entry.id != item.id);
    }
    write_json(&entries_path, &entries)?;
    clean_orphans(&directory, &entries)?;
    write_json(&path, &transfers)
}

fn clean_orphans(directory: &Path, entries: &[StoredNote]) -> Result<(), OfflineError> {
    // A damaged or incompatible manifest is not authority to unlink photos or clips.
    if entries.iter().any(|note| {
        note.photos
            .iter()
            .map(|photo| &photo.id)
            .chain(note.audio.iter().map(|audio| &audio.id))
            .any(|id| Uuid::parse_str(id).is_err())
    }) {
        return Err(OfflineError::Storage);
    }
    let live: std::collections::BTreeSet<_> = entries
        .iter()
        .flat_map(|note| photo_ids(note).into_iter().chain(audio_id(note)))
        .collect();
    for file in fs::read_dir(directory).map_err(|_| OfflineError::Storage)? {
        let path = file.map_err(|_| OfflineError::Storage)?.path();
        if crate::offline::is_staged(&path)
            || path.extension().is_some_and(|ext| ext == "jpeg" || ext == "m4a")
                && path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .is_some_and(|id| !live.contains(&id))
        {
            fs::remove_file(path).map_err(|_| OfflineError::Storage)?;
        }
    }
    Ok(())
}

/// The file IDs of a note's photos.
fn photo_ids(note: &LogEntry) -> Vec<Uuid> {
    note.photos
        .iter()
        .filter_map(|photo| Uuid::parse_str(&photo.id).ok())
        .collect()
}

/// The file ID of a note's audio clip, if it has one.
fn audio_id(note: &LogEntry) -> Option<Uuid> {
    note.audio.as_ref().and_then(|audio| Uuid::parse_str(&audio.id).ok())
}

/// Delete a file, treating one that is already gone as deleted.
fn remove_if_present(path: &Path) -> Result<(), OfflineError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(OfflineError::Storage),
    }
}

/// The clip a create adds. A new note has no clip to remove.
fn created_audio(audio: &EntryAudioEdit) -> Result<Option<&[u8]>, FieldlogError> {
    match audio {
        EntryAudioEdit::Keep => Ok(None),
        EntryAudioEdit::Replace { clip } => Ok(Some(clip)),
        EntryAudioEdit::Remove => Err(FieldlogError::InvalidInput {
            detail: "A new note has no audio clip to remove.".into(),
        }),
    }
}

/// The JPEGs a create adds. A new note has no photos to keep.
fn created_photos(photo: EntryPhotoEdit) -> Result<Vec<Vec<u8>>, FieldlogError> {
    match photo {
        EntryPhotoEdit::Keep => Ok(Vec::new()),
        EntryPhotoEdit::Change { keep_photo_ids, add } if keep_photo_ids.is_empty() => Ok(add),
        EntryPhotoEdit::Change { .. } => Err(FieldlogError::InvalidInput {
            detail: "A new note has no photos to keep.".into(),
        }),
    }
}

fn lock() -> Result<MutexGuard<'static, ()>, OfflineError> {
    ACCESS.lock().map_err(|_| OfflineError::Storage)
}

fn missing() -> FieldlogError {
    FieldlogError::Server {
        status: 404,
        detail: "The note is not on this device.".into(),
        request_id: None,
    }
}

fn storage_error() -> FieldlogError {
    FieldlogError::Server {
        status: 500,
        detail: "Local notes are unavailable on this device.".into(),
        request_id: None,
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use crate::{EntryLocation, new_entry_id};

    use super::*;

    // Account queues in these tests hold this many saves, so a transfer needs more than one batch.
    const TRANSFER_BATCH: usize = 16;

    const JPEG: &[u8] = include_bytes!("../../../backend/tests/fixtures/photos/red.jpg");

    const CLIP: &[u8] = include_bytes!("../../api-types/tests/fixtures/audio/two-seconds.m4a");

    #[test]
    fn notes_round_trip_with_photos_revisions_and_idempotent_creates() {
        let directory = tempfile::tempdir().unwrap();
        let notebook = LocalNotebook::new(directory.path().to_str().unwrap()).unwrap();
        let request_id = new_entry_id();
        let created = notebook
            .save_entry_with_media(draft("First"), &request_id, vec![JPEG.to_vec()], None)
            .unwrap();
        assert_eq!(created.id, request_id);
        assert_eq!(created.photos.len(), 1);
        assert_eq!(
            notebook
                .save_entry_with_media(draft("Repeated"), &request_id, Vec::new(), None)
                .unwrap(),
            created
        );
        assert_eq!(notebook.entry_photo(&created.id, &created.photos[0].id).unwrap(), JPEG);

        let updated = notebook
            .update_entry_with_media(
                &created.id,
                draft("Edited"),
                EntryPhotoEdit::Change {
                    keep_photo_ids: Vec::new(),
                    add: Vec::new(),
                },
                EntryAudioEdit::Keep,
                Some(1),
            )
            .unwrap();
        assert_eq!(
            (updated.title.as_str(), updated.revision, !updated.photos.is_empty()),
            ("Edited", 2, false)
        );
        assert!(matches!(
            notebook.update_entry_with_media(
                &created.id,
                draft("Stale"),
                EntryPhotoEdit::Keep,
                EntryAudioEdit::Keep,
                Some(1)
            ),
            Err(FieldlogError::Conflict { .. })
        ));
        assert!(matches!(
            notebook.entry_photo(&created.id, &created.photos[0].id),
            Err(FieldlogError::Server { status: 404, .. })
        ));
        assert!(matches!(
            notebook.save_entry_with_media(draft(" "), &new_entry_id(), Vec::new(), None),
            Err(FieldlogError::InvalidInput { .. })
        ));

        let reopened = LocalNotebook::new(directory.path().to_str().unwrap()).unwrap();
        reopened
            .local_store
            .save_draft(crate::LocalDraft {
                entry_id: Some(created.id.clone()),
                title: "Kept draft".into(),
                note: String::new(),
                remove_location: false,
                keep_photo_ids: None,
                base_revision: Some(1),
                tags: Vec::new(),
                remove_audio: false,
            })
            .unwrap();
        assert_eq!(reopened.list_entries().unwrap(), vec![updated]);
        reopened.delete_entry(&created.id).unwrap();
        assert!(reopened.local_store.draft(Some(created.id.clone())).unwrap().is_none());
        assert_eq!(reopened.list_entries().unwrap(), Vec::<LogEntry>::new());
        assert!(matches!(
            reopened.delete_entry(&created.id),
            Err(FieldlogError::Server { status: 404, .. })
        ));
    }

    #[test]
    fn released_transfers_let_the_next_account_take_the_remaining_notes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let notebook = LocalNotebook::new(path).unwrap();
        let alice = OfflineStore::new_for_account(path, "https://example.org", "alice").unwrap();
        let bob = OfflineStore::new_for_account(path, "https://example.org", "bob").unwrap();
        alice.limit_pending(TRANSFER_BATCH);
        bob.limit_pending(TRANSFER_BATCH);
        for _ in 0..=TRANSFER_BATCH {
            notebook
                .save_entry_with_media(draft("Note"), &new_entry_id(), Vec::new(), None)
                .unwrap();
        }
        assert_eq!(
            notebook.confirm_transfer(alice.clone()).unwrap(),
            u32::try_from(TRANSFER_BATCH).unwrap()
        );
        assert_eq!(notebook.confirm_transfer(bob.clone()).unwrap(), 0);

        notebook.release_transfer(alice.clone()).unwrap();
        assert_eq!(notebook.move_to(alice.clone()).unwrap(), 0);
        assert_eq!(notebook.confirm_transfer(bob.clone()).unwrap(), 1);
        assert_eq!(alice.pending_saves().unwrap().len(), TRANSFER_BATCH);
        assert_eq!(bob.pending_saves().unwrap().len(), 1);
        assert_eq!(notebook.list_entries().unwrap(), Vec::<LogEntry>::new());
    }

    #[test]
    fn confirmed_photo_batch_resumes_only_for_the_selected_account_and_backend() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let notebook = LocalNotebook::new(path).unwrap();
        let account = OfflineStore::new_for_account(path, "https://example.org", "alice").unwrap();
        account.limit_pending(TRANSFER_BATCH);
        let other = OfflineStore::new_for_account(path, "https://example.org", "bob").unwrap();
        let other_backend = OfflineStore::new_for_account(path, "https://other.org", "alice").unwrap();
        let unfinished = crate::LocalDraft {
            entry_id: None,
            title: "Still typing".into(),
            note: String::new(),
            remove_location: false,
            keep_photo_ids: None,
            base_revision: None,
            tags: Vec::new(),
            remove_audio: false,
        };
        account.save_draft(unfinished.clone()).unwrap();
        let ids: Vec<_> = (0..=TRANSFER_BATCH)
            .map(|_| {
                notebook
                    .save_entry_with_media(draft("Photo"), &new_entry_id(), vec![JPEG.to_vec()], None)
                    .unwrap()
                    .id
            })
            .collect();
        notebook
            .local_store
            .cache_entries(notebook.list_entries().unwrap())
            .unwrap();
        assert_eq!(notebook.move_to(account.clone()).unwrap(), 0);
        assert_eq!(
            notebook.confirm_transfer(account.clone()).unwrap(),
            u32::try_from(TRANSFER_BATCH).unwrap()
        );
        assert_eq!(notebook.local_store.cached_entries().unwrap(), Vec::<LogEntry>::new());
        let first = account.pending_saves().unwrap();
        assert_eq!(first.len(), TRANSFER_BATCH);
        let mut received = Vec::new();
        for save in first {
            assert_eq!(
                save.photo,
                EntryPhotoEdit::Change {
                    keep_photo_ids: Vec::new(),
                    add: vec![JPEG.to_vec()]
                }
            );
            account.remove_pending(&save.request_id).unwrap();
            received.push(save.request_id);
        }
        let transfers: Transfers = read_json(&notebook.transfer_path()).unwrap();
        let reserved_key = transfers.destinations[account.account_key.as_ref().unwrap()][0].request_id;
        drop(notebook);
        let notebook = LocalNotebook::new(path).unwrap();
        assert_eq!(notebook.move_to(other_backend.clone()).unwrap(), 0);
        assert_eq!(notebook.confirm_transfer(other.clone()).unwrap(), 0);
        assert_eq!(other.pending_saves().unwrap(), Vec::<PendingSave>::new());
        assert_eq!(other_backend.pending_saves().unwrap(), Vec::<PendingSave>::new());
        let later = notebook
            .save_entry_with_media(draft("Not selected"), &new_entry_id(), Vec::new(), None)
            .unwrap();
        assert_eq!(notebook.move_to(account.clone()).unwrap(), 1);
        let last = account.pending_saves().unwrap().pop().unwrap();
        assert_eq!(
            last.photo,
            EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: vec![JPEG.to_vec()]
            }
        );
        assert_eq!(last.request_id, reserved_key.to_string());
        received.push(last.request_id);
        assert_eq!(received.len(), ids.len());
        assert!(
            received
                .iter()
                .all(|id| !ids.contains(id) && Uuid::parse_str(id).unwrap().get_version_num() == 7)
        );
        received.sort();
        received.dedup();
        assert_eq!(received.len(), ids.len());
        assert_eq!(notebook.move_to(account.clone()).unwrap(), 0);
        assert_eq!(account.draft(None).unwrap(), Some(unfinished));
        assert_eq!(notebook.list_entries().unwrap(), vec![later]);
    }

    #[test]
    fn imported_note_keeps_its_original_observation_across_queue_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let notebook = LocalNotebook::new(path).unwrap();
        let field_time = SystemTime::UNIX_EPOCH;
        let note = notebook
            .save_entry_with_media(
                EntryDraft {
                    observed_at: Some(field_time),
                    ..draft("Field visit")
                },
                &new_entry_id(),
                Vec::new(),
                None,
            )
            .unwrap();
        let account = || OfflineStore::new_for_account(path, "https://example.org", "alice").unwrap();
        assert_eq!(notebook.confirm_transfer(account()).unwrap(), 1);
        let save = account().pending_saves().unwrap().pop().unwrap();
        assert_ne!(save.request_id, note.id);
        assert_eq!(note.created_at, field_time);
        assert_eq!(save.draft.observed_at, Some(field_time));
    }

    #[test]
    fn confirming_immediately_after_save_reconciles_submitted_creates_and_edits() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let notebook = LocalNotebook::new(path).unwrap();
        let account = OfflineStore::new_for_account(path, "https://example.org", "alice").unwrap();
        account.limit_pending(TRANSFER_BATCH);
        let queued = PendingSave {
            request_id: new_entry_id(),
            entry_id: None,
            draft: draft("Queued local create"),
            photo: EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: vec![JPEG.to_vec()],
            },
            base_revision: None,
            is_delete: false,
            audio: EntryAudioEdit::Keep,
        };
        let existing = notebook
            .save_entry_with_media(draft("Original"), &new_entry_id(), vec![JPEG.to_vec()], None)
            .unwrap();
        let edit = PendingSave {
            request_id: new_entry_id(),
            entry_id: Some(existing.id.clone()),
            draft: draft("Committed before interruption"),
            photo: EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: Vec::new(),
            },
            base_revision: Some(1),
            is_delete: false,
            audio: EntryAudioEdit::Keep,
        };
        notebook.local_store.enqueue(queued.clone()).unwrap();
        notebook.local_store.enqueue(edit.clone()).unwrap();
        notebook
            .update_entry_with_media(
                &existing.id,
                edit.draft.clone(),
                edit.photo,
                EntryAudioEdit::Keep,
                edit.base_revision,
            )
            .unwrap();
        assert_eq!(notebook.move_to(account.clone()).unwrap(), 0);
        assert_eq!(notebook.local_store.pending_saves().unwrap().len(), 2);
        assert_eq!(notebook.confirm_transfer(account.clone()).unwrap(), 2);
        assert_eq!(notebook.local_store.pending_saves().unwrap(), Vec::<PendingSave>::new());
        assert_eq!(notebook.list_entries().unwrap(), Vec::<LogEntry>::new());
        let saves = account.pending_saves().unwrap();
        assert_eq!(saves.len(), 2);
        let queued_draft = EntryDraft {
            observed_at: crate::submission_time(Uuid::parse_str(&queued.request_id).unwrap()),
            ..queued.draft
        };
        let edited_draft = EntryDraft {
            observed_at: Some(existing.created_at),
            ..edit.draft
        };
        let source_ids = [existing.id, queued.request_id];
        assert!(saves.iter().all(|save| save.entry_id.is_none()
            && save.base_revision.is_none()
            && !source_ids.contains(&save.request_id)));
        assert!(
            saves
                .iter()
                .any(|save| save.draft == queued_draft && save.photo == queued.photo)
        );
        assert!(
            saves
                .iter()
                .any(|save| save.draft == edited_draft && save.photo == EntryPhotoEdit::Keep)
        );
    }

    #[test]
    fn edits_and_removals_between_batches_cannot_import_unconfirmed_content() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let notebook = LocalNotebook::new(path).unwrap();
        let account = OfflineStore::new_for_account(path, "https://example.org", "alice").unwrap();
        account.limit_pending(TRANSFER_BATCH);
        for _ in 0..TRANSFER_BATCH.saturating_add(2) {
            notebook
                .save_entry_with_media(draft("Selected"), &new_entry_id(), Vec::new(), None)
                .unwrap();
        }
        assert_eq!(
            notebook.confirm_transfer(account.clone()).unwrap(),
            u32::try_from(TRANSFER_BATCH).unwrap()
        );
        let remaining = notebook.list_entries().unwrap();
        let [removed, edited] = remaining.as_slice() else {
            panic!("expected two remaining notes")
        };
        notebook.delete_entry(&removed.id).unwrap();
        notebook
            .local_store
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: Some(edited.id.clone()),
                draft: draft("Changed after selection"),
                photo: EntryPhotoEdit::Change {
                    keep_photo_ids: Vec::new(),
                    add: vec![JPEG.to_vec()],
                },
                base_revision: Some(1),
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        for save in account.pending_saves().unwrap() {
            account.remove_pending(&save.request_id).unwrap();
        }
        assert_eq!(notebook.move_to(account.clone()).unwrap(), 0);
        assert_eq!(account.pending_saves().unwrap(), Vec::<PendingSave>::new());
        let local = notebook.list_entries().unwrap();
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].title, "Changed after selection");
        assert_eq!(notebook.entry_photo(&edited.id, &local[0].photos[0].id).unwrap(), JPEG);
    }

    #[test]
    fn edits_may_correct_a_local_notes_field_time() {
        let directory = tempfile::tempdir().unwrap();
        let notebook = LocalNotebook::new(directory.path().to_str().unwrap()).unwrap();
        let created = notebook
            .save_entry_with_media(draft("Heron"), &new_entry_id(), Vec::new(), None)
            .unwrap();
        let unchanged = notebook
            .update_entry_with_media(
                &created.id,
                draft("Heron"),
                EntryPhotoEdit::Keep,
                EntryAudioEdit::Keep,
                Some(1),
            )
            .unwrap();
        assert_eq!(unchanged.created_at, created.created_at);
        let corrected = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let edited = notebook
            .update_entry_with_media(
                &created.id,
                EntryDraft {
                    observed_at: Some(corrected),
                    ..draft("Heron")
                },
                EntryPhotoEdit::Keep,
                EntryAudioEdit::Keep,
                Some(2),
            )
            .unwrap();
        assert_eq!(edited.created_at, corrected);
        assert_eq!(crate::display_time(&edited), corrected);
        assert_eq!(edited.revision, 3);
    }

    #[test]
    fn tags_are_normalized_on_save_and_replaced_on_edit() {
        let directory = tempfile::tempdir().unwrap();
        let notebook = LocalNotebook::new(directory.path().to_str().unwrap()).unwrap();
        let tagged = |tags: &[&str]| EntryDraft {
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            ..draft("Heron")
        };
        let created = notebook
            .save_entry_with_media(tagged(&[" Birds ", "LAKE", "birds"]), &new_entry_id(), Vec::new(), None)
            .unwrap();
        assert_eq!(created.tags, ["birds", "lake"]);
        let edited = notebook
            .update_entry_with_media(
                &created.id,
                tagged(&["shore"]),
                EntryPhotoEdit::Keep,
                EntryAudioEdit::Keep,
                Some(1),
            )
            .unwrap();
        assert_eq!(edited.tags, ["shore"]);
        assert_eq!(notebook.list_entries().unwrap()[0].tags, ["shore"]);
        assert!(matches!(
            notebook.update_entry_with_media(
                &created.id,
                tagged(&["a,b"]),
                EntryPhotoEdit::Keep,
                EntryAudioEdit::Keep,
                Some(2)
            ),
            Err(FieldlogError::InvalidInput { .. })
        ));
    }

    #[test]
    fn photo_lists_keep_their_order_and_drop_removed_files() {
        let blue = include_bytes!("../../../backend/tests/fixtures/photos/blue-progressive.jpg").to_vec();
        let directory = tempfile::tempdir().unwrap();
        let notebook = LocalNotebook::new(directory.path().to_str().unwrap()).unwrap();
        let created = notebook
            .save_entry_with_media(
                draft("Lichens"),
                &new_entry_id(),
                vec![JPEG.to_vec(), blue.clone()],
                None,
            )
            .unwrap();
        let [first, second] = created.photos.as_slice() else {
            panic!("expected two photos")
        };
        let edited = notebook
            .update_entry_with_media(
                &created.id,
                draft("Lichens"),
                EntryPhotoEdit::Change {
                    keep_photo_ids: vec![second.id.clone()],
                    add: vec![JPEG.to_vec()],
                },
                EntryAudioEdit::Keep,
                Some(1),
            )
            .unwrap();
        assert_eq!(edited.photos.len(), 2);
        assert_eq!(edited.photos[0], *second);
        assert_eq!(notebook.entry_photo(&created.id, &second.id).unwrap(), blue);
        assert_eq!(notebook.entry_photo(&created.id, &edited.photos[1].id).unwrap(), JPEG);
        assert!(matches!(
            notebook.entry_photo(&created.id, &first.id),
            Err(FieldlogError::Server { status: 404, .. })
        ));
        assert!(!notebook.photo_path(Uuid::parse_str(&first.id).unwrap()).exists());

        for photo in [
            EntryPhotoEdit::Change {
                keep_photo_ids: vec![first.id.clone()],
                add: Vec::new(),
            },
            EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: vec![JPEG.to_vec(); 5],
            },
        ] {
            assert!(matches!(
                notebook.update_entry_with_media(&created.id, draft("Lichens"), photo, EntryAudioEdit::Keep, Some(2)),
                Err(FieldlogError::InvalidInput { .. })
            ));
        }
        assert_eq!(notebook.list_entries().unwrap(), [edited]);
    }

    #[test]
    fn recovery_after_destination_removal_does_not_resubmit_an_import() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let notebook = LocalNotebook::new(path).unwrap();
        let account = OfflineStore::new_for_account(path, "https://example.org", "alice").unwrap();
        account.limit_pending(TRANSFER_BATCH);
        // The local identity can be older than the server's mutation retention window.
        let note = notebook
            .save_entry_with_media(
                draft("Imported"),
                "00000000-0001-7000-8000-000000000001",
                Vec::new(),
                None,
            )
            .unwrap();
        // Stop after the durable selection and destination queue commit, before removing the source.
        let request_id = Uuid::now_v7();
        let mut transfers = Transfers::default();
        transfers.destinations.insert(
            account.account_key.clone().unwrap(),
            vec![SelectedNote {
                request_id,
                id: note.id.clone(),
                revision: note.revision,
                created_at: note.created_at,
            }],
        );
        write_json(&notebook.transfer_path(), &transfers).unwrap();
        account
            .queue_import_with_media_files(
                PendingSave {
                    request_id: request_id.to_string(),
                    entry_id: None,
                    draft: draft("Imported"),
                    photo: EntryPhotoEdit::Keep,
                    base_revision: None,
                    is_delete: false,
                    audio: EntryAudioEdit::Keep,
                },
                &[],
                None,
            )
            .unwrap();
        account.remove_pending(&request_id.to_string()).unwrap();
        let reopened = LocalNotebook::new(path).unwrap();
        assert_eq!(reopened.move_to(account.clone()).unwrap(), 1);
        assert_eq!(account.pending_saves().unwrap(), Vec::<PendingSave>::new());
        assert_eq!(reopened.list_entries().unwrap(), Vec::<LogEntry>::new());
        assert_eq!(reopened.move_to(account).unwrap(), 0);
    }

    #[test]
    fn restart_drops_uncommitted_photo_generation_but_not_the_committed_photo() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let notebook = LocalNotebook::new(path).unwrap();
        let note = notebook
            .save_entry_with_media(draft("Committed"), &new_entry_id(), vec![JPEG.to_vec()], None)
            .unwrap();
        let orphan = notebook
            .stage_photo(include_bytes!(
                "../../../backend/tests/fixtures/photos/blue-progressive.jpg"
            ))
            .unwrap();
        let notebook = LocalNotebook::new(path).unwrap();
        assert!(!notebook.photo_path(Uuid::parse_str(&orphan.id).unwrap()).exists());
        assert_eq!(notebook.entry_photo(&note.id, &note.photos[0].id).unwrap(), JPEG);
    }

    #[test]
    fn audio_clips_are_saved_replaced_removed_and_cleaned_up() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let notebook = LocalNotebook::new(path).unwrap();
        let created = notebook
            .save_entry_with_media(draft("Wren"), &new_entry_id(), Vec::new(), Some(CLIP.to_vec()))
            .unwrap();
        let first = created.audio.clone().unwrap();
        assert_eq!(
            (first.byte_size, first.duration_ms),
            (u32::try_from(CLIP.len()).unwrap(), 2_067)
        );
        assert_eq!(notebook.entry_audio(&created.id, &first.id).unwrap(), CLIP);
        assert!(matches!(
            notebook.save_entry_with_media(draft("Noise"), &new_entry_id(), Vec::new(), Some(b"noise".to_vec())),
            Err(FieldlogError::InvalidInput { .. })
        ));

        let kept = notebook
            .update_entry_with_media(
                &created.id,
                draft("Kept"),
                EntryPhotoEdit::Keep,
                EntryAudioEdit::Keep,
                Some(1),
            )
            .unwrap();
        assert_eq!(kept.audio, Some(first.clone()));
        let replaced = notebook
            .update_entry_with_media(
                &created.id,
                draft("Replaced"),
                EntryPhotoEdit::Keep,
                EntryAudioEdit::Replace { clip: CLIP.to_vec() },
                Some(2),
            )
            .unwrap();
        let second = replaced.audio.unwrap();
        assert_ne!(second.id, first.id);
        assert!(matches!(
            notebook.entry_audio(&created.id, &first.id),
            Err(FieldlogError::Server { status: 404, .. })
        ));
        let first_path = notebook.audio_path(Uuid::parse_str(&first.id).unwrap());
        assert!(!first_path.exists());

        let orphan = notebook.stage_audio(CLIP, 2_067).unwrap();
        let notebook = LocalNotebook::new(path).unwrap();
        assert!(!notebook.audio_path(Uuid::parse_str(&orphan.id).unwrap()).exists());
        assert_eq!(notebook.entry_audio(&created.id, &second.id).unwrap(), CLIP);

        let removed = notebook
            .update_entry_with_media(
                &created.id,
                draft("Removed"),
                EntryPhotoEdit::Keep,
                EntryAudioEdit::Remove,
                Some(3),
            )
            .unwrap();
        assert_eq!(removed.audio, None);
        assert!(!notebook.audio_path(Uuid::parse_str(&second.id).unwrap()).exists());
    }

    #[test]
    fn transferred_notes_bring_their_audio_clip() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let notebook = LocalNotebook::new(path).unwrap();
        let account = OfflineStore::new_for_account(path, "https://example.org", "alice").unwrap();
        let note = notebook
            .save_entry_with_media(draft("Wren"), &new_entry_id(), Vec::new(), Some(CLIP.to_vec()))
            .unwrap();
        let clip_path = notebook.audio_path(Uuid::parse_str(&note.audio.unwrap().id).unwrap());
        assert_eq!(notebook.confirm_transfer(account.clone()).unwrap(), 1);
        let [save] = account.pending_saves().unwrap().try_into().unwrap();
        assert_eq!(save.audio, EntryAudioEdit::Replace { clip: CLIP.to_vec() });
        assert!(account.pending_metadata().unwrap()[0].has_audio);
        assert!(!clip_path.exists());
        assert_eq!(notebook.list_entries().unwrap(), Vec::new());
    }

    #[test]
    fn replayed_deletes_remove_unchanged_notes_and_refuse_changed_ones() {
        let directory = tempfile::tempdir().unwrap();
        let notebook = LocalNotebook::new(directory.path().to_str().unwrap()).unwrap();
        let note = notebook
            .save_entry_with_media(draft("Wren"), &new_entry_id(), vec![JPEG.to_vec()], Some(CLIP.to_vec()))
            .unwrap();
        let photo_path = notebook.photo_path(Uuid::parse_str(&note.photos[0].id).unwrap());
        let queued_delete = |entry_id: Option<&str>, base_revision| crate::offline::QueuedUpload {
            request_id: Uuid::now_v7(),
            entry_id: entry_id.map(|id| Uuid::parse_str(id).unwrap()),
            draft: draft("Wren"),
            keep_photo_ids: None,
            photo_files: Vec::new(),
            keep_audio: None,
            audio_file: None,
            base_revision,
            delete: true,
        };

        let stale = queued_delete(Some(&note.id), Some(note.revision + 1));
        assert!(matches!(
            notebook.send_queued_delete(&stale),
            Err(FieldlogError::Conflict { .. })
        ));
        assert_eq!(notebook.list_entries().unwrap().len(), 1);
        assert!(photo_path.exists());

        assert!(matches!(
            notebook.send_queued_delete(&queued_delete(None, None)),
            Err(FieldlogError::Server { status: 404, .. })
        ));

        let current = queued_delete(Some(&note.id), Some(note.revision));
        notebook.send_queued_delete(&current).unwrap();
        assert_eq!(notebook.list_entries().unwrap(), Vec::new());
        assert!(!photo_path.exists());
        // A note that is already gone is what the delete asked for.
        notebook.send_queued_delete(&current).unwrap();
    }

    #[test]
    fn transferred_notes_keep_their_tags() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let notebook = LocalNotebook::new(path).unwrap();
        let account = OfflineStore::new_for_account(path, "https://example.org", "alice").unwrap();
        let tagged = EntryDraft {
            tags: vec!["lake".into(), "birds".into()],
            ..draft("Wren")
        };
        let note = notebook
            .save_entry_with_media(tagged, &new_entry_id(), Vec::new(), None)
            .unwrap();
        assert_eq!(notebook.confirm_transfer(account.clone()).unwrap(), 1);
        let [save] = account.pending_saves().unwrap().try_into().unwrap();
        assert_eq!(note.tags, ["lake", "birds"]);
        assert_eq!(save.draft.tags, note.tags);
    }

    #[test]
    fn notes_hold_at_most_four_photos() {
        let directory = tempfile::tempdir().unwrap();
        let notebook = LocalNotebook::new(directory.path().to_str().unwrap()).unwrap();
        let note = notebook
            .save_entry_with_media(draft("Wren"), &new_entry_id(), vec![JPEG.to_vec(); 3], None)
            .unwrap();
        let add = |count: usize, base_revision| {
            notebook.update_entry_with_media(
                &note.id,
                draft("Wren"),
                EntryPhotoEdit::Change {
                    keep_photo_ids: note.photos.iter().map(|photo| photo.id.clone()).collect(),
                    add: vec![JPEG.to_vec(); count],
                },
                EntryAudioEdit::Keep,
                Some(base_revision),
            )
        };
        assert!(matches!(add(2, 1), Err(FieldlogError::InvalidInput { .. })));
        assert_eq!(add(1, 1).unwrap().photos.len(), 4);
    }

    #[test]
    fn recovery_recognizes_only_the_exact_photos_and_clip_an_edit_saved() {
        let directory = tempfile::tempdir().unwrap();
        let notebook = LocalNotebook::new(directory.path().to_str().unwrap()).unwrap();
        let note = notebook
            .save_entry_with_media(draft("Wren"), &new_entry_id(), vec![JPEG.to_vec()], None)
            .unwrap();
        let kept = note.photos[0].id.clone();
        let edit = |keep: Vec<String>, add: Vec<Vec<u8>>, audio: EntryAudioEdit| PendingSave {
            request_id: new_entry_id(),
            entry_id: Some(note.id.clone()),
            draft: draft("Wren"),
            photo: EntryPhotoEdit::Change {
                keep_photo_ids: keep,
                add,
            },
            base_revision: Some(1),
            is_delete: false,
            audio,
        };
        let saved = edit(
            vec![kept.clone()],
            vec![JPEG.to_vec()],
            EntryAudioEdit::Replace { clip: CLIP.to_vec() },
        );
        notebook
            .update_entry_with_media(
                &note.id,
                saved.draft.clone(),
                saved.photo.clone(),
                saved.audio.clone(),
                Some(1),
            )
            .unwrap();
        let recovers = |save: PendingSave| {
            notebook.local_store.enqueue(save.clone()).unwrap();
            let recovered = notebook.reconcile_local();
            notebook.local_store.remove_pending(&save.request_id).unwrap();
            recovered.is_ok()
        };
        assert!(recovers(saved));
        let [first, second] = &notebook.list_entries().unwrap()[0].photos[..] else {
            panic!("the saved edit keeps one photo and adds one");
        };
        assert_eq!(first.id, kept);
        assert_ne!(second.id, kept);

        let same_clip = EntryAudioEdit::Replace { clip: CLIP.to_vec() };
        let mut other_jpeg = JPEG.to_vec();
        other_jpeg[20] ^= 1;
        let mut other_clip = CLIP.to_vec();
        let last = other_clip.len() - 1;
        other_clip[last] ^= 1;
        let unsaved = [
            edit(vec![kept.clone()], Vec::new(), same_clip.clone()),
            edit(Vec::new(), vec![JPEG.to_vec()], same_clip.clone()),
            edit(vec![kept.clone()], vec![other_jpeg], same_clip),
            edit(
                vec![kept.clone()],
                vec![JPEG.to_vec()],
                EntryAudioEdit::Replace { clip: other_clip },
            ),
            edit(vec![kept], vec![JPEG.to_vec()], EntryAudioEdit::Remove),
        ];
        for save in unsaved {
            assert!(!recovers(save));
        }
    }

    #[test]
    fn local_storage_failures_during_recovery_are_storage_errors() {
        let directory = tempfile::tempdir().unwrap();
        let notebook = LocalNotebook::new(directory.path().to_str().unwrap()).unwrap();
        let note = notebook
            .save_entry_with_media(draft("Wren"), &new_entry_id(), Vec::new(), None)
            .unwrap();
        notebook
            .local_store
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: Some(note.id),
                draft: draft("Edited"),
                photo: EntryPhotoEdit::Keep,
                base_revision: Some(1),
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        let entries = notebook.entries_path();
        std::fs::set_permissions(&entries, std::fs::Permissions::from_mode(0o000)).unwrap();
        let recovered = notebook.reconcile_local();
        std::fs::set_permissions(&entries, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(recovered, Err(OfflineError::Storage)));
    }

    #[test]
    fn purging_a_transfer_removes_only_its_unchanged_notes() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let notebook = LocalNotebook::new(root.to_str().unwrap()).unwrap();
        let save = |title| {
            notebook
                .save_entry_with_media(draft(title), &new_entry_id(), Vec::new(), None)
                .unwrap()
        };
        let unchanged = save("Unchanged");
        let edited = save("Edited");
        let recreated = save("Recreated");
        notebook
            .update_entry_with_media(
                &edited.id,
                draft("Edited again"),
                EntryPhotoEdit::Keep,
                EntryAudioEdit::Keep,
                Some(1),
            )
            .unwrap();
        let selected = |note: &LogEntry, created_at| SelectedNote {
            request_id: Uuid::now_v7(),
            id: note.id.clone(),
            revision: 1,
            created_at,
        };
        let transfers = Transfers {
            destinations: BTreeMap::from([
                (
                    "leaving".to_owned(),
                    vec![
                        selected(&unchanged, unchanged.created_at),
                        selected(&edited, edited.created_at),
                        selected(&recreated, SystemTime::UNIX_EPOCH),
                    ],
                ),
                ("staying".to_owned(), vec![selected(&unchanged, unchanged.created_at)]),
            ]),
        };
        crate::offline::write_json(&notebook.transfer_path(), &transfers).unwrap();

        purge_transfer(root, "leaving").unwrap();
        let mut titles: Vec<_> = notebook
            .list_entries()
            .unwrap()
            .into_iter()
            .map(|note| note.title)
            .collect();
        titles.sort();
        assert_eq!(titles, ["Edited again", "Recreated"]);
        let remaining: Transfers = crate::offline::read_json(&notebook.transfer_path()).unwrap();
        assert_eq!(remaining.destinations.keys().collect::<Vec<_>>(), ["staying"]);
        purge_transfer(root, "missing").unwrap();
    }

    #[test]
    fn creates_have_no_photos_to_keep_and_no_clip_to_remove() {
        assert_eq!(created_photos(EntryPhotoEdit::Keep).unwrap(), Vec::<Vec<u8>>::new());
        let added = EntryPhotoEdit::Change {
            keep_photo_ids: Vec::new(),
            add: vec![JPEG.to_vec()],
        };
        assert_eq!(created_photos(added).unwrap(), [JPEG.to_vec()]);
        let kept = EntryPhotoEdit::Change {
            keep_photo_ids: vec![Uuid::now_v7().to_string()],
            add: Vec::new(),
        };
        assert!(matches!(created_photos(kept), Err(FieldlogError::InvalidInput { .. })));
        let clip = EntryAudioEdit::Replace { clip: CLIP.to_vec() };
        assert_eq!(created_audio(&clip).unwrap(), Some(CLIP));
        assert_eq!(created_audio(&EntryAudioEdit::Keep).unwrap(), None);
        assert!(created_audio(&EntryAudioEdit::Remove).is_err());
    }

    #[test]
    fn removing_a_missing_file_succeeds_but_other_failures_do_not() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("clip.m4a");
        std::fs::write(&file, CLIP).unwrap();
        remove_if_present(&file).unwrap();
        assert!(!file.exists());
        remove_if_present(&file).unwrap();
        assert!(matches!(
            remove_if_present(directory.path()),
            Err(OfflineError::Storage)
        ));
    }

    fn draft(title: &str) -> EntryDraft {
        EntryDraft {
            observed_at: None,
            title: title.into(),
            note: Some("Synthetic".into()),
            location: Some(EntryLocation {
                latitude: 60.0,
                longitude: 24.0,
            }),
            tags: Vec::new(),
        }
    }
}

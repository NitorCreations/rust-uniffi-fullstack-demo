//! Backend-scoped drafts, write-ahead saves, and confirmed snapshots for the mobile apps.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use uuid::Uuid;

use crate::{
    EntryAudioEdit, EntryDraft, EntryPhotoEdit, LogEntry, has_jpeg_markers, parse_backend_url, validate_draft,
};

static ACCESS: Mutex<()> = Mutex::new(());
// Room for a day of offline field work, so most local notebooks move to an account in one batch.
pub const MAX_PENDING: usize = 100;
// Not a URL, so it cannot collide with a backend or account scope.
const LOCAL_SCOPE: &str = "local-device";
// Names a save's audio sidecar `<request ID>-audio.m4a`, where photo sidecars carry their position instead.
const AUDIO_SIDECAR_SUFFIX: &str = "audio";

/// An unfinished editor draft. Newly captured coordinates, JPEG bytes, and recordings are not retained here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct LocalDraft {
    /// Existing note ID, or `None` for the new-note editor.
    pub entry_id: Option<String>,
    /// Unsubmitted title, including invalid or unfinished text.
    pub title: String,
    /// Unsubmitted note text.
    pub note: String,
    /// Explicitly clear any saved location when editing.
    pub remove_location: bool,
    /// Unsubmitted tags. An edit draft holds the note's whole tag list.
    #[serde(default)]
    #[uniffi(default)]
    pub tags: Vec<String>,
    /// Saved photos the edit keeps, in order, or `None` while the photos are unchanged.
    /// Newly picked JPEGs are not retained.
    #[uniffi(default)]
    pub keep_photo_ids: Option<Vec<String>>,
    /// Revision displayed when editing began. A later snapshot must not advance this revision.
    #[uniffi(default)]
    pub base_revision: Option<u64>,
    /// Explicitly remove the saved audio clip when editing. A new recording is not retained.
    #[serde(default)]
    #[uniffi(default)]
    pub remove_audio: bool,
}

/// A validated submission saved locally before any HTTP request begins.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PendingSave {
    /// Stable client-generated UUID v7 identifying this specific create or edit across retries.
    pub request_id: String,
    /// Existing note ID for an edit, or `None` for a create.
    pub entry_id: Option<String>,
    /// Exact submitted text and location.
    pub draft: EntryDraft,
    /// Photo change submitted by the editor.
    /// A new note keeps no photos, so it uses keep (no photos) or a change that only adds.
    pub photo: EntryPhotoEdit,
    /// Audio change submitted by the editor.
    /// A new note has no clip to keep or remove, so it uses keep (no clip) or a replacement.
    pub audio: EntryAudioEdit,
    /// Revision of the note the edit is based on, so replaying it cannot overwrite a newer change.
    /// `None` for a create, or to overwrite any revision.
    #[uniffi(default)]
    pub base_revision: Option<u64>,
    /// Whether this queued item deletes the note rather than saving it.
    /// Only [`OfflineStore::enqueue_delete`] queues a delete, and its draft only carries the note's title.
    #[uniffi(default)]
    pub is_delete: bool,
}

/// Lightweight queue row. Listing rows never opens an attachment.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PendingMetadata {
    /// Submission key used to load one payload.
    pub request_id: String,
    /// Existing note for an edit.
    pub entry_id: Option<String>,
    /// Submitted title for the queue list.
    pub title: String,
    /// When the save was queued, read from its `UUIDv7` request ID, or `None` for an ID without a timestamp.
    #[uniffi(default)]
    pub queued_at: Option<SystemTime>,
    /// Whether the save carries at least one new photo.
    #[uniffi(default)]
    pub has_photo: bool,
    /// Whether this queued item deletes the note. A delete conflict can only be resolved by keeping the server's note.
    #[uniffi(default)]
    pub is_delete: bool,
    /// Whether the save carries a new audio clip.
    #[uniffi(default)]
    pub has_audio: bool,
}

/// Internal queued submission referencing any new JPEGs by their private sidecar file paths.
#[derive(Debug, Clone)]
pub struct QueuedUpload {
    pub request_id: Uuid,
    pub entry_id: Option<Uuid>,
    pub draft: EntryDraft,
    /// Saved photos to keep in order, or `None` to keep all of them.
    pub keep_photo_ids: Option<Vec<Uuid>>,
    /// Sidecar files of the new photos, in order.
    pub photo_files: Vec<PathBuf>,
    /// `Some(false)` to remove or replace the saved clip, or `None` to keep it.
    pub keep_audio: Option<bool>,
    /// Sidecar file of the new audio clip, if the save replaces the clip.
    pub audio_file: Option<PathBuf>,
    pub base_revision: Option<u64>,
    /// Whether replay deletes the note instead of saving the draft.
    pub delete: bool,
}

/// Which attachments of a reviewed save its replacement uploads again.
#[derive(Debug, Clone, Copy)]
pub struct ReusedMedia {
    /// Upload the save's new photos again, after any new photos of the replacement.
    pub photos: bool,
    /// Upload the save's new audio clip again, if it has one.
    pub audio: bool,
}

/// App-private offline storage for a single canonical backend URL.
/// Callers must provide a private application directory, not a shared or backed-up folder.
#[derive(uniffi::Object)]
pub struct OfflineStore {
    directory: PathBuf,
    pub(crate) account_key: Option<String>,
    // The most saves the queue holds. Tests lower it so transfer batches stay small and fast.
    max_pending: AtomicUsize,
}

#[derive(Default, Serialize, Deserialize)]
struct Journal {
    new_draft: Option<LocalDraft>,
    drafts: BTreeMap<Uuid, LocalDraft>,
    pending: Vec<QueuedSave>,
    // Retained across pending removal until the notebook has released the source item.
    #[serde(default)]
    imports: BTreeSet<Uuid>,
    // Queued request IDs that the server rejected with a revision conflict and await review.
    #[serde(default)]
    conflicts: BTreeSet<Uuid>,
}

#[derive(Serialize, Deserialize)]
struct QueuedSave {
    request_id: Uuid,
    entry_id: Option<Uuid>,
    draft: EntryDraft,
    #[serde(default)]
    photos: QueuedPhotos,
    #[serde(default)]
    audio: QueuedAudio,
    #[serde(default)]
    base_revision: Option<u64>,
    #[serde(default)]
    delete: bool,
}

/// A queued photo change, with new JPEGs kept in sidecar files rather than in the journal.
#[derive(Default, Serialize, Deserialize)]
struct QueuedPhotos {
    // Saved photos to keep in order, or None to keep all of them.
    keep: Option<Vec<Uuid>>,
    // The number of new JPEG sidecars, named after the request ID and their position.
    added: usize,
}

/// Local store failures safe to map to user-facing copy without including note content or paths.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum OfflineError {
    /// The backend URL, note ID, or submitted payload is invalid.
    #[error("invalid offline input")]
    InvalidInput,
    /// This entry already has an outstanding edit, or this request ID is already queued.
    #[error("a matching save is already queued")]
    AlreadyPending,
    /// The bounded queue is full.
    /// Sync or discard existing saves first.
    #[error("the offline save queue is full")]
    QueueFull,
    /// The store could not be opened, read, or updated.
    #[error("offline storage is unavailable")]
    Storage,
}

/// Identifies which durable record, if any, this submission consumes.
#[derive(Clone, Copy)]
enum Submission {
    Editor,
    Import,
    Reviewed(Uuid),
}

/// A queued audio change. A new clip is kept in a sidecar file named after the request ID.
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
enum QueuedAudio {
    #[default]
    Keep,
    Remove,
    Replace,
}

impl QueuedUpload {
    /// The queued audio change with its new clip read back from its sidecar file.
    ///
    /// # Errors
    /// Returns [`OfflineError::Storage`] if the sidecar is missing or not a valid clip.
    pub fn audio_edit(&self) -> Result<EntryAudioEdit, OfflineError> {
        Ok(match (&self.audio_file, self.keep_audio) {
            (Some(path), _) => EntryAudioEdit::Replace {
                clip: read_audio(path)?,
            },
            (None, Some(false)) => EntryAudioEdit::Remove,
            (None, _) => EntryAudioEdit::Keep,
        })
    }

    /// The queued photo change with its new JPEGs read back from their sidecar files.
    ///
    /// # Errors
    /// Returns [`OfflineError::Storage`] if a sidecar is missing or not a bounded JPEG.
    pub fn photo_edit(&self) -> Result<EntryPhotoEdit, OfflineError> {
        let add = self
            .photo_files
            .iter()
            .map(|path| read_photo(path))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(match &self.keep_photo_ids {
            None if add.is_empty() => EntryPhotoEdit::Keep,
            keep => EntryPhotoEdit::Change {
                keep_photo_ids: keep.iter().flatten().map(Uuid::to_string).collect(),
                add,
            },
        })
    }
}

#[uniffi::export]
impl OfflineStore {
    /// Open offline storage scoped to the same canonical HTTP(S) URL as the Fieldlog client.
    ///
    /// # Errors
    /// Returns [`OfflineError`] if the URL is invalid or the journal cannot be opened.
    #[uniffi::constructor]
    pub fn new(directory: &str, backend_url: &str) -> Result<Arc<Self>, OfflineError> {
        Self::open(directory, backend_url, None)
    }

    /// Open offline storage scoped to both a canonical backend URL and a signed-in identity.
    ///
    /// Existing backend-only data is intentionally not migrated into an account store.
    ///
    /// # Errors
    /// Returns [`OfflineError`] if the URL or account scope is invalid, or the journal cannot be opened.
    #[uniffi::constructor]
    pub fn new_for_account(directory: &str, backend_url: &str, account_scope: &str) -> Result<Arc<Self>, OfflineError> {
        if account_scope.is_empty() || account_scope.len() > 128 {
            return Err(OfflineError::InvalidInput);
        }
        Self::open(directory, backend_url, Some(account_scope))
    }

    /// Open offline storage for local-only mode, separate from every backend and account.
    ///
    /// Use it with a [`crate::LocalNotebook`] as the client.
    ///
    /// # Errors
    /// Returns [`OfflineError::Storage`] if the journal cannot be opened.
    #[uniffi::constructor]
    pub fn new_local(directory: &str) -> Result<Arc<Self>, OfflineError> {
        Self::open_scope(directory, LOCAL_SCOPE, false)
    }

    /// Read the unfinished draft for an existing note or the new-note editor.
    ///
    /// # Errors
    /// Returns [`OfflineError`] for an invalid ID or storage failure.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "UniFFI lowers optional strings as an owned value"
    )]
    pub fn draft(&self, entry_id: Option<String>) -> Result<Option<LocalDraft>, OfflineError> {
        let id = optional_id(entry_id.as_deref())?;
        let _access = lock_store()?;
        let mut journal = self.journal()?;
        Ok(if let Some(id) = id {
            journal.drafts.remove(&id)
        } else {
            journal.new_draft
        })
    }

    /// Store unfinished text and attachment removal choices without validating editor input.
    ///
    /// # Errors
    /// Returns [`OfflineError`] for an invalid ID or storage failure.
    pub fn save_draft(&self, draft: LocalDraft) -> Result<(), OfflineError> {
        let id = optional_id(draft.entry_id.as_deref())?;
        let _access = lock_store()?;
        let mut journal = self.journal()?;
        if let Some(id) = id {
            journal.drafts.insert(id, draft);
        } else {
            journal.new_draft = Some(draft);
        }
        self.write_journal(&journal)
    }

    /// Remove one unfinished draft, without affecting submitted saves.
    ///
    /// # Errors
    /// Returns [`OfflineError`] for an invalid ID or storage failure.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "UniFFI lowers optional strings as an owned value"
    )]
    pub fn remove_draft(&self, entry_id: Option<String>) -> Result<(), OfflineError> {
        let id = optional_id(entry_id.as_deref())?;
        let _access = lock_store()?;
        let mut journal = self.journal()?;
        if journal.remove_draft(id).is_some() {
            self.write_journal(&journal)?;
        }
        Ok(())
    }

    /// Commit the submission and consume its unfinished draft in the same journal replacement.
    /// No duplicate request IDs or overlapping pending edits of the same note are accepted.
    ///
    /// # Errors
    /// Returns [`OfflineError`] for invalid input, conflicting saves, a full queue, or storage failure.
    pub fn enqueue(&self, save: PendingSave) -> Result<(), OfflineError> {
        self.queue_submission(save, Submission::Editor, &[], None)
    }

    /// Atomically replace the reviewed queue item in place, preserving unrelated drafts and queue order.
    /// The replacement must use a fresh key and target the same note or create a separate copy.
    ///
    /// # Errors
    /// Returns [`OfflineError`] if the reviewed item is absent, the replacement is invalid or conflicts,
    /// or storage fails. The original submission and its attachment remain intact on failure.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The exported API accepts an owned request ID"
    )]
    pub fn replace_pending(&self, request_id: String, save: PendingSave) -> Result<(), OfflineError> {
        self.queue_submission(save, Submission::Reviewed(parse_id(&request_id)?), &[], None)
    }

    /// Queue a delete of a saved note for replay, for example when the device is offline.
    ///
    /// A queued edit of the note is dropped with its photos and draft, because the delete supersedes it,
    /// and the delete then applies to the revision that edit was based on.
    /// The note leaves the cached list at once, and the queue blocks editing it until the delete is sent.
    /// Replay sends `If-Match` with the base revision: a note that is already gone counts as deleted,
    /// and a note changed since then becomes a conflict that keeping the server's note resolves.
    ///
    /// # Errors
    /// Returns [`OfflineError::InvalidInput`] for an invalid note ID,
    /// [`OfflineError::AlreadyPending`] if a delete of the note is already queued,
    /// [`OfflineError::QueueFull`] if the queue is full, or a storage error.
    pub fn enqueue_delete(&self, entry_id: &str, base_revision: Option<u64>) -> Result<(), OfflineError> {
        let entry_id = parse_id(entry_id)?;
        let _access = lock_store()?;
        let mut journal = self.journal()?;
        let target = Some(entry_id);
        if journal
            .pending
            .iter()
            .any(|save| save.delete && save.entry_id == target)
        {
            return Err(OfflineError::AlreadyPending);
        }
        let (superseded, kept): (Vec<QueuedSave>, Vec<QueuedSave>) =
            journal.pending.drain(..).partition(|save| save.entry_id == target);
        journal.pending = kept;
        if journal.pending.len() >= self.max_pending.load(Ordering::Relaxed) {
            return Err(OfflineError::QueueFull);
        }
        for save in &superseded {
            journal.conflicts.remove(&save.request_id);
        }
        journal.remove_draft(target);
        let cache = self.snapshot_path();
        let cached = self.snapshot()?;
        let title = cached
            .iter()
            .find(|entry| entry.id == entry_id.to_string())
            .map(|entry| entry.title.clone())
            .or_else(|| superseded.first().map(|save| save.draft.title.clone()))
            .unwrap_or_default();
        journal.pending.push(QueuedSave {
            request_id: Uuid::now_v7(),
            entry_id: target,
            draft: EntryDraft {
                title,
                note: None,
                location: None,
                observed_at: None,
                tags: Vec::new(),
            },
            photos: QueuedPhotos::default(),
            audio: QueuedAudio::Keep,
            base_revision: superseded.iter().find_map(|save| save.base_revision).or(base_revision),
            delete: true,
        });
        self.write_journal(&journal)?;
        for save in superseded {
            self.remove_sidecars(&save);
        }
        write_json(
            &cache,
            &crate::merge_entries(cached, Vec::new(), vec![entry_id.to_string()]),
        )
    }
}

impl OfflineStore {
    /// Return the private directory scoping this store for single-flight sync coordination.
    pub(crate) fn store_directory(&self) -> &Path {
        &self.directory
    }

    /// Load one queued submission referencing any new JPEG or clip by its private sidecar path.
    ///
    /// Releases the store lock before any network I/O begins.
    ///
    /// # Errors
    /// Returns [`OfflineError`] if the request ID is invalid, the journal cannot be read,
    /// or a required photo or audio sidecar is missing.
    pub(crate) fn pending_upload(&self, request_id: &str) -> Result<Option<QueuedUpload>, OfflineError> {
        let id = parse_id(request_id)?;
        let _access = lock_store()?;
        let Some(save) = self.journal()?.pending.into_iter().find(|save| save.request_id == id) else {
            return Ok(None);
        };
        let photo_files = self.photo_paths(save.request_id, save.photos.added);
        let audio_file = (save.audio == QueuedAudio::Replace).then(|| self.audio_path(save.request_id));
        if !photo_files.iter().chain(&audio_file).all(|path| path.is_file()) {
            return Err(OfflineError::Storage);
        }
        Ok(Some(QueuedUpload {
            request_id: save.request_id,
            entry_id: save.entry_id,
            draft: save.draft,
            keep_photo_ids: save.photos.keep,
            photo_files,
            keep_audio: (save.audio != QueuedAudio::Keep).then_some(false),
            audio_file,
            base_revision: save.base_revision,
            delete: save.delete,
        }))
    }

    /// Replace a reviewed queue item, so attachment bytes never cross FFI.
    /// When `reuse.photos` is `true`, its new sidecar JPEGs follow any in `save`.
    /// When `reuse.audio` is `true` and it has a new clip, the replacement uploads that clip,
    /// and `save` must then keep the clip.
    ///
    /// # Errors
    /// Returns [`OfflineError`] if the reviewed item is absent, the replacement is invalid or conflicts,
    /// or storage fails.
    pub(crate) fn replace_pending_preserving_media(
        &self,
        old_request_id: &str,
        save: PendingSave,
        reuse: ReusedMedia,
    ) -> Result<(), OfflineError> {
        let old_id = parse_id(old_request_id)?;
        let (photo_sources, audio_source) = {
            let _access = lock_store()?;
            let journal = self.journal()?;
            let old = journal.pending.iter().find(|pending| pending.request_id == old_id);
            let added = old.filter(|_| reuse.photos).map_or(0, |pending| pending.photos.added);
            let audio = old
                .filter(|pending| reuse.audio && pending.audio == QueuedAudio::Replace)
                .map(|_| self.audio_path(old_id));
            (self.photo_paths(old_id, added), audio)
        };
        self.queue_submission(
            save,
            Submission::Reviewed(old_id),
            &photo_sources,
            audio_source.as_deref(),
        )
    }

    /// Queue a confirmed notebook import without consuming an editor draft.
    /// Reuses staged JPEGs and the clip via hard links when supported, falling back to copies.
    pub(crate) fn queue_import_with_media_files(
        &self,
        save: PendingSave,
        photo_sources: &[PathBuf],
        audio_source: Option<&Path>,
    ) -> Result<(), OfflineError> {
        self.queue_submission(save, Submission::Import, photo_sources, audio_source)
    }

    /// Release the receipt only after the imported source is durably gone.
    pub(crate) fn finish_import(&self, id: Uuid) -> Result<(), OfflineError> {
        let _access = lock_store()?;
        let mut journal = self.journal()?;
        if journal.imports.remove(&id) {
            self.write_journal(&journal)?;
        }
        Ok(())
    }

    /// Return the request IDs currently marked as conflicted in the journal.
    pub(crate) fn conflict_ids(&self) -> Result<BTreeSet<Uuid>, OfflineError> {
        let _access = lock_store()?;
        let journal = self.journal()?;
        let pending_ids: BTreeSet<Uuid> = journal.pending.iter().map(|save| save.request_id).collect();
        Ok(journal.conflicts.intersection(&pending_ids).copied().collect())
    }

    /// Persist a queued request ID as conflicted so conflict review survives app restarts.
    pub(crate) fn mark_conflict(&self, request_id: &str) -> Result<(), OfflineError> {
        let id = parse_id(request_id)?;
        let _access = lock_store()?;
        let mut journal = self.journal()?;
        if journal.pending.iter().any(|save| save.request_id == id) && journal.conflicts.insert(id) {
            self.write_journal(&journal)?;
        }
        Ok(())
    }

    fn queue_submission(
        &self,
        mut save: PendingSave,
        source: Submission,
        photo_sources: &[PathBuf],
        audio_source: Option<&Path>,
    ) -> Result<(), OfflineError> {
        let request_id = parse_id(&save.request_id)?;
        let entry_id = optional_id(save.entry_id.as_deref())?;
        if request_id.get_version_num() != 7
            || request_id.get_variant() != uuid::Variant::RFC4122
            || save.is_delete
            || !validate_draft(save.draft.clone()).is_empty()
            || (entry_id.is_none() && save.base_revision.is_some())
        {
            return Err(OfflineError::InvalidInput);
        }
        let (photos, jpegs) = queued_photos(save.photo, entry_id.is_some(), photo_sources.len())?;
        let (audio, clip) = queued_audio(save.audio, entry_id.is_some(), audio_source.is_some())?;
        let added = photos.added;
        let _access = lock_store()?;
        let mut journal = self.journal()?;
        if matches!(source, Submission::Import) && journal.imports.contains(&request_id) {
            return Ok(());
        }
        let index = if let Submission::Reviewed(old_id) = source {
            let (index, old) = journal
                .pending
                .iter()
                .enumerate()
                .find(|(_, old)| old.request_id == old_id)
                .ok_or(OfflineError::InvalidInput)?;
            if request_id == old_id
                || (entry_id.is_some() && (entry_id != old.entry_id || save.base_revision.is_none()))
            {
                return Err(OfflineError::InvalidInput);
            }
            if entry_id.is_none() && old.entry_id.is_none() {
                save.draft.observed_at = old.draft.observed_at.or_else(|| crate::submission_time(old.request_id));
            }
            journal.pending.remove(index);
            journal.conflicts.remove(&old_id);
            index
        } else {
            journal.pending.len()
        };
        if journal.imports.contains(&request_id)
            || journal
                .pending
                .iter()
                .any(|pending| pending.request_id == request_id || (entry_id.is_some() && pending.entry_id == entry_id))
        {
            return Err(OfflineError::AlreadyPending);
        }
        if journal.pending.len() >= self.max_pending.load(Ordering::Relaxed) {
            return Err(OfflineError::QueueFull);
        }
        // Stage JPEGs separately so keystrokes and new snapshots never rewrite attachment bytes.
        let destinations = self.photo_paths(request_id, added);
        for (bytes, destination) in jpegs.iter().zip(&destinations) {
            replace_file(destination, |file| file.write_all(bytes))?;
        }
        for (source_path, destination) in photo_sources.iter().zip(destinations.iter().skip(jpegs.len())) {
            self.link_sidecar(source_path, destination, read_photo)?;
        }
        let audio_destination = self.audio_path(request_id);
        if let Some(bytes) = &clip {
            replace_file(&audio_destination, |file| file.write_all(bytes))?;
        } else if let Some(source_path) = audio_source {
            self.link_sidecar(source_path, &audio_destination, read_audio)?;
        }
        if matches!(source, Submission::Import) {
            journal.imports.insert(request_id);
        } else if matches!(source, Submission::Editor) {
            journal.remove_draft(entry_id);
        }
        journal.pending.insert(
            index,
            QueuedSave {
                request_id,
                entry_id,
                draft: save.draft,
                photos,
                audio,
                base_revision: save.base_revision,
                delete: false,
            },
        );
        let result = self.write_journal(&journal);
        if result.is_ok()
            && let Submission::Reviewed(old_id) = source
        {
            for path in self.photo_paths(old_id, api_types::MAX_PHOTOS_PER_ENTRY) {
                let _ = fs::remove_file(path);
            }
            let _ = fs::remove_file(self.audio_path(old_id));
        }
        // A failed directory sync can follow a successful rename.
        // Leave any staged generation for reference-based cleanup
        // rather than risking deletion of a committed attachment.
        result
    }
}

#[uniffi::export]
impl OfflineStore {
    /// List bounded queue metadata without reading JPEG or audio bytes.
    ///
    /// # Errors
    /// Returns a storage error if the journal cannot be read.
    pub fn pending_metadata(&self) -> Result<Vec<PendingMetadata>, OfflineError> {
        let _access = lock_store()?;
        Ok(self
            .journal()?
            .pending
            .into_iter()
            .map(|save| PendingMetadata {
                request_id: save.request_id.to_string(),
                entry_id: save.entry_id.map(|id| id.to_string()),
                title: save.draft.title,
                queued_at: crate::submission_time(save.request_id),
                has_photo: save.photos.added > 0,
                has_audio: save.audio == QueuedAudio::Replace,
                is_delete: save.delete,
            })
            .collect())
    }

    /// Load one submission and its attachment for replay or explicit review.
    ///
    /// # Errors
    /// Returns an error for an invalid key or unreadable payload.
    pub fn pending_save(&self, request_id: &str) -> Result<Option<PendingSave>, OfflineError> {
        let id = parse_id(request_id)?;
        let _access = lock_store()?;
        self.journal()?
            .pending
            .into_iter()
            .find(|save| save.request_id == id)
            .map(|save| self.load_save(save))
            .transpose()
    }

    /// Load pending saves in submission order, including their original attachment bytes.
    ///
    /// # Errors
    /// Returns [`OfflineError::Storage`] if the journal or an attachment cannot be read.
    pub fn pending_saves(&self) -> Result<Vec<PendingSave>, OfflineError> {
        let _access = lock_store()?;
        self.journal()?
            .pending
            .into_iter()
            .map(|save| self.load_save(save))
            .collect()
    }

    /// Remove a confirmed or explicitly discarded submission and its local attachment.
    /// Removing an already absent request is harmless.
    ///
    /// # Errors
    /// Returns [`OfflineError`] for an invalid ID or storage failure.
    pub fn remove_pending(&self, request_id: &str) -> Result<(), OfflineError> {
        let id = parse_id(request_id)?;
        let _access = lock_store()?;
        let mut journal = self.journal()?;
        let Some(index) = journal.pending.iter().position(|save| save.request_id == id) else {
            return Ok(());
        };
        let save = journal.pending.remove(index);
        journal.conflicts.remove(&id);
        self.write_journal(&journal)?;
        // If interrupted, the next open cleans up the now-unreferenced files.
        self.remove_sidecars(&save);
        Ok(())
    }

    /// Read the last confirmed note list, without photo bytes.
    ///
    /// # Errors
    /// Returns [`OfflineError::Storage`] if a saved snapshot cannot be read.
    pub fn cached_entries(&self) -> Result<Vec<LogEntry>, OfflineError> {
        let _access = lock_store()?;
        self.ensure_available()?;
        self.snapshot()
    }

    /// Replace the confirmed snapshot, without storing downloaded photo bytes.
    ///
    /// # Errors
    /// Returns [`OfflineError::Storage`] if the snapshot cannot be written.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "UniFFI lowers sequences as an owned vector"
    )]
    pub fn cache_entries(&self, entries: Vec<LogEntry>) -> Result<(), OfflineError> {
        let _access = lock_store()?;
        self.ensure_available()?;
        write_json(&self.snapshot_path(), &entries)
    }

    /// Update the confirmed snapshot in place with saved notes and deleted note IDs, newest first.
    ///
    /// Reads and writes the snapshot under one lock,
    /// so concurrent updates from sync and the app never drop each other's notes.
    ///
    /// # Errors
    /// Returns [`OfflineError::Storage`] if the snapshot cannot be read or written.
    pub fn merge_cached_entries(&self, saved: Vec<LogEntry>, removed_ids: Vec<String>) -> Result<(), OfflineError> {
        let _access = lock_store()?;
        self.ensure_available()?;
        let entries = self.snapshot()?;
        write_json(
            &self.snapshot_path(),
            &crate::merge_entries(entries, saved, removed_ids),
        )
    }

    /// Delete this store's drafts, pending saves, photos, and cached notes,
    /// for example after the account they belong to is deleted.
    /// The store is empty afterwards and can still be used.
    ///
    /// # Errors
    /// Returns [`OfflineError::Storage`] if the data cannot be deleted.
    pub fn discard(&self) -> Result<(), OfflineError> {
        let _access = lock_store()?;
        self.ensure_available()?;
        match fs::remove_dir_all(&self.directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(OfflineError::Storage),
        }
        fs::create_dir_all(&self.directory).map_err(|_| OfflineError::Storage)
    }
}

impl OfflineStore {
    fn open(directory: &str, backend_url: &str, account_scope: Option<&str>) -> Result<Arc<Self>, OfflineError> {
        let backend = parse_backend_url(backend_url).map_err(|_| OfflineError::InvalidInput)?;
        let scope = account_scope.map_or_else(
            || backend.as_str().to_owned(),
            |account_scope| format!("{}\0{account_scope}", backend.as_str()),
        );
        Self::open_scope(directory, &scope, account_scope.is_some())
    }

    fn open_scope(directory: &str, scope: &str, account: bool) -> Result<Arc<Self>, OfflineError> {
        let key = URL_SAFE_NO_PAD.encode(Sha256::digest(scope.as_bytes()));
        let directory = Path::new(directory).join(format!("v1-{key}"));
        let store = Self {
            directory,
            account_key: account.then_some(key),
            max_pending: AtomicUsize::new(MAX_PENDING),
        };
        let _access = lock_store()?;
        store.ensure_available()?;
        fs::create_dir_all(&store.directory).map_err(|_| OfflineError::Storage)?;
        store.remove_orphaned_sidecars(&store.journal()?);
        Ok(Arc::new(store))
    }

    /// Lowers the queue limit, so tests can fill the queue with a few saves.
    #[cfg(test)]
    pub(crate) fn limit_pending(&self, max_pending: usize) {
        self.max_pending.store(max_pending, Ordering::Relaxed);
    }

    pub(super) fn ensure_available(&self) -> Result<(), OfflineError> {
        if let Some(key) = &self.account_key
            && crate::erase::blocks_store(self.directory.parent().ok_or(OfflineError::Storage)?, key)
                .map_err(|_| OfflineError::Storage)?
        {
            return Err(OfflineError::Storage);
        }
        Ok(())
    }

    pub(super) fn purge_account(directory: &Path, backend: &str, scope: &str) -> Result<(), OfflineError> {
        let key = account_key(backend, scope);
        crate::local::purge_transfer(directory, &key)?;
        let _access = lock_store()?;
        match fs::remove_dir_all(directory.join(format!("v1-{key}"))) {
            Ok(()) => sync_dir(directory).map_err(|_| OfflineError::Storage),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(OfflineError::Storage),
        }
    }

    /// Read the journal, setting aside one that no longer parses so the store keeps working.
    ///
    /// The damaged file and the attachments queued with it move to `journal.corrupt-<milliseconds>/`,
    /// so what the user queued is not destroyed.
    /// A read failure that is not corruption, such as a locked device, returns an error and changes nothing.
    fn journal(&self) -> Result<Journal, OfflineError> {
        self.ensure_available()?;
        let path = self.directory.join("journal.json");
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Journal::default()),
            Err(_) => return Err(OfflineError::Storage),
        };
        match serde_json::from_reader(BufReader::new(file)) {
            Ok(journal) => Ok(journal),
            Err(error) if error.is_io() => Err(OfflineError::Storage),
            Err(_) => {
                self.set_aside_corrupt_journal(&path)?;
                Ok(Journal::default())
            }
        }
    }

    /// Move a journal that does not parse, and every attachment sidecar beside it, into a new directory.
    ///
    /// The sidecars move first.
    /// An interruption then leaves the damaged journal in place, and the next read moves the rest.
    fn set_aside_corrupt_journal(&self, journal_path: &Path) -> Result<(), OfflineError> {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| OfflineError::Storage)?
            .as_millis();
        let set_aside = self.directory.join(format!("journal.corrupt-{stamp}"));
        fs::create_dir(&set_aside).map_err(|_| OfflineError::Storage)?;
        let files = fs::read_dir(&self.directory).map_err(|_| OfflineError::Storage)?;
        for path in files.filter_map(Result::ok).map(|file| file.path()) {
            let is_sidecar = matches!(path.extension().and_then(|ext| ext.to_str()), Some("jpeg" | "m4a"));
            if let Some(name) = path.file_name()
                && is_sidecar
                && !is_staged(&path)
            {
                fs::rename(&path, set_aside.join(name)).map_err(|_| OfflineError::Storage)?;
            }
        }
        fs::rename(journal_path, set_aside.join("journal.json")).map_err(|_| OfflineError::Storage)?;
        sync_dir(&set_aside).map_err(|_| OfflineError::Storage)?;
        sync_dir(&self.directory).map_err(|_| OfflineError::Storage)
    }

    fn snapshot_path(&self) -> PathBuf {
        self.directory.join("entries.json")
    }

    /// Read the confirmed snapshot.
    ///
    /// A snapshot that does not parse reads as empty,
    /// because it only caches what the server holds and the next refresh replaces it.
    fn snapshot(&self) -> Result<Vec<LogEntry>, OfflineError> {
        let file = match File::open(self.snapshot_path()) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(OfflineError::Storage),
        };
        match serde_json::from_reader(BufReader::new(file)) {
            Ok(entries) => Ok(entries),
            Err(error) if error.is_io() => Err(OfflineError::Storage),
            Err(_) => Ok(Vec::new()),
        }
    }

    fn write_journal(&self, journal: &Journal) -> Result<(), OfflineError> {
        write_json(&self.directory.join("journal.json"), journal)
    }

    fn load_save(&self, save: QueuedSave) -> Result<PendingSave, OfflineError> {
        let add = self
            .photo_paths(save.request_id, save.photos.added)
            .iter()
            .map(|path| read_photo(path))
            .collect::<Result<Vec<_>, _>>()?;
        let photo = match save.photos.keep {
            None if add.is_empty() => EntryPhotoEdit::Keep,
            keep => EntryPhotoEdit::Change {
                keep_photo_ids: keep.unwrap_or_default().iter().map(Uuid::to_string).collect(),
                add,
            },
        };
        let audio = match save.audio {
            QueuedAudio::Keep => EntryAudioEdit::Keep,
            QueuedAudio::Remove => EntryAudioEdit::Remove,
            QueuedAudio::Replace => EntryAudioEdit::Replace {
                clip: read_audio(&self.audio_path(save.request_id))?,
            },
        };
        Ok(PendingSave {
            request_id: save.request_id.to_string(),
            entry_id: save.entry_id.map(|id| id.to_string()),
            draft: save.draft,
            photo,
            audio,
            base_revision: save.base_revision,
            is_delete: save.delete,
        })
    }

    /// The sidecar files of a save's first `count` new photos.
    fn photo_paths(&self, id: Uuid, count: usize) -> Vec<PathBuf> {
        (0..count)
            .map(|index| self.directory.join(format!("{id}-{index}.jpeg")))
            .collect()
    }

    /// The sidecar file of a save's new audio clip.
    fn audio_path(&self, id: Uuid) -> PathBuf {
        self.directory.join(format!("{id}-{AUDIO_SIDECAR_SUFFIX}.m4a"))
    }

    /// Delete a removed save's photo and audio sidecars, ignoring ones already gone.
    fn remove_sidecars(&self, save: &QueuedSave) {
        for path in self.photo_paths(save.request_id, save.photos.added) {
            let _ = fs::remove_file(path);
        }
        let _ = fs::remove_file(self.audio_path(save.request_id));
    }

    /// Hard-link a staged attachment to `destination`, or copy it after `read` checks it when linking fails.
    fn link_sidecar(
        &self,
        source: &Path,
        destination: &Path,
        read: fn(&Path) -> Result<Vec<u8>, OfflineError>,
    ) -> Result<(), OfflineError> {
        let _ = fs::remove_file(destination);
        if fs::hard_link(source, destination).is_ok() {
            sync_dir(&self.directory).map_err(|_| OfflineError::Storage)
        } else {
            let bytes = read(source)?;
            replace_file(destination, |file| file.write_all(&bytes))
        }
    }

    fn remove_orphaned_sidecars(&self, journal: &Journal) {
        let Ok(files) = fs::read_dir(&self.directory) else {
            return;
        };
        for path in files.filter_map(Result::ok).map(|file| file.path()) {
            if is_staged(&path) {
                let _ = fs::remove_file(path);
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            // A sidecar is named after its save's request ID, then its position or the audio suffix.
            let sidecar = stem.rsplit_once('-').and_then(|(id, index)| {
                let id = Uuid::parse_str(id).ok()?;
                journal
                    .pending
                    .iter()
                    .find(|save| save.request_id == id)
                    .map(|save| (save, index))
            });
            let orphaned = match path.extension().and_then(|ext| ext.to_str()) {
                Some("jpeg") => !sidecar
                    .is_some_and(|(save, index)| index.parse::<usize>().is_ok_and(|index| index < save.photos.added)),
                Some("m4a") => !sidecar
                    .is_some_and(|(save, index)| index == AUDIO_SIDECAR_SUFFIX && save.audio == QueuedAudio::Replace),
                _ => false,
            };
            if orphaned {
                let _ = fs::remove_file(path);
            }
        }
    }
}

impl Journal {
    fn remove_draft(&mut self, entry_id: Option<Uuid>) -> Option<LocalDraft> {
        if let Some(id) = entry_id {
            self.drafts.remove(&id)
        } else {
            self.new_draft.take()
        }
    }
}

pub fn account_key(backend: &str, scope: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(format!("{backend}\0{scope}").as_bytes()))
}

/// Reads one bounded JPEG from private storage.
pub fn read_photo(path: &Path) -> Result<Vec<u8>, OfflineError> {
    let mut bytes = Vec::new();
    let file = File::open(path).map_err(|_| OfflineError::Storage)?;
    std::io::Read::read_to_end(
        &mut std::io::Read::take(file, (api_types::PHOTO_MAX_BYTES as u64).saturating_add(1)),
        &mut bytes,
    )
    .map_err(|_| OfflineError::Storage)?;
    if bytes.len() > api_types::PHOTO_MAX_BYTES || !has_jpeg_markers(&bytes) {
        return Err(OfflineError::Storage);
    }
    Ok(bytes)
}

/// Reads one bounded audio clip from private storage and checks it like the backend does.
pub fn read_audio(path: &Path) -> Result<Vec<u8>, OfflineError> {
    let mut bytes = Vec::new();
    let file = File::open(path).map_err(|_| OfflineError::Storage)?;
    std::io::Read::read_to_end(
        &mut std::io::Read::take(file, (api_types::AUDIO_MAX_BYTES as u64).saturating_add(1)),
        &mut bytes,
    )
    .map_err(|_| OfflineError::Storage)?;
    api_types::inspect_m4a(&bytes).map_err(|_| OfflineError::Storage)?;
    Ok(bytes)
}

/// Identifies interrupted atomic writes in a locked private store directory.
pub fn is_staged(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(".fieldlog-stage-"))
}

/// Whether a journal that decodes from the bytes encodes and decodes back to the same journal, for the fuzz targets.
/// Bytes that do not decode count as a round trip.
#[cfg(feature = "fuzzing")]
pub fn journal_round_trips(bytes: &[u8]) -> bool {
    let Ok(journal) = serde_json::from_slice::<Journal>(bytes) else {
        return true;
    };
    let Ok(encoded) = serde_json::to_vec(&journal) else {
        return false;
    };
    serde_json::from_slice::<Journal>(&encoded)
        .ok()
        .and_then(|decoded| serde_json::to_vec(&decoded).ok())
        .is_some_and(|again| again == encoded)
}

pub fn read_json<T: Default + DeserializeOwned>(path: &Path) -> Result<T, OfflineError> {
    match File::open(path) {
        Ok(file) => serde_json::from_reader(BufReader::new(file)).map_err(|_| OfflineError::Storage),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(_) => Err(OfflineError::Storage),
    }
}

pub fn write_json(path: &Path, data: &impl Serialize) -> Result<(), OfflineError> {
    replace_file(path, |file| {
        let mut writer = BufWriter::new(file);
        serde_json::to_writer(&mut writer, data).map_err(io::Error::other)?;
        writer.flush()
    })
}

pub fn replace_file(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> Result<(), OfflineError> {
    let directory = path.parent().ok_or(OfflineError::Storage)?;
    let mut staged = NamedTempFile::with_prefix_in(".fieldlog-stage-", directory).map_err(|_| OfflineError::Storage)?;
    write(staged.as_file_mut()).map_err(|_| OfflineError::Storage)?;
    staged.as_file().sync_all().map_err(|_| OfflineError::Storage)?;
    // Persist uses an atomic rename within this directory.
    // The previous file remains on failure.
    staged.persist(path).map_err(|_| OfflineError::Storage)?;
    sync_dir(directory).map_err(|_| OfflineError::Storage)
}

#[cfg_attr(
    not(unix),
    expect(
        clippy::missing_const_for_fn,
        clippy::unnecessary_wraps,
        reason = "Unix fsyncs the directory with fallible I/O; non-Unix is a no-op"
    )
)]
pub fn sync_dir(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(directory)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}

/// Check a submitted photo change and split it into its journal record and the new JPEG bytes to stage.
/// `reused` more photos follow the new JPEGs from existing files.
fn queued_photos(
    photo: EntryPhotoEdit,
    is_edit: bool,
    reused: usize,
) -> Result<(QueuedPhotos, Vec<Vec<u8>>), OfflineError> {
    let (keep, jpegs) = match photo {
        EntryPhotoEdit::Keep => (None, Vec::new()),
        EntryPhotoEdit::Change { keep_photo_ids, add } => {
            let keep = keep_photo_ids
                .iter()
                .map(|id| parse_id(id))
                .collect::<Result<Vec<_>, _>>()?;
            (Some(keep), add)
        }
    };
    let kept = keep.as_ref().map_or(0, Vec::len);
    let added = jpegs.len().saturating_add(reused);
    if (!is_edit && kept > 0)
        || kept.saturating_add(added) > api_types::MAX_PHOTOS_PER_ENTRY
        || !jpegs
            .iter()
            .all(|jpeg| jpeg.len() <= api_types::PHOTO_MAX_BYTES && has_jpeg_markers(jpeg))
    {
        return Err(OfflineError::InvalidInput);
    }
    // A new note has nothing to keep, so it always sends only its new photos.
    let photos = QueuedPhotos {
        keep: keep.filter(|_| is_edit),
        added,
    };
    Ok((photos, jpegs))
}

/// Check a submitted audio change and split it into its journal record and the new clip to stage.
/// `reused` is whether the clip comes from an existing file, in which case the change itself keeps the clip.
fn queued_audio(
    audio: EntryAudioEdit,
    is_edit: bool,
    reused: bool,
) -> Result<(QueuedAudio, Option<Vec<u8>>), OfflineError> {
    match audio {
        EntryAudioEdit::Keep if reused => Ok((QueuedAudio::Replace, None)),
        EntryAudioEdit::Keep => Ok((QueuedAudio::Keep, None)),
        EntryAudioEdit::Remove if is_edit && !reused => Ok((QueuedAudio::Remove, None)),
        EntryAudioEdit::Replace { clip } if !reused && api_types::inspect_m4a(&clip).is_ok() => {
            Ok((QueuedAudio::Replace, Some(clip)))
        }
        EntryAudioEdit::Remove | EntryAudioEdit::Replace { .. } => Err(OfflineError::InvalidInput),
    }
}

fn lock_store() -> Result<MutexGuard<'static, ()>, OfflineError> {
    // Models can briefly coexist when switching backends. Serialize read-modify-write across handles.
    ACCESS.lock().map_err(|_| OfflineError::Storage)
}

fn parse_id(value: &str) -> Result<Uuid, OfflineError> {
    Uuid::parse_str(value).map_err(|_| OfflineError::InvalidInput)
}

fn optional_id(value: Option<&str>) -> Result<Option<Uuid>, OfflineError> {
    value.map(parse_id).transpose()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use crate::{EntryLocation, new_entry_id};

    use super::*;

    #[test]
    fn submissions_survive_restart_with_exact_bytes_and_stay_scoped_to_the_backend() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let store = OfflineStore::new(path, "https://example.org:443/api").unwrap();
        let draft = unfinished(None);
        store.save_draft(draft.clone()).unwrap();
        assert_eq!(store.draft(None).unwrap(), Some(draft));
        let mut first = submission(None);
        first.photo = EntryPhotoEdit::Change {
            keep_photo_ids: Vec::new(),
            add: vec![include_bytes!("../../../backend/tests/fixtures/photos/red.jpg").to_vec()],
        };
        let second = submission(None);
        store.enqueue(first.clone()).unwrap();
        store.enqueue(second.clone()).unwrap();
        drop(store);

        let store = OfflineStore::new(path, "https://EXAMPLE.org/api/").unwrap();
        let other = OfflineStore::new(path, "https://example.org/other/").unwrap();
        assert_eq!(store.draft(None).unwrap(), None);
        assert_eq!(other.pending_saves().unwrap(), Vec::<PendingSave>::new());
        assert_eq!(store.pending_saves().unwrap(), vec![first.clone(), second.clone()]);
        let photo_path = store.photo_paths(parse_id(&first.request_id).unwrap(), 1).remove(0);
        assert!(photo_path.exists());
        store.remove_pending(&first.request_id).unwrap();
        assert!(!photo_path.exists());
        assert_eq!(store.pending_saves().unwrap(), vec![second]);
    }

    #[test]
    fn queued_photo_lists_keep_their_order_and_files_after_restart() {
        let red = include_bytes!("../../../backend/tests/fixtures/photos/red.jpg").to_vec();
        let blue = include_bytes!("../../../backend/tests/fixtures/photos/blue-progressive.jpg").to_vec();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let store = OfflineStore::new(path, "https://example.org").unwrap();
        let kept = vec![new_entry_id(), new_entry_id()];
        let mut edit = submission(Some(new_entry_id()));
        edit.photo = EntryPhotoEdit::Change {
            keep_photo_ids: kept.clone(),
            add: vec![blue.clone(), red.clone()],
        };
        store.enqueue(edit.clone()).unwrap();
        drop(store);

        let store = OfflineStore::new(path, "https://example.org").unwrap();
        assert_eq!(store.pending_saves().unwrap(), vec![edit.clone()]);
        assert!(store.pending_metadata().unwrap()[0].has_photo);
        let upload = store.pending_upload(&edit.request_id).unwrap().unwrap();
        let kept_ids: Vec<Uuid> = kept.iter().map(|id| parse_id(id).unwrap()).collect();
        assert_eq!(upload.keep_photo_ids, Some(kept_ids));
        let files: Vec<Vec<u8>> = upload
            .photo_files
            .iter()
            .map(|file| read_photo(file).unwrap())
            .collect();
        assert_eq!(files, [blue, red]);
        store.remove_pending(&edit.request_id).unwrap();
        assert!(upload.photo_files.iter().all(|file| !file.exists()));
    }

    #[test]
    fn queued_photo_lists_reject_too_many_photos_or_kept_photos_on_a_new_note() {
        let red = include_bytes!("../../../backend/tests/fixtures/photos/red.jpg").to_vec();
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new(directory.path().to_str().unwrap(), "https://example.org").unwrap();
        let mut too_many = submission(Some(new_entry_id()));
        too_many.photo = EntryPhotoEdit::Change {
            keep_photo_ids: vec![new_entry_id(), new_entry_id()],
            add: vec![red.clone(), red.clone(), red.clone()],
        };
        let mut keeps_on_create = submission(None);
        keeps_on_create.photo = EntryPhotoEdit::Change {
            keep_photo_ids: vec![new_entry_id()],
            add: vec![red],
        };
        for save in [too_many, keeps_on_create] {
            assert!(matches!(store.enqueue(save), Err(OfflineError::InvalidInput)));
        }
        assert_eq!(store.pending_saves().unwrap(), Vec::<PendingSave>::new());
    }

    #[test]
    fn reviewed_replacement_keeps_order_drafts_and_exact_new_photo_after_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let store = OfflineStore::new_local(path).unwrap();
        let id = new_entry_id();
        let first = submission(None);
        let original = PendingSave {
            base_revision: Some(2),
            photo: EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: vec![include_bytes!("../../../backend/tests/fixtures/photos/red.jpg").to_vec()],
            },
            ..submission(Some(id.clone()))
        };
        let last = submission(None);
        for save in [&first, &original, &last] {
            store.enqueue(save.clone()).unwrap();
        }
        let unfinished = LocalDraft {
            base_revision: Some(1),
            ..unfinished(Some(id.clone()))
        };
        store.save_draft(unfinished.clone()).unwrap();
        let revised = PendingSave {
            base_revision: Some(5),
            photo: EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: vec![include_bytes!("../../../backend/tests/fixtures/photos/blue-progressive.jpg").to_vec()],
            },
            ..submission(Some(id.clone()))
        };
        store
            .replace_pending(original.request_id.clone(), revised.clone())
            .unwrap();
        let reopened = OfflineStore::new_local(path).unwrap();
        assert_eq!(
            reopened.pending_saves().unwrap(),
            [first.clone(), revised.clone(), last.clone()]
        );
        assert!(
            !reopened
                .photo_paths(parse_id(&original.request_id).unwrap(), 1)
                .remove(0)
                .exists()
        );
        assert_eq!(reopened.draft(Some(id)).unwrap(), Some(unfinished));
        let copy = submission(None);
        reopened
            .replace_pending(revised.request_id.clone(), copy.clone())
            .unwrap();
        assert_eq!(reopened.pending_saves().unwrap(), [first, copy, last]);
        assert!(
            !reopened
                .photo_paths(parse_id(&revised.request_id).unwrap(), 1)
                .remove(0)
                .exists()
        );
    }

    #[test]
    fn reviewed_create_retains_observation_when_the_replay_key_changes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let store = OfflineStore::new_local(path).unwrap();
        let first = submission(None);
        let expected = crate::submission_time(Uuid::parse_str(&first.request_id).unwrap()).unwrap();
        store.enqueue(first.clone()).unwrap();
        let retry = submission(None);
        store.replace_pending(first.request_id, retry.clone()).unwrap();
        let queued = OfflineStore::new_local(path)
            .unwrap()
            .pending_saves()
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(queued.request_id, retry.request_id);
        assert_eq!(queued.draft.observed_at, Some(expected));
    }

    #[test]
    fn failed_review_preserves_original_and_never_replaces_an_unrelated_request() {
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new_local(directory.path().to_str().unwrap()).unwrap();
        let original = PendingSave {
            photo: EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: vec![include_bytes!("../../../backend/tests/fixtures/photos/red.jpg").to_vec()],
            },
            ..submission(None)
        };
        let unrelated = submission(None);
        store.enqueue(original.clone()).unwrap();
        store.enqueue(unrelated.clone()).unwrap();
        assert!(
            store
                .replace_pending(original.request_id.clone(), original.clone())
                .is_err()
        );
        assert!(
            store
                .replace_pending(original.request_id.clone(), unrelated.clone())
                .is_err()
        );
        assert!(store.replace_pending(new_entry_id(), submission(None)).is_err());
        let invalid_key = PendingSave {
            request_id: Uuid::nil().to_string(),
            ..submission(None)
        };
        assert!(matches!(
            store.replace_pending(original.request_id.clone(), invalid_key),
            Err(OfflineError::InvalidInput)
        ));
        let replacement = PendingSave {
            request_id: new_entry_id(),
            ..original.clone()
        };
        fs::create_dir(
            store
                .photo_paths(parse_id(&replacement.request_id).unwrap(), 1)
                .remove(0),
        )
        .unwrap();
        assert!(matches!(
            store.replace_pending(original.request_id.clone(), replacement),
            Err(OfflineError::Storage)
        ));
        assert_eq!(store.pending_saves().unwrap(), [original, unrelated]);
    }

    #[test]
    fn discarding_a_store_removes_only_its_own_data() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let deleted = OfflineStore::new_for_account(path, "https://example.org", "deleted").unwrap();
        let other = OfflineStore::new_for_account(path, "https://example.org", "other").unwrap();
        let mut save = submission(None);
        save.photo = EntryPhotoEdit::Change {
            keep_photo_ids: Vec::new(),
            add: vec![include_bytes!("../../../backend/tests/fixtures/photos/red.jpg").to_vec()],
        };
        for store in [&deleted, &other] {
            store.save_draft(unfinished(None)).unwrap();
            store.enqueue(save.clone()).unwrap();
        }

        deleted.discard().unwrap();

        assert_eq!(deleted.draft(None).unwrap(), None);
        assert_eq!(deleted.pending_saves().unwrap(), Vec::<PendingSave>::new());
        assert!(
            !deleted
                .photo_paths(parse_id(&save.request_id).unwrap(), 1)
                .remove(0)
                .exists()
        );
        assert_eq!(other.pending_saves().unwrap(), vec![save]);
        deleted.enqueue(submission(None)).unwrap();
    }

    #[test]
    fn a_rejected_enqueue_keeps_the_unfinished_draft() {
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new(directory.path().to_str().unwrap(), "http://localhost").unwrap();
        let id = new_entry_id();
        let edit = PendingSave {
            base_revision: Some(3),
            ..submission(Some(id.clone()))
        };
        store.enqueue(edit.clone()).unwrap();
        assert_eq!(store.pending_saves().unwrap(), vec![edit]);
        let revised_create = PendingSave {
            base_revision: Some(3),
            ..submission(None)
        };
        assert!(matches!(store.enqueue(revised_create), Err(OfflineError::InvalidInput)));
        let draft = unfinished(Some(id.clone()));
        store.save_draft(draft.clone()).unwrap();
        assert!(matches!(
            store.enqueue(submission(Some(id.clone()))),
            Err(OfflineError::AlreadyPending)
        ));
        assert_eq!(store.draft(Some(id.clone())).unwrap(), Some(draft));
        store.remove_draft(Some(id.clone())).unwrap();
        assert_eq!(store.draft(Some(id)).unwrap(), None);
        assert_eq!(store.pending_saves().unwrap().len(), 1);
    }

    #[test]
    fn account_scoped_stores_do_not_share_legacy_or_other_account_data() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let backend = "https://example.org";
        let legacy = OfflineStore::new(path, backend).unwrap();
        let first = OfflineStore::new_for_account(path, backend, "identity-one").unwrap();
        let second = OfflineStore::new_for_account(path, backend, "identity-two").unwrap();

        let legacy_draft = LocalDraft {
            note: "legacy".into(),
            ..unfinished(None)
        };
        let first_draft = LocalDraft {
            note: "first account".into(),
            ..unfinished(None)
        };
        legacy.save_draft(legacy_draft.clone()).unwrap();
        first.save_draft(first_draft.clone()).unwrap();

        assert_eq!(legacy.draft(None).unwrap(), Some(legacy_draft));
        assert_eq!(first.draft(None).unwrap(), Some(first_draft));
        assert_eq!(second.draft(None).unwrap(), None);
        assert!(matches!(
            OfflineStore::new_for_account(path, backend, ""),
            Err(OfflineError::InvalidInput)
        ));
    }

    #[test]
    fn full_queue_leaves_the_new_draft_intact() {
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new(directory.path().to_str().unwrap(), "http://localhost").unwrap();
        for _ in 0..MAX_PENDING {
            store.enqueue(submission(None)).unwrap();
        }
        let draft = unfinished(None);
        store.save_draft(draft.clone()).unwrap();
        assert!(matches!(store.enqueue(submission(None)), Err(OfflineError::QueueFull)));
        assert_eq!(store.draft(None).unwrap(), Some(draft));
        assert_eq!(store.pending_saves().unwrap().len(), MAX_PENDING);
    }

    #[test]
    fn concurrent_cache_merges_keep_every_note() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let store = OfflineStore::new(path, "http://localhost").unwrap();
        let removed = cached("Deleted elsewhere", 0);
        store.cache_entries(vec![removed.clone()]).unwrap();
        let writers: Vec<_> = (1..=8)
            .map(|second| {
                let store = Arc::clone(&store);
                std::thread::spawn(move || {
                    for offset in 0..10 {
                        let entry = cached("Synced", second * 100 + offset);
                        store.merge_cached_entries(vec![entry], Vec::new()).unwrap();
                    }
                })
            })
            .collect();
        store.merge_cached_entries(Vec::new(), vec![removed.id]).unwrap();
        for writer in writers {
            writer.join().unwrap();
        }
        let entries = store.cached_entries().unwrap();
        assert_eq!(entries.len(), 80);
        assert!(entries.windows(2).all(|pair| pair[0].created_at >= pair[1].created_at));

        let mut edited = entries[3].clone();
        edited.title = "Edited".into();
        store.merge_cached_entries(vec![edited.clone()], Vec::new()).unwrap();
        let entries = store.cached_entries().unwrap();
        assert_eq!(entries.len(), 80);
        assert_eq!(entries[3], edited);
    }

    #[test]
    fn confirmed_snapshot_is_separate_and_corrupt_journal_is_set_aside() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let store = OfflineStore::new(path, "http://localhost").unwrap();
        let snapshot = vec![LogEntry {
            id: new_entry_id(),
            revision: 1,
            title: "Confirmed".into(),
            note: None,
            observed_at: None,
            created_at: SystemTime::UNIX_EPOCH,
            location: None,
            photos: vec![crate::EntryPhoto {
                id: Uuid::now_v7().to_string(),
                byte_size: 12,
            }],
            tags: Vec::new(),
            audio: None,
        }];
        store.cache_entries(snapshot.clone()).unwrap();
        let reopened = OfflineStore::new(path, "http://localhost/").unwrap();
        assert_eq!(reopened.cached_entries().unwrap(), snapshot);
        let journal_path = store.directory.join("journal.json");
        fs::write(&journal_path, b"damaged").unwrap();
        store.save_draft(unfinished(None)).unwrap();
        assert_eq!(store.draft(None).unwrap(), Some(unfinished(None)));
        let set_aside: Vec<_> = fs::read_dir(&store.directory)
            .unwrap()
            .map(|file| file.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("journal.corrupt-"))
            })
            .collect();
        assert_eq!(set_aside.len(), 1);
        assert_eq!(fs::read(set_aside[0].join("journal.json")).unwrap(), b"damaged");
    }

    #[test]
    fn a_corrupt_journal_is_set_aside_together_with_its_queued_attachments() {
        let clip = include_bytes!("../../api-types/tests/fixtures/audio/two-seconds.m4a").to_vec();
        let jpeg = vec![0xff, 0xd8, 0x00, 0xff, 0xd9];
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let store = OfflineStore::new(path, "https://example.org").unwrap();
        store
            .enqueue(PendingSave {
                photo: EntryPhotoEdit::Change {
                    keep_photo_ids: Vec::new(),
                    add: vec![jpeg.clone()],
                },
                audio: EntryAudioEdit::Replace { clip: clip.clone() },
                ..submission(None)
            })
            .unwrap();
        let store_directory = store.directory.clone();
        fs::write(store_directory.join("journal.json"), b"damaged").unwrap();
        drop(store);

        let reopened = OfflineStore::new(path, "https://example.org").unwrap();
        assert_eq!(reopened.pending_saves().unwrap(), Vec::new());
        let [set_aside] = fs::read_dir(&store_directory)
            .unwrap()
            .map(|file| file.unwrap().path())
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let mut kept: Vec<Vec<u8>> = fs::read_dir(&set_aside)
            .unwrap()
            .map(|file| fs::read(file.unwrap().path()).unwrap())
            .collect();
        kept.sort();
        let mut expected = vec![b"damaged".to_vec(), jpeg, clip];
        expected.sort();
        assert_eq!(kept, expected);
        // The set-aside files stay through later opens.
        drop(reopened);
        OfflineStore::new(path, "https://example.org").unwrap();
        assert_eq!(fs::read_dir(&set_aside).unwrap().count(), 3);
    }

    #[test]
    fn an_unparsable_snapshot_reads_as_empty_and_does_not_block_the_queue() {
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new(directory.path().to_str().unwrap(), "https://example.org").unwrap();
        fs::write(store.directory.join("entries.json"), b"damaged").unwrap();
        assert_eq!(store.cached_entries().unwrap(), Vec::new());
        store
            .enqueue(PendingSave {
                base_revision: Some(1),
                ..submission(Some(new_entry_id()))
            })
            .unwrap();
        let saved = cached("Confirmed", 1);
        store.merge_cached_entries(vec![saved.clone()], Vec::new()).unwrap();
        assert_eq!(store.cached_entries().unwrap(), vec![saved]);
    }

    #[test]
    fn queue_rows_show_when_each_save_was_queued_and_whether_it_carries_a_photo() {
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new_local(directory.path().to_str().unwrap()).unwrap();
        let before = SystemTime::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap();
        let with_photo = PendingSave {
            photo: EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: vec![include_bytes!("../../../backend/tests/fixtures/photos/red.jpg").to_vec()],
            },
            ..submission(None)
        };
        store.enqueue(with_photo).unwrap();
        store.enqueue(submission(None)).unwrap();
        let rows = store.pending_metadata().unwrap();
        assert_eq!(rows.iter().map(|row| row.has_photo).collect::<Vec<_>>(), [true, false]);
        assert!(
            rows.iter()
                .all(|row| row.queued_at.is_some_and(|queued| queued >= before))
        );
    }

    #[test]
    fn missing_attachment_does_not_block_listing_or_independent_reads() {
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new_local(directory.path().to_str().unwrap()).unwrap();
        let broken = PendingSave {
            photo: EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: vec![include_bytes!("../../../backend/tests/fixtures/photos/red.jpg").to_vec()],
            },
            ..submission(None)
        };
        let other = submission(None);
        store.enqueue(broken.clone()).unwrap();
        store.enqueue(other.clone()).unwrap();
        fs::remove_file(store.photo_paths(parse_id(&broken.request_id).unwrap(), 1).remove(0)).unwrap();
        assert_eq!(store.pending_metadata().unwrap().len(), 2);
        assert!(store.pending_save(&broken.request_id).is_err());
        assert_eq!(store.pending_save(&other.request_id).unwrap(), Some(other));
    }

    #[test]
    fn conflict_markers_survive_restart_and_clear_on_replacement_or_removal() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let store = OfflineStore::new_local(path).unwrap();
        let id = new_entry_id();
        let first = PendingSave {
            base_revision: Some(1),
            ..submission(Some(id.clone()))
        };
        let second = submission(None);
        store.enqueue(first.clone()).unwrap();
        store.enqueue(second.clone()).unwrap();
        store.mark_conflict(&first.request_id).unwrap();
        drop(store);

        let reopened = OfflineStore::new_local(path).unwrap();
        let first_uuid = parse_id(&first.request_id).unwrap();
        assert_eq!(reopened.conflict_ids().unwrap(), BTreeSet::from([first_uuid]));

        let revised = PendingSave {
            base_revision: Some(2),
            ..submission(Some(id))
        };
        reopened.replace_pending(first.request_id, revised).unwrap();
        assert_eq!(reopened.conflict_ids().unwrap(), BTreeSet::new());

        reopened.mark_conflict(&second.request_id).unwrap();
        assert_eq!(
            reopened.conflict_ids().unwrap(),
            BTreeSet::from([parse_id(&second.request_id).unwrap()])
        );
        reopened.remove_pending(&second.request_id).unwrap();
        assert_eq!(reopened.conflict_ids().unwrap(), BTreeSet::new());
    }

    #[test]
    fn a_queued_delete_supersedes_an_edit_and_blocks_editing() {
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new(directory.path().to_str().unwrap(), "https://example.org").unwrap();
        let entry_id = new_entry_id();
        let cached = LogEntry {
            id: entry_id.clone(),
            revision: 4,
            title: "Heron".into(),
            note: None,
            created_at: std::time::UNIX_EPOCH,
            observed_at: None,
            location: None,
            photos: Vec::new(),
            tags: Vec::new(),
            audio: None,
        };
        store.cache_entries(vec![cached]).unwrap();
        let mut edit = submission(Some(entry_id.clone()));
        edit.base_revision = Some(3);
        edit.photo = EntryPhotoEdit::Change {
            keep_photo_ids: Vec::new(),
            add: vec![include_bytes!("../../../backend/tests/fixtures/photos/red.jpg").to_vec()],
        };
        store.enqueue(edit.clone()).unwrap();
        store.save_draft(unfinished(Some(entry_id.clone()))).unwrap();

        store.enqueue_delete(&entry_id, Some(4)).unwrap();
        let pending = store.pending_metadata().unwrap();
        assert_eq!(pending.len(), 1);
        let delete = &pending[0];
        assert!(delete.is_delete);
        assert_eq!(delete.title, "Heron");
        assert!(!delete.has_photo);
        let queued = store.pending_save(&delete.request_id).unwrap().unwrap();
        assert!(queued.is_delete);
        // The delete applies to the revision the superseded edit started from.
        assert_eq!(queued.base_revision, Some(3));
        assert!(!store.photo_paths(parse_id(&edit.request_id).unwrap(), 1)[0].exists());
        assert_eq!(store.draft(Some(entry_id.clone())).unwrap(), None);
        assert_eq!(store.cached_entries().unwrap(), Vec::new());

        assert!(matches!(
            store.enqueue_delete(&entry_id, None),
            Err(OfflineError::AlreadyPending)
        ));
        assert!(matches!(
            store.enqueue(submission(Some(entry_id))),
            Err(OfflineError::AlreadyPending)
        ));
        let mut forged = submission(None);
        forged.is_delete = true;
        assert!(matches!(store.enqueue(forged), Err(OfflineError::InvalidInput)));
    }

    #[test]
    fn queued_clips_are_checked_kept_after_restart_and_removed_with_their_save() {
        let clip = include_bytes!("../../api-types/tests/fixtures/audio/two-seconds.m4a").to_vec();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let store = OfflineStore::new(path, "https://example.org").unwrap();
        let edit_of = || Some(new_entry_id());
        let with_audio = |entry_id, audio| PendingSave {
            audio,
            ..submission(entry_id)
        };
        for rejected in [
            with_audio(None, EntryAudioEdit::Remove),
            with_audio(
                None,
                EntryAudioEdit::Replace {
                    clip: b"noise".to_vec(),
                },
            ),
            with_audio(edit_of(), EntryAudioEdit::Replace { clip: Vec::new() }),
        ] {
            assert!(matches!(store.enqueue(rejected), Err(OfflineError::InvalidInput)));
        }
        let created = with_audio(None, EntryAudioEdit::Replace { clip });
        let removed = PendingSave {
            base_revision: Some(1),
            ..with_audio(edit_of(), EntryAudioEdit::Remove)
        };
        store.enqueue(created.clone()).unwrap();
        store.enqueue(removed.clone()).unwrap();
        let created_id = parse_id(&created.request_id).unwrap();
        let sidecar = store.audio_path(created_id);
        assert!(sidecar.is_file());
        // A sidecar that no save references, such as one left by an interrupted replacement, is removed on open.
        let orphan = store.audio_path(Uuid::now_v7());
        fs::copy(&sidecar, &orphan).unwrap();
        drop(store);

        let store = OfflineStore::new(path, "https://example.org").unwrap();
        assert!(!orphan.exists());
        assert_eq!(store.pending_saves().unwrap(), vec![created.clone(), removed.clone()]);
        let upload = store.pending_upload(&created.request_id).unwrap().unwrap();
        assert_eq!(
            (upload.keep_audio, upload.audio_file.as_deref()),
            (Some(false), Some(sidecar.as_path()))
        );
        let upload = store.pending_upload(&removed.request_id).unwrap().unwrap();
        assert_eq!((upload.keep_audio, upload.audio_file.as_deref()), (Some(false), None));
        assert_eq!(upload.audio_edit().unwrap(), EntryAudioEdit::Remove);
        assert_eq!(
            store
                .pending_metadata()
                .unwrap()
                .iter()
                .map(|row| row.has_audio)
                .collect::<Vec<_>>(),
            [true, false]
        );
        store.remove_pending(&created.request_id).unwrap();
        assert!(!sidecar.exists());
    }

    const RED_JPEG: &[u8] = include_bytes!("../../../backend/tests/fixtures/photos/red.jpg");
    const CLIP: &[u8] = include_bytes!("../../api-types/tests/fixtures/audio/two-seconds.m4a");

    #[test]
    fn reopening_a_store_removes_only_orphaned_sidecars() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let store = OfflineStore::new(path, "https://example.org").unwrap();
        let mut with_media = submission(None);
        with_media.photo = EntryPhotoEdit::Change {
            keep_photo_ids: Vec::new(),
            add: vec![RED_JPEG.to_vec()],
        };
        with_media.audio = EntryAudioEdit::Replace { clip: CLIP.to_vec() };
        let without_media = submission(None);
        store.enqueue(with_media.clone()).unwrap();
        store.enqueue(without_media.clone()).unwrap();
        let files = store.store_directory().to_path_buf();
        drop(store);

        let kept = [
            format!("{}-0.jpeg", with_media.request_id),
            format!("{}-audio.m4a", with_media.request_id),
        ];
        let orphaned = [
            format!("{}-1.jpeg", with_media.request_id),
            format!("{}-0.jpeg", Uuid::now_v7()),
            format!("{}-audio.m4a", without_media.request_id),
            ".fieldlog-stage-interrupted".to_owned(),
        ];
        for name in &orphaned {
            std::fs::write(files.join(name), b"left over").unwrap();
        }
        OfflineStore::new(path, "https://example.org").unwrap();
        for name in kept {
            assert!(files.join(&name).exists(), "{name}");
        }
        for name in orphaned {
            assert!(!files.join(&name).exists(), "{name}");
        }
    }

    #[test]
    fn stored_photos_may_fill_the_3_mb_limit_but_must_be_jpegs() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("photo.jpeg");
        let photo = |len: usize| {
            let mut jpeg = vec![0; len];
            jpeg[..2].copy_from_slice(&[0xff, 0xd8]);
            jpeg[len - 2..].copy_from_slice(&[0xff, 0xd9]);
            jpeg
        };
        std::fs::write(&file, photo(3_000_000)).unwrap();
        assert_eq!(read_photo(&file).unwrap().len(), 3_000_000);
        std::fs::write(&file, photo(3_000_001)).unwrap();
        assert!(matches!(read_photo(&file), Err(OfflineError::Storage)));
        std::fs::write(&file, b"not a jpeg").unwrap();
        assert!(matches!(read_photo(&file), Err(OfflineError::Storage)));
    }

    #[test]
    fn unreadable_files_are_storage_errors_but_missing_ones_are_empty() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("transfers.json");
        assert_eq!(read_json::<Vec<String>>(&file).unwrap(), Vec::<String>::new());
        std::fs::write(&file, b"[]").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = read_json::<Vec<String>>(&file);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(unreadable, Err(OfflineError::Storage)));
    }

    #[test]
    fn a_damaged_snapshot_reads_as_empty_but_an_unreadable_one_is_an_error() {
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new(directory.path().to_str().unwrap(), "https://example.org").unwrap();
        let snapshot = store.store_directory().join("entries.json");
        assert_eq!(store.cached_entries().unwrap(), Vec::<LogEntry>::new());
        std::fs::write(&snapshot, b"not json").unwrap();
        assert_eq!(store.cached_entries().unwrap(), Vec::<LogEntry>::new());

        std::fs::set_permissions(&snapshot, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unopenable = store.cached_entries();
        std::fs::set_permissions(&snapshot, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(unopenable, Err(OfflineError::Storage)));

        std::fs::remove_file(&snapshot).unwrap();
        std::fs::create_dir(&snapshot).unwrap();
        assert!(matches!(store.cached_entries(), Err(OfflineError::Storage)));
    }

    #[test]
    fn a_journal_that_cannot_be_read_is_an_error_rather_than_corruption() {
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new(directory.path().to_str().unwrap(), "https://example.org").unwrap();
        std::fs::create_dir(store.store_directory().join("journal.json")).unwrap();
        assert!(matches!(store.pending_metadata(), Err(OfflineError::Storage)));
    }

    #[test]
    fn queued_photos_must_be_jpegs() {
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new(directory.path().to_str().unwrap(), "https://example.org").unwrap();
        let mut save = submission(None);
        save.photo = EntryPhotoEdit::Change {
            keep_photo_ids: Vec::new(),
            add: vec![b"not a jpeg".to_vec()],
        };
        assert!(matches!(store.enqueue(save), Err(OfflineError::InvalidInput)));
    }

    #[test]
    fn saves_need_a_version_7_request_id() {
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new(directory.path().to_str().unwrap(), "https://example.org").unwrap();
        let mut save = submission(None);
        save.request_id = Uuid::new_v4().to_string();
        assert!(matches!(store.enqueue(save), Err(OfflineError::InvalidInput)));
    }

    #[test]
    fn a_reviewed_edit_cannot_move_to_another_note() {
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new(directory.path().to_str().unwrap(), "https://example.org").unwrap();
        let mut original = submission(Some(new_entry_id()));
        original.base_revision = Some(1);
        store.enqueue(original.clone()).unwrap();
        let mut moved = submission(Some(new_entry_id()));
        moved.base_revision = Some(2);
        let reuse = ReusedMedia {
            photos: false,
            audio: false,
        };
        assert!(matches!(
            store.replace_pending_preserving_media(&original.request_id, moved, reuse),
            Err(OfflineError::InvalidInput)
        ));
    }

    #[test]
    fn account_scopes_hold_at_most_128_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        OfflineStore::new_for_account(path, "https://example.org", &"a".repeat(128)).unwrap();
        for scope in [String::new(), "a".repeat(129)] {
            assert!(matches!(
                OfflineStore::new_for_account(path, "https://example.org", &scope),
                Err(OfflineError::InvalidInput)
            ));
        }
    }

    #[test]
    fn a_finished_import_may_be_queued_again() {
        let directory = tempfile::tempdir().unwrap();
        let store = OfflineStore::new(directory.path().to_str().unwrap(), "https://example.org").unwrap();
        let import = submission(None);
        let request_id = import.request_id.clone();
        store.queue_import_with_media_files(import.clone(), &[], None).unwrap();
        store.remove_pending(&request_id).unwrap();
        store.queue_import_with_media_files(import.clone(), &[], None).unwrap();
        assert_eq!(store.pending_saves().unwrap(), Vec::<PendingSave>::new());

        store.finish_import(Uuid::parse_str(&request_id).unwrap()).unwrap();
        store.queue_import_with_media_files(import.clone(), &[], None).unwrap();
        assert_eq!(store.pending_saves().unwrap(), vec![import]);
    }

    #[test]
    fn queued_uploads_keep_or_change_photos_as_queued() {
        let directory = tempfile::tempdir().unwrap();
        let sidecar = directory.path().join("photo.jpeg");
        std::fs::write(&sidecar, RED_JPEG).unwrap();
        let kept = Uuid::now_v7();
        let upload = |keep_photo_ids: Option<Vec<Uuid>>, photo_files: Vec<PathBuf>| QueuedUpload {
            request_id: Uuid::now_v7(),
            entry_id: Some(Uuid::now_v7()),
            draft: submission(None).draft,
            keep_photo_ids,
            photo_files,
            keep_audio: None,
            audio_file: None,
            base_revision: Some(1),
            delete: false,
        };
        assert_eq!(upload(None, Vec::new()).photo_edit().unwrap(), EntryPhotoEdit::Keep);
        assert_eq!(
            upload(None, vec![sidecar]).photo_edit().unwrap(),
            EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: vec![RED_JPEG.to_vec()],
            }
        );
        assert_eq!(
            upload(Some(vec![kept]), Vec::new()).photo_edit().unwrap(),
            EntryPhotoEdit::Change {
                keep_photo_ids: vec![kept.to_string()],
                add: Vec::new(),
            }
        );
    }

    #[test]
    fn stores_that_cannot_be_deleted_report_a_storage_error() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let path = root.to_str().unwrap();
        let store = OfflineStore::new_for_account(path, "https://example.org", "alice").unwrap();
        store.enqueue(submission(None)).unwrap();
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o500)).unwrap();
        let discarded = store.discard();
        let purged = OfflineStore::purge_account(root, "https://example.org/", "alice");
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(discarded, Err(OfflineError::Storage)));
        assert!(matches!(purged, Err(OfflineError::Storage)));

        OfflineStore::purge_account(root, "https://example.org/", "alice").unwrap();
        OfflineStore::purge_account(root, "https://example.org/", "alice").unwrap();
        assert!(!store.store_directory().exists());
        store.discard().unwrap();
    }

    fn unfinished(entry_id: Option<String>) -> LocalDraft {
        LocalDraft {
            entry_id,
            title: String::new(),
            note: "Unfinished".into(),
            remove_location: true,
            keep_photo_ids: Some(Vec::new()),
            base_revision: None,
            tags: vec!["birds".into(), "lake".into()],
            remove_audio: false,
        }
    }

    fn submission(entry_id: Option<String>) -> PendingSave {
        PendingSave {
            request_id: new_entry_id(),
            entry_id,
            draft: EntryDraft {
                observed_at: None,
                title: "Unsent".into(),
                note: None,
                location: Some(EntryLocation {
                    latitude: 60.0,
                    longitude: 24.0,
                }),
                tags: Vec::new(),
            },
            photo: EntryPhotoEdit::Keep,
            base_revision: None,
            is_delete: false,
            audio: EntryAudioEdit::Keep,
        }
    }

    fn cached(title: &str, created_secs: u64) -> LogEntry {
        LogEntry {
            id: new_entry_id(),
            revision: 1,
            title: title.into(),
            note: None,
            observed_at: None,
            created_at: SystemTime::UNIX_EPOCH
                .checked_add(std::time::Duration::from_secs(created_secs))
                .unwrap(),
            location: None,
            photos: Vec::new(),
            tags: Vec::new(),
            audio: None,
        }
    }
}

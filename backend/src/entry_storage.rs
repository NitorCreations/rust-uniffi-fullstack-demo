//! Reads and writes of a note together with its stored photos and audio clip,
//! shared by the JSON API and the browser notebook.

use std::sync::Arc;

use api_types::{Entry, NewEntry, UpdateEntry};
use axum::body::Bytes;
use futures_util::future::join_all;
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use tokio::sync::{Notify, OwnedSemaphorePermit};
use uuid::Uuid;

use crate::db::{self, AddedAudio, AddedMedia, AddedPhoto, MediaDigests, MediaId, UpdateOutcome};
use crate::errors::ApiError;
use crate::photo;
use crate::photo_store::{ObjectKind, PhotoStore, UncommittedObject};

/// The storage a note write touches.
pub struct NoteStorage<'a> {
    /// Postgres connection pool.
    pub pool: &'a PgPool,
    /// Private object storage for entry photos and audio clips.
    pub photos: &'a Arc<PhotoStore>,
    /// Wakes the object deletion worker after a write removes or replaces a photo or clip.
    pub photo_delete_notify: &'a Arc<Notify>,
}

/// The validated photos and audio clip sent with one write.
#[derive(Default)]
pub struct EntryMedia {
    /// Validated JPEG bytes, in display order.
    pub photos: Vec<Bytes>,
    /// The validated audio clip, if the write sent one.
    pub audio: Option<ValidatedAudio>,
}

/// An audio clip that passed [`api_types::inspect_m4a`].
pub struct ValidatedAudio {
    /// The clip's bytes, unchanged.
    pub bytes: Bytes,
    /// The clip's playing time in milliseconds.
    pub duration_ms: u32,
}

/// The objects uploaded for one write, before it commits.
#[derive(Default)]
struct UploadedMedia {
    photos: Vec<UncommittedObject>,
    audio: Option<UncommittedObject>,
}

impl EntryMedia {
    /// Hash each photo and the clip once.
    /// The replay receipt, the stored object metadata, and the storage request all use these digests.
    fn digests(&self) -> MediaDigests {
        MediaDigests {
            photos: self.photos.iter().map(|jpeg| Sha256::digest(jpeg).into()).collect(),
            audio: self.audio.as_ref().map(|audio| Sha256::digest(&audio.bytes).into()),
        }
    }
}

/// Read the bytes of one of the account's entry photos or its audio clip.
///
/// Returns `None` when the account has no such entry, photo, or clip, or when the stored object is gone.
///
/// # Errors
/// Returns [`ApiError::Database`] when the lookup fails,
/// and [`ApiError::PhotoStorage`] after logging why the object could not be read.
pub async fn load_entry_object(
    pool: &PgPool,
    photos: &PhotoStore,
    owner: Uuid,
    entry: Uuid,
    media: MediaId,
) -> Result<Option<Vec<u8>>, ApiError> {
    let Some(object) = db::get_entry_object_ref(pool, owner, entry, media).await? else {
        return Ok(None);
    };
    photos.get(&object.object_key, &object.sha256).await.map_err(|error| {
        let kind = match media {
            MediaId::Photo(_) => "photo",
            MediaId::Audio(_) => "audio",
        };
        tracing::error!(reason = %error, kind, "stored object retrieval failed");
        ApiError::PhotoStorage
    })
}

/// Validate the received JPEGs, holding the upload's memory permit through validation.
/// The photos are checked side by side, as far as the decoder slots allow.
///
/// # Errors
/// Returns the validation error of the first invalid photo in the order they were sent.
pub async fn validate_photos(raw: Vec<Vec<u8>>, permit: &Arc<OwnedSemaphorePermit>) -> Result<Vec<Bytes>, ApiError> {
    join_all(raw.into_iter().map(|jpeg| photo::validate(jpeg, Arc::clone(permit))))
        .await
        .into_iter()
        .map(|validated| validated.map(Bytes::from))
        .collect()
}

/// Check that a received audio part is a short AAC clip.
///
/// # Errors
/// Returns [`ApiError::InvalidAudio`] when [`api_types::inspect_m4a`] refuses the clip.
pub fn validate_audio(bytes: Vec<u8>) -> Result<ValidatedAudio, ApiError> {
    let info = api_types::inspect_m4a(&bytes).map_err(ApiError::InvalidAudio)?;
    Ok(ValidatedAudio {
        bytes: Bytes::from(bytes),
        duration_ms: info.duration_ms,
    })
}

/// Create an entry with its photos and audio clip, unless a receipt shows the same create was already applied.
///
/// The objects are uploaded before the database insert and deleted again if the insert does not keep them.
///
/// # Errors
/// Returns the receipt, storage, quota, or database error that stopped the write.
pub async fn write_create(
    storage: NoteStorage<'_>,
    owner: Uuid,
    entry: &NewEntry,
    media: &EntryMedia,
) -> Result<Entry, ApiError> {
    let digests = media.digests();
    if let Some(replayed) = db::find_replayed_create(storage.pool, owner, entry, &digests).await? {
        return Ok(replayed);
    }
    let created = write_with_media(
        &storage,
        media,
        &digests,
        async |added| db::insert_entry(storage.pool, owner, entry, added).await,
        |outcome| !outcome.replayed,
    )
    .await?;
    Ok(created.entry)
}

/// Replace an entry's content, photos, and audio clip, unless a receipt shows the same edit was already applied.
///
/// New objects are uploaded before the database update and deleted again if the update does not keep them.
///
/// # Errors
/// Returns the receipt, storage, quota, or database error that stopped the write.
pub async fn write_update(
    storage: NoteStorage<'_>,
    owner: Uuid,
    id: Uuid,
    expected_revision: Option<u64>,
    update: &UpdateEntry,
    media: &EntryMedia,
) -> Result<UpdateOutcome, ApiError> {
    let digests = media.digests();
    if let Some(entry) = db::find_replayed_update(storage.pool, owner, id, expected_revision, update, &digests).await? {
        return Ok(UpdateOutcome::Updated {
            entry: Box::new(entry),
            replayed: true,
        });
    }
    let outcome = write_with_media(
        &storage,
        media,
        &digests,
        async |added| db::update_entry(storage.pool, owner, id, expected_revision, update, added).await,
        wrote_update,
    )
    .await?;
    if wrote_update(&outcome)
        && (update.keep_photo_ids.is_some() || update.keep_audio == Some(false) || media.audio.is_some())
    {
        storage.photo_delete_notify.notify_one();
    }
    Ok(outcome)
}

/// Whether an update changed the entry, as opposed to replaying an earlier update or refusing the change.
const fn wrote_update(outcome: &UpdateOutcome) -> bool {
    matches!(outcome, UpdateOutcome::Updated { replayed: false, .. })
}

/// Upload the write's objects, run `write` with them, and keep them only when `stored` says the write holds them.
///
/// The objects are discarded when the write fails, replays an earlier write, or refuses the change.
async fn write_with_media<T>(
    storage: &NoteStorage<'_>,
    media: &EntryMedia,
    digests: &MediaDigests,
    write: impl AsyncFnOnce(&AddedMedia<'_>) -> Result<T, ApiError>,
    stored: impl FnOnce(&T) -> bool,
) -> Result<T, ApiError> {
    let uploaded = upload_media(storage, media, digests).await?;
    let result = match added_media(&uploaded, media) {
        Some(added) => write(&added).await,
        None => Err(ApiError::PhotoStorage),
    };
    let kept = result.as_ref().is_ok_and(stored);
    settle_media(uploaded, kept).await;
    result
}

/// Upload every photo and the audio clip at once under reserved keys,
/// discarding the ones that arrived if any of them fails.
async fn upload_media(
    storage: &NoteStorage<'_>,
    media: &EntryMedia,
    digests: &MediaDigests,
) -> Result<UploadedMedia, ApiError> {
    let upload = |kind, bytes: &Bytes, sha256: [u8; 32]| {
        UncommittedObject::upload(
            storage.pool,
            storage.photos,
            storage.photo_delete_notify,
            kind,
            bytes.clone(),
            sha256,
        )
    };
    let photos = media
        .photos
        .iter()
        .zip(&digests.photos)
        .map(|(jpeg, sha256)| upload(ObjectKind::Photo, jpeg, *sha256));
    let audio = media
        .audio
        .as_ref()
        .zip(digests.audio)
        .map(|(audio, sha256)| upload(ObjectKind::Audio, &audio.bytes, sha256));
    let (photos, audio) = tokio::join!(join_all(photos), async {
        match audio {
            Some(upload) => Some(upload.await),
            None => None,
        }
    });
    let mut uploaded = UploadedMedia::default();
    let mut failure = None;
    for photo in photos {
        match photo {
            Ok(object) => uploaded.photos.push(object),
            Err(error) => failure = failure.or(Some(error)),
        }
    }
    match audio {
        Some(Ok(object)) => uploaded.audio = Some(object),
        Some(Err(error)) => failure = failure.or(Some(error)),
        None => {}
    }
    if let Some(error) = failure {
        settle_media(uploaded, false).await;
        return Err(error);
    }
    Ok(uploaded)
}

/// Pair each uploaded object with what its entry row needs, or `None` if an upload no longer holds its object.
fn added_media<'a>(uploaded: &'a UploadedMedia, media: &EntryMedia) -> Option<AddedMedia<'a>> {
    let photos = uploaded
        .photos
        .iter()
        .map(|photo| photo.stored().map(|stored| AddedPhoto { stored }))
        .collect::<Option<Vec<_>>>()?;
    let audio = match (&uploaded.audio, &media.audio) {
        (Some(object), Some(audio)) => Some(AddedAudio {
            stored: object.stored()?,
            duration_ms: audio.duration_ms,
        }),
        _ => None,
    };
    Some(AddedMedia { photos, audio })
}

/// Keep the uploaded objects when their entry committed, otherwise discard them before responding.
async fn settle_media(uploaded: UploadedMedia, kept: bool) {
    for object in uploaded.photos.into_iter().chain(uploaded.audio) {
        if kept {
            object.committed();
        } else {
            object.discard().await;
        }
    }
}

#[cfg(test)]
mod tests;

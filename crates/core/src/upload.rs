//! Multipart entry write bodies and the checks made before uploading a photo or an audio clip.

use std::io::{Error as IoError, ErrorKind as IoErrorKind, SeekFrom};
use std::path::Path;
use std::time::Duration;

use api_types::{
    AUDIO_CONTENT_TYPE, AUDIO_MAX_BYTES, ENTRY_AUDIO_PART, ENTRY_METADATA_MAX_BYTES, ENTRY_METADATA_PART,
    ENTRY_PHOTO_PART, PHOTO_MAX_BYTES,
};
use bytes::Bytes;
use reqwest::multipart::{Form, Part};
use reqwest::{Body, RequestBuilder};
use serde::Serialize;
use tokio::fs::File as TokioFile;
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};

use crate::FieldlogError;

// Allow the server time to finish its separate upload and processing budgets and return a response.
const MEDIA_UPLOAD_TIMEOUT: Duration = Duration::from_secs(150);

/// The shortest JPEG the upload checks accept: the start and end markers around at least one byte.
const JPEG_MIN_BYTES: usize = 5;

/// A queued JPEG on disk and the length it had when checked, so a changed file is not uploaded.
pub struct PhotoFile<'a> {
    /// Private sidecar file holding the JPEG.
    pub path: &'a Path,
    /// Length in bytes when the file was checked.
    pub len: u64,
}

/// Why a queued write could not be sent.
#[derive(Debug)]
pub enum QueuedWriteError {
    /// A queued attachment exists but could not be read from private storage, such as on a locked device.
    /// Sending the same write again later can succeed.
    Storage,
    /// The write was refused before sending, or the request failed.
    Request(FieldlogError),
}

impl From<FieldlogError> for QueuedWriteError {
    fn from(error: FieldlogError) -> Self {
        Self::Request(error)
    }
}

pub fn serialize_metadata(metadata: &impl Serialize) -> Result<Bytes, FieldlogError> {
    let bytes = serde_json::to_vec(metadata).map_err(|error| FieldlogError::InvalidInput {
        detail: format!("Could not encode entry metadata: {error}"),
    })?;
    if bytes.len() > ENTRY_METADATA_MAX_BYTES {
        return Err(FieldlogError::InvalidInput {
            detail: "Entry metadata exceeds the upload size limit.".into(),
        });
    }
    Ok(Bytes::from(bytes))
}

/// Build a write with a JSON metadata part, one part for each JPEG in order, and then the audio clip, if any.
///
/// The parts share their bytes with the caller, so building the request again for a retry copies nothing.
pub fn entry_write(
    mut request: RequestBuilder,
    metadata: Bytes,
    jpegs: &[Bytes],
    audio: Option<Bytes>,
) -> Result<RequestBuilder, FieldlogError> {
    let mut form = Form::new().part(ENTRY_METADATA_PART, metadata_part(metadata)?);
    if !jpegs.is_empty() || audio.is_some() {
        request = request.timeout(MEDIA_UPLOAD_TIMEOUT);
    }
    for jpeg in jpegs {
        let len = u64::try_from(jpeg.len()).unwrap_or(u64::MAX);
        form = form.part(ENTRY_PHOTO_PART, photo_part(Body::from(jpeg.clone()), len)?);
    }
    if let Some(clip) = audio {
        form = form.part(ENTRY_AUDIO_PART, audio_part(clip)?);
    }
    Ok(request.multipart(form))
}

/// Check a queued JPEG in its private sidecar file with the rules [`validate_upload_photo`] applies to bytes,
/// returning its length.
pub async fn validate_upload_photo_file(path: &Path) -> Result<u64, QueuedWriteError> {
    let mut file = TokioFile::open(path).await.map_err(|error| sidecar_error(&error))?;
    let len = file.metadata().await.map_err(|error| sidecar_error(&error))?.len();
    let min_bytes = u64::try_from(JPEG_MIN_BYTES).unwrap_or(u64::MAX);
    let max_bytes = u64::try_from(PHOTO_MAX_BYTES).unwrap_or(u64::MAX);
    if !(min_bytes..=max_bytes).contains(&len) {
        return Err(FieldlogError::InvalidInput {
            detail: format!("Photo exceeds the {PHOTO_MAX_BYTES}-byte limit or is not a JPEG."),
        }
        .into());
    }
    let mut header_bytes = [0_u8; 2];
    file.read_exact(&mut header_bytes)
        .await
        .map_err(|error| sidecar_error(&error))?;
    let mut trailer_bytes = [0_u8; 2];
    file.seek(SeekFrom::End(-2))
        .await
        .map_err(|error| sidecar_error(&error))?;
    file.read_exact(&mut trailer_bytes)
        .await
        .map_err(|error| sidecar_error(&error))?;
    if header_bytes != [0xFF, 0xD8] || trailer_bytes != [0xFF, 0xD9] {
        return Err(FieldlogError::InvalidInput {
            detail: "Photo must be a JPEG image.".into(),
        }
        .into());
    }
    Ok(len)
}

/// Build a write with a JSON metadata part, one part streamed from each queued photo file in order,
/// and then the queued audio clip, if any.
pub async fn entry_write_from_files(
    mut request: RequestBuilder,
    metadata: Bytes,
    photos: &[PhotoFile<'_>],
    audio: Option<Bytes>,
) -> Result<RequestBuilder, QueuedWriteError> {
    let mut form = Form::new().part(ENTRY_METADATA_PART, metadata_part(metadata)?);
    if !photos.is_empty() || audio.is_some() {
        request = request.timeout(MEDIA_UPLOAD_TIMEOUT);
    }
    for &PhotoFile {
        path,
        len: expected_len,
    } in photos
    {
        let file = TokioFile::open(path).await.map_err(|error| sidecar_error(&error))?;
        let current_len = file.metadata().await.map_err(|error| sidecar_error(&error))?.len();
        if current_len != expected_len {
            return Err(FieldlogError::InvalidInput {
                detail: "Queued photo attachment changed before upload.".into(),
            }
            .into());
        }
        form = form.part(ENTRY_PHOTO_PART, photo_part(Body::from(file), expected_len)?);
    }
    if let Some(clip) = audio {
        form = form.part(ENTRY_AUDIO_PART, audio_part(clip)?);
    }
    Ok(request.multipart(form))
}

/// Check a clip with the rules the backend applies on receipt, returning its playing time in milliseconds.
pub fn validate_upload_audio(clip: &[u8]) -> Result<u32, FieldlogError> {
    api_types::inspect_m4a(clip)
        .map(|info| info.duration_ms)
        .map_err(|error| FieldlogError::InvalidInput {
            detail: error.to_string(),
        })
}

/// Read a queued clip from its private sidecar file and check it before upload.
pub async fn read_upload_audio_file(path: &Path) -> Result<Bytes, QueuedWriteError> {
    let file = TokioFile::open(path).await.map_err(|error| sidecar_error(&error))?;
    let mut clip = Vec::new();
    file.take(u64::try_from(AUDIO_MAX_BYTES).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_end(&mut clip)
        .await
        .map_err(|error| sidecar_error(&error))?;
    validate_upload_audio(&clip)?;
    Ok(Bytes::from(clip))
}

pub fn validate_upload_photo(jpeg: &[u8]) -> Result<(), FieldlogError> {
    if jpeg.len() > PHOTO_MAX_BYTES || !has_jpeg_markers(jpeg) {
        return Err(FieldlogError::InvalidInput {
            detail: "Photo must be a JPEG within the attachment size limit.".into(),
        });
    }
    Ok(())
}

pub fn has_jpeg_markers(jpeg: &[u8]) -> bool {
    jpeg.len() >= JPEG_MIN_BYTES && jpeg.starts_with(&[0xff, 0xd8]) && jpeg.ends_with(&[0xff, 0xd9])
}

/// Classify a failure to open or read a queued attachment.
/// A file that is missing or shorter than it was never becomes readable, so the write is refused.
/// Any other failure may pass, so the write is worth sending again later.
fn sidecar_error(error: &IoError) -> QueuedWriteError {
    match error.kind() {
        IoErrorKind::NotFound | IoErrorKind::UnexpectedEof => QueuedWriteError::Request(FieldlogError::InvalidInput {
            detail: "Queued attachment is missing or incomplete.".into(),
        }),
        _ => QueuedWriteError::Storage,
    }
}

/// The multipart part carrying the entry's JSON metadata.
fn metadata_part(metadata: Bytes) -> Result<Part, FieldlogError> {
    let len = u64::try_from(metadata.len()).unwrap_or(u64::MAX);
    Ok(Part::stream_with_length(Body::from(metadata), len).mime_str("application/json")?)
}

/// The multipart part carrying one JPEG of `len` bytes.
fn photo_part(jpeg: Body, len: u64) -> Result<Part, FieldlogError> {
    Ok(Part::stream_with_length(jpeg, len)
        .file_name("photo.jpg")
        .mime_str("image/jpeg")?)
}

/// The multipart part carrying an audio clip.
fn audio_part(clip: Bytes) -> Result<Part, FieldlogError> {
    let len = u64::try_from(clip.len()).unwrap_or(u64::MAX);
    Ok(Part::stream_with_length(Body::from(clip), len)
        .file_name("clip.m4a")
        .mime_str(AUDIO_CONTENT_TYPE)?)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;

    use tempfile::TempDir;

    use super::*;

    const SHORTEST_JPEG: [u8; JPEG_MIN_BYTES] = [0xff, 0xd8, 0x00, 0xff, 0xd9];

    #[test]
    fn metadata_may_fill_the_16_kib_part_but_not_pass_it() {
        // A JSON string adds its two quotes to the text.
        let fits = "a".repeat(16_382);
        assert_eq!(serialize_metadata(&fits).unwrap().len(), 16_384);
        assert!(matches!(
            serialize_metadata(&format!("{fits}a")),
            Err(FieldlogError::InvalidInput { .. })
        ));
    }

    #[test]
    fn photos_may_fill_the_3_mb_limit_but_not_pass_it() {
        let photo = |len: usize| {
            let mut jpeg = vec![0; len];
            jpeg[..2].copy_from_slice(&[0xff, 0xd8]);
            jpeg[len - 2..].copy_from_slice(&[0xff, 0xd9]);
            jpeg
        };
        assert!(validate_upload_photo(&photo(3_000_000)).is_ok());
        assert!(validate_upload_photo(&photo(3_000_001)).is_err());
    }

    #[tokio::test]
    async fn only_writes_with_attachments_get_the_long_upload_timeout() {
        let client = reqwest::Client::new();
        let request = || client.post("http://127.0.0.1:9/entries");
        let metadata = || Bytes::from_static(b"{}");
        let timeout = |builder: RequestBuilder| builder.build().unwrap().timeout().copied();
        let jpeg = Bytes::from_static(&SHORTEST_JPEG);
        let long = Some(Duration::from_secs(150));

        assert_eq!(timeout(entry_write(request(), metadata(), &[], None).unwrap()), None);
        assert_eq!(
            timeout(entry_write(request(), metadata(), &[jpeg], None).unwrap()),
            long
        );

        let directory = TempDir::new().unwrap();
        let path = directory.path().join("photo.jpg");
        std::fs::write(&path, SHORTEST_JPEG).unwrap();
        let file = PhotoFile {
            path: &path,
            len: u64::try_from(SHORTEST_JPEG.len()).unwrap(),
        };
        let without_photos = entry_write_from_files(request(), metadata(), &[], None).await;
        assert_eq!(timeout(without_photos.unwrap()), None);
        let with_photo = entry_write_from_files(request(), metadata(), &[file], None).await;
        assert_eq!(timeout(with_photo.unwrap()), long);
    }

    #[tokio::test]
    async fn photo_file_and_byte_checks_agree_on_the_shortest_jpeg() {
        let directory = TempDir::new().unwrap();
        let markers_only = directory.path().join("markers.jpg");
        std::fs::write(&markers_only, [0xff, 0xd8, 0xff, 0xd9]).unwrap();
        assert!(validate_upload_photo(&[0xff, 0xd8, 0xff, 0xd9]).is_err());
        assert!(matches!(
            validate_upload_photo_file(&markers_only).await,
            Err(QueuedWriteError::Request(FieldlogError::InvalidInput { .. }))
        ));

        let shortest = directory.path().join("shortest.jpg");
        std::fs::write(&shortest, SHORTEST_JPEG).unwrap();
        assert!(validate_upload_photo(&SHORTEST_JPEG).is_ok());
        assert_eq!(validate_upload_photo_file(&shortest).await.unwrap(), 5);
    }

    #[tokio::test]
    async fn a_photo_file_without_jpeg_markers_is_refused() {
        let directory = TempDir::new().unwrap();
        for bytes in [[0x00, 0xd8, 0x00, 0xff, 0xd9], [0xff, 0xd8, 0x00, 0xff, 0x00]] {
            let path = directory.path().join("photo.jpg");
            std::fs::write(&path, bytes).unwrap();
            assert!(matches!(
                validate_upload_photo_file(&path).await,
                Err(QueuedWriteError::Request(FieldlogError::InvalidInput { .. }))
            ));
        }
    }

    #[tokio::test]
    async fn missing_attachments_are_refused() {
        let directory = TempDir::new().unwrap();
        let missing = directory.path().join("missing");
        assert!(matches!(
            validate_upload_photo_file(&missing).await,
            Err(QueuedWriteError::Request(FieldlogError::InvalidInput { .. }))
        ));
        assert!(matches!(
            read_upload_audio_file(&missing).await,
            Err(QueuedWriteError::Request(FieldlogError::InvalidInput { .. }))
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unreadable_attachments_are_storage_failures() {
        let directory = TempDir::new().unwrap();
        let locked = directory.path().join("locked");
        std::fs::write(&locked, SHORTEST_JPEG).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert!(matches!(
            validate_upload_photo_file(&locked).await,
            Err(QueuedWriteError::Storage)
        ));
        assert!(matches!(
            read_upload_audio_file(&locked).await,
            Err(QueuedWriteError::Storage)
        ));
    }

    #[tokio::test]
    async fn a_photo_that_changed_length_after_its_check_is_not_uploaded() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("photo.jpg");
        std::fs::write(&path, SHORTEST_JPEG).unwrap();
        let request = reqwest::Client::new().post("http://localhost/entries");
        let photos = [PhotoFile { path: &path, len: 6 }];
        assert!(matches!(
            entry_write_from_files(request, Bytes::from_static(b"{}"), &photos, None).await,
            Err(QueuedWriteError::Request(FieldlogError::InvalidInput { .. }))
        ));
    }
}

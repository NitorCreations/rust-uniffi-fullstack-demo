//! Bounded transfer of multipart entry writes, before JSON, JPEG, or audio validation.

use std::sync::Arc;
use std::time::Duration;

use api_types::{
    AUDIO_CONTENT_TYPE, AUDIO_MAX_BYTES, ENTRY_AUDIO_PART, ENTRY_METADATA_MAX_BYTES, ENTRY_METADATA_PART,
    ENTRY_PHOTO_PART, MAX_PHOTOS_PER_ENTRY, PHOTO_MAX_BYTES, ValidationError,
};
use axum::body::{BodyDataStream, Bytes};
use axum::extract::Request;
use axum::http::header;
use futures_util::{StreamExt as _, stream};
use multer::{Field, Multipart};
use serde::de::DeserializeOwned;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::yield_now;
use tokio::time::timeout;
use uuid::Uuid;

use crate::UploadTimeouts;
use crate::errors::ApiError;
use crate::telemetry::Telemetry;

const MAX_ACTIVE_UPLOADS: usize = 8;
const MAX_MULTIPART_OVERHEAD_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = PHOTO_MAX_BYTES
    .saturating_mul(MAX_PHOTOS_PER_ENTRY)
    .saturating_add(AUDIO_MAX_BYTES)
    .saturating_add(ENTRY_METADATA_MAX_BYTES)
    .saturating_add(MAX_MULTIPART_OVERHEAD_BYTES);
const BODY_TOO_LARGE: ApiError = ApiError::PayloadTooLarge("entry upload exceeds the request byte limit");
const BAD_BOUNDARY: ApiError = ApiError::InvalidMultipart("missing or invalid multipart boundary");
const UNSUPPORTED_BODY: ApiError =
    ApiError::UnsupportedEntryWriteMediaType("expected Content-Type: multipart/form-data");
const METADATA_TOO_LARGE: ApiError = ApiError::PayloadTooLarge("metadata part exceeds the JSON byte limit");
const TOO_MANY_PHOTOS: ApiError = ApiError::Validation(ValidationError::InvalidPhotoList);
/// A photo exceeds the compressed JPEG byte budget.
pub const PHOTO_TOO_LARGE: ApiError = ApiError::PayloadTooLarge("photo part exceeds the JPEG byte limit");
const AUDIO_TOO_LARGE: ApiError = ApiError::PayloadTooLarge("audio part exceeds the clip byte limit");
const METADATA_PART: PartRule = PartRule {
    content_type: "application/json",
    wrong_type: "metadata part must have Content-Type: application/json",
    max_bytes: ENTRY_METADATA_MAX_BYTES,
    too_large: METADATA_TOO_LARGE,
};
const PHOTO_PART: PartRule = PartRule {
    content_type: "image/jpeg",
    wrong_type: "photo part must have Content-Type: image/jpeg",
    max_bytes: PHOTO_MAX_BYTES,
    too_large: PHOTO_TOO_LARGE,
};
const AUDIO_PART: PartRule = PartRule {
    content_type: AUDIO_CONTENT_TYPE,
    wrong_type: "audio part must have Content-Type: audio/mp4",
    max_bytes: AUDIO_MAX_BYTES,
    too_large: AUDIO_TOO_LARGE,
};

/// Shared upload admission and deadlines for both write methods.
#[derive(Clone)]
pub struct UploadPolicy {
    /// Semaphore bounding concurrent in-flight multipart uploads.
    admission: Arc<Semaphore>,
    /// Total and per-chunk idle timeouts for receiving upload bodies.
    timeouts: UploadTimeouts,
    /// Time available for validation and storage after receipt.
    pub processing_timeout: Duration,
    /// Operational telemetry sink for permit saturation and rejection counters.
    telemetry: Option<Arc<Telemetry>>,
}

/// A complete entry upload and its memory admission permit.
pub struct EntryUpload {
    /// Raw JSON metadata part bytes before schema deserialization.
    metadata: Vec<u8>,
    /// Raw JPEG parts in the order they were sent.
    pub photos: Vec<Vec<u8>>,
    /// The raw audio clip part, if the write sent one.
    pub audio: Option<Vec<u8>>,
    /// Retained through request processing and any detached JPEG validation worker.
    pub permit: Arc<OwnedSemaphorePermit>,
}

/// A complete authenticated web new-note or edit-note form submission and its memory admission permit.
pub struct WebNoteUpload {
    /// Submitted CSRF token.
    pub csrf: String,
    /// The new-note form's idempotency key, issued when the form was rendered.
    pub request_id: String,
    /// The revision an edit form was rendered from.
    pub revision: String,
    /// Saved photos an edit form keeps, or `None` when the form lists no saved photos and keeps them all.
    pub keep_photo_ids: Option<Vec<Uuid>>,
    /// Whether an edit form asked to remove the saved audio clip.
    pub remove_audio: bool,
    /// Submitted title text.
    pub title: String,
    /// Submitted optional note text, with LF line breaks.
    pub note: String,
    /// Submitted tags, separated by commas.
    pub tags: String,
    /// Submitted observation time as `datetime-local` text.
    pub observed_at: String,
    /// The observation time the edit form showed, in the same form.
    pub observed_original: String,
    /// Submitted optional latitude string.
    pub latitude: String,
    /// Submitted optional longitude string.
    pub longitude: String,
    /// Raw bytes of each non-empty uploaded photo file, in form order.
    pub photos: Vec<Vec<u8>>,
    /// Retained through request processing and any detached JPEG validation worker.
    pub permit: Arc<OwnedSemaphorePermit>,
}

/// The parts of an API entry write, as received.
struct EntryParts {
    metadata: Vec<u8>,
    photos: Vec<Vec<u8>>,
    audio: Option<Vec<u8>>,
}

/// What one part of an entry write must be, and the errors for a part that is not.
struct PartRule {
    /// The media type the part must declare.
    content_type: &'static str,
    /// The error detail for a part with another media type or none.
    wrong_type: &'static str,
    /// The most bytes the part may hold.
    max_bytes: usize,
    /// The error for a part that holds more.
    too_large: ApiError,
}

struct IncomingBody {
    stream: stream::Fuse<BodyDataStream>,
    bytes_read: usize,
    idle_timeout: Duration,
}

#[derive(Default)]
struct RawWebNoteForm {
    csrf: String,
    request_id: String,
    revision: String,
    photos_listed: bool,
    keep_photos: Vec<Uuid>,
    remove_audio: bool,
    title: String,
    note: String,
    tags: String,
    observed_at: String,
    observed_original: String,
    latitude: String,
    longitude: String,
    photos: Vec<Vec<u8>>,
}

impl UploadPolicy {
    /// Create a policy that shares one concurrency limit across both write methods.
    #[cfg(any(test, feature = "fuzzing"))]
    pub fn new(timeouts: UploadTimeouts, processing_timeout: Duration) -> Self {
        Self {
            admission: Arc::new(Semaphore::new(MAX_ACTIVE_UPLOADS)),
            timeouts,
            processing_timeout,
            telemetry: None,
        }
    }

    /// Create a policy that reports live permit occupancy and concurrency rejections to `telemetry`.
    pub fn with_telemetry(timeouts: UploadTimeouts, processing_timeout: Duration, telemetry: Arc<Telemetry>) -> Self {
        let admission = Arc::new(Semaphore::new(MAX_ACTIVE_UPLOADS));
        telemetry.observe_upload_permits(Arc::clone(&admission), MAX_ACTIVE_UPLOADS);
        Self {
            admission,
            timeouts,
            processing_timeout,
            telemetry: Some(telemetry),
        }
    }

    /// Receive both parts and require a clean end to the HTTP body before returning.
    ///
    /// # Errors
    /// Returns an error for an invalid, stalled, oversized, or unadmitted upload.
    pub async fn receive(&self, request: Request) -> Result<EntryUpload, ApiError> {
        let (boundary, permit, mut incoming) = self.prepare_multipart(request)?;
        let parts = timeout(self.timeouts.total, receive_parts(&mut incoming, boundary))
            .await
            .map_err(|_| ApiError::UploadTimeout("entry upload exceeded its transfer deadline"))??;
        Ok(EntryUpload {
            metadata: parts.metadata,
            photos: parts.photos,
            audio: parts.audio,
            permit: Arc::new(permit),
        })
    }

    /// Receive a browser multipart new-note or edit-note form using the shared upload admission and deadlines.
    ///
    /// # Errors
    /// Returns an error for an invalid, stalled, oversized, or unadmitted upload.
    pub async fn receive_web_note(&self, request: Request) -> Result<WebNoteUpload, ApiError> {
        let (boundary, permit, mut incoming) = self.prepare_multipart(request)?;
        let form = timeout(self.timeouts.total, receive_web_note_parts(&mut incoming, boundary))
            .await
            .map_err(|_| ApiError::UploadTimeout("entry upload exceeded its transfer deadline"))??;
        Ok(WebNoteUpload {
            csrf: form.csrf,
            request_id: form.request_id,
            revision: form.revision,
            keep_photo_ids: form.photos_listed.then_some(form.keep_photos),
            remove_audio: form.remove_audio,
            title: form.title,
            note: api_types::with_lf_line_breaks(form.note),
            tags: form.tags,
            observed_at: form.observed_at,
            observed_original: form.observed_original,
            latitude: form.latitude,
            longitude: form.longitude,
            photos: form.photos,
            permit: Arc::new(permit),
        })
    }

    fn prepare_multipart(&self, request: Request) -> Result<(String, OwnedSemaphorePermit, IncomingBody), ApiError> {
        let content_type = request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .ok_or(UNSUPPORTED_BODY)?;
        let boundary = multer::parse_boundary(content_type).map_err(|error| match error {
            multer::Error::NoBoundary => BAD_BOUNDARY,
            multer::Error::DecodeContentType(_)
                if content_type
                    .split(';')
                    .next()
                    .is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case("multipart/form-data")) =>
            {
                BAD_BOUNDARY
            }
            _ => UNSUPPORTED_BODY,
        })?;
        if !valid_boundary(&boundary) {
            return Err(BAD_BOUNDARY);
        }
        if request
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
            .is_some_and(|length| length > MAX_BODY_BYTES as u64)
        {
            return Err(BODY_TOO_LARGE);
        }

        let Ok(permit) = self.admission.clone().try_acquire_owned() else {
            if let Some(telemetry) = &self.telemetry {
                telemetry.record_admission_rejection("upload_concurrency");
            }
            return Err(ApiError::UploadCapacity);
        };
        let incoming = IncomingBody {
            stream: request.into_body().into_data_stream().fuse(),
            bytes_read: 0,
            idle_timeout: self.timeouts.idle,
        };
        Ok((boundary, permit, incoming))
    }
}

impl EntryUpload {
    /// Size of the raw metadata part in bytes.
    #[cfg(feature = "fuzzing")]
    pub const fn metadata_len(&self) -> usize {
        self.metadata.len()
    }

    /// Decode the metadata as an object of the requested entry type.
    ///
    /// # Errors
    /// Returns an error if the metadata does not match the entry contract.
    pub fn metadata<T: DeserializeOwned>(&self) -> Result<T, ApiError> {
        const INVALID_JSON: ApiError = ApiError::InvalidMultipart("metadata part must contain a valid JSON object");
        if self.metadata.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
            return Err(INVALID_JSON);
        }
        serde_json::from_slice(&self.metadata).map_err(|error| {
            if error.is_data() {
                ApiError::InvalidMetadata("metadata JSON does not match the entry fields")
            } else {
                INVALID_JSON
            }
        })
    }
}

impl IncomingBody {
    async fn next_chunk(&mut self) -> Result<Option<Bytes>, ApiError> {
        timeout(self.idle_timeout, async {
            while let Some(chunk) = self.stream.next().await {
                let chunk = chunk.map_err(|_| ApiError::InvalidMultipart("could not read multipart body"))?;
                if !chunk.is_empty() {
                    self.bytes_read = self.bytes_read.saturating_add(chunk.len());
                    if self.bytes_read > MAX_BODY_BYTES {
                        return Err(BODY_TOO_LARGE);
                    }
                    return Ok(Some(chunk));
                }
                // An empty frame does not reset the idle deadline.
                yield_now().await;
            }
            Ok(None)
        })
        .await
        .map_err(|_| ApiError::UploadTimeout("entry upload stalled while waiting for body data"))?
    }

    /// Count and time the body bytes after the closing multipart delimiter, where the parser stops reading.
    async fn finish(&mut self) -> Result<(), ApiError> {
        while self.next_chunk().await?.is_some() {
            yield_now().await;
        }
        Ok(())
    }
}

fn valid_boundary(boundary: &str) -> bool {
    // RFC 2046 permits spaces inside a boundary but not at the end.
    !boundary.is_empty()
        && boundary.len() <= 70
        && !boundary.ends_with(' ')
        && boundary
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"'()+_,-./:=? ".contains(&byte))
}

async fn receive_parts(incoming: &mut IncomingBody, boundary: String) -> Result<EntryParts, ApiError> {
    let mut multipart = form_parts(incoming, boundary);
    let mut metadata = None;
    let mut photos = Vec::new();
    let mut audio = None;
    while let Some(field) = next_form_field(&mut multipart).await? {
        match field.name() {
            Some(ENTRY_METADATA_PART) => {
                if metadata.is_some() {
                    return Err(ApiError::InvalidMultipart("duplicate metadata part"));
                }
                metadata = Some(read_typed_part(field, METADATA_PART).await?);
            }
            Some(ENTRY_PHOTO_PART) => {
                if photos.len() >= MAX_PHOTOS_PER_ENTRY {
                    return Err(TOO_MANY_PHOTOS);
                }
                photos.push(read_typed_part(field, PHOTO_PART).await?);
            }
            Some(ENTRY_AUDIO_PART) => {
                if audio.is_some() {
                    return Err(ApiError::InvalidMultipart("duplicate audio part"));
                }
                audio = Some(read_typed_part(field, AUDIO_PART).await?);
            }
            _ => return Err(ApiError::InvalidMultipart("unexpected or unnamed multipart part")),
        }
    }
    let metadata = metadata.ok_or(ApiError::InvalidMultipart("missing metadata part"))?;
    drop(multipart);
    incoming.finish().await?;
    Ok(EntryParts {
        metadata,
        photos,
        audio,
    })
}

async fn receive_web_note_parts(incoming: &mut IncomingBody, boundary: String) -> Result<RawWebNoteForm, ApiError> {
    let mut multipart = form_parts(incoming, boundary);
    let mut form = RawWebNoteForm::default();
    let mut text_bytes = 0_usize;
    let mut photo_fields = 0_usize;
    while let Some(field) = next_form_field(&mut multipart).await? {
        match field.name() {
            Some("csrf") => form.csrf = read_text_part(field, &mut text_bytes).await?,
            Some("request_id") => form.request_id = read_text_part(field, &mut text_bytes).await?,
            Some("revision") => form.revision = read_text_part(field, &mut text_bytes).await?,
            Some("photos_listed") => form.photos_listed = read_text_part(field, &mut text_bytes).await? == "true",
            Some("remove_audio") => form.remove_audio = read_text_part(field, &mut text_bytes).await? == "true",
            Some("keep_photo") => {
                let id = read_text_part(field, &mut text_bytes).await?;
                let id = Uuid::parse_str(id.trim()).map_err(|_| ApiError::InvalidMultipart("invalid kept photo ID"))?;
                if form.keep_photos.len() >= MAX_PHOTOS_PER_ENTRY {
                    return Err(TOO_MANY_PHOTOS);
                }
                form.keep_photos.push(id);
            }
            Some("title") => form.title = read_text_part(field, &mut text_bytes).await?,
            Some("note") => form.note = read_text_part(field, &mut text_bytes).await?,
            Some("tags") => form.tags = read_text_part(field, &mut text_bytes).await?,
            Some("observed_at") => form.observed_at = read_text_part(field, &mut text_bytes).await?,
            Some("observed_original") => form.observed_original = read_text_part(field, &mut text_bytes).await?,
            Some("latitude") => form.latitude = read_text_part(field, &mut text_bytes).await?,
            Some("longitude") => form.longitude = read_text_part(field, &mut text_bytes).await?,
            Some("photo") => {
                // A browser sends one empty file field when no file was chosen.
                photo_fields = photo_fields.saturating_add(1);
                if photo_fields > MAX_PHOTOS_PER_ENTRY {
                    return Err(TOO_MANY_PHOTOS);
                }
                let bytes = read_part(field, PHOTO_MAX_BYTES, PHOTO_TOO_LARGE).await?;
                if !bytes.is_empty() {
                    form.photos.push(bytes);
                }
            }
            _ => return Err(ApiError::InvalidMultipart("unexpected or unnamed multipart part")),
        }
    }
    drop(multipart);
    incoming.finish().await?;
    Ok(form)
}

/// Parse a multipart body directly, so the stream can be recovered and limits enforced through HTTP EOF.
fn form_parts(incoming: &mut IncomingBody, boundary: String) -> Multipart<'_> {
    let stream = stream::try_unfold(incoming, |incoming| async {
        // Let the parser check part limits between raw chunks, even if the body is already buffered.
        yield_now().await;
        Ok::<_, ApiError>(incoming.next_chunk().await?.map(|chunk| (chunk, incoming)))
    });
    Multipart::new(stream, boundary)
}

/// Read the next part, rejecting any part without a form-data disposition.
async fn next_form_field<'r>(multipart: &mut Multipart<'r>) -> Result<Option<Field<'r>>, ApiError> {
    let Some(field) = multipart.next_field().await.map_err(multipart_error)? else {
        return Ok(None);
    };
    let disposition = field
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .and_then(|value| value.to_str().ok()?.split(';').next());
    if !disposition.is_some_and(|value| value.trim().eq_ignore_ascii_case("form-data")) {
        return Err(ApiError::InvalidMultipart(
            "each multipart part must use form-data disposition",
        ));
    }
    Ok(Some(field))
}

async fn read_text_part(field: Field<'_>, total_bytes: &mut usize) -> Result<String, ApiError> {
    let remaining = ENTRY_METADATA_MAX_BYTES.saturating_sub(*total_bytes);
    let bytes = read_part(field, remaining, METADATA_TOO_LARGE).await?;
    *total_bytes = total_bytes.saturating_add(bytes.len());
    String::from_utf8(bytes).map_err(|_| ApiError::InvalidMultipart("form fields must be valid UTF-8"))
}

/// Read a part of an entry write after checking that it declares the media type its rule requires.
async fn read_typed_part(field: Field<'_>, rule: PartRule) -> Result<Vec<u8>, ApiError> {
    if field
        .content_type()
        .is_none_or(|mime| mime.essence_str() != rule.content_type)
    {
        return Err(ApiError::UnsupportedEntryWriteMediaType(rule.wrong_type));
    }
    read_part(field, rule.max_bytes, rule.too_large).await
}

async fn read_part(mut field: Field<'_>, limit: usize, too_large: ApiError) -> Result<Vec<u8>, ApiError> {
    let mut data = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
        if data.len().saturating_add(chunk.len()) > limit {
            return Err(too_large);
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

fn multipart_error(error: multer::Error) -> ApiError {
    match error {
        multer::Error::StreamReadFailed(source) => source.downcast::<ApiError>().map_or_else(
            |_| ApiError::InvalidMultipart("could not read multipart body"),
            |error| *error,
        ),
        _ => ApiError::InvalidMultipart("malformed or incomplete multipart body"),
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::time::Duration;

    use api_types::{AUDIO_MAX_BYTES, ENTRY_METADATA_MAX_BYTES, NewEntry, PHOTO_MAX_BYTES, ValidationError};
    use axum::body::{Body, Bytes};
    use axum::extract::Request;
    use axum::http::header;
    use futures_util::{StreamExt as _, stream};
    use tokio::time::sleep;

    use super::{MAX_ACTIVE_UPLOADS, MAX_BODY_BYTES, UploadPolicy, valid_boundary};
    use crate::UploadTimeouts;
    use crate::errors::ApiError;

    const METADATA: &str =
        "--test\r\nContent-Disposition: form-data; name=\"metadata\"\r\nContent-Type: application/json\r\n\r\n";
    const PHOTO: &str = "--test\r\nContent-Disposition: form-data; name=\"photo\"\r\nContent-Type: image/jpeg\r\n\r\n";
    const AUDIO: &str = "--test\r\nContent-Disposition: form-data; name=\"audio\"\r\nContent-Type: audio/mp4\r\n\r\n";
    const END: &str = "--test--\r\n";

    #[tokio::test]
    async fn receives_photo_first_without_altering_bytes() {
        let body = format!("{PHOTO}raw bytes\r\n{METADATA}{{\"title\":\"Note\"}}\r\n{END}");
        let upload = policy().receive(request(Body::from(body))).await.unwrap();
        assert_eq!(upload.metadata::<NewEntry>().unwrap().title, "Note");
        assert_eq!(upload.photos, [b"raw bytes"]);
    }

    #[tokio::test]
    async fn distinguishes_an_invalid_boundary_from_an_unsupported_request_type() {
        let policy = policy();
        for (content_type, invalid_boundary) in [
            ("multipart/mixed; boundary=test", false),
            ("multipart/form-data", true),
            (r#"multipart/form-data; boundary="""#, true),
            (r#"multipart/form-data; boundary="end space ""#, true),
            ("not a media type", false),
            ("text/plain; boundary=test", false),
        ] {
            let request = Request::post("/entries")
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::empty())
                .unwrap();
            let Err(error) = policy.receive(request).await else {
                panic!("accepted {content_type}");
            };
            if invalid_boundary {
                assert!(matches!(error, ApiError::InvalidMultipart(_)), "{content_type}");
            } else {
                assert!(
                    matches!(error, ApiError::UnsupportedEntryWriteMediaType(_)),
                    "{content_type}"
                );
            }
        }
    }

    #[tokio::test]
    async fn rejects_invalid_structure() {
        let metadata = format!("{METADATA}{{\"title\":\"Note\"}}\r\n");
        let photo = format!("{PHOTO}jpeg\r\n");
        for body in [
            format!("{photo}{END}"),
            format!("{metadata}{metadata}{END}"),
            format!("{metadata}{}{END}", photo.replace("name=\"photo\"", "name=\"extra\"")),
            metadata.clone(),
        ] {
            assert!(matches!(
                policy().receive(request(Body::from(body))).await,
                Err(ApiError::InvalidMultipart(_))
            ));
        }
    }

    #[tokio::test]
    async fn keeps_up_to_four_photos_in_order() {
        let metadata = format!("{METADATA}{{\"title\":\"Note\"}}\r\n");
        let photos = (1..=4)
            .map(|n| format!("{PHOTO}jpeg {n}\r\n"))
            .collect::<Vec<_>>()
            .concat();
        let upload = policy()
            .receive(request(Body::from(format!("{metadata}{photos}{END}"))))
            .await
            .unwrap();
        assert_eq!(upload.photos, [b"jpeg 1", b"jpeg 2", b"jpeg 3", b"jpeg 4"]);

        let fifth = format!("{PHOTO}jpeg 5\r\n");
        assert!(matches!(
            policy()
                .receive(request(Body::from(format!("{metadata}{photos}{fifth}{END}"))))
                .await,
            Err(ApiError::Validation(ValidationError::InvalidPhotoList))
        ));
    }

    #[tokio::test]
    async fn receives_one_audio_part_beside_photos() {
        let metadata = format!("{METADATA}{{\"title\":\"Note\"}}\r\n");
        let upload = policy()
            .receive(request(Body::from(format!(
                "{metadata}{AUDIO}clip\r\n{PHOTO}jpeg\r\n{END}"
            ))))
            .await
            .unwrap();
        assert_eq!(upload.audio.as_deref(), Some(&b"clip"[..]));
        assert_eq!(upload.photos, [b"jpeg"]);
        drop(upload);

        let without = policy()
            .receive(request(Body::from(format!("{metadata}{END}"))))
            .await
            .unwrap();
        assert_eq!(without.audio, None);
        drop(without);

        assert!(matches!(
            policy()
                .receive(request(Body::from(format!(
                    "{metadata}{AUDIO}one\r\n{AUDIO}two\r\n{END}"
                ))))
                .await,
            Err(ApiError::InvalidMultipart("duplicate audio part"))
        ));
        let webm = AUDIO.replace("audio/mp4", "audio/webm");
        assert!(matches!(
            policy()
                .receive(request(Body::from(format!("{metadata}{webm}clip\r\n{END}"))))
                .await,
            Err(ApiError::UnsupportedEntryWriteMediaType(_))
        ));
    }

    #[tokio::test]
    async fn rejects_invalid_metadata_and_part_media_types() {
        let metadata = format!("{METADATA}{{\"title\":\"Note\"}}\r\n");
        let bad_type = metadata.replace("application/json", "text/plain");
        assert!(matches!(
            policy().receive(request(Body::from(format!("{bad_type}{END}")))).await,
            Err(ApiError::UnsupportedEntryWriteMediaType(_))
        ));
        let bad_photo_type = PHOTO.replace("image/jpeg", "image/png");
        assert!(matches!(
            policy()
                .receive(request(Body::from(format!("{metadata}{bad_photo_type}data\r\n{END}"))))
                .await,
            Err(ApiError::UnsupportedEntryWriteMediaType(_))
        ));
        for malformed in ["{", r#"["Note"]"#] {
            let upload = policy()
                .receive(request(Body::from(format!("{METADATA}{malformed}\r\n{END}"))))
                .await
                .unwrap();
            assert!(matches!(
                upload.metadata::<NewEntry>(),
                Err(ApiError::InvalidMultipart(_))
            ));
            drop(upload);
        }
    }

    #[tokio::test]
    async fn enforces_part_limits_without_content_length() {
        for (prefix, size, message) in [
            (
                METADATA,
                ENTRY_METADATA_MAX_BYTES,
                "metadata part exceeds the JSON byte limit",
            ),
            (PHOTO, PHOTO_MAX_BYTES, "photo part exceeds the JPEG byte limit"),
            (AUDIO, AUDIO_MAX_BYTES, "audio part exceeds the clip byte limit"),
        ] {
            let chunks = stream::iter([
                Bytes::from_static(prefix.as_bytes()),
                Bytes::from(vec![b'x'; size]),
                Bytes::from_static(b"x\r\n--test--\r\n"),
            ])
            .map(Ok::<_, Infallible>);
            assert!(matches!(
                policy().receive(request(Body::from_stream(chunks))).await,
                Err(ApiError::PayloadTooLarge(detail)) if detail == message
            ));
        }
    }

    #[tokio::test]
    async fn accepts_parts_at_their_exact_size_limits() {
        let chunks = stream::iter([
            Bytes::from_static(METADATA.as_bytes()),
            Bytes::from(vec![b' '; ENTRY_METADATA_MAX_BYTES]),
            Bytes::from(format!("\r\n{PHOTO}")),
            Bytes::from(vec![b'x'; PHOTO_MAX_BYTES]),
            Bytes::from(format!("\r\n{END}")),
        ])
        .map(Ok::<_, Infallible>);
        let upload = policy().receive(request(Body::from_stream(chunks))).await.unwrap();
        assert_eq!(upload.metadata.len(), ENTRY_METADATA_MAX_BYTES);
        assert_eq!(upload.photos.first().map(Vec::len), Some(PHOTO_MAX_BYTES));
    }

    #[tokio::test(start_paused = true)]
    async fn rejects_an_oversized_part_without_waiting_for_its_closing_boundary() {
        let chunks = stream::iter([
            Bytes::from_static(METADATA.as_bytes()),
            Bytes::from(vec![b'x'; ENTRY_METADATA_MAX_BYTES.saturating_add(1)]),
        ])
        .map(Ok::<_, Infallible>)
        .chain(stream::pending());
        assert!(matches!(
            policy().receive(request(Body::from_stream(chunks))).await,
            Err(ApiError::PayloadTooLarge("metadata part exceeds the JSON byte limit"))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn continues_counting_after_the_closing_boundary() {
        let body = format!("{METADATA}{{\"title\":\"Note\"}}\r\n{END}");
        let chunks = stream::once(async { Ok::<_, Infallible>(Bytes::from(body)) }).chain(stream::once(async {
            sleep(Duration::from_secs(1)).await;
            Ok(Bytes::from(vec![b'x'; MAX_BODY_BYTES]))
        }));
        assert!(matches!(
            policy().receive(request(Body::from_stream(chunks))).await,
            Err(ApiError::PayloadTooLarge("entry upload exceeds the request byte limit"))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn times_out_on_idle_during_headers_or_after_the_closing_boundary() {
        for prefix in [
            "--test\r\nContent-Dispos",
            &format!("{METADATA}{{\"title\":\"Note\"}}\r\n{END}"),
        ] {
            let prefix = Bytes::copy_from_slice(prefix.as_bytes());
            let chunks = stream::once(async move { Ok::<_, Infallible>(prefix) }).chain(stream::pending());
            assert!(matches!(
                policy().receive(request(Body::from_stream(chunks))).await,
                Err(ApiError::UploadTimeout(
                    "entry upload stalled while waiting for body data"
                ))
            ));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn empty_chunks_do_not_reset_the_idle_deadline() {
        let chunks = stream::unfold((), |()| async {
            sleep(Duration::from_secs(1)).await;
            Some((Ok::<_, Infallible>(Bytes::new()), ()))
        });
        assert!(matches!(
            policy().receive(request(Body::from_stream(chunks))).await,
            Err(ApiError::UploadTimeout(
                "entry upload stalled while waiting for body data"
            ))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn enforces_total_deadline_even_with_body_progress() {
        let chunks = stream::unfold((), |()| async {
            sleep(Duration::from_secs(1)).await;
            Some((Ok::<_, Infallible>(Bytes::from_static(b"x")), ()))
        });
        assert!(matches!(
            policy().receive(request(Body::from_stream(chunks))).await,
            Err(ApiError::UploadTimeout("entry upload exceeded its transfer deadline"))
        ));
    }

    #[tokio::test]
    async fn rejects_excess_uploads_until_an_admission_is_released() {
        let policy = policy();
        let metadata = format!("{METADATA}{{\"title\":\"Note\"}}\r\n{END}");
        let mut uploads = Vec::new();
        for _ in 0..MAX_ACTIVE_UPLOADS {
            uploads.push(policy.receive(request(Body::from(metadata.clone()))).await.unwrap());
        }
        let pending = Body::from_stream(stream::pending::<Result<Bytes, Infallible>>());
        assert!(matches!(
            policy.receive(request(pending)).await,
            Err(ApiError::UploadCapacity)
        ));
        drop(uploads.pop());
        policy.receive(request(Body::from(metadata))).await.unwrap();
        drop(uploads);
    }

    #[tokio::test]
    async fn receives_web_note_form_and_enforces_photo_limit() {
        let body = concat!(
            "--test\r\nContent-Disposition: form-data; name=\"csrf\"\r\n\r\ntoken123\r\n",
            "--test\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nPine ridge\r\n",
            "--test\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nWet needles\r\n",
            "--test\r\nContent-Disposition: form-data; name=\"latitude\"\r\n\r\n60.125\r\n",
            "--test\r\nContent-Disposition: form-data; name=\"longitude\"\r\n\r\n24.9375\r\n",
            "--test\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"a.jpg\"\r\nContent-Type: image/jpeg\r\n\r\njpg\r\n",
            "--test--\r\n"
        );
        let form = policy().receive_web_note(request(Body::from(body))).await.unwrap();
        assert_eq!(form.csrf, "token123");
        assert_eq!(form.title, "Pine ridge");
        assert_eq!(form.note, "Wet needles");
        assert_eq!(form.latitude, "60.125");
        assert_eq!(form.longitude, "24.9375");
        assert_eq!(form.photos, [b"jpg"]);
        assert!(!form.remove_audio);
        drop(form);

        let remove_audio = concat!(
            "--test\r\nContent-Disposition: form-data; name=\"csrf\"\r\n\r\ntoken123\r\n",
            "--test\r\nContent-Disposition: form-data; name=\"remove_audio\"\r\n\r\ntrue\r\n",
            "--test--\r\n"
        );
        let form = policy()
            .receive_web_note(request(Body::from(remove_audio)))
            .await
            .unwrap();
        assert!(form.remove_audio);
        drop(form);

        let empty_photo = concat!(
            "--test\r\nContent-Disposition: form-data; name=\"csrf\"\r\n\r\ntoken123\r\n",
            "--test\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nNo photo\r\n",
            "--test\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"\"\r\nContent-Type: application/octet-stream\r\n\r\n\r\n",
            "--test--\r\n"
        );
        let form = policy()
            .receive_web_note(request(Body::from(empty_photo)))
            .await
            .unwrap();
        assert_eq!(form.photos, Vec::<Vec<u8>>::new());
        drop(form);

        let chunks = stream::iter([
            Bytes::from_static(
                b"--test\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"big.jpg\"\r\n\r\n",
            ),
            Bytes::from(vec![b'x'; PHOTO_MAX_BYTES]),
            Bytes::from_static(b"x\r\n--test--\r\n"),
        ])
        .map(Ok::<_, Infallible>);
        assert!(matches!(
            policy().receive_web_note(request(Body::from_stream(chunks))).await,
            Err(ApiError::PayloadTooLarge("photo part exceeds the JPEG byte limit"))
        ));
    }

    #[test]
    fn boundaries_follow_rfc_2046() {
        let longest = "a".repeat(70);
        let too_long = "a".repeat(71);
        for (boundary, valid) in [
            ("test", true),
            (longest.as_str(), true),
            (too_long.as_str(), false),
            ("", false),
            ("inner space", true),
            ("trailing ", false),
            ("'()+_,-./:=?", true),
            ("semi;colon", false),
            ("quote\"", false),
            ("ä", false),
        ] {
            assert_eq!(valid_boundary(boundary), valid, "{boundary:?}");
        }
    }

    #[tokio::test]
    async fn declared_lengths_are_accepted_up_to_12_672_768_bytes() {
        let body = format!("{METADATA}{{\"title\":\"Note\"}}\r\n{END}");
        for (length, accepted) in [(12_672_768_u64, true), (12_672_769, false)] {
            let request = Request::post("/entries")
                .header(header::CONTENT_TYPE, "multipart/form-data; boundary=test")
                .header(header::CONTENT_LENGTH, length)
                .body(Body::from(body.clone()))
                .unwrap();
            let result = policy().receive(request).await.map(drop);
            if accepted {
                assert!(result.is_ok(), "{length}");
            } else {
                assert!(
                    matches!(result, Err(ApiError::PayloadTooLarge(detail)) if detail == "entry upload exceeds the request byte limit"),
                    "{length}"
                );
            }
        }
    }

    #[tokio::test]
    async fn streamed_bodies_are_accepted_up_to_12_672_768_bytes() {
        let form = format!("{METADATA}{{\"title\":\"Note\"}}\r\n{END}");
        for (length, accepted) in [(12_672_768, true), (12_672_769, false)] {
            let trailing = vec![b'x'; length - form.len()];
            let chunks = stream::iter([Bytes::from(form.clone()), Bytes::from(trailing)]).map(Ok::<_, Infallible>);
            let result = policy().receive(request(Body::from_stream(chunks))).await;
            assert_eq!(result.is_ok(), accepted, "{length}");
        }
    }

    #[tokio::test]
    async fn web_note_forms_carry_the_observed_time_and_accept_four_photo_fields() {
        let field = |name: &str, value: &str| {
            format!("--test\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
        };
        let photo = "--test\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"\"\r\n\r\n\r\n";
        let body = [
            field("observed_at", "2026-06-01T10:15"),
            field("observed_original", "2026-06-01T10:00"),
            photo.repeat(4),
            END.to_owned(),
        ]
        .concat();
        let form = policy().receive_web_note(request(Body::from(body))).await.unwrap();
        assert_eq!(form.observed_at, "2026-06-01T10:15");
        assert_eq!(form.observed_original, "2026-06-01T10:00");
        assert_eq!(form.photos.len(), 0);
        drop(form);

        let fifth = [photo.repeat(5), END.to_owned()].concat();
        assert!(matches!(
            policy().receive_web_note(request(Body::from(fifth))).await,
            Err(ApiError::Validation(ValidationError::InvalidPhotoList))
        ));
    }

    fn policy() -> UploadPolicy {
        UploadPolicy::new(
            UploadTimeouts {
                total: Duration::from_secs(6),
                idle: Duration::from_secs(2),
            },
            Duration::from_secs(1),
        )
    }

    fn request(body: Body) -> Request {
        Request::post("/entries")
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=test")
            .body(body)
            .unwrap()
    }
}

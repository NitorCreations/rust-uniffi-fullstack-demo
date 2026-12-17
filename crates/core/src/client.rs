//! HTTP client for the backend: transport checks, bearer retry, entry requests, and bounded response parsing.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use api_types::{
    AUDIO_CONTENT_TYPE, AUDIO_MAX_BYTES, ENTRY_METADATA_MAX_BYTES, Entry, ErrorResponse, NewEntry, PHOTO_MAX_BYTES,
    UpdateEntry,
};
use bytes::Bytes;
use reqwest::{RequestBuilder, StatusCode, Url, header};
use serde::Serialize;
use uuid::Uuid;

#[cfg(not(debug_assertions))]
use crate::release_configuration;
use crate::upload::{
    PhotoFile, QueuedWriteError, entry_write, entry_write_from_files, has_jpeg_markers, read_upload_audio_file,
    serialize_metadata, validate_upload_audio, validate_upload_photo, validate_upload_photo_file,
};
use crate::{
    AuthSession, DevelopmentTls, EntryAudioEdit, EntryDraft, EntryPhotoEdit, FieldlogError, LogEntry, offline,
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
// Allow slower cellular links time to stream a 3 MB JPEG attachment or an audio clip.
const MEDIA_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest request ID an app shows. The backend sends 36 characters.
const REQUEST_ID_MAX_LENGTH: usize = 64;

/// HTTP client for the Fieldlog backend.
#[derive(uniffi::Object)]
pub struct FieldlogClient {
    pub(super) base_url: Url,
    pub(super) http: reqwest::Client,
    pub(super) auth: Option<BoundAuth>,
    // The last listing, so the next one asks only for what changed since. Held across a listing to serialize them.
    listing: tokio::sync::Mutex<Option<Listing>>,
}

/// The account's entries as of a change token.
struct Listing {
    /// Every entry, newest creation first.
    entries: Vec<LogEntry>,
    /// The token to list changes since.
    since: String,
}

/// The session a client signs requests with, and the account it was bound to when created.
pub struct BoundAuth {
    pub(super) session: Arc<AuthSession>,
    pub(super) account_scope: String,
}

/// The fields a first write attempt changes, which the returned entry must reflect.
struct UpdatedContent {
    /// Whether the update keeps coordinates.
    location: bool,
    /// How many photos the entry must have afterwards, or `None` when every photo is kept.
    photos: Option<usize>,
    /// Whether the entry must have a clip afterwards, or `None` when the clip is kept.
    audio: Option<bool>,
}

/// Which schemes an authenticated client may use. Tests may also reach a loopback HTTP server.
#[derive(Clone, Copy)]
pub enum AuthenticatedTransport {
    Https,
    #[cfg(test)]
    TestLoopbackHttp,
}

/// What the entry returned by a successful write must show.
/// Why reading a size-limited response body stopped.
#[derive(Debug)]
pub enum BodyReadError {
    /// The connection failed before the whole body arrived.
    Transfer(reqwest::Error),
    /// The body's declared or received length exceeds the limit.
    TooLarge,
}

enum WriteExpectation {
    /// A created entry with the requested location, number of photos, and audio clip.
    /// A replayable request may return a later edit instead, which skips the content checks.
    Create {
        location: bool,
        photos: usize,
        audio: bool,
        replayable: bool,
    },
    /// An update of `id` past `base_revision`, with its content checked only on a first attempt.
    Update {
        id: Uuid,
        base_revision: Option<u64>,
        content: Option<UpdatedContent>,
    },
}

#[uniffi::export(async_runtime = "tokio")]
impl FieldlogClient {
    /// Create a client for the backend at `base_url`, for example `http://localhost:8080`.
    ///
    /// # Errors
    /// Returns [`FieldlogError::InvalidInput`] if the URL is invalid,
    /// or if it does not match the configured release backend.
    #[uniffi::constructor]
    pub fn new(base_url: &str) -> Result<Arc<Self>, FieldlogError> {
        Self::build(base_url, None, None, AuthenticatedTransport::Https)
    }

    /// Create an authenticated client bound to the same account as an offline store.
    ///
    /// Pass the account scope used to create the store.
    /// This fails if the session changed accounts before the client was created.
    ///
    /// # Errors
    /// Returns [`FieldlogError::InvalidInput`] for an insecure or unapproved URL,
    /// [`FieldlogError::Unauthenticated`] if the session is not signed in or its account does not match,
    /// or [`FieldlogError::Network`] if the HTTP client cannot be built.
    #[uniffi::constructor]
    pub fn new_authenticated_for_account(
        base_url: &str,
        auth: Arc<AuthSession>,
        account_scope: &str,
    ) -> Result<Arc<Self>, FieldlogError> {
        let client = Self::build(base_url, Some(auth), None, AuthenticatedTransport::Https)?;
        Self::for_account(client, account_scope)
    }

    /// Create an account-bound client using a development CA for one HTTPS origin.
    ///
    /// Certificate and hostname verification remain enabled.
    /// This constructor rejects development CAs in release builds.
    ///
    /// # Errors
    /// Returns [`FieldlogError::InvalidInput`] for a disallowed origin, invalid certificate, or release build,
    /// [`FieldlogError::Unauthenticated`] if the session is missing or its account does not match,
    /// or [`FieldlogError::Network`] if the HTTP client cannot be built.
    #[uniffi::constructor]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "UniFFI passes records across the FFI boundary by value"
    )]
    pub fn new_authenticated_for_account_with_development_tls(
        base_url: &str,
        auth: Arc<AuthSession>,
        account_scope: &str,
        development: DevelopmentTls,
    ) -> Result<Arc<Self>, FieldlogError> {
        let client = Self::build(base_url, Some(auth), Some(&development), AuthenticatedTransport::Https)?;
        Self::for_account(client, account_scope)
    }

    /// Fetch all entries, newest creation first.
    ///
    /// The first listing of a client reads every entry.
    /// Later ones fetch only what changed since and merge it into the previous listing,
    /// or read everything again when the backend no longer remembers that far back.
    ///
    /// # Errors
    /// Returns an error if the request fails or the backend responds with an error.
    pub async fn list_entries(&self) -> Result<Vec<LogEntry>, FieldlogError> {
        let mut listing = self.listing.lock().await;
        let since = listing.as_ref().map(|previous| previous.since.clone());
        let (changes, base) = match self.entry_changes(since.as_deref()).await {
            Ok(changes) => (changes, listing.take()),
            Err(FieldlogError::Server { status: 410, .. }) if since.is_some() => {
                (self.entry_changes(None).await?, None)
            }
            Err(error) => return Err(error),
        };
        let mut entries = base.map_or_else(Vec::new, |previous| previous.entries);
        let deleted: Vec<String> = changes.deleted_ids.iter().map(Uuid::to_string).collect();
        let written = changes
            .entries
            .into_iter()
            .map(LogEntry::try_from)
            .collect::<Result<Vec<_>, _>>()?;
        entries.retain(|entry| !deleted.contains(&entry.id) && !written.iter().any(|saved| saved.id == entry.id));
        entries.extend(written);
        if entries.len() > usize::from(api_types::ACCOUNT_ENTRY_LIMIT) {
            return Err(invalid_entry_page());
        }
        entries.sort_by(|left, right| (right.created_at, &right.id).cmp(&(left.created_at, &left.id)));
        *listing = Some(Listing {
            entries: entries.clone(),
            since: changes.next_since,
        });
        drop(listing);
        Ok(entries)
    }

    /// Create a note with normalized JPEGs in display order and an optional audio clip.
    /// Reuse the request ID only when retrying the same draft, the same JPEGs in the same order, and the same clip.
    ///
    /// # Errors
    /// Returns an error for invalid input, too many photos, or an invalid clip, a failed request,
    /// or an incompatible backend response.
    pub async fn save_entry_with_media(
        &self,
        draft: EntryDraft,
        request_id: &str,
        jpegs: Vec<Vec<u8>>,
        audio: Option<Vec<u8>>,
    ) -> Result<LogEntry, FieldlogError> {
        let id = parse_entry_id(request_id)?;
        let mut entry = NewEntry::try_from(EntryDraft {
            observed_at: draft.observed_at.or_else(|| submission_time(id)),
            ..draft
        })?;
        entry.request_id = Some(id);
        self.create_entry(entry, jpegs, audio).await
    }

    /// Update the draft and change its photos and audio clip in the same request.
    /// Pass the revision the edit is based on to reject the update if the entry changed since,
    /// or `None` to overwrite any revision.
    ///
    /// # Errors
    /// Returns an error if the ID, draft, photos, or clip are invalid, the entry is missing,
    /// [`FieldlogError::Conflict`] if the entry has a newer revision, or an error if the request fails.
    pub async fn update_entry_with_media(
        &self,
        id: &str,
        draft: EntryDraft,
        photo: EntryPhotoEdit,
        audio: EntryAudioEdit,
        base_revision: Option<u64>,
    ) -> Result<LogEntry, FieldlogError> {
        self.send_update(id, draft, photo, audio, base_revision, None).await
    }

    /// Replay a queued edit using the UUID v7 generated when the mutation was first queued.
    /// Keep the target, precondition, normalized draft, and photo and audio changes unchanged on retry.
    /// An exact replay returns the current entry without changing it again.
    ///
    /// # Errors
    /// Returns an error for invalid input, expired or reused keys, deleted or conflicting entries,
    /// or a failed request.
    pub async fn update_entry_with_request(
        &self,
        id: &str,
        draft: EntryDraft,
        photo: EntryPhotoEdit,
        audio: EntryAudioEdit,
        base_revision: Option<u64>,
        request_id: &str,
    ) -> Result<LogEntry, FieldlogError> {
        self.send_update(
            id,
            draft,
            photo,
            audio,
            base_revision,
            Some(parse_entry_id(request_id)?),
        )
        .await
    }
}

impl FieldlogClient {
    /// Create a client that adds access tokens from `auth` to requests for this backend.
    ///
    /// Authenticated requests require HTTPS.
    /// The client stays bound to the current account.
    /// Use [`Self::new_authenticated_for_account`] when pairing the client with an account-scoped store.
    ///
    /// # Errors
    /// Returns [`FieldlogError::InvalidInput`] for an insecure or unapproved URL,
    /// [`FieldlogError::Unauthenticated`] if the session is not signed in,
    /// or [`FieldlogError::Network`] if the HTTP client cannot be built.
    pub fn new_authenticated(base_url: &str, auth: Arc<AuthSession>) -> Result<Arc<Self>, FieldlogError> {
        Self::build(base_url, Some(auth), None, AuthenticatedTransport::Https)
    }

    /// Validate and create a new entry.
    ///
    /// # Errors
    /// Returns [`FieldlogError::InvalidInput`] without contacting the backend if validation fails,
    /// otherwise an error if the request fails.
    pub async fn add_entry(&self, title: String, note: Option<String>) -> Result<LogEntry, FieldlogError> {
        self.create_entry(NewEntry::new(title, note), Vec::new(), None).await
    }

    /// Save a draft. Reuse its request ID when retrying the same payload after a timeout.
    ///
    /// # Errors
    /// Returns an error for invalid input, a failed request, or an incompatible backend response.
    pub async fn save_entry(&self, draft: EntryDraft, request_id: &str) -> Result<LogEntry, FieldlogError> {
        self.save_entry_with_media(draft, request_id, Vec::new(), None).await
    }

    /// Replace the content of an existing entry, preserving its ID and creation time.
    /// Passing no location removes the saved coordinates. This method keeps any existing photo and audio clip.
    ///
    /// # Errors
    /// Returns an error if the ID or draft is invalid, the entry is missing,
    /// [`FieldlogError::Conflict`] if the entry has a newer revision, or an error if the request fails.
    pub async fn update_entry(
        &self,
        id: &str,
        draft: EntryDraft,
        base_revision: Option<u64>,
    ) -> Result<LogEntry, FieldlogError> {
        self.update_entry_with_media(id, draft, EntryPhotoEdit::Keep, EntryAudioEdit::Keep, base_revision)
            .await
    }

    async fn send_update(
        &self,
        id: &str,
        draft: EntryDraft,
        photo: EntryPhotoEdit,
        audio: EntryAudioEdit,
        base_revision: Option<u64>,
        request_id: Option<Uuid>,
    ) -> Result<LogEntry, FieldlogError> {
        let id = parse_entry_id(id)?;
        let mut update = UpdateEntry::try_from(draft)?.normalized()?;
        update.request_id = request_id;
        let photos = photo.into_request()?;
        let expected_photos = photos
            .keep_photo_ids
            .as_ref()
            .map(|keep| keep.len().saturating_add(photos.add.len()));
        update.keep_photo_ids = photos.keep_photo_ids;
        update.keep_audio = audio.keep_audio();
        let expected_audio = audio.leaves_clip();
        let url = self.url(&format!("entries/{id}"))?;
        let precondition = if_match(base_revision);
        let saved = self
            .send_entry_write(
                || {
                    Ok(self
                        .http
                        .put(url.clone())
                        .header(header::IF_MATCH, precondition.clone()))
                },
                &update,
                photos.add,
                audio.into_clip(),
            )
            .await?;
        // A replayed request may return a later edit, so only a first attempt checks the content.
        // Keeping every photo or the clip leaves it open, since another device may have changed it meanwhile.
        let content = request_id.is_none().then(|| UpdatedContent {
            location: update.location.is_some(),
            photos: expected_photos,
            audio: expected_audio,
        });
        verify_write_response(
            saved,
            WriteExpectation::Update {
                id,
                base_revision,
                content,
            },
        )
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl FieldlogClient {
    /// Fetch one of an entry's JPEGs as bytes without persisting it locally.
    ///
    /// # Errors
    /// Returns an error if an ID is invalid, the photo is missing, or the response is invalid or too large.
    pub async fn entry_photo(&self, entry_id: &str, photo_id: &str) -> Result<Vec<u8>, FieldlogError> {
        let entry_id = parse_entry_id(entry_id)?;
        let photo_id = parse_entry_id(photo_id)?;
        let url = self.url(&format!("entries/{entry_id}/photos/{photo_id}"))?;
        let response = self
            .send_with_retry(|| Ok(self.http.get(url.clone()).timeout(MEDIA_DOWNLOAD_TIMEOUT)))
            .await?;
        let mut response = check_status(response).await?;
        if !has_media_type(&response, "image/jpeg") {
            return Err(invalid_photo_response());
        }
        let jpeg = read_media_body(&mut response, PHOTO_MAX_BYTES, invalid_photo_response).await?;
        if !has_jpeg_markers(&jpeg) {
            return Err(invalid_photo_response());
        }
        Ok(jpeg)
    }

    /// Fetch an entry's audio clip as M4A bytes without persisting it locally.
    ///
    /// # Errors
    /// Returns an error if an ID is invalid, the clip is missing, or the response is not a valid clip.
    pub async fn entry_audio(&self, entry_id: &str, audio_id: &str) -> Result<Vec<u8>, FieldlogError> {
        let entry_id = parse_entry_id(entry_id)?;
        let audio_id = parse_entry_id(audio_id)?;
        let url = self.url(&format!("entries/{entry_id}/audio/{audio_id}"))?;
        let response = self
            .send_with_retry(|| Ok(self.http.get(url.clone()).timeout(MEDIA_DOWNLOAD_TIMEOUT)))
            .await?;
        let mut response = check_status(response).await?;
        if !has_media_type(&response, AUDIO_CONTENT_TYPE) {
            return Err(invalid_audio_response());
        }
        let clip = read_media_body(&mut response, AUDIO_MAX_BYTES, invalid_audio_response).await?;
        validate_upload_audio(&clip).map_err(|_| invalid_audio_response())?;
        Ok(clip)
    }

    /// Delete an entry by id.
    ///
    /// # Errors
    /// Returns an error if the id is not a UUID, the request fails, or the entry doesn't exist.
    pub async fn delete_entry(&self, id: &str) -> Result<(), FieldlogError> {
        let id = parse_entry_id(id)?;
        let url = self.url(&format!("entries/{id}"))?;
        let response = self.send_with_retry(|| Ok(self.http.delete(url.clone()))).await?;
        check_status(response).await.map(|_| ())
    }

    /// Bring back an entry that [`Self::delete_entry`] deleted, for an Undo action.
    /// The backend keeps a deleted entry restorable for [`api_types::DELETION_UNDO_SECONDS`].
    ///
    /// # Errors
    /// Returns an error if the id is not a UUID or the request fails,
    /// a not-found server error once the entry can no longer be restored,
    /// or [`FieldlogError::UnexpectedResponse`] if the backend returns a different entry.
    pub async fn restore_entry(&self, id: &str) -> Result<LogEntry, FieldlogError> {
        let id = parse_entry_id(id)?;
        let url = self.url(&format!("entries/{id}/restore"))?;
        // Strict proxies answer 411 to a POST without a length, which reqwest leaves out when there is no body.
        let response = self
            .send_with_retry(|| Ok(self.http.post(url.clone()).header(header::CONTENT_LENGTH, 0)))
            .await?;
        let restored: Entry = parse_json(check_status(response).await?).await?;
        if restored.id != id {
            return Err(FieldlogError::UnexpectedResponse {
                detail: "The backend restored a different entry.".to_owned(),
            });
        }
        restored.try_into()
    }
}

impl FieldlogClient {
    pub(super) fn build(
        base_url: &str,
        auth: Option<Arc<AuthSession>>,
        development: Option<&DevelopmentTls>,
        transport: AuthenticatedTransport,
    ) -> Result<Arc<Self>, FieldlogError> {
        let base_url = parse_backend_url(base_url)?;
        let is_development = development.is_some();
        #[cfg(not(debug_assertions))]
        if development.is_some() {
            return Err(FieldlogError::InvalidInput {
                detail: "development CAs are unavailable in release builds".into(),
            });
        }
        #[cfg(debug_assertions)]
        if development.as_ref().is_some_and(|trust| !trust.allows(&base_url)) {
            return Err(FieldlogError::InvalidInput {
                detail: "development CA requires its configured HTTPS origin".into(),
            });
        }
        if auth.is_some() && !transport.allows(&base_url) {
            return Err(FieldlogError::InvalidInput {
                detail: "authenticated traffic requires HTTPS".into(),
            });
        }
        #[cfg(not(debug_assertions))]
        check_release_backend(&base_url, auth.is_some(), transport)?;
        #[cfg(debug_assertions)]
        if auth.is_none() && base_url.scheme() == "http" && !is_development_http_host(&base_url) {
            return Err(FieldlogError::InvalidInput {
                detail: "plain HTTP is limited to loopback, local, and private network hosts".into(),
            });
        }
        let auth = auth
            .map(|session| {
                let account_scope = session.account_scope().map_err(FieldlogError::from)?;
                Ok::<_, FieldlogError>(BoundAuth { session, account_scope })
            })
            .transpose()?;
        let http = build_http_client(development, REQUEST_TIMEOUT).map_err(|error| {
            if is_development {
                FieldlogError::InvalidInput {
                    detail: "invalid development CA certificate".into(),
                }
            } else {
                FieldlogError::from(error)
            }
        })?;
        Ok(Arc::new(Self {
            base_url,
            http,
            auth,
            listing: tokio::sync::Mutex::new(None),
        }))
    }

    pub(super) fn for_account(client: Arc<Self>, account_scope: &str) -> Result<Arc<Self>, FieldlogError> {
        if client
            .auth
            .as_ref()
            .is_some_and(|bound| bound.account_scope == account_scope)
        {
            Ok(client)
        } else {
            Err(FieldlogError::Unauthenticated)
        }
    }

    /// Replay a queued delete. A note that is already gone counts as deleted.
    pub(crate) async fn send_queued_delete(&self, upload: &offline::QueuedUpload) -> Result<(), FieldlogError> {
        let entry_id = upload.entry_id.ok_or_else(|| FieldlogError::InvalidInput {
            detail: "A queued delete names no note.".to_owned(),
        })?;
        let url = self.url(&format!("entries/{entry_id}"))?;
        let precondition = if_match(upload.base_revision);
        let response = self
            .send_with_retry(|| {
                Ok(self
                    .http
                    .delete(url.clone())
                    .header(header::IF_MATCH, precondition.clone()))
            })
            .await
            .map_err(classify_write_error)?;
        match check_status(response).await.map_err(classify_write_error) {
            // A note that is already gone is what the delete asked for.
            Ok(_) | Err(FieldlogError::Server { status: 404, .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Replay a queued submission from private storage, streaming any new JPEGs directly from disk.
    ///
    /// Reopens each photo sidecar from byte zero on each attempt (including after a 401 token refresh)
    /// without copying JPEG bytes across FFI or holding a full in-memory copy during upload.
    pub(crate) async fn send_queued_upload(
        &self,
        upload: &offline::QueuedUpload,
    ) -> Result<LogEntry, QueuedWriteError> {
        if let Some(entry_id) = upload.entry_id {
            let mut update = UpdateEntry::try_from(upload.draft.clone())?
                .normalized()
                .map_err(FieldlogError::from)?;
            update.request_id = Some(upload.request_id);
            update.keep_photo_ids.clone_from(&upload.keep_photo_ids);
            update.keep_audio = upload.keep_audio;
            let url = self.url(&format!("entries/{entry_id}"))?;
            let precondition = if_match(upload.base_revision);
            let saved = self
                .send_entry_write_from_file(
                    || {
                        Ok(self
                            .http
                            .put(url.clone())
                            .header(header::IF_MATCH, precondition.clone()))
                    },
                    &update,
                    &upload.photo_files,
                    upload.audio_file.as_deref(),
                )
                .await?;
            let expected = WriteExpectation::Update {
                id: entry_id,
                base_revision: upload.base_revision,
                content: None,
            };
            Ok(verify_write_response(saved, expected)?)
        } else {
            let mut entry = NewEntry::try_from(EntryDraft {
                observed_at: upload.draft.observed_at.or_else(|| submission_time(upload.request_id)),
                ..upload.draft.clone()
            })?
            .normalized()
            .map_err(FieldlogError::from)?;
            entry.request_id = Some(upload.request_id);
            let url = self.url("entries")?;
            let saved = self
                .send_entry_write_from_file(
                    || Ok(self.http.post(url.clone())),
                    &entry,
                    &upload.photo_files,
                    upload.audio_file.as_deref(),
                )
                .await?;
            let expected = WriteExpectation::Create {
                location: entry.location.is_some(),
                photos: upload.photo_files.len(),
                audio: upload.audio_file.is_some(),
                replayable: true,
            };
            Ok(verify_write_response(saved, expected)?)
        }
    }

    async fn create_entry(
        &self,
        entry: NewEntry,
        jpegs: Vec<Vec<u8>>,
        audio: Option<Vec<u8>>,
    ) -> Result<LogEntry, FieldlogError> {
        let entry = entry.normalized()?;
        let photos = EntryPhotoEdit::Change {
            keep_photo_ids: Vec::new(),
            add: jpegs,
        }
        .into_request()?
        .add;
        let url = self.url("entries")?;
        let expected = WriteExpectation::Create {
            location: entry.location.is_some(),
            photos: photos.len(),
            audio: audio.is_some(),
            replayable: entry.request_id.is_some(),
        };
        let saved = self
            .send_entry_write(|| Ok(self.http.post(url.clone())), &entry, photos, audio)
            .await?;
        verify_write_response(saved, expected)
    }

    pub(super) fn url(&self, path: &str) -> Result<Url, FieldlogError> {
        self.base_url.join(path).map_err(|err| FieldlogError::InvalidInput {
            detail: format!("invalid path: {err}"),
        })
    }

    /// List entries written and deleted since a change token, or every entry without one.
    async fn entry_changes(&self, since: Option<&str>) -> Result<api_types::EntryChanges, FieldlogError> {
        let mut url = self.url("entries/changes")?;
        if let Some(since) = since {
            url.query_pairs_mut().append_pair("since", since);
        }
        let response = self.send_with_retry(|| Ok(self.http.get(url.clone()))).await?;
        read_entry_changes(response).await
    }

    async fn send_with_retry<F>(&self, build_request: F) -> Result<reqwest::Response, FieldlogError>
    where
        F: Fn() -> Result<RequestBuilder, FieldlogError> + Sync,
    {
        self.send_with_retry_async(|| {
            let built = build_request();
            async move { built }
        })
        .await
    }

    async fn send_with_retry_async<F, Fut, E>(&self, build_request: F) -> Result<reqwest::Response, E>
    where
        F: Fn() -> Fut + Sync,
        Fut: Future<Output = Result<RequestBuilder, E>> + Send,
        E: From<FieldlogError>,
    {
        let Some(auth) = &self.auth else {
            return Ok(build_request().await?.send().await.map_err(FieldlogError::from)?);
        };
        let initial_token = auth
            .session
            .access_token_for_account(Some(&auth.account_scope))
            .await
            .map_err(FieldlogError::from)?;
        let response = build_request()
            .await?
            .bearer_auth(&initial_token)
            .send()
            .await
            .map_err(FieldlogError::from)?;
        if response.status() != StatusCode::UNAUTHORIZED {
            return Ok(response);
        }
        let refreshed_token = auth
            .session
            .refresh_if_current(Some(&auth.account_scope), &initial_token)
            .await
            .map_err(FieldlogError::from)?;
        let retry = build_request()
            .await?
            .bearer_auth(&refreshed_token)
            .send()
            .await
            .map_err(FieldlogError::from)?;
        if retry.status() == StatusCode::UNAUTHORIZED {
            // Even if secure storage fails, present the rejection so the app can persist its own lock.
            let _cleanup = auth
                .session
                .purge_if_current(&auth.account_scope, &refreshed_token)
                .await;
        }
        Ok(retry)
    }

    async fn send_entry_write<F>(
        &self,
        build_request: F,
        metadata: &(impl Serialize + Sync),
        jpegs: Vec<Vec<u8>>,
        audio: Option<Vec<u8>>,
    ) -> Result<Entry, FieldlogError>
    where
        F: Fn() -> Result<RequestBuilder, FieldlogError> + Sync,
    {
        let metadata_json = serialize_metadata(metadata)?;
        for jpeg in &jpegs {
            validate_upload_photo(jpeg)?;
        }
        if let Some(clip) = &audio {
            validate_upload_audio(clip)?;
        }
        // A retry after a token refresh builds the request again, which shares these bytes instead of copying them.
        let jpegs: Vec<Bytes> = jpegs.into_iter().map(Bytes::from).collect();
        let audio = audio.map(Bytes::from);
        let response = self
            .send_with_retry(|| entry_write(build_request()?, metadata_json.clone(), &jpegs, audio.clone()))
            .await?;
        parse_json(response).await.map_err(classify_write_error)
    }

    async fn send_entry_write_from_file<F>(
        &self,
        build_request: F,
        metadata: &(impl Serialize + Sync),
        photo_paths: &[PathBuf],
        audio_path: Option<&Path>,
    ) -> Result<Entry, QueuedWriteError>
    where
        F: Fn() -> Result<RequestBuilder, FieldlogError> + Sync,
    {
        let metadata_json = serialize_metadata(metadata)?;
        let mut photos = Vec::with_capacity(photo_paths.len());
        for path in photo_paths {
            photos.push(PhotoFile {
                path,
                len: validate_upload_photo_file(path).await?,
            });
        }
        let photos = &photos;
        let audio = match audio_path {
            Some(path) => Some(read_upload_audio_file(path).await?),
            None => None,
        };
        let audio = &audio;
        let response = self
            .send_with_retry_async(|| {
                let request = build_request();
                let metadata_part = metadata_json.clone();
                async move { entry_write_from_files(request?, metadata_part, photos, audio.clone()).await }
            })
            .await?;
        Ok(parse_json(response).await.map_err(classify_write_error)?)
    }
}

impl AuthenticatedTransport {
    pub(super) fn allows(self, url: &Url) -> bool {
        if url.host().is_none() || !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
            return false;
        }
        match self {
            Self::Https => url.scheme() == "https",
            #[cfg(test)]
            Self::TestLoopbackHttp => url.scheme() == "https" || (url.scheme() == "http" && is_loopback_url(url)),
        }
    }
}

pub fn build_http_client(
    development: Option<&DevelopmentTls>,
    timeout: Duration,
) -> Result<reqwest::Client, reqwest::Error> {
    let builder = reqwest::Client::builder()
        .connect_timeout(timeout)
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none());
    #[cfg(target_os = "android")]
    // The UniFFI client does not initialize the platform verifier's JNI runtime.
    let builder = if development.is_none() {
        builder.tls_certs_only(
            webpki_root_certs::TLS_SERVER_ROOT_CERTS
                .iter()
                .map(|certificate| reqwest::Certificate::from_der(certificate.as_ref()))
                .collect::<Result<Vec<_>, _>>()?,
        )
    } else {
        builder
    };
    #[cfg(debug_assertions)]
    let builder = if let Some(trust) = development {
        let certificate = reqwest::Certificate::from_pem(&trust.root_pem)?;
        builder.tls_certs_only([certificate])
    } else {
        builder
    };
    #[cfg(not(debug_assertions))]
    let _ = development;
    builder.build()
}

/// Read a response body, refusing one whose declared or received length exceeds `max_bytes`.
pub async fn read_body_within(response: &mut reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, BodyReadError> {
    let declared = response.content_length();
    if declared.is_some_and(|length| !usize::try_from(length).is_ok_and(|size| size <= max_bytes)) {
        return Err(BodyReadError::TooLarge);
    }
    let capacity = declared
        .and_then(|length| usize::try_from(length).ok())
        .map_or(0, |size| size.min(max_bytes));
    let mut bytes = Vec::with_capacity(capacity);
    while let Some(chunk) = response.chunk().await.map_err(BodyReadError::Transfer)? {
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err(BodyReadError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Read a backend response body of at most `max_bytes`, reporting a larger one as a failed request.
pub async fn read_bounded_body(mut response: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, FieldlogError> {
    read_body_within(&mut response, max_bytes)
        .await
        .map_err(|error| match error {
            BodyReadError::Transfer(error) => error.into(),
            BodyReadError::TooLarge => FieldlogError::Network {
                detail: "The backend response exceeds its size limit.".into(),
            },
        })
}

pub fn classify_write_error(error: FieldlogError) -> FieldlogError {
    match error {
        FieldlogError::Server {
            status: status @ (408 | 429 | 500 | 502..=504),
            detail,
            request_id,
        } => FieldlogError::RetryableServer {
            status,
            detail,
            request_id,
        },
        FieldlogError::Server {
            status: 412, detail, ..
        } => FieldlogError::Conflict { detail },
        error => error,
    }
}

pub fn if_match(base_revision: Option<u64>) -> String {
    base_revision.map_or_else(|| "*".to_owned(), |revision| format!("\"{revision}\""))
}

pub fn invalid_photo_response() -> FieldlogError {
    FieldlogError::Network {
        detail: "The backend did not return a bounded JPEG attachment.".into(),
    }
}

pub fn invalid_audio_response() -> FieldlogError {
    FieldlogError::Network {
        detail: "The backend did not return a valid audio clip.".into(),
    }
}

/// Whether a response declares the given media type, ignoring its parameters and case.
pub fn has_media_type(response: &reqwest::Response, media_type: &str) -> bool {
    response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case(media_type))
}

/// The UUID is generated on device before enqueue, so deferred sends and retries use the same time.
pub fn submission_time(id: Uuid) -> Option<SystemTime> {
    let (seconds, nanos) = id.get_timestamp()?.to_unix();
    SystemTime::UNIX_EPOCH.checked_add(Duration::new(seconds, nanos))
}

pub fn parse_entry_id(value: &str) -> Result<Uuid, FieldlogError> {
    Uuid::parse_str(value).map_err(|err| FieldlogError::InvalidInput {
        detail: format!("invalid id: {err}"),
    })
}

pub fn parse_backend_url(value: &str) -> Result<Url, FieldlogError> {
    let mut base_url = Url::parse(value).map_err(|err| FieldlogError::InvalidInput {
        detail: format!("invalid base URL: {err}"),
    })?;
    if !matches!(base_url.scheme(), "http" | "https") {
        return Err(FieldlogError::InvalidInput {
            detail: "backend URL must start with http:// or https://".into(),
        });
    }
    if !base_url.username().is_empty()
        || base_url.password().is_some()
        || base_url.query().is_some()
        || base_url.fragment().is_some()
    {
        return Err(FieldlogError::InvalidInput {
            detail: "backend URL cannot include credentials, a query, or a fragment".into(),
        });
    }
    // Treat a deployment prefix as a directory, even if the user left off the trailing slash.
    if !base_url.path().ends_with('/') {
        base_url
            .path_segments_mut()
            .map_err(|()| FieldlogError::InvalidInput {
                detail: "invalid backend URL path".into(),
            })?
            .push("");
    }
    Ok(base_url)
}

/// Whether a debug build may send anonymous plain HTTP to this host.
///
/// Allows the machine itself, the Android emulator's host alias `10.0.2.2`,
/// `.local` names, and private network addresses, so physical test devices can reach a development backend.
/// Public hosts need HTTPS so a mistyped address never sends notes in cleartext over the internet.
#[cfg(debug_assertions)]
pub fn is_development_http_host(url: &Url) -> bool {
    match url.host() {
        Some(openidconnect::url::Host::Domain(host)) => host
            .rsplit('.')
            .next()
            .is_some_and(|label| label.eq_ignore_ascii_case("localhost") || label.eq_ignore_ascii_case("local")),
        Some(openidconnect::url::Host::Ipv4(address)) => {
            address.is_loopback() || address.is_private() || address.is_link_local()
        }
        Some(openidconnect::url::Host::Ipv6(address)) => {
            address.is_loopback() || address.is_unique_local() || address.is_unicast_link_local()
        }
        None => false,
    }
}

#[cfg(test)]
pub fn is_loopback_url(url: &Url) -> bool {
    match url.host() {
        Some(openidconnect::url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(openidconnect::url::Host::Ipv4(address)) => address.is_loopback(),
        Some(openidconnect::url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

pub async fn check_status(response: reqwest::Response) -> Result<reqwest::Response, FieldlogError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    if status == StatusCode::UNAUTHORIZED {
        return Err(FieldlogError::Unauthenticated);
    }
    let request_id = response_request_id(response.headers());
    let detail = read_bounded_body(response, ENTRY_METADATA_MAX_BYTES)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ErrorResponse>(&bytes).ok())
        .map_or_else(|| status_text(status), |body| body.error);
    Err(FieldlogError::Server {
        status: status.as_u16(),
        detail,
        request_id,
    })
}

/// The ID that the backend gave a request, unless it is too long or not a plain identifier.
///
/// A proxy can answer instead of the backend, and apps show this value, so anything else is dropped.
fn response_request_id(headers: &header::HeaderMap) -> Option<String> {
    let id = headers.get("x-request-id")?.to_str().ok()?;
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
    (!id.is_empty() && id.len() <= REQUEST_ID_MAX_LENGTH && id.bytes().all(plain)).then(|| id.to_owned())
}

pub fn invalid_entry_page() -> FieldlogError {
    FieldlogError::Network {
        detail: "The backend returned an invalid entry page.".into(),
    }
}

/// Bound the response before deserialization, including when the server omits Content-Length.
/// A listing holds at most the account's entry limit, each within the metadata limit,
/// and as many deleted IDs again.
pub async fn read_entry_changes(response: reqwest::Response) -> Result<api_types::EntryChanges, FieldlogError> {
    let max_bytes =
        usize::from(api_types::ACCOUNT_ENTRY_LIMIT).saturating_mul(ENTRY_METADATA_MAX_BYTES.saturating_add(64));
    let bytes = read_bounded_body(check_status(response).await?, max_bytes).await?;
    let changes: api_types::EntryChanges = serde_json::from_slice(&bytes).map_err(|_| invalid_entry_page())?;
    if changes.entries.len() > usize::from(api_types::ACCOUNT_ENTRY_LIMIT)
        || changes.next_since.is_empty()
        || changes.next_since.len() > 128
    {
        return Err(invalid_entry_page());
    }
    Ok(changes)
}

pub async fn parse_json<T: serde::de::DeserializeOwned>(response: reqwest::Response) -> Result<T, FieldlogError> {
    let bytes = read_bounded_body(check_status(response).await?, ENTRY_METADATA_MAX_BYTES).await?;
    serde_json::from_slice(&bytes).map_err(|_| FieldlogError::Network {
        detail: "The backend returned an invalid JSON response.".into(),
    })
}

pub fn status_text(status: StatusCode) -> String {
    status.canonical_reason().unwrap_or("unknown error").to_owned()
}

/// Refuse a release backend that is not HTTPS, or that is not the backend this release was built for.
///
/// The HTTPS check covers only unauthenticated clients,
/// since authenticated ones were already checked against the transport.
#[cfg(not(debug_assertions))]
fn check_release_backend(
    base_url: &Url,
    authenticated: bool,
    transport: AuthenticatedTransport,
) -> Result<(), FieldlogError> {
    if !authenticated && !transport.allows(base_url) {
        return Err(FieldlogError::InvalidInput {
            detail: "release backend URLs require HTTPS".into(),
        });
    }
    if matches!(transport, AuthenticatedTransport::Https)
        && *base_url != parse_backend_url(&release_configuration()?.api_base_url)?
    {
        return Err(FieldlogError::InvalidInput {
            detail: "backend URL is not approved for this release".into(),
        });
    }
    Ok(())
}

/// Check that a write response describes the requested change before handing the entry to the app.
/// Read a downloaded photo or clip of at most `max_bytes`.
/// A larger body is the `invalid` response error, and a failed transfer stays a network error that a retry can fix.
async fn read_media_body(
    response: &mut reqwest::Response,
    max_bytes: usize,
    invalid: fn() -> FieldlogError,
) -> Result<Vec<u8>, FieldlogError> {
    read_body_within(response, max_bytes)
        .await
        .map_err(|error| match error {
            BodyReadError::Transfer(error) => error.into(),
            BodyReadError::TooLarge => invalid(),
        })
}

fn verify_write_response(saved: Entry, expected: WriteExpectation) -> Result<LogEntry, FieldlogError> {
    let unexpected = |detail: &str| {
        Err(FieldlogError::UnexpectedResponse {
            detail: detail.to_owned(),
        })
    };
    match expected {
        WriteExpectation::Create {
            location,
            photos,
            audio,
            replayable,
        } => {
            let later_edit = replayable && saved.revision > 1;
            if !later_edit && location && saved.location.is_none() {
                return unexpected("The backend did not save the requested location.");
            }
            if !later_edit && photos != saved.photos.len() {
                return unexpected("The backend returned an unexpected photo state after creating the entry.");
            }
            if !later_edit && audio != saved.audio.is_some() {
                return unexpected("The backend returned an unexpected audio clip after creating the entry.");
            }
        }
        WriteExpectation::Update {
            id,
            base_revision,
            content,
        } => {
            let content_matches = content.is_none_or(|content| {
                content.location == saved.location.is_some()
                    && content.photos.is_none_or(|photos| photos == saved.photos.len())
                    && content.audio.is_none_or(|audio| audio == saved.audio.is_some())
            });
            let revision_advanced = base_revision.is_none_or(|base| saved.revision > base);
            if saved.id != id || !content_matches || !revision_advanced {
                return unexpected("The backend returned an unexpected entry after updating.");
            }
        }
    }
    saved.try_into()
}

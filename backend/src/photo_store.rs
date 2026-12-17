//! Private object storage for validated JPEG photos and audio clips (S3 `SigV4` or local directory).

use std::fmt;
#[cfg(feature = "local-dev")]
use std::io;
#[cfg(feature = "local-dev")]
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use api_types::{AUDIO_CONTENT_TYPE, AUDIO_MAX_BYTES, PHOTO_MAX_BYTES};
use aws_lc_rs::hmac;
use axum::body::Bytes;
use jiff::Timestamp;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HOST, HeaderName, HeaderValue};
use reqwest::{Method, StatusCode, Url};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use tokio::sync::{Notify, watch};
use uuid::Uuid;

use crate::config::{PhotoStoreConfig, S3PhotoStoreConfig};
use crate::db::{self, StoredObject};
use crate::errors::ApiError;

const OBJECT_TIMEOUT: Duration = Duration::from_secs(30);
const DELETION_POLL_INTERVAL: Duration = Duration::from_secs(60);
const DELETION_RETRY_DELAY_SECONDS: i32 = 60;
/// Longer than one object request ([`OBJECT_TIMEOUT`]), so a lease never runs out while its deletion is in flight.
const DELETION_LEASE_SECONDS: i32 = 120;
const DELETION_BATCH_LIMIT: usize = 64;
/// The SHA-256 digest of an empty request body, which signs requests that send none.
const EMPTY_SHA256: [u8; 32] = [
    0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f, 0xb9, 0x24, 0x27, 0xae, 0x41,
    0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b, 0x78, 0x52, 0xb8, 0x55,
];
const X_AMZ_DATE: HeaderName = HeaderName::from_static("x-amz-date");
const X_AMZ_CONTENT_SHA256: HeaderName = HeaderName::from_static("x-amz-content-sha256");

/// Object storage client for entry photos and audio clips.
#[derive(Debug)]
pub struct PhotoStore {
    backend: StoreBackend,
}

/// A photo or audio object uploaded for an entry write that has not committed yet.
///
/// Call [`UncommittedObject::committed`] once the entry stores the key,
/// or [`UncommittedObject::discard`] when the write fails or replays an earlier one.
/// Dropping it otherwise, such as when the processing deadline cancels the write,
/// discards the object in a background task.
/// The `pending_uploads` reservation covers a crash before either runs.
#[derive(Debug)]
pub(crate) struct UncommittedObject {
    stored: Option<StoredObject>,
    cleanup: ObjectCleanup,
}

/// What discarding an uncommitted object needs, cloned into the background task on drop.
#[derive(Debug, Clone)]
struct ObjectCleanup {
    pool: PgPool,
    photos: Arc<PhotoStore>,
    notify: Arc<Notify>,
}

/// A parsed, canonical object key.
#[derive(Debug, Clone, Copy)]
struct ObjectKey {
    kind: ObjectKind,
    #[cfg_attr(
        not(any(feature = "local-dev", feature = "fuzzing")),
        expect(dead_code, reason = "only local storage and the fuzz hooks read the ID")
    )]
    id: Uuid,
}

struct S3Backend {
    client: reqwest::Client,
    endpoint: Url,
    bucket: String,
    region: String,
    access_key_id: String,
    secret_access_key: String,
}

/// Errors returned while initializing or accessing photo object storage.
#[derive(Debug, thiserror::Error)]
pub enum PhotoStoreError {
    /// The HTTP client could not be constructed.
    #[error("could not initialize photo storage HTTP client")]
    HttpClient(#[source] reqwest::Error),
    /// The object key matches neither the strict `photos/<uuid>.jpg` nor the `audio/<uuid>.m4a` format.
    #[error("invalid object key")]
    InvalidKey,
    /// The stored object is empty or exceeds the maximum size of its kind.
    #[error("stored object exceeds maximum size")]
    TooLarge,
    /// The downloaded bytes did not match the expected SHA-256 digest.
    #[error("stored object failed integrity verification")]
    IntegrityMismatch,
    /// A network, authentication, or upstream HTTP error occurred.
    #[error("photo object storage request failed")]
    Remote,
    /// Local filesystem storage failed.
    #[cfg(feature = "local-dev")]
    #[error("local photo storage failed")]
    Io(#[from] io::Error),
}

/// The kinds of object an entry stores, each under its own key prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKind {
    /// A validated JPEG photo under `photos/<uuid>.jpg`.
    Photo,
    /// A validated AAC clip under `audio/<uuid>.m4a`.
    Audio,
}

#[derive(Debug)]
enum StoreBackend {
    S3(S3Backend),
    #[cfg(feature = "local-dev")]
    LocalDir(PathBuf),
}

impl PhotoStore {
    /// Build a photo store from runtime configuration.
    ///
    /// # Errors
    /// Returns [`PhotoStoreError`] if the HTTP client or local storage directory cannot be initialized.
    pub fn from_config(config: &PhotoStoreConfig) -> Result<Self, PhotoStoreError> {
        match config {
            PhotoStoreConfig::S3(s3) => Self::s3(s3.clone()),
            #[cfg(feature = "local-dev")]
            PhotoStoreConfig::LocalDir(root) => Self::local_dir(root.clone()),
        }
    }

    /// Create a local-directory photo store (used for development, Compose, and tests).
    ///
    /// # Errors
    /// Returns [`PhotoStoreError::Io`] if the storage directory cannot be created.
    #[cfg(feature = "local-dev")]
    pub fn local_dir(root: PathBuf) -> Result<Self, PhotoStoreError> {
        for kind in [ObjectKind::Photo, ObjectKind::Audio] {
            std::fs::create_dir_all(root.join(kind.prefix()))?;
        }
        Ok(Self {
            backend: StoreBackend::LocalDir(root),
        })
    }

    /// Generate a fresh, opaque, PII-free object key for a newly uploaded object of `kind`.
    #[must_use]
    pub fn new_object_key(kind: ObjectKind) -> String {
        format!("{}/{}.{}", kind.prefix(), Uuid::now_v7(), kind.extension())
    }

    fn s3(config: S3PhotoStoreConfig) -> Result<Self, PhotoStoreError> {
        let client = build_http_client()?;
        Ok(Self {
            backend: StoreBackend::S3(S3Backend {
                client,
                endpoint: config.endpoint,
                bucket: config.bucket,
                region: config.region,
                access_key_id: config.access_key_id,
                secret_access_key: config.secret_access_key,
            }),
        })
    }

    /// Store validated bytes under `object_key`, with the media type of the key's kind.
    ///
    /// # Errors
    /// Returns [`PhotoStoreError`] if the key is invalid, the bytes are empty or exceed the kind's limit,
    /// or storage fails.
    pub async fn put(&self, object_key: &str, bytes: &[u8]) -> Result<(), PhotoStoreError> {
        let sha256 = Sha256::digest(bytes).into();
        self.put_digested(object_key, Bytes::copy_from_slice(bytes), &sha256)
            .await
    }

    /// Store validated bytes whose SHA-256 digest the caller already computed, without copying or hashing them again.
    ///
    /// # Errors
    /// Returns [`PhotoStoreError`] if the key is invalid, the bytes are empty or exceed the kind's limit,
    /// or storage fails.
    pub(crate) async fn put_digested(
        &self,
        object_key: &str,
        bytes: Bytes,
        sha256: &[u8; 32],
    ) -> Result<(), PhotoStoreError> {
        let key = parse_object_key(object_key)?;
        if bytes.is_empty() || bytes.len() > key.kind.max_bytes() {
            return Err(PhotoStoreError::TooLarge);
        }
        match &self.backend {
            StoreBackend::S3(s3) => s3.put(object_key, bytes, key.kind.content_type(), sha256).await,
            #[cfg(feature = "local-dev")]
            StoreBackend::LocalDir(root) => local_put(root, key, &bytes).await,
        }
    }

    /// Fetch the bytes for `object_key`, verifying their SHA-256 digest.
    ///
    /// Returns `Ok(None)` if the object does not exist.
    ///
    /// # Errors
    /// Returns [`PhotoStoreError`] if the key is invalid, the object is oversized/corrupt, or storage fails.
    pub async fn get(&self, object_key: &str, expected_sha256: &[u8]) -> Result<Option<Vec<u8>>, PhotoStoreError> {
        let key = parse_object_key(object_key)?;
        let bytes = match &self.backend {
            StoreBackend::S3(s3) => s3.get(object_key, key.kind.max_bytes()).await?,
            #[cfg(feature = "local-dev")]
            StoreBackend::LocalDir(root) => local_get(root, key).await?,
        };
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        if bytes.len() > key.kind.max_bytes() {
            return Err(PhotoStoreError::TooLarge);
        }
        let actual = Sha256::digest(&bytes);
        if actual.as_slice() != expected_sha256 {
            return Err(PhotoStoreError::IntegrityMismatch);
        }
        Ok(Some(bytes))
    }

    /// Idempotently delete `object_key`. Missing objects count as deleted.
    ///
    /// # Errors
    /// Returns [`PhotoStoreError`] if the key is invalid or deletion fails.
    pub async fn delete(&self, object_key: &str) -> Result<(), PhotoStoreError> {
        #[cfg_attr(
            not(feature = "local-dev"),
            expect(unused_variables, reason = "the parsed key is used by local_delete only")
        )]
        let key = parse_object_key(object_key)?;
        match &self.backend {
            StoreBackend::S3(s3) => s3.delete(object_key).await,
            #[cfg(feature = "local-dev")]
            StoreBackend::LocalDir(root) => local_delete(root, key).await,
        }
    }

    /// Drain up to `batch_limit` due rows from `photo_deletions`, deleting each object idempotently.
    ///
    /// Returns `(completed_count, interrupted)` so maintenance jobs and workers can report progress.
    pub async fn drain_deletions(
        &self,
        pool: &PgPool,
        batch_limit: usize,
        mut should_stop: impl FnMut() -> bool,
    ) -> (usize, bool) {
        let mut completed = 0;
        for _ in 0..batch_limit {
            if should_stop() {
                return (completed, true);
            }
            match self.process_one_deletion(pool).await {
                Ok(true) => completed = completed.saturating_add(1),
                Ok(false) => return (completed, false),
                Err(()) => return (completed, true),
            }
        }
        (completed, false)
    }

    /// Continuously drain `photo_deletions` when woken by `notify` or on the periodic fallback interval.
    pub(crate) async fn run_deletion_worker(
        &self,
        pool: &PgPool,
        notify: &Notify,
        mut stopping: watch::Receiver<bool>,
    ) {
        let mut interval = tokio::time::interval(DELETION_POLL_INTERVAL);
        loop {
            tokio::select! {
                _ = interval.tick() => {}
                () = notify.notified() => {}
                _ = stopping.changed() => break,
            }
            if *stopping.borrow() {
                break;
            }
            let (completed, interrupted) = self
                .drain_deletions(pool, DELETION_BATCH_LIMIT, || *stopping.borrow())
                .await;
            if completed > 0 || interrupted {
                tracing::debug!(completed, interrupted, "photo deletion worker drained batch");
            }
        }
    }

    async fn process_one_deletion(&self, pool: &PgPool) -> Result<bool, ()> {
        let key = match db::lease_due_photo_deletion(pool, DELETION_LEASE_SECONDS).await {
            Ok(Some(key)) => key,
            Ok(None) => return Ok(false),
            Err(_) => {
                tracing::warn!("could not lease due photo_deletions");
                return Err(());
            }
        };
        if self.delete(&key).await.is_ok() {
            if db::forget_photo_deletion(pool, &key).await.is_err() {
                // The lease runs out and the idempotent delete is retried.
                tracing::warn!("could not remove completed photo deletion");
                return Err(());
            }
            Ok(true)
        } else {
            tracing::warn!("photo object deletion failed; rescheduling");
            if db::reschedule_photo_deletion(pool, &key, DELETION_RETRY_DELAY_SECONDS)
                .await
                .is_err()
            {
                tracing::warn!("could not reschedule photo deletion");
            }
            Err(())
        }
    }
}

impl UncommittedObject {
    /// Reserve a new object key of `kind`, then upload the validated bytes under it.
    ///
    /// # Errors
    /// Returns [`ApiError::PhotoStorage`] if the reservation or the upload fails.
    pub(crate) async fn upload(
        pool: &PgPool,
        photos: &Arc<PhotoStore>,
        notify: &Arc<Notify>,
        kind: ObjectKind,
        bytes: Bytes,
        sha256: [u8; 32],
    ) -> Result<Self, ApiError> {
        let byte_size = i32::try_from(bytes.len()).map_err(|_| ApiError::PhotoStorage)?;
        let object_key = PhotoStore::new_object_key(kind);
        db::reserve_upload(pool, &object_key).await.map_err(|_| {
            tracing::error!("could not reserve object upload");
            ApiError::PhotoStorage
        })?;
        let object = Self {
            stored: Some(StoredObject {
                object_key: object_key.clone(),
                byte_size,
                sha256,
            }),
            cleanup: ObjectCleanup {
                pool: pool.clone(),
                photos: Arc::clone(photos),
                notify: Arc::clone(notify),
            },
        };
        if let Err(error) = photos.put_digested(&object_key, bytes, &sha256).await {
            tracing::error!(reason = %error, "object upload failed");
            object.discard().await;
            return Err(ApiError::PhotoStorage);
        }
        Ok(object)
    }

    /// The uploaded object's metadata, to store with the entry.
    pub(crate) const fn stored(&self) -> Option<&StoredObject> {
        self.stored.as_ref()
    }

    /// Keep the object because a committed entry stores its key.
    pub(crate) fn committed(mut self) {
        self.stored = None;
    }

    /// Delete the object now, or queue it for the deletion worker if that fails.
    pub(crate) async fn discard(mut self) {
        if let Some(stored) = self.stored.take() {
            self.cleanup.discard(&stored.object_key).await;
        }
    }
}

impl Drop for UncommittedObject {
    fn drop(&mut self) {
        if let Some(stored) = self.stored.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let cleanup = self.cleanup.clone();
            runtime.spawn(async move { cleanup.discard(&stored.object_key).await });
        }
    }
}

impl ObjectCleanup {
    async fn discard(&self, object_key: &str) {
        match db::abandon_upload(&self.pool, object_key).await {
            Ok(true) => {
                if self.photos.delete(object_key).await.is_ok() {
                    if db::forget_photo_deletion(&self.pool, object_key).await.is_err() {
                        tracing::warn!("could not remove completed photo deletion");
                    }
                } else {
                    tracing::warn!("could not delete uncommitted object; queued for retry");
                    self.notify.notify_one();
                }
            }
            Ok(false) => {}
            Err(_) => tracing::warn!("could not queue uncommitted object for deletion"),
        }
    }
}

impl ObjectKind {
    /// The key prefix and local directory name of this kind.
    const fn prefix(self) -> &'static str {
        match self {
            Self::Photo => "photos",
            Self::Audio => "audio",
        }
    }

    const fn extension(self) -> &'static str {
        match self {
            Self::Photo => "jpg",
            Self::Audio => "m4a",
        }
    }

    const fn content_type(self) -> &'static str {
        match self {
            Self::Photo => "image/jpeg",
            Self::Audio => AUDIO_CONTENT_TYPE,
        }
    }

    const fn max_bytes(self) -> usize {
        match self {
            Self::Photo => PHOTO_MAX_BYTES,
            Self::Audio => AUDIO_MAX_BYTES,
        }
    }
}

impl fmt::Debug for S3Backend {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("S3Backend")
            .field("endpoint", &self.endpoint)
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .field("access_key_id", &self.access_key_id)
            .finish_non_exhaustive()
    }
}

impl S3Backend {
    async fn put(
        &self,
        object_key: &str,
        bytes: Bytes,
        content_type: &'static str,
        sha256: &[u8; 32],
    ) -> Result<(), PhotoStoreError> {
        let response = self
            .signed_request(Method::PUT, object_key, sha256, Some(content_type))?
            .body(bytes)
            .send()
            .await
            .map_err(|_| PhotoStoreError::Remote)?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(PhotoStoreError::Remote)
        }
    }

    async fn get(&self, object_key: &str, max_bytes: usize) -> Result<Option<Vec<u8>>, PhotoStoreError> {
        let mut response = self
            .signed_request(Method::GET, object_key, &EMPTY_SHA256, None)?
            .send()
            .await
            .map_err(|_| PhotoStoreError::Remote)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(PhotoStoreError::Remote);
        }
        let bytes = crate::read_bounded_bytes(&mut response, max_bytes)
            .await
            .map_err(|error| match error {
                crate::BoundedBodyError::TooLarge => PhotoStoreError::TooLarge,
                crate::BoundedBodyError::Transfer(_) => PhotoStoreError::Remote,
            })?;
        Ok(Some(bytes))
    }

    async fn delete(&self, object_key: &str) -> Result<(), PhotoStoreError> {
        let response = self
            .signed_request(Method::DELETE, object_key, &EMPTY_SHA256, None)?
            .send()
            .await
            .map_err(|_| PhotoStoreError::Remote)?;
        if response.status().is_success() || response.status() == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(PhotoStoreError::Remote)
        }
    }

    fn signed_request(
        &self,
        method: Method,
        object_key: &str,
        payload_sha256: &[u8; 32],
        content_type: Option<&'static str>,
    ) -> Result<reqwest::RequestBuilder, PhotoStoreError> {
        let url = self.object_url(object_key)?;
        let host = host_header(&url).ok_or(PhotoStoreError::Remote)?;
        let now = Timestamp::now();
        let amz_date = jiff::fmt::strtime::format("%Y%m%dT%H%M%SZ", now).map_err(|_| PhotoStoreError::Remote)?;
        let date_stamp = jiff::fmt::strtime::format("%Y%m%d", now).map_err(|_| PhotoStoreError::Remote)?;
        let payload_hash = hex_lower(payload_sha256);
        let authorization = sigv4_authorization(
            method.as_str(),
            url.path(),
            &host,
            &amz_date,
            &date_stamp,
            &payload_hash,
            &self.region,
            &self.access_key_id,
            &self.secret_access_key,
        );
        let mut request = self
            .client
            .request(method, url)
            .header(HOST, host)
            .header(X_AMZ_DATE, amz_date)
            .header(X_AMZ_CONTENT_SHA256, payload_hash)
            .header(AUTHORIZATION, authorization);
        if let Some(content_type) = content_type {
            request = request.header(CONTENT_TYPE, HeaderValue::from_static(content_type));
        }
        Ok(request)
    }

    fn object_url(&self, object_key: &str) -> Result<Url, PhotoStoreError> {
        let mut url = self.endpoint.clone();
        {
            let mut segments = url.path_segments_mut().map_err(|()| PhotoStoreError::Remote)?;
            segments.pop_if_empty();
            segments.push(&self.bucket);
            for segment in object_key.split('/') {
                segments.push(segment);
            }
        }
        Ok(url)
    }
}

fn build_http_client() -> Result<reqwest::Client, PhotoStoreError> {
    reqwest::Client::builder()
        .timeout(OBJECT_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(PhotoStoreError::HttpClient)
}

/// The canonical text of an object key, or `None` for a key the store refuses.
#[cfg(feature = "fuzzing")]
pub(crate) fn canonical_object_key(key: &str) -> Option<String> {
    let ObjectKey { kind, id } = parse_object_key(key).ok()?;
    Some(format!("{}/{id}.{}", kind.prefix(), kind.extension()))
}

fn parse_object_key(key: &str) -> Result<ObjectKey, PhotoStoreError> {
    let (prefix, file) = key.split_once('/').ok_or(PhotoStoreError::InvalidKey)?;
    let kind = [ObjectKind::Photo, ObjectKind::Audio]
        .into_iter()
        .find(|kind| kind.prefix() == prefix)
        .ok_or(PhotoStoreError::InvalidKey)?;
    let raw = file
        .strip_suffix(kind.extension())
        .and_then(|rest| rest.strip_suffix('.'))
        .ok_or(PhotoStoreError::InvalidKey)?;
    let id = Uuid::parse_str(raw).map_err(|_| PhotoStoreError::InvalidKey)?;
    if id.to_string() != raw {
        return Err(PhotoStoreError::InvalidKey);
    }
    Ok(ObjectKey { kind, id })
}

#[cfg(feature = "local-dev")]
fn local_path(root: &Path, key: ObjectKey) -> PathBuf {
    root.join(key.kind.prefix())
        .join(format!("{}.{}", key.id, key.kind.extension()))
}

#[cfg(feature = "local-dev")]
async fn local_put(root: &Path, key: ObjectKey, bytes: &[u8]) -> Result<(), PhotoStoreError> {
    let dir = root.join(key.kind.prefix());
    tokio::fs::create_dir_all(&dir).await?;
    let target = local_path(root, key);
    let temp = dir.join(format!(".tmp-{}-{}.{}", key.id, Uuid::now_v7(), key.kind.extension()));
    if let Err(error) = tokio::fs::write(&temp, bytes).await {
        if let Err(cleanup_err) = tokio::fs::remove_file(&temp).await
            && cleanup_err.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(error = %cleanup_err, "could not remove temporary object file after write error");
        }
        return Err(error.into());
    }
    if let Err(error) = tokio::fs::rename(&temp, &target).await {
        if let Err(cleanup_err) = tokio::fs::remove_file(&temp).await
            && cleanup_err.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(error = %cleanup_err, "could not remove temporary object file after rename error");
        }
        return Err(error.into());
    }
    Ok(())
}

#[cfg(feature = "local-dev")]
async fn local_get(root: &Path, key: ObjectKey) -> Result<Option<Vec<u8>>, PhotoStoreError> {
    match tokio::fs::read(local_path(root, key)).await {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(feature = "local-dev")]
async fn local_delete(root: &Path, key: ObjectKey) -> Result<(), PhotoStoreError> {
    match tokio::fs::remove_file(local_path(root, key)).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn host_header(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    Some(
        url.port()
            .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}")),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "AWS SigV4 canonical signing takes fixed protocol inputs"
)]
fn sigv4_authorization(
    method: &str,
    canonical_uri: &str,
    host: &str,
    amz_date: &str,
    date_stamp: &str,
    payload_hash: &str,
    region: &str,
    access_key_id: &str,
    secret_access_key: &str,
) -> String {
    let signed_headers = "host;x-amz-content-sha256;x-amz-date";
    let canonical_headers = format!("host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n");
    let canonical_request =
        format!("{method}\n{canonical_uri}\n\n{canonical_headers}\n{signed_headers}\n{payload_hash}");
    let scope = format!("{date_stamp}/{region}/s3/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex_lower(&Sha256::digest(canonical_request.as_bytes()))
    );
    let k_date = hmac_sha256(format!("AWS4{secret_access_key}").as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex_lower(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={access_key_id}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
    )
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let signing_key = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&signing_key, data).as_ref().to_vec()
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &byte in bytes {
        out.push(hex_nibble(byte >> 4));
        out.push(hex_nibble(byte & 0x0f));
    }
    out
}

const fn hex_nibble(nibble: u8) -> char {
    match nibble {
        0..=9 => b'0'.saturating_add(nibble) as char,
        10..=15 => b'a'.saturating_add(nibble.saturating_sub(10)) as char,
        _ => '0',
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use std::time::Duration;

    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::{Path, State};
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::response::Redirect;
    use axum::routing::{delete, put};
    use reqwest::Url;
    use sha2::{Digest as _, Sha256};
    #[cfg(feature = "local-dev")]
    use sqlx::PgPool;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use tokio::net::TcpListener;
    #[cfg(feature = "local-dev")]
    use tokio::sync::{Notify, watch};
    use tokio::task::JoinHandle;

    #[cfg(feature = "local-dev")]
    use super::UncommittedObject;
    use super::{
        EMPTY_SHA256, ObjectKind, PhotoStore, PhotoStoreError, hex_lower, host_header, parse_object_key,
        sigv4_authorization,
    };
    use crate::config::S3PhotoStoreConfig;

    type MockObjects = Arc<Mutex<HashMap<String, Vec<u8>>>>;
    type SeenRequests = Arc<Mutex<Vec<SeenRequest>>>;

    /// What the mock S3 endpoint saw of one upload.
    #[derive(Debug, PartialEq, Eq)]
    struct SeenRequest {
        path: String,
        host: String,
        content_type: String,
    }

    #[test]
    fn the_empty_body_digest_is_the_digest_of_no_bytes() {
        assert_eq!(EMPTY_SHA256, <[u8; 32]>::from(Sha256::digest(b"")));
    }

    #[test]
    fn object_keys_require_strict_canonical_uuid_format() {
        for kind in [ObjectKind::Photo, ObjectKind::Audio] {
            let key = PhotoStore::new_object_key(kind);
            assert_eq!(parse_object_key(&key).unwrap().kind, kind);
        }
        for bad in [
            "",
            "photos/../escape.jpg",
            "photos/not-a-uuid.jpg",
            "other/01984660-a000-7000-8000-000000000001.jpg",
            "photos/01984660-A000-7000-8000-000000000001.jpg",
            "photos/01984660-a000-7000-8000-000000000001.png",
            "photos/01984660-a000-7000-8000-000000000001.m4a",
            "audio/01984660-a000-7000-8000-000000000001.jpg",
            "audio/01984660-a000-7000-8000-000000000001m4a",
        ] {
            assert!(
                matches!(parse_object_key(bad), Err(PhotoStoreError::InvalidKey)),
                "{bad}"
            );
        }
    }

    #[test]
    fn debug_output_redacts_the_secret_access_key() {
        let store = PhotoStore::s3(S3PhotoStoreConfig {
            endpoint: "https://s3.example.test".parse().unwrap(),
            bucket: "photos-bucket".to_owned(),
            region: "eu-north-1".to_owned(),
            access_key_id: "test-key".to_owned(),
            secret_access_key: "very-secret-value".to_owned(),
        })
        .unwrap();
        let debug = format!("{store:?}");
        assert!(!debug.contains("very-secret-value"), "{debug}");
        assert!(debug.contains("photos-bucket"));
    }

    #[test]
    fn sigv4_produces_deterministic_expected_signature() {
        // Independently verified against the AWS SigV4 specification (GET /test.txt without Range header).
        let empty_hash = hex_lower(&Sha256::digest(b""));
        let auth = sigv4_authorization(
            "GET",
            "/test.txt",
            "examplebucket.s3.amazonaws.com",
            "20130524T000000Z",
            "20130524",
            &empty_hash,
            "us-east-1",
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        );
        assert_eq!(
            auth,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature=df548e2ce037944d03f3e68682813b093763996d597cf890ca3d9037fd231eb4"
        );
    }

    #[test]
    fn host_headers_carry_an_explicit_port_only() {
        let with_port: Url = "http://127.0.0.1:9000/bucket".parse().unwrap();
        assert_eq!(host_header(&with_port).as_deref(), Some("127.0.0.1:9000"));
        let default_port: Url = "https://s3.example.test/bucket".parse().unwrap();
        assert_eq!(host_header(&default_port).as_deref(), Some("s3.example.test"));
    }

    #[tokio::test]
    async fn s3_uploads_name_the_object_and_its_media_type() {
        let seen = SeenRequests::default();
        let app = Router::new()
            .route(
                "/photos-bucket/{prefix}/{name}",
                put(
                    |State(seen): State<SeenRequests>,
                     Path((prefix, name)): Path<(String, String)>,
                     headers: HeaderMap| async move {
                        let header = |name| headers.get(name).unwrap().to_str().unwrap().to_owned();
                        seen.lock().unwrap().push(SeenRequest {
                            path: format!("{prefix}/{name}"),
                            host: header(header::HOST),
                            content_type: header(header::CONTENT_TYPE),
                        });
                        StatusCode::OK
                    },
                ),
            )
            .with_state(Arc::clone(&seen));
        let (endpoint, server) = serve(app).await;
        let store = s3_store(&endpoint);
        let photo = PhotoStore::new_object_key(ObjectKind::Photo);
        let audio = PhotoStore::new_object_key(ObjectKind::Audio);
        assert_eq!(photo.split_once('/').unwrap().0, "photos");
        assert_eq!(photo.rsplit_once('.').unwrap().1, "jpg");
        assert_eq!(audio.split_once('/').unwrap().0, "audio");
        assert_eq!(audio.rsplit_once('.').unwrap().1, "m4a");
        store.put(&photo, b"photo").await.unwrap();
        store.put(&audio, b"audio").await.unwrap();
        let host = endpoint.strip_prefix("http://").unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            [
                SeenRequest {
                    path: photo,
                    host: host.to_owned(),
                    content_type: "image/jpeg".to_owned(),
                },
                SeenRequest {
                    path: audio,
                    host: host.to_owned(),
                    content_type: "audio/mp4".to_owned(),
                },
            ]
        );
        server.abort();
    }

    #[tokio::test]
    async fn s3_requests_do_not_follow_redirects() {
        let app = Router::new()
            .route(
                "/photos-bucket/photos/{name}",
                put(|| async { Redirect::temporary("/elsewhere") }),
            )
            .route("/elsewhere", put(|| async { StatusCode::OK }));
        let (endpoint, server) = serve(app).await;
        let result = s3_store(&endpoint)
            .put(&PhotoStore::new_object_key(ObjectKind::Photo), b"photo")
            .await;
        assert!(matches!(result, Err(PhotoStoreError::Remote)), "{result:?}");
        server.abort();
    }

    #[cfg(feature = "local-dev")]
    #[tokio::test]
    async fn local_photos_are_accepted_up_to_3_000_000_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let store = PhotoStore::local_dir(dir.path().to_path_buf()).unwrap();
        let key = PhotoStore::new_object_key(ObjectKind::Photo);
        let largest = vec![7; 3_000_000];
        store.put(&key, &largest).await.unwrap();
        assert_eq!(
            store
                .get(&key, &Sha256::digest(&largest))
                .await
                .unwrap()
                .map(|bytes| bytes.len()),
            Some(3_000_000)
        );
        let over = vec![7; 3_000_001];
        assert!(matches!(
            store.put(&PhotoStore::new_object_key(ObjectKind::Photo), &over).await,
            Err(PhotoStoreError::TooLarge)
        ));
        assert!(matches!(
            store.put(&PhotoStore::new_object_key(ObjectKind::Photo), b"").await,
            Err(PhotoStoreError::TooLarge)
        ));
    }

    #[cfg(feature = "local-dev")]
    #[tokio::test]
    async fn local_reads_refuse_files_above_the_kind_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = PhotoStore::local_dir(dir.path().to_path_buf()).unwrap();
        let key = PhotoStore::new_object_key(ObjectKind::Audio);
        let over = vec![7; 640_001];
        std::fs::write(dir.path().join(&key), &over).unwrap();
        assert!(matches!(
            store.get(&key, &Sha256::digest(&over)).await,
            Err(PhotoStoreError::TooLarge)
        ));
    }

    #[cfg(feature = "local-dev")]
    #[tokio::test]
    async fn local_storage_errors_other_than_a_missing_file_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let store = PhotoStore::local_dir(dir.path().to_path_buf()).unwrap();
        let key = PhotoStore::new_object_key(ObjectKind::Photo);
        std::fs::create_dir(dir.path().join(&key)).unwrap();
        assert!(matches!(store.get(&key, &[0; 32]).await, Err(PhotoStoreError::Io(_))));
        assert!(matches!(store.delete(&key).await, Err(PhotoStoreError::Io(_))));
    }

    #[cfg(feature = "local-dev")]
    #[tokio::test]
    #[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
    async fn committed_objects_are_kept_and_dropped_ones_are_discarded() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(PhotoStore::local_dir(dir.path().to_path_buf()).unwrap());
        let pool = test_pool().await;
        let notify = Arc::new(Notify::new());
        let upload = |bytes: &'static [u8]| {
            UncommittedObject::upload(
                &pool,
                &store,
                &notify,
                ObjectKind::Photo,
                Bytes::from_static(bytes),
                Sha256::digest(bytes).into(),
            )
        };
        let kept = upload(b"kept").await.unwrap();
        let kept_key = kept.stored().unwrap().object_key.clone();
        kept.committed();
        let dropped = upload(b"dropped").await.unwrap();
        let dropped_key = dropped.stored().unwrap().object_key.clone();
        drop(dropped);

        for _ in 0..100 {
            if !dir.path().join(&dropped_key).exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!dir.path().join(&dropped_key).exists());
        // A wrongly discarded object is deleted by a task spawned before the dropped one,
        // so watching for a while longer catches it however the two tasks interleave.
        for _ in 0..10 {
            assert!(dir.path().join(&kept_key).exists());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[cfg(feature = "local-dev")]
    #[tokio::test]
    #[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
    async fn the_deletion_worker_drains_the_queue_when_notified_and_stops() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(PhotoStore::local_dir(dir.path().to_path_buf()).unwrap());
        let pool = test_pool().await;
        let key = PhotoStore::new_object_key(ObjectKind::Photo);
        store.put(&key, b"queued").await.unwrap();
        let notify = Arc::new(Notify::new());
        let (stop, stopping) = watch::channel(false);
        let worker = tokio::spawn({
            let store = Arc::clone(&store);
            let pool = pool.clone();
            let notify = Arc::clone(&notify);
            async move { store.run_deletion_worker(&pool, &notify, stopping).await }
        });
        sqlx::query!("INSERT INTO photo_deletions (object_key) VALUES ($1)", key)
            .execute(&pool)
            .await
            .unwrap();
        notify.notify_one();
        for _ in 0..100 {
            if !dir.path().join(&key).exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!dir.path().join(&key).exists());
        stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(5), worker)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
    async fn slow_object_deletion_does_not_hold_a_transaction_open() {
        let app = Router::new().route(
            "/photos-bucket/photos/{name}",
            delete(|| async {
                tokio::time::sleep(Duration::from_millis(800)).await;
                StatusCode::NO_CONTENT
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let store = PhotoStore::s3(S3PhotoStoreConfig {
            endpoint: format!("http://{addr}").parse().unwrap(),
            bucket: "photos-bucket".to_owned(),
            region: "eu-north-1".to_owned(),
            access_key_id: "test-key".to_owned(),
            secret_access_key: "test-secret".to_owned(),
        })
        .unwrap();
        // Postgres ends any session that idles inside a transaction for longer than the object request takes.
        let options = std::env::var("DATABASE_URL")
            .unwrap()
            .parse::<PgConnectOptions>()
            .unwrap()
            .options([("idle_in_transaction_session_timeout", "300")]);
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options)
            .await
            .unwrap();
        let key = PhotoStore::new_object_key(ObjectKind::Photo);
        sqlx::query!("INSERT INTO photo_deletions (object_key) VALUES ($1)", key)
            .execute(&pool)
            .await
            .unwrap();

        let mut completed: usize = 0;
        for _ in 0..20 {
            let (drained, _) = store.drain_deletions(&pool, 64, || false).await;
            completed = completed.saturating_add(drained);
            let queued = sqlx::query_scalar!("SELECT count(*) FROM photo_deletions WHERE object_key = $1", key)
                .fetch_one(&pool)
                .await
                .unwrap();
            if queued == Some(0) {
                break;
            }
        }
        assert!(completed >= 1, "the slow deletion must complete");
        server.abort();
    }

    #[cfg(feature = "local-dev")]
    #[tokio::test]
    async fn local_dir_round_trips_verifies_sha256_and_deletes_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let store = PhotoStore::local_dir(dir.path().to_path_buf()).unwrap();
        let key = PhotoStore::new_object_key(ObjectKind::Photo);
        let data = b"synthetic-jpeg-bytes";
        let digest = Sha256::digest(data);

        assert!(store.get(&key, &digest).await.unwrap().is_none());
        store.put(&key, data).await.unwrap();
        assert_eq!(
            store.get(&key, &digest).await.unwrap().as_deref(),
            Some(data.as_slice())
        );
        assert!(matches!(
            store.get(&key, &[0_u8; 32]).await,
            Err(PhotoStoreError::IntegrityMismatch)
        ));
        store.delete(&key).await.unwrap();
        store.delete(&key).await.unwrap();
        assert!(store.get(&key, &digest).await.unwrap().is_none());
    }

    #[cfg(feature = "local-dev")]
    #[tokio::test]
    async fn local_dir_keeps_audio_apart_and_bounds_it_by_the_clip_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = PhotoStore::local_dir(dir.path().to_path_buf()).unwrap();
        let key = PhotoStore::new_object_key(ObjectKind::Audio);
        let data = b"synthetic-m4a-bytes";
        store.put(&key, data).await.unwrap();
        assert_eq!(std::fs::read_dir(dir.path().join("audio")).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(dir.path().join("photos")).unwrap().count(), 0);
        assert_eq!(
            store.get(&key, &Sha256::digest(data)).await.unwrap().as_deref(),
            Some(data.as_slice())
        );
        let oversized = vec![0; api_types::AUDIO_MAX_BYTES + 1];
        assert!(matches!(
            store
                .put(&PhotoStore::new_object_key(ObjectKind::Audio), &oversized)
                .await,
            Err(PhotoStoreError::TooLarge)
        ));
        store.delete(&key).await.unwrap();
        assert_eq!(std::fs::read_dir(dir.path().join("audio")).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn s3_backend_signs_and_round_trips() {
        let objects: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
        let app =
            Router::new()
                .route(
                    "/photos-bucket/photos/{name}",
                    put(
                        |State(store): State<MockObjects>,
                         Path(name): Path<String>,
                         headers: HeaderMap,
                         body: Bytes| async move {
                            let auth = headers.get("authorization").unwrap().to_str().unwrap();
                            assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=test-key/"));
                            assert!(headers.contains_key("x-amz-date"));
                            assert!(headers.contains_key("x-amz-content-sha256"));
                            store.lock().unwrap().insert(name, body.to_vec());
                            StatusCode::OK
                        },
                    )
                    .get(
                        |State(store): State<MockObjects>, Path(name): Path<String>, headers: HeaderMap| async move {
                            assert!(headers.contains_key("authorization"));
                            store
                                .lock()
                                .unwrap()
                                .get(&name)
                                .cloned()
                                .map_or_else(|| (StatusCode::NOT_FOUND, Vec::new()), |bytes| (StatusCode::OK, bytes))
                        },
                    )
                    .delete(
                        |State(store): State<MockObjects>, Path(name): Path<String>, headers: HeaderMap| async move {
                            assert!(headers.contains_key("authorization"));
                            if store.lock().unwrap().remove(&name).is_some() {
                                StatusCode::NO_CONTENT
                            } else {
                                StatusCode::NOT_FOUND
                            }
                        },
                    ),
                )
                .with_state(objects);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let store = PhotoStore::s3(S3PhotoStoreConfig {
            endpoint: format!("http://{addr}").parse().unwrap(),
            bucket: "photos-bucket".to_owned(),
            region: "eu-north-1".to_owned(),
            access_key_id: "test-key".to_owned(),
            secret_access_key: "test-secret".to_owned(),
        })
        .unwrap();
        let key = PhotoStore::new_object_key(ObjectKind::Photo);
        let data = b"s3-jpeg-bytes";
        let digest = Sha256::digest(data);
        store.put(&key, data).await.unwrap();
        assert_eq!(
            store.get(&key, &digest).await.unwrap().as_deref(),
            Some(data.as_slice())
        );
        store.delete(&key).await.unwrap();
        store.delete(&key).await.unwrap();
        assert!(store.get(&key, &digest).await.unwrap().is_none());
        server.abort();
    }

    /// Serve `app` on a loopback port and return its `http://` origin.
    async fn serve(app: Router) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}"), server)
    }

    fn s3_store(endpoint: &str) -> PhotoStore {
        PhotoStore::s3(S3PhotoStoreConfig {
            endpoint: endpoint.parse().unwrap(),
            bucket: "photos-bucket".to_owned(),
            region: "eu-north-1".to_owned(),
            access_key_id: "test-key".to_owned(),
            secret_access_key: "test-secret".to_owned(),
        })
        .unwrap()
    }

    #[cfg(feature = "local-dev")]
    async fn test_pool() -> PgPool {
        PgPoolOptions::new()
            .max_connections(4)
            .connect(&std::env::var("DATABASE_URL").unwrap())
            .await
            .unwrap()
    }
}

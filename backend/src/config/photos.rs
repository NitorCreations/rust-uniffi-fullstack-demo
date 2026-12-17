//! Object storage settings for entry photos read from PHOTOS_* variables.

#[cfg(feature = "local-dev")]
use std::env;
use std::ffi::OsString;
use std::fmt;
#[cfg(feature = "local-dev")]
use std::path::PathBuf;

use reqwest::Url;

use super::{ConfigError, ServiceEnvironment, invalid, provider_url, read_var};

/// S3-compatible object storage settings. Debug output omits the secret access key.
#[derive(Clone)]
pub struct S3PhotoStoreConfig {
    /// Endpoint origin (HTTPS required outside development), such as `https://object.example.com`.
    pub endpoint: Url,
    /// Private bucket name.
    pub bucket: String,
    /// Signing region, such as `europe-1` or `eu-north-1`.
    pub region: String,
    /// Access key ID for AWS `SigV4` requests.
    pub access_key_id: String,
    /// Secret access key loaded from a protected file.
    pub(crate) secret_access_key: String,
}

/// Selected storage backend for entry JPEG attachments.
#[derive(Debug, Clone)]
pub enum PhotoStoreConfig {
    /// S3-compatible private bucket signed with AWS `SigV4`.
    S3(S3PhotoStoreConfig),
    /// Local filesystem directory for development and Compose only.
    /// Forbidden in production.
    #[cfg(feature = "local-dev")]
    LocalDir(PathBuf),
}

impl fmt::Debug for S3PhotoStoreConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("S3PhotoStoreConfig")
            .field("endpoint", &self.endpoint)
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .field("access_key_id", &self.access_key_id)
            .finish_non_exhaustive()
    }
}

pub(super) fn read_photo_store(
    lookup: &impl Fn(&str) -> Option<OsString>,
    environment: ServiceEnvironment,
) -> Result<PhotoStoreConfig, ConfigError> {
    let read = |name| read_var(lookup, name);
    let local_dir = read("PHOTOS_LOCAL_DIR")?.filter(|v| !v.trim().is_empty());
    let s3_endpoint = read("PHOTOS_S3_ENDPOINT")?.filter(|v| !v.trim().is_empty());
    let s3_bucket = read("PHOTOS_S3_BUCKET")?.filter(|v| !v.trim().is_empty());
    let s3_region = read("PHOTOS_S3_REGION")?.filter(|v| !v.trim().is_empty());
    let s3_access_key = read("PHOTOS_S3_ACCESS_KEY_ID")?.filter(|v| !v.trim().is_empty());
    let s3_secret_file = read("PHOTOS_S3_SECRET_ACCESS_KEY_FILE")?.filter(|v| !v.trim().is_empty());
    let has_s3 = s3_endpoint.is_some()
        || s3_bucket.is_some()
        || s3_region.is_some()
        || s3_access_key.is_some()
        || s3_secret_file.is_some();

    if has_s3 && local_dir.is_some() {
        return Err(invalid(
            "PHOTOS_LOCAL_DIR",
            "[redacted]".into(),
            "at most one photo storage backend (S3 or local directory)",
        ));
    }

    if has_s3 {
        let endpoint = provider_url(
            "PHOTOS_S3_ENDPOINT",
            s3_endpoint
                .as_deref()
                .ok_or(ConfigError::Missing("PHOTOS_S3_ENDPOINT"))?
                .trim(),
            environment,
        )?;
        let bucket = s3_bucket
            .ok_or(ConfigError::Missing("PHOTOS_S3_BUCKET"))?
            .trim()
            .to_owned();
        if !valid_bucket_name(&bucket) {
            return Err(invalid(
                "PHOTOS_S3_BUCKET",
                bucket,
                "a lowercase bucket name (3-63 chars of a-z, 0-9, '.', '_', '-')",
            ));
        }
        let region = s3_region
            .ok_or(ConfigError::Missing("PHOTOS_S3_REGION"))?
            .trim()
            .to_owned();
        let access_key_id = s3_access_key
            .ok_or(ConfigError::Missing("PHOTOS_S3_ACCESS_KEY_ID"))?
            .trim()
            .to_owned();
        let secret_path = s3_secret_file.ok_or(ConfigError::Missing("PHOTOS_S3_SECRET_ACCESS_KEY_FILE"))?;
        let unusable_secret_file = || {
            invalid(
                "PHOTOS_S3_SECRET_ACCESS_KEY_FILE",
                "[redacted]".into(),
                "the path of a readable file holding the secret access key",
            )
        };
        let secret_access_key = std::fs::read_to_string(&secret_path).map_err(|_| unusable_secret_file())?;
        let secret_access_key = secret_access_key.trim().to_owned();
        if secret_access_key.is_empty() {
            return Err(unusable_secret_file());
        }
        return Ok(PhotoStoreConfig::S3(S3PhotoStoreConfig {
            endpoint,
            bucket,
            region,
            access_key_id,
            secret_access_key,
        }));
    }

    read_local_photo_store(local_dir.as_deref(), environment)
}

#[cfg(feature = "local-dev")]
fn read_local_photo_store(
    local_dir: Option<&str>,
    environment: ServiceEnvironment,
) -> Result<PhotoStoreConfig, ConfigError> {
    if let Some(dir) = local_dir {
        if environment == ServiceEnvironment::Production {
            return Err(invalid(
                "PHOTOS_LOCAL_DIR",
                "set".into(),
                "S3-compatible object storage (PHOTOS_S3_*) in production",
            ));
        }
        return Ok(PhotoStoreConfig::LocalDir(PathBuf::from(dir)));
    }
    if environment == ServiceEnvironment::Production {
        return Err(ConfigError::Missing("PHOTOS_S3_ENDPOINT"));
    }
    Ok(PhotoStoreConfig::LocalDir(env::temp_dir().join("fieldlog-dev-photos")))
}

#[cfg(not(feature = "local-dev"))]
fn read_local_photo_store(
    local_dir: Option<&str>,
    _environment: ServiceEnvironment,
) -> Result<PhotoStoreConfig, ConfigError> {
    if local_dir.is_some() {
        return Err(invalid(
            "PHOTOS_LOCAL_DIR",
            "set".into(),
            "S3-compatible object storage (PHOTOS_S3_*) in production",
        ));
    }
    Err(ConfigError::Missing("PHOTOS_S3_ENDPOINT"))
}

fn valid_bucket_name(bucket: &str) -> bool {
    (3..=63).contains(&bucket.len())
        && bucket
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
        && !bucket.starts_with('.')
        && !bucket.ends_with('.')
        && !bucket.contains("..")
}

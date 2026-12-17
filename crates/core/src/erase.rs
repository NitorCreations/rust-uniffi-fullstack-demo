//! Confirmed native account deletion and crash-safe device cleanup.

use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::Path;

use api_types::{DELETION_REAUTH_HEADER, DeletionReceipt, DeletionStatus};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{AuthError, AuthSession, AuthenticatedTransport, DevelopmentTls, FieldlogClient, OfflineStore, offline};

const MARKER: &str = "account-erasure-v1.json";
// Sessions with different issuer/client pairs can share the same app-private offline root.
static OPERATIONS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub struct FreshProof {
    pub(super) access: String,
    pub(super) id: String,
}

#[derive(Serialize, Deserialize)]
struct Obligation {
    backend: String,
    session_key: String,
    scope: String,
    receipt: Uuid,
    confirmed: Option<DeletionStatus>,
}

/// Result of deletion or a subsequent receipt check. Only `Complete` confirms all three cleanup steps.
#[derive(Debug, Copy, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum EraseState {
    /// No outstanding device obligation.
    None,
    /// Live data, provider identity and this device's scoped data were removed.
    Complete,
    /// Live data removal is confirmed, but the provider has not confirmed cleanup.
    ProviderPending,
    /// No proof of live deletion is available. Do not restore the account or replay its queue.
    Unconfirmed,
    /// The device could not clean up or verify credential storage.
    CredentialFailure,
    /// The device could not clean up or verify private files.
    FileFailure,
}

/// Preflight or recovery errors that never contain tokens, receipts, paths or account identifiers.
#[derive(Debug, Copy, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum EraseError {
    /// The user cancelled browser reauthentication.
    #[error("reauthentication cancelled")]
    Cancelled,
    /// The verified identity differs from the account selected for deletion.
    #[error("account does not match")]
    IdentityMismatch,
    /// Fresh, verified browser authorization was not obtained.
    #[error("fresh authentication required")]
    Reauthentication,
    /// Secure credential storage is unavailable.
    #[error("credential storage unavailable")]
    Credentials,
    /// The device obligation could not be created or read safely.
    #[error("device erasure storage unavailable")]
    Storage,
    /// Recovery was attempted with a different backend or issuer configuration.
    #[error("erasure configuration does not match")]
    Configuration,
}

impl Obligation {
    fn load(root: &Path) -> Result<Option<Self>, EraseError> {
        match File::open(root.join(MARKER)) {
            Ok(file) => serde_json::from_reader(BufReader::new(file))
                .map(Some)
                .map_err(|_| EraseError::Storage),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(EraseError::Storage),
        }
    }

    fn save(&self, root: &Path) -> Result<(), EraseError> {
        offline::write_json(&root.join(MARKER), self).map_err(|_| EraseError::Storage)
    }

    async fn finish(&self, root: &Path, session: &AuthSession) -> EraseState {
        let credentials = session.purge_credentials(&self.scope).await;
        let files = OfflineStore::purge_account(root, &self.backend, &self.scope);
        if credentials.is_err() {
            return EraseState::CredentialFailure;
        }
        if files.is_err() {
            return EraseState::FileFailure;
        }
        match self.confirmed {
            None => EraseState::Unconfirmed,
            Some(DeletionStatus { provider_pending: true }) => EraseState::ProviderPending,
            Some(_) => {
                if session.unfence_erasure().is_err() {
                    return EraseState::CredentialFailure;
                }
                if fs::remove_file(root.join(MARKER)).is_err() || sync_directory(root).is_err() {
                    return EraseState::FileFailure;
                }
                EraseState::Complete
            }
        }
    }
}

impl From<AuthError> for EraseError {
    fn from(value: AuthError) -> Self {
        match value {
            AuthError::Cancelled => Self::Cancelled,
            AuthError::Platform => Self::Credentials,
            AuthError::NotSignedIn => Self::IdentityMismatch,
            AuthError::InvalidCallback | AuthError::Provider | AuthError::InvalidProvider => Self::Reauthentication,
        }
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl FieldlogClient {
    /// After explicit confirmation, reauthenticate the same user and request erasure once.
    /// `directory` must be the application's private offline-store root.
    /// A durable receipt and account fence precede the network request, including when the call is cancelled.
    ///
    /// # Errors
    /// Returns an error when the account, browser proof or durable preflight is unavailable.
    pub async fn erase_account(&self, directory: &str) -> Result<EraseState, EraseError> {
        let bound = self.auth.as_ref().ok_or(EraseError::IdentityMismatch)?;
        let session = &bound.session;
        let root = Path::new(directory);
        let _operation = OPERATIONS.lock().await;
        let lock = session.session_lock().await;
        if Obligation::load(root)?.is_some() {
            return Err(EraseError::Storage);
        }
        let endpoint = self.url("account").map_err(|_| EraseError::Configuration)?;
        let proof = session.fresh_proof(&bound.account_scope, &lock).await?;
        let mut obligation = Obligation {
            backend: self.base_url.to_string(),
            session_key: session.session_key().to_owned(),
            scope: bound.account_scope.clone(),
            receipt: Uuid::new_v4(),
            confirmed: None,
        };
        obligation.save(root)?;
        if session.fence_erasure(&bound.account_scope).is_err() {
            return Ok(EraseState::CredentialFailure);
        }
        obligation.confirmed = send_erasure(&self.http, endpoint, proof, obligation.receipt).await;
        if obligation.confirmed.is_some() && obligation.save(root).is_err() {
            return Ok(EraseState::FileFailure);
        }
        let state = obligation.finish(root, session).await;
        // No other request may refresh or replace the session before the device cleanup ends.
        drop(lock);
        Ok(state)
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl AuthSession {
    /// Retry local cleanup and query the original backend without credentials. Never resends deletion.
    /// Check this before opening an account store or replaying pending changes.
    ///
    /// # Errors
    /// Returns an error if the journal cannot be inspected or the configured endpoints differ.
    pub async fn resume_account_erasure(
        &self,
        directory: &str,
        base_url: &str,
        development: Option<DevelopmentTls>,
    ) -> Result<EraseState, EraseError> {
        self.resume_erasure(
            directory,
            base_url,
            development.as_ref(),
            AuthenticatedTransport::Https,
            false,
        )
        .await
    }

    /// Explicitly retry an unconfirmed deletion after the user reconfirms. Poll first.
    /// Only a missing receipt allows a new same-identity browser prompt and resend of the original receipt.
    /// Never installs the browser grant as a normal session.
    ///
    /// # Errors
    /// As for recovery, or if the user cancels or reauthenticates a different identity.
    pub async fn retry_account_erasure(
        &self,
        directory: &str,
        base_url: &str,
        development: Option<DevelopmentTls>,
    ) -> Result<EraseState, EraseError> {
        self.resume_erasure(
            directory,
            base_url,
            development.as_ref(),
            AuthenticatedTransport::Https,
            true,
        )
        .await
    }
}

impl AuthSession {
    pub(super) async fn resume_erasure(
        &self,
        directory: &str,
        base_url: &str,
        development: Option<&DevelopmentTls>,
        transport: AuthenticatedTransport,
        retry: bool,
    ) -> Result<EraseState, EraseError> {
        let root = Path::new(directory);
        let _operation = OPERATIONS.lock().await;
        let _lock = self.session_lock().await;
        let Some(mut obligation) = Obligation::load(root)? else {
            return Ok(EraseState::None);
        };
        let client =
            FieldlogClient::build(base_url, None, development, transport).map_err(|_| EraseError::Configuration)?;
        if !transport.allows(&client.base_url)
            || client.base_url.as_str() != obligation.backend
            || self.session_key() != obligation.session_key
        {
            return Err(EraseError::Configuration);
        }
        if obligation.confirmed.is_none_or(|status| status.provider_pending) {
            let endpoint = client
                .url("account/deletion-status")
                .map_err(|_| EraseError::Configuration)?;
            let response = client
                .http
                .post(endpoint)
                .json(&DeletionReceipt {
                    receipt: obligation.receipt,
                })
                .send()
                .await;
            let status = if retry
                && obligation.confirmed.is_none()
                && response
                    .as_ref()
                    .is_ok_and(|r| r.status() == reqwest::StatusCode::NOT_FOUND)
            {
                let proof = self.recovery_proof(&obligation.scope).await?;
                let endpoint = client.url("account").map_err(|_| EraseError::Configuration)?;
                send_erasure(&client.http, endpoint, proof, obligation.receipt).await
            } else {
                confirmed(response).await
            };
            if let Some(status) = status {
                obligation.confirmed = Some(status);
                if obligation.save(root).is_err() {
                    return Ok(EraseState::FileFailure);
                }
            }
        }
        Ok(obligation.finish(root, self).await)
    }
}

/// Probe for a durable purge obligation without opening credentials or loading a notebook.
///
/// # Errors
/// Returns an error for unreadable or corrupt state. Callers must block account restoration in that case.
#[uniffi::export]
pub fn account_erasure_pending(directory: &str) -> Result<bool, EraseError> {
    Ok(Obligation::load(Path::new(directory))?.is_some())
}

pub fn blocks_store(root: &Path, key: &str) -> Result<bool, EraseError> {
    Ok(Obligation::load(root)?.is_some_and(|pending| offline::account_key(&pending.backend, &pending.scope) == key))
}

async fn send_erasure(
    http: &reqwest::Client,
    endpoint: reqwest::Url,
    proof: FreshProof,
    receipt: Uuid,
) -> Option<DeletionStatus> {
    let response = http
        .delete(endpoint)
        .bearer_auth(proof.access)
        .header(DELETION_REAUTH_HEADER, proof.id)
        .json(&DeletionReceipt { receipt })
        .send()
        .await;
    confirmed(response).await
}

async fn confirmed(response: Result<reqwest::Response, reqwest::Error>) -> Option<DeletionStatus> {
    let response = response.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = crate::read_bounded_body(response, api_types::ENTRY_METADATA_MAX_BYTES)
        .await
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn sync_directory(root: &Path) -> Result<(), EraseError> {
    offline::sync_dir(root).map_err(|_| EraseError::Storage)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn an_unreadable_erasure_marker_is_a_storage_error() {
        let root = tempfile::tempdir().unwrap();
        assert!(Obligation::load(root.path()).unwrap().is_none());
        let marker = root.path().join(MARKER);
        std::fs::write(&marker, b"{}").unwrap();
        std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o000)).unwrap();
        let loaded = Obligation::load(root.path());
        std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(loaded, Err(EraseError::Storage)));
    }
}

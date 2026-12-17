//! Shared offline queue replay, exponential backoff, and conflict-review orchestration.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::{Duration, Instant};

use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::offline::{QueuedUpload, ReusedMedia};
use crate::upload::QueuedWriteError;
use crate::{
    EntryAudioEdit, EntryDraft, EntryPhotoEdit, ErrorReport, FieldlogClient, FieldlogError, LocalNotebook, LogEntry,
    OfflineError, OfflineStore, PendingMetadata, PendingSave, validate_draft,
};

const INITIAL_RETRY_DELAY_SECS: u64 = 15;
const MAX_RETRY_DELAY_SECS: u64 = 120;

static STORE_LOCKS: StdMutex<BTreeMap<PathBuf, Weak<AsyncMutex<()>>>> = StdMutex::new(BTreeMap::new());

/// Shared replay, backoff, and conflict-review coordinator scoped to one client and offline store.
#[derive(uniffi::Object)]
pub struct SyncEngine {
    target: SyncTarget,
    store: Arc<OfflineStore>,
    drain_lock: Arc<AsyncMutex<()>>,
    state: StdMutex<EngineState>,
}

/// Typed summary of one queue replay pass.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SyncOutcome {
    /// Whether this call executed replay or deferred due to single-flight admission or backoff.
    pub status: SyncRunStatus,
    /// Confirmed entries returned by the backend during this drain, in confirmation order.
    pub synced_entries: Vec<LogEntry>,
    /// IDs of existing entries whose attached photo changed during this drain.
    pub photo_changed_entry_ids: Vec<String>,
    /// IDs of notes that queued deletes removed during this drain, including notes that were already gone.
    #[uniffi(default)]
    pub deleted_entry_ids: Vec<String>,
    /// True if persisting the confirmed entry snapshot failed after a write succeeded.
    pub cache_failed: bool,
    /// Remaining queued saves after this drain, or `None` if queue metadata could not be read.
    pub pending: Option<Vec<PendingMetadata>>,
    /// Queued saves currently awaiting explicit conflict review.
    pub conflicts: Vec<PendingMetadata>,
    /// True when the caller should refresh the entry list, such as after new conflicts are detected.
    pub needs_refresh: bool,
    /// Failure that stopped or concluded replay, if any.
    pub failure: Option<SyncFailureKind>,
    /// Support details of `failure` when a request caused it.
    #[uniffi(default)]
    pub failure_report: Option<ErrorReport>,
    /// Recommended delay in seconds before the next automatic retry, if applicable.
    pub next_retry_delay_secs: Option<u64>,
}

/// Current queue and conflict snapshot returned outside a drain.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SyncSnapshot {
    /// Remaining queued saves in submission order.
    pub pending: Vec<PendingMetadata>,
    /// Queued saves currently awaiting explicit conflict review.
    pub conflicts: Vec<PendingMetadata>,
    /// Delay in seconds before the next automatic retry, if backoff is active.
    pub next_retry_delay_secs: Option<u64>,
}

/// Result of resolving one conflicted queue item.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ConflictResolutionOutcome {
    /// Remaining queued saves after the atomic replacement or removal.
    pub pending: Vec<PendingMetadata>,
    /// Remaining conflicted saves after resolution.
    pub conflicts: Vec<PendingMetadata>,
    /// New request ID allocated for `Revise` or `SaveAsCopy`, or `None` for `KeepServer`.
    pub replacement_request_id: Option<String>,
}

/// What a drain did, before the queue snapshot is read for its [`SyncOutcome`].
#[derive(Default)]
struct DrainResults {
    synced_entries: Vec<LogEntry>,
    photo_changed_entry_ids: Vec<String>,
    deleted_entry_ids: Vec<String>,
    cache_failed: bool,
    needs_refresh: bool,
    failure: Option<SyncFailureKind>,
    failure_report: Option<ErrorReport>,
    next_retry_delay_secs: Option<u64>,
}

#[derive(Default)]
struct EngineState {
    conflicts: BTreeMap<String, PendingMetadata>,
    confirmed_request_id: Option<String>,
    retry_delay_secs: u64,
    retry_after: Option<Instant>,
    last_error: Option<SyncFailureKind>,
    last_report: Option<ErrorReport>,
}

/// Disposition of a single `drain` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SyncRunStatus {
    /// This call held the store's single-flight lock and ran replay.
    Completed,
    /// Another drain was already running for this offline store.
    AlreadyRunning,
    /// Replay was skipped because backoff has not elapsed or a non-retryable failure is pending.
    SkippedBackoff,
}

/// Why a replay pass was requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SyncTrigger {
    /// Scheduled or post-enqueue background retry respecting active backoff.
    Automatic,
    /// App entered foreground or regained connectivity.
    /// Bypasses active backoff for retryable failures.
    Foreground,
    /// Explicit user retry.
    /// Bypasses backoff and clears prior non-retryable failure gating.
    Manual,
    /// OS background worker retry (such as Android `WorkManager`).
    /// Respects non-retryable failure gating.
    Background,
}

/// Classification of failures surfaced from queue replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SyncFailureKind {
    /// Transient transport or retryable server error eligible for exponential backoff.
    Network,
    /// Credentials were rejected and the app must lock or reauthenticate the session.
    Unauthenticated,
    /// Server or client validation rejected the payload as invalid or too large.
    Rejected,
    /// Server reported HTTP 409 because a request ID was reused for a different mutation.
    RequestIdMismatch,
    /// Server reported HTTP 404 for a target that cannot be reviewed as a conflict.
    EntryMissing,
    /// Queue metadata or a queued attachment could not be read from private storage.
    /// Retried after backoff, because storage is often only briefly unreadable, such as on a locked device.
    QueueStorage,
    /// Server confirmed the write, but removing the item from the local queue failed.
    ConfirmedCleanup,
    /// Server accepted the write but answered with an entry that does not match it.
    UnexpectedResponse,
    /// Unclassified non-retryable server error.
    Failed,
}

/// What an operating system background task tells its scheduler after [`SyncEngine::background_pass`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum BackgroundSyncResult {
    /// Nothing is left that another background attempt could send now.
    Done,
    /// A transient failure stopped replay, so the task should run again after `delay_secs`.
    RetryLater {
        /// Seconds to wait before the next background attempt.
        delay_secs: u64,
    },
}

/// User decision for resolving one conflicted queued edit.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ConflictResolution {
    /// Discard the local queued edit and keep the current server version.
    KeepServer,
    /// Re-queue an updated edit targeting the reviewed server revision with a fresh request ID.
    Revise {
        /// Revised note title.
        title: String,
        /// Revised note body, or `None` when empty.
        note: Option<String>,
        /// True to adopt the server's saved coordinates instead of the queued draft's location.
        use_server_location: bool,
        /// True to keep the server's saved photos instead of applying the queued photo change.
        keep_server_photo: bool,
        /// True to keep the server's audio clip instead of applying the queued audio change.
        keep_server_audio: bool,
    },
    /// Re-queue the local changes as a brand-new note with a fresh request ID.
    SaveAsCopy,
}

/// Errors returned by conflict resolution or queue discard operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum SyncError {
    /// A replay pass is currently in flight for this store.
    #[error("sync is currently running")]
    Busy,
    /// The request ID is not eligible for this action.
    #[error("the requested queue item is not eligible")]
    NotEligible,
    /// The reviewed server revision no longer matches the current server snapshot.
    #[error("the server entry changed during conflict review")]
    StaleReview,
    /// The revised draft failed validation.
    #[error("the revised draft is invalid")]
    InvalidDraft,
    /// Private offline storage could not complete the update.
    #[error("offline storage failed")]
    Storage,
}

enum SyncTarget {
    Remote(Arc<FieldlogClient>),
    Local(Arc<LocalNotebook>),
}

#[uniffi::export(async_runtime = "tokio")]
impl SyncEngine {
    /// Create a sync engine pairing a remote HTTP client with its scoped offline store.
    #[uniffi::constructor]
    #[must_use]
    pub fn new(client: Arc<FieldlogClient>, store: Arc<OfflineStore>) -> Arc<Self> {
        Self::with_target(SyncTarget::Remote(client), store)
    }

    /// Create a sync engine pairing the device-only notebook with its local offline store.
    #[uniffi::constructor]
    #[must_use]
    pub fn new_local(notebook: Arc<LocalNotebook>, store: Arc<OfflineStore>) -> Arc<Self> {
        Self::with_target(SyncTarget::Local(notebook), store)
    }

    /// Run one replay pass for an operating system background task,
    /// such as an iOS `BGAppRefreshTask` or an Android `WorkManager` job, and say whether to schedule another.
    ///
    /// An empty queue returns [`BackgroundSyncResult::Done`] without a request.
    /// Otherwise the pass drains with [`SyncTrigger::Background`],
    /// and a transient network or storage failure asks for a retry after the engine's backoff.
    /// A pass that finds another drain running leaves the work to it.
    pub async fn background_pass(&self) -> BackgroundSyncResult {
        let store = Arc::clone(&self.store);
        let queue_empty = tokio::task::spawn_blocking(move || store.pending_metadata())
            .await
            .ok()
            .and_then(Result::ok)
            .is_some_and(|pending| pending.is_empty());
        if queue_empty {
            return BackgroundSyncResult::Done;
        }
        background_result(&self.drain(SyncTrigger::Background).await)
    }

    /// Drain queued saves in FIFO order with single-flight admission, file-backed photo streaming,
    /// conflict isolation, and exponential backoff.
    pub async fn drain(&self, trigger: SyncTrigger) -> SyncOutcome {
        let Ok(_guard) = self.drain_lock.clone().try_lock_owned() else {
            let results = DrainResults {
                next_retry_delay_secs: self.remaining_backoff_secs(),
                ..DrainResults::default()
            };
            return self.outcome(SyncRunStatus::AlreadyRunning, results).await;
        };

        if let Some(skipped) = self.check_admission(trigger).await {
            return skipped;
        }
        self.adopt_persisted_conflicts().await;

        let store = Arc::clone(&self.store);
        let Ok(Ok(pending_list)) = tokio::task::spawn_blocking(move || store.pending_metadata()).await else {
            let failure = Some(SyncFailureKind::QueueStorage);
            let results = DrainResults {
                failure,
                next_retry_delay_secs: self.finish_drain(failure, None),
                ..DrainResults::default()
            };
            return self.outcome(SyncRunStatus::Completed, results).await;
        };

        let mut results = DrainResults::default();
        let mut storage_failed = !self.persist_conflicts().await;

        for row in pending_list {
            if self.is_conflicted(&row.request_id) {
                continue;
            }

            let store_for_read = Arc::clone(&self.store);
            let request_id_for_read = row.request_id.clone();
            let upload =
                match tokio::task::spawn_blocking(move || store_for_read.pending_upload(&request_id_for_read)).await {
                    Ok(Ok(Some(upload))) => upload,
                    Ok(Ok(None)) => continue,
                    Ok(Err(_)) | Err(_) => {
                        storage_failed = true;
                        continue;
                    }
                };

            let already_confirmed = self.is_confirmed(&row.request_id);
            if !already_confirmed {
                let sent = if upload.delete {
                    self.target
                        .send_queued_delete(&upload)
                        .await
                        .map(|()| None)
                        .map_err(QueuedWriteError::from)
                } else {
                    self.target.send_queued_upload(&upload).await.map(Some)
                };
                match sent {
                    Ok(saved) => {
                        self.mark_confirmed(&row.request_id);
                        self.record_sent(&upload, saved, &mut results).await;
                    }
                    // The attachment may be readable later, such as once the device is unlocked.
                    // Stopping here keeps the queue in order for the retry.
                    Err(QueuedWriteError::Storage) => {
                        results.failure = Some(SyncFailureKind::QueueStorage);
                        break;
                    }
                    Err(QueuedWriteError::Request(error))
                        if needs_conflict_review(&error, upload.entry_id.is_some()) =>
                    {
                        let store_for_conflict = Arc::clone(&self.store);
                        let request_id_for_conflict = row.request_id.clone();
                        let persisted = tokio::task::spawn_blocking(move || {
                            store_for_conflict.mark_conflict(&request_id_for_conflict)
                        })
                        .await;
                        // The conflict still holds the item back for this engine, and the next drain writes the marker.
                        // Until then, another engine or a restart only finds the conflict on its next 412.
                        if !matches!(persisted, Ok(Ok(()))) {
                            storage_failed = true;
                        }
                        self.record_conflict(row);
                        results.needs_refresh = true;
                        continue;
                    }
                    Err(QueuedWriteError::Request(error)) => {
                        results.failure = Some(classify_sync_failure(&error, upload.entry_id.is_some()));
                        results.failure_report = Some(ErrorReport::from(&error));
                        break;
                    }
                }
            }

            let store_for_remove = Arc::clone(&self.store);
            let request_id_for_remove = row.request_id.clone();
            let removed =
                tokio::task::spawn_blocking(move || store_for_remove.remove_pending(&request_id_for_remove)).await;
            if matches!(removed, Ok(Ok(()))) {
                self.mark_removed(&row.request_id);
            } else {
                results.failure = Some(SyncFailureKind::ConfirmedCleanup);
                break;
            }
        }

        if results.failure.is_none() && storage_failed {
            results.failure = Some(SyncFailureKind::QueueStorage);
        }
        results.next_retry_delay_secs = self.finish_drain(results.failure, results.failure_report.clone());
        self.outcome(SyncRunStatus::Completed, results).await
    }

    /// Resolve one conflicted queue item atomically in private storage without copying JPEG bytes across FFI.
    ///
    /// # Errors
    /// Returns [`SyncError`] if a drain is running, the item is not conflicted, the server revision is stale,
    /// the revised draft fails validation, or storage fails.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "UniFFI lowers owned records and enums across the FFI boundary"
    )]
    pub fn resolve_conflict(
        &self,
        request_id: String,
        resolution: ConflictResolution,
        server_entry: Option<LogEntry>,
        reviewed_revision: Option<u64>,
    ) -> Result<ConflictResolutionOutcome, SyncError> {
        let _guard = self.drain_lock.try_lock().map_err(|_| SyncError::Busy)?;
        self.reload_persisted_conflicts();
        if !self.is_conflicted(&request_id) {
            return Err(SyncError::NotEligible);
        }
        if reviewed_revision != server_entry.as_ref().map(|entry| entry.revision) {
            return Err(SyncError::StaleReview);
        }
        let queued = self
            .store
            .pending_upload(&request_id)
            .map_err(|_| SyncError::Storage)?
            .ok_or(SyncError::NotEligible)?;

        // A delete conflict can only be resolved by keeping the server's note.
        if queued.delete && !matches!(resolution, ConflictResolution::KeepServer) {
            return Err(SyncError::NotEligible);
        }
        let replacement_request_id = match resolution {
            ConflictResolution::KeepServer => {
                self.store.remove_pending(&request_id).map_err(|_| SyncError::Storage)?;
                None
            }
            ConflictResolution::Revise {
                title,
                note,
                use_server_location,
                keep_server_photo,
                keep_server_audio,
            } => {
                let server = server_entry.ok_or(SyncError::StaleReview)?;
                let entry_id = queued.entry_id.ok_or(SyncError::NotEligible)?;
                if server.id != entry_id.to_string() {
                    return Err(SyncError::StaleReview);
                }
                let draft = EntryDraft {
                    title,
                    note: note.filter(|text| !text.is_empty()),
                    observed_at: queued.draft.observed_at,
                    tags: queued.draft.tags.clone(),
                    location: if use_server_location {
                        server.location
                    } else {
                        queued.draft.location
                    },
                };
                if !validate_draft(draft.clone()).is_empty() {
                    return Err(SyncError::InvalidDraft);
                }
                let (photo, reuse_new_photos) = revised_photo_edit(&queued, &server, keep_server_photo);
                let audio = revised_audio_edit(&queued, keep_server_audio);
                let new_id = Uuid::now_v7().to_string();
                let replacement = PendingSave {
                    request_id: new_id.clone(),
                    entry_id: Some(entry_id.to_string()),
                    draft,
                    photo,
                    audio,
                    base_revision: Some(server.revision),
                    is_delete: false,
                };
                let reuse = ReusedMedia {
                    photos: reuse_new_photos,
                    audio: !keep_server_audio,
                };
                self.store
                    .replace_pending_preserving_media(&request_id, replacement, reuse)
                    .map_err(|error| map_offline_error(&error))?;
                Some(new_id)
            }
            ConflictResolution::SaveAsCopy => {
                let reuse = ReusedMedia {
                    photos: !queued.photo_files.is_empty(),
                    audio: true,
                };
                let new_id = Uuid::now_v7().to_string();
                let replacement = PendingSave {
                    request_id: new_id.clone(),
                    entry_id: None,
                    draft: queued.draft,
                    photo: EntryPhotoEdit::Keep,
                    audio: EntryAudioEdit::Keep,
                    base_revision: None,
                    is_delete: false,
                };
                self.store
                    .replace_pending_preserving_media(&request_id, replacement, reuse)
                    .map_err(|error| map_offline_error(&error))?;
                Some(new_id)
            }
        };

        self.mark_removed(&request_id);
        let pending = self.store.pending_metadata().map_err(|_| SyncError::Storage)?;
        let conflicts = self.current_conflicts(&pending);
        Ok(ConflictResolutionOutcome {
            pending,
            conflicts,
            replacement_request_id,
        })
    }

    /// Discard the first non-conflicted item in the queue.
    ///
    /// # Errors
    /// Returns [`SyncError`] if a drain is running, `request_id` is not the first non-conflicted item,
    /// or storage fails.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "UniFFI lowers owned strings across the FFI boundary"
    )]
    pub fn discard_first_pending(&self, request_id: String) -> Result<SyncSnapshot, SyncError> {
        let _guard = self.drain_lock.try_lock().map_err(|_| SyncError::Busy)?;
        self.reload_persisted_conflicts();
        let pending = self.store.pending_metadata().map_err(|_| SyncError::Storage)?;
        let first_non_conflict = pending
            .iter()
            .find(|row| !self.is_conflicted(&row.request_id))
            .map(|row| row.request_id.as_str());
        if first_non_conflict != Some(request_id.as_str()) {
            return Err(SyncError::NotEligible);
        }
        self.store.remove_pending(&request_id).map_err(|_| SyncError::Storage)?;
        self.mark_removed(&request_id);
        let updated = self.store.pending_metadata().map_err(|_| SyncError::Storage)?;
        let conflicts = self.current_conflicts(&updated);
        Ok(SyncSnapshot {
            pending: updated,
            conflicts,
            next_retry_delay_secs: None,
        })
    }

    /// Read the current pending queue and conflict metadata without starting replay.
    ///
    /// # Errors
    /// Returns [`SyncError::Storage`] if the offline store cannot be read.
    pub fn snapshot(&self) -> Result<SyncSnapshot, SyncError> {
        self.reload_persisted_conflicts();
        let pending = self.store.pending_metadata().map_err(|_| SyncError::Storage)?;
        let conflicts = self.current_conflicts(&pending);
        let next_retry_delay_secs = self.remaining_backoff_secs();
        Ok(SyncSnapshot {
            pending,
            conflicts,
            next_retry_delay_secs,
        })
    }

    /// Reset backoff timers and prior transient error state so the next automatic trigger can run immediately.
    pub fn reset_backoff(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.retry_delay_secs = INITIAL_RETRY_DELAY_SECS;
            state.retry_after = None;
            state.last_error = None;
            state.last_report = None;
        }
    }
}

impl SyncEngine {
    fn with_target(target: SyncTarget, store: Arc<OfflineStore>) -> Arc<Self> {
        let drain_lock = lock_for_store(store.store_directory());
        let conflicts = load_persisted_conflicts(&store);
        Arc::new(Self {
            target,
            store,
            drain_lock,
            state: StdMutex::new(EngineState {
                conflicts,
                confirmed_request_id: None,
                retry_delay_secs: INITIAL_RETRY_DELAY_SECS,
                retry_after: None,
                last_error: None,
                last_report: None,
            }),
        })
    }

    async fn check_admission(&self, trigger: SyncTrigger) -> Option<SyncOutcome> {
        let now = Instant::now();
        let (last_error, last_report, retry_after) = match self.state.lock() {
            Ok(mut state) => {
                if trigger == SyncTrigger::Manual {
                    state.retry_after = None;
                    state.last_error = None;
                    state.last_report = None;
                    return None;
                }
                (state.last_error, state.last_report.clone(), state.retry_after)
            }
            Err(_) => return None,
        };

        if let Some(error) = last_error
            && !error.is_retryable()
        {
            let results = DrainResults {
                failure: Some(error),
                failure_report: last_report,
                ..DrainResults::default()
            };
            return Some(self.outcome(SyncRunStatus::SkippedBackoff, results).await);
        }

        if trigger == SyncTrigger::Automatic
            && let Some(deadline) = retry_after
            && now < deadline
        {
            let remaining = deadline.saturating_duration_since(now).as_secs().max(1);
            let results = DrainResults {
                failure: last_error,
                failure_report: last_report,
                next_retry_delay_secs: Some(remaining),
                ..DrainResults::default()
            };
            return Some(self.outcome(SyncRunStatus::SkippedBackoff, results).await);
        }

        None
    }

    fn finish_drain(&self, failure: Option<SyncFailureKind>, report: Option<ErrorReport>) -> Option<u64> {
        let Ok(mut state) = self.state.lock() else {
            return None;
        };
        state.last_error = failure;
        state.last_report = report;
        if failure.is_some_and(SyncFailureKind::is_retryable) {
            let delay = state.retry_delay_secs.max(INITIAL_RETRY_DELAY_SECS);
            state.retry_after = Instant::now().checked_add(Duration::from_secs(delay));
            state.retry_delay_secs = delay.saturating_mul(2).min(MAX_RETRY_DELAY_SECS);
            Some(delay)
        } else {
            state.retry_delay_secs = INITIAL_RETRY_DELAY_SECS;
            state.retry_after = None;
            None
        }
    }

    /// Adopt persisted conflicts off the async worker, as [`Self::reload_persisted_conflicts`] does.
    async fn adopt_persisted_conflicts(&self) {
        let store = Arc::clone(&self.store);
        let persisted = tokio::task::spawn_blocking(move || load_persisted_conflicts(&store))
            .await
            .unwrap_or_default();
        if let Ok(mut state) = self.state.lock() {
            state.conflicts.extend(persisted);
        }
    }

    /// Write the marker of every conflict this engine holds, returning whether all of them are stored.
    /// A marker an earlier drain could not write is stored here, so the conflict survives a restart.
    async fn persist_conflicts(&self) -> bool {
        let request_ids: Vec<String> = self
            .state
            .lock()
            .map_or_default(|state| state.conflicts.keys().cloned().collect());
        if request_ids.is_empty() {
            return true;
        }
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || request_ids.iter().all(|id| store.mark_conflict(id).is_ok()))
            .await
            .unwrap_or(false)
    }

    /// Adopt conflicts that another engine on the same store persisted, such as a background worker's.
    fn reload_persisted_conflicts(&self) {
        let persisted = load_persisted_conflicts(&self.store);
        if persisted.is_empty() {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            state.conflicts.extend(persisted);
        }
    }

    fn is_conflicted(&self, request_id: &str) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.conflicts.contains_key(request_id))
    }

    fn is_confirmed(&self, request_id: &str) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.confirmed_request_id.as_deref() == Some(request_id))
    }

    fn mark_confirmed(&self, request_id: &str) {
        if let Ok(mut state) = self.state.lock() {
            state.confirmed_request_id = Some(request_id.to_owned());
        }
    }

    fn record_conflict(&self, row: PendingMetadata) {
        if let Ok(mut state) = self.state.lock() {
            state.conflicts.insert(row.request_id.clone(), row);
        }
    }

    fn mark_removed(&self, request_id: &str) {
        if let Ok(mut state) = self.state.lock() {
            if state.confirmed_request_id.as_deref() == Some(request_id) {
                state.confirmed_request_id = None;
            }
            state.conflicts.remove(request_id);
            state.retry_delay_secs = INITIAL_RETRY_DELAY_SECS;
            state.retry_after = None;
            state.last_error = None;
            state.last_report = None;
        }
    }

    fn remaining_backoff_secs(&self) -> Option<u64> {
        let now = Instant::now();
        let deadline = {
            let state = self.state.lock().ok()?;
            state.retry_after?
        };
        if now < deadline {
            Some(deadline.saturating_duration_since(now).as_secs().max(1))
        } else {
            None
        }
    }

    fn current_conflicts(&self, pending: &[PendingMetadata]) -> Vec<PendingMetadata> {
        let Ok(mut state) = self.state.lock() else {
            return Vec::new();
        };
        // Prune conflicts whose queue item was already removed externally.
        state
            .conflicts
            .retain(|id, _| pending.iter().any(|row| row.request_id == *id));
        pending
            .iter()
            .filter(|row| state.conflicts.contains_key(&row.request_id))
            .cloned()
            .collect()
    }

    async fn read_queue_snapshot(&self) -> (Option<Vec<PendingMetadata>>, Vec<PendingMetadata>) {
        let store = Arc::clone(&self.store);
        let pending = tokio::task::spawn_blocking(move || store.pending_metadata())
            .await
            .ok()
            .and_then(Result::ok);
        let conflicts = self.conflicts_for(pending.as_deref());
        (pending, conflicts)
    }

    fn conflicts_for(&self, pending: Option<&[PendingMetadata]>) -> Vec<PendingMetadata> {
        pending.map_or_else(
            || {
                self.state
                    .lock()
                    .map_or_default(|state| state.conflicts.values().cloned().collect())
            },
            |items| self.current_conflicts(items),
        )
    }

    /// Records a confirmed queue item in the cache and the drain results.
    /// `saved` is the saved note, or `None` for a delete.
    async fn record_sent(&self, upload: &QueuedUpload, saved: Option<LogEntry>, results: &mut DrainResults) {
        let Some(entry) = saved else {
            if let Some(id) = upload.entry_id.map(|id| id.to_string()) {
                if self.remove_cached_entry(id.clone()).await.is_err() {
                    results.cache_failed = true;
                }
                results.deleted_entry_ids.push(id);
            }
            return;
        };
        if upload.entry_id.is_some() && (upload.keep_photo_ids.is_some() || !upload.photo_files.is_empty()) {
            results.photo_changed_entry_ids.push(entry.id.clone());
        }
        if self.merge_cached_entry(entry.clone()).await.is_err() {
            results.cache_failed = true;
        }
        results.synced_entries.push(entry);
    }

    async fn remove_cached_entry(&self, id: String) -> Result<(), OfflineError> {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || store.merge_cached_entries(Vec::new(), vec![id]))
            .await
            .map_err(|_| OfflineError::Storage)?
    }

    async fn merge_cached_entry(&self, entry: LogEntry) -> Result<(), OfflineError> {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || store.merge_cached_entries(vec![entry], Vec::new()))
            .await
            .map_err(|_| OfflineError::Storage)?
    }

    async fn outcome(&self, status: SyncRunStatus, results: DrainResults) -> SyncOutcome {
        let (pending, conflicts) = self.read_queue_snapshot().await;
        SyncOutcome {
            status,
            synced_entries: results.synced_entries,
            photo_changed_entry_ids: results.photo_changed_entry_ids,
            deleted_entry_ids: results.deleted_entry_ids,
            cache_failed: results.cache_failed,
            pending,
            conflicts,
            needs_refresh: results.needs_refresh,
            failure: results.failure,
            failure_report: results.failure_report,
            next_retry_delay_secs: results.next_retry_delay_secs,
        }
    }
}

impl SyncFailureKind {
    /// Whether automatic replay retries after backoff.
    /// Network failures and unreadable private storage are often transient.
    /// Every other failure waits for the user's manual retry.
    const fn is_retryable(self) -> bool {
        matches!(self, Self::Network | Self::QueueStorage)
    }
}

impl SyncTarget {
    async fn send_queued_delete(&self, upload: &QueuedUpload) -> Result<(), FieldlogError> {
        match self {
            Self::Remote(client) => client.send_queued_delete(upload).await,
            Self::Local(notebook) => {
                let notebook = Arc::clone(notebook);
                let upload = upload.clone();
                tokio::task::spawn_blocking(move || notebook.send_queued_delete(&upload))
                    .await
                    .map_err(|_| FieldlogError::Server {
                        status: 500,
                        detail: "Local notebook worker did not complete.".into(),
                        request_id: None,
                    })?
            }
        }
    }

    async fn send_queued_upload(&self, upload: &QueuedUpload) -> Result<LogEntry, QueuedWriteError> {
        match self {
            Self::Remote(client) => client.send_queued_upload(upload).await,
            Self::Local(notebook) => {
                let notebook = Arc::clone(notebook);
                let upload = upload.clone();
                let saved = tokio::task::spawn_blocking(move || notebook.send_queued_upload(&upload))
                    .await
                    .map_err(|_| FieldlogError::Server {
                        status: 500,
                        detail: "Local notebook worker did not complete.".into(),
                        request_id: None,
                    })??;
                Ok(saved)
            }
        }
    }
}

/// Map a background drain to what the operating system scheduler should do next.
fn background_result(outcome: &SyncOutcome) -> BackgroundSyncResult {
    let retry = || BackgroundSyncResult::RetryLater {
        delay_secs: outcome.next_retry_delay_secs.unwrap_or(INITIAL_RETRY_DELAY_SECS),
    };
    match (outcome.status, outcome.failure) {
        (SyncRunStatus::AlreadyRunning, _) => BackgroundSyncResult::Done,
        (_, Some(SyncFailureKind::Network | SyncFailureKind::QueueStorage)) => retry(),
        (SyncRunStatus::SkippedBackoff, _) if outcome.next_retry_delay_secs.is_some() => retry(),
        _ => BackgroundSyncResult::Done,
    }
}

fn load_persisted_conflicts(store: &OfflineStore) -> BTreeMap<String, PendingMetadata> {
    let Ok(conflict_ids) = store.conflict_ids() else {
        return BTreeMap::new();
    };
    if conflict_ids.is_empty() {
        return BTreeMap::new();
    }
    let Ok(pending) = store.pending_metadata() else {
        return BTreeMap::new();
    };
    pending
        .into_iter()
        .filter(|row| Uuid::parse_str(&row.request_id).is_ok_and(|id| conflict_ids.contains(&id)))
        .map(|row| (row.request_id.clone(), row))
        .collect()
}

fn lock_for_store(directory: &Path) -> Arc<AsyncMutex<()>> {
    let Ok(mut locks) = STORE_LOCKS.lock() else {
        return Arc::new(AsyncMutex::new(()));
    };
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(existing) = locks.get(directory).and_then(Weak::upgrade) {
        return existing;
    }
    let created = Arc::new(AsyncMutex::new(()));
    locks.insert(directory.to_path_buf(), Arc::downgrade(&created));
    created
}

const fn needs_conflict_review(error: &FieldlogError, is_edit: bool) -> bool {
    match error {
        FieldlogError::Conflict { .. } | FieldlogError::Server { status: 410, .. } => true,
        FieldlogError::Server { status: 404, .. } => is_edit,
        _ => false,
    }
}

const fn classify_sync_failure(error: &FieldlogError, is_edit: bool) -> SyncFailureKind {
    match error {
        FieldlogError::Unauthenticated => SyncFailureKind::Unauthenticated,
        FieldlogError::Network { .. } | FieldlogError::RetryableServer { .. } => SyncFailureKind::Network,
        FieldlogError::InvalidInput { .. } | FieldlogError::Server { status: 413 | 422, .. } => {
            SyncFailureKind::Rejected
        }
        FieldlogError::Server { status: 409, .. } => SyncFailureKind::RequestIdMismatch,
        FieldlogError::UnexpectedResponse { .. } => SyncFailureKind::UnexpectedResponse,
        FieldlogError::Server { status: 404, .. } if is_edit => SyncFailureKind::EntryMissing,
        _ => SyncFailureKind::Failed,
    }
}

const fn map_offline_error(error: &OfflineError) -> SyncError {
    match error {
        OfflineError::InvalidInput => SyncError::InvalidDraft,
        OfflineError::AlreadyPending | OfflineError::QueueFull => SyncError::NotEligible,
        OfflineError::Storage => SyncError::Storage,
    }
}

/// The photo edit of a revised conflicting save, and whether it reuses the save's new photo files.
///
/// Keeping the server's photos, or a save that did not touch photos, keeps every photo.
/// Otherwise the revision keeps the saved photos the queued edit kept that the server still has,
/// so it cannot name a removed one, and adds the queued new photos again.
fn revised_photo_edit(queued: &QueuedUpload, server: &LogEntry, keep_server_photo: bool) -> (EntryPhotoEdit, bool) {
    let unchanged = queued.keep_photo_ids.is_none() && queued.photo_files.is_empty();
    if keep_server_photo || unchanged {
        return (EntryPhotoEdit::Keep, false);
    }
    let keep_photo_ids = server
        .photos
        .iter()
        .map(|photo| photo.id.clone())
        .filter(|id| {
            queued
                .keep_photo_ids
                .as_ref()
                .is_none_or(|keep| keep.iter().any(|kept| kept.to_string() == *id))
        })
        .collect();
    let photo = EntryPhotoEdit::Change {
        keep_photo_ids,
        add: Vec::new(),
    };
    (photo, true)
}

/// The audio edit of a revised conflicting save.
///
/// Keeping the server's clip keeps it. A queued new clip is uploaded again from its sidecar,
/// so the edit itself keeps the clip, and a queued removal removes the server's clip.
const fn revised_audio_edit(queued: &QueuedUpload, keep_server_audio: bool) -> EntryAudioEdit {
    if !keep_server_audio && queued.audio_file.is_none() && queued.keep_audio.is_some() {
        EntryAudioEdit::Remove
    } else {
        EntryAudioEdit::Keep
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{post, put};
    use tempfile::TempDir;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    use super::*;
    use crate::{EntryAudioEdit, EntryDraft, EntryPhotoEdit, FieldlogClient, OfflineStore, PendingSave, new_entry_id};

    /// The note IDs and `If-Match` values a fake backend received deletes for.
    type SeenDeletes = Arc<std::sync::Mutex<Vec<(Uuid, String)>>>;

    /// The clips and `keep_audio` values a fake backend received.
    #[derive(Default)]
    struct ReceivedAudio {
        clips: Vec<Vec<u8>>,
        keep_audio: Vec<serde_json::Value>,
    }

    type SeenAudio = Arc<StdMutex<ReceivedAudio>>;

    /// Records an entry write's `keep_audio` and any clip, and answers with the written entry.
    async fn record_audio_write(
        seen: &SeenAudio,
        id: Uuid,
        revision: u64,
        mut multipart: axum::extract::Multipart,
    ) -> String {
        let mut title = String::new();
        let mut has_audio = false;
        while let Some(field) = multipart.next_field().await.unwrap() {
            match field.name() {
                Some("metadata") => {
                    let json: serde_json::Value = serde_json::from_slice(&field.bytes().await.unwrap()).unwrap();
                    title = json["title"].as_str().unwrap().to_owned();
                    seen.lock().unwrap().keep_audio.push(json["keep_audio"].clone());
                }
                Some("audio") => {
                    assert_eq!(field.content_type(), Some("audio/mp4"));
                    let clip = field.bytes().await.unwrap().to_vec();
                    seen.lock().unwrap().clips.push(clip);
                    has_audio = true;
                }
                _ => {}
            }
        }
        let mut entry: serde_json::Value = serde_json::from_str(&entry_response(id, revision, &title, false)).unwrap();
        if has_audio {
            entry["audio"] = serde_json::json!({"id": Uuid::now_v7(), "byte_size": 12, "duration_ms": 2_043});
        }
        entry.to_string()
    }

    /// Answers an entry write with a revision conflict after reading the whole request,
    /// so the client never sees the connection close while it still streams an attachment.
    async fn stale_revision(
        _body: axum::body::Bytes,
    ) -> (StatusCode, [(axum::http::HeaderName, &'static str); 1], String) {
        (
            StatusCode::PRECONDITION_FAILED,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            r#"{"error":"stale revision"}"#.to_owned(),
        )
    }

    fn sample_jpeg() -> Vec<u8> {
        vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0xFF, 0xD9]
    }

    fn draft(title: &str) -> EntryDraft {
        EntryDraft {
            title: title.to_owned(),
            note: Some("body".to_owned()),
            observed_at: None,
            location: None,
            tags: Vec::new(),
        }
    }

    fn entry_response(id: Uuid, revision: u64, title: &str, has_photo: bool) -> String {
        serde_json::json!({
            "id": id.to_string(),
            "revision": revision,
            "title": title,
            "note": "body",
            "observed_at": "2026-03-14T12:34:56Z",
            "created_at": "2026-03-14T12:34:56Z",
            "photos": if has_photo { serde_json::json!([{"id": "0190c0de-0000-7000-8000-000000000001", "byte_size": 12}]) } else { serde_json::json!([]) },
        })
        .to_string()
    }

    /// A saved note with the given photo IDs.
    fn log_entry(id: Uuid, revision: u64, title: &str, photo_ids: Vec<Uuid>) -> LogEntry {
        LogEntry {
            id: id.to_string(),
            revision,
            title: title.to_owned(),
            note: None,
            created_at: std::time::SystemTime::UNIX_EPOCH,
            location: None,
            photos: photo_ids
                .into_iter()
                .map(|photo| crate::EntryPhoto {
                    id: photo.to_string(),
                    byte_size: 1,
                })
                .collect(),
            observed_at: None,
            tags: Vec::new(),
            audio: None,
        }
    }

    async fn start_router(app: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn streams_queued_photo_and_drains_fifo() {
        let received_photos = Arc::new(StdMutex::new(Vec::<Vec<u8>>::new()));
        let photos_state = Arc::clone(&received_photos);

        let app = Router::new()
            .route(
                "/entries",
                post(
                    |State(photos): State<Arc<StdMutex<Vec<Vec<u8>>>>>,
                     mut multipart: axum::extract::Multipart| async move {
                        let mut id = Uuid::now_v7();
                        let mut title = String::new();
                        let mut has_photo = false;
                        while let Some(field) = multipart.next_field().await.unwrap() {
                            match field.name() {
                                Some("metadata") => {
                                    let bytes = field.bytes().await.unwrap();
                                    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                                    title = json["title"].as_str().unwrap().to_owned();
                                    if let Some(req) = json["request_id"].as_str() {
                                        id = Uuid::parse_str(req).unwrap();
                                    }
                                    // A queued create without a field time is observed when it was queued.
                                    assert!(json["observed_at"].is_string());
                                }
                                Some("photo") => {
                                    let bytes = field.bytes().await.unwrap().to_vec();
                                    has_photo = !bytes.is_empty();
                                    photos.lock().unwrap().push(bytes);
                                }
                                _ => {}
                            }
                        }
                        (
                            StatusCode::CREATED,
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            entry_response(id, 1, &title, has_photo),
                        )
                    },
                ),
            )
            .with_state(photos_state);

        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let client = FieldlogClient::new(&base_url).unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        let jpeg = sample_jpeg();
        store
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: None,
                draft: draft("First photo"),
                photo: EntryPhotoEdit::Change {
                    keep_photo_ids: Vec::new(),
                    add: vec![jpeg.clone()],
                },
                base_revision: None,
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();

        let engine = SyncEngine::new(client, Arc::clone(&store));
        let outcome = engine.drain(SyncTrigger::Manual).await;
        assert_eq!(outcome.status, SyncRunStatus::Completed);
        assert!(outcome.failure.is_none());
        assert_eq!(outcome.pending, Some(Vec::<PendingMetadata>::new()));
        assert_eq!(outcome.synced_entries.len(), 1);
        assert_eq!(outcome.synced_entries[0].photos.len(), 1);
        assert_eq!(received_photos.lock().unwrap().as_slice(), &[jpeg]);
        assert_eq!(store.cached_entries().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_unreadable_photo_sidecar_is_retried_instead_of_rejected() {
        use std::os::unix::fs::PermissionsExt as _;

        let created = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/entries",
                // Read the photo, because answering early can reset the connection during the upload.
                post(
                    |State(created): State<Arc<AtomicUsize>>, _: axum::body::Bytes| async move {
                        created.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::CREATED,
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            entry_response(Uuid::now_v7(), 1, "Locked photo", true),
                        )
                    },
                ),
            )
            .with_state(Arc::clone(&created));
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let client = FieldlogClient::new(&base_url).unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        let request_id = new_entry_id();
        store
            .enqueue(PendingSave {
                request_id: request_id.clone(),
                entry_id: None,
                draft: draft("Locked photo"),
                photo: EntryPhotoEdit::Change {
                    keep_photo_ids: Vec::new(),
                    add: vec![sample_jpeg()],
                },
                base_revision: None,
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        let sidecar = store
            .pending_upload(&request_id)
            .unwrap()
            .unwrap()
            .photo_files
            .remove(0);
        let engine = SyncEngine::new(client, Arc::clone(&store));

        std::fs::set_permissions(&sidecar, std::fs::Permissions::from_mode(0o000)).unwrap();
        let blocked = engine.drain(SyncTrigger::Background).await;
        std::fs::set_permissions(&sidecar, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(blocked.failure, Some(SyncFailureKind::QueueStorage));
        assert!(blocked.next_retry_delay_secs.is_some());
        assert_eq!(created.load(Ordering::SeqCst), 0);

        let recovered = engine.drain(SyncTrigger::Manual).await;
        assert_eq!(recovered.failure, None);
        assert_eq!(created.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_transient_journal_read_failure_does_not_stop_background_sync() {
        use std::os::unix::fs::PermissionsExt as _;

        let created = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/entries",
                post(|State(created): State<Arc<AtomicUsize>>| async move {
                    created.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::CREATED,
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        entry_response(Uuid::now_v7(), 1, "Queued", false),
                    )
                }),
            )
            .with_state(Arc::clone(&created));
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let client = FieldlogClient::new(&base_url).unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        store
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: None,
                draft: draft("Queued"),
                photo: EntryPhotoEdit::Keep,
                base_revision: None,
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        let engine = SyncEngine::new(client, Arc::clone(&store));

        let journal = store.store_directory().join("journal.json");
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o000)).unwrap();
        let blocked = engine.drain(SyncTrigger::Background).await;
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(blocked.failure, Some(SyncFailureKind::QueueStorage));
        assert_eq!(blocked.next_retry_delay_secs, Some(15));

        let recovered = engine.drain(SyncTrigger::Background).await;
        assert_eq!(recovered.status, SyncRunStatus::Completed);
        assert_eq!(recovered.failure, None);
        assert_eq!(created.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn an_unexpected_write_response_stops_automatic_replay() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/entries",
                post(|State(attempts): State<Arc<AtomicUsize>>| async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    // The draft has a location, but the saved entry comes back without one.
                    (
                        StatusCode::CREATED,
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        entry_response(Uuid::now_v7(), 1, "Located", false),
                    )
                }),
            )
            .with_state(Arc::clone(&attempts));
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let client = FieldlogClient::new(&base_url).unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        store
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: None,
                draft: EntryDraft {
                    location: Some(crate::EntryLocation {
                        latitude: 60.17,
                        longitude: 24.94,
                    }),
                    ..draft("Located")
                },
                photo: EntryPhotoEdit::Keep,
                base_revision: None,
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        let engine = SyncEngine::new(client, store);

        let outcome = engine.drain(SyncTrigger::Manual).await;
        assert_eq!(outcome.failure, Some(SyncFailureKind::UnexpectedResponse));
        assert_eq!(outcome.next_retry_delay_secs, None);
        let automatic = engine.drain(SyncTrigger::Background).await;
        assert_eq!(automatic.status, SyncRunStatus::SkippedBackoff);
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn misconfigured_authentication_is_not_retried() {
        for error in [crate::AuthError::InvalidProvider, crate::AuthError::Platform] {
            let error = FieldlogError::from(error);
            assert_eq!(classify_sync_failure(&error, false), SyncFailureKind::Failed);
        }
        let unreachable = FieldlogError::from(crate::AuthError::Provider);
        assert_eq!(classify_sync_failure(&unreachable, false), SyncFailureKind::Network);
    }

    #[tokio::test]
    async fn internal_server_errors_are_retried_with_backoff() {
        let app = Router::new().route(
            "/entries",
            post(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    [(axum::http::header::CONTENT_TYPE, "application/json")],
                    r#"{"error":"database error"}"#.to_owned(),
                )
            }),
        );
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let client = FieldlogClient::new(&base_url).unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        store
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: None,
                draft: draft("Server error"),
                photo: EntryPhotoEdit::Keep,
                base_revision: None,
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        let engine = SyncEngine::new(client, store);

        let outcome = engine.drain(SyncTrigger::Manual).await;
        assert_eq!(outcome.failure, Some(SyncFailureKind::Network));
        assert_eq!(outcome.next_retry_delay_secs, Some(INITIAL_RETRY_DELAY_SECS));
        let foreground = engine.drain(SyncTrigger::Foreground).await;
        assert_eq!(foreground.status, SyncRunStatus::Completed);
    }

    #[tokio::test]
    async fn background_passes_skip_an_empty_queue_and_ask_to_retry_transient_failures() {
        let requests = Arc::new(AtomicUsize::new(0));
        let fail = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (seen, failing) = (Arc::clone(&requests), Arc::clone(&fail));
        let app = Router::new().route(
            "/entries",
            post(move || {
                let (seen, failing) = (Arc::clone(&seen), Arc::clone(&failing));
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    if failing.load(Ordering::SeqCst) {
                        (StatusCode::SERVICE_UNAVAILABLE, String::new())
                    } else {
                        (StatusCode::CREATED, entry_response(Uuid::now_v7(), 1, "Heron", false))
                    }
                }
            }),
        );
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let client = FieldlogClient::new(&base_url).unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        let engine = SyncEngine::new(client.clone(), store.clone());

        assert_eq!(engine.background_pass().await, BackgroundSyncResult::Done);
        assert_eq!(requests.load(Ordering::SeqCst), 0);

        store
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: None,
                draft: draft("Heron"),
                photo: EntryPhotoEdit::Keep,
                base_revision: None,
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        assert_eq!(
            engine.background_pass().await,
            BackgroundSyncResult::RetryLater {
                delay_secs: INITIAL_RETRY_DELAY_SECS
            }
        );

        // Each background task opens a fresh engine, which sends the queued save.
        fail.store(false, Ordering::SeqCst);
        let engine = SyncEngine::new(client, store.clone());
        assert_eq!(engine.background_pass().await, BackgroundSyncResult::Done);
        assert_eq!(store.pending_metadata().unwrap(), Vec::<PendingMetadata>::new());
    }

    #[test]
    fn background_results_leave_running_drains_and_permanent_failures_alone() {
        let outcome = |status, failure, next_retry_delay_secs| SyncOutcome {
            status,
            synced_entries: Vec::new(),
            photo_changed_entry_ids: Vec::new(),
            cache_failed: false,
            pending: None,
            conflicts: Vec::new(),
            needs_refresh: false,
            failure,
            failure_report: None,
            next_retry_delay_secs,
            deleted_entry_ids: Vec::new(),
        };
        let cases = [
            (
                outcome(SyncRunStatus::AlreadyRunning, None, Some(30)),
                BackgroundSyncResult::Done,
            ),
            (
                outcome(SyncRunStatus::Completed, Some(SyncFailureKind::QueueStorage), Some(30)),
                BackgroundSyncResult::RetryLater { delay_secs: 30 },
            ),
            (
                outcome(SyncRunStatus::Completed, Some(SyncFailureKind::Rejected), None),
                BackgroundSyncResult::Done,
            ),
            (
                outcome(SyncRunStatus::SkippedBackoff, Some(SyncFailureKind::Rejected), None),
                BackgroundSyncResult::Done,
            ),
            (
                outcome(SyncRunStatus::SkippedBackoff, None, Some(45)),
                BackgroundSyncResult::RetryLater { delay_secs: 45 },
            ),
        ];
        for (outcome, expected) in cases {
            assert_eq!(background_result(&outcome), expected);
        }
    }

    #[test]
    fn failures_are_classified_by_what_retrying_can_fix() {
        let server = |status| FieldlogError::Server {
            status,
            detail: String::new(),
            request_id: None,
        };
        let invalid = FieldlogError::InvalidInput { detail: String::new() };
        assert_eq!(
            classify_sync_failure(&FieldlogError::Unauthenticated, false),
            SyncFailureKind::Unauthenticated
        );
        for rejected in [invalid, server(413), server(422)] {
            assert_eq!(classify_sync_failure(&rejected, true), SyncFailureKind::Rejected);
        }
        assert_eq!(classify_sync_failure(&server(404), true), SyncFailureKind::EntryMissing);
        assert_eq!(classify_sync_failure(&server(404), false), SyncFailureKind::Failed);
        assert!(needs_conflict_review(&server(404), true));
        assert!(!needs_conflict_review(&server(404), false));
    }

    #[test]
    fn a_running_drain_is_left_alone_even_after_a_network_failure() {
        let outcome = SyncOutcome {
            status: SyncRunStatus::AlreadyRunning,
            synced_entries: Vec::new(),
            photo_changed_entry_ids: Vec::new(),
            cache_failed: false,
            pending: None,
            conflicts: Vec::new(),
            needs_refresh: false,
            failure: Some(SyncFailureKind::Network),
            failure_report: None,
            next_retry_delay_secs: Some(30),
            deleted_entry_ids: Vec::new(),
        };
        assert_eq!(background_result(&outcome), BackgroundSyncResult::Done);
    }

    #[test]
    fn revised_conflicts_keep_the_server_photos_the_queued_save_kept() {
        let kept = Uuid::now_v7();
        let dropped = Uuid::now_v7();
        let server = log_entry(Uuid::now_v7(), 3, "Server", vec![kept, dropped]);
        let queued = |keep_photo_ids: Option<Vec<Uuid>>, photo_files: Vec<std::path::PathBuf>| QueuedUpload {
            request_id: Uuid::now_v7(),
            entry_id: Some(Uuid::parse_str(&server.id).unwrap()),
            draft: draft("Queued"),
            keep_photo_ids,
            photo_files,
            keep_audio: None,
            audio_file: None,
            base_revision: Some(2),
            delete: false,
        };
        let change = |ids: &[Uuid]| EntryPhotoEdit::Change {
            keep_photo_ids: ids.iter().map(ToString::to_string).collect(),
            add: Vec::new(),
        };
        let added = vec![std::path::PathBuf::from("new.jpg")];
        assert_eq!(
            revised_photo_edit(&queued(None, Vec::new()), &server, false),
            (EntryPhotoEdit::Keep, false)
        );
        assert_eq!(
            revised_photo_edit(&queued(Some(vec![kept]), added.clone()), &server, true),
            (EntryPhotoEdit::Keep, false)
        );
        assert_eq!(
            revised_photo_edit(&queued(Some(vec![kept]), Vec::new()), &server, false),
            (change(&[kept]), true)
        );
        assert_eq!(
            revised_photo_edit(&queued(None, added), &server, false),
            (change(&[kept, dropped]), true)
        );
    }

    #[tokio::test]
    async fn distinguishes_412_conflict_review_from_409_request_id_mismatch() {
        let entry_conflict = Uuid::now_v7();
        let entry_mismatch = Uuid::now_v7();
        let app = Router::new().route(
            "/entries/{id}",
            put(
                move |axum::extract::Path(id): axum::extract::Path<Uuid>, _headers: HeaderMap| async move {
                    if id == entry_conflict {
                        (
                            StatusCode::PRECONDITION_FAILED,
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            r#"{"error":"stale revision"}"#.to_owned(),
                        )
                    } else {
                        (
                            StatusCode::CONFLICT,
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            r#"{"error":"request id reused"}"#.to_owned(),
                        )
                    }
                },
            ),
        );

        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let client = FieldlogClient::new(&base_url).unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();

        let conflict_req = new_entry_id();
        let mismatch_req = new_entry_id();
        store
            .enqueue(PendingSave {
                request_id: conflict_req.clone(),
                entry_id: Some(entry_conflict.to_string()),
                draft: draft("Stale edit"),
                photo: EntryPhotoEdit::Keep,
                base_revision: Some(1),
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        store
            .enqueue(PendingSave {
                request_id: mismatch_req.clone(),
                entry_id: Some(entry_mismatch.to_string()),
                draft: draft("Key mismatch"),
                photo: EntryPhotoEdit::Keep,
                base_revision: Some(1),
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();

        let engine = SyncEngine::new(client, store);
        let outcome = engine.drain(SyncTrigger::Manual).await;
        assert_eq!(outcome.conflicts.len(), 1);
        assert_eq!(outcome.conflicts[0].request_id, conflict_req);
        assert!(outcome.needs_refresh);
        assert_eq!(outcome.failure, Some(SyncFailureKind::RequestIdMismatch));
        assert_eq!(outcome.pending.as_ref().map(Vec::len), Some(2));
    }

    #[tokio::test]
    async fn queued_deletes_send_their_revision_and_treat_missing_notes_as_deleted() {
        let gone = Uuid::now_v7();
        let changed = Uuid::now_v7();
        let deleted = Uuid::now_v7();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = Router::new()
            .route(
                "/entries/{id}",
                axum::routing::delete(
                    move |State(seen): State<SeenDeletes>,
                          axum::extract::Path(id): axum::extract::Path<Uuid>,
                          headers: HeaderMap| async move {
                        let if_match = headers
                            .get(axum::http::header::IF_MATCH)
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        seen.lock().unwrap().push((id, if_match));
                        let status = if id == gone {
                            StatusCode::NOT_FOUND
                        } else if id == changed {
                            StatusCode::PRECONDITION_FAILED
                        } else {
                            StatusCode::NO_CONTENT
                        };
                        (
                            status,
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            r#"{"error":"x"}"#,
                        )
                    },
                ),
            )
            .with_state(Arc::clone(&seen));
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let client = FieldlogClient::new(&base_url).unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        store.enqueue_delete(&deleted.to_string(), Some(3)).unwrap();
        store.enqueue_delete(&gone.to_string(), None).unwrap();
        // A refresh before replay may list the note again.
        store
            .cache_entries(vec![log_entry(deleted, 3, "Cached", Vec::new())])
            .unwrap();
        store.enqueue_delete(&changed.to_string(), Some(1)).unwrap();

        let engine = SyncEngine::new(client, Arc::clone(&store));
        let outcome = engine.drain(SyncTrigger::Manual).await;
        assert_eq!(outcome.failure, None);
        assert_eq!(outcome.deleted_entry_ids, [deleted.to_string(), gone.to_string()]);
        assert_eq!(store.cached_entries().unwrap(), Vec::new());
        assert_eq!(
            *seen.lock().unwrap(),
            [
                (deleted, "\"3\"".to_owned()),
                (gone, "*".to_owned()),
                (changed, "\"1\"".to_owned())
            ]
        );
        assert_eq!(outcome.conflicts.len(), 1);
        let conflict = &outcome.conflicts[0];
        assert!(conflict.is_delete);
        assert_eq!(conflict.entry_id.as_deref(), Some(changed.to_string().as_str()));
        let revise = ConflictResolution::Revise {
            title: "Kept".into(),
            note: None,
            use_server_location: true,
            keep_server_photo: true,
            keep_server_audio: false,
        };
        for resolution in [revise, ConflictResolution::SaveAsCopy] {
            assert!(matches!(
                engine.resolve_conflict(conflict.request_id.clone(), resolution, None, None),
                Err(SyncError::NotEligible | SyncError::StaleReview)
            ));
        }
        let resolved = engine
            .resolve_conflict(conflict.request_id.clone(), ConflictResolution::KeepServer, None, None)
            .unwrap();
        assert_eq!(resolved.pending, Vec::new());
    }

    #[tokio::test]
    async fn conflicts_found_by_another_engine_are_visible() {
        let entry_id = Uuid::now_v7();
        let app = Router::new().route("/entries/{id}", put(stale_revision));
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        let request_id = new_entry_id();
        store
            .enqueue(PendingSave {
                request_id: request_id.clone(),
                entry_id: Some(entry_id.to_string()),
                draft: draft("Stale edit"),
                photo: EntryPhotoEdit::Keep,
                base_revision: Some(1),
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        // Like the app and a background worker, each engine has its own client and state.
        let app_engine = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), Arc::clone(&store));
        let worker_engine = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), Arc::clone(&store));

        let worker = worker_engine.drain(SyncTrigger::Background).await;
        assert_eq!(worker.conflicts.len(), 1);

        let snapshot = app_engine.snapshot().unwrap();
        assert_eq!(snapshot.conflicts.len(), 1);
        assert_eq!(snapshot.conflicts[0].request_id, request_id);
        let resolved = app_engine
            .resolve_conflict(request_id, ConflictResolution::KeepServer, None, None)
            .unwrap();
        assert_eq!(resolved.pending, Vec::<PendingMetadata>::new());
    }

    #[tokio::test]
    async fn backoff_doubles_on_network_failure_and_manual_bypasses_it() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        let app = Router::new()
            .route(
                "/entries",
                post(|State(count): State<Arc<AtomicUsize>>| async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        r#"{"error":"busy"}"#.to_owned(),
                    )
                }),
            )
            .with_state(counter);

        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let client = FieldlogClient::new(&base_url).unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        store
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: None,
                draft: draft("Retry me"),
                photo: EntryPhotoEdit::Keep,
                base_revision: None,
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();

        let engine = SyncEngine::new(client, store);
        let first = engine.drain(SyncTrigger::Automatic).await;
        assert_eq!(first.failure, Some(SyncFailureKind::Network));
        assert_eq!(first.next_retry_delay_secs, Some(15));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);

        let skipped = engine.drain(SyncTrigger::Automatic).await;
        assert_eq!(skipped.status, SyncRunStatus::SkippedBackoff);
        assert_eq!(attempts.load(Ordering::SeqCst), 1);

        let foreground = engine.drain(SyncTrigger::Foreground).await;
        assert_eq!(foreground.status, SyncRunStatus::Completed);
        assert_eq!(foreground.next_retry_delay_secs, Some(30));
        assert_eq!(attempts.load(Ordering::SeqCst), 2);

        let manual = engine.drain(SyncTrigger::Manual).await;
        assert_eq!(manual.status, SyncRunStatus::Completed);
        assert_eq!(manual.next_retry_delay_secs, Some(60));
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn skipped_drains_report_the_failure_and_the_remaining_backoff() {
        let app = Router::new().route(
            "/entries",
            post(|| async {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [(axum::http::header::CONTENT_TYPE, "application/json")],
                    r#"{"error":"busy"}"#.to_owned(),
                )
            }),
        );
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        store
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: None,
                draft: draft("Retry me"),
                photo: EntryPhotoEdit::Keep,
                base_revision: None,
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        let engine = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), store);
        assert_eq!(engine.snapshot().unwrap().next_retry_delay_secs, None);
        let first = engine.drain(SyncTrigger::Automatic).await;
        let report = first.failure_report.unwrap();
        assert_eq!((report.code.as_str(), report.status), ("UNAVAILABLE", Some(503)));

        let backoff = |delay: Option<u64>| matches!(delay, Some(5..=15));
        assert!(backoff(engine.snapshot().unwrap().next_retry_delay_secs));
        let skipped = engine.drain(SyncTrigger::Automatic).await;
        assert_eq!(skipped.status, SyncRunStatus::SkippedBackoff);
        assert_eq!(skipped.failure, Some(SyncFailureKind::Network));
        assert_eq!(skipped.failure_report, Some(report));
        assert!(backoff(skipped.next_retry_delay_secs));

        let held = Arc::clone(&engine.drain_lock);
        let guard = held.try_lock().unwrap();
        let running = engine.drain(SyncTrigger::Manual).await;
        assert_eq!(running.status, SyncRunStatus::AlreadyRunning);
        assert!(backoff(running.next_retry_delay_secs));
        drop(guard);

        engine.reset_backoff();
        assert_eq!(engine.snapshot().unwrap().next_retry_delay_secs, None);
        let retried = engine.drain(SyncTrigger::Automatic).await;
        assert_eq!(retried.status, SyncRunStatus::Completed);
    }

    #[tokio::test]
    async fn permanent_failures_are_reported_by_skipped_automatic_drains() {
        let app = Router::new().route(
            "/entries",
            post(|| async {
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    [("content-type", "application/json"), ("x-request-id", "0f6c1a52-aaaa")],
                    r#"{"error":"invalid"}"#.to_owned(),
                )
            }),
        );
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        store
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: None,
                draft: draft("Refused"),
                photo: EntryPhotoEdit::Keep,
                base_revision: None,
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        let engine = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), store);
        let first = engine.drain(SyncTrigger::Manual).await;
        assert_eq!(first.failure, Some(SyncFailureKind::Rejected));
        let report = first.failure_report.unwrap();
        assert_eq!(
            (report.code.as_str(), report.status, report.request_id.as_deref()),
            ("INVALID_INPUT", Some(422), Some("0f6c1a52-aaaa"))
        );
        let skipped = engine.drain(SyncTrigger::Automatic).await;
        assert_eq!(skipped.status, SyncRunStatus::SkippedBackoff);
        assert_eq!(skipped.failure, Some(SyncFailureKind::Rejected));
        assert_eq!(skipped.failure_report, Some(report));
    }

    #[tokio::test]
    async fn only_the_first_queue_item_outside_conflicts_can_be_discarded() {
        let dir = TempDir::new().unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), "http://127.0.0.1:9").unwrap();
        let conflicted = new_entry_id();
        let next = new_entry_id();
        let last = new_entry_id();
        for (request_id, title) in [(&conflicted, "Conflicted"), (&next, "Next"), (&last, "Last")] {
            store
                .enqueue(PendingSave {
                    request_id: request_id.clone(),
                    entry_id: None,
                    draft: draft(title),
                    photo: EntryPhotoEdit::Keep,
                    base_revision: None,
                    is_delete: false,
                    audio: EntryAudioEdit::Keep,
                })
                .unwrap();
        }
        store.mark_conflict(&conflicted).unwrap();
        let engine = SyncEngine::new(FieldlogClient::new("http://127.0.0.1:9").unwrap(), Arc::clone(&store));
        for refused in [&conflicted, &last] {
            assert!(matches!(
                engine.discard_first_pending(refused.clone()),
                Err(SyncError::NotEligible)
            ));
        }
        let snapshot = engine.discard_first_pending(next).unwrap();
        let remaining: Vec<_> = snapshot.pending.iter().map(|row| row.request_id.clone()).collect();
        assert_eq!(remaining, [conflicted.clone(), last]);
        assert_eq!(snapshot.conflicts.len(), 1);
        assert_eq!(snapshot.conflicts[0].request_id, conflicted);
    }

    #[test]
    fn removing_a_queue_item_forgets_only_its_own_confirmation() {
        let dir = TempDir::new().unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), "http://127.0.0.1:9").unwrap();
        let engine = SyncEngine::new(FieldlogClient::new("http://127.0.0.1:9").unwrap(), store);
        engine.mark_confirmed("sent");
        assert!(engine.is_confirmed("sent"));
        assert!(!engine.is_confirmed("other"));
        engine.mark_removed("other");
        assert!(engine.is_confirmed("sent"));
        engine.mark_removed("sent");
        assert!(!engine.is_confirmed("sent"));
    }

    #[tokio::test]
    async fn a_drain_skips_conflicts_another_engine_found_after_it_started() {
        let entry_id = Uuid::now_v7();
        let writes = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/entries/{id}",
                put(
                    |State(count): State<Arc<AtomicUsize>>, body: axum::body::Bytes| async move {
                        count.fetch_add(1, Ordering::SeqCst);
                        stale_revision(body).await
                    },
                ),
            )
            .with_state(Arc::clone(&writes));
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        store
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: Some(entry_id.to_string()),
                draft: draft("Stale edit"),
                photo: EntryPhotoEdit::Keep,
                base_revision: Some(1),
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        let app_engine = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), Arc::clone(&store));
        let worker_engine = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), Arc::clone(&store));
        worker_engine.drain(SyncTrigger::Background).await;
        assert_eq!(writes.load(Ordering::SeqCst), 1);

        let outcome = app_engine.drain(SyncTrigger::Manual).await;
        assert_eq!(writes.load(Ordering::SeqCst), 1);
        assert_eq!(outcome.conflicts.len(), 1);
    }

    #[tokio::test]
    async fn only_edits_that_change_photos_report_a_photo_change() {
        let app = Router::new()
            .route(
                "/entries",
                post(|mut multipart: axum::extract::Multipart| async move {
                    let mut id = Uuid::now_v7();
                    while let Some(field) = multipart.next_field().await.unwrap() {
                        if field.name() == Some("metadata") {
                            let json: serde_json::Value =
                                serde_json::from_slice(&field.bytes().await.unwrap()).unwrap();
                            id = Uuid::parse_str(json["request_id"].as_str().unwrap()).unwrap();
                        }
                    }
                    (
                        StatusCode::CREATED,
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        entry_response(id, 1, "Created", true),
                    )
                }),
            )
            .route(
                "/entries/{id}",
                put(|axum::extract::Path(id): axum::extract::Path<Uuid>| async move {
                    (
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        entry_response(id, 2, "Edited", false),
                    )
                }),
            );
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        let unchanged = Uuid::now_v7();
        let cleared = Uuid::now_v7();
        let saves = [
            (
                None,
                EntryPhotoEdit::Change {
                    keep_photo_ids: Vec::new(),
                    add: vec![sample_jpeg()],
                },
            ),
            (Some(unchanged), EntryPhotoEdit::Keep),
            (
                Some(cleared),
                EntryPhotoEdit::Change {
                    keep_photo_ids: Vec::new(),
                    add: Vec::new(),
                },
            ),
        ];
        for (entry_id, photo) in saves {
            store
                .enqueue(PendingSave {
                    request_id: new_entry_id(),
                    entry_id: entry_id.map(|id| id.to_string()),
                    draft: draft("Save"),
                    photo,
                    base_revision: entry_id.map(|_| 1),
                    is_delete: false,
                    audio: EntryAudioEdit::Keep,
                })
                .unwrap();
        }
        let engine = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), store);
        let outcome = engine.drain(SyncTrigger::Manual).await;
        assert_eq!(outcome.failure, None);
        assert_eq!(outcome.synced_entries.len(), 3);
        assert_eq!(outcome.photo_changed_entry_ids, [cleared.to_string()]);
    }

    #[tokio::test]
    async fn revised_drafts_are_validated() {
        let entry_id = Uuid::now_v7();
        let app = Router::new().route("/entries/{id}", put(stale_revision));
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        let request_id = new_entry_id();
        store
            .enqueue(PendingSave {
                request_id: request_id.clone(),
                entry_id: Some(entry_id.to_string()),
                draft: draft("Stale edit"),
                photo: EntryPhotoEdit::Keep,
                base_revision: Some(1),
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        let engine = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), Arc::clone(&store));
        engine.drain(SyncTrigger::Manual).await;
        let server = log_entry(entry_id, 2, "Server", Vec::new());
        let revise = |title: &str| ConflictResolution::Revise {
            title: title.to_owned(),
            note: Some(String::new()),
            use_server_location: true,
            keep_server_photo: true,
            keep_server_audio: true,
        };
        assert!(matches!(
            engine.resolve_conflict(request_id.clone(), revise(""), Some(server.clone()), Some(2)),
            Err(SyncError::InvalidDraft)
        ));
        let resolved = engine
            .resolve_conflict(request_id, revise("Merged"), Some(server), Some(2))
            .unwrap();
        assert_eq!(resolved.conflicts, Vec::new());
        let replacement = store
            .pending_save(&resolved.replacement_request_id.unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(replacement.draft.note, None);
    }

    #[tokio::test]
    async fn resolve_conflict_preserves_sidecar_photo_without_crossing_ffi() {
        let entry_id = Uuid::now_v7();
        let app = Router::new().route("/entries/{id}", put(stale_revision));
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let client = FieldlogClient::new(&base_url).unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        let req = new_entry_id();
        let jpeg = sample_jpeg();
        store
            .enqueue(PendingSave {
                request_id: req.clone(),
                entry_id: Some(entry_id.to_string()),
                draft: draft("Offline edit"),
                photo: EntryPhotoEdit::Change {
                    keep_photo_ids: Vec::new(),
                    add: vec![jpeg.clone()],
                },
                base_revision: Some(1),
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();

        let engine = SyncEngine::new(client, Arc::clone(&store));
        let drained = engine.drain(SyncTrigger::Manual).await;
        assert_eq!(drained.conflicts.len(), 1);

        let server_entry = LogEntry {
            id: entry_id.to_string(),
            revision: 3,
            title: "Server version".to_owned(),
            note: Some("server".to_owned()),
            created_at: std::time::SystemTime::UNIX_EPOCH,
            observed_at: None,
            location: None,
            photos: Vec::new(),
            tags: Vec::new(),
            audio: None,
        };
        let stale = engine.resolve_conflict(
            req.clone(),
            ConflictResolution::Revise {
                title: "Merged".to_owned(),
                note: Some("merged".to_owned()),
                use_server_location: false,
                keep_server_photo: false,
                keep_server_audio: false,
            },
            Some(server_entry.clone()),
            Some(2),
        );
        assert!(matches!(stale, Err(SyncError::StaleReview)));

        let resolved = engine
            .resolve_conflict(
                req,
                ConflictResolution::Revise {
                    title: "Merged".to_owned(),
                    note: Some("merged".to_owned()),
                    use_server_location: false,
                    keep_server_photo: false,
                    keep_server_audio: false,
                },
                Some(server_entry),
                Some(3),
            )
            .unwrap();
        assert_eq!(resolved.conflicts, Vec::<PendingMetadata>::new());
        let new_id = resolved.replacement_request_id.unwrap();
        let saved = store.pending_save(&new_id).unwrap().unwrap();
        assert_eq!(saved.base_revision, Some(3));
        assert_eq!(
            saved.photo,
            EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: vec![jpeg]
            }
        );
    }

    #[tokio::test]
    async fn a_copy_of_a_conflicting_edit_keeps_its_new_photos() {
        let entry_id = Uuid::now_v7();
        let app = Router::new().route("/entries/{id}", put(stale_revision));
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        let request_id = new_entry_id();
        let jpeg = sample_jpeg();
        store
            .enqueue(PendingSave {
                request_id: request_id.clone(),
                entry_id: Some(entry_id.to_string()),
                draft: draft("Offline edit"),
                photo: EntryPhotoEdit::Change {
                    keep_photo_ids: Vec::new(),
                    add: vec![jpeg.clone()],
                },
                base_revision: Some(1),
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        let engine = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), Arc::clone(&store));
        engine.drain(SyncTrigger::Manual).await;
        let resolved = engine
            .resolve_conflict(request_id, ConflictResolution::SaveAsCopy, None, None)
            .unwrap();
        let copy = store
            .pending_save(&resolved.replacement_request_id.unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(copy.entry_id, None);
        assert_eq!(
            copy.photo,
            EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: vec![jpeg]
            }
        );
    }

    #[tokio::test]
    async fn streams_a_queued_clip_and_a_queued_removal() {
        let seen = SeenAudio::default();
        let app = Router::new()
            .route(
                "/entries",
                post(
                    |State(seen): State<SeenAudio>, multipart: axum::extract::Multipart| async move {
                        let id = Uuid::now_v7();
                        (
                            StatusCode::CREATED,
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            record_audio_write(&seen, id, 1, multipart).await,
                        )
                    },
                ),
            )
            .route(
                "/entries/{id}",
                put(
                    |State(seen): State<SeenAudio>,
                     axum::extract::Path(id): axum::extract::Path<Uuid>,
                     multipart: axum::extract::Multipart| async move {
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            record_audio_write(&seen, id, 2, multipart).await,
                        )
                    },
                ),
            )
            .with_state(Arc::clone(&seen));
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let client = FieldlogClient::new(&base_url).unwrap();
        let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        let clip = include_bytes!("../../api-types/tests/fixtures/audio/two-seconds.m4a").to_vec();
        store
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: None,
                draft: draft("Wren song"),
                photo: EntryPhotoEdit::Keep,
                audio: EntryAudioEdit::Replace { clip: clip.clone() },
                base_revision: None,
                is_delete: false,
            })
            .unwrap();
        store
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: Some(Uuid::now_v7().to_string()),
                draft: draft("Quiet now"),
                photo: EntryPhotoEdit::Keep,
                audio: EntryAudioEdit::Remove,
                base_revision: Some(1),
                is_delete: false,
            })
            .unwrap();
        let pending = store.pending_metadata().unwrap();
        assert_eq!(
            pending.iter().map(|row| row.has_audio).collect::<Vec<_>>(),
            [true, false]
        );

        let outcome = SyncEngine::new(client, Arc::clone(&store))
            .drain(SyncTrigger::Manual)
            .await;
        assert_eq!(outcome.status, SyncRunStatus::Completed, "{:?}", outcome.failure);
        assert_eq!(
            outcome
                .synced_entries
                .iter()
                .map(|entry| entry.audio.is_some())
                .collect::<Vec<_>>(),
            [true, false]
        );
        let received = seen.lock().unwrap();
        assert_eq!(received.clips, [clip]);
        assert_eq!(received.keep_audio, [serde_json::Value::Null, serde_json::json!(false)]);
        drop(received);
        let sidecars = std::fs::read_dir(dir.path())
            .unwrap()
            .flat_map(|store_dir| std::fs::read_dir(store_dir.unwrap().path()).unwrap())
            .filter(|file| {
                file.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "m4a")
            })
            .count();
        assert_eq!(sidecars, 0);
    }

    #[tokio::test]
    async fn resolving_a_conflict_keeps_or_drops_the_queued_clip() {
        let entry_id = Uuid::now_v7();
        let app = Router::new().route("/entries/{id}", put(stale_revision));
        let base_url = start_router(app).await;
        let clip = include_bytes!("../../api-types/tests/fixtures/audio/two-seconds.m4a").to_vec();
        let server_entry = LogEntry {
            id: entry_id.to_string(),
            revision: 3,
            title: "Server version".to_owned(),
            note: None,
            created_at: std::time::SystemTime::UNIX_EPOCH,
            observed_at: None,
            location: None,
            photos: Vec::new(),
            tags: Vec::new(),
            audio: Some(crate::EntryAudio {
                id: Uuid::now_v7().to_string(),
                byte_size: 12,
                duration_ms: 4_000,
            }),
        };
        let revise = |keep_server_audio| ConflictResolution::Revise {
            title: "Merged".to_owned(),
            note: None,
            use_server_location: false,
            keep_server_photo: false,
            keep_server_audio,
        };
        let replaced = EntryAudioEdit::Replace { clip: clip.clone() };
        for (queued, resolution, expected) in [
            (replaced.clone(), revise(false), replaced.clone()),
            (replaced.clone(), revise(true), EntryAudioEdit::Keep),
            (EntryAudioEdit::Remove, revise(false), EntryAudioEdit::Remove),
            (EntryAudioEdit::Remove, revise(true), EntryAudioEdit::Keep),
            (replaced.clone(), ConflictResolution::SaveAsCopy, replaced.clone()),
            (
                EntryAudioEdit::Remove,
                ConflictResolution::SaveAsCopy,
                EntryAudioEdit::Keep,
            ),
        ] {
            let dir = TempDir::new().unwrap();
            let client = FieldlogClient::new(&base_url).unwrap();
            let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
            let request_id = new_entry_id();
            store
                .enqueue(PendingSave {
                    request_id: request_id.clone(),
                    entry_id: Some(entry_id.to_string()),
                    draft: draft("Offline edit"),
                    photo: EntryPhotoEdit::Keep,
                    audio: queued,
                    base_revision: Some(1),
                    is_delete: false,
                })
                .unwrap();
            let engine = SyncEngine::new(client, Arc::clone(&store));
            assert_eq!(engine.drain(SyncTrigger::Manual).await.conflicts.len(), 1);
            let resolved = engine
                .resolve_conflict(request_id, resolution, Some(server_entry.clone()), Some(3))
                .unwrap();
            let saved = store
                .pending_save(&resolved.replacement_request_id.unwrap())
                .unwrap()
                .unwrap();
            assert_eq!(saved.audio, expected);
        }
    }

    #[tokio::test]
    async fn single_flight_lock_blocks_concurrent_drain_across_engines_for_same_store() {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let entered_clone = Arc::clone(&entered);
        let release_clone = Arc::clone(&release);

        let app = Router::new().route(
            "/entries",
            post(move || {
                let entered = Arc::clone(&entered_clone);
                let release = Arc::clone(&release_clone);
                async move {
                    entered.notify_one();
                    release.notified().await;
                    (
                        StatusCode::CREATED,
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        entry_response(Uuid::now_v7(), 1, "Single flight", false),
                    )
                }
            }),
        );

        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let store1 = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        let store2 = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
        store1
            .enqueue(PendingSave {
                request_id: new_entry_id(),
                entry_id: None,
                draft: draft("Single flight"),
                photo: EntryPhotoEdit::Keep,
                base_revision: None,
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();

        let engine1 = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), store1);
        let engine2 = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), store2);

        let first_task = tokio::spawn({
            let engine = Arc::clone(&engine1);
            async move { engine.drain(SyncTrigger::Manual).await }
        });
        entered.notified().await;

        let concurrent = engine2.drain(SyncTrigger::Background).await;
        assert_eq!(concurrent.status, SyncRunStatus::AlreadyRunning);

        release.notify_one();
        let finished = first_task.await.unwrap();
        assert_eq!(finished.status, SyncRunStatus::Completed);
        assert_eq!(finished.pending, Some(Vec::<PendingMetadata>::new()));
    }

    #[tokio::test]
    async fn a_conflict_marker_that_could_not_be_saved_is_saved_by_the_next_drain() {
        use std::os::unix::fs::PermissionsExt as _;

        let attempts = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/entries/{id}",
                put(
                    |State(count): State<Arc<AtomicUsize>>, body: axum::body::Bytes| async move {
                        count.fetch_add(1, Ordering::SeqCst);
                        stale_revision(body).await
                    },
                ),
            )
            .with_state(Arc::clone(&attempts));
        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let path = dir.path().to_str().unwrap();
        let store = OfflineStore::new(path, &base_url).unwrap();
        let request_id = new_entry_id();
        store
            .enqueue(PendingSave {
                request_id: request_id.clone(),
                entry_id: Some(Uuid::now_v7().to_string()),
                draft: draft("Offline edit"),
                photo: EntryPhotoEdit::Keep,
                base_revision: Some(1),
                is_delete: false,
                audio: EntryAudioEdit::Keep,
            })
            .unwrap();
        let engine = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), Arc::clone(&store));

        let directory = store.store_directory().to_path_buf();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o500)).unwrap();
        let unsaved = engine.drain(SyncTrigger::Manual).await;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(unsaved.conflicts.len(), 1);
        assert_eq!(unsaved.failure, Some(SyncFailureKind::QueueStorage));
        assert_eq!(store.conflict_ids().unwrap().len(), 0);

        let saved = engine.drain(SyncTrigger::Manual).await;
        assert_eq!(saved.failure, None);
        assert_eq!(saved.conflicts.len(), 1);
        assert_eq!(store.conflict_ids().unwrap().len(), 1);

        let reopened = OfflineStore::new(path, &base_url).unwrap();
        let restarted = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), reopened);
        assert_eq!(restarted.snapshot().unwrap().conflicts[0].request_id, request_id);
        restarted.drain(SyncTrigger::Manual).await;
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn persisted_conflicts_survive_sync_engine_restart() {
        let entry_id = Uuid::now_v7();
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        let app = Router::new()
            .route(
                "/entries/{id}",
                put(|State(count): State<Arc<AtomicUsize>>| async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::PRECONDITION_FAILED,
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        r#"{"error":"stale"}"#.to_owned(),
                    )
                }),
            )
            .with_state(counter);

        let base_url = start_router(app).await;
        let dir = TempDir::new().unwrap();
        let path = dir.path().to_str().unwrap();
        let req = new_entry_id();
        {
            let store = OfflineStore::new(path, &base_url).unwrap();
            store
                .enqueue(PendingSave {
                    request_id: req.clone(),
                    entry_id: Some(entry_id.to_string()),
                    draft: draft("Offline edit"),
                    photo: EntryPhotoEdit::Keep,
                    base_revision: Some(1),
                    is_delete: false,
                    audio: EntryAudioEdit::Keep,
                })
                .unwrap();
            let engine = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), store);
            let outcome = engine.drain(SyncTrigger::Manual).await;
            assert_eq!(outcome.conflicts.len(), 1);
            assert_eq!(attempts.load(Ordering::SeqCst), 1);
        }

        let reopened_store = OfflineStore::new(path, &base_url).unwrap();
        let restarted = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), reopened_store);
        let snapshot = restarted.snapshot().unwrap();
        assert_eq!(snapshot.conflicts.len(), 1);
        assert_eq!(snapshot.conflicts[0].request_id, req);

        let after_restart = restarted.drain(SyncTrigger::Foreground).await;
        assert_eq!(after_restart.conflicts.len(), 1);
        assert_eq!(attempts.load(Ordering::SeqCst), 1);

        let resolved = restarted
            .resolve_conflict(req, ConflictResolution::KeepServer, None, None)
            .unwrap();
        assert_eq!(resolved.conflicts, Vec::<PendingMetadata>::new());
        assert_eq!(resolved.pending, Vec::<PendingMetadata>::new());

        let reopened_again = OfflineStore::new(path, &base_url).unwrap();
        let final_engine = SyncEngine::new(FieldlogClient::new(&base_url).unwrap(), reopened_again);
        assert_eq!(
            final_engine.snapshot().unwrap().conflicts,
            Vec::<PendingMetadata>::new()
        );
    }
}

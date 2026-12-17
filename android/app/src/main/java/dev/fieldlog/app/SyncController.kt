package dev.fieldlog.app

import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import uniffi.fieldlog_core.BackgroundSyncResult
import uniffi.fieldlog_core.ConflictResolution
import uniffi.fieldlog_core.ConflictResolutionOutcome
import uniffi.fieldlog_core.FieldlogException
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.PendingMetadata
import uniffi.fieldlog_core.PendingSave
import uniffi.fieldlog_core.SyncEngine
import uniffi.fieldlog_core.SyncException
import uniffi.fieldlog_core.SyncFailureKind
import uniffi.fieldlog_core.SyncOutcome
import uniffi.fieldlog_core.SyncRunStatus
import uniffi.fieldlog_core.SyncSnapshot
import uniffi.fieldlog_core.SyncTrigger

/** Thin interface over the shared Rust [SyncEngine] so ViewModel unit tests can supply an in-memory double. */
internal interface FieldlogSyncEngine : AutoCloseable {
    fun snapshot(): SyncSnapshot = SyncSnapshot(emptyList(), emptyList(), null)
    suspend fun drain(trigger: SyncTrigger): SyncOutcome

    /** Runs one pass for an OS background job and says whether the job should run again. */
    suspend fun backgroundPass(): BackgroundSyncResult =
        throw UnsupportedOperationException("Background passes need the Rust sync engine")
    fun resolveConflict(
        requestId: String,
        resolution: ConflictResolution,
        serverEntry: LogEntry?,
        reviewedRevision: ULong?,
    ): ConflictResolutionOutcome
    fun discardFirstPending(requestId: String): SyncSnapshot
    fun resetBackoff()
    override fun close() = Unit
}

internal class RustSyncEngine(private val engine: SyncEngine) : FieldlogSyncEngine {
    override fun snapshot(): SyncSnapshot = engine.snapshot()

    override suspend fun drain(trigger: SyncTrigger): SyncOutcome = engine.drain(trigger)

    override suspend fun backgroundPass(): BackgroundSyncResult = engine.backgroundPass()

    override fun resolveConflict(
        requestId: String,
        resolution: ConflictResolution,
        serverEntry: LogEntry?,
        reviewedRevision: ULong?,
    ): ConflictResolutionOutcome = engine.resolveConflict(requestId, resolution, serverEntry, reviewedRevision)

    override fun discardFirstPending(requestId: String): SyncSnapshot = engine.discardFirstPending(requestId)

    override fun resetBackoff() = engine.resetBackoff()

    override fun close() = engine.close()
}

internal enum class SyncRequest { Foreground, Automatic, Manual }

/** Thin UI/lifecycle coordinator delegating replay, backoff, and conflict policy to the shared Rust [SyncEngine]. */
internal class SyncController(
    private val host: FieldlogSessionHost,
    private val syncScheduler: SyncScheduler = NoOpSyncScheduler,
) {
    private var retryJob: Job? = null
    private var nextRetryDelayMs: Long? = null
    private var isForeground = false
    private var deferredSync: SyncRequest? = null

    fun onConnectionRetired() {
        retryJob = null
        nextRetryDelayMs = null
        deferredSync = null
    }

    fun setForeground(active: Boolean) {
        if (isForeground == active) return
        isForeground = active
        if (active) {
            requestSync(SyncRequest.Foreground)
        } else {
            retryJob?.cancel()
            retryJob = null
            if (deferredSync == SyncRequest.Foreground) deferredSync = null
        }
    }

    /** Wakes foreground replay immediately when validated network connectivity returns. */
    fun onConnectivityRestored() {
        if (!isForeground || !canRetryAutomatically()) return
        if (host.mutableState.value.pending.none { it.requestId !in host.mutableState.value.conflicts }) return
        host.syncEngine?.resetBackoff()
        nextRetryDelayMs = null
        requestSync(SyncRequest.Foreground)
    }

    /** Reads the durable submission for inspection without marking it conflicted or changing replay. */
    suspend fun queuedSubmission(requestId: String): PendingSave? {
        val store = host.offlineStore ?: return null
        val result = host.storageResult { store.pendingSave(requestId) }
        if (store !== host.offlineStore) return null
        if (result.isFailure) host.mutableState.update { it.copy(syncError = R.string.offline_queue_failed) }
        return result.getOrNull()
    }

    fun retryPending() {
        if (host.mutableState.value.conflicts.isNotEmpty()) host.refresh()
        requestSync(SyncRequest.Manual)
    }

    /** Delegates atomic conflict resolution to the shared Rust engine. */
    fun resolveConflict(
        requestId: String,
        decision: ConflictDecision,
        reviewedRevision: ULong?,
        title: String,
        note: String,
        useServerLocation: Boolean = false,
        keepServerPhoto: Boolean = false,
        keepServerAudio: Boolean = false,
    ) {
        val current = host.mutableState.value
        val engine = host.syncEngine ?: return
        if (requestId !in current.conflicts) return
        val server = current.conflictServerEntries[requestId]
        // The backend kept a note whose queued delete conflicts, so keeping that note is the only resolution.
        if (current.conflicts[requestId]?.isDelete == true && decision != ConflictDecision.KeepServer) return
        if (current.isMutating || current.isRefreshing || current.editor != null ||
            requestId !in current.conflictServerEntries || reviewedRevision != server?.revision
        ) {
            return
        }
        val resolution = when (decision) {
            ConflictDecision.KeepServer -> ConflictResolution.KeepServer

            ConflictDecision.Revise -> ConflictResolution.Revise(
                title = title,
                note = note.ifEmpty { null },
                useServerLocation = useServerLocation,
                keepServerPhoto = keepServerPhoto,
                keepServerAudio = keepServerAudio,
            )

            ConflictDecision.Copy -> ConflictResolution.SaveAsCopy
        }
        host.mutableState.update { it.copy(isResolvingConflict = true) }
        host.connectionScope.launch {
            try {
                val result = host.storageResult {
                    engine.resolveConflict(requestId, resolution, server, reviewedRevision)
                }
                result.onSuccess { outcome ->
                    nextRetryDelayMs = null
                    host.mutableState.update { state ->
                        val restored = server?.takeIf { state.conflicts[requestId]?.isDelete == true }
                        state.copy(
                            // Keeping the note after a delete conflict shows it again in the list.
                            entries = restored?.let { host.mergeEntries(state.entries, listOf(it)) } ?: state.entries,
                            conflicts = outcome.conflicts.toConflictMap(),
                            conflictServerEntries = state.conflictServerEntries - requestId,
                            pending = outcome.pending.toSummaries(),
                            syncError = null,
                        )
                    }
                }.onFailure { failure ->
                    val message = when (failure) {
                        is SyncException.InvalidDraft -> R.string.save_rejected
                        else -> R.string.conflict_resolution_failed
                    }
                    host.mutableState.update { it.copy(syncError = message) }
                }
                host.mutableState.update { it.copy(isResolvingConflict = false) }
                if (result.isSuccess) {
                    if (host.mutableState.value.pending.any { it.requestId !in host.mutableState.value.conflicts }) {
                        host.scheduleBackgroundSync()
                    } else {
                        syncScheduler.cancel()
                    }
                    requestSync()
                    if (host.mutableState.value.hasDeviceNotes) host.resumeTransfer()
                }
                continueOfflineWork()
            } finally {
                if (currentCoroutineContext().isActive) {
                    host.mutableState.update { it.copy(isResolvingConflict = false) }
                }
            }
        }
    }

    fun discardPending(requestId: String) {
        val engine = host.syncEngine ?: return
        val current = host.mutableState.value
        if (current.isMutating ||
            current.pending.firstOrNull { it.requestId !in current.conflicts }?.requestId != requestId
        ) {
            return
        }
        host.mutableState.update { it.copy(isDiscardingPending = true) }
        host.connectionScope.launch {
            try {
                val result = host.storageResult { engine.discardFirstPending(requestId) }
                result.onSuccess { snapshot ->
                    nextRetryDelayMs = null
                    host.mutableState.update {
                        it.copy(
                            pending = snapshot.pending.toSummaries(),
                            conflicts = snapshot.conflicts.toConflictMap(),
                            syncError = null,
                        )
                    }
                    if (host.mutableState.value.pending.any { it.requestId !in host.mutableState.value.conflicts }) {
                        host.scheduleBackgroundSync()
                    } else {
                        syncScheduler.cancel()
                    }
                    if (host.mutableState.value.hasDeviceNotes) host.resumeTransfer()
                    requestSync()
                    // A previous attempt may have reached the server even without a response.
                    host.markRefreshAfterMutation()
                }.onFailure {
                    host.mutableState.update { it.copy(syncError = R.string.offline_discard_pending_failed) }
                }
            } finally {
                if (currentCoroutineContext().isActive) {
                    host.mutableState.update { it.copy(isDiscardingPending = false) }
                    continueOfflineWork()
                }
            }
        }
    }

    fun requestSync(request: SyncRequest = SyncRequest.Automatic) {
        val current = host.mutableState.value
        if (host.syncEngine == null || current.pending.none { it.requestId !in current.conflicts } ||
            current.isSyncing
        ) {
            return
        }
        if (request == SyncRequest.Foreground && !isForeground) return
        if (request != SyncRequest.Manual && !canRetryAutomatically()) return
        if (current.isMutating || current.isRefreshing) {
            deferredSync = maxOf(deferredSync ?: request, request)
            return
        }
        retryJob?.cancel()
        retryJob = null
        drainPending(request)
    }

    fun canRetryAutomatically(): Boolean =
        host.mutableState.value.syncError == null || host.mutableState.value.syncError == R.string.offline_sync_network

    fun continueOfflineWork() {
        if (host.mutableState.value.isMutating) return
        if (!host.mutableState.value.isRefreshing) {
            val next = deferredSync
            deferredSync = null
            if (next != null) requestSync(next)
        }
        if (host.mutableState.value.isMutating) return
        host.resumeRefreshAfterMutation()
        val delayMs = nextRetryDelayMs ?: DEFAULT_RETRY_DELAY_MS
        if (isForeground && host.mutableState.value.pending.any {
                it.requestId !in host.mutableState.value.conflicts
            } &&
            canRetryAutomatically() && retryJob == null
        ) {
            retryJob = host.connectionScope.launch {
                delay(delayMs)
                retryJob = null
                requestSync(SyncRequest.Foreground)
            }
        }
    }

    private fun drainPending(request: SyncRequest) {
        val activeClient = host.client ?: return
        val engine = host.syncEngine ?: return
        val trigger = when (request) {
            SyncRequest.Automatic -> SyncTrigger.AUTOMATIC
            SyncRequest.Foreground -> SyncTrigger.FOREGROUND
            SyncRequest.Manual -> SyncTrigger.MANUAL
        }
        host.mutableState.update { it.copy(isSyncing = true, syncError = null) }
        host.connectionScope.launch {
            try {
                if (queueShrankElsewhere()) host.markRefreshAfterMutation()
                val outcome = cancellableResult { engine.drain(trigger) }.getOrElse { failure ->
                    if (!host.rejectSession(activeClient, failure)) {
                        host.mutableState.update { it.copy(syncError = R.string.offline_sync_failed) }
                    }
                    return@launch
                }
                if (host.client !== activeClient) return@launch
                applyOutcome(activeClient, outcome)
            } finally {
                if (currentCoroutineContext().isActive) {
                    host.mutableState.update { it.copy(isSyncing = false) }
                    val state = host.mutableState.value
                    if (state.pending.isEmpty() && state.syncError == null && state.hasDeviceNotes &&
                        state.transferError == null
                    ) {
                        host.resumeTransfer()
                    }
                    continueOfflineWork()
                }
            }
        }
    }

    /**
     * Whether the background worker sent queued changes since the queue was last shown.
     * It saves through its own engine, so only a new list read brings those notes and their revisions here.
     */
    private suspend fun queueShrankElsewhere(): Boolean {
        val store = host.offlineStore ?: return false
        val shown = host.mutableState.value.pending
        val stored = host.storageResult { store.pendingMetadata() }.getOrNull() ?: return false
        val storedIds = stored.map { it.requestId }.toSet()
        return shown.any { it.requestId !in storedIds }
    }

    private fun applyOutcome(activeClient: EntryClient, outcome: SyncOutcome) {
        if (outcome.status == SyncRunStatus.ALREADY_RUNNING) return
        nextRetryDelayMs = outcome.nextRetryDelaySecs?.toLong()?.times(1_000L)
        if (outcome.needsRefresh) host.markRefreshAfterMutation()
        if (outcome.syncedEntries.isNotEmpty() || outcome.deletedEntryIds.isNotEmpty() || outcome.cacheFailed) {
            host.mutableState.update { state ->
                val merged = host.mergeEntries(state.entries, outcome.syncedEntries, outcome.deletedEntryIds)
                state.copy(
                    entries = merged,
                    cacheError = if (outcome.cacheFailed) R.string.offline_cache_failed else null,
                    photoRevision = if (outcome.photoChangedEntryIds.isNotEmpty()) {
                        state.photoRevision + 1
                    } else {
                        state.photoRevision
                    },
                )
            }
        }
        val failure = outcome.failure
        if (failure == SyncFailureKind.UNAUTHENTICATED) {
            syncScheduler.cancel()
            host.rejectSession(activeClient, FieldlogException.Unauthenticated())
            return
        }
        val nextPending = outcome.pending?.toSummaries() ?: host.mutableState.value.pending
        val nextConflicts = outcome.conflicts.toConflictMap()
        val message = failure?.toMessageResource()
        host.mutableState.update { state ->
            state.copy(
                pending = nextPending,
                conflicts = nextConflicts,
                syncError = message,
                syncFailure = message?.let { outcome.failureReport?.let { report -> RequestFailure(it, report) } },
            )
        }
        val hasReplayable = nextPending.any { it.requestId !in nextConflicts }
        if (!hasReplayable) {
            syncScheduler.cancel()
        } else if (failure == SyncFailureKind.NETWORK) {
            host.scheduleBackgroundSync(outcome.nextRetryDelaySecs?.toLong() ?: 15L)
        }
    }

    private companion object {
        private const val DEFAULT_RETRY_DELAY_MS = 15_000L
    }
}

internal fun List<PendingMetadata>.toSummaries(): List<PendingSaveSummary> = map { it.summary() }

internal fun List<PendingMetadata>.toConflictMap(): Map<String, PendingSaveSummary> =
    associate { it.requestId to it.summary() }

private fun SyncFailureKind.toMessageResource(): Int = when (this) {
    SyncFailureKind.NETWORK -> R.string.offline_sync_network
    SyncFailureKind.UNAUTHENTICATED -> R.string.auth_sign_in_required
    SyncFailureKind.REJECTED -> R.string.offline_sync_rejected
    SyncFailureKind.REQUEST_ID_MISMATCH -> R.string.offline_sync_conflict
    SyncFailureKind.ENTRY_MISSING -> R.string.offline_sync_entry_missing
    SyncFailureKind.QUEUE_STORAGE -> R.string.offline_queue_failed
    SyncFailureKind.CONFIRMED_CLEANUP -> R.string.offline_confirmed_cleanup_failed
    SyncFailureKind.UNEXPECTED_RESPONSE -> R.string.offline_sync_failed
    SyncFailureKind.FAILED -> R.string.offline_sync_failed
}

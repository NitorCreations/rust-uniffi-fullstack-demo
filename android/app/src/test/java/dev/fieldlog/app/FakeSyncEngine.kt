package dev.fieldlog.app

import kotlinx.coroutines.CancellationException
import uniffi.fieldlog_core.ConflictResolution
import uniffi.fieldlog_core.ConflictResolutionOutcome
import uniffi.fieldlog_core.DraftIssue
import uniffi.fieldlog_core.EntryAudioEdit
import uniffi.fieldlog_core.EntryDraft
import uniffi.fieldlog_core.EntryPhotoEdit
import uniffi.fieldlog_core.ErrorKind
import uniffi.fieldlog_core.ErrorReport
import uniffi.fieldlog_core.FieldlogException
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.PendingMetadata
import uniffi.fieldlog_core.PendingSave
import uniffi.fieldlog_core.SyncException
import uniffi.fieldlog_core.SyncFailureKind
import uniffi.fieldlog_core.SyncOutcome
import uniffi.fieldlog_core.SyncRunStatus
import uniffi.fieldlog_core.SyncSnapshot
import uniffi.fieldlog_core.SyncTrigger

/**
 * JVM-only stand-in for the core's `mergeEntries`, which needs the native library that unit tests cannot load.
 * The instrumented `BindingsSmokeTest` checks the core function itself.
 */
internal fun mergeEntriesForTests(
    entries: List<LogEntry>,
    saved: List<LogEntry>,
    removedIds: List<String>,
): List<LogEntry> {
    val replaced = saved.map { it.id }.toSet() + removedIds
    val added = saved.asReversed().distinctBy { it.id }.filterNot { it.id in removedIds }
    return (entries.filterNot { it.id in replaced } + added).sortedWith(
        compareByDescending<LogEntry> { it.observedAt ?: it.createdAt }.thenBy { it.id },
    )
}

/** JVM-only stand-in for the core's `errorKind`, checked against the core by the instrumented `BindingsSmokeTest`. */
internal fun errorKindForTests(error: FieldlogException): ErrorKind = when (error) {
    is FieldlogException.InvalidInput -> ErrorKind.INVALID

    is FieldlogException.Server -> when (error.status.toInt()) {
        413, 422 -> ErrorKind.INVALID
        409 -> ErrorKind.REQUEST_REUSED
        404 -> ErrorKind.MISSING
        else -> ErrorKind.FAILED
    }

    is FieldlogException.Unauthenticated -> ErrorKind.UNAUTHORIZED

    is FieldlogException.Network, is FieldlogException.RetryableServer -> ErrorKind.RETRYABLE

    is FieldlogException.Conflict -> ErrorKind.STALE_REVISION

    is FieldlogException.AuthenticationFailed -> ErrorKind.AUTHENTICATION

    is FieldlogException.UnexpectedResponse -> ErrorKind.FAILED
}

/** JVM-only stand-in for the core's `errorReport`, which the instrumented `BindingsSmokeTest` checks. */
internal fun errorReportForTests(error: FieldlogException): ErrorReport = when (error) {
    is FieldlogException.Server -> ErrorReport("SERVER_ERROR", error.status, error.detail, error.requestId)
    is FieldlogException.RetryableServer -> ErrorReport("UNAVAILABLE", error.status, error.detail, error.requestId)
    else -> ErrorReport("UNAVAILABLE", null, error.toString(), null)
}

/** JVM-only test double mirroring Rust SyncEngine contracts for ViewModel unit tests without JNI. */
internal class FakeSyncEngine(
    private val client: EntryClient,
    private val store: OfflineFieldlogStore,
    private val validate: (EntryDraft) -> List<DraftIssue>,
    private val newId: () -> String,
) : FieldlogSyncEngine {
    private val conflicts = linkedMapOf<String, PendingMetadata>()
    private var confirmedRequestId: String? = null
    private var retryDelaySecs: ULong = 15uL
    private var lastError: SyncFailureKind? = null

    override fun snapshot(): SyncSnapshot {
        val pending = store.pendingMetadata().toMetadata()
        return SyncSnapshot(pending, currentConflicts(pending), null)
    }

    override suspend fun drain(trigger: SyncTrigger): SyncOutcome {
        if (trigger == SyncTrigger.MANUAL) {
            lastError = null
        } else if (lastError != null && lastError != SyncFailureKind.NETWORK) {
            return snapshotOutcome(SyncRunStatus.SKIPPED_BACKOFF, lastError, null)
        }
        val rows = try {
            store.pendingMetadata()
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            return finishOutcome(SyncFailureKind.QUEUE_STORAGE, emptyList(), emptyList(), false, false)
        }
        val synced = mutableListOf<LogEntry>()
        val deleted = mutableListOf<String>()
        val photoChanged = mutableListOf<String>()
        var cacheFailed = false
        var needsRefresh = false
        var unreadable = false
        var failure: SyncFailureKind? = null
        for (row in rows) {
            if (row.requestId in conflicts) continue
            val save = try {
                store.pendingSave(row.requestId)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                unreadable = true
                continue
            } ?: continue
            if (save.isDelete) {
                val id = checkNotNull(save.entryId)
                val error = cancellableResult { client.deleteEntry(id) }.exceptionOrNull()
                    ?.takeUnless { it is FieldlogException.Server && it.status.toInt() in setOf(404, 410) }
                if (error is FieldlogException.Conflict) {
                    conflicts[row.requestId] = PendingMetadata(row.requestId, row.entryId, row.title, isDelete = true)
                    needsRefresh = true
                    continue
                }
                if (error != null) {
                    failure = classifyFailure(error, isEdit = true)
                    break
                }
                runCatching { store.mergeCachedEntries(emptyList(), listOf(id)) }
                store.removePending(save.requestId)
                deleted.add(id)
                continue
            }
            if (confirmedRequestId != save.requestId) {
                val result = cancellableResult { send(save) }
                val error = result.exceptionOrNull()
                if (error != null) {
                    if (needsConflictReview(error, save.entryId != null)) {
                        conflicts[row.requestId] = PendingMetadata(row.requestId, row.entryId, row.title)
                        needsRefresh = true
                        continue
                    }
                    failure = classifyFailure(error, save.entryId != null)
                    break
                }
                val entry = result.getOrThrow()
                confirmedRequestId = save.requestId
                if (save.entryId != null && save.photo != EntryPhotoEdit.Keep) {
                    photoChanged.add(entry.id)
                }
                try {
                    val merged = (store.cachedEntries().filterNot { it.id == entry.id } + entry)
                        .sortedByDescending { it.createdAt }
                    store.cacheEntries(merged)
                } catch (_: Exception) {
                    cacheFailed = true
                }
                synced.add(entry)
            }
            try {
                store.removePending(save.requestId)
                if (confirmedRequestId == save.requestId) confirmedRequestId = null
                conflicts.remove(save.requestId)
                retryDelaySecs = 15uL
                lastError = null
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                failure = SyncFailureKind.CONFIRMED_CLEANUP
                break
            }
        }
        if (failure == null && unreadable) failure = SyncFailureKind.QUEUE_STORAGE
        return finishOutcome(failure, synced, photoChanged, cacheFailed, needsRefresh).copy(deletedEntryIds = deleted)
    }

    override fun resolveConflict(
        requestId: String,
        resolution: ConflictResolution,
        serverEntry: LogEntry?,
        reviewedRevision: ULong?,
    ): ConflictResolutionOutcome {
        if (requestId !in conflicts) throw SyncException.NotEligible()
        if (reviewedRevision != serverEntry?.revision) throw SyncException.StaleReview()
        val queued = try {
            store.pendingSave(requestId)
        } catch (_: Exception) {
            throw SyncException.Storage()
        } ?: throw SyncException.NotEligible()
        if (queued.isDelete && resolution !is ConflictResolution.KeepServer) throw SyncException.NotEligible()
        val replacement = when (resolution) {
            is ConflictResolution.KeepServer -> null

            is ConflictResolution.Revise -> {
                val server = serverEntry ?: throw SyncException.StaleReview()
                if (queued.entryId != server.id) throw SyncException.StaleReview()
                val draft = EntryDraft(
                    resolution.title,
                    resolution.note?.ifEmpty { null },
                    if (resolution.useServerLocation) server.location else queued.draft.location,
                )
                if (validate(draft).isNotEmpty()) throw SyncException.InvalidDraft()
                queued.copy(
                    requestId = newId(),
                    draft = draft,
                    photo = if (resolution.keepServerPhoto) EntryPhotoEdit.Keep else queued.photo,
                    baseRevision = server.revision,
                )
            }

            is ConflictResolution.SaveAsCopy -> queued.copy(
                requestId = newId(),
                entryId = null,
                baseRevision = null,
                photo = (queued.photo as? EntryPhotoEdit.Change)?.add?.takeIf { it.isNotEmpty() }
                    ?.let { EntryPhotoEdit.Change(emptyList(), it) } ?: EntryPhotoEdit.Keep,
            )
        }
        try {
            if (replacement == null) {
                store.removePending(requestId)
            } else {
                store.replacePending(requestId, replacement)
            }
        } catch (_: Exception) {
            throw SyncException.Storage()
        }
        conflicts.remove(requestId)
        if (confirmedRequestId == requestId) confirmedRequestId = null
        retryDelaySecs = 15uL
        lastError = null
        val pending = store.pendingMetadata().toMetadata()
        return ConflictResolutionOutcome(pending, currentConflicts(pending), replacement?.requestId)
    }

    override fun discardFirstPending(requestId: String): SyncSnapshot {
        val pending = try {
            store.pendingMetadata()
        } catch (_: Exception) {
            throw SyncException.Storage()
        }
        val first = pending.firstOrNull { it.requestId !in conflicts }?.requestId
        if (first != requestId) throw SyncException.NotEligible()
        try {
            store.removePending(requestId)
        } catch (_: Exception) {
            throw SyncException.Storage()
        }
        if (confirmedRequestId == requestId) confirmedRequestId = null
        conflicts.remove(requestId)
        retryDelaySecs = 15uL
        lastError = null
        val updated = store.pendingMetadata().toMetadata()
        return SyncSnapshot(updated, currentConflicts(updated), null)
    }

    override fun resetBackoff() {
        retryDelaySecs = 15uL
        lastError = null
    }

    private suspend fun send(save: PendingSave): LogEntry {
        val id = save.entryId
        return if (id == null) {
            client.saveEntryWithMedia(
                save.draft,
                save.requestId,
                (save.photo as? EntryPhotoEdit.Change)?.add.orEmpty(),
                (save.audio as? EntryAudioEdit.Replace)?.clip,
            )
        } else if (client is AccountClient) {
            client.updateEntryWithRequest(id, save.draft, save.photo, save.audio, save.baseRevision, save.requestId)
        } else {
            client.updateEntryWithMedia(id, save.draft, save.photo, save.audio, save.baseRevision)
        }
    }

    private fun finishOutcome(
        failure: SyncFailureKind?,
        synced: List<LogEntry>,
        photoChanged: List<String>,
        cacheFailed: Boolean,
        needsRefresh: Boolean,
    ): SyncOutcome {
        lastError = failure
        val nextDelay = if (failure == SyncFailureKind.NETWORK) {
            val current = retryDelaySecs
            retryDelaySecs = minOf(current * 2uL, 120uL)
            current
        } else {
            retryDelaySecs = 15uL
            null
        }
        val pending = runCatching { store.pendingMetadata().toMetadata() }.getOrNull()
        return SyncOutcome(
            status = SyncRunStatus.COMPLETED,
            syncedEntries = synced,
            photoChangedEntryIds = photoChanged,
            cacheFailed = cacheFailed,
            pending = pending,
            conflicts = currentConflicts(pending),
            needsRefresh = needsRefresh,
            failure = failure,
            nextRetryDelaySecs = nextDelay,
        )
    }

    private fun snapshotOutcome(status: SyncRunStatus, failure: SyncFailureKind?, nextDelay: ULong?): SyncOutcome {
        val pending = runCatching { store.pendingMetadata().toMetadata() }.getOrNull()
        return SyncOutcome(
            status = status,
            syncedEntries = emptyList(),
            photoChangedEntryIds = emptyList(),
            cacheFailed = false,
            pending = pending,
            conflicts = currentConflicts(pending),
            needsRefresh = false,
            failure = failure,
            nextRetryDelaySecs = nextDelay,
        )
    }

    private fun currentConflicts(pending: List<PendingMetadata>?): List<PendingMetadata> {
        if (pending == null) return conflicts.values.toList()
        val ids = pending.map { it.requestId }.toSet()
        conflicts.keys.retainAll(ids)
        return pending.filter { it.requestId in conflicts }
    }

    private fun List<PendingSaveSummary>.toMetadata() =
        map { PendingMetadata(it.requestId, it.entryId, it.title, it.queuedAt, it.hasPhoto, it.isDelete) }

    private fun needsConflictReview(error: Throwable, isEdit: Boolean): Boolean = when (error) {
        is FieldlogException.Conflict -> true
        is FieldlogException.Server -> error.status.toInt() == 410 || (error.status.toInt() == 404 && isEdit)
        else -> false
    }

    private fun classifyFailure(error: Throwable, isEdit: Boolean): SyncFailureKind = when {
        error is FieldlogException.Unauthenticated -> SyncFailureKind.UNAUTHENTICATED

        error is FieldlogException.Network || error is FieldlogException.RetryableServer -> SyncFailureKind.NETWORK

        error is FieldlogException.InvalidInput ||
            (error is FieldlogException.Server && error.status.toInt() in setOf(413, 422)) -> SyncFailureKind.REJECTED

        error is FieldlogException.Server && error.status.toInt() == 409 -> SyncFailureKind.REQUEST_ID_MISMATCH

        error is FieldlogException.Server && isEdit && error.status.toInt() == 404 -> SyncFailureKind.ENTRY_MISSING

        else -> SyncFailureKind.FAILED
    }
}

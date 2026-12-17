package dev.fieldlog.app

import uniffi.fieldlog_core.LocalDraft
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.OfflineStore
import uniffi.fieldlog_core.PendingSave

internal interface OfflineFieldlogStore : AutoCloseable {
    fun draft(entryId: String?): LocalDraft?
    fun saveDraft(draft: LocalDraft)
    fun removeDraft(entryId: String?)
    fun enqueue(save: PendingSave)

    /**
     * Queues a delete of [entryId], which replaces any queued edit and draft of the note and hides it from the cache.
     * Throws `OfflineException.AlreadyPending` when its delete is already queued,
     * and `QueueFull` when there is no room.
     */
    fun enqueueDelete(entryId: String, baseRevision: ULong?)
    fun replacePending(requestId: String, save: PendingSave)
    fun pendingSaves(): List<PendingSave>
    fun pendingMetadata(): List<PendingSaveSummary> = pendingSaves().map {
        PendingSaveSummary(it.requestId, it.entryId, it.draft.title, isDelete = it.isDelete)
    }
    fun pendingSave(requestId: String): PendingSave? = pendingSaves().find { it.requestId == requestId }
    fun removePending(requestId: String)
    fun cachedEntries(): List<LogEntry>
    fun cacheEntries(entries: List<LogEntry>)

    /** Updates the cached snapshot with saved notes and deleted note IDs, keeping every other cached note. */
    fun mergeCachedEntries(saved: List<LogEntry>, removedIds: List<String>)

    override fun close() = Unit
}

internal class RustOfflineFieldlogStore(val store: OfflineStore) : OfflineFieldlogStore {
    override fun draft(entryId: String?) = store.draft(entryId)
    override fun saveDraft(draft: LocalDraft) = store.saveDraft(draft)
    override fun removeDraft(entryId: String?) = store.removeDraft(entryId)
    override fun enqueue(save: PendingSave) = store.enqueue(save)
    override fun enqueueDelete(entryId: String, baseRevision: ULong?) = store.enqueueDelete(entryId, baseRevision)
    override fun replacePending(requestId: String, save: PendingSave) = store.replacePending(requestId, save)
    override fun pendingMetadata() = store.pendingMetadata().map { it.summary() }
    override fun pendingSave(requestId: String) = store.pendingSave(requestId)
    override fun pendingSaves() = store.pendingSaves()
    override fun removePending(requestId: String) = store.removePending(requestId)
    override fun cachedEntries() = store.cachedEntries()
    override fun cacheEntries(entries: List<LogEntry>) = store.cacheEntries(entries)
    override fun mergeCachedEntries(saved: List<LogEntry>, removedIds: List<String>) =
        store.mergeCachedEntries(saved, removedIds)
    override fun close() = store.close()
}

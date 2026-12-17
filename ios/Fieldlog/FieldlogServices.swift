import Foundation

/// Runs blocking offline store writes one at a time, in the order the main actor requests them.
/// A draft write that started before a save therefore cannot land after the save removed the draft.
final class StoreWriter: Sendable {
    static let shared = StoreWriter()

    private let queue = DispatchQueue(
        label: "dev.fieldlog.offline-store-writer",
        qos: .userInitiated
    )

    /// Waits for the writes requested earlier, then runs this one.
    func perform<T>(_ write: () throws -> T) rethrows -> T {
        try self.queue.sync(execute: write)
    }

    /// Queues a write behind the earlier ones and waits for it without blocking the main actor.
    /// The write is queued before this function first suspends, so the order of calls is the order of writes.
    @MainActor
    func run<T: Sendable>(_ write: @escaping @Sendable () throws -> T) async throws -> T {
        try await withCheckedThrowingContinuation { continuation in
            self.queue.async { continuation.resume(with: Result(catching: write)) }
        }
    }
}

@MainActor
protocol FieldlogServing {
    func listEntries() async throws -> [LogEntry]
    func saveEntryWithMedia(draft: EntryDraft, requestId: String, jpegs: [Data], audio: Data?)
        async throws -> LogEntry
    func updateEntryWithMedia(
        id: String,
        draft: EntryDraft,
        photo: EntryPhotoEdit,
        audio: EntryAudioEdit,
        baseRevision: UInt64?
    ) async throws -> LogEntry
    func entryPhoto(entryId: String, photoId: String) async throws -> Data
    func entryAudio(entryId: String, audioId: String) async throws -> Data
    func deleteEntry(id: String) async throws
}

/// A backend client, which can replay queued edits and restore notes it deleted within the undo window.
@MainActor
protocol QueuedEditServing: FieldlogServing {
    func updateEntryWithRequest(
        id: String, draft: EntryDraft, photo: EntryPhotoEdit, audio: EntryAudioEdit,
        baseRevision: UInt64?, requestId: String
    ) async throws -> LogEntry
    func restoreEntry(id: String) async throws -> LogEntry
}

extension FieldlogClient: QueuedEditServing {}

extension LocalNotebook: FieldlogServing {
    func listEntries() async throws -> [LogEntry] {
        try await Task.detached { () throws -> [LogEntry] in try self.listEntries() }.value
    }

    func saveEntryWithMedia(draft: EntryDraft, requestId: String,
                            jpegs: [Data], audio: Data?) async throws -> LogEntry
    {
        try await Task.detached { () throws -> LogEntry in try self.saveEntryWithMedia(
            draft: draft,
            requestId: requestId,
            jpegs: jpegs,
            audio: audio
        ) }.value
    }

    func updateEntryWithMedia(
        id: String,
        draft: EntryDraft,
        photo: EntryPhotoEdit,
        audio: EntryAudioEdit,
        baseRevision: UInt64?
    ) async throws -> LogEntry {
        try await Task.detached { () throws -> LogEntry in try self.updateEntryWithMedia(
            id: id,
            draft: draft,
            photo: photo,
            audio: audio,
            baseRevision: baseRevision
        ) }.value
    }

    func entryPhoto(entryId: String, photoId: String) async throws -> Data {
        try await Task.detached { () throws -> Data in
            try self.entryPhoto(entryId: entryId, photoId: photoId)
        }.value
    }

    func entryAudio(entryId: String, audioId: String) async throws -> Data {
        try await Task.detached { () throws -> Data in
            try self.entryAudio(entryId: entryId, audioId: audioId)
        }.value
    }

    func deleteEntry(id: String) async throws {
        try await Task.detached { () throws in try self.deleteEntry(id: id) }.value
    }
}

/// The device-only notebook behind local mode.
@MainActor
protocol LocalNotebooking: FieldlogServing {
    /// The notes saved on this device, read without waiting.
    func localEntries() throws -> [LogEntry]
    /// Queues only notes already approved for this store.
    func resumeTransfer(to store: any OfflineStoring) throws -> Int
    /// Records the user's choice of destination and starts queuing saved notes.
    func confirmTransfer(to store: any OfflineStoring) throws -> Int
    /// Releases notes still waiting to move to this store, so another account can take them.
    func releaseTransfer(from store: any OfflineStoring) throws
}

extension LocalNotebook: LocalNotebooking {
    func localEntries() throws -> [LogEntry] {
        try self.listEntries()
    }

    func resumeTransfer(to store: any OfflineStoring) throws -> Int {
        guard let store = store as? OfflineStore else { throw FieldlogFailure.offlineStorage }
        return try Int(self.moveTo(store: store))
    }

    func confirmTransfer(to store: any OfflineStoring) throws -> Int {
        guard let store = store as? OfflineStore else { throw FieldlogFailure.offlineStorage }
        return try Int(self.confirmTransfer(store: store))
    }

    func releaseTransfer(from store: any OfflineStoring) throws {
        guard let store = store as? OfflineStore else { throw FieldlogFailure.offlineStorage }
        try self.releaseTransfer(store: store)
    }
}

extension LocalNotebooking {
    func resumeTransferAsync(to store: any OfflineStoring) async throws -> Int {
        if let notebook = self as? LocalNotebook, let native = store as? OfflineStore {
            return try await Task.detached { try Int(notebook.moveTo(store: native)) }.value
        }
        return try self.resumeTransfer(to: store)
    }

    func confirmTransferAsync(to store: any OfflineStoring) async throws -> Int {
        if let notebook = self as? LocalNotebook, let native = store as? OfflineStore {
            return try await Task.detached { try Int(notebook.confirmTransfer(store: native)) }
                .value
        }
        return try self.confirmTransfer(to: store)
    }
}

@MainActor
protocol OfflineStoring {
    var prefersAsyncOffload: Bool { get }
    func draft(entryId: String?) throws -> LocalDraft?
    func saveDraft(draft: LocalDraft) throws
    func removeDraft(entryId: String?) throws
    func enqueue(save: PendingSave) throws
    func enqueueAsync(_ save: PendingSave) async throws
    /// Queues a delete of a saved note, which replaces any queued edit of it and hides it from the cache.
    func enqueueDelete(entryId: String, baseRevision: UInt64?) throws
    func replacePending(requestId: String, save: PendingSave) throws
    func pendingSaves() throws -> [PendingSave]
    func pendingMetadata() throws -> [PendingMetadata]
    func pendingSave(requestId: String) throws -> PendingSave?
    func removePending(requestId: String) throws
    func cachedEntries() throws -> [LogEntry]
    func cacheEntries(entries: [LogEntry]) throws
    /// Updates the cached snapshot with saved notes and deleted note IDs, keeping every other cached note.
    func mergeCachedEntries(saved: [LogEntry], removedIds: [String]) throws
    func discard() throws
}

extension OfflineStoring {
    var prefersAsyncOffload: Bool {
        false
    }

    func pendingMetadata() throws -> [PendingMetadata] {
        try self.pendingSaves().map { PendingMetadata(
            requestId: $0.requestId,
            entryId: $0.entryId,
            title: $0.draft.title,
            isDelete: $0.isDelete,
            hasAudio: $0.audio.clip != nil
        ) }
    }

    func pendingSave(requestId: String) throws -> PendingSave? {
        try self.pendingSaves().first { $0.requestId == requestId }
    }

    func loadSubmission(_ id: String) async throws -> PendingSave? {
        if let store = self as? OfflineStore {
            return try await Task.detached { try store.pendingSave(requestId: id) }.value
        }
        return try self.pendingSave(requestId: id)
    }

    func saveDraftAsync(_ draft: LocalDraft) async throws {
        if let store = self as? OfflineStore {
            try await StoreWriter.shared.run { try store.saveDraft(draft: draft) }
        } else {
            try self.saveDraft(draft: draft)
        }
    }

    func removeDraftAsync(entryID: String?) async throws {
        if let store = self as? OfflineStore {
            try await StoreWriter.shared.run { try store.removeDraft(entryId: entryID) }
        } else {
            try self.removeDraft(entryId: entryID)
        }
    }

    func enqueueAsync(_ save: PendingSave) async throws {
        if let store = self as? OfflineStore {
            try await StoreWriter.shared.run { try store.enqueue(save: save) }
        } else {
            try self.enqueue(save: save)
        }
    }

    func replacePendingAsync(requestID: String, save: PendingSave) async throws {
        if let store = self as? OfflineStore {
            try await StoreWriter.shared.run {
                try store.replacePending(requestId: requestID, save: save)
            }
        } else {
            try self.replacePending(requestId: requestID, save: save)
        }
    }

    /// Saves a draft after the queued writes, so an earlier write cannot replace it.
    func saveDraftInOrder(_ draft: LocalDraft) throws {
        if let store = self as? OfflineStore {
            try StoreWriter.shared.perform { try store.saveDraft(draft: draft) }
        } else {
            try self.saveDraft(draft: draft)
        }
    }

    /// Removes a draft after the queued writes, so an earlier draft write cannot restore it.
    func removeDraftInOrder(entryID: String?) throws {
        if let store = self as? OfflineStore {
            try StoreWriter.shared.perform { try store.removeDraft(entryId: entryID) }
        } else {
            try self.removeDraft(entryId: entryID)
        }
    }

    /// Queues a delete after the queued writes, so an earlier draft write cannot restore the draft it removes.
    func enqueueDeleteInOrder(entryID: String, baseRevision: UInt64?) throws {
        if let store = self as? OfflineStore {
            try StoreWriter.shared.perform {
                try store.enqueueDelete(entryId: entryID, baseRevision: baseRevision)
            }
        } else {
            try self.enqueueDelete(entryId: entryID, baseRevision: baseRevision)
        }
    }

    /// Queues a save after the queued writes, so an earlier draft write cannot restore the draft it removes.
    func enqueueInOrder(_ save: PendingSave) throws {
        if let store = self as? OfflineStore {
            try StoreWriter.shared.perform { try store.enqueue(save: save) }
        } else {
            try self.enqueue(save: save)
        }
    }
}

@MainActor
protocol SyncControlling {
    func snapshot() throws -> SyncSnapshot
    func drain(trigger: SyncTrigger) async -> SyncOutcome
    /// Runs one pass for an operating system background task and says whether to schedule another.
    func backgroundPass() async -> BackgroundSyncResult
    func resolveConflict(
        requestID: String,
        resolution: ConflictResolution,
        serverEntry: LogEntry?,
        reviewedRevision: UInt64?
    ) async throws -> ConflictResolutionOutcome
    func discardFirstPending(requestID: String) async throws -> SyncSnapshot
    func resetBackoff()
}

extension SyncEngine: SyncControlling {
    func resolveConflict(
        requestID: String,
        resolution: ConflictResolution,
        serverEntry: LogEntry?,
        reviewedRevision: UInt64?
    ) async throws -> ConflictResolutionOutcome {
        try await Task.detached {
            try self.resolveConflict(
                requestId: requestID,
                resolution: resolution,
                serverEntry: serverEntry,
                reviewedRevision: reviewedRevision
            )
        }.value
    }

    func discardFirstPending(requestID: String) async throws -> SyncSnapshot {
        try await Task.detached { try self.discardFirstPending(requestId: requestID) }.value
    }
}

extension OfflineStore: OfflineStoring {
    var prefersAsyncOffload: Bool {
        true
    }
}

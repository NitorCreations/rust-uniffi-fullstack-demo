@testable import Fieldlog
import Foundation

/// Test-only sync double mirroring the shared Rust `SyncEngine` contracts for fake-client Swift tests.
@MainActor
final class FakeSyncEngine: SyncControlling {
    private let client: any FieldlogServing
    private let store: any OfflineStoring
    private var conflicts: [String: PendingMetadata] = [:]
    private var confirmedRequestID: String?
    private var retryDelaySecs: UInt64 = 15
    private var lastError: SyncFailureKind?

    init(client: any FieldlogServing, store: any OfflineStoring) {
        self.client = client
        self.store = store
    }

    func snapshot() throws -> SyncSnapshot {
        let pending = try self.store.pendingMetadata()
        return SyncSnapshot(
            pending: pending,
            conflicts: self.currentConflicts(for: pending),
            nextRetryDelaySecs: nil
        )
    }

    func backgroundPass() async -> BackgroundSyncResult {
        guard let pending = try? self.store.pendingMetadata(),
              !pending.isEmpty else { return .done }
        let outcome = await self.drain(trigger: .background)
        switch outcome.failure {
            case .network, .queueStorage:
                return .retryLater(delaySecs: outcome.nextRetryDelaySecs ?? 15)
            default:
                return .done
        }
    }

    func drain(trigger: SyncTrigger) async -> SyncOutcome {
        if trigger == .manual {
            self.lastError = nil
        } else if let lastError, lastError != .network {
            return self.makeOutcome(
                status: .skippedBackoff,
                synced: [],
                photoChanged: [],
                cacheFailed: false,
                needsRefresh: false,
                failure: lastError,
                nextDelay: nil
            )
        }
        guard let rows = try? self.store.pendingMetadata() else {
            return self.finishOutcome(
                failure: .queueStorage,
                synced: [],
                photoChanged: [],
                cacheFailed: false,
                needsRefresh: false
            )
        }
        var synced: [LogEntry] = []
        var deleted: [String] = []
        var photoChanged: [String] = []
        var cacheFailed = false
        var needsRefresh = false
        var unreadable = false
        var failure: SyncFailureKind?

        for row in rows where self.conflicts[row.requestId] == nil {
            if Task.isCancelled {
                break
            }
            guard let save = try? await self.store.loadSubmission(row.requestId) else {
                unreadable = true
                continue
            }
            if self.confirmedRequestID != save.requestId, save.isDelete,
               let entryID = save.entryId
            {
                do {
                    try Task.checkCancellation()
                    do {
                        try await self.client.deleteEntry(id: entryID)
                    } catch let error as FieldlogError where errorKind(error: error) == .missing {
                        // A note that is already gone counts as deleted.
                    }
                    self.confirmedRequestID = save.requestId
                    do {
                        try self.store.mergeCachedEntries(saved: [], removedIds: [entryID])
                    } catch {
                        cacheFailed = true
                    }
                    deleted.append(entryID)
                } catch is CancellationError {
                    break
                } catch FieldlogError.Conflict {
                    self.conflicts[row.requestId] = row
                    needsRefresh = true
                    continue
                } catch {
                    failure = Self.classifyFailure(error, isEdit: true)
                    break
                }
            } else if self.confirmedRequestID != save.requestId {
                do {
                    try Task.checkCancellation()
                    let entry = try await self.send(save)
                    try Task.checkCancellation()
                    self.confirmedRequestID = save.requestId
                    if save.entryId != nil, save.photo != .keep {
                        photoChanged.append(entry.id)
                    }
                    do {
                        var cached = try self.store.cachedEntries()
                        cached.removeAll { $0.id == entry.id }
                        let index = cached.firstIndex { $0.createdAt <= entry.createdAt } ?? cached
                            .endIndex
                        cached.insert(entry, at: index)
                        try self.store.cacheEntries(entries: cached)
                    } catch {
                        cacheFailed = true
                    }
                    synced.append(entry)
                } catch is CancellationError {
                    break
                } catch where Self.needsConflictReview(error, isEdit: save.entryId != nil) {
                    self.conflicts[row.requestId] = row
                    needsRefresh = true
                    continue
                } catch {
                    failure = Self.classifyFailure(error, isEdit: save.entryId != nil)
                    break
                }
            }
            do {
                try self.store.removePending(requestId: save.requestId)
                if self.confirmedRequestID == save.requestId {
                    self.confirmedRequestID = nil
                }
                self.conflicts[save.requestId] = nil
                self.retryDelaySecs = 15
                self.lastError = nil
            } catch {
                failure = .confirmedCleanup
                break
            }
        }
        if failure == nil, unreadable {
            failure = .queueStorage
        }
        return self.finishOutcome(
            failure: failure,
            synced: synced,
            deleted: deleted,
            photoChanged: photoChanged,
            cacheFailed: cacheFailed,
            needsRefresh: needsRefresh
        )
    }

    func resolveConflict(
        requestID: String,
        resolution: ConflictResolution,
        serverEntry: LogEntry?,
        reviewedRevision: UInt64?
    ) async throws -> ConflictResolutionOutcome {
        guard self.conflicts[requestID] != nil else { throw SyncError.NotEligible }
        guard reviewedRevision == serverEntry?.revision else { throw SyncError.StaleReview }
        guard let queued = try await self.store.loadSubmission(requestID) else {
            throw SyncError.NotEligible
        }
        // A delete conflict can only be resolved by keeping the server's note.
        if queued.isDelete, resolution != .keepServer {
            throw SyncError.NotEligible
        }
        let replacement: PendingSave?
        switch resolution {
            case .keepServer:
                replacement = nil
            case let .revise(title, note, useServerLocation, keepServerPhoto, _):
                guard let server = serverEntry, let entryID = queued.entryId,
                      server.id == entryID
                else {
                    throw SyncError.StaleReview
                }
                let draft = EntryDraft(
                    title: title,
                    note: note?.isEmpty == true ? nil : note,
                    location: useServerLocation ? server.location : queued.draft.location,
                    tags: queued.draft.tags
                )
                guard validateDraft(draft: draft).isEmpty else { throw SyncError.InvalidDraft }
                let photo: EntryPhotoEdit = keepServerPhoto ? .keep : queued.photo
                replacement = PendingSave(
                    requestId: newEntryId(),
                    entryId: entryID,
                    draft: draft,
                    photo: photo,
                    audio: .keep,
                    baseRevision: server.revision
                )
            case .saveAsCopy:
                let added = queued.photo.addedPhotos
                let photo: EntryPhotoEdit = added.isEmpty ? .keep : .change(
                    keepPhotoIds: [],
                    add: added
                )
                replacement = PendingSave(
                    requestId: newEntryId(),
                    entryId: nil,
                    draft: queued.draft,
                    photo: photo,
                    audio: .keep,
                    baseRevision: nil
                )
        }
        do {
            if let replacement {
                try await self.store.replacePendingAsync(requestID: requestID, save: replacement)
            } else {
                try self.store.removePending(requestId: requestID)
            }
        } catch {
            throw SyncError.Storage
        }
        self.conflicts[requestID] = nil
        if self.confirmedRequestID == requestID {
            self.confirmedRequestID = nil
        }
        self.retryDelaySecs = 15
        self.lastError = nil
        let pending = try self.store.pendingMetadata()
        return ConflictResolutionOutcome(
            pending: pending,
            conflicts: self.currentConflicts(for: pending),
            replacementRequestId: replacement?.requestId
        )
    }

    func discardFirstPending(requestID: String) async throws -> SyncSnapshot {
        let pending = try self.store.pendingMetadata()
        guard let first = pending.first(where: { self.conflicts[$0.requestId] == nil }),
              first.requestId == requestID
        else {
            throw SyncError.NotEligible
        }
        try self.store.removePending(requestId: requestID)
        if self.confirmedRequestID == requestID {
            self.confirmedRequestID = nil
        }
        self.conflicts[requestID] = nil
        self.retryDelaySecs = 15
        self.lastError = nil
        let updated = try self.store.pendingMetadata()
        return SyncSnapshot(
            pending: updated,
            conflicts: self.currentConflicts(for: updated),
            nextRetryDelaySecs: nil
        )
    }

    func resetBackoff() {
        self.retryDelaySecs = 15
        self.lastError = nil
    }

    private func send(_ save: PendingSave) async throws -> LogEntry {
        if let entryID = save.entryId {
            if let remote = self.client as? any QueuedEditServing {
                return try await remote.updateEntryWithRequest(
                    id: entryID,
                    draft: save.draft,
                    photo: save.photo,
                    audio: save.audio,
                    baseRevision: save.baseRevision,
                    requestId: save.requestId
                )
            }
            return try await self.client.updateEntryWithMedia(
                id: entryID,
                draft: save.draft,
                photo: save.photo,
                audio: save.audio,
                baseRevision: save.baseRevision
            )
        }
        switch save.photo {
            case .keep:
                return try await self.client.saveEntryWithMedia(
                    draft: save.draft,
                    requestId: save.requestId,
                    jpegs: [],
                    audio: nil
                )
            case let .change(keepPhotoIds, add):
                guard keepPhotoIds.isEmpty, !add.isEmpty else {
                    throw FieldlogError
                        .InvalidInput(detail: "Cannot keep or remove photos on create.")
                }
                return try await self.client.saveEntryWithMedia(
                    draft: save.draft,
                    requestId: save.requestId,
                    jpegs: add,
                    audio: nil
                )
        }
    }

    private func finishOutcome(
        failure: SyncFailureKind?,
        synced: [LogEntry],
        deleted: [String] = [],
        photoChanged: [String],
        cacheFailed: Bool,
        needsRefresh: Bool
    ) -> SyncOutcome {
        self.lastError = failure
        let nextDelay: UInt64?
        if failure == .network {
            nextDelay = self.retryDelaySecs
            self.retryDelaySecs = min(self.retryDelaySecs * 2, 120)
        } else {
            self.retryDelaySecs = 15
            nextDelay = nil
        }
        return self.makeOutcome(
            status: .completed,
            synced: synced,
            deleted: deleted,
            photoChanged: photoChanged,
            cacheFailed: cacheFailed,
            needsRefresh: needsRefresh,
            failure: failure,
            nextDelay: nextDelay
        )
    }

    private func makeOutcome(
        status: SyncRunStatus,
        synced: [LogEntry],
        deleted: [String] = [],
        photoChanged: [String],
        cacheFailed: Bool,
        needsRefresh: Bool,
        failure: SyncFailureKind?,
        nextDelay: UInt64?
    ) -> SyncOutcome {
        let pending = try? self.store.pendingMetadata()
        let conflicts = pending.map(self.currentConflicts(for:)) ?? Array(self.conflicts.values)
        return SyncOutcome(
            status: status,
            syncedEntries: synced,
            photoChangedEntryIds: photoChanged,
            deletedEntryIds: deleted,
            cacheFailed: cacheFailed,
            pending: pending,
            conflicts: conflicts,
            needsRefresh: needsRefresh,
            failure: failure,
            nextRetryDelaySecs: nextDelay
        )
    }

    private func currentConflicts(for pending: [PendingMetadata]) -> [PendingMetadata] {
        let ids = Set(pending.map(\.requestId))
        self.conflicts = self.conflicts.filter { ids.contains($0.key) }
        return pending.filter { self.conflicts[$0.requestId] != nil }
    }

    private static func needsConflictReview(_ error: any Error, isEdit: Bool) -> Bool {
        switch error {
            case FieldlogError.Conflict,
                 FieldlogError.Server(status: 410, detail: _, requestId: _): true
            case FieldlogError.Server(status: 404, detail: _, requestId: _): isEdit
            default: false
        }
    }

    private static func classifyFailure(_ error: any Error, isEdit: Bool) -> SyncFailureKind {
        switch error {
            case FieldlogError.Unauthenticated: .unauthenticated
            case FieldlogError.Network, FieldlogError.RetryableServer: .network
            case FieldlogError.InvalidInput,
                 FieldlogError.Server(status: 413, detail: _, requestId: _),
                 FieldlogError.Server(status: 422, detail: _, requestId: _): .rejected
            case FieldlogError.Server(status: 409, detail: _, requestId: _): .requestIdMismatch
            case FieldlogError.Server(status: 404, detail: _, requestId: _)
            where isEdit: .entryMissing
            default: .failed
        }
    }
}

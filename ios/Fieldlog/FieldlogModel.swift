import Foundation
import Network
import Observation
#if canImport(UIKit)
    import UIKit
#endif

@MainActor
@Observable
final class FieldlogModel {
    struct Pending: Equatable {
        let requestID: String
        let entryID: String?
        let title: String
        /// When the save was queued, if its request ID records it.
        let queuedAt: Date?
        /// Whether the save adds at least one new photo.
        let hasPhoto: Bool
        /// Whether the queued item deletes the note instead of saving it.
        let isDelete: Bool
        /// Whether the save adds a new audio clip.
        let hasAudio: Bool

        init(_ row: PendingMetadata) {
            self.requestID = row.requestId
            self.entryID = row.entryId
            self.title = row.title
            self.queuedAt = row.queuedAt
            self.hasPhoto = row.hasPhoto
            self.isDelete = row.isDelete
            self.hasAudio = row.hasAudio
        }

        init(_ save: PendingSave) {
            self.requestID = save.requestId
            self.entryID = save.entryId
            self.title = save.draft.title
            self.queuedAt = nil
            self.hasPhoto = !save.photo.addedPhotos.isEmpty
            self.isDelete = save.isDelete
            self.hasAudio = save.audio.clip != nil
        }
    }

    enum ConflictDecision {
        case keepServer
        case revise(
            title: String,
            note: String?,
            useServerLocation: Bool,
            keepServerPhoto: Bool,
            keepServerAudio: Bool = false,
            revision: UInt64
        )
        case copy
    }

    /// Rejected submissions stay in the durable queue until an explicit resolution replaces them.
    private(set) var conflicts: [String: Pending] = [:]

    private(set) var reviewedRequests: Set<String> = []

    private var hasReplayableSaves: Bool {
        self.pending.contains { self.conflicts[$0.requestID] == nil }
    }

    private enum Mutation {
        case save(EntryDraft, requestID: String, jpegs: [Data], audio: Data?)
        case update(
            id: String,
            draft: EntryDraft,
            photo: EntryPhotoEdit,
            audio: EntryAudioEdit,
            baseRevision: UInt64?
        )
        case delete(id: String)
        case restore(id: String)
    }

    /// A synced note that was just deleted, which the list offers to restore.
    struct DeletedNote: Equatable {
        let id: String
        let title: String
    }

    /// What launch reads from the offline store before the list can show cached notes.
    private struct StoreContents: Sendable {
        let snapshot: SyncSnapshot?
        let pending: [PendingMetadata]
        let entries: [LogEntry]
    }

    private(set) var entries: [LogEntry] = []
    private(set) var hasLoaded = false
    /// True while the native offline store loads its cache and queue off the main actor after launch.
    private(set) var isLoadingStore = false
    private var loadTask: Task<Void, Never>?
    // Each report describes the request behind the error above it, and a new error clears it.
    private(set) var refreshError: FieldlogFailure? { didSet { self.refreshReport = nil } }
    private(set) var refreshReport: ErrorReport?
    private(set) var deleteError: FieldlogFailure? { didSet { self.deleteReport = nil } }
    private(set) var deleteReport: ErrorReport?
    private(set) var deletingID: String?
    private(set) var undoDeletion: DeletedNote?
    private(set) var restoreError: FieldlogFailure? { didSet { self.restoreReport = nil } }
    private(set) var restoreReport: ErrorReport?
    private(set) var syncError: FieldlogFailure? { didSet { self.syncReport = nil } }
    private(set) var syncReport: ErrorReport?
    private(set) var cacheError: FieldlogFailure?
    private(set) var isSyncing = false
    private(set) var pending: [Pending] = []
    private(set) var configurationError: FieldlogFailure?
    var onRejection: (() -> Void)?
    private(set) var requiresSignIn = false
    /// How many local notes reached the account in the last completed sync, until the list shows it.
    private(set) var adoptedNotice: Int?

    private let client: (any FieldlogServing)?
    private let store: (any OfflineStoring)?
    private let syncEngine: (any SyncControlling)?
    private(set) var localNoteCount = 0
    private(set) var hasPendingLocalChanges = false
    private(set) var transferError: FieldlogFailure?
    /// Set only for a verified account connection. The captured store never changes destination.
    typealias OpenNotebook = () throws -> (
        notebook: any LocalNotebooking,
        store: any OfflineStoring
    )
    private let openNotebook: OpenNotebook?
    private var adoptedCount = 0
    private var stopped = false
    private var suspended = false
    private var readToken: UUID?
    private var readTask: Task<Void, Never>?
    private var writeTask: Task<Void, any Error>?
    private var refreshPending = false
    private var photoRevisions: [String: UUID] = [:]
    private var activeSession: UUID?
    private var automaticSync: Task<Void, Never>?
    private var transferRetryTask: Task<Void, Never>?
    private var networkRetryAfter: ContinuousClock.Instant?
    private var pathMonitor: NWPathMonitor?
    private var lastPathSatisfied = false

    var isConfigured: Bool {
        self.client != nil && self.configurationError == nil && !self.stopped
    }

    var hasDeviceNotebookContent: Bool {
        self.localNoteCount > 0 || self.hasPendingLocalChanges || self.transferError != nil
    }

    var usesOfflineStore: Bool {
        self.store != nil
    }

    var isRefreshing: Bool {
        self.readTask != nil || self.isLoadingStore
    }

    private var resolvingConflict = false
    var isMutating: Bool {
        self.writeTask != nil || self.resolvingConflict
    }

    var pendingCount: Int {
        self.pending.count
    }

    /// Rejected accounts never load cached notes or submissions.
    /// An authenticated connection can resume an existing transfer, never start one on launch.
    init(
        client: (any FieldlogServing)?,
        configurationError: FieldlogFailure? = nil,
        store: (any OfflineStoring)? = nil,
        openNotebook: OpenNotebook? = nil,
        syncEngine: (any SyncControlling)? = nil
    ) {
        self.client = client
        self.configurationError = configurationError
        self.store = store
        self.openNotebook = openNotebook
        if let syncEngine {
            self.syncEngine = syncEngine
        } else if let nativeStore = store as? OfflineStore {
            if let remote = client as? FieldlogClient {
                self.syncEngine = SyncEngine(client: remote, store: nativeStore)
            } else if let local = client as? LocalNotebook {
                self.syncEngine = SyncEngine.newLocal(notebook: local, store: nativeStore)
            } else {
                self.syncEngine = nil
            }
        } else {
            self.syncEngine = nil
        }
        guard let store, configurationError == nil else { return }
        if store.prefersAsyncOffload {
            // Reading the native store blocks on file I/O, so launch shows the loading state instead.
            self.isLoadingStore = true
            self.loadTask = Task { await self.loadStore(store) }
        } else {
            self.finishLoad(Result { try Self.readContents(store, syncEngine: self.syncEngine) })
        }
    }

    /// Waits until the offline store's cache and queue have loaded.
    func finishLoading() async {
        await self.loadTask?.value
    }

    func stop() {
        self.stopped = true
        self.automaticSync?.cancel()
        self.writeTask?.cancel()
        self.clearPhotoCache()
        self.suspend()
    }

    func suspend() {
        self.suspended = true
        self.activeSession = nil
        self.refreshPending = false
        self.stopConnectivityMonitor()
        self.transferRetryTask?.cancel()
        self.transferRetryTask = nil
        self.invalidateRead()
        if !self.isSyncing {
            self.writeTask?.cancel()
        }
    }

    func runWhileActive() async {
        await self.finishLoading()
        guard !Task.isCancelled, self.isConfigured else { return }
        self.suspended = false
        let session = UUID()
        self.activeSession = session
        self.startConnectivityMonitor()
        defer {
            if activeSession == session {
                suspend()
            }
        }
        await self.retryLocalTransfer()
        self.startAutomaticSync(onForeground: true)
        if let task = automaticSync {
            // Do not cancel automaticSync when backgrounding.
            // UIBackgroundTask owns its deadline,
            // while stop() cancels it explicitly on sign-out or backend teardown.
            await task.value
        }
        guard !Task.isCancelled, self.activeSession == session else { return }
        await self.refresh()
        while !Task.isCancelled, self.activeSession == session {
            do {
                try await Task.sleep(for: .seconds(15))
            } catch {
                break
            }
            self.startAutomaticSync()
        }
    }

    private func startConnectivityMonitor() {
        guard self.pathMonitor == nil else { return }
        let monitor = NWPathMonitor()
        self.lastPathSatisfied = false
        monitor.pathUpdateHandler = { [weak self] path in
            let satisfied = path.status == .satisfied
            Task { @MainActor [weak self] in
                guard let self, self.activeSession != nil else { return }
                let restored = satisfied && !self.lastPathSatisfied
                self.lastPathSatisfied = satisfied
                if restored, self.hasReplayableSaves {
                    self.networkRetryAfter = nil
                    self.syncEngine?.resetBackoff()
                    self.startAutomaticSync(onForeground: true)
                }
            }
        }
        monitor.start(queue: DispatchQueue(label: "dev.fieldlog.connectivity", qos: .utility))
        self.pathMonitor = monitor
    }

    private func stopConnectivityMonitor() {
        self.pathMonitor?.cancel()
        self.pathMonitor = nil
        self.lastPathSatisfied = false
    }

    func dismissAdoptedNotice() {
        self.adoptedNotice = nil
    }

    /// Stop offering to restore `id`, unless a later deletion replaced the offer.
    func dismissUndoDeletion(id: String) {
        if self.undoDeletion?.id == id {
            self.undoDeletion = nil
        }
    }

    func hasPendingEdit(id: String) -> Bool {
        self.pending.contains { $0.entryID == id }
    }

    /// Whether the user can delete the note now.
    /// A note with a queued edit can still be deleted when the delete can wait in the offline queue.
    func canDelete(id: String) -> Bool {
        self.isConfigured && !self.isMutating && self.deletingID != id
            && (!self.hasPendingEdit(id: id) || self.queuesDeletes)
    }

    /// Notes with a queued delete, which the list hides until the delete is sent or resolved.
    private var pendingDeleteIDs: Set<String> {
        Set(self.pending.compactMap { $0.isDelete ? $0.entryID : nil })
    }

    var prefersAsyncDraftPersistence: Bool {
        self.store?.prefersAsyncOffload == true
    }

    func draft(entryID: String?) throws -> LocalDraft? {
        try self.checkAvailable()
        return try self.store?.draft(entryId: entryID)
    }

    func saveDraft(_ draft: LocalDraft) throws {
        try self.checkAvailable()
        try self.store?.saveDraftInOrder(draft)
    }

    func saveDraftAsync(_ draft: LocalDraft) async throws {
        try self.checkAvailable()
        try await self.store?.saveDraftAsync(draft)
    }

    func removeDraft(entryID: String?) throws {
        try self.checkAvailable()
        try self.store?.removeDraftInOrder(entryID: entryID)
    }

    func removeDraftAsync(entryID: String?) async throws {
        try self.checkAvailable()
        try await self.store?.removeDraftAsync(entryID: entryID)
    }

    func enqueue(_ save: PendingSave) throws {
        let store = try self.validateSubmission(save)
        try store.enqueueInOrder(save)
        self.pending.append(Pending(save))
        self.syncEngine?.resetBackoff()
        self.startAutomaticSync()
    }

    /// Stage the editor's JPEG outside the main actor before reporting a durable save.
    func submit(_ save: PendingSave) async throws {
        let store = try self.validateSubmission(save)
        try await store.enqueueAsync(save)
        // Once the detached enqueue commits on disk, reconcile in-memory state even if the editor task was cancelled,
        // unless this model was stopped or replaced in the meantime.
        guard !self.stopped else { throw CancellationError() }
        guard self.isConfigured else {
            throw self.configurationError ?? FieldlogFailure.notConfigured
        }
        if !self.pending.contains(where: { $0.requestID == save.requestId }) {
            self.pending.append(Pending(save))
        }
        self.syncEngine?.resetBackoff()
        self.startAutomaticSync()
    }

    private func validateSubmission(_ save: PendingSave) throws -> any OfflineStoring {
        try self.checkAvailable()
        guard let store else { throw FieldlogFailure.offlineStorage }
        guard validateDraft(draft: save.draft).isEmpty else { throw FieldlogFailure.invalidDraft }
        if let id = save.entryId {
            guard !self.hasPendingEdit(id: id) else { throw FieldlogFailure.pendingEdit }
            guard self.deletingID != id else { throw FieldlogFailure.busy }
        } else {
            // A new note has no saved photos or clip to keep or remove.
            if case let .change(keepPhotoIds, add) = save.photo,
               !keepPhotoIds.isEmpty || add.isEmpty
            {
                throw FieldlogFailure.invalidDraft
            }
            if case .remove = save.audio {
                throw FieldlogFailure.invalidDraft
            }
        }
        return store
    }

    /// Opens the original queued text and JPEG even after an offline relaunch.
    func pendingSubmission(requestID: String) async throws -> PendingSave? {
        try await self.store?.loadSubmission(requestID)
    }

    var firstUnresolvedPending: Pending? {
        self.pending.first { self.conflicts[$0.requestID] == nil }
    }

    /// Sends queued saves from a background task through the shared core.
    /// A model without a backend or offline queue has nothing to send.
    func backgroundPass() async -> BackgroundSyncResult {
        guard self.isConfigured, let syncEngine else { return .done }
        return await syncEngine.backgroundPass()
    }

    func syncPending(trigger: SyncTrigger = .manual) async {
        await self.finishLoading()
        guard !Task.isCancelled, self.isConfigured, !self.suspended, let syncEngine,
              !self.pending.isEmpty, !self.isSyncing, !self.isMutating else { return }
        self.isSyncing = true
        self.syncError = nil
        defer { isSyncing = false }
        do {
            try await self.performWrite { _ in
                try await self.replay(using: syncEngine, trigger: trigger)
            }
        } catch is CancellationError {
            // An unconfirmed save stays queued with the original payload and key.
        } catch {
            guard !self.stopped, !Task.isCancelled else { return }
            self.syncError = FieldlogFailure(error)
            self.syncReport = ErrorReport(error)
        }
    }

    func resolveConflict(
        requestID: String,
        decision: ConflictDecision
    ) async throws {
        try self.checkAvailable()
        guard !self.isMutating, !self.isSyncing, let syncEngine,
              let conflicted = self.conflicts[requestID] else { throw FieldlogFailure.busy }
        self.resolvingConflict = true
        defer { self.resolvingConflict = false; self.startAutomaticSync() }
        let serverEntry: LogEntry? = conflicted.entryID.flatMap { id in
            self.entries.first { $0.id == id }
        }
        let resolution: ConflictResolution
        let reviewedRevision: UInt64?
        switch decision {
            case .keepServer:
                resolution = .keepServer
                reviewedRevision = serverEntry?.revision
            case let .revise(
                title,
                note,
                useServerLocation,
                keepServerPhoto,
                keepServerAudio,
                revision
            ):
                guard !self.isRefreshing, self.reviewedRequests.contains(requestID),
                      let server = serverEntry, server.revision == revision
                else { throw FieldlogFailure.staleEdit }
                resolution = .revise(
                    title: title,
                    note: note,
                    useServerLocation: useServerLocation,
                    keepServerPhoto: keepServerPhoto,
                    keepServerAudio: keepServerAudio
                )
                reviewedRevision = revision
            case .copy:
                resolution = .saveAsCopy
                reviewedRevision = serverEntry?.revision
        }
        do {
            let outcome = try await syncEngine.resolveConflict(
                requestID: requestID,
                resolution: resolution,
                serverEntry: serverEntry,
                reviewedRevision: reviewedRevision
            )
            try self.checkAvailable()
            self.pending = outcome.pending.map(Pending.init)
            self.conflicts = Dictionary(
                uniqueKeysWithValues: outcome.conflicts.map { ($0.requestId, Pending($0)) }
            )
            self.reviewedRequests.remove(requestID)
            self.syncError = nil
            self.networkRetryAfter = nil
            self.startAutomaticSync()
            if conflicted.isDelete {
                self.refreshAfterDroppedDelete()
            }
        } catch let failure as FieldlogFailure {
            throw failure
        } catch {
            throw FieldlogFailure(error)
        }
    }

    func discardFirstPending(expected: Pending) async throws {
        try self.checkAvailable()
        guard !self.isSyncing, !self.isMutating, self.firstUnresolvedPending == expected,
              let syncEngine
        else {
            // The queue changed or is in use, so the confirmed discard is reported instead of dropped.
            self.syncError = .busy
            throw FieldlogFailure.busy
        }
        do {
            let snapshot = try await syncEngine.discardFirstPending(requestID: expected.requestID)
            try self.checkAvailable()
            self.pending = snapshot.pending.map(Pending.init)
            self.conflicts = Dictionary(
                uniqueKeysWithValues: snapshot.conflicts.map { ($0.requestId, Pending($0)) }
            )
            self.reviewedRequests.remove(expected.requestID)
            self.syncError = nil
            self.networkRetryAfter = nil
            // Released queue space can admit more notes from an already confirmed transfer.
            self.transferRetryTask?.cancel()
            self.transferRetryTask = Task { [weak self] in
                await self?.retryLocalTransfer()
            }
            // Discarding stops retries but cannot undo a write that never returned a response.
            if expected.isDelete {
                self.refreshAfterDroppedDelete()
            }
            if self.pending.isEmpty {
                _ = self.startRefresh()
            } else {
                self.startAutomaticSync()
            }
        } catch {
            let failure = FieldlogFailure(error)
            self.syncError = failure
            throw failure
        }
    }

    /// Shows a note again once its queued delete is dropped, after the current change finishes.
    private func refreshAfterDroppedDelete() {
        Task { [weak self] in
            await self?.refresh()
        }
    }

    func refresh() async {
        await self.finishLoading()
        guard !Task.isCancelled, let task = startRefresh() else { return }
        await withTaskCancellationHandler {
            await task.value
        } onCancel: {
            task.cancel()
        }
    }

    func save(
        draft: EntryDraft,
        requestID: String,
        jpegs: [Data] = [],
        audio: Data? = nil
    ) async throws {
        try await self.perform(.save(draft, requestID: requestID, jpegs: jpegs, audio: audio))
    }

    /// Pass the revision the edit is based on to reject it if the entry changed since, or nil to overwrite.
    func update(
        id: String,
        draft: EntryDraft,
        photo: EntryPhotoEdit = .keep,
        audio: EntryAudioEdit = .keep,
        baseRevision: UInt64? = nil
    ) async throws {
        guard !self.hasPendingEdit(id: id) else { throw FieldlogFailure.pendingEdit }
        try await self.perform(.update(
            id: id,
            draft: draft,
            photo: photo,
            audio: audio,
            baseRevision: baseRevision
        ))
    }

    func loadPhoto(entryID: String, photoID: String) async throws -> Data {
        try self.checkAvailable()
        guard let client else { throw FieldlogFailure.notConfigured }
        do {
            let jpeg = try await client.entryPhoto(entryId: entryID, photoId: photoID)
            try self.checkAvailable()
            return jpeg
        } catch {
            self.recordAuthenticationFailure(error)
            throw error
        }
    }

    /// Downloads a note's clip, or returns it from memory when it played recently.
    /// A replaced clip has a new ID, so a cached clip never goes stale.
    func loadAudio(entryID: String, audioID: String) async throws -> Data {
        if let cached = self.audioCache.object(forKey: audioID as NSString) {
            return cached as Data
        }
        try self.checkAvailable()
        guard let client else { throw FieldlogFailure.notConfigured }
        do {
            let clip = try await client.entryAudio(entryId: entryID, audioId: audioID)
            try self.checkAvailable()
            self.audioCache.setObject(clip as NSData, forKey: audioID as NSString)
            return clip
        } catch {
            self.recordAuthenticationFailure(error)
            throw error
        }
    }

    func photoRevision(for id: String) -> UUID? {
        self.photoRevisions[id]
    }

    private let decodedPhotoCache: NSCache<NSString, PlatformImage> = {
        let cache = NSCache<NSString, PlatformImage>()
        cache.countLimit = 24
        return cache
    }()

    /// Recently played clips, each at most a few hundred kilobytes.
    private let audioCache: NSCache<NSString, NSData> = {
        let cache = NSCache<NSString, NSData>()
        cache.countLimit = 8
        return cache
    }()

    func cachedPhoto(entryID: String, photoID: String) -> PlatformImage? {
        self.decodedPhotoCache.object(forKey: self.photoCacheKey(
            entryID: entryID,
            photoID: photoID
        ))
    }

    func cachePhoto(_ image: PlatformImage, entryID: String, photoID: String) {
        guard !self.stopped else { return }
        self.decodedPhotoCache.setObject(
            image,
            forKey: self.photoCacheKey(entryID: entryID, photoID: photoID)
        )
    }

    private func photoCacheKey(entryID: String, photoID: String) -> NSString {
        let revision = self.photoRevisions[entryID]?.uuidString ?? "0"
        return "\(entryID)#\(photoID)#\(revision)" as NSString
    }

    private func clearPhotoCache() {
        self.decodedPhotoCache.removeAllObjects()
        self.audioCache.removeAllObjects()
    }

    /// Deletes a note on the backend, or queues the delete when the backend cannot be reached
    /// or the note already has a queued edit, which the delete then replaces.
    /// A delete asked for while another write runs is reported as ``FieldlogFailure/busy`` and changes nothing.
    func delete(id: String) async {
        guard self.isConfigured, !self.suspended else { return }
        guard !self.isMutating else {
            self.deleteError = .busy
            return
        }
        let entry = self.entries.first { $0.id == id }
        let title = entry?.title ?? ""
        self.deleteError = nil
        self.undoDeletion = nil
        self.restoreError = nil
        if self.hasPendingEdit(id: id) {
            guard self.queuesDeletes else {
                self.deleteError = .pendingEdit
                return
            }
            self.queueDelete(id: id, revision: entry?.revision)
            return
        }
        self.deletingID = id
        defer { deletingID = nil }
        do {
            try await self.perform(.delete(id: id))
            // Synced notes can come back for a while, and device-only notes are gone.
            if self.client is any QueuedEditServing {
                self.undoDeletion = DeletedNote(id: id, title: title)
            }
        } catch is CancellationError {
            // Obsolete backend work is not a user-facing error.
        } catch {
            guard !self.stopped, !Task.isCancelled else { return }
            if self.queuesDeletes, FieldlogFailure(error) == .network {
                // Nothing reached the backend yet, so there is nothing to restore and no undo offer.
                self.queueDelete(id: id, revision: entry?.revision)
            } else {
                self.deleteError = FieldlogFailure(error)
                self.deleteReport = ErrorReport(error)
            }
        }
    }

    /// The text that asks whether to delete the note `title`.
    /// Only the device-only notebook deletes for good at once, because a synced delete can be undone for a while.
    func deleteConfirmation(title: String) -> String {
        if self.client is any QueuedEditServing {
            return String(localized: "“\(title)” will be deleted.")
        }
        return String(localized: "“\(title)” will be permanently deleted.")
    }

    /// Whether a delete can wait in the offline queue, which only synced account notes can.
    var queuesDeletes: Bool {
        self.store != nil && self.syncEngine != nil && self.client is any QueuedEditServing
    }

    /// Queues the delete, hides the note, and lets automatic sync send it.
    private func queueDelete(id: String, revision: UInt64?) {
        guard let store else { return }
        do {
            try store.enqueueDeleteInOrder(entryID: id, baseRevision: revision)
            self.pending = try store.pendingMetadata().map(Pending.init)
        } catch {
            self.deleteError = FieldlogFailure(error)
            self.deleteReport = ErrorReport(error)
            return
        }
        // The delete replaces a queued edit of the note, including one waiting for review.
        let queued = Set(self.pending.map(\.requestID))
        self.conflicts = self.conflicts.filter { queued.contains($0.key) }
        self.reviewedRequests.formIntersection(queued)
        self.entries.removeAll { $0.id == id }
        self.photoRevisions[id] = nil
        self.syncError = nil
        self.syncEngine?.resetBackoff()
        self.startAutomaticSync()
    }

    /// Restore the note that ``delete(id:)`` just deleted, while the backend still keeps it.
    func undoDelete() async {
        guard let deleted = self.undoDeletion, !self.suspended, !self.isMutating else { return }
        self.undoDeletion = nil
        self.restoreError = nil
        do {
            try await self.perform(.restore(id: deleted.id))
        } catch is CancellationError {
            // Obsolete backend work is not a user-facing error.
        } catch {
            guard !self.stopped, !Task.isCancelled else { return }
            self.restoreError = FieldlogFailure(error)
            self.restoreReport = ErrorReport(error)
        }
    }

    private func checkAvailable() throws {
        try Task.checkCancellation()
        guard !self.stopped else { throw CancellationError() }
        guard self.isConfigured
        else { throw self.configurationError ?? FieldlogFailure.notConfigured }
    }

    private func startAutomaticSync(onForeground: Bool = false) {
        guard self.activeSession != nil, self.automaticSync == nil, self.hasReplayableSaves,
              !self.isMutating, !self.isSyncing,
              self.syncError == nil || self.syncError == .network else { return }
        if !onForeground, let networkRetryAfter, ContinuousClock.now < networkRetryAfter {
            return
        }
        let trigger: SyncTrigger = onForeground ? .foreground : .automatic
        self.automaticSync = Task { [weak self] in
            guard let self else { return }
            #if canImport(UIKit)
                var backgroundTask: UIBackgroundTaskIdentifier = .invalid
                backgroundTask = UIApplication.shared
                    .beginBackgroundTask(withName: "FieldlogSync") { [weak self] in
                        Task { @MainActor [weak self] in
                            self?.automaticSync?.cancel()
                            if backgroundTask != .invalid {
                                UIApplication.shared.endBackgroundTask(backgroundTask)
                                backgroundTask = .invalid
                            }
                        }
                    }
            #endif
            defer {
                self.automaticSync = nil
                #if canImport(UIKit)
                    if backgroundTask != .invalid {
                        UIApplication.shared.endBackgroundTask(backgroundTask)
                        backgroundTask = .invalid
                    }
                #endif
            }
            await self.syncPending(trigger: trigger)
        }
    }

    private func startRefresh() -> Task<Void, Never>? {
        guard self.isConfigured, !self.suspended, let client else { return nil }
        guard !self.isMutating else {
            self.refreshPending = true
            return nil
        }
        self.invalidateRead()
        self.refreshError = nil
        let token = UUID()
        self.readToken = token
        let task = Task {
            defer {
                if readToken == token {
                    readToken = nil
                    readTask = nil
                }
            }
            do {
                try Task.checkCancellation()
                let snapshot = try await client.listEntries()
                guard !Task.isCancelled, self.readToken == token else { return }
                // A note with a queued delete stays hidden until the delete is sent or resolved.
                let deleting = self.pendingDeleteIDs
                self.entries = snapshot.filter { !deleting.contains($0.id) }
                self.reviewedRequests.formUnion(self.conflicts.keys)
                self.hasLoaded = true
                self.cacheConfirmedEntries()
            } catch is CancellationError {
                // A canceled refresh must not replace the list or show an error.
            } catch {
                guard !Task.isCancelled, self.readToken == token else { return }
                self.recordAuthenticationFailure(error)
                self.refreshError = FieldlogFailure(error)
                self.refreshReport = ErrorReport(error)
            }
        }
        self.readTask = task
        return task
    }

    private func invalidateRead() {
        self.readToken = nil
        self.readTask?.cancel()
        self.readTask = nil
    }

    private func perform(_ mutation: Mutation) async throws {
        try await self.performWrite { client in
            let saved = try await self.apply(mutation, using: client)
            // Merge instead of writing the visible list, which may lack notes sync just cached.
            var removed: [String] = []
            if case let .delete(id) = mutation {
                removed.append(id)
            }
            self.mergeCachedEntries(saved: saved.map { [$0] } ?? [], removedIds: removed)
        }
    }

    private func performWrite(_ work: @escaping @MainActor (any FieldlogServing) async throws
        -> Void) async throws
    {
        await self.finishLoading()
        try self.checkAvailable()
        guard !self.suspended else { throw CancellationError() }
        guard let client else { throw FieldlogFailure.notConfigured }
        guard !self.isMutating else { throw FieldlogFailure.busy }

        // Restart interrupted reads only after the write finishes and its confirmed result is applied.
        self.refreshPending = self.isRefreshing
        self.invalidateRead()
        let task = Task {
            try self.checkAvailable()
            try await work(client)
        }
        self.writeTask = task
        defer {
            writeTask = nil
            if refreshPending {
                refreshPending = false
                if !Task.isCancelled {
                    _ = startRefresh()
                }
            }
        }
        do {
            try await withTaskCancellationHandler {
                try await task.value
            } onCancel: {
                task.cancel()
            }
        } catch {
            self.recordAuthenticationFailure(error)
            throw error
        }
    }

    private func recordAuthenticationFailure(_ error: any Error) {
        if FieldlogFailure(error) == .signInRequired {
            self.requiresSignIn = true
            self.onRejection?()
        }
    }

    /// Rechecks device storage and resumes only an existing authorization for this account.
    func retryLocalTransfer() async {
        guard self.isConfigured, let openNotebook, let store else { return }
        do {
            let local = try openNotebook()
            let moved = try await local.notebook.resumeTransferAsync(to: store)
            try self.checkAvailable()
            try self.updateTransfer(local: local, moved: moved)
        } catch {
            self.recordTransferError(error)
        }
        self.startAutomaticSync()
    }

    /// Called only after the user confirms the destination shown in Settings.
    func confirmLocalTransfer() async throws {
        try self.checkAvailable()
        guard let openNotebook, let store else { throw FieldlogFailure.signInRequired }
        do {
            let local = try openNotebook()
            let moved = try await local.notebook.confirmTransferAsync(to: store)
            try self.checkAvailable()
            try self.updateTransfer(local: local, moved: moved)
        } catch {
            self.recordTransferError(error)
            throw error
        }
        self.startAutomaticSync()
    }

    private func loadStore(_ store: any OfflineStoring) async {
        let contents: Result<StoreContents, any Error>
        if let native = store as? OfflineStore {
            let nativeEngine = self.syncEngine as? SyncEngine
            let readsSnapshot = self.syncEngine != nil && nativeEngine == nil
            let snapshot = readsSnapshot ? Result { try self.syncEngine?.snapshot() } :
                .success(nil)
            contents = await Task.detached(priority: .userInitiated) {
                Result {
                    let snapshot = try nativeEngine?.snapshot() ?? snapshot.get()
                    return try StoreContents(
                        snapshot: snapshot,
                        pending: snapshot == nil ? native.pendingMetadata() : [],
                        entries: native.cachedEntries()
                    )
                }
            }.value
        } else {
            contents = Result { try Self.readContents(store, syncEngine: self.syncEngine) }
        }
        self.isLoadingStore = false
        self.loadTask = nil
        guard !self.stopped else { return }
        // A save queued while the store loaded is missing from the queue read before it.
        let queuedMeanwhile = !self.pending.isEmpty
        self.finishLoad(contents)
        if queuedMeanwhile, self.configurationError == nil,
           let current = try? store.pendingMetadata()
        {
            self.pending = current.map(Pending.init)
        }
    }

    private func finishLoad(_ contents: Result<StoreContents, any Error>) {
        do {
            let loaded = try contents.get()
            if let snapshot = loaded.snapshot {
                self.pending = snapshot.pending.map(Pending.init)
                self.conflicts = Dictionary(
                    uniqueKeysWithValues: snapshot.conflicts.map { ($0.requestId, Pending($0)) }
                )
            } else {
                self.pending = loaded.pending.map(Pending.init)
            }
            self.entries = loaded.entries
            // An empty cache is also the store's initial state, not evidence of a successful read.
            self.hasLoaded = !self.entries.isEmpty
        } catch {
            self.configurationError = .offlineStorage
            return
        }
        if let openNotebook = self.openNotebook {
            do { try self.updateTransfer(local: openNotebook(), moved: 0) } catch {
                self.recordTransferError(error)
            }
        }
    }

    private func updateTransfer(
        local: (notebook: any LocalNotebooking, store: any OfflineStoring), moved: Int
    ) throws {
        self.adoptedCount += moved
        self.pending = try self.store?.pendingMetadata().map(Pending.init) ?? []
        self.localNoteCount = try local.notebook.localEntries().count
        self.hasPendingLocalChanges = try !local.store.pendingMetadata().isEmpty
        self.transferError = nil
    }

    private func recordTransferError(_ error: any Error) {
        // A batch can fail after earlier notes were safely queued.
        if let saves = try? self.store?.pendingMetadata() {
            self.pending = saves.map(Pending.init)
        }
        self.transferError = FieldlogFailure(error)
    }

    private static func readContents(
        _ store: any OfflineStoring,
        syncEngine: (any SyncControlling)?
    ) throws -> StoreContents {
        let snapshot = try syncEngine?.snapshot()
        return try StoreContents(
            snapshot: snapshot,
            pending: snapshot == nil ? store.pendingMetadata() : [],
            entries: store.cachedEntries()
        )
    }

    private func replay(using syncEngine: any SyncControlling, trigger: SyncTrigger) async throws {
        var nextTrigger = trigger
        repeat {
            let outcome = await syncEngine.drain(trigger: nextTrigger)
            try self.checkAvailable()
            if outcome.status == .alreadyRunning {
                return
            }
            self.applySyncOutcome(outcome)
            if outcome.failure != nil {
                return
            }
            await self.retryLocalTransfer()
            nextTrigger = .automatic
        } while self.hasReplayableSaves && self.transferError == nil
        if self.adoptedCount > 0 {
            self.adoptedNotice = self.adoptedCount
            self.adoptedCount = 0
        }
    }

    private func applySyncOutcome(_ outcome: SyncOutcome) {
        if outcome.needsRefresh {
            self.refreshPending = true
        }
        self.entries = mergeEntries(
            entries: self.entries,
            saved: outcome.syncedEntries,
            removedIds: outcome.deletedEntryIds
        )
        for id in outcome.deletedEntryIds {
            self.photoRevisions[id] = nil
        }
        for entry in outcome.syncedEntries {
            if entry.photos.isEmpty {
                self.photoRevisions[entry.id] = nil
            }
        }
        for id in outcome.photoChangedEntryIds {
            if self.entries.first(where: { $0.id == id })?.photos.isEmpty == false {
                self.photoRevisions[id] = UUID()
            } else {
                self.photoRevisions[id] = nil
            }
        }
        if outcome.cacheFailed {
            self.cacheError = .offlineStorage
        } else if !outcome.syncedEntries.isEmpty {
            self.cacheError = nil
        }
        if let pendingRows = outcome.pending {
            self.pending = pendingRows.map(Pending.init)
        }
        self.conflicts = Dictionary(
            uniqueKeysWithValues: outcome.conflicts.map { ($0.requestId, Pending($0)) }
        )
        if let failure = outcome.failure {
            if failure == .unauthenticated {
                self.recordAuthenticationFailure(FieldlogError.Unauthenticated)
            }
            self.syncError = FieldlogFailure(failure)
            self.syncReport = outcome.failureReport
        } else {
            self.syncError = nil
        }
        if let delay = outcome.nextRetryDelaySecs {
            self.networkRetryAfter = ContinuousClock.now.advanced(by: .seconds(Int(delay)))
        } else {
            self.networkRetryAfter = nil
        }
    }

    /// Sends one mutation and applies it to the visible list, returning the saved entry, if any.
    private func apply(
        _ mutation: Mutation,
        using client: any FieldlogServing
    ) async throws -> LogEntry? {
        switch mutation {
            case let .save(draft, requestID, jpegs, audio):
                let entry = try await client.saveEntryWithMedia(
                    draft: draft,
                    requestId: requestID,
                    jpegs: jpegs,
                    audio: audio
                )
                try self.checkAvailable()
                self.entries = mergeEntries(entries: self.entries, saved: [entry], removedIds: [])
                return entry
            case let .update(id, draft, photo, audio, baseRevision):
                let entry = try await client.updateEntryWithMedia(
                    id: id,
                    draft: draft,
                    photo: photo,
                    audio: audio,
                    baseRevision: baseRevision
                )
                try self.checkAvailable()
                // Added photos invalidate loaded previews of the note.
                if entry.photos.isEmpty {
                    self.photoRevisions[id] = nil
                } else if !photo.addedPhotos.isEmpty {
                    self.photoRevisions[id] = UUID()
                }
                self.entries = mergeEntries(entries: self.entries, saved: [entry], removedIds: [])
                return entry
            case let .delete(id):
                do {
                    try await client.deleteEntry(id: id)
                } catch let error as FieldlogError where errorKind(error: error) == .missing {
                    // A previous attempt may have succeeded before its response was lost.
                }
                try self.checkAvailable()
                self.photoRevisions[id] = nil
                self.entries.removeAll { $0.id == id }
                try self.store?.removeDraftInOrder(entryID: id)
                return nil
            case let .restore(id):
                guard let remote = client as? any QueuedEditServing else {
                    throw FieldlogFailure.notConfigured
                }
                let entry = try await remote.restoreEntry(id: id)
                try self.checkAvailable()
                self.entries = mergeEntries(entries: self.entries, saved: [entry], removedIds: [])
                return entry
        }
    }

    private func mergeCachedEntries(saved: [LogEntry], removedIds: [String]) {
        do {
            try self.store?.mergeCachedEntries(saved: saved, removedIds: removedIds)
            self.cacheError = nil
        } catch {
            self.cacheError = .offlineStorage
        }
    }

    private func cacheConfirmedEntries() {
        do {
            try self.store?.cacheEntries(entries: self.entries)
            self.cacheError = nil
        } catch {
            self.cacheError = .offlineStorage
        }
    }
}

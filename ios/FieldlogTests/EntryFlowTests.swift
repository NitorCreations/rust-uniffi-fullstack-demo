@testable import Fieldlog
import Foundation
import Observation
import Testing

@Suite(.timeLimit(.minutes(1)))
@MainActor
struct EntryFlowTests {
    @Test func oldSnapshotsCannotUndoConfirmedSaveOrDelete() async throws {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let entry = LogEntry(
            id: "entry",
            title: "First note",
            note: nil,
            createdAt: Date(),
            location: nil,
            photos: []
        )
        client.save = { _, _, _ in entry }
        var reads = client.reads.stream.makeAsyncIterator()

        let beforeSave = Task { await model.refresh() }
        let oldRead = try #require(await reads.next())
        try await model.save(
            draft: EntryDraft(title: entry.title, note: nil, location: nil),
            requestID: "request"
        )
        let afterSave = try #require(await reads.next())
        client.completeRead(oldRead, with: [])
        await beforeSave.value
        #expect(model.entries.map(\.id) == [entry.id])

        client.completeRead(afterSave, with: [entry])
        let beforeDelete = Task { await model.refresh() }
        let oldDeleteRead = try #require(await reads.next())
        await model.delete(id: entry.id)
        let afterDelete = try #require(await reads.next())
        client.completeRead(oldDeleteRead, with: [entry])
        await beforeDelete.value
        #expect(model.entries.isEmpty)
        client.completeRead(afterDelete, with: [])
    }

    @Test func deletedNotesCanBeRestoredUntilTheOfferIsDismissed() async throws {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let entry = LogEntry(
            id: "entry",
            title: "Heron",
            note: nil,
            createdAt: Date(),
            location: nil,
            photos: []
        )
        client.save = { _, _, _ in entry }
        try await model.save(
            draft: EntryDraft(title: entry.title, note: nil, location: nil),
            requestID: "request"
        )

        await model.delete(id: entry.id)
        #expect(model.entries.isEmpty)
        #expect(model.undoDeletion == FieldlogModel.DeletedNote(id: entry.id, title: "Heron"))
        client.restore = { _ in entry }
        await model.undoDelete()
        #expect(model.undoDeletion == nil)
        #expect(model.entries.map(\.id) == [entry.id])

        await model.delete(id: entry.id)
        model.dismissUndoDeletion(id: "another")
        #expect(model.undoDeletion != nil)
        model.dismissUndoDeletion(id: entry.id)
        #expect(model.undoDeletion == nil)
        await model.undoDelete()
        #expect(model.entries.isEmpty)
    }

    @Test func onlyTheDeviceNotebookDeletesPermanently() throws {
        let synced = FieldlogModel(client: ClientFake())
        #expect(synced
            .deleteConfirmation(title: "Heron") ==
            String(localized: "“\("Heron")” will be deleted."))

        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let local = try FieldlogModel(client: LocalNotebook(directory: directory.path))
        #expect(
            local.deleteConfirmation(title: "Heron")
                == String(localized: "“\("Heron")” will be permanently deleted.")
        )
    }

    @Test func aDeleteDuringAnotherWriteIsReportedAndKeepsTheNote() async throws {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let entry = LogEntry(
            id: "entry",
            title: "Heron",
            note: nil,
            createdAt: Date(),
            location: nil,
            photos: []
        )
        client.save = { _, _, _ in entry }
        try await model.save(
            draft: EntryDraft(title: entry.title, note: nil, location: nil),
            requestID: "request"
        )

        let started = AsyncStream<Void>.makeStream()
        let finish = AsyncStream<Void>.makeStream()
        client.save = { _, _, _ in
            started.continuation.yield()
            for await _ in finish.stream {
                break
            }
            return LogEntry(id: "second", title: "Second", note: nil, createdAt: Date(),
                            location: nil, photos: [])
        }
        let saving = Task {
            try await model.save(
                draft: EntryDraft(title: "Second", note: nil, location: nil),
                requestID: "second-request"
            )
        }
        var starts = started.stream.makeAsyncIterator()
        await starts.next()
        #expect(model.isMutating)

        await model.delete(id: entry.id)
        #expect(model.deleteError == .busy)
        #expect(client.deleteRequests.isEmpty)
        #expect(model.entries.contains { $0.id == entry.id })

        finish.continuation.yield()
        try await saving.value
        await model.delete(id: entry.id)
        #expect(model.deleteError == nil)
        #expect(!model.entries.contains { $0.id == entry.id })
    }

    @Test func anUndoAfterTheWindowReportsTheFailure() async throws {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let entry = LogEntry(
            id: "entry",
            title: "Heron",
            note: nil,
            createdAt: Date(),
            location: nil,
            photos: []
        )
        client.save = { _, _, _ in entry }
        try await model.save(
            draft: EntryDraft(title: entry.title, note: nil, location: nil),
            requestID: "request"
        )
        await model.delete(id: entry.id)
        await model.undoDelete()
        #expect(model.restoreError != nil)
        #expect(model.entries.isEmpty)
    }

    @Test func savedNotesTakeTheirPlaceByObservationTime() async throws {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let now = Date()
        let recent = LogEntry(id: "recent", title: "Recent", note: nil,
                              createdAt: now.addingTimeInterval(-60), location: nil,
                              photos: [])
        // Imported later, but observed in the field a day ago.
        let imported = LogEntry(id: "imported", title: "Imported", note: nil, createdAt: now,
                                location: nil, photos: [],
                                observedAt: now.addingTimeInterval(-86400))
        client.save = { _, _, _ in imported }
        var reads = client.reads.stream.makeAsyncIterator()
        let load = Task { await model.refresh() }
        try client.completeRead(#require(await reads.next()), with: [recent])
        await load.value

        try await model.save(
            draft: EntryDraft(title: imported.title, note: nil, location: nil),
            requestID: "request"
        )
        #expect(model.entries.map(\.id) == ["recent", "imported"])
    }

    @Test func oldSnapshotCannotUndoAnEditOrMoveTheEntry() async throws {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let entry = LogEntry(
            id: "entry",
            title: "Original",
            note: "Note",
            createdAt: Date(timeIntervalSince1970: 1),
            location: nil,
            photos: []
        )
        let newer = LogEntry(
            id: "newer",
            title: "Newer",
            note: nil,
            createdAt: Date(timeIntervalSince1970: 2),
            location: nil,
            photos: []
        )
        let updated = LogEntry(
            id: entry.id,
            title: "Updated",
            note: nil,
            createdAt: entry.createdAt,
            location: nil,
            photos: []
        )
        client.update = { _, _, _ in updated }
        var reads = client.reads.stream.makeAsyncIterator()

        let initialLoad = Task { await model.refresh() }
        try client.completeRead(#require(await reads.next()), with: [newer, entry])
        await initialLoad.value

        let beforeEdit = Task { await model.refresh() }
        let staleRead = try #require(await reads.next())
        try await model.update(
            id: entry.id,
            draft: EntryDraft(title: updated.title, note: nil, location: nil)
        )
        let afterEdit = try #require(await reads.next())
        client.completeRead(staleRead, with: [newer, entry])
        await beforeEdit.value
        #expect(model.entries == [newer, updated])
        client.completeRead(afterEdit, with: [newer, updated])
    }

    @Test func editorOpenedForOneAccountNeverSavesToAnother() async {
        let openingClient = ClientFake()
        let opening = FieldlogModel(client: openingClient)
        let nextClient = ClientFake()
        let next = FieldlogModel(client: nextClient)
        let editor = EntryEditorModel(locationProvider: LocationFake(), fieldlog: opening)
        editor.title = "Started before switching"

        #expect(await !editor.save(using: next))
        #expect(editor.saveError == .accountChanged)
        #expect(nextClient.requestIDs.isEmpty)
        #expect(openingClient.requestIDs.isEmpty)
        #expect(editor.title == "Started before switching")
    }

    @Test func editorRetainsDraftAndRetriesOnlyIdenticalPayloadWithSameKey() async {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let provider = LocationFake()
        var key = 0
        let editor = EntryEditorModel(wantsLocation: false, locationProvider: provider) {
            key += 1
            return "key-\(key)"
        }
        let started = AsyncStream<Void>.makeStream()
        var submissions = started.stream.makeAsyncIterator()
        var fail: CheckedContinuation<LogEntry, any Error>?
        client.save = { _, _, _ in
            try await withCheckedThrowingContinuation { continuation in
                fail = continuation
                started.continuation.yield(())
            }
        }
        editor.title = "Trail notes"
        editor.note = "Draft details"
        let first = Task { await editor.save(using: model) }
        _ = await submissions.next()
        #expect(await !editor.save(using: model))
        #expect(client.requestIDs.count == 1)
        fail?.resume(throwing: FieldlogError.Network(detail: "response lost"))
        #expect(await !first.value)
        #expect(editor.saveError == .network)
        #expect(editor.note == "Draft details")

        client.save = { _, _, _ in throw FieldlogError.Network(detail: "offline") }
        #expect(await !editor.save(using: model))
        #expect(client.requestIDs == ["key-1", "key-1"])

        editor.note = "Updated details"
        client.save = { draft, _, jpegs in
            LogEntry(
                id: "saved",
                title: draft.title,
                note: draft.note,
                createdAt: Date(),
                location: draft.location,
                photos: jpegs.isEmpty ? [] : [testPhoto]
            )
        }
        #expect(await editor.save(using: model))
        #expect(client.requestIDs == ["key-1", "key-1", "key-2"])
        #expect(model.entries.first?.note == "Updated details")
    }

    @Test func defaultLocationIntentDoesNotPromptAndDenialDoesNotBlockSave() async {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let provider = LocationFake()
        let editor = EntryEditorModel(wantsLocation: true, locationProvider: provider)
        editor.title = "Without coordinates"
        editor.captureLocationIfAuthorized()
        #expect(editor.wantsLocation)
        #expect(!editor.isWaitingForLocation)
        #expect(provider.captures == 0)

        await self.captureLocation(in: editor)
        guard case .failed(.denied) = editor.locationState else {
            Issue.record("Expected the editor to show denied location access")
            return
        }
        #expect(provider.permissionPromptOptions == [true])
        #expect(await editor.save(using: model))
        #expect(client.drafts.count == 1)
        #expect(client.drafts.first?.location == nil)
    }

    @Test func defaultLocationIntentAutomaticallyCapturesOnceAuthorized() async throws {
        let point = EntryLocation(latitude: 60.1699, longitude: 24.9384)
        let provider = LocationFake(result: .success(CapturedLocation(
            coordinates: point,
            isApproximate: false
        )))
        let editor = EntryEditorModel(wantsLocation: true, locationProvider: provider)
        editor.captureLocationIfAuthorized()
        #expect(!editor.isWaitingForLocation)

        provider.isAuthorized = true
        let optedOutEditor = EntryEditorModel(locationProvider: provider)
        optedOutEditor.captureLocationIfAuthorized()
        #expect(!optedOutEditor.isWaitingForLocation)

        editor.captureLocationIfAuthorized()
        try #require(editor.isWaitingForLocation)
        await self.nextLocationState(in: editor)
        #expect(editor.draft.location == point)
        #expect(provider.permissionPromptOptions == [false])
        editor.captureLocationIfAuthorized()
        #expect(!editor.isWaitingForLocation)
        #expect(provider.captures == 1)
    }

    @Test func stoppingAutomaticLocationCaptureDoesNotRestartIt() {
        let provider = LocationFake()
        provider.isAuthorized = true
        let editor = EntryEditorModel(wantsLocation: true, locationProvider: provider)
        editor.captureLocationIfAuthorized()
        #expect(editor.isWaitingForLocation)
        editor.stopGettingLocation()
        editor.captureLocationIfAuthorized()
        #expect(!editor.isWaitingForLocation)
    }

    @Test func acceptsAnApproximateFixAndLetsTheUserRemoveIt() async {
        let point = EntryLocation(latitude: 60.1699, longitude: 24.9384)
        let provider = LocationFake(result: .success(CapturedLocation(
            coordinates: point,
            isApproximate: true
        )))
        let editor = EntryEditorModel(wantsLocation: true, locationProvider: provider)
        await captureLocation(in: editor)
        guard case let .captured(fix) = editor.locationAttachment else {
            Issue.record("Expected the editor to attach the new fix")
            return
        }
        #expect(fix.isApproximate)
        #expect(editor.draft.location?.latitude == point.latitude)
        #expect(editor.draft.location?.longitude == point.longitude)

        editor.setWantsLocation(false)
        #expect(editor.draft.location == nil)
    }

    @Test func editingKeepsSavedLocationAfterDenialAndPreservesDraftOnSaveFailure() async {
        let point = EntryLocation(latitude: 60.1699, longitude: 24.9384)
        let entry = LogEntry(
            id: "entry",
            title: "Original",
            note: "Original note",
            createdAt: Date(),
            location: point,
            photos: []
        )
        let provider = LocationFake()
        let editor = EntryEditorModel(entry: entry, locationProvider: provider)
        let client = ClientFake()
        let model = FieldlogModel(client: client)

        #expect(editor.title == entry.title)
        #expect(editor.note == entry.note)
        #expect(!editor.hasDraft)
        #expect(provider.captures == 0)
        await self.captureLocation(in: editor)
        guard case .failed(.denied) = editor.locationState else {
            Issue.record("Expected the editor to show denied location access")
            return
        }
        #expect(!editor.hasDraft)
        #expect(editor.draft.location == point)

        editor.title = "Updated"
        editor.note = "Updated note"
        client.update = { _, _, _ in throw FieldlogError.Network(detail: "offline") }
        #expect(await !editor.save(using: model))
        #expect(editor.saveError == .network)
        #expect(editor.hasDraft)
        #expect(editor.title == "Updated")
        #expect(editor.note == "Updated note")
        #expect(editor.draft.location == point)

        client.update = { id, draft, _ in
            LogEntry(
                id: id,
                title: draft.title,
                note: draft.note,
                createdAt: entry.createdAt,
                location: draft.location,
                photos: []
            )
        }
        #expect(await editor.save(using: model))
        #expect(client.updates.map(\.id) == [entry.id, entry.id])
        #expect(client.updates.allSatisfy { $0.draft.location == point })
        #expect(client.requestIDs.isEmpty)
        #expect(model.entries.first?.location == point)
    }

    @Test func editingCanRemoveSavedLocationAndBlankTheNoteWithoutCapturing() async {
        let point = EntryLocation(latitude: 60.1699, longitude: 24.9384)
        let entry = LogEntry(
            id: "entry",
            title: "Original",
            note: "Original note",
            createdAt: Date(),
            location: point,
            photos: []
        )
        let provider = LocationFake()
        let editor = EntryEditorModel(entry: entry, locationProvider: provider)
        let client = ClientFake()
        let model = FieldlogModel(client: client)

        editor.setWantsLocation(false)
        #expect(editor.hasDraft)
        #expect(editor.hasRemovedLocation)
        editor.note = ""
        #expect(await editor.save(using: model))
        #expect(provider.captures == 0)
        #expect(client.updates.count == 1)
        #expect(client.updates.first?.draft.title == entry.title)
        #expect(client.updates.first?.draft.note == nil)
        #expect(client.updates.first?.draft.location == nil)
    }

    @Test func editingReplacesSavedLocationOnlyAfterExplicitCaptureSucceeds() async {
        let point = EntryLocation(latitude: 60.1699, longitude: 24.9384)
        let replacement = EntryLocation(latitude: 61.4981, longitude: 23.7608)
        let entry = LogEntry(
            id: "entry",
            title: "Original",
            note: nil,
            createdAt: Date(),
            location: point,
            photos: []
        )
        let provider = LocationFake(result: .success(CapturedLocation(
            coordinates: replacement,
            isApproximate: false
        )))
        let editor = EntryEditorModel(entry: entry, locationProvider: provider)
        let client = ClientFake()
        let model = FieldlogModel(client: client)

        editor.getLocation()
        editor.cancelCapture()
        #expect(!editor.hasDraft)
        #expect(editor.draft.location == point)
        #expect(provider.captures == 0)

        await self.captureLocation(in: editor)
        #expect(editor.hasDraft)
        #expect(provider.captures == 1)
        #expect(await editor.save(using: model))
        #expect(client.updates.first?.draft.location == replacement)
    }

    @Test func editSendsItsBaseRevisionAndKeepsTheDraftWhenTheEntryChanged() async {
        let entry = LogEntry(
            id: "entry",
            revision: 4,
            title: "Original",
            note: nil,
            createdAt: Date(),
            location: nil,
            photos: []
        )
        let editor = EntryEditorModel(entry: entry, locationProvider: LocationFake())
        let client = ClientFake()
        client.update = { _, _, _ in throw FieldlogError.Conflict(detail: "revision 5") }
        let model = FieldlogModel(client: client)

        editor.title = "Edited here"
        #expect(await !editor.save(using: model))
        #expect(client.baseRevisions == [4])
        #expect(editor.saveError == .staleEdit)
        #expect(editor.title == "Edited here")
    }

    @Test func callsSharedDraftValidationAndRequestIDGenerator() {
        let draft = EntryDraft(title: " ", note: nil, location: nil)
        #expect(validateDraft(draft: draft).contains(.emptyTitle))
        #expect(UUID(uuidString: newEntryId()) != nil)
    }

    @Test func generatedBindingsRoundTripEntryAndLiftAnAsyncError() async throws {
        let timestamp = Date(timeIntervalSince1970: 1_779_000_000.125)
        for point in [nil, EntryLocation(latitude: 60.1699, longitude: 24.9384)] {
            let entry = LogEntry(
                id: newEntryId(),
                title: "Synthetic note",
                note: nil,
                createdAt: timestamp,
                location: point,
                photos: point == nil ? [] : [testPhoto]
            )
            let decoded = try FfiConverterTypeLogEntry_lift(FfiConverterTypeLogEntry_lower(entry))
            #expect(decoded == entry)
        }
        let client = try FieldlogClient(baseUrl: "http://127.0.0.1:9")
        let draft = EntryDraft(
            title: " ",
            note: nil,
            location: EntryLocation(latitude: 60.1699, longitude: 24.9384)
        )
        await #expect(throws: FieldlogError.InvalidInput(detail: "title must not be empty")) {
            try await client.saveEntryWithMedia(
                draft: draft,
                requestId: newEntryId(),
                jpegs: [],
                audio: nil
            )
        }
    }

    @Test func validatesBackendWithoutSendingARequest() throws {
        for invalid in [
            "example.com:8080",
            "https:example.com",
            "file:///tmp",
            "https://example.com/api?key=test",
        ] {
            #expect(throws: FieldlogFailure.invalidBackend) { try makeBackendClient(invalid) }
        }
        _ = try makeBackendClient("https://example.com/api")
    }

    private func captureLocation(in editor: EntryEditorModel) async {
        editor.getLocation()
        await self.nextLocationState(in: editor)
    }

    private func nextLocationState(in editor: EntryEditorModel) async {
        let changes = AsyncStream<Void>.makeStream()
        withObservationTracking {
            _ = editor.locationState
        } onChange: {
            changes.continuation.yield(())
        }
        var states = changes.stream.makeAsyncIterator()
        _ = await states.next()
    }
}

/// The saved photo record of a test note that has a photo.
let testPhoto = EntryPhoto(id: "0198a000-0000-7000-8000-0000000000f1", byteSize: 1024)

/// A second saved photo record for tests of notes with several photos.
let secondPhoto = EntryPhoto(id: "0198a000-0000-7000-8000-0000000000f2", byteSize: 2048)

@MainActor
final class ClientFake: QueuedEditServing {
    let reads = AsyncStream<Int>.makeStream()
    private(set) var listRequests = 0
    private var pendingReads: [Int: CheckedContinuation<[LogEntry], any Error>] = [:]
    private(set) var requestIDs: [String] = []
    private(set) var drafts: [EntryDraft] = []
    /// The new JPEGs of each create request, in request order.
    private(set) var uploadedPhotos: [[Data]] = []
    private(set) var updates: [(id: String, draft: EntryDraft, photo: EntryPhotoEdit)] = []
    /// The new clip of each create request, in request order.
    private(set) var uploadedAudio: [Data?] = []
    /// The clip change of each update request, in request order.
    private(set) var audioEdits: [EntryAudioEdit] = []
    private(set) var baseRevisions: [UInt64?] = []
    private(set) var editRequestIDs: [String] = []

    func updateEntryWithRequest(id: String, draft: EntryDraft, photo: EntryPhotoEdit,
                                audio: EntryAudioEdit, baseRevision: UInt64?,
                                requestId: String) async throws -> LogEntry
    {
        self.editRequestIDs.append(requestId)
        return try await self.updateEntryWithMedia(
            id: id,
            draft: draft,
            photo: photo,
            audio: audio,
            baseRevision: baseRevision
        )
    }

    /// The entry ID of each photo download, in request order.
    private(set) var photoRequests: [String] = []
    /// The photo ID of each photo download, in request order.
    private(set) var requestedPhotoIDs: [String] = []
    var save: (EntryDraft, String, [Data]) async throws -> LogEntry = { draft, _, jpegs in
        LogEntry(
            id: "saved",
            title: draft.title,
            note: draft.note,
            createdAt: Date(),
            location: draft.location,
            photos: jpegs.indices.map { EntryPhoto(id: "new-photo-\($0)", byteSize: 1024) },
            tags: draft.tags
        )
    }

    var update: (String, EntryDraft, EntryPhotoEdit) async throws
        -> LogEntry = { id, draft, photo in
            LogEntry(
                id: id,
                title: draft.title,
                note: draft.note,
                createdAt: Date(),
                location: draft.location,
                photos: photo.photosAfterUpdate,
                tags: draft.tags
            )
        }

    var photo: (String) async throws -> Data = { _ in
        throw FieldlogError.Network(detail: "offline")
    }

    func listEntries() async throws -> [LogEntry] {
        let id = self.listRequests
        self.listRequests += 1
        return try await withCheckedThrowingContinuation { continuation in
            self.pendingReads[id] = continuation
            self.reads.continuation.yield(id)
        }
    }

    func completeRead(_ id: Int, with entries: [LogEntry]) {
        self.pendingReads.removeValue(forKey: id)?.resume(returning: entries)
    }

    func failRead(_ id: Int, with error: any Error) {
        self.pendingReads.removeValue(forKey: id)?.resume(throwing: error)
    }

    func saveEntryWithMedia(draft: EntryDraft, requestId: String,
                            jpegs: [Data], audio: Data?) async throws -> LogEntry
    {
        self.requestIDs.append(requestId)
        self.uploadedAudio.append(audio)
        self.drafts.append(draft)
        self.uploadedPhotos.append(jpegs)
        return try await self.save(draft, requestId, jpegs)
    }

    func updateEntryWithMedia(id: String, draft: EntryDraft, photo: EntryPhotoEdit,
                              audio: EntryAudioEdit,
                              baseRevision: UInt64?) async throws -> LogEntry
    {
        self.updates.append((id, draft, photo))
        self.audioEdits.append(audio)
        self.baseRevisions.append(baseRevision)
        return try await self.update(id, draft, photo)
    }

    func entryPhoto(entryId: String, photoId: String) async throws -> Data {
        self.photoRequests.append(entryId)
        self.requestedPhotoIDs.append(photoId)
        return try await self.photo(entryId)
    }

    /// The clip ID of each audio download, in request order.
    private(set) var requestedAudioIDs: [String] = []
    var audio: (String) async throws -> Data = { _ in
        throw FieldlogError.Network(detail: "offline")
    }

    func entryAudio(entryId _: String, audioId: String) async throws -> Data {
        self.requestedAudioIDs.append(audioId)
        return try await self.audio(audioId)
    }

    var restore: (String) async throws -> LogEntry = { _ in
        throw FieldlogError.Server(status: 404, detail: "Not Found", requestId: nil)
    }

    /// The note ID of each delete request, in request order.
    private(set) var deleteRequests: [String] = []
    var delete: (String) async throws -> Void = { _ in }

    func deleteEntry(id: String) async throws {
        self.deleteRequests.append(id)
        try await self.delete(id)
    }

    func restoreEntry(id: String) async throws -> LogEntry {
        try await self.restore(id)
    }
}

extension EntryPhotoEdit {
    /// The photos a fake update returns: none for `keep`, otherwise the kept IDs and one record per new JPEG.
    var photosAfterUpdate: [EntryPhoto] {
        guard case let .change(keepPhotoIds, add) = self else { return [] }
        return keepPhotoIds.map { EntryPhoto(id: $0, byteSize: 1024) }
            + add.indices.map { EntryPhoto(id: "updated-photo-\($0)", byteSize: 1024) }
    }
}

@MainActor
final class LocationFake: EntryLocationProviding {
    var isAuthorized = false
    private(set) var permissionPromptOptions: [Bool] = []
    private let result: Result<CapturedLocation, LocationFailure>

    var captures: Int {
        self.permissionPromptOptions.count
    }

    init(result: Result<CapturedLocation, LocationFailure> = .failure(.denied)) {
        self.result = result
    }

    func capture(allowPermissionPrompt: Bool) async throws -> CapturedLocation {
        self.permissionPromptOptions.append(allowPermissionPrompt)
        return try self.result.get()
    }
}

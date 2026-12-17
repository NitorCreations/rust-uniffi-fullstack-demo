@testable import Fieldlog
import Foundation
import Synchronization
import Testing

@Suite(.timeLimit(.minutes(1)))
@MainActor
struct OfflineEntryTests {
    @Test func aDraftWriteStartedBeforeASaveFinishesFirst() async throws {
        let writer = StoreWriter()
        let recorder = WriteRecorder()
        let started = AsyncStream<Void>.makeStream()
        var startEvents = started.stream.makeAsyncIterator()
        let slowDraft = Task {
            try await writer.run {
                started.continuation.yield(())
                Thread.sleep(forTimeInterval: 0.1)
                recorder.record("draft")
            }
        }
        _ = await startEvents.next()
        writer.perform { recorder.record("save removes the draft") }
        try await slowDraft.value
        #expect(recorder.writes == ["draft", "save removes the draft"])
    }

    @Test func restoresAndDiscardsDraftsAgainstTheConfirmedCache() throws {
        let point = EntryLocation(latitude: 60.17, longitude: 24.94)
        let entry = LogEntry(
            id: "saved",
            title: "Confirmed",
            note: "Original",
            createdAt: Date(),
            location: point,
            photos: [testPhoto]
        )
        let store = OfflineStoreFake()
        store.cache = [entry]
        let provider = LocationFake()
        let model = FieldlogModel(client: ClientFake(), store: store)
        let editor = EntryEditorModel(entry: entry, locationProvider: provider, fieldlog: model)
        editor.title = "Draft edit"
        editor.note = ""
        editor.setWantsLocation(false)
        editor.removeSavedPhoto(id: testPhoto.id)
        let newEditor = EntryEditorModel(locationProvider: provider, fieldlog: model)
        newEditor.title = "New draft"

        let reopened = FieldlogModel(client: ClientFake(), store: store)
        #expect(reopened.entries == [entry])
        let continued = EntryEditorModel(
            entry: entry,
            locationProvider: provider,
            fieldlog: reopened
        )
        #expect(continued.title == "Draft edit")
        #expect(continued.note.isEmpty)
        #expect(continued.hasRemovedLocation)
        #expect(continued.photoEdit == .change(keepPhotoIds: [], add: []))
        #expect(provider.captures == 0)
        #expect(continued.discardDraft())
        #expect(try reopened.draft(entryID: entry.id) == nil)
        #expect(try reopened.draft(entryID: nil)?.title == "New draft")
        #expect(reopened.entries == [entry])
    }

    @Test func draftsRestoreTheKeptSavedPhotosButNotNewPhotos() async throws {
        let entry = LogEntry(
            id: "saved",
            title: "Confirmed",
            note: "Original",
            createdAt: Date(),
            location: nil,
            photos: [testPhoto, secondPhoto]
        )
        let store = OfflineStoreFake()
        store.cache = [entry]
        let model = FieldlogModel(client: ClientFake(), store: store)

        let adding = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            photoPreparer: PhotoPreparerFake(),
            fieldlog: model
        )
        try await self.importPhoto(Data([9]), in: adding)
        #expect(adding.photoEdit == .change(
            keepPhotoIds: [testPhoto.id, secondPhoto.id],
            add: [Data([9])]
        ))
        // A new JPEG is not stored, so adding photos alone leaves no draft.
        #expect(try model.draft(entryID: entry.id) == nil)

        adding.removeSavedPhoto(id: testPhoto.id)
        #expect(try model.draft(entryID: entry.id)?.keepPhotoIds == [secondPhoto.id])

        let continued = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            fieldlog: model
        )
        #expect(continued.keptPhotoIDs == [secondPhoto.id])
        #expect(continued.addedPhotos.isEmpty)
        #expect(continued.photoEdit == .change(keepPhotoIds: [secondPhoto.id], add: []))
        continued.restoreSavedPhotos()
        #expect(continued.photoEdit == .keep)
        #expect(try model.draft(entryID: entry.id) == nil)

        try model.saveDraft(LocalDraft(
            entryId: entry.id,
            title: entry.title,
            note: entry.note ?? "",
            removeLocation: false,
            keepPhotoIds: [secondPhoto.id, "deleted-on-server"],
            baseRevision: entry.revision
        ))
        let filtered = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            fieldlog: model
        )
        #expect(filtered.keptPhotoIDs == [secondPhoto.id])
    }

    @Test func tagsSurviveClosingAndReopeningTheEditor() throws {
        let entry = LogEntry(
            id: "saved",
            title: "Confirmed",
            note: nil,
            createdAt: Date(),
            location: nil,
            photos: [],
            tags: ["birds", "lake"]
        )
        let store = OfflineStoreFake()
        store.cache = [entry]
        let model = FieldlogModel(client: ClientFake(), store: store)
        let editor = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            fieldlog: model
        )
        editor.removeTag("lake")
        editor.tagInput = "Heron,"
        #expect(try model.draft(entryID: entry.id)?.tags == ["birds", "heron"])
        let newEditor = EntryEditorModel(locationProvider: LocationFake(), fieldlog: model)
        newEditor.addTag("Shore")
        #expect(try model.draft(entryID: nil)?.tags == ["shore"])

        let reopened = FieldlogModel(client: ClientFake(), store: store)
        let continued = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            fieldlog: reopened
        )
        #expect(continued.tags == ["birds", "heron"])
        #expect(continued.hasChangesToDiscard)
        #expect(!continued.hasTransientAttachments)
        let continuedNew = EntryEditorModel(locationProvider: LocationFake(), fieldlog: reopened)
        #expect(continuedNew.tags == ["shore"])

        // Putting the saved tags back matches the note, so the draft goes away.
        continued.removeTag("heron")
        continued.addTag("lake")
        #expect(try reopened.draft(entryID: entry.id) == nil)
    }

    @Test func draftsKeepAClipRemovalAndQueuedSavesCarryTheClipChange() async throws {
        let saved = EntryAudio(
            id: "0198a000-0000-7000-8000-0000000000a1",
            byteSize: 4096,
            durationMs: 4200
        )
        let entry = LogEntry(
            id: "saved",
            title: "Recorded",
            note: nil,
            createdAt: Date(),
            location: nil,
            photos: [],
            audio: saved
        )
        let store = OfflineStoreFake()
        store.cache = [entry]
        let model = self.makeModel(client: ClientFake(), store: store)
        let editor = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            fieldlog: model
        )
        editor.removeAudio()
        #expect(try store.draft(entryId: entry.id)?.removeAudio == true)

        let reopened = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            fieldlog: model
        )
        #expect(reopened.audio == nil)
        #expect(reopened.audioEdit == .remove)
        reopened.restoreSavedAudio()
        #expect(try store.draft(entryId: entry.id) == nil)
        reopened.removeAudio()
        #expect(await reopened.save(using: model))
        #expect(store.saves.map(\.audio) == [.remove])

        // A new note has no saved clip to remove.
        await #expect(throws: FieldlogFailure.invalidDraft) {
            try await model.submit(PendingSave(
                requestId: newEntryId(),
                entryId: nil,
                draft: EntryDraft(title: "New", note: nil, location: nil),
                photo: .keep,
                audio: .remove
            ))
        }

        let clip = try makeClip(seconds: 1)
        let created = EntryEditorModel(
            locationProvider: LocationFake(),
            recorder: RecorderFake(clip: clip),
            fieldlog: model
        )
        created.title = "Recorded offline"
        created.startRecording()
        while created.recordingState == .authorizing || created.recordingState == .idle {
            await Task.yield()
        }
        created.stopRecording()
        while created.isRecording {
            await Task.yield()
        }
        #expect(await created.save(using: model))
        #expect(store.saves.last?.audio == .replace(clip: clip))
        #expect(model.pending.last?.hasAudio == true)
    }

    @Test func durableSaveDismissesBeforeNetworkAndReplaysTheExactPayload() async throws {
        let store = OfflineStoreFake()
        let client = ClientFake()
        let model = self.makeModel(client: client, store: store)
        let editor = EntryEditorModel(locationProvider: LocationFake(), fieldlog: model) {
            "stable-key"
        }
        editor.title = "Offline note"
        editor.note = "Not yet confirmed"
        store.rejectEnqueue = true
        #expect(await !editor.save(using: model))
        #expect(editor.saveError == .offlineStorage)
        #expect(try store.draft(entryId: nil)?.title == "Offline note")
        #expect(model.pendingCount == 0)

        store.rejectEnqueue = false
        #expect(await editor.save(using: model))
        #expect(model.pendingCount == 1)
        #expect(model.entries.isEmpty)
        #expect(try store.draft(entryId: nil) == nil)
        #expect(client.requestIDs.isEmpty)

        client.save = { _, _, _ in throw FieldlogError.Network(detail: "response lost") }
        await model.syncPending()
        #expect(model.syncError == .network)
        #expect(store.saves.map(\.requestId) == ["stable-key"])

        let connected = ClientFake()
        let reopened = self.makeModel(client: connected, store: store)
        await reopened.syncPending()
        #expect(connected.requestIDs == ["stable-key"])
        #expect(connected.drafts == client.drafts)
        #expect(reopened.pendingCount == 0)
        #expect(reopened.entries.first?.note == "Not yet confirmed")
        #expect(store.cache.map(\.id) == reopened.entries.map(\.id))
    }

    @Test func offlineDeleteQueuesAndHidesTheNote() async throws {
        let entry = self.syncedEntry()
        let store = OfflineStoreFake()
        store.cache = [entry]
        let client = ClientFake()
        let model = self.makeModel(client: client, store: store)
        #expect(model.entries == [entry])

        client.delete = { _ in throw FieldlogError.Server(
            status: 500,
            detail: "failed",
            requestId: nil
        ) }
        await model.delete(id: entry.id)
        #expect(model.deleteError == .server)
        #expect(model.entries == [entry])
        #expect(store.saves.isEmpty)

        client.delete = { _ in throw FieldlogError.Network(detail: "offline") }
        await model.delete(id: entry.id)
        #expect(model.deleteError == nil)
        #expect(model.undoDeletion == nil)
        #expect(model.entries.isEmpty)
        #expect(store.cache.isEmpty)
        #expect(store.saves.map(\.isDelete) == [true])
        #expect(store.saves.first?.baseRevision == entry.revision)
        #expect(model.pending.map(\.isDelete) == [true])
        #expect(model.pending.first?.title == entry.title)
        #expect(model.pendingCount == 1)

        // A refresh before the delete is sent keeps the note hidden.
        var reads = client.reads.stream.makeAsyncIterator()
        let refresh = Task { await model.refresh() }
        let read = try #require(await reads.next())
        client.completeRead(read, with: [entry])
        await refresh.value
        #expect(model.entries.isEmpty)
    }

    @Test func deletingANoteWithAQueuedEditLeavesOneDelete() async {
        let entry = self.syncedEntry()
        let store = OfflineStoreFake()
        store.cache = [entry]
        let client = ClientFake()
        let model = self.makeModel(client: client, store: store)
        let editor = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            fieldlog: model
        )
        editor.title = "Queued edit"
        #expect(await editor.save(using: model))
        #expect(model.hasPendingEdit(id: entry.id))
        #expect(model.canDelete(id: entry.id))

        await model.delete(id: entry.id)
        #expect(client.deleteRequests.isEmpty)
        #expect(model.deleteError == nil)
        #expect(store.saves.count == 1)
        #expect(store.saves.first?.isDelete == true)
        #expect(store.saves.first?.baseRevision == entry.revision)
        #expect(model.pending.map(\.isDelete) == [true])
        #expect(model.entries.isEmpty)
    }

    @Test func syncedDeleteRemovesTheNoteFromTheList() async throws {
        let entry = self.syncedEntry()
        let store = OfflineStoreFake()
        try store.enqueueDelete(entryId: entry.id, baseRevision: entry.revision)
        // A cache written before the delete was queued still lists the note.
        store.cache = [entry]
        let client = ClientFake()
        let model = self.makeModel(client: client, store: store)
        #expect(model.entries == [entry])

        await model.syncPending()
        #expect(client.deleteRequests == [entry.id])
        #expect(model.entries.isEmpty)
        #expect(model.pending.isEmpty)
        #expect(store.cache.isEmpty)
        #expect(model.syncError == nil)
    }

    @Test func deleteConflictOffersOnlyKeepingTheNote() async throws {
        let entry = self.syncedEntry()
        let store = OfflineStoreFake()
        try store.enqueueDelete(entryId: entry.id, baseRevision: entry.revision)
        let client = ClientFake()
        client.delete = { _ in throw FieldlogError.Conflict(detail: "changed") }
        let model = self.makeModel(client: client, store: store)

        await model.syncPending()
        let requestID = try #require(model.pending.first?.requestID)
        #expect(model.conflicts[requestID]?.isDelete == true)

        await #expect(throws: (any Error).self) {
            try await model.resolveConflict(requestID: requestID, decision: .copy)
        }
        await #expect(throws: (any Error).self) {
            try await model.resolveConflict(requestID: requestID, decision: .revise(
                title: "Revised",
                note: nil,
                useServerLocation: false,
                keepServerPhoto: false,
                revision: entry.revision
            ))
        }
        #expect(model.conflicts[requestID] != nil)

        var reads = client.reads.stream.makeAsyncIterator()
        try await model.resolveConflict(requestID: requestID, decision: .keepServer)
        #expect(model.pending.isEmpty)
        #expect(model.conflicts.isEmpty)
        // Keeping the note shows it again from the backend.
        // The conflict also asked for a refresh, so every read up to the latest one answers.
        while model.entries.isEmpty, let read = await reads.next() {
            client.completeRead(read, with: [entry])
            await Task.yield()
        }
        #expect(model.entries == [entry])
    }

    @Test func queuedEditCarriesTheChangedObservationTime() async {
        let store = OfflineStoreFake()
        let model = FieldlogModel(client: ClientFake(), store: store)
        let entry = LogEntry(id: "edit", revision: 2, title: "Heron", note: nil,
                             createdAt: Date(timeIntervalSince1970: 1_779_000_000),
                             location: nil, photos: [])
        let corrected = Date(timeIntervalSince1970: 1_778_000_000)
        let editor = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            fieldlog: model
        )
        editor.observedAt = corrected
        #expect(editor.hasTransientAttachments)
        #expect(await editor.save(using: model))
        #expect(store.saves.first?.draft.observedAt == corrected)
        #expect(store.saves.first?.entryId == entry.id)
    }

    @Test func reopenedDraftSubmitsItsOriginatingRevision() async {
        let store = OfflineStoreFake()
        let model = FieldlogModel(client: ClientFake(), store: store)
        var entry = LogEntry(id: "edit", revision: 4, title: "Original", note: nil,
                             createdAt: Date(), location: nil, photos: [])
        let editor = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            fieldlog: model
        )
        editor.title = "My edit"
        entry.revision = 5
        entry.title = "Server edit"
        let reopened = FieldlogModel(client: ClientFake(), store: store)
        let restored = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            fieldlog: reopened
        )
        restored.note = "More work"
        #expect(await restored.save(using: reopened))
        #expect(store.saves.first?.baseRevision == 4)
        #expect(store.saves.first?.draft.title == "My edit")
    }

    @Test(arguments: [
        "copy",
        "revise",
        "keep"
    ]) func resolvesConflictWithoutBlockingLaterCreates(_ choice: String) async throws {
        let store = OfflineStoreFake()
        let client = ClientFake()
        client.update = { _, _, _ in throw FieldlogError.Conflict(detail: "changed") }
        let model = self.makeModel(client: client, store: store)
        let local = EntryDraft(
            title: "My title",
            note: "My note",
            location: EntryLocation(latitude: 14, longitude: 10)
        )
        let submitted = PendingSave(requestId: "conflicted", entryId: "edit", draft: local,
                                    photo: .change(keepPhotoIds: [], add: [Data([1, 2, 3])]),
                                    audio: .keep,
                                    baseRevision: 4)
        try model.enqueue(submitted)
        try model.enqueue(PendingSave(
            requestId: "unrelated",
            entryId: nil,
            draft: local,
            photo: .keep,
            audio: .keep
        ))
        await model.syncPending()
        #expect(client.editRequestIDs == [submitted.requestId])
        #expect(client.baseRevisions == [4])
        #expect(client.requestIDs == ["unrelated"])
        #expect(store.saves == [submitted])
        #expect(model.conflicts[submitted.requestId]?.requestID == submitted.requestId)
        let server = LogEntry(id: "edit", revision: 6, title: "Server title", note: "Server note",
                              createdAt: Date(), location: nil, photos: [testPhoto])
        var reads = client.reads.stream.makeAsyncIterator()
        let refreshID = try #require(await reads.next())
        client.completeRead(refreshID, with: [server])
        while model.isRefreshing {
            await Task.yield()
        }
        #expect(model.reviewedRequests.contains(submitted.requestId))
        switch choice {
            case "keep":
                try await model.resolveConflict(
                    requestID: submitted.requestId,
                    decision: .keepServer
                )
            case "copy":
                store.rejectEnqueue = true
                await #expect(throws: FieldlogFailure.offlineStorage) {
                    try await model.resolveConflict(requestID: submitted.requestId, decision: .copy)
                }
                #expect(store.saves == [submitted])
                store.rejectEnqueue = false
                try await model.resolveConflict(requestID: submitted.requestId, decision: .copy)
            default:
                await #expect(throws: FieldlogFailure.staleEdit) {
                    try await model.resolveConflict(
                        requestID: submitted.requestId,
                        decision: .revise(
                            title: local.title,
                            note: local.note,
                            useServerLocation: false,
                            keepServerPhoto: true,
                            revision: 5
                        )
                    )
                }
                try await model.resolveConflict(
                    requestID: submitted.requestId,
                    decision: .revise(
                        title: local.title,
                        note: local.note,
                        useServerLocation: false,
                        keepServerPhoto: true,
                        revision: 6
                    )
                )
        }
        let reopened = self.makeModel(client: ClientFake(), store: store)
        #expect(reopened.pendingCount == (choice == "keep" ? 0 : 1))
        if choice != "keep" {
            let next = try #require(store.saves.first)
            #expect(next.requestId != submitted.requestId)
            #expect(next.draft == local)
            #expect(next.entryId == (choice == "copy" ? nil : "edit"))
            #expect(next.baseRevision == (choice == "copy" ? nil : 6))
            #expect(next.photo == (choice == "copy" ? submitted.photo : .keep))
        }
    }

    @Test func launchReadsTheNativeStoreOffTheMainActor() async throws {
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let backend = "https://review.example"
        let cached = LogEntry(id: newEntryId(), revision: 1, title: "Cached", note: nil,
                              createdAt: Date(), location: nil, photos: [])
        let queued = PendingSave(requestId: newEntryId(), entryId: nil,
                                 draft: EntryDraft(title: "Queued", note: nil, location: nil),
                                 photo: .keep,
                                 audio: .keep, baseRevision: nil)
        let seed = try OfflineStore(directory: directory.path, backendUrl: backend)
        try seed.cacheEntries(entries: [cached])
        try seed.enqueue(save: queued)

        let model = try FieldlogModel(
            client: ClientFake(),
            store: OfflineStore(directory: directory.path, backendUrl: backend)
        )
        #expect(model.isLoadingStore)
        #expect(model.isRefreshing)
        #expect(model.entries.isEmpty)
        #expect(!model.hasLoaded)

        await model.finishLoading()
        #expect(!model.isLoadingStore)
        #expect(model.entries.map(\.id) == [cached.id])
        #expect(model.hasLoaded)
        #expect(model.pending.map(\.requestID) == [queued.requestId])
    }

    @Test func revisedPhotoSurvivesAnotherConflictAndOfflineRestart() async throws {
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let backend = "https://review.example"
        let store = try OfflineStore(directory: directory.path, backendUrl: backend)
        let client = ClientFake()
        client.update = { _, _, _ in throw FieldlogError.Conflict(detail: "changed again") }
        let model = self.makeModel(client: client, store: store)
        let id = newEntryId()
        let draft = EntryDraft(title: "Local edit", note: nil, location: nil)
        let originalPhoto = EntryPhotoEdit.change(
            keepPhotoIds: [],
            add: [Data([0xFF, 0xD8, 1, 0xFF, 0xD9])]
        )
        let original = PendingSave(requestId: newEntryId(), entryId: id, draft: draft,
                                   photo: originalPhoto,
                                   audio: .keep,
                                   baseRevision: 4)
        try model.enqueue(original)
        var server = LogEntry(id: id, revision: 5, title: "Remote", note: nil,
                              createdAt: Date(), location: nil, photos: [testPhoto])
        var reads = client.reads.stream.makeAsyncIterator()
        await model.syncPending()
        try client.completeRead(#require(await reads.next()), with: [server])
        while model.isRefreshing {
            await Task.yield()
        }
        try await model.resolveConflict(requestID: original.requestId,
                                        decision: .revise(
                                            title: draft.title,
                                            note: draft.note,
                                            useServerLocation: false,
                                            keepServerPhoto: false,
                                            revision: 5
                                        ))
        let revised = try #require(try store.pendingSaves().first)
        #expect(revised.requestId != original.requestId)
        #expect(revised.photo == originalPhoto)
        server.revision = 6
        await model.syncPending()
        #expect(client.editRequestIDs == [original.requestId, revised.requestId])
        #expect(client.baseRevisions == [4, 5])
        try client.completeRead(#require(await reads.next()), with: [server])
        while model.isRefreshing {
            await Task.yield()
        }
        await #expect(throws: FieldlogFailure.staleEdit) {
            try await model.resolveConflict(requestID: revised.requestId,
                                            decision: .revise(
                                                title: draft.title,
                                                note: draft.note,
                                                useServerLocation: false,
                                                keepServerPhoto: false,
                                                revision: 5
                                            ))
        }
        model.stop()
        let reopenedStore = try OfflineStore(directory: directory.path, backendUrl: backend)
        let offline = self.makeModel(client: ClientFake(), store: reopenedStore)
        await offline.finishLoading()
        #expect(try await offline.pendingSubmission(requestID: revised.requestId) == revised)
        #expect(offline.entries.first?.revision == 6)
        #expect(!offline.reviewedRequests.contains(revised.requestId))
    }

    @Test func distinguishesRetryableUploadsFromRejectedPhotos() {
        #expect(FieldlogFailure(FieldlogError.RetryableServer(
            status: 408,
            detail: "stalled",
            requestId: nil
        )) ==
            .network)
        #expect(FieldlogFailure(FieldlogError.Server(
            status: 413,
            detail: "too large",
            requestId: nil
        )) ==
            .invalidDraft)
    }

    @Test func failedHeadBlocksLaterItemsUntilExplicitDiscard() async throws {
        let store = OfflineStoreFake()
        let entry = LogEntry(
            id: "edit-target",
            title: "Confirmed",
            note: nil,
            createdAt: Date(),
            location: nil,
            photos: []
        )
        store.cache = [entry]
        let client = ClientFake()
        let model = self.makeModel(client: client, store: store)
        let draft = EntryDraft(title: "Edited title", note: nil, location: nil)
        try model.enqueue(PendingSave(
            requestId: "edit",
            entryId: entry.id,
            draft: draft,
            photo: .change(keepPhotoIds: [], add: []),
            audio: .keep
        ))
        #expect(throws: FieldlogFailure.pendingEdit) {
            try model.enqueue(PendingSave(
                requestId: "duplicate",
                entryId: entry.id,
                draft: draft,
                photo: .keep,
                audio: .keep
            ))
        }
        try model.enqueue(PendingSave(
            requestId: "create",
            entryId: nil,
            draft: draft,
            photo: .change(keepPhotoIds: [], add: [Data([1, 2, 3])]),
            audio: .keep
        ))
        client.update = { _, _, _ in throw FieldlogError.Server(
            status: 400,
            detail: "rejected",
            requestId: nil
        ) }
        await model.syncPending()
        #expect(model.syncError == .server)
        #expect(client.updates.map(\.id) == [entry.id])
        #expect(client.requestIDs.isEmpty)
        #expect(model.pendingCount == 2)
        let first = try #require(model.pending.first)
        let later = try #require(model.pending.last)
        await #expect(throws: FieldlogFailure.busy) {
            try await model.discardFirstPending(expected: later)
        }
        #expect(model.syncError == .busy)
        try await model.discardFirstPending(expected: first)
        #expect(model.syncError == nil)
        #expect(!model.hasPendingEdit(id: entry.id))
        await model.syncPending()
        #expect(client.requestIDs == ["create"])
        #expect(client.uploadedPhotos == [[Data([1, 2, 3])]])
        #expect(store.saves.isEmpty)
    }

    @Test func failedLocalCleanupDoesNotResendAConfirmedCreate() async throws {
        let store = OfflineStoreFake()
        let client = ClientFake()
        let model = self.makeModel(client: client, store: store)
        let draft = EntryDraft(title: "Confirmed once", note: nil, location: nil)
        try model.enqueue(PendingSave(
            requestId: "confirmed",
            entryId: nil,
            draft: draft,
            photo: .keep,
            audio: .keep
        ))

        store.rejectRemoval = true
        await model.syncPending()
        #expect(model.syncError == .offlineStorage)
        #expect(model.pendingCount == 1)
        #expect(model.entries.first?.title == draft.title)

        store.rejectRemoval = false
        await model.syncPending()
        #expect(client.requestIDs == ["confirmed"])
        #expect(model.pendingCount == 0)
    }

    @Test func nativeStoreReopensQueuedSaveOnlyForItsBackend() throws {
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let point = EntryLocation(latitude: 60.17, longitude: 24.94)
        let draft = LocalDraft(
            entryId: nil,
            title: "Offline",
            note: "Draft",
            removeLocation: false,
            keepPhotoIds: nil,
            baseRevision: nil
        )
        let payload = EntryDraft(title: draft.title, note: draft.note, location: point)
        let requestID = newEntryId()
        do {
            let store = try OfflineStore(
                directory: directory.path,
                backendUrl: "https://first.example/api"
            )
            try store.saveDraft(draft: draft)
            #expect(try store.draft(entryId: nil) == draft)
            try store.enqueue(save: PendingSave(
                requestId: requestID,
                entryId: nil,
                draft: payload,
                photo: .keep,
                audio: .keep
            ))
        }
        let other = try OfflineStore(
            directory: directory.path,
            backendUrl: "https://second.example/api"
        )
        #expect(try other.pendingSaves().isEmpty)
        let reopened = try OfflineStore(
            directory: directory.path,
            backendUrl: "https://FIRST.example:443/api/"
        )
        #expect(try reopened.draft(entryId: nil) == nil)
        let pending = try #require(try reopened.pendingSaves().first)
        #expect(pending.requestId == requestID)
        #expect(pending.draft == payload)
    }

    @Test func activeLifecycleReplaysPersistedWorkBeforeRefreshing() async throws {
        let store = OfflineStoreFake()
        let client = ClientFake()
        let earlier = self.makeModel(client: client, store: store)
        let draft = EntryDraft(title: "On return", note: nil, location: nil)
        try earlier.enqueue(PendingSave(
            requestId: "before-foreground",
            entryId: nil,
            draft: draft,
            photo: .keep,
            audio: .keep
        ))
        earlier.stop()

        let reopened = self.makeModel(client: client, store: store)
        let active = Task { await reopened.runWhileActive() }
        defer { active.cancel() }
        var reads = client.reads.stream.makeAsyncIterator()
        let refresh = try #require(await reads.next())
        #expect(client.requestIDs == ["before-foreground"])
        #expect(reopened.pendingCount == 0)
        #expect(store.cache.first?.title == "On return")
        client.completeRead(refresh, with: reopened.entries)
        active.cancel()
        await active.value
    }

    @Test func suspendingBackgroundsWithoutCancellingInFlightAutomaticSync() async throws {
        let store = OfflineStoreFake()
        let client = ClientFake()
        let model = self.makeModel(client: client, store: store)
        let draft = EntryDraft(title: "In flight", note: nil, location: nil)
        try model.enqueue(PendingSave(
            requestId: "bg-sync",
            entryId: nil,
            draft: draft,
            photo: .keep,
            audio: .keep
        ))
        let active = Task { await model.runWhileActive() }
        // Wait until automaticSync starts and suspends on the client write.
        for _ in 0 ..< 50 where !model.isSyncing {
            await Task.yield()
        }
        model.suspend()
        active.cancel()
        await active.value
        #expect(model.pendingCount == 0)
        #expect(client.requestIDs == ["bg-sync"])
    }

    @Test func persistsConfirmedRefreshAndDeleteAndNeverFallsBackWhenStoreWillNotOpen(
    ) async throws {
        let store = OfflineStoreFake()
        let client = ClientFake()
        let model = self.makeModel(client: client, store: store)
        let entry = LogEntry(
            id: "from-server",
            title: "Snapshot",
            note: nil,
            createdAt: Date(),
            location: nil,
            photos: []
        )
        var reads = client.reads.stream.makeAsyncIterator()
        let refresh = Task { await model.refresh() }
        try client.completeRead(#require(await reads.next()), with: [entry])
        await refresh.value
        #expect(store.cache == [entry])
        // Sync caches a note the visible list has not loaded yet. Deleting must keep it.
        let synced = LogEntry(
            id: "synced",
            title: "Synced elsewhere",
            note: nil,
            createdAt: Date(),
            location: nil,
            photos: []
        )
        try store.mergeCachedEntries(saved: [synced], removedIds: [])
        await model.delete(id: entry.id)
        // Dates cross the core as seconds and nanoseconds, so compare identities, not exact timestamps.
        #expect(store.cache.map(\.id) == [synced.id])

        store.rejectReads = true
        let unavailable = self.makeModel(client: client, store: store)
        #expect(!unavailable.isConfigured)
        #expect(unavailable.configurationError == .offlineStorage)
        await unavailable.refresh()
        #expect(client.listRequests == 1)
    }

    @Test func cancelledSubmitReconcilesCommittedSaveUnlessModelStopped() async throws {
        let store = OfflineStoreFake()
        let client = ClientFake()
        let model = self.makeModel(client: client, store: store)
        store.suspendEnqueue = true

        let committed = PendingSave(
            requestId: "cancelled-but-committed",
            entryId: nil,
            draft: EntryDraft(title: "Saved on background", note: nil, location: nil),
            photo: .keep,
            audio: .keep
        )
        let submitTask = Task { try await model.submit(committed) }
        for _ in 0 ..< 50 where !store.hasSuspendedEnqueue {
            await Task.yield()
        }
        #expect(store.hasSuspendedEnqueue)
        submitTask.cancel()
        store.resumeEnqueue()
        try await submitTask.value
        #expect(model.pendingCount == 1)
        #expect(model.pending.first?.requestID == "cancelled-but-committed")

        let stoppedStore = OfflineStoreFake()
        let stoppedModel = self.makeModel(client: client, store: stoppedStore)
        stoppedStore.suspendEnqueue = true
        let stoppedSave = PendingSave(
            requestId: "stopped-mid-save",
            entryId: nil,
            draft: EntryDraft(title: "After stop", note: nil, location: nil),
            photo: .keep,
            audio: .keep
        )
        let stoppedTask = Task { try await stoppedModel.submit(stoppedSave) }
        for _ in 0 ..< 50 where !stoppedStore.hasSuspendedEnqueue {
            await Task.yield()
        }
        #expect(stoppedStore.hasSuspendedEnqueue)
        stoppedModel.stop()
        stoppedStore.resumeEnqueue()
        await #expect(throws: CancellationError.self) {
            try await stoppedTask.value
        }
        #expect(stoppedModel.pendingCount == 0)
    }

    @Test func backgroundPassesSendQueuedSavesAndAskToRetryWhileOffline() async throws {
        let unconfigured = FieldlogModel(client: nil, configurationError: .notConfigured)
        #expect(await unconfigured.backgroundPass() == .done)

        let store = OfflineStoreFake()
        let offline = ClientFake()
        offline.save = { _, _, _ in throw FieldlogError.Network(detail: "offline") }
        #expect(await self.makeModel(client: offline, store: store).backgroundPass() == .done)

        try store.enqueue(save: PendingSave(
            requestId: "queued",
            entryId: nil,
            draft: EntryDraft(title: "Heron", note: nil, location: nil),
            photo: .keep,
            audio: .keep,
            baseRevision: nil
        ))
        let retry = await self.makeModel(client: offline, store: store).backgroundPass()
        guard case .retryLater = retry else {
            Issue.record("Expected a retry, got \(retry)")
            return
        }

        let connected = ClientFake()
        #expect(await self.makeModel(client: connected, store: store).backgroundPass() == .done)
        #expect(connected.requestIDs == ["queued"])
        #expect(store.saves.isEmpty)
    }

    private func importPhoto(_ jpeg: Data, in editor: EntryEditorModel) async throws {
        editor.importPhoto { .library(jpeg) }
        for _ in 0 ..< 200 where editor.isWorkingOnPhoto {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(!editor.isWorkingOnPhoto)
    }

    private func syncedEntry() -> LogEntry {
        LogEntry(id: "synced", revision: 3, title: "Heron", note: nil,
                 createdAt: Date(timeIntervalSince1970: 1_779_000_000), location: nil, photos: [])
    }

    private func makeModel(client: any FieldlogServing,
                           store: any OfflineStoring) -> FieldlogModel
    {
        FieldlogModel(
            client: client,
            store: store,
            syncEngine: FakeSyncEngine(client: client, store: store)
        )
    }
}

@MainActor
private final class OfflineStoreFake: OfflineStoring {
    var cache: [LogEntry] = []
    var rejectEnqueue = false
    var rejectReads = false
    var rejectRemoval = false
    var suspendEnqueue = false
    private(set) var saves: [PendingSave] = []
    private var drafts: [String?: LocalDraft] = [:]
    private var enqueueContinuation: CheckedContinuation<Void, Never>?

    var hasSuspendedEnqueue: Bool {
        self.enqueueContinuation != nil
    }

    func resumeEnqueue() {
        let continuation = self.enqueueContinuation
        self.enqueueContinuation = nil
        continuation?.resume()
    }

    func draft(entryId: String?) throws -> LocalDraft? {
        self.drafts[entryId]
    }

    func saveDraft(draft: LocalDraft) throws {
        self.drafts[draft.entryId] = draft
    }

    func removeDraft(entryId: String?) throws {
        self.drafts[entryId] = nil
    }

    func enqueue(save: PendingSave) throws {
        guard !self.rejectEnqueue else { throw FieldlogFailure.offlineStorage }
        self.saves.append(save)
        self.drafts[save.entryId] = nil
    }

    func enqueueAsync(_ save: PendingSave) async throws {
        if self.suspendEnqueue {
            await withCheckedContinuation { continuation in
                self.enqueueContinuation = continuation
            }
        }
        try self.enqueue(save: save)
    }

    func enqueueDelete(entryId: String, baseRevision: UInt64?) throws {
        guard !self.rejectEnqueue else { throw FieldlogFailure.offlineStorage }
        guard !self.saves.contains(where: { $0.entryId == entryId && $0.isDelete }) else {
            throw OfflineError.AlreadyPending
        }
        // The delete replaces a queued edit and applies to the revision that edit was based on.
        let replaced = self.saves.first { $0.entryId == entryId }
        let title = self.cache.first { $0.id == entryId }?.title ?? replaced?.draft.title ?? ""
        self.saves.removeAll { $0.entryId == entryId }
        self.drafts[entryId] = nil
        self.cache.removeAll { $0.id == entryId }
        self.saves.append(PendingSave(
            requestId: newEntryId(),
            entryId: entryId,
            draft: EntryDraft(title: title, note: nil, location: nil),
            photo: .keep,
            audio: .keep,
            baseRevision: replaced?.baseRevision ?? baseRevision,
            isDelete: true
        ))
    }

    func replacePending(requestId: String, save: PendingSave) throws {
        guard !self.rejectEnqueue,
              let index = self.saves.firstIndex(where: { $0.requestId == requestId })
        else { throw FieldlogFailure.offlineStorage }
        self.saves[index] = save
    }

    func pendingSaves() throws -> [PendingSave] {
        guard !self.rejectReads else { throw FieldlogFailure.offlineStorage }
        return self.saves
    }

    func removePending(requestId: String) throws {
        guard !self.rejectRemoval else { throw FieldlogFailure.offlineStorage }
        self.saves.removeAll { $0.requestId == requestId }
    }

    func cachedEntries() throws -> [LogEntry] {
        self.cache
    }

    func cacheEntries(entries: [LogEntry]) throws {
        self.cache = entries
    }

    func mergeCachedEntries(saved: [LogEntry], removedIds: [String]) throws {
        self.cache = mergeEntries(entries: self.cache, saved: saved, removedIds: removedIds)
    }

    func discard() throws {
        self.saves.removeAll()
        self.cache.removeAll()
    }
}

private final class WriteRecorder: Sendable {
    private let recorded = Mutex<[String]>([])

    var writes: [String] {
        self.recorded.withLock { $0 }
    }

    func record(_ write: String) {
        self.recorded.withLock { $0.append(write) }
    }
}

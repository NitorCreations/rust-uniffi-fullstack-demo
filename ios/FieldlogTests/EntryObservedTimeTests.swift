@testable import Fieldlog
import Foundation
import Testing

@Suite(.timeLimit(.minutes(1)))
@MainActor
struct EntryObservedTimeTests {
    private let earlier = Date(timeIntervalSince1970: 1_778_000_000)
    private let later = Date(timeIntervalSince1970: 1_779_000_000)

    @Test func untouchedNewNoteLeavesTheTimeToItsRequest() async {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let editor = EntryEditorModel(locationProvider: LocationFake())
        #expect(abs(editor.observedAt.timeIntervalSinceNow) < 60)
        editor.title = "Untouched time"

        #expect(await editor.save(using: model))
        #expect(client.drafts.map(\.observedAt) == [nil])
    }

    @Test func changedNewNoteTimeIsSent() async {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let editor = EntryEditorModel(locationProvider: LocationFake())
        editor.observedAt = self.earlier
        #expect(editor.hasDraft)
        #expect(editor.hasTransientAttachments)
        editor.title = "Seen earlier"

        #expect(await editor.save(using: model))
        #expect(client.drafts.map(\.observedAt) == [self.earlier])
    }

    @Test func timeOutsideTheAllowedRangeIsInvalid() {
        let editor = EntryEditorModel(locationProvider: LocationFake())
        editor.title = "Range"
        editor.observedAt = EntryEditorModel.earliestObservedAt.addingTimeInterval(-86400)
        #expect(validateDraft(draft: editor.draft).contains(.invalidObservedAt))
        editor.observedAt = Date().addingTimeInterval(3600)
        #expect(validateDraft(draft: editor.draft).contains(.invalidObservedAt))
        editor.observedAt = EntryEditorModel.earliestObservedAt
        #expect(validateDraft(draft: editor.draft).isEmpty)
    }

    @Test func editStartsAtTheDisplayTimeAndSendsOnlyAChange() async {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let entry = self.entry("a", observedAt: self.earlier)
        let untouched = EntryEditorModel(entry: entry, locationProvider: LocationFake())
        #expect(untouched.observedAt == displayTime(entry: entry))
        #expect(!untouched.hasDraft)
        untouched.title = "Renamed"
        #expect(await untouched.save(using: model))
        #expect(client.updates.map(\.draft.observedAt) == [nil])

        let changed = EntryEditorModel(entry: entry, locationProvider: LocationFake())
        changed.observedAt = self.later
        #expect(changed.hasDraft)
        #expect(await changed.save(using: model))
        #expect(client.updates.last?.draft.observedAt == self.later)
    }

    @Test func listReordersByTheChangedTime() async throws {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let first = self.entry("first", observedAt: self.earlier)
        let second = self.entry("second", observedAt: self.later.addingTimeInterval(-1000))
        client.save = { draft, _, _ in
            draft.title == first.title ? first : second
        }
        try await model.save(
            draft: EntryDraft(title: first.title, note: nil, location: nil),
            requestID: "1"
        )
        try await model.save(
            draft: EntryDraft(title: second.title, note: nil, location: nil),
            requestID: "2"
        )
        #expect(EntryListQuery().apply(to: model.entries, pendingEntryIDs: []).map(\.id) == [
            "second",
            "first",
        ])

        client.update = { id, draft, _ in
            LogEntry(
                id: id,
                revision: 2,
                title: draft.title,
                note: draft.note,
                createdAt: first.createdAt,
                location: nil,
                photos: [],
                observedAt: draft.observedAt ?? first.observedAt
            )
        }
        let editor = EntryEditorModel(entry: first, locationProvider: LocationFake())
        editor.observedAt = self.later
        #expect(await editor.save(using: model))
        #expect(EntryListQuery().apply(to: model.entries, pendingEntryIDs: []).map(\.id) == [
            "first",
            "second",
        ])
    }

    private func entry(_ id: String, observedAt: Date) -> LogEntry {
        LogEntry(
            id: id,
            revision: 1,
            title: "Note \(id)",
            note: nil,
            createdAt: observedAt,
            location: nil,
            photos: [],
            observedAt: observedAt
        )
    }
}

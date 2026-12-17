@testable import Fieldlog
import Foundation
import Testing

@Suite(.timeLimit(.minutes(1)))
@MainActor
struct EntryTagTests {
    @Test func returnAndCommaAddNormalizedTagsWithoutRepeats() {
        let editor = EntryEditorModel(locationProvider: LocationFake())

        editor.tagInput = "  Birds "
        #expect(editor.addTagInput())
        #expect(editor.tags == ["birds"])
        #expect(editor.tagInput.isEmpty)

        editor.tagInput = "Lake,"
        #expect(editor.tags == ["birds", "lake"])
        #expect(editor.tagInput.isEmpty)

        editor.tagInput = "BIRDS, heron,"
        #expect(editor.tags == ["birds", "lake", "heron"])
        #expect(editor.draft.tags == ["birds", "lake", "heron"])
        #expect(editor.tagIssue == nil)
    }

    @Test func invalidTagStaysInTheInputWithAnIssue() {
        let editor = EntryEditorModel(locationProvider: LocationFake())
        let tooLong = String(repeating: "a", count: EntryEditorModel.maxTagChars + 1)

        editor.tagInput = tooLong
        #expect(!editor.addTagInput())
        #expect(editor.tags.isEmpty)
        #expect(editor.tagInput == tooLong)
        #expect(editor.tagIssue == .invalidTag)

        editor.tagInput = "ok"
        #expect(editor.tagIssue == nil)
        #expect(editor.addTagInput())
        #expect(editor.tags == ["ok"])
    }

    @Test func removingATagAndTheTagLimit() {
        let editor = EntryEditorModel(locationProvider: LocationFake())
        editor.tagInput = (0 ..< EntryEditorModel.maxTags).map { "tag\($0)" }.joined(separator: ",")
        #expect(editor.addTagInput())
        #expect(editor.tags.count == EntryEditorModel.maxTags)
        #expect(!editor.canAddTag)
        editor.title = "Full"
        #expect(validateDraft(draft: editor.draft).isEmpty)

        editor.tagInput = "extra"
        #expect(!editor.addTagInput())
        #expect(editor.tagIssue == .tooManyTags)
        #expect(editor.tags.count == EntryEditorModel.maxTags)
        editor.addTag("another")
        #expect(!editor.tags.contains("another"))

        editor.removeTag("tag0")
        #expect(editor.canAddTag)
        #expect(editor.tagIssue == nil)
        #expect(editor.addTagInput())
        #expect(editor.tags.last == "extra")
        #expect(!editor.tags.contains("tag0"))
    }

    @Test func suggestionsSkipTheNotesTagsAndMatchTheInput() {
        let editor = EntryEditorModel(locationProvider: LocationFake())
        let known = allTags(entries: [
            self.entry("a", tags: ["birds", "lake"]),
            self.entry("b", tags: ["birds", "heron"]),
        ])
        #expect(known.first == "birds")

        editor.addTag("Lake")
        #expect(editor.tags == ["lake"])
        #expect(editor.tagSuggestions(from: known) == ["birds", "heron"])
        editor.tagInput = "HER"
        #expect(editor.tagSuggestions(from: known) == ["heron"])
    }

    @Test func editingStartsWithTheSavedTagsAndSavesTheChangedOnes() async {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let entry = self.entry("saved", tags: ["birds", "lake"])
        let editor = EntryEditorModel(entry: entry, locationProvider: LocationFake())
        #expect(editor.tags == ["birds", "lake"])
        #expect(!editor.hasDraft)

        editor.removeTag("lake")
        #expect(editor.hasDraft)
        editor.tagInput = "Heron"
        #expect(await editor.save(using: model))
        #expect(client.updates.map(\.draft.tags) == [["birds", "heron"]])
    }

    @Test func newNoteSendsItsTagsWithTheSave() async {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        client.save = { draft, _, _ in
            LogEntry(
                id: "new",
                title: draft.title,
                note: draft.note,
                createdAt: Date(),
                location: nil,
                photos: [],
                tags: draft.tags
            )
        }
        let editor = EntryEditorModel(locationProvider: LocationFake())
        editor.title = "Shore walk"
        #expect(editor.hasDraft)
        editor.tagInput = "Shore,"
        #expect(await editor.save(using: model))
        #expect(client.drafts.map(\.tags) == [["shore"]])
        #expect(model.entries.first?.tags == ["shore"])
    }

    @Test func listQueryPassesTheTagToTheCore() {
        let entries = [
            self.entry("a", tags: ["birds"]),
            self.entry("b", tags: ["lake"]),
            self.entry("c", tags: []),
        ]
        var query = EntryListQuery()
        #expect(query.coreQuery.tag == nil)
        #expect(!query.isFiltering)
        #expect(query.apply(to: entries, pendingEntryIDs: []).count == 3)

        query.tag = "lake"
        #expect(query.coreQuery.tag == "lake")
        #expect(query.isFiltering)
        #expect(query.apply(to: entries, pendingEntryIDs: []).map(\.id) == ["b"])

        query.sort = .title
        query.clearFilters()
        #expect(query.tag == nil)
        #expect(query.sort == .title)
        #expect(!query.isFiltering)
    }

    private func entry(_ id: String, tags: [String]) -> LogEntry {
        LogEntry(
            id: id,
            revision: 1,
            title: "Note \(id)",
            note: nil,
            createdAt: Date(timeIntervalSince1970: 1_779_000_000),
            location: nil,
            photos: [],
            tags: tags
        )
    }
}

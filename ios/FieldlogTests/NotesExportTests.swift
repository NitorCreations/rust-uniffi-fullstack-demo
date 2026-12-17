@testable import Fieldlog
import Foundation
import Testing

struct NotesExportTests {
    @Test(arguments: NotesExport.formats)
    func writesTheCoreExportUnderTheCoreFileName(format: ExportFormat) throws {
        let entries = [
            LogEntry(
                id: "0198a000-0000-7000-8000-000000000001",
                revision: 1,
                title: "Heron, at the lake",
                note: "Two \"birds\"",
                createdAt: Date(timeIntervalSince1970: 1_779_000_000),
                location: EntryLocation(latitude: 60.17, longitude: 24.94),
                photos: [],
                tags: ["birds"]
            ),
        ]
        let directory = FileManager.default.temporaryDirectory
            .appending(path: "NotesExportTests-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: directory) }
        let export = NotesExport(entries: entries, format: format)

        let first = try export.writeFile(in: directory)
        let second = try export.writeFile(in: directory)

        #expect(first.lastPathComponent == exportFileName(format: format))
        #expect(first.lastPathComponent.hasPrefix("fieldlog-notes."))
        #expect(first != second)
        let written = try String(contentsOf: first, encoding: .utf8)
        #expect(written == exportEntries(entries: entries, format: format))
        #expect(written.contains("Heron"))
        #expect(export.contentType.conforms(to: .data))
    }
}

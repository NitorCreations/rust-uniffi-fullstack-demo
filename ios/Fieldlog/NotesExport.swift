import Foundation
import SwiftUI
import UniformTypeIdentifiers

/// Notes exported as one file in a format the core writes, for sharing.
/// The file is written only when the share sheet asks for it.
struct NotesExport: Transferable {
    /// Every format the list offers, in menu order.
    static let formats: [ExportFormat] = [.geoJson, .gpx, .csv]

    let entries: [LogEntry]
    let format: ExportFormat

    /// The file name the core picks, such as "fieldlog-notes.gpx".
    var fileName: String {
        exportFileName(format: self.format)
    }

    /// The file's type, from the file name extension or else the core's media type.
    var contentType: UTType {
        Self.contentType(for: self.format)
    }

    /// The menu title for a format.
    static func title(for format: ExportFormat) -> LocalizedStringResource {
        switch format {
            case .geoJson: "GeoJSON for maps"
            case .gpx: "GPX for GPS devices"
            case .csv: "CSV for spreadsheets"
        }
    }

    static func contentType(for format: ExportFormat) -> UTType {
        let fileName = exportFileName(format: format)
        let fileExtension = (fileName as NSString).pathExtension
        return UTType(filenameExtension: fileExtension, conformingTo: .data)
            ?? UTType(mimeType: exportMediaType(format: format), conformingTo: .data)
            ?? .data
    }

    static var transferRepresentation: some TransferRepresentation {
        // A representation has a fixed type, so each format has its own and only the matching one exports.
        FileRepresentation(exportedContentType: self.contentType(for: .geoJson)) { export in
            try SentTransferredFile(export.writeFile())
        }
        .exportingCondition { $0.format == .geoJson }
        .suggestedFileName { $0.fileName }
        FileRepresentation(exportedContentType: self.contentType(for: .gpx)) { export in
            try SentTransferredFile(export.writeFile())
        }
        .exportingCondition { $0.format == .gpx }
        .suggestedFileName { $0.fileName }
        FileRepresentation(exportedContentType: self.contentType(for: .csv)) { export in
            try SentTransferredFile(export.writeFile())
        }
        .exportingCondition { $0.format == .csv }
        .suggestedFileName { $0.fileName }
    }

    /// Writes the core's export text to a file named by the core,
    /// in a new folder inside `directory` so exports never overwrite each other.
    /// Returns the file's URL.
    func writeFile(in directory: URL = FileManager.default.temporaryDirectory) throws -> URL {
        let folder = directory.appending(
            path: "FieldlogExport-\(UUID().uuidString)",
            directoryHint: .isDirectory
        )
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let file = folder.appending(path: self.fileName, directoryHint: .notDirectory)
        try Data(exportEntries(entries: self.entries, format: self.format).utf8)
            .write(to: file, options: .atomic)
        return file
    }
}

/// The list toolbar's Export menu, which shares the loaded notes in the chosen format.
/// On the Mac each format opens the system sharing menu.
struct NotesExportMenu: View {
    let entries: [LogEntry]

    var body: some View {
        Menu("Export", systemImage: "square.and.arrow.up") {
            ForEach(NotesExport.formats, id: \.self) { format in
                let export = NotesExport(entries: self.entries, format: format)
                ShareLink(
                    item: export,
                    preview: SharePreview(export.fileName, image: Image(systemName: "doc"))
                ) {
                    Text(NotesExport.title(for: format))
                }
            }
        }
        .disabled(self.entries.isEmpty)
        .accessibilityIdentifier("exportMenu")
    }
}

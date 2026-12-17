import Foundation

/// The `fieldlog://new` link that opens the new-note editor.
/// The app and its widget extension both compile this file, so the widget and the app agree on the link.
enum QuickEntryLink {
    /// The URL scheme the app registers for quick entry.
    static let scheme = "fieldlog"
    /// The host that asks for a new note.
    static let newEntryHost = "new"

    /// The link that opens the new-note editor.
    static var newEntryURL: URL {
        var components = URLComponents()
        components.scheme = self.scheme
        components.host = self.newEntryHost
        return components.url ?? URL(fileURLWithPath: "/")
    }

    /// Whether `url` asks for a new note, ignoring the case of the scheme and host.
    static func isNewEntry(_ url: URL) -> Bool {
        url.scheme?.lowercased() == self.scheme && url.host()?.lowercased() == self.newEntryHost
    }
}

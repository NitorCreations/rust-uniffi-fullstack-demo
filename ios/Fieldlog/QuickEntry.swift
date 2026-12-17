import AppIntents
import Foundation
import Observation

/// Requests to open the new-note editor from outside the notebook window,
/// such as the `fieldlog://new` link, a widget, a control, or a shortcut.
/// The notebook opens the editor once it can take a new note.
@MainActor
@Observable
final class QuickEntryRouter {
    /// The router the app, its links, and its App Intents share.
    static let shared = QuickEntryRouter()

    /// Whether a new note was requested and its editor is not open yet.
    private(set) var wantsNewEntry = false

    /// Asks the notebook to open the new-note editor.
    func requestNewEntry() {
        self.wantsNewEntry = true
    }

    /// Requests a new note when `url` is the quick entry link.
    /// Returns whether the link was a quick entry link, leaving other links to their own handlers.
    @discardableResult
    func handle(_ url: URL) -> Bool {
        guard QuickEntryLink.isNewEntry(url) else { return false }
        self.requestNewEntry()
        return true
    }

    /// Takes the pending request, returning whether there was one to open.
    func takeNewEntryRequest() -> Bool {
        guard self.wantsNewEntry else { return false }
        self.wantsNewEntry = false
        return true
    }
}

/// Opens the app to the new-note editor from Shortcuts, Siri, or Spotlight.
struct NewEntryIntent: AppIntent {
    static let title: LocalizedStringResource = "New Note"
    static let description = IntentDescription("Opens the editor for a new note.")
    static let openAppWhenRun = true

    @MainActor
    func perform() async throws -> some IntentResult {
        QuickEntryRouter.shared.requestNewEntry()
        return .result()
    }
}

/// The shortcut the app offers without any setup.
struct FieldlogShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: NewEntryIntent(),
            phrases: ["New note in \(.applicationName)"],
            shortTitle: "New Note",
            systemImageName: "square.and.pencil"
        )
    }
}

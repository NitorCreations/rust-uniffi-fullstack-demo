import SwiftUI

/// Actions the focused window offers to the menu bar on Mac and iPad.
/// A `nil` value disables the menu item.
extension FocusedValues {
    @Entry var newEntry: CommandAction?
    @Entry var refreshEntries: CommandAction?
    @Entry var openSettings: CommandAction?
    @Entry var notebookView: Binding<NotebookView>?
}

extension EnvironmentValues {
    /// The Mac window's choice between the notes and the full map, shown as a toolbar picker.
    /// `nil` on iPhone and iPad, where tabs switch between them.
    @Entry var notebookView: Binding<NotebookView>?
    /// Opens the editor for a new entry from the notes and the map.
    /// `nil` while the notebook cannot take a new entry.
    @Entry var newEntry: CommandAction?
}

/// What the notebook window shows: the Mac toolbar picker or the iPhone and iPad tab.
enum NotebookView: String, CaseIterable {
    case notes
    case map

    var title: LocalizedStringKey {
        switch self {
            case .notes: "Notes"
            case .map: "Map"
        }
    }

    var systemImage: String {
        switch self {
            case .notes: "book"
            case .map: "map"
        }
    }

    var shortcut: KeyEquivalent {
        switch self {
            case .notes: "1"
            case .map: "2"
        }
    }
}

extension View {
    /// Puts the Notes and Map picker in place of the navigation title when the window offers one.
    /// The placement that puts it at the window's leading edge differs between a split view's first column
    /// (`.principal`) and a stack that fills the window (`.navigation`).
    func notebookViewPicker(placement: ToolbarItemPlacement) -> some View {
        self.modifier(NotebookViewPickerModifier(placement: placement))
    }
}

/// A menu command's action.
/// Every action compares equal, so menus update only when a command becomes available or unavailable.
/// The views' state lives outside the view values, so an earlier closure still acts on the current state.
struct CommandAction: Equatable {
    let perform: @MainActor () -> Void

    static func == (_: Self, _: Self) -> Bool {
        true
    }
}

/// Menu bar commands for the notebook window.
struct FieldlogCommands: Commands {
    @FocusedValue(\.newEntry) private var newEntry
    @FocusedValue(\.refreshEntries) private var refreshEntries
    @FocusedValue(\.openSettings) private var openSettings
    @FocusedValue(\.notebookView) private var notebookView

    var body: some Commands {
        SidebarCommands()
        InspectorCommands()
        CommandGroup(replacing: .newItem) {
            Button("New Note") { self.newEntry?.perform() }
                .keyboardShortcut("n")
                .disabled(self.newEntry == nil)
        }
        CommandGroup(replacing: .appSettings) {
            Button("Settings…") { self.openSettings?.perform() }
                .keyboardShortcut(",")
                .disabled(self.openSettings == nil)
        }
        CommandGroup(before: .sidebar) {
            if let notebookView {
                ForEach(NotebookView.allCases, id: \.self) { view in
                    Toggle(
                        view.title,
                        isOn: Binding(
                            get: { notebookView.wrappedValue == view },
                            set: { if $0 { notebookView.wrappedValue = view } }
                        )
                    )
                    .keyboardShortcut(view.shortcut)
                }
                Divider()
            }
            Button("Refresh Notes") { self.refreshEntries?.perform() }
                .keyboardShortcut("r")
                .disabled(self.refreshEntries == nil)
            Divider()
        }
    }
}

private struct NotebookViewPickerModifier: ViewModifier {
    @Environment(\.notebookView) private var notebookView
    let placement: ToolbarItemPlacement

    func body(content: Content) -> some View {
        if let notebookView {
            content
                .toolbar(removing: .title)
                .toolbar {
                    ToolbarItem(placement: self.placement) {
                        Picker("View", selection: notebookView) {
                            ForEach(NotebookView.allCases, id: \.self) { view in
                                Label(view.title, systemImage: view.systemImage)
                                    .labelStyle(.titleOnly)
                            }
                        }
                        .pickerStyle(.segmented)
                        .fixedSize()
                        .help("Switch between your notes and the map")
                    }
                }
        } else {
            content
        }
    }
}

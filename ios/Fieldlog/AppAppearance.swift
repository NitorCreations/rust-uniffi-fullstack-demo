import SwiftUI

/// The color theme the user chose in Settings.
/// The raw value is what the user defaults keep, and a missing or unknown one follows the system.
enum AppAppearance: String, CaseIterable {
    case system
    case light
    case dark

    static let storageKey = "appearance"

    var label: LocalizedStringKey {
        switch self {
            case .system: "System"
            case .light: "Light"
            case .dark: "Dark"
        }
    }

    #if os(macOS)
        /// `nil` follows the system.
        var platformAppearance: NSAppearance? {
            switch self {
                case .system: nil
                case .light: NSAppearance(named: .aqua)
                case .dark: NSAppearance(named: .darkAqua)
            }
        }
    #else
        var interfaceStyle: UIUserInterfaceStyle {
            switch self {
                case .system: .unspecified
                case .light: .light
                case .dark: .dark
            }
        }
    #endif

    /// Applies the theme to the windows of the app,
    /// so that sheets, alerts, and maps that are already open follow every change.
    @MainActor
    func apply() {
        #if os(macOS)
            NSApp.appearance = self.platformAppearance
        #else
            for case let scene as UIWindowScene in UIApplication.shared.connectedScenes {
                for window in scene.windows {
                    window.overrideUserInterfaceStyle = self.interfaceStyle
                }
            }
        #endif
    }
}

/// Settings choice between the system, light, and dark theme, applied as soon as it changes.
struct AppearanceSection: View {
    @AppStorage(AppAppearance.storageKey) private var appearance = AppAppearance.system

    var body: some View {
        Section("Appearance") {
            Picker("Theme", selection: self.$appearance) {
                ForEach(AppAppearance.allCases, id: \.self) { choice in
                    Text(choice.label).tag(choice)
                }
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("appearancePicker")
            .onChange(of: self.appearance) { _, appearance in
                appearance.apply()
            }
        }
    }
}

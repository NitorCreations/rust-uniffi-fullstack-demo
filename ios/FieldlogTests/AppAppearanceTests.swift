@testable import Fieldlog
import SwiftUI
import Testing

@MainActor
struct AppAppearanceTests {
    @Test func theChoiceIsStoredAndFollowsTheSystemByDefault() throws {
        let suite = "AppAppearanceTests"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defaults.removePersistentDomain(forName: suite)
        defer { defaults.removePersistentDomain(forName: suite) }

        let storage = { AppStorage(
            wrappedValue: AppAppearance.system,
            AppAppearance.storageKey,
            store: defaults
        ) }
        #expect(storage().wrappedValue == .system)
        storage().wrappedValue = .dark
        #expect(storage().wrappedValue == .dark)
        #expect(defaults.string(forKey: AppAppearance.storageKey) == "dark")
        defaults.set("sepia", forKey: AppAppearance.storageKey)
        #expect(storage().wrappedValue == .system)
    }

    @Test func eachChoiceMapsToItsPlatformTheme() {
        #if os(macOS)
            #expect(AppAppearance.system.platformAppearance == nil)
            #expect(AppAppearance.light.platformAppearance?.name == .aqua)
            #expect(AppAppearance.dark.platformAppearance?.name == .darkAqua)
        #else
            #expect(AppAppearance.system.interfaceStyle == .unspecified)
            #expect(AppAppearance.light.interfaceStyle == .light)
            #expect(AppAppearance.dark.interfaceStyle == .dark)
        #endif
    }
}

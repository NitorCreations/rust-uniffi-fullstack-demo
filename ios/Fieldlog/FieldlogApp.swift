import Foundation
import SwiftUI

enum AppIdentity {
    static let displayName = Bundle.main
        .object(forInfoDictionaryKey: "CFBundleDisplayName") as? String
        ?? Bundle.main.object(forInfoDictionaryKey: "CFBundleName") as? String ?? "Notebook"
}

#if DEBUG
    private func backendBaseURL() -> String? {
        if let url = Bundle.main.object(forInfoDictionaryKey: "FieldlogAPIBaseURL") as? String,
           !url.isEmpty
        {
            return url
        }

        // The simulator and the Mac app reach a backend on this Mac directly.
        #if targetEnvironment(simulator) || os(macOS)
            return "http://localhost:8080"
        #else
            return nil
        #endif
    }

#endif

/// Where the app keeps its settings, offline data, and sign-in secrets.
@MainActor
private struct LaunchEnvironment {
    let defaults: UserDefaults
    let defaultURL: String?
    let defaultIssuer: String?
    let offlineDirectory: URL?
    let makeTransport: AccountServices.MakeTransport

    static func current() -> Self {
        #if DEBUG
            if ProcessInfo.processInfo.arguments.contains("-FieldlogUITesting") {
                return self.uiTesting(ProcessInfo.processInfo.environment)
            }
            return Self(
                defaults: .standard,
                defaultURL: backendBaseURL(),
                defaultIssuer: nativeIssuer(),
                offlineDirectory: nil,
                makeTransport: { try AccountTransport() }
            )
        #else
            return Self(
                defaults: .standard,
                defaultURL: nil,
                defaultIssuer: nil,
                offlineDirectory: nil,
                makeTransport: { try AccountTransport() }
            )
        #endif
    }

    #if DEBUG
        /// Isolates UI tests from the user's settings, offline data, and Keychain sign-in.
        /// Uses a dedicated defaults suite, temporary offline directory, and Keychain service,
        /// and clears them on launch unless `FIELDLOG_UI_TEST_KEEP_STATE` is `1`.
        /// The app starts without a backend
        /// unless the `FIELDLOG_UI_TEST_BACKEND_URL` environment value provides a default,
        /// and `FIELDLOG_UI_TEST_ISSUER` sets the default identity issuer.
        /// `FIELDLOG_UI_TEST_START` set to `account` or `local` skips the welcome screen.
        /// Set `FIELDLOG_UI_TEST_TLS_ORIGIN` and `FIELDLOG_UI_TEST_TLS_ROOT_PEM` to trust a development CA.
        /// The CA applies only to that origin, and the caches configuration is never read.
        private static func uiTesting(_ environment: [String: String]) -> Self {
            let suite = "dev.fieldlog.app.ui-testing"
            let authService = "dev.fieldlog.app.ui-testing.auth"
            guard let defaults = UserDefaults(suiteName: suite) else {
                fatalError("Could not open the UI testing defaults suite.")
            }
            let directory = FileManager.default.temporaryDirectory
                .appending(path: "FieldlogUITesting", directoryHint: .isDirectory)
            if environment["FIELDLOG_UI_TEST_KEEP_STATE"] != "1" {
                defaults.removePersistentDomain(forName: suite)
                try? FileManager.default.removeItem(at: directory)
                do {
                    try IOSAuthPlatform(service: authService).clearAllSecrets()
                } catch {
                    fatalError("Could not clear the UI testing Keychain service.")
                }
            }
            if environment["FIELDLOG_UI_TEST_LOCATED_NOTE"] == "1" {
                do {
                    let notebook = try LocalNotebook(directory: directory.path)
                    _ = try notebook.saveEntryWithMedia(
                        draft: EntryDraft(
                            title: "Havainto / Observation", note: "Literal 60.123456",
                            location: EntryLocation(latitude: 60.123456, longitude: 24.987654),
                            observedAt: Date(timeIntervalSince1970: 1_753_376_880)
                        ),
                        requestId: "01984660-a000-7000-8000-000000000001", jpegs: [],
                        audio: nil
                    )
                } catch { fatalError("Could not seed the isolated UI test notebook: \(error)") }
            }
            var development: DevelopmentTls?
            if let origin = environment["FIELDLOG_UI_TEST_TLS_ORIGIN"], !origin.isEmpty,
               let pem = environment["FIELDLOG_UI_TEST_TLS_ROOT_PEM"], !pem.isEmpty
            {
                development = DevelopmentTls(origin: origin, rootPem: Data(pem.utf8))
            }
            if let start = environment["FIELDLOG_UI_TEST_START"].flatMap(AccountStart.init) {
                defaults.set(start.rawValue, forKey: FieldlogAccount.startKey)
            }
            let url = environment["FIELDLOG_UI_TEST_BACKEND_URL"]
            let issuer = environment["FIELDLOG_UI_TEST_ISSUER"]
            return Self(
                defaults: defaults,
                defaultURL: url?.isEmpty == false ? url : nil,
                defaultIssuer: issuer?.isEmpty == false ? issuer : nil,
                offlineDirectory: directory,
                makeTransport: { [development] in
                    AccountTransport(development: development, authService: authService)
                }
            )
        }
    #endif
}

@MainActor
private func makeAccount(_ environment: LaunchEnvironment) -> FieldlogAccount {
    let services = AccountServices.live(
        offlineDirectory: environment.offlineDirectory,
        makeTransport: environment.makeTransport
    )
    #if DEBUG
        return FieldlogAccount(
            defaultURL: environment.defaultURL,
            defaultIssuer: environment.defaultIssuer,
            defaults: environment.defaults,
            services: services
        )
    #else
        do {
            return try FieldlogAccount(
                defaultURL: nil,
                defaults: environment.defaults,
                services: services,
                deployment: .release(releaseConfiguration())
            )
        } catch {
            return FieldlogAccount(
                defaultURL: nil,
                defaults: environment.defaults,
                services: services,
                deployment: .invalidRelease
            )
        }
    #endif
}

#if os(iOS)
    /// Covers the entire UIKit window, including sheets, before the app switcher captures it.
    @MainActor
    private final class PrivacyCover: NSObject, UIApplicationDelegate {
        private var covers: [UIView] = []

        func application(
            _: UIApplication,
            didFinishLaunchingWithOptions _: [UIApplication.LaunchOptionsKey: Any]? = nil
        ) -> Bool {
            NotificationCenter.default.addObserver(
                self,
                selector: #selector(self.cover),
                name: UIScene.willDeactivateNotification,
                object: nil
            )
            NotificationCenter.default.addObserver(
                self,
                selector: #selector(self.uncover),
                name: UIScene.didActivateNotification,
                object: nil
            )
            return true
        }

        @objc private func cover(_ notification: Notification) {
            guard let scene = notification.object as? UIWindowScene else { return }
            for window in scene.windows
                where !self.covers.contains(where: { $0.superview === window })
            {
                let view = UIView(frame: window.bounds)
                view.backgroundColor = UIColor(named: "LaunchBackground") ?? .systemBackground
                view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
                let symbol = UIImageView(
                    image: UIImage(
                        systemName: "book.pages.fill",
                        withConfiguration: UIImage.SymbolConfiguration(
                            pointSize: 44,
                            weight: .semibold
                        )
                    )
                )
                symbol.tintColor = UIColor(named: "AccentColor") ?? .tintColor
                symbol.translatesAutoresizingMaskIntoConstraints = false
                view.addSubview(symbol)
                NSLayoutConstraint.activate([
                    symbol.centerXAnchor.constraint(equalTo: view.centerXAnchor),
                    symbol.centerYAnchor.constraint(equalTo: view.centerYAnchor),
                ])
                window.addSubview(view)
                self.covers.append(view)
            }
        }

        @objc private func uncover(_ notification: Notification) {
            guard let scene = notification.object as? UIWindowScene else { return }
            self.covers.removeAll { view in
                guard view.window?.windowScene === scene else { return false }
                view.removeFromSuperview()
                return true
            }
        }
    }
#endif

@main
struct FieldlogApp: App {
    #if os(iOS)
        @UIApplicationDelegateAdaptor(PrivacyCover.self) private var privacyCover
    #endif
    private let environment: LaunchEnvironment
    @State private var account: FieldlogAccount

    init() {
        let environment = LaunchEnvironment.current()
        self.environment = environment
        let account = makeAccount(environment)
        self._account = State(initialValue: account)
        #if os(iOS)
            BackgroundSync.register(account: account)
        #endif
    }

    var body: some Scene {
        #if os(macOS)
            // One notebook window, so a second window never runs a second sync loop.
            Window(AppIdentity.displayName, id: "notebook") {
                // Keeps the sidebar, notes list, and note readable side by side.
                self.root.frame(minWidth: 820, minHeight: 520)
            }
            .defaultSize(width: 1100, height: 720)
            .windowResizability(.contentMinSize)
            .commands { FieldlogCommands() }

            Settings {
                MacSettingsWindow(account: self.account)
                    .defaultAppStorage(self.environment.defaults)
            }
            .windowResizability(.contentSize)
            // The guarded Settings command in `FieldlogCommands` is the only menu item,
            // so Settings stays closed while the account is busy or being erased.
            .commandsRemoved()
        #else
            // One notebook window on iPad too (`UIApplicationSupportsMultipleScenes` is off),
            // because every window would share one model and one window's scene phase would suspend its sync.
            WindowGroup {
                self.root
            }
            .commands { FieldlogCommands() }
        #endif
    }

    private var root: some View {
        FieldlogRootView(account: self.account)
            .defaultAppStorage(self.environment.defaults)
    }
}

private struct FieldlogRootView: View {
    @Environment(\.scenePhase) private var scenePhase
    @AppStorage("attachLocationByDefault") private var attachLocationByDefault = false
    @AppStorage(AppAppearance.storageKey) private var appearance = AppAppearance.system
    let account: FieldlogAccount
    #if os(macOS)
        @Environment(\.openSettings) private var openSettingsWindow
    #endif
    @State private var showingSettings = false
    @State private var showingSignIn = false
    @State private var newEntryEditor: EntryEditorModel?
    @SceneStorage("notebookView") private var notebookView = NotebookView.notes

    var body: some View {
        Group {
            if self.account.awaitingProtectedData {
                ProgressView()
            } else if let state = self.account.erasure {
                AccountErasureView(account: self.account, state: state)
            } else if self.account.showsWelcome {
                WelcomeView(
                    account: self.account,
                    isSheet: false,
                    openDeveloperSettings: self.developerSettings
                )
            } else {
                self.tabs(self.account.model)
            }
        }
        // Settings applies later changes itself, because on the Mac it can be open without this window.
        .onAppear { self.appearance.apply() }
        // An open new-note editor belongs to the account that opened it.
        .onChange(of: ObjectIdentifier(self.account.model)) {
            self.newEntryEditor = nil
        }
        // The quick entry link from a widget or control. Sign-in callbacks never arrive here,
        // because the web authentication session receives them itself.
        .onOpenURL { url in
            QuickEntryRouter.shared.handle(url)
        }
        // A request waits until the notebook can take a new note, for example after unlocking.
        .onChange(of: QuickEntryRouter.shared.wantsNewEntry && self.canOpenNewEntry,
                  initial: true)
        {
            _, ready in
            if ready {
                self.openRequestedNewEntry()
            }
        }
        #if os(iOS)
        .onReceive(
            NotificationCenter.default.publisher(
                for: UIApplication.protectedDataDidBecomeAvailableNotification
            )
        ) { _ in
            self.account.resumeWhenProtectedDataAvailable()
        }
        #endif
        .onChange(of: self.scenePhase) { _, phase in
            if phase == .active {
                self.account.resumeWhenProtectedDataAvailable()
            }
            #if os(iOS)
                if phase == .background, self.account.model.pendingCount > 0 {
                    BackgroundSync.schedule()
                }
            #endif
        }
        .onChange(of: self.account.erasure) { _, state in
            if state != nil, state != .verifying {
                self.showingSettings = false
                self.showingSignIn = false
            }
        }
        .task(id: self.account.erasure) {
            if self.account.erasure == .checking {
                await self.account.recoverErasure()
            }
        }
        .focusedSceneValue(
            \.openSettings,
            self.account.isBusy || self.account.erasure != nil
                ? nil : CommandAction { self.presentSettings() }
        )
        .sheet(isPresented: self.$showingSettings) {
            SettingsView(
                account: self.account,
                attachLocationByDefault: self.attachLocationByDefault,
                defaultURL: self.account.defaultBackendURL
            ) { self.attachLocationByDefault = $0 }
                .interactiveDismissDisabled(self.account.isBusy)
                .presentationSizing(.form)
        }
        .sheet(isPresented: self.$showingSignIn) {
            WelcomeView(account: self.account, isSheet: true, openDeveloperSettings: nil)
                .interactiveDismissDisabled(self.account.isBusy)
                .presentationSizing(.form)
        }
    }

    #if os(macOS)
        /// The notes list or the full map, switched from the toolbar.
        private var macNotebook: some View {
            Group {
                switch self.notebookView {
                    case .notes:
                        EntryListView(
                            banner: self.banner,
                            signIn: self.account.canSignIn() ? { self.showingSignIn = true } : nil,
                            openSettings: { self.presentSettings() }
                        )
                    case .map:
                        EntryMapView(
                            signIn: self.account.canSignIn() ? { self.showingSignIn = true } : nil,
                            openSettings: { self.presentSettings() }
                        )
                }
            }
            .environment(\.notebookView, self.$notebookView)
            .focusedSceneValue(\.notebookView, self.$notebookView)
        }
    #endif

    /// Opens Settings as a sheet on iPhone and iPad, and as the Settings window on the Mac.
    private func presentSettings() {
        #if os(macOS)
            self.openSettingsWindow()
        #else
            self.showingSettings = true
        #endif
    }

    private var developerSettings: (() -> Void)? {
        #if DEBUG
            { self.presentSettings() }
        #else
            nil
        #endif
    }

    private var banner: AccountBanner? {
        if self.account.signedIn {
            return nil
        }
        if self.account.start == .local {
            return .localOnly
        }
        return self.account.model.configurationError == .signInRequired ? .signInAgain : nil
    }

    /// Whether a quick entry request can open the new-note editor without covering another sheet.
    private var canOpenNewEntry: Bool {
        !self.account.awaitingProtectedData && self.account.erasure == nil && !self.account
            .showsWelcome
            && !self.showingSettings && !self.showingSignIn && self.newEntryEditor == nil
            && self.newEntryCommand(self.account.model) != nil
    }

    /// Opens the new-note editor for a pending quick entry request.
    private func openRequestedNewEntry() {
        guard let command = self.newEntryCommand(self.account.model),
              QuickEntryRouter.shared.takeNewEntryRequest() else { return }
        command.perform()
    }

    /// Opens the new entry editor from the notes, the map, and the File menu.
    /// The editor is presented here so the notes and the map share one sheet.
    private func newEntryCommand(_ model: FieldlogModel) -> CommandAction? {
        guard model.isConfigured, model.usesOfflineStore || !model.isMutating else { return nil }
        return CommandAction {
            self.newEntryEditor = EntryEditorModel(
                wantsLocation: self.attachLocationByDefault,
                locationProvider: CoreLocationProvider(),
                fieldlog: model
            )
        }
    }

    private func tabs(_ currentModel: FieldlogModel) -> some View {
        Group {
            #if os(macOS)
                // The notes and the map each fill the window, so a toolbar picker replaces a sidebar.
                self.macNotebook
            #else
                // A tab bar on iPhone and a collapsible sidebar on iPad and in wide windows.
                TabView(selection: self.$notebookView) {
                    Tab(
                        NotebookView.notes.title,
                        systemImage: NotebookView.notes.systemImage,
                        value: .notes
                    ) {
                        EntryListView(
                            banner: self.banner,
                            signIn: self.account.canSignIn() ? { self.showingSignIn = true } : nil,
                            openSettings: { self.presentSettings() }
                        )
                    }
                    Tab(
                        NotebookView.map.title,
                        systemImage: NotebookView.map.systemImage,
                        value: .map
                    ) {
                        EntryMapView(
                            signIn: self.account.canSignIn() ? { self.showingSignIn = true } : nil,
                            openSettings: { self.presentSettings() }
                        )
                    }
                }
                .tabViewStyle(.sidebarAdaptable)
                .tabViewSidebarBottomBar {
                    SyncStatusLabel()
                }
            #endif
        }
        .environment(currentModel)
        .environment(\.newEntry, self.newEntryCommand(currentModel))
        .focusedSceneValue(\.newEntry, self.newEntryCommand(currentModel))
        #if os(iOS)
            // Command-1 and Command-2 in the View menu switch tabs with a hardware keyboard.
            .focusedSceneValue(\.notebookView, self.$notebookView)
        #endif
            .sheet(item: self.$newEntryEditor) { editor in
                EntryEditorView(editor: editor)
                    .environment(currentModel)
                    .presentationSizing(.form)
            }
            .task(id: self.scenePhase != .background) {
                if self.scenePhase != .background {
                    await currentModel.runWhileActive()
                }
            }
            .onChange(of: self.scenePhase) { _, phase in
                if phase == .background {
                    currentModel.suspend()
                }
            }
            .onChange(of: currentModel.requiresSignIn) { _, required in
                if required, currentModel === self.account.model {
                    self.account.requireSignIn()
                }
            }
            .id(ObjectIdentifier(currentModel))
    }
}

/// Summarizes pending saves at the bottom of the iPad sidebar and the Mac notes list.
struct SyncStatusLabel: View {
    @Environment(FieldlogModel.self) private var model

    var body: some View {
        // Always one line, so the sidebar's bottom bar keeps its height as syncs start and end.
        Group {
            if self.model.isSyncing {
                Label("Syncing pending saves…", systemImage: "arrow.triangle.2.circlepath")
            } else if self.model.pendingCount > 0 {
                Label(
                    "\(self.model.pendingCount) save pending",
                    systemImage: self.model.syncError == nil ? "clock" : "exclamationmark.icloud"
                )
            } else {
                Label("No pending saves", systemImage: "checkmark.circle")
            }
        }
        .lineLimit(1)
        .font(.footnote)
        .foregroundStyle(.secondary)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityIdentifier("sidebarSyncStatus")
    }
}

/// Require an explicit web address in the UI.
/// The core validates whether it can be used as a backend root.
func makeBackendClient(_ address: String) throws -> FieldlogClient {
    guard let parts = URLComponents(string: address), let scheme = parts.scheme?.lowercased(),
          ["http", "https"].contains(scheme), address.lowercased().hasPrefix("\(scheme)://"),
          let host = parts.host, !host.isEmpty
    else {
        throw FieldlogFailure.invalidBackend
    }
    do {
        return try FieldlogClient(baseUrl: address)
    } catch {
        throw FieldlogFailure.invalidBackend
    }
}

#if os(macOS)
    /// The Settings window content, which shares the notebook window's account.
    private struct MacSettingsWindow: View {
        @AppStorage("attachLocationByDefault") private var attachLocationByDefault = false
        let account: FieldlogAccount

        var body: some View {
            SettingsView(
                account: self.account,
                attachLocationByDefault: self.attachLocationByDefault,
                defaultURL: self.account.defaultBackendURL
            ) { self.attachLocationByDefault = $0 }
        }
    }
#endif

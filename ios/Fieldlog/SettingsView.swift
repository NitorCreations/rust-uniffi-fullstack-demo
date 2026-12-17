import SwiftUI

struct SettingsView: View {
    private struct TransferChoice: Identifiable {
        let id = UUID()
        let destination: String
        let model: FieldlogModel
    }

    @Environment(\.dismiss) private var dismiss
    @AppStorage("loadMapsByDefault") private var loadMapsByDefault = true
    @Bindable var account: FieldlogAccount
    @State private var address: String
    @State private var issuer: String
    @State private var attachLocationByDefault: Bool
    @State private var settingsError: FieldlogFailure?
    @State private var confirmingSignOut = false
    @State private var confirmingDeleteExplain = false
    @State private var confirmingDeleteFinal = false
    @State private var transferChoice: TransferChoice?
    let defaultURL: String?
    let saveLocation: (Bool) -> Void

    init(
        account: FieldlogAccount,
        attachLocationByDefault: Bool,
        defaultURL: String?,
        saveLocation: @escaping (Bool) -> Void
    ) {
        self.account = account
        self._address = State(initialValue: account.backendOverride)
        self._issuer = State(initialValue: account.issuer)
        self._attachLocationByDefault = State(initialValue: attachLocationByDefault)
        self.defaultURL = defaultURL
        self.saveLocation = saveLocation
    }

    var body: some View {
        #if os(macOS)
            // Mac apps keep settings in their own window, grouped in tabs and applied as they change.
            self.dialogs(
                TabView {
                    self.page {
                        self.accountSections
                        self.accountDeletionSection
                    }
                    .tabItem { Label("Account", systemImage: "person.crop.circle") }
                    self.page { self.preferenceSections }
                        .tabItem { Label("Location and Maps", systemImage: "location") }
                    self.page { AppearanceSection() }
                        .tabItem { Label("Appearance", systemImage: "circle.lefthalf.filled") }
                    #if DEBUG
                        self.page { self.developerSection }
                            .tabItem { Label("Developer", systemImage: "hammer") }
                    #endif
                    self.page { self.aboutSection }
                        .tabItem { Label("About", systemImage: "info.circle") }
                }
                .frame(width: 560)
                .onChange(of: self.attachLocationByDefault) { _, attach in
                    self.saveLocation(attach)
                }
                .onChange(of: self.account.erasure) { _, state in
                    if state != nil, state != .verifying {
                        self.dismiss()
                    }
                }
            )
        #else
            NavigationStack {
                self.dialogs(
                    Form {
                        self.accountSections
                        self.preferenceSections
                        AppearanceSection()
                        self.languageSection
                        #if DEBUG
                            self.developerSection
                        #endif
                        self.accountDeletionSection
                        self.aboutSection
                    }
                    .formStyle(.grouped)
                    .navigationTitle("Settings")
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("Cancel") { self.dismiss() }
                                .disabled(self.account.isBusy)
                        }
                        ToolbarItem(placement: .confirmationAction) {
                            Button("Save") {
                                do {
                                    try self.account.saveBackend(self.address)
                                    self.saveLocation(self.attachLocationByDefault)
                                    self.dismiss()
                                } catch {
                                    self.settingsError = FieldlogFailure(error)
                                }
                            }
                            .disabled(self.account.isBusy)
                            .accessibilityIdentifier("settingsSaveButton")
                        }
                    }
                )
            }
        #endif
    }

    #if os(macOS)
        private func page(@ViewBuilder content: () -> some View) -> some View {
            // Each tab sizes the window to its content, as Mac settings windows do.
            Form { content() }
                .formStyle(.grouped)
                .scrollBounceBehavior(.basedOnSize)
                .fixedSize(horizontal: false, vertical: true)
        }
    #endif

    private func dialogs(_ content: some View) -> some View {
        content
            .confirmationDialog(
                "Sign Out of \(AppIdentity.displayName)?",
                isPresented: self.$confirmingSignOut,
                titleVisibility: .visible
            ) {
                Button("Sign Out", role: .destructive) {
                    self.run { try await self.account.signOut() }
                }
                .accessibilityIdentifier("confirmSignOutButton")
            } message: {
                if self.account.model.pendingCount > 0 {
                    Text(
                        "\(self.account.model.pendingCount) change is waiting to sync when you sign in to this account again."
                    )
                } else {
                    Text("Your notes stay in your account.")
                }
            }
            .alert("Delete Your Account?", isPresented: self.$confirmingDeleteExplain) {
                Button("Continue", role: .destructive) {
                    Task { @MainActor in self.confirmingDeleteFinal = true }
                }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text(
                    "Deleting your \(AppIdentity.displayName) account removes its notes, photos, and locations. Its drafts and unsynced changes on this device will be discarded. Your separate device notebook is not deleted."
                )
            }
            .alert("This Can’t Be Undone", isPresented: self.$confirmingDeleteFinal) {
                Button("Verify and Delete", role: .destructive) {
                    self.run { try await self.account.deleteAccount() }
                }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text(
                    "Sign in to the same account again in your browser to authorize deletion."
                )
            }
    }

    @ViewBuilder
    private var accountSections: some View {
        self.accountSection
        if self.account.canRemoveDownloads {
            Section {
                Button("Remove Downloaded Notes from This Device") {
                    do { try self.account.removeDownloads() } catch {
                        self.settingsError = FieldlogFailure(error)
                    }
                }
            } footer: {
                Text(
                    "Drafts and pending saves stay locked until you sign in to the same account. Server notes are unchanged."
                )
            }
        }
        if self.account.signedIn, self.account.model.hasDeviceNotebookContent {
            self.deviceNotebookSection
        }
        if self.account.model.configurationError == .releaseConfiguration {
            Section {
                Text(FieldlogFailure.releaseConfiguration.message).foregroundStyle(.red)
            }
        }
        if let settingsError {
            Section {
                Label {
                    Text(settingsError.message).accessibilityIdentifier("settingsError")
                } icon: {
                    Image(systemName: "exclamationmark.circle")
                }
                .foregroundStyle(.red)
            }
        }
    }

    @ViewBuilder
    private var preferenceSections: some View {
        Section {
            Toggle("Attach location to new notes", isOn: self.$attachLocationByDefault)
                .disabled(self.account.isBusy)
        } header: {
            Text("Location")
        } footer: {
            Text(
                "New notes get a location automatically when this is on and location access is allowed."
            )
        }
        Section {
            Toggle("Show maps automatically", isOn: self.$loadMapsByDefault)
                .disabled(self.account.isBusy)
        } header: {
            Text("Maps")
        } footer: {
            Text("Loading a map can reveal the viewed area to Apple Maps.")
        }
    }

    @ViewBuilder
    private var accountDeletionSection: some View {
        if self.account.signedIn {
            Section {
                Button("Delete Account", role: .destructive) {
                    self.confirmingDeleteExplain = true
                }
                .disabled(self.account.isBusy)
                .accessibilityIdentifier("deleteAccountButton")
            } header: {
                Text("Account Deletion")
            } footer: {
                Text(
                    "Deleting your account does not remotely erase offline copies on other devices."
                )
            }
        }
    }

    private var accountSection: some View {
        Section {
            if self.account.signedIn {
                AccountSummary(profile: self.account.profile)
                    .accessibilityIdentifier("signedInLabel")
                if let url = self.account.accountManagementURL {
                    Link(destination: url) {
                        Label("Manage Account", systemImage: "person.text.rectangle")
                    }
                }
                Button("Sign Out", role: .destructive) { self.confirmingSignOut = true }
                    .disabled(self.account.isBusy)
                    .accessibilityIdentifier("signOutButton")
            } else {
                if self.account.start == .local {
                    Label("Notes are stored only on this device", systemImage: "iphone")
                }
                if self.canSignIn {
                    Button("Sign In") { self.signIn(.signIn) }
                        .disabled(self.account.isBusy)
                        .accessibilityIdentifier("signInButton")
                    let effectiveIssuer = self.issuerInput.isEmpty ? self.account
                        .signInIssuer : self.issuerInput
                    if brokerOptions(issuer: effectiveIssuer).registration {
                        Button("Create Account") { self.signIn(.createAccount) }
                            .disabled(self.account.isBusy)
                    }
                }
            }
            if self.account.isBusy {
                ProgressView("Updating account…")
            }
        } header: {
            Text("Account")
        } footer: {
            if !self.account.signedIn {
                Text(
                    "Signing in keeps your device notebook separate. You can choose to move its saved notes to your account after you sign in."
                )
            }
        }
    }

    #if !os(macOS)
        /// The system lists the app's languages on its own settings page. The Mac has no such page to open.
        private var languageSection: some View {
            Section {
                if let url = URL(string: UIApplication.openSettingsURLString) {
                    Link(destination: url) {
                        Label("App Language", systemImage: "globe")
                    }
                    .accessibilityIdentifier("appLanguageLink")
                }
            } header: {
                Text("Language")
            } footer: {
                Text("Change the language in your device’s settings.")
            }
        }
    #endif

    private var deviceNotebookSection: some View {
        Section {
            if let failure = self.account.model.transferError {
                Text(failure.message).foregroundStyle(.red)
                Button("Retry Device Notebook") {
                    Task { await self.account.model.retryLocalTransfer() }
                }
            } else if let destination = self.account.transferDestination {
                if self.account.model.hasPendingLocalChanges {
                    Text(
                        "This notebook also has pending saves. Moving notes includes those submitted changes."
                    )
                }
                Button("Review Device Notes") {
                    self.transferChoice = TransferChoice(
                        destination: destination,
                        model: self.account.model
                    )
                }
                .accessibilityIdentifier("reviewTransferButton")
                .disabled(self.account.isBusy)
            } else {
                Text("Sign in again to verify the destination account.")
            }
        } header: {
            Text("Device notebook")
        } footer: {
            Text(
                "To open your device notebook, sign out and choose Continue Without an Account. Drafts stay on this device."
            )
        }
        .alert(item: self.$transferChoice) { choice in
            Alert(
                title: Text("Move Device Notes to \(choice.destination)?"),
                message: Text(
                    "Move notes that aren’t already assigned to an account, including their photos, coordinates, and pending saves. They upload when online. Keeping notes on device won’t cancel a move you already confirmed."
                ),
                primaryButton: .default(Text("Move Notes")) {
                    guard self.account.model === choice.model, !self.account.isBusy else { return }
                    Task {
                        do {
                            try await choice.model.confirmLocalTransfer()
                            self.dismiss()
                        } catch { self.settingsError = FieldlogFailure(error) }
                    }
                },
                secondaryButton: .cancel(Text("Keep on Device"))
            )
        }
    }

    private var aboutSection: some View {
        Section("About") {
            PublicPageLinks(includeSupport: true)
            LabeledContent("Version", value: Self.version)
            LabeledContent("Rust core", value: coreVersion())
        }
    }

    #if DEBUG
        private var developerSection: some View {
            Section {
                TextField(
                    "Backend URL",
                    text: self.$address,
                    prompt: Text(self.defaultURL ?? "https://your-backend.example")
                )
                .webAddressEntry()
                .accessibilityIdentifier("backendURLField")
                .onChange(of: self.address) { _, _ in self.settingsError = nil }
                .disabled(self.account.isBusy)
                #if os(macOS)
                    Button("Apply Backend URL") {
                        do {
                            try self.account.saveBackend(self.address)
                        } catch {
                            self.settingsError = FieldlogFailure(error)
                        }
                    }
                    .disabled(self.account.isBusy || self.address == self.account.backendOverride)
                    if let settingsError {
                        Label(settingsError.message, systemImage: "exclamationmark.circle")
                            .foregroundStyle(.red)
                    }
                #endif
                if !self.account.signedIn {
                    TextField(
                        "Identity issuer URL",
                        text: self.$issuer,
                        prompt: Text(
                            self.account.signInIssuer.isEmpty
                                ? "https://identity.example/realm" : self.account.signInIssuer
                        )
                    )
                    .webAddressEntry()
                    .onChange(of: self.issuer) { _, _ in self.settingsError = nil }
                    .disabled(self.account.isBusy)
                    .accessibilityIdentifier("issuerURLField")
                    Button("Use Development Mode Without Sign-In") {
                        self.run {
                            try await self.account.useDevelopmentMode()
                            self.issuer = ""
                        }
                    }
                    .disabled(self.account.isBusy)
                    Button("Show Welcome Screen") {
                        self.account.returnToWelcome()
                        self.dismiss()
                    }
                    .disabled(self.account.isBusy)
                }
            } header: {
                Text("Developer")
            } footer: {
                Text(
                    "Leave the backend empty to use the app’s default. Sign-in requires HTTPS and an issuer. Development mode sends notes to a shared test account. Use synthetic data on loopback only. Drafts and pending saves stay with their original account and backend."
                )
            }
        }
    #endif

    private var canSignIn: Bool {
        self.account.canSignIn(
            issuer: self.issuerInput.isEmpty ? nil : self.issuerInput,
            backend: self.address.isEmpty ? self.defaultURL : self.address
        )
    }

    /// The developer issuer override.
    /// Release builds always use the configured issuer.
    private var issuerInput: String {
        #if DEBUG
            self.issuer.trimmingCharacters(in: .whitespacesAndNewlines)
        #else
            ""
        #endif
    }

    private static var version: String {
        let info = Bundle.main.infoDictionary
        let version = info?["CFBundleShortVersionString"] as? String ?? "?"
        let build = info?["CFBundleVersion"] as? String ?? "?"
        return "\(version) (\(build))"
    }

    private func signIn(_ intent: SignInIntent) {
        let issuer = self.issuerInput
        self.run {
            try self.account.saveBackend(self.address)
            try await self.account.signIn(issuer: issuer.isEmpty ? nil : issuer, intent: intent)
        }
    }

    private func run(_ action: @escaping () async throws -> Void) {
        Task {
            do {
                try await action()
                self.settingsError = nil
            } catch {
                let failure = FieldlogFailure(error)
                self.settingsError = failure == .signInCancelled ? nil : failure
            }
        }
    }
}

/// The signed-in user's initials, name, and email address.
private struct AccountSummary: View {
    @ScaledMetric(relativeTo: .headline) private var avatarSize: CGFloat = 44
    let profile: AccountProfile?

    var body: some View {
        HStack(spacing: 12) {
            Text(self.initials)
                .font(.headline)
                .foregroundStyle(FieldlogColors.onAccent)
                .frame(width: self.avatarSize, height: self.avatarSize)
                .background(.tint, in: .circle)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(self.profile?.displayName ?? String(localized: "Signed in")).font(.headline)
                if let email = self.profile?.email {
                    Text(email).font(.subheadline).foregroundStyle(.secondary)
                }
            }
        }
        .accessibilityElement(children: .combine)
    }

    private var initials: String {
        let name = self.profile?.displayName ?? self.profile?.email ?? ""
        let letters = name.split(separator: " ").prefix(2).compactMap(\.first)
        return letters.isEmpty ? "?" : String(letters).uppercased()
    }
}

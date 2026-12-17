import SwiftUI

/// Opens the configured public pages without requiring an account.
struct PublicPageLinks: View {
    var includeSupport = false

    var body: some View {
        if let host = Bundle.main.object(forInfoDictionaryKey: "PublicSiteHost") as? String,
           !host.isEmpty
        {
            self.link("Terms", host: host, path: "/terms/")
            self.link("Privacy Policy", host: host, path: "/privacy/")
            if self.includeSupport {
                self.link("Support", host: host, path: "/support/")
                self.link("Account Deletion on the Web", host: host, path: "/account/delete")
            }
        }
    }

    @ViewBuilder
    private func link(_ title: LocalizedStringKey, host: String, path: String) -> some View {
        if let url = URL(string: "https://\(host)\(path)") {
            Link(title, destination: url)
        }
    }
}

/// The first-run screen, and the sign-in sheet for local-only or signed-out users.
/// As a sheet it hides the local-only option and dismisses itself after sign-in.
struct WelcomeView: View {
    @Environment(\.dismiss) private var dismiss
    @ScaledMetric(relativeTo: .largeTitle) private var emblemSize: CGFloat = 68
    @State private var failure: FieldlogFailure?
    @State private var lastIntent: SignInIntent?
    let account: FieldlogAccount
    let isSheet: Bool
    let openDeveloperSettings: (() -> Void)?

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 32) {
                    self.header
                    self.features
                }
                // Keeps the column readable on iPad and in wide Mac windows.
                .frame(maxWidth: 560)
                .frame(maxWidth: .infinity)
                .padding(.horizontal, 24)
                .padding(.top, self.isSheet ? 16 : 48)
            }
            .scrollBounceBehavior(.basedOnSize)
            // Centers short content on tall iPad and Mac screens instead of leaving a gap under it.
            .defaultScrollAnchor(.center, for: .alignment)
            .background(FieldlogColors.canvas)
            .safeAreaInset(edge: .bottom) { self.actions }
            .disabled(self.account.isBusy)
            .overlay {
                if self.account.isBusy {
                    ProgressView("Signing in…")
                        .padding()
                        .background(.regularMaterial, in: .rect(cornerRadius: 12))
                }
            }
            .toolbar {
                if self.isSheet {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") { self.dismiss() }
                            .disabled(self.account.isBusy)
                    }
                }
                if let openDeveloperSettings {
                    ToolbarItem(placement: .primaryAction) {
                        Button(
                            "Developer Settings",
                            systemImage: "hammer",
                            action: openDeveloperSettings
                        )
                        .accessibilityIdentifier("developerSettingsButton")
                    }
                }
            }
        }
    }

    private var header: some View {
        VStack(spacing: 12) {
            ZStack {
                RoundedRectangle(cornerRadius: self.emblemSize * 0.24, style: .continuous)
                    .fill(Color.accentColor)
                Image(systemName: "book.pages.fill")
                    .font(.system(size: self.emblemSize * 0.48, weight: .semibold))
                    .foregroundStyle(FieldlogColors.onAccent)
            }
            .frame(width: self.emblemSize, height: self.emblemSize)
            .accessibilityHidden(true)
            Text(self
                .isSheet ? "Sign in to \(AppIdentity.displayName)" :
                "Welcome to \(AppIdentity.displayName)")
                .font(.largeTitle.bold())
                .multilineTextAlignment(.center)
                .accessibilityAddTraits(.isHeader)
            Text(
                self.isSheet
                    ? "Open your synced notes on devices signed in to the same account."
                    : "Write field notes with photos and places, even without a connection."
            )
            .font(.body)
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.center)
        }
    }

    private var features: some View {
        VStack(alignment: .leading, spacing: 16) {
            WelcomeFeature(
                title: "Works offline",
                detail: "Notes save on your device first.",
                systemImage: "wifi.slash"
            )
            WelcomeFeature(
                title: "Photos and places",
                detail: "Attach a picture and where you took it.",
                systemImage: "camera.on.rectangle"
            )
            WelcomeFeature(
                title: "When you sign in",
                detail: "Your device notebook stays separate. In Settings you can choose to move saved notes, photos, and coordinates to your account.",
                systemImage: "arrow.triangle.2.circlepath.icloud"
            )
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var actions: some View {
        VStack(spacing: 12) {
            if let failure {
                HStack {
                    Label {
                        Text(failure.message).accessibilityIdentifier("welcomeError")
                    } icon: {
                        Image(systemName: "exclamationmark.circle")
                    }
                    .foregroundStyle(.red)
                    .font(.footnote)
                    Spacer()
                    if let lastIntent {
                        Button("Retry") { self.signIn(lastIntent) }
                            .font(.footnote.bold())
                            .frame(minHeight: 44)
                    }
                }
            }
            let brokers = brokerOptions(issuer: self.account.signInIssuer)
            let offersAccount = self.account.canSignIn() && brokers.registration
            if offersAccount {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 12) {
                        self.accountButtons
                    }
                    VStack(spacing: 10) {
                        self.accountButtons
                    }
                }
            }
            if self.account.canRemoveDownloads {
                Button("Remove Downloaded Notes from This Device") {
                    do { try self.account.removeDownloads() } catch {
                        self.failure = FieldlogFailure(error)
                    }
                }
            }
            if !self.isSheet {
                // The only way in is the screen's primary button. Next to the account buttons it stays secondary.
                Button { self.account.continueWithoutAccount() } label: {
                    Text("Continue Without an Account")
                        .frame(maxWidth: offersAccount ? nil : .infinity)
                }
                .buttonStyle(ContinueButtonStyle(prominent: !offersAccount))
                .padding(.top, 4)
                .accessibilityIdentifier("continueWithoutAccountButton")
                Text("Keep a separate notebook on this device.")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
            }
            HStack(spacing: 16) {
                PublicPageLinks()
            }
            .font(.caption)
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.center)
            .frame(minHeight: 44)
        }
        .controlSize(.large)
        .frame(maxWidth: 560)
        .padding(.horizontal, 24)
        .padding(.vertical, 16)
        .frame(maxWidth: .infinity)
        .background(.bar)
    }

    @ViewBuilder
    private var accountButtons: some View {
        Button { self.signIn(.createAccount) } label: {
            Text("Create Account").frame(maxWidth: .infinity)
        }
        .buttonStyle(.bordered)
        .accessibilityIdentifier("welcomeCreateAccountButton")
        Button { self.signIn(.signIn) } label: {
            Text("Sign In").frame(maxWidth: .infinity)
        }
        .buttonStyle(.bordered)
        .accessibilityIdentifier("welcomeSignInButton")
    }

    private func signIn(_ intent: SignInIntent) {
        self.lastIntent = intent
        self.failure = nil
        Task {
            do {
                try await self.account.signIn(intent: intent)
                if self.isSheet {
                    self.dismiss()
                }
            } catch {
                let failure = FieldlogFailure(error)
                // Closing the browser is a choice, not an error.
                self.failure = failure == .signInCancelled ? nil : failure
            }
        }
    }
}

private struct WelcomeFeature: View {
    @ScaledMetric(relativeTo: .title2) private var iconColumnWidth: CGFloat = 36
    let title: LocalizedStringKey
    let detail: LocalizedStringKey
    let systemImage: String

    var body: some View {
        HStack(alignment: .top, spacing: 16) {
            Image(systemName: self.systemImage)
                .font(.title2)
                .foregroundStyle(.tint)
                .frame(width: self.iconColumnWidth)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(self.title).font(.headline)
                Text(self.detail).font(.subheadline).foregroundStyle(.secondary)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

/// The prominent style when continuing without an account is the only choice, and a plain button otherwise.
private struct ContinueButtonStyle: PrimitiveButtonStyle {
    let prominent: Bool

    func makeBody(configuration: Configuration) -> some View {
        if self.prominent {
            Button(configuration).buttonStyle(.borderedProminent)
        } else {
            Button(configuration).buttonStyle(.automatic)
        }
    }
}

import SwiftUI

/// Replaces account content while deletion or cleanup might be outstanding.
struct AccountErasureView: View {
    let account: FieldlogAccount
    let state: AccountErasure
    @State private var confirmingRetry = false

    var body: some View {
        ScrollView {
            VStack(spacing: 20) {
                Image(systemName: self.statusSymbol)
                    .font(.system(size: 44))
                    .foregroundStyle(self.statusColor)
                    .accessibilityHidden(true)
                Text("Account Deletion")
                    .font(.title.bold())
                    .accessibilityAddTraits(.isHeader)
                Text(self.detail)
                    .multilineTextAlignment(.center)
                    .foregroundStyle(.secondary)
                    .accessibilityIdentifier("erasureStatus")
                if self.state == .complete {
                    Button("Continue", action: self.account.dismissErasure)
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("erasureCompleteButton")
                } else if self.account.isBusy || self.state == .checking {
                    ProgressView()
                } else {
                    Button("Check Again") { Task { await self.account.recoverErasure() } }
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("erasureRetryButton")
                    if self.state == .unconfirmed {
                        if let failure = self.account.erasureFailure {
                            Label(failure.message, systemImage: "exclamationmark.triangle.fill")
                                .font(.footnote)
                                .foregroundStyle(.red)
                                .multilineTextAlignment(.center)
                        }
                        Button("Retry Deletion", role: .destructive) { self.confirmingRetry = true }
                            .buttonStyle(.bordered)
                            .confirmationDialog(
                                "Verify and Retry Account Deletion?",
                                isPresented: self.$confirmingRetry,
                                titleVisibility: .visible
                            ) {
                                Button("Verify and Delete", role: .destructive) {
                                    Task { await self.account.recoverErasure(.authorizeRetry) }
                                }
                            } message: {
                                Text(
                                    "If there is no receipt, sign in again to the original account to resend the same deletion request."
                                )
                            }
                    }
                }
            }
            .frame(maxWidth: .infinity)
            .padding(.horizontal, 24)
            .padding(.vertical, 40)
        }
    }

    private var statusSymbol: String {
        switch self.state {
            case .complete: "checkmark.circle.fill"
            case .unavailable, .unconfirmed, .credentialFailure, .fileFailure:
                "exclamationmark.triangle.fill"
            case .verifying, .checking, .providerPending: "trash.circle"
        }
    }

    private var statusColor: Color {
        switch self.state {
            case .complete: .accentColor
            case .unavailable, .unconfirmed, .credentialFailure, .fileFailure: .red
            case .verifying, .checking, .providerPending: .secondary
        }
    }

    private var detail: LocalizedStringKey {
        switch self.state {
            case .verifying: "Verifying your account in the browser…"
            case .checking: "Checking account deletion…"
            case .unavailable: "Deletion status is unavailable. Your account will stay closed on this device until \(AppIdentity.displayName) can check."
            case .unconfirmed: "\(AppIdentity.displayName) has not confirmed whether your account was deleted. Check again when you’re online."
            case .providerPending: "\(AppIdentity.displayName) has deleted your account data. Deletion at the identity provider is still pending."
            case .credentialFailure: "\(AppIdentity.displayName) could not finish secure storage cleanup. Unlock this device and try again."
            case .fileFailure: "\(AppIdentity.displayName) could not finish removing this account’s local files. Try again."
            case .complete: "Your \(AppIdentity.displayName) account and sign-in identity were deleted, and cleanup on this device is complete."
        }
    }
}

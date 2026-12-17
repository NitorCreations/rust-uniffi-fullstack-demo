import AuthenticationServices
import Foundation
import Security
#if os(iOS)
    import UIKit
#else
    import AppKit
#endif

final class IOSAuthPlatform: AuthPlatform, @unchecked Sendable {
    /// The Keychain service that holds the app's sign-in secrets.
    static let defaultService = "dev.fieldlog.app.auth"

    private let service: String

    init(service: String = IOSAuthPlatform.defaultService) {
        self.service = service
    }

    func authorize(url: String) async throws -> String? {
        guard let address = URL(string: url), address.scheme?.lowercased() == "https",
              address.host != nil else { throw AuthError.Platform }
        return try await SystemBrowserAuthorization.open(address)
    }

    func loadSecret(key: String) throws -> String? {
        var query = self.query(key)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound {
            return nil
        }
        guard status == errSecSuccess, let data = result as? Data,
              let value = String(data: data, encoding: .utf8) else { throw AuthError.Platform }
        return value
    }

    func saveSecret(key: String, value: String) throws {
        let query = self.query(key)
        let attributes: [String: Any] = [
            kSecValueData as String: Data(value.utf8),
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
        ]
        let status = SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound {
            let item = query.merging(attributes) { _, new in new }
            guard SecItemAdd(item as CFDictionary, nil) == errSecSuccess else {
                throw AuthError.Platform
            }
        } else if status != errSecSuccess {
            throw AuthError.Platform
        }
    }

    func clearSecret(key: String) throws {
        let status = SecItemDelete(self.query(key) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw AuthError.Platform
        }
    }

    func preferredLanguage() -> String? {
        Bundle.main.preferredLocalizations.first ?? Locale.preferredLanguages.first
    }

    /// Removes every secret stored under this platform's service.
    func clearAllSecrets() throws {
        let status = SecItemDelete(self.serviceQuery() as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw AuthError.Platform
        }
    }

    private func query(_ key: String) -> [String: Any] {
        var query = self.serviceQuery()
        query[kSecAttrAccount as String] = key
        return query
    }

    private func serviceQuery() -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: self.service,
            kSecAttrSynchronizable as String: false,
            kSecUseDataProtectionKeychain as String: Self.usesDataProtectionKeychain,
        ]
    }

    /// macOS otherwise uses the file-based login keychain, which ignores the accessibility class.
    /// Signed App Store builds always have the entitlement the data protection keychain needs.
    /// Debug Mac builds signed to run locally have no application identifier,
    /// so they use the login keychain instead.
    #if os(macOS) && DEBUG
        private static let usesDataProtectionKeychain: Bool = {
            let probe: [String: Any] = [
                kSecClass as String: kSecClassGenericPassword,
                kSecAttrService as String: "dev.fieldlog.keychain-probe",
                kSecUseDataProtectionKeychain as String: true,
            ]
            // A read reports a missing item even without the entitlement, but a delete reports it.
            return SecItemDelete(probe as CFDictionary) != errSecMissingEntitlement
        }()
    #else
        private static let usesDataProtectionKeychain = true
    #endif
}

@MainActor
private final class SystemBrowserAuthorization: NSObject,
    ASWebAuthenticationPresentationContextProviding
{
    private let anchor: ASPresentationAnchor
    private var session: ASWebAuthenticationSession?
    private var continuation: CheckedContinuation<String?, any Error>?

    private init(anchor: ASPresentationAnchor) {
        self.anchor = anchor
    }

    static func open(_ url: URL) async throws -> String? {
        #if os(iOS)
            guard let anchor = UIApplication.shared.connectedScenes
                .compactMap({ $0 as? UIWindowScene })
                .filter({ $0.activationState == .foregroundActive })
                .flatMap(\.windows)
                .first(where: \.isKeyWindow) else { throw AuthError.Platform }
        #else
            // The browser sheet attaches to the active window, or stands alone without one.
            let anchor = NSApplication.shared.keyWindow ?? NSApplication.shared.mainWindow
                ?? ASPresentationAnchor()
        #endif
        return try await SystemBrowserAuthorization(anchor: anchor).authorize(url)
    }

    func presentationAnchor(for _: ASWebAuthenticationSession) -> ASPresentationAnchor {
        self.anchor
    }

    /// The platform name in callback paths and debug schemes, matching the core's native platform.
    #if os(macOS)
        private static let nativePlatform = "macos"
    #else
        private static let nativePlatform = "ios"
    #endif
    private static let httpsCallbackPath = "/auth/callback/\(nativePlatform)"

    private static func sessionCallback(for url: URL) throws -> ASWebAuthenticationSession
        .Callback
    {
        guard let redirect = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems?
            .first(where: { $0.name == "redirect_uri" })?.value,
            let redirectURL = URL(string: redirect)
        else {
            throw AuthError.InvalidCallback
        }
        if let components = URLComponents(url: redirectURL, resolvingAgainstBaseURL: false),
           components.scheme?.lowercased() == "https",
           let host = components.host, !host.isEmpty,
           components.port == nil,
           components.user == nil,
           components.password == nil,
           components.query == nil,
           components.fragment == nil,
           components.path == Self.httpsCallbackPath
        {
            return .https(host: host, path: Self.httpsCallbackPath)
        }
        #if DEBUG
            if let scheme = redirectURL.scheme,
               ["debug", "test"].map({ "dev.fieldlog.\(Self.nativePlatform)-\($0)" })
                   .contains(scheme),
               redirect == "\(scheme):/oauth2redirect"
            {
                return .customScheme(scheme)
            }
        #endif
        throw AuthError.InvalidCallback
    }

    private func authorize(_ url: URL) async throws -> String? {
        let callback = try Self.sessionCallback(for: url)
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                guard !Task.isCancelled else {
                    continuation.resume(throwing: CancellationError())
                    return
                }
                self.continuation = continuation
                let session = ASWebAuthenticationSession(
                    url: url,
                    callback: callback
                ) { @Sendable [weak self] callback, error in
                    // macOS calls this off the main thread, so it must not inherit main-actor isolation.
                    Task { @MainActor in self?.finish(callback: callback, error: error) }
                }
                self.session = session
                session.presentationContextProvider = self
                if !session.start() {
                    self.finish(callback: nil, error: AuthError.Platform)
                }
            }
        } onCancel: {
            Task { @MainActor in
                self.session?.cancel()
                self.finish(callback: nil, error: CancellationError())
            }
        }
    }

    private func finish(callback: URL?, error: (any Error)?) {
        guard let continuation else { return }
        self.continuation = nil
        self.session = nil
        if let callback {
            continuation.resume(returning: callback.absoluteString)
        } else if let error = error as? ASWebAuthenticationSessionError,
                  error.code == .canceledLogin
        {
            continuation.resume(returning: nil)
        } else {
            continuation.resume(throwing: error ?? AuthError.Platform)
        }
    }
}

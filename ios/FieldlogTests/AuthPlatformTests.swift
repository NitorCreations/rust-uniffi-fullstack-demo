@testable import Fieldlog
import Foundation
import Testing

@Suite(.timeLimit(.minutes(1)))
struct AuthPlatformTests {
    #if os(macOS)
        static let opensBrowserSessionsWithoutPrompting = false
    #else
        static let opensBrowserSessionsWithoutPrompting = true
    #endif

    @Test func keychainPersistsReplacesAndRemovesSecretsWithoutSharingServices() throws {
        let service = "dev.fieldlog.tests.\(UUID().uuidString)"
        let first = IOSAuthPlatform(service: service)
        let reopened = IOSAuthPlatform(service: service)
        let other = IOSAuthPlatform(service: "\(service).other")
        let key = "refresh-token"
        defer { try? first.clearSecret(key: key) }

        #expect(try first.loadSecret(key: key) == nil)
        try first.saveSecret(key: key, value: "first")
        #expect(try reopened.loadSecret(key: key) == "first")
        #expect(try other.loadSecret(key: key) == nil)
        try reopened.saveSecret(key: key, value: "rotated")
        #expect(try first.loadSecret(key: key) == "rotated")
        try first.clearSecret(key: key)
        try first.clearSecret(key: key)
        #expect(try reopened.loadSecret(key: key) == nil)
    }

    @Test func clearingAllSecretsKeepsOtherServices() throws {
        let service = "dev.fieldlog.tests.\(UUID().uuidString)"
        let platform = IOSAuthPlatform(service: service)
        let other = IOSAuthPlatform(service: "\(service).other")
        defer {
            try? platform.clearAllSecrets()
            try? other.clearAllSecrets()
        }

        try platform.saveSecret(key: "first", value: "1")
        try platform.saveSecret(key: "second", value: "2")
        try other.saveSecret(key: "first", value: "kept")
        try platform.clearAllSecrets()
        try platform.clearAllSecrets()
        #expect(try platform.loadSecret(key: "first") == nil)
        #expect(try platform.loadSecret(key: "second") == nil)
        #expect(try other.loadSecret(key: "first") == "kept")
    }

    @Test func browserRejectsInsecureOrInvalidAuthorizationURLs() async {
        let platform = IOSAuthPlatform()
        for url in ["http://localhost:8180/auth", "not a URL"] {
            await #expect(throws: AuthError.Platform) {
                try await platform.authorize(url: url)
            }
        }
    }

    /// macOS asks the person at the Mac to allow every browser sign-in before the session opens,
    /// so this runs on iOS, where the simulator opens the session without a prompt.
    /// The cancellation code is shared, so the iOS run covers the Mac app too.
    @Test(.enabled(if: Self.opensBrowserSessionsWithoutPrompting))
    func cancellingAnOpenBrowserSignInStopsTheSession() async throws {
        let platform = IOSAuthPlatform()
        var address = try #require(URLComponents(string: "https://identity.example.test/auth"))
        #if os(macOS)
            let redirect = "dev.fieldlog.macos-debug:/oauth2redirect"
        #else
            let redirect = "dev.fieldlog.ios-debug:/oauth2redirect"
        #endif
        address.queryItems = [URLQueryItem(name: "redirect_uri", value: redirect)]
        let url = try #require(address.url).absoluteString
        let authorization = Task {
            try await platform.authorize(url: url)
        }
        try await Task.sleep(for: .seconds(1))
        authorization.cancel()
        let result = await authorization.result
        #expect(throws: CancellationError.self) {
            try result.get()
        }
    }
}

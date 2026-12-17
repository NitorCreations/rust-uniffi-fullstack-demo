import Foundation
import Observation
#if os(iOS)
    import UIKit
#endif

@MainActor
protocol AccountAuthenticating: AnyObject {
    func accountScope() throws -> String
    func accountProfile() throws -> AccountProfile
    func accountManagementURL() -> URL?
    func signIn(intent: SignInIntent) async throws
    func signOut() async throws
}

/// Presentation state only. The core owns the receipt and the durable cleanup obligation.
enum AccountErasure: Equatable {
    case verifying, checking, unavailable, unconfirmed, providerPending, credentialFailure,
         fileFailure, complete
}

/// Only an explicit deletion confirmation may open browser authorization during recovery.
enum ErasureRequest { case status, authorizeRetry }

@MainActor
struct AccountServices {
    typealias MakeTransport = @MainActor () throws -> AccountTransport

    let makeSession: (String) throws -> any AccountAuthenticating
    let makeClient: (String, (any AccountAuthenticating)?, String?) throws -> any FieldlogServing
    let makeStore: (String, String?) throws -> any OfflineStoring
    let makeLocal: () throws -> (notebook: any LocalNotebooking, store: any OfflineStoring)
    let hasErasure: () throws -> Bool
    let erase: @MainActor (any FieldlogServing) async throws -> EraseState
    let recoverErasure: @MainActor (String, String, ErasureRequest) async throws -> EraseState
    let isProtectedDataAvailable: () -> Bool
    let clearOrphanedSecrets: () -> Void
    let makeSyncEngine: @MainActor (any FieldlogServing, any OfflineStoring)
        -> (any SyncControlling)?

    init(
        makeSession: @escaping (String) throws -> any AccountAuthenticating,
        makeClient: @escaping (String, (any AccountAuthenticating)?, String?) throws
            -> any FieldlogServing,
        makeStore: @escaping (String, String?) throws -> any OfflineStoring,
        makeLocal: @escaping () throws -> (
            notebook: any LocalNotebooking,
            store: any OfflineStoring
        ),
        hasErasure: @escaping () throws -> Bool,
        erase: @escaping @MainActor (any FieldlogServing) async throws -> EraseState,
        recoverErasure: @escaping @MainActor (String, String, ErasureRequest) async throws
            -> EraseState,
        isProtectedDataAvailable: @escaping () -> Bool = { true },
        clearOrphanedSecrets: @escaping () -> Void = {},
        makeSyncEngine: @escaping @MainActor (any FieldlogServing, any OfflineStoring)
            -> (any SyncControlling)? = { _, _ in nil }
    ) {
        self.makeSession = makeSession
        self.makeClient = makeClient
        self.makeStore = makeStore
        self.makeLocal = makeLocal
        self.hasErasure = hasErasure
        self.erase = erase
        self.recoverErasure = recoverErasure
        self.isProtectedDataAvailable = isProtectedDataAvailable
        self.clearOrphanedSecrets = clearOrphanedSecrets
        self.makeSyncEngine = makeSyncEngine
    }

    /// Uses `offlineDirectory` for offline stores and local-only notes,
    /// or `Application Support/FieldlogOffline` when it is `nil`.
    /// Creates the sign-in transport for each session with `makeTransport`.
    static func live(
        offlineDirectory: URL? = nil,
        makeTransport: @escaping MakeTransport = { try AccountTransport() }
    ) -> Self {
        let directory = { try Self.privateDirectory(offlineDirectory) }
        return Self(
            makeSession: { issuer in
                let transport = try makeTransport()
                return try NativeAccountSession(
                    session: transport.createSession(issuer: issuer), transport: transport
                )
            },
            makeClient: { address, session, scope in
                guard let session else { return try makeBackendClient(address) }
                guard let native = session as? NativeAccountSession, let scope
                else { throw FieldlogFailure.authentication }
                return try native.transport.createClient(
                    address: address,
                    session: native.session,
                    scope: scope
                )
            },
            makeStore: { address, scope in
                let path = try directory().path
                if let scope {
                    return try OfflineStore.newForAccount(
                        directory: path, backendUrl: address, accountScope: scope
                    )
                }
                return try OfflineStore(directory: path, backendUrl: address)
            },
            makeLocal: {
                let path = try directory().path
                return try (LocalNotebook(directory: path), OfflineStore.newLocal(directory: path))
            },
            hasErasure: { try accountErasurePending(directory: directory().path) },
            erase: { client in
                guard let client = client as? FieldlogClient
                else { throw FieldlogFailure.signInRequired }
                return try await client.eraseAccount(directory: directory().path)
            },
            recoverErasure: { issuer, address, request in
                let transport = try makeTransport()
                return try await transport.resumeErasure(
                    session: transport.createSession(issuer: issuer),
                    directory: directory().path,
                    address: address,
                    request: request
                )
            },
            isProtectedDataAvailable: {
                #if os(iOS)
                    UIApplication.shared.isProtectedDataAvailable
                #else
                    // The Mac app's sandbox container is readable whenever the user is logged in.
                    true
                #endif
            },
            clearOrphanedSecrets: {
                if let transport = try? makeTransport() {
                    transport.clearAllSecrets()
                }
            }
        )
    }

    /// Creates the offline directory and excludes it from backups.
    private static func privateDirectory(_ configured: URL?) throws -> URL {
        var directory = try configured ?? FileManager.default.url(
            for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil,
            create: true
        ).appending(path: "FieldlogOffline", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        #if os(iOS)
            try FileManager.default.setAttributes(
                [.protectionKey: FileProtectionType.complete],
                ofItemAtPath: directory.path
            )
        #endif
        var resources = URLResourceValues()
        resources.isExcludedFromBackup = true
        try directory.setResourceValues(resources)
        return directory
    }
}

@MainActor
private final class NativeAccountSession: AccountAuthenticating {
    let session: AuthSession
    let transport: AccountTransport

    init(session: AuthSession, transport: AccountTransport) {
        self.session = session
        self.transport = transport
    }

    func accountScope() throws -> String {
        try self.session.accountScope()
    }

    func accountProfile() throws -> AccountProfile {
        try self.session.accountProfile()
    }

    func accountManagementURL() -> URL? {
        self.session.accountManagementUrl().flatMap(URL.init(string:))
    }

    func signIn(intent: SignInIntent) async throws {
        try await self.session.signInWith(intent: intent)
    }

    func signOut() async throws {
        try await self.session.signOut()
    }
}

enum AccountDeployment {
    case development
    case release(ReleaseConfiguration)
    case invalidRelease
}

/// How the user chose to use the app on the welcome screen.
enum AccountStart: String {
    /// Signed in, or a debug build's development mode.
    case account
    /// Notes stay on this device unless the user chooses to move them.
    case local
}

@MainActor
@Observable
final class FieldlogAccount {
    private struct Connection {
        let model: FieldlogModel
        let session: (any AccountAuthenticating)?
        let signedIn: Bool
        var scope: String?
        var client: (any FieldlogServing)?
    }

    private static let backendKey = "backendURL"
    private static let issuerKey = "authIssuer"
    private static let signInRequiredKey = "authSignInRequired"
    private static let installedKey = "fieldlogInstalled"
    private static let downloadTargetKey = "deviceAccountStore"
    /// The defaults key that stores the user's ``AccountStart``.
    static let startKey = "accountStart"

    private(set) var backendOverride: String
    private(set) var issuer: String
    private(set) var signedIn = false
    private(set) var isBusy = false
    private(set) var model: FieldlogModel
    private(set) var start: AccountStart?
    private(set) var profile: AccountProfile?
    private(set) var erasure: AccountErasure?
    private(set) var erasureFailure: FieldlogFailure?
    private(set) var awaitingProtectedData = false

    private let defaultURL: String?
    private let defaultIssuer: String?
    private let deployment: AccountDeployment
    private var downloadTarget: [String]?
    private let defaults: UserDefaults
    private let services: AccountServices
    private var session: (any AccountAuthenticating)?
    private var accountScope: String?
    private var client: (any FieldlogServing)?
    private var signInRequired: Bool

    /// `defaultIssuer` is the development identity provider used when no issuer is saved.
    init(
        defaultURL: String?,
        defaultIssuer: String? = nil,
        defaults: UserDefaults = .standard,
        services: AccountServices = .live(),
        deployment: AccountDeployment = .development
    ) {
        self.defaults = defaults
        self.downloadTarget = defaults.stringArray(forKey: Self.downloadTargetKey)
        self.services = services
        self.deployment = deployment
        self.start = defaults.string(forKey: Self.startKey).flatMap(AccountStart.init)
        switch deployment {
            case .development:
                self.defaultURL = defaultURL
                self.defaultIssuer = defaultIssuer
                self.backendOverride = defaults.string(forKey: Self.backendKey) ?? ""
                self.issuer = defaults.string(forKey: Self.issuerKey) ?? ""
                self.signInRequired = defaults.bool(forKey: Self.signInRequiredKey)
            case let .release(configuration):
                self.defaultURL = configuration.apiBaseUrl
                self.defaultIssuer = configuration.oidcIssuer
                self.backendOverride = ""
                self.issuer = configuration.oidcIssuer
                self.signInRequired = defaults.bool(forKey: Self.signInRequiredKey)
                    && defaults.string(forKey: Self.issuerKey) == configuration.oidcIssuer
            case .invalidRelease:
                self.defaultURL = nil
                self.defaultIssuer = nil
                self.backendOverride = ""
                self.issuer = ""
                self.signInRequired = false
        }
        self.model = FieldlogModel(client: nil, configurationError: .notConfigured)
        guard self.services.isProtectedDataAvailable() else {
            self.awaitingProtectedData = true
            return
        }
        self.finishLaunch()
    }

    /// Runs one background sync pass with the account's current notebook.
    /// While the device is locked the offline store is unreadable, so the pass asks to run again later.
    func backgroundPass() async -> BackgroundSyncResult {
        self.resumeWhenProtectedDataAvailable()
        guard !self.awaitingProtectedData else { return .retryLater(delaySecs: 0) }
        guard self.erasure == nil else { return .done }
        return await self.model.backgroundPass()
    }

    /// Completes launch once `FileProtectionType.complete` storage and Keychain become readable.
    func resumeWhenProtectedDataAvailable() {
        guard self.awaitingProtectedData, self.services.isProtectedDataAvailable() else { return }
        self.awaitingProtectedData = false
        self.finishLaunch()
    }

    private func finishLaunch() {
        if !self.defaults.bool(forKey: Self.installedKey) {
            self.services.clearOrphanedSecrets()
            self.defaults.set(true, forKey: Self.installedKey)
        }
        do {
            if try self.services.hasErasure() {
                self.erasure = .checking
                return
            }
        } catch {
            self.erasure = .unavailable
            return
        }
        self.restoreConnection()
    }

    private func restoreConnection() {
        if case .invalidRelease = self.deployment {
            self.model = FieldlogModel(client: nil, configurationError: .releaseConfiguration)
        } else {
            self.installPreferred(self.connection(address: self.address, issuer: self.issuer))
            if self.signedIn, self.start != .account {
                self.choose(.account)
            }
        }
    }

    var defaultBackendURL: String? {
        self.defaultURL
    }

    /// The welcome screen shows until the user signs in or chooses how to continue.
    var showsWelcome: Bool {
        self.start == nil && !self.signedIn
    }

    /// The issuer that sign-in uses: the saved one, or the build's default.
    var signInIssuer: String {
        self.issuer.isEmpty ? self.defaultIssuer ?? "" : self.issuer
    }

    /// Only offer interactive sign-in when both HTTPS endpoints are configured.
    func canSignIn(issuer: String? = nil, backend: String? = nil) -> Bool {
        Self.isHTTPS(issuer ?? self.signInIssuer) && Self.isHTTPS(backend ?? self.address ?? "")
    }

    /// Includes the backend so a development account on a different server is distinguishable.
    var transferDestination: String? {
        guard self.signedIn, let address, let scope = self.accountScope else { return nil }
        let identity = self.profile?.email ?? self.profile?.displayName ?? String(scope.prefix(12))
        return "\(identity) (\(address))"
    }

    var accountManagementURL: URL? {
        self.signedIn ? self.session?.accountManagementURL() : nil
    }

    /// Keeps notes on this device unless the user chooses to move them.
    func continueWithoutAccount() {
        guard self.erasure == nil, !self.isBusy, !self.signedIn else { return }
        self.choose(.local)
        self.install(self.localConnection())
    }

    func saveBackend(_ address: String) throws {
        guard !self.isBusy, self.erasure == nil else { throw FieldlogFailure.busy }
        let trimmed = address.trimmingCharacters(in: .whitespacesAndNewlines)
        switch self.deployment {
            case .development: break
            case .release where !trimmed.isEmpty: throw FieldlogFailure.releaseBackendFixed
            case .release: break
            case .invalidRelease: throw FieldlogFailure.releaseConfiguration
        }
        guard trimmed != self.backendOverride || self.model.configurationError != nil
        else { return }
        let resolved = trimmed.isEmpty ? self.defaultURL : trimmed
        let replacement = self.connection(address: resolved, issuer: self.issuer)
        if let failure = replacement.model.configurationError,
           failure != .notConfigured, failure != .signInRequired
        {
            throw failure
        }
        self.backendOverride = trimmed
        self.defaults.set(trimmed, forKey: Self.backendKey)
        self.installPreferred(replacement)
    }

    /// Signs in with `issuer`, or with ``signInIssuer`` when it is `nil`,
    /// opening the identity provider's page for `intent`.
    /// Signing in never authorizes a device notebook transfer.
    func signIn(issuer input: String? = nil, intent: SignInIntent = .signIn) async throws {
        guard !self.isBusy, self.erasure == nil else { throw FieldlogFailure.busy }
        let issuer = (input ?? self.signInIssuer).trimmingCharacters(in: .whitespacesAndNewlines)
        switch self.deployment {
            case .development: break
            case let .release(configuration) where issuer != configuration.oidcIssuer:
                throw FieldlogFailure.releaseIssuerFixed
            case .release: break
            case .invalidRelease: throw FieldlogFailure.releaseConfiguration
        }
        guard Self.isHTTPS(issuer) else { throw FieldlogFailure.invalidIssuer }
        guard let address = self.address else { throw FieldlogFailure.notConfigured }
        guard Self.isHTTPS(address) else { throw FieldlogFailure.httpsRequired }
        let candidate = try self.services.makeSession(issuer)
        self.isBusy = true
        defer { self.isBusy = false }
        self.model.stop()
        self.model = FieldlogModel(client: nil, configurationError: .signInRequired)
        self.signedIn = false
        do {
            try await candidate.signIn(intent: intent)
        } catch {
            self.installPreferred(self.connection(address: address, issuer: self.issuer))
            throw error
        }
        self.issuer = issuer
        self.signInRequired = false
        self.defaults.set(issuer, forKey: Self.issuerKey)
        self.defaults.set(false, forKey: Self.signInRequiredKey)
        self.choose(.account)
        self.install(self.connection(address: address, issuer: issuer))
        if let failure = self.model.configurationError {
            throw failure
        }
    }

    func signOut() async throws {
        guard !self.isBusy, self.erasure == nil else { throw FieldlogFailure.busy }
        guard let session = self.session else { throw FieldlogFailure.signInRequired }
        self.isBusy = true
        defer { self.isBusy = false }
        let address = self.address
        let scope = self.accountScope
        self.model.stop()
        self.model = FieldlogModel(client: nil, configurationError: .signInRequired)
        self.signedIn = false
        do {
            try await session.signOut()
        } catch {
            self.installPreferred(self.connection(address: self.address, issuer: self.issuer))
            throw error
        }
        self.releaseTransfer(address: address, scope: scope)
        self.signedOut()
    }

    /// Stops replay before the core opens fresh same-account authorization in the system browser.
    func deleteAccount() async throws {
        guard !self.isBusy, self.erasure == nil else { throw FieldlogFailure.busy }
        guard self.signedIn, let client else { throw FieldlogFailure.signInRequired }
        self.isBusy = true
        defer { self.isBusy = false }
        self.model.stop()
        self.model = FieldlogModel(client: nil, configurationError: .signInRequired)
        self.signedIn = false
        self.profile = nil
        self.session = nil
        self.client = nil
        self.erasure = .verifying
        do {
            try await self.applyErasure(self.services.erase(client))
        } catch EraseError.Cancelled {
            try self.restoreBeforeErasure(.signInCancelled)
        } catch EraseError.IdentityMismatch {
            try self.restoreBeforeErasure(.wrongDeletionAccount)
        } catch EraseError.Reauthentication {
            try self.restoreBeforeErasure(.authentication)
        } catch {
            self.signedOut()
            self.erasure = .unavailable
        }
    }

    /// Only errors guaranteed to precede the durable obligation may restore the old scope.
    private func restoreBeforeErasure(_ failure: FieldlogFailure) throws {
        self.erasure = nil
        self.restoreConnection()
        throw failure
    }

    /// Reads the saved receipt and retries only the cleanup owned by this device.
    func recoverErasure(_ request: ErasureRequest = .status) async {
        guard self.erasure != nil, self.erasure != .complete, !self.isBusy,
              request == .status || self.erasure == .unconfirmed else { return }
        self.erasureFailure = nil
        self.isBusy = true
        defer { self.isBusy = false }
        do {
            guard try self.services.hasErasure() else {
                self.erasure = nil
                self.restoreConnection()
                return
            }
            guard let address = self.address,
                  !self.issuer.isEmpty else { throw FieldlogFailure.notConfigured }
            try await self.applyErasure(self.services.recoverErasure(self.issuer, address, request))
        } catch EraseError.Cancelled where request == .authorizeRetry {
            self.erasure = .unconfirmed
        } catch EraseError.IdentityMismatch where request == .authorizeRetry {
            self.erasure = .unconfirmed
            self.erasureFailure = .wrongRetryAccount
        } catch EraseError.Reauthentication where request == .authorizeRetry {
            self.erasure = .unconfirmed
            self.erasureFailure = .authentication
        } catch {
            self.erasure = .unavailable
        }
    }

    func dismissErasure() {
        guard self.erasure == .complete else { return }
        self.erasure = nil
    }

    private func applyErasure(_ state: EraseState) {
        self.signedOut()
        self.erasure = switch state {
            case .none: .unavailable
            case .unconfirmed: .unconfirmed
            case .providerPending: .providerPending
            case .credentialFailure: .credentialFailure
            case .fileFailure: .fileFailure
            case .complete: .complete
        }
    }

    var canRemoveDownloads: Bool {
        !self.signedIn && self.downloadTarget?.count == 2
    }

    /// Clears only the last account's downloaded snapshot, never its journal or device-only notebook.
    func removeDownloads() throws {
        guard self.canRemoveDownloads, !self.isBusy, self.erasure == nil,
              let target = self.downloadTarget,
              let address = target.first,
              let scope = target.last else { throw FieldlogFailure.busy }
        try self.services.makeStore(address, scope).cacheEntries(entries: [])
        self.downloadTarget = nil
        self.defaults.removeObject(forKey: Self.downloadTargetKey)
    }

    /// Persist rejection before publishing a content-free replacement model.
    func requireSignIn() {
        guard self.erasure == nil, !self.issuer.isEmpty, !self.isBusy else { return }
        self.signInRequired = true
        self.defaults.set(true, forKey: Self.signInRequiredKey)
        self.choose(.account)
        self.install(self.connection(address: self.address, issuer: self.issuer))
    }

    func useDevelopmentMode() async throws {
        guard !self.isBusy, self.erasure == nil else { throw FieldlogFailure.busy }
        guard case .development = self.deployment,
              !self.signedIn else { throw FieldlogFailure.signInRequired }
        guard !self.issuer.isEmpty else {
            self.choose(.account)
            self.install(self.connection(address: self.address, issuer: ""))
            return
        }
        self.isBusy = true
        defer { self.isBusy = false }
        self.model.stop()
        let active = try self.session ?? self.services.makeSession(self.issuer)
        try await active.signOut()
        let replacement = self.connection(address: self.address, issuer: "")
        if let failure = replacement.model.configurationError,
           failure != .notConfigured
        {
            throw failure
        }
        self.issuer = ""
        self.signInRequired = false
        self.defaults.removeObject(forKey: Self.issuerKey)
        self.defaults.removeObject(forKey: Self.signInRequiredKey)
        self.choose(.account)
        self.install(replacement)
    }

    /// Shows the welcome screen again so developers can repeat the first-run flow.
    func returnToWelcome() {
        guard self.erasure == nil, !self.isBusy, !self.signedIn else { return }
        self.choose(nil)
    }

    private var address: String? {
        self.backendOverride.isEmpty ? self.defaultURL : self.backendOverride
    }

    private func choose(_ start: AccountStart?) {
        self.start = start
        // Keychain restores a signed-in notebook. Persist only choices that apply without a session.
        // A separate signed-in preference can outlive credential deletion if the app terminates.
        let authenticated = start == .account && !self.issuer.isEmpty && !self.signInRequired
        self.defaults.set(authenticated ? nil : start?.rawValue, forKey: Self.startKey)
    }

    /// Lets another account take device notes that were waiting to move to the signed-out account.
    ///
    /// A failure keeps them reserved for that account until it signs in again.
    private func releaseTransfer(address: String?, scope: String?) {
        guard let address, let scope,
              let store = try? self.services.makeStore(address, scope),
              let local = try? self.services.makeLocal() else { return }
        try? local.notebook.releaseTransfer(from: store)
    }

    private func signedOut() {
        self.model = FieldlogModel(client: nil, configurationError: .signInRequired)
        self.session = nil
        self.accountScope = nil
        self.client = nil
        self.signedIn = false
        self.profile = nil
        self.signInRequired = true
        self.defaults.set(true, forKey: Self.signInRequiredKey)
        self.choose(nil)
    }

    /// Installs local-only notes instead of an account the user is not signed in to.
    private func installPreferred(_ connection: Connection) {
        if self.start == .local, !connection.signedIn {
            self.install(self.localConnection())
        } else {
            self.install(connection)
        }
    }

    private func install(_ connection: Connection) {
        self.model.stop()
        self.model = connection.model
        let resolvedScope = connection
            .scope ?? (connection.signedIn ? try? connection.session?.accountScope() : nil)
        if connection.signedIn, let scope = resolvedScope, let address {
            self.downloadTarget = [address, scope]
            self.defaults.set(self.downloadTarget, forKey: Self.downloadTargetKey)
            self.model.onRejection = { [weak self] in self?.requireSignIn() }
        }
        self.session = connection.session
        self.accountScope = connection.signedIn ? resolvedScope : nil
        self.signedIn = connection.signedIn
        self.client = connection.client
        self.profile = connection.signedIn ? try? connection.session?.accountProfile() : nil
    }

    private func localConnection() -> Connection {
        do {
            let local = try self.services.makeLocal()
            // Start from the notebook itself, not a snapshot that may still list moved notes.
            try local.store.cacheEntries(entries: local.notebook.localEntries())
            return Connection(
                model: FieldlogModel(
                    client: local.notebook,
                    store: local.store,
                    syncEngine: self.services.makeSyncEngine(local.notebook, local.store)
                ),
                session: nil,
                signedIn: false
            )
        } catch {
            return Connection(
                model: FieldlogModel(client: nil, configurationError: .offlineStorage),
                session: nil,
                signedIn: false
            )
        }
    }

    private func connection(address: String?, issuer: String) -> Connection {
        switch self.deployment {
            case .development: break
            case let .release(configuration)
            where address != configuration.apiBaseUrl || issuer != configuration.oidcIssuer:
                return Connection(
                    model: FieldlogModel(client: nil, configurationError: .releaseConfiguration),
                    session: nil,
                    signedIn: false
                )
            case .release: break
            case .invalidRelease:
                return Connection(
                    model: FieldlogModel(client: nil, configurationError: .releaseConfiguration),
                    session: nil,
                    signedIn: false
                )
        }
        guard let address else {
            return Connection(model: FieldlogModel(client: nil, configurationError: .notConfigured),
                              session: nil, signedIn: false)
        }
        var session: (any AccountAuthenticating)?
        var scope: String?
        if !issuer.isEmpty {
            guard Self.isHTTPS(issuer) else {
                return Connection(
                    model: FieldlogModel(client: nil, configurationError: .invalidIssuer),
                    session: nil,
                    signedIn: false
                )
            }
            guard Self.isHTTPS(address) else {
                return Connection(
                    model: FieldlogModel(client: nil, configurationError: .httpsRequired),
                    session: nil,
                    signedIn: false
                )
            }
            do {
                let active = try self.services.makeSession(issuer)
                session = active
                if self.signInRequired {
                    return Connection(
                        model: FieldlogModel(client: nil, configurationError: .signInRequired),
                        session: session,
                        signedIn: false
                    )
                }
                scope = try active.accountScope()
            } catch AuthError.NotSignedIn {
                return Connection(
                    model: FieldlogModel(client: nil, configurationError: .signInRequired),
                    session: session,
                    signedIn: false
                )
            } catch let failure as FieldlogFailure {
                return Connection(
                    model: FieldlogModel(client: nil, configurationError: failure),
                    session: session,
                    signedIn: false
                )
            } catch {
                return Connection(
                    model: FieldlogModel(client: nil, configurationError: .authentication),
                    session: session,
                    signedIn: false
                )
            }
        }
        let signedIn = scope != nil
        let client: any FieldlogServing
        do {
            client = try self.services.makeClient(address, session, scope)
        } catch FieldlogError.Unauthenticated {
            return Connection(
                model: FieldlogModel(client: nil, configurationError: .signInRequired),
                session: session,
                signedIn: false
            )
        } catch FieldlogError.InvalidInput {
            return Connection(
                model: FieldlogModel(client: nil, configurationError: .invalidBackend),
                session: session,
                signedIn: signedIn
            )
        } catch let failure as FieldlogFailure {
            return Connection(model: FieldlogModel(client: nil, configurationError: failure),
                              session: session, signedIn: signedIn)
        } catch {
            return Connection(
                model: FieldlogModel(client: nil, configurationError: .authentication),
                session: session,
                signedIn: signedIn
            )
        }
        do {
            let store = try self.services.makeStore(address, scope)
            var openNotebook: FieldlogModel.OpenNotebook?
            if let session, let scope {
                let makeLocal = self.services.makeLocal
                openNotebook = {
                    guard try session.accountScope() == scope
                    else { throw FieldlogFailure.signInRequired }
                    return try makeLocal()
                }
            }
            return Connection(
                model: FieldlogModel(
                    client: client,
                    store: store,
                    openNotebook: openNotebook,
                    syncEngine: self.services.makeSyncEngine(client, store)
                ),
                session: session,
                signedIn: signedIn,
                scope: scope,
                client: client
            )
        } catch {
            return Connection(
                model: FieldlogModel(client: nil, configurationError: .offlineStorage),
                session: session,
                signedIn: signedIn
            )
        }
    }

    private static func isHTTPS(_ value: String) -> Bool {
        guard let parts = URLComponents(string: value), parts.scheme?.lowercased() == "https",
              let host = parts.host, !host.isEmpty
        else { return false }
        return parts.user == nil && parts.password == nil && parts.query == nil && parts
            .fragment == nil
    }
}

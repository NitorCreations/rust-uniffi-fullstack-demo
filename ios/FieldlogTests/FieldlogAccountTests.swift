@testable import Fieldlog
import Foundation
import Testing

@Suite(.timeLimit(.minutes(1)))
@MainActor
struct FieldlogAccountTests {
    @Test func queuesStayWithTheirAccountAndBackendAcrossSignOut() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        let anonymous = account.model
        try anonymous.enqueue(fixture.save(title: "Development"))

        try await account.signIn(issuer: "https://identity.example/realm")
        #expect(!anonymous.isConfigured)
        #expect(account.signedIn)
        #expect(account.model.pendingCount == 0)
        #expect(fixture.clientScopes.last == "account-a")
        #expect(fixture.storeScopes.last == "account-a")
        try account.model.enqueue(fixture.save(title: "Account A"))
        let first = account.model

        try await account.signOut()
        #expect(!first.isConfigured)
        #expect(account.model.configurationError == .signInRequired)
        #expect(account.model.pendingCount == 0)
        fixture.session.nextScope = "account-b"
        try await account.signIn(issuer: "https://identity.example/realm")
        #expect(account.model.pendingCount == 0)
        try account.model.enqueue(fixture.save(title: "Account B"))

        try account.saveBackend("https://second.example")
        #expect(account.model.pendingCount == 0)
        try account.saveBackend("")
        await account.model.finishLoading()
        #expect(account.model.pending.map(\.title) == ["Account B"])

        try await account.signOut()
        fixture.session.nextScope = "account-a"
        try await account.signIn(issuer: "https://identity.example/realm")
        await account.model.finishLoading()
        #expect(account.model.pending.map(\.title) == ["Account A"])
        try await account.signOut()
        try await account.useDevelopmentMode()
        await account.model.finishLoading()
        #expect(account.model.pending.map(\.title) == ["Development"])
    }

    @Test func rejectedSessionRequiresSignInEvenAfterReopening() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        try await account.signIn(issuer: "https://identity.example/realm")
        let model = account.model
        var reads = fixture.client.reads.stream.makeAsyncIterator()
        let refresh = Task { await model.refresh() }
        let request = try #require(await reads.next())
        fixture.client.failRead(request, with: FieldlogError.Unauthenticated)
        await refresh.value
        #expect(model.requiresSignIn)

        account.requireSignIn()
        #expect(!model.isConfigured)
        #expect(account.model.configurationError == .signInRequired)
        let reopened = fixture.account()
        #expect(!reopened.signedIn)
        #expect(reopened.start == .account)
        #expect(reopened.model.configurationError == .signInRequired)
        #expect(reopened.model.pending.isEmpty && reopened.model.entries.isEmpty)
        try reopened.removeDownloads()
        try await reopened.signIn(issuer: "https://identity.example/realm")
        #expect(reopened.signedIn)
    }

    @Test func cancelledSignInRestoresThePreviousQueueAndInsecureURLsAreRejected() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        try account.model.enqueue(fixture.save(title: "Unsent"))
        fixture.session.cancelSignIn = true
        await #expect(throws: AuthError.Cancelled) {
            try await account.signIn(issuer: "https://identity.example/realm")
        }
        await account.model.finishLoading()
        #expect(account.model.pending.map(\.title) == ["Unsent"])
        #expect(!account.signedIn)
        await #expect(throws: FieldlogFailure.invalidIssuer) {
            try await account.signIn(issuer: "http://identity.example/realm")
        }
        try account.saveBackend("http://localhost:8080")
        await #expect(throws: FieldlogFailure.httpsRequired) {
            try await account.signIn(issuer: "https://identity.example/realm")
        }
    }

    @Test func leavingALockedAccountClearsItsSessionBeforeDevelopmentMode() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        try await account.signIn(issuer: "https://identity.example/realm")
        account.requireSignIn()
        let reopened = fixture.account()
        fixture.session.failSignOut = true
        await #expect(throws: AuthError.Platform) {
            try await reopened.useDevelopmentMode()
        }
        #expect(!reopened.issuer.isEmpty)
        #expect(reopened.model.configurationError == .signInRequired)
        #expect(fixture.session.scope == "account-a")
        fixture.session.failSignOut = false
        try await reopened.useDevelopmentMode()
        #expect(fixture.session.scope == nil)
        #expect(reopened.issuer.isEmpty)
    }

    @Test func signingOutStopsAnInFlightReplayWithoutDiscardingTheQueue() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        try await account.signIn(issuer: "https://identity.example/realm")
        let original = account.model
        try original.enqueue(fixture.save(title: "Pending"))
        let started = AsyncStream<Void>.makeStream()
        var requests = started.stream.makeAsyncIterator()
        var response: CheckedContinuation<LogEntry, any Error>?
        fixture.client.save = { _, _, _ in
            try await withCheckedThrowingContinuation { continuation in
                response = continuation
                started.continuation.yield(())
            }
        }
        let replay = Task { await original.syncPending() }
        _ = await requests.next()
        try await account.signOut()
        #expect(!original.isConfigured)
        response?.resume(returning: LogEntry(
            id: newEntryId(), title: "Pending", note: nil, createdAt: Date(), location: nil,
            photos: []
        ))
        await replay.value
        fixture.session.nextScope = "account-b"
        try await account.signIn(issuer: "https://identity.example/realm")
        #expect(account.model.pendingCount == 0)
        try await account.signOut()
        fixture.session.nextScope = "account-a"
        try await account.signIn(issuer: "https://identity.example/realm")
        await account.model.finishLoading()
        #expect(account.model.pending.map(\.title) == ["Pending"])
    }

    @Test func invalidDevelopmentTLSIsReportedWithoutOpeningAnotherAccount() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        fixture.sessionFailure = FieldlogFailure.developmentTLS
        await #expect(throws: FieldlogFailure.developmentTLS) {
            try await account.signIn(issuer: "https://identity.example/realm")
        }
        #expect(account.model.isConfigured)
        #expect(!account.signedIn)

        fixture.sessionFailure = nil
        try await account.signIn(issuer: "https://identity.example/realm")
        fixture.sessionFailure = FieldlogFailure.developmentTLS
        let reopened = fixture.account()
        #expect(reopened.model.configurationError == .developmentTLS)
        #expect(!reopened.model.isConfigured)
    }

    @Test func releaseIgnoresStoredOverridesAndUsesOnlyItsConfiguredAccount() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        fixture.setStoredSettings(
            backend: "https://old.example",
            issuer: "https://old-identity.example/realm",
            signInRequired: true
        )
        let configuration = ReleaseConfiguration(
            apiBaseUrl: "https://api.example.test/v1/",
            oidcIssuer: "https://identity.example.test"
        )
        let account = fixture.account(deployment: .release(configuration))
        #expect(account.backendOverride.isEmpty)
        #expect(account.issuer == configuration.oidcIssuer)
        #expect(account.model.configurationError == .signInRequired)
        #expect(throws: FieldlogFailure.releaseBackendFixed) {
            try account.saveBackend("https://other.example")
        }
        await #expect(throws: FieldlogFailure.releaseIssuerFixed) {
            try await account.signIn(issuer: "https://other-identity.example/realm")
        }

        try account.saveBackend("")
        try await account.signIn(issuer: configuration.oidcIssuer)
        #expect(account.signedIn)
        #expect(fixture.clientURLs.last == configuration.apiBaseUrl)
        let reopened = fixture.account(deployment: .release(configuration))
        #expect(reopened.signedIn)
        try await reopened.signOut()
        await #expect(throws: FieldlogFailure.signInRequired) {
            try await reopened.useDevelopmentMode()
        }
        #expect(reopened.issuer == configuration.oidcIssuer)
        #expect(fixture.account(deployment: .release(configuration)).model
            .configurationError == .signInRequired)
    }

    @Test func releaseDoesNotRestoreALockedSessionForItsConfiguredIssuer() {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let configuration = ReleaseConfiguration(
            apiBaseUrl: "https://api.example.test/v1/",
            oidcIssuer: "https://identity.example.test"
        )
        fixture.setStoredSettings(
            backend: "",
            issuer: configuration.oidcIssuer,
            signInRequired: true
        )
        fixture.session.scope = "account-a"
        let account = fixture.account(deployment: .release(configuration))
        #expect(!account.signedIn)
        #expect(account.model.configurationError == .signInRequired)
        #expect(fixture.clientURLs.isEmpty)
    }

    @Test func storedSettingsThatCannotConnectReportTheirCause() {
        let https = "https://identity.example/realm"
        let cases: [(FieldlogFailure, (AccountFixture) -> Void)] = [
            (.invalidIssuer, { $0.setStoredSettings(
                backend: "",
                issuer: "http://identity.example/realm",
                signInRequired: false
            ) }),
            (.httpsRequired, { $0.setStoredSettings(
                backend: "http://localhost:8080",
                issuer: https,
                signInRequired: false
            ) }),
            (.authentication, {
                $0.setStoredSettings(backend: "", issuer: https, signInRequired: false)
                $0.sessionFailure = AuthError.Platform
            }),
            (.signInRequired, { $0.clientFailure = FieldlogError.Unauthenticated }),
            (.invalidBackend, { $0.clientFailure = FieldlogError.InvalidInput(detail: "url") }),
            (.authentication, { $0.clientFailure = AuthError.Provider }),
            (.offlineStorage, { $0.storeFailure = OfflineError.Storage }),
        ]
        for (expected, configure) in cases {
            let fixture = AccountFixture()
            defer { fixture.cleanUp() }
            configure(fixture)
            let account = fixture.account()
            #expect(account.model.configurationError == expected)
            #expect(!account.signedIn)
        }
    }

    @Test func failedAccountTransitionsKeepTheCurrentAccount() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        try await account.signIn(issuer: "https://identity.example/realm")
        try account.model.enqueue(fixture.save(title: "Signed in"))

        fixture.session.failSignOut = true
        await #expect(throws: AuthError.Platform) {
            try await account.signOut()
        }
        #expect(account.signedIn)
        await account.model.finishLoading()
        #expect(account.model.pending.map(\.title) == ["Signed in"])

        fixture.session.failSignOut = false
        try await account.signOut()
        fixture.clientFailure = FieldlogError.InvalidInput(detail: "url")
        await #expect(throws: FieldlogFailure.invalidBackend) {
            try await account.useDevelopmentMode()
        }
        #expect(account.issuer == "https://identity.example/realm")
    }

    @Test func signInReportsStorageFailureAfterTheProviderAccepts() async {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        fixture.storeFailure = OfflineError.Storage
        await #expect(throws: FieldlogFailure.offlineStorage) {
            try await account.signIn(issuer: "https://identity.example/realm")
        }
        #expect(account.issuer == "https://identity.example/realm")
        #expect(!account.model.isConfigured)

        fixture.storeFailure = nil
        let reopened = fixture.account()
        #expect(reopened.signedIn)
        #expect(reopened.model.isConfigured)
    }

    @Test func liveServicesKeepOfflineDataInTheGivenDirectory() throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let directory = root.appending(path: "Offline", directoryHint: .isDirectory)
        let services = AccountServices.live(offlineDirectory: directory)
        let backend = "http://localhost:8080"

        _ = try services.makeClient(backend, nil, nil)
        #expect(throws: FieldlogFailure.invalidBackend) {
            try services.makeClient("ftp://localhost", nil, nil)
        }
        #expect(throws: FieldlogFailure.authentication) {
            try services.makeClient(backend, AccountSessionFake(), "account-a")
        }

        let save = AccountFixture().save(title: "Anonymous")
        try services.makeStore(backend, nil).enqueue(save: save)
        #expect(try services.makeStore(backend, nil).pendingSaves() == [save])
        #expect(try services.makeStore(backend, "account-a").pendingSaves().isEmpty)
        let values = try directory.resourceValues(forKeys: [.isExcludedFromBackupKey])
        #expect(values.isExcludedFromBackup == true)
    }

    @Test func welcomeChoiceIsRememberedUntilSignOut() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        #expect(account.showsWelcome)
        account.continueWithoutAccount()
        #expect(!account.showsWelcome)
        #expect(account.start == .local)
        #expect(account.model.isConfigured)
        #expect(fixture.account().start == .local)

        try await account.signIn(intent: .createAccount)
        #expect(fixture.session.intents == [.createAccount])
        #expect(account.start == .account)
        #expect(account.profile?.email == "ada@example.com")
        #expect(account.accountManagementURL != nil)
        try await account.signOut()
        #expect(account.showsWelcome)
        #expect(account.profile == nil)
        #expect(fixture.account().showsWelcome)
    }

    @Test func clearedCredentialsOverrideThePreSignOutWelcomeChoiceOnRestart() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        try await account.signIn()
        // Model termination after Keychain deletion but before the sign-out preferences reach disk.
        try await fixture.session.signOut()
        let restarted = fixture.account()
        #expect(restarted.showsWelcome)
        #expect(!restarted.signedIn)
        #expect(!restarted.model.isConfigured)
        #expect(restarted.canSignIn())
    }

    @Test func deviceNotesUploadOnlyAfterConfirmingTheSignedInAccount() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        account.continueWithoutAccount()
        try account.model.enqueue(fixture.save(title: "Offline note"))
        await account.model.syncPending()
        #expect(account.model.pendingCount == 0)
        #expect(fixture.client.drafts.isEmpty)

        try await account.signIn()
        await account.model.syncPending()
        #expect(account.model.pending.isEmpty)
        #expect(account.model.localNoteCount == 1)
        #expect(fixture.client.drafts.isEmpty)
        let reopened = fixture.account()
        await reopened.model.finishLoading()
        #expect(reopened.model.localNoteCount == 1)
        #expect(reopened.model.pending.isEmpty)
        try await account.signOut()
        account.continueWithoutAccount()
        await account.model.finishLoading()
        #expect(account.model.entries.map(\.title) == ["Offline note"])
        try await account.signIn()
        try await account.model.confirmLocalTransfer()
        #expect(account.model.pending.map(\.title) == ["Offline note"])
        await account.model.syncPending()
        #expect(fixture.client.drafts.map(\.title) == ["Offline note"])
        #expect(account.model.adoptedNotice == 1)
        account.model.dismissAdoptedNotice()
        #expect(account.model.adoptedNotice == nil)

        try await account.signOut()
        account.continueWithoutAccount()
        #expect(account.model.entries.isEmpty)
    }

    @Test func fullQueueResumesOnlyTheConfirmedSnapshotAfterRestart() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        account.continueWithoutAccount()
        try account.model.enqueue(fixture.save(title: "Confirmed"))
        await account.model.syncPending()
        try await account.signIn()
        for index in 1 ... Int(pendingSaveLimit()) {
            try account.model.enqueue(fixture.save(title: "Account note \(index)"))
        }
        try await account.model.confirmLocalTransfer()
        #expect(account.model.localNoteCount == 1)

        let reopened = fixture.account()
        await reopened.model.syncPending()
        #expect(fixture.client.drafts.map(\.title).last == "Confirmed")
        #expect(reopened.model.localNoteCount == 0)
    }

    @Test func signingOutReleasesNotesWaitingToMoveToThatAccount() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        account.continueWithoutAccount()
        try account.model.enqueue(fixture.save(title: "Confirmed"))
        await account.model.syncPending()
        try await account.signIn()
        for index in 1 ... Int(pendingSaveLimit()) {
            try account.model.enqueue(fixture.save(title: "Account note \(index)"))
        }
        try await account.model.confirmLocalTransfer()
        #expect(account.model.localNoteCount == 1)
        try await account.signOut()

        fixture.session.nextScope = "account-b"
        try await account.signIn()
        #expect(account.model.pendingCount == 0)
        try await account.model.confirmLocalTransfer()
        await account.model.syncPending()
        #expect(fixture.client.drafts.map(\.title) == ["Confirmed"])
        #expect(account.model.localNoteCount == 0)
    }

    @Test func pendingLocalSavesStayDiscoverableAndSeparate() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        account.continueWithoutAccount()
        try account.model.enqueue(fixture.save(title: "Not yet saved to notebook"))
        try await account.signIn()
        await account.model.finishLoading()
        #expect(account.model.hasPendingLocalChanges)
        #expect(account.model.hasDeviceNotebookContent)
        #expect(account.model.pendingCount == 0)
        try await account.model.confirmLocalTransfer()
        #expect(!account.model.hasPendingLocalChanges)
        #expect(account.model.pending.map(\.title) == ["Not yet saved to notebook"])
    }

    @Test func failedBrowserVerificationDoesNotDeleteTheCurrentAccount() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        try await account.signIn()
        try account.model.enqueue(fixture.save(title: "Unsynced"))
        for (error, failure) in [(EraseError.Cancelled, FieldlogFailure.signInCancelled),
                                 (.IdentityMismatch, .wrongDeletionAccount), (
                                     .Reauthentication,
                                     .authentication
                                 )]
        {
            fixture.erase = { throw error }
            await #expect(throws: failure) { try await account.deleteAccount() }
            #expect(account.erasure == nil)
            #expect(account.signedIn)
            await account.model.finishLoading()
            #expect(account.model.pending.map(\.title) == ["Unsynced"])
        }
    }

    @Test func uncertainErasureNeverRestoresEvenIfKeychainStillContainsTheAccount() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        try await account.signIn()
        let original = account.model
        try original.enqueue(fixture.save(title: "Private pending note"))
        let opened = fixture.storeScopes
        fixture.erase = {
            fixture.marker = true
            return .unconfirmed
        }
        try await account.deleteAccount()
        #expect(account.erasure == .unconfirmed)
        #expect(!original.isConfigured)
        let reopened = fixture.account()
        #expect(reopened.erasure == .checking)
        #expect(!reopened.signedIn)
        #expect(reopened.model.pending.isEmpty)
        #expect(reopened.profile == nil)
        reopened.continueWithoutAccount()
        await #expect(throws: FieldlogFailure.busy) { try await reopened.signIn() }
        #expect(throws: FieldlogFailure.busy) { try reopened.saveBackend("https://new.example") }
        await reopened.recoverErasure(.authorizeRetry)
        #expect(fixture.recoveryRequests.isEmpty)
        await reopened.recoverErasure()
        #expect(reopened.erasure == .unconfirmed)
        fixture.recover = { throw EraseError.IdentityMismatch }
        await reopened.recoverErasure(.authorizeRetry)
        #expect(fixture.recoveryRequests == [.status, .authorizeRetry])
        #expect(reopened.erasure == .unconfirmed)
        #expect(reopened.erasureFailure == .wrongRetryAccount)
        for (result, expected) in [(EraseState.credentialFailure, AccountErasure.credentialFailure),
                                   (.fileFailure, .fileFailure), (
                                       .providerPending,
                                       .providerPending
                                   ),
                                   (.complete, .complete)]
        {
            fixture.recover = { result }
            await reopened.recoverErasure()
            #expect(reopened.erasure == expected)
            #expect(!reopened.signedIn)
            #expect(fixture.storeScopes == opened)
            #expect(fixture.client.drafts.isEmpty)
        }
        reopened.dismissErasure()
        #expect(reopened.showsWelcome)
    }

    @Test func unreadableMarkerAndFailedRecoveryNeverOpenTheStore() async {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        fixture.markerFailure = OfflineError.Storage
        let account = fixture.account()
        #expect(account.erasure == .unavailable)
        #expect(fixture.clientURLs.isEmpty)
        await account.recoverErasure()
        #expect(fixture.storeScopes.isEmpty)
        fixture.markerFailure = nil
        fixture.marker = false
        await account.recoverErasure()
        #expect(account.erasure == nil)
        #expect(account.showsWelcome)
    }

    @Test func rejectedAccountHidesCachedNotesAndRetainsUnsentWorkDuringLocalRemoval() async throws {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account()
        try await account.signIn()
        let model = account.model
        var reads = fixture.client.reads.stream.makeAsyncIterator()
        let refresh = Task { await model.refresh() }
        let request = try #require(await reads.next())
        fixture.client.completeRead(request, with: [LogEntry(
            id: newEntryId(), title: "Cached", note: nil, createdAt: Date(), location: nil,
            photos: []
        )])
        await refresh.value

        try model.enqueue(fixture.save(title: "Unsent"))
        account.requireSignIn()
        #expect(account.model.configurationError == .signInRequired)
        #expect(account.model.entries.isEmpty && account.model.pending.isEmpty)
        let reopened = fixture.account()
        #expect(reopened.model.entries.isEmpty && reopened.model.pending.isEmpty)
        try reopened.removeDownloads()
        try await reopened.signIn()
        await reopened.model.finishLoading()
        #expect(reopened.model.entries.isEmpty)
        #expect(reopened.model.pending.map(\.title) == ["Unsent"])
    }

    @Test func invalidReleaseConfigurationDoesNotStartAnAnonymousConnection() async {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        let account = fixture.account(deployment: .invalidRelease)
        #expect(account.model.configurationError == .releaseConfiguration)
        #expect(fixture.clientURLs.isEmpty)
        #expect(throws: FieldlogFailure.releaseConfiguration) {
            try account.saveBackend("")
        }
        await #expect(throws: FieldlogFailure.releaseConfiguration) {
            try await account.signIn(issuer: "https://identity.example/realm")
        }
    }

    @Test func lockedDevicePrewarmDefersErasureCheckUntilProtectedDataIsAvailable() {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }
        fixture.protectedDataAvailable = false
        fixture.markerFailure = OfflineError.Storage

        let account = fixture.account()
        #expect(account.awaitingProtectedData)
        #expect(account.erasure == nil)
        #expect(fixture.clearedSecretsCount == 0)

        fixture.protectedDataAvailable = true
        fixture.markerFailure = nil
        account.resumeWhenProtectedDataAvailable()
        #expect(!account.awaitingProtectedData)
        #expect(account.erasure == nil)
        #expect(fixture.clearedSecretsCount == 1)
    }

    @Test func freshInstallClearsOrphanedSecretsOnce() {
        let fixture = AccountFixture()
        defer { fixture.cleanUp() }

        _ = fixture.account()
        #expect(fixture.clearedSecretsCount == 1)

        _ = fixture.account()
        #expect(fixture.clearedSecretsCount == 1)
    }
}

@MainActor
private final class AccountFixture {
    let suite = "\(AccountFixture.suitePrefix)\(UUID().uuidString)"
    let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
    let session = AccountSessionFake()
    let client = ClientFake()
    var clientURLs: [String] = []
    var clientScopes: [String?] = []
    var storeScopes: [String?] = []
    var sessionFailure: (any Error)?
    var clientFailure: (any Error)?
    var storeFailure: (any Error)?
    var recoveryRequests: [ErasureRequest] = []
    var marker = false
    var markerFailure: (any Error)?
    var protectedDataAvailable = true
    var clearedSecretsCount = 0
    var erase: () throws -> EraseState = { .complete }
    var recover: () throws -> EraseState = { .unconfirmed }
    private lazy var defaults = UserDefaults(suiteName: self.suite)!

    private static let suitePrefix = "dev.fieldlog.account-tests."

    /// The preferences daemon writes each removed suite back to disk as an empty file after the test process exits,
    /// so the first fixture of a run deletes the files that earlier runs left behind.
    private static let removedEarlierSuites: Void = {
        let runStart = Date.now
        let folder = URL.libraryDirectory.appending(path: "Preferences")
        let files = (try? FileManager.default.contentsOfDirectory(
            at: folder, includingPropertiesForKeys: [.contentModificationDateKey]
        )) ?? []
        for file in files where file.lastPathComponent.hasPrefix(AccountFixture.suitePrefix) {
            let modified = try? file.resourceValues(forKeys: [.contentModificationDateKey])
                .contentModificationDate
            if let modified, modified < runStart {
                try? FileManager.default.removeItem(at: file)
            }
        }
    }()

    init() {
        Self.removedEarlierSuites
    }

    func setStoredSettings(backend: String, issuer: String, signInRequired: Bool) {
        self.defaults.set(backend, forKey: "backendURL")
        self.defaults.set(issuer, forKey: "authIssuer")
        self.defaults.set(signInRequired, forKey: "authSignInRequired")
    }

    func account(deployment: AccountDeployment = .development) -> FieldlogAccount {
        let session = self.session
        let client = self.client
        let directory = self.directory
        return FieldlogAccount(
            defaultURL: "https://first.example",
            defaultIssuer: "https://identity.example/realm",
            defaults: self.defaults,
            services: AccountServices(
                makeSession: { _ in
                    if let failure = self.sessionFailure {
                        throw failure
                    }
                    return session
                },
                makeClient: { address, _, scope in
                    if let failure = self.clientFailure {
                        throw failure
                    }
                    self.clientURLs.append(address)
                    self.clientScopes.append(scope)
                    return client
                },
                makeStore: { backend, scope in
                    if let failure = self.storeFailure {
                        throw failure
                    }
                    self.storeScopes.append(scope)
                    if let scope {
                        return try OfflineStore.newForAccount(
                            directory: directory.path, backendUrl: backend, accountScope: scope
                        )
                    }
                    return try OfflineStore(directory: directory.path, backendUrl: backend)
                },
                makeLocal: {
                    try (
                        LocalNotebook(directory: directory.path),
                        OfflineStore.newLocal(directory: directory.path)
                    )
                },
                hasErasure: {
                    if let error = self.markerFailure {
                        throw error
                    }
                    return self.marker
                },
                erase: { _ in try self.erase() },
                recoverErasure: { _, _, request in
                    self.recoveryRequests.append(request)
                    return try self.recover()
                },
                isProtectedDataAvailable: { self.protectedDataAvailable },
                clearOrphanedSecrets: { self.clearedSecretsCount += 1 },
                makeSyncEngine: { client, store in
                    if client is LocalNotebook {
                        return nil
                    }
                    return FakeSyncEngine(client: client, store: store)
                }
            ),
            deployment: deployment
        )
    }

    func save(title: String) -> PendingSave {
        PendingSave(
            requestId: newEntryId(),
            entryId: nil,
            draft: EntryDraft(title: title, note: nil, location: nil),
            photo: .keep,
            audio: .keep
        )
    }

    func cleanUp() {
        self.defaults.removePersistentDomain(forName: self.suite)
        try? FileManager.default.removeItem(at: self.directory)
    }
}

@MainActor
private final class AccountSessionFake: AccountAuthenticating {
    var nextScope = "account-a"
    var scope: String?
    var cancelSignIn = false
    var failSignOut = false
    private(set) var intents: [SignInIntent] = []

    func accountScope() throws -> String {
        guard let scope else { throw AuthError.NotSignedIn }
        return scope
    }

    func accountProfile() throws -> AccountProfile {
        AccountProfile(displayName: "Ada Lovelace", email: "ada@example.com")
    }

    func accountManagementURL() -> URL? {
        URL(string: "https://identity.example/realm/account")
    }

    func signIn(intent: SignInIntent) async throws {
        self.intents.append(intent)
        if self.cancelSignIn {
            throw AuthError.Cancelled
        }
        self.scope = self.nextScope
    }

    func signOut() async throws {
        if self.failSignOut {
            throw AuthError.Platform
        }
        self.scope = nil
    }
}

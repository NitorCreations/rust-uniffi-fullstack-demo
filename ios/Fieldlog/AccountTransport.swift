import Foundation

@MainActor
struct AccountTransport {
    #if DEBUG
        private struct Configuration: Decodable {
            let origin: String?
            let rootPem: String?
            let disabled: Bool?
        }

        private let development: DevelopmentTls?
    #endif

    private let authService: String

    /// Stores sign-in secrets under `authService`.
    /// Debug builds also load the development CA configuration from the app's caches directory.
    init(authService: String = IOSAuthPlatform.defaultService) throws {
        self.authService = authService
        #if DEBUG
            do {
                let directory = try FileManager.default.url(
                    for: .cachesDirectory, in: .userDomainMask, appropriateFor: nil, create: true
                )
                self.development = try Self.loadDevelopmentTLS(
                    from: directory.appending(path: "fieldlog-development-tls.json")
                )
            } catch {
                throw FieldlogFailure.developmentTLS
            }
        #endif
    }

    #if DEBUG
        init(configurationURL: URL) throws {
            self.authService = IOSAuthPlatform.defaultService
            self.development = try Self.loadDevelopmentTLS(from: configurationURL)
        }

        /// Uses the given development CA instead of the caches configuration.
        init(development: DevelopmentTls?, authService: String) {
            self.authService = authService
            self.development = development
        }
    #endif

    func clearAllSecrets() {
        try? IOSAuthPlatform(service: self.authService).clearAllSecrets()
    }

    func createSession(issuer: String) throws -> AuthSession {
        let platform = IOSAuthPlatform(service: self.authService)
        #if DEBUG
            if let development {
                do {
                    return try AuthSession.newWithDevelopmentTls(
                        issuer: issuer,
                        platform: platform,
                        development: development
                    )
                } catch AuthError.InvalidProvider {
                    throw FieldlogFailure.developmentTLS
                }
            }
        #endif
        return try AuthSession(
            issuer: issuer,
            platform: platform
        )
    }

    /// Recovery uses the same origin-specific trust and Keychain service as sign-in.
    func resumeErasure(session: AuthSession, directory: String,
                       address: String, request: ErasureRequest) async throws -> EraseState
    {
        #if DEBUG
            let trust = self.development
        #else
            let trust: DevelopmentTls? = nil
        #endif
        if request == .authorizeRetry {
            return try await session.retryAccountErasure(
                directory: directory,
                baseUrl: address,
                development: trust
            )
        }
        return try await session.resumeAccountErasure(
            directory: directory,
            baseUrl: address,
            development: trust
        )
    }

    func createClient(address: String, session: AuthSession,
                      scope: String) throws -> FieldlogClient
    {
        #if DEBUG
            if let development {
                do {
                    return try FieldlogClient.newAuthenticatedForAccountWithDevelopmentTls(
                        baseUrl: address, auth: session, accountScope: scope,
                        development: development
                    )
                } catch FieldlogError.InvalidInput {
                    throw FieldlogFailure.developmentTLS
                }
            }
        #endif
        return try FieldlogClient.newAuthenticatedForAccount(
            baseUrl: address,
            auth: session,
            accountScope: scope
        )
    }

    #if DEBUG
        private static func loadDevelopmentTLS(from url: URL) throws -> DevelopmentTls? {
            let values: URLResourceValues
            do {
                values = try url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
            } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
                return nil
            } catch {
                throw FieldlogFailure.developmentTLS
            }
            do {
                guard values.isRegularFile == true, let size = values.fileSize, size > 0,
                      size <= 131_072
                else { throw FieldlogFailure.developmentTLS }
                let data = try Data(contentsOf: url)
                guard data.count <= 131_072 else { throw FieldlogFailure.developmentTLS }
                let config = try JSONDecoder().decode(Configuration.self, from: data)
                if config.disabled == true {
                    guard config.origin == nil, config.rootPem == nil else {
                        throw FieldlogFailure.developmentTLS
                    }
                    return nil
                }
                guard let origin = config.origin?.trimmingCharacters(in: .whitespacesAndNewlines),
                      !origin.isEmpty, origin.utf8.count <= 2048,
                      let pem = config.rootPem, !pem.isEmpty, pem.utf8.count <= 65536
                else { throw FieldlogFailure.developmentTLS }
                return DevelopmentTls(origin: origin, rootPem: Data(pem.utf8))
            } catch {
                throw FieldlogFailure.developmentTLS
            }
        }
    #endif
}

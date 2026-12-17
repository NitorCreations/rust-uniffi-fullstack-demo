@testable import Fieldlog
import Foundation
import Testing

#if DEBUG
    @Suite(.timeLimit(.minutes(1)))
    @MainActor
    struct DevelopmentTlsConfigTests {
        @Test func missingOrExplicitlyDisabledConfigurationUsesNormalTrust() throws {
            let directory = FileManager.default.temporaryDirectory
                .appending(path: UUID().uuidString)
            try FileManager.default.createDirectory(
                at: directory,
                withIntermediateDirectories: true
            )
            defer { try? FileManager.default.removeItem(at: directory) }
            let file = directory.appending(path: "development.json")

            let missing = try AccountTransport(configurationURL: file)
            #expect(throws: AuthError.self) {
                try missing.createSession(issuer: "https://unconfigured.invalid")
            }
            try Self.write(["disabled": true], to: file)
            let disabled = try AccountTransport(configurationURL: file)
            #expect(throws: AuthError.self) {
                try disabled.createSession(issuer: "https://unconfigured.invalid")
            }
        }

        @Test func incompleteOrInvalidConfigurationIsReported() throws {
            let directory = FileManager.default.temporaryDirectory
                .appending(path: UUID().uuidString)
            try FileManager.default.createDirectory(
                at: directory,
                withIntermediateDirectories: true
            )
            defer { try? FileManager.default.removeItem(at: directory) }
            let file = directory.appending(path: "development.json")

            for config: [String: Any] in [
                ["origin": "https://localhost:8443"],
                ["origin": "", "rootPem": Self.publicRoot],
                ["origin": "https://localhost:8443", "rootPem": ""],
                ["disabled": true, "rootPem": Self.publicRoot],
            ] {
                try Self.write(config, to: file)
                #expect(throws: FieldlogFailure.developmentTLS) {
                    try AccountTransport(configurationURL: file)
                }
            }
            try Self.write(
                ["origin": "https://localhost:8443", "rootPem": "not a certificate"],
                to: file
            )
            let invalid = try AccountTransport(configurationURL: file)
            #expect(throws: FieldlogFailure.developmentTLS) {
                try invalid.createSession(issuer: "https://localhost:8443")
            }
        }

        @Test func nativeConstructorsEnforceTheConfiguredOrigin() throws {
            let directory = FileManager.default.temporaryDirectory
                .appending(path: UUID().uuidString)
            try FileManager.default.createDirectory(
                at: directory,
                withIntermediateDirectories: true
            )
            defer { try? FileManager.default.removeItem(at: directory) }
            let file = directory.appending(path: "development.json")
            try Self.write(
                ["origin": "https://localhost:8443\n", "rootPem": Self.publicRoot],
                to: file
            )
            let transport = try AccountTransport(configurationURL: file)
            guard let issuer = nativeIssuer(), issuer == "https://localhost:8443" else {
                #expect(throws: FieldlogFailure.developmentTLS) {
                    try transport.createSession(issuer: "https://localhost:8443")
                }
                return
            }
            let session = try transport.createSession(issuer: issuer)
            #expect(throws: FieldlogFailure.developmentTLS) {
                try transport.createSession(issuer: "https://localhost:9443")
            }
            #expect(throws: FieldlogFailure.developmentTLS) {
                try transport.createClient(
                    address: "https://localhost:9443",
                    session: session,
                    scope: "synthetic"
                )
            }
        }

        private static func write(_ value: [String: Any], to url: URL) throws {
            try JSONSerialization.data(withJSONObject: value).write(to: url, options: .atomic)
        }

        private static let publicRoot = """
        -----BEGIN CERTIFICATE-----
        MIIBfjCCASSgAwIBAgIUbM5T8NRgIVrQLk5idA9G4yk6PrYwCgYIKoZIzj0EAwIw
        JTEjMCEGA1UEAwwaRmllbGRsb2cgU3ludGhldGljIFRlc3QgQ0EwHhcNMjYxMTE5
        MTA1NzQ1WhcNMzYxMTE2MTA1NzQ1WjAlMSMwIQYDVQQDDBpGaWVsZGxvZyBTeW50
        aGV0aWMgVGVzdCBDQTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABNdg+feGf5AO
        73d2C1vX4LwwnRck2Iir7FuRg1IE799VgQwjmWufh9NBAfSlsRfBiSxBACyb3tS0
        NJ1WP/p6Y+mjMjAwMB0GA1UdDgQWBBQo1g9Tx0hDRKjbYm2zGmwGPQxiijAPBgNV
        HRMBAf8EBTADAQH/MAoGCCqGSM49BAMCA0gAMEUCIQC/BpEjrxFDOcJ6/p9V9RgY
        k25EKPzhhcvpQM3uQIYx/QIgG9xX1gIIiveclXQd+MkZIDksQtKL42da1vSui8Wo
        Tss=
        -----END CERTIFICATE-----
        """
    }
#endif

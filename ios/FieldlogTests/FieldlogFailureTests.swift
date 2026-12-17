@testable import Fieldlog
import Foundation
import Testing

struct FieldlogFailureTests {
    @Test(arguments: [
        (FieldlogFailure.busy as any Error, FieldlogFailure.busy),
        (AuthError.Cancelled, .signInCancelled),
        (AuthError.NotSignedIn, .signInRequired),
        (FieldlogError.Unauthenticated, .signInRequired),
        (AuthError.InvalidCallback, .authentication),
        (AuthError.Provider, .authentication),
        (AuthError.InvalidProvider, .authentication),
        (AuthError.Platform, .authentication),
        (OfflineError.QueueFull, .queueFull),
        (OfflineError.AlreadyPending, .pendingEdit),
        (OfflineError.InvalidInput, .offlineStorage),
        (OfflineError.Storage, .offlineStorage),
        (FieldlogError.InvalidInput(detail: "title"), .invalidDraft),
        (FieldlogError.Server(status: 413, detail: "too large", requestId: nil), .invalidDraft),
        (FieldlogError.Server(status: 422, detail: "invalid", requestId: nil), .invalidDraft),
        (FieldlogError.Network(detail: "offline"), .network),
        (
            FieldlogError.RetryableServer(status: 503, detail: "unavailable", requestId: nil),
            .network
        ),
        (FieldlogError.Server(status: 409, detail: "request reused", requestId: nil), .conflict),
        (FieldlogError.Conflict(detail: "revision"), .staleEdit),
        (FieldlogError.Server(status: 500, detail: "internal", requestId: nil), .server),
        (FieldlogError.Server(status: 404, detail: "missing", requestId: nil), .server),
        (CancellationError(), .server),
    ])
    func mapsCoreErrorsToStableFailures(error: any Error, expected: FieldlogFailure) {
        #expect(FieldlogFailure(error) == expected)
    }

    @Test(arguments: FieldlogFailure.allCases)
    func everyFailureHasAMessage(failure: FieldlogFailure) {
        #expect(!String(localized: failure.message).isEmpty)
    }
}

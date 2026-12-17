import CoreLocation
@testable import Fieldlog
import Foundation
import Testing

@Suite(.timeLimit(.minutes(1)))
@MainActor
struct LocationProviderTests {
    @Test(
        .enabled(
            if: CLLocationManager().authorizationStatus == .notDetermined,
            "Needs a simulator where the test host has never been asked for location access"
        )
    )
    func undeterminedAccessIsDeniedWithoutPromptingAndLateCallbacksAreIgnored() async {
        let provider = CoreLocationProvider()
        #expect(!provider.isAuthorized)
        await #expect(throws: LocationFailure.denied) {
            try await provider.capture(allowPermissionPrompt: false)
        }

        let stray = CLLocationManager()
        provider.locationManagerDidChangeAuthorization(stray)
        provider.locationManager(stray, didFailWithError: CLError(.denied))
        provider.locationManager(
            stray,
            didUpdateLocations: [CLLocation(latitude: 60, longitude: 24)]
        )
        await #expect(throws: LocationFailure.denied) {
            try await provider.capture(allowPermissionPrompt: false)
        }
    }

    @Test func cancelledCaptureDoesNotStartARequest() async {
        let provider = CoreLocationProvider()
        let capture = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            return try await provider.capture(allowPermissionPrompt: true)
        }
        await #expect(throws: CancellationError.self) {
            try await capture.value
        }
    }

    @Test(arguments: [
        LocationFailure.denied, .disabled, .unavailable, .timedOut,
    ])
    func everyLocationFailureHasAMessage(failure: LocationFailure) {
        #expect(!String(localized: failure.message).isEmpty)
    }

    @Test(arguments: [LocationFailure.denied, .disabled])
    func settingsMessagesNameThisPlatformsSettings(failure: LocationFailure) {
        let message = String(localized: failure.message)
        #if os(macOS)
            #expect(message.contains("System Settings"))
            #expect(!message.contains("iOS"))
        #else
            #expect(message.contains("iOS Settings"))
        #endif
    }
}

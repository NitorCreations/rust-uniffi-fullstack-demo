import CoreLocation
import Foundation

struct CapturedLocation {
    let coordinates: EntryLocation
    let isApproximate: Bool
}

enum LocationFailure: Error {
    case denied
    case disabled
    case unavailable
    case timedOut

    var message: LocalizedStringResource {
        #if os(macOS)
            switch self {
                case .denied:
                    "Location access is not allowed. You can change access in System Settings under Privacy & Security."
                case .disabled:
                    "Location Services are off. You can turn them on in System Settings under Privacy & Security."
                case .unavailable: "No recent location was available."
                case .timedOut: "Getting a location took too long."
            }
        #else
            switch self {
                case .denied: "Location access is not allowed. You can change access in iOS Settings."
                case .disabled: "Location Services are off. You can turn them on in iOS Settings."
                case .unavailable: "No recent location was available."
                case .timedOut: "Getting a location took too long."
            }
        #endif
    }
}

@MainActor
protocol EntryLocationProviding {
    var isAuthorized: Bool { get }
    func capture(allowPermissionPrompt: Bool) async throws -> CapturedLocation
}

@MainActor
final class CoreLocationProvider: NSObject, @preconcurrency CLLocationManagerDelegate,
    EntryLocationProviding
{
    private struct Request {
        let id: UUID
        let allowPermissionPrompt: Bool
        let continuation: CheckedContinuation<CapturedLocation, any Error>
    }

    private let manager = CLLocationManager()
    private var request: Request?
    private var timeout: Task<Void, Never>?
    private var requestedAuthorization = false

    override init() {
        super.init()
        self.manager.desiredAccuracy = kCLLocationAccuracyHundredMeters
    }

    var isAuthorized: Bool {
        switch self.manager.authorizationStatus {
            case .authorizedWhenInUse, .authorizedAlways: true
            default: false
        }
    }

    func capture(allowPermissionPrompt: Bool) async throws -> CapturedLocation {
        // Core Location warns against checking the global switch on the main thread.
        let enabled = await Task.detached { CLLocationManager.locationServicesEnabled() }.value
        try Task.checkCancellation()
        guard enabled else { throw LocationFailure.disabled }
        // A new attempt can arrive before the cancellation handler for the old one runs.
        self.finish(.failure(CancellationError()))

        let id = UUID()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                guard !Task.isCancelled else {
                    continuation.resume(throwing: CancellationError())
                    return
                }
                self.request = Request(
                    id: id,
                    allowPermissionPrompt: allowPermissionPrompt,
                    continuation: continuation
                )
                self.manager.delegate = self
                self.updateAuthorization(for: self.manager)
            }
        } onCancel: {
            Task { @MainActor in
                guard self.request?.id == id else { return }
                self.finish(.failure(CancellationError()))
            }
        }
    }

    func locationManagerDidChangeAuthorization(_ manager: CLLocationManager) {
        self.updateAuthorization(for: manager)
    }

    func locationManager(_ manager: CLLocationManager, didUpdateLocations locations: [CLLocation]) {
        guard self.request != nil, manager === self.manager else { return }
        let now = Date()
        let fix = locations.filter { location in
            let age = now.timeIntervalSince(location.timestamp)
            return (-5 ... 30).contains(age)
                && location.horizontalAccuracy.isFinite && location.horizontalAccuracy >= 0
                && CLLocationCoordinate2DIsValid(location.coordinate)
        }.max { $0.timestamp < $1.timestamp }
        // Skip stale cached fixes and keep waiting within the 15-second timeout for a fresh fix.
        guard let fix else { return }
        self.finish(.success(CapturedLocation(
            coordinates: EntryLocation(
                latitude: fix.coordinate.latitude,
                longitude: fix.coordinate.longitude
            ),
            isApproximate: manager.accuracyAuthorization == .reducedAccuracy
        )))
    }

    func locationManager(_ manager: CLLocationManager, didFailWithError error: any Error) {
        guard self.request != nil, manager === self.manager else { return }
        if let locationError = error as? CLError {
            if locationError.code == .locationUnknown {
                return
            }
            if locationError.code == .denied {
                self.resolveDenial(for: manager)
                return
            }
        }
        self.finish(.failure(LocationFailure.unavailable))
    }

    private func updateAuthorization(for manager: CLLocationManager) {
        guard let request, manager === self.manager else { return }
        switch manager.authorizationStatus {
            case .notDetermined:
                guard request.allowPermissionPrompt else {
                    self.finish(.failure(LocationFailure.denied))
                    return
                }
                guard !self.requestedAuthorization else { return }
                self.requestedAuthorization = true
                manager.requestWhenInUseAuthorization()
            case .authorizedWhenInUse, .authorizedAlways:
                guard self.timeout == nil else { return }
                let id = request.id
                // The fix deadline starts after authorization, not while the system prompt is on screen.
                self.timeout = Task { [weak self] in
                    do { try await Task.sleep(for: .seconds(15)) } catch { return }
                    guard let self, self.request?.id == id else { return }
                    self.finish(.failure(LocationFailure.timedOut))
                }
                manager.startUpdatingLocation()
            case .denied, .restricted:
                self.resolveDenial(for: manager)
            @unknown default:
                self.finish(.failure(LocationFailure.unavailable))
        }
    }

    private func resolveDenial(for manager: CLLocationManager) {
        guard let id = request?.id, manager === self.manager else { return }
        Task { [weak self] in
            let enabled = await Task.detached { CLLocationManager.locationServicesEnabled() }.value
            guard let self, self.request?.id == id else { return }
            self.finish(.failure(enabled ? LocationFailure.denied : LocationFailure.disabled))
        }
    }

    private func finish(_ result: Result<CapturedLocation, any Error>) {
        guard let request else { return }
        self.request = nil
        self.timeout?.cancel()
        self.timeout = nil
        self.requestedAuthorization = false
        self.manager.delegate = nil
        self.manager.stopUpdatingLocation()
        request.continuation.resume(with: result)
    }
}

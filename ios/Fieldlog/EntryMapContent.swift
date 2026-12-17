import Foundation
import MapKit
import SwiftUI

struct EntryMapPin: Identifiable, Equatable {
    let id: String
    let title: String
    let createdAt: Date
    let location: EntryLocation

    init?(_ entry: LogEntry) {
        guard let location = entry.location else { return nil }
        self.id = entry.id
        self.title = entry.title
        self.createdAt = displayTime(entry: entry)
        self.location = location
    }

    var coordinate: CLLocationCoordinate2D {
        CLLocationCoordinate2D(latitude: self.location.latitude, longitude: self.location.longitude)
    }
}

/// Both map presentations are derived from the same entries as Notes, including confirmed writes.
enum EntryMapContent: Equatable {
    case notConfigured(FieldlogFailure)
    case loading
    case failed(FieldlogFailure)
    case empty
    case located([EntryMapPin], refreshError: FieldlogFailure?)

    @MainActor
    init(model: FieldlogModel) {
        if let failure = model.configurationError {
            self = .notConfigured(failure)
            return
        }
        let pins = model.entries.compactMap(EntryMapPin.init)
        if !pins.isEmpty {
            self = .located(pins, refreshError: model.refreshError)
        } else if let failure = model.refreshError {
            self = .failed(failure)
        } else {
            self = model.hasLoaded ? .empty : .loading
        }
    }

    var locations: Set<EntryLocation> {
        guard case let .located(pins, _) = self else { return [] }
        return Set(pins.map(\.location))
    }

    static func fittedPosition(for locations: Set<EntryLocation>) -> MapCameraPosition {
        // Multiple notes at exactly the same point should use the same local zoom as one pin.
        guard locations.count == 1, let point = locations.first else { return .automatic }
        let center = CLLocationCoordinate2D(latitude: point.latitude, longitude: point.longitude)
        return .region(MKCoordinateRegion(
            center: center,
            latitudinalMeters: 1000,
            longitudinalMeters: 1000
        ))
    }
}

@testable import Fieldlog
import Foundation
import MapKit
import SwiftUI
import Testing

@Suite(.timeLimit(.minutes(1)))
@MainActor
struct EntryMapTests {
    private let point = EntryLocation(latitude: 60.1699, longitude: 24.9384)
    private let otherPoint = EntryLocation(latitude: 61.4981, longitude: 23.7608)

    @Test func mapKeepsOverlappingNotesAddressableAndOmitsUnlocatedNotes() async throws {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let first = self.entry("first", at: self.point)
        let second = self.entry("second", at: self.point)
        let unlocated = self.entry("unlocated", at: nil)
        var reads = client.reads.stream.makeAsyncIterator()
        let load = Task { await model.refresh() }
        try client.completeRead(#require(await reads.next()), with: [first, unlocated, second])
        await load.value

        let content = EntryMapContent(model: model)
        guard case let .located(pins, nil) = content else {
            Issue.record("Expected located notes")
            return
        }
        #expect(model.entries.map(\.id) == [first.id, unlocated.id, second.id])
        #expect(pins.map(\.id) == [first.id, second.id])
        #expect(pins.map(\.location) == [self.point, self.point])
        #expect(content.locations == [self.point])
        let region = try #require(EntryMapContent.fittedPosition(for: content.locations).region)
        #expect(region.center.latitude == self.point.latitude)
        #expect(region.center.longitude == self.point.longitude)
        #expect((0 ..< 0.05).contains(region.span.latitudeDelta))
        #expect((0 ..< 0.05).contains(region.span.longitudeDelta))
    }

    @Test func cameraUsesLocalZoomForOnePointAndFitsAnnotationsForDistinctPoints() throws {
        let region = try #require(EntryMapContent.fittedPosition(for: [self.point]).region)
        #expect(region.center.latitude == self.point.latitude)
        #expect(region.center.longitude == self.point.longitude)
        #expect(EntryMapContent.fittedPosition(for: [self.point, self.otherPoint]) == .automatic)
    }

    @Test func mapDistinguishesConfigurationLoadingErrorAndNoLocatedNotes() async throws {
        let unconfigured = FieldlogModel(client: nil, configurationError: .notConfigured)
        #expect(EntryMapContent(model: unconfigured) == .notConfigured(.notConfigured))

        let client = ClientFake()
        let model = FieldlogModel(client: client)
        var reads = client.reads.stream.makeAsyncIterator()
        let load = Task { await model.refresh() }
        let failedRead = try #require(await reads.next())
        #expect(EntryMapContent(model: model) == .loading)
        client.failRead(failedRead, with: FieldlogFailure.network)
        await load.value
        #expect(EntryMapContent(model: model) == .failed(.network))

        let retry = Task { await model.refresh() }
        try client.completeRead(
            #require(await reads.next()),
            with: [self.entry("unlocated", at: nil)]
        )
        await retry.value
        #expect(EntryMapContent(model: model) == .empty)
    }

    @Test func mapReflectsConfirmedWritesAndKeepsPinsAfterFailedRefresh() async throws {
        let client = ClientFake()
        let model = FieldlogModel(client: client)
        let existing = self.entry("existing", at: self.point)
        let existingPin = try #require(EntryMapPin(existing))
        var reads = client.reads.stream.makeAsyncIterator()
        let load = Task { await model.refresh() }
        try client.completeRead(#require(await reads.next()), with: [existing])
        await load.value

        let refresh = Task { await model.refresh() }
        try client.failRead(#require(await reads.next()), with: FieldlogFailure.network)
        await refresh.value
        #expect(EntryMapContent(model: model) == .located([existingPin], refreshError: .network))

        try await model.save(
            draft: EntryDraft(title: "New", note: nil, location: self.point),
            requestID: "request"
        )
        let saved = try #require(model.entries.first(where: { $0.id == "saved" }))
        let savedPin = try #require(EntryMapPin(saved))
        #expect(EntryMapContent(model: model) == .located(
            [savedPin, existingPin],
            refreshError: .network
        ))

        let moved = self.entry(existing.id, title: "Moved", at: self.otherPoint)
        client.update = { _, _, _ in moved }
        try await model.update(
            id: existing.id,
            draft: EntryDraft(title: moved.title, note: nil, location: self.otherPoint)
        )
        let movedPin = try #require(EntryMapPin(moved))
        #expect(EntryMapContent(model: model) == .located(
            [savedPin, movedPin],
            refreshError: .network
        ))
        #expect(EntryMapContent(model: model).locations == [self.point, self.otherPoint])

        let cleared = self.entry(existing.id, title: moved.title, at: nil)
        client.update = { _, _, _ in cleared }
        try await model.update(
            id: existing.id,
            draft: EntryDraft(title: moved.title, note: nil, location: nil)
        )
        #expect(EntryMapContent(model: model) == .located([savedPin], refreshError: .network))
        #expect(model.entries.contains(cleared))

        await model.delete(id: saved.id)
        #expect(EntryMapContent(model: model).locations.isEmpty)
        #expect(model.entries == [cleared])
        #expect(client.listRequests == 2)
    }

    private func entry(_ id: String, title: String = "Same title",
                       at location: EntryLocation?) -> LogEntry
    {
        LogEntry(
            id: id,
            title: title,
            note: nil,
            createdAt: Date(timeIntervalSince1970: 0),
            location: location,
            photos: []
        )
    }
}

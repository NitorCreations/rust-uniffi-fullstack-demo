@testable import Fieldlog
import Foundation
import ImageIO
import Observation
import Testing
import UniformTypeIdentifiers
#if os(iOS)
    import UIKit
#endif

@Suite(.timeLimit(.minutes(1)))
@MainActor
struct EntryPhotoTests {
    @Test func createRetryDistinguishesPhotoBytesAndRemovalWithoutLosingDraft() async {
        let client = ClientFake()
        client.save = { _, _, _ in throw FieldlogError.Network(detail: "response lost") }
        let fieldlog = FieldlogModel(client: client)
        var key = 0
        let editor = EntryEditorModel(
            locationProvider: LocationFake(),
            photoPreparer: PhotoPreparerFake()
        ) {
            key += 1
            return "key-\(key)"
        }
        editor.title = "Synthetic note"
        let first = Data([1])
        let second = Data([2])

        await importPhoto(first, in: editor)
        #expect(await !editor.save(using: fieldlog))
        #expect(editor.saveError == .network)
        #expect(editor.addedPhotos.map(\.jpeg) == [first])
        #expect(editor.title == "Synthetic note")
        #expect(await !editor.save(using: fieldlog))
        await self.importPhoto(second, in: editor)
        #expect(await !editor.save(using: fieldlog))
        if let photo = editor.addedPhotos.first {
            editor.removeAddedPhoto(id: photo.id)
        }
        await self.importPhoto(first, in: editor)
        #expect(await !editor.save(using: fieldlog))
        for photo in editor.addedPhotos {
            editor.removeAddedPhoto(id: photo.id)
        }
        #expect(await !editor.save(using: fieldlog))
        #expect(client.requestIDs == ["key-1", "key-1", "key-2", "key-3", "key-4"])
        #expect(client.uploadedPhotos == [[first], [first], [first, second], [second, first], []])
    }

    @Test func reenablingLocationAfterAddingPhotoSavesBothAttachments() async throws {
        let point = EntryLocation(latitude: 60.1699, longitude: 24.9384)
        let provider = LocationFake(result: .success(CapturedLocation(
            coordinates: point,
            isApproximate: false
        )))
        let editor = EntryEditorModel(
            wantsLocation: true,
            locationProvider: provider,
            photoPreparer: PhotoPreparerFake()
        )
        let client = ClientFake()
        let fieldlog = FieldlogModel(client: client)
        let jpeg = Data([1])
        editor.title = "Photo with location"

        editor.setWantsLocation(false)
        await self.importPhoto(jpeg, in: editor)
        #expect(provider.captures == 0)
        #expect(editor.draft.location == nil)

        editor.setWantsLocation(true)
        try #require(editor.isWaitingForLocation)
        let changes = AsyncStream<Void>.makeStream()
        withObservationTracking {
            _ = editor.locationState
        } onChange: {
            changes.continuation.yield(())
        }
        var states = changes.stream.makeAsyncIterator()
        #expect(await !editor.save(using: fieldlog))
        _ = await states.next()

        #expect(!editor.isWaitingForLocation)
        #expect(provider.captures == 1)
        #expect(await editor.save(using: fieldlog))
        #expect(client.drafts.first?.location == point)
        #expect(client.uploadedPhotos == [[jpeg]])
    }

    @Test func deniedCameraAndFailedOrCancelledReplacementKeepSavedPhoto() async {
        let entry = self.savedEntry()
        let editor = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            camera: CameraFake(.denied)
        )
        let client = ClientFake()
        client.update = { id, draft, _ in
            LogEntry(
                id: id,
                title: draft.title,
                note: draft.note,
                createdAt: entry.createdAt,
                location: draft.location,
                photos: [testPhoto]
            )
        }
        let fieldlog = FieldlogModel(client: client)
        #expect(!editor.hasDraft)
        #expect(client.photoRequests.isEmpty)

        editor.openCamera()
        await self.nextPhotoState(in: editor)
        guard case .failed(.cameraDenied) = editor.photoState else {
            Issue.record("Expected camera denial")
            return
        }
        editor.importPhoto { throw PhotoFailure.unreadable }
        await self.nextPhotoState(in: editor)
        guard case .failed(.unreadable) = editor.photoState else {
            Issue.record("Expected a photo import failure")
            return
        }
        editor.importPhoto { nil }
        await self.nextPhotoState(in: editor)
        #expect(!editor.hasDraft)

        editor.title = "Edited note"
        #expect(await editor.save(using: fieldlog))
        guard case .keep? = client.updates.first?.photo else {
            Issue.record("Expected to keep the saved photo")
            return
        }
        #expect(fieldlog.entries.first?.photos == [testPhoto])
        #expect(client.photoRequests.isEmpty)
    }

    @Test func cancelledImportRemovesThePickedFile() async throws {
        let editor = EntryEditorModel(
            locationProvider: LocationFake(),
            photoPreparer: PhotoPreparerFake()
        )
        let picked = FileManager.default.temporaryDirectory
            .appending(path: "picked-\(UUID().uuidString).jpg")
        try Data([1, 2, 3]).write(to: picked)
        let started = AsyncStream<Void>.makeStream()
        var startEvents = started.stream.makeAsyncIterator()
        var complete: CheckedContinuation<EntryPhotoSource?, Never>?
        editor.importPhoto {
            await withCheckedContinuation { continuation in
                complete = continuation
                started.continuation.yield(())
            }
        }
        _ = await startEvents.next()
        editor.cancelPhotoWork()
        complete?.resume(returning: .libraryFile(picked))

        for _ in 0 ..< 200 where FileManager.default.fileExists(atPath: picked.path()) {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(!FileManager.default.fileExists(atPath: picked.path()))
        #expect(editor.addedPhotos.isEmpty)
    }

    #if os(iOS)
        @Test func cancelCameraAndPendingImportDoNotOverwritePreviousSelection() async {
            let editor = EntryEditorModel(
                entry: savedEntry(), locationProvider: LocationFake(), camera: CameraFake(.allowed),
                photoPreparer: PhotoPreparerFake()
            )
            editor.openCamera()
            await self.nextPhotoState(in: editor)
            #expect(editor.isShowingCamera)
            editor.finishCamera(with: .success(nil))
            #expect(!editor.hasDraft)

            let previous = Data([1])
            await importPhoto(previous, in: editor)
            let started = AsyncStream<Void>.makeStream()
            var startEvents = started.stream.makeAsyncIterator()
            var complete: CheckedContinuation<EntryPhotoSource?, Never>?
            editor.importPhoto {
                await withCheckedContinuation { continuation in
                    complete = continuation
                    started.continuation.yield(())
                }
            }
            _ = await startEvents.next()
            editor.cancelPhotoWork()
            #expect(!editor.isWorkingOnPhoto)
            #expect(editor.addedPhotos.map(\.jpeg) == [previous])
            complete?.resume(returning: .library(Data([2])))

            let latest = Data([3])
            await importPhoto(latest, in: editor)
            #expect(editor.addedPhotos.map(\.jpeg) == [previous, latest])
        }
    #endif

    @Test func keptRemovedAndAddedPhotosMapToThePhotoEdit() async throws {
        let client = ClientFake()
        let fieldlog = FieldlogModel(client: client)
        let entry = self.savedEntry(photos: [testPhoto, secondPhoto])
        let editor = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            photoPreparer: PhotoPreparerFake()
        )
        let added = Data([1])
        #expect(editor.photoEdit == .keep)
        #expect(editor.keptPhotoIDs == [testPhoto.id, secondPhoto.id])

        editor.removeSavedPhoto(id: testPhoto.id)
        #expect(editor.hasDraft)
        #expect(editor.removesSavedPhotos)
        #expect(editor.photoEdit == .change(keepPhotoIds: [secondPhoto.id], add: []))
        await self.importPhoto(added, in: editor)
        #expect(editor.photoEdit == .change(keepPhotoIds: [secondPhoto.id], add: [added]))
        editor.restoreSavedPhotos()
        #expect(editor.photoEdit == .change(
            keepPhotoIds: [testPhoto.id, secondPhoto.id],
            add: [added]
        ))
        let addedID = try #require(editor.addedPhotos.first?.id)
        editor.removeAddedPhoto(id: addedID)
        #expect(editor.photoEdit == .keep)
        #expect(!editor.hasDraft)

        editor.removeSavedPhoto(id: testPhoto.id)
        await self.importPhoto(added, in: editor)
        #expect(await editor.save(using: fieldlog))
        #expect(client.updates.first?.photo == .change(
            keepPhotoIds: [secondPhoto.id],
            add: [added]
        ))
        #expect(fieldlog.photoRevision(for: entry.id) != nil)

        let updated = try #require(fieldlog.entries.first)
        #expect(updated.photos.count == 2)
        let remove = EntryEditorModel(entry: updated, locationProvider: LocationFake())
        for photo in updated.photos {
            remove.removeSavedPhoto(id: photo.id)
        }
        #expect(await remove.save(using: fieldlog))
        #expect(client.updates.last?.photo == .change(keepPhotoIds: [], add: []))
        #expect(fieldlog.entries.first?.photos.isEmpty == true)
        #expect(fieldlog.photoRevision(for: entry.id) == nil)
    }

    @Test func newNoteSavesEveryAddedPhotoInOrder() async {
        let client = ClientFake()
        let fieldlog = FieldlogModel(client: client)
        let editor = EntryEditorModel(
            locationProvider: LocationFake(),
            photoPreparer: PhotoPreparerFake()
        )
        editor.title = "Several photos"
        #expect(editor.photoEdit == .keep)
        await self.importPhotos([Data([1]), Data([2])], in: editor)
        #expect(editor.photoEdit == .change(keepPhotoIds: [], add: [Data([1]), Data([2])]))
        #expect(await editor.save(using: fieldlog))
        #expect(client.uploadedPhotos == [[Data([1]), Data([2])]])
        #expect(fieldlog.entries.first?.photos.count == 2)
    }

    @Test func photoSelectionIsLimitedToTheFreeSlots() async {
        let maxPhotos = Int(entryPhotoLimits().maxPhotos)
        #expect(EntryEditorModel.maxPhotos == maxPhotos)
        let fresh = EntryEditorModel(
            locationProvider: LocationFake(),
            camera: CameraFake(.allowed),
            photoPreparer: PhotoPreparerFake()
        )
        #expect(fresh.remainingPhotoSlots == maxPhotos)
        await self.importPhotos((0 ... maxPhotos).map { Data([UInt8($0)]) }, in: fresh)
        #expect(fresh.addedPhotos.count == maxPhotos)
        #expect(fresh.remainingPhotoSlots == 0)
        fresh.openCamera()
        #expect(!fresh.isWorkingOnPhoto)

        let editor = EntryEditorModel(
            entry: self.savedEntry(photos: [testPhoto, secondPhoto]),
            locationProvider: LocationFake(),
            photoPreparer: PhotoPreparerFake()
        )
        #expect(editor.remainingPhotoSlots == maxPhotos - 2)
        editor.removeSavedPhoto(id: testPhoto.id)
        #expect(editor.remainingPhotoSlots == maxPhotos - 1)
        #expect(editor.canRestoreSavedPhotos)
        await self.importPhotos(
            (0 ..< maxPhotos).map { Data([UInt8($0)]) },
            in: editor
        )
        #expect(editor.addedPhotos.count == maxPhotos - 1)
        #expect(editor.remainingPhotoSlots == 0)
        // Restoring the removed photo would exceed the limit.
        #expect(!editor.canRestoreSavedPhotos)
        editor.restoreSavedPhotos()
        #expect(editor.keptPhotoIDs == [secondPhoto.id])
    }

    @Test func aFailedPhotoKeepsThePhotosPreparedBeforeIt() async {
        let editor = EntryEditorModel(
            locationProvider: LocationFake(),
            photoPreparer: PhotoPreparerFake()
        )
        editor.importPhotos([
            { .library(Data([1])) },
            { throw PhotoFailure.unreadable },
            { .library(Data([3])) },
        ])
        await self.nextPhotoState(in: editor)
        #expect(editor.addedPhotos.map(\.jpeg) == [Data([1])])
        guard case .failed(.unreadable) = editor.photoState else {
            Issue.record("Expected a photo import failure")
            return
        }
    }

    @Test func savedPhotoLoadsOnlyOnRequestAndCanRetry() async throws {
        let client = ClientFake()
        let fieldlog = FieldlogModel(client: client)
        let photo = SavedEntryPhotoModel()
        #expect(client.photoRequests.isEmpty)
        await photo.load(using: fieldlog, entryID: "entry", photoID: testPhoto.id)
        guard case .failed = photo.state else {
            Issue.record("Expected a failed download")
            return
        }
        client.photo = { _ in Data([0]) }
        await photo.load(using: fieldlog, entryID: "entry", photoID: testPhoto.id)
        guard case .failed = photo.state else {
            Issue.record("Expected a decoding failure")
            return
        }
        let fixture = try sourceJPEG()
        client.photo = { _ in fixture }
        await photo.load(using: fieldlog, entryID: "entry", photoID: testPhoto.id)
        guard case .ready = photo.state else {
            Issue.record("Expected an image after retry")
            return
        }
        #expect(client.photoRequests == ["entry", "entry", "entry"])
        #expect(client.requestedPhotoIDs == [testPhoto.id, testPhoto.id, testPhoto.id])
    }

    @Test func eachSavedPhotoLoadsAndCachesByItsOwnID() async throws {
        let client = ClientFake()
        let fixture = try sourceJPEG()
        client.photo = { _ in fixture }
        let fieldlog = FieldlogModel(client: client)

        let first = SavedEntryPhotoModel()
        await first.load(using: fieldlog, entryID: "entry", photoID: testPhoto.id)
        #expect(fieldlog.cachedPhoto(entryID: "entry", photoID: testPhoto.id) != nil)
        #expect(fieldlog.cachedPhoto(entryID: "entry", photoID: secondPhoto.id) == nil)

        let second = SavedEntryPhotoModel()
        await second.load(using: fieldlog, entryID: "entry", photoID: secondPhoto.id)
        let cached = SavedEntryPhotoModel()
        cached.showCachedIfAvailable(using: fieldlog, entryID: "entry", photoID: testPhoto.id)
        guard case .ready = cached.state else {
            Issue.record("Expected the cached first photo")
            return
        }
        #expect(client.requestedPhotoIDs == [testPhoto.id, secondPhoto.id])
    }

    @Test func libraryJPEGIsUprightResizedAndStrippedOfSourceMetadata() throws {
        let source = try sourceJPEG()
        let input = try #require(CGImageSourceCreateWithData(source as CFData, nil))
        let original =
            try #require(CGImageSourceCopyPropertiesAtIndex(input, 0, nil) as? [String: Any])
        #expect(original[kCGImagePropertyGPSDictionary as String] != nil)
        #expect(original[kCGImagePropertyTIFFDictionary as String] != nil)
        #expect(original[kCGImagePropertyOrientation as String] as? Int == 6)

        let output = try EntryPhotoNormalizer.normalize(
            .library(source),
            maxBytes: 16384,
            maxDimension: 64
        )
        try self.expectUploadJPEGProfile(output)
        let result = try #require(CGImageSourceCreateWithData(output as CFData, nil))
        let properties =
            try #require(CGImageSourceCopyPropertiesAtIndex(result, 0, nil) as? [String: Any])
        #expect(CGImageSourceGetType(result) as String? == UTType.jpeg.identifier)
        #expect(properties[kCGImagePropertyPixelWidth as String] as? Int == 32)
        #expect(properties[kCGImagePropertyPixelHeight as String] as? Int == 64)
        #expect(properties[kCGImagePropertyGPSDictionary as String] == nil)
        #expect((properties[kCGImagePropertyTIFFDictionary as String] as? [
            String: Any
        ])?[kCGImagePropertyTIFFArtist as String] ==
            nil)
        #expect((properties[kCGImagePropertyOrientation as String] as? Int ?? 1) == 1)
    }

    #if os(iOS)
        @Test func cameraOrientationAndEncodingLimits() throws {
            let pixels = try syntheticImage()
            let camera = UIImage(cgImage: pixels, scale: 1, orientation: .rightMirrored)
            let jpeg = try EntryPhotoNormalizer.normalize(
                .camera(camera),
                maxBytes: 4096,
                maxDimension: 32
            )
            try self.expectUploadJPEGProfile(jpeg)
            let image = try #require(UIImage(data: jpeg)?.cgImage)
            #expect(image.width == 16)
            #expect(image.height == 32)
            #expect(jpeg.count <= 4096)
            #expect(throws: PhotoFailure.tooLarge) {
                try EntryPhotoNormalizer.normalize(.camera(camera), maxBytes: 1, maxDimension: 32)
            }
        }
    #endif

    @Test func stripsEncoderMetadataAndRejectsUnsupportedJPEGProfiles() throws {
        let clean = try EntryPhotoNormalizer.normalize(
            .library(self.sourceJPEG()),
            maxBytes: 16384,
            maxDimension: 64
        )
        var withMetadata = Data(clean.prefix(2))
        for marker: UInt8 in [0xE0, 0xE1, 0xED, 0xEF, 0xFE] {
            // Marker-like bytes inside the payload are not interpreted as JPEG structure.
            withMetadata.append(contentsOf: [0xFF, marker, 0, 5, 0xFF, 0xDA, 0xFF])
        }
        withMetadata.append(contentsOf: clean.dropFirst(2))
        #expect(try EntryPhotoNormalizer.stripEncoderMetadata(from: withMetadata) == clean)

        let invalidLength = Data([0xFF, 0xD8, 0xFF, 0xE1, 0, 1, 0xFF, 0xD9])
        let truncatedSegment = Data([0xFF, 0xD8, 0xFF, 0xE1, 0, 20, 0xFF, 0xD9])
        let scanWithComment = Data(clean.dropLast(2)) + Data([0xFF, 0xFE, 0, 3, 42, 0xFF, 0xD9])
        var progressive = clean
        let frame = try #require(progressive.range(of: Data([0xFF, 0xC0])))
        progressive[frame.lowerBound + 1] = 0xC2
        for invalid in [
            invalidLength,
            truncatedSegment,
            scanWithComment,
            progressive,
            clean + Data([0]),
        ] {
            #expect(throws: PhotoFailure.unreadable) {
                try EntryPhotoNormalizer.stripEncoderMetadata(from: invalid)
            }
        }
    }

    private func expectUploadJPEGProfile(_ jpeg: Data) throws {
        let bytes = Array(jpeg)
        try #require(bytes.starts(with: [0xFF, 0xD8]))
        var offset = 2
        var markers = [UInt8]()
        var sawScan = false
        while offset + 3 < bytes.count {
            try #require(bytes[offset] == 0xFF)
            let marker = bytes[offset + 1]
            let length = Int(bytes[offset + 2]) * 256 + Int(bytes[offset + 3])
            try #require(length >= 2 && offset + 2 + length <= bytes.count)
            if marker == 0xC0 {
                try #require(length >= 8)
                #expect(bytes[offset + 4] == 8)
                #expect([1, 3].contains(bytes[offset + 9]))
            }
            offset += 2 + length
            if marker == 0xDA {
                sawScan = true
                break
            }
            markers.append(marker)
        }
        #expect(markers.filter { $0 == 0xC0 }.count == 1)
        #expect(markers.contains(0xC4) && markers.contains(0xDB))
        #expect(markers.allSatisfy { [0xC0, 0xC4, 0xDB, 0xDD].contains($0) })
        try #require(sawScan && offset < bytes.count - 2)
        while offset < bytes.count - 2 {
            if bytes[offset] == 0xFF {
                let code = bytes[offset + 1]
                try #require(code == 0 || (0xD0 ... 0xD7).contains(code))
                offset += 1
            }
            offset += 1
        }
        #expect(offset == bytes.count - 2)
        #expect(bytes.suffix(2).elementsEqual([0xFF, 0xD9]))
    }

    private func savedEntry(photos: [EntryPhoto] = [testPhoto]) -> LogEntry {
        LogEntry(
            id: "entry",
            title: "Synthetic note",
            note: "Draft text",
            createdAt: Date(),
            location: nil,
            photos: photos
        )
    }

    private func importPhoto(_ bytes: Data, in editor: EntryEditorModel) async {
        editor.importPhoto { .library(bytes) }
        await self.nextPhotoState(in: editor)
    }

    private func importPhotos(_ photos: [Data], in editor: EntryEditorModel) async {
        editor.importPhotos(photos.map { bytes in { .library(bytes) } })
        await self.nextPhotoState(in: editor)
    }

    private func nextPhotoState(in editor: EntryEditorModel) async {
        let changes = AsyncStream<Void>.makeStream()
        withObservationTracking {
            _ = editor.photoState
        } onChange: {
            changes.continuation.yield(())
        }
        var states = changes.stream.makeAsyncIterator()
        _ = await states.next()
    }

    /// A 128 by 64 blue bitmap with a yellow left quarter, so orientation changes are visible.
    private func syntheticImage() throws -> CGImage {
        let context = try #require(CGContext(
            data: nil, width: 128, height: 64, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        context.setFillColor(CGColor(srgbRed: 0, green: 0.48, blue: 1, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: 128, height: 64))
        context.setFillColor(CGColor(srgbRed: 1, green: 0.8, blue: 0, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: 32, height: 64))
        return try #require(context.makeImage())
    }

    private func sourceJPEG() throws -> Data {
        let pixels = try syntheticImage()
        let data = NSMutableData()
        let destination = try #require(CGImageDestinationCreateWithData(
            data as CFMutableData,
            UTType.jpeg.identifier as CFString,
            1,
            nil
        ))
        CGImageDestinationAddImage(destination, pixels, [
            kCGImagePropertyOrientation: 6,
            kCGImagePropertyGPSDictionary: [
                kCGImagePropertyGPSLatitude: 60.1699,
                kCGImagePropertyGPSLatitudeRef: "N",
            ],
            kCGImagePropertyTIFFDictionary: [kCGImagePropertyTIFFArtist: "Synthetic metadata"],
        ] as CFDictionary)
        try #require(CGImageDestinationFinalize(destination))
        return data as Data
    }
}

@MainActor
private struct CameraFake: EntryCameraAuthorizing {
    enum Access { case allowed, denied }
    let access: Access

    init(_ access: Access) {
        self.access = access
    }

    func authorize() async throws {
        if case .denied = self.access {
            throw PhotoFailure.cameraDenied
        }
    }
}

@MainActor
struct PhotoPreparerFake: EntryPhotoPreparing {
    func prepare(_ source: EntryPhotoSource) async throws -> Data {
        guard case let .library(data) = source else { throw PhotoFailure.unreadable }
        return data
    }
}

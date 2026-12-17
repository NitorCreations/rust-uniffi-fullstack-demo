@testable import Fieldlog
import Foundation
import Testing
import UniformTypeIdentifiers

@MainActor
struct SharedEntryPhotoTests {
    @Test func theSharedPhotoDownloadsOnlyWhenExported() async throws {
        // Exporting a Transferable outside a share sheet needs these versions.
        guard #available(iOS 18.2, macOS 15.2, *) else { return }
        let client = ClientFake()
        let jpeg = Data([0xFF, 0xD8, 0xFF, 0xD9])
        client.photo = { _ in jpeg }
        let model = FieldlogModel(client: client)
        let photo = SharedEntryPhoto(
            entryID: "heron",
            photoID: testPhoto.id,
            title: "Heron/lake",
            fieldlog: model
        )
        #expect(client.photoRequests.isEmpty)

        let exported = try await photo.exported(as: .jpeg)

        #expect(exported == jpeg)
        #expect(client.photoRequests == ["heron"])
        #expect(client.requestedPhotoIDs == [testPhoto.id])
        #expect(sharedPhotoName(title: photo.title) == "Heronlake.jpg")
    }
}

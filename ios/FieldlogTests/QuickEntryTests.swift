@testable import Fieldlog
import Foundation
import Testing

/// These tests share the app's quick entry router, so they run one at a time.
@Suite(.serialized)
@MainActor
struct QuickEntryTests {
    @Test func newEntryLinkRequestsTheEditorOnce() throws {
        let router = QuickEntryRouter()
        #expect(QuickEntryLink.newEntryURL.absoluteString == "fieldlog://new")
        #expect(!router.takeNewEntryRequest())

        #expect(router.handle(QuickEntryLink.newEntryURL))
        #expect(router.wantsNewEntry)
        #expect(router.takeNewEntryRequest())
        #expect(!router.wantsNewEntry)
        #expect(!router.takeNewEntryRequest())

        #expect(try router.handle(#require(URL(string: "FIELDLOG://NEW"))))
        #expect(router.takeNewEntryRequest())
    }

    @Test func otherLinksAreLeftToTheirHandlers() throws {
        let router = QuickEntryRouter()
        for link in [
            "dev.fieldlog.ios-debug:/oauth2redirect?code=abc",
            "fieldlog://notes",
            "https://new",
        ] {
            #expect(try !router.handle(#require(URL(string: link))))
        }
        #expect(!router.wantsNewEntry)
    }

    @Test func intentRequestsTheNewEntryEditor() async throws {
        _ = QuickEntryRouter.shared.takeNewEntryRequest()
        _ = try await NewEntryIntent().perform()
        #expect(QuickEntryRouter.shared.wantsNewEntry)
        #expect(QuickEntryRouter.shared.takeNewEntryRequest())
        #expect(NewEntryIntent.openAppWhenRun)
    }
}

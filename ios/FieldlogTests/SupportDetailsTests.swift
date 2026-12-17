@testable import Fieldlog
import Foundation
import Testing

@MainActor
struct SupportDetailsTests {
    private static let requestID = "0f6c1a52-3b1c-4c56-9c7e-0a4d5d2f8b11"
    private static let failure = FieldlogError.Server(
        status: 500,
        detail: "database error",
        requestId: requestID
    )

    @Test(arguments: [true, false])
    func showsTheCodeAndAShortReference(showsEverything: Bool) throws {
        let report = try #require(ErrorReport(Self.failure))
        let details = SupportDetails(report: report, showsEverything: showsEverything)
        #expect(details.summary == "SERVER_ERROR · Ref: 0f6c1a52")
    }

    @Test(arguments: [true, false])
    func showsOnlyTheCodeWithoutARequestID(showsEverything: Bool) throws {
        let report = try #require(ErrorReport(FieldlogError.Network(detail: "offline")))
        let details = SupportDetails(report: report, showsEverything: showsEverything)
        #expect(details.summary == "UNAVAILABLE")
    }

    @Test func onlyDebugBuildsShowTechnicalDetails() throws {
        let report = try #require(ErrorReport(Self.failure))
        #expect(SupportDetails(report: report, showsEverything: false).debugText == nil)
        #expect(SupportDetails(report: report, showsEverything: true).debugText == """
        code: SERVER_ERROR
        status: 500
        detail: server error 500: database error
        request ID: \(Self.requestID)
        """)

        let offline = try #require(ErrorReport(FieldlogError.Network(detail: "offline")))
        #expect(SupportDetails(report: offline, showsEverything: true).debugText == """
        code: UNAVAILABLE
        detail: network error: offline
        """)
    }

    @Test func errorsFromTheAppHaveNoReport() {
        #expect(ErrorReport(FieldlogFailure.busy) == nil)
    }

    @Test func aReportBelongsToTheErrorOnScreen() async throws {
        let client = ClientFake()
        client.delete = { _ in throw Self.failure }
        let model = FieldlogModel(client: client)
        var reads = client.reads.stream.makeAsyncIterator()
        let failed = Task { await model.refresh() }
        try client.failRead(#require(await reads.next()), with: Self.failure)
        await failed.value
        #expect(model.refreshError == .server)
        #expect(model.refreshReport?.requestId == Self.requestID)

        let loaded = Task { await model.refresh() }
        try client.completeRead(#require(await reads.next()), with: [])
        await loaded.value
        #expect(model.refreshError == nil)
        #expect(model.refreshReport == nil)

        await model.delete(id: "missing")
        #expect(model.deleteError == .server)
        #expect(model.deleteReport?.requestId == Self.requestID)
    }
}

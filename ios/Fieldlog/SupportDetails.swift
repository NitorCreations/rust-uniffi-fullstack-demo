import SwiftUI

/// The part of an error that helps find its cause: a stable code and the reference of the request in the backend log.
struct SupportDetails: Equatable {
    /// How much of the request ID is shown. The IDs are random, so this is enough to find one request.
    private static let referenceLength = 8

    #if DEBUG
        static let isDebugBuild = true
    #else
        static let isDebugBuild = false
    #endif

    let report: ErrorReport
    /// Shows the technical description, the HTTP status, and the whole request ID. Release builds never do.
    var showsEverything = Self.isDebugBuild

    /// One line with the code, and the reference when the backend sent one.
    var summary: String {
        guard let id = self.report.requestId else { return self.report.code }
        let reference = String(localized: "Ref: \(String(id.prefix(Self.referenceLength)))")
        return "\(self.report.code) · \(reference)"
    }

    /// Untranslated details for a developer, or nil in a release build.
    var debugText: String? {
        guard self.showsEverything else { return nil }
        return [
            "code: \(self.report.code)",
            self.report.status.map { "status: \($0)" },
            "detail: \(self.report.detail)",
            self.report.requestId.map { "request ID: \($0)" },
        ].compactMap(\.self).joined(separator: "\n")
    }
}

/// Shows the support details of a failed request below its localized message, or nothing without a report.
struct SupportDetailsView: View {
    let report: ErrorReport?

    var body: some View {
        if let report {
            let details = SupportDetails(report: report)
            VStack(alignment: .leading, spacing: 6) {
                Text(verbatim: details.summary)
                    .accessibilityIdentifier("supportCode")
                if let debugText = details.debugText {
                    Text(verbatim: debugText).monospaced()
                    Button("Copy Error Details", systemImage: "doc.on.doc") {
                        PlatformServices.copyToPasteboard(debugText)
                    }
                    // A list row would otherwise run the action for a tap anywhere in it.
                    .buttonStyle(.borderless)
                    .accessibilityIdentifier("copyErrorDetailsButton")
                }
            }
            .font(.caption)
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.leading)
            .textSelection(.enabled)
        }
    }
}

extension ErrorReport {
    /// The report of an error that the Rust core returned. Errors that the app makes itself have none.
    init?(_ error: any Error) {
        guard let error = error as? FieldlogError else { return nil }
        self = errorReport(error: error)
    }
}

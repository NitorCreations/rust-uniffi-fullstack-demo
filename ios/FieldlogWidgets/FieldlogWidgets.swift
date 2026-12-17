import AppIntents
import SwiftUI
import WidgetKit

/// The Home Screen widget and Control Center control, which both open the new-note editor.
@main
struct FieldlogWidgets: WidgetBundle {
    var body: some Widget {
        NewEntryWidget()
        NewEntryControl()
    }
}

/// A small Home Screen widget that opens the new-note editor.
struct NewEntryWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "dev.fieldlog.app.new-entry", provider: NewEntryTimeline()) { _ in
            NewEntryWidgetView()
        }
        .configurationDisplayName("New Note")
        .description("Opens the editor for a new note.")
        .supportedFamilies([.systemSmall])
    }
}

/// The widget never changes, so its timeline holds one entry.
struct NewEntryTimeline: TimelineProvider {
    struct Entry: TimelineEntry {
        let date: Date
    }

    func placeholder(in _: Context) -> Entry {
        Entry(date: .now)
    }

    func getSnapshot(in _: Context, completion: @escaping (Entry) -> Void) {
        completion(Entry(date: .now))
    }

    func getTimeline(in _: Context, completion: @escaping (Timeline<Entry>) -> Void) {
        completion(Timeline(entries: [Entry(date: .now)], policy: .never))
    }
}

private struct NewEntryWidgetView: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Image(systemName: "square.and.pencil")
                .font(.title)
                .foregroundStyle(.tint)
                .accessibilityHidden(true)
            Spacer(minLength: 0)
            Text("New Note")
                .font(.headline)
            Text("Write a note")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
        .containerBackground(.fill.tertiary, for: .widget)
        .widgetURL(QuickEntryLink.newEntryURL)
    }
}

/// A Control Center control that opens the new-note editor.
@available(iOS 18.0, *)
struct NewEntryControl: ControlWidget {
    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: "dev.fieldlog.app.new-entry-control") {
            ControlWidgetButton(action: OpenNewEntryIntent()) {
                Label("New Note", systemImage: "square.and.pencil")
            }
        }
        .displayName("New Note")
        .description("Opens the editor for a new note.")
    }
}

/// Opens the quick entry link, which the app routes to the new-note editor.
@available(iOS 18.0, *)
struct OpenNewEntryIntent: AppIntent {
    static let title: LocalizedStringResource = "New Note"
    static let isDiscoverable = false

    func perform() async throws -> some IntentResult & OpensIntent {
        .result(opensIntent: OpenURLIntent(QuickEntryLink.newEntryURL))
    }
}

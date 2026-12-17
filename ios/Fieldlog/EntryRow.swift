import SwiftUI

/// How much of a note's date a row shows, given the section it is in.
enum EntryRowDate {
    case time
    case weekdayAndTime
    case dayAndTime
    case full
}

/// A run of notes that share a date section, such as Today or a month.
struct EntryGroup: Identifiable {
    let id: String
    let title: LocalizedStringResource?
    let rowDate: EntryRowDate
    var entries: [LogEntry]

    /// Splits already sorted notes into date sections, or one untitled section when sorted by title.
    /// Sections follow calendar days in `calendar`'s time zone.
    static func groups(
        _ entries: [LogEntry],
        byDate: Bool,
        now: Date = .now,
        calendar: Calendar = .current
    ) -> [Self] {
        guard byDate else {
            return entries.isEmpty ? [] : [Self(
                id: "all",
                title: nil,
                rowDate: .full,
                entries: entries
            )]
        }
        // The core picks each note's heading, so iPhone, iPad, Mac, Android, and the web agree.
        let groups = groupEntries(
            entries: entries,
            now: now,
            timeZone: calendar.timeZone.identifier
        )
        return groups.enumerated().map { index, group in
            let section = Self(section: group.section, calendar: calendar)
            return Self(
                // A later-dated note can start a second run of the current month, so the index keeps ids unique.
                id: "\(index)-\(section.id)",
                title: section.title,
                rowDate: section.rowDate,
                entries: group.entries
            )
        }
    }

    private init(
        id: String,
        title: LocalizedStringResource?,
        rowDate: EntryRowDate,
        entries: [LogEntry]
    ) {
        self.id = id
        self.title = title
        self.rowDate = rowDate
        self.entries = entries
    }

    private init(section: EntrySection, calendar: Calendar) {
        switch section {
            case .today:
                self.init(id: "today", title: "Today", rowDate: .time, entries: [])
            case .yesterday:
                self.init(id: "yesterday", title: "Yesterday", rowDate: .time, entries: [])
            case .thisWeek:
                self.init(id: "week", title: "This week", rowDate: .weekdayAndTime, entries: [])
            case let .month(year, month):
                let start = calendar
                    .date(from: DateComponents(year: Int(year), month: Int(month))) ?? .now
                self.init(
                    id: "month-\(year)-\(month)",
                    title: "\(start, format: .dateTime.month(.wide).year())",
                    rowDate: .dayAndTime,
                    entries: []
                )
        }
    }
}

struct EntryRow: View {
    @Environment(FieldlogModel.self) private var model
    let entry: LogEntry
    let date: EntryRowDate
    let isDeleting: Bool
    let hasPendingEdit: Bool

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(self.entry.title).font(.headline).rowForeground()
                if let note = entry.note {
                    Text(note).font(.subheadline).rowForeground(secondary: true).lineLimit(2)
                }
                HStack(spacing: 6) {
                    self.dateText
                        .font(.caption)
                        .rowForeground(secondary: true)
                    if self.entry.location != nil {
                        EntryChip("Location", systemImage: "mappin.and.ellipse")
                            .accessibilityLabel("Has location")
                    }
                    if self.entry.audio != nil {
                        EntryChip("Audio", systemImage: "waveform")
                            .accessibilityLabel("Has audio clip")
                    }
                    if !self.entry.photos.isEmpty, self.thumbnail == nil {
                        EntryChip("Photo", systemImage: "photo")
                            .accessibilityLabel("Has photo")
                    }
                }
                if !self.entry.tags.isEmpty {
                    EntryRowTags(tags: self.entry.tags)
                }
                if self.isDeleting {
                    ProgressView("Deleting note…")
                }
                if self.hasPendingEdit {
                    Label("Edit pending", systemImage: "clock")
                        .font(.caption)
                        .rowForeground(secondary: true)
                }
            }
            Spacer(minLength: 0)
            if let thumbnail {
                // The first photo, only once the detail view downloaded it, so the list never fetches photos.
                Image(platformImage: thumbnail)
                    .resizable()
                    .scaledToFill()
                    .frame(width: 52, height: 52)
                    .clipShape(.rect(cornerRadius: 8, style: .continuous))
                    .accessibilityLabel("Has photo")
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }

    private var thumbnail: PlatformImage? {
        self.entry.photos.first.flatMap { photo in
            self.model.cachedPhoto(entryID: self.entry.id, photoID: photo.id)
        }
    }

    private var dateText: Text {
        let date = displayTime(entry: self.entry)
        return switch self.date {
            case .time: Text(date, format: .dateTime.hour().minute())
            case .weekdayAndTime: Text(date, format: .dateTime.weekday(.wide).hour().minute())
            case .dayAndTime: Text(date, format: .dateTime.day().month().hour().minute())
            case .full: Text(date, format: .dateTime.year().month().day().hour().minute())
        }
    }
}

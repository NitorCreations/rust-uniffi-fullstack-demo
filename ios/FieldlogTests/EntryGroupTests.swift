@testable import Fieldlog
import Foundation
import Testing

struct EntryGroupTests {
    private let now = ISO8601DateFormatter().date(from: "2026-12-17T10:00:00Z")!

    @Test func groupsFollowTheCalendarTimeZone() throws {
        var helsinki = Calendar(identifier: .gregorian)
        helsinki.timeZone = try #require(TimeZone(identifier: "Europe/Helsinki"))
        let entries = [
            self.entry("past-midnight", "2026-12-16T23:30:00Z"),
            self.entry("monday", "2026-12-14T12:00:00Z"),
            self.entry("november", "2026-11-30T12:00:00Z"),
        ]

        let groups = EntryGroup.groups(entries, byDate: true, now: self.now, calendar: helsinki)

        #expect(groups.map(\.id) == ["0-today", "1-week", "2-month-2026-11"])
        #expect(groups.map(\.rowDate) == [.time, .weekdayAndTime, .dayAndTime])
        #expect(groups.map { $0.entries.map(\.id) } == [
            ["past-midnight"],
            ["monday"],
            ["november"],
        ])
    }

    @Test func repeatedSectionsKeepUniqueIDs() {
        var utc = Calendar(identifier: .gregorian)
        utc.timeZone = .gmt
        let entries = [
            self.entry("next-week", "2026-12-24T12:00:00Z"),
            self.entry("today", "2026-12-17T08:00:00Z"),
            self.entry("earlier", "2026-12-01T12:00:00Z"),
        ]

        let groups = EntryGroup.groups(entries, byDate: true, now: self.now, calendar: utc)

        #expect(groups.map(\.id) == ["0-month-2026-12", "1-today", "2-month-2026-12"])
        #expect(EntryGroup.groups(entries, byDate: false).map(\.id) == ["all"])
    }

    @MainActor
    @Test func theListCacheAnswersAsTheCoreDoesWheneverAnInputChanges() throws {
        var utc = Calendar(identifier: .gregorian)
        utc.timeZone = .gmt
        var helsinki = utc
        helsinki.timeZone = try #require(TimeZone(identifier: "Europe/Helsinki"))
        let today = self.entry("today", "2026-12-17T08:00:00Z")
        let late = self.entry("late", "2026-12-16T23:30:00Z")
        let older = self.entry("older", "2026-12-01T12:00:00Z")
        let tomorrow = try #require(utc.date(byAdding: .day, value: 1, to: self.now))
        var titleOrder = EntryListQuery()
        titleOrder.sort = .title
        var search = EntryListQuery()
        search.text = "late"
        var unsynced = EntryListQuery()
        unsynced.filter = .pending
        let cache = EntryListCache()

        // Each step changes one input from the step before it, and the first is asked twice.
        let steps: [(
            entries: [LogEntry],
            pending: [String],
            query: EntryListQuery,
            now: Date,
            calendar: Calendar
        )] = [
            ([today, late, older], [], EntryListQuery(), self.now, utc),
            ([today, late, older], [], EntryListQuery(), self.now, utc),
            ([today, late], [], EntryListQuery(), self.now, utc),
            ([today, late], [], titleOrder, self.now, utc),
            ([today, late], [], search, self.now, utc),
            ([today, late], [], unsynced, self.now, utc),
            ([today, late], ["late"], unsynced, self.now, utc),
            ([today, late], ["late"], EntryListQuery(), self.now, utc),
            ([today, late], ["late"], EntryListQuery(), tomorrow, utc),
            ([today, late], ["late"], EntryListQuery(), tomorrow, helsinki),
        ]
        for step in steps {
            let listing = cache.listing(
                entries: step.entries,
                pendingEntryIDs: step.pending,
                query: step.query,
                now: step.now,
                calendar: step.calendar
            )
            let shown = step.query.apply(to: step.entries, pendingEntryIDs: step.pending)
            let groups = EntryGroup.groups(
                shown,
                byDate: step.query.sort != .title,
                now: step.now,
                calendar: step.calendar
            )
            #expect(listing.entries == shown)
            #expect(listing.groups.map(\.id) == groups.map(\.id))
            #expect(listing.groups.map(\.entries) == groups.map(\.entries))
        }
        #expect(cache.listing(entries: [late], pendingEntryIDs: [], query: unsynced).entries
            .isEmpty)

        let tagged = [self.entry("a", "2026-12-17T08:00:00Z", tags: ["moss", "rain"])]
        #expect(cache.tags(entries: tagged) == allTags(entries: tagged))
        #expect(cache.tags(entries: tagged) == allTags(entries: tagged))
        #expect(cache.tags(entries: [today]).isEmpty)
    }

    private func entry(_ id: String, _ observed: String, tags: [String] = []) -> LogEntry {
        LogEntry(
            id: id,
            title: id,
            note: nil,
            createdAt: ISO8601DateFormatter().date(from: observed)!,
            location: nil,
            photos: [],
            tags: tags
        )
    }
}

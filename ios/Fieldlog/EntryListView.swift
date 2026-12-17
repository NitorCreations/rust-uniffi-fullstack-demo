import SwiftUI

/// Why the notes list asks the user to sign in.
enum AccountBanner {
    /// The user chose to keep notes on this device.
    case localOnly
    /// The account's session ended.
    /// Cached notes stay visible but cannot sync.
    case signInAgain
}

/// The notes list's search text, filter, sort order, and tag, which the core applies.
struct EntryListQuery: Equatable {
    var text = ""
    var filter: EntryFilter = .all
    var sort: EntrySort = .newest
    /// Only notes with this tag, or every note when nil.
    var tag: String?

    /// The query the core runs.
    var coreQuery: EntryQuery {
        EntryQuery(text: self.text, filter: self.filter, sort: self.sort, tag: self.tag)
    }

    /// Whether the search, filter, or tag hides some notes.
    var isFiltering: Bool {
        !self.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || self.filter != .all
            || self.tag != nil
    }

    /// The notes to show, in display order.
    func apply(to entries: [LogEntry], pendingEntryIDs: [String]) -> [LogEntry] {
        queryEntries(entries: entries, query: self.coreQuery, pendingEntryIds: pendingEntryIDs)
    }

    /// Clears the search, filter, and tag, keeping the sort order.
    mutating func clearFilters() {
        self.text = ""
        self.filter = .all
        self.tag = nil
    }
}

/// The notes a list shows, their sections, and the tags in use, as last worked out for one set of inputs.
///
/// The core filters, sorts, and groups the notes, and each request copies every note to it and back.
/// The list is drawn again for many changes that leave these inputs alone, such as a sync status,
/// so the core is asked again only when an input differs.
@MainActor
final class EntryListCache {
    /// The notes to show in display order, and the same notes split into sections.
    struct Listing {
        var entries: [LogEntry] = []
        var groups: [EntryGroup] = []
    }

    private struct ListingInputs: Equatable {
        let entries: [LogEntry]
        let pendingEntryIDs: [String]
        let query: EntryListQuery
        /// Sections such as Today depend on the calendar day, so a new day asks again.
        let day: Date
        let timeZone: TimeZone
    }

    private var listingInputs: ListingInputs?
    private var listing = Listing()
    private var tagEntries: [LogEntry]?
    private var tags: [String] = []

    /// The notes `query` shows from `entries`, in display order and in sections.
    func listing(
        entries: [LogEntry],
        pendingEntryIDs: [String],
        query: EntryListQuery,
        now: Date = .now,
        calendar: Calendar = .current
    ) -> Listing {
        let inputs = ListingInputs(
            entries: entries,
            pendingEntryIDs: pendingEntryIDs,
            query: query,
            day: calendar.startOfDay(for: now),
            timeZone: calendar.timeZone
        )
        if inputs != self.listingInputs {
            let shown = query.apply(to: entries, pendingEntryIDs: pendingEntryIDs)
            self.listing = Listing(
                entries: shown,
                groups: EntryGroup.groups(
                    shown,
                    byDate: query.sort != .title,
                    now: now,
                    calendar: calendar
                )
            )
            self.listingInputs = inputs
        }
        return self.listing
    }

    /// Tags in use among `entries`, most used first.
    func tags(entries: [LogEntry]) -> [String] {
        if entries != self.tagEntries {
            self.tags = allTags(entries: entries)
            self.tagEntries = entries
        }
        return self.tags
    }
}

struct EntryListView: View {
    /// What the detail column shows in the split layout.
    private enum ListSelection: Hashable {
        case entry(String)
        case pending(requestID: String)
    }

    @Environment(FieldlogModel.self) private var model
    @Environment(\.usesSplitLayout) private var usesSplitLayout
    @Environment(\.newEntry) private var newEntryCommand
    @State private var editor: EntryEditorModel?
    @State private var deleteCandidate: LogEntry?
    @State private var discardCandidate: FieldlogModel.Pending?
    @State private var selection: ListSelection?
    @State private var query = EntryListQuery()
    @State private var listCache = EntryListCache()
    let banner: AccountBanner?
    let signIn: (() -> Void)?
    let openSettings: () -> Void

    /// Room for the list's toolbar, which on Mac also holds the Notes and Map picker.
    private static var listMinWidth: CGFloat {
        #if os(macOS)
            380
        #else
            300
        #endif
    }

    private var listing: EntryListCache.Listing {
        self.listCache.listing(
            entries: self.model.entries,
            pendingEntryIDs: self.model.pending.compactMap(\.entryID),
            query: self.query
        )
    }

    /// Tags in use, most used first.
    private var knownTags: [String] {
        self.listCache.tags(entries: self.model.entries)
    }

    var body: some View {
        Group {
            if self.usesSplitLayout {
                NavigationSplitView {
                    self.notesList
                        .navigationSplitViewColumnWidth(
                            min: Self.listMinWidth,
                            ideal: Self.listMinWidth + 40,
                            max: 480
                        )
                } detail: {
                    self.detailColumn
                        // The note's heading already shows its title, which still names the Mac window.
                        .toolbar(removing: .title)
                    #if os(macOS)
                        // The notes column is too narrow for a titled button beside Filter and Refresh,
                        // so the Mac shows New Note at the trailing end of the window toolbar.
                        .newEntryButton(
                            action: self.newEntryCommand,
                            identifier: "newEntryButton",
                            splitLayout: true
                        )
                    #endif
                }
            } else {
                NavigationStack {
                    self.notesList
                }
            }
        }
        .sheet(item: self.$editor) { editor in
            EntryEditorView(editor: editor)
                .environment(self.model)
                .presentationSizing(.form)
        }
        .alert(
            "Delete Note?",
            isPresented: self.isConfirmingDelete,
            presenting: self.deleteCandidate
        ) { entry in
            Button("Delete", role: .destructive) {
                Task { await self.model.delete(id: entry.id) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { entry in
            Text(self.model.deleteConfirmation(title: entry.title))
        }
        .alert(
            "Discard Pending Save?",
            isPresented: self.isConfirmingDiscard,
            presenting: self.discardCandidate
        ) { pending in
            Button("Discard", role: .destructive) {
                // The model reports a failed discard as its sync error, which this list shows.
                Task { try? await self.model.discardFirstPending(expected: pending) }
            }
            .disabled(self.model.isMutating || self.model.isSyncing)
            Button("Cancel", role: .cancel) {}
        } message: { pending in
            Text(
                "The app will stop trying to send “\(pending.title)”. This won’t undo a save the server already received."
            )
        }
    }

    @ViewBuilder
    private var detailColumn: some View {
        if case let .entry(id) = self.selection,
           self.model.entries.contains(where: { $0.id == id })
        {
            EntryDetailView(entryID: id)
        } else if case let .pending(requestID) = self.selection,
                  self.model.pending.contains(where: { $0.requestID == requestID })
        {
            NavigationStack {
                PendingReview(requestID: requestID)
            }
            .id(requestID)
        } else {
            ContentUnavailableView(
                "Select a Note",
                systemImage: "doc.text",
                description: Text("Choose a note from the list to view its details.")
            )
        }
    }

    private var notesList: some View {
        // Selection drives the detail column on regular width and supports arrow-key navigation.
        List(selection: self.$selection) {
            self.statusSections
            self.entriesSection
        }
        .syncStatusFooter()
        .overlay {
            if self.model.entries.isEmpty, !self.showsOfflineControls {
                self.emptyContent
            } else if !self.model.entries.isEmpty, self.listing.entries.isEmpty,
                      self.query.isFiltering
            {
                ContentUnavailableView {
                    Label("No Matching Notes", systemImage: "magnifyingglass")
                } description: {
                    Text("Try a different search or filter.")
                } actions: {
                    Button("Clear Filters") { self.query.clearFilters() }
                        .buttonStyle(.bordered)
                }
            }
        }
        .searchable(text: self.$query.text, prompt: Text("Search notes"))
        .navigationTitle("Notes")
        .notebookViewPicker(placement: .principal)
        .toolbar { self.listToolbar }
        #if os(iOS)
            .newEntryButton(
                action: self.newEntryCommand,
                identifier: "newEntryButton",
                splitLayout: self.usesSplitLayout
            )
        #endif
            .focusedSceneValue(\.refreshEntries, self.refreshCommand)
            .sensoryFeedback(.success, trigger: self.model.adoptedNotice)
            .refreshable { await self.model.refresh() }
    }

    @ToolbarContentBuilder
    private var listToolbar: some ToolbarContent {
        if !self.model.entries.isEmpty {
            ToolbarItem {
                Menu("Filter & Sort", systemImage: self.filterSymbol) {
                    Picker("Filter & Sort", selection: self.$query.filter) {
                        Text("All notes").tag(EntryFilter.all)
                        Text("With photo").tag(EntryFilter.withPhoto)
                        Text("With location").tag(EntryFilter.withLocation)
                        Text("With audio").tag(EntryFilter.withAudio)
                        if !self.model.pending.isEmpty || self.query.filter == .pending {
                            Text("Unsynced edits").tag(EntryFilter.pending)
                        }
                    }
                    Divider()
                    Picker("Sort", selection: self.$query.sort) {
                        Text("Newest first").tag(EntrySort.newest)
                        Text("Oldest first").tag(EntrySort.oldest)
                        Text("Title").tag(EntrySort.title)
                    }
                }
            }
            let tags = self.knownTags
            if !tags.isEmpty || self.query.tag != nil {
                ToolbarItem {
                    Menu("Tag", systemImage: self.query.tag == nil ? "tag" : "tag.fill") {
                        Picker("Tag", selection: self.$query.tag) {
                            Text("All tags").tag(String?.none)
                            // A chosen tag stays listed after its last note loses it, so it can be cleared.
                            if let selected = self.query.tag, !tags.contains(selected) {
                                Text(verbatim: selected).tag(Optional(selected))
                            }
                            ForEach(tags, id: \.self) { tag in
                                Text(verbatim: tag).tag(Optional(tag))
                            }
                        }
                    }
                    .accessibilityIdentifier("tagFilterMenu")
                }
            }
            // Export covers every loaded note, not only the ones the search or filters show.
            ToolbarItem {
                NotesExportMenu(entries: self.model.entries)
            }
        }
        #if os(macOS)
            // Pull to refresh has no equivalent with a pointer or keyboard.
            // Mac apps open Settings from the app menu with Command-comma.
            ToolbarItem {
                Button("Refresh Notes", systemImage: "arrow.clockwise", action: self.refresh)
                    .disabled(!self.canRefresh)
            }
        #else
            if self.usesSplitLayout {
                // The list column is narrow, so refresh and Settings share one menu to leave room for the title.
                ToolbarItem {
                    Menu("More", systemImage: "ellipsis.circle") {
                        Button(
                            "Refresh Notes",
                            systemImage: "arrow.clockwise",
                            action: self.refresh
                        )
                        .disabled(!self.canRefresh)
                        Button("Settings", systemImage: "gearshape", action: self.openSettings)
                            .disabled(self.model.isMutating)
                    }
                    .accessibilityIdentifier("moreMenu")
                }
            } else {
                ToolbarItem {
                    Button("Settings", systemImage: "gearshape", action: self.openSettings)
                        .disabled(self.model.isMutating)
                        .accessibilityIdentifier("settingsButton")
                }
            }
        #endif
    }

    private var filterSymbol: String {
        self.query.filter == .all
            ? "line.3.horizontal.decrease.circle"
            : "line.3.horizontal.decrease.circle.fill"
    }

    /// Account, sync, and error sections above the notes.
    @ViewBuilder
    private var statusSections: some View {
        // An empty list already explains how to sign in again.
        if let banner, banner == .localOnly || !self.model.entries.isEmpty {
            self.bannerSection(banner)
        }
        if self.model.hasDeviceNotebookContent {
            Section("Device notebook") {
                Button("Manage Device Notes in Settings", action: self.openSettings)
                    .accessibilityIdentifier("deviceNotebookSettingsButton")
            }
        }
        if let count = self.model.adoptedNotice {
            Section {
                Label(
                    "\(count) note added to your account",
                    systemImage: "checkmark.icloud"
                )
                .accessibilityIdentifier("adoptedNotice")
            }
            .task(id: count) {
                try? await Task.sleep(for: .seconds(6))
                self.model.dismissAdoptedNotice()
            }
        }
        if self.model.pendingCount > 0 {
            self.pendingSection
        }
        if let failure = model.cacheError {
            Section("Offline cache could not be updated") {
                Label(failure.message, systemImage: "exclamationmark.triangle.fill")
                    .foregroundStyle(.red)
            }
        }
        if !self.model.entries.isEmpty, let failure = model.refreshError {
            Section("Could not refresh notes") {
                Label(failure.message, systemImage: "exclamationmark.triangle.fill")
                    .foregroundStyle(.red)
                SupportDetailsView(report: self.model.refreshReport)
                Button("Retry") { Task { await self.model.refresh() } }
            }
        }
        if let deleted = self.model.undoDeletion {
            Section {
                HStack {
                    Label("Deleted “\(deleted.title)”", systemImage: "trash")
                    Spacer()
                    Button("Undo") { Task { await self.model.undoDelete() } }
                        .accessibilityIdentifier("undoDeleteButton")
                }
            }
            .task(id: deleted.id) {
                try? await Task.sleep(for: .seconds(10))
                self.model.dismissUndoDeletion(id: deleted.id)
            }
        }
        if let failure = model.restoreError {
            Section("Could not restore note") {
                Label(failure.message, systemImage: "exclamationmark.triangle.fill")
                    .foregroundStyle(.red)
                SupportDetailsView(report: self.model.restoreReport)
            }
        }
        if let failure = model.deleteError {
            Section("Could not delete note") {
                Label(failure.message, systemImage: "exclamationmark.triangle.fill")
                    .foregroundStyle(.red)
                SupportDetailsView(report: self.model.deleteReport)
            }
        }
        if self.model.entries.isEmpty, self.showsOfflineControls {
            Section { self.emptyContent }
        }
    }

    private var entriesSection: some View {
        ForEach(self.listing.groups) { group in
            Section {
                ForEach(group.entries, id: \.id) { entry in
                    self.entryRow(entry, date: group.rowDate)
                }
            } header: {
                if let title = group.title {
                    Text(title)
                }
            }
        }
    }

    private func entryRow(_ entry: LogEntry, date: EntryRowDate) -> some View {
        let row = EntryRow(
            entry: entry,
            date: date,
            isDeleting: self.model.deletingID == entry.id,
            hasPendingEdit: self.model.hasPendingEdit(id: entry.id)
        )
        return Group {
            if self.usesSplitLayout {
                row
                    .tag(ListSelection.entry(entry.id))
                    .selectableRowTraits()
            } else {
                NavigationLink {
                    EntryDetailView(entryID: entry.id)
                } label: {
                    row
                }
            }
        }
        .swipeActions(allowsFullSwipe: false) {
            if self.model.canDelete(id: entry.id) {
                Button("Delete", systemImage: "trash") {
                    self.deleteCandidate = entry
                }
                .tint(.red)
            }
        }
        .contextMenu {
            if self.model.isConfigured, !self.model.hasPendingEdit(id: entry.id),
               self.model.deletingID != entry.id
            {
                Button("Edit", systemImage: "pencil") {
                    self.editor = EntryEditorModel(
                        entry: entry,
                        locationProvider: CoreLocationProvider(),
                        fieldlog: self.model
                    )
                }
            }
            if self.model.canDelete(id: entry.id) {
                Button("Delete", systemImage: "trash", role: .destructive) {
                    self.deleteCandidate = entry
                }
            }
        }
    }

    private func bannerSection(_ banner: AccountBanner) -> some View {
        Section {
            VStack(alignment: .leading, spacing: 4) {
                switch banner {
                    case .localOnly:
                        Label("Notes are only on this device", systemImage: "iphone")
                            .font(.headline)
                        Text(
                            "Signing in opens your account notebook. Device notes stay separate unless you choose to move them."
                        )
                    case .signInAgain:
                        Label(
                            "Session ended",
                            systemImage: "person.crop.circle.badge.exclamationmark"
                        )
                        .font(.headline)
                        Text("Account notes are locked. Sign in again to open them.")
                }
            }
            .font(.subheadline)
            .accessibilityElement(children: .combine)
            if let signIn {
                Button(
                    "Sign In",
                    action: signIn
                )
                .accessibilityIdentifier("bannerSignInButton")
            }
        }
    }

    private var refreshCommand: CommandAction? {
        self.canRefresh ? CommandAction { self.refresh() } : nil
    }

    private var canRefresh: Bool {
        self.model.isConfigured && !self.model.isRefreshing
    }

    private func refresh() {
        Task { await self.model.refresh() }
    }

    private var showsOfflineControls: Bool {
        self.model.pendingCount > 0 || self.model.cacheError != nil || self.model
            .hasDeviceNotebookContent
    }

    private var pendingSection: some View {
        Section {
            if self.model.isSyncing {
                ProgressView("Syncing pending saves…")
            } else if let failure = model.syncError {
                Text(failure.message)
                SupportDetailsView(report: self.model.syncReport)
            } else {
                Text("Waiting to sync with the server.")
            }
            ForEach(self.model.pending, id: \.requestID) { pending in
                if self.usesSplitLayout {
                    self.pendingLabel(pending)
                        .tag(ListSelection.pending(requestID: pending.requestID))
                        .selectableRowTraits()
                } else {
                    NavigationLink {
                        PendingReview(requestID: pending.requestID)
                    } label: {
                        self.pendingLabel(pending)
                    }
                }
            }
            Button("Retry Sync") { Task { await self.model.syncPending() } }
                .disabled(self.model.isMutating || self.model.isSyncing)
            if let candidate = self.model.firstUnresolvedPending {
                Button("Discard First Pending Save", role: .destructive) {
                    self.discardCandidate = candidate
                }
                .disabled(self.model.isMutating || self.model.isSyncing)
            }
        } header: {
            Text("\(self.model.pendingCount) save pending")
                .accessibilityIdentifier("pendingSaveCount")
        }
    }

    private func pendingLabel(_ pending: FieldlogModel.Pending) -> some View {
        Label {
            VStack(alignment: .leading, spacing: 2) {
                if pending.isDelete {
                    Text("Deleting \(pending.title)")
                } else {
                    Text("Review pending save: \(pending.title)")
                }
                HStack(spacing: 4) {
                    if !pending.isDelete {
                        Text(pending.entryID == nil ? "New note" : "Edited note")
                    }
                    if let queuedAt = pending.queuedAt {
                        Text(queuedAt, format: .dateTime.month().day().hour().minute())
                    }
                    if pending.hasPhoto {
                        Image(systemName: "photo")
                            .accessibilityLabel("Includes a photo")
                    }
                    if pending.hasAudio {
                        Image(systemName: "waveform")
                            .accessibilityLabel("Includes an audio clip")
                    }
                }
                .font(.caption)
                .foregroundStyle(.secondary)
            }
        } icon: {
            Image(
                systemName: self.model.conflicts[pending.requestID] != nil ? "exclamationmark.icloud"
                    : pending.isDelete ? "trash" : "clock"
            )
        }
    }

    private var isConfirmingDiscard: Binding<Bool> {
        Binding(
            get: { self.discardCandidate != nil },
            set: {
                if !$0 {
                    self.discardCandidate = nil
                }
            }
        )
    }

    private var isConfirmingDelete: Binding<Bool> {
        Binding(
            get: { self.deleteCandidate != nil },
            set: {
                if !$0 {
                    self.deleteCandidate = nil
                }
            }
        )
    }

    @ViewBuilder
    private var emptyContent: some View {
        if let failure = model.configurationError {
            ConfigurationStatusView(
                failure: failure,
                signIn: self.signIn,
                openSettings: self.openSettings
            )
        } else if let failure = model.refreshError {
            ContentUnavailableView {
                Label("Could Not Load Notes", systemImage: "exclamationmark.triangle")
            } description: {
                Text(failure.message)
                SupportDetailsView(report: self.model.refreshReport)
            } actions: {
                Button("Retry") { Task { await self.model.refresh() } }
            }
        } else if !self.model.hasLoaded {
            ProgressView("Loading notes…")
        } else {
            ContentUnavailableView {
                Label("No Notes Yet", systemImage: "book.closed")
            } description: {
                Text("Use New Note to write your first note.")
            }
        }
    }
}

/// Shared configuration or authentication-required empty view used across top-level tabs.
struct ConfigurationStatusView: View {
    let failure: FieldlogFailure
    let signIn: (() -> Void)?
    let openSettings: () -> Void

    var body: some View {
        ContentUnavailableView {
            if self.failure == .offlineStorage {
                Label("Offline Storage Unavailable", systemImage: "exclamationmark.triangle")
            } else if self.failure == .signInRequired {
                Label(
                    "Sign In Required",
                    systemImage: "person.crop.circle.badge.exclamationmark"
                )
            } else {
                Label("Backend Not Configured", systemImage: "gearshape")
            }
        } description: {
            Text(self.failure.message)
        } actions: {
            if self.failure == .signInRequired, let signIn = self.signIn {
                Button("Sign In", action: signIn)
            } else {
                Button("Open Settings", action: self.openSettings)
            }
        }
    }
}

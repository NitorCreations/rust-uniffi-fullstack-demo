import MapKit
import SwiftUI

struct EntryMapView: View {
    @Environment(FieldlogModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.usesSplitLayout) private var usesSplitLayout
    @Environment(\.newEntry) private var newEntryCommand
    @AppStorage("loadMapsByDefault") private var loadMapsByDefault = true
    @State private var position: MapCameraPosition = .automatic
    @State private var showingList: Bool?
    @State private var path: [String] = []
    /// The note shown beside the map on regular width, where pushing would hide the map.
    @State private var inspectedEntryID: String?
    let signIn: (() -> Void)?
    let openSettings: () -> Void

    private var isShowingList: Bool {
        self.showingList ?? !self.loadMapsByDefault
    }

    var body: some View {
        let content = EntryMapContent(model: model)
        let locations = content.locations
        NavigationStack(path: self.$path) {
            self.mapContent(content)
                .navigationTitle("Map")
            #if os(iOS)
                // A large title would push the map down.
                .navigationBarTitleDisplayMode(.inline)
            #endif
                .notebookViewPicker(placement: .navigation)
                .newEntryButton(
                    action: self.newEntryCommand,
                    identifier: "mapNewEntryButton",
                    splitLayout: self.usesSplitLayout
                )
                .navigationDestination(for: String.self) { entryID in
                    EntryDetailView(entryID: entryID)
                }
                .inspector(isPresented: self.isInspecting) {
                    if let entryID = self.inspectedEntryID {
                        NavigationStack {
                            EntryDetailView(entryID: entryID)
                        }
                        .inspectorColumnWidth(min: 320, ideal: 380)
                    }
                }
                .toolbar {
                    if !locations.isEmpty {
                        ToolbarItem(placement: .trailingActions) {
                            self.listToggle
                        }
                    }
                    if !locations.isEmpty, !self.isShowingList {
                        ToolbarItem(placement: .trailingActions) {
                            Button("Fit Pins", systemImage: "arrow.up.left.and.arrow.down.right") {
                                self.position = EntryMapContent.fittedPosition(for: locations)
                            }
                        }
                    }
                    ToolbarItem(placement: .trailingActions) {
                        #if os(macOS)
                            // Mac apps open Settings from the app menu with Command-comma.
                            Button(
                                "Refresh Notes",
                                systemImage: "arrow.clockwise",
                                action: self.refresh
                            )
                            .disabled(!self.canRefresh)
                        #else
                            Menu("More", systemImage: "ellipsis.circle") {
                                Button(
                                    "Refresh Notes",
                                    systemImage: "arrow.clockwise",
                                    action: self.refresh
                                )
                                .disabled(!self.canRefresh)
                                Button(
                                    "Settings",
                                    systemImage: "gearshape",
                                    action: self.openSettings
                                )
                                .disabled(self.model.isMutating)
                            }
                        #endif
                    }
                }
                .focusedSceneValue(
                    \.refreshEntries,
                    self.canRefresh ? CommandAction { self.refresh() } : nil
                )
        }
        .onChange(of: self.loadMapsByDefault) { _, enabled in
            self.showingList = !enabled
        }
        .onChange(of: locations, initial: true) { previous, current in
            // Keep a manually chosen viewport across edits and refreshes. Fit pins can restore the overview.
            if previous.isEmpty || !self.position.positionedByUser {
                self.position = EntryMapContent.fittedPosition(for: current)
            }
        }
        .sensoryFeedback(.selection, trigger: self.isShowingList)
    }

    @ViewBuilder
    private func mapContent(_ content: EntryMapContent) -> some View {
        switch content {
            case let .notConfigured(failure):
                ConfigurationStatusView(
                    failure: failure,
                    signIn: self.signIn,
                    openSettings: self.openSettings
                )
            case .loading:
                ProgressView("Loading notes…")
            case let .failed(failure):
                ContentUnavailableView {
                    Label("Could Not Load Notes", systemImage: "exclamationmark.triangle")
                } description: {
                    Text(failure.message)
                    SupportDetailsView(report: self.model.refreshReport)
                } actions: {
                    Button("Retry", action: self.refresh)
                }
            case .empty:
                ContentUnavailableView(
                    "No Located Notes", systemImage: "mappin.slash",
                    description: Text(
                        "Notes with a saved location will appear here. All notes are available in Notes."
                    )
                )
            case let .located(pins, refreshError):
                VStack(spacing: 0) {
                    if let failure = refreshError {
                        VStack(alignment: .leading, spacing: 6) {
                            Label(
                                "Could not refresh notes",
                                systemImage: "exclamationmark.triangle.fill"
                            )
                            .font(.headline)
                            .foregroundStyle(.red)
                            .accessibilityAddTraits(.isHeader)
                            Text(failure.message)
                                .font(.subheadline)
                                .foregroundStyle(.secondary)
                            SupportDetailsView(report: self.model.refreshReport)
                            Button("Retry", action: self.refresh)
                                .buttonStyle(.bordered)
                                .frame(minHeight: 44)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding()
                        .background(.bar)
                    }
                    if self.isShowingList {
                        self.locatedList(pins)
                        Text("Loading a map can reveal the viewed area to Apple Maps.")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                            .multilineTextAlignment(.center)
                            .padding(.horizontal, 16)
                            .padding(.top, 8)
                    } else {
                        self.map(pins)
                        #if os(iOS)
                            // The map runs under the tab bar and the home indicator.
                            .ignoresSafeArea(edges: .bottom)
                        #endif
                    }
                }
        }
    }

    /// Switches between the map and a list of the located notes.
    private var listToggle: some View {
        Button {
            withAnimation(self.reduceMotion ? nil : .snappy) {
                self.showingList = !self.isShowingList
            }
        } label: {
            if self.isShowingList {
                Label("Show Map", systemImage: "map")
            } else {
                Label("Show Located Notes", systemImage: "list.bullet")
            }
        }
        .accessibilityHint(
            self.isShowingList
                ? Text("Loading a map can reveal the viewed area to Apple Maps.")
                : Text(verbatim: "")
        )
    }

    private var canRefresh: Bool {
        self.model.isConfigured && !self.model.isRefreshing
    }

    private func map(_ pins: [EntryMapPin]) -> some View {
        Map(position: self.$position, interactionModes: [.pan, .zoom]) {
            ForEach(pins) { pin in
                Annotation("", coordinate: pin.coordinate, anchor: .bottom) {
                    Button {
                        self.open(pin.id)
                    } label: {
                        Image(systemName: "mappin.circle.fill")
                            .font(.title)
                            .foregroundStyle(FieldlogColors.onAccent, Color.accentColor)
                            .frame(minWidth: 44, minHeight: 44, alignment: .bottom)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .help(pin.title)
                    .accessibilityLabel(Text(pin.title))
                    .accessibilityHint("Opens note details")
                }
            }
        }
        .mapControls {
            MapCompass()
            MapScaleView()
            #if os(macOS)
                // Pointer users have no pinch gesture to zoom with.
                MapZoomStepper()
            #endif
        }
        .mapStyle(.standard(elevation: .flat, pointsOfInterest: .excludingAll, showsTraffic: false))
    }

    private func locatedList(_ pins: [EntryMapPin]) -> some View {
        // A separate row per ID is reachable even when pins overlap or basemap tiles fail to load.
        List(pins, selection: self.$inspectedEntryID) { pin in
            if self.usesSplitLayout {
                self.locatedRow(pin).tag(pin.id).selectableRowTraits()
            } else {
                NavigationLink(value: pin.id) {
                    self.locatedRow(pin)
                }
            }
        }
        .refreshable { await self.model.refresh() }
    }

    private func locatedRow(_ pin: EntryMapPin) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(pin.title).font(.headline).rowForeground()
            Text(pin.createdAt, format: .dateTime.year().month().day().hour().minute())
                .font(.subheadline)
                .rowForeground(secondary: true)
            EntryCoordinatesView(location: pin.location)
        }
        .accessibilityElement(children: .combine)
    }

    private var isInspecting: Binding<Bool> {
        Binding(
            get: { self.usesSplitLayout && self.inspectedEntryID != nil },
            set: {
                if !$0 {
                    self.inspectedEntryID = nil
                }
            }
        )
    }

    private func open(_ entryID: String) {
        if self.usesSplitLayout {
            self.inspectedEntryID = entryID
        } else {
            self.path.append(entryID)
        }
    }

    private func refresh() {
        Task { await self.model.refresh() }
    }
}

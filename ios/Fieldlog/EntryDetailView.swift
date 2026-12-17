import MapKit
import SwiftUI

struct EntryDetailView: View {
    @Environment(FieldlogModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @AppStorage("loadMapsByDefault") private var loadMapsByDefault = true
    @State private var editor: EntryEditorModel?
    @State private var mapLocation: EntryLocation?
    @State private var confirmingDelete = false
    @State private var copiedCoordinates = false
    let entryID: String

    var body: some View {
        Group {
            if let entry = model.entries.first(where: { $0.id == entryID }) {
                let canMutate = self.model.isConfigured
                    && !self.model.hasPendingEdit(id: self.entryID)
                    && self.model.deletingID != self.entryID
                    && (!self.model.usesOfflineStore ? !self.model.isMutating : true)
                self.details(for: entry)
                    .toolbar {
                        if #available(iOS 26, macOS 26, *) {
                            // Keeps the actions at the trailing edge of the Mac toolbar, after the window's free space.
                            ToolbarSpacer(.flexible)
                        }
                        ToolbarItemGroup(placement: .trailingActions) {
                            self.shareLink(for: entry)
                            Button("Edit", systemImage: "pencil") {
                                self.editor = EntryEditorModel(
                                    entry: entry,
                                    locationProvider: CoreLocationProvider(),
                                    fieldlog: self.model
                                )
                            }
                            #if os(iOS)
                            // Command-E is Use Selection for Find on the Mac.
                            .keyboardShortcut("e")
                            #endif
                            .disabled(!canMutate)
                            Button("Delete", systemImage: "trash", role: .destructive) {
                                self.confirmingDelete = true
                            }
                            .keyboardShortcut(.delete)
                            .disabled(!self.model.canDelete(id: self.entryID))
                        }
                    }
                    .alert("Delete Note?", isPresented: self.$confirmingDelete) {
                        Button("Delete", role: .destructive) {
                            Task {
                                await self.model.delete(id: entry.id)
                                if self.model.deleteError == nil {
                                    self.dismiss()
                                }
                            }
                        }
                        Button("Cancel", role: .cancel) {}
                    } message: {
                        Text(self.model.deleteConfirmation(title: entry.title))
                    }
            } else {
                ContentUnavailableView("Note Not Available", systemImage: "book.closed")
            }
        }
        .navigationTitle(self.title)
        #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
        #endif
            .sheet(item: self.$editor) { editor in
                EntryEditorView(editor: editor)
                    .environment(self.model)
                    .presentationSizing(.form)
            }
    }

    private var title: String {
        #if os(macOS)
            // The Mac window title names the open note.
            if let entry = self.model.entries.first(where: { $0.id == self.entryID }) {
                return entry.title
            }
        #endif
        return String(localized: "Note Details")
    }

    private func details(for entry: LogEntry) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 24) {
                if let failure = self.model.deleteError {
                    // The note list is not on screen on iPhone, so the failed delete is reported here too.
                    DetailCard(isTinted: true) {
                        Label(
                            "Could not delete note",
                            systemImage: "exclamationmark.triangle.fill"
                        )
                        .font(.headline)
                        Text(failure.message).foregroundStyle(.secondary)
                        SupportDetailsView(report: self.model.deleteReport)
                    }
                }
                if self.model.hasPendingEdit(id: self.entryID) {
                    DetailCard(isTinted: true) {
                        Label("Edit pending", systemImage: "clock").font(.headline)
                        Text("Showing the last confirmed version. Manage pending saves in Notes.")
                            .foregroundStyle(.secondary)
                    }
                }
                self.header(for: entry)
                if !entry.photos.isEmpty {
                    DetailCard {
                        EntryPhotoGallery(items: entry.photos.map { photo in
                            .saved(entryID: entry.id, photoID: photo.id)
                        })
                        .id(self.model.photoRevision(for: entry.id))
                    }
                }
                if let audio = entry.audio {
                    DetailSection("Audio") {
                        SavedEntryAudioView(entryID: entry.id, audio: audio)
                    }
                }
                if !entry.tags.isEmpty {
                    DetailSection("Tags") {
                        EntryTagList(tags: entry.tags)
                    }
                }
                if let note = entry.note {
                    DetailSection("Note") {
                        Text(note)
                            .lineSpacing(4)
                            .textSelection(.enabled)
                    }
                }
                if let location = entry.location {
                    DetailSection("Saved location") {
                        self.locationDetails(location, title: entry.title)
                    }
                }
            }
            // A readable line length on wide iPad and Mac windows.
            .frame(maxWidth: 680, alignment: .leading)
            .padding(.horizontal, 24)
            .padding(.vertical, 28)
            .frame(maxWidth: .infinity)
        }
    }

    private func header(for entry: LogEntry) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(entry.title)
                .font(.largeTitle.bold())
                .accessibilityAddTraits(.isHeader)
            HStack(spacing: 8) {
                Label {
                    Text(
                        displayTime(entry: entry),
                        format: .dateTime.year().month(.wide).day().hour().minute()
                    )
                } icon: {
                    Image(systemName: "calendar")
                }
                .foregroundStyle(.secondary)
                if !entry.photos.isEmpty {
                    EntryChip("Photo", systemImage: "photo")
                }
                if entry.audio != nil {
                    EntryChip("Audio", systemImage: "waveform")
                }
                if entry.location != nil {
                    EntryChip("Location", systemImage: "mappin.and.ellipse")
                }
            }
            .font(.subheadline)
        }
    }

    @ViewBuilder
    private func locationDetails(_ location: EntryLocation, title: String) -> some View {
        if self.loadMapsByDefault || self.mapLocation == location {
            SavedLocationMap(location: location).id(location)
        } else {
            VStack(alignment: .leading, spacing: 8) {
                Text("Loading a map can reveal the viewed area to Apple Maps.")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                Button("Show Map", systemImage: "map") { self.mapLocation = location }
                    .buttonStyle(.bordered)
            }
        }
        HStack(alignment: .top, spacing: 32) {
            EntryCoordinatesView(location: location)
        }
        HStack(spacing: 12) {
            Button(
                self.copiedCoordinates ? "Copied" : "Copy Coordinates",
                systemImage: self.copiedCoordinates ? "checkmark" : "doc.on.doc"
            ) {
                PlatformServices.copyToPasteboard(formatCoordinates(location: location))
                self.copiedCoordinates = true
            }
            .task(id: self.copiedCoordinates) {
                guard self.copiedCoordinates else { return }
                try? await Task.sleep(for: .seconds(2))
                self.copiedCoordinates = false
            }
            Button("Open in Maps", systemImage: "arrow.up.forward.app") {
                let coordinate = CLLocationCoordinate2D(
                    latitude: location.latitude,
                    longitude: location.longitude
                )
                let item = MKMapItem(placemark: MKPlacemark(coordinate: coordinate))
                item.name = title
                item.openInMaps()
            }
        }
        .buttonStyle(.bordered)
    }

    /// Shares the note's text, with all of its saved photos when it has some.
    @ViewBuilder
    private func shareLink(for entry: LogEntry) -> some View {
        let text = self.shareText(for: entry)
        if !entry.photos.isEmpty {
            ShareLink(
                items: entry.photos.map { photo in
                    SharedEntryPhoto(
                        entryID: entry.id,
                        photoID: photo.id,
                        title: entry.title,
                        fieldlog: self.model
                    )
                },
                subject: Text(entry.title),
                message: Text(text),
                preview: { _ in SharePreview(entry.title, image: Image(systemName: "photo")) }
            ) {
                Label("Share", systemImage: "square.and.arrow.up")
            }
        } else {
            ShareLink(item: text) {
                Label("Share", systemImage: "square.and.arrow.up")
            }
        }
    }

    private func shareText(for entry: LogEntry) -> String {
        Fieldlog.shareText(
            entry: entry,
            observedDate: displayTime(entry: entry)
                .formatted(.dateTime.year().month(.wide).day().hour().minute())
        )
    }
}

/// A note's saved photo for the share sheet, downloaded only once the user picks where to share it.
struct SharedEntryPhoto: Transferable {
    let entryID: String
    let photoID: String
    let title: String
    let fieldlog: FieldlogModel

    static var transferRepresentation: some TransferRepresentation {
        DataRepresentation(exportedContentType: .jpeg) { photo in
            try await photo.fieldlog.loadPhoto(entryID: photo.entryID, photoID: photo.photoID)
        }
        .suggestedFileName { Fieldlog.sharedPhotoName(title: $0.title) }
    }
}

private struct SavedLocationMap: View {
    let location: EntryLocation

    var body: some View {
        let coordinate = CLLocationCoordinate2D(
            latitude: location.latitude,
            longitude: self.location.longitude
        )
        let region = MKCoordinateRegion(
            center: coordinate,
            latitudinalMeters: 1000,
            longitudinalMeters: 1000
        )
        Map(initialPosition: .region(region), interactionModes: []) {
            Marker("Saved location", coordinate: coordinate)
        }
        .mapStyle(.standard(elevation: .flat, pointsOfInterest: .excludingAll, showsTraffic: false))
        .frame(height: 200)
        .clipShape(.rect(cornerRadius: 10))
        .accessibilityHidden(true)
    }
}

struct EntryCoordinatesView: View {
    let location: EntryLocation

    var body: some View {
        self.coordinate("Latitude", value: self.location.latitude)
        self.coordinate("Longitude", value: self.location.longitude)
    }

    private func coordinate(_ label: LocalizedStringResource, value: Double) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label).font(.subheadline).rowForeground(secondary: true)
            Text(value, format: .number.precision(.fractionLength(0 ... 5)))
                .monospacedDigit()
                .rowForeground()
        }
        .accessibilityElement(children: .combine)
    }
}

/// A titled group of note details in a card.
private struct DetailSection<Content: View>: View {
    let title: LocalizedStringKey
    @ViewBuilder let content: Content

    init(_ title: LocalizedStringKey, @ViewBuilder content: () -> Content) {
        self.title = title
        self.content = content()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(self.title)
                .font(.headline)
                .foregroundStyle(.secondary)
                .accessibilityAddTraits(.isHeader)
            DetailCard { self.content }
        }
    }
}

/// A rounded card on a neutral system fill that suits the window's own background.
/// A tinted card uses the accent color for callouts such as a pending edit,
/// so the brand green marks what needs attention rather than whole surfaces.
struct DetailCard<Content: View>: View {
    var isTinted = false
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            self.content
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            self.isTinted ? AnyShapeStyle(.tint.opacity(0.12)) : AnyShapeStyle(.fill.quinary),
            in: .rect(cornerRadius: 14, style: .continuous)
        )
        .overlay {
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .strokeBorder(self
                    .isTinted ? AnyShapeStyle(.tint.opacity(0.3)) : AnyShapeStyle(.separator))
        }
    }
}

/// A small label in the accent color for a note's photo or location.
/// On a Mac accent selection fill it switches to the on-accent color.
struct EntryChip: View {
    @Environment(\.isOnAccentSelection) private var isOnAccentSelection
    let title: LocalizedStringKey
    let systemImage: String

    init(_ title: LocalizedStringKey, systemImage: String) {
        self.title = title
        self.systemImage = systemImage
    }

    var body: some View {
        Label(self.title, systemImage: self.systemImage)
            .font(.caption.weight(.medium))
            .foregroundStyle(
                self
                    .isOnAccentSelection ? AnyShapeStyle(FieldlogColors.onAccent) :
                    AnyShapeStyle(.tint)
            )
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(
                self.isOnAccentSelection
                    ? AnyShapeStyle(FieldlogColors.onAccent.opacity(0.15))
                    : AnyShapeStyle(.tint.opacity(0.12)),
                in: .capsule
            )
    }
}

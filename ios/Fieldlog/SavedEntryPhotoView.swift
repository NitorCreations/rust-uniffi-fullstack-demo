import ImageIO
import Observation
import SwiftUI

/// Loads one saved photo of a note, using the decoded photo cache when it has the photo.
@MainActor
@Observable
final class SavedEntryPhotoModel {
    enum State {
        case idle
        case loading
        case ready(PlatformImage)
        case failed
    }

    private(set) var state: State = .idle

    func load(using fieldlog: FieldlogModel, entryID: String, photoID: String) async {
        switch self.state {
            case .idle, .failed: break
            case .loading, .ready: return
        }
        if let cached = fieldlog.cachedPhoto(entryID: entryID, photoID: photoID) {
            self.state = .ready(cached)
            return
        }
        guard !Task.isCancelled else { return }
        self.state = .loading
        do {
            let jpeg = try await fieldlog.loadPhoto(entryID: entryID, photoID: photoID)
            if let image = await EntryPhotoThumbnail.decode(jpeg) {
                fieldlog.cachePhoto(image, entryID: entryID, photoID: photoID)
                self.state = .ready(image)
            } else {
                self.state = .failed
            }
        } catch {
            self.state = Task.isCancelled || error is CancellationError ? .idle : .failed
        }
    }

    func showCachedIfAvailable(using fieldlog: FieldlogModel, entryID: String, photoID: String) {
        if case .idle = self.state, let cached = fieldlog.cachedPhoto(
            entryID: entryID,
            photoID: photoID
        ) {
            self.state = .ready(cached)
        }
    }
}

/// Decodes a bounded display thumbnail off the main actor so SwiftUI body updates never re-parse JPEGs.
enum EntryPhotoThumbnail {
    private static let maxPreviewPixels = 1200

    static func decode(_ jpeg: Data, maxPixelSize: Int = maxPreviewPixels) async -> PlatformImage? {
        // The detached task returns a `CGImage` because `NSImage` is not `Sendable`.
        let thumbnail = await Task.detached(priority: .userInitiated) { () -> CGImage? in
            guard !Task.isCancelled,
                  let source = CGImageSourceCreateWithData(jpeg as CFData, nil) else { return nil }
            let options: [CFString: Any] = [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: maxPixelSize,
                kCGImageSourceShouldCacheImmediately: true,
            ]
            return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
        }.value
        guard !Task.isCancelled else { return nil }
        if let thumbnail {
            return PlatformImage(cgImage: thumbnail)
        }
        return PlatformImage(data: jpeg)
    }
}

/// One photo in a note's photo row, either saved with the note or added in the editor.
enum EntryPhotoItem: Identifiable {
    case saved(entryID: String, photoID: String)
    case added(EntryEditorModel.AddedPhoto)

    var id: String {
        switch self {
            case let .saved(_, photoID): "saved-\(photoID)"
            case let .added(photo): "added-\(photo.id.uuidString)"
        }
    }
}

/// A note's photos in display order.
/// Saved photos download only after the user asks, unless the decoded photo cache already has them.
/// One photo without a remove control fills the width, and several scroll horizontally.
struct EntryPhotoGallery: View {
    @Environment(FieldlogModel.self) private var fieldlog
    @Environment(\.scenePhase) private var scenePhase
    @State private var loadRequest: UUID?
    let items: [EntryPhotoItem]
    var height: CGFloat = 220
    var onRemove: ((EntryPhotoItem) -> Void)?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if self.items.count == 1, self.onRemove == nil, let item = self.items.first {
                self.tile(item, fillsWidth: true)
            } else {
                ScrollView(.horizontal) {
                    HStack(spacing: 12) {
                        ForEach(self.items) { item in
                            self.tile(item, fillsWidth: false)
                        }
                    }
                }
                .scrollIndicators(.hidden)
            }
            if self.loadRequest == nil, self.hasUncachedSavedPhoto {
                Button("Show Saved Photos", systemImage: "photo") { self.loadRequest = UUID() }
                    // A borderless button keeps a form row from forwarding taps on the photos to it.
                    .buttonStyle(.borderless)
            }
        }
        .onChange(of: self.scenePhase) { _, phase in
            if phase == .background {
                self.loadRequest = nil
            }
        }
    }

    private var hasUncachedSavedPhoto: Bool {
        self.items.contains { item in
            if case let .saved(entryID, photoID) = item {
                return self.fieldlog.cachedPhoto(entryID: entryID, photoID: photoID) == nil
            }
            return false
        }
    }

    private func tile(_ item: EntryPhotoItem, fillsWidth: Bool) -> some View {
        EntryPhotoTile(
            item: item,
            loadRequest: self.loadRequest,
            height: self.height,
            fillsWidth: fillsWidth,
            onRemove: self.onRemove.map { remove in { remove(item) } }
        )
    }
}

/// One photo of a gallery, with a remove control when the gallery offers one.
private struct EntryPhotoTile: View {
    let item: EntryPhotoItem
    let loadRequest: UUID?
    let height: CGFloat
    let fillsWidth: Bool
    let onRemove: (() -> Void)?

    var body: some View {
        ZStack(alignment: .topTrailing) {
            switch self.item {
                case let .saved(entryID, photoID):
                    SavedEntryPhotoView(
                        entryID: entryID,
                        photoID: photoID,
                        loadRequest: self.loadRequest,
                        height: self.height,
                        fillsWidth: self.fillsWidth
                    )
                case let .added(photo):
                    DataPhotoPreviewView(
                        jpeg: photo.jpeg,
                        token: photo.id,
                        height: self.height,
                        fillsWidth: self.fillsWidth
                    )
            }
            if let onRemove {
                Button(action: onRemove) {
                    Image(systemName: "xmark.circle.fill")
                        .symbolRenderingMode(.palette)
                        .foregroundStyle(.white, .black.opacity(0.6))
                        .font(.title2)
                }
                .buttonStyle(.plain)
                .padding(6)
                .accessibilityLabel("Remove Photo")
            }
        }
    }
}

/// A saved photo that loads when the gallery's load request or its own retry asks for it.
struct SavedEntryPhotoView: View {
    /// What starts a download, so a new request or retry restarts the load task.
    private struct LoadTrigger: Equatable {
        let request: UUID?
        let retry: UUID?
    }

    @Environment(FieldlogModel.self) private var fieldlog
    @Environment(\.scenePhase) private var scenePhase
    @State private var photo = SavedEntryPhotoModel()
    @State private var retry: UUID?
    let entryID: String
    let photoID: String
    let loadRequest: UUID?
    var height: CGFloat = 220
    var fillsWidth = true

    var body: some View {
        Group {
            switch self.photo.state {
                case .idle:
                    EntryPhotoPlaceholder(height: self.height, fillsWidth: self.fillsWidth) {
                        Image(systemName: "photo")
                            .foregroundStyle(.secondary)
                            .accessibilityLabel("Attached photo")
                    }
                case .loading:
                    EntryPhotoPlaceholder(height: self.height, fillsWidth: self.fillsWidth) {
                        ProgressView()
                            .accessibilityLabel("Loading photo…")
                    }
                case let .ready(image):
                    EntryPhotoPreview(
                        image: image,
                        height: self.height,
                        fillsWidth: self.fillsWidth
                    )
                case .failed:
                    EntryPhotoPlaceholder(height: self.height, fillsWidth: self.fillsWidth) {
                        VStack(spacing: 6) {
                            Image(systemName: "exclamationmark.circle")
                                .foregroundStyle(.secondary)
                                .accessibilityLabel("Could not load the saved photo.")
                            Button("Retry Photo") { self.retry = UUID() }
                                .font(.footnote)
                                .buttonStyle(.borderless)
                        }
                    }
            }
        }
        .onAppear {
            self.photo.showCachedIfAvailable(
                using: self.fieldlog,
                entryID: self.entryID,
                photoID: self.photoID
            )
        }
        .task(id: LoadTrigger(request: self.loadRequest, retry: self.retry)) {
            if self.loadRequest != nil || self.retry != nil {
                await self.photo.load(
                    using: self.fieldlog,
                    entryID: self.entryID,
                    photoID: self.photoID
                )
            }
        }
        .onChange(of: self.scenePhase) { _, phase in
            if phase == .background {
                self.retry = nil
            }
        }
    }
}

/// A rounded stand-in with the size of a photo tile while the photo is not shown.
private struct EntryPhotoPlaceholder<Content: View>: View {
    let height: CGFloat
    let fillsWidth: Bool
    @ViewBuilder let content: Content

    var body: some View {
        RoundedRectangle(cornerRadius: 12)
            .fill(.fill.tertiary)
            .frame(
                minWidth: self.fillsWidth ? nil : self.height * 0.75,
                maxWidth: self.fillsWidth ? .infinity : self.height * 0.75
            )
            .frame(height: self.fillsWidth ? min(self.height, 120) : self.height)
            .overlay { self.content }
    }
}

/// Renders an in-memory JPEG by decoding a bounded preview once off the main actor.
struct DataPhotoPreviewView: View {
    let jpeg: Data
    let token: AnyHashable
    var height: CGFloat = 220
    var fillsWidth = true
    @State private var image: PlatformImage?

    var body: some View {
        Group {
            if let image = self.image {
                EntryPhotoPreview(image: image, height: self.height, fillsWidth: self.fillsWidth)
            } else {
                EntryPhotoPlaceholder(height: self.height, fillsWidth: self.fillsWidth) {
                    ProgressView()
                }
            }
        }
        .task(id: self.token) {
            self.image = await EntryPhotoThumbnail.decode(self.jpeg)
        }
    }
}

/// A photo that opens a full-screen inspector when tapped.
/// A photo that fills the width is at most `height` tall, and one in a row is exactly `height` tall.
struct EntryPhotoPreview: View {
    let image: PlatformImage
    var height: CGFloat = 220
    var fillsWidth = true
    @State private var showingFullScreen = false

    var body: some View {
        Button {
            self.showingFullScreen = true
        } label: {
            self.sizedImage
                .clipShape(.rect(cornerRadius: 12))
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Attached photo")
        .accessibilityHint("Opens full-screen photo")
        #if os(iOS)
            .fullScreenCover(isPresented: self.$showingFullScreen) {
                FullScreenPhotoView(image: self.image)
            }
        #else
            .sheet(isPresented: self.$showingFullScreen) {
                FullScreenPhotoView(image: self.image)
                    .frame(minWidth: 640, idealWidth: 960, minHeight: 480, idealHeight: 720)
            }
        #endif
    }

    @ViewBuilder
    private var sizedImage: some View {
        let image = Image(platformImage: self.image).resizable().scaledToFit()
        if self.fillsWidth {
            image.frame(maxWidth: .infinity, maxHeight: self.height)
        } else {
            image.frame(height: self.height)
        }
    }
}

/// Full-screen pinch-to-zoom photo inspector.
private struct FullScreenPhotoView: View {
    @Environment(\.dismiss) private var dismiss
    @State private var scale: CGFloat = 1
    @State private var lastScale: CGFloat = 1
    let image: PlatformImage

    var body: some View {
        NavigationStack {
            GeometryReader { geometry in
                ScrollView([.horizontal, .vertical], showsIndicators: false) {
                    Image(platformImage: self.image)
                        .resizable()
                        .scaledToFit()
                        .frame(
                            width: geometry.size.width * self.scale,
                            height: geometry.size.height * self.scale
                        )
                        .gesture(
                            MagnifyGesture()
                                .onChanged { value in
                                    self.scale = min(
                                        max(self.lastScale * value.magnification, 1),
                                        4
                                    )
                                }
                                .onEnded { _ in
                                    self.lastScale = self.scale
                                }
                        )
                        .onTapGesture(count: 2) {
                            withAnimation(.snappy) {
                                self.scale = self.scale > 1.1 ? 1 : 2.5
                                self.lastScale = self.scale
                            }
                        }
                }
            }
            .background(.black)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { self.dismiss() }
                }
            }
            #if os(iOS)
            .toolbarBackground(.black.opacity(0.6), for: .navigationBar)
            .toolbarColorScheme(.dark, for: .navigationBar)
            #endif
        }
    }
}

extension EntryPhotoEdit {
    /// The new JPEGs the edit appends after the kept saved photos, in display order.
    var addedPhotos: [Data] {
        if case let .change(_, add) = self {
            return add
        }
        return []
    }
}

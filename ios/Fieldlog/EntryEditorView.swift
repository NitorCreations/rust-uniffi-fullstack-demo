import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// Copies a picked photo to a temporary file so Image I/O can downsample it without loading the full image into RAM.
private struct PickedImageFile: Transferable {
    let url: URL

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .image) { received in
            let ext = received.file.pathExtension
            let name = ext.isEmpty ? "picked-\(UUID().uuidString)" : "picked-\(UUID().uuidString).\(ext)"
            let destination = FileManager.default.temporaryDirectory.appending(path: name)
            try FileManager.default.copyItem(at: received.file, to: destination)
            return Self(url: destination)
        }
    }
}

struct EntryEditorView: View {
    private enum Field: Hashable {
        case title
        case note
        case tag
    }

    @Environment(FieldlogModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @FocusState private var focusedField: Field?
    @State private var confirmingDiscard = false
    @State private var pickedPhotos: [PhotosPickerItem] = []
    @State private var saveTask: Task<Void, Never>?
    @State private var saveSucceeded = false
    @Bindable var editor: EntryEditorModel

    private static let textLimits = entryTextLimits()

    var body: some View {
        let issues = validateDraft(draft: editor.draft)
        let titleCount = Int(entryTextLength(text: self.editor.title))
        let noteCount = Int(entryTextLength(text: self.editor.note))
        let maxTitle = Int(Self.textLimits.maxTitleChars)
        let maxNote = Int(Self.textLimits.maxNoteChars)
        NavigationStack {
            Form {
                Section {
                    TextField("Title", text: self.$editor.title)
                        .accessibilityIdentifier("entryTitleField")
                        .disabled(self.editor.couldNotLoadDraft)
                        .focused(self.$focusedField, equals: .title)
                        .submitLabel(.next)
                        .onSubmit { self.focusedField = .note }
                    if issues.contains(.titleTooLong) {
                        self.issue("The title is too long.")
                    } else if issues.contains(.invalidCharacters),
                              self.editor.title.contains("\0")
                    {
                        self.issue("Text contains unsupported control characters.")
                    } else if !self.editor.title.isEmpty, issues.contains(.emptyTitle) {
                        self.issue("Enter a title that is not blank.")
                    }
                } header: {
                    Text("Title")
                } footer: {
                    Text("\(titleCount) / \(maxTitle)")
                        .monospacedDigit()
                        .foregroundStyle(titleCount > maxTitle ? .red : .secondary)
                }
                Section {
                    TextField("Note (optional)", text: self.$editor.note, axis: .vertical)
                        .disabled(self.editor.couldNotLoadDraft)
                        .lineLimit(3 ... 8)
                        .focused(self.$focusedField, equals: .note)
                    if issues.contains(.noteTooLong) {
                        self.issue("The note is too long.")
                    } else if issues.contains(.invalidCharacters), self.editor.note.contains("\0") {
                        self.issue("Text contains unsupported control characters.")
                    }
                } header: {
                    Text("Note")
                } footer: {
                    Text("\(noteCount) / \(maxNote)")
                        .monospacedDigit()
                        .foregroundStyle(noteCount > maxNote ? .red : .secondary)
                }
                Section {
                    DatePicker(
                        "Observed",
                        selection: self.$editor.observedAt,
                        in: EntryEditorModel.earliestObservedAt ... max(
                            Date.now,
                            self.editor.observedAt
                        ),
                        displayedComponents: [.date, .hourAndMinute]
                    )
                    .accessibilityIdentifier("entryObservedAtPicker")
                    if issues.contains(.invalidObservedAt) {
                        self.issue("Choose a time between 1900 and now.")
                    }
                }
                .disabled(self.editor.couldNotLoadDraft)
                self.tagSection(issues: issues)
                    .disabled(self.editor.couldNotLoadDraft)
                self
                    .locationSection(invalidCoordinates: issues.contains(.invalidLatitude) || issues
                        .contains(.invalidLongitude))
                    .disabled(self.editor.couldNotLoadDraft)
                self.photoSection.disabled(self.editor.couldNotLoadDraft)
                self.audioSection.disabled(self.editor.couldNotLoadDraft)
                if let failure = editor.draftError {
                    Section("Draft storage unavailable") {
                        self.issue(failure.message)
                        if !self.editor.couldNotLoadDraft {
                            Button("Retry Saving Draft") { self.editor.persistLocalDraft() }
                        }
                    }
                }
                if let failure = editor.saveError {
                    Section {
                        self.issue(failure.message)
                        SupportDetailsView(report: self.editor.saveReport)
                    } header: {
                        Text("Could not save note")
                    }
                }
                Section {
                    self.saveButton(invalid: !issues.isEmpty, compact: false)
                        .accessibilityIdentifier("saveEntryButton")
                } footer: {
                    if self.model.usesOfflineStore {
                        Text(
                            self.editor.storesDraft && self.editor.hasChangesToDiscard
                                ? "Draft saved on this device"
                                : "This device keeps your save even without a connection."
                        )
                    }
                }
            }
            .formStyle(.grouped)
            .disabled(self.editor.isSaving)
            .scrollDismissesKeyboard(.interactively)
            .navigationTitle(Text(self.editorTitle))
            #if os(iOS)
                .navigationBarTitleDisplayMode(.inline)
            #endif
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        self.saveButton(invalid: !issues.isEmpty, compact: true)
                            .accessibilityIdentifier("toolbarSaveButton")
                    }
                    ToolbarItem(placement: .cancellationAction) {
                        Button(self.editor.storesDraft ? "Close" : "Cancel") {
                            self.editor.cancelPhotoWork()
                            self.editor.cancelRecording()
                            if self.editor.hasChangesToDiscard {
                                self.confirmingDiscard = true
                            } else {
                                self.dismiss()
                            }
                        }
                        .disabled(self.editor.isSaving)
                    }
                    ToolbarItemGroup(placement: .keyboard) {
                        Spacer()
                        Button("Done") { self.focusedField = nil }
                    }
                }
                .sensoryFeedback(.success, trigger: self.saveSucceeded)
                .alert(Text(self.discardTitle), isPresented: self.$confirmingDiscard) {
                    Button("Discard", role: .destructive) {
                        if self.editor.discardDraft() {
                            self.dismiss()
                        }
                    }
                    if self.editor.storesDraft {
                        Button("Keep Draft & Close") {
                            if self.editor.persistLocalDraft() {
                                self.dismiss()
                            }
                        }
                    }
                    Button("Keep Editing", role: .cancel) {}
                } message: {
                    if self.editor.storesDraft, self.editor.hasTransientAttachments {
                        Text(
                            "Only the text and choices to keep or remove saved attachments are kept in a draft. New photos, recordings, coordinates, and a changed observation time are lost when you close."
                        )
                    } else if self.editor.storesDraft {
                        Text(
                            "You can keep working on this draft later or discard your unsaved changes."
                        )
                    } else {
                        Text("Your unsaved changes will be lost.")
                    }
                }
        }
        #if os(iOS)
        .fullScreenCover(isPresented: self.isShowingCamera) {
            EntryCameraView(finish: self.editor.finishCamera)
                .ignoresSafeArea()
        }
        #endif
        // Dropping image files from Finder or Files attaches them like a library pick.
        .dropDestination(for: PickedImageFile.self) { files, _ in
            let accepted = files.prefix(self.editor.remainingPhotoSlots)
            guard !accepted.isEmpty, !self.editor.isWorkingOnPhoto else {
                files.forEach { EntryPhotoSource.libraryFile($0.url).discardFile() }
                return false
            }
            files.dropFirst(accepted.count)
                .forEach { EntryPhotoSource.libraryFile($0.url).discardFile() }
            self.editor.importPhotos(accepted.map { file in { .libraryFile(file.url) } })
            return true
        }
        .onChange(of: self.pickedPhotos) { _, items in
            guard !items.isEmpty else { return }
            self.pickedPhotos = []
            guard self.scenePhase != .background else { return }
            self.editor.importPhotos(items.map { item in
                {
                    if let file = try await item.loadTransferable(type: PickedImageFile.self) {
                        return .libraryFile(file.url)
                    }
                    guard let data = try await item.loadTransferable(type: Data.self)
                    else { throw PhotoFailure.unreadable }
                    return .library(data)
                }
            })
        }
        .interactiveDismissDisabled(self.editor.isSaving || self.editor.hasChangesToDiscard || self
            .editor.isWorkingOnPhoto || self.editor.isRecording)
        .onDisappear {
            self.saveTask?.cancel()
            self.editor.cancelCapture()
            self.editor.cancelRecording()
            // A full-screen camera can cover the editor without dismissing its draft.
            if !self.editor.isShowingCamera {
                self.editor.cancelPhotoWork()
            }
        }
        .onAppear {
            if self.scenePhase == .active {
                self.editor.captureLocationIfAuthorized()
            }
        }
        .onChange(of: self.scenePhase) { _, phase in
            if phase == .active {
                if self.editor.didSave {
                    self.dismiss()
                    return
                }
                self.editor.captureLocationIfAuthorized()
            } else if phase == .background {
                self.saveTask?.cancel()
                self.editor.persistLocalDraft()
                self.editor.cancelCapture()
                self.editor.cancelPhotoWork()
                // Leaving the app ends a recording but keeps what was recorded.
                self.editor.stopRecording()
            }
        }
    }

    private var isShowingCamera: Binding<Bool> {
        Binding(get: { self.editor.isShowingCamera }, set: { presented in
            if !presented && self.editor.isShowingCamera {
                self.editor.cancelPhotoWork()
            }
        })
    }

    /// Both the form and navigation toolbar submit through the same validation and save task.
    private func saveButton(invalid: Bool, compact: Bool) -> some View {
        Button {
            guard self.saveTask == nil else { return }
            self.saveTask = Task {
                defer { saveTask = nil }
                if await self.editor.save(using: self.model), !Task.isCancelled {
                    self.saveSucceeded.toggle()
                    self.dismiss()
                }
            }
        } label: {
            if self.editor.isSaving {
                if compact {
                    ProgressView()
                } else {
                    ProgressView("Saving note…")
                }
            } else {
                Text(compact ? "Save" : self.saveTitle)
            }
        }
        .disabled(invalid || self.editor.couldNotLoadDraft || self.editor.isSaving || self.editor
            .isWorkingOnPhoto || self.editor.isRecording || self.editor
            .isWaitingForLocation || (!self.model.usesOfflineStore && self.model.isMutating))
    }

    private var editorTitle: LocalizedStringResource {
        self.editor.isEditing ? "Edit Note" : "New Note"
    }

    private var discardTitle: LocalizedStringResource {
        if self.editor.storesDraft {
            return "Close Editor?"
        }
        return self.editor.isEditing ? "Discard Changes?" : "Discard Note?"
    }

    private var saveTitle: LocalizedStringResource {
        if self.editor.isWaitingForLocation {
            return "Getting location…"
        }
        if self.editor.locationAttachment != nil {
            return "Save with Location"
        }
        if self.editor.wantsLocation || self.editor
            .hasRemovedLocation
        {
            return "Save Without Location"
        }
        return "Save"
    }

    private func tagSection(issues: [DraftIssue]) -> some View {
        let suggestions = self.editor.tagSuggestions(from: allTags(entries: self.model.entries))
        return Section {
            if !self.editor.tags.isEmpty {
                EntryTagList(tags: self.editor.tags, remove: self.editor.removeTag)
                    .accessibilityIdentifier("entryTagList")
            }
            if self.editor.canAddTag {
                TextField("Add tag", text: self.$editor.tagInput)
                    .accessibilityIdentifier("entryTagField")
                    .autocorrectionDisabled()
                #if os(iOS)
                    .textInputAutocapitalization(.never)
                #endif
                    .focused(self.$focusedField, equals: .tag)
                    .submitLabel(.done)
                    .onSubmit {
                        self.editor.addTagInput()
                        // Return adds the tag and keeps the field ready for the next one.
                        self.focusedField = .tag
                    }
            } else {
                Text("This note has the most tags it can hold.")
                    .foregroundStyle(.secondary)
            }
            if !suggestions.isEmpty {
                ScrollView(.horizontal) {
                    HStack(spacing: 6) {
                        ForEach(suggestions, id: \.self) { tag in
                            Button {
                                self.editor.addTag(tag)
                            } label: {
                                Label {
                                    Text(verbatim: tag)
                                } icon: {
                                    Image(systemName: "plus")
                                }
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .accessibilityLabel(Text("Add tag \(tag)"))
                        }
                    }
                }
                .scrollIndicators(.hidden)
            }
            if self.editor.tagIssue == .tooManyTags || issues.contains(.tooManyTags) {
                self.issue("A note can have up to \(EntryEditorModel.maxTags) tags.")
            } else if self.editor.tagIssue == .invalidTag || issues.contains(.invalidTag) {
                self.issue(
                    "A tag can have up to \(EntryEditorModel.maxTagChars) characters and no commas or control characters."
                )
            }
        } header: {
            Text("Tags")
        } footer: {
            Text(
                "Press Return or type a comma to add a tag. \(self.editor.tags.count) / \(EntryEditorModel.maxTags)"
            )
        }
    }

    private func locationSection(invalidCoordinates: Bool) -> some View {
        Section {
            Toggle(
                "Attach location",
                isOn: Binding(get: { self.editor.wantsLocation }, set: self.editor.setWantsLocation)
            )
            if self.editor.wantsLocation {
                if let attachment = editor.locationAttachment {
                    switch attachment {
                        case .saved:
                            Label("Saved location", systemImage: "location")
                        case let .captured(fix):
                            if fix.isApproximate {
                                Label("Approximate location attached", systemImage: "location")
                            } else {
                                Label("Location attached", systemImage: "location")
                            }
                    }
                    EntryCoordinatesView(location: attachment.coordinates)
                    if invalidCoordinates {
                        self.issue("These coordinates are invalid.")
                    }
                    Button("Remove Location") { self.editor.setWantsLocation(false) }
                }
                switch self.editor.locationState {
                    case .idle:
                        if self.editor.isEditing || self.editor.locationAttachment == nil {
                            Button("Get Location") { self.editor.getLocation() }
                        }
                    case .getting:
                        ProgressView("Getting location…")
                        Button("Stop Getting Location") { self.editor.stopGettingLocation() }
                    case let .failed(failure):
                        self.issue(failure.message)
                        if case .denied = failure, let url = PlatformServices.privacySettingsURL {
                            Link(PlatformServices.privacySettingsTitle, destination: url)
                        }
                        Button("Try Location Again") { self.editor.getLocation() }
                }
            }
        } header: {
            Text("Location")
        } footer: {
            Text(
                "Location is optional. Attached coordinates upload with the note if it syncs."
            )
        }
    }

    private var photoSection: some View {
        Section {
            if !self.photoItems.isEmpty {
                EntryPhotoGallery(items: self.photoItems, height: 120) { item in
                    switch item {
                        case let .saved(_, photoID): self.editor.removeSavedPhoto(id: photoID)
                        case let .added(photo): self.editor.removeAddedPhoto(id: photo.id)
                    }
                }
            }
            if self.editor.removesSavedPhotos {
                Text("Removed saved photos are deleted when you save.")
                    .foregroundStyle(.secondary)
                Button("Restore Saved Photos") { self.editor.restoreSavedPhotos() }
                    .disabled(!self.editor.canRestoreSavedPhotos)
            }

            if self.editor.remainingPhotoSlots > 0 {
                Group {
                    #if os(iOS)
                        Button("Take Photo", systemImage: "camera") { self.editor.openCamera() }
                    #endif
                    PhotosPicker(
                        selection: self.$pickedPhotos,
                        maxSelectionCount: self.editor.remainingPhotoSlots,
                        selectionBehavior: .ordered,
                        matching: .images,
                        preferredItemEncoding: .current
                    ) {
                        Label("Choose from Library", systemImage: "photo.on.rectangle")
                    }
                }
                .disabled(self.editor.isWorkingOnPhoto)
            } else {
                Text("This note has the most photos it can hold.")
                    .foregroundStyle(.secondary)
            }

            switch self.editor.photoState {
                case .openingCamera:
                    ProgressView("Opening camera…")
                    Button("Cancel Photo Selection") { self.editor.cancelPhotoWork() }
                case .preparing:
                    ProgressView("Preparing photo…")
                    Button("Cancel Photo Selection") { self.editor.cancelPhotoWork() }
                case let .failed(failure):
                    self.issue(failure.message)
                    if failure == .cameraDenied, let url = PlatformServices.privacySettingsURL {
                        Link(PlatformServices.privacySettingsTitle, destination: url)
                    }
                case .idle, .camera:
                    EmptyView()
            }
        } header: {
            Text("Photos")
        } footer: {
            Text(
                "You can attach up to \(EntryEditorModel.maxPhotos) photos. They upload with the note if it syncs."
            )
        }
    }

    private var audioSection: some View {
        Section {
            if let audio = self.editor.audio, !self.editor.isRecording {
                switch audio {
                    case let .saved(saved):
                        if let entryID = self.editor.entryID {
                            SavedEntryAudioView(entryID: entryID, audio: saved)
                        }
                    case let .recorded(id, clip, durationMs):
                        EntryAudioPlayerView(clip: clip, durationMs: durationMs).id(id)
                }
                Button("Remove Audio Clip", systemImage: "trash", role: .destructive) {
                    self.editor.removeAudio()
                }
                .accessibilityIdentifier("removeAudioButton")
            }
            if self.editor.replacesSavedAudio, !self.editor.isRecording {
                Text("The new recording replaces the saved audio clip when you save.")
                    .foregroundStyle(.secondary)
                Button("Restore Saved Audio Clip") { self.editor.restoreSavedAudio() }
            } else if self.editor.removesSavedAudio {
                Text("The saved audio clip is deleted when you save.")
                    .foregroundStyle(.secondary)
                Button("Restore Saved Audio Clip") { self.editor.restoreSavedAudio() }
            }
            switch self.editor.recordingState {
                case .authorizing:
                    ProgressView("Opening microphone…")
                    Button("Cancel Recording") { self.editor.cancelRecording() }
                case let .recording(startedAt):
                    TimelineView(.periodic(from: startedAt, by: 1)) { context in
                        let elapsed =
                            UInt32(max(0, context.date.timeIntervalSince(startedAt)) * 1000)
                        Label {
                            Text(
                                "Recording \(entryAudioDuration(milliseconds: elapsed)) / \(entryAudioDuration(milliseconds: EntryEditorModel.audioLimits.maxSeconds * 1000))"
                            )
                            .monospacedDigit()
                        } icon: {
                            Image(systemName: "record.circle").foregroundStyle(.red)
                        }
                    }
                    Button("Stop Recording", systemImage: "stop.fill") {
                        self.editor.stopRecording()
                    }
                    .accessibilityIdentifier("stopRecordingButton")
                    Button("Cancel Recording") { self.editor.cancelRecording() }
                case let .failed(failure):
                    self.issue(failure.message)
                    if failure == .microphoneDenied, let url = PlatformServices.privacySettingsURL {
                        Link(PlatformServices.privacySettingsTitle, destination: url)
                    }
                    self.recordButton
                case .idle:
                    self.recordButton
            }
        } header: {
            Text("Audio")
        } footer: {
            Text(
                "You can record one clip of up to \(Int(EntryEditorModel.audioLimits.maxSeconds)) seconds. It uploads with the note if it syncs."
            )
        }
    }

    private var recordButton: some View {
        Button(
            self.editor.audio == nil ? "Record Audio" : "Record Again",
            systemImage: "mic"
        ) {
            self.editor.startRecording()
        }
        .accessibilityIdentifier("recordAudioButton")
    }

    /// The kept saved photos followed by the photos added in this editor.
    private var photoItems: [EntryPhotoItem] {
        let saved = self.editor.entryID.map { entryID in
            self.editor.keptPhotoIDs.map { EntryPhotoItem.saved(entryID: entryID, photoID: $0) }
        } ?? []
        return saved + self.editor.addedPhotos.map(EntryPhotoItem.added)
    }

    private func issue(_ message: LocalizedStringResource) -> some View {
        Label {
            Text(message)
        } icon: {
            Image(systemName: "exclamationmark.circle")
        }
        .font(.footnote)
        .foregroundStyle(.red)
    }
}

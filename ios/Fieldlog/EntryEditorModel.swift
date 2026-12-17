import CryptoKit
import Foundation
import Observation
#if os(iOS)
    import UIKit
#endif

@MainActor
@Observable
final class EntryEditorModel: Identifiable {
    enum LocationState {
        case idle
        case getting
        case failed(LocationFailure)
    }

    enum LocationAttachment {
        case saved(EntryLocation)
        case captured(CapturedLocation)

        var coordinates: EntryLocation {
            switch self {
                case let .saved(location): location
                case let .captured(fix): fix.coordinates
            }
        }
    }

    enum PhotoState {
        case idle
        case openingCamera
        case camera
        case preparing
        case failed(PhotoFailure)
    }

    /// A photo picked or taken in this editor, which is not saved yet.
    struct AddedPhoto: Identifiable, Equatable {
        /// Identifies the photo in the editor while it is listed.
        let id: UUID
        /// The prepared JPEG to upload.
        let jpeg: Data
    }

    /// The clip the note keeps when it saves.
    enum AudioAttachment: Equatable {
        case saved(EntryAudio)
        /// A recording made in this editor, identified so a player never keeps an earlier take.
        case recorded(id: UUID, clip: Data, durationMs: UInt32)
    }

    enum RecordingState: Equatable {
        case idle
        case authorizing
        case recording(startedAt: Date)
        case failed(AudioFailure)
    }

    private enum PhotoWorkResult {
        case showCamera
        case prepared([Data], failure: PhotoFailure?)
    }

    /// The most photos one note holds, from the core.
    static let maxPhotos = Int(entryPhotoLimits().maxPhotos)
    /// How long and how large a recording may be, from the core.
    static let audioLimits = entryAudioLimits()
    /// The most tags one note holds, from the core.
    static let maxTags = Int(entryTextLimits().maxTags)
    /// The most characters one tag holds, from the core.
    static let maxTagChars = Int(entryTextLimits().maxTagChars)
    /// The most suggested tags the editor offers at once.
    static let maxTagSuggestions = 8

    let id = UUID()
    var title: String {
        didSet { self.scheduleDraftSave() }
    }

    var note: String {
        didSet { self.scheduleDraftSave() }
    }

    /// When the observation happened, as shown in the time picker.
    /// A new note starts at the time the editor opened, and an edit at the note's display time.
    var observedAt: Date
    /// The picker's starting time, which the editor sends only once the user changes it.
    private let initialObservedAt: Date

    /// The note's tags as the core stores them, in the author's order.
    private(set) var tags: [String] {
        didSet { self.scheduleDraftSave() }
    }

    /// The tag being typed. A comma adds the text before it as a tag.
    var tagInput = "" {
        didSet {
            guard !self.isReplacingTagInput else { return }
            self.tagIssue = nil
            if self.tagInput.contains(",") {
                self.addTagInput()
            }
        }
    }

    /// Why the last typed tag was not added, until the tag input changes.
    private(set) var tagIssue: DraftIssue?
    /// Keeps the tag input's observer from adding the rejected text it puts back.
    @ObservationIgnored private var isReplacingTagInput = false

    private(set) var wantsLocation: Bool
    private(set) var locationState: LocationState = .idle
    private(set) var locationAttachment: LocationAttachment?
    private(set) var photoState: PhotoState = .idle
    /// The saved photos the note keeps, in display order.
    private(set) var keptPhotoIDs: [String]
    /// The new photos to append after the kept saved photos, in display order.
    private(set) var addedPhotos: [AddedPhoto] = []
    /// The saved clip the note keeps, or a new recording that replaces it.
    private(set) var audio: AudioAttachment?
    private(set) var recordingState: RecordingState = .idle
    private(set) var isSaving = false
    private(set) var saveError: FieldlogFailure? { didSet { self.saveReport = nil } }
    private(set) var saveReport: ErrorReport?
    private(set) var draftError: FieldlogFailure?
    private(set) var couldNotLoadDraft = false
    private(set) var didSave = false

    private let originalEntry: LogEntry?
    private let locationProvider: any EntryLocationProviding
    private let camera: any EntryCameraAuthorizing
    private let photoPreparer: any EntryPhotoPreparing
    private let recorder: any EntryAudioRecording
    private let makeRequestID: () -> String
    private weak var fieldlog: FieldlogModel?
    /// Whether the editor was opened for an account's model, which then is the only model it saves to.
    private let isBoundToModel: Bool
    private var persistedDraft: LocalDraft?
    private var captureTask: Task<Void, Never>?
    private var didStopLocationCapture = false
    private var photoTask: Task<Void, Never>?
    private var recordingTask: Task<Void, Never>?
    private var draftSaveTask: Task<Void, Never>?
    private var createAttempt: (
        draft: EntryDraft,
        photoDigests: [SHA256.Digest],
        audioDigest: SHA256.Digest?,
        requestID: String
    )?

    var isEditing: Bool {
        self.originalEntry != nil
    }

    var entryID: String? {
        self.originalEntry?.id
    }

    /// The draft's originating revision, independent of later cache refreshes.
    private var baseRevision: UInt64?

    var storesDraft: Bool {
        self.fieldlog?.usesOfflineStore == true
    }

    var hasChangesToDiscard: Bool {
        self.hasDraft || self.persistedDraft != nil
    }

    var hasTransientAttachments: Bool {
        if case .captured = self.locationAttachment {
            return true
        }
        if case .recorded = self.audio {
            return true
        }
        return !self.addedPhotos.isEmpty || self.hasChangedObservedAt
    }

    var isWaitingForLocation: Bool {
        if case .getting = self.locationState {
            return self.locationAttachment == nil
        }
        return false
    }

    var hasRemovedLocation: Bool {
        self
            .locationAttachment == nil &&
            (self.originalEntry?.location != nil || self.persistedDraft?.removeLocation == true)
    }

    /// The note's saved photos in display order, before any edit.
    var savedPhotoIDs: [String] {
        self.originalEntry?.photos.map(\.id) ?? []
    }

    /// Whether some saved photos are removed and putting them back still fits the photo limit.
    var canRestoreSavedPhotos: Bool {
        self.keptPhotoIDs != self.savedPhotoIDs
            && self.savedPhotoIDs.count + self.addedPhotos.count <= Self.maxPhotos
    }

    /// Whether the editor removes saved photos when it saves.
    var removesSavedPhotos: Bool {
        self.keptPhotoIDs.count < self.savedPhotoIDs.count
    }

    /// How many more photos the note can hold, which bounds a library selection.
    var remainingPhotoSlots: Int {
        max(0, Self.maxPhotos - self.keptPhotoIDs.count - self.addedPhotos.count)
    }

    /// The photo change to save: keep the saved photos as they are,
    /// or keep the listed ones in order and append the new JPEGs.
    var photoEdit: EntryPhotoEdit {
        if self.keptPhotoIDs == self.savedPhotoIDs, self.addedPhotos.isEmpty {
            return .keep
        }
        return .change(keepPhotoIds: self.keptPhotoIDs, add: self.addedPhotos.map(\.jpeg))
    }

    /// Whether the editor removes the saved clip without recording a new one.
    var removesSavedAudio: Bool {
        self.audio == nil && self.originalEntry?.audio != nil
    }

    /// Whether a new recording replaces the saved clip when the note saves.
    var replacesSavedAudio: Bool {
        if case .recorded = self.audio {
            return self.originalEntry?.audio != nil
        }
        return false
    }

    /// The new recording to upload, if any.
    var recordedClip: Data? {
        self.audioEdit.clip
    }

    /// The clip change to save.
    var audioEdit: EntryAudioEdit {
        switch self.audio {
            case .saved: .keep
            case let .recorded(_, clip, _): .replace(clip: clip)
            case nil: self.originalEntry?.audio == nil ? .keep : .remove
        }
    }

    /// Whether the microphone is being set up or records.
    var isRecording: Bool {
        switch self.recordingState {
            case .authorizing, .recording: true
            case .idle, .failed: false
        }
    }

    var isShowingCamera: Bool {
        if case .camera = self.photoState {
            return true
        }
        return false
    }

    var isWorkingOnPhoto: Bool {
        switch self.photoState {
            case .openingCamera, .camera, .preparing: true
            case .idle, .failed: false
        }
    }

    var draft: EntryDraft {
        EntryDraft(
            title: self.title,
            note: self.note.isEmpty ? nil : self.note,
            location: self.locationAttachment?.coordinates,
            // An untouched new note takes its request ID's time and an untouched edit keeps the stored time.
            observedAt: self.hasChangedObservedAt ? self.observedAt : nil,
            tags: self.tags
        )
    }

    /// Whether the user picked a different observation time, which a local draft does not keep.
    var hasChangedObservedAt: Bool {
        self.observedAt != self.initialObservedAt
    }

    /// The earliest observation time the core accepts.
    static let earliestObservedAt: Date = {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = .gmt
        return calendar.date(from: DateComponents(year: 1900, month: 1, day: 1)) ?? .distantPast
    }()

    /// Whether the note has room for another tag.
    var canAddTag: Bool {
        self.tags.count < Self.maxTags
    }

    var hasDraft: Bool {
        if let originalEntry {
            let originalDraft = EntryDraft(
                title: originalEntry.title,
                note: originalEntry.note,
                location: originalEntry.location,
                tags: originalEntry.tags
            )
            if case .keep = self.photoEdit, case .keep = self.audioEdit {
                return !Self.matches(originalDraft, self.draft)
            }
            return true
        }
        return !self.title.isEmpty || !self.note.isEmpty || self.locationAttachment != nil || !self
            .addedPhotos.isEmpty || !self.tags.isEmpty || self.hasChangedObservedAt || self
            .audio != nil
    }

    init(
        entry: LogEntry? = nil,
        wantsLocation: Bool = false,
        locationProvider: any EntryLocationProviding,
        camera: any EntryCameraAuthorizing = NativeEntryCameraAuthorization(),
        photoPreparer: any EntryPhotoPreparing = EntryPhotoNormalizer(),
        recorder: any EntryAudioRecording = NativeEntryAudioRecorder(),
        fieldlog: FieldlogModel? = nil,
        makeRequestID: @escaping () -> String = newEntryId
    ) {
        self.originalEntry = entry
        self.baseRevision = entry?.revision
        let observedAt = entry.map { displayTime(entry: $0) } ?? Date()
        self.observedAt = observedAt
        self.initialObservedAt = observedAt
        self.title = entry?.title ?? ""
        self.note = entry?.note ?? ""
        self.tags = entry?.tags ?? []
        self.wantsLocation = entry == nil ? wantsLocation : entry?.location != nil
        self.locationAttachment = entry?.location.map(LocationAttachment.saved)
        self.keptPhotoIDs = entry?.photos.map(\.id) ?? []
        self.audio = entry?.audio.map(AudioAttachment.saved)
        self.locationProvider = locationProvider
        self.camera = camera
        self.photoPreparer = photoPreparer
        self.recorder = recorder
        self.makeRequestID = makeRequestID
        self.isBoundToModel = fieldlog != nil
        if let fieldlog, fieldlog.usesOfflineStore {
            do {
                if let restored = try fieldlog.draft(entryID: entry?.id) {
                    self.persistedDraft = restored
                    // Missing provenance must never become a wildcard update.
                    self.baseRevision = entry == nil ? nil : (restored.baseRevision ?? 0)
                    self.title = restored.title
                    self.note = restored.note
                    self.tags = restored.tags
                    if restored.removeLocation {
                        self.wantsLocation = false
                        self.locationAttachment = nil
                    }
                    if let keepPhotoIds = restored.keepPhotoIds {
                        // A photo deleted on the server since the draft was saved cannot be kept.
                        let savedIDs = Set(self.keptPhotoIDs)
                        self.keptPhotoIDs = keepPhotoIds.filter(savedIDs.contains)
                    }
                    if restored.removeAudio {
                        self.audio = nil
                    }
                }
            } catch {
                self.couldNotLoadDraft = true
                self.draftError = .offlineStorage
            }
        }
        // Enable autosave only after loading the draft.
        self.fieldlog = fieldlog
    }

    func setWantsLocation(_ enabled: Bool) {
        guard !self.isSaving, self.wantsLocation != enabled else { return }
        self.wantsLocation = enabled
        if enabled {
            self.getLocation()
        } else {
            self.cancelCapture()
            self.locationState = .idle
            self.locationAttachment = nil
            self.persistLocalDraft()
        }
    }

    func captureLocationIfAuthorized() {
        guard self.wantsLocation, self.locationAttachment == nil, !self.didStopLocationCapture,
              self.locationProvider.isAuthorized else { return }
        switch self.locationState {
            case .idle, .failed(.denied), .failed(.disabled):
                self.startLocationCapture(allowPermissionPrompt: false)
            case .getting, .failed:
                break
        }
    }

    func getLocation() {
        self.didStopLocationCapture = false
        self.startLocationCapture(allowPermissionPrompt: true)
    }

    func stopGettingLocation() {
        self.didStopLocationCapture = true
        self.cancelCapture()
    }

    private func startLocationCapture(allowPermissionPrompt: Bool) {
        guard self.wantsLocation, !self.isSaving, !self.couldNotLoadDraft, self.captureTask == nil,
              self.isEditing || self.locationAttachment == nil else { return }
        self.locationState = .getting
        self.captureTask = Task { [weak self, locationProvider] in
            do {
                try Task.checkCancellation()
                let fix = try await locationProvider
                    .capture(allowPermissionPrompt: allowPermissionPrompt)
                guard let self, !Task.isCancelled else { return }
                self.locationAttachment = .captured(fix)
                self.locationState = .idle
                self.persistLocalDraft()
            } catch {
                guard let self, !Task.isCancelled else { return }
                if error is CancellationError {
                    self.locationState = .idle
                } else {
                    self.locationState = .failed(error as? LocationFailure ?? .unavailable)
                }
            }
            self?.captureTask = nil
        }
    }

    func cancelCapture() {
        guard let captureTask else { return }
        captureTask.cancel()
        self.captureTask = nil
        self.locationState = .idle
    }

    func openCamera() {
        guard self.remainingPhotoSlots > 0 else { return }
        self.startPhotoWork(.openingCamera) { [camera] in
            try await camera.authorize()
            return .showCamera
        }
    }

    #if os(iOS)
        func finishCamera(with result: Result<UIImage?, PhotoFailure>) {
            guard self.isShowingCamera else { return }
            self.photoState = .idle
            switch result {
                case let .success(image?): self.importPhoto { .camera(image) }
                case .success(nil): break
                case let .failure(failure): self.photoState = .failed(failure)
            }
        }
    #endif

    func importPhoto(_ load: @escaping @MainActor () async throws -> EntryPhotoSource?) {
        self.importPhotos([load])
    }

    /// Prepares picked photos in order and appends those that fit the photo limit.
    /// A failed photo stops the import but keeps the photos prepared before it.
    func importPhotos(_ loads: [@MainActor () async throws -> EntryPhotoSource?]) {
        let accepted = Array(loads.prefix(self.remainingPhotoSlots))
        guard !accepted.isEmpty else { return }
        self.startPhotoWork(.preparing) { [photoPreparer] in
            var prepared: [Data] = []
            for load in accepted {
                do {
                    guard let source = try await load() else { continue }
                    guard !Task.isCancelled else {
                        // The preparer removes picked files, so a source it never receives is removed here.
                        source.discardFile()
                        throw CancellationError()
                    }
                    let jpeg = try await photoPreparer.prepare(source)
                    prepared.append(jpeg)
                } catch {
                    if error is CancellationError || Task.isCancelled {
                        throw error
                    }
                    return .prepared(prepared, failure: error as? PhotoFailure ?? .unreadable)
                }
            }
            return .prepared(prepared, failure: nil)
        }
    }

    func cancelPhotoWork() {
        guard self.isWorkingOnPhoto else { return }
        self.photoTask?.cancel()
        self.photoTask = nil
        self.photoState = .idle
    }

    /// Drops a saved photo from the note when it saves.
    func removeSavedPhoto(id: String) {
        guard !self.isSaving else { return }
        self.keptPhotoIDs.removeAll { $0 == id }
        self.persistLocalDraft()
    }

    /// Drops a photo added in this editor.
    func removeAddedPhoto(id: UUID) {
        guard !self.isSaving else { return }
        self.addedPhotos.removeAll { $0.id == id }
    }

    /// Keeps every saved photo again, in its saved order, while the result fits the photo limit.
    func restoreSavedPhotos() {
        guard !self.isSaving, self.canRestoreSavedPhotos else { return }
        self.keptPhotoIDs = self.savedPhotoIDs
        self.persistLocalDraft()
    }

    /// Asks for microphone access if needed, then records until `stopRecording()` or the time limit.
    /// A finished recording replaces the note's clip once the core accepts it.
    func startRecording() {
        guard !self.isSaving, !self.isRecording, !self.couldNotLoadDraft else { return }
        self.recordingState = .authorizing
        self.recordingTask = Task { [weak self, recorder] in
            defer {
                if !Task.isCancelled {
                    self?.recordingTask = nil
                }
            }
            do {
                try await recorder.authorize()
                guard let self, !Task.isCancelled else { return }
                self.recordingState = .recording(startedAt: .now)
                let clip = try await recorder
                    .record(maxDuration: TimeInterval(Self.audioLimits.maxSeconds))
                guard !Task.isCancelled else { return }
                self.useRecording(clip)
            } catch {
                guard let self, !Task.isCancelled else { return }
                self.recordingState = error is CancellationError ? .idle :
                    .failed(error as? AudioFailure ?? .microphoneUnavailable)
            }
        }
    }

    /// Ends the recording early and keeps what was recorded.
    func stopRecording() {
        guard case .recording = self.recordingState else { return }
        self.recorder.stop()
    }

    /// Ends any recording and discards it.
    func cancelRecording() {
        guard self.isRecording else { return }
        self.recordingTask?.cancel()
        self.recordingTask = nil
        self.recordingState = .idle
    }

    /// Drops the saved clip or the new recording when the note saves.
    func removeAudio() {
        guard !self.isSaving, !self.isRecording else { return }
        self.audio = nil
        self.persistLocalDraft()
    }

    /// Keeps the saved clip again in place of a removal or a new recording.
    func restoreSavedAudio() {
        guard !self.isSaving, !self.isRecording,
              let saved = self.originalEntry?.audio else { return }
        self.audio = .saved(saved)
        self.persistLocalDraft()
    }

    private func useRecording(_ clip: Data) {
        switch inspectEntryAudio(clip: clip) {
            case let .valid(durationMs):
                self.audio = .recorded(id: UUID(), clip: clip, durationMs: durationMs)
                self.recordingState = .idle
                self.persistLocalDraft()
            case .tooLarge:
                self.recordingState = .failed(.tooLarge)
            case .invalidDuration, .unsupported:
                self.recordingState = .failed(.invalidClip)
        }
    }

    /// Adds each comma-separated tag in the tag input as the core normalizes it,
    /// skipping tags the note already has.
    /// Clears the input when every tag fits, and otherwise keeps the rejected text and reports why.
    @discardableResult
    func addTagInput() -> Bool {
        guard !self.isSaving else { return false }
        var rejected: [String] = []
        var issue: DraftIssue?
        for typed in self.tagInput.split(separator: ",", omittingEmptySubsequences: true) {
            let text = String(typed)
            guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { continue }
            guard let tag = normalizedTag(tag: text) else {
                rejected.append(text)
                issue = issue ?? .invalidTag
                continue
            }
            guard !self.tags.contains(tag) else { continue }
            guard self.canAddTag else {
                rejected.append(text)
                issue = issue ?? .tooManyTags
                continue
            }
            self.tags.append(tag)
        }
        self.isReplacingTagInput = true
        self.tagInput = rejected.joined(separator: ", ")
        self.isReplacingTagInput = false
        self.tagIssue = issue
        return issue == nil
    }

    /// Adds a suggested tag the note does not have yet.
    func addTag(_ tag: String) {
        guard !self.isSaving, self.canAddTag, let tag = normalizedTag(tag: tag),
              !self.tags.contains(tag) else { return }
        self.tags.append(tag)
        self.tagIssue = nil
    }

    /// Removes a tag from the note.
    func removeTag(_ tag: String) {
        guard !self.isSaving else { return }
        self.tags.removeAll { $0 == tag }
        self.tagIssue = nil
    }

    /// The tags in `known` that match the typed tag and are not on the note yet, in `known` order.
    /// With an empty input, every unused tag matches.
    func tagSuggestions(from known: [String]) -> [String] {
        guard self.canAddTag else { return [] }
        let typed = self.tagInput.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return Array(known.lazy.filter { tag in
            !self.tags.contains(tag) && (typed.isEmpty || tag.localizedStandardContains(typed))
        }.prefix(Self.maxTagSuggestions))
    }

    private func scheduleDraftSave() {
        guard self.storesDraft, let fieldlog, !self.didSave, !self.couldNotLoadDraft else { return }
        guard fieldlog.prefersAsyncDraftPersistence else {
            self.persistLocalDraft()
            return
        }
        self.draftSaveTask?.cancel()
        self.draftSaveTask = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(350)) } catch { return }
            guard let self, !Task.isCancelled else { return }
            await self.persistLocalDraftAsync()
        }
    }

    private func currentLocalDraft() -> LocalDraft {
        // A new JPEG is not stored in the draft, so the draft records only which saved photos stay.
        let keepPhotoIds: [String]? = self.keptPhotoIDs == self.savedPhotoIDs ? nil : self
            .keptPhotoIDs
        return LocalDraft(
            entryId: self.entryID,
            title: self.title,
            note: self.note,
            removeLocation: self.hasRemovedLocation,
            tags: self.tags,
            keepPhotoIds: keepPhotoIds,
            baseRevision: self.baseRevision,
            // A new recording is not stored in the draft either, so only an explicit removal is kept.
            removeAudio: self.removesSavedAudio
        )
    }

    private func matchesOriginal(_ local: LocalDraft) -> Bool {
        self.baseRevision == self.originalEntry?.revision
            && self.title.utf8.elementsEqual((self.originalEntry?.title ?? "").utf8)
            && self.note.utf8.elementsEqual((self.originalEntry?.note ?? "").utf8)
            && local.tags == (self.originalEntry?.tags ?? [])
            && !local.removeLocation && local.keepPhotoIds == nil && !local.removeAudio
    }

    private func matchesPersisted(_ local: LocalDraft) -> Bool {
        guard let saved = self.persistedDraft else { return false }
        return local.title.utf8.elementsEqual(saved.title.utf8)
            && local.note.utf8.elementsEqual(saved.note.utf8)
            && local.removeLocation == saved.removeLocation
            && local.tags == saved.tags
            && local.keepPhotoIds == saved.keepPhotoIds
            && local.removeAudio == saved.removeAudio
    }

    private func persistLocalDraftAsync() async {
        guard self.storesDraft, let fieldlog, !self.didSave, !self.couldNotLoadDraft else { return }
        let local = self.currentLocalDraft()
        do {
            if self.matchesOriginal(local) {
                if self.persistedDraft != nil {
                    try await fieldlog.removeDraftAsync(entryID: self.entryID)
                }
                self.persistedDraft = nil
            } else if !self.matchesPersisted(local) {
                try await fieldlog.saveDraftAsync(local)
                self.persistedDraft = local
            }
            self.draftError = nil
        } catch is CancellationError {
            return
        } catch {
            self.draftError = .offlineStorage
        }
    }

    /// Saves only text and keep/remove intents.
    /// Captured attachments are still in memory.
    @discardableResult
    func persistLocalDraft() -> Bool {
        self.draftSaveTask?.cancel()
        self.draftSaveTask = nil
        guard self.storesDraft, let fieldlog, !didSave else { return true }
        guard !self.couldNotLoadDraft else { return false }
        let local = self.currentLocalDraft()
        do {
            if self.matchesOriginal(local) {
                if self.persistedDraft != nil {
                    try fieldlog.removeDraft(entryID: self.entryID)
                }
                self.persistedDraft = nil
            } else if !self.matchesPersisted(local) {
                try fieldlog.saveDraft(local)
                self.persistedDraft = local
            }
            self.draftError = nil
            return true
        } catch {
            self.draftError = .offlineStorage
            return false
        }
    }

    func discardDraft() -> Bool {
        self.draftSaveTask?.cancel()
        self.draftSaveTask = nil
        guard !self.isSaving, !self.couldNotLoadDraft else { return false }
        do {
            try self.fieldlog?.removeDraft(entryID: self.entryID)
            self.persistedDraft = nil
            self.didSave = true
            return true
        } catch {
            self.draftError = .offlineStorage
            return false
        }
    }

    /// Returns true after durable queueing, or after a confirmed save when no store is injected.
    func save(using fieldlog: FieldlogModel) async -> Bool {
        guard !Task.isCancelled, !self.isSaving, !self.isWorkingOnPhoto, !self.isWaitingForLocation,
              !self.isRecording, !self.didSave, !self.couldNotLoadDraft else { return false }
        guard !self.isBoundToModel || self.fieldlog === fieldlog else {
            self.saveError = .accountChanged
            return false
        }
        // A typed tag that was not added yet is part of what the user means to save.
        if !self.tagInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            guard self.addTagInput() else { return false }
        }
        let payload = self.draft
        guard validateDraft(draft: payload).isEmpty else { return false }
        self.isSaving = true
        self.saveError = nil
        self.draftSaveTask?.cancel()
        self.draftSaveTask = nil
        self.cancelCapture()
        defer { isSaving = false }

        do {
            if fieldlog.usesOfflineStore {
                let requestID = self.isEditing ? self.makeRequestID() : self.createRequestID(
                    for: payload,
                    jpegs: self.addedPhotos.map(\.jpeg),
                    audio: self.recordedClip
                )
                try await fieldlog.submit(PendingSave(
                    requestId: requestID,
                    entryId: self.entryID,
                    draft: payload,
                    photo: self.photoEdit,
                    audio: self.audioEdit,
                    baseRevision: self.baseRevision
                ))
                self.persistedDraft = nil
            } else if let originalEntry {
                try await fieldlog.update(
                    id: originalEntry.id,
                    draft: payload,
                    photo: self.photoEdit,
                    audio: self.audioEdit,
                    baseRevision: self.baseRevision
                )
            } else {
                let jpegs = self.addedPhotos.map(\.jpeg)
                let clip = self.recordedClip
                let key = self.createRequestID(for: payload, jpegs: jpegs, audio: clip)
                try await fieldlog.save(draft: payload, requestID: key, jpegs: jpegs, audio: clip)
            }
            self.didSave = true
            return true
        } catch is CancellationError {
            return false
        } catch {
            self.saveError = FieldlogFailure(error)
            self.saveReport = ErrorReport(error)
            return false
        }
    }

    private func startPhotoWork(
        _ state: PhotoState,
        work: @escaping @MainActor () async throws -> PhotoWorkResult
    ) {
        guard !self.isSaving, !self.isWorkingOnPhoto else { return }
        self.photoState = state
        self.photoTask = Task { [weak self] in
            defer {
                if !Task.isCancelled {
                    self?.photoTask = nil
                }
            }
            do {
                try Task.checkCancellation()
                let result = try await work()
                guard let self, !Task.isCancelled else { return }
                switch result {
                    case .showCamera:
                        self.photoState = .camera
                    case let .prepared(jpegs, failure):
                        let fitting = jpegs.prefix(self.remainingPhotoSlots)
                        self.addedPhotos += fitting.map { AddedPhoto(id: UUID(), jpeg: $0) }
                        self.photoState = failure.map(PhotoState.failed) ?? .idle
                        self.persistLocalDraft()
                }
            } catch {
                guard let self, !Task.isCancelled else { return }
                self
                    .photoState = error is CancellationError ? .idle :
                    .failed(error as? PhotoFailure ?? .unreadable)
            }
        }
    }

    private func createRequestID(for payload: EntryDraft, jpegs: [Data], audio: Data?) -> String {
        let digests = jpegs.map { SHA256.hash(data: $0) }
        let audioDigest = audio.map { SHA256.hash(data: $0) }
        if let createAttempt, createAttempt.photoDigests == digests,
           createAttempt.audioDigest == audioDigest, Self.matches(
               createAttempt.draft,
               payload
           )
        {
            return createAttempt.requestID
        }
        let key = self.makeRequestID()
        createAttempt = (payload, digests, audioDigest, key)
        return key
    }

    private static func matches(_ lhs: EntryDraft, _ rhs: EntryDraft) -> Bool {
        // Swift String equality folds canonically equivalent spellings.
        // The server sees the UTF-8 payload.
        lhs.title.utf8.elementsEqual(rhs.title.utf8)
            && (lhs.note ?? "").utf8.elementsEqual((rhs.note ?? "").utf8)
            && lhs.location?.latitude == rhs.location?.latitude
            && lhs.location?.longitude == rhs.location?.longitude
            && lhs.tags == rhs.tags
            && lhs.observedAt == rhs.observedAt
    }
}

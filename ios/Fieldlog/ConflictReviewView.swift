import SwiftUI

/// Read the JPEG only when the user opens this submission, not while rendering the queue.
struct PendingReview: View {
    @Environment(FieldlogModel.self) private var model
    let requestID: String
    @State private var save: PendingSave?
    @State private var error: FieldlogFailure?

    var body: some View {
        Group {
            if let save, save.isDelete {
                PendingDeleteReview(save: save)
            } else if let save {
                ConflictReview(save: save)
            } else if let error {
                Text(error.message)
            } else {
                ProgressView()
            }
        }
        .task(id: self.requestID) {
            do {
                guard let submission = try await self.model
                    .pendingSubmission(requestID: self.requestID)
                else {
                    throw FieldlogFailure.busy
                }
                self.save = submission
            } catch { self.error = FieldlogFailure(error) }
        }
    }
}

/// A queued delete, which is never edited.
/// A conflicted delete can only keep the note, because it changed on another device.
private struct PendingDeleteReview: View {
    @Environment(FieldlogModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let save: PendingSave
    @State private var error: FieldlogFailure?

    var body: some View {
        Form {
            Section {
                Label("Deleting \(self.save.draft.title)", systemImage: "trash")
                if self.model.conflicts[self.save.requestId] != nil {
                    Text(
                        "This note changed on another device, so it was not deleted. Keep the note to see the latest version."
                    )
                } else {
                    Text("The note will be deleted when this device can reach the server.")
                }
            }
            if self.model.conflicts[self.save.requestId] != nil {
                Section {
                    Button("Keep the Note") {
                        Task {
                            do {
                                try await self.model.resolveConflict(
                                    requestID: self.save.requestId,
                                    decision: .keepServer
                                )
                                self.dismiss()
                            } catch {
                                self.error = FieldlogFailure(error)
                            }
                        }
                    }
                    .accessibilityIdentifier("keepDeletedNoteButton")
                    .disabled(self.model.isMutating || self.model.isSyncing)
                }
            }
            if let error {
                Section {
                    Label(error.message, systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(.red)
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("Pending Delete")
    }
}

/// Compare the durable submission with a refreshed snapshot before choosing what to queue.
private struct ConflictReview: View {
    @Environment(FieldlogModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let save: PendingSave
    @State private var editing: LogEntry?
    @State private var title = ""
    @State private var note = ""
    @State private var useServerLocation = false
    @State private var useServerPhoto = false
    @State private var useServerAudio = false
    @State private var confirmDiscard = false
    @State private var error: FieldlogFailure?

    var body: some View {
        Form {
            Section("Your queued submission") {
                Text(self.save.draft.title)
                Text(self.save.draft.note ?? String(localized: "No note"))
                self.tags(self.save.draft.tags)
                self.location(self.save.draft.location)
                self.queuedPhotos
                self.queuedAudio
            }
            Section("Server version") {
                let reviewed = self.model.reviewedRequests.contains(self.save.requestId)
                if !reviewed {
                    Text(
                        "Showing the last cached version, if available. Reconnect to check the server version."
                    )
                }
                if let server = self.model.entries
                    .first(where: { $0.id == self.save.entryId })
                {
                    Text("Revision \(server.revision)")
                    Text(server.title)
                    Text(server.note ?? String(localized: "No note"))
                    self.tags(server.tags)
                    self.location(server.location)
                    if !server.photos.isEmpty {
                        EntryPhotoGallery(items: server.photos.map { photo in
                            .saved(entryID: server.id, photoID: photo.id)
                        })
                        .id(server.revision)
                    } else {
                        Text("No photo")
                    }
                    if let audio = server.audio {
                        SavedEntryAudioView(entryID: server.id, audio: audio)
                    } else {
                        Text("No audio clip")
                    }
                    if reviewed {
                        Button("Revise Against This Version") {
                            if self.editing == nil {
                                self.title = self.save.draft.title
                                self.note = self.save.draft.note ?? ""
                            }
                            self.editing = server
                            self.useServerLocation = false
                            self.useServerPhoto = false
                            self.useServerAudio = false
                            self.error = nil
                        }
                    }
                } else if self.save.entryId == nil {
                    Text("This queued save has no confirmed note to compare.")
                } else if reviewed {
                    Text("The note is no longer on the server.")
                }
                Button("Refresh Server Version") { Task { await self.model.refresh() } }
            }
            if let base = self.editing {
                Section("Revised submission") {
                    TextField("Title", text: self.$title)
                    TextField("Note", text: self.$note, axis: .vertical)
                    Text("Based on revision \(base.revision)")
                    if base.location != self.save.draft.location {
                        Toggle("Use server location", isOn: self.$useServerLocation)
                    }
                    if self.save.photo != .keep {
                        Toggle("Keep server photos", isOn: self.$useServerPhoto)
                    }
                    if self.save.audio != .keep {
                        Toggle("Keep server audio clip", isOn: self.$useServerAudio)
                    }
                    let draft = EntryDraft(
                        title: self.title,
                        note: self.note.isEmpty ? nil : self.note,
                        location: self.useServerLocation ? base.location : self.save.draft.location,
                        // A revised edit keeps the queued tags.
                        tags: self.save.draft.tags
                    )
                    Button("Queue Revised Edit") {
                        self.resolve(.revise(
                            title: self.title,
                            note: self.note.isEmpty ? nil : self.note,
                            useServerLocation: self.useServerLocation,
                            keepServerPhoto: self.useServerPhoto,
                            keepServerAudio: self.useServerAudio,
                            revision: base.revision
                        ))
                    }
                    .disabled(!validateDraft(draft: draft).isEmpty)
                }
            }
            if self.model.conflicts[self.save.requestId] != nil {
                Section {
                    Button("Save Queued Submission as a Copy") { self.resolve(.copy) }
                    Button("Keep Server Version", role: .destructive) { self.confirmDiscard = true }
                } footer: {
                    Text(
                        "A copy creates a separate note even if an earlier attempt reached the server. It keeps your queued text, location, newly attached photos and recording, not the server’s photos or audio clip."
                    )
                }
            }
            if let error {
                Text(error.message).foregroundStyle(.red)
            }
        }
        .formStyle(.grouped)
        .disabled(self.model.isMutating || self.model.isSyncing)
        .navigationTitle("Review Pending Save")
        .confirmationDialog("Discard Your Queued Submission?", isPresented: self.$confirmDiscard) {
            Button("Keep Server and Discard Submission", role: .destructive) {
                self.resolve(.keepServer)
            }
            Button("Cancel", role: .cancel) {}
        }
    }

    /// What the queued save does with the note's photos, with previews of the photos it adds.
    @ViewBuilder
    private var queuedPhotos: some View {
        switch self.save.photo {
            case .keep:
                Text(self.save.entryId == nil ? "No photo" : "Keep saved photos")
            case let .change(keepPhotoIds, add):
                if self.save.entryId != nil {
                    if keepPhotoIds.isEmpty {
                        Text("Remove saved photos")
                    } else {
                        Text("Saved photos to keep: \(keepPhotoIds.count)")
                    }
                }
                if !add.isEmpty {
                    Text("New photos to attach: \(add.count)")
                    ScrollView(.horizontal) {
                        HStack(spacing: 12) {
                            ForEach(add.indices, id: \.self) { index in
                                DataPhotoPreviewView(
                                    jpeg: add[index],
                                    token: "\(self.save.requestId)-\(index)",
                                    height: 120,
                                    fillsWidth: false
                                )
                            }
                        }
                    }
                    .scrollIndicators(.hidden)
                }
        }
    }

    /// What the queued save does with the note's clip, with a player for a new recording.
    @ViewBuilder
    private var queuedAudio: some View {
        switch self.save.audio {
            case .keep:
                Text(self.save.entryId == nil ? "No audio clip" : "Keep saved audio clip")
            case .remove:
                Text("Remove saved audio clip")
            case let .replace(clip):
                Text("New audio clip to attach")
                if case let .valid(durationMs) = inspectEntryAudio(clip: clip) {
                    EntryAudioPlayerView(clip: clip, durationMs: durationMs)
                }
        }
    }

    @ViewBuilder
    private func location(_ point: EntryLocation?) -> some View {
        if let point {
            Text(
                "Location: \(point.latitude, format: .number.precision(.fractionLength(0 ... 8))), \(point.longitude, format: .number.precision(.fractionLength(0 ... 8)))"
            )
        } else {
            Text("No location")
        }
    }

    @ViewBuilder
    private func tags(_ tags: [String]) -> some View {
        if tags.isEmpty {
            Text("No tags")
        } else {
            Text("Tags: \(tags.formatted(.list(type: .and)))")
        }
    }

    private func resolve(_ decision: FieldlogModel.ConflictDecision) {
        Task {
            do {
                try await self.model.resolveConflict(
                    requestID: self.save.requestId,
                    decision: decision
                )
                self.dismiss()
            } catch { self.error = FieldlogFailure(error) }
        }
    }
}

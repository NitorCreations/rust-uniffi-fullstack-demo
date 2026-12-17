import AVFoundation
@testable import Fieldlog
import Foundation
import Observation
import Testing

@Suite(.timeLimit(.minutes(1)))
@MainActor
struct EntryAudioTests {
    @Test func aNewNoteUploadsItsRecordingAfterTheCoreChecksIt() async throws {
        let clip = try makeClip(seconds: 1)
        let recorder = RecorderFake(clip: clip)
        let editor = EntryEditorModel(locationProvider: LocationFake(), recorder: recorder)
        let client = ClientFake()
        let fieldlog = FieldlogModel(client: client)
        #expect(!editor.hasDraft)
        editor.title = "Birdsong"

        editor.startRecording()
        await self.waitForRecording(in: editor)
        #expect(recorder.maxDurations == [30])
        #expect(await !editor.save(using: fieldlog))
        recorder.stop()
        await self.waitUntilIdle(editor)

        guard case let .recorded(_, recorded, durationMs) = editor.audio else {
            Issue.record("Expected a new recording")
            return
        }
        #expect(recorded == clip)
        #expect((900 ... 1200).contains(durationMs))
        #expect(editor.hasDraft)
        #expect(editor.hasTransientAttachments)
        #expect(await editor.save(using: fieldlog))
        #expect(client.uploadedAudio == [clip])
    }

    @Test func aDeniedMicrophoneOrAnUnusableRecordingKeepsNoClip() async {
        let denied = RecorderFake(clip: Data(), denial: .microphoneDenied)
        let editor = EntryEditorModel(locationProvider: LocationFake(), recorder: denied)
        editor.startRecording()
        await self.waitUntilIdle(editor)
        #expect(editor.recordingState == .failed(.microphoneDenied))
        #expect(denied.maxDurations.isEmpty)
        #expect(editor.audio == nil)

        let garbage = RecorderFake(clip: Data([0, 1, 2, 3]))
        let rejecting = EntryEditorModel(locationProvider: LocationFake(), recorder: garbage)
        rejecting.startRecording()
        await self.waitForRecording(in: rejecting)
        garbage.stop()
        await self.waitUntilIdle(rejecting)
        #expect(rejecting.recordingState == .failed(.invalidClip))
        #expect(rejecting.audio == nil)
        #expect(rejecting.recordedClip == nil)
    }

    @Test func cancellingARecordingDiscardsIt() async throws {
        let recorder = try RecorderFake(clip: makeClip(seconds: 1))
        let editor = EntryEditorModel(locationProvider: LocationFake(), recorder: recorder)
        editor.startRecording()
        await self.waitForRecording(in: editor)
        editor.cancelRecording()
        #expect(editor.recordingState == .idle)
        await self.waitUntil { recorder.cancellations == 1 }
        #expect(editor.audio == nil)
        #expect(!editor.hasDraft)
    }

    @Test func anEditKeepsRemovesRestoresOrReplacesTheSavedClip() async throws {
        let saved = EntryAudio(
            id: "0198a000-0000-7000-8000-0000000000a1",
            byteSize: 4096,
            durationMs: 4200
        )
        let entry = LogEntry(
            id: "saved",
            title: "Recorded",
            note: nil,
            createdAt: Date(),
            location: nil,
            photos: [],
            audio: saved
        )
        let clip = try makeClip(seconds: 1)
        let editor = EntryEditorModel(
            entry: entry,
            locationProvider: LocationFake(),
            recorder: RecorderFake(clip: clip)
        )
        #expect(editor.audio == .saved(saved))
        #expect(editor.audioEdit == .keep)
        #expect(!editor.hasDraft)

        editor.removeAudio()
        #expect(editor.audioEdit == .remove)
        #expect(editor.removesSavedAudio)
        #expect(editor.hasDraft)

        editor.restoreSavedAudio()
        #expect(editor.audioEdit == .keep)
        #expect(!editor.hasDraft)

        editor.startRecording()
        await self.waitForRecording(in: editor)
        editor.stopRecording()
        await self.waitUntilIdle(editor)
        #expect(editor.audioEdit == .replace(clip: clip))
        #expect(editor.replacesSavedAudio)
        #expect(!editor.removesSavedAudio)

        let client = ClientFake()
        let fieldlog = FieldlogModel(client: client)
        #expect(await editor.save(using: fieldlog))
        #expect(client.audioEdits == [.replace(clip: clip)])
    }

    @Test func savedClipsDownloadOnceAndPlayFromMemory() async throws {
        let client = ClientFake()
        let clip = Data([7, 7, 7])
        client.audio = { _ in clip }
        let fieldlog = FieldlogModel(client: client)
        #expect(try await fieldlog.loadAudio(entryID: "saved", audioID: "clip-1") == clip)
        #expect(try await fieldlog.loadAudio(entryID: "saved", audioID: "clip-1") == clip)
        #expect(client.requestedAudioIDs == ["clip-1"])
        #expect(entryAudioDuration(milliseconds: 6500) == "0:07")
        #expect(entryAudioDuration(milliseconds: 30400) == "0:30")
    }

    private func waitForRecording(in editor: EntryEditorModel) async {
        await self.waitUntil {
            if case .recording = editor.recordingState {
                return true
            }
            return false
        }
    }

    private func waitUntilIdle(_ editor: EntryEditorModel) async {
        await self.waitUntil { !editor.isRecording }
    }

    /// Lets the editor's recording task run until `condition` holds, within the suite's time limit.
    private func waitUntil(_ condition: () -> Bool) async {
        while !condition() {
            await Task.yield()
        }
    }
}

/// A recorder that returns a fixed clip once stopped, without touching a microphone.
@MainActor
final class RecorderFake: EntryAudioRecording {
    private let clip: Data
    private let denial: AudioFailure?
    private var recording: CheckedContinuation<Data, any Error>?
    /// The time limit of each recording, in order.
    private(set) var maxDurations: [TimeInterval] = []
    /// How many recordings were cancelled.
    private(set) var cancellations = 0

    init(clip: Data, denial: AudioFailure? = nil) {
        self.clip = clip
        self.denial = denial
    }

    func authorize() async throws {
        if let denial {
            throw denial
        }
    }

    func record(maxDuration: TimeInterval) async throws -> Data {
        self.maxDurations.append(maxDuration)
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                self.recording = continuation
            }
        } onCancel: {
            Task { @MainActor in
                self.cancellations += 1
                self.recording?.resume(throwing: CancellationError())
                self.recording = nil
            }
        }
    }

    func stop() {
        self.recording?.resume(returning: self.clip)
        self.recording = nil
    }
}

/// Encodes `seconds` of silence as AAC in an M4A file, the format the apps record.
func makeClip(seconds: Double) throws -> Data {
    let url = FileManager.default.temporaryDirectory
        .appending(path: "test-clip-\(UUID().uuidString).m4a")
    defer { try? FileManager.default.removeItem(at: url) }
    let file = try AVAudioFile(forWriting: url, settings: [
        AVFormatIDKey: kAudioFormatMPEG4AAC,
        AVSampleRateKey: 44100,
        AVNumberOfChannelsKey: 1,
        AVEncoderBitRateKey: 64000,
    ])
    let frames = AVAudioFrameCount(seconds * 44100)
    let buffer = try #require(AVAudioPCMBuffer(
        pcmFormat: file.processingFormat,
        frameCapacity: frames
    ))
    buffer.frameLength = frames
    try file.write(from: buffer)
    file.close()
    return try Data(contentsOf: url)
}

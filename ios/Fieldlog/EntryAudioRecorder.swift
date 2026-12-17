import AVFoundation
import Foundation

/// Records one audio clip for a note.
/// The editor uses this protocol so tests can record without a microphone.
@MainActor
protocol EntryAudioRecording: AnyObject {
    /// Asks for microphone access the first time, and throws `AudioFailure.microphoneDenied` once it is off.
    func authorize() async throws
    /// Records until `stop()` is called or `maxDuration` seconds pass, then returns the M4A bytes.
    /// Cancelling the calling task discards the recording.
    func record(maxDuration: TimeInterval) async throws -> Data
    /// Ends the running recording early and keeps what was recorded.
    func stop()
}

/// Why recording or playing a clip did not work.
enum AudioFailure: Error, Equatable {
    case microphoneDenied
    case microphoneUnavailable
    case invalidClip
    case tooLarge
    case unplayable

    var message: LocalizedStringResource {
        switch self {
            case .microphoneDenied: "Microphone access is off. You can turn it on in Settings."
            case .microphoneUnavailable: "The microphone is unavailable. Try recording again."
            case .invalidClip: "Could not use this recording. Try recording again."
            case .tooLarge: "This recording is too large. Record a shorter clip."
            case .unplayable: "Could not play this audio clip."
        }
    }
}

/// Records AAC audio in an M4A file with `AVAudioRecorder`, using settings the core accepts.
/// About 64 kbit/s of mono speech keeps a 30 second clip near 250 KB.
@MainActor
final class NativeEntryAudioRecorder: NSObject, EntryAudioRecording {
    private static let settings: [String: Any] = [
        AVFormatIDKey: kAudioFormatMPEG4AAC,
        AVSampleRateKey: 44100,
        AVNumberOfChannelsKey: 1,
        AVEncoderBitRateKey: 64000,
    ]

    private var recorder: AVAudioRecorder?
    private var continuation: CheckedContinuation<Data, any Error>?

    func authorize() async throws {
        switch AVAudioApplication.shared.recordPermission {
            case .granted:
                return
            case .undetermined:
                guard await AVAudioApplication.requestRecordPermission()
                else { throw AudioFailure.microphoneDenied }
            case .denied:
                throw AudioFailure.microphoneDenied
            @unknown default:
                throw AudioFailure.microphoneUnavailable
        }
    }

    func record(maxDuration: TimeInterval) async throws -> Data {
        guard self.recorder == nil else { throw AudioFailure.microphoneUnavailable }
        let url = FileManager.default.temporaryDirectory
            .appending(path: "recording-\(UUID().uuidString).m4a")
        let recorder: AVAudioRecorder
        do {
            #if os(iOS)
                let session = AVAudioSession.sharedInstance()
                try session.setCategory(
                    .playAndRecord,
                    mode: .default,
                    options: [.defaultToSpeaker]
                )
                try session.setActive(true)
            #endif
            recorder = try AVAudioRecorder(url: url, settings: Self.settings)
        } catch {
            Self.deactivateSession()
            throw AudioFailure.microphoneUnavailable
        }
        recorder.delegate = self
        self.recorder = recorder
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                self.continuation = continuation
                if Task.isCancelled {
                    self.discard()
                } else if !recorder.record(forDuration: maxDuration) {
                    self.finish(with: .failure(AudioFailure.microphoneUnavailable))
                }
            }
        } onCancel: {
            Task { @MainActor in self.discard() }
        }
    }

    func stop() {
        guard let recorder else { return }
        recorder.stop()
        self.finishRecording(recorder)
    }

    /// Reads the finished file, removes it, and returns its bytes to the waiting recording.
    private func finishRecording(_ recorder: AVAudioRecorder) {
        guard recorder === self.recorder else { return }
        let url = recorder.url
        let clip = Result { try Data(contentsOf: url) }
            .mapError { _ in AudioFailure.microphoneUnavailable as any Error }
        try? FileManager.default.removeItem(at: url)
        self.finish(with: clip)
    }

    /// Stops the recording, removes its file, and ends the waiting recording as cancelled.
    private func discard() {
        guard let recorder else { return }
        recorder.stop()
        recorder.deleteRecording()
        self.finish(with: .failure(CancellationError()))
    }

    private func finish(with result: Result<Data, any Error>) {
        self.recorder = nil
        Self.deactivateSession()
        self.continuation?.resume(with: result)
        self.continuation = nil
    }

    private static func deactivateSession() {
        #if os(iOS)
            try? AVAudioSession.sharedInstance().setActive(
                false,
                options: .notifyOthersOnDeactivation
            )
        #endif
    }
}

extension NativeEntryAudioRecorder: AVAudioRecorderDelegate {
    /// Runs when the recording reaches its time limit, or after `stop()` already returned its clip.
    nonisolated func audioRecorderDidFinishRecording(
        _ recorder: AVAudioRecorder,
        successfully _: Bool
    ) {
        let finished = ObjectIdentifier(recorder)
        Task { @MainActor in
            guard let current = self.recorder, ObjectIdentifier(current) == finished else { return }
            self.finishRecording(current)
        }
    }

    nonisolated func audioRecorderEncodeErrorDidOccur(
        _ recorder: AVAudioRecorder,
        error _: (any Error)?
    ) {
        let failed = ObjectIdentifier(recorder)
        Task { @MainActor in
            guard let current = self.recorder, ObjectIdentifier(current) == failed else { return }
            current.deleteRecording()
            self.finish(with: .failure(AudioFailure.microphoneUnavailable))
        }
    }
}

import AVFoundation
import SwiftUI

/// Plays one clip from memory with `AVAudioPlayer`, so a downloaded clip never touches the disk.
@MainActor
@Observable
final class EntryAudioPlayback: NSObject {
    private(set) var isPlaying = false
    @ObservationIgnored private var player: AVAudioPlayer?

    /// Seconds played so far, which the player view samples while it plays.
    var currentTime: TimeInterval {
        self.player?.currentTime ?? 0
    }

    /// Starts or resumes playing `clip`.
    func play(_ clip: Data) throws {
        if self.player == nil {
            do {
                let player = try AVAudioPlayer(data: clip, fileTypeHint: AVFileType.m4a.rawValue)
                player.delegate = self
                self.player = player
            } catch {
                throw AudioFailure.unplayable
            }
        }
        #if os(iOS)
            try? AVAudioSession.sharedInstance().setCategory(.playback)
            try? AVAudioSession.sharedInstance().setActive(true)
        #endif
        guard self.player?.play() == true else { throw AudioFailure.unplayable }
        self.isPlaying = true
    }

    func pause() {
        self.player?.pause()
        self.isPlaying = false
    }

    /// Stops playing and releases the clip.
    func stop() {
        self.player?.stop()
        self.player = nil
        self.isPlaying = false
    }

    private func didFinish() {
        self.isPlaying = false
        #if os(iOS)
            try? AVAudioSession.sharedInstance().setActive(
                false,
                options: .notifyOthersOnDeactivation
            )
        #endif
    }
}

extension EntryAudioPlayback: AVAudioPlayerDelegate {
    nonisolated func audioPlayerDidFinishPlaying(_: AVAudioPlayer, successfully _: Bool) {
        Task { @MainActor in self.didFinish() }
    }
}

/// A play button, a progress bar, and the clip's length.
/// The clip loads only once the user first presses play.
struct EntryAudioPlayerView: View {
    let durationMs: UInt32
    let load: @MainActor () async throws -> Data
    @State private var playback = EntryAudioPlayback()
    @State private var clip: Data?
    @State private var isLoading = false
    @State private var failure: LocalizedStringResource?

    /// Plays a recording that is already in memory, such as one the editor just recorded.
    init(clip: Data, durationMs: UInt32) {
        self.durationMs = durationMs
        self.load = { clip }
    }

    init(durationMs: UInt32, load: @escaping @MainActor () async throws -> Data) {
        self.durationMs = durationMs
        self.load = load
    }

    var body: some View {
        let duration = max(Double(self.durationMs) / 1000, 0.001)
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 12) {
                Button(action: self.toggle) {
                    if self.playback.isPlaying {
                        Label("Pause Audio", systemImage: "pause.fill")
                    } else {
                        Label("Play Audio", systemImage: "play.fill")
                    }
                }
                .labelStyle(.iconOnly)
                .buttonStyle(.borderless)
                .disabled(self.isLoading)
                .accessibilityIdentifier("playAudioButton")
                if self.isLoading {
                    ProgressView().controlSize(.small)
                }
                TimelineView(.animation(
                    minimumInterval: 0.25,
                    paused: !self.playback.isPlaying
                )) { _ in
                    ProgressView(value: min(self.playback.currentTime, duration), total: duration)
                        .accessibilityHidden(true)
                }
                Text(entryAudioDuration(milliseconds: self.durationMs))
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
            }
            if let failure {
                Text(failure).font(.footnote).foregroundStyle(.red)
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(
            Text("Audio clip, \(entryAudioDuration(milliseconds: self.durationMs))")
        )
        .onDisappear { self.playback.stop() }
    }

    private func toggle() {
        if self.playback.isPlaying {
            self.playback.pause()
            return
        }
        self.failure = nil
        Task {
            do {
                let clip: Data
                if let loaded = self.clip {
                    clip = loaded
                } else {
                    self.isLoading = true
                    defer { self.isLoading = false }
                    clip = try await self.load()
                    self.clip = clip
                }
                try self.playback.play(clip)
            } catch let failure as AudioFailure {
                self.failure = failure.message
            } catch is CancellationError {
                return
            } catch {
                self.failure = FieldlogFailure(error).message
            }
        }
    }
}

/// A note's saved clip, downloaded on the first press of play.
struct SavedEntryAudioView: View {
    @Environment(FieldlogModel.self) private var model
    let entryID: String
    let audio: EntryAudio

    var body: some View {
        EntryAudioPlayerView(durationMs: self.audio.durationMs) {
            try await self.model.loadAudio(entryID: self.entryID, audioID: self.audio.id)
        }
        // A replaced clip has a new ID, so the player never keeps the old clip.
        .id(self.audio.id)
    }
}

/// A clip's length rounded to whole seconds, such as "0:07".
func entryAudioDuration(milliseconds: UInt32) -> String {
    let seconds = (Int(milliseconds) + 500) / 1000
    return Duration.seconds(seconds).formatted(.time(pattern: .minuteSecond))
}

extension EntryAudioEdit {
    /// The new recording the edit uploads, if any.
    var clip: Data? {
        if case let .replace(clip) = self {
            return clip
        }
        return nil
    }
}

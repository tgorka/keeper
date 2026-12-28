// SPDX-License-Identifier: Apache-2.0
//
// The sound of an alarm, played by this process and by no other.
//
// macOS may keep every notification back while the screen is recorded, so a
// sound is the one thing that reaches a person who looks at their meeting. It
// must not reach the recording: `excludesCurrentProcessAudio` (Capture.swift)
// leaves out what THIS process plays and nothing else. That rules out
// `NSBeep`, `AudioServicesPlayAlertSound` and a notification's own sound, which
// the system plays in a process of its own, and it is why the host asks for no
// sound but lets the recorder play it.

import AVFoundation
import Foundation

/// Plays the alarm, on a queue of its own: to open and start an output may take a
/// while, most of all as headphones go away, and whoever calls this writes the
/// recording.
final class AlarmSound: @unchecked Sendable {
    /// One of the system's own sounds: a person knows them for a warning.
    static let file = URL(fileURLWithPath: "/System/Library/Sounds/Sosumi.aiff")
    private let queue = DispatchQueue(label: "dev.tgorka.keeper-rec.alarm-sound")
    /// Held while it plays: a player that is let go of falls silent. On `queue` alone.
    private var player: AVAudioPlayer?

    /// Three times in a row, so that it is not taken for a message that came in.
    func play() {
        queue.async { [self] in start() }
    }

    func stop() {
        queue.async { [self] in
            player?.stop()
            player = nil
        }
    }

    private func start() {
        do {
            let player = try AVAudioPlayer(contentsOf: Self.file)
            player.numberOfLoops = 2
            self.player = player
            if !player.play() {
                emitLog(.warn, "the alarm's sound did not play")
            }
        } catch {
            emitLog(.warn, "the alarm's sound could not be opened: \(error)")
        }
    }
}

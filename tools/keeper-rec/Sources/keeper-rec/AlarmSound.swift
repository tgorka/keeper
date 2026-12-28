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

/// Plays the alarm. Used on the media queue alone.
final class AlarmSound {
    /// One of the system's own sounds: a person knows them for a warning.
    static let file = URL(fileURLWithPath: "/System/Library/Sounds/Sosumi.aiff")
    /// Held while it plays: a player that is let go of falls silent.
    private var player: AVAudioPlayer?

    /// Three times in a row, so that it is not taken for a message that came in.
    func play() {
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

    func stop() {
        player?.stop()
        player = nil
    }
}

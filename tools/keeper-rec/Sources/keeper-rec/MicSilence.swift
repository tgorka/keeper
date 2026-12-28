// SPDX-License-Identifier: Apache-2.0
//
// When a microphone that sends nothing but digital zeros is said out loud, how
// often, and how a person says that they know.
//
// Foundation-only (the MicHealth.swift pattern), so the rule is unit-testable
// without capture hardware. `src-tauri/crates/keeper-recorder/src/silence.rs`
// is the same rule for the recorder on Linux: a change here is a change there.
//
// It exists because of two talks in December 2026. A laptop with its lid closed
// gives exact zeros, keeper said so once, by a notification and an amber line in
// its window, and 115 and 30 minutes went by without the person's voice.

import Foundation

/// The alarm of one session, over every microphone that feeds it.
struct MicSilence {
    /// The laptop's own microphone while the lid is closed: it cannot come alive,
    /// so only as long as it takes to know that these are zeros.
    static let switchedOff: Double = 0.5
    /// A microphone that has given no sound at all since it was opened.
    static let fromTheStart: Double = 3
    /// The same of one on Bluetooth, which sends zeros while it connects.
    static let fromTheStartBluetooth: Double = 6
    /// One that was heard before: a mute switch, a lid that is closed later.
    static let afterSound: Double = 8
    /// One that was heard before and goes through the echo canceller, whose
    /// noise suppression may send exact zeros between two sentences.
    static let afterSoundCancelled: Double = 20
    /// How often it is said again while it lasts and nobody says that they know.
    static let again: Double = 120

    /// How long zeros may go on before they are said.
    static func patience(
        wasHeard: Bool, isBluetooth: Bool, isOff: Bool, isCancelled: Bool
    ) -> Double {
        if isOff { return switchedOff }
        if wasHeard { return isCancelled ? afterSoundCancelled : afterSound }
        return isBluetooth ? fromTheStartBluetooth : fromTheStart
    }

    /// What a buffer has to say.
    enum Said: Equatable {
        /// Silent, and the person has to hear of it: for the first time, or again.
        case raised
        /// Sound again, after so many seconds.
        case ended(seconds: Double)
    }

    /// When the unbroken run of zeros that still goes on began.
    private(set) var since: Double?
    /// When the silence that is said now began, and when it was said last. It
    /// outlives a change of the microphone: the person's voice is still missing.
    private(set) var began: Double?
    private var lastSaid: Double = 0
    private var isQuiet = false
    /// Whether the microphone in use has given any sound yet, and what it is.
    private var wasHeard = false
    private var isBluetooth = false
    /// The lid was closed as it was opened.
    private var isOff = false

    /// Another microphone feeds the session from here on.
    mutating func opened(isBluetooth: Bool, isOff: Bool = false) {
        since = nil
        wasHeard = false
        self.isBluetooth = isBluetooth
        self.isOff = isOff
    }

    /// One buffer at `now`. Nothing is said before the session is live
    /// (`mayWarn`): a warning belongs to a recording that runs.
    mutating func hear(isSilent: Bool, now: Double, mayWarn: Bool, isCancelled: Bool) -> Said? {
        guard isSilent else {
            since = nil
            wasHeard = true
            isOff = false
            isQuiet = false
            guard let from = began else { return nil }
            began = nil
            return .ended(seconds: now - from)
        }
        let from = since ?? now
        since = from
        guard mayWarn else { return nil }
        if began != nil {
            guard !isQuiet, now - lastSaid >= Self.again else { return nil }
            lastSaid = now
            return .raised
        }
        let patience = Self.patience(
            wasHeard: wasHeard, isBluetooth: isBluetooth, isOff: isOff, isCancelled: isCancelled)
        guard now - from >= patience else { return nil }
        began = from
        lastSaid = now
        return .raised
    }

    /// The person knows, and goes on without the microphone. Until it is heard again.
    mutating func quiet() {
        isQuiet = began != nil
    }

    // MARK: - what is said

    /// The wire code for a silent microphone while the computer is heard.
    static let code = MicHealth.silentCode
    /// The wire code for a recording without any sound: the microphone sends
    /// zeros, and the computer has played nothing since either.
    static let nothingHeardCode = "nothingHeard"

    /// Whether the recording has no sound at all since `began`.
    static func isNothingHeard(began: Double, lastComputerSound: Double?) -> Bool {
        guard let lastComputerSound else { return true }
        return lastComputerSound < began
    }

    /// The sentence of the alarm. Names the device when it is known, because the
    /// fix is to pick another one, and the lid, because nobody thinks of it.
    static func message(
        deviceName: String?, isBuiltIn: Bool, isLidClosed: Bool, isNothingHeard: Bool
    ) -> String {
        let device = deviceName.map { "“\($0)”" } ?? "The microphone"
        let loss =
            isNothingHeard
            ? "\(device) sends no sound and the computer plays none: this recording is silent."
            : "\(device) sends no sound: your voice is missing."
        let help =
            isBuiltIn && isLidClosed
            ? "The closed lid switches it off. Open the lid, or choose another microphone in "
                + "System Settings › Sound › Input"
            : "Check the microphone in System Settings › Sound › Input"
        return "\(loss) \(help)"
    }

    /// What stands in its place once the sound is back.
    static func endedMessage(deviceName: String?, seconds: Double) -> String {
        let device = deviceName.map { "“\($0)”" } ?? "The microphone"
        return "\(device) sends sound again. Your voice is missing from \(howLong(seconds))"
    }

    /// "12 seconds", "1 minute", "115 minutes".
    static func howLong(_ seconds: Double) -> String {
        let whole = max(1, Int(seconds.rounded()))
        if whole < 60 { return whole == 1 ? "1 second" : "\(whole) seconds" }
        let minutes = Int((seconds / 60).rounded())
        return minutes == 1 ? "1 minute" : "\(minutes) minutes"
    }
}

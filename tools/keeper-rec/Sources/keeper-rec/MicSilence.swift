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
    /// One that was heard before: a mute switch, a cable that came loose.
    static let afterSound: Double = 8
    /// One that goes through the echo canceller, whose noise suppression may send
    /// exact zeros until somebody speaks, and between two sentences.
    static let cancelled: Double = 20
    /// The longest that is ever waited, whatever was learned (`learned`).
    static let longest: Double = 300
    /// How often it is said again while it lasts and nobody says that they know.
    static let again: Double = 120
    /// How long sound has to go on before the microphone counts as heard. A click
    /// is no voice: it ends no alarm, and takes back no word of the person's.
    static let heard: Double = 0.5

    /// How long zeros may go on before they are said. `learned` is what the
    /// microphone has shown of itself.
    static func patience(
        wasHeard: Bool, isBluetooth: Bool, isOff: Bool, isCancelled: Bool, learned: Double = 0
    ) -> Double {
        if isOff { return switchedOff }
        let usual =
            isCancelled
            ? cancelled
            : wasHeard ? afterSound : isBluetooth ? fromTheStartBluetooth : fromTheStart
        return max(usual, learned)
    }

    /// What the recording loses.
    enum Loss: Equatable {
        /// The person's voice; the computer is heard.
        case voice
        /// Any sound at all.
        case everything
    }

    /// What there is to say.
    enum Said: Equatable {
        /// Silent, and the person has to hear of it: for the first time, or again.
        case raised(Loss)
        /// It goes on, and what was said of it no longer holds. To be shown, and
        /// nobody is interrupted by it.
        case changed(Loss, isQuiet: Bool)
        /// Sound again, after so many seconds.
        case ended(seconds: Double)
    }

    /// A silence the person was told of. It outlives a change of the microphone:
    /// their voice is still missing.
    private struct Standing {
        let began: Double
        var lastSaid: Double
        var loss: Loss
        /// Whether its end shows what the microphone is like (`learned`). Not where
        /// the lid was closed, nor where another microphone took over.
        var teaches: Bool
        var isQuiet = false
    }

    /// When the unbroken run of zeros that still goes on began.
    private(set) var since: Double?
    private var standing: Standing?
    /// When the run of sound that goes on began, and its last buffer.
    private var soundSince: Double?
    private var lastSound: Double?
    /// Whether the microphone in use has been heard yet, and what it is.
    private var wasHeard = false
    private var isBluetooth = false
    /// Twice the longest silence of this microphone that ended by itself: a noise
    /// gate, or a person who mutes themselves while others speak. It is waited
    /// for that long, so that nobody is called at every pause of theirs.
    private var learned: Double = 0
    /// Whether the lid had switched it off, and when that was looked at.
    private var isOff = false
    private var lookedAtLid: Double?

    /// When the silence that is said now began.
    var began: Double? { standing?.began }

    /// Another microphone feeds the session from here on.
    mutating func opened(isBluetooth: Bool) {
        since = nil
        soundSince = nil
        lastSound = nil
        wasHeard = false
        learned = 0
        isOff = false
        lookedAtLid = nil
        standing?.teaches = false
        self.isBluetooth = isBluetooth
    }

    /// One buffer at `now`. Nothing is said before the host knows that the session
    /// runs (`mayWarn`): it takes no warning earlier. `lastComputerSound` is when
    /// the computer last gave a sound, and `isLidClosed` whether that has switched
    /// this microphone off, asked only while zeros come and nothing was said yet.
    mutating func hear(
        isSilent: Bool, now: Double, mayWarn: Bool, isCancelled: Bool,
        lastComputerSound: Double? = nil, isLidClosed: () -> Bool = { false }
    ) -> Said? {
        guard isSilent else { return hearSound(now: now) }
        let from = since ?? now
        since = from
        if standing != nil {
            return mayWarn ? goOn(now: now, lastComputerSound: lastComputerSound) : nil
        }
        let lasted = now - from
        if lasted >= Self.switchedOff, now - (lookedAtLid ?? -.infinity) >= Self.switchedOff {
            lookedAtLid = now
            isOff = isLidClosed()
        }
        let patience = Self.patience(
            wasHeard: wasHeard, isBluetooth: isBluetooth, isOff: isOff, isCancelled: isCancelled,
            learned: learned)
        guard mayWarn, lasted >= patience else { return nil }
        let loss = Self.loss(since: from, lastComputerSound: lastComputerSound)
        standing = Standing(began: from, lastSaid: now, loss: loss, teaches: !isOff)
        return .raised(loss)
    }

    /// The silence the person was told of goes on.
    private mutating func goOn(now: Double, lastComputerSound: Double?) -> Said? {
        guard var told = standing else { return nil }
        defer { standing = told }
        if !told.isQuiet, now - told.lastSaid >= Self.again {
            told.loss = Self.loss(since: told.lastSaid, lastComputerSound: lastComputerSound)
            told.lastSaid = now
            return .raised(told.loss)
        }
        // The computer plays after all: only the voice is missing.
        if told.loss == .everything, let sound = lastComputerSound, sound >= told.lastSaid {
            told.loss = .voice
            return .changed(.voice, isQuiet: told.isQuiet)
        }
        return nil
    }

    private mutating func hearSound(now: Double) -> Said? {
        since = nil
        if let last = lastSound, now - last > Self.heard { soundSince = nil }
        let from = soundSince ?? now
        soundSince = from
        lastSound = now
        guard now - from >= Self.heard else { return nil }
        wasHeard = true
        isOff = false
        guard let told = standing else { return nil }
        standing = nil
        let seconds = from - told.began
        if told.teaches { learned = min(Self.longest, max(learned, 2 * seconds)) }
        return .ended(seconds: seconds)
    }

    /// The person knows, and goes on without the microphone. Until it is heard
    /// again. What the host shows of it is said back: it may have been told of the
    /// silence once more while the person pressed.
    mutating func quiet() -> Said? {
        guard var told = standing else { return nil }
        told.isQuiet = true
        standing = told
        return .changed(told.loss, isQuiet: true)
    }

    // MARK: - what is said

    /// The wire code for a silent microphone while the computer is heard.
    static let code = MicHealth.silentCode
    /// The wire code for a recording without any sound: the microphone sends
    /// zeros, and the computer has played nothing since either.
    static let nothingHeardCode = "nothingHeard"

    static func code(of loss: Loss) -> String {
        loss == .everything ? nothingHeardCode : code
    }

    /// What is lost from `since` on. A computer that nobody listens to
    /// (`lastComputerSound` stays `nil`) is not in the recording either.
    static func loss(since: Double, lastComputerSound: Double?) -> Loss {
        guard let lastComputerSound, lastComputerSound >= since else { return .everything }
        return .voice
    }

    /// The sentence of the alarm. Names the device when it is known, and the lid,
    /// because nobody thinks of it. A session keeps the microphone it opened, so
    /// the help is never to choose another one while it runs.
    static func message(
        deviceName: String?, isOff: Bool, loss: Loss, isComputerRecorded: Bool
    ) -> String {
        let device = deviceName.map { "“\($0)”" } ?? "The microphone"
        let lost =
            switch loss {
            case .voice: "\(device) sends no sound: your voice is missing."
            case .everything where isComputerRecorded:
                "\(device) sends no sound and the computer plays none: "
                    + "only silence is being recorded."
            case .everything: "\(device) sends no sound: only silence is being recorded."
            }
        let help =
            isOff
            ? "The closed lid switches it off. Open the lid, or stop and start again with "
                + "another microphone"
            : "Look in System Settings › Sound › Input whether it is muted, or stop and start "
                + "again with another microphone"
        return "\(lost) \(help)"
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

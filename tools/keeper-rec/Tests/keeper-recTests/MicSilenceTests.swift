// SPDX-License-Identifier: Apache-2.0
//
// The rule of the alarm over a silent microphone (MicSilence.swift), without
// capture hardware. `src-tauri/crates/keeper-recorder/src/silence.rs` holds the
// same cases for the recorder on Linux.

import AVFoundation
import XCTest

@testable import keeper_rec

final class MicSilenceTests: XCTestCase {
    /// The seconds in which something is said, with a buffer of zeros each half second.
    private func raised(
        _ alarm: inout MicSilence, from: Double, to: Double, isCancelled: Bool = false,
        isLidClosed: Bool = false
    ) -> [Double] {
        stride(from: from, to: to, by: 0.5).filter {
            let said = alarm.hear(
                isSilent: true, now: $0, mayWarn: true, isCancelled: isCancelled,
                isLidClosed: { isLidClosed })
            if case .raised = said { return true }
            return false
        }
    }

    /// Half a second of sound, with a buffer each tenth: what its last one says.
    private func sound(_ alarm: inout MicSilence, at now: Double) -> MicSilence.Said? {
        let said = (0...5).compactMap { tenth in
            alarm.hear(
                isSilent: false, now: now + Double(tenth) / 8, mayWarn: true, isCancelled: false)
        }
        XCTAssertLessThanOrEqual(said.count, 1)
        return said.first
    }

    private func opened(isBluetooth: Bool = false) -> MicSilence {
        var alarm = MicSilence()
        alarm.opened(isBluetooth: isBluetooth)
        return alarm
    }

    // MARK: - when

    func testAMicrophoneThatNeverSpokeIsSaidAfterThreeSecondsAndEveryTwoMinutes() {
        var alarm = opened()
        XCTAssertEqual(raised(&alarm, from: 100, to: 400), [103, 223, 343])
        XCTAssertEqual(alarm.began, 100)
    }

    func testBluetoothMaySendZerosWhileItConnects() {
        var alarm = opened(isBluetooth: true)
        XCTAssertEqual(raised(&alarm, from: 0, to: 5.5), [])
        XCTAssertNil(sound(&alarm, at: 5.5), "nothing was said, so nothing is over")

        alarm.opened(isBluetooth: true)
        XCTAssertEqual(raised(&alarm, from: 10, to: 20), [16])
    }

    func testOneThatWasHeardIsWaitedForLonger() {
        var alarm = opened()
        XCTAssertNil(sound(&alarm, at: 0))
        XCTAssertEqual(raised(&alarm, from: 1, to: 20), [9])
    }

    func testAClickAsItOpensIsNotHavingBeenHeard() {
        var alarm = opened()
        XCTAssertNil(alarm.hear(isSilent: false, now: 0, mayWarn: true, isCancelled: false))
        XCTAssertEqual(raised(&alarm, from: 0.5, to: 10), [3.5])
    }

    func testTheEchoCancellerMayBeSilentUntilSomebodySpeaksAndBetweenTwoSentences() {
        var alarm = opened()
        XCTAssertEqual(raised(&alarm, from: 0, to: 19.5, isCancelled: true), [])
        XCTAssertNil(sound(&alarm, at: 19.5))
        XCTAssertEqual(raised(&alarm, from: 21, to: 50, isCancelled: true), [41])
    }

    func testNothingIsSaidBeforeTheRecordingRunsAndThenAtOnce() {
        var alarm = opened()
        for now in [0, 5] {
            XCTAssertNil(
                alarm.hear(isSilent: true, now: Double(now), mayWarn: false, isCancelled: false))
        }
        XCTAssertEqual(
            alarm.hear(isSilent: true, now: 5.5, mayWarn: true, isCancelled: false),
            .raised(.everything))
    }

    func testTheLaptopsOwnMicrophoneUnderAClosedLidIsSaidAtOnce() {
        var alarm = opened()
        XCTAssertEqual(raised(&alarm, from: 0, to: 10, isLidClosed: true), [0.5])
        // The lid is opened: it is heard, and is a microphone like any other. How long the
        // lid was closed teaches nothing of it.
        XCTAssertEqual(sound(&alarm, at: 10), .ended(seconds: 10))
        XCTAssertEqual(raised(&alarm, from: 11, to: 30), [19])
    }

    func testALidClosedInTheMiddleIsSaidAtOnceToo() {
        var alarm = opened()
        XCTAssertNil(sound(&alarm, at: 0))
        XCTAssertEqual(
            raised(&alarm, from: 60, to: 70, isCancelled: true, isLidClosed: true), [60.5])
    }

    func testTheLidIsLookedAtOnlyWhileZerosComeAndNothingWasSaid() {
        var alarm = opened()
        var looks = 0
        for tick in 0..<1_000 {
            _ = alarm.hear(
                isSilent: true, now: Double(tick) / 100, mayWarn: true, isCancelled: false,
                isLidClosed: {
                    looks += 1
                    return false
                })
        }
        XCTAssertEqual(looks, 6, "each half second until the alarm at three")
    }

    // MARK: - when no more

    func testSoundEndsItAndAnotherSilenceIsNews() {
        var alarm = opened()
        XCTAssertEqual(raised(&alarm, from: 0, to: 4), [3])
        XCTAssertEqual(sound(&alarm, at: 4), .ended(seconds: 4))
        XCTAssertNil(sound(&alarm, at: 5))
        XCTAssertEqual(raised(&alarm, from: 20, to: 30), [28])
    }

    func testAClickEndsNothing() {
        var alarm = opened()
        XCTAssertEqual(raised(&alarm, from: 0, to: 10), [3])
        XCTAssertNotNil(alarm.quiet())
        XCTAssertNil(alarm.hear(isSilent: false, now: 60, mayWarn: true, isCancelled: false))
        XCTAssertEqual(raised(&alarm, from: 60.5, to: 900), [])
        XCTAssertEqual(alarm.began, 0)
    }

    func testAPersonWhoKnowsHearsNoMoreOfThatSilence() {
        var alarm = opened()
        XCTAssertEqual(raised(&alarm, from: 0, to: 10), [3])
        XCTAssertEqual(alarm.quiet(), .changed(.everything, isQuiet: true))
        XCTAssertEqual(raised(&alarm, from: 10, to: 900), [])
        XCTAssertNotNil(sound(&alarm, at: 900))
        XCTAssertNil(alarm.quiet(), "there is nothing to know of")
    }

    func testAMicrophoneThatFallsSilentBetweenWordsIsLearned() {
        // Somebody listens, and says a word each minute into a microphone with a noise gate.
        var alarm = opened()
        XCTAssertNil(sound(&alarm, at: 0))
        var said: [Double] = []
        for minute in 0..<10 {
            let from = Double(minute * 60) + 1
            said += raised(&alarm, from: from, to: from + 59, isCancelled: true)
            _ = sound(&alarm, at: from + 59)
        }
        XCTAssertEqual(said, [21, 81], "and no more: the first may have been a loss")
        // One that goes on for longer than any before it is news.
        XCTAssertEqual(raised(&alarm, from: 601, to: 800, isCancelled: true).count, 1)
        // Another microphone has shown nothing of itself.
        alarm.opened(isBluetooth: false)
        XCTAssertNotNil(sound(&alarm, at: 800))
        XCTAssertEqual(raised(&alarm, from: 801, to: 820), [809])
    }

    func testOneWordOfThePersonIsEnoughToLearnFrom() {
        var alarm = opened()
        XCTAssertNil(sound(&alarm, at: 0))
        XCTAssertEqual(raised(&alarm, from: 1, to: 60, isCancelled: true), [21])
        XCTAssertNotNil(alarm.quiet())
        XCTAssertNotNil(sound(&alarm, at: 60))
        XCTAssertEqual(raised(&alarm, from: 61, to: 119, isCancelled: true), [])
    }

    func testNobodyIsKeptWaitingForLongerThanTwoMinutes() {
        var alarm = opened()
        XCTAssertEqual(raised(&alarm, from: 0, to: 100), [3])
        XCTAssertNotNil(alarm.quiet())
        XCTAssertNotNil(sound(&alarm, at: 3_600))
        XCTAssertEqual(raised(&alarm, from: 3_601, to: 3_800), [3_721])
    }

    func testALossThatThePersonMendedTeachesNothing() {
        // Muted from the start, they hear of it, unmute, and lose it again much later.
        var alarm = opened()
        XCTAssertEqual(raised(&alarm, from: 0, to: 150), [3, 123])
        XCTAssertNotNil(sound(&alarm, at: 150))
        XCTAssertEqual(raised(&alarm, from: 2_400, to: 2_420), [2_408])
    }

    func testSingleWordsAddUp() {
        var alarm = opened()
        XCTAssertEqual(raised(&alarm, from: 0, to: 10), [3])
        var ended: Double?
        for tenth in 0..<100 where ended == nil {
            let now = 10 + Double(tenth) / 10
            let said = alarm.hear(
                isSilent: tenth % 10 >= 4, now: now, mayWarn: true, isCancelled: false)
            if case .ended = said { ended = now }
        }
        XCTAssertLessThan(try XCTUnwrap(ended), 13, "four tenths of each second are a voice")
    }

    func testTheSilentTimeCountsFromItsFirstZeroAndWhatNobodyWasToldOf() {
        var alarm = opened()
        XCTAssertEqual(raised(&alarm, from: 0, to: 150), [3, 123])
        XCTAssertEqual(alarm.silentSoFar(now: 150), 150)
        XCTAssertNotNil(alarm.quiet())
        XCTAssertNotNil(sound(&alarm, at: 150))
        XCTAssertEqual(alarm.silentSoFar(now: 1_000), 150)
        // It is waited for now, and stops before anybody is told.
        XCTAssertEqual(raised(&alarm, from: 1_000, to: 1_090.5), [])
        XCTAssertEqual(alarm.silentSoFar(now: 1_090), 240)
        XCTAssertNil(sound(&alarm, at: 1_090))
        XCTAssertEqual(alarm.silentSoFar(now: 2_000), 240)
        // A pause in somebody's speech is no loss.
        XCTAssertEqual(raised(&alarm, from: 2_000, to: 2_019), [])
        XCTAssertEqual(alarm.silentSoFar(now: 2_019), 240)
    }

    func testNobodyCanKnowOfASilenceThatWasNotSaid() {
        var alarm = opened()
        XCTAssertNil(alarm.quiet())
        XCTAssertEqual(raised(&alarm, from: 0, to: 10), [3])
    }

    func testAnotherSilentMicrophoneIsTheSameLoss() {
        // The fallback sends zeros too: the person's voice has been missing since the first.
        var alarm = opened()
        XCTAssertEqual(raised(&alarm, from: 0, to: 10), [3])
        alarm.opened(isBluetooth: true)
        XCTAssertEqual(raised(&alarm, from: 10, to: 130), [123])
        XCTAssertEqual(sound(&alarm, at: 130), .ended(seconds: 130))
    }

    // MARK: - what

    /// What is said at `now`, of zeros, where the computer last gave a sound at `computer`.
    private func said(
        _ alarm: inout MicSilence, at now: Double, computer: Double?
    ) -> MicSilence.Said? {
        alarm.hear(
            isSilent: true, now: now, mayWarn: true, isCancelled: false,
            lastComputerSound: computer)
    }

    func testWhatIsLostIsSaidAsItIsNow() {
        var alarm = opened()
        XCTAssertNil(said(&alarm, at: 0, computer: nil))
        XCTAssertEqual(said(&alarm, at: 3, computer: nil), .raised(.everything))
        // The meeting begins: only the voice is missing. Nobody is called for that.
        XCTAssertEqual(said(&alarm, at: 9, computer: 9), .changed(.voice, isQuiet: false))
        XCTAssertNil(said(&alarm, at: 10, computer: 10))
        XCTAssertEqual(said(&alarm, at: 123, computer: 120), .raised(.voice))
        // It is over, and nobody speaks any more.
        XCTAssertEqual(said(&alarm, at: 243, computer: 122), .raised(.everything))
    }

    func testAPersonWhoKnowsIsShownWhatIsTrueWithoutACall() {
        var alarm = opened()
        XCTAssertNil(said(&alarm, at: 0, computer: nil))
        XCTAssertEqual(said(&alarm, at: 3, computer: nil), .raised(.everything))
        XCTAssertNotNil(alarm.quiet())
        XCTAssertNil(said(&alarm, at: 5, computer: nil))
        XCTAssertEqual(said(&alarm, at: 9, computer: 9), .changed(.voice, isQuiet: true))
        XCTAssertNil(said(&alarm, at: 900, computer: 10))
    }

    func testTheMessageClaimsNoMoreThanWasListenedTo() {
        func message(_ loss: MicSilence.Loss, isOff: Bool = false, computer: Bool = true) -> String {
            MicSilence.message(
                deviceName: "Mic", isOff: isOff, loss: loss, isComputerRecorded: computer)
        }
        XCTAssertTrue(message(.voice).hasPrefix("“Mic” sends no sound: your voice is missing."))
        XCTAssertTrue(message(.everything).contains("the computer plays none"))
        XCTAssertFalse(message(.everything, computer: false).contains("computer"))
        XCTAssertTrue(message(.voice, isOff: true).contains("Open the lid"))
        XCTAssertFalse(message(.voice).contains("lid"))
        for isOff in [true, false] {
            // The session keeps the microphone it opened.
            XCTAssertTrue(message(.voice, isOff: isOff).contains("stop and start again with"))
        }
    }

    func testHowLongIsSaidAsAPersonWould() {
        XCTAssertEqual(MicSilence.howLong(0.4), "1 second")
        XCTAssertEqual(MicSilence.howLong(12.2), "12 seconds")
        XCTAssertEqual(MicSilence.howLong(61), "1 minute")
        XCTAssertEqual(MicSilence.howLong(6893), "115 minutes")
    }

    // MARK: - the lid, and the sound

    func testAHeadsetInTheJackIsNotTheLaptopsOwnMicrophone() {
        let inner = Lid.internalMicrophone
        let headset = Lid.externalMicrophone
        XCTAssertEqual(inner, 0x696D_6963)
        XCTAssertTrue(Lid.switchesOff(uniqueID: "AppleHDAEngineInput:1", source: inner))
        XCTAssertFalse(Lid.switchesOff(uniqueID: "AppleHDAEngineInput:1", source: headset))
        XCTAssertTrue(Lid.switchesOff(uniqueID: "BuiltInMicrophoneDevice", source: nil))
        XCTAssertFalse(Lid.switchesOff(uniqueID: "BuiltInHeadphoneInputDevice", source: nil))
    }

    /// This Mac's own: reads what the system says of its inputs, and opens none.
    func testTheMicrophoneOfThisLaptopIsKnownForOne() throws {
        let builtIn = AVCaptureDevice.DiscoverySession(
            deviceTypes: [.builtInMicrophone], mediaType: .audio, position: .unspecified
        ).devices.filter {
            UInt32(bitPattern: $0.transportType) == kAudioDeviceTransportTypeBuiltIn
        }
        for device in builtIn {
            let source = Lid.source(ofInput: device.uniqueID)
            print("built-in input \(device.uniqueID), source \(source.map { String($0, radix: 16) } ?? "none")")
        }
        try XCTSkipIf(builtIn.isEmpty, "this Mac has no built-in input")
        XCTAssertTrue(builtIn.contains { $0.isLaptopsOwn })
    }

    func testTheSystemStillHasTheSoundOfTheAlarm() {
        XCTAssertTrue(FileManager.default.fileExists(atPath: AlarmSound.file.path))
    }
}

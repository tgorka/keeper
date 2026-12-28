// SPDX-License-Identifier: Apache-2.0
//
// The rule of the alarm over a silent microphone (MicSilence.swift), without
// capture hardware. `src-tauri/crates/keeper-recorder/src/silence.rs` holds the
// same cases for the recorder on Linux.

import XCTest

@testable import keeper_rec

final class MicSilenceTests: XCTestCase {
    /// The seconds in which something is said, with a buffer of zeros each half second.
    private func raised(
        _ alarm: inout MicSilence, from: Double, to: Double, isCancelled: Bool = false
    ) -> [Double] {
        stride(from: from, to: to, by: 0.5).filter {
            alarm.hear(isSilent: true, now: $0, mayWarn: true, isCancelled: isCancelled) == .raised
        }
    }

    private func sound(_ alarm: inout MicSilence, at now: Double) -> MicSilence.Said? {
        alarm.hear(isSilent: false, now: now, mayWarn: true, isCancelled: false)
    }

    // MARK: - when

    func testAMicrophoneThatNeverSpokeIsSaidAfterThreeSecondsAndEveryTwoMinutes() {
        var alarm = MicSilence()
        alarm.opened(isBluetooth: false)
        XCTAssertEqual(raised(&alarm, from: 100, to: 400), [103, 223, 343])
        XCTAssertEqual(alarm.began, 100)
    }

    func testBluetoothMaySendZerosWhileItConnects() {
        var alarm = MicSilence()
        alarm.opened(isBluetooth: true)
        XCTAssertEqual(raised(&alarm, from: 0, to: 5.5), [])
        XCTAssertNil(sound(&alarm, at: 5.5), "nothing was said, so nothing is over")

        alarm.opened(isBluetooth: true)
        XCTAssertEqual(raised(&alarm, from: 10, to: 20), [16])
    }

    func testOneThatWasHeardIsWaitedForLonger() {
        var alarm = MicSilence()
        alarm.opened(isBluetooth: false)
        XCTAssertNil(sound(&alarm, at: 0))
        XCTAssertEqual(raised(&alarm, from: 1, to: 20), [9])
    }

    func testTheEchoCancellerMayBeSilentBetweenTwoSentences() {
        var alarm = MicSilence()
        alarm.opened(isBluetooth: false)
        XCTAssertNil(sound(&alarm, at: 0))
        XCTAssertEqual(raised(&alarm, from: 1, to: 30, isCancelled: true), [21])
    }

    func testNothingIsSaidBeforeTheRecordingRunsAndThenAtOnce() {
        var alarm = MicSilence()
        alarm.opened(isBluetooth: false)
        XCTAssertNil(alarm.hear(isSilent: true, now: 0, mayWarn: false, isCancelled: false))
        XCTAssertNil(alarm.hear(isSilent: true, now: 5, mayWarn: false, isCancelled: false))
        XCTAssertEqual(
            alarm.hear(isSilent: true, now: 5.5, mayWarn: true, isCancelled: false), .raised)
    }

    func testTheLaptopsOwnMicrophoneUnderAClosedLidIsSaidAtOnce() {
        var alarm = MicSilence()
        alarm.opened(isBluetooth: false, isOff: true)
        XCTAssertEqual(raised(&alarm, from: 0, to: 10), [0.5])
        // The lid is opened: it is heard, and is a microphone like any other.
        XCTAssertEqual(sound(&alarm, at: 10), .ended(seconds: 10))
        XCTAssertEqual(raised(&alarm, from: 11, to: 30), [19])
    }

    // MARK: - when no more

    func testTheFirstSoundEndsItAndAnotherSilenceIsNews() {
        var alarm = MicSilence()
        alarm.opened(isBluetooth: false)
        XCTAssertEqual(raised(&alarm, from: 0, to: 10), [3])
        XCTAssertEqual(sound(&alarm, at: 12), .ended(seconds: 12))
        XCTAssertNil(sound(&alarm, at: 12.5))
        XCTAssertEqual(raised(&alarm, from: 20, to: 30), [28])
    }

    func testAPersonWhoKnowsHearsNoMoreOfThatSilence() {
        var alarm = MicSilence()
        alarm.opened(isBluetooth: false)
        XCTAssertEqual(raised(&alarm, from: 0, to: 10), [3])
        alarm.quiet()
        XCTAssertEqual(raised(&alarm, from: 10, to: 900), [])
        XCTAssertNotNil(sound(&alarm, at: 900))
        XCTAssertEqual(raised(&alarm, from: 901, to: 920), [909])
    }

    func testNobodyCanKnowOfASilenceThatWasNotSaid() {
        var alarm = MicSilence()
        alarm.opened(isBluetooth: false)
        alarm.quiet()
        XCTAssertEqual(raised(&alarm, from: 0, to: 10), [3])
    }

    func testAnotherSilentMicrophoneIsTheSameLoss() {
        // The fallback sends zeros too: the person's voice has been missing since the first.
        var alarm = MicSilence()
        alarm.opened(isBluetooth: false)
        XCTAssertEqual(raised(&alarm, from: 0, to: 10), [3])
        alarm.opened(isBluetooth: true)
        XCTAssertEqual(raised(&alarm, from: 10, to: 130), [123])
        XCTAssertEqual(sound(&alarm, at: 130), .ended(seconds: 130))
    }

    // MARK: - what

    func testARecordingWithoutAnySoundSaysSo() {
        XCTAssertTrue(MicSilence.isNothingHeard(began: 10, lastComputerSound: nil))
        XCTAssertTrue(MicSilence.isNothingHeard(began: 10, lastComputerSound: 9))
        XCTAssertFalse(MicSilence.isNothingHeard(began: 10, lastComputerSound: 10.5))
        let message = MicSilence.message(
            deviceName: nil, isBuiltIn: false, isLidClosed: false, isNothingHeard: true)
        XCTAssertTrue(message.contains("this recording is silent"), message)
    }

    func testTheClosedLidIsNamedWhereItIsToBlame() {
        func said(isBuiltIn: Bool, isLidClosed: Bool) -> String {
            MicSilence.message(
                deviceName: "Mic", isBuiltIn: isBuiltIn, isLidClosed: isLidClosed,
                isNothingHeard: false)
        }
        XCTAssertTrue(said(isBuiltIn: true, isLidClosed: true).contains("closed lid"))
        XCTAssertFalse(said(isBuiltIn: true, isLidClosed: false).contains("lid"))
        XCTAssertFalse(said(isBuiltIn: false, isLidClosed: true).contains("lid"))
        XCTAssertTrue(
            said(isBuiltIn: true, isLidClosed: true)
                .hasPrefix("“Mic” sends no sound: your voice is missing."))
    }

    func testHowLongIsSaidAsAPersonWould() {
        XCTAssertEqual(MicSilence.howLong(0.4), "1 second")
        XCTAssertEqual(MicSilence.howLong(12.2), "12 seconds")
        XCTAssertEqual(MicSilence.howLong(61), "1 minute")
        XCTAssertEqual(MicSilence.howLong(6893), "115 minutes")
    }

    // MARK: - the sound

    func testTheSystemStillHasTheSoundOfTheAlarm() {
        XCTAssertTrue(FileManager.default.fileExists(atPath: AlarmSound.file.path))
    }
}

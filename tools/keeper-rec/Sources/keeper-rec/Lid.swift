// SPDX-License-Identifier: Apache-2.0
//
// Whether the laptop's lid is closed: that switches its own microphone off, in
// hardware, and the system goes on offering it as the default input.

import AVFoundation
import CoreAudio
import Foundation
import IOKit

enum Lid {
    /// `false` on a Mac without a lid, and where the system does not say.
    static var isClosed: Bool {
        let power = IOServiceGetMatchingService(
            kIOMainPortDefault, IOServiceMatching("IOPMrootDomain"))
        guard power != 0 else { return false }
        defer { IOObjectRelease(power) }
        let state = IORegistryEntryCreateCFProperty(
            power, "AppleClamshellState" as CFString, kCFAllocatorDefault, 0)
        return state?.takeRetainedValue() as? Bool ?? false
    }

    /// `kIOAudioInputPortSubTypeInternalMicrophone` and `…ExternalMicrophone`, which
    /// IOKit has as macros that Swift does not see.
    static let internalMicrophone = fourCharacters("imic")
    static let externalMicrophone = fourCharacters("emic")

    static func fourCharacters(_ text: String) -> UInt32 {
        text.utf8.reduce(0) { $0 << 8 | UInt32($1) }
    }

    /// Whether a closed lid switches this built-in input off. By what it listens to
    /// where the system says so, else by the name that newer Macs give it. One
    /// that neither names is not asked about: its silence is said all the same.
    static func switchesOff(uniqueID: String, source: UInt32?) -> Bool {
        if source == externalMicrophone { return false }
        return source == internalMicrophone || uniqueID == "BuiltInMicrophoneDevice"
    }

    /// What the input with this id listens to (`kAudioDevicePropertyDataSource`), if
    /// it says. Reads a property, and opens no microphone.
    static func source(ofInput uniqueID: String) -> UInt32? {
        guard let device = VoiceProcessingMic.deviceID(forUID: uniqueID) else { return nil }
        var address = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyDataSource,
            mScope: kAudioDevicePropertyScopeInput,
            mElement: kAudioObjectPropertyElementMain)
        var source: UInt32 = 0
        var size = UInt32(MemoryLayout<UInt32>.size)
        let status = AudioObjectGetPropertyData(device, &address, 0, nil, &size, &source)
        return status == noErr && source != 0 ? source : nil
    }
}

extension AVCaptureDevice {
    /// The microphone in the laptop itself. A headset in the headphone socket is
    /// "built in" to the system as well, and a closed lid does nothing to it: what
    /// the input listens to tells the two apart.
    var isLaptopsOwn: Bool {
        guard UInt32(bitPattern: transportType) == kAudioDeviceTransportTypeBuiltIn else {
            return false
        }
        return Lid.switchesOff(uniqueID: uniqueID, source: Lid.source(ofInput: uniqueID))
    }

    var isBluetooth: Bool {
        let transport = UInt32(bitPattern: transportType)
        return transport == kAudioDeviceTransportTypeBluetooth
            || transport == kAudioDeviceTransportTypeBluetoothLE
    }

    /// Whether this microphone can hear nothing now, whatever is said to it.
    var isSwitchedOffByTheLid: Bool { isLaptopsOwn && Lid.isClosed }
}

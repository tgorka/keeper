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
}

extension AVCaptureDevice {
    /// The laptop's own microphone, not one that is plugged in or worn.
    var isBuiltIn: Bool {
        UInt32(bitPattern: transportType) == kAudioDeviceTransportTypeBuiltIn
    }

    var isBluetooth: Bool {
        let transport = UInt32(bitPattern: transportType)
        return transport == kAudioDeviceTransportTypeBluetooth
            || transport == kAudioDeviceTransportTypeBluetoothLE
    }

    /// Whether this microphone can hear nothing now, whatever is said to it.
    var isSwitchedOffByTheLid: Bool { isBuiltIn && Lid.isClosed }
}

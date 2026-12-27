// SPDX-License-Identifier: AGPL-3.0-or-later
// The AUv3 host: the installed Audio Units listed, one instantiated and rendered for the Rust engine.
import AVFoundation

private let playable: Set<OSType> = [kAudioUnitType_MusicDevice, kAudioUnitType_Effect, kAudioUnitType_MusicEffect, kAudioUnitType_MIDIProcessor]

@_cdecl("oscairn_ios_au_list")
func oscairnAUList(_ out: UnsafeMutablePointer<oscairn_ios_au_component>?, _ capacity: UInt32) -> UInt32 {
    let found = AVAudioUnitComponentManager.shared().components { component, _ in playable.contains(component.audioComponentDescription.componentType) }
    for (i, component) in found.prefix(Int(capacity)).enumerated() {
        let d = component.audioComponentDescription
        out?[i] = oscairn_ios_au_component(type: d.componentType, subtype: d.componentSubType, manufacturer: d.componentManufacturer, version: UInt32(component.version))
    }
    return UInt32(found.count)
}

/// An Audio Unit and what its render needs, set up before the audio thread sees it.
final class OscairnAudioUnit {
    let unit: AUAudioUnit
    let render: AURenderBlock
    /// The block's input for an effect's pull, set just before each render.
    var input: UnsafePointer<AudioBufferList>?
    /// Made once here: a closure made per block would allocate on the audio thread.
    private(set) var pull: AURenderPullInputBlock!

    init(_ unit: AUAudioUnit, rate: Double, frames: UInt32) throws {
        guard rate.isFinite && rate > 0, let format = AVAudioFormat(standardFormatWithSampleRate: rate, channels: 2) else {
            throw NSError(domain: NSOSStatusErrorDomain, code: Int(kAudioUnitErr_FormatNotSupported))
        }
        for bus in [unit.inputBusses, unit.outputBusses] where bus.count > 0 {
            try bus[0].setFormat(format)
        }
        unit.maximumFramesToRender = frames
        try unit.allocateRenderResources()
        self.unit = unit
        self.render = unit.renderBlock
        pull = { [unowned self] _, _, count, _, pulled in
            // The effect's input copied into the buffers it pulls with (Apple's pull convention); none without one.
            guard let input = self.input else { return kAudioUnitErr_NoConnection }
            let from = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: input))
            for (to, source) in zip(UnsafeMutableAudioBufferListPointer(pulled), from) where to.mData != nil && source.mData != nil {
                memcpy(to.mData, source.mData, Int(min(to.mDataByteSize, source.mDataByteSize, count * 4)))
            }
            return noErr
        }
    }

    deinit {
        unit.deallocateRenderResources()
    }
}

@_cdecl("oscairn_ios_au_open")
func oscairnAUOpen(_ component: UnsafePointer<oscairn_ios_au_component>, _ rate: Double, _ frames: UInt32) -> UnsafeMutableRawPointer? {
    let c = component.pointee
    let description = AudioComponentDescription(componentType: c.type, componentSubType: c.subtype, componentManufacturer: c.manufacturer, componentFlags: 0, componentFlagsMask: 0)
    var made: AUAudioUnit?
    let done = DispatchSemaphore(value: 0)
    AUAudioUnit.instantiate(with: description, options: []) { unit, _ in
        made = unit
        done.signal()
    }
    done.wait()
    guard let unit = made, let host = try? OscairnAudioUnit(unit, rate: rate, frames: frames) else { return nil }
    return Unmanaged.passRetained(host).toOpaque()
}

@_cdecl("oscairn_ios_au_render")
func oscairnAURender(_ handle: UnsafeMutableRawPointer, _ frames: UInt32, _ input: UnsafePointer<AudioBufferList>?, _ output: UnsafeMutablePointer<AudioBufferList>, _ sampleTime: Double) -> OSStatus {
    let host = Unmanaged<OscairnAudioUnit>.fromOpaque(handle).takeUnretainedValue()
    host.input = input
    defer { host.input = nil }
    var flags = AudioUnitRenderActionFlags()
    var time = AudioTimeStamp()
    time.mSampleTime = sampleTime
    time.mFlags = .sampleTimeValid
    return host.render(&flags, &time, frames, 0, output, input == nil ? nil : host.pull)
}

@_cdecl("oscairn_ios_au_close")
func oscairnAUClose(_ handle: UnsafeMutableRawPointer) {
    Unmanaged<OscairnAudioUnit>.fromOpaque(handle).release()
}

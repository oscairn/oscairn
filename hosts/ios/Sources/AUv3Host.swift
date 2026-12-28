// SPDX-License-Identifier: AGPL-3.0-or-later
// The AUv3 host: the installed Audio Units listed, one instantiated and rendered for the Rust engine.
import AVFoundation
import COscairnIOS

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

/// clap-wrapper's AUv3 keeps its CLAP plugin's state as data under this key of fullState, saving it there and loading it
/// from there (auv3::CLAP_STATE_KEY in core/control/rust/src/auv3.rs).
private let clapStateKey = "clapState"

@_cdecl("oscairn_ios_au_set_clap_state")
func oscairnAUSetClapState(_ handle: UnsafeMutableRawPointer, _ data: UnsafePointer<UInt8>?, _ size: UInt64) -> Bool {
    let unit = Unmanaged<OscairnAudioUnit>.fromOpaque(handle).takeUnretainedValue().unit
    // Only a unit that already keeps a CLAP state as data takes one: any other gets no key it does not know.
    guard let data, size > 0, size <= UInt64(Int.max), var state = unit.fullState, state[clapStateKey] is Data else { return false }
    state[clapStateKey] = Data(bytes: data, count: Int(size))
    unit.fullState = state
    return true
}

@_cdecl("oscairn_ios_au_clap_state")
func oscairnAUClapState(_ handle: UnsafeMutableRawPointer, _ out: UnsafeMutablePointer<UInt8>?, _ capacity: UInt64) -> Int64 {
    let unit = Unmanaged<OscairnAudioUnit>.fromOpaque(handle).takeUnretainedValue().unit
    guard let state = unit.fullState?[clapStateKey] as? Data else { return -1 }
    if let out, UInt64(state.count) <= capacity {
        state.copyBytes(to: out, count: state.count)
    }
    return Int64(state.count)
}

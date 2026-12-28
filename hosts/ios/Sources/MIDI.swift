// SPDX-License-Identifier: AGPL-3.0-or-later
// CoreMIDI: every source's MIDI 1.0 universal packets handed to the Rust side as they come.
import COscairnIOS
import CoreMIDI

final class OscairnMIDI {
    private var client = MIDIClientRef()
    private var port = MIDIPortRef()

    init?() {
        guard MIDIClientCreateWithBlock("Oscairn" as CFString, &client, nil) == noErr else { return nil }
        let status = MIDIInputPortCreateWithProtocol(client, "Oscairn In" as CFString, ._1_0, &port) { list, _ in
            for packet in list.unsafeSequence() {
                let count = min(Int(packet.pointee.wordCount), 64) // a packet holds at most 64 words
                withUnsafeBytes(of: packet.pointee.words) { words in
                    oscairn_ios_midi(words.baseAddress!.assumingMemoryBound(to: UInt32.self), UInt32(count), packet.pointee.timeStamp)
                }
            }
        }
        guard status == noErr else { return nil }
        connectSources()
    }

    /// Every source there is now; called again when the system says the setup changed.
    func connectSources() {
        for i in 0..<MIDIGetNumberOfSources() {
            MIDIPortConnectSource(port, MIDIGetSource(i), nil)
        }
    }

    deinit {
        MIDIPortDispose(port)
        MIDIClientDispose(client)
    }
}

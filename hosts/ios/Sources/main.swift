// SPDX-License-Identifier: AGPL-3.0-or-later
// The app starts here: its audio session and MIDI, then the Rust UI and engine, which keep the main thread.
import Foundation

let audio = (try? OscairnAudioSession.start(input: false)) ?? (rate: OscairnAudioSession.rate, block: OscairnAudioSession.block)
let midi = OscairnMIDI()
oscairn_ios_main(audio.rate, audio.block)

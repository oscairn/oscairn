// SPDX-License-Identifier: AGPL-3.0-or-later
// The app starts here: its audio session, the Rust started at the rate and block the session gave, then MIDI. No UI is
// linked yet (docs/ios.md), so the main thread runs its run loop.
import COscairnIOS
import Foundation

let audio = (try? OscairnAudioSession.start(input: false)) ?? (rate: OscairnAudioSession.rate, block: OscairnAudioSession.block)
guard oscairn_ios_start(audio.rate, audio.block) else { exit(1) }
let midi = OscairnMIDI()
RunLoop.main.run()

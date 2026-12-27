// SPDX-License-Identifier: AGPL-3.0-or-later
// The app's audio session: low latency at 48 kHz, with the input only when something records or processes it.
import AVFoundation

enum OscairnAudioSession {
    static let rate = 48_000.0
    static let block: UInt32 = 256

    /// The session active, as close to 48 kHz and 256 frames as the hardware allows: what it gave.
    static func start(input: Bool) throws -> (rate: Double, block: UInt32) {
        let session = AVAudioSession.sharedInstance()
        if input {
            try session.setCategory(.playAndRecord, mode: .measurement, options: [.defaultToSpeaker])
        } else {
            try session.setCategory(.playback, mode: .default)
        }
        try session.setPreferredSampleRate(rate)
        try session.setPreferredIOBufferDuration(Double(block) / rate)
        try session.setActive(true)
        let frames = (session.ioBufferDuration * session.sampleRate).rounded()
        return (session.sampleRate, UInt32(max(16, min(8192, frames))))
    }
}

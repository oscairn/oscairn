// SPDX-License-Identifier: MIT
//! The SDK's example effect: a stereo gain, its level smoothed per sample, asleep while its input is silent. Its
//! screen is a layout file (Layouts/gain.json), bound to the Gain parameter by its module path.
use oscairn_plugin::sys::oscairn_role::OSCAIRN_ROLE_MIX;
use oscairn_plugin::{AudioPort, Block, Descriptor, Host, Param, Plugin, Status};

const GAIN: u32 = 1;

pub struct Gain {
    current: f32, // the level now, linear, gliding toward the parameter's
    step: f32,    // how far it glides each sample
}

fn linear(db: f64) -> f32 {
    10f64.powf(db / 20.0) as f32
}

impl Plugin for Gain {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: c"org.oscairn.example.gain",
        name: c"Example Gain",
        vendor: c"Oscairn",
        description: c"The Rust SDK's example effect",
        features: &[c"audio-effect", c"utility", c"stereo"],
        ..Descriptor::DEFAULT
    };
    const PARAMS: &'static [Param] = &[Param::new(GAIN, "Gain", -60.0, 12.0, -6.0).module("Output").unit("dB").role(OSCAIRN_ROLE_MIX).priority(1)];
    const AUDIO_INPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];

    // Past the SDK's default 768 kHz: Steinberg's VST3 validator activates at 1,234,567.8 Hz, and nothing here is sized
    // by the rate.
    fn accepts_rate(rate: f64) -> bool {
        (1.0..=2_000_000.0).contains(&rate)
    }

    fn new(_host: Host) -> Self {
        Gain { current: 1.0, step: 0.0 }
    }

    fn activate(&mut self, rate: f64, _max_frames: u32) {
        self.step = (1.0 / (0.005 * rate)) as f32; // 5 ms from silence to full scale
        self.current = 1.0; // as a fresh instance starts
    }

    fn reset(&mut self) {
        self.current = 1.0;
    }

    fn render(&mut self, block: &mut Block) {
        let target = linear(block.param(GAIN));
        let (mut current, step) = (self.current, self.step);
        // The input is already in the outputs: the gain works in place.
        let Some([left, right]) = block.outputs::<2>(0) else { return };
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            current += (target - current).clamp(-step, step);
            *l *= current;
            *r *= current;
        }
        self.current = current;
    }

    fn status(&self, input_silent: bool) -> Status {
        if input_silent {
            Status::Sleep
        } else {
            Status::Continue
        }
    }
}

oscairn_plugin::entry!(Gain);

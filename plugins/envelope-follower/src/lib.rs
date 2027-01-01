// SPDX-License-Identifier: AGPL-3.0-or-later
//! Oscairn Envelope Follower (#16): how loud the sound through it is, set on what the user mapped its lane to (RFC 0002), a
//! parameter or a control (RFC 0011). The sound passes unchanged, so it sits anywhere in a chain or at the end of a wire.
//! plugins/README.md says what each parameter does.
//!
//! The rules follow a MODX's followers as measured: a rectifier and one pole, with one time constant rising and another
//! falling, then the level in decibels, 96 of them from 0 to 1.
use oscairn_plugin::clap_sys::plugin_features::{CLAP_PLUGIN_FEATURE_ANALYZER, CLAP_PLUGIN_FEATURE_AUDIO_EFFECT, CLAP_PLUGIN_FEATURE_STEREO};
use oscairn_plugin::{AudioPort, Block, Descriptor, Event, Host, Lane, Note, Param, Plugin, Status, TargetMode};

pub const GAIN: u32 = 1;
pub const ATTACK: u32 = 2;
pub const RELEASE: u32 = 3;

/// The level that is 0 on the lane, and how many decibels above it are 1.
pub const FLOOR_DB: f64 = -76.0;
pub const RANGE_DB: f64 = 96.0;
/// Samples between two points on the lane.
pub const SPACING: u32 = 32;
/// Past 1 on the lane at any Gain; a wild sample is no louder, so the follower always comes back.
const LOUDEST: f64 = 1000.0;
/// 0 on the lane at any Gain.
const SILENCE: f64 = 1e-6;

pub struct Follower {
    level: f64,        // the rectified sound after the one pole
    wait: u32,         // samples to the next point
    sent: Option<f64>, // the lane's last value
}

impl Follower {
    const RESTING: Follower = Follower { level: 0.0, wait: 0, sent: None };

    fn point(&mut self, block: &mut Block, at: u32) {
        self.wait = SPACING;
        // At a level of 0 the logarithm is -infinity, and the value 0.
        let value = ((20.0 * self.level.log10() + block.param(GAIN) - FLOOR_DB) / RANGE_DB).clamp(0.0, 1.0);
        if self.sent != Some(value) && block.param_target(0, TargetMode::Set, value, Note::ANY, at) {
            self.sent = Some(value);
        }
    }
}

impl Plugin for Follower {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: c"org.oscairn.envelope-follower",
        name: c"Oscairn Envelope Follower",
        vendor: c"Oscairn",
        version: c"0.1.3",
        description: c"How loud a sound is, for parameters and controls",
        features: &[CLAP_PLUGIN_FEATURE_AUDIO_EFFECT, CLAP_PLUGIN_FEATURE_ANALYZER, CLAP_PLUGIN_FEATURE_STEREO],
        ..Descriptor::DEFAULT
    };
    const PARAMS: &'static [Param] = &[
        Param::new(GAIN, "Gain", -24.0, 24.0, 0.0).unit("dB").module("Follower").priority(1),
        Param::new(ATTACK, "Attack", 1.0, 40.0, 26.0).unit("ms").module("Follower").priority(2),
        Param::new(RELEASE, "Release", 10.0, 680.0, 75.0).unit("ms").module("Follower").priority(3),
    ];
    const AUDIO_INPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const LANES: &'static [Lane] = &[Lane { lane: 0, name: "Envelope" }];

    fn new(_: Host) -> Self {
        Follower::RESTING
    }
    fn activate(&mut self, _: f64, _: u32) {
        *self = Follower::RESTING;
    }
    fn reset(&mut self) {
        *self = Follower::RESTING;
    }
    fn event(&mut self, event: &Event, _: &mut Block) {
        if let Event::Param { .. } = event {
            self.wait = 0; // a point here
        }
    }
    fn render(&mut self, block: &mut Block) {
        // What a one pole of so many milliseconds keeps each sample.
        let rate = block.rate();
        let [attack, release] = [ATTACK, RELEASE].map(|id| (-1000.0 / (block.param(id) * rate)).exp());
        let frames = block.frames();
        let mut at = 0;
        while at < frames {
            if self.wait == 0 {
                self.point(block, at as u32);
            }
            let run = (self.wait as usize).min(frames - at);
            // The input is already in the outputs.
            let Some([left, right]) = block.outputs::<2>(0) else { return };
            for (l, r) in left[at..at + run].iter().zip(&right[at..at + run]) {
                let now = f64::from(l.abs()) + f64::from(r.abs());
                let now = if now.is_finite() { now.min(LOUDEST) } else { 0.0 };
                self.level = now + (self.level - now) * if now > self.level { attack } else { release };
            }
            if self.level < SILENCE {
                self.level = 0.0;
            }
            self.wait -= run as u32;
            at += run;
        }
    }
    fn status(&self, input_silent: bool) -> Status {
        if input_silent && self.level == 0.0 && self.sent.is_none_or(|value| value == 0.0) {
            Status::Sleep
        } else {
            Status::Continue
        }
    }
    fn load(&mut self, _: u32, _: &[u8], _: &oscairn_plugin::Params) -> Result<(), String> {
        *self = Follower::RESTING;
        Ok(())
    }
}

oscairn_plugin::entry!(Follower);

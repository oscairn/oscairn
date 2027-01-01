// SPDX-License-Identifier: MIT
//! The reactive sine example's UI: `oscairn-example-reactive-sine-ui --socket <engine.sock> --node <id> [--theme <theme.json>]`.
slint::include_modules!();
oscairn_elements::bind!(ReactiveSineUi, Focus);

/// Slots 0–2 are the reactive sine's parameters 1–3 (Level, Attack, Release); channel 0 is "level".
const MODULE: oscairn_elements::Module = oscairn_elements::Module { params: &[1, 2, 3], channels: &["level"], inputs: &[] };

fn main() {
    std::process::exit(oscairn_elements::run(ReactiveSineUi::new, MODULE));
}

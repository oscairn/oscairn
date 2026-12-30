//! The gain example's UI: `oscairn-example-gain-ui --socket <engine.sock> --node <id> [--theme <theme.json>]`.
slint::include_modules!();
oscairn_elements::bind!(GainUi);

/// Slot 0 is the gain example's parameter 1 (sdk/rust/examples/gain).
const MODULE: oscairn_elements::Module = oscairn_elements::Module { params: &[1], channels: &[], inputs: &[] };

fn main() {
    std::process::exit(oscairn_elements::run(GainUi::new, MODULE));
}

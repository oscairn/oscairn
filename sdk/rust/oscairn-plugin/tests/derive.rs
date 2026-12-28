// SPDX-License-Identifier: MIT
//! `#[derive(Params)]` (oscairn-plugin-derive): the table it makes is the one written by hand, it reaches the host
//! through a plugin, and `check_params` refuses what it should. What must not compile is in `check_params`'s
//! compile_fail examples.
use oscairn_plugin::clap_sys::ext::params::{CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_HIDDEN};
use oscairn_plugin::sys::oscairn_role::OSCAIRN_ROLE_MIX;
use oscairn_plugin::testing::Harness;
use oscairn_plugin::{check_params, Block, Descriptor, Host, Param, Plugin};
use oscairn_plugin_derive::Params;

#[derive(Params)]
#[repr(u32)]
#[allow(dead_code)] // the variants are named only as ids
enum P {
    /// A doc comment is an attribute too: it is passed over.
    #[param(name = "Gain", min = -60.0, max = 12.0, default = -6.0, module = "Output", unit = "dB", role = OSCAIRN_ROLE_MIX, priority = 1)]
    Gain = 1,
    #[param(min = 0.0, max = 2.0, default = 1.0, labels = &["Sine", "Saw", "Square"], view = (3, 4, 5))]
    Wave = 7,
    #[param(min = 0.0, max = 16.0, default = 4.0, stepped, hidden)]
    Steps = 1000,
}

const HAND: &[Param] = &[
    Param::new(1, "Gain", -60.0, 12.0, -6.0).module("Output").unit("dB").role(OSCAIRN_ROLE_MIX).priority(1),
    Param::new(7, "Wave", 0.0, 2.0, 1.0).labels(&["Sine", "Saw", "Square"]).view(3, 4, 5),
    Param::new(1000, "Steps", 0.0, 16.0, 4.0).stepped().hidden(),
];

#[test]
fn the_derived_table_is_the_hand_written_one() {
    assert_eq!(P::PARAMS.len(), HAND.len());
    for (d, h) in P::PARAMS.iter().zip(HAND) {
        assert_eq!(format!("{d:?}"), format!("{h:?}"));
    }
    assert_eq!(P::PARAMS[2].flags & (CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_HIDDEN), CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_HIDDEN);
}

struct Derived;
impl Plugin for Derived {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"org.oscairn.test.derive", name: c"Derive", ..Descriptor::DEFAULT };
    const PARAMS: &'static [Param] = P::PARAMS;
    fn new(_host: Host) -> Self {
        Derived
    }
    fn render(&mut self, _block: &mut Block) {}
}
oscairn_plugin::entry!(Derived);

#[test]
fn a_plugin_takes_the_derived_table() {
    let h = Harness::new(&clap_entry, c"org.oscairn.test.derive", 48000.0, 64).unwrap();
    assert_eq!(h.param_default(P::Gain as u32), Some(-6.0));
    assert_eq!(h.param_default(P::Wave as u32), Some(1.0));
    assert_eq!(h.param_flags(P::Steps as u32).map(|f| f & CLAP_PARAM_IS_HIDDEN), Some(CLAP_PARAM_IS_HIDDEN));
    assert_eq!(h.param_default(2), None);
}

fn refused(params: &[Param]) -> bool {
    std::panic::catch_unwind(|| check_params(params)).is_err()
}

#[test]
fn check_params_refuses_what_cannot_be_right() {
    let ok = Param::new(1, "A", 0.0, 4.0, 2.0);
    assert!(!refused(&[ok, Param::new(2, "B", 0.0, 4.0, 2.0)]));
    assert!(!refused(&[Param::new(1, "A", 0.0, 0.0, 0.0)]), "one value is a range");
    assert!(refused(&[ok, Param::new(1, "B", 0.0, 4.0, 2.0)]), "equal ids");
    assert!(refused(&[Param::new(1, "", 0.0, 4.0, 2.0)]), "no name");
    assert!(refused(&[Param::new(1, "A", f64::NAN, 4.0, 2.0)]), "min not finite");
    assert!(refused(&[Param::new(1, "A", 0.0, f64::INFINITY, 2.0)]), "max not finite");
    assert!(refused(&[Param::new(1, "A", 0.0, 4.0, f64::NAN)]), "default not finite");
    assert!(refused(&[Param::new(1, "A", 4.0, 0.0, 2.0)]), "min above max");
    assert!(refused(&[Param::new(1, "A", 0.0, 4.0, 5.0)]), "default above max");
    assert!(refused(&[Param::new(1, "A", 0.0, 4.0, -1.0)]), "default below min");
    assert!(refused(&[Param::new(1, "A", 0.0, 4.0, 2.5).stepped()]), "stepped default not whole");
    assert!(refused(&[Param::new(1, "A", 0.5, 4.0, 2.0).stepped()]), "stepped min not whole");
    assert!(!refused(&[Param::new(1, "A", 0.0, 2.0, 0.0).labels(&["a", "b", "c"])]));
    assert!(refused(&[Param::new(1, "A", 0.0, 2.0, 0.0).labels(&["a", "b"])]), "a step without a label");
    assert!(refused(&[Param::new(1, "A", 0.0, 2.0, 0.0).labels(&["a", "b", "c", "d"])]), "a label past max");
}

// SPDX-License-Identifier: AGPL-3.0-or-later
// The iOS app's engines, registered with one call, are found by a scan, load and play where binaries may not load,
// beside a downloaded binary that is refused (#965).
// One test: forbidding binaries is for the rest of the process.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use oscairn_clap_host::discovery::scan;
use oscairn_clap_host::{forbid_dynamic_loading, static_bundles, Instance, BUILT_IN_ONLY};
use oscairn_ios::{register_built_in_engines, BUILT_IN};
use std::path::Path;
use std::time::Duration;

const FRAMES: u32 = 256;

#[test]
fn the_linked_in_engines_register_in_one_call_and_play_where_binaries_cannot_load() {
    forbid_dynamic_loading();
    let plugins = std::env::temp_dir().join(format!("oscairn-ios-engines-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&plugins);
    for (bundle, _) in &BUILT_IN {
        std::fs::create_dir_all(plugins.join(bundle)).unwrap();
    }
    std::fs::write(plugins.join("Downloaded.clap"), b"not a plugin").unwrap();
    let plugins = std::fs::canonicalize(&plugins).unwrap();

    register_built_in_engines(&plugins).unwrap();
    assert_eq!(static_bundles(), BUILT_IN.map(|(bundle, _)| plugins.join(bundle)));
    assert!(register_built_in_engines(&plugins).unwrap_err().contains("already registered"), "once");

    // No scan helper exists at this path: an engine that needed one would fail to launch it.
    let found = scan(std::slice::from_ref(&plugins), Path::new("/nonexistent/kick-clap-scan"), Duration::from_secs(5), None, ".clap", Duration::from_secs(5));
    let mut ids: Vec<(&str, &Path)> = found.plugins.iter().map(|p| (p.id.as_str(), Path::new(&p.path))).collect();
    ids.sort();
    let synth = plugins.join("oscairn-basic-synth.clap");
    let modular = plugins.join("oscairn-modular.clap");
    assert_eq!(ids, [("org.oscairn.basic-synth", synth.as_path()), ("org.oscairn.modular", modular.as_path())]);
    assert_eq!(found.failures.len(), 1, "{:?}", found.failures);
    assert!(found.failures[0].message.contains(BUILT_IN_ONLY), "{:?}", found.failures);

    // Each loads and plays a block through the host, as a binary would.
    for (id, bundle) in ids {
        let plugin = Instance::load(&bundle.to_string_lossy(), id, 48000.0, FRAMES, false, 0).map_err(|f| f.message).unwrap();
        let (mut left, mut right) = (vec![1.0f32; FRAMES as usize], vec![1.0f32; FRAMES as usize]);
        let outputs = [left.as_mut_ptr(), right.as_mut_ptr()];
        // SAFETY: two output channels of FRAMES samples, no input, no events, no transport.
        assert!(unsafe { plugin.process(std::ptr::null(), 0, outputs.as_ptr(), 2, FRAMES, std::ptr::null(), 0, std::ptr::null(),) }, "{id}");
        assert!(left.iter().chain(&right).all(|s| *s == 0.0), "{id}: silent with no notes");
    }
    let _ = std::fs::remove_dir_all(&plugins);
}

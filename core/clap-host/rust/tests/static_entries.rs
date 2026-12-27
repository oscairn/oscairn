// SPDX-License-Identifier: AGPL-3.0-or-later
// A plugin linked into the program (the iOS app's engines, #965) is found, loaded, played and saved through the same
// host as a plugin binary, and once binaries are forbidden (always so on iOS) a binary outside the program's folder is
// refused at scan and at load.
// One test: forbidding is for the rest of the process.
use oscairn_clap_host::discovery::scan;
use oscairn_clap_host::{forbid_dynamic_loading, register_static_entry, static_bundles, Instance, BUILT_IN_ONLY};
use oscairn_example_gain::clap_entry;
use std::path::{Path, PathBuf};
use std::time::Duration;

const ID: &str = "org.oscairn.example.gain";
const GAIN: u32 = 1;
const FRAMES: u32 = 256;

/// The last sample of a few blocks of ones through the plugin, so its 5 ms glide has ended.
fn played(plugin: &Instance) -> f32 {
    let input = vec![1.0f32; FRAMES as usize];
    let (mut left, mut right) = (vec![0.0f32; FRAMES as usize], vec![0.0f32; FRAMES as usize]);
    for _ in 0..4 {
        let inputs = [input.as_ptr(), input.as_ptr()];
        let outputs = [left.as_mut_ptr(), right.as_mut_ptr()];
        // SAFETY: two channels of FRAMES samples each way, no events, no transport.
        assert!(unsafe { plugin.process(inputs.as_ptr(), 2, outputs.as_ptr(), 2, FRAMES, std::ptr::null(), 0, std::ptr::null()) });
    }
    assert_eq!(left, right);
    left[FRAMES as usize - 1]
}

fn temporary(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("oscairn-static-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).expect("a folder");
    folder
}

fn scanned(root: &Path) -> oscairn_clap_host::discovery::Scan {
    // No scan helper exists at this path: a plugin that needed one would fail to launch it.
    scan(&[root.to_path_buf()], Path::new("/nonexistent/kick-clap-scan"), Duration::from_secs(5), None, ".clap", Duration::from_secs(5))
}

#[test]
fn a_linked_in_plugin_plays_and_saves_as_a_binary_does_and_binaries_are_refused_once_forbidden() {
    let root = temporary("plugins");
    let bundle = root.join("Example Gain.clap");
    std::fs::create_dir_all(&bundle).unwrap();
    let bundle = std::fs::canonicalize(&bundle).unwrap();

    // Registered once, in an existing folder, with a usable entry.
    assert!(register_static_entry(&root.join("missing.clap"), &clap_entry).unwrap_err().contains("not a folder"));
    static UNUSABLE: clap_sys::entry::clap_plugin_entry =
        clap_sys::entry::clap_plugin_entry { clap_version: clap_sys::version::CLAP_VERSION, init: None, deinit: None, get_factory: None };
    assert!(register_static_entry(&bundle, &UNUSABLE).is_err());
    register_static_entry(&bundle, &clap_entry).unwrap();
    assert!(register_static_entry(&bundle, &clap_entry).unwrap_err().contains("already registered"));
    assert_eq!(static_bundles(), std::slice::from_ref(&bundle));

    // Found by a scan of its folder, inspected in this process, and listed even when the scan's folders miss it.
    for folder in [root.clone(), temporary("elsewhere")] {
        let found = scanned(&folder);
        assert!(found.failures.is_empty(), "{:?}", found.failures);
        assert_eq!(found.plugins.iter().map(|p| (p.id.as_str(), Path::new(&p.path))).collect::<Vec<_>>(), [(ID, bundle.as_path())]);
    }

    // Plays: -6 dB by default, 0 dB once set.
    let path = bundle.to_string_lossy().into_owned();
    let gain = Instance::load(&path, ID, 48000.0, FRAMES, false, 0).map_err(|f| f.message).unwrap();
    assert!((played(&gain) - 10f32.powf(-6.0 / 20.0)).abs() < 1e-4);
    assert!(gain.set_parameter(GAIN, 0.0));
    assert!((played(&gain) - 1.0).abs() < 1e-6);

    // Its state round-trips into a second instance of the same entry.
    let saved = temporary("state");
    gain.save_state(&saved.join("gain").to_string_lossy()).map_err(|f| f.message).unwrap();
    let again = Instance::load(&path, ID, 48000.0, FRAMES, false, 0).map_err(|f| f.message).unwrap();
    assert_eq!(again.parameter_value(GAIN), -6.0);
    again.load_state(&saved.join("gain").to_string_lossy()).map_err(|f| f.message).unwrap();
    assert_eq!(again.parameter_value(GAIN), 0.0);
    assert!((played(&again) - 1.0).abs() < 1e-6);
    drop((gain, again));

    // A downloaded binary: tried while binaries load, refused without being opened once they may not.
    let downloads = temporary("downloads");
    std::fs::write(downloads.join("Downloaded.clap"), b"not a plugin").unwrap();
    let downloaded = downloads.join("Downloaded.clap").to_string_lossy().into_owned();
    let tried = Instance::load(&downloaded, "", 48000.0, FRAMES, false, 0).err().expect("not a plugin").message;
    assert!(!tried.contains(BUILT_IN_ONLY), "{tried}");
    forbid_dynamic_loading();
    let refused = Instance::load(&downloaded, "", 48000.0, FRAMES, false, 0).err().expect("refused").message;
    assert!(refused.contains(BUILT_IN_ONLY), "{refused}");
    let found = scanned(&downloads);
    assert_eq!(found.plugins.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), [ID], "the linked-in plugin still listed");
    assert_eq!(found.failures.len(), 1);
    assert!(found.failures[0].message.contains(BUILT_IN_ONLY), "never handed to the scan helper: {:?}", found.failures);
    // A binary inside the program's own folder (an iOS app's bundle, signed with it) is still tried.
    let app = std::fs::canonicalize(std::env::current_exe().unwrap().parent().unwrap()).unwrap();
    let bundled = app.join(format!("oscairn-static-{}.clap", std::process::id()));
    std::fs::write(&bundled, b"not a plugin").unwrap();
    let tried = Instance::load(&bundled.to_string_lossy(), "", 48000.0, FRAMES, false, 0).err().expect("not a plugin").message;
    let _ = std::fs::remove_file(&bundled);
    assert!(!tried.contains(BUILT_IN_ONLY), "{tried}");
    // The linked-in plugin still loads.
    assert!((played(&Instance::load(&path, ID, 48000.0, FRAMES, false, 0).map_err(|f| f.message).unwrap()) - 10f32.powf(-6.0 / 20.0)).abs() < 1e-4);

    for folder in [root, saved, downloads] {
        let _ = std::fs::remove_dir_all(folder);
    }
}

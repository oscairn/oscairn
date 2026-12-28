// SPDX-License-Identifier: AGPL-3.0-or-later
// The app's lifecycle through the entry points the Swift shell calls (oscairn_ios.h, #965): refused at a rate or block
// the session cannot give, started (binaries forbidden, the engines registered), MIDI handed to blocks, stopped, and
// started again without registering twice. One test: forbidding binaries is for the rest of the process.
#![allow(clippy::unwrap_used)]
use oscairn_clap_host::{dynamic_loading_allowed, static_bundles};
use oscairn_ios::app::{midi, oscairn_ios_midi, oscairn_ios_render, render, start, stop, MAX_BLOCK};
use oscairn_ios::BUILT_IN;

#[test]
fn the_app_starts_takes_midi_into_blocks_and_stops() {
    let plugins = std::env::temp_dir().join(format!("oscairn-ios-lifecycle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&plugins);
    let note_on = [0x2090_3c64u32];
    let (mut left, mut right) = ([1.0f32; 256], [1.0f32; 256]);

    assert!(!midi(&note_on, 0), "before the start MIDI is dropped");
    assert!(start(&plugins, 48_000.0, 0).is_err());
    assert!(start(&plugins, f64::NAN, 256).is_err());
    assert!(start(&plugins, 48_000.0, MAX_BLOCK + 1).is_err());
    assert!(dynamic_loading_allowed(), "a refused start changes nothing");
    assert!(start(&plugins, 48_000.0, 256).unwrap_err().contains("folder"), "no bundle folders: {plugins:?}");

    for (bundle, _) in &BUILT_IN {
        std::fs::create_dir_all(plugins.join(bundle)).unwrap();
    }
    start(&plugins, 48_000.0, 256).unwrap();
    assert!(!dynamic_loading_allowed());
    assert_eq!(static_bundles().len(), BUILT_IN.len());

    assert!(midi(&note_on, 5));
    let words = [0x2080_3c00u32, 0x3016_7e7f, 0x0601_0000];
    // SAFETY: three words for the call.
    unsafe { oscairn_ios_midi(words.as_ptr(), 3, 6) };
    // SAFETY: null is refused, never read.
    unsafe { oscairn_ios_midi(std::ptr::null(), 4, 7) };
    assert_eq!(render(&mut left, &mut right, 0.0), Some(3), "the note on, the note off and the system exclusive");
    assert_eq!((left[0], right[255]), (0.0, 0.0), "silent: no engine is linked yet");
    assert_eq!(render(&mut left, &mut right, 256.0), Some(0));
    assert_eq!(render(&mut [0.0; 257], &mut [0.0; 257], 0.0), None, "longer than the session's block");
    assert_eq!(render(&mut left, &mut right[..255], 0.0), None);
    // SAFETY: null channels are refused, never written.
    assert_eq!(unsafe { oscairn_ios_render(std::ptr::null_mut(), right.as_mut_ptr(), 256, 0.0) }, -50);
    // SAFETY: the two channels, 256 samples each.
    assert_eq!(unsafe { oscairn_ios_render(left.as_mut_ptr(), right.as_mut_ptr(), 256, 0.0) }, 0);

    stop();
    assert!(!midi(&note_on, 8), "stopped: dropped");
    start(&plugins, 44_100.0, 512).unwrap();
    assert_eq!(static_bundles().len(), BUILT_IN.len(), "registered once");
    assert!(midi(&note_on, 9));
    assert_eq!(render(&mut [0.0; 512], &mut [0.0; 512], 0.0), Some(1), "the new block");
    stop();
    std::fs::remove_dir_all(&plugins).unwrap();
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine's log pipe once its reader is gone (src/logs.rs). The reader itself is tested with the real programs
//! (hosts/standalone/tests/desktop_rust_ui.py) and in core/log/rust.
use std::io::Write;

/// Started here, "this program" is the test's, which knows no `--log` and ends at once: a log reader that dies.
#[test]
fn an_engine_outlives_its_log_reader() {
    let folder = std::env::temp_dir().join(format!("oscairn-ui-log-{}", std::process::id()));
    let (from, mut to) = crate::logs::pipe().unwrap();
    let kept = crate::logs::keep_engine(&folder, 1, from);
    // More than a pipe holds, a piece at a time: past the reader's end, no write fails and none waits for ever.
    let (done, wrote) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let all = (0..200).try_for_each(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            to.write_all(&[b'x'; 4096])
        });
        let _ = done.send(all.is_ok());
    });
    assert_eq!(wrote.recv_timeout(std::time::Duration::from_secs(30)), Ok(true));
    kept.join().unwrap();
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! Saved capture-buffer choices: only a parsed, allowed value replaces the default.

mod common;
use common::{ask, Home, Res};
use oscairn_control::session::Budget;
use oscairn_control::{JsonRpc, Session};
use std::ffi::OsString;
use std::fs;

struct DataHome(Option<OsString>);

impl Drop for DataHome {
    fn drop(&mut self) {
        if let Some(value) = self.0.take() {
            std::env::set_var("OSCAIRN_DATA_HOME", value);
        } else {
            std::env::remove_var("OSCAIRN_DATA_HOME");
        }
    }
}

fn capture_response(rpc: &mut JsonRpc, session: &mut Session) -> String {
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"capture.buffer","params":{}}"#;
    rpc.dispatch(session, request.as_bytes()).unwrap_or_default()
}

#[test]
#[allow(clippy::panic)]
fn saved_capture_buffer_defaults_and_allowed_choices() {
    let _turn = Home::new("capture-saved").unwrap_or_else(|e| panic!("{e}")); // one test at a time owns the data folder
    let root = std::env::temp_dir().join(format!("oscairn-rust-capture-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    assert!(fs::create_dir_all(&root).is_ok());
    let previous = std::env::var_os("OSCAIRN_DATA_HOME");
    std::env::set_var("OSCAIRN_DATA_HOME", &root);
    let _restore = DataHome(previous);
    let file = root.join("capture-buffer");

    // No file: the API and the top-level JSON seconds value are both the default.
    for rate in [44_100.0, 48_000.0, 96_000.0] {
        let Ok(session) = Session::new(rate, 256) else {
            panic!("session init failed at {rate} Hz");
        };
        assert_eq!(session.capture_buffer(), 30.0, "missing file at {rate} Hz");
    }
    let Ok(mut session) = Session::new(48_000.0, 256) else {
        panic!("session init failed");
    };
    let mut rpc = JsonRpc::new();
    let response = capture_response(&mut rpc, &mut session);
    assert!(response.contains(r#""result":{"seconds":30,"default":30,"max":120"#), "{response}");

    // Empty, malformed, and non-finite input never becomes Off (0).
    for text in ["", "not a number\n", "nan\n", "NaN\n", "inf\n", "INF\n"] {
        assert!(fs::write(&file, text).is_ok());
        let Ok(session) = Session::new(48_000.0, 256) else {
            panic!("session init failed");
        };
        assert_eq!(session.capture_buffer(), 30.0, "saved input {text:?}");
    }

    // A number outside the allowed choices also keeps the default, including just past 120.
    for text in ["7\n", "121\n", "-1\n"] {
        assert!(fs::write(&file, text).is_ok());
        let Ok(session) = Session::new(48_000.0, 256) else {
            panic!("session init failed");
        };
        assert_eq!(session.capture_buffer(), 30.0, "saved input {text:?}");
    }

    // Every allowed choice, including Off and the maximum, is applied when saved.
    for choice in [0.0, 10.0, 15.0, 30.0, 60.0, 120.0] {
        assert!(fs::write(&file, format!("{choice}\n")).is_ok());
        let Ok(session) = Session::new(48_000.0, 256) else {
            panic!("session init failed");
        };
        assert_eq!(session.capture_buffer(), choice, "saved choice {choice}");
    }

    let _ = fs::remove_dir_all(&root);
}

/// A length that does not fit the memory budget beside the Performance is refused, and the buffer there is kept (RFC 0025).
#[test]
fn a_buffer_past_the_budget_is_refused_and_the_old_one_kept() -> Res {
    let _home = Home::new("capture-fit")?;
    let mut s = Session::new(48_000.0, 256)?;
    s.set_budget(Budget { cpu: 0.9, memory: 1 << 25, ..Budget::default() })?; // 32 MiB: 10 s fits, 120 s does not
    let mut rpc = JsonRpc::new();
    assert!(ask(&mut rpc, &mut s, "capture.buffer", r#"{"seconds":10}"#).contains(r#""accepted":true"#), "10 s fits the budget");
    let big = ask(&mut rpc, &mut s, "capture.buffer", r#"{"seconds":120}"#);
    assert!(big.contains(r#""code":-32007"#) && big.contains(r#""reason":"memory""#), "a buffer past the budget is -32007 memory: {big}");
    let got = ask(&mut rpc, &mut s, "record.get", "{}");
    assert!(got.contains(r#""retro":{"seconds":10"#), "the buffer that fits is kept: {got}");
    Ok(())
}

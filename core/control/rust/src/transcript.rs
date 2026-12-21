// SPDX-License-Identifier: AGPL-3.0-or-later
//! The transcript recorder (RFC 0049 step 3), as the C++ one in json_rpc.cpp: when OSCAIRN_TRANSCRIPT
//! names a file, each client's lines ("N> request", "N< response", "N! poll NOW"...) and the host's
//! (`mark`) are written there in order, each flushed, so a crash keeps what came before it. The
//! format is core/control/tests/replay.py's.

use std::fs::File;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

struct Recorder {
    file: Option<File>,
    clients: u32,
}

/// Opened at first use; clients may be served from two threads (the load window), so it locks.
fn recorder() -> &'static Mutex<Recorder> {
    static RECORDER: OnceLock<Mutex<Recorder>> = OnceLock::new();
    RECORDER.get_or_init(|| {
        let file = std::env::var_os("OSCAIRN_TRANSCRIPT").filter(|p| !p.is_empty()).and_then(|p| File::create(p).ok());
        Mutex::new(Recorder { file, clients: 0 })
    })
}

fn write(r: &mut Recorder, prefix: &[u8], text: &[u8]) {
    if let Some(file) = r.file.as_mut() {
        // shortcut: a message is written as it came; the transports' framing keeps LF out of it, an in-process caller could put one in.
        let line = [prefix, text, b"\n"].concat();
        let _ = file.write_all(&line); // a transcript that cannot be written loses lines, never the call
    }
}

fn lock() -> std::sync::MutexGuard<'static, Recorder> {
    recorder().lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whether a transcript is being written.
pub fn recording() -> bool {
    if std::env::var_os("OSCAIRN_REPLAY_MANUAL").is_some() {
        return false; // the replay driver records client lines itself
    }
    lock().file.is_some()
}

/// A host's line (a render, a fixture), as it is.
pub fn mark(line: &[u8]) {
    write(&mut lock(), b"", line);
}

/// A client's line: its number (from its first line, left out for the first), the tag, a space and the text.
pub fn record(client: &mut u32, tag: u8, text: &[u8]) {
    if std::env::var_os("OSCAIRN_REPLAY_MANUAL").is_some() {
        return; // concurrent replay records these itself, in transcript order
    }
    let mut r = lock();
    if *client == 0 {
        r.clients += 1;
        *client = r.clients;
    }
    let mut prefix = if *client > 1 { client.to_string().into_bytes() } else { Vec::new() };
    prefix.push(tag);
    if !text.is_empty() {
        prefix.push(b' ');
    }
    write(&mut r, &prefix, text);
}

/// A client's line with an explicit number, for the replay driver's concurrent mode.
pub fn record_manual(client: u32, tag: u8, text: &[u8]) {
    let mut r = lock();
    let mut prefix = if client > 1 { client.to_string().into_bytes() } else { Vec::new() };
    prefix.push(tag);
    if !text.is_empty() {
        prefix.push(b' ');
    }
    write(&mut r, &prefix, text);
}

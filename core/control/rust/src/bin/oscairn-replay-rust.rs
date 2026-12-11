// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn-replay-rust (RFC 0049 step 4): the Rust control layer driven in process from a
//! transcript's requests and host lines, as core/control/tests/replay.cpp drives the C++ one; what
//! it answers is recorded through OSCAIRN_TRANSCRIPT, which replay.py sets and then compares.
//!   oscairn-replay-rust [--fixture KEY=PATH]... TRANSCRIPT|-
//! With "-" the lines come from stdin and each answer also goes to stdout, one line per line that
//! has one. Host lines the Rust Session cannot do yet (startup, render) stop the replay with an error.

use oscairn_control::{transcript::mark, JsonRpc, Session};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::Path;

/// A path inside a JSON string.
fn escaped(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// A path as `std::filesystem::path::generic_string` writes it.
fn generic(path: &Path) -> String {
    let s = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        s.replace('\\', "/")
    } else {
        s
    }
}

#[derive(Default)]
struct Replay {
    fixtures: BTreeMap<String, String>, // KEY: its path, written "<KEY>" in the transcript
    session: Option<Session>,
    clients: BTreeMap<u32, JsonRpc>,
    live: bool,
}

impl Replay {
    fn answer(&self, line: &str) {
        if self.live {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
    }
    fn expand(&self, line: &[u8], json: bool) -> Vec<u8> {
        let mut line = line.to_vec();
        for (key, path) in &self.fixtures {
            let (from, to) = (format!("<{key}>").into_bytes(), if json { escaped(path) } else { path.clone() }.into_bytes());
            while let Some(at) = line.windows(from.len()).position(|w| w == from.as_slice()) {
                line.splice(at..at + from.len(), to.iter().copied());
            }
        }
        line
    }
    /// The session and client `n`, made at its first line.
    fn client(&mut self, n: u32) -> Result<(&mut Session, &mut JsonRpc), String> {
        let session = self.session.as_mut().ok_or("no '! session' line before this one")?;
        Ok((session, self.clients.entry(n).or_default()))
    }
    fn line(&mut self, text: &[u8]) -> Result<(), String> {
        if text.is_empty() || text.first() == Some(&b'#') {
            mark(text);
            return Ok(());
        }
        let at = text.iter().take_while(|c| c.is_ascii_digit()).count();
        let n = if at > 0 { std::str::from_utf8(text.get(..at).unwrap_or_default()).ok().and_then(|d| d.parse().ok()).ok_or("bad client number")? } else { 1 };
        let tag = *text.get(at).ok_or("no tag")?;
        let rest = text.get(at + 2..).unwrap_or_default();
        match tag {
            b'<' => return Ok(()), // what was answered then; replay.py compares
            b'>' => {
                let message = self.expand(rest, true);
                let (session, client) = self.client(n)?;
                let reply = client.dispatch(session, &message).unwrap_or_default();
                self.answer(&reply);
                return Ok(());
            }
            b'!' => {}
            _ => return Err("unknown tag".into()),
        }
        let rest = String::from_utf8_lossy(rest).into_owned();
        let mut words = rest.split_whitespace();
        match words.next().unwrap_or_default() {
            "poll" => {
                let now = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                let (session, client) = self.client(n)?;
                let list = client.notifications(session, now);
                self.answer(&format!("[{}]", list.join(",")));
            }
            "restrict" => {
                let bits = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                self.client(n)?.1.restrict(bits);
            }
            "fixture" => {
                let key = words.next().unwrap_or_default();
                if key == "data" {
                    return Ok(()); // this run's own, marked at the start
                }
                let path = self.fixtures.get(key).ok_or_else(|| format!("no --fixture {key}=PATH given"))?;
                mark(format!("! fixture {key} {path}").as_bytes());
            }
            "session" => {
                let rate: f64 = words.next().and_then(|w| w.parse().ok()).unwrap_or(0.0);
                let frames: u32 = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                if self.session.is_some() || rate <= 0.0 || frames == 0 {
                    return Err("one session, with a rate and a block size".into());
                }
                self.session = Some(Session::new(rate, frames));
                mark(text);
            }
            word @ ("startup" | "render") => return Err(format!("'! {word}' is not in the Rust control layer yet (RFC 0049 step 4)")),
            _ => return Err("unknown host line".into()),
        }
        Ok(())
    }
}

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let mut r = Replay::default();
    let mut from = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--fixture" {
            let Some(f) = args.next() else { return 2 };
            let Some((key, path)) = f.split_once('=') else { return 2 };
            r.fixtures.insert(key.to_owned(), generic(Path::new(path)));
        } else if from.is_none() {
            from = Some(a);
        } else {
            return 2;
        }
    }
    let Some(from) = from else {
        eprintln!("usage: oscairn-replay-rust [--fixture KEY=PATH]... TRANSCRIPT|-");
        return 2;
    };
    // A data folder of the run's own, so a transcript never sees the user's: <data>.
    let data = std::env::temp_dir().join(format!("oscairn-replay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    if std::fs::create_dir_all(&data).is_err() {
        eprintln!("cannot make {}", data.display());
        return 2;
    }
    std::env::set_var("OSCAIRN_DATA_HOME", &data);
    let data_path = generic(&data);
    mark(format!("! fixture data {data_path}").as_bytes());
    r.fixtures.insert("data".into(), data_path);
    r.live = from == "-";
    let input: Box<dyn BufRead> = if r.live {
        Box::new(std::io::stdin().lock())
    } else {
        match std::fs::File::open(&from) {
            Ok(f) => Box::new(std::io::BufReader::new(f)),
            Err(_) => {
                eprintln!("cannot read {from}");
                return 2;
            }
        }
    };
    let mut status = 0;
    for (number, text) in input.split(b'\n').enumerate() {
        let Ok(text) = text else { break };
        if let Err(e) = r.line(&text) {
            eprintln!("{from}:{}: {e}", number + 1);
            status = 1;
            break;
        }
    }
    r.clients.clear();
    r.session = None;
    let _ = std::fs::remove_dir_all(&data);
    status
}

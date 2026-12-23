// SPDX-License-Identifier: AGPL-3.0-or-later
//! A control session on stdin and stdout, a JSON-RPC request a line and its answer a line (blank: none), for the Python tests
//! of packages, repositories, the library and Performances: tests/json_rpc.cpp's `--stdio` on the Rust Session.
//!   oscairn-json-rpc [PLUGIN --stdio] [SNAPSHOT [ADDRESS KEY]]
//! PLUGIN is played as node "synth"; without one the Session is empty. SNAPSHOT is a repository snapshot's folder, preinstalled from as the engine does at start;
//! ADDRESS and KEY the repository the device ships it from.
//! Lines of its own: `!render` and `!drain` play a block or until every queued command has, `!restrict GRANTS` makes the
//! connection an app's, `!install-for-app FILE` installs as an app's request would, `!poll NANOSECONDS` lists the notifications.
//! hosts/engine/rust/src/bin/oscairn-web-rpc.rs is the same with the engine's web transport.

use oscairn_control::files::packages::Repository;
use oscairn_control::session::{CodeRefused, InstallError, SessionAudio, COMMAND_CAPACITY, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_control::{json, JsonRpc, Session};
use std::io::{BufRead, Write};
use std::path::Path;
use std::process::ExitCode;

const FRAMES: usize = 512;

struct Driver {
    session: Session,
    audio: SessionAudio,
    rpc: JsonRpc,
}

impl Driver {
    fn new(plugin: Option<&str>, device: &[String]) -> Result<Driver, String> {
        let mut session = Session::new(48000.0, FRAMES as u32)?;
        if let Some(plugin) = plugin {
            let synth = session.add("synth", plugin, "")?;
            session.connect_notes(GRAPH_INPUT, synth)?;
            session.connect_audio(synth, GRAPH_OUTPUT)?;
            session.commit()?;
            session.clear_history(); // as the engine starts: its startup graph is no edit
        }
        if let [_, address, key, ..] = device {
            let shipped = Repository { address: address.clone(), name: "Test".into(), key: key.clone(), origin: String::new(), enabled: true };
            session.set_device_repositories(&[shipped], false).map_err(|e| e.to_string())?;
        }
        if let Some(snapshot) = device.first() {
            session.preinstall(Path::new(snapshot))?;
        }
        let audio = session.take_audio().ok_or("no audio half")?;
        Ok(Driver { session, audio, rpc: JsonRpc::new() })
    }
    fn render(&mut self, blocks: usize) -> Result<(), String> {
        let (mut left, mut right) = ([0f32; FRAMES], [0f32; FRAMES]);
        for _ in 0..blocks {
            self.session.service()?;
            if !self.audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], FRAMES as u32) {
                return Err("render failed".into());
            }
            self.session.service()?;
        }
        Ok(())
    }
    fn answer(&mut self, line: &str) -> Result<String, String> {
        const DONE: &str = "{}";
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        match command {
            "!render" => self.render(1)?,
            "!drain" => self.render((COMMAND_CAPACITY + 2048) / 512 + 2)?, // the queued commands and events, a block's most at a time
            "!restrict" => self.rpc.restrict(rest.parse().map_err(|_| format!("!restrict {rest}"))?),
            "!install-for-app" => {
                use InstallError::{Failed, Invalid};
                if let Err(Invalid(e) | Failed(e) | InstallError::CodeRefused(CodeRefused { message: e, .. })) = self.session.install_archive(rest, true, &[], true, None) {
                    return Ok(format!(r#"{{"error":{}}}"#, json::quote(&e)));
                }
            }
            "!poll" => {
                let now = rest.parse().map_err(|_| format!("!poll {rest}"))?;
                return Ok(format!("[{}]", self.rpc.notifications(&mut self.session, now).join(",")));
            }
            _ => return Ok(self.rpc.dispatch(&mut self.session, line.as_bytes()).unwrap_or_default()),
        }
        Ok(DONE.into())
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut driver = match args.as_slice() {
        [plugin, stdio, device @ ..] if stdio == "--stdio" => Driver::new(Some(plugin), device)?,
        device => Driver::new(None, device)?,
    };
    for line in std::io::stdin().lock().lines() {
        let answer = driver.answer(&line.map_err(|e| e.to_string())?)?;
        let mut out = std::io::stdout().lock();
        writeln!(out, "{answer}").and_then(|()| out.flush()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

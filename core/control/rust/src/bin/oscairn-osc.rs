// SPDX-License-Identifier: AGPL-3.0-or-later
//! The OSC bridge's program (docs/osc.md): OSC controllers on the network play a running engine through its local socket.

use oscairn_control::{osc, LocalClient};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const HELP: &str = "oscairn-osc --socket /private/directory/control.sock
  [--listen ADDRESS:PORT] (the address of the one network interface to listen on; without it 127.0.0.1:9000)
  [--allow ADDRESS]... (a sender's address; without any, this computer only. An interface other than this computer's needs one)
OSC has no authentication: whoever can send from an allowed address can play. Use a wired or private network.";

struct Options {
    socket: PathBuf,
    listen: SocketAddr,
    allow: Vec<IpAddr>,
}

/// None: help was asked for.
fn options(mut args: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let mut o = Options { socket: PathBuf::new(), listen: (Ipv4Addr::LOCALHOST, 9000).into(), allow: Vec::new() };
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("Unknown or incomplete argument: {arg}"));
        match arg.as_str() {
            "--help" => return Ok(None),
            "--socket" => o.socket = value()?.into(),
            "--listen" => o.listen = value()?.parse().map_err(|_| "--listen is an address and a port, as 192.168.1.20:9000")?,
            "--allow" => o.allow.push(value()?.parse().map_err(|_| "--allow is an address, as 192.168.1.30")?),
            _ => return Err(format!("Unknown or incomplete argument: {arg}")),
        }
    }
    if o.socket.as_os_str().is_empty() {
        return Err("--socket is required: the engine's".into());
    }
    if o.listen.ip().is_unspecified() || o.listen.ip().is_multicast() {
        return Err("--listen is one interface's own address, not all of them".into());
    }
    if !o.listen.ip().is_loopback() && o.allow.is_empty() {
        return Err("--listen on a network needs --allow with each sender's address".into());
    }
    Ok(Some(o))
}

fn run(o: &Options) -> Result<(), String> {
    let mut engine = LocalClient::new();
    engine.connect(&o.socket).map_err(|e| format!("no engine at {}: {e}", o.socket.display()))?;
    let hello = engine.call("session.hello", "{}", Duration::from_secs(10)).map_err(|e| format!("the engine does not answer: {e}"))?;
    if !hello.contains(r#""protocolVersion":1,"#) {
        return Err("the engine speaks another version of the control protocol".into());
    }
    let socket = UdpSocket::bind(o.listen).map_err(|e| format!("cannot listen on {}: {e}", o.listen))?;
    let at = socket.local_addr().map_err(|e| e.to_string())?;
    // Not println! or eprintln!: they end the process when the reader of its output is gone.
    let _ = writeln!(std::io::stdout(), "OSC on {at}, unauthenticated: anyone at an allowed address can play");
    // A line a second at most, so a flood does not fill a log.
    let (mut last, mut unsaid) = (None::<Instant>, 0u64);
    let log = |line: &str| {
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            unsaid += 1;
            return;
        }
        let more = if unsaid > 0 { format!(" ({unsaid} more before it)") } else { String::new() };
        let _ = writeln!(std::io::stderr(), "oscairn-osc: {line}{more}");
        (last, unsaid) = (Some(Instant::now()), 0);
    };
    osc::serve(&socket, &o.allow, &mut engine, log).map_err(|e| format!("ended: {e}"))
}

fn main() -> ExitCode {
    let args = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned());
    let done = match options(args) {
        Ok(None) => {
            let _ = writeln!(std::io::stdout(), "{HELP}");
            return ExitCode::SUCCESS;
        }
        Ok(Some(o)) => run(&o),
        Err(e) => Err(e),
    };
    if let Err(e) = done {
        let _ = writeln!(std::io::stderr(), "oscairn-osc: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Option<Options>, String> {
        options(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn a_network_needs_one_interface_and_an_allow_list() {
        assert!(matches!(parse("--socket /s"), Ok(Some(o)) if o.listen.to_string() == "127.0.0.1:9000" && o.allow.is_empty()));
        assert!(matches!(parse("--socket /s --listen 192.168.1.20:9000 --allow 192.168.1.30 --allow ::1"), Ok(Some(o)) if o.allow.len() == 2));
        for (line, why) in [
            ("", "--socket is required"),
            ("--socket", "Unknown or incomplete"),
            ("--socket /s --loud", "Unknown or incomplete"),
            ("--socket /s --listen 9000", "--listen is an address"),
            ("--socket /s --listen 0.0.0.0:9000 --allow 192.168.1.30", "--listen is one interface"),
            ("--socket /s --listen [::]:9000 --allow ::1", "--listen is one interface"),
            ("--socket /s --listen 192.168.1.20:9000", "--listen on a network needs --allow"),
            ("--socket /s --allow venue", "--allow is an address"),
        ] {
            assert!(matches!(parse(line), Err(e) if e.starts_with(why)), "{line}");
        }
    }
}

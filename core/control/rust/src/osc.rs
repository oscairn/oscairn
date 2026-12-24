// SPDX-License-Identifier: AGPL-3.0-or-later
//! The OSC bridge (RFC 0003 step 6): OSC 1.0 messages over UDP become requests to the engine on its local socket. A client
//! of the engine like any other, in a process of its own (`oscairn-osc`), so nothing a network sends is parsed beside the
//! audio. It asks for the Play permission's methods only (RFC 0039): OSC has no authentication. The addresses are
//! docs/osc.md's.

use crate::{json, LocalClient};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, UdpSocket};
use std::time::Duration;

/// How deep bundles may nest: a datagram has room for thousands of levels.
const MAX_DEPTH: usize = 8;
/// No address takes more.
const MAX_ARGUMENTS: usize = 2;
/// How often an idle bridge looks whether the engine is still there.
const IDLE: Duration = Duration::from_millis(500);
/// The most a request waits for its answer.
const ANSWER: Duration = Duration::from_secs(2);

/// A request to the engine: a method and its params, a JSON object.
#[derive(Debug, PartialEq)]
pub struct Request {
    pub method: &'static str,
    pub params: String,
}

/// The requests a datagram asks for, in its order, and why each message that asks for none was refused. A button's release
/// (0) at an address that only triggers is neither.
pub fn requests(datagram: &[u8]) -> Vec<Result<Request, &'static str>> {
    let mut found = Vec::new();
    packet(datagram, 0, &mut found);
    found
}

fn packet(mut data: &[u8], depth: usize, found: &mut Vec<Result<Request, &'static str>>) {
    let Some(elements) = data.strip_prefix(b"#bundle\0") else {
        found.extend(message(&mut data).and_then(|(address, arguments)| request(address, &arguments)).transpose());
        return;
    };
    if depth == MAX_DEPTH {
        return found.push(Err("bundles nested too deep"));
    }
    // shortcut: a bundle's time tag is not kept, its messages run as they arrive; schedule them when a client sends ahead.
    let Some((_time, mut rest)) = elements.split_first_chunk::<8>() else { return found.push(Err("a bundle cut short")) };
    while !rest.is_empty() {
        let element = word(&mut rest).and_then(|size| rest.split_at_checked(u32::from_be_bytes(size) as usize));
        let Some((element, after)) = element else { return found.push(Err("a bundle cut short")) };
        packet(element, depth + 1, found);
        rest = after;
    }
}

/// The next `N` bytes, taken off `data`.
fn word<const N: usize>(data: &mut &[u8]) -> Option<[u8; N]> {
    let (word, rest) = data.split_first_chunk::<N>()?;
    *data = rest;
    Some(*word)
}

/// The next OSC string, taken off `data` with its padding: ends in 1 to 4 NULs, to a multiple of 4 bytes.
fn text<'a>(data: &mut &'a [u8]) -> Option<&'a str> {
    let end = data.iter().position(|b| *b == 0)?;
    let (text, rest) = data.split_at_checked((end / 4 + 1) * 4)?;
    *data = rest;
    std::str::from_utf8(text.get(..end)?).ok()
}

/// A message's address and its arguments, all finite numbers (true and an impulse are 1, false is 0).
fn message<'a>(data: &mut &'a [u8]) -> Result<(&'a str, Vec<f64>), &'static str> {
    const CUT: &str = "not an OSC message";
    let address = text(data).ok_or(CUT)?;
    let mut arguments = Vec::new();
    if data.is_empty() {
        return Ok((address, arguments)); // an older sender leaves the type tags out
    }
    let types = text(data).and_then(|t| t.strip_prefix(',')).ok_or(CUT)?;
    if types.len() > MAX_ARGUMENTS {
        return Err("too many arguments");
    }
    for kind in types.bytes() {
        let value = match kind {
            b'i' => i32::from_be_bytes(word(data).ok_or(CUT)?).into(),
            b'f' => f32::from_be_bytes(word(data).ok_or(CUT)?).into(),
            b'h' => i64::from_be_bytes(word(data).ok_or(CUT)?) as f64,
            b'd' => f64::from_be_bytes(word(data).ok_or(CUT)?),
            b'T' | b'I' => 1.0,
            b'F' => 0.0,
            _ => return Err("an argument that is not a number"),
        };
        if !value.is_finite() {
            return Err("an argument that is not a number");
        }
        arguments.push(value);
    }
    Ok((address, arguments))
}

/// What an address asks for; None for a button's release. The engine checks every range, as for any client.
fn request(address: &str, arguments: &[f64]) -> Result<Option<Request>, &'static str> {
    const ARGUMENTS: &str = "the wrong arguments for its address";
    let steps: Vec<&str> = address.splitn(5, '/').collect(); // no address has more: the rest stays in the last
    let id = |step: &str| step.parse::<u32>().map_err(|_| "a number that is not one in its address");
    let one = || if let [value] = arguments { Ok(*value) } else { Err(ARGUMENTS) };
    let channelled = || match arguments {
        [value] => Ok((*value, 0.0)),
        [value, channel] => Ok((*value, *channel)),
        _ => Err(ARGUMENTS),
    };
    let pressed = || match arguments {
        [] => Ok(true),
        [value] => Ok(*value > 0.0),
        _ => Err(ARGUMENTS),
    };
    let (method, params) = match steps.as_slice() {
        ["", "note", key] => {
            let (key, (velocity, channel)) = (id(key)?, channelled()?);
            ("notes.send", format!(r#"{{"on":{},"key":{key},"velocity":{velocity},"channel":{channel}}}"#, velocity > 0.0))
        }
        ["", "controller", number] => {
            let (number, (value, channel)) = (id(number)?, channelled()?);
            ("notes.controller", format!(r#"{{"controller":{number},"value":{},"channel":{channel}}}"#, (value * 127.0).round()))
        }
        ["", "pad", pad] => {
            let (pad, (velocity, channel)) = (id(pad)?, channelled()?);
            ("pads.play", format!(r#"{{"pad":{pad},"on":{},"velocity":{velocity},"channel":{channel}}}"#, velocity > 0.0))
        }
        ["", "pad", pad, "pressure"] => ("pads.pressure", format!(r#"{{"pad":{},"pressure":{}}}"#, id(pad)?, one()?)),
        ["", "control", control] => ("controls.set", format!(r#"{{"control":{},"value":{}}}"#, id(control)?, one()?)),
        ["", "transport", "tempo"] => ("transport.set", format!(r#"{{"tempo":{}}}"#, one()?)),
        ["", "scene", scene] => {
            let scene = id(scene)?;
            if !pressed()? {
                return Ok(None);
            }
            ("scenes.select", format!(r#"{{"scene":{scene}}}"#))
        }
        ["", "transport", "play" | "stop"] | ["", "panic"] => {
            if !pressed()? {
                return Ok(None);
            }
            match address {
                "/panic" => ("notes.panic", "{}".into()),
                _ => ("transport.set", format!(r#"{{"playing":{}}}"#, address == "/transport/play")),
            }
        }
        _ => return Err("an address the bridge does not have"),
    };
    Ok(Some(Request { method, params }))
}

/// Carries what arrives on `socket` from the addresses in `allow` (none: this computer's own) to the engine, until the
/// engine or the socket is gone, which is the error returned. `log` hears of each message or request refused.
///
/// One request waits for its answer before the next goes, so a flood waits in the socket's buffer, and is dropped there,
/// rather than in the engine.
pub fn serve(socket: &UdpSocket, allow: &[IpAddr], engine: &mut LocalClient, mut log: impl FnMut(&str)) -> io::Result<()> {
    socket.set_read_timeout(Some(IDLE))?;
    let mut datagram = vec![0; 65536]; // UDP's largest is smaller
    loop {
        let (size, from) = match socket.recv_from(&mut datagram) {
            Ok((size, from)) => (size, from.ip()),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted | ErrorKind::ConnectionReset) => {
                engine.poll()?;
                continue;
            }
            Err(e) => return Err(e),
        };
        if !(allow.contains(&from) || allow.is_empty() && from.is_loopback()) {
            log(&format!("{from} is not allowed"));
            continue;
        }
        for found in requests(datagram.get(..size).unwrap_or_default()) {
            let Request { method, params } = match found {
                Ok(request) => request,
                Err(why) => {
                    log(&format!("from {from}: {why}"));
                    continue;
                }
            };
            match engine.call(method, &params, ANSWER) {
                Ok(reply) => {
                    if let Some(json::Value::String(why)) = json::parse(reply.as_bytes()).as_ref().and_then(|r| r.member("error")?.member("message")) {
                        log(&format!("from {from}: {method} {params}: {why}"));
                    }
                }
                Err(e) if e.kind() == ErrorKind::TimedOut => log(&format!("from {from}: {method}: no answer from the engine yet")),
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn padded(text: &str) -> Vec<u8> {
        let mut bytes = text.as_bytes().to_vec();
        bytes.resize((text.len() / 4 + 1) * 4, 0);
        bytes
    }
    fn floats(address: &str, values: &[f32]) -> Vec<u8> {
        let mut bytes = padded(address);
        bytes.extend(padded(&format!(",{}", "f".repeat(values.len()))));
        bytes.extend(values.iter().flat_map(|v| v.to_be_bytes()));
        bytes
    }
    fn bundle(elements: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = b"#bundle\0\0\0\0\0\0\0\0\x01".to_vec();
        for e in elements {
            bytes.extend((e.len() as u32).to_be_bytes());
            bytes.extend(e);
        }
        bytes
    }
    fn asked(method: &'static str, params: &str) -> Result<Request, &'static str> {
        Ok(Request { method, params: params.into() })
    }

    /// Each address as docs/osc.md writes it, one sent, and what it asks for.
    const ADDRESSES: [(&str, &str, &[f32], &str, &str); 10] = [
        ("/note/{key}", "/note/60", &[0.5, 2.0], "notes.send", r#"{"on":true,"key":60,"velocity":0.5,"channel":2}"#),
        ("/controller/{number}", "/controller/64", &[1.0], "notes.controller", r#"{"controller":64,"value":127,"channel":0}"#),
        ("/pad/{pad}", "/pad/15", &[0.25], "pads.play", r#"{"pad":15,"on":true,"velocity":0.25,"channel":0}"#),
        ("/pad/{pad}/pressure", "/pad/3/pressure", &[0.5], "pads.pressure", r#"{"pad":3,"pressure":0.5}"#),
        ("/control/{control}", "/control/7", &[0.75], "controls.set", r#"{"control":7,"value":0.75}"#),
        ("/scene/{scene}", "/scene/2", &[1.0], "scenes.select", r#"{"scene":2}"#),
        ("/transport/play", "/transport/play", &[], "transport.set", r#"{"playing":true}"#),
        ("/transport/stop", "/transport/stop", &[1.0], "transport.set", r#"{"playing":false}"#),
        ("/transport/tempo", "/transport/tempo", &[92.5], "transport.set", r#"{"tempo":92.5}"#),
        ("/panic", "/panic", &[], "notes.panic", "{}"),
    ];

    #[test]
    fn each_address_asks_for_its_method_and_the_document_lists_them_all() {
        for (_, address, values, method, params) in ADDRESSES {
            assert_eq!(requests(&floats(address, values)), [asked(method, params)], "{address}");
        }
        let rows: BTreeSet<(&str, &str)> = include_str!("../../../../docs/osc.md")
            .lines()
            .filter_map(|l| l.strip_prefix("| `/")?.split_once('`'))
            .map(|(address, rest)| (address, rest.split('`').rev().nth(1).unwrap_or("")))
            .collect();
        assert_eq!(rows, ADDRESSES.iter().map(|a| (&a.0[1..], a.3)).collect(), "docs/osc.md's table: each address and its method");
    }

    /// RFC 0039: unauthenticated, so Play and nothing else, by the table that holds apps to their permissions.
    #[test]
    fn every_method_is_plays() {
        for (_, _, _, method, _) in ADDRESSES {
            assert_eq!(crate::rpc::grant(method), Some(crate::rpc::PLAY), "{method}");
        }
    }

    #[test]
    fn releases_and_argument_types() {
        assert_eq!(requests(&floats("/note/60", &[0.0])), [asked("notes.send", r#"{"on":false,"key":60,"velocity":0,"channel":0}"#)]);
        for trigger in ["/scene/2", "/transport/play", "/transport/stop", "/panic"] {
            assert_eq!(requests(&floats(trigger, &[0.0])), [], "{trigger}: a button let go");
        }
        let message = |types: &str, data: &[u8]| [padded("/control/1"), padded(types), data.to_vec()].concat();
        for (types, data, value) in [
            (",i", &1i32.to_be_bytes()[..], "1"),
            (",h", &1i64.to_be_bytes()[..], "1"),
            (",d", &0.1f64.to_be_bytes()[..], "0.1"),
            (",T", &[], "1"),
            (",F", &[], "0"),
            (",I", &[], "1"),
        ] {
            assert_eq!(requests(&message(types, data)), [asked("controls.set", &format!(r#"{{"control":1,"value":{value}}}"#))], "{types}");
        }
        assert_eq!(requests(&padded("/transport/play")), [asked("transport.set", r#"{"playing":true}"#)], "no type tags at all");
    }

    #[test]
    fn a_bundle_keeps_its_order_past_a_message_refused() {
        let inner = bundle(&[floats("/note/64", &[1.0])]);
        let all = requests(&bundle(&[floats("/note/60", &[1.0]), floats("/graph/add", &[1.0]), inner, floats("/panic", &[])]));
        let methods: Vec<_> = all.into_iter().map(|r| r.map(|r| r.method)).collect();
        assert_eq!(methods, [Ok("notes.send"), Err("an address the bridge does not have"), Ok("notes.send"), Ok("notes.panic")]);
    }

    #[test]
    fn hostile_datagrams_are_refused() {
        let string = [padded("/note/60"), padded(",s"), padded("loud")].concat();
        let mut deep = floats("/panic", &[]);
        for _ in 0..1000 {
            deep = bundle(&[deep]);
        }
        let long = "/1".repeat(30_000);
        for bad in [
            &b""[..], b"/", b"#bundle\0", b"\xff\xff\xff\0", b"#bundle\0\0\0\0\0\0\0\0\x01\xff\xff\xff\xff", &string, &deep,
            &floats("/note/60", &[f32::NAN]), &floats("/note/60", &[f32::INFINITY]), &floats("/note/60", &[]), &floats("/note/60", &[1.0; 3]),
            &floats("/note/-1", &[1.0]), &floats("/note/99999999999", &[1.0]), &floats("/note/60/", &[1.0]), &floats("note/60", &[1.0]),
            &floats("/note/6\",\"on", &[1.0]), &floats(&long, &[1.0]),
        ] {
            let found = requests(bad);
            assert!(matches!(found.as_slice(), [Err(_)]), "{:?}: {found:?}", &bad[..bad.len().min(40)]);
        }
        // Every cut of a good datagram, and every byte of it changed: any answer but a panic.
        let good = bundle(&[floats("/note/60", &[1.0, 3.0]), bundle(&[floats("/pad/3/pressure", &[0.5])])]);
        for at in 0..good.len() {
            requests(&good[..at]);
            for byte in 0..=255 {
                let mut changed = good.clone();
                changed[at] = byte;
                requests(&changed);
            }
        }
    }

    /// What reaches the engine of a note sent from this computer: the engine's end answers nothing and closes.
    fn passed(allow: &[&str]) -> (String, Vec<String>) {
        use std::io::Read;
        let (mut engine, end) = crate::local_transport::socket_pair().unwrap();
        let mut client = LocalClient::new();
        client.adopt(end).unwrap();
        engine.shutdown(std::net::Shutdown::Write).unwrap();
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        UdpSocket::bind("127.0.0.1:0").unwrap().send_to(&floats("/note/60", &[1.0]), socket.local_addr().unwrap()).unwrap();
        let allow: Vec<IpAddr> = allow.iter().map(|a| a.parse().unwrap()).collect();
        let mut said = Vec::new();
        assert!(serve(&socket, &allow, &mut client, |line| said.push(line.to_owned())).is_err(), "it ends with the engine");
        drop(client);
        let mut sent = String::new();
        engine.read_to_string(&mut sent).unwrap();
        (sent, said)
    }

    #[test]
    fn only_allowed_addresses_reach_the_engine() {
        assert_eq!(passed(&["192.0.2.1"]), (String::new(), vec!["127.0.0.1 is not allowed".into()]));
        for allow in [&[][..], &["192.0.2.1", "127.0.0.1"]] {
            let (sent, said) = passed(allow);
            assert!(sent.contains("notes.send") && said.is_empty(), "{allow:?}: {sent} {said:?}");
        }
    }
}

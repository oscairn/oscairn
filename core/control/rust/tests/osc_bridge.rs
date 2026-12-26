// SPDX-License-Identifier: AGPL-3.0-or-later
//! The OSC bridge (RFC 0003 step 6) as it runs: the `oscairn-osc` program between a UDP client and a Session's server on
//! its named socket, as the audio renders. An OSC client plays a part, fades it with a control, recalls a scene, sets the
//! transport and ends its notes; junk between them changes nothing, and the bridge ends with the engine.
mod common;
use common::*;
use oscairn_control::{local_transport, JsonRpc, LocalServer};
use std::io::{BufRead, BufReader, Read};
use std::net::UdpSocket;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const BLOCK: usize = 64;
const LIMIT: Duration = Duration::from_secs(10);

/// An OSC message of floats.
fn osc(address: &str, values: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for text in [address.to_owned(), format!(",{}", "f".repeat(values.len()))] {
        bytes.extend(text.as_bytes());
        bytes.resize((bytes.len() / 4 + 1) * 4, 0);
    }
    bytes.extend(values.iter().flat_map(|v| v.to_be_bytes()));
    bytes
}

/// The program, ended with the test.
struct Bridge(Child);
impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Stage {
    s: Rig,
    server: LocalServer,
    began: Instant,
    client: UdpSocket,
}
impl Stage {
    /// A block and the server's poll; the block's peak.
    fn tick(&mut self) -> Res<f32> {
        self.server.poll(&mut self.s.s, self.began.elapsed().as_nanos() as u64);
        std::thread::sleep(Duration::from_micros(200));
        block(&mut self.s, BLOCK).map(|(l, _)| peak(&l))
    }
    fn send(&mut self, datagram: &[u8]) -> Res {
        self.client.send(datagram).map(|_| ()).map_err(|e| e.to_string())
    }
    /// Ticks until `done` (of a block's peak and the Session) holds, for at most LIMIT.
    fn comes(&mut self, what: &str, done: impl Fn(f32, &mut Rig) -> bool) -> Res {
        let end = Instant::now() + LIMIT;
        loop {
            let peak = self.tick()?;
            if done(peak, &mut self.s) {
                return Ok(());
            }
            assert!(Instant::now() < end, "{what}: the last block's peak is {peak}");
        }
    }
    /// 100 blocks in a row without a sound.
    fn silence(&mut self, what: &str) -> Res {
        let (end, mut quiet) = (Instant::now() + LIMIT, 0);
        while quiet < 100 {
            quiet = if self.tick()? < 1e-4 { quiet + 1 } else { 0 };
            assert!(Instant::now() < end, "{what}");
        }
        Ok(())
    }
}

#[test]
fn an_osc_client_plays_and_controls_a_part() -> Res {
    let Some([plugin]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("osc")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let mut rpc = JsonRpc::new();
    let mut ask = |s: &mut Rig, method: &str, params: &str| result(method, &ask(&mut rpc, s, method, params));
    let add = format!(r#"{{"path":{},"name":"synth"}}"#, oscairn_control::json::quote(&plugin));
    let node = number(&ask(&mut s, "graph.add", &add)?, "node")?;
    let part = number(&ask(&mut s, "parts.add", r#"{"name":"Synth"}"#)?, "part")?;
    ask(&mut s, "parts.insert", &format!(r#"{{"part":{part},"index":0,"node":{node}}}"#))?;
    let control = number(&ask(&mut s, "controls.add", r#"{"name":"Fade"}"#)?, "control")?;
    ask(&mut s, "controls.targets", &format!(r#"{{"control":{control},"targets":[{{"kind":"partLevel","part":{part}}}]}}"#))?;
    ask(&mut s, "graph.commit", "{}")?;
    let scene = number(&ask(&mut s, "scenes.add", r#"{"name":"Loud"}"#)?, "scene")?;

    // A short path: a socket's has about 100 bytes.
    let folder = std::env::temp_dir().join(format!("osc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    local_transport::make_private_directory(&folder).map_err(|e| e.to_string())?;
    let endpoint = folder.canonicalize().map_err(|e| e.to_string())?.join("c.sock");
    let mut server = LocalServer::new();
    server.listen(&endpoint).map_err(|e| e.to_string())?;
    let bridge = Command::new(env!("CARGO_BIN_EXE_oscairn-osc"))
        .arg("--socket").arg(&endpoint).args(["--listen", "127.0.0.1:0"])
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut bridge = Bridge(bridge.map_err(|e| e.to_string())?);
    let client = UdpSocket::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let mut stage = Stage { s, server, began: Instant::now(), client };

    // It says where it listens once the engine answered its hello.
    let out = bridge.0.stdout.take().ok_or("no output")?;
    let listening = std::thread::spawn(move || BufReader::new(out).lines().next());
    stage.comes("the bridge listens", |_, _| listening.is_finished())?;
    let line = listening.join().ok().flatten().and_then(Result::ok).ok_or("the bridge ended")?;
    let at = line.split([' ', ',']).nth(2).ok_or(line.clone())?;
    stage.client.connect(at).map_err(|e| format!("{at}: {e}"))?;

    let level = move |s: &mut Rig| s.parts().iter().find(|p| p.id == part as u32).map(|p| p.level);
    assert_eq!(level(&mut stage.s), Some(1.0));
    stage.silence("nothing plays yet")?;
    for junk in [&b""[..], b"#bundle\0", b"/note/60\0\0\0\0,f\0\0", &[0xff; 2000], &osc("/graph/remove", &[1.0]), &osc("/note/200", &[1.0])] {
        stage.send(junk)?;
    }
    stage.send(&osc("/note/60", &[0.9]))?;
    stage.comes("a note sounds, the junk before it past", |peak, _| peak > 0.01)?;
    stage.send(&osc(&format!("/control/{control}"), &[0.0]))?;
    stage.comes("the control takes the part's level down", |_, s| level(s) == Some(0.0))?;
    stage.silence("the part is faded out, its note held")?;
    stage.send(&osc(&format!("/scene/{scene}"), &[1.0]))?;
    stage.comes("the scene brings the part back, its note still held", |peak, s| level(s) == Some(1.0) && peak > 0.01)?;
    stage.send(&osc("/note/60", &[0.0]))?;
    stage.silence("the note ends")?;
    stage.send(&osc("/note/64", &[0.9]))?;
    stage.comes("another note", |peak, _| peak > 0.01)?;
    stage.send(&osc("/panic", &[]))?;
    stage.silence("panic ends it")?;

    stage.send(&osc("/transport/tempo", &[92.5]))?;
    stage.send(&osc("/transport/play", &[1.0]))?;
    stage.send(&osc("/transport/play", &[0.0]))?; // the button let go
    let transport = |s: &mut Rig| JsonRpc::new().dispatch(s, br#"{"jsonrpc":"2.0","id":1,"method":"transport.get"}"#).unwrap_or_default();
    stage.comes("the transport plays at the tempo", |_, s| {
        let now = transport(s);
        now.contains(r#""playing":true"#) && now.contains(r#""tempo":92.5"#)
    })?;
    stage.send(&osc("/transport/stop", &[1.0]))?;
    stage.comes("the transport stops", |_, s| transport(s).contains(r#""playing":false"#))?;

    // The engine gone, the bridge ends and says so.
    drop(stage);
    let end = Instant::now() + LIMIT;
    let ended = loop {
        if let Some(status) = bridge.0.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        assert!(Instant::now() < end, "the bridge ends with the engine");
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut said = String::new();
    bridge.0.stderr.take().ok_or("no errors")?.read_to_string(&mut said).map_err(|e| e.to_string())?;
    assert!(!ended.success() && said.contains("ended: "), "{ended}: {said}");
    let _ = std::fs::remove_dir_all(&folder);
    drop(home);
    Ok(())
}

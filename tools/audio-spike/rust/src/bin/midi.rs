// midir spike (#282): list MIDI inputs, open all, print what arrives for 10 s.
use midir::{Ignore, MidiInput};
use std::time::Duration;
fn main() {
    let mut m = match MidiInput::new("audio-spike") { Ok(m) => m, Err(e) => { println!("MidiInput::new failed: {e}"); return; } };
    m.ignore(Ignore::None);
    let ports = m.ports();
    println!("{} input ports", ports.len());
    for p in &ports { println!("  {:?} id={}", m.port_name(p), p.id()); }
    let mut conns = Vec::new();
    for (i, p) in ports.iter().enumerate() {
        let m = MidiInput::new("audio-spike-in").unwrap();
        match m.connect(p, "in", move |t, b, _| println!("port {i} t={t}us {:02x?}", b), ()) { Ok(c) => conns.push(c), Err(e) => println!("connect {i} failed: {e}") }
    }
    std::thread::sleep(Duration::from_secs(10));
    println!("done, {} connected", conns.len());
}

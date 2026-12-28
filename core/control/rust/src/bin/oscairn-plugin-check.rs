// SPDX-License-Identifier: AGPL-3.0-or-later
//! A third-party plugin through the whole path a musician's sound takes (RFC 0006), on the Rust Session: played in a part,
//! saved to the library and opened again, exported with its build, installed on a fresh device and opened from the plugin
//! store (CLAP: archives do not carry LV2, installed on each device, so an LV2 plugin stops after the export). Opt-in, for
//! plugins not in this repository; core/control/tests/plugin_check.cpp's tool, with its command line and its lines.
//!   oscairn-plugin-check PLUGIN ID synth|effect [--param ID=VALUE] [--juce-state NAME=VALUE]
//!                        [--add-build PLATFORM=PATH] [--keep-archive FILE]
//!                        [--state FILE] [--asset NAME=FILE] [--library FILE] [--sound ITEM]
//!   oscairn-plugin-check --install FILE synth|effect
//!   oscairn-plugin-check PLUGIN ID synth|effect --state-from OLD-BUILD OLD-VERSION [--param ID=VALUE] [--sound-changes]
//! An effect's side inputs are fed a second signal, wired as Part Edit's Sidechain does; the output names them.
//! docs/plugin-porting.md says what each option checks. Prints one line per check ("ok: ..." or "FAIL: ..."), then PASSED or
//! FAILED; exit 1 on a failure, 2 for a bad command line.

use oscairn_clap_host::{discovery, Instance};
use oscairn_control::files::library::LibraryQuery;
use oscairn_control::files::repository::older;
use oscairn_control::files::versions::PluginVersion;
use oscairn_control::files::{build_inside, real_folder, written};
use oscairn_control::json::{self, Value};
use oscairn_control::rpc::field_name;
use oscairn_control::session::{
    Budget, ChainPlace, DeviceRule, EndpointKind, ExportSigning, InputKind, InstallError, MidiEndpoint, PartInput, PartMidiOut, SessionAudio, VersionError, VersionJob, Wire, GRAPH_INPUT,
};
use oscairn_control::Session;
use oscairn_engine_core::graph::Port;
use oscairn_engine_core::plugin::Plugin;
use oscairn_engine_core::transport::HostTransport;
use oscairn_engine_core::Event;
use oscairn_package::manifest::Kind;
use oscairn_package::read::{read_manifest, PartState, Selection};
use oscairn_package::rules::{platform, plugin_folder_name};
use oscairn_package::Container;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

type Res<T = ()> = Result<T, String>;

const BLOCK: u32 = 256;
const RATE: u32 = 48000;
const SECONDS: u32 = 2;
const SIDE_PORT: u32 = 1; // the audio input port the side inputs are fed from (wire_sidechains)

static FAILURES: AtomicU32 = AtomicU32::new(0);
static IN_SOUND: AtomicBool = AtomicBool::new(false); // --sound: the part came from a library Sound
static CONTENT: AtomicBool = AtomicBool::new(false); // --state or --asset given: a silent render says the content made no sound
static OFFLINE: AtomicBool = AtomicBool::new(false); // clap.render offline (choose_mode)
static BUNDLE_IDS: Mutex<Vec<String>> = Mutex::new(Vec::new()); // every plugin id the bundle's factory lists, for its Layouts/ folders

fn check(ok: bool, what: &str) {
    println!("{}: {what}", if ok { "ok" } else { "FAIL" });
    if !ok {
        FAILURES.fetch_add(1, SeqCst);
    }
}
fn failures() -> u32 {
    FAILURES.load(SeqCst)
}

/// C's `%g` with `precision` significant digits.
fn g(x: f64, precision: usize) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x < 0.0 { "-inf" } else { "inf" }.into();
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0" } else { "0" }.into();
    }
    let p = precision.max(1);
    let trimmed = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s.to_owned() };
    let scientific = format!("{:.*e}", p - 1, x);
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if exponent < -4 || exponent >= p as i32 {
        format!("{}e{}{:02}", trimmed(mantissa), if exponent < 0 { '-' } else { '+' }, exponent.abs())
    } else {
        trimmed(&format!("{:.*}", (p as i32 - 1 - exponent).max(0) as usize, x))
    }
}
/// std::to_string(double): `%f`.
fn f6(x: f64) -> String {
    if x.is_nan() {
        "nan".into()
    } else {
        format!("{x:.6}")
    }
}

fn read(f: &Path) -> Vec<u8> {
    std::fs::read(f).unwrap_or_default()
}
fn write(f: &Path, bytes: &[u8]) {
    let _ = std::fs::write(f, bytes);
}
fn device(home: &Path) -> Res {
    std::fs::create_dir_all(home).map_err(|e| format!("{}: {e}", home.display()))?;
    std::env::set_var("OSCAIRN_DATA_HOME", home);
    Ok(())
}
fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}
/// std::filesystem::absolute: the working folder in front of a relative path, nothing else changed.
fn absolute(p: &str) -> PathBuf {
    let p = Path::new(p);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    std::env::current_dir().map_or_else(|_| p.to_path_buf(), |cwd| cwd.join(p))
}
fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// state_files::TemporaryDirectory: a folder of its own, removed with everything in it.
struct Temp {
    path: PathBuf,
}
impl Temp {
    fn new() -> Res<Temp> {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(".oscairn-state-{}-{nanos:x}", std::process::id()));
        std::fs::create_dir_all(&path).map_err(|_| "Cannot create state working directory".to_owned())?;
        Ok(Temp { path: std::fs::canonicalize(&path).unwrap_or(path) })
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A Session and its audio half, the stereo input and the main output the check renders through.
struct Rig {
    audio: SessionAudio,
    s: Session,
}
impl std::ops::Deref for Rig {
    type Target = Session;
    fn deref(&self) -> &Session {
        &self.s
    }
}
impl std::ops::DerefMut for Rig {
    fn deref_mut(&mut self) -> &mut Session {
        &mut self.s
    }
}
fn new_session() -> Res<Rig> {
    let mut s = Session::with_layout(f64::from(RATE), BLOCK, vec![Port { id: 0, channels: 2 }, Port { id: SIDE_PORT, channels: 2 }], vec![Port { id: 0, channels: 2 }])?;
    if OFFLINE.load(SeqCst) {
        s.set_offline(true)?;
    }
    s.use_own_assets(); // no host lends a sample store to this process
    let audio = s.take_audio().ok_or("no audio half")?;
    Ok(Rig { audio, s })
}

/// What a render played: interleaved stereo, the note ons its parts sent to MIDI out, and every MIDI message they sent out with
/// its block (a note effect's output).
#[derive(Default)]
struct Rendered {
    audio: Vec<f32>,
    note_ons: u32,
    sent: Vec<String>,
}

/// Two seconds: notes at .1 to .6 s and .8 to 1.1 s for a synth; for an effect a two-tone signal that drops at .6 s and stops
/// at 1.2 s, and for its side inputs (wire_sidechains) a 110 Hz sawtooth, rich in harmonics, as loud and as long. Interleaved stereo.
/// A note effect also has the transport, at 120 BPM from beat 0 to 1.5 s in every render, as a sequencer makes its own notes
/// from it; the stop ends them, so the next render starts as this one did.
fn render(s: &mut Rig, synth: bool, dry: bool) -> Res<Rendered> {
    let n = BLOCK as usize;
    let (mut in_l, mut in_r, mut side, mut l, mut r) = (vec![0f32; n], vec![0f32; n], vec![0f32; n], vec![0f32; n], vec![0f32; n]);
    let mut out = Rendered::default();
    let rate = f64::from(RATE);
    let note_effect = is_note_effect(s)?;
    let mut at = 0;
    while at < RATE * SECONDS {
        let mut events = Vec::new();
        for (i, time) in [0.1, 0.6, 0.8, 1.1].into_iter().enumerate().filter(|_| synth) {
            let t = (time * rate) as u32;
            if t >= at && t < at + BLOCK {
                events.push(Event::note(i % 2 == 0, if i < 2 { 60 } else { 67 }, 0.8, t - at, 0, 0));
            }
        }
        for (i, ((a, b), key)) in in_l.iter_mut().zip(&mut in_r).zip(&mut side).enumerate() {
            let t = f64::from(at + i as u32) / rate;
            let v = if t < 1.2 {
                ((0.2 * (std::f64::consts::TAU * 220.0 * t).sin() + 0.1 * (std::f64::consts::TAU * 1700.0 * t).sin()) * if t < 0.6 { 1.0 } else { 0.25 }) as f32
            } else {
                0.0
            };
            *a = v;
            *b = v;
            *key = if t < 1.2 { ((2.0 * (110.0 * t).fract() - 1.0) * if t < 0.6 { 0.3 } else { 0.075 }) as f32 } else { 0.0 };
        }
        s.service()?;
        if note_effect {
            let seconds = f64::from(at) / rate;
            s.audio.follow_host(Some(HostTransport { playing: seconds < 1.5, tempo: Some(120.0), beats: Some(seconds * 2.0), ..HostTransport::default() }));
        }
        let outputs = [l.as_mut_ptr(), r.as_mut_ptr()];
        let ok = if synth { s.audio.process_with(&[], &outputs, BLOCK, &events, &[], &[]) } else { s.audio.process_with(&[in_l.as_ptr(), in_r.as_ptr(), side.as_ptr(), side.as_ptr()], &outputs, BLOCK, &events, &[], &[]) };
        if !ok {
            check(false, "render");
            return Ok(out);
        }
        for i in 0..n {
            let at_i = |v: &[f32]| v.get(i).copied().unwrap_or(0.0);
            out.audio.push(if dry { at_i(&in_l) } else { at_i(&l) });
            out.audio.push(if dry { at_i(&in_r) } else { at_i(&r) });
        }
        for m in s.audio.midi_output() {
            out.note_ons += u32::from(m.size == 3 && m.bytes.first().is_some_and(|b| b & 0xF0 == 0x90) && m.bytes.get(2).is_some_and(|&v| v > 0));
            let mut message = format!("{at}:");
            for b in m.bytes.iter().take(usize::from(m.size).min(3)) {
                message += &format!(" {b}");
            }
            out.sent.push(message);
        }
        at += BLOCK;
    }
    Ok(out)
}
fn rms(a: &[f32]) -> f64 {
    if a.is_empty() {
        return 0.0;
    }
    (a.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>() / a.len() as f64).sqrt()
}
fn difference(a: &[f32], b: &[f32]) -> f64 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 1.0;
    }
    (a.iter().zip(b).map(|(&x, &y)| (f64::from(x) - f64::from(y)).powi(2)).sum::<f64>() / n as f64).sqrt()
}
fn finite(a: &[f32]) -> bool {
    a.iter().all(|x| x.is_finite())
}

/// The first node of the Performance, as graph.get lists it.
struct NodeInfo {
    id: u32,
    path: String,
    plugin_id: String,
    version: String,
    features: Vec<String>,
    note_inputs: u32,
    note_outputs: u32,
    no_audio_outputs: bool,
}
fn first_node(s: &Session) -> Res<NodeInfo> {
    let (id, n) = s.graph().nodes().find(|(id, _)| !s.leaving().contains(id)).ok_or("vector::at")?;
    let (path, plugin_id, version, features) = n.host.descriptor(|d| {
        let t = |c: &std::ffi::CString| c.to_string_lossy().into_owned();
        (t(&d.path), t(&d.id), t(&d.version), d.features.iter().map(t).collect::<Vec<_>>())
    });
    Ok(NodeInfo {
        id,
        path,
        plugin_id,
        version,
        features,
        note_inputs: n.host.note_input_ports(),
        note_outputs: n.host.note_output_ports(),
        no_audio_outputs: n.host.ports(false, <[_]>::is_empty),
    })
}
fn is_note_effect(s: &Session) -> Res<bool> {
    let n = first_node(s)?;
    Ok(n.features.iter().any(|f| f == "note-effect") || (n.note_inputs > 0 && n.note_outputs > 0 && n.no_audio_outputs))
}
/// A render's check: sound, or for a note effect the notes it sent on.
fn plays(r: &Rendered, note_effect: bool, what: &str) {
    let level = rms(&r.audio);
    if note_effect {
        check(r.note_ons > 0, &format!("{what} (transforms notes): {} note ons out", r.note_ons));
    } else if CONTENT.load(SeqCst) && finite(&r.audio) && level <= 1e-6 {
        check(false, &format!("{what}: the content (state and assets) did not produce sound: rms {}", f6(level)));
    } else {
        check(finite(&r.audio) && level > 1e-6, &format!("{what}: rms {}", f6(level)));
    }
}
/// An effect's side inputs (every audio input but its main one) fed the check's sidechain signal by wires, as Part Edit's
/// Sidechain makes them: a vocoder or a ducker at 100% wet is silent, or does nothing, without one (#830). Saved with the part.
fn wire_sidechains(s: &mut Session, node: u32) -> Res {
    let ports = s.graph().node(node).ok_or("no such node")?.host.ports(true, |ports| ports.iter().map(|p| (p.id, p.name.to_string_lossy().into_owned(), p.channels, p.flags & 1 != 0)).collect::<Vec<_>>()); // bit 0: CLAP's main flag
    let main = ports.iter().position(|p| p.3).unwrap_or(0);
    for (_, (port, name, channels, _)) in ports.into_iter().enumerate().filter(|&(i, ref p)| i != main && p.2 > 0) {
        s.connect_ports(Wire { from: GRAPH_INPUT, to: node, from_port: SIDE_PORT, to_port: port, channels: (0..channels).map(|c| (c % 2, c)).collect(), ..Wire::default() })?;
        println!("side input {port} ({name}): fed a 110 Hz sawtooth");
    }
    Ok(())
}
/// A MIDI output for a part's MIDI out to reach, so a note effect's notes can be seen.
fn midi_output(s: &mut Session) {
    s.set_midi_outputs(vec![MidiEndpoint { kind: EndpointKind::Usb, source: 1, name: "Check".into(), port: 0 }]);
}
fn midi_out_all() -> PartMidiOut {
    PartMidiOut { devices: vec![DeviceRule::default()], channel: 0 }
}
fn audio_input() -> PartInput {
    PartInput { kind: InputKind::Audio, port: 0, ..PartInput::default() }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}
/// JUCE's binary XML: "VC2!", the text's size with its terminator (32-bit little-endian), the text.
fn set_juce_attribute(state: &mut Vec<u8>, name: &str, value: &str) -> bool {
    if state.len() < 8 || !state.starts_with(b"VC2!") {
        return false;
    }
    let mut xml = state.get(8..).unwrap_or_default().to_vec();
    if let Some(end) = xml.iter().position(|&b| b == 0) {
        xml.truncate(end);
    }
    let Some(at) = find(&xml, format!(" {name}=\"").as_bytes()) else { return false };
    let from = at + name.len() + 3;
    let to = xml.get(from..).and_then(|rest| rest.iter().position(|&b| b == b'"')).map_or(xml.len(), |p| from + p);
    xml.splice(from..to, value.bytes());
    let mut out = b"VC2!".to_vec();
    out.extend_from_slice(&(xml.len() as u32 + 1).to_le_bytes());
    out.extend(xml);
    out.push(0);
    *state = out;
    true
}

fn copy_tree(from: &Path, to: &Path) -> Res {
    let io = |e: std::io::Error| format!("copy: {e}: \"{}\", \"{}\"", from.display(), to.display());
    if std::fs::metadata(from).map_err(io)?.is_dir() {
        std::fs::create_dir_all(to).map_err(io)?;
        for e in std::fs::read_dir(from).map_err(io)?.flatten() {
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ()).map_err(io)
    }
}
/// Every regular file under `folder`, links not followed; an error when the folder cannot be read.
fn files_under(folder: &Path) -> Res<Vec<PathBuf>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(folder).map_err(|e| format!("directory iterator cannot open directory: {e}: \"{}\"", folder.display()))?.flatten() {
        match e.file_type() {
            Ok(t) if t.is_dir() => out.extend(files_under(&e.path())?),
            Ok(t) if t.is_file() => out.push(e.path()),
            _ => {}
        }
    }
    Ok(out)
}
/// A package of format 4 (RFC 0050) written from `root`, its manifest's listing and sizes placeholders the writer fills in.
fn write_package(archive: &Path, manifest: &str, root: &Path) -> Res {
    let manifest = oscairn_package::Manifest::parse(manifest.as_bytes()).map_err(|e| e.to_string())?;
    oscairn_package::write::write(archive, &manifest, &[root.to_path_buf()], None).map(|_| ()).map_err(|e| e.to_string())
}
const LISTING: &str = r#""listing":{"sha256":"0000000000000000000000000000000000000000000000000000000000000001","size":1}"#;

/// The sample item types as a library package declares them (core/control/types), so the samples install as any package's do.
fn sample_archive(archive: &Path, assets: &[(String, String)], stage: &Path) -> Res {
    let types = option_env!("OSCAIRN_SAMPLE_TYPES_DIR").ok_or("this build has no OSCAIRN_SAMPLE_TYPES_DIR: the sample item types")?;
    std::fs::create_dir_all(stage.join("Types")).map_err(|e| e.to_string())?;
    copy_tree(Path::new(types), &stage.join("Types").join("org.oscairn.sample-types"))?;
    for (name, file) in assets {
        let f = Path::new(file);
        let extension = f.extension().map(|e| e.to_string_lossy().into_owned());
        if !matches!(extension.as_deref(), Some("osp" | "owf")) {
            return Err(format!("--asset {name}: only samples (.osp) and waveforms (.owf) are supported, not {}", name_of(f)));
        }
        let entry = format!("{}/{}", if extension.as_deref() == Some("osp") { "Items/org.oscairn.sample-types.sample" } else { "Items/org.oscairn.sample-types.waveform" }, name_of(f));
        let to = stage.join(&entry);
        std::fs::create_dir_all(to.parent().unwrap_or(stage)).map_err(|e| e.to_string())?;
        std::fs::copy(f, &to).map_err(|e| format!("copy_file: {e}: \"{file}\", \"{}\"", to.display()))?;
    }
    let manifest = format!(
        r#"{{"format":"oscairn.package","version":4,"id":"check-content","name":"Check content","release":"1","plugins":[],"parts":[{{"kind":"library","role":"required","id":"check-content","version":"1","name":"Check content",{LISTING},"installed":1,"items":[]}}]}}"#
    );
    write_package(archive, &manifest, stage)
}
/// The plugin as a plugin package, as oscairn-sign plugin-package makes one (its license is a stand-in: only this check installs it).
fn plugin_package(archive: &Path, plugin: &str, id: &str, version: &str, stage: &Path) -> Res {
    // Format 4 (RFC 0050): one build part for this platform, the bundle at the top of its folder.
    let build = Path::new(plugin);
    std::fs::create_dir_all(stage).map_err(|e| e.to_string())?;
    copy_tree(build, &stage.join(name_of(build)))?;
    let (id_j, version_j) = (json::quote(id), json::quote(version));
    let plugin4 = format!(r#"{{"format":"clap","id":{id_j},"version":{version_j}"#);
    let digest = oscairn_package::write::bundle_digest(build).map_err(|e| e.to_string())?;
    let manifest = format!(
        r#"{{"format":"oscairn.package","version":4,"id":{id_j},"name":{id_j},"release":{version_j},"license":"MIT","plugins":[{plugin4},"name":{id_j}}}],"parts":[{{"kind":"build","role":"required","platform":{},"license":"MIT",{LISTING},"installed":1,"builds":[{plugin4},"path":{},"sha256":{},"signatures":[]}}]}}]}}"#,
        json::quote(&platform()),
        json::quote(&name_of(build)),
        json::quote(&digest)
    );
    write_package(archive, &manifest, stage)
}
/// Opened without a stand-in: the plugin itself, not a silent placeholder.
fn opened(s: &Session, what: &str) {
    let why: String = s.session_status().failures.iter().map(|f| format!(" {}: {}", f.name, f.reason)).collect();
    check(why.is_empty(), &format!("{what}{why}"));
}
/// The settings a Performance saves. A read-only parameter is an output (a meter, a count of late reads), not a setting: it is
/// left out of every comparison and listed by `outputs`.
fn read_only(flags: u32) -> bool {
    flags & clap_sys::ext::params::CLAP_PARAM_IS_READONLY != 0
}
fn values(s: &Session, node: u32) -> Res<Vec<f64>> {
    s.parameters(node)?.iter().filter(|p| !read_only(p.flags)).map(|p| s.parameter(node, p.id)).collect()
}
fn outputs(s: &Session, node: u32, when: &str) -> Res {
    for p in s.parameters(node)?.iter().filter(|p| read_only(p.flags)) {
        println!("read-only parameter {} ({}) {when}: {} (an output, not compared)", p.id, p.name.to_string_lossy(), g(s.parameter(node, p.id)?, 6));
    }
    Ok(())
}

/// clap.render (RFC 0006's check renders faster than real time): when the plugin offers it and has no hard real-time requirement,
/// every Session of the check tells it offline, so a plugin that waits for its streams does. Asked of an instance of the plugin
/// made here, as the host does; otherwise the check renders as it always has.
fn choose_mode(plugin: &str, id: &str) {
    let mut why = "no clap.render extension".to_owned();
    let ids = discovery::inspect(Path::new(plugin), false, None).plugins.into_iter().map(|p| p.id).collect();
    *BUNDLE_IDS.lock().unwrap_or_else(PoisonError::into_inner) = ids;
    if let Ok(instance) = Instance::load(plugin, id, f64::from(RATE), BLOCK, false, 0) {
        match instance.render_requirement() {
            Some(true) => why = "clap.render says it has a hard real-time requirement".into(),
            Some(false) => {
                OFFLINE.store(true, SeqCst);
                why.clear();
            }
            None => {}
        }
    }
    if why.is_empty() {
        println!("render mode: clap.render offline (the plugin offers clap.render with no hard real-time requirement)");
    } else {
        println!("render mode: real time, as before ({why})");
    }
}

/// The widget checker: oscairn-ui built with widgets (RFC 0051), OSCAIRN_WIDGET_CHECK or the one this build made.
fn widget_checker() -> Option<PathBuf> {
    if let Some(env) = std::env::var_os("OSCAIRN_WIDGET_CHECK").filter(|e| !e.is_empty()) {
        return Some(PathBuf::from(env));
    }
    option_env!("OSCAIRN_UI_BINARY").map(PathBuf::from).filter(|p| p.is_file())
}
fn slint_files(folder: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(folder) else { return 0 };
    let mut files = 0;
    for e in entries {
        let Ok(e) = e else { break };
        match e.file_type() {
            Ok(t) if t.is_dir() => files += slint_files(&e.path()),
            Ok(_) => files += usize::from(e.path().extension().is_some_and(|x| x == "slint")),
            Err(_) => break,
        }
    }
    files
}
fn drain<R: Read + Send + 'static>(mut pipe: R) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let (mut out, mut buffer) = (Vec::new(), [0u8; 4096]);
        loop {
            match pipe.read(&mut buffer) {
                Ok(0) | Err(_) => return out,
                Ok(n) => {
                    if out.len() < 1 << 20 {
                        out.extend_from_slice(buffer.get(..n).unwrap_or_default());
                    }
                }
            }
        }
    })
}
/// A layout's widgets (RFC 0051 step 5, #625), checked by the Rust widget checker (oscairn-ui --check-widgets: the runtime's own
/// loader, audit and limits) in a child process: 5 s for each widget file in the folder, at most 256 MiB of memory, its stderr
/// kept for the report. Its lines are this check's: ok, FAIL or warning.
fn widget_check(layout: &Path) {
    const MOST: u64 = 256 << 20;
    let name = name_of(layout);
    let Some(ui) = widget_checker() else {
        println!("warning: widgets of {name} not checked: no oscairn-ui built with widgets (set OSCAIRN_WIDGET_CHECK to one)");
        return;
    };
    let files = slint_files(&layout.parent().unwrap_or(Path::new("")).join("widgets"));
    let seconds = 5 * files.clamp(1, 32) as u64;
    let (mut late, mut big) = (false, false);
    let (mut code, mut how) = (0, String::new());
    let (mut said, mut errors) = (Vec::new(), Vec::new());
    match Command::new(&ui).arg("--check-widgets").arg(layout).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Err(e) => {
            if cfg!(windows) {
                check(false, &format!("widgets of {name}: the widget check could not start (error {})", e.raw_os_error().unwrap_or(0)));
                return;
            }
            code = 127; // as an exec that failed ends
        }
        Ok(mut child) => {
            let readers = (child.stdout.take().map(drain), child.stderr.take().map(drain));
            let deadline = Instant::now() + Duration::from_secs(seconds);
            let status = loop {
                if let Ok(Some(status)) = child.try_wait() {
                    break Some(status);
                }
                big = oscairn_control::resident_bytes(child.id()) > MOST;
                late = Instant::now() >= deadline;
                if big || late {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            if let Some(status) = status {
                match status.code() {
                    Some(c) => code = c,
                    None => {
                        #[cfg(unix)]
                        {
                            use std::os::unix::process::ExitStatusExt;
                            how = format!("signal {}", status.signal().unwrap_or(0));
                        }
                        #[cfg(not(unix))]
                        {
                            how = "signal 0".into();
                        }
                    }
                }
            }
            said = readers.0.and_then(|h| h.join().ok()).unwrap_or_default();
            errors = readers.1.and_then(|h| h.join().ok()).unwrap_or_default();
        }
    }
    let said = String::from_utf8_lossy(&said).replace('\r', "");
    let (mut failed, mut answered) = (false, false);
    for line in said.lines() {
        if let Some(ok) = line.strip_prefix("ok: ") {
            check(true, ok);
            answered = true;
        } else if let Some(bad) = line.strip_prefix("FAIL: ") {
            check(false, bad);
            failed = true;
            answered = true;
        } else if line.starts_with("warning: ") {
            println!("{line}");
            answered = true;
        }
    }
    let tail = String::from_utf8_lossy(errors.get(errors.len().saturating_sub(600)..).unwrap_or_default()).replace('\r', "");
    if big {
        check(false, &format!("widgets of {name}: the widget check used more than 256 MiB"));
    } else if late {
        check(false, &format!("widgets of {name}: the widget check took longer than {seconds} s"));
    } else if !how.is_empty() || (code != 0 && !failed) {
        check(false, &format!("widgets of {name}: the widget check ended abnormally ({}): {tail}", if how.is_empty() { format!("status {code}") } else { how }));
    } else if !answered {
        check(false, &format!("widgets of {name}: the widget check said nothing of them"));
    }
}

struct Picker {
    id: String,
    kind: String,
}
/// The layout validator has already checked the document before this is called. Walk its JSON rather than searching text:
/// pickers can be nested in pages, details and widget fallbacks.
fn collect_pickers(value: &Value, out: &mut Vec<Picker>) {
    match value {
        Value::Object(members) => {
            if let Some(Value::String(element)) = value.member("element") {
                if element == "item-picker" {
                    if let (Some(Value::String(id)), Some(Value::String(kind))) = (value.member("id"), value.member("type")) {
                        out.push(Picker { id: id.clone(), kind: kind.clone() });
                    }
                }
            }
            members.iter().for_each(|(_, v)| collect_pickers(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| collect_pickers(v, out)),
        _ => {}
    }
}
/// The feeds a valid layout names: each widget's `data` and each led's `feed`.
fn collect_feeds(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(members) => {
            match value.member("element") {
                Some(Value::String(e)) if e == "widget" => {
                    if let Some(Value::Array(data)) = value.member("data") {
                        out.extend(data.iter().filter_map(|d| if let Value::String(d) = d { Some(d.clone()) } else { None }));
                    }
                }
                Some(Value::String(e)) if e == "led" => {
                    if let Some(Value::String(feed)) = value.member("feed") {
                        out.push(feed.clone());
                    }
                }
                _ => {}
            }
            members.iter().for_each(|(_, v)| collect_feeds(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| collect_feeds(v, out)),
        _ => {}
    }
}
fn feeds_in(text: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    if json::preflight(text, 40).is_none() {
        if let Some(doc) = json::parse(text) {
            collect_feeds(&doc, &mut out);
        }
    }
    out
}
fn pickers_in(text: &[u8]) -> Vec<Picker> {
    let mut out = Vec::new();
    if json::preflight(text, 40).is_none() {
        if let Some(doc) = json::parse(text) {
            collect_pickers(&doc, &mut out);
        }
    }
    out
}

fn layout_params(parameters: &[oscairn_clap_host::Parameter]) -> Vec<oscairn_layout::Param> {
    parameters
        .iter()
        .map(|p| oscairn_layout::Param {
            id: p.id,
            name: p.name.to_string_lossy().into_owned(),
            module: p.module.to_string_lossy().into_owned(),
            field: field_name(p.field),
            index: u64::from(p.index),
            stepped: p.flags & clap_sys::ext::params::CLAP_PARAM_IS_STEPPED != 0,
            view: u64::from(p.view),
            hidden: p.flags & clap_sys::ext::params::CLAP_PARAM_IS_HIDDEN != 0,
        })
        .collect()
}
fn load_plugin(build: &str, id: &str) -> Res<Plugin> {
    Plugin::load(build, id, f64::from(RATE), BLOCK, OFFLINE.load(SeqCst), 0, None).map_err(|f| f.message)
}
fn alike(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// A plugin's layout files (RFC 0048, "Layout files: a plugin's screen as data"; docs/layout-file.md, schema
/// docs/layout-file.schema.json): versioned JSON files, one per screen mode, in a Layouts/ folder beside its build, checked at
/// install so a file can never crash the host that draws it. Each *.json there must match the schema, name a rich view
/// oscairn.ui draws and a screen mode the RFC defines, and bind only parameters the plugin really declares (by module path,
/// oscairn.ui field and index); a problem is refused, naming the file, the JSON path and the trouble. A plugin with no Layouts/
/// folder carries no layout and is not touched. In a bundle of several plugins, Layouts/<plugin id>/ holds one plugin's files
/// (#699), checked for that plugin; a folder there whose name cannot be a plugin id is refused, but for widgets/, and so is a
/// link, and a folder that is the id but for case.
fn layout_check(parameters: &[oscairn_layout::Param], build: &Path, id: &str, declared: Option<&BTreeSet<String>>, host: Option<&Plugin>) -> Res {
    let layouts = oscairn_layout::folder(build, ""); // no id: the plain folder
    if std::fs::symlink_metadata(&layouts).is_ok_and(|m| m.file_type().is_symlink()) {
        check(false, &format!("layout folder {} is a link: a layout folder is never one", layouts.display()));
        return Ok(());
    }
    if !std::fs::metadata(&layouts).is_ok_and(|m| m.is_dir()) {
        return Ok(()); // no layout files in this plugin
    }
    let own = oscairn_layout::folder(build, id);
    let listing = |e: std::io::Error, folder: &Path| format!("directory iterator cannot open directory: {e}: \"{}\"", folder.display());
    // A link anywhere is refused (one plugin's folder must not read another's files); a folder's name is compared as listed, so
    // one a case-insensitive file system (macOS, Windows) would match, but a device would not, is refused.
    let folders = |inside: &Path, top: bool| -> Res {
        for e in std::fs::read_dir(inside).map_err(|e| listing(e, inside))?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let at = shown(&text(&e.path()), build);
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_symlink() {
                check(false, &format!("layout entry {at} is a link: links are never followed"));
                continue;
            }
            if !kind.is_dir() || name == "widgets" {
                continue; // RFC 0051's widget files beside these layouts
            }
            if alike(&name, "widgets") {
                check(false, &format!("layout folder {at}: write widgets/ in lower case"));
                continue;
            }
            if !top {
                continue;
            }
            if !oscairn_layout::folder_name_ok(&name) {
                check(false, &format!("layout folder {at}: not a plugin id (letters, digits, '.', '-' and '_', at most 128, not ending in a dot)"));
                continue;
            }
            if name != id && alike(&name, id) {
                check(false, &format!("layout folder {at}: not {id}, which differs only in case; a device reads names exactly"));
                continue;
            }
            if name == id {
                check(true, &format!("layout folder {at} is {id}'s"));
            } else {
                let ids = BUNDLE_IDS.lock().unwrap_or_else(PoisonError::into_inner);
                if !ids.is_empty() && !ids.contains(&name) {
                    println!("warning: layout folder {at} names no plugin of this bundle; its files are never read");
                }
            }
        }
        Ok(())
    };
    folders(&layouts, true)?;
    if own != layouts {
        folders(&own, false)?;
    }
    let mut files = Vec::new();
    for e in std::fs::read_dir(&own).map_err(|e| listing(e, &own))?.flatten() {
        if e.path().extension().is_some_and(|x| x == "json") && e.file_type().is_ok_and(|t| t.is_file()) {
            files.push(text(&e.path()));
        }
    }
    files.sort();
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    let mut pickers = Vec::new();
    let mut named_feeds: Vec<(String, String)> = Vec::new(); // (file, feed)
    for file in &files {
        let body = read(Path::new(file));
        // Each layout file is an alternative screen-size layout for this plugin (e.g. organ.json and organ-compact.json), so
        // picker IDs must be unique within a file, not across screen-size files.
        let problem = oscairn_layout::check(&body, &name_of(Path::new(file)), parameters).err().unwrap_or_default();
        check(problem.is_empty(), &format!("layout {file}{}", if problem.is_empty() { " is valid".to_owned() } else { format!(": {problem}") }));
        if !problem.is_empty() {
            continue;
        }
        named_feeds.extend(feeds_in(&body).into_iter().map(|f| (file.clone(), f)));
        let found = pickers_in(&body);
        for picker in &found {
            match seen.get(&picker.id) {
                Some(kind) => {
                    if *kind != picker.kind {
                        check(false, &format!("layout {file}: item-picker \"{}\" uses type \"{}\" but another layout file uses \"{kind}\"", picker.id, picker.kind));
                    }
                }
                None => {
                    seen.insert(picker.id.clone(), picker.kind.clone());
                    pickers.push(Picker { id: picker.id.clone(), kind: picker.kind.clone() });
                }
            }
        }
        if let Some(declared) = declared {
            for picker in found.iter().filter(|p| !declared.contains(&p.kind)) {
                check(false, &format!("layout {file}: item-picker \"{}\" type \"{}\" is not declared by the package or its dependencies", picker.id, picker.kind));
            }
        }
        // Its widgets (RFC 0051), once the file is valid: a file naming none is not run.
        if find(&body, b"\"widget\"").is_some() {
            widget_check(Path::new(file));
        }
    }
    if pickers.is_empty() && named_feeds.is_empty() {
        return Ok(());
    }
    let loaded;
    let choice = match host {
        Some(h) => h,
        None => {
            loaded = load_plugin(&text(build), id)?;
            &loaded
        }
    };
    // RFC 0051: a widget's `data` and an led's `feed` name feeds the plugin declares in oscairn.widget-data/draft-1.
    for (file, feed) in &named_feeds {
        if choice.widget_feed(feed, None).is_none() {
            check(false, &format!("layout {file}: feed \"{feed}\" is not one of the plugin's oscairn.widget-data feeds"));
        }
    }
    if pickers.is_empty() {
        return Ok(());
    }
    // RFC 0052: a picker needs draft 1, and NULL must select its built-in without a refusal.
    let item_choice = choice.has_item_choice();
    let b = build.display();
    check(item_choice, &format!("layout {b}{}", if item_choice { " answers oscairn.item-choice/draft-1" } else { " has an item-picker but does not answer oscairn.item-choice/draft-1" }));
    if !item_choice {
        return Ok(());
    }
    for picker in &pickers {
        match choice.set_item(&picker.id, &picker.kind, None).and_then(|()| choice.get_item(&picker.id)) {
            Ok(current) => check(
                current.is_none(),
                &format!(
                    "layout {b}{}",
                    if current.is_some() { format!(": get_item after set_item(NULL) returned a choice for \"{}\"", picker.id) } else { ": get_item after set_item(NULL) returned the built-in".to_owned() }
                ),
            ),
            Err(e) => check(false, &format!("layout {b}: set_item(NULL) for picker \"{}\" was refused: {}", picker.id, e.message)),
        }
    }
    Ok(())
}
/// A layout folder's path as std::filesystem writes it: Path::parent drops a `.` that parent_path keeps ("a/./b.clap" -> "a/.").
fn shown(path: &str, build: &Path) -> String {
    let raw = text(build);
    match (raw.rsplit_once('/'), build.parent().map(text)) {
        (Some((raw_parent, _)), Some(parent)) if !build.is_dir() && parent != raw_parent => path.replacen(&parent, raw_parent, 1),
        _ => path.to_owned(),
    }
}
fn has_layout_files(build: &Path, id: &str) -> bool {
    for folder in [oscairn_layout::folder(build, ""), oscairn_layout::folder(build, id)] {
        match std::fs::symlink_metadata(&folder) {
            Ok(m) if m.file_type().is_symlink() => return true, // let layout_check refuse the link
            Ok(m) if m.is_dir() => {}
            _ => continue,
        }
        if let Ok(entries) = std::fs::read_dir(&folder) {
            if entries.flatten().any(|e| e.path().extension().is_some_and(|x| x == "json")) {
                return true;
            }
        }
    }
    false
}

/// Check a package before installing it. Format 4's required library parts are the only own declarations that count; a
/// dependency's installed type must belong to that dependency.
fn check_package_layouts(archive: &Path) -> Res {
    let io = |e: oscairn_package::Error| e.to_string();
    // Not a package of format 4 (a file that is not there, not a zip): the C++ read it as format 3 and said it was no zip archive.
    let container = match Container::open(archive) {
        Ok(c) => c,
        Err(e) => {
            let said = e.to_string();
            return Err(if matches!(e, oscairn_package::Error::Io(..)) || said.contains("it is not a zip file") || said.contains("an entry that is not library.json") {
                "not a usable Oscairn archive: it is not a zip archive".to_owned()
            } else {
                said
            });
        }
    };
    let (manifest, _) = read_manifest(&container).map_err(io)?;
    let temp = Temp::new()?;
    let optional = manifest.parts.iter().filter(|p| p.optional && container.has(&p.listing)).map(|p| p.id.clone()).collect();
    let package = oscairn_package::read(&container, &temp.path.join("parts"), &Selection { platform: Some(platform()), optional, skip: Vec::new(), room: None, no_builds: false }).map_err(io)?;
    let parts = || manifest.parts.iter().zip(&package.parts);
    // Each UI module (RFC 0048) of this platform's builds: the read checked the manifest's rules and that the part holds
    // it; here it must be a program loading only the system's libraries and its folder's.
    for (part, state) in parts() {
        let (Kind::Build, PartState::Read { root, .. }) = (part.kind, state) else { continue };
        for p in manifest.plugins.iter().filter(|p| part.platform == platform() && part.builds.iter().any(|b| b.id == p.id)) {
            let Some(module) = p.ui.as_ref().and_then(|u| u.module(&part.platform).and_then(|i| u.modules.get(i))) else { continue };
            let at = module.path.replace("{platform}", &part.platform);
            match oscairn_package::ui::module_problems(root, &at) {
                Ok(outside) => check(
                    outside.is_empty(),
                    &format!(
                        "the UI module {at} of {} loads only the system's libraries and its own{}",
                        p.id,
                        outside.first().map_or(String::new(), |o| format!(": {o}"))
                    ),
                ),
                Err(e) => check(false, &format!("{e}, for {}", p.id)),
            }
        }
    }
    let mut declared = BTreeSet::new();
    for (part, state) in parts() {
        if let (Kind::Library, false, PartState::Read { root, .. }) = (part.kind, part.optional, state) {
            // Item types it declares (RFC 0023 step 3), each Types/<package ID>/<file>.json.
            for file in files_under(&root.join("Types")).unwrap_or_default() {
                let owner = file.parent().map(name_of).unwrap_or_default();
                let declared_type = oscairn_control::files::item_types::read_declared_type(&oscairn_control::files::item_types::built_in(), &read(&file), &owner)?;
                declared.insert(declared_type.id);
            }
        }
    }
    if !manifest.dependencies.is_empty() {
        for t in Session::new(f64::from(RATE), BLOCK)?.library_types()? {
            if !t.owner.is_empty() && manifest.dependencies.iter().any(|d| d.id == t.owner) {
                declared.insert(t.id);
            }
        }
    }
    for (part, state) in parts() {
        if let (Kind::Build, PartState::Read { root, .. }) = (part.kind, state) {
            if part.platform == platform() {
                for b in &part.builds {
                    let build = root.join(&b.path);
                    if !has_layout_files(&build, &b.id) {
                        continue; // no plugin instance is needed without layouts
                    }
                    let host = load_plugin(&text(&build), &b.id)?;
                    let before = failures();
                    layout_check(&host.parameters(layout_params), &build, &b.id, Some(&declared), Some(&host))?;
                    if failures() != before {
                        return Err(format!("package item-picker check refused {}", b.id));
                    }
                }
            }
        }
    }
    Ok(())
}

fn install_error(e: InstallError) -> String {
    match e {
        InstallError::Invalid(m) | InstallError::Failed(m) => m,
        InstallError::CodeRefused(c) => c.message,
    }
}
fn version_error(e: VersionError) -> String {
    match e {
        VersionError::Invalid(m) | VersionError::Busy(m) | VersionError::Failed(m) => m,
    }
}

/// Device B: the archive installed fresh, the plugin found in the store. The pathHint is made to miss (plugin, when it is here)
/// so the store is what opens it. Returns its render.
fn install_and_open(archive: &Path, home: &Path, plugin: &str, synth: bool, saved_values: Option<&[f64]>, check_package: bool) -> Res<Rendered> {
    if check_package {
        check_package_layouts(archive)?;
    }
    device(home)?;
    let mut b = new_session()?;
    midi_output(&mut b);
    let installed = b.install_archive(&text(archive), false, &[], true, None).map_err(install_error)?; // the plugin under test is likely unsigned (RFC 0006)
    // An export names the package its plugin came from (RFC 0050, dependencies.packages); a fresh device says it lacks that
    // package, which it can install later. Anything else said is a problem.
    let said: Vec<&String> = installed.notes.iter().filter(|n| !n.contains("needs the package")).collect();
    check(said.is_empty(), &format!("installs with nothing to report{}", said.first().map_or(String::new(), |s| format!(": {s}"))));
    let item = b.library_query(&LibraryQuery { kind: "performance".into(), ..LibraryQuery::default() })?.items.into_iter().next().ok_or("vector::at")?.item;
    if !plugin.is_empty() {
        let doc = Path::new(&item.path).join("performance.json");
        let replaced = String::from_utf8_lossy(&read(&doc)).replace(plugin, "/nowhere/plugin.clap");
        write(&doc, replaced.as_bytes());
        b.library_rescan()?;
    }
    b.load_performance_from_library(&item.id, false)?;
    let node = first_node(&b)?;
    check(
        b.session_status().failures.is_empty() && build_inside(&text(&written(Path::new(&node.path))), &real_folder(&home.join("Plugins"))),
        &format!("opens from the plugin store: {}", node.path),
    );
    if let Some(saved) = saved_values {
        check(values(&b, node.id)? == saved, "every parameter as saved");
    }
    let note_effect = is_note_effect(&b)?;
    let there = render(&mut b, synth || note_effect, false)?;
    plays(&there, note_effect, "plays there");
    outputs(&b, node.id, "there")?;
    let store = b.installed_plugins()?;
    // The Sound a --sound opened from is an item of the export too: it uses the plugin as the Performance does. This plugin's
    // entry (a bundle may hold others, each listed): the open Performance plays it, the export's items use it.
    let entry = store.iter().find(|p| p.id == node.plugin_id && p.version == node.version);
    let used = if IN_SOUND.load(SeqCst) { 2 } else { 1 };
    check(
        entry.is_some_and(|e| e.open && e.used_by.len() == used),
        &format!(
            "the store says the open Performance plays it{}",
            match entry {
                None => format!(" (not listed among {})", store.len()),
                Some(e) => format!("{} (used by {})", if e.open { "" } else { " (not open)" }, e.used_by.len()),
            }
        ),
    );
    let platforms: String = entry.map(|e| e.platforms.iter().map(|s| format!(" {s}")).collect()).unwrap_or_default();
    println!("builds in the store:{platforms}");
    Ok(there)
}

struct StateFrom<'a> {
    plugin: &'a str,
    id: &'a str,
    synth: bool,
    old_build: &'a str,
    old_version: &'a str,
    params: &'a [(u32, f64)],
    sound_changes: bool,
    state_file: &'a Path,
    assets: &'a [(String, String)],
    libraries: &'a [PathBuf],
    sound: &'a str,
}

/// Each render the check compares is a Session of its own: an earlier render's retired instance keeps ringing into the next one
/// otherwise.
fn render_fresh(item: &str, what: &str, version: &str, moved: bool, notes: bool) -> Res<Rendered> {
    let mut fresh = new_session()?;
    midi_output(&mut fresh);
    fresh.library_rescan()?;
    fresh.load_performance_from_library(item, false)?;
    if moved {
        opened(&fresh, &format!("{what}: opens again in {version} for its render"));
    }
    render(&mut fresh, notes, false)
}

/// --state-from (RFC 0043): each test state played and saved with the old build, moved to the new one, played again.
fn state_from(o: &StateFrom) -> Res {
    let (plugin, id, old_version) = (o.plugin, o.id, o.old_version);
    let temp = Temp::new()?;
    let version_of = |build: &str| -> Res<String> {
        device(&temp.path.join("probe"))?;
        let mut probe = new_session()?;
        probe.add("plugin", build, id)?;
        Ok(first_node(&probe)?.version)
    };
    let (version, own) = (version_of(plugin)?, version_of(o.old_build)?);
    // A package that bundles several plugins has its own version, which is not each plugin's: the check goes by the plugin's.
    if own != old_version {
        check(false, &format!("give the plugin's own version, not the package's: {id} is {own} in that archive, not {old_version}"));
        return Ok(());
    }
    device(&temp.path.join("s"))?;
    // Both builds into the store, as plugin packages install them: a move takes builds from there.
    plugin_package(&temp.path.join("old.olib"), o.old_build, id, old_version, &temp.path.join("old.stage"))?;
    plugin_package(&temp.path.join("new.olib"), plugin, id, &version, &temp.path.join("new.stage"))?;
    {
        let mut store = new_session()?;
        let first = store.install_archive(&text(&temp.path.join("old.olib")), false, &[], true, None).map_err(install_error)?.notes.is_empty();
        let second = store.install_archive(&text(&temp.path.join("new.olib")), false, &[], true, None).map_err(install_error)?.notes.is_empty();
        check(first && second, "both builds install");
        // What a device would have beside both builds: the samples, the libraries (locked, their items keeping their IDs), as
        // --asset and --library give them.
        if !o.assets.is_empty() {
            sample_archive(&temp.path.join("content.olib"), o.assets, &temp.path.join("content.stage"))?;
            let done = store.install_archive(&text(&temp.path.join("content.olib")), false, &[], true, None).map_err(install_error)?;
            check(done.notes.is_empty(), &format!("the assets install as a sample package does: {} files", o.assets.len()));
        }
        for library in o.libraries {
            let done = store.install_archive(&text(library), true, &[], true, None).map_err(install_error)?;
            check(done.notes.is_empty(), &format!("the library installs: {}{}", name_of(library), done.notes.first().map_or(String::new(), |n| format!(" {n}"))));
        }
    }
    check(older(old_version, &version), &format!("version {version} is newer than {old_version}"));
    let stored = temp.path.join("s").join("Plugins").join("clap").join(plugin_folder_name(id, old_version)).join(platform()).join(name_of(Path::new(o.old_build)));
    let stored = text(&stored);
    // With --state, --asset, --library or --sound the test state is that content (the defaults of a sampler are silent); --param
    // edits it.
    let given = !o.state_file.as_os_str().is_empty() || !o.assets.is_empty() || !o.libraries.is_empty() || !o.sound.is_empty();
    let mut states: Vec<(String, &[(u32, f64)])> = vec![(if given { "the given state" } else { "the defaults" }.to_owned(), &[])];
    if !o.params.is_empty() {
        states.push((if given { "the given state with every --param" } else { "with every --param" }.to_owned(), o.params));
    }
    for (what, set) in &states {
        let mut s = new_session()?; // a Performance of its own for each state
        midi_output(&mut s);
        // --sound: the part the library makes from that Sound, with the plugin version it names (both are in the store).
        let mut node = if o.sound.is_empty() { s.add("plugin", &stored, id)? } else { 0 };
        let mut part = if o.sound.is_empty() { 0 } else { s.part_from_sound(o.sound)? };
        if !o.sound.is_empty() {
            node = first_node(&s)?.id;
        }
        // A note effect makes no sound: the notes it sends are compared instead, through its part's MIDI out.
        let note_effect = is_note_effect(&s)?;
        let notes = o.synth || note_effect;
        if o.sound.is_empty() {
            part = s.add_part("Part", if notes { PartInput::default() } else { audio_input() }, None)?;
            s.insert_into_part(part, 0, node, ChainPlace::default())?;
        }
        if !notes {
            wire_sidechains(&mut s, node)?;
        }
        if note_effect {
            s.set_part_midi_out(part, midi_out_all())?;
        }
        s.commit()?;
        if !o.state_file.as_os_str().is_empty() {
            // The state put in the saved Performance's snapshot and opened, the path a saved sound's state takes to the plugin.
            let state_item = s.save_performance_to_library(&format!("{what} state"), true)?;
            let mut replaced = 0;
            for entry in s.library_query(&LibraryQuery::default())?.items.iter().filter(|e| e.item.id == state_item) {
                for f in files_under(&Path::new(&entry.item.path).join("nodes"))? {
                    if name_of(&f) == "state.clap" {
                        write(&f, &read(o.state_file));
                        replaced += 1;
                    }
                }
            }
            check(replaced > 0, &format!("{what}: the plugin saves a state, replaced by {}", name_of(o.state_file)));
            s.library_rescan()?;
            s.load_performance_from_library(&state_item, false)?;
            opened(&s, &format!("{what}: opens with that state"));
            node = first_node(&s)?.id;
        }
        for &(param, value) in *set {
            check(s.set_parameter(node, param, value)?, &format!("{what}: parameter {param} set"));
        }
        render(&mut s, o.synth, false)?; // edits reach the plugin at service(), which a render does
        let item = s.save_performance_to_library(what, true)?;
        let before = render_fresh(&item, what, &version, false, notes)?;
        let notes_before = before.sent.clone();
        // A pass must mean something: the old build plays the test state (sound, or notes for a note effect).
        const FLOOR: f64 = 1e-4; // -80 dB
        if if note_effect { notes_before.is_empty() } else { !(finite(&before.audio) && rms(&before.audio) > FLOOR) } {
            check(false, &format!("{what}: the test state is silent in {old_version}, so it proves nothing"));
            continue;
        }
        // Moved by a session where it is not the open Performance, as a library move of the open one is refused.
        let mut done = VersionJob::default();
        {
            let mut mover = new_session()?;
            let job = mover
                .move_versions(PluginVersion { format: "clap".into(), id: id.into(), version: old_version.into() }, version.clone(), vec![item.clone()], true)
                .map_err(version_error)?;
            for _ in 0..6000 {
                done = mover.version_job(job).map_err(version_error)?;
                if done.state != "running" {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        s.library_rescan()?;
        let Some(moved) = done.items.iter().find(|i| i.id == item).filter(|m| m.status == "moved") else {
            let why = done.items.iter().find(|i| i.id == item).map_or(done.state.clone(), |m| format!("{} {}", m.status, m.reason));
            check(false, &format!("{what}: moves to {version}: {why}"));
            continue;
        };
        s.load_performance_from_library(&item, false)?;
        opened(&s, &format!("{what}: the moved Performance opens with {version}"));
        // A parameter only the new version has is not a change the promise forbids while it sits at its default here and the
        // render (or the notes) is the same, which is checked below: it is a note. A dropped one, or a value that moved, fails.
        let mut added_only = true;
        for c in &moved.changes {
            let info = if c.after.is_some() && c.before.is_none() { s.parameters(first_node(&s)?.id)? } else { Vec::new() };
            if let (Some(at), Some(after)) = (info.iter().find(|p| p.id == c.param), c.after) {
                if (after - at.default_value).abs() < 1e-9 {
                    println!("note: {what}: new parameter {} ({}) at its default ({})", c.param, c.name, g(at.default_value, 6));
                    continue;
                }
            }
            added_only = false;
            check(
                false,
                &format!(
                    "{what}: parameter {} ({}) reads {} in {version}, {} in {old_version}{}",
                    c.param,
                    c.name,
                    c.after.map_or("nothing (gone)".to_owned(), f6),
                    c.before.map_or("nothing (new)".to_owned(), f6),
                    if c.after.is_some() && c.before.is_none() { " (new, and not at its default)" } else { "" }
                ),
            );
        }
        if added_only {
            check(true, &format!("{what}: opens in {version} with every parameter as {old_version} reads it"));
        }
        let after = render_fresh(&item, what, &version, true, notes)?;
        if note_effect {
            println!("{what}: {} MIDI messages out before, {} after", notes_before.len(), after.sent.len());
            if o.sound_changes && after.sent != notes_before {
                check(!after.sent.is_empty(), &format!("{what}: sends notes in {version}"));
                println!("  reported, not a failure: the release says what sounds different");
            } else {
                check(after.sent == notes_before, &format!("{what}: sends the same notes as {old_version}"));
            }
            continue;
        }
        let (level, off) = (rms(&before.audio), difference(&before.audio, &after.audio));
        let db = if off == 0.0 { f64::NEG_INFINITY } else { 20.0 * (off / level.max(1e-12)).log10() };
        println!("{what}: render differs by {db:.1} dB below the old render (rms {}, difference {})", g(level, 6), g(off, 6));
        if o.sound_changes {
            check(finite(&after.audio) && rms(&after.audio) > FLOOR, &format!("{what}: the moved state sounds in {version}: rms {}", f6(rms(&after.audio))));
            println!("  reported, not a failure: the release says what sounds different");
        } else {
            check(db <= -60.0, &format!("{what}: renders the same as {old_version} within -60 dB"));
        }
    }
    Ok(())
}

fn finish() -> ExitCode {
    let failed = failures() > 0;
    println!("{}", if failed { "FAILED" } else { "PASSED" });
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

struct Options<'a> {
    plugin: String,
    id: &'a str,
    synth: bool,
    lv2: bool,
    params: Vec<(u32, f64)>,
    juce: Vec<(String, String)>,
    builds: Vec<(String, String)>,
    assets: Vec<(String, String)>,
    libraries: Vec<PathBuf>,
    sound: String,
    keep: PathBuf,
    state_file: PathBuf,
}

/// Device A: played in a part, saved, opened again, exported; then device B.
fn full_check(mut o: Options) -> Res {
    let (plugin, id) = (o.plugin.as_str(), o.id);
    // Libraries from outside the system and the bundle are not on a device (docs/library-archive.md).
    for path in std::iter::once(&o.plugin).chain(o.builds.iter().map(|b| &b.1)) {
        // The C++ check of a path that is not there found nothing to refuse; the load says it is missing.
        let found = if Path::new(path).symlink_metadata().is_err() { Vec::new() } else { oscairn_package::libraries::outside_libraries(Path::new(path)).map_err(|e| e.to_string())? };
        let list: String = found.iter().map(|p| format!("\n  {p}")).collect();
        check(list.is_empty(), &format!("loads only the system's libraries and its own bundle: {path}{list}"));
    }
    let temp = Temp::new()?;
    let archive = temp.path.join("Check.olib");
    let (saved, saved_values): (Rendered, Vec<f64>);
    let mut stored = String::new();
    let mut note_effect = false;
    {
        // --sound: its plugin is found as a user's is, in the plugin store, so the plugin is installed first as a package.
        let mut plugin_archive = None;
        if !o.sound.is_empty() {
            device(&temp.path.join("probe"))?;
            let mut probe = new_session()?;
            probe.add("plugin", plugin, id)?;
            let made = temp.path.join("plugin.olib");
            plugin_package(&made, plugin, id, &first_node(&probe)?.version, &temp.path.join("plugin.stage"))?;
            plugin_archive = Some(made);
        }
        device(&temp.path.join("a"))?;
        let mut a = new_session()?;
        a.set_budget(Budget { cpu: 64.0, memory: 0, ..Budget::default() })?; // measured as it plays (RFC 0025), never refused: 64 blocks' time
        midi_output(&mut a);
        if !o.assets.is_empty() {
            let made = temp.path.join("content.olib");
            sample_archive(&made, &o.assets, &temp.path.join("content.stage"))?;
            let done = a.install_archive(&text(&made), false, &[], true, None).map_err(install_error)?;
            check(done.notes.is_empty(), &format!("the assets install as a sample package does: {} files", o.assets.len()));
        }
        if let Some(made) = &plugin_archive {
            let done = a.install_archive(&text(made), false, &[], true, None).map_err(install_error)?;
            check(done.notes.is_empty(), "the plugin installs in the store as a package");
        }
        for library in &o.libraries {
            let done = a.install_archive(&text(library), true, &[], true, None).map_err(install_error)?; // as a locked library, its items keeping their IDs
            check(done.notes.is_empty(), &format!("the library installs: {}{}", name_of(library), done.notes.first().map_or(String::new(), |n| format!(" {n}"))));
        }
        let mut node = 0;
        if o.sound.is_empty() {
            node = a.add("plugin", plugin, id)?;
            stored = first_node(&a)?.path;
            note_effect = is_note_effect(&a)?;
            if note_effect {
                o.synth = true;
                println!("a note effect: checked for the notes it sends, not sound");
            }
        }
        let synth = o.synth;
        // --sound: the part the library makes from that Sound, as opening it from the library does.
        let part = if o.sound.is_empty() { a.add_part("Part", if synth { PartInput::default() } else { audio_input() }, None)? } else { a.part_from_sound(&o.sound)? };
        if o.sound.is_empty() {
            a.insert_into_part(part, 0, node, ChainPlace::default())?;
        } else {
            let n = first_node(&a)?;
            node = n.id;
            stored = n.path;
        }
        if !synth {
            wire_sidechains(&mut a, node)?;
        }
        if note_effect {
            a.set_part_midi_out(part, midi_out_all())?;
        }
        a.commit()?;
        check(a.session_status().failures.is_empty(), "loads in a part");
        layout_check(&layout_params(&a.parameters(node)?), Path::new(plugin), id, None, None)?; // its Layouts/ files, checked at install (RFC 0048)
        if !o.state_file.as_os_str().is_empty() {
            // The state, put in the saved Performance's snapshot and opened: the path a saved sound's state takes to the plugin.
            let state_item = a.save_performance_to_library("Check", false)?;
            let item = a.library_query(&LibraryQuery::default())?.items.into_iter().next().ok_or("vector::front")?.item.path;
            let mut replaced = 0;
            // Each snapshot of the node (nodes/<key>/<stamp>/state/state.clap) holds the state as the plugin saved it.
            for f in files_under(&Path::new(&item).join("nodes"))? {
                if name_of(&f) == "state.clap" {
                    write(&f, &read(&o.state_file));
                    replaced += 1;
                }
            }
            check(replaced > 0, &format!("the plugin saves a state, replaced by {}", name_of(&o.state_file)));
            a.library_rescan()?;
            a.load_performance_from_library(&state_item, false)?;
            opened(&a, "opens with that state");
            node = first_node(&a)?.id;
        }
        let first = render(&mut a, synth, false)?;
        plays(&first, note_effect, "plays");
        // RFC 0025 step 5: what it cost here, for its plugin package's estimate on this platform.
        let cost = a.estimate("")?;
        check(cost.plugins.len() == 1 && cost.plugins.first().is_some_and(|c| c.measured), "measured while it played");
        if let Some(c) = cost.plugins.first() {
            println!("estimate ({BLOCK} frames at {RATE} Hz): oscairn-sign plugin-package --estimate {} {} {}", platform(), g(c.cpu, 4), c.memory);
        }
        if !synth {
            check(difference(&first.audio, &render(&mut a, synth, true)?.audio) > 1e-6, "changes the signal");
        }
        for &(param, value) in &o.params {
            check(a.set_parameter(node, param, value)?, &format!("parameter {param} set"));
        }
        // Edits reach the plugin at service(), which a render does: so they are in what is saved. A note effect's edit changes
        // the notes it sends, not a sound.
        if !o.params.is_empty() {
            let edited = render(&mut a, synth, false)?;
            check(
                if note_effect { edited.sent != first.sent } else { difference(&first.audio, &edited.audio) > 1e-6 },
                if note_effect { "the edit changes the notes it sends" } else { "the edit changes the sound" },
            );
        }
        let mut performance = a.save_performance_to_library("Check", false)?;
        if !o.juce.is_empty() {
            // The state as a program would leave it, written into the saved Performance and opened.
            let item = a.library_query(&LibraryQuery::default())?.items.into_iter().next().ok_or("vector::front")?.item.path;
            let mut found = false;
            for f in files_under(&Path::new(&item).join("nodes"))? {
                let mut state = read(&f);
                if !state.starts_with(b"VC2!") {
                    continue;
                }
                found = true;
                for (name, value) in &o.juce {
                    check(set_juce_attribute(&mut state, name, value), &format!("state {name}={value}"));
                }
                write(&f, &state);
            }
            check(found, "a JUCE state in the saved Performance");
            a.library_rescan()?;
            a.load_performance_from_library(&performance, false)?;
            opened(&a, "opens with that state");
            let loaded = first_node(&a)?.id;
            let chosen = render(&mut a, synth, false)?;
            check(finite(&chosen.audio) && difference(&first.audio, &chosen.audio) > 1e-6, &format!("the state changes the sound: rms {}", f6(rms(&chosen.audio))));
            for &(param, value) in &o.params {
                a.set_parameter(loaded, param, value)?;
            }
            if !o.params.is_empty() {
                check(difference(&chosen.audio, &render(&mut a, synth, false)?.audio) > 1e-6, "the edit changes the sound");
            }
            performance = a.save_performance_to_library("Check", false)?;
        }
        a.load_performance_from_library(&performance, false)?;
        opened(&a, "opens as saved");
        let once = first_node(&a)?.id;
        saved = render(&mut a, synth, false)?;
        saved_values = values(&a, once)?;
        outputs(&a, once, "as saved")?;
        plays(&saved, note_effect, "plays as saved");
        for &(param, value) in &o.params {
            check((a.parameter(once, param)? - value).abs() < 1e-6, &format!("parameter {param} as edited"));
        }
        a.load_performance_from_library(&performance, false)?;
        let again = render(&mut a, synth, false)?;
        let reopened = first_node(&a)?.id;
        check(values(&a, reopened)? == saved_values, "opened again, every parameter as saved");
        outputs(&a, reopened, "opened again")?;
        let off = difference(&saved.audio, &again.audio);
        println!("reopened render differs by rms {} (0: identical)", g(off, 6));
        // Every parameter matched, so what differs is state the plugin keeps but doesn't save.
        if off > 0.0 {
            println!("  not a failure: state that isn't saved (an LFO's or rotor's phase, a delay line, randomness) makes reopened renders differ");
        }
        let version = first_node(&a)?.version;
        for (build_platform, path) in &o.builds {
            a.add_plugin_build("clap", id, &version, build_platform, path)?;
        }
        let notes = a.export_performance(&text(&archive), false, &ExportSigning::default())?;
        if o.lv2 {
            check(notes.len() == 1, &format!("exported, saying the LV2 plugin was left out: {}", notes.first().cloned().unwrap_or_default()));
            return Ok(());
        }
        check(notes.is_empty(), "exported with nothing left out");
        let container = Container::open(&archive).map_err(|e| e.to_string())?;
        let (packed, _) = read_manifest(&container).map_err(|e| e.to_string())?;
        let builds = packed.plugins.first().map_or(0, |p| packed.parts.iter().flat_map(|part| &part.builds).filter(|b| packed.plugin(b) == Some(p)).count());
        check(packed.plugins.len() == 1 && builds == 1 + o.builds.len(), &format!("the archive carries the plugin's builds: {builds}"));
        if !o.keep.as_os_str().is_empty() {
            std::fs::copy(&archive, &o.keep).map_err(|e| format!("copy_file: {e}: \"{}\", \"{}\"", archive.display(), o.keep.display()))?;
        }
    }
    let there = install_and_open(&archive, &temp.path.join("b"), &stored, o.synth, Some(&saved_values), false)?;
    println!("render there differs by rms {} (0: identical)", g(difference(&saved.audio, &there.audio), 6));
    Ok(())
}

fn usage(program: &str) -> ExitCode {
    eprintln!(
        "usage: {program} PLUGIN ID synth|effect [--param ID=VALUE] [--juce-state NAME=VALUE] [--add-build PLATFORM=PATH] [--keep-archive FILE] [--state FILE] [--asset NAME=FILE] [--library FILE] [--sound ITEM]\n       {program} PLUGIN ID synth|effect --state-from OLD-BUILD OLD-VERSION [--param ID=VALUE] [--sound-changes]\n       {program} --install FILE synth|effect"
    );
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    let program = argv.first().map_or("oscairn-plugin-check", String::as_str);
    if let [_, install, file, kind] = argv.as_slice() {
        if install == "--install" {
            let done = Temp::new().and_then(|temp| install_and_open(&absolute(file), &temp.path.join("b"), "", kind == "synth", None, true));
            if let Err(e) = done {
                check(false, &e);
            }
            return finish();
        }
    }
    let [_, plugin, id, kind, rest @ ..] = argv.as_slice() else { return usage(program) };
    let mut o = Options {
        plugin: text(&absolute(plugin)),
        id,
        synth: kind == "synth",
        lv2: absolute(plugin).extension().is_some_and(|e| e == "lv2"),
        params: Vec::new(),
        juce: Vec::new(),
        builds: Vec::new(),
        assets: Vec::new(),
        libraries: Vec::new(),
        sound: String::new(),
        keep: PathBuf::new(),
        state_file: PathBuf::new(),
    };
    // --state-from takes two values and --sound-changes none; the rest are pairs.
    let mut args = rest.to_vec();
    let (mut old_build, mut old_version, mut sound_changes) = (String::new(), String::new(), false);
    let mut i = 0;
    while i < args.len() {
        match args.get(i).map(String::as_str) {
            Some("--state-from") if i + 2 < args.len() => {
                let taken: Vec<String> = args.drain(i..i + 3).collect();
                old_build = text(&absolute(taken.get(1).map_or("", String::as_str)));
                old_version = taken.get(2).cloned().unwrap_or_default();
            }
            Some("--sound-changes") => {
                sound_changes = true;
                args.remove(i);
            }
            _ => i += 2,
        }
    }
    for pair in args.chunks_exact(2) {
        let [option, value] = pair else { continue };
        match option.as_str() {
            "--keep-archive" => o.keep = absolute(value),
            "--library" => o.libraries.push(absolute(value)),
            "--sound" => {
                o.sound = value.clone();
                IN_SOUND.store(true, SeqCst);
            }
            "--state" => o.state_file = absolute(value),
            _ => {
                let Some((name, rest)) = value.split_once('=') else {
                    eprintln!("{option} needs NAME=VALUE");
                    return ExitCode::from(2);
                };
                match option.as_str() {
                    "--param" => match (name.parse::<u32>(), rest.parse::<f64>()) {
                        (Ok(param), Ok(v)) => o.params.push((param, v)),
                        _ => {
                            eprintln!("--param needs ID=VALUE, numbers: {value}");
                            return ExitCode::from(2);
                        }
                    },
                    "--juce-state" => o.juce.push((name.to_owned(), rest.to_owned())),
                    "--asset" => o.assets.push((name.to_owned(), text(&absolute(rest)))),
                    "--add-build" => o.builds.push((name.to_owned(), text(&absolute(rest)))),
                    _ => {
                        eprintln!("unknown option {option}");
                        return ExitCode::from(2);
                    }
                }
            }
        }
    }
    if !o.lv2 {
        choose_mode(&o.plugin, id);
    }
    if !old_build.is_empty() {
        let given = StateFrom {
            plugin: &o.plugin,
            id,
            synth: o.synth,
            old_build: &old_build,
            old_version: &old_version,
            params: &o.params,
            sound_changes,
            state_file: &o.state_file,
            assets: &o.assets,
            libraries: &o.libraries,
            sound: &o.sound,
        };
        if let Err(e) = state_from(&given) {
            check(false, &e);
        }
        return finish();
    }
    CONTENT.store(!o.state_file.as_os_str().is_empty() || !o.assets.is_empty() || !o.libraries.is_empty() || !o.sound.is_empty(), SeqCst);
    if let Err(e) = full_check(o) {
        check(false, &e);
    }
    finish()
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! Saving a Performance and its info (performance.cpp's savePerformance, writeDocument, setPerformanceInfo and the
//! helpers they call; library.cpp's contentHash, infoJson and infoSpan; package.cpp's bundleDigest; assets.cpp's
//! Store::addRoot), ported function by function.
//!
//! shortcut: the document holds the sections the Rust Session has so far (nodes and their roles, wires, parts with
//! chains and keys, mappings, pads, the transport, the key, the master, scenes, the untouched list, controls,
//! assignments, unlinked and momentary controls and the input settings). MIDI out and a part's Sound are
//! written from the part. Other unported sections are written as the C++ writes them empty or at their defaults.

use super::{AssignmentKind, Curve, MacroTarget, Part, Scene, Session, TargetKind, Wire, WireKind, WireOwner, WireRef};
use super::{CURVE_KINDS, SCENE_CURVES, SCENE_KINDS, SCENE_LAUNCHES};
use super::item_choice::StoredChoice;
use super::{GRAPH_INPUT, GRAPH_OUTPUT, SPLIT_MARK};
use crate::json;
use crate::transport::TempoCurve;
use oscairn_clap_host::state::{fs_error, Bundle};
use oscairn_clap_host::Port;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const MAX_DOCUMENT: usize = 4 * 1024 * 1024;
const MAX_AUDIO_CONNECTIONS: usize = 4096; // Graph::maxAudioConnections

/// Where an item came from (control.h's Origin): an installed library's item, by its hash.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Origin {
    pub library: String,
    pub item: String,
    pub hash: String,
}

/// A Performance's library info (control.h's PerformanceInfo).
#[derive(Clone, Default, PartialEq, Debug)]
pub struct PerformanceInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub color: String,
    pub revision: String,
    pub parent: String,
    pub hash: String,
    pub origin: Origin,
    pub unsaved: bool,
}

/// The result of `parts.saveSound` (`Control::SoundSaved`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SoundSaved {
    pub id: String,
    pub revision: String,
    pub left: Vec<String>,
}

/// One plugin build a Performance uses, by its digest, per platform (RFC 0006; Session::LockEntry).
#[derive(Clone, PartialEq, Debug)]
pub struct LockEntry {
    pub format: String,
    pub id: String,
    pub version: String,
    pub platform: String,
    pub sha256: String,
}

/// A build's digest as last read, and when (Session::digests_).
#[derive(Default)]
struct Digest {
    digest: String,
    newest: Option<SystemTime>,
    checked: Option<Instant>,
}

mod blocks;
mod import;
pub(crate) mod load;
mod loading;
mod missing;
mod pool;
mod prepare;
pub(crate) mod sounds;
pub(super) use load::in_room;

pub use blocks::{BlockEntry, BlockPlace, ImportedBlock, NewBlock};
pub use import::{Imported, PartEntry, PerformanceContents, SceneEntry};
pub use loading::Loading;
pub use missing::Missing;

/// How each switch's outgoing notes went, counted since the engine started (`SessionStatus::RingOut`, control.h).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RingOut {
    pub cut: u64,
    pub faded: u64,
    pub choked_older: u64,
    pub partial: u64,
    pub panic_ended: u64,
    pub limit_ended: u64,
    pub fade_ended: u64,
    pub kept: u64,
    pub released_silent: u64,
    pub released_faded: u64,
}

/// The Session's Performance state so far.
#[derive(Default)]
pub(super) struct State {
    /// Where each node's instance opened from (loaded_): what another Performance may take over.
    pub(in crate::session) loaded: BTreeMap<u32, load::Loaded>,
    /// engine.timing's last Performance open (session.h:844).
    pub(in crate::session) last_open: super::timing::Open,
    /// What that open's workers have lost since it was published, by side (issue 865).
    pub(in crate::session) open_loss: super::workers::OpenLoss,
    /// The last Performance's nodes ringing out (leaving_), in the graph beside this one's.
    pub(in crate::session) leaving: std::collections::BTreeSet<u32>,
    /// Nodes edited in their plugin's own editor since they opened (edited_).
    pub(in crate::session) edited: std::collections::BTreeSet<u32>,
    /// Instances kept warm out of the graph (warm_), and the threads ending the workers of those let go.
    pub(in crate::session) warm: Vec<load::Free>,
    pub(in crate::session) releasing: Vec<std::thread::JoinHandle<()>>,
    /// Outgoing sounds beside incoming ones, going once idle (retiringSounds_).
    retiring: Vec<load::Retiring>,
    /// A change over the CPU budget: the frame the last Performance's fade began at (fading_), the one its end was first heard
    /// from (faded_), the nodes it fades and whether its retiring sounds are choked then; those ring_out takes at its next tick.
    fading: Option<u64>,
    faded: Option<u64>,
    fading_nodes: std::collections::BTreeSet<u32>,
    fade_chokes: bool,
    end_now: std::collections::BTreeSet<u32>,
    pub(in crate::session) ring_out: RingOut,
    /// The Performance being opened, told as it loads (issue #20).
    loading: Option<Loading>,
    /// A fresh load: every plugin read afresh (fresh_).
    fresh: bool,
    /// The document of a new Performance being opened (`new_performance`), read in place of one in the folder.
    new: Option<crate::json::Value>,
    pub(super) info: PerformanceInfo,
    /// The folder the open Performance's saved files are in (openRoot_), as given.
    pub(super) open_root: Option<String>,
    /// Whether this engine has opened or saved one (opened_), which reopenPerformance reads.
    pub(super) opened: bool,
    /// Path to `last.json` once `reopenPerformance` has been called (last_).
    pub(super) last: Option<PathBuf>,
    /// The exact bytes last written to or read from `last.json` (remembered_).
    pub(super) remembered: String,
    /// Next Performance prepared ahead (prepared_) and whether it is opportunistic (preparedOpportunistic_).
    pub(in crate::session) prepared: Option<Box<load::Prepared>>,
    pub(in crate::session) prepared_opportunistic: bool,
    /// Further neighbor Performances prepared ahead as opportunistic data (preparedMore_).
    pub(in crate::session) prepared_more: Vec<load::Prepared>,
    /// While auditioning a Performance: take over none of the set-aside instances and do not remember/update open_root (keepInstances_).
    pub(in crate::session) keep_instances: bool,
    pub(in crate::session) opens: u64, // `Session::opens`
    /// Refused loads count, latest refusal message, and notices recorded by reopenPerformance (Session::refusedLoads_, refusal_, notices_).
    pub(in crate::session) refused_loads: u64,
    pub(in crate::session) refusal: String,
    pub(in crate::session) notices: Vec<String>,
    /// Notices for apps let go to make room, published after the new Performance opens.
    pub(in crate::session) app_notices: Vec<String>,
    /// What the documents loaded said of the builds of their plugins (lock_).
    pub(super) lock: Vec<LockEntry>,
    digests: RefCell<BTreeMap<String, Digest>>,
    /// Keep the tempo playing when switching Performances (keepTempo_, issue #471).
    pub(in crate::session) keep_tempo: bool,
    /// The level of the computer's USB audio on its direct path to the main outputs (#436), 0 to 1.
    pub(in crate::session) usb_level: f64,
    /// The first of the two graph output channels sent to a computer over USB (#435): 0, the main pair, by default.
    pub(in crate::session) usb_output: u32,
    /// The host sends to a computer over USB (#435): this device is a USB audio device, and the build has its gadget.
    pub(in crate::session) usb_output_present: bool,
    /// Global Main Out folding mode (#1013): Stereo, MonoSum, or LeftOnly.
    pub(in crate::session) output_mode: oscairn_engine_core::graph::OutputMode,
    /// Bitmask of extra output ports (`p >= 1 && p < 64`) mirroring Main Out post-`OutputMode` (#1032).
    pub(in crate::session) output_mirrors: u64,
}

/// The keep-tempo setting the last engine saved (issue #471), beside the other persistent settings: an integer read as
/// an istream reads it, on when not 0.
pub(super) fn saved_keep_tempo() -> bool {
    let Ok(text) = crate::files::data_home().and_then(|h| std::fs::read_to_string(h.join("keep-tempo")).map_err(|e| e.to_string())) else { return false };
    let t = text.trim_start();
    let digits = t.strip_prefix(['+', '-']).unwrap_or(t);
    digits.bytes().take_while(u8::is_ascii_digit).any(|c| c != b'0')
}

/// The USB audio level the last engine saved (#436); whole when none was, or what was is not one.
pub(super) fn saved_usb_level() -> f64 {
    let text = crate::files::data_home().and_then(|h| std::fs::read_to_string(h.join("usb-level")).map_err(|e| e.to_string())).unwrap_or_default();
    text.trim().parse::<f64>().ok().filter(|level| (0.0..=1.0).contains(level)).unwrap_or(1.0)
}

/// The USB audio output's first channel the last engine saved (#435); 0 when none was, or what was is not one.
pub(super) fn saved_usb_output() -> u32 {
    let text = crate::files::data_home().and_then(|h| std::fs::read_to_string(h.join("usb-output-channel")).map_err(|e| e.to_string())).unwrap_or_default();
    text.trim().parse::<u32>().ok().filter(|&channel| channel < oscairn_engine_core::graph::MAX_AUDIO_CHANNELS).unwrap_or(0)
}

/// The global output mode the last engine saved (#1013); Stereo when none was, or what was is not valid JSON/mode.
pub(super) fn saved_output_mode() -> oscairn_engine_core::graph::OutputMode {
    use oscairn_engine_core::graph::OutputMode;
    use std::io::Read;
    let Ok(path) = crate::files::data_home().map(|h| h.join("output-mode.json")) else {
        return OutputMode::Stereo;
    };
    let Ok(file) = std::fs::File::open(path) else { return OutputMode::Stereo };
    let mut text = String::new();
    if file.take(4096).read_to_string(&mut text).is_err() {
        return OutputMode::Stereo;
    }
    let Some(v) = json::parse(text.as_bytes()) else { return OutputMode::Stereo };
    match v.member("mode") {
        Some(json::Value::String(s)) => OutputMode::parse(s).unwrap_or(OutputMode::Stereo),
        _ => OutputMode::Stereo,
    }
}

/// The output mirror bitmask the last engine saved (#1032); 0 when none was, or what was is not valid JSON.
pub(super) fn saved_output_mirrors() -> u64 {
    use std::io::Read;
    let Ok(path) = crate::files::data_home().map(|h| h.join("output-mirrors.json")) else {
        return 0;
    };
    let Ok(file) = std::fs::File::open(path) else { return 0 };
    let mut text = String::new();
    if file.take(4096).read_to_string(&mut text).is_err() {
        return 0;
    }
    let Some(v) = json::parse(text.as_bytes()) else { return 0 };
    let Some(json::Value::Array(items)) = v.member("mirrors") else { return 0 };
    let mut mask = 0u64;
    for item in items.iter().take(64) {
        if let json::Value::Number(n) = item {
            if let Ok(port) = n.parse::<u32>() {
                if (1..64).contains(&port) {
                    mask |= 1u64 << port;
                }
            }
        }
    }
    mask & !1u64
}

pub(in crate::session) fn weakly_canonical(path: &Path) -> Option<PathBuf> {
    if let Ok(c) = std::fs::canonicalize(path) {
        return Some(c);
    }
    let mut cur = path;
    let mut tail = Vec::new();
    while !cur.exists() {
        tail.push(cur.file_name()?.to_os_string());
        cur = cur.parent()?;
    }
    let mut out = std::fs::canonicalize(cur).ok()?;
    for part in tail.into_iter().rev() {
        out.push(part);
    }
    Some(out)
}

pub(super) fn bad(why: impl std::fmt::Display) -> String {
    format!("Performance: {why}")
}

/// performance.cpp's quote: a string the document may hold, quoted.
fn quote(s: &str) -> Result<String, String> {
    if s.len() > 4096 || s.contains('\0') {
        return Err(bad("invalid string"));
    }
    Ok(json::quote(s))
}

/// A number as std::to_chars writes it, shortest: fixed or scientific, whichever is shorter, fixed on a tie.
pub fn numeric(value: f64) -> Result<String, String> {
    if !value.is_finite() {
        return Err(bad("nonfinite value"));
    }
    let fixed = format!("{value}");
    let e = format!("{value:e}");
    let (mantissa, exponent) = e.split_once('e').unwrap_or((&e, "0"));
    let (sign, digits) = exponent.strip_prefix('-').map_or(("+", exponent), |d| ("-", d));
    let scientific = format!("{mantissa}e{sign}{digits:0>2}");
    Ok(if scientific.len() < fixed.len() { scientific } else { fixed })
}

fn join(values: &[String]) -> String {
    format!("[{}]", values.join(","))
}

/// A model item reference `{type, id, sha256}` (RFC 0052); `kind` is its type's ID.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ItemDependency {
    pub kind: String,
    pub id: String,
    pub sha256: String,
}

/// RFC 0052 item references use the schema's 64 lowercase hex digits (docs/performance.schema.json:153-156).
pub(super) fn valid_item_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The same reverse-DNS, at-most-128-byte type ID rule as item_types.rs's read_item_type (RFC 0023).
fn valid_item_type(kind: &str) -> bool {
    kind.len() <= 128 && kind.contains('.') && kind.split('.').all(|word| {
        !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}
pub(super) fn valid_item_reference(kind: &str, id: &str) -> bool {
    valid_item_type(kind) && !id.is_empty() && id.len() <= 64
}

/// RFC 0052's item reference: optional, with no library and a dotted type ID before the first colon.
fn item_dependency(library: &str, path: &str, sha256: &str, optional: bool) -> Result<Option<ItemDependency>, String> {
    if !optional || !library.is_empty() {
        return Ok(None);
    }
    let Some((kind, id)) = path.split_once(':') else { return Ok(None) };
    if matches!(kind, "sample" | "waveform") {
        return Ok(None);
    }
    if !valid_item_reference(kind, id) {
        return Err(bad("invalid model item reference"));
    }
    if !valid_item_hash(sha256) {
        return Err(bad("invalid item sha256"));
    }
    Ok(Some(ItemDependency { kind: kind.to_owned(), id: id.to_owned(), sha256: sha256.to_owned() }))
}

fn normalized_item_dependencies(mut items: Vec<ItemDependency>) -> Result<Vec<ItemDependency>, String> {
    items.sort();
    items.dedup();
    if items.len() > 4096 {
        return Err(bad("too many model item dependencies"));
    }
    Ok(items)
}

fn item_dependencies_json(items: Vec<ItemDependency>) -> Result<String, String> {
    let mut out = Vec::new();
    for item in normalized_item_dependencies(items)? {
        out.push(format!(
            r#"{{"type":{},"id":{},"sha256":{}}}"#,
            quote(&item.kind)?,
            quote(&item.id)?,
            quote(&item.sha256)?
        ));
    }
    Ok(format!(r#"{{"items":{}}}"#, join(&out)))
}

fn item_dependencies_of(document: &json::Value) -> Result<Vec<ItemDependency>, String> {
    let mut out = Vec::new();
    for node in load::array(load::field(document, "nodes")?, 256)? {
        let assets = match node.member("assets") {
            Some(assets) => load::array(assets, 65536)?,
            None => &[],
        };
        if node.member("assets").is_some() && duplicate_dependency_key(node, "assets") {
            return Err(bad("unknown or duplicate field"));
        }
        for asset in assets {
            load::fields(asset, &["library", "path", "sha256", "optional"])?;
            let optional = asset.member("optional").map(load::boolean).transpose()?.unwrap_or(false);
            if let Some(item) = item_dependency(
                load::text(Some(load::field(asset, "library")?))?,
                load::text(Some(load::field(asset, "path")?))?,
                load::text(Some(load::field(asset, "sha256")?))?,
                optional,
            )? {
                out.push(item);
            }
        }
        for c in item_choices_of(node)? {
            out.push(ItemDependency { kind: c.kind, id: c.id, sha256: c.sha256 });
        }
    }
    normalized_item_dependencies(out)
}

/// A document's `dependencies` member, written from what its nodes hold (performance.cpp's documentDependenciesJson).
pub(crate) fn document_dependencies_json(document: &json::Value) -> Result<String, String> {
    item_dependencies_json(item_dependencies_of(document)?)
}

// RFC 0052's itemChoices: a node's last choice per picker and filter value, at most 64, each a dependencies.items entry.
/// A node's saved itemChoices (performance.cpp's itemChoicesOf): at most 64, each a whole value, a lowercase picker
/// word and an item reference, no picker and value twice.
pub(crate) fn item_choices_of(node: &json::Value) -> Result<Vec<StoredChoice>, String> {
    let mut out: Vec<StoredChoice> = Vec::new();
    let Some(list) = node.member("itemChoices") else { return Ok(out) };
    if let json::Value::Object(members) = node {
        if members.iter().filter(|(k, _)| k == "itemChoices").count() > 1 {
            return Err(bad("unknown or duplicate field"));
        }
    }
    for c in load::array(list, 64)? {
        load::fields(c, &["picker", "value", "type", "id", "sha256"])?;
        let value = load::number(load::field(c, "value")?)?;
        if value.abs() > 9_007_199_254_740_992.0 || value.floor() != value {
            return Err(bad("invalid item choice"));
        }
        let x = StoredChoice {
            picker: load::text(Some(load::field(c, "picker")?))?.to_owned(),
            value: value as i64,
            kind: load::text(Some(load::field(c, "type")?))?.to_owned(),
            id: load::text(Some(load::field(c, "id")?))?.to_owned(),
            sha256: load::text(Some(load::field(c, "sha256")?))?.to_owned(),
        };
        if !super::item_choice::picker_word(&x.picker) || !valid_item_reference(&x.kind, &x.id) || !valid_item_hash(&x.sha256) {
            return Err(bad("invalid item choice"));
        }
        if out.iter().any(|o| o.picker == x.picker && o.value == x.value) {
            return Err(bad("an item choice given twice"));
        }
        out.push(x);
    }
    Ok(out)
}

pub(crate) fn item_choices_json(list: &[StoredChoice]) -> String {
    let out: Vec<String> = list
        .iter()
        .map(|c| format!(r#"{{"picker":{},"value":{},"type":{},"id":{},"sha256":{}}}"#, json::quote(&c.picker), c.value, json::quote(&c.kind), json::quote(&c.id), json::quote(&c.sha256)))
        .collect();
    format!("[{}]", out.join(","))
}

/// Dependency readers must not choose the first of duplicate `nodes`, `assets`, or `dependencies`
/// members and hide a hostile reference in the second. Other JSON fields retain their recorded behavior.
fn duplicate_dependency_key(v: &json::Value, key: &str) -> bool {
    let json::Value::Object(members) = v else { return false };
    members.iter().filter(|(name, _)| name == key).count() > 1
}

/// The saved list is exactly the nodes' normalized item references, including its order and lack of repeats.
pub(crate) fn check_item_dependencies(document: &json::Value) -> Result<(), String> {
    let dependencies = load::field(document, "dependencies")?;
    load::fields(dependencies, &["items"])?;
    let saved = load::array(load::field(dependencies, "items")?, 4096)?;
    let expected = item_dependencies_of(document)?;
    if duplicate_dependency_key(document, "nodes") || duplicate_dependency_key(document, "dependencies") {
        return Err(bad("unknown or duplicate field"));
    }
    if saved.len() != expected.len() {
        return Err(bad("dependencies.items does not match the nodes' item references"));
    }
    for (actual, want) in saved.iter().zip(expected.iter()) {
        load::fields(actual, &["type", "id", "sha256"])?;
        let kind = load::text(Some(load::field(actual, "type")?))?;
        let id = load::text(Some(load::field(actual, "id")?))?;
        let sha256 = load::text(Some(load::field(actual, "sha256")?))?;
        if !valid_item_reference(kind, id) {
            return Err(bad("invalid model item reference"));
        }
        if kind != want.kind || id != want.id || sha256 != want.sha256 {
            return Err(bad("dependencies.items does not match the nodes' item references"));
        }
    }
    Ok(())
}

/// A document's saved dependencies.items (RFC 0052) as its reader checks them; none before Performance 14 and Sound 9.
pub(crate) fn saved_item_dependencies(document: &json::Value) -> Result<Vec<ItemDependency>, String> {
    let mut out = Vec::new();
    let Some(dependencies) = document.member("dependencies") else { return Ok(out) };
    for i in load::array(load::field(dependencies, "items")?, 4096)? {
        load::fields(i, &["type", "id", "sha256"])?;
        let d = ItemDependency {
            kind: load::text(Some(load::field(i, "type")?))?.to_owned(),
            id: load::text(Some(load::field(i, "id")?))?.to_owned(),
            sha256: load::text(Some(load::field(i, "sha256")?))?.to_owned(),
        };
        if !valid_item_reference(&d.kind, &d.id) || !valid_item_hash(&d.sha256) {
            return Err(bad("invalid model item reference"));
        }
        out.push(d);
    }
    Ok(out)
}

/// The load rule's pick (RFC 0052, "Which item a state gets") among the installed items of its type in assets.items'
/// order: the step that found it, 1 to 3, with the item (its path its folder); None when none does (step 4).
pub(crate) fn pick_item(d: &ItemDependency, types: &[crate::files::item_types::ItemType], all: &[crate::files::library::LibraryItem]) -> Option<(u8, crate::files::library::LibraryItem)> {
    pick_listed(d, &super::library::asset_items_of(types, all, &d.kind, 0).ok()?.items) // a type not known here: none
}
/// pick_item from its type's items already listed, for a caller with many dependencies.
pub(crate) fn pick_listed(d: &ItemDependency, listed: &[crate::files::library::LibraryItem]) -> Option<(u8, crate::files::library::LibraryItem)> {
    for step in 1..=3u8 {
        if let Some(i) = listed.iter().find(|i| match step {
            1 => i.id == d.id && i.hash == d.sha256,
            2 => i.hash == d.sha256,
            _ => i.id == d.id,
        }) {
            let mut pick = i.clone();
            pick.path = Path::new(&i.path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            return Some((step, pick));
        }
    }
    None
}

/// RFC 0052's host-side report at a load or import. The plugin chooses from its list;
/// here the saved dependencies get the same four steps, without treating a model as a sound file.
/// `keep`: only the nodes with these keys (a partial import's); None: all.
pub(crate) fn item_load_notices(
    document: &json::Value,
    types: &[crate::files::item_types::ItemType],
    all: &[crate::files::library::LibraryItem],
    keep: Option<&std::collections::BTreeSet<String>>,
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for node in load::array(load::field(document, "nodes")?, 256)? {
        let Some(assets) = node.member("assets") else { continue };
        if let Some(keep) = keep {
            if !keep.contains(load::text(Some(load::field(node, "key")?))?) {
                continue;
            }
        }
        let part = load::text(Some(load::field(node, "name")?))?;
        let plugin = load::text(Some(load::field(load::field(node, "plugin")?, "id")?))?;
        for asset in load::array(assets, 65536)? {
            load::fields(asset, &["library", "path", "sha256", "optional"])?;
            let optional = asset.member("optional").map(load::boolean).transpose()?.unwrap_or(false);
            let Some(d) = item_dependency(
                load::text(Some(load::field(asset, "library")?))?,
                load::text(Some(load::field(asset, "path")?))?,
                load::text(Some(load::field(asset, "sha256")?))?,
                optional,
            )?
            else {
                continue;
            };
            let type_name = types
                .iter()
                .find(|t| t.id == d.kind)
                .map(|t| t.name.as_str())
                .filter(|name| !name.is_empty())
                .unwrap_or(&d.kind);
            match pick_item(&d, types, all) {
                Some((3, pick)) => out.push(format!(
                    "{part}: {plugin}'s {type_name} '{}' has changed since this was saved; the installed one plays",
                    pick.name
                )),
                Some(_) => {}
                None => out.push(format!("{part}: {plugin}'s {type_name} '{}' is not installed; Oscairn plays", d.id)),
            }
        }
    }
    Ok(out)
}

/// RFC 0052's missingItems: what `wanted` names that no installed item satisfies at step 1 or 2, sorted, each once, at most 4096.
pub(crate) fn missing_items_of(mut wanted: Vec<ItemDependency>, types: &[crate::files::item_types::ItemType], all: &[crate::files::library::LibraryItem]) -> Vec<ItemDependency> {
    wanted.sort();
    wanted.dedup();
    wanted.retain(|d| !matches!(pick_item(d, types, all), Some((1 | 2, _))));
    wanted.truncate(4096);
    wanted
}

/// A fresh ID: 16 hex digits, at random.
fn fresh() -> String {
    use std::hash::{BuildHasher, Hasher};
    // RandomState is seeded from the system's random source once a thread, then stepped; the hash of the clock mixes in.
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    format!("{:016x}", h.finish())
}

/// library.cpp's infoJson.
fn info_json(info: &PerformanceInfo) -> String {
    let tags: Vec<String> = info.tags.iter().map(|t| json::quote(t)).collect();
    let o = &info.origin;
    let origin = if o.library.is_empty() {
        "null".to_owned()
    } else {
        format!(r#"{{"library":{},"item":{},"hash":{}}}"#, json::quote(&o.library), json::quote(&o.item), json::quote(&o.hash))
    };
    format!(
        r#"{{"id":{},"name":{},"description":{},"tags":{},"color":{},"revision":{},"parent":{},"hash":{},"origin":{origin}}}"#,
        json::quote(&info.id),
        json::quote(&info.name),
        json::quote(&info.description),
        join(&tags),
        json::quote(&info.color),
        json::quote(&info.revision),
        json::quote(&info.parent),
        json::quote(&info.hash)
    )
}

/// library.cpp's infoSpan: the top-level info object, by its key, from its opening brace to just past its matching
/// one, outside strings.
pub fn info_span(text: &[u8]) -> Option<(usize, usize)> {
    crate::files::info::info_span(text, Path::new("")).ok()
}

/// assets::sha256File.
pub fn sha256_file(file: &Path) -> Result<String, String> {
    use sha2::Digest;
    let failed = || format!("cannot read {}", file.display());
    let mut f = std::fs::File::open(file).map_err(|_| failed())?;
    let mut s = sha2::Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buffer).map_err(|_| failed())?;
        if n == 0 {
            break;
        }
        s.update(buffer.get(..n).unwrap_or_default());
    }
    Ok(s.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Every entry under `root`, its folders' contents after them, links not followed (recursive_directory_iterator).
fn walk(root: &Path, each: &mut dyn FnMut(&Path, &std::fs::FileType) -> Result<(), String>) -> Result<(), String> {
    let list = std::fs::read_dir(root).map_err(|e| fs_error("directory_iterator::directory_iterator", &e, &[root]).message)?;
    for entry in list {
        let entry = entry.map_err(|e| fs_error("directory_iterator::operator++", &e, &[root]).message)?;
        let (path, kind) = (entry.path(), entry.file_type().map_err(|e| e.to_string())?);
        each(&path, &kind)?;
        if kind.is_dir() {
            walk(&path, each)?;
        }
    }
    Ok(())
}

/// The regular files under `root`, as paths relative to it, in std::filesystem::path's order (by component).
fn files_under(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    if root.is_dir() {
        walk(root, &mut |path, kind| {
            if kind.is_file() {
                files.push(path.strip_prefix(root).unwrap_or(path).to_path_buf());
            }
            Ok(())
        })?;
    }
    files.sort();
    Ok(files)
}

/// library.cpp's contentHash: the document, then each file of the plugins' state with its SHA-256.
fn content_hash(document: &str, nodes: &Path) -> Result<String, String> {
    use sha2::Digest;
    let mut summary = format!("{document}\n");
    for f in files_under(nodes)? {
        let generic = f.to_string_lossy().replace('\\', "/");
        summary += &format!("{generic} {}\n", sha256_file(&nodes.join(&f))?);
    }
    Ok(sha2::Sha256::digest(summary.as_bytes()).iter().map(|b| format!("{b:02x}")).collect())
}

/// performance.cpp's validateTree: at most 65,536 files and 16 GiB, no links, nothing but files and folders.
pub(super) fn validate_tree(root: &Path) -> Result<(), String> {
    let (mut files, mut bytes) = (0usize, 0u64);
    walk(root, &mut |path, kind| {
        files += 1;
        if files > 65536 || kind.is_symlink() || (!kind.is_dir() && !kind.is_file()) {
            return Err(bad("invalid or oversized asset tree"));
        }
        if kind.is_file() {
            let n = std::fs::metadata(path).map_err(|e| fs_error("file_size", &e, &[path]).message)?.len();
            if n > (16u64 << 30) - bytes {
                return Err(bad("assets exceed 16 GiB"));
            }
            bytes += n;
        }
        Ok(())
    })
}

/// package.cpp's hidden: a path with a part named from a dot.
fn hidden(relative: &Path) -> bool {
    relative.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
}

/// package.cpp's bundleDigest: a file's SHA-256; a folder's over its files' paths and theirs, hidden ones left out.
fn bundle_digest(build: &Path) -> Result<String, String> {
    use sha2::Digest;
    if build.is_file() {
        return sha256_file(build);
    }
    let mut files = Vec::new();
    walk(build, &mut |path, kind| {
        let relative = path.strip_prefix(build).unwrap_or(path).to_path_buf();
        if kind.is_symlink() {
            return Err(format!("a link in a plugin build: {}", path.display()));
        }
        if kind.is_file() && !hidden(&relative) {
            files.push(relative);
        }
        Ok(())
    })?;
    files.sort();
    let mut lines = String::new();
    for f in files {
        lines += &format!("{}\n{}\n", f.to_string_lossy().replace('\\', "/"), sha256_file(&build.join(&f))?);
    }
    Ok(sha2::Sha256::digest(lines.as_bytes()).iter().map(|b| format!("{b:02x}")).collect())
}

/// The newest write to `path`, or to anything in its bundle.
pub(super) fn newest(path: &Path) -> Option<SystemTime> {
    let mut newest = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    if path.is_dir() {
        let _ = walk(path, &mut |p, _| {
            if let Ok(t) = std::fs::symlink_metadata(p).and_then(|m| m.modified()) {
                newest = newest.max(Some(t));
            }
            Ok(())
        });
    }
    newest
}

/// performance.cpp's lv2Path.
pub(super) fn lv2_path(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e == "lv2")
}

/// The port list a node's entry holds.
fn ports(list: &[Port]) -> String {
    let items: Vec<String> = list.iter().map(|p| format!(r#"{{"id":{},"channels":{},"flags":{}}}"#, p.id, p.channels, p.flags)).collect();
    join(&items)
}

/// performance.cpp's checkInfo: a name, description, tags and color the library can hold.
pub(super) fn check_info_fields(name: &str, description: &str, tags: &[String], color: &str) -> Result<(), String> {
    let valid_color = color.is_empty() || (color.len() == 7 && color.starts_with('#') && color.bytes().skip(1).all(|c| c.is_ascii_hexdigit()));
    if name.len() > 256
        || description.len() > 4096
        || tags.len() > 32
        || tags.iter().any(|t| t.is_empty() || t.len() > 64 || t.contains('\0'))
        || name.contains('\0')
        || description.contains('\0')
        || !valid_color
    {
        return Err(bad("invalid info"));
    }
    Ok(())
}

fn check_info(info: &PerformanceInfo) -> Result<(), String> {
    check_info_fields(&info.name, &info.description, &info.tags, &info.color)
}

/// The data folder's sound asset store (assets.cpp's defaultRoot).
pub(super) fn assets_root() -> Result<PathBuf, String> {
    Ok(crate::files::data_home()?.join("assets"))
}

/// fs::absolute(path).lexically_normal().
fn normal(path: &Path) -> PathBuf {
    use std::path::Component;
    let absolute = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(path) };
    let mut out = PathBuf::new();
    for c in absolute.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// assets.cpp's escape: a folder in roots.tsv, with '%', tab and line breaks escaped.
fn escape(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '%' => "%25".to_owned(),
            '\t' => "%09".to_owned(),
            '\n' => "%0A".to_owned(),
            '\r' => "%0D".to_owned(),
            c => c.to_string(),
        })
        .collect()
}
pub(super) fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if c == b'%' && i + 2 < b.len() {
            let n = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).map_or(0, |h| {
                // strtol: the hex digits it reads from the start, 0 when none
                let digits: String = h.chars().take_while(char::is_ascii_hexdigit).collect();
                u8::from_str_radix(&digits, 16).unwrap_or(0)
            });
            out.push(n);
            i += 3;
        } else {
            out.push(c);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
fn plain(s: &str) -> bool {
    !s.contains(['\t', '\n', '\r', '\0'])
}

/// assets.cpp's RegistryLock: engines in several processes may share one store, so registry changes re-read it
/// under this exclusive lock. Held until dropped.
fn registry_lock(root: &Path) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(root).map_err(|e| fs_error("create_directories", &e, &[root]).message)?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(root.join(".lock")).map_err(|_| format!("cannot lock the sound asset registry in {}", root.display()))?;
    file.lock().map_err(|_| "cannot lock the sound asset registry".to_owned())?;
    Ok(file)
}

/// A sound asset a node's saved state names (assets::Ref).
pub struct AssetRef {
    pub library: String,
    pub path: String,
    pub sha256: String,
}

/// assets.cpp's Store::addRoot: `folder` is a root for garbage collection, what it uses kept installed.
fn add_root(folder: &Path, references: &[AssetRef]) -> Result<(), String> {
    let root = assets_root()?;
    let _registry = registry_lock(&root)?;
    let mut all: BTreeMap<PathBuf, Vec<(String, String, String)>> = BTreeMap::new();
    // Store::roots.
    if let Ok(text) = std::fs::read(root.join("roots.tsv")) {
        for line in String::from_utf8_lossy(&text).split('\n') {
            let mut fields = line.splitn(4, '\t');
            let Some(folder) = fields.next().filter(|f| !f.is_empty()) else { continue };
            let refs = all.entry(PathBuf::from(unescape(folder))).or_default();
            if let (Some(library), Some(sha256), Some(path)) = (fields.next(), fields.next(), fields.next()) {
                refs.push((library.to_owned(), sha256.to_owned(), path.to_owned()));
            }
        }
    }
    let at = normal(folder);
    all.insert(at.clone(), references.iter().map(|r| (r.library.clone(), r.sha256.clone(), r.path.clone())).collect());
    let mut text = String::new();
    for (f, refs) in &all {
        if *f != at && !f.exists() && f.parent().is_some_and(Path::exists) {
            continue; // deleted, not away
        }
        let name = escape(&f.to_string_lossy());
        if refs.is_empty() {
            text += &format!("{name}\n");
        }
        for (library, sha256, path) in refs {
            if plain(library) && plain(sha256) && plain(path) {
                text += &format!("{name}\t{library}\t{sha256}\t{path}\n");
            }
        }
    }
    crate::files::write_atomically(&root.join("roots.tsv"), &text)
}

impl Session {
    /// Session::performanceInfo: the open Performance's info, and whether what is open is not what was saved.
    pub fn performance_info(&self) -> PerformanceInfo {
        PerformanceInfo { unsaved: self.unsaved(), ..self.performance.info.clone() }
    }

    /// Says whether another Performance took the place of what was open, or it was read again, between two calls: the two
    /// differ then. A save, which may give what is open another ID, is none.
    pub fn opens(&self) -> u64 {
        self.performance.opens
    }

    /// Session::setPerformanceInfo: its name, description, tags and color; the ID, revisions and origin stay.
    /// Session::setKeepTempo: a Settings-level option (issue #471), kept in the engine's data folder so an engine restart
    /// keeps it.
    pub fn set_keep_tempo(&mut self, keep: bool) -> Result<(), String> {
        self.performance.keep_tempo = keep;
        crate::files::write_atomically(&crate::files::data_home()?.join("keep-tempo"), if keep { "1\n" } else { "0\n" })
    }
    pub fn keep_tempo(&self) -> bool {
        self.performance.keep_tempo
    }

    /// The level of the computer's USB audio on its direct path (#436), 0 to 1: a Settings-level option, kept in the engine's
    /// data folder like keep-tempo. The host plays it; a device without USB audio keeps it and plays nothing.
    pub fn set_usb_level(&mut self, level: f64) -> Result<(), String> {
        if !(0.0..=1.0).contains(&level) {
            return Err("the USB audio level is from 0 to 1".to_owned());
        }
        crate::files::write_atomically(&crate::files::data_home()?.join("usb-level"), &format!("{level}\n"))?;
        self.performance.usb_level = level;
        Ok(())
    }
    pub fn usb_level(&self) -> f64 {
        self.performance.usb_level
    }

    /// What goes to a computer over USB (#435): the graph's output channels `channel` and the next, a pair of the outputs as
    /// the recorder's output tap takes them (0 and 1 are the main pair). Saved in the engine's data folder like the USB level.
    /// Only a channel the graph has; one it lacks later (another device) sends the main pair.
    pub fn set_usb_output(&mut self, channel: u32) -> Result<(), String> {
        if channel >= self.output_channels() {
            return Err(format!("the outputs are channels 0 to {}", self.output_channels().saturating_sub(1)));
        }
        crate::files::write_atomically(&crate::files::data_home()?.join("usb-output-channel"), &format!("{channel}\n"))?;
        self.performance.usb_output = channel;
        Ok(())
    }
    pub fn usb_output(&self) -> u32 {
        self.performance.usb_output
    }
    /// The graph's output channels, all its output ports'.
    pub fn output_channels(&self) -> u32 {
        self.graph.output_ports().iter().fold(0, |sum, port| sum.saturating_add(port.channels))
    }
    /// The host's: whether it sends to a computer over USB (#435).
    pub fn set_usb_output_present(&mut self, present: bool) {
        self.performance.usb_output_present = present;
    }
    pub fn usb_output_present(&self) -> bool {
        self.performance.usb_output_present
    }

    /// Global Main Out folding mode (#1013), saved in the engine's data folder as JSON (`output-mode.json`) and
    /// applied atomically to the audio graph.
    pub fn set_output_mode(&mut self, mode: oscairn_engine_core::graph::OutputMode) -> Result<(), String> {
        let body = format!("{{\"format\":\"oscairn.outputMode\",\"version\":1,\"mode\":\"{}\"}}\n", mode.as_str());
        crate::files::write_atomically(&crate::files::data_home()?.join("output-mode.json"), &body)?;
        self.performance.output_mode = mode;
        self.graph.set_output_mode(mode);
        Ok(())
    }
    pub fn output_mode(&self) -> oscairn_engine_core::graph::OutputMode {
        self.performance.output_mode
    }

    /// Output port mirroring (#1032): sets whether extra output port `port` (`1 <= port < output_ports.len()`)
    /// mirrors Main Out post-`OutputMode`, persists `output-mirrors.json`, updates the graph atomically,
    /// and notifies `graph` subscribers.
    pub fn set_output_mirror(&mut self, port: u32, mirror: bool) -> Result<(), String> {
        let count = self.graph.output_ports().len();
        if !(1..64).contains(&port) || (port as usize) >= count {
            return Err(format!("output port {port} cannot mirror Main (available extra ports: 1..{count})"));
        }
        let next = if mirror {
            (self.performance.output_mirrors | (1u64 << port)) & !1u64
        } else {
            self.performance.output_mirrors & !(1u64 << port)
        };
        let list: Vec<String> = (1u32..64).filter(|&p| (next >> p) & 1 != 0).map(|p| p.to_string()).collect();
        let body = format!("{{\"format\":\"oscairn.outputMirrors\",\"version\":1,\"mirrors\":[{}]}}\n", list.join(","));
        crate::files::write_atomically(&crate::files::data_home()?.join("output-mirrors.json"), &body)?;
        self.performance.output_mirrors = next;
        self.graph.set_output_mirrors(next);
        self.revision += 1;
        self.publish(super::ChangeKind::Graph, 0, 0, 0.0, false);
        Ok(())
    }
    pub fn output_mirrors(&self) -> u64 {
        self.performance.output_mirrors & !1u64
    }

    pub fn set_performance_info(&mut self, info: &PerformanceInfo) -> Result<(), String> {
        check_info(info)?;
        let now = &self.performance.info;
        if info.name != now.name || info.description != now.description || info.tags != now.tags || info.color != now.color {
            self.saved = u64::MAX; // no state is saved now, until a save writes it
        }
        let now = &mut self.performance.info;
        (now.name, now.description, now.tags, now.color) = (info.name.clone(), info.description.clone(), info.tags.clone(), info.color.clone());
        Ok(())
    }

    /// Session::savePerformance: the open Performance into a new folder, `directory`, written whole.
    pub fn save_performance(&mut self, directory: &str) -> Result<(), String> {
        let (info, assets) = self.write_document(directory, self.performance.info.clone())?;
        self.performance.info = info;
        self.mark_saved();
        // A root for garbage collection (RFC 0009 step 4): what it uses stays installed.
        add_root(Path::new(directory), &assets)?;
        self.remember(Path::new(directory));
        self.performance.open_root = Some(directory.to_owned()); // the open Performance's saved files are now here
        Ok(())
    }

    /// The open Performance written into a new folder, `directory`, as save_performance writes it, but kept nowhere: what
    /// is open, whether it is unsaved, last.json and the asset roots stay as they were (a DAW's project state).
    pub fn snapshot_performance(&mut self, directory: &str) -> Result<(), String> {
        self.write_document(directory, self.performance.info.clone()).map(drop)
    }

    /// Session::remember: records this Performance in `last.json` once `reopenPerformance` has named it.
    pub(in crate::session) fn remember(&mut self, folder: &Path) {
        self.performance.opened = true;
        let Some(last) = self.performance.last.clone() else { return };
        let canonical = weakly_canonical(folder).unwrap_or_else(|| folder.to_path_buf());
        let id_part = if self.performance.info.id.is_empty() {
            String::new()
        } else {
            format!(r#","id":{}"#, json::quote(&self.performance.info.id))
        };
        let text = format!(r#"{{"performance":{}{id_part}}}"#, json::quote(&canonical.to_string_lossy())) + "\n";
        if text == self.performance.remembered {
            return; // written only when it changes: the same one opened again writes nothing
        }
        match crate::files::write_atomically(&last, &text) {
            Ok(()) => self.performance.remembered = text,
            Err(e) => eprintln!("oscairn: the open Performance is not remembered: {e}"),
        }
    }

    /// Session::lockPlugin: a plugin into a lock being written: this platform's build by its digest (once per build)
    /// where it loaded, else what the documents loaded said; other platforms' builds as they said.
    fn lock_plugin(&mut self, lock: &mut Vec<LockEntry>, format: &str, id: &str, version: &str, path: &str, stand_in: bool) {
        if lock.iter().any(|l| l.format == format && l.id == id && l.version == version) {
            return;
        }
        let here = oscairn_package::rules::platform();
        let digest = if stand_in { String::new() } else { self.build_digest(path, true) };
        for l in &self.performance.lock {
            if l.format == format && l.id == id && l.version == version && (l.platform != here || digest.is_empty()) {
                lock.push(l.clone());
            }
        }
        if !digest.is_empty() {
            lock.push(LockEntry { format: format.into(), id: id.into(), version: version.into(), platform: here, sha256: digest });
        }
    }

    /// Session::buildDigest: a build's digest, read again once it is rebuilt (or, `fresh`, whenever asked), at most once
    /// a second otherwise; empty when it is not there or cannot be read.
    pub(in crate::session) fn build_digest(&self, path: &str, fresh: bool) -> String {
        let mut digests = self.performance.digests.borrow_mut();
        let known = digests.entry(path.to_owned()).or_default();
        let now = Instant::now();
        if !fresh && !known.digest.is_empty() && known.checked.is_some_and(|c| now - c < Duration::from_secs(1)) {
            return known.digest.clone();
        }
        known.checked = Some(now);
        let at = Path::new(path);
        if !at.exists() {
            known.digest.clear();
            return String::new();
        }
        let newest = newest(at);
        if known.digest.is_empty() || known.newest != newest {
            known.newest = newest;
            known.digest = bundle_digest(at).unwrap_or_default();
        }
        known.digest.clone()
    }

    /// Session::writeDocument for a Performance: performance.json and its plugins' saved state, in a new folder
    /// published whole; the info it was saved with, and the sound assets it names.
    pub(in crate::session) fn write_document(&mut self, directory: &str, info: PerformanceInfo) -> Result<(PerformanceInfo, Vec<AssetRef>), String> {
        let (info, assets, _) = self.write_document_inner(directory, info, None)?;
        Ok((info, assets))
    }

    pub(in crate::session) fn write_document_inner(&mut self, directory: &str, mut info: PerformanceInfo, sound: Option<&Part>) -> Result<(PerformanceInfo, Vec<AssetRef>, Vec<String>), String> {
        let mut left = Vec::new();
        if self.staged {
            return Err(bad("commit staged graph edits before saving"));
        }
        self.end_glides();
        self.service()?; // as the C++ throws out of it
        if !self.pending.is_empty() {
            return Err(bad("parameter edits are still pending; retry after processing"));
        }
        let mapped = self.graph.mappings();
        if self.graph.nodes().count() > 256 || self.graph.note_connections().len() > 4096 || mapped.len() > 4096 {
            return Err(bad("graph exceeds Performance limits"));
        }
        if directory.contains('\0') {
            return Err("Invalid state directory".into()); // state_files::Bundle's
        }
        let bundle = Bundle::new(directory).map_err(|f| f.message)?;
        let nodes_folder = bundle.temporary.join("nodes");
        std::fs::create_dir(&nodes_folder).map_err(|e| fs_error("create_directory", &e, &[&nodes_folder]).message)?;
        let mut keys: BTreeMap<u32, String> = BTreeMap::from([(GRAPH_INPUT, "input".to_owned()), (GRAPH_OUTPUT, "output".to_owned())]);
        let leaving = &self.performance.leaving; // ringing out of the last Performance: not this one's
        let inside = sound.map(super::controls::part_nodes).unwrap_or_default();
        let ids: Vec<u32> = self.graph.nodes().map(|(id, _)| id).filter(|id| !leaving.contains(id) && sound.is_none_or(|_| inside.contains(id))).collect();
        for (i, &id) in ids.iter().enumerate() {
            keys.insert(id, format!("node-{}", i + 1));
        }
        let key = |keys: &BTreeMap<u32, String>, n: u32| keys.get(&n).cloned().ok_or_else(|| "map::at:  key not found".to_owned());
        let (mut nodes, mut lock, mut assets) = (Vec::new(), Vec::new(), Vec::new());
        let mut item_dependencies = Vec::new();
        let mut libraries = std::collections::BTreeSet::new();
        for &id in &ids {
            let Some(host) = self.graph.node(id).map(|n| n.host.clone()) else { continue };
            let k = key(&keys, id)?;
            let name = self.nodes.get(&id).cloned().unwrap_or_default();
            let (plugin_id, version, path) =
                host.descriptor(|d| (d.id.to_string_lossy().into_owned(), d.version.to_string_lossy().into_owned(), d.path.to_string_lossy().into_owned()));
            // RFC 0021 slice 3: a node sharing an engine saves its values, and the engine's first node the engine's state
            // too. In a Sound each saves its sound on its own instead, as an instance holding it alone, which joins an
            // engine again when it is loaded.
            let context = host.context();
            let (shared, alone) = if sound.is_some() { (None, context.as_ref()) } else { (context.as_ref(), None) };
            let source = self.effect_source(id);
            let engine = match (alone, keys.get(&source)) {
                (Some(_), _) => k.clone(),
                (None, Some(engine)) => engine.clone(),
                (None, None) => return Err(bad(format!("{name} shares its engine with a plugin outside the part"))),
            };
            let folder = nodes_folder.join(&k);
            let saved = match alone {
                Some(context) => load::save_sound_on(&host, context.own(), &folder),
                None => pool::save(&host, &folder.to_string_lossy()).map_err(|f| f.message),
            };
            saved
                .and_then(|()| match shared.filter(|_| source == id) {
                    Some(context) => context.engine.host.save_snapshot(&folder.join("engine").to_string_lossy()).map_err(|f| f.message),
                    None => Ok(()),
                })
                .map_err(|e| bad(format!("cannot save {name} ({plugin_id}): {e}")))?;
            // Sound assets are dependencies (RFC 0009): references, never the files. Asked after saving.
            let dependencies = host.asset_dependencies().map_err(|f| f.message)?;
            let mut listed = Vec::new();
            for (library, path, sha256, optional) in dependencies {
                listed.push(format!(
                    r#"{{"library":{},"path":{},"sha256":{}{}}}"#,
                    quote(&library)?,
                    quote(&path)?,
                    quote(&sha256)?,
                    if optional { r#","optional":true"# } else { "" }
                ));
                if let Some(item) = item_dependency(&library, &path, &sha256, optional)? {
                    item_dependencies.push(item);
                }
                libraries.insert(library.clone());
                assets.push(AssetRef { library, path, sha256 });
            }
            let choices = self.item_choices.get(&id).filter(|c| !c.is_empty()).cloned();
            for c in choices.iter().flatten() {
                item_dependencies.push(ItemDependency { kind: c.kind.clone(), id: c.id.clone(), sha256: c.sha256.clone() });
            }
            let format = if lv2_path(&path) { "lv2" } else { "clap" };
            self.lock_plugin(&mut lock, format, &plugin_id, &version, &path, !host.failure().is_empty());
            nodes.push(format!(
                r#"{{"key":{},"name":{},"plugin":{{"format":{},"id":{},"version":{},"pathHint":{}}},"engine":{},"inputs":{},"outputs":{},"noteInputs":{},"noteOutputs":{},"assets":{},"enabled":{}{}{}{},"sound":{}}}"#,
                quote(&k)?,
                quote(&name)?,
                quote(format)?,
                quote(&plugin_id)?,
                quote(&version)?,
                quote(&path)?,
                quote(&engine)?,
                host.ports(true, ports),
                alone.map_or(&*host, |c| &c.engine.host).ports(false, ports),
                host.note_input_ports(),
                host.note_output_ports(),
                join(&listed),
                !self.disabled.contains(&id),
                // Only a mode set on the node is stored; absent, it is the default where it sits (issue 477).
                self.off_modes.get(&id).map_or(String::new(), |m| format!(r#","offMode":"{}""#, m.name())),
                match self.roles.get(&id) {
                    Some(r) => format!(r#","role":{}"#, quote(r)?),
                    None => String::new(),
                },
                choices.as_ref().map_or(String::new(), |c| format!(r#","itemChoices":{}"#, item_choices_json(c))),
                shared.map_or("null".to_owned(), |c| format!(r#"{{"channel":{},"bus":{}}}"#, c.channel, c.bus))
            ));
        }
        // RFC 0011: wires with their owners and Mix settings, and the parts; graph routes follow from them.
        if self.wires.len() > MAX_AUDIO_CONNECTIONS || self.parts.len() > 256 {
            return Err(bad("wires or parts exceed Performance limits"));
        }
        let mut wires = Vec::new();
        for w in &self.wires {
            if sound.is_some() {
                let from = inside.contains(&w.from);
                let to = inside.contains(&w.to);
                if !from && !to {
                    continue;
                }
                if from != to {
                    if w.owner == WireOwner::User {
                        let from_name = |node: u32, inside: bool| {
                            if inside {
                                self.nodes.get(&node).cloned().unwrap_or_default()
                            } else if node == GRAPH_INPUT {
                                "the input".to_owned()
                            } else {
                                "the output".to_owned()
                            }
                        };
                        let to_name = |node: u32, inside: bool| {
                            if inside {
                                self.nodes.get(&node).cloned().unwrap_or_default()
                            } else if node == GRAPH_OUTPUT {
                                "the output".to_owned()
                            } else {
                                self.nodes.get(&node).cloned().unwrap_or_else(|| "elsewhere".to_owned())
                            }
                        };
                        left.push(format!("{} to {}", from_name(w.from, from), to_name(w.to, to)));
                    }
                    continue;
                }
            }
            wires.push(wire_text(w, &keys)?);
        }
        let mut parts = Vec::new();
        if sound.is_none() {
            for p in &self.parts {
                parts.push(part_text(p, &keys)?);
            }
        }
        let mut mappings = Vec::new();
        for m in &mapped {
            if sound.is_some() && (!inside.contains(&m.source) || !inside.contains(&m.target)) {
                continue;
            }
            mappings.push(format!(
                r#"{{"from":{},"lane":{},"to":{},"param":{}}}"#,
                quote(&key(&keys, m.source)?)?,
                m.lane,
                quote(&key(&keys, m.target)?)?,
                m.param
            ));
        }
        // The control tree: each control's value and targets, parameters by node key.
        let mut controls = Vec::new();
        for m in self.macros() {
            if sound.is_some_and(|part| m.part != part.id) {
                continue;
            }
            let mut targets = Vec::new();
            let mut morph = Vec::new(); // a part's two versions, both plain: a control of theirs has no other targets
            for (node, param, a, b) in if m.morph { self.morph_values(m) } else { Vec::new() } {
                if let Some(k) = keys.get(&node) {
                    morph.push(format!(r#"{{"node":{},"param":{param},"a":{},"b":{}}}"#, quote(k)?, numeric(a)?, numeric(b)?));
                }
            }
            for t in m.targets.iter().filter(|_| !m.morph) {
                if t.kind == TargetKind::Parameter && !keys.contains_key(&t.node) {
                    continue; // a plugin moved out of the part since
                }
                if sound.is_some() && t.kind == TargetKind::SendLevel {
                    continue; // a Sound has no sends
                }
                targets.push(target_text(t, &keys, sound.is_none())?);
            }
            let source = match keys.get(&m.source_node) {
                Some(k) if m.source_node != 0 => format!(r#","source":{{"node":{},"lane":{}}}"#, quote(k)?, m.source_lane), // a plugin's lane drives it
                _ => String::new(),
            };
            let morph = if m.morph { format!(r#","morph":{}"#, join(&morph)) } else { String::new() };
            controls.push(format!(
                r#"{{"id":{},"part":{},"name":{},"value":{},"targets":{}{source}{morph}}}"#,
                m.id,
                m.part,
                quote(&m.name)?,
                numeric(m.value)?,
                join(&targets)
            ));
        }
        let mut named = Vec::new();
        for (id, (name, fingerprint)) in asset_libraries()? {
            if libraries.contains(&id) {
                named.push(format!(r#"{{"id":{},"name":{},"fingerprint":{}}}"#, quote(&id)?, quote(&name)?, quote(&fingerprint)?));
            }
        }
        // RFC 0021: the library's info; the ID is made at the first save and kept by every later one.
        if info.id.is_empty() {
            info.id = fresh();
        }
        // A new revision at every save, its parent the one it was saved over.
        info.parent = std::mem::replace(&mut info.revision, fresh());
        if info.name.is_empty() {
            // fs::path::stem: none for a folder written with a slash at its end.
            let given = Path::new(directory);
            let named = !(directory.ends_with('/') || (cfg!(windows) && directory.ends_with('\\')));
            info.name = given.file_stem().filter(|_| named).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        }
        let locked: Vec<String> = lock
            .iter()
            .map(|l| {
                format!(
                    r#"{{"format":{},"id":{},"version":{},"platform":{},"sha256":{}}}"#,
                    json::quote(&l.format),
                    json::quote(&l.id),
                    json::quote(&l.version),
                    json::quote(&l.platform),
                    json::quote(&l.sha256)
                )
            })
            .collect();
        let pads = &self.pads;
        let mut banks = Vec::new();
        for bank in &pads.banks {
            let mut list = Vec::new();
            for a in bank {
                let pressure = ["none", "poly", "channel"].get(usize::from(a.pressure)).copied().unwrap_or("none");
                list.push(format!(r#"{{"note":{},"channel":{},"velocity":{},"pressure":"{pressure}"}}"#, a.note, a.channel, numeric(a.velocity)?));
            }
            banks.push(join(&list));
        }
        let source = if self.clock_source() == crate::transport::ClockSource::Internal { "internal" } else { "midi" };
        // The host's audio layout, whose ports have no flags.
        let port = |p: &oscairn_engine_core::graph::Port| format!(r#"{{"id":{},"channels":{},"flags":0}}"#, p.id, p.channels);
        let inputs: Vec<String> = self.graph.input_ports().iter().map(port).collect();
        let outputs: Vec<String> = self.graph.output_ports().iter().map(port).collect();
        // Scenes: all each holds, its scope; the parameters scenes leave alone; and the scene last selected.
        let mut scenes = Vec::new();
        for sc in self.scenes() {
            scenes.push(scene_text(sc, &keys)?);
        }
        let mut untouched = Vec::new();
        for &(node, param) in self.scene_untouched() {
            if let Some(k) = keys.get(&node) {
                untouched.push(format!(r#"{{"node":{},"param":{param}}}"#, quote(k)?));
            }
        }
        let mut untouched_parts = Vec::new();
        for u in self.scene_untouched_parts() {
            if self.parts.iter().any(|p| p.id == u.part) {
                untouched_parts.push(format!(r#"{{"part":{},"kind":"{}"}}"#, u.part, u.kind.name()));
            }
        }
        let untouched_parts = if untouched_parts.is_empty() {
            String::new()
        } else {
            format!(r#","sceneUntouchedParts":{}"#, join(&untouched_parts))
        };
        // Physical controls' overrides, while what they name is here.
        let mut assigned = Vec::new();
        for o in self.assignments() {
            let t = &o.target;
            if let Some(sound) = sound {
                if o.part != sound.id {
                    continue;
                }
                let passes = if o.passes { r#","passes":true"# } else { "" };
                if t.kind == AssignmentKind::Parameter {
                    if let Some(k) = keys.get(&t.node) {
                        assigned.push(format!(
                            r#"{{"control":{},"kind":"parameter","node":{},"param":{}{passes}}}"#,
                            quote(&o.control)?,
                            quote(k)?,
                            t.param
                        ));
                    }
                } else if t.kind == AssignmentKind::Control
                    && self.macros().iter().any(|m| m.id == t.id && m.part == sound.id)
                {
                    assigned.push(format!(
                        r#"{{"control":{},"kind":"control","id":{}{passes}}}"#,
                        quote(&o.control)?,
                        t.id
                    ));
                }
                continue;
            }
            if o.part != 0 && !self.parts.iter().any(|p| p.id == o.part) {
                continue;
            }
            let passes = if o.passes { r#","passes":true"# } else { "" };
            if t.kind == AssignmentKind::Parameter {
                if let Some(k) = keys.get(&t.node) {
                    assigned.push(format!(
                        r#"{{"control":{},"kind":"parameter","node":{},"param":{},"part":{}{passes}}}"#,
                        quote(&o.control)?,
                        quote(k)?,
                        t.param,
                        o.part
                    ));
                }
                continue;
            }
            if t.kind == AssignmentKind::Bypass {
                if let Some(k) = keys.get(&t.node) {
                    assigned.push(format!(r#"{{"control":{},"kind":"bypass","node":{},"part":{}{passes}}}"#, quote(&o.control)?, quote(k)?, o.part));
                }
                continue;
            }
            let here = match t.kind {
                AssignmentKind::Control => self.macros().iter().any(|m| m.id == t.id),
                AssignmentKind::Scene => t.id == 0 || self.scenes().iter().any(|x| x.id == t.id),
                AssignmentKind::Panic | AssignmentKind::Transport => true,
                AssignmentKind::SendLevel => self.parts.iter().any(|p| p.id == t.id && p.sends.iter().any(|x| x.bus == t.param)),
                _ => self.parts.iter().any(|p| p.id == t.id),
            };
            if here {
                let bus = if t.kind == AssignmentKind::SendLevel { format!(r#","bus":{}"#, t.param) } else { String::new() };
                assigned.push(format!(r#"{{"control":{},"kind":{},"id":{}{bus},"part":{}{passes}}}"#, quote(&o.control)?, quote(t.kind.name())?, t.id, o.part));
            }
        }
        let mut unlinked = Vec::new();
        for c in self.unlinked() {
            unlinked.push(quote(c)?);
        }
        let unlinked = if unlinked.is_empty() { String::new() } else { format!(r#","unlinked":{}"#, join(&unlinked)) };
        let mut momentary = Vec::new();
        for c in self.momentary() {
            momentary.push(format!(r#"{}:{{"latch":false}}"#, quote(c)?));
        }
        let momentary = if momentary.is_empty() { String::new() } else { format!(r#","physicalControls":{{{}}}"#, momentary.join(",")) };
        let mut input = Vec::new();
        if !self.poly_aftertouch() {
            input.push(r#""aftertouch":"channel""#);
        }
        if !self.input_controls() {
            input.push(r#""controls":false"#);
        }
        let input = if input.is_empty() { String::new() } else { format!(r#","input":{{{}}}"#, input.join(",")) };
        let mut play = Vec::new();
        if !self.play_view().view.is_empty() {
            play.push(format!(r#""view":{}"#, quote(&self.play_view().view)?));
        }
        let mut labels = Vec::new();
        for (control, label) in &self.play_view().labels {
            labels.push(format!("{}:{}", quote(control)?, quote(label)?));
        }
        if !labels.is_empty() {
            play.push(format!(r#""labels":{{{}}}"#, labels.join(",")));
        }
        // By node key, while the plugin is here.
        let mut pages = Vec::new();
        for (node, page) in &self.play_view().pages {
            if let Some(k) = keys.get(node) {
                pages.push(format!(r#"{{"node":{},"page":{}}}"#, quote(k)?, quote(page)?));
            }
        }
        if !pages.is_empty() {
            play.push(format!(r#""pages":[{}]"#, pages.join(",")));
        }
        let play = if play.is_empty() { String::new() } else { format!(r#","play":{{{}}}"#, play.join(",")) };
        let (master_level, master_pan) = self.master();
        let dependencies = item_dependencies_json(item_dependencies)?;
        let (head, tail) = if let Some(sound) = sound {
            let (chain, splits, groups) = chain_splits_text(sound, &keys)?;
            let head = r#"{"format":"oscairn.sound","version":9,"info":"#;
            let tail = format!(
                r#","libraries":{},"dependencies":{},"nodes":{},"wires":{},"part":{{"chain":{},"splits":{}{groups}}},"mappings":{},"controls":{},"assignments":{},"lock":{{"plugins":{}}}}}"#,
                join(&named),
                dependencies,
                join(&nodes),
                join(&wires),
                chain,
                splits,
                join(&mappings),
                join(&controls),
                join(&assigned),
                join(&locked)
            ) + "\n";
            (head, tail)
        } else {
            let head = r#"{"format":"oscairn.performance","version":14,"info":"#;
            // shortcut: the sections the Rust Session does not save yet, as the C++ writes them empty or at their defaults.
            let tail = format!(
                r#","libraries":{},"dependencies":{},"transport":{{"tempo":{},"clockSource":{}}},"audioInputs":{},"audioOutputs":{},"nodes":{},"wires":{},"parts":{},"mappings":{},"pads":{{"bank":{},"banks":{}}},"key":{},"master":{},"scenes":{},"sceneUntouched":{}{untouched_parts},"scene":{},"controls":{},"assignments":{}{unlinked}{momentary}{input}{play},"lock":{{"plugins":{}}}}}"#,
                join(&named),
                dependencies,
                numeric(self.shared.tempo.load(std::sync::atomic::Ordering::SeqCst))?,
                json::quote(source),
                join(&inputs),
                join(&outputs),
                join(&nodes),
                join(&wires),
                join(&parts),
                join(&mappings),
                pads.bank,
                join(&banks),
                musical_key_text(&self.key()),
                master_text(master_level, master_pan)?,
                join(&scenes),
                join(&untouched),
                self.selected_scene(),
                join(&controls),
                join(&assigned),
                join(&locked)
            ) + "\n";
            (head, tail)
        };
        info.hash = content_hash(&format!("{head}{tail}"), &nodes_folder)?;
        let out = format!("{head}{}{tail}", info_json(&info));
        if out.len() > MAX_DOCUMENT {
            return Err(bad("manifest exceeds size limit"));
        }
        if let Some(error) = json::preflight(out.as_bytes(), 32) {
            return Err(bad(error));
        }
        let document = if sound.is_some() { "sound.json" } else { "performance.json" };
        oscairn_clap_host::state::write(&bundle.temporary.join(document), out.as_bytes()).map_err(|f| f.message)?;
        validate_tree(&bundle.temporary)?;
        // On the drive before it has its name, so a power cut leaves all of it or none.
        crate::files::versions::sync_tree(&bundle.temporary);
        bundle.publish().map_err(|f| f.message)?;
        crate::files::versions::sync_path(Path::new(directory).parent().unwrap_or(Path::new("")));
        Ok((info, assets, left))
    }
}

/// A wire's entry (writeDocument's), its ends by node key.
fn wire_text(w: &Wire, keys: &BTreeMap<u32, String>) -> Result<String, String> {
    let key = |n: u32| keys.get(&n).ok_or_else(|| "map::at:  key not found".to_owned()).and_then(|k| quote(k));
    let pairs: Vec<String> = w.channels.iter().map(|(a, b)| format!("[{a},{b}]")).collect();
    let owner = if w.owner == WireOwner::Part { format!(r#""part","part":{}"#, w.part) } else { r#""user""#.to_owned() };
    Ok(format!(
        r#"{{"kind":{},"owner":{owner},"from":{},"to":{},"fromPort":{},"toPort":{},"channels":{},"level":{},"pan":{},"mute":{},"solo":{},"zones":{},"send":{},"split":{},"lane":{},"fader":{},"enabled":{}}}"#,
        if w.kind == WireKind::Audio { r#""audio""# } else { r#""notes""# },
        key(w.from)?,
        key(w.to)?,
        w.from_port,
        w.to_port,
        join(&pairs),
        numeric(w.level)?,
        numeric(w.pan)?,
        w.mute,
        w.solo,
        zones_text(&w.zones)?,
        w.send,
        w.split,
        w.lane,
        w.fader,
        w.enabled
    ))
}

/// performance.cpp's zonesText.
fn zones_text(zones: &[super::NoteZone]) -> Result<String, String> {
    let mut out = Vec::new();
    for z in zones {
        out.push(format!(
            r#"{{"keys":[{},{}],"velocities":[{},{}],"channels":{},"transpose":{},"curve":{},"fixedVelocity":{}{}}}"#,
            z.low_key,
            z.high_key,
            numeric(z.low_velocity)?,
            numeric(z.high_velocity)?,
            z.channels,
            z.transpose,
            numeric(z.curve)?,
            numeric(z.fixed_velocity)?,
            super::nonzero("ports", z.ports.into())
        ));
    }
    Ok(join(&out))
}

/// masterText.
fn master_text(level: f64, pan: f64) -> Result<String, String> {
    Ok(format!(r#"{{"level":{},"pan":{}}}"#, numeric(level)?, numeric(pan)?))
}

/// A key's entry, or map::at's throw.
fn key_text(keys: &BTreeMap<u32, String>, n: u32) -> Result<String, String> {
    quote(keys.get(&n).ok_or_else(|| "map::at:  key not found".to_owned())?)
}

/// A control target's entry (writeDocument's), its curve as detail::curveJson writes it with numeric.
fn target_text(t: &MacroTarget, keys: &BTreeMap<u32, String>, include_off_in: bool) -> Result<String, String> {
    let kind = match t.kind {
        TargetKind::Parameter => "parameter",
        TargetKind::PartLevel => "partLevel",
        TargetKind::PartMute => "partMute",
        TargetKind::Morph => "morph",
        TargetKind::SendLevel => "sendLevel",
        TargetKind::Macro => "control",
        TargetKind::Tempo => "tempo",
    };
    let curve = match t.curve {
        Curve::Db => format!(r#"{{"kind":"db","min":{},"max":{}}}"#, numeric(t.low)?, numeric(t.high)?),
        Curve::Power => format!(r#"{{"kind":"power","exponent":{}}}"#, numeric(t.exponent)?),
        Curve::Table => {
            let mut points = Vec::new();
            for &p in &t.points {
                points.push(numeric(p)?);
            }
            format!(r#"{{"kind":"table","points":[{}]}}"#, points.join(","))
        }
        c => format!(r#""{}""#, CURVE_KINDS.get(c as usize).copied().unwrap_or("linear")),
    };
    let at = match t.kind {
        TargetKind::Parameter => format!(r#","node":{},"param":{}"#, key_text(keys, t.node)?, t.param),
        TargetKind::Macro => format!(r#","control":{}"#, t.macro_id),
        TargetKind::Morph => format!(r#","from":{},"to":{}"#, t.scene_from, t.scene_to),
        TargetKind::SendLevel => format!(r#","part":{},"bus":{}"#, t.part, t.bus),
        TargetKind::PartLevel | TargetKind::PartMute => format!(r#","part":{}"#, t.part),
        TargetKind::Tempo => String::new(),
    };
    let off_in: Vec<String> = if include_off_in { t.off_in.iter().map(u32::to_string).collect() } else { Vec::new() };
    Ok(format!(
        r#"{{"kind":"{kind}"{at},"start":{},"end":{},"curve":{curve},"relative":{},"base":{},"offIn":{}}}"#,
        numeric(t.start)?,
        numeric(t.end)?,
        t.relative,
        numeric(t.base)?,
        join(&off_in)
    ))
}

/// writeDocument's ref: a wire a scene names, by its ends' keys.
fn wire_ref_text(r: &WireRef, keys: &BTreeMap<u32, String>) -> Result<String, String> {
    Ok(format!(
        r#""kind":{},"part":{},"from":{},"to":{},"fromPort":{},"toPort":{},"send":{},"split":{},"lane":{},"fader":{}"#,
        if r.kind == WireKind::Audio { r#""audio""# } else { r#""notes""# },
        r.part,
        key_text(keys, r.from)?,
        key_text(keys, r.to)?,
        r.from_port,
        r.to_port,
        r.send,
        r.split,
        r.lane,
        r.fader
    ))
}

/// A scene's entry (writeDocument's): all it holds, by node key; a plugin removed since leaves its entries behind.
fn scene_text(s: &Scene, keys: &BTreeMap<u32, String>) -> Result<String, String> {
    let here = |r: &WireRef| keys.contains_key(&r.from) && keys.contains_key(&r.to);
    let scope: Vec<String> = SCENE_KINDS.iter().enumerate().filter(|(k, _)| s.scope & (1 << k) != 0).map(|(_, n)| json::quote(n)).collect();
    let mut off = Vec::new();
    for n in &s.off {
        if let Some(k) = keys.get(n) {
            off.push(quote(k)?);
        }
    }
    let mut off_wires = Vec::new();
    for r in s.off_wires.iter().filter(|r| here(r)) {
        off_wires.push(format!("{{{}}}", wire_ref_text(r, keys)?));
    }
    let mut parts = Vec::new();
    for p in &s.parts {
        let zones = match &p.zones {
            Some(z) => format!(r#","zones":{}"#, zones_text(z)?),
            None => String::new(),
        };
        let mut sends = Vec::new();
        for &(bus, level) in &p.sends {
            sends.push(format!(r#"{{"bus":{bus},"level":{}}}"#, numeric(level)?));
        }
        let mut lanes = Vec::new();
        for l in &p.lanes {
            lanes.push(format!(
                r#"{{"split":{},"lane":{},"level":{},"pan":{},"mute":{},"solo":{}}}"#,
                l.split,
                l.lane,
                numeric(l.level)?,
                numeric(l.pan)?,
                l.mute,
                l.solo
            ));
        }
        parts.push(format!(
            r#"{{"part":{},"level":{},"pan":{},"mute":{},"solo":{},"sends":{},"lanes":{}{zones}}}"#,
            p.part,
            numeric(p.level)?,
            numeric(p.pan)?,
            p.mute,
            p.solo,
            join(&sends),
            join(&lanes)
        ));
    }
    let mut mixes = Vec::new();
    for m in s.wires.iter().filter(|m| here(&m.wire)) {
        mixes.push(format!(
            r#"{{{},"level":{},"pan":{},"mute":{},"solo":{}}}"#,
            wire_ref_text(&m.wire, keys)?,
            numeric(m.level)?,
            numeric(m.pan)?,
            m.mute,
            m.solo
        ));
    }
    let mut values = Vec::new();
    for &((node, param), value) in &s.values {
        if let Some(k) = keys.get(&node) {
            values.push(format!(r#"{{"node":{},"param":{param},"value":{}}}"#, quote(k)?, numeric(value)?));
        }
    }
    let mut controls = Vec::new();
    for &(m, v) in &s.macros {
        controls.push(format!(r#"{{"control":{m},"value":{}}}"#, numeric(v)?));
    }
    let tempo = match s.tempo {
        Some(t) if s.tempo_length != 0.0 => {
            let curve = match s.tempo_curve {
                TempoCurve::Linear => "linear",
                TempoCurve::Exponential => "exponential",
                TempoCurve::SCurve => "s-curve",
            };
            format!(r#","tempo":{},"tempoLength":{},"tempoCurve":"{curve}""#, numeric(t)?, numeric(s.tempo_length)?)
        }
        Some(t) => format!(r#","tempo":{}"#, numeric(t)?),
        None => String::new(),
    };
    Ok(format!(
        r#"{{"id":{},"name":{},"scope":{},"glide":{},"curve":"{}","launch":"{}","off":{},"offWires":{},"parts":{},"wires":{},"values":{},"controls":{},"master":{}{tempo}}}"#,
        s.id,
        quote(&s.name)?,
        join(&scope),
        s.glide,
        SCENE_CURVES.get(s.curve as usize).copied().unwrap_or("linear"),
        SCENE_LAUNCHES.get(s.launch as usize).copied().unwrap_or("now"),
        join(&off),
        join(&off_wires),
        join(&parts),
        join(&mixes),
        join(&values),
        join(&controls),
        master_text(s.master_level, s.master_pan)?
    ))
}

/// assets.cpp's Store::libraries (load): libraries.tsv's "id<TAB>fingerprint<TAB>path<TAB>name" lines, by ID, each
/// line std::getline reads whole (its name not empty), a later line for an ID replacing an earlier one. Name and
/// fingerprint by ID.
/// shortcut: read as UTF-8, lossily; the C++ keeps the bytes. Only a hand-edited registry can differ.
fn asset_libraries() -> Result<BTreeMap<String, (String, String)>, String> {
    let mut out = BTreeMap::new();
    let Ok(bytes) = std::fs::read(assets_root()?.join("libraries.tsv")) else { return Ok(out) };
    for line in String::from_utf8_lossy(&bytes).split('\n') {
        let mut fields = line.splitn(4, '\t');
        if let (Some(id), Some(fingerprint), Some(_path), Some(name)) = (fields.next(), fields.next(), fields.next(), fields.next()) {
            if !name.is_empty() {
                out.insert(id.to_owned(), (name.to_owned(), fingerprint.to_owned()));
            }
        }
    }
    Ok(out)
}

/// A part's chain, its splits, and its groups as a member of their own, only when it has any.
fn chain_splits_text(p: &Part, keys: &BTreeMap<u32, String>) -> Result<(String, String, String), String> {
    let chain_text = |entries: &[u32]| -> Result<String, String> {
        let mut chain = Vec::new();
        for &n in entries {
            chain.push(if n & SPLIT_MARK != 0 {
                format!(r#"{{"split":{}}}"#, n & !SPLIT_MARK)
            } else {
                quote(keys.get(&n).ok_or_else(|| "map::at:  key not found".to_owned())?)?
            });
        }
        Ok(join(&chain))
    };
    let mut splits = Vec::new();
    for sp in &p.splits {
        let mut lanes = Vec::new();
        for l in &sp.lanes {
            let port = if sp.kind == super::SplitKind::Ports { format!(r#","port":{}"#, l.port) } else { String::new() };
            lanes.push(format!(
                r#"{{"chain":{},"zones":{},"level":{},"pan":{},"mute":{},"solo":{}{port}}}"#,
                chain_text(&l.chain)?,
                zones_text(&l.zones)?,
                numeric(l.level)?,
                numeric(l.pan)?,
                l.mute,
                l.solo
            ));
        }
        let key = |n: u32| -> Result<String, String> {
            if n == 0 {
                Ok("null".to_owned())
            } else {
                quote(keys.get(&n).ok_or_else(|| "map::at:  key not found".to_owned())?)
            }
        };
        splits.push(format!(
            r#"{{"id":{},"kind":"{}","splitter":{},"joiner":{},"lanes":{}}}"#,
            sp.id,
            sp.kind.name(),
            key(sp.splitter)?,
            key(sp.joiner)?,
            join(&lanes)
        ));
    }
    let mut groups = Vec::new();
    for g in &p.groups {
        let knobs: Vec<String> = g.knobs.iter().map(u32::to_string).collect();
        groups.push(format!(r#"{{"id":{},"name":{},"entries":{},"knobs":{}}}"#, g.id, quote(&g.name)?, chain_text(&g.entries)?, join(&knobs)));
    }
    let groups = if groups.is_empty() { String::new() } else { format!(r#","groups":{}"#, join(&groups)) };
    Ok((chain_text(&p.chain)?, join(&splits), groups))
}

/// A part's entry (writeDocument's), its chain by node key.
fn part_text(p: &Part, keys: &BTreeMap<u32, String>) -> Result<String, String> {
    let (chain_text, splits_text, groups_text) = chain_splits_text(p, keys)?;
    let mut sends = Vec::new();
    for s in &p.sends {
        sends.push(format!(r#"{{"bus":{},"level":{}}}"#, s.bus, numeric(s.level)?));
    }
    let i = &p.input;
    let kind = match i.kind {
        super::InputKind::Notes => "notes",
        super::InputKind::Audio => "audio",
        super::InputKind::Bus => "bus",
        super::InputKind::None => "none",
    };
    let mut devices = Vec::new();
    for r in &i.devices {
        let name = |names: &[&'static str], n: usize| names.get(n).copied().unwrap_or_default();
        devices.push(format!(
            r#"{{"kind":"{}","port":{},"pattern":{},"match":"{}"}}"#,
            name(&super::DEVICE_RULE_KINDS, r.kind),
            r.port,
            quote(&r.pattern)?,
            name(&super::DEVICE_MATCHES, r.matching)
        ));
    }
    let mut midi_devices = Vec::new();
    for r in &p.midi_out.devices {
        let name = |names: &[&'static str], n: usize| names.get(n).copied().unwrap_or_default();
        midi_devices.push(format!(
            r#"{{"kind":"{}","port":{},"pattern":{},"match":"{}"}}"#,
            name(&super::DEVICE_RULE_KINDS, r.kind),
            r.port,
            quote(&r.pattern)?,
            name(&super::DEVICE_MATCHES, r.matching)
        ));
    }
    let from = if p.from.sound.is_empty() {
        "null".to_owned()
    } else {
        format!(
            r#"{{"sound":{},"revision":{},"name":{},"modified":{}}}"#,
            quote(&p.from.sound)?,
            quote(&p.from.revision)?,
            quote(&p.from.name)?,
            p.from.modified
        )
    };
    Ok(format!(
        r#"{{"id":{},"name":{},"input":{{"kind":"{kind}","port":{},"zones":{},"devices":{},"maxNotes":{},"reserve":{},"priority":{},"receive":{}{}}},"chain":{},"splits":{}{},"output":{},"level":{},"pan":{},"mute":{},"solo":{},"bus":{},"sends":{},"midiOut":{{"devices":{},"channel":{}}},"key":{},"from":{}}}"#,
        p.id,
        quote(&p.name)?,
        i.port,
        zones_text(&i.zones)?,
        join(&devices),
        i.max_notes,
        i.reserve,
        i.priority,
        super::pedals_json(i.pedals, i.functions),
        super::nonzero("part", i.part),
        chain_text,
        splits_text,
        groups_text,
        p.output,
        numeric(p.level)?,
        numeric(p.pan)?,
        p.mute,
        p.solo,
        p.bus,
        join(&sends),
        join(&midi_devices),
        p.midi_out.channel,
        p.key.as_ref().map_or_else(|| "null".to_owned(), musical_key_text),
        from
    ))
}

/// keyText: a key, its root and its scale's pitch classes.
fn musical_key_text(k: &super::MusicalKey) -> String {
    let steps: Vec<String> = (0..12).filter(|i| k.scale >> i & 1 != 0).map(|i: u32| i.to_string()).collect();
    format!(r#"{{"root":{},"scale":{}}}"#, k.root, join(&steps))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_as_to_chars_writes_them() {
        // Each as libc++'s std::to_chars(double) wrote it.
        for (value, text) in [
            (1.0, "1"),
            (0.25, "0.25"),
            (120.0, "120"),
            (-0.0, "-0"),
            (100000.0, "1e+05"),
            (12345.0, "12345"),
            (1e21, "1e+21"),
            (1e-7, "1e-07"),
            (0.0001, "1e-04"),
            (1e15, "1e+15"),
            (123e20, "1.23e+22"),
            (1.5e-10, "1.5e-10"),
            (123456789012.0, "123456789012"),
            (0.1 + 0.2, "0.30000000000000004"),
        ] {
            assert_eq!(numeric(value).ok().as_deref(), Some(text), "{value}");
        }
        assert!(numeric(f64::NAN).is_err());
    }

    // A power cut leaves all of a saved Performance or none of it: it is flushed under the name it is made with (#862).
    #[test]
    fn a_performance_is_on_the_drive_before_it_has_its_name() -> Result<(), String> {
        let folder = std::env::temp_dir().join(format!("oscairn-save-flushed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let folder = std::fs::canonicalize(&folder).map_err(|e| e.to_string())?;
        let saved = folder.join("Song");
        Session::new(48000.0, 256)?.write_document(&saved.to_string_lossy(), PerformanceInfo::default())?;
        let flushed = crate::files::versions::flushed(&folder);
        let _ = std::fs::remove_dir_all(&folder);
        let made = |p: &Path| p.parent().and_then(Path::file_name).is_some_and(|n| n.to_string_lossy().starts_with(".oscairn-state-"));
        assert!(flushed.iter().any(|p| p.ends_with("performance.json") && made(p)), "{flushed:?}");
        assert_eq!(flushed.last(), Some(&folder), "and its name after");
        Ok(())
    }

    #[test]
    fn the_info_block_is_found_outside_strings() {
        let text = br#"{"format":"x","info":{"id":"a}{","origin":{"library":"b"}},"rest":{}}"#;
        let (from, to) = info_span(text).unwrap_or_default();
        assert_eq!(text.get(from..to), Some(&br#"{"id":"a}{","origin":{"library":"b"}}"#[..]));
        assert_eq!(info_span(br#"{"info":{}}"#), None); // not after a comma: not the top-level block written
    }

    #[test]
    fn a_build_digest_leaves_hidden_files_out() {
        let build = std::env::temp_dir().join(format!("oscairn-digest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&build);
        let written = std::fs::create_dir_all(build.join("Contents"))
            .and_then(|()| std::fs::write(build.join("Contents/plugin"), b"code"))
            .and_then(|()| std::fs::write(build.join("b"), b"data"));
        assert!(written.is_ok());
        let before = bundle_digest(&build);
        let hidden = std::fs::create_dir_all(build.join(".git")).and_then(|()| std::fs::write(build.join(".git/x"), b"y"));
        let with_hidden = std::fs::write(build.join(".DS_Store"), b"z").and(hidden).map(|()| bundle_digest(&build));
        let changed = std::fs::write(build.join("b"), b"other").map(|()| bundle_digest(&build));
        let _ = std::fs::remove_dir_all(&build);
        // sha256("Contents/plugin\n" + sha256("code") + "\nb\n" + sha256("data") + "\n"), in std::filesystem::path's order
        assert_eq!(before.as_deref(), Ok("aa1556492cc10bcf123288151f85b76ba3418f6636ac0fa2d4dc1b6fb8586b37"));
        assert_eq!(with_hidden.ok(), Some(before.clone()));
        assert!(changed.is_ok_and(|c| c != before));
    }

    #[test]
    fn digests_are_the_ones_the_cpp_writes() {
        // Pinned: these values are what holds a lock's digests and a saved
        // Performance's hash to package.cpp's bundleDigest and library.cpp's contentHash.
        let root = std::env::temp_dir().join(format!("oscairn-hashes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let nodes = root.join("nodes");
        let written = std::fs::create_dir_all(nodes.join("a"))
            .and_then(|()| std::fs::write(nodes.join("a/s.bin"), b"state"))
            .and_then(|()| std::fs::write(nodes.join("a-b"), b"last"))
            .and_then(|()| std::fs::write(root.join("build.so"), b"code"));
        assert!(written.is_ok());
        let (file, hash, none) =
            (bundle_digest(&root.join("build.so")), content_hash(r#"{"format":"x"}"#, &nodes), content_hash(r#"{"format":"x"}"#, &root.join("missing")));
        let _ = std::fs::remove_dir_all(&root);
        // A build that is one file: its own SHA-256.
        assert_eq!(file.as_deref(), Ok("5694d08a2e53ffcae0c3103e5ad6f6076abd960eb1f8a56577040bc1028f702b"));
        // sha256(document + "\n" + "a/s.bin " + sha256("state") + "\n" + "a-b " + sha256("last") + "\n"): a folder's
        // files before a name that sorts after it by bytes ('/' > '-'), as std::filesystem::path compares.
        assert_eq!(hash.as_deref(), Ok("2b19be36274adebd24f10c4cd0ce06980696c556823e2baf30cc78bdba0e5ea9"));
        // No nodes folder: the document alone.
        assert_eq!(none.as_deref(), Ok("0bf6bb0b452cdbdb5cfe64da844842a73cfaf6bc6b888edf2af22318f0b1e66e"));
    }

    #[test]
    fn info_the_library_can_hold() {
        let tags = |n: usize| PerformanceInfo { tags: (0..n).map(|i| i.to_string()).collect(), ..Default::default() };
        assert!(check_info(&tags(32)).is_ok());
        assert!(check_info(&tags(33)).is_err());
        // A tag holds 64 bytes (UTF-8, as std::string::size counts), none empty and no NUL.
        let tag = |t: &str| PerformanceInfo { tags: vec![t.to_owned()], ..Default::default() };
        assert!(check_info(&tag(&"t".repeat(64))).is_ok());
        assert!(check_info(&tag(&"t".repeat(65))).is_err());
        assert!(check_info(&tag(&"\u{e9}".repeat(32))).is_ok());
        assert!(check_info(&tag(&format!("{}t", "\u{e9}".repeat(32)))).is_err());
        assert!(check_info(&tag("")).is_err());
        assert!(check_info(&tag("a\0b")).is_err());
        assert!(check_info(&PerformanceInfo { name: "x".repeat(256), color: "#a0B1c2".into(), ..Default::default() }).is_ok());
        assert!(check_info(&PerformanceInfo { name: "x".repeat(257), ..Default::default() }).is_err());
        assert!(check_info(&PerformanceInfo { color: "#a0b1cg".into(), ..Default::default() }).is_err());
    }

    #[test]
    fn roots_escape_and_back() {
        let folder = "a%b\tc\nd\re";
        assert_eq!(escape(folder), "a%25b%09c%0Ad%0De");
        assert_eq!(unescape(&escape(folder)), folder);
    }
    #[test]
    fn item_dependencies_are_normalized_and_checked() -> Result<(), String> {
        let document = json::parse(br#"{
            "nodes":[{"assets":[
                {"library":"","path":"org.z.model:z","sha256":"0000000000000000000000000000000000000000000000000000000000000000","optional":true},
                {"library":"","path":"org.a.model:b","sha256":"1111111111111111111111111111111111111111111111111111111111111111","optional":true},
                {"library":"","path":"org.a.model:a","sha256":"2222222222222222222222222222222222222222222222222222222222222222","optional":true},
                {"library":"","path":"org.a.model:a","sha256":"2222222222222222222222222222222222222222222222222222222222222222","optional":true},
                {"library":"samples","path":"sample:3333333333333333333333333333333333333333333333333333333333333333","sha256":"3333333333333333333333333333333333333333333333333333333333333333"}
            ]}],
            "dependencies":{"items":[
                {"type":"org.a.model","id":"a","sha256":"2222222222222222222222222222222222222222222222222222222222222222"},
                {"type":"org.a.model","id":"b","sha256":"1111111111111111111111111111111111111111111111111111111111111111"},
                {"type":"org.z.model","id":"z","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}
            ]}
        }"#).ok_or_else(|| "invalid test JSON".to_owned())?;
        check_item_dependencies(&document)?;
        assert!(item_dependency("", "org.example.model:id", "0", false)?.is_none());
        assert!(item_dependency("", "sample:id", "0", true)?.is_none());
        let wrong = json::parse(br#"{
            "nodes":[{"assets":[{"library":"","path":"org.a.model:a","sha256":"2222222222222222222222222222222222222222222222222222222222222222","optional":true}]}],
            "dependencies":{"items":[]}
        }"#).ok_or_else(|| "invalid test JSON".to_owned())?;
        assert!(check_item_dependencies(&wrong).is_err());
        let empty = json::parse(br#"{"nodes":[],"dependencies":{"items":[]}}"#).ok_or_else(|| "invalid test JSON".to_owned())?;
        check_item_dependencies(&empty)?;
        for hash in ["x".to_owned(), "A".repeat(64), "0".repeat(63), "0".repeat(65)] {
            let text = format!(r#"{{"nodes":[{{"assets":[{{"library":"","path":"org.a.model:a","sha256":"{hash}","optional":true}}]}}],"dependencies":{{"items":[{{"type":"org.a.model","id":"a","sha256":"{hash}"}}]}}}}"#);
            let document = json::parse(text.as_bytes()).ok_or_else(|| "invalid test JSON".to_owned())?;
            assert!(check_item_dependencies(&document).is_err(), "accepted malformed sha256 {hash}");
        }
        Ok(())
    }

    #[test]
    fn item_dependency_syntax_and_bounds_are_checked() -> Result<(), String> {
        let hash = "0".repeat(64);
        let malformed = [
            "org..model:a".to_owned(),
            "Org.model:a".to_owned(),
            "org.example/model:a".to_owned(),
            "org.model.:a".to_owned(),
            format!("{}.model:a", "a".repeat(124)),
            format!("org.example.model:{}", "a".repeat(65)),
            "org.example.model:".to_owned(),
            format!("org.example.model:{}", "é".repeat(33)),
        ];
        for path in malformed {
            assert!(item_dependency("", &path, &hash, true).is_err(), "accepted malformed item reference {path}");

        }
        let valid_type = format!("{}.model", "a".repeat(122));
        let valid_id = "a".repeat(64);
        let valid = item_dependency("", &format!("{valid_type}:{valid_id}"), &hash, true)?
            .ok_or_else(|| "a valid boundary reference was ignored".to_owned())?;
        assert_eq!(valid.kind.len(), 128);
        assert_eq!(valid.id.len(), 64);
        assert!(item_dependency("", &format!("org.example.model:{}", "é".repeat(32)), &hash, true)?.is_some());
        let long_id = "a".repeat(65);
        for (kind, id) in [("org..model", "a"), ("org.example.model", long_id.as_str())] {
            let path = format!("{kind}:{id}");
            let text = format!(r#"{{"nodes":[{{"assets":[{{"library":"","path":"{path}","sha256":"{hash}","optional":true}}]}}],"dependencies":{{"items":[{{"type":"{kind}","id":"{id}","sha256":"{hash}"}}]}}}}"#);
            let document = json::parse(text.as_bytes()).ok_or_else(|| "invalid test JSON".to_owned())?;
            assert!(check_item_dependencies(&document).is_err(), "accepted a matching malformed saved reference {path}");
        }
        Ok(())
    }
    #[test]
    fn duplicate_dependency_keys_are_refused() -> Result<(), String> {
        let hash = "0".repeat(64);
        let asset = format!(r#"{{"library":"","path":"org.a.model:a","sha256":"{hash}","optional":true}}"#);
        let item = format!(r#"{{"type":"org.a.model","id":"a","sha256":"{hash}"}}"#);
        let node = format!(r#"{{"assets":[{asset}]}}"#);
        let documents = [
            format!(r#"{{"nodes":[],"nodes":[{node}],"dependencies":{{"items":[]}}}}"#),
            format!(r#"{{"nodes":[{{"assets":[],"assets":[{asset}]}}],"dependencies":{{"items":[]}}}}"#),
            format!(r#"{{"nodes":[{node}],"dependencies":{{"items":[{item}]}},"dependencies":{{"items":[]}}}}"#),
        ];
        for (index, text) in documents.iter().enumerate() {
            let document = json::parse(text.as_bytes()).ok_or_else(|| "invalid test JSON".to_owned())?;
            assert!(check_item_dependencies(&document).is_err(), "accepted duplicate dependency keys in document {index}");
        }
        Ok(())
    }

    #[test]
    fn item_dependency_limit_is_enforced() -> Result<(), String> {
        let item = |i: usize| ItemDependency { kind: "org.example.model".into(), id: i.to_string(), sha256: "0".repeat(64) };
        let at_limit = item_dependencies_json((0..4096).map(item).collect())?;
        assert_eq!(at_limit.matches("\"type\"").count(), 4096);
        let past_limit = item_dependencies_json((0..4097).map(item).collect());
        assert!(past_limit.is_err());
        let duplicates = item_dependencies_json((0..4097).map(|_| item(0)).collect())?;
        assert_eq!(duplicates.matches("\"type\"").count(), 1);
        Ok(())
    }

    #[test]
    fn saved_item_dependencies_refuse_hostile_lists() -> Result<(), String> {
        let read = |doc: &str| saved_item_dependencies(&json::parse(doc.as_bytes()).ok_or("invalid JSON")?);
        let h = "a".repeat(64);
        assert!(read("{}")?.is_empty(), "none before Performance 14 and Sound 9");
        let one = read(&format!(r#"{{"dependencies":{{"items":[{{"type":"org.example.model","id":"m","sha256":"{h}"}}]}}}}"#))?;
        assert_eq!(one, [ItemDependency { kind: "org.example.model".into(), id: "m".into(), sha256: h.clone() }]);
        for hostile in [
            r#"{"dependencies":{}}"#.to_owned(),
            r#"{"dependencies":{"items":{}}}"#.to_owned(),
            format!(r#"{{"dependencies":{{"items":[{{"type":"org.example.model","id":"m","sha256":"{}"}}]}}}}"#, "A".repeat(64)),
            format!(r#"{{"dependencies":{{"items":[{{"type":"nodot","id":"m","sha256":"{h}"}}]}}}}"#),
            format!(r#"{{"dependencies":{{"items":[{{"type":"org.example.model","id":"","sha256":"{h}"}}]}}}}"#),
            format!(r#"{{"dependencies":{{"items":[{{"type":"org.example.model","id":"m","sha256":"{h}","path":"../x"}}]}}}}"#),
            format!(r#"{{"dependencies":{{"items":[{{"type":"org.example.model","id":"{}","sha256":"{h}"}}]}}}}"#, "x".repeat(65)),
            format!(r#"{{"dependencies":{{"items":[{}]}}}}"#, vec![format!(r#"{{"type":"org.example.model","id":"m","sha256":"{h}"}}"#); 4097].join(",")),
        ] {
            assert!(read(&hostile).is_err(), "{hostile:.120}");
        }
        Ok(())
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0052's host-drawn item pickers (item_choice.cpp, layout.cpp's layoutPickers): `assets.chosen` and `assets.choose`,
//! a choice as an edit with its undo and redo, and the mode rule (a picker with a filter hands its plugin the built-in
//! when the filter parameter moves to a value its item does not fit, and the value's last choice when there is one).
//! Everything here runs on the control thread; the plugin's set_item and get_item are main-thread calls, so the audio
//! thread never waits for them.

use super::library::asset_items_of;
use super::Session;
use crate::files::info::item_fits;
use crate::files::item_types::item_type;
use crate::files::library::LibraryItem;
use crate::json::{self, Value};
use std::path::Path;
use std::sync::atomic::Ordering::Acquire;
use std::sync::Arc;

/// Session::StoredChoice: a picker's last choice for one value of its filter parameter, saved with the node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StoredChoice {
    pub picker: String,
    pub value: i64,
    pub kind: String,
    pub id: String,
    pub sha256: String,
}

/// oscairn::LayoutPicker: an item-picker element as the layout check passes it; `param` u32::MAX without a filter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LayoutPicker {
    pub id: String,
    pub kind: String,
    pub none: String,
    pub label: String,
    pub max_version: u32,
    pub field: String,
    pub param: u32,
}

/// Session::ChoiceStep: the picker's item before and after ({id, sha256}, empty for the built-in) and the node's map.
#[derive(Clone, Debug)]
pub(crate) struct ChoiceStep {
    node: u32,
    picker: String,
    kind: String,
    before: (String, String),
    after: (String, String),
    map_before: Vec<StoredChoice>,
    map_after: Vec<StoredChoice>,
}

/// Session::ModeSeen: a filter parameter's value as last sent, with the frames processed then.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ModeSeen {
    value: f64,
    frames: u64,
    pending: bool,
}

/// Control::ItemChoice: what `assets.chosen` answers for one picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemChoice {
    pub picker: String,
    pub kind: String,
    pub id: String,
    pub sha256: String,
    pub name: String,
    pub built_in: bool,
    pub state: String,
    pub filter_value: Option<i64>,
}

/// Why a choice is refused: a request the layout or the library does not allow (-32602), or what the plugin or the
/// library said (C++ runtime_error).
#[derive(Debug)]
pub enum ChoiceError {
    Invalid(String),
    Failed(String),
}

pub(super) fn picker_word(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
fn picker_type(id: &str) -> bool {
    id.len() <= 128 && id.contains('.') && !id.starts_with("oscairn.") && id.split('.').all(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
}
fn picker_text(v: Option<&Value>) -> Option<&str> {
    match v {
        Some(Value::String(s)) => Some(s),
        _ => None,
    }
}
fn picker_whole(v: Option<&Value>) -> Option<u32> {
    let Some(Value::Number(n)) = v else { return None };
    let d = n.parse::<f64>().ok()?;
    (d >= 0.0 && d <= f64::from(u32::MAX) && d.floor() == d).then_some(d as u32)
}
fn picker_of(el: &Value) -> Option<LayoutPicker> {
    let id = picker_text(el.member("id")).filter(|s| picker_word(s))?;
    let kind = picker_text(el.member("type")).filter(|s| picker_type(s))?;
    let mut p = LayoutPicker { id: id.to_owned(), kind: kind.to_owned(), none: "Oscairn".to_owned(), label: String::new(), max_version: 0, field: String::new(), param: u32::MAX };
    if let Some(none) = el.member("none") {
        p.none = picker_text(Some(none)).filter(|n| !n.is_empty() && n.len() <= 32)?.to_owned();
    }
    if let Some(label) = el.member("label") {
        p.label = picker_text(Some(label))?.to_owned();
    }
    if let Some(v) = el.member("maxVersion") {
        p.max_version = picker_whole(Some(v))?;
    }
    if let Some(f) = el.member("filter") {
        if !matches!(f, Value::Object(_)) {
            return None;
        }
        p.field = picker_text(f.member("field")).filter(|s| picker_word(s))?.to_owned();
        p.param = picker_whole(f.member("param"))?;
    }
    Some(p)
}
fn collect_pickers(v: &Value, out: &mut Vec<LayoutPicker>) {
    if out.len() >= 64 {
        return;
    }
    match v {
        Value::Array(list) => list.iter().for_each(|e| collect_pickers(e, out)),
        Value::Object(members) => {
            if picker_text(v.member("element")) == Some("item-picker") {
                if let Some(p) = picker_of(v).filter(|p| !out.iter().any(|x| x.id == p.id)) {
                    out.push(p);
                }
                return;
            }
            members.iter().for_each(|(_, m)| collect_pickers(m, out));
        }
        _ => {}
    }
}

/// oscairn::layoutPickers: the item-picker elements of a plugin's layouts (oscairn_layout::folder's *.json files, by name,
/// never through a link), each id once (the first), at most 64. A file that is not JSON, and an element whose fields the
/// layout check would refuse, are left out.
pub(crate) fn layout_pickers(build: &Path, id: &str) -> Vec<LayoutPicker> {
    let mut out = Vec::new();
    if build.as_os_str().is_empty() {
        return out;
    }
    let folder = oscairn_layout::folder(build, id);
    let Ok(entries) = std::fs::read_dir(&folder) else { return out };
    let mut files: Vec<_> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()) && e.path().extension().is_some_and(|x| x == "json"))
        .map(|e| e.path())
        .collect();
    files.sort_by_key(|f| f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    files.truncate(64); // a plugin's layouts are a few screen modes
    for file in files {
        if out.len() >= 64 {
            break;
        }
        if std::fs::metadata(&file).map_or(true, |m| m.len() > 1024 * 1024) {
            continue;
        }
        let Ok(text) = std::fs::read(&file) else { continue };
        if json::preflight(&text, 64).is_some() {
            continue;
        }
        if let Some(doc) = json::parse(&text) {
            collect_pickers(&doc, &mut out);
        }
    }
    out
}

/// The load rule's pick (RFC 0052, "Which item a state gets") among the installed items of `kind` up to `max_version`,
/// in assets.items' order, by its steps up to `last`: the step that found it, 0 for none.
fn pick(types: &[crate::files::item_types::ItemType], all: &[LibraryItem], kind: &str, max_version: u32, item: &(String, String), last: u8) -> (u8, Option<LibraryItem>) {
    let Ok(listed) = asset_items_of(types, all, kind, max_version) else { return (0, None) }; // a type not known here
    for step in 1..=last {
        let found = listed.items.iter().find(|i| match step {
            1 => i.id == item.0 && i.hash == item.1,
            2 => i.hash == item.1,
            _ => i.id == item.0,
        });
        if let Some(i) = found {
            return (step, Some(i.clone()));
        }
    }
    (0, None)
}

fn item_of(kind: &str, i: &LibraryItem) -> oscairn_clap_sys::oscairn_item_t {
    let mut to = oscairn_clap_sys::oscairn_item_t::default();
    let fields = [kind.as_bytes(), i.id.as_bytes(), i.name.as_bytes(), i.hash.as_bytes(), i.library.as_bytes(), i.path.as_bytes()];
    for (slot, f) in [&mut to.type_[..], &mut to.id, &mut to.name, &mut to.sha256, &mut to.library, &mut to.path].into_iter().zip(fields) {
        let room = slot.len().saturating_sub(1); // asset_items_of keeps only what fits with its NUL
        slot.iter_mut().zip(f.iter().take(room)).for_each(|(c, &b)| *c = b as std::ffi::c_char);
    }
    to.version = i.version;
    to
}

impl Session {
    /// Session::pickersOf: the node's item pickers, read from its plugin's layouts once per instance.
    pub(super) fn pickers_of(&mut self, node: u32) -> Vec<LayoutPicker> {
        let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else { return Vec::new() };
        let address = Arc::as_ptr(&host) as usize;
        if let Some((seen, list)) = self.pickers.get(&node) {
            if *seen == address {
                return list.clone();
            }
        }
        let (path, id) = host.descriptor(|d| (d.path.to_string_lossy().into_owned(), d.id.to_string_lossy().into_owned()));
        let list = layout_pickers(Path::new(&path), &id);
        self.pickers.insert(node, (address, list.clone()));
        list
    }

    /// Session::chosenItems (assets.chosen).
    pub fn chosen_items(&mut self, node: u32) -> Result<Vec<ItemChoice>, ChoiceError> {
        if !self.nodes.contains_key(&node) {
            return Err(ChoiceError::Invalid(format!("no node {node}")));
        }
        let lib = self.library().map_err(ChoiceError::Failed)?;
        lib.collect();
        let (types, all) = (lib.types.clone(), lib.all_items().to_vec());
        let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        for p in self.pickers_of(node) {
            let mut c = ItemChoice { picker: p.id.clone(), kind: p.kind.clone(), id: String::new(), sha256: String::new(), name: p.none.clone(), built_in: true, state: "ok".to_owned(), filter_value: None };
            if let Ok(Some(current)) = host.get_item(&p.id) {
                c.built_in = false;
                c.name = pick(&types, &all, &p.kind, 0, &current, 2).1.map_or_else(|| current.0.clone(), |i| i.name);
                (c.id, c.sha256) = current;
            }
            if let Some(s) = self.choice_states.get(&(node, p.id.clone())) {
                c.state.clone_from(s);
            }
            if p.param != u32::MAX && self.has_parameter(node, p.param) {
                c.filter_value = Some(host.parameter_value(p.param).round() as i64);
            }
            out.push(c);
        }
        Ok(out)
    }

    /// Session::chooseItem (assets.choose): an edit, undone with edit.undo.
    pub fn choose_item(&mut self, node: u32, picker: &str, id: &str, sha256: &str) -> Result<(), ChoiceError> {
        if !self.nodes.contains_key(&node) {
            return Err(ChoiceError::Invalid(format!("no node {node}")));
        }
        let picked = self
            .pickers_of(node)
            .into_iter()
            .find(|x| x.id == picker)
            .ok_or_else(|| ChoiceError::Invalid(format!("no item picker {picker} in the node's layout")))?;
        if id.is_empty() != sha256.is_empty() {
            return Err(ChoiceError::Invalid("an item is chosen by its id and sha256, the built-in by both empty".to_owned()));
        }
        self.record(); // an edit waiting for its step comes first
        let lib = self.library().map_err(ChoiceError::Failed)?;
        lib.collect();
        let found = if id.is_empty() {
            None
        } else {
            match pick(&lib.types, lib.all_items(), &picked.kind, picked.max_version, &(id.to_owned(), sha256.to_owned()), 2) {
                (_, Some(i)) => Some(i),
                _ => return Err(ChoiceError::Invalid(format!("no installed {} item {id} for the picker {picker}", picked.kind))),
            }
        };
        let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else { return Err(ChoiceError::Invalid(format!("no node {node}"))) };
        let map_before = self.item_choices.get(&node).cloned().unwrap_or_default();
        let mut step = ChoiceStep {
            node,
            picker: picked.id.clone(),
            kind: picked.kind.clone(),
            before: host.get_item(&picked.id).ok().flatten().unwrap_or_default(),
            after: found.as_ref().map(|i| (i.id.clone(), i.hash.clone())).unwrap_or_default(),
            map_after: map_before.clone(),
            map_before,
        };
        if picked.param != u32::MAX && self.has_parameter(node, picked.param) {
            let value = host.parameter_value(picked.param).round() as i64;
            let m = &mut step.map_after;
            m.retain(|c| !(c.picker == picked.id && c.value == value));
            if let Some(i) = &found {
                m.push(StoredChoice { picker: picked.id.clone(), value, kind: picked.kind.clone(), id: i.id.clone(), sha256: i.hash.clone() });
            }
            m.sort_by(|a, b| (&a.picker, a.value).cmp(&(&b.picker, b.value)));
            if m.len() > 64 {
                return Err(ChoiceError::Invalid("a node keeps at most 64 item choices".to_owned()));
            }
        }
        let item = found.as_ref().map(|i| item_of(&picked.kind, i));
        host.set_item(&picked.id, &picked.kind, item.as_ref()).map_err(|f| ChoiceError::Failed(f.message))?; // the plugin's refusal: nothing changed
        if step.map_after.is_empty() {
            self.item_choices.remove(&node);
        } else {
            self.item_choices.insert(node, step.map_after.clone());
        }
        self.choice_states.remove(&(node, picked.id.clone()));
        let name = self.nodes.get(&node).cloned().unwrap_or_default();
        let label = format!("{name}: {} '{}'", if picked.label.is_empty() { &picked.id } else { &picked.label }, found.as_ref().map_or(picked.none.as_str(), |i| i.name.as_str()));
        self.push_choice(label, step);
        self.mark_edited_node(node);
        Ok(())
    }

    /// Session::handItem: the item {id, sha256} names by the load rule's steps 1 and 2 (or 3 and 4 when `fallback`), the
    /// built-in when empty; the state it found ("ok", "changed", "missing"). Err: what the plugin's refusal says.
    fn hand_item(&mut self, node: u32, picker: &LayoutPicker, item: &(String, String), fallback: bool) -> Result<String, String> {
        let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else { return Ok("ok".to_owned()) };
        if item.0.is_empty() {
            host.set_item(&picker.id, &picker.kind, None).map_err(|f| f.message)?;
            return Ok("ok".to_owned());
        }
        let lib = self.library()?;
        lib.collect();
        let (step, found) = pick(&lib.types, lib.all_items(), &picker.kind, picker.max_version, item, if fallback { 3 } else { 2 });
        let type_name = item_type(&lib.types, &picker.kind).map_or_else(|| picker.kind.clone(), |t| t.name.clone());
        // The load rule's report (RFC 0052): "<part>: <plugin>'s <type name> ...".
        let mut part_name = self.nodes.get(&node).cloned().unwrap_or_default();
        if let Some(p) = self.parts.iter().find(|p| super::controls::part_nodes(p).contains(&node)) {
            part_name.clone_from(&p.name);
        }
        let who = format!("{part_name}: {}'s {type_name}", host.descriptor(|d| d.name.to_string_lossy().into_owned()));
        if let Some(found) = found {
            host.set_item(&picker.id, &picker.kind, Some(&item_of(&picker.kind, &found))).map_err(|f| f.message)?;
            if step < 3 {
                return Ok("ok".to_owned());
            }
            self.performance.notices.push(format!("{who} '{}' has changed since this was saved; the installed one plays", found.name));
            return Ok("changed".to_owned());
        }
        host.set_item(&picker.id, &picker.kind, None).map_err(|f| f.message)?;
        self.performance.notices.push(format!("{who} '{}' is not installed; {} plays", item.0, picker.none));
        Ok("missing".to_owned())
    }

    /// Session::applyChoice: a choice undone or redone; false when the plugin refused it (the history stays).
    pub(super) fn apply_choice(&mut self, step: &ChoiceStep, undoing: bool) -> bool {
        let (item, map) = if undoing { (&step.before, &step.map_before) } else { (&step.after, &step.map_after) };
        if self.nodes.contains_key(&step.node) && self.graph.contains(step.node) {
            let picker = self.pickers_of(step.node).into_iter().find(|x| x.id == step.picker).unwrap_or_else(|| LayoutPicker {
                id: step.picker.clone(),
                kind: step.kind.clone(),
                none: "Oscairn".to_owned(),
                label: String::new(),
                max_version: 0,
                field: String::new(),
                param: u32::MAX,
            });
            match self.hand_item(step.node, &picker, item, true) {
                Ok(state) => {
                    if state == "ok" {
                        self.choice_states.remove(&(step.node, picker.id.clone()));
                    } else {
                        self.choice_states.insert((step.node, picker.id.clone()), state);
                    }
                }
                Err(e) => {
                    let name = self.nodes.get(&step.node).cloned().unwrap_or_default();
                    self.performance.notices.push(format!("{name} refused to {} its {} choice: {e}", if undoing { "undo" } else { "redo" }, step.picker));
                    return false;
                }
            }
            if map.is_empty() {
                self.item_choices.remove(&step.node);
            } else {
                self.item_choices.insert(step.node, map.clone());
            }
        }
        self.baseline = Some(Arc::new(self.model()));
        true
    }

    /// The filter values `node` opened with, recorded at its first control tick before anything of that tick changes them, so
    /// a value set since it opened is a mode change to `watch_modes`.
    pub(super) fn open_modes(&mut self, node: u32) {
        let frames = self.shared.frames_processed.load(Acquire);
        for p in self.pickers_of(node) {
            if let Some(&value) = self.observed.get(&(node, p.param)) {
                self.modes.entry((node, p.id)).or_insert(ModeSeen { value, frames, pending: false });
            }
        }
    }

    /// Session::watchModes, at each control tick: a filter value sent at an earlier tick, once a block has played it.
    pub(super) fn watch_modes(&mut self) {
        let frames = self.shared.frames_processed.load(Acquire);
        let nodes: Vec<u32> = self.nodes.keys().copied().collect();
        for node in nodes {
            for p in self.pickers_of(node) {
                if p.param == u32::MAX || !self.has_parameter(node, p.param) {
                    continue;
                }
                let Some(value) = self.graph.node(node).map(|n| n.host.parameter_value(p.param)) else { continue };
                let key = (node, p.id.clone());
                let Some(m) = self.modes.get_mut(&key) else {
                    self.modes.insert(key, ModeSeen { value, frames, pending: false }); // not seen as it opened (open_modes): taken to agree
                    continue;
                };
                if m.value != value {
                    *m = ModeSeen { value, frames, pending: true };
                    continue;
                }
                // A block has played the value since it was sent: the plugin's set_item now sees the new mode.
                if m.pending && frames > m.frames {
                    m.pending = false;
                    self.apply_mode(node, &p, value.round() as i64);
                }
            }
        }
    }

    /// Session::applyMode: the value's last choice, or the built-in when the item does not fit the value.
    fn apply_mode(&mut self, node: u32, picker: &LayoutPicker, value: i64) {
        let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else { return };
        let Ok(current) = host.get_item(&picker.id) else { return };
        let result = (|| -> Result<(), String> {
            let entry = self.item_choices.get(&node).and_then(|c| c.iter().find(|e| e.picker == picker.id && e.value == value)).cloned();
            if let Some(entry) = entry {
                if current.as_ref().is_some_and(|c| c.0 == entry.id && c.1 == entry.sha256) {
                    return Ok(());
                }
                let state = self.hand_item(node, picker, &(entry.id, entry.sha256), false)?; // the mode's model, by steps 1 and 2
                if state == "ok" {
                    self.choice_states.remove(&(node, picker.id.clone()));
                } else {
                    self.choice_states.insert((node, picker.id.clone()), state);
                }
                return Ok(());
            }
            let Some(current) = current else { return Ok(()) };
            let lib = self.library()?;
            lib.collect();
            if let (_, Some(found)) = pick(&lib.types, lib.all_items(), &picker.kind, 0, &current, 2) {
                if !item_fits(&found.fits, &picker.field, value) {
                    host.set_item(&picker.id, &picker.kind, None).map_err(|f| f.message)?; // the built-in for a mode its item does not fit
                    self.choice_states.remove(&(node, picker.id.clone()));
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            let name = self.nodes.get(&node).cloned().unwrap_or_default();
            self.performance.notices.push(format!("{name} refused its {} choice for the new mode: {e}", picker.id));
        }
    }
}

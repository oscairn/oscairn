// SPDX-License-Identifier: AGPL-3.0-or-later
//! Scenes (parts.cpp's scene half, parts.h's Scene) and the master (setMaster): a scene records what plays, and
//! selecting it gives that back for the kinds in its scope, at once or over its glide, now or at the next beat or bar.
//!
//! Sends and split lanes are captured and applied with the part's Mix; static faders, pans and sends compile their routes.
//! Nor are nodes marked edited for a reload (edited_, issue 333): that comes with the Performance section.

use super::{NoteZone, Part, Session, Wire, WireKind, WireOwner};
use crate::transport::TempoCurve;
use clap_sys::ext::params::{CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED};
use std::sync::atomic::Ordering::{Relaxed, SeqCst};

/// Scene::Kind, bit by bit, by the names scenes.scope takes.
pub const SCENE_KINDS: [&str; 6] = ["enabled", "mutes", "mix", "parameters", "mappings", "zones"];
pub const SCENE_CURVES: [&str; 3] = ["linear", "ease", "equal-power"];
pub const SCENE_LAUNCHES: [&str; 3] = ["now", "beat", "bar"];
pub(super) const ENABLED: u32 = 1;
pub(super) const MUTES: u32 = 2;
pub(super) const MIX: u32 = 4;
pub(super) const PARAMETERS: u32 = 8;
pub(super) const MAPPINGS: u32 = 16;
const ZONES: u32 = 32;
pub const EVERYTHING: u32 = 63;
/// A Performance's scenes and their names, as its document holds them (#645).
const MAX_SCENES: usize = 256;
const MAX_NAME: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SceneCurve {
    #[default]
    Linear,
    Ease,
    EqualPower,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Launch {
    #[default]
    Now,
    Beat,
    Bar,
}

/// A wire as a scene names it (parts.h's WireRef): by its ends, as a part's are rebuilt with new IDs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WireRef {
    pub kind: WireKind,
    pub part: u32, // 0: a user wire
    pub from: u32,
    pub to: u32,
    pub from_port: u32,
    pub to_port: u32,
    pub send: u32,
    pub split: u32,
    pub lane: u32,
    pub fader: bool,
}
impl WireRef {
    pub fn of(w: &Wire) -> WireRef {
        WireRef {
            kind: w.kind,
            part: if w.owner == WireOwner::Part { w.part } else { 0 },
            from: w.from,
            to: w.to,
            from_port: w.from_port,
            to_port: w.to_port,
            send: w.send,
            split: w.split,
            lane: w.lane,
            fader: w.fader,
        }
    }
}

/// Scene::PartState: a part's fader, its sends by bus, and its splits' lanes.
#[derive(Clone, PartialEq, Debug)]
pub struct PartState {
    pub part: u32,
    pub level: f64,
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
    pub sends: Vec<(u32, f64)>, // (bus, level)
    pub lanes: Vec<LaneState>,
    pub zones: Option<Vec<NoteZone>>, // Zones: the part's input zones; none: this scene leaves them alone
}
/// Scene::LaneState: a split lane's Mix.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct LaneState {
    pub split: u32,
    pub lane: u32,
    pub level: f64,
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
}
/// Scene::WireMix: a user wire's Mix row.
#[derive(Clone, PartialEq, Debug)]
pub struct WireMix {
    pub wire: WireRef,
    pub level: f64,
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
}

/// parts.h's Scene.
#[derive(Clone, PartialEq, Debug)]
pub struct Scene {
    pub id: u32,
    pub name: String,
    pub scope: u32, // the kinds selecting it applies
    pub glide: u32, // milliseconds
    pub curve: SceneCurve,
    pub launch: Launch,
    pub off: Vec<u32>,                  // Enabled: the plugins off
    pub off_wires: Vec<WireRef>,        // Enabled: the wires off
    pub parts: Vec<PartState>,          // Mutes (mute, solo), Mix (the rest) and Zones
    pub wires: Vec<WireMix>,            // Mix: user wires' Mix rows
    pub values: Vec<((u32, u32), f64)>, // Parameters, by node and parameter
    pub macros: Vec<(u32, f64)>,        // Parameters: each control's value
    pub master_level: f64,
    pub master_pan: f64,
    /// The tempo it sets when recalled (none: it leaves the tempo alone), over `tempo_length` seconds, or beats when
    /// negative, along `tempo_curve` (issue #471).
    pub tempo: Option<f64>,
    pub tempo_length: f64,
    pub tempo_curve: TempoCurve,
}
impl Default for Scene {
    fn default() -> Self {
        Scene {
            id: 0,
            name: String::new(),
            scope: EVERYTHING,
            glide: 0,
            curve: SceneCurve::Linear,
            launch: Launch::Now,
            off: Vec::new(),
            off_wires: Vec::new(),
            parts: Vec::new(),
            wires: Vec::new(),
            values: Vec::new(),
            macros: Vec::new(),
            master_level: 1.0,
            master_pan: 0.0,
            tempo: None,
            tempo_length: 0.0,
            tempo_curve: TempoCurve::Linear,
        }
    }
}

/// A glide in progress (Session::Transition): from what played to the scene, and the faders as its last step left them.
pub(super) struct Transition {
    from: Scene,
    to: Scene,
    start: u64,
    frames: u64,
    applied: Vec<(f64, bool)>,
}

/// The Session's scenes: the list, the parameters they leave alone, which is selected, and what is under way.
pub(super) struct Scenes {
    pub(super) list: Vec<Scene>,
    pub(super) untouched: Vec<(u32, u32)>,
    pub(super) selected: u32,
    pub(super) next: u32,
    pub(super) mapping: u32,
    pub(super) pending: Option<(u32, f64, f64)>, // a scene waiting for its beat, that beat, and the beat last seen
    pub(super) transition: Option<Transition>,
    applying: bool,
}
impl Default for Scenes {
    fn default() -> Self {
        Scenes { list: Vec::new(), untouched: Vec::new(), selected: 0, next: 1, mapping: 0, pending: None, transition: None, applying: false }
    }
}
impl Scenes {
    /// After an undo or redo: a scene the step took away is not the selected one, as when it is removed.
    pub(super) fn forget_gone(&mut self) {
        let gone = |list: &[Scene], id: u32| id != 0 && !list.iter().any(|s| s.id == id);
        if gone(&self.list, self.selected) {
            self.selected = 0;
        }
        if gone(&self.list, self.mapping) {
            self.mapping = 0;
        }
        if self.pending.is_some_and(|(id, ..)| gone(&self.list, id)) {
            self.pending = None;
        }
        self.next = self.list.iter().map(|s| s.id + 1).fold(self.next, u32::max);
    }
    /// Session::remove's part for scenes: the node's values, off state and wires out of every scene.
    pub(super) fn forget_node(&mut self, node: u32) {
        for scene in &mut self.list {
            let on = |r: &WireRef| r.from == node || r.to == node;
            scene.values.retain(|v| v.0 .0 != node);
            scene.off.retain(|&n| n != node);
            scene.off_wires.retain(|r| !on(r));
            scene.wires.retain(|m| !on(&m.wire));
        }
    }
    /// Session::removePart's part for scenes.
    pub(super) fn forget_part(&mut self, part: u32) {
        for scene in &mut self.list {
            scene.parts.retain(|s| s.part != part);
        }
    }
}

fn check_name(name: &str) -> Result<(), String> {
    if name.len() > MAX_NAME {
        return Err("a scene's name is at most 128 bytes".into());
    }
    Ok(())
}

impl Session {
    pub fn scenes(&self) -> &[Scene] {
        &self.scenes.list
    }
    pub fn scene_untouched(&self) -> &[(u32, u32)] {
        &self.scenes.untouched
    }
    pub fn selected_scene(&self) -> u32 {
        self.scenes.selected
    }
    pub fn master(&self) -> (f64, f64) {
        (self.master_level, self.master_pan)
    }

    pub(super) fn find_scene(&self, id: u32) -> Result<&Scene, String> {
        self.scenes.list.iter().find(|s| s.id == id).ok_or_else(|| "unknown scene".to_owned())
    }
    fn find_scene_mut(&mut self, id: u32) -> Result<&mut Scene, String> {
        self.scenes.list.iter_mut().find(|s| s.id == id).ok_or_else(|| "unknown scene".to_owned())
    }

    /// Session::Quiet around `f`: playing, not editing. An edit waiting for its step comes first, and what `f` changed
    /// is the baseline after.
    pub(super) fn quietly<T>(&mut self, f: impl FnOnce(&mut Session) -> T) -> T {
        self.record();
        self.quiet += 1;
        let t = f(self);
        self.quiet -= 1;
        self.baseline = Some(std::sync::Arc::new(self.model()));
        t
    }

    /// Session::touched: whether scenes touch a parameter: every automatable, writable one the user has not set aside,
    /// except a split's own mode parameters, which follow its kind and lanes.
    fn touched(&self, node: u32, id: u32, flags: u32) -> bool {
        flags & CLAP_PARAM_IS_AUTOMATABLE != 0
            && flags & CLAP_PARAM_IS_READONLY == 0
            && !self.split_node(node, true)
            && !self.scenes.untouched.contains(&(node, id))
    }

    /// Session::capture: all of it as it is now, pending edits included. The tempo is not captured: a scene carries
    /// one only when the user asks it to (scenes.tempo), so recalling a stored scene leaves the tempo alone (#471).
    pub(super) fn capture(&self, scene: &mut Scene) {
        scene.off = self.disabled.iter().copied().collect();
        scene.off_wires.clear();
        scene.wires.clear();
        for w in &self.wires {
            if !w.enabled {
                scene.off_wires.push(WireRef::of(w));
            }
            if w.owner == WireOwner::User && w.kind == WireKind::Audio {
                scene.wires.push(WireMix { wire: WireRef::of(w), level: w.level, pan: w.pan, mute: w.mute, solo: w.solo });
            }
        }
        scene.parts = self
            .parts
            .iter()
            .map(|p| {
                let mut lanes = Vec::new();
                for split in &p.splits {
                    for (index, lane) in split.lanes.iter().enumerate() {
                        lanes.push(LaneState {
                            split: split.id,
                            lane: index as u32,
                            level: lane.level,
                            pan: lane.pan,
                            mute: lane.mute,
                            solo: lane.solo,
                        });
                    }
                }
                PartState {
                    part: p.id,
                    level: p.level,
                    pan: p.pan,
                    mute: p.mute,
                    solo: p.solo,
                    sends: p.sends.iter().map(|send| (send.bus, send.level)).collect(),
                    lanes,
                    zones: (scene.scope & ZONES != 0).then(|| p.input.zones.clone()),
                }
            })
            .collect();
        scene.values.clear();
        for &node in self.nodes.keys() {
            for p in self.parameters(node).unwrap_or_default() {
                if self.touched(node, p.id, p.flags) {
                    scene.values.push(((node, p.id), self.parameter(node, p.id).unwrap_or(0.0)));
                }
            }
        }
        scene.macros = self.controls.list.iter().map(|m| (m.id, m.value)).collect();
        (scene.master_level, scene.master_pan) = (self.master_level, self.master_pan);
    }

    /// Session::addScene: a scene of what plays now, selected.
    pub fn add_scene(&mut self, name: &str) -> Result<u32, String> {
        check_name(name)?;
        if self.scenes.list.len() >= MAX_SCENES {
            return Err("a Performance has at most 256 scenes".into()); // as its document holds
        }
        let mut scene = Scene { id: self.scenes.next, name: name.to_owned(), ..Scene::default() };
        self.capture(&mut scene);
        self.scenes.list.push(scene);
        self.scenes.selected = self.scenes.next;
        self.scenes.next += 1;
        Ok(self.scenes.selected)
    }

    /// Session::storeScene.
    pub fn store_scene(&mut self, id: u32) -> Result<(), String> {
        let mut scene = self.find_scene(id)?.clone();
        self.capture(&mut scene);
        *self.find_scene_mut(id)? = scene;
        self.scenes.selected = id;
        self.restage_morphs()
    }

    /// Session::applyScene: the kinds in `scope`, each from what the scene holds; a part or wire added since keeps what
    /// it has. Faders change live gains or route gains in a new plan, parameters arrive as events at the next block, so
    /// held notes and tails go on. Staged graph edits are committed with it.
    fn apply_scene(&mut self, scene: &Scene, scope: u32) -> Result<(), String> {
        let has = |kind: u32| scope & kind != 0;
        let was = std::mem::replace(&mut self.scenes.applying, true);
        let result = self.apply_scene_flagged(scene, has);
        self.scenes.applying = was;
        result
    }
    fn apply_scene_flagged(&mut self, scene: &Scene, has: impl Fn(u32) -> bool) -> Result<(), String> {
        // Controls first: the scene's own faders and parameter values then have the last word. A control that morphs
        // between scenes keeps its place: it is the hand moving it.
        let mut faders = false;
        if has(PARAMETERS) {
            self.drive_scene_controls(&scene.macros, &mut faders)?;
        }
        let mut switched = false; // a plugin on or off: its wires compile
        if has(ENABLED) {
            let nodes: Vec<u32> = self.nodes.keys().copied().collect();
            for node in nodes {
                let on = !scene.off.contains(&node);
                if on == self.disabled.contains(&node) {
                    self.enable(node, on);
                    switched = true;
                }
            }
        }
        self.edit_mix(switched, |s| {
            if has(MIX) {
                (s.master_level, s.master_pan) = (scene.master_level, scene.master_pan);
            }
            for state in &scene.parts {
                for p in s.parts.iter_mut().filter(|p| p.id == state.part) {
                    if has(MUTES) {
                        (p.mute, p.solo) = (state.mute, state.solo);
                    }
                    if let (true, Some(zones)) = (has(ZONES), &state.zones) {
                        p.input.zones.clone_from(zones); // build_parts hands them to the engine as any zones edit does
                    }
                    if has(MIX) {
                        (p.level, p.pan) = (state.level, state.pan);
                        for send in &mut p.sends {
                            for was in &state.sends {
                                if was.0 == send.bus {
                                    send.level = was.1;
                                }
                            }
                        }
                        for split in &mut p.splits {
                            for lane in &state.lanes {
                                if lane.split == split.id {
                                    if let Some(l) = usize::try_from(lane.lane).ok().and_then(|i| split.lanes.get_mut(i)) {
                                        (l.level, l.pan, l.mute, l.solo) = (lane.level, lane.pan, lane.mute, lane.solo);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            s.build_parts()?;
            for w in &mut s.wires {
                let r = WireRef::of(w);
                if has(ENABLED) {
                    w.enabled = !scene.off_wires.contains(&r);
                }
                if has(MIX) && w.owner == WireOwner::User {
                    for m in scene.wires.iter().filter(|m| m.wire == r) {
                        (w.level, w.pan, w.mute, w.solo) = (m.level, m.pan, m.mute, m.solo);
                    }
                }
            }
            Ok(())
        })?;
        self.commit()?;
        // Only values that differ are sent, past the pending commands' limit if need be: a plugin takes what it can
        // each tick and the rest follow at the next.
        if has(PARAMETERS) {
            let morphed = super::morph::governed(&self.controls.list, &scene.macros); // where their morph's position put them
            for &((node, param), value) in scene.values.iter().filter(|v| !morphed.contains(&v.0)) {
                if self.graph.contains(node) && self.has_parameter(node, param) && self.parameter(node, param)? != value {
                    self.apply_value(node, param, value, false)?;
                }
            }
        }
        if let Some(tempo) = scene.tempo {
            if scene.tempo_length == 0.0 {
                self.set_tempo(tempo)?;
            } else {
                self.ramp_tempo(tempo, scene.tempo_length, scene.tempo_curve)?;
            }
        }
        Ok(())
    }

    /// Session::editMix: a scene's edit (its own build_parts included). When it changed only what live gains play,
    /// those are written and no plan is compiled (a glide's steps); otherwise it is compiled as edit_wires does.
    fn edit_mix(&mut self, compile: bool, edit: impl FnOnce(&mut Session) -> Result<(), String>) -> Result<(), String> {
        let (parts, wires, level, pan) = (self.parts.clone(), self.wires.clone(), self.master_level, self.master_pan);
        let undo = |s: &mut Session, parts: Vec<Part>, wires: Vec<Wire>, e: String| {
            (s.parts, s.wires) = (parts, wires);
            let _ = s.sync_wires();
            Err(e)
        };
        if let Err(e) = edit(self) {
            return undo(self, parts, wires, e);
        }
        if compile || !self.live_only(&parts, &wires, level, pan) {
            return match self.sync_wires() {
                Ok(()) => Ok(()),
                Err(e) => undo(self, parts, wires, e),
            };
        }
        self.write_live_gains();
        self.live_edit = true;
        self.live_mute = self.live_mute || parts.iter().zip(&self.parts).any(|(a, b)| a.mute != b.mute);
        Ok(())
    }

    /// Session::liveOnly: whether the parts and wires differ from before only in what live gains play.
    // A slot is live only while compileWires left the corresponding gain out of the route.
    fn live_only(&self, before: &[Part], wires_before: &[Wire], level: f64, pan: f64) -> bool {
        if (level != self.master_level || pan != self.master_pan) && self.static_master {
            return false;
        }
        if before.len() != self.parts.len() || wires_before.len() != self.wires.len() {
            return false;
        }
        for (was, now) in before.iter().zip(&self.parts) {
            let mut was = was.clone(); // with what live gains play taken from now: then nothing else may differ
            if was.id != now.id {
                return false;
            }
            if self.live_fader(now.id) {
                (was.level, was.mute) = (now.level, now.mute);
            }
            if self.live_pan(now.id) {
                was.pan = now.pan;
            }
            if was.sends.len() == now.sends.len() {
                for (old, new) in was.sends.iter_mut().zip(&now.sends) {
                    if old.bus == new.bus && self.live_send(now.id, new.bus) {
                        old.level = new.level;
                    }
                }
            }
            if was != *now {
                return false;
            }
        }
        // The user's wires as they were; the parts' wires built again from parts that differ only so, each still on
        // or off as it was.
        wires_before.iter().zip(&self.wires).all(|(a, b)| {
            (a.owner, a.kind, a.from, a.to, a.from_port, a.to_port, a.enabled) == (b.owner, b.kind, b.from, b.to, b.from_port, b.to_port, b.enabled)
                && (a.owner != WireOwner::User || a == b)
        })
    }

    /// Session::selectScene: at once, or at the next beat or bar while the transport plays (it waits, and selecting
    /// another replaces it); then over its glide, or at once.
    pub fn select_scene(&mut self, id: u32) -> Result<(), String> {
        let scene = self.find_scene(id)?.clone();
        if scene.launch != Launch::Now && self.shared.status_playing.load(SeqCst) {
            // shortcut: checked at each service tick (about 5 ms); schedule at the sample when scenes must land exactly.
            let [bar, bar_beats] = &self.shared.status_bar;
            let (from, unit) = if scene.launch == Launch::Bar { (bar.load(SeqCst), bar_beats.load(SeqCst)) } else { (0.0, 1.0) };
            let beat = self.shared.status_beat.load(SeqCst);
            self.scenes.pending = Some((id, from + (((beat - from) / unit + 1e-9).floor() + 1.0) * unit, beat));
            return Ok(());
        }
        self.scenes.pending = None;
        self.start_scene(&scene)
    }

    /// Session::startScene. Switching scenes is playing, not editing.
    fn start_scene(&mut self, scene: &Scene) -> Result<(), String> {
        self.quietly(|s| {
            s.scenes.transition = None;
            if scene.scope & MAPPINGS != 0 {
                s.scenes.mapping = scene.id;
            }
            s.scenes.selected = scene.id;
            if scene.glide == 0 {
                s.apply_scene(scene, scene.scope)?;
                s.sync_modulation(); // its mappings may change what modulates
                return Ok(());
            }
            let mut from = Scene::default();
            s.capture(&mut from);
            let frames = ((f64::from(scene.glide) * s.rate / 1000.0) as u64).max(1);
            let start = s.shared.frames_processed.load(Relaxed);
            s.scenes.transition = Some(Transition { from: from.clone(), to: scene.clone(), start, frames, applied: Vec::new() });
            s.blend_scenes(&from, scene, 0.0, scene.curve, 0.0, scene.scope)?; // what cannot glide changes now
            let applied = s.fader_levels();
            if let Some(t) = &mut s.scenes.transition {
                t.applied = applied;
            }
            s.sync_modulation();
            Ok(())
        })
    }

    /// Session::advanceScenes, each service tick: a scene waiting for its beat, and a glide's next step. Both wait
    /// while graph edits are staged, rather than committing them.
    pub(super) fn advance_scenes(&mut self) -> Result<(), String> {
        if self.staged {
            return Ok(());
        }
        if let Some((id, at, seen)) = &mut self.scenes.pending {
            let (id, beat) = (*id, self.shared.status_beat.load(SeqCst));
            let back = beat < std::mem::replace(seen, beat); // a DAW's loop went round: its beat may never come
            if back || !self.shared.status_playing.load(SeqCst) || beat >= *at {
                self.scenes.pending = None;
                if let Ok(scene) = self.find_scene(id).cloned() {
                    self.start_scene(&scene)?;
                }
            }
        }
        let Some(t) = &self.scenes.transition else { return Ok(()) };
        // A fader moved by hand since the last step: the glide stops where it is.
        if self.fader_levels() != t.applied {
            self.scenes.transition = None;
            return Ok(());
        }
        let at = self.shared.frames_processed.load(Relaxed).wrapping_sub(t.start) as f64 / t.frames as f64;
        let (from, to) = (t.from.clone(), t.to.clone());
        self.quietly(|s| {
            if at >= 1.0 {
                s.apply_scene(&to, to.scope)?;
                s.scenes.transition = None;
                return Ok(());
            }
            let result = s.blend_scenes(&from, &to, at, to.curve, 0.0, to.scope);
            let applied = s.fader_levels();
            if let Some(t) = &mut s.scenes.transition {
                t.applied = applied;
            }
            result
        })
    }

    pub(super) fn fader_levels(&self) -> Vec<(f64, bool)> {
        self.parts.iter().map(|p| (p.level, p.mute)).collect()
    }

    /// Session::blendScenes: the state at t (0..1) between two scenes, for the kinds in scope. Levels, pans, Mix rows
    /// and smooth parameters move along the curve (equal power moves levels by their power); what cannot glide (wires
    /// on or off, solos, stepped parameters) is `to`'s from `switch_at` on. A part or user wire muted on one side
    /// glides from or to silence, unmuted on the way.
    fn blend_scenes(&mut self, from: &Scene, to: &Scene, t: f64, curve: SceneCurve, switch_at: f64, scope: u32) -> Result<(), String> {
        if t >= 1.0 {
            return self.apply_scene(to, scope);
        }
        if t <= 0.0 && switch_at > 0.0 {
            return self.apply_scene(from, scope);
        }
        let eased = if curve == SceneCurve::Ease { t * t * (3.0 - 2.0 * t) } else { t };
        let mix = |a: f64, b: f64| a + (b - a) * eased;
        let gain = |a: f64, b: f64| if curve == SceneCurve::EqualPower { ((1.0 - t) * a * a + t * b * b).sqrt() } else { mix(a, b) };
        let switched = t >= switch_at;
        let mut mid = to.clone();
        if !switched {
            mid.off.clone_from(&from.off);
            mid.off_wires.clone_from(&from.off_wires);
            (mid.tempo, mid.tempo_length, mid.tempo_curve) = (from.tempo, from.tempo_length, from.tempo_curve);
        }
        for p in &mut mid.parts {
            let Some(f) = from.parts.iter().find(|x| x.part == p.part) else { continue };
            p.level = gain(if f.mute { 0.0 } else { f.level }, if p.mute { 0.0 } else { p.level });
            p.mute = f.mute && p.mute;
            if !switched {
                p.solo = f.solo;
            }
            p.pan = mix(f.pan, p.pan);
            for s in &mut p.sends {
                for was in f.sends.iter().filter(|x| x.0 == s.0) {
                    s.1 = gain(was.1, s.1);
                }
            }
            for l in &mut p.lanes {
                for was in f.lanes.iter().filter(|x| (x.split, x.lane) == (l.split, l.lane)) {
                    l.level = gain(if was.mute { 0.0 } else { was.level }, if l.mute { 0.0 } else { l.level });
                    l.mute = was.mute && l.mute;
                    if !switched {
                        l.solo = was.solo;
                    }
                    l.pan = mix(was.pan, l.pan);
                }
            }
        }
        for w in &mut mid.wires {
            for was in from.wires.iter().filter(|x| x.wire == w.wire) {
                w.level = gain(if was.mute { 0.0 } else { was.level }, if w.mute { 0.0 } else { w.level });
                w.mute = was.mute && w.mute;
                if !switched {
                    w.solo = was.solo;
                }
                w.pan = mix(was.pan, w.pan);
            }
        }
        for v in &mut mid.values {
            for was in from.values.iter().filter(|x| x.0 == v.0) {
                let (node, param) = v.0;
                let stepped = self.graph.contains(node)
                    && self.has_parameter(node, param)
                    && self.find_parameter(node, param).is_ok_and(|p| p.flags & CLAP_PARAM_IS_STEPPED != 0);
                v.1 = if stepped {
                    if switched {
                        v.1
                    } else {
                        was.1
                    }
                } else {
                    mix(was.1, v.1)
                };
            }
        }
        for (macro_id, value) in &mut mid.macros {
            for (_, was) in from.macros.iter().filter(|x| x.0 == *macro_id) {
                *value = mix(*was, *value);
            }
        }
        mid.master_level = gain(from.master_level, to.master_level);
        mid.master_pan = mix(from.master_pan, to.master_pan);
        self.apply_scene(&mid, scope)
    }

    /// Session::removeScene.
    pub fn remove_scene(&mut self, id: u32) -> Result<(), String> {
        self.find_scene(id)?;
        self.scenes.list.retain(|s| s.id != id);
        self.forget_scene_controls(id);
        if self.scenes.pending.is_some_and(|(p, ..)| p == id) {
            self.scenes.pending = None;
        }
        if self.scenes.selected == id {
            self.scenes.selected = 0;
        }
        if self.scenes.mapping == id {
            self.scenes.mapping = 0;
        }
        self.sync_modulation();
        self.restage_morphs()
    }

    /// Session::morphScenes: a control moving between two scenes by hand, the state at its value; what cannot glide
    /// switches halfway. Not while a scene is being applied (that control keeps its place).
    pub(super) fn morph_scenes(&mut self, from: u32, to: u32, t: f64) -> Result<(), String> {
        if self.scenes.applying {
            return Ok(());
        }
        let (Ok(from), Ok(to)) = (self.find_scene(from).cloned(), self.find_scene(to).cloned()) else { return Ok(()) };
        self.scenes.transition = None;
        self.scenes.pending = None;
        if to.scope & MAPPINGS != 0 {
            self.scenes.mapping = if t >= 0.5 { to.id } else { from.id };
        }
        self.blend_scenes(&from, &to, t, to.curve, 0.5, to.scope)?;
        self.sync_modulation();
        Ok(())
    }

    /// Session::setSceneName.
    pub fn set_scene_name(&mut self, id: u32, name: &str) -> Result<(), String> {
        self.find_scene(id)?;
        check_name(name)?;
        name.clone_into(&mut self.find_scene_mut(id)?.name);
        Ok(())
    }

    /// Session::setSceneTransition.
    pub fn set_scene_transition(&mut self, id: u32, glide: u32, curve: SceneCurve, launch: Launch) -> Result<(), String> {
        if glide > 60000 {
            return Err("a scene's glide is at most a minute".into());
        }
        let scene = self.find_scene_mut(id)?;
        (scene.glide, scene.curve, scene.launch) = (glide, curve, launch);
        self.restage_morphs()
    }

    /// Session::setSceneTempo: none, or a tempo set at once (length 0), over seconds, or over beats (negative).
    pub fn set_scene_tempo(&mut self, id: u32, tempo: Option<f64>, length: f64, curve: TempoCurve) -> Result<(), String> {
        if tempo.is_some_and(|t| !t.is_finite() || !(1.0..=1000.0).contains(&t)) {
            return Err("a scene tempo is between 1 and 1000 BPM".into());
        }
        if !length.is_finite() {
            return Err("a scene tempo change needs a length of seconds or beats".into());
        }
        let scene = self.find_scene_mut(id)?;
        (scene.tempo, scene.tempo_length, scene.tempo_curve) = (tempo, length, curve);
        Ok(())
    }

    /// Session::setSceneScope.
    pub fn set_scene_scope(&mut self, id: u32, scope: u32) -> Result<(), String> {
        if scope & !EVERYTHING != 0 {
            return Err("unknown scene kind".into());
        }
        self.find_scene_mut(id)?.scope = scope;
        self.restage_morphs()
    }

    /// Session::setSceneUntouched: set aside, a parameter's values go from every scene; taken back, it gets its current
    /// value in each.
    pub fn set_scene_untouched(&mut self, list: Vec<(u32, u32)>) -> Result<(), String> {
        for (i, &(node, param)) in list.iter().enumerate() {
            if !self.graph.contains(node) || !self.has_parameter(node, param) {
                return Err("unknown parameter".into());
            }
            if list.get(..i).is_some_and(|before| before.contains(&(node, param))) {
                return Err("a parameter listed twice".into());
            }
        }
        self.scenes.untouched = list;
        let mut now = Vec::new();
        for &node in self.nodes.keys() {
            for p in self.parameters(node).unwrap_or_default() {
                if self.touched(node, p.id, p.flags) {
                    now.push(((node, p.id), self.parameter(node, p.id).unwrap_or(0.0)));
                }
            }
        }
        let untouched = &self.scenes.untouched;
        for scene in &mut self.scenes.list {
            scene.values.retain(|v| !untouched.contains(&v.0));
            for v in &now {
                if !scene.values.iter().any(|x| x.0 == v.0) {
                    scene.values.push(*v);
                }
            }
        }
        self.restage_morphs()
    }

    /// Session::setMaster: the Performance's main output, by its live gains.
    /// Until the wires first compile the master is baked into their routes, so moving it compiles them.
    pub fn set_master(&mut self, level: f64, pan: f64) -> Result<(), String> {
        if !level.is_finite() || !(0.0..=2.0).contains(&level) || !pan.is_finite() || !(-1.0..=1.0).contains(&pan) {
            return Err("the master level is 0..2 and its pan -1..1".into());
        }
        if self.static_master {
            return self.edit_wires(|s| {
                (s.master_level, s.master_pan) = (level, pan);
                Ok(())
            });
        }
        (self.master_level, self.master_pan) = (level, pan);
        self.write_live_gains();
        self.live_edit = true;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn scene_limits() {
        let mut s = Session::new(48000.0, 512).unwrap();
        assert_eq!(s.add_scene(&"x".repeat(129)).unwrap_err(), "a scene's name is at most 128 bytes");
        for _ in 0..MAX_SCENES {
            s.add_scene(&"x".repeat(128)).unwrap();
        }
        assert_eq!(s.add_scene("").unwrap_err(), "a Performance has at most 256 scenes");
        assert_eq!(s.set_scene_name(1, &"y".repeat(129)).unwrap_err(), "a scene's name is at most 128 bytes");
        assert_eq!(s.set_scene_name(999, &"y".repeat(129)).unwrap_err(), "unknown scene");
    }

    #[test]
    fn a_scene_waits_for_the_hosts_bar() {
        use crate::transport::HostTransport;
        let mut s = Session::new(48000.0, 512).unwrap();
        let mut audio = s.take_audio().unwrap();
        let scene = s.add_scene("Verse").unwrap();
        let other = s.add_scene("Chorus").unwrap();
        s.set_scene_transition(scene, 0, SceneCurve::Linear, Launch::Bar).unwrap();
        // Bars of 7/8, three and a half beats, from beat 0.5: at 4, 7.5 and 11, none of them a bar of four's but the first.
        let mut at = |s: &mut Session, beats: f64| {
            let (mut left, mut right) = ([0f32; 1], [0f32; 1]);
            audio.follow_host(Some(HostTransport { playing: true, tempo: Some(120.0), beats: Some(beats), time_signature: Some((7, 8)), bar_start: 0.5, ..HostTransport::default() }));
            assert!(audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 1));
            s.service().unwrap();
            s.selected_scene()
        };
        assert_eq!(at(&mut s, 5.0), other);
        s.select_scene(scene).unwrap();
        assert_eq!(at(&mut s, 7.4), other, "the bar is not over");
        assert_eq!(at(&mut s, 7.5), scene, "the next bar");

        s.select_scene(other).unwrap();
        s.select_scene(scene).unwrap();
        assert_eq!(at(&mut s, 10.5), other);
        assert_eq!(at(&mut s, 7.5), scene, "a loop round before the bar's end: its end does not come");
    }
}

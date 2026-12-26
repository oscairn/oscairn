// SPDX-License-Identifier: AGPL-3.0-or-later
//! A part's second version, B, beside its own, A, and the morph between them (#497). The morph is a control of the part's
//! (`Macro::morph`): its value is the position, 0 at A and 1 at B, so a knob, a wheel, a scene, a super knob or a plugin's
//! lane moves it as any control. Its targets are made here, one for each parameter in which the versions differ, from A's
//! value to B's; a parameter without one is the same in both. An edit goes to the version heard: A at 0, B at 1, both in
//! between. What the plugin does not let a host automate (its polyphony, its routing, its model) is never apart.
//!
//! A morph's parameters glide on the audio thread (`Graph::glide_parameter`), so moving it makes no steps.

use super::controls::{contributions, parameter_info, set_base, Curve, Destination, Macro, MacroTarget, TargetKind};
use super::{ChangeKind, Session};
use clap_sys::ext::params::{CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED};
use oscairn_clap_host::Parameter;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

/// The parameters one morph holds two values of, at most, as many as a lane moves. Past them an edit is of both versions.
pub(super) const MORPH_VALUES: usize = 1024;
/// Control ticks without a block after which the audio is taken as stopped: a glide would wait for it.
const STOPPED_TICKS: u32 = 200;

/// What an edit did to a parameter's two values: before and after, as fractions of its range; none, the same in both.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct MorphEdit {
    pub(super) control: u32,
    pub(super) from: Option<(f64, f64)>,
    pub(super) to: Option<(f64, f64)>,
}

/// A parameter on its way to `to`: what the graph was last told, and the frame by which it is there.
pub(super) struct Glide {
    to: f64,
    sent: Option<f64>,
    until: u64,
}
/// The parameters gliding, and the frames the audio thread had played at the last tick, with the ticks since they moved.
#[derive(Default)]
pub(super) struct Glides {
    moving: BTreeMap<(u32, u32), Glide>,
    /// The parameters held in a plugin's own window: only what comes while one is held is an edit, not an echo.
    pub(super) held: BTreeSet<(u32, u32)>,
    frames: u64,
    still: u32,
}

fn fraction(p: &Parameter, plain: f64) -> f64 {
    ((plain - p.minimum) / (p.maximum - p.minimum)).clamp(0.0, 1.0)
}
fn plain(p: &Parameter, fraction: f64) -> f64 {
    p.minimum + (p.maximum - p.minimum) * fraction
}
fn stepped(p: &Parameter) -> bool {
    p.flags & CLAP_PARAM_IS_STEPPED != 0
}
fn destination(node: u32, param: u32) -> MacroTarget {
    MacroTarget { node, param, ..MacroTarget::default() }
}
/// A morph's target for a parameter, from A's value to B's.
fn between(p: &Parameter, node: u32, (a, b): (f64, f64), base: f64) -> MacroTarget {
    let curve = if stepped(p) { Curve::Step } else { Curve::Linear };
    MacroTarget { curve, start: a, end: b, base, glide: !stepped(p), ..destination(node, p.id) }
}
/// The parameters under the morphs whose position a scene holds: that sets them, not the value the scene has of each.
pub(super) fn governed(macros: &[Macro], held: &[(u32, f64)]) -> BTreeSet<(u32, u32)> {
    macros.iter().filter(|m| m.morph && held.iter().any(|h| h.0 == m.id)).flat_map(|m| &m.targets).map(|t| (t.node, t.param)).collect()
}

/// The two values after an edit that is heard as `to`: `x` the position, `at` what the morph gave there before.
fn edited(stepped: bool, x: f64, (a, b): (f64, f64), at: f64, to: f64) -> (f64, f64) {
    if x <= 0.0 || (stepped && x < 0.5) {
        return (to, b);
    }
    if x >= 1.0 || stepped {
        return (a, to);
    }
    if a == b {
        return (to, to);
    }
    let by = to - at;
    // Both move alike; where one is at its end, the other goes as far as what is heard needs.
    if !(0.0..=1.0).contains(&(b + by)) {
        let b = (b + by).clamp(0.0, 1.0);
        return (((to - x * b) / (1.0 - x)).clamp(0.0, 1.0), b);
    }
    let a = (a + by).clamp(0.0, 1.0);
    (a, ((to - (1.0 - x) * a) / x).clamp(0.0, 1.0))
}

/// A morph's target for a parameter from its two plain values. None: the plugin has them the same, or takes none.
pub(super) fn apart(p: &Parameter, node: u32, a: f64, b: f64) -> Option<MacroTarget> {
    if p.flags & CLAP_PARAM_IS_READONLY != 0 || p.maximum <= p.minimum {
        return None;
    }
    let (a, b) = (fraction(p, a), fraction(p, b));
    (a != b).then(|| between(p, node, (a, b), a))
}

impl Session {
    /// A second version of a part's sound, B, the same as A until an edit sets them apart: the control that morphs.
    pub fn add_morph(&mut self, part: u32) -> Result<u32, String> {
        self.find_part(part)?;
        if self.controls.list.iter().any(|m| m.morph && m.part == part) {
            return Err("the part has two versions already".into());
        }
        let id = self.add_macro("Morph", part)?;
        for m in self.controls.list.iter_mut().filter(|m| m.id == id) {
            m.morph = true;
        }
        Ok(id)
    }

    /// One version made the same as the other: B as A is (`to_b`), or A as B is. One undo step.
    pub fn copy_morph(&mut self, control: u32, to_b: bool) -> Result<(), String> {
        let m = self.controls.list.iter().find(|m| m.id == control && m.morph).cloned().ok_or("not a morph")?;
        self.record();
        let mut changes = Vec::new();
        for t in &m.targets {
            let (Some(p), Ok(before)) = (parameter_info(&self.graph, t.node, t.param), self.parameter(t.node, t.param)) else { continue };
            let sum = contributions(&self.controls.list, self.scenes.mapping, t, 0, 0.0).at(t.base);
            let heard = (sum - t.point(m.value) + if to_b { t.start } else { t.end }).clamp(0.0, 1.0);
            self.set_ends(control, &p, t.node, None, heard);
            let value = if stepped(&p) { plain(&p, heard).round() } else { plain(&p, heard) };
            if stepped(&p) {
                self.apply_parameter(t.node, t.param, value)?;
            } else {
                self.glide_to(t.node, t.param, value)?;
            }
            self.note_written(t.node, t.param);
            changes.push((t.node, t.param, before, value, MorphEdit { control, from: Some((t.start, t.end)), to: None }));
        }
        if !changes.is_empty() {
            self.push_morph_copy(if to_b { "Copy A to B" } else { "Copy B to A" }, changes);
            self.morph_edited(true)?;
        }
        Ok(())
    }

    /// The morph a parameter is under, or would be once the versions differ in it: its part has one, and the plugin lets a
    /// host automate it (as a scene's: `touched`).
    fn morph_over(&self, node: u32, p: &Parameter) -> Option<&Macro> {
        if p.flags & CLAP_PARAM_IS_AUTOMATABLE == 0 || p.flags & CLAP_PARAM_IS_READONLY != 0 || p.maximum <= p.minimum || self.split_node(node, true) {
            return None;
        }
        self.controls.list.iter().filter(|m| m.morph).find(|m| self.nodes_of(m.part).is_ok_and(|nodes| nodes.contains(&node)))
    }

    /// A parameter's edit, from `before` to `after` (plain), into the version heard. None: it is of both.
    pub(super) fn edit_morph(&mut self, node: u32, param: u32, before: f64, after: f64) -> Option<MorphEdit> {
        let p = parameter_info(&self.graph, node, param)?;
        let m = self.morph_over(node, &p)?;
        let (control, x, count) = (m.id, m.value, m.targets.len());
        let t = destination(node, param);
        let mine = m.targets.iter().find(|o| o.same_destination(&t));
        let from = mine.map(|t| (t.start, t.end));
        let (now, to) = (fraction(&p, before), fraction(&p, after));
        // What the morph gives now, and what is heard with every other control's offset.
        let base = self.controls.list.iter().flat_map(|m| &m.targets).find(|o| o.same_destination(&t)).map_or(now, |o| o.base);
        let sum = contributions(&self.controls.list, self.scenes.mapping, &t, 0, 0.0);
        let (at, heard) = mine.map_or_else(|| (sum.base_for(now, base), now), |t| (t.point(x), sum.at(base)));
        let own = if at == heard { to } else { (at + (to - heard)).clamp(0.0, 1.0) }; // exact where no other control adds to it
        let ends = edited(stepped(&p), x, from.unwrap_or((at, at)), at, own);
        let ends = Some(ends).filter(|(a, b)| a != b);
        if from == ends || (from.is_none() && count >= MORPH_VALUES) {
            return from.map(|_| MorphEdit { control, from, to: ends });
        }
        self.set_ends(control, &p, node, ends, to);
        Some(MorphEdit { control, from, to: ends })
    }

    /// A parameter's two values under a morph; none, the same in both, where `heard` is what it is then.
    fn set_ends(&mut self, control: u32, p: &Parameter, node: u32, ends: Option<(f64, f64)>, heard: f64) {
        let t = destination(node, p.id);
        let base = self.controls.list.iter().flat_map(|m| &m.targets).find(|o| o.same_destination(&t)).map_or(heard, |o| o.base);
        let Some(m) = self.controls.list.iter_mut().find(|m| m.id == control && m.morph) else { return };
        let at = m.targets.iter().position(|o| o.same_destination(&t));
        match (ends, at.and_then(|i| m.targets.get_mut(i))) {
            (Some((a, b)), Some(t)) => (t.start, t.end) = (a, b),
            (Some(ends), None) => m.targets.push(between(p, node, ends, base)),
            (None, None) => {}
            (None, Some(_)) => {
                m.targets.retain(|o| !o.same_destination(&t));
                // The other controls go on around the value that stays.
                let base = contributions(&self.controls.list, self.scenes.mapping, &t, 0, 0.0).base_for(heard, base);
                set_base(&mut self.controls.list, &t, base);
            }
        }
    }

    /// The controls set this parameter, so the next one moved takes its value as theirs.
    pub(super) fn note_written(&mut self, node: u32, param: u32) {
        let at: Destination = (TargetKind::Parameter, node, param, 0, 0);
        if let (true, Some(p), Ok(now)) = (self.controls.written.contains_key(&at), parameter_info(&self.graph, node, param), self.parameter(node, param)) {
            self.controls.written.insert(at, fraction(&p, now));
        }
    }

    /// After a morph's values changed with a step of their own: they are no model step too, a lane moving the morph goes on
    /// with them, and clients hear of a parameter more or less apart (`set`).
    pub(super) fn morph_edited(&mut self, set: bool) -> Result<(), String> {
        self.baseline = Some(Arc::new(self.model()));
        self.restage_morphs()?;
        if set {
            self.revision += 1;
            self.publish(ChangeKind::Graph, 0, 0, 0.0, false);
        }
        Ok(())
    }

    /// A step's parameter put back or done again: its two values as they were, and what they give at the position now.
    pub(super) fn step_parameter(&mut self, node: u32, param: u32, value: f64, morph: Option<(u32, Option<(f64, f64)>)>) -> Result<(), String> {
        let Some((control, ends)) = morph else { return self.apply_parameter(node, param, value).map(|_| ()) };
        let mut value = value;
        if let Some(p) = parameter_info(&self.graph, node, param).filter(|p| p.maximum > p.minimum) {
            self.set_ends(control, &p, node, ends, fraction(&p, value));
            let t = destination(node, param);
            let mine = self.controls.list.iter().filter(|m| m.id == control).flat_map(|m| &m.targets).find(|o| o.same_destination(&t));
            if let Some(mine) = mine {
                let heard = plain(&p, contributions(&self.controls.list, self.scenes.mapping, &t, 0, 0.0).at(mine.base).clamp(0.0, 1.0));
                value = if stepped(&p) { heard.round() } else { heard };
            }
        }
        self.apply_parameter(node, param, value)?;
        self.note_written(node, param);
        self.morph_edited(true)
    }

    /// A morph about to go: every parameter stays where it is, and other controls go on around it.
    pub(super) fn release_morph(&mut self, control: u32) {
        let targets = self.controls.list.iter().find(|m| m.id == control && m.morph).map(|m| m.targets.clone()).unwrap_or_default();
        for t in targets {
            if let (Some(p), Ok(now)) = (parameter_info(&self.graph, t.node, t.param), self.parameter(t.node, t.param)) {
                self.set_ends(control, &p, t.node, None, fraction(&p, now));
                self.note_written(t.node, t.param);
            }
        }
    }

    /// A node's two values under its morph, plain, taken out as its plugin goes; `put_morph` gives them to the next one.
    pub(super) fn take_morph(&mut self, node: u32) -> Vec<(u32, u32, f64, f64)> {
        let mut out = Vec::new();
        let graph = &self.graph;
        for m in self.controls.list.iter_mut().filter(|m| m.morph) {
            let id = m.id;
            m.targets.retain(|t| {
                if t.node == node {
                    out.extend(parameter_info(graph, node, t.param).map(|p| (id, t.param, plain(&p, t.start), plain(&p, t.end))));
                }
                t.node != node
            });
        }
        out
    }
    pub(super) fn put_morph(&mut self, node: u32, values: Vec<(u32, u32, f64, f64)>) {
        for (control, param, a, b) in values {
            let Some(p) = parameter_info(&self.graph, node, param) else { continue };
            if let Some(t) = apart(&p, node, a, b) {
                self.set_ends(control, &p, node, Some((t.start, t.end)), t.start);
            }
        }
    }

    /// A morph's two values for each parameter, plain, as a document has them.
    pub(super) fn morph_values(&self, m: &Macro) -> Vec<(u32, u32, f64, f64)> {
        let value = |t: &MacroTarget| parameter_info(&self.graph, t.node, t.param).map(|p| (t.node, t.param, plain(&p, t.start), plain(&p, t.end)));
        m.targets.iter().filter_map(value).collect()
    }

    /// A value turned in the plugin's own window, which has it already: an edit of the version heard, with no undo step, as
    /// none of the window's edits has one.
    // shortcut: a preset loaded inside the window comes with no gesture and is not taken: until the morph moves it is heard.
    pub(super) fn edited_in_window(&mut self, node: u32, param: u32, before: f64, after: f64) -> Result<(), String> {
        if before == after || !self.controls.list.iter().any(|m| m.morph) {
            return Ok(());
        }
        self.record();
        let Some(e) = self.edit_morph(node, param, before, after) else { return Ok(()) };
        self.note_written(node, param);
        self.morph_edited(e.from.is_some() != e.to.is_some())
    }

    /// A node's glides and what was held in its window, with the plugin gone.
    pub(super) fn forget_glides(&mut self, node: u32) {
        self.glides.moving.retain(|at, _| at.0 != node);
        self.glides.held.retain(|at| at.0 != node);
    }

    /// A parameter to `value` (plain) in a glide, the control tick's part of it: `parameter()` is there at once.
    pub(super) fn glide_to(&mut self, node: u32, param: u32, value: f64) -> Result<(), String> {
        if self.parameter(node, param)? == value {
            return Ok(());
        }
        let at = (node, param);
        if !self.glides.moving.contains_key(&at) && self.pending.contains_key(&at) {
            return self.apply_value(node, param, value, false).map(|_| ()); // in turn, after what waits
        }
        self.glides.moving.entry(at).or_insert(Glide { to: value, sent: None, until: 0 }).to = value;
        self.publish(ChangeKind::Value, node, param, value, false);
        Ok(())
    }

    /// Whether the parameter is gliding, which then goes on to `value` instead.
    pub(super) fn glides_on(&mut self, node: u32, param: u32, value: f64) -> bool {
        let Some(g) = self.glides.moving.get_mut(&(node, param)) else { return false };
        g.to = value;
        self.publish(ChangeKind::Value, node, param, value, false);
        true
    }

    pub(super) fn gliding_to(&self, node: u32, param: u32) -> Option<f64> {
        self.glides.moving.get(&(node, param)).map(|g| g.to)
    }

    /// The tick's part of the glides: where each goes to the audio thread, and those that are there set as any value is.
    pub(super) fn tend_glides(&mut self) {
        let now = self.shared.frames_processed.load(Relaxed);
        self.glides.still = if now == self.glides.frames { self.glides.still.saturating_add(1) } else { 0 };
        self.glides.frames = now;
        if self.glides.moving.is_empty() {
            return;
        }
        let stopped = now == 0 || self.glides.still >= STOPPED_TICKS;
        let length = u64::from(self.graph.glide_frames()) + 2 * u64::from(self.frames);
        let graph = &self.graph;
        let mut there = Vec::new();
        self.glides.moving.retain(|&(node, param), g| {
            let Some(host) = graph.node(node).map(|n| &n.host) else { return false };
            if g.sent != Some(g.to) && !(stopped && g.sent.is_none()) && graph.glide_parameter(node, param, host.parameter_value(param), g.to) {
                (g.sent, g.until) = (Some(g.to), now + length);
            }
            let done = if g.sent.is_none() { stopped } else { g.sent == Some(g.to) && now >= g.until };
            if done {
                there.push((node, param, g.to));
            }
            !done
        });
        self.arrive_glides(there);
    }

    /// Every glide at its end now, for a save: what is left of one is a step.
    pub(super) fn end_glides(&mut self) {
        let there: Vec<_> = std::mem::take(&mut self.glides.moving)
            .into_iter()
            .map(|((node, param), g)| {
                if g.sent.is_some() {
                    self.graph.queue_parameter(node, param, g.to);
                }
                (node, param, g.to)
            })
            .collect();
        self.arrive_glides(there);
    }
    /// The last value of each glide among those waiting for their plugins, which clients have heard of.
    fn arrive_glides(&mut self, there: Vec<(u32, u32, f64)>) {
        for (node, param, value) in there {
            self.pending.entry((node, param)).or_default().push_back((ChangeKind::Value, value));
            self.command_count += 1;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_goes_to_the_version_heard_and_to_both_between() {
        let near = |(a, b): (f64, f64), (c, d): (f64, f64)| (a - c).abs() < 1e-9 && (b - d).abs() < 1e-9;
        assert_eq!(edited(false, 0.0, (0.2, 0.8), 0.2, 0.5), (0.5, 0.8));
        assert_eq!(edited(false, 1.0, (0.2, 0.8), 0.8, 0.5), (0.2, 0.5));
        assert!(near(edited(false, 0.5, (0.2, 0.8), 0.5, 0.6), (0.3, 0.9)));
        // One at its end: the other still brings what is heard to 0.8, and to 0.1.
        assert!(near(edited(false, 0.5, (0.2, 0.8), 0.5, 0.8), (0.6, 1.0)));
        assert!(near(edited(false, 0.5, (0.2, 0.8), 0.5, 0.1), (0.0, 0.2)));
        assert!(near(edited(false, 0.5, (0.8, 0.2), 0.5, 0.1), (0.2, 0.0)));
        // The same in both stays so, whatever the position rounds to.
        assert_eq!(edited(false, 0.3, (0.2, 0.2), 0.2, 0.7), (0.7, 0.7));
        // A stepped parameter: the side heard, wherever the position is on it.
        assert_eq!(edited(true, 0.4, (0.0, 1.0), 0.0, 0.5), (0.5, 1.0));
        assert_eq!(edited(true, 0.5, (0.0, 1.0), 1.0, 0.5), (0.0, 0.5));
    }

    /// The plugin has the value already: the version heard takes it, and the other keeps what it was before.
    #[test]
    fn a_value_turned_in_the_plugins_window_is_the_version_heards() {
        let Some(fixture) = std::env::var("OSCAIRN_TEST_FIXTURE_V1").ok().filter(|p| !p.is_empty()) else {
            eprintln!("OSCAIRN_TEST_FIXTURE_V1 not set: skipped");
            return;
        };
        let mut s = Session::new(48000.0, 128).unwrap();
        let node = s.add("Synth", &fixture, "org.kick.test.synth").unwrap();
        let part = s.add_part("Keys", crate::session::PartInput::default(), None).unwrap();
        s.insert_into_part(part, 0, node, crate::session::ChainPlace::default()).unwrap();
        s.commit().unwrap();
        let morph = s.add_morph(part).unwrap();
        s.set_macro(morph, 1.0).unwrap();
        let steps = s.undo.len();
        s.edited_in_window(node, 7, 0.5, 0.75).unwrap();
        let m = s.macros().iter().find(|m| m.id == morph).unwrap();
        assert_eq!(m.targets.iter().map(|t| (t.param, t.start, t.end)).collect::<Vec<_>>(), [(7, 0.5, 0.75)]);
        s.record();
        assert_eq!(s.undo.len(), steps, "no step of its own");
        s.set_macro(morph, 0.0).unwrap();
        assert_eq!(s.parameter(node, 7).unwrap(), 0.5);
    }
}

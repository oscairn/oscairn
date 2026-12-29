//! One compiled plan's note state (Graph::process's note work, core/engine/src/graph.cpp): each
//! step's events merged in time order and routed with the stolen notes' fades among them; after its
//! plugin rendered, its notes counted and costed and its NOTE_ENDs taken; per block, the budget's
//! lanes. Everything is sized when the plan is built: a block allocates nothing.

use crate::bindings::oscairn_voice_budget_importance_t as Listed;
use crate::budget::{self, Activity, Budget, Entry, Heard};
use crate::event::*;
use crate::route::{self, Context, Zones, UNTAGGED};
use crate::{Route, Routes, Shared};
use std::sync::atomic::Ordering::Relaxed;

const LOAD_MARGIN: f32 = 0.8; // the limit's share of a lane's time, for the wake-ups, copies and the machine's own

/// A note connection into a step.
pub struct Source {
    pub route: Route,
    pub zones: Zones,
    pub peers: Vec<Route>,
    pub channel: i16,
    pub draining: bool,
    pub from: i32, // the step its events come from, -1 the graph's input
}

pub struct SoundContext {
    pub channel: i16,
    pub activity: Shared<Activity>,
    pub id: u32, // its node
}

pub struct Step {
    pub activity: Option<Shared<Activity>>,
    pub sources: Vec<Source>,
    pub contexts: Vec<SoundContext>,
    pub lane: usize,
    pub in_process: bool,
    pub late_lane: bool,
    pub budgeted: bool,
    /// The later steps its audio goes to, each with the largest gain on the way; and those it comes from.
    pub next: Vec<(usize, f32)>,
    prev: Vec<(usize, f32)>,
    recent: [f32; 5], // its last blocks' times, for the median the lane's limit is held against
    recent_at: usize,
    recent_n: usize,
    limit_before: u32, // the voice limit in force a block earlier, which it has had a block and a fade to keep to
    live_before: u32,  // the notes live a block earlier: those of the block a late lane's plugin renders now
    starts: [f32; 3],  // what a note started in it cost past sounding, in its last blocks with any (start_cost)
    starts_at: usize,
    started: u32,        // the notes started in this block, and in the block before, for a late lane as live_before
    started_before: u32,
    cost: f32,         // its last block's usual time; an effect asleep, its cost awake
    awake: f32,        // an effect's usual time when it last ran awake
    took: f32,         // this block's time as its host measured it, and whether it rendered: time_lanes' (budgeting)
    rendered: bool,
}

impl Step {
    pub fn new(
        activity: Option<Shared<Activity>>,
        sources: Vec<Source>,
        contexts: Vec<SoundContext>,
        lane: usize,
        in_process: bool,
        late_lane: bool,
        next: Vec<(usize, f32)>,
    ) -> Step {
        Step {
            activity,
            sources,
            contexts,
            lane,
            in_process,
            late_lane,
            budgeted: false,
            next,
            prev: Vec::new(),
            recent: [0.0; 5],
            recent_at: 0,
            recent_n: 0,
            limit_before: 0,
            live_before: 0,
            starts: [0.0; 3],
            starts_at: 0,
            started: 0,
            started_before: 0,
            cost: 0.0,
            took: 0.0,
            rendered: false,
            awake: 0.0,
        }
    }
    /// What one of its notes costs to start, past what it costs to sound: the median of the last three blocks notes started
    /// in, so one held up from outside, or a sound's cold first use, moves nothing, and two blocks teach it.
    /// shortcut: a new plan learns it again; carry it in Activity, as per_note is, if edits while playing lose blocks to it.
    fn start_cost(&self) -> f32 {
        let [a, b, c] = self.starts;
        a.min(b).max(a.max(b).min(c))
    }
    /// Its usual block, the median of its last five: a block held up from outside moves nothing, two in
    /// a row neither, while three of a real overload do.
    fn typical(&mut self, took: f32) -> f32 {
        self.recent[self.recent_at % 5] = took;
        self.recent_at = (self.recent_at + 1) % 5;
        self.recent_n = (self.recent_n + 1).min(5);
        let mut v = self.recent;
        let n = self.recent_n;
        v[..n].sort_unstable_by(f32::total_cmp);
        v[n / 2]
    }
}

/// A step's event and where it goes (oscairn_key).
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Key {
    pub time: u32,
    pub order: u32,
    pub event: Shared<Event>,
    pub source: i16,
    pub tag: u8,
    pub after_notes: bool,
}

/// One block's timing (oscairn_block).
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Timing {
    pub budget: f32,
    pub period: f32,
    pub deadline: f32,
    pub allowance: f32,
    pub cores: f32,
    pub quiet_after: u64,
    pub low_slack: f32,
}

/// oscairn_voice_budget_note_t (oscairn-clap/voice-budget.h).
#[derive(Clone, Copy)]
#[repr(C)]
pub struct VoiceNote {
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub voices: u32,
    pub loudness: f32,
}

/// What a step's plugin made of its block (oscairn_finish), its arrays as slices.
pub struct Rendered<'a> {
    pub took: f32,
    pub processed: bool,
    pub reset: bool,
    pub missed: bool,
    pub own_voices: bool,
    pub honors_volume: bool,
    pub voices: u32,
    pub voice_cost: f64,
    pub notes: &'a [VoiceNote],
    pub sent: &'a [Event],
    pub importance: &'a [Listed],
    /// The engine's sound ID of each of the step's contexts, by index (an importance report names its lists by them).
    pub contexts: &'a [u32],
    /// Its worker thread's CPU time in the block and its wait to be woken for it, microseconds; 0 or below unknown.
    pub cpu: f32,
    pub wait: f32,
}

pub struct Notes {
    pub steps: Vec<Step>,
    pub budget: Budget,
    timing: Timing,
    budgeting: bool,
    total: f32,
    reach: Vec<f32>, // scratch, per step: the gain from it to a step whose block was lost (mark_lost)
    after: Vec<f32>, // scratch, per step: the costliest way from it to the output (begin)
    slack: u8,       // the last four blocks, a bit each set where the callback's slack ran low or a block was lost
    lost_now: bool,  // a step's block lost in this block
    worst_used: f32, // the callback's recent worst time to its deadline less slack: the largest, falling 1 % a block; -1 unmeasured
}

/// Where a step's merged events go, with the channel the current connection's events take.
struct Merged<'a> {
    out: &'a mut [Event],
    heard: Option<&'a mut [i16]>,
    n: usize,
    channel: i16,
}

impl Merged<'_> {
    fn push(&mut self, e: &Event) -> bool {
        let Some(slot) = self.out.get_mut(self.n) else { return false };
        *slot = e.on_channel(self.channel);
        if let Some(h) = self.heard.as_deref_mut().and_then(|h| h.get_mut(self.n)) {
            *h = if self.channel < 0 { -1 } else { e.channel() };
        }
        self.n += 1;
        true
    }
}

impl Notes {
    /// The plan's note state; the budget's entries: every note connection, grouped by part (Graph::compile):
    /// a MIDI-dialect plugin's notes too, which a note-off ends.
    pub fn new(mut steps: Vec<Step>, lanes: usize) -> Notes {
        let mut entries: Vec<Entry> = Vec::new();
        for (index, step) in steps.iter_mut().enumerate() {
            let Some(activity) = step.activity else { continue };
            for source in &step.sources {
                let zone = source.zones.first();
                let part = zone.map_or(0, |z| z.part);
                let group = entries.iter().find(|e| part != 0 && e.part == part && e.draining == source.draining).map_or(entries.len(), |e| e.group);
                let rest = !entries.iter().any(|e| std::ptr::eq(&*e.cost, &*activity));
                entries.push(Entry {
                    route: source.route,
                    step: index,
                    channel: source.channel,
                    cost: activity,
                    group,
                    rest,
                    draining: source.draining,
                    lane: step.lane,
                    part,
                    reserve: zone.map_or(0, |z| z.reserve),
                    priority: zone.map_or(0, |z| z.priority),
                    cap: 0,
                    ceiling: 0,
                    calm: 0,
                    probes: 0,
                    cost_at: 0.0,
                    heard: None,
                });
                step.budgeted = true;
            }
        }
        for s in 0..steps.len() {
            for (t, gain) in steps[s].next.clone() {
                if let Some(next) = steps.get_mut(t) {
                    next.prev.push((s, gain));
                }
            }
        }
        let n = steps.len();
        let mut budget = Budget::new(entries, lanes);
        budget.gains = vec![1.0; n];
        Notes {
            budget,
            steps,
            timing: Timing::default(),
            budgeting: false,
            total: 0.0,
            reach: vec![0.0; n],
            after: vec![0.0; n],
            slack: 0,
            lost_now: false,
            worst_used: -1.0,
        }
    }

    /// A block starts: each lane's limit, the smaller of the budget and LOAD_MARGIN of the time its
    /// blocks have before they are missed (a period for a lane whose plugins all render a block late,
    /// the callback's for the engine's process, else a worker's allowance); an instrument's also leaves
    /// room before the callback's deadline for the costliest way after it to the output (its inserts,
    /// the buses it sends to and theirs, at their last blocks' times), though never less than a quarter.
    pub fn begin(&mut self, t: Timing) {
        self.timing = t;
        let before = std::mem::replace(&mut self.budgeting, t.budget != 0.0);
        if !self.budgeting {
            if before {
                self.budget.let_go();
            }
            return;
        }
        self.total = (if t.budget > 0.0 { t.budget } else { LOAD_MARGIN * t.period }) * t.cores;
        for lane in &mut self.budget.lanes {
            (lane.limit, lane.miss, lane.took, lane.others_took) = (if t.budget > 0.0 { t.budget } else { f32::INFINITY }, f32::INFINITY, 0.0, 0.0);
            (lane.run, lane.cpu, lane.timed, lane.wait, lane.lost_own) = (0.0, 0.0, false, 0.0, false);
            lane.starting = 0.0;
        }
        for s in (0..self.steps.len()).rev() {
            let Some(step) = self.steps.get(s) else { continue };
            let way = step.next.iter().map(|&(n, _)| self.steps.get(n).map_or(0.0, |x| x.cost) + self.after.get(n).copied().unwrap_or(0.0)).fold(0.0, f32::max);
            if let Some(after) = self.after.get_mut(s) {
                *after = way;
            }
        }
        for (step, after) in self.steps.iter().zip(&self.after) {
            let Some(lane) = self.budget.lanes.get_mut(step.lane) else { continue };
            let time = if step.late_lane {
                t.period
            } else if step.in_process {
                t.deadline
            } else {
                t.allowance
            };
            let own = LOAD_MARGIN * time;
            let chained = if step.budgeted && !step.late_lane { (LOAD_MARGIN * (t.deadline - after)).max(own / 4.0) } else { own };
            lane.miss = lane.miss.min(time);
            lane.limit = lane.limit.min(own.min(chained));
        }
    }

    /// One step's events, sorted and routed into `out` (see rust_core_notes_route).
    #[allow(clippy::too_many_arguments)]
    pub fn route(
        &mut self,
        rs: &mut Routes,
        s: usize,
        keys: &mut [Key],
        frames: u32,
        next_id: &mut u32,
        out: &mut [Event],
        heard: Option<&mut [i16]>,
        mut overflow: bool,
        note_shift: i16,
        unshifted: u64,
    ) -> (usize, bool) {
        let Notes { steps, budget, timing, .. } = self;
        if frames != 0 && timing.period > 0.0 {
            budget.frame_us = timing.period / frames as f32;
            budget.block_us = timing.period;
        }
        let Some(step) = steps.get(s) else { return (0, overflow) };
        (budget.start, budget.started, budget.ahead) = (step.start_cost(), 0, 0);
        if budget.start > 0.0 && !overflow {
            for k in keys.iter().filter(|k| !k.after_notes && k.time < frames) {
                let source = usize::try_from(k.source).ok().and_then(|i| step.sources.get(i)).filter(|s| !s.draining);
                budget.ahead += source.map_or(0, |s| s.zones.starts(&k.event, k.tag));
            }
        }
        let mut m = Merged { out, heard, n: 0, channel: -1 };
        keys.sort_unstable_by_key(|k| (k.time, k.after_notes, k.order));
        // Stolen notes' fade steps go in among the events, at their times.
        let fades = |rs: &mut Routes, m: &mut Merged, until: u32| {
            let mut ok = true;
            for source in &step.sources {
                m.channel = source.channel;
                ok = rs[source.route].fade(until, &mut |e| m.push(e)) && ok;
            }
            m.channel = -1;
            ok
        };
        if !overflow {
            for k in keys.iter() {
                if !fades(rs, &mut m, k.time.min(frames)) {
                    overflow = true;
                    break;
                }
                let source = usize::try_from(k.source).ok().and_then(|i| step.sources.get(i));
                m.channel = source.filter(|_| !k.after_notes).map_or(-1, |s| s.channel);
                let sent = match source {
                    Some(source) if k.time < frames => {
                        // The keybed's shift, not an app's own source's (#985).
                        let ns = if source.from < 0 && k.tag != 0 && (k.tag >= 64 || unshifted >> k.tag & 1 == 0) { note_shift } else { 0 };
                        let mut cx = if k.after_notes {
                            Context { zones: None, source: UNTAGGED, draining: false, peers: &[], budget: None, note_shift: 0 }
                        } else {
                            Context { zones: Some(&source.zones), source: k.tag, draining: source.draining, peers: &source.peers, budget: Some(&mut *budget), note_shift: ns }
                        };
                        route::route(rs, source.route, &k.event, next_id, &mut |e| m.push(e), &mut cx)
                    }
                    _ => m.push(&k.event),
                };
                m.channel = -1;
                if !sent {
                    overflow = true;
                    break;
                }
            }
        }
        if !overflow && !fades(rs, &mut m, frames) {
            overflow = true;
        }
        for source in &step.sources {
            rs[source.route].advance(frames);
        }
        if overflow {
            for source in &step.sources {
                rs[source.route].clear(); // a lost release: the host resets the plugin in its own dialect
            }
            return (0, true);
        }
        let n = m.n;
        if let Some(step) = steps.get_mut(s) {
            step.started = budget.started;
        }
        (n, false)
    }

    /// After a step's plugin rendered (Graph::process's finish): routes emptied if its notes are gone,
    /// the notes sounding through it counted, its cost measured, a lost block marked on its lane and
    /// those before it, its NOTE_ENDs taken, and released notes its plugin never ended let go once it
    /// has been silent a while.
    pub fn finish(&mut self, rs: &mut Routes, s: usize, r: &Rendered) {
        if r.missed && self.budgeting {
            self.mark_lost(s);
        }
        let Notes { steps, budget, timing, budgeting, .. } = self;
        let Some(step) = steps.get_mut(s) else { return };
        if r.reset {
            for source in &step.sources {
                rs[source.route].clear();
            }
        }
        let sounding =
            |channel: Option<i16>| step.sources.iter().filter(|s| channel.is_none_or(|c| c == s.channel)).map(|s| rs[s.route].sounding()).sum::<u32>();
        for c in &step.contexts {
            c.activity.sounding.store(sounding(Some(c.channel)), Relaxed);
        }
        if let Some(a) = &step.activity {
            a.sounding.store(sounding(None), Relaxed);
        }
        if *budgeting {
            let usual = step.typical(r.took);
            // An effect asleep on silence counts at its cost awake (one never awake at its learned cost, its seed),
            // so the first note into its chain is costed before it wakes.
            step.cost = usual;
            if let (false, Some(a)) = (step.budgeted, &step.activity) {
                if !a.asleep.load(Relaxed) {
                    step.awake = usual;
                }
                step.cost = usual.max(if step.awake > 0.0 { step.awake } else { a.rest_now() });
            }
            (step.took, step.rendered) = (r.took, r.processed);
            if let Some(lane) = budget.lanes.get_mut(step.lane) {
                lane.took += usual;
                if !step.budgeted {
                    lane.others_took += step.cost;
                }
                lane.run += r.took;
                lane.cpu += if r.cpu > 0.0 { r.cpu } else { r.took };
                lane.timed |= r.cpu > 0.0;
                // The thread's wait to be woken: its first block's (in a pool or a chain each later plugin's wait
                // includes the blocks rendered before it on the same thread).
                if r.wait > 0.0 {
                    lane.wait = if lane.wait > 0.0 { lane.wait.min(r.wait) } else { r.wait };
                }
            }
            if let (true, Some(a)) = (step.budgeted, &step.activity) {
                let live: u32 = step.sources.iter().map(|s| rs[s.route].voiced().count()).sum();
                // RFC 0045: a plugin a block late took this block's time on the block handed a call earlier, so its cost
                // per note is measured against the notes live then; counted with this block's, a first note costs nothing.
                let rendered = if step.late_lane { std::mem::replace(&mut step.live_before, live) } else { live };
                let started = std::mem::take(&mut step.started);
                let started = if step.late_lane { std::mem::replace(&mut step.started_before, started) } else { started };
                // A plugin that reports no voices while notes live, or whose block was not rendered, is counted by
                // its notes; one giving up its own voices is judged against its limit so even when its blocks are lost.
                let voices = if r.voices == 0 || !r.processed { live } else { r.voices };
                let limit = std::mem::replace(&mut step.limit_before, a.voice_limit.load(Relaxed));
                // A plugin listing its voices is judged by those it keeps (its report's): its active voices count the ones
                // fading out too, a block or two past each it gave up.
                let kept = if r.processed && !r.importance.is_empty() { r.importance.iter().map(|l| u32::from(l.voices)).sum() } else { voices };
                a.over_limit.store(if limit != 0 && kept > limit { a.over_limit.load(Relaxed) + 1 } else { 0 }, Relaxed);
                if r.processed {
                    a.own_voices.store(r.own_voices, Relaxed);
                    a.honors_volume.store(r.honors_volume, Relaxed);
                    // A block past twice both the usual and what its notes are estimated to cost now is held
                    // up from outside (new notes raise the estimate with them): the larger is taken.
                    let sounding = a.rest_now() + a.note_now() / a.per_note_scale.get() * (if r.own_voices { voices } else { rendered }) as f32;
                    // 12f: the notes started in it took what is past that, so their cost sounding is measured without it.
                    let starting = started as f32 * step.start_cost();
                    if started != 0 && a.note_now() > 0.0 {
                        step.starts[step.starts_at % 3] = 0f32.max(r.took - sounding) / started as f32;
                        step.starts_at = (step.starts_at + 1) % 3;
                    }
                    let expected = usual.max(sounding + starting);
                    let took = if a.per_note.get() >= 0.0 && r.took > 2.0 * expected { expected } else { r.took } - starting;
                    if !r.own_voices {
                        a.observe(took, rendered);
                    } else {
                        // Its voices, each costed alike, a note at its share of them, and each note's loudness
                        // in place of its velocity.
                        if r.voice_cost > 0.0 && a.per_note.get() < 0.0 {
                            a.seed_note.set(r.voice_cost.min(1e6) as f32); // as a worker's report is bounded: an infinite one would shed every note
                        }
                        a.observe(took, voices);
                        a.per_note_scale.set(if live != 0 { 1f32.max(voices as f32 / live as f32) } else { 1.0 });
                        for n in r.notes {
                            for source in &step.sources {
                                rs[source.route].set_loudness(n.note_id, n.channel, n.key, n.loudness, source.channel);
                            }
                        }
                        // No lists and no entry holding one: nothing to take or let go (a budget at rest scans no entry).
                        if !r.importance.is_empty() || budget.listing != 0 {
                            hear(budget, s, step, r);
                        }
                    }
                }
            }
        }
        for e in r.sent {
            for source in &step.sources {
                if let Some(e) = e.ended_on(source.channel) {
                    rs[source.route].ended(&e);
                }
            }
        }
        // Silent for noteEndQuiet (a shared engine: its context's bus), its released notes no plugin ended go.
        for source in &step.sources {
            let a = step.activity.as_deref().or_else(|| step.contexts.iter().find(|c| c.channel == source.channel).map(|c| &*c.activity));
            if rs[source.route].used.any() && a.is_some_and(|a| a.quiet.load(Relaxed) >= timing.quiet_after) {
                rs[source.route].expire();
            }
        }
    }

    /// The worker stamps of each rendered step on a lane in trouble this block (over its limit, or a block of its own lost),
    /// as `waited` (Plugins::waited) gives them, which judge_held reads; asked only there, after the block's finishes: a
    /// lane within its time needs neither (RFC 0046 step 4). The lane's sums worked out again as finish works them out
    /// with the stamps given there, in plan order: the same values.
    pub fn time_lanes(&mut self, mut waited: impl FnMut(usize) -> (f32, f32)) {
        let trouble = |l: &crate::budget::Lane| l.took > l.limit || l.lost_own;
        if !self.budgeting || !self.budget.lanes.iter().any(trouble) {
            return;
        }
        for l in self.budget.lanes.iter_mut().filter(|l| trouble(l)) {
            (l.cpu, l.timed, l.wait) = (0.0, false, 0.0);
        }
        for (s, step) in self.steps.iter().enumerate() {
            let Some(lane) = self.budget.lanes.get_mut(step.lane).filter(|l| trouble(l)) else { continue };
            let (wait, cpu) = if step.rendered { waited(s) } else { (0.0, 0.0) };
            lane.cpu += if cpu > 0.0 { cpu } else { step.took };
            lane.timed |= cpu > 0.0;
            if wait > 0.0 {
                lane.wait = if lane.wait > 0.0 { lane.wait.min(wait) } else { wait };
            }
        }
    }
    /// Whether the budget runs this block.
    pub fn budgeting(&self) -> bool {
        self.budgeting
    }
    /// How many sound contexts step `s` plays (a shared instance's parts).
    pub fn contexts(&self, s: usize) -> usize {
        self.steps.get(s).map_or(0, |x| x.contexts.len())
    }

    /// See rust_core_notes_voice_limit: the instance's limit and each sound context's, a context's the
    /// voices of its admitted notes and its share of the instance's room (or of its excess, over it), 0 for a
    /// context holding none (no limit of its own).
    pub fn voice_limit(&self, rs: &Routes, s: usize, voices: u32, contexts: &mut [u32]) -> u32 {
        let Some((step, a)) = self.steps.get(s).and_then(|st| Some((st, st.activity.as_deref()?))) else { return 0 };
        let scale = a.per_note_scale.get();
        let admitted = |channel: Option<i16>| {
            let notes: u32 =
                step.sources.iter().filter(|x| channel.is_none_or(|c| c == x.channel)).map(|x| rs[x.route].voiced().and_not(rs[x.route].stolen).count()).sum();
            (notes as f32 * scale).ceil()
        };
        let all = admitted(None);
        let mut limit = self.budget.voice_limit(rs, step.lane, a, voices, all);
        // An instance one part plays alone that lists its voices: the cap the budget set on its part, on the instance.
        if let Some(cap) = step.contexts.is_empty().then(|| self.budget.step_cap(s)).flatten().filter(|&c| c != 0) {
            limit = if limit == 0 { cap } else { limit.min(cap) };
        }
        for (out, c) in contexts.iter_mut().zip(&step.contexts) {
            // A context listing its voices keeps to the cap the budget set on it, by importance (RFC 0046); one that does
            // not, its share of the instance's limit by its notes.
            if let Some(cap) = self.budget.context_cap(s, c.channel) {
                *out = cap;
                continue;
            }
            let own = admitted(Some(c.channel));
            *out = if limit == 0 || own == 0.0 { 0 } else { 1f32.max(own + ((limit as f32 - all) * own / all).floor()) as u32 };
        }
        limit
    }

    /// For the deadline: the lane furthest over its time this block (its time against its limit), and every lane
    /// whose audio reaches it, whose voices free its time too (RFC 0046: only where taking them frees what is short).
    fn mark_slowest(&mut self) {
        self.budget.marked.fill(false);
        let lanes = &self.budget.lanes;
        let over = |l: &crate::budget::Lane| if l.limit > 0.0 && l.limit.is_finite() { l.took / l.limit } else { 0.0 };
        let Some(slowest) = (0..lanes.len()).max_by(|&a, &b| over(&lanes[a]).total_cmp(&over(&lanes[b]))) else { return };
        self.reach.fill(0.0);
        for i in (0..self.steps.len()).rev() {
            let Some(step) = self.steps.get(i) else { continue };
            let reaches = step.lane == slowest || step.next.iter().any(|&(n, _)| self.reach.get(n).is_some_and(|&r| r > 0.0));
            if reaches {
                if let Some(r) = self.reach.get_mut(i) {
                    *r = 1.0;
                }
                if let Some(m) = self.budget.marked.get_mut(step.lane) {
                    *m = true;
                }
            }
        }
    }

    /// A lost block on step `s`: its lane is marked, and every lane before it on the way, by the largest
    /// gain from there (an insert's instrument, a bus's senders at their send levels).
    fn mark_lost(&mut self, s: usize) {
        self.lost_now = true;
        if let Some(a) = self.steps.get(s).and_then(|x| x.activity) {
            a.lost.fetch_add(1, Relaxed);
        }
        if let Some(lane) = self.steps.get(s).and_then(|x| self.budget.lanes.get_mut(x.lane)) {
            lane.lost_own = true;
        }
        self.reach.fill(0.0);
        for i in (0..=s).rev() {
            let Some(step) = self.steps.get(i) else { continue };
            let gain = step.next.iter().map(|&(n, g)| self.reach.get(n).map_or(0.0, |r| r * g.abs())).fold(if i == s { 1.0 } else { 0.0 }, f32::max);
            if let Some(r) = self.reach.get_mut(i) {
                *r = gain;
            }
            if let (true, Some(lane)) = (gain > 0.0, self.budget.lanes.get_mut(step.lane)) {
                lane.losses |= 1;
                lane.weight = lane.weight.max(gain);
            }
        }
    }

    /// The block is done: each lane judged against its limit, the lanes together against the total; then
    /// lost blocks, and the callback's slack (microseconds left before its deadline once the block was
    /// collected; NaN unknown) at or under the timing's low_slack in two of the last four blocks, this one
    /// among them, each give a note up; each node's lane's limit and time kept for the timing report.
    /// low_slack is 0 unless a profile says otherwise: the callback waits for its workers up to the deadline,
    /// so a heavy but healthy block leaves little slack, and none is left only where a wait was given up.
    pub fn end(&mut self, rs: &mut Routes, slack: f32) {
        if !self.budgeting {
            return;
        }
        for i in 0..self.budget.lanes.len() {
            let Some(lane) = self.budget.lanes.get_mut(i) else { continue };
            lane.others = lane.others_took;
            let took = lane.took;
            lane.worst = took.max(lane.worst * 0.99);
            lane.judge_held();
            if lane.held {
                for a in self.steps.iter().filter(|s| s.lane == i && s.budgeted).filter_map(|s| s.activity) {
                    a.held_off.fetch_add(1, Relaxed);
                }
            }
            self.budget.measured(rs, i, took);
        }
        self.budget.device(rs, self.total);
        self.budget.lost(rs);
        for lane in &mut self.budget.lanes {
            lane.losses <<= 1;
            if lane.losses == 0 {
                lane.weight = 0.0;
            }
        }
        // A block lost anywhere counts as the callback's time run out: with waits cut wave by wave the
        // callback ends before its deadline, its slack never at 0.
        if slack.is_finite() || self.lost_now {
            self.slack = (self.slack << 1 | u8::from(self.lost_now || slack <= self.timing.low_slack)) & 0xf;
            if self.slack.count_ones() >= 2 && self.slack & 1 != 0 {
                self.mark_slowest();
                self.budget.deadline(rs);
            }
        }
        let low_now = self.lost_now || slack <= self.timing.low_slack;
        self.lost_now = false;
        if slack.is_finite() {
            self.worst_used = (self.timing.deadline - slack).max(self.worst_used * 0.99);
        }
        let room = (self.worst_used >= 0.0).then_some(self.timing.deadline - self.worst_used);
        self.budget.recover(rs, low_now, room, self.timing.deadline);
        for step in &self.steps {
            if let (Some(a), Some(lane)) = (&step.activity, self.budget.lanes.get(step.lane)) {
                a.lane_limit.set(lane.limit);
                a.lane_took.set(lane.took);
            }
        }
    }
}

/// Step `s`'s importance report (oscairn.voice-budget draft 2) onto the budget's entries: each list on the first entry of
/// the context it names (an instance one part plays alone: every list, merged, on its first entry), each voice by its
/// tier and audibility before the part's gain; and the check that a context kept to the cap the budget set on it, two
/// reports on (`importance_mismatch`).
fn hear(budget: &mut Budget, s: usize, step: &Step, r: &Rendered) {
    let Some(a) = step.activity.as_deref() else { return };
    // A weight of 1 costs the instance's voices over their weights in its voices (one cost per voice measured for all).
    let weight = |w: f32, none: f32| if w.is_finite() && w > 0.0 { w.min(1e6) } else { none };
    let (voices, weights) = r.importance.iter().fold((0f32, 0f32), |(v, w), l| (v + f32::from(l.voices), w + weight(l.weight, f32::from(l.voices))));
    let unit = if weights > 0.0 { voices / weights } else { 1.0 };
    let mut seen = 0u32; // the channels (bit 16: none) whose first entry took its lists
    crate::work::add(crate::work::ENTRIES, budget.entries.len());
    for e in budget.entries.iter_mut().filter(|e| e.step == s) {
        let (channel, bit) = (e.channel, 1u32 << (e.channel.clamp(-1, 15) + 1));
        let first = step.contexts.is_empty() && seen == 0 || !step.contexts.is_empty() && seen & bit == 0;
        seen |= if step.contexts.is_empty() { 1 } else { bit };
        let mine = |l: &&Listed| step.contexts.is_empty() || step.contexts.iter().zip(r.contexts).any(|(c, &id)| c.channel == channel && id == l.context);
        let mut lists = r.importance.iter().filter(mine).peekable();
        if !first || lists.peek().is_none() {
            budget.listing -= usize::from(e.heard.take().is_some());
            continue;
        }
        // Taken in place each block; ranked only when a voice is to be chosen (Heard::rank): a budget not giving voices up
        // copies the entries and reads a count.
        let (checked, check_in) = e.heard.as_ref().map_or((0, 0), |w| (w.checked, w.check_in.saturating_sub(1)));
        let had = e.heard.is_some();
        budget.listing += usize::from(!had);
        let h = e.heard.get_or_insert_with(Heard::default);
        h.begin(unit);
        for l in lists {
            h.voices += u32::from(l.voices);
            h.take(&l.least[..usize::from(l.count).min(budget::LEAST)]);
        }
        if had {
            (h.checked, h.check_in) = (checked, check_in);
            if h.checked != 0 && h.check_in == 0 {
                // A contract break: more voices than any cap it was given since, while it still lists one it may give up
                // (with none listed, the SDK's rules keep them: a part's reserve, a held mono key).
                if e.cap != 0 && h.voices > e.cap.max(h.checked) && h.count != 0 {
                    a.importance_mismatch.fetch_add(1, Relaxed);
                }
                h.checked = 0;
            }
        }
    }
}

/// 12f: a burst of note-ons, each plugin modeled so its block is a function of its notes (no clock): 20 us at rest, 40 us a
/// note sounding and 100 us more for each note struck in it, its lane's block lost past 1,333 us.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::{NoteRoute, Zone};
    use crate::tests::{ALLOCATIONS, COUNTING};
    use std::ptr::NonNull;

    const REST: f32 = 20.0;
    const NOTE: f32 = 40.0;
    const START: f32 = 100.0;
    const ALLOWANCE: f32 = 1333.0;

    /// Instruments on one lane, one route each.
    struct Rig {
        notes: Notes,
        activity: Box<[Activity]>,
        routes: Vec<NonNull<NoteRoute>>,
        sounding: Vec<u32>, // what each plugin plays, by the events it was sent
        before: Vec<f32>,   // what the block before cost each, which a late lane's takes now
        next_id: u32,
        late: bool,
        own_voices: bool,
        stall: f32, // more time in the next block, from outside
    }
    impl Rig {
        fn new(steps: usize, reserve: u16, late: bool) -> Rig {
            Rig::taking(1, steps, reserve, late)
        }
        /// `clap`: its ports that take CLAP notes, a bit each.
        fn taking(clap: u16, steps: usize, reserve: u16, late: bool) -> Rig {
            let activity: Box<[Activity]> = (0..steps).map(|_| Activity::default()).collect();
            let routes: Vec<_> = (0..steps).map(|_| NonNull::from(Box::leak(Box::new(NoteRoute::new(1, clap, 240))))).collect();
            let plan = (0..steps)
                .map(|s| {
                    let mut zone = Zone::new([0, 127], [0.0, 1.0], 0xffff, 0, 1.0, 0.0);
                    (zone.part, zone.reserve, zone.max_notes, zone.priority) = (s as u32 + 1, reserve, 128, 5);
                    let zones = Zones::of(&[zone]);
                    let source = Source { route: Route(routes[s]), zones, peers: Vec::new(), channel: -1, draining: false, from: -1 };
                    Step::new(Some(Shared::new(&activity[s])), vec![source], Vec::new(), 0, false, late, Vec::new())
                })
                .collect();
            let mut rig =
                Rig { notes: Notes::new(plan, 1), activity, routes, sounding: vec![0; steps], before: vec![REST; steps], next_id: 0, late, own_voices: false, stall: 0.0 };
            rig.idle(20);
            rig
        }
        /// A block with `keys` struck in it (step, key), or let go for !key, their sounds ringing on; whether it was lost.
        fn block(&mut self, keys: &[(usize, i16)]) -> bool {
            let rs = &mut Routes(());
            self.notes.begin(Timing { budget: -1.0, period: 2666.0, deadline: 2266.0, allowance: ALLOWANCE, cores: 3.0, quiet_after: 1 << 40, low_slack: 0.0 });
            let mut total = 0.0;
            let mut took = [0.0; 4];
            let mut ends = [[Event::default(); 32]; 4];
            let mut ended = [0; 4];
            for s in 0..self.sounding.len() {
                let mut events = [Event::default(); 32];
                let mut n = 0;
                for &(_, key) in keys.iter().filter(|k| k.0 == s) {
                    events[n] = Event::note(key >= 0, key.max(!key), 0.8, 0, 0, 0);
                    n += 1;
                }
                let mut sorted: [Key; 32] =
                    std::array::from_fn(|i| Key { time: 0, order: i as u32, event: Shared::new(&events[i]), source: 0, tag: UNTAGGED, after_notes: false });
                let mut out = [Event::default(); 256];
                let (sent, overflow) = self.notes.route(rs, s, &mut sorted[..n], 128, &mut self.next_id, &mut out, None, false, 0, 0);
                assert!(!overflow);
                for e in out[..sent].iter().filter(|e| e.space() == CORE_SPACE && e.kind() == NOTE_CHOKE) {
                    ends[s][ended[s]] = *e;
                    ends[s][ended[s]].set_kind(NOTE_END);
                    ended[s] += 1;
                }
                let struck = keys.iter().filter(|k| k.0 == s && k.1 >= 0).count();
                self.sounding[s] = self.sounding[s] + struck as u32 - ended[s] as u32;
                let cost = REST + NOTE * self.sounding[s] as f32 + START * struck as f32 + std::mem::take(&mut self.stall);
                took[s] = if self.late { std::mem::replace(&mut self.before[s], cost) } else { cost };
                total += took[s];
            }
            let lost = total > if self.late { 2666.0 } else { ALLOWANCE };
            for s in 0..self.sounding.len() {
                let r = Rendered {
                    took: took[s],
                    processed: true,
                    reset: false,
                    missed: lost,
                    own_voices: self.own_voices,
                    honors_volume: false,
                    voices: if self.own_voices { self.sounding[s] } else { 0 },
                    voice_cost: 0.0,
                    notes: &[],
                    sent: &ends[s][..ended[s]],
                    importance: &[],
                    contexts: &[],
                    cpu: 0.0,
                    wait: 0.0,
                };
                self.notes.finish(rs, s, &r);
            }
            self.notes.end(rs, 1000.0);
            lost
        }
        fn idle(&mut self, blocks: u32) {
            for _ in 0..blocks {
                assert!(!self.block(&[]));
            }
        }
        /// `n` keys of step `s` struck 20 blocks apart and held, from `key` up.
        fn hold(&mut self, s: usize, key: i16, n: i16) {
            for k in 0..n {
                assert!(!self.block(&[(s, key + k)]));
                self.idle(20);
            }
        }
        fn gave(&self) -> [u64; 2] {
            let sum = |f: fn(&Activity) -> u64| self.activity.iter().map(f).sum();
            [sum(|a| a.hard_chokes.load(Relaxed)), sum(|a| a.stolen.load(Relaxed) + a.stolen_for_device.load(Relaxed) + a.faded_for_loss.load(Relaxed) + a.faded_for_deadline.load(Relaxed))]
        }
    }
    impl Drop for Rig {
        fn drop(&mut self) {
            for r in &self.routes {
                // SAFETY: leaked by new, freed once, the notes naming it not used again.
                drop(unsafe { Box::from_raw(r.as_ptr()) });
            }
        }
    }
    fn chord<const N: usize>(s: usize) -> [(usize, i16); N] {
        std::array::from_fn(|k| (s, 80 + k as i16))
    }

    /// Ten notes held, eight struck at once: 740 us once they sound, within the lane's 906, but 1,540 as they start. Just
    /// the notes that bring the block in go, none of them struck in it, and it is not lost.
    /// #985: Octave/Transpose shifts the keybed's notes, not those of an app's own source.
    #[test]
    fn an_apps_source_is_not_shifted() {
        let mut rig = Rig::new(1, 0, false);
        let rs = &mut Routes(());
        let events = [Event::note(true, 60, 0.8, 0, 0, 0), Event::note(true, 62, 0.8, 0, 0, 0)];
        let mut keys: [Key; 2] =
            std::array::from_fn(|i| Key { time: 0, order: i as u32, event: Shared::new(&events[i]), source: 0, tag: [1, 63][i], after_notes: false });
        let mut out = [Event::default(); 16];
        let (n, overflow) = rig.notes.route(rs, 0, &mut keys, 128, &mut rig.next_id, &mut out, None, false, 12, 1 << 63);
        assert!(!overflow);
        let ons: Vec<i16> = out[..n].iter().filter(|e| e.space() == CORE_SPACE && e.kind() == crate::event::NOTE_ON).map(|e| e.address(crate::event::NOTE_ID).3).collect();
        assert_eq!(ons, [72, 62], "the keybed's 60 sounds 72; the app's 62 stays 62");
    }

    #[test]
    fn a_burst_loses_no_block() {
        let mut rig = Rig::new(1, 0, false);
        rig.hold(0, 40, 10);
        assert_eq!(rig.gave(), [0, 0]);
        let burst = chord::<8>(0);
        COUNTING.with(|c| c.set(true));
        let lost = rig.block(&burst);
        COUNTING.with(|c| c.set(false));
        assert!(!lost, "the burst's block is not lost");
        assert_eq!(rig.gave(), [6, 0], "207 us short at 40 a note");
        assert_eq!(rig.sounding[0], 12);
        // SAFETY: the rig's route.
        let r = unsafe { rig.routes[0].as_ref() };
        assert_eq!(r.voiced().iter().filter(|&i| r.slot(i).key >= 80).count(), 8, "every note struck sounds");
        rig.idle(50);
        assert_eq!(rig.gave(), [6, 0], "and nothing more goes for it");
        assert_eq!(ALLOCATIONS.load(Relaxed), 0);
    }

    /// Four struck fit as they start (980 us): nothing goes, though it is past the soft limit for that block.
    #[test]
    fn a_burst_that_fits_costs_no_note() {
        let mut rig = Rig::new(1, 0, false);
        rig.hold(0, 40, 10);
        assert!(!rig.block(&chord::<4>(0)));
        rig.idle(50);
        assert_eq!((rig.gave(), rig.sounding[0]), ([0, 0], 14));
    }

    /// Fourteen struck cost 1,400 us to start alone: no note given up would bring the block in, so none is.
    #[test]
    fn a_burst_past_saving_takes_no_note() {
        let mut rig = Rig::new(1, 0, false);
        rig.hold(0, 40, 5);
        assert!(rig.block(&chord::<14>(0)));
        assert_eq!(rig.gave()[0], 0);
        assert!(rig.sounding[0] == 19, "{} of 19", rig.sounding[0]);
        // Five notes short with two to take: the ones struck are not taken to make it up.
        let mut rig = Rig::new(1, 0, false);
        rig.hold(0, 40, 2);
        assert!(rig.block(&chord::<10>(0)));
        assert_eq!((rig.gave()[0], rig.sounding[0]), (0, 12));
    }

    /// A part's reserve is not given up for another's burst, and only as many notes go as are past it.
    #[test]
    fn a_burst_leaves_a_reserve() {
        let mut rig = Rig::new(1, 5, false);
        rig.hold(0, 40, 10);
        // Eight new notes held raise the part's count past its reserve, so the six short are still there to take.
        assert!(!rig.block(&chord::<8>(0)));
        assert_eq!(rig.sounding[0], 12);
        let mut rig = Rig::new(2, 10, false);
        rig.hold(1, 40, 10);
        rig.hold(0, 40, 5);
        rig.block(&chord::<8>(0));
        assert_eq!((rig.gave()[0], &rig.sounding[..]), (0, &[13, 10][..]), "another part's reserve stays, nor is it counted on");
        let mut rig = Rig::new(2, 6, false);
        rig.hold(1, 40, 6);
        rig.hold(0, 40, 10);
        assert!(!rig.block(&chord::<6>(0)));
        assert_eq!((rig.gave()[0], rig.sounding[1]), (5, 6), "nor is it taken where others will do");
    }

    /// A plugin giving up its own voices would give them up a block too late: its notes go too.
    #[test]
    fn a_burst_takes_from_plugins_with_their_own_voices() {
        let mut rig = Rig::new(1, 0, false);
        rig.own_voices = true;
        rig.activity[0].voice_limit.store(64, Relaxed);
        rig.hold(0, 40, 10);
        assert!(!rig.block(&chord::<8>(0)));
        assert_eq!((rig.gave()[0], rig.sounding[0]), (6, 12));
        // Past the block's time once they sound too (33 notes, 1,340 us): its own limit's to answer, as without the starts.
        let mut rig = Rig::new(1, 0, false);
        rig.own_voices = true;
        rig.activity[0].voice_limit.store(64, Relaxed);
        rig.hold(0, 40, 25);
        rig.block(&chord::<8>(0));
        assert_eq!((rig.gave()[0], rig.sounding[0]), (0, 33));
    }

    /// A note fading out already goes before one that sounds, though that one is let go and older.
    #[test]
    fn a_burst_ends_a_fading_note_first() {
        let mut rig = Rig::new(1, 0, false);
        rig.hold(0, 40, 12);
        rig.block(&[(0, !40)]);
        // SAFETY: the rig's route, borrowed by nothing else here.
        let r = unsafe { rig.routes[0].as_mut() };
        let newest = r.voiced().iter().find(|&i| r.slot(i).key == 51).unwrap();
        r.steal(newest, 0);
        assert!(!rig.block(&chord::<6>(0)));
        assert_eq!((rig.gave()[0], rig.sounding[0]), (0, 17), "no other is taken for the 7 us short");
    }

    /// A MIDI note given up is let go, not ended: it frees nothing in time, so none goes.
    #[test]
    fn a_burst_takes_no_midi_note() {
        let mut rig = Rig::taking(0, 1, 0, false);
        rig.hold(0, 40, 10);
        assert!(rig.block(&chord::<8>(0)));
        assert_eq!(rig.gave()[0], 0);
    }

    /// A plugin of the lane whose block was handed over before the burst cannot give anything back for it.
    #[test]
    fn a_burst_takes_nothing_from_a_step_already_rendered() {
        let mut rig = Rig::new(2, 0, false);
        rig.hold(0, 40, 10);
        rig.hold(1, 40, 3);
        rig.block(&chord::<8>(1));
        assert_eq!((rig.gave()[0], rig.sounding[0]), (0, 10), "not counted on");
        let mut rig = Rig::new(2, 0, false);
        rig.hold(0, 40, 5);
        rig.hold(1, 40, 10);
        assert!(!rig.block(&chord::<6>(1)));
        assert_eq!((rig.gave()[0], rig.sounding[0]), (4, 5), "nor taken, older though its notes are");
    }

    /// The start cost is learned apart from the cost of sounding, from notes struck in every other block too; one block held up
    /// from outside, a sound's first use, does not count.
    #[test]
    fn a_start_is_costed_apart() {
        let mut rig = Rig::new(1, 0, false);
        rig.hold(0, 30, 1);
        rig.stall = 900.0;
        rig.block(&[(0, 31)]);
        rig.idle(20);
        assert_eq!(rig.notes.steps[0].start_cost(), 0.0, "one block teaches nothing");
        rig.hold(0, 40, 2);
        let near = |got: f32, want: f32| assert!((got - want).abs() < 0.1 * want, "{got}, not {want}");
        near(rig.notes.steps[0].start_cost(), START);
        for k in 0..8 {
            rig.block(&[(0, 60 + k)]);
            rig.block(&[]);
        }
        near(rig.notes.steps[0].start_cost(), START);
        near(rig.activity[0].note_now(), NOTE);
    }

    /// A plugin a block late: the time it took is the block before's, and so are the notes started in it.
    #[test]
    fn a_start_on_a_late_lane_is_the_block_befores() {
        let mut rig = Rig::new(1, 0, true);
        rig.hold(0, 40, 6);
        assert!((rig.notes.steps[0].start_cost() - START).abs() < 0.1 * START, "{}", rig.notes.steps[0].start_cost());
    }
}

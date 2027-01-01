//! The Oscairn elements in Slint and the runner of a plugin's UI as a process of its own (RFC 0048 step 5;
//! docs/elements.md is the spec). A UI module is a Slint window built from `slint/elements.slint`, whose root file
//! exports `Tokens` and `Params`:
//!
//! ```ignore
//! slint::include_modules!();
//! oscairn_elements::bind!(MyUi);
//! const MODULE: oscairn_elements::Module = oscairn_elements::Module { params: &[1, 2], channels: &["level"], inputs: &[] };
//! fn main() { std::process::exit(oscairn_elements::run(MyUi::new, MODULE)) }
//! ```
//!
//! It runs as `my-ui --socket <engine.sock> --node <id> [--theme <theme.json>]`: it edits the node's parameters over
//! the engine's control socket, follows the theme file as it changes, and exits when the engine does. Inside a plugin
//! exported to another host (a DAW, a clap-wrapper standalone), the Rust SDK's `gui::Module` runs it as `my-ui
//! --stdio`: it edits the plugin's parameters over its standard input and output, and exits when the plugin closes them.

pub mod focus;
pub mod link;
pub mod reference;
pub mod tokens;

pub use slint;

pub use link::{Pedals, PerformanceNote, PerformanceUpdate, Transport, Wheels};
use link::{Event, Info, Link};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

/// What a module binds: slot i of `Params.slots` is the CLAP parameter `params[i]`, level i of `Params.levels` the
/// latest message of its UI channel `channels[i]`, and `inputs` the read-only `oscairn.performance` inputs it opts into
/// (`notes`, `pedals`, `wheels`, `controls`, `transport`, matching its manifest's `ui.inputs`).
#[derive(Clone, Copy)]
pub struct Module {
    pub params: &'static [u32],
    pub channels: &'static [&'static str],
    pub inputs: &'static [&'static str],
}

/// Accumulated read-only performance state delivered to a reactive UI (`Performance` global in Slint).
#[derive(Clone, Debug, PartialEq)]
pub struct PerformanceState {
    pub held: [bool; 128],
    pub last_note: Option<PerformanceNote>,
    /// Pitch bend normalized to -1.0..=1.0 (0.0 at center 8192).
    pub pitch_bend: f32,
    /// Mod wheel normalized to 0.0..=1.0.
    pub mod_wheel: f32,
    /// Pedals normalized to 0.0..=1.0.
    pub sustain: f32,
    pub sostenuto: f32,
    pub soft: f32,
    pub expression: f32,
    pub foot: f32,
    pub controls: Vec<(u32, f32)>,
    pub playing: bool,
    pub tempo: f32,
    pub beat: f32,
    pub dropped: u64,
    pub cursor: Option<u64>,
}

impl Default for PerformanceState {
    fn default() -> Self {
        Self {
            held: [false; 128],
            last_note: None,
            pitch_bend: 0.,
            mod_wheel: 0.,
            sustain: 0.,
            sostenuto: 0.,
            soft: 0.,
            expression: 0.,
            foot: 0.,
            controls: Vec::new(),
            playing: false,
            tempo: 120.,
            beat: 0.,
            dropped: 0,
            cursor: None,
        }
    }
}

impl PerformanceState {
    /// Applies one `ui.performance` update into the accumulated state. Returns `true` only when a
    /// UI-visible field changed, so idle 30 Hz polls do not rebuild Slint models or trigger repaints.
    pub fn apply(&mut self, u: PerformanceUpdate) -> bool {
        if let Some(c) = u.cursor {
            self.cursor = Some(c);
        }
        self.dropped = self.dropped.saturating_add(u.dropped);
        let mut changed = false;
        if let Some(held) = u.held {
            let mut next = [false; 128];
            for k in held {
                if let Some(slot) = next.get_mut(usize::from(k)) {
                    *slot = true;
                }
            }
            if self.held != next {
                self.held = next;
                changed = true;
            }
        }
        if let Some(last) = u.notes.last().copied() {
            if self.last_note != Some(last) {
                self.last_note = Some(last);
                changed = true;
            }
        }
        fn set_f32(dst: &mut f32, val: f32) -> bool {
            if dst.to_bits() != val.to_bits() {
                *dst = val;
                true
            } else {
                false
            }
        }
        if let Some(w) = u.wheels {
            if let Some(pb) = w.pitch_bend {
                changed |= set_f32(&mut self.pitch_bend, ((f32::from(pb) - 8192.) / 8192.).clamp(-1., 1.));
            }
            if let Some(mw) = w.mod_wheel {
                changed |= set_f32(&mut self.mod_wheel, (f32::from(mw) / 127.).clamp(0., 1.));
            }
        }
        if let Some(p) = u.pedals {
            if let Some(v) = p.sustain {
                changed |= set_f32(&mut self.sustain, (f32::from(v) / 127.).clamp(0., 1.));
            }
            if let Some(v) = p.sostenuto {
                changed |= set_f32(&mut self.sostenuto, (f32::from(v) / 127.).clamp(0., 1.));
            }
            if let Some(v) = p.soft {
                changed |= set_f32(&mut self.soft, (f32::from(v) / 127.).clamp(0., 1.));
            }
            if let Some(v) = p.expression {
                changed |= set_f32(&mut self.expression, (f32::from(v) / 127.).clamp(0., 1.));
            }
            if let Some(v) = p.foot {
                changed |= set_f32(&mut self.foot, (f32::from(v) / 127.).clamp(0., 1.));
            }
        }
        if let Some(controls) = u.controls {
            let next: Vec<(u32, f32)> = controls.into_iter().map(|(id, v)| (id, v as f32)).collect();
            if self.controls.len() != next.len()
                || self.controls.iter().zip(&next).any(|((a, av), (b, bv))| a != b || av.to_bits() != bv.to_bits())
            {
                self.controls = next;
                changed = true;
            }
        }
        if let Some(t) = u.transport {
            if self.playing != t.playing {
                self.playing = t.playing;
                changed = true;
            }
            changed |= set_f32(&mut self.tempo, t.tempo as f32);
            changed |= set_f32(&mut self.beat, t.beat as f32);
        }
        changed
    }
}

/// A slot as the runner fills it (the Slint `Slot`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParamSlot {
    pub name: String,
    pub value: f32,
    pub text: String,
    pub steps: i32,
    /// The node has this parameter.
    pub known: bool,
}

/// What the runner needs of a module's window; [`bind!`] writes it for a component whose file exports the globals.
pub trait Ui: slint::ComponentHandle + 'static {
    fn set_tokens(&self, tokens: &tokens::Tokens);
    fn set_slots(&self, slots: &[ParamSlot]);
    fn set_slot(&self, index: usize, slot: &ParamSlot);
    fn set_levels(&self, levels: &[f32]);
    fn set_title(&self, _title: &str) {}
    fn on_set(&self, f: Box<dyn Fn(i32, f32)>);
    fn on_gesture(&self, f: Box<dyn Fn(i32, bool)>);
    fn on_send(&self, f: Box<dyn Fn(i32, Vec<f32>)>);
    /// Updates the Slint `Performance` global when the module opts into `oscairn.performance` (`bind!(MyUi, Performance)`).
    fn set_performance(&self, _perf: &PerformanceState) {}
    /// Updates the Slint `Focus` global's active target ID (`""` to clear) when the module exports `Focus` (`bind!(MyUi, Focus)`).
    fn set_focus(&self, _target: &str) {}
}

/// Implements [`Ui`] for a component of the module's own Slint, through its `Tokens`, `Params` and `Slot`.
/// Use `bind!(MyUi, Performance)`, `bind!(MyUi, Focus)`, or `bind!(MyUi, Performance, Focus)` when the module's
/// Slint file also exports `Performance` / `PerfControl` or `Focus`.
#[macro_export]
macro_rules! bind {
    ($ui:ty) => {
        impl $crate::Ui for $ui {
            $crate::bind!(@core);
        }
    };
    ($ui:ty, Focus) => {
        impl $crate::Ui for $ui {
            $crate::bind!(@core);
            $crate::bind!(@focus);
        }
    };
    ($ui:ty, Performance) => {
        impl $crate::Ui for $ui {
            $crate::bind!(@core);
            $crate::bind!(@performance);
        }
    };
    ($ui:ty, Performance, Focus) => {
        impl $crate::Ui for $ui {
            $crate::bind!(@core);
            $crate::bind!(@performance);
            $crate::bind!(@focus);
        }
    };
    (@focus) => {
            fn set_focus(&self, target: &str) {
                $crate::slint::ComponentHandle::global::<Focus>(self).set_target(target.into());
            }
    };
    (@performance) => {
            fn set_performance(&self, p: &$crate::PerformanceState) {
                let g = $crate::slint::ComponentHandle::global::<Performance>(self);
                g.set_held_keys($crate::slint::ModelRc::new($crate::slint::VecModel::from(p.held.to_vec())));
                if let Some(n) = p.last_note {
                    g.set_last_note_key(i32::from(n.key));
                    g.set_last_note_velocity(f32::from(n.velocity) / 127.0);
                    g.set_last_note_on(n.on);
                } else {
                    g.set_last_note_key(-1);
                    g.set_last_note_velocity(0.0);
                    g.set_last_note_on(false);
                }
                g.set_pitch_bend(p.pitch_bend);
                g.set_mod_wheel(p.mod_wheel);
                g.set_sustain(p.sustain);
                g.set_sostenuto(p.sostenuto);
                g.set_soft(p.soft);
                g.set_expression(p.expression);
                g.set_foot(p.foot);
                let controls: Vec<PerfControl> = p.controls.iter().map(|&(control, value)| PerfControl { control: control as i32, value }).collect();
                g.set_controls($crate::slint::ModelRc::new($crate::slint::VecModel::from(controls)));
                g.set_playing(p.playing);
                g.set_tempo(p.tempo);
                g.set_beat(p.beat);
            }
    };
    (@core) => {
            fn set_tokens(&self, t: &$crate::tokens::Tokens) {
                let g = $crate::slint::ComponentHandle::global::<Tokens>(self);
                let c = |rgb: u32| $crate::slint::Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
                g.set_background(c(t.background));
                g.set_surface(c(t.surface));
                g.set_raised(c(t.raised));
                g.set_border(c(t.border));
                g.set_text(c(t.text));
                g.set_muted(c(t.muted));
                g.set_accent(c(t.accent));
                g.set_on_accent(c(t.on_accent));
                g.set_positive(c(t.positive));
                g.set_danger(c(t.danger));
                g.set_warning(c(t.warning));
                g.set_focus(c(t.focus));
                g.set_radius(t.radius);
                g.set_spacing(t.spacing);
                g.set_font_scale(t.font_scale);
            }
            fn set_slots(&self, slots: &[$crate::ParamSlot]) {
                let rows: Vec<Slot> = slots
                    .iter()
                    .map(|s| Slot { name: s.name.as_str().into(), value: s.value, text: s.text.as_str().into(), steps: s.steps, known: s.known })
                    .collect();
                $crate::slint::ComponentHandle::global::<Params>(self).set_slots($crate::slint::ModelRc::new($crate::slint::VecModel::from(rows)));
            }
            fn set_slot(&self, i: usize, s: &$crate::ParamSlot) {
                use $crate::slint::Model;
                let row = Slot { name: s.name.as_str().into(), value: s.value, text: s.text.as_str().into(), steps: s.steps, known: s.known };
                $crate::slint::ComponentHandle::global::<Params>(self).get_slots().set_row_data(i, row);
            }
            fn set_levels(&self, levels: &[f32]) {
                $crate::slint::ComponentHandle::global::<Params>(self).set_levels($crate::slint::ModelRc::new($crate::slint::VecModel::from(levels.to_vec())));
            }
            fn set_title(&self, title: &str) {
                $crate::slint::ComponentHandle::global::<Params>(self).set_title(title.into());
            }
            fn on_set(&self, f: Box<dyn Fn(i32, f32)>) {
                $crate::slint::ComponentHandle::global::<Params>(self).on_set(move |i, v| f(i, v));
            }
            fn on_gesture(&self, f: Box<dyn Fn(i32, bool)>) {
                $crate::slint::ComponentHandle::global::<Params>(self).on_gesture(move |i, b| f(i, b));
            }
            fn on_send(&self, f: Box<dyn Fn(i32, Vec<f32>)>) {
                use $crate::slint::Model;
                $crate::slint::ComponentHandle::global::<Params>(self).on_send(move |i, m| f(i, m.iter().collect()));
            }
    };
}

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// The engine's control socket; None: the plugin's, over standard input and output (`--stdio`).
    pub socket: Option<PathBuf>,
    /// The node's id (0 over standard input and output, which reach one plugin).
    pub node: u32,
    pub theme: Option<PathBuf>,
    /// Optional window title override (`--title <text>`).
    pub title: Option<String>,
}

impl Options {
    /// `--socket <path> --node <id> [--theme <file>] [--title <text>]` or `--stdio [--theme <file>] [--title <text>]`,
    /// after the program's name.
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
        let (mut socket, mut node, mut theme, mut title, mut stdio) = (None, None, None, None, false);
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let mut value = || args.next().ok_or(format!("{arg} needs a value"));
            match arg.as_str() {
                "--socket" => socket = Some(PathBuf::from(value()?)),
                "--node" => node = Some(value()?.parse::<u32>().map_err(|_| "--node is a node's id, a whole number")?),
                "--theme" => theme = Some(PathBuf::from(value()?)),
                "--title" => title = Some(value()?.chars().take(256).collect()),
                "--stdio" => stdio = true,
                _ => return Err(format!("unknown argument {arg}")),
            }
        }
        if stdio {
            return match (socket, node) {
                (None, None) => Ok(Options { socket: None, node: 0, theme, title }),
                _ => Err("--stdio reaches its plugin alone: no --socket or --node".into()),
            };
        }
        Ok(Options { socket: Some(socket.ok_or("--socket is needed")?), node: node.ok_or("--node is needed")?, theme, title })
    }
}

/// How often the theme file is looked at, and the channels read.
const THEME_POLL: Duration = Duration::from_millis(250);
const CHANNEL_POLL: Duration = Duration::from_millis(33);

/// The program: its arguments, then [`run_with`]; 0 when the window closed or the engine exited, 1 on a failure, 2 for
/// wrong arguments.
pub fn run<U: Ui>(make: impl FnOnce() -> Result<U, slint::PlatformError>, module: Module) -> i32 {
    let options = match Options::parse(std::env::args().skip(1)) {
        Ok(o) => o,
        Err(e) => {
            eprintln!(
                "{e}\nusage: --socket <engine.sock> --node <id> [--theme <theme.json>] [--title <text>], or --stdio [--theme <theme.json>] [--title <text>]"
            );
            return 2;
        }
    };
    match run_with(&options, make, module) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

struct Driver {
    module: Module,
    link: std::sync::Arc<Link>,
    infos: Vec<Option<Info>>,
    slots: Vec<ParamSlot>,
    levels: Vec<f32>,
    perf: PerformanceState,
    events: std::sync::mpsc::Receiver<Event>,
}

thread_local! {
    // The UI thread's drain of the link's events (the link's thread wakes it through the event loop).
    static DRAIN: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

fn drain() {
    if let Some(f) = DRAIN.with(|d| d.borrow().clone()) {
        f();
    }
}

impl Driver {
    fn known(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.infos.iter().flatten().map(|i| i.id).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    fn handle(&mut self, ui: &impl Ui, event: Event) {
        match event {
            Event::Params(list) => {
                self.infos = self.module.params.iter().map(|id| list.iter().find(|p| p.id == *id).cloned()).collect();
                for (slot, info) in self.slots.iter_mut().zip(&self.infos) {
                    *slot = info.as_ref().map_or_else(ParamSlot::default, |i| ParamSlot {
                        name: i.name.clone(),
                        steps: link::steps(i),
                        known: true,
                        ..ParamSlot::default()
                    });
                }
                ui.set_slots(&self.slots);
                self.link.get(&self.known());
            }
            Event::Value { id, value } => {
                for (i, info) in self.infos.iter().enumerate() {
                    if let Some(info) = info.as_ref().filter(|p| p.id == id) {
                        self.slots[i].value = link::normalized(info, value);
                        ui.set_slot(i, &self.slots[i]);
                    }
                }
                if self.infos.iter().flatten().any(|p| p.id == id) {
                    self.link.text(id, value);
                }
            }
            Event::Text { id, text } => {
                for (i, info) in self.infos.iter().enumerate() {
                    if info.as_ref().is_some_and(|p| p.id == id) {
                        self.slots[i].text = text.chars().take(64).collect();
                        ui.set_slot(i, &self.slots[i]);
                    }
                }
            }
            Event::Message { channel, floats } => {
                if let Some(i) = self.module.channels.iter().position(|c| *c == channel) {
                    self.levels[i] = floats.first().copied().filter(|v| v.is_finite()).unwrap_or(0.);
                    ui.set_levels(&self.levels);
                }
            }
            Event::Performance(update) => {
                if self.perf.apply(update) {
                    ui.set_performance(&self.perf);
                }
            }
            Event::Title(title) => ui.set_title(&title),
            Event::Refused { method, message } => eprintln!("the engine refused {method}: {message}"),
            Event::Resync => {
                self.perf.cursor = None;
                self.link.get(&self.known());
            }
            Event::Closed => {
                let _ = slint::quit_event_loop();
            }
        }
    }

    /// A slot's index from the UI, when it is one of a known parameter.
    fn info(&self, slot: i32) -> Option<(usize, Info)> {
        let i = usize::try_from(slot).ok()?;
        Some((i, self.infos.get(i)?.clone()?))
    }
}

/// A file's identity as the theme poll compares it: its time and length.
fn stamp(path: &std::path::Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// Opens `make`'s window bound to `options.node` and runs until the window closes or the engine exits.
pub fn run_with<U: Ui>(options: &Options, make: impl FnOnce() -> Result<U, slint::PlatformError>, module: Module) -> Result<(), String> {
    let ui = make().map_err(|e| format!("cannot open the window: {e}"))?;
    let theme = options.theme.clone();
    ui.set_tokens(&match &theme {
        Some(path) => tokens::read(path).unwrap_or_else(|e| {
            eprintln!("the theme is not used: {e}");
            tokens::Tokens::default()
        }),
        None => tokens::Tokens::default(),
    });
    let (sender, events) = std::sync::mpsc::channel();
    let on_event = move |event| {
        if sender.send(event).is_ok() {
            let _ = slint::invoke_from_event_loop(drain);
        }
    };
    let link = match &options.socket {
        Some(socket) => Link::open(socket, options.node, on_event).map_err(|e| format!("cannot reach the engine at {}: {e}", socket.display()))?,
        None => Link::stdio(on_event).map_err(|e| format!("cannot read the plugin: {e}"))?,
    };
    let driver = Rc::new(RefCell::new(Driver {
        module,
        link: link.clone(),
        infos: vec![None; module.params.len()],
        slots: vec![ParamSlot::default(); module.params.len()],
        levels: vec![0.; module.channels.len()],
        perf: PerformanceState::default(),
        events,
    }));
    ui.set_slots(&driver.borrow().slots);
    ui.set_levels(&driver.borrow().levels);
    ui.set_performance(&driver.borrow().perf);
    if let Some(title) = &options.title {
        ui.set_title(title);
    }

    let weak = ui.as_weak();
    let d = driver.clone();
    DRAIN.with(|slot| {
        *slot.borrow_mut() = Some(Rc::new(move || {
            let Some(ui) = weak.upgrade() else { return };
            loop {
                let next = d.borrow().events.try_recv();
                let Ok(event) = next else { break };
                d.borrow_mut().handle(&ui, event);
            }
        }))
    });

    let (d, weak) = (driver.clone(), ui.as_weak());
    ui.on_set(Box::new(move |slot, normalized| {
        let Some(ui) = weak.upgrade() else { return };
        let mut d = d.borrow_mut();
        let Some((i, info)) = d.info(slot) else { return };
        let value = link::plain(&info, normalized);
        d.link.set(info.id, value);
        // Drawn at once, before the engine's answer; the answer then sets the value the plugin took.
        d.slots[i].value = link::normalized(&info, value);
        ui.set_slot(i, &d.slots[i]);
    }));
    let d = driver.clone();
    ui.on_gesture(Box::new(move |slot, begin| {
        let d = d.borrow();
        if let Some((_, info)) = d.info(slot) {
            d.link.gesture(info.id, begin);
        }
    }));
    let d = driver.clone();
    ui.on_send(Box::new(move |channel, floats| {
        let d = d.borrow();
        if let Some(name) = usize::try_from(channel).ok().and_then(|i| d.module.channels.get(i)) {
            d.link.send(name, &floats);
        }
    }));

    let theme_timer = slint::Timer::default();
    if let Some(path) = theme {
        let mut seen = stamp(&path);
        let weak = ui.as_weak();
        theme_timer.start(slint::TimerMode::Repeated, THEME_POLL, move || {
            let now = stamp(&path);
            if now == seen {
                return;
            }
            seen = now;
            match tokens::read(&path) {
                Ok(t) => {
                    if let Some(ui) = weak.upgrade() {
                        ui.set_tokens(&t);
                    }
                }
                Err(e) => eprintln!("the theme is not used, the last one stays: {e}"),
            }
        });
    }
    let channel_timer = slint::Timer::default();
    if !module.channels.is_empty() {
        let link = link.clone();
        channel_timer.start(slint::TimerMode::Repeated, CHANNEL_POLL, move || link.read_channels(module.channels));
    }
    let performance_timer = slint::Timer::default();
    if !module.inputs.is_empty() {
        let (link, d) = (link.clone(), driver.clone());
        performance_timer.start(slint::TimerMode::Repeated, CHANNEL_POLL, move || {
            let since = d.borrow().perf.cursor;
            link.read_performance(module.inputs, since);
        });
    }

    ui.show().map_err(|e| format!("cannot show the window: {e}"))?;
    let ran = slint::run_event_loop().map_err(|e| format!("the event loop failed: {e}"));
    link.close();
    DRAIN.with(|slot| slot.borrow_mut().take());
    let _ = ui.hide();
    ran
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Options, String> {
        Options::parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn performance_apply_skips_unchanged_polls() {
        let mut s = PerformanceState::default();
        let idle = PerformanceUpdate {
            cursor: Some(1),
            held: Some(vec![]),
            wheels: Some(Wheels::default()),
            pedals: Some(Pedals::default()),
            controls: Some(vec![]),
            transport: Some(Transport { playing: false, tempo: 120., beat: 0. }),
            ..PerformanceUpdate::default()
        };
        assert!(!s.apply(idle.clone()), "idle poll matching defaults should not repaint");
        assert!(!s.apply(idle), "repeated idle poll should not repaint");
        let active = PerformanceUpdate {
            cursor: Some(2),
            held: Some(vec![60]),
            wheels: Some(Wheels { pitch_bend: Some(12288), mod_wheel: Some(64) }),
            ..PerformanceUpdate::default()
        };
        assert!(s.apply(active.clone()), "changed held keys and wheels must repaint");
        assert!(!s.apply(active), "identical active poll must not repaint");
    }

    #[test]
    fn arguments() {
        assert_eq!(parse(&["--node", "3", "--socket", "/s"]).unwrap(), Options { socket: Some("/s".into()), node: 3, theme: None, title: None });
        assert_eq!(
            parse(&["--stdio", "--theme", "/t", "--title", "My Synth"]).unwrap(),
            Options { socket: None, node: 0, theme: Some("/t".into()), title: Some("My Synth".into()) }
        );
        assert_eq!(parse(&["--socket", "/s", "--node", "3", "--theme", "/t"]).unwrap().theme, Some("/t".into()));
        for wrong in [
            &["--socket", "/s"][..],
            &["--node", "3"],
            &["--stdio", "--node", "3"],
            &["--stdio", "--socket", "/s"],
            &["--socket", "/s", "--node", "-1"],
            &["--socket"],
            &["--stdio", "--title"],
            &["--socket", "/s", "--node", "3", "--size", "2"],
        ] {
            assert!(parse(wrong).is_err(), "{wrong:?}");
        }
    }
}

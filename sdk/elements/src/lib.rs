//! The Oscairn elements in Slint and the runner of a plugin's UI as a process of its own (RFC 0048 step 5;
//! docs/elements.md is the spec). A UI module is a Slint window built from `slint/elements.slint`, whose root file
//! exports `Tokens` and `Params`:
//!
//! ```ignore
//! slint::include_modules!();
//! oscairn_elements::bind!(MyUi);
//! const MODULE: oscairn_elements::Module = oscairn_elements::Module { params: &[1, 2], channels: &["level"] };
//! fn main() { std::process::exit(oscairn_elements::run(MyUi::new, MODULE)) }
//! ```
//!
//! It runs as `my-ui --socket <engine.sock> --node <id> [--theme <theme.json>]`: it edits the node's parameters over
//! the engine's control socket, follows the theme file as it changes, and exits when the engine does. Inside a plugin
//! exported to another host (a DAW, a clap-wrapper standalone), the Rust SDK's `gui::Module` runs it as `my-ui
//! --stdio`: it edits the plugin's parameters over its standard input and output, and exits when the plugin closes them.

pub mod link;
pub mod reference;
pub mod tokens;

pub use slint;

use link::{Event, Info, Link};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

/// What a module binds: slot i of `Params.slots` is the CLAP parameter `params[i]`, level i of `Params.levels` the
/// latest message of its UI channel `channels[i]`.
#[derive(Clone, Copy)]
pub struct Module {
    pub params: &'static [u32],
    pub channels: &'static [&'static str],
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
    fn on_set(&self, f: Box<dyn Fn(i32, f32)>);
    fn on_gesture(&self, f: Box<dyn Fn(i32, bool)>);
    fn on_send(&self, f: Box<dyn Fn(i32, Vec<f32>)>);
}

/// Implements [`Ui`] for a component of the module's own Slint, through its `Tokens`, `Params` and `Slot`.
#[macro_export]
macro_rules! bind {
    ($ui:ty) => {
        impl $crate::Ui for $ui {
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
}

impl Options {
    /// `--socket <path> --node <id> [--theme <file>]` or `--stdio [--theme <file>]`, after the program's name.
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
        let (mut socket, mut node, mut theme, mut stdio) = (None, None, None, false);
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let mut value = || args.next().ok_or(format!("{arg} needs a value"));
            match arg.as_str() {
                "--socket" => socket = Some(PathBuf::from(value()?)),
                "--node" => node = Some(value()?.parse::<u32>().map_err(|_| "--node is a node's id, a whole number")?),
                "--theme" => theme = Some(PathBuf::from(value()?)),
                "--stdio" => stdio = true,
                _ => return Err(format!("unknown argument {arg}")),
            }
        }
        if stdio {
            return match (socket, node) {
                (None, None) => Ok(Options { socket: None, node: 0, theme }),
                _ => Err("--stdio reaches its plugin alone: no --socket or --node".into()),
            };
        }
        Ok(Options { socket: Some(socket.ok_or("--socket is needed")?), node: node.ok_or("--node is needed")?, theme })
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
            eprintln!("{e}\nusage: --socket <engine.sock> --node <id> [--theme <theme.json>], or --stdio [--theme <theme.json>]");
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
            Event::Refused { method, message } => eprintln!("the engine refused {method}: {message}"),
            Event::Resync => self.link.get(&self.known()),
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
        events,
    }));
    ui.set_slots(&driver.borrow().slots);
    ui.set_levels(&driver.borrow().levels);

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
    fn arguments() {
        assert_eq!(parse(&["--node", "3", "--socket", "/s"]).unwrap(), Options { socket: Some("/s".into()), node: 3, theme: None });
        assert_eq!(parse(&["--stdio", "--theme", "/t"]).unwrap(), Options { socket: None, node: 0, theme: Some("/t".into()) });
        assert_eq!(parse(&["--socket", "/s", "--node", "3", "--theme", "/t"]).unwrap().theme, Some("/t".into()));
        for wrong in [
            &["--socket", "/s"][..],
            &["--node", "3"],
            &["--stdio", "--node", "3"],
            &["--stdio", "--socket", "/s"],
            &["--socket", "/s", "--node", "-1"],
            &["--socket"],
            &["--socket", "/s", "--node", "3", "--size", "2"],
        ] {
            assert!(parse(wrong).is_err(), "{wrong:?}");
        }
    }
}

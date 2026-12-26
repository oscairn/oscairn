// SPDX-License-Identifier: AGPL-3.0-or-later
//! A FANTOM-0's (`devices/roland-fantom0/rust`), its types in the Session's.

use super::{Move, Moves};
use crate::channel_map::AudioConfiguration;
use crate::null_backend::MidiPortInfo;
use oscairn_control::session::{ControlInput, ControlInputKind, Lamp, Lamps, Navigation, NavigationAction};
use oscairn_control::Session;
use oscairn_fantom_link as link;
use std::path::Path;
use std::sync::Arc;

pub struct Readers {
    panel: Option<link::PanelReader>,
    #[cfg(target_os = "linux")] // evdev is Linux's
    input_keys: Option<link::InputKeys>,
    keyboard: Option<Arc<link::LinkReader>>,
}

fn input(i: link::ControlInput) -> ControlInput {
    let kind = match i.kind {
        link::InputKind::Absolute => ControlInputKind::Absolute,
        link::InputKind::Relative => ControlInputKind::Relative,
        link::InputKind::Switch => ControlInputKind::Switch,
    };
    ControlInput { kind, value: i.value }
}

fn navigation(n: link::Navigation) -> Navigation {
    let action = match n.action {
        link::Action::Move => NavigationAction::Move,
        link::Action::Confirm => NavigationAction::Confirm,
        link::Action::Cancel => NavigationAction::Cancel,
        link::Action::Step => NavigationAction::Step,
        link::Action::Apps => NavigationAction::Apps,
        link::Action::Number => NavigationAction::Number,
        link::Action::Bank => NavigationAction::Bank,
        link::Action::Library => NavigationAction::Library,
    };
    Navigation { action, pane: n.pane, steps: n.steps }
}

pub fn check(config: &AudioConfiguration) -> Result<(), String> {
    if !cfg!(target_os = "linux") && !config.input_keys.is_empty() {
        return Err("this build reads no input keys (OSCAIRN_ROLAND_FANTOM0 on Linux)".into());
    }
    Ok(())
}

/// The keyboard's MIDI inputs, always open: each keeps the number its key gets.
pub fn keyboard_inputs(config: &AudioConfiguration) -> Vec<MidiPortInfo> {
    if config.keyboard_device.is_empty() {
        return Vec::new();
    }
    link::keyboard_inputs().into_iter().map(|(name, identifier)| MidiPortInfo { identifier, name }).collect()
}

impl Readers {
    /// Those `config` names; `keyboard` gets each MIDI message by its place among `keyboard_inputs`, on the reader's thread.
    /// The devices are named on purpose, not found, so read with `--audio null` too.
    pub fn open(config: &AudioConfiguration, moves: &Moves, session: &mut Session, keyboard: impl FnMut(usize, &[u8]) + Send + 'static) -> Result<Self, String> {
        let played = |moves: &Moves| {
            let moves = moves.clone();
            move |control: &str, i: link::ControlInput| moves.push(Move::Control(control.into(), input(i), None))
        };
        let map = Path::new(&config.panel_map);
        let panel = if config.panel_device.is_empty() {
            None
        } else {
            let (pads, navigated) = (moves.clone(), moves.clone());
            let pad = move |pad, on| pads.push(Move::Pad(pad, on));
            let navigate = move |control: &str, i: link::ControlInput, n: link::Navigation| navigated.push(Move::Control(control.into(), input(i), Some(navigation(n))));
            Some(link::open_panel(&config.panel_device, map, played(moves), pad, navigate)?)
        };
        // Keys of an input device that are not on the panel, played as its switches are.
        #[cfg(target_os = "linux")]
        let input_keys = (!config.input_keys.is_empty()).then(|| link::open_input_keys(&config.input_keys, config.input_key_map.clone(), played(moves)));
        let keyboard = (!config.keyboard_device.is_empty()).then(|| Arc::new(link::open_keyboard(&config.keyboard_device, keyboard, config.keyboard_local_off)));
        // The panel's lamps go over the keyboard's link, named by the panel map (panel.lamps).
        if let Some(keyboard) = keyboard.as_ref().filter(|_| !config.panel_map.is_empty()) {
            let mut set = link::panel_lamps(map, keyboard.clone())?;
            session.set_lamp_host(Some(Box::new(move |lamps: &[Lamp]| {
                let asked = |l: &Lamp| link::LampSet { control: l.control.clone(), number: l.number, on: l.on, level: l.level, color: l.color };
                let (sent, unknown) = set(&lamps.iter().map(asked).collect::<Vec<_>>())?;
                Ok(Lamps { supported: true, sent, unknown })
            })));
        }
        Ok(Readers {
            panel,
            #[cfg(target_os = "linux")]
            input_keys,
            keyboard,
        })
    }

    /// Their threads ended, and the lamps, which write through the keyboard's link, with them.
    pub fn close(&mut self, session: &mut Session) {
        self.panel = None;
        #[cfg(target_os = "linux")]
        {
            self.input_keys = None;
        }
        session.set_lamp_host(None);
        self.keyboard = None;
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! The device's own panel, input keys and keyboard (`DeviceReaders.h`), read by its reader's threads: what they play is
//! queued here for the control thread, the keyboard's MIDI goes the way of any input's. The panel's lamps go back over the
//! keyboard's link.

use super::lock;
use crate::control_loop::ControlLoop;
use oscairn_control::session::{ControlInput, Navigation};
use oscairn_control::Session;
use std::sync::{Arc, Mutex};

#[cfg(not(feature = "roland-fantom0"))]
#[path = "readers/none.rs"]
mod device;
#[cfg(feature = "roland-fantom0")]
#[path = "readers/fantom.rs"]
mod device;
pub(super) use device::{check, keyboard_inputs, Readers};

#[cfg_attr(not(feature = "roland-fantom0"), allow(dead_code))] // none is made without a reader
pub(super) enum Move {
    Control(String, ControlInput, Option<Navigation>),
    Pad(u32, bool),
}

/// The controls and pads moved since the control thread last played them, in order.
#[derive(Clone)]
pub(super) struct Moves {
    queue: Arc<Mutex<Vec<Move>>>, // the readers' threads' and the control thread's, never the callback's
    wake: Arc<ControlLoop>,
}

impl Moves {
    pub fn new(wake: Arc<ControlLoop>) -> Self {
        Moves { queue: Arc::default(), wake }
    }

    #[cfg_attr(not(feature = "roland-fantom0"), allow(dead_code))]
    pub fn push(&self, moved: Move) {
        let mut queue = lock(&self.queue);
        // The control thread is behind: a control's move takes the place of its last one queued, so where it came to rest
        // (a pedal let go) is never lost; a pad's moves are all kept.
        let last = match &moved {
            Move::Control(name, ..) if queue.len() >= 1024 => queue.iter_mut().rev().find(|m| matches!(m, Move::Control(n, ..) if n == name)),
            _ => None,
        };
        match last {
            Some(last) => *last = moved,
            None => queue.push(moved),
        }
        drop(queue);
        self.wake.wake();
    }

    pub fn play(&self, session: &mut Session) {
        let moves = std::mem::take(&mut *lock(&self.queue));
        for moved in moves {
            match moved {
                Move::Control(control, input, None) => {
                    session.controller_control(&control, input);
                }
                Move::Control(control, input, Some(navigation)) => {
                    session.controller_control_with_navigation(&control, input, navigation);
                }
                // A pad has no velocity on a panel: full, unless the pad's assignment sets one. One past the pad map is refused.
                Move::Pad(pad, on) => {
                    let _ = session.pad(pad, on, 1.0, 0);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oscairn_control::session::ControlInputKind;

    #[test]
    fn a_control_thread_behind_loses_controls_but_no_pad() {
        let moves = Moves::new(Arc::default());
        for _ in 0..1500 {
            moves.push(Move::Control("fader:1".into(), ControlInput { kind: ControlInputKind::Absolute, value: 0.5 }, None));
        }
        moves.push(Move::Pad(3, false)); // a pad let go: lost, its note would hang
        let queue = lock(&moves.queue);
        assert_eq!(queue.len(), 1025);
        assert!(matches!(queue.last(), Some(Move::Pad(3, false))));
    }

    // A pedal let go while the control thread is behind: its release is the last it says, and nothing says it again.
    #[test]
    fn a_control_thread_behind_keeps_where_each_control_came_to_rest() {
        let moves = Moves::new(Arc::default());
        let at = |value| ControlInput { kind: ControlInputKind::Absolute, value };
        for _ in 0..1024 {
            moves.push(Move::Control("fader:1".into(), at(0.5), None));
        }
        moves.push(Move::Control("pedal:1".into(), at(1.0), None));
        moves.push(Move::Control("pedal:1".into(), at(0.0), None));
        moves.push(Move::Control("fader:1".into(), at(0.25), None));
        let queue = lock(&moves.queue);
        let rest = |name: &str| {
            queue.iter().rev().find_map(|m| match m {
                Move::Control(n, input, _) if n == name => Some(input.value),
                _ => None,
            })
        };
        assert_eq!((rest("pedal:1"), rest("fader:1")), (Some(0.0), Some(0.25)));
        assert_eq!(queue.len(), 1025, "one move more for each control, however long it is behind");
    }
}

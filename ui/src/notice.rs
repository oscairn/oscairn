// SPDX-License-Identifier: AGPL-3.0-or-later
//! A question over the screen (slint/notice.slint), what the JUCE app asks in an alert window: a title, a message
//! and the choices as buttons, a border cursor on one. Without touch: the dial, the knobs and the arrows move the
//! cursor (none until the first move, as in a list), a press chooses, Cancel closes with nothing chosen. A tap
//! outside the panel closes it too. The message scrolls with the choices, as rows above them (`lead`), so a long
//! message never pushes the choices out of reach: the dial moves up into it, a drag or the bar scrolls it.

use crate::nav::{Action, Cursor};
use crate::{NoticeState, Shell};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::time::Duration;

/// How long a choice that must be held is held (RFC 0038, erasing everything).
pub const HOLD: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    /// A choice was pressed: its number in the order given; the notice is closed.
    Choose(usize),
    /// Closed with nothing chosen.
    Close,
}

pub struct Notice {
    ui: slint::Weak<Shell>,
    choices: usize,
    /// The view's place over the choices, continuous (see `Cursor`), for its scroll bar; a drag or a tap on the bar asks for an offset.
    scroll: Cursor,
    /// The cursor's row: the message's rows first (no choice under the cursor), then the choices.
    at: Option<usize>,
    /// The message's height in rows (the panel's measure), above the choices in the scrolled view.
    lead: usize,
    /// Whether the view follows the cursor's choice: a move does, a touch's scroll does not.
    follow: bool,
    /// The choice a press does not choose: it is held for `HOLD`, by touch, a key or the panel's button.
    hold: Option<usize>,
    /// Runs while it is held; gone with the notice.
    held: Timer,
}

impl Notice {
    pub fn open(ui: &Shell, title: &str, message: &str, choices: &[&str]) -> Notice {
        let state = ui.global::<NoticeState>();
        state.set_title(title.into());
        state.set_message(message.into());
        state.set_warning("".into());
        state.set_choices(ModelRc::new(VecModel::from(choices.iter().map(|c| SharedString::from(*c)).collect::<Vec<_>>())));
        state.set_total(choices.len() as i32);
        state.set_first(0);
        state.set_shift(0);
        state.set_cursor(-1);
        state.set_hold(-1);
        state.set_holding(false);
        state.set_open(true);
        Notice { ui: ui.as_weak(), choices: choices.len(), scroll: Cursor::new(choices.len(), 1), at: None, lead: 0, follow: true, hold: None, held: Timer::default() }
    }

    /// Choice `i` is held, not pressed: set after `open`.
    pub fn hold(&mut self, i: usize) {
        self.hold = Some(i);
        if let Some(ui) = self.ui.upgrade() {
            let state = ui.global::<NoticeState>();
            state.set_hold(i as i32);
            state.set_hold_time(HOLD.as_millis() as i64);
        }
    }

    fn holding(&self, on: bool) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<NoticeState>().set_holding(on);
        }
    }

    /// The held choice is down. A key repeats while it is: the first counts.
    pub fn press(&mut self) {
        if self.hold.is_some() && !self.held.running() {
            self.held.start(TimerMode::SingleShot, HOLD, crate::shell::later(|a| a.notice_held()));
            self.holding(true);
        }
    }

    /// Let go, or moved away from, before its time: nothing is chosen.
    pub fn release(&mut self) {
        self.held.stop();
        self.holding(false);
    }

    /// Held for its time.
    pub fn held(&mut self) -> Outcome {
        self.close();
        self.hold.map_or(Outcome::Close, Outcome::Choose)
    }

    /// A warning said apart from the message, marked (an unknown publisher, #710): set after `open`, which clears it.
    pub fn warn(ui: &Shell, warning: &str) {
        ui.global::<NoticeState>().set_warning(warning.into());
    }

    /// The message's rows as the panel measures them now (0 if unset); the cursor keeps its place when they change
    /// (the window resized or rescaled), so it stays on the same choice.
    fn sync_lead(&mut self) {
        let lead = self.ui.upgrade().map_or(0, |ui| ui.global::<NoticeState>().get_lead().max(0) as usize);
        if let Some(at) = self.at {
            self.at = Some((at + lead).saturating_sub(self.lead));
        }
        self.lead = lead;
    }

    fn rows(&self) -> usize {
        self.lead + self.choices
    }

    /// The choice under the cursor, if it is on one (not on the message).
    fn chosen(&self) -> Option<usize> {
        self.at.and_then(|a| a.checked_sub(self.lead)).filter(|c| *c < self.choices)
    }

    /// How many choices the window holds: the panel's, from how the notice fits the window. 0 if unset.
    fn per_view(&self) -> usize {
        self.ui.upgrade().map(|ui| ui.global::<NoticeState>().get_per_view().max(1) as usize).unwrap_or(usize::MAX)
    }

    /// The view's height in thousandths of a choice: the panel's, from how the notice fits the window.
    fn view(&self) -> usize {
        self.ui.upgrade().map_or(usize::MAX / 4, |ui| ui.global::<NoticeState>().get_rows_view().max(1) as usize)
    }

    /// The view moves the least that keeps the cursor's choice wholly in it, so the dial and the knobs never move it
    /// out of view. How many fit comes from the panel (the window's height).
    fn show(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let state = ui.global::<NoticeState>();
        self.scroll = Cursor { at: self.at.filter(|_| self.follow), ..self.scroll }.fitted(self.rows(), self.per_view(), self.view());
        state.set_first(self.scroll.first as i32);
        state.set_shift(self.scroll.shift as i32);
        state.set_cursor(self.chosen().map_or(-1, |c| c as i32));
    }

    pub fn close(&mut self) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<NoticeState>().set_open(false);
        }
    }

    fn step(&mut self, by: i64) {
        if self.choices == 0 {
            return;
        }
        let at = match self.at {
            None => self.lead, // the first move lands on the first choice
            Some(at) => (at as i64 + by).clamp(0, self.rows() as i64 - 1) as usize,
        };
        self.at = Some(at);
        self.follow = true;
    }

    pub fn act(&mut self, action: Action) -> Outcome {
        self.sync_lead();
        if !matches!(action, Action::Confirm(_)) {
            self.release();
        }
        match action {
            Action::Move { by, .. } => self.step(i64::from(by)),
            Action::Arrow { dx, dy } => self.step(i64::from(if dy != 0 { dy } else { dx })),
            Action::Page(by) | Action::End(by) => self.step(i64::from(by) * 100_000),
            Action::Confirm(_) => {
                if let Some(c) = self.chosen() {
                    if self.hold == Some(c) {
                        self.press();
                        return Outcome::Stay;
                    }
                    self.close();
                    return Outcome::Choose(c);
                }
            }
            Action::Reset => {}
            Action::Cancel(_) => {
                self.close();
                return Outcome::Close;
            }
        }
        self.show();
        Outcome::Stay
    }

    /// The window's size changed (the panel re-fits): the view reshown, so the cursor stays on a shown choice.
    pub fn reshown(&mut self) {
        self.sync_lead();
        self.show();
    }

    /// The scroll bar's or a finger drag's view is `offset` thousandths of a choice from the top (a touch only): exactly
    /// there, and the cursor, if there is one, drops to the first row wholly in view so it sits on a shown one.
    pub fn scroll_to(&mut self, offset: i32) {
        self.sync_lead();
        self.scroll = Cursor { at: None, ..self.scroll }.fitted(self.rows(), self.per_view(), self.view()).scrolled(offset.max(0) as usize);
        self.follow = false;
        if self.at.is_some() {
            self.at = Some((self.scroll.first + usize::from(self.scroll.shift > 0)).min(self.rows().saturating_sub(1)));
        }
        self.show();
    }

    /// A tap on choice `i`.
    pub fn tap(&mut self, i: usize) -> Outcome {
        if i < self.choices && self.hold != Some(i) {
            self.close();
            return Outcome::Choose(i);
        }
        Outcome::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nav::Action;

    /// A notice with no window: `show` and `close` upgrade an unset weak and are no-ops, so the
    /// cursor and the decisions are what is tested.
    fn notice(choices: usize) -> Notice {
        Notice { ui: slint::Weak::default(), choices, scroll: Cursor::new(choices, 1), at: None, lead: 0, follow: true, hold: None, held: Timer::default() }
    }

    #[test]
    fn the_first_move_lands_on_the_first_choice_even_backwards() {
        let mut n = notice(3);
        assert_eq!(n.act(Action::Move { pane: None, by: -3 }), Outcome::Stay);
        assert_eq!(n.at, Some(0));
    }

    #[test]
    fn a_move_holds_within_the_choices() {
        let mut n = notice(3);
        n.act(Action::Move { pane: None, by: 1 });
        assert_eq!(n.at, Some(0)); // the first move lands on the first choice
        n.act(Action::Move { pane: None, by: 1 });
        assert_eq!(n.at, Some(1));
        n.act(Action::Move { pane: None, by: 1 });
        assert_eq!(n.at, Some(2)); // the last choice
        n.act(Action::Move { pane: None, by: 1 });
        assert_eq!(n.at, Some(2)); // stays on the last choice
    }

    #[test]
    fn moving_above_the_top_clamps_at_zero() {
        let mut n = notice(3);
        n.act(Action::Move { pane: None, by: -1 });
        assert_eq!(n.at, Some(0));
        n.act(Action::Move { pane: None, by: -1 });
        assert_eq!(n.at, Some(0));
    }

    #[test]
    fn a_page_and_an_end_reach_the_ends_of_the_choices() {
        let mut n = notice(3);
        n.act(Action::Page(1)); // the first move lands on the first choice
        assert_eq!(n.at, Some(0));
        n.act(Action::Page(1)); // then a whole page reaches the last
        assert_eq!(n.at, Some(2));
        n.act(Action::End(-1)); // then back to the first
        assert_eq!(n.at, Some(0));
    }

    #[test]
    fn an_arrow_steps_in_the_row_axes() {
        let mut n = notice(3);
        n.act(Action::Arrow { dx: 0, dy: 1 });
        assert_eq!(n.at, Some(0));
        n.act(Action::Arrow { dx: 1, dy: 0 }); // a sideways arrow moves too
        assert_eq!(n.at, Some(1));
        n.act(Action::Arrow { dx: 9, dy: 0 });
        assert_eq!(n.at, Some(2));
        n.act(Action::Arrow { dx: 0, dy: -9 });
        assert_eq!(n.at, Some(0));
    }

    #[test]
    fn no_choices_moves_and_confirms_nothing() {
        let mut n = notice(0);
        assert_eq!(n.act(Action::Move { pane: None, by: 1 }), Outcome::Stay);
        assert_eq!(n.at, None);
        assert_eq!(n.act(Action::Confirm(None)), Outcome::Stay);
        assert_eq!(n.tap(0), Outcome::Stay);
    }

    #[test]
    fn confirm_chooses_what_the_cursor_sits_on() {
        let mut n = notice(3);
        assert_eq!(n.act(Action::Confirm(None)), Outcome::Stay); // no cursor yet
        n.act(Action::Move { pane: None, by: 1 });
        assert_eq!(n.act(Action::Confirm(None)), Outcome::Choose(0)); // the first move sits on the first choice
        let mut n = notice(3);
        n.act(Action::Move { pane: None, by: 1 });
        n.act(Action::Move { pane: None, by: 1 });
        assert_eq!(n.act(Action::Confirm(None)), Outcome::Choose(1));
        n.act(Action::End(1));
        n.act(Action::End(1));
        assert_eq!(n.act(Action::Confirm(None)), Outcome::Choose(2)); // the last choice
    }

    #[test]
    fn cancel_closes_without_choosing() {
        let mut n = notice(3);
        assert_eq!(n.act(Action::Cancel(None)), Outcome::Close);
    }

    #[test]
    fn a_tap_chooses_only_a_choice_in_range() {
        let mut n = notice(3);
        assert_eq!(n.tap(0), Outcome::Choose(0)); // the first choice
        let mut n = notice(3);
        assert_eq!(n.tap(2), Outcome::Choose(2)); // the last choice
        assert_eq!(n.tap(3), Outcome::Stay); // out of range
        assert_eq!(n.tap(usize::MAX), Outcome::Stay);
    }
}

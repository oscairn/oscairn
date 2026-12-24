// SPDX-License-Identifier: AGPL-3.0-or-later
//! Quick access (issue #21): a Performance of the setlist open called up by its bank and its number in the bank, both from 1.
//! A device's numbered buttons open that slot of the bank shown at a press, and its BANK button makes the next number a
//! bank's, which shows it (opens nothing). Without such buttons the number is typed: the setlist chooser's Go to, or a digit on a
//! computer's keyboard. What it finds opens as a slot chosen on the screen does (`go`): one at a time, the last chosen winning.

use super::*;

const HINT: &str = "Type a slot's number, or a bank's and a slot's, as 2.5.";

/// What was typed: a slot of the bank shown ("5"), or a bank and its slot ("2.5", "2 5", "2-5").
fn address(text: &str) -> Option<(Option<usize>, usize)> {
    let numbers = text.split(['.', ' ', '-']).filter(|n| !n.is_empty()).map(|n| n.parse().ok()).collect::<Option<Vec<usize>>>()?;
    match numbers[..] {
        [slot] => Some((None, slot)),
        [bank, slot] => Some((Some(bank), slot)),
        _ => None,
    }
}

impl Screen {
    /// A slot's number in its bank, from 1: what the screen shows and what calls it up.
    pub(super) fn number(&self, index: usize) -> usize {
        self.setlist.as_ref().and_then(|s| Some(index - s.first(s.find(index)?.0))).unwrap_or(index) + 1
    }

    /// BANK was pressed: the next number is a bank's.
    pub fn bank_waits(&self) -> bool {
        self.bank_next
    }

    /// The device's BANK button: the next number is a bank's; pressed again, a slot's as before.
    pub fn bank_button(&mut self) {
        if self.editing || self.panel_open() {
            return; // no sound changes while editing, as Previous and Next
        }
        self.bank_next = !self.bank_next;
        self.say(if self.bank_next { "Bank: press its number." } else { "Bank canceled." });
    }

    /// One of the device's numbered buttons, from 1.
    pub fn number_button(&mut self, n: usize) {
        if self.editing || self.panel_open() {
            return;
        }
        if !std::mem::take(&mut self.bank_next) {
            return self.recall(None, n);
        }
        match self.setlist.as_ref().map(|s| s.pages.len()) {
            None => self.say("No setlist is open."),
            Some(banks) if n > banks => self.say(format!("There is no bank {n}.")),
            Some(_) => {
                self.show_bank(n - 1);
                self.show();
                let name = self.setlist.as_ref().map(|s| bank_name(s, n - 1)).unwrap_or_default();
                self.say(format!("{name}: press a slot's number."));
            }
        }
    }

    /// Asks for the number, `typed` of it already.
    pub fn ask_number(&mut self, typed: &str) {
        if !self.editing && !self.panel_open() && self.setlist.is_some() {
            self.ask(manage::Ask::Number, "Go to slot, or bank.slot", typed);
        }
    }

    /// The text asked for is a number: the on-screen keyboard opens on its digits.
    pub fn asks_number(&self) -> bool {
        self.asked == Some(manage::Ask::Number)
    }

    pub(super) fn number_entered(&mut self, text: &str) {
        match address(text) {
            Some((bank, slot)) => self.recall(bank, slot),
            None => self.say(HINT),
        }
    }

    /// Opens the slot `slot` of `bank` (none: the bank shown), both from 1; one that is not there, or empty, is said.
    fn recall(&mut self, bank: Option<usize>, slot: usize) {
        self.bank_next = false;
        let Some(s) = self.setlist.as_ref() else { return self.say("No setlist is open.") };
        let bank = bank.unwrap_or(self.page + 1);
        let Some(page) = bank.checked_sub(1).filter(|p| *p < s.pages.len()) else { return self.say(format!("There is no bank {bank}.")) };
        match slot.checked_sub(1).and_then(|i| Some((i, s.pages[page].slots.get(i)?))) {
            Some((i, found)) if !found.empty => self.go(s.first(page) + i),
            _ => self.say(format!("{} has nothing at {slot}.", bank_name(s, page))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_a_slot_or_a_bank_and_a_slot() {
        assert_eq!(address("5"), Some((None, 5)));
        for text in ["2.15", "2 15", "2-15", "02.015", " 2 . 15 "] {
            assert_eq!(address(text), Some((Some(2), 15)), "{text:?}");
        }
        for text in ["", ".", "1.2.3", "2.b", "Song", "99999999999999999999999"] {
            assert_eq!(address(text), None, "{text:?}");
        }
    }
}

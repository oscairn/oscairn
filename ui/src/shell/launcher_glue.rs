// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell's glue for the launcher (RFC 0030 step 2; docs/rust-ui.md, "The launcher"): the app that answers
//! `oscairn.home`, started through the apps' host like any other, describes the cards Home shows and the shell draws them.
//! The request is held by the launcher until its cards change, so nothing is asked at rest. While it does not answer
//! (it was killed, it hung, there is no memory for it) Home is the shell's own plain list of the apps, and it is asked
//! again every few seconds Home shows. Playing never waits on it: the sound is the engine's.

use super::*;
use crate::apps::{Answerer, Manifest, Registry, HOME, LAUNCHER};
use crate::cards::{self, OPEN_APP};
use crate::{CardAction, CardData};

/// How long a launcher that failed is left before it is asked again. The host starts one that keeps crashing at most three
/// times a minute.
const AGAIN: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(5) };
/// The most an app's request holds (docs/control-protocol.md, "Apps").
const MAX_ARGUMENT: usize = 16 * 1024;

#[derive(Default)]
pub(super) struct Launcher {
    app: Option<Manifest>,
    /// The engine is there: without it no app can be started.
    engine: bool,
    /// The token of the request out for the cards, and of the last action sent.
    out: Option<u64>,
    acting: Option<u64>,
    /// The revision of the cards shown, 0 for none.
    seen: u64,
    /// When it last failed; None while it answers.
    failed: Option<Instant>,
    /// The cards as the window has them, and the cursor on them.
    drawn: (Vec<cards::Card>, Option<usize>),
}

/// The launcher's answer: the cards' revision and the cards. None: it is not one.
fn answer(text: &str) -> Option<(u64, Vec<cards::Card>)> {
    let doc: Value = serde_json::from_str(text).ok()?;
    Some((doc["revision"].as_u64().filter(|r| *r > 0)?, cards::read(doc["cards"].as_array().map(|_| &doc["cards"])?)))
}

/// The app in `registry` that is Home's launcher: the one chosen, or Oscairn's own while none is.
pub(super) fn launcher_of(registry: &Registry) -> Option<Manifest> {
    let id = match registry.answerer(HOME) {
        Answerer::None => return None,
        Answerer::One(o) => o.app,
        Answerer::Choose(all) => all.iter().find(|o| o.app == LAUNCHER).or(all.first())?.app.clone(),
    };
    registry.app(&id).cloned()
}

impl App {
    /// The apps were read again: the launcher among them, and the cards of the others, which it is told.
    pub(super) fn set_launcher(&mut self, app: Option<Manifest>) {
        let l = &mut self.launcher;
        l.out = None; // one still out is canceled by the next, which tells the apps' cards as they are now
        if l.app != app {
            l.app = app;
            l.failed = None;
            l.seen = 0;
            self.home.plain = false;
            self.show_cards(vec![]);
        }
        self.ask_launcher();
    }

    /// The engine came or went. The apps stop with it, and Home is the tiles alone until it is back.
    pub(super) fn launcher_engine(&mut self, there: bool) {
        self.launcher = Launcher { app: self.launcher.app.take(), engine: there, drawn: std::mem::take(&mut self.launcher.drawn), ..Default::default() };
        self.home.plain = false;
        self.show_cards(vec![]);
        self.ask_launcher();
    }

    /// Home shows again, or goes: shown, the launcher is asked anew, which has it read the Performance again.
    pub(super) fn home_again(&mut self) {
        if self.screen == Screen::Home {
            self.launcher.out = None;
            self.ask_launcher();
        }
    }

    /// Asks for the cards that come after those shown, while Home shows and nothing is asked already.
    pub(super) fn ask_launcher(&mut self) {
        let l = &self.launcher;
        if self.id != 0 || self.screen != Screen::Home || !l.engine || l.out.is_some() || l.failed.is_some_and(|t| t.elapsed() < AGAIN) {
            return;
        }
        let Some(app) = l.app.clone() else { return };
        let mut cards: Vec<Value> = self.installed.cards().map(cards::Card::json).collect();
        let mut argument = json!({"seen": l.seen, "cards": cards}).to_string();
        while argument.len() > MAX_ARGUMENT && cards.pop().is_some() {
            argument = json!({"seen": l.seen, "cards": cards}).to_string();
        }
        let token = self.installed.token();
        self.launcher.out = Some(token);
        self.ask_app(app, HOME, &argument, token);
    }

    /// An answer that is the launcher's or a card action's; false when it is neither.
    pub(super) fn launcher_answered(&mut self, token: u64, result: &Result<String, String>) -> bool {
        if self.launcher.acting == Some(token) {
            self.launcher.acting = None;
            if let Err(why) = result {
                self.say(why);
            }
            return true;
        }
        if self.launcher.out != Some(token) {
            return false;
        }
        self.launcher.out = None;
        match result.as_deref().ok().and_then(answer) {
            Some((revision, cards)) => {
                self.launcher.failed = None;
                self.launcher.seen = revision;
                self.home.plain = false;
                self.show_cards(cards);
                self.ask_launcher();
            }
            None => {
                // Empty: the engine canceled the request, as the launcher's connection closed.
                self.launcher.failed = Some(Instant::now());
                self.launcher.seen = 0;
                self.home.plain = true;
                self.show_cards(vec![]);
            }
        }
        true
    }

    fn show_cards(&mut self, cards: Vec<cards::Card>) {
        self.home.set_cards(cards, self.home.card_room);
        self.show_home();
    }

    /// Whether `app` is the launcher, which is never asked about: without memory for it Home is the plain list.
    pub(super) fn is_launcher(&self, app: &str) -> bool {
        self.launcher.app.as_ref().is_some_and(|l| l.id == app)
    }

    /// The cards into the window, each time they or the cursor on them changed.
    pub(super) fn draw_cards(&mut self, ui: &Shell) {
        let room = ui.get_home_card_room().max(1) as usize;
        if room != self.home.card_room {
            let cards = std::mem::take(&mut self.home.cards);
            self.home.set_cards(cards, room);
        }
        let now = (self.home.shown_cards().to_vec(), self.home.card_at);
        if self.launcher.drawn == now {
            return;
        }
        let mut first = 0;
        let data: Vec<CardData> = now
            .0
            .iter()
            .map(|c| {
                let at = first;
                first += c.actions.len();
                let actions: Vec<CardAction> = c.actions.iter().enumerate().map(|(i, a)| CardAction { label: a.label.as_str().into(), enabled: a.enabled, cursor: now.1 == Some(at + i) }).collect();
                CardData { title: c.title.as_str().into(), state: c.state().into(), actions: slint::ModelRc::new(VecModel::from(actions)), first: at as i32 }
            })
            .collect();
        ui.global::<HomeState>().set_cards(slint::ModelRc::new(VecModel::from(data)));
        self.launcher.drawn = now;
    }

    /// A card's action pressed: an app opened, or the action sent to the app whose card it is (the launcher's own: to it).
    pub(super) fn card_act(&mut self, n: usize) {
        let Some((card, act)) = self.home.card_action(n).filter(|(_, a)| a.enabled).map(|(c, a)| (c.app.clone(), a.clone())) else { return };
        if act.action == OPEN_APP {
            return match self.home.tiles.iter().find(|t| t.id == act.argument).cloned() {
                Some(app) => self.open(app),
                None => self.say("That app is not installed"),
            };
        }
        // An app's card reaches that app only, and only for what its manifest offers: whoever wrote the card.
        let app = if card.is_empty() { self.launcher.app.clone() } else { self.installed.offering(&card, &act.action) };
        let Some(app) = app else { return self.say("The app does not offer that") };
        let token = self.installed.token();
        self.launcher.acting = Some(token);
        self.ask_app(app, &act.action, &act.argument, token);
    }
}

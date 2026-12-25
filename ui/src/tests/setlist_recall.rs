// SPDX-License-Identifier: AGPL-3.0-or-later
//! Quick access (issue #21): a slot opened by its number in the bank, by the device's numbered buttons and BANK (the engine's
//! `number:N` and `bank` totals) and by typing it.

use super::setlist_bar::{asks_nothing, on_setlist, on_setlist_doc, playing, quiet, shown};
use super::*;

/// Presses as the engine counts them: every total so far, sent after each press.
struct Panel(serde_json::Map<String, serde_json::Value>);

impl Panel {
    fn new(f: &mut Fixture) -> Panel {
        f.navigation(json!({})); // the baseline
        Panel(Default::default())
    }

    fn press(&mut self, f: &mut Fixture, key: &str) {
        let total = self.0.get(key).and_then(|v| v.as_i64()).unwrap_or(0) + 1;
        self.0.insert(key.into(), json!(total));
        f.navigation(json!(self.0.clone()));
    }
}

fn notice(f: &Fixture) -> String {
    f.screen.ui.global::<Bar>().get_notice().to_string()
}

/// The next request is the load of `id`; it is answered, and what follows it.
fn opens(f: &mut Fixture, id: &str) {
    let load = f.engine.request();
    assert_eq!((load["method"].as_str(), load["params"]["id"].as_str()), (Some("library.load"), Some(id)), "{load}");
    f.reply(&load, json!({"result": {}}));
    quiet(f);
}


#[test]
fn a_numbered_button_opens_that_slot_of_the_bank_shown() {
    let mut f = on_setlist("recall-number", 1, "grid", 3, 12);
    let mut panel = Panel::new(&mut f);
    panel.press(&mut f, "number:5");
    opens(&mut f, "p4");
    assert_eq!((shown(&f), playing(&f)), ((1, 1), vec![5]), "the number on the slot is the button's");
    // BANK, 3: that bank shows and nothing opens. Then 2: its second slot, not the setlist's.
    panel.press(&mut f, "bank");
    assert_eq!(notice(&f), "Bank: press its number.");
    panel.press(&mut f, "number:3");
    asks_nothing(&mut f, "choosing a bank");
    assert_eq!((shown(&f), notice(&f).as_str()), ((3, 1), "Set 3: press a slot's number."));
    panel.press(&mut f, "number:2");
    opens(&mut f, "p25");
    assert_eq!((shown(&f), playing(&f)), ((3, 1), vec![2]));
    // BANK twice: the number is a slot's again.
    panel.press(&mut f, "bank");
    panel.press(&mut f, "bank");
    panel.press(&mut f, "number:1");
    opens(&mut f, "p24");
}

#[test]
fn a_number_with_nothing_to_open_says_so_and_changes_nothing() {
    let slot = |id: &str| json!({"id": id, "name": "A song", "color": "", "label": ""});
    let doc = json!({"format": "oscairn.setlist", "version": 2, "info": {"id": "recall-none-1", "name": "Night 1"}, "display": {"mode": "list", "columns": 4, "rows": 3},
        "pages": [{"name": "Set 1", "slots": [slot("p0"), null, slot(""), slot("gone")]}, {"name": "", "slots": []}]});
    let mut f = on_setlist_doc("recall-none", 1, doc);
    let mut panel = Panel::new(&mut f);
    for (n, says) in [(2, "Set 1 has nothing at 2."), (9, "Set 1 has nothing at 9."), (3, "A song is a placeholder: it has no Performance.")] {
        panel.press(&mut f, &format!("number:{n}"));
        assert_eq!(notice(&f), says);
    }
    panel.press(&mut f, "bank");
    panel.press(&mut f, "number:7");
    assert_eq!((notice(&f).as_str(), shown(&f)), ("There is no bank 7.", (1, 1)));
    asks_nothing(&mut f, "numbers with nothing to open");
    // The wrong bank did not leave the next number a bank's.
    panel.press(&mut f, "number:1");
    opens(&mut f, "p0");
}

// Pressed fast, one opens at a time and only the last chosen follows, as with slots tapped: the engine is never asked for two.
#[test]
fn numbers_pressed_while_one_opens_wait_and_the_last_wins() {
    let mut f = on_setlist("recall-fast", 1, "grid", 2, 12);
    let mut panel = Panel::new(&mut f);
    panel.press(&mut f, "number:1");
    let first = f.engine.request();
    assert_eq!(first["params"]["id"], "p0");
    panel.press(&mut f, "number:2");
    panel.press(&mut f, "number:3");
    asks_nothing(&mut f, "a number while one opens");
    f.reply(&first, json!({"result": {}}));
    opens(&mut f, "p2");
}

// From another app: the slot opens and the app stays, unless the Performance has unsaved edits, which it would lose.
#[test]
fn a_number_works_from_another_app_and_keeps_unsaved_edits() {
    let mut f = on_setlist("recall-away", 1, "grid", 2, 12);
    let mut panel = Panel::new(&mut f);
    shell::goto(shell::Screen::Parts);
    quiet(&mut f);
    let screen = f.screen.ui.get_screen();
    for unsaved in [true, false] {
        panel.press(&mut f, "bank");
        panel.press(&mut f, "number:2"); // shows a bank: nothing to lose, nothing asked
        asks_nothing(&mut f, "choosing a bank");
        assert_eq!(notice(&f), "Bank 2: press a slot's number.");
        panel.press(&mut f, "number:4");
        let check = f.engine.request();
        assert_eq!(check["method"], "performance.info");
        f.reply(&check, json!({"result": {"id": "p1", "name": "Edited", "unsaved": unsaved}}));
        if unsaved {
            asks_nothing(&mut f, "a number over unsaved edits");
            assert!(notice(&f).starts_with("Unsaved changes"), "{}", notice(&f));
        } else {
            opens(&mut f, "p15");
        }
        assert_eq!(f.screen.ui.get_screen(), screen, "the app shown stays");
    }
}

// Neither under something that takes what is pressed, nor in the setlist's editor, where no sound changes.
#[test]
fn numbers_do_nothing_under_a_menu_or_while_editing() {
    let mut f = on_setlist("recall-covered", 1, "grid", 2, 12);
    let mut panel = Panel::new(&mut f);
    f.screen.ui.global::<SetlistState>().invoke_tapped_stop(1); // the banks' dropdown
    panel.press(&mut f, "number:2");
    asks_nothing(&mut f, "a number under a menu");
    shell::act(Action::Cancel(None));
    super::setlist_manage::bar_press(&mut f, "Edit");
    panel.press(&mut f, "number:2");
    panel.press(&mut f, "bank");
    asks_nothing(&mut f, "a number in the editor");
    super::setlist_manage::bar_press(&mut f, "Edit");
    panel.press(&mut f, "number:2");
    opens(&mut f, "p1");
}

// No numbered buttons: a digit typed on the Setlist or Play starts the number, Return opens it.
#[test]
fn a_typed_bank_and_number_opens_the_slot() {
    let mut f = on_setlist("recall-typed", 1, "grid", 3, 12);
    shell::set_text_on_screen(false);
    let keys = |f: &Fixture| f.screen.ui.global::<crate::KeyboardState>().get_open();
    let done = slint::SharedString::from(slint::platform::Key::Return);
    for (at, text, id) in [(1, "2.11", "p22"), (3, "3", "p14")] {
        if at == 3 {
            shell::goto(shell::Screen::Play);
            quiet(&mut f);
        }
        for c in text.chars() {
            assert!(shell::key(&c.to_string()));
            assert!(keys(&f), "the number is asked for");
        }
        asks_nothing(&mut f, "typing a number");
        shell::key(&done);
        assert!(!keys(&f));
        opens(&mut f, id);
        assert_eq!(f.screen.ui.get_screen(), at);
    }
    // Not a number: said, nothing opens. Escape: nothing.
    shell::key("1");
    shell::key("x");
    shell::key(&done);
    assert!(notice(&f).starts_with("Type a slot's number"), "{}", notice(&f));
    shell::key("1");
    shell::key(&slint::SharedString::from(slint::platform::Key::Escape));
    assert!(!keys(&f));
    asks_nothing(&mut f, "no number");
}

// The setlist chooser's Go to, by panel moves and presses alone: the keyboard opens on its digits, the cursor on 1.
#[test]
fn go_to_opens_a_slot_without_touch() {
    let mut f = on_setlist("recall-goto", 1, "grid", 3, 12);
    shell::set_text_on_screen(true);
    let mut panel = Panel::new(&mut f);
    f.screen.ui.global::<SetlistState>().invoke_tapped_stop(0);
    f.screen.frame();
    assert!(super::setlist_manage::panel(&f).get_open());
    for key in ["bank", "number:3"] {
        panel.press(&mut f, key);
    }
    asks_nothing(&mut f, "a numbered button under the setlist chooser");
    shell::key("1");
    assert!(!f.screen.ui.global::<crate::KeyboardState>().get_open(), "a digit under the setlist chooser");
    super::setlist_manage::chooser(&mut f, "Go to...");
    assert!(!super::setlist_manage::panel(&f).get_open(), "the chooser closed");
    let label = |f: &Fixture| f.screen.ui.global::<crate::KeyboardState>().get_keys().iter().find(|k| k.cursor).map(|k| k.label.to_string());
    assert_eq!(label(&f).as_deref(), Some("1"));
    shell::act(Action::Move { pane: None, by: 1 });
    assert_eq!(label(&f).as_deref(), Some("2"));
    shell::act(Action::Confirm(None));
    shell::act(Action::End(1)); // Done
    shell::act(Action::Confirm(None));
    opens(&mut f, "p1");
}

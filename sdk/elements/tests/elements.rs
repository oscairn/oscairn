//! The elements drawn and operated in a window with no display: pointer and keys reach `Params`, the theme's tokens
//! reach the pixels, and the knob's geometry is the spec's (docs/elements.md).
mod common;

use common::{draw, in_565, window, W};
use oscairn_elements::{ParamSlot, Ui};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};
use std::cell::RefCell;
use std::rc::Rc;

slint::slint! {
    import { Knob, Fader, Toggle, Selector, Button, Tokens, Params } from "slint/elements.slint";
    export { Tokens, Params }
    export component Test inherits Window {
        background: Tokens.background;
        Knob { x: 0px; y: 0px; width: 120px; height: 200px; param: 0; }
        Fader { x: 140px; y: 0px; width: 60px; height: 200px; param: 0; }
        Toggle { x: 220px; y: 0px; width: 120px; height: 44px; param: 1; }
        Selector { x: 220px; y: 60px; width: 120px; height: 44px; param: 2; }
        Button { x: 220px; y: 120px; width: 120px; height: 44px; text: ""; }
    }
}
oscairn_elements::bind!(Test);

#[derive(Debug, PartialEq)]
enum Call {
    Set(i32, f32),
    Gesture(i32, bool),
}

fn slot(value: f32, steps: i32) -> ParamSlot {
    ParamSlot { name: String::new(), value, text: String::new(), steps, known: true }
}

/// The test window with gain at `knob`, a switch off and a choice of three at its last; what reaches `Params`.
fn open(knob: f32) -> (Test, Rc<RefCell<Vec<Call>>>) {
    let ui = Test::new().unwrap();
    ui.set_slots(&[slot(knob, 0), slot(0., 1), slot(1., 2)]);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let c = calls.clone();
    ui.on_set(Box::new(move |i, v| c.borrow_mut().push(Call::Set(i, v))));
    let c = calls.clone();
    ui.on_gesture(Box::new(move |i, b| c.borrow_mut().push(Call::Gesture(i, b))));
    ui.show().unwrap();
    (ui, calls)
}

fn at(x: f32, y: f32) -> LogicalPosition {
    LogicalPosition::new(x, y)
}

fn press(x: f32, y: f32) {
    let w = window();
    w.dispatch_event(WindowEvent::PointerMoved { position: at(x, y) });
    w.dispatch_event(WindowEvent::PointerPressed { position: at(x, y), button: PointerEventButton::Left });
}

fn release(x: f32, y: f32) {
    window().dispatch_event(WindowEvent::PointerReleased { position: at(x, y), button: PointerEventButton::Left });
}

fn click(x: f32, y: f32) {
    press(x, y);
    release(x, y);
}

fn key(k: Key) {
    let w = window();
    w.dispatch_event(WindowEvent::KeyPressed { text: k.into() });
    w.dispatch_event(WindowEvent::KeyReleased { text: k.into() });
}

fn sets(calls: &RefCell<Vec<Call>>) -> Vec<(i32, f32)> {
    calls.borrow().iter().filter_map(|c| if let Call::Set(i, v) = c { Some((*i, (v * 1000.).round() / 1000.)) } else { None }).collect()
}

#[test]
fn a_knob_drag_is_one_gesture_and_its_keys_step() {
    common::on_ui(|| {
        let (ui, calls) = open(0.5);
        press(60., 100.);
        window().dispatch_event(WindowEvent::PointerMoved { position: at(60., 25.) }); // half a drag's sweep up
        release(60., 25.);
        assert_eq!(calls.borrow()[0], Call::Gesture(0, true));
        assert_eq!(calls.borrow().last(), Some(&Call::Gesture(0, false)));
        assert_eq!(sets(&calls), [(0, 1.)]);
        calls.borrow_mut().clear();
        // The press gave the knob the focus: the keys step the value (a hundredth, a tenth) and go to its ends.
        for k in [Key::UpArrow, Key::LeftArrow, Key::PageUp, Key::End, Key::Home] {
            key(k);
        }
        assert_eq!(sets(&calls), [(0, 0.51), (0, 0.49), (0, 0.6), (0, 1.), (0, 0.)]);
        drop(ui);
    });
}

#[test]
fn a_fader_takes_the_value_under_the_press() {
    common::on_ui(|| {
        let (_ui, calls) = open(0.5);
        click(170., 300.); // below the fader: nothing
        assert!(calls.borrow().is_empty());
        press(170., 100.); // the lane's middle
        let w = window();
        w.dispatch_event(WindowEvent::PointerMoved { position: at(170., 0.) }); // past its top: the maximum
        w.dispatch_event(WindowEvent::PointerMoved { position: at(170., 319.) }); // past its bottom: the minimum
        release(170., 319.);
        let set = sets(&calls);
        assert_eq!(calls.borrow()[0], Call::Gesture(0, true));
        assert_eq!(calls.borrow().last(), Some(&Call::Gesture(0, false)));
        assert!(set.len() == 3 && (set[0].1 - 0.5).abs() < 0.1 && set[1].1 == 1. && set[2].1 == 0., "{set:?}");
    });
}

#[test]
fn a_toggle_and_a_selector_take_their_next_value() {
    common::on_ui(|| {
        let (ui, calls) = open(0.5);
        click(280., 22.); // the switch, off: on
        click(280., 82.); // the choice, at its last of three: round to the first
        key(Key::LeftArrow); // the choice has the focus: back from the last
        key(Key::Return);
        ui.set_slot(2, &slot(0., 2));
        key(Key::LeftArrow); // back from the first: round to the last
        assert_eq!(sets(&calls), [(1, 1.), (2, 0.), (2, 0.5), (2, 0.), (2, 1.)]);
    });
}

/// The centroid of the pixels in the knob's box that have the text color: its thumb, as the knob draws no text here.
fn thumb(pixels: &[u32], text: u32) -> (f32, f32) {
    let (mut n, mut sx, mut sy) = (0., 0., 0.);
    for y in 0..200 {
        for x in 0..120 {
            if pixels[y * W as usize + x] == in_565(text) {
                n += 1.;
                sx += x as f32;
                sy += y as f32;
            }
        }
    }
    assert!(n > 20., "no thumb drawn");
    (sx / n, sy / n)
}

#[test]
fn the_knob_sweeps_as_the_spec_says() {
    common::on_ui(|| {
        let (ui, _) = open(0.);
        let text = 0xF6F8FA;
        let low = thumb(&draw(), text);
        ui.set_slot(0, &slot(0.5, 0));
        let half = thumb(&draw(), text);
        ui.set_slot(0, &slot(1., 0));
        let high = thumb(&draw(), text);
        // Over the top at one half, the ends mirrored about the middle and below it (reference::point).
        assert!((half.0 - 59.5).abs() < 1.5, "{half:?}");
        assert!((low.0 + high.0 - 119.).abs() < 2., "{low:?} {high:?}");
        assert!(low.0 < 40. && low.1 > half.1 + 40. && (low.1 - high.1).abs() < 1.5, "{low:?} {half:?} {high:?}");
    });
}

#[test]
fn a_theme_change_redraws_in_its_colors() {
    common::on_ui(|| {
        let (ui, _) = open(0.5);
        ui.set_slot(1, &slot(1., 1)); // the switch on: the accent
        let before = draw();
        let px = |p: &[u32]| p[22 * W as usize + 230];
        assert_eq!(px(&before), in_565(0xFF9A45));
        let tokens = oscairn_elements::tokens::Tokens { accent: 0x3060F0, focus: 0x00FF00, ..Default::default() };
        ui.set_tokens(&tokens);
        let after = draw();
        assert_eq!(px(&after), in_565(0x3060F0));
        assert!(!after.contains(&in_565(0x00FF00)), "a focus ring with nothing focused");
        click(280., 82.); // the selector takes the focus
        assert!(draw().contains(&in_565(0x00FF00)), "no focus ring on the focused selector");
    });
}

#[test]
fn a_press_shows_the_themes_feedback() {
    common::on_ui(|| {
        let (ui, _) = open(0.5);
        let px = |p: &[u32]| p[142 * W as usize + 240];
        // Hovered first: a press also hovers, and the hover must not pass for the press feedback.
        window().dispatch_event(WindowEvent::PointerMoved { position: at(280., 142.) });
        let hovered = px(&draw());
        press(280., 142.);
        let pressed = px(&draw());
        release(280., 142.);
        assert_ne!(hovered, pressed, "the overlay");
        ui.global::<Tokens>().set_press_feedback(PressFeedback::None);
        press(280., 142.);
        assert_eq!(px(&draw()), hovered, "no feedback");
        release(280., 142.);
    });
}

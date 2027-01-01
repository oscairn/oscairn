//! End-to-end input contract test (RFC 0048 step 6, #396): operates a real Slint UI built from
//! `sdk/elements` (Knob, Fader, Toggle, Selector, Button, TabBar) purely by hardware encoder, dial,
//! and button events with NO pointer events at all. Verifies focus rings in rendered pixels,
//! parameter edits with gestures, button/tab activation, blur on short Back, and view toggle to
//! the generated editor on Back long-press.
mod common;

use common::{draw, in_565, H, W};
use oscairn_elements::focus::{FocusAction, FocusCall, FocusMap, FocusTarget, TargetKind};
use oscairn_elements::{ParamSlot, Ui};
use serde_json::{json, Value};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;

slint::slint! {
    import { Knob, Fader, Toggle, Selector, Button, TabBar, Tokens, Params, Focus } from "slint/elements.slint";
    export { Tokens, Params, Focus }
    export component HardwareUi inherits Window {
        in-out property <int> active-tab: 0;
        background: Tokens.background;
        Knob { x: 10px; y: 10px; width: 100px; height: 180px; param: 0; focus-id: "cutoff"; }
        Fader { x: 130px; y: 10px; width: 60px; height: 180px; param: 1; focus-id: "level"; }
        Toggle { x: 220px; y: 10px; width: 120px; height: 44px; param: 2; focus-id: "bypass"; }
        Selector { x: 220px; y: 70px; width: 120px; height: 44px; param: 3; focus-id: "wave"; }
        Button { x: 220px; y: 130px; width: 120px; height: 44px; text: "Rand"; focus-id: "randomize"; }
        TabBar { x: 10px; y: 220px; width: 330px; height: 44px; tabs: ["Main", "Mod"]; current <=> root.active-tab; focus-id: "tabs"; }
    }
}
oscairn_elements::bind!(HardwareUi, Focus);

#[derive(Debug, PartialEq)]
enum EventLog {
    Gesture(usize, bool),
    Set(usize, i32), // normalized value * 1000 rounded
    Activated(String),
}

/// Minimal shell-side focus state machine matching `ui/src/focus.rs`'s wire protocol:
/// parses the module's JSON focus map and emits `focus`, `activate`, `adjust`, `blur` JSON calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HardwareInput {
    Move(i32),
    Arrow { dx: i32, dy: i32 },
    Section(i32),
    Turn(i32),
    Confirm,
    Cancel,
    BackHeld,
}

#[derive(Debug, PartialEq, Eq)]
enum ShellOut {
    Call(String),
    Back,
    Generated,
    Nothing,
}

struct ShellTarget {
    id: String,
    kind: String,
    at: (i64, i64),
    section: Option<String>,
}

struct ShellFocus {
    targets: Vec<ShellTarget>,
    at: Option<usize>,
}

impl ShellFocus {
    fn from_json(json: &str) -> Self {
        let v: Value = serde_json::from_str(json).expect("valid focus map JSON");
        let list = v["targets"].as_array().expect("targets array");
        let targets = list
            .iter()
            .map(|t| {
                let id = t["id"].as_str().expect("id").to_owned();
                let kind = t["kind"].as_str().expect("kind").to_owned();
                if kind == "value" {
                    assert!(t["param"].as_u64().is_some(), "value target requires param");
                    assert!(t["step"].as_f64().is_some_and(|s| s > 0.0), "value target requires step > 0");
                }
                let at = t["at"].as_array().expect("at");
                let x = at[0].as_i64().expect("x");
                let y = at[1].as_i64().expect("y");
                let section = t.get("section").and_then(Value::as_str).map(str::to_owned);
                ShellTarget { id, kind, at: (x, y), section }
            })
            .collect();
        Self { targets, at: None }
    }

    fn input(&mut self, input: HardwareInput) -> ShellOut {
        if input == HardwareInput::BackHeld {
            self.at = None;
            return ShellOut::Generated;
        }
        let last = self.targets.len() - 1;
        let to = match (input, self.at) {
            (HardwareInput::Cancel, Some(_)) => {
                self.at = None;
                return ShellOut::Call(json!({"call": "blur"}).to_string());
            }
            (HardwareInput::Cancel, None) => return ShellOut::Back,
            (HardwareInput::Confirm, Some(i)) => {
                return ShellOut::Call(json!({"call": "activate", "target": self.targets[i].id}).to_string());
            }
            (HardwareInput::Turn(d), Some(i)) if d != 0 && matches!(self.targets[i].kind.as_str(), "value" | "choice") => {
                return ShellOut::Call(json!({"call": "adjust", "target": self.targets[i].id, "delta": d}).to_string());
            }
            (HardwareInput::Turn(_), _) => return ShellOut::Nothing,
            (HardwareInput::Move(by), None) => {
                if by < 0 {
                    last
                } else {
                    0
                }
            }
            (HardwareInput::Move(by), Some(i)) => (i as i64 + by as i64).clamp(0, last as i64) as usize,
            (HardwareInput::Section(by), Some(i)) => {
                let mut starts = Vec::new();
                for (k, t) in self.targets.iter().enumerate() {
                    if !self.targets[..k].iter().any(|u| u.section == t.section) {
                        starts.push(k);
                    }
                }
                let now = starts.iter().position(|&s| self.targets[s].section == self.targets[i].section).unwrap_or(0);
                starts[(now as i64 + by as i64).clamp(0, starts.len() as i64 - 1) as usize]
            }
            (HardwareInput::Arrow { dx, dy }, Some(i)) => {
                let (x, y) = self.targets[i].at;
                self.targets
                    .iter()
                    .enumerate()
                    .filter(|&(k, _)| k != i)
                    .filter_map(|(k, t)| {
                        let (ax, ay) = (t.at.0 - x, t.at.1 - y);
                        let (ahead, off) = if dx != 0 { (ax * i64::from(dx), ay.abs()) } else { (ay * i64::from(dy), ax.abs()) };
                        (ahead > 0).then_some((ahead + 2 * off, k))
                    })
                    .min()
                    .map_or(i, |(_, k)| k)
            }
            _ => return ShellOut::Nothing,
        };
        if self.at == Some(to) {
            return ShellOut::Nothing;
        }
        self.at = Some(to);
        ShellOut::Call(json!({"call": "focus", "target": self.targets[to].id}).to_string())
    }
}

fn slot(name: &str, value: f32, steps: i32) -> ParamSlot {
    ParamSlot { name: name.into(), value, text: String::new(), steps, known: true }
}

/// Counts pixels of `color` (in 565) inside the rectangle `[x0..x1, y0..y1)`.
fn count_color_in(pixels: &[u32], color: u32, rect: (usize, usize, usize, usize)) -> usize {
    let want = in_565(color);
    let (x0, y0, x1, y1) = rect;
    let mut n = 0;
    for y in y0.min(H as usize)..y1.min(H as usize) {
        for x in x0.min(W as usize)..x1.min(W as usize) {
            if pixels[y * W as usize + x] == want {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn elements_ui_is_fully_operated_by_encoders_and_buttons_with_no_pointer() {
    common::on_ui(|| {
        const FOCUS_COLOR: u32 = 0x00FF00;
        let ui = HardwareUi::new().unwrap();
        let tokens = oscairn_elements::tokens::Tokens { focus: FOCUS_COLOR, ..Default::default() };
        ui.set_tokens(&tokens);

        let slots = Rc::new(RefCell::new(vec![
            slot("Cutoff", 0.5, 0),
            slot("Level", 0.5, 0),
            slot("Bypass", 0.0, 1),
            slot("Wave", 0.0, 2),
        ]));
        ui.set_slots(&slots.borrow());
        ui.show().unwrap();

        let map = FocusMap {
            targets: vec![
                FocusTarget { id: "cutoff".into(), kind: TargetKind::Value { slot: 0, param: 1, step: 0.01 }, at: (60, 100), section: Some("tone".into()) },
                FocusTarget { id: "level".into(), kind: TargetKind::Value { slot: 1, param: 2, step: 0.01 }, at: (160, 100), section: Some("tone".into()) },
                FocusTarget { id: "bypass".into(), kind: TargetKind::Toggle { slot: 2 }, at: (280, 32), section: Some("controls".into()) },
                FocusTarget { id: "wave".into(), kind: TargetKind::Choice { slot: 3 }, at: (280, 92), section: Some("controls".into()) },
                FocusTarget { id: "randomize".into(), kind: TargetKind::Button, at: (280, 152), section: Some("controls".into()) },
                FocusTarget { id: "tabs".into(), kind: TargetKind::Region, at: (175, 242), section: Some("nav".into()) },
            ],
        };

        let mut shell = ShellFocus::from_json(&map.to_json());
        let mut log = Vec::<EventLog>::new();

        // Bounding boxes (with focus-width margin) for each element in the 480x320 test window.
        let rects = [
            ("cutoff", (0, 0, 120, 200)),
            ("level", (120, 0, 200, 200)),
            ("bypass", (210, 0, 350, 62)),
            ("wave", (210, 62, 350, 122)),
            ("randomize", (210, 122, 350, 184)),
            ("tabs", (0, 210, 350, 274)),
        ];
        let assert_ring_only_on = |expected: Option<&str>| {
            let pixels = draw();
            for &(name, rect) in &rects {
                let count = count_color_in(&pixels, FOCUS_COLOR, rect);
                if expected == Some(name) {
                    assert!(count > 20, "expected focus ring pixels on {name}, found {count}");
                } else {
                    assert_eq!(count, 0, "unexpected focus ring pixels on {name} while focused={expected:?}");
                }
            }
        };

        // Helper: feed one hardware input into the shell, wire its JSON call to the module, apply it.
        let mut drive = |input: HardwareInput| -> ShellOut {
            let out = shell.input(input);
            match &out {
                ShellOut::Call(msg) => {
                    let call = FocusCall::parse(msg).expect("shell call parses");
                    let action = map.apply(&call, &slots.borrow());
                    match action {
                        FocusAction::Focused(target) => ui.set_focus(target.as_deref().unwrap_or("")),
                        FocusAction::ParamChange { slot: idx, value } => {
                            log.push(EventLog::Gesture(idx, true));
                            slots.borrow_mut()[idx].value = value;
                            ui.set_slot(idx, &slots.borrow()[idx]);
                            log.push(EventLog::Set(idx, (value * 1000.0).round() as i32));
                            log.push(EventLog::Gesture(idx, false));
                        }
                        FocusAction::Activated(id) => {
                            log.push(EventLog::Activated(id.clone()));
                            if id == "tabs" {
                                ui.set_active_tab((ui.get_active_tab() + 1) % 2);
                            }
                        }
                        FocusAction::Nothing => {}
                    }
                }
                ShellOut::Generated => ui.set_focus(""),
                ShellOut::Back | ShellOut::Nothing => {}
            }
            out
        };

        // Initially blurred: no focus ring anywhere.
        assert_ring_only_on(None);

        // 1. Dial onto Knob ("cutoff"), turn encoder +3 detents.
        drive(HardwareInput::Move(1));
        assert_ring_only_on(Some("cutoff"));
        drive(HardwareInput::Turn(3));

        // 2. Cursor right to Fader ("level"), turn encoder -10 detents.
        drive(HardwareInput::Arrow { dx: 1, dy: 0 });
        assert_ring_only_on(Some("level"));
        drive(HardwareInput::Turn(-10));

        // 3. Page-next to "controls" section -> Toggle ("bypass"), OK twice (off -> on -> off).
        drive(HardwareInput::Section(1));
        assert_ring_only_on(Some("bypass"));
        drive(HardwareInput::Confirm);
        drive(HardwareInput::Confirm);

        // 4. Dial to Selector ("wave"), OK once (0 -> 0.5), encoder +1 (0.5 -> 1.0), +1 (wraps to 0.0).
        drive(HardwareInput::Move(1));
        assert_ring_only_on(Some("wave"));
        drive(HardwareInput::Confirm);
        drive(HardwareInput::Turn(1));
        drive(HardwareInput::Turn(1));

        // 5. Dial to Button ("randomize"), OK activates it.
        drive(HardwareInput::Move(1));
        assert_ring_only_on(Some("randomize"));
        drive(HardwareInput::Confirm);

        // 6. Dial to TabBar ("tabs"), OK switches active tab from 0 to 1.
        drive(HardwareInput::Move(1));
        assert_ring_only_on(Some("tabs"));
        assert_eq!(ui.get_active_tab(), 0);
        drive(HardwareInput::Confirm);
        assert_eq!(ui.get_active_tab(), 1);

        // 7. Short Back drops the focus ring; a second short Back leaves the screen.
        drive(HardwareInput::Cancel);
        assert_ring_only_on(None);
        assert_eq!(drive(HardwareInput::Cancel), ShellOut::Back);

        // 8. Re-focus Knob, then Back long-press opens the generated editor and clears the ring.
        drive(HardwareInput::Move(1));
        assert_ring_only_on(Some("cutoff"));
        assert_eq!(drive(HardwareInput::BackHeld), ShellOut::Generated);
        assert_ring_only_on(None);

        // Verify exact sequence of parameter gestures, values, and button/tab activations.
        assert_eq!(
            log,
            vec![
                EventLog::Gesture(0, true),
                EventLog::Set(0, 530),
                EventLog::Gesture(0, false),
                EventLog::Gesture(1, true),
                EventLog::Set(1, 400),
                EventLog::Gesture(1, false),
                EventLog::Gesture(2, true),
                EventLog::Set(2, 1000),
                EventLog::Gesture(2, false),
                EventLog::Gesture(2, true),
                EventLog::Set(2, 0),
                EventLog::Gesture(2, false),
                EventLog::Gesture(3, true),
                EventLog::Set(3, 500),
                EventLog::Gesture(3, false),
                EventLog::Gesture(3, true),
                EventLog::Set(3, 1000),
                EventLog::Gesture(3, false),
                EventLog::Gesture(3, true),
                EventLog::Set(3, 0),
                EventLog::Gesture(3, false),
                EventLog::Activated("randomize".into()),
                EventLog::Activated("tabs".into()),
            ]
        );
    });
}

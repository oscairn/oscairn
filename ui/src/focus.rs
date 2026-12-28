// SPDX-License-Identifier: AGPL-3.0-or-later
//! The input contract of a plugin's own UI (RFC 0048 "3. Input on devices", #396): the focus map a UI module declares
//! over its UI channel, and the shell's focus handling that turns the panel's buttons, dial and encoders into the three
//! calls the module answers (`focus`, `activate`, `adjust`). The module draws the ring; the shell owns the cursor, so a
//! module that stalls, sends garbage or declares nothing never keeps the person from the way out: Back held (or the view
//! toggle) always opens the generated editor.
//!
//! A focus map, one UI-channel message, at most `MAX_MESSAGE` bytes:
//! `{"targets": [{"id": "cutoff", "kind": "value", "param": 3, "step": 0.01, "at": [120, 40], "section": "filter"}, …]}`
//! `kind` is `value` (with its CLAP parameter id and step), `choice`, `button` or `region`; `at` is the position hint
//! (the target's center, in the mode's logical pixels); `section` (optional) groups targets for page-prev and page-next.
//! Targets are in reading order: the dial and up and down go through them in the order given.

use serde_json::{json, Value};

/// At most this many targets in a map.
pub const MAX_TARGETS: usize = 256;
/// A focus map message's largest size in bytes.
pub const MAX_MESSAGE: usize = 64 << 10;
/// The longest target id or section name, in bytes.
pub const MAX_ID: usize = 64;
/// A position hint's largest coordinate, as a mode's side (core/package's `ui::MAX_SIDE`).
pub const MAX_SIDE: u64 = 16_384;
/// The most steps one `adjust` carries: a fast turn is sent whole, a hostile count is not.
pub const MAX_ADJUST: i32 = 64;

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// A parameter: an encoder turn steps it by `step` (in the parameter's plain units) per detent.
    Value {
        param: u32,
        step: f64,
    },
    Choice,
    Button,
    Region,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub id: String,
    pub kind: Kind,
    pub at: (u32, u32),
    pub section: Option<String>,
}

/// A UI module's focus map: its targets in reading order, ids unique.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FocusMap(pub Vec<Target>);

/// The same rule as a package's plain ids: letters, digits, `.`, `-`, `_`, starting with a letter or digit.
fn plain(id: &str) -> bool {
    let b = id.as_bytes();
    matches!(b.first(), Some(c) if c.is_ascii_alphanumeric())
        && b.len() <= MAX_ID
        && b.iter().all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

impl FocusMap {
    /// Reads a focus map message; refuses (never panics on) anything the format does not allow.
    pub fn parse(message: &[u8]) -> Result<FocusMap, String> {
        if message.len() > MAX_MESSAGE {
            return Err(format!("a focus map is at most {MAX_MESSAGE} bytes"));
        }
        let v: Value = serde_json::from_slice(message).map_err(|e| format!("a focus map is not JSON: {e}"))?;
        let o = v.as_object().filter(|o| o.len() == 1).ok_or("a focus map is an object with only `targets`")?;
        let list = o.get("targets").and_then(Value::as_array).ok_or("a focus map's `targets` is a list")?;
        if list.len() > MAX_TARGETS {
            return Err(format!("a focus map has at most {MAX_TARGETS} targets"));
        }
        let mut map = FocusMap(Vec::with_capacity(list.len()));
        for t in list {
            let t = t.as_object().ok_or("a target is an object")?;
            let kind = t.get("kind").and_then(Value::as_str);
            let allowed: &[&str] = match kind {
                Some("value") => &["id", "kind", "at", "section", "param", "step"],
                Some("choice" | "button" | "region") => &["id", "kind", "at", "section"],
                _ => return Err("a target's `kind` is value, choice, button or region".into()),
            };
            if let Some(k) = t.keys().find(|k| !allowed.contains(&k.as_str())) {
                return Err(format!("a target has a field the format does not have: {k}"));
            }
            let id = t.get("id").and_then(Value::as_str).filter(|id| plain(id)).ok_or("a target's `id` is a plain id of at most 64 bytes")?;
            if map.find(id).is_some() {
                return Err(format!("two targets are named {id}"));
            }
            let at = match t.get("at").and_then(Value::as_array).map(Vec::as_slice) {
                Some([x, y]) => (x.as_u64().filter(|x| *x <= MAX_SIDE), y.as_u64().filter(|y| *y <= MAX_SIDE)),
                _ => (None, None),
            };
            let (Some(x), Some(y)) = at else {
                return Err(format!("{id}: `at` is [x, y], each 0 to {MAX_SIDE}"));
            };
            let section = match t.get("section") {
                None => None,
                Some(s) => Some(s.as_str().filter(|s| plain(s)).ok_or_else(|| format!("{id}: `section` is a plain id"))?.to_owned()),
            };
            let kind = match kind {
                Some("value") => {
                    let param = t
                        .get("param")
                        .and_then(Value::as_u64)
                        .and_then(|p| u32::try_from(p).ok())
                        .ok_or_else(|| format!("{id}: `param` is a CLAP parameter id"))?;
                    let step = t
                        .get("step")
                        .and_then(Value::as_f64)
                        .filter(|s| s.is_finite() && *s > 0.0)
                        .ok_or_else(|| format!("{id}: `step` is a number above 0"))?;
                    Kind::Value { param, step }
                }
                Some("choice") => Kind::Choice,
                Some("button") => Kind::Button,
                _ => Kind::Region,
            };
            map.0.push(Target { id: id.to_owned(), kind, at: (x as u32, y as u32), section });
        }
        Ok(map)
    }

    pub fn find(&self, id: &str) -> Option<usize> {
        self.0.iter().position(|t| t.id == id)
    }
}

/// What the panel did, as the shell hands it to the focus handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// The dial, or up and down: the next (positive) or previous target in reading order.
    Move(i32),
    /// Cursor buttons: the nearest target that way, by the position hints.
    Arrow { dx: i32, dy: i32 },
    /// Page-next and page-prev: the first target of the next or previous section.
    Section(i32),
    /// The first (-1) or last (1) target.
    End(i32),
    /// OK, or a press of an encoder.
    Confirm,
    /// Back, a short press: drops the cursor; with none, leaves the screen.
    Cancel,
    /// An encoder's turn, or INC and DEC, in detents: adjusts the focused value or choice.
    Turn(i32),
    /// Back held, or the view toggle: the generated editor, always.
    BackHeld,
}

/// What the focus handling does about an input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    Nothing,
    /// Calls for the module, sent on its UI channel (`message`).
    Focus(String),
    Activate(String),
    Adjust(String, i32),
    /// The cursor is gone: the module drops its ring.
    Blur,
    /// The shell leaves this screen, as Back does on any.
    Back,
    /// The shell opens the plugin's generated editor.
    Generated,
}

impl Out {
    /// The UI-channel message for the module: None for what the shell does itself.
    pub fn message(&self) -> Option<String> {
        let v = match self {
            Out::Focus(id) => json!({"call": "focus", "target": id}),
            Out::Activate(id) => json!({"call": "activate", "target": id}),
            Out::Adjust(id, delta) => json!({"call": "adjust", "target": id, "delta": delta}),
            Out::Blur => json!({"call": "blur"}),
            Out::Nothing | Out::Back | Out::Generated => return None,
        };
        Some(v.to_string())
    }
}

/// The shell's focus handling for one plugin UI on screen.
#[derive(Debug, Default)]
pub struct Focus {
    /// None: the module declared no map, so it is touch-only (a plain note in the top bar says so).
    map: Option<FocusMap>,
    at: Option<usize>,
}

impl Focus {
    /// Takes a focus map message. A refused one leaves the last good map in place; a map that no longer has the focused
    /// target moves the cursor to the one now in its place, or drops it when the map is empty.
    pub fn declare(&mut self, message: &[u8]) -> Result<Out, String> {
        let map = FocusMap::parse(message)?;
        let old = self.focused().map(|t| t.id.clone());
        let kept = old.as_deref().and_then(|id| map.find(id));
        let out = match (self.at, kept) {
            (_, Some(i)) => {
                self.at = Some(i);
                Out::Nothing
            }
            (Some(i), None) if !map.0.is_empty() => {
                let i = i.min(map.0.len() - 1);
                self.at = Some(i);
                Out::Focus(map.0[i].id.clone())
            }
            (Some(_), None) => {
                self.at = None;
                Out::Blur
            }
            (None, None) => Out::Nothing,
        };
        self.map = Some(map);
        Ok(out)
    }

    /// The module is gone or restarted: touch-only until it declares again.
    pub fn clear(&mut self) {
        *self = Focus::default();
    }

    /// Whether the UI is shown touch-only (declared no map).
    pub fn touch_only(&self) -> bool {
        self.map.is_none()
    }

    pub fn focused(&self) -> Option<&Target> {
        Some(&self.map.as_ref()?.0[self.at?])
    }

    pub fn input(&mut self, input: Input) -> Out {
        if input == Input::BackHeld {
            self.at = None;
            return Out::Generated;
        }
        let Some(map) = self.map.as_ref().filter(|m| !m.0.is_empty()) else {
            // The navigation keys never reach a module without a map.
            return if input == Input::Cancel { Out::Back } else { Out::Nothing };
        };
        let last = map.0.len() - 1;
        let to = match (input, self.at) {
            (Input::Cancel, Some(_)) => {
                self.at = None;
                return Out::Blur;
            }
            (Input::Cancel, None) => return Out::Back,
            (Input::Confirm, Some(i)) => return Out::Activate(map.0[i].id.clone()),
            (Input::Turn(d), Some(i)) if d != 0 && matches!(map.0[i].kind, Kind::Value { .. } | Kind::Choice) => {
                return Out::Adjust(map.0[i].id.clone(), d.clamp(-MAX_ADJUST, MAX_ADJUST));
            }
            (Input::Turn(_), _) | (Input::Move(0), _) | (Input::Section(0), _) | (Input::End(0), _) | (Input::Arrow { dx: 0, dy: 0 }, _) => return Out::Nothing,
            // With no cursor, the first move or OK puts it on the first target (the last when going back).
            (Input::Confirm, None) => 0,
            (Input::Move(by) | Input::Section(by) | Input::End(by) | Input::Arrow { dx: by, dy: 0 } | Input::Arrow { dy: by, .. }, None) => {
                if by < 0 {
                    last
                } else {
                    0
                }
            }
            (Input::Move(by), Some(i)) => (i as i64 + by as i64).clamp(0, last as i64) as usize,
            (Input::End(by), Some(_)) => {
                if by < 0 {
                    0
                } else {
                    last
                }
            }
            (Input::Section(by), Some(i)) => section(map, i, by),
            (Input::Arrow { dx, dy }, Some(i)) => nearest(map, i, dx.signum(), dy.signum()).unwrap_or(i),
            (Input::BackHeld, _) => unreachable!(),
        };
        if self.at == Some(to) {
            return Out::Nothing;
        }
        self.at = Some(to);
        Out::Focus(map.0[to].id.clone())
    }
}

/// The first target of the section `by` sections on from target `i`'s (targets without one are a section of their own).
fn section(map: &FocusMap, i: usize, by: i32) -> usize {
    let mut starts: Vec<usize> = Vec::new();
    for (k, t) in map.0.iter().enumerate() {
        if !map.0[..k].iter().any(|u| u.section == t.section) {
            starts.push(k);
        }
    }
    let now = starts.iter().position(|&s| map.0[s].section == map.0[i].section).unwrap_or(0);
    starts[(now as i64 + by as i64).clamp(0, starts.len() as i64 - 1) as usize]
}

/// The nearest target from `i` in the direction (dx, dy): ahead on that axis, off it counting double.
fn nearest(map: &FocusMap, i: usize, dx: i32, dy: i32) -> Option<usize> {
    let (x, y) = (map.0[i].at.0 as i64, map.0[i].at.1 as i64);
    let score = |t: &Target| {
        let (ax, ay) = (t.at.0 as i64 - x, t.at.1 as i64 - y);
        let (ahead, off) = if dx != 0 { (ax * dx as i64, ay.abs()) } else { (ay * dy as i64, ax.abs()) };
        (ahead > 0).then_some(ahead + 2 * off)
    };
    map.0.iter().enumerate().filter(|&(k, _)| k != i).filter_map(|(k, t)| Some((score(t)?, k))).min().map(|(_, k)| k)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A synth's screen: a filter section of two knobs and a choice, an envelope section, a button, a scope region.
    const SYNTH: &str = r#"{"targets": [
        {"id": "cutoff", "kind": "value", "param": 1, "step": 10, "at": [100, 100], "section": "filter"},
        {"id": "resonance", "kind": "value", "param": 2, "step": 0.01, "at": [200, 100], "section": "filter"},
        {"id": "slope", "kind": "choice", "at": [300, 100], "section": "filter"},
        {"id": "attack", "kind": "value", "param": 3, "step": 0.001, "at": [100, 300], "section": "env"},
        {"id": "release", "kind": "value", "param": 4, "step": 0.001, "at": [200, 300], "section": "env"},
        {"id": "randomize", "kind": "button", "at": [300, 300], "section": "env"},
        {"id": "scope", "kind": "region", "at": [200, 500]}
    ]}"#;

    fn synth() -> Focus {
        let mut f = Focus::default();
        assert_eq!(f.declare(SYNTH.as_bytes()), Ok(Out::Nothing));
        f
    }

    /// A module as the elements would be: it keeps the ring, the values and the presses the calls ask for.
    #[derive(Default)]
    struct Module {
        ring: Option<String>,
        steps: HashMap<String, i32>,
        pressed: HashMap<String, u32>,
    }

    impl Module {
        fn hear(&mut self, out: &Out) {
            let Some(m) = out.message() else { return };
            let v: Value = serde_json::from_str(&m).unwrap();
            let target = v["target"].as_str().map(str::to_owned);
            match v["call"].as_str().unwrap() {
                "focus" => self.ring = target,
                "blur" => self.ring = None,
                "activate" => *self.pressed.entry(target.unwrap()).or_default() += 1,
                "adjust" => *self.steps.entry(target.unwrap()).or_default() += v["delta"].as_i64().unwrap() as i32,
                c => panic!("{c}"),
            }
        }
    }

    /// The step's done-when: the whole UI operated by a script of encoder and button events, no pointer anywhere.
    #[test]
    fn the_whole_ui_is_operated_by_buttons_dial_and_encoders() {
        let mut f = synth();
        let mut m = Module::default();
        let run = |f: &mut Focus, m: &mut Module, script: &[Input]| -> Vec<Out> {
            script
                .iter()
                .map(|&i| {
                    let o = f.input(i);
                    m.hear(&o);
                    o
                })
                .collect()
        };
        use Input::*;
        // The dial onto cutoff, an encoder turns it, on to resonance and back down.
        run(&mut f, &mut m, &[Move(1), Turn(3), Move(1), Turn(-2), Move(1), Turn(1), Confirm]);
        assert_eq!(m.ring.as_deref(), Some("slope"));
        // Page-next to the envelope, cursor right twice to the button, OK presses it.
        run(&mut f, &mut m, &[Section(1), Turn(5), Arrow { dx: 1, dy: 0 }, Turn(-1), Arrow { dx: 1, dy: 0 }, Confirm, Confirm]);
        // Down from the button to the scope, which takes OK but not a turn.
        let outs = run(&mut f, &mut m, &[Arrow { dx: 0, dy: 1 }, Turn(4), Confirm]);
        assert_eq!(outs[1], Out::Nothing, "a region does not adjust");
        let want_steps: HashMap<String, i32> =
            [("cutoff", 3), ("resonance", -2), ("slope", 1), ("attack", 5), ("release", -1)].map(|(k, v)| (k.to_owned(), v)).into();
        assert_eq!(m.steps, want_steps);
        assert_eq!(m.pressed, [("slope".to_owned(), 1), ("randomize".to_owned(), 2), ("scope".to_owned(), 1)].into());
        // Back drops the ring, Back again leaves, and Back held opens the generated editor.
        assert_eq!(run(&mut f, &mut m, &[Cancel, Cancel, BackHeld]), [Out::Blur, Out::Back, Out::Generated]);
        assert_eq!(m.ring, None);
        // Every target was reached by buttons alone.
        let mut f = synth();
        let mut seen = vec![f.input(Move(1))];
        seen.extend((0..10).map(|_| f.input(Move(1))));
        let seen: Vec<_> = seen.into_iter().filter(|o| *o != Out::Nothing).collect();
        assert_eq!(seen.len(), 7, "{seen:?}");
    }

    #[test]
    fn traversal_by_order_section_end_and_position() {
        let mut f = synth();
        let at = |f: &Focus| f.focused().map(|t| t.id.clone()).unwrap_or_default();
        assert_eq!(f.input(Input::Move(-1)), Out::Focus("scope".into()), "back from no cursor starts at the end");
        assert_eq!(f.input(Input::Move(1)), Out::Nothing, "the end does not wrap");
        f.input(Input::End(-1));
        assert_eq!(at(&f), "cutoff");
        assert_eq!(f.input(Input::Move(i32::MAX)), Out::Focus("scope".into()), "a huge turn stops at the end");
        f.input(Input::Move(i32::MIN));
        assert_eq!(at(&f), "cutoff");
        f.input(Input::Section(1));
        assert_eq!(at(&f), "attack");
        f.input(Input::Section(1));
        assert_eq!(at(&f), "scope", "a target with no section is one of its own");
        f.input(Input::Section(-5));
        assert_eq!(at(&f), "cutoff");
        f.input(Input::Arrow { dx: 0, dy: 1 });
        assert_eq!(at(&f), "attack", "down lands under, not across");
        f.input(Input::Arrow { dx: 1, dy: 0 });
        assert_eq!(at(&f), "release");
        assert_eq!(f.input(Input::Arrow { dx: 0, dy: -1 }), Out::Focus("resonance".into()));
        assert_eq!(f.input(Input::Arrow { dx: 0, dy: -1 }), Out::Nothing, "nothing above: the cursor stays");
        assert_eq!(f.input(Input::Turn(i32::MIN)), Out::Adjust("resonance".into(), -MAX_ADJUST), "a turn is bounded");
        assert_eq!(f.input(Input::Turn(0)), Out::Nothing);
    }

    #[test]
    fn the_way_out_is_always_there() {
        // Touch-only: the keys do nothing to the module, Back leaves, Back held opens the generated editor.
        let mut f = Focus::default();
        assert!(f.touch_only());
        for i in [Input::Move(1), Input::Confirm, Input::Turn(1), Input::Section(1), Input::Arrow { dx: 1, dy: 0 }, Input::End(1)] {
            assert_eq!(f.input(i), Out::Nothing, "{i:?}");
        }
        assert_eq!(f.input(Input::Cancel), Out::Back);
        assert_eq!(f.input(Input::BackHeld), Out::Generated);
        // An empty map is the same.
        assert_eq!(f.declare(br#"{"targets": []}"#), Ok(Out::Nothing));
        assert_eq!((f.input(Input::Move(1)), f.input(Input::Cancel)), (Out::Nothing, Out::Back));
        // From any state of a declared map, Back held goes out and clears the cursor.
        let mut f = synth();
        for i in [Input::Move(3), Input::Confirm, Input::Turn(2)] {
            f.input(i);
            assert_eq!(f.input(Input::BackHeld), Out::Generated);
            assert!(f.focused().is_none());
            f.input(Input::Move(3));
        }
        // A module that sends garbage cannot take it away either.
        assert!(f.declare(b"{\"targets\": [nonsense").is_err());
        assert_eq!(f.input(Input::BackHeld), Out::Generated);
        // Nor one that is gone.
        f.clear();
        assert!(f.touch_only());
        assert_eq!(f.input(Input::BackHeld), Out::Generated);
    }

    #[test]
    fn a_new_map_keeps_or_moves_the_cursor() {
        let mut f = synth();
        f.input(Input::Move(1));
        f.input(Input::Move(1));
        assert_eq!(f.focused().unwrap().id, "resonance");
        let moved = SYNTH.replace(r#"{"id": "cutoff", "kind": "value", "param": 1, "step": 10, "at": [100, 100], "section": "filter"},"#, "");
        assert_eq!(f.declare(moved.as_bytes()), Ok(Out::Nothing), "the same target, now first");
        assert_eq!(f.focused().unwrap().id, "resonance");
        assert_eq!(f.input(Input::Move(-1)), Out::Nothing, "and it is first");
        f.input(Input::End(1));
        assert_eq!(
            f.declare(br#"{"targets": [{"id": "a", "kind": "button", "at": [0, 0]}, {"id": "b", "kind": "button", "at": [0, 9]}]}"#),
            Ok(Out::Focus("b".into())),
            "a stale target: the cursor goes to the one in its place"
        );
        // A refused map leaves the last good one.
        assert!(f.declare(br#"{"targets": [{"id": "a", "kind": "knob", "at": [0, 0]}]}"#).is_err());
        assert_eq!(f.focused().unwrap().id, "b");
        assert_eq!(f.declare(br#"{"targets": []}"#), Ok(Out::Blur));
        assert!(f.focused().is_none() && !f.touch_only());
    }

    #[test]
    fn hostile_maps_are_refused() {
        let t = |extra: &str| format!(r#"{{"targets": [{{"id": "a", "kind": "value", "param": 1, "step": 1, "at": [0, 0]{extra}}}]}}"#);
        assert!(FocusMap::parse(t("").as_bytes()).is_ok());
        let long = "x".repeat(MAX_ID + 1);
        let many = format!(
            r#"{{"targets": [{}]}}"#,
            (0..=MAX_TARGETS).map(|k| format!(r#"{{"id": "t{k}", "kind": "button", "at": [0, 0]}}"#)).collect::<Vec<_>>().join(",")
        );
        let deep = format!("{}{}", "[".repeat(1000), "]".repeat(1000));
        let cases: Vec<String> = vec![
            "".into(),
            "[]".into(),
            r#"{"targets": {}}"#.into(),
            r#"{"targets": [], "more": 1}"#.into(),
            r#"{"targets": [1]}"#.into(),
            r#"{"targets": [{"id": "a", "at": [0, 0]}]}"#.into(),
            r#"{"targets": [{"id": "a", "kind": "button", "at": [0, 0], "param": 1}]}"#.into(),
            r#"{"targets": [{"id": "a", "kind": "button", "at": [0, 0]}, {"id": "a", "kind": "region", "at": [1, 1]}]}"#.into(),
            t(r#", "x": 1"#),
            t(r#", "section": "a b""#),
            t(&format!(r#", "section": "{long}""#)),
            t(r#", "section": 3"#),
            r#"{"targets": [{"id": "", "kind": "button", "at": [0, 0]}]}"#.into(),
            r#"{"targets": [{"id": ".a", "kind": "button", "at": [0, 0]}]}"#.into(),
            r#"{"targets": [{"id": "a\u0000", "kind": "button", "at": [0, 0]}]}"#.into(),
            format!(r#"{{"targets": [{{"id": "{long}", "kind": "button", "at": [0, 0]}}]}}"#),
            t("").replace(r#""param": 1"#, r#""param": 4294967296"#),
            t("").replace(r#""param": 1"#, r#""param": -1"#),
            t("").replace(r#""step": 1"#, r#""step": 0"#),
            t("").replace(r#""step": 1"#, r#""step": -1"#),
            t("").replace(r#""step": 1"#, r#""step": 1e999"#),
            t("").replace(r#", "step": 1"#, ""),
            t("").replace("[0, 0]", "[0, 16385]"),
            t("").replace("[0, 0]", "[0]"),
            t("").replace("[0, 0]", "[0, 0, 0]"),
            t("").replace("[0, 0]", "[-1, 0]"),
            t("").replace("[0, 0]", "[0.5, 0]"),
            many,
            deep,
            format!(r#"{{"targets": [], "pad": "{}"}}"#, "x".repeat(MAX_MESSAGE)),
        ];
        for c in &cases {
            assert!(FocusMap::parse(c.as_bytes()).is_err(), "{}", &c[..c.len().min(120)]);
        }
        // The largest map allowed is read.
        let most = format!(
            r#"{{"targets": [{}]}}"#,
            (0..MAX_TARGETS).map(|k| format!(r#"{{"id": "t{k}", "kind": "button", "at": [16384, 16384]}}"#)).collect::<Vec<_>>().join(",")
        );
        assert_eq!(FocusMap::parse(most.as_bytes()).map(|m| m.0.len()), Ok(MAX_TARGETS));
    }

    #[test]
    fn zero_arrow_and_zero_end_do_not_focus_from_none() {
        let mut f = synth();
        assert_eq!(f.input(Input::Arrow { dx: 0, dy: 0 }), Out::Nothing);
        assert_eq!(f.input(Input::End(0)), Out::Nothing);
        assert!(f.focused().is_none());
    }

    #[test]
    fn the_calls_as_the_module_reads_them() {
        assert_eq!(Out::Focus("cutoff".into()).message().unwrap(), r#"{"call":"focus","target":"cutoff"}"#);
        assert_eq!(Out::Activate("go".into()).message().unwrap(), r#"{"call":"activate","target":"go"}"#);
        assert_eq!(Out::Adjust("cutoff".into(), -3).message().unwrap(), r#"{"call":"adjust","delta":-3,"target":"cutoff"}"#);
        assert_eq!(Out::Blur.message().unwrap(), r#"{"call":"blur"}"#);
        assert!([Out::Nothing, Out::Back, Out::Generated].iter().all(|o| o.message().is_none()));
    }
}

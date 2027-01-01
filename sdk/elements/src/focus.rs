// SPDX-License-Identifier: MIT
//! Module-side input contract (RFC 0048 step 6, #396): builds the JSON focus map the shell's focus
//! handling (`ui/src/focus.rs`) reads, parses the shell's `focus`, `blur`, `activate` and `adjust`
//! calls, and applies them to the module's Slint elements (`Focus` global and `Params` slots) so a
//! UI built from `sdk/elements` is fully operable by hardware encoders, dial and buttons with no
//! pointer.

use crate::ParamSlot;
use serde_json::{json, Value};

/// Maximum steps one `adjust` call may carry (matches `ui/src/focus.rs::MAX_ADJUST`).
pub const MAX_ADJUST: i32 = 64;

/// How a focus target behaves when focused, activated or adjusted.
#[derive(Clone, Debug, PartialEq)]
pub enum TargetKind {
    /// A continuous or stepped parameter (`Knob`, `Fader`), adjusted by encoder turns.
    /// `slot` is the index in `Params.slots`; `param` is the CLAP parameter ID; `step` is the
    /// plain-unit step declared to the shell.
    Value { slot: usize, param: u32, step: f64 },
    /// A stepped choice parameter (`Selector`), cycled by `activate` or `adjust`.
    Choice { slot: usize },
    /// A boolean parameter (`Toggle`), flipped by `activate` or `adjust`.
    Toggle { slot: usize },
    /// A momentary action (`Button`), triggered by `activate`.
    Button,
    /// A custom focusable region (such as a `TabBar` or interactive view), triggered by `activate`.
    Region,
}

/// One focusable element declared in the module's focus map.
#[derive(Clone, Debug, PartialEq)]
pub struct FocusTarget {
    pub id: String,
    pub kind: TargetKind,
    /// Position hint: the target's center in logical pixels.
    pub at: (u32, u32),
    /// Optional section name for `page-prev` / `page-next` jumps.
    pub section: Option<String>,
}

/// A module's focus map, in reading order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FocusMap {
    pub targets: Vec<FocusTarget>,
}

impl FocusMap {
    /// Serializes the map to the JSON format `ui/src/focus.rs::FocusMap::parse` expects.
    pub fn to_json(&self) -> String {
        let targets: Vec<Value> = self
            .targets
            .iter()
            .map(|t| {
                let mut obj = serde_json::Map::new();
                obj.insert("id".into(), json!(t.id));
                match t.kind {
                    TargetKind::Value { param, step, .. } => {
                        obj.insert("kind".into(), json!("value"));
                        obj.insert("param".into(), json!(param));
                        obj.insert("step".into(), json!(step));
                    }
                    TargetKind::Choice { .. } | TargetKind::Toggle { .. } => {
                        obj.insert("kind".into(), json!("choice"));
                    }
                    TargetKind::Button => {
                        obj.insert("kind".into(), json!("button"));
                    }
                    TargetKind::Region => {
                        obj.insert("kind".into(), json!("region"));
                    }
                }
                obj.insert("at".into(), json!([t.at.0, t.at.1]));
                if let Some(section) = &t.section {
                    obj.insert("section".into(), json!(section));
                }
                Value::Object(obj)
            })
            .collect();
        json!({"targets": targets}).to_string()
    }

    pub fn find(&self, id: &str) -> Option<&FocusTarget> {
        self.targets.iter().find(|t| t.id == id)
    }

    /// Computes the UI action for one shell call given the current parameter slots.
    pub fn apply(&self, call: &FocusCall, slots: &[ParamSlot]) -> FocusAction {
        match call {
            FocusCall::Focus { target } => {
                if self.find(target).is_some() {
                    FocusAction::Focused(Some(target.clone()))
                } else {
                    FocusAction::Nothing
                }
            }
            FocusCall::Blur => FocusAction::Focused(None),
            FocusCall::Activate { target } => match self.find(target).map(|t| &t.kind) {
                Some(TargetKind::Toggle { slot }) => {
                    let Some(s) = slots.get(*slot) else { return FocusAction::Nothing };
                    let next = if s.value >= 0.5 { 0.0 } else { 1.0 };
                    FocusAction::ParamChange { slot: *slot, value: next }
                }
                Some(TargetKind::Choice { slot }) => step_choice(*slot, slots, 1),
                Some(TargetKind::Button | TargetKind::Region) => FocusAction::Activated(target.clone()),
                Some(TargetKind::Value { .. }) | None => FocusAction::Nothing,
            },
            FocusCall::Adjust { target, delta } => {
                let d = (*delta).clamp(-MAX_ADJUST, MAX_ADJUST);
                if d == 0 {
                    return FocusAction::Nothing;
                }
                match self.find(target).map(|t| &t.kind) {
                    Some(TargetKind::Value { slot, .. }) => {
                        let Some(s) = slots.get(*slot) else { return FocusAction::Nothing };
                        let unit = if s.steps > 0 { 1.0 / (s.steps as f32) } else { 0.01 };
                        let next = (s.value + (d as f32) * unit).clamp(0.0, 1.0);
                        FocusAction::ParamChange { slot: *slot, value: next }
                    }
                    Some(TargetKind::Choice { slot }) => step_choice(*slot, slots, d),
                    Some(TargetKind::Toggle { slot }) => {
                        if slots.get(*slot).is_none() {
                            return FocusAction::Nothing;
                        }
                        FocusAction::ParamChange { slot: *slot, value: if d > 0 { 1.0 } else { 0.0 } }
                    }
                    Some(TargetKind::Button | TargetKind::Region) | None => FocusAction::Nothing,
                }
            }
        }
    }
}

fn step_choice(slot: usize, slots: &[ParamSlot], delta: i32) -> FocusAction {
    let Some(s) = slots.get(slot) else { return FocusAction::Nothing };
    if s.steps <= 0 {
        return FocusAction::Nothing;
    }
    let Some(count) = s.steps.checked_add(1) else {
        return FocusAction::Nothing;
    };
    let cur = (s.value * s.steps as f32).round() as i32;
    let next = cur.saturating_add(delta).rem_euclid(count);
    FocusAction::ParamChange { slot, value: next as f32 / s.steps as f32 }
}

/// A call sent from the shell's focus handling to the UI module (`ui/src/focus.rs::Out::message`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusCall {
    Focus { target: String },
    Blur,
    Activate { target: String },
    Adjust { target: String, delta: i32 },
}

impl FocusCall {
    /// Parses one JSON call from the shell; rejects malformed or hostile messages without panicking.
    pub fn parse(message: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(message).map_err(|e| format!("invalid focus call JSON: {e}"))?;
        let obj = v.as_object().ok_or("focus call must be a JSON object")?;
        let call = obj.get("call").and_then(Value::as_str).ok_or("focus call missing `call` string")?;
        match call {
            "blur" => Ok(FocusCall::Blur),
            "focus" => {
                let target = obj.get("target").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or("focus missing `target`")?;
                Ok(FocusCall::Focus { target: target.to_owned() })
            }
            "activate" => {
                let target = obj.get("target").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or("activate missing `target`")?;
                Ok(FocusCall::Activate { target: target.to_owned() })
            }
            "adjust" => {
                let target = obj.get("target").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or("adjust missing `target`")?;
                let delta = obj
                    .get("delta")
                    .and_then(Value::as_i64)
                    .and_then(|d| i32::try_from(d).ok())
                    .ok_or("adjust missing integer `delta`")?;
                Ok(FocusCall::Adjust { target: target.to_owned(), delta: delta.clamp(-MAX_ADJUST, MAX_ADJUST) })
            }
            other => Err(format!("unknown focus call: {other}")),
        }
    }
}

/// The effect of applying a [`FocusCall`] to a [`FocusMap`].
#[derive(Clone, Debug, PartialEq)]
pub enum FocusAction {
    Nothing,
    /// Move the focus ring to `Some(target)` or clear it (`None`).
    Focused(Option<String>),
    /// Edit `slot` to normalized `value` (wrapped in a parameter gesture).
    ParamChange { slot: usize, value: f32 },
    /// Trigger the module's handler for a `Button` or `Region` target.
    Activated(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_call_parses_valid_and_rejects_hostile_messages() {
        assert_eq!(FocusCall::parse(r#"{"call":"focus","target":"cutoff"}"#), Ok(FocusCall::Focus { target: "cutoff".into() }));
        assert_eq!(FocusCall::parse(r#"{"call":"blur"}"#), Ok(FocusCall::Blur));
        assert_eq!(FocusCall::parse(r#"{"call":"activate","target":"go"}"#), Ok(FocusCall::Activate { target: "go".into() }));
        assert_eq!(FocusCall::parse(r#"{"call":"adjust","target":"cutoff","delta":-3}"#), Ok(FocusCall::Adjust { target: "cutoff".into(), delta: -3 }));
        // Huge delta is clamped to MAX_ADJUST.
        assert_eq!(
            FocusCall::parse(r#"{"call":"adjust","target":"cutoff","delta":9999}"#),
            Ok(FocusCall::Adjust { target: "cutoff".into(), delta: MAX_ADJUST })
        );
        for bad in [
            "",
            "[]",
            "{}",
            r#"{"call":"unknown"}"#,
            r#"{"call":"focus"}"#,
            r#"{"call":"focus","target":""}"#,
            r#"{"call":"activate","target":123}"#,
            r#"{"call":"adjust","target":"a","delta":"x"}"#,
            r#"{"call":"adjust","target":"a","delta":1.5}"#,
        ] {
            assert!(FocusCall::parse(bad).is_err(), "{bad}");
        }
    }
}

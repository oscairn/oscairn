// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the UI takes from the device profile (docs/profile.schema.json, RFC 0024). The engine
//! validates profiles in full (hosts/common/Profile.cpp); this reads the few fields the UI
//! needs and takes anything missing or odd as its default.

use crate::topbar::MeterSettings;
use serde_json::Value;

mod built_in {
    include!(concat!(env!("OUT_DIR"), "/built_in.rs"));
}
pub use built_in::{DEFAULT_THEME, THEMES};

/// Which edge of the screen the bar of what the screen's knobs do sits on (the profile's `screenKnobs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Bottom,
    Right,
}

/// The knobs beside the screen (`screenKnobs`): how many there are, and the edge the bar that names
/// what each does sits on. None on a device without them (and on a computer).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenKnobs {
    pub count: usize,
    pub edge: Edge,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub id: String,
    /// A device's own image (it has a platform.runtime); the desktop app on a computer has none.
    pub on_device: bool,
    /// The screen's theme until the user chooses one.
    pub theme: String,
    /// screens[0].frameRate: the most frames a second the UI draws; None: the default.
    frame_rate: Option<u32>,
    /// Pixels per design unit: the screen scale (hosts/common/Profile.h, RFC 0019); 0 where the profile does not say the screen's size.
    pub scale: f64,
    /// screens[0].topBar: what the top bar's resource section shows.
    pub top_bar: MeterSettings,
    /// screens[0].topBar.iconSpacing: the space between the top bar's icons in design units (#961); 0: the bar's own gap.
    pub bar_spacing: f32,
    /// compute.memory in bytes; 0 when the profile does not say.
    pub memory: u64,
    /// The apps Home offers; none: every one (a computer).
    pub apps: Vec<String>,
    /// screens[0].textEntry is `onScreen`: no typing keyboard, so text is typed on the on-screen
    /// keyboard's keys (the JUCE app's TextKeyboard); otherwise (the default) a typing keyboard does it.
    pub text_on_screen: bool,
    /// screens[0].subWindows: the size class the windows over the screen take (subwindow.slint): 1 small, 2 medium, 3
    /// large; 0, the default: by the screen's size.
    pub sub_windows: i32,
    /// The screen is touch and the device has no knobs, encoders or jog of its own: touch is how it is used, so rows keep a touch
    /// target's height (Theme.touch-primary). A computer (no profile) and a device with knobs, like the FANTOM-07, are not.
    pub touch_primary: bool,
    /// screens[0].touchFeedback: what a control shows while pressed (#963); the overlay unless the profile says.
    pub touch_feedback: crate::TouchFeedback,
    /// screens[0].reorderControl: a reorderable row's grip, Up and Down, or both (#962). Unless the profile says: both, but
    /// arrows on a device whose screen is not touch (nothing there drags).
    pub reorder: crate::ReorderControl,
    /// The on-screen playing keyboard is offered: `onScreenKeyboard`, else unless the device has keys of its own for notes (Profile.cpp).
    pub on_screen_keyboard: bool,
    /// panel.map: the panel map's file name (beside the program, in share/oscairn/panels) or path.
    pub panel_map: String,
    /// The device's control groups (`controls`): what the knob row follows (knobs.rs).
    pub controls: Vec<crate::knobs::Group>,
    /// `screenKnobs`: the knobs beside the screen and the edge the bar that names what they
    /// do sits on; None: the device has none (and a computer never does).
    pub screen_knobs: Option<ScreenKnobs>,
    /// `audio.device`: the profile fixes the audio device and its channels, so Settings has no Audio page to offer.
    pub audio_fixed: bool,
    /// `rolandNextBoot`: the device can start Roland's own system at the next power-on (the FANTOM's), so About asks
    /// the engine about it. False elsewhere (every other profile, the desktop).
    pub roland_next_boot: bool,
    /// `install.update` is `bundle-swap`: Oscairn updates itself here, so Settings has the Update page.
    pub updates: bool,
    /// `clock`: what tells the device the time; the top bar shows it only where something does.
    pub clock: Clock,
    /// The UI is a DAW plugin's editor (embed.rs): one Performance, no Home, Setlist, Recorder or device settings.
    pub embedded: bool,
    /// The Oscairn-shell standalone (`--standalone`, RFC 0048 step 11): embedded, pinned to its one plugin, opening on
    /// the plugin's own page, with Settings' Audio and MIDI pages alone.
    pub standalone: bool,
}

/// What tells a device the time (the profile's `clock`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Clock {
    #[default]
    None,
    /// A clock that keeps time while off.
    Rtc,
    /// A time server, once connected.
    Network,
}

/// Profile.h's Screen::scale(): a touch target of 44 units at least 6.5 mm across, never below 1.
fn screen_scale(screen: &Value) -> f64 {
    let n = |k: &str| screen[k].as_f64().filter(|v| *v > 0.).unwrap_or(0.);
    let diagonal = n("diagonal");
    if diagonal == 0. {
        return 0.;
    }
    (6.5 * n("width").hypot(n("height")) / diagonal / 44.).max(1.)
}

impl Profile {
    /// A built-in profile by its id, or a profile file by its path; none: this computer's.
    pub fn load(given: Option<&str>) -> Result<Profile, String> {
        let Some(given) = given.filter(|g| !g.is_empty()) else { return Ok(Profile { on_screen_keyboard: true, ..Profile::default() }) };
        let text = match built_in::PROFILES.iter().find(|(id, _)| *id == given) {
            Some((_, text)) => text.to_string(),
            None => std::fs::read_to_string(given).map_err(|e| format!("no built-in profile {given}, and {given}: {e}"))?,
        };
        Profile::parse(&text).map_err(|e| format!("{given}: {e}"))
    }

    pub fn parse(text: &str) -> Result<Profile, String> {
        let doc: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if doc["format"] != "oscairn.profile" {
            return Err("not an Oscairn profile".into());
        }
        let screen = &doc["screens"][0];
        let screen_knobs = doc["screenKnobs"].as_object().map(|k| ScreenKnobs {
            count: k.get("count").and_then(Value::as_u64).unwrap_or(0).min(32) as usize, // the schema's maximum
            edge: if k.get("edge").and_then(Value::as_str) == Some("right") { Edge::Right } else { Edge::Bottom },
        });
        Ok(Profile {
            id: doc["id"].as_str().unwrap_or_default().into(),
            on_device: doc["platform"]["runtime"].as_str().is_some_and(|r| !r.is_empty()),
            theme: screen["theme"].as_str().unwrap_or_default().into(),
            frame_rate: screen["frameRate"].as_u64().map(|f| f.min(1000) as u32),
            scale: screen_scale(screen),
            top_bar: crate::settings::over(MeterSettings::default(), &screen["topBar"]),
            bar_spacing: screen["topBar"]["iconSpacing"].as_f64().map_or(0., |v| v.clamp(0., 64.)) as f32, // the schema's maximum
            memory: doc["compute"]["memory"].as_u64().unwrap_or(0).min(1 << 24) << 20,
            apps: doc["apps"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect(),
            text_on_screen: screen["textEntry"] == "onScreen",
            sub_windows: ["small", "medium", "large"].iter().position(|c| screen["subWindows"] == *c).map_or(0, |i| i as i32 + 1),
            touch_primary: screen["touch"] == true && !doc["controls"].as_array().is_some_and(|c| c.iter().any(|c| ["knobs", "encoders", "jog"].contains(&c["kind"].as_str().unwrap_or_default()))),
            touch_feedback: match screen["touchFeedback"].as_str() {
                Some("tint") => crate::TouchFeedback::Tint,
                Some("none") => crate::TouchFeedback::None,
                _ => crate::TouchFeedback::Overlay,
            },
            reorder: match screen["reorderControl"].as_str() {
                Some("drag") => crate::ReorderControl::Drag,
                Some("arrows") => crate::ReorderControl::Arrows,
                Some("both") => crate::ReorderControl::Both,
                _ if doc["platform"]["runtime"].as_str().is_some_and(|r| !r.is_empty()) && screen["touch"] != true => crate::ReorderControl::Arrows,
                _ => crate::ReorderControl::Both,
            },
            on_screen_keyboard: doc["onScreenKeyboard"].as_bool().unwrap_or_else(|| !doc["controls"].as_array().is_some_and(|c| c.iter().any(|c| c["kind"] == "keys" && c["role"] == "notes"))),
            panel_map: doc["panel"]["map"].as_str().unwrap_or_default().into(),
            controls: doc["controls"].as_array().into_iter().flatten().map(crate::knobs::Group::from_profile).collect(),
            screen_knobs,
            audio_fixed: doc["audio"]["device"].is_object(),
            roland_next_boot: doc["rolandNextBoot"].as_bool().unwrap_or(false),
            clock: match doc["clock"].as_str() {
                Some("rtc") => Clock::Rtc,
                Some("network") => Clock::Network,
                _ => Clock::None,
            },
            updates: doc["install"]["update"] == "bundle-swap",
            embedded: false,
            standalone: false,
        })
    }

    /// Frames a second at most, 0 for no cap: the profile's, else 30 on a device (the audio shares
    /// its cores with the UI) and none on a computer.
    pub fn frame_rate(&self) -> u32 {
        self.frame_rate.unwrap_or(if self.on_device { 30 } else { 0 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topbar::{MeterSettings, Show};
    use serde_json::json;

    #[test]
    fn built_in_profiles_read() {
        let p = Profile::load(Some("fantom-07")).unwrap();
        assert_eq!((p.id.as_str(), p.on_device, p.theme.as_str(), p.frame_rate()), ("fantom-07", true, "oscairn-block", 30));
        assert_eq!((p.memory, p.top_bar), (992 << 20, MeterSettings { cpu: Show::Both, ram: Show::Both }));
        assert_eq!((p.roland_next_boot, Profile::load(None).unwrap().roland_next_boot), (true, false), "only the FANTOM-07's profile offers Roland's system at the next boot");
        assert_eq!((p.apps.len(), p.apps[2].as_str(), p.panel_map.as_str()), (5, "oscairn.setlist", "fantom-07.json"));
        assert_eq!(Profile::load(None).unwrap().frame_rate(), 0); // a computer: no cap
        assert!(Profile::load(Some("no-such-profile")).is_err());
    }

    #[test]
    fn the_android_profile_is_built_in_and_touch_first() {
        let p = Profile::load(Some("android")).unwrap();
        assert_eq!((p.id.as_str(), p.touch_primary, p.text_on_screen, p.on_screen_keyboard), ("android", true, true, true));
        assert_eq!((p.apps.len(), p.on_device, p.audio_fixed, p.updates), (5, false, false, false), "an app: the store updates it, the system picks the audio");
    }

    #[test]
    fn the_ios_and_ipad_profiles_are_touch_first_apps_at_60_frames() {
        for (id, spacing) in [("ios", 16.), ("ipad", 0.)] {
            let p = Profile::load(Some(id)).unwrap();
            assert!(p.touch_primary && p.on_screen_keyboard && !p.text_on_screen, "{id}: touch, the playing keyboard, the system's typing keyboard");
            assert!(!p.on_device && !p.updates && !p.audio_fixed, "{id}: an app, updated by the App Store, on the system's audio");
            assert_eq!((p.frame_rate(), p.bar_spacing, p.apps.len()), (60, spacing, 5), "{id}");
            assert!(p.scale > 1., "{id}");
        }
    }

    #[test]
    fn the_clock_is_what_the_profile_says_and_none_when_it_does_not() {
        let clock = |t: &str| Profile::parse(&format!(r#"{{"format":"oscairn.profile"{t}}}"#)).unwrap().clock;
        assert_eq!([r#","clock":"rtc""#, r#","clock":"network""#, r#","clock":"none""#, r#","clock":1"#, ""].map(clock), [Clock::Rtc, Clock::Network, Clock::None, Clock::None, Clock::None]);
    }

    #[test]
    fn press_feedback_and_reorder_controls_follow_the_profile() {
        let p = |t: &str| Profile::parse(&format!(r#"{{"format":"oscairn.profile",{t}}}"#)).unwrap();
        use crate::{ReorderControl as R, TouchFeedback as F};
        let computer = Profile::load(None).unwrap();
        assert_eq!((computer.touch_feedback, computer.reorder), (F::Overlay, R::Both), "a computer: the overlay, a grip and arrows");
        let feedback = [r#""screens":[{"touchFeedback":"tint"}]"#, r#""screens":[{"touchFeedback":"none"}]"#, r#""screens":[{"touchFeedback":"overlay"}]"#, r#""screens":[{}]"#];
        assert_eq!(feedback.map(|t| p(t).touch_feedback), [F::Tint, F::None, F::Overlay, F::Overlay]);
        let reorder = [r#""screens":[{"reorderControl":"drag"}]"#, r#""screens":[{"reorderControl":"arrows"}]"#, r#""screens":[{"reorderControl":"both","touch":false}],"platform":{"runtime":"x"}"#];
        assert_eq!(reorder.map(|t| p(t).reorder), [R::Drag, R::Arrows, R::Both]);
        let device = |touch: bool| p(&format!(r#""screens":[{{"touch":{touch}}}],"platform":{{"runtime":"x"}}"#)).reorder;
        assert_eq!((device(true), device(false)), (R::Both, R::Arrows), "a device screen without touch has nothing to drag with");
        assert_eq!(Profile::load(Some("fantom-07")).unwrap().reorder, R::Both);
    }

    #[test]
    fn touch_is_primary_only_on_a_touch_screen_without_knobs() {
        assert!(!Profile::load(Some("fantom-07")).unwrap().touch_primary, "the FANTOM-07 has knobs");
        assert!(!Profile::load(None).unwrap().touch_primary);
        let p = |t: &str| Profile::parse(&format!(r#"{{"format":"oscairn.profile",{t}}}"#)).unwrap().touch_primary;
        assert!(p(r#""screens":[{"touch":true}]"#));
        assert!(!p(r#""screens":[{"touch":true}],"controls":[{"kind":"encoders","count":2}]"#));
        assert!(!p(r#""screens":[{"touch":false}]"#));
    }

    #[test]
    fn scale_is_the_juce_apps() {
        let p = Profile::parse(r#"{"format":"oscairn.profile","screens":[{"width":1280,"height":720,"diagonal":140}]}"#).unwrap();
        assert!((p.scale - 1.5496).abs() < 1e-3, "{}", p.scale); // the FANTOM-07's
        assert_eq!(Profile::parse(r#"{"format":"oscairn.profile","screens":[{"width":1280,"height":720}]}"#).unwrap().scale, 0.);
    }

    #[test]
    fn frame_rate_from_the_screen() {
        let p = Profile::parse(r#"{"format":"oscairn.profile","platform":{"runtime":"x"},"screens":[{"frameRate":0}]}"#).unwrap();
        assert_eq!(p.frame_rate(), 0); // a device that asks for no cap
        let p = Profile::parse(r#"{"format":"oscairn.profile","screens":[{"frameRate":"fast"}]}"#).unwrap();
        assert_eq!(p.frame_rate(), 0); // odd: the default
        assert!(Profile::parse("[]").is_err() && Profile::parse("{").is_err());
        let p = Profile::parse(r#"{"format":"oscairn.profile","screens":[{"topBar":{"cpu":"bar","ram":"none"}}]}"#).unwrap();
        assert_eq!(p.top_bar, MeterSettings { cpu: Show::Bar, ram: Show::None });
        // The top bar's icon spacing (#961): what is asked, within the schema's 0 to 64; odd, none.
        let spacing = |v: &str| Profile::parse(&format!(r#"{{"format":"oscairn.profile","screens":[{{"topBar":{{"iconSpacing":{v}}}}}]}}"#)).unwrap().bar_spacing;
        assert_eq!([spacing("16"), spacing("1e9"), spacing("-5"), spacing("\"wide\"")], [16., 64., 0., 0.]);
    }

    #[test]
    fn scale_never_below_one() {
        // A screen whose pixels are already at least 6.5 mm across scales by 1, however many pixels it has.
        assert_eq!(screen_scale(&json![{"width":1280, "height":720, "diagonal":144000}]), 1.0);
        // The pixel size unknown still forces the same minimum once the diagonal is.
        assert_eq!(screen_scale(&json![{"diagonal":140}]), 1.0);
        // No or an odd diagonal: unknown, 0.
        assert_eq!(screen_scale(&json![{"width":1280, "height":720, "diagonal":0}]), 0.);
        assert_eq!(screen_scale(&json![{"width":1280, "height":720, "diagonal":-140}]), 0.);
        assert_eq!(screen_scale(&json![{"width":1280, "height":720}]), 0.);
        assert_eq!(screen_scale(&Value::Null), 0.);
    }

    #[test]
    fn parse_defaults_when_fields_missing() {
        // A profile with only the format reads as an empty this-computer profile.
        let p = Profile::parse(r#"{"format":"oscairn.profile"}"#).unwrap();
        assert_eq!((p.id.as_str(), p.theme.as_str(), p.panel_map.as_str()), ("", "", ""));
        assert!(!p.on_device && !p.text_on_screen && !p.audio_fixed);
        assert!(p.on_screen_keyboard, "no keys or notes group: the on-screen keyboard is offered");
        assert_eq!((p.memory, p.frame_rate()), (0, 0));
        assert_eq!(p.top_bar, MeterSettings { cpu: Show::Both, ram: Show::Both }, "no topBar field: today's look, both");
        assert!(p.apps.is_empty() && p.controls.is_empty());
    }

    #[test]
    fn parse_reads_string_fields() {
        let p = Profile::parse(r#"{"format":"oscairn.profile","id":"mine","platform":{"runtime":"linux-arch"},"screens":[{"theme":"light"}],"panel":{"map":"pan.json"}}"#).unwrap();
        assert_eq!((p.id.as_str(), p.theme.as_str(), p.panel_map.as_str()), ("mine", "light", "pan.json"));
        assert!(p.on_device, "a platform.runtime makes it a device's own profile");
    }

    #[test]
    fn memory_in_megabytes_to_bytes() {
        let p = Profile::parse(r#"{"format":"oscairn.profile","compute":{"memory":1048576},"screens":[{}]}"#).unwrap();
        assert_eq!(p.memory, 1048576 << 20); // 1 TiB
        // Anything over the cap reads as 2^44 bytes (16 TiB).
        let p = Profile::parse(r#"{"format":"oscairn.profile","compute":{"memory":100000000000},"screens":[{}]}"#).unwrap();
        assert_eq!(p.memory, 1u64 << 44);
    }

    #[test]
    fn apps_keeps_only_strings() {
        let p = Profile::parse(r#"{"format":"oscairn.profile","apps":["a","b",42,null,true],"screens":[{}]}"#).unwrap();
        assert_eq!(p.apps, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn text_entry_on_screen_only() {
        assert!(Profile::parse(r#"{"format":"oscairn.profile","screens":[{"textEntry":"onScreen"}]}"#).unwrap().text_on_screen);
        assert!(!Profile::parse(r#"{"format":"oscairn.profile","screens":[{"textEntry":"external"}]}"#).unwrap().text_on_screen);
        assert!(!Profile::parse(r#"{"format":"oscairn.profile","screens":[{"textEntry":1}]}"#).unwrap().text_on_screen);
        // The windows over the screen: a class by name, else by the screen's size.
        for (said, class) in [(r#""small""#, 1), (r#""medium""#, 2), (r#""large""#, 3), (r#""huge""#, 0), ("2", 0)] {
            assert_eq!(Profile::parse(&format!(r#"{{"format":"oscairn.profile","screens":[{{"subWindows":{said}}}]}}"#)).unwrap().sub_windows, class, "{said}");
        }
    }

    #[test]
    fn on_screen_keyboard_off_for_a_device_with_keys() {
        // A group of the device's own playing keys replaces the on-screen keyboard.
        assert!(!Profile::parse(r#"{"format":"oscairn.profile","controls":[{"kind":"keys","role":"notes","count":6}]}"#).unwrap().on_screen_keyboard);
        // A knob group does not.
        assert!(Profile::parse(r#"{"format":"oscairn.profile","controls":[{"kind":"knobs","role":"assign","count":4}]}"#).unwrap().on_screen_keyboard);
        // And an explicit choice wins over the controls.
        assert!(Profile::parse(r#"{"format":"oscairn.profile","onScreenKeyboard":true,"controls":[{"kind":"keys","role":"notes"}]}"#).unwrap().on_screen_keyboard);
    }

    #[test]
    fn audio_fixed_from_audio_device() {
        assert!(Profile::parse(r#"{"format":"oscairn.profile","audio":{"device":{"name":"hw:0"}}}"#).unwrap().audio_fixed);
        assert!(!Profile::parse(r#"{"format":"oscairn.profile","audio":{"device":"none"}}"#).unwrap().audio_fixed);
        assert!(!Profile::parse(r#"{"format":"oscairn.profile"}"#).unwrap().audio_fixed);
    }

    #[test]
    fn controls_read_from_the_profile() {
        let p = Profile::parse(r#"{"format":"oscairn.profile","controls":[{"kind":"knobs","role":"screen","count":4},{"kind":"encoders","paging":"button","count":3}]}"#).unwrap();
        assert_eq!(p.controls.len(), 2);
        assert_eq!((p.controls[0].count, p.controls[0].paged), (4, false));
        assert_eq!((p.controls[1].count, p.controls[1].paged), (3, true));
    }

    #[test]
    fn device_rate_and_cap() {
        // A device with no rate gets the 30-frame default, and a screen's rate is capped at 1000.
        let p = Profile::parse(r#"{"format":"oscairn.profile","platform":{"runtime":"x"},"screens":[{}]}"#).unwrap();
        assert_eq!(p.frame_rate(), 30);
        let p = Profile::parse(r#"{"format":"oscairn.profile","platform":{"runtime":"x"},"screens":[{"frameRate":5000}]}"#).unwrap();
        assert_eq!(p.frame_rate(), 1000);
    }
}

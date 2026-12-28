// SPDX-License-Identifier: AGPL-3.0-or-later
//! On iOS a third-party plugin is an AUv3 (#965): a CLAP node of a Performance or library is played by an installed
//! Audio Unit that wraps the same CLAP plugin (its saved state handed over as it is), else by one the user named in
//! place of it (starting from its own defaults), else it stands in, silent, as any missing plugin does. Pure, so every
//! platform tests it; the iOS app lists its Audio Units through hosts/ios and asks here.
use crate::json::{self, Value};

/// The alias file's size at most, which bounds its entries too.
pub const MAX_ALIAS_BYTES: usize = 64 * 1024;
/// A plugin ID's length at most, as the package reader allows.
const MAX_ID: usize = 255;

/// An Audio Unit's identity: its type (`aumu` an instrument, `aufx` an effect, `aumf` a music effect, `aumi` a MIDI
/// processor), subtype and manufacturer, each a four-character code of printable ASCII.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Component {
    pub kind: [u8; 4],
    pub subtype: [u8; 4],
    pub manufacturer: [u8; 4],
}

fn code(text: &str, what: &str) -> Result<[u8; 4], String> {
    let bytes: [u8; 4] = text.as_bytes().try_into().map_err(|_| format!("{what} is four characters"))?;
    from_os_type(u32::from_be_bytes(bytes), what)
}
/// An OSType as AudioComponentDescription holds it, big-endian.
fn from_os_type(value: u32, what: &str) -> Result<[u8; 4], String> {
    let bytes = value.to_be_bytes();
    if bytes.iter().all(|b| (0x20..0x7f).contains(b)) {
        Ok(bytes)
    } else {
        Err(format!("{what} is printable ASCII"))
    }
}

impl Component {
    pub fn parse(kind: &str, subtype: &str, manufacturer: &str) -> Result<Component, String> {
        Ok(Component {
            kind: code(kind, "an Audio Unit's type")?,
            subtype: code(subtype, "its subtype")?,
            manufacturer: code(manufacturer, "its manufacturer")?,
        })
    }
    /// As the system's AudioComponentDescription gives it.
    pub fn from_os_types(kind: u32, subtype: u32, manufacturer: u32) -> Result<Component, String> {
        Ok(Component {
            kind: from_os_type(kind, "an Audio Unit's type")?,
            subtype: from_os_type(subtype, "its subtype")?,
            manufacturer: from_os_type(manufacturer, "its manufacturer")?,
        })
    }
}

/// An Audio Unit installed on the device, as the system lists it; `clap` is the CLAP plugin it wraps and that plugin's
/// version, when the wrapper declares them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub component: Component,
    pub clap: Option<(String, String)>,
}

/// How a CLAP node is played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// By a wrapper of the same CLAP plugin, handed the node's saved state. `older`: the wrapped plugin's version is
    /// below the one the node was saved with, so it may not read all of that state.
    Wrapped { component: Component, older: bool },
    /// By the Audio Unit the user named for it, from that Audio Unit's own defaults: the state is another plugin's.
    Alias(Component),
    /// By nothing: the node stands in.
    Missing,
}

impl Resolution {
    /// The state the Audio Unit is given: the node's CLAP state for a wrapper of the same plugin, none otherwise.
    pub fn handed_state<'a>(&self, clap_state: &'a [u8]) -> Option<&'a [u8]> {
        matches!(self, Resolution::Wrapped { .. }).then_some(clap_state)
    }
}

/// A version's dotted numbers, for ordering ("1.10" after "1.9", "1.10.0" equal to "1.10"); text that is not a number
/// counts as 0.
fn version_key(version: &str) -> Vec<u64> {
    let mut key: Vec<u64> = version.split('.').take(8).map(|part| part.trim().parse().unwrap_or(0)).collect();
    while key.last() == Some(&0) {
        key.pop();
    }
    key
}

/// What plays the CLAP plugin `id`, saved at `version`: the newest installed wrapper of it, else its alias if that Audio
/// Unit is installed, else nothing.
pub fn resolve(id: &str, version: &str, installed: &[Installed], aliases: &Aliases) -> Resolution {
    let wrapper = installed
        .iter()
        .filter_map(|i| i.clap.as_ref().filter(|(clap, _)| clap == id).map(|(_, v)| (version_key(v), i.component)))
        .max_by(|a, b| a.0.cmp(&b.0));
    if let Some((wrapped, component)) = wrapper {
        return Resolution::Wrapped { component, older: wrapped < version_key(version) };
    }
    match aliases.0.iter().find(|(clap, _)| clap == id) {
        Some((_, component)) if installed.iter().any(|i| i.component == *component) => Resolution::Alias(*component),
        _ => Resolution::Missing,
    }
}

/// An installed Audio Unit as `oscairn_ios_au_component` (hosts/ios/include/oscairn_ios.h) carries it: its
/// AudioComponentDescription's codes and the component's version.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Listed {
    pub kind: u32,
    pub subtype: u32,
    pub manufacturer: u32,
    pub version: u32,
}

/// The device's Audio Units as the Swift shell lists, opens and plays them (`oscairn_ios_au_*`); a fake stands in for it
/// in tests, so the lifecycle runs on every system.
pub trait AudioUnits {
    type Unit: AudioUnit;
    /// The installed Audio Units, at most `out.len()` written; how many there are.
    fn list(&self, out: &mut [Listed]) -> usize;
    /// One opened, its render resources allocated for stereo blocks of up to `frames` at `sample_rate`; None when it
    /// cannot be. Blocks until the system has made it: never on the audio or main thread.
    fn open(&self, component: Component, sample_rate: f64, frames: u32) -> Option<Self::Unit>;
}

/// An opened Audio Unit, closed when dropped.
pub trait AudioUnit {
    /// One stereo block, on the audio thread and allocating nothing: `input` (an effect's, else None) in, `output` out,
    /// every channel `stereo_frames` long; the system's status when it fails.
    fn render(&mut self, input: Option<[&[f32]; 2]>, output: [&mut [f32]; 2], sample_time: f64) -> Result<(), i32>;
    /// A CLAP state handed to a wrapper, off the audio thread: false when the unit keeps none to replace (not a
    /// clap-wrapper AUv3, whose `fullState` holds it under [`CLAP_STATE_KEY`]) or did not take it.
    fn set_clap_state(&mut self, state: &[u8]) -> bool;
    /// A wrapper's CLAP state as it saves it now, written into `out` when it fits: its whole length, or None when the
    /// unit keeps none. Off the audio thread.
    fn clap_state(&mut self, out: &mut [u8]) -> Option<u64>;
}

/// The key of `fullState` under which a clap-wrapper AUv3 keeps its CLAP plugin's state, as data: its `fullState`
/// saves the plugin's state there and `setFullState` loads it, skipping a dictionary without it (clap-wrapper's
/// src/detail/auv3/auv3_audiounit.mm at c3a2531). AUv3Host.swift reads and writes it.
pub const CLAP_STATE_KEY: &str = "clapState";
/// A CLAP state's size at most, handed over or read back: the CLAP host's own limit.
pub const MAX_CLAP_STATE: u64 = oscairn_clap_host::MAX_STATE_BYTES;

/// What an opened Audio Unit was given to start from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handed {
    /// The node's saved CLAP state, taken by a wrapper of the same plugin.
    State,
    /// Its own defaults: an alias, or a node saved with no state.
    Defaults,
    /// Its own defaults, the saved state not taken: larger than [`MAX_CLAP_STATE`], or the unit keeps no CLAP state
    /// (not a clap-wrapper) or refused it. The node keeps its saved state for when a wrapper plays it.
    Refused,
}

/// Hands an opened unit the node's saved CLAP state when `found` says it is a wrapper of the same plugin.
pub fn hand_state(unit: &mut impl AudioUnit, found: Resolution, clap_state: &[u8]) -> Handed {
    match found.handed_state(clap_state) {
        None | Some([]) => Handed::Defaults,
        Some(state) if state.len() as u64 > MAX_CLAP_STATE => Handed::Refused,
        Some(state) if unit.set_clap_state(state) => Handed::State,
        Some(_) => Handed::Refused,
    }
}

/// A wrapper's CLAP state read back, for saving the node, read as hostile: None when it keeps none; an error when it
/// is larger than [`MAX_CLAP_STATE`] or changes length between the two reads.
pub fn saved_clap_state(unit: &mut impl AudioUnit) -> Result<Option<Vec<u8>>, String> {
    let Some(size) = unit.clap_state(&mut []) else { return Ok(None) };
    if size > MAX_CLAP_STATE {
        return Err(format!("an Audio Unit's CLAP state is larger than {} MiB", MAX_CLAP_STATE >> 20));
    }
    let mut state = Vec::new();
    state.try_reserve_exact(size as usize).map_err(|_| "no memory for an Audio Unit's CLAP state")?;
    state.resize(size as usize, 0);
    match unit.clap_state(&mut state) {
        Some(again) if again == size => Ok(Some(state)),
        None => Ok(None),
        Some(_) => Err("an Audio Unit's CLAP state changed while it was read".into()),
    }
}

/// The Audio Units listed at most: more than a device holds.
pub const MAX_LISTED: usize = 1024;

/// The installed Audio Units, at most [`MAX_LISTED`]; one whose codes are not printable ASCII is left out.
pub fn installed(units: &impl AudioUnits) -> Vec<Installed> {
    let mut listed = vec![Listed::default(); MAX_LISTED];
    let count = units.list(&mut listed);
    listed.truncate(count);
    // shortcut: no wrapper declares its CLAP plugin yet (docs/ios.md), so `clap` stays None and every unit resolves by alias.
    listed
        .iter()
        .filter_map(|l| Component::from_os_types(l.kind, l.subtype, l.manufacturer).ok())
        .map(|component| Installed { component, clap: None })
        .collect()
}

/// The CLAP node `id`, saved at `version` with `clap_state`, resolved among the installed Audio Units, opened and handed
/// its state: how it is played, what it started from and the Audio Unit playing it, or None when it stands in (nothing
/// plays it, or that Audio Unit does not open).
pub fn open_node<U: AudioUnits>(
    units: &U, id: &str, version: &str, clap_state: &[u8], aliases: &Aliases, sample_rate: f64, frames: u32,
) -> Option<(Resolution, Handed, U::Unit)> {
    let found = resolve(id, version, &installed(units), aliases);
    let component = match found {
        Resolution::Wrapped { component, .. } | Resolution::Alias(component) => component,
        Resolution::Missing => return None,
    };
    let mut unit = units.open(component, sample_rate, frames)?;
    Some((found, hand_state(&mut unit, found, clap_state), unit))
}

/// A block's frames: every channel of `output` and `input` the same length, 1 to `max` (what the unit was opened for).
pub fn stereo_frames(input: Option<[&[f32]; 2]>, output: &[&mut [f32]; 2], max: u32) -> Option<u32> {
    let [left, right] = output;
    let frames = left.len();
    let same = right.len() == frames && input.is_none_or(|[l, r]| l.len() == frames && r.len() == frames);
    u32::try_from(frames).ok().filter(|f| same && (1..=max).contains(f))
}

/// The Audio Units the user chose in place of CLAP plugins.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Aliases(pub Vec<(String, Component)>);

impl Aliases {
    /// An alias file, read as hostile: `{"format": "oscairn.auv3-aliases", "version": 1, "aliases": [{"clap": ID,
    /// "type": "aumu", "subtype": "Abcd", "manufacturer": "Wxyz"}]}`, within its limits, each CLAP ID once.
    pub fn parse(text: &[u8]) -> Result<Aliases, String> {
        if text.len() > MAX_ALIAS_BYTES {
            return Err(format!("aliases: larger than {} KiB", MAX_ALIAS_BYTES / 1024));
        }
        if let Some(why) = json::preflight(text, 8) {
            return Err(format!("aliases: {why}"));
        }
        let root = json::parse(text).ok_or("aliases: not valid JSON")?;
        let text_of = |v: &Value, key: &str| match v.member(key) {
            Some(Value::String(s)) => Ok(s.clone()),
            _ => Err(format!("aliases: {key} is text")),
        };
        if text_of(&root, "format")? != "oscairn.auv3-aliases" || root.member("version") != Some(&Value::Number("1".into())) {
            return Err("aliases: not an Oscairn alias file of version 1".into());
        }
        let Some(Value::Array(entries)) = root.member("aliases") else { return Err("aliases: aliases is a list".into()) };
        let mut out = Vec::with_capacity(entries.len());
        for entry in entries {
            let clap = text_of(entry, "clap")?;
            if clap.is_empty() || clap.len() > MAX_ID || clap.chars().any(char::is_control) {
                return Err(format!("aliases: a CLAP ID is 1 to {MAX_ID} bytes, no control characters"));
            }
            if out.iter().any(|(c, _)| *c == clap) {
                return Err(format!("aliases: {clap} named twice"));
            }
            let component = Component::parse(&text_of(entry, "type")?, &text_of(entry, "subtype")?, &text_of(entry, "manufacturer")?)
                .map_err(|e| format!("aliases: {clap}: {e}"))?;
            out.push((clap, component));
        }
        Ok(Aliases(out))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn au(kind: &str, subtype: &str, manufacturer: &str) -> Component {
        Component::parse(kind, subtype, manufacturer).unwrap()
    }
    fn wrapper(component: Component, id: &str, version: &str) -> Installed {
        Installed { component, clap: Some((id.into(), version.into())) }
    }

    #[test]
    fn codes_are_four_printable_characters_as_text_or_os_types() {
        assert_eq!(au("aumu", "Basc", "Oscn").kind, *b"aumu");
        assert_eq!(Component::from_os_types(0x6175_6d75, 0x4261_7363, 0x4f73_636e), Ok(au("aumu", "Basc", "Oscn")));
        for (kind, subtype, manufacturer) in [("aum", "Basc", "Oscn"), ("aumu", "Basic", "Oscn"), ("aumu", "Bas\n", "Oscn"), ("aumu", "Basc", "Oscé")] {
            assert!(Component::parse(kind, subtype, manufacturer).is_err(), "{kind} {subtype} {manufacturer}");
        }
        assert!(Component::from_os_types(0x6175_6d75, 0x4261_7300, 0x4f73_636e).is_err(), "a NUL byte");
    }

    #[test]
    fn a_wrapper_of_the_same_plugin_wins_and_takes_the_state() {
        let synth = au("aumu", "Basc", "Oscn");
        let other = au("aumu", "Diva", "UHfx");
        let installed = [
            Installed { component: other, clap: None },
            wrapper(au("aumu", "Bas1", "Oscn"), "org.oscairn.basic-synth", "1.9"),
            wrapper(synth, "org.oscairn.basic-synth", "1.10"),
        ];
        let aliases = Aliases(vec![("org.oscairn.basic-synth".into(), other)]);
        let found = resolve("org.oscairn.basic-synth", "1.10.0", &installed, &aliases);
        assert_eq!(found, Resolution::Wrapped { component: synth, older: false }, "the newest wrapper, before an alias");
        assert_eq!(found.handed_state(b"state"), Some(&b"state"[..]));
        assert_eq!(resolve("org.oscairn.basic-synth", "1.11", &installed, &aliases), Resolution::Wrapped { component: synth, older: true });
    }

    #[test]
    fn an_alias_plays_only_when_installed_and_starts_from_its_own_defaults() {
        let diva = au("aumu", "Diva", "UHfx");
        let aliases = Aliases(vec![("com.u-he.diva".into(), diva)]);
        let found = resolve("com.u-he.diva", "1.4", &[Installed { component: diva, clap: None }], &aliases);
        assert_eq!(found, Resolution::Alias(diva));
        assert_eq!(found.handed_state(b"state"), None);
        assert_eq!(resolve("com.u-he.diva", "1.4", &[], &aliases), Resolution::Missing, "not installed: it stands in");
        assert_eq!(resolve("com.example.none", "1", &[Installed { component: diva, clap: None }], &aliases), Resolution::Missing);
        assert_eq!(Resolution::Missing.handed_state(b"state"), None);
    }

    /// The Swift shell as a test has it: what it lists, which components open, and what is open.
    struct Fake {
        listed: Vec<Listed>,
        opens: Vec<Component>,
        open: std::rc::Rc<std::cell::Cell<usize>>,
    }
    /// An opened unit: what is open, its frames, and its `fullState`'s CLAP state (None: not a clap-wrapper).
    struct FakeUnit(std::rc::Rc<std::cell::Cell<usize>>, u32, Option<Vec<u8>>);
    impl AudioUnits for Fake {
        type Unit = FakeUnit;
        fn list(&self, out: &mut [Listed]) -> usize {
            out.iter_mut().zip(&self.listed).for_each(|(o, l)| *o = *l);
            self.listed.len()
        }
        fn open(&self, component: Component, _rate: f64, frames: u32) -> Option<FakeUnit> {
            self.opens.contains(&component).then(|| {
                self.open.set(self.open.get() + 1);
                FakeUnit(self.open.clone(), frames, Some(b"defaults".to_vec()))
            })
        }
    }
    impl AudioUnit for FakeUnit {
        fn render(&mut self, input: Option<[&[f32]; 2]>, output: [&mut [f32]; 2], _time: f64) -> Result<(), i32> {
            stereo_frames(input, &output, self.1).ok_or(-50)?;
            let [left, right] = output;
            left.fill(0.25);
            right.fill(0.5);
            Ok(())
        }
        fn set_clap_state(&mut self, state: &[u8]) -> bool {
            self.2.as_mut().map(|kept| *kept = state.to_vec()).is_some()
        }
        fn clap_state(&mut self, out: &mut [u8]) -> Option<u64> {
            let kept = self.2.as_ref()?;
            if let Some(out) = out.get_mut(..kept.len()) {
                out.copy_from_slice(kept);
            }
            Some(kept.len() as u64)
        }
    }
    impl Drop for FakeUnit {
        fn drop(&mut self) {
            self.0.set(self.0.get().saturating_sub(1));
        }
    }
    fn listed(c: Component) -> Listed {
        let code = u32::from_be_bytes;
        Listed { kind: code(c.kind), subtype: code(c.subtype), manufacturer: code(c.manufacturer), version: 1 }
    }

    #[test]
    fn installed_units_are_bounded_and_their_codes_checked() {
        let diva = au("aumu", "Diva", "UHfx");
        let bad = Listed { subtype: 0x4261_7300, ..listed(diva) };
        let fake = Fake { listed: vec![listed(diva), bad, listed(diva)], opens: vec![], open: Default::default() };
        assert_eq!(installed(&fake), vec![Installed { component: diva, clap: None }; 2], "the NUL code left out");
        let many = Fake { listed: vec![listed(diva); MAX_LISTED + 5], ..fake };
        assert_eq!(installed(&many).len(), MAX_LISTED, "more than written is not read");
    }

    #[test]
    fn a_node_is_listed_resolved_opened_played_and_closed() {
        let diva = au("aumu", "Diva", "UHfx");
        let broken = au("aumu", "Brkn", "UHfx");
        let fake = Fake { listed: vec![listed(diva), listed(broken)], opens: vec![diva], open: Default::default() };
        let aliases = Aliases(vec![("com.u-he.diva".into(), diva), ("com.example.broken".into(), broken)]);
        let (found, handed, mut unit) = open_node(&fake, "com.u-he.diva", "1.4", b"another plugin's", &aliases, 48000.0, 256).unwrap();
        assert_eq!((found, handed, fake.open.get()), (Resolution::Alias(diva), Handed::Defaults, 1));
        assert_eq!(saved_clap_state(&mut unit), Ok(Some(b"defaults".to_vec())), "an alias keeps its own state");
        let (mut left, mut right) = ([0.0f32; 256], [0.0f32; 256]);
        unit.render(None, [&mut left, &mut right], 0.0).unwrap();
        assert_eq!((left[255], right[0]), (0.25, 0.5));
        let (mut long_left, mut long_right) = ([0.0f32; 257], [0.0f32; 257]);
        assert_eq!(unit.render(None, [&mut long_left, &mut long_right], 0.0), Err(-50), "past the opened frames");
        drop(unit);
        assert_eq!(fake.open.get(), 0, "closed");
        assert!(open_node(&fake, "com.example.broken", "1", b"", &aliases, 48000.0, 256).is_none(), "it does not open: it stands in");
        assert!(open_node(&fake, "com.example.none", "1", b"", &aliases, 48000.0, 256).is_none());
        assert_eq!(fake.open.get(), 0);
    }

    #[test]
    fn a_wrapper_takes_the_saved_state_and_hostile_or_missing_state_falls_back_to_defaults() {
        let synth = au("aumu", "Basc", "Oscn");
        let wrapped = Resolution::Wrapped { component: synth, older: false };
        let unit = |state: Option<&[u8]>| FakeUnit(Default::default(), 256, state.map(<[u8]>::to_vec));

        let mut wrapper = unit(Some(b"defaults"));
        assert_eq!(hand_state(&mut wrapper, wrapped, b"saved"), Handed::State);
        assert_eq!(saved_clap_state(&mut wrapper), Ok(Some(b"saved".to_vec())));
        assert_eq!(hand_state(&mut wrapper, wrapped, b""), Handed::Defaults, "saved without a state");
        assert_eq!(hand_state(&mut wrapper, Resolution::Alias(synth), b"other"), Handed::Defaults);
        assert_eq!(saved_clap_state(&mut wrapper), Ok(Some(b"saved".to_vec())), "neither replaced it");

        let mut not_a_wrapper = unit(None);
        assert_eq!(hand_state(&mut not_a_wrapper, wrapped, b"saved"), Handed::Refused, "no clapState to replace");
        assert_eq!(saved_clap_state(&mut not_a_wrapper), Ok(None));

        // Never copied: a slice past the limit over memory that is never read.
        let huge = vec![0u8; usize::try_from(MAX_CLAP_STATE).unwrap() + 1];
        assert_eq!(hand_state(&mut wrapper, wrapped, &huge), Handed::Refused, "larger than the CLAP host takes");
        assert_eq!(saved_clap_state(&mut wrapper), Ok(Some(b"saved".to_vec())));
    }

    /// A unit that reports the CLAP state sizes it is given, one per read, writing nothing.
    struct Lying(Vec<u64>);
    impl AudioUnit for Lying {
        fn render(&mut self, _: Option<[&[f32]; 2]>, _: [&mut [f32]; 2], _: f64) -> Result<(), i32> {
            Ok(())
        }
        fn set_clap_state(&mut self, _: &[u8]) -> bool {
            true
        }
        fn clap_state(&mut self, _: &mut [u8]) -> Option<u64> {
            (!self.0.is_empty()).then(|| self.0.remove(0))
        }
    }

    #[test]
    fn a_read_back_state_is_bounded_and_one_length() {
        let refused = |sizes: Vec<u64>, why: &str| {
            let error = saved_clap_state(&mut Lying(sizes)).unwrap_err();
            assert!(error.contains(why), "{error} lacks {why}");
        };
        refused(vec![MAX_CLAP_STATE + 1], "larger than 64 MiB");
        refused(vec![u64::MAX], "larger than");
        refused(vec![4, 5], "changed");
        assert_eq!(saved_clap_state(&mut Lying(vec![3, 3])), Ok(Some(vec![0; 3])));
        assert_eq!(saved_clap_state(&mut Lying(vec![3])), Ok(None), "gone between the reads");
        assert_eq!(saved_clap_state(&mut Lying(vec![])), Ok(None));
    }

    #[test]
    fn a_block_is_one_length_within_the_opened_frames() {
        let (mut l, mut r, i) = (vec![0.0f32; 64], vec![0.0f32; 64], vec![0.0f32; 64]);
        assert_eq!(stereo_frames(Some([&i, &i]), &[&mut l, &mut r], 64), Some(64));
        assert_eq!(stereo_frames(None, &[&mut l, &mut r], 63), None);
        assert_eq!(stereo_frames(Some([&i, &i[..63]]), &[&mut l, &mut r], 64), None);
        assert_eq!(stereo_frames(None, &[&mut l, &mut r[..63]], 64), None);
        assert_eq!(stereo_frames(None, &[&mut [], &mut []], 64), None, "no frames");
    }

    #[test]
    fn versions_order_by_their_numbers() {
        assert!(version_key("1.10") > version_key("1.9"));
        assert!(version_key("2") > version_key("1.99.99"));
        assert_eq!(version_key("1.x"), [1]);
        assert_eq!(version_key("1.10.0"), version_key("1.10"));
        assert_eq!(version_key(&"1.".repeat(100)).len(), 8, "bounded");
    }

    #[test]
    fn an_alias_file_reads_and_its_hostile_variants_are_refused() {
        let file = |entries: &str| format!(r#"{{"format": "oscairn.auv3-aliases", "version": 1, "aliases": [{entries}]}}"#);
        let diva = r#"{"clap": "com.u-he.diva", "type": "aumu", "subtype": "Diva", "manufacturer": "UHfx"}"#;
        assert_eq!(Aliases::parse(file(diva).as_bytes()), Ok(Aliases(vec![("com.u-he.diva".into(), au("aumu", "Diva", "UHfx"))])));
        assert_eq!(Aliases::parse(file("").as_bytes()), Ok(Aliases::default()));
        let refused = |text: &[u8], why: &str| {
            let error = Aliases::parse(text).unwrap_err();
            assert!(error.contains(why), "{error} lacks {why}");
        };
        refused(b"", "not valid JSON");
        refused(b"{", "");
        refused(b"[1]", "format");
        refused(&[b'"', 0xff, b'"'], "");
        refused(file(diva).replace("\"version\": 1", "\"version\": 2").as_bytes(), "version 1");
        refused(file(diva).replace("oscairn.auv3-aliases", "oscairn.profile").as_bytes(), "version 1");
        refused(br#"{"format": "oscairn.auv3-aliases", "version": 1, "aliases": {}}"#, "a list");
        refused(file(&format!("{diva}, {diva}")).as_bytes(), "named twice");
        refused(file(&diva.replace("Diva", "Div")).as_bytes(), "four characters");
        refused(file(&diva.replace("\"UHfx\"", "7")).as_bytes(), "manufacturer is text");
        refused(file(&diva.replace("com.u-he.diva", "")).as_bytes(), "CLAP ID");
        refused(file(&diva.replace("com.u-he.diva", &"a".repeat(256))).as_bytes(), "CLAP ID");
        refused(file(&diva.replace("com.u-he.diva", "a\\u0001")).as_bytes(), "CLAP ID");
        refused(file(&[r#"{"x": "#; 9].concat()).as_bytes(), "");
        let padded = |n: usize| format!("{}{}", file(diva), " ".repeat(n - file(diva).len()));
        assert!(Aliases::parse(padded(MAX_ALIAS_BYTES).as_bytes()).is_ok());
        refused(padded(MAX_ALIAS_BYTES + 1).as_bytes(), "larger than");
    }
}

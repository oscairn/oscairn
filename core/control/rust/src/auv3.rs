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

//! The theme's tokens from a theme file (docs/theme.schema.json, the shell's format): the colors and the three numbers
//! the elements read (docs/elements.md "Tokens"). A file is hostile: it is read to at most [`MAX_BYTES`], and one that
//! is not a theme, or whose read value is out of range, is refused whole, so the tokens in use stay.

use serde_json::Value;
use std::io::Read;
use std::path::Path;

/// A theme file is small; one larger is refused before it is parsed.
pub const MAX_BYTES: u64 = 64 * 1024;

/// A color as `0xRRGGBB`.
pub type Rgb = u32;

#[derive(Clone, Debug, PartialEq)]
pub struct Tokens {
    pub background: Rgb,
    pub surface: Rgb,
    pub raised: Rgb,
    pub border: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub on_accent: Rgb,
    pub positive: Rgb,
    pub danger: Rgb,
    pub warning: Rgb,
    pub focus: Rgb,
    /// Pixels, 0 to 16.
    pub radius: f32,
    /// A scale of paddings and gaps, 0.6 to 1.6.
    pub spacing: f32,
    /// A scale of type sizes, 0.8 to 1.4.
    pub font_scale: f32,
}

/// The warning color of a theme that names none (the shell's meters' yellow).
const WARNING: Rgb = 0xa78815;

impl Default for Tokens {
    /// Oscairn Dark (hosts/common/themes/oscairn-dark), the elements' look with no theme file.
    fn default() -> Tokens {
        Tokens {
            background: 0x111317,
            surface: 0x1D2127,
            raised: 0x2D333B,
            border: 0x4A535E,
            text: 0xF6F8FA,
            muted: 0xB4BDC8,
            accent: 0xFF9A45,
            on_accent: 0x000000,
            positive: 0x5AD9A4,
            danger: 0xFF6B63,
            warning: WARNING,
            focus: 0xFF9A45,
            radius: 6.,
            spacing: 1.,
            font_scale: 1.,
        }
    }
}

/// Reads a theme file (at most [`MAX_BYTES`]).
pub fn read(path: &Path) -> Result<Tokens, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut bytes)).map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("{}: larger than {MAX_BYTES} bytes", path.display()));
    }
    parse(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// The tokens of a theme file's text.
pub fn parse(bytes: &[u8]) -> Result<Tokens, String> {
    let theme: Value = serde_json::from_slice(bytes).map_err(|e| format!("not JSON: {e}"))?;
    if theme.get("version").and_then(Value::as_i64) != Some(7) {
        return Err("not a theme file of version 7".into());
    }
    let colors = theme.get("colors").ok_or("no colors")?;
    let color = |name: &str| -> Result<Option<Rgb>, String> {
        match colors.get(name) {
            None => Ok(None),
            Some(v) => hex(v).map(Some).ok_or_else(|| format!("colors.{name} is not #RRGGBB")),
        }
    };
    let required = |name: &str| color(name)?.ok_or_else(|| format!("no colors.{name}"));
    let number = |name: &str, low: f64, high: f64, default: f64| -> Result<f32, String> {
        match theme.get(name) {
            None => Ok(default as f32),
            Some(v) => v.as_f64().filter(|n| (low..=high).contains(n)).map(|n| n as f32).ok_or_else(|| format!("{name} is not a number from {low} to {high}")),
        }
    };
    let accent = required("accent")?;
    Ok(Tokens {
        background: required("background")?,
        surface: required("surface")?,
        raised: required("raised")?,
        border: required("border")?,
        text: required("text")?,
        muted: required("muted")?,
        accent,
        on_accent: contrasting(accent),
        positive: required("positive")?,
        danger: required("danger")?,
        warning: color("warning")?.unwrap_or(WARNING),
        focus: color("focus")?.unwrap_or(accent),
        radius: number("radius", 0., 16., 6.)?,
        spacing: number("spacing", 0.6, 1.6, 1.)?,
        font_scale: number("fontScale", 0.8, 1.4, 1.)?,
    })
}

fn hex(v: &Value) -> Option<Rgb> {
    let digits = v.as_str()?.strip_prefix('#')?;
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit())).then(|| u32::from_str_radix(digits, 16).ok())?
}

/// Black on a bright color, white on a dark one, by perceived brightness (the shell's `contrasting`).
pub fn contrasting(c: Rgb) -> Rgb {
    let f = |shift: u32| f64::from((c >> shift) & 0xff) / 255.;
    let brightness = (f(16).powi(2) * 0.241 + f(8).powi(2) * 0.691 + f(0).powi(2) * 0.068).sqrt();
    if brightness >= 0.5 {
        0x000000
    } else {
        0xffffff
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEMES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../hosts/common/themes");

    #[test]
    fn the_shells_dark_theme_is_the_default() {
        assert_eq!(read(&Path::new(THEMES).join("oscairn-dark/theme.json")).unwrap(), Tokens::default());
    }

    #[test]
    fn every_shipped_theme_reads() {
        for theme in ["oscairn-classic", "oscairn-block", "oscairn-dark", "oscairn-light"] {
            read(&Path::new(THEMES).join(theme).join("theme.json")).unwrap_or_else(|e| panic!("{theme}: {e}"));
        }
    }

    fn theme(edit: impl FnOnce(&mut Value)) -> Result<Tokens, String> {
        let mut v: Value = serde_json::from_slice(&std::fs::read(Path::new(THEMES).join("oscairn-dark/theme.json")).unwrap()).unwrap();
        edit(&mut v);
        parse(v.to_string().as_bytes())
    }

    #[test]
    fn optional_colors_and_derived_ones() {
        let t = theme(|v| {
            v["colors"]["accent"] = "#203040".into();
            v["colors"]["warning"] = "#ABCDEF".into();
        })
        .unwrap();
        assert_eq!((t.accent, t.on_accent, t.focus, t.warning), (0x203040, 0xffffff, 0x203040, 0xABCDEF));
        assert_eq!(theme(|v| v["colors"]["focus"] = "#010203".into()).unwrap().focus, 0x010203);
        assert_eq!(theme(|v| v["spacing"] = 1.5.into()).unwrap().spacing, 1.5);
    }

    #[test]
    fn a_bad_file_is_refused_whole() {
        for (what, edit) in [
            ("version", Box::new(|v: &mut Value| v["version"] = 6.into()) as Box<dyn FnOnce(&mut Value)>),
            ("missing color", Box::new(|v: &mut Value| drop(v["colors"].as_object_mut().unwrap().remove("text")))),
            ("short color", Box::new(|v: &mut Value| v["colors"]["text"] = "#FFF".into())),
            ("not hex", Box::new(|v: &mut Value| v["colors"]["text"] = "#GGGGGG".into())),
            ("signed hex", Box::new(|v: &mut Value| v["colors"]["text"] = "#+12345".into())),
            ("radius", Box::new(|v: &mut Value| v["radius"] = 17.into())),
            ("spacing", Box::new(|v: &mut Value| v["spacing"] = 0.5.into())),
            ("font scale", Box::new(|v: &mut Value| v["fontScale"] = "big".into())),
            ("warning", Box::new(|v: &mut Value| v["colors"]["warning"] = 3.into())),
        ] {
            assert!(theme(edit).is_err(), "{what} was taken");
        }
        assert!(parse(b"[1,2").is_err());
        assert!(parse(b"null").is_err());
    }

    /// docs/elements.md names every token the Slint elements have, so the spec and the implementation stay one.
    #[test]
    fn the_spec_names_every_token() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let slint = std::fs::read_to_string(root.join("slint/elements.slint")).unwrap();
        let spec = std::fs::read_to_string(root.join("../../docs/elements.md")).unwrap();
        let global = &slint[slint.find("export global Tokens {").unwrap()..];
        let global = &global[..global.find("\n}").unwrap()];
        let names: Vec<&str> = global.lines().filter_map(|l| l.split("property <").nth(1)?.split("> ").nth(1)?.split([':', ';']).next()).collect();
        assert!(names.len() > 30, "{names:?}");
        for name in names {
            assert!(spec.contains(&format!("`{name}`")), "docs/elements.md does not name the token {name}");
        }
    }

    #[test]
    fn a_large_file_is_refused_unread() {
        let path = std::env::temp_dir().join(format!("oscairn-elements-large-{}.json", std::process::id()));
        std::fs::write(&path, vec![b' '; MAX_BYTES as usize + 1]).unwrap();
        let refused = read(&path).unwrap_err();
        std::fs::remove_file(&path).unwrap();
        assert!(refused.contains("larger than"), "{refused}");
    }
}

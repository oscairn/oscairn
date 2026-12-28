// SPDX-License-Identifier: AGPL-3.0-or-later
//! A plugin's own UI as its manifest entry declares it (`plugins[].ui`, RFC 0048 "Screen sizes and fallback"): the UI
//! modules per platform, the modes with the sizes each works at, and whether the plugin prefers its own UI to the
//! generated editor; and the host's pick between them for the surface the shell offers.
use crate::json::{Obj, Value};
use crate::libraries::outside_libraries;
use crate::rules::{known_platform, plain_id, safe_path};
use crate::{refused, Result};
use std::fs;
use std::io::Read;
use std::path::Path;

pub const MAX_MODULES: usize = 8;
pub const MAX_MODES: usize = 8;
/// A mode's least or preferred side, in the units of a layout file's `min` (the shell's logical pixels).
pub const MAX_SIDE: u64 = 16_384;
/// A UI module's declared memory: at most 4 GiB.
pub const MAX_MODULE_MEMORY: u64 = 4 << 30;
/// The most a `ui` block read on its own takes (`Ui::read`).
pub const MAX_TEXT: usize = 64 * 1024;
/// The performance input a UI may ask for (RFC 0048 "Performance input for the UI").
pub const INPUTS: [&str; 5] = ["notes", "pedals", "wheels", "controls", "transport"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    pub platforms: Vec<String>,
    /// Its executable within the package, `{platform}` standing for the platform.
    pub path: String,
    /// Its declared memory in bytes; 0 for none.
    pub memory: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mode {
    pub id: String,
    pub min: (u32, u32),
    /// The size it is drawn best at; `min` when not given.
    pub preferred: (u32, u32),
    pub responsive: bool,
    /// Whether it declares a focus map (works without touch); without one it is shown touch-only.
    pub focus_map: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elements {
    Oscairn,
    Mixed,
    Custom,
}

impl Elements {
    pub fn name(self) -> &'static str {
        match self {
            Elements::Oscairn => "oscairn",
            Elements::Mixed => "mixed",
            Elements::Custom => "custom",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ui {
    pub modules: Vec<Module>,
    pub modes: Vec<Mode>,
    /// `prefer: "custom"`: its own UI opens first where a mode fits; else (the default) the generated editor does.
    pub prefer_custom: bool,
    /// None when the manifest does not say.
    pub elements: Option<Elements>,
    pub inputs: Vec<String>,
}

/// What the host shows for a plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// The plugin's own UI: `modes[mode]` run by `modules[module]`.
    Custom {
        mode: usize,
        module: usize,
    },
    Generated(Why),
}

/// Why the generated editor shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The plugin declares no UI of its own, or none built for this platform.
    NoUi,
    /// The plugin prefers the generated editor, or the person switched to it.
    Chosen,
    /// Its own UI has no mode as small as the surface: the editor's header says so in one calm line.
    TooSmall,
}

impl Why {
    /// The calm line in the generated editor's header, where there is one.
    pub fn line(self) -> Option<&'static str> {
        (self == Why::TooSmall).then_some("This plugin's own screen needs a larger display.")
    }
}

impl Ui {
    /// Reads a `ui` block kept apart from its manifest (an installed plugin's `ui.json`, `window.info`'s `ui`): under the
    /// same rules, at most `MAX_TEXT` bytes and nested as deep as the manifest's.
    pub fn read(text: &[u8], id: &str) -> Result<Ui> {
        if text.len() > MAX_TEXT {
            return Err(refused(format!("the UI of {id} is over 64 KiB")));
        }
        parse(&crate::json::parse(text, 16).map_err(|e| refused(format!("the UI of {id}: {e}")))?, id)
    }

    /// The block as the manifest writes it, which `read` reads back.
    pub fn text(&self) -> String {
        crate::write::ui_json(self).text()
    }

    /// The module built for `platform`.
    pub fn module(&self, platform: &str) -> Option<usize> {
        self.modules.iter().position(|m| m.platforms.iter().any(|p| p == platform))
    }

    /// The host's pick (RFC 0048 "The pick"): on `platform`, for a surface of `width` by `height` (the screen minus the
    /// top bar, or the desktop window, in the units of `min`), the first mode in the manifest's order whose `min`
    /// fits when the plugin prefers its own UI, else the generated editor. `toggled` is the view toggle, remembered per
    /// device: it turns the plugin's preference around. A mode never shows scaled down or cropped.
    pub fn pick(&self, platform: &str, width: u32, height: u32, toggled: bool) -> Pick {
        let Some(module) = self.module(platform).filter(|_| !self.modes.is_empty()) else { return Pick::Generated(Why::NoUi) };
        if self.prefer_custom == toggled {
            return Pick::Generated(Why::Chosen);
        }
        match self.modes.iter().position(|m| m.min.0 <= width && m.min.1 <= height) {
            Some(mode) => Pick::Custom { mode, module },
            None => Pick::Generated(Why::TooSmall),
        }
    }
}

/// A `ui` block read from its own file (oscairn-sign's `--ui`): at most 64 KiB of JSON.
pub fn read(text: &[u8], id: &str) -> Result<Ui> {
    if text.len() > 64 << 10 {
        return Err(refused(format!("the UI of {id} is over 64 KiB")));
    }
    parse(&crate::json::parse(text, 16).map_err(|e| refused(format!("the UI of {id} is not valid JSON: {e}")))?, id)
}

/// What is wrong with the UI module at `path` (its path for one platform) in `root`, the folder its build part is packed
/// from or staged in (RFC 0048 "Packaging, signing and versions"). Refused when it is not a regular file there or not a
/// program (a library or a script); else what it and the files in its folder load from outside the system's libraries
/// and their own, one line each as `outside_libraries` says it, empty when nothing.
pub fn module_problems(root: &Path, path: &str) -> std::result::Result<Vec<String>, String> {
    let file = root.join(path);
    if !fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
        return Err(format!("the UI module {path} is not a file"));
    }
    if !program(&file) {
        return Err(format!("the UI module {path} is not an executable program"));
    }
    let (folder, at) = match path.rsplit_once('/') {
        Some((dir, _)) => (root.join(dir), format!("{dir}/")),
        None => (root.to_owned(), String::new()),
    };
    let problems = outside_libraries(&folder).map_err(|e| format!("the UI module {path}: {e}"))?;
    Ok(problems.into_iter().map(|p| format!("{at}{p}")).collect())
}

/// Whether the file is an executable program by its header: an ELF executable (ET_EXEC, or ET_DYN as a position-independent
/// one is), a Mach-O MH_EXECUTE (a fat file by its first slice), or a Windows PE. The package keeps no file modes, so
/// the header is what says it runs.
fn program(file: &Path) -> bool {
    use std::io::{Seek, SeekFrom};
    // A u32 at `at`, big-endian or not; 0 past the end.
    let word = |b: &[u8], at: usize, big: bool| {
        b.get(at..at + 4).and_then(|w| <[u8; 4]>::try_from(w).ok()).map_or(0, |w| if big { u32::from_be_bytes(w) } else { u32::from_le_bytes(w) })
    };
    let mach_o = |b: &[u8]| match word(b, 0, true) {
        0xfeed_face | 0xfeed_facf => word(b, 12, true) == 2,
        0xcefa_edfe | 0xcffa_edfe => word(b, 12, false) == 2,
        _ => false,
    };
    let mut head = [0u8; 32];
    let Ok(mut f) = fs::File::open(file) else { return false };
    if f.read_exact(&mut head).is_err() {
        return false;
    }
    match word(&head, 0, true) {
        0x7f45_4c46 => {
            // e_type, two bytes at 16 in the file's byte order (EI_DATA 2: big-endian).
            let kind = if head[5] == 2 { u16::from_be_bytes([head[16], head[17]]) } else { u16::from_le_bytes([head[16], head[17]]) };
            kind == 2 || kind == 3
        }
        0xcafe_babe | 0xcafe_babf => {
            // The first slice's offset, at 16 in a 32-bit fat_arch and a 64-bit one (a u64) alike.
            let offset = if word(&head, 0, true) == 0xcafe_babe {
                u64::from(word(&head, 16, true))
            } else {
                u64::from(word(&head, 16, true)) << 32 | u64::from(word(&head, 20, true))
            };
            let mut slice = [0u8; 16];
            (1..=64).contains(&word(&head, 4, true)) && f.seek(SeekFrom::Start(offset)).and_then(|_| f.read_exact(&mut slice)).is_ok() && mach_o(&slice)
        }
        _ => mach_o(&head) || head.starts_with(b"MZ"),
    }
}

/// The host's pick for a plugin with or without a `ui` block: one without has only the generated editor.
pub fn pick(ui: Option<&Ui>, platform: &str, width: u32, height: u32, toggled: bool) -> Pick {
    ui.map_or(Pick::Generated(Why::NoUi), |u| u.pick(platform, width, height, toggled))
}

fn flag(o: &Obj, key: &str, what: &str) -> Result<bool> {
    match o.get(key) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(refused(format!("{what}: `{key}` is not true or false"))),
    }
}

fn size(v: Option<&Value>, what: &str) -> Result<Option<(u32, u32)>> {
    let Some(v) = v else { return Ok(None) };
    let side = |x: &Value| x.as_u64().filter(|n| (1..=MAX_SIDE).contains(n)).map(|n| n as u32);
    if let Value::Array(a) = v {
        if let [w, h] = a.as_slice() {
            if let (Some(w), Some(h)) = (side(w), side(h)) {
                return Ok(Some((w, h)));
            }
        }
    }
    Err(refused(format!("{what}: a size is a width and a height, each 1 to 16,384")))
}

/// Reads a plugin's `ui` block, `id` naming the plugin in what is refused.
pub(crate) fn parse(v: &Value, id: &str) -> Result<Ui> {
    let what = format!("the UI of {id}");
    let o = Obj::new(v, &what, &["modules", "modes", "prefer", "elements", "inputs"])?;
    let mut ui = Ui { modules: Vec::new(), modes: Vec::new(), prefer_custom: false, elements: None, inputs: Vec::new() };
    let modules = o.opt_array("modules")?;
    if modules.len() > MAX_MODULES {
        return Err(refused(format!("{what} has more than 8 modules")));
    }
    for m in modules {
        let m = Obj::new(m, &what, &["platforms", "path", "memory"])?;
        let platforms = m.array("platforms")?;
        if platforms.is_empty() || platforms.len() > crate::rules::PLATFORMS.len() {
            return Err(refused(format!("{what}: a module names 1 to 5 platforms")));
        }
        let path = m.str("path")?.to_owned();
        let memory = match m.get("memory") {
            None => 0,
            Some(x) => x.as_u64().filter(|n| *n <= MAX_MODULE_MEMORY).ok_or_else(|| refused(format!("{what}: a module's memory is 0 to 4 GiB")))?,
        };
        let mut module = Module { platforms: Vec::new(), path, memory };
        for p in platforms {
            let p = p.as_str().filter(|p| known_platform(p)).ok_or_else(|| refused(format!("{what}: a module's platform is not one Oscairn builds for")))?;
            if module.platforms.iter().any(|q| q == p) || ui.module(p).is_some() {
                return Err(refused(format!("{what}: two modules for {p}")));
            }
            // Under ui/: a build part holds its bundle, Layouts/ and ui/ only.
            if !module.path.starts_with("ui/") || !safe_path(&module.path.replace("{platform}", p)) {
                return Err(refused(format!("{what}: a module's path is not a plain path within the package's ui/ folder")));
            }
            module.platforms.push(p.to_owned());
        }
        ui.modules.push(module);
    }
    let modes = o.opt_array("modes")?;
    if modes.len() > MAX_MODES {
        return Err(refused(format!("{what} has more than 8 modes")));
    }
    for m in modes {
        let m = Obj::new(m, &what, &["id", "min", "preferred", "responsive", "focusMap"])?;
        let mode_id = m.str("id")?.to_owned();
        if !plain_id(&mode_id) || ui.modes.iter().any(|x| x.id == mode_id) {
            return Err(refused(format!("{what}: a mode's id is wrong or named twice: {mode_id}")));
        }
        let min = size(m.get("min"), &what)?.ok_or_else(|| refused(format!("{what}: the mode {mode_id} has no min")))?;
        let preferred = size(m.get("preferred"), &what)?.unwrap_or(min);
        if preferred.0 < min.0 || preferred.1 < min.1 {
            return Err(refused(format!("{what}: the mode {mode_id} prefers a size below its min")));
        }
        ui.modes.push(Mode { id: mode_id, min, preferred, responsive: flag(&m, "responsive", &what)?, focus_map: flag(&m, "focusMap", &what)? });
    }
    if ui.modes.is_empty() != ui.modules.is_empty() {
        return Err(refused(format!("{what}: modes need a module, and a module needs modes")));
    }
    ui.prefer_custom = match o.opt_str("prefer")? {
        None | Some("generated") => false,
        Some("custom") => true,
        Some(_) => return Err(refused(format!("{what}: `prefer` is custom or generated"))),
    };
    ui.elements = match o.opt_str("elements")? {
        None => None,
        Some(e) => Some(
            [Elements::Oscairn, Elements::Mixed, Elements::Custom]
                .into_iter()
                .find(|x| x.name() == e)
                .ok_or_else(|| refused(format!("{what}: `elements` is oscairn, mixed or custom")))?,
        ),
    };
    for i in o.opt_array("inputs")? {
        let i = i
            .as_str()
            .filter(|i| INPUTS.contains(i))
            .ok_or_else(|| refused(format!("{what}: an input is one of notes, pedals, wheels, controls and transport")))?;
        if ui.inputs.iter().any(|x| x == i) {
            return Err(refused(format!("{what}: the input {i} named twice")));
        }
        ui.inputs.push(i.to_owned());
    }
    Ok(ui)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Ui> {
        parse(&crate::json::parse(text.as_bytes(), 16).unwrap(), "org.example.vocal")
    }

    const VOCAL: &str = r#"{
        "modules": [{ "platforms": ["linux-arm64", "macos-arm64"], "path": "ui/{platform}/vocal-ui", "memory": 80000000 }],
        "modes": [
            { "id": "full", "min": [960, 560], "preferred": [1280, 660], "responsive": true, "focusMap": true },
            { "id": "compact", "min": [480, 270], "responsive": true, "focusMap": true }
        ],
        "prefer": "custom", "elements": "mixed", "inputs": ["notes", "wheels"]
    }"#;

    #[test]
    fn the_rfc_example_reads() {
        let ui = read(VOCAL).unwrap();
        assert_eq!(ui.modules[0].platforms, ["linux-arm64", "macos-arm64"]);
        assert_eq!((ui.modules[0].path.as_str(), ui.modules[0].memory), ("ui/{platform}/vocal-ui", 80_000_000));
        assert_eq!(ui.modes[0], Mode { id: "full".into(), min: (960, 560), preferred: (1280, 660), responsive: true, focus_map: true });
        assert_eq!((ui.modes[1].preferred, ui.modes[1].responsive), ((480, 270), true));
        assert_eq!((ui.prefer_custom, ui.elements, ui.inputs.clone()), (true, Some(Elements::Mixed), vec!["notes".to_owned(), "wheels".to_owned()]));
        // Everything optional left out: no UI of its own, the generated editor preferred.
        let empty = read("{}").unwrap();
        assert_eq!((empty.modes.len(), empty.prefer_custom, empty.elements), (0, false, None));
    }

    #[test]
    fn every_ui_rule_refuses() {
        let module = r#""modules": [{ "platforms": ["linux-arm64"], "path": "ui/a" }]"#;
        let mode = r#""modes": [{ "id": "full", "min": [960, 560] }]"#;
        let cases = [
            (format!(r#"{{ {module}, {mode}, "theme": 1 }}"#), "a field the format does not have: theme"),
            (format!(r#"{{ {module}, "modes": [{{ "id": "full", "min": [960, 560], "scale": 2 }}] }}"#), "a field the format does not have: scale"),
            (format!(r#"{{ {module} }}"#), "modes need a module"),
            (format!(r#"{{ {mode} }}"#), "modes need a module"),
            (format!(r#"{{ "modules": [{{ "platforms": ["amiga"], "path": "ui/a" }}], {mode} }}"#), "not one Oscairn builds for"),
            (format!(r#"{{ "modules": [{{ "platforms": [], "path": "ui/a" }}], {mode} }}"#), "1 to 5 platforms"),
            (format!(r#"{{ "modules": [{{ "platforms": ["linux-arm64", "linux-arm64"], "path": "ui/a" }}], {mode} }}"#), "two modules for linux-arm64"),
            (
                format!(r#"{{ "modules": [{{ "platforms": ["linux-arm64"], "path": "ui/a" }}, {{ "platforms": ["linux-arm64"], "path": "ui/b" }}], {mode} }}"#),
                "two modules for",
            ),
            (format!(r#"{{ "modules": [{{ "platforms": ["linux-arm64"], "path": "../ui" }}], {mode} }}"#), "not a plain path"),
            (format!(r#"{{ "modules": [{{ "platforms": ["linux-arm64"], "path": "/ui" }}], {mode} }}"#), "not a plain path"),
            (format!(r#"{{ "modules": [{{ "platforms": ["linux-arm64"], "path": "bin/a" }}], {mode} }}"#), "within the package's ui/ folder"),
            (format!(r#"{{ "modules": [{{ "platforms": ["linux-arm64"], "path": "ui/{{platform}}/../a" }}], {mode} }}"#), "not a plain path"),
            (format!(r#"{{ "modules": [{{ "platforms": ["linux-arm64"], "path": "ui/a", "memory": 5000000000 }}], {mode} }}"#), "0 to 4 GiB"),
            (format!(r#"{{ "modules": [{{ "platforms": ["linux-arm64"] }}], {mode} }}"#), "`path` is missing"),
            (format!(r#"{{ {module}, "modes": [{{ "id": "full" }}] }}"#), "has no min"),
            (format!(r#"{{ {module}, "modes": [{{ "id": "full", "min": [0, 270] }}] }}"#), "each 1 to 16,384"),
            (format!(r#"{{ {module}, "modes": [{{ "id": "full", "min": [480, 16385] }}] }}"#), "each 1 to 16,384"),
            (format!(r#"{{ {module}, "modes": [{{ "id": "full", "min": [480] }}] }}"#), "each 1 to 16,384"),
            (format!(r#"{{ {module}, "modes": [{{ "id": "full", "min": [480.5, 270] }}] }}"#), "each 1 to 16,384"),
            (format!(r#"{{ {module}, "modes": [{{ "id": "full", "min": [960, 560], "preferred": [900, 600] }}] }}"#), "below its min"),
            (format!(r#"{{ {module}, "modes": [{{ "id": "a b", "min": [1, 1] }}] }}"#), "a mode's id is wrong"),
            (format!(r#"{{ {module}, "modes": [{{ "id": "a", "min": [1, 1] }}, {{ "id": "a", "min": [1, 1] }}] }}"#), "named twice: a"),
            (format!(r#"{{ {module}, "modes": [{{ "id": "a", "min": [1, 1], "focusMap": "yes" }}] }}"#), "not true or false"),
            (
                format!(r#"{{ {module}, "modes": [{}] }}"#, (0..9).map(|n| format!(r#"{{ "id": "m{n}", "min": [1, 1] }}"#)).collect::<Vec<_>>().join(",")),
                "more than 8 modes",
            ),
            (
                format!(r#"{{ "modules": [{}], {mode} }}"#, (0..9).map(|_| r#"{ "platforms": ["linux-arm64"], "path": "a" }"#).collect::<Vec<_>>().join(",")),
                "more than 8 modules",
            ),
            (format!(r#"{{ {module}, {mode}, "prefer": "own" }}"#), "custom or generated"),
            (format!(r#"{{ {module}, {mode}, "elements": "qt" }}"#), "oscairn, mixed or custom"),
            (format!(r#"{{ {module}, {mode}, "inputs": ["audio"] }}"#), "an input is one of"),
            (format!(r#"{{ {module}, {mode}, "inputs": ["notes", "notes"] }}"#), "notes named twice"),
            ("[]".to_owned(), "is not an object"),
        ];
        for (text, why) in cases {
            let e = read(&text).expect_err(&text);
            assert!(format!("{e:?}").contains(why), "{text}: {e:?} does not say {why}");
        }
    }

    #[test]
    fn a_block_kept_apart_reads_back_the_same() {
        let ui = read(VOCAL).unwrap();
        assert_eq!(Ui::read(ui.text().as_bytes(), "org.example.vocal").unwrap(), ui);
        // Hostile text kept apart is refused, not trusted for having been written by an install.
        assert!(Ui::read(b"{\"modes\":", "x").is_err());
        assert!(Ui::read(r#"{"prefer":"own"}"#.as_bytes(), "x").is_err());
        assert!(Ui::read(&vec![b' '; MAX_TEXT + 1], "x").is_err());
    }

    #[test]
    fn the_pick_across_screens() {
        let ui = read(VOCAL).unwrap();
        // Desktop at a large window, the FANTOM's 1280 by 720 minus the top bar: the full mode.
        assert_eq!(ui.pick("macos-arm64", 1920, 1080, false), Pick::Custom { mode: 0, module: 0 });
        assert_eq!(ui.pick("linux-arm64", 1280, 660, false), Pick::Custom { mode: 0, module: 0 });
        // A Compact screen: the compact mode; exactly its min still fits.
        assert_eq!(ui.pick("linux-arm64", 800, 440, false), Pick::Custom { mode: 1, module: 0 });
        assert_eq!(ui.pick("linux-arm64", 480, 270, false), Pick::Custom { mode: 1, module: 0 });
        // Below every mode, by either side: the generated editor and its calm line, never a scaled UI.
        assert_eq!(ui.pick("linux-arm64", 479, 400, false), Pick::Generated(Why::TooSmall));
        assert_eq!(ui.pick("linux-arm64", 960, 269, false), Pick::Generated(Why::TooSmall));
        assert_eq!(Why::TooSmall.line(), Some("This plugin's own screen needs a larger display."));
        // The view toggle goes to the generated editor, with no line.
        assert_eq!(ui.pick("linux-arm64", 1280, 660, true), Pick::Generated(Why::Chosen));
        assert_eq!(Why::Chosen.line(), None);
        // No module for this platform, no ui block at all: the generated editor only.
        assert_eq!(ui.pick("windows-x86_64", 1920, 1080, false), Pick::Generated(Why::NoUi));
        assert_eq!(pick(None, "linux-arm64", 1920, 1080, false), Pick::Generated(Why::NoUi));
        assert_eq!(pick(None, "linux-arm64", 1920, 1080, true), Pick::Generated(Why::NoUi));
        // A plugin that prefers the generated editor: its own UI by the toggle only, under the same size rule.
        let plain = Ui { prefer_custom: false, ..ui.clone() };
        assert_eq!(plain.pick("linux-arm64", 1280, 660, false), Pick::Generated(Why::Chosen));
        assert_eq!(plain.pick("linux-arm64", 1280, 660, true), Pick::Custom { mode: 0, module: 0 });
        assert_eq!(plain.pick("linux-arm64", 300, 200, true), Pick::Generated(Why::TooSmall));
        // The manifest's order decides, not the size: a compact mode listed first wins where both fit.
        let reversed = Ui { modes: ui.modes.iter().rev().cloned().collect(), ..ui.clone() };
        assert_eq!(reversed.pick("linux-arm64", 1280, 660, false), Pick::Custom { mode: 0, module: 0 });
        assert_eq!(reversed.modes[0].id, "compact");
    }
}

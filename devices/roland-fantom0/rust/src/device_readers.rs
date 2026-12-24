// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The FANTOM-0's panel and keys for a Rust engine host, ported from
// devices/roland-fantom0/src/DeviceReaders.cpp, since deleted:
// `openPanel`, `openKeyboard`, `panelLamps` and `openInputKeys` around the readers of this crate.

use std::ffi::{CString, OsStr};
use std::io::{Read, Write};
use std::os::raw::{c_char, c_int, c_ulong};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::panel_reader::atoi;
use crate::{resolve_lamps, ControlInput, InputKind, LampSet, Lamps, LinkReader, Navigation, PanelEvent, PanelMap, PanelReader, MAX_MAP, PANEL_HOLDER_SOCKET};

impl PanelMap {
    /// The map file at `path`; `Err` says why it is unreadable or refused. Reads no more than a map may hold.
    pub fn load(path: &Path) -> Result<PanelMap, String> {
        let mut text = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(MAX_MAP as u64 + 1).read_to_end(&mut text))
            .map_err(|e| format!("cannot read the panel map {}: {e}", path.display()))?;
        if text.len() > MAX_MAP {
            return Err("panel map: larger than 256 KiB".into()); // as `parse` says it, before a character cut at the limit
        }
        PanelMap::parse(std::str::from_utf8(&text).map_err(|_| "panel map: Invalid UTF-8")?)
    }
}

/// The panel at `device`, its messages decoded through the map file `map`, on the reader's thread:
/// each control played by identity through `play`, one the map gives a list navigation through
/// `navigate` instead, and a pad ("pad:N") through `pad` by its index from 0. The device is the
/// panel holder's (docs/fantom-0.md, "The panel holder"): this attaches to it.
pub fn open_panel(
    device: &str,
    map: &Path,
    play: impl FnMut(&str, ControlInput) + Send + 'static,
    pad: impl FnMut(u32, bool) + Send + 'static,
    navigate: impl FnMut(&str, ControlInput, Navigation) + Send + 'static,
) -> Result<PanelReader, String> {
    let map = PanelMap::load(map)?;
    let _ = writeln!(std::io::stderr(), "oscairn: panel: {device} through the panel holder at {PANEL_HOLDER_SOCKET}");
    Ok(PanelReader::from_socket(PANEL_HOLDER_SOCKET, map, route(play, pad, navigate), PanelReader::standard_error, None))
}

fn route(
    mut play: impl FnMut(&str, ControlInput),
    mut pad: impl FnMut(u32, bool),
    mut navigate: impl FnMut(&str, ControlInput, Navigation),
) -> impl FnMut(PanelEvent) {
    move |e| {
        if e.control.is_empty() || e.chatter {
            return;
        }
        if let Some(number) = e.control.strip_prefix("pad:") {
            let number = atoi(number);
            if number >= 1 && e.input.kind == InputKind::Switch {
                pad(number as u32 - 1, e.input.value >= 0.5);
            }
        } else if let Some(navigation) = e.navigation {
            navigate(&e.control, e.input, navigation);
        } else {
            play(&e.control, e.input);
        }
    }
}

/// The keyboard at `device`, each MIDI message handed over by input (an index into
/// `keyboard_inputs`) on the reader's thread. With `local_off`, the instrument's own sound engine
/// is told Local Switch off once, when the device is first opened.
pub fn open_keyboard(device: &str, play: impl FnMut(usize, &[u8]) + Send + 'static, local_off: bool) -> LinkReader {
    // A cold start: oscairn-fantom-start --cold sets it to selector 2's value (`linux_up`).
    let cold = std::env::var_os("OSCAIRN_BMC_COLD").and_then(|v| cold_value(&v));
    let log = |line: &str| {
        let _ = writeln!(std::io::stderr(), "oscairn: keys: {line}");
    };
    LinkReader::new(device, play, log, Duration::from_millis(500), local_off, cold)
}

/// The value as the C++'s `strtoul` reads it; none when it is empty.
fn cold_value(text: &OsStr) -> Option<u32> {
    extern "C" {
        fn strtoul(text: *const c_char, end: *mut *mut c_char, base: c_int) -> c_ulong;
    }
    if text.is_empty() {
        return None;
    }
    let text = CString::new(text.as_bytes()).ok()?;
    // SAFETY: a NUL-terminated string that outlives the call; no end pointer is asked for.
    Some(unsafe { strtoul(text.as_ptr(), std::ptr::null_mut(), 10) } as u32)
}

/// The lamps set by one call and the controls the map has no lamp for (`Control::Lamps`), or why
/// the call was refused whole.
pub type LampsSet = Result<(u32, Vec<String>), String>;

/// The panel's button lamps, set through `keyboard` (`open_keyboard`'s: the lamps go over the same
/// link), each by its control's name in the panel map file `map` or by number. The lamps not written,
/// and all of them once the link has been opened again, are sent again by the calls that follow, so a
/// host calls it with none on its tick. For the control thread only: it writes to the device.
pub fn panel_lamps(map: &Path, keyboard: Arc<LinkReader>) -> Result<impl FnMut(&[LampSet]) -> LampsSet + Send + 'static, String> {
    let map = PanelMap::load(map)?;
    let start = Instant::now();
    let link = Arc::clone(&keyboard);
    let mut lamps = Lamps::new(move |frame: &[u8; 12]| link.send(frame), 200.0);
    let mut opened = 0;
    Ok(move |set: &[LampSet]| {
        let now = keyboard.stats().opened;
        if std::mem::replace(&mut opened, now) != now {
            lamps.forget();
        }
        let (numbers, unknown) = if set.is_empty() { Default::default() } else { resolve_lamps(&map, set) };
        match u32::try_from(lamps.set(&numbers, start.elapsed().as_secs_f64())) {
            Ok(sent) => Ok((sent, unknown)),
            Err(_) => Err("Too many lamp changes at once; none set".into()),
        }
    })
}

/// Keys of the Linux input device named `name` (a profile's `inputKeys`: on the FANTOM-0,
/// gpio-keys' WRITE, MENU and TEMPO), each code in `keys` played by its function name as a switch
/// on the reader's thread.
#[cfg(target_os = "linux")] // evdev is Linux's
pub fn open_input_keys(name: &str, keys: std::collections::BTreeMap<u16, String>, play: impl FnMut(&str, ControlInput) + Send + 'static) -> crate::InputKeys {
    let _ = writeln!(std::io::stderr(), "oscairn: input keys: {} keys of {name}", keys.len());
    let log = |line: &str| {
        let _ = writeln!(std::io::stderr(), "oscairn: input keys: {line}");
    };
    crate::InputKeys::open(name, keys, play, log, "/dev/input")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Kind};
    use std::cell::RefCell;

    #[test]
    fn a_panel_event_goes_where_the_cpp_sends_it() {
        let heard = RefCell::new(Vec::new());
        let mut sink = route(
            |c, i| heard.borrow_mut().push(format!("play {c} {}", i.value)),
            |n, on| heard.borrow_mut().push(format!("pad {n} {on}")),
            |c, i, n| heard.borrow_mut().push(format!("navigate {c} {} {}", i.value, n.steps)),
        );
        let event = |control: &str, kind, value| PanelEvent {
            raw: [0; 4],
            kind: Kind::SwitchOn,
            id: 0,
            value: 0,
            control: control.into(),
            input: ControlInput { kind, value },
            chatter: false,
            navigation: None,
        };
        let navigation = Some(Navigation { action: Action::Move, pane: 1, steps: 4 });
        sink(event("", InputKind::Switch, 1.0)); // no control
        sink(PanelEvent { chatter: true, ..event("fader:1", InputKind::Absolute, 0.25) });
        sink(event("fader:1", InputKind::Absolute, 0.25));
        sink(event("pad:1", InputKind::Switch, 1.0));
        sink(event("pad:16", InputKind::Switch, 0.0));
        sink(event("pad:0", InputKind::Switch, 1.0)); // no such pad
        sink(event("pad:x", InputKind::Switch, 1.0));
        sink(event("pad:1", InputKind::Absolute, 1.0)); // not a press
        sink(PanelEvent { navigation, ..event("pad:2", InputKind::Switch, 1.0) }); // a pad first
        sink(PanelEvent { navigation, ..event("dial", InputKind::Relative, 0.5) });
        drop(sink);
        assert_eq!(heard.into_inner(), ["play fader:1 0.25", "pad 0 true", "pad 15 false", "pad 1 true", "navigate dial 0.5 4"]);
    }

    #[test]
    fn the_cold_value_reads_as_strtoul_does() {
        for (text, value) in [("", None), ("2", Some(2)), (" 7x", Some(7)), ("x", Some(0)), ("-1", Some(u32::MAX)), ("99999999999999999999999", Some(u32::MAX))]
        {
            assert_eq!(cold_value(OsStr::new(text)), value, "{text:?}");
        }
    }

    #[test]
    fn a_map_file_is_read_within_its_limit() {
        let path = std::env::temp_dir().join(format!("oscairn-panel-map-{}.json", std::process::id()));
        let load = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            PanelMap::load(&path).map(|m| m.controls.len())
        };
        let shipped = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../panels/fantom-07.json")).unwrap();
        assert!(load(&shipped).unwrap() > 0);
        assert_eq!(load(b"\"\xff\"").unwrap_err(), "panel map: Invalid UTF-8");
        assert_eq!(load("\u{e9}".repeat(MAX_MAP).as_bytes()).unwrap_err(), "panel map: larger than 256 KiB");
        std::fs::remove_file(&path).unwrap();
        assert!(PanelMap::load(&path).unwrap_err().starts_with("cannot read the panel map "));
        // It never ends: read to the limit, not into all of memory.
        assert_eq!(PanelMap::load(Path::new("/dev/zero")).unwrap_err(), "panel map: larger than 256 KiB");
    }
}

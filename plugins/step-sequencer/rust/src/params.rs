// SPDX-License-Identifier: AGPL-3.0-or-later
//! The parameters: their ids (plugins/README.md, "Step Sequencer"), ranges, defaults and names. A host's saved values
//! are kept by id, so no id may change its meaning.
use oscairn_plugin::clap_sys::ext::params::{CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED};

pub const TRACKS: u32 = 2;
pub const PATTERNS: u32 = 2;
pub const STEPS: u32 = 16;
pub const REQUESTED_PATTERN: u32 = 1;
pub const ACTIVE_PATTERN: u32 = 2;
const PER_TRACK: u32 = 1 + 3 * STEPS;
pub const COUNT: u32 = 2 + 4 * TRACKS + PATTERNS * TRACKS * PER_TRACK;

#[derive(Clone, Copy)]
pub enum StepKind {
    On = 1,
    Note = 2,
    Lock = 3,
}

pub const fn channel(track: u32) -> u32 {
    10 + track * 10
}
pub const fn mute(track: u32) -> u32 {
    11 + track * 10
}
pub const fn playhead(track: u32) -> u32 {
    12 + track * 10
}
pub const fn lock_scope(track: u32) -> u32 {
    13 + track * 10
}
pub const fn length(pattern: u32, track: u32) -> u32 {
    pattern * 10000 + track * 1000 + 50
}
pub const fn step(pattern: u32, track: u32, kind: StepKind, index: u32) -> u32 {
    pattern * 10000 + track * 1000 + kind as u32 * 100 + index
}

/// The id of the parameter at `index` (below [`COUNT`]).
pub fn id(index: u32) -> u32 {
    if index < 2 {
        return index + 1;
    }
    let index = index - 2;
    if index < 4 * TRACKS {
        return channel(index / 4) + index % 4;
    }
    let index = index - 4 * TRACKS;
    let (bank, member) = (index / PER_TRACK, index % PER_TRACK);
    let base = bank / TRACKS * 10000 + bank % TRACKS * 1000;
    match member {
        0 => base + 50,
        _ => base + ((member - 1) / STEPS + 1) * 100 + (member - 1) % STEPS,
    }
}

/// Where parameter `id` is in the list: the audio thread asks for every value it reads, so by arithmetic, not a search.
pub fn index(id: u32) -> Option<usize> {
    let index = match id {
        1 | 2 => id - 1,
        10..=13 | 20..=23 => 2 + (id / 10 - 1) * 4 + id % 10,
        _ => {
            let (pattern, track, rest) = (id / 10000, id / 1000 % 10, id % 1000);
            let member = match (rest / 100, rest % 100) {
                (0, 50) => 0,
                (kind @ 1..=3, step) if step < STEPS => 1 + (kind - 1) * STEPS + step,
                _ => return None,
            };
            if pattern >= PATTERNS || track >= TRACKS {
                return None;
            }
            2 + 4 * TRACKS + (pattern * TRACKS + track) * PER_TRACK + member
        }
    };
    Some(index as usize)
}

const NOTES: [i16; STEPS as usize] = [45, 57, 52, 57, 48, 60, 55, 60, 43, 55, 50, 55, 47, 59, 52, 59];
const LOCKS: [f64; STEPS as usize] = [0.8, 0.2, 0.5, 0.35, 0.8, 0.2, 0.5, 0.35, 0.65, 0.15, 0.4, 0.25, 0.65, 0.15, 0.4, 0.25];

/// A parameter's CLAP flags, range and default.
pub struct Spec {
    pub flags: u32,
    pub min: f64,
    pub max: f64,
    pub default: f64,
}

impl Spec {
    pub fn is_stepped(&self) -> bool {
        self.flags & CLAP_PARAM_IS_STEPPED != 0
    }
    pub fn is_read_only(&self) -> bool {
        self.flags & CLAP_PARAM_IS_READONLY != 0
    }
    /// A finite value brought into the range, then to a whole step.
    pub fn clamp(&self, value: f64) -> f64 {
        let value = value.clamp(self.min, self.max);
        if self.is_stepped() {
            value.round()
        } else {
            value
        }
    }
}

/// The parameter at `index`. For any thread: nothing here allocates.
pub fn spec(index: u32) -> Option<Spec> {
    const EDITED: u32 = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
    const SHOWN: u32 = CLAP_PARAM_IS_READONLY | CLAP_PARAM_IS_STEPPED;
    if index >= COUNT {
        return None;
    }
    let (flags, min, max, default) = if index < 2 {
        (if index == 0 { EDITED } else { SHOWN }, 0.0, 1.0, 0.0)
    } else if index < 2 + 4 * TRACKS {
        let (track, kind) = ((index - 2) / 4, (index - 2) % 4);
        match kind {
            0 => (EDITED, 0.0, 15.0, f64::from(track)),
            1 => (EDITED, 0.0, 1.0, f64::from(track.min(1))),
            2 => (SHOWN, -1.0, 15.0, -1.0),
            _ => (EDITED, 0.0, 1.0, 0.0),
        }
    } else {
        let index = index - 2 - 4 * TRACKS;
        let (bank, member) = (index / PER_TRACK, index % PER_TRACK);
        let (pattern, track) = (bank / TRACKS, bank % TRACKS);
        if member == 0 {
            (EDITED, 1.0, f64::from(STEPS), f64::from(STEPS))
        } else {
            let step = ((member - 1) % STEPS) as usize;
            match (member - 1) / STEPS {
                0 => (EDITED, 0.0, 1.0, 1.0),
                1 => (EDITED, 0.0, 127.0, f64::from(NOTES[step]) + f64::from(12 * track + 5 * pattern)),
                _ => (CLAP_PARAM_IS_AUTOMATABLE, 0.0, 1.0, LOCKS[step]),
            }
        }
    };
    Some(Spec { flags, min, max, default })
}

/// [main-thread] The module path and name of the parameter at `index` (below [`COUNT`]).
pub fn names(index: u32) -> (String, String) {
    if index < 2 {
        return (String::new(), if index == 0 { "Launch pattern" } else { "Playing pattern" }.into());
    }
    let index = index - 2;
    if index < 4 * TRACKS {
        let name = ["MIDI channel", "Mute", "Playing step", "Channel-scoped locks"][(index % 4) as usize];
        return (format!("Track {}", index / 4 + 1), name.into());
    }
    let index = index - 4 * TRACKS;
    let (bank, member) = (index / PER_TRACK, index % PER_TRACK);
    let module = format!("Pattern {}/Track {}", if bank / TRACKS == 0 { 'A' } else { 'B' }, bank % TRACKS + 1);
    if member == 0 {
        return (module, "Length".into());
    }
    let kind = ["On", "Note", "Lock"][((member - 1) / STEPS) as usize];
    (module, format!("Step {} {kind}", (member - 1) % STEPS + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_id_leads_back_to_its_place_and_no_other_does() {
        let ids: Vec<u32> = (0..COUNT).map(id).collect();
        for other in (0..40_000).chain([u32::MAX]) {
            assert_eq!(index(other), ids.iter().position(|&i| i == other), "id {other}");
        }
        assert_eq!(id(index(step(1, 0, StepKind::Lock, 15)).unwrap() as u32), 10315);
    }

    /// plugins/README.md's table and counts name every parameter there is.
    #[test]
    fn the_documented_ids_are_the_parameters() {
        let readme = include_str!("../../../README.md").replace("\r\n", "\n"); // a Windows checkout's line ends
        let section = readme.split("\n## ").find(|s| s.starts_with("Step Sequencer ")).unwrap();
        assert!(section.starts_with(&format!("Step Sequencer {}\n", env!("CARGO_PKG_VERSION"))));
        let mut documented = Vec::new();
        for row in section.lines().filter_map(|l| l.strip_prefix("| ")) {
            let formula = row.split(" |").next().unwrap().trim_matches('`');
            let terms: Vec<&str> = formula.split(" + ").collect();
            let of = |p: u32, t: u32, i: u32| -> Option<u32> {
                terms
                    .iter()
                    .map(|term| match *term {
                        "10000*p" => Some(10000 * p),
                        "1000*t" => Some(1000 * t),
                        "10*t" => Some(10 * t),
                        "i" => Some(i),
                        number => number.parse().ok(),
                    })
                    .sum()
            };
            for (p, t, i) in (0..PATTERNS).flat_map(|p| (0..TRACKS).flat_map(move |t| (0..STEPS).map(move |i| (p, t, i)))) {
                documented.extend(of(p, t, i));
            }
        }
        documented.sort_unstable();
        documented.dedup();
        let mut ids: Vec<u32> = (0..COUNT).map(id).collect();
        ids.sort_unstable();
        assert_eq!(documented, ids);
        let writable = (0..COUNT).filter(|&i| !spec(i).unwrap().is_read_only()).count();
        assert!(section.contains(&format!("There are {COUNT} parameters, {writable} writable.")));
    }
}

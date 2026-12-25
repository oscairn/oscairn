// SPDX-License-Identifier: AGPL-3.0-or-later
//! The differentials' recorded answers (tests only): FNV-1a over each stretch of steps, one 64-bit digest a line in
//! core/engine/tests/graph-vectors/<test>.digests, and the xorshift draws the generators make. Fields are folded one by
//! one at their own width, little-endian.

pub const GRAPH_VECTORS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/graph-vectors");

use crate::route::Zone;

pub struct Digests {
    hash: u64,
    lines: Vec<u64>,
}

const BASIS: u64 = 0xcbf2_9ce4_8422_2325;

pub trait Fold: Copy {
    fn fold(self, d: &mut Digests);
}
macro_rules! fold_le {
    ($($t:ty),*) => {$(impl Fold for $t { fn fold(self, d: &mut Digests) { d.bytes(&self.to_le_bytes()) } })*};
}
fold_le!(u8, u16, u32, u64, i8, i32, f64);
impl Fold for bool {
    fn fold(self, d: &mut Digests) {
        d.add(self as u8)
    }
}

impl Digests {
    pub fn new() -> Digests {
        Digests { hash: BASIS, lines: Vec::new() }
    }
    pub fn bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.hash ^= b as u64;
            self.hash = self.hash.wrapping_mul(0x100_0000_01b3);
        }
    }
    pub fn add<T: Fold>(&mut self, v: T) {
        v.fold(self)
    }
    /// A zone list as graph_digests.h folds it: the count, then each field.
    pub fn zones(&mut self, zones: &[Zone]) {
        self.add(zones.len() as u32);
        for z in zones {
            self.add(z.low_key);
            self.add(z.high_key);
            self.add(z.low_velocity);
            self.add(z.high_velocity);
            self.add(z.channels);
            self.add(z.transpose);
            self.add(z.curve);
            self.add(z.fixed_velocity);
            self.add(z.sources);
            self.add(z.max_notes);
            self.add(z.part);
            self.add(z.reserve);
            self.add(z.priority);
            self.add(z.pedals);
            self.add(z.functions);
        }
    }
    pub fn hash(&self) -> u64 {
        self.hash
    }
    pub fn end(&mut self) {
        self.lines.push(self.hash);
        self.hash = BASIS;
    }
    /// The stretches as the file gives them: every one must be equal.
    pub fn check(&self, file: &str) {
        let path = format!("{GRAPH_VECTORS}/{file}");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
        let recorded: Vec<u64> = text.split_whitespace().map(|h| u64::from_str_radix(h, 16).expect("a hex digest")).collect();
        let differ: Vec<usize> = (0..self.lines.len().min(recorded.len())).filter(|&i| self.lines[i] != recorded[i]).collect();
        assert_eq!(self.lines.len(), recorded.len(), "{file}: stretches against recorded");
        assert!(differ.is_empty(), "{file}: {} of {} stretches differ from the recorded answers, the first at {}", differ.len(), self.lines.len(), differ[0]);
    }
}

/// A NoteZone as note_zone.h defaults it.
pub fn cpp_zone() -> Zone {
    Zone {
        low_key: 0,
        high_key: 127,
        low_velocity: 0.0,
        high_velocity: 1.0,
        channels: 0xFFFF,
        transpose: 0,
        curve: 1.0,
        fixed_velocity: 0.0,
        sources: !0,
        max_notes: 0,
        part: 0,
        reserve: 0,
        priority: 0,
        pedals: 0,
        functions: 0,
        ports: 0,
    }
}
/// The generators' xorshift: one draw per statement (argument order differs between compilers in the C++).
pub struct Rng(pub u64);
impl Rng {
    pub fn new() -> Rng {
        Rng(0x9E37_79B9_7F4A_7C15)
    }
    pub fn draw(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) % n as u64) as u32
    }
    pub fn chance(&mut self, percent: u32) -> bool {
        self.draw(100) < percent
    }
}

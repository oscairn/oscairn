// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine core's reference outputs (tests only), core/engine/tests/vectors/*.vec. A test hands every value it compares
//! to a Tape, in order; the tape folds them into one running 64-bit digest per plan and, at each block's end, checks its top
//! 16 bits, and every 64th block's and the plan's last block's whole digest. The running digest covers everything since the
//! plan began, so the first block whose 16 bits differ is the first that differs. A file is a text header, a line "binary",
//! then per plan its blocks' 16-bit digests and its checkpoints' 64-bit ones, little-endian.
//! A reviewed change to the core's behavior records new ones: OSCAIRN_VECTORS_RECORD=COMMIT (docs/developer-guide.md).

use crate::event::Event;

const EVERY: u32 = 64; // a whole digest each 64 blocks

fn mix(h: u64, w: u64) -> u64 {
    let h = h ^ w.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h.rotate_left(31).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
}
fn finish(mut h: u64) -> u64 {
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^ h >> 33
}
fn digest(bytes: &[u8], mut h: u64) -> u64 {
    h = mix(h, bytes.len() as u64);
    let mut chunks = bytes.chunks_exact(8);
    for c in &mut chunks {
        h = mix(h, u64::from_le_bytes(c.try_into().expect("8 bytes")));
    }
    let rest = chunks.remainder();
    if !rest.is_empty() {
        let mut w = [0u8; 8];
        w[..rest.len()].copy_from_slice(rest);
        h = mix(h, u64::from_le_bytes(w));
    }
    h
}

/// Samples with every NaN as one pattern, 0x7FC00000: the NaN arithmetic makes from infinities is the CPU's default, not the
/// core's choice; that a sample is NaN is what the vectors hold.
pub fn canonical(words: &[u32]) -> Vec<u8> {
    words
        .iter()
        .flat_map(|&x| {
            (if x & 0x7F80_0000 == 0x7F80_0000 && x & 0x007F_FFFF != 0 { 0x7FC0_0000 } else { x }).to_le_bytes()
        })
        .collect()
}

/// The bytes of events, as a test hands them to the tape.
pub fn event_bytes(events: &[Event]) -> Vec<u8> {
    events.iter().flat_map(|e| e.0).collect()
}

pub struct Tape {
    name: String,
    plans: u32,
    blocks: u32,
    data: Vec<u8>,
    plan: u32,
    block: u32,
    running: u64,
    record: Option<String>, // the new file's header: the outputs are written, not compared
}

impl Tape {
    /// The vectors in core/engine/tests/vectors/`file`.
    pub fn open(file: &str) -> Tape {
        let path = format!("{}/../tests/vectors/{file}", env!("CARGO_MANIFEST_DIR"));
        let all = std::fs::read(&path).unwrap_or_else(|e| panic!("no vectors at {path}: {e}"));
        let at = all.windows(8).position(|w| w == b"\nbinary\n").expect("the header's binary line") + 8;
        let header = String::from_utf8_lossy(&all[..at]);
        let number = |key: &str| header.lines().find_map(|l| l.strip_prefix(key)?.trim().parse::<u32>().ok()).unwrap_or(0);
        let (plans, blocks) = (number("plans:"), number("blocks:"));
        let data = all[at..].to_vec();
        let record = std::env::var("OSCAIRN_VECTORS_RECORD").ok().map(|commit| {
            format!("oscairn engine core vectors: {file}\nreference: core/engine/rust at {commit}, plan n from seed n, n from 0\nplans: {plans}\nblocks: {blocks}\nevery: {EVERY}\nbinary\n")
        });
        let tape = Tape { name: file.to_string(), plans, blocks, data, plan: 0, block: 0, running: 0, record };
        assert!(plans != 0 && blocks != 0 && tape.data.len() == plans as usize * tape.plan_bytes(), "{file}: {} bytes, not {plans} plans of {blocks} blocks", tape.data.len());
        tape
    }
    pub fn plans(&self) -> u32 {
        self.plans
    }
    pub fn blocks(&self) -> u32 {
        self.blocks
    }
    fn plan_bytes(&self) -> usize {
        2 * self.blocks as usize + 8 * self.blocks.div_ceil(EVERY) as usize
    }
    pub fn plan(&mut self, p: u32, count: u32) {
        assert!(p < self.plans && count <= self.blocks, "{} holds {} plans of {} blocks, not plan {p} of {count}", self.name, self.plans, self.blocks);
        (self.plan, self.block, self.running) = (p, 0, finish(p as u64 + 1));
    }
    /// One value compared.
    pub fn see(&mut self, bytes: &[u8]) {
        self.running = digest(bytes, self.running);
    }
    pub fn u32(&mut self, v: u32) {
        self.see(&v.to_ne_bytes());
    }
    pub fn bool(&mut self, v: bool) {
        self.see(&[v as u8]);
    }
    /// The block's end.
    pub fn block(&mut self) {
        let d = finish(self.running);
        let base = self.plan as usize * self.plan_bytes();
        let top = (d >> 48) as u16;
        let at = base + 2 * self.block as usize;
        let checkpoint = (self.block + 1).is_multiple_of(EVERY) || self.block + 1 == self.blocks;
        if self.record.is_some() {
            self.data[at..at + 2].copy_from_slice(&top.to_le_bytes());
            if checkpoint {
                let at = base + 2 * self.blocks as usize + 8 * (self.block / EVERY) as usize;
                self.data[at..at + 8].copy_from_slice(&d.to_le_bytes());
            }
            self.block += 1;
            return;
        }
        let want = u16::from_le_bytes([self.data[at], self.data[at + 1]]);
        assert_eq!(want, top, "MISMATCH against the recorded outputs ({}): plan {}, block {} differs first, by its 16-bit digest", self.name, self.plan, self.block);
        if checkpoint {
            let at = base + 2 * self.blocks as usize + 8 * (self.block / EVERY) as usize;
            let want = u64::from_le_bytes(self.data[at..at + 8].try_into().expect("8 bytes"));
            assert_eq!(
                want, d,
                "MISMATCH against the recorded outputs ({}): plan {}, block {} differs first, by its 64-bit digest (the blocks' 16-bit ones all matched: the first difference is in the last 64 blocks)",
                self.name, self.plan, self.block
            );
        }
        self.block += 1;
    }
}

impl Drop for Tape {
    fn drop(&mut self) {
        let Some(header) = self.record.take().filter(|_| !std::thread::panicking()) else { return };
        let path = format!("{}/../tests/vectors/{}", env!("CARGO_MANIFEST_DIR"), self.name);
        std::fs::write(&path, [header.as_bytes(), &self.data].concat()).unwrap_or_else(|e| panic!("{path}: {e}"));
    }
}

/// The generators' xorshift of core_diff, run_diff and audio_diff: below(n) is the whole 64-bit draw modulo n.
pub struct Xor(pub u64);
impl Xor {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn below(&mut self, n: u32) -> u32 {
        (self.next() % n as u64) as u32
    }
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

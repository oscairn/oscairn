//! The live gains lanes move (a part's fader or a send under a lane's control, RFC 0011): each block's points at their
//! samples, every one ramped to over a fixed time whatever the block, on top of what the Session set. Whichever moved a
//! gain's level or its mute last holds it: a lane's point until the Session sets another value, and the reverse. The
//! planner puts every step that reads such a gain after the lane's own, so a gain's curve is made when first read.

const MAX_POINTS: usize = 512; // Host::maxBlockEvents

/// One lane-moved gain. `set` is what the Session set: the level, its sign the mute (Graph::setLiveGain).
struct Gain {
    slot: u8,
    level_lane: bool, // whether this plan's lanes move its level, and its mute
    mute_lane: bool,
    points: Vec<(u32, bool, f32)>, // this block's in time order: the time, whether for the mute, the value
    set: Option<f32>,
    level: Option<f32>, // as a lane left it
    mute: Option<bool>,
    now: f32,
    target: f32,
    left: u32,
    curve: Vec<f32>,
    flat: bool, // the curve is `now` throughout
    built: bool,
}

impl Gain {
    fn aim(&self) -> f32 {
        let set = self.set.unwrap_or(1.0);
        if self.mute.unwrap_or(set.is_sign_negative()) {
            0.0
        } else {
            self.level.unwrap_or(set.abs())
        }
    }
    fn begin(&mut self, from: f32, to: f32, set: f32, frames: u32) {
        if let Some(was) = self.set.replace(set) {
            if was.abs() != set.abs() {
                self.level = None;
            }
            if was.is_sign_negative() != set.is_sign_negative() {
                self.mute = None;
            }
        }
        self.points.clear();
        self.built = false;
        self.now = from;
        // Not a lane's: the fader's own ramp, across the block.
        let held = self.level.is_some() || self.mute.is_some();
        let target = if held { self.aim() } else { to };
        if !held || target != self.target {
            (self.target, self.left) = (target, frames);
        }
    }
    fn build(&mut self, frames: usize, ramp: u32) {
        if self.built {
            return;
        }
        self.built = true;
        self.flat = true;
        let mut at = 0;
        for k in 0..=self.points.len() {
            let point = self.points.get(k).copied();
            let until = point.map_or(frames, |p| (p.0 as usize).min(frames));
            for x in self.curve.get_mut(at..until).unwrap_or_default() {
                if self.left != 0 {
                    let was = self.now;
                    self.now += (self.target - self.now) / self.left as f32;
                    self.left -= 1;
                    if self.left == 0 {
                        self.now = self.target;
                    }
                    self.flat &= self.now == was;
                }
                *x = self.now;
            }
            at = until;
            let Some((_, mute, value)) = point else { break };
            if mute {
                self.mute = Some(value >= 0.5);
            } else {
                self.level = Some(value);
            }
            let target = self.aim();
            if target != self.target {
                (self.target, self.left) = (target, ramp);
            }
        }
    }
}

pub struct GainLanes {
    at: [u8; 256], // each slot's place in `gains`, from 1; 0: no lane moves it
    gains: Vec<Gain>,
    frames: usize,
    ramp: u32,
}

/// A route's live gains over a block: the linear ones' product at its start and end, and the lanes' curves.
pub struct Factors<'a> {
    pub start: f32,
    pub end: f32,
    pub curves: [&'a [f32]; 4],
    pub count: usize,
}

impl Default for GainLanes {
    fn default() -> Self {
        GainLanes { at: [0; 256], gains: Vec::new(), frames: 0, ramp: 1 }
    }
}

impl GainLanes {
    /// A lane of this plan moves `slot`'s level, or its mute. Control thread: the plan is being made.
    pub fn add(&mut self, slot: u8, mute: bool, max_frames: usize) {
        let Some(at) = self.at.get_mut(usize::from(slot)) else { return };
        if *at == 0 {
            if self.gains.len() == 255 {
                return; // never: slot 0 is none
            }
            self.gains.push(Gain {
                slot,
                level_lane: false,
                mute_lane: false,
                points: Vec::with_capacity(MAX_POINTS),
                set: None,
                level: None,
                mute: None,
                now: 0.0,
                target: 0.0,
                left: 0,
                curve: vec![0.0; max_frames],
                flat: true,
                built: false,
            });
            *at = self.gains.len() as u8;
        }
        if let Some(g) = self.gains.get_mut(usize::from(*at) - 1) {
            g.level_lane |= !mute;
            g.mute_lane |= mute;
        }
    }
    fn of(&self, slot: u8) -> Option<&Gain> {
        self.gains.get(usize::from(*self.at.get(usize::from(slot))?).checked_sub(1)?)
    }
    /// A plan replaced: what its lanes left goes on where this plan's still move the same gain; the rest goes back to the
    /// Session's value, from where it is (the graph keeps each gain's last value).
    pub fn carry(&mut self, was: &GainLanes) {
        for g in &mut self.gains {
            let Some(o) = was.of(g.slot) else { continue };
            (g.set, g.now, g.target, g.left) = (o.set, o.now, o.target, o.left);
            g.level = o.level.filter(|_| g.level_lane);
            g.mute = o.mute.filter(|_| g.mute_lane);
        }
    }
    /// A block starts: `from` and `to` the gains as the graph ramps them, `set` as the Session set them; `ramp`, the frames
    /// a point's move takes.
    pub fn begin(&mut self, from: &[f32], to: &[f32], set: &[f32], frames: u32, ramp: u32) {
        (self.frames, self.ramp) = (frames as usize, ramp.max(1));
        for g in &mut self.gains {
            let s = usize::from(g.slot);
            if let (Some(&from), Some(&to), Some(&set)) = (from.get(s), to.get(s), set.get(s)) {
                g.begin(from, to, set, frames);
            }
        }
    }
    /// A lane's point; false when the block's are full: the last of its kind takes the newest value.
    pub fn point(&mut self, slot: u8, mute: bool, time: u32, value: f64) -> bool {
        let at = usize::from(self.at.get(usize::from(slot)).copied().unwrap_or(0));
        let Some(g) = at.checked_sub(1).and_then(|i| self.gains.get_mut(i)) else { return true };
        if !value.is_finite() {
            return true;
        }
        let value = value.clamp(0.0, 1.0) as f32;
        if g.points.len() == MAX_POINTS {
            if let Some(p) = g.points.iter_mut().rev().find(|p| p.1 == mute) {
                p.2 = value;
            }
            return false;
        }
        let i = g.points.partition_point(|p| p.0 <= time); // several lanes' points in one order, by time
        g.points.insert(i, (time, mute, value));
        true
    }
    /// The curves of the lanes' gains among `live` made, if they were not.
    pub fn ready(&mut self, live: &[u8; 4]) {
        if self.gains.is_empty() {
            return;
        }
        for &slot in live.iter().filter(|&&s| s != 0) {
            let at = usize::from(self.at.get(usize::from(slot)).copied().unwrap_or(0));
            if let Some(g) = at.checked_sub(1).and_then(|i| self.gains.get_mut(i)) {
                g.build(self.frames, self.ramp);
            }
        }
    }
    pub fn factors(&self, live: &[u8; 4], from: &[f32], to: &[f32]) -> Factors<'_> {
        let mut f = Factors { start: 1.0, end: 1.0, curves: [&[]; 4], count: 0 };
        for &slot in live.iter().filter(|&&s| s != 0) {
            match self.of(slot) {
                None => {
                    f.start *= from.get(usize::from(slot)).copied().unwrap_or(1.0);
                    f.end *= to.get(usize::from(slot)).copied().unwrap_or(1.0);
                }
                Some(g) if g.flat => {
                    f.start *= g.now;
                    f.end *= g.now;
                }
                Some(g) => {
                    if let (Some(c), Some(curve)) = (f.curves.get_mut(f.count), g.curve.get(..self.frames)) {
                        *c = curve;
                        f.count += 1;
                    }
                }
            }
        }
        f
    }
    /// The block's end: every curve made, read or not, so each gain is where its points left it.
    pub fn end(&mut self) {
        for g in &mut self.gains {
            g.build(self.frames, self.ramp);
        }
    }
    /// A lane-moved gain's value at the block's end.
    pub fn now(&self, slot: u8) -> Option<f32> {
        self.of(slot).map(|g| g.now)
    }
    pub fn curve(&self, slot: u8) -> Option<&[f32]> {
        if self.frames == 0 {
            return None;
        }
        self.of(slot).and_then(|g| g.curve.get(..self.frames))
    }
    /// The `i`th lane-moved gain's slot and its value at the block's end.
    pub fn nth(&self, i: usize) -> Option<(u8, f32)> {
        self.gains.get(i).map(|g| (g.slot, g.now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One gain at slot 3 with a lane on its level and its mute.
    fn lanes() -> GainLanes {
        let mut l = GainLanes::default();
        l.add(3, false, 256);
        l.add(3, true, 256);
        l
    }
    /// A block with the Session's gain at `set`, from where the last left it; its curve.
    fn block(l: &mut GainLanes, from: &mut f32, set: f32, frames: u32, points: &[(u32, bool, f64)]) -> Vec<f32> {
        let to = if set.is_sign_negative() { 0.0 } else { set };
        let at = |v: f32| std::array::from_fn::<f32, 256, _>(|i| if i == 3 { v } else { 1.0 });
        l.begin(&at(*from), &at(to), &at(set), frames, 8);
        for &(t, mute, v) in points {
            assert!(l.point(3, mute, t, v));
        }
        l.end();
        *from = l.now(3).expect("a lane's gain");
        l.curve(3).expect("its curve").to_vec()
    }

    #[test]
    fn a_point_moves_the_gain_from_its_sample_whatever_the_block() {
        let points = [(70u32, false, 0.25f64), (200, true, 1.0), (300, true, 0.0)];
        let whole = |size: u32| {
            let (mut l, mut from, mut out) = (lanes(), 1.0, Vec::new());
            for b in 0..512 / size {
                let here: Vec<_> = points.iter().filter(|p| p.0 / size == b).map(|p| (p.0 % size, p.1, p.2)).collect();
                out.extend(block(&mut l, &mut from, 1.0, size, &here));
            }
            out
        };
        let g = whole(256);
        assert!(g[..70].iter().all(|&x| x == 1.0), "nothing before its sample");
        assert!(g[70] < 1.0 && g[70] > 0.25 && g[77] == 0.25, "ramped from its sample: {:?}", &g[68..80]);
        assert!(g[199] == 0.25 && g[200] < 0.25 && g[207] == 0.0 && g[299] == 0.0, "the mute");
        assert_eq!(g[307], 0.25, "unmuted where the level's lane left it");
        assert_eq!(g, whole(32), "the same in blocks of 32");
    }

    #[test]
    fn whichever_moved_it_last_holds_it() {
        let (mut l, mut from) = (lanes(), 1.0);
        block(&mut l, &mut from, 1.0, 64, &[(0, false, 0.25)]);
        assert_eq!(block(&mut l, &mut from, 1.0, 64, &[])[63], 0.25, "the lane's, the Session's set as it was");
        assert_eq!(block(&mut l, &mut from, 0.8, 64, &[])[63], 0.8, "the fader moved");
        block(&mut l, &mut from, 0.8, 64, &[(0, false, 0.5)]);
        assert_eq!(block(&mut l, &mut from, -0.8, 64, &[])[63], 0.0, "muted by hand under a lane's level");
        assert_eq!(block(&mut l, &mut from, -0.8, 64, &[(0, true, 0.0)])[63], 0.5, "a lane unmutes it at the level");
    }

    /// A plan without the lane gives the gain back; one that keeps it goes on where it was.
    #[test]
    fn a_new_plan_carries_only_what_its_lanes_move() {
        let (mut l, mut from) = (lanes(), 1.0);
        block(&mut l, &mut from, 1.0, 64, &[(0, false, 0.25), (0, true, 1.0)]);
        let mut level = GainLanes::default();
        level.add(3, false, 256);
        level.carry(&l);
        assert_eq!(block(&mut level, &mut from, 1.0, 64, &[])[63], 0.25, "its level the lane's, its mute the Session's");
    }

    #[test]
    fn a_full_block_keeps_the_newest_and_a_bad_value_is_nothing() {
        let mut l = lanes();
        l.begin(&[1.0; 256], &[1.0; 256], &[1.0; 256], 256, 8);
        assert!(l.point(3, false, 0, f64::NAN) && l.point(9, false, 0, 0.5), "not a number, and a gain no lane moves");
        for i in 0..MAX_POINTS {
            assert!(l.point(3, false, (i / 4) as u32, 0.9));
        }
        assert!(!l.point(3, false, 255, 0.1), "counted as lost");
        l.end();
        assert_eq!(l.now(3), Some(0.1));
    }

    #[test]
    fn zero_frame_block_returns_no_curve() {
        let mut l = lanes();
        assert_eq!(l.curve(3), None, "before any block");
        l.begin(&[1.0; 256], &[1.0; 256], &[1.0; 256], 0, 8);
        l.end();
        assert_eq!(l.curve(3), None, "zero-frame block has no curve");
    }
}

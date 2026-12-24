// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where a picture's pixels go on the panel, and copying them there. The logical picture is the one the UI draws; the
//! panel may be mounted turned (the FANTOM-0's is 720 x 1280, its picture 1280 x 720).

/// A rectangle of the logical picture: x, y, width, height, never negative in size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    /// What both cover; None when nothing. Any numbers a client sends are taken (they saturate).
    pub fn meet(self, o: Rect) -> Option<Rect> {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let right = self.x.saturating_add(self.w).min(o.x.saturating_add(o.w));
        let bottom = self.y.saturating_add(self.h).min(o.y.saturating_add(o.h));
        (right > x && bottom > y).then(|| Rect::new(x, y, right.saturating_sub(x), bottom.saturating_sub(y)))
    }

    /// The smallest rectangle round both (of rectangles already inside the picture).
    fn round(self, o: Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect::new(x, y, (self.x + self.w).max(o.x + o.w) - x, (self.y + self.h).max(o.y + o.h) - y)
    }

    pub fn moved(self, dx: i32, dy: i32) -> Rect {
        Rect { x: self.x.saturating_add(dx), y: self.y.saturating_add(dy), ..self }
    }

    pub fn holds(self, x: f64, y: f64) -> bool {
        x >= self.x as f64 && y >= self.y as f64 && x < (self.x + self.w) as f64 && y < (self.y + self.h) as f64
    }
}

/// What must be painted again: rectangles inside the picture, at most a few (a client may send any number).
#[derive(Clone, Debug, Default)]
pub struct Damage(Vec<Rect>);

impl Damage {
    const MOST: usize = 16;

    pub fn add(&mut self, r: Rect, inside: Rect) {
        let Some(r) = r.meet(inside) else { return };
        if self.0.len() < Damage::MOST {
            return self.0.push(r);
        }
        let all = self.0.drain(..).fold(r, Rect::round);
        self.0.push(all);
    }

    pub fn rects(&self) -> &[Rect] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// How the picture is turned onto the panel, in degrees, as Slint's KMS backend turns it (SLINT_KMS_ROTATION).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    No,
    Quarter,
    Half,
    ThreeQuarters,
}

impl Turn {
    pub fn from_degrees(text: &str) -> Option<Turn> {
        Some(match text {
            "0" => Turn::No,
            "90" => Turn::Quarter,
            "180" => Turn::Half,
            "270" => Turn::ThreeQuarters,
            _ => return None,
        })
    }

    /// The logical picture's size on a panel of `w` x `h`.
    pub fn picture(self, w: usize, h: usize) -> (i32, i32) {
        match self {
            Turn::No | Turn::Half => (w as i32, h as i32),
            Turn::Quarter | Turn::ThreeQuarters => (h as i32, w as i32),
        }
    }
}

/// A panel's frame buffer, 32 bits a pixel.
pub struct Panel {
    /// `pitch * h` pixels, this process's to write as long as the Panel lives.
    pub pixels: *mut u32,
    /// Pixels from one row to the next.
    pub pitch: usize,
    pub w: usize,
    pub h: usize,
    pub turn: Turn,
}

impl Panel {
    /// The picture's rectangle.
    pub fn picture(&self) -> Rect {
        let (w, h) = self.turn.picture(self.w, self.h);
        Rect::new(0, 0, w, h)
    }

    /// Paints `r` (cut to the picture), each pixel what `from(x, y)` says of the logical (x, y). Written along the
    /// panel's rows, in strips when the picture is turned a quarter: the memory is write-combined, fast only in runs.
    #[inline]
    pub fn paint(&mut self, r: Rect, from: impl Fn(usize, usize) -> u32) {
        let Some(r) = r.meet(self.picture()) else { return };
        let (pitch, w, h) = (self.pitch as isize, self.w as isize, self.h as isize);
        // The logical (x, y) is the pixel `start + x * right + y * down`.
        let (start, right, down) = match self.turn {
            Turn::No => (0, 1, pitch),
            Turn::Quarter => (w - 1, pitch, -1),
            Turn::Half => ((h - 1) * pitch + w - 1, -1, -pitch),
            Turn::ThreeQuarters => ((h - 1) * pitch, -pitch, 1),
        };
        let put = |x: i32, y: i32| {
            // SAFETY: (x, y) is inside the picture, so the index is inside the panel's `pitch * h` pixels.
            unsafe { *self.pixels.offset(start + x as isize * right + y as isize * down) = from(x as usize, y as usize) }
        };
        if right.abs() == 1 {
            for y in r.y..r.y + r.h {
                (r.x..r.x + r.w).for_each(|x| put(x, y));
            }
            return;
        }
        for top in (r.y..r.y + r.h).step_by(16) {
            for x in r.x..r.x + r.w {
                (top..(top + 16).min(r.y + r.h)).for_each(|y| put(x, y));
            }
        }
    }
}

/// The mouse pointer's picture, for a computer mouse plugged into a device: '#' black, '.' white.
const POINTER: [&[u8]; 16] = [
    b"#", b"##", b"#.#", b"#..#", b"#...#", b"#....#", b"#.....#", b"#......#", b"#.......#", b"#........#", b"#.....#####", b"#..#..#",
    b"#.# #..#", b"##  #..#", b"#    #..#", b"     ###",
];

/// Where the pointer's picture is with its tip at (x, y).
pub fn pointer_rect(x: i32, y: i32) -> Rect {
    Rect::new(x, y, 11, 16)
}

/// Paints the pointer, tip at (x, y).
pub fn paint_pointer(panel: &mut Panel, x: i32, y: i32) {
    for (dy, row) in POINTER.iter().enumerate() {
        for (dx, c) in row.iter().enumerate().filter(|(_, c)| **c != b' ') {
            let color = if *c == b'#' { 0 } else { 0x00ff_ffff };
            panel.paint(Rect::new(x + dx as i32, y + dy as i32, 1, 1), |_, _| color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EDGE: u32 = 0xdead_beef;

    fn painted(turn: Turn, r: Rect) -> Vec<u32> {
        let (w, h, pitch) = (3usize, 2usize, 4usize);
        let mut memory = vec![EDGE; pitch * h];
        let mut p = Panel { pixels: memory.as_mut_ptr(), pitch, w, h, turn };
        p.paint(r, |x, y| (y * 10 + x) as u32);
        memory
    }

    #[test]
    fn a_picture_is_turned_as_slints_kms_backend_turns_it() {
        let all = Rect::new(-5, -5, 100, 100);
        // Panel rows of 3 pixels and one of padding, which is never written.
        assert_eq!(painted(Turn::No, all), [0, 1, 2, EDGE, 10, 11, 12, EDGE]);
        assert_eq!(painted(Turn::Quarter, all), [20, 10, 0, EDGE, 21, 11, 1, EDGE]);
        assert_eq!(painted(Turn::Half, all), [12, 11, 10, EDGE, 2, 1, 0, EDGE]);
        assert_eq!(painted(Turn::ThreeQuarters, all), [1, 11, 21, EDGE, 0, 10, 20, EDGE]);
    }

    #[test]
    fn only_the_rectangle_is_painted() {
        assert_eq!(painted(Turn::Quarter, Rect::new(1, 2, 1, 1)), [EDGE, EDGE, EDGE, EDGE, 21, EDGE, EDGE, EDGE]);
        assert!(painted(Turn::No, Rect::new(3, 0, 9, 9)).iter().all(|&p| p == EDGE));
    }

    #[test]
    fn any_numbers_a_client_sends_are_cut_to_the_picture() {
        let screen = Rect::new(0, 0, 100, 50);
        assert_eq!(Rect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX).meet(screen), None);
        assert_eq!(Rect::new(0, 0, i32::MAX, i32::MAX).meet(screen), Some(screen));
        assert_eq!(Rect::new(i32::MAX, 0, i32::MAX, 1).meet(screen), None);
        assert_eq!(Rect::new(10, 10, -5, 5).meet(screen), None);
        assert_eq!(Rect::new(i32::MIN, 0, i32::MIN, 5).meet(screen), None);
    }

    #[test]
    fn much_damage_becomes_one_rectangle_round_it() {
        let screen = Rect::new(0, 0, 100, 100);
        let mut d = Damage::default();
        for i in 0..1000 {
            d.add(Rect::new(10 + i % 50, 20, 1, 1), screen);
        }
        assert!(d.rects().len() <= Damage::MOST);
        for i in 0..50 {
            assert!(d.rects().iter().any(|r| r.holds((10 + i) as f64, 20.)), "pixel {i} is painted again");
        }
        d.add(Rect::new(200, 200, 5, 5), screen);
        assert!(d.rects().iter().all(|r| r.meet(screen) == Some(*r)));
    }
}

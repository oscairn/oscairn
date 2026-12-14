// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;
use std::io::Write;

/// The helper, as this test program runs it (`command`): the job comes in OSCAIRN_SPLASH_JOB; without one, nothing.
#[test]
fn helper_entry() {
    if let Ok(job) = std::env::var("OSCAIRN_SPLASH_JOB") {
        std::process::exit(helper(&job.split('\n').map(String::from).collect::<Vec<_>>()));
    }
}

pub(crate) fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oscairn-splash-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(b.len() * 4 / 3 + 4);
    for c in b.chunks(3) {
        let n = u32::from(c[0]) << 16 | u32::from(*c.get(1).unwrap_or(&0)) << 8 | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            s.push(if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

/// A PNG of `side` by `side` transparent pixels, small on disk, large decoded.
fn big_png(side: u32) -> Vec<u8> {
    let chunk = |kind: &[u8], data: &[u8]| {
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        [&(data.len() as u32).to_be_bytes()[..], kind, data, &crc.sum().to_be_bytes()].concat()
    };
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    let row = vec![0u8; 1 + 4 * side as usize];
    for _ in 0..side {
        z.write_all(&row).unwrap();
    }
    let ihdr = [&side.to_be_bytes()[..], &side.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
    [&b"\x89PNG\r\n\x1a\n"[..], &chunk(b"IHDR", &ihdr), &chunk(b"IDAT", &z.finish().unwrap()), &chunk(b"IEND", b"")].concat()
}

/// SVG splashes whose drawing is out of bounds, each refused: a deep chain of references, a chain of paints, text that
/// pulls in a picture far larger than the screen, and a compressed file.
pub(crate) fn hostile() -> Vec<(&'static str, Vec<u8>)> {
    let svg = |body: String| format!(r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="100" height="100">{body}</svg>"#).into_bytes();
    let path: String = (0..3000).map(|i| format!("L{} {}", i % 97, i % 89)).collect();
    let uses: String = (1..15).map(|i| format!(r##"<g id="u{i}"><use href="#u{0}"/><use href="#u{0}"/></g>"##, i - 1)).collect();
    let deep = svg(format!(r##"<defs><path id="u0" d="M0 0{path}"/>{uses}</defs><use href="#u14"/>"##));
    let patterns: String = (1..2000).map(|i| format!(r##"<pattern id="p{i}" width="1" height="1"><rect width="1" height="1" fill="url(#p{})"/></pattern>"##, i - 1)).collect();
    let paints = svg(format!(r##"<defs><pattern id="p0" width="1" height="1"><rect width="1" height="1"/></pattern>{patterns}</defs><rect width="100" height="100" fill="url(#p1999)"/>"##));
    let picture = base64(&big_png(11_500));
    let masked = svg(format!(r##"<mask id="m"><image width="100" height="100" href="data:image/png;base64,{picture}"/></mask><text x="10" y="50" mask="url(#m)">Oscairn</text>"##));
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&svg(r#"<rect width="10" height="10"/>"#.into())).unwrap();
    vec![("deep references", deep), ("chained paints", paints), ("masked text", masked), ("compressed", gz.finish().unwrap())]
}

pub(crate) const NORMAL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100" viewBox="0 0 200 100"><rect width="200" height="100" fill="#204060"/><text x="20" y="60" font-size="30" fill="#ffffff">Oscairn</text></svg>"##;

// A normal SVG, text in it, is drawn fitted within the size asked: 200 by 100 within 400 by 400 is 400 by 200, its
// pixels drawn (the rectangle's color), and the PNG is where `cached` says: in the host's folder, keyed by the theme's
// id and the SVG's hash.
#[test]
fn a_normal_splash_is_drawn_at_the_size_asked() {
    let dir = temp("normal");
    let svg = dir.join("splash.svg");
    std::fs::write(&svg, NORMAL).unwrap();
    let out = cached(&folder(&dir.join("cache"), "mine", NORMAL.as_bytes()), (400, 400));
    assert_eq!(out, dir.join(format!("cache/mine-{}/400x400.png", hash(NORMAL.as_bytes()))));
    assert_eq!(draw_contained(&svg, &svg, &out, (400, 400)), Ok(()));
    let png = std::fs::read(&out).unwrap();
    assert_eq!(crate::theme::png_size(&png), Some((400, 200)));
    assert!(!out.with_extension("part").exists());
    // The same file in-process: the same bytes, so the text is drawn the same each time.
    assert_eq!(draw(NORMAL.as_bytes(), 400, 400).as_deref(), Some(&png[..]));
    let _ = std::fs::remove_dir_all(&dir);
}

// Each hostile file ends in a refusal within the time limit, this process going on, and leaves no PNG and no part of
// one (two of them are killed mid-drawing, one aborts).
#[test]
fn hostile_splashes_are_refused_and_leave_nothing() {
    let dir = temp("hostile");
    for (what, bytes) in hostile() {
        let svg = dir.join("splash.svg");
        std::fs::write(&svg, &bytes).unwrap();
        assert!(bytes.len() as u64 <= MAX_SVG, "{what}: within the file limit");
        let out = cached(&dir.join("cache"), (1280, 720));
        let start = Instant::now();
        assert!(draw_contained(&svg, &svg, &out, (1280, 720)).is_err(), "{what}");
        assert!(start.elapsed() < TIME_LIMIT + Duration::from_secs(2), "{what}: {:?}", start.elapsed());
        assert!(!out.exists() && !out.with_extension("part").exists(), "{what}: nothing left");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Out of range sizes and a missing file are refused by the helper itself.
#[test]
fn the_helper_refuses_what_it_cannot_draw() {
    assert_eq!(draw(NORMAL.as_bytes(), 0, 10), None);
    assert_eq!(draw(NORMAL.as_bytes(), MAX_SIDE + 1, 10), None);
    assert_eq!(draw(b"<svg not closed", 10, 10), None);
    let dir = temp("missing");
    assert!(draw_contained(&dir.join("none.svg"), &dir.join("none.svg"), &dir.join("out.png"), (10, 10)).is_err());
    assert!(!dir.join("out.png").exists() && !dir.join("out.part").exists());
}

// A drawing whose header is out of bounds for its size (planted or tampered with) is not decoded; the helper's own is.
#[test]
fn a_tampered_drawing_is_refused_by_its_header() {
    let dir = temp("tampered");
    let out = cached(&dir, (1280, 768));
    std::fs::write(&out, big_png(2000)).unwrap();
    assert!(usable(&out, (1280, 768)).is_none(), "a 2000 px square PNG in a 1280 by 768 place");
    std::fs::write(dir.join("splash.svg"), NORMAL).unwrap();
    assert_eq!(draw_contained(&dir.join("splash.svg"), &dir.join("splash.svg"), &out, (1280, 768)), Ok(()));
    assert!(usable(&out, (1280, 768)).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

// A drawing that failed at a size is remembered: not tried again there, even when it would now draw; another size is.
#[test]
fn a_failed_drawing_is_not_tried_again() {
    let dir = temp("memo");
    let (svg, place) = (dir.join("splash.svg"), dir.join("cache"));
    let (_, gz) = hostile().pop().unwrap();
    std::fs::write(&svg, gz).unwrap();
    assert!(draw_cached(&svg, &place, (640, 384)).is_err());
    std::fs::write(&svg, NORMAL).unwrap();
    assert!(draw_cached(&svg, &place, (640, 384)).is_err(), "remembered");
    assert!(!cached(&place, (640, 384)).exists());
    assert_eq!(draw_cached(&svg, &place, (512, 384)), Ok(()));
    let _ = std::fs::remove_dir_all(&dir);
}

// Drawings of an SVG that changed or is gone are removed; the current ones and the one kept stay.
#[test]
fn stale_drawings_are_pruned() {
    let dir = temp("prune");
    let root = dir.join("cache");
    let (svg, gone) = (dir.join("a.svg"), dir.join("gone.svg"));
    std::fs::write(&svg, NORMAL).unwrap();
    let current = folder(&root, "a", NORMAL.as_bytes());
    let changed = folder(&root, "a", b"<svg/>");
    let removed = folder(&root, "b", NORMAL.as_bytes());
    let kept = root.join("kept");
    for (place, source) in [(&current, &svg), (&changed, &svg), (&removed, &gone), (&kept, &gone)] {
        std::fs::create_dir_all(place).unwrap();
        record(place, source);
    }
    prune(&root, Some(&kept));
    assert!(current.is_dir() && kept.is_dir() && !changed.exists() && !removed.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// A size class rounds each side up to a step, within the largest side.
#[test]
fn window_sizes_fall_into_classes() {
    assert_eq!(class(1280, 720), (1280, 768));
    assert_eq!(class(1, 129), (128, 256));
    assert_eq!(class(9000, 0), (MAX_SIDE, 128));
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! An installed app's icon (RFC 0022, "The manifest": plain SVG paths the theme recolors), read from its package. The file
//! is untrusted: only a small one made of plain shapes is drawn, so nothing in it reads another file, repeats itself or
//! takes the renderer long.

use std::path::Path;

/// The largest icon read, and how deep its groups go.
const MAX_ICON: u64 = 64 * 1024;
const MAX_DEPTH: usize = 16;
const SHAPES: [&str; 11] = ["svg", "g", "path", "circle", "ellipse", "rect", "line", "polyline", "polygon", "title", "desc"];

/// The icon in `file`; None for one that is missing, too large, or more than plain shapes.
pub fn load(file: &Path) -> Option<slint::Image> {
    let meta = std::fs::metadata(file).ok().filter(|m| m.is_file() && m.len() <= MAX_ICON)?;
    let text = std::fs::read_to_string(file).ok().filter(|t| t.len() as u64 <= meta.len().max(1))?;
    plain(&text).then(|| slint::Image::load_from_svg_data(text.as_bytes()).ok()).flatten()
}

/// Whether `svg` is nothing but SHAPES: no document type or entities, no references, no scripts or styles, no dashes (a
/// short dash along a long path is millions of strokes), its groups no deeper than MAX_DEPTH.
fn plain(svg: &str) -> bool {
    let mut depth = 0usize;
    let mut rest = svg;
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            let Some(end) = comment.find("-->") else { return false };
            rest = &comment[end + 3..];
            continue;
        }
        let Some(end) = rest.find('>') else { return false };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        // A '>' inside a value would end the tag early: such a file is not read further.
        if !tag.matches('"').count().is_multiple_of(2) || !tag.matches('\'').count().is_multiple_of(2) {
            return false;
        }
        if tag.starts_with("?xml ") {
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            if !SHAPES.contains(&name.trim()) {
                return false;
            }
            depth = depth.saturating_sub(1);
            continue;
        }
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or_default();
        if !SHAPES.contains(&name) || ["href", "url(", "style", "dash", "&"].iter().any(|w| tag.contains(w)) {
            return false;
        }
        if !tag.ends_with('/') {
            depth += 1;
            if depth > MAX_DEPTH {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"<?xml version="1.0"?><!-- a <b> --><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black"><g><path d="M4 4h16v16H4z"/></g><circle cx="12" cy="12" r="3"/></svg>"#;

    #[test]
    fn an_icon_is_plain_shapes_and_nothing_else() {
        assert!(plain(GOOD));
        for hostile in [
            r#"<!DOCTYPE svg [<!ENTITY a "aaaa">]><svg/>"#,
            r#"<svg><image href="file:///etc/passwd"/></svg>"#,
            r#"<svg><path xlink:href="x"/></svg>"#,
            r#"<svg><use/></svg>"#,
            r#"<svg><script>x</script></svg>"#,
            r#"<svg><text>x</text></svg>"#,
            r#"<svg><path fill="url(#a)"/></svg>"#,
            r#"<svg><path stroke-dasharray="0.0001" d="M0 0h99999"/></svg>"#,
            r#"<svg><path d="a>b"/><use/></svg>"#,
            r#"<svg><![CDATA[x]]></svg>"#,
            "<svg",
            "<!-- never ends",
        ] {
            assert!(!plain(hostile), "drawn: {hostile}");
        }
        assert!(plain(&("<g>".repeat(MAX_DEPTH) + &"</g>".repeat(MAX_DEPTH))));
        assert!(!plain(&"<g>".repeat(MAX_DEPTH + 1)), "groups without end");
    }

    #[test]
    fn a_good_icon_loads_and_a_missing_large_or_broken_one_does_not() {
        let dir = std::env::temp_dir().join(format!("oscairn-ui-icon-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("icon.svg");
        assert!(load(&file).is_none(), "missing");
        assert!(load(&dir).is_none(), "a folder");
        std::fs::write(&file, GOOD).unwrap();
        let size = load(&file).expect("a plain icon").size();
        assert_eq!((size.width, size.height), (24, 24));
        std::fs::write(&file, GOOD.to_string() + &" ".repeat(MAX_ICON as usize)).unwrap();
        assert!(load(&file).is_none(), "too large");
        std::fs::write(&file, b"\xff\xfe<svg/>").unwrap();
        assert!(load(&file).is_none(), "not text");
        std::fs::write(&file, "<svg><path></svg>").unwrap();
        assert!(load(&file).is_none(), "not XML");
        std::fs::write(&file, GOOD.replace("<g>", r#"<g stroke-dasharray="0.0001">"#)).unwrap();
        assert!(load(&file).is_none(), "more than plain shapes");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

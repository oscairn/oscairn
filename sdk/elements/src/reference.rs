//! The knob drawn from the spec alone (docs/elements.md "Knob"), as SVG, with no Slint: the second implementation that
//! shows the spec is enough to draw an element in another toolkit. It uses nothing but the tokens and the geometry
//! the spec gives, so a Qt, SDL or web author can follow the same steps.

use crate::tokens::{Rgb, Tokens};

/// The point at `fraction` (0 to 1) of the knob's sweep on a circle of `r` around (50, 50): 270°, clockwise, from
/// 135° left of the top.
pub fn point(fraction: f32, r: f32) -> (f32, f32) {
    let angle = (-135. + fraction.clamp(0., 1.) * 270_f32).to_radians();
    (50. + r * angle.sin(), 50. - r * angle.cos())
}

fn css(c: Rgb) -> String {
    format!("#{c:06x}")
}

/// The knob at `value` (normalized), in a 100 by 100 box: the track, the value's arc, the thumb, and the focus ring
/// when `focused`.
pub fn knob_svg(t: &Tokens, value: f32, focused: bool) -> String {
    let (r, value) = (40., value.clamp(0., 1.));
    let (sx, sy) = point(0., r);
    let (ex, ey) = point(1., r);
    let (vx, vy) = point(value, r);
    let large = u8::from(value > 2. / 3.);
    let mut svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="100" height="100">"#.to_string();
    svg += &format!(
        r#"<path d="M {sx:.3} {sy:.3} A {r} {r} 0 1 1 {ex:.3} {ey:.3}" fill="none" stroke="{}" stroke-opacity="0.55" stroke-width="6"/>"#,
        css(t.border)
    );
    if value > 0.001 {
        svg += &format!(r#"<path d="M {sx:.3} {sy:.3} A {r} {r} 0 {large} 1 {vx:.3} {vy:.3}" fill="none" stroke="{}" stroke-width="6"/>"#, css(t.accent));
    }
    svg += &format!(r#"<circle cx="{vx:.3}" cy="{vy:.3}" r="8" fill="{}"/>"#, css(t.text));
    if focused {
        svg += &format!(r#"<circle cx="50" cy="50" r="49" fill="none" stroke="{}" stroke-width="2"/>"#, css(t.focus));
    }
    svg + "</svg>"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: (f32, f32), b: (f32, f32)) -> bool {
        (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3
    }

    #[test]
    fn the_sweep_runs_from_lower_left_over_the_top_to_lower_right() {
        assert!(close(point(0., 40.), (21.716, 78.284)));
        assert!(close(point(0.5, 40.), (50., 10.)));
        assert!(close(point(1., 40.), (78.284, 78.284)));
        assert!(close(point(-1., 40.), point(0., 40.)));
    }

    #[test]
    fn the_knob_takes_its_colors_from_the_tokens() {
        let t = Tokens { accent: 0x123456, focus: 0xabcdef, ..Tokens::default() };
        let half = knob_svg(&t, 0.5, true);
        assert!(half.contains(r##"stroke="#123456""##) && half.contains(r##"stroke="#abcdef""##), "{half}");
        assert!(half.contains(r#"<circle cx="50.000" cy="10.000""#), "{half}");
        assert!(half.contains("0 0 1 50.000 10.000"), "a half sweep is the small arc: {half}");
        // The track is always the large arc; the value's is past two thirds.
        assert_eq!(knob_svg(&t, 0.9, false).matches("A 40 40 0 1 1").count(), 2);
        assert_eq!(knob_svg(&t, 0.6, false).matches("A 40 40 0 1 1").count(), 1);
        let empty = knob_svg(&t, 0., false);
        assert!(!empty.contains("#123456") && !empty.contains("#abcdef"), "no value arc at zero and no ring unfocused: {empty}");
    }
}

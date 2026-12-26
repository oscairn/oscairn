// SPDX-License-Identifier: AGPL-3.0-or-later
//! exp, log, log1p and pow in IEEE arithmetic alone, for a control curve's shape, a zone's velocity curve and a tempo
//! ramp: libms differ in the last bit (glibc's
//! log1p and macOS's do), so a value a curve gives would differ between platforms, and with it the
//! Performances that hold it. A few ulps from the best answer, the same everywhere.

const LN2_HI: f64 = 0.6931471803691238; // LN2_HI * k is exact for |k| < 2^20
const LN2_LO: f64 = 1.9082149292705877e-10;

/// 2^k for -1022 <= k <= 1023.
fn two_to(k: i32) -> f64 {
    f64::from_bits(((k + 1023) as u64) << 52)
}

pub fn exp(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if x > 709.78 {
        return f64::INFINITY;
    }
    if x < -745.2 {
        return 0.0;
    }
    let t = x * std::f64::consts::LOG2_E + if x < 0.0 { -0.5 } else { 0.5 };
    let k = t as i32; // to nearest
    let r = (x - f64::from(k) * LN2_HI) - f64::from(k) * LN2_LO; // |r| <= 0.35
    const INVERSE: [f64; 13] = [
        1.0 / 479001600.0,
        1.0 / 39916800.0,
        1.0 / 3628800.0,
        1.0 / 362880.0,
        1.0 / 40320.0,
        1.0 / 5040.0,
        1.0 / 720.0,
        1.0 / 120.0,
        1.0 / 24.0,
        1.0 / 6.0,
        0.5,
        1.0,
        1.0,
    ];
    let mut p = 1.0 / 6227020800.0; // 1/13!
    for i in INVERSE {
        p = p * r + i;
    }
    if k < -1020 {
        return p * two_to(k + 1000) * two_to(-1000); // the one rounding into the subnormals
    }
    if k > 1023 {
        return p * two_to(k - 1) * 2.0;
    }
    p * two_to(k)
}

pub fn log(x: f64) -> f64 {
    if x.is_nan() || x == f64::INFINITY {
        return x;
    }
    if x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 {
        return f64::NEG_INFINITY;
    }
    let mut v = x;
    let mut e = 0;
    if v.to_bits() >> 52 == 0 {
        v *= 18014398509481984.0; // a subnormal: scaled by 2^54
        e = -54;
    }
    e += (v.to_bits() >> 52) as i32 - 1022;
    v = f64::from_bits((v.to_bits() & 0x000f_ffff_ffff_ffff) | 0x3fe0_0000_0000_0000); // m in [0.5, 1)
    if v < std::f64::consts::FRAC_1_SQRT_2 {
        v *= 2.0;
        e -= 1;
    }
    let f = v - 1.0;
    let s = f / (2.0 + f); // log(m) = 2 atanh(s), |s| <= 0.1716
    let s2 = s * s;
    let mut p = 1.0 / 25.0;
    let mut n = 23;
    while n >= 1 {
        p = p * s2 + 1.0 / f64::from(n);
        n -= 2;
    }
    f64::from(e) * LN2_HI + (2.0 * s * p + f64::from(e) * LN2_LO)
}

pub fn log1p(x: f64) -> f64 {
    if x.is_nan() || x == f64::INFINITY {
        return x;
    }
    if x < -1.0 {
        return f64::NAN;
    }
    if x == -1.0 {
        return f64::NEG_INFINITY;
    }
    let u = 1.0 + x;
    if u == 1.0 {
        return x;
    }
    log(u) + (x - (u - 1.0)) / u // what 1 + x lost in rounding, to first order
}

pub fn pow(x: f64, y: f64) -> f64 {
    if y == 0.0 || x == 1.0 {
        return 1.0;
    }
    if x.is_nan() || y.is_nan() {
        return x + y;
    }
    if y == 1.0 {
        return x;
    }
    if y == 2.0 {
        return x * x;
    }
    if x == 0.0 {
        return if y > 0.0 { 0.0 } else { f64::INFINITY };
    }
    if x < 0.0 {
        if !(-9e15..=9e15).contains(&y) || y != (y as i64) as f64 {
            return f64::NAN;
        }
        let r = pow(-x, y);
        return if (y as i64) & 1 != 0 { -r } else { r };
    }
    if x == f64::INFINITY {
        return if y > 0.0 { x } else { 0.0 };
    }
    exp(y * log(x))
}

#[cfg(test)]
mod tests {
    #[test]
    fn near_the_libm() {
        for i in 0..=1000 {
            let x = f64::from(i) / 1000.0;
            for (ours, libm) in [(super::exp(4.0 * x), (4.0 * x).exp()), (super::log1p(53.6 * x), (53.6 * x).ln_1p()), (super::pow(x, 0.37), x.powf(0.37))] {
                assert!((ours - libm).abs() <= 8.0 * f64::EPSILON * libm.abs(), "{x}: {ours} against {libm}");
            }
        }
        assert_eq!((super::exp(0.0), super::log1p(0.0), super::pow(0.3, 2.0)), (1.0, 0.0, 0.3 * 0.3));
    }

    /// Where macOS's libm and glibc's (x86_64 and arm64) round apart: these bits on every platform.
    #[test]
    fn where_libms_differ() {
        // A tempo ramp from 61 to 126 BPM (transport.rs, transport.cpp): macOS's log ends ...61.
        assert_eq!(super::log(126.0 / 61.0).to_bits(), 0x3fe7_368a_ed7f_9a62);
        // A zone's velocity curve 1.5 at MIDI velocity 37 (route.rs, note_zone.h): macOS's pow ends ...3f.
        assert_eq!(super::pow(37.0 / 127.0, 1.5).to_bits(), 0x3fc4_20d7_e5a4_af40);
    }
}

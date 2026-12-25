//! Sine and cosine for geographic angles. Use the fdlibm coefficients
//! with fused Horner evaluation to match the AArch64 Java 17 reference.
//! Even a single ulp can move a projection across a shared vertex.
//!
//! Coefficients from fdlibm (k_sin, k_cos and rem_pio2).
//! Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.
//! Developed at SunSoft, a Sun Microsystems, Inc. business.
//! Permission to use, copy, modify, and distribute this
//! software is freely granted, provided that this notice
//! is preserved.

const SIN: [f64; 6] = [
    -0.16666666666666632,
    0.00833333333332249,
    -0.0001984126982985795,
    2.7557313707070068e-6,
    -2.5050760253406863e-8,
    1.58969099521155e-10,
];
const COS: [f64; 6] = [
    0.0416666666666666,
    -0.001388888888887411,
    2.480158728947673e-5,
    -2.7557314351390663e-7,
    2.087572321298175e-9,
    -1.1359647557788195e-11,
];

#[inline]
fn poly(z: f64, c: &[f64; 6]) -> f64 {
    c[5].mul_add(z, c[4])
        .mul_add(z, c[3])
        .mul_add(z, c[2])
        .mul_add(z, c[1])
}

#[inline]
fn trig(angle: f64, cosine: bool) -> f64 {
    let a = angle.abs();
    if a > std::f64::consts::PI {
        return if cosine {
            libm::cos(angle)
        } else {
            libm::sin(angle)
        };
    }
    // Reduce to [-pi/4, pi/4], retaining the low part for near-axis points.
    let quadrant = if a <= std::f64::consts::FRAC_PI_4 {
        0
    } else if a < 3.0 * std::f64::consts::FRAC_PI_4 {
        1
    } else {
        2
    };
    let n = quadrant as f64;
    let mut hi = a - n * 1.5707963267341256;
    let mut lo = n * 6.077100506506192e-11;
    if hi.abs() < 0.00001 {
        hi -= n * 6.077100506303966e-11;
        lo = n * 2.0222662487959506e-21;
    }
    let x = hi - lo;
    let tail = (hi - x) - lo;
    let z = x * x;
    let phase = quadrant + i32::from(cosine);
    let value = if phase % 2 == 0 {
        let v = x * z;
        let p = poly(z, &SIN);
        if quadrant == 0 {
            v.mul_add(z.mul_add(p, SIN[0]), x)
        } else {
            let correction = (-v).mul_add(p, 0.5 * tail);
            x + v.mul_add(SIN[0], (-z).mul_add(correction, tail))
        }
    } else {
        let p = z.mul_add(poly(z, &COS), COS[0]);
        // Split the leading 1 to avoid cancellation near pi/4.
        let top = a.to_bits() >> 32;
        let split = if top <= 0x3fd33333 {
            0.0
        } else if top > 0x3fe90000 {
            0.28125
        } else {
            f64::from_bits((top - 0x200000) << 32)
        };
        (1.0 - split) - ((0.5 * z - split) - (z * z).mul_add(p, -x * tail))
    };
    if (phase >= 2) ^ (!cosine && angle.is_sign_negative()) {
        -value
    } else {
        value
    }
}

#[inline]
pub(super) fn sin(angle: f64) -> f64 {
    trig(angle, false)
}
#[inline]
pub(super) fn cos(angle: f64) -> f64 {
    trig(angle, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_java_math_across_quadrants() {
        for (x, s, c) in [
            (1.3921134134648185, 0.9840786368394168, 0.1777336111045831),
            (-2.328989831525547, -0.7260793606718292, -0.6876109088768064),
            (-3.012887297864534, -0.1283503144094296, -0.9917288927882462),
            (0.8131495468158166, 0.7264551860409884, 0.6872138405723163),
        ] {
            assert_eq!((sin(x), cos(x)), (s, c));
        }
    }
}

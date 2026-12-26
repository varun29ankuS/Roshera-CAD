//! The meridians of the surfaces of revolution that are neither lines nor
//! whole circles clear of the axis: the ellipse, the parabola and the two
//! hyperbolas, which turn into the quadrics of revolution, and the arc of a
//! circle that reaches the axis, which turns into a lemon or an apple.
//!
//! Each is the curve `v ↦ (ρ(v), z(v))` in the half plane `ρ ≥ 0`, `z`
//! rising with `v` where the surface looks away from its axis, so that
//! `∂S/∂u × ∂S/∂v` is the surface's outward normal as it is for the five
//! older surfaces:
//!
//! | meridian | `ρ` | `z` | poles |
//! |---|---|---|---|
//! | ellipse | `a cos v` | `b sin v` | `±π/2`, smooth |
//! | parabola | `v` | `k v²` | `0`, smooth |
//! | cup (one sheet of a two-sheet hyperboloid) | `a sinh v` | `b cosh v` | `0`, smooth |
//! | waist (the one-sheet hyperboloid) | `a cosh v` | `b sinh v` | none |
//! | spindle | `R + r cos v` | `r sin v` | `±acos(−R/r)`, a point |
//!
//! A spindle's `R` is signed, `|R| < r`: the arc is the part of the circle
//! about `(R, 0)` with `ρ ≥ 0`, the apple's long one where `R > 0` and the
//! lemon's short one where `R < 0`.
//!
//! **Nearest point.** The nearest point of a surface of revolution lies in
//! the half plane of the point asked about. On the ellipse and both
//! hyperbolas, with `t` the tangent (or cotangent) of the eccentric angle or
//! the hyperbolic sine of `v`, the distance is stationary where
//! `K t − L t/√(1 + t²) = M` with `K, M ≥ 0`. For `t ≥ 0` the left side is
//! convex where `L ≥ 0` and concave and rising where `L < 0`, and starts at
//! `0 ≤ M`: it has one root past the start, which Newton's steps approach
//! from one side ([`root`]). No sample is taken and no start is guessed.

use std::f64::consts::FRAC_PI_2;

/// A meridian in the half plane `(ρ, z)` about its surface's axis.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Meridian {
    /// The half ellipse of half axes `a` across the axis and `b` along it.
    Ellipse {
        /// Across the axis, positive.
        a: f64,
        /// Along the axis, positive.
        b: f64,
    },
    /// The half parabola `z = k ρ²`, `k` positive.
    Parabola {
        /// Rise over the square of the radius, positive.
        k: f64,
    },
    /// The half branch `z = b √(1 + ρ²/a²)`.
    Cup {
        /// Across the axis, positive.
        a: f64,
        /// The vertex's height over the centre, positive.
        b: f64,
    },
    /// The branch `ρ = a √(1 + z²/b²)`.
    Waist {
        /// The waist's radius, positive.
        a: f64,
        /// Along the axis, positive.
        b: f64,
    },
    /// The arc with `ρ ≥ 0` of the circle of radius `minor` about
    /// `(major, 0)`, `|major| < minor`.
    Spindle {
        /// The circle's centre from the axis, on the arc's own side.
        major: f64,
        /// The circle's radius, positive.
        minor: f64,
    },
}

/// Where a quadric of revolution's squared radius stands at each height:
/// `ρ² = c0 + c1 z + c2 z²`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Squared {
    pub c0: f64,
    pub c1: f64,
    pub c2: f64,
}

impl Squared {
    /// `ρ²` at height `z`.
    pub fn at(&self, z: f64) -> f64 {
        self.c0 + z * (self.c1 + z * self.c2)
    }
}

/// The most steps [`root`] takes: some six do away from an evolute's cusp,
/// where three roots meet and each step takes a third off what is left.
const STEPS: usize = 200;

/// The one root past the start of `K t − L t/√(1 + t²) = M` on `t ≥ 0`, for
/// `K > 0` and `M ≥ 0`.
fn root(k: f64, l: f64, m: f64) -> f64 {
    if m <= 0.0 {
        return if l > k {
            ((l / k) * (l / k) - 1.0).sqrt()
        } else {
            0.0
        };
    }
    // Convex, from where it is known to be past the root; or concave and
    // rising, from the start.
    let falling = l >= 0.0;
    let mut t = if falling { (m + l) / k } else { 0.0 };
    for _ in 0..STEPS {
        let h = (1.0 + t * t).sqrt();
        let step = (k * t - l * t / h - m) / (k - l / (h * h * h));
        let next = t - step;
        let moves = if falling { next < t } else { next > t };
        if !(moves && next.is_finite()) {
            break;
        }
        t = next;
    }
    t.max(0.0)
}

impl Meridian {
    /// `(ρ, z)` at `v`.
    pub(crate) fn at(&self, v: f64) -> (f64, f64) {
        match *self {
            Meridian::Ellipse { a, b } => (a * v.cos(), b * v.sin()),
            Meridian::Parabola { k } => (v, k * v * v),
            Meridian::Cup { a, b } => (a * v.sinh(), b * v.cosh()),
            Meridian::Waist { a, b } => (a * v.cosh(), b * v.sinh()),
            Meridian::Spindle { major, minor } => (major + minor * v.cos(), minor * v.sin()),
        }
    }

    /// `(ρ′, z′)` at `v`.
    pub(crate) fn rate(&self, v: f64) -> (f64, f64) {
        match *self {
            Meridian::Ellipse { a, b } => (-a * v.sin(), b * v.cos()),
            Meridian::Parabola { k } => (1.0, 2.0 * k * v),
            Meridian::Cup { a, b } => (a * v.cosh(), b * v.sinh()),
            Meridian::Waist { a, b } => (a * v.sinh(), b * v.cosh()),
            Meridian::Spindle { minor, .. } => (-minor * v.sin(), minor * v.cos()),
        }
    }

    /// The unit outward normal's parts along `ρ` and along the axis.
    pub(crate) fn normal(&self, v: f64) -> (f64, f64) {
        let (dr, dz) = self.rate(v);
        let n = dr.hypot(dz);
        (dz / n, -dr / n)
    }

    /// The `v` a spindle's arc ends at, either way.
    fn tip(major: f64, minor: f64) -> f64 {
        (-major / minor).clamp(-1.0, 1.0).acos()
    }

    /// The `v` of the lower pole and of the upper.
    pub(crate) fn poles(&self) -> (Option<f64>, Option<f64>) {
        match *self {
            Meridian::Ellipse { .. } => (Some(-FRAC_PI_2), Some(FRAC_PI_2)),
            Meridian::Parabola { .. } | Meridian::Cup { .. } => (Some(0.0), None),
            Meridian::Waist { .. } => (None, None),
            Meridian::Spindle { major, minor } => {
                let tip = Self::tip(major, minor);
                (Some(-tip), Some(tip))
            }
        }
    }

    /// Whether the surface has no one normal at its poles.
    pub(crate) fn pointed(&self) -> bool {
        matches!(self, Meridian::Spindle { .. })
    }

    /// Whether the surface closes on itself, and so bounds a solid alone.
    pub(crate) fn closed(&self) -> bool {
        matches!(self, Meridian::Ellipse { .. } | Meridian::Spindle { .. })
    }

    /// The heights the meridian runs over.
    pub(crate) fn heights(&self) -> (f64, f64) {
        match *self {
            Meridian::Ellipse { b, .. } => (-b, b),
            Meridian::Parabola { .. } => (0.0, f64::INFINITY),
            Meridian::Cup { b, .. } => (b, f64::INFINITY),
            Meridian::Waist { .. } => (f64::NEG_INFINITY, f64::INFINITY),
            // The apple's arc passes over its own tips.
            Meridian::Spindle { major, minor } if major >= 0.0 => (-minor, minor),
            Meridian::Spindle { major, minor } => {
                let h = ((minor - major) * (minor + major)).sqrt();
                (-h, h)
            }
        }
    }

    /// The squared radius at each height; `None` for a spindle, which is no
    /// quadric.
    pub(crate) fn squared(&self) -> Option<Squared> {
        let (c0, c1, c2) = match *self {
            Meridian::Ellipse { a, b } => (a * a, 0.0, -(a / b) * (a / b)),
            Meridian::Parabola { k } => (0.0, 1.0 / k, 0.0),
            Meridian::Cup { a, b } => (-a * a, 0.0, (a / b) * (a / b)),
            Meridian::Waist { a, b } => (a * a, 0.0, (a / b) * (a / b)),
            Meridian::Spindle { .. } => return None,
        };
        Some(Squared { c0, c1, c2 })
    }

    /// The `v` of the meridian's point nearest `(ρ, z)`, `ρ ≥ 0`.
    pub(crate) fn nearest(&self, rho: f64, z: f64) -> f64 {
        match *self {
            Meridian::Ellipse { a, b } => {
                let h = z.abs();
                // By the tangent of the eccentric angle where the ellipse is
                // flat, by its cotangent where it is long: whichever keeps
                // `L ≥ 0`.
                let v = if a >= b {
                    if rho * a > 0.0 {
                        root(rho * a, (a - b) * (a + b), h * b).atan()
                    } else if a > b || h > 0.0 {
                        FRAC_PI_2
                    } else {
                        0.0
                    }
                } else if h * b > 0.0 {
                    FRAC_PI_2 - root(h * b, (b - a) * (b + a), rho * a).atan()
                } else {
                    0.0
                };
                if z < 0.0 {
                    -v
                } else {
                    v
                }
            }
            Meridian::Parabola { k } => {
                // `2k²v³ + (1 − 2kz) v = ρ`: one positive root, and convex
                // from there on.
                if rho <= 0.0 {
                    let past = 2.0 * k * z - 1.0;
                    return if past > 0.0 {
                        (past / (2.0 * k * k)).sqrt()
                    } else {
                        0.0
                    };
                }
                let mut v = rho.max((z / k).max(0.0).sqrt());
                for _ in 0..STEPS {
                    let lin = 1.0 - 2.0 * k * z;
                    let f = (2.0 * k * k * v * v + lin) * v - rho;
                    let next = v - f / (6.0 * k * k * v * v + lin);
                    if !(next < v && next.is_finite()) {
                        break;
                    }
                    v = next;
                }
                v
            }
            Meridian::Cup { a, b } => root(a * a + b * b, z * b, rho * a).asinh(),
            Meridian::Waist { a, b } => {
                let v = root(a * a + b * b, rho * a, z.abs() * b).asinh();
                if z < 0.0 {
                    -v
                } else {
                    v
                }
            }
            Meridian::Spindle { major, minor } => {
                let tip = Self::tip(major, minor);
                z.atan2(rho - major).clamp(-tip, tip)
            }
        }
    }

    /// The signed distance from `(ρ, z)`, `ρ ≥ 0`: positive on the side the
    /// surface looks to. Read along the normal at the nearest point, which
    /// an error in that point moves by its square alone.
    pub(crate) fn signed_distance(&self, rho: f64, z: f64) -> f64 {
        if let Meridian::Spindle { major, minor } = *self {
            let (x, y) = (rho - major, z);
            let off = x.hypot(y) - minor;
            let tip = Self::tip(major, minor);
            if y.atan2(x).abs() <= tip {
                return off;
            }
            // Past an end of the arc: the tip there is nearest.
            let h = ((minor - major) * (minor + major)).sqrt();
            return rho.hypot(z.abs() - h).copysign(off);
        }
        let v = self.nearest(rho, z);
        let (r, h) = self.at(v);
        let (nr, nz) = self.normal(v);
        (rho - r) * nr + (z - h) * nz
    }

    /// `(ρ″, z″)` at `v`.
    pub(crate) fn turn(&self, v: f64) -> (f64, f64) {
        match *self {
            Meridian::Ellipse { a, b } => (-a * v.cos(), -b * v.sin()),
            Meridian::Parabola { k } => (0.0, 2.0 * k),
            Meridian::Cup { a, b } => (a * v.sinh(), b * v.cosh()),
            Meridian::Waist { a, b } => (a * v.cosh(), b * v.sinh()),
            Meridian::Spindle { minor, .. } => (-minor * v.cos(), -minor * v.sin()),
        }
    }

    /// The meridian's curvature at `v`, positive where it bends away from its
    /// normal, as a ball does.
    pub(crate) fn bend(&self, v: f64) -> f64 {
        let ((dr, dz), (ddr, ddz)) = (self.rate(v), self.turn(v));
        (dr * ddz - dz * ddr) / dr.hypot(dz).powi(3)
    }

    /// The meridian of the surface `k` times as large.
    pub(crate) fn scaled(&self, by: f64) -> Meridian {
        match *self {
            Meridian::Ellipse { a, b } => Meridian::Ellipse {
                a: a * by,
                b: b * by,
            },
            Meridian::Parabola { k } => Meridian::Parabola { k: k / by },
            Meridian::Cup { a, b } => Meridian::Cup {
                a: a * by,
                b: b * by,
            },
            Meridian::Waist { a, b } => Meridian::Waist {
                a: a * by,
                b: b * by,
            },
            Meridian::Spindle { major, minor } => Meridian::Spindle {
                major: major * by,
                minor: minor * by,
            },
        }
    }

    /// The `v` at which an open surface with a pole is `rho` from its axis.
    /// `0` on the others, which reach a radius twice or not from the axis on.
    pub(crate) fn at_radius(&self, rho: f64) -> f64 {
        match *self {
            Meridian::Parabola { .. } => rho,
            Meridian::Cup { a, .. } => (rho / a).asinh(),
            _ => 0.0,
        }
    }

    /// The `v` at which the waist stands at height `z`; `0` on the others.
    pub(crate) fn at_height(&self, z: f64) -> f64 {
        match *self {
            Meridian::Waist { b, .. } => (z / b).asinh(),
            _ => 0.0,
        }
    }

    /// The farthest the surface reaches from its axis between the heights
    /// `h0` and `h1`.
    pub(crate) fn widest(&self, h0: f64, h1: f64) -> f64 {
        match *self {
            Meridian::Ellipse { a, .. } => a,
            Meridian::Spindle { major, minor } => major + minor,
            _ => self
                .squared()
                .map_or(0.0, |s| s.at(h0).max(s.at(h1)).max(0.0).sqrt()),
        }
    }

    /// A length the surface bends by nowhere less than: the scale of a step
    /// along it.
    pub(crate) fn finest(&self) -> f64 {
        match *self {
            Meridian::Ellipse { a, b } => a.min(b) * (a.min(b) / a.max(b)),
            Meridian::Parabola { k } => 0.5 / k,
            Meridian::Cup { a, b } => a.min(a * a / b),
            Meridian::Waist { a, b } => a.min(b * b / a),
            Meridian::Spindle { major, minor } => major + minor,
        }
    }

    /// `∫ ρ √(ρ′² + z′²) dv` from `0` to `v`: the area
    /// of the zone between, over each radian about the axis.
    ///
    /// Of the quadrics, by `s` the sine or hyperbolic function `ρ dv` is the
    /// rate of: `∫ √(b² ± e s²) ds`, elementary, through one function
    /// ([`arc_ratio`]) that passes from the arcsine to its hyperbolic twin
    /// through the ball without a step.
    pub(crate) fn zone(&self, v: f64) -> f64 {
        match *self {
            Meridian::Ellipse { a, b } => {
                let s = v.sin();
                let e = (a - b) * (a + b);
                let q = (b * b + e * s * s).max(0.0).sqrt();
                0.5 * a * (s * q + b * s * arc_ratio(e * s * s / (b * b)))
            }
            Meridian::Parabola { k } => {
                // `((1 + 4k²v²)^{3/2} − 1) / 12k²`, its leading one divided
                // out.
                let t = (1.0 + 4.0 * k * k * v * v).sqrt();
                v * v * (t * t + t + 1.0) / (3.0 * (t + 1.0))
            }
            Meridian::Cup { a, b } => {
                let m2 = a * a + b * b;
                let m = m2.sqrt();
                let sh = v.sinh();
                let q = (a * a + m2 * sh * sh).sqrt();
                // `½(s q − a) − ½(b²/m) ln((m s + q) / (m + a))` with `s =
                // cosh v`, by the small excesses of `s` and `q` over what they
                // start from.
                let (up, dq) = (2.0 * (0.5 * v).sinh().powi(2), m2 * sh * sh / (q + a));
                let log = ((m * up + dq) / (m + a)).ln_1p();
                0.5 * a * (up * q + dq - b * b / m * log)
            }
            Meridian::Waist { a, b } => {
                let m2 = a * a + b * b;
                let s = v.sinh();
                let q = (b * b + m2 * s * s).sqrt();
                0.5 * a * (s * q + b * s * arc_ratio(m2 * s * s / (b * b)))
            }
            Meridian::Spindle { major, minor } => minor * (major * v + minor * v.sin()),
        }
    }

    /// `∫ ρ (ρ z′ − z ρ′) dv` from `0` to `v`: `(x −
    /// o)·n` over that zone, over each radian about the axis, `o`
    /// the frame's origin.
    pub(crate) fn cone_to(&self, v: f64) -> f64 {
        match *self {
            Meridian::Ellipse { a, b } => a * a * b * v.sin(),
            Meridian::Parabola { k } => 0.25 * k * v.powi(4),
            Meridian::Cup { a, b } => -2.0 * a * a * b * (0.5 * v).sinh().powi(2),
            Meridian::Waist { a, b } => a * a * b * v.sinh(),
            Meridian::Spindle { major, minor } => {
                let (s, c) = v.sin_cos();
                minor
                    * ((major * major + minor * minor) * s
                        + 1.5 * major * minor * v
                        + 0.5 * major * minor * s * c)
            }
        }
    }
}

/// `asinh(√y)/√y` for `y > 0`, `asin(√−y)/√−y` for `y < 0`, and the one that
/// both come to between them.
fn arc_ratio(y: f64) -> f64 {
    let x = y.abs().sqrt();
    if x == 0.0 {
        1.0
    } else if y > 0.0 {
        x.asinh() / x
    } else {
        x.min(1.0).asin() / x
    }
}

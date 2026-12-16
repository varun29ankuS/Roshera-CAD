//! Two tori whose axes are parallel, whose tubes have one radius `r` and
//! whose centre circles lie in one plane square to the axes, as two rounds of
//! one radius along two arcs of a plate's outline make where the arcs meet.
//!
//! A point at height `ζ` above that plane, `ρ₁` and `ρ₂` from the two axes,
//! lies on both where `(ρ₁ − a₁)² + ζ² = r² = (ρ₂ − a₂)² + ζ²`: so
//! `ρ₂ − a₂ = σ(ρ₁ − a₁)` with `σ` either sign, and each sign is a branch.
//! Along a branch `ρ₁ − a₁ = r cos ψ` and `ζ = r sin ψ`; the point is then
//! where the circles of radii `ρ₁` and `ρ₂` about the two axes meet in the
//! plane at that height, on either side of the line through the axes. The
//! tori touch only where the two branches cross, at `ψ = ±π/2` on both tubes'
//! tops and bottoms: those are the nodes.
//!
//! Ported from springrep `src/boolean/ssi/tori.rs` (`intersect`, `meet`,
//! `touching`, `branch`) (MIT OR Apache-2.0, Copyright (c) 2026 Springcraft,
//! Inc.). See `geometry-engine/NOTICE`.

use std::f64::consts::TAU;

use super::{parallel, Curves, RawCurve, Ssi, SsiCurve};
use crate::math::{Point3, Vector3};
use crate::operations::boolean_general::curve::IntersectionCurve;
use crate::operations::boolean_general::surface::AnalyticSurface;
use crate::operations::boolean_general::tol;

/// The intersection of `a` and `b`, two tori as the module describes; `None`
/// for any other pair, and where a branch only touches the other side or ends
/// just where it would close.
pub(super) fn intersect(a: &AnalyticSurface, b: &AnalyticSurface) -> Option<Ssi> {
    let (
        AnalyticSurface::Torus {
            frame: p,
            major: a1,
            minor: r,
        },
        AnalyticSurface::Torus {
            frame: q,
            major: a2,
            minor: qr,
        },
    ) = (*a, *b)
    else {
        return None;
    };
    if (qr - r).abs() > tol::LINEAR
        || a1 <= r + tol::LINEAR
        || a2 <= r + tol::LINEAR
        || !parallel(p.z, q.z)
    {
        return None;
    }
    let z = p.z;
    let o1 = p.origin;
    let apart = q.origin - o1;
    if apart.dot(&z).abs() > tol::LINEAR {
        return None;
    }
    let across = apart - z * apart.dot(&z);
    let d = across.magnitude();
    // Tori about one axis are coaxial surfaces, with closed forms of their own.
    if d <= tol::LINEAR {
        return None;
    }
    let e = across * (1.0 / d);
    let f = z.cross(&e);
    let mut curves = Vec::new();
    for sigma in [1.0, -1.0] {
        if !branch(a, b, sigma, (o1, e, f, z), d, (a1, a2, r), &mut curves)? {
            return None;
        }
    }
    // Where both branches cross, both tubes' tops or bottoms, if the centre
    // circles meet.
    let mut nodes = Vec::new();
    if let Some((x, h)) = meet(a1, a2, d) {
        for zeta in [r, -r] {
            for side in [1.0, -1.0] {
                nodes.push(o1 + e * x + f * (side * h) + z * zeta);
            }
        }
    }
    Some(Ssi::Curves(Curves {
        curves,
        nodes,
        ..Curves::default()
    }))
}

/// Where circles of radii `r1` and `r2` about centres `d` apart meet: the
/// distance `x` along the line from the first centre to the second, and the
/// distance `h` off it either side. `None` where they do not meet.
fn meet(r1: f64, r2: f64, d: f64) -> Option<(f64, f64)> {
    let (inner, outer) = (d - (r1 - r2).abs(), r1 + r2 - d);
    (inner >= 0.0 && outer >= 0.0).then(|| touching(r1, r2, d))
}

/// [`meet`] where the circles are known to meet: a margin that rounding
/// takes below zero is zero, the circles touching. The margins are written
/// apart so that `h`, which falls as their square root, keeps its digits
/// where they nearly touch.
fn touching(r1: f64, r2: f64, d: f64) -> (f64, f64) {
    let outer = (r1 + r2 - d).max(0.0);
    let first = (r2 - r1 + d).max(0.0);
    let x = (r1 * r1 - r2 * r2 + d * d) / (2.0 * d);
    let short = first * outer / (2.0 * d);
    let h2 = short * (2.0 * r1 - short);
    (x, h2.max(0.0).sqrt())
}

/// The branch `ρ₂ − a₂ = σ(ρ₁ − a₁)` fitted into `curves`. `Some(false)`
/// where it only touches across the line through the axes, or closes on it;
/// `None` where a fit is refused.
fn branch(
    p: &AnalyticSurface,
    q: &AnalyticSurface,
    sigma: f64,
    (o1, e, f, z): (Point3, Vector3, Vector3, Vector3),
    d: f64,
    (a1, a2, r): (f64, f64, f64),
    curves: &mut Vec<SsiCurve>,
) -> Option<bool> {
    // In c = cos ψ, ρ₁ = a₁ + rc and ρ₂ = a₂ + σrc: the circles meet where
    // |a₁ − a₂ + (1 − σ)rc| ≤ d and a₁ + a₂ + (1 + σ)rc ≥ d, each an interval.
    let (mut lo, mut hi) = (-1.0f64, 1.0f64);
    let mut within = |k: f64, m: f64, bound: f64| {
        // k + m·c ≤ bound
        if m.abs() <= f64::EPSILON {
            if k > bound {
                lo = 1.0;
                hi = -1.0;
            }
        } else if m > 0.0 {
            hi = hi.min((bound - k) / m);
        } else {
            lo = lo.max((bound - k) / m);
        }
    };
    let (dk, dm) = (a1 - a2, (1.0 - sigma) * r);
    within(dk, dm, d);
    within(-dk, -dm, d);
    within(-(a1 + a2), -(1.0 + sigma) * r, -d);
    let room = tol::LINEAR / r;
    if hi < lo - room {
        return Some(true);
    }
    // An interval that is all but a point, or that ends all but at ψ = 0 or
    // π, is not this closed form's.
    if hi - lo <= room || (lo > -1.0 && lo + 1.0 <= room) || (hi < 1.0 && 1.0 - hi <= room) {
        return Some(false);
    }
    let at = |psi: f64, side: f64| {
        let (s, c) = psi.sin_cos();
        let c = c.clamp(lo, hi);
        let (x, h) = touching(a1 + r * c, a2 + sigma * r * c, d);
        o1 + e * x + f * (side * h) + z * (r * s)
    };
    let mut fit = |sample: &dyn Fn(f64) -> Point3| -> Option<()> {
        let c = IntersectionCurve::fit_sampled(sample, (0.0, TAU), *p, *q, true, 24).ok()?;
        let range = c.domain();
        curves.push(SsiCurve {
            curve: RawCurve::Fitted(c),
            range,
            closed: true,
            tangent: false,
        });
        Some(())
    };
    if lo <= -1.0 && hi >= 1.0 {
        // Two whole loops, one either side.
        for side in [1.0, -1.0] {
            fit(&|psi| at(psi, side))?;
        }
        return Some(true);
    }
    // The intervals of ψ, each with the circles touching at both ends. Over
    // each the loop runs out along one side and back along the other, so that
    // both sides meet smoothly at its ends.
    let spans: Vec<(f64, f64)> = if hi >= 1.0 {
        let b = lo.acos();
        vec![(-b, b)]
    } else if lo <= -1.0 {
        let a = hi.acos();
        vec![(a, TAU - a)]
    } else {
        let (a, b) = (hi.acos(), lo.acos());
        vec![(a, b), (-b, -a)]
    };
    for (pa, pb) in spans {
        let sample = |tau: f64| {
            let psi = pa + (pb - pa) * 0.5 * (1.0 - tau.cos());
            let side = if tau.sin() >= 0.0 { 1.0 } else { -1.0 };
            at(psi, side)
        };
        fit(&sample)?;
    }
    Some(true)
}

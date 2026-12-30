//! The area of a face on a helicoid, and its share of the enclosed volume,
//! `⅓ ∬ (x − c)·n dA`, from its loops alone.
//!
//! With `P(u, v) = o + v·e(u) + (slope·v + rise·u)·z` and `N = P_u × P_v`,
//! `|N| = √(v²(1 + slope²) + rise²)` and, for `w = o − c`,
//! `(P − c)·N = −rise·u·v − v·(w·z) + slope·v·(w·e) + rise·(w·e′)`. Both have
//! their integral along `v` from nothing in closed form, and by Green's theorem
//! `∬ F du dv = ∮ −G du` round the loops, which run counter-clockwise in the
//! parameter plane where the face looks along `N`. A point of a helicoid has one
//! `u`, whichever turn it is on, so nothing is lifted from piece to piece; a
//! ruling adds nothing (`du = 0`).

use super::revolved_measure::nodes;
use super::{KeptFace, Selected};
use crate::math::{Point3, Vector3};
use crate::operations::boolean_general::surface::{helicoid_form, AnalyticSurface};
use crate::primitives::helicoid::HelicoidForm;

/// `f`'s area and share about `c`, with `parts` Gauss–Legendre parts to each
/// turn of an edge; `None` where a loop does not evaluate or reaches the axis.
pub(super) fn at(f: &KeptFace, sel: &Selected, c: Point3, parts: usize) -> Option<(f64, f64)> {
    let AnalyticSurface::Helicoid { frame, slope, rise } = f.surface else {
        return None;
    };
    let form = helicoid_form(&frame, slope, rise);
    let w = frame.origin - c;
    let (wx, wy, wz) = (w.dot(&frame.x), w.dot(&frame.y), w.dot(&frame.z));
    let steep = (1.0 + slope * slope).sqrt();
    // `∫₀^v √((steep·t)² + rise²) dt`.
    let g_area = |v: f64| {
        0.5 * (v * (steep * v).hypot(rise) + rise * rise / steep * (steep * v / rise.abs()).asinh())
    };
    let (mut area, mut share) = (0.0, 0.0);
    for h in f.loops.iter().flatten() {
        for (p, d, weight) in nodes(f, sel, h, parts)? {
            let (u, v) = form.invert(p);
            if !(v > 0.0) {
                return None;
            }
            let (s, k) = u.sin_cos();
            let (out, on) = (wx * k + wy * s, wy * k - wx * s);
            let du = weight * (d.dot(&frame.y) * k - d.dot(&frame.x) * s) / v;
            area -= g_area(v) * du;
            share -= (0.5 * v * v * (slope * out - rise * u - wz) + rise * v * on) * du;
        }
    }
    let side = if f.reversed { -1.0 } else { 1.0 };
    let (area, share) = (side * area, share / 3.0);
    (area.is_finite() && share.is_finite()).then_some((area, share))
}

/// The point of the helicoid nearest `p`, and how fast it moves where `p` moves
/// with `d`: from the derivative of `(p − P)·P_u = (p − P)·P_v = 0`.
pub(super) fn foot_rate(form: &HelicoidForm, p: Point3, d: Vector3) -> Option<(Point3, Vector3)> {
    let all = (f64::NEG_INFINITY, f64::INFINITY);
    let (u, v) = form.nearest(p, all, (0.0, f64::INFINITY));
    let foot = form.point(u, v);
    let (_, pu, pv) = form.partials(u, v);
    let [uu, uv, vv] = form.seconds(u, v);
    let off = p - foot;
    let (a, b, k) = (
        pu.dot(&pu) - off.dot(&uu),
        pu.dot(&pv) - off.dot(&uv),
        pv.dot(&pv) - off.dot(&vv),
    );
    let (r, s) = (d.dot(&pu), d.dot(&pv));
    let det = a * k - b * b;
    if !(det.abs() > 0.0) {
        return None;
    }
    let (du, dv) = ((r * k - s * b) / det, (s * a - r * b) / det);
    Some((foot, pu * du + pv * dv))
}

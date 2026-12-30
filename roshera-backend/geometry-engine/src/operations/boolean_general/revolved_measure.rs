//! The area of a face on a turned conic or spindle, and its share of the
//! enclosed volume, `⅓ ∬ (x − c)·n dA`, from its loops alone.
//!
//! By the angle `u` about the axis and the place `v` along the meridian both
//! are `∬ F(v) dv du`, `F` the area's `ρ √(ρ′² + z′²)` or the cone's from the
//! frame's origin, `ρ (ρ z′ − z ρ′)`; `n` over the face is `½ ∮ (x − o) × dx`
//! for the part `c` stands off the origin. Both `F` have their integral `P`
//! from `v = 0` in closed form ([`Meridian::zone`], [`Meridian::cone_to`]),
//! and round a loop `∬ F = ∮ −P du` by Green's theorem.
//!
//! **Poles.** `du` has no value on the axis. A paraboloid's and a cup's `P`
//! vanishes at their one pole, and `P du` with it. A closed surface has two,
//! and `P` is `±P₁` there. Taken onto the unit sphere along its meridians, at
//! the latitude `β`, `P = P₁ sin β + R` with `R` nothing at either pole: the
//! first is `P₁` times the solid angle of the face's image, which a form with
//! its one pole wherever the loops are clear of it gives (as a sphere's area
//! is read), and `R du` is smooth right through both.

use super::{
    curve_nodes, joins, off_nodes, piece_curve, smooth_spans, stands_off, surface_moment, KeptFace,
    PieceCurve, Selected,
};
use crate::math::{Point3, Vector3};
use crate::operations::boolean_general::arrange::Half;
use crate::operations::boolean_general::chart::{latitude, Chart};
use crate::operations::boolean_general::meridian::Meridian;
use crate::operations::boolean_general::surface::{unit, AnalyticSurface, Frame};

/// `f`'s area and share about `c`, with `parts` Gauss–Legendre parts to each
/// smooth span of an edge; `None` where a loop does not evaluate, or passes
/// through the point its chart is projected from.
pub(super) fn at(f: &KeptFace, sel: &Selected, c: Point3, parts: usize) -> Option<(f64, f64)> {
    let AnalyticSurface::Revolved { frame, meridian } = f.surface else {
        return None;
    };
    let top = meridian.poles().1;
    // Over the whole of a closed surface's upper half, for each radian.
    let ends = top.map(|v| (meridian.zone(v), meridian.cone_to(v)));
    let away = match f.chart {
        Chart::Sphere { d, .. } => -d,
        _ => frame.z,
    };
    let mut twice = Vector3::ZERO;
    let (mut turns, mut area, mut cone) = (0.0, 0.0, 0.0);
    for h in f.loops.iter().flatten() {
        twice = twice + surface_moment(f, sel, h, frame.origin, parts)?;
        for (p, d, w) in nodes(f, sel, h, parts)? {
            let on = On::new(&frame, &meridian, p, d);
            let (mut zone, mut to) = (meridian.zone(on.v), meridian.cone_to(on.v));
            if let Some((z1, t1)) = ends {
                let (b, db) = on.on_ball(&frame, &meridian);
                let den = 1.0 + b.dot(&away);
                if !(den > 1e-12) {
                    return None;
                }
                turns += w * b.cross(&db).dot(&away) / den;
                let up = b.dot(&frame.z);
                zone -= z1 * up;
                to -= t1 * up;
            }
            // `R` falls off as `ρ²` towards a pole, `du` grows as `1/ρ`.
            if on.rho > 0.0 {
                let du = w * on.round / on.rho;
                area -= zone * du;
                cone -= to * du;
            }
        }
    }
    if let Some((z1, t1)) = ends {
        area += z1 * turns;
        cone += t1 * turns;
    }
    // The loops run round the face's own outward normal.
    let side = if f.reversed { -1.0 } else { 1.0 };
    let (mut area, mut cone) = (side * area, side * cone);
    if f.unbounded {
        let (z1, t1) = ends?;
        area += 4.0 * std::f64::consts::PI * z1;
        cone += 4.0 * std::f64::consts::PI * t1;
    }
    let share = (side * cone + (frame.origin - c).dot(&(twice * 0.5))) / 3.0;
    (area.is_finite() && share.is_finite()).then_some((area, share))
}

/// A point of the surface and its rate, about the axis.
struct On {
    v: f64,
    rho: f64,
    /// Out from the axis, and round it.
    e: Vector3,
    turn: Vector3,
    /// The rate's part round the axis, and along the meridian.
    round: f64,
    along: f64,
}

impl On {
    fn new(f: &Frame, m: &Meridian, p: Point3, d: Vector3) -> On {
        let w = p - f.origin;
        let z = w.dot(&f.z);
        let level = w - f.z * z;
        let rho = level.magnitude();
        let e = unit(level).unwrap_or(f.x);
        let turn = f.z.cross(&e);
        let v = m.nearest(rho, z);
        let (nr, nz) = m.normal(v);
        On {
            v,
            rho,
            e,
            turn,
            round: d.dot(&turn),
            along: d.dot(&(f.z * nr - e * nz)),
        }
    }

    /// The point of the unit sphere a closed surface's is taken to, and its
    /// rate.
    fn on_ball(&self, f: &Frame, m: &Meridian) -> (Vector3, Vector3) {
        let k = latitude(m);
        let (s, c) = (self.v * k).sin_cos();
        let (dr, dz) = m.rate(self.v);
        let speed = dr.hypot(dz);
        // How much farther round a point goes on the one than on the other.
        let wide = if self.rho > 0.0 {
            c / self.rho
        } else {
            k / dr.abs()
        };
        (
            self.e * c + f.z * s,
            self.turn * (wide * self.round) + (f.z * c - self.e * s) * (k * self.along / speed),
        )
    }
}

/// Gauss–Legendre nodes along half-edge `h`, the way it runs, on `f`'s
/// surface: points, rates and weights.
pub(super) fn nodes(
    f: &KeptFace,
    sel: &Selected,
    h: &Half,
    parts: usize,
) -> Option<Vec<(Point3, Vector3, f64)>> {
    let along = if h.fwd { 1.0 } else { -1.0 };
    let mut out = Vec::new();
    if stands_off(sel, h.piece) {
        out.extend(
            off_nodes(f, sel, h.piece, parts)?
                .into_iter()
                .map(|n| (n.foot.0, n.foot.1, along * n.weight)),
        );
        return Some(out);
    }
    let mut segments = joins(sel, h.piece);
    match piece_curve(sel, h.piece) {
        None => {
            let (first, last) = sel.pieces[h.piece];
            segments.push((sel.points[first], sel.points[last]));
        }
        Some((at, t0, t1)) => {
            let cuts = match &sel.shapes[h.piece].curve {
                PieceCurve::Kept { curve, .. } => smooth_spans(curve.as_ref(), t0, t1),
                PieceCurve::Spiral { spiral, .. } => smooth_spans(spiral, t0, t1),
                PieceCurve::Conic { curve, .. } => {
                    let mut cuts = vec![t0];
                    cuts.extend(curve.knots.iter().copied().filter(|&k| k > t0 && k < t1));
                    cuts.push(t1);
                    cuts.dedup();
                    cuts
                }
                _ => vec![t0, t1],
            };
            for (a, b) in cuts.iter().zip(cuts.iter().skip(1)) {
                out.extend(curve_nodes(&*at, *a, *b, parts, 0.0)?);
            }
        }
    }
    for (a, b) in segments {
        let at = |t: f64| Some((a + (b - a) * t, b - a));
        out.extend(curve_nodes(&at, 0.0, 1.0, parts, 0.0)?);
    }
    for n in &mut out {
        n.2 *= along;
    }
    Some(out)
}

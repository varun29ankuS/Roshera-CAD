//! How a face's loops pass the poles of its surface, where the whole of a
//! parameter line is one point.

use std::f64::consts::TAU;

use super::super::cci::Near;
use super::super::domain::{Trim, TrimKind};
use super::super::pcurve::TrimCurve;
use super::super::surface::{unit, AnalyticSurface};
use super::super::tol;
use super::{pole_trim, shifted, Closure, Lifted, Raw, NONE};
use crate::math::{Point3, Vector2};
use crate::primitives::surface::{Surface, SurfaceOfRevolution};

/// The coedges with one that runs through a smooth pole of `s` parted there:
/// its image comes up to the pole at one `u` and leaves it half a turn on.
pub(super) fn parted_at_poles<'m>(s: &AnalyticSurface, raw: Vec<Raw<'m>>) -> Vec<Raw<'m>> {
    if s.pole_is_singular() {
        return raw;
    }
    let (lo, hi) = s.pole_vs();
    let poles: Vec<Point3> = [lo, hi]
        .into_iter()
        .flatten()
        .map(|v| s.eval(Vector2::new(0.0, v)))
        .collect();
    if poles.is_empty() {
        return raw;
    }
    let mut out = Vec::with_capacity(raw.len());
    for r in raw {
        let ends = [r.curve.eval(r.t0), r.curve.eval(r.t1)];
        let mut at: Vec<f64> = match &r.curve {
            TrimCurve::Edge(e) => poles
                .iter()
                .filter(|p| ends.iter().all(|q| q.distance(p) > tol::BAND))
                .filter_map(|&p| {
                    let (gap, t) = Near::new(e, (r.t0.min(r.t1), r.t0.max(r.t1))).distance(p);
                    (gap <= tol::LINEAR).then_some(t)
                })
                .collect(),
            _ => Vec::new(),
        };
        at.sort_by(f64::total_cmp);
        if r.t1 < r.t0 {
            at.reverse();
        }
        let mut rest = r;
        for t in at {
            let mut before = rest.clone();
            before.t1 = t;
            before.v1 = NONE;
            rest.t0 = t;
            rest.v0 = NONE;
            out.push(before);
        }
        out.push(rest);
    }
    out
}

/// A loop that is one meridian run up and back between a surface's two poles,
/// with its two sides a turn apart: it is the whole surface, cut open there.
/// Any other loop as it is.
pub(super) fn opened<'m>(s: &AnalyticSurface, l: Lifted<'m>) -> Lifted<'m> {
    let (Some(lo), Some(hi)) = s.pole_vs() else {
        return l;
    };
    let sides: Vec<&Trim<'m>> = l.trims.iter().filter(|t| t.piece != NONE).collect();
    let &[a, b] = sides.as_slice() else {
        return l;
    };
    let runs = |t: &Trim<'_>| t.uv1.y - t.uv0.y;
    let whole = |t: &Trim<'_>| runs(t).abs() >= (hi - lo) * (1.0 - 1e-9);
    if !(a.kind == TrimKind::Seam && a.piece == b.piece && whole(a) && whole(b)) {
        return l;
    }
    let (up, down) = if runs(a) > 0.0 { (a, b) } else { (b, a) };
    let turn = TAU + down.uv1.x - up.uv0.x;
    let up = shifted(std::slice::from_ref(up), Vector2::new(turn, 0.0));
    let mut trims = vec![down.clone()];
    if let Some(up) = up.into_iter().next() {
        let (foot, top) = (
            pole_trim(s, down.uv1, up.uv0),
            pole_trim(s, up.uv1, down.uv0),
        );
        trims.extend([foot, up, top]);
    }
    Lifted {
        trims,
        closure: Closure::Ordinary(TAU * (hi - lo)),
        has_seam: true,
    }
}

/// The poles of `s` that `ks`, a turned stretch of its meridian, stops short
/// of: no face on `ks` holds them.
pub(super) fn poles_past(s: &AnalyticSurface, ks: &dyn Surface) -> Vec<Point3> {
    let Some(turned) = ks.as_any().downcast_ref::<SurfaceOfRevolution>() else {
        return Vec::new();
    };
    let profile = turned.profile_curve.as_ref();
    let range = profile.parameter_range();
    let ends = [range.start, range.end].map(|t| profile.point_at(t));
    let [Ok(from), Ok(to)] = ends else {
        return Vec::new();
    };
    if from.distance(&to) <= tol::LINEAR {
        return Vec::new();
    }
    // Where the surface crosses the axis `ks` turns about: a ball's own poles
    // may lie elsewhere.
    let on_axis = match s {
        AnalyticSurface::Sphere { frame, radius } => match unit(turned.axis_direction) {
            Some(axis) => vec![frame.origin - axis * *radius, frame.origin + axis * *radius],
            None => Vec::new(),
        },
        _ => {
            let (lo, hi) = s.pole_vs();
            let ends = [lo, hi].into_iter().flatten();
            ends.map(|v| s.eval(Vector2::new(0.0, v))).collect()
        }
    };
    on_axis
        .into_iter()
        .filter(|p| p.distance(&from).min(p.distance(&to)) > tol::BAND)
        .collect()
}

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
    // Its angle at a pole is off by rounding, and by another each way it is run: one side
    // is the other run back, a whole turn on, or a strip between them is on neither.
    let down = if runs(a) > 0.0 { b } else { a };
    let up = shifted(&[down.reversed()], Vector2::new(TAU, 0.0));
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

#[cfg(test)]
mod tests {
    use super::super::super::domain::Where;
    use super::super::face_domain;
    use crate::math::{Matrix4, Point3, Vector3};
    use crate::operations::transform::{transform_solid, TransformOptions};
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

    /// A whole ball holds every point of itself, however near its seam and whichever way
    /// it is turned.
    #[test]
    fn a_ball_holds_its_points_by_its_seam() {
        const R: f64 = 7.3;
        for turn in [0.0, 0.1, 0.5, 0.83, 1.0, 2.0, 3.0] {
            let mut m = BRepModel::new();
            let made = TopologyBuilder::new(&mut m).create_sphere_3d(Point3::ORIGIN, R);
            let Ok(GeometryId::Solid(s)) = made else {
                panic!("a ball");
            };
            let pose = Matrix4::rotation_z(turn);
            transform_solid(&mut m, s, pose, TransformOptions::default()).expect("turned");
            let (face, _) = m.faces.iter().next().expect("its face");
            let dom = face_domain(&m, face).expect("its domain");
            for off in [0.0, 1e-16, 1e-15, 1e-14, 1e-13, 1e-12, 1e-11, 1e-10] {
                for (lon, lat) in [(off, 0.0), (-off, 0.0), (off, 0.0034), (-off, 0.0034)] {
                    let (a, b): (f64, f64) = (lon + turn, lat);
                    let p = Vector3::new(a.cos() * b.cos(), a.sin() * b.cos(), b.sin()) * R;
                    if matches!(dom.locate(p), Where::Inside(_)) {
                        continue;
                    }
                    let uv = dom.surface.project(p);
                    let turns = [-1.0, 0.0, 1.0].map(|k| {
                        let mut q = uv;
                        q.x += k * std::f64::consts::TAU;
                        (q.x, dom.turns_clear(q))
                    });
                    let sides: Vec<_> = (dom.trims())
                        .map(|t| (t.kind, t.uv0, t.uv1, t.t0, t.t1))
                        .collect();
                    panic!("turned {turn}, {lon:e} {lat}: {turns:?} of {sides:?}");
                }
            }
        }
    }
    /// Two balls sharing a thin lens on the first's seam share it whichever way they are
    /// turned.
    #[test]
    fn a_lens_on_a_seam_is_kept() {
        const LENS: f64 = 9.646_656e-8;
        for turn in [0.0, 0.1, 0.5, 0.83, 2.0] {
            let mut m = BRepModel::new();
            let balls = [(0.0, 7.3), (12.5999, 5.3)].map(|(x, r)| {
                let at = Point3::new(x, 0.0, 0.0);
                let made = TopologyBuilder::new(&mut m).create_sphere_3d(at, r);
                let Ok(GeometryId::Solid(s)) = made else {
                    panic!("a ball");
                };
                let pose = Matrix4::rotation_z(turn);
                transform_solid(&mut m, s, pose, TransformOptions::default()).expect("turned");
                s
            });
            let both = crate::operations::boolean_general::boolean(
                &mut m,
                balls[0],
                balls[1],
                crate::operations::BooleanOp::Intersection,
                Default::default(),
            );
            let both = both.unwrap_or_else(|e| panic!("turned {turn}: {e}"));
            let got = m.calculate_solid_volume(both).expect("a volume");
            assert!((got - LENS).abs() < 1e-6 * LENS, "turned {turn}: {got:e}");
        }
    }
}

use super::*;

// ── Exact coplanar boundary partition (kernel round 2, 2026-12-05) ──────

/// One boundary edge of a planar face, in the face pair's 2D frame, in
/// loop-walk order. An arc runs from `start` (radians, about `center`) for
/// `sweep` radians: positive counter-clockwise in the frame, negative
/// clockwise.
#[derive(Debug, Clone, Copy)]
pub(super) enum ExactEdge2d {
    Seg {
        a: (f64, f64),
        b: (f64, f64),
    },
    Arc {
        center: (f64, f64),
        radius: f64,
        start: f64,
        sweep: f64,
    },
}

impl ExactEdge2d {
    pub(super) fn at(&self, t: f64) -> (f64, f64) {
        match *self {
            ExactEdge2d::Seg { a, b } => (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t),
            ExactEdge2d::Arc {
                center,
                radius,
                start,
                sweep,
            } => {
                let th = start + sweep * t;
                (center.0 + radius * th.cos(), center.1 + radius * th.sin())
            }
        }
    }

    pub(super) fn length(&self) -> f64 {
        match *self {
            ExactEdge2d::Seg { a, b } => (b.0 - a.0).hypot(b.1 - a.1),
            ExactEdge2d::Arc { radius, sweep, .. } => radius * sweep.abs(),
        }
    }

    /// Parameter of `q` (assumed on the carrier) along this edge, unclamped
    /// for a segment; for an arc in `[0, 1]` when `q` is within the sweep,
    /// otherwise a value outside it.
    pub(super) fn param_of(&self, q: (f64, f64)) -> f64 {
        match *self {
            ExactEdge2d::Seg { a, b } => {
                let d = (b.0 - a.0, b.1 - a.1);
                let l2 = d.0 * d.0 + d.1 * d.1;
                if l2 <= 0.0 {
                    return 0.0;
                }
                ((q.0 - a.0) * d.0 + (q.1 - a.1) * d.1) / l2
            }
            ExactEdge2d::Arc {
                center,
                start,
                sweep,
                ..
            } => {
                let th = (q.1 - center.1).atan2(q.0 - center.0);
                let rel = ((th - start) * sweep.signum()).rem_euclid(std::f64::consts::TAU);
                rel / sweep.abs()
            }
        }
    }

    /// Distance from `p` to this edge's point set.
    pub(super) fn distance(&self, p: (f64, f64)) -> f64 {
        match *self {
            ExactEdge2d::Seg { a, b } => {
                let t = self.param_of(p).clamp(0.0, 1.0);
                let f = self.at(t);
                (p.0 - f.0).hypot(p.1 - f.1)
            }
            ExactEdge2d::Arc { center, radius, .. } => {
                let t = self.param_of(p);
                if t <= 1.0 {
                    ((p.0 - center.0).hypot(p.1 - center.1) - radius).abs()
                } else {
                    let (s, e) = (self.at(0.0), self.at(1.0));
                    (p.0 - s.0)
                        .hypot(p.1 - s.1)
                        .min((p.0 - e.0).hypot(p.1 - e.1))
                }
            }
        }
    }

    /// Signed angle this edge subtends at `p` (winding-number term).
    pub(super) fn winding_angle(&self, p: (f64, f64)) -> f64 {
        let (s, e) = (self.at(0.0), self.at(1.0));
        let (u, v) = ((s.0 - p.0, s.1 - p.1), (e.0 - p.0, e.1 - p.1));
        let chord = (u.0 * v.1 - u.1 * v.0).atan2(u.0 * v.0 + u.1 * v.1);
        match *self {
            ExactEdge2d::Seg { .. } => chord,
            ExactEdge2d::Arc {
                center,
                radius,
                sweep,
                ..
            } => {
                let inside_circle = (p.0 - center.0).hypot(p.1 - center.1) < radius;
                // A FULL circle has no chord: its two ends are one point, so
                // the chord test below reads rounding noise (exactly zero
                // once the centre sits far from the frame origin, and the
                // disc then winds nothing). It winds one whole turn about
                // every point inside it and none about any point outside.
                if sweep.abs() >= std::f64::consts::TAU - 1e-9 {
                    return if inside_circle {
                        std::f64::consts::TAU * sweep.signum()
                    } else {
                        0.0
                    };
                }
                // The arc and its chord bound circle ∩ (the arc's side of the
                // chord); inside that region the arc winds one extra turn
                // relative to the chord.
                let m = self.at(0.5);
                let side = |q: (f64, f64)| (e.0 - s.0) * (q.1 - s.1) - (e.1 - s.1) * (q.0 - s.0);
                if inside_circle && side(p) * side(m) > 0.0 {
                    chord + std::f64::consts::TAU * sweep.signum()
                } else {
                    chord
                }
            }
        }
    }
}

/// The exact boundary of `face_id`'s outer loop as lines and circular arcs
/// in the `project`ed frame, or `None` when an edge is neither (a NURBS or
/// polyline edge -- the caller keeps the sampled partition).
pub(super) fn exact_face_boundary_2d(
    model: &BRepModel,
    face_id: FaceId,
    project: &impl Fn(Point3) -> (f64, f64),
) -> Option<Vec<ExactEdge2d>> {
    exact_loop_boundary_2d(model, model.faces.get(face_id)?.outer_loop, project)
}

/// The exact boundary of every INNER loop (hole) of `face_id`, one edge list
/// per hole, in the `project`ed frame; `None` when any hole has an edge that
/// is neither a line nor a circular arc.
pub(super) fn exact_hole_boundaries_2d(
    model: &BRepModel,
    face_id: FaceId,
    project: &impl Fn(Point3) -> (f64, f64),
) -> Option<Vec<Vec<ExactEdge2d>>> {
    model
        .faces
        .get(face_id)?
        .inner_loops
        .iter()
        .map(|&lp| exact_loop_boundary_2d(model, lp, project))
        .collect()
}

/// One loop as exact lines and circular arcs in the `project`ed frame, in
/// loop-walk order (see [`exact_face_boundary_2d`]).
fn exact_loop_boundary_2d(
    model: &BRepModel,
    loop_id: crate::primitives::r#loop::LoopId,
    project: &impl Fn(Point3) -> (f64, f64),
) -> Option<Vec<ExactEdge2d>> {
    use crate::primitives::curve::{Arc, Circle, Line};
    use std::f64::consts::TAU;
    let lp = model.loops.get(loop_id)?;
    let mut out = Vec::with_capacity(lp.edges.len());
    for (i, &eid) in lp.edges.iter().enumerate() {
        let fwd = lp.orientations.get(i).copied().unwrap_or(true);
        let edge = model.edges.get(eid)?;
        let (vs, ve) = if fwd {
            (edge.start_vertex, edge.end_vertex)
        } else {
            (edge.end_vertex, edge.start_vertex)
        };
        let ps = project(model.vertices.get(vs)?.point());
        let pe = project(model.vertices.get(ve)?.point());
        let curve = model.curves.get(edge.curve_id)?;
        let any = curve.as_any();
        if any.downcast_ref::<Line>().is_some() {
            out.push(ExactEdge2d::Seg { a: ps, b: pe });
            continue;
        }
        let (center3, radius) = if let Some(a) = any.downcast_ref::<Arc>() {
            (a.center, a.radius)
        } else if let Some(c) = any.downcast_ref::<Circle>() {
            (c.center(), c.radius())
        } else {
            return None;
        };
        let c = project(center3);
        let ang = |q: (f64, f64)| (q.1 - c.1).atan2(q.0 - c.0);
        // The edge's direction comes from a point INSIDE it, so the walk
        // order (orientation) and the curve's own winding both count.
        let r = edge.param_range;
        let probe = |f: f64| {
            let t = r.start + (r.end - r.start) * f;
            curve.evaluate(t).ok().map(|cp| project(cp.position))
        };
        let a_s = ang(ps);
        let closed = (ps.0 - pe.0).hypot(ps.1 - pe.1) <= 1e-9 * radius.max(1.0);
        let sweep = if closed {
            // A full circle: which way does it run from its start?
            let q = probe(if fwd { 0.25 } else { 0.75 })?;
            if (ang(q) - a_s).rem_euclid(TAU) < std::f64::consts::PI {
                TAU
            } else {
                -TAU
            }
        } else {
            let a_e = ang(pe);
            let m = ang(probe(0.5)?);
            let ccw = (a_e - a_s).rem_euclid(TAU);
            if (m - a_s).rem_euclid(TAU) < ccw {
                ccw
            } else {
                ccw - TAU
            }
        };
        out.push(ExactEdge2d::Arc {
            center: c,
            radius,
            start: a_s,
            sweep,
        });
    }
    (!out.is_empty()).then_some(out)
}

/// Parameters in `(0, 1)` at which `e` meets `f` (crossings, touches, and
/// the ends of any stretch where they coincide).
fn exact_edge_splits(e: &ExactEdge2d, f: &ExactEdge2d, tol: f64) -> Vec<f64> {
    let mut pts: Vec<(f64, f64)> = Vec::new();
    match (*e, *f) {
        (ExactEdge2d::Seg { a, b }, ExactEdge2d::Seg { a: c, b: d }) => {
            let r = (b.0 - a.0, b.1 - a.1);
            let s = (d.0 - c.0, d.1 - c.1);
            let den = r.0 * s.1 - r.1 * s.0;
            let lr = r.0.hypot(r.1);
            let ls = s.0.hypot(s.1);
            if den.abs() > 1e-12 * lr * ls {
                let w = (c.0 - a.0, c.1 - a.1);
                let u = (w.0 * s.1 - w.1 * s.0) / den;
                let v = (w.0 * r.1 - w.1 * r.0) / den;
                if v * ls >= -tol && v * ls <= ls + tol {
                    pts.push((a.0 + r.0 * u, a.1 + r.1 * u));
                }
            } else {
                // Parallel: coincident stretch -> split at f's ends on e.
                for q in [c, d] {
                    if e.distance(q) <= tol {
                        pts.push(q);
                    }
                }
            }
        }
        (ExactEdge2d::Seg { a, b }, ExactEdge2d::Arc { center, radius, .. })
        | (ExactEdge2d::Arc { center, radius, .. }, ExactEdge2d::Seg { a, b }) => {
            let d = (b.0 - a.0, b.1 - a.1);
            let l = d.0.hypot(d.1);
            if l > 0.0 {
                let u = (d.0 / l, d.1 / l);
                let along = (center.0 - a.0) * u.0 + (center.1 - a.1) * u.1;
                let foot = (a.0 + u.0 * along, a.1 + u.1 * along);
                let h = (center.0 - foot.0).hypot(center.1 - foot.1);
                if h <= radius + tol {
                    let dl = (radius * radius - h * h).max(0.0).sqrt();
                    pts.push((foot.0 + u.0 * dl, foot.1 + u.1 * dl));
                    pts.push((foot.0 - u.0 * dl, foot.1 - u.1 * dl));
                }
            }
        }
        (
            ExactEdge2d::Arc {
                center: c1,
                radius: r1,
                ..
            },
            ExactEdge2d::Arc {
                center: c2,
                radius: r2,
                ..
            },
        ) => {
            let dd = (c2.0 - c1.0).hypot(c2.1 - c1.1);
            if dd <= tol && (r1 - r2).abs() <= tol {
                // Co-circular: split at f's ends on e.
                for q in [f.at(0.0), f.at(1.0)] {
                    pts.push(q);
                }
            } else if dd > tol && dd <= r1 + r2 + tol && dd >= (r1 - r2).abs() - tol {
                let u = ((c2.0 - c1.0) / dd, (c2.1 - c1.1) / dd);
                let along = (dd * dd + r1 * r1 - r2 * r2) / (2.0 * dd);
                let h = (r1 * r1 - along * along).max(0.0).sqrt();
                let base = (c1.0 + u.0 * along, c1.1 + u.1 * along);
                pts.push((base.0 - u.1 * h, base.1 + u.0 * h));
                pts.push((base.0 + u.1 * h, base.1 - u.0 * h));
            }
        }
    }
    let len = e.length().max(f64::MIN_POSITIVE);
    let mut ts: Vec<f64> = pts
        .into_iter()
        .filter(|q| f.distance(*q) <= tol && e.distance(*q) <= tol)
        .map(|q| e.param_of(q))
        .filter(|t| *t * len > tol && (1.0 - *t) * len > tol)
        .collect();
    ts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    ts
}

/// Where a point lies relative to a closed exact boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExactSide {
    Inside,
    Outside,
    On,
}

fn exact_side(boundary: &[ExactEdge2d], p: (f64, f64), tol: f64) -> ExactSide {
    if boundary.iter().any(|e| e.distance(p) <= tol) {
        return ExactSide::On;
    }
    let w: f64 = boundary.iter().map(|e| e.winding_angle(p)).sum();
    if w.abs() > std::f64::consts::PI {
        ExactSide::Inside
    } else {
        ExactSide::Outside
    }
}

/// The pieces of `of`'s boundary strictly inside the region `region`
/// bounds, each an exact line or arc piece of an edge of `of`.
pub(super) fn exact_pieces_inside(
    of: &[ExactEdge2d],
    region: &[ExactEdge2d],
    tol: f64,
) -> Vec<ExactEdge2d> {
    let mut out = Vec::new();
    for e in of {
        let mut ts = vec![0.0];
        for f in region {
            ts.extend(exact_edge_splits(e, f, tol));
        }
        ts.push(1.0);
        ts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        ts.dedup_by(|a, b| (*a - *b).abs() * e.length() <= tol);
        for w in ts.windows(2) {
            let (t0, t1) = (w[0], w[1]);
            if (t1 - t0) * e.length() <= tol {
                continue;
            }
            if exact_side(region, e.at(0.5 * (t0 + t1)), tol) != ExactSide::Inside {
                continue;
            }
            out.push(match *e {
                ExactEdge2d::Seg { .. } => ExactEdge2d::Seg {
                    a: e.at(t0),
                    b: e.at(t1),
                },
                ExactEdge2d::Arc {
                    center,
                    radius,
                    start,
                    sweep,
                } => ExactEdge2d::Arc {
                    center,
                    radius,
                    start: start + sweep * t0,
                    sweep: sweep * (t1 - t0),
                },
            });
        }
    }
    out
}

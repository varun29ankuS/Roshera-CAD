//! A blend that ends on a freeform face: a post's upright edge running down to
//! the crowned plate it stands on, or a pocket's up to the top it opens in.
//!
//! Its two lines run on along their flat walls to where each crosses the edge
//! the wall shares with that face. Between those two points it ends where its
//! own surface, a cylinder about the ball's track or a bevel's plane, meets the
//! face: the branch the boolean solves for, on both to rounding at every point
//! of it, and proved to join the two.

use super::boolean_general::carrier::{Carrier, Patch};
use super::boolean_general::sheet::Sheet;
use super::boolean_general::ssi::solve::intersect_carriers;
use super::boolean_general::surface::{AnalyticSurface, Frame};
use super::boolean_general::whole::patched;
use super::boolean_general::SolvedBranch;
use super::edge_blend_topology::BlendEdgeSurgery;
use super::slanted_end::{faces_of, loop_edges, no_room, off_surface};
use super::spine_solver::effective_plane;
use super::{OperationError, OperationResult};
use crate::math::{Point3, Tolerance, Vector2, Vector3};
use crate::primitives::curve::{Curve, Line, NurbsCurve, ParameterRange};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Plane, RuledSurface};
use crate::primitives::topology_builder::BRepModel;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Steps along a border in which a blend's line is looked for.
const STEPS: usize = 64;
/// Times a piece of an edge is halved to show it clear of a blend's end.
const HALVINGS: usize = 24;

/// The freeform face a blend ends on, and the edges it shares with the two
/// faces beside the blend.
pub(super) struct FreeFace {
    face: FaceId,
    sheet: Sheet,
    borders: [EdgeId; 2],
}

/// The surface a blend ends with.
pub(super) enum Wall {
    /// Of a round: its axis through the ball's centre at that end.
    Round { centre: Point3, radius: f64 },
    /// Of a bevel.
    Flat,
}

/// The curve a blend ends in on a freeform face.
pub(super) struct FreeCap {
    /// Whether at the start of the blended edge.
    at_start: bool,
    curve: SolvedBranch,
    /// Whether the curve runs the way the blend's boundary does there.
    forward: bool,
}

/// One end of a blend: where its edge stops, which way the edge runs, and
/// where the blend's section square to it touches the first and second wall.
#[derive(Clone, Copy)]
pub(super) struct End {
    pub at_start: bool,
    pub corner: Point3,
    pub along: Vector3,
    pub touches: [Point3; 2],
    pub size: [f64; 2],
}

fn missing(what: &str) -> OperationError {
    OperationError::InvalidGeometry(format!("a blend's end: {what}"))
}

impl End {
    /// `p` in the plane square to the edge at its end.
    fn flat(&self, p: Point3) -> Vector3 {
        let v = p - self.corner;
        v - self.along * v.dot(&self.along)
    }
}

/// The face by `third`, where it is freeform.
pub(super) fn freeform(
    model: &BRepModel,
    (third, borders): (FaceId, [EdgeId; 2]),
) -> Option<FreeFace> {
    let surface = model.surfaces.get(model.faces.get(third)?.surface_id)?;
    let (sheet, None) = patched(surface)? else {
        return None;
    };
    Some(FreeFace {
        face: third,
        sheet,
        borders,
    })
}

impl FreeFace {
    /// Where the blend's lines on its two walls reach the face.
    pub(super) fn reached(&self, model: &BRepModel, end: &End) -> OperationResult<[Point3; 2]> {
        let [a, b] = self.borders;
        let ([p, q], [s, t]) = (end.touches, end.size);
        let to = |border: EdgeId, touch: Point3, size: f64| match reach(
            model,
            end,
            (border, touch, size),
        )? {
            Some(p) => Ok(p),
            None => self.followed(end, touch),
        };
        Ok([to(a, p, s)?, to(b, q, t)?])
    }

    /// Where the line through `touch` along the blended edge meets the face's
    /// surface, followed there from the corner, on past the face's own edge.
    fn followed(&self, end: &End, touch: Point3) -> OperationResult<Point3> {
        let d = self.sheet.domain();
        let mut uv = self.nearest(end.corner);
        let mut at = end.corner;
        let out = end.flat(touch);
        for k in 0..=STEPS {
            let on = end.corner + out * (k as f64 / STEPS as f64);
            let mut off = f64::INFINITY;
            for _ in 0..40 {
                let (p, su, sv) = self.sheet.jet(uv);
                // What is left of the way to the line, across it.
                let left = p - on;
                let left = left - end.along * left.dot(&end.along);
                off = left.magnitude();
                let det = su.cross(&sv).dot(&end.along);
                if off <= 1e-12 * (1.0 + out.magnitude()) {
                    at = p;
                    break;
                }
                if det.abs() <= 1e-9 * su.magnitude() * sv.magnitude() {
                    break;
                }
                let step = Vector2::new(
                    left.cross(&sv).dot(&end.along) / det,
                    su.cross(&left).dot(&end.along) / det,
                );
                uv = Vector2::new(
                    (uv.x - step.x).clamp(d.u.0, d.u.1),
                    (uv.y - step.y).clamp(d.v.0, d.v.1),
                );
                at = p;
            }
            if off > 1e-10 * (1.0 + end.corner.to_vec().magnitude() + out.magnitude()) {
                return Err(OperationError::NotImplemented(format!(
                    "the blend's side leaves the surface of face {}, a freeform one, that it is \
                     to end on: a smaller one may fit",
                    self.face
                )));
            }
        }
        Ok(at)
    }

    /// The parameters of the surface's point nearest `p` of a grid of them.
    fn nearest(&self, p: Point3) -> Vector2 {
        let d = self.sheet.domain();
        let at = |(lo, hi): (f64, f64), k: usize| lo + (hi - lo) * k as f64 / STEPS as f64;
        (0..=STEPS)
            .flat_map(|i| (0..=STEPS).map(move |j| Vector2::new(at(d.u, i), at(d.v, j))))
            .min_by(|a, b| {
                let far = |uv: &Vector2| self.sheet.point(*uv).distance(&p);
                far(a).total_cmp(&far(b))
            })
            .unwrap_or(Vector2::new(d.u.0, d.v.0))
    }

    /// The curve the blend ends in between the points `from` and `to` of the
    /// face, in the order its boundary runs there.
    pub(super) fn cap(
        &self,
        model: &BRepModel,
        end: &End,
        wall: &Wall,
        [from, to]: [Point3; 2],
    ) -> OperationResult<FreeCap> {
        let least = model.tolerance.distance();
        let surface = match *wall {
            Wall::Round { centre, radius } => Frame::from_axis(centre, end.along)
                .map(|frame| AnalyticSurface::Cylinder { frame, radius }),
            Wall::Flat => Frame::from_axis(from, end.along.cross(&(to - from)))
                .map(|frame| AnalyticSurface::Plane { frame }),
        }
        .ok_or_else(|| missing("its surface is degenerate"))?;
        let (sheet, other): (Arc<dyn Carrier>, Arc<dyn Carrier>) =
            (Arc::new(self.sheet.clone()), Arc::new(surface));
        // The face over the blend's section, a few of its sizes each way.
        let across = end.flat(from).magnitude().max(end.flat(to).magnitude());
        let slack = Vector3::new(1.0, 1.0, 1.0) * across;
        let points = [from, to, end.corner];
        let lo = points.iter().fold(from, |m, p| m.min(p)) - slack;
        let hi = points.iter().fold(from, |m, p| m.max(p)) + slack;
        let refused = |why: String| {
            OperationError::NotImplemented(format!(
                "where the blend meets face {}, a freeform one, cannot be made certain ({why})",
                self.face
            ))
        };
        let patch: &dyn Patch = &self.sheet;
        let found = intersect_carriers(patch, &sheet, &other, lo, hi)
            .map_err(|e| refused(e.to_string()))?;
        for branch in &found.branches {
            let at = |p: Point3| -> Option<f64> {
                let (t, foot) = branch.closest_point(&p, model.tolerance).ok()?;
                (foot.distance(&p) <= least).then_some(t)
            };
            let (Some(a), Some(b)) = (at(from), at(to)) else {
                continue;
            };
            let (low, high) = (a.min(b), a.max(b));
            // A ring is walked from the one to the other two ways.
            let mut ways = vec![(low, high, a <= b)];
            if let Some(period) = branch.period() {
                ways.push((high, low + period, a > b));
            }
            for (t0, t1, forward) in ways {
                let Some(curve) = branch.edge_part((t0, t1)) else {
                    continue;
                };
                let mid = curve.point_at(0.5 * (t0 + t1))?;
                let near = match *wall {
                    Wall::Round { centre, .. } => {
                        end.flat(mid).dot(&end.flat(centre)) < end.flat(centre).magnitude_squared()
                    }
                    Wall::Flat => true,
                };
                if near {
                    self.stands_clear(model, end, [from, to])?;
                    return Ok(FreeCap {
                        at_start: end.at_start,
                        curve,
                        forward,
                    });
                }
            }
        }
        Err(refused(
            "no one curve of it joins the blend's two sides".into(),
        ))
    }

    /// Refuses the blend where another edge of the face comes into its section,
    /// the triangle of the corner and its two lines.
    fn stands_clear(
        &self,
        model: &BRepModel,
        end: &End,
        [from, to]: [Point3; 2],
    ) -> OperationResult<()> {
        let section = [Vector3::ZERO, end.flat(from), end.flat(to)];
        let gone = || missing("an edge of the face is gone");
        for id in loop_edges(model, self.face) {
            if self.borders.contains(&id) {
                continue;
            }
            let edge = model.edges.get(id).ok_or_else(gone)?;
            let curve = model.curves.get(edge.curve_id).ok_or_else(gone)?;
            let range = edge.param_range;
            let mut left = vec![(range.start, range.end, 0)];
            while let Some((a, b, depth)) = left.pop() {
                let mid = 0.5 * (a + b);
                // No point of the piece is farther from its middle than this.
                let reach = curve.arc_length_between(a, b, model.tolerance)?;
                let off = from_triangle(end.flat(curve.point_at(mid)?), section);
                if off > reach {
                    continue;
                }
                if depth >= HALVINGS || reach <= model.tolerance.distance() {
                    return Err(OperationError::InvalidGeometry(format!(
                        "the blend runs into edge {id} of face {}, which it ends on: a smaller \
                         one may fit",
                        self.face
                    )));
                }
                left.extend([(a, mid, depth + 1), (mid, b, depth + 1)]);
            }
        }
        Ok(())
    }
}

/// Where the line through `touch` along the blended edge crosses `border`, the
/// edge its wall shares with the face, which leaves the corner toward the
/// line; `None` where it leaves it the other way, the wall going on beside the
/// blended edge.
fn reach(
    model: &BRepModel,
    end: &End,
    (border, touch, size): (EdgeId, Point3, f64),
) -> OperationResult<Option<Point3>> {
    let gone = || missing("an edge it runs to is gone");
    let edge = model.edges.get(border).ok_or_else(gone)?;
    let curve = model.curves.get(edge.curve_id).ok_or_else(gone)?;
    let out = end.flat(touch);
    let need = out.magnitude();
    let toward = out.normalize().map_err(|_| missing("it has no size"))?;
    let range = edge.param_range;
    let far = |t: f64| -> OperationResult<f64> { Ok(curve.point_at(t)?.distance(&end.corner)) };
    let (here, there) = if far(range.start)? <= far(range.end)? {
        (range.start, range.end)
    } else {
        (range.end, range.start)
    };
    if curve.tangent_at(here)?.dot(&toward) * (there - here) <= 0.0 {
        return Ok(None);
    }
    // How far toward the line the border has gone.
    let gone_by =
        |t: f64| -> OperationResult<f64> { Ok(end.flat(curve.point_at(t)?).dot(&toward)) };
    let mut before = here;
    let mut most: f64 = 0.0;
    for k in 1..=STEPS {
        let t = here + (there - here) * k as f64 / STEPS as f64;
        let by = gone_by(t)?;
        most = most.max(by);
        if by < need {
            before = t;
            continue;
        }
        let (mut short, mut past) = (before, t);
        for _ in 0..200 {
            let mid = 0.5 * (short + past);
            if mid == short || mid == past {
                break;
            }
            if gone_by(mid)? < need {
                short = mid;
            } else {
                past = mid;
            }
        }
        let p = curve.point_at(past)?;
        let off = (end.flat(p) - out).magnitude();
        if off > model.tolerance.distance() {
            return Err(OperationError::NotImplemented(format!(
                "a blend whose side runs {off:.1e} mm off edge {border}, which it is to end on, \
                 cannot be made yet"
            )));
        }
        return Ok(Some(p));
    }
    Err(no_room(border, most, need, size))
}

/// Has every edge of `solid` that names a corner of the blend `made` end there.
/// One that grew past the end its curve was cut to is given the curve whole; the
/// blend is refused where that is not enough. The solid's validation goes by
/// which corner an edge names, not by where its curve ends, and a mesh of it
/// closes over the gap.
pub(super) fn meet_at_corners(
    model: &mut BRepModel,
    solid: SolidId,
    made: &[FaceId],
) -> OperationResult<()> {
    let of = |faces: &[FaceId]| -> BTreeSet<EdgeId> {
        faces.iter().flat_map(|f| loop_edges(model, *f)).collect()
    };
    let named = |id: &EdgeId| (model.edges.get(*id)).map(|e| [e.start_vertex, e.end_vertex]);
    let corners: BTreeSet<_> = of(made).iter().filter_map(named).flatten().collect();
    let all = of(&faces_of(model, solid));
    for id in all {
        for last in [false, true] {
            let Some(edge) = model.edges.get(id) else {
                continue;
            };
            let v = if last {
                edge.end_vertex
            } else {
                edge.start_vertex
            };
            let corner = model.vertices.get(v).filter(|_| corners.contains(&v));
            let (Some(vertex), Some(curve)) = (corner, model.curves.get(edge.curve_id)) else {
                continue;
            };
            let to = Point3::from(vertex.position);
            let range = edge.param_range;
            let high = last == edge.orientation.is_forward();
            let (t, other) = if high {
                (range.end, range.start)
            } else {
                (range.start, range.end)
            };
            let allowed = (model.tolerance.distance())
                .max(edge.tolerance)
                .max(vertex.tolerance);
            let off = curve.point_at(t)?.distance(&to);
            // Some blends name an edge's two corners the wrong way round.
            if off.min(curve.point_at(other)?.distance(&to)) <= allowed {
                continue;
            }
            let (whole, range) = match carried_on(curve, range, high, to) {
                Some((whole, range, left)) if left <= allowed => (whole, range),
                _ => {
                    return Err(OperationError::NotImplemented(format!(
                        "the blend would leave edge {id} {off:.1e} mm short of its corner, and \
                         {allowed:.0e} is allowed"
                    )))
                }
            };
            let whole = model.curves.add(whole);
            let gone = || missing("an edge at its corner is gone");
            let edge = model.edges.get_mut(id).ok_or_else(gone)?;
            edge.curve_id = whole;
            edge.param_range = range;
            edge.invalidate_length_cache();
            reach_under(model, solid, id)?;
        }
    }
    Ok(())
}

/// Puts `face`, if it is flat and ruled between two lines, on the plane it lies
/// in, facing as it did: a ruled surface ends where its lines do.
pub(super) fn lie_on_plane(model: &mut BRepModel, face: FaceId) -> OperationResult<()> {
    let gone = || missing("a flat face is gone");
    let was = model.faces.get(face).ok_or_else(gone)?.surface_id;
    let ruled = model.surfaces.get(was).ok_or_else(gone)?;
    if !ruled.as_any().is::<RuledSurface>() {
        return Ok(());
    }
    let Some(plane) = effective_plane(ruled, &model.tolerance) else {
        return Ok(());
    };
    let ((u0, u1), (v0, v1)) = ruled.parameter_bounds();
    let normal = ruled.normal_at(0.5 * (u0 + u1), 0.5 * (v0 + v1))?;
    let normal = plane.normal * plane.normal.dot(&normal).signum();
    let on = Plane::from_point_normal(plane.origin, normal)?;
    let on = model.surfaces.add(Box::new(on));
    model.faces.get_mut(face).ok_or_else(gone)?.surface_id = on;
    Ok(())
}

/// Has the faces of `solid` that edge `id`, carried on, is a border of go on
/// under it, and refuses the blend where one does not.
fn reach_under(model: &mut BRepModel, solid: SolidId, id: EdgeId) -> OperationResult<()> {
    for face in faces_of(model, solid) {
        if !loop_edges(model, face).contains(&id) {
            continue;
        }
        lie_on_plane(model, face)?;
        let Some(surface) = (model.faces.get(face)).and_then(|f| model.surfaces.get(f.surface_id))
        else {
            continue;
        };
        let (off, allowed) = off_surface(model, id, surface)?;
        if off > allowed {
            return Err(OperationError::NotImplemented(format!(
                "the blend would take edge {id} past the end of face {face}, {off:.1e} mm off it"
            )));
        }
    }
    Ok(())
}

/// How far from straight a curve may be and be run on as the line it is.
const STRAIGHT: f64 = 1e-9;

/// `curve`, over `range` of which an edge runs, with all of itself that it was
/// cut from, the range over which an edge ends at its point nearest `to`, the
/// `high` end or the other, and how far that is. A line has no end of its own,
/// whatever kind of curve it is kept as.
fn carried_on(
    curve: &dyn Curve,
    range: ParameterRange,
    high: bool,
    to: Point3,
) -> Option<(Box<dyn Curve>, ParameterRange, f64)> {
    let any = curve.as_any();
    if curve.is_linear(Tolerance::from_distance(STRAIGHT)) {
        let ends = [curve.point_at(range.start), curve.point_at(range.end)];
        let [Ok(a), Ok(b)] = ends else { return None };
        let along = (b - a).normalize().ok()?;
        let foot = a + along * (to - a).dot(&along);
        let line = if high {
            Line::new(a, foot)
        } else {
            Line::new(foot, b)
        };
        let runs_on = line.direction().dot(&along) > 0.0;
        let off = foot.distance(&to);
        return runs_on.then(|| {
            (
                Box::new(line) as Box<dyn Curve>,
                ParameterRange::unit(),
                off,
            )
        });
    }
    let whole: Box<dyn Curve> = if let Some(spline) = any.downcast_ref::<NurbsCurve>() {
        let mut whole = spline.clone();
        let last = whole.knots.len().checked_sub(whole.degree + 1)?;
        let ends = [whole.degree, last].map(|k| whole.knots.get(k).copied());
        whole.range = ParameterRange::new(ends[0]?, ends[1]?);
        Box::new(whole)
    } else {
        let branch = any.downcast_ref::<SolvedBranch>()?;
        Box::new(branch.about(0.5 * (range.start + range.end))?)
    };
    let (t, _) = whole.closest_point(&to, Tolerance::default()).ok()?;
    let off = whole.point_at(t).ok()?.distance(&to);
    let range = if high {
        ParameterRange::new(range.start, t)
    } else {
        ParameterRange::new(t, range.end)
    };
    (range.start < range.end).then_some((whole, range, off))
}

/// How far `p` is from the triangle `corners`, all in one plane.
fn from_triangle(p: Vector3, corners: [Vector3; 3]) -> f64 {
    let [a, b, c] = corners;
    let square = (b - a).cross(&(c - a));
    let sides = [(a, b), (b, c), (c, a)];
    if sides
        .iter()
        .all(|(s, e)| (*e - *s).cross(&(p - *s)).dot(&square) >= 0.0)
    {
        return 0.0;
    }
    let to_side = |(s, e): &(Vector3, Vector3)| {
        let way = *e - *s;
        let along = (p - *s).dot(&way) / way.magnitude_squared().max(f64::MIN_POSITIVE);
        (p - (*s + way * along.clamp(0.0, 1.0))).magnitude()
    };
    sides.iter().map(to_side).fold(f64::INFINITY, f64::min)
}

/// Puts the curves in `caps` in place of the ones `face` was made with at the
/// ends of its edge.
pub(super) fn put_caps(
    model: &mut BRepModel,
    face: FaceId,
    surgery: &BlendEdgeSurgery,
    caps: Vec<FreeCap>,
) -> OperationResult<()> {
    if caps.is_empty() {
        return Ok(());
    }
    let gone = || missing("a part of it is gone");
    let ring = model.faces.get(face).ok_or_else(gone)?.outer_loop;
    for cap in caps {
        let id = if cap.at_start {
            surgery.cap_v0_edge
        } else {
            surgery.cap_v1_edge
        };
        let range: ParameterRange = cap.curve.parameter_range();
        let curve = model.curves.add(Box::new(cap.curve));
        let edge = model.edges.get_mut(id).ok_or_else(gone)?;
        edge.curve_id = curve;
        edge.param_range = range;
        if !cap.forward {
            std::mem::swap(&mut edge.start_vertex, &mut edge.end_vertex);
        }
        edge.invalidate_length_cache();
        if !cap.forward {
            let ring = model.loops.get_mut(ring).ok_or_else(gone)?;
            let at = ring.edges.iter().position(|e| *e == id).ok_or_else(gone)?;
            if let Some(forward) = ring.orientations.get_mut(at) {
                *forward = !*forward;
            }
        }
    }
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face);
    Ok(())
}

/// Where each cap reaches along `along`, from `from`: its ends, and the places
/// it is read at between them.
pub(super) fn stretch(caps: &[FreeCap], from: Point3, along: Vector3) -> OperationResult<Vec<f64>> {
    let mut out = Vec::new();
    for cap in caps {
        let r = cap.curve.parameter_range();
        for k in 0..=STEPS {
            let t = r.start + (r.end - r.start) * k as f64 / STEPS as f64;
            out.push((cap.curve.point_at(t)? - from).dot(&along));
        }
    }
    Ok(out)
}

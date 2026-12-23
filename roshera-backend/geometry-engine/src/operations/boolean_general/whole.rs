//! Operand faces that no cut comes near, taken whole.
//!
//! A face the pipeline cannot read (a spline, a turned or ruled surface it
//! does not recognise, a loop with a gap) used to refuse the whole boolean,
//! though the cut were at the other end of the part. Where a box that holds
//! the face stands clear of every face of the other operand, no intersection
//! curve crosses it, and it is in the result all or not at all: it goes there
//! with its own surface and its own edges, and no stage cuts it.
//!
//! The boxes hold the face by construction, not by samples: a spline lies in
//! the hull of its control points, a ruled surface in the hull of its two
//! curves, a turned one within its profile's farthest reach of its axis.

// Reason: `lo`/`hi` corners and loops are indexed within lengths fixed here.
#![allow(clippy::indexing_slicing)]

use super::error::GeneralBooleanError;
use super::surface::AnalyticSurface;
use super::tol;
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::boundary_mass_properties::{measure_face, FaceShare};
use crate::primitives::curve::Curve;
use crate::primitives::face::FaceId;
use crate::primitives::surface::{GeneralNurbsSurface, RuledSurface, SurfaceOfRevolution};
use crate::primitives::topology_builder::BRepModel;

pub(crate) type Box3 = (Point3, Point3);

/// How far clear of the other operand's faces a face stands to be taken
/// whole: past the band within which the pipeline moves or joins anything.
const CLEAR: f64 = 10.0 * tol::BAND;

/// An operand face taken whole.
#[derive(Clone, Debug)]
pub(crate) struct WholeFace {
    pub side: usize,
    pub id: FaceId,
    /// Its loops as `(edge, runs from the edge's start vertex)`, its material
    /// on their left seen from outside.
    pub loops: Vec<Vec<(u32, bool)>>,
    pub bbox: Box3,
    /// Its share of its solid's area and volume.
    pub share: FaceShare,
}

/// What the sewing reads of a face taken whole.
#[derive(Clone, Debug)]
pub(crate) struct Whole {
    pub share: FaceShare,
    pub bbox: Box3,
}

impl Whole {
    pub(crate) fn turned(self) -> Self {
        Whole {
            share: self.share.turned(),
            ..self
        }
    }
}

const EMPTY: Box3 = (
    Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY),
    Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY),
);

fn grow(bb: &mut Box3, p: Point3) {
    bb.0 = bb.0.min(&p);
    bb.1 = bb.1.max(&p);
}

fn join(bb: &mut Box3, other: Box3) {
    grow(bb, other.0);
    grow(bb, other.1);
}

fn finite(bb: Box3) -> Option<Box3> {
    (bb.0.is_finite() && bb.1.is_finite()).then_some(bb)
}

fn corners(bb: Box3) -> [Point3; 8] {
    std::array::from_fn(|k| {
        let pick = |bit: usize, lo: f64, hi: f64| if k >> bit & 1 == 0 { lo } else { hi };
        Point3::new(
            pick(0, bb.0.x, bb.1.x),
            pick(1, bb.0.y, bb.1.y),
            pick(2, bb.0.z, bb.1.z),
        )
    })
}

/// Whether two boxes stand [`CLEAR`] of each other.
pub(crate) fn clear(a: &Box3, b: &Box3) -> bool {
    let apart = |a0: f64, a1: f64, b0: f64, b1: f64| a0 > b1 + CLEAR || b0 > a1 + CLEAR;
    apart(a.0.x, a.1.x, b.0.x, b.1.x)
        || apart(a.0.y, a.1.y, b.0.y, b.1.y)
        || apart(a.0.z, a.1.z, b.0.z, b.1.z)
}

/// A box holding edge `eid`: its curve's own over the edge, and its vertices,
/// which on a STEP file's part may stand off the curve.
pub(crate) fn edge_box(model: &BRepModel, eid: u32) -> Option<Box3> {
    let edge = model.edges.get(eid)?;
    let curve = model.curves.get(edge.curve_id)?;
    let mut bb = curve.bounding_box();
    for t in [edge.param_range.start, edge.param_range.end] {
        grow(&mut bb, curve.point_at(t).ok()?);
    }
    for v in [edge.start_vertex, edge.end_vertex] {
        grow(&mut bb, model.vertices.get(v)?.point());
    }
    finite(bb)
}

/// Where edge `eid`'s curve ends off its vertices, at the start of its range
/// and at the end: the curve's point there and the vertex's.
pub(crate) fn loose_ends(model: &BRepModel, eid: u32) -> [Option<(Point3, Point3)>; 2] {
    let read = || {
        let edge = model.edges.get(eid)?;
        let curve = model.curves.get(edge.curve_id)?;
        let at = |t: f64| curve.point_at(t).ok();
        let v = |v: u32| model.vertices.get(v).map(|v| v.point());
        let (s, e) = (v(edge.start_vertex)?, v(edge.end_vertex)?);
        let (s, e) = if edge.orientation.is_forward() {
            (s, e)
        } else {
            (e, s)
        };
        let (p, q) = (at(edge.param_range.start)?, at(edge.param_range.end)?);
        // Round a closed edge that starts away from its vertex the curve's
        // own ends meet: it is cut at the vertex.
        if edge.start_vertex == edge.end_vertex && p.distance(&q) <= tol::LINEAR {
            return None;
        }
        Some([(p, s), (q, e)].map(|(p, v)| (p.distance(&v) > tol::LINEAR).then_some((p, v))))
    };
    read().unwrap_or([None; 2])
}

/// A closed edge whose one vertex stands off its curve by no more than the edge
/// declares: the point of the curve nearest the vertex, and the vertex.
pub(crate) fn loose_closure(model: &BRepModel, eid: u32) -> Option<(Point3, Point3)> {
    let edge = model.edges.get(eid)?;
    let curve = model.curves.get(edge.curve_id)?;
    let (t0, t1) = (edge.param_range.start, edge.param_range.end);
    let (start, end) = (curve.point_at(t0).ok()?, curve.point_at(t1).ok()?);
    if edge.start_vertex != edge.end_vertex || start.distance(&end) > tol::LINEAR {
        return None;
    }
    let v = model.vertices.get(edge.start_vertex)?.point();
    let (_, near) = curve
        .closest_point(&v, Tolerance::from_distance(tol::LINEAR))
        .ok()?;
    let on = if near.distance(&v) < start.distance(&v) {
        near
    } else {
        start
    };
    let off = on.distance(&v);
    (off > tol::LINEAR && off <= edge.tolerance).then_some((on, v))
}

/// The part of space within `radius` of the axis through `o` along the unit
/// `a`, from height `h0` to `h1` on it.
fn round_box(o: Point3, a: Vector3, (h0, h1): (f64, f64), radius: f64) -> Box3 {
    let across = |c: f64| radius * (1.0 - c * c).max(0.0).sqrt();
    let r = Vector3::new(across(a.x), across(a.y), across(a.z));
    let mut bb = EMPTY;
    for h in [h0, h1] {
        grow(&mut bb, o + a * h - r);
        grow(&mut bb, o + a * h + r);
    }
    bb
}

/// The heights along the axis through `o` along `a` that `bb` reaches.
fn heights(bb: Box3, o: Point3, a: Vector3) -> (f64, f64) {
    corners(bb)
        .iter()
        .map(|p| (*p - o).dot(&a))
        .fold((f64::INFINITY, f64::NEG_INFINITY), |m, h| {
            (m.0.min(h), m.1.max(h))
        })
}

/// A box holding face `fid`; `None` where its surface has no bound here.
pub(crate) fn face_box(model: &BRepModel, fid: FaceId) -> Option<Box3> {
    let face = model.faces.get(fid)?;
    let surface = model.surfaces.get(face.surface_id)?;
    let mut rim = EMPTY;
    let mut loops = 0;
    for l in face.all_loops() {
        let edges = &model.loops.get(l)?.edges;
        loops += usize::from(!edges.is_empty());
        for &e in edges {
            join(&mut rim, edge_box(model, e)?);
        }
    }
    let any = surface.as_any();
    let mut bb = rim;
    if let Some(s) = any.downcast_ref::<GeneralNurbsSurface>() {
        // In its control points' hull where no weight is negative or zero.
        if s.nurbs.weights.iter().flatten().any(|w| !(*w > 0.0)) {
            return None;
        }
        for p in s.nurbs.control_points.iter().flatten() {
            grow(&mut bb, *p);
        }
        return finite(bb);
    }
    if let Ok(known) = super::recognise::recognise(surface) {
        if loops == 0
            && !matches!(
                known,
                AnalyticSurface::Sphere { .. } | AnalyticSurface::Torus { .. }
            )
        {
            return None;
        }
        match known {
            // Within its edges' hull.
            AnalyticSurface::Plane { .. } => {}
            AnalyticSurface::Cylinder { frame, radius } => join(
                &mut bb,
                round_box(
                    frame.origin,
                    frame.z,
                    heights(rim, frame.origin, frame.z),
                    radius,
                ),
            ),
            AnalyticSurface::Cone { frame, half_angle } => {
                // A face may hold the apex with no edge there.
                let (h0, h1) = heights(rim, frame.origin, frame.z);
                let (h0, h1) = (h0.min(0.0), h1.max(0.0));
                let radius = h0.abs().max(h1.abs()) * half_angle.tan().abs();
                join(&mut bb, round_box(frame.origin, frame.z, (h0, h1), radius));
            }
            AnalyticSurface::Sphere { frame, radius } => {
                let r = Vector3::new(radius, radius, radius);
                join(&mut bb, (frame.origin - r, frame.origin + r));
            }
            AnalyticSurface::Torus {
                frame,
                major,
                minor,
            } => join(
                &mut bb,
                round_box(frame.origin, frame.z, (-minor, minor), major + minor),
            ),
        }
        return finite(bb);
    }
    if let Some(s) = any.downcast_ref::<RuledSurface>() {
        join(&mut bb, s.curve1.bounding_box());
        join(&mut bb, s.curve2.bounding_box());
        return finite(bb);
    }
    if let Some(s) = any.downcast_ref::<SurfaceOfRevolution>() {
        let a = super::surface::unit(s.axis_direction)?;
        let profile = s.profile_curve.bounding_box();
        let radius = corners(profile)
            .iter()
            .map(|p| (*p - s.axis_origin).cross(&a).magnitude())
            .fold(0.0, f64::max);
        join(
            &mut bb,
            round_box(s.axis_origin, a, heights(profile, s.axis_origin, a), radius),
        );
        return finite(bb);
    }
    None
}

/// The faces that could not be read, as faces taken whole: `refused` gives
/// each with the refusal it met, `read` the side and box of every face that
/// was read. The first refusal where one of them has no box, comes near a face
/// of the other operand, or cannot be measured.
pub(crate) fn take(
    model: &BRepModel,
    read: &[(usize, Box3)],
    refused: Vec<(usize, FaceId, GeneralBooleanError)>,
) -> Result<Vec<WholeFace>, GeneralBooleanError> {
    let mut boxes = Vec::with_capacity(refused.len());
    for (side, id, why) in &refused {
        boxes.push((*side, face_box(model, *id).ok_or_else(|| why.clone())?));
    }
    let mut all = EMPTY;
    for (_, bb) in read.iter().chain(&boxes) {
        join(&mut all, *bb);
    }
    for ((side, bb), (_, _, why)) in boxes.iter().zip(&refused) {
        if read
            .iter()
            .chain(&boxes)
            .any(|(other, b)| other != side && !clear(bb, b))
        {
            return Err(why.clone());
        }
    }
    let (about, size) = ((all.0 + all.1) * 0.5, all.0.distance(&all.1));
    use rayon::prelude::*;
    boxes
        .into_par_iter()
        .zip(refused)
        .map(|((side, bbox), (_, id, why))| {
            let share = measure_face(id, model, about, size).map_err(|_| why)?;
            let loops = oriented_loops(model, id, &share)?;
            Ok(WholeFace {
                side,
                id,
                loops,
                bbox,
                share,
            })
        })
        .collect()
}

/// Face `id`'s loops with its material on their left seen from outside,
/// whichever way round the model keeps them (a STEP import and the kernel's
/// own operations differ): the measure says which side of each it lies on.
fn oriented_loops(
    model: &BRepModel,
    id: FaceId,
    share: &FaceShare,
) -> Result<Vec<Vec<(u32, bool)>>, GeneralBooleanError> {
    let face = model
        .faces
        .get(id)
        .ok_or(GeneralBooleanError::Missing("face"))?;
    let mut out = Vec::new();
    for (k, l) in face.all_loops().into_iter().enumerate() {
        let lp = model
            .loops
            .get(l)
            .ok_or(GeneralBooleanError::Missing("loop"))?;
        if lp.edges.is_empty() {
            continue;
        }
        let mut uses: Vec<(u32, bool)> = lp
            .edges
            .iter()
            .copied()
            .zip(lp.orientations.iter().copied())
            .collect();
        if !share.left.get(k).copied().unwrap_or(true) {
            uses.reverse();
            for u in &mut uses {
                u.1 = !u.1;
            }
        }
        out.push(uses);
    }
    Ok(out)
}

/// The edge curve `eid` runs on and its range, as the model holds them.
pub(crate) fn edge_curve(
    model: &BRepModel,
    eid: u32,
) -> Result<(&dyn Curve, (f64, f64)), GeneralBooleanError> {
    let edge = model
        .edges
        .get(eid)
        .ok_or(GeneralBooleanError::Missing("edge"))?;
    let curve = model
        .curves
        .get(edge.curve_id)
        .ok_or(GeneralBooleanError::Missing("curve"))?;
    Ok((curve, (edge.param_range.start, edge.param_range.end)))
}

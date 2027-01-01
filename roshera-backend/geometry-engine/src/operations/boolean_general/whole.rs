//! Operand faces that no cut comes near, taken whole.
//!
//! A face the pipeline cannot read (a spline, a turned or ruled surface it
//! does not recognise, a loop with a gap) used to refuse the whole boolean,
//! though the cut were at the other end of the part. Where a box that holds
//! the face stands clear of every face of the other operand, or the face and
//! its edges are proved clear of those it does not ([`super::standoff`]), no
//! intersection curve crosses it, and it is in the result all or not at all:
//! it goes there with its own surface and its own edges, and no stage cuts it.
//! It may then stand inside the other operand; which side it is on is read
//! where every region's is, from a point of it.
//!
//! The boxes hold the face by construction, not by samples: a spline lies in
//! the hull of its control points, a ruled surface in the hull of its two
//! curves, a turned one within its profile's farthest reach of its axis, and
//! where that is too much, within what its edges bound ([`super::turned`]).

// Reason: `lo`/`hi` corners and loops are indexed within lengths fixed here.
#![allow(clippy::indexing_slicing)]

use super::carrier::Carrier;
use super::edge_curve::{EdgeCurve, Form};
use super::error::GeneralBooleanError;
use super::extruded::{strip, Extruded};
use super::meridian::Meridian;
use super::shared_border::Stand;
use super::sheet::Sheet;
use super::sheet_draw::Trimmed;
use super::standoff::{self, Against};
use super::surface::{AnalyticSurface, Frame};
use super::tol;
use super::turned::turned_clear;
use super::turned_wall::TurnedWall;
use crate::math::{Point3, Tolerance, Vector2, Vector3};
use crate::primitives::boundary_mass_properties::{measure_face, FaceShare};
use crate::primitives::curve::Curve;
use crate::primitives::face::FaceId;
use crate::primitives::surface::{GeneralNurbsSurface, RuledSurface, Surface, SurfaceOfRevolution};
use crate::primitives::topology_builder::BRepModel;
use std::cell::{Cell, OnceCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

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
    /// Whether it is a region cut from the face: the face's surface, and
    /// nothing else that was recorded of the face.
    pub cut: bool,
    /// The face as a ray meets it, where that can be told.
    pub ray: Option<Arc<Trimmed>>,
}

/// A freeform face the other operand's planes come near: measured as a face
/// taken whole, with what it takes to cut it.
pub(crate) struct Sheeted {
    pub face: WholeFace,
    pub surface: Box<dyn Surface>,
    pub sheet: Arc<Sheet>,
    /// Whether it looks against its surface's normal.
    pub reversed: bool,
    /// How far each of its edges may stand off it.
    pub stands: HashMap<u32, f64>,
    /// The face as a wall swept straight, where it is one: what crosses it is
    /// then told in closed form.
    pub swept: Option<Extruded>,
    /// The face as a wall turned from a spline, where it is one.
    pub turned: Option<TurnedWall>,
    pub shares: Shares,
}

/// The faces of the other operand a sheet is proved to meet nowhere but along
/// one of its own borders ([`super::shared_border`]), and their edges. Neither
/// cuts it: the border is split where they meet it, as any edge is.
#[derive(Clone, Debug, Default)]
pub(crate) struct Shares {
    pub faces: HashSet<FaceId>,
    pub edges: HashSet<u32>,
}

/// The farthest an edge is taken to stand off its freeform face, in mm: what
/// the STEP reader accepts of a gap in a file.
pub(crate) const GAP: f64 = 0.05;

/// How far each of `edges` may stand off `sheet`, which they bound: what it
/// declares, or half as much again as is measured along it where that is
/// more. `None` where one stands off by more than [`GAP`].
fn stands(model: &BRepModel, edges: &[u32], sheet: &Sheet) -> Option<HashMap<u32, f64>> {
    const ALONG: usize = 4 * super::piece::SAMPLES;
    let mut out = HashMap::new();
    for &eid in edges {
        let Ends { curve, range, ends } = Ends::of(model, eid)?;
        let along = (0..=ALONG).map(|k| {
            let t = range.0 + (range.1 - range.0) * k as f64 / ALONG as f64;
            curve.point_at(t).ok()
        });
        let (mut last, mut most) = (None, 0.0_f64);
        for p in along.chain(ends.iter().map(|(_, v)| Some(*v))) {
            let p = p?;
            if let Some(uv) = super::sheet_draw::foot(sheet, p, last, GAP) {
                most = most.max(sheet.point(uv).distance(&p));
                last = Some(uv);
            } else {
                // No foot is found where the patch narrows to a point.
                most = most.max(sheet.narrow(p, GAP)?.at.distance(&p));
            }
        }
        let said = model.edges.get(eid)?.tolerance;
        out.insert(eid, if most > said { 1.5 * most } else { said });
    }
    Some(out)
}

/// What becomes of the faces the pipeline cannot read.
pub(crate) struct Taken {
    pub whole: Vec<WholeFace>,
    pub sheets: Vec<Sheeted>,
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

/// A face of either operand, as another is held clear of it.
#[derive(Clone, Debug)]
pub(crate) struct Beside {
    pub side: usize,
    pub id: FaceId,
    pub bbox: Box3,
    /// Its surface, where it was read.
    on: Option<AnalyticSurface>,
    /// How far its edges and vertices stand off that ([`stray`]), worked out
    /// when first asked: its box holds them, its surface does not.
    stray: OnceCell<Option<f64>>,
}

impl Beside {
    pub(crate) fn new(side: usize, id: FaceId, bbox: Box3, on: Option<AnalyticSurface>) -> Self {
        Beside {
            side,
            id,
            bbox,
            on,
            stray: OnceCell::new(),
        }
    }

    /// The face to prove what strays `own` from where it is read clear of;
    /// `None` where only its box is known, or how far its edges stand off its
    /// surface is not.
    fn against(&self, model: &BRepModel, own: f64) -> Option<Against> {
        let on = self.on?;
        let stray = (*self
            .stray
            .get_or_init(|| stray(model, &face_edges(model, self.id)?, &on)))?;
        Some(Against {
            on,
            bbox: self.bbox,
            margin: CLEAR + stray + own,
            left: Cell::new(standoff::WORK),
        })
    }

    /// Whether everything in `bb` stands clear of this face.
    pub(crate) fn clear_of_box(&self, model: &BRepModel, bb: &Box3) -> bool {
        clear(bb, &self.bbox)
            || self
                .against(model, 0.0)
                .is_some_and(|face| standoff::box_clear(bb, &face))
    }

    /// Whether edge `eid`, held by `bb`, stands clear of this face.
    pub(crate) fn clear_of_edge(&self, model: &BRepModel, eid: u32, bb: &Box3) -> bool {
        clear(bb, &self.bbox)
            || self
                .against(model, declared(model, &[eid]))
                .is_some_and(|face| edge_clear(model, eid, &face))
    }

    /// Whether face `fid`, held with its edges by `bb`, stands clear of this
    /// one: its surface, and every edge by itself. An edge may stand off its
    /// face by what it declares, and the margin of both holds what lies
    /// between them. `told` holds the edges proved clear of this face before,
    /// for a face beside `fid`, each with the margin it was proved by.
    fn clear_of_face(
        &self,
        model: &BRepModel,
        fid: FaceId,
        bb: &Box3,
        told: &mut HashMap<u32, f64>,
    ) -> bool {
        if clear(bb, &self.bbox) {
            return true;
        }
        let Some(edges) = face_edges(model, fid) else {
            return false;
        };
        let Some(face) = self.against(model, declared(model, &edges)) else {
            return false;
        };
        let surface = model
            .faces
            .get(fid)
            .and_then(|f| model.surfaces.get(f.surface_id));
        surface.is_some_and(|s| {
            standoff::surface_clear(s, &face)
                || revolved_clear(model, fid, s, &edges, &face)
                || super::recognise::recognise(s).is_ok_and(|on| {
                    edges_box(model, &edges)
                        .is_some_and(|rim| standoff::trimmed_clear(&on, &rim, &face))
                })
        }) && edges.iter().all(|&e| told_clear(model, e, &face, told))
    }
}

/// Whether face `fid` on `s`, a surface of revolution, is proved clear of
/// `face` over what its `edges` bound; `false` on any other surface.
fn revolved_clear(
    model: &BRepModel,
    fid: FaceId,
    s: &dyn Surface,
    edges: &[u32],
    face: &Against,
) -> bool {
    let Some(s) = s.as_any().downcast_ref::<SurfaceOfRevolution>() else {
        return false;
    };
    let runs = edges.iter().map(|&e| {
        let Ends { curve, range, .. } = Ends::of(model, e)?;
        Some((curve, range))
    });
    let Some(runs) = runs.collect::<Option<Vec<_>>>() else {
        return false;
    };
    let area = || {
        let (lo, hi) = edges_box(model, edges)?;
        let about = (lo + hi) * 0.5;
        let share = measure_face(fid, model, about, lo.distance(&hi)).ok()?;
        Some(share.about(about).0)
    };
    turned_clear(s, &runs, declared(model, edges), area, face)
}

/// A box holding every one of `edges`; `None` where there is none, or one has
/// no box.
fn edges_box(model: &BRepModel, edges: &[u32]) -> Option<Box3> {
    let mut bb = EMPTY;
    for &e in edges {
        join(&mut bb, edge_box(model, e)?);
    }
    finite(bb)
}

/// [`edge_clear`], unless `told` holds a proof of it by as wide a margin.
fn told_clear(model: &BRepModel, eid: u32, face: &Against, told: &mut HashMap<u32, f64>) -> bool {
    if told.get(&eid).is_some_and(|by| *by >= face.margin) {
        return true;
    }
    let clear = edge_clear(model, eid, face);
    if clear {
        told.insert(eid, face.margin);
    }
    clear
}

fn face_edges(model: &BRepModel, fid: FaceId) -> Option<Vec<u32>> {
    let mut out = Vec::new();
    for l in model.faces.get(fid)?.all_loops() {
        out.extend(model.loops.get(l)?.edges.iter().copied());
    }
    Some(out)
}

/// The most any of `edges` declares it may stand off its faces; zero within
/// [`tol::BAND`], which [`CLEAR`] is ten times over for.
fn declared(model: &BRepModel, edges: &[u32]) -> f64 {
    let each = edges.iter().filter_map(|&e| model.edges.get(e));
    past_band(each.map(|e| e.tolerance).fold(0.0, f64::max))
}

fn past_band(off: f64) -> f64 {
    if off > tol::BAND {
        off
    } else {
        0.0
    }
}

/// Times [`stray`] lets an edge out by half as much again: from the band to
/// some ten millimetres.
const LET_OUT: usize = 40;

/// How far `edges` may stand off `on`, which they bound: what each declares
/// or its vertices show, let out until its whole curve is proved within it.
/// What an edge declares may be a few samples' word, and between them it may
/// bow. Zero within [`tol::BAND`]; `None` where an edge has no such proof.
fn stray(model: &BRepModel, edges: &[u32], on: &AnalyticSurface) -> Option<f64> {
    let left = Cell::new(standoff::WORK);
    let mut most = 0.0_f64;
    for &eid in edges {
        let Ends { curve, range, ends } = Ends::of(model, eid)?;
        let shown = ends
            .iter()
            .map(|(_, v)| on.distance(*v))
            .fold(model.edges.get(eid)?.tolerance, f64::max);
        let mut by = shown.max(tol::BAND);
        let mut tries = 0;
        while !standoff::curve_within(curve, range, on, by, &left) {
            if tries == LET_OUT {
                return None;
            }
            tries += 1;
            by *= 1.5;
        }
        most = most.max(by);
    }
    Some(past_band(most))
}

/// An edge's curve as the edge runs along it, and where it ends: the curve's
/// point at the start of the range and at the end, each with the vertex there.
struct Ends<'m> {
    curve: &'m dyn Curve,
    range: (f64, f64),
    ends: [(Point3, Point3); 2],
}

impl<'m> Ends<'m> {
    fn of(model: &'m BRepModel, eid: u32) -> Option<Self> {
        let edge = model.edges.get(eid)?;
        let curve = model.curves.get(edge.curve_id)?;
        let range = (edge.param_range.start, edge.param_range.end);
        let v = |v: u32| model.vertices.get(v).map(|v| v.point());
        let (s, e) = (v(edge.start_vertex)?, v(edge.end_vertex)?);
        let (s, e) = if edge.orientation.is_forward() {
            (s, e)
        } else {
            (e, s)
        };
        let ends = [
            (curve.point_at(range.0).ok()?, s),
            (curve.point_at(range.1).ok()?, e),
        ];
        Some(Ends { curve, range, ends })
    }
}

/// Whether edge `eid` is proved clear of `face`: its curve, and the way from
/// the curve's ends to its vertices.
fn edge_clear(model: &BRepModel, eid: u32, face: &Against) -> bool {
    Ends::of(model, eid).is_some_and(|Ends { curve, range, ends }| {
        standoff::curve_clear(curve, range, face)
            && ends
                .iter()
                .all(|(p, v)| standoff::box_clear(&(p.min(v), p.max(v)), face))
    })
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
        let ends = Ends::of(model, eid)?.ends;
        // Round a closed edge that starts away from its vertex the curve's
        // own ends meet: it is cut at the vertex.
        if edge.start_vertex == edge.end_vertex && ends[0].0.distance(&ends[1].0) <= tol::LINEAR {
            return None;
        }
        Some(ends.map(|(p, v)| (p.distance(&v) > tol::LINEAR).then_some((p, v))))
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

/// A box holding the part of a turned conic or spindle whose edges `rim`
/// holds ([`super::revolved::extent`]).
pub(crate) fn turned_box(f: &Frame, m: &Meridian, rim: Box3) -> Box3 {
    let (h, radius) = super::revolved::extent(m, heights(rim, f.origin, f.z));
    round_box(f.origin, f.z, h, radius)
}

/// The heights along the axis through `o` along `a` that `bb` reaches.
pub(crate) fn heights(bb: Box3, o: Point3, a: Vector3) -> (f64, f64) {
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
        if loops == 0 && !known.is_closed() {
            return None;
        }
        match known {
            // Within its edges' hull: a helicoid's every point is on a ruling
            // between two points of its edges.
            AnalyticSurface::Plane { .. } | AnalyticSurface::Helicoid { .. } => {}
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
            AnalyticSurface::Revolved { frame, meridian } => {
                join(&mut bb, turned_box(&frame, &meridian, rim));
            }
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
/// each with the refusal it met, `read` every face that was read. One that is
/// not clear of a face of the other operand is a sheet to cut where it can be
/// ([`sheeted`]). The first refusal where one can be neither, or has no box;
/// where one cannot be measured, that.
pub(crate) fn take(
    model: &BRepModel,
    read: &[Beside],
    refused: Vec<(usize, FaceId, GeneralBooleanError)>,
) -> Result<Taken, GeneralBooleanError> {
    let mut unread = Vec::with_capacity(refused.len());
    for (side, id, why) in &refused {
        let bbox = face_box(model, *id).ok_or_else(|| why.clone())?;
        unread.push(Beside::new(*side, *id, bbox, None));
    }
    let mut all = EMPTY;
    for f in read.iter().chain(&unread) {
        join(&mut all, f.bbox);
    }
    // An edge between two of these faces is proved once against each other.
    let mut told: HashMap<FaceId, HashMap<u32, f64>> = HashMap::new();
    let mut cut = Vec::with_capacity(unread.len());
    let walls: HashMap<FaceId, Extruded> = (unread.iter())
        .filter_map(|f| Some((f.id, wall(model, f.id)?)))
        .collect();
    for (f, (_, _, why)) in unread.iter().zip(&refused) {
        let mut near = Vec::new();
        for other in read.iter().chain(&unread).filter(|o| o.side != f.side) {
            let told = told.entry(other.id).or_default();
            if !other.clear_of_face(model, f.id, &f.bbox, told) {
                near.push(other);
            }
        }
        cut.push(if near.is_empty() {
            None
        } else {
            Some(sheeted(model, f, &near, read, &walls).ok_or_else(|| why.clone())?)
        });
    }
    use rayon::prelude::*;
    let faces: Vec<WholeFace> = unread
        .into_par_iter()
        .map(|f| measured(model, &f, all))
        .collect::<Result<_, _>>()?;
    let mut out = Taken {
        whole: Vec::new(),
        sheets: Vec::new(),
    };
    for (face, cut) in faces.into_iter().zip(cut) {
        match cut {
            None => out.whole.push(face),
            Some(p) => out.sheets.push(Sheeted {
                face,
                surface: p.surface,
                sheet: Arc::new(p.sheet),
                reversed: p.reversed,
                stands: p.stands,
                swept: p.swept,
                turned: p.turned,
                shares: p.shares,
            }),
        }
    }
    Ok(out)
}

/// What [`Sheeted`] adds to a face taken whole.
struct Patched {
    surface: Box<dyn Surface>,
    sheet: Sheet,
    reversed: bool,
    stands: HashMap<u32, f64>,
    swept: Option<Extruded>,
    turned: Option<TurnedWall>,
    shares: Shares,
}

/// Face `id` as a wall swept straight from a spline, where it is one.
fn wall(model: &BRepModel, id: FaceId) -> Option<Extruded> {
    let surface = model.surfaces.get(model.faces.get(id)?.surface_id)?;
    Extruded::read(surface.as_any().downcast_ref::<RuledSurface>()?)
}

/// How near a patch its own edges, which stand `stands` off it, leave room
/// for no other.
pub(crate) fn room_beside(stands: &HashMap<u32, f64>) -> f64 {
    CLEAR + past_band(stands.values().copied().fold(0.0, f64::max))
}

/// The ends of edge `eid` where it is a line from vertex to vertex.
fn straight_way(model: &BRepModel, eid: u32) -> Option<(Point3, Point3)> {
    let Ends { curve, ends, .. } = Ends::of(model, eid)?;
    let line = matches!(EdgeCurve::read(curve).ok()?.form, Form::Line { .. });
    let held = ends.iter().all(|(p, v)| p.distance(v) <= tol::LINEAR);
    (line && held).then(|| (ends[0].0, ends[1].0))
}

/// Whether a face on this surface may cut a sheet.
pub(crate) fn cuts_a_sheet(surface: &AnalyticSurface) -> bool {
    matches!(
        surface,
        AnalyticSurface::Plane { .. }
            | AnalyticSurface::Cylinder { .. }
            | AnalyticSurface::Cone { .. }
            | AnalyticSurface::Sphere { .. }
    )
}

/// The patch a face's surface is, or is exactly written as; with it the wall
/// it is, where it was turned.
pub(crate) fn patched(surface: &dyn Surface) -> Option<(Sheet, Option<TurnedWall>)> {
    let any = surface.as_any();
    if let Some(s) = any.downcast_ref::<SurfaceOfRevolution>() {
        let wall = TurnedWall::read(s)?;
        return Some((wall.sheet()?, Some(wall)));
    }
    let sheet = match any.downcast_ref::<GeneralNurbsSurface>() {
        Some(s) => Sheet::new(&s.nurbs),
        None => Sheet::new(&strip(any.downcast_ref::<RuledSurface>()?)?),
    };
    Some((sheet.ok()?, None))
}

/// Where the edge from `ends[0]` to `ends[1]` along `curve` passes through
/// `sheet`: a straight one by the ray, any by its shadow where the face is a
/// wall swept straight, and nowhere where a round one stands off it all along.
/// `None` where that is not certain.
pub(crate) fn passes(
    (sheet, swept): (&Sheet, Option<&Extruded>),
    (curve, range): (&dyn Curve, (f64, f64)),
    straight: Option<(Point3, Point3)>,
    room: f64,
) -> Option<Vec<Point3>> {
    straight
        .and_then(|(a, b)| sheet.passed(a, b, room))
        .or_else(|| swept?.passed(curve, range))
        .or_else(|| stands_off(sheet, curve, range, room).then(Vec::new))
}

/// Whether the circle or ellipse `curve` is proved to stay more than `room`
/// off `sheet` over `range`: a ball about the middle of each of its arcs, which
/// holds the arc, does. On `c + u·cos θ + v·sin θ` a point moves by at most
/// `|u| + |v|` a radian.
fn stands_off(sheet: &Sheet, curve: &dyn Curve, range: (f64, f64), room: f64) -> bool {
    const ARCS: usize = 64;
    let Ok(Form::Trig(t)) = EdgeCurve::read(curve).map(|c| c.form) else {
        return false;
    };
    let (from, to) = (t.angle(range.0), t.angle(range.1));
    let arc = (to - from) / ARCS as f64;
    let ball = (t.u.magnitude() + t.v.magnitude()) * 0.5 * arc.abs() + room;
    (0..ARCS).all(|k| {
        let mid = t.at_angle(from + arc * (k as f64 + 0.5));
        Carrier::clear(sheet, mid, ball, Vector2::ZERO)
    })
}

/// Face `f` as a sheet the faces `near` it cut: a smooth spline patch that
/// does not close on itself but by going round, near nothing but what
/// [`cuts_a_sheet`], or as one of the `walls` near nothing else but walls swept
/// the same way, whose edges are clear of it or go through where that is told.
fn sheeted(
    model: &BRepModel,
    f: &Beside,
    near: &[&Beside],
    read: &[Beside],
    walls: &HashMap<FaceId, Extruded>,
) -> Option<Patched> {
    let face = model.faces.get(f.id)?;
    let surface = model.surfaces.get(face.surface_id)?;
    let (sheet, turned) = patched(surface)?;
    // Its own edges are as near the patch as they stand off it.
    let stands = stands(model, &face_edges(model, f.id)?, &sheet)?;
    let room = room_beside(&stands);
    // An edge that stands off the wall is not where the closed forms say.
    let swept = (walls.get(&f.id)).filter(|_| stands.values().all(|off| *off <= tol::BAND));
    let pad = Vector3::new(room, room, room);
    // A wall swept straight tells what crosses it in closed form.
    let shares = if swept.is_none() {
        shares(model, f, surface, &stands, near, read)
    } else {
        Shares::default()
    };
    for other in near {
        if shares.faces.contains(&other.id) {
            continue;
        }
        let cuts = other.on.as_ref().is_some_and(cuts_a_sheet)
            || swept.is_some_and(|w| walls.get(&other.id).is_some_and(|o| w.beside(o)))
            || (turned.as_ref().zip(other.on.as_ref())).is_some_and(|(w, s)| w.shares_its_axis(s));
        let edges = face_edges(model, other.id)?;
        let off = |&e: &u32| {
            shares.edges.contains(&e)
                || edge_box(model, e).is_some_and(|bb| {
                    let padded = (bb.0 - pad, bb.1 + pad);
                    clear(&bb, &f.bbox) || sheet.stays_out(&padded)
                })
                || edge_curve(model, e).is_ok_and(|run| {
                    passes((&sheet, swept), run, straight_way(model, e), room).is_some()
                })
        };
        if !(cuts && edges.iter().all(off)) {
            return None;
        }
    }
    let reversed = !face.orientation.is_forward();
    (!closes(&sheet)).then(|| Patched {
        surface: surface.clone_box(),
        sheet,
        reversed,
        stands,
        swept: swept.cloned(),
        turned,
        shares,
    })
}

/// Which of the faces `near` face `f`, on the spline `surface`, is proved to
/// meet along a border of its own and nowhere else. The planes tried are those
/// of the faces across its own edges, so that a border told of has a flat face
/// on its other side, whose cuts say where the border runs on the other
/// operand.
fn shares(
    model: &BRepModel,
    f: &Beside,
    surface: &dyn Surface,
    stands: &HashMap<u32, f64>,
    near: &[&Beside],
    read: &[Beside],
) -> Shares {
    let mut out = Shares::default();
    let any = surface.as_any();
    let ruled = any.downcast_ref::<RuledSurface>().and_then(strip);
    let Some(patch) =
        (any.downcast_ref::<GeneralNurbsSurface>().map(|s| &s.nurbs)).or(ruled.as_ref())
    else {
        return out;
    };
    // An edge that stands off the patch is not the border the proof is of.
    if stands.values().any(|off| *off > tol::BAND) {
        return out;
    }
    let own: HashSet<u32> = stands.keys().copied().collect();
    for on in read.iter().filter(|o| o.side == f.side) {
        let beside = || Some(face_edges(model, on.id)?.iter().any(|e| own.contains(e)));
        if beside() != Some(true) {
            continue;
        }
        let Some(stand) = on.on.as_ref().and_then(|p| Stand::of(patch, p)) else {
            continue;
        };
        for other in near {
            if out.faces.contains(&other.id) {
                continue;
            }
            let Some(edges) = face_edges(model, other.id) else {
                continue;
            };
            // A flat face lies between its edges; any other in its box.
            let flat = matches!(other.on, Some(AnalyticSurface::Plane { .. }));
            let round = || {
                edges.iter().all(|&e| {
                    edge_curve(model, e).is_ok_and(|(c, range)| stand.hides_curve(c, range))
                })
            };
            if stand.hides_box(other.bbox) || flat && round() {
                out.faces.insert(other.id);
                out.edges.extend(edges);
            }
        }
    }
    out
}

/// Whether two opposite sides of the patch meet anywhere between their ends:
/// its parameters then draw one place twice. At their ends they meet where
/// the patch narrows to a corner, which is no such thing.
fn closes(sheet: &Sheet) -> bool {
    const TRIES: usize = 16;
    let d = sheet.domain();
    (1..TRIES).any(|k| {
        let along = |(lo, hi): (f64, f64)| lo + (hi - lo) * k as f64 / TRIES as f64;
        let (u, v) = (along(d.u), along(d.v));
        let met = |a: Vector2, b: Vector2| sheet.point(a).distance(&sheet.point(b)) <= CLEAR;
        // One that goes round is drawn round.
        met(Vector2::new(d.u.0, v), Vector2::new(d.u.1, v))
            || !sheet.goes_round() && met(Vector2::new(u, d.v.0), Vector2::new(u, d.v.1))
    })
}

/// Those of the read faces `thin`, by index in `read`, that no face of the
/// other operand comes near and that can be measured, as faces taken whole.
pub(crate) fn take_clear(
    model: &BRepModel,
    read: &[Beside],
    whole: &[WholeFace],
    thin: &[usize],
) -> Vec<WholeFace> {
    let taken: Vec<Beside> = whole
        .iter()
        .map(|f| Beside::new(f.side, f.id, f.bbox, None))
        .collect();
    let mut all = EMPTY;
    for f in read.iter().chain(&taken) {
        join(&mut all, f.bbox);
    }
    let mut told: HashMap<FaceId, HashMap<u32, f64>> = HashMap::new();
    thin.iter()
        .filter_map(|&i| read.get(i))
        .filter_map(|f| {
            let own = Beside::new(f.side, f.id, face_box(model, f.id)?, None);
            read.iter()
                .chain(&taken)
                .filter(|o| o.side != own.side)
                .all(|o| o.clear_of_face(model, own.id, &own.bbox, told.entry(o.id).or_default()))
                .then(|| measured(model, &own, all).ok())?
        })
        .collect()
}

/// Face `f` taken whole, measured about the middle of `all`, the box of every
/// face.
fn measured(model: &BRepModel, f: &Beside, all: Box3) -> Result<WholeFace, GeneralBooleanError> {
    let (about, size) = ((all.0 + all.1) * 0.5, all.0.distance(&all.1));
    let share = measure_face(f.id, model, about, size).map_err(|why| {
        GeneralBooleanError::UnmeasuredFace {
            face: f.id,
            why: format!("{why:?}"),
        }
    })?;
    Ok(WholeFace {
        side: f.side,
        id: f.id,
        loops: oriented_loops(model, f.id, &share)?,
        bbox: f.bbox,
        share,
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::curve::{Arc, Line, ParameterRange, Polyline};
    use crate::primitives::edge::{Edge, EdgeOrientation};

    /// An edge along x at height `h`, its far vertex `off` its curve's end.
    fn edge(m: &mut BRepModel, h: f64, off: Vector3, tolerance: f64, forward: bool) -> u32 {
        let (a, b) = (Point3::new(0.0, 0.0, h), Point3::new(10.0, 0.0, h));
        let curve = m.curves.add(Box::new(Line::new(a, b)));
        let end = b + off;
        let (s, e) = (
            m.vertices.add(a.x, a.y, a.z),
            m.vertices.add(end.x, end.y, end.z),
        );
        let ((s, e), run) = if forward {
            ((s, e), EdgeOrientation::Forward)
        } else {
            ((e, s), EdgeOrientation::Backward)
        };
        m.edges.add(Edge::new_with_tolerance(
            0,
            s,
            e,
            curve,
            run,
            ParameterRange::new(0.0, 1.0),
            tolerance,
        ))
    }

    fn floor() -> AnalyticSurface {
        AnalyticSurface::plane(Point3::ZERO, Vector3::Z).expect("plane")
    }

    /// An edge is clear with its curve and the way to both its vertices, or
    /// not at all.
    #[test]
    fn an_edge_is_clear_to_its_vertices() {
        let face = Against {
            on: floor(),
            bbox: (
                Point3::ZERO - Vector3::ONE * 1e3,
                Point3::ZERO + Vector3::ONE * 1e3,
            ),
            margin: CLEAR,
            left: Cell::new(standoff::WORK),
        };
        let mut m = BRepModel::new();
        for forward in [true, false] {
            for (h, down, clear) in [
                (1.0, 0.0, true),
                (1.0, 0.9, true),
                (1.0, 1.0, false),
                (1.0, 2.0, false),
                (0.0, 0.0, false),
                (0.0, -1.0, false),
            ] {
                let e = edge(&mut m, h, Vector3::Z * -down, 1e-6, forward);
                let ends = Ends::of(&m, e).expect("ends").ends;
                assert!(ends[0].0 == ends[0].1, "each end by its own vertex");
                let got = edge_clear(&m, e, &face);
                assert_eq!(got, clear, "height {h}, corner {down} below, {forward}");
            }
        }
        assert!(
            !edge_clear(&m, u32::MAX, &face),
            "an edge that is not there"
        );
    }

    /// What was proved of an edge by one margin says nothing of a wider one.
    #[test]
    fn an_edge_is_told_clear_by_its_own_margin() {
        let mut m = BRepModel::new();
        let e = edge(&mut m, 1.5 * CLEAR, Vector3::ZERO, 1e-6, true);
        let by = |times: f64| Against {
            on: floor(),
            bbox: (-Vector3::ONE * 1e3, Vector3::ONE * 1e3),
            margin: times * CLEAR,
            left: Cell::new(standoff::WORK),
        };
        let mut told = HashMap::new();
        assert!(told_clear(&m, e, &by(1.0), &mut told));
        assert!(!told_clear(&m, e, &by(2.0), &mut told));
        assert!(told_clear(&m, e, &by(1.0), &mut told));
    }

    /// An edge that bows off its face between its ends strays by that,
    /// whatever it declares; one whose curve has no proof has no bound.
    #[test]
    fn an_edge_strays_as_far_as_it_bows() {
        let on = floor();
        let mut m = BRepModel::new();
        let flat = edge(&mut m, 0.0, Vector3::ZERO, 1e-6, true);
        for sag in [1e-5_f64, 1e-3, 0.05] {
            let bowed = edge(&mut m, 0.0, Vector3::ZERO, 1e-6, true);
            // Ten long, up by `sag` at its middle.
            let r = (25.0 + sag * sag) / (2.0 * sag);
            let half = (5.0 / r).asin();
            let up = 0.5 * std::f64::consts::PI;
            let mut arc = Arc::new(
                Point3::new(5.0, 0.0, sag - r),
                -Vector3::Y,
                r,
                up + half,
                -2.0 * half,
            )
            .expect("arc");
            arc.x_axis = Vector3::X;
            let curve = m.edges.get(bowed).expect("edge").curve_id;
            *m.curves.get_mut(curve).expect("curve") = Box::new(arc);
            let ends = Ends::of(&m, bowed).expect("ends").ends;
            assert!(ends.iter().all(|(p, v)| p.distance(v) < 1e-8), "{ends:?}");
            let got = stray(&m, &[flat, bowed], &on).expect("bounded");
            assert!(sag <= got && got <= 1.51 * sag, "{sag:e}: {got:e}");
        }
        let broken = edge(&mut m, 0.0, Vector3::ZERO, 1e-6, true);
        let curve = m.edges.get(broken).expect("edge").curve_id;
        let ends = vec![Point3::ZERO, Point3::new(10.0, 0.0, 0.0)];
        *m.curves.get_mut(curve).expect("curve") = Box::new(Polyline::new(ends).expect("line"));
        assert_eq!(stray(&m, &[flat, broken], &on), None);
    }

    /// A face's edges stray by what they declare or by where their corners
    /// are, whichever is more, and by nothing within the band.
    #[test]
    fn edges_stray_by_the_most_of_either() {
        let on = floor();
        let mut m = BRepModel::new();
        for (tolerance, corner, want) in [
            (1e-6, 0.0, 0.0),
            (3e-4, 0.0, 3e-4),
            (1e-6, 2e-3, 2e-3),
            (3e-3, 2e-3, 3e-3),
            (1e-7, 5e-7, 0.0),
        ] {
            let quiet = edge(&mut m, 0.0, Vector3::ZERO, 1e-6, true);
            let e = edge(&mut m, 0.0, Vector3::Z * corner, tolerance, true);
            let got = stray(&m, &[quiet, e], &on).expect("bounded");
            assert!(
                (got - want).abs() < 1e-15,
                "{tolerance:e}, {corner:e}: {got:e}"
            );
        }
        let e = edge(&mut m, 0.0, Vector3::Z, 1e-6, true);
        assert!(declared(&m, &[e]).abs() < 1e-15);
        let e = edge(&mut m, 0.0, Vector3::Z, 3e-4, true);
        assert!((declared(&m, &[e]) - 3e-4).abs() < 1e-15);
    }
}

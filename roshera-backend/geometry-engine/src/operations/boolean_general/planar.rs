//! The general boolean for operands whose faces are planes, cylinders and
//! spheres: meet, split curves, split faces, classify and select, ending in
//! the kept faces the sewing stage joins into bodies.
//!
//! The stages, as springrep's `Work::finish` runs them:
//! 1. **Read.** Every face of both operands as its [`Domain`] (phase P3b),
//!    its surface and outward normal, and its loops of edges. A surface off
//!    the five, a torus face that winds round its axis with no meridian seam
//!    (no annulus chart of it is cut along a seam of its own), or an edge
//!    that is not a line, circle, ellipse or exact swept branch, is refused
//!    here with a type.
//! 2. **Meet.** Every operand vertex goes into one [`VertexPool`] at
//!    `LINEAR`. Every edge of one operand meets every face of the other near
//!    it: a straight edge crosses a plane in closed form, kept where the
//!    point is not outside the face; every other edge meets the face's
//!    surface by curve × surface (phase P3a); an edge lying in the face's
//!    surface meets its edges by curve × curve. Two planar faces whose
//!    vertices all lie within `LINEAR` of each other's plane are coplanar,
//!    and are never intersected.
//! 3. **Intersect.** Each pair of faces of the two operands whose boxes
//!    meet: two planes in the closed-form line built here, a plane against a
//!    cylinder or a sphere by the closed-form SSI of phase P2 (lines,
//!    circles, ellipses). Every other pair is refused with a type, and so is
//!    a contact where two faces touch at a point or along a curve inside
//!    both.
//! 4. **Split curves.** Every edge and every intersection curve cut at the
//!    pool's vertices into pieces (phase P3b `split_curves`); pieces that run
//!    together are one. A closed curve no vertex cuts gets a vertex of its
//!    own (springrep's), so every piece runs between vertices.
//! 5. **Split faces.** A piece of an intersection curve cuts a face of its
//!    pair where its middle is inside that face and not outside the other
//!    (springrep's `cut_inside_both`, `locate_piece`); a coplanar partner's
//!    boundary pieces inside the face cut it too. The face's boundary pieces
//!    and its cuts are arranged into regions in the face's chart
//!    ([`super::chart`], [`arrange`]).
//! 6. **Classify** each region In, Out or On the other operand: On by its
//!    probe point inside a coplanar partner (same or opposite normal), else by
//!    the side of a cut it is bounded by (springrep's `local_class`), else by
//!    ray parity on the exact faces ([`classify`]).
//! 7. **Select** by [`choose`], the one selection table.
//!
//! Ported from springrep `src/boolean/mod.rs` (`Work::finish`,
//! `boundary_trims`, `cut_trim`, `split_faces`, `cut_inside_both`,
//! `locate_piece`, `select`, `local_class`, `classify`, `Class`, `choose`)
//! (MIT OR Apache-2.0, Copyright (c) 2026 Springcraft, Inc.). See
//! `geometry-engine/NOTICE`.
//!
//! Departures: a straight edge crosses a plane in closed form, at a grazing
//! angle too (P3a's curve × surface reads a crossing below its touch angle
//! as a touch it may not polish onto the plane, and refuses it); working
//! faces draw their pieces in a chart with no seam and no pole instead of
//! springrep's parameter-plane images, so a pool vertex is one node of the
//! arrangement; pieces carry their closed-form curves and sampled shapes
//! ([`PieceShape`]), so nothing read from the model is borrowed past this
//! stage; plane × plane lines are built here in closed form; a piece within
//! `LINEAR` of a coplanar partner's boundary is read by the partner's domain
//! (its exact winding), not `exact_side`.

// Reason: faces, pieces, pool vertices and cuts are indexed by positions
// bounded by their own lengths, built together here.
#![allow(clippy::indexing_slicing)]

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use super::arrange::{self, Half, Region};
use super::cci::Near;
use super::chart::{self, Chart};
use super::classify::{self, RayFace, RaySurface};
use super::csi::{curve_surface, proved_curve_surface, CurveSurfaceMeet};
use super::domain::{Domain, Where};
use super::edge_curve::{EdgeCurve, Form};
use super::error::GeneralBooleanError;
use super::face_domain::face_domain;
use super::piece::{ChartGeo, PieceShape};
use super::pool::VertexPool;
use super::split::{split_curves, BaseCurve, Origin, Piece, Split};
use super::ssi::{self, BranchCurve, SurfaceIntersection};
use super::surface::{helicoid_form, AnalyticSurface, Frame};
use super::tol;
use super::whole::{self, Beside, Box3, Whole, WholeFace};
use crate::math::{BBox, Point3, Tolerance, Vector2, Vector3};
use crate::operations::BooleanOp;
use crate::primitives::curve::{Curve, Line};
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Surface;
use crate::primitives::topology_builder::BRepModel;

mod sheets;
use sheets::{Member, SheetFace};

type Result<T> = std::result::Result<T, GeneralBooleanError>;

/// The sine below which a cut's side of a face it crosses is not read.
/// Springrep's `LOCAL_SINE` is 1e-3; here a cut lies on both its surfaces to
/// [`super::swept::EXACT`], which turns their normals by that over the
/// radius, and two faces read as crossing do so at 6e-6 or more on a radius
/// of 5 mm. A rod 5e-8 past a wall comes out of it at 1.4e-4, by a sliver
/// thinner than the tolerance, which no ray from inside it can place.
const LOCAL_SINE: f64 = 1e-6;

/// The most interior points of a region a classification tries.
const PROBES: usize = 8;

/// Where a region of a face lies relative to the other operand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Class {
    In,
    Out,
    /// On a face of the other operand, with the same outward normal or the
    /// opposite one.
    On {
        same: bool,
    },
}

/// The selection table: whether `op` keeps a region of a face of operand
/// `side` (0 for the first) of class `class`, and whether it is turned
/// inside out. Area touching area goes the standard way: a union keeps one
/// copy of coincident faces that face one way and fuses those that face
/// each other; an intersection keeps one copy of the first and drops the
/// second (no volume, so an intersection that is only such a contact is
/// empty); a difference keeps the minuend's face where the tool only rests
/// against it.
pub(crate) fn choose(op: BooleanOp, side: usize, class: Class) -> Option<bool> {
    let a = side == 0;
    match (op, class) {
        (BooleanOp::Union, Class::Out) | (BooleanOp::Intersection, Class::In) => Some(false),
        (BooleanOp::Union | BooleanOp::Intersection, Class::On { same: true }) if a => Some(false),
        (BooleanOp::Difference, Class::Out) if a => Some(false),
        (BooleanOp::Difference, Class::On { same: false }) if a => Some(false),
        (BooleanOp::Difference, Class::In) if !a => Some(true),
        _ => None,
    }
}

/// A face of either operand.
pub(crate) struct OpFace<'m> {
    pub side: usize,
    pub id: FaceId,
    pub dom: Domain<'m>,
    /// Its surface.
    pub surface: AnalyticSurface,
    /// Its surface as the model holds it, which ends where the model's does.
    limited: &'m dyn Surface,
    /// A point of its plane (a curved face: its surface's frame origin).
    pub origin: Point3,
    /// Its outward unit normal (planes only).
    pub normal: Vector3,
    /// The plane's frame seen from outside: `e1 × e2 = normal`.
    pub e1: Vector3,
    pub e2: Vector3,
    /// Its loops as `(edge, runs from the edge's start vertex)`.
    pub loops: Vec<Vec<(u32, bool)>>,
    pub bbox: (Point3, Point3),
    /// The chart its arrangement is traced in.
    pub chart: Chart,
    /// Whether its chart's unbounded region is part of it (a sphere's chart
    /// whose pole lies inside the face).
    pub unbounded: bool,
}

impl OpFace<'_> {
    fn is_plane(&self) -> bool {
        matches!(self.surface, AnalyticSurface::Plane { .. })
    }

    /// Whether the face's own curves hold the point `p` of its surface.
    fn holds(&self, p: Point3) -> bool {
        let uv = self.dom.surface.project(p);
        self.dom.inside_image(uv).is_some()
    }

    /// The outward unit normal at the face's point `p`.
    fn outward_at(&self, p: Point3) -> Vector3 {
        if self.is_plane() {
            return self.normal;
        }
        let n = self.surface.normal_near(p).unwrap_or(Vector3::ZERO);
        if self.dom.reversed {
            -n
        } else {
            n
        }
    }
}

/// An edge of an operand, read once.
struct OpEdge<'m> {
    curve: &'m dyn Curve,
    range: (f64, f64),
    /// The pool vertices at the curve's start and end of the range.
    ends: (usize, usize),
    /// Whether the curve runs from the edge's start vertex.
    forward: bool,
    /// Whether it is straight.
    straight: bool,
    /// Whether it is a spline that is no chain of conic arcs: cut only where
    /// every meeting with a face is proved.
    freeform: bool,
    bbox: (Point3, Point3),
    base: usize,
    /// The pool vertices at the curve's start and end of the range, as the
    /// split reads them: `ends`, except on a closed edge whose curve starts
    /// away from its vertex (a torus primitive's seams), where both are the
    /// curve's own start, so the split cuts the curve at the vertex.
    curve_ends: (usize, usize),
    /// Where the curve starts and ends, at an end off its vertex and clear of
    /// the other operand: the edge is cut on its curve, and what is left of
    /// it there keeps the curve and the gap.
    loose: [Option<Point3>; 2],
    /// The tolerance the model declares for it.
    tol: f64,
}

/// An edge of an operand no cut comes near, kept as it is.
struct KeptEdge<'m> {
    curve: &'m dyn Curve,
    range: (f64, f64),
    /// The pool vertices at the curve's start and end of the range.
    ends: (usize, usize),
    /// Whether the curve runs from the edge's start vertex.
    forward: bool,
    /// Its one piece.
    piece: usize,
    /// The tolerance the model declares for it.
    tol: f64,
}

/// Where an edge that stands off its own faces, by up to what it declares,
/// meets a face of the other operand.
struct Strayed {
    at: Point3,
    /// Its side and the edge.
    edge: (usize, u32),
    face: Member,
    declared: f64,
}

/// How many times farther than square to a face a cut along it may lie from
/// such a point: not told past a slant of some six degrees.
const STEEPEST: f64 = 10.0;

/// What one operand face gave a face of the result: all of the result face,
/// or the part of it that came from there where faces of several operand
/// faces were merged into one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Part {
    /// The operand face: its side and its id.
    pub from: (usize, FaceId),
    /// Whether the boolean cut it.
    pub cut: bool,
    /// The mean of its outer loop's edge ends.
    pub centre: Point3,
    /// Its area (measured only where parts are merged and must be compared).
    pub area: f64,
}

/// A face of the result before sewing: a region of an operand face, turned
/// inside out where the table says.
#[derive(Clone, Debug)]
pub(crate) struct KeptFace {
    /// Its operand face's surface.
    pub surface: AnalyticSurface,
    /// The chart its loops keep the material on their left in.
    pub chart: Chart,
    /// A point of its plane (planes only).
    pub origin: Point3,
    /// Its outward unit normal (planes only).
    pub normal: Vector3,
    pub e1: Vector3,
    pub e2: Vector3,
    /// Its loops, outer first, keeping the material on their left seen from
    /// outside.
    pub loops: Vec<Vec<Half>>,
    /// The operand face it was cut from.
    pub from: (usize, FaceId),
    /// Whether it was turned inside out.
    pub flipped: bool,
    /// Whether its outward normal is against its surface's natural one.
    pub reversed: bool,
    /// A point inside it.
    pub inside: Point3,
    /// Whether it is its chart's unbounded region (its loops all holes).
    pub unbounded: bool,
    /// The operand faces it came from, which its persistent id is derived
    /// from.
    pub parts: Vec<Part>,
    /// Set on an operand face taken whole ([`super::whole`]): its share of
    /// the volume. Its surface is the operand's own; `surface`, `chart` and
    /// the plane's frame above say nothing of it.
    pub whole: Option<Whole>,
}

/// The mean of the ends of the first (outer) loop's edges, `at` giving a pool
/// vertex's point.
pub(crate) fn loop_centre(loops: &[Vec<Half>], at: impl Fn(usize) -> Point3) -> Point3 {
    let Some(outer) = loops.first().filter(|l| !l.is_empty()) else {
        return Point3::ZERO;
    };
    let sum = outer
        .iter()
        .fold(Vector3::ZERO, |s, h| s + at(h.from) + at(h.to));
    sum * (0.5 / outer.len() as f64)
}

impl KeptFace {
    /// Turns the face inside out.
    pub(crate) fn flip(&mut self) {
        self.normal = -self.normal;
        self.e2 = self.normal.cross(&self.e1);
        self.chart = self.chart.mirrored();
        self.flipped = !self.flipped;
        self.reversed = !self.reversed;
        self.whole = self.whole.take().map(Whole::turned);
        for l in &mut self.loops {
            l.reverse();
            for h in l.iter_mut() {
                *h = h.reversed();
            }
        }
    }

    /// `p` in the face's chart.
    pub(crate) fn uv(&self, p: Point3) -> Vector2 {
        self.chart.map(p)
    }

    /// Whether it is planar.
    pub(crate) fn is_plane(&self) -> bool {
        self.whole.is_none() && matches!(self.surface, AnalyticSurface::Plane { .. })
    }

    /// The outward unit normal at its point `p`.
    pub(crate) fn outward_at(&self, p: Point3) -> Vector3 {
        if self.is_plane() {
            return self.normal;
        }
        let n = self.surface.normal_near(p).unwrap_or(Vector3::ZERO);
        if self.reversed {
            -n
        } else {
            n
        }
    }
}

/// What the read-and-compute pass hands the sewing stage: the pool's points,
/// each piece's end vertices and shape, and the kept faces.
pub(crate) struct Selected {
    pub points: Vec<Point3>,
    pub pieces: Vec<(usize, usize)>,
    pub shapes: Vec<PieceShape>,
    pub faces: Vec<KeptFace>,
}

/// One region's account, for the tests of the arrangement's contract.
#[derive(Clone, Debug)]
pub(crate) struct FaceSplit {
    pub side: usize,
    pub face: FaceId,
    /// The face's own area (in its chart: true area on a plane).
    pub area: f64,
    /// Each region's loops as polygons in the face's chart, outer first.
    pub regions: Vec<Vec<Vec<Vector2>>>,
    /// Each region's loops as `(piece, from, to)`.
    pub halves: Vec<Vec<Vec<(usize, usize, usize)>>>,
    /// The face's boundary pieces, each once.
    pub boundary: Vec<usize>,
    /// The face's cuts, each once.
    pub cuts: Vec<usize>,
    /// Each region's class.
    pub classes: Vec<Class>,
    /// Each region's interior point with the face's outward normal there,
    /// where the region was classified at it (`None` for a plane face apart
    /// from the other operand, read whole without a point of its own).
    pub insides: Vec<Option<(Point3, Vector3)>>,
}

fn grow(bb: &mut (Point3, Point3), p: Point3) {
    bb.0 = bb.0.min(&p);
    bb.1 = bb.1.max(&p);
}

fn padded(bb: (Point3, Point3), pad: f64) -> (Point3, Point3) {
    let v = Vector3::new(pad, pad, pad);
    (bb.0 - v, bb.1 + v)
}

fn overlap(a: &(Point3, Point3), b: &(Point3, Point3)) -> bool {
    a.0.x <= b.1.x
        && b.0.x <= a.1.x
        && a.0.y <= b.1.y
        && b.0.y <= a.1.y
        && a.0.z <= b.1.z
        && b.0.z <= a.1.z
}

/// A gap at or below this, in mm, is a tangency built exactly and rounded:
/// placing an exactly tangent pair by a rotation leaves gaps of a few
/// `f64::EPSILON` times its coordinates, a thousand times below this for
/// parts up to a metre, and this stands a thousand times below
/// [`tol::LINEAR`].
const TANGENT_EXACT: f64 = 1e-3 * tol::LINEAR;

/// Where the plane of one of `x`, `y` comes within [`tol::BAND`] of
/// touching the cylinder or sphere of the other, at a point or along a line
/// that both faces reach. `None` where they stand further apart, or cross
/// deeper, or come near only outside the faces.
///
/// A gap within [`TANGENT_EXACT`] is a touch, which cuts nothing. Past it,
/// a plane that cuts the curved face does so in curves `sqrt(2·gap·radius)`
/// to either side of the line or point of nearest approach: a gap of 1e-7
/// parts them by a thousandth of a millimetre and more, which the model
/// holds. Either way the result is checked before it is returned.
fn tangent_gap(x: &OpFace<'_>, y: &OpFace<'_>) -> bool {
    let (plane, curved) = if x.is_plane() { (x, y) } else { (y, x) };
    let AnalyticSurface::Plane { frame: pf } = plane.surface else {
        return false;
    };
    let n = pf.z;
    let (pb, cb) = (
        padded(plane.bbox, tol::BAND),
        padded(curved.bbox, tol::BAND),
    );
    let (centre, radius, axis) = match curved.surface {
        // Only a cylinder whose axis runs along the plane touches it along
        // a line; one tilted by more than the angular tolerance crosses it
        // in an ellipse or misses it.
        AnalyticSurface::Cylinder { frame, radius } if n.dot(&frame.z).abs() <= tol::ANGULAR => {
            (frame.origin, radius, Some(frame.z))
        }
        AnalyticSurface::Sphere { frame, radius } => (frame.origin, radius, None),
        _ => return false,
    };
    let d = n.dot(&(centre - pf.origin));
    let foot = centre - n * d;
    let gap = d.abs() - radius;
    if !tol::within(gap.abs(), tol::BAND, foot) {
        return false;
    }
    match axis {
        Some(dir) => line_meets_both(foot, dir, &pb, &cb),
        None => overlap(&(foot, foot), &pb) && overlap(&(foot, foot), &cb),
    }
}

/// Where two curved faces (cylinders and spheres) would touch: the signed
/// gap between their surfaces there (negative where they cross), and the
/// point or line of nearest approach.
struct CurvedNear {
    gap: f64,
    /// A point of the contact.
    foot: Point3,
    /// The contact's direction where it is a line; `None` for a point.
    axis: Option<Vector3>,
    /// Whether the contact is a circle about an axis (a sphere on a
    /// cylinder's axis): reached wherever the faces' boxes meet.
    circle: bool,
    /// Whether the surfaces stand each outside the other here, their nearest
    /// approach over all their extent: where such a gap is positive they meet
    /// nowhere. (Of a surface inside the other a gap of either sign can leave
    /// the two crossing: a rod through a wider rod's skin crosses it in two
    /// loops with a narrow neck between them.)
    outside: bool,
}

/// What a pair of curved faces' nearest approach says of their intersection
/// ([`Work::curved_contact`]).
#[derive(Clone, Copy, Debug, Default)]
struct CurvedContact {
    /// They touch, or pass within the band: the result is a contact's.
    touch: bool,
    /// They are not to be intersected: they stand clear of each other by a
    /// hair, or are taken as touching.
    apart: bool,
    /// The overlap taken as a contact, and where ([`TAKEN_AS_TOUCH`]).
    taken: Option<(f64, Point3)>,
}

/// Two curved faces, each outside the other, that overlap at a point by no
/// more than this are taken as touching there: the lens they share is thinner
/// than the distance within which two points are one ([`tol::LINEAR`]), so it
/// has no two sides to bound it. The result records it
/// ([`Work::taken_as_contact`]).
const TAKEN_AS_TOUCH: f64 = tol::LINEAR;

/// How far apart two surfaces of one kind lie from being the same surface:
/// the largest of their radii's difference and their axes' or centres'
/// offsets over `reach` (two cones: their apexes' distance and their axes'
/// and half angles' differences over `reach`); `None` for surfaces of
/// different kinds, planes, and cones opening opposite ways.
fn surface_offset(x: &AnalyticSurface, y: &AnalyticSurface, reach: f64) -> Option<f64> {
    use AnalyticSurface as A;
    match (x, y) {
        (
            A::Cylinder {
                frame: fa,
                radius: ra,
            },
            A::Cylinder {
                frame: fb,
                radius: rb,
            },
        ) => {
            let off = |p: Point3| {
                let w = p - fa.origin;
                (w - fa.z * w.dot(&fa.z)).magnitude()
            };
            let far = off(fb.origin + fb.z * reach).max(off(fb.origin - fb.z * reach));
            Some((ra - rb).abs().max(off(fb.origin)).max(far))
        }
        (
            A::Sphere {
                frame: fa,
                radius: ra,
            },
            A::Sphere {
                frame: fb,
                radius: rb,
            },
        ) => Some((ra - rb).abs().max(fa.origin.distance(&fb.origin))),
        // Two cones opening one way: their apexes' distance, and how far
        // apart their rulings run over `reach` for the angle between their
        // axes and between their half angles. Opening opposite ways they
        // are two nappes, never one surface.
        (
            A::Cone {
                frame: fa,
                half_angle: pa,
            },
            A::Cone {
                frame: fb,
                half_angle: pb,
            },
        ) => {
            if fa.z.dot(&fb.z) <= 0.0 {
                return None;
            }
            let axes = fa.z.cross(&fb.z).magnitude().asin();
            Some(
                fa.origin
                    .distance(&fb.origin)
                    .max((axes + (pa - pb).abs()) * reach),
            )
        }
        // Two tori: their centres' distance, their radii's differences, and
        // how far apart their axes turn the farthest point of the tube (a
        // torus is its own image with its axis reversed).
        (
            A::Torus {
                frame: fa,
                major: ra,
                minor: sa,
            },
            A::Torus {
                frame: fb,
                major: rb,
                minor: sb,
            },
        ) => {
            let axes = fa.z.cross(&fb.z).magnitude();
            Some(
                fa.origin
                    .distance(&fb.origin)
                    .max((ra - rb).abs())
                    .max((sa - sb).abs())
                    .max(axes * (ra + sa).max(rb + sb)),
            )
        }
        (
            A::Revolved {
                frame: fa,
                meridian: ma,
            },
            A::Revolved {
                frame: fb,
                meridian: mb,
            },
        ) => super::revolved::offset((fa, ma), (fb, mb), reach),
        (A::Helicoid { .. }, A::Helicoid { .. }) => ssi::threads::offset(x, y, reach),
        _ => None,
    }
}

/// Coaxial cylinders whose radii differ by more than [`tol::BAND`] and at
/// most this fraction of the smaller radius leave sleeves the result is
/// certified for ([`thin_sleeve`]). A sleeve 1e-4 of its radius thick
/// certifies and measures exactly; one 1e-6 thick does not certify (the
/// certificate's mesh leaves its rims open), and without the check it was
/// returned not watertight, measured from the mesh a third short
/// (`tests/boolean_general_curved_pairs.rs::a_thin_coaxial_sleeve_keeps_its_volume`).
const THIN_SLEEVE: f64 = 1e-3;

/// Whether `x` and `y` are coaxial cylinders (axes within
/// [`TANGENT_EXACT`] over `reach`) whose radii differ by more than
/// [`tol::BAND`] and at most [`THIN_SLEEVE`] of the smaller.
fn thin_sleeve(x: &AnalyticSurface, y: &AnalyticSurface, reach: f64) -> bool {
    let (
        AnalyticSurface::Cylinder {
            frame: fa,
            radius: ra,
        },
        AnalyticSurface::Cylinder {
            frame: fb,
            radius: rb,
        },
    ) = (*x, *y)
    else {
        return false;
    };
    let off = |p: Point3| {
        let w = p - fa.origin;
        (w - fa.z * w.dot(&fa.z)).magnitude()
    };
    let axis = off(fb.origin)
        .max(off(fb.origin + fb.z * reach))
        .max(off(fb.origin - fb.z * reach));
    let dr = (ra - rb).abs();
    tol::within(axis, TANGENT_EXACT, fa.origin) && dr > tol::BAND && dr <= THIN_SLEEVE * ra.min(rb)
}

/// Where the cylinders and spheres of faces `x` and `y` come nearest to
/// touching, each as a [`CurvedNear`]: spheres outside or inside each other,
/// cylinders side by side or one inside the other, crossing cylinders
/// outside or inside each other, a sphere outside or inside a cylinder or
/// round its far side, and a sphere on a cylinder's axis along a circle.
/// Two surfaces that are nearly one ([`surface_offset`]) and equal crossing
/// cylinders (whose node degeneracy [`near_steinmetz`] reads) are read
/// elsewhere.
fn curved_near(x: &OpFace<'_>, y: &OpFace<'_>) -> Vec<CurvedNear> {
    use AnalyticSurface as A;
    let point = |gap: f64, foot: Point3| CurvedNear {
        gap,
        foot,
        axis: None,
        circle: false,
        outside: false,
    };
    let outside = |gap: f64, foot: Point3| CurvedNear {
        outside: true,
        ..point(gap, foot)
    };
    let mut out = Vec::new();
    match (&x.surface, &y.surface) {
        (
            A::Sphere {
                frame: fa,
                radius: ra,
            },
            A::Sphere {
                frame: fb,
                radius: rb,
            },
        ) => {
            let Some(u) = super::surface::unit(fb.origin - fa.origin) else {
                return out;
            };
            let d = fa.origin.distance(&fb.origin);
            out.push(outside(d - ra - rb, fa.origin + u * *ra));
            let inner = if ra >= rb {
                fa.origin + u * *ra
            } else {
                fa.origin - u * *ra
            };
            out.push(point((ra - rb).abs() - d, inner));
        }
        (
            A::Cylinder {
                frame: fa,
                radius: ra,
            },
            A::Cylinder {
                frame: fb,
                radius: rb,
            },
        ) => {
            let w = fb.origin - fa.origin;
            if fa.z.cross(&fb.z).magnitude() <= tol::ANGULAR {
                let off = w - fa.z * w.dot(&fa.z);
                let Some(u) = super::surface::unit(off) else {
                    return out;
                };
                let d = off.magnitude();
                for (gap, foot, outside) in [
                    (d - ra - rb, fa.origin + u * *ra, true),
                    (
                        (ra - rb).abs() - d,
                        if ra >= rb {
                            fa.origin + u * *ra
                        } else {
                            fa.origin - u * *ra
                        },
                        false,
                    ),
                ] {
                    out.push(CurvedNear {
                        gap,
                        foot,
                        axis: Some(fa.z),
                        circle: false,
                        outside,
                    });
                }
            } else {
                let Some(nh) = super::surface::unit(fa.z.cross(&fb.z)) else {
                    return out;
                };
                // The common perpendicular, from `p` on a's axis to `q` on
                // b's.
                let c = fa.z.dot(&fb.z);
                let den = 1.0 - c * c;
                let (dd, e) = (fa.z.dot(&-w), fb.z.dot(&-w));
                let s = (c * e - dd) / den;
                let p = fa.origin + fa.z * s;
                let sd = nh.dot(&w);
                let (n, d) = if sd >= 0.0 { (nh, sd) } else { (-nh, -sd) };
                out.push(outside(d - ra - rb, p + n * *ra));
                // One inside the other, touching from within; equal radii are
                // the node degeneracy, read by `near_steinmetz`.
                if (ra - rb).abs() > tol::BAND {
                    let foot = if ra >= rb { p + n * *ra } else { p - n * *ra };
                    out.push(point((ra - rb).abs() - d, foot));
                }
            }
        }
        (
            A::Cylinder { frame, radius: rc },
            A::Sphere {
                frame: fs,
                radius: rs,
            },
        )
        | (
            A::Sphere {
                frame: fs,
                radius: rs,
            },
            A::Cylinder { frame, radius: rc },
        ) => {
            let w = fs.origin - frame.origin;
            let axial = frame.origin + frame.z * w.dot(&frame.z);
            let radial = fs.origin - axial;
            let delta = radial.magnitude();
            match super::surface::unit(radial) {
                Some(n) if delta > tol::BAND => {
                    out.push(outside(delta - rc - rs, axial + n * *rc));
                    out.push(point(rc - delta - rs, axial + n * *rc));
                    out.push(point(rs - delta - rc, axial - n * *rc));
                }
                _ => out.push(CurvedNear {
                    gap: rs - rc,
                    foot: axial,
                    axis: None,
                    circle: true,
                    outside: false,
                }),
            }
        }
        (
            cone @ A::Cone { frame, .. },
            A::Sphere {
                frame: fs,
                radius: rs,
            },
        )
        | (
            A::Sphere {
                frame: fs,
                radius: rs,
            },
            cone @ A::Cone { frame, .. },
        ) => {
            // The ball against the cone's nearest point: a circle where its
            // centre lies on the axis, else a point; and against the apex,
            // where a ball through it meets the cone there alone or crosses it
            // through its singular point.
            let w = fs.origin - frame.origin;
            let off_axis = (w - frame.z * w.dot(&frame.z)).magnitude();
            let foot = cone.foot(fs.origin);
            if foot.distance(&frame.origin) > tol::BAND {
                out.push(CurvedNear {
                    gap: cone.distance(fs.origin) - rs,
                    foot,
                    axis: None,
                    circle: off_axis <= tol::BAND,
                    outside: false,
                });
            }
            out.push(point(w.magnitude() - rs, frame.origin));
        }
        _ => {}
    }
    out
}

/// Whether faces `x` and `y` lie on cylinders that cross as equal cylinders
/// whose axes meet, or a hair off it: their radii's difference and their
/// axes' distance both within [`tol::BAND`].
fn near_steinmetz(x: &OpFace<'_>, y: &OpFace<'_>) -> bool {
    let (
        AnalyticSurface::Cylinder {
            frame: fa,
            radius: ra,
        },
        AnalyticSurface::Cylinder {
            frame: fb,
            radius: rb,
        },
    ) = (x.surface, y.surface)
    else {
        return false;
    };
    let Some(nh) = super::surface::unit(fa.z.cross(&fb.z)) else {
        return false;
    };
    let d = nh.dot(&(fb.origin - fa.origin)).abs();
    let dr = (ra - rb).abs();
    dr <= tol::BAND && d <= tol::BAND
}

/// How far the centre of a sphere of faces `x`, `y` lies off the axis of
/// the other's cylinder, where it lies within [`tol::LINEAR`] of it: the
/// SSI then reads the pair as coaxial and its circles lie that far off the
/// surfaces. `None` for other pairs or a centre farther off.
fn axis_offset(x: &OpFace<'_>, y: &OpFace<'_>) -> Option<(f64, Point3)> {
    use AnalyticSurface as A;
    let off = |frame: &super::surface::Frame, p: Point3| {
        let w = p - frame.origin;
        (w - frame.z * w.dot(&frame.z)).magnitude()
    };
    match (&x.surface, &y.surface) {
        (A::Cylinder { frame, .. } | A::Cone { frame, .. }, A::Sphere { frame: fs, .. })
        | (A::Sphere { frame: fs, .. }, A::Cylinder { frame, .. } | A::Cone { frame, .. }) => {
            let delta = off(frame, fs.origin);
            (delta <= tol::LINEAR).then_some((delta, fs.origin))
        }
        // A cone with a cylinder or a cone whose axes lie within the
        // tolerance of one line: the SSI takes them as coaxial, its circles
        // about the first axis; the offset is the second axis's farthest
        // over the faces' reach.
        (A::Cone { frame: fa, .. }, A::Cylinder { frame: fb, .. } | A::Cone { frame: fb, .. })
        | (A::Cylinder { frame: fa, .. }, A::Cone { frame: fb, .. }) => {
            if fa.z.cross(&fb.z).magnitude() > tol::ANGULAR {
                return None;
            }
            let reach = x.bbox.0.distance(&x.bbox.1) + y.bbox.0.distance(&y.bbox.1);
            let delta = off(fa, fb.origin)
                .max(off(fa, fb.origin + fb.z * reach))
                .max(off(fa, fb.origin - fb.z * reach));
            (delta <= tol::LINEAR).then_some((delta, fb.origin))
        }
        _ => None,
    }
}

/// A plane whose normal stands within this of square to a cone's ruling
/// (the sine of the angle between the plane and the ruling) and that comes
/// within [`tol::BAND`] of it where both faces reach is refused, unless it
/// touches it exactly ([`Work::plane_cone_contact`]). Not measured against
/// the suite yet: chosen a ten-thousandth, so a plane crossing a ruling at a
/// smaller angle (a section a long sliver along it) is refused rather than
/// answered.
const NEAR_RULING: f64 = 1e-4;

/// The parameters along the line `p + t·dir` where it lies in both boxes at
/// once; `None` where it misses either.
fn line_span(
    p: Point3,
    dir: Vector3,
    a: &(Point3, Point3),
    b: &(Point3, Point3),
) -> Option<(f64, f64)> {
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    for bb in [a, b] {
        for (o, d, min, max) in [
            (p.x, dir.x, bb.0.x, bb.1.x),
            (p.y, dir.y, bb.0.y, bb.1.y),
            (p.z, dir.z, bb.0.z, bb.1.z),
        ] {
            if d.abs() <= f64::EPSILON {
                if o < min || o > max {
                    return None;
                }
                continue;
            }
            let (t0, t1) = ((min - o) / d, (max - o) / d);
            lo = lo.max(t0.min(t1));
            hi = hi.min(t0.max(t1));
        }
    }
    (lo <= hi).then_some((lo, hi))
}

/// Whether the line through `p` along `dir` passes through both boxes at
/// once.
fn line_meets_both(p: Point3, dir: Vector3, a: &(Point3, Point3), b: &(Point3, Point3)) -> bool {
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    for bb in [a, b] {
        for (o, d, min, max) in [
            (p.x, dir.x, bb.0.x, bb.1.x),
            (p.y, dir.y, bb.0.y, bb.1.y),
            (p.z, dir.z, bb.0.z, bb.1.z),
        ] {
            if d.abs() <= f64::EPSILON {
                if o < min || o > max {
                    return false;
                }
                continue;
            }
            let (t0, t1) = ((min - o) / d, (max - o) / d);
            lo = lo.max(t0.min(t1));
            hi = hi.min(t0.max(t1));
        }
    }
    lo <= hi
}

const EMPTY_BOX: (Point3, Point3) = (
    Vector3 {
        x: f64::INFINITY,
        y: f64::INFINITY,
        z: f64::INFINITY,
    },
    Vector3 {
        x: f64::NEG_INFINITY,
        y: f64::NEG_INFINITY,
        z: f64::NEG_INFINITY,
    },
);

/// The faces of solid `solid`: its outer shell's, its peers' and its voids'.
pub(crate) fn solid_faces(model: &BRepModel, solid: SolidId) -> Result<Vec<FaceId>> {
    let s = model
        .solids
        .get(solid)
        .ok_or(GeneralBooleanError::Missing("operand solid"))?;
    let mut out = Vec::new();
    for &sh in std::iter::once(&s.outer_shell)
        .chain(s.peer_shells.iter())
        .chain(s.inner_shells.iter())
    {
        let shell = model
            .shells
            .get(sh)
            .ok_or(GeneralBooleanError::Missing("shell"))?;
        out.extend(shell.faces.iter().copied());
    }
    Ok(out)
}

/// An intersection curve between two faces.
struct Branch {
    curve: BranchCurve,
    range: (f64, f64),
    closed: bool,
}

/// The whole read-and-compute pass.
pub(crate) struct Work<'m> {
    /// The operands.
    solids: [SolidId; 2],
    pub faces: Vec<OpFace<'m>>,
    edges: [BTreeMap<u32, OpEdge<'m>>; 2],
    /// The operand faces no cut comes near that the pipeline cannot read.
    whole: Vec<WholeFace>,
    /// The freeform faces something cuts.
    sheets: Vec<SheetFace>,
    /// The edges of the faces taken whole, and others it cannot read that no cut comes near.
    kept: [BTreeMap<u32, KeptEdge<'m>>; 2],
    pub pool: VertexPool,
    /// The vertices some edge ends off, clear of the other operand.
    loose: BTreeSet<usize>,
    /// Where an edge that stands off its own faces meets a face of the other
    /// operand.
    strayed: Vec<Strayed>,
    coplanar: Vec<Vec<usize>>,
    pub split: Split,
    /// The intersection curves, by `Origin::Branch` index.
    branches: Vec<Branch>,
    /// Each intersection curve's face pair, by `Origin::Branch` index.
    cut_pairs: Vec<(Member, Member)>,
    /// Each piece's shape.
    shapes: Vec<PieceShape>,
    /// Each face's boundary loops as half-edges.
    boundary: Vec<Vec<Vec<Half>>>,
    /// Each face's cuts.
    cuts: Vec<BTreeSet<usize>>,
    /// The size the operands span.
    scale: f64,
    /// Whether a plane touches a cylinder or a sphere (stage 3): a contact
    /// that cuts nothing, so the result is checked before it is returned.
    tangent: bool,
    /// Whether two curved faces cut each other (stage 3): their pieces meet
    /// at small angles and close to one another more often than a plane's,
    /// so the result is checked before it is returned too.
    curved: bool,
    /// Whether two coaxial cylinders' radii differ by a hair
    /// ([`thin_sleeve`]): a sleeve between them may be thinner than the
    /// certificate's mesh resolves, so the result is checked as well.
    thin: bool,
    /// Every overlap of two curved faces taken as a contact: how deep, and
    /// where ([`TAKEN_AS_TOUCH`]).
    taken: Vec<(f64, Point3)>,
}

impl<'m> Work<'m> {
    /// Stages 1 to 5's inputs: the boundary and cuts of every face.
    pub(crate) fn new(model: &'m BRepModel, a: SolidId, b: SolidId) -> Result<Work<'m>> {
        let mut t = std::time::Instant::now();
        let mut faces: Vec<OpFace<'m>> = Vec::new();
        let mut refused = Vec::new();
        for (side, solid) in [a, b].into_iter().enumerate() {
            for fid in solid_faces(model, solid)? {
                match read_face(model, side, solid, fid) {
                    Ok(f) => faces.push(f),
                    Err(why) => refused.push((side, fid, why)),
                }
            }
        }
        let mut beside: Vec<Beside> = faces
            .iter()
            .map(|f| Beside::new(f.side, f.id, f.bbox, Some(f.surface)))
            .collect();
        let (mut whole, sheets) = if refused.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            let taken = whole::take(model, &beside, refused)?;
            (taken.whole, taken.sheets)
        };
        let sheets: Vec<SheetFace> = sheets.into_iter().map(SheetFace::new).collect();
        beside.extend(
            sheets
                .iter()
                .map(|f| Beside::new(f.side(), f.id(), f.bbox(), None)),
        );
        // A face its drawing cannot hold is taken whole too, where nothing
        // cuts it; where something may, it is drawn, and the sewing refuses
        // it if it comes out the wrong way round.
        let thin: Vec<usize> = (0..faces.len())
            .filter(|&i| super::thin::too_thin(model, &faces[i].loops, &faces[i].chart))
            .collect();
        if !thin.is_empty() {
            let clear = whole::take_clear(model, &beside, &whole, &thin);
            let gone: BTreeSet<(usize, FaceId)> = clear.iter().map(|f| (f.side, f.id)).collect();
            faces.retain(|f| !gone.contains(&(f.side, f.id)));
            beside.retain(|b| !gone.contains(&(b.side, b.id)));
            whole.extend(clear);
        }
        beside.extend(
            whole
                .iter()
                .map(|f| Beside::new(f.side, f.id, f.bbox, None)),
        );
        // Whether what `bb` holds of operand `side` is clear of every face of
        // the other, so that nothing cuts it.
        let apart = |side: usize, bb: Box3| {
            beside
                .iter()
                .all(|other| other.side == side || other.clear_of_box(model, &bb))
        };
        let edge_apart = |side: usize, eid: u32| {
            whole::edge_box(model, eid).is_some_and(|bb| {
                beside
                    .iter()
                    .all(|other| other.side == side || other.clear_of_edge(model, eid, &bb))
            })
        };
        for f in &faces {
            for j in &f.dom.joints {
                let bb = (j.ends[0].min(&j.ends[1]), j.ends[0].max(&j.ends[1]));
                if !apart(f.side, padded(bb, j.gap)) {
                    return Err(j.refusal().into());
                }
            }
        }
        let mut pool = VertexPool::new(tol::LINEAR)?;
        let mut edges: [BTreeMap<u32, OpEdge<'m>>; 2] = [BTreeMap::new(), BTreeMap::new()];
        let mut kept: [BTreeMap<u32, KeptEdge<'m>>; 2] = [BTreeMap::new(), BTreeMap::new()];
        let mut loose: BTreeSet<usize> = BTreeSet::new();
        for f in &whole {
            for &(eid, _) in f.loops.iter().flatten() {
                if let Entry::Vacant(slot) = kept[f.side].entry(eid) {
                    slot.insert(keep_edge(model, eid, &mut pool)?);
                }
            }
        }
        let read = faces.iter().map(|f| (f.side, &f.loops));
        for (side, loops) in read.chain(sheets.iter().map(|f| (f.side(), &f.of.face.loops))) {
            for &(eid, _) in loops.iter().flatten() {
                if edges[side].contains_key(&eid) || kept[side].contains_key(&eid) {
                    continue;
                }
                // Where the edge ends off its vertices, clear of the other
                // operand: it is not drawn again to them.
                let ends = whole::loose_ends(model, eid).map(|end| {
                    end.filter(|(p, v)| {
                        let bb = padded((p.min(v), p.max(v)), tol::LINEAR);
                        apart(side, bb)
                    })
                });
                for (_, v) in ends.iter().flatten() {
                    loose.insert(pool.vertex(*v)?);
                }
                // A closed edge that passes its vertex by is cut where it passes
                // nearest, and the vertex holds that point.
                if let Some((on, v)) = whole::loose_closure(model, eid) {
                    if apart(side, padded((on.min(&v), on.max(&v)), tol::LINEAR)) {
                        let held = pool.vertex_with(v, on.distance(&v) + tol::LINEAR)?;
                        loose.insert(held);
                    }
                }
                match read_edge(model, eid, &mut pool) {
                    Ok(mut e) => {
                        e.loose = ends.map(|end| end.map(|(p, _)| p));
                        edges[side].insert(eid, e);
                    }
                    Err(why @ GeneralBooleanError::UnsupportedCurve { .. }) => {
                        if !edge_apart(side, eid) {
                            return Err(why);
                        }
                        kept[side].insert(eid, keep_edge(model, eid, &mut pool)?);
                    }
                    Err(why) => return Err(why),
                }
            }
        }
        // An edge is held to its freeform face by what it was measured off it.
        for f in &sheets {
            for (eid, &off) in &f.of.stands {
                if let Some(e) = edges[f.side()].get_mut(eid) {
                    e.tol = e.tol.max(off);
                }
                if let Some(e) = kept[f.side()].get_mut(eid) {
                    e.tol = e.tol.max(off);
                }
            }
        }
        let mut reach = EMPTY_BOX;
        for bb in faces
            .iter()
            .map(|f| f.bbox)
            .chain(whole.iter().map(|f| f.bbox))
            .chain(sheets.iter().map(SheetFace::bbox))
        {
            grow(&mut reach, bb.0);
            grow(&mut reach, bb.1);
        }
        let scale = reach.0.distance(&reach.1);
        let mut w = Work {
            solids: [a, b],
            faces,
            edges,
            whole,
            sheets,
            kept,
            pool,
            loose,
            strayed: Vec::new(),
            coplanar: Vec::new(),
            split: Split {
                pieces: Vec::new(),
                of_base: Vec::new(),
            },
            branches: Vec::new(),
            cut_pairs: Vec::new(),
            shapes: Vec::new(),
            boundary: Vec::new(),
            cuts: Vec::new(),
            scale: if scale.is_finite() && scale > 0.0 {
                scale
            } else {
                1.0
            },
            tangent: false,
            curved: false,
            thin: false,
            taken: Vec::new(),
        };
        super::lap("read faces and edges", &mut t);
        w.find_coplanar()?;
        super::lap("coplanar pairs", &mut t);
        w.meet()?;
        super::lap("edge-face meets", &mut t);
        w.face_curves()?;
        super::lap("face-face curves", &mut t);
        w.split_all()?;
        super::lap("split", &mut t);
        w.face_pieces()?;
        super::lap("face pieces", &mut t);
        Ok(w)
    }

    fn sides(&self, side: usize) -> impl Iterator<Item = usize> + '_ {
        (0..self.faces.len()).filter(move |&i| self.faces[i].side == side)
    }

    /// Coplanar pairs: two planes, every vertex of each within `LINEAR` of
    /// the other's plane; and same-surface pairs: two curved faces nowhere
    /// further apart than that ([`surface_offset`]). Two a hair more off
    /// one surface are refused.
    fn find_coplanar(&mut self) -> Result<()> {
        let n = self.faces.len();
        let mut coplanar = vec![Vec::new(); n];
        let mut thin = false;
        let pts = |f: &OpFace| -> Vec<(Point3, bool)> {
            f.loops
                .iter()
                .flatten()
                .filter_map(|&(e, _)| {
                    let at = match self.edges[f.side].get(&e) {
                        Some(oe) => oe.ends.0,
                        None => self.kept[f.side].get(&e)?.ends.0,
                    };
                    Some((self.pool.point(at)?, self.loose.contains(&at)))
                })
                .collect()
        };
        for fa in self.sides(0) {
            for fb in self.sides(1) {
                let (x, y) = (&self.faces[fa], &self.faces[fb]);
                if !x.is_plane() && !y.is_plane() {
                    // Two curved faces on one surface to rounding are a
                    // same-surface pair, read as a coplanar one is; a hair
                    // off one surface, past `LINEAR` and within the band,
                    // they leave slivers thinner than the model holds.
                    if !overlap(&padded(x.bbox, tol::BAND), &padded(y.bbox, tol::BAND)) {
                        continue;
                    }
                    thin |= thin_sleeve(&x.surface, &y.surface, self.scale);
                    let Some(off) = surface_offset(&x.surface, &y.surface, self.scale) else {
                        continue;
                    };
                    let at = x.surface.frame().origin;
                    if tol::within(off, tol::LINEAR, at) {
                        coplanar[fa].push(fb);
                        coplanar[fb].push(fa);
                    } else if tol::within(off, tol::BAND, at) {
                        tracing::debug!("{off:e} apart: {:?} and {:?}", x.surface, y.surface);
                        return Err(GeneralBooleanError::UnsupportedContact(
                            "two curved faces lie a hair off one surface".into(),
                        ));
                    }
                    continue;
                }
                if !(x.is_plane() && y.is_plane()) {
                    continue;
                }
                if !overlap(&padded(x.bbox, tol::LINEAR), &padded(y.bbox, tol::LINEAR)) {
                    continue;
                }
                if x.normal.cross(&y.normal).magnitude() > 1e-6 {
                    continue;
                }
                // A vertex off its edges far from the other operand may lie
                // off its face's plane too, and says nothing of where the
                // planes meet, so long as enough others do.
                let (px, py) = (pts(x), pts(y));
                let firm = px.iter().chain(&py).filter(|p| !p.1).count() >= 3;
                let on = |f: &OpFace, ps: &[(Point3, bool)]| {
                    ps.iter()
                        .filter(|p| !(firm && p.1))
                        .all(|p| f.normal.dot(&(p.0 - f.origin)).abs() <= tol::LINEAR)
                };
                if on(x, &py) && on(y, &px) {
                    coplanar[fa].push(fb);
                    coplanar[fb].push(fa);
                }
            }
        }
        self.coplanar = coplanar;
        self.thin = thin;
        Ok(())
    }

    /// Stage 2: every edge of one operand meets every face of the other near
    /// it, each meeting into the pool.
    fn meet(&mut self) -> Result<()> {
        // Each meeting with how far it stands off the faces of its edge.
        let mut found: Vec<(Point3, f64)> = Vec::new();
        let mut strayed: Vec<Strayed> = Vec::new();
        let mut beside: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for (i, f) in self.faces.iter().enumerate() {
            for (e, _) in f.loops.iter().flatten() {
                beside.entry(*e).or_default().push(i);
            }
        }
        let mut on_sheet: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for (i, f) in self.sheets.iter().enumerate() {
            for (e, _) in f.of.face.loops.iter().flatten() {
                on_sheet.entry(*e).or_default().push(i);
            }
        }
        // The normals beside `p` of the faces of edge `eid`.
        let normals = |eid: u32, declared: f64, p: Point3| -> Vec<Vector3> {
            let own = |m: &BTreeMap<u32, Vec<usize>>| m.get(&eid).cloned().unwrap_or_default();
            let faces = own(&beside).into_iter();
            let sheets = own(&on_sheet).into_iter();
            let within = declared.max(tol::LINEAR);
            faces
                .map(|i| self.faces[i].outward_at(p))
                .chain(sheets.filter_map(|i| self.sheets[i].outward_near(p, within)))
                .collect()
        };
        // An edge may stray from its faces by the tolerance it declares: what
        // a cut by a face with one of the normals `across` leaves on them
        // ends that far off it, and farther where the two meet at a slant.
        let stray = |eid: u32, declared: f64, p: Point3, across: &[Vector3]| -> f64 {
            if declared <= tol::LINEAR {
                return tol::LINEAR;
            }
            // How many times as far: not told past a slant of some six
            // degrees. Faces that touch or lie along each other leave no cut.
            let slant = |n: Vector3| {
                across
                    .iter()
                    .map(|a| a.cross(&n).magnitude().recip())
                    .filter(|&s| s <= STEEPEST)
                    .fold(1.0, f64::max)
            };
            let off = beside
                .get(&eid)
                .into_iter()
                .flatten()
                .map(|&i| {
                    let f = &self.faces[i];
                    let off = f.surface.eval(f.surface.project(p)).distance(&p);
                    // The solid check reads how far an edge strays from the
                    // surface the model holds: past a cone's end, from its
                    // end circle, which is farther than from the cone carried
                    // on.
                    let to_end = f
                        .limited
                        .closest_point(&p, Tolerance::from_distance(tol::LINEAR))
                        .and_then(|(u, v)| f.limited.point_at(u, v))
                        .map_or(off, |q| q.distance(&p));
                    let off = off.max(to_end);
                    (off, off * slant(f.outward_at(p)))
                })
                .chain(on_sheet.get(&eid).into_iter().flatten().map(|&i| {
                    let f = &self.sheets[i];
                    let n = f.outward_near(p, declared);
                    let off = f.off(p, declared);
                    (off, off * n.map_or(1.0, slant))
                }))
                .fold((0.0, 0.0), |a: (f64, f64), b| (a.0.max(b.0), a.1.max(b.1)));
            let (off, along) = off;
            if along > tol::LINEAR && off <= declared {
                along + tol::LINEAR
            } else {
                tol::LINEAR
            }
        };
        // Where two edges meet, each against the faces of the other.
        let gap = |both: [(u32, f64); 2], p: Point3| -> f64 {
            let [(e, et), (h, ht)] = both;
            stray(e, et, p, &normals(h, ht, p)).max(stray(h, ht, p, &normals(e, et, p)))
        };
        for s in 0..2 {
            for (&eid, oe) in &self.edges[s] {
                let (Some(p0), Some(p1)) = (self.pool.point(oe.ends.0), self.pool.point(oe.ends.1))
                else {
                    continue;
                };
                let (p0, p1) = (oe.loose[0].unwrap_or(p0), oe.loose[1].unwrap_or(p1));
                let ebox = padded(oe.bbox, tol::LINEAR);
                for g in self.sides(1 - s) {
                    let gf = &self.faces[g];
                    if !overlap(&ebox, &padded(gf.bbox, tol::LINEAR)) {
                        continue;
                    }
                    if !(oe.straight && gf.is_plane()) {
                        let refused = || GeneralBooleanError::UnsupportedCurve { edge: eid };
                        let meet = if oe.freeform {
                            proved_curve_surface(oe.curve, oe.range, &gf.surface)?
                                .ok_or_else(refused)?
                        } else {
                            curve_surface(oe.curve, oe.range, &gf.surface)?
                        };
                        match meet {
                            CurveSurfaceMeet::InSurface => {
                                self.meet_edges((eid, oe), 1 - s, g, &gap, &mut found)?;
                            }
                            CurveSurfaceMeet::Meets { hits, along } => {
                                for h in hits {
                                    if gf.dom.locate(h.point) != Where::Outside {
                                        let across = [gf.outward_at(h.point)];
                                        let t = stray(eid, oe.tol, h.point, &across);
                                        found.push((h.point, t));
                                        if oe.tol > tol::LINEAR {
                                            strayed.push(Strayed {
                                                at: h.point,
                                                edge: (s, eid),
                                                face: Member::Face(g),
                                                declared: oe.tol,
                                            });
                                        }
                                    }
                                }
                                if !along.is_empty() {
                                    self.meet_edges((eid, oe), 1 - s, g, &gap, &mut found)?;
                                }
                            }
                        }
                        continue;
                    }
                    let in_plane = |p: Point3| gf.normal.dot(&(p - gf.origin)).abs() <= tol::LINEAR;
                    if in_plane(p0) && in_plane(p1) {
                        self.meet_edges((eid, oe), 1 - s, g, &gap, &mut found)?;
                        continue;
                    }
                    // A straight edge crosses the plane where the signed
                    // distances of its ends change sign: in closed form, at
                    // a grazing angle too. An end within the tolerance of
                    // the plane is the meeting, a vertex already pooled.
                    let (d0, d1) = (
                        gf.normal.dot(&(p0 - gf.origin)),
                        gf.normal.dot(&(p1 - gf.origin)),
                    );
                    if d0.abs() <= tol::LINEAR
                        || d1.abs() <= tol::LINEAR
                        || (d0 > 0.0) == (d1 > 0.0)
                    {
                        continue;
                    }
                    let q = p0 + (p1 - p0) * (d0 / (d0 - d1));
                    if gf.dom.locate(q) != Where::Outside {
                        found.push((q, stray(eid, oe.tol, q, &[gf.normal])));
                        if oe.tol > tol::LINEAR {
                            strayed.push(Strayed {
                                at: q,
                                edge: (s, eid),
                                face: Member::Face(g),
                                declared: oe.tol,
                            });
                        }
                    }
                }
            }
        }
        for pass in self.sheet_passes()? {
            let t = stray(pass.edge.1, pass.declared, pass.at, &[pass.across]);
            found.push((pass.at, t));
            if pass.declared > tol::LINEAR {
                strayed.push(Strayed {
                    at: pass.at,
                    edge: pass.edge,
                    face: Member::Sheet(pass.sheet),
                    declared: pass.declared,
                });
            }
        }
        for (p, t) in found {
            self.pool.vertex_with(p, t)?;
        }
        self.strayed = strayed;
        Ok(())
    }

    /// An edge lying in face `g`'s surface meets its boundary edges.
    fn meet_edges(
        &self,
        (eid, oe): (u32, &OpEdge),
        side: usize,
        g: usize,
        gap: &dyn Fn([(u32, f64); 2], Point3) -> f64,
        found: &mut Vec<(Point3, f64)>,
    ) -> Result<()> {
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        for &(hid, _) in self.faces[g].loops.iter().flatten() {
            if !seen.insert(hid) {
                continue;
            }
            let Some(he) = self.edges[side].get(&hid) else {
                continue;
            };
            let meet = if oe.freeform || he.freeform {
                let edge = if oe.freeform { eid } else { hid };
                super::cci::proved_curve_curve(oe.curve, oe.range, he.curve, he.range)?
                    .ok_or(GeneralBooleanError::UnsupportedCurve { edge })?
            } else {
                super::cci::curve_curve(oe.curve, oe.range, he.curve, he.range)?
            };
            found.extend(meet.hits.iter().map(|h| {
                let both = [(eid, oe.tol), (hid, he.tol)];
                (h.point, gap(both, h.point))
            }));
        }
        Ok(())
    }

    /// Stage 3: the curves where each pair of faces whose boxes meet
    /// intersect, over the pair's boxes.
    fn face_curves(&mut self) -> Result<()> {
        let mut branches = Vec::new();
        let mut pairs = Vec::new();
        let mut tangent = false;
        // Points two curved faces' intersection passes through or touches
        // at, pooled so that its branches are cut there.
        let mut extra: Vec<Point3> = Vec::new();
        let mut curved = false;
        let mut taken = Vec::new();
        for fa in self.sides(0) {
            for fb in self.sides(1) {
                if self.coplanar[fa].contains(&fb) {
                    continue;
                }
                let (x, y) = (&self.faces[fa], &self.faces[fb]);
                // A plane within the band of touching a curved face is
                // found before the pair is passed over as apart: the band
                // reaches past the boxes' tolerance.
                if x.is_plane() != y.is_plane() {
                    // Checked before it is returned, as a touch is.
                    tangent |= tangent_gap(x, y);
                }
                if !x.is_plane() && !y.is_plane() {
                    let near = self.curved_contact(fa, fb)?;
                    tangent |= near.touch;
                    taken.extend(near.taken);
                    tracing::trace!(
                        "faces {fa} and {fb}, both curved: apart {}, touch {}",
                        near.apart,
                        near.touch
                    );
                    if near.apart {
                        continue;
                    }
                }
                if !overlap(&padded(x.bbox, tol::LINEAR), &padded(y.bbox, tol::LINEAR)) {
                    continue;
                }
                use AnalyticSurface as A;
                match (&x.surface, &y.surface) {
                    (A::Plane { .. }, A::Plane { .. }) => {
                        if let Some(line) = plane_line(x, y) {
                            branches.push(Branch {
                                curve: BranchCurve::Line(line),
                                range: (0.0, 1.0),
                                closed: false,
                            });
                            pairs.push((fa, fb));
                        }
                    }
                    (A::Plane { .. }, A::Cylinder { .. } | A::Sphere { .. })
                    | (A::Cylinder { .. } | A::Sphere { .. }, A::Plane { .. }) => {
                        let (cut, touched, _) = self.surface_pair(fa, fb)?;
                        tangent |= touched;
                        for b in cut {
                            branches.push(b);
                            pairs.push((fa, fb));
                        }
                    }
                    (A::Plane { .. }, A::Cone { .. }) | (A::Cone { .. }, A::Plane { .. }) => {
                        tangent |= self.plane_cone_contact(fa, fb)?;
                        let (cut, touched, points) = self.surface_pair(fa, fb)?;
                        tangent |= touched;
                        extra.extend(points);
                        for b in cut {
                            if !b.curve.is_exact() {
                                return Err(GeneralBooleanError::UnsupportedPair {
                                    a: x.surface.kind(),
                                    b: y.surface.kind(),
                                });
                            }
                            branches.push(b);
                            pairs.push((fa, fb));
                        }
                    }
                    (A::Plane { .. }, A::Torus { .. }) | (A::Torus { .. }, A::Plane { .. }) => {
                        tangent |= self.plane_torus_contact(fa, fb)?;
                        let (cut, touched, points) = self.surface_pair(fa, fb)?;
                        tangent |= touched;
                        extra.extend(points);
                        for b in cut {
                            if !b.curve.is_exact() {
                                return Err(GeneralBooleanError::UnsupportedPair {
                                    a: x.surface.kind(),
                                    b: y.surface.kind(),
                                });
                            }
                            branches.push(b);
                            pairs.push((fa, fb));
                        }
                    }
                    (A::Plane { .. }, turned @ A::Revolved { .. })
                    | (turned @ A::Revolved { .. }, A::Plane { .. }) => {
                        let plane = if x.is_plane() { x } else { y };
                        tangent |= super::revolved::near(turned, &plane.surface);
                        let (cut, touched, points) = self.surface_pair(fa, fb)?;
                        tangent |= touched;
                        extra.extend(points);
                        for b in cut {
                            branches.push(b);
                            pairs.push((fa, fb));
                        }
                    }
                    (A::Helicoid { .. }, _) | (_, A::Helicoid { .. }) => {
                        let (cut, points) = thread_pair(x, y)?;
                        // How near the two come to touching is not read: the
                        // result is checked.
                        tangent = true;
                        curved |= !cut.is_empty();
                        extra.extend(points);
                        for b in cut {
                            branches.push(b);
                            pairs.push((fa, fb));
                        }
                    }
                    // Two curved ones.
                    _ => {
                        let (cut, touched, points) = self.curved_pair(fa, fb)?;
                        // How near two of these come to touching is not read:
                        // the result is checked.
                        let turned = |s: &A| matches!(s, A::Revolved { .. });
                        tangent |= touched || turned(&x.surface) || turned(&y.surface);
                        curved |= !cut.is_empty();
                        extra.extend(points);
                        for b in cut {
                            branches.push(b);
                            pairs.push((fa, fb));
                        }
                    }
                }
            }
        }
        for p in extra {
            self.pool.vertex(p)?;
        }
        let mut pairs: Vec<(Member, Member)> = pairs
            .into_iter()
            .map(|(a, b)| (Member::Face(a), Member::Face(b)))
            .collect();
        let (cut, with, near) = self.sheet_curves()?;
        tangent |= near;
        curved |= !cut.is_empty();
        branches.extend(cut);
        pairs.extend(with);
        self.branches = branches;
        self.cut_pairs = pairs;
        self.hold_ends()?;
        self.tangent = tangent;
        self.curved = curved;
        self.taken = taken;
        Ok(())
    }

    /// Lets each vertex an edge that stands off its faces makes hold the end
    /// of the cut those faces are given there. [`Work::meet`] works out how
    /// far off that is from the faces' normals; a face that bends, or whose
    /// patch ends before its edge does, is that much farther or nearer. Here
    /// it is measured, on the cut itself.
    fn hold_ends(&mut self) -> Result<()> {
        if self.strayed.is_empty() {
            return Ok(());
        }
        let runs = |m: Member, (side, eid): (usize, u32)| {
            let (own, loops) = match m {
                Member::Face(i) => (self.faces[i].side, &self.faces[i].loops),
                Member::Sheet(i) => (self.sheets[i].side(), &self.sheets[i].of.face.loops),
            };
            own == side && loops.iter().flatten().any(|&(e, _)| e == eid)
        };
        // For each such vertex and each face of its edge, its nearest cut.
        let mut nearest: BTreeMap<(usize, Member), f64> = BTreeMap::new();
        for (b, &(x, y)) in self.branches.iter().zip(&self.cut_pairs) {
            let mut ends: Vec<(usize, Member)> = Vec::new();
            for (own, by) in [(x, y), (y, x)] {
                ends.extend(
                    (self.strayed.iter().enumerate())
                        .filter(|(_, m)| by == m.face && runs(own, m.edge))
                        .map(|(k, _)| (k, own)),
                );
            }
            if ends.is_empty() {
                continue;
            }
            let curve = EdgeCurve::read(b.curve.as_curve())?;
            let near = Near::new(&curve, b.range);
            for (k, own) in ends {
                let (off, _) = near.distance(self.strayed[k].at);
                let least = nearest.entry((k, own)).or_insert(f64::INFINITY);
                *least = least.min(off);
            }
        }
        for ((k, _), off) in nearest {
            let m = &self.strayed[k];
            if off > tol::LINEAR && off <= STEEPEST * m.declared {
                self.pool.vertex_with(m.at, off + tol::LINEAR)?;
            }
        }
        Ok(())
    }

    /// Whether the cylinders and spheres of faces `fa` and `fb` touch where
    /// both faces reach: exactly ([`TANGENT_EXACT`]), which cuts nothing and
    /// is certified before the result is returned, or a hair off it, within
    /// [`tol::BAND`]: the faces then cross in curves that stand
    /// `sqrt(2·gap·radius)` from the nearest point, thousands of times the
    /// gap, and the result is certified the same way. So are equal crossing
    /// cylinders a hair off meeting at their nodes. A sphere a hair off a
    /// cylinder's axis, whose circles the SSI takes about the axis, is
    /// refused.
    ///
    /// Two surfaces each outside the other are read by the gap's sign. A
    /// positive gap, however small, leaves them meeting nowhere: they are
    /// apart, and are not intersected. An overlap at a point within
    /// [`TAKEN_AS_TOUCH`] is taken as a touch.
    fn curved_contact(&self, fa: usize, fb: usize) -> Result<CurvedContact> {
        let (x, y) = (&self.faces[fa], &self.faces[fb]);
        let (pb, cb) = (padded(x.bbox, tol::BAND), padded(y.bbox, tol::BAND));
        let boxes = overlap(&pb, &cb);
        let mut out = CurvedContact::default();
        for c in curved_near(x, y) {
            if c.outside && c.gap > 0.0 && !tol::within(c.gap, TANGENT_EXACT, c.foot) {
                out.apart = true;
                out.touch |= tol::within(c.gap, tol::BAND, c.foot);
                continue;
            }
            if !tol::within(c.gap.abs(), tol::BAND, c.foot) {
                continue;
            }
            let reached = if c.circle {
                boxes
            } else {
                match c.axis {
                    Some(dir) => line_meets_both(c.foot, dir, &pb, &cb),
                    None => overlap(&(c.foot, c.foot), &pb) && overlap(&(c.foot, c.foot), &cb),
                }
            };
            if !reached {
                continue;
            }
            if !tol::within(c.gap.abs(), TANGENT_EXACT, c.foot)
                && c.outside
                && c.axis.is_none()
                && tol::within(-c.gap, TAKEN_AS_TOUCH, c.foot)
            {
                out.apart = true;
                out.taken = Some((-c.gap, c.foot));
            }
            out.touch = true;
        }
        if boxes {
            out.touch |= near_steinmetz(x, y);
            if let Some((delta, c)) = axis_offset(x, y) {
                if !tol::within(delta, TANGENT_EXACT, c) {
                    return Err(GeneralBooleanError::UnsupportedContact(
                        "a sphere's centre, or an axis, lies a hair off a cylinder's or a cone's axis".into(),
                    ));
                }
            }
        }
        Ok(out)
    }

    /// Two curved faces (cylinders and spheres) by the SSI, over the pair's
    /// boxes widened, and whether they touch; with the points their
    /// intersection's branches must be cut at: nodes where two cross, turns
    /// and cuts where one is parted, isolated touching points, and the ends
    /// of open curved branches, each where both faces' boxes reach it. A
    /// branch along which the surfaces are tangent cuts nothing. A branch
    /// the SSI does not give exactly is refused.
    fn curved_pair(&self, fa: usize, fb: usize) -> Result<(Vec<Branch>, bool, Vec<Point3>)> {
        let (x, y) = (&self.faces[fa], &self.faces[fb]);
        let mut bb = x.bbox;
        grow(&mut bb, y.bbox.0);
        grow(&mut bb, y.bbox.1);
        let bb = padded(bb, 1.0 + bb.0.distance(&bb.1));
        let region = BBox {
            min: bb.0,
            max: bb.1,
        };
        let met = ssi::exact(&x.surface, &y.surface, &region, common(x, y))?;
        let (branches, touching, nodes, cuts) = match met.meets {
            // One surface to rounding is a same-surface pair, never
            // intersected; a hair off it was refused before.
            SurfaceIntersection::Coincident => {
                return Err(GeneralBooleanError::UnsupportedContact(
                    "two curved faces lie a hair off one surface".into(),
                ))
            }
            SurfaceIntersection::Meets {
                branches,
                touching,
                nodes,
                cuts,
            } => (branches, touching, nodes, cuts),
        };
        let (pb, cb) = (padded(x.bbox, tol::BAND), padded(y.bbox, tol::BAND));
        let reached = |p: &Point3| overlap(&(*p, *p), &pb) && overlap(&(*p, *p), &cb);
        let mut touched = met.near || touching.iter().chain(&nodes).any(reached);
        let mut points: Vec<Point3> = touching
            .iter()
            .chain(&nodes)
            .chain(&cuts)
            .filter(|p| reached(p))
            .copied()
            .collect();
        let mut out = Vec::new();
        for b in branches {
            if b.tangent {
                touched = true;
                continue;
            }
            if !curved_branch_taken(&b.curve) {
                return Err(GeneralBooleanError::UnsupportedPair {
                    a: x.surface.kind(),
                    b: y.surface.kind(),
                });
            }
            if !b.closed && !matches!(b.curve, BranchCurve::Line(_)) {
                if let Some(ends) = b.ends {
                    points.extend(ends.iter().filter(|p| reached(p)).copied());
                }
            }
            let range = b.range();
            out.push(Branch {
                curve: b.curve,
                range,
                closed: b.closed,
            });
        }
        Ok((out, touched, points))
    }

    /// A plane against a cylinder or a sphere, by the closed-form SSI, over
    /// the pair's boxes widened so its lines run well past both faces, and
    /// whether the surfaces touch. A point or a line where they touch cuts
    /// nothing.
    fn surface_pair(&self, fa: usize, fb: usize) -> Result<(Vec<Branch>, bool, Vec<Point3>)> {
        let (x, y) = (&self.faces[fa], &self.faces[fb]);
        let mut bb = x.bbox;
        grow(&mut bb, y.bbox.0);
        grow(&mut bb, y.bbox.1);
        let bb = padded(bb, 1.0 + bb.0.distance(&bb.1));
        let region = BBox {
            min: bb.0,
            max: bb.1,
        };
        let met = ssi::exact(&x.surface, &y.surface, &region, common(x, y))?;
        let (meets, points) = match met.meets {
            SurfaceIntersection::Coincident => return Ok((Vec::new(), false, Vec::new())),
            SurfaceIntersection::Meets {
                branches,
                touching,
                nodes,
                ..
            } => (
                branches,
                touching.into_iter().chain(nodes).collect::<Vec<_>>(),
            ),
        };
        let mut out = Vec::new();
        let mut touched = met.near;
        // A plane through a cone's apex meets it there: rulings crossing at
        // the apex (a node), or the apex alone (a touch). That point cuts the
        // rulings and is a contact, checked as a touch is, where both faces
        // reach it. A plane and a cylinder or a sphere have no such point.
        // A plane meets a torus at points too: touching its top or its
        // outside, and crossing itself where it touches the tube's inside
        // (a figure eight).
        // A spindle at its tips, and a hyperboloid's waist where two of its
        // rulings cross.
        let cone = [x, y].into_iter().any(|f| {
            matches!(
                f.surface,
                AnalyticSurface::Cone { .. }
                    | AnalyticSurface::Torus { .. }
                    | AnalyticSurface::Revolved { .. }
            )
        });
        let (pb, cb) = (padded(x.bbox, tol::BAND), padded(y.bbox, tol::BAND));
        let reached = |p: &Point3| overlap(&(*p, *p), &pb) && overlap(&(*p, *p), &cb);
        let points: Vec<Point3> = if cone {
            points.into_iter().filter(|p| reached(p)).collect()
        } else {
            Vec::new()
        };
        touched |= !points.is_empty();
        for b in meets {
            let range = b.range();
            // Where a plane touches a cylinder along a line, or a sphere at
            // a point, the curved surface lies on one side of the plane on
            // both sides of the contact: it parts no region of either face
            // from another of another class, so it cuts neither. Each body
            // keeps its own copy of the contact (the peer-body contract).
            if b.tangent {
                touched = true;
                continue;
            }
            out.push(Branch {
                curve: b.curve,
                range,
                closed: b.closed,
            });
        }
        Ok((out, touched, points))
    }

    /// Whether the plane of one of faces `fa`, `fb` touches the other's cone
    /// where both faces reach: at the apex, or along a ruling it lies along
    /// (a plane tangent to a cone holds the apex and touches along one
    /// ruling). Exactly ([`TANGENT_EXACT`]): a contact, checked before the
    /// result is returned. A hair off it (past rounding, within
    /// [`tol::BAND`]): refused, the section there thinner than the model
    /// holds. So is a plane within [`NEAR_RULING`] of lying along a ruling
    /// that it crosses where both faces reach: a sliver between the plane
    /// and the cone along it.
    fn plane_cone_contact(&self, fa: usize, fb: usize) -> Result<bool> {
        let (x, y) = (&self.faces[fa], &self.faces[fb]);
        let (plane, cone) = if x.is_plane() { (x, y) } else { (y, x) };
        let AnalyticSurface::Cone { frame, half_angle } = cone.surface else {
            return Ok(false);
        };
        let apex = frame.origin;
        let n = plane.normal;
        let h = n.dot(&(apex - plane.origin));
        let (pb, cb) = (padded(plane.bbox, tol::BAND), padded(cone.bbox, tol::BAND));
        let mut touch = false;
        if tol::within(h.abs(), tol::BAND, apex)
            && overlap(&(apex, apex), &pb)
            && overlap(&(apex, apex), &cb)
        {
            if !tol::within(h.abs(), TANGENT_EXACT, apex) {
                return Err(GeneralBooleanError::UnsupportedContact(
                    "a plane passes a hair from a cone's apex".into(),
                ));
            }
            touch = true;
        }
        // The ruling nearest to lying in the plane: n·g(θ) = a cos θ + b
        // about `e1` (as `ssi::conic` reads it), least in size at θ = π
        // where b > 0, else at 0.
        let nz = n.dot(&frame.z);
        let perp = n - frame.z * nz;
        let Some(e1) = super::surface::unit(perp) else {
            return Ok(touch);
        };
        let (sa, ca) = half_angle.sin_cos();
        let (a, b) = (sa * perp.magnitude(), ca * nz);
        if (b.abs() - a).abs() > NEAR_RULING {
            return Ok(touch);
        }
        let e = if b > 0.0 { -e1 } else { e1 };
        let g = e * sa + frame.z * ca;
        let Some((s0, s1)) = line_span(apex, g, &pb, &cb) else {
            return Ok(touch);
        };
        let (s0, s1) = (s0.max(0.0), s1.max(0.0));
        if s1 <= s0 {
            return Ok(touch);
        }
        let ng = n.dot(&g);
        let (g0, g1) = (h + s0 * ng, h + s1 * ng);
        let least = if (g0 > 0.0) != (g1 > 0.0) {
            0.0
        } else {
            g0.abs().min(g1.abs())
        };
        if !tol::within(least, tol::BAND, apex) {
            return Ok(touch);
        }
        if tol::within(g0.abs().max(g1.abs()), TANGENT_EXACT, apex) {
            return Ok(true);
        }
        Err(GeneralBooleanError::UnsupportedContact(
            "a plane lies a hair from tangent to a cone along a ruling".into(),
        ))
    }

    /// Whether the plane of one of faces `fa`, `fb` touches the other's
    /// torus where both faces reach. The torus's normal lies along the
    /// plane's (either way) at four points, or, where the plane is square to
    /// the axis, along its top and bottom circles. Where the plane passes
    /// through one exactly ([`TANGENT_EXACT`]) it touches the torus there (on
    /// its outside or its top a point or a circle that cuts nothing; on the
    /// tube's inside the section crosses itself, a figure eight): a contact,
    /// checked before the result is returned, as is a plane a hair off one
    /// (within [`tol::BAND`]).
    fn plane_torus_contact(&self, fa: usize, fb: usize) -> Result<bool> {
        let (x, y) = (&self.faces[fa], &self.faces[fb]);
        let (plane, ring) = if x.is_plane() { (x, y) } else { (y, x) };
        let AnalyticSurface::Torus {
            frame,
            major,
            minor,
        } = ring.surface
        else {
            return Ok(false);
        };
        let n = plane.normal;
        let nz = n.dot(&frame.z);
        let perp = n - frame.z * nz;
        let (pb, cb) = (padded(plane.bbox, tol::BAND), padded(ring.bbox, tol::BAND));
        // The points where the torus's normal is ±n, and whether each stands
        // for a whole circle about the axis.
        let mut points: Vec<(Point3, bool)> = Vec::new();
        match super::surface::unit(perp) {
            Some(e) if perp.magnitude() > tol::ANGULAR => {
                for e_u in [e, -e] {
                    let ne = n.dot(&e_u);
                    let len = ne.hypot(nz);
                    for sgn in [1.0, -1.0] {
                        let (cv, sv) = (sgn * ne / len, sgn * nz / len);
                        points.push((
                            frame.origin + e_u * (major + minor * cv) + frame.z * (minor * sv),
                            false,
                        ));
                    }
                }
            }
            _ => {
                for sgn in [1.0, -1.0] {
                    points.push((
                        frame.origin + frame.z * (sgn * minor) + frame.x * major,
                        true,
                    ));
                }
            }
        }
        let mut touch = false;
        for (p, circle) in points {
            let d = n.dot(&(p - plane.origin));
            if !tol::within(d.abs(), tol::BAND, p) {
                continue;
            }
            let reached = if circle {
                overlap(&pb, &cb)
            } else {
                overlap(&(p, p), &pb) && overlap(&(p, p), &cb)
            };
            if !reached {
                continue;
            }
            touch = true;
        }
        Ok(touch)
    }

    /// Stage 4: every edge and every intersection curve cut at the pool's
    /// vertices; a closed curve no vertex cuts given a vertex of its own;
    /// each piece's shape.
    fn split_all(&mut self) -> Result<()> {
        let mut bases: Vec<BaseCurve> = Vec::new();
        let mut straight: Vec<bool> = Vec::new();
        let mut loose: Vec<[bool; 2]> = Vec::new();
        for s in 0..2 {
            for (&eid, oe) in self.edges[s].iter_mut() {
                oe.base = bases.len();
                straight.push(oe.straight);
                loose.push(oe.loose.map(|end| end.is_some()));
                bases.push(BaseCurve {
                    curve: oe.curve,
                    range: oe.range,
                    closed: false,
                    ends: Some(oe.curve_ends),
                    tol: tol::LINEAR,
                    origin: Origin::Edge(eid),
                });
            }
        }
        for (k, b) in self.branches.iter().enumerate() {
            straight.push(matches!(b.curve, BranchCurve::Line(_)));
            bases.push(BaseCurve {
                curve: b.curve.as_curve(),
                range: b.range,
                closed: b.closed,
                ends: None,
                tol: tol::LINEAR,
                origin: Origin::Branch(k),
            });
        }
        self.split = split_curves(&bases, &mut self.pool)?;
        tracing::trace!(
            "{} edges and cuts, in pieces {:?}",
            bases.len(),
            self.split.of_base
        );
        for k in 0..self.split.pieces.len() {
            let piece = &self.split.pieces[k];
            if piece.ends.is_some() {
                continue;
            }
            let b = &bases[piece.base];
            let v = self
                .pool
                .vertex(b.curve.point_at(piece.range.0).map_err(|_| {
                    GeneralBooleanError::Arrangement("a closed curve does not evaluate")
                })?)?;
            self.split.pieces[k].ends = Some((v, v));
        }
        let mut shapes = Vec::with_capacity(self.split.pieces.len());
        for piece in &self.split.pieces {
            let b = &bases[piece.base];
            let off = loose.get(piece.base).copied().unwrap_or([false; 2]);
            if let (true, Some((from, to))) = (
                off[0] && piece.range.0 == b.range.0 || off[1] && piece.range.1 == b.range.1,
                piece.ends,
            ) {
                // Up to an end off its vertex: the curve as it is.
                let ends = [from, to].map(|v| self.pool.point(v).unwrap_or(Point3::ZERO));
                shapes.push(PieceShape::kept(
                    b.curve,
                    piece.range,
                    (ends[0], ends[1]),
                    self.scale,
                )?);
                continue;
            }
            shapes.push(if straight[piece.base] {
                let at = |t: f64| b.curve.point_at(t).unwrap_or(Point3::ZERO);
                PieceShape::line(at(piece.range.0), at(piece.range.1))
            } else {
                PieceShape::from_curve(b.curve, piece.range, self.scale)?
            });
        }
        for (shape, piece) in shapes.iter_mut().zip(&self.split.pieces) {
            shape.tol = piece
                .origins
                .iter()
                .filter_map(|o| match o {
                    Origin::Edge(e) => self.edges.iter().find_map(|m| m.get(e)).map(|e| e.tol),
                    Origin::Branch(_) => None,
                })
                // A piece ends within the tolerance of its vertices.
                .chain(
                    piece
                        .ends
                        .iter()
                        .flat_map(|&(a, b)| [a, b])
                        .filter_map(|v| self.pool.tolerance(v))
                        .filter(|&t| t > tol::LINEAR),
                )
                .filter(|t| t.is_finite())
                .fold(0.0, f64::max);
        }
        // A kept edge is one piece, cut by nothing.
        for (eid, e) in self.kept.iter_mut().flatten() {
            let ends = [e.ends.0, e.ends.1].map(|v| self.pool.point(v).unwrap_or(Point3::ZERO));
            e.piece = self.split.pieces.len();
            shapes.push(PieceShape {
                tol: if e.tol.is_finite() { e.tol } else { 0.0 },
                ..PieceShape::kept(e.curve, e.range, (ends[0], ends[1]), self.scale)?
            });
            self.split.pieces.push(Piece {
                base: usize::MAX,
                range: e.range,
                ends: Some(e.ends),
                origins: vec![Origin::Edge(*eid)],
            });
        }
        self.shapes = shapes;
        Ok(())
    }

    fn point(&self, v: usize) -> Point3 {
        self.pool.point(v).unwrap_or(Point3::ZERO)
    }

    fn ends(&self, piece: usize) -> Option<(usize, usize)> {
        self.split.pieces.get(piece).and_then(|p| p.ends)
    }

    /// Piece `piece`'s middle: its chord's on a straight piece, its curve's
    /// on a curved one. A straight piece that ends at a vertex off it (one
    /// with its own tolerance) is read on its own line: half way to such a
    /// vertex is off the faces the piece lies in.
    pub(crate) fn piece_mid(&self, piece: usize) -> Option<Point3> {
        let (a, b) = self.ends(piece)?;
        let s = self.shapes.get(piece)?;
        let exact = |v: usize| self.pool.tolerance(v).is_none_or(|t| t <= tol::LINEAR);
        Some(if s.straight && exact(a) && exact(b) {
            (self.point(a) + self.point(b)) * 0.5
        } else {
            s.mid()
        })
    }

    /// Whether piece `piece` runs along edge `e`'s parameter, read at its
    /// middle on the edge's own curve. (The pieces the split lists for an edge
    /// that runs along another's curve are that other's, drawn its way round.)
    fn sense(&self, piece: usize, e: &OpEdge<'_>) -> Result<bool> {
        if self.split.pieces[piece].base == e.base {
            return Ok(true);
        }
        let s = &self.shapes[piece];
        let own = EdgeCurve::read(e.curve)?;
        let (_, t) = super::cci::Near::new(&own, e.range).distance(s.mid());
        Ok(own.d1(t).dot(&s.mid_tangent()) >= 0.0)
    }

    /// The loops `of` a face of operand `side` as half-edges along the pieces
    /// of its edges.
    fn loop_halves(&self, side: usize, of: &[Vec<(u32, bool)>]) -> Result<Vec<Vec<Half>>> {
        let mut loops = Vec::new();
        for lp in of {
            let mut halves: Vec<Half> = Vec::new();
            for &(eid, fwd) in lp {
                if let Some(h) = self.kept_half(side, eid, fwd) {
                    halves.push(h);
                    continue;
                }
                let oe = self.edges[side]
                    .get(&eid)
                    .ok_or(GeneralBooleanError::Missing("edge"))?;
                let mut seq: Vec<usize> = self.split.of_base[oe.base].clone();
                let along = fwd == oe.forward;
                if !along {
                    seq.reverse();
                }
                // A closed edge whose curve starts away from its vertex
                // is run from the piece that leaves the vertex.
                if oe.curve_ends != oe.ends {
                    let v = oe.ends.0;
                    if let Some(i) = seq.iter().position(|&p| {
                        self.ends(p)
                            .is_some_and(|(a, b)| if along { a == v } else { b == v })
                    }) {
                        seq.rotate_left(i);
                    }
                }
                let start = if along { oe.ends.0 } else { oe.ends.1 };
                let start_point = self.point(start);
                let mut prev: Option<usize> = None;
                for p in seq {
                    let Some((a, b)) = self.ends(p) else {
                        return Err(GeneralBooleanError::Arrangement(
                            "an edge's piece has no end vertices",
                        ));
                    };
                    let (from, to) = match prev {
                        None => {
                            if self.point(a).distance(&start_point)
                                <= self.point(b).distance(&start_point)
                            {
                                (a, b)
                            } else {
                                (b, a)
                            }
                        }
                        Some(v) if v == a => (a, b),
                        Some(v) if v == b => (b, a),
                        Some(_) => {
                            return Err(GeneralBooleanError::Arrangement(
                                "an edge's pieces do not chain",
                            ))
                        }
                    };
                    if from != to {
                        halves.push(Half {
                            piece: p,
                            from,
                            to,
                            fwd: from == a,
                        });
                    } else if a == b && !self.shapes[p].straight {
                        // A whole closed curve from its vertex round to
                        // it: which way is read from the edge's sense.
                        halves.push(Half {
                            piece: p,
                            from,
                            to,
                            fwd: along == self.sense(p, oe)?,
                        });
                    }
                    prev = Some(to);
                }
            }
            if halves.is_empty() {
                continue;
            }
            let closes = halves.windows(2).all(|w| w[0].to == w[1].from)
                && halves.last().map(|h| h.to) == halves.first().map(|h| h.from);
            if !closes {
                return Err(GeneralBooleanError::Arrangement(
                    "a face's loop does not close over its pieces",
                ));
            }
            loops.push(halves);
        }
        Ok(loops)
    }

    /// Stage 5's inputs: each face's boundary as half-edges along the pieces
    /// of its edges, its cuts, and the charts that need them.
    fn face_pieces(&mut self) -> Result<()> {
        let n = self.faces.len();
        let mut boundary = Vec::with_capacity(n);
        for f in &self.faces {
            boundary.push(self.loop_halves(f.side, &f.loops)?);
        }
        self.boundary = boundary;
        for f in 0..n {
            if !self.faces[f].surface.is_closed() {
                self.orient_bounded_loops(f);
            } else if self.faces[f].dom.against {
                // A sphere's or torus's: turned as its domain was.
                for l in &mut self.boundary[f] {
                    l.reverse();
                    for h in l.iter_mut() {
                        *h = h.reversed();
                    }
                }
            }
        }
        self.sheet_boundaries()?;
        let mut cuts: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
        let mut on_sheets = vec![BTreeSet::new(); self.sheets.len()];
        let base_count = self.split.of_base.len();
        let lines = self.cut_pairs.len();
        for k in 0..lines {
            let bi = base_count - lines + k;
            let (fa, fb) = self.cut_pairs[k];
            for &p in &self.split.of_base[bi] {
                let wa = self.locate_on(fa, p)?;
                let wb = self.locate_on(fb, p)?;
                tracing::trace!(
                    "a cut of {fa:?} and {fb:?} at {:?}: {wa:?}, {wb:?}",
                    self.piece_mid(p)
                );
                let mut cut = |m: Member| match m {
                    Member::Face(f) => cuts[f].insert(p),
                    Member::Sheet(s) => on_sheets[s].insert(p),
                };
                if matches!(wa, Where::Inside(_)) && wb != Where::Outside {
                    cut(fa);
                }
                if matches!(wb, Where::Inside(_)) && wa != Where::Outside {
                    cut(fb);
                }
            }
        }
        for (s, cuts) in on_sheets.into_iter().enumerate() {
            self.cut_sheet(s, cuts)?;
        }
        // A coplanar or same-surface partner's boundary pieces inside the
        // face cut it; a curved partner's seam (a piece its loops run both
        // ways) bounds nothing and does not.
        for f in 0..n {
            for &g in &self.coplanar[f] {
                let mut once: BTreeSet<usize> = BTreeSet::new();
                let mut seams: BTreeSet<usize> = BTreeSet::new();
                if !self.faces[g].is_plane() {
                    for h in self.boundary[g].iter().flatten() {
                        if !once.insert(h.piece) {
                            seams.insert(h.piece);
                        }
                    }
                }
                for h in self.boundary[g].iter().flatten() {
                    if seams.contains(&h.piece) {
                        continue;
                    }
                    if matches!(self.locate_piece(f, h.piece), Where::Inside(_)) {
                        cuts[f].insert(h.piece);
                    }
                }
            }
        }
        // A face's own boundary pieces are not its cuts. A cut along a
        // curved face's seam is its seam piece, which the face's loop already
        // runs both ways: its chart's slit, which bounds the regions either
        // side of it as the cut would. A loop that is only such a slit bounds
        // nothing by itself and is not drawn: there the cut stays.
        for f in 0..n {
            let once: BTreeSet<usize> = self.boundary[f]
                .iter()
                .flat_map(|l| arrange::without_spikes(l.clone()))
                .map(|h| h.piece)
                .collect();
            cuts[f].retain(|p| !once.contains(p));
        }
        self.cuts = cuts;
        for f in 0..n {
            self.sphere_chart(f);
        }
        Ok(())
    }

    /// Kept edge `eid` of operand `side` as a half-edge, run from its start
    /// vertex where `fwd`.
    fn kept_half(&self, side: usize, eid: u32, fwd: bool) -> Option<Half> {
        let e = self.kept[side].get(&eid)?;
        let along = fwd == e.forward;
        let (from, to) = if along { e.ends } else { (e.ends.1, e.ends.0) };
        Some(Half {
            piece: e.piece,
            from,
            to,
            fwd: along,
        })
    }

    /// A face bounded in its chart (a plane's, a cylinder's and a cone's: the
    /// chart is one-to-one onto the plane and the face is finite) keeps its
    /// material on the left of a loop exactly when the loop runs
    /// counter-clockwise at an even depth of nesting among the face's loops
    /// and clockwise at an odd one: the outer boundary round, each hole the
    /// other way. The model's loops are turned to that where they run the
    /// other way: the chart is seen from the face's outward side, while the
    /// kernel's own operations draw a loop round the surface's normal, so a
    /// bore's runs against it (the apex cone's rim, and the cap that shares
    /// it, do too). A loop's depth is read at the middle of its
    /// polygon's first side, which no other loop of a valid face passes
    /// through.
    fn orient_bounded_loops(&mut self, f: usize) {
        let polys: Vec<(Vec<Vector2>, f64)> = {
            let geo = self.geo(f);
            self.boundary[f]
                .iter()
                .map(|l| (arrange::loop_polygon(&geo, l), arrange::loop_area(&geo, l)))
                .collect()
        };
        for (i, (poly, area)) in polys.iter().enumerate() {
            let (Some(&a), Some(&b)) = (poly.first(), poly.get(1)) else {
                continue;
            };
            let q = Vector2::new(0.5 * (a.x + b.x), 0.5 * (a.y + b.y));
            let depth = polys
                .iter()
                .enumerate()
                .filter(|&(j, (other, _))| j != i && arrange::inside_polygon(other, q))
                .count();
            let ccw = *area > 0.0;
            if ccw != (depth % 2 == 0) {
                let l = &mut self.boundary[f][i];
                l.reverse();
                for h in l.iter_mut() {
                    *h = h.reversed();
                }
            }
        }
    }

    /// A sphere face's chart: projected from the point of the sphere
    /// farthest from every piece on the face, of a few directions tried;
    /// its unbounded region is the face's where that point is inside it.
    fn sphere_chart(&mut self, f: usize) {
        let face = &self.faces[f];
        let (frame, radius) = match face.surface {
            AnalyticSurface::Sphere { frame, radius } => (frame, radius),
            // Chosen on the unit sphere it is taken onto.
            AnalyticSurface::Revolved { frame, meridian } if meridian.closed() => (frame, 1.0),
            _ => return,
        };
        let mut on: Vec<Point3> = Vec::new();
        let pieces = self.boundary[f]
            .iter()
            .flatten()
            .map(|h| h.piece)
            .chain(self.cuts[f].iter().copied());
        for p in pieces {
            on.extend(self.shapes[p].samples.iter().copied());
        }
        if let AnalyticSurface::Revolved { frame, meridian } = face.surface {
            for p in &mut on {
                *p = frame.origin + chart::onto_ball(&frame, &meridian, *p);
            }
            // A tip of the face is on its boundary, with no edge there.
            for tip in [frame.z, -frame.z] {
                let at = chart::off_ball(&frame, &meridian, tip);
                if matches!(face.dom.locate(at), Where::Boundary) {
                    on.push(frame.origin + tip);
                }
            }
        }
        let mut dirs: Vec<Vector3> = vec![frame.z, -frame.z, frame.x, -frame.x, frame.y, -frame.y];
        dirs.extend(
            classify::DIRECTIONS
                .iter()
                .map(|d| Vector3::new(d[0], d[1], d[2]))
                .filter_map(|d| super::surface::unit(d)),
        );
        let clearance = |d: &Vector3| {
            let pole = frame.origin + *d * radius;
            on.iter()
                .map(|q| q.distance(&pole))
                .fold(f64::INFINITY, f64::min)
        };
        let d = dirs
            .into_iter()
            .max_by(|a, b| clearance(a).total_cmp(&clearance(b)))
            .unwrap_or(frame.z);
        let side = if face.dom.reversed { -1.0 } else { 1.0 };
        let chart = Chart::sphere(frame.origin, radius, d).oriented(
            frame.origin - d * radius,
            -d * side,
            1e-3 * radius,
        );
        let chart = match face.surface {
            AnalyticSurface::Revolved { frame, meridian } => chart.standing_for(frame, meridian),
            _ => chart,
        };
        let unbounded = chart
            .pole()
            .is_some_and(|pole| matches!(face.dom.locate(pole), Where::Inside(_)));
        let face = &mut self.faces[f];
        face.chart = chart;
        face.unbounded = unbounded;
    }

    /// Where piece `p` lies in face `f`: as its middle does (springrep's
    /// `locate_piece`, without its exact side for a piece whose middle lies
    /// within the tolerance of the boundary but not along one trim).
    fn locate_piece(&self, f: usize, p: usize) -> Where {
        match self.piece_mid(p) {
            Some(mid) => self.faces[f].dom.locate(mid),
            None => Where::Outside,
        }
    }

    /// The pieces drawn in face `f`'s chart.
    fn geo(&self, f: usize) -> ChartGeo<'_> {
        ChartGeo {
            chart: self.faces[f].chart,
            shapes: &self.shapes,
            points: self.pool_points(),
        }
    }

    fn pool_points(&self) -> &[Point3] {
        self.pool.points()
    }

    /// The refusal of face `f`, whose graph could not be traced.
    fn unsplit(&self, f: usize, e: arrange::ArrangeError) -> GeneralBooleanError {
        GeneralBooleanError::Split {
            solid: self.solids[self.faces[f].side],
            face: self.faces[f].id,
            what: e.what(),
        }
    }

    /// Stage 5: face `f`'s regions, and which is its chart's unbounded one.
    pub(crate) fn regions(&self, f: usize) -> Result<(Vec<Region>, Option<usize>)> {
        let cuts: Vec<Half> = self.cuts[f]
            .iter()
            .filter_map(|&p| {
                let (a, b) = self.ends(p)?;
                Some(Half {
                    piece: p,
                    from: a,
                    to: b,
                    fwd: true,
                })
            })
            .collect();
        if matches!(self.faces[f].chart, Chart::Torus { .. }) {
            return self.torus_regions(f, cuts);
        }
        arrange::split_on(
            &self.geo(f),
            self.boundary[f].clone(),
            cuts,
            self.faces[f].unbounded,
        )
        .map_err(|e| self.unsplit(f, e))
    }

    /// Stage 5 on a torus face, traced in its annulus chart
    /// ([`Chart::Torus`]): a half that ends at a vertex on the chart's cut
    /// ends at the vertex's inner image (its own id) where the piece leaves
    /// the vertex past the cut (`u′` near 0), at its outer image (the id a
    /// pool's length on) where it leaves before it (`u′` near 2π); a boundary
    /// half lying along the cut takes the images its loop's neighbours lead
    /// to. The regions come back with the vertices' own ids.
    fn torus_regions(&self, f: usize, cuts: Vec<Half>) -> Result<(Vec<Region>, Option<usize>)> {
        let geo = self.geo(f);
        let big = self.pool_points().len();
        // Of piece `p`'s samples from its start (or end) inward, the first
        // clear of the cut: whether it lies before the cut (the outer image);
        // `None` for a piece along the cut.
        let leaves_outer = |p: usize, from_start: bool| -> Option<bool> {
            let s = &self.shapes[p];
            let n = s.samples.len();
            (1..n).find_map(|k| {
                let q = s.samples[if from_start { k } else { n - 1 - k }];
                if geo.on_cut(q) {
                    return None;
                }
                geo.chart
                    .torus_angles(q)
                    .map(|(up, _)| up > std::f64::consts::PI)
            })
        };
        // A half's end at vertex `v`, `start` for its first: `None` where
        // the vertex is on the cut and the piece runs along it.
        let end_id = |h: &Half, v: usize, start: bool| -> Option<usize> {
            if !geo.on_cut(self.point(v)) {
                return Some(v);
            }
            // The half's start is its piece's start when it runs forward.
            let outer = leaves_outer(h.piece, start == h.fwd)?;
            Some(if outer { v + big } else { v })
        };
        let unresolved = || {
            GeneralBooleanError::Arrangement("a torus face's boundary lies along its chart's cut")
        };
        let mut boundary: Vec<Vec<Half>> = Vec::with_capacity(self.boundary[f].len());
        for lp in &self.boundary[f] {
            let m = lp.len();
            let mut ends: Vec<(Option<usize>, Option<usize>)> = lp
                .iter()
                .map(|h| (end_id(h, h.from, true), end_id(h, h.to, false)))
                .collect();
            // Along the cut: each end as its neighbour's, and a half lying
            // along it on one image all its length.
            let image_of = |id: usize, v: usize| if id >= big { v + big } else { v };
            for _ in 0..m {
                let mut changed = false;
                for i in 0..m {
                    match ends[i] {
                        (Some(a), None) => {
                            ends[i].1 = Some(image_of(a, lp[i].to));
                            changed = true;
                        }
                        (None, Some(b)) => {
                            ends[i].0 = Some(image_of(b, lp[i].from));
                            changed = true;
                        }
                        _ => {}
                    }
                    let (prev, next) = ((i + m - 1) % m, (i + 1) % m);
                    if ends[i].0.is_none() {
                        if let Some(t) = ends[prev].1 {
                            ends[i].0 = Some(t);
                            changed = true;
                        }
                    }
                    if ends[i].1.is_none() {
                        if let Some(t) = ends[next].0 {
                            ends[i].1 = Some(t);
                            changed = true;
                        }
                    }
                }
                if !changed {
                    break;
                }
            }
            let mut halves = Vec::with_capacity(m);
            for (h, e) in lp.iter().zip(&ends) {
                let (Some(from), Some(to)) = *e else {
                    return Err(unresolved());
                };
                halves.push(Half {
                    piece: h.piece,
                    from,
                    to,
                    fwd: h.fwd,
                });
            }
            boundary.push(halves);
        }
        let mut lifted_cuts = Vec::with_capacity(cuts.len());
        for c in &cuts {
            let (Some(from), Some(to)) = (end_id(c, c.from, true), end_id(c, c.to, false)) else {
                return Err(GeneralBooleanError::Arrangement(
                    "a cut of a torus face runs along its chart's cut",
                ));
            };
            lifted_cuts.push(Half {
                piece: c.piece,
                from,
                to,
                fwd: c.fwd,
            });
        }
        let (regions, open) = arrange::split_on(&geo, boundary, lifted_cuts, false)
            .map_err(|e| self.unsplit(f, e))?;
        let own = |v: usize| if v >= big { v - big } else { v };
        Ok((
            regions
                .into_iter()
                .map(|r| {
                    r.into_iter()
                        .map(|l| {
                            l.into_iter()
                                .map(|h| Half {
                                    piece: h.piece,
                                    from: own(h.from),
                                    to: own(h.to),
                                    fwd: h.fwd,
                                })
                                .collect()
                        })
                        .collect()
                })
                .collect(),
            open,
        ))
    }

    /// The faces of operand `side` as a ray reads them.
    fn ray_faces(&self, side: usize) -> Vec<RayFace<'_>> {
        let whole = self
            .whole
            .iter()
            .filter(move |f| f.side == side)
            .map(|f| (f.bbox, RaySurface::Whole));
        let sheets = self
            .sheets
            .iter()
            .filter(move |f| f.side() == side)
            .map(|f| {
                let surface = match f.trimmed(&f.boundary) {
                    Some(t) => RaySurface::Freeform(Box::new(move |p, d| t.crossings(p, d))),
                    None => RaySurface::Whole,
                };
                (f.bbox(), surface)
            });
        let whole = whole.chain(sheets).map(|(bbox, surface)| RayFace {
            surface,
            bbox: padded(bbox, tol::LINEAR),
            locate: Box::new(|_| Where::Boundary),
        });
        self.sides(side)
            .map(|i| {
                let f = &self.faces[i];
                let surface = match f.surface {
                    AnalyticSurface::Cylinder { frame, radius } => RaySurface::Cylinder {
                        o: frame.origin,
                        z: frame.z,
                        r: radius,
                    },
                    AnalyticSurface::Sphere { frame, radius } => RaySurface::Sphere {
                        c: frame.origin,
                        r: radius,
                    },
                    AnalyticSurface::Cone { frame, half_angle } => RaySurface::Cone {
                        apex: frame.origin,
                        z: frame.z,
                        sin: half_angle.sin(),
                        cos: half_angle.cos(),
                    },
                    AnalyticSurface::Torus { .. } => RaySurface::Torus(f.surface),
                    AnalyticSurface::Revolved { .. } => RaySurface::Turned(f.surface),
                    AnalyticSurface::Helicoid { .. } => RaySurface::Helicoid(f.surface),
                    AnalyticSurface::Plane { .. } => RaySurface::Plane {
                        origin: f.origin,
                        normal: f.normal,
                    },
                };
                RayFace {
                    surface,
                    bbox: padded(f.bbox, tol::LINEAR),
                    locate: Box::new(move |p| f.dom.locate(p)),
                }
            })
            .chain(whole)
            .collect()
    }

    /// Whether a region of `f` lies inside the other operand, read
    /// where one of its cuts crosses the inside of a face of that operand:
    /// the region runs into it when the direction into the region, square
    /// to the cut in its face, opposes that face's outward normal
    /// (springrep's `local_class`). `None` where no cut decides.
    fn local_class(&self, f: Member, region: &Region) -> Option<bool> {
        for h in region.iter().flatten() {
            let piece = self.split.pieces.get(h.piece)?;
            for o in &piece.origins {
                let Origin::Branch(k) = *o else { continue };
                let Some(&(fa, fb)) = self.cut_pairs.get(k) else {
                    continue;
                };
                let g = if fa == f {
                    fb
                } else if fb == f {
                    fa
                } else {
                    continue;
                };
                let Some(mid) = self.piece_mid(h.piece) else {
                    continue;
                };
                if !matches!(self.locate_on(g, h.piece), Ok(Where::Inside(_))) {
                    continue;
                }
                let shape = &self.shapes[h.piece];
                let travel = if shape.straight {
                    self.point(h.to) - self.point(h.from)
                } else if h.fwd {
                    shape.mid_tangent()
                } else {
                    -shape.mid_tangent()
                };
                let into = self.outward_on(f, mid)?.cross(&travel);
                let len = into.magnitude();
                if len <= 0.0 {
                    continue;
                }
                let s = into.dot(&self.outward_on(g, mid)?) / len;
                if s.abs() >= LOCAL_SINE {
                    return Some(s < 0.0);
                }
            }
        }
        None
    }

    /// A point inside a region of face `f`: on its chart's unbounded region,
    /// the chart's pole, which lies clear of every piece on the face.
    fn probe(&self, f: usize, region: &Region, unbounded: bool) -> Option<Point3> {
        self.probes(f, region, unbounded).into_iter().next()
    }

    /// Points inside a region of face `f`, the one farthest from its loops
    /// first ([`Work::probe`]), then the others a scan finds, for a probe
    /// that lands where the other operand touches the face and no ray from
    /// it can be read. The scan reads the loops as they are drawn, in chords,
    /// and a wavy edge may pass a chord's far side: only a point the face's
    /// own curves hold is one. Where none is, the region may be thinner than
    /// its chords stand off it, and is drawn along its arcs. None may be.
    fn probes(&self, f: usize, region: &Region, unbounded: bool) -> Vec<Point3> {
        let face = &self.faces[f];
        if unbounded {
            if let Some(pole) = face.chart.pole() {
                return Some(pole).filter(|&p| face.holds(p)).into_iter().collect();
            }
        }
        let geo = self.geo(f);
        let held = |found: Vec<(Vector2, f64)>| {
            found
                .into_iter()
                .map(move |(q, _)| face.chart.inverse(q))
                .filter(move |&p| face.holds(p))
                .take(PROBES)
        };
        let scan = |draw: &dyn Fn(&[Half]) -> Vec<Vector2>| -> Vec<Point3> {
            let polys: Vec<Vec<Vector2>> = region.iter().map(|l| draw(l)).collect();
            held(arrange::interior_points(&polys))
                .chain(held(arrange::spread_points(&polys)))
                .collect()
        };
        let found = scan(&|l| super::piece::loop_polygon(&geo, l));
        if found.is_empty() {
            return scan(&|l| super::piece::followed_polygon(&geo, l));
        }
        found
    }

    /// Stage 6: the class of a region of face `f`, and the point it was
    /// read at.
    fn classify(
        &self,
        f: usize,
        region: &Region,
        unbounded: bool,
        other: &[RayFace],
    ) -> Result<(Class, Point3)> {
        let undecided = || GeneralBooleanError::Undecided {
            face: self.faces[f].id,
        };
        let told = |what: &str| {
            let ends = region.iter().map(|l| {
                let at = l.iter().map(|h| (h.piece, self.point(h.from)));
                at.collect::<Vec<_>>()
            });
            let ends: Vec<_> = ends.collect();
            tracing::debug!("a piece of face {} {what}: {ends:?}", self.faces[f].id);
        };
        let p = self.probe(f, region, unbounded).ok_or_else(|| {
            told("holds no point");
            undecided()
        })?;
        let face = &self.faces[f];
        for &g in &self.coplanar[f] {
            let gf = &self.faces[g];
            let on = match gf.dom.locate(p) {
                Where::Inside(_) => true,
                // The region is thinner than twice the tolerance here. It was
                // cut along every stretch of the partner's boundary that
                // crosses it, so its interior lies wholly on one side: the
                // exact one.
                Where::Boundary => gf.dom.winding(gf.dom.surface.project(p)) != 0,
                Where::Outside => false,
            };
            if on {
                return Ok((
                    Class::On {
                        same: face.outward_at(p).dot(&gf.outward_at(p)) > 0.0,
                    },
                    p,
                ));
            }
        }
        if let Some(inside) = self.local_class(Member::Face(f), region) {
            return Ok((if inside { Class::In } else { Class::Out }, p));
        }
        if let Some(inside) = classify::contains(other, p) {
            return Ok((if inside { Class::In } else { Class::Out }, p));
        }
        // Every ray from the first probe was ambiguous: it lies where the
        // other operand touches the face. The region's other probes.
        for q in self.probes(f, region, unbounded).into_iter().skip(1) {
            if let Some(inside) = classify::contains(other, q) {
                return Ok((if inside { Class::In } else { Class::Out }, q));
            }
        }
        told("has no ray that tells its side");
        Err(undecided())
    }

    /// Stages 5 to 7: every face split, each region classified and kept or
    /// dropped. Also returns each face's account.
    pub(crate) fn select(&self, op: BooleanOp) -> Result<(Selected, Vec<FaceSplit>)> {
        let rays = [self.ray_faces(0), self.ray_faces(1)];
        let reach: [(Point3, Point3); 2] = [0, 1].map(|s| {
            let mut bb = EMPTY_BOX;
            for i in self.sides(s) {
                grow(&mut bb, self.faces[i].bbox.0);
                grow(&mut bb, self.faces[i].bbox.1);
            }
            for w in self.whole.iter().filter(|w| w.side == s) {
                grow(&mut bb, w.bbox.0);
                grow(&mut bb, w.bbox.1);
            }
            for f in self.sheets.iter().filter(|f| f.side() == s) {
                grow(&mut bb, f.bbox().0);
                grow(&mut bb, f.bbox().1);
            }
            padded(bb, tol::LINEAR)
        });
        let mut split = Vec::with_capacity(self.faces.len());
        for f in 0..self.faces.len() {
            split.push(self.regions(f)?);
        }
        let on_sheets = self.sheet_regions()?;
        let (known, of_sheets, taken_whole) = self.sides_of(&split, &on_sheets, &reach, &rays)?;
        let mut kept = Vec::new();
        let mut accounts = Vec::new();
        for ((f, (regions, open)), known) in split.into_iter().enumerate().zip(known) {
            let face = &self.faces[f];
            let apart = !overlap(&padded(face.bbox, tol::LINEAR), &reach[1 - face.side]);
            let mut classes = Vec::with_capacity(regions.len());
            let mut insides = Vec::with_capacity(regions.len());
            for ((ri, region), (class, inside)) in regions.iter().enumerate().zip(known) {
                let unbounded = open == Some(ri);
                tracing::trace!(
                    "face {} of operand {}: a piece is {class:?} at {inside:?}: {:?}",
                    face.id,
                    face.side,
                    region
                        .iter()
                        .map(|l| l.iter().map(|h| (h.piece, h.fwd, self.point(h.from))))
                        .map(Iterator::collect::<Vec<_>>)
                        .collect::<Vec<_>>()
                );
                classes.push(class);
                insides
                    .push((!(apart && face.is_plane())).then(|| (inside, face.outward_at(inside))));
                let Some(flip) = choose(op, face.side, class) else {
                    continue;
                };
                let mut out = KeptFace {
                    surface: face.surface,
                    chart: face.chart,
                    origin: face.origin,
                    normal: face.normal,
                    e1: face.e1,
                    e2: face.e2,
                    loops: region.clone(),
                    from: (face.side, face.id),
                    flipped: false,
                    reversed: face.dom.reversed,
                    inside,
                    unbounded,
                    parts: vec![Part {
                        from: (face.side, face.id),
                        cut: !self.cuts[f].is_empty(),
                        centre: loop_centre(region, |v| self.point(v)),
                        area: 0.0,
                    }],
                    whole: None,
                };
                if flip {
                    out.flip();
                }
                kept.push(out);
            }
            accounts.push(self.account(f, &regions, classes, insides));
        }
        for (s, (regions, known)) in on_sheets.iter().zip(of_sheets).enumerate() {
            for (region, (class, inside)) in regions.iter().zip(known) {
                let Some(flip) = choose(op, self.sheets[s].side(), class) else {
                    continue;
                };
                let mut out = self.kept_sheet(s, region, inside)?;
                if flip {
                    out.flip();
                }
                kept.push(out);
            }
        }
        for (w, class) in self.whole.iter().zip(taken_whole) {
            let Some(flip) = choose(op, w.side, class) else {
                continue;
            };
            let mut out = self.kept_whole(w);
            if flip {
                out.flip();
            }
            kept.push(out);
        }
        let points = (0..self.pool.len()).map(|v| self.point(v)).collect();
        let pieces = self
            .split
            .pieces
            .iter()
            .map(|p| p.ends.unwrap_or((usize::MAX, usize::MAX)))
            .collect();
        Ok((
            Selected {
                points,
                pieces,
                shapes: self.shapes.clone(),
                faces: kept,
            },
            accounts,
        ))
    }

    /// Face `w` as the result takes it.
    fn kept_whole(&self, w: &WholeFace) -> KeptFace {
        let loops = self.whole_loops(w);
        let inside = loops
            .iter()
            .flatten()
            .find_map(|h| self.piece_mid(h.piece))
            .unwrap_or(w.bbox.0);
        let (e1, e2, normal) = (Vector3::X, Vector3::Y, Vector3::Z);
        KeptFace {
            surface: AnalyticSurface::Plane {
                frame: Frame {
                    origin: inside,
                    x: e1,
                    y: e2,
                    z: normal,
                },
            },
            chart: Chart::Plane {
                origin: inside,
                e1,
                e2,
            },
            origin: inside,
            normal,
            e1,
            e2,
            from: (w.side, w.id),
            flipped: false,
            reversed: false,
            inside,
            unbounded: false,
            parts: vec![Part {
                from: (w.side, w.id),
                cut: false,
                centre: loop_centre(&loops, |v| self.point(v)),
                area: 0.0,
            }],
            loops,
            whole: Some(Whole {
                share: w.share.clone(),
                bbox: w.bbox,
                cut: false,
                ray: None,
            }),
        }
    }

    fn whole_loops(&self, w: &WholeFace) -> Vec<Vec<Half>> {
        w.loops
            .iter()
            .map(|l| {
                l.iter()
                    .filter_map(|&(e, fwd)| self.kept_half(w.side, e, fwd))
                    .collect()
            })
            .collect()
    }

    /// Stage 6 over every region of every face, and every face taken whole:
    /// each region's class and the point it was read at. What neither a cut
    /// nor a ray decides takes the class of a region or face of its own
    /// operand across an edge that lies off the other operand: the two are on
    /// one side of it.
    #[allow(clippy::type_complexity)] // Reason: one use, named by the doc above.
    fn sides_of(
        &self,
        split: &[(Vec<Region>, Option<usize>)],
        on_sheets: &[Vec<Region>],
        reach: &[(Point3, Point3); 2],
        rays: &[Vec<RayFace>; 2],
    ) -> Result<(
        Vec<Vec<(Class, Point3)>>,
        Vec<Vec<(Class, Point3)>>,
        Vec<Class>,
    )> {
        // Regions first, the sheets' after the others', then the faces taken
        // whole.
        let mut sides: Vec<usize> = Vec::new();
        let mut ids: Vec<FaceId> = Vec::new();
        let mut classes: Vec<Option<Class>> = Vec::new();
        let mut at: Vec<Point3> = Vec::new();
        let mut round: Vec<Vec<usize>> = Vec::new();
        for (f, (regions, open)) in split.iter().enumerate() {
            let face = &self.faces[f];
            let apart = !overlap(&padded(face.bbox, tol::LINEAR), &reach[1 - face.side]);
            for (ri, region) in regions.iter().enumerate() {
                let unbounded = *open == Some(ri);
                let undecided = GeneralBooleanError::Undecided { face: face.id };
                let (class, inside) = if apart {
                    // Only a curved face keeps its interior point.
                    let p = if face.is_plane() {
                        face.origin
                    } else {
                        self.probe(f, region, unbounded).ok_or(undecided)?
                    };
                    (Some(Class::Out), p)
                } else {
                    match self.classify(f, region, unbounded, &rays[1 - face.side]) {
                        Ok((class, p)) => (Some(class), p),
                        Err(e @ GeneralBooleanError::Undecided { .. }) => {
                            (None, self.probe(f, region, unbounded).ok_or(e)?)
                        }
                        Err(e) => return Err(e),
                    }
                };
                sides.push(face.side);
                ids.push(face.id);
                classes.push(class);
                at.push(inside);
                round.push(region.iter().flatten().map(|h| h.piece).collect());
            }
        }
        for (s, regions) in on_sheets.iter().enumerate() {
            let side = self.sheets[s].side();
            for region in regions {
                let (class, inside) =
                    self.sheet_class(s, region, &reach[1 - side], &rays[1 - side])?;
                sides.push(side);
                ids.push(self.sheets[s].id());
                classes.push(class);
                at.push(inside);
                round.push(region.iter().flatten().map(|h| h.piece).collect());
            }
        }
        for w in &self.whole {
            let apart = !overlap(&padded(w.bbox, tol::LINEAR), &reach[1 - w.side]);
            sides.push(w.side);
            ids.push(w.id);
            classes.push(apart.then_some(Class::Out));
            at.push(w.bbox.0);
            round.push(
                self.whole_loops(w)
                    .iter()
                    .flatten()
                    .map(|h| h.piece)
                    .collect(),
            );
        }
        if classes.iter().any(Option::is_none) {
            self.spread(&sides, &round, &mut classes);
        }
        // A face taken whole that no neighbour tells of: a point of one of
        // its edges, clear of the other operand as it is.
        let regions = classes.len() - self.whole.len();
        for (i, w) in self.whole.iter().enumerate() {
            if classes[regions + i].is_some() {
                continue;
            }
            let inside = round[regions + i]
                .iter()
                .filter_map(|&p| self.piece_mid(p))
                .find_map(|p| classify::contains(&rays[1 - w.side], p));
            if let Some(inside) = inside {
                classes[regions + i] = Some(if inside { Class::In } else { Class::Out });
                self.spread(&sides, &round, &mut classes);
            }
        }
        let mut decided = Vec::with_capacity(classes.len());
        for (class, &face) in classes.iter().zip(&ids) {
            decided.push(class.ok_or(GeneralBooleanError::Undecided { face })?);
        }
        let whole = decided.split_off(regions);
        let mut each = decided.into_iter().zip(at);
        let mut counted = |n: usize| each.by_ref().take(n).collect::<Vec<_>>();
        let of_faces = split.iter().map(|(r, _)| counted(r.len())).collect();
        let of_sheets = on_sheets.iter().map(|r| counted(r.len())).collect();
        Ok((of_faces, of_sheets, whole))
    }

    /// Gives every undecided member the class of one of its own operand's
    /// that shares a piece with it, where the piece lies off the other
    /// operand's faces, until none is left that can be told so.
    fn spread(&self, sides: &[usize], round: &[Vec<usize>], classes: &mut [Option<Class>]) {
        let mut users: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
        for (i, (side, pieces)) in sides.iter().zip(round).enumerate() {
            for &p in pieces {
                users.entry((*side, p)).or_default().push(i);
            }
        }
        let off =
            |side: usize, p: usize| {
                // An edge taken whole, cut by nothing.
                self.split.pieces[p].base == usize::MAX
                    || (
                        self.split.pieces[p].origins.iter().all(
                            |o| matches!(o, Origin::Edge(e) if self.edges[side].contains_key(e)),
                        ) && self
                            .sides(1 - side)
                            .all(|g| self.locate_piece(g, p) == Where::Outside)
                        // No edge comes near the other operand's sheets: `take`.
                    )
            };
        let mut open: Vec<usize> = (0..classes.len())
            .filter(|&i| matches!(classes[i], Some(Class::In | Class::Out)))
            .collect();
        while let Some(i) = open.pop() {
            for &p in &round[i] {
                let Some(us) = users.get(&(sides[i], p)) else {
                    continue;
                };
                if us.iter().all(|&j| classes[j].is_some()) || !off(sides[i], p) {
                    continue;
                }
                for &j in us {
                    if classes[j].is_none() {
                        classes[j] = classes[i];
                        open.push(j);
                    }
                }
            }
        }
    }

    fn account(
        &self,
        f: usize,
        regions: &[Region],
        classes: Vec<Class>,
        insides: Vec<Option<(Point3, Vector3)>>,
    ) -> FaceSplit {
        let geo = self.geo(f);
        let poly = |l: &Vec<Half>| -> Vec<Vector2> { super::piece::loop_polygon(&geo, l) };
        let area = self.boundary[f]
            .iter()
            .map(|l| arrange::polygon_area(&poly(l)))
            .sum();
        FaceSplit {
            side: self.faces[f].side,
            face: self.faces[f].id,
            area,
            regions: regions
                .iter()
                .map(|r| r.iter().map(&poly).collect())
                .collect(),
            halves: regions
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|l| l.iter().map(|h| (h.piece, h.from, h.to)).collect())
                        .collect()
                })
                .collect(),
            boundary: {
                let mut b: Vec<usize> =
                    self.boundary[f].iter().flatten().map(|h| h.piece).collect();
                b.sort_unstable();
                b.dedup();
                b
            },
            cuts: self.cuts[f].iter().copied().collect(),
            classes,
            insides,
        }
    }

    /// Whether a plane touches a cylinder or a sphere: a contact that cuts
    /// nothing, after which the result is checked before it is returned.
    pub(crate) fn tangent(&self) -> bool {
        self.tangent
    }

    /// Whether two curved faces cut each other: the result is checked
    /// before it is returned.
    pub(crate) fn curved(&self) -> bool {
        self.curved
    }

    /// Whether two coaxial cylinders' radii differ by a hair
    /// ([`thin_sleeve`]): the result is checked before it is returned.
    pub(crate) fn thin(&self) -> bool {
        self.thin
    }

    /// The overlaps of two curved faces taken as contacts: how deep each is,
    /// in mm, and where.
    pub(crate) fn taken_as_contact(&self) -> &[(f64, Point3)] {
        &self.taken
    }

    /// Whether the operands meet anywhere: a face cut, or a coplanar pair.
    pub(crate) fn touches(&self) -> bool {
        self.cuts.iter().any(|c| !c.is_empty()) || self.coplanar.iter().any(|c| !c.is_empty())
    }
}

/// The box both faces reach, widened so that a branch runs out of it clear of
/// both.
fn common(x: &OpFace, y: &OpFace) -> (Point3, Point3) {
    let size = x
        .bbox
        .0
        .distance(&x.bbox.1)
        .min(y.bbox.0.distance(&y.bbox.1));
    padded(
        (x.bbox.0.max(&y.bbox.0), x.bbox.1.min(&y.bbox.1)),
        1e-3 * size + 4.0 * tol::BAND,
    )
}

/// Whether a branch of two curved faces' intersection is one the pipeline
/// writes exactly: a line, a circle, an ellipse, or a swept branch that
/// lies on both surfaces to rounding (not bent onto a node).
fn curved_branch_taken(c: &BranchCurve) -> bool {
    match c {
        BranchCurve::Line(_) | BranchCurve::Circle(_) | BranchCurve::Ellipse(_) => true,
        BranchCurve::Swept(b) => b.is_exact(),
        BranchCurve::Solved(_) | BranchCurve::Spiral(_) => true,
        _ => false,
    }
}

/// Two faces of which one is a thread's flank, by the closed forms over the
/// window its face fills; with the ends of the open curves both faces' boxes
/// reach, as [`Work::curved_pair`] gives them.
fn thread_pair(x: &OpFace, y: &OpFace) -> Result<(Vec<Branch>, Vec<Point3>)> {
    let part = |f: &OpFace| ssi::threads::Part {
        surface: f.surface,
        u: (f.dom.lo.x, f.dom.hi.x),
        v: (f.dom.lo.y, f.dom.hi.y),
        bbox: f.bbox,
    };
    let (own, other) = if matches!(x.surface, AnalyticSurface::Helicoid { .. }) {
        (x, y)
    } else {
        (y, x)
    };
    let met = ssi::threads::intersect(&part(own), &part(other))?;
    let (pb, cb) = (padded(x.bbox, tol::BAND), padded(y.bbox, tol::BAND));
    let reached = |p: &Point3| overlap(&(*p, *p), &pb) && overlap(&(*p, *p), &cb);
    let mut points = Vec::new();
    let mut out = Vec::with_capacity(met.len());
    for b in met {
        if let (BranchCurve::Spiral(_), Some(ends)) = (&b.curve, b.ends) {
            points.extend(ends.iter().filter(|p| reached(p)).copied());
        }
        out.push(Branch {
            range: b.range(),
            curve: b.curve,
            closed: b.closed,
        });
    }
    Ok((out, points))
}

/// The line where the planes of faces `x` and `y` meet, over the pair's
/// boxes; `None` for parallel planes.
fn plane_line(x: &OpFace, y: &OpFace) -> Option<Line> {
    let d = x.normal.cross(&y.normal);
    let sin = d.magnitude();
    if sin <= 1e-12 {
        return None;
    }
    let d = d * (1.0 / sin);
    // From the middle of the pair's box, projected into the first plane,
    // square to the line within that plane to the second: its distance from
    // the second plane over the sine. Solving the two plane equations
    // together loses every digit the planes share when they nearly
    // coincide.
    let m = (x.bbox.0 + x.bbox.1 + y.bbox.0 + y.bbox.1) * 0.25;
    let c = m - x.normal * x.normal.dot(&(m - x.origin));
    let w = x.normal.cross(&d);
    let p = c + w * (y.normal.dot(&(c - y.origin)) / sin);
    let mut bb = x.bbox;
    grow(&mut bb, y.bbox.0);
    grow(&mut bb, y.bbox.1);
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for cx in [bb.0.x, bb.1.x] {
        for cy in [bb.0.y, bb.1.y] {
            for cz in [bb.0.z, bb.1.z] {
                let t = (Vector3::new(cx, cy, cz) - p).dot(&d);
                lo = lo.min(t);
                hi = hi.max(t);
            }
        }
    }
    let pad = 1.0 + (hi - lo);
    let (lo, hi) = (lo - pad, hi + pad);
    if !(lo.is_finite() && hi.is_finite()) {
        return None;
    }
    Some(Line::new(p + d * lo, p + d * hi))
}

/// Face `fid` of operand `side` (solid `solid`), read: refused unless its
/// surface is one of the five, and a torus face unless its annulus chart has
/// a meridian to be cut along ([`torus_cut`]).
fn read_face<'m>(
    model: &'m BRepModel,
    side: usize,
    solid: SolidId,
    fid: FaceId,
) -> Result<OpFace<'m>> {
    let face = model
        .faces
        .get(fid)
        .ok_or(GeneralBooleanError::Missing("face"))?;
    let ks = model
        .surfaces
        .get(face.surface_id)
        .ok_or(GeneralBooleanError::Missing("surface"))?;
    let unsupported = |kind: &'static str| GeneralBooleanError::UnsupportedSurface {
        solid,
        face: fid,
        kind,
    };
    let surface = super::recognise::recognise(ks).map_err(|_| unsupported(ks.type_name()))?;
    let dom = face_domain(model, fid)?;
    let frame = *surface.frame();
    let (normal, e1, e2) = match surface {
        AnalyticSurface::Plane { .. } => {
            let normal = if dom.reversed { -frame.z } else { frame.z };
            (normal, frame.x, normal.cross(&frame.x))
        }
        _ => (Vector3::ZERO, frame.x, frame.y),
    };
    let mut loops = Vec::new();
    let mut bbox = EMPTY_BOX;
    for &lid in std::iter::once(&face.outer_loop).chain(face.inner_loops.iter()) {
        let lp = model
            .loops
            .get(lid)
            .ok_or(GeneralBooleanError::Missing("loop"))?;
        if lp.edges.is_empty() {
            continue;
        }
        let mut uses = Vec::with_capacity(lp.edges.len());
        for (&e, &fwd) in lp.edges.iter().zip(&lp.orientations) {
            let edge = model
                .edges
                .get(e)
                .ok_or(GeneralBooleanError::Missing("edge"))?;
            for v in [edge.start_vertex, edge.end_vertex] {
                let p = model
                    .vertices
                    .get(v)
                    .ok_or(GeneralBooleanError::Missing("vertex"))?
                    .point();
                grow(&mut bbox, p);
            }
            uses.push((e, fwd));
        }
        loops.push(uses);
    }
    // A curved trim bulges past its vertices; a sphere's whole face has
    // none.
    for t in dom.trims() {
        let straight = t
            .curve
            .as_ref()
            .is_some_and(|c| matches!(c, super::pcurve::TrimCurve::Edge(e) if matches!(e.form, Form::Line { .. })));
        if !straight {
            let (lo, hi) = t.bbox();
            grow(&mut bbox, lo);
            grow(&mut bbox, hi);
        }
    }
    let chart = match surface {
        AnalyticSurface::Plane { .. } => Chart::Plane {
            origin: frame.origin,
            e1,
            e2,
        },
        AnalyticSurface::Cylinder { radius, .. } => {
            let side_sign = if dom.reversed { -1.0 } else { 1.0 };
            let v_mid = 0.5 * (dom.lo.y + dom.hi.y);
            Chart::cylinder(frame, radius, dom.lo.y, dom.hi.y).oriented(
                frame.origin + frame.x * radius + frame.z * v_mid,
                frame.x * side_sign,
                1e-3 * radius,
            )
        }
        AnalyticSurface::Sphere { radius, .. } => {
            let r = Vector3::new(radius, radius, radius);
            grow(&mut bbox, frame.origin - r);
            grow(&mut bbox, frame.origin + r);
            Chart::sphere(frame.origin, radius, frame.z)
        }
        AnalyticSurface::Cone { half_angle, .. } => {
            // A face that reaches its apex (the domain's apex pole) holds
            // it: the box takes it in, which no edge of the face may.
            if dom
                .trims()
                .any(|t| matches!(t.kind, super::domain::TrimKind::Pole { .. }))
            {
                grow(&mut bbox, frame.origin);
            }
            // Oriented at a point of the face's middle height, outward as
            // the face is.
            let side_sign = if dom.reversed { -1.0 } else { 1.0 };
            let s_mid = 0.5 * (dom.lo.y + dom.hi.y).max(0.0);
            let (sa, ca) = half_angle.sin_cos();
            let at = frame.origin + (frame.x * sa + frame.z * ca) * s_mid.max(1e-3);
            Chart::cone(frame, half_angle).oriented(
                at,
                (frame.x * ca - frame.z * sa) * side_sign,
                1e-3 * s_mid.max(1e-3),
            )
        }
        AnalyticSurface::Torus { major, minor, .. } => {
            // A face reaches round its tube past every edge it has: the
            // whole torus's box, which every test it prunes then reads.
            let reach = Vector3::new(major + minor, major + minor, major + minor);
            grow(&mut bbox, frame.origin - reach);
            grow(&mut bbox, frame.origin + reach);
            if major - minor <= tol::LINEAR && reaches_pinch(model, &frame, (major, minor), &loops)
            {
                return Err(unsupported("torus face that reaches where its tube closes"));
            }
            let u_cut = torus_cut(model, &frame, &loops, &dom).ok_or_else(|| {
                unsupported("torus face that winds round its axis with no seam along a meridian")
            })?;
            // Oriented at the point of the chart farthest from the cut, on
            // the tube's outside, outward as the face is.
            let side_sign = if dom.reversed { -1.0 } else { 1.0 };
            let u = u_cut + std::f64::consts::PI;
            let e = frame.x * u.cos() + frame.y * u.sin();
            Chart::torus(frame, major, minor, u_cut).oriented(
                frame.origin + e * (major + minor),
                e * side_sign,
                1e-3 * minor,
            )
        }
        AnalyticSurface::Revolved { meridian, .. } => {
            let bb = super::whole::turned_box(&frame, &meridian, bbox);
            grow(&mut bbox, bb.0);
            grow(&mut bbox, bb.1);
            if meridian.closed() {
                Chart::closed(frame, meridian, frame.z)
            } else {
                let side_sign = if dom.reversed { -1.0 } else { 1.0 };
                let v = 0.5 * (dom.lo.y + dom.hi.y);
                let (nr, nz) = meridian.normal(v);
                Chart::open(
                    frame,
                    meridian,
                    meridian.at(dom.lo.y).1,
                    meridian.at(dom.hi.y).1,
                )
                .oriented(
                    super::revolved::point(&frame, &meridian, frame.x, v),
                    (frame.x * nr + frame.z * nz) * side_sign,
                    1e-3 * meridian.finest(),
                )
            }
        }
        AnalyticSurface::Helicoid { slope, rise, .. } => {
            let form = helicoid_form(&frame, slope, rise);
            let mid = (dom.lo + dom.hi) * 0.5;
            let side_sign = if dom.reversed { -1.0 } else { 1.0 };
            Chart::helicoid(form, mid.y).oriented(
                form.point(mid.x, mid.y),
                form.normal(mid.x, mid.y) * side_sign,
                1e-3 * mid.y,
            )
        }
    };
    Ok(OpFace {
        side,
        id: fid,
        dom,
        surface,
        limited: ks,
        origin: frame.origin,
        normal,
        e1,
        e2,
        loops,
        bbox: padded(bbox, tol::LINEAR),
        chart,
        unbounded: false,
    })
}

/// Whether a face of a torus whose tube closes on its axis (`major` at most
/// `minor`, but for rounding) runs an edge through a point where it does: that
/// point has no angle about the axis, so no chart here draws the face, and it
/// is taken whole or refused.
fn reaches_pinch(
    model: &BRepModel,
    frame: &super::surface::Frame,
    (major, minor): (f64, f64),
    loops: &[Vec<(u32, bool)>],
) -> bool {
    let up = frame.z * ((minor - major) * (minor + major)).max(0.0).sqrt();
    let near = crate::math::Tolerance::from_distance(tol::LINEAR);
    loops.iter().flatten().any(|&(e, _)| {
        let Some(edge) = model.edges.get(e) else {
            return false;
        };
        let Some(curve) = model.curves.get(edge.curve_id) else {
            return false;
        };
        let (a, b) = (edge.param_range.start, edge.param_range.end);
        let slack = 1e-6 * (b - a).abs();
        [frame.origin + up, frame.origin - up].iter().any(|pinch| {
            curve
                .parameters_at_point(pinch, near)
                .iter()
                .any(|&t| t >= a.min(b) - slack && t <= a.max(b) + slack)
        })
    })
}

/// Where a torus face's annulus chart is cut ([`Chart::Torus`]): along the
/// meridian of the face's own seam there (an edge a loop runs both ways
/// whose points all lie at one angle about the axis), else, where the face's
/// angles about the axis leave a gap, along the meridian in the middle of the
/// gap. `None` for a face that winds round the axis with no meridian seam: no
/// meridian is off it, and none is its own.
fn torus_cut(
    model: &BRepModel,
    frame: &super::surface::Frame,
    loops: &[Vec<(u32, bool)>],
    dom: &Domain<'_>,
) -> Option<f64> {
    let angle = |p: Point3| {
        let w = p - frame.origin;
        w.dot(&frame.y).atan2(w.dot(&frame.x))
    };
    for lp in loops {
        for &(e, _) in lp {
            let both =
                lp.iter().any(|&(x, f)| x == e && f) && lp.iter().any(|&(x, f)| x == e && !f);
            if !both {
                continue;
            }
            let Some(edge) = model.edges.get(e) else {
                continue;
            };
            let Some(curve) = model.curves.get(edge.curve_id) else {
                continue;
            };
            let (r0, r1) = (edge.param_range.start, edge.param_range.end);
            let us: Vec<f64> = (0..=8)
                .filter_map(|k| curve.point_at(r0 + (r1 - r0) * k as f64 / 8.0).ok())
                .map(angle)
                .collect();
            let Some(&u0) = us.first() else { continue };
            let wrap = |d: f64| {
                (d + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI
            };
            if us.len() == 9 && us.iter().all(|&u| wrap(u - u0).abs() <= 1e-9) {
                return Some(u0);
            }
        }
    }
    let (lo, hi) = (dom.lo.x, dom.hi.x);
    let gap = std::f64::consts::TAU - (hi - lo);
    (gap > 1e-6).then_some(hi + 0.5 * gap)
}

/// Edge `eid` kept as it is: its curve and range as the model holds them,
/// between its own vertices.
fn keep_edge<'m>(model: &'m BRepModel, eid: u32, pool: &mut VertexPool) -> Result<KeptEdge<'m>> {
    let (curve, range) = whole::edge_curve(model, eid)?;
    let edge = model
        .edges
        .get(eid)
        .ok_or(GeneralBooleanError::Missing("edge"))?;
    let mut at = |v: u32| -> Result<usize> {
        let p = model
            .vertices
            .get(v)
            .ok_or(GeneralBooleanError::Missing("vertex"))?
            .point();
        Ok(pool.vertex(p)?)
    };
    let (s, e) = (at(edge.start_vertex)?, at(edge.end_vertex)?);
    let forward = edge.orientation.is_forward();
    Ok(KeptEdge {
        curve,
        range,
        ends: if forward { (s, e) } else { (e, s) },
        forward,
        piece: usize::MAX,
        tol: edge.tolerance,
    })
}

/// Edge `eid`, read: refused unless it is straight, a conic or its arc, an
/// exact swept branch or a spline; its vertices go into the pool.
fn read_edge<'m>(model: &'m BRepModel, eid: u32, pool: &mut VertexPool) -> Result<OpEdge<'m>> {
    let edge = model
        .edges
        .get(eid)
        .ok_or(GeneralBooleanError::Missing("edge"))?;
    let curve = model
        .curves
        .get(edge.curve_id)
        .ok_or(GeneralBooleanError::Missing("curve"))?;
    let (r0, r1) = (edge.param_range.start, edge.param_range.end);
    let unsupported = GeneralBooleanError::UnsupportedCurve { edge: eid };
    let at = |t: f64| -> Result<Point3> {
        curve
            .point_at(t)
            .map_err(|_| GeneralBooleanError::UnsupportedCurve { edge: eid })
    };
    let (c0, c1) = (at(r0)?, at(r1)?);
    let e = EdgeCurve::read(curve).map_err(|_| unsupported.clone())?;
    let chord = c1 - c0;
    let len = chord.magnitude();
    let on_chord = |q: Point3| {
        let off = if len > 0.0 {
            (q - c0).cross(&chord).magnitude() / len
        } else {
            q.distance(&c0)
        };
        off <= tol::LINEAR
    };
    let mut bbox = EMPTY_BOX;
    let mut freeform = false;
    let straight = if let Form::Spline(ref r) = e.form {
        // The control points hold the whole curve between them, where
        // samples of it could miss a bend.
        let hull = r.hull(r0, r1);
        for &q in &hull {
            grow(&mut bbox, q);
        }
        // Rational quadratic arcs end to end, each a conic: how a plane's
        // hyperbola or parabola on a cone is written.
        let arcs = r.breakpoints(r.lo, r.hi).len() + 1;
        let straight = hull.iter().all(|&q| on_chord(q));
        freeform = !(straight || r.degree == 2 && r.pw.len() == 2 * arcs + 1);
        straight
    } else if matches!(e.form, Form::Spiral(_)) {
        // Never, though the quarters of four turns stand in a line.
        false
    } else {
        let mut straight = true;
        for f in [0.25, 0.5, 0.75] {
            straight &= on_chord(at(r0 + (r1 - r0) * f)?);
        }
        straight
    };
    grow(&mut bbox, c0);
    grow(&mut bbox, c1);
    if !straight && !matches!(e.form, Form::Spline(_)) {
        let exact = match e.form {
            Form::Trig(_) => true,
            Form::Swept(b) => b.is_exact(),
            Form::Solved(_) | Form::Spiral(_) => true,
            _ => false,
        };
        if !exact {
            return Err(unsupported);
        }
        if let Form::Spiral(s) = e.form {
            // Its turns may outnumber any samples of it.
            let s = s.over(r0, r1).map_err(|_| unsupported.clone())?;
            bbox = s.bounding_box();
        } else {
            const N: usize = 64;
            let mut prev = c0;
            let mut sag: f64 = 0.0;
            for k in 1..=N {
                let q = e.eval(r0 + (r1 - r0) * k as f64 / N as f64);
                sag = sag.max(q.distance(&prev));
                grow(&mut bbox, q);
                prev = q;
            }
            bbox = padded(bbox, sag);
        }
    }
    let vp = |v: u32| -> Result<Point3> {
        Ok(model
            .vertices
            .get(v)
            .ok_or(GeneralBooleanError::Missing("vertex"))?
            .point())
    };
    let (s, e) = (
        pool.vertex(vp(edge.start_vertex)?)?,
        pool.vertex(vp(edge.end_vertex)?)?,
    );
    let forward = edge.orientation.is_forward();
    let ends = if forward { (s, e) } else { (e, s) };
    // A closed edge whose curve starts away from its vertex (a torus
    // primitive's seam circles): the split runs the curve from its own start,
    // a vertex of the pool, and cuts it at the edge's vertex.
    let curve_ends = if edge.start_vertex == edge.end_vertex
        && c0.distance(&c1) <= tol::LINEAR
        && c0.distance(&vp(edge.start_vertex)?) > tol::LINEAR
    {
        let p = pool.vertex(c0)?;
        (p, p)
    } else {
        ends
    };
    Ok(OpEdge {
        curve,
        range: (r0, r1),
        ends,
        forward,
        straight,
        freeform,
        bbox,
        base: usize::MAX,
        curve_ends,
        loose: [None; 2],
        tol: edge.tolerance,
    })
}

#[cfg(test)]
#[path = "read_edge_tests.rs"]
mod read_edge_tests;

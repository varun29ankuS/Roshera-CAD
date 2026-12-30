//! The cut of a solid's faces by a plane, as a graph: which points of the
//! solid's EDGES lie on the plane, and which pairs of them each face joins.
//!
//! # Why a graph
//!
//! The section of a closed solid is a set of closed loops, and the solid's
//! own topology says so before any curve is traced: every loop passes from
//! face to face THROUGH an edge, at a point where that edge crosses the
//! plane, and both faces on the edge share that point. The earlier section
//! traced and clipped each face on its own and then looked for ends that met
//! within a micrometre. A face's clipped end sat on the chord between two
//! grid samples, 1.39e-4 of the radius off the edge, so a section through any
//! fillet did not close (21 of the 60 drawing-bench parts).
//!
//! Here:
//!
//! 1. Each edge's crossings with the plane are found once, on the edge's own
//!    curve ([`EdgeCuts`]). A crossing is a sign change of the signed
//!    distance; an edge end takes its VERTEX's sign, so all edges at a vertex
//!    agree and every trim loop has an even number of crossings.
//! 2. Each face joins its crossings in pairs along the curve in which its
//!    surface meets the plane: a line, an ellipse, a parabola, a hyperbola
//!    branch or a circle in closed form ([`Track`]), or a traced curve on a
//!    freeform surface. The pieces end ON the shared crossings.
//! 3. The pieces are walked into loops by crossing identity, not by distance.
//!
//! # Degenerate planes
//!
//! A drawing's plane is rarely in general position: it holds bore axes, seam
//! lines, whole faces. The cut is therefore made on the plane moved by the
//! tolerance towards its back (against the normal: the half a section view
//! keeps), a single consistent choice of side for every vertex, edge and
//! face lying in the plane (Edelsbrunner & Mücke, *Simulation of Simplicity*,
//! ACM TOG 1990). The points found are put back on the asked plane.

// Indices here are crossing numbers, all below `cuts.len()` where they are
// minted, track numbers below `tracks.len()`, or places in a row taken modulo
// its length.
#![allow(clippy::indexing_slicing)]

use std::collections::HashMap;

use crate::math::surface_plane_intersection::{
    intersect_surface_plane, ParametricIntersectionPoint, SurfacePlaneIntersectionConfig,
};
use crate::math::{Point3, Tolerance, Vector3};
use crate::operations::section_flank::flank_curves;
use crate::operations::{OperationError, OperationResult};
use crate::primitives::edge::{Edge, EdgeId};
use crate::primitives::face::{Face, FaceId};
use crate::primitives::helicoid::Helicoid;
use crate::primitives::spiral::{turns_in, Spiral};
use crate::primitives::surface::{Cone, Cylinder, Plane, Sphere, Surface, Torus};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use crate::tessellation::surface::{
    get_face_parameter_bounds, point_inside_face_uv_cached, LoopUvCache,
};

/// Curve samples per edge when looking for its crossings.
const EDGE_SAMPLES: usize = 64;
/// Largest turn between two neighbouring chords of a drawn section curve,
/// radians: a circle comes out with at least 256 sides, its area true to 1e-4.
const MAX_TURN: f64 = std::f64::consts::TAU / 512.0;
/// Largest distance of a drawn section curve from its chords, millimetres:
/// what bounds a long shallow curve, which hardly turns.
const MAX_SAG: f64 = 5e-3;
/// Grid sizes tried on a freeform face, coarsest first.
const TRACE_GRIDS: [usize; 3] = [48, 128, 320];
/// How much of what a face's crossings say about which arcs of a closed curve
/// are on it may contradict the rest before it is refused as undecided.
const MAX_DISSENT: f64 = 0.05;

/// `ROSHERA_SEC_TRACE=1` prints a section's making: each face's crossings and
/// pieces, then the loops with their areas. Read once per section.
pub(super) fn trace_enabled() -> bool {
    std::env::var_os("ROSHERA_SEC_TRACE").is_some_and(|v| !v.is_empty())
}

/// The cutting plane, as moved by the degeneracy rule.
#[derive(Clone, Copy)]
struct CutPlane {
    origin: Point3,
    normal: Vector3,
}

impl CutPlane {
    fn g(&self, p: &Point3) -> f64 {
        (*p - self.origin).dot(&self.normal)
    }

    fn moved(&self, by: f64) -> Self {
        Self {
            origin: self.origin + self.normal * by,
            normal: self.normal,
        }
    }
}

/// One closed loop of the cut, with the faces it was cut from.
pub(super) type CutLoop = (Vec<Point3>, Vec<FaceId>);

/// A crossing as one face sees it.
#[derive(Clone, Copy)]
struct Entry {
    /// Its index among the edge crossings.
    id: usize,
    /// Where the face's cut runs INTO the face from here: along this
    /// direction when positive, against it when negative. For a loop walked
    /// with its face on the left of the outward normal `N`, the cut
    /// `N x n` enters where the loop rises through the plane `n`.
    into: Vector3,
}

/// One face's piece of the cut, from one crossing to another.
struct Piece {
    ends: (usize, usize),
    /// The whole piece, its two ends included.
    points: Vec<Point3>,
    face: FaceId,
}

/// The crossings of the solid's edges with the plane, each edge's found once.
#[derive(Default)]
struct EdgeCuts {
    points: Vec<Point3>,
    /// Whether the edge, run from its start, comes up through the plane here.
    rises: Vec<bool>,
    of_edge: HashMap<EdgeId, Vec<usize>>,
}

impl EdgeCuts {
    fn of(&mut self, model: &BRepModel, eid: EdgeId, plane: &CutPlane) -> &[usize] {
        let (points, rises) = (&mut self.points, &mut self.rises);
        self.of_edge.entry(eid).or_insert_with(|| {
            edge_crossings(model, eid, plane)
                .into_iter()
                .map(|(p, up)| {
                    points.push(p);
                    rises.push(up);
                    points.len() - 1
                })
                .collect()
        })
    }
}

/// An edge run from its start vertex to its end vertex, which is the way a
/// loop's orientation flag means it. Its curve may run the other way (a STEP
/// `EDGE_CURVE` whose curve sense is `.F.`); a closed edge has one vertex and
/// keeps its curve's way.
struct EdgeRun<'a> {
    edge: &'a Edge,
    model: &'a BRepModel,
    back: bool,
}

impl<'a> EdgeRun<'a> {
    fn new(model: &'a BRepModel, eid: EdgeId) -> Option<Self> {
        let edge = model.edges.get(eid)?;
        let run = Self {
            edge,
            model,
            back: false,
        };
        let back = match (
            run.end(edge.start_vertex),
            run.end(edge.end_vertex),
            run.at(0.0),
        ) {
            (Some(a), Some(b), Some(p)) => (p - a).magnitude() > (p - b).magnitude(),
            _ => false,
        };
        Some(Self { back, ..run })
    }

    fn at(&self, s: f64) -> Option<Point3> {
        let s = if self.back { 1.0 - s } else { s };
        self.edge.evaluate(s, &self.model.curves).ok()
    }

    fn end(&self, vertex: VertexId) -> Option<Point3> {
        let v = self.model.vertices.get(vertex)?;
        Some(Point3::new(v.position[0], v.position[1], v.position[2]))
    }
}

/// Where edge `eid` crosses the plane, in order along the edge, and whether
/// it rises through it.
///
/// The ends carry the vertices' positions, so every edge at a vertex sees it
/// on the same side; between them the edge's own curve is sampled, and a
/// sample that comes close to the plane without crossing it is followed to
/// the curve's nearest approach, so a shallow dip through the plane is found.
fn edge_crossings(model: &BRepModel, eid: EdgeId, plane: &CutPlane) -> Vec<(Point3, bool)> {
    let Some(run) = EdgeRun::new(model, eid) else {
        return Vec::new();
    };
    let edge = run.edge;
    let eval = |s: f64| run.at(s);
    let (Some(a), Some(b)) = (
        run.end(edge.start_vertex).or_else(|| eval(0.0)),
        run.end(edge.end_vertex).or_else(|| eval(1.0)),
    ) else {
        return Vec::new();
    };
    let linear = model
        .curves
        .get(edge.curve_id)
        .is_none_or(|c| c.is_linear(Tolerance::default()));
    if linear {
        let (ga, gb) = (plane.g(&a), plane.g(&b));
        return if (ga < 0.0) != (gb < 0.0) {
            vec![(a + (b - a) * (ga / (ga - gb)), ga < 0.0)]
        } else {
            Vec::new()
        };
    }

    // (parameter, point, signed distance)
    type Sample = (f64, Point3, f64);
    let sample = |s: f64, p: Point3| -> Sample { (s, p, plane.g(&p)) };
    // To a turn, of a thread's edge.
    let n = EDGE_SAMPLES
        * model.curves.get(edge.curve_id).map_or(1, |c| {
            turns_in(c, edge.param_range.start, edge.param_range.end)
        });
    let mut samples: Vec<Sample> = Vec::with_capacity(n + 1);
    samples.push(sample(0.0, a));
    for k in 1..n {
        let s = k as f64 / n as f64;
        if let Some(p) = eval(s) {
            samples.push(sample(s, p));
        }
    }
    samples.push(sample(1.0, b));

    let mut dips: Vec<Sample> = Vec::new();
    for w in samples.windows(3) {
        let (l, m, r) = (w[0], w[1], w[2]);
        let side = if m.2 < 0.0 { -1.0 } else { 1.0 };
        let (gl, gm, gr) = (l.2 * side, m.2 * side, r.2 * side);
        // `m` is the closest of the three, all on one side, and close enough
        // for the curve between the samples to reach across.
        if gl < gm || gr < gm || gl < 0.0 || gr < 0.0 || gm > (gl - gm).max(gr - gm) {
            continue;
        }
        let (mut lo, mut hi) = (l.0, r.0);
        for _ in 0..48 {
            let (s1, s2) = (lo + (hi - lo) / 3.0, hi - (hi - lo) / 3.0);
            let (Some(p1), Some(p2)) = (eval(s1), eval(s2)) else {
                break;
            };
            let (g1, g2) = (plane.g(&p1) * side, plane.g(&p2) * side);
            let (s, p, g) = if g1 < g2 { (s1, p1, g1) } else { (s2, p2, g2) };
            if (g * side < 0.0) != (m.2 < 0.0) {
                dips.push((s, p, g * side));
                break;
            }
            if g1 < g2 {
                hi = s2;
            } else {
                lo = s1;
            }
        }
    }
    if !dips.is_empty() {
        samples.extend(dips);
        samples.sort_by(|x, y| x.0.total_cmp(&y.0));
    }

    let mut out = Vec::new();
    for w in samples.windows(2) {
        let (mut lo, mut hi) = (w[0], w[1]);
        if (lo.2 < 0.0) == (hi.2 < 0.0) {
            continue;
        }
        let up = lo.2 < 0.0;
        for _ in 0..60 {
            let s = 0.5 * (lo.0 + hi.0);
            let Some(m) = eval(s).map(|p| sample(s, p)) else {
                break;
            };
            if (m.2 < 0.0) == (lo.2 < 0.0) {
                lo = m;
            } else {
                hi = m;
            }
        }
        let p = if lo.2.abs() < hi.2.abs() { lo.1 } else { hi.1 };
        out.push((p, up));
    }
    out
}

/// A curve in which a surface meets the plane, with a parameter that orders
/// points along it.
#[derive(Clone, Debug)]
enum Track {
    Line {
        o: Point3,
        d: Vector3,
    },
    /// `c + a cos t · ex + b sin t · ey`, closed.
    Ellipse {
        c: Point3,
        ex: Vector3,
        ey: Vector3,
        a: f64,
        b: f64,
    },
    /// `c + a cosh t · ex + b sinh t · ey`: one branch.
    Hyperbola {
        c: Point3,
        ex: Vector3,
        ey: Vector3,
        a: f64,
        b: f64,
    },
    /// `c + k t² · ex + t · ey`.
    Parabola {
        c: Point3,
        ex: Vector3,
        ey: Vector3,
        k: f64,
    },
    /// A plane's quartic on a torus.
    Spiric(Spiric),
    /// Points on a freeform surface; the parameter counts them.
    Traced {
        points: Vec<Point3>,
        closed: bool,
    },
}

impl Track {
    /// The parameter's period, for a closed curve.
    fn period(&self) -> Option<f64> {
        match self {
            Track::Ellipse { .. } | Track::Spiric(_) => Some(std::f64::consts::TAU),
            Track::Traced {
                points,
                closed: true,
            } => Some(points.len() as f64),
            _ => None,
        }
    }

    fn at(&self, t: f64) -> Point3 {
        match self {
            Track::Line { o, d } => *o + *d * t,
            Track::Ellipse { c, ex, ey, a, b } => *c + *ex * (a * t.cos()) + *ey * (b * t.sin()),
            Track::Hyperbola { c, ex, ey, a, b } => {
                *c + *ex * (a * t.cosh()) + *ey * (b * t.sinh())
            }
            Track::Parabola { c, ex, ey, k } => *c + *ex * (k * t * t) + *ey * t,
            Track::Spiric(s) => s.at(t),
            Track::Traced { points, closed } => {
                let n = points.len();
                let t = if *closed {
                    t.rem_euclid(n as f64)
                } else {
                    t.clamp(0.0, (n.max(1) - 1) as f64)
                };
                let i = (t.floor() as usize).min(n.max(1) - 1);
                let j = if i + 1 < n {
                    i + 1
                } else if *closed {
                    0
                } else {
                    i
                };
                match (points.get(i), points.get(j)) {
                    (Some(a), Some(b)) => *a + (*b - *a) * (t - i as f64),
                    _ => Point3::ORIGIN,
                }
            }
        }
    }

    /// The parameter of the curve's point nearest `p` (for a conic, by the
    /// coordinate that is well conditioned all along it: an ellipse's
    /// eccentric angle, a branch's distance across its axis).
    fn param(&self, p: &Point3) -> f64 {
        match self {
            Track::Line { o, d } => (*p - *o).dot(d),
            Track::Ellipse { c, ex, ey, a, b } => {
                let w = *p - *c;
                (w.dot(ey) / b).atan2(w.dot(ex) / a)
            }
            Track::Hyperbola { c, ey, b, .. } => ((*p - *c).dot(ey) / b).asinh(),
            Track::Parabola { c, ey, .. } => (*p - *c).dot(ey),
            Track::Spiric(s) => s.param(p),
            Track::Traced { points, closed } => {
                let n = points.len();
                let segments = if *closed { n } else { n.saturating_sub(1) };
                let mut best = (f64::INFINITY, 0.0);
                for i in 0..segments {
                    let (Some(a), Some(b)) = (points.get(i), points.get((i + 1) % n)) else {
                        continue;
                    };
                    let ab = *b - *a;
                    let len2 = ab.dot(&ab);
                    let f = if len2 > 0.0 {
                        ((*p - *a).dot(&ab) / len2).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let d = (*p - (*a + ab * f)).magnitude();
                    if d < best.0 {
                        best = (d, i as f64 + f);
                    }
                }
                best.1
            }
        }
    }

    /// The unit direction in which the parameter grows at `t`.
    fn direction(&self, t: f64) -> Vector3 {
        let d = match self {
            Track::Line { d, .. } => *d,
            Track::Ellipse { ex, ey, a, b, .. } => *ex * (-a * t.sin()) + *ey * (b * t.cos()),
            Track::Hyperbola { ex, ey, a, b, .. } => *ex * (a * t.sinh()) + *ey * (b * t.cosh()),
            Track::Parabola { ex, ey, k, .. } => *ex * (2.0 * k * t) + *ey,
            Track::Spiric(s) => s.at(t + 1e-5) - s.at(t - 1e-5),
            Track::Traced { .. } => self.at(t + 0.5) - self.at(t - 0.5),
        };
        d.normalize().unwrap_or(Vector3::ZERO)
    }

    /// How far a point of an edge may stand off this curve and still be read
    /// as one of its points. Closed forms carry no error of their own (the
    /// edge's own distance from the surface is the file's); a traced curve is
    /// a chain of chords and may miss by part of one.
    fn reach(&self) -> f64 {
        match self {
            Track::Traced { points, .. } => {
                points
                    .windows(2)
                    .map(|w| (w[1] - w[0]).magnitude())
                    .fold(0.0, f64::max)
                    * 0.5
                    + 1e-3
            }
            _ => f64::INFINITY,
        }
    }

    /// The points strictly between parameters `t0 < t1`.
    fn between(&self, t0: f64, t1: f64) -> Vec<Point3> {
        match self {
            Track::Line { .. } => Vec::new(),
            Track::Traced { points, .. } => {
                let n = points.len();
                let mut i = t0.floor() + 1.0;
                let mut out = Vec::new();
                while i < t1 {
                    if let Some(p) = points.get((i as usize) % n.max(1)) {
                        out.push(*p);
                    }
                    i += 1.0;
                }
                out
            }
            _ => {
                // Quarter turns at least, then split where the chord turns.
                let first = ((t1 - t0) / std::f64::consts::FRAC_PI_2).ceil().max(1.0);
                let mut out = Vec::new();
                for i in 0..first as usize {
                    let s0 = t0 + (t1 - t0) * i as f64 / first;
                    let s1 = t0 + (t1 - t0) * (i + 1) as f64 / first;
                    if i > 0 {
                        out.push(self.at(s0));
                    }
                    self.split((s0, self.at(s0)), (s1, self.at(s1)), 0, &mut out);
                }
                out
            }
        }
    }

    fn split(&self, a: (f64, Point3), b: (f64, Point3), depth: usize, out: &mut Vec<Point3>) {
        const DEEPEST: usize = 40;
        let t = 0.5 * (a.0 + b.0);
        let m = self.at(t);
        let (u, v) = (m - a.1, b.1 - m);
        let turn = u.cross(&v).magnitude().atan2(u.dot(&v));
        // A curve bending one way and back again has no turn at its middle:
        // look closer before believing it straight.
        const LOOK: usize = 3;
        let sag = (m - (a.1 + (b.1 - a.1) * 0.5)).magnitude();
        if (turn <= MAX_TURN && sag <= MAX_SAG && depth >= LOOK) || depth >= DEEPEST {
            return;
        }
        self.split(a, (t, m), depth + 1, out);
        out.push(m);
        self.split((t, m), b, depth + 1, out);
    }
}

/// One closed curve of a plane's cut through a torus. At the tube angle `v`
/// the plane `n = an · axis + rho · ex` stands at height
/// `g + rho (R + r cos v) cos(theta) + an r sin v`, so the angle round the
/// axis is known: `cos(theta) = k(v)`, on two sides of the plane `(axis, ex)`.
#[derive(Clone, Copy, Debug)]
struct Spiric {
    c: Point3,
    axis: Vector3,
    ex: Vector3,
    ey: Vector3,
    major: f64,
    minor: f64,
    an: f64,
    rho: f64,
    g: f64,
    round: Round,
}

/// How a [`Spiric`] goes round the tube.
#[derive(Clone, Copy, Debug)]
enum Round {
    /// All the way, staying on one side: the parameter is `v`.
    Tube { side: f64 },
    /// Out on one side and back on the other between the two tube angles where
    /// they meet: `v = mid + half cos t`.
    Between { mid: f64, half: f64 },
}

impl Spiric {
    fn cos_theta(&self, v: f64) -> f64 {
        -(self.g + self.minor * self.an * v.sin())
            / (self.rho * (self.major + self.minor * v.cos()))
    }

    fn at(&self, t: f64) -> Point3 {
        let (v, side) = match self.round {
            Round::Tube { side } => (t, side),
            Round::Between { mid, half } => (
                mid + half * t.cos(),
                if t.rem_euclid(std::f64::consts::TAU) < std::f64::consts::PI {
                    1.0
                } else {
                    -1.0
                },
            ),
        };
        let k = self.cos_theta(v).clamp(-1.0, 1.0);
        let out = self.major + self.minor * v.cos();
        self.c
            + self.ex * (out * k)
            + self.ey * (side * out * (1.0 - k * k).sqrt())
            + self.axis * (self.minor * v.sin())
    }

    fn param(&self, p: &Point3) -> f64 {
        let w = *p - self.c;
        let (x, y, z) = (w.dot(&self.ex), w.dot(&self.ey), w.dot(&self.axis));
        let v = z.atan2(x.hypot(y) - self.major);
        let mut t = match self.round {
            Round::Tube { .. } => v,
            Round::Between { mid, half } => {
                let off = wrap_half_period(v - mid, std::f64::consts::TAU);
                (off / half).clamp(-1.0, 1.0).acos() * if y < 0.0 { -1.0 } else { 1.0 }
            }
        };
        // The angle alone is a poor reading where the curve runs round the
        // axis: slide to the nearest point.
        let gap = |t: f64| (*p - self.at(t)).magnitude();
        let mut best = gap(t);
        for _ in 0..12 {
            let h = 1e-6;
            let d = (self.at(t + h) - self.at(t - h)) * (0.5 / h);
            let dd = d.dot(&d);
            if dd <= 0.0 {
                break;
            }
            let mut step = ((*p - self.at(t)).dot(&d) / dd).clamp(-0.3, 0.3);
            while step.abs() > 1e-12 && gap(t + step) >= best {
                step *= 0.5;
            }
            if step.abs() <= 1e-12 {
                break;
            }
            t += step;
            best = gap(t);
        }
        t.rem_euclid(std::f64::consts::TAU)
    }
}

/// The curves in which an analytic surface meets the plane, in closed form;
/// `None` where there is none (a freeform surface, a torus that crosses
/// itself).
fn closed_form_tracks(
    surface: &dyn Surface,
    face: &Face,
    model: &BRepModel,
    plane: &CutPlane,
) -> Option<Vec<Track>> {
    let n = plane.normal;
    let any = surface.as_any();
    if let Some(p) = any.downcast_ref::<Plane>() {
        let u = n.cross(&p.normal);
        let uu = u.dot(&u);
        if uu < 1e-24 {
            return Some(Vec::new());
        }
        let (d_c, d_f) = (n.dot(&plane.origin), p.normal.dot(&p.origin));
        let o = (p.normal.cross(&u) * d_c + u.cross(&n) * d_f) * (1.0 / uu);
        return Some(vec![Track::Line {
            o: Point3::new(o.x, o.y, o.z),
            d: u * (1.0 / uu.sqrt()),
        }]);
    }
    if let Some(c) = any.downcast_ref::<Cylinder>() {
        let axis = c.axis.normalize().ok()?;
        let g0 = plane.g(&c.origin);
        let along = axis.dot(&n);
        let reach = face_reach(face, model, &c.origin);
        // The axis runs within a nanometre of the plane's direction over the
        // whole face: two rulings.
        if along.abs() * reach <= 1e-9 {
            let across = (n - axis * along).normalize().ok()?;
            let side = axis.cross(&across);
            let foot = c.origin - across * g0;
            let h2 = c.radius * c.radius - g0 * g0;
            if h2 < 0.0 {
                return Some(Vec::new());
            }
            let h = h2.sqrt();
            return Some(vec![
                Track::Line {
                    o: foot + side * h,
                    d: axis,
                },
                Track::Line {
                    o: foot - side * h,
                    d: axis,
                },
            ]);
        }
        let centre = c.origin - axis * (g0 / along);
        let (ex, a) = match (axis - n * along).normalize() {
            Ok(ex) => (ex, c.radius / along.abs()),
            Err(_) => (n.perpendicular(), c.radius),
        };
        return Some(vec![Track::Ellipse {
            c: centre,
            ex,
            ey: n.cross(&ex),
            a,
            b: c.radius,
        }]);
    }
    if let Some(s) = any.downcast_ref::<Sphere>() {
        let g = plane.g(&s.center);
        let r2 = s.radius * s.radius - g * g;
        if r2 <= 0.0 {
            return Some(Vec::new());
        }
        let ex = n.perpendicular().normalize().ok()?;
        return Some(vec![circle(s.center - n * g, ex, n.cross(&ex), r2.sqrt())]);
    }
    if let Some(c) = any.downcast_ref::<Cone>() {
        return cone_tracks(c, face, model, plane);
    }
    if let Some(t) = any.downcast_ref::<Torus>() {
        return torus_tracks(t, plane);
    }
    if let Some(h) = any.downcast_ref::<Helicoid>() {
        let curves = flank_curves(h, plane.origin, n, (MAX_TURN, MAX_SAG));
        return Some(
            curves
                .into_iter()
                .map(|points| Track::Traced {
                    points,
                    closed: false,
                })
                .collect(),
        );
    }
    None
}

fn circle(c: Point3, ex: Vector3, ey: Vector3, r: f64) -> Track {
    Track::Ellipse {
        c,
        ex,
        ey,
        a: r,
        b: r,
    }
}

/// The farthest any of the face's edge ends or middles stands from `from`.
fn face_reach(face: &Face, model: &BRepModel, from: &Point3) -> f64 {
    face_edge_points(face, model)
        .iter()
        .map(|p| (*p - *from).magnitude())
        .fold(0.0, f64::max)
}

fn face_edge_points(face: &Face, model: &BRepModel) -> Vec<Point3> {
    face_edges(face, model)
        .iter()
        .filter_map(|e| model.edges.get(*e))
        .flat_map(|e| [0.0, 0.25, 0.5, 0.75, 1.0].map(|s| e.evaluate(s, &model.curves).ok()))
        .flatten()
        .collect()
}

/// Every use of an edge in the face's loops, in loop order, and whether the
/// loop runs it from its start.
fn face_edge_uses(face: &Face, model: &BRepModel) -> Vec<(EdgeId, bool)> {
    std::iter::once(face.outer_loop)
        .chain(face.inner_loops.iter().copied())
        .filter_map(|l| model.loops.get(l))
        .flat_map(|l| {
            l.edges
                .iter()
                .enumerate()
                .map(|(i, e)| (*e, l.orientations.get(i).copied().unwrap_or(true)))
        })
        .collect()
}

fn face_edges(face: &Face, model: &BRepModel) -> Vec<EdgeId> {
    face_edge_uses(face, model)
        .into_iter()
        .map(|(e, _)| e)
        .collect()
}

/// A cone's cut: with the apex projected on the plane as the origin, `ex` the
/// axis' direction in the plane, `h` the apex' height over it, `an`, `at` the
/// axis' parts along and in the plane and `c`, `s` the half angle's cosine
/// and sine, the cone `((p-A)·axis)² = c² |p-A|²` reads
/// `(at² - c²) x² - 2 at an h x + h² (an² - c²) = c² y²`.
fn cone_tracks(
    cone: &Cone,
    face: &Face,
    model: &BRepModel,
    plane: &CutPlane,
) -> Option<Vec<Track>> {
    let n = plane.normal;
    let axis = cone.axis.normalize().ok()?;
    // The nappe the face lies on.
    let far = face_edge_points(face, model)
        .iter()
        .map(|p| (*p - cone.apex).dot(&axis))
        .fold(0.0_f64, |m, x| if x.abs() > m.abs() { x } else { m });
    let axis = if far < 0.0 { axis * -1.0 } else { axis };
    let (s, c) = cone.half_angle.sin_cos();
    // Through the apex exactly, the branch folds into two rulings: a
    // picometre's height keeps it one curve, folded as tightly.
    let h = plane.g(&cone.apex);
    let h = if h.abs() < 1e-12 { 1e-12 } else { h };
    let foot = cone.apex - n * h;
    let an = axis.dot(&n);
    let (ex, at) = match (axis - n * an).normalize() {
        Ok(ex) => (ex, (1.0 - an * an).max(0.0).sqrt()),
        Err(_) => (n.perpendicular().normalize().ok()?, 0.0),
    };
    let ey = n.cross(&ex);
    let on_nappe = |x: f64| x * at - h * an > 0.0;
    let k = at * at - c * c;
    if k.abs() < 1e-9 {
        // Parabola: x = (h² (an² - c²) - c² y²) / (2 at an h).
        let den = 2.0 * at * an * h;
        if den == 0.0 {
            return Some(Vec::new());
        }
        let x0 = h * h * (an * an - c * c) / den;
        return Some(if on_nappe(x0) {
            vec![Track::Parabola {
                c: foot + ex * x0,
                ex,
                ey,
                k: -c * c / den,
            }]
        } else {
            Vec::new()
        });
    }
    let x0 = at * an * h / k;
    let a = h.abs() * c * s / k.abs();
    let b = h.abs() * s / k.abs().sqrt();
    let centre = foot + ex * x0;
    if k < 0.0 {
        return Some(if on_nappe(x0) {
            vec![Track::Ellipse {
                c: centre,
                ex,
                ey,
                a,
                b,
            }]
        } else {
            Vec::new()
        });
    }
    let ex = if on_nappe(x0 + a) { ex } else { ex * -1.0 };
    Some(vec![Track::Hyperbola {
        c: centre,
        ex,
        ey,
        a,
        b,
    }])
}

/// A torus cut square to its axis (two rings) or by any other plane (one or
/// two [`Spiric`] curves).
fn torus_tracks(t: &Torus, plane: &CutPlane) -> Option<Vec<Track>> {
    let n = plane.normal;
    let axis = t.axis.normalize().ok()?;
    let g = plane.g(&t.center);
    let (major, minor) = (t.major_radius, t.minor_radius);
    let across = n - axis * axis.dot(&n);
    if across.magnitude() * (major + minor) <= 1e-9 {
        let w2 = minor * minor - g * g;
        if w2 <= 0.0 {
            return Some(Vec::new());
        }
        let ex = n.perpendicular().normalize().ok()?;
        let ey = n.cross(&ex);
        let c = t.center - n * g;
        return Some(
            [major + w2.sqrt(), major - w2.sqrt()]
                .into_iter()
                .filter(|r| r.abs() > 0.0)
                .map(|r| circle(c, ex, ey, r.abs()))
                .collect(),
        );
    }
    if major <= minor {
        return None;
    }
    let ex = across.normalize().ok()?;
    let with = |round: Round| Spiric {
        c: t.center,
        axis,
        ex,
        ey: axis.cross(&ex),
        major,
        minor,
        an: axis.dot(&n),
        rho: across.magnitude(),
        g,
        round,
    };
    let whole = with(Round::Tube { side: 1.0 });
    // The two sides meet where cos(theta) = ±1, a linear equation in cos v
    // and sin v.
    let mut meet: Vec<f64> = Vec::new();
    for s in [1.0, -1.0] {
        let (a, b, c) = (s * whole.rho, whole.an, (g + s * whole.rho * major) / minor);
        if c.abs() < 1.0 {
            for x in [(-c).acos(), -(-c).acos()] {
                meet.push((b.atan2(a) + x).rem_euclid(std::f64::consts::TAU));
            }
        }
    }
    let real = |v: f64| whole.cos_theta(v).abs() < 1.0;
    if meet.is_empty() {
        return Some(if real(0.0) {
            vec![
                Track::Spiric(whole),
                Track::Spiric(with(Round::Tube { side: -1.0 })),
            ]
        } else {
            Vec::new()
        });
    }
    meet.sort_by(f64::total_cmp);
    let mut out = Vec::new();
    for (i, &v0) in meet.iter().enumerate() {
        let v1 = match meet.get(i + 1) {
            Some(v) => *v,
            None => meet.first().copied().unwrap_or(v0) + std::f64::consts::TAU,
        };
        let (mid, half) = (0.5 * (v0 + v1), 0.5 * (v1 - v0));
        if half > 1e-12 && real(mid) {
            out.push(Track::Spiric(with(Round::Between { mid, half })));
        }
    }
    Some(out)
}

/// The curves in which a freeform surface meets the plane, traced on a grid.
fn traced_tracks(
    surface: &dyn Surface,
    face: &Face,
    model: &BRepModel,
    plane: &CutPlane,
    grid: usize,
) -> Result<Vec<Track>, crate::math::MathError> {
    let (u0, u1, v0, v1) = get_face_parameter_bounds(face, model);
    let ((su0, su1), (sv0, sv1)) = surface.parameter_bounds();
    // A face on a closed surface may straddle its seam: search the whole turn.
    let span = |lo: f64, hi: f64, s0: f64, s1: f64, closed: bool| {
        if closed && s0.is_finite() && s1.is_finite() {
            (s0, s1)
        } else {
            let pad = ((hi - lo) * 0.01).max(1e-6);
            ((lo - pad).max(s0), (hi + pad).min(s1))
        }
    };
    let closed = (surface.is_closed_u(), surface.is_closed_v());
    let config = SurfacePlaneIntersectionConfig {
        grid_resolution: grid,
        max_curves: 4096,
        nodes_on_grid_lines: true,
        param_bounds_override: Some((
            span(u0, u1, su0, su1, closed.0),
            span(v0, v1, sv0, sv1, closed.1),
        )),
        ..Default::default()
    };
    let curves = intersect_surface_plane(surface, plane.origin, plane.normal, &config)?;
    let mut done: Vec<Track> = Vec::new();
    let mut open: Vec<Vec<Point3>> = Vec::new();
    for c in curves {
        let points = drawn_smooth(surface, plane, &c.points, c.is_closed);
        if c.is_closed {
            done.push(Track::Traced {
                points,
                closed: true,
            });
        } else if points.len() >= 2 {
            open.push(points);
        }
    }
    if closed.0 || closed.1 {
        join_at_seam(&mut open, &mut done);
    }
    done.extend(open.into_iter().map(|points| Track::Traced {
        points,
        closed: false,
    }));
    Ok(done)
}

/// The traced points with more put between them where the curve turns, each on
/// the surface and the plane: a grid cell is as wide as the face allows, and
/// chords that long lose up to 0.2 % of a section's area.
fn drawn_smooth(
    surface: &dyn Surface,
    plane: &CutPlane,
    traced: &[ParametricIntersectionPoint],
    closed: bool,
) -> Vec<Point3> {
    let mut out = Vec::with_capacity(traced.len() * 2);
    for (i, a) in traced.iter().enumerate() {
        out.push(a.position);
        let next = match traced.get(i + 1) {
            Some(b) => Some(b),
            None if closed => traced.first(),
            None => None,
        };
        if let Some(b) = next {
            put_between(surface, plane, a, b, 0, &mut out);
        }
    }
    out
}

fn put_between(
    surface: &dyn Surface,
    plane: &CutPlane,
    a: &ParametricIntersectionPoint,
    b: &ParametricIntersectionPoint,
    depth: usize,
    out: &mut Vec<Point3>,
) {
    const DEEPEST: usize = 6;
    let chord = b.position - a.position;
    let long = chord.magnitude();
    if depth >= DEEPEST || long <= 1e-6 {
        return;
    }
    // On a closed surface the two may lie either side of its seam (a cut along
    // the seam hops from side to side): their middle is the short way round.
    let ((u0, u1), (v0, v1)) = surface.parameter_bounds();
    let round = (
        surface.is_closed_u() && (u1 - u0).is_finite(),
        surface.is_closed_v() && (v1 - v0).is_finite(),
    );
    let middle = |a: f64, b: f64, turn: f64, round: bool| {
        a + 0.5
            * if round {
                wrap_half_period(b - a, turn)
            } else {
                b - a
            }
    };
    let keep = |x: f64, lo: f64, hi: f64, round: bool| {
        if round {
            lo + (x - lo).rem_euclid(hi - lo)
        } else {
            x.clamp(lo, hi)
        }
    };
    let mut u = keep(middle(a.u, b.u, u1 - u0, round.0), u0, u1, round.0);
    let mut v = keep(middle(a.v, b.v, v1 - v0, round.1), v0, v1, round.1);
    let mut at = None;
    for _ in 0..12 {
        let Ok(s) = surface.evaluate_full(u, v) else {
            return;
        };
        let g = plane.g(&s.position);
        if g.abs() <= 1e-9 {
            at = Some(s.position);
            break;
        }
        let (gu, gv) = (s.du.dot(&plane.normal), s.dv.dot(&plane.normal));
        // The shortest step ON THE SURFACE that reaches the plane, not the
        // shortest in (u, v): where one parameter runs over metres and the
        // other over a turn, that one slid a dome's points down to its pole.
        let (e, f, h) = (s.du.dot(&s.du), s.du.dot(&s.dv), s.dv.dot(&s.dv));
        let (su, sv) = (h * gu - f * gv, e * gv - f * gu);
        let reach = gu * su + gv * sv;
        if reach <= 0.0 {
            return;
        }
        u = keep(u - g * su / reach, u0, u1, round.0);
        v = keep(v - g * sv / reach, v0, v1, round.1);
    }
    // Not found, or not between the two: the chord stands.
    let Some(position) = at else { return };
    let sag = (position - (a.position + chord * 0.5)).magnitude();
    if sag > 0.5 * long {
        return;
    }
    let (p, q) = (position - a.position, b.position - position);
    if p.cross(&q).magnitude().atan2(p.dot(&q)) <= MAX_TURN && sag <= MAX_SAG {
        return;
    }
    let m = ParametricIntersectionPoint { position, u, v };
    put_between(surface, plane, a, &m, depth + 1, out);
    out.push(position);
    put_between(surface, plane, &m, b, depth + 1, out);
}

/// A curve crossing a closed surface's seam is traced in pieces, one per side
/// of the parameter box: put them back together at their common points.
fn join_at_seam(open: &mut Vec<Vec<Point3>>, done: &mut Vec<Track>) {
    const SAME: f64 = 1e-5;
    let same = |a: Option<&Point3>, b: Option<&Point3>| matches!((a, b), (Some(a), Some(b)) if (*a - *b).magnitude() <= SAME);
    let mut rest = std::mem::take(open);
    while let Some(mut c) = rest.pop() {
        loop {
            if c.len() >= 4 && same(c.first(), c.last()) {
                c.pop();
                done.push(Track::Traced {
                    points: c,
                    closed: true,
                });
                break;
            }
            let next = rest.iter().position(|r| {
                same(r.first(), c.last())
                    || same(r.last(), c.last())
                    || same(r.first(), c.first())
                    || same(r.last(), c.first())
            });
            let Some(i) = next else {
                open.push(c);
                break;
            };
            let mut r = rest.swap_remove(i);
            if !same(r.first(), c.last()) && !same(r.last(), c.last()) {
                c.reverse();
            }
            if !same(r.first(), c.last()) {
                r.reverse();
            }
            c.extend(r.into_iter().skip(1));
        }
    }
}

/// Whether a point of a face's surface lies on the face.
struct Membership<'a> {
    face: &'a Face,
    model: &'a BRepModel,
    surface: &'a dyn Surface,
    /// The face's edges in `(u, v)`, in the direction its loops run.
    borders: std::cell::OnceCell<Vec<Border>>,
    cache: LoopUvCache,
}

/// A chord of a face's border in `(u, v)`: its start, and the way to its end.
struct Border {
    from: (f64, f64),
    by: (f64, f64),
}

impl Membership<'_> {
    fn holds(&self, p: &Point3) -> bool {
        let Ok((u, v)) = self.surface.exact_uv(p) else {
            return false;
        };
        let any = self.surface.as_any();
        let ring = any.is::<Torus>();
        if ring || any.is::<Cylinder>() || any.is::<Cone>() {
            return self.within_borders((u, v), ring);
        }
        point_inside_face_uv_cached(u, v, self.face, self.model, &self.cache)
    }

    /// [`Self::holds`] where its answer does not rest on the loops running the
    /// right way, nor on `(u, v)` near a sphere's poles, where a patch with a
    /// corner at the pole reads inside out (CADGenBench part 103, face 50).
    fn beside(&self, p: &Point3) -> Option<bool> {
        if self.surface.as_any().is::<Sphere>() {
            return crate::operations::boolean::spherical_circular_membership(
                self.model,
                self.face,
                self.surface,
                p,
                &Tolerance::default(),
            );
        }
        Some(self.holds(p))
    }

    /// On a cylinder or cone: go up `v` from the point and count the borders
    /// met; an odd count is the inside. `v` comes round again on a torus, so
    /// there the first border met decides: a loop runs with the face on its
    /// left, so the way that border runs says whether it was met from the
    /// face's side. With no border that way, go round `u` instead; with none
    /// either way the face is the whole torus.
    fn within_borders(&self, (u, v): (f64, f64), ring: bool) -> bool {
        const TURN: f64 = std::f64::consts::TAU;
        let borders = self.borders.get_or_init(|| self.trace_borders(ring));
        // The borders met going up the second coordinate: how far off each
        // is, and which way it runs along the first.
        let met = |swap: bool| -> Vec<(f64, f64)> {
            let pick = |a: (f64, f64)| if swap { (a.1, a.0) } else { a };
            let (q, h) = pick((u, v));
            borders
                .iter()
                .filter_map(|b| {
                    let (from, by) = (pick(b.from), pick(b.by));
                    let a = wrap_half_period(from.0 - q, TURN);
                    let e = a + by.0;
                    if (a > 0.0) == (e > 0.0) {
                        return None;
                    }
                    let up = from.1 - h + by.1 * (a / (a - e));
                    let up = if ring { up.rem_euclid(TURN) } else { up };
                    (up > 0.0).then_some((up, by.0))
                })
                .collect()
        };
        if !ring {
            return met(false).len() % 2 == 1;
        }
        let first = |swap: bool| {
            met(swap)
                .into_iter()
                .min_by(|x, y| x.0.total_cmp(&y.0))
                .map(|(_, way)| way)
        };
        // +1 where (u, v) is right-handed seen from outside the part.
        let hand = self
            .surface
            .evaluate_full(u, v)
            .map(|s| s.du.cross(&s.dv).dot(&s.normal))
            .unwrap_or(1.0)
            .signum()
            * self.face.orientation.sign();
        match first(false) {
            Some(way) => way * hand < 0.0,
            None => first(true).map_or(borders.is_empty(), |way| way * hand > 0.0),
        }
    }

    /// Whether the face's loops run with the face on their left, seen from
    /// outside the part, as they should: +1 where they do, -1 where they run
    /// the other way (the kernel's own pointed cone), asked of the face itself
    /// just beside its longest edges.
    fn left_hand(&self) -> f64 {
        if self.surface.as_any().is::<Torus>() {
            return 1.0;
        }
        let mut says = 0.0;
        for (eid, forward) in face_edge_uses(self.face, self.model) {
            let Some(along) = EdgeRun::new(self.model, eid) else {
                continue;
            };
            let at = |s: f64| along.at(s);
            let r = along.edge.param_range;
            let curve = self.model.curves.get(along.edge.curve_id);
            // A thread's next turn lies as near as its own far side: a short
            // step beside its edge, and a short piece of a turn along it.
            let threaded = curve.is_some_and(|c| c.as_any().is::<Spiral>());
            let turns = curve.map_or(1, |c| turns_in(c, r.start, r.end));
            let (ahead, aside) = (0.02 / turns as f64, if threaded { 0.005 } else { 0.5 });
            for s in [0.31, 0.69] {
                let (Some(p), Some(a), Some(b)) = (at(s), at(s - ahead), at(s + ahead)) else {
                    continue;
                };
                let run = (b - a) * if forward { 1.0 } else { -1.0 };
                let Some(n) = self
                    .surface
                    .exact_uv(&p)
                    .ok()
                    .and_then(|(u, v)| self.surface.normal_at(u, v).ok())
                else {
                    continue;
                };
                let left = n.cross(&run) * self.face.orientation.sign();
                let side = |k: f64| {
                    let (u, v) = self.surface.exact_uv(&(p + left * k)).ok()?;
                    self.surface.point_at(u, v).ok()
                };
                let (Some(l), Some(r)) = (side(aside), side(-aside)) else {
                    continue;
                };
                let (Some(l), Some(r)) = (self.beside(&l), self.beside(&r)) else {
                    continue;
                };
                if l != r {
                    says += run.magnitude() * if l { 1.0 } else { -1.0 };
                }
            }
        }
        if says < 0.0 {
            -1.0
        } else {
            1.0
        }
    }

    fn trace_borders(&self, ring: bool) -> Vec<Border> {
        const CHORDS: usize = 32;
        const TURN: f64 = std::f64::consts::TAU;
        let uses = face_edge_uses(self.face, self.model);
        let mut out = Vec::new();
        for (eid, forward) in &uses {
            // A seam is no border.
            if uses.iter().filter(|(e, _)| e == eid).count() % 2 == 0 {
                continue;
            }
            let Some(run) = EdgeRun::new(self.model, *eid) else {
                continue;
            };
            let mut last: Option<(f64, f64)> = None;
            let r = run.edge.param_range;
            let curve = self.model.curves.get(run.edge.curve_id);
            let chords = CHORDS * curve.map_or(1, |c| turns_in(c, r.start, r.end));
            for k in 0..=chords {
                let s = k as f64 / chords as f64;
                let s = if *forward { s } else { 1.0 - s };
                let Some(at) = run.at(s).and_then(|p| self.surface.exact_uv(&p).ok()) else {
                    continue;
                };
                if let Some(from) = last {
                    let dv = at.1 - from.1;
                    out.push(Border {
                        from,
                        by: (
                            wrap_half_period(at.0 - from.0, TURN),
                            if ring { wrap_half_period(dv, TURN) } else { dv },
                        ),
                    });
                }
                last = Some(at);
            }
        }
        out
    }
}

/// Wrap `x` into the half-open interval `(-period/2, period/2]`.
fn wrap_half_period(x: f64, period: f64) -> f64 {
    let mut r = x % period;
    if r > period * 0.5 {
        r -= period;
    } else if r <= -period * 0.5 {
        r += period;
    }
    r
}

/// Edges that meet at a corner in the plane cross it within a hair of each
/// other, and the file's own noise can swap their order along the curve.
/// Which one enters the face and which leaves it is not in doubt: put such
/// neighbours the way that makes entering and leaving alternate, the first of
/// `start` and every second after it entering.
fn settle_ties(row: &mut [(f64, Entry)], track: &Track, start: usize, hand: &dyn Fn() -> f64) {
    const HAIR: f64 = 1e-4;
    let near = |w: &[(f64, Entry)]| matches!(w, [a, b] if (track.at(a.0) - track.at(b.0)).magnitude() <= HAIR);
    if !row.windows(2).any(near) {
        return;
    }
    let hand = hand();
    let enters = |e: &(f64, Entry)| track.direction(e.0).dot(&e.1.into) * hand > 0.0;
    for k in 0..row.len().saturating_sub(1) {
        let (a, b) = (row[k], row[k + 1]);
        let want = k % 2 == start;
        if enters(&a) != want
            && enters(&b) == want
            && (track.at(a.0) - track.at(b.0)).magnitude() <= HAIR
        {
            row.swap(k, k + 1);
        }
    }
}

/// The pieces of one face's cut (each with the two crossings it joins) and
/// the closed curves wholly on it.
type Joined = (Vec<((usize, usize), Vec<Point3>)>, Vec<Vec<Point3>>);

/// Join one face's crossings along `tracks`. `seams` are the crossings of the
/// face's own seam, which are inside it by construction; `inside(track)` says
/// whether a closed curve that meets none of the face's edges lies on it, and
/// `hand()` whether the loops run with the face on their left (+1) or right
/// (-1). The error is the reason the crossings cannot be joined.
fn join_on_tracks(
    tracks: &[Track],
    entries: &[Entry],
    seams: &[usize],
    cuts: &[Point3],
    inside: &dyn Fn(usize) -> Result<bool, String>,
    hand: &dyn Fn() -> f64,
) -> Result<Joined, String> {
    if tracks.is_empty() {
        return if entries.is_empty() && seams.is_empty() {
            Ok((Vec::new(), Vec::new()))
        } else {
            Err(format!(
                "{} edge crossing(s) but no curve through them",
                entries.len() + seams.len()
            ))
        };
    }
    let place = |id: usize| -> Option<(usize, f64)> {
        let p = cuts.get(id)?;
        tracks
            .iter()
            .enumerate()
            .map(|(i, tr)| {
                let t = tr.param(p);
                (i, t, (tr.at(t) - *p).magnitude())
            })
            .filter(|(i, _, d)| tracks.get(*i).is_some_and(|tr| *d <= tr.reach()))
            .min_by(|x, y| x.2.total_cmp(&y.2))
            .map(|(i, t, _)| (i, t))
    };
    let mut on: Vec<Vec<(f64, Entry)>> = vec![Vec::new(); tracks.len()];
    for e in entries {
        match place(e.id) {
            Some((i, t)) => on[i].push((t, *e)),
            None => return Err("an edge crossing lies off every curve found".to_string()),
        }
    }
    let mut seam_at: Vec<Vec<f64>> = vec![Vec::new(); tracks.len()];
    for &id in seams {
        if let Some((i, t)) = place(id) {
            seam_at[i].push(t);
        }
    }
    // A plane grazing a cylinder cuts two rulings closer together than the
    // edges are to the surface: a crossing may be read onto the wrong one.
    // Both have the same direction, so the pairs are read along either.
    if on.iter().any(|o| o.len() % 2 == 1) && tracks.iter().all(|t| matches!(t, Track::Line { .. }))
    {
        let all: Vec<(f64, Entry)> = on.iter_mut().flat_map(std::mem::take).collect();
        if let Some(first) = on.first_mut() {
            *first = all;
        }
    }

    let end = |id: usize| cuts.get(id).copied().unwrap_or(Point3::ORIGIN);
    let mut pieces = Vec::new();
    let mut whole = Vec::new();
    for (i, track) in tracks.iter().enumerate() {
        let row = &mut on[i];
        row.sort_by(|a, b| a.0.total_cmp(&b.0));
        if row.len() % 2 == 1 {
            return Err(format!(
                "{} crossings on one curve, an odd number",
                row.len()
            ));
        }
        let mut join = |a: (f64, Entry), b: (f64, Entry), t1: f64| {
            let mut points = vec![end(a.1.id)];
            points.extend(track.between(a.0, t1));
            points.push(end(b.1.id));
            pieces.push(((a.1.id, b.1.id), points));
        };
        let Some(period) = track.period() else {
            // Both ends of an open curve lie off the face.
            settle_ties(row, track, 0, hand);
            for pair in row.chunks_exact(2) {
                join(pair[0], pair[1], pair[1].0);
            }
            continue;
        };
        if row.is_empty() {
            if !seam_at[i].is_empty() || inside(i)? {
                let mut points = vec![track.at(0.0)];
                points.extend(track.between(0.0, period));
                whole.push(points);
            }
            continue;
        }
        // Crossing an edge changes sides, so every second arc is on the face.
        // Which half, the crossings themselves say: at one of them the curve
        // enters the face or leaves it. A crossing where the curve runs along
        // the edge says little, and counts for little.
        let n = row.len();
        let mut says = [0.0_f64; 2];
        for (k, (t, e)) in row.iter().enumerate() {
            let along = track.direction(*t).dot(&e.into) * hand();
            says[(k + usize::from(along < 0.0)) % 2] += along.abs();
        }
        for s in &seam_at[i] {
            let k = row.iter().filter(|(t, _)| t <= s).count();
            says[(k + n - 1) % 2] += 1.0;
        }
        let start = usize::from(says[1] > says[0]);
        if says[1 - start] > MAX_DISSENT * (says[0] + says[1]) || says[start] <= 0.0 {
            return Err("its edges disagree on which side of them the face lies".to_string());
        }
        settle_ties(row, track, start, hand);
        for k in (start..n).step_by(2) {
            let (a, b) = (row[k], row[(k + 1) % n]);
            join(a, b, if k + 1 < n { b.0 } else { b.0 + period });
        }
    }
    Ok((pieces, whole))
}

/// Cut `faces` by the plane `(origin, normal)` (a unit normal) into closed
/// loops. Empty when the plane misses them.
///
/// Refused with [`OperationError::SectionUndecided`], naming the faces, when
/// a face's crossings cannot be joined or a chain of pieces does not close.
pub(super) fn cut_loops(
    model: &BRepModel,
    faces: &[FaceId],
    origin: Point3,
    normal: Vector3,
    tolerance: &Tolerance,
) -> OperationResult<Vec<CutLoop>> {
    let asked = CutPlane { origin, normal };
    let step = tolerance.distance().max(1e-9);
    let mut loops = loops_on(model, faces, &asked, -step)?;
    // Nothing behind the plane: a part standing on it from the front is cut in
    // the face it stands on. One that only touches it (a cylinder lying
    // against it) is not cut.
    if loops.is_empty() && holds_a_face(model, faces, &asked, 2.0 * step) {
        loops = loops_on(model, faces, &asked, step)?;
    }
    for (points, _) in &mut loops {
        for p in points {
            let off = asked.g(p);
            *p -= normal * off;
        }
    }
    Ok(loops)
}

/// Whether a flat face of the part lies in the plane.
fn holds_a_face(model: &BRepModel, faces: &[FaceId], plane: &CutPlane, within: f64) -> bool {
    faces
        .iter()
        .filter_map(|f| model.faces.get(*f))
        .any(|face| {
            let points = face_edge_points(face, model);
            model
                .surfaces
                .get(face.surface_id)
                .is_some_and(|s| s.as_any().is::<Plane>())
                && !points.is_empty()
                && points.iter().all(|p| plane.g(p).abs() <= within)
        })
}

/// The loops of the plane moved by `step` along its normal.
fn loops_on(
    model: &BRepModel,
    faces: &[FaceId],
    asked: &CutPlane,
    step: f64,
) -> OperationResult<Vec<CutLoop>> {
    let plane = &asked.moved(step);
    let trace = trace_enabled();
    let mut cuts = EdgeCuts::default();
    let mut pieces: Vec<Piece> = Vec::new();
    let mut loops: Vec<CutLoop> = Vec::new();
    for &fid in faces {
        let Some(face) = model.faces.get(fid) else {
            continue;
        };
        let Some(surface) = model.surfaces.get(face.surface_id) else {
            continue;
        };
        // An edge the face uses twice is a seam in its own middle: the cut
        // runs across it.
        let uses = face_edge_uses(face, model);
        let mut times: HashMap<EdgeId, usize> = HashMap::new();
        for (eid, _) in &uses {
            *times.entry(*eid).or_default() += 1;
        }
        let mut entries: Vec<Entry> = Vec::new();
        let mut seams: Vec<usize> = Vec::new();
        for (eid, forward) in uses {
            let ids = cuts.of(model, eid, plane).to_vec();
            if times.get(&eid).is_some_and(|n| n % 2 == 0) {
                if forward {
                    seams.extend(ids);
                }
                continue;
            }
            for id in ids {
                let normal = cuts
                    .points
                    .get(id)
                    .and_then(|p| surface.exact_uv(p).ok())
                    .and_then(|(u, v)| surface.normal_at(u, v).ok())
                    .map_or(Vector3::ZERO, |n| n * face.orientation.sign());
                let rises = cuts.rises.get(id).copied().unwrap_or(false) == forward;
                let into = normal.cross(&plane.normal);
                entries.push(Entry {
                    id,
                    into: if rises { into } else { into * -1.0 },
                });
            }
        }
        let (joined, whole) = join_face(model, face, surface, &entries, &seams, &cuts, plane, step)
            .map_err(|why| OperationError::SectionUndecided {
                faces: vec![fid],
                reason: format!(
                    "the cut of face {fid} ({:?}) cannot be joined up: {why}",
                    surface.surface_type()
                ),
            })?;
        if trace {
            eprintln!(
                "[sec] face {fid} {:?}: {} crossings, {} on its seam, {} pieces, {} whole",
                surface.surface_type(),
                entries.len(),
                seams.len(),
                joined.len(),
                whole.len()
            );
            for (ends, points) in &joined {
                let at = |i: usize| {
                    points
                        .get(i)
                        .map(|p| format!("({:.6},{:.6},{:.6})", p.x, p.y, p.z))
                        .unwrap_or_default()
                };
                eprintln!(
                    "[sec]    {ends:?} {} pts {}->{} by {}",
                    points.len(),
                    at(0),
                    at(points.len().saturating_sub(1)),
                    at(points.len() / 2)
                );
            }
        }
        pieces.extend(joined.into_iter().map(|(ends, points)| Piece {
            ends,
            points,
            face: fid,
        }));
        loops.extend(whole.into_iter().map(|points| (points, vec![fid])));
    }
    loops.extend(walk_loops(&pieces, &cuts.points, step.abs())?);
    if trace {
        for (points, faces) in &loops {
            let twice = points.iter().zip(points.iter().cycle().skip(1));
            let area = twice.fold(Vector3::ZERO, |s, (a, b)| {
                s + (*a - asked.origin).cross(&(*b - asked.origin))
            });
            eprintln!(
                "[sec] loop of {} points, area {:.6}, faces {faces:?}",
                points.len(),
                0.5 * area.dot(&asked.normal)
            );
        }
    }
    Ok(loops)
}

#[allow(clippy::too_many_arguments)]
fn join_face(
    model: &BRepModel,
    face: &Face,
    surface: &dyn Surface,
    entries: &[Entry],
    seams: &[usize],
    cuts: &EdgeCuts,
    plane: &CutPlane,
    step: f64,
) -> Result<Joined, String> {
    let member = Membership {
        face,
        model,
        surface,
        borders: std::cell::OnceCell::new(),
        cache: LoopUvCache::new(),
    };
    let left = std::cell::OnceCell::new();
    let hand = || *left.get_or_init(|| member.left_hand());
    // A closed curve that meets no edge is on the face whole, or off it.
    let whole_on = |track: &Track| -> Result<bool, String> {
        let period = track.period().unwrap_or(0.0);
        let votes = [0.137, 0.459, 0.811].map(|f| member.holds(&track.at(f * period)));
        match votes.iter().filter(|v| **v).count() {
            0 => Ok(false),
            3 => Ok(true),
            _ => Err("a closed curve reads both on and off the face".to_string()),
        }
    };
    if let Some(tracks) = closed_form_tracks(surface, face, model, plane) {
        // A face whose edge lies in the plane has a curve running along that
        // edge, where "on the face?" has no answer: ask a little further the
        // way the plane was moved, where it has one.
        const FURTHER: f64 = 1e-4;
        let inside = |i: usize| {
            if !has_edge_in_plane(face, model, plane, 3.0 * step.abs()) {
                return tracks.get(i).map_or(Ok(false), whole_on);
            }
            let on = plane.moved(FURTHER.copysign(step));
            closed_form_tracks(surface, face, model, &on)
                .unwrap_or_default()
                .get(i)
                .map_or(Ok(false), whole_on)
        };
        return join_on_tracks(&tracks, entries, seams, &cuts.points, &inside, &hand);
    }
    let mut why = String::new();
    for grid in TRACE_GRIDS {
        let tracks = traced_tracks(surface, face, model, plane, grid)
            .map_err(|e| format!("the plane cannot be intersected with its surface: {e:?}"))?;
        let inside = |i: usize| tracks.get(i).map_or(Ok(false), whole_on);
        match join_on_tracks(&tracks, entries, seams, &cuts.points, &inside, &hand) {
            Ok(joined) => return Ok(joined),
            Err(e) => why = e,
        }
    }
    Err(why)
}

/// Whether one of the face's edges lies in the plane, all along.
fn has_edge_in_plane(face: &Face, model: &BRepModel, plane: &CutPlane, within: f64) -> bool {
    face_edges(face, model).iter().any(|e| {
        model.edges.get(*e).is_some_and(|e| {
            [0.0, 0.25, 0.5, 0.75, 1.0].iter().all(|s| {
                e.evaluate(*s, &model.curves)
                    .is_ok_and(|p| plane.g(&p).abs() <= within)
            })
        })
    })
}

/// Walk the pieces from crossing to crossing into closed loops.
fn walk_loops(pieces: &[Piece], cuts: &[Point3], weld: f64) -> OperationResult<Vec<CutLoop>> {
    let mut at: Vec<Vec<usize>> = vec![Vec::new(); cuts.len()];
    for (k, p) in pieces.iter().enumerate() {
        at[p.ends.0].push(k);
        at[p.ends.1].push(k);
    }
    // Two faces that meet along an edge the file holds twice share no
    // crossing: their loose ends are the same point to the tolerance.
    let mut same: Vec<usize> = (0..cuts.len()).collect();
    let loose: Vec<usize> = (0..cuts.len()).filter(|&i| at[i].len() == 1).collect();
    for (k, &i) in loose.iter().enumerate() {
        if same[i] != i {
            continue;
        }
        let twin = loose[k + 1..]
            .iter()
            .copied()
            .filter(|&j| same[j] == j && at[i].len() == 1)
            .map(|j| ((cuts[i] - cuts[j]).magnitude(), j))
            .filter(|(d, _)| *d <= weld)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, j)) = twin {
            same[j] = i;
            let moved = std::mem::take(&mut at[j]);
            at[i].extend(moved);
        }
    }

    let mut used = vec![false; pieces.len()];
    let mut loops: Vec<CutLoop> = Vec::new();
    let mut open: Vec<(Point3, Point3)> = Vec::new();
    let mut open_faces: Vec<FaceId> = Vec::new();
    // Chains with a loose end first, from that end, so what is left over
    // closes and an open chain is reported whole.
    let mut starts: Vec<(usize, usize)> = Vec::new();
    for i in 0..cuts.len() {
        if at[i].len() % 2 == 1 {
            starts.extend(at[i].iter().map(|&k| (k, i)));
        }
    }
    starts.extend(pieces.iter().enumerate().map(|(k, p)| (k, same[p.ends.0])));
    for (k, from) in starts {
        if used[k] {
            continue;
        }
        let mut points: Vec<Point3> = Vec::new();
        let mut faces: Vec<FaceId> = Vec::new();
        let (mut next, mut node) = (Some(k), from);
        while let Some(k) = next {
            used[k] = true;
            let p = &pieces[k];
            let (a, b) = (same[p.ends.0], same[p.ends.1]);
            let skip = usize::from(!points.is_empty());
            if a == node {
                points.extend(p.points.iter().skip(skip).copied());
                node = b;
            } else {
                points.extend(p.points.iter().rev().skip(skip).copied());
                node = a;
            }
            if !faces.contains(&p.face) {
                faces.push(p.face);
            }
            if node == from {
                break;
            }
            next = at[node].iter().copied().find(|&j| !used[j]);
        }
        if node == from {
            points.pop();
            loops.push((points, faces));
        } else {
            open.push((cuts[from], cuts[node]));
            open_faces.extend(faces);
        }
    }
    if let Some((head, tail)) = open.first() {
        open_faces.sort_unstable();
        open_faces.dedup();
        return Err(OperationError::SectionUndecided {
            faces: open_faces,
            reason: format!(
                "{} cut chain(s) do not close; the first runs from ({:.6}, {:.6}, {:.6}) \
                 to ({:.6}, {:.6}, {:.6}), {:.3e} apart",
                open.len(),
                head.x,
                head.y,
                head.z,
                tail.x,
                tail.y,
                tail.z,
                (*tail - *head).magnitude()
            ),
        });
    }
    Ok(loops)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::curve::Arc;
    use crate::primitives::surface::SurfaceOfRevolution;

    /// CADGenBench part 147: a lid that is the top of an R800 dome, turned
    /// from a profile whose parameter runs over 5 m while the other goes one
    /// turn. From the pole to the first grid row is 90 mm along the plane, and
    /// that chord stood. Mutation: step to the plane by the shortest way in
    /// (u, v), not on the surface -> the points slide to the pole and are
    /// thrown away -> RED.
    #[test]
    fn a_curve_leaving_a_domes_pole_is_drawn_smooth() {
        let centre = Point3::new(0.0, 0.0, -800.0);
        // From the pole over a quarter of the circle, in the x-z plane.
        let profile = Arc::new(centre, Vector3::Y, 800.0, 0.0, std::f64::consts::TAU).expect("arc");
        let dome =
            SurfaceOfRevolution::new(centre, Vector3::Z, Box::new(profile), std::f64::consts::TAU)
                .expect("dome");
        let plane = CutPlane {
            origin: Point3::new(-1e-6, 0.0, 0.0),
            normal: Vector3::X,
        };
        // On the plane: a hair from the pole (where the plane meets the dome
        // at some angle of its own) and 90 mm out.
        let on = |y: f64| {
            let p = Point3::new(-1e-6, y, -800.0 + (800.0_f64.powi(2) - y * y).sqrt());
            let (u, v) = dome.closest_point(&p, Tolerance::default()).expect("foot");
            let position = dome.point_at(u, v).expect("point");
            ParametricIntersectionPoint { position, u, v }
        };
        for (near, far) in [(3e-6, 90.0), (3e-6, -90.0), (1e-5, 90.0)] {
            let points = drawn_smooth(&dome, &plane, &[on(near), on(far)], false);
            for w in points.windows(2) {
                let long = (w[1] - w[0]).magnitude();
                let sag = long * long / (8.0 * 800.0);
                assert!(
                    sag <= 2.0 * MAX_SAG,
                    "{near} to {far}: a chord of {long:.3} mm stands {sag:.4} off the dome"
                );
            }
            assert!(points.iter().all(|p| plane.g(p).abs() <= 1e-6));
        }
    }
}

//! A piece of a split curve as the later stages draw and write it: its
//! closed-form curve ([`PieceCurve`]), points sampled along it, and the
//! points a short way in from each end that order it among the pieces
//! leaving a vertex. [`ChartGeo`] draws pieces in a face's chart for the
//! arrangement ([`super::arrange`]).
//!
//! A straight piece is drawn as the segment between its two vertices, so a
//! planar face's arrangement is exactly phase P3c's.

// Reason: samples are indexed by positions bounded by their own lengths,
// built here with at least two points each.
#![allow(clippy::indexing_slicing)]

use super::arrange::{direction_angle, Geometry, Half};
use super::chart::Chart;
use super::edge_curve::{EdgeCurve, Form, Trig};
use super::error::GeneralBooleanError;
use super::solved::SolvedBranch;
use super::surface::unit;
use super::swept::SweptBranch;
use super::tol;
use crate::math::{Point3, Vector2, Vector3};
use crate::primitives::curve::{Curve, NurbsCurve};
use crate::primitives::spiral::Spiral;
use crate::tessellation::edge_cache::plane_axis;
use std::sync::Arc;

/// The curve a piece lies on, in the closed form it is written back as.
#[derive(Clone, Debug)]
pub enum PieceCurve {
    /// The segment between the piece's vertices.
    Line,
    /// The circle about `centre` square to the unit `normal`, run
    /// counter-clockwise about `normal` from the piece's first vertex to its
    /// last (all the way round where they are one vertex).
    Circle {
        centre: Point3,
        normal: Vector3,
        radius: f64,
    },
    /// `centre + major_axis·major·cos t + minor_axis·minor·sin t` over
    /// `t0..t1`, `t1 > t0`.
    Ellipse {
        centre: Point3,
        major_axis: Vector3,
        minor_axis: Vector3,
        major: f64,
        minor: f64,
        t0: f64,
        t1: f64,
    },
    /// A branch of a swept family's intersection over `t0..t1` of its own
    /// parameter, `t1 > t0`, evaluated exactly from the family
    /// ([`super::swept`]).
    Swept {
        branch: Box<SweptBranch>,
        t0: f64,
        t1: f64,
    },
    /// A branch solved for on both its surfaces over `t0..t1` of its own
    /// parameter, `t1 > t0` ([`super::solved`]).
    Solved {
        branch: Box<SolvedBranch>,
        t0: f64,
        t1: f64,
    },
    /// A plane's section of a cone that is not an ellipse (a parabola's or a
    /// hyperbola's arc), exact as the rational quadratic curve it is, over
    /// `t0..t1` of its own parameter, `t1 > t0`.
    Conic {
        curve: Box<NurbsCurve>,
        t0: f64,
        t1: f64,
    },
    /// A spiral about a thread's axis over `t0..t1` of its own parameter, the
    /// angle about that axis, `t1 > t0`.
    Spiral { spiral: Spiral, t0: f64, t1: f64 },
    /// The curve of an operand's edge no cut comes near, over the edge's own
    /// range `t0..t1`: written back as it is. Its ends may stand off the
    /// piece's vertices, as a STEP file's do.
    Kept {
        curve: Arc<dyn Curve>,
        t0: f64,
        t1: f64,
    },
}

/// The parameters in `t0..t1` a curve is measured between: its ends, a
/// spline's knots or a solved branch's stations, across which it is not
/// smooth, and every turn of a spiral.
pub(crate) fn smooth_spans(curve: &dyn Curve, t0: f64, t1: f64) -> Vec<f64> {
    let mut cuts = vec![t0];
    if let Some(n) = curve.as_any().downcast_ref::<NurbsCurve>() {
        cuts.extend(n.knots.iter().copied().filter(|&k| k > t0 && k < t1));
    }
    if let Some(b) = curve.as_any().downcast_ref::<SolvedBranch>() {
        cuts.extend(b.stations_within(t0, t1));
    }
    if curve.as_any().is::<Spiral>() {
        cuts.extend(turns_within(t0, t1));
    }
    cuts.push(t1);
    cuts.dedup();
    cuts
}

/// Every whole turn past `t0` short of `t1`.
fn turns_within(t0: f64, t1: f64) -> impl Iterator<Item = f64> {
    let whole = ((t1 - t0) / std::f64::consts::TAU).ceil().max(1.0) as usize;
    (1..whole).map(move |k| t0 + std::f64::consts::TAU * k as f64)
}

impl PartialEq for PieceCurve {
    /// Two pieces' curves are one where they are of one form with the same
    /// numbers; two swept pieces, where they run over the same range through
    /// the same points at its ends and middle.
    fn eq(&self, other: &PieceCurve) -> bool {
        use PieceCurve as P;
        match (self, other) {
            (P::Line, P::Line) => true,
            (
                P::Circle {
                    centre: c,
                    normal: n,
                    radius: r,
                },
                P::Circle {
                    centre: c2,
                    normal: n2,
                    radius: r2,
                },
            ) => c == c2 && n == n2 && r == r2,
            (
                P::Ellipse {
                    centre,
                    major_axis,
                    minor_axis,
                    major,
                    minor,
                    t0,
                    t1,
                },
                P::Ellipse {
                    centre: c2,
                    major_axis: ma2,
                    minor_axis: mi2,
                    major: a2,
                    minor: b2,
                    t0: s0,
                    t1: s1,
                },
            ) => {
                centre == c2
                    && major_axis == ma2
                    && minor_axis == mi2
                    && major == a2
                    && minor == b2
                    && t0 == s0
                    && t1 == s1
            }
            (
                P::Swept { branch, t0, t1 },
                P::Swept {
                    branch: b2,
                    t0: s0,
                    t1: s1,
                },
            ) => {
                t0 == s0
                    && t1 == s1
                    && [*t0, 0.5 * (t0 + t1), *t1]
                        .iter()
                        .all(|&t| branch.position(t) == b2.position(t))
            }
            (
                P::Solved { branch, t0, t1 },
                P::Solved {
                    branch: b2,
                    t0: s0,
                    t1: s1,
                },
            ) => {
                t0 == s0
                    && t1 == s1
                    && [*t0, 0.5 * (t0 + t1), *t1]
                        .iter()
                        .all(|&t| branch.position(t) == b2.position(t))
            }
            (
                P::Conic { curve, t0, t1 },
                P::Conic {
                    curve: c2,
                    t0: s0,
                    t1: s1,
                },
            ) => {
                t0 == s0
                    && t1 == s1
                    && curve.control_points == c2.control_points
                    && curve.weights == c2.weights
                    && curve.knots == c2.knots
            }
            (
                P::Spiral { spiral, t0, t1 },
                P::Spiral {
                    spiral: s2,
                    t0: s0,
                    t1: s1,
                },
            ) => t0 == s0 && t1 == s1 && [*t0, *t1].iter().all(|&t| spiral.at(t) == s2.at(t)),
            (
                P::Kept { curve, t0, t1 },
                P::Kept {
                    curve: c2,
                    t0: s0,
                    t1: s1,
                },
            ) => t0 == s0 && t1 == s1 && Arc::ptr_eq(curve, c2),
            _ => false,
        }
    }
}

/// A piece's shape.
#[derive(Clone, Debug)]
pub(crate) struct PieceShape {
    /// Whether it is a straight segment.
    pub straight: bool,
    /// Points along it from its first vertex to its last, on its curve; two
    /// for a straight piece.
    pub samples: Vec<Point3>,
    /// The tolerance the operand's edge declares, which the written edge
    /// declares again: a STEP file's edges stray from their faces and their
    /// corners by up to it. Zero for a new edge.
    pub tol: f64,
    /// The points a short and a longer way in from its start (`[0]`) and
    /// from its end (`[1]`), at the same arc lengths for every piece, so
    /// two pieces leaving along one tangent are told apart by their bends.
    pub near: [[Point3; 2]; 2],
    /// Its curve.
    pub curve: PieceCurve,
}

/// Points sampled along a curved piece.
pub(crate) const SAMPLES: usize = 64;

/// The parameters an arc of a circle over `t0..t1` is sampled at: its ends,
/// and between them the angles its plane gives every circle in it
/// ([`plane_axis`]), a fixed share of a turn apart (a power of two's, halved
/// until eight fall on a short arc). Two arcs a hair apart are drawn with
/// their chords along each other then, one the other moved by the gap, and
/// the crescent between them has its own side; each drawn from its own ends,
/// their chords stood off the arcs by a hundred times the gap, and the
/// crescent was read as a hole. `None` for an ellipse.
fn matched_stations(g: &Trig, t0: f64, t1: f64) -> Option<Vec<f64>> {
    g.circle_radius()?;
    let axis = plane_axis(g.normal()?)?;
    let first = axis.dot(&g.v).atan2(axis.dot(&g.u));
    stations_from(first, (g.angle(t0), g.angle(t1)), &|a| g.param(a), (t0, t1))
}

/// [`matched_stations`] of a spiral: the angles of the circles about its axis,
/// so that a thread's edge and a circle it runs into are drawn along each
/// other.
fn spiral_stations(s: &Spiral, t0: f64, t1: f64) -> Option<Vec<f64>> {
    let axis = plane_axis(s.z)?;
    let first = axis.dot(&s.y()).atan2(axis.dot(&s.x));
    stations_from(first, (t0, t1), &|a| a, (t0, t1))
}

/// The angles a whole number of steps on from `first` between `a` and `b`, as
/// the parameters `param` gives them, and the ends `t0` and `t1`.
fn stations_from(
    first: f64,
    (a, b): (f64, f64),
    param: &dyn Fn(f64) -> f64,
    (t0, t1): (f64, f64),
) -> Option<Vec<f64>> {
    const TURN: f64 = 2.0 * SAMPLES as f64;
    const FEWEST: f64 = 8.0;
    /// A station this share of a step from an end is the end.
    const AT_END: f64 = 1e-6;
    let (lo, hi) = (a.min(b), a.max(b));
    let round = std::f64::consts::TAU;
    let halved = (FEWEST * round / (TURN * (hi - lo))).log2().ceil().max(0.0);
    let step = round / (TURN * halved.exp2());
    if !(step > 0.0 && step.is_finite()) {
        return None;
    }
    let (from, to) = ((lo - first) / step, (hi - first) / step);
    let mut ts = vec![t0];
    let ks = (from + AT_END).ceil() as i64..=(to - AT_END).floor() as i64;
    ts.extend(ks.map(|k| param(first + k as f64 * step)));
    if b < a {
        ts[1..].reverse();
    }
    ts.push(t1);
    Some(ts)
}

impl PieceShape {
    /// The straight piece from `a` to `b`.
    pub(crate) fn line(a: Point3, b: Point3) -> PieceShape {
        PieceShape {
            straight: true,
            tol: 0.0,
            samples: vec![a, b],
            near: [[b, b], [a, a]],
            curve: PieceCurve::Line,
        }
    }

    /// The whole of `curve` over `range`, from the vertex at `a` to the one at
    /// `b`, kept as it is ([`PieceCurve::Kept`]).
    pub(crate) fn kept(
        curve: &dyn Curve,
        (t0, t1): (f64, f64),
        (a, b): (Point3, Point3),
        scale: f64,
    ) -> Result<PieceShape, GeneralBooleanError> {
        let refused = || GeneralBooleanError::Arrangement("a kept edge does not evaluate");
        let at = |t: f64| curve.point_at(t).map_err(|_| refused());
        let mut samples = Vec::with_capacity(SAMPLES + 1);
        samples.push(a);
        for k in 1..SAMPLES {
            samples.push(at(t0 + (t1 - t0) * k as f64 / SAMPLES as f64)?);
        }
        samples.push(b);
        if samples.iter().any(|p| !p.is_finite()) {
            return Err(refused());
        }
        let chord = b - a;
        let len = chord.magnitude();
        let straight = len > 0.0
            && samples
                .iter()
                .all(|p| (*p - a).cross(&chord).magnitude() <= tol::LINEAR * len);
        let curve = PieceCurve::Kept {
            curve: Arc::from(curve.clone_box()),
            t0,
            t1,
        };
        if straight {
            return Ok(PieceShape {
                curve,
                ..PieceShape::line(a, b)
            });
        }
        let length: f64 = samples.windows(2).map(|w| w[0].distance(&w[1])).sum();
        // The points of the curve some lengths in from an end, the lengths told
        // by the chords. A curve that ends off its vertex is drawn from the
        // vertex, and its points moved by as much: it leaves the way it runs.
        let within = |back: bool, reach: f64| -> Result<Point3, GeneralBooleanError> {
            let n = samples.len();
            let from = |k: usize| if back { n - 1 - k } else { k };
            let t = |k: f64| t0 + (t1 - t0) * k / SAMPLES as f64;
            let gap = samples[from(0)] - at(if back { t1 } else { t0 })?;
            let mut left = reach;
            for k in 1..n {
                let (p, q) = (from(k - 1), from(k));
                let d = samples[p].distance(&samples[q]);
                if d >= left && d > 0.0 {
                    return Ok(at(t(p as f64 + (q as f64 - p as f64) * (left / d)))? + gap);
                }
                left -= d;
            }
            Ok(samples[from(n - 1)])
        };
        let (s1, s2) = (
            (1e-6 * scale).min(0.25 * length),
            (1e-3 * scale).min(0.5 * length),
        );
        Ok(PieceShape {
            straight: false,
            tol: 0.0,
            near: [
                [within(false, s1)?, within(false, s2)?],
                [within(true, s1)?, within(true, s2)?],
            ],
            samples,
            curve,
        })
    }

    /// Whether it is an operand's edge kept as it is.
    pub(crate) fn is_kept(&self) -> bool {
        matches!(self.curve, PieceCurve::Kept { .. })
    }

    /// The piece of `curve` over `range` of its parameter (increasing; past
    /// the curve's own range on a closed one, which its closed form reads
    /// periodically); `scale` is the size the bends are read at.
    pub(crate) fn from_curve(
        curve: &dyn Curve,
        range: (f64, f64),
        scale: f64,
    ) -> Result<PieceShape, GeneralBooleanError> {
        let e = EdgeCurve::read(curve)?;
        let (t0, t1) = range;
        let at = |t: f64| e.eval(t);
        let shape_curve = match &e.form {
            Form::Line { .. } => return Ok(PieceShape::line(at(t0), at(t1))),
            Form::Trig(g) => {
                let (a, b) = (g.angle(t0), g.angle(t1));
                match g.circle_radius() {
                    Some(radius) => PieceCurve::Circle {
                        centre: g.c,
                        normal: g
                            .normal()
                            .ok_or(GeneralBooleanError::Arrangement("a circle has no plane"))?,
                        radius,
                    },
                    None => {
                        let (major, minor) = (g.u.magnitude(), g.v.magnitude());
                        let (Some(ma), Some(mi)) = (unit(g.u), unit(g.v)) else {
                            return Err(GeneralBooleanError::Arrangement("an ellipse has no axes"));
                        };
                        if ma.dot(&mi).abs() > 1e-9 {
                            return Err(GeneralBooleanError::Arrangement(
                                "an ellipse's axes are not square",
                            ));
                        }
                        PieceCurve::Ellipse {
                            centre: g.c,
                            major_axis: ma,
                            minor_axis: mi,
                            major,
                            minor,
                            t0: a,
                            t1: b,
                        }
                    }
                }
            }
            Form::Swept(b) => PieceCurve::Swept {
                branch: Box::new((*b).clone()),
                t0,
                t1,
            },
            Form::Solved(b) => PieceCurve::Solved {
                branch: Box::new((*b).clone()),
                t0,
                t1,
            },
            Form::Spiral(s) => PieceCurve::Spiral {
                spiral: **s,
                t0,
                t1,
            },
            Form::Spline(_) => match curve.as_any().downcast_ref::<NurbsCurve>() {
                Some(n) => PieceCurve::Conic {
                    curve: Box::new(n.clone()),
                    t0,
                    t1,
                },
                None => {
                    return Err(GeneralBooleanError::Arrangement(
                        "a piece's spline is not a NURBS curve",
                    ))
                }
            },
            _ => {
                return Err(GeneralBooleanError::Arrangement(
                    "a piece's curve is not a line, circle, ellipse, conic, spiral, swept or solved branch",
                ))
            }
        };
        let stations = match &e.form {
            Form::Trig(g) => matched_stations(g, t0, t1),
            Form::Spiral(s) => spiral_stations(s, t0, t1),
            _ => None,
        };
        let samples: Vec<Point3> = match stations {
            Some(ts) => ts.into_iter().map(at).collect(),
            None => (0..=SAMPLES)
                .map(|k| at(t0 + (t1 - t0) * k as f64 / SAMPLES as f64))
                .collect(),
        };
        if samples.iter().any(|p| !p.is_finite()) {
            return Err(GeneralBooleanError::Arrangement(
                "a piece does not evaluate",
            ));
        }
        let length: f64 = samples.windows(2).map(|w| w[0].distance(&w[1])).sum();
        let speed = |t: f64| e.d1(t).magnitude();
        let near = |from: f64, sign: f64| -> [Point3; 2] {
            let v = speed(from).max(1e-300);
            let s1 = (1e-6 * scale).min(0.25 * length);
            let s2 = (1e-3 * scale).min(0.5 * length);
            [at(from + sign * s1 / v), at(from + sign * s2 / v)]
        };
        Ok(PieceShape {
            straight: false,
            tol: 0.0,
            near: [near(t0, 1.0), near(t1, -1.0)],
            samples,
            curve: shape_curve,
        })
    }

    /// Its middle point.
    pub(crate) fn mid(&self) -> Point3 {
        if self.straight {
            return (self.samples[0] + self.samples[1]) * 0.5;
        }
        self.samples[self.samples.len() / 2]
    }

    /// The direction it runs at its middle, along its parameter.
    pub(crate) fn mid_tangent(&self) -> Vector3 {
        let n = self.samples.len();
        if self.straight || n < 3 {
            return self.samples[n - 1] - self.samples[0];
        }
        self.samples[n / 2 + 1] - self.samples[n / 2 - 1]
    }
}

/// Pieces drawn in a face's chart, between the pool's points.
///
/// On a torus's annulus chart ([`Chart::Torus`]) a node id at or past
/// `points.len()` is the outer image (a period past the cut) of the vertex
/// `id − points.len()`, and a vertex on the cut with its own id is the inner
/// image; a half is drawn from its start node's image, each sample's angle
/// from the cut continued from the last ([`ChartGeo::torus_half`]).
pub(crate) struct ChartGeo<'a> {
    pub chart: Chart,
    pub shapes: &'a [PieceShape],
    pub points: &'a [Point3],
}

/// The distance from a torus's cut meridian within which a vertex lies on it.
const ON_CUT: f64 = 10.0 * super::tol::LINEAR;

impl ChartGeo<'_> {
    /// The point of node `id` and whether it is a vertex's outer image.
    fn node_point(&self, id: usize) -> (Point3, bool) {
        let n = self.points.len();
        if id >= n {
            (self.points[id - n], true)
        } else {
            (self.points[id], false)
        }
    }

    /// On a torus chart, whether `p` lies on the cut meridian (within
    /// [`ON_CUT`]).
    pub(crate) fn on_cut(&self, p: Point3) -> bool {
        let Chart::Torus { frame, .. } = self.chart else {
            return false;
        };
        let Some((up, _)) = self.chart.torus_angles(p) else {
            return false;
        };
        let w = p - frame.origin;
        let rho = w.dot(&frame.x).hypot(w.dot(&frame.y));
        up.min(std::f64::consts::TAU - up) * rho <= ON_CUT
    }

    /// On a torus chart, node `id`'s angles: `u′` 0 for a vertex on the cut
    /// with its own id, a period for its outer image.
    fn node_angles(&self, id: usize) -> (f64, f64) {
        let (p, outer) = self.node_point(id);
        let (up, v) = self.chart.torus_angles(p).unwrap_or((0.0, 0.0));
        if outer {
            (std::f64::consts::TAU, v)
        } else if self.on_cut(p) {
            (0.0, v)
        } else {
            (up, v)
        }
    }

    /// `up`, an angle from the cut, moved by whole periods nearest `prev`.
    fn continued(up: f64, prev: f64) -> f64 {
        let t = std::f64::consts::TAU;
        up + ((prev - up) / t).round() * t
    }

    /// A half's image on a torus chart: from its start node's image, its
    /// samples continued one from the last, to its end node's image.
    fn torus_half(&self, h: &Half) -> Vec<Vector2> {
        let (u0, v0) = self.node_angles(h.from);
        let (u1, v1) = self.node_angles(h.to);
        let s = &self.shapes[h.piece];
        let n = s.samples.len();
        let mut out = Vec::with_capacity(n.max(2));
        out.push(self.chart.torus_image(u0, v0));
        if !s.straight {
            let mut prev = u0;
            for k in 1..n - 1 {
                let i = if h.fwd { k } else { n - 1 - k };
                let (up, v) = self.chart.torus_angles(s.samples[i]).unwrap_or((0.0, 0.0));
                prev = Self::continued(up, prev);
                out.push(self.chart.torus_image(prev, v));
            }
        }
        out.push(self.chart.torus_image(u1, v1));
        out
    }

    /// The angles a half leaves its start at on a torus chart.
    fn torus_leave(&self, h: &Half) -> (f64, f64) {
        let (u0, v0) = self.node_angles(h.from);
        let o = self.chart.torus_image(u0, v0);
        let s = &self.shapes[h.piece];
        let at = |p: Point3| {
            let (up, v) = self.chart.torus_angles(p).unwrap_or((0.0, 0.0));
            let q = self.chart.torus_image(Self::continued(up, u0), v);
            direction_angle(Vector2::new(q.x - o.x, q.y - o.y)).unwrap_or(0.0)
        };
        if s.straight {
            let (u1, v1) = self.node_angles(h.to);
            let q = self.chart.torus_image(u1, v1);
            let a = direction_angle(Vector2::new(q.x - o.x, q.y - o.y)).unwrap_or(0.0);
            return (a, a);
        }
        let near = if h.fwd { s.near[0] } else { s.near[1] };
        (at(near[0]), at(near[1]))
    }
}

/// A loop's image as one closed polygon in `geo`'s chart. On a torus chart
/// the loop's ids are the vertices' own (no outer image), so the whole loop
/// is drawn continued from its point farthest from the cut: a region of the
/// annulus never crosses the cut, and a stretch along it takes the image its
/// neighbours lead to.
pub(crate) fn loop_polygon(geo: &ChartGeo, lp: &[Half]) -> Vec<Vector2> {
    match ring_runs(geo, lp) {
        Some(runs) => (runs.iter())
            .flat_map(|r| r[..r.len() - 1].iter().copied())
            .collect(),
        None => super::arrange::loop_polygon(geo, lp),
    }
}

/// [`loop_polygon`] drawn along its arcs, for a region thinner than its chords
/// stand off it ([`super::arrange::followed_polygon`]).
pub(crate) fn followed_polygon(geo: &ChartGeo, lp: &[Half]) -> Vec<Vector2> {
    match ring_runs(geo, lp) {
        Some(runs) => (runs.iter())
            .flat_map(|r| super::arrange::followed(r))
            .collect(),
        None => super::arrange::followed_polygon(geo, lp),
    }
}

/// On a torus chart, the image of each half of a loop with both its ends, the
/// whole loop continued as [`loop_polygon`] says; `None` on any other chart.
fn ring_runs(geo: &ChartGeo, lp: &[Half]) -> Option<Vec<Vec<Vector2>>> {
    let Chart::Torus { frame, .. } = geo.chart else {
        return None;
    };
    let mut pts: Vec<Point3> = Vec::new();
    let mut starts: Vec<usize> = Vec::with_capacity(lp.len());
    for h in lp {
        starts.push(pts.len());
        pts.push(geo.points[h.from]);
        let s = &geo.shapes[h.piece];
        let n = s.samples.len();
        if !s.straight {
            for k in 1..n - 1 {
                pts.push(s.samples[if h.fwd { k } else { n - 1 - k }]);
            }
        }
    }
    let angles: Vec<(f64, f64)> = pts
        .iter()
        .map(|p| geo.chart.torus_angles(*p).unwrap_or((0.0, 0.0)))
        .collect();
    let clear = |i: usize| {
        let w = pts[i] - frame.origin;
        let up = angles[i].0;
        up.min(std::f64::consts::TAU - up) * w.dot(&frame.x).hypot(w.dot(&frame.y))
    };
    let Some(k) = (0..pts.len()).max_by(|&a, &b| clear(a).total_cmp(&clear(b))) else {
        return Some(Vec::new());
    };
    let m = pts.len();
    let mut ups = vec![0.0; m];
    ups[k] = angles[k].0;
    let mut prev = ups[k];
    for j in 1..m {
        let i = (k + j) % m;
        prev = ChartGeo::continued(angles[i].0, prev);
        ups[i] = prev;
    }
    let drawn: Vec<Vector2> = (0..m)
        .map(|i| geo.chart.torus_image(ups[i], angles[i].1))
        .collect();
    let runs = starts.iter().enumerate().map(|(n, &from)| {
        let to = starts.get(n + 1).copied().unwrap_or(m);
        let mut run = drawn[from..to].to_vec();
        run.push(drawn[to % m]);
        run
    });
    Some(runs.collect())
}

impl Geometry for ChartGeo<'_> {
    fn image(&self, h: &Half) -> Vec<Vector2> {
        if matches!(self.chart, Chart::Torus { .. }) {
            return self.torus_half(h);
        }
        let (a, b) = (
            self.chart.map(self.points[h.from]),
            self.chart.map(self.points[h.to]),
        );
        let s = &self.shapes[h.piece];
        if s.straight {
            return vec![a, b];
        }
        let n = s.samples.len();
        let mut out: Vec<Vector2> = Vec::with_capacity(n);
        out.push(a);
        for k in 1..n - 1 {
            let i = if h.fwd { k } else { n - 1 - k };
            out.push(self.chart.map(s.samples[i]));
        }
        out.push(b);
        out
    }

    fn leave(&self, h: &Half) -> (f64, f64) {
        if matches!(self.chart, Chart::Torus { .. }) {
            return self.torus_leave(h);
        }
        let s = &self.shapes[h.piece];
        if s.straight {
            let (p, q) = (
                self.chart.map(self.points[h.from]),
                self.chart.map(self.points[h.to]),
            );
            let a = direction_angle(Vector2::new(q.x - p.x, q.y - p.y)).unwrap_or(0.0);
            return (a, a);
        }
        let n = s.samples.len();
        let (start, near) = if h.fwd {
            (s.samples[0], s.near[0])
        } else {
            (s.samples[n - 1], s.near[1])
        };
        let o = self.chart.map(start);
        let angle = |p: Point3| {
            let q = self.chart.map(p);
            direction_angle(Vector2::new(q.x - o.x, q.y - o.y)).unwrap_or(0.0)
        };
        (angle(near[0]), angle(near[1]))
    }
}

#[cfg(test)]
#[path = "piece_tests.rs"]
mod tests;

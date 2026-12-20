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
use super::edge_curve::{EdgeCurve, Form};
use super::error::GeneralBooleanError;
use super::surface::unit;
use super::swept::SweptBranch;
use crate::math::{Point3, Vector2, Vector3};
use crate::primitives::curve::{Curve, NurbsCurve};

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
    /// A plane's section of a cone that is not an ellipse (a parabola's or a
    /// hyperbola's arc), exact as the rational quadratic curve it is, over
    /// `t0..t1` of its own parameter, `t1 > t0`.
    Conic {
        curve: Box<NurbsCurve>,
        t0: f64,
        t1: f64,
    },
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
    /// The points a short and a longer way in from its start (`[0]`) and
    /// from its end (`[1]`), at the same arc lengths for every piece, so
    /// two pieces leaving along one tangent are told apart by their bends.
    pub near: [[Point3; 2]; 2],
    /// Its curve.
    pub curve: PieceCurve,
}

/// Points sampled along a curved piece.
const SAMPLES: usize = 64;

impl PieceShape {
    /// The straight piece from `a` to `b`.
    pub(crate) fn line(a: Point3, b: Point3) -> PieceShape {
        PieceShape {
            straight: true,
            samples: vec![a, b],
            near: [[b, b], [a, a]],
            curve: PieceCurve::Line,
        }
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
                    "a piece's curve is not a line, circle, ellipse, conic or swept branch",
                ))
            }
        };
        let samples: Vec<Point3> = (0..=SAMPLES)
            .map(|k| at(t0 + (t1 - t0) * k as f64 / SAMPLES as f64))
            .collect();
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
pub(crate) struct ChartGeo<'a> {
    pub chart: Chart,
    pub shapes: &'a [PieceShape],
    pub points: &'a [Point3],
}

impl Geometry for ChartGeo<'_> {
    fn image(&self, h: &Half) -> Vec<Vector2> {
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

//! A wall swept straight from a spline or conic edge: a cylinder over a plane
//! curve that is no circle, `S(u, v) = C(u) + v·a`.
//!
//! What crosses such a wall is told on its floor, the plane square to the
//! sweep, where the wall is the one curve its rail throws there:
//!
//! - a plane, or a round cylinder, that holds the sweep's direction meets the
//!   wall in rulings, one over each place its trace crosses the rail;
//! - any other plane meets it in the rail carried along the sweep onto the
//!   plane. A projection along a direction is affine, so the carried rail is
//!   the same spline with its control points carried (Piegl & Tiller 1997,
//!   §4.2): exact, of the rail's own degree;
//! - a second wall of the same direction meets it in rulings, one over each
//!   crossing of the two traces;
//! - an edge crosses it where the edge's shadow crosses the trace.
//!
//! Traces that touch or run along each other are refused: there the walls do
//! not cross, or no point says where.

use super::cci::{proved_curve_curve, CurveCurveMeet};
use super::csi::{proved_curve_surface, CurveSurfaceMeet, HitKind};
use super::edge_curve::{EdgeCurve, Form};
use super::error::GeneralBooleanError;
use super::ssi::BranchCurve;
use super::surface::{unit, AnalyticSurface};
use super::tol;
use crate::math::nurbs::NurbsSurface;
use crate::math::{Matrix4, Point3, Vector3};
use crate::primitives::curve::{Curve, Line, NurbsCurve};
use crate::primitives::surface::RuledSurface;

type Result<T> = std::result::Result<T, GeneralBooleanError>;

/// How far the ways from one rail to the other may differ and the wall still
/// be a sweep, in mm: a thousandth of the tolerance.
const SAME: f64 = 1e-3 * tol::LINEAR;
/// The least sine between the sweep and a plane that cuts across it: nearer
/// along it, the rail is carried so far that rounding shows.
const SLANT: f64 = 1e-3;
/// Newton steps that bring a crossing of two traces to rounding.
const STEPS: usize = 8;

/// The two rails of a strip between two splines of one basis: the strip is
/// then itself a spline, straight across, as the weights only move points
/// along each ruling. `None` for any other.
pub(crate) fn rails(s: &RuledSurface) -> Option<(&NurbsCurve, &NurbsCurve)> {
    let a = s.curve1.as_any().downcast_ref::<NurbsCurve>()?;
    let b = s.curve2.as_any().downcast_ref::<NurbsCurve>()?;
    (a.degree == b.degree
        && a.knots == b.knots
        && a.control_points.len() == b.control_points.len()
        && (a.range.start, a.range.end) == (b.range.start, b.range.end))
        .then_some((a, b))
}

/// The strip between two rails of one basis and one set of weights as a spline
/// surface with the strip's own parameters; `None` for any other.
pub(crate) fn strip(s: &RuledSurface) -> Option<NurbsSurface> {
    let (a, b) = rails(s)?;
    if a.weights != b.weights {
        return None;
    }
    let net = (a.control_points.iter().zip(&b.control_points))
        .map(|(p, q)| vec![*p, *q])
        .collect();
    let weights = a.weights.iter().map(|w| vec![*w, *w]).collect();
    let across = vec![0.0, 0.0, 1.0, 1.0];
    NurbsSurface::new(net, weights, a.knots.clone(), across, a.degree, 1).ok()
}

/// A wall swept straight from its rail.
#[derive(Clone, Debug)]
pub(crate) struct Extruded {
    rail: NurbsCurve,
    along: Vector3,
    /// `along`, unit.
    dir: Vector3,
    /// The rail's shadow on the plane through its first control point square
    /// to the sweep.
    trace: NurbsCurve,
}

/// Where an edge or another wall's trace crosses a wall.
#[derive(Clone, Copy, Debug)]
struct Over {
    /// The other's parameter, and the rail's.
    t: f64,
    u: f64,
}

fn contact(what: &str) -> GeneralBooleanError {
    GeneralBooleanError::UnsupportedContact(format!(
        "{what} a wall swept from a curve, or runs along it"
    ))
}

/// What a plane, a cylinder or another wall leaves on a wall.
#[derive(Default)]
pub(crate) struct Traced {
    pub curves: Vec<(BranchCurve, (f64, f64))>,
}

impl Extruded {
    /// `s` as such a wall; `None` where it is not one.
    pub(crate) fn read(s: &RuledSurface) -> Option<Extruded> {
        let (a, b) = rails(s)?;
        let (p, q) = (a.control_points.first()?, b.control_points.first()?);
        let along = *q - *p;
        let swept = a.weights == b.weights
            && (a.control_points.iter().zip(&b.control_points))
                .all(|(p, q)| (*q - *p - along).magnitude() <= SAME);
        if !swept || along.magnitude() <= tol::BAND {
            return None;
        }
        let dir = unit(along)?;
        let trace = flattened(a, *p, dir);
        Some(Extruded {
            rail: a.clone(),
            along,
            dir,
            trace,
        })
    }

    /// Whether `other` is swept the same way, either way round.
    pub(crate) fn beside(&self, other: &Extruded) -> bool {
        self.dir.cross(&other.dir).magnitude() <= tol::ANGULAR
    }

    fn range(&self) -> (f64, f64) {
        (self.rail.range.start, self.rail.range.end)
    }

    /// Whether every ruling of `s`, or of a plane every line one way in it,
    /// runs along the sweep.
    fn holds_the_sweep(&self, s: &AnalyticSurface) -> bool {
        match s {
            AnalyticSurface::Plane { frame } => frame.z.dot(&self.dir).abs() <= tol::ANGULAR,
            AnalyticSurface::Cylinder { frame, .. } => {
                frame.z.cross(&self.dir).magnitude() <= tol::ANGULAR
            }
            _ => false,
        }
    }

    /// The ruling over the rail's parameter `u`.
    fn ruling(&self, u: f64) -> Result<(BranchCurve, (f64, f64))> {
        let foot = (self.rail.point_at(u))
            .map_err(|_| GeneralBooleanError::Arrangement("a wall's rail does not evaluate"))?;
        let line = Line::new(foot, foot + self.along);
        Ok((BranchCurve::Line(line), (0.0, 1.0)))
    }

    /// The curves in which `s` meets the wall, carried on past nothing but
    /// what `s` itself stops at; `None` where no closed form holds them.
    pub(crate) fn meets(&self, s: &AnalyticSurface) -> Result<Option<Traced>> {
        if self.holds_the_sweep(s) {
            let Some(meet) = proved_curve_surface(&self.rail, self.range(), s)? else {
                return Ok(None);
            };
            let CurveSurfaceMeet::Meets { hits, along } = meet else {
                return Err(contact("a face touches"));
            };
            if !along.is_empty() || hits.iter().any(|h| h.kind == HitKind::Touch) {
                return Err(contact("a face touches"));
            }
            let curves = hits
                .iter()
                .map(|h| self.ruling(h.t))
                .collect::<Result<_>>()?;
            return Ok(Some(Traced { curves }));
        }
        let AnalyticSurface::Plane { frame } = s else {
            return Ok(None);
        };
        let up = frame.z.dot(&self.along);
        if up.abs() < SLANT * self.along.magnitude() {
            return Ok(None);
        }
        // How far along the sweep each control point is carried, in parts of
        // the wall's height.
        let far: Vec<f64> = (self.rail.control_points.iter())
            .map(|p| frame.z.dot(&(frame.origin - *p)) / up)
            .collect();
        let give = tol::LINEAR / up.abs();
        if far.iter().all(|v| *v < -give) || far.iter().all(|v| *v > 1.0 + give) {
            return Ok(Some(Traced::default()));
        }
        let mut cut = self.rail.clone();
        for (p, v) in cut.control_points.iter_mut().zip(&far) {
            *p += self.along * *v;
        }
        Ok(Some(Traced {
            curves: vec![(BranchCurve::Spline(Box::new(cut)), self.range())],
        }))
    }

    /// The rulings in which `other`, swept the same way, meets the wall;
    /// `None` where the crossings of the two traces are not proved.
    pub(crate) fn crossed_by(&self, other: &Extruded) -> Result<Option<Traced>> {
        // Heights over the floor, along the sweep.
        let span = |w: &Extruded| {
            let at = |p: &Point3| (*p - self.trace.control_points[0]).dot(&self.dir);
            let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
            for p in &w.rail.control_points {
                for h in [at(p), at(&(*p + w.along))] {
                    (lo, hi) = (lo.min(h), hi.max(h));
                }
            }
            (lo, hi)
        };
        let (a, b) = (span(self), span(other));
        if a.1 < b.0 - tol::LINEAR || b.1 < a.0 - tol::LINEAR {
            return Ok(Some(Traced::default()));
        }
        let Some(over) = self.over(&other.rail, other.range())? else {
            return Ok(None);
        };
        let curves = over
            .iter()
            .map(|o| self.ruling(o.u))
            .collect::<Result<_>>()?;
        Ok(Some(Traced { curves }))
    }

    /// The points where `edge`, over `range`, crosses the wall between its
    /// ends; `None` where they are not proved, or it touches the wall.
    pub(crate) fn passed(&self, edge: &dyn Curve, range: (f64, f64)) -> Option<Vec<Point3>> {
        let long = self.along.magnitude();
        let mut out = Vec::new();
        for o in self.over(edge, range).ok()?? {
            let p = edge.point_at(o.t).ok()?;
            let height = (p - self.rail.point_at(o.u).ok()?).dot(&self.dir);
            if height >= -tol::LINEAR && height <= long + tol::LINEAR {
                out.push(p);
            }
        }
        Some(out)
    }

    /// Where the shadow of `other` crosses the trace.
    fn over(&self, other: &dyn Curve, range: (f64, f64)) -> Result<Option<Vec<Over>>> {
        let Some(shadow) = self.shadow(other) else {
            return Ok(None);
        };
        let Some(CurveCurveMeet { hits, overlaps }) =
            proved_curve_curve(shadow.as_ref(), range, &self.trace, self.range())?
        else {
            return Ok(None);
        };
        if !overlaps.is_empty() || hits.iter().any(|h| h.kind == HitKind::Touch) {
            return Err(contact("a wall or an edge touches"));
        }
        let own = self.range();
        let settled = |h: &super::cci::CurveCurveHit| {
            settle(shadow.as_ref(), &self.trace, self.dir, (h.t1, h.t2)).map(|(t, u)| Over {
                t: t.clamp(range.0, range.1),
                u: u.clamp(own.0, own.1),
            })
        };
        Ok(hits.iter().map(settled).collect())
    }

    /// `c` carried along the sweep onto the trace's plane, its parameter kept;
    /// `None` where it is no line or spline and does not lie square to the
    /// sweep, or is itself a ruling.
    fn shadow(&self, c: &dyn Curve) -> Option<Box<dyn Curve>> {
        let floor = *self.trace.control_points.first()?;
        let drop = |p: Point3| p - self.dir * (p - floor).dot(&self.dir);
        if let Some(l) = c.as_any().downcast_ref::<Line>() {
            let (a, b) = (drop(l.start), drop(l.end));
            return (a.distance(&b) > SLANT * l.start.distance(&l.end))
                .then(|| Box::new(Line::new(a, b)) as Box<dyn Curve>);
        }
        if let Some(n) = c.as_any().downcast_ref::<NurbsCurve>() {
            return Some(Box::new(flattened(n, floor, self.dir)));
        }
        let Form::Trig(t) = EdgeCurve::read(c).ok()?.form else {
            return None;
        };
        let square = t.normal()?.cross(&self.dir).magnitude() <= tol::ANGULAR;
        square.then(|| c.transform(&Matrix4::from_translation(&(drop(t.c) - t.c))))
    }
}

/// `c` carried along the unit `dir` onto the plane through `floor` square to
/// it.
fn flattened(c: &NurbsCurve, floor: Point3, dir: Vector3) -> NurbsCurve {
    let mut out = c.clone();
    for p in &mut out.control_points {
        *p -= dir * (*p - floor).dot(&dir);
    }
    out
}

/// The crossing of `a` and `b`, in one plane square to `n`, near the
/// parameters `at`, by Newton steps; `None` where they do not settle.
fn settle(a: &dyn Curve, b: &dyn Curve, n: Vector3, at: (f64, f64)) -> Option<(f64, f64)> {
    let (mut t, mut u) = at;
    let mut off = f64::INFINITY;
    for _ in 0..STEPS {
        let (p, q) = (a.evaluate(t).ok()?, b.evaluate(u).ok()?);
        let gap = q.position - p.position;
        if gap.magnitude() >= 0.5 * off {
            break;
        }
        off = gap.magnitude();
        let (d, e) = (p.derivative1, q.derivative1);
        // `t'·d − u'·e = gap` in the plane.
        let det = n.dot(&d.cross(&e));
        let step = (n.dot(&gap.cross(&e)) / det, n.dot(&gap.cross(&d)) / det);
        if !(step.0.is_finite() && step.1.is_finite()) {
            return None;
        }
        (t, u) = (t + step.0, u + step.1);
    }
    let gap = a.point_at(t).ok()?.distance(&b.point_at(u).ok()?);
    (gap <= tol::LINEAR).then_some((t, u))
}

#[cfg(test)]
#[path = "extruded_tests.rs"]
mod tests;

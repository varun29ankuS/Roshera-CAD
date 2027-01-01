//! A wall turned about an axis from a spline or conic edge that is no meridian
//! the pipeline reads ([`super::meridian`]).
//!
//! What shares the wall's axis (a plane square to it, a coaxial cylinder,
//! cone or ball) meets it in circles, one through each place where the edge
//! crosses it: exact, and none missed, as the crossings are proved. The wall
//! itself is written exactly as a rational spline, a full turn as four
//! quarter arcs that meet at one speed (Piegl & Tiller 1997, §8.5).

use super::csi::{proved_curve_surface, CurveSurfaceMeet, HitKind};
use super::error::GeneralBooleanError;
use super::extruded::Traced;
use super::sheet::Sheet;
use super::ssi::BranchCurve;
use super::surface::{unit, AnalyticSurface};
use super::tol;
use crate::math::nurbs::NurbsSurface;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Circle, Curve, NurbsCurve};
use crate::primitives::surface::SurfaceOfRevolution;
use std::f64::consts::{FRAC_PI_2, TAU};

type Result<T> = std::result::Result<T, GeneralBooleanError>;

/// A wall turned from its profile.
#[derive(Clone, Debug)]
pub(crate) struct TurnedWall {
    origin: Point3,
    axis: Vector3,
    profile: NurbsCurve,
    /// How far round it goes from the profile, right-handed about the axis.
    angle: f64,
}

impl TurnedWall {
    /// `s` as such a wall; `None` where its profile is no spline, or comes
    /// to the axis.
    pub(crate) fn read(s: &SurfaceOfRevolution) -> Option<TurnedWall> {
        let wall = TurnedWall {
            origin: s.axis_origin,
            axis: unit(s.axis_direction)?,
            profile: s
                .profile_curve
                .as_any()
                .downcast_ref::<NurbsCurve>()?
                .clone(),
            angle: s.angle,
        };
        let off = |p: &Point3| wall.arm(*p).1.magnitude() > tol::BAND;
        (wall.angle > tol::ANGULAR
            && wall.angle <= TAU + tol::ANGULAR
            && wall.profile.control_points.iter().all(off))
        .then_some(wall)
    }

    /// Whether it goes all the way round.
    fn whole(&self) -> bool {
        (self.angle - TAU).abs() <= tol::ANGULAR
    }

    /// The point of the axis level with `p`, and the way from it to `p`.
    fn arm(&self, p: Point3) -> (Point3, Vector3) {
        let foot = self.origin + self.axis * (p - self.origin).dot(&self.axis);
        (foot, p - foot)
    }

    /// The wall as a patch with the wall's own normal, its first parameter the
    /// profile's.
    pub(crate) fn sheet(&self) -> Option<Sheet> {
        let arcs = (self.angle / FRAC_PI_2 - tol::ANGULAR).ceil().max(1.0) as usize;
        let half = 0.5 * self.angle / arcs as f64;
        let mut net = Vec::with_capacity(self.profile.control_points.len());
        let mut weights = Vec::with_capacity(self.profile.control_points.len());
        for (p, w) in self
            .profile
            .control_points
            .iter()
            .zip(&self.profile.weights)
        {
            let (foot, arm) = self.arm(*p);
            let side = self.axis.cross(&arm);
            let mut row = Vec::with_capacity(2 * arcs + 1);
            let mut heavy = Vec::with_capacity(2 * arcs + 1);
            for k in 0..=2 * arcs {
                // The last of a full turn is the first, to the bit.
                let at = if self.whole() { k % (2 * arcs) } else { k };
                let (sin, cos) = (at as f64 * half).sin_cos();
                // Between two points of the arc, where its tangents there meet.
                let bent = if k % 2 == 1 { half.cos() } else { 1.0 };
                row.push(foot + (arm * cos + side * sin) / bent);
                heavy.push(w * bent);
            }
            net.push(row);
            weights.push(heavy);
        }
        let mut round = vec![0.0; 3];
        for k in 1..arcs {
            round.extend([k as f64 / arcs as f64; 2]);
        }
        round.extend([1.0; 3]);
        let (degree, knots) = (self.profile.degree, self.profile.knots.clone());
        let sheet = Sheet::new(&NurbsSurface::new(net, weights, knots, round, degree, 2).ok()?);
        let sheet = sheet.ok()?;
        Some(if self.whole() {
            sheet.going_round()
        } else {
            sheet
        })
    }

    /// Whether `s` is turned about the wall's axis too.
    pub(crate) fn shares_its_axis(&self, s: &AnalyticSurface) -> bool {
        let frame = match s {
            AnalyticSurface::Plane { frame } => {
                return frame.z.cross(&self.axis).magnitude() <= tol::ANGULAR
            }
            AnalyticSurface::Sphere { frame, .. } => {
                return self.arm(frame.origin).1.magnitude() <= tol::ANGULAR * tol::MODEL_SIZE
            }
            AnalyticSurface::Helicoid { .. } => return false,
            other => other.frame(),
        };
        frame.z.cross(&self.axis).magnitude() <= tol::ANGULAR
            && self.arm(frame.origin).1.magnitude() <= tol::LINEAR
    }

    /// The circles in which `s` meets the wall; `None` where no closed form
    /// holds the meeting.
    pub(crate) fn meets(&self, s: &AnalyticSurface) -> Result<Option<Traced>> {
        if !(self.whole() && self.shares_its_axis(s)) {
            return Ok(None);
        }
        let range = (self.profile.range.start, self.profile.range.end);
        let touches = || {
            GeneralBooleanError::UnsupportedContact(format!(
                "a {} touches a wall turned from a curve, or runs along it",
                s.kind()
            ))
        };
        let hits = match proved_curve_surface(&self.profile, range, s)? {
            None => return Ok(None),
            Some(CurveSurfaceMeet::InSurface) => return Err(touches()),
            Some(CurveSurfaceMeet::Meets { hits, along }) => {
                if !along.is_empty() || hits.iter().any(|h| h.kind == HitKind::Touch) {
                    return Err(touches());
                }
                hits
            }
        };
        let circle = |t: f64| -> Option<(BranchCurve, (f64, f64))> {
            let (centre, arm) = self.arm(self.profile.point_at(t).ok()?);
            let c = Circle::new(centre, self.axis, arm.magnitude()).ok()?;
            let r = c.parameter_range();
            Some((BranchCurve::Circle(c), (r.start, r.end)))
        };
        let curves = hits.iter().map(|h| circle(h.t)).collect::<Option<_>>();
        curves
            .map(|curves| Some(Traced { curves }))
            .ok_or(GeneralBooleanError::Arrangement(
                "a turned wall's section does not evaluate",
            ))
    }
}

#[cfg(test)]
#[path = "turned_wall_tests.rs"]
mod tests;

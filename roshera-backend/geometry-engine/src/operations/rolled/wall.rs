//! What the ball rolls on: a face's surface, or an edge.

use crate::math::{MathResult, Point3, Tolerance, Vector3};
use crate::primitives::curve::Curve;
use crate::primitives::surface::{Surface, SurfaceType};

/// An edge the ball rolls along.
pub(super) struct Rail<'a> {
    pub curve: &'a dyn Curve,
    /// 1 where the ball is outside of the part, -1 where it is inside.
    pub side: f64,
    pub tol: Tolerance,
}

/// How far a point is off what the ball rolls on: outside of it is more than nothing. With
/// the way out there, and the nearest point.
pub(super) trait Off {
    fn off(&mut self, p: Point3) -> Option<(f64, Vector3, Point3)>;
}

impl Off for Rail<'_> {
    fn off(&mut self, p: Point3) -> Option<(f64, Vector3, Point3)> {
        let (_, near) = self.curve.closest_point(&p, self.tol).ok()?;
        let away = p - near;
        let far = away.magnitude();
        (far > self.tol.distance()).then(|| (far * self.side, away * (self.side / far), near))
    }
}

/// A face's surface as the wall the blend lies on.
pub(super) struct Wall<'a> {
    pub surface: &'a dyn Surface,
    /// Of the surface's own normal, to point out of the part.
    pub out: f64,
    pub near: Option<(f64, f64)>,
    /// Whether it is taken to go on flat past where its surface ends.
    pub goes_on: bool,
    pub tol: Tolerance,
}

impl Wall<'_> {
    /// The nearest place to `p` on from `near`. A search that comes to where a closed
    /// surface begins or ends stops there, though the surface goes on from its other end:
    /// it is taken up again from that one, and the nearer of the two is it.
    fn across_a_seam(&self, p: &Point3, near: (f64, f64)) -> MathResult<(f64, f64)> {
        let here = self.surface.closest_point_near(p, near, self.tol)?;
        let ((u0, u1), (v0, v1)) = self.surface.parameter_bounds();
        // The other end of a range whose first or last `at` is.
        let other = |at: f64, from: f64, to: f64| match at {
            _ if at <= from => Some(to),
            _ if at >= to => Some(from),
            _ => None,
        };
        let far = |(u, v): (f64, f64)| Ok(self.surface.point_at(u, v)?.distance(p));
        let mut best = (far(here)?, here);
        let along = other(here.0, u0, u1).filter(|_| self.surface.is_closed_u());
        let across = other(here.1, v0, v1).filter(|_| self.surface.is_closed_v());
        for from in [along.map(|u| (u, here.1)), across.map(|v| (here.0, v))] {
            let Some(from) = from else { continue };
            let there = self.surface.closest_point_near(p, from, self.tol)?;
            let away: f64 = far(there)?;
            if away < best.0 {
                best = (away, there);
            }
        }
        Ok(best.1)
    }

    /// Whether the wall ends at `uv`, short of being square under what stands `away` from it
    /// there.
    fn ends_short(&self, away: &Vector3, (u, v): (f64, f64)) -> Option<bool> {
        let ((u0, u1), (v0, v1)) = self.surface.parameter_bounds();
        let there = self.surface.evaluate_full(u, v).ok()?;
        let past = |closed: bool, at: f64, from: f64, to: f64, along: &Vector3| {
            let on = away.dot(along);
            !closed && (at <= from && on < 0.0 || at >= to && on > 0.0)
        };
        Some(
            past(self.surface.is_closed_u(), u, u0, u1, &there.du)
                || past(self.surface.is_closed_v(), v, v0, v1, &there.dv),
        )
    }
}

impl Off for Wall<'_> {
    fn off(&mut self, p: Point3) -> Option<(f64, Vector3, Point3)> {
        // A round wall goes on past what the face has of it: the ball is looked for on
        // either side of where it goes from face to face.
        let round = matches!(
            self.surface.surface_type(),
            SurfaceType::Cylinder | SurfaceType::Cone
        );
        let uv = match self.near {
            _ if round => self.surface.exact_uv(&p),
            Some(near) => self.across_a_seam(&p, near),
            None => self.surface.closest_point(&p, self.tol),
        };
        let (u, v) = uv.ok()?;
        self.near = Some((u, v));
        let mut foot = self.surface.point_at(u, v).ok()?;
        let normal = self.surface.normal_at(u, v).ok()? * self.out;
        if self.goes_on && !round && self.ends_short(&(p - foot), (u, v))? {
            foot = p - normal * (p - foot).dot(&normal);
        }
        let away = p - foot;
        let far = away.magnitude();
        if far <= self.tol.distance() {
            return Some((away.dot(&normal), normal, foot));
        }
        let side = if away.dot(&normal) < 0.0 { -1.0 } else { 1.0 };
        Some((far * side, away * (side / far), foot))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)] // Reason: test assertions
mod tests {
    use super::*;
    use crate::math::nurbs::NurbsSurface;
    use crate::primitives::surface::GeneralNurbsSurface;
    use std::f64::consts::{FRAC_1_SQRT_2, TAU};

    /// A round wall drawn as a spline that begins and ends at one line: the foot of a point
    /// just past that line, looked for from just before it, is past it too.
    #[test]
    fn a_foot_goes_on_over_where_a_closed_wall_begins() {
        const R: f64 = 5.0;
        let corner = [1.0, 1.0, 0.0, -1.0, -1.0, -1.0, 0.0, 1.0, 1.0];
        let poles = |i: usize| {
            let (x, y) = (corner[i], corner[(i + 6) % 8]);
            [0.0, 4.0].map(|z| Point3::new(R * x, R * y, z)).to_vec()
        };
        let weigh = |i: usize| vec![if i % 2 == 0 { 1.0 } else { FRAC_1_SQRT_2 }; 2];
        let nurbs = NurbsSurface::new(
            (0..9).map(poles).collect(),
            (0..9).map(weigh).collect(),
            [
                0.0, 0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0, 1.0,
            ]
            .to_vec(),
            [0.0, 0.0, 1.0, 1.0].to_vec(),
            2,
            1,
        );
        let wall = GeneralNurbsSurface {
            nurbs: nurbs.unwrap(),
        };
        for (near, angle) in [(0.999, 0.02), (0.001, TAU - 0.02)] {
            let way = Vector3::new(f64::cos(angle), f64::sin(angle), 0.0);
            let up = Vector3::Z * 2.0;
            let mut off = Wall {
                surface: &wall,
                out: 1.0,
                near: Some((near, 0.5)),
                goes_on: false,
                tol: Tolerance::default(),
            };
            let (far, _, foot) = off.off(way * (R + 0.3) + up).unwrap();
            assert!((far.abs() - 0.3).abs() < 1e-6, "from {near}: {far}");
            assert!(
                foot.distance(&(way * R + up)) < 1e-6,
                "from {near}: {foot:?}"
            );
        }
    }
}

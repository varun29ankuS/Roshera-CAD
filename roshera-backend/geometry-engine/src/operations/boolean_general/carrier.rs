//! What a solved curve ([`super::solved`]) and the search for its branches
//! ([`super::ssi::solve`]) ask of a surface, so that neither is tied to the
//! five analytic kinds: [`Carrier`], the surface as the zero set of a
//! function near a point, with bounds that hold over a whole ball, and
//! [`Patch`], the surface as a map of a parameter plane, with bounds that
//! hold over a whole cell.
//!
//! Every bound here is an upper bound, never a reading: they are the only
//! place where a proof trusts the surface.
//!
//! **The five kinds.** `f` is the signed distance. With `ρ` the distance from
//! the axis, `e` the unit radial direction and `r` the ball's radius:
//! - cylinder: `∇²f = (I − ee − zz)/ρ`, at most `1/(ρ − r)` over the ball;
//! - cone: the same times `cos α`, along the axis linear;
//! - sphere: `(I − nn)/|w|`;
//! - torus: `1/d` round the tube, `d` the distance from its centre circle, and
//!   `cos v/ρ` round the axis.
//!
//! The third derivative of `|x|` is the cubic form `−3 (a·n)|a⊥|²/|x|²`,
//! at most `2/(√3·|x|²)` on unit vectors ([`CUBIC`]); a torus's follows by the
//! chain rule through `(ρ, z)`.

use std::f64::consts::{FRAC_PI_2, TAU};
use std::fmt;
use std::sync::Arc;

use super::surface::{helicoid_form, unit, AnalyticSurface};
use super::swept::transform_surface;
use crate::math::{Matrix4, Point3, Vector2, Vector3};

/// The largest the cubic form `3 (a·n)|a⊥|²` is on unit vectors: `2/√3`,
/// rounded up.
const CUBIC: f64 = 1.154_700_6;

/// A surface's function at a point.
#[derive(Clone, Copy, Debug)]
pub struct Local {
    /// The signed distance.
    pub value: f64,
    /// Its gradient, a unit vector.
    pub grad: Vector3,
    /// The image to hand to the next call beside this point.
    pub uv: Vector2,
}

/// A surface as the zero set of its signed distance near a point. `near` is a
/// guess at the image of the point asked about, the image of one a step
/// away; a surface in closed form needs none. `None` says the surface cannot
/// answer there (an axis, an apex, a foot not found), never that it is not
/// there.
pub trait Carrier: fmt::Debug + Send + Sync {
    /// The signed distance and its gradient at `p`, to rounding.
    fn local(&self, p: Point3, near: Vector2) -> Option<Local>;

    /// The parameters of the surface's point nearest `p`, periodic ones
    /// continued from `near`.
    fn image(&self, p: Point3, near: Vector2) -> Option<Vector2>;

    /// The signed distance's second derivative at `p`, applied to `d`.
    fn second(&self, p: Point3, near: Vector2, d: Vector3) -> Option<Vector3>;

    /// An upper bound of the second derivative's norm over the ball.
    fn bend(&self, centre: Point3, radius: f64, near: Vector2) -> Option<f64>;

    /// An upper bound of the third derivative's norm over the ball: read
    /// only to prove a touch, which stays refused where there is none.
    fn twist(&self, _centre: Point3, _radius: f64, _near: Vector2) -> Option<f64> {
        None
    }

    /// Whether the ball certainly holds no point of the surface.
    fn clear(&self, centre: Point3, radius: f64, near: Vector2) -> bool;

    /// The size of the largest coordinate it is written with, where that says
    /// more than the point does of how far its values are rounded.
    fn size(&self) -> f64 {
        0.0
    }

    /// Whether the surface reaches `uv`: a walk ends where it does not.
    fn holds(&self, _uv: Vector2) -> bool {
        true
    }

    /// The image under a similarity `m` of scale `k`.
    fn moved(&self, m: &Matrix4, k: f64) -> Option<Arc<dyn Carrier>>;

    /// The analytic surface it is, where it is one.
    fn analytic(&self) -> Option<&AnalyticSurface> {
        None
    }
}

/// A rectangle of a surface's parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    /// The range of `u`.
    pub u: (f64, f64),
    /// The range of `v`.
    pub v: (f64, f64),
}

impl Cell {
    /// Its middle.
    pub fn mid(&self) -> Vector2 {
        Vector2::new(0.5 * (self.u.0 + self.u.1), 0.5 * (self.v.0 + self.v.1))
    }

    /// Half its sides.
    pub fn half(&self) -> (f64, f64) {
        (0.5 * (self.u.1 - self.u.0), 0.5 * (self.v.1 - self.v.0))
    }
}

/// Upper bounds, over a cell, of the norms of a map's derivatives.
#[derive(Clone, Copy, Debug)]
pub struct Reach {
    /// Of `S_u`.
    pub su: f64,
    /// Of `S_v`.
    pub sv: f64,
    /// Of `S_uu`.
    pub suu: f64,
    /// Of `S_uv`.
    pub suv: f64,
    /// Of `S_vv`.
    pub svv: f64,
}

/// A surface as a map of its parameters, twice continuously differentiable
/// inside each cell it gives.
pub trait Patch {
    /// Cells covering every part of the surface inside the box.
    fn cells(&self, lo: Point3, hi: Point3) -> Vec<Cell>;

    /// The point and the first derivatives.
    fn jet(&self, uv: Vector2) -> (Point3, Vector3, Vector3);

    /// The second derivatives `S_uu`, `S_uv`, `S_vv`.
    fn second(&self, uv: Vector2) -> [Vector3; 3];

    /// Bounds over a cell.
    fn reach(&self, cell: &Cell) -> Reach;

    /// An upper bound of the norm of every third derivative over a cell:
    /// read only to prove a touch.
    fn third(&self, _cell: &Cell) -> Option<f64> {
        None
    }
}

/// A point as a surface of revolution sees it: its height along the axis, its
/// distance from the axis and the unit direction out to it.
fn about(o: Point3, z: Vector3, p: Point3) -> (f64, f64, Option<Vector3>) {
    let w = p - o;
    let h = w.dot(&z);
    let out = w - z * h;
    (h, out.magnitude(), unit(out))
}

/// `1/x` for a positive `x`.
fn over(x: f64) -> Option<f64> {
    (x > 0.0).then(|| 1.0 / x)
}

impl Carrier for AnalyticSurface {
    fn local(&self, p: Point3, near: Vector2) -> Option<Local> {
        let f = self.frame();
        let (value, grad) = match *self {
            AnalyticSurface::Plane { .. } => ((p - f.origin).dot(&f.z), f.z),
            AnalyticSurface::Sphere { radius, .. } => {
                let w = p - f.origin;
                (w.magnitude() - radius, unit(w)?)
            }
            AnalyticSurface::Cylinder { radius, .. } => {
                let (_, rho, e) = about(f.origin, f.z, p);
                (rho - radius, e?)
            }
            AnalyticSurface::Cone { half_angle, .. } => {
                let (h, rho, e) = about(f.origin, f.z, p);
                let (sa, ca) = half_angle.sin_cos();
                if rho * sa + h * ca <= 0.0 {
                    return None;
                }
                (rho * ca - h * sa, e? * ca - f.z * sa)
            }
            AnalyticSurface::Torus { major, minor, .. } => {
                let (h, rho, e) = about(f.origin, f.z, p);
                let d = (rho - major).hypot(h);
                let k = over(d)?;
                (d - minor, (e? * (rho - major) + f.z * h) * k)
            }
            // Not read until its bend is bounded: a pair with it is refused.
            AnalyticSurface::Revolved { .. } | AnalyticSurface::Helicoid { .. } => return None,
        };
        Some(Local {
            value,
            grad,
            uv: near,
        })
    }

    fn image(&self, p: Point3, near: Vector2) -> Option<Vector2> {
        Some(self.project_near(p, near))
    }

    fn second(&self, p: Point3, _near: Vector2, d: Vector3) -> Option<Vector3> {
        let f = self.frame();
        // The second derivative of the distance from the axis, applied to `d`.
        let round = |rho: f64, e: Vector3| -> Option<Vector3> {
            let across = d - f.z * d.dot(&f.z);
            Some((across - e * across.dot(&e)) * over(rho)?)
        };
        Some(match *self {
            AnalyticSurface::Plane { .. } => Vector3::ZERO,
            AnalyticSurface::Sphere { .. } => {
                let w = p - f.origin;
                let n = unit(w)?;
                (d - n * d.dot(&n)) * over(w.magnitude())?
            }
            AnalyticSurface::Cylinder { .. } => {
                let (_, rho, e) = about(f.origin, f.z, p);
                round(rho, e?)?
            }
            AnalyticSurface::Cone { half_angle, .. } => {
                let (_, rho, e) = about(f.origin, f.z, p);
                round(rho, e?)? * half_angle.cos()
            }
            AnalyticSurface::Torus { major, .. } => {
                let (h, rho, e) = about(f.origin, f.z, p);
                let e = e?;
                let k = over((rho - major).hypot(h))?;
                let (c, s) = ((rho - major) * k, h * k);
                // Round the tube, and round the axis.
                let t = f.z * c - e * s;
                t * (d.dot(&t) * k) + round(rho, e)? * c
            }
            AnalyticSurface::Revolved { .. } | AnalyticSurface::Helicoid { .. } => return None,
        })
    }

    fn bend(&self, centre: Point3, radius: f64, _near: Vector2) -> Option<f64> {
        let f = self.frame();
        let (h, rho, _) = about(f.origin, f.z, centre);
        match *self {
            AnalyticSurface::Plane { .. } => Some(0.0),
            AnalyticSurface::Sphere { .. } => over((centre - f.origin).magnitude() - radius),
            AnalyticSurface::Cylinder { .. } => over(rho - radius),
            AnalyticSurface::Cone { half_angle, .. } => {
                let (sa, ca) = half_angle.sin_cos();
                if rho * sa + h * ca <= radius {
                    return None;
                }
                Some(ca * over(rho - radius)?)
            }
            AnalyticSurface::Torus { major, .. } => {
                let d = (rho - major).hypot(h);
                Some(over(d - radius)?.max(over(rho - radius)?))
            }
            AnalyticSurface::Revolved { .. } | AnalyticSurface::Helicoid { .. } => None,
        }
    }

    fn twist(&self, centre: Point3, radius: f64, near: Vector2) -> Option<f64> {
        let f = self.frame();
        if let AnalyticSurface::Torus { major, .. } = *self {
            // f = F(q(x)), q = (ρ, z), F the distance from the tube's centre:
            // f''' = F'''[q'³] + 3F''[q', q''] + F'[q'''].
            let (h, rho, _) = about(f.origin, f.z, centre);
            let kd = over((rho - major).hypot(h) - radius)?;
            let kr = over(rho - radius)?;
            return Some(CUBIC * (kd * kd + kr * kr) + 3.0 * kd * kr);
        }
        let k = match *self {
            AnalyticSurface::Plane { .. } => return Some(0.0),
            AnalyticSurface::Cone { half_angle, .. } => {
                // cos α·|x|''' with ρ taken out of the bound of the second.
                self.bend(centre, radius, near)? / half_angle.cos().sqrt()
            }
            _ => self.bend(centre, radius, near)?,
        };
        Some(CUBIC * k * k)
    }

    fn clear(&self, centre: Point3, radius: f64, _near: Vector2) -> bool {
        self.distance(centre) > radius
    }

    fn moved(&self, m: &Matrix4, k: f64) -> Option<Arc<dyn Carrier>> {
        Some(Arc::new(transform_surface(self, m, k)?))
    }

    fn analytic(&self) -> Option<&AnalyticSurface> {
        Some(self)
    }
}

/// The range of `p·d` over the box, from `o`.
fn span_along(lo: Point3, hi: Point3, o: Point3, d: Vector3) -> (f64, f64) {
    let mid = ((lo + hi) * 0.5 - o).dot(&d);
    let half = (hi - lo) * 0.5;
    let reach = half.x * d.x.abs() + half.y * d.y.abs() + half.z * d.z.abs();
    (mid - reach, mid + reach)
}

impl Patch for AnalyticSurface {
    /// An angle is cut at every quarter turn.
    fn cells(&self, lo: Point3, hi: Point3) -> Vec<Cell> {
        let f = self.frame();
        let along = |d: Vector3| span_along(lo, hi, f.origin, d);
        let turn = (0..4).map(|k| (k as f64 * FRAC_PI_2, (k + 1) as f64 * FRAC_PI_2));
        let (us, vs): (Vec<(f64, f64)>, Vec<(f64, f64)>) = match *self {
            AnalyticSurface::Plane { .. } => (vec![along(f.x)], vec![along(f.y)]),
            AnalyticSurface::Cylinder { .. } => (turn.collect(), vec![along(f.z)]),
            AnalyticSurface::Cone { half_angle, .. } => {
                // The length along a ruling is the height over cos α.
                let (h0, h1) = along(f.z);
                let ca = half_angle.cos();
                (turn.collect(), vec![((h0 / ca).max(0.0), h1 / ca)])
            }
            AnalyticSurface::Sphere { .. } => {
                (turn.collect(), vec![(-FRAC_PI_2, 0.0), (0.0, FRAC_PI_2)])
            }
            AnalyticSurface::Torus { major, minor, .. } => {
                let vs = if major < minor {
                    // A spindle torus is its outer surface alone.
                    let m = (-major / minor).acos();
                    vec![
                        (-m, -FRAC_PI_2),
                        (-FRAC_PI_2, 0.0),
                        (0.0, FRAC_PI_2),
                        (FRAC_PI_2, m),
                    ]
                } else {
                    (0..4)
                        .map(|k| (0.25 * k as f64 * TAU, 0.25 * (k + 1) as f64 * TAU))
                        .collect()
                };
                (turn.collect(), vs)
            }
            AnalyticSurface::Revolved { meridian, .. } => {
                let vs = match meridian.poles() {
                    (Some(v0), Some(v1)) => (v0, v1),
                    // Open from its pole on: as far as the box from the axis.
                    (Some(v0), None) => {
                        let far = |d| {
                            let (s0, s1) = along(d);
                            s0.abs().max(s1.abs())
                        };
                        (v0, meridian.at_radius(far(f.x).hypot(far(f.y))))
                    }
                    _ => {
                        let (h0, h1) = along(f.z);
                        (meridian.at_height(h0), meridian.at_height(h1))
                    }
                };
                (turn.collect(), vec![vs])
            }
            AnalyticSurface::Helicoid { slope, rise, .. } => {
                // The angles whose rulings pass between the box's heights, as
                // far out as the box reaches.
                let far = |d| {
                    let (s0, s1) = along(d);
                    s0.abs().max(s1.abs())
                };
                let v = far(f.x).hypot(far(f.y));
                let (h0, h1) = along(f.z);
                let lean = (slope * v).abs();
                let ends = [(h0 - lean) / rise, (h1 + lean) / rise];
                let (u0, u1) = (ends[0].min(ends[1]), ends[0].max(ends[1]));
                let quarters = ((u1 - u0) / FRAC_PI_2).ceil().max(1.0);
                let step = (u1 - u0) / quarters;
                let us = (0..quarters as usize)
                    .map(|k| (u0 + step * k as f64, u0 + step * (k + 1) as f64))
                    .collect();
                (us, vec![(0.0, v)])
            }
        };
        us.iter()
            .flat_map(|&u| vs.iter().map(move |&v| Cell { u, v }))
            .filter(|c| c.u.1 > c.u.0 && c.v.1 > c.v.0)
            .collect()
    }

    fn jet(&self, uv: Vector2) -> (Point3, Vector3, Vector3) {
        self.d1(uv)
    }

    fn second(&self, uv: Vector2) -> [Vector3; 3] {
        let f = self.frame();
        let ((su, cu), (sv, cv)) = (uv.x.sin_cos(), uv.y.sin_cos());
        let (e, de) = (f.x * cu + f.y * su, f.y * cu - f.x * su);
        let zero = Vector3::ZERO;
        match *self {
            AnalyticSurface::Plane { .. } => [zero; 3],
            AnalyticSurface::Cylinder { radius, .. } => [e * -radius, zero, zero],
            AnalyticSurface::Cone { half_angle, .. } => {
                let sa = half_angle.sin();
                [e * (-uv.y * sa), de * sa, zero]
            }
            AnalyticSurface::Sphere { radius, .. } => [
                e * (-radius * cv),
                de * (-radius * sv),
                (e * cv + f.z * sv) * -radius,
            ],
            AnalyticSurface::Torus { major, minor, .. } => [
                e * -(major + minor * cv),
                de * (-minor * sv),
                (e * cv + f.z * sv) * -minor,
            ],
            AnalyticSurface::Revolved { meridian, .. } => {
                let ((dr, _), (ddr, ddz)) = (meridian.rate(uv.y), meridian.turn(uv.y));
                [e * -meridian.at(uv.y).0, de * dr, e * ddr + f.z * ddz]
            }
            AnalyticSurface::Helicoid { slope, rise, .. } => {
                helicoid_form(f, slope, rise).seconds(uv.x, uv.y)
            }
        }
    }

    fn reach(&self, cell: &Cell) -> Reach {
        let reach = |su, sv, suu, suv, svv| Reach {
            su,
            sv,
            suu,
            suv,
            svv,
        };
        match *self {
            AnalyticSurface::Plane { .. } => reach(1.0, 1.0, 0.0, 0.0, 0.0),
            AnalyticSurface::Cylinder { radius, .. } => reach(radius, 1.0, radius, 0.0, 0.0),
            AnalyticSurface::Cone { half_angle, .. } => {
                let sa = half_angle.sin();
                let rho = cell.v.1.abs().max(cell.v.0.abs()) * sa;
                reach(rho, 1.0, rho, sa, 0.0)
            }
            AnalyticSurface::Sphere { radius: r, .. } => reach(r, r, r, r, r),
            AnalyticSurface::Torus { major, minor, .. } => {
                let rho = major + minor;
                reach(rho, minor, rho, minor, minor)
            }
            // Bounded by nothing yet, so no cell of it is ever dropped.
            AnalyticSurface::Revolved { .. } => {
                let any = f64::INFINITY;
                reach(any, any, any, any, any)
            }
            AnalyticSurface::Helicoid { slope, rise, .. } => {
                let v = cell.v.0.abs().max(cell.v.1.abs());
                reach(v.hypot(rise), slope.hypot(1.0), v, 1.0, 0.0)
            }
        }
    }

    fn third(&self, cell: &Cell) -> Option<f64> {
        let r = self.reach(cell);
        Some(r.suu.max(r.suv).max(r.svv))
    }
}

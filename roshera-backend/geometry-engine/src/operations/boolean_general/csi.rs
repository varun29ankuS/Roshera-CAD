//! Curve × surface intersection: where an edge curve of one solid meets an
//! analytic face surface of the other, every meeting found and labelled a
//! crossing or a touch, or the curve found lying in the surface.
//!
//! **The touch rule.** A curve whose excursion past a surface is within its
//! touch limit ([`touch_limit`]: [`TOUCH`] for a line or a conic, `LINEAR`
//! for a curve fitted to its points) touches it once, at the excursion's
//! extreme: two crossings with no deeper excursion between them are one
//! touching point. A curve that passes the surface within `LINEAR` without
//! crossing it touches it there.
//!
//! **Routes.** A line against any of the five surfaces, a circle against a
//! plane, a sphere or a cylinder square to it, and a conic against a plane
//! have closed forms (`line_cylinder`, `line_quadric`, `line_torus`,
//! `circle_sphere`, `circle_parallel_cylinder`, `coplanar_circles`,
//! `trig_roots`). A conic against any other surface, and a NURBS curve against
//! any of them, is the surface's implicit form along the curve's polynomial
//! pieces, whose stationary points split each piece into stretches with one
//! crossing at most (`piece_roots`): nothing is stepped over, however close
//! two crossings lie. Every other curve (a swept branch, a NURBS curve of
//! very high degree) is sampled (`numeric_hits`, `sampled_roots`, `settle`),
//! densified where the samples cannot rule a meeting out, with a bound on
//! the work past which the search is a typed refusal.
//!
//! Every hit lies within `LINEAR` of the surface at the curve's own point, or
//! the call is refused.
//!
//! Ported from springrep `src/boolean/csi.rs` (`signed_distance`, `foot`,
//! `Hits`, `in_range`, `angle_in`, `trig_roots`, `line_cylinder`,
//! `line_quadric`, `minimise`, `stationary`, `settle`,
//! `sampled_roots`, `CurveBoxes`, `numeric_hits`, `proved_curve_surface`,
//! `curve_surface`, `curve_surface_in`, `circle_parallel_cylinder`,
//! `coplanar_circles`, `roots_between`, `piece_roots`, `in_order`,
//! `line_torus`, `circle_sphere`) (MIT OR Apache-2.0, Copyright (c) 2026
//! Springcraft, Inc.). See `geometry-engine/NOTICE`.

// Reason: sample, knot and hit vectors are indexed by positions bounded by
// their own lengths (`k + 1 < samples.len()` and the like, checked inline).
#![allow(clippy::indexing_slicing)]

use std::collections::HashMap;
use std::f64::consts::TAU;

use super::edge_curve::{self, EdgeCurve, Form, Piece, Rational, Trig};
use super::error::CsiError;
use super::meridian::Meridian;
use super::numeric::bisect;
use super::revolved;
use super::screw;
use super::surface::{helicoid_form, unit, AnalyticSurface, Frame, ALL_TURNS};
use super::tol;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::Curve;

type Result<T> = std::result::Result<T, CsiError>;

/// The excursion past a surface, in mm, at or below which a line or a conic
/// touches it rather than crossing it twice: the limit the surfaces
/// themselves are asked with (`ssi::touch`), and two curves of one plane
/// (`cci::grazes`). A block's edge 5e-8 mm inside a rod of 5 mm crosses its
/// side at two points 1.4e-3 mm apart, thousands of times the tolerance;
/// read as one touch between them, the edge was not cut where the faces on
/// either side of it were, and the result did not close.
pub const TOUCH: f64 = super::swept::EXACT;

/// The excursion at or below which the curve `e` touches a surface: a curve
/// fitted to its points, or a chain of chords, is itself no truer than
/// `LINEAR`, and dips by that much without meaning to.
fn touch_limit(e: &EdgeCurve) -> f64 {
    match e.form {
        Form::Line { .. } | Form::Trig(_) | Form::Spiral(_) => TOUCH,
        _ => tol::LINEAR,
    }
}

/// The furthest, in mm along the curve, a meeting a route found is moved to
/// bring it within the tolerance of the surface.
const POLISH: f64 = 1e-6;

/// The most distance readings the sampled search takes for one curve.
pub const MAX_SAMPLES: usize = 1 << 16;

/// The most polynomial pieces one curve is split into.
pub const MAX_PIECES: usize = 1 << 14;

/// The highest degree of a surface's implicit form along a piece that is
/// solved through its stationary points; a higher one is sampled. A curve of
/// degree 9, the highest other systems write, against a quadric is of 18.
pub const MAX_PIECE_DEGREE: usize = 18;

/// How a curve meets a surface at one point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitKind {
    /// The curve passes from one side of the surface to the other.
    Crossing,
    /// The curve reaches the surface and stays on its side, to within the
    /// tolerance: a tangent contact, or a pass within `LINEAR`.
    Touch,
}

/// One meeting of a curve with a surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CsiHit {
    /// The curve's parameter.
    pub t: f64,
    /// The curve's point there, within `LINEAR` of the surface.
    pub point: Point3,
    /// Crossing or touch.
    pub kind: HitKind,
}

/// Where a curve, over a parameter range, meets a surface.
#[derive(Clone, Debug, PartialEq)]
pub enum CurveSurfaceMeet {
    /// The whole curve over the range lies within `LINEAR` of the surface.
    InSurface,
    /// The curve meets the surface at isolated points, in order of the
    /// parameter, and lies in it along the given stretches of its parameter
    /// (a polyline's segment or a spline's piece in a plane); all empty where
    /// it misses.
    Meets {
        /// The isolated meetings.
        hits: Vec<CsiHit>,
        /// The stretches `(t0, t1)` along which the curve lies in the
        /// surface.
        along: Vec<(f64, f64)>,
    },
}

impl CurveSurfaceMeet {
    /// The isolated meetings (none for a curve lying in the surface).
    pub fn hits(&self) -> &[CsiHit] {
        match self {
            CurveSurfaceMeet::InSurface => &[],
            CurveSurfaceMeet::Meets { hits, .. } => hits,
        }
    }
}

// ------------------------------------------------------ distances to a surface

/// The signed distance from `p` to `s`, positive on the side of the natural
/// normal (outside a solid of revolution's surface, above a plane), its size
/// the distance to the surface. A cone is the kernel's one nappe: past its
/// apex the nearest point is the apex. A torus is signed as its quartic is,
/// so that the far sheet of a spindle torus's tube counts too.
pub(crate) fn signed_distance(s: &AnalyticSurface, p: Point3) -> f64 {
    match *s {
        AnalyticSurface::Plane { frame } => (p - frame.origin).dot(&frame.z),
        AnalyticSurface::Cylinder { frame, radius } => {
            let w = p - frame.origin;
            w.dot(&frame.x).hypot(w.dot(&frame.y)) - radius
        }
        AnalyticSurface::Sphere { frame, radius } => (p - frame.origin).magnitude() - radius,
        AnalyticSurface::Cone { frame, half_angle } => {
            let w = p - frame.origin;
            let h = w.dot(&frame.z);
            let rho = w.dot(&frame.x).hypot(w.dot(&frame.y));
            let (sa, ca) = half_angle.sin_cos();
            if rho * sa + h * ca < 0.0 {
                w.magnitude()
            } else {
                rho * ca - h * sa
            }
        }
        AnalyticSurface::Torus {
            frame,
            major,
            minor,
        } => {
            let w = p - frame.origin;
            let z = w.dot(&frame.z);
            let rho = w.dot(&frame.x).hypot(w.dot(&frame.y));
            let near = (rho - major).hypot(z) - minor;
            let far = (rho + major).hypot(z) - minor;
            if near.abs() <= far.abs() {
                near * far.signum()
            } else {
                far * near.signum()
            }
        }
        AnalyticSurface::Revolved { frame, meridian } => {
            revolved::signed_distance(&frame, &meridian, p)
        }
        AnalyticSurface::Helicoid { frame, slope, rise } => {
            let form = helicoid_form(&frame, slope, rise);
            let (u, v) = form.nearest(p, ALL_TURNS.0, ALL_TURNS.1);
            let off = p - form.point(u, v);
            off.magnitude() * off.dot(&form.normal(u, v)).signum()
        }
    }
}

/// The point of `s` nearest `p`, where [`signed_distance`] reads the normal.
pub(crate) fn foot(s: &AnalyticSurface, p: Point3) -> Point3 {
    s.foot(p)
}

/// A point in the frame's axes, relative to its origin.
fn to_local(f: &Frame, p: Point3) -> Vector3 {
    let w = p - f.origin;
    Vector3::new(w.dot(&f.x), w.dot(&f.y), w.dot(&f.z))
}

/// A direction in the frame's axes.
fn dir_to_local(f: &Frame, d: Vector3) -> Vector3 {
    Vector3::new(d.dot(&f.x), d.dot(&f.y), d.dot(&f.z))
}

// ------------------------------------------------------------ raw meetings

/// What a route found, before the meetings are checked, merged and labelled:
/// parameters (the kernel curve's), each with whether the route knows it to
/// be a touch, stretches lying in the surface, and whether the whole range
/// does; `proved` where no sample decided anything.
#[derive(Clone, Debug, Default)]
struct Raw {
    ts: Vec<(f64, bool)>,
    along: Vec<(f64, f64)>,
    whole: bool,
    proved: bool,
}

/// A closed form's answer in its own parameter.
#[derive(Clone, Debug, Default, PartialEq)]
struct Hits {
    ts: Vec<f64>,
    on_surface: bool,
    touch: bool,
}

/// Moves an angle by whole turns into `range` when it fits there, `eps`
/// (radians) to spare at its ends.
fn angle_in(t: f64, range: (f64, f64), eps: f64) -> Option<f64> {
    let k = ((range.0 - t) / TAU).ceil();
    let a = t + k * TAU;
    let eps = eps.max(1e-14 * (1.0 + a.abs()));
    if a <= range.1 + eps {
        Some(a.min(range.1))
    } else if (t + (k - 1.0) * TAU - range.0).abs() <= eps {
        Some(range.0)
    } else {
        None
    }
}

/// A conic `c + u cos θ + v sin θ` meets a plane where `A + B cos θ + C sin θ`
/// vanishes.
fn trig_roots(a: f64, b: f64, c: f64) -> Hits {
    let r = b.hypot(c);
    if r <= tol::LINEAR {
        return Hits {
            ts: Vec::new(),
            on_surface: a.abs() <= tol::LINEAR,
            touch: false,
        };
    }
    let phi = c.atan2(b);
    let mut ts = Vec::new();
    let mut touch = false;
    // A dip into the plane by no more than the touch limit, or a pass within the
    // tolerance: at most one touching point, where the curve comes nearest.
    if a.abs() >= r - TOUCH {
        if a.abs() - r <= tol::LINEAR {
            ts.push(if a < 0.0 { phi } else { phi + TAU / 2.0 });
            touch = true;
        }
    } else {
        let w = (-a / r).acos();
        ts.push(phi + w);
        ts.push(phi - w);
    }
    Hits {
        ts,
        on_surface: false,
        touch,
    }
}

/// The crossings of a line `o + t·d` (`d` unit) with the cylinder.
fn line_cylinder(o: Point3, d: Vector3, frame: &Frame, r: f64) -> Hits {
    let lo = to_local(frame, o);
    let ld = dir_to_local(frame, d);
    let a = ld.x * ld.x + ld.y * ld.y;
    if a.sqrt() <= tol::ANGULAR {
        return Hits {
            ts: Vec::new(),
            on_surface: (lo.x.hypot(lo.y) - r).abs() <= tol::LINEAR,
            touch: false,
        };
    }
    let t_near = -(lo.x * ld.x + lo.y * ld.y) / a;
    let m = (lo.x + t_near * ld.x).hypot(lo.y + t_near * ld.y);
    if m > r + tol::LINEAR {
        Hits::default()
    } else if m >= r - TOUCH {
        Hits {
            ts: vec![t_near],
            on_surface: false,
            touch: true,
        }
    } else {
        let h = ((r - m) * (r + m) / a).sqrt();
        Hits {
            ts: vec![t_near - h, t_near + h],
            on_surface: false,
            touch: false,
        }
    }
}

/// The crossings of a line with a quadric whose implicit form along the line
/// is `qa·t² + qb·t + qc`; a pair the line runs between within the tolerance
/// band is one touching point.
fn line_quadric(o: Point3, d: Vector3, s: &AnalyticSurface, qa: f64, qb: f64, qc: f64) -> Hits {
    let at = |t: f64| signed_distance(s, o + d * t).abs();
    if qa.abs() < 1e-300 {
        if qb.abs() < 1e-300 {
            return Hits {
                ts: Vec::new(),
                on_surface: at(0.0) <= tol::LINEAR,
                touch: false,
            };
        }
        return Hits {
            ts: vec![-qc / qb],
            on_surface: false,
            touch: false,
        };
    }
    let t_near = -qb / (2.0 * qa);
    let disc = qb * qb - 4.0 * qa * qc;
    if disc <= 0.0 {
        return if at(t_near) <= tol::LINEAR {
            Hits {
                ts: vec![t_near],
                on_surface: false,
                touch: true,
            }
        } else {
            Hits::default()
        };
    }
    let q = -0.5 * (qb + qb.signum() * disc.sqrt());
    let (mut t1, mut t2) = (q / qa, qc / q);
    if t1 > t2 {
        std::mem::swap(&mut t1, &mut t2);
    }
    // One touching point where the line is within the band midway between
    // the roots, which is where it strays furthest. A pair further apart than
    // a model has one root out where a line nearly parallel to a cone's
    // generator meets it, and the surface's distance read that far out says
    // nothing.
    if (t2 - t1) * d.magnitude() <= tol::MODEL_SIZE && at(t_near) <= TOUCH {
        Hits {
            ts: vec![t_near],
            on_surface: false,
            touch: true,
        }
    } else {
        Hits {
            ts: vec![t1, t2],
            on_surface: false,
            touch: false,
        }
    }
}

/// A line `o + t·d` (`d` unit) against the kernel's one-nappe cone: a
/// generator lies in it from the apex on; otherwise the two-nappe quadric's
/// roots on the cone's own nappe.
fn line_cone(o: Point3, d: Vector3, s: &AnalyticSurface, frame: &Frame, half_angle: f64) -> Raw {
    let lo = to_local(frame, o);
    let ld = dir_to_local(frame, d);
    let s_apex = -lo.dot(&ld);
    let miss = (lo + ld * s_apex).magnitude();
    if miss <= tol::LINEAR && (ld.z.abs() - half_angle.cos()).abs() <= tol::ANGULAR {
        // A generator: the part on the axis's side of the apex lies in the
        // cone, the rest leaves it at the apex.
        let along = if ld.z > 0.0 {
            (s_apex, f64::INFINITY)
        } else {
            (f64::NEG_INFINITY, s_apex)
        };
        return Raw {
            along: vec![along],
            proved: true,
            ..Raw::default()
        };
    }
    let k = half_angle.tan();
    let qa = ld.x * ld.x + ld.y * ld.y - k * k * ld.z * ld.z;
    let qb = 2.0 * (lo.x * ld.x + lo.y * ld.y - k * k * lo.z * ld.z);
    let qc = lo.x * lo.x + lo.y * lo.y - k * k * lo.z * lo.z;
    let hits = line_quadric(o, d, s, qa, qb, qc);
    // The quadric's roots on the far nappe are not the cone's.
    let ts: Vec<(f64, bool)> = hits
        .ts
        .into_iter()
        .filter(|&t| signed_distance(s, o + d * t).abs() <= tol::LINEAR)
        .map(|t| (t, hits.touch))
        .collect();
    Raw {
        ts,
        proved: true,
        ..Raw::default()
    }
}

/// A line against a torus: the torus is the zero set of the quartic
/// `(|p|² + R² − r²)² − 4R²ρ²` along the line, so the quartic's stationary
/// points split the line into stretches with one crossing at most and mark
/// every place it can touch. That holds for a tube that reaches its axis as
/// for a ring: the quartic is the product of the two sheets' own.
fn line_torus(o: Point3, d: Vector3, s: &AnalyticSurface, range: (f64, f64)) -> Vec<f64> {
    match torus_knots(o, d, s, range) {
        Some(knots) => roots_between(&mut |t: f64| signed_distance(s, o + d * t), &knots, TOUCH),
        None => Vec::new(),
    }
}

/// Where a ray crosses a torus, and where it touches it.
#[derive(Default)]
pub(crate) struct TorusRay {
    pub(crate) crosses: Vec<f64>,
    /// Where the quartic is stationary within the tolerance of the surface (a
    /// graze), or the ray starts on it: which side it passes there is not read.
    pub(crate) touches: Vec<f64>,
}

/// Where the ray `o + t·d`, `t ≥ 0`, crosses the torus `s` ([`line_torus`]), and
/// where it touches it.
pub(crate) fn ray_torus(o: Point3, d: Vector3, s: &AnalyticSurface) -> TorusRay {
    let Some(knots) = torus_knots(o, d, s, (0.0, f64::INFINITY)) else {
        return TorusRay::default();
    };
    let mut f = |t: f64| signed_distance(s, o + d * t);
    let touches = knots.iter().copied().filter(|&t| f(t).abs() <= tol::LINEAR);
    let touches = touches.collect();
    TorusRay {
        crosses: roots_between(&mut f, &knots, TOUCH),
        touches,
    }
}

/// The line `o + t·d` over `range` against the torus `s`: the stretch within
/// a sphere a little wider than the torus's, cut at the quartic's stationary
/// points ([`line_torus`]); `None` where the line misses that sphere.
fn torus_knots(o: Point3, d: Vector3, s: &AnalyticSurface, range: (f64, f64)) -> Option<Vec<f64>> {
    let (AnalyticSurface::Torus {
        frame,
        major,
        minor,
    }
    | AnalyticSurface::Revolved {
        frame,
        meridian: Meridian::Spindle { major, minor },
    }) = *s
    else {
        return None;
    };
    // (A lemon's arc has its centre across the axis; its circle is the same.)
    let major = major.abs();
    let (lo, ld) = (to_local(&frame, o), dir_to_local(&frame, d));
    let (big, small) = (major, minor);
    // Only where the line is within a sphere a little wider than the torus's
    // bounding sphere: its ends then lie clear of the torus, so a line
    // tangent to the equator keeps the stretch about its contact.
    let reach = big + small + 1e-3 * (1.0 + big + small);
    let (b, c) = (lo.dot(&ld), lo.dot(&lo) - reach * reach);
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let (t0, t1) = (
        (-b - disc.sqrt()).max(range.0),
        (-b + disc.sqrt()).min(range.1),
    );
    if t0 > t1 {
        return None;
    }
    let k = big * big - small * small;
    let sq = [lo.dot(&lo) + k, 2.0 * b, 1.0];
    let rho = [
        lo.x * lo.x + lo.y * lo.y,
        2.0 * (lo.x * ld.x + lo.y * ld.y),
        ld.x * ld.x + ld.y * ld.y,
    ];
    let mut q = [0.0; 5];
    for i in 0..3 {
        for j in 0..3 {
            q[i + j] += sq[i] * sq[j];
        }
        q[i] -= 4.0 * big * big * rho[i];
    }
    let mut knots = vec![t0];
    knots.extend(edge_curve::stationary_points(&q, t0, t1));
    knots.push(t1);
    Some(knots)
}

/// A circle (radius `r`, centre `c`, in-plane axes `eu`, `ev`, unit normal
/// `n`) against a sphere meets it where it meets the sphere's section in the
/// circle's plane.
fn circle_sphere(g: &Trig, r: f64, n: Vector3, centre: Point3, radius: f64) -> Hits {
    let (eu, ev) = (g.u * (1.0 / r), g.v * (1.0 / r));
    let w = centre - g.c;
    let (lx, ly, lz) = (w.dot(&eu), w.dot(&ev), w.dot(&n));
    let rho2 = (radius - lz.abs()) * (radius + lz.abs());
    if rho2 < 0.0 {
        // The plane misses the sphere; within the tolerance it touches it at
        // the foot.
        let gap = lz.abs() - radius;
        let dd = lx.hypot(ly);
        return if gap <= tol::LINEAR && (dd - r).abs() <= tol::LINEAR {
            Hits {
                ts: vec![ly.atan2(lx)],
                on_surface: false,
                touch: true,
            }
        } else {
            Hits::default()
        };
    }
    coplanar_circles(r, (lx, ly), rho2.sqrt())
}

/// A circle square to a cylinder's axis meets it where it meets the
/// cylinder's section in its own plane; a fillet's tangent contact sampled
/// numerically would split into two nearby crossings.
fn circle_parallel_cylinder(g: &Trig, r: f64, frame: &Frame, radius: f64) -> Hits {
    let (eu, ev) = (g.u * (1.0 / r), g.v * (1.0 / r));
    let w = frame.origin - g.c;
    coplanar_circles(r, (w.dot(&eu), w.dot(&ev)), radius)
}

/// A circle of radius `r` about the origin against another of radius `big`
/// centred at `centre` in its plane: the angles of the meetings.
fn coplanar_circles(r: f64, centre: (f64, f64), big: f64) -> Hits {
    let d = centre.0.hypot(centre.1);
    if d <= tol::LINEAR {
        return Hits {
            ts: Vec::new(),
            on_surface: (r - big).abs() <= tol::LINEAR,
            touch: false,
        };
    }
    if d > r + big + tol::LINEAR || d < (r - big).abs() - tol::LINEAR {
        return Hits::default();
    }
    let toward = centre.1.atan2(centre.0);
    let x = (d * d + r * r - big * big) / (2.0 * d);
    // Touching from outside or inside: a pass within the tolerance, or an
    // overlap no deeper than the touch limit.
    let (outer, inner) = (d - (r + big), d - (r - big).abs());
    let touching =
        (-TOUCH..=tol::LINEAR).contains(&outer) || (-tol::LINEAR..=TOUCH).contains(&inner);
    if touching {
        Hits {
            ts: vec![if x >= 0.0 { toward } else { toward + TAU / 2.0 }],
            on_surface: false,
            touch: true,
        }
    } else {
        let a = (x / r).clamp(-1.0, 1.0).acos();
        Hits {
            ts: vec![toward - a, toward + a],
            on_surface: false,
            touch: false,
        }
    }
}

// -------------------------------------------------------------- numeric

/// Golden-section minimisation of `f` on [a, b].
pub(crate) fn minimise(f: &mut impl FnMut(f64) -> f64, mut a: f64, mut b: f64) -> f64 {
    let g = 0.5 * (5f64.sqrt() - 1.0);
    let mut c = b - g * (b - a);
    let mut d = a + g * (b - a);
    let (mut fc, mut fd) = (f(c), f(d));
    for _ in 0..200 {
        if (b - a).abs() <= 1e-15 * (1.0 + a.abs()) {
            break;
        }
        if fc < fd {
            b = d;
            d = c;
            fd = fc;
            c = b - g * (b - a);
            fc = f(c);
        } else {
            a = c;
            c = d;
            fc = fd;
            d = a + g * (b - a);
            fd = f(d);
        }
    }
    0.5 * (a + b)
}

/// Where `f`'s slope changes sign in [a, b], if it does: an extremum pinned by
/// the sign of the slope, to rounding.
fn stationary(f: &mut impl FnMut(f64) -> f64, a: f64, b: f64) -> Option<f64> {
    let h = 1e-3 * (b - a);
    let mut slope = |t: f64| f(t + h) - f(t - h);
    let (sa, sb) = (slope(a + h), slope(b - h));
    ((sa < 0.0) != (sb < 0.0) && sa != 0.0 && sb != 0.0).then(|| bisect(&mut slope, a + h, b - h))
}

/// A root bisected between samples, moved onto the extremum it lies beside
/// when the curve only touches the surface there, held to [lo, hi]. A touch
/// leaves the surface on one side of it both ways; a curve that runs along
/// the surface has slope changes from rounding alone.
fn settle(f: &mut impl FnMut(f64) -> f64, t: f64, w: f64, (lo, hi): (f64, f64)) -> f64 {
    let (fa, fb) = (f(t - w), f(t + w));
    if (fa < 0.0) != (fb < 0.0) || fa.abs().min(fb.abs()) <= tol::LINEAR {
        return t;
    }
    match stationary(f, t - w, t + w) {
        Some(s) if f(s).abs() <= tol::LINEAR => s.clamp(lo, hi),
        _ => t,
    }
}

/// Sign changes and near-zero minima of `f` from its readings `(t, f(t))` (in
/// order of `t`), and whether every reading lies within the tolerance.
fn sampled_roots(f: &mut impl FnMut(f64) -> f64, samples: &[(f64, f64)]) -> (Vec<f64>, bool) {
    let mut out = Vec::new();
    let (Some(&(first, _)), Some(&(last, _))) = (samples.first(), samples.last()) else {
        return (out, false);
    };
    if samples.iter().all(|s| s.1.abs() <= tol::LINEAR) {
        return (Vec::new(), true);
    }
    for k in 0..samples.len() {
        let (t, v) = samples[k];
        if v == 0.0 {
            out.push(t);
            continue;
        }
        if k + 1 < samples.len() {
            let (t2, v2) = samples[k + 1];
            if v2 != 0.0 && (v < 0.0) != (v2 < 0.0) {
                let r = bisect(f, t, t2);
                out.push(settle(f, r, t2 - t, (first, last)));
            }
        }
        if k > 0 && k + 1 < samples.len() {
            let (tp, vp) = samples[k - 1];
            let (tn, vn) = samples[k + 1];
            let same = (vp < 0.0) == (v < 0.0) && (vn < 0.0) == (v < 0.0);
            if same && v.abs() <= vp.abs() && v.abs() <= vn.abs() {
                // The extremum between the samples, not where |f| first
                // reaches zero: a curve that touches the surface to within the
                // tolerance dips through it by rounding, and its zeros then lie
                // √(dip / curvature) either side of the touching point.
                let s = v.signum();
                let tm = minimise(&mut |x: f64| s * f(x), tp, tn);
                let fm = f(tm);
                if fm.abs() <= tol::LINEAR {
                    // The least value is flat about the touching point:
                    // comparing values places it to √(rounding / curvature)
                    // and no better, the sign of the slope to rounding.
                    let pinned = stationary(f, tp, tn).filter(|&x| f(x).abs() <= tol::LINEAR);
                    out.push(pinned.unwrap_or(tm));
                } else if (fm < 0.0) != (v < 0.0) {
                    out.push(bisect(f, tp, tm));
                    out.push(bisect(f, tm, tn));
                }
            }
        }
    }
    // A sample on the surface (an end of an edge whose vertex lies on the
    // face) shows no change of sign to the next, though the curve may leave
    // it to the far side and cross back before the next sample: the extremum
    // between them on the far side is such a crossing's other bracket.
    for k in 0..samples.len() {
        let (t, v) = samples[k];
        if v.abs() > tol::LINEAR {
            continue;
        }
        for j in [k.wrapping_sub(1), k + 1] {
            let Some(&(tj, vj)) = samples.get(j) else {
                continue;
            };
            if vj.abs() <= tol::LINEAR {
                continue;
            }
            let s = vj.signum();
            let tm = minimise(&mut |x: f64| s * f(x), t.min(tj), t.max(tj));
            if s * f(tm) < -tol::LINEAR {
                out.push(bisect(f, tm, tj));
            }
        }
    }
    // A touch is reached from the sign changes either side of it and from
    // the extremum between.
    (in_order(out), false)
}

/// Parameters in order, two within rounding of each other as one: a
/// crossing at the join of two pieces is found from both.
fn in_order(mut ts: Vec<f64>) -> Vec<f64> {
    ts.sort_by(f64::total_cmp);
    ts.dedup_by(|a, b| (*a - *b).abs() <= 1e-12 * (1.0 + a.abs().max(b.abs())));
    ts
}

/// A curve's boxes over stretches of its parameter, kept while it is tested
/// against many surfaces. One holds the boxes of one curve only.
#[derive(Debug, Default)]
pub(crate) struct CurveBoxes(HashMap<(u64, u64), (Point3, Point3)>);

impl CurveBoxes {
    /// The box of a spline's span `(t0, t1)` (inside one knot span): its
    /// control points' box, which holds the curve there.
    fn span_box(&mut self, r: &Rational, t0: f64, t1: f64) -> (Point3, Point3) {
        *self
            .0
            .entry((t0.to_bits(), t1.to_bits()))
            .or_insert_with(|| r.span_box(0.5 * (t0 + t1)))
    }
}

/// Whether no point of the box `(lo, hi)` lies within the tolerance of `s`:
/// the signed distance's size is the distance, which moves by no more than
/// the box's half diagonal from its centre.
fn box_clear_of(s: &AnalyticSurface, (lo, hi): (Point3, Point3)) -> bool {
    let centre = (lo + hi) * 0.5;
    let half = (hi - lo).magnitude() * 0.5;
    signed_distance(s, centre).abs() > half + tol::LINEAR
}

/// Where `f`, a distance in mm, is zero over a stretch, given `knots` that
/// split it into stretches on which it has at most one root. A knot within
/// `touch` of the surface is a meeting there, a crossing or a touch alike; a
/// stretch whose ends lie beyond it on opposite sides has its crossing
/// bisected; a stretch with one end on the surface adds nothing. Knots in a
/// row on one side of the surface and within the tolerance of it, with no
/// meeting beside them, are one pass, and a meeting too, where they come
/// nearest.
fn roots_between(f: &mut impl FnMut(f64) -> f64, knots: &[f64], touch: f64) -> Vec<f64> {
    let side = |v: f64| {
        if v > touch {
            1
        } else if v < -touch {
            -1
        } else {
            0
        }
    };
    let values: Vec<f64> = knots.iter().map(|&t| f(t)).collect();
    let signs: Vec<i8> = values.iter().map(|&v| side(v)).collect();
    let crosses = |i: usize| {
        signs
            .get(i)
            .zip(signs.get(i + 1))
            .is_some_and(|(a, b)| a * b < 0)
    };
    let mut ts = Vec::new();
    for (i, &t) in knots.iter().enumerate() {
        if signs[i] == 0 {
            ts.push(t);
        }
        if crosses(i) {
            ts.push(bisect(f, t, knots[i + 1]));
        }
    }
    let passes = |i: usize| signs[i] != 0 && values[i].abs() <= tol::LINEAR;
    let mut i = 0;
    while i < knots.len() {
        let first = i;
        while i < knots.len() && passes(i) && signs[i] == signs[first] {
            i += 1;
        }
        if i == first {
            i += 1;
            continue;
        }
        let alone = (first == 0 || signs[first - 1] == signs[first])
            && signs.get(i).is_none_or(|&s| s == signs[first]);
        let nearest = (first..i).min_by(|&a, &b| values[a].abs().total_cmp(&values[b].abs()));
        ts.extend(nearest.filter(|_| alone).map(|k| knots[k]));
    }
    ts.sort_by(f64::total_cmp);
    ts
}

/// Where the signed distance vanishes over a curve's `pieces`: the surface's
/// implicit form along each piece is a polynomial, whose stationary points
/// split it into stretches with one crossing at most and mark every place
/// the curve can touch the surface, so no crossing is stepped over however
/// close two lie. Returns the meetings in the natural parameter, and for
/// each piece whether the curve lies in the surface all along it; `None`
/// where a piece's implicit form is of too high a degree.
fn piece_roots(
    pieces: &[Piece],
    s: &AnalyticSurface,
    mm: &mut impl FnMut(f64) -> f64,
    touch: f64,
) -> Option<(Vec<f64>, Vec<bool>)> {
    let mut roots = Vec::new();
    let mut flat = Vec::with_capacity(pieces.len());
    for piece in pieces {
        let raw = edge_curve::implicit_along(s, piece);
        let n = raw.len().saturating_sub(1);
        if n > MAX_PIECE_DEGREE {
            return None;
        }
        let at = |j: usize| j as f64 / n.max(1) as f64;
        let all = (0..=n.max(2)).all(|j| mm(piece.map.natural(at(j))).abs() <= tol::LINEAR);
        flat.push(all);
        if all {
            continue;
        }
        let mut knots = vec![0.0];
        knots.extend(edge_curve::stationary_points(&raw, 0.0, 1.0));
        knots.push(1.0);
        let map = piece.map;
        let mut g = |x: f64| mm(map.natural(x));
        roots.extend(
            roots_between(&mut g, &knots, touch)
                .into_iter()
                .map(|x| map.natural(x)),
        );
    }
    Some((roots, flat))
}

/// The meetings of a curve with `s` by sampling the signed distance along
/// it: the span between breakpoints read at 96 points (12 where there are
/// breakpoints, 4 between a solved branch's stations), every sample interval whose ends could still hide a meeting
/// (their distances add to less than twice its chord, a bound on its arc)
/// halved until they cannot or the chord is below `RESOLVED / 1000`, then
/// the sign changes and the near-zero minima of the readings.
fn numeric_hits(e: &EdgeCurve, range: (f64, f64), s: &AnalyticSurface) -> Result<Raw> {
    let mut cuts = vec![range.0];
    cuts.extend(e.breakpoints(range.0, range.1));
    cuts.push(range.1);
    let n = match e.form {
        // A solved branch's span is proved to turn less than sixty degrees
        // from its chord, so two readings bound the arc between them.
        Form::Solved(_) => 4,
        _ if cuts.len() > 2 => 12,
        _ => 96,
    };
    let spans = cuts.len() - 1;
    if spans.saturating_mul(n) > MAX_SAMPLES {
        return Err(CsiError::Budget {
            what: "distance samples",
            limit: MAX_SAMPLES,
        });
    }
    let mut ts: Vec<f64> = Vec::with_capacity(spans * n + 1);
    for w in cuts.windows(2) {
        ts.extend((0..n).map(|i| w[0] + (w[1] - w[0]) * i as f64 / n as f64));
    }
    ts.push(range.1);
    // Densify where a pair of readings cannot rule a meeting out between.
    let floor = tol::RESOLVED * 1e-3;
    let read = |t: f64| {
        let p = e.eval(t);
        (t, p, signed_distance(s, p))
    };
    let base: Vec<(f64, Point3, f64)> = ts.iter().map(|&t| read(t)).collect();
    let mut reads: Vec<(f64, Point3, f64)> = Vec::with_capacity(base.len());
    reads.extend(base.first().copied());
    for w in base.windows(2) {
        // Halves in order: the left half is examined before the right.
        let mut stack = vec![(w[0], w[1])];
        while let Some((a, b)) = stack.pop() {
            let chord = a.1.distance(&b.1);
            // Both ends clear of the surface: where one lies on it the
            // readings' own search looks between, and where both do the
            // curve runs along it.
            let open = (a.2 < 0.0) == (b.2 < 0.0)
                && a.2.abs() > tol::LINEAR
                && b.2.abs() > tol::LINEAR
                && a.2.abs() + b.2.abs() <= 2.0 * chord + tol::LINEAR
                && chord > floor;
            let tm = 0.5 * (a.0 + b.0);
            if open && tm > a.0 && tm < b.0 {
                if reads.len() + stack.len() >= MAX_SAMPLES {
                    return Err(CsiError::Budget {
                        what: "distance samples",
                        limit: MAX_SAMPLES,
                    });
                }
                let m = read(tm);
                stack.push((m, b));
                stack.push((a, m));
            } else {
                reads.push(b);
            }
        }
    }
    if e.failed() {
        return Err(CsiError::Numerical("the curve could not be evaluated"));
    }
    let samples: Vec<(f64, f64)> = reads.iter().map(|r| (r.0, r.2)).collect();
    let mut f = |t: f64| signed_distance(s, e.eval(t));
    let (roots, all) = sampled_roots(&mut f, &samples);
    if all {
        return Ok(Raw {
            whole: true,
            ..Raw::default()
        });
    }
    // Stretches of three or more readings within the tolerance lie along the
    // surface; meetings sampled inside them are rounding.
    let mut along = Vec::new();
    let mut run: Option<(usize, usize)> = None;
    for (i, r) in reads.iter().enumerate() {
        if r.2.abs() <= tol::LINEAR {
            run = Some(match run {
                Some((a, _)) => (a, i),
                None => (i, i),
            });
        } else if let Some((a, b)) = run.take() {
            if b >= a + 2 {
                along.push((reads[a].0, reads[b].0));
            }
        }
    }
    if let Some((a, b)) = run {
        if b >= a + 2 {
            along.push((reads[a].0, reads[b].0));
        }
    }
    Ok(Raw {
        ts: roots.into_iter().map(|t| (t, false)).collect(),
        along,
        whole: false,
        proved: false,
    })
}

// ------------------------------------------------------------------ routes

/// A line `o + t·d` over `(t0, t1)` in the line's own parameter.
fn line_surface(o: Point3, d: Vector3, range: (f64, f64), s: &AnalyticSurface) -> Raw {
    let len = d.magnitude();
    let u = d * (1.0 / len);
    let mm_range = (range.0 * len, range.1 * len);
    let to_t = |m: f64| m / len;
    let closed = |h: Hits| -> Raw {
        Raw {
            ts: h.ts.into_iter().map(|m| (to_t(m), h.touch)).collect(),
            whole: h.on_surface,
            proved: true,
            ..Raw::default()
        }
    };
    match *s {
        AnalyticSurface::Plane { frame } => {
            let dn = u.dot(&frame.z);
            let h = (o - frame.origin).dot(&frame.z);
            if dn.abs() <= tol::ANGULAR {
                closed(Hits {
                    ts: Vec::new(),
                    on_surface: h.abs() <= tol::LINEAR,
                    touch: false,
                })
            } else {
                closed(Hits {
                    ts: vec![-h / dn],
                    on_surface: false,
                    touch: false,
                })
            }
        }
        AnalyticSurface::Cylinder { frame, radius } => closed(line_cylinder(o, u, &frame, radius)),
        AnalyticSurface::Sphere { frame, radius } => {
            let oc = o - frame.origin;
            let b = oc.dot(&u);
            let c0 = oc.magnitude_squared() - radius * radius;
            closed(line_quadric(o, u, s, 1.0, 2.0 * b, c0))
        }
        AnalyticSurface::Cone { frame, half_angle } => {
            let mut raw = line_cone(o, u, s, &frame, half_angle);
            for t in raw.ts.iter_mut() {
                t.0 = to_t(t.0);
            }
            raw.along = raw
                .along
                .into_iter()
                .filter_map(|(a, b)| {
                    let (a, b) = (a.max(mm_range.0), b.min(mm_range.1));
                    (b >= a).then(|| (to_t(a), to_t(b)))
                })
                .collect();
            raw
        }
        AnalyticSurface::Revolved { frame, meridian }
            if revolved::along_line(&frame, &meridian, o, u).is_some() =>
        {
            let mut raw = line_turned(o, u, s, mm_range);
            for t in raw.ts.iter_mut() {
                t.0 = to_t(t.0);
            }
            raw
        }
        AnalyticSurface::Torus { .. } | AnalyticSurface::Revolved { .. } => Raw {
            ts: line_torus(o, u, s, mm_range)
                .into_iter()
                .map(|m| (to_t(m), false))
                .collect(),
            proved: true,
            ..Raw::default()
        },
        // Asked of `screw::curve` before any route here.
        AnalyticSurface::Helicoid { .. } => Raw::default(),
    }
}

/// A line `o + t·d` (`d` unit) over `range` against a turned conic: its
/// equation's roots on the surface's own sheet, or all of it where it is one
/// of a waist's rulings. Its equation there is a quadratic, zero to rounding
/// where it is at both ends and the middle.
fn line_turned(o: Point3, d: Vector3, s: &AnalyticSurface, range: (f64, f64)) -> Raw {
    let AnalyticSurface::Revolved { frame, meridian } = s else {
        return Raw::default();
    };
    let Some([a, b, c]) = revolved::along_line(frame, meridian, o, d) else {
        return Raw::default();
    };
    let far = signed_distance(s, o).abs() + frame.origin.distance(&o) + meridian.finest();
    let straight = matches!(meridian, Meridian::Waist { .. })
        && a.abs() * far * far <= tol::LINEAR * far
        && [range.0, 0.5 * (range.0 + range.1), range.1]
            .iter()
            .all(|&t| signed_distance(s, o + d * t).abs() <= tol::LINEAR);
    if straight {
        return Raw {
            whole: true,
            proved: true,
            ..Raw::default()
        };
    }
    let hits = line_quadric(o, d, s, a, b, c);
    Raw {
        ts: hits
            .ts
            .into_iter()
            .filter(|&t| signed_distance(s, o + d * t).abs() <= tol::LINEAR)
            .map(|t| (t, hits.touch))
            .collect(),
        proved: true,
        ..Raw::default()
    }
}

/// A polyline, segment by segment as lines.
fn poly_surface(pts: &[Point3], range: (f64, f64), s: &AnalyticSurface) -> Raw {
    let n = pts.len() - 1;
    let nf = n as f64;
    let mut out = Raw {
        proved: true,
        ..Raw::default()
    };
    for i in 0..n {
        let (g0, g1) = (i as f64 / nf, (i + 1) as f64 / nf);
        let (a, b) = (range.0.max(g0), range.1.min(g1));
        let d = pts[i + 1] - pts[i];
        if b < a || d.magnitude() <= 1e-300 {
            continue;
        }
        let local = ((a - g0) * nf, (b - g0) * nf);
        let raw = line_surface(pts[i], d, local, s);
        let to_t = |l: f64| g0 + l / nf;
        if raw.whole {
            out.along.push((a, b));
            continue;
        }
        // A segment's line runs on past its ends: only its own meetings.
        let pt = tol::LINEAR / d.magnitude();
        out.ts.extend(
            raw.ts
                .into_iter()
                .filter(|&(l, _)| l >= local.0 - pt && l <= local.1 + pt)
                .map(|(l, touch)| (to_t(l), touch)),
        );
        out.along
            .extend(raw.along.into_iter().map(|(x, y)| (to_t(x), to_t(y))));
    }
    out
}

/// A circle, arc or ellipse over `(t0, t1)`.
fn trig_surface(g: &Trig, range: (f64, f64), s: &AnalyticSurface) -> Option<Raw> {
    let th = (g.angle(range.0), g.angle(range.1));
    let eps = tol::LINEAR / g.u.magnitude().max(g.v.magnitude()).max(1e-300);
    let angles = |h: Hits| -> Raw {
        Raw {
            ts: h
                .ts
                .into_iter()
                .filter_map(|a| angle_in(a, th, eps))
                .map(|a| (g.param(a), h.touch))
                .collect(),
            whole: h.on_surface,
            proved: true,
            ..Raw::default()
        }
    };
    let circle = g.circle_radius().zip(g.normal());
    match (*s, circle) {
        (AnalyticSurface::Plane { frame }, _) => {
            let n = frame.z;
            let a = (g.c - frame.origin).dot(&n);
            Some(angles(trig_roots(a, g.u.dot(&n), g.v.dot(&n))))
        }
        (AnalyticSurface::Sphere { frame, radius }, Some((r, n))) => {
            Some(angles(circle_sphere(g, r, n, frame.origin, radius)))
        }
        (AnalyticSurface::Cylinder { frame, radius }, Some((r, n)))
            if n.cross(&frame.z).magnitude() <= tol::ANGULAR =>
        {
            Some(angles(circle_parallel_cylinder(g, r, &frame, radius)))
        }
        _ => None,
    }
}

/// A conic or a spline against `s` through its polynomial pieces; `None`
/// where they are of too high a degree.
fn piece_surface(
    e: &EdgeCurve,
    range: (f64, f64),
    s: &AnalyticSurface,
    boxes: &mut CurveBoxes,
) -> Result<Option<Raw>> {
    // The cap on pieces, counted before any is built.
    if let Form::Spline(r) = &e.form {
        if r.breakpoints(range.0, range.1).len() + 1 > MAX_PIECES {
            return Err(CsiError::Budget {
                what: "polynomial pieces",
                limit: MAX_PIECES,
            });
        }
    }
    // Spans whose control points lie clear of the surface hold no meeting,
    // and are not built.
    let mut keep = |a: f64, b: f64| match &e.form {
        Form::Spline(r) => !box_clear_of(s, boxes.span_box(r, a, b)),
        _ => true,
    };
    let Some(pieces) = e.pieces(range.0, range.1, &mut keep) else {
        return Ok(None);
    };
    if pieces.len() > MAX_PIECES {
        return Err(CsiError::Budget {
            what: "polynomial pieces",
            limit: MAX_PIECES,
        });
    }
    match &e.form {
        Form::Trig(g) => {
            let th = (g.angle(range.0), g.angle(range.1));
            let eps = tol::LINEAR / g.u.magnitude().max(g.v.magnitude()).max(1e-300);
            let mut mm = |a: f64| signed_distance(s, g.at_angle(a));
            let Some((roots, flat)) = piece_roots(&pieces, s, &mut mm, touch_limit(e)) else {
                return Ok(None);
            };
            if flat.iter().all(|&f| f) {
                return Ok(Some(Raw {
                    whole: true,
                    proved: true,
                    ..Raw::default()
                }));
            }
            Ok(Some(Raw {
                ts: roots
                    .into_iter()
                    .filter_map(|a| angle_in(a, th, eps))
                    .map(|a| (g.param(a), false))
                    .collect(),
                proved: true,
                ..Raw::default()
            }))
        }
        Form::Spline(r) => {
            let mut mm = |t: f64| signed_distance(s, r.eval(t));
            let Some((roots, flat)) = piece_roots(&pieces, s, &mut mm, touch_limit(e)) else {
                return Ok(None);
            };
            let mut along: Vec<(f64, f64)> = Vec::new();
            for (p, &f) in pieces.iter().zip(&flat) {
                if let (true, edge_curve::PieceMap::Lin { a, b }) = (f, p.map) {
                    match along.last_mut() {
                        Some(last) if last.1 == a => last.1 = b,
                        _ => along.push((a, b)),
                    }
                }
            }
            let whole = along.len() == 1 && along[0] == (range.0, range.1);
            Ok(Some(Raw {
                ts: roots.into_iter().map(|t| (t, false)).collect(),
                along: if whole { Vec::new() } else { along },
                whole,
                proved: true,
            }))
        }
        _ => Ok(None),
    }
}

/// The curve's range checked and held to its own parameter range.
fn checked_range(c: &dyn Curve, range: (f64, f64)) -> Result<(f64, f64)> {
    if !(range.0.is_finite() && range.1.is_finite()) {
        return Err(CsiError::BadRange("not finite"));
    }
    if range.1 < range.0 {
        return Err(CsiError::BadRange("runs backwards"));
    }
    let own = c.parameter_range();
    let slack = 1e-12 * (1.0 + own.start.abs().max(own.end.abs()));
    if range.0 < own.start - slack || range.1 > own.end + slack {
        return Err(CsiError::BadRange("outside the curve's parameter range"));
    }
    Ok((range.0.max(own.start), range.1.min(own.end)))
}

/// What the routes find, before the meetings are checked and labelled.
fn raw_meet(
    e: &EdgeCurve,
    range: (f64, f64),
    s: &AnalyticSurface,
    boxes: &mut CurveBoxes,
) -> Result<Raw> {
    let found = match (&e.form, s) {
        (_, AnalyticSurface::Helicoid { .. }) => Some(screw::curve(e, range, s)?),
        (Form::Spiral(spiral), _) => screw::spiral_surface(spiral, range, s)?,
        _ => None,
    };
    if let Some(found) = found {
        return Ok(Raw {
            ts: found.ts,
            whole: found.whole,
            proved: found.proved,
            ..Raw::default()
        });
    }
    let raw = match &e.form {
        Form::Line { o, d } => Some(line_surface(*o, *d, range, s)),
        Form::Poly(pts) => Some(poly_surface(pts, range, s)),
        Form::Trig(g) => match trig_surface(g, range, s) {
            Some(r) => Some(r),
            None => piece_surface(e, range, s, boxes)?,
        },
        Form::Spline(_) => piece_surface(e, range, s, boxes)?,
        Form::Swept(_) | Form::Solved(_) | Form::Spiral(_) | Form::Sampled => None,
    };
    match raw {
        Some(r) => Ok(r),
        None => numeric_hits(e, range, s),
    }
}

/// Where the curve, over `range` (in its own parameter, inside its parameter
/// range), meets the surface.
pub fn curve_surface(
    c: &dyn Curve,
    range: (f64, f64),
    s: &AnalyticSurface,
) -> Result<CurveSurfaceMeet> {
    curve_surface_in(c, range, s, &mut CurveBoxes::default())
}

/// [`curve_surface`], with the curve's boxes kept in `boxes` for its tests
/// against other surfaces.
pub(crate) fn curve_surface_in(
    c: &dyn Curve,
    range: (f64, f64),
    s: &AnalyticSurface,
    boxes: &mut CurveBoxes,
) -> Result<CurveSurfaceMeet> {
    let range = checked_range(c, range)?;
    let e = EdgeCurve::read(c)?;
    let raw = raw_meet(&e, range, s, boxes)?;
    finish(&e, range, s, raw)
}

/// Where the curve meets the surface with every meeting proved and no
/// sample deciding anything: from a closed form or the surface's implicit
/// form along the curve's polynomial pieces. `None` where only the sampled
/// search can answer (a swept branch, a spline of very high degree).
pub fn proved_curve_surface(
    c: &dyn Curve,
    range: (f64, f64),
    s: &AnalyticSurface,
) -> Result<Option<CurveSurfaceMeet>> {
    let range = checked_range(c, range)?;
    let e = EdgeCurve::read(c)?;
    if matches!(e.form, Form::Swept(_) | Form::Solved(_) | Form::Sampled) {
        return Ok(None);
    }
    let raw = raw_meet(&e, range, s, &mut CurveBoxes::default())?;
    if !raw.proved {
        return Ok(None);
    }
    finish(&e, range, s, raw).map(Some)
}

// ------------------------------------------------------------ the meetings

/// The parameter tolerance at `t`: a step that moves the point by `LINEAR`.
fn param_tol(e: &EdgeCurve, t: f64) -> f64 {
    tol::param(e.d1(t).magnitude())
}

/// The meetings checked onto the surface, merged by the touch rule, and
/// labelled.
fn finish(
    e: &EdgeCurve,
    range: (f64, f64),
    s: &AnalyticSurface,
    raw: Raw,
) -> Result<CurveSurfaceMeet> {
    if raw.whole {
        return Ok(CurveSurfaceMeet::InSurface);
    }
    let along: Vec<(f64, f64)> = {
        let mut v: Vec<(f64, f64)> = raw
            .along
            .iter()
            .filter_map(|&(a, b)| {
                let (a, b) = (a.max(range.0), b.min(range.1));
                (b >= a).then_some((a, b))
            })
            .collect();
        v.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (a, b) in v {
            match merged.last_mut() {
                Some(last) if a <= last.1 + param_tol(e, last.1) => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        merged
    };
    if let [(a, b)] = along.as_slice() {
        if *a <= range.0 + param_tol(e, range.0) && *b >= range.1 - param_tol(e, range.1) {
            return Ok(CurveSurfaceMeet::InSurface);
        }
    }
    let mut f = |t: f64| signed_distance(s, e.eval(t));
    // Into the range, in order, one per place.
    let mut ts: Vec<(f64, bool)> = raw
        .ts
        .iter()
        .filter_map(|&(t, touch)| {
            if !t.is_finite() {
                return None;
            }
            let pt = param_tol(e, t.clamp(range.0, range.1));
            (t >= range.0 - pt && t <= range.1 + pt).then(|| (t.clamp(range.0, range.1), touch))
        })
        .filter(|&(t, _)| {
            !along
                .iter()
                .any(|&(a, b)| t >= a - param_tol(e, a) && t <= b + param_tol(e, b))
        })
        .collect();
    ts.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut uniq: Vec<(f64, bool)> = Vec::with_capacity(ts.len());
    for (t, touch) in ts {
        match uniq.last_mut() {
            Some(last) if (t - last.0).abs() <= 1e-12 * (1.0 + t.abs().max(last.0.abs())) => {
                last.1 |= touch;
            }
            _ => uniq.push((t, touch)),
        }
    }
    // Every meeting within the tolerance of the surface, or polished onto it
    // by Newton steps that may move it no further than `POLISH` along the
    // curve: a meeting further off than that is a defect, refused, never
    // carried onto some other meeting.
    for h in uniq.iter_mut() {
        let mut v = f(h.0);
        let start = h.0;
        let mut k = 0;
        while v.abs() > tol::LINEAR
            && k < 8
            && (h.0 - start).abs() <= POLISH * param_tol(e, h.0) / tol::LINEAR
        {
            let dt = param_tol(e, h.0) * 10.0;
            let slope = (f(h.0 + dt) - f(h.0 - dt)) / (2.0 * dt);
            if !(slope.is_finite() && slope != 0.0) {
                break;
            }
            h.0 = (h.0 - v / slope).clamp(range.0, range.1);
            v = f(h.0);
            k += 1;
        }
        if !(v.abs() <= tol::LINEAR
            && (h.0 - start).abs() <= POLISH * param_tol(e, h.0) / tol::LINEAR)
        {
            return Err(CsiError::Numerical(
                "a meeting could not be brought within the tolerance of the surface",
            ));
        }
    }
    // The touch rule: neighbours with no excursion past the curve's touch
    // limit between them are one touching point, at the excursion's extreme.
    let limit = touch_limit(e);
    let mut merged: Vec<(f64, bool)> = Vec::with_capacity(uniq.len());
    for (t, touch) in uniq {
        if let Some(last) = merged.last_mut() {
            let mid = 0.5 * (last.0 + t);
            let vm = f(mid);
            if vm.abs() <= limit {
                let sg = if vm < 0.0 { -1.0 } else { 1.0 };
                let te = minimise(&mut |x: f64| -sg * f(x), last.0, t);
                let depth = f(te).abs().max(vm.abs());
                if depth <= limit {
                    *last = (te, true);
                    continue;
                }
            }
        }
        merged.push((t, touch));
    }
    let mut hits = Vec::with_capacity(merged.len());
    for (i, &(t, touch)) in merged.iter().enumerate() {
        let prev = if i > 0 { merged[i - 1].0 } else { range.0 };
        let next = merged.get(i + 1).map_or(range.1, |h| h.0);
        let kind = if touch {
            HitKind::Touch
        } else {
            classify(e, s, t, (prev, next), &mut f)
        };
        hits.push(CsiHit {
            t,
            point: e.eval(t),
            kind,
        });
    }
    if e.failed() {
        return Err(CsiError::Numerical("the curve could not be evaluated"));
    }
    Ok(CurveSurfaceMeet::Meets { hits, along })
}

/// A meeting is a crossing where the curve leaves the surface's tangent
/// plane at more than the tangent tolerance, or, tangent to it, is beyond the
/// curve's touch limit on opposite sides a resolved step either way (an inflection
/// through the surface); otherwise a touch.
fn classify(
    e: &EdgeCurve,
    s: &AnalyticSurface,
    t: f64,
    (lo, hi): (f64, f64),
    f: &mut impl FnMut(f64) -> f64,
) -> HitKind {
    let d = e.d1(t);
    let speed = d.magnitude();
    if !(speed.is_finite() && speed > 0.0) {
        return HitKind::Touch;
    }
    let p = e.eval(t);
    if let Some(n) = s.normal_near(p).and_then(unit) {
        if n.dot(&d).abs() / speed > tol::TANGENT {
            return HitKind::Crossing;
        }
    }
    let h = tol::RESOLVED / speed;
    let a = (t - h).max(0.5 * (lo + t));
    let b = (t + h).min(0.5 * (t + hi));
    if a < t && b > t {
        let (fa, fb) = (f(a), f(b));
        let limit = touch_limit(e);
        if fa.abs() > limit && fb.abs() > limit && (fa < 0.0) != (fb < 0.0) {
            return HitKind::Crossing;
        }
    }
    HitKind::Touch
}

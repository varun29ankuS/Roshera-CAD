//! Whether a point lies inside a solid bounded by planar, cylindrical,
//! spherical, conical and toroidal faces, by the parity of a ray's crossings of its exact faces. A
//! ray that passes through a face's boundary, runs along a face, grazes a
//! curved face, or starts on one is ambiguous, and the next direction is
//! tried; when every direction is ambiguous the answer is `None`, which the
//! caller refuses with a type.
//!
//! Ported from springrep `src/boolean/classify.rs` (`DIRECTIONS`, `ray_box`,
//! `crossings`, `contains`) (MIT OR Apache-2.0, Copyright (c) 2026
//! Springcraft, Inc.). See `geometry-engine/NOTICE`.
//!
//! A ray meets a plane in closed form, as phase P3c read it, and a cylinder,
//! a sphere or a cone at the roots of a quadratic; a double root, or a
//! crossing within the tangent angle of the surface, is a graze and
//! ambiguous. A cone's quadratic holds both nappes: only roots on the
//! kernel's own nappe are crossings, and a ray through the apex, where the
//! surface has no one normal, is ambiguous.
//!
//! Left out: the contact tie-breaks (`touching`, `in_wedge`,
//! `contact::side_of`). They decide a piece whose only probe point lies on
//! the other solid's boundary; a region's probe is chosen farthest from its
//! own loops, and the regions are cut along every face of the other solid
//! that crosses them, so its probe lies on the other solid only where the
//! region lies in one of its faces' planes, which the coplanar test decides
//! first.

use super::domain::Where;
use super::surface::AnalyticSurface;
use super::tol;
use crate::math::{Point3, Vector3};

/// Directions with no simple relation to the axes or each other; each is
/// normalised before use.
pub(crate) const DIRECTIONS: [[f64; 3]; 9] = [
    [0.5773, 0.6129, 0.5395],
    [-0.4219, 0.7064, 0.5675],
    [0.8123, -0.3311, 0.4801],
    [-0.2672, -0.5345, 0.8018],
    [0.6247, 0.2179, -0.7499],
    [-0.7064, -0.3963, -0.5857],
    [0.1302, -0.9129, 0.3869],
    [0.9411, 0.1903, -0.2793],
    [-0.3517, 0.1491, -0.9241],
];

/// The surface of a face as a ray meets it.
pub(crate) enum RaySurface<'a> {
    /// The plane through `origin` square to the unit `normal`.
    Plane { origin: Point3, normal: Vector3 },
    /// The cylinder of radius `r` about the line through `o` along the unit
    /// `z`.
    Cylinder { o: Point3, z: Vector3, r: f64 },
    /// The sphere of radius `r` about `c`.
    Sphere { c: Point3, r: f64 },
    /// The one nappe from `apex` along the unit `z` at the half angle whose
    /// sine and cosine are `sin`, `cos`.
    Cone {
        apex: Point3,
        z: Vector3,
        sin: f64,
        cos: f64,
    },
    /// A torus, met at the roots of its quartic along the ray.
    Torus(AnalyticSurface),
    /// A turned conic or spindle ([`super::revolved::ray`]).
    Turned(AnalyticSurface),
    /// A thread's flank, which a ray may meet once on every turn.
    Helicoid(AnalyticSurface),
    /// A freeform face something cuts, which counts its own crossings of the
    /// ray from a point along a unit direction; `None` where it is ambiguous.
    Freeform(Box<dyn Fn(Point3, Vector3) -> Option<usize> + 'a>),
    /// A face taken whole, of which only its box is known here: a ray that
    /// reaches the box is ambiguous.
    Whole,
}

/// A face as a ray reads it: its surface, its box, and where a point of its
/// surface lies relative to it.
pub(crate) struct RayFace<'a> {
    /// The surface.
    pub surface: RaySurface<'a>,
    /// The face's box.
    pub bbox: (Point3, Point3),
    /// Where a point lies relative to the face.
    pub locate: Box<dyn Fn(Point3) -> Where + 'a>,
}

/// The stretch of the line `p + t·d` inside `bb`, a little widened, where
/// the ray from `p` reaches it.
pub(crate) fn ray_box(p: Point3, d: Vector3, bb: &(Point3, Point3)) -> Option<(f64, f64)> {
    let (lo_b, hi_b) = bb;
    let diag = hi_b.distance(lo_b);
    let pad = 1e-6 * (1.0 + diag);
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    for (pk, dk, mn, mx) in [
        (p.x, d.x, lo_b.x, hi_b.x),
        (p.y, d.y, lo_b.y, hi_b.y),
        (p.z, d.z, lo_b.z, hi_b.z),
    ] {
        let (mn, mx) = (mn - pad, mx + pad);
        if dk.abs() < 1e-300 {
            if pk < mn || pk > mx {
                return None;
            }
            continue;
        }
        let (a, b) = ((mn - pk) / dk, (mx - pk) / dk);
        lo = lo.max(a.min(b));
        hi = hi.min(a.max(b));
    }
    (hi >= lo && hi >= 0.0).then_some((lo, hi))
}

/// The parameters along the ray `p + t·d` (unit `d`) where it meets a
/// quadric face's surface, with its surface normal there; `None` where it
/// grazes the surface.
fn quadric_hits(
    s: &RaySurface,
    p: Point3,
    d: Vector3,
    clear: &dyn Fn(Point3) -> bool,
) -> Option<Vec<(f64, Vector3)>> {
    if let RaySurface::Cone { apex, z, sin, cos } = *s {
        return cone_hits(apex, z, sin, cos, p, d);
    }
    if let RaySurface::Torus(t) = *s {
        return torus_hits(&t, p, d, clear);
    }
    if let RaySurface::Turned(s) = *s {
        return super::revolved::ray(&s, p, d);
    }
    // |w + t·e|² = r² with w, e the parts of p − centre and d the surface
    // reads (square to a cylinder's axis; whole for a sphere).
    let (w, e, r, axis) = match *s {
        RaySurface::Cylinder { o, z, r } => {
            let w = p - o;
            (w - z * w.dot(&z), d - z * d.dot(&z), r, Some((o, z)))
        }
        RaySurface::Sphere { c, r } => (p - c, d, r, None),
        RaySurface::Plane { .. }
        | RaySurface::Cone { .. }
        | RaySurface::Torus(_)
        | RaySurface::Turned(_)
        | RaySurface::Helicoid(_)
        | RaySurface::Freeform(_)
        | RaySurface::Whole => return Some(Vec::new()),
    };
    let a = e.dot(&e);
    if a <= tol::TANGENT * tol::TANGENT {
        // Along a cylinder's axis: inside it or beside it, never through.
        return if (w.magnitude() - r).abs() <= tol::LINEAR {
            None
        } else {
            Some(Vec::new())
        };
    }
    let b = w.dot(&e);
    let c = w.dot(&w) - r * r;
    let disc = b * b - a * c;
    // The ray's closest approach to the surface, measured as a distance:
    // within the tolerance it touches, and which side it lies is not read.
    let near = (a * c - b * b) / a;
    if disc < 0.0 {
        let gap = (r * r + near).max(0.0).sqrt() - r;
        return if gap.abs() <= tol::LINEAR {
            None
        } else {
            Some(Vec::new())
        };
    }
    let root = disc.sqrt();
    let mut out = Vec::with_capacity(2);
    for t in [(-b - root) / a, (-b + root) / a] {
        let q = p + d * t;
        let n = match axis {
            Some((o, z)) => {
                let wq = q - o;
                wq - z * wq.dot(&z)
            }
            None => w + e * t,
        };
        let len = n.magnitude();
        if !(len > 0.0) {
            return None;
        }
        let n = n * (1.0 / len);
        if n.dot(&d).abs() < tol::TANGENT {
            return None;
        }
        out.push((t, n));
    }
    Some(out)
}

/// The parameters along the ray `p + t·d` (unit `d`) where it crosses the
/// cone's own nappe, with its outward surface normal there; `None` where it
/// grazes the cone or passes within the tolerance of its apex.
///
/// With `w = x − apex`, the double cone is `cos²α |w|² − (w·z)² = 0`; along
/// the ray that is `A t² + 2B t + C = 0`. Near the surface the left side
/// grows by `2 |w| sin α cos α` per unit of distance along the normal, which
/// turns the quadratic's least value into a distance for the graze test.
fn cone_hits(
    apex: Point3,
    z: Vector3,
    sin: f64,
    cos: f64,
    p: Point3,
    d: Vector3,
) -> Option<Vec<(f64, Vector3)>> {
    let w0 = p - apex;
    let c2 = cos * cos;
    let (dz, wz) = (d.dot(&z), w0.dot(&z));
    let a = c2 - dz * dz;
    let b = c2 * w0.dot(&d) - wz * dz;
    let c = c2 * w0.dot(&w0) - wz * wz;
    // The ray's nearest approach to the apex: through it is ambiguous.
    let t_apex = -w0.dot(&d);
    if (w0 + d * t_apex).magnitude() <= tol::LINEAR {
        return None;
    }
    let mut roots: Vec<f64> = Vec::with_capacity(2);
    if a.abs() <= tol::TANGENT * tol::TANGENT {
        // Along a ruling's direction: one root, or none.
        if b.abs() <= f64::MIN_POSITIVE {
            return if c.abs() <= tol::LINEAR * w0.magnitude() {
                None
            } else {
                Some(Vec::new())
            };
        }
        roots.push(-c / (2.0 * b));
    } else {
        let disc = b * b - a * c;
        if disc < 0.0 {
            let t = -b / a;
            let s = (w0 + d * t).magnitude();
            let gap = (-disc / a).abs() / (2.0 * s * sin * cos).max(f64::MIN_POSITIVE);
            return if gap <= tol::LINEAR || s <= tol::LINEAR {
                None
            } else {
                Some(Vec::new())
            };
        }
        let root = disc.sqrt();
        roots.push((-b - root) / a);
        roots.push((-b + root) / a);
    }
    let mut out = Vec::with_capacity(2);
    for t in roots {
        let w = w0 + d * t;
        let h = w.dot(&z);
        if h <= 0.0 {
            // The other nappe.
            continue;
        }
        let radial = w - z * h;
        let len = radial.magnitude();
        if !(len > 0.0) {
            return None;
        }
        let n = radial * (cos / len) - z * sin;
        if n.dot(&d).abs() < tol::TANGENT {
            return None;
        }
        out.push((t, n));
    }
    Some(out)
}

/// The parameters along the ray `p + t·d` (unit `d`) where it crosses the
/// torus `t`, with its outward surface normal there; `None` where it touches
/// the torus (a stationary point of the quartic within the tolerance of the
/// surface, [`super::csi::ray_torus`]) or crosses it within the tangent angle,
/// unless that is `clear` of the face: a ray from one face to another beside it
/// on the same torus starts on it.
fn torus_hits(
    t: &AnalyticSurface,
    p: Point3,
    d: Vector3,
    clear: &dyn Fn(Point3) -> bool,
) -> Option<Vec<(f64, Vector3)>> {
    let met = super::csi::ray_torus(p, d, t);
    let size = match *t {
        AnalyticSurface::Torus { major, minor, .. } => major.abs() + minor,
        _ => 0.0,
    };
    // A graze as deep as the tolerance goes through the surface this far to both
    // sides of its middle at most.
    let wide = 2.0 * (2.0 * tol::LINEAR * size).sqrt();
    let off = |r: f64| [-wide, 0.0, wide].iter().all(|by| clear(p + d * (r + by)));
    if !met.touches.iter().all(|&r| off(r)) {
        return None;
    }
    let mut out = Vec::with_capacity(met.crosses.len());
    for r in met.crosses {
        let n = t.normal_near(p + d * r)?;
        if n.dot(&d).abs() < tol::TANGENT && !off(r) {
            return None;
        }
        out.push((r, n));
    }
    Some(out)
}

/// The crossings of one ray, or `None` when the ray is ambiguous.
fn crossings(faces: &[RayFace], p: Point3, d: Vector3) -> Option<usize> {
    let mut count = 0;
    for f in faces {
        let Some((_, last)) = ray_box(p, d, &f.bbox) else {
            continue;
        };
        let (origin, normal) = match &f.surface {
            RaySurface::Whole => return None,
            RaySurface::Helicoid(s) => {
                // From a hair before the ray's start, for a start on the face
                // to be seen.
                for (t, grazes) in super::screw::ray(s, p, d, (-2.0 * tol::LINEAR, last))? {
                    match (f.locate)(p + d * t) {
                        Where::Outside => continue,
                        Where::Inside(_) => {}
                        Where::Boundary => return None,
                    }
                    if grazes || t <= tol::LINEAR {
                        return None;
                    }
                    count += 1;
                }
                continue;
            }
            RaySurface::Freeform(crossings) => {
                count += crossings(p, d)?;
                continue;
            }
            RaySurface::Plane { origin, normal } => (*origin, *normal),
            other => {
                let clear = |q: Point3| matches!((f.locate)(q), Where::Outside);
                for (t, _) in quadric_hits(other, p, d, &clear)? {
                    let q = p + d * t;
                    match (f.locate)(q) {
                        Where::Outside => continue,
                        Where::Inside(_) => {}
                        Where::Boundary => return None,
                    }
                    if t.abs() <= tol::LINEAR {
                        return None;
                    }
                    if t > 0.0 {
                        count += 1;
                    }
                }
                continue;
            }
        };
        let along = normal.dot(&d);
        let off = normal.dot(&(origin - p));
        if along.abs() < tol::TANGENT {
            // Along the plane: a ray in it is ambiguous, one beside it
            // misses it.
            if off.abs() <= tol::LINEAR {
                return None;
            }
            continue;
        }
        // A probe on the plane itself, to rounding: a cone lying on a block
        // touches it along a line, and a probe that falls on that line starts
        // on the block's face or a few ulps to either side of it.
        let on = tol::within(off.abs(), super::swept::EXACT, p);
        let t = off / along;
        let q = p + d * t;
        match (f.locate)(q) {
            Where::Outside => continue,
            Where::Inside(_) => {}
            Where::Boundary => return None,
        }
        if on {
            return None;
        }
        if t < 0.0 {
            continue;
        }
        count += 1;
    }
    Some(count)
}

/// Whether `p` is inside the solid bounded by `faces`, or `None` when every
/// ray was ambiguous.
pub(crate) fn contains(faces: &[RayFace], p: Point3) -> Option<bool> {
    DIRECTIONS.iter().find_map(|d| {
        let d = Vector3::new(d[0], d[1], d[2]);
        let d = d * (1.0 / d.magnitude());
        crossings(faces, p, d).map(|n| n % 2 == 1)
    })
}

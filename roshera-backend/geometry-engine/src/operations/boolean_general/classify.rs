//! Whether a point lies inside a solid bounded by planar, cylindrical and
//! spherical faces, by the parity of a ray's crossings of its exact faces. A
//! ray that passes through a face's boundary, runs along a face, grazes a
//! curved face, or starts on one is ambiguous, and the next direction is
//! tried; when every direction is ambiguous the answer is `None`, which the
//! caller refuses with a type.
//!
//! Ported from springrep `src/boolean/classify.rs` (`DIRECTIONS`, `ray_box`,
//! `crossings`, `contains`) (MIT OR Apache-2.0, Copyright (c) 2026
//! Springcraft, Inc.). See `geometry-engine/NOTICE`.
//!
//! A ray meets a plane in closed form, as phase P3c read it, and a cylinder
//! or a sphere at the roots of a quadratic; a double root, or a crossing
//! within the tangent angle of the surface, is a graze and ambiguous.
//!
//! Left out: the contact tie-breaks (`touching`, `in_wedge`,
//! `contact::side_of`). They decide a piece whose only probe point lies on
//! the other solid's boundary; a region's probe is chosen farthest from its
//! own loops, and the regions are cut along every face of the other solid
//! that crosses them, so its probe lies on the other solid only where the
//! region lies in one of its faces' planes, which the coplanar test decides
//! first.

use super::domain::Where;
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
#[derive(Clone, Copy, Debug)]
pub(crate) enum RaySurface {
    /// The plane through `origin` square to the unit `normal`.
    Plane { origin: Point3, normal: Vector3 },
    /// The cylinder of radius `r` about the line through `o` along the unit
    /// `z`.
    Cylinder { o: Point3, z: Vector3, r: f64 },
    /// The sphere of radius `r` about `c`.
    Sphere { c: Point3, r: f64 },
}

/// A face as a ray reads it: its surface, its box, and where a point of its
/// surface lies relative to it.
pub(crate) struct RayFace<'a> {
    /// The surface.
    pub surface: RaySurface,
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
fn quadric_hits(s: &RaySurface, p: Point3, d: Vector3) -> Option<Vec<(f64, Vector3)>> {
    // |w + t·e|² = r² with w, e the parts of p − centre and d the surface
    // reads (square to a cylinder's axis; whole for a sphere).
    let (w, e, r, axis) = match *s {
        RaySurface::Cylinder { o, z, r } => {
            let w = p - o;
            (w - z * w.dot(&z), d - z * d.dot(&z), r, Some((o, z)))
        }
        RaySurface::Sphere { c, r } => (p - c, d, r, None),
        RaySurface::Plane { .. } => return Some(Vec::new()),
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

/// The crossings of one ray, or `None` when the ray is ambiguous.
fn crossings(faces: &[RayFace], p: Point3, d: Vector3) -> Option<usize> {
    let mut count = 0;
    for f in faces {
        if ray_box(p, d, &f.bbox).is_none() {
            continue;
        }
        let (origin, normal) = match f.surface {
            RaySurface::Plane { origin, normal } => (origin, normal),
            other => {
                for (t, _) in quadric_hits(&other, p, d)? {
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
        let t = off / along;
        let q = p + d * t;
        match (f.locate)(q) {
            Where::Outside => continue,
            Where::Inside(_) => {}
            Where::Boundary => return None,
        }
        if t == 0.0 {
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

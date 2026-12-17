//! Whether a point lies inside a solid bounded by planar faces, by the
//! parity of a ray's crossings of its exact faces. A ray that passes through
//! a face's boundary, runs along a face, or starts on one is ambiguous, and
//! the next direction is tried; when every direction is ambiguous the
//! answer is `None`, which the caller refuses with a type.
//!
//! Ported from springrep `src/boolean/classify.rs` (`DIRECTIONS`, `ray_box`,
//! `crossings`, `contains`) (MIT OR Apache-2.0, Copyright (c) 2026
//! Springcraft, Inc.). See `geometry-engine/NOTICE`.
//!
//! Left out for planar faces: the contact tie-breaks (`touching`,
//! `in_wedge`, `contact::side_of`). They decide a piece whose only probe
//! point lies on the other solid's boundary; a planar region's probe is
//! chosen farthest from its own loops, and the regions are cut along every
//! face of the other solid that crosses them, so its probe lies on the other
//! solid only where the region lies in one of its faces' planes, which the
//! coplanar test decides first. Curved faces (phase P3d) need them.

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

/// A planar face as a ray reads it: its plane, its outward normal, its box,
/// and where a point of its plane lies relative to it.
pub(crate) struct RayFace<'a> {
    /// A point of the plane.
    pub origin: Point3,
    /// The outward unit normal.
    pub normal: Vector3,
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

/// The crossings of one ray, or `None` when the ray is ambiguous.
fn crossings(faces: &[RayFace], p: Point3, d: Vector3) -> Option<usize> {
    let mut count = 0;
    for f in faces {
        if ray_box(p, d, &f.bbox).is_none() {
            continue;
        }
        let along = f.normal.dot(&d);
        let off = f.normal.dot(&(f.origin - p));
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

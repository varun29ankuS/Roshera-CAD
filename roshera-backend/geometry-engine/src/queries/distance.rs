//! Minimum distance between two solids, with the exactness it has.
//!
//! `distance(A, B)` is the least distance between a point of `A` and a point
//! of `B`: zero when they share material or touch, otherwise the least
//! distance between their boundaries -- which may lie between two face
//! interiors, a face and an edge, two edges, or vertices. The answer comes
//! with how far it is proven:
//!
//! * the **upper bound** is the distance between two real boundary points
//!   (the witnesses), found by alternating exact nearest-point projections
//!   ([`BoundaryIndex::nearest_exact`]: face interiors, trim edges, vertices)
//!   from seeds on every vertex, edge and face of both parts and from the
//!   closed-form local minima of analytic face pairs ([`crate::queries::lmd`]);
//! * the **lower bound** is proven face pair by face pair: by the closed-form
//!   distance between the two faces' untrimmed analytic surfaces (a face lies
//!   on its surface, so its distance can only be larger), by the gap between
//!   proven boxes round the two faces, by the exact distance between two
//!   planar faces bounded by straight edges, and otherwise by covering one
//!   face with parameter cells whose radius is bounded by the surface's own
//!   speed and taking, per cell, the exact distance from its centre to the
//!   other face less that radius (the distance to a face is 1-Lipschitz);
//! * the answer is **exact** when the two meet within `1e-9` of the parts'
//!   size, a **certified bound** `[lower, upper]` when the covering ran out
//!   of budget first (a minimum spread along a curve or a band, as a pin in
//!   a bore has, cannot be closed by cells), and **undecided** when a face
//!   pair has no proven bound at all (a surface with no closed form, no proven
//!   box and no bounded parameter speed): then only the realized upper bound
//!   is known.
//!
//! Overlap is decided by classifying boundary points of each part against
//! the other: a point of one strictly inside the other is interference
//! (distance zero, the point its witness); boundaries meeting with no such
//! point found is contact.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use serde::{Deserialize, Serialize};

use crate::math::{BBox, Point3, Vector3};
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Cone, Cylinder, Plane, Sphere, Surface, Torus};
use crate::primitives::topology_builder::BRepModel;
use crate::queries::point::BoundaryIndex;
#[cfg(test)]
use crate::queries::point::{classify_point, PointClass};
use crate::tessellation::surface::FaceMembership;

/// How far a reported distance is proven.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DistanceExactness {
    /// The proven lower bound meets the realized distance within the
    /// tolerance: the distance is exact.
    Exact,
    /// The distance lies in `[lower_bound, distance]`, both proven; the gap
    /// could not be closed within the budget.
    Bounded,
    /// No lower bound could be proven for some face pair: only the realized
    /// distance (an upper bound) is known.
    Undecided,
}

/// How two parts stand to each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartRelation {
    /// Apart: the distance is positive.
    Separated,
    /// The boundaries meet (distance zero) and no point of either part was
    /// found strictly inside the other.
    Touching,
    /// The parts share material: a point of one lies strictly inside the
    /// other (or one encloses the other).
    Interfering,
    /// Not proven apart (no positive lower bound) and no point of either
    /// part found inside the other: separated, touching or interfering is
    /// not decided.
    Undecided,
}

/// The minimum distance between two solids.
#[derive(Debug, Clone, PartialEq)]
pub struct SolidDistance {
    /// The least distance found between the parts, realized by
    /// `witness_a`/`witness_b` (zero when they touch or interfere): always an
    /// upper bound on the true distance, equal to it when `exactness` is
    /// [`DistanceExactness::Exact`].
    pub distance: f64,
    /// A proven lower bound on the true distance (equal to `distance` up to
    /// the tolerance when exact; zero when undecided).
    pub lower_bound: f64,
    /// How far `distance` is proven.
    pub exactness: DistanceExactness,
    /// Separated, touching or interfering.
    pub relation: PartRelation,
    /// The point of `a` the distance is measured from.
    pub witness_a: Point3,
    /// The point of `b` the distance is measured to.
    pub witness_b: Point3,
    /// For interfering parts, a point inside both.
    pub interference_witness: Option<Point3>,
}

/// Why no distance could be given.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SolidDistanceError {
    /// The solid is not in the model.
    #[error("solid {0} not found")]
    SolidNotFound(SolidId),
    /// The solid has no boundary point a distance could be measured from.
    #[error("solid {0} has no boundary to measure from")]
    NoBoundary(SolidId),
}

/// Cells one face pair's covering may examine before it stops with a bound.
const CELL_BUDGET_PER_PAIR: usize = 3000;

/// Seeds kept for the alternating projection, per side.
const PROJECTION_STARTS: usize = 6;

/// The minimum distance between solids `a` and `b`, with its exactness and
/// the relation of the two parts (see the module documentation).
pub fn solid_distance(
    model: &BRepModel,
    a: SolidId,
    b: SolidId,
) -> Result<SolidDistance, SolidDistanceError> {
    let ia = BoundaryIndex::of_solid(model, a).ok_or(SolidDistanceError::SolidNotFound(a))?;
    let ib = BoundaryIndex::of_solid(model, b).ok_or(SolidDistanceError::SolidNotFound(b))?;
    let faces_a = solid_faces(model, a);
    let faces_b = solid_faces(model, b);
    let seeds_a = boundary_seeds(model, &faces_a, &ia);
    let seeds_b = boundary_seeds(model, &faces_b, &ib);
    if seeds_a.is_empty() {
        return Err(SolidDistanceError::NoBoundary(a));
    }
    if seeds_b.is_empty() {
        return Err(SolidDistanceError::NoBoundary(b));
    }
    let scale = seeds_a.iter().chain(&seeds_b).fold(1.0_f64, |m, p| {
        m.max(p.x.abs()).max(p.y.abs()).max(p.z.abs())
    });
    let tol = 1e-9 * scale;

    // ---- upper bound: realized witness pairs ---------------------------
    let mut best = Witness {
        distance: f64::INFINITY,
        a: seeds_a[0],
        b: seeds_b[0],
    };
    project_from(&ia, &ib, &seeds_a, false, tol, &mut best);
    project_from(&ib, &ia, &seeds_b, true, tol, &mut best);
    for &fa in &faces_a {
        for &fb in &faces_b {
            if !closed_form_lmd_pair(model, fa, fb) {
                continue;
            }
            for lmd in crate::queries::lmd::face_lmds(model, fa, fb) {
                let on_a = ia
                    .nearest_exact(lmd.point_a)
                    .is_some_and(|n| n.distance <= tol);
                let on_b = ib
                    .nearest_exact(lmd.point_b)
                    .is_some_and(|n| n.distance <= tol);
                let d = (lmd.point_b - lmd.point_a).magnitude();
                if on_a && on_b && d < best.distance {
                    best = Witness {
                        distance: d,
                        a: lmd.point_a,
                        b: lmd.point_b,
                    };
                }
            }
        }
    }

    // ---- relation ------------------------------------------------------
    let classify_tol = 1e-7 * scale;
    // Strictly inside `other` (beyond the tolerance), by the pseudonormal at
    // the exact nearest boundary point -- `classify_point`'s test, through
    // the index already built.
    let strictly_inside = |index: &BoundaryIndex<'_>, other: SolidId, p: Point3| {
        index.nearest_exact(p).is_some_and(|near| {
            near.distance > classify_tol
                && crate::queries::point::inside_by_pseudonormal(model, other, p, &near)
                    == Some(true)
        })
    };
    // A boundary point of one part strictly inside the other, stepped into
    // its own part (by less than its depth in the other) so that it lies
    // inside both.
    let into_both =
        |p: Point3, own: &BoundaryIndex<'_>, own_id: SolidId, other: &BoundaryIndex<'_>| {
            let depth = other.nearest_exact(p).map_or(0.0, |n| n.distance);
            let stepped = own.nearest_exact(p).and_then(|near| {
                let n = crate::queries::point::boundary_pseudonormal(model, own_id, &near)?;
                let n = n.normalize().ok()?;
                Some(p - n * (0.5 * depth).min(1e-4 * scale))
            });
            stepped.unwrap_or(p)
        };
    // Every boundary point of one part strictly inside the other proves
    // shared material (a ball round it lies in the other part and meets this
    // one's interior); the witness reported is the first that, stepped into
    // its own part, lies strictly inside both (a vertex or an edge point steps
    // along one face's normal and may stay on the others), else that point.
    let witness_inside_both = |seeds: &[Point3],
                               own: &BoundaryIndex<'_>,
                               own_id: SolidId,
                               other: &BoundaryIndex<'_>,
                               other_id: SolidId| {
        let mut first = None;
        for &p in seeds {
            if !strictly_inside(other, other_id, p) {
                continue;
            }
            first.get_or_insert(p);
            let q = into_both(p, own, own_id, other);
            if strictly_inside(own, own_id, q) && strictly_inside(other, other_id, q) {
                return Some(q);
            }
        }
        first
    };
    // The best pair found apart is only an upper bound: it does not prove
    // the boundaries apart. Here one point of each part is asked (a part
    // nested in the other, boundaries apart); the full scan of every seed
    // is deferred to when the boundaries meet, or when the lower bound
    // below fails to prove them apart.
    let scan_all = || {
        witness_inside_both(&seeds_a, &ia, a, &ib, b)
            .or_else(|| witness_inside_both(&seeds_b, &ib, b, &ia, a))
    };
    let nested_hint = strictly_inside(&ib, b, seeds_a[0]) || strictly_inside(&ia, a, seeds_b[0]);
    let mut interference = if best.distance > tol && !nested_hint {
        None
    } else {
        scan_all()
    };
    if interference.is_none() && best.distance <= tol {
        // The boundaries meet: is the material next to the meeting point of
        // either part inside the other?
        let step = 1e-4 * scale;
        for (index, other_index, solid, other, w) in
            [(&ia, &ib, a, b, best.a), (&ib, &ia, b, a, best.b)]
        {
            let Some(near) = index.nearest_exact(w) else {
                continue;
            };
            let Some(n) = crate::queries::point::boundary_pseudonormal(model, solid, &near) else {
                continue;
            };
            let Ok(n) = n.normalize() else {
                continue;
            };
            let probe = w - n * step;
            if strictly_inside(other_index, other, probe) {
                interference = Some(probe);
                break;
            }
        }
    }
    if let Some(p) = interference {
        return Ok(SolidDistance {
            distance: 0.0,
            lower_bound: 0.0,
            exactness: DistanceExactness::Exact,
            relation: PartRelation::Interfering,
            witness_a: p,
            witness_b: p,
            interference_witness: Some(p),
        });
    }
    if best.distance <= tol {
        return Ok(SolidDistance {
            distance: best.distance,
            lower_bound: 0.0,
            exactness: DistanceExactness::Exact,
            relation: PartRelation::Touching,
            witness_a: best.a,
            witness_b: best.b,
            interference_witness: None,
        });
    }

    // ---- lower bound: face pair by face pair ---------------------------
    let boxes_a: Vec<Option<BBox>> = faces_a
        .iter()
        .map(|&f| face_enclosure(model, f, ia.membership(f)))
        .collect();
    let boxes_b: Vec<Option<BBox>> = faces_b
        .iter()
        .map(|&f| face_enclosure(model, f, ib.membership(f)))
        .collect();
    let mut lower = f64::INFINITY;
    let mut undecided = false;
    for (i, &fa) in faces_a.iter().enumerate() {
        for (j, &fb) in faces_b.iter().enumerate() {
            let (Some(sa), Some(sb)) = (face_surface(model, fa), face_surface(model, fb)) else {
                undecided = true;
                continue;
            };
            let mut lb = surface_infimum(sa, sb);
            if let (Some(ba), Some(bb)) = (&boxes_a[i], &boxes_b[j]) {
                lb = lb.max(box_gap(ba, bb));
            }
            if lb < best.distance - tol {
                lb = lb
                    .max(radial_clearance(model, fa, fb).unwrap_or(0.0))
                    .max(radial_clearance(model, fb, fa).unwrap_or(0.0));
            }
            if lb >= best.distance - tol {
                lower = lower.min(lb);
                continue;
            }
            if let Some((d, pa, pb)) = planar_faces_distance(model, fa, fb) {
                lower = lower.min(d);
                if d < best.distance {
                    best = Witness {
                        distance: d,
                        a: pa,
                        b: pb,
                    };
                }
                continue;
            }
            let covered = cover_pair(model, fa, fb, false, tol, &mut best)
                .or_else(|| cover_pair(model, fb, fa, true, tol, &mut best));
            match covered {
                Some(l) => lower = lower.min(l),
                None => undecided = true,
            }
        }
    }
    let distance = best.distance;
    let (lower_bound, exactness) = if undecided {
        (0.0, DistanceExactness::Undecided)
    } else {
        let l = lower.min(distance).max(0.0);
        if l >= distance - tol {
            (l, DistanceExactness::Exact)
        } else {
            (l, DistanceExactness::Bounded)
        }
    };
    // Separated only when the lower bound proves the boundaries apart (then
    // neither crosses the other, and the one point of each asked above
    // decided nesting). Otherwise every seed is asked; finding none inside
    // the other proves nothing.
    let relation = if lower_bound > tol {
        PartRelation::Separated
    } else if let Some(p) = scan_all() {
        return Ok(SolidDistance {
            distance: 0.0,
            lower_bound: 0.0,
            exactness: DistanceExactness::Exact,
            relation: PartRelation::Interfering,
            witness_a: p,
            witness_b: p,
            interference_witness: Some(p),
        });
    } else {
        PartRelation::Undecided
    };
    Ok(SolidDistance {
        distance,
        lower_bound,
        exactness,
        relation,
        witness_a: best.a,
        witness_b: best.b,
        interference_witness: None,
    })
}

/// The best realized pair so far: `a` on the first part, `b` on the second.
#[derive(Debug, Clone, Copy)]
struct Witness {
    distance: f64,
    a: Point3,
    b: Point3,
}

impl Witness {
    fn offer(&mut self, d: f64, on_first: Point3, on_second: Point3) {
        if d < self.distance {
            *self = Witness {
                distance: d,
                a: on_first,
                b: on_second,
            };
        }
    }
}

fn solid_faces(model: &BRepModel, solid: SolidId) -> Vec<FaceId> {
    let Some(s) = model.solids.get(solid) else {
        return Vec::new();
    };
    s.all_shells()
        .iter()
        .filter_map(|&sh| model.shells.get(sh))
        .flat_map(|sh| sh.faces.iter().copied())
        .collect()
}

fn face_surface(model: &BRepModel, face: FaceId) -> Option<&dyn Surface> {
    model
        .faces
        .get(face)
        .and_then(|f| model.surfaces.get(f.surface_id))
}

/// Points on the boundary of the faces: every vertex, five points inside
/// every edge, and the centres of a 3x3 split of each face's parameter window
/// that lie on the face.
fn boundary_seeds(model: &BRepModel, faces: &[FaceId], index: &BoundaryIndex<'_>) -> Vec<Point3> {
    let mut out = Vec::new();
    let mut seen_edges = std::collections::HashSet::new();
    for &fid in faces {
        let Some(face) = model.faces.get(fid) else {
            continue;
        };
        for lid in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            let Some(lp) = model.loops.get(lid) else {
                continue;
            };
            for &eid in &lp.edges {
                if !seen_edges.insert(eid) {
                    continue;
                }
                let Some(edge) = model.edges.get(eid) else {
                    continue;
                };
                let Some(curve) = model.curves.get(edge.curve_id) else {
                    continue;
                };
                let (t0, t1) = (edge.param_range.start, edge.param_range.end);
                for k in 0..=6 {
                    if let Ok(p) = curve.point_at(t0 + (t1 - t0) * k as f64 / 6.0) {
                        out.push(p);
                    }
                }
            }
        }
        let Some(surface) = model.surfaces.get(face.surface_id) else {
            continue;
        };
        let Some(membership) = index.membership(fid) else {
            continue;
        };
        let Some([u0, u1, v0, v1]) = seed_window(surface, membership) else {
            continue;
        };
        for i in 0..3 {
            for j in 0..3 {
                let u = u0 + (u1 - u0) * (i as f64 + 0.5) / 3.0;
                let v = v0 + (v1 - v0) * (j as f64 + 0.5) / 3.0;
                if membership.contains_exact(u, v) {
                    if let Ok(p) = surface.point_at(u, v) {
                        out.push(p);
                    }
                }
            }
        }
    }
    out
}

/// Alternating exact projections between the two boundaries from the
/// `seeds` on `from`'s side whose nearest point on `to` is closest. Each
/// pair visited is a real boundary pair; `swapped` says `from` is the
/// second part.
fn project_from(
    from: &BoundaryIndex<'_>,
    to: &BoundaryIndex<'_>,
    seeds: &[Point3],
    swapped: bool,
    tol: f64,
    best: &mut Witness,
) {
    let mut scored: Vec<(f64, Point3, Point3)> = seeds
        .iter()
        .filter_map(|&s| to.nearest_exact(s).map(|n| (n.distance, s, n.point)))
        .collect();
    scored.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(Ordering::Equal));
    for &(d0, s, q0) in scored.iter().take(PROJECTION_STARTS) {
        let (mut q, mut d) = (q0, d0);
        let offer = |d: f64, p: Point3, q: Point3, best: &mut Witness| {
            if swapped {
                best.offer(d, q, p);
            } else {
                best.offer(d, p, q);
            }
        };
        offer(d, s, q, best);
        for _ in 0..64 {
            let Some(np) = from.nearest_exact(q) else {
                break;
            };
            let Some(nq) = to.nearest_exact(np.point) else {
                break;
            };
            let nd = (nq.point - np.point).magnitude();
            offer(nd, np.point, nq.point, best);
            let improved = d - nd;
            q = nq.point;
            d = nd;
            if improved <= tol.max(1e-15 * d) {
                break;
            }
        }
    }
}

/// Face pairs whose LMDs [`crate::queries::lmd::surface_lmds`] solves in
/// closed form (planes, spheres and cylinders, except two cylinders): the
/// general engine's multi-start search is not called for seeds.
fn closed_form_lmd_pair(model: &BRepModel, fa: FaceId, fb: FaceId) -> bool {
    let kind = |f: FaceId| face_surface(model, f).map(|s| s.as_any());
    let (Some(a), Some(b)) = (kind(fa), kind(fb)) else {
        return false;
    };
    let simple = |x: &dyn std::any::Any| x.is::<Plane>() || x.is::<Sphere>() || x.is::<Cylinder>();
    simple(a) && simple(b) && !(a.is::<Cylinder>() && b.is::<Cylinder>())
}

/// A proven lower bound on the distance between two faces from their
/// untrimmed surfaces alone (each face lies on its surface): the closed-form
/// distance between two planes, spheres and cylinders where their relative
/// position allows one, and between a cone and a plane the cone's nappe does
/// not reach. Zero where no closed form applies.
fn surface_infimum(a: &dyn Surface, b: &dyn Surface) -> f64 {
    // A blend face lies on its carrier (a fillet's sphere, torus or
    // cylinder; a chamfer's cone or plane): the carrier's distance bounds
    // the face's from below just as the face's own surface would.
    let ca = crate::queries::raycast::exact_carrier(a);
    let cb = crate::queries::raycast::exact_carrier(b);
    let a = ca.as_deref().unwrap_or(a);
    let b = cb.as_deref().unwrap_or(b);
    infimum_ordered(a, b)
        .or_else(|| infimum_ordered(b, a))
        .unwrap_or(0.0)
        .max(0.0)
}

fn infimum_ordered(a: &dyn Surface, b: &dyn Surface) -> Option<f64> {
    const PARALLEL: f64 = 1e-12;
    let (x, y) = (a.as_any(), b.as_any());
    if let (Some(p), Some(q)) = (x.downcast_ref::<Plane>(), y.downcast_ref::<Plane>()) {
        let n = p.normal.normalize().ok()?;
        let m = q.normal.normalize().ok()?;
        if n.cross(&m).magnitude() > PARALLEL {
            return Some(0.0);
        }
        return Some((q.origin - p.origin).dot(&n).abs());
    }
    if let (Some(p), Some(s)) = (x.downcast_ref::<Plane>(), y.downcast_ref::<Sphere>()) {
        let n = p.normal.normalize().ok()?;
        return Some((s.center - p.origin).dot(&n).abs() - s.radius);
    }
    if let (Some(s), Some(t)) = (x.downcast_ref::<Sphere>(), y.downcast_ref::<Sphere>()) {
        let d = (t.center - s.center).magnitude();
        return Some(
            (d - s.radius - t.radius).max(s.radius.max(t.radius) - s.radius.min(t.radius) - d),
        );
    }
    if let (Some(p), Some(c)) = (x.downcast_ref::<Plane>(), y.downcast_ref::<Cylinder>()) {
        let n = p.normal.normalize().ok()?;
        let axis = c.axis.normalize().ok()?;
        if axis.dot(&n).abs() > PARALLEL {
            return Some(0.0);
        }
        return Some((c.origin - p.origin).dot(&n).abs() - c.radius);
    }
    if let (Some(s), Some(c)) = (x.downcast_ref::<Sphere>(), y.downcast_ref::<Cylinder>()) {
        let axis = c.axis.normalize().ok()?;
        let w = s.center - c.origin;
        let d = (w - axis * w.dot(&axis)).magnitude();
        return Some((d - s.radius - c.radius).max(c.radius - d - s.radius));
    }
    if let (Some(c), Some(e)) = (x.downcast_ref::<Cylinder>(), y.downcast_ref::<Cylinder>()) {
        let a1 = c.axis.normalize().ok()?;
        let a2 = e.axis.normalize().ok()?;
        if a1.cross(&a2).magnitude() > PARALLEL {
            return Some(0.0);
        }
        let w = e.origin - c.origin;
        let d = (w - a1 * w.dot(&a1)).magnitude();
        let (r1, r2) = (c.radius, e.radius);
        return Some((d - r1 - r2).max(r1.max(r2) - r1.min(r2) - d));
    }
    if let (Some(p), Some(k)) = (x.downcast_ref::<Plane>(), y.downcast_ref::<Cone>()) {
        // The nappe is apex + s·(cos θ·axis + sin θ·ρ̂), s ≥ 0. Its height
        // above the plane grows from the apex's at the least slope
        // cos θ (axis·n) − sin θ |n_perp| (n the normal toward the apex):
        // when that slope is not negative the apex is the nappe's nearest
        // point to the plane.
        let mut n = p.normal.normalize().ok()?;
        let mut h = (k.apex - p.origin).dot(&n);
        if h < 0.0 {
            n = -n;
            h = -h;
        }
        let axis = k.axis.normalize().ok()?;
        let along = axis.dot(&n);
        let perp = (n - axis * along).magnitude();
        let (sin_t, cos_t) = k.half_angle.sin_cos();
        if cos_t * along - sin_t * perp >= 0.0 {
            return Some(h);
        }
        return Some(0.0);
    }
    None
}

/// A proven lower bound on the distance from a cylindrical face `cyl` to a
/// planar face `flat` whose plane is square to the cylinder's axis: every
/// point of the cylinder lies at the radius `r` from the axis, every point of
/// the planar face at least as far from the axis as the face is from the
/// point `c` where the axis pierces its plane, so no two are nearer than that
/// distance less `r` -- exact for a pin standing through a bored face, where
/// the minimum runs all round the bore's rim and no covering closes it.
/// `None` unless the faces are such a pair.
fn radial_clearance(model: &BRepModel, cyl: FaceId, flat: FaceId) -> Option<f64> {
    let c = face_surface(model, cyl)?
        .as_any()
        .downcast_ref::<Cylinder>()?;
    let p = face_surface(model, flat)?
        .as_any()
        .downcast_ref::<Plane>()?;
    let axis = c.axis.normalize().ok()?;
    let n = p.normal.normalize().ok()?;
    if axis.cross(&n).magnitude() > 1e-12 {
        return None;
    }
    let pierce = c.origin + axis * (p.origin - c.origin).dot(&axis);
    let from_axis = BoundaryIndex::over_faces(model, &[flat])
        .nearest_exact(pierce)?
        .distance;
    Some(from_axis - c.radius)
}

/// The gap between two boxes (zero when they overlap).
fn box_gap(a: &BBox, b: &BBox) -> f64 {
    let gx = (a.min.x - b.max.x).max(b.min.x - a.max.x).max(0.0);
    let gy = (a.min.y - b.max.y).max(b.min.y - a.max.y).max(0.0);
    let gz = (a.min.z - b.max.z).max(b.min.z - a.max.z).max(0.0);
    (gx * gx + gy * gy + gz * gz).sqrt()
}

/// A box proven to hold the whole face: from its surface (a sphere's or a
/// torus's whole box; a NURBS face's control net), or from its boundary where
/// the face cannot reach past it (a planar face lies in the hull of its outer
/// loop; a cylindrical or conical face lies between the levels its boundary
/// reaches along the axis -- down to the apex when the face holds it). The
/// boundary is bounded through lines, circles and NURBS edges with positive
/// weights (their control nets); any other edge leaves the face without a
/// box.
pub(crate) fn face_enclosure(
    model: &BRepModel,
    face_id: FaceId,
    membership: Option<&FaceMembership<'_>>,
) -> Option<BBox> {
    let face = model.faces.get(face_id)?;
    let surface = model.surfaces.get(face.surface_id)?;
    let any = surface.as_any();
    let circle_box = |c: Point3, n: Vector3, r: f64| -> Option<BBox> {
        let n = n.normalize().ok()?;
        let e = |k: f64| r * (1.0 - k * k).max(0.0).sqrt();
        let half = Vector3::new(e(n.x), e(n.y), e(n.z));
        Some(BBox::new(c - half, c + half))
    };
    if let Some(s) = any.downcast_ref::<Sphere>() {
        let r = Vector3::new(s.radius, s.radius, s.radius);
        return Some(BBox::new(s.center - r, s.center + r));
    }
    if let Some(t) = any.downcast_ref::<Torus>() {
        let a = t.axis.normalize().ok()?;
        let e = |k: f64| t.major_radius * (1.0 - k * k).max(0.0).sqrt() + t.minor_radius;
        let half = Vector3::new(e(a.x), e(a.y), e(a.z));
        return Some(BBox::new(t.center - half, t.center + half));
    }
    // A surface that IS a NURBS (its own net, a ruled surface's or a surface
    // of revolution's exact net) lies in its control net's hull when the
    // weights are positive.
    if let Some(n) = crate::queries::raycast::nurbs_of(surface) {
        if n.weights
            .iter()
            .flatten()
            .all(|&w| w > 0.0 && w.is_finite())
        {
            let pts: Vec<Point3> = n.control_points.iter().flatten().copied().collect();
            return BBox::from_points(&pts);
        }
    }
    if let Some(b) = blend_enclosure(surface) {
        return Some(b);
    }
    // The boundary's lines and circles: boxes, and the axial reach.
    let mut boxes: Vec<BBox> = Vec::new();
    let mut reach = |axis: Option<(Point3, Vector3)>, lo: &mut f64, hi: &mut f64| -> Option<()> {
        for lid in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            let lp = model.loops.get(lid)?;
            for &eid in &lp.edges {
                let edge = model.edges.get(eid)?;
                let curve = model.curves.get(edge.curve_id)?;
                let c = curve.as_any();
                if c.is::<crate::primitives::curve::Line>() {
                    let p0 = curve.point_at(edge.param_range.start).ok()?;
                    let p1 = curve.point_at(edge.param_range.end).ok()?;
                    boxes.push(BBox::new(
                        Point3::new(p0.x.min(p1.x), p0.y.min(p1.y), p0.z.min(p1.z)),
                        Point3::new(p0.x.max(p1.x), p0.y.max(p1.y), p0.z.max(p1.z)),
                    ));
                    if let Some((o, a)) = axis {
                        for p in [p0, p1] {
                            let h = (p - o).dot(&a);
                            *lo = lo.min(h);
                            *hi = hi.max(h);
                        }
                    }
                } else if let Some(n) = c
                    .downcast_ref::<crate::primitives::curve::NurbsCurve>()
                    .filter(|n| n.weights.iter().all(|&w| w > 0.0 && w.is_finite()))
                {
                    // Positive weights: the curve lies in its control net's hull.
                    boxes.push(BBox::from_points(&n.control_points)?);
                    if let Some((o, a)) = axis {
                        for p in &n.control_points {
                            let h = (*p - o).dot(&a);
                            *lo = lo.min(h);
                            *hi = hi.max(h);
                        }
                    }
                } else {
                    let (center, normal, r) =
                        if let Some(k) = c.downcast_ref::<crate::primitives::curve::Circle>() {
                            (k.center(), k.normal(), k.radius())
                        } else if let Some(k) = c.downcast_ref::<crate::primitives::curve::Arc>() {
                            (k.center, k.normal, k.radius)
                        } else {
                            return None;
                        };
                    boxes.push(circle_box(center, normal, r)?);
                    if let Some((o, a)) = axis {
                        let n = normal.normalize().ok()?;
                        let h = (center - o).dot(&a);
                        let spread = r * (1.0 - n.dot(&a).powi(2)).max(0.0).sqrt();
                        *lo = lo.min(h - spread);
                        *hi = hi.max(h + spread);
                    }
                }
            }
        }
        Some(())
    };
    if any.is::<Plane>() {
        let (mut lo, mut hi) = (0.0, 0.0);
        reach(None, &mut lo, &mut hi)?;
        return boxes.into_iter().reduce(|x, y| x.union(&y));
    }
    if let Some(c) = any.downcast_ref::<Cylinder>() {
        let a = c.axis.normalize().ok()?;
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        reach(Some((c.origin, a)), &mut lo, &mut hi)?;
        if !(lo.is_finite() && hi.is_finite()) {
            return None;
        }
        let b0 = circle_box(c.origin + a * lo, a, c.radius)?;
        let b1 = circle_box(c.origin + a * hi, a, c.radius)?;
        return Some(b0.union(&b1));
    }
    if let Some(k) = any.downcast_ref::<Cone>() {
        let a = k.axis.normalize().ok()?;
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        reach(Some((k.apex, a)), &mut lo, &mut hi)?;
        if !(lo.is_finite() && hi.is_finite()) {
            return None;
        }
        let built;
        let membership = match membership {
            Some(m) => m,
            None => {
                built = FaceMembership::new(face, model);
                &built
            }
        };
        // A face holding its apex reaches down to it.
        if (0..8)
            .any(|i| membership.contains_exact(0.3 + 0.78 * i as f64, 1e-9 * hi.abs().max(1.0)))
        {
            lo = 0.0;
        }
        let lo = lo.max(0.0);
        let tan = k.half_angle.tan();
        let level = |h: f64| -> Option<BBox> {
            if h <= 0.0 {
                return Some(BBox::new(k.apex, k.apex));
            }
            circle_box(k.apex + a * h, a, h * tan)
        };
        return Some(level(lo)?.union(&level(hi)?));
    }
    None
}

/// A box proven to hold a whole blend surface: a spherical fillet's sphere,
/// a toroidal fillet's torus (round a circle), a straight-spine cylindrical
/// fillet's spine segment grown by its radius, a ruled surface's two rails'
/// hulls (every point of it lies between a point of each rail): a line's
/// ends, a circle's box, a NURBS rail's control net when its weights are
/// positive. `None` for anything else.
fn blend_enclosure(surface: &dyn Surface) -> Option<BBox> {
    use crate::primitives::curve::{Arc, Circle, Curve, Line, NurbsCurve};
    use crate::primitives::fillet_surfaces::{CylindricalFillet, SphericalFillet, ToroidalFillet};
    let any = surface.as_any();
    let circle_box = |c: Point3, n: Vector3, r: f64| -> Option<BBox> {
        let n = n.normalize().ok()?;
        let e = |k: f64| r * (1.0 - k * k).max(0.0).sqrt();
        let half = Vector3::new(e(n.x), e(n.y), e(n.z));
        Some(BBox::new(c - half, c + half))
    };
    if any.is::<SphericalFillet>() || any.is::<ToroidalFillet>() {
        let carrier = crate::queries::raycast::exact_carrier(surface)?;
        let c = carrier.as_any();
        if let Some(s) = c.downcast_ref::<Sphere>() {
            let r = Vector3::new(s.radius, s.radius, s.radius);
            return Some(BBox::new(s.center - r, s.center + r));
        }
        if let Some(t) = c.downcast_ref::<Torus>() {
            let a = t.axis.normalize().ok()?;
            let e = |k: f64| t.major_radius * (1.0 - k * k).max(0.0).sqrt() + t.minor_radius;
            let half = Vector3::new(e(a.x), e(a.y), e(a.z));
            return Some(BBox::new(t.center - half, t.center + half));
        }
        return None;
    }
    if let Some(f) = any.downcast_ref::<CylindricalFillet>() {
        let line = f.spine.as_any().downcast_ref::<Line>()?;
        let pr = f.spine.parameter_range();
        let (a, b) = (line.point_at(pr.start).ok()?, line.point_at(pr.end).ok()?);
        let r = Vector3::new(f.radius, f.radius, f.radius);
        let lo = Point3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z));
        let hi = Point3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z));
        return Some(BBox::new(lo - r, hi + r));
    }
    if let Some(r) = any.downcast_ref::<crate::primitives::surface::RuledSurface>() {
        let rail_box = |c: &dyn Curve| -> Option<BBox> {
            let k = c.as_any();
            if k.is::<Line>() {
                let pr = c.parameter_range();
                let (a, b) = (c.point_at(pr.start).ok()?, c.point_at(pr.end).ok()?);
                return BBox::from_points(&[a, b]);
            }
            if let Some(ci) = k.downcast_ref::<Circle>() {
                return circle_box(ci.center(), ci.normal(), ci.radius());
            }
            if let Some(ar) = k.downcast_ref::<Arc>() {
                return circle_box(ar.center, ar.normal, ar.radius);
            }
            if let Some(n) = k.downcast_ref::<NurbsCurve>() {
                if n.weights.iter().all(|&w| w > 0.0 && w.is_finite()) {
                    return BBox::from_points(&n.control_points);
                }
            }
            None
        };
        return Some(rail_box(r.curve1.as_ref())?.union(&rail_box(r.curve2.as_ref())?));
    }
    None
}

/// Surfaces whose closest point to a point is the global one in closed form
/// (planes, cylinders, spheres, cones, tori): the distance from a point to a
/// face on one of them is exact, so a covering measured against the face
/// proves its bound. Not so on a freeform or blend surface, whose closest
/// point is a local search.
fn certified_nearest(surface: &dyn Surface) -> bool {
    let any = surface.as_any();
    any.is::<Plane>()
        || any.is::<Cylinder>()
        || any.is::<Sphere>()
        || any.is::<Cone>()
        || any.is::<Torus>()
}

/// A planar face bounded by straight edges only, as its plane (origin, unit
/// normal) and its loops' vertex rings.
struct PlanarPolygon {
    origin: Point3,
    normal: Vector3,
    rings: Vec<Vec<Point3>>,
}

fn planar_polygon(model: &BRepModel, face_id: FaceId) -> Option<PlanarPolygon> {
    let face = model.faces.get(face_id)?;
    let plane = model
        .surfaces
        .get(face.surface_id)?
        .as_any()
        .downcast_ref::<Plane>()?;
    let mut rings = Vec::new();
    for lid in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
        let lp = model.loops.get(lid)?;
        let mut ring = Vec::with_capacity(lp.edges.len());
        for (k, &eid) in lp.edges.iter().enumerate() {
            let edge = model.edges.get(eid)?;
            let curve = model.curves.get(edge.curve_id)?;
            if !curve.as_any().is::<crate::primitives::curve::Line>() {
                return None;
            }
            let forward = lp.orientations.get(k).copied().unwrap_or(true);
            let t = if forward {
                edge.param_range.start
            } else {
                edge.param_range.end
            };
            ring.push(curve.point_at(t).ok()?);
        }
        if ring.len() < 3 {
            return None;
        }
        rings.push(ring);
    }
    Some(PlanarPolygon {
        origin: plane.origin,
        normal: plane.normal.normalize().ok()?,
        rings,
    })
}

impl PlanarPolygon {
    /// Even-odd membership of a point of the plane.
    fn contains(&self, p: Point3) -> bool {
        let e1 = self
            .normal
            .perpendicular()
            .normalize()
            .unwrap_or(Vector3::X);
        let e2 = self.normal.cross(&e1);
        let flat = |q: Point3| {
            let w = q - self.origin;
            (w.dot(&e1), w.dot(&e2))
        };
        let (x, y) = flat(p);
        let mut inside = false;
        for ring in &self.rings {
            let n = ring.len();
            for i in 0..n {
                let (ax, ay) = flat(ring[i]);
                let (bx, by) = flat(ring[(i + 1) % n]);
                if (ay > y) != (by > y) {
                    let cross_x = ax + (y - ay) * (bx - ax) / (by - ay);
                    if x < cross_x {
                        inside = !inside;
                    }
                }
            }
        }
        inside
    }

    fn segments(&self) -> impl Iterator<Item = (Point3, Point3)> + '_ {
        self.rings.iter().flat_map(|r| {
            let n = r.len();
            (0..n).map(move |i| (r[i], r[(i + 1) % n]))
        })
    }

    /// The nearest point of the (closed) polygon to `p`.
    fn nearest(&self, p: Point3) -> Point3 {
        let foot = p - self.normal * (p - self.origin).dot(&self.normal);
        if self.contains(foot) {
            return foot;
        }
        let mut best = foot;
        let mut best_d = f64::INFINITY;
        for (a, b) in self.segments() {
            let q = segment_nearest(a, b, p);
            let d = (q - p).magnitude();
            if d < best_d {
                best_d = d;
                best = q;
            }
        }
        best
    }

    /// Where segment `a`-`b` crosses the polygon's interior, if it does
    /// (not lying in the plane).
    fn pierced_by(&self, a: Point3, b: Point3) -> Option<Point3> {
        let da = (a - self.origin).dot(&self.normal);
        let db = (b - self.origin).dot(&self.normal);
        if (da > 0.0 && db > 0.0) || (da < 0.0 && db < 0.0) || da == db {
            return None;
        }
        let t = da / (da - db);
        let x = a + (b - a) * t;
        self.contains(x).then_some(x)
    }
}

/// The nearest point of segment `a`-`b` to `p`.
fn segment_nearest(a: Point3, b: Point3, p: Point3) -> Point3 {
    let ab = b - a;
    let len2 = ab.dot(&ab);
    if len2 <= 0.0 {
        return a;
    }
    a + ab * ((p - a).dot(&ab) / len2).clamp(0.0, 1.0)
}

/// The nearest points of two segments.
fn segments_nearest(p1: Point3, q1: Point3, p2: Point3, q2: Point3) -> (Point3, Point3) {
    let d1 = q1 - p1;
    let d2 = q2 - p2;
    let r = p1 - p2;
    let (a, e, f) = (d1.dot(&d1), d2.dot(&d2), d2.dot(&r));
    if a <= 0.0 && e <= 0.0 {
        return (p1, p2);
    }
    let (s, t) = if a <= 0.0 {
        (0.0, (f / e).clamp(0.0, 1.0))
    } else {
        let c = d1.dot(&r);
        if e <= 0.0 {
            ((-c / a).clamp(0.0, 1.0), 0.0)
        } else {
            let b = d1.dot(&d2);
            let denom = a * e - b * b;
            let mut s = if denom > 0.0 {
                ((b * f - c * e) / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut t = (b * s + f) / e;
            if t < 0.0 {
                t = 0.0;
                s = (-c / a).clamp(0.0, 1.0);
            } else if t > 1.0 {
                t = 1.0;
                s = ((b - c) / a).clamp(0.0, 1.0);
            }
            (s, t)
        }
    };
    (p1 + d1 * s, p2 + d2 * t)
}

/// The exact distance between two planar faces bounded by straight edges,
/// with its witness points: zero where an edge of one pierces the other;
/// otherwise the least of every vertex-to-face and edge-to-edge distance
/// (two disjoint planar polygons are nearest at a vertex of one or between
/// two edges). `None` unless both faces are such polygons.
fn planar_faces_distance(
    model: &BRepModel,
    fa: FaceId,
    fb: FaceId,
) -> Option<(f64, Point3, Point3)> {
    let pa = planar_polygon(model, fa)?;
    let pb = planar_polygon(model, fb)?;
    for (a, b) in pa.segments() {
        if let Some(x) = pb.pierced_by(a, b) {
            return Some((0.0, x, x));
        }
    }
    for (a, b) in pb.segments() {
        if let Some(x) = pa.pierced_by(a, b) {
            return Some((0.0, x, x));
        }
    }
    let mut best = (f64::INFINITY, pa.origin, pb.origin);
    let mut offer = |x: Point3, y: Point3| {
        let d = (y - x).magnitude();
        if d < best.0 {
            best = (d, x, y);
        }
    };
    for ring in &pa.rings {
        for &v in ring {
            offer(v, pb.nearest(v));
        }
    }
    for ring in &pb.rings {
        for &v in ring {
            offer(pa.nearest(v), v);
        }
    }
    for (a0, a1) in pa.segments() {
        for (b0, b1) in pb.segments() {
            let (x, y) = segments_nearest(a0, a1, b0, b1);
            offer(x, y);
        }
    }
    Some(best)
}

/// Where to sow a face's seeds: [`face_window`]'s turn and apex widening over
/// its loops' unpadded extent (a seed need only lie near the face).
fn seed_window(surface: &dyn Surface, membership: &FaceMembership<'_>) -> Option<[f64; 4]> {
    let any = surface.as_any();
    if any.is::<Sphere>() {
        return Some([0.0, std::f64::consts::TAU, 0.0, std::f64::consts::PI]);
    }
    if any.is::<Torus>() {
        return Some([0.0, std::f64::consts::TAU, 0.0, std::f64::consts::TAU]);
    }
    let [u0, mut u1, mut v0, v1] = membership.uv_extent_of_polygons()?;
    if let Some(p) = surface.period_u() {
        if u1 - u0 >= p * (1.0 - 1e-9) {
            u1 = u0 + p;
        }
    }
    if any.is::<Cone>() && v0 > 0.0 && membership.contains_exact(0.3, 1e-9 * v1.abs().max(1.0)) {
        v0 = 0.0;
    }
    Some([u0, u1, v0, v1])
}

/// A face's parameter window: its loops' extent in `(u, v)`, padded by four
/// times their chords' largest deviation, widened to the whole turn where
/// the surface closes (a sphere's or a torus's angles, a band's turn) and on
/// a cone down to the apex when the face holds it.
fn face_window(surface: &dyn Surface, membership: &FaceMembership<'_>) -> Option<[f64; 4]> {
    let any = surface.as_any();
    if any.is::<Sphere>() {
        return Some([0.0, std::f64::consts::TAU, 0.0, std::f64::consts::PI]);
    }
    if any.is::<Torus>() {
        return Some([0.0, std::f64::consts::TAU, 0.0, std::f64::consts::TAU]);
    }
    let [u0, mut u1, mut v0, v1] = membership.uv_extent()?;
    if let Some(p) = surface.period_u() {
        if u1 - u0 >= p * (1.0 - 1e-9) {
            u1 = u0 + p;
        }
    }
    if any.is::<Cone>()
        && (0..8)
            .any(|i| membership.contains_exact(0.3 + 0.78 * i as f64, 1e-9 * v1.abs().max(1.0)))
    {
        v0 = 0.0;
    }
    Some([u0, u1, v0, v1])
}

/// Bounds on `|S_u|` and `|S_v|` over the parameter cell `[v0, v1]` (in `v`)
/// for the analytic surfaces whose speeds are closed-form: a plane 1 and 1, a
/// cylinder `r` and 1, a sphere `r` and `r`, a cone `v·tan θ` (largest at the
/// cell's far end) and `1/cos θ`, a torus `R + r` and `r`. `None` for any
/// other surface, or one whose frame vectors are not unit (the closed forms
/// assume them).
fn speed_bounds(surface: &dyn Surface, v0: f64, v1: f64) -> Option<(f64, f64)> {
    let unit = |v: Vector3| (v.magnitude() - 1.0).abs() <= 1e-9;
    let any = surface.as_any();
    if let Some(p) = any.downcast_ref::<Plane>() {
        return (unit(p.u_dir) && unit(p.v_dir)).then_some((1.0, 1.0));
    }
    if let Some(c) = any.downcast_ref::<Cylinder>() {
        return (unit(c.axis) && unit(c.ref_dir)).then_some((c.radius, 1.0));
    }
    if let Some(s) = any.downcast_ref::<Sphere>() {
        return (unit(s.ref_dir) && unit(s.north_dir)).then_some((s.radius, s.radius));
    }
    if let Some(k) = any.downcast_ref::<Cone>() {
        let tan = k.half_angle.tan();
        return (unit(k.axis) && unit(k.ref_dir))
            .then_some((v0.abs().max(v1.abs()) * tan, 1.0 / k.half_angle.cos()));
    }
    if let Some(t) = any.downcast_ref::<Torus>() {
        return (unit(t.axis) && unit(t.ref_dir))
            .then_some((t.major_radius + t.minor_radius, t.minor_radius));
    }
    None
}

/// A parameter cell of the covering, ordered by its lower bound (least
/// first in the heap).
struct Cell {
    lb: f64,
    h: f64,
    uv: [f64; 4],
}

impl PartialEq for Cell {
    fn eq(&self, other: &Self) -> bool {
        self.lb == other.lb
    }
}
impl Eq for Cell {}
impl PartialOrd for Cell {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Cell {
    fn cmp(&self, other: &Self) -> Ordering {
        other.lb.partial_cmp(&self.lb).unwrap_or(Ordering::Equal)
    }
}

/// A proven lower bound on the distance from face `cover` to face `other`
/// by covering `cover` with parameter cells, weakest bound first: each cell's
/// bound is the exact distance from its centre to `other` less the cell's
/// radius (`|S_u|·Δu/2 + |S_v|·Δv/2`, from [`speed_bounds`]). A cell whose
/// bound clears the best distance found (less `tol`) is done; a cell lying
/// wholly off the face (its centre off it, farther in `(u, v)` from the face's
/// boundary than its own half-diagonal) is dropped; a cell centre on the face
/// nearer `other` than the best pair improves it. Stops at the budget with
/// the weakest bound left. Against a face whose surface has no closed-form
/// nearest point ([`certified_nearest`]) the distance is taken to the
/// analytic carrier it lies on (a lower bound). `None` when `cover`'s
/// surface has no closed-form speed, its window cannot be read, or `other`
/// has neither a closed-form nearest point nor a carrier. `swapped`:
/// `cover` is on the second part.
fn cover_pair(
    model: &BRepModel,
    cover: FaceId,
    other: FaceId,
    swapped: bool,
    tol: f64,
    best: &mut Witness,
) -> Option<f64> {
    let face = model.faces.get(cover)?;
    let surface = model.surfaces.get(face.surface_id)?;
    let other_surface = face_surface(model, other)?;
    // The distance from a point to `other`: exact through the face itself
    // when its surface's nearest point is closed-form; otherwise to the
    // analytic carrier it lies on -- a lower bound (the face is part of the
    // carrier), proving the cell's bound but realizing no pair.
    let carrier = if certified_nearest(other_surface) {
        None
    } else {
        Some(crate::queries::raycast::exact_carrier(other_surface)?)
    };
    let membership = FaceMembership::new(face, model);
    let window = face_window(surface, &membership)?;
    speed_bounds(surface, window[2], window[3])?;
    let target = BoundaryIndex::over_faces(model, &[other]);
    let distance_to_other = |s: Point3| -> Option<(f64, Option<Point3>)> {
        match &carrier {
            None => target.nearest_exact(s).map(|n| (n.distance, Some(n.point))),
            Some(c) => {
                let (u, v) = c
                    .closest_point(&s, crate::math::Tolerance::default())
                    .ok()?;
                let q = c.point_at(u, v).ok()?;
                Some(((q - s).magnitude(), None))
            }
        }
    };
    let mut heap = BinaryHeap::new();
    let examine = |uv: [f64; 4], best: &mut Witness| -> Option<Option<Cell>> {
        let (su, sv) = speed_bounds(surface, uv[2], uv[3])?;
        let (du, dv) = (uv[1] - uv[0], uv[3] - uv[2]);
        let (uc, vc) = (0.5 * (uv[0] + uv[1]), 0.5 * (uv[2] + uv[3]));
        let h = 0.5 * (su * du + sv * dv);
        let on_face = membership.contains_exact(uc, vc);
        if !on_face {
            if let Some(gap) = membership.boundary_uv_distance(uc, vc) {
                if gap > 0.5 * du.hypot(dv) {
                    return Some(None);
                }
            }
        }
        let s = surface.point_at(uc, vc).ok()?;
        let (d, near) = distance_to_other(s)?;
        if let (true, Some(q)) = (on_face, near) {
            if swapped {
                best.offer(d, q, s);
            } else {
                best.offer(d, s, q);
            }
        }
        Some(Some(Cell { lb: d - h, h, uv }))
    };
    if let Some(cell) = examine(window, best)? {
        heap.push(cell);
    }
    let mut examined = 1usize;
    let mut lower = f64::INFINITY;
    while let Some(cell) = heap.pop() {
        if cell.lb >= best.distance - tol {
            // The weakest bound left clears the best pair: so do all others.
            lower = lower.min(cell.lb);
            break;
        }
        if examined >= CELL_BUDGET_PER_PAIR || cell.h <= tol {
            lower = lower.min(cell.lb);
            if examined >= CELL_BUDGET_PER_PAIR {
                break;
            }
            continue;
        }
        let [u0, u1, v0, v1] = cell.uv;
        let (um, vm) = (0.5 * (u0 + u1), 0.5 * (v0 + v1));
        for sub in [
            [u0, um, v0, vm],
            [um, u1, v0, vm],
            [u0, um, vm, v1],
            [um, u1, vm, v1],
        ] {
            examined += 1;
            if let Some(c) = examine(sub, best)? {
                heap.push(c);
            }
        }
    }
    Some(lower)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Matrix4;
    use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
    use crate::operations::transform::{transform_solid, TransformOptions};
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    fn sid(g: GeometryId) -> SolidId {
        match g {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        }
    }

    fn poses() -> Vec<(&'static str, Matrix4)> {
        let turned = Matrix4::rotation_axis(
            Point3::new(5.0, 5.0, 5.0),
            Vector3::new(0.3, -0.7, 0.5),
            0.83,
        )
        .expect("turn");
        vec![("unrotated", Matrix4::IDENTITY), ("turned", turned)]
    }

    fn place(m: &mut BRepModel, id: SolidId, pose: Matrix4) {
        transform_solid(m, id, pose, TransformOptions::default()).expect("pose");
    }

    fn moved(m: &mut BRepModel, id: SolidId, by: Vector3) {
        transform_solid(
            m,
            id,
            Matrix4::from_translation(&by),
            TransformOptions::default(),
        )
        .expect("move");
    }

    fn sphere(m: &mut BRepModel, c: Point3, r: f64) -> SolidId {
        sid(TopologyBuilder::new(m)
            .create_sphere_3d(c, r)
            .expect("sphere"))
    }

    fn cube(m: &mut BRepModel, size: f64, at: Vector3) -> SolidId {
        let b = sid(TopologyBuilder::new(m)
            .create_box_3d(size, size, size)
            .expect("box"));
        moved(m, b, at);
        b
    }

    /// A 20 x 20 x 10 block with a bore of radius 6 along z through it
    /// (centred on the z axis), and a pin of radius `pin_r` along z, its axis
    /// at `(offset, 0)`, 30 long (it stands out of both ends).
    fn pin_in_bore(m: &mut BRepModel, pin_r: f64, offset: f64) -> (SolidId, SolidId) {
        let block = sid(TopologyBuilder::new(m)
            .create_box_3d(20.0, 20.0, 10.0)
            .expect("block"));
        let bore = sid(TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -8.0), Vector3::Z, 6.0, 16.0)
            .expect("bore"));
        let holed = boolean_operation(
            m,
            block,
            bore,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("bore it");
        let pin = sid(TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::new(offset, 0.0, -15.0), Vector3::Z, pin_r, 30.0)
            .expect("pin"));
        (holed, pin)
    }

    /// The least distance from any tessellation vertex of either solid (a
    /// point ON its surface) to the other solid's boundary: an independent,
    /// exhaustive upper bound on the true distance, close to it where the
    /// mesh is fine near the nearest points.
    fn brute_mesh_distance(m: &BRepModel, a: SolidId, b: SolidId) -> f64 {
        let params = crate::tessellation::TessellationParams::default();
        let pts = |s: SolidId| -> Vec<Point3> {
            let solid = m.solids.get(s).expect("solid");
            crate::tessellation::tessellate_solid(solid, m, &params)
                .vertices
                .iter()
                .map(|v| v.position)
                .collect()
        };
        let (ia, ib) = (
            BoundaryIndex::of_solid(m, a).expect("a"),
            BoundaryIndex::of_solid(m, b).expect("b"),
        );
        let mut best = f64::INFINITY;
        for p in pts(a) {
            best = best.min(ib.nearest_exact(p).expect("near").distance);
        }
        for p in pts(b) {
            best = best.min(ia.nearest_exact(p).expect("near").distance);
        }
        best
    }

    fn report(r: &SolidDistance) -> String {
        format!(
            "distance {:.9} lower {:.9} {:?} {:?}",
            r.distance, r.lower_bound, r.exactness, r.relation
        )
    }

    /// Closed-form witnesses: two spheres on a diagonal, two boxes with a
    /// face gap, two boxes nearest along a pair of parallel edges (the
    /// minimum on an edge, not between faces), a cone's apex above a box's
    /// top face -- each exact, unrotated and turned, the witnesses real
    /// boundary points the distance apart; and a dense mesh minimum as a
    /// second witness on the curved pairs.
    #[test]
    fn closed_form_pairs_are_exact_in_every_pose() {
        let mut fails = Vec::new();
        for (pose_name, pose) in poses() {
            let cases: Vec<(
                &str,
                Box<dyn Fn(&mut BRepModel) -> (SolidId, SolidId)>,
                f64,
                bool,
            )> = vec![
                (
                    "spheres on a diagonal",
                    Box::new(|m: &mut BRepModel| {
                        let a = sphere(m, Point3::ZERO, 1.0);
                        let b = sphere(m, Point3::new(4.0, 3.0, 2.0), 1.5);
                        (a, b)
                    }),
                    (16.0f64 + 9.0 + 4.0).sqrt() - 2.5,
                    true,
                ),
                (
                    "boxes, face gap 5",
                    Box::new(|m: &mut BRepModel| {
                        let a = cube(m, 20.0, Vector3::ZERO);
                        let b = cube(m, 20.0, Vector3::new(25.0, 0.0, 0.0));
                        (a, b)
                    }),
                    5.0,
                    false,
                ),
                (
                    "boxes, nearest along parallel edges",
                    Box::new(|m: &mut BRepModel| {
                        let a = cube(m, 20.0, Vector3::ZERO);
                        let b = cube(m, 20.0, Vector3::new(22.0, 23.0, 0.0));
                        (a, b)
                    }),
                    (4.0f64 + 9.0).sqrt(),
                    false,
                ),
                (
                    "cone apex 0.5 above a box",
                    Box::new(|m: &mut BRepModel| {
                        let cone = sid(TopologyBuilder::new(m)
                            .create_cone_3d(Point3::ORIGIN, Vector3::Z, 0.0, 2.0, 3.0)
                            .expect("cone"));
                        let slab = cube(m, 20.0, Vector3::new(0.0, 0.0, -10.5));
                        (cone, slab)
                    }),
                    0.5,
                    true,
                ),
            ];
            for (name, build, truth, curved) in cases {
                let mut m = BRepModel::new();
                let (a, b) = build(&mut m);
                place(&mut m, a, pose);
                place(&mut m, b, pose);
                let r = solid_distance(&m, a, b).expect("measured");
                let gap = (r.witness_b - r.witness_a).magnitude();
                let mut bad = (r.distance - truth).abs() > 1e-9 * 30.0
                    || r.exactness != DistanceExactness::Exact
                    || r.relation != PartRelation::Separated
                    || (gap - r.distance).abs() > 1e-9;
                if curved {
                    let brute = brute_mesh_distance(&m, a, b);
                    bad |= r.distance > brute + 1e-9 || brute - r.distance > 0.05;
                }
                if bad {
                    fails.push(format!(
                        "{name}, {pose_name}: truth {truth:.9}, {}",
                        report(&r)
                    ));
                }
            }
        }
        assert!(fails.is_empty(), "{}", fails.join("\n"));
    }

    /// A pin in a bore: its nearest approach to the bore wall is a whole
    /// band (coaxial) or a line (offset), not a point. The distance is the
    /// radial gap exactly (6 - 5 = 1 coaxial; 6 - 5 - 0.5 = 0.5 offset by
    /// 0.5) -- though the bounding boxes overlap and the centres coincide --
    /// with a proven lower bound close under it, unrotated and turned.
    #[test]
    fn a_pin_in_a_bore_measures_its_radial_clearance() {
        let mut fails = Vec::new();
        for (pose_name, pose) in poses() {
            for (offset, truth) in [(0.0, 1.0), (0.5, 0.5)] {
                let mut m = BRepModel::new();
                let (block, pin) = pin_in_bore(&mut m, 5.0, offset);
                place(&mut m, block, pose);
                place(&mut m, pin, pose);
                let r = solid_distance(&m, block, pin).expect("measured");
                let brute = brute_mesh_distance(&m, block, pin);
                let ok = (r.distance - truth).abs() <= 1e-9 * 20.0
                    && r.relation == PartRelation::Separated
                    && r.exactness != DistanceExactness::Undecided
                    && r.lower_bound <= r.distance + 1e-12
                    && r.lower_bound >= 0.9 * truth
                    && r.distance <= brute + 1e-9;
                println!(
                    "pin offset {offset}, {pose_name}: {} (mesh {brute:.6})",
                    report(&r)
                );
                if !ok {
                    fails.push(format!(
                        "offset {offset}, {pose_name}: truth {truth}, {}",
                        report(&r)
                    ));
                }
            }
        }
        assert!(fails.is_empty(), "{}", fails.join("\n"));
    }

    /// Overlapping boxes, a box inside a larger one (no boundary contact
    /// at all), and two boxes flush face to face: the first two interfere
    /// (distance 0, a witness inside both), the third touches -- unrotated
    /// and turned.
    #[test]
    fn overlap_nesting_and_contact_are_told_apart() {
        let mut fails = Vec::new();
        for (pose_name, pose) in poses() {
            for (name, offset, size_b, want) in [
                (
                    "overlapping",
                    Vector3::new(15.0, 2.0, 0.0),
                    20.0,
                    PartRelation::Interfering,
                ),
                (
                    "nested",
                    Vector3::new(1.0, -2.0, 0.5),
                    4.0,
                    PartRelation::Interfering,
                ),
                (
                    "flush",
                    Vector3::new(20.0, 3.0, 0.0),
                    20.0,
                    PartRelation::Touching,
                ),
            ] {
                let mut m = BRepModel::new();
                let a = cube(&mut m, 20.0, Vector3::ZERO);
                let b = cube(&mut m, size_b, offset);
                place(&mut m, a, pose);
                place(&mut m, b, pose);
                let r = solid_distance(&m, a, b).expect("measured");
                let mut ok = r.relation == want && r.distance <= 1e-9 * 20.0;
                if let Some(w) = r.interference_witness {
                    ok &= classify_point(&m, a, w, 1e-9) == PointClass::Inside
                        && classify_point(&m, b, w, 1e-9) == PointClass::Inside;
                } else {
                    ok &= want != PartRelation::Interfering;
                }
                if !ok {
                    let classes = r.interference_witness.map(|w| {
                        (
                            classify_point(&m, a, w, 1e-9),
                            classify_point(&m, b, w, 1e-9),
                        )
                    });
                    fails.push(format!(
                        "{name}, {pose_name}: want {want:?}, {}; witness {:?} classes {classes:?}",
                        report(&r),
                        r.interference_witness
                    ));
                }
            }
        }
        assert!(fails.is_empty(), "{}", fails.join("\n"));
    }

    /// Parts with blends -- a box rounded along one edge, a cylinder with its
    /// top rim rounded, one with it chamfered -- against a box 5 away along
    /// x (the blend faces nearest it): the distance is the closed-form gap,
    /// and it is decided (the blend faces are bounded through the sphere,
    /// torus, cylinder or cone they lie on and the hull of their rails),
    /// unrotated and turned.
    #[test]
    fn parts_with_blends_are_measured_and_decided() {
        let mut fails = Vec::new();
        for (pose_name, pose) in poses() {
            let cases: Vec<(&str, Box<dyn Fn(&mut BRepModel) -> (SolidId, SolidId)>, f64)> = vec![
                (
                    "box rounded R4 on its x = y = 10 edge, box 5 off its x = 10 face",
                    Box::new(|m: &mut BRepModel| {
                        let a = cube(m, 20.0, Vector3::ZERO);
                        let edge = m
                            .edges
                            .iter()
                            .find(|(_, e)| {
                                let (Some(p), Some(q)) = (
                                    m.vertices.get_position(e.start_vertex),
                                    m.vertices.get_position(e.end_vertex),
                                ) else {
                                    return false;
                                };
                                (p[0] - 10.0).abs() < 1e-9
                                    && (q[0] - 10.0).abs() < 1e-9
                                    && (p[1] - 10.0).abs() < 1e-9
                                    && (q[1] - 10.0).abs() < 1e-9
                            })
                            .map(|(id, _)| id)
                            .expect("edge");
                        crate::operations::fillet::fillet_edges(
                            m,
                            a,
                            vec![edge],
                            crate::operations::fillet::FilletOptions {
                                fillet_type: crate::operations::fillet::FilletType::Constant(4.0),
                                radius: 4.0,
                                ..Default::default()
                            },
                        )
                        .expect("fillet");
                        let b = cube(m, 20.0, Vector3::new(25.0, 0.0, 0.0));
                        (a, b)
                    }),
                    5.0,
                ),
                (
                    "cylinder r 6 with its top rim rounded R2, box 5 off its side",
                    Box::new(|m: &mut BRepModel| {
                        let c = blended_cylinder(m, true);
                        let b = cube(m, 20.0, Vector3::new(21.0, 0.0, 5.0));
                        (c, b)
                    }),
                    5.0,
                ),
                (
                    "cylinder r 6 with its top rim chamfered 1.5, box 5 above it",
                    Box::new(|m: &mut BRepModel| {
                        let c = blended_cylinder(m, false);
                        let b = cube(m, 20.0, Vector3::new(0.0, 0.0, 25.0));
                        (c, b)
                    }),
                    5.0,
                ),
            ];
            for (name, build, truth) in cases {
                let mut m = BRepModel::new();
                let (a, b) = build(&mut m);
                place(&mut m, a, pose);
                place(&mut m, b, pose);
                let r = solid_distance(&m, a, b).expect("measured");
                println!("{name}, {pose_name}: {}", report(&r));
                if (r.distance - truth).abs() > 1e-6 || r.exactness == DistanceExactness::Undecided
                {
                    fails.push(format!(
                        "{name}, {pose_name}: truth {truth}, {}",
                        report(&r)
                    ));
                }
            }
        }
        assert!(fails.is_empty(), "{}", fails.join("\n"));
    }

    /// Cylinder r 6, h 10 along z, its top rim rounded R2 (`round`) or
    /// chamfered 1.5.
    fn blended_cylinder(m: &mut BRepModel, round: bool) -> SolidId {
        let c = sid(TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 6.0, 10.0)
            .expect("cylinder"));
        let rim = m
            .edges
            .iter()
            .find(|(_, e)| {
                m.curves.get(e.curve_id).is_some_and(|c| {
                    c.as_any()
                        .downcast_ref::<crate::primitives::curve::Circle>()
                        .is_some_and(|c| (c.center().z - 10.0).abs() < 1e-9)
                })
            })
            .map(|(id, _)| id)
            .expect("rim");
        if round {
            crate::operations::fillet::fillet_edges(
                m,
                c,
                vec![rim],
                crate::operations::fillet::FilletOptions {
                    fillet_type: crate::operations::fillet::FilletType::Constant(2.0),
                    radius: 2.0,
                    ..Default::default()
                },
            )
            .expect("fillet");
        } else {
            crate::operations::chamfer::chamfer_edges(
                m,
                c,
                vec![rim],
                crate::operations::chamfer::ChamferOptions {
                    chamfer_type: crate::operations::chamfer::ChamferType::EqualDistance(1.5),
                    distance1: 1.5,
                    distance2: 1.5,
                    ..Default::default()
                },
            )
            .expect("chamfer");
        }
        c
    }

    /// A part with a face no bound can be proven on (a cylinder whose wall is
    /// a surface of revolution of a two-point polyline profile, which no
    /// solver, carrier or box reads) and a box
    /// 5 away: the distance is undecided, and so is the relation -- the best
    /// pair found apart is only an upper bound and proves nothing about
    /// crossing -- unrotated and turned.
    #[test]
    fn an_undecided_distance_never_reports_the_parts_separated() {
        let mut fails = Vec::new();
        for (pose_name, pose) in poses() {
            let mut m = BRepModel::new();
            let c = sid(TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 6.0, 10.0)
                .expect("cylinder"));
            let lateral = m
                .faces
                .iter()
                .find(|(_, f)| {
                    m.surfaces
                        .get(f.surface_id)
                        .is_some_and(|s| s.as_any().is::<Cylinder>())
                })
                .map(|(id, _)| id)
                .expect("lateral");
            let wall = crate::primitives::surface::SurfaceOfRevolution::new(
                Point3::ORIGIN,
                Vector3::Z,
                Box::new(
                    crate::primitives::curve::Polyline::new(vec![
                        Point3::new(6.0, 0.0, 0.0),
                        Point3::new(6.0, 0.0, 10.0),
                    ])
                    .expect("profile"),
                ),
                std::f64::consts::TAU,
            )
            .expect("revolution");
            // Keep the face's outward normal outward on the new surface.
            let flip = {
                let (u, v) = wall
                    .closest_point(
                        &Point3::new(6.0, 0.0, 5.0),
                        crate::math::Tolerance::default(),
                    )
                    .expect("foot");
                wall.normal_at(u, v).expect("normal").x < 0.0
            };
            let sid_new = m.surfaces.add(Box::new(wall));
            if let Some(f) = m.faces.get_mut(lateral) {
                f.surface_id = sid_new;
                if flip {
                    f.orientation = match f.orientation {
                        crate::primitives::face::FaceOrientation::Forward => {
                            crate::primitives::face::FaceOrientation::Backward
                        }
                        crate::primitives::face::FaceOrientation::Backward => {
                            crate::primitives::face::FaceOrientation::Forward
                        }
                    };
                }
            }
            let b = cube(&mut m, 20.0, Vector3::new(21.0, 0.0, 5.0));
            place(&mut m, c, pose);
            place(&mut m, b, pose);
            let r = solid_distance(&m, c, b).expect("measured");
            println!("{pose_name}: {}", report(&r));
            if r.exactness != DistanceExactness::Undecided || r.relation == PartRelation::Separated
            {
                fails.push(format!("{pose_name}: {}", report(&r)));
            }
        }
        assert!(fails.is_empty(), "{}", fails.join("\n"));
    }

    /// Debug-build timing per pair class: the median of 5 runs, printed
    /// (not a gate: an unoptimised build is several times slower than the
    /// release a server runs).
    #[test]
    fn distance_timings_debug_build() {
        let classes: Vec<(&str, Box<dyn Fn(&mut BRepModel) -> (SolidId, SolidId)>)> = vec![
            (
                "sphere-sphere",
                Box::new(|m: &mut BRepModel| {
                    let a = sphere(m, Point3::ZERO, 1.0);
                    let b = sphere(m, Point3::new(4.0, 3.0, 2.0), 1.5);
                    (a, b)
                }),
            ),
            (
                "box-box",
                Box::new(|m: &mut BRepModel| {
                    let a = cube(m, 20.0, Vector3::ZERO);
                    let b = cube(m, 20.0, Vector3::new(22.0, 23.0, 0.0));
                    (a, b)
                }),
            ),
            (
                "cone-box",
                Box::new(|m: &mut BRepModel| {
                    let cone = sid(TopologyBuilder::new(m)
                        .create_cone_3d(Point3::ORIGIN, Vector3::Z, 0.0, 2.0, 3.0)
                        .expect("cone"));
                    let slab = cube(m, 20.0, Vector3::new(0.0, 0.0, -10.5));
                    (cone, slab)
                }),
            ),
            (
                "pin-in-bore",
                Box::new(|m: &mut BRepModel| pin_in_bore(m, 5.0, 0.0)),
            ),
            (
                "300-band turned part (301 faces) - box 5 off its widest band",
                Box::new(|m: &mut BRepModel| {
                    let mut profile: Vec<(f64, f64)> = vec![(0.0, 0.0)];
                    for k in 0..300 {
                        let z = 100.0 * (k as f64 + 1.0) / 300.0;
                        profile.push((20.0 + 6.0 * (k as f64 * 0.7).sin(), z));
                    }
                    profile.push((0.0, 100.0));
                    let vase = crate::operations::revolve::revolve_meridian(
                        m,
                        &profile,
                        crate::operations::revolve::RevolveOptions::default(),
                    )
                    .expect("vase");
                    let b = cube(m, 20.0, Vector3::new(41.0, 0.0, 50.0));
                    (vase, b)
                }),
            ),
        ];
        for (name, build) in classes {
            let mut m = BRepModel::new();
            let (a, b) = build(&mut m);
            let mut ms: Vec<f64> = (0..5)
                .map(|_| {
                    let t = std::time::Instant::now();
                    let _ = solid_distance(&m, a, b);
                    t.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            ms.sort_by(|x, y| x.total_cmp(y));
            let r = solid_distance(&m, a, b);
            println!(
                "[distance timing, debug build] {name}: median {:.2} ms; {}",
                ms[2],
                r.map(|r| report(&r)).unwrap_or_else(|e| e.to_string())
            );
        }
    }
}

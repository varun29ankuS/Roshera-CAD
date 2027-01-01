//! Where a closed surface begins and ends, taken out of a blend's way.
//!
//! A profile that closes on itself, turned right round, makes a surface that begins and
//! ends on a ring, and the part keeps an edge there between two of its faces though nothing
//! turns at it. A blend on a rim beside it would have to run over it. The surface is begun
//! where the part has none of it instead, and the two faces are one. So they are where the
//! profile was cut in two, each half with a surface of its own.

use super::course::{link, SMOOTH};
use super::join::edge_between;
use super::path::missing;
use crate::math::{Matrix4, Point3, Tolerance};
use crate::operations::OperationResult;
use crate::primitives::curve::{Curve, NurbsCurve};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::r#loop::{Loop, LoopType};
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Surface, SurfaceOfRevolution};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;

/// A band between two whole rings, cut along one meridian: its rings, each with the way the
/// boundary goes round it, and the meridian.
struct Band {
    rings: [(EdgeId, bool); 2],
    meridian: EdgeId,
}

/// Takes the seam ring beside each of `rims` away, turns a round wall's own seam from the
/// holes across it ([`super::seam_aside`]), and says whether there was one.
pub(super) fn moved(
    model: &mut BRepModel,
    solid: SolidId,
    rims: &[EdgeId],
    tol: Tolerance,
) -> OperationResult<bool> {
    let mut any = false;
    for &rim in rims {
        let Ok(link) = link(model, solid, rim, true) else {
            continue;
        };
        for face in link.sides {
            any |= moved_from(model, solid, rim, face, tol)?.is_some();
            any |= super::seam_aside::turned(model, rim, face, tol)?;
        }
    }
    Ok(any)
}

/// The surface of `face`, where it is a profile turned right round.
fn turned_ring(model: &BRepModel, face: FaceId) -> Option<&SurfaceOfRevolution> {
    let surface = model.surfaces.get(model.faces.get(face)?.surface_id)?;
    let turned = surface.as_any().downcast_ref::<SurfaceOfRevolution>()?;
    turned.is_closed_v().then_some(turned)
}

/// The profile of `one` and `next`, two halves turned about one axis that meet in the ring
/// through `seam`, in one piece there: where one half ends the other goes on the same way.
fn halves_joined(
    one: &SurfaceOfRevolution,
    next: &SurfaceOfRevolution,
    seam: Point3,
    tol: Tolerance,
) -> Option<NurbsCurve> {
    let axis = one.axis_direction;
    let apart = next.axis_origin - one.axis_origin;
    let off_axis = (apart - axis * apart.dot(&axis)).magnitude();
    if axis.dot(&next.axis_direction) < 1.0 - 1e-12 || off_axis > tol.distance() {
        return None;
    }
    let off = |p: Point3| {
        let arm = p - one.axis_origin;
        let high = arm.dot(&axis);
        (high, (arm - axis * high).magnitude())
    };
    let ring = off(seam);
    let [a, b] = [one, next].map(|s| s.profile_curve.to_nurbs());
    let goes_on = |from: &NurbsCurve, to: &NurbsCurve| -> Option<NurbsCurve> {
        let end = from.evaluate(from.range.end).ok()?;
        let start = to.evaluate(to.range.start).ok()?;
        let (h, r) = off(end.position);
        let there = (h - ring.0).hypot(r - ring.1) <= tol.distance();
        let [way, on] = [end.derivative1, start.derivative1].map(|d| d.normalize().ok());
        let (way, on) = (way?, on?);
        let smooth = way.cross(&on).magnitude() <= SMOOTH && way.dot(&on) > 0.0;
        (there && smooth).then(|| from.joined(to)).flatten()
    };
    goes_on(&b, &a).or_else(|| goes_on(&a, &b))
}

/// The profile of `turned`, a closed one, begun half way over what `next` and it have none
/// of on the part, from the ring through `start` to the one through `end`; `None` where it
/// does not begin at the ring through `seam`, or `next` is another surface.
fn begun_anew(
    turned: &SurfaceOfRevolution,
    next: &SurfaceOfRevolution,
    [start, end, seam]: [Point3; 3],
    tol: Tolerance,
) -> Option<NurbsCurve> {
    if !(turned.is_closed_u() && next.is_closed_u()) {
        return None;
    }
    let u = |s: &SurfaceOfRevolution, p: Point3| -> Option<f64> {
        let (u, v) = s.closest_point(&p, tol).ok()?;
        let on = s.point_at(u, v).ok()?.distance(&p) <= tol.distance();
        on.then_some(u)
    };
    let begins = turned.point_at(0.0, 0.0).ok()?;
    let same = (0..8).all(|i| {
        let p = turned.point_at(f64::from(i) / 8.0, 0.0);
        p.is_ok_and(|p| u(next, p).is_some())
    });
    let off = |p: Point3| {
        let arm = p - turned.axis_origin;
        let high = arm.dot(&turned.axis_direction);
        (high, (arm - turned.axis_direction * high).magnitude())
    };
    let ((h, r), (h0, r0)) = (off(seam), off(begins));
    if !same || (h - h0).hypot(r - r0) > tol.distance() {
        return None;
    }
    let anew = 0.5 * (u(turned, start)? + u(turned, end)?);
    let (before, after) = turned.profile_curve.split(anew).ok()?;
    after.to_nurbs().joined(&before.to_nurbs())
}

fn band(model: &BRepModel, face: FaceId) -> Option<Band> {
    let held = model.faces.get(face)?;
    let around = model.loops.get(held.outer_loop)?;
    if !held.inner_loops.is_empty() || around.edges.len() != 4 {
        return None;
    }
    let of = |i: usize| (around.edges[i % 4], around.orientations[i % 4]);
    let whole = |e: EdgeId| model.edges.get(e).is_some_and(|e| e.is_loop());
    let first = (0..2).find(|&i| whole(of(i).0) && whole(of(i + 2).0))?;
    let [one, there, other, back] = [0, 1, 2, 3].map(|k| of(first + k));
    let cut = there.0 == back.0 && there.1 != back.1 && one.0 != other.0;
    cut.then_some(Band {
        rings: [one, other],
        meridian: there.0,
    })
}

fn moved_from(
    model: &mut BRepModel,
    solid: SolidId,
    rim: EdgeId,
    face: FaceId,
    tol: Tolerance,
) -> OperationResult<Option<()>> {
    let Some(plan) = planned(model, solid, rim, face, tol) else {
        return Ok(None);
    };
    let Plan {
        surface,
        meridian,
        along,
        ends,
        around: [one, other],
        gone,
        ring,
    } = plan;
    let surface = model.surfaces.add(Box::new(surface));
    let meridian = model.curves.add(meridian);
    let cut = edge_between(model, ends, meridian, along, tol);
    let (first, _) = whole_ends(model, one.0).ok_or_else(|| missing("a ring"))?;
    // The boundary leaves the first ring along the meridian, and comes back on it.
    let out = first == ends[0];
    let mut boundary = Loop::new(0, LoopType::Outer);
    for (edge, forward) in [one, (cut, out), other, (cut, !out)] {
        boundary.add_edge(edge, forward);
    }
    let boundary = model.loops.add(boundary);
    let held = model.faces.get_mut(face).ok_or_else(|| missing("a face"))?;
    held.surface_id = surface;
    held.outer_loop = boundary;
    let shells = model.solids.get(solid).map(|s| s.all_shells());
    for shell in shells.unwrap_or_default() {
        if let Some(shell) = model.shells.get_mut(shell) {
            shell.remove_face(gone.face);
        }
    }
    model.faces.remove(gone.face);
    for edge in gone.edges {
        model.edges.remove(edge);
    }
    model.vertices.remove(ring);
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face);
    Ok(Some(()))
}

struct Gone {
    face: FaceId,
    edges: [EdgeId; 3],
}

struct Plan {
    surface: SurfaceOfRevolution,
    meridian: Box<dyn Curve>,
    /// Of the meridian's own parameter, between `ends`.
    along: [f64; 2],
    ends: [VertexId; 2],
    around: [(EdgeId, bool); 2],
    gone: Gone,
    /// The seam ring's vertex.
    ring: VertexId,
}

fn whole_ends(model: &BRepModel, edge: EdgeId) -> Option<(VertexId, Point3)> {
    let v = model.edges.get(edge)?.start_vertex;
    Some((v, model.vertices.get(v)?.point()))
}

fn planned(
    model: &BRepModel,
    solid: SolidId,
    rim: EdgeId,
    face: FaceId,
    tol: Tolerance,
) -> Option<Plan> {
    let turned = turned_ring(model, face)?;
    let near = band(model, face)?;
    let k = near.rings.iter().position(|(e, _)| *e == rim)?;
    let (rim, seam) = (near.rings[k], near.rings[1 - k].0);
    let (a, b) = super::super::fillet::get_adjacent_faces(model, solid, seam).ok()?;
    let next = if a == face { b } else { a };
    let far = band(model, next)?;
    let k = far.rings.iter().position(|(e, _)| *e == seam)?;
    let last = far.rings[1 - k];
    let (ring, at_seam) = whole_ends(model, seam)?;
    let (from, start) = whole_ends(model, rim.0)?;
    let (to, end) = whole_ends(model, last.0)?;

    // One surface, seen from one side, and the ring where it begins.
    let other = turned_ring(model, next)?;
    let held = [face, next].map(|f| model.faces.get(f).map(|f| f.orientation));
    if held[0] != held[1] || next == face {
        return None;
    }
    let profile = begun_anew(turned, other, [start, end, at_seam], tol)
        .or_else(|| halves_joined(turned, other, at_seam, tol))?;
    let (origin, axis) = (turned.axis_origin, turned.axis_direction);
    let surface = SurfaceOfRevolution::new(origin, axis, Box::new(profile), turned.angle).ok()?;

    // Its meridian through the rings' own vertices.
    let (i, v) = surface.closest_point(&start, tol).ok()?;
    let (j, _) = surface.closest_point(&end, tol).ok()?;
    let turn = Matrix4::rotation_axis(origin, axis, v).ok()?;
    let meridian = surface.profile_curve.transform(&turn);
    let meets = |t: f64, p: Point3| {
        let on = meridian.point_at(t);
        on.is_ok_and(|on| on.distance(&p) <= tol.distance())
    };
    if !(meets(i, start) && meets(j, end)) {
        return None;
    }
    let (along, ends) = if i < j {
        ([i, j], [from, to])
    } else {
        ([j, i], [to, from])
    };
    Some(Plan {
        surface,
        meridian,
        along,
        ends,
        around: [rim, last],
        gone: Gone {
            face: next,
            edges: [near.meridian, seam, far.meridian],
        },
        ring,
    })
}

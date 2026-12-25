//! The general boolean's self-check: every result it returns is checked
//! after it is written, and refused with a type where a check fails (the
//! caller's rollback then leaves the model as it was).
//!
//! 1. The certificate's seven solidity flags, on every result
//!    (`BRepModel::failed_validity_flags`: the certificate's own checks,
//!    without the half that describes the solid and accepts nothing). A
//!    result that does not certify is refused:
//!    [`GeneralBooleanError::UnsupportedContact`] where the operands touch,
//!    two curved faces cut each other or two coaxial cylinders lie a hair
//!    apart (the contacts the pipeline is newest at), else
//!    [`GeneralBooleanError::Uncertified`].
//! 2. Two exact measures that must agree: the kernel's exact boundary
//!    integral of the WRITTEN solid (`integrate_solid_exact_boundary`, called
//!    directly, not through the mesh-first mass properties), against sewing's
//!    own measure of the faces it kept (`sew::SewnMeasure`): plane sums, and
//!    loop integrals on cylinders, cones and spheres. Within `1e-9` of the
//!    shares' scale plus both measures' own error bounds, in volume and in
//!    area; else [`GeneralBooleanError::MeasureDisagrees`]. Agreeing, the
//!    integral is installed as the solid's mass properties, so the next
//!    reader neither meshes it nor serves a mesh value for it.
//! 3. Every result measures by the exact integral (`Analytical`): one it
//!    refuses is refused, [`GeneralBooleanError::Unmeasured`], with the
//!    integral's reason. Its mesh value would otherwise be served in its
//!    place, the wrong answer that passes its own checks (the suite's
//!    spheres a hair apart, 2.26e-4 of their volume short).
//! 4. Witnesses: two points just off every classified region of both
//!    operands' faces, placed by the operands' own point query and the op's
//!    table before the operands are retired, must be placed the same by the
//!    point query on the result ([`GeneralBooleanError::WitnessDisagrees`]).
//!    A box less a ball through its top face (the suite's long-chains) read
//!    its dent filled: right volume, certified, and wrong.

use super::error::GeneralBooleanError;
use super::planar::{Class, FaceSplit};
use super::sew::SewnMeasure;
use super::swept::EXACT;
use super::tol;
use crate::math::Point3;
use crate::operations::BooleanOp;
use crate::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use crate::primitives::solid::{MassPropertiesMethod, SolidId};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::validation::{validate_solid_scoped, ValidationLevel};
use crate::queries::point::{inside_by_pseudonormal, BoundaryIndex};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// What the pipeline knows of a result before it is written: the contacts
/// that explain one that does not certify (see the module docs, step 1), and
/// its witness points (step 4).
#[derive(Clone, Debug, Default)]
pub(crate) struct Contact {
    /// Two faces touch ([`super::planar::Work::tangent`]).
    pub tangent: bool,
    /// Two curved faces cut each other ([`super::planar::Work::curved`]).
    pub curved: bool,
    /// Coaxial cylinders a hair apart ([`super::planar::Work::thin`]).
    pub thin: bool,
    /// Points just off every classified region, each with whether it lies
    /// in the result ([`witnesses`]).
    pub witnesses: Vec<Witness>,
    /// Overlaps thinner than the tolerance taken as contacts: how deep each
    /// is, in mm, and where ([`super::planar::Work::taken_as_contact`]).
    pub taken: Vec<(f64, Point3)>,
}

/// A point just off a region of an operand face, and whether the result
/// holds it: the operands' own point query at it, put through the op's table.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Witness {
    pub at: Point3,
    pub inside: bool,
}

/// How far off its region a witness stands: ten linear tolerances, past the
/// query's band round the boundary and short of any other face.
const WITNESS_OFF: f64 = 10.0 * tol::LINEAR;

/// Step 4's witnesses, read from the operands before they are retired: for
/// every region of every operand face classified In or Out at an interior
/// point `p` (kept or not), the two points `p ± WITNESS_OFF·n` (`n` the
/// face's outward normal there), each placed in both operands by the
/// kernel's point query (`classify_point`, independent of the boolean's own
/// classification) and in the result by the op's table. A point the query
/// puts on a boundary or cannot decide is no witness, nor is one the query
/// and the boolean's own classification place differently in the operands,
/// nor one the other operand's boundary passes as near: where two solids
/// touch at a point the result has a face of each there, and the nearer of
/// the two is anybody's.
pub(crate) fn witnesses(
    model: &BRepModel,
    a: SolidId,
    b: SolidId,
    op: BooleanOp,
    accounts: &[FaceSplit],
) -> Vec<Witness> {
    let t = Instant::now();
    let out = read_witnesses(model, a, b, op, accounts);
    add_cost(3, t);
    out
}

/// [`witnesses`], untimed.
fn read_witnesses(
    model: &BRepModel,
    a: SolidId,
    b: SolidId,
    op: BooleanOp,
    accounts: &[FaceSplit],
) -> Vec<Witness> {
    let (Some(index_a), Some(index_b)) = (
        BoundaryIndex::of_solid(model, a),
        BoundaryIndex::of_solid(model, b),
    ) else {
        return Vec::new();
    };
    let side = |s: SolidId, q: Point3| {
        let index = if s == a { &index_a } else { &index_b };
        side_in(model, s, index, q)
    };
    let beside = |s: SolidId, q: Point3| {
        let index = if s == a { &index_a } else { &index_b };
        index
            .nearest(q)
            .is_some_and(|n| n.distance <= 2.0 * WITNESS_OFF)
    };
    let table = |in_a: bool, in_b: bool| match op {
        BooleanOp::Union => in_a || in_b,
        BooleanOp::Intersection => in_a && in_b,
        BooleanOp::Difference => in_a && !in_b,
    };
    let mut out = Vec::new();
    for account in accounts {
        for (class, inside) in account.classes.iter().zip(&account.insides) {
            let in_other = match class {
                Class::In => true,
                Class::Out => false,
                Class::On { .. } => continue,
            };
            let Some((p, n)) = inside else {
                continue;
            };
            if beside(if account.side == 0 { b } else { a }, *p) {
                continue;
            }
            // Just outside the face (along its outward normal) and just
            // inside it.
            for (q, in_own) in [
                (*p + *n * WITNESS_OFF, false),
                (*p - *n * WITNESS_OFF, true),
            ] {
                let (Some(in_a), Some(in_b)) = (side(a, q), side(b, q)) else {
                    continue;
                };
                // The boolean's own reading of the same point: its side of
                // its own face, and the region's class against the other.
                let (own_a, own_b) = if account.side == 0 {
                    (in_own, in_other)
                } else {
                    (in_other, in_own)
                };
                // Where the two readings of the operands differ, one of them
                // is wrong and the point witnesses nothing about the result:
                // it is left out. (The point query misreads some points on a
                // cone primitive's seam far from the origin, and refused a
                // right notch of a cone that way.)
                if (in_a, in_b) != (own_a, own_b) {
                    continue;
                }
                out.push(Witness {
                    at: q,
                    inside: table(in_a, in_b),
                });
            }
        }
    }
    out
}

/// How far, relative to the scale of the faces' shares (and of the area),
/// the two exact measures may differ beyond their own error bounds: both
/// are driven to about `1e-13`, and their sums round at about `1e-15` of
/// the shares they add.
const AGREE: f64 = 1e-9;

/// Nanoseconds spent, summed over every result checked in this process:
/// `[results, certificate, exact integral and comparison, witnesses read
/// from the operands, witnesses checked on the result]`. Read by
/// [`costs`].
static COSTS: [AtomicU64; 5] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

fn add_cost(slot: usize, since: Instant) {
    let ns = u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX);
    if let Some(c) = COSTS.get(slot) {
        c.fetch_add(ns, Ordering::Relaxed);
    }
}

/// What the self-check has cost in this process (see [`COSTS`]), for the
/// conformance suite's adapter to report against the per-operation target.
// gate: allow-ungated because its consumer is the brep-conformance suite
// adapter, which measures the self-check's cost per layer.
#[doc(hidden)]
pub fn costs() -> [u64; 5] {
    COSTS.each_ref().map(|c| c.load(Ordering::Relaxed))
}

/// The checks of the module docs, in order, on the written result `id`.
pub(crate) fn self_check(
    model: &mut BRepModel,
    id: SolidId,
    measure: &SewnMeasure,
    contact: &Contact,
) -> Result<(), GeneralBooleanError> {
    if let Some(c) = COSTS.first() {
        c.fetch_add(1, Ordering::Relaxed);
    }
    let t = Instant::now();
    let certificate = certified(model, id, contact);
    add_cost(1, t);
    certificate?;
    let t = Instant::now();
    let measure = measured(model, id, measure);
    add_cost(2, t);
    measure?;
    let t = Instant::now();
    let witnessed = witnessed(model, id, &contact.witnesses);
    add_cost(4, t);
    witnessed
}

/// `classify_point` through a prepared index of the solid's boundary (built
/// once per solid, not once per point): `Some(inside)`, or `None` on the
/// boundary or where no side is decided.
fn side_in(
    model: &BRepModel,
    solid: SolidId,
    index: &BoundaryIndex<'_>,
    q: Point3,
) -> Option<bool> {
    let nearest = index.nearest(q)?;
    if nearest.distance <= tol::LINEAR {
        return None;
    }
    inside_by_pseudonormal(model, solid, q, &nearest)
}

/// Step 4.
fn witnessed(
    model: &BRepModel,
    id: SolidId,
    witnesses: &[Witness],
) -> Result<(), GeneralBooleanError> {
    let Some(index) = BoundaryIndex::of_solid(model, id) else {
        return Ok(());
    };
    for w in witnesses {
        let Some(holds) = side_in(model, id, &index, w.at) else {
            continue;
        };
        if holds != w.inside {
            return Err(GeneralBooleanError::WitnessDisagrees(format!(
                "the point ({}, {}, {}) is {} by the operands but {} the result{}",
                w.at.x,
                w.at.y,
                w.at.z,
                if w.inside {
                    "in the result"
                } else {
                    "out of the result"
                },
                if holds { "inside" } else { "outside" },
                index.nearest(w.at).map_or(String::new(), |n| {
                    format!(
                        ", whose nearest point is {:.3e} off on face {}",
                        n.distance, n.face
                    )
                })
            )));
        }
    }
    Ok(())
}

/// Step 1.
fn certified(
    model: &mut BRepModel,
    id: SolidId,
    contact: &Contact,
) -> Result<(), GeneralBooleanError> {
    let failed = model.failed_validity_flags(id);
    if failed.is_empty() {
        return Ok(());
    }
    // What failed, and the first thing the validator says of it.
    let first = validate_solid_scoped(model, id, model.tolerance(), ValidationLevel::Standard)
        .errors
        .first()
        .map_or_else(String::new, |e| format!(": {e}"));
    let notes: String = model
        .topology_notes(id)
        .iter()
        .map(|n| format!("; {n}"))
        .collect();
    let failed = format!("failed: {}{first}{notes}", failed.join(", "));
    Err(if contact.tangent {
        GeneralBooleanError::UnsupportedContact(format!(
            "a tangent contact leaves the result not a solid ({failed})"
        ))
    } else if contact.curved {
        GeneralBooleanError::UnsupportedContact(format!(
            "two curved faces' cut leaves a result that does not certify as a solid ({failed})"
        ))
    } else if contact.thin {
        GeneralBooleanError::UnsupportedContact(format!(
            "coaxial cylinders a hair apart leave a result that does not certify as a solid \
             ({failed})"
        ))
    } else {
        GeneralBooleanError::Uncertified(failed)
    })
}

/// How long the edges of `id` are together, by the chords between
/// [`EDGE_READINGS`] points of each: never more than they are.
fn edge_length(model: &BRepModel, id: SolidId) -> f64 {
    let Some(solid) = model.solids.get(id) else {
        return 0.0;
    };
    let mut edges: Vec<u32> = solid
        .shell_ids()
        .into_iter()
        .filter_map(|s| model.shells.get(s))
        .filter_map(|s| s.edges(&model.faces, &model.loops).ok())
        .flatten()
        .collect();
    edges.sort_unstable();
    edges.dedup();
    let length = |e: u32| -> Option<f64> {
        let edge = model.edges.get(e)?;
        let at: Vec<Point3> = (0..EDGE_READINGS)
            .map(|k| edge.evaluate(k as f64 / (EDGE_READINGS - 1) as f64, &model.curves))
            .collect::<Result<_, _>>()
            .ok()?;
        Some(at.windows(2).map(|w| w[0].distance(&w[1])).sum())
    };
    edges.into_iter().filter_map(length).sum()
}

/// Points of an edge its length is read from.
const EDGE_READINGS: usize = 17;

/// Steps 2 and 3.
fn measured(
    model: &mut BRepModel,
    id: SolidId,
    measure: &SewnMeasure,
) -> Result<(), GeneralBooleanError> {
    // Same unit convention as the kernel's own measure (kg/m³ → kg/mm³).
    const KG_PER_M3_TO_KG_PER_MM3: f64 = 1e-9;
    let density = model
        .solids
        .get(id)
        .map(|s| s.attributes.material.density * KG_PER_M3_TO_KG_PER_MM3)
        .ok_or(GeneralBooleanError::Missing("result solid"))?;
    let exact = integrate_solid_exact_boundary(id, model, density).map_err(|why| {
        GeneralBooleanError::Unmeasured(format!(
            "the exact boundary integral refuses the result ({why:?}); its mesh value is not \
             answered in its place"
        ))
    })?;
    let props = exact.properties.clone();
    if !matches!(props.method, MassPropertiesMethod::Analytical) {
        return Err(GeneralBooleanError::Unmeasured(
            "the exact boundary integral did not label its result exact".into(),
        ));
    }
    // Both measures are of one boundary: how far its edges may be off is in
    // both alike, and excuses no difference between them.
    let (area_own, volume_own) = exact.own_errors;
    // The curves a cut leaves lie on their surfaces to `EXACT`; a boundary
    // that far off encloses that much more or less over its area. It is all
    // there is to a lens a millionth of a millimetre deep.
    let placed = EXACT;
    let volume_allowed = AGREE * measure.share_scale.max(props.volume.abs())
        + measure.volume_bound
        + volume_own
        + placed * props.surface_area;
    let mut area_allowed =
        AGREE * measure.area.abs().max(props.surface_area.abs()) + measure.area_bound + area_own;
    let volume_gap = (props.volume - measure.volume).abs();
    let area_gap = (props.surface_area - measure.area).abs();
    if area_gap > area_allowed {
        // And the edges off by that much take that much more or less of the
        // faces along them: a lens a hair wide is mostly its edges.
        area_allowed += placed * edge_length(model, id);
    }
    if !(volume_gap <= volume_allowed && area_gap <= area_allowed) {
        return Err(GeneralBooleanError::MeasureDisagrees(format!(
            "volume {} by the boundary integral, {} by the faces' measures (gap {:.3e}, allowed \
             {:.3e}); area {} and {} (gap {:.3e}, allowed {:.3e})",
            props.volume,
            measure.volume,
            volume_gap,
            volume_allowed,
            props.surface_area,
            measure.area,
            area_gap,
            area_allowed
        )));
    }
    if !model.install_checked_mass_properties(id, props) {
        return Err(GeneralBooleanError::Unmeasured(
            "the exact boundary integral's result fails the physical checks".into(),
        ));
    }
    Ok(())
}

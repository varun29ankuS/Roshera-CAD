//! Slanted flat faces, and what a drawing must state to place them.
//!
//! A face square to the part is placed by one length, a 45° chamfer by its
//! size. Any other flat face standing on a principal view -- a draft, a ramp,
//! a bevel with unequal legs -- was placed by nothing: the sheet showed the
//! line and gave neither its angle nor where it starts.
//!
//! In the view along the slant it is a line, and a line takes two facts:
//!
//! | stated by | when |
//! |---|---|
//! | its two ends | both ends are sharp corners |
//! | its angle and one end | the angle is a round one (a tenth of a degree: it was designed as an angle), or one end only is a sharp corner |
//!
//! An angle is stated only when the number PRINTED still puts the slant's far
//! end where it is: 8.1° for 8.13° over 280 mm is 0.15 mm out. Never all
//! three: that would close a chain.
//!
//! An END is the straight edge where the slant meets another flat face, seen
//! end-on. Its position goes through the station graph
//! ([`super::station_graph`]), so only a coordinate nothing else locates is
//! dimensioned: an end on a side already placed owes the one along that side.
//! A slant that runs into a round at both ends has no corner to dimension to;
//! it is not stated here, and an imaginary corner is not made up for it: the
//! sheet reports it as missing ([`unstated_slants`]), as it does a face
//! leaning to all three axes, which no principal view shows as a line.

use crate::math::{Point3, Vector3};
use crate::primitives::curve::Line;
use crate::primitives::topology_builder::BRepModel;
use crate::readable::adjacency::{AttributedAdjacencyGraph, FaceGeometry};
use crate::readable::dimensions::{feature_dim_pid, solid_exact_box};
use crate::readable::{DatumDescriptor, DimensionRecord};
use std::collections::HashSet;

/// [`DatumDescriptor::kind`] of a slant's angle: measured from the principal
/// direction through its end. The descriptor's origin lies on that line, as
/// far before the end as the slant is long.
pub const SLANT_REFERENCE: &str = "slant_reference";

/// Persistent-id kind of a slant's angle.
const SLANT_PID_KIND: &str = "slant_angle";

/// Most a unit vector's component may be and still be square to that axis.
const SQUARE_TOL: f64 = 1e-7;

/// Most the printed angle may put the slant's far end out (mm): half the last
/// place a length prints.
pub(super) const FAR_END_TOL_MM: f64 = 0.005;

/// Most an angle in tenths of a degree may differ from a whole number of them
/// and be a designed one.
const ROUND_TENTHS_TOL: f64 = 1e-5;

/// One end of a slant: a straight edge onto another flat face.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SlantEnd {
    pub(crate) other: u32,
    /// The middle of the edge.
    pub(crate) at: [f64; 3],
}

/// A slant and the facts that place it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Slant {
    pub(crate) face: u32,
    /// The principal axis it runs along: the views along it see a line.
    pub(crate) along: usize,
    /// The ends it is placed by: two, or one with the angle.
    pub(crate) ends: Vec<SlantEnd>,
    pub(crate) angle: Option<SlantAngle>,
}

/// A slant's angle at its one stated end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SlantAngle {
    pub(crate) degrees: f64,
    /// Decimal places it must be printed with.
    pub(crate) places: usize,
    /// Unit vectors: the principal direction it is measured from, and the way
    /// the slant runs from its end.
    from: Vector3,
    runs: Vector3,
    reach: f64,
}

fn axis(k: usize) -> Vector3 {
    [Vector3::X, Vector3::Y, Vector3::Z][k]
}

/// The middle of `edge` when it is a straight one running along `w`.
pub(crate) fn end_edge(model: &BRepModel, edge: u32, w: usize) -> Option<[f64; 3]> {
    let e = model.edges.get(edge)?;
    let curve = model.curves.get(e.curve_id)?;
    curve.as_any().downcast_ref::<Line>()?;
    let a = curve.point_at(e.param_range.start).ok()?;
    let b = curve.point_at(e.param_range.end).ok()?;
    let run = (b - a).normalize().ok()?;
    let m = a + (b - a) * 0.5;
    (run.cross(&axis(w)).magnitude() <= SQUARE_TOL).then_some([m.x, m.y, m.z])
}

/// The principal axis a slanted plane runs along. `None` for a plane square
/// to the part, or leaning to all three axes: no principal view shows that
/// one as a line.
pub(crate) fn runs_along(normal: [f64; 3]) -> Option<usize> {
    if normal.iter().any(|c| c.abs() >= 1.0 - 1e-9) {
        return None;
    }
    let mut square = (0..3).filter(|&k| normal[k].abs() <= SQUARE_TOL);
    match (square.next(), square.next()) {
        (Some(w), None) => Some(w),
        _ => None,
    }
}

/// The slants of `aag` a drawing can place, ascending by face. Faces in `skip`
/// (chamfers, which state themselves) are none, and neither are the facets of
/// a freeform outline: its table of ordinates states them
/// ([`super::profile_table`]).
pub(crate) fn slants_of(
    model: &BRepModel,
    aag: &AttributedAdjacencyGraph,
    skip: &dyn Fn(u32) -> bool,
) -> Vec<Slant> {
    let faces = slanted_faces(model, aag, skip);
    if faces.is_empty() {
        return Vec::new();
    }
    let Some((part_min, _)) = solid_exact_box(model, aag.solid) else {
        return Vec::new();
    };
    faces
        .into_iter()
        .filter_map(|(face, normal)| slant(model, aag, face, normal, part_min))
        .collect()
}

/// Every slanted flat face `(face, normal)` a drawing owes a statement of,
/// ascending by face: not in `skip`, not a facet of a tabled outline.
fn slanted_faces(
    model: &BRepModel,
    aag: &AttributedAdjacencyGraph,
    skip: &dyn Fn(u32) -> bool,
) -> Vec<(u32, [f64; 3])> {
    let mut faces: Vec<(u32, [f64; 3])> = aag
        .nodes
        .iter()
        .filter(|n| !skip(n.face))
        .filter_map(|n| match n.geometry {
            FaceGeometry::Plane { normal, .. } if normal.iter().all(|c| c.abs() < 1.0 - 1e-9) => {
                Some((n.face, normal))
            }
            _ => None,
        })
        .collect();
    if !faces.is_empty() {
        if let Some(table) = super::profile_table::measure_profile(model, aag.solid) {
            let tabled: HashSet<u32> = aag
                .neighbours(table.face)
                .into_iter()
                .map(|(_, f)| f)
                .collect();
            faces.retain(|(f, _)| !tabled.contains(f));
        }
    }
    faces
}

/// A slanted flat face the sheet cannot place by itself.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct UnstatedSlant {
    pub(crate) face: u32,
    /// The principal axis it runs along; `None` when it leans to all three.
    pub(crate) along: Option<usize>,
    /// How far it leans from the nearest principal plane.
    pub(crate) degrees: f64,
    pub(crate) pid: Option<String>,
}

/// The slanted faces of `aag` that [`slants_of`] does not place.
pub(crate) fn unstated_slants(
    model: &BRepModel,
    aag: &AttributedAdjacencyGraph,
    skip: &dyn Fn(u32) -> bool,
) -> Vec<UnstatedSlant> {
    let placed: HashSet<u32> = slants_of(model, aag, skip).iter().map(|s| s.face).collect();
    slanted_faces(model, aag, skip)
        .into_iter()
        .filter(|(f, _)| !placed.contains(f))
        .map(|(face, normal)| {
            let most = normal.iter().fold(0.0_f64, |m, c| m.max(c.abs()));
            let rest = normal.iter().map(|c| c * c).sum::<f64>() - most * most;
            UnstatedSlant {
                face,
                along: runs_along(normal),
                degrees: rest.max(0.0).sqrt().atan2(most).to_degrees(),
                pid: feature_dim_pid(model, &[face], SLANT_PID_KIND),
            }
        })
        .collect()
}

fn slant(
    model: &BRepModel,
    aag: &AttributedAdjacencyGraph,
    face: u32,
    normal: [f64; 3],
    part_min: [f64; 3],
) -> Option<Slant> {
    let w = runs_along(normal)?;
    let run = Vector3::new(normal[0], normal[1], normal[2])
        .cross(&axis(w))
        .normalize()
        .ok()?;
    let along = |p: [f64; 3]| Vector3::new(p[0], p[1], p[2]).dot(&run);
    let is_flat = |f: u32| {
        matches!(
            aag.node(f).map(|n| &n.geometry),
            Some(FaceGeometry::Plane { .. })
        )
    };
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut met: Vec<(f64, SlantEnd)> = Vec::new();
    for (arc, other) in aag.neighbours(face) {
        let e = model.edges.get(arc.edge)?;
        for v in [e.start_vertex, e.end_vertex] {
            let t = along(model.vertices.get(v)?.position);
            (lo, hi) = (lo.min(t), hi.max(t));
        }
        if other == face || arc.same_surface || !is_flat(other) {
            continue;
        }
        if let Some(at) = end_edge(model, arc.edge, w) {
            met.push((along(at), SlantEnd { other, at }));
        }
    }
    met.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.other.cmp(&b.1.other)));
    let (first, last) = (met.first().copied()?, met.last().copied()?);
    let tol = model.tolerance().distance().max(1e-6);
    let reach = hi - lo;
    let corners = last.0 - first.0 > tol && first.0 - lo <= tol && hi - last.0 <= tol;

    // The end to measure from: a sharp one; on a side square to the part
    // before a ridge between two slants, whose place takes two lengths; then
    // the one designed there, whose lengths are whole hundredths (the other
    // follows from the angle and prints rounded).
    let rank = |t: f64, e: &SlantEnd| {
        let square = matches!(
            aag.node(e.other).map(|n| &n.geometry),
            Some(FaceGeometry::Plane { normal, .. }) if normal.iter().any(|c| c.abs() >= 1.0 - SQUARE_TOL)
        );
        let rounded = (0..3).filter(|&k| k != w).any(|k| {
            let hundredths = (e.at[k] - part_min[k]) * 100.0;
            (hundredths - hundredths.round()).abs() > 1e-4
        });
        (t - lo > tol && hi - t > tol, !square, rounded)
    };
    let nearer = |a: &SlantEnd, b: &SlantEnd| {
        a.at.iter()
            .zip(&b.at)
            .map(|(x, y)| x.total_cmp(y))
            .find(|o| o.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    };
    let from_last = rank(last.0, &last.1)
        .cmp(&rank(first.0, &first.1))
        .then_with(|| nearer(&last.1, &first.1))
        .is_lt();
    // The far end lies the way the slant is longer.
    let (t, end) = if from_last { last } else { first };
    let runs = if t - lo > hi - t { run * -1.0 } else { run };
    let angle = stated_angle(w, runs, reach);
    let designed = angle.is_some_and(|a| {
        let tenths = a.degrees * 10.0;
        (tenths - tenths.round()).abs() <= ROUND_TENTHS_TOL
    });
    if corners && !designed {
        return Some(Slant {
            face,
            along: w,
            ends: vec![first.1, last.1],
            angle: None,
        });
    }
    angle.map(|a| Slant {
        face,
        along: w,
        ends: vec![end],
        angle: Some(a),
    })
}

/// The angle between the way a slant runs and the principal direction nearest
/// to it, with the fewest places that still put its far end where it is.
/// `None` when two places do not.
fn stated_angle(w: usize, runs: Vector3, reach: f64) -> Option<SlantAngle> {
    let from = (0..3)
        .filter(|&k| k != w)
        .flat_map(|k| [axis(k), axis(k) * -1.0])
        .reduce(|a, b| {
            if b.dot(&runs) > a.dot(&runs) + SQUARE_TOL {
                b
            } else {
                a
            }
        })?;
    let degrees = from
        .cross(&runs)
        .magnitude()
        .atan2(from.dot(&runs))
        .to_degrees();
    let places = (1..=2).find(|&n| {
        let scale = 10f64.powi(n);
        let off = (degrees - (degrees * scale).round() / scale).abs();
        off.to_radians() * reach <= FAR_END_TOL_MM
    })? as usize;
    Some(SlantAngle {
        degrees,
        places,
        from,
        runs,
        reach,
    })
}

/// The angles the slants of `aag` are stated by.
pub(crate) fn slant_angle_records(
    model: &BRepModel,
    aag: &AttributedAdjacencyGraph,
    skip: &dyn Fn(u32) -> bool,
) -> Vec<DimensionRecord> {
    let array = |v: Vector3| [v.x, v.y, v.z];
    slants_of(model, aag, skip)
        .into_iter()
        .filter_map(|s| {
            let (a, end) = (s.angle?, s.ends.first()?);
            let corner = Point3::new(end.at[0], end.at[1], end.at[2]);
            Some(DimensionRecord {
                id: format!("sl{}", s.face),
                kind: "angle".to_string(),
                value: a.degrees,
                unit: "deg".to_string(),
                label: format!("{:.*}\u{00B0}", a.places, a.degrees),
                pid: feature_dim_pid(model, &[s.face], SLANT_PID_KIND),
                entities: vec![s.face],
                anchor: end.at,
                direction: array(a.runs),
                axis: Some(array(axis(s.along))),
                datum: Some(DatumDescriptor {
                    kind: SLANT_REFERENCE.to_string(),
                    name: format!("square to the part ({})", ["X", "Y", "Z"][nearest(a.from)]),
                    origin: array(corner - a.from * a.reach),
                }),
            })
        })
        .collect()
}

fn nearest(v: Vector3) -> usize {
    let c = [v.x.abs(), v.y.abs(), v.z.abs()];
    (0..3)
        .max_by(|&i, &j| c[i].total_cmp(&c[j]))
        .unwrap_or_default()
}

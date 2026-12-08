//! A solid's geometry fingerprint (spec §11.2 rule 4, "the kernel is
//! repeatable"): what two builds of the same recipe must agree on -- topology
//! counts, the kind of every surface, every persistent id, and the exact
//! volume, area and bounding box. Two fresh models given the same operations
//! must give equal fingerprints; any difference is a kernel defect.
//!
//! The part graph reads it to tell whether the model changed under a
//! completed node.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::math::Tolerance;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;

/// What a solid is, as two builds of it must agree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolidFingerprint {
    pub faces: usize,
    pub edges: usize,
    pub vertices: usize,
    /// How many faces carry each kind of surface (`Plane`, `Cylinder`, ...).
    pub surface_kinds: BTreeMap<String, usize>,
    /// Exact volume (NaN when the kernel could not measure it: it then
    /// equals nothing, so a fingerprint without one never passes as equal).
    pub volume: f64,
    /// Exact surface area (NaN when not measurable, as `volume`).
    pub area: f64,
    /// World bounding box: min x, y, z, then max x, y, z (NaN when unknown).
    pub bbox: [f64; 6],
    /// Every persistent id of the solid, its faces, edges and vertices, as
    /// `solid:<hex>`, `face:<hex>`, `edge:<hex>`, `vertex:<hex>`.
    pub persistent_ids: BTreeSet<String>,
}

fn pid_text(kind: &str, pid: crate::primitives::persistent_id::PersistentId) -> String {
    format!("{kind}:{:032x}", pid.0)
}

/// Fingerprint `solid` of `model`. Takes the model mutably because the exact
/// volume and area install the solid's mass-properties cache (the geometry
/// itself is not changed). An unknown solid gives an empty fingerprint with
/// NaN measures, which equals no other.
pub fn solid_fingerprint(model: &mut BRepModel, solid: SolidId) -> SolidFingerprint {
    let volume = model.calculate_solid_volume(solid).unwrap_or(f64::NAN);
    let area = model
        .calculate_solid_surface_area(solid)
        .unwrap_or(f64::NAN);
    let model: &BRepModel = model;
    let bbox = model
        .solid_world_bbox(solid)
        .map(|b| [b.min.x, b.min.y, b.min.z, b.max.x, b.max.y, b.max.z])
        .unwrap_or([f64::NAN; 6]);
    let tally = model
        .solids
        .get(solid)
        .map(|s| crate::primitives::validation::euler_tally(model, s))
        .unwrap_or_default();

    let mut surface_kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut persistent_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(pid) = model.solid_pid(solid) {
        persistent_ids.insert(pid_text("solid", pid));
    }
    let mut edges = BTreeSet::new();
    for face_id in crate::gdt::drf::solid_face_ids(model, solid) {
        let Some(face) = model.faces.get(face_id) else {
            continue;
        };
        if let Some(surface) = model.surfaces.get(face.surface_id) {
            *surface_kinds
                .entry(format!("{:?}", surface.surface_type()))
                .or_default() += 1;
        }
        if let Some(pid) = model.face_pid(face_id) {
            persistent_ids.insert(pid_text("face", pid));
        }
        for loop_id in face.all_loops() {
            if let Some(l) = model.loops.get(loop_id) {
                edges.extend(l.edges.iter().copied());
            }
        }
    }
    let mut vertices = BTreeSet::new();
    for edge_id in edges {
        if let Some(pid) = model.edge_pid(edge_id) {
            persistent_ids.insert(pid_text("edge", pid));
        }
        if let Some(edge) = model.edges.get(edge_id) {
            vertices.insert(edge.start_vertex);
            vertices.insert(edge.end_vertex);
        }
    }
    for vertex_id in vertices {
        if let Some(pid) = model.vertex_pids.get(&vertex_id) {
            persistent_ids.insert(pid_text("vertex", *pid));
        }
    }

    SolidFingerprint {
        faces: tally.faces,
        edges: tally.edges,
        vertices: tally.vertices,
        surface_kinds,
        volume,
        area,
        bbox,
        persistent_ids,
    }
}

/// A number as a person reads it in a difference: up to six decimals, no
/// trailing zeros.
fn number(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0');
    s.strip_suffix('.').unwrap_or(s).to_string()
}

/// Names of the bounding-box coordinates, in [`SolidFingerprint::bbox`] order.
const BBOX_NAMES: [&str; 6] = [
    "bounding box min x",
    "bounding box min y",
    "bounding box min z",
    "bounding box max x",
    "bounding box max y",
    "bounding box max z",
];

/// Whether `a` and `b` agree to within `allowed` (both must be finite: a
/// measure the kernel could not take agrees with nothing).
fn agrees(a: f64, b: f64, allowed: f64) -> bool {
    a.is_finite() && b.is_finite() && (a - b).abs() <= allowed
}

/// `Ok` when `a` and `b` are the same geometry: counts, surface kinds and
/// persistent ids exactly equal; the bounding box to `tol.distance()`; the
/// volume and area to `tol.distance()` relative to their size (never below
/// the absolute `tol.distance()`). Otherwise every difference, in words
/// ("faces 11 → 12").
pub fn same_geometry(
    a: &SolidFingerprint,
    b: &SolidFingerprint,
    tol: &Tolerance,
) -> Result<(), Vec<String>> {
    let mut out = Vec::new();
    for (what, x, y) in [
        ("faces", a.faces, b.faces),
        ("edges", a.edges, b.edges),
        ("vertices", a.vertices, b.vertices),
    ] {
        if x != y {
            out.push(format!("{what} {x} → {y}"));
        }
    }
    let kinds: BTreeSet<&String> = a
        .surface_kinds
        .keys()
        .chain(b.surface_kinds.keys())
        .collect();
    for kind in kinds {
        let x = a.surface_kinds.get(kind).copied().unwrap_or(0);
        let y = b.surface_kinds.get(kind).copied().unwrap_or(0);
        if x != y {
            out.push(format!("{kind} faces {x} → {y}"));
        }
    }
    for (what, x, y) in [("volume", a.volume, b.volume), ("area", a.area, b.area)] {
        let allowed = tol.distance() * x.abs().max(y.abs()).max(1.0);
        if !agrees(x, y, allowed) {
            out.push(format!("{what} {} → {}", number(x), number(y)));
        }
    }
    for (i, name) in BBOX_NAMES.iter().enumerate() {
        if !agrees(a.bbox[i], b.bbox[i], tol.distance()) {
            out.push(format!(
                "{name} {} → {}",
                number(a.bbox[i]),
                number(b.bbox[i])
            ));
        }
    }
    let only_a = a.persistent_ids.difference(&b.persistent_ids).count();
    let only_b = b.persistent_ids.difference(&a.persistent_ids).count();
    if only_a + only_b > 0 {
        out.push(format!(
            "persistent ids differ: {only_a} only in the first, {only_b} only in the second"
        ));
    }
    if out.is_empty() {
        Ok(())
    } else {
        Err(out)
    }
}

//! What the kernel measures of a part for the rulebook ([`PartFacts`]): its
//! faces (kind, area, normal or axis, centroid, box, blend), which of them an
//! outside look reaches and from where, its turned axis and shape, and its
//! datums. Computed once per part and cached by the caller on the part's
//! face-PID set (`topology_digest`): a sheet edit never recomputes them.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::facts::{DfmReading, FaceFact, PartFacts};
use crate::dfm::PackParams;
use crate::drawing::arcs::cylinder_walls_of;
use crate::drawing::station_graph::{blend_by_shape, part_turned_axis_with, triangle_area};
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::readable::adjacency::{attributed_adjacency_graph, FaceGeometry};
use crate::render::dimensioned::{visible_per_direction, Shown};
use crate::tessellation::{tessellate_solid, TessellationParams};

pub use crate::render::dimensioned::{faces_cut_by_plane, faces_visible_from};

const S: f64 = 0.577_350_269_189_625_8;

/// The outside looks a part's facts are read from (camera to scene, unit):
/// the six axis directions and the eight cube diagonals.
pub const OUTSIDE_DIRS: [[f64; 3]; 14] = [
    [1.0, 0.0, 0.0],
    [-1.0, 0.0, 0.0],
    [0.0, 1.0, 0.0],
    [0.0, -1.0, 0.0],
    [0.0, 0.0, 1.0],
    [0.0, 0.0, -1.0],
    [S, S, S],
    [S, S, -S],
    [S, -S, S],
    [S, -S, -S],
    [-S, S, S],
    [-S, S, -S],
    [-S, -S, S],
    [-S, -S, -S],
];

/// The raster size, px, the outside looks are read at.
pub const LOOK_PX: u32 = 256;

/// The key evidence uses for a face: its PID (hex) or `f<id>`.
pub fn face_key(model: &BRepModel, face: u32) -> String {
    model
        .face_pid(face)
        .map(|p| format!("{:032x}", p.0))
        .unwrap_or_else(|| format!("f{face}"))
}

/// The datums of `solid`, read from the model NOW: label -> the key of the
/// face it is on (`None` when that face is gone), from the part's datum
/// reference frame -- what the `gdt_datum` route designates and lists, and
/// what the sheet's datum symbols are built from. Cheap (no tessellation):
/// a caller holding cached part facts reads these afresh, since designating
/// a datum changes no face and so no cache key.
pub fn part_datums(model: &BRepModel, solid: SolidId) -> Vec<(String, Option<String>)> {
    let mut datums: Vec<(String, Option<String>)> = model
        .drf
        .get(&solid)
        .map(|frame| {
            frame
                .datums
                .iter()
                .map(|d| {
                    let face = model.face_by_pid(d.feature);
                    (d.label.clone(), face.map(|f| face_key(model, f)))
                })
                .collect()
        })
        .unwrap_or_default();
    datums.sort();
    datums
}

/// The digest of `solid`'s face keys (`PartFacts::topology_digest`), read
/// without tessellating: what a cache of part facts is keyed on. `None` when
/// the solid is absent.
pub fn topology_digest(model: &BRepModel, solid: SolidId) -> Option<String> {
    model.solids.get(solid)?;
    let keys: BTreeSet<String> = crate::gdt::drf::solid_face_ids(model, solid)
        .into_iter()
        .map(|f| face_key(model, f))
        .collect();
    Some(digest_of(&keys))
}

fn kind_of(g: &FaceGeometry) -> String {
    match g {
        FaceGeometry::Plane { .. } => "plane".to_string(),
        FaceGeometry::Cylinder { .. } => "cylinder".to_string(),
        FaceGeometry::Cone { .. } => "cone".to_string(),
        FaceGeometry::Sphere { .. } => "sphere".to_string(),
        FaceGeometry::Torus { .. } => "torus".to_string(),
        FaceGeometry::Other { type_name } => type_name.to_lowercase(),
    }
}

/// FNV-1a over the sorted face keys.
fn digest_of(keys: &BTreeSet<String>) -> String {
    let joined: Vec<&str> = keys.iter().map(String::as_str).collect();
    super::fnv1a64_hex(joined.join(",").as_bytes())
}

/// The facts of `solid`: one tessellation, one adjacency graph and fourteen
/// 256 px `FaceIds` looks ([`OUTSIDE_DIRS`]). `None` when the solid is absent
/// or tessellates empty. `dfm` is `None`: no process is decided here.
pub fn part_facts(model: &BRepModel, solid: SolidId) -> Option<PartFacts> {
    let mesh = tessellate_solid(
        model.solids.get(solid)?,
        model,
        &TessellationParams::default(),
    );
    if mesh.triangles.is_empty() {
        return None;
    }
    let points: Vec<[f64; 3]> = mesh
        .vertices
        .iter()
        .map(|v| [v.position.x, v.position.y, v.position.z])
        .collect();

    // Per face: area, area-weighted centroid, box.
    let mut area: HashMap<u32, f64> = HashMap::new();
    let mut moment: HashMap<u32, [f64; 3]> = HashMap::new();
    let mut bbox: HashMap<u32, [[f64; 3]; 2]> = HashMap::new();
    for (ti, t) in mesh.triangles.iter().enumerate() {
        let (Some(&f), Some(&a), Some(&b), Some(&c)) = (
            mesh.face_map.get(ti),
            points.get(t[0] as usize),
            points.get(t[1] as usize),
            points.get(t[2] as usize),
        ) else {
            continue;
        };
        let w = triangle_area(a, b, c);
        *area.entry(f).or_insert(0.0) += w;
        let m = moment.entry(f).or_insert([0.0; 3]);
        for k in 0..3 {
            m[k] += w * (a[k] + b[k] + c[k]) / 3.0;
        }
        let bx = bbox
            .entry(f)
            .or_insert([[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]]);
        for p in [a, b, c] {
            for k in 0..3 {
                bx[0][k] = bx[0][k].min(p[k]);
                bx[1][k] = bx[1][k].max(p[k]);
            }
        }
    }

    let aag = attributed_adjacency_graph(model, solid);
    let mut coverage: HashMap<u32, f64> = HashMap::new();
    for wall in cylinder_walls_of(model, &aag) {
        for f in &wall.faces {
            coverage.insert(*f, wall.coverage);
        }
    }

    let mut faces: Vec<FaceFact> = Vec::with_capacity(aag.nodes.len());
    for node in &aag.nodes {
        let f = node.face;
        let a = area.get(&f).copied().unwrap_or(0.0);
        let centroid = match moment.get(&f) {
            Some(m) if a > 0.0 => [m[0] / a, m[1] / a, m[2] / a],
            _ => [0.0; 3],
        };
        let (normal, axis, radius) = match &node.geometry {
            FaceGeometry::Plane { normal, .. } => (Some(*normal), None, None),
            FaceGeometry::Cylinder {
                origin,
                axis,
                radius,
            } => (None, Some((*origin, *axis)), Some(*radius)),
            FaceGeometry::Cone { apex, axis, .. } => (None, Some((*apex, *axis)), None),
            _ => (None, None, None),
        };
        let covers = coverage.get(&f).copied().unwrap_or(std::f64::consts::TAU);
        faces.push(FaceFact {
            id: f,
            pid: model.face_pid(f).map(|p| format!("{:032x}", p.0)),
            kind: kind_of(&node.geometry),
            area: a,
            normal,
            axis,
            radius,
            centroid,
            bbox: bbox.get(&f).copied().unwrap_or([centroid, centroid]),
            blend: blend_by_shape(&node.geometry, covers),
        });
    }
    faces.sort_by_key(|f| f.id);
    let key_of: BTreeMap<u32, String> = faces.iter().map(|f| (f.id, f.key())).collect();

    let (_, per_dir) = visible_per_direction(&mesh, &OUTSIDE_DIRS, LOOK_PX, Shown::AdjacentPixels)?;
    let mut outside_visible: BTreeSet<String> = BTreeSet::new();
    let mut visible_from: Vec<([f64; 3], BTreeSet<String>)> = Vec::new();
    for (dir, seen) in OUTSIDE_DIRS.iter().zip(per_dir) {
        let keys: BTreeSet<String> = seen.iter().filter_map(|f| key_of.get(f).cloned()).collect();
        outside_visible.extend(keys.iter().cloned());
        visible_from.push((*dir, keys));
    }

    let turned_axis = part_turned_axis_with(model, &aag, &area, &points);
    let turned_ld = turned_axis.and_then(|(o, d)| {
        let tol = model.tolerance().distance().max(1e-6);
        let r = faces
            .iter()
            .filter(|f| f.kind == "cylinder")
            .filter_map(|f| {
                let (fo, fd) = f.axis?;
                let dot = fd[0] * d[0] + fd[1] * d[1] + fd[2] * d[2];
                let w = [fo[0] - o[0], fo[1] - o[1], fo[2] - o[2]];
                let s = w[0] * d[0] + w[1] * d[1] + w[2] * d[2];
                let off = [w[0] - s * d[0], w[1] - s * d[1], w[2] - s * d[2]];
                let dist = (off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt();
                (dot.abs() >= (1e-6_f64).cos() && dist <= tol).then_some(f.radius?)
            })
            .fold(0.0_f64, f64::max);
        if r <= 0.0 {
            return None;
        }
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for p in &points {
            let s = (p[0] - o[0]) * d[0] + (p[1] - o[1]) * d[1] + (p[2] - o[2]) * d[2];
            lo = lo.min(s);
            hi = hi.max(s);
        }
        (hi > lo).then(|| (hi - lo) / (2.0 * r))
    });

    let keys: BTreeSet<String> = key_of.values().cloned().collect();
    let datums = part_datums(model, solid);

    Some(PartFacts {
        solid,
        faces,
        outside_visible,
        visible_from,
        turned_axis,
        turned_ld,
        topology_digest: topology_digest(model, solid).unwrap_or_else(|| digest_of(&keys)),
        datums,
        dfm: None,
    })
}

/// [`part_facts`] with the DFM pack of `process` read too: `process` is a
/// pack tag (`"cnc_3_axis"`, `"cnc_turning"`, `"sheet_metal"`, `"casting"`,
/// `"fdm"`, `"injection_molding"`), run with the pack's default parameters.
/// A tag that names no pack, a pack with no default parameters (FDM and
/// injection moulding need a nozzle or a pull direction the part does not
/// give), or a pack that refuses the solid gives `DfmReading::Unverifiable`
/// with the reason -- never an empty reading. `None` gives `dfm: None`.
pub fn part_facts_with_process(
    model: &BRepModel,
    solid: SolidId,
    process: Option<&str>,
) -> Option<PartFacts> {
    let mut facts = part_facts(model, solid)?;
    facts.dfm = process.map(|tag| dfm_reading(model, solid, tag));
    Some(facts)
}

/// The DFM pack `tag` on `solid`, with its default parameters.
pub(crate) fn dfm_reading(model: &BRepModel, solid: SolidId, tag: &str) -> DfmReading {
    let params: PackParams = match serde_json::from_value(serde_json::json!({ "pack": tag })) {
        Ok(p) => p,
        Err(e) => {
            return DfmReading::Unverifiable(format!(
                "no {tag} checks run with default parameters ({e})"
            ))
        }
    };
    match crate::dfm::analyze(model, solid, params) {
        Ok(report) => DfmReading::Verdicts(report.verdicts().to_vec()),
        Err(e) => DfmReading::Unverifiable(e.to_string()),
    }
}

/// The look that shows most of `unseen` (face ids): the direction FROM the
/// part TO the camera (what an azimuth and elevation name; the camera looks
/// along its negation) among [`OUTSIDE_DIRS`], and how many of `unseen` it
/// shows. Ties go to the earlier direction. `None` when the solid is absent,
/// tessellates empty, or no outside look shows any of them.
// gate: allow-ungated because production chooses the next look from the
// cached `PartFacts::visible_from` (the `unseen_faces` check: no model, no
// render on a sheet edit); this is the same choice made from the model, the
// plan's named interface, which the reading tests drive.
pub fn best_direction(
    model: &BRepModel,
    solid: SolidId,
    unseen: &BTreeSet<u32>,
) -> Option<([f64; 3], usize)> {
    let mesh = tessellate_solid(
        model.solids.get(solid)?,
        model,
        &TessellationParams::default(),
    );
    let (_, per_dir) = visible_per_direction(&mesh, &OUTSIDE_DIRS, LOOK_PX, Shown::AdjacentPixels)?;
    let mut best: Option<([f64; 3], usize)> = None;
    for (dir, seen) in OUTSIDE_DIRS.iter().zip(per_dir) {
        let n = seen.iter().filter(|f| unseen.contains(f)).count();
        if n > 0 && best.is_none_or(|(_, m)| n > m) {
            best = Some(([-dir[0], -dir[1], -dir[2]], n));
        }
    }
    best
}

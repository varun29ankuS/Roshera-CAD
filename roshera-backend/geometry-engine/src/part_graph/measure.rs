//! Independent measurement of a target node (spec §4.4, D3, §11.2 rule 5):
//! find the node's geometry where the target places it, and measure every
//! acceptance check from the EXACT B-Rep -- a cylinder face's radius, an
//! axis's distance from a datum plane, the solid's extents -- never from the
//! parameters of the operation that made it.
//!
//! | Kind | Found by | Checks |
//! |---|---|---|
//! | Body | the whole solid | each required size against the solid's extent |
//! | Hole (simple) | the recognised hole stack at the target position | diameter, each placement, through or depth |
//! | Boss | the recognised cylindrical boss at the target position | diameter, height, each placement |
//! | Fillet | the recognised blend faces the edge selector takes | radius (the worst face) |
//!
//! Every other kind is [`NodeMeasurement::NotMeasurable`], never a tick.
//! Candidates are ordered by a fixed key (distance to the target position,
//! then the wall face's persistent id); two inside the window are
//! [`NodeMeasurement::Ambiguous`], never "the first found".

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::target::{
    required_parameters, BodyForm, CheckResult, EdgeSelector, FaceRole, FeatureKind, HoleForm,
    PatternLayout, PlacementAxis, PlacementDim, Reference, Relation, Size, TargetNode,
};
use crate::drawing::hole_features::recognize_hole_stacks;
use crate::gdt::drf::{resolve_datum, DatumResolution};
use crate::gdt::model::DatumKind;
use crate::primitives::feature_recognition::{recognize_features, RecognizedFeature};
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Cylinder, Torus};
use crate::primitives::topology_builder::BRepModel;

/// Where a feature is looked for: within the larger of this many millimetres
/// and [`WINDOW_PER_DIAMETER`] of its diameter from the target position.
const MIN_WINDOW_MM: f64 = 1e-3;
/// The search window, as a fraction of the target diameter.
const WINDOW_PER_DIAMETER: f64 = 0.1;
/// A feature's axis is parallel to its face's normal within this angle.
const AXIS_PARALLEL_DEG: f64 = 1.0;
/// Two directions are the same axis of the part frame within this cosine.
const SAME_DIRECTION_COS: f64 = 0.999_999;

/// A datum's geometry: a plane (a point and its outward normal) or an axis
/// (a point and its direction).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DatumGeometry {
    Plane { point: [f64; 3], normal: [f64; 3] },
    Axis { point: [f64; 3], dir: [f64; 3] },
}

/// What placements are measured from: each datum label's geometry. The part
/// frame is the world frame.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MeasureFrame {
    pub datums: BTreeMap<String, DatumGeometry>,
}

impl MeasureFrame {
    /// The frame of `solid` as its own GD&T datum frame designates it: each
    /// of `labels` resolved through the face it is designated on, read from
    /// that face's live surface. Returns the frame and the labels that are not
    /// designated on the part (or whose face is gone), in label order.
    pub fn of_solid<'a>(
        model: &BRepModel,
        solid: SolidId,
        labels: impl IntoIterator<Item = &'a str>,
    ) -> (MeasureFrame, Vec<String>) {
        let mut frame = MeasureFrame::default();
        let mut missing = Vec::new();
        let mut wanted: Vec<&str> = labels.into_iter().collect();
        wanted.sort_unstable();
        wanted.dedup();
        for label in wanted {
            let datum = model.drf.get(&solid).and_then(|f| f.datum_by_label(label));
            let geometry = datum.and_then(|d| match resolve_datum(model, solid, d) {
                DatumResolution::Live { origin, direction } => {
                    let p = [origin.x, origin.y, origin.z];
                    let v = [direction.x, direction.y, direction.z];
                    match d.kind {
                        DatumKind::Plane => Some(DatumGeometry::Plane {
                            point: p,
                            normal: v,
                        }),
                        DatumKind::Axis => Some(DatumGeometry::Axis { point: p, dir: v }),
                        DatumKind::Point => None,
                    }
                }
                DatumResolution::Dangling => None,
            });
            match geometry {
                Some(g) => {
                    frame.datums.insert(label.to_string(), g);
                }
                None => missing.push(label.to_string()),
            }
        }
        (frame, missing)
    }
}

/// What measuring a node found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NodeMeasurement {
    /// The node's geometry, and every check measured on it.
    Found { checks: Vec<CheckResult> },
    /// Nothing is where the target places the node.
    NotFound,
    /// More than one candidate sits where the target places the node; which
    /// one is the node is not decided by order.
    Ambiguous { reason: String },
    /// This node cannot be measured (yet), with the reason.
    NotMeasurable { reason: String },
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

fn unit(a: [f64; 3]) -> Option<[f64; 3]> {
    let n = norm(a);
    (n > 0.0 && n.is_finite()).then(|| [a[0] / n, a[1] / n, a[2] / n])
}

/// The check of a measured `value` against `size`: within when it lies in
/// the size's limits.
fn check(name: &str, size: &Size, measured: Option<f64>, how: &str) -> CheckResult {
    let band = size.tol.limit_range();
    let within = match (measured, band) {
        (Some(v), Some((lower, upper))) => v.is_finite() && lower <= v && v <= upper,
        _ => false,
    };
    CheckResult {
        check: name.to_string(),
        nominal: size.tol.nominal,
        measured,
        within,
        how: how.to_string(),
        lower: band.map(|(lower, _)| lower),
        upper: band.map(|(_, upper)| upper),
    }
}

fn kind_word(kind: &FeatureKind) -> &'static str {
    match kind {
        FeatureKind::Body { .. } => "body",
        FeatureKind::Hole { .. } => "hole",
        FeatureKind::Boss => "boss",
        FeatureKind::Fillet => "fillet",
        FeatureKind::Chamfer => "chamfer",
        FeatureKind::Pocket => "pocket",
        FeatureKind::Slot => "slot",
        FeatureKind::Rib => "rib",
        FeatureKind::Cut => "cut",
        FeatureKind::Shell => "shell",
        FeatureKind::Thread => "thread",
        FeatureKind::Pattern { .. } => "pattern",
        FeatureKind::Freeform { .. } => "freeform feature",
    }
}

fn axis_name(axis: &PlacementAxis) -> String {
    match axis {
        PlacementAxis::X => "X".to_string(),
        PlacementAxis::Y => "Y".to_string(),
        PlacementAxis::Z => "Z".to_string(),
        PlacementAxis::Radius => "radius".to_string(),
        PlacementAxis::Angle => "angle".to_string(),
        PlacementAxis::Along(what) => what.clone(),
    }
}

fn reference_name(r: &Reference) -> String {
    match r {
        Reference::Frame => "the part frame".to_string(),
        Reference::Datum(label) => label.clone(),
        Reference::NodeFace { node, .. } => format!("{node}"),
    }
}

/// The name a placement check carries: `position X from A`.
fn placement_check_name(dim: &PlacementDim) -> String {
    format!(
        "position {} from {}",
        axis_name(&dim.axis),
        reference_name(&dim.reference)
    )
}

/// The world direction of a part-frame axis.
fn frame_axis(axis: &PlacementAxis) -> Option<[f64; 3]> {
    match axis {
        PlacementAxis::X => Some([1.0, 0.0, 0.0]),
        PlacementAxis::Y => Some([0.0, 1.0, 0.0]),
        PlacementAxis::Z => Some([0.0, 0.0, 1.0]),
        PlacementAxis::Radius | PlacementAxis::Angle | PlacementAxis::Along(_) => None,
    }
}

/// How a placement dimension is measured on a point of the feature's axis:
/// along the normal of a reference plane, or why it cannot be.
enum Gauge {
    /// Along this plane's unit normal from its point. `signed`: from the
    /// part frame a placement is a coordinate (spec §4.2), so -15 and +15
    /// are different places; from a datum face it is a distance, and a
    /// feature never sits on the far side of its datum face (outside the
    /// part), so the distance is unsigned.
    Plane {
        point: [f64; 3],
        normal: [f64; 3],
        signed: bool,
    },
}

fn gauge(dim: &PlacementDim, frame: &MeasureFrame) -> Result<Gauge, String> {
    match &dim.reference {
        Reference::Frame => {
            let normal = frame_axis(&dim.axis).ok_or_else(|| {
                format!(
                    "a {} placement from the part frame is measured from S3",
                    axis_name(&dim.axis)
                )
            })?;
            Ok(Gauge::Plane {
                point: [0.0; 3],
                normal,
                signed: true,
            })
        }
        Reference::Datum(label) => match frame.datums.get(label) {
            Some(DatumGeometry::Plane { point, normal }) => {
                let normal =
                    unit(*normal).ok_or_else(|| format!("datum {label} has no direction"))?;
                if let Some(a) = frame_axis(&dim.axis) {
                    if dot(a, normal).abs() < SAME_DIRECTION_COS {
                        return Err(format!(
                            "datum {label} is not square to {}: the distance along {} from it \
                             is not a plane distance",
                            axis_name(&dim.axis),
                            axis_name(&dim.axis)
                        ));
                    }
                }
                Ok(Gauge::Plane {
                    point: *point,
                    normal,
                    signed: false,
                })
            }
            Some(DatumGeometry::Axis { .. }) => Err(format!(
                "a placement from datum axis {label} is measured from S3"
            )),
            None => Err(format!("datum {label} is not designated on the part yet")),
        },
        Reference::NodeFace { node, .. } => Err(format!(
            "a placement from the face of {node} is measured from S3"
        )),
    }
}

fn measure_gauge(g: &Gauge, p: [f64; 3]) -> f64 {
    match g {
        Gauge::Plane {
            point,
            normal,
            signed,
        } => {
            let along = dot(sub(p, *point), *normal);
            if *signed {
                along
            } else {
                along.abs()
            }
        }
    }
}

/// The face a positioned node sits on, as a direction of the part frame
/// (S2: a body's top or bottom, a feature square to the frame's Z).
fn face_normal(node: &TargetNode) -> Result<[f64; 3], String> {
    let role = node.relations.iter().find_map(|r| match r {
        Relation::OnFace { role, .. } => Some(*role),
        _ => None,
    });
    match role {
        Some(FaceRole::Top) | Some(FaceRole::Floor) | Some(FaceRole::Rim) => Ok([0.0, 0.0, 1.0]),
        Some(FaceRole::Bottom) => Ok([0.0, 0.0, -1.0]),
        Some(other) => Err(format!(
            "a feature on a {other:?} face is measured from S3 (S2 reads tops and bottoms)"
        )),
        None => Err("the target does not say which face it sits on".to_string()),
    }
}

/// One candidate for a positioned node: an axis (point, unit direction),
/// its key for ordering, and the deviations of its placements.
struct Candidate<T> {
    deviation: f64,
    key: u128,
    measured: Vec<f64>,
    item: T,
}

/// Locate a positioned node among `items` (each with an axis point, a unit
/// axis direction and an ordering key): the candidates whose axis is
/// parallel to the node's face normal and lies within the window of the
/// target position. Errors name why the node cannot be located.
fn locate<T>(
    node: &TargetNode,
    frame: &MeasureFrame,
    items: Vec<(T, [f64; 3], [f64; 3], u128)>,
    diameter: f64,
) -> Result<Vec<Candidate<T>>, String> {
    let normal = face_normal(node)?;
    let gauges: Vec<Gauge> = node
        .placement
        .iter()
        .map(|d| gauge(d, frame))
        .collect::<Result<_, _>>()?;
    let window = MIN_WINDOW_MM.max(WINDOW_PER_DIAMETER * diameter);
    let parallel_cos = AXIS_PARALLEL_DEG.to_radians().cos();
    let mut out: Vec<Candidate<T>> = Vec::new();
    for (item, point, dir, key) in items {
        if dot(dir, normal).abs() < parallel_cos {
            continue;
        }
        let measured: Vec<f64> = gauges.iter().map(|g| measure_gauge(g, point)).collect();
        let deviation = node
            .placement
            .iter()
            .zip(&measured)
            .map(|(d, m)| (m - d.value.tol.nominal).powi(2))
            .sum::<f64>()
            .sqrt();
        if deviation <= window {
            out.push(Candidate {
                deviation,
                key,
                measured,
                item,
            });
        }
    }
    out.sort_by(|a, b| {
        a.deviation
            .partial_cmp(&b.deviation)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.key.cmp(&b.key))
    });
    Ok(out)
}

fn the_size<'a>(node: &'a TargetNode, name: &str) -> Result<&'a Size, String> {
    node.parameters
        .get(name)
        .ok_or_else(|| format!("the target gives no {name}"))
}

/// Measure `node` on `solid` of `model` (see the module documentation).
pub fn measure_node(
    model: &BRepModel,
    solid: SolidId,
    node: &TargetNode,
    frame: &MeasureFrame,
) -> NodeMeasurement {
    let result = match &node.kind {
        FeatureKind::Body { form } => measure_body(model, solid, node, *form),
        FeatureKind::Hole {
            form: HoleForm::Simple,
            through,
        } => measure_hole(model, solid, node, *through, frame),
        FeatureKind::Boss => measure_boss(model, solid, node, frame),
        FeatureKind::Fillet => measure_fillet(model, solid, node),
        other => Err(format!(
            "no measurement for a {} until S4/S5",
            match other {
                FeatureKind::Hole { .. } => "counterbored, countersunk or tapped hole",
                k => kind_word(k),
            }
        )),
    };
    result.unwrap_or_else(|reason| NodeMeasurement::NotMeasurable { reason })
}

fn placement_checks(node: &TargetNode, measured: &[f64], how: &str) -> Vec<CheckResult> {
    node.placement
        .iter()
        .zip(measured)
        .map(|(d, m)| check(&placement_check_name(d), &d.value, Some(*m), how))
        .collect()
}

fn measure_body(
    model: &BRepModel,
    solid: SolidId,
    node: &TargetNode,
    form: BodyForm,
) -> Result<NodeMeasurement, String> {
    let Some(bbox) = model.solid_world_bbox(solid) else {
        return Ok(NodeMeasurement::NotFound);
    };
    let extent = [
        bbox.max.x - bbox.min.x,
        bbox.max.y - bbox.min.y,
        bbox.max.z - bbox.min.z,
    ];
    let how = "the solid's extent along the part frame's axis";
    let mut checks = Vec::new();
    for name in required_parameters(&node.kind) {
        let size = the_size(node, name)?;
        let measured = match (form, *name) {
            (BodyForm::Prismatic, "length") => extent[0],
            (BodyForm::Prismatic, "width") => extent[1],
            (BodyForm::Prismatic | BodyForm::ProfileExtruded, "height")
            | (BodyForm::ProfileExtruded | BodyForm::Turned, "length") => extent[2],
            (BodyForm::Turned, "diameter") => extent[0].max(extent[1]),
            (_, other) => {
                return Err(format!("a body's {other} is measured from S3"));
            }
        };
        checks.push(check(name, size, Some(measured), how));
    }
    Ok(NodeMeasurement::Found { checks })
}

/// The exact radius of the cylinder wall `face`, or `None` for another
/// surface.
fn wall_radius(model: &BRepModel, face: u32) -> Option<f64> {
    let f = model.faces.get(face)?;
    let s = model.surfaces.get(f.surface_id)?;
    s.as_any().downcast_ref::<Cylinder>().map(|c| c.radius)
}

fn face_key(model: &BRepModel, face: u32) -> u128 {
    model.face_pid(face).map(|p| p.0).unwrap_or(u128::MAX)
}

fn measure_hole(
    model: &BRepModel,
    solid: SolidId,
    node: &TargetNode,
    through: bool,
    frame: &MeasureFrame,
) -> Result<NodeMeasurement, String> {
    let diameter = the_size(node, "diameter")?;
    let stacks: Vec<_> = recognize_hole_stacks(model, solid)
        .into_iter()
        .filter(|s| s.counterbore.is_none() && s.countersink.is_none())
        .map(|s| {
            let key = s
                .drill_faces
                .iter()
                .map(|f| face_key(model, *f))
                .min()
                .unwrap_or(u128::MAX);
            let (point, axis) = (s.entry_point, s.axis);
            (s, point, axis, key)
        })
        .collect();
    let found = locate(node, frame, stacks, diameter.tol.nominal)?;
    let stack = match found.as_slice() {
        [] => return Ok(NodeMeasurement::NotFound),
        [one] => one,
        many => {
            return Ok(NodeMeasurement::Ambiguous {
                reason: format!("{} holes sit where the target places it", many.len()),
            })
        }
    };
    let s = &stack.item;
    let radius = s
        .drill_faces
        .iter()
        .filter_map(|f| wall_radius(model, *f))
        .next();
    let mut checks = vec![check(
        "diameter",
        diameter,
        radius.map(|r| 2.0 * r),
        "the drilled wall's exact cylinder radius, doubled",
    )];
    checks.extend(placement_checks(
        node,
        &stack.measured,
        "the hole axis's distance from the reference plane",
    ));
    if through {
        // A yes/no check: 1 when the drilled wall opens onto an exit face.
        checks.push(CheckResult {
            check: "through".to_string(),
            nominal: 1.0,
            measured: Some(if s.through { 1.0 } else { 0.0 }),
            within: s.through,
            how: "the drilled wall opens onto an exit face (1) or ends in a floor (0)".to_string(),
            lower: Some(1.0),
            upper: Some(1.0),
        });
    } else {
        let depth = the_size(node, "depth")?;
        checks.push(check(
            "depth",
            depth,
            if s.through { None } else { s.depth },
            "the full-diameter depth from the entry face",
        ));
    }
    Ok(NodeMeasurement::Found { checks })
}

fn measure_boss(
    model: &BRepModel,
    solid: SolidId,
    node: &TargetNode,
    frame: &MeasureFrame,
) -> Result<NodeMeasurement, String> {
    let diameter = the_size(node, "diameter")?;
    let height = the_size(node, "height")?;
    let bosses: Vec<_> = recognize_features(solid, model)
        .into_iter()
        .filter_map(|f| match f {
            RecognizedFeature::CylindricalBoss {
                height, face_id, ..
            } => {
                let face = model.faces.get(face_id)?;
                let surface = model.surfaces.get(face.surface_id)?;
                let c = surface.as_any().downcast_ref::<Cylinder>()?;
                let point = [c.origin.x, c.origin.y, c.origin.z];
                let dir = unit([c.axis.x, c.axis.y, c.axis.z])?;
                Some(((c.radius, height), point, dir, face_key(model, face_id)))
            }
            _ => None,
        })
        .collect();
    let found = locate(node, frame, bosses, diameter.tol.nominal)?;
    let boss = match found.as_slice() {
        [] => return Ok(NodeMeasurement::NotFound),
        [one] => one,
        many => {
            return Ok(NodeMeasurement::Ambiguous {
                reason: format!("{} bosses sit where the target places it", many.len()),
            })
        }
    };
    let (radius, measured_height) = boss.item;
    let mut checks = vec![
        check(
            "diameter",
            diameter,
            Some(2.0 * radius),
            "the boss wall's exact cylinder radius, doubled",
        ),
        check(
            "height",
            height,
            Some(measured_height),
            "the boss wall's extent along its axis, read off its vertices",
        ),
    ];
    checks.extend(placement_checks(
        node,
        &boss.measured,
        "the boss axis's distance from the reference plane",
    ));
    Ok(NodeMeasurement::Found { checks })
}

/// The copies a pattern node places of its `seed`: the seed moved k x pitch
/// along the pattern's axis, k = 1 .. count - 1 (the seed is copy 0).
/// `None` when the pattern does not say where its copies sit -- a circular
/// layout (measured from S4), a count or pitch not stated or not finite, or
/// a seed not placed along the pattern's axis.
fn pattern_copies(pattern: &TargetNode, seed: &TargetNode) -> Option<Vec<TargetNode>> {
    let FeatureKind::Pattern {
        layout: PatternLayout::Linear { along },
        ..
    } = &pattern.kind
    else {
        return None;
    };
    let count = pattern.parameters.get("count")?.tol.nominal;
    let pitch = pattern.parameters.get("pitch")?.tol.nominal;
    if !count.is_finite() || !pitch.is_finite() || count < 1.0 || count > MAX_PATTERN_COPIES {
        return None;
    }
    if !seed.placement.iter().any(|d| &d.axis == along) {
        return None;
    }
    let mut copies = Vec::new();
    let mut k = 1.0;
    while k < count.round() {
        let mut copy = seed.clone();
        for d in &mut copy.placement {
            if &d.axis == along {
                d.value.tol.nominal += k * pitch;
            }
        }
        copies.push(copy);
        k += 1.0;
    }
    Some(copies)
}

/// More copies than this is not a pattern a part carries; the count is not
/// believed (and the unplanned check does not loop on it).
const MAX_PATTERN_COPIES: f64 = 10_000.0;

/// The recognised holes and bosses of `solid` that no node of `nodes` places
/// where they are (spec D4: unplanned geometry blocks completion), in words a
/// person reads -- "Ø6 hole at (10, 0) is in no target node" -- in a fixed
/// order. A feature smaller than the model tolerance's feature size is noise
/// and is not reported. A linear pattern accounts for the copies it places.
pub fn unplanned_features(
    model: &BRepModel,
    solid: SolidId,
    nodes: &[&TargetNode],
    frame: &MeasureFrame,
) -> Vec<String> {
    let noise = model.tolerance.distance();
    let claims =
        |kind_is: &dyn Fn(&FeatureKind) -> bool, point: [f64; 3], dir: [f64; 3], diameter: f64| {
            let located = |n: &TargetNode| {
                let target_diameter = n
                    .parameters
                    .get("diameter")
                    .map(|s| s.tol.nominal)
                    .unwrap_or(diameter);
                // A node that cannot be located yet (a datum not designated)
                // may be this feature: it is not called unplanned on a guess.
                locate(n, frame, vec![((), point, dir, 0)], target_diameter)
                    .map(|c| !c.is_empty())
                    .unwrap_or(true)
            };
            nodes.iter().any(|n| {
                if kind_is(&n.kind) {
                    return located(n);
                }
                // A pattern of a node of this kind accounts for its copies.
                let FeatureKind::Pattern { of, .. } = &n.kind else {
                    return false;
                };
                let Some(seed) = nodes.iter().find(|s| &s.id == of && kind_is(&s.kind)) else {
                    return false;
                };
                match pattern_copies(n, seed) {
                    Some(copies) => copies.iter().any(|c| located(c)),
                    // Where its copies sit is not said: not unplanned on a guess.
                    None => true,
                }
            })
        };
    let mut out: Vec<(u128, String)> = Vec::new();
    for s in recognize_hole_stacks(model, solid) {
        if s.diameter <= noise {
            continue;
        }
        let is_hole = |k: &FeatureKind| matches!(k, FeatureKind::Hole { .. });
        if !claims(&is_hole, s.entry_point, s.axis, s.diameter) {
            let key = s
                .drill_faces
                .iter()
                .map(|f| face_key(model, *f))
                .min()
                .unwrap_or(u128::MAX);
            out.push((
                key,
                format!(
                    "Ø{} hole at ({}, {}) is in no target node",
                    words_number(s.diameter),
                    words_number(s.entry_point[0]),
                    words_number(s.entry_point[1])
                ),
            ));
        }
    }
    for f in recognize_features(solid, model) {
        let RecognizedFeature::CylindricalBoss { face_id, .. } = f else {
            continue;
        };
        let Some(c) = model
            .faces
            .get(face_id)
            .and_then(|face| model.surfaces.get(face.surface_id))
            .and_then(|s| s.as_any().downcast_ref::<Cylinder>())
        else {
            continue;
        };
        let Some(dir) = unit([c.axis.x, c.axis.y, c.axis.z]) else {
            continue;
        };
        let point = [c.origin.x, c.origin.y, c.origin.z];
        if 2.0 * c.radius <= noise {
            continue;
        }
        let is_boss = |k: &FeatureKind| matches!(k, FeatureKind::Boss);
        if !claims(&is_boss, point, dir, 2.0 * c.radius) {
            out.push((
                face_key(model, face_id),
                format!(
                    "Ø{} boss at ({}, {}) is in no target node",
                    words_number(2.0 * c.radius),
                    words_number(point[0]),
                    words_number(point[1])
                ),
            ));
        }
    }
    out.sort();
    out.into_iter().map(|(_, w)| w).collect()
}

/// A length as a person reads it: up to three decimals, no trailing zeros.
fn words_number(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0');
    let s = s.strip_suffix('.').unwrap_or(s);
    if s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

/// The exact radius and (for a straight-edge blend) the spine direction of
/// a recognised fillet face.
fn blend_face(model: &BRepModel, face: u32) -> Option<(f64, Option<[f64; 3]>)> {
    if let Some(fc) = crate::dfm::analyzers::features::fillet_cylinder(model, face) {
        return Some((fc.radius, Some(fc.axis)));
    }
    let f = model.faces.get(face)?;
    let s = model.surfaces.get(f.surface_id)?;
    s.as_any()
        .downcast_ref::<Torus>()
        .map(|t| (t.minor_radius, None))
}

fn measure_fillet(
    model: &BRepModel,
    solid: SolidId,
    node: &TargetNode,
) -> Result<NodeMeasurement, String> {
    let radius = the_size(node, "radius")?;
    let selector = node
        .relations
        .iter()
        .find_map(|r| match r {
            Relation::Edges { selector, .. } => Some(selector),
            _ => None,
        })
        .ok_or_else(|| "the target does not say which edges it rounds".to_string())?;
    let along = match selector {
        EdgeSelector::All => None,
        EdgeSelector::ParallelTo(axis) => Some(frame_axis(axis).ok_or_else(|| {
            format!(
                "fillets on edges along {} are measured from S3",
                axis_name(axis)
            )
        })?),
        EdgeSelector::OfFace(_) | EdgeSelector::Between { .. } => {
            return Err(
                "fillets on the edges of a named face are measured from S3 (S2 reads \
                 all edges, or the edges along an axis)"
                    .to_string(),
            )
        }
    };
    let mut faces: Vec<(u32, f64)> = Vec::new();
    for feature in recognize_features(solid, model) {
        let RecognizedFeature::Fillet { face_ids, .. } = feature else {
            continue;
        };
        for face in face_ids {
            let Some((r, spine)) = blend_face(model, face) else {
                continue;
            };
            let taken = match (along, spine) {
                (None, _) => true,
                (Some(a), Some(d)) => dot(a, d).abs() >= SAME_DIRECTION_COS,
                (Some(_), None) => false,
            };
            if taken {
                faces.push((face, r));
            }
        }
    }
    faces.sort_by_key(|(f, _)| face_key(model, *f));
    let nominal = radius.tol.nominal;
    let worst = faces.iter().map(|(_, r)| *r).max_by(|a, b| {
        (a - nominal)
            .abs()
            .partial_cmp(&(b - nominal).abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let Some(worst) = worst else {
        return Ok(NodeMeasurement::NotFound);
    };
    let how = format!(
        "the exact radius of each of the {} blend face(s) the edges take; the furthest \
         from nominal shown",
        faces.len()
    );
    Ok(NodeMeasurement::Found {
        checks: vec![check("radius", radius, Some(worst), &how)],
    })
}

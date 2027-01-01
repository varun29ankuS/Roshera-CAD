//! Extrusion Operations for B-Rep Models
//!
//! Implements face and profile extrusion with draft angles, twist, and taper.
//! All operations maintain exact analytical geometry.
//!
//! # References
//! - Stroud, I. (2006). Boundary Representation Modelling Techniques. Springer.
//! - Mäntylä, M. (1988). An Introduction to Solid Modeling. Computer Science Press.
//!
//! Indexed access into profile-vertex arrays and side-face vertex pairings
//! is the canonical idiom for extrusion — all `arr[i]` sites use indices
//! bounded by profile vertex count established at extrusion entry.
//! Matches the numerical-kernel pattern used in nurbs.rs.
#![allow(clippy::indexing_slicing)]

use super::boolean_general::own_crossing::own_crossing;
use super::deep_clone::deep_clone_faces;
use super::delete::EntityType;
use super::face_move::{cut_or_join, face_move, FaceMove};
use super::lifecycle::{self, OpSpec};
use super::orientation::orient_face_for_outward;
use super::{CommonOptions, OperationError, OperationResult};
use crate::math::{Matrix4, Point3, Vector3};
use crate::primitives::{
    curve::{Arc, Circle, Curve, ParameterRange},
    edge::{Edge, EdgeId, EdgeOrientation},
    face::{Face, FaceId, FaceOrientation},
    r#loop::Loop,
    shell::{Shell, ShellType},
    solid::{Solid, SolidId},
    surface::{Cone, Cylinder, Surface},
    topology_builder::BRepModel,
    vertex::VertexId,
};
use std::collections::HashMap;
use tracing::debug;

/// Topology built once per extruded loop so all side faces and the top
/// face share vertices and edges instead of synthesizing duplicates.
///
/// Each unique bottom vertex maps to exactly one translated top vertex
/// and one vertical edge, both reused by the two side faces that meet
/// at that corner. Without this sharing, the shell would be open along
/// every seam, exports would fail watertightness, and vertex-normal
/// averaging would break (visible as banded shading on the front face).
struct ExtrusionLoopTopology {
    /// Bottom `VertexId` → translated top `VertexId`. One entry per
    /// unique vertex in the base loop.
    top_vertex: HashMap<VertexId, VertexId>,
    /// Bottom `VertexId` → vertical `EdgeId` joining bottom→top. Shared
    /// between the two side faces that meet at this corner.
    vertical_edge: HashMap<VertexId, EdgeId>,
    /// Translated top edges, in the same order as `base_loop.edges`.
    top_edges: Vec<EdgeId>,
}

/// Where the base goes: carried by `shift`, after it is drawn `scale.1` times
/// its size about the point `scale.0`, where it is.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rise {
    pub shift: Vector3,
    pub scale: Option<(Point3, f64)>,
}

impl Rise {
    fn straight(direction: Vector3, distance: f64) -> Self {
        Rise {
            shift: direction * distance,
            scale: None,
        }
    }

    fn point(&self, p: Point3) -> Point3 {
        let drawn = self.scale.map_or(p, |(about, s)| about + (p - about) * s);
        drawn + self.shift
    }

    fn matrix(&self) -> Matrix4 {
        let shift = Matrix4::from_translation(&self.shift);
        self.scale.map_or(shift, |(about, s)| {
            shift * Matrix4::scale_about_point(about, Vector3::new(s, s, s))
        })
    }
}

/// Build the bottom→top vertex map, the per-corner vertical edges, and
/// the per-bottom-edge translated top edges in one pass over the loop.
fn build_extrusion_loop_topology(
    model: &mut BRepModel,
    base_loop: &Loop,
    rise: &Rise,
) -> OperationResult<ExtrusionLoopTopology> {
    // Snapshot every bottom edge up-front so we can mutate the model
    // while still walking the loop.
    let snapshot: Vec<Edge> = base_loop
        .edges
        .iter()
        .map(|&edge_id| {
            model
                .edges
                .get(edge_id)
                .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))
                .map(|e| e.clone())
        })
        .collect::<OperationResult<Vec<_>>>()?;

    // 1. One translated top vertex per unique bottom vertex.
    let mut top_vertex: HashMap<VertexId, VertexId> = HashMap::new();
    for edge in &snapshot {
        for &bv in &[edge.start_vertex, edge.end_vertex] {
            if top_vertex.contains_key(&bv) {
                continue;
            }
            let v = model
                .vertices
                .get(bv)
                .ok_or_else(|| OperationError::InvalidGeometry("Vertex not found".to_string()))?;
            let pos = rise.point(Point3::from(v.position));
            let tv = model.vertices.add(pos.x, pos.y, pos.z);
            top_vertex.insert(bv, tv);
        }
    }

    // 2. One vertical edge per unique bottom vertex — both adjacent
    //    side faces reference this same edge.
    let mut vertical_edge: HashMap<VertexId, EdgeId> = HashMap::new();
    // In id order: the edges are numbered as they are made, and one profile has
    // to give the same numbers every time.
    let mut bottom: Vec<VertexId> = top_vertex.keys().copied().collect();
    bottom.sort_unstable();
    for bv in bottom {
        let tv = *top_vertex
            .get(&bv)
            .ok_or_else(|| OperationError::InvalidGeometry("Top vertex map miss".to_string()))?;
        let ve = create_straight_edge(model, bv, tv)?;
        vertical_edge.insert(bv, ve);
    }

    // 3. One translated top edge per bottom edge, reusing the shared
    //    top vertices computed above.
    let placed = rise.matrix();
    let mut top_edges: Vec<EdgeId> = Vec::with_capacity(snapshot.len());
    for edge in &snapshot {
        let curve = model
            .curves
            .get(edge.curve_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Curve not found".to_string()))?;
        let translated_curve = curve.transform(&placed);
        let new_curve_id = model.curves.add(translated_curve);

        let top_start = *top_vertex.get(&edge.start_vertex).ok_or_else(|| {
            OperationError::InvalidGeometry("Top vertex map miss (edge start)".to_string())
        })?;
        let top_end = *top_vertex.get(&edge.end_vertex).ok_or_else(|| {
            OperationError::InvalidGeometry("Top vertex map miss (edge end)".to_string())
        })?;

        let new_edge = Edge::new(
            0,
            top_start,
            top_end,
            new_curve_id,
            edge.orientation,
            edge.param_range,
        )
        .as_loose_as(&edge);
        top_edges.push(model.edges.add(new_edge));
    }

    Ok(ExtrusionLoopTopology {
        top_vertex,
        vertical_edge,
        top_edges,
    })
}

/// Per-loop context for deciding each wall face's outward orientation.
///
/// `newell_normal` is the loop's traversal-ordered Newell normal: the
/// unit vector about which the loop, walked in its stored edge order
/// and orientations, winds counter-clockwise. It is exact (a signed-
/// area integral) for ANY simple planar profile — convex or not — so
/// per-wall outward directions derived from it carry no star-shaped
/// assumption. `None` when the Newell vector was degenerate (zero-area
/// loop); walls then fall back to the centroid-radial heuristic.
///
/// `centroid` + `inner_sign` remain for the two places the radial test
/// is still the right tool: full-circle walls collapsed to an analytic
/// `Cylinder` (whose own parameterisation seam breaks curve-parameter
/// co-location — EXTRUDE-CYL-MESH-INVERTED) and the degenerate
/// fallback. For a circle loop the centroid test is exact (convex).
struct WallOrientationContext {
    centroid: Point3,
    newell_normal: Option<Vector3>,
    inner_sign: f64,
}

/// Create one side face that walks bottom-edge → right-vertical →
/// top-edge (reversed) → left-vertical (reversed). The vertical edges
/// come from the shared topology, so the next side face along the
/// loop will reference the same right-vertical edge as its left-vertical
/// — that's what makes the shell watertight.
///
/// The face's outward direction is decided PER WALL from the wall's own
/// adjacent profile region: for a loop walked CCW about its Newell
/// normal `N`, the enclosed region lies to the LEFT of the traversal
/// tangent `t`, so `t × N` points away from the enclosed region at
/// every boundary point — locally, with no assumption about the profile
/// being star-shaped. For an outer loop the enclosed region is the
/// solid material (outward = `t × N`); for an inner (hole) loop the
/// enclosed region is the void, so the material-outward direction is
/// the negation — both covered by `inner_sign`. The previous
/// implementation aimed the wall away from the GLOBAL loop centroid,
/// which misorients walls of non-convex profiles whose centroid falls
/// on the wrong side locally (the L-shaped-profile notch walls,
/// Family 4.5). The helper picks `FaceOrientation::Forward` or
/// `Backward` so the surface's intrinsic normal × orientation.sign()
/// aligns with the computed target.
///
/// `curve_forward` reports whether the loop traverses the bottom edge
/// along increasing curve parameter (loop orientation combined with
/// the edge's own orientation relative to its curve); it fixes the
/// traversal sign of the sampled tangent.
fn create_side_face_shared(
    model: &mut BRepModel,
    bottom_edge_id: EdgeId,
    bottom_forward: bool,
    bottom_start_v: VertexId,
    bottom_end_v: VertexId,
    top_edge_id: EdgeId,
    topology: &ExtrusionLoopTopology,
    orientation_ctx: &WallOrientationContext,
    curve_forward: bool,
) -> OperationResult<FaceId> {
    let left_vertical = *topology.vertical_edge.get(&bottom_start_v).ok_or_else(|| {
        OperationError::InvalidGeometry("Vertical edge map miss (left)".to_string())
    })?;
    let right_vertical = *topology.vertical_edge.get(&bottom_end_v).ok_or_else(|| {
        OperationError::InvalidGeometry("Vertical edge map miss (right)".to_string())
    })?;

    let mut face_loop = Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
    // Walk the side-face boundary as a closed quad. With `bottom_forward`
    // we go start→end along the bottom, then up the right vertical,
    // back along the top (reversed), and down the left vertical.
    face_loop.add_edge(bottom_edge_id, bottom_forward);
    face_loop.add_edge(right_vertical, true);
    face_loop.add_edge(top_edge_id, !bottom_forward);
    face_loop.add_edge(left_vertical, false);
    let loop_id = model.loops.add(face_loop);

    let surface = create_ruled_surface(model, bottom_edge_id, top_edge_id)?;
    let ((umn, umx), (vmn, vmx)) = surface.parameter_bounds();
    // Guard infinite bounds (e.g. Plane returns ±∞): computing
    // 0.5*(−∞ + +∞) yields NaN, which propagates into point_at and
    // forces the fallback to Vector3::Z.  For surfaces with infinite
    // extents the analytic origin (u=0, v=0) is always a valid,
    // finite sample point, so we use it in place of the midpoint.
    let u_mid = if umn.is_finite() && umx.is_finite() {
        0.5 * (umn + umx)
    } else {
        0.0
    };
    let v_mid = if vmn.is_finite() && vmx.is_finite() {
        0.5 * (vmn + vmx)
    } else {
        0.0
    };

    // PER-WALL LOCAL OUTWARD (Family 4.5). The wall's outward direction
    // is `inner_sign · (t_trav × N)` where `t_trav` is the profile
    // tangent in loop-traversal direction and `N` the loop's traversal
    // Newell normal — the material side of THIS edge, determined by the
    // edge's own adjacent region, independent of where the global
    // centroid happens to sit. On convex profiles this agrees with the
    // old centroid test by construction: a convex region lies entirely
    // in the inner half-plane of each boundary edge, so
    // (sample − centroid) · (t_trav × N) > 0 for any interior centroid
    // and `orient_face_for_outward` (which only consumes the sign of
    // one dot product) receives a target in the same half-space.
    //
    // Co-location with the normal sample: `orient_face_for_outward`
    // reads the surface normal at (u_mid, v_mid). For a `RuledSurface`
    // wall, u maps RAW onto its `curve1` (the bottom sub-curve), so the
    // tangent is sampled from that very curve at the very same u_mid —
    // the normal and tangent share a footprint exactly. Planar walls
    // have constant normal/tangent, so the model-edge parameter
    // midpoint is equally exact.
    //
    // FULL-circle walls collapsed to an analytic `Cylinder` keep the
    // centroid-radial test: the Cylinder's own angular parameterisation
    // is seam-shifted relative to the profile curve's (the
    // EXTRUDE-CYL-MESH-INVERTED trap), and for the single-full-circle
    // loop the centroid test is exact (a circle is convex).
    //
    // PARTIAL-arc walls collapsed to a TRIMMED `Cylinder`
    // (follow-ups B item 3) take the Newell tangent path instead: their
    // `angle_limits = [0, |sweep|]` with a seam-aligned `ref_dir` make
    // the surface's parametric midpoint the ARC midpoint, exactly where
    // the else-branch below samples the bottom edge's curve tangent —
    // normal and tangent share a footprint, so no seam shift can
    // misorient them (and the centroid test is WRONG here: a slot's
    // loop centroid sits far from the arc's own axis, flipping the
    // radial sign at the anti-podal sample the full-2π midpoint u = π
    // would pick).
    let mut target: Option<Vector3> = None;
    let is_full_cylinder_wall = surface
        .as_any()
        .downcast_ref::<Cylinder>()
        .is_some_and(|c| c.angle_limits.is_none());
    if let (false, Some(newell)) = (is_full_cylinder_wall, orientation_ctx.newell_normal) {
        let tangent = if let Some(ruled) = surface
            .as_any()
            .downcast_ref::<crate::primitives::surface::RuledSurface>()
        {
            ruled.curve1.tangent_at(u_mid).ok()
        } else {
            // Planar wall (or any other non-ruled carrier): sample the
            // model's own bottom curve at the edge's parameter midpoint.
            let edge = model.edges.get(bottom_edge_id).ok_or_else(|| {
                OperationError::InvalidGeometry("Bottom edge not found".to_string())
            })?;
            let range = edge.param_range;
            let curve = model.curves.get(edge.curve_id).ok_or_else(|| {
                OperationError::InvalidGeometry("Bottom curve not found".to_string())
            })?;
            curve.tangent_at(0.5 * (range.start + range.end)).ok()
        };
        if let Some(t) = tangent {
            let traversal_sign = if curve_forward { 1.0 } else { -1.0 };
            let candidate = t.cross(&newell) * (traversal_sign * orientation_ctx.inner_sign);
            if candidate.magnitude_squared() > 1e-20 {
                target = Some(candidate);
            }
        }
    }

    // Cylinder walls and degenerate fallbacks: outward target AT THE
    // SURFACE'S OWN sample point, co-located with the normal that
    // `orient_face_for_outward` reads at the parametric midpoint
    // (EXTRUDE-CYL-MESH-INVERTED: sampling at the loop edge-midpoint
    // instead left the normal and target ~perpendicular on the
    // closed-circle lateral and the orientation defaulted to the wrong
    // side). The axial component of `sample - centroid` is orthogonal
    // to the (radial) lateral normal, so it does not bias the sign.
    // `inner_sign` flips it for hole loops.
    let target = match target {
        Some(t) => t,
        None => match surface.point_at(u_mid, v_mid) {
            Ok(sp) => {
                let radial = (sp - orientation_ctx.centroid) * orientation_ctx.inner_sign;
                if radial.magnitude_squared() > 1e-20 {
                    radial
                } else {
                    Vector3::Z
                }
            }
            Err(_) => Vector3::Z,
        },
    };
    let orientation = orient_face_for_outward(surface.as_ref(), target)?;
    let surface_id = model.surfaces.add(surface);

    let face = Face::new(0, surface_id, loop_id, orientation);
    let face_id = model.faces.add(face);
    // Measure the minted face's parametric domain from its own boundary
    // loop - see `measure_and_set_face_uv_bounds`.
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face_id);
    Ok(face_id)
}

/// Build the top cap face from the shared topology: translates the base
/// face's surface, then assembles a loop from the per-bottom-edge top
/// edges in the same order/orientation as the base loop. No fresh
/// vertices, no fresh edges — the top face's outer boundary is exactly
/// the upper edge of the side faces.
///
/// `inner_specs` carries one `(inner_base_loop, inner_topology)` pair per
/// inner loop on the base face. Each pair produces a matching inner loop
/// on the top cap so the bottom and top caps have identical hole
/// topology. Pass an empty slice when the base face has no inner loops.
fn create_top_face_shared(
    model: &mut BRepModel,
    base_face: &Face,
    base_loop: &Loop,
    topology: &ExtrusionLoopTopology,
    inner_specs: &[(Loop, ExtrusionLoopTopology)],
    direction: Vector3,
    rise: &Rise,
) -> OperationResult<FaceId> {
    let original_surface = model
        .surfaces
        .get(base_face.surface_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Surface not found".to_string()))?;
    let translated_surface = original_surface.transform(&Matrix4::from_translation(&rise.shift));
    // Pick the orientation that lifts the (possibly winding-dependent)
    // surface normal to +direction — the outward direction for the top
    // cap. Computed before the surface is moved into the store so we
    // don't need a second lookup.
    let new_orientation = orient_face_for_outward(translated_surface.as_ref(), direction)?;
    let new_surface_id = model.surfaces.add(translated_surface);

    if base_loop.edges.len() != topology.top_edges.len() {
        return Err(OperationError::InvalidGeometry(
            "Top edge count does not match base loop".to_string(),
        ));
    }

    let mut top_loop = Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
    for (i, &top_edge_id) in topology.top_edges.iter().enumerate() {
        top_loop.add_edge(top_edge_id, base_loop.orientations[i]);
    }
    let outer_loop_id = model.loops.add(top_loop);

    // One inner loop on the top cap per hole on the base face. The hole's
    // top edges sit in the same order/orientation as the corresponding
    // bottom edges (shared via the inner topology), so the cap's hole
    // boundary matches the upper edge of the inner-loop side faces.
    let mut inner_loop_ids: Vec<crate::primitives::r#loop::LoopId> =
        Vec::with_capacity(inner_specs.len());
    for (inner_base_loop, inner_topology) in inner_specs {
        if inner_base_loop.edges.len() != inner_topology.top_edges.len() {
            return Err(OperationError::InvalidGeometry(
                "Top edge count does not match inner loop".to_string(),
            ));
        }
        let mut inner_top_loop = Loop::new(0, crate::primitives::r#loop::LoopType::Inner);
        for (i, &top_edge_id) in inner_topology.top_edges.iter().enumerate() {
            inner_top_loop.add_edge(top_edge_id, inner_base_loop.orientations[i]);
        }
        inner_loop_ids.push(model.loops.add(inner_top_loop));
    }

    let mut face = Face::with_capacity(
        0,
        new_surface_id,
        outer_loop_id,
        new_orientation,
        inner_loop_ids.len(),
    );
    for loop_id in inner_loop_ids {
        face.add_inner_loop(loop_id);
    }
    let face_id = model.faces.add(face);
    // Measure the minted face's parametric domain from its own boundary
    // loop - see `measure_and_set_face_uv_bounds`.
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face_id);
    Ok(face_id)
}

/// Post-condition for a CAPPED extrusion: the shell the operation just
/// built must be closed and manifold — every edge in it used by exactly
/// two of its faces.
///
/// Closure is the invariant THIS operation controls: a merge either
/// welds the new material to the host or it does not, and an unwelded
/// seam is what the certificate's connectivity/manifold checks report as
/// `sound: false`. It is not the whole of `validate_solid_scoped` (which
/// also runs the Euler characteristic, pcurve references and geometric
/// consistency) — it is the check that discriminates the defect this
/// merge path can introduce.
///
/// Scoped to the shell this call built, deliberately: a defect the
/// PARENT already carried is the parent's, and folding it in here would
/// refuse an operation that did not cause it.
///
/// Runs unconditionally (not behind `CommonOptions::validate_result`) —
/// emitting a solid that fails its own certificate is not something a
/// caller may opt into. `extrude_face` runs inside
/// `lifecycle::with_rollback`, so the `Err` returned here restores the
/// pre-call model: the unsound solid is never observable.
///
/// Not applied to uncapped (`cap_ends: false`) extrusions — those build
/// an intentionally open sheet, where boundary edges are the result, not
/// a defect.
fn require_closed_shell(
    model: &BRepModel,
    shell_id: crate::primitives::shell::ShellId,
    path: &str,
) -> OperationResult<()> {
    let errors = crate::primitives::validation::validate_shell_closure(model, shell_id);
    if errors.is_empty() {
        return Ok(());
    }
    let offending: Vec<String> = errors
        .iter()
        .filter_map(|e| e.location().and_then(|loc| loc.edge_id))
        .take(8)
        .map(|edge_id| edge_id.to_string())
        .collect();
    Err(OperationError::InvalidBRep(format!(
        "extrude_face ({} path) would emit an unsound solid: shell {} has {} edge(s) that are \
         not shared by exactly two faces (edges: {}{}). The merge left the new material \
         unwelded to the host. Refusing rather than returning a solid that fails its own \
         certificate; the model is unchanged.",
        path,
        shell_id,
        errors.len(),
        offending.join(", "),
        if errors.len() > offending.len() {
            ", …"
        } else {
            ""
        }
    )))
}

/// Find the solid that contains the given face
fn find_parent_solid(model: &BRepModel, face_id: FaceId) -> Option<SolidId> {
    // Iterate the store directly — solid ids are STABLE (holes after
    // deletion), so `0..len()` is NOT the id range.
    for (solid_id, solid) in model.solids.iter() {
        // Check outer shell
        if let Some(shell) = model.shells.get(solid.outer_shell) {
            if shell.faces.contains(&face_id) {
                return Some(solid_id);
            }
        }
        // Also check inner shells (for solids with holes) and peer bodies
        for &inner_shell_id in solid.inner_shells.iter().chain(solid.peer_shells.iter()) {
            if let Some(shell) = model.shells.get(inner_shell_id) {
                if shell.faces.contains(&face_id) {
                    return Some(solid_id);
                }
            }
        }
    }
    None
}

/// Options for extrusion operations
#[derive(Debug, Clone)]
pub struct ExtrudeOptions {
    /// Common operation options
    pub common: CommonOptions,

    /// Extrusion direction (will be normalized)
    pub direction: Vector3,

    /// Extrusion distance (positive or negative)
    pub distance: f64,

    /// Whether extrusion is symmetric (extends in both directions)
    pub symmetric: bool,

    /// Draft angle in radians (0 = straight, positive = outward taper)
    pub draft_angle: f64,

    /// Twist angle in radians over the full distance
    pub twist_angle: f64,

    /// Whether to cap the ends (false for thin extrusion)
    pub cap_ends: bool,

    /// Scale factor at the end (1.0 = no scaling)
    pub end_scale: f64,

    /// Always build the new walls on the moved face's own rim, whatever they
    /// run into. Only for replaying a move recorded before moves into a part
    /// were cut from it (2026-12-30): it must give the part it gave then.
    pub stitch_only: bool,
}

impl Default for ExtrudeOptions {
    fn default() -> Self {
        Self {
            common: CommonOptions::default(),
            direction: Vector3::Z,
            distance: 1.0,
            symmetric: false,
            draft_angle: 0.0,
            twist_angle: 0.0,
            cap_ends: true,
            end_scale: 1.0,
            stitch_only: false,
        }
    }
}

/// Extrude a face along a direction to create a solid or sheet
pub fn extrude_face(
    model: &mut BRepModel,
    face_id: FaceId,
    options: ExtrudeOptions,
) -> OperationResult<SolidId> {
    // F2-δ pre-flight.
    if options.common.validate_before {
        lifecycle::validate_can_apply(model, OpSpec::ExtrudeFace { face_id })?;
    }

    // Weld only to this operation's operands and what it makes: never to a
    // coincident vertex of another part (lifecycle::operand_vertices).
    let operands = lifecycle::operand_vertices(model, &OpSpec::ExtrudeFace { face_id });
    lifecycle::with_rollback_scoped(model, operands, move |model| {
        // Validate inputs
        validate_extrude_inputs(model, face_id, &options)?;

        // Find the parent solid that contains this face. If none exists (e.g. the
        // face was just synthesized from a sketch profile), route to the fresh-
        // solid path which includes the base face as the bottom cap rather than
        // replacing it inside an existing shell.
        let parent_solid_id = find_parent_solid(model, face_id);

        // Normalize direction
        let direction = options.direction.normalize().map_err(|e| {
            OperationError::NumericalError(format!("Direction normalization failed: {:?}", e))
        })?;

        // Get the face to extrude
        let face = model
            .faces
            .get(face_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Face not found".to_string()))?
            .clone();

        // Route to complex extrusion when draft, twist, or taper are active
        let has_complex_options = options.draft_angle.abs() > 1e-10
            || options.twist_angle.abs() > 1e-10
            || (options.end_scale - 1.0).abs() > 1e-10;

        // Walls built on the face's own rim are the right part only where the
        // face moves through empty space (see `face_move`).
        let moved = match parent_solid_id {
            Some(parent) if options.cap_ends && !options.stitch_only => face_move(
                model,
                parent,
                face_id,
                direction,
                options.distance,
                options.common.tolerance.distance(),
            )?,
            _ => FaceMove::Stitched,
        };
        let mut gone: Vec<(EntityType, u32)> = Vec::new();

        let (unified_solid_id, path_label) = match (parent_solid_id, has_complex_options) {
            (Some(_), true) if moved != FaceMove::Stitched => {
                return Err(OperationError::NotImplemented(
                    "extrude_face: a face moved into its part, or against another wall of it, \
                     moves straight; draft, twist and taper are not supported there"
                        .to_string(),
                ))
            }
            (Some(parent), false) if moved != FaceMove::Stitched => {
                gone = cut_or_join(model, parent, face_id, direction, options.distance, moved)?;
                (parent, moved.word())
            }
            (Some(parent), true) => (
                create_complex_unified_extrusion(model, parent, &face, face_id, &options)?,
                "unified/complex",
            ),
            (Some(parent), false) => (
                create_unified_extrusion(
                    model,
                    parent,
                    &face,
                    face_id,
                    direction,
                    options.distance,
                    options.cap_ends,
                )?,
                "unified",
            ),
            // The fresh path builds straight walls only. It used to take these
            // options, build a straight prism and record it as drafted.
            (None, true) => {
                return Err(OperationError::InvalidInput {
                    parameter: "draft_angle, twist_angle, end_scale".into(),
                    expected: "0, 0 and 1 for a profile extruded into a new body".into(),
                    received: format!(
                        "{}, {} and {}",
                        options.draft_angle, options.twist_angle, options.end_scale
                    ),
                })
            }
            (None, false) => (
                create_fresh_extrusion(
                    model,
                    &face,
                    face_id,
                    direction,
                    options.distance,
                    options.cap_ends,
                )?,
                "fresh",
            ),
        };

        // INVARIANT: a capped face-extrude hands back a CLOSED solid or it
        // hands back a typed error — never a solid that fails its own
        // certificate. See `require_closed_shell`; the `?` unwinds through
        // `with_rollback`, restoring the pre-call model.
        if options.cap_ends {
            let outer_shell = model
                .solids
                .get(unified_solid_id)
                .map(|s| s.outer_shell)
                .ok_or_else(|| {
                    OperationError::InvalidBRep(format!(
                        "extruded solid {} vanished before its closure check",
                        unified_solid_id
                    ))
                })?;
            require_closed_shell(model, outer_shell, path_label)?;
        }

        // Validate result if requested
        if options.common.validate_result {
            validate_extruded_solid(model, unified_solid_id)?;
        }

        // The unified-extrusion path replaces `outer_shell` on the parent solid
        // in-place (see create_unified_extrusion / create_complex_unified_extrusion).
        // Any volume/area/inertia previously memoised on the Solid is stale.
        if let Some(solid) = model.solids.get_mut(unified_solid_id) {
            solid.invalidate_mass_props_cache();
        }

        // Record for attached recorders. `direction` above was moved into
        // `create_*_unified_extrusion`, so re-read from `options` (the option
        // struct is still borrowed and un-normalized — sufficient for a record).
        model.set_solid_provenance(
            unified_solid_id,
            crate::primitives::provenance::OperationKind::Extrude,
            Vec::new(),
        );
        model.record_operation(
            crate::operations::recorder::RecordedOperation::new("extrude_face")
                .with_parameters(serde_json::json!({
                    "face_id": face_id,
                    "distance": options.distance,
                    "direction": [options.direction.x, options.direction.y, options.direction.z],
                    "cap_ends": options.cap_ends,
                    "draft_angle": options.draft_angle,
                    "twist_angle": options.twist_angle,
                    "end_scale": options.end_scale,
                    "construction": moved.word(),
                }))
                .with_input_faces([face_id as u64])
                .with_output_solids([unified_solid_id as u64])
                .with_deleted_refs(super::delete::entity_refs(gone)),
        );

        Ok(unified_solid_id)
    })
}

/// Create a unified extrusion that combines the original solid with the
/// extruded volume, IN PLACE: the parent keeps its `SolidId` and every
/// face it had except the pulled one.
///
/// The merge is topological, not geometric. The new walls are stitched
/// onto the base face's own loop edges, and the faces around the base
/// face are retained (not copied), so the seam is welded by edge
/// IDENTITY. Closure follows by counting rather than by tolerance — see
/// the comment on step 1 — and `extrude_face` re-checks it on the
/// finished shell (`require_closed_shell`) before returning.
fn create_unified_extrusion(
    model: &mut BRepModel,
    parent_solid_id: SolidId,
    base_face: &Face,
    base_face_id: FaceId,
    direction: Vector3,
    distance: f64,
    cap_ends: bool,
) -> OperationResult<SolidId> {
    // Get the parent solid and shell
    let parent_solid = model
        .solids
        .get(parent_solid_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Parent solid not found".to_string()))?
        .clone();

    let parent_shell = model
        .shells
        .get(parent_solid.outer_shell)
        .ok_or_else(|| OperationError::InvalidGeometry("Parent shell not found".to_string()))?
        .clone();

    // The merge below stitches the new walls onto the base face's OWN
    // loop edges, so the base face must be a face of the shell whose
    // faces we retain. `find_parent_solid` also matches faces on a
    // solid's INNER (void) shells; pulling a void boundary is a
    // different operation (it removes material, and the retained set
    // would be the wrong shell), and merging it here would silently
    // build an open shell. Refuse instead.
    if !parent_shell.faces.contains(&base_face_id) {
        return Err(OperationError::NotImplemented(format!(
            "extrude_face: face {} belongs to solid {}'s inner (void) shell, not its outer \
             shell; pulling a void boundary is not supported",
            base_face_id, parent_solid_id
        )));
    }

    // Create new shell faces for the unified solid
    let mut unified_faces = Vec::new();

    // 1. RETAIN the parent's own faces (all but the base face) — do NOT
    //    clone them.
    //
    //    The walls built in step 2 are stitched onto the base face's OWN
    //    loop edges: `build_loop_side_faces` walks `outer_base_loop.edges`
    //    and hands each `EdgeId` to the wall it generates as that wall's
    //    bottom edge. Deep-cloning the retained faces gave them a PRIVATE
    //    copy of that seam ring, so each new wall welded to the original
    //    edge while the neighbour below the seam held the clone — one
    //    boundary edge per wall. The result measured correct (exact volume,
    //    exact dims, mesh watertight because the duplicated seam vertices
    //    coincide) yet certified `sound: false`.
    //
    //    Retaining the faces makes the weld an IDENTITY rather than a
    //    tolerance test, and it is closed by counting: in a manifold outer
    //    shell every base-loop edge is used exactly twice — once by the
    //    base face, once by its neighbour. Dropping the base face and
    //    adding exactly one wall per base-loop edge restores the count to
    //    two, for the outer loop and for every inner loop alike. No
    //    geometric matching, no shape assumption.
    //
    //    Retention also preserves each surviving face's persistent id and
    //    everything bound to it (GD&T, datums, provenance), all of which
    //    the clone silently dropped.
    unified_faces.extend(
        parent_shell
            .faces
            .iter()
            .copied()
            .filter(|&face_id| face_id != base_face_id),
    );

    // 2. Build the shared extrusion topology once per loop — top
    //    vertices, vertical edges, and top edges are all created here so
    //    the side faces and top cap reference the same `VertexId` /
    //    `EdgeId`s and the resulting shell is watertight. The same
    //    treatment applies to each inner loop (hole) on the base face;
    //    see `create_fresh_extrusion` for the doc on inner-loop winding.
    validate_inner_loops_inside_outer(model, base_face)?;

    let outer_base_loop = model
        .loops
        .get(base_face.outer_loop)
        .ok_or_else(|| OperationError::InvalidGeometry("Loop not found".to_string()))?
        .clone();

    let rise = Rise::straight(direction, distance);
    let outer_topology = build_extrusion_loop_topology(model, &outer_base_loop, &rise)?;

    build_loop_side_faces(model, &outer_base_loop, &outer_topology, &mut unified_faces)?;

    let inner_loop_ids = base_face.inner_loops.clone();
    let mut inner_specs: Vec<(Loop, ExtrusionLoopTopology)> =
        Vec::with_capacity(inner_loop_ids.len());
    for inner_loop_id in inner_loop_ids {
        let inner_loop = model
            .loops
            .get(inner_loop_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Inner loop not found".to_string()))?
            .clone();
        let inner_topology = build_extrusion_loop_topology(model, &inner_loop, &rise)?;
        build_loop_side_faces(model, &inner_loop, &inner_topology, &mut unified_faces)?;
        inner_specs.push((inner_loop, inner_topology));
    }

    // 3. Top cap built from the shared top edges — no fresh vertices.
    if cap_ends {
        let top_face = create_top_face_shared(
            model,
            base_face,
            &outer_base_loop,
            &outer_topology,
            &inner_specs,
            direction,
            &rise,
        )?;
        unified_faces.push(top_face);
    }

    // 4. Create new unified shell
    let mut unified_shell = Shell::new(0, ShellType::Closed);
    for &face_id in &unified_faces {
        unified_shell.add_face(face_id);
    }
    let unified_shell_id = model.shells.add(unified_shell);

    // Log the unified shell information
    debug!(
        shell_id = unified_shell_id,
        face_count = unified_faces.len(),
        top_vertices = outer_topology.top_vertex.len(),
        vertical_edges = outer_topology.vertical_edge.len(),
        inner_loops = inner_specs.len(),
        "Created watertight unified shell"
    );
    for (i, &face_id) in unified_faces.iter().enumerate() {
        if let Some(face) = model.faces.get(face_id) {
            if model.surfaces.get(face.surface_id).is_some() {
                debug!(
                    face_idx = i,
                    face_id,
                    surface_id = face.surface_id,
                    "  Face"
                );
            }
        }
    }

    // 5. Update the parent solid with the new unified shell
    // This maintains the same solid ID instead of creating a new one
    if let Some(parent_solid) = model.solids.get_mut(parent_solid_id) {
        parent_solid.outer_shell = unified_shell_id;
        debug!(
            solid_id = parent_solid_id,
            shell_id = unified_shell_id,
            "Updated parent solid with new shell"
        );
        Ok(parent_solid_id)
    } else {
        // Fallback: create new solid if parent update fails
        let unified_solid = Solid::new(0, unified_shell_id);
        let unified_solid_id = model.solids.add(unified_solid);
        debug!(
            solid_id = unified_solid_id,
            shell_id = unified_shell_id,
            "Created new solid with shell"
        );
        Ok(unified_solid_id)
    }
}

/// Create a fresh solid by extruding a free-standing face (no parent solid).
///
/// Used when `extrude_face` is called on a face that was just synthesized
/// from a sketch profile and is not yet attached to any solid. The base face
/// becomes the bottom cap of the new solid; one ruled side face is generated
/// per edge of the outer loop; an optional translated copy of the base face
/// caps the top.
///
/// **Multi-loop support:** when `base_face.inner_loops` is non-empty, each
/// inner loop (hole) is treated the same way as the outer loop — one ruled
/// side face per inner-loop edge, and the top cap is built with matching
/// inner loops. The inner-loop winding (CW when the outer is CCW per the
/// B-Rep invariant) naturally orients the side faces' outward normals into
/// the hole, so material lies between the outer-loop side walls and the
/// inner-loop side walls. See `validate_inner_loops_inside_outer` for the
/// containment guard.
pub(super) fn create_fresh_extrusion(
    model: &mut BRepModel,
    base_face: &Face,
    base_face_id: FaceId,
    direction: Vector3,
    distance: f64,
    cap_ends: bool,
) -> OperationResult<SolidId> {
    let rise = Rise::straight(direction, distance);
    create_risen(model, base_face, base_face_id, direction, &rise, cap_ends)
}

/// [`create_fresh_extrusion`] with its far end drawn where `rise` says: each
/// wall runs straight from an edge of the base to that edge's own copy.
pub(super) fn create_risen(
    model: &mut BRepModel,
    base_face: &Face,
    base_face_id: FaceId,
    direction: Vector3,
    rise: &Rise,
    cap_ends: bool,
) -> OperationResult<SolidId> {
    // Reject malformed input up front: every inner loop must lie inside
    // the outer loop, otherwise the extruded shell would be degenerate
    // (e.g. side faces crossing each other in 3D).
    validate_inner_loops_inside_outer(model, base_face)?;

    let mut unified_faces: Vec<FaceId> = Vec::new();

    // Bottom cap = the original base face, with its orientation set so
    // the oriented outward normal points opposite to `direction` (i.e.
    // away from the extrusion volume). `create_face_from_profile`
    // always emits `FaceOrientation::Forward`, but Newell's-method
    // plane normals follow the polygon winding — so the correct
    // orientation depends on whether the base surface normal points
    // along or against `direction`. The base face already references
    // its inner loops by value, so the bottom cap is multi-loop
    // automatically without any extra work here.
    if cap_ends {
        // Scope the immutable borrow on `model.surfaces` so the
        // subsequent mutable borrow on `model.faces` is unambiguous to
        // the borrow checker — even though the two stores are disjoint
        // fields of `BRepModel`.
        let correct_orientation = {
            let base_surface = model.surfaces.get(base_face.surface_id).ok_or_else(|| {
                OperationError::InvalidGeometry("Base surface not found".to_string())
            })?;
            orient_face_for_outward(base_surface, -direction)?
        };
        if let Some(face_mut) = model.faces.get_mut(base_face_id) {
            face_mut.orientation = correct_orientation;
        }
        unified_faces.push(base_face_id);
    }

    // Outer side faces — one per edge of the outer loop. All vertical
    // seams share `VertexId`/`EdgeId`s through the shared topology, so the
    // resulting shell is watertight along the outer boundary.
    let outer_base_loop = model
        .loops
        .get(base_face.outer_loop)
        .ok_or_else(|| OperationError::InvalidGeometry("Loop not found".to_string()))?
        .clone();

    let outer_topology = build_extrusion_loop_topology(model, &outer_base_loop, rise)?;

    build_loop_side_faces(model, &outer_base_loop, &outer_topology, &mut unified_faces)?;

    // Inner-loop side faces — one per edge of each inner loop. The same
    // helper builds them; the inner loop's own CW winding (relative to
    // the outer's CCW) flips the side-face normal so it points into the
    // hole, which is what we want for the wall facing vacuum.
    let inner_loop_ids = base_face.inner_loops.clone();
    let mut inner_specs: Vec<(Loop, ExtrusionLoopTopology)> =
        Vec::with_capacity(inner_loop_ids.len());
    for inner_loop_id in inner_loop_ids {
        let inner_loop = model
            .loops
            .get(inner_loop_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Inner loop not found".to_string()))?
            .clone();
        let inner_topology = build_extrusion_loop_topology(model, &inner_loop, rise)?;
        build_loop_side_faces(model, &inner_loop, &inner_topology, &mut unified_faces)?;
        inner_specs.push((inner_loop, inner_topology));
    }

    // Top cap built from the shared top edges — both outer and inner.
    if cap_ends {
        let top_face = create_top_face_shared(
            model,
            base_face,
            &outer_base_loop,
            &outer_topology,
            &inner_specs,
            direction,
            rise,
        )?;
        unified_faces.push(top_face);
    }

    // Build shell + solid.
    let mut shell = Shell::new(0, ShellType::Closed);
    for &fid in &unified_faces {
        shell.add_face(fid);
    }
    let shell_id = model.shells.add(shell);

    let solid = Solid::new(0, shell_id);
    let solid_id = model.solids.add(solid);

    debug!(
        solid_id,
        shell_id,
        face_count = unified_faces.len(),
        inner_loops = inner_specs.len(),
        "Created fresh extruded solid"
    );

    // Persistent-id lineage (#11, slice 40-C): the bottom cap keeps the base
    // face's PID; the top cap + each side face derive from it, so an agent's
    // "top cap of extrude X" / "side over edge e" survive a distance edit.
    assign_fresh_extrude_pids(
        model,
        base_face_id,
        &outer_base_loop,
        &inner_specs,
        &unified_faces,
        solid_id,
        cap_ends,
    );

    Ok(solid_id)
}

/// Resolve (or mint) the persistent-id of a base-loop edge, deriving from the
/// base face PID + a stable per-edge label when the edge has no upstream PID.
fn extrude_edge_pid(
    model: &mut BRepModel,
    edge_id: crate::primitives::edge::EdgeId,
    base_face_pid: crate::primitives::persistent_id::PersistentId,
    label: &str,
) -> crate::primitives::persistent_id::PersistentId {
    use crate::primitives::persistent_id::{PersistentId, Role};
    if let Some(p) = model.edge_pid(edge_id) {
        return p;
    }
    let p = PersistentId::derive(
        &[base_face_pid],
        "face_edge",
        &Role::Generic {
            source_pid: base_face_pid,
            label: label.to_string(),
        },
    );
    model.set_edge_pid(edge_id, p);
    p
}

/// Assign persistent-id lineage to a fresh extrusion's output (#11, slice 40-C).
///
/// `unified_faces` is built in a fixed order — `[bottom cap]`, outer side faces
/// (one per outer-loop edge, in order), inner side faces (per inner loop), then
/// `[top cap]` — so each output face's role + parent are recoverable by position.
/// The bottom cap IS the base face (same id) and keeps its PID; the top cap and
/// sides derive from the base face PID via their [`Role`].
fn assign_fresh_extrude_pids(
    model: &mut BRepModel,
    base_face_id: FaceId,
    outer_loop: &crate::primitives::r#loop::Loop,
    inner_specs: &[(crate::primitives::r#loop::Loop, ExtrusionLoopTopology)],
    unified_faces: &[FaceId],
    solid_id: SolidId,
    cap_ends: bool,
) {
    use crate::primitives::persistent_id::{PersistentId, Role};

    // Parent = the base face PID; mint a root if the base face had none.
    let fp = match model.face_pid(base_face_id) {
        Some(p) => p,
        None => {
            let seed = model.next_root_seed("extrude_base_face");
            PersistentId::root(&seed)
        }
    };
    model.set_face_pid(base_face_id, fp);

    // Solid PID derives from the base face PID.
    let solid_pid = PersistentId::derive(
        &[fp],
        "extrude_face",
        &Role::Generic {
            source_pid: fp,
            label: "solid".to_string(),
        },
    );
    model.set_solid_pid(solid_id, solid_pid);

    // Guard: only walk the side correspondence when the face set matches the
    // expected structure (so an unexpected build never mislabels). Caps + solid
    // are assigned regardless.
    let n_caps = if cap_ends { 2 } else { 0 };
    let n_sides: usize = outer_loop.edges.len()
        + inner_specs
            .iter()
            .map(|(l, _)| l.edges.len())
            .sum::<usize>();

    let mut cursor = 0usize;
    if cap_ends {
        // unified_faces[0] is the base face (bottom cap) — keeps `fp`.
        cursor += 1;
    }

    if unified_faces.len() == n_sides + n_caps {
        for (i, &edge_id) in outer_loop.edges.iter().enumerate() {
            if let Some(&face) = unified_faces.get(cursor) {
                let epid = extrude_edge_pid(model, edge_id, fp, &format!("o{i}"));
                let fpid = PersistentId::derive(
                    &[fp],
                    "extrude_face",
                    &Role::ExtrudeSide {
                        base_edge_pid: epid,
                    },
                );
                model.set_face_pid(face, fpid);
            }
            cursor += 1;
        }
        for (li, (inner_loop, _)) in inner_specs.iter().enumerate() {
            for (i, &edge_id) in inner_loop.edges.iter().enumerate() {
                if let Some(&face) = unified_faces.get(cursor) {
                    let epid = extrude_edge_pid(model, edge_id, fp, &format!("i{li}_{i}"));
                    let fpid = PersistentId::derive(
                        &[fp],
                        "extrude_face",
                        &Role::ExtrudeSide {
                            base_edge_pid: epid,
                        },
                    );
                    model.set_face_pid(face, fpid);
                }
                cursor += 1;
            }
        }
    }

    // Top cap is the last face.
    if cap_ends {
        if let Some(&top) = unified_faces.last() {
            if top != base_face_id {
                let fpid = PersistentId::derive(&[fp], "extrude_face", &Role::ExtrudeCapEnd);
                model.set_face_pid(top, fpid);
            }
        }
    }
}

/// Build one side face per edge of `base_loop`, pushing each new `FaceId`
/// onto `out_faces`. Shared between outer and inner loop extrusion paths.
///
/// Each side face's outward direction is decided from ITS OWN adjacent
/// profile region: the loop's traversal-ordered Newell normal `N` is
/// computed once, and each wall's outward target is the local
/// `traversal_tangent × N`, negated for inner (hole) loops — so a hole
/// wall's oriented outward normal points into the hole, away from the
/// surrounding solid material. This is exact for any simple planar
/// profile; the previous global-centroid heuristic misoriented walls of
/// non-convex profiles (Family 4.5). The context is passed to
/// `create_side_face_shared` which hands the computed target to
/// `orient_face_for_outward` to pick the correct `FaceOrientation`.
/// Sample a point on an edge's underlying curve at fraction `f` of its
/// parameter sub-range. Unlike reading the edge's endpoint vertices, this
/// is correct for a closed curved edge (e.g. a full-circle loop, whose
/// single start==end seam vertex would otherwise collapse the geometry to
/// one point). For a straight `Line` edge it reduces to linear interpolation.
fn sample_edge_point(model: &BRepModel, edge_id: EdgeId, f: f64) -> OperationResult<Point3> {
    let edge = model
        .edges
        .get(edge_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?;
    let curve = model
        .curves
        .get(edge.curve_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Curve not found".to_string()))?;
    let r = edge.param_range;
    let t = r.start + f * (r.end - r.start);
    curve
        .point_at(t)
        .map_err(|e| OperationError::NumericalError(format!("edge point_at failed: {:?}", e)))
}

/// Sample a loop's edge CURVES into a dense world-space polygon. A closed
/// curved boundary (e.g. a one-edge `Circle` loop, whose start==end seam is
/// its only vertex) is thereby represented by many points instead of a single
/// vertex — which is what a vertex-only winding-number test degrades to (it
/// returns 0 for any loop with < 3 vertices). `per_edge` samples are taken at
/// `f ∈ [0, 1)` per edge so shared endpoints aren't duplicated.
fn sample_loop_polygon(
    model: &BRepModel,
    lp: &Loop,
    per_edge: usize,
) -> OperationResult<Vec<Point3>> {
    let mut pts = Vec::with_capacity(lp.edges.len() * per_edge.max(1));
    for &edge_id in &lp.edges {
        for k in 0..per_edge.max(1) {
            let f = k as f64 / per_edge.max(1) as f64;
            pts.push(sample_edge_point(model, edge_id, f)?);
        }
    }
    Ok(pts)
}

/// Winding-number point-in-polygon on a pre-sampled world-space polygon,
/// projected to the coordinate plane whose dominant axis is `normal`. Mirrors
/// `Loop::winding_number` but operates on sampled points so curved loops test
/// correctly.
fn point_in_sampled_polygon(point: &Point3, polygon: &[Point3], normal: &Vector3) -> bool {
    if polygon.len() < 3 {
        return false;
    }
    let an = normal.abs();
    let (u, v) = if an.x > an.y && an.x > an.z {
        (1usize, 2usize)
    } else if an.y > an.z {
        (0usize, 2usize)
    } else {
        (0usize, 1usize)
    };
    let comp = |p: &Point3, i: usize| [p.x, p.y, p.z][i];
    let (pu, pv) = (comp(point, u), comp(point, v));
    let mut winding = 0.0;
    for i in 0..polygon.len() {
        let a = &polygon[i];
        let b = &polygon[(i + 1) % polygon.len()];
        let (au, av) = (comp(a, u) - pu, comp(a, v) - pv);
        let (bu, bv) = (comp(b, u) - pu, comp(b, v) - pv);
        winding += (au * bv - bu * av).atan2(au * bu + av * bv);
    }
    (winding / (2.0 * std::f64::consts::PI)).abs() > 0.5
}

fn build_loop_side_faces(
    model: &mut BRepModel,
    base_loop: &Loop,
    topology: &ExtrusionLoopTopology,
    out_faces: &mut Vec<FaceId>,
) -> OperationResult<()> {
    let bottom_endpoints: Vec<(VertexId, VertexId, bool)> = base_loop
        .edges
        .iter()
        .map(|&edge_id| {
            model
                .edges
                .get(edge_id)
                .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))
                .map(|e| (e.start_vertex, e.end_vertex, e.orientation.is_forward()))
        })
        .collect::<OperationResult<Vec<_>>>()?;

    if base_loop.edges.len() != topology.top_edges.len() {
        return Err(OperationError::InvalidGeometry(
            "Top edge count does not match base loop".to_string(),
        ));
    }
    if base_loop.edges.len() != base_loop.orientations.len() {
        return Err(OperationError::InvalidGeometry(
            "Loop orientations length mismatch".to_string(),
        ));
    }

    // Compute the loop centroid — the reference point for outward-target
    // direction at every wall along this loop. For an outer loop the centroid
    // lies inside the solid material so (edge_mid - centroid) points outward.
    // For an inner (hole) loop the centroid lies inside the void so
    // (edge_mid - centroid) points INTO the surrounding material and must be
    // flipped.
    //
    // The samples come from the edge CURVES (several interior parameters each),
    // not the loop vertices. A vertex-centroid collapses for a closed curved
    // edge — a single full-circle loop has one start==end seam vertex, so its
    // vertex-centroid would sit ON the seam and (edge_mid - centroid) would be
    // zero, degrading the wall orientation to an arbitrary fallback. Curve
    // sampling yields the true interior centroid (the circle centre for a
    // circle) and the correct radial outward direction. For straight-edge
    // polygons the samples lie along the edges and reproduce an interior
    // centroid, so the orientation sign is unchanged.
    let (mut cx, mut cy, mut cz) = (0.0, 0.0, 0.0);
    let mut sample_count = 0.0_f64;
    for &edge_id in &base_loop.edges {
        for &f in &[0.25_f64, 0.5, 0.75] {
            let p = sample_edge_point(model, edge_id, f)?;
            cx += p.x;
            cy += p.y;
            cz += p.z;
            sample_count += 1.0;
        }
    }
    if sample_count == 0.0 {
        return Err(OperationError::InvalidGeometry(
            "Loop has no edges".to_string(),
        ));
    }
    let centroid =
        crate::math::Point3::new(cx / sample_count, cy / sample_count, cz / sample_count);
    let inner_sign = match base_loop.loop_type {
        crate::primitives::r#loop::LoopType::Inner => -1.0,
        _ => 1.0,
    };

    // Traversal-ordered Newell normal of the loop — the axis about which
    // the loop, walked in stored edge order with stored orientations,
    // winds counter-clockwise. Exact (signed-area vector) for any simple
    // planar loop, convex or not; this is what lets each wall's outward
    // direction be decided from its OWN adjacent region (tangent × N)
    // instead of the global-centroid heuristic, which misjudges walls of
    // non-convex profiles (Family 4.5: the L-shaped profile's two notch
    // walls came out flipped because the centroid sits outside the
    // material near the reflex corner). Samples come from the edge
    // CURVES so a single-full-circle loop contributes a real polygon,
    // and each edge's samples are appended in TRAVERSAL order (curve
    // parameter direction reconciled through both the loop orientation
    // and the edge's orientation relative to its curve) so the winding
    // sign is trustworthy. Newell's sum is translation-invariant, so no
    // recentring is needed.
    let newell_normal: Option<Vector3> = {
        const SAMPLES_PER_EDGE: usize = 8;
        let mut polygon: Vec<Point3> = Vec::with_capacity(base_loop.edges.len() * SAMPLES_PER_EDGE);
        for (i, &edge_id) in base_loop.edges.iter().enumerate() {
            let curve_forward = base_loop.orientations[i] == bottom_endpoints[i].2;
            for k in 0..SAMPLES_PER_EDGE {
                let f_traversal = k as f64 / SAMPLES_PER_EDGE as f64;
                let f = if curve_forward {
                    f_traversal
                } else {
                    1.0 - f_traversal
                };
                polygon.push(sample_edge_point(model, edge_id, f)?);
            }
        }
        let mut newell = Vector3::ZERO;
        for i in 0..polygon.len() {
            let a = polygon[i];
            let b = polygon[(i + 1) % polygon.len()];
            let av = Vector3::new(a.x, a.y, a.z);
            let bv = Vector3::new(b.x, b.y, b.z);
            newell = newell + av.cross(&bv);
        }
        newell.normalize().ok()
    };

    let orientation_ctx = WallOrientationContext {
        centroid,
        newell_normal,
        inner_sign,
    };

    for (i, &bottom_edge_id) in base_loop.edges.iter().enumerate() {
        let bottom_forward = base_loop.orientations[i];
        let (raw_start, raw_end, edge_orientation_forward) = bottom_endpoints[i];
        let (loop_start, loop_end) = if bottom_forward {
            (raw_start, raw_end)
        } else {
            (raw_end, raw_start)
        };
        // Loop traversal runs along increasing curve parameter iff the
        // loop walks the edge start→end AND the edge follows its curve,
        // or both are reversed.
        let curve_forward = bottom_forward == edge_orientation_forward;

        // The wall's outward direction is derived inside
        // `create_side_face_shared` from THIS wall's own adjacent profile
        // region (traversal tangent × loop Newell normal, flipped for
        // hole loops), sampled co-located with the orientation normal;
        // the centroid rides along only for the Cylinder-wall and
        // degenerate fallbacks (EXTRUDE-CYL-MESH-INVERTED).
        let side_face = create_side_face_shared(
            model,
            bottom_edge_id,
            bottom_forward,
            loop_start,
            loop_end,
            topology.top_edges[i],
            topology,
            &orientation_ctx,
            curve_forward,
        )?;
        out_faces.push(side_face);
    }

    Ok(())
}

/// Validate that every inner loop of `base_face` lies inside the outer
/// loop. Uses each inner loop's vertex centroid as the sample point and
/// `Loop::contains_point` (winding-number) on the outer loop, projected
/// in the dominant-axis plane of the face's surface normal.
///
/// **Limitation:** the centroid may fall outside a highly concave inner
/// loop. For the production case (rectangles, circles approximated as
/// regular polygons, simple polygons emitted by `detect_regions`), all
/// loops are star-shaped relative to their centroid and the test is
/// reliable. Pathological non-star-shaped inner loops can produce false
/// rejections — refine the sampling strategy if that case ever arises.
fn validate_inner_loops_inside_outer(model: &BRepModel, base_face: &Face) -> OperationResult<()> {
    if base_face.inner_loops.is_empty() {
        return Ok(());
    }

    let outer_loop = model.loops.get(base_face.outer_loop).ok_or_else(|| {
        OperationError::InvalidGeometry(
            "Outer loop not found during inner-loop validation".to_string(),
        )
    })?;

    let surface = model.surfaces.get(base_face.surface_id).ok_or_else(|| {
        OperationError::InvalidGeometry(
            "Surface not found during inner-loop validation".to_string(),
        )
    })?;
    let (u_bounds, v_bounds) = surface.parameter_bounds();
    let u_mid = 0.5 * (u_bounds.0 + u_bounds.1);
    let v_mid = 0.5 * (v_bounds.0 + v_bounds.1);
    let surface_normal = surface
        .normal_at(u_mid, v_mid)
        .map_err(|e| OperationError::NumericalError(format!("Surface normal failed: {:?}", e)))?;

    // Sample the outer boundary from its edge curves so a circular outer loop
    // (one `Circle` edge, single seam vertex) is a real polygon for the
    // winding-number test rather than a degenerate point. #24: extruded
    // circles are now single analytic edges, so the old vertex-only
    // `Loop::contains_point` returned 0 winding (< 3 vertices) and rejected
    // every hole inside a round boss/flange.
    let outer_polygon = sample_loop_polygon(model, outer_loop, 24)?;

    for &inner_loop_id in &base_face.inner_loops {
        let inner_loop = model
            .loops
            .get(inner_loop_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Inner loop not found".to_string()))?;

        // Inner-loop centroid from curve samples, not vertices: a circular
        // hole's lone seam vertex sits ON the rim, not at the centre.
        let inner_samples = sample_loop_polygon(model, inner_loop, 12)?;
        if inner_samples.is_empty() {
            return Err(OperationError::InvalidGeometry(
                "Inner loop has no edges".to_string(),
            ));
        }
        let n = inner_samples.len() as f64;
        let (mut cx, mut cy, mut cz) = (0.0, 0.0, 0.0);
        for p in &inner_samples {
            cx += p.x;
            cy += p.y;
            cz += p.z;
        }
        let centroid = Point3::new(cx / n, cy / n, cz / n);

        if !point_in_sampled_polygon(&centroid, &outer_polygon, &surface_normal) {
            return Err(OperationError::InvalidGeometry(format!(
                "Inner loop {} centroid is not inside the outer loop",
                inner_loop_id
            )));
        }
    }

    Ok(())
}

/// Create a unified extrusion with draft angle, twist, and/or end scale.
///
/// Replaces the parent solid's shell with a new one that removes the extruded
/// base face and adds side + top faces computed via the complex transformation
/// pipeline (draft radial offset, twist rotation, end scale).
///
/// **This path does not weld and is currently refused by
/// `require_closed_shell`.** It builds each ring of walls with
/// `create_quad_face`, which mints all four of its edges from vertices via
/// `create_straight_edge` — a function that never reuses an existing edge.
/// So no wall shares an edge with the host below it, with the ring's own
/// neighbours, or with the top cap: the shell is a face soup that happens
/// to close up geometrically. `extrude_face` therefore returns a typed
/// `InvalidBRep` refusal for draft/twist/taper on a face of an existing
/// solid rather than handing back a solid that fails its own certificate.
/// Making it weld means building the rings through
/// `build_extrusion_loop_topology` / `build_loop_side_faces` (which thread
/// shared `VertexId`/`EdgeId`s through every seam) once per step, so each
/// intermediate ring becomes the next step's base loop. That is a rewrite
/// of the loop body, not a patch. Unreachable from REST — no endpoint sets
/// draft, twist, or end scale on `face/extrude`.
fn create_complex_unified_extrusion(
    model: &mut BRepModel,
    parent_solid_id: SolidId,
    base_face: &Face,
    base_face_id: FaceId,
    options: &ExtrudeOptions,
) -> OperationResult<SolidId> {
    let direction = options.direction.normalize().map_err(|e| {
        OperationError::NumericalError(format!("Direction normalization failed: {:?}", e))
    })?;

    let parent_solid = model
        .solids
        .get(parent_solid_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Parent solid not found".to_string()))?
        .clone();

    let parent_shell = model
        .shells
        .get(parent_solid.outer_shell)
        .ok_or_else(|| OperationError::InvalidGeometry("Parent shell not found".to_string()))?
        .clone();

    // Clone all faces from parent EXCEPT the base face being extruded
    let mut unified_faces = deep_clone_faces(model, &parent_shell.faces, &[base_face_id])?;

    // Get base loop vertices
    let base_loop = model
        .loops
        .get(base_face.outer_loop)
        .ok_or_else(|| OperationError::InvalidGeometry("Loop not found".to_string()))?
        .clone();

    let mut prev_vertices: Vec<VertexId> = Vec::new();
    for &edge_id in &base_loop.edges {
        let edge = model
            .edges
            .get(edge_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?;
        prev_vertices.push(edge.start_vertex);
    }

    // Compute face centroid for radial draft offset
    let face_centroid = {
        let mut cx = 0.0;
        let mut cy = 0.0;
        let mut cz = 0.0;
        let mut count = 0usize;
        for &vid in &prev_vertices {
            if let Some(v) = model.vertices.get(vid) {
                cx += v.position[0];
                cy += v.position[1];
                cz += v.position[2];
                count += 1;
            }
        }
        if count == 0 {
            return Err(OperationError::InvalidGeometry(
                "Face has no valid vertices for centroid computation".to_string(),
            ));
        }
        let n = count as f64;
        Point3::new(cx / n, cy / n, cz / n)
    };

    // Steps: more for twist (smooth approximation), fewer otherwise
    let num_steps = if options.twist_angle.abs() > 1e-10 {
        10
    } else {
        1
    };
    let step_distance = options.distance / num_steps as f64;
    let step_twist = options.twist_angle / num_steps as f64;
    let step_scale = (options.end_scale - 1.0) / num_steps as f64;
    let step_draft_tan = options.draft_angle.tan();

    for step in 1..=num_steps {
        let current_distance = step_distance * step as f64;
        let current_twist = step_twist * step as f64;
        let current_scale = 1.0 + step_scale * step as f64;
        let current_draft_offset = current_distance * step_draft_tan;

        let translation = Matrix4::from_translation(&(direction * current_distance));
        let rotation = if options.twist_angle.abs() > 1e-10 {
            Matrix4::from_axis_angle(&direction, current_twist).map_err(|e| {
                OperationError::NumericalError(format!("Rotation matrix failed: {:?}", e))
            })?
        } else {
            Matrix4::IDENTITY
        };
        let scaling = Matrix4::uniform_scale(current_scale);
        let transform = translation * rotation * scaling;

        let mut current_vertices = Vec::new();
        for &vertex_id in &prev_vertices {
            let vertex = model
                .vertices
                .get(vertex_id)
                .ok_or_else(|| OperationError::InvalidGeometry("Vertex not found".to_string()))?;
            let mut pos = Point3::from(vertex.position);

            // Draft: offset radially from centroid in plane perpendicular to direction
            if options.draft_angle.abs() > 1e-10 {
                let to_vertex = pos - face_centroid;
                let radial = to_vertex - direction * to_vertex.dot(&direction);
                let radial_dir = radial.normalize().unwrap_or(Vector3::X);
                pos += radial_dir * current_draft_offset;
            }

            let transformed_pos = transform.transform_point(&pos);
            let new_vertex =
                model
                    .vertices
                    .add(transformed_pos.x, transformed_pos.y, transformed_pos.z);
            current_vertices.push(new_vertex);
        }

        // Side faces between prev and current rings
        for i in 0..prev_vertices.len() {
            let next_i = (i + 1) % prev_vertices.len();
            let face_id = create_quad_face(
                model,
                prev_vertices[i],
                prev_vertices[next_i],
                current_vertices[next_i],
                current_vertices[i],
            )?;
            unified_faces.push(face_id);
        }

        prev_vertices = current_vertices;
    }

    // Cap the top
    if options.cap_ends {
        let top_face = create_face_from_vertices(model, &prev_vertices)?;
        unified_faces.push(top_face);
    }

    // Build unified shell and update parent
    let mut unified_shell = Shell::new(0, ShellType::Closed);
    for &fid in &unified_faces {
        unified_shell.add_face(fid);
    }
    let unified_shell_id = model.shells.add(unified_shell);

    if let Some(parent) = model.solids.get_mut(parent_solid_id) {
        parent.outer_shell = unified_shell_id;
        Ok(parent_solid_id)
    } else {
        let solid = Solid::new(0, unified_shell_id);
        let solid_id = model.solids.add(solid);
        Ok(solid_id)
    }
}

/// Extrude a wire/profile to create a solid
pub fn extrude_profile(
    model: &mut BRepModel,
    profile_edges: Vec<EdgeId>,
    options: ExtrudeOptions,
) -> OperationResult<SolidId> {
    // F2-δ pre-flight on the profile edges. The inner `extrude_face`
    // call adds its own pre-flight on the synthesized face.
    if options.common.validate_before {
        lifecycle::validate_can_apply(
            model,
            OpSpec::ExtrudeProfile {
                profile_edges: &profile_edges,
            },
        )?;
    }

    // F2-δ rollback wrapper. `create_face_from_profile` mutates the
    // edge/loop/face stores before `extrude_face` is called; without
    // an outer snapshot, a failed profile-to-face step would leave
    // orphaned topology even though the user-observable op failed.
    // Weld only to this operation's operands and what it makes: never to a
    // coincident vertex of another part (lifecycle::operand_vertices).
    let operands = lifecycle::operand_vertices(
        model,
        &OpSpec::ExtrudeProfile {
            profile_edges: &profile_edges,
        },
    );
    lifecycle::with_rollback_scoped(model, operands, move |model| {
        let face_id = create_face_from_profile(model, profile_edges)?;
        extrude_face(model, face_id, options)
    })
}

/// Extrude a closed world-space polygon (the loop closes implicitly from the
/// last point back to the first) into a solid.
///
/// Each polygon corner becomes a vertex via `add_or_find` under `tolerance`,
/// each side a `Line` edge, and the loop is extruded by [`extrude_profile`].
/// This is the single implementation behind `POST /api/geometry/extrude` and
/// the timeline's `extrude_polygon` replay arm: the handler records the
/// polygon itself (the profile face this builds is transient and never
/// recorded), and replay rebuilds it here, so live and replay cannot drift.
///
/// Two consecutive corners that collapse to one vertex under `tolerance` are
/// refused as [`OperationError::InvalidInput`] on `profile`, and every store
/// mutation is rolled back.
pub fn extrude_polygon(
    model: &mut BRepModel,
    profile: &[Point3],
    options: ExtrudeOptions,
    tolerance: crate::math::Tolerance,
) -> OperationResult<SolidId> {
    use crate::primitives::curve::Line;

    let points = profile.to_vec();
    // Weld only to this operation's operands and what it makes: never to a
    // coincident vertex of another part (lifecycle::operand_vertices).
    let operands = Some(std::collections::HashSet::new());
    lifecycle::with_rollback_scoped(model, operands, move |model| {
        let mut profile_edges = Vec::with_capacity(points.len());
        for i in 0..points.len() {
            let p_start = points[i];
            let p_end = points[(i + 1) % points.len()];
            let v_start =
                model
                    .vertices
                    .add_or_find(p_start.x, p_start.y, p_start.z, tolerance.distance());
            let v_end = model
                .vertices
                .add_or_find(p_end.x, p_end.y, p_end.z, tolerance.distance());
            if v_start == v_end {
                return Err(OperationError::InvalidInput {
                    parameter: "profile".to_string(),
                    expected: "consecutive points that stay distinct vertices".to_string(),
                    received: format!(
                        "profile[{i}] and profile[{}] collapse to the same vertex under tolerance {}",
                        (i + 1) % points.len(),
                        tolerance.distance()
                    ),
                });
            }
            let curve_id = model.curves.add(Box::new(Line::new(p_start, p_end)));
            let edge = Edge::new(
                0,
                v_start,
                v_end,
                curve_id,
                EdgeOrientation::Forward,
                ParameterRange::new(0.0, 1.0),
            );
            profile_edges.push(model.edges.add(edge));
        }
        extrude_profile(model, profile_edges, options)
    })
}

/// Create a straight line edge between two vertices
fn create_straight_edge(
    model: &mut BRepModel,
    start_vertex: VertexId,
    end_vertex: VertexId,
) -> OperationResult<EdgeId> {
    use crate::primitives::curve::Line;

    let start = model
        .vertices
        .get(start_vertex)
        .ok_or_else(|| OperationError::InvalidGeometry("Start vertex not found".to_string()))?;
    let end = model
        .vertices
        .get(end_vertex)
        .ok_or_else(|| OperationError::InvalidGeometry("End vertex not found".to_string()))?;

    let line = Line::new(Point3::from(start.position), Point3::from(end.position));
    let curve_id = model.curves.add(Box::new(line));

    let edge = Edge::new_auto_range(
        0, // Will be assigned by store
        start_vertex,
        end_vertex,
        curve_id,
        EdgeOrientation::Forward,
    );
    let edge_id = model.edges.add(edge);

    Ok(edge_id)
}

/// The ends of a curve that is one straight segment: a `Line`, or the piece of
/// a `Polyline` one of its edges runs over.
fn straight_ends(curve: &dyn Curve) -> Option<(Point3, Point3)> {
    use crate::primitives::curve::{Line, Polyline};
    let any = curve.as_any();
    let straight_polyline = any
        .downcast_ref::<Polyline>()
        .is_some_and(|p| p.is_linear(crate::math::Tolerance::default()));
    if !any.is::<Line>() && !straight_polyline {
        return None;
    }
    let range = curve.parameter_range();
    Some((
        curve.point_at(range.start).ok()?,
        curve.point_at(range.end).ok()?,
    ))
}

/// The surface between two edges: a cylinder or a plane where that is what it
/// is, else a ruled surface.
fn create_ruled_surface(
    model: &mut BRepModel,
    bottom_edge: EdgeId,
    top_edge: EdgeId,
) -> OperationResult<Box<dyn Surface>> {
    // Get the two curves
    let bottom_edge_data = model
        .edges
        .get(bottom_edge)
        .ok_or_else(|| OperationError::InvalidGeometry("Bottom edge not found".to_string()))?;
    let top_edge_data = model
        .edges
        .get(top_edge)
        .ok_or_else(|| OperationError::InvalidGeometry("Top edge not found".to_string()))?;

    let bottom_range = bottom_edge_data.param_range;
    let top_range = top_edge_data.param_range;

    let bottom_curve_full = model
        .curves
        .get(bottom_edge_data.curve_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Bottom curve not found".to_string()))?;
    let top_curve_full = model
        .curves
        .get(top_edge_data.curve_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Top curve not found".to_string()))?;

    // Detect the canonical "extruded full-circle" case (e.g. extruding a
    // cylinder cap, the bottom face of a cone, or any closed-disk profile)
    // and emit a Cylinder primitive instead of a generic RuledSurface.
    //
    // Why: the 4-edge "cut rectangle" loop produced by `create_side_face_shared`
    // for a closed-circle base (start_vertex == end_vertex, both vertical
    // seam edges collapsed to the same EdgeId) matches `cylinder_primitive`'s
    // lateral-face topology exactly. RuledSurface would route to
    // `tessellate_generic_face`, whose UV-grid + winding-number test fails
    // on closed-circle boundaries because the 2D loop projection wraps the
    // parameter space — the side face emits zero triangles and the user
    // sees the cone/disk caps but no cylindrical wall between them.
    // Cylinder routes to the cache-based curved-CDT tessellation path,
    // which shares the seam-circle samples with the caps and tessellates
    // the lateral watertight (CDT-γ.3).
    //
    // Detection runs on the underlying full curves: a closed-disk profile
    // registers one Circle and one edge with `param_range = [0, 1]`, so
    // the full curve IS the circle. Sub-range edges on a full-sweep arc
    // would mean a partial-arc side face (e.g. a fillet rail), which
    // should NOT collapse to a Cylinder — guarded by the unit-range check.
    let bottom_full_range = bottom_curve_full.parameter_range();
    let top_full_range = top_curve_full.parameter_range();
    let covers_full = |edge: ParameterRange, full: ParameterRange| -> bool {
        (edge.start - full.start).abs() < 1e-9 && (edge.end - full.end).abs() < 1e-9
    };
    if covers_full(bottom_range, bottom_full_range) && covers_full(top_range, top_full_range) {
        if let Some(cyl) = try_build_cylinder_from_circles(bottom_curve_full, top_curve_full) {
            return Ok(Box::new(cyl));
        }
        // Partial-arc walls (SKETCH-DCM #45 follow-ups B, item 3):
        // coaxial equal-radius PARTIAL arcs displaced along their
        // common normal collapse to a TRUE trimmed `Cylinder` face —
        // seam-aligned `ref_dir` + `angle_limits` = the arc's own
        // span, so the face never straddles the carrier's
        // parameterisation seam (the EXTRUDE-CYL-MESH-INVERTED trap
        // class) and STEP maps the wall as `CYLINDRICAL_SURFACE`.
        if let Some(cyl) = try_build_cylinder_from_arcs(bottom_curve_full, top_curve_full) {
            return Ok(Box::new(cyl));
        }
    }

    // Build a real ruled surface S(u,v) = (1-v)·C1(u) + v·C2(u) using
    // **per-edge sub-curves** extracted via `Curve::subcurve`, not the
    // raw underlying curves.
    //
    // Why subcurve, not clone_box: the polyline-cutter pattern registers
    // a single shared `Polyline` curve once and creates N edges each
    // referencing it via `param_range = [i/N, (i+1)/N]`. Cloning the full
    // curve makes each side face's `RuledSurface` span the entire polyline
    // (a wrap-around prism surface) instead of a single planar facet.
    // Downstream surface-surface intersection then fails:
    //   - The default `Surface::is_planar` samples 11×11 normals; the
    //     curve's `point_at` clamps out-of-range `t` to the carrier
    //     range, producing degenerate plateaus on either side where
    //     `RuledSurface::evaluate_full` computes `du = ZERO` and falls
    //     back to `Vector3::Z`. That fake reference normal disagrees
    //     with the interior sample normals, so `is_planar` returns
    //     false.
    //   - `analytical_surface_kind` then routes to
    //     `march_surface_intersection`, which cannot find clean line
    //     intersections in multi-facet topology and returns None.
    // The visible symptom is that boolean Difference of a polyline-
    // extruded cutter through a box drops every cutter-side × box-top
    // intersection and the resulting topology is corrupt.
    //
    // For per-edge `Line` / `Circle` / full-sweep `Arc` curves with
    // unit range this is a near no-op (`Line::subcurve(0, 1)` rebuilds
    // an equivalent line). For the shared-Polyline pattern it slices
    // to a single segment, restoring a clean planar quadrilateral.
    use crate::primitives::surface::RuledSurface;
    let bottom_curve = bottom_curve_full
        .subcurve(bottom_range.start, bottom_range.end)
        .map_err(|e| {
            OperationError::NumericalError(format!(
                "Bottom subcurve extraction failed (edge {}, range [{}, {}]): {:?}",
                bottom_edge, bottom_range.start, bottom_range.end, e
            ))
        })?;
    let top_curve = top_curve_full
        .subcurve(top_range.start, top_range.end)
        .map_err(|e| {
            OperationError::NumericalError(format!(
                "Top subcurve extraction failed (edge {}, range [{}, {}]): {:?}",
                top_edge, top_range.start, top_range.end, e
            ))
        })?;
    // Coaxial arcs of two sizes: only a copy drawn to scale is one.
    if let Some(cone) = try_build_cone(&*bottom_curve, &*top_curve) {
        return Ok(Box::new(cone));
    }
    // An edge over part of an arc: its wall is the cylinder's own strip.
    if let Some(cyl) = try_build_cylinder_from_arcs(&*bottom_curve, &*top_curve) {
        return Ok(Box::new(cyl));
    }
    // A STRAIGHT wall — both rails straight (a box/prism side, or one segment
    // of a polyline-extruded profile), all four corners on one plane — IS a
    // plane, and is stored as one: a flat `RuledSurface` has no exact split or
    // coincident-face handling (two sketch-extruded boxes joined non-manifold),
    // and the general boolean takes no `RuledSurface`. Corners off one plane
    // (a twisted wall) are ruled.
    if let (Some((b0, b1)), Some((t0, t1))) =
        (straight_ends(&*bottom_curve), straight_ends(&*top_curve))
    {
        use crate::primitives::surface::Plane;
        if let Ok(normal) = (b1 - b0).cross(&(t0 - b0)).normalize() {
            if (t1 - b0).dot(&normal).abs() <= crate::math::Tolerance::default().distance() {
                if let Ok(plane) = Plane::from_point_normal(b0, normal) {
                    return Ok(Box::new(plane));
                }
            }
        }
    }

    let surface = RuledSurface::new(bottom_curve, top_curve);
    Ok(Box::new(surface))
}

/// Extract `(center, axis, radius)` from a curve if it represents a full
/// circle. Handles both `Circle` (which wraps `Arc` internally) and `Arc`
/// with `sweep_angle ≈ 2π`. Returns None for partial arcs, lines, NURBS,
/// or anything else.
fn full_circle_params(curve: &dyn Curve) -> Option<(Point3, Vector3, f64)> {
    use crate::math::consts;
    let any = curve.as_any();
    if let Some(c) = any.downcast_ref::<Circle>() {
        return Some((c.center(), c.normal(), c.radius()));
    }
    if let Some(a) = any.downcast_ref::<Arc>() {
        if (a.sweep_angle.abs() - consts::TWO_PI).abs() < 1e-9 {
            return Some((a.center, a.normal, a.radius));
        }
    }
    None
}

/// If the bottom and top curves are coaxial full circles of equal radius,
/// build a finite `Cylinder` whose axis goes from the bottom center to
/// the top center. Returns None if the geometry doesn't match — the
/// caller falls back to a generic ruled surface.
fn try_build_cylinder_from_circles(
    bottom_curve: &dyn Curve,
    top_curve: &dyn Curve,
) -> Option<Cylinder> {
    let (b_center, b_axis, b_radius) = full_circle_params(bottom_curve)?;
    let (t_center, t_axis, t_radius) = full_circle_params(top_curve)?;

    // Same radius (numerically). Different radii would be a cone, which
    // we don't synthesise here — a generic ruled surface still draws
    // correctly for cones because the cone tessellator isn't involved.
    if (b_radius - t_radius).abs() > 1e-9 {
        return None;
    }

    // Axes must be parallel (translation along axis is the only transform
    // build_extrusion_loop_topology applies, so this is essentially
    // always true for our caller — but verifying is cheap).
    let b_axis_n = b_axis.normalize().ok()?;
    let t_axis_n = t_axis.normalize().ok()?;
    if b_axis_n.dot(&t_axis_n).abs() < 1.0 - 1e-9 {
        return None;
    }

    // The line from bottom center to top center must be parallel to the
    // axis. Otherwise the boundary circles aren't coaxial and a cylinder
    // doesn't fit (e.g. an oblique extrusion of a circle).
    let centers = t_center - b_center;
    let centers_len = centers.magnitude();
    if centers_len < 1e-12 {
        // Degenerate (zero-height) extrusion — shouldn't happen because
        // distance is validated upstream, but bail safely if it does.
        return None;
    }
    let centers_n = centers.normalize().ok()?;
    if centers_n.dot(&b_axis_n).abs() < 1.0 - 1e-9 {
        return None;
    }

    // Height is the signed projection onto the cylinder axis. Negative
    // distances are valid (the user pulled in -axis direction); the
    // Cylinder's height_limits = [0, height] still bounds the lateral
    // surface as long as height > 0 — flip when needed so the origin
    // sits at whichever circle is "lower" along the axis.
    let signed_height = centers.dot(&b_axis_n);
    let (origin, height) = if signed_height >= 0.0 {
        (b_center, signed_height)
    } else {
        (t_center, -signed_height)
    };

    let mut cyl = Cylinder::new_finite(origin, b_axis_n, b_radius, height).ok()?;

    // SEAM ALIGNMENT (SKETCH-DCM #45 follow-ups C item 3 / Slice-5
    // residual 9): the closed boundary circle's start==end vertex sits
    // at the CURVE's parametric origin (t = 0, CDT-γ.3), so the
    // surface's parametric seam (`ref_dir`, u = 0) must sit there too —
    // the same invariant `create_cylinder_topology` enforces for the
    // primitive and `try_build_cylinder_from_arcs` enforces for trimmed
    // walls. `Cylinder::new_finite` defaults `ref_dir` to
    // `axis.perpendicular()`, which is π/2 out of phase with the
    // canonical circle frame (for a +Z axis: −Y vs the circle's +X);
    // seam-locating consumers — the STEP pcurve builder's iso-u seam
    // lines (silently dropped when they lift off the true seam curve)
    // and `cylinder_rim_fillet`'s stored-`ref_dir` fallback — then read
    // the wrong azimuth. Derive the seam direction from the bottom
    // curve's own t = 0 point (radial from the axis), which is exact
    // for both `Circle` and full-sweep `Arc` carriers and translation-
    // invariant between the coaxial rails.
    let seam_point = bottom_curve
        .point_at(bottom_curve.parameter_range().start)
        .ok()?;
    let d = seam_point - b_center;
    let radial = d - b_axis_n * d.dot(&b_axis_n);
    cyl.ref_dir = radial.normalize().ok()?;
    Some(cyl)
}

/// If the bottom and top curves are coaxial equal-radius PARTIAL arcs
/// related by a translation along their common normal, build a TRIMMED
/// finite `Cylinder` (SKETCH-DCM #45 follow-ups B, item 3):
///
/// - `ref_dir` is SEAM-ALIGNED to the arc's angular-minimum endpoint,
///   and `angle_limits = [0, |sweep|]` — the face's u-range is exactly
///   the arc's own span, so it can never straddle the carrier's 0/2π
///   parameterisation seam (the EXTRUDE-CYL-MESH-INVERTED trap class)
///   and the parametric midpoint always lies ON the face (which is
///   what `orient_face_for_outward` samples).
/// - The cylinder axis keeps the ARC's normal direction; a negative
///   extrusion flips the origin to the upper arc so `height_limits`
///   stays `[0, h]` (mirrors `try_build_cylinder_from_circles`).
///
/// Returns `None` when the geometry doesn't match (different radii /
/// sweeps / non-parallel normals / oblique displacement / misaligned
/// angular ranges) — the caller falls back to the exactly-swept
/// generic ruled surface, which remains correct for those cases.
fn try_build_cylinder_from_arcs(
    bottom_curve: &dyn Curve,
    top_curve: &dyn Curve,
) -> Option<Cylinder> {
    use crate::math::consts;

    let b = bottom_curve.as_any().downcast_ref::<Arc>()?;
    let t = top_curve.as_any().downcast_ref::<Arc>()?;

    // Full-sweep arcs are the `try_build_cylinder_from_circles` case
    // (untrimmed lateral, cap-seam co-location rules of CDT-γ.3) —
    // never trim those here.
    if (b.sweep_angle.abs() - consts::TWO_PI).abs() < 1e-9
        || (t.sweep_angle.abs() - consts::TWO_PI).abs() < 1e-9
    {
        return None;
    }

    if (b.radius - t.radius).abs() > 1e-9 {
        return None;
    }
    if (b.sweep_angle - t.sweep_angle).abs() > 1e-9 {
        return None;
    }
    if (b.start_angle - t.start_angle).abs() > 1e-9 {
        return None;
    }

    // Same plane frame: parallel normals AND parallel angle references
    // (the extrude top curve is a pure translation of the bottom, so
    // both hold by construction — verified cheaply for safety).
    let n = b.normal.normalize().ok()?;
    let tn = t.normal.normalize().ok()?;
    if n.dot(&tn) < 1.0 - 1e-9 {
        return None;
    }
    let bx = b.x_axis.normalize().ok()?;
    let tx = t.x_axis.normalize().ok()?;
    if bx.dot(&tx) < 1.0 - 1e-9 {
        return None;
    }

    // The center displacement must be a translation ALONG the arcs'
    // common normal — an oblique displacement means the wall is a
    // genuinely oblique swept surface, not a cylinder patch.
    let centers = t.center - b.center;
    let centers_len = centers.magnitude();
    if centers_len < 1e-12 {
        return None;
    }
    let centers_n = centers.normalize().ok()?;
    if centers_n.dot(&n).abs() < 1.0 - 1e-9 {
        return None;
    }

    // Angular-minimum endpoint (the walk may sweep CW: sweep < 0) —
    // the seam anchor for `ref_dir`, so u ∈ [0, |sweep|].
    let theta_min = if b.sweep_angle >= 0.0 {
        b.start_angle
    } else {
        b.start_angle + b.sweep_angle
    };
    let y_axis = n.cross(&bx);
    let ref_dir = bx * theta_min.cos() + y_axis * theta_min.sin();

    let signed_height = centers.dot(&n);
    let (origin, height) = if signed_height >= 0.0 {
        (b.center, signed_height)
    } else {
        (t.center, -signed_height)
    };

    let mut cyl = Cylinder::new_finite(origin, n, b.radius, height).ok()?;
    cyl.ref_dir = ref_dir.normalize().ok()?;
    cyl.angle_limits = Some([0.0, b.sweep_angle.abs()]);
    Some(cyl)
}

/// The cone between two arcs, or two whole circles, about one axis, of one
/// sweep and two sizes; `None` for any other two. Its axis runs from the apex
/// to the larger, and its seam and angles are laid as
/// [`try_build_cylinder_from_arcs`] lays a cylinder's: from the end of the arc
/// it turns up from, over the arc's own span.
fn try_build_cone(bottom: &dyn Curve, top: &dyn Curve) -> Option<Cone> {
    fn arc(c: &dyn Curve) -> Option<&Arc> {
        let any = c.as_any();
        any.downcast_ref::<Arc>()
            .or_else(|| any.downcast_ref::<Circle>().map(Circle::arc))
    }
    let (b, t) = (arc(bottom)?, arc(top)?);
    let same = |a: f64, b: f64| (a - b).abs() <= 1e-9;
    if same(b.radius, t.radius)
        || !same(b.sweep_angle, t.sweep_angle)
        || !same(b.start_angle, t.start_angle)
    {
        return None;
    }
    let one_way = |a: &Vector3, b: &Vector3| Some(a.normalize().ok()?.dot(&b.normalize().ok()?));
    if one_way(&b.normal, &t.normal)? < 1.0 - 1e-9 || one_way(&b.x_axis, &t.x_axis)? < 1.0 - 1e-9 {
        return None;
    }
    let (large, small) = if b.radius > t.radius { (b, t) } else { (t, b) };
    let between = large.center - small.center;
    let height = between.magnitude();
    let axis = between.normalize().ok()?;
    let n = b.normal.normalize().ok()?;
    if axis.dot(&n).abs() < 1.0 - 1e-9 {
        return None;
    }
    let slope = (large.radius - small.radius) / height;
    let to_apex = small.radius / slope;
    let apex = small.center - axis * to_apex;
    let mut cone = Cone::truncated(apex, axis, slope.atan(), to_apex, to_apex + height).ok()?;
    // About its own axis, which may look against the arcs', the angles run up
    // from the arc's other end.
    let turns_up = (b.sweep_angle >= 0.0) == (axis.dot(&n) > 0.0);
    let from = if turns_up {
        b.start_angle
    } else {
        b.start_angle + b.sweep_angle
    };
    let x = b.x_axis.normalize().ok()?;
    cone.ref_dir = (x * from.cos() + n.cross(&x) * from.sin())
        .normalize()
        .ok()?;
    let sweep = b.sweep_angle.abs();
    cone.angle_limits = (!same(sweep, crate::math::consts::TWO_PI)).then_some([0.0, sweep]);
    Some(cone)
}

/// Create a face from a closed wire profile by re-deriving the host
/// plane from edge samples (Newell best-fit).
///
/// Use this entry point only when the caller does not know the host
/// plane up front. **Whenever the host plane is known a priori (sketch
/// sessions, face-of-known-surface flows, datum-anchored profiles),
/// prefer [`create_face_from_profile_with_plane`]** — it is more
/// numerically robust because it never has to recover the plane from
/// edge samples, which fails for degenerate / collinear / near-zero-
/// area / heavily-skewed polygons (Newell's accumulated normal goes to
/// `|n| < 1e-12`).
pub fn create_face_from_profile(
    model: &mut BRepModel,
    profile_edges: Vec<EdgeId>,
) -> OperationResult<FaceId> {
    // Validate that edges form a closed loop
    validate_closed_profile(model, &profile_edges)?;

    // Create loop from edges
    let mut profile_loop = Loop::new(
        0, // Will be assigned by store
        crate::primitives::r#loop::LoopType::Outer,
    );
    for &edge_id in &profile_edges {
        profile_loop.add_edge(edge_id, true);
    }
    let loop_id = model.loops.add(profile_loop);

    // Create a planar surface (assuming profile is planar)
    let surface = create_planar_surface_from_edges(model, &profile_edges)?;
    let surface_id = model.surfaces.add(surface);

    // Create face
    let face = Face::new(
        0, // Will be assigned by store
        surface_id,
        loop_id,
        FaceOrientation::Forward,
    );
    let face_id = model.faces.add(face);
    // Measure the minted face's parametric domain from its own boundary
    // loop - see `measure_and_set_face_uv_bounds`.
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face_id);

    Ok(face_id)
}

/// One extrusion region in plane-local coordinates: an outer boundary
/// polygon plus zero or more hole polygons. The polygons are already
/// materialised (arcs/circles chord-sampled); every vertex is (u, v)
/// in the frame supplied to [`extrude_polygon_regions`].
#[derive(Debug, Clone)]
pub struct PolygonRegion {
    pub outer: Vec<[f64; 2]>,
    pub holes: Vec<Vec<[f64; 2]>>,
}

/// One boundary loop of an extrusion region, in plane-local (u, v)
/// coordinates (SKETCH-DCM #45 Slice 5, spec §3.3).
///
/// `Polygon` is the materialised chord-sampled form (the legacy path,
/// and the EXPLICIT fallback for entity kinds without an analytic
/// lift — splines/ellipses). `Edges` carries typed analytic edges, so
/// face construction emits TRUE circular geometry: a full-circle loop
/// becomes one closed `Circle` edge whose extruded wall collapses to
/// an analytic `Cylinder` (the same face `create_cylinder` emits),
/// and arcs become true `Arc` boundary edges with exactly-swept
/// ruled walls.
#[derive(Debug, Clone)]
pub enum ProfileLoop {
    /// Chord-sampled polygon (legacy + explicit sampled fallback).
    Polygon(Vec<[f64; 2]>),
    /// Typed analytic edges in loop-walk order.
    Edges(Vec<crate::sketch2d::sketch_topology::ProfileEdge>),
}

/// One extrusion region: an outer boundary loop plus zero or more hole
/// loops, each independently polygonal or analytic.
#[derive(Debug, Clone)]
pub struct ProfileRegion {
    pub outer: ProfileLoop,
    pub holes: Vec<ProfileLoop>,
}

/// Build and extrude a set of polygon regions on an arbitrary plane
/// frame, Union-folding multi-region results into one solid.
///
/// Thin wrapper over [`extrude_profile_regions`] with every loop in
/// the chord-sampled `Polygon` form — kept for the legacy
/// `sketch_extrude` replay payloads and the click-draft bridge, and
/// byte-identical in behaviour to the pre-Slice-5 implementation.
pub fn extrude_polygon_regions(
    model: &mut BRepModel,
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    regions: &[PolygonRegion],
    distance: f64,
    direction: Option<Vector3>,
    tolerance: crate::math::Tolerance,
) -> OperationResult<u32> {
    let typed: Vec<ProfileRegion> = regions
        .iter()
        .map(|r| ProfileRegion {
            outer: ProfileLoop::Polygon(r.outer.clone()),
            holes: r.holes.iter().cloned().map(ProfileLoop::Polygon).collect(),
        })
        .collect();
    extrude_profile_regions(
        model, origin, u_axis, v_axis, &typed, distance, direction, tolerance,
    )
}

/// Build and extrude a set of profile regions (polygonal and/or
/// analytic loops) on an arbitrary plane frame, Union-folding
/// multi-region results into one solid.
///
/// This is the SINGLE implementation behind both the api-server's
/// sketch→solid bridges and the timeline's `sketch_extrude` replay arm
/// (2026-06-13): sketch extrudes were unreplayable because the only
/// recorded event was the kernel's `extrude_face`, whose input face
/// does not exist in a fresh replay model. Handlers record a
/// self-contained `sketch_extrude` event (frame + per-loop polygon or
/// typed-edge payload + distance) and replay rebuilds it here — one
/// code path, no drift between live behaviour and replay.
///
/// Frame: `lift(p) = origin + u_axis·p[0] + v_axis·p[1]`; the default
/// extrude direction is `u_axis × v_axis`.
///
/// Analytic full-circle loops extrude along ANY direction (SKETCH-DCM
/// #45 follow-ups B item 4): parallel to the sketch normal the wall
/// collapses to a true `Cylinder`; OBLIQUE directions seam-split the
/// circle into two half-circle arcs whose open exactly-swept ruled
/// walls are the exact oblique (elliptic-cylinder) lateral — the old
/// typed refusal (closed ruled wall = the zero-triangle tessellation
/// trap) is retired by removing the trap's precondition.
#[allow(clippy::too_many_arguments)] // Reason: mirrors extrude_polygon_regions' established frame+payload signature; bundling would churn every call site (replay, csketch, click-draft) without clarifying.
pub fn extrude_profile_regions(
    model: &mut BRepModel,
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    regions: &[ProfileRegion],
    distance: f64,
    direction: Option<Vector3>,
    tolerance: crate::math::Tolerance,
) -> OperationResult<u32> {
    extrude_profile_regions_checked(
        model, origin, u_axis, v_axis, regions, distance, direction, tolerance,
    )
    .map(|(solid, _)| solid)
}

/// [`extrude_profile_regions`], returning with the solid the check that it
/// is what the regions describe ([`crate::operations::profile_check`]):
/// one body per region, one through-hole per hole loop, and the exact
/// swept volume. A result that fails it is refused with
/// [`OperationError::ProfileMismatch`] -- a valid solid is not enough --
/// and any failure leaves `model` as it was.
///
/// Bodies that only touch along an edge, those of regions that share a corner or
/// of one outline that comes back to it, are built where the ordinary route
/// refuses, and stay bodies of their own.
#[allow(clippy::too_many_arguments)] // Reason: the same frame+payload signature as extrude_profile_regions.
pub fn extrude_profile_regions_checked(
    model: &mut BRepModel,
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    regions: &[ProfileRegion],
    distance: f64,
    direction: Option<Vector3>,
    tolerance: crate::math::Tolerance,
) -> OperationResult<(u32, crate::operations::profile_check::ProfileCheck)> {
    let mut build = |regions: &[ProfileRegion], touching: bool| {
        extrude_regions(
            model, origin, u_axis, v_axis, regions, distance, direction, tolerance, touching,
        )
    };
    build(regions, false).or_else(|refusal| {
        let bodies = crate::operations::touching::bodies_of(regions, tolerance);
        bodies.map_or(Err(refusal), |bodies| build(&bodies, true))
    })
}

/// One go of [`extrude_profile_regions_checked`], over bodies that may only touch
/// or not.
#[allow(clippy::too_many_arguments)] // Reason: the same frame+payload signature as extrude_profile_regions.
fn extrude_regions(
    model: &mut BRepModel,
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    regions: &[ProfileRegion],
    distance: f64,
    direction: Option<Vector3>,
    tolerance: crate::math::Tolerance,
    touching: bool,
) -> OperationResult<(u32, crate::operations::profile_check::ProfileCheck)> {
    use crate::operations::profile_check::{check_against_profile, predict_extrude, refusal};

    if regions.is_empty() {
        return Err(OperationError::InvalidGeometry(
            "extrude_profile_regions: no regions supplied".to_string(),
        ));
    }
    let normal = u_axis.cross(&v_axis);
    let direction = direction.unwrap_or(normal);
    // Predicted before anything is built: the profile alone decides it.
    let predicted = predict_extrude(regions, distance, direction, u_axis, v_axis)
        .map_err(|why| OperationError::InvalidGeometry(format!("extrude profile: {why}")))?;

    let snapshot = crate::primitives::snapshot::ModelSnapshot::take(model);
    let solid = match build_profile_regions_extrude(
        model, origin, u_axis, v_axis, regions, distance, direction, tolerance, touching,
    ) {
        Ok(solid) => solid,
        Err(e) => {
            snapshot.restore(model);
            return Err(e);
        }
    };
    let check = check_against_profile(model, solid, "extrude", predicted);
    if check.passed() {
        Ok((solid, check))
    } else {
        snapshot.restore(model);
        Err(refusal(check))
    }
}

/// The build behind [`extrude_profile_regions_checked`]: every region's
/// face extruded, then Union-folded.
#[allow(clippy::too_many_arguments)] // Reason: the same frame+payload signature as extrude_profile_regions.
fn build_profile_regions_extrude(
    model: &mut BRepModel,
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    regions: &[ProfileRegion],
    distance: f64,
    direction: Vector3,
    tolerance: crate::math::Tolerance,
    touching: bool,
) -> OperationResult<u32> {
    use crate::primitives::r#loop::{Loop, LoopType};

    let normal = u_axis.cross(&v_axis);

    let build = |model: &mut BRepModel,
                 lp: &ProfileLoop|
     -> OperationResult<Vec<crate::primitives::edge::EdgeId>> {
        match lp {
            ProfileLoop::Polygon(poly) => {
                let lifted: Vec<Point3> = poly
                    .iter()
                    .map(|p| lift_plane_point(origin, u_axis, v_axis, *p))
                    .collect();
                build_polygon_loop(model, &lifted, tolerance.distance())
            }
            ProfileLoop::Edges(edges) => build_analytic_loop(
                model,
                origin,
                u_axis,
                v_axis,
                normal,
                direction,
                edges,
                tolerance.distance(),
            ),
        }
    };

    let mut region_solids: Vec<u32> = Vec::with_capacity(regions.len());
    for region in regions {
        let outer_edges = build(model, &region.outer)?;
        let face_id = create_face_from_profile_with_plane(model, outer_edges, origin, normal)?;

        for hole in &region.holes {
            let hole_edges = build(model, hole)?;
            let mut inner_loop = Loop::new(0, LoopType::Inner);
            for edge_id in &hole_edges {
                inner_loop.add_edge(*edge_id, true);
            }
            let inner_loop_id = model.loops.add(inner_loop);
            let face = model.faces.get_mut(face_id).ok_or_else(|| {
                OperationError::InvalidGeometry(format!(
                    "face {face_id} disappeared before add_inner_loop"
                ))
            })?;
            face.add_inner_loop(inner_loop_id);
        }

        let options = ExtrudeOptions {
            direction,
            distance,
            ..ExtrudeOptions::default()
        };
        region_solids.push(extrude_face(model, face_id, options)?);
    }

    let mut accumulator = region_solids[0];
    for &sid in &region_solids[1..] {
        if touching {
            let joined = crate::operations::boolean_general::boolean_step(
                model,
                accumulator,
                sid,
                crate::operations::boolean::BooleanOp::Union,
                crate::operations::boolean::BooleanOptions::default(),
                false,
            );
            accumulator = joined
                .map_err(|e| OperationError::InvalidGeometry(e.to_string()))?
                .0;
            continue;
        }
        accumulator = crate::operations::boolean::boolean_operation(
            model,
            accumulator,
            sid,
            crate::operations::boolean::BooleanOp::Union,
            crate::operations::boolean::BooleanOptions::default(),
        )?;
    }
    Ok(accumulator)
}

/// Lift a plane-local (u, v) point into world space:
/// `origin + u_axis·p[0] + v_axis·p[1]`.
#[inline]
pub(crate) fn lift_plane_point(
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    p: [f64; 2],
) -> Point3 {
    Point3::new(
        origin.x + u_axis.x * p[0] + v_axis.x * p[1],
        origin.y + u_axis.y * p[0] + v_axis.y * p[1],
        origin.z + u_axis.z * p[0] + v_axis.z * p[1],
    )
}

/// Closed-loop edge builder for materialised polygons, mirroring the
/// api-server's shared-Polyline-curve construction: one closed
/// Polyline curve per loop, per-segment edges parameterised onto it,
/// vertices de-duplicated through add_or_find so adjacent loops weld.
/// (Byte-identical to the pre-Slice-5 `extrude_polygon_regions` inner
/// builder — the polygon path's behaviour is deliberately unchanged.)
pub(crate) fn build_polygon_loop(
    model: &mut BRepModel,
    lifted: &[Point3],
    tolerance: f64,
) -> OperationResult<Vec<crate::primitives::edge::EdgeId>> {
    use crate::primitives::curve::{ParameterRange, Polyline};
    use crate::primitives::edge::{Edge, EdgeOrientation};
    let n = lifted.len();
    if n < 3 {
        return Err(OperationError::InvalidGeometry(format!(
            "polygon loop has {n} vertices (need >= 3)"
        )));
    }
    let mut verts = Vec::with_capacity(n + 1);
    verts.extend_from_slice(lifted);
    verts.push(lifted[0]);
    let polyline = Polyline::new(verts)
        .map_err(|e| OperationError::InvalidGeometry(format!("polyline curve: {e:?}")))?;
    let curve_id = model.curves.add(Box::new(polyline));
    let n_f = n as f64;
    let mut edges = Vec::with_capacity(n);
    for i in 0..n {
        let p_start = lifted[i];
        let p_end = lifted[(i + 1) % n];
        let v_start = model
            .vertices
            .add_or_find(p_start.x, p_start.y, p_start.z, tolerance);
        let v_end = model
            .vertices
            .add_or_find(p_end.x, p_end.y, p_end.z, tolerance);
        if v_start == v_end {
            return Err(OperationError::InvalidGeometry(format!(
                "polygon vertices {i} and {} collapse under tolerance {tolerance}",
                (i + 1) % n
            )));
        }
        let edge = Edge::new(
            0,
            v_start,
            v_end,
            curve_id,
            EdgeOrientation::Forward,
            ParameterRange::new(i as f64 / n_f, (i as f64 + 1.0) / n_f),
        );
        edges.push(model.edges.add(edge));
    }
    Ok(edges)
}

/// Build kernel edges with TRUE analytic geometry from a typed profile
/// loop (SKETCH-DCM #45 Slice 5, spec §3.3).
///
/// - `Line` → per-edge `Line` curve. Straight walls then collapse to
///   analytic `Plane`s in `create_ruled_surface` (the B-fix path).
/// - `Arc` → `Arc` curve with the plane's +u as its angle reference,
///   so sketch angles map 1:1. Walls become exactly-swept ruled
///   surfaces whose rails are true arcs.
/// - `Circle` → along the plane normal, ONE closed `Circle` edge
///   (start == end at the curve's parametric-origin seam, the CDT-γ.3
///   invariant) whose extruded wall collapses to an analytic
///   `Cylinder` via `try_build_cylinder_from_circles` — the same
///   lateral face `create_cylinder` emits, so booleans/fillets/STEP
///   inherit every cylinder-hardened path (incl.
///   `CYLINDRICAL_SURFACE`, f44e6f1). Under an OBLIQUE `direction`
///   the circle is seam-split into two half-circle arcs (follow-ups B
///   item 4) — open exactly-swept ruled walls, exact oblique lateral.
///
/// Refusal (typed): a `Circle` edge must be its own single-edge loop.
#[allow(clippy::too_many_arguments)] // Reason: internal helper carrying the full plane frame + extrude direction for the circle/normal refusal; a params struct would be used exactly once.
pub(crate) fn build_analytic_loop(
    model: &mut BRepModel,
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    normal: Vector3,
    direction: Vector3,
    edges2d: &[crate::sketch2d::sketch_topology::ProfileEdge],
    tolerance: f64,
) -> OperationResult<Vec<crate::primitives::edge::EdgeId>> {
    use crate::math::consts::TWO_PI;
    use crate::primitives::curve::{Arc, Circle, Line, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation};
    use crate::sketch2d::sketch_topology::ProfileEdge;

    if edges2d.is_empty() {
        return Err(OperationError::InvalidGeometry(
            "analytic profile loop has no edges".to_string(),
        ));
    }

    let finite2 = |p: &[f64; 2]| p[0].is_finite() && p[1].is_finite();

    // Full-circle loop precondition (see doc above): a circle is a
    // closed loop by itself.
    let has_circle = edges2d
        .iter()
        .any(|e| matches!(e, ProfileEdge::Circle { .. }));
    if has_circle && edges2d.len() != 1 {
        return Err(OperationError::InvalidGeometry(
            "a full-circle profile edge must be the only edge of its loop".to_string(),
        ));
    }
    // Is the extrude direction parallel to the plane normal? Decides
    // the circle construction below: along-normal circles keep the
    // single-closed-edge form whose wall collapses to an analytic
    // `Cylinder`; OBLIQUE circles are seam-split into two half-circle
    // arcs (SKETCH-DCM #45 follow-ups B, item 4) — their walls are
    // exactly-swept OPEN ruled surfaces with true circle-arc rails
    // displaced by the oblique direction, which together ARE the
    // oblique (elliptic-cylinder) lateral, exactly. The old typed
    // refusal existed because a single closed circle edge under an
    // oblique direction would produce the CLOSED generic ruled wall —
    // the zero-triangle tessellation trap; the split (the same cure
    // as the closed-NURBS item-2 fix) removes the trap's
    // precondition instead of refusing the input.
    let direction_along_normal = {
        let d = direction.normalize().map_err(|e| {
            OperationError::NumericalError(format!("extrude direction normalization: {e:?}"))
        })?;
        let n = normal.normalize().map_err(|e| {
            OperationError::NumericalError(format!("plane normal normalization: {e:?}"))
        })?;
        d.dot(&n).abs() > 1.0 - 1e-9
    };

    let unit_normal = normal.normalize().map_err(|e| {
        OperationError::NumericalError(format!("plane normal normalization: {e:?}"))
    })?;
    let unit_u = u_axis.normalize().map_err(|e| {
        OperationError::NumericalError(format!("plane u-axis normalization: {e:?}"))
    })?;

    let mut out = Vec::with_capacity(edges2d.len());
    for (i, e2d) in edges2d.iter().enumerate() {
        match e2d {
            ProfileEdge::Line { start, end } => {
                if !finite2(start) || !finite2(end) {
                    return Err(OperationError::InvalidGeometry(format!(
                        "analytic loop edge {i}: non-finite line endpoint"
                    )));
                }
                let p0 = lift_plane_point(origin, u_axis, v_axis, *start);
                let p1 = lift_plane_point(origin, u_axis, v_axis, *end);
                let v0 = model.vertices.add_or_find(p0.x, p0.y, p0.z, tolerance);
                let v1 = model.vertices.add_or_find(p1.x, p1.y, p1.z, tolerance);
                if v0 == v1 {
                    return Err(OperationError::InvalidGeometry(format!(
                        "analytic loop edge {i}: line endpoints collapse under tolerance {tolerance}"
                    )));
                }
                let curve_id = model.curves.add(Box::new(Line::new(p0, p1)));
                out.push(model.edges.add(Edge::new(
                    0,
                    v0,
                    v1,
                    curve_id,
                    EdgeOrientation::Forward,
                    ParameterRange::new(0.0, 1.0),
                )));
            }
            ProfileEdge::Arc {
                center,
                radius,
                start_angle,
                end_angle,
                ccw,
            } => {
                if !finite2(center)
                    || !radius.is_finite()
                    || *radius <= 0.0
                    || !start_angle.is_finite()
                    || !end_angle.is_finite()
                {
                    return Err(OperationError::InvalidGeometry(format!(
                        "analytic loop edge {i}: degenerate arc (center {center:?}, r {radius})"
                    )));
                }
                // Signed sweep about +normal: CCW positive, CW
                // negative. Equal angles (Δ below 1e-12 rad) denote a
                // full turn — a genuinely-tiny arc has coincident
                // endpoints and is rejected by the vertex-collapse
                // guard below.
                let delta = if *ccw {
                    (end_angle - start_angle).rem_euclid(TWO_PI)
                } else {
                    (start_angle - end_angle).rem_euclid(TWO_PI)
                };
                let delta = if delta < 1e-12 { TWO_PI } else { delta };
                let sweep = if *ccw { delta } else { -delta };

                let center3 = lift_plane_point(origin, u_axis, v_axis, *center);
                // Angle reference = the plane's +u axis, so sketch
                // angles map 1:1 (y_axis = normal × u = +v for a
                // right-handed orthonormal frame).
                let arc =
                    Arc::with_x_axis(center3, unit_normal, unit_u, *radius, *start_angle, sweep)
                        .map_err(|e| {
                            OperationError::NumericalError(format!(
                                "analytic loop edge {i}: arc construction failed: {e:?}"
                            ))
                        })?;
                // Endpoints from the 2D parameterisation, lifted with
                // the SAME frame map as adjacent lines — so shared
                // joints weld to the same vertex bit-for-bit.
                let p_start = lift_plane_point(
                    origin,
                    u_axis,
                    v_axis,
                    [
                        center[0] + radius * start_angle.cos(),
                        center[1] + radius * start_angle.sin(),
                    ],
                );
                let p_end = lift_plane_point(
                    origin,
                    u_axis,
                    v_axis,
                    [
                        center[0] + radius * end_angle.cos(),
                        center[1] + radius * end_angle.sin(),
                    ],
                );
                let v0 = model
                    .vertices
                    .add_or_find(p_start.x, p_start.y, p_start.z, tolerance);
                let v1 = model
                    .vertices
                    .add_or_find(p_end.x, p_end.y, p_end.z, tolerance);
                if v0 == v1 && edges2d.len() > 1 {
                    return Err(OperationError::InvalidGeometry(format!(
                        "analytic loop edge {i}: arc endpoints collapse under tolerance \
                         {tolerance} inside a multi-edge loop"
                    )));
                }
                let curve_id = model.curves.add(Box::new(arc));
                out.push(model.edges.add(Edge::new(
                    0,
                    v0,
                    v1,
                    curve_id,
                    EdgeOrientation::Forward,
                    ParameterRange::new(0.0, 1.0),
                )));
            }
            ProfileEdge::Nurbs {
                degree,
                control_points,
                weights,
                knots,
            } => {
                // Exact NURBS boundary edge (SKETCH-DCM #45 Slice 7).
                // The lateral wall becomes an exactly-swept
                // `RuledSurface` whose rails are true NURBS curves —
                // the same class as partial-arc walls (Slice 5).
                //
                // A CLOSED edge (start vertex == end vertex) is
                // SEAM-SPLIT into two open halves at its parametric
                // midpoint (SKETCH-DCM #45 follow-ups B, item 2). The
                // trap this retires: a closed single-edge loop's wall
                // would be a CLOSED `RuledSurface`, whose fixed [0,1]²
                // bounds and `is_closed_u == false` defeat the curved-
                // CDT seam unwrap — the boundary projection folds in
                // parameter space and the face tessellates to ZERO
                // triangles (the Slice-5/7 documented refusal). Two
                // OPEN ruled walls never form that precondition, and
                // the halves are exact `subcurve` extractions (knot
                // split, Piegl & Tiller §5.4) — no chord fit.
                if control_points.iter().any(|p| !finite2(p))
                    || knots.iter().any(|k| !k.is_finite())
                {
                    return Err(OperationError::InvalidGeometry(format!(
                        "analytic loop edge {i}: non-finite NURBS data"
                    )));
                }
                let lifted: Vec<Point3> = control_points
                    .iter()
                    .map(|p| lift_plane_point(origin, u_axis, v_axis, *p))
                    .collect();
                let n = lifted.len();
                let weight_vec = match weights {
                    Some(w) => w.clone(),
                    None => vec![1.0; n],
                };
                let curve = crate::primitives::curve::NurbsCurve::new(
                    *degree,
                    lifted,
                    weight_vec,
                    knots.clone(),
                )
                // A periodic spline's knots run past both ends of it: the
                // edge's end control points are then its vertices, as every
                // reader of a wall's rails takes them to be.
                .and_then(|c| Ok((c.clamped()?, c.knots.first() < Some(&c.range.start))))
                .map_err(|e| {
                    OperationError::InvalidGeometry(format!(
                        "analytic loop edge {i}: NURBS construction failed: {e:?}"
                    ))
                });
                let (curve, periodic) = curve?;
                // Asked of these alone: no recorded step holds one, since none
                // was built before, and a step that was built builds again.
                if periodic {
                    let met = own_crossing(&curve)
                        .map_err(|e| OperationError::InvalidGeometry(e.to_string()))?;
                    // Told to a tenth of a micron, a nothing without a sign.
                    let told = |x: f64| (x * 1e4).round() / 1e4 + 0.0;
                    if let Some(p) = met {
                        return Err(OperationError::InvalidGeometry(format!(
                            "analytic loop edge {i} meets itself at ({:.4}, {:.4}, {:.4}): an \
                             outline goes round once and does not cross or touch itself",
                            told(p.x),
                            told(p.y),
                            told(p.z)
                        )));
                    }
                }
                let range = curve.parameter_range();
                let p_start = curve.point_at(range.start).map_err(|e| {
                    OperationError::NumericalError(format!(
                        "analytic loop edge {i}: NURBS start evaluation: {e:?}"
                    ))
                })?;
                let p_end = curve.point_at(range.end).map_err(|e| {
                    OperationError::NumericalError(format!(
                        "analytic loop edge {i}: NURBS end evaluation: {e:?}"
                    ))
                })?;
                let v0 = model
                    .vertices
                    .add_or_find(p_start.x, p_start.y, p_start.z, tolerance);
                let v1 = model
                    .vertices
                    .add_or_find(p_end.x, p_end.y, p_end.z, tolerance);
                if v0 == v1 {
                    // Seam-split: two exact open halves. NURBS
                    // `subcurve` returns its result with the knot
                    // vector NORMALISED to [0, 1] (the math-layer
                    // contract, `math::nurbs::NurbsCurve::subcurve`)
                    // — which is load-bearing here: ruled walls feed
                    // u ∈ [0, 1] RAW to their rails, and a sub-domain
                    // rail would clamp half the parameter square into
                    // a degenerate plateau (the documented
                    // polyline-subcurve hazard in
                    // `create_ruled_surface`). Pinned structurally by
                    // `closed_spline_split_walls_carry_exact_nurbs_rails`.
                    let mid = 0.5 * (range.start + range.end);
                    let p_mid = curve.point_at(mid).map_err(|e| {
                        OperationError::NumericalError(format!(
                            "analytic loop edge {i}: NURBS midpoint evaluation: {e:?}"
                        ))
                    })?;
                    let v_mid = model
                        .vertices
                        .add_or_find(p_mid.x, p_mid.y, p_mid.z, tolerance);
                    if v_mid == v0 {
                        return Err(OperationError::InvalidGeometry(format!(
                            "analytic loop edge {i}: closed NURBS edge is degenerate — its \
                             parametric midpoint collapses onto its seam vertex under \
                             tolerance {tolerance}"
                        )));
                    }
                    for (t0, t1, va, vb) in
                        [(range.start, mid, v0, v_mid), (mid, range.end, v_mid, v0)]
                    {
                        let half = curve.subcurve(t0, t1).map_err(|e| {
                            OperationError::NumericalError(format!(
                                "analytic loop edge {i}: closed-NURBS seam split failed: {e:?}"
                            ))
                        })?;
                        let half_range = half.parameter_range();
                        let curve_id = model.curves.add(half);
                        out.push(model.edges.add(Edge::new(
                            0,
                            va,
                            vb,
                            curve_id,
                            EdgeOrientation::Forward,
                            ParameterRange::new(half_range.start, half_range.end),
                        )));
                    }
                    continue;
                }
                let curve_id = model.curves.add(Box::new(curve));
                out.push(model.edges.add(Edge::new(
                    0,
                    v0,
                    v1,
                    curve_id,
                    EdgeOrientation::Forward,
                    ParameterRange::new(range.start, range.end),
                )));
            }
            ProfileEdge::Circle { center, radius } => {
                if !finite2(center) || !radius.is_finite() || *radius <= 0.0 {
                    return Err(OperationError::InvalidGeometry(format!(
                        "analytic loop edge {i}: degenerate circle (center {center:?}, r {radius})"
                    )));
                }
                let center3 = lift_plane_point(origin, u_axis, v_axis, *center);
                let circle = Circle::new(center3, unit_normal, *radius).map_err(|e| {
                    OperationError::NumericalError(format!(
                        "analytic loop edge {i}: circle construction failed: {e:?}"
                    ))
                })?;
                if !direction_along_normal {
                    // OBLIQUE direction (follow-ups B item 4): seam-
                    // split the circle into two half-circle arcs about
                    // the circle's OWN reference frame (x_axis — the
                    // same convention the closed-edge form seams at,
                    // so live click-draft builds and replayed events
                    // agree). Each arc's translated wall is an OPEN
                    // exactly-swept ruled surface — no closed ruled
                    // lateral, no zero-triangle trap, exact geometry.
                    let ref_dir = circle.x_axis();
                    let seam = Point3::new(
                        center3.x + ref_dir.x * radius,
                        center3.y + ref_dir.y * radius,
                        center3.z + ref_dir.z * radius,
                    );
                    let anti = Point3::new(
                        center3.x - ref_dir.x * radius,
                        center3.y - ref_dir.y * radius,
                        center3.z - ref_dir.z * radius,
                    );
                    let v0 = model
                        .vertices
                        .add_or_find(seam.x, seam.y, seam.z, tolerance);
                    let v1 = model
                        .vertices
                        .add_or_find(anti.x, anti.y, anti.z, tolerance);
                    if v0 == v1 {
                        return Err(OperationError::InvalidGeometry(format!(
                            "analytic loop edge {i}: circle degenerate — its seam and \
                             antipode collapse under tolerance {tolerance}"
                        )));
                    }
                    let half_turn = std::f64::consts::PI;
                    for (start_angle, va, vb) in [(0.0, v0, v1), (half_turn, v1, v0)] {
                        let arc = Arc::with_x_axis(
                            center3,
                            unit_normal,
                            ref_dir,
                            *radius,
                            start_angle,
                            half_turn,
                        )
                        .map_err(|e| {
                            OperationError::NumericalError(format!(
                                "analytic loop edge {i}: oblique circle arc split failed: {e:?}"
                            ))
                        })?;
                        let curve_id = model.curves.add(Box::new(arc));
                        out.push(model.edges.add(Edge::new(
                            0,
                            va,
                            vb,
                            curve_id,
                            EdgeOrientation::Forward,
                            ParameterRange::new(0.0, 1.0),
                        )));
                    }
                    continue;
                }
                // Closed-curve seam invariant (CDT-γ.3): the start==end
                // vertex MUST sit at the curve's parametric origin
                // (t = 0 ≡ x_axis()), or the lateral face's u-sweep
                // straddles the seam and the curved-CDT path fails.
                let ref_dir = circle.x_axis();
                let seam = Point3::new(
                    center3.x + ref_dir.x * radius,
                    center3.y + ref_dir.y * radius,
                    center3.z + ref_dir.z * radius,
                );
                let v = model
                    .vertices
                    .add_or_find(seam.x, seam.y, seam.z, tolerance);
                let curve_id = model.curves.add(Box::new(circle));
                out.push(model.edges.add(Edge::new(
                    0,
                    v,
                    v,
                    curve_id,
                    EdgeOrientation::Forward,
                    ParameterRange::new(0.0, 1.0),
                )));
            }
        }
    }
    Ok(out)
}

/// Create a face from a closed wire profile using a **caller-supplied
/// host plane**.
///
/// This is the preferred entry point whenever the host plane is known
/// up front — sketch sessions carry a `SketchPlane`, face-of-known-
/// surface flows carry the existing face's surface, datum-anchored
/// profiles carry the datum frame. In all of those cases the plane
/// must not be re-derived from edge samples: Newell best-fit can fail
/// (degenerate / collinear / near-zero-area polygons → `|n| < 1e-12`)
/// even when the host plane is perfectly well-defined by construction.
///
/// `plane_origin` and `plane_normal` are passed verbatim to
/// `Plane::from_point_normal`. The normal need not be unit length;
/// the constructor normalises it. The origin can be any point on the
/// plane (it is used as the surface parameterisation origin and does
/// not have to coincide with the polygon centroid).
///
/// Behaviour is otherwise identical to [`create_face_from_profile`]:
/// the closed-profile invariant is validated, a single outer
/// `Loop` is built from `profile_edges` in order, and a `Face` is
/// stamped at `FaceOrientation::Forward` against the resulting plane.
/// Inner loops are added separately by the caller via
/// `Face::add_inner_loop` if needed.
pub fn create_face_from_profile_with_plane(
    model: &mut BRepModel,
    profile_edges: Vec<EdgeId>,
    plane_origin: Point3,
    plane_normal: Vector3,
) -> OperationResult<FaceId> {
    validate_closed_profile(model, &profile_edges)?;

    let mut profile_loop = Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
    for &edge_id in &profile_edges {
        profile_loop.add_edge(edge_id, true);
    }
    let loop_id = model.loops.add(profile_loop);

    use crate::primitives::surface::Plane;
    let plane = Plane::from_point_normal(plane_origin, plane_normal).map_err(|e| {
        OperationError::NumericalError(format!(
            "Plane creation failed from caller-supplied origin/normal: {:?}",
            e
        ))
    })?;
    let surface_id = model.surfaces.add(Box::new(plane));

    let face = Face::new(0, surface_id, loop_id, FaceOrientation::Forward);
    let face_id = model.faces.add(face);
    // Measure the minted face's parametric domain from its own boundary
    // loop - see `measure_and_set_face_uv_bounds`.
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face_id);

    Ok(face_id)
}

/// Create a planar surface from a set of edges
fn create_planar_surface_from_edges(
    model: &mut BRepModel,
    edges: &[EdgeId],
) -> OperationResult<Box<dyn Surface>> {
    if edges.len() < 3 {
        return Err(OperationError::InvalidGeometry(
            "Need at least 3 edges to define a plane".to_string(),
        ));
    }

    // Get points from the edges to compute the plane
    let mut points = Vec::new();

    for &edge_id in edges {
        let edge = model
            .edges
            .get(edge_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?;

        let curve = model
            .curves
            .get(edge.curve_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Curve not found".to_string()))?;

        // Sample points along the edge, honouring its `param_range`.
        //
        // For per-edge `Line` curves (rectangle/circle tools) the range is
        // the unit interval and this is a no-op. For the shared-`Polyline`
        // pattern emitted by the api-server polyline tool — one Polyline
        // curve registered once, N edges each referencing it via
        // `param_range = [i/N, (i+1)/N]` — sampling unit-interval `t`
        // produces the same three global polyline points for every edge,
        // and Newell's accumulated normal collapses to zero (collinear
        // duplicate sample set). Sliced sampling restores per-segment
        // distinctness so the polygon is faithful and Newell's best-fit
        // returns the correct plane normal.
        let edge_range = edge.param_range;
        let span = edge_range.end - edge_range.start;
        for i in 0..=2 {
            let local = i as f64 / 2.0;
            let t = edge_range.start + local * span;
            let point = curve.point_at(t).map_err(|e| {
                OperationError::NumericalError(format!("Curve evaluation failed: {:?}", e))
            })?;
            points.push(point);
        }
    }

    // Best-fit plane via Newell's method (Sutherland & Hodgman 1974;
    // Filip-Magnenat-Thalmann variant). For each polygon edge, accumulate
    // a normal contribution; the resulting vector is robust to small
    // out-of-plane noise and degenerate triangles, unlike a single 3-point
    // cross product. Origin is taken at the centroid for numerical stability.
    if points.len() < 3 {
        return Err(OperationError::InvalidGeometry(
            "Need at least three points to fit a plane".to_string(),
        ));
    }

    let mut centroid = Point3::ZERO;
    for p in &points {
        centroid.x += p.x;
        centroid.y += p.y;
        centroid.z += p.z;
    }
    let inv_n = 1.0 / points.len() as f64;
    centroid.x *= inv_n;
    centroid.y *= inv_n;
    centroid.z *= inv_n;

    let mut nx = 0.0;
    let mut ny = 0.0;
    let mut nz = 0.0;
    for i in 0..points.len() {
        let curr = points[i];
        let next = points[(i + 1) % points.len()];
        nx += (curr.y - next.y) * (curr.z + next.z);
        ny += (curr.z - next.z) * (curr.x + next.x);
        nz += (curr.x - next.x) * (curr.y + next.y);
    }
    let raw_normal = Vector3::new(nx, ny, nz);
    if raw_normal.magnitude() < 1e-12 {
        // Newell's accumulated normal collapses to zero whenever the
        // sampled polygon is degenerate (all points collinear, points
        // coincident under tolerance, or signed area below the cube
        // of the noise floor). Surface diagnostic context so the
        // caller can tell whether the input was actually flat-but-
        // tiny, collinear, or carried a single rogue sample. If the
        // caller already knows the host plane (sketch sessions, face-
        // of-known-surface), it should be using
        // `create_face_from_profile_with_plane` instead — Newell best-
        // fit is only the right answer when the plane is unknown.
        let bbox_min = points.iter().fold(
            Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY),
            |acc, p| Point3::new(acc.x.min(p.x), acc.y.min(p.y), acc.z.min(p.z)),
        );
        let bbox_max = points.iter().fold(
            Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY),
            |acc, p| Point3::new(acc.x.max(p.x), acc.y.max(p.y), acc.z.max(p.z)),
        );
        let extent = bbox_max.distance(&bbox_min);
        return Err(OperationError::InvalidGeometry(format!(
            "Cannot fit plane via Newell best-fit: \
             accumulated normal magnitude {:.3e} below 1e-12 threshold \
             (samples: {}, bbox extent: {:.6e}, centroid: ({:.6}, {:.6}, {:.6})). \
             Polygon is collinear, near-zero-area, or below numerical noise floor. \
             If the host plane is known by construction, call \
             `create_face_from_profile_with_plane` instead.",
            raw_normal.magnitude(),
            points.len(),
            extent,
            centroid.x,
            centroid.y,
            centroid.z,
        )));
    }
    let origin = centroid;
    let normal = raw_normal.normalize().map_err(|e| {
        OperationError::NumericalError(format!("Normal calculation failed: {:?}", e))
    })?;

    use crate::primitives::surface::Plane;
    let plane = Plane::from_point_normal(origin, normal)
        .map_err(|e| OperationError::NumericalError(format!("Plane creation failed: {:?}", e)))?;
    Ok(Box::new(plane))
}

/// Validate inputs for extrusion
fn validate_extrude_inputs(
    model: &BRepModel,
    face_id: FaceId,
    options: &ExtrudeOptions,
) -> OperationResult<()> {
    // Check face exists
    if model.faces.get(face_id).is_none() {
        return Err(OperationError::InvalidGeometry(
            "Face not found".to_string(),
        ));
    }

    // Check distance is non-zero
    if options.distance.abs() < options.common.tolerance.distance() {
        return Err(OperationError::InvalidGeometry(
            "Extrusion distance too small".to_string(),
        ));
    }

    // Check direction is valid
    if options.direction.magnitude() < options.common.tolerance.distance() {
        return Err(OperationError::InvalidGeometry(
            "Invalid extrusion direction".to_string(),
        ));
    }

    // Check draft angle is reasonable — must be strictly less than 90 degrees
    if options.draft_angle.abs() >= std::f64::consts::FRAC_PI_2 {
        return Err(OperationError::InvalidGeometry(format!(
            "Draft angle {:.4} radians exceeds maximum (must be less than 90 degrees)",
            options.draft_angle
        )));
    }

    Ok(())
}

/// Validate that the supplied edges form a closed profile by walking
/// the chain head→tail and tracking the *traversal direction* through
/// each edge.
///
/// The previous implementation tested
/// `current.end_vertex ∈ {next.start_vertex, next.end_vertex}` which
/// passed for any pair of edges that merely shared a vertex —
/// including chains that backtrack (e.g. `A→B`, `B→A`, `A→C`) and
/// chains that close on the wrong endpoint. This walk maintains a
/// running `exit_vertex` that flips correctly when an edge is
/// traversed in reverse, and verifies the final edge's exit point
/// returns to the very first edge's entry point.
fn validate_closed_profile(model: &BRepModel, edges: &[EdgeId]) -> OperationResult<()> {
    if edges.is_empty() {
        return Err(OperationError::InvalidGeometry(
            "No edges in profile".to_string(),
        ));
    }

    let first = model
        .edges
        .get(edges[0])
        .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?;

    // We don't know yet whether the first edge is traversed start→end
    // or end→start — both are valid as long as the chain stays
    // consistent. Try start→end first; if the chain fails, retry
    // end→start before giving up.
    if walk_profile_chain(model, edges, first.start_vertex, first.end_vertex).is_ok() {
        return Ok(());
    }
    if walk_profile_chain(model, edges, first.end_vertex, first.start_vertex).is_ok() {
        return Ok(());
    }
    Err(OperationError::OpenProfile)
}

/// Walk the edge chain assuming the first edge was traversed
/// `entry → exit`. Returns Ok if every subsequent edge shares the
/// running exit vertex with one of its endpoints (in which case the
/// other endpoint becomes the new exit) and the final exit matches the
/// initial entry (i.e. the loop closes).
fn walk_profile_chain(
    model: &BRepModel,
    edges: &[EdgeId],
    entry_vertex: VertexId,
    initial_exit: VertexId,
) -> OperationResult<()> {
    let mut exit_vertex = initial_exit;
    for &edge_id in &edges[1..] {
        let edge = model
            .edges
            .get(edge_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?;
        if edge.start_vertex == exit_vertex {
            exit_vertex = edge.end_vertex;
        } else if edge.end_vertex == exit_vertex {
            exit_vertex = edge.start_vertex;
        } else {
            return Err(OperationError::OpenProfile);
        }
    }
    if exit_vertex == entry_vertex {
        Ok(())
    } else {
        Err(OperationError::OpenProfile)
    }
}

/// Validate the extruded solid by walking its shell graph and checking
/// referential integrity at every level. Returns `InvalidBRep` for the
/// first dangling reference encountered (shell → faces, face → outer/inner
/// loops + surface, loop → edges, edge → vertices + curve). This guards
/// against silent corruption when downstream operations consume a
/// freshly-extruded solid.
fn validate_extruded_solid(model: &BRepModel, solid_id: SolidId) -> OperationResult<()> {
    let solid = model
        .solids
        .get(solid_id)
        .ok_or_else(|| OperationError::InvalidBRep("Solid not found".to_string()))?
        .clone();

    let mut shells = vec![solid.outer_shell];
    shells.extend(solid.inner_shells.iter().copied());
    shells.extend(solid.peer_shells.iter().copied());

    for shell_id in shells {
        let shell = model
            .shells
            .get(shell_id)
            .ok_or_else(|| OperationError::InvalidBRep(format!("Shell {} not found", shell_id)))?
            .clone();
        for &face_id in &shell.faces {
            let face = model.faces.get(face_id).ok_or_else(|| {
                OperationError::InvalidBRep(format!("Face {} referenced by shell missing", face_id))
            })?;
            if model.surfaces.get(face.surface_id).is_none() {
                return Err(OperationError::InvalidBRep(format!(
                    "Surface {} for face {} missing",
                    face.surface_id, face_id
                )));
            }
            let mut loops = vec![face.outer_loop];
            loops.extend(face.inner_loops.iter().copied());
            for lid in loops {
                let lp = model.loops.get(lid).ok_or_else(|| {
                    OperationError::InvalidBRep(format!(
                        "Loop {} for face {} missing",
                        lid, face_id
                    ))
                })?;
                if lp.edges.is_empty() {
                    return Err(OperationError::InvalidBRep(format!(
                        "Loop {} has no edges",
                        lid
                    )));
                }
                for &eid in &lp.edges {
                    let edge = model.edges.get(eid).ok_or_else(|| {
                        OperationError::InvalidBRep(format!(
                            "Edge {} for loop {} missing",
                            eid, lid
                        ))
                    })?;
                    if model.vertices.get(edge.start_vertex).is_none()
                        || model.vertices.get(edge.end_vertex).is_none()
                    {
                        return Err(OperationError::InvalidBRep(format!(
                            "Edge {} has dangling vertex reference",
                            eid
                        )));
                    }
                    if model.curves.get(edge.curve_id).is_none() {
                        return Err(OperationError::InvalidBRep(format!(
                            "Edge {} curve {} missing",
                            eid, edge.curve_id
                        )));
                    }
                }
            }
        }
    }

    Ok(())
}

/// Create a quadrilateral face from four vertices
fn create_quad_face(
    model: &mut BRepModel,
    v1: VertexId,
    v2: VertexId,
    v3: VertexId,
    v4: VertexId,
) -> OperationResult<FaceId> {
    debug!(v1, v2, v3, v4, "create_quad_face called");

    // Check if vertices are distinct
    if v1 == v2 || v2 == v3 || v3 == v4 || v4 == v1 || v1 == v3 || v2 == v4 {
        return Err(OperationError::InvalidGeometry(
            "Degenerate quad with duplicate vertices".to_string(),
        ));
    }

    // Log vertex positions
    if let (Some(vp1), Some(vp2), Some(vp3), Some(vp4)) = (
        model.vertices.get(v1),
        model.vertices.get(v2),
        model.vertices.get(v3),
        model.vertices.get(v4),
    ) {
        debug!(?vp1.position, ?vp2.position, ?vp3.position, ?vp4.position, "quad vertex positions");
    }

    // Create edges for the quad
    let edge1 = create_straight_edge(model, v1, v2)?;
    let edge2 = create_straight_edge(model, v2, v3)?;
    let edge3 = create_straight_edge(model, v3, v4)?;
    let edge4 = create_straight_edge(model, v4, v1)?;

    // Create loop
    let mut face_loop = Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
    face_loop.add_edge(edge1, true);
    face_loop.add_edge(edge2, true);
    face_loop.add_edge(edge3, true);
    face_loop.add_edge(edge4, true);
    let loop_id = model.loops.add(face_loop);

    // Create planar surface from the four vertices
    let vertices = [v1, v2, v3, v4];
    let surface = create_planar_surface_from_vertices(model, &vertices)?;
    let surface_id = model.surfaces.add(surface);

    // Create face
    let face = Face::new(
        0, // Will be assigned by store
        surface_id,
        loop_id,
        FaceOrientation::Forward,
    );
    let face_id = model.faces.add(face);
    // Measure the minted face's parametric domain from its own boundary
    // loop - see `measure_and_set_face_uv_bounds`.
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face_id);

    Ok(face_id)
}

/// Create a face from a list of vertices
fn create_face_from_vertices(
    model: &mut BRepModel,
    vertices: &[VertexId],
) -> OperationResult<FaceId> {
    if vertices.len() < 3 {
        return Err(OperationError::InvalidGeometry(
            "Need at least 3 vertices for a face".to_string(),
        ));
    }

    // Create edges connecting the vertices
    let mut edges = Vec::new();
    for i in 0..vertices.len() {
        let next_i = (i + 1) % vertices.len();
        let edge = create_straight_edge(model, vertices[i], vertices[next_i])?;
        edges.push(edge);
    }

    // Create loop
    let mut face_loop = Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
    for edge_id in edges {
        face_loop.add_edge(edge_id, true);
    }
    let loop_id = model.loops.add(face_loop);

    // Create planar surface
    let surface = create_planar_surface_from_vertices(model, vertices)?;
    let surface_id = model.surfaces.add(surface);

    // Create face
    let face = Face::new(
        0, // Will be assigned by store
        surface_id,
        loop_id,
        FaceOrientation::Forward,
    );
    let face_id = model.faces.add(face);
    // Measure the minted face's parametric domain from its own boundary
    // loop - see `measure_and_set_face_uv_bounds`.
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face_id);

    Ok(face_id)
}

/// Create a planar surface from a set of vertices
fn create_planar_surface_from_vertices(
    model: &mut BRepModel,
    vertices: &[VertexId],
) -> OperationResult<Box<dyn Surface>> {
    if vertices.len() < 3 {
        return Err(OperationError::InvalidGeometry(
            "Need at least 3 vertices to define a plane".to_string(),
        ));
    }

    // Get the first three non-collinear vertices
    let mut points = Vec::new();

    debug!(
        vertex_count = vertices.len(),
        "create_planar_surface_from_vertices"
    );

    for &vertex_id in vertices {
        let vertex = model
            .vertices
            .get(vertex_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Vertex not found".to_string()))?;
        let point = Point3::from(vertex.position);

        debug!(vertex_id, ?point, "vertex position");
        points.push(point);

        if points.len() >= 3 {
            // Check if these three points are non-collinear
            let v1 = points[1] - points[0];
            let v2 = points[2] - points[0];

            debug!(?v1, ?v2, "checking collinearity");

            if v1.magnitude() < 1e-10 || v2.magnitude() < 1e-10 {
                debug!("skipping - zero length vector");
                continue;
            }
            let cross_mag = v1.cross(&v2).magnitude();
            debug!(cross_mag, "cross product magnitude");

            if cross_mag > 1e-10 {
                debug!("found three non-collinear points");
                break; // Found three non-collinear points
            }
        }
    }

    if points.len() < 3 {
        return Err(OperationError::InvalidGeometry(
            "Cannot find three non-collinear vertices".to_string(),
        ));
    }

    // Create plane from three points
    let origin = points[0];
    let v1 = points[1] - points[0];
    let v2 = points[2] - points[0];

    // Calculate cross product and check if it's non-zero
    let cross = v1.cross(&v2);

    // Log vectors for debugging
    debug!(?v1, ?v2, "planar surface basis vectors");
    debug!(cross_mag = cross.magnitude(), "cross product magnitude");

    if cross.magnitude() < 1e-10 {
        // Try diagonal vectors for quads
        if points.len() >= 4 {
            let v3 = points[3] - points[1];
            let v4 = points[2] - points[0];
            let cross_diag = v3.cross(&v4);

            debug!(?v3, ?v4, "trying diagonal vectors");
            debug!(
                cross_mag = cross_diag.magnitude(),
                "diagonal cross product magnitude"
            );

            if cross_diag.magnitude() > 1e-10 {
                let normal = cross_diag.normalize().map_err(|e| {
                    OperationError::NumericalError(format!("Normal calculation failed: {:?}", e))
                })?;
                use crate::primitives::surface::Plane;
                let plane = Plane::from_point_normal(origin, normal).map_err(|e| {
                    OperationError::NumericalError(format!("Plane creation failed: {:?}", e))
                })?;
                return Ok(Box::new(plane));
            }
        }

        // Try to find another set of three non-collinear points
        for i in 3..vertices.len() {
            let vertex = model
                .vertices
                .get(vertices[i])
                .ok_or_else(|| OperationError::InvalidGeometry("Vertex not found".to_string()))?;
            let p = Point3::from(vertex.position);
            let v3 = p - points[0];
            let cross2 = v1.cross(&v3);
            if cross2.magnitude() > 1e-10 {
                let normal = cross2.normalize().map_err(|e| {
                    OperationError::NumericalError(format!("Normal calculation failed: {:?}", e))
                })?;
                use crate::primitives::surface::Plane;
                let plane = Plane::from_point_normal(origin, normal).map_err(|e| {
                    OperationError::NumericalError(format!("Plane creation failed: {:?}", e))
                })?;
                return Ok(Box::new(plane));
            }
        }
        return Err(OperationError::InvalidGeometry(
            "All vertices are collinear".to_string(),
        ));
    }

    debug!(?cross, cross_mag = cross.magnitude(), "final cross product");
    let normal = cross.normalize().map_err(|e| {
        OperationError::NumericalError(format!("Normal calculation failed: {:?}", e))
    })?;

    use crate::primitives::surface::Plane;
    let plane = Plane::from_point_normal(origin, normal)
        .map_err(|e| OperationError::NumericalError(format!("Plane creation failed: {:?}", e)))?;
    Ok(Box::new(plane))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::curve::Line;
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

    /// Add a Line curve + Edge between two existing vertices.
    fn add_line_edge(model: &mut BRepModel, v_start: VertexId, v_end: VertexId) -> EdgeId {
        let s = model.vertices.get(v_start).expect("start vertex");
        let e = model.vertices.get(v_end).expect("end vertex");
        let line = Line::new(Point3::from(s.position), Point3::from(e.position));
        let curve_id = model.curves.add(Box::new(line));
        let edge = Edge::new_auto_range(0, v_start, v_end, curve_id, EdgeOrientation::Forward);
        model.edges.add(edge)
    }

    /// Closed CCW rectangular profile in XY at z=0. Returns the four
    /// edges in bottom→right→top→left order.
    fn make_rectangle(model: &mut BRepModel, width: f64, height: f64) -> Vec<EdgeId> {
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let v1 = model.vertices.add(width, 0.0, 0.0);
        let v2 = model.vertices.add(width, height, 0.0);
        let v3 = model.vertices.add(0.0, height, 0.0);
        vec![
            add_line_edge(model, v0, v1),
            add_line_edge(model, v1, v2),
            add_line_edge(model, v2, v3),
            add_line_edge(model, v3, v0),
        ]
    }

    /// Pick the first face on the box's outer shell.
    fn first_box_face(model: &BRepModel, solid_id: SolidId) -> FaceId {
        let solid = model.solids.get(solid_id).expect("box solid");
        let shell = model.shells.get(solid.outer_shell).expect("outer shell");
        *shell.faces.first().expect("box has faces")
    }

    // -------------------------------------------------------------------
    // ExtrudeOptions defaults
    // -------------------------------------------------------------------

    #[test]
    fn extrude_options_default_values_match_documentation() {
        let opts = ExtrudeOptions::default();
        assert_eq!(opts.direction, Vector3::Z);
        assert!((opts.distance - 1.0).abs() < 1e-12);
        assert!(!opts.symmetric);
        assert_eq!(opts.draft_angle, 0.0);
        assert_eq!(opts.twist_angle, 0.0);
        assert!(opts.cap_ends);
        assert!((opts.end_scale - 1.0).abs() < 1e-12);
    }

    // -------------------------------------------------------------------
    // create_face_from_profile
    // -------------------------------------------------------------------

    #[test]
    fn create_face_from_rectangle_profile_succeeds() {
        let mut model = BRepModel::new();
        let edges = make_rectangle(&mut model, 10.0, 5.0);
        let face_id = create_face_from_profile(&mut model, edges).expect("face");
        assert!(model.faces.get(face_id).is_some());
    }

    #[test]
    fn create_face_from_open_profile_is_error() {
        let mut model = BRepModel::new();
        // Open chain: only two edges.
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let v1 = model.vertices.add(1.0, 0.0, 0.0);
        let v2 = model.vertices.add(1.0, 1.0, 0.0);
        let edges = vec![
            add_line_edge(&mut model, v0, v1),
            add_line_edge(&mut model, v1, v2),
        ];
        let result = create_face_from_profile(&mut model, edges);
        assert!(result.is_err());
    }

    #[test]
    fn create_face_from_empty_profile_is_error() {
        let mut model = BRepModel::new();
        let result = create_face_from_profile(&mut model, vec![]);
        assert!(result.is_err());
    }

    // -------------------------------------------------------------------
    // create_face_from_profile_with_plane
    // -------------------------------------------------------------------

    #[test]
    fn create_face_with_supplied_plane_on_rectangle_succeeds() {
        let mut model = BRepModel::new();
        let edges = make_rectangle(&mut model, 10.0, 5.0);
        let face_id =
            create_face_from_profile_with_plane(&mut model, edges, Point3::ORIGIN, Vector3::Z)
                .expect("face built with supplied plane");
        let face = model.faces.get(face_id).expect("face stored");
        let surface = model.surfaces.get(face.surface_id).expect("surface stored");
        let plane = surface
            .as_any()
            .downcast_ref::<crate::primitives::surface::Plane>()
            .expect("planar surface");
        // Normal must match the caller's normal direction (within sign
        // since `from_point_normal` normalises but does not flip).
        let dot = plane.normal.dot(&Vector3::Z);
        assert!(
            dot > 0.999,
            "plane normal must align with supplied normal: dot={dot}"
        );
    }

    #[test]
    fn create_face_with_supplied_plane_succeeds_on_degenerate_polygon() {
        // Build a polygon whose Newell best-fit would underflow:
        // four points whose extent in y and z is below the noise floor
        // (all approximately on the x-axis). The classic
        // `create_face_from_profile` path returns
        // `InvalidGeometry("Cannot fit plane …")`; the plane-aware
        // path succeeds because the caller already knows the host
        // plane is z=0.
        let mut model = BRepModel::new();
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let v1 = model.vertices.add(1.0, 1e-15, 0.0);
        let v2 = model.vertices.add(2.0, 0.0, 0.0);
        let v3 = model.vertices.add(1.0, -1e-15, 0.0);
        let edges = vec![
            add_line_edge(&mut model, v0, v1),
            add_line_edge(&mut model, v1, v2),
            add_line_edge(&mut model, v2, v3),
            add_line_edge(&mut model, v3, v0),
        ];

        // Sanity: Newell best-fit indeed rejects this polygon when
        // the host plane is unknown. We don't call
        // `create_face_from_profile` here because that would consume
        // the edges; instead probe the helper directly.
        let edge_ids: Vec<EdgeId> = edges.clone();
        let newell_result = create_planar_surface_from_edges(&mut model, &edge_ids);
        assert!(
            newell_result.is_err(),
            "Newell best-fit must reject this degenerate polygon \
             (sanity for the with-plane fix)"
        );

        // With the host plane supplied, the same polygon yields a
        // valid face.
        let face_id =
            create_face_from_profile_with_plane(&mut model, edges, Point3::ORIGIN, Vector3::Z)
                .expect("plane-aware path must accept degenerate polygons");
        assert!(model.faces.get(face_id).is_some());
    }

    #[test]
    fn create_face_with_supplied_plane_rejects_open_profile() {
        let mut model = BRepModel::new();
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let v1 = model.vertices.add(1.0, 0.0, 0.0);
        let v2 = model.vertices.add(1.0, 1.0, 0.0);
        let edges = vec![
            add_line_edge(&mut model, v0, v1),
            add_line_edge(&mut model, v1, v2),
        ];
        let result =
            create_face_from_profile_with_plane(&mut model, edges, Point3::ORIGIN, Vector3::Z);
        assert!(
            result.is_err(),
            "open profile must still be rejected with plane supplied"
        );
    }

    #[test]
    fn create_face_with_supplied_plane_normalises_non_unit_normal() {
        // The plane-aware entry must not require unit-length normal;
        // `Plane::from_point_normal` normalises internally.
        let mut model = BRepModel::new();
        let edges = make_rectangle(&mut model, 4.0, 3.0);
        let face_id = create_face_from_profile_with_plane(
            &mut model,
            edges,
            Point3::ORIGIN,
            Vector3::new(0.0, 0.0, 7.5), // non-unit, still +Z
        )
        .expect("face built with non-unit normal");
        let face = model.faces.get(face_id).expect("face stored");
        let surface = model.surfaces.get(face.surface_id).expect("surface stored");
        let plane = surface
            .as_any()
            .downcast_ref::<crate::primitives::surface::Plane>()
            .expect("planar surface");
        let mag = plane.normal.magnitude();
        assert!(
            (mag - 1.0).abs() < 1e-9,
            "stored plane normal must be unit length: |n|={mag}"
        );
    }

    #[test]
    fn create_face_with_supplied_plane_rejects_zero_normal() {
        let mut model = BRepModel::new();
        let edges = make_rectangle(&mut model, 4.0, 3.0);
        let result = create_face_from_profile_with_plane(
            &mut model,
            edges,
            Point3::ORIGIN,
            Vector3::new(0.0, 0.0, 0.0),
        );
        assert!(
            result.is_err(),
            "zero-magnitude normal must surface a NumericalError"
        );
    }

    // -------------------------------------------------------------------
    // extrude_profile happy paths
    // -------------------------------------------------------------------

    #[test]
    fn extrude_rectangle_profile_creates_solid_with_six_faces() {
        let mut model = BRepModel::new();
        let edges = make_rectangle(&mut model, 10.0, 5.0);
        let opts = ExtrudeOptions {
            distance: 4.0,
            ..Default::default()
        };
        let solid_id = extrude_profile(&mut model, edges, opts).expect("extrude");
        let solid = model.solids.get(solid_id).expect("solid");
        let shell = model.shells.get(solid.outer_shell).expect("shell");
        // 4 sides + bottom cap + top cap.
        assert_eq!(shell.faces.len(), 6);
    }

    #[test]
    fn extrude_rectangle_profile_along_negative_distance_succeeds() {
        let mut model = BRepModel::new();
        let edges = make_rectangle(&mut model, 2.0, 2.0);
        let opts = ExtrudeOptions {
            distance: -3.0,
            ..Default::default()
        };
        let result = extrude_profile(&mut model, edges, opts);
        assert!(result.is_ok());
    }

    #[test]
    fn extrude_l_shape_profile_creates_solid_with_eight_faces() {
        let mut model = BRepModel::new();
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let v1 = model.vertices.add(6.0, 0.0, 0.0);
        let v2 = model.vertices.add(6.0, 2.0, 0.0);
        let v3 = model.vertices.add(2.0, 2.0, 0.0);
        let v4 = model.vertices.add(2.0, 4.0, 0.0);
        let v5 = model.vertices.add(0.0, 4.0, 0.0);
        let edges = vec![
            add_line_edge(&mut model, v0, v1),
            add_line_edge(&mut model, v1, v2),
            add_line_edge(&mut model, v2, v3),
            add_line_edge(&mut model, v3, v4),
            add_line_edge(&mut model, v4, v5),
            add_line_edge(&mut model, v5, v0),
        ];
        let opts = ExtrudeOptions {
            distance: 2.0,
            ..Default::default()
        };
        let solid_id = extrude_profile(&mut model, edges, opts).expect("extrude L");
        let solid = model.solids.get(solid_id).expect("solid");
        let shell = model.shells.get(solid.outer_shell).expect("shell");
        assert_eq!(shell.faces.len(), 8);
    }

    #[test]
    fn extrude_along_x_axis_succeeds() {
        let mut model = BRepModel::new();
        // Profile in YZ plane → extrude along +X.
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let v1 = model.vertices.add(0.0, 1.0, 0.0);
        let v2 = model.vertices.add(0.0, 1.0, 1.0);
        let v3 = model.vertices.add(0.0, 0.0, 1.0);
        let edges = vec![
            add_line_edge(&mut model, v0, v1),
            add_line_edge(&mut model, v1, v2),
            add_line_edge(&mut model, v2, v3),
            add_line_edge(&mut model, v3, v0),
        ];
        let opts = ExtrudeOptions {
            direction: Vector3::X,
            distance: 5.0,
            ..Default::default()
        };
        let result = extrude_profile(&mut model, edges, opts);
        assert!(result.is_ok());
    }

    // -------------------------------------------------------------------
    // extrude_face on a box face (parent-solid / unified path)
    // -------------------------------------------------------------------

    #[test]
    fn extrude_face_on_existing_box_returns_solid() {
        let mut model = BRepModel::new();
        let solid_id = {
            let mut builder = TopologyBuilder::new(&mut model);
            match builder.create_box_3d(2.0, 2.0, 2.0).expect("box") {
                GeometryId::Solid(id) => id,
                other => panic!("expected solid, got {other:?}"),
            }
        };
        let face_id = first_box_face(&model, solid_id);
        let opts = ExtrudeOptions {
            distance: 1.0,
            common: CommonOptions {
                validate_result: false,
                ..CommonOptions::default()
            },
            ..Default::default()
        };
        let result = extrude_face(&mut model, face_id, opts);
        assert!(result.is_ok(), "extrude_face on box face: {:?}", result);
    }

    // -------------------------------------------------------------------
    // Unified (parent-solid) extrusion — THE WELD.
    //
    // `create_unified_extrusion` shipped with zero coverage. It used to
    // deep-clone the retained host faces, which gave them a private copy
    // of the pulled face's loop edges while the new walls were stitched
    // onto the ORIGINAL ones: one unwelded boundary edge per wall, an open
    // shell that measured exactly right and certified `sound: false`.
    // These tests assert the property that was broken — the merged shell
    // is CLOSED — on two different seam topologies (polygon loop, single
    // periodic circle loop). Mutation guard: restore `deep_clone_faces`
    // for the retained faces and both go red on the closure assertion.
    // -------------------------------------------------------------------

    /// The face of `solid_id` whose outward normal is most aligned with
    /// `axis` — i.e. the face a "pull it that way" request targets.
    fn face_facing(model: &BRepModel, solid_id: SolidId, axis: Vector3) -> FaceId {
        let solid = model.solids.get(solid_id).expect("solid");
        let shell = model.shells.get(solid.outer_shell).expect("outer shell");
        let mut best: Option<(FaceId, f64)> = None;
        for &fid in &shell.faces {
            let face = model.faces.get(fid).expect("face");
            let Ok(n) = face.normal_at(0.5, 0.5, &model.surfaces) else {
                continue;
            };
            let score = n.dot(&axis);
            let better = match best {
                None => true,
                Some((_, b)) => score > b,
            };
            if better {
                best = Some((fid, score));
            }
        }
        best.expect("some face faces the axis").0
    }

    /// Every edge of `solid_id`'s outer shell is shared by exactly two of
    /// its faces, and the solid passes the same B-Rep verdict the
    /// certificate reports as `sound`/`brep_valid`.
    fn assert_closed_and_sound(model: &BRepModel, solid_id: SolidId, what: &str) {
        use crate::primitives::validation::{
            validate_shell_closure, validate_solid_scoped, ValidationLevel,
        };
        let shell_id = model.solids.get(solid_id).expect("solid").outer_shell;
        let closure = validate_shell_closure(model, shell_id);
        assert!(
            closure.is_empty(),
            "{what}: the merged shell must be closed — every edge shared by \
             exactly two faces. Unwelded/non-manifold edges: {closure:?}"
        );
        let verdict = validate_solid_scoped(
            model,
            solid_id,
            crate::math::Tolerance::default(),
            ValidationLevel::Standard,
        );
        assert!(
            verdict.is_valid,
            "{what}: the solid must pass the very check its certificate \
             reports as `sound`. Errors: {:?}",
            verdict.errors
        );
    }

    #[test]
    fn unified_extrusion_welds_a_box_face_into_a_closed_solid() {
        let mut model = BRepModel::new();
        let solid_id = {
            let mut builder = TopologyBuilder::new(&mut model);
            match builder.create_box_3d(8.0, 8.0, 8.0).expect("box") {
                GeometryId::Solid(id) => id,
                other => panic!("expected solid, got {other:?}"),
            }
        };
        let top = face_facing(&model, solid_id, Vector3::Z);
        // A face that is NOT the pulled one — it must SURVIVE the merge by
        // identity. Cloning replaced it with a copy, which is exactly how
        // the seam ring came to exist twice.
        let bottom = face_facing(&model, solid_id, -Vector3::Z);
        let height_before = model
            .solid_world_bbox(solid_id)
            .expect("bbox before")
            .size()
            .z;

        let result = extrude_face(
            &mut model,
            top,
            ExtrudeOptions {
                direction: Vector3::Z,
                distance: 3.0,
                ..Default::default()
            },
        );
        let out = result.expect("pulling a box's top face must succeed");
        assert_eq!(out, solid_id, "face-pull is identity-preserving");

        assert_closed_and_sound(&model, solid_id, "box +Z face pulled by 3");

        let shell = model
            .shells
            .get(model.solids.get(solid_id).expect("solid").outer_shell)
            .expect("merged shell");
        assert!(
            shell.faces.contains(&bottom),
            "the host's untouched faces are RETAINED, not copied — face \
             {bottom} must still be in the merged shell {:?}",
            shell.faces
        );
        assert!(
            !shell.faces.contains(&top),
            "the pulled face is consumed by the merge; {top} must be gone \
             from the shell {:?}",
            shell.faces
        );
        assert_eq!(
            shell.faces.len(),
            10,
            "5 retained + 4 new walls + 1 new cap; got {:?}",
            shell.faces
        );

        let height_after = model
            .solid_world_bbox(solid_id)
            .expect("bbox after")
            .size()
            .z;
        assert!(
            (height_after - (height_before + 3.0)).abs() < 1e-9,
            "the pull must add 3 along Z: {height_before} -> {height_after}"
        );
    }

    #[test]
    fn unified_extrusion_welds_a_cylinder_top_face_into_a_closed_solid() {
        // Second shape, genuinely different seam topology: the cap's outer
        // loop is a SINGLE periodic circle edge with one seam vertex, so
        // the merge produces one wall whose left and right verticals are
        // the same edge. A weld that only works for polygon seams fails
        // here.
        let mut model = BRepModel::new();
        let solid_id = {
            let mut builder = TopologyBuilder::new(&mut model);
            match builder
                .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 5.0)
                .expect("cylinder")
            {
                GeometryId::Solid(id) => id,
                other => panic!("expected solid, got {other:?}"),
            }
        };
        let top = face_facing(&model, solid_id, Vector3::Z);
        let height_before = model
            .solid_world_bbox(solid_id)
            .expect("bbox before")
            .size()
            .z;

        let out = extrude_face(
            &mut model,
            top,
            ExtrudeOptions {
                direction: Vector3::Z,
                distance: 2.0,
                ..Default::default()
            },
        )
        .expect("pulling a cylinder's top face must succeed");
        assert_eq!(out, solid_id, "face-pull is identity-preserving");

        assert_closed_and_sound(&model, solid_id, "cylinder top face pulled by 2");

        let height_after = model
            .solid_world_bbox(solid_id)
            .expect("bbox after")
            .size()
            .z;
        assert!(
            (height_after - (height_before + 2.0)).abs() < 1e-9,
            "the pull must add 2 along Z: {height_before} -> {height_after}"
        );
    }

    #[test]
    fn capped_extrusion_refuses_rather_than_emitting_an_unwelded_solid() {
        // The draft/twist/taper merge path (`create_complex_unified_extrusion`)
        // builds its walls with `create_quad_face`, which mints every edge
        // from scratch — nothing is shared with the host, the neighbouring
        // walls, or the cap. It cannot be welded without being rebuilt on
        // the shared-topology helpers, so the post-condition refuses it.
        // Honest refusal over a solid that fails its own certificate.
        let mut model = BRepModel::new();
        let solid_id = {
            let mut builder = TopologyBuilder::new(&mut model);
            match builder.create_box_3d(4.0, 4.0, 4.0).expect("box") {
                GeometryId::Solid(id) => id,
                other => panic!("expected solid, got {other:?}"),
            }
        };
        let top = face_facing(&model, solid_id, Vector3::Z);
        let shell_before = model.solids.get(solid_id).expect("solid").outer_shell;
        let faces_before = model.shells.get(shell_before).expect("shell").faces.clone();

        let result = extrude_face(
            &mut model,
            top,
            ExtrudeOptions {
                direction: Vector3::Z,
                distance: 2.0,
                draft_angle: 0.1,
                ..Default::default()
            },
        );
        match result {
            Err(OperationError::InvalidBRep(msg)) => {
                assert!(
                    msg.contains("not shared by exactly two faces"),
                    "the refusal must name the reason; got: {msg}"
                );
                assert!(
                    msg.contains("unsound"),
                    "the refusal must say what it declined to hand back; got: {msg}"
                );
            }
            other => panic!("expected a typed InvalidBRep refusal, got {other:?}"),
        }

        // …and the unsound solid was never emitted: the host is untouched.
        assert_eq!(
            model.solids.get(solid_id).expect("solid").outer_shell,
            shell_before,
            "a refused extrude must leave the host on its original shell"
        );
        assert_eq!(
            model.shells.get(shell_before).expect("shell").faces,
            faces_before,
            "a refused extrude must leave the host's faces untouched"
        );
        assert_closed_and_sound(&model, solid_id, "host after a refused extrude");
    }

    // -------------------------------------------------------------------
    // Validation errors
    // -------------------------------------------------------------------

    #[test]
    fn extrude_face_rejects_unknown_face_id() {
        let mut model = BRepModel::new();
        let opts = ExtrudeOptions::default();
        let result = extrude_face(&mut model, 99_999, opts);
        match result {
            // F2-δ: pre-flight reports missing entity IDs as
            // InvalidInput with the actual missing-id value in `received`.
            Err(OperationError::InvalidInput { received, .. }) => {
                assert!(received.contains("99999"), "received = {received}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn extrude_face_rejects_zero_distance() {
        let mut model = BRepModel::new();
        let edges = make_rectangle(&mut model, 1.0, 1.0);
        let face_id = create_face_from_profile(&mut model, edges).expect("face");
        let opts = ExtrudeOptions {
            distance: 0.0,
            ..Default::default()
        };
        let result = extrude_face(&mut model, face_id, opts);
        match result {
            Err(OperationError::InvalidGeometry(msg)) => {
                assert!(msg.contains("distance"), "msg = {msg}");
            }
            other => panic!("expected distance error, got {other:?}"),
        }
    }

    #[test]
    fn extrude_face_rejects_zero_direction() {
        let mut model = BRepModel::new();
        let edges = make_rectangle(&mut model, 1.0, 1.0);
        let face_id = create_face_from_profile(&mut model, edges).expect("face");
        let opts = ExtrudeOptions {
            direction: Vector3::ZERO,
            distance: 1.0,
            ..Default::default()
        };
        let result = extrude_face(&mut model, face_id, opts);
        match result {
            Err(OperationError::InvalidGeometry(msg)) => {
                assert!(msg.contains("direction"), "msg = {msg}");
            }
            other => panic!("expected direction error, got {other:?}"),
        }
    }

    #[test]
    fn extrude_face_rejects_draft_angle_at_or_above_ninety_degrees() {
        let mut model = BRepModel::new();
        let edges = make_rectangle(&mut model, 1.0, 1.0);
        let face_id = create_face_from_profile(&mut model, edges).expect("face");
        let opts = ExtrudeOptions {
            distance: 1.0,
            draft_angle: std::f64::consts::FRAC_PI_2,
            ..Default::default()
        };
        let result = extrude_face(&mut model, face_id, opts);
        match result {
            Err(OperationError::InvalidGeometry(msg)) => {
                assert!(msg.contains("Draft angle"), "msg = {msg}");
            }
            other => panic!("expected draft-angle error, got {other:?}"),
        }
    }

    // -------------------------------------------------------------------
    // walk_profile_chain / validate_closed_profile
    // -------------------------------------------------------------------

    #[test]
    fn validate_closed_profile_accepts_rectangle() {
        let mut model = BRepModel::new();
        let edges = make_rectangle(&mut model, 1.0, 1.0);
        assert!(validate_closed_profile(&model, &edges).is_ok());
    }

    #[test]
    fn validate_closed_profile_rejects_open_chain() {
        let mut model = BRepModel::new();
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let v1 = model.vertices.add(1.0, 0.0, 0.0);
        let v2 = model.vertices.add(2.0, 0.0, 0.0);
        let edges = vec![
            add_line_edge(&mut model, v0, v1),
            add_line_edge(&mut model, v1, v2),
        ];
        let result = validate_closed_profile(&model, &edges);
        assert!(matches!(result, Err(OperationError::OpenProfile)));
    }

    #[test]
    fn validate_closed_profile_rejects_disconnected_edges() {
        let mut model = BRepModel::new();
        let a0 = model.vertices.add(0.0, 0.0, 0.0);
        let a1 = model.vertices.add(1.0, 0.0, 0.0);
        let b0 = model.vertices.add(5.0, 5.0, 0.0);
        let b1 = model.vertices.add(6.0, 5.0, 0.0);
        let edges = vec![
            add_line_edge(&mut model, a0, a1),
            add_line_edge(&mut model, b0, b1),
        ];
        let result = validate_closed_profile(&model, &edges);
        assert!(matches!(result, Err(OperationError::OpenProfile)));
    }

    #[test]
    fn validate_closed_profile_accepts_reverse_orientation_first_edge() {
        // First edge oriented v1→v0; chain must retry with end→start.
        let mut model = BRepModel::new();
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let v1 = model.vertices.add(1.0, 0.0, 0.0);
        let v2 = model.vertices.add(0.0, 1.0, 0.0);
        let e0 = add_line_edge(&mut model, v1, v0);
        let e1 = add_line_edge(&mut model, v0, v2);
        let e2 = add_line_edge(&mut model, v2, v1);
        let edges = vec![e0, e1, e2];
        assert!(validate_closed_profile(&model, &edges).is_ok());
    }

    #[test]
    fn validate_closed_profile_rejects_empty_input() {
        let model = BRepModel::new();
        let result = validate_closed_profile(&model, &[]);
        assert!(matches!(result, Err(OperationError::InvalidGeometry(_))));
    }

    // -------------------------------------------------------------------
    // try_build_cylinder_from_circles
    // -------------------------------------------------------------------

    #[test]
    fn try_build_cylinder_returns_none_for_lines() {
        let line_a = Line::new(Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0));
        let line_b = Line::new(Point3::new(0.0, 0.0, 1.0), Point3::new(1.0, 0.0, 1.0));
        assert!(try_build_cylinder_from_circles(&line_a, &line_b).is_none());
    }

    #[test]
    fn try_build_cylinder_from_coaxial_full_circles_succeeds() {
        use crate::primitives::curve::Circle;
        let bottom = Circle::new(Point3::ORIGIN, Vector3::Z, 2.0).expect("bottom");
        let top = Circle::new(Point3::new(0.0, 0.0, 5.0), Vector3::Z, 2.0).expect("top");
        let cyl = try_build_cylinder_from_circles(&bottom, &top).expect("cylinder");
        let limits = cyl.height_limits.expect("height limits set on finite cyl");
        assert!((limits[0] - 0.0).abs() < 1e-12, "limits = {:?}", limits);
        assert!((limits[1] - 5.0).abs() < 1e-9, "limits = {:?}", limits);
        assert!((cyl.radius - 2.0).abs() < 1e-12);
    }

    #[test]
    fn try_build_cylinder_returns_none_for_mismatched_radii() {
        use crate::primitives::curve::Circle;
        let bottom = Circle::new(Point3::ORIGIN, Vector3::Z, 2.0).expect("bottom");
        let top = Circle::new(Point3::new(0.0, 0.0, 5.0), Vector3::Z, 3.0).expect("top");
        assert!(try_build_cylinder_from_circles(&bottom, &top).is_none());
    }

    #[test]
    fn try_build_cylinder_returns_none_for_non_parallel_axes() {
        use crate::primitives::curve::Circle;
        let bottom = Circle::new(Point3::ORIGIN, Vector3::Z, 2.0).expect("bottom");
        let top = Circle::new(Point3::new(0.0, 0.0, 5.0), Vector3::X, 2.0).expect("top");
        assert!(try_build_cylinder_from_circles(&bottom, &top).is_none());
    }

    #[test]
    fn try_build_cylinder_returns_none_for_zero_height() {
        use crate::primitives::curve::Circle;
        let bottom = Circle::new(Point3::ORIGIN, Vector3::Z, 2.0).expect("bottom");
        let top = Circle::new(Point3::ORIGIN, Vector3::Z, 2.0).expect("top");
        assert!(try_build_cylinder_from_circles(&bottom, &top).is_none());
    }

    /// SKETCH-DCM #45 follow-ups C item 3 (Slice-5 residual 9): the
    /// synthesised cylinder's `ref_dir` (u = 0, the surface's parametric
    /// seam) must be SEAM-ALIGNED to the boundary circle's own t = 0
    /// point — where the closed circle edge's start==end vertex sits
    /// (CDT-γ.3) — exactly as `create_cylinder_topology` enforces for
    /// the primitive and `try_build_cylinder_from_arcs` enforces for
    /// trimmed walls. Pre-fix the field kept `Cylinder::new_finite`'s
    /// default `axis.perpendicular()`, which is π/2 out of phase with
    /// the canonical circle frame (for a +Z axis: −Y vs the circle's
    /// +X), so seam-locating consumers (pcurve export, rim-fillet seam
    /// placement) read the wrong azimuth.
    #[test]
    fn try_build_cylinder_ref_dir_is_seam_aligned() {
        use crate::primitives::curve::Circle;
        let bottom = Circle::new(Point3::ORIGIN, Vector3::Z, 2.0).expect("bottom");
        let top = Circle::new(Point3::new(0.0, 0.0, 5.0), Vector3::Z, 2.0).expect("top");
        let seam = bottom.point_at(0.0).expect("circle t=0 (seam) point");
        let radial = (seam - Point3::ORIGIN).normalize().expect("seam radial");

        let cyl = try_build_cylinder_from_circles(&bottom, &top).expect("cylinder");
        assert!(
            cyl.ref_dir.dot(&radial) > 1.0 - 1e-9,
            "cylinder ref_dir must be seam-aligned to the boundary circle's \
             t=0 point: ref_dir = {:?}, circle seam radial = {:?}",
            cyl.ref_dir,
            radial
        );
        // The surface's u = 0 evaluates ON the seam point.
        let at_seam = cyl.point_at(0.0, 0.0).expect("surface at (0,0)");
        assert!(
            at_seam.distance(&seam) < 1e-9,
            "surface (u,v)=(0,0) must sit on the circle seam vertex: \
             {at_seam:?} vs {seam:?}"
        );
    }

    /// Seam alignment must survive a NEGATIVE extrusion (origin flips to
    /// the top circle) and a non-canonical axis — the seam direction is
    /// translation-invariant between the coaxial rails.
    #[test]
    fn try_build_cylinder_ref_dir_seam_aligned_flipped_and_off_axis() {
        use crate::primitives::curve::Circle;
        let axis = Vector3::new(1.0, 2.0, 0.5).normalize().expect("axis");
        let base = Point3::new(3.0, -1.0, 2.0);
        let bottom = Circle::new(base, axis, 1.5).expect("bottom");
        // "Top" BELOW the bottom along the axis: signed height < 0.
        let top = Circle::new(base + (-axis) * 4.0, axis, 1.5).expect("top");
        let seam = bottom.point_at(0.0).expect("seam point");
        let radial = (seam - base).normalize().expect("seam radial");

        let cyl = try_build_cylinder_from_circles(&bottom, &top).expect("cylinder");
        assert!(
            cyl.ref_dir.dot(&radial) > 1.0 - 1e-9,
            "flipped/off-axis cylinder ref_dir must stay seam-aligned: \
             ref_dir = {:?}, seam radial = {:?}",
            cyl.ref_dir,
            radial
        );
    }

    // -------------------------------------------------------------------
    // full_circle_params
    // -------------------------------------------------------------------

    #[test]
    fn full_circle_params_recognises_circle() {
        use crate::primitives::curve::Circle;
        let c = Circle::new(Point3::new(1.0, 2.0, 3.0), Vector3::Y, 4.0).expect("circle");
        let (center, axis, radius) = full_circle_params(&c).expect("params");
        assert!((center.x - 1.0).abs() < 1e-12);
        assert!((center.y - 2.0).abs() < 1e-12);
        assert!((center.z - 3.0).abs() < 1e-12);
        assert!((axis.normalize().expect("axis").y - 1.0).abs() < 1e-9);
        assert!((radius - 4.0).abs() < 1e-12);
    }

    #[test]
    fn full_circle_params_returns_none_for_line() {
        let line = Line::new(Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0));
        assert!(full_circle_params(&line).is_none());
    }

    #[test]
    fn full_circle_params_returns_none_for_partial_arc() {
        use crate::primitives::curve::Arc;
        let arc =
            Arc::new(Point3::ORIGIN, Vector3::Z, 1.0, 0.0, std::f64::consts::PI).expect("arc");
        assert!(full_circle_params(&arc).is_none());
    }

    // -------------------------------------------------------------------
    // find_parent_solid
    // -------------------------------------------------------------------

    #[test]
    fn find_parent_solid_returns_none_for_orphan_face() {
        let mut model = BRepModel::new();
        let edges = make_rectangle(&mut model, 1.0, 1.0);
        let face_id = create_face_from_profile(&mut model, edges).expect("face");
        assert!(find_parent_solid(&model, face_id).is_none());
    }

    #[test]
    fn find_parent_solid_finds_box_face_owner() {
        let mut model = BRepModel::new();
        let solid_id = {
            let mut builder = TopologyBuilder::new(&mut model);
            match builder.create_box_3d(1.0, 1.0, 1.0).expect("box") {
                GeometryId::Solid(id) => id,
                other => panic!("expected solid, got {other:?}"),
            }
        };
        let face_id = first_box_face(&model, solid_id);
        assert_eq!(find_parent_solid(&model, face_id), Some(solid_id));
    }

    // -------------------------------------------------------------------
    // create_straight_edge
    // -------------------------------------------------------------------

    #[test]
    fn create_straight_edge_links_two_vertices() {
        let mut model = BRepModel::new();
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let v1 = model.vertices.add(2.0, 0.0, 0.0);
        let edge_id = create_straight_edge(&mut model, v0, v1).expect("edge");
        let edge = model.edges.get(edge_id).expect("stored edge");
        assert_eq!(edge.start_vertex, v0);
        assert_eq!(edge.end_vertex, v1);
    }

    #[test]
    fn create_straight_edge_rejects_unknown_vertex() {
        let mut model = BRepModel::new();
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let result = create_straight_edge(&mut model, v0, 99_999);
        assert!(matches!(result, Err(OperationError::InvalidGeometry(_))));
    }
}

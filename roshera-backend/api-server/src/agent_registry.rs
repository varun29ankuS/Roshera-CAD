//! Kernel-served agent tool registry — Slice 1 / Layer 0 of the MCP scale
//! architecture (spec `2026-07-20-mcp-scale-architecture-design.md`, §2 Layer 0
//! + §3 honesty contract).
//!
//! `GET /api/agent/tool-registry` is the single server-side source of truth for
//! the agent-facing operation inventory. Today the MCP server hand-maintains
//! 90+ tool definitions in TypeScript; the spec's worst-case axiom (300+ ops,
//! weakest client) makes duplication untenable. Serving the inventory means a
//! new operation scales by ONE registration here, not by editing every client.
//!
//! ## Source-of-truth layering (honest, per the spec)
//! - `SchemaSource::Kernel` — the operation is registered in geometry-engine's
//!   `ai_operations_registry`. Its one-line `purpose` is GENERATED from that
//!   kernel registration at serve time (with a compiled fallback). The kernel
//!   is the authority on the operation's semantics; the wire schema below still
//!   curates the transport framing the kernel op does not model (object UUIDs,
//!   the `all_edges` convenience, placement echoes).
//! - `SchemaSource::Curated` — transcribed verbatim from the live zod wire
//!   contract in `roshera-mcp/src/tools/*.ts`. Many tools are api-server-level,
//!   not kernel ops (`render_part`, `scene_view`, `drill_pattern`, the whole
//!   drawing / assembly / labels surface), so the wire contract IS the source.
//!   Schemas are never invented — every field traces to a zod definition.
//!
//! It is expected for Slice 1 that most entries are curated; the kernel-
//! generated share grows as the kernel op registry does.
//!
//! ## Determinism
//! The tool table is a compiled constant; `generated_at` is the only per-
//! request field. `registry_hash` is a pure function of the canonicalized
//! tools array (sorted keys, FNV-1a-64) so the MCP can detect drift against its
//! compiled fallback snapshot and refuse loudly on mismatch (spec §3.4).

use axum::Json;
use geometry_engine::operations::ai_operations_registry::OperationsRegistry;
use serde_json::{json, Value};

/// The six benches + core (spec §Layer 1). Open-Q1 resolution: GD&T lives
/// inside the `drawing` bench rather than its own. Progressive-disclosure
/// category tag; benches optimise attention, they never gate capability
/// (§3.1) — that contract is enforced in the MCP layer (Slices 2–3), the
/// registry only carries the classification.
///
/// `Timeline` (2026-07-31) covers history/branching/certification — a
/// distinct concern from geometry creation, and arguably the most distinct
/// one in this system, since it is the layer that makes everything else
/// auditable. All 15 tools with that character live here: the ten
/// 2026-07-31 timeline verbs, the pre-existing `timeline_mould` /
/// `timeline_scrub`, `rebuild_certificate` (a mould's certificate, not a
/// shape), `clear_timeline` (resets a timeline branch), and
/// `bind_parameter_name` (names a mould target — same #64 family as
/// `rebuild_certificate`). Carved out of `Core`, which the timeline
/// agent-surface slice had filed everything under by precedent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bench {
    Core,
    Sketch,
    Assembly,
    Drawing,
    Analysis,
    Labels,
    Timeline,
    Simulate,
    /// Tools about the tools and the words: `roshera-mcp`'s fallback bench,
    /// which holds its funnel (find_tool / describe_tool / invoke, MCP-only,
    /// never in this table) and the ontology lookups (ontology_resolve,
    /// ontology_issue_fix, 2026-11-30), which ARE served here.
    Meta,
}

impl Bench {
    pub fn as_str(self) -> &'static str {
        match self {
            Bench::Core => "core",
            Bench::Sketch => "sketch",
            Bench::Assembly => "assembly",
            Bench::Drawing => "drawing",
            Bench::Analysis => "analysis",
            Bench::Labels => "labels",
            Bench::Timeline => "timeline",
            Bench::Simulate => "simulate",
            Bench::Meta => "meta",
        }
    }
}

/// Maturity tag. `Experimental` marks recently-landed or known-fragile surface
/// (kinematic-assembly slice, #64 timeline mould, #55 drawing readback, the
/// solver-citizen sketch op family, composed/freeform geometry) so a client can
/// prefer the settled core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stability {
    Stable,
    Experimental,
}

impl Stability {
    fn as_str(self) -> &'static str {
        match self {
            Stability::Stable => "stable",
            Stability::Experimental => "experimental",
        }
    }
}

/// Provenance of a registry entry's schema/description (see module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaSource {
    Kernel,
    Curated,
}

impl SchemaSource {
    fn as_str(self) -> &'static str {
        match self {
            SchemaSource::Kernel => "kernel",
            SchemaSource::Curated => "curated",
        }
    }
    /// For `Kernel` entries, the operation name in geometry-engine's
    /// `ai_operations_registry` whose description is pulled as the `purpose`.
    fn kernel_op(self, tool_name: &str) -> Option<&'static str> {
        if self != SchemaSource::Kernel {
            return None;
        }
        match tool_name {
            "boolean" => Some("boolean"),
            "fillet_edges" => Some("fillet"),
            "chamfer_edges" => Some("chamfer"),
            "revolve" => Some("revolve"),
            _ => None,
        }
    }
}

/// One row of the single tool table. `bench` is a column here — the bench
/// assignment is NOT scattered across the schema declarations.
struct ToolSpec {
    name: &'static str,
    bench: Bench,
    stability: Stability,
    source: SchemaSource,
    /// Compiled one-line purpose. For `SchemaSource::Kernel` rows this is the
    /// fallback used when the kernel registry cannot be read.
    purpose: &'static str,
    schema: Value,
}

fn t(
    name: &'static str,
    bench: Bench,
    stability: Stability,
    source: SchemaSource,
    purpose: &'static str,
    schema: Value,
) -> ToolSpec {
    ToolSpec {
        name,
        bench,
        stability,
        source,
        purpose,
        schema,
    }
}

// ── Small schema helpers (keep the table readable, faithful to zod) ────────

/// A `z.tuple([number; n])` — a fixed-length numeric array.
fn ntuple(n: u64, desc: &str) -> Value {
    json!({
        "type": "array",
        "items": {"type": "number"},
        "minItems": n,
        "maxItems": n,
        "description": desc,
    })
}

/// The `PlaneSchema` union: `'xy'|'xz'|'yz'` or `{origin,u_axis,v_axis}`.
fn plane_schema(default_xy: bool) -> Value {
    let mut v = json!({
        "oneOf": [
            {"type": "string", "enum": ["xy", "xz", "yz"]},
            {
                "type": "object",
                "properties": {
                    "origin": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3},
                    "u_axis": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3},
                    "v_axis": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3}
                },
                "required": ["origin", "u_axis", "v_axis"]
            }
        ],
        "description": "'xy' | 'xz' | 'yz' or {origin, u_axis, v_axis} (e.g. from plane_from_face)"
    });
    if default_xy {
        if let Some(obj) = v.as_object_mut() {
            obj.insert("default".to_string(), json!("xy"));
        }
    }
    v
}

// ───────────────────────────────────────────────────────────────────────────
// THE SINGLE TOOL TABLE
//
// One row per tool, bench as a column. Schemas transcribed from the live zod
// contract in roshera-mcp/src/tools/*.ts (read 2026-07-20). Order here is by
// bench for reading; the served array is sorted by name for a stable hash.
// ───────────────────────────────────────────────────────────────────────────
fn raw_tools() -> Vec<ToolSpec> {
    use Bench::*;
    use SchemaSource::*;
    use Stability::*;

    vec![
        // ═══════════════════ CORE ═══════════════════
        t(
            "create_box",
            Core,
            Stable,
            Curated,
            "One-call analytic box: width×depth on a plane, extruded height along the plane normal.",
            json!({
                "type": "object",
                "properties": {
                    "plane": plane_schema(true),
                    "cx": {"type": "number", "default": 0, "description": "base-centre offset along plane u (mm)"},
                    "cy": {"type": "number", "default": 0, "description": "base-centre offset along plane v (mm)"},
                    "center": ntuple(3, "explicit world base-centre [x,y,z] mm; overrides plane+cx+cy"),
                    "width": {"type": "number", "exclusiveMinimum": 0, "description": "size along plane u (mm)"},
                    "depth": {"type": "number", "exclusiveMinimum": 0, "description": "size along plane v (mm)"},
                    "height": {"type": "number", "description": "extrusion along the normal (mm)"},
                    "name": {"type": "string", "description": "display name for the part"}
                },
                "required": ["width", "depth", "height"]
            }),
        ),
        t(
            "create_cylinder",
            Core,
            Stable,
            Curated,
            "One-call analytic cylinder; base-face centre at center (or cx,cy on plane), extruded height along +axis.",
            json!({
                "type": "object",
                "properties": {
                    "plane": plane_schema(true),
                    "cx": {"type": "number", "default": 0, "description": "base-centre offset along plane u (mm)"},
                    "cy": {"type": "number", "default": 0, "description": "base-centre offset along plane v (mm)"},
                    "center": ntuple(3, "explicit world base-centre [x,y,z] mm; overrides plane+cx+cy"),
                    "axis": ntuple(3, "extrusion direction [x,y,z]; defaults to the plane normal"),
                    "radius": {"type": "number", "exclusiveMinimum": 0, "description": "cylinder radius (mm)"},
                    "height": {"type": "number", "description": "extrusion length along +axis (mm)"},
                    "name": {"type": "string", "description": "display name for the part"}
                },
                "required": ["radius", "height"]
            }),
        ),
        t(
            "create_sphere",
            Core,
            Stable,
            Curated,
            "One-call analytic sphere of radius at center.",
            json!({
                "type": "object",
                "properties": {
                    "radius": {"type": "number", "exclusiveMinimum": 0, "description": "sphere radius (mm)"},
                    "center": ntuple(3, "world centre [x,y,z] mm; defaults to the origin"),
                    "name": {"type": "string", "description": "display name for the part"}
                },
                "required": ["radius"]
            }),
        ),
        t(
            "create_cone",
            Core,
            Stable,
            Curated,
            "One-call analytic cone or frustum with a true smooth cone surface (top_radius 0 = sharp apex).",
            json!({
                "type": "object",
                "properties": {
                    "center": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "default": [0, 0, 0], "description": "world base-face centre [x,y,z] mm"},
                    "axis": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "default": [0, 0, 1], "description": "apex direction from the base [x,y,z]"},
                    "base_radius": {"type": "number", "minimum": 0, "description": "radius at the base (mm)"},
                    "top_radius": {"type": "number", "minimum": 0, "default": 0, "description": "radius at the top (mm); 0 = sharp apex"},
                    "height": {"type": "number", "exclusiveMinimum": 0, "description": "base-to-top distance along axis (mm)"},
                    "name": {"type": "string", "description": "display name for the part"}
                },
                "required": ["base_radius", "height"]
            }),
        ),
        t(
            "boolean",
            Core,
            Stable,
            Kernel,
            "Combine two solids by object UUID (union/difference/intersection); both operands consumed, a new solid is born.",
            json!({
                "type": "object",
                "properties": {
                    "op": {"type": "string", "enum": ["union", "difference", "intersection"], "description": "difference cuts object_b out of object_a"},
                    "object_a": {"type": "string", "format": "uuid", "description": "object_uuid of the base solid"},
                    "object_b": {"type": "string", "format": "uuid", "description": "object_uuid of the tool solid"}
                },
                "required": ["op", "object_a", "object_b"]
            }),
        ),
        t(
            "part_rename",
            Core,
            Stable,
            Kernel,
            "Name a solid — the only way to say what a result IS. A boolean's result inherits its base's name, so an unnamed base leaves the deliverable as `solid_11`.",
            json!({
                "type": "object",
                "properties": {
                    "object_uuid": {"type": "string", "format": "uuid", "description": "object_uuid of the solid to name; for a boolean, the RESULT's uuid"},
                    "name": {"type": "string", "description": "what this solid IS, in the vocabulary of the design; trimmed, non-empty, <=200 chars"}
                },
                "required": ["object_uuid", "name"]
            }),
        ),
        t(
            "boolean_many",
            Core,
            Stable,
            Curated,
            "Batch boolean: apply many tool solids against one base sequentially; certified per step, halts at the first unsound step.",
            json!({
                "type": "object",
                "properties": {
                    "op": {"type": "string", "enum": ["union", "difference"], "description": "operation applied at each step"},
                    "base": {"type": "string", "format": "uuid", "description": "object_uuid of the base solid (kept)"},
                    "tools": {"type": "array", "items": {"type": "string", "format": "uuid"}, "minItems": 1, "maxItems": 64, "description": "object_uuids applied in order; all consumed"}
                },
                "required": ["op", "base", "tools"]
            }),
        ),
        t(
            "revolve",
            Core,
            Stable,
            Kernel,
            "Solid of revolution from a closed [r,z] meridian swept about an axis; typed profile_segments revolve to exact surfaces.",
            json!({
                "type": "object",
                "properties": {
                    "profile": {"type": "array", "items": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2}, "minItems": 3, "description": "closed [r,z] meridian (mm); auto-closes last->first. Exclusive with profile_segments."},
                    "profile_segments": {
                        "type": "array",
                        "minItems": 1,
                        "description": "typed [r,z] meridian segments in loop order (line/arc/nurbs); full-360 only. Exclusive with profile/smooth/bore_radius/wall_thickness.",
                        "items": {
                            "oneOf": [
                                {"type": "object", "properties": {"type": {"const": "line"}, "start": ntuple(2, "[r,z] start (mm)"), "end": ntuple(2, "[r,z] end (mm)")}, "required": ["type", "start", "end"]},
                                {"type": "object", "properties": {"type": {"const": "arc"}, "center": ntuple(2, "arc centre [r,z] (mm)"), "radius": {"type": "number", "exclusiveMinimum": 0}, "start_angle": {"type": "number", "description": "radians"}, "end_angle": {"type": "number", "description": "radians"}, "ccw": {"type": "boolean"}}, "required": ["type", "center", "radius", "start_angle", "end_angle", "ccw"]},
                                {"type": "object", "properties": {"type": {"const": "nurbs"}, "degree": {"type": "integer", "minimum": 1, "maximum": 7}, "control_points": {"type": "array", "items": ntuple(2, "[r,z] (mm)"), "minItems": 2}, "weights": {"type": "array", "items": {"type": "number"}}, "knots": {"type": "array", "items": {"type": "number"}}}, "required": ["type", "degree", "control_points", "knots"]}
                            ]
                        }
                    },
                    "axis_origin": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "default": [0, 0, 0], "description": "point on the revolution axis [x,y,z] mm"},
                    "axis_direction": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "default": [0, 0, 1], "description": "revolution axis direction [x,y,z]"},
                    "angle_deg": {"type": "number", "description": "sweep angle in degrees, 360 if omitted (profile_segments must be 360)"},
                    "pitch": {"type": "number", "exclusiveMinimum": 0, "description": "with turns: sweep a thread instead, raised this many mm a turn; profile (straight sides, clear of the axis) is the section of its ridge or groove"},
                    "turns": {"type": "number", "exclusiveMinimum": 0, "description": "with pitch: turns of the thread, whole or not"},
                    "left_handed": {"type": "boolean", "description": "with pitch: a left-hand thread"},
                    "segments": {"type": "integer", "minimum": 3, "maximum": 512, "default": 96, "description": "angular tessellation count for the sampled path"},
                    "smooth": {"type": "boolean", "description": "sampled-profile mode: fit a smooth NURBS wall (needs bore_radius)"},
                    "bore_radius": {"type": "number", "description": "hollow bore radius (mm) for a smooth-walled tube (with smooth=true)"},
                    "wall_thickness": {"type": "number", "description": "contoured nozzle/vessel: profile is INNER contour, outer wall offset by this (mm)"},
                    "name": {"type": "string", "description": "display name for the part"}
                },
                "required": []
            }),
        ),
        t(
            "nurbs_loft",
            Core,
            Experimental,
            Curated,
            "Watertight freeform solid: skin one NURBS surface through a stack of cross-section rings (first/last become planar caps).",
            json!({
                "type": "object",
                "properties": {
                    "sections": {"type": "array", "minItems": 2, "items": {"type": "array", "minItems": 3, "items": ntuple(3, "[x,y,z] point (mm)")}, "description": "ordered stack of OPEN rings, SAME count each (auto-closed); first/last must be planar"},
                    "degree_u": {"type": "integer", "minimum": 1, "maximum": 7, "default": 3, "description": "NURBS degree around each section"},
                    "degree_v": {"type": "integer", "minimum": 1, "maximum": 7, "default": 3, "description": "NURBS degree along the loft (3 = G2 continuity)"},
                    "name": {"type": "string", "description": "display name for the part"}
                },
                "required": ["sections"]
            }),
        ),
        t(
            "height_field",
            Core,
            Experimental,
            Curated,
            "Block whose top is a smooth spline surface over a grid of control heights: crowned pads, dished plates, terrain.",
            json!({
                "type": "object",
                "properties": {
                    "size": ntuple(2, "[x, y] size of the base (mm)"),
                    "heights": {"type": "array", "minItems": 2, "items": {"type": "array", "minItems": 2, "items": {"type": "number", "exclusiveMinimum": 0}}, "description": "control heights (mm), heights[i][j] with i along x, j along y"},
                    "knots_u": {"type": "array", "items": {"type": "number"}, "description": "clamped knots along x; even cubic if omitted"},
                    "knots_v": {"type": "array", "items": {"type": "number"}, "description": "clamped knots along y; even cubic if omitted"},
                    "origin": ntuple(3, "base corner under heights[0][0] [x,y,z] (mm)"),
                    "x_axis": ntuple(3, "way the first size runs"),
                    "y_axis": ntuple(3, "way the second size runs, square to x_axis"),
                    "name": {"type": "string", "description": "display name for the part"}
                },
                "required": ["size", "heights"]
            }),
        ),
        t(
            "scaled_loft",
            Core,
            Experimental,
            Curated,
            "Outline joined by straight lines to its scaled copy: drafted bosses, funnels, stumps. Exact walls.",
            json!({
                "type": "object",
                "properties": {
                    "outer": {"type": "array", "minItems": 1, "description": "outer loop: corners [x,y], or edges in walk order {kind:'line',start,end} | {kind:'arc',center,radius,start_angle,end_angle,ccw} (radians) | {kind:'circle',center,radius} | {kind:'nurbs',degree,control_points,weights,knots}"},
                    "holes": {"type": "array", "items": {"type": "array"}, "description": "hole loops, each as outer"},
                    "height": {"type": "number", "exclusiveMinimum": 0, "description": "how far up the copy stands (mm)"},
                    "scale": {"type": "number", "exclusiveMinimum": 0, "description": "the copy's size, 1 = the outline's"},
                    "about": ntuple(2, "point [x,y] the copy is drawn about; [0,0] if omitted"),
                    "origin": ntuple(3, "where [0,0] of the outline is [x,y,z] (mm)"),
                    "x_axis": ntuple(3, "the outline's x"),
                    "y_axis": ntuple(3, "the outline's y, square to x_axis; up is x × y"),
                    "name": {"type": "string", "description": "display name for the part"}
                },
                "required": ["outer", "height", "scale"]
            }),
        ),
        t(
            "path_sweep",
            Core,
            Experimental,
            Curated,
            "Outline following a smooth spline in space: bent bars, tubes, handles, ducts. Says how far its walls are off.",
            json!({
                "type": "object",
                "properties": {
                    "outer": {"type": "array", "minItems": 1, "description": "outer loop about the path, as for scaled_loft: corners [x,y] or typed edges"},
                    "holes": {"type": "array", "items": {"type": "array"}, "description": "hole loops, each as outer"},
                    "path": {"type": "object", "description": "{control_points: [[x,y,z],...], degree?, knots?, weights?}; an even clamped cubic if only points"},
                    "x_axis": ntuple(3, "which way the outline's x points at the start; any if omitted"),
                    "twist_deg": {"type": "number", "description": "turn about the path by its end (degrees)"},
                    "name": {"type": "string", "description": "display name for the part"}
                },
                "required": ["outer", "path"]
            }),
        ),
        t(
            "shell",
            Core,
            Stable,
            Curated,
            "Hollow a solid to a constant wall thickness (grows inward), opening the listed cap faces. Always verify_part after.",
            json!({
                "type": "object",
                "properties": {
                    "object": {"type": "string", "format": "uuid", "description": "object_uuid of the solid to hollow"},
                    "thickness": {"type": "number", "description": "inward wall thickness (mm); must be non-zero"},
                    "faces_to_remove": {"type": "array", "items": {"type": "integer", "minimum": 0}, "default": [], "description": "cap face ids to open; [] = fully closed void"}
                },
                "required": ["object", "thickness"]
            }),
        ),
        t(
            "fillet_edges",
            Core,
            Stable,
            Kernel,
            "Round (fillet) edges with a constant radius, a conic or a curvature-continuous section, or a ball over the face between two others; omit edge_ids to blend all edges. Identity-preserving.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "radius": {"type": "number", "exclusiveMinimum": 0, "description": "fillet radius (mm); omit with reach or for a full round"},
                    "edge_ids": {"type": "array", "items": {"type": "integer", "minimum": 0}, "description": "edges to round (from select_edge or a render 'ids' legend); omit for ALL edges"},
                    "faces": {"type": "array", "items": {"type": "integer", "minimum": 0}, "minItems": 2, "maxItems": 3, "description": "instead of edge_ids: the 2 faces to round between; or 3, the one between in the middle, and no radius for a full round"},
                    "section": {"type": "string", "enum": ["circular", "conic", "curvature_continuous"], "description": "cross-section (default circular); conic needs rho"},
                    "rho": {"type": "number", "description": "conic fullness, 0 to 1 (0.5 = parabola)"},
                    "center_radius": {"type": "number", "exclusiveMinimum": 0, "description": "curvature_continuous: radius at the middle of the section (mm)"},
                    "reach": {"type": "number", "exclusiveMinimum": 0, "description": "size by the distance to where the round meets each face, instead of radius (mm)"},
                    "setback": {"type": "number", "exclusiveMinimum": 0, "description": "where three edges meet: start the corner patch this far along each edge (mm)"},
                    "mixed_corner": {"type": "string", "enum": ["hollow", "raised"], "description": "shape where convex and concave edges meet at one vertex: hollow (default) or raised"}
                },
                "required": ["part_id"]
            }),
        ),
        t(
            "chamfer_edges",
            Core,
            Stable,
            Kernel,
            "Bevel (chamfer) edges with an equal-distance flat setback on each adjacent face; omit edge_ids to chamfer all edges.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "distance": {"type": "number", "exclusiveMinimum": 0, "description": "setback distance on each face (mm), for every edge"},
                    "distances": {"type": "array", "items": {"type": "number", "exclusiveMinimum": 0}, "description": "instead of distance: one per edge_ids entry, in the same order (mm)"},
                    "edge_ids": {"type": "array", "items": {"type": "integer", "minimum": 0}, "description": "edges to bevel; omit for ALL edges"}
                },
                "required": ["part_id"]
            }),
        ),
        t(
            "extrude_face",
            Core,
            Stable,
            Curated,
            "Move one flat face of a part along its normal, the walls round it with it: a positive distance adds material, a negative one removes it. Identity-preserving.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "integer part_id; or object_uuid"},
                    "object_uuid": {"type": "string", "format": "uuid", "description": "part object uuid; or part_id"},
                    "face_id": {"type": "integer", "minimum": 0, "description": "the flat face to move (from select_face or a render 'ids' legend)"},
                    "distance": {"type": "number", "description": "how far (mm), not 0: positive out of the part, negative into it"},
                    "acknowledge_unsound": {"type": "boolean", "description": "proceed on a part whose certificate is not sound"}
                },
                "required": ["face_id", "distance"]
            }),
        ),
        t(
            "transform",
            Core,
            Stable,
            Curated,
            "Move and/or rotate a solid in place by object_uuid (identity preserved). Rotation applies first, then translation.",
            json!({
                "type": "object",
                "properties": {
                    "object": {"type": "string", "format": "uuid", "description": "object_uuid of the solid to move"},
                    "translation": ntuple(3, "[dx, dy, dz] world-space offset (mm)"),
                    "rotation": {
                        "type": "object",
                        "description": "optional rotation; applied before translation",
                        "properties": {
                            "axis": ntuple(3, "rotation axis direction [x,y,z]"),
                            "angle_deg": {"type": "number", "description": "rotation angle in degrees"},
                            "center": ntuple(3, "pivot point [x,y,z] mm; default origin")
                        },
                        "required": ["axis", "angle_deg"]
                    }
                },
                "required": ["object"]
            }),
        ),
        t(
            "drill_pattern",
            Core,
            Experimental,
            Curated,
            "One-call bolt-circle: create count bore cylinders on a ring and subtract them from a target; certified per hole.",
            json!({
                "type": "object",
                "properties": {
                    "object": {"type": "string", "format": "uuid", "description": "object_uuid of the solid to drill"},
                    "plane": plane_schema(true),
                    "center": ntuple(3, "world-space ring centre [x,y,z] mm; overrides the plane origin"),
                    "axis": ntuple(3, "world-space bore direction [x,y,z]; overrides the plane normal"),
                    "cx": {"type": "number", "default": 0, "description": "ring-centre offset along plane u (mm)"},
                    "cy": {"type": "number", "default": 0, "description": "ring-centre offset along plane v (mm)"},
                    "count": {"type": "integer", "minimum": 1, "maximum": 64, "description": "number of holes"},
                    "ring_r": {"type": "number", "exclusiveMinimum": 0, "description": "radius the hole centres sit on (mm)"},
                    "hole_r": {"type": "number", "exclusiveMinimum": 0, "description": "bore radius (mm)"},
                    "depth": {"type": "number", "exclusiveMinimum": 0, "description": "bore length (mm); overshoot the part"},
                    "z_offset": {"type": "number", "default": -1, "description": "bore start along the normal (mm); -1 = 1mm under the plane"},
                    "start_angle_deg": {"type": "number", "default": 0, "description": "angle of the first hole about the ring (degrees)"}
                },
                "required": ["object", "count", "ring_r", "hole_r", "depth"]
            }),
        ),
        t(
            "delete_part",
            Core,
            Stable,
            Curated,
            "Delete one part (timeline-recorded, undo-safe). Kernel part ids renumber after deletion.",
            json!({
                "type": "object",
                "properties": {"part_id": {"type": "integer", "description": "kernel part id from list_parts"}},
                "required": ["part_id"]
            }),
        ),
        t(
            "clear_parts",
            Core,
            Stable,
            Curated,
            "Delete every part (each deletion timeline-recorded, undo-safe). Needs confirm: true.",
            json!({"type": "object", "properties": {"confirm": {"type": "boolean", "description": "must be true"}}, "required": []}),
        ),
        t(
            "list_parts",
            Core,
            Stable,
            Curated,
            "List every part in the live model (id, name, kind).",
            json!({"type": "object", "properties": {}, "required": []}),
        ),
        t(
            "get_part",
            Core,
            Stable,
            Curated,
            "Full report for one part: world placement, topology fingerprint, name.",
            json!({
                "type": "object",
                "properties": {"part_id": {"type": "integer", "description": "kernel part id from list_parts"}},
                "required": ["part_id"]
            }),
        ),
        t(
            "render_part",
            Core,
            Stable,
            Curated,
            "See a part: deterministic offscreen render; mode 'ids' returns a colour->face_id legend, 'diagnostic' highlights defects.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "mode": {"type": "string", "enum": ["shaded", "ids", "depth", "normals", "diagnostic"], "default": "shaded", "description": "render channel"},
                    "view": {"type": "string", "enum": ["iso", "front", "top", "right"], "default": "iso", "description": "camera view"},
                    "size": {"type": "integer", "minimum": 64, "maximum": 2048, "default": 512, "description": "image size in px"},
                    "az": {"type": "number"},
                    "el": {"type": "number"}
                },
                "required": ["part_id"]
            }),
        ),
        t(
            "guide_attention",
            Core,
            Stable,
            Curated,
            "GUIDE the person's attention: drive their open app -- switch workspace, move the camera, select a feature (lit, arrowed, sizes), highlight faces, jump the history slider -- under a pausable 'Claude is showing you' bar with your caption. Changes no geometry; delivered_to 0 = no app open.",

            json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["workspace", "view", "feature", "faces", "step"], "description": "what to show"},
                    "mode": {"type": "string", "enum": ["part", "assembly", "drawing", "dfm", "simulate"], "description": "workspace: which one"},
                    "view": {"type": "string", "enum": ["iso", "front", "back", "top", "bottom", "left", "right", "fit"], "description": "camera: which side, or fit"},
                    "name": {"type": "string", "description": "feature: its name in the history (e.g. Bore)"},
                    "anchor": {"type": "integer", "description": "feature: its anchor step (instead of a name)"},
                    "solid_id": {"type": "integer", "description": "faces: the part id"},
                    "face_ids": {"type": "array", "items": {"type": "integer"}, "description": "faces: kernel face ids"},
                    "sequence": {"type": "integer", "description": "step: the history step to show"},
                    "caption": {"type": "string", "description": "one line the person reads: what you point at and why"}
                },
                "required": ["action"]
            }),
        ),
        t(
            "scene_view",
            Core,
            Stable,
            Curated,
            "See the whole scene: composite every part into one image from an orbit camera (azimuth/elevation, world-Z up).",
            json!({
                "type": "object",
                "properties": {
                    "az": {"type": "number", "default": 35, "description": "azimuth degrees around world Z"},
                    "el": {"type": "number", "default": 20, "description": "elevation degrees above the horizon"},
                    "mode": {"type": "string", "enum": ["shaded", "ids", "depth", "normals", "diagnostic"], "default": "shaded", "description": "render channel"},
                    "size": {"type": "integer", "minimum": 64, "maximum": 2048, "default": 720, "description": "image size in px"},
                    "quality": {"type": "string", "enum": ["coarse", "medium", "fine"], "default": "medium", "description": "coarse=fast, fine=resolve curved silhouettes"}
                },
                "required": []
            }),
        ),
        t(
            "section_view",
            Core,
            Stable,
            Curated,
            "Cutaway: slice a part with a plane (point p + normal) and return the cross-section image + section area.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "p": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "default": [0, 0, 0], "description": "a point on the cutting plane [x,y,z] mm"},
                    "normal": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "default": [1, 0, 0], "description": "the cutting-plane normal [x,y,z]"}
                },
                "required": ["part_id"]
            }),
        ),
        t(
            "verify_part",
            Core,
            Stable,
            Curated,
            "Explicit full certificate: brep_valid + watertight + manifold + self-intersection-free + tessellation/mesh-quality, with a diagnostic image.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "view": {"type": "string", "enum": ["iso", "front", "top", "right"], "default": "iso", "description": "camera view for the diagnostic image"}
                },
                "required": ["part_id"]
            }),
        ),
        t(
            "mass_properties",
            Core,
            Stable,
            Curated,
            "Exact mass properties: volume, mass, centre of mass, inertia tensor + principal moments/axes (accuracy-gated).",
            json!({
                "type": "object",
                "properties": {"part_id": {"type": "integer", "description": "kernel part id from list_parts"}},
                "required": ["part_id"]
            }),
        ),
        t(
            "document_units",
            Core,
            Stable,
            Curated,
            "Display-only document unit (mm/cm/m/in/ft); omit to read, provide to set. Geometry stays mm-native.",
            json!({
                "type": "object",
                "properties": {"unit": {"type": "string", "enum": ["mm", "cm", "m", "in", "ft"], "description": "omit to read; provide to set"}},
                "required": []
            }),
        ),
        t(
            "document_rename",
            Core,
            Stable,
            Curated,
            "Rename a document's catalog entry — display name only, never geometry, timeline, or id. Omit document_id to rename the active document.",
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "new display name — trimmed server-side; non-empty; ≤200 chars; no control characters"},
                    "document_id": {"type": "string", "description": "document id to rename; omit to rename the currently active document"}
                },
                "required": ["name"]
            }),
        ),
        t(
            "set_part_color",
            Core,
            Stable,
            Curated,
            "Set a part's display RGB for scene_view renders. Registry-only — does not modify geometry.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "r": {"type": "integer", "minimum": 0, "maximum": 255},
                    "g": {"type": "integer", "minimum": 0, "maximum": 255},
                    "b": {"type": "integer", "minimum": 0, "maximum": 255}
                },
                "required": ["part_id", "r", "g", "b"]
            }),
        ),
        t(
            "select_face",
            Core,
            Stable,
            Curated,
            "Address a face by description (kind, normal_dir, extremal tie-breaker); the kernel resolves it or refuses.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "kind": {"type": "string", "enum": ["any", "planar", "cylindrical", "spherical", "conical", "toroidal", "nurbs"], "default": "any", "description": "surface-type filter"},
                    "normal_dir": ntuple(3, "keep faces whose outward normal aligns with this [x,y,z]"),
                    "extremal": {"type": "string", "enum": ["none", "largest_area", "smallest_area", "most_along"], "default": "none", "description": "tie-breaker among matches"},
                    "along": ntuple(3, "direction [x,y,z] for the most_along extremal"),
                    "angle_tol_deg": {"type": "number", "default": 12, "description": "angular tolerance (degrees) for the normal_dir match"}
                },
                "required": ["part_id"]
            }),
        ),
        t(
            "select_edge",
            Core,
            Stable,
            Curated,
            "Address an edge by description (curve_kind, blend filter, convexity, extremal); the kernel resolves it or refuses.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer"},
                    "curve_kind": {"type": "string", "enum": ["any", "line", "arc", "circle", "nurbs"], "default": "any"},
                    "blend": {"type": "string", "enum": ["any", "filleted", "chamfered", "unblended"], "default": "any"},
                    "convexity": {"type": "string", "enum": ["any", "convex", "concave"], "default": "any"},
                    "direction": ntuple(3, "direction [x,y,z]"),
                    "extremal": {"type": "string", "enum": ["none", "longest", "shortest", "most_along"], "default": "none"},
                    "along": ntuple(3, "direction [x,y,z] for most_along"),
                    "angle_tol_deg": {"type": "number", "default": 12}
                },
                "required": ["part_id"]
            }),
        ),
        t(
            "import_step",
            Core,
            Stable,
            Curated,
            "Import a STEP file (AP203/214/242) as real B-Rep solids; give a path OR inline content. Every solid gets the full certificate.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "filesystem path to a .step/.stp file (read locally by the server)"},
                    "content": {"type": "string", "description": "inline STEP file text"},
                    "name": {"type": "string", "description": "display-name prefix for imported parts"}
                },
                "required": []
            }),
        ),
        t(
            "export_part",
            Core,
            Stable,
            Curated,
            "Export parts to a real CAD file on disk (STEP AP242 / STL / OBJ) and return the absolute path.",
            json!({
                "type": "object",
                "properties": {
                    "format": {"type": "string", "enum": ["STEP", "STL", "OBJ"], "default": "STEP", "description": "output file format"},
                    "objects": {"type": "array", "items": {"type": "string", "format": "uuid"}, "default": [], "description": "object_uuids to export; empty = every solid"},
                    "file_name": {"type": "string", "pattern": "^[\\w.-]+$", "description": "file name without directory, e.g. flange_2in.step"},
                    "save_path": {"type": "string", "description": "absolute destination path; overrides file_name/Desktop"},
                    "quality": {"type": "string", "enum": ["Low", "Medium", "High"], "default": "High", "description": "tessellation quality for STL/OBJ meshes"}
                },
                "required": ["file_name"]
            }),
        ),
        t(
            "get_pointer",
            Core,
            Stable,
            Curated,
            "What the human is pointing at in the viewport: latest click (object, face_id, world position) + kernel hover report.",
            json!({"type": "object", "properties": {}, "required": []}),
        ),
        t(
            "user_context",
            Core,
            Stable,
            Curated,
            "The PERSON's live attention in their open app, by persistent id: the part/face/edge/vertex under their cursor and the ones they picked, plus active tool and history feature. state live|stale|paused|none; an entity that no longer resolves says why. Read it before acting on 'this', 'here', 'that one'.",
            json!({"type": "object", "properties": {}, "required": []}),
        ),
        t(
            "timeline_mould",
            Timeline,
            Experimental,
            Curated,
            "Edit a recorded parameter and re-derive the model (#64 parametric DAG); the edit is appended as a param.mould override event. An agent's value change is refused (policy) with an approval request; after the person approves it in the app, call again with approval_request_id.",
            json!({
                "type": "object",
                "properties": {
                    "value": {"type": "number", "description": "the new dimensional value"},
                    "target_event_id": {"type": "string", "description": "event UUID to edit (with `parameter`)"},
                    "parameter": {"type": "string", "description": "raw numeric parameter key on the target event, e.g. 'radius'"},
                    "name": {"type": "string", "description": "stable parameter name to target (see bind_parameter_name)"},
                    "branch": {"type": "string", "default": "main"},
                    "approval_request_id": {"type": "string", "format": "uuid", "description": "the approval request a refusal of this mould named, after the person approved it in the app"}
                },
                "required": ["value"]
            }),
        ),
        t(
            "bind_parameter_name",
            Timeline,
            Experimental,
            Curated,
            "Bind a stable name to a recorded (event, parameter) so a mould can target it by name (#64 Slice 3).",
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "the name to bind, e.g. 'bore_diameter'"},
                    "target_event_id": {"type": "string", "description": "event UUID whose parameter to name"},
                    "parameter": {"type": "string", "description": "raw numeric parameter key, e.g. 'radius'"},
                    "branch": {"type": "string", "default": "main"}
                },
                "required": ["name", "target_event_id", "parameter"]
            }),
        ),
        t(
            "rebuild_certificate",
            Timeline,
            Experimental,
            Curated,
            "The honest per-feature rebuild certificate for a branch's current state (#64 Slice 5): Rebuilt/Unaffected/Failed/Dangling/Blocked.",
            json!({
                "type": "object",
                "properties": {"branch": {"type": "string", "default": "main"}},
                "required": []
            }),
        ),
        t(
            "timeline_dependencies",
            Timeline,
            Experimental,
            Curated,
            "Which feature is built from which: the branch's recorded operations as a graph (each event and the earlier events it uses); with from_seq or from_event, the downstream impact of an edit there: the features it would affect and rebuild, in order. Read-only.",
            json!({
                "type": "object",
                "properties": {
                    "branch": {"type": "string", "default": "main"},
                    "from_seq": {"type": "integer"},
                    "from_event": {"type": "string", "format": "uuid"}
                },
                "required": []
            }),
        ),
        t(
            "timeline_material_change",
            Timeline,
            Experimental,
            Curated,
            "What an edit did to the material: where material was added or removed between two steps (each region's centre, extent, estimated volume and bounding surface kind) plus both states' exact volumes. Measured on the exact solid; region sizes are estimates at the stated cell size. Read-only.",
            json!({
                "type": "object",
                "properties": {
                    "branch": {"type": "string", "default": "main"},
                    "from_seq": {"type": "integer"},
                    "to_seq": {"type": "integer"},
                    "n": {"type": "integer"}
                },
                "required": ["from_seq", "to_seq"]
            }),
        ),
        t(
            "timeline_scrub",
            Timeline,
            Experimental,
            Curated,
            "Look at the scene as of a past event — non-destructive; returns object count + mesh stats at that moment.",
            json!({
                "type": "object",
                "properties": {
                    "branch": {"type": "string", "default": "main"},
                    "sequence": {"type": "integer"}
                },
                "required": ["sequence"]
            }),
        ),
        t(
            "clear_timeline",
            Timeline,
            Stable,
            Curated,
            "Reset a timeline branch to zero events and wipe the live model to match — destructive and irreversible.",
            json!({
                "type": "object",
                "properties": {
                    "branch_id": {"type": "string", "default": "main", "description": "branch to clear; 'main' is the trunk"},
                    "confirm": {"type": "boolean", "description": "must be true"}
                },
                "required": []
            }),
        ),
        // ── Timeline agent surface (2026-07-31 slice): the timeline as the
        // agent's memory (history/checkpoints/undo/redo) and its
        // parallel-work substrate (branch/merge/conflicts). ──
        t(
            "timeline_history",
            Timeline,
            Experimental,
            Curated,
            "Read a branch's recorded design history in sequence order (id, kind, author, affected parts); page with start/limit.",
            json!({
                "type": "object",
                "properties": {
                    "branch": {"type": "string", "default": "main", "description": "timeline branch id ('main' = trunk)"},
                    "start": {"type": "integer", "minimum": 0, "default": 0, "description": "first event sequence number to return"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 1000, "default": 100, "description": "max events to return"},
                    "include_operations": {"type": "boolean", "default": false, "description": "include each event's full recorded operation payload"}
                },
                "required": []
            }),
        ),
        // Task #10 — retrieval of a certified past build as a plan. Timeline
        // bench because it reads the recorded log and the certificates on it;
        // it creates no geometry. Must stay byte-consistent with
        // `roshera-mcp/src/registry.ts` (`BENCH_OF.recipe_get`) — the ontology
        // gate (o5) asserts the two independently-maintained tables agree.
        t(
            "recipe_get",
            Timeline,
            Experimental,
            Curated,
            "Retrieve a proven build as a re-parameterizable recipe: ordered op kinds, recorded params, recorded intent, covering checkpoints, and the certificates as recorded. Addressable by branch or by any document id (read from durable storage; the document is NOT opened).",
            json!({
                "type": "object",
                "properties": {
                    "reference": {"type": "string", "default": "main", "description": "branch id ('main' = trunk) or a document id"},
                    "from": {"type": "integer", "minimum": 0, "description": "first event sequence to include — scope the recipe to one decision's span"},
                    "to": {"type": "integer", "minimum": 0, "description": "last event sequence to include (inclusive)"},
                    "include_params": {"type": "boolean", "default": true, "description": "include each step's verbatim recorded params"}
                },
                "required": []
            }),
        ),
        t(
            "timeline_branch",
            Timeline,
            Experimental,
            Curated,
            "Fork a timeline branch before speculative work (isolated event-log lane; live scene stays shared); authorship records the agent.",
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "description": "branch name"},
                    "parent": {"type": "string", "default": "main", "description": "parent branch id"},
                    "agent_id": {"type": "string", "description": "logical agent identity recorded as branch author; omit = this agent"},
                    "description": {"type": "string", "description": "what this branch explores"},
                    "activate": {"type": "boolean", "default": false, "description": "also switch kernel recording to the new branch"}
                },
                "required": ["name"]
            }),
        ),
        t(
            "timeline_branches",
            Timeline,
            Experimental,
            Curated,
            "List timeline branches (state, author, agent_id, event counts, fork point); filter by state or agent_id.",
            json!({
                "type": "object",
                "properties": {
                    "state": {"type": "string", "enum": ["active", "merged", "abandoned", "completed"], "description": "keep only branches in this state"},
                    "agent_id": {"type": "string", "description": "keep only branches authored by this agent id"}
                },
                "required": []
            }),
        ),
        t(
            "timeline_switch",
            Timeline,
            Experimental,
            Curated,
            "Switch the kernel's recording branch: subsequent geometry ops append their events to this branch (process-global).",
            json!({
                "type": "object",
                "properties": {
                    "branch": {"type": "string", "description": "branch id to record onto ('main' or a branch UUID)"}
                },
                "required": ["branch"]
            }),
        ),
        t(
            "timeline_merge",
            Timeline,
            Experimental,
            Curated,
            "Merge a branch into a target: typed conflict witnesses on refusal, statistics + the target's rebuild certificate on success.",
            json!({
                "type": "object",
                "properties": {
                    "source": {"type": "string", "description": "branch id to merge FROM"},
                    "target": {"type": "string", "default": "main", "description": "branch id to merge INTO"},
                    "strategy": {"type": "string", "enum": ["three-way", "fast-forward", "squash"], "default": "three-way", "description": "'three-way' detects + reports typed conflicts; 'fast-forward' refuses on divergence"},
                    "message": {"type": "string", "description": "squash commit message (squash strategy only)"},
                    "certify": {"type": "boolean", "default": true, "description": "on success, attach the target branch's rebuild certificate"}
                },
                "required": ["source"]
            }),
        ),
        t(
            "timeline_conflicts",
            Timeline,
            Experimental,
            Curated,
            "Read-only merge preview: branch relationship (up_to_date/fast_forward/divergent) + the exact typed conflicts a three-way merge would report.",
            json!({
                "type": "object",
                "properties": {
                    "source": {"type": "string", "description": "branch id to preview merging FROM"},
                    "target": {"type": "string", "default": "main", "description": "branch id to preview merging INTO"}
                },
                "required": ["source"]
            }),
        ),
        t(
            "timeline_checkpoint",
            Timeline,
            Experimental,
            Curated,
            "Record a named checkpoint capturing a branch's event range — a stable landmark to scrub back to or cite in review.",
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "description": "checkpoint name"},
                    "description": {"type": "string", "description": "what this state is"},
                    "branch": {"type": "string", "default": "main", "description": "branch whose event range to capture"}
                },
                "required": ["name"]
            }),
        ),
        t(
            "timeline_checkpoints",
            Timeline,
            Experimental,
            Curated,
            "List named design states (checkpoints): id, name, description, captured event range, author, timestamp.",
            json!({"type": "object", "properties": {}, "required": []}),
        ),
        t(
            "timeline_undo",
            Timeline,
            Experimental,
            Curated,
            "Step the agent's timeline cursor back one operation and re-derive the live model; honest {can_undo:false} at the beginning.",
            json!({"type": "object", "properties": {}, "required": []}),
        ),
        t(
            "timeline_redo",
            Timeline,
            Experimental,
            Curated,
            "Step the agent's timeline cursor forward one operation (after undo) and re-derive the live model.",
            json!({"type": "object", "properties": {}, "required": []}),
        ),
        // ═══════════════════ SKETCH ═══════════════════
        t(
            "create_sketch",
            Sketch,
            Stable,
            Curated,
            "Start a click-draft sketch session on a plane; returns sketch_id for sketch_points/sketch_add_shape/sketch_extrude.",
            json!({
                "type": "object",
                "properties": {
                    "plane": plane_schema(false),
                    "tool": {"type": "string", "enum": ["rectangle", "circle", "polyline"], "description": "first shape's kind"}
                },
                "required": ["plane", "tool"]
            }),
        ),
        t(
            "sketch_add_shape",
            Sketch,
            Stable,
            Curated,
            "Add another shape to an existing sketch (e.g. hole circles inside an outer boundary). Returns the new shape_index.",
            json!({
                "type": "object",
                "properties": {
                    "sketch_id": {"type": "string", "description": "sketch_id from create_sketch"},
                    "tool": {"type": "string", "enum": ["rectangle", "circle", "polyline"], "description": "shape kind to add"}
                },
                "required": ["sketch_id", "tool"]
            }),
        ),
        t(
            "sketch_points",
            Sketch,
            Stable,
            Curated,
            "Batch-add plane-local points to a sketch shape in one call.",
            json!({
                "type": "object",
                "properties": {
                    "sketch_id": {"type": "string", "description": "sketch_id from create_sketch"},
                    "points": {"type": "array", "minItems": 1, "items": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2}, "description": "plane-local [u,v] points (mm)"},
                    "shape_index": {"type": "integer", "description": "target shape (from sketch_add_shape); omit = first shape"}
                },
                "required": ["sketch_id", "points"]
            }),
        ),
        t(
            "sketch_extrude",
            Sketch,
            Stable,
            Curated,
            "Extrude the sketch into a solid along the plane normal (multi-shape sketches get region detection).",
            json!({
                "type": "object",
                "properties": {
                    "sketch_id": {"type": "string", "description": "sketch_id from create_sketch"},
                    "distance": {"type": "number", "description": "extrusion length (mm) along the plane normal; sign sets direction"},
                    "name": {"type": "string", "description": "display name for the part"}
                },
                "required": ["sketch_id", "distance"]
            }),
        ),
        t(
            "plane_from_face",
            Sketch,
            Stable,
            Curated,
            "Derive a sketch plane from an existing planar face; returns {origin, u_axis, v_axis} to pass as a plane.",
            json!({
                "type": "object",
                "properties": {
                    "object_id": {"type": "string", "format": "uuid", "description": "the part's public object UUID"},
                    "face_id": {"type": "integer", "description": "planar face id from get_pointer or a render 'ids' legend"}
                },
                "required": ["object_id", "face_id"]
            }),
        ),
        // Sketch-on-face for the PARAMETRIC path. Classified `sketch` on the
        // MCP side in 105607ed when it was found sitting in the `meta`
        // fallback and invisible on the sketch bench — but this curated table
        // was never updated to match, so the same tool had no backend row at
        // all until the ontology gate surfaced it. Note `object_uuid` here,
        // not `object_id` as its non-parametric sibling `plane_from_face`
        // above uses: transcribed verbatim from the zod contract in
        // roshera-mcp/src/tools/psketch.ts, which is the wire truth.
        t(
            "psketch_plane_from_face",
            Sketch,
            Stable,
            Curated,
            "Derive a custom sketch plane from a planar face of an existing part (sketch-on-face); returns {origin, u_axis, v_axis} to pass as `plane` to psketch_extrude/psketch_revolve. The frame's normal points OUT of the part. Refuses typed when the face is not planar or not owned by the part.",
            json!({
                "type": "object",
                "properties": {
                    "object_uuid": {"type": "string", "format": "uuid", "description": "part object uuid (e.g. from list_parts)"},
                    "face_id": {"type": "integer", "minimum": 0, "description": "kernel face id on that part (inspect/perception tools list them)"}
                },
                "required": ["object_uuid", "face_id"]
            }),
        ),
        t(
            "psketch_begin",
            Sketch,
            Stable,
            Curated,
            "Start a new parametric sketch session (constraint-solver backed, XY plane) and return its csketch_id.",
            json!({"type": "object", "properties": {}, "required": []}),
        ),
        t(
            "psketch_add_entity",
            Sketch,
            Stable,
            Curated,
            "Add one entity (point/line/circle/arc/rectangle/polyline/spline) to a parametric sketch. Returns the entity id.",
            json!({
                "type": "object",
                "properties": {
                    "csketch_id": {"type": "string", "format": "uuid", "description": "csketch_id from psketch_begin"},
                    "kind": {"type": "string", "enum": ["point", "line", "circle", "arc", "rectangle", "polyline", "spline"], "description": "entity type; see description for each type's params"},
                    "params": {"type": "object", "description": "entity params for `kind` (sketch-plane mm/radians)"}
                },
                "required": ["csketch_id", "kind", "params"]
            }),
        ),
        t(
            "psketch_constrain",
            Sketch,
            Stable,
            Curated,
            "Add a geometric/continuity/dimensional constraint to a parametric sketch (incl. G1/G2 continuity).",
            json!({
                "type": "object",
                "properties": {
                    "csketch_id": {"type": "string", "format": "uuid", "description": "csketch_id from psketch_begin"},
                    "constraint_type": {"type": "object", "description": "the constraint, e.g. {Horizontal:{}} or {Distance:80.0} (mm) / {Angle:1.57} (radians)"},
                    "entities": {"type": "array", "items": {"type": "object"}, "description": "target entity refs, e.g. [{Line:uuid}] or [{Point:uuid},{Point:uuid}]"}
                },
                "required": ["csketch_id", "constraint_type", "entities"]
            }),
        ),
        t(
            "psketch_solve",
            Sketch,
            Stable,
            Curated,
            "Run the Newton-Raphson solver; converged = geometry satisfies every constraint exactly.",
            json!({
                "type": "object",
                "properties": {"csketch_id": {"type": "string", "format": "uuid", "description": "csketch_id from psketch_begin"}},
                "required": ["csketch_id"]
            }),
        ),
        t(
            "psketch_certify",
            Sketch,
            Stable,
            Curated,
            "Full certified-sketch verdict: solver status, per-constraint residuals, per-entity constrainment, conflict witnesses, DOF summary.",
            json!({
                "type": "object",
                "properties": {"csketch_id": {"type": "string", "format": "uuid", "description": "csketch_id from psketch_begin"}},
                "required": ["csketch_id"]
            }),
        ),
        t(
            "psketch_dof",
            Sketch,
            Stable,
            Curated,
            "DOF summary + per-entity constrainment: which entities are fully constrained, which still move, which are over-constrained.",
            json!({
                "type": "object",
                "properties": {"csketch_id": {"type": "string", "format": "uuid", "description": "csketch_id from psketch_begin"}},
                "required": ["csketch_id"]
            }),
        ),
        t(
            "psketch_op",
            Sketch,
            Experimental,
            Curated,
            "Sketch operation maintained by minted constraints: trim/extend/offset/mirror/linear|circular|curve|phyllotaxis pattern/construction, and exact tangent-arc outlines: fillet/chamfer a corner, slot, rounded_rectangle.",
            json!({
                "type": "object",
                "properties": {
                    "csketch_id": {"type": "string", "format": "uuid", "description": "csketch_id from psketch_begin"},
                    "op": {"type": "string", "enum": ["trim", "extend", "offset", "mirror", "linear_pattern", "circular_pattern", "curve_pattern", "phyllotaxis_pattern", "construction", "fillet", "chamfer", "slot", "rounded_rectangle"], "description": "operation; see description for each op's params"},
                    "params": {"type": "object", "description": "op params (lengths mm, angles radians)"}
                },
                "required": ["csketch_id", "op", "params"]
            }),
        ),
        t(
            "psketch_edit",
            Sketch,
            Stable,
            Curated,
            "Change or remove what a parametric sketch already has: list its constraints, set the value of one dimension, remove a constraint, delete entities.",
            json!({
                "type": "object",
                "properties": {
                    "csketch_id": {"type": "string", "format": "uuid", "description": "csketch_id from psketch_begin"},
                    "action": {"type": "string", "enum": ["list", "set_value", "remove_constraint", "delete"]},
                    "constraint_id": {"type": "string", "format": "uuid", "description": "for set_value and remove_constraint"},
                    "value": {"type": "number", "description": "for set_value: mm, or radians for an angle"},
                    "entities": {"type": "array", "items": {"type": "object"}, "description": "for delete: entity refs, e.g. [{Line: uuid}]"}
                },
                "required": ["csketch_id", "action"]
            }),
        ),
        t(
            "psketch_extrude",
            Sketch,
            Stable,
            Curated,
            "Extrude the parametric sketch's closed regions into a solid (hole-aware).",
            json!({
                "type": "object",
                "properties": {
                    "csketch_id": {"type": "string", "format": "uuid", "description": "csketch_id from psketch_begin"},
                    "distance": {"type": "number", "description": "extrusion length (mm); sign sets direction"},
                    "name": {"type": "string", "description": "display name for the part"}
                },
                "required": ["csketch_id", "distance"]
            }),
        ),
        t(
            "psketch_revolve",
            Sketch,
            Stable,
            Curated,
            "Revolve the parametric sketch's closed regions about an in-plane axis (typed-analytic where honest).",
            json!({
                "type": "object",
                "properties": {
                    "csketch_id": {"type": "string", "format": "uuid", "description": "csketch_id from psketch_begin"},
                    "axis_origin": ntuple(2, "point on the axis, sketch-plane coords [x,y] mm"),
                    "axis_direction": ntuple(2, "axis direction in sketch-plane coords [x,y]"),
                    "angle_deg": {"type": "number", "description": "degrees, default 360"},
                    "angle": {"type": "number", "description": "radians, deprecated"},
                    "segments": {"type": "integer", "minimum": 3, "maximum": 512, "description": "angular tessellation count for sampled loops"},
                    "name": {"type": "string", "description": "display name for the part"}
                },
                "required": ["csketch_id", "axis_origin", "axis_direction"]
            }),
        ),
        // ═══════════════════ ASSEMBLY ═══════════════════
        // No rows here: the twelve assembly tools are DEFINED in
        // `agent_tools/assembly.json` (single-registry stage 1) and
        // `build_registry` serves them from there, so this table holds no
        // second copy of their schemas.
        // ═══════════════════ DRAWING ═══════════════════
        t(
            "make_drawing",
            Drawing,
            Stable,
            Curated,
            "Generate a 2D engineering drawing: standard four-view sheet with hidden-line removal, centerlines, auto dimensions + a quality report.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part/solid id from list_parts"},
                    "name": {"type": "string", "description": "title-block name for the sheet"},
                    "projection": {"type": "string", "enum": ["first", "third"], "description": "first-angle (ISO) or third-angle (ASME, default)"},
                    "orientation": {"type": "string", "enum": ["landscape", "portrait"], "description": "paper orientation; omit to let the sheet search try both and keep the better"}
                },
                "required": ["part_id"]
            }),
        ),
        t(
            "drawing_set_dimension",
            Drawing,
            Experimental,
            Curated,
            "Edit the part from its drawing: set a sheet dimension to a new size; the one recorded parameter that drives it is changed and the part and sheet rebuild. Refused typed when none or several drive it, and (policy) for an agent until the person approves the approval request the refusal names; then call again with approval_request_id.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "dimension_id": {"type": "string", "description": "dimension id from drawing_read_semantics"},
                    "value": {"type": "number", "description": "new size (mm; degrees for an angle)"},
                    "approval_id": {"type": "string", "format": "uuid", "description": "a person's direct approval of exactly this change (POST /api/approvals, sent by the person)"},
                    "approval_request_id": {"type": "string", "format": "uuid", "description": "the approval request a refusal of this change named, after the person approved it in the app"}
                },
                "required": ["drawing_id", "dimension_id", "value"]
            }),
        ),
        t(
            "drawing_set_projection",
            Drawing,
            Experimental,
            Curated,
            "Lay a sheet out first-angle (ISO) or third-angle (ASME); kept when the part is edited.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "projection": {"type": "string", "enum": ["first", "third"], "description": "projection method"}
                },
                "required": ["drawing_id", "projection"]
            }),
        ),
        t(
            "drawing_set_sheet",
            Drawing,
            Experimental,
            Curated,
            "Put an existing sheet on other paper and/or another scale; refused with the overflow when the views do not fit.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "sheet_size": {"type": "string", "enum": ["A4", "A3", "A2", "A1", "A0"], "description": "ISO 216 paper size"},
                    "orientation": {"type": "string", "enum": ["landscape", "portrait"], "description": "which way up; omitted = keep the sheet's own"},
                    "scale": {"type": "number", "exclusiveMinimum": 0, "description": "ISO 5455 scale as a ratio: 1 = 1:1, 0.5 = 1:2, 2 = 2:1; omitted = keep"}
                },
                "required": ["drawing_id", "sheet_size"]
            }),
        ),
        t(
            "drawing_set_title",
            Drawing,
            Experimental,
            Curated,
            "Fill the sheet's ISO 7200 title fields (title, supplementary title, material, creator, document type, revision); approval stays a person's act.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "title": {"type": "string", "maxLength": 30, "description": "short title, <= 30 characters"},
                    "supplementary_title": {"type": "string", "description": "detail that does not fit the title"},
                    "material": {"type": "string", "description": "named material, e.g. 'S275', 'Aluminium 6061-T6'"},
                    "drawn_by": {"type": "string", "description": "creator"},
                    "document_type": {"type": "string", "description": "e.g. 'PART DRAWING'"},
                    "revision": {"type": "string", "maxLength": 2, "description": "revision index, <= 2 chars; never I or O"},
                    "general_tolerance": {"type": "string", "description": "ONLY what the person stated: 'ISO 2768-m' or '±0.1 mm, ±0.5°'; until then the sheet prints TO BE CONFIRMED"}
                },
                "required": ["drawing_id"]
            }),
        ),
        t(
            "drawing_dimensions",
            Drawing,
            Experimental,
            Curated,
            "List a sheet's dimensions as inked (value, tolerance, authored text) with the id each is addressed by, and the dimensions the sheet leaves out; complete=false means one is on no view and nobody signed for it.",
            json!({
                "type": "object",
                "properties": {"drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"}},
                "required": ["drawing_id"]
            }),
        ),
        // The space map (GET /api/drawings/{id}/spaces, drawing_mgr.rs): the
        // sheet as a hierarchy of spaces, each scored, graded by its worst.
        t(
            "drawing_spaces",
            Drawing,
            Experimental,
            Curated,
            "See a sheet as its spaces (title block, notes, tables, each view cell with its bands and lanes of dimensions -- evenly pitched? rows aligned? -- and free paper), worst first, each with its drafting-craft findings (ALIGN-ROW, LANE-PITCH, TEXT-CLEAR, TEXT-HEIGHT, TRAILING-ZERO, ...) and score; grade = the worst space.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "space": {"type": "string", "description": "one space id (e.g. 'view:FRONT/band:top') to narrow to it and the spaces under it"}
                },
                "required": ["drawing_id"]
            }),
        ),
        // Agent eyes (GET /api/drawings/{id}/render.png, drawing_mgr.rs): the
        // sheet or one space as an image, with that space's findings; the
        // route shows the look in the user's open app.
        t(
            "drawing_look",
            Drawing,
            Experimental,
            Curated,
            "Look at a sheet as a picture: the whole sheet, or one region (a space id from drawing_spaces) cropped with a margin and outlined, returned as an image together with that region's score and findings worst first. The person's app follows the look.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "space": {"type": "string", "description": "a space id from drawing_spaces (e.g. 'view:FRONT/band:top'); omit for the whole sheet"},
                    "px": {"type": "integer", "minimum": 64, "maximum": 4096, "description": "the image's long edge in pixels (default 1600)"}
                },
                "required": ["drawing_id"]
            }),
        ),
        // The sheet's composition, compactly (drawing_composition.rs): three
        // readings of one kernel computation -- GET /api/drawings/{id}/
        // layout-summary, /issues, /score -- and the certificate the agent
        // reads (GET /api/drawings/{id}/certificate).
        t(
            "drawing_layout_summary",
            Drawing,
            Experimental,
            Curated,
            "Where everything is on a sheet, in under 2,000 tokens: paper, scales, fill, each view's box, geometry centre (what drawing_move_view's `to` moves) and dimension bands, the largest free regions, placed and unplaced dimensions.",
            json!({
                "type": "object",
                "properties": {"drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"}},
                "required": ["drawing_id"]
            }),
        ),
        t(
            "drawing_issues",
            Drawing,
            Experimental,
            Curated,
            "Every layout issue on a sheet -- the space map's findings and the quality check's issues -- each with a stable id, kind, where it is, the elements it names and the tools that fix its kind.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "view": {"type": "string", "description": "only the issues in this view (name, e.g. FRONT)"},
                    "severity": {"type": "string", "enum": ["error", "warning"], "description": "only issues of this severity"}
                },
                "required": ["drawing_id"]
            }),
        ),
        t(
            "drawing_score",
            Drawing,
            Experimental,
            Curated,
            "The composition numbers the kernel measures on a sheet (fill, cover, grade, below-bar spaces, findings and layout errors, ink off the frame, placed and unplaced dimensions, smallest text height), each with its definition; no overall score.",
            json!({
                "type": "object",
                "properties": {"drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"}},
                "required": ["drawing_id"]
            }),
        ),
        t(
            "drawing_certificate",
            Drawing,
            Experimental,
            Curated,
            "The sheet's certificate against the live part, compact: sound, complete, the verdict counts, the first omissions, and the station graph's per-axis lines and the surface groups nothing locates.",
            json!({
                "type": "object",
                "properties": {"drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"}},
                "required": ["drawing_id"]
            }),
        ),
        // The sheet as a document (drawing_mgr.rs): add a view, list, read,
        // delete, rename.
        t(
            "drawing_add_view",
            Drawing,
            Experimental,
            Curated,
            "Add a view of the sheet's part (front, top, right, left, bottom, isometric) like one already on it: on its projection line from that view where there is room, else the nearest free paper; refused when the sheet has none. Or, instead of name and projection, exactly one of section (a cut through named faces), detail (a region round named faces, enlarged), square_to (a slanted flat face seen true to size). Answers the delta.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "name": {"type": "string", "description": "the new view's name, e.g. LEFT (with projection)"},
                    "section": {
                        "type": "object",
                        "properties": {
                            "through": {"type": "array", "items": {"type": "integer"}, "minItems": 1, "maxItems": 2, "description": "face ids: one hole or boss (its axis), two of them (both axes), one flat face with offset_mm, or two parallel flat faces (midway)"},
                            "along": {"type": "string", "enum": ["horizontal", "vertical"], "description": "the line's direction through ONE round face seen end-on"},
                            "offset_mm": {"type": "number", "description": "how far into the part from ONE flat face"},
                            "flip": {"type": "boolean", "description": "seen from the other side"}
                        },
                        "required": ["through"],
                        "description": "cut the part along a line on like_view"
                    },
                    "detail": {
                        "type": "object",
                        "properties": {"around": {"type": "array", "items": {"type": "integer"}, "minItems": 1, "description": "face ids to enlarge"}},
                        "required": ["around"],
                        "description": "enlarge a region of like_view"
                    },
                    "square_to": {
                        "type": "object",
                        "properties": {"face": {"type": "integer", "description": "a slanted flat face"}},
                        "required": ["face"],
                        "description": "see a slanted flat face true to size; like_view carries the arrow"
                    },
                    "redraws": {"type": "string", "description": "a section, detail or arrow view (name or id) to draw again as this"},
                    "projection": {"type": "string", "enum": ["front", "top", "right", "left", "bottom", "isometric"], "description": "the view's direction"},
                    "like_view": {"type": "string", "description": "a view on the sheet (name or id) whose part and scale the new view takes"},
                    "position_mm": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "the view's ORIGIN on the paper [x, y] mm, y UP from the bottom edge (not drawing_move_view's geometry centre); omit to let the kernel place it"},
                    "scale": {"type": "number", "exclusiveMinimum": 0, "description": "ISO 5455 ratio (0.5 = 1:2); omitted = like_view's"}
                },
                "required": ["drawing_id", "like_view"]
            }),
        ),
        t(
            "drawing_scheme",
            Drawing,
            Experimental,
            Curated,
            "What a sheet's locations are measured from: set the datum faces for X, Y and Z and the groups measured another way (chain, equal pitch, symmetric, polar), read the scheme with what is still free and what is said twice, or clear it back to the part's corner. Refused with the reason when it is not so on the part or the sheet cannot show it.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "action": {"type": "string", "enum": ["read", "set", "clear"], "description": "what to do"},
                    "x": {"type": "array", "items": {"type": "integer"}, "maxItems": 2, "description": "set: the datum for X; omitted = the corner"},
                    "y": {"type": "array", "items": {"type": "integer"}, "maxItems": 2, "description": "set: the datum for Y; omitted = the corner"},
                    "z": {"type": "array", "items": {"type": "integer"}, "maxItems": 2, "description": "set: the datum for Z; omitted = the corner"},
                    "groups": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": {"type": "string", "minLength": 1, "description": "what the group is called in answers"},
                                "features": {"type": "array", "items": {"type": "integer"}, "minItems": 1, "description": "face ids of its features"},
                                "along": {"type": "string", "enum": ["x", "y", "z"], "description": "the one axis this holds for; omitted = all"},
                                "how": {"type": "string", "enum": ["from_datum", "chain", "equal_chain", "symmetric", "polar"], "description": "chain: each from the one before; equal_chain: one counted pitch; symmetric: pairs either side of `about`; polar: a full circle of equally spaced holes"},
                                "about": {"type": "array", "items": {"type": "integer"}, "maxItems": 2, "description": "symmetric: the place they lie either side of"},
                                "centre": {"type": "integer", "description": "polar: the round face it goes round"},
                                "angle_from": {"type": "string", "enum": ["x", "y", "z"], "description": "polar: the direction the first angle is read from; omitted = x"}
                            },
                            "required": ["name", "features", "how"]
                        },
                        "description": "set: features not measured straight from the datums"
                    }
                },
                "required": ["drawing_id", "action"]
            }),
        ),
        t(
            "drawing_list",
            Drawing,
            Experimental,
            Curated,
            "List every sheet: its drawing_id, name, paper, view count and the document or part that owns it.",
            json!({"type": "object", "properties": {}, "required": []}),
        ),
        t(
            "drawing_get",
            Drawing,
            Experimental,
            Curated,
            "Read one sheet's record compactly: name, owner, paper, projection, title block, each view (id, name, kind, scale, position) with its dimension count.",
            json!({
                "type": "object",
                "properties": {"drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"}},
                "required": ["drawing_id"]
            }),
        ),
        t(
            "drawing_delete",
            Drawing,
            Experimental,
            Curated,
            "Delete a whole sheet (recorded on the timeline). Needs confirm: true.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "confirm": {"type": "boolean", "description": "must be true"}
                },
                "required": ["drawing_id"]
            }),
        ),
        t(
            "drawing_rename",
            Drawing,
            Experimental,
            Curated,
            "Rename a sheet (the title its title block prints); recorded, answers the delta.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "name": {"type": "string", "description": "the new name"}
                },
                "required": ["drawing_id", "name"]
            }),
        ),
        // The agent's dimensioning tools (drawing_dimensions.rs, drawing tools
        // slice 2): it names what and where, the kernel measures every number
        // (geometry_engine::drawing::added_dimension); each change policy-gated
        // and recorded as one drawing.layout.update.
        t(
            "drawing_add_dimension",
            Drawing,
            Experimental,
            Curated,
            "Add a dimension the kernel measures: linear between two features (plane, feature axis, tangent, edge, vertex, rim) along an axis or aligned, a diameter, radius, angle, cone angle, arc length, or a callout it recognises (hole stack, hole pattern, pitch circle, chamfer; a thread is refused); refused typed when the features define no such measurement. Recorded by persistent face ids; answers the delta.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "view": {"type": "string", "description": "the view to draw it in (name or id)"},
                    "kind": {"type": "string", "enum": ["linear", "diameter", "radius", "angle", "cone_angle", "arc_length", "callout"], "description": "what is measured"},
                    "from": {"type": "object", "description": "linear / angle: the first feature"},
                    "to": {"type": "object", "description": "linear / angle: the second feature"},
                    "along": {"type": "string", "enum": ["x", "y", "z", "horizontal", "vertical", "aligned"], "description": "the direction measured"},
                    "face": {"type": "integer", "description": "diameter / radius / cone_angle / callout: the face id"},
                    "edge": {"type": "object", "description": "arc_length: the arc edge"},
                    "callout": {"type": "string", "enum": ["hole", "pattern", "pcd", "chamfer", "thread"], "description": "kind=callout: which recognised callout"},
                    "opening": {"type": "string", "enum": ["acute", "obtuse"], "description": "kind=angle: which of the two angles, where the features do not meet at an edge or a corner"}
                },
                "required": ["drawing_id", "view", "kind"]
            }),
        ),
        t(
            "drawing_add_dimension_group",
            Drawing,
            Experimental,
            Curated,
            "Add a group of locations from one datum feature through several features along one direction, each measured: baseline, chain or ordinate. Answers the delta.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "view": {"type": "string", "description": "the view to draw it in (name or id)"},
                    "datum": {"type": "object", "description": "the datum feature every location is measured from"},
                    "features": {"type": "array", "items": {"type": "object"}, "minItems": 1, "description": "the features located from it"},
                    "along": {"type": "string", "enum": ["x", "y", "z", "horizontal", "vertical", "aligned"], "description": "the direction measured"},
                    "style": {"type": "string", "enum": ["baseline", "chain", "ordinate"], "description": "how the group is stated"}
                },
                "required": ["drawing_id", "view", "datum", "features", "along", "style"]
            }),
        ),
        t(
            "drawing_reattach_dimension",
            Drawing,
            Experimental,
            Curated,
            "Point a dimension you added at other features of the same kind, re-measured; its id, tolerance and text stay. Answers the delta.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "dimension_id": {"type": "string", "description": "the added dimension's id"},
                    "from": {"type": "object", "description": "linear / angle: the new first feature"},
                    "to": {"type": "object", "description": "linear / angle: the new second feature"},
                    "along": {"type": "string", "enum": ["x", "y", "z", "horizontal", "vertical", "aligned"], "description": "the direction measured"},
                    "face": {"type": "integer", "description": "the new face"},
                    "edge": {"type": "object", "description": "arc_length: the new arc edge"}
                },
                "required": ["drawing_id", "dimension_id"]
            }),
        ),
        t(
            "drawing_delete_added_dimension",
            Drawing,
            Experimental,
            Curated,
            "Delete a dimension you added, for good (a dangling one too); an automatic dimension is refused (suppress it instead). Answers the delta.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "dimension_id": {"type": "string", "description": "the added dimension's id"}
                },
                "required": ["drawing_id", "dimension_id"]
            }),
        ),
        t(
            "drawing_restore_dimension",
            Drawing,
            Experimental,
            Curated,
            "Bring back a suppressed dimension (the inverse of drawing_remove_dimension); answers the delta.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "dimension_id": {"type": "string", "description": "its id (or key) from drawing_suppressed_dimensions"}
                },
                "required": ["drawing_id", "dimension_id"]
            }),
        ),
        t(
            "drawing_suppressed_dimensions",
            Drawing,
            Experimental,
            Curated,
            "List every suppressed dimension of a sheet: id, key, view, kind, label, who and why.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"}
                },
                "required": ["drawing_id"]
            }),
        ),
        t(
            "drawing_restyle_dimensions",
            Drawing,
            Experimental,
            Curated,
            "Restyle locations from one datum as baseline, chain or ordinate (named dimensions, or a view's along one axis); answers the delta.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "style": {"type": "string", "enum": ["baseline", "chain", "ordinate"], "description": "the style to state them in"},
                    "dimensions": {"type": "array", "items": {"type": "string"}, "description": "the dimension ids to restyle"},
                    "view": {"type": "string", "description": "or: every location of this view along `along`"},
                    "along": {"type": "string", "enum": ["x", "y", "z"], "description": "with view: the axis"}
                },
                "required": ["drawing_id", "style"]
            }),
        ),
        t(
            "drawing_edits",
            Drawing,
            Experimental,
            Curated,
            "Preview or make several sheet edits as one: each a drawing tool and its arguments, planned in order, judged by what they come to, one undo step; preview answers a picture and changes nothing.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "edits": {"type": "array", "items": {"type": "object", "properties": {"tool": {"type": "string"}, "args": {"type": "object"}}, "required": ["tool", "args"]}, "description": "the edits, in order: a tool and its arguments without drawing_id"},
                    "preview": {"type": "boolean", "description": "true: show them only; false: make them"}
                },
                "required": ["drawing_id", "edits", "preview"]
            }),
        ),
        t(
            "drawing_notes",
            Drawing,
            Experimental,
            Curated,
            "Write the sheet's numbered notes (edges, finish, treatment, process): the whole list in order, so a note is added, edited, moved or removed by sending the list again; answers the delta.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "notes": {"type": "array", "items": {"type": "string"}, "description": "every note, in order; [] takes them all off"}
                },
                "required": ["drawing_id", "notes"]
            }),
        ),
        t(
            "drawing_count_dimensions",
            Drawing,
            Experimental,
            Curated,
            "Count equal radii, diameters, angles or blends of one view on one callout ('3× R5'), or uncount a counted callout; answers the delta.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "dimension_ids": {"type": "array", "items": {"type": "string"}, "minItems": 1, "description": "count: the equal dimensions; uncount: the counted callout(s)"},
                    "mode": {"type": "string", "enum": ["count", "uncount"], "description": "count or uncount"}
                },
                "required": ["drawing_id", "dimension_ids", "mode"]
            }),
        ),
        // Agent guidance, phase 1 (guidance/routes.rs): the rulebook's reading
        // of a part or a sheet, compactly or in full, and a stated decision
        // recorded as evidence of the part's reading.
        t(
            "guidance_status",
            Drawing,
            Experimental,
            Curated,
            "Where the work on a part or sheet stands against the engineering rulebook, in under 1,000 tokens: open rules by grade, those waiting on the engineer, the top three, the next calls, and the sheet's soundness, completeness and fill.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts (or drawing_id)"},
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing (or part_id)"}
                }
            }),
        ),
        t(
            "guidance_review",
            Drawing,
            Experimental,
            Curated,
            "Every open rule on a part or sheet in full: its grade, sentence, reason, sources and the calls that resolve it.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts (or drawing_id)"},
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing (or part_id)"}
                }
            }),
        ),
        t(
            "guidance_decide",
            Drawing,
            Experimental,
            Curated,
            "Say what a part does, how it is made, what it mates with, or which face a datum is on -- with the reason; recorded as the reading of the part and answered with the rules it opened or closed.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "topic": {"type": "string", "enum": ["function", "process", "mating_faces", "datum"], "description": "what the decision is about"},
                    "value": {"description": "the decision: a process tag (cnc_3_axis, cnc_turning, sheet_metal, casting, fdm, injection_molding), a datum {label, face_id}, or words"},
                    "reason": {"type": "string", "minLength": 1, "description": "why: refused without one"}
                },
                "required": ["part_id", "topic", "value", "reason"]
            }),
        ),
        // The part graph (part_graph.rs): the target a part must meet, node by
        // node, and the graph measured against it. Approval and waiver are a
        // person's, in the app -- never a tool (D7).
        t(
            "part_target_declare",
            Core,
            Experimental,
            Curated,
            "Declare what the part must be before building it: feature nodes with sizes, tolerances, placement, relations and intent; answers the target certificate and the hash a person approves.",
            json!({
                "type": "object",
                "properties": {
                    "nodes": {"type": "array", "minItems": 1, "items": {"type": "object"}, "description": "the target nodes, ids T1, T2, ..."},
                    "datums": {"type": "array", "items": {"type": "string"}, "description": "datum labels the nodes are placed from"},
                    "solid_id": {"type": "integer", "description": "only outside a part document: the solid the target belongs to"}
                },
                "required": ["nodes"]
            }),
        ),
        t(
            "part_target_amend",
            Core,
            Experimental,
            Curated,
            "Amend one target node with the reason; it voids the approval until a person approves again.",
            json!({
                "type": "object",
                "properties": {
                    "node": {"type": "object", "description": "the whole node, replacing (or adding) it"},
                    "reason": {"type": "string", "minLength": 1, "description": "why the target changes"},
                    "solid_id": {"type": "integer", "description": "only outside a part document"}
                },
                "required": ["node", "reason"]
            }),
        ),
        t(
            "part_node_begin",
            Core,
            Experimental,
            Curated,
            "Begin building a target node: every following call is made for it (X-Roshera-Node) until it is completed.",
            json!({
                "type": "object",
                "properties": {
                    "node": {"type": "string", "minLength": 1, "description": "the node id, e.g. T2"}
                },
                "required": ["node"]
            }),
        ),
        t(
            "part_node_complete",
            Core,
            Experimental,
            Curated,
            "End a node's build: the kernel measures it against its target and answers the graph's delta.",
            json!({
                "type": "object",
                "properties": {
                    "node": {"type": "string", "minLength": 1, "description": "the node id"},
                    "solid_id": {"type": "integer", "description": "only outside a part document"}
                },
                "required": ["node"]
            }),
        ),
        t(
            "part_graph",
            Core,
            Experimental,
            Curated,
            "The part graph: every target node with its status and measured checks, progress, what is ready, unplanned geometry, what is to do, and the graph hash.",
            json!({
                "type": "object",
                "properties": {
                    "solid_id": {"type": "integer", "description": "only outside a part document"}
                }
            }),
        ),
        // Agent hands (POST /api/drawings/{id}/layout, drawing_hands.rs): one
        // layout verb per tool, each recorded and undoable, refused when the
        // sheet would go unsound or stop stating a value, answered with the
        // score change of every space it touched; shown in the user's app.
        t(
            "drawing_move_dimension",
            Drawing,
            Experimental,
            Curated,
            "Move one sheet dimension to another band (top, bottom, left, right of its view) or lane (1 = nearest the outline), or slide its text along its line; recorded and undoable, answered with each touched space's score change.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "dimension": {"type": "string", "description": "dimension id from drawing_spaces / drawing_dimensions"},
                    "band": {"type": "string", "enum": ["top", "bottom", "left", "right"], "description": "the band of its view"},
                    "lane": {"type": "integer", "minimum": 1, "description": "the lane of the band, 1 = nearest the outline"},
                    "offset_mm": {"type": "number", "description": "slide the text along its line, mm (right or down positive)"}
                },
                "required": ["drawing_id", "dimension"]
            }),
        ),
        t(
            "drawing_align",
            Drawing,
            Experimental,
            Curated,
            "Put parallel dimensions of one view on one line (one lane of one band), the lane nearest the outline that holds them all; refused when two overlap along the line.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "dimensions": {"type": "array", "items": {"type": "string"}, "minItems": 2, "description": "dimension ids to put on one line"}
                },
                "required": ["drawing_id", "dimensions"]
            }),
        ),
        t(
            "drawing_move_view",
            Drawing,
            Experimental,
            Curated,
            "Move a view on its sheet: its geometry's centre to a point (paper mm), or onto the projection line of another view; projected views stay on their lines and FRONT carries them.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "view": {"type": "string", "description": "view name (FRONT) or space id (view:FRONT)"},
                    "to": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "where the view's geometry centre goes, [x, y] paper mm, y down"},
                    "align_with": {"type": "string", "description": "a view to line it up with"}
                },
                "required": ["drawing_id", "view"]
            }),
        ),
        t(
            "drawing_reattach_leader",
            Drawing,
            Experimental,
            Curated,
            "Re-route a leader short at 30-60 degrees with its text clear of the views and crossing no line: a dimension's leader callout, or a feature control frame (fcf:<n>), whose leader can be ended on the edge of its feature.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "dimension": {"type": "string", "description": "a dimension id on a leader, or a frame 'fcf:<n>' from drawing_spaces"},
                    "side": {"type": "string", "enum": ["left", "right"], "description": "which side of its feature the text or frame goes"},
                    "target": {"type": "string", "enum": ["nearest"], "description": "frames: end the leader on the nearest edge of its feature"}
                },
                "required": ["drawing_id", "dimension"]
            }),
        ),
        t(
            "drawing_remove_view",
            Drawing,
            Experimental,
            Curated,
            "Take a view that adds no information off a sheet (the RIGHT view of a round part repeats FRONT); refused when a dimension would be stated on no view or the view carries the section, datums or frames.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "view": {"type": "string", "description": "view name (RIGHT) or space id (view:RIGHT)"}
                },
                "required": ["drawing_id", "view"]
            }),
        ),
        t(
            "drawing_remove_dimension",
            Drawing,
            Experimental,
            Curated,
            "Take a dimension the sheet already states elsewhere off it, as a recorded suppression the server signs from the login; refused when the sheet would no longer state its value.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "dimension": {"type": "string", "description": "dimension id from drawing_dimensions"},
                    "reason": {"type": "string", "description": "why"}
                },
                "required": ["drawing_id", "dimension"]
            }),
        ),
        t(
            "drawing_dimension_properties",
            Drawing,
            Experimental,
            Curated,
            "Set the properties of one sheet dimension: tolerance (symmetric, bilateral, limits, ISO 286 class, basic, reference), text before/after the value, a move, or a signed suppression; recorded and undoable. The value stays measured.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "dimension_id": {"type": "string", "description": "dimension id from drawing_dimensions (or the key of an omitted dimension, to waive it)"},
                    "tolerance": {"type": "string", "enum": ["symmetric", "bilateral", "limits", "fit", "basic", "reference", "none"], "description": "tolerance form; 'none' removes the tolerance"},
                    "pm": {"type": "number", "description": "symmetric: the +/- value"},
                    "upper": {"type": "number", "description": "bilateral: signed upper deviation; limits: upper limit of size"},
                    "lower": {"type": "number", "description": "bilateral: signed lower deviation; limits: lower limit of size"},
                    "fit": {"type": "string", "description": "fit: one ISO 286 class, e.g. 'H7' (hole) or 'g6' (shaft)"},
                    "prefix": {"type": "string", "maxLength": 40, "description": "text before the value, e.g. '4X'; '' clears"},
                    "suffix": {"type": "string", "maxLength": 40, "description": "text after the value, e.g. 'TYP' or 'M12x1.75-6H'; '' clears"},
                    "move_mm": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "move the text / dimension line [right, down] in sheet mm from its automatic place; [0,0] puts it back"},
                    "suppress": {"type": "boolean", "description": "true takes it off the sheet, signed by the server from the login; false puts it back"},
                    "reason": {"type": "string", "description": "why it is suppressed"},
                    "decimals": {"type": ["integer", "null"], "description": "the measured value printed to this many places; null back to the sheet's style"},
                    "inspection": {"type": "boolean", "description": "an inspection dimension, its text in an oval"},
                    "arrows_flipped": {"type": "boolean", "description": "arrowheads to the other side of the extension lines"},
                    "text_flipped": {"type": "boolean", "description": "the text on the other side of the dimension line"},
                    "not_to_scale": {"type": "boolean", "description": "refused when true: every view is drawn to scale"}
                },
                "required": ["drawing_id", "dimension_id"]
            }),
        ),
        t(
            "iso286_limits",
            Drawing,
            Experimental,
            Curated,
            "ISO 286 limit deviations and limits of size of a class (H7, g6) at a nominal size, or the clearances of a hole/shaft pair (H7/g6), from the kernel's tables; refused outside them, never interpolated.",
            json!({
                "type": "object",
                "properties": {
                    "nominal_mm": {"type": "number", "exclusiveMinimum": 0, "description": "nominal size in mm (above 0, up to 500)"},
                    "fit_class": {"type": "string", "description": "'H7', 'g6', 'JS9', or a pair 'H7/g6'"}
                },
                "required": ["nominal_mm", "fit_class"]
            }),
        ),
        t(
            "drawing_read_semantics",
            Drawing,
            Experimental,
            Curated,
            "Read the semantic model of a sheet + a live certificate (queryable data, not a file): views, dimensions with PIDs, hole table, GD&T, section.",
            json!({
                "type": "object",
                "properties": {"drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"}},
                "required": ["drawing_id"]
            }),
        ),
        t(
            "drawing_query",
            Drawing,
            Experimental,
            Curated,
            "Ask one typed, scoped question of a sheet, answered certified against the live model with provenance + a live-check verdict.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "kind": {"type": "string", "enum": ["toleranced_diameter", "fcf", "section_cuts", "dimension_of", "hole", "entity_at"], "description": "the question kind"},
                    "section": {"type": "string", "description": "section letter, when the sheet has several (section_cuts)"},
                    "tag": {"type": "string", "description": "hole tag, e.g. 'A1' (toleranced_diameter | hole)"},
                    "face_id": {"type": "integer", "description": "kernel face id (toleranced_diameter | dimension_of)"},
                    "pid": {"type": "string", "description": "dimension PID (toleranced_diameter | dimension_of)"},
                    "index": {"type": "integer", "description": "FCF block index (fcf)"},
                    "feature_pid": {"type": "string", "description": "toleranced feature PID hex (fcf)"},
                    "datum": {"type": "string", "description": "datum letter the FCF references (fcf)"},
                    "label": {"type": "string", "description": "dimension label substring (dimension_of)"},
                    "view": {"type": "integer", "description": "view index (entity_at)"},
                    "xy_mm": ntuple(2, "view-space coordinate [x, y] in mm (entity_at)")
                },
                "required": ["drawing_id", "kind"]
            }),
        ),
        t(
            "drawing_export_sheet",
            Drawing,
            Stable,
            Curated,
            "Save the rendered sheet from make_drawing to disk as a PDF/DXF/SVG file and return the absolute path.",
            json!({
                "type": "object",
                "properties": {
                    "drawing_id": {"type": "string", "format": "uuid", "description": "drawing_id from make_drawing"},
                    "format": {"type": "string", "enum": ["pdf", "dxf", "svg"], "default": "pdf", "description": "output file format"},
                    "file_name": {"type": "string", "pattern": "^[\\w.-]+$", "description": "file name without directory, e.g. flange_drawing.pdf"},
                    "save_path": {"type": "string", "description": "absolute destination path; overrides file_name/Desktop"}
                },
                "required": ["drawing_id", "file_name"]
            }),
        ),
        t(
            "dimension_part",
            Drawing,
            Stable,
            Curated,
            "Dimension a part in one call: a 2x2 multi-view image with leader+label callouts AND the structured table (incl. position rows).",
            json!({
                "type": "object",
                "properties": {"part_id": {"type": "integer", "description": "kernel part id from list_parts"}},
                "required": ["part_id"]
            }),
        ),
        t(
            "gdt_datum",
            Drawing,
            Stable,
            Curated,
            "Designate a face as a datum (label + target) or list current datums; pins to PersistentIds and dangles honestly.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "label": {"type": "string", "description": "datum letter e.g. 'A', 'B', 'C' — omit to list"},
                    "face_id": {"type": "integer", "description": "kernel face id; mutually exclusive with selector"},
                    "selector": {"type": "string", "description": "face by description: JSON string shaped like select_face body"}
                },
                "required": ["part_id"]
            }),
        ),
        t(
            "gdt_fcf",
            Drawing,
            Stable,
            Curated,
            "Author a Feature Control Frame; returns an immediate kernel-certified verdict (exact B-Rep measurement). Session-only.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "characteristic": {"type": "string", "enum": ["flatness", "perpendicularity", "parallelism", "position"], "description": "GD&T characteristic to evaluate"},
                    "tolerance_mm": {"type": "number", "exclusiveMinimum": 0, "description": "tolerance zone width in millimetres"},
                    "datum_refs": {"type": "array", "items": {"type": "string"}, "description": "ordered datum labels e.g. ['A'] or ['A','B']; empty/omit for flatness"},
                    "target_face": {"type": "integer", "description": "kernel face id of the toleranced feature"},
                    "target_selector": {"type": "string", "description": "feature by description: JSON string shaped like select_face"},
                    "basic": ntuple(2, "basic dims [x, y] mm relative to DRF origin — required for position")
                },
                "required": ["part_id", "characteristic", "tolerance_mm"]
            }),
        ),
        t(
            "gdt_report",
            Drawing,
            Stable,
            Curated,
            "All GD&T state for a part: datum list + one compact verdict line per FCF annotation, re-evaluated live against the current B-Rep.",
            json!({
                "type": "object",
                "properties": {"part_id": {"type": "integer", "description": "kernel part id from list_parts"}},
                "required": ["part_id"]
            }),
        ),
        // Correcting authored GD&T in place: PATCH / DELETE
        // /api/agent/parts/{id}/fcf/{annotation_id}, PATCH / DELETE
        // /api/agent/parts/{id}/datums/{label}, DELETE
        // /api/agent/parts/{id}/size-tolerance/{annotation_id} (handlers/gdt.rs).
        // Each records a `gdt_*` design event, so each edit is undoable.
        t(
            "gdt_fcf_update",
            Drawing,
            Stable,
            Curated,
            "Edit/fix an authored Feature Control Frame by annotation_id: only the fields given change; returns the re-evaluated verdict. Recorded on the timeline (undoable).",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "annotation_id": {"type": "string", "description": "the frame's annotation_id (gdt_fcf result / gdt_report)"},
                    "characteristic": {"type": "string", "enum": ["flatness", "perpendicularity", "parallelism", "position"], "description": "new GD&T characteristic"},
                    "tolerance_mm": {"type": "number", "exclusiveMinimum": 0, "description": "new tolerance zone width in millimetres"},
                    "datum_refs": {"type": "array", "items": {"type": "string"}, "description": "new ordered datum labels, replacing the old list ([] for flatness)"},
                    "modifier": {"type": "string", "enum": ["rfs", "mmc", "lmc"], "description": "material condition; the kernel evaluates RFS only"},
                    "basic": ntuple(2, "new basic dims [x, y] mm relative to the DRF origin (position)"),
                    "target_face": {"type": "integer", "description": "move the frame to this kernel face id"},
                    "target_selector": {"type": "string", "description": "move the frame to a face by description: JSON string shaped like select_face"}
                },
                "required": ["part_id", "annotation_id"]
            }),
        ),
        t(
            "gdt_fcf_delete",
            Drawing,
            Stable,
            Curated,
            "Delete an authored Feature Control Frame by annotation_id. Recorded on the timeline (undoable).",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "annotation_id": {"type": "string", "description": "the frame's annotation_id (gdt_fcf result / gdt_report)"}
                },
                "required": ["part_id", "annotation_id"]
            }),
        ),
        t(
            "gdt_datum_update",
            Drawing,
            Stable,
            Curated,
            "Re-letter a datum and/or move it to another face; refused while a frame references a re-lettered datum. Recorded on the timeline (undoable).",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "label": {"type": "string", "description": "the datum's current letter, e.g. 'A'"},
                    "new_label": {"type": "string", "description": "the new letter, e.g. 'C'"},
                    "face_id": {"type": "integer", "description": "move the datum to this kernel face id; mutually exclusive with selector"},
                    "selector": {"type": "string", "description": "move the datum to a face by description: JSON string shaped like select_face"}
                },
                "required": ["part_id", "label"]
            }),
        ),
        t(
            "gdt_datum_delete",
            Drawing,
            Stable,
            Curated,
            "Delete a datum by letter; refused (datum_referenced, naming the frames) while any frame references it. Recorded on the timeline (undoable).",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "label": {"type": "string", "description": "the datum letter to delete, e.g. 'B'"}
                },
                "required": ["part_id", "label"]
            }),
        ),
        t(
            "gdt_thread",
            Drawing,
            Stable,
            Curated,
            "Tapped holes: list every hole with its thread or the threads its size suits and the evidence; state a thread on holes (from an agent a proposal, not printed until a person confirms); remove one. Recorded on the timeline (undoable).",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "op": {"type": "string", "enum": ["list", "state", "remove"]},
                    "face_ids": {"type": "array", "items": {"type": "integer"}, "description": "state: a wall face of each hole (list gives face_id)"},
                    "designation": {"type": "string", "description": "state: the thread, e.g. 'M8', 'M8x1', '1/4-20 UNC'"},
                    "class": {"type": "string", "description": "state: tolerance class; default 6H (metric) or 2B (unified)"},
                    "depth": {"type": "number", "description": "state: depth of full thread, mm; required for a blind hole"},
                    "annotation_id": {"type": "string", "description": "remove: the thread's id"}
                },
                "required": ["part_id", "op"]
            }),
        ),
        t(
            "gdt_dimensional_delete",
            Drawing,
            Stable,
            Curated,
            "Delete a size (dimensional) tolerance by annotation_id; an FCF id is refused. Recorded on the timeline (undoable).",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "annotation_id": {"type": "string", "description": "the size tolerance's annotation_id (gdt_report)"}
                },
                "required": ["part_id", "annotation_id"]
            }),
        ),
        // ═══════════════════ ANALYSIS ═══════════════════
        t(
            "point_query",
            Analysis,
            Stable,
            Curated,
            "Probe a world point against a part: signed distance, inside/outside/on classification, nearest boundary face + closest point.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "point": ntuple(3, "world-space query point [x, y, z]")
                },
                "required": ["part_id", "point"]
            }),
        ),
        t(
            "ray_query",
            Analysis,
            Stable,
            Curated,
            "Cast a ray through a part: ordered face crossings (face id, exact hit point, oriented normal, distance), near->far.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "origin": ntuple(3, "ray origin [x,y,z]"),
                    "direction": ntuple(3, "ray direction [x,y,z]; need not be unit length")
                },
                "required": ["part_id", "origin", "direction"]
            }),
        ),
        t(
            "region_query",
            Analysis,
            Stable,
            Curated,
            "Ask 'what is in here?': a box (center + half_extents) or sphere (center + radius) region returns parts/faces met and whether empty.",
            json!({
                "type": "object",
                "properties": {
                    "center": ntuple(3, "region centre [x,y,z]"),
                    "half_extents": ntuple(3, "box half-extents — supply for a BOX region"),
                    "radius": {"type": "number", "exclusiveMinimum": 0, "description": "sphere radius — supply for a SPHERE region"},
                    "part_id": {"type": "integer", "description": "restrict to one part; omit to scan every part"}
                },
                "required": ["center"]
            }),
        ),
        t(
            "occupancy_view",
            Analysis,
            Stable,
            Curated,
            "Non-deceivable SDF X-ray: a slice-stack ('#'=solid, '.'=empty) sampled from the exact solid — reveals cavities/wall thickness.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "n": {"type": "integer", "default": 20, "description": "grid resolution per axis (clamped to 4..48)"}
                },
                "required": ["part_id"]
            }),
        ),
        t(
            "part_coverage",
            Analysis,
            Stable,
            Curated,
            "Coverage honesty: which faces the 4 standard views actually show vs leave unseen.",
            json!({
                "type": "object",
                "properties": {"part_id": {"type": "integer", "description": "kernel part id from list_parts"}},
                "required": ["part_id"]
            }),
        ),
        t(
            "part_distance",
            Analysis,
            Stable,
            Curated,
            "Measure two parts: true clearance (proven; exact|bounded|undecided), witness points, relation (touching|interfering), centre distance, direction a->b.",
            json!({
                "type": "object",
                "properties": {
                    "part_a": {"type": "integer", "description": "kernel part id from list_parts"},
                    "part_b": {"type": "integer", "description": "kernel part id from list_parts"}
                },
                "required": ["part_a", "part_b"]
            }),
        ),
        t(
            "part_features",
            Analysis,
            Stable,
            Curated,
            "Read analytic feature sizes off the B-Rep: cylinder diameters + axes for bores/bosses, plane normals, distinct-diameter summary.",
            json!({
                "type": "object",
                "properties": {"part_id": {"type": "integer", "description": "kernel part id from list_parts"}},
                "required": ["part_id"]
            }),
        ),
        t(
            "dfm_check",
            Analysis,
            Experimental,
            Curated,
            "Run a DFM (design-for-manufacturability) rule pack against a part off the analytic B-Rep: can this be made by the process, and what will hurt? Packs: 'fdm' (overhang, min_wall, min_bore, trapped_volume); 'injection_molding' (draft, side_action, trapped_core, sharp_internal_corner); 'cnc_3_axis' (internal_corner_radius vs the smallest tool, corner_reach L/D, hole_depth_ratio, min_hole_diameter, standard_drill_size, blind_hole_floor, hole_access vs your setup_directions, min_wall); 'cnc_turning' (axisymmetry about the spindle, bore_depth_ratio, min_wall); 'sheet_metal' (uniform_thickness, bend_radius, hole_to_edge, hole_to_bend, flange_length, developable); 'casting' (draft, min_wall, max_wall, internal_fillet, cored_hole, side_core, trapped_core). Every threshold is a parameter with a cited default (shop practice, never dressed up as a standard); every violation names its faces with measured vs limit, plus an 'animations' list that explains each violation in the viewport. Returns the kernel's own DfmReport verbatim -- never a fabricated pass; a rule that could not be checked reports 'unverifiable', never 'pass'.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "pack": {"type": "string", "enum": ["fdm", "injection_molding", "cnc_3_axis", "cnc_turning", "sheet_metal", "casting"], "description": "which rule pack to evaluate"},
                    "nozzle_diameter": {"type": "number", "description": "fdm pack only; mm, default 0.4"},
                    "build_direction": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "description": "fdm pack only; unit build-up direction, default [0,0,1]"},
                    "pull_direction": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "description": "injection_molding / casting; unit mold-pull direction, default [0,0,1]"},
                    "min_draft_deg": {"type": "number", "description": "injection_molding / casting; minimum draft angle in degrees, default 1.0"},
                    "setup_directions": {"type": "array", "items": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3}, "description": "cnc_3_axis; the setup plan, unit vectors from the part toward the spindle, default [[0,0,1],[0,0,-1]]"},
                    "min_tool_diameter": {"type": "number", "description": "cnc_3_axis; smallest end mill, mm, default 3.0"},
                    "spindle_axis": {"type": "array", "description": "cnc_turning; [[point],[direction]]; default inferred from the part's OD cylinders (refused if no unique axis)"},
                    "thickness": {"type": "number", "description": "sheet_metal; gauge in mm; default inferred from the proven wall pairs (refused when it cannot be proven)"},
                    "params": {"type": "object", "description": "any other pack threshold by its field name (e.g. max_drill_depth_ratio, min_wall, max_wall, hole_edge_factor); omitted fields take their cited defaults"}
                },
                "required": ["part_id", "pack"]
            }),
        ),
        t(
            "sim_mesh",
            Simulate,
            Experimental,
            Curated,
            "Strength study, stage 1 of 3, MESH: make the study's two meshes (coarse, and the fine one the stress is read from; mesher Gmsh, interim) without solving, and show the fine one on the part in the person's Simulate tab. Starts a new study in this document; returns the counts, the size, the distance to the true surface and the revision sim_setup must name. Open the Simulate tab first (guide_attention, mode simulate) and ask the person whether the mesh is right before stage 2. Refused if the part is stale or unsound.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "mesh_size_mm": {"type": "number", "description": "coarse mesh's largest element; default a twentieth of the part; the fine (proving) mesh uses 0.6 of it. Smaller = finer"},
                    "curve_elements": {"type": "integer", "description": "elements around a full circle on curved faces (default 12; 0 = off)"},
                    "local": {"type": "array", "description": "finer elements near chosen faces: each {faces: [face ids], size_mm}"},
                    "refine_at_peak": {"type": "boolean", "description": "refine at the stress peak until it settles (default true)"},
                    "max_refinements": {"type": "integer", "description": "at most this many refinements at the peak (default 3)"},
                    "node_budget": {"type": "integer", "description": "no refinement past this many nodes (default 150000)"}
                },
                "required": ["part_id"]
            }),
        ),
        t(
            "sim_setup",
            Simulate,
            Experimental,
            Curated,
            "Strength study, stage 2 of 3, SET-UP: supports, loads, material and the safety factor, checked exactly as the run will check them (refused with the free motions in words when the part can still move) and drawn on the part (supports blue, loads as orange arrows). Must name the mesh stage's revision; returns the revision sim_static must name. Ask the person whether the set-up is right before stage 3. Units mm, N, MPa; never invent a material value or source.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "revision": {"type": "string", "description": "the revision sim_mesh returned"},
                    "supports": {"type": "array", "description": "how the part is held: each {kind: fixed | bolt_clamp | pin | slider, faces: [face ids]}"},
                    "loads": {"type": "array", "description": "forces on faces: each {faces: [face ids], force_n: [x,y,z] total N, spread: even | bearing}"},
                    "material": {"type": "object", "description": "{name, youngs_modulus_mpa, poisson_ratio, yield_strength_mpa?, source?}"},
                    "min_safety_factor": {"type": "number", "description": "the goal: yield / peak stress must reach this"},
                    "accuracy": {"type": "object", "description": "how closely the last two meshes must agree, as fractions: {stress (default 0.05), displacement (default 0.02)}"}
                },
                "required": ["part_id", "revision", "supports", "loads", "material", "min_safety_factor"]
            }),
        ),
        t(
            "sim_static",
            Simulate,
            Experimental,
            Curated,
            "Strength study, stage 3 of 3, RUN: solve exactly the set-up the person approved (named by sim_setup's revision) on the mesh they approved, twice (coarse + fine, CalculiX), and answer with a verdict only the evidence supports: holds / fails against the safety factor, or undecided with the reason (supports do not carry the load; peak stress did not converge; no yield with a source). Adds the check 'solved on the mesh you approved'. Refused (409) when the study has moved on since that revision.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "revision": {"type": "string", "description": "the revision sim_setup returned"}
                },
                "required": ["part_id", "revision"]
            }),
        ),
        t(
            "sim_materials",
            Simulate,
            Experimental,
            Curated,
            "The built-in material library for a strength study: each material's stiffness (E, Poisson) and yield, where each comes from, and whether the yield is a specified minimum (a standard's floor, fit for a design check) or typical (a data-sheet average, not a design minimum). Offer them to the person; pass the chosen values, the yield source and the yield basis to sim_setup.",
            json!({
                "type": "object",
                "properties": {}
            }),
        ),
        t(
            "sim_session",
            Simulate,
            Experimental,
            Curated,
            "Read this document's current strength study: stage (mesh / setup / result), part, revision, the mesh, the set-up and the result, whoever drove it. Pick a study up where it was left instead of asking the person again for what is recorded; stale: the part changed since.",
            json!({
                "type": "object",
                "properties": {}
            }),
        ),
        t(
            "kb_lookup",
            Analysis,
            Experimental,
            Curated,
            "Tiered engineering KNOWLEDGE BASE -- retrieve, don't hold. kind 'pack' = one manufacturing process's DFM pack (fdm, sla, sls, injection_molding, cnc_3_axis, cnc_5_axis, sheet_metal, casting): guidance chunk + kernel_certified_rules + the exact dfm_check pack arg, or null with the guidance MARKED uncertified when the kernel cannot check that process. kind 'playbook' = one feature type's build playbook (hole, boss, rib, gusset, bearing_seat, flange, bolt_pattern, snap_fit) with tool_sequence of real MCP tools in order. kind 'reference' = cited engineering data: clearance_hole (ISO 273), tap_drill, general_tolerance (ISO 2768), fit_class (ISO 286, e.g. H7/g6), thread_spec, standard_stock, bend_allowance, drill_size. Every answer carries {value, source} -- NEVER a bare number; open questions and conflicting vendor data REFUSE by name instead of defaulting.",
            json!({
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "enum": ["pack", "playbook", "reference"], "description": "pack = Tier-1 process pack; playbook = Tier-2 feature playbook; reference = Tier-3 cited data lookup"},
                    "key": {"type": "string", "minLength": 1, "description": "pack: process name (e.g. 'fdm'); playbook: feature type (e.g. 'hole'); reference: data function (e.g. 'clearance_hole')"},
                    "args": {"type": "object", "description": "reference kind only: the data function's parameters, e.g. {fastener:'M6', class:'close'} or {nominal_mm:20, fit:'H7/g6'}"}
                },
                "required": ["kind", "key"]
            }),
        ),
        // The ontology graph (GET /api/ontology/resolve and /issue-fix,
        // ontology.rs, over the Omnigraph sidecar): exact lookups, no ranking.
        t(
            "ontology_resolve",
            Meta,
            Experimental,
            Curated,
            "What a word means in a domain, from the ontology graph: the one tool a bare verb is there, the concepts the word names and the tools acting on them; no domain lists every domain it has a meaning in. Refused typed when the ontology server is not running.",
            json!({
                "type": "object",
                "properties": {
                    "word": {"type": "string", "minLength": 1, "maxLength": 64, "description": "one word, e.g. 'datum', 'export', 'pin'"},
                    "domain": {"type": "string", "enum": ["core", "sketch", "assembly", "drawing", "analysis", "simulate", "labels", "timeline", "meta"], "description": "the domain (bench) to read it in; omit to list every sense"}
                },
                "required": ["word"]
            }),
        ),
        t(
            "ontology_issue_fix",
            Meta,
            Experimental,
            Curated,
            "Issue kind -> remedy, from the ontology graph: a kind the drawing quality check reports (dimension_label_collision, redundant_dimension, hole_table_collision, ...) -> its meaning and the remedying tools, or none. Refused typed when the ontology server is not running.",
            json!({
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "minLength": 1, "maxLength": 64, "description": "an issue kind, e.g. 'redundant_dimension'"}
                },
                "required": ["kind"]
            }),
        ),
        t(
            "ground_truth",
            Analysis,
            Stable,
            Curated,
            "The kernel's own account of a part: provenance (designed vs primitive stand-in), validity certificate, display-mesh verdict.",
            json!({
                "type": "object",
                "properties": {"part_id": {"type": "integer", "description": "kernel part id from list_parts"}},
                "required": ["part_id"]
            }),
        ),
        t(
            "measure_faces",
            Analysis,
            Stable,
            Curated,
            "Measure the exact relation between two faces (or inspect one): distance, dihedral, axis distance, diameter, area — kernel-exact.",
            json!({
                "type": "object",
                "properties": {
                    "part_a": {"type": "integer", "description": "kernel part id of the first face's solid"},
                    "face_a": {"type": "integer", "description": "first face id"},
                    "part_b": {"type": "integer", "description": "second face's solid (omit with face_b for single-face info)"},
                    "face_b": {"type": "integer", "description": "second face id (omit for single-face info)"}
                },
                "required": ["part_a", "face_a"]
            }),
        ),
        t(
            "verify_claim",
            Analysis,
            Stable,
            Curated,
            "Verify a math claim against kernel ground truth: bind variables to exact measurements, assert expected; deterministic three-state verdict.",
            json!({
                "type": "object",
                "properties": {
                    "expr": {"type": "string", "description": "math expression over the binding variable names, e.g. 'a_exit / a_throat'"},
                    "bindings": {
                        "type": "array",
                        "description": "variable->measurement bindings",
                        "items": {
                            "type": "object",
                            "properties": {
                                "var": {"type": "string", "description": "variable name used in expr"},
                                "measure": {
                                    "type": "object",
                                    "properties": {
                                        "kind": {"type": "string", "enum": ["volume", "surface_area", "face_area", "edge_length", "constant"]},
                                        "part": {"type": "string", "description": "part object UUID — for volume / surface_area"},
                                        "face": {"type": "integer", "description": "face id — for face_area"},
                                        "edge": {"type": "integer", "description": "edge id — for edge_length"},
                                        "value": {"type": "number", "description": "the value — for constant"}
                                    },
                                    "required": ["kind"]
                                }
                            },
                            "required": ["var", "measure"]
                        }
                    },
                    "expected": {"type": "number", "description": "the value the expression should equal"},
                    "tolerance": {"type": "number", "description": "absolute tolerance; omit for auto (1e-6 relative)"}
                },
                "required": ["expr", "bindings", "expected"]
            }),
        ),
        t(
            "get_face",
            Analysis,
            Stable,
            Curated,
            "Per-face report: surface type, area, principal curvatures, boundary edges, neighbours.",
            json!({
                "type": "object",
                "properties": {"face_id": {"type": "integer", "description": "kernel face id (render 'ids' legend or get_pointer)"}},
                "required": ["face_id"]
            }),
        ),
        t(
            "get_revolve_profile",
            Analysis,
            Stable,
            Curated,
            "Recover the editable [r,z] meridian a revolved part was built from (the edit->regenerate loop). 404 if not built by a revolve.",
            json!({
                "type": "object",
                "properties": {"part_id": {"type": "integer", "description": "kernel part id from list_parts"}},
                "required": ["part_id"]
            }),
        ),
        // ═══════════════════ KERNEL LENS ═══════════════════
        t(
            "lens_explain",
            Core,
            Stable,
            Curated,
            "What the kernel decided about a part, per face: overview and face statuses, or one face's story (rule followed, numbers measured).",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "face_id": {"type": "integer", "description": "a face of the part, for its story"}
                },
                "required": ["part_id"]
            }),
        ),
        t(
            "lens_why_not_sound",
            Core,
            Stable,
            Curated,
            "Why a part is not sound: each failing certificate check with the faces it is on, what was measured, and what to look at next. Read-only.",
            json!({
                "type": "object",
                "properties": {"part_id": {"type": "integer", "description": "kernel part id from list_parts"}},
                "required": ["part_id"]
            }),
        ),
        // ═══════════════════ LABELS ═══════════════════
        t(
            "label_create",
            Labels,
            Stable,
            Curated,
            "Pin a name to a feature (by id, by description selector, or as a section plane). Re-using a name replaces it.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer", "description": "kernel part id from list_parts"},
                    "name": {"type": "string", "minLength": 1, "description": "the label, e.g. 'throat' (unique per part)"},
                    "kind": {"type": "string", "enum": ["vertex", "edge", "face", "section"], "description": "entity kind to pin (or 'section' for a cutting plane)"},
                    "entity_id": {"type": "integer", "description": "attach by id (omit when using selector or section)"},
                    "selector": {"type": "string", "description": "attach by description: JSON string shaped like select_face/select_edge body"},
                    "origin": ntuple(3, "section only: a point on the cutting plane"),
                    "normal": ntuple(3, "section only: the plane normal"),
                    "description": {"type": "string", "description": "optional free-text note stored with the label"}
                },
                "required": ["part_id", "name", "kind"]
            }),
        ),
        t(
            "label_list",
            Labels,
            Stable,
            Curated,
            "List every label on a part: name, kind, world anchor, colour, measured key dimension, GD&T verdict, staleness.",
            json!({
                "type": "object",
                "properties": {"part_id": {"type": "integer"}},
                "required": ["part_id"]
            }),
        ),
        t(
            "label_resolve",
            Labels,
            Stable,
            Curated,
            "Resolve a label name to the live entity id or section plane it pins; refuses with not_found / dangling.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer"},
                    "name": {"type": "string", "minLength": 1}
                },
                "required": ["part_id", "name"]
            }),
        ),
        t(
            "label_rename",
            Labels,
            Stable,
            Curated,
            "Rename a label, preserving its binding; 404 when old name unknown, 409 when the new name is taken by a different label.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer"},
                    "name": {"type": "string", "minLength": 1, "description": "the existing label name"},
                    "new_name": {"type": "string", "minLength": 1, "description": "the new name (unique per part)"}
                },
                "required": ["part_id", "name", "new_name"]
            }),
        ),
        t(
            "label_delete",
            Labels,
            Stable,
            Curated,
            "Remove a label by name; deleted:true when it existed, 404 when not — reported honestly.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "integer"},
                    "name": {"type": "string", "minLength": 1, "description": "the label to remove"}
                },
                "required": ["part_id", "name"]
            }),
        ),
        t(
            "propose_labels",
            Labels,
            Stable,
            Curated,
            "Auto-propose labels: the kernel recognizes features and suggests name + pinning assertion — it does NOT apply them.",
            json!({
                "type": "object",
                "properties": {"part_id": {"type": "integer"}},
                "required": ["part_id"]
            }),
        ),
        t(
            "blackboard_add_entry",
            Labels,
            Stable,
            Curated,
            "Write a line to a Blackboard notebook the human sees live (markdown + $math$), or one row of work (`step`) no tool logs. Returns the line id.",
            json!({
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "markdown + $math$ source for the line; with step, its detail"},
                    "author": {"type": "string", "enum": ["agent", "user"], "default": "agent"},
                    "step": {
                        "type": "object",
                        "description": "one row of work: op, title = verb + object, ONE value, status; title and value over 48 characters is refused",
                        "properties": {
                            "op": {"type": "string", "description": "operation (a wrong one is refused with the list)"},
                            "title": {"type": "string"},
                            "value": {"type": "string"},
                            "status": {"type": "string", "enum": ["done", "refused", "failed", "running", "unsure", "unchecked"]},
                            "reason": {"type": "string"},
                            "sequence": {"type": "integer", "description": "the timeline step the work made"}
                        },
                        "required": ["op", "title", "status"]
                    },
                    "part_id": {"type": "string", "description": "target THIS part's notebook — a part UUID or integer kernel id. Omit for document-wide."},
                    "scope": {"type": "string", "description": "'document', 'part:<uuid>', or 'assembly:<uuid>'. Wins over part_id."}
                },
                "required": []
            }),
        ),
        t(
            "blackboard_edit_entry",
            Labels,
            Stable,
            Curated,
            "Edit a Blackboard line in place by id; the change appears live.",
            json!({
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "line id from blackboard_list"},
                    "text": {"type": "string", "description": "new markdown + $math$ source"},
                    "part_id": {"type": "string", "description": "the part scope it was listed under (UUID or integer id)"},
                    "scope": {"type": "string", "description": "'document', 'part:<uuid>', or 'assembly:<uuid>'. Wins over part_id."}
                },
                "required": ["id", "text"]
            }),
        ),
        t(
            "blackboard_list",
            Labels,
            Stable,
            Curated,
            "Read a Blackboard notebook: current lines (id, author, text) in document order.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "string", "description": "that part's notebook (UUID or integer id); omit for document-wide"},
                    "scope": {"type": "string", "description": "'document', 'part:<uuid>', or 'assembly:<uuid>'. Wins over part_id."}
                },
                "required": []
            }),
        ),
        t(
            "blackboard_clear",
            Labels,
            Stable,
            Curated,
            "Clear one Blackboard notebook — every line + its event log. Destructive; does not touch geometry.",
            json!({
                "type": "object",
                "properties": {
                    "part_id": {"type": "string", "description": "clears only that part's notebook (UUID or integer id)"},
                    "scope": {"type": "string", "description": "'document', 'part:<uuid>', or 'assembly:<uuid>'. Wins over part_id."},
                    "confirm": {"type": "boolean", "description": "must be true"}
                },
                "required": []
            }),
        ),
        t(
            "workbench",
            Core,
            Stable,
            Curated,
            "The MAP and the benches. 'catalog' lists every tool by bench with what it does -- start here. Entering a bench makes its tools live beside core+meta and retires the previous one (attention only: invoke runs any tool in any mode). Benches: sketch, assembly, drawing (dimensions/GD&T), analysis (measure/probe/DFM/knowledge), simulate (strength studies), labels (labels/notebook/questions), timeline (history/branches). 'core_only' retires the bench; 'status' = live count + token bill.",
            json!({
                "type": "object",
                "properties": {
                    "mode": {"type": "string", "enum": ["catalog", "sketch", "assembly", "drawing", "analysis", "simulate", "labels", "timeline", "core_only", "status"], "description": "'catalog' for the map, a bench to enter, 'core_only' to retire the bench, or 'status'"}
                },
                "required": ["mode"],
                "additionalProperties": false
            }),
        ),

        t(
            "cad_program",
            Core,
            Stable,
            Curated,
            "Run up to 50 tool ops as ONE certified program through the SAME handlers individual calls use. ALL ops are schema-validated up front — any bad op refuses the WHOLE program (per-op report, nothing runs). Execution is sequential and STOPS at the first failure, returning a LEDGER {completed, total, ops:[{index, tool, ok, certificate|error}]} — the certificate is each op's own soundness verdict. On a failure the program ROLLS BACK by default (atomic: true): it undoes exactly the events it recorded and says so. With atomic: false, or a note saying ROLLBACK INCOMPLETE, backend state = the completed prefix exactly. Ops may not be meta/composition tools, nor clear_parts/delete_part unless allow_destructive is set. A many-vertex profile is ONE polyline op, never one op per vertex (single-point runs past 8 refuse typed). CHAINING: a string arg exactly '$N.key' or '$prev.key' (dot-path into an earlier op's result) resolves before the op runs — begin, polyline {csketch_id:'$0.csketch_id'}, extrude is ONE program. Placeholder ops validate at run time; an unresolvable path or forward reference is a typed refusal; '$$' escapes a literal '$'.",
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "optional label for the program (echoed in the ledger)"},
                    "ops": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "tool": {"type": "string", "minLength": 1, "description": "exact tool name (from find_tool)"},
                                "args": {"type": "object", "additionalProperties": {}, "description": "the tool's arguments (validated by its own schema)"}
                            },
                            "required": ["tool"],
                            "additionalProperties": false
                        },
                        "minItems": 1,
                        "maxItems": 50,
                        "description": "ordered ops to run (1..50)"
                    },
                    "allow_destructive": {"type": "boolean", "description": "permit clear_parts/delete_part ops (footgun guard; default false)"}
                },
                "required": ["ops"],
                "additionalProperties": false
            }),
        ),

        t(
            "ask_choice",
            Labels,
            Stable,
            Curated,
            "THE way to ask the human a closed question (a clearance class, a standard, a process, a datum): pass the question and the options, get back a ```roshera:choices``` fence the Blackboard renders as clickable buttons — correctly formed by construction, so the human never retypes your list. Post the returned fence VERBATIM as its own line with blackboard_add_entry (or end your reply with it). Only for a genuinely closed set you can name; keep asking in prose when the answer is a number, a name, or anything open. Every option must be one you would actually accept.",
            json!({
                "type": "object",
                "properties": {
                    "question": {"type": "string", "description": "the closed question, one sentence"},
                    "options": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "value": {"type": "string", "description": "sent verbatim as the human's reply when clicked"},
                                "label": {"type": "string", "description": "button text; defaults to value"},
                                "detail": {"type": "string", "description": "secondary text beneath the label"}
                            },
                            "required": ["value"],
                            "additionalProperties": false
                        },
                        "minItems": 2,
                        "description": "the closed set, >= 2 options you would all accept"
                    }
                },
                "required": ["question", "options"],
                "additionalProperties": false
            }),
        ),
    ]
}

// ───────────────────────────────────────────────────────────────────────────
// Serving
// ───────────────────────────────────────────────────────────────────────────

/// `token_estimate` heuristic: a deterministic, client-reproducible proxy for
/// the context cost of a tool definition. Method = `ceil(len / 4)` over the
/// compact JSON of `{name, purpose, input_schema}` (≈4 chars/token, the common
/// English/JSON rule of thumb). Not a tokenizer — a stable budgeting signal, so
/// the MCP's `jig budget` and the drift hash agree across languages.
fn token_estimate(name: &str, purpose: &str, schema: &Value) -> u64 {
    let payload = json!({"name": name, "purpose": purpose, "input_schema": schema});
    let len = serde_json::to_string(&payload)
        .map(|s| s.len())
        .unwrap_or(0) as u64;
    len.div_ceil(4)
}

/// FNV-1a 64-bit over `bytes`. Chosen over SipHash (`DefaultHasher`, unstable
/// across Rust releases and unseeded-nondeterministic) and over adding a `sha2`
/// dependency: FNV-1a is a fixed, dependency-free algorithm trivially
/// reproducible in the MCP's TypeScript, so both sides hash the identical
/// canonical bytes and a mismatch is real drift, not an algorithm skew.
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The value with every object's keys in sorted order, at every depth.
///
/// The drift hash is defined over SORTED keys (the MCP recomputes it the same
/// way). `serde_json::Map` keeps INSERTION order whenever any crate in the
/// build enables serde_json's `preserve_order` feature (feature unification),
/// so the order `to_string` emits cannot be assumed; it is imposed here.
/// Inserting keys in sorted order yields sorted output for both map backings.
fn sorted_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::new();
            for k in keys {
                if let Some(v) = map.get(k) {
                    out.insert(k.clone(), sorted_keys(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted_keys).collect()),
        other => other.clone(),
    }
}

/// FNV-1a-64 over the canonical JSON (sorted keys, compact) of `value`.
fn canonical_hash(value: &Value) -> u64 {
    let canonical = serde_json::to_string(&sorted_keys(value)).unwrap_or_default();
    fnv1a_64(canonical.as_bytes())
}

/// Build the served registry `Value`. Deterministic except for `generated_at`.
fn build_registry() -> Value {
    // Kernel-served descriptions: for `SchemaSource::Kernel` rows, pull the
    // one-line purpose from geometry-engine's operations registry (Layer 0's
    // "the registry can be SERVED, not hand-maintained"). Fall back to the
    // compiled purpose if the kernel op is absent — honest degrade, never a
    // fabricated line.
    let kernel_catalog = OperationsRegistry::get_operations_catalog();

    let mut tools: Vec<Value> = raw_tools()
        .into_iter()
        .map(|spec| {
            let purpose: String = match spec.source.kernel_op(spec.name) {
                Some(op) => kernel_catalog
                    .get("operations")
                    .and_then(|ops| ops.get(op))
                    .and_then(|o| o.get("description"))
                    .and_then(|d| d.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| spec.purpose.to_string()),
                None => spec.purpose.to_string(),
            };
            let token_estimate = token_estimate(spec.name, &purpose, &spec.schema);
            json!({
                "name": spec.name,
                "bench": spec.bench.as_str(),
                "purpose": purpose,
                "input_schema": spec.schema,
                "token_estimate": token_estimate,
                "stability": spec.stability.as_str(),
                "source": spec.source.as_str(),
            })
        })
        .collect();

    // The backend-owned definitions (`agent_tools`): their rows come from the
    // ONE definition each tool has, never from a transcription in this file.
    // A definition file that fails its own consistency checks is disclosed in
    // the payload rather than silently leaving its bench out of the listing.
    let mut served_error: Option<&'static str> = None;
    match crate::agent_tools::registry_rows() {
        Ok(rows) => {
            for (name, bench, stability, purpose, schema) in rows {
                let token_estimate = token_estimate(&name, &purpose, &schema);
                tools.push(json!({
                    "name": name,
                    "bench": bench,
                    "purpose": purpose,
                    "input_schema": schema,
                    "token_estimate": token_estimate,
                    "stability": stability,
                    "source": "served",
                }));
            }
        }
        Err(e) => served_error = Some(e),
    }

    // Sort by name so the array order — and therefore the hash — is stable
    // regardless of the table's declaration order.
    tools.sort_by(|a, b| {
        a.get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("name").and_then(Value::as_str).unwrap_or(""))
    });

    let registry_hash = format!("{:016x}", canonical_hash(&Value::Array(tools.clone())));

    // Per-bench counts — a cheap disclosure of the surface's shape.
    let mut bench_counts = serde_json::Map::new();
    for bench in [
        Bench::Core,
        Bench::Sketch,
        Bench::Assembly,
        Bench::Drawing,
        Bench::Analysis,
        Bench::Labels,
        Bench::Timeline,
        Bench::Simulate,
        Bench::Meta,
    ] {
        let n = tools
            .iter()
            .filter(|t| t.get("bench").and_then(Value::as_str) == Some(bench.as_str()))
            .count();
        bench_counts.insert(bench.as_str().to_string(), json!(n));
    }

    let mut payload = json!({
        "registry_hash": registry_hash,
        "generated_at": chrono::Utc::now().to_rfc3339(),
        "hash_algorithm": "fnv1a-64",
        "tool_count": tools.len(),
        "bench_counts": Value::Object(bench_counts),
        "tools": tools,
    });
    if let (Some(e), Some(obj)) = (served_error, payload.as_object_mut()) {
        obj.insert("served_definitions_error".to_string(), json!(e));
    }
    payload
}

/// `GET /api/agent/tool-registry` — the kernel-served agent tool registry.
///
/// Read-only, no state: the inventory is a compiled constant plus kernel-served
/// purposes for the `Kernel`-sourced rows. Registered with the other
/// `/api/agent` GET routes; the auth `route_layer` gates only kernel-mutation
/// routes, so this read follows the existing posture with no new requirement.
pub async fn tool_registry() -> Json<Value> {
    Json(build_registry())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bench table covers exactly the tools declared, one bench each, all
    /// in the allowed set. Guards against a tool landing benchless.
    #[test]
    fn every_tool_has_an_allowed_bench_and_unique_name() {
        let allowed = [
            "core", "sketch", "assembly", "drawing", "analysis", "labels", "timeline", "simulate",
            "meta",
        ];
        let tools = raw_tools();
        let mut seen = std::collections::HashSet::new();
        for spec in &tools {
            assert!(
                allowed.contains(&spec.bench.as_str()),
                "tool {} has bench {} outside the allowed set",
                spec.name,
                spec.bench.as_str()
            );
            assert!(
                seen.insert(spec.name),
                "duplicate tool name in the table: {}",
                spec.name
            );
        }
        // 91: DFM S6/S7 added "dfm_check" (Analysis / Experimental / Curated) —
        // the kernel-served registry entry mirroring roshera-mcp's new
        // `dfm_check` tool (src/tools/inspect.ts) and REST route
        // POST /api/agent/parts/{id}/dfm.
        // 101: the timeline agent-surface slice (2026-07-31) added 10
        // Experimental timeline verbs (history, branch, branches, switch,
        // merge, conflicts, checkpoint, checkpoints, undo, redo) mirroring
        // roshera-mcp src/tools/timeline.ts. Filed under Core at first by
        // precedent (timeline_mould/timeline_scrub already were); reclassified
        // to the dedicated Timeline bench in the same-day bench-hygiene pass,
        // along with the rest of the history/branching/certification family
        // (rebuild_certificate, clear_timeline, bind_parameter_name) — 15
        // tools total in Timeline, none left in Core.
        // 102: the policy knowledge base (2026-07-31) added `kb_lookup`
        // (Analysis / Experimental / Curated) mirroring roshera-mcp
        // src/tools/kb.ts. Full-table only — it is deliberately absent from
        // the minimal surface, whose token bill is unchanged at 5070.
        // 103: `psketch_plane_from_face` (Sketch / Stable / Curated) — it was
        // classified on the MCP side in 105607ed but never added here, so it
        // had no backend row at all. Found by the ontology drift gate, which
        // cross-checks this table against roshera-mcp's BENCH_OF.
        // 104: `document_rename` (Core / Stable / Curated) — exposes the
        // long-standing `PATCH /api/documents/{id}` route (documents.rs::
        // rename_document) that had no agent-facing surface at all; mirrors
        // roshera-mcp's new src/tools/inspect.ts entry, same non-resident
        // full-table-only placement as `document_units`.
        // 105: `recipe_get` (Timeline / Experimental / Curated, task #10) —
        // exposes `GET /api/timeline/recipe/{branch_or_document}`, a proven
        // build retrieved as a re-parameterizable plan. Mirrors roshera-mcp's
        // src/tools/timeline.ts entry and its `BENCH_OF.recipe_get` row;
        // full-table only, the same non-resident placement as the rest of the
        // Timeline bench.
        // 106-108: `workbench`, `cad_program` (Core / Stable / Curated) and
        // `ask_choice` (Labels / Stable / Curated) — all three shipped on the
        // MCP side with working schemas and handlers but had no backend row,
        // so every `roshera-mcp` spawn printed "tool inventory drift —
        // compiled but not in kernel: ask_choice, workbench, cad_program".
        // Same shape as 103 and found the same way: the ontology drift gate
        // cross-checks this table against roshera-mcp's BENCH_OF, and a tool
        // classified on one side only has no row on the other. Purposes and
        // schemas are transcribed verbatim from what `describe_tool` serves,
        // which is the compiled zod contract and therefore the wire truth.
        // 109 -> 111 (2026-11-11): drawing_set_dimension + drawing_set_projection.
        // 111 -> 112 (2026-11-12): drawing_set_title.
        // 112 -> 113 (2026-11-14): guide_attention -- the agent drives the
        // user's app to show them something (POST /api/agent/show).
        // 113 -> 115 (2026-11-15): lens_explain + lens_why_not_sound -- the
        // agent reads the Kernel Lens journal (GET /api/lens/{part}).
        // 115 -> 116 (2026-11-17): user_context -- the agent reads what the
        // person hovers and has selected (GET /api/agent/user-context).
        // 116 -> 104 (2026-11-18): the twelve assembly tools moved out of this
        // table into their backend-owned definitions (`agent_tools`); the
        // served registry still lists 116 (pinned below).
        // 104 -> 107 (2026-11-18): drawing_dimensions +
        // drawing_dimension_properties + iso286_limits -- an agent reads and
        // sets a sheet dimension's properties as a person does in the drawing tab
        // (GET/PATCH /api/drawings/{id}/dimensions, GET /api/iso286).
        // 107 -> 112 (2026-11-20): gdt_fcf_update, gdt_fcf_delete,
        // gdt_datum_update, gdt_datum_delete, gdt_dimensional_delete -- the
        // agent corrects GD&T it authored in place (PATCH / DELETE on the
        // existing handlers/gdt.rs routes) instead of undoing the timeline.
        // 112 -> 113 (2026-11-20): drawing_spaces -- the agent sees a sheet
        // as its scored spaces (GET /api/drawings/{id}/spaces).
        // 113 -> 114 (2026-11-20): drawing_look -- the agent sees a sheet, or one
        // space of it, as an image (GET /api/drawings/{id}/render.png).
        // 114 -> 120 (2026-11-20): the agent's hands on a sheet --
        // drawing_move_dimension, drawing_align, drawing_move_view,
        // drawing_reattach_leader, drawing_remove_view, drawing_remove_dimension
        // (POST /api/drawings/{id}/layout).
        // 120 -> 121 (2026-11-23): sim_static -- a linear static study
        // (POST /api/agent/parts/{id}/sim/static).
        // 121 -> 124 (2026-11-23): sim_mesh, sim_setup, sim_session -- the study
        // walked through with the person, stage by stage.
        // 124 -> 125 (2026-11-23): sim_materials -- the cited material library.
        // 125 -> 126 (2026-11-24): timeline_dependencies -- the feature graph and
        // what an edit would rebuild, for the agent.
        // 126 -> 127 (2026-11-24): timeline_material_change -- where material
        // changed between two steps, on the exact solid.
        // 127 -> 128 (2026-11-26): drawing_set_sheet -- an existing sheet put
        // on other paper or another scale (PATCH /api/drawings/{id}/sheet).
        // 128 -> 130 (2026-11-30): ontology_resolve + ontology_issue_fix (meta)
        // -- exact lookups in the ontology graph (GET /api/ontology/*).
        // 130 -> 139 (2026-12-03, drawing tools slice 1): drawing_layout_summary,
        // drawing_issues, drawing_score (GET /api/drawings/{id}/layout-summary,
        // /issues, /score), drawing_certificate (GET .../certificate), and the
        // sheet as a document -- drawing_add_view, drawing_list, drawing_get,
        // drawing_delete, drawing_rename (the existing drawing_mgr routes).
        // 139 -> 147 (2026-12-03, drawing tools slice 2): the dimensioning
        // tools -- drawing_add_dimension (callouts too),
        // drawing_add_dimension_group, drawing_reattach_dimension,
        // drawing_delete_added_dimension, drawing_restore_dimension,
        // drawing_suppressed_dimensions, drawing_restyle_dimensions,
        // drawing_count_dimensions (drawing_dimensions.rs).
        // 147 -> 150 (2026-12-04, agent guidance phase 1): guidance_status,
        // guidance_review, guidance_decide (GET /api/guidance/status,
        // /review, POST /api/guidance/decisions).
        // 150 -> 155 (2026-12-08, part graph): part_target_declare,
        // part_target_amend, part_node_begin, part_node_complete, part_graph.
        // 155 -> 156 (2026-12-27): gdt_thread -- which holes are tapped, asked,
        // proposed and removed (/api/agent/parts/{id}/threads).
        // 156 -> 157 (2026-12-28): drawing_notes -- the sheet's written notes
        // (POST /api/drawings/{id}/notes).
        // 157 -> 158 (2026-12-28): drawing_edits -- several sheet edits as one
        // (POST /api/drawings/{id}/edits).
        // 158 -> 159 (2026-12-28): drawing_scheme -- what a sheet's locations are
        // measured from (GET, PATCH, DELETE /api/drawings/{id}/scheme).
        // 159 -> 161 (2026-12-30): extrude_face (POST /api/geometry/face/extrude) and
        // psketch_edit (a sketch's constraints and entities, changed or removed).
        // 161 -> 162 (2026-12-30): height_field (POST /api/geometry/height_field).
        // 162 -> 164 (2026-12-31): scaled_loft, path_sweep (POST /api/geometry/...).
        assert_eq!(tools.len(), 164, "expected 164 tools, got {}", tools.len());
    }

    /// The served registry = this table + the backend-owned definitions, with
    /// no name in both and each definition's schema served unchanged.
    #[test]
    fn served_registry_merges_the_owned_definitions() {
        let registry = build_registry();
        assert!(
            registry.get("served_definitions_error").is_none(),
            "definitions failed to load: {registry}"
        );
        let tools = registry
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // 151 -> 159 (2026-12-03, drawing tools slice 2): 147 table rows.
        // 159 -> 162 (2026-12-04, agent guidance phase 1): 150 table rows.
        // 162 -> 167 (2026-12-08, part graph): 155 table rows.
        // 168 -> 170 (2026-12-28, written notes, several edits at once): 158 table rows.
        // 170 -> 171 (2026-12-28, drawing_scheme): 159 table rows.
        // 171 -> 173 (2026-12-30, extrude_face, psketch_edit): 161 table rows.
        // 173 -> 174 (2026-12-30, height_field): 162 table rows.
        // 174 -> 176 (2026-12-31, scaled_loft, path_sweep): 164 table rows.
        assert_eq!(tools.len(), 176, "164 table rows + 12 assembly definitions");
        let table: std::collections::HashSet<&str> = raw_tools().iter().map(|s| s.name).collect();
        let Ok(defs) = crate::agent_tools::definitions() else {
            unreachable!("definitions load");
        };
        for d in defs {
            assert!(
                !table.contains(d.name.as_str()),
                "{} has two backend copies",
                d.name
            );
            let row = tools
                .iter()
                .find(|t| t.get("name").and_then(Value::as_str) == Some(d.name.as_str()));
            let Some(row) = row else {
                unreachable!("{} missing from the served registry", d.name);
            };
            assert_eq!(row.get("input_schema"), Some(&d.input_schema), "{}", d.name);
            assert_eq!(
                row.get("bench").and_then(Value::as_str),
                Some(d.bench.as_str())
            );
            assert_eq!(row.get("source").and_then(Value::as_str), Some("served"));
        }
    }

    /// The kernel-sourced rows correspond to operations actually registered in
    /// geometry-engine's `ai_operations_registry` — the "kernel-generated"
    /// claim is verifiable, not decorative.
    #[test]
    fn kernel_sourced_tools_exist_in_the_kernel_registry() {
        let catalog = OperationsRegistry::get_operations_catalog();
        let ops = catalog
            .get("operations")
            .and_then(Value::as_object)
            .expect("kernel catalog must carry an operations map");
        for spec in raw_tools() {
            if let Some(op) = spec.source.kernel_op(spec.name) {
                assert!(
                    ops.contains_key(op),
                    "tool {} is marked Kernel but op `{op}` is not in the kernel registry",
                    spec.name
                );
            }
        }
    }

    /// Every input_schema is an object of type "object" (mirrors the router
    /// gate at the module level).
    #[test]
    fn every_schema_is_object_typed() {
        for spec in raw_tools() {
            assert_eq!(
                spec.schema.get("type").and_then(Value::as_str),
                Some("object"),
                "tool {} input_schema.type must be object",
                spec.name
            );
        }
    }

    /// The FNV-1a-64 constant and the hash are stable and 16 hex chars.
    #[test]
    fn registry_hash_is_stable_hex() {
        let a = build_registry();
        let b = build_registry();
        let ha = a.get("registry_hash").and_then(Value::as_str).unwrap_or("");
        let hb = b.get("registry_hash").and_then(Value::as_str).unwrap_or("");
        assert_eq!(ha, hb, "hash must be stable across builds");
        assert_eq!(ha.len(), 16, "fnv1a-64 hash renders as 16 hex chars");
    }

    /// The hash is over SORTED keys whatever order the rows were built in --
    /// the MCP recomputes it over sorted keys, and pins this same fixture to
    /// the same value (roshera-mcp/test/scale_s2.mjs). With serde_json's
    /// `preserve_order` unified into the build, hashing `to_string` directly
    /// gave the insertion order and the MCP could never reproduce the hash.
    #[test]
    fn registry_hash_is_over_sorted_keys_and_matches_the_mcp() {
        let rows = json!([
            {
                "name": "b_tool",
                "bench": "core",
                "input_schema": {
                    "type": "object",
                    "properties": { "z": { "type": "number" }, "a": { "type": "string" } }
                }
            },
            { "purpose": "x", "name": "a_tool" }
        ]);
        assert_eq!(
            serde_json::to_string(&sorted_keys(&rows)).unwrap_or_default(),
            r#"[{"bench":"core","input_schema":{"properties":{"a":{"type":"string"},"z":{"type":"number"}},"type":"object"},"name":"b_tool"},{"name":"a_tool","purpose":"x"}]"#
        );
        assert_eq!(
            format!("{:016x}", canonical_hash(&rows)),
            "b8293979858e86f0"
        );
    }

    /// The served hash is reproducible from the served tools by sorting keys:
    /// exactly what the MCP does on connect.
    #[test]
    fn served_registry_hash_reproduces_from_its_own_tools() {
        let reg = build_registry();
        let served = reg
            .get("registry_hash")
            .and_then(Value::as_str)
            .unwrap_or("");
        let tools = reg.get("tools").cloned().unwrap_or(Value::Null);
        assert_eq!(served, format!("{:016x}", canonical_hash(&tools)));
    }
}

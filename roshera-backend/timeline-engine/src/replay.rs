//! Replay a sequence of timeline events back into a fresh `BRepModel`.
//!
//! ## Why this module exists
//!
//! `Timeline::add_operation` is a *write-only* ledger by itself — events go
//! in, but rebuilding the kernel state from those events is a separate
//! concern that lives here. The api-server's `/api/timeline/replay`,
//! `/undo`, and `/redo` handlers all need a way to take a chronologically
//! ordered slice of [`crate::types::TimelineEvent`] and re-execute each
//! `Operation::Generic { command_type, parameters }` against a real
//! `BRepModel`, exactly the way the original kernel call would have.
//!
//! ## Mapping back to kernel calls
//!
//! Every successful kernel operation passes through `BRepModel::record_operation`,
//! which forwards a [`geometry_engine::operations::recorder::RecordedOperation`]
//! to the attached recorder (`TimelineRecorder` in production). The bridge
//! turns that into `Operation::Generic { command_type: kind, parameters:
//! { params, inputs, outputs } }` — see [`crate::recorder_bridge::to_timeline_operation`].
//!
//! Replay reverses that mapping: it routes on `command_type` and reads the
//! original `params` payload to reconstruct the kernel call. New entity
//! IDs are kept in an `id_remap` table so subsequent operations that
//! reference earlier outputs (e.g. boolean operands, fillet edges) can be
//! routed to the freshly created topology rather than to dangling
//! original-IDs from the recorded log.
//!
//! ## Coverage
//!
//! Every operation kind the kernel currently emits is handled where the
//! recorded payload is sufficient to rebuild the call:
//!
//! - **Primitives** (via `TopologyBuilder`): `create_{point,line,circle,
//!   rectangle}_2d`, `create_{box,sphere,cylinder,cone,plane}_3d`
//! - **Direct ops**: `extrude_face`, `revolve_face`,
//!   `boolean_{union,intersection,difference}`, `fillet_edges`,
//!   `chamfer_edges`, `transform_{solid,faces,edges}`, `mirror`, `delete_solid`
//!   (cascade solid removal — the durability #39 Slice-1.1 arm; a delete of an
//!   already-absent solid is an idempotent no-op)
//! - **Self-contained revolve** (durability #39 Slice-1.2): `revolve_typed`
//!   (typed piecewise-analytic `profile_segments`) and `revolve_meridian`
//!   (sampled `(r,z)` polyline, all four smooth/bore/wall modes) rebuild from
//!   the recorded profile + world axis with zero session-local references. The
//!   legacy `revolve_face` event, whose `face_id` names a never-recorded
//!   internal profile face, is fail-loud: it dangles (quarantines) rather than
//!   revolve a coincidentally-numbered live face.
//! - **Threads**: `helical_sweep`, whole in its own parameters.
//! - **Self-contained creators** (Task 101): `extrude_polygon` (the polygon
//!   `POST /api/geometry/extrude` records in place of its transient profile
//!   face), `nurbs_loft` (its recorded `section_points`), `create_torus_3d`;
//!   plus `offset_solid` (shell), the `datum_*` family and `solid_reanchor`
//!   (anchor metadata only — its move is the preceding `transform_solid`).
//!   The test `every_recorded_kind_has_a_replay_arm` fails when production
//!   code records a kind with no arm here.
//! - **Lossy-record ops**: `sweep_profile` and `loft_profiles` are
//!   skipped with a structured error because the kernel currently records
//!   profile *edges*, not the parent profile *face* — which is what the
//!   replay would need. Tracking this as a future kernel-side fix.
//! - Non-geometry, document-level events (dotted namespaces: `drawing.*`,
//!   `gdt.*`, `label.*`, `export.*`, `part.*`, legacy `assembly.*` snapshots)
//!   carry no B-Rep replay arm — they are classified as
//!   [`ReplayError::NonGeometryStale`] (#31) so the rebuild certificate skips
//!   them honestly (a `Stale` verdict) instead of failing soundness.
//! - Anything else is logged via `tracing::warn!` and counted as
//!   `events_skipped`. Replay never panics on an unknown kind.
//!
//! ## Recorder detachment
//!
//! Replay temporarily detaches whatever recorder is on the model so that
//! re-applying events does not double-record them into the timeline. The
//! original recorder is reattached before the function returns.

use geometry_engine::drawing::location_scheme::{LocationScheme, SheetScheme};
use std::collections::HashMap;

use geometry_engine::assembly::instancing::InstancedAssembly;
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::{
    blend_graph::{BlendRadius, EdgeFilletProfile},
    boolean::{boolean_operation, BooleanOp, BooleanOptions},
    chamfer::{chamfer_edges, ChamferOptions, ChamferType, PropagationMode as ChamferPropagation},
    deep_clone::deep_clone_solid,
    diagnostics::BlendFailure,
    extrude::{extrude_face, ExtrudeOptions},
    fillet::{fillet_edges, FilletOptions, FilletType, PropagationMode},
    loft::{loft_profiles, LoftOptions, LoftType},
    mixed_corner::MixedCornerShape,
    revolve::{revolve_face, RevolveOptions},
    section_round::Section,
    strip_round::Bridge,
    sweep::{sweep_profile, SweepOptions, SweepQuality, SweepType},
    transform::{mirror, transform_edges, transform_faces, transform_solid, TransformOptions},
    OperationError,
};
use geometry_engine::primitives::allocation::AllocationFacet;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::primitives::vertex::VertexId;
use serde_json::Value;

use crate::types::{Operation, TimelineEvent};

/// Errors that can be raised while replaying a single timeline event.
///
/// The top-level [`rebuild_model_from_events`] function does **not**
/// propagate these — it logs them and continues. Callers that want
/// per-event diagnostics should iterate themselves and call
/// [`apply_event`] directly.
#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    /// `Operation::Generic.command_type` did not match any known kernel
    /// operation. The dispatcher logs and skips.
    #[error("unknown operation kind: {0}")]
    UnknownKind(String),

    /// The recorded `params` payload is missing a required field or has
    /// an unexpected shape (e.g. wrong type, malformed enum stringly).
    #[error("invalid parameters for {kind}: {reason}")]
    InvalidParameters {
        /// The operation kind that failed.
        kind: String,
        /// Human-readable detail about what was wrong.
        reason: String,
    },

    /// The kernel rejected the replayed call (e.g. missing parent solid,
    /// degenerate input). The original error message is preserved for
    /// debugging.
    #[error("kernel rejected operation {kind}: {message}")]
    KernelError {
        /// The operation kind whose kernel call failed.
        kind: String,
        /// String form of the kernel-side error.
        message: String,
    },

    /// A cross-feature reference (an edge/face a downstream op consumes) no
    /// longer resolves to a live entity after an upstream parameter edit
    /// (#64 Parametric-DAG, Slice 5, Decision d — the persistent-naming hard
    /// case). Surfaced as a *typed* verdict so the [`crate::rebuild_certificate`]
    /// reports `Dangling` for that feature instead of a silent wrong-entity
    /// rebind or an opaque kernel error. Distinct from `KernelError`: this is a
    /// reference-durability failure, not a numeric/geometric one.
    #[error("dangling reference in {kind}: {entity} no longer resolves")]
    DanglingReference {
        /// The operation kind whose reference dangled.
        kind: String,
        /// The reference that failed to resolve (e.g. `edge:7` or its PID).
        entity: String,
    },

    /// A non-geometry, document-level event — a dotted-namespace record such as
    /// `drawing.*`, `gdt.*`, `label.*`, `export.*`, `part.*`, or a legacy
    /// `assembly.*` snapshot — that carries NO B-Rep replay arm (#31). It is not
    /// a geometry rebuild at all: the kernel state is untouched by it, so replay
    /// SKIPS it honestly rather than counting it as a soundness `Failed`. In the
    /// [`crate::rebuild_certificate`] this surfaces as a typed `Stale` verdict —
    /// a drawing/annotation that now reflects an OLDER part after a mould is
    /// STALE (regenerating it is a separate product concern, banked), NOT a
    /// soundness failure of the geometry. Kept DISTINCT from [`Self::UnknownKind`],
    /// which is an unrecognised GEOMETRY kind and IS a genuine replay failure.
    #[error("non-geometry event skipped ({kind}): {reason}")]
    NonGeometryStale {
        /// The dotted event kind with no replay arm (e.g. `drawing.create_from_part`).
        kind: String,
        /// Why it was skipped (no B-Rep replay arm; the geometry is unaffected).
        reason: String,
    },

    /// An import step (`import_step` / `import_ros`) whose recorded file could
    /// not be re-imported: its bytes are not stored, they no longer hash to the
    /// recorded sha256, no import replayer is installed in this process, or
    /// the re-import no longer yields the parts it recorded. The parts are
    /// REFUSED, never silently dropped: this is a `Failed` verdict, so a
    /// rebuild quarantines at this step and names the file.
    #[error("import {kind} cannot be replayed (sha256 {sha256}): {reason}")]
    ImportUnreplayable {
        /// The import kind (`import_step`, `import_ros`).
        kind: String,
        /// The sha256 the step recorded for its file.
        sha256: String,
        /// Why the re-import could not run or did not reproduce the step.
        reason: String,
    },
}

/// Assembly documents rebuilt by replay (kinematic-assembly campaign,
/// Slice 1, defect c). `assembly.*` events dispatch here instead of hitting
/// `UnknownKind` — assemblies are event-sourced like everything else, so a
/// timeline replay reconstructs the instanced-assembly documents alongside
/// the B-Rep model. Keyed by the assembly's document UUID (replay-stable:
/// assembly events reference parts and instances by UUID, never by kernel
/// counter).
#[derive(Debug, Clone, Default)]
pub struct AssemblyStore {
    pub assemblies: HashMap<uuid::Uuid, InstancedAssembly>,
}

impl AssemblyStore {
    pub fn get(&self, id: &uuid::Uuid) -> Option<&InstancedAssembly> {
        self.assemblies.get(id)
    }

    pub fn len(&self) -> usize {
        self.assemblies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.assemblies.is_empty()
    }
}

/// Drawings RE-DERIVED by a rebuild from the post-mould geometry (#32,
/// drawings-follow-the-part, founder-approved "option a").
///
/// A `drawing.create_from_part` event is a non-geometry DOCUMENT feature: it
/// owns no B-Rep, so it is NOT dispatched into the [`BRepModel`]. But — unlike
/// the honest-skip (#31) that left the sheet reflecting an OLDER part — a
/// rebuild now RE-DERIVES the sheet from the geometry as it stands at the
/// drawing's own position in the log (all upstream moulds folded), exactly the
/// way a moulded fillet follows its edge. Keyed by the drawing's stable UUID
/// (recorded as the event's `drawing:<uuid>` output), so the re-derived sheet
/// lands back in the SAME registry slot and every reference (frontend, agents)
/// survives the mould. Only cleanly re-derived sheets are stored; a sheet whose
/// source solid vanished (Dangling) or whose derivation/quality failed (Failed)
/// is reported in the [`crate::rebuild_certificate`] verdict and NOT stored.
#[derive(Debug, Clone, Default)]
pub struct DrawingStore {
    /// Re-derived sheets keyed by their preserved drawing UUID.
    pub drawings: HashMap<uuid::Uuid, geometry_engine::drawing::Drawing>,
}

impl DrawingStore {
    /// The re-derived sheet for `id`, if one rebuilt cleanly.
    pub fn get(&self, id: &uuid::Uuid) -> Option<&geometry_engine::drawing::Drawing> {
        self.drawings.get(id)
    }

    /// Number of cleanly re-derived sheets.
    pub fn len(&self) -> usize {
        self.drawings.len()
    }

    /// True when no sheet was re-derived.
    pub fn is_empty(&self) -> bool {
        self.drawings.is_empty()
    }
}

/// Outcome of re-deriving a `drawing.create_from_part` event against a rebuilt
/// model (#32). Consumed by [`crate::rebuild_certificate`], which maps it to a
/// typed per-feature `FeatureStatus` and (for `Rebuilt`) files the sheet into a
/// [`DrawingStore`].
#[derive(Debug)]
pub enum DrawingRederive {
    /// The sheet re-derived cleanly AND passed its layout/annotation quality
    /// oracle; carries the preserved drawing UUID and the fresh sheet.
    Rebuilt(uuid::Uuid, Box<geometry_engine::drawing::Drawing>),
    /// The source solid no longer resolves in the rebuilt model (consumed or
    /// deleted by the moulded history), or the drawing's identity was not
    /// recorded — a typed dangle naming the reference, never a silent drop.
    Dangling(String),
    /// The sheet derivation failed on the rebuilt geometry, or the re-derived
    /// sheet failed its quality oracle — honest, never silently blessed.
    Failed(String),
}

/// Re-derive a `drawing.create_from_part` event's sheet from `model` — the
/// geometry as it stands at the drawing's position in the (moulded) log (#32,
/// option a).
///
/// Honesty contract:
/// * The sheet is DERIVED FROM `model` via the same `standard_drawing_auto`
///   pipeline the live `POST /api/parts/{id}/drawing` uses — never a cached
///   sheet relabeled. Its quality oracle (`verify_drawing`) is re-run.
/// * The recorded `solid_id` is resolved through the replay `id_remap` to the
///   live entity; if it no longer exists post-rebuild the result is
///   [`DrawingRederive::Dangling`] (constraint 3).
/// * The drawing's identity (its `drawing:<uuid>` output ref) is preserved on
///   the re-derived sheet, so it updates the SAME registry slot (constraint 2);
///   if the id was not recorded the result is `Dangling` rather than a silent
///   fresh id.
/// * A derivation error or a quality-oracle failure yields
///   [`DrawingRederive::Failed`] (constraint 1) — never a silently-dropped or
///   blessed sheet.
pub fn rederive_part_drawing(
    model: &BRepModel,
    event: &TimelineEvent,
    id_remap: &HashMap<u64, u64>,
    switch: Option<SheetSwitch>,
) -> DrawingRederive {
    let SheetSwitch {
        projection: projection_switch,
        sheet: pinned_sheet,
        scheme,
    } = switch.unwrap_or_default();
    let Operation::Generic { parameters, .. } = &event.operation else {
        return DrawingRederive::Failed("non-Generic drawing operation".to_string());
    };
    let inner = parameters.get("params").unwrap_or(parameters);

    // Identity: the recorded `drawing:<uuid>` output ref — the registry slot the
    // re-derived sheet must land back in. Fall back to a `drawing_id` param for
    // payloads that carry it there.
    let drawing_id = parameters
        .get("outputs")
        .and_then(|v| v.as_array())
        .and_then(|a| a.iter().find_map(parse_drawing_ref))
        .or_else(|| {
            inner
                .get("drawing_id")
                .and_then(|v| v.as_str())
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
        });
    let Some(drawing_id) = drawing_id else {
        return DrawingRederive::Dangling("drawing:<unrecorded-id>".to_string());
    };

    // The source solid, resolved through the replay remap to the live entity.
    let Some(recorded_solid) = inner.get("solid_id").and_then(|v| v.as_u64()) else {
        return DrawingRederive::Failed("missing `solid_id`".to_string());
    };
    let solid_id = *id_remap.get(&recorded_solid).unwrap_or(&recorded_solid) as SolidId;

    // Constraint 3: source solid gone post-rebuild → typed Dangling.
    if model.solids.get(solid_id).is_none() {
        return DrawingRederive::Dangling(format!("solid:{recorded_solid}"));
    }

    let part_uuid = inner
        .get("part_uuid")
        .and_then(|v| v.as_str())
        .and_then(|s| uuid::Uuid::parse_str(s).ok())
        .unwrap_or_else(uuid::Uuid::nil);

    // Constraint 1: re-derive FROM THE REBUILT GEOMETRY — the same pipeline the
    // live endpoint uses, never a cached sheet.
    // The projection: a later `drawing.set_projection` wins over the one the
    // sheet was created with; sheets recorded before the choice existed are
    // third-angle.
    let projection = projection_switch.unwrap_or_else(|| {
        inner
            .get("projection")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    });
    // Drawn in the part's frame exactly as the live route draws it (an
    // assembly placement undone, a turned part squared), on a copy: a sheet
    // re-derived on replay must be the sheet the live route made, and it
    // records the move so its certificate re-measures in the same frame.
    // The paper's orientation, when the sheet was created with one asked
    // for: kept on the re-derived sheet as it was on the live one. A sheet
    // recorded without one (and every sheet from before the choice existed)
    // leaves it to the search, as the live route did.
    let orientation: Option<geometry_engine::drawing::SheetOrientation> = inner
        .get("orientation")
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let mut framed = BRepModel::new();
    geometry_engine::primitives::snapshot::ModelSnapshot::take(model).restore(&mut framed);
    let (_, drawn_frame) = geometry_engine::drawing::frame_for_drawing(&mut framed, solid_id);
    // The paper and scale chosen for the sheet after it was made
    // (`drawing.set_sheet`): drawn on exactly that, as the live route drew
    // it. When the part has since outgrown that paper at that scale, the
    // sheet is found by the search again, as a sheet with no choice recorded:
    // a part edit must still yield a drawing, and its title block states the
    // size and scale it is actually on.
    let derive = |scheme: Option<&LocationScheme>| {
        let pinned = pinned_sheet.and_then(|p| {
            geometry_engine::drawing::standard_drawing_on_sheet_with_scheme(
                &framed,
                solid_id,
                part_uuid,
                projection,
                geometry_engine::drawing::Sheet::new(p.sheet_size, p.orientation),
                p.scale,
                scheme,
            )
            .ok()
        });
        pinned.map(Ok).unwrap_or_else(|| {
            geometry_engine::drawing::standard_drawing_auto_with_scheme(
                &framed,
                solid_id,
                part_uuid,
                projection,
                orientation,
                scheme,
            )
        })
    };
    // A sheet its location scheme lays out badly is drawn without it, says so,
    // and keeps it: a part edit must still yield a drawing.
    let mut drawing = match derive(scheme.as_ref()) {
        Ok(d) => d,
        Err(e) => {
            return DrawingRederive::Failed(format!("sheet derivation failed: {e}"));
        }
    };
    let measured_by_it = drawing
        .location_scheme
        .as_ref()
        .is_some_and(|s| s.not_applied.is_none());
    let report = geometry_engine::drawing::verify_drawing(&drawing);
    if measured_by_it && !report.passed {
        let faults: Vec<_> = report
            .issues
            .iter()
            .filter(|i| i.severity == geometry_engine::drawing::Severity::Error)
            .map(|i| i.message.as_str())
            .collect();
        let why = format!(
            "the sheet it gives does not pass its layout checks: {}",
            faults.join("; ")
        );
        drawing = match derive(None) {
            Ok(d) => d,
            Err(e) => {
                return DrawingRederive::Failed(format!("sheet derivation failed: {e}"));
            }
        };
        drawing.location_scheme = scheme.map(|scheme| SheetScheme {
            scheme,
            not_applied: Some(why),
            called_out: Vec::new(),
        });
    }
    drawing.drawn_frame = drawn_frame;
    // Constraint 2: preserve the drawing's identity (same registry slot).
    drawing.id = geometry_engine::drawing::DrawingId(drawing_id);

    // Constraint 1: the quality oracle must re-run; a re-derived sheet the oracle
    // rejects is reported honestly, never silently blessed as Rebuilt.
    let quality = geometry_engine::drawing::verify_drawing(&drawing);
    if !quality.passed {
        return DrawingRederive::Failed(format!(
            "re-derived sheet failed the quality oracle: {} error issue(s)",
            quality.error_count()
        ));
    }

    DrawingRederive::Rebuilt(drawing_id, Box::new(drawing))
}

/// The recorded solid a part has become by the end of `events`, starting from
/// recorded solid `recorded` as it stood at sequence `from_sequence`: each
/// later geometry event that takes the part as an input and outputs other
/// solids hands it on to its first output (a boolean consumes its operands
/// and makes a new solid); an event that keeps it (a blend, a transform)
/// leaves it; `delete_solid` / `clear_geometry` end it (`None`).
///
/// This is what lets a drawing follow its part: a sheet made before later
/// features is a sheet OF THE PART, not of the part as it stood then.
pub fn follow_solid(events: &[TimelineEvent], from_sequence: u64, recorded: u64) -> Option<u64> {
    let mut later: Vec<&TimelineEvent> = events
        .iter()
        .filter(|e| e.sequence_number > from_sequence)
        .collect();
    later.sort_by_key(|e| e.sequence_number);
    let mut current = recorded;
    for e in later {
        let Operation::Generic {
            command_type,
            parameters,
        } = &e.operation
        else {
            continue;
        };
        if crate::mould::is_param_meta(command_type) || command_type.contains('.') {
            continue;
        }
        if command_type == "clear_geometry" {
            return None;
        }
        let solids = |key: &str| -> Vec<u64> {
            parameters
                .get(key)
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str()?.strip_prefix("solid:")?.parse::<u64>().ok())
                        .collect()
                })
                .unwrap_or_default()
        };
        if !solids("inputs").contains(&current) {
            continue;
        }
        if command_type == "delete_solid" {
            return None;
        }
        let outputs = solids("outputs");
        if outputs.contains(&current) {
            continue;
        }
        if let Some(&next) = outputs.first() {
            current = next;
        }
    }
    Some(current)
}

/// `event` (a `drawing.create_from_part` or `drawing.add_view`) with its
/// recorded solid moved on to the part's current solid ([`follow_solid`]).
/// `Err` names the solid when the part was deleted after the drawing.
pub fn with_followed_solid(
    events: &[TimelineEvent],
    event: &TimelineEvent,
) -> Result<TimelineEvent, String> {
    let Operation::Generic { parameters, .. } = &event.operation else {
        return Ok(event.clone());
    };
    let inner = parameters.get("params").unwrap_or(parameters);
    let recorded = inner
        .get("solid_id")
        .and_then(|v| v.as_u64())
        .or_else(|| inner.get("source")?.get("solid_id")?.as_u64());
    let Some(recorded) = recorded else {
        return Ok(event.clone());
    };
    let Some(now) = follow_solid(events, event.sequence_number, recorded) else {
        return Err(format!("solid:{recorded}"));
    };
    if now == recorded {
        return Ok(event.clone());
    }
    let mut moved = event.clone();
    if let Operation::Generic { parameters, .. } = &mut moved.operation {
        let inner = if parameters.get("params").is_some() {
            &mut parameters["params"]
        } else {
            parameters
        };
        if inner.get("solid_id").is_some() {
            inner["solid_id"] = serde_json::json!(now);
        }
        if inner
            .get("source")
            .and_then(|s| s.get("solid_id"))
            .is_some()
        {
            inner["source"]["solid_id"] = serde_json::json!(now);
        }
    }
    Ok(moved)
}

/// Command recorded when a sheet's projection is switched after creation.
const DRAWING_SET_PROJECTION_KIND: &str = "drawing.set_projection";

/// The latest projection switch recorded for each drawing in `events`
/// (keyed by the drawing's `drawing:<uuid>` output), in sequence order.
fn projection_switches(
    events: &[TimelineEvent],
) -> HashMap<uuid::Uuid, geometry_engine::drawing::ProjectionAngle> {
    let mut ordered: Vec<&TimelineEvent> = events.iter().collect();
    ordered.sort_by_key(|e| e.sequence_number);
    let mut out = HashMap::new();
    for e in ordered {
        let Operation::Generic {
            command_type,
            parameters,
        } = &e.operation
        else {
            continue;
        };
        if command_type != DRAWING_SET_PROJECTION_KIND {
            continue;
        }
        let inner = parameters.get("params").unwrap_or(parameters);
        let Some(angle) = inner
            .get("projection")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
        else {
            continue;
        };
        if let Some(id) = parameters
            .get("outputs")
            .and_then(|v| v.as_array())
            .and_then(|a| a.iter().find_map(parse_drawing_ref))
        {
            out.insert(id, angle);
        }
    }
    out
}

/// Command recorded when a sheet is put on other paper, or drawn at another
/// scale, after creation (`PATCH /api/drawings/{id}/sheet`).
pub const DRAWING_SET_SHEET_KIND: &str = "drawing.set_sheet";

/// Command recorded when a sheet is given a location scheme -- what its
/// locations are measured from -- or has it taken away
/// (`PATCH` and `DELETE /api/drawings/{id}/scheme`).
pub const DRAWING_SET_SCHEME_KIND: &str = "drawing.set_scheme";

/// The parameters of a [`DRAWING_SET_SCHEME_KIND`] event, written by the route
/// that records it and read back here. `null` measures the sheet from the
/// corner of the part again.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ChosenScheme {
    /// Its faces named by their persistent ids.
    pub scheme: Option<LocationScheme>,
}

/// The paper and scale a sheet was put on after it was made: the parameters
/// of a [`DRAWING_SET_SHEET_KIND`] event, written by the route that records
/// it and read back here, so the two cannot drift apart.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PinnedSheet {
    /// The ISO size (or custom dimensions).
    pub sheet_size: geometry_engine::drawing::SheetSize,
    /// Which way up the paper lies.
    pub orientation: geometry_engine::drawing::SheetOrientation,
    /// The views' scale (ISO 5455: 1.0 is full size, 0.5 is 1:2).
    pub scale: f64,
}

/// What was chosen for a sheet after it was made: its projection method
/// (`drawing.set_projection`), its paper and scale (`drawing.set_sheet`) and
/// its location scheme (`drawing.set_scheme`). The sheet is re-derived under
/// all of them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SheetSwitch {
    /// The latest projection switch, when there is one.
    pub projection: Option<geometry_engine::drawing::ProjectionAngle>,
    /// The latest paper and scale chosen, when there is one.
    pub sheet: Option<PinnedSheet>,
    /// The latest location scheme chosen, unless it was taken away again.
    pub scheme: Option<LocationScheme>,
}

/// The latest parameters recorded by an event of `kind` for each drawing in
/// `events` (keyed by the drawing's `drawing:<uuid>` output), in sequence
/// order.
fn latest_chosen<T: serde::de::DeserializeOwned>(
    events: &[TimelineEvent],
    kind: &str,
) -> HashMap<uuid::Uuid, T> {
    let mut ordered: Vec<&TimelineEvent> = events.iter().collect();
    ordered.sort_by_key(|e| e.sequence_number);
    let mut out = HashMap::new();
    for e in ordered {
        let Operation::Generic {
            command_type,
            parameters,
        } = &e.operation
        else {
            continue;
        };
        if command_type != kind {
            continue;
        }
        let inner = parameters.get("params").unwrap_or(parameters);
        let Ok(chosen) = serde_json::from_value::<T>(inner.clone()) else {
            continue;
        };
        if let Some(id) = parameters
            .get("outputs")
            .and_then(|v| v.as_array())
            .and_then(|a| a.iter().find_map(parse_drawing_ref))
        {
            out.insert(id, chosen);
        }
    }
    out
}

/// Every drawing's [`SheetSwitch`] in `events`: its latest projection switch,
/// its latest chosen paper and its latest location scheme.
pub fn sheet_switches(events: &[TimelineEvent]) -> HashMap<uuid::Uuid, SheetSwitch> {
    let mut out: HashMap<uuid::Uuid, SheetSwitch> = HashMap::new();
    for (id, angle) in projection_switches(events) {
        out.entry(id).or_default().projection = Some(angle);
    }
    for (id, pinned) in latest_chosen::<PinnedSheet>(events, DRAWING_SET_SHEET_KIND) {
        out.entry(id).or_default().sheet = Some(pinned);
    }
    for (id, chosen) in latest_chosen::<ChosenScheme>(events, DRAWING_SET_SCHEME_KIND) {
        out.entry(id).or_default().scheme = chosen.scheme;
    }
    out
}

/// Identity and verbatim error of the first event a replay failed to
/// re-execute. Captured on [`ReplayOutcome`] so callers (e.g. the `.ros`
/// exporter's replay-verification pass) can state WHICH event broke
/// without re-running the replay under a tracing subscriber — the
/// per-event detail otherwise only reaches `tracing::warn!`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayFailure {
    /// The failing event's stable sequence number.
    pub sequence_number: u64,
    /// The failing event's id (`EventId`, stringified UUID).
    pub event_id: String,
    /// The replay error, verbatim (`ReplayError`'s Display output).
    pub error: String,
}

/// Outcome of a [`rebuild_model_from_events`] run.
#[derive(Debug, Clone, Default)]
pub struct ReplayOutcome {
    /// Number of events that successfully re-executed against the model.
    pub events_applied: usize,
    /// Number of events that were skipped (unknown kind, invalid params,
    /// or kernel rejection). See `tracing::warn!` for per-event detail.
    pub events_skipped: usize,
    /// The FIRST skipped event's identity and error. `Some` whenever
    /// `events_skipped > 0` on every replay path that dispatches events
    /// (full replay here, incremental slices in `incremental.rs`) —
    /// each path records the failure in the same arm that increments
    /// `events_skipped`, so the counter and the detail cannot drift.
    pub first_failure: Option<ReplayFailure>,
    /// Final remap from original-recorded entity IDs to current-model
    /// entity IDs. Useful for callers who want to translate event-log
    /// references (e.g. an event's `outputs.created`) into live IDs.
    pub id_remap: HashMap<u64, u64>,
    /// The instanced-assembly documents the replayed events rebuilt.
    /// Callers that own an assembly registry (the api-server's
    /// `InstancedAssemblyManager`) reconcile it from this store after a
    /// rebuild; callers that only care about the B-Rep model may ignore it.
    pub assemblies: AssemblyStore,
}

/// Replay a chronologically ordered slice of events into the given model.
///
/// The model is mutated in place. Callers that want a "from scratch"
/// rebuild should pass a freshly constructed `BRepModel::new()`.
///
/// Returns an aggregate [`ReplayOutcome`]. Per-event failures are logged
/// via `tracing::warn!` (target: `timeline.replay`) and counted as
/// skipped — replay never aborts on a single bad event.
///
/// The recorder currently attached to `model` (if any) is detached for
/// the duration of the replay so that re-executed operations do not
/// double-record into the timeline; it is reattached before this
/// function returns.
pub fn rebuild_model_from_events(model: &mut BRepModel, events: &[TimelineEvent]) -> ReplayOutcome {
    // Detach any attached recorder so replayed operations do not
    // double-record. We reattach unconditionally before returning so the
    // caller's recorder wiring is preserved.
    let saved_recorder = model.attach_recorder(None);

    let mut outcome = ReplayOutcome::default();

    // #64 Parametric-DAG (Slice 2, Decision A1): fold every appended
    // `param.mould` override event into an override map in a pre-pass, then
    // apply the overrides as the log is replayed. A mould is an APPENDED
    // correcting event — the targeted event is never mutated — so every replay
    // path (scrub, undo/redo, live reconcile) honours moulds by construction,
    // and a log with no mould events replays byte-identically to before.
    let overrides = crate::mould::OverrideSet::collect(events);

    for event in events {
        // Metadata events (`param.mould` / `param.name`) were folded in the
        // pre-pass above; they carry no geometry and must not be dispatched as
        // kernel operations. They are counted as applied — the override/binding
        // they carry took effect on the projection.
        // So are the part graph's target events: requirements, no geometry.
        if let Operation::Generic { command_type, .. } = &event.operation {
            if crate::mould::is_param_meta(command_type)
                || crate::part_graph_projection::is_part_graph_kind(command_type)
            {
                outcome.events_applied += 1;
                continue;
            }
        }

        // A deleted feature's step (`param.suppress`) is skipped; the body
        // flows past it. Counted as applied -- the delete took effect.
        if overrides.is_suppressed(event.sequence_number) {
            skip_suppressed(event, &mut outcome.id_remap);
            outcome.events_applied += 1;
            continue;
        }

        // If a mould targets this event's sequence, replay an OVERRIDDEN clone
        // (same id / sequence / lineage, new dimensional value). Otherwise the
        // original event is replayed unchanged (borrowed, no clone).
        let overridden = overrides.overridden_event(event);
        let dispatched = overridden.as_ref().unwrap_or(event);

        match apply_event(
            model,
            &mut outcome.assemblies,
            dispatched,
            &mut outcome.id_remap,
        ) {
            Ok(()) => outcome.events_applied += 1,
            Err(err) => {
                tracing::warn!(
                    target: "timeline.replay",
                    event_id = %event.id,
                    sequence = event.sequence_number,
                    error = %err,
                    "replay step failed; skipping"
                );
                outcome.events_skipped += 1;
                if outcome.first_failure.is_none() {
                    outcome.first_failure = Some(ReplayFailure {
                        sequence_number: event.sequence_number,
                        event_id: event.id.to_string(),
                        error: err.to_string(),
                    });
                }
            }
        }
    }

    // Reattach. If `saved_recorder` was None we still call this so the
    // model ends up in the exact state we found it in.
    let _ = model.attach_recorder(saved_recorder);

    outcome
}

/// Skip a step of a DELETED feature (`param.suppress`, see
/// [`crate::mould::SUPPRESS_COMMAND`]). A step that turned one body into
/// another -- a boolean, a fillet, a shell -- passes its first input body
/// through as its output, so what was built after it carries on from the body
/// as it stood before the deleted feature ("the body flows past it"). A step
/// that created a body from nothing (a primitive) leaves nothing behind:
/// whatever was built on it now fails, and the delete route refuses that.
pub fn skip_suppressed(event: &TimelineEvent, id_remap: &mut HashMap<u64, u64>) {
    let Operation::Generic { parameters, .. } = &event.operation else {
        return;
    };
    let solid = |v: &serde_json::Value| {
        v.as_str()
            .and_then(|s| s.strip_prefix("solid:"))
            .and_then(|n| n.parse::<u64>().ok())
    };
    let first = |key: &str| {
        parameters
            .get(key)
            .and_then(serde_json::Value::as_array)
            .and_then(|a| a.iter().find_map(solid))
    };
    if let (Some(input), Some(output)) = (first("inputs"), first("outputs")) {
        let live = id_remap.get(&input).copied().unwrap_or(input);
        id_remap.insert(output, live);
    }
}

/// Apply a single event to the model (kernel kinds) or the assembly store
/// (`assembly.*` kinds), threading the entity-ID remap.
///
/// Only `Operation::Generic` is dispatched — that is the canonical
/// envelope the kernel's recorder bridge emits. Other `Operation`
/// variants are produced solely by the api-server's DTO layer and have
/// no replay path here.
pub fn apply_event(
    model: &mut BRepModel,
    assemblies: &mut AssemblyStore,
    event: &TimelineEvent,
    id_remap: &mut HashMap<u64, u64>,
) -> Result<(), ReplayError> {
    // Persistent-id lineage (#11 slice 40-G): drive the kernel's root-pid seed
    // from this event's STABLE sequence number, so a replay re-derives identical
    // persistent-ids for the same timeline — even after a parameter edit (mould).
    // The sequence number is stable across replays (events replay in order), so
    // two replays of the same timeline assign the same PIDs, and a moulded event
    // keeps its key (only its parameters change) → references survive.
    model.set_event_key(Some(format!("evt:{}", event.sequence_number)));
    // Document-stable ids (spec 2026-12-11): a step that addresses a face,
    // edge or vertex by an id an earlier step could not re-allocate exactly
    // would bind whatever now carries that number -- refused as dangling.
    if let Some(entity) = reference_into_divergence(model, event) {
        model.set_event_key(None);
        return Err(ReplayError::DanglingReference {
            kind: event_kind(event),
            entity: format!(
                "{entity} (an earlier step allocated different ids on replay than when it was recorded)"
            ),
        });
    }
    // Restore the cursor the op started at, so it allocates exactly the ids
    // it recorded -- also when this history is a subset of what the
    // recording model ran (one branch of several).
    // Only a cursor in this model's numbering is restored or checked: a
    // pinned part's step counts the part's own ids.
    let allocation =
        recorded_allocation(event).filter(|facet| facet.space == model.allocation_space);
    let restored = match &allocation {
        Some(facet) if model.allocation_cursor().at_or_below(&facet.start) => {
            model.raise_allocation_cursor(facet.start);
            true
        }
        _ => false,
    };
    let result = match &event.operation {
        Operation::Generic {
            command_type,
            parameters,
        } => {
            if command_type.starts_with("assembly.") {
                dispatch_assembly(assemblies, command_type, parameters)
            } else {
                dispatch_generic(model, command_type, parameters, id_remap)
            }
        }
        other => Err(ReplayError::UnknownKind(format!(
            "non-Generic operation variant: {:?}",
            std::mem::discriminant(other)
        ))),
    };
    model.set_event_key(None);
    // A clear recorded before document-stable ids: its recording model
    // restarted every counter at zero there, and the steps after it recorded
    // ids from zero. (A stamped clear kept its counters; its facet says so.)
    if result.is_ok() && allocation.is_none() && is_clear_geometry(event) {
        model.restart_allocation_after_legacy_clear();
    }
    if let Some(facet) = allocation {
        // Re-allocated exactly: started at the recorded start and ended at
        // the recorded end. Otherwise its recorded ranges may name other
        // entities in this model (a failed op's orphans moved the live start,
        // or the replay was already past it): noted, so a later raw reference
        // into them is refused rather than bound.
        if result.is_ok() && (!restored || model.allocation_cursor() != facet.end) {
            tracing::warn!(
                target: "timeline.replay",
                sequence = event.sequence_number,
                recorded = ?facet,
                replayed = ?model.allocation_cursor(),
                "replay allocated different ids than the step recorded"
            );
            model.allocation_divergences.push(facet);
        }
        // The next step starts from the recorded end, as it did live.
        if model.allocation_cursor().at_or_below(&facet.end) {
            model.raise_allocation_cursor(facet.end);
        }
    }
    result
}

/// Whether `event` is a recorded `clear_geometry`.
fn is_clear_geometry(event: &TimelineEvent) -> bool {
    matches!(&event.operation, Operation::Generic { command_type, .. } if command_type == "clear_geometry")
}

/// The [`AllocationFacet`] a step recorded, if it carries one (every step
/// recorded since document-stable ids; older steps do not, and replay as
/// they always did).
pub fn recorded_allocation(event: &TimelineEvent) -> Option<AllocationFacet> {
    let Operation::Generic { parameters, .. } = &event.operation else {
        return None;
    };
    let raw = parameters.get("facets")?.get(AllocationFacet::NAME)?;
    serde_json::from_value(raw.clone()).ok()
}

/// The first raw face / edge / vertex reference of `event` that falls in the
/// recorded range of a step this model could not re-allocate exactly.
fn reference_into_divergence(model: &BRepModel, event: &TimelineEvent) -> Option<String> {
    if model.allocation_divergences.is_empty() {
        return None;
    }
    raw_topology_references(event).into_iter().find(|entity| {
        let Some((kind, id)) = entity.split_once(':') else {
            return false;
        };
        let Ok(id) = id.parse::<u32>() else {
            return false;
        };
        model.allocation_divergences.iter().any(|facet| {
            facet
                .start
                .range_to(&facet.end, kind)
                .is_some_and(|range| range.contains(&id))
        })
    })
}

/// The event's kind for a typed replay error.
fn event_kind(event: &TimelineEvent) -> String {
    match &event.operation {
        Operation::Generic { command_type, .. } => command_type.clone(),
        _ => "operation".to_string(),
    }
}

/// Dispatch an `assembly.*` event into the [`AssemblyStore`] (kinematic-
/// assembly campaign, Slice 1, defect c — assemblies are event-sourced).
///
/// The instanced-assembly surface records SELF-CONTAINED payloads: every
/// event carries the assembly UUID plus everything needed to re-execute the
/// mutation (instance UUID, part UUID, full transform), so no id-remap is
/// needed — assembly identifiers are UUIDs, replay-stable by construction.
///
/// Backwards compatibility: legacy `assembly.create` / `assembly.delete`
/// events from the retiring mate-centric surface carried the assembly id
/// only as an `assembly:<uuid>` entity ref; the id falls back to that ref.
/// The other legacy kinds (`assembly.add_component`,
/// `assembly.set_component_transform`, …) recorded snapshots of a surface
/// whose per-component geometry copies cannot be reconstructed from their
/// payloads (no part reference was recorded); they replay as an explicit
/// no-op skip via [`ReplayError::UnknownKind`] exactly as before — old
/// timelines keep replaying, honestly counted.
fn dispatch_assembly(
    assemblies: &mut AssemblyStore,
    kind: &str,
    parameters: &Value,
) -> Result<(), ReplayError> {
    let inner = parameters.get("params").unwrap_or(parameters);

    let param_uuid = |key: &str| -> Option<uuid::Uuid> {
        inner
            .get(key)
            .and_then(|v| v.as_str())
            .and_then(|s| uuid::Uuid::parse_str(s).ok())
    };
    // `assembly:<uuid>` entity ref inside the bridge-wrapped `inputs` /
    // `outputs` lists — the legacy id fallback.
    let ref_uuid = |list: &str| -> Option<uuid::Uuid> {
        parameters.get(list)?.as_array()?.iter().find_map(|v| {
            let (k, id) = v.as_str()?.split_once(':')?;
            if k == "assembly" {
                uuid::Uuid::parse_str(id).ok()
            } else {
                None
            }
        })
    };
    let missing = |what: &str| ReplayError::InvalidParameters {
        kind: kind.to_string(),
        reason: format!("missing/invalid `{what}`"),
    };
    let param_matrix = |key: &str| -> Result<Matrix4, ReplayError> {
        let raw = inner.get(key).cloned().ok_or_else(|| missing(key))?;
        let a: [[f64; 4]; 4] =
            serde_json::from_value(raw).map_err(|e| ReplayError::InvalidParameters {
                kind: kind.to_string(),
                reason: format!("`{key}` is not a 4x4 matrix: {e}"),
            })?;
        let mut m = Matrix4::IDENTITY;
        for (r, row) in a.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                m[(r, c)] = *v;
            }
        }
        Ok(m)
    };

    match kind {
        "assembly.create" => {
            let id = param_uuid("assembly_id")
                .or_else(|| ref_uuid("outputs"))
                .ok_or_else(|| missing("assembly_id"))?;
            let name = inner
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("assembly");
            let mut doc = InstancedAssembly::new(name);
            doc.id = id;
            assemblies.assemblies.insert(id, doc);
            Ok(())
        }
        "assembly.delete" => {
            let id = param_uuid("assembly_id")
                .or_else(|| ref_uuid("inputs"))
                .ok_or_else(|| missing("assembly_id"))?;
            // Removing an id that never replayed (e.g. created before the
            // replayed prefix) is a clean no-op — deletion is idempotent.
            assemblies.assemblies.remove(&id);
            Ok(())
        }
        "assembly.add_instance" => {
            let aid = param_uuid("assembly_id").ok_or_else(|| missing("assembly_id"))?;
            let iid = param_uuid("instance_id").ok_or_else(|| missing("instance_id"))?;
            let part = param_uuid("part_id").ok_or_else(|| missing("part_id"))?;
            let transform = param_matrix("transform")?;
            let name = inner
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let color: Option<[u8; 3]> = inner
                .get("color")
                .filter(|v| !v.is_null())
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let doc = assemblies
                .assemblies
                .get_mut(&aid)
                .ok_or_else(|| missing("assembly_id (unknown assembly)"))?;
            let inserted = doc.add_instance_with_id(
                geometry_engine::assembly::instancing::InstanceId(iid),
                part,
                transform,
                name,
            );
            if !inserted {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!("duplicate instance id {iid}"),
                });
            }
            if let Some(c) = color {
                doc.set_instance_color(
                    geometry_engine::assembly::instancing::InstanceId(iid),
                    Some(c),
                );
            }
            Ok(())
        }
        "assembly.transform_instance" => {
            let aid = param_uuid("assembly_id").ok_or_else(|| missing("assembly_id"))?;
            let iid = param_uuid("instance_id").ok_or_else(|| missing("instance_id"))?;
            let transform = param_matrix("transform")?;
            let doc = assemblies
                .assemblies
                .get_mut(&aid)
                .ok_or_else(|| missing("assembly_id (unknown assembly)"))?;
            if !doc.transform_instance(
                geometry_engine::assembly::instancing::InstanceId(iid),
                transform,
            ) {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!("unknown instance id {iid}"),
                });
            }
            Ok(())
        }
        "assembly.remove_instance" => {
            let aid = param_uuid("assembly_id").ok_or_else(|| missing("assembly_id"))?;
            let iid = param_uuid("instance_id").ok_or_else(|| missing("instance_id"))?;
            let doc = assemblies
                .assemblies
                .get_mut(&aid)
                .ok_or_else(|| missing("assembly_id (unknown assembly)"))?;
            if !doc.remove_instance(geometry_engine::assembly::instancing::InstanceId(iid)) {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!("unknown instance id {iid}"),
                });
            }
            Ok(())
        }
        "assembly.set_instance_color" => {
            let aid = param_uuid("assembly_id").ok_or_else(|| missing("assembly_id"))?;
            let iid = param_uuid("instance_id").ok_or_else(|| missing("instance_id"))?;
            let color: Option<[u8; 3]> = inner
                .get("color")
                .filter(|v| !v.is_null())
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let doc = assemblies
                .assemblies
                .get_mut(&aid)
                .ok_or_else(|| missing("assembly_id (unknown assembly)"))?;
            if !doc.set_instance_color(
                geometry_engine::assembly::instancing::InstanceId(iid),
                color,
            ) {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!("unknown instance id {iid}"),
                });
            }
            Ok(())
        }
        // ── Mate connectors + mates + solve (campaign Slice 2) ─────────
        // Payloads carry the full serde form of the document types, so
        // replay re-inserts EXACTLY what the session stored (ids included).
        "assembly.connector_add" => {
            let aid = param_uuid("assembly_id").ok_or_else(|| missing("assembly_id"))?;
            let connector: geometry_engine::assembly::mates::MateConnector =
                serde_json::from_value(
                    inner
                        .get("connector")
                        .cloned()
                        .ok_or_else(|| missing("connector"))?,
                )
                .map_err(|e| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!("connector payload: {e}"),
                })?;
            let doc = assemblies
                .assemblies
                .get_mut(&aid)
                .ok_or_else(|| missing("assembly_id (unknown assembly)"))?;
            if !doc.add_connector(connector) {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "document refused the connector (duplicate id / unknown instance)"
                        .to_string(),
                });
            }
            Ok(())
        }
        "assembly.connector_remove" => {
            let aid = param_uuid("assembly_id").ok_or_else(|| missing("assembly_id"))?;
            let cid = param_uuid("connector_id").ok_or_else(|| missing("connector_id"))?;
            let doc = assemblies
                .assemblies
                .get_mut(&aid)
                .ok_or_else(|| missing("assembly_id (unknown assembly)"))?;
            if !doc.remove_connector(geometry_engine::assembly::mates::MateConnectorId(cid)) {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!("connector {cid} unknown or still referenced"),
                });
            }
            Ok(())
        }
        "assembly.mate_add" => {
            let aid = param_uuid("assembly_id").ok_or_else(|| missing("assembly_id"))?;
            let mate: geometry_engine::assembly::mates::DocMate =
                serde_json::from_value(inner.get("mate").cloned().ok_or_else(|| missing("mate"))?)
                    .map_err(|e| ReplayError::InvalidParameters {
                        kind: kind.to_string(),
                        reason: format!("mate payload: {e}"),
                    })?;
            let doc = assemblies
                .assemblies
                .get_mut(&aid)
                .ok_or_else(|| missing("assembly_id (unknown assembly)"))?;
            if !doc.add_mate(mate) {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "document refused the mate (validation failed)".to_string(),
                });
            }
            Ok(())
        }
        "assembly.mate_edit" => {
            let aid = param_uuid("assembly_id").ok_or_else(|| missing("assembly_id"))?;
            let mid = param_uuid("mate_id").ok_or_else(|| missing("mate_id"))?;
            let new_kind: geometry_engine::assembly::mates::DocMateKind =
                serde_json::from_value(inner.get("kind").cloned().ok_or_else(|| missing("kind"))?)
                    .map_err(|e| ReplayError::InvalidParameters {
                        kind: kind.to_string(),
                        reason: format!("kind payload: {e}"),
                    })?;
            let doc = assemblies
                .assemblies
                .get_mut(&aid)
                .ok_or_else(|| missing("assembly_id (unknown assembly)"))?;
            if !doc.set_mate_kind(geometry_engine::assembly::mates::DocMateId(mid), new_kind) {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!("mate {mid} unknown"),
                });
            }
            Ok(())
        }
        "assembly.mate_remove" => {
            let aid = param_uuid("assembly_id").ok_or_else(|| missing("assembly_id"))?;
            let mid = param_uuid("mate_id").ok_or_else(|| missing("mate_id"))?;
            let doc = assemblies
                .assemblies
                .get_mut(&aid)
                .ok_or_else(|| missing("assembly_id (unknown assembly)"))?;
            if !doc.remove_mate(geometry_engine::assembly::mates::DocMateId(mid)) {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!("mate {mid} unknown or referenced by a coupling"),
                });
            }
            Ok(())
        }
        // Solve events record their EFFECT (the solved poses) so replay is
        // deterministic and dependency-free — the timeline never re-runs
        // the solver.
        "assembly.solve" => {
            let aid = param_uuid("assembly_id").ok_or_else(|| missing("assembly_id"))?;
            let poses = inner
                .get("poses")
                .and_then(|v| v.as_array())
                .ok_or_else(|| missing("poses"))?;
            let doc = assemblies
                .assemblies
                .get_mut(&aid)
                .ok_or_else(|| missing("assembly_id (unknown assembly)"))?;
            for pose in poses {
                let iid = pose
                    .get("instance_id")
                    .and_then(|v| v.as_str())
                    .and_then(|s| uuid::Uuid::parse_str(s).ok())
                    .ok_or_else(|| missing("poses[].instance_id"))?;
                let raw = pose
                    .get("transform")
                    .cloned()
                    .ok_or_else(|| missing("poses[].transform"))?;
                let a: [[f64; 4]; 4] =
                    serde_json::from_value(raw).map_err(|e| ReplayError::InvalidParameters {
                        kind: kind.to_string(),
                        reason: format!("poses[].transform: {e}"),
                    })?;
                let mut m = Matrix4::IDENTITY;
                for (r, row) in a.iter().enumerate() {
                    for (c, v) in row.iter().enumerate() {
                        m[(r, c)] = *v;
                    }
                }
                if !doc
                    .transform_instance(geometry_engine::assembly::instancing::InstanceId(iid), m)
                {
                    return Err(ReplayError::InvalidParameters {
                        kind: kind.to_string(),
                        reason: format!("unknown instance id {iid}"),
                    });
                }
            }
            Ok(())
        }
        // Legacy mate-centric surface kinds — no rebuildable payload (see
        // the function doc). Honest skip, never a silent wrong answer. These are
        // dotted `assembly.*` kinds, so `fallback_error` classifies them as the
        // non-geometry `NonGeometryStale` (#31) — a legacy assembly snapshot does
        // not taint the geometry soundness of a rebuild certificate either.
        unknown => Err(fallback_error(unknown)),
    }
}

/// Dispatch on the kernel-side `kind` string emitted by the recorder
/// bridge. Each arm reads the recorded `params` payload and reconstructs
/// the original kernel call.
fn dispatch_generic(
    model: &mut BRepModel,
    kind: &str,
    parameters: &Value,
    id_remap: &mut HashMap<u64, u64>,
) -> Result<(), ReplayError> {
    // The recorder bridge wraps the original payload as
    // `{ "params": <inner>, "inputs": [...], "outputs": [...] }`. The
    // `outputs` list pairs positionally with the new IDs the kernel
    // returns so we can populate the remap.
    let inner = parameters.get("params").unwrap_or(parameters);
    let recorded_outputs: Vec<u64> = parameters
        .get("outputs")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(parse_any_entity_ref).collect())
        .unwrap_or_default();

    // Translate a recorded ID into the live-model ID, falling back to
    // the original ID when no remap entry exists (first-reference case
    // where the recorder didn't observe the producer).
    let remap_id = |id: u64, remap: &HashMap<u64, u64>| -> u64 { *remap.get(&id).unwrap_or(&id) };

    if let Some(why) = inner
        .get(crate::mould::REFUSED_EDIT_KEY)
        .and_then(Value::as_str)
    {
        return Err(ReplayError::InvalidParameters {
            kind: kind.to_string(),
            reason: why.to_string(),
        });
    }

    match kind {
        // ----------------------------------------------------------------
        // 2D primitives — recorded as `TimelineOperation::Create2D` (an
        // externally-tagged enum) with parameters in a HashMap<String,f64>.
        // ----------------------------------------------------------------
        "create_point_2d" => {
            let params = extract_create_params(inner, "Create2D")?;
            let x = num_field(params, "x", kind)?;
            let y = num_field(params, "y", kind)?;
            let mut builder = TopologyBuilder::new(model);
            let id = builder
                .create_point_2d(x, y)
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(geometry_id_to_u64(id), &recorded_outputs, id_remap);
            Ok(())
        }
        "create_line_2d" => {
            let params = extract_create_params(inner, "Create2D")?;
            let sx = num_field(params, "start_x", kind)?;
            let sy = num_field(params, "start_y", kind)?;
            let ex = num_field(params, "end_x", kind)?;
            let ey = num_field(params, "end_y", kind)?;
            let mut builder = TopologyBuilder::new(model);
            let id = builder
                .create_line_2d(Point3::new(sx, sy, 0.0), Point3::new(ex, ey, 0.0))
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(geometry_id_to_u64(id), &recorded_outputs, id_remap);
            Ok(())
        }
        "create_circle_2d" => {
            let params = extract_create_params(inner, "Create2D")?;
            let cx = num_field(params, "center_x", kind)?;
            let cy = num_field(params, "center_y", kind)?;
            let r = num_field(params, "radius", kind)?;
            let mut builder = TopologyBuilder::new(model);
            let id = builder
                .create_circle_2d(Point3::new(cx, cy, 0.0), r)
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(geometry_id_to_u64(id), &recorded_outputs, id_remap);
            Ok(())
        }
        "create_rectangle_2d" => {
            let params = extract_create_params(inner, "Create2D")?;
            let cx = num_field(params, "corner_x", kind)?;
            let cy = num_field(params, "corner_y", kind)?;
            let w = num_field(params, "width", kind)?;
            let h = num_field(params, "height", kind)?;
            let mut builder = TopologyBuilder::new(model);
            let id = builder
                .create_rectangle_2d(Point3::new(cx, cy, 0.0), w, h)
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(geometry_id_to_u64(id), &recorded_outputs, id_remap);
            Ok(())
        }

        // ----------------------------------------------------------------
        // 3D primitives — recorded as `TimelineOperation::Create3D`.
        // ----------------------------------------------------------------
        "create_box_3d" => {
            let params = extract_create_params(inner, "Create3D")?;
            let w = num_field(params, "width", kind)?;
            let h = num_field(params, "height", kind)?;
            let d = num_field(params, "depth", kind)?;
            let mut builder = TopologyBuilder::new(model);
            let id = builder
                .create_box_3d(w, h, d)
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(geometry_id_to_u64(id), &recorded_outputs, id_remap);
            Ok(())
        }
        "create_sphere_3d" => {
            let params = extract_create_params(inner, "Create3D")?;
            let cx = num_field(params, "center_x", kind)?;
            let cy = num_field(params, "center_y", kind)?;
            let cz = num_field(params, "center_z", kind)?;
            let r = num_field(params, "radius", kind)?;
            let mut builder = TopologyBuilder::new(model);
            let id = builder
                .create_sphere_3d(Point3::new(cx, cy, cz), r)
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(geometry_id_to_u64(id), &recorded_outputs, id_remap);
            Ok(())
        }
        "create_cylinder_3d" => {
            let params = extract_create_params(inner, "Create3D")?;
            let bx = num_field(params, "base_x", kind)?;
            let by = num_field(params, "base_y", kind)?;
            let bz = num_field(params, "base_z", kind)?;
            let ax = num_field(params, "axis_x", kind)?;
            let ay = num_field(params, "axis_y", kind)?;
            let az = num_field(params, "axis_z", kind)?;
            let r = num_field(params, "radius", kind)?;
            let h = num_field(params, "height", kind)?;
            let mut builder = TopologyBuilder::new(model);
            let id = builder
                .create_cylinder_3d(Point3::new(bx, by, bz), Vector3::new(ax, ay, az), r, h)
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(geometry_id_to_u64(id), &recorded_outputs, id_remap);
            Ok(())
        }
        "create_cone_3d" => {
            let params = extract_create_params(inner, "Create3D")?;
            let bx = num_field(params, "base_x", kind)?;
            let by = num_field(params, "base_y", kind)?;
            let bz = num_field(params, "base_z", kind)?;
            let ax = num_field(params, "axis_x", kind)?;
            let ay = num_field(params, "axis_y", kind)?;
            let az = num_field(params, "axis_z", kind)?;
            let br = num_field(params, "base_radius", kind)?;
            let tr = num_field(params, "top_radius", kind)?;
            let h = num_field(params, "height", kind)?;
            let mut builder = TopologyBuilder::new(model);
            let id = builder
                .create_cone_3d(Point3::new(bx, by, bz), Vector3::new(ax, ay, az), br, tr, h)
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(geometry_id_to_u64(id), &recorded_outputs, id_remap);
            Ok(())
        }
        // `POST /api/geometry` (`shape_type: "torus"`) and the WS create
        // record the torus through `record_and_push`; the axis is recorded
        // already normalised, so the replayed torus is the live one.
        "create_torus_3d" => {
            let params = extract_create_params(inner, "Create3D")?;
            let cx = num_field(params, "center_x", kind)?;
            let cy = num_field(params, "center_y", kind)?;
            let cz = num_field(params, "center_z", kind)?;
            let ax = num_field(params, "axis_x", kind)?;
            let ay = num_field(params, "axis_y", kind)?;
            let az = num_field(params, "axis_z", kind)?;
            let major = num_field(params, "major_radius", kind)?;
            let minor = num_field(params, "minor_radius", kind)?;
            let mut builder = TopologyBuilder::new(model);
            let id = builder
                .create_torus_3d(
                    Point3::new(cx, cy, cz),
                    Vector3::new(ax, ay, az),
                    major,
                    minor,
                )
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(geometry_id_to_u64(id), &recorded_outputs, id_remap);
            Ok(())
        }
        "create_plane_3d" => {
            let params = extract_create_params(inner, "Create3D")?;
            let ox = num_field(params, "origin_x", kind)?;
            let oy = num_field(params, "origin_y", kind)?;
            let oz = num_field(params, "origin_z", kind)?;
            let nx = num_field(params, "normal_x", kind)?;
            let ny = num_field(params, "normal_y", kind)?;
            let nz = num_field(params, "normal_z", kind)?;
            let w = num_field(params, "width", kind)?;
            let h = num_field(params, "height", kind)?;
            let t = num_field(params, "thickness", kind)?;
            // The kernel re-orthogonalizes whatever u_dir we hand it; pick
            // any axis not parallel to the normal.
            let normal = Vector3::new(nx, ny, nz);
            let candidate = if normal.x.abs() < 0.9 {
                Vector3::X
            } else {
                Vector3::Y
            };
            let mut builder = TopologyBuilder::new(model);
            let id = builder
                .plane_primitive(Point3::new(ox, oy, oz), normal, candidate, w, h, t)
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(id as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        // ----------------------------------------------------------------
        // Operations
        // ----------------------------------------------------------------
        "extrude_face" => {
            let face_raw = num_field(inner, "face_id", kind)? as u64;
            let mapped = remap_id(face_raw, id_remap) as FaceId;
            let distance = num_field(inner, "distance", kind)?;
            let dir = vec3_field(inner, "direction").unwrap_or(Vector3::Z);
            let cap_ends = inner
                .get("cap_ends")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let draft_angle = inner
                .get("draft_angle")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let twist_angle = inner
                .get("twist_angle")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let end_scale = inner
                .get("end_scale")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0);

            let options = ExtrudeOptions {
                direction: dir,
                distance,
                cap_ends,
                draft_angle,
                twist_angle,
                end_scale,
                // Recorded before 2026-12-30: walls on the face's own rim,
                // whatever they ran into.
                stitch_only: inner.get("construction").is_none(),
                ..ExtrudeOptions::default()
            };
            let new_solid =
                extrude_face(model, mapped, options).map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        "sketch_extrude" => {
            // Self-contained sketch extrusion: frame + per-loop
            // payloads. Replays through the SAME kernel helper the
            // live api-server bridges use (extrude_profile_regions),
            // so replay cannot drift from live behaviour.
            //
            // Loop payload schema (SKETCH-DCM #45 Slice 5): a plain
            // vertex array `[[u, v], ...]` is a materialised polygon
            // (the legacy shape — every pre-slice event replays
            // unchanged), while `{"edges": [...]}` carries typed
            // analytic `ProfileEdge`s so replayed bores stay TRUE
            // cylinders, byte-equivalent to the live build.
            let parsed = (|| -> Option<_> {
                let (origin, u_axis, v_axis) = sketch_frame_from_json(inner)?;
                let distance = inner.get("distance")?.as_f64()?;
                let direction = inner.get("direction").and_then(json_vec3);
                let regions = profile_regions_from_json(inner.get("regions")?)?;
                Some((origin, u_axis, v_axis, regions, distance, direction))
            })();
            match parsed {
                Some((origin, u_axis, v_axis, regions, distance, direction)) => {
                    geometry_engine::operations::extrude::extrude_profile_regions(
                        model,
                        origin,
                        u_axis,
                        v_axis,
                        &regions,
                        distance,
                        direction,
                        geometry_engine::math::Tolerance::default(),
                    )
                    .map(|_| ())
                    .map_err(|e| kernel_err(kind, &e))
                }
                None => Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing/malformed sketch_extrude payload".to_string(),
                }),
            }
        }

        "sketch_revolve" => {
            // Self-contained sketch revolution (SKETCH-DCM #45
            // follow-ups B, item 5): frame + per-loop payloads + the
            // IN-PLANE axis. Same loop payload schema as
            // `sketch_extrude` (legacy polygon arrays and typed
            // `{"edges": [...]}` both accepted); replays through the
            // SAME kernel entry the live csketch route uses
            // (`revolve_profile_regions`) — no live/replay drift.
            let vec2 = |key: &str| -> Option<[f64; 2]> {
                let a = inner.get(key)?.as_array()?;
                Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?])
            };
            let parsed = (|| -> Option<_> {
                let (origin, u_axis, v_axis) = sketch_frame_from_json(inner)?;
                let axis_origin = vec2("axis_origin")?;
                let axis_direction = vec2("axis_direction")?;
                let angle = inner.get("angle")?.as_f64()?;
                let segments = inner.get("segments").and_then(|v| v.as_u64()).unwrap_or(48) as u32;
                let regions = profile_regions_from_json(inner.get("regions")?)?;
                Some((
                    origin,
                    u_axis,
                    v_axis,
                    regions,
                    axis_origin,
                    axis_direction,
                    angle,
                    segments,
                ))
            })();
            match parsed {
                Some((
                    origin,
                    u_axis,
                    v_axis,
                    regions,
                    axis_origin,
                    axis_direction,
                    angle,
                    segments,
                )) => geometry_engine::operations::revolve::revolve_profile_regions(
                    model,
                    origin,
                    u_axis,
                    v_axis,
                    &regions,
                    axis_origin,
                    axis_direction,
                    angle,
                    segments,
                    geometry_engine::math::Tolerance::default(),
                )
                .map(|_| ())
                .map_err(|e| kernel_err(kind, &e)),
                None => Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing/malformed sketch_revolve payload".to_string(),
                }),
            }
        }

        // `POST /api/geometry/extrude`: the polygon itself, recorded by the
        // handler in place of the kernel's `extrude_face` on the transient
        // profile face. Rebuilt through the same kernel entry the handler
        // calls. (Events that route recorded before it did are `extrude_face`
        // on that transient face, which no replay can resolve.)
        "extrude_polygon" => {
            let profile: Vec<Point3> = inner
                .get("profile")
                .cloned()
                .and_then(|v| serde_json::from_value::<Vec<[f64; 3]>>(v).ok())
                .map(|pts| pts.iter().map(|p| Point3::new(p[0], p[1], p[2])).collect())
                .ok_or_else(|| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing/malformed `profile` [[x, y, z], ...]".to_string(),
                })?;
            let direction =
                vec3_field(inner, "direction").ok_or_else(|| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing or malformed `direction` [x, y, z]".to_string(),
                })?;
            let distance = num_field(inner, "distance", kind)?;
            let options = ExtrudeOptions {
                direction,
                distance,
                ..ExtrudeOptions::default()
            };
            let new_solid = geometry_engine::operations::extrude::extrude_polygon(
                model,
                &profile,
                options,
                geometry_engine::math::Tolerance::default(),
            )
            .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        // `POST /api/geometry/nurbs_loft`: the loft consumes no model entity,
        // so its recorded section rings ARE the recipe. A loft recorded before
        // the rings were (`section_points` absent) cannot be rebuilt and is
        // refused naming the field — never re-skinned through guessed rings.
        "nurbs_loft" => {
            let rings =
                inner
                    .get("section_points")
                    .ok_or_else(|| ReplayError::InvalidParameters {
                        kind: kind.to_string(),
                        reason: concat!(
                            "missing `section_points`: this loft was recorded before its ",
                            "section rings were, so it cannot be rebuilt"
                        )
                        .to_string(),
                    })?;
            let sections: Vec<Vec<Point3>> =
                serde_json::from_value::<Vec<Vec<[f64; 3]>>>(rings.clone())
                    .map_err(|e| ReplayError::InvalidParameters {
                        kind: kind.to_string(),
                        reason: format!("malformed `section_points`: {e}"),
                    })?
                    .iter()
                    .map(|ring| ring.iter().map(|p| Point3::new(p[0], p[1], p[2])).collect())
                    .collect();
            let degree = |key: &str| -> Result<usize, ReplayError> {
                inner
                    .get(key)
                    .and_then(|v| v.as_u64())
                    .map(|d| d as usize)
                    .ok_or_else(|| ReplayError::InvalidParameters {
                        kind: kind.to_string(),
                        reason: format!("missing or non-integer `{key}`"),
                    })
            };
            let options = geometry_engine::operations::nurbs_loft::NurbsLoftOptions {
                degree_u: degree("degree_u")?,
                degree_v: degree("degree_v")?,
                ..Default::default()
            };
            let new_solid =
                geometry_engine::operations::nurbs_loft::nurbs_loft(model, sections, options)
                    .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        // `POST /api/geometry/height_field`: made of nothing in the model, so
        // the recorded parameters are the whole recipe.
        "height_field" => {
            use geometry_engine::operations::height_field::{height_field_solid, HeightField};
            let bad = |reason: String| ReplayError::InvalidParameters {
                kind: kind.to_string(),
                reason,
            };
            let value = |key: &str| {
                inner
                    .get(key)
                    .cloned()
                    .ok_or_else(|| bad(format!("missing `{key}`")))
            };
            let triple = |key: &str| -> Result<[f64; 3], ReplayError> {
                serde_json::from_value(value(key)?)
                    .map_err(|e| bad(format!("malformed `{key}`: {e}")))
            };
            let numbers = |key: &str| -> Result<Vec<f64>, ReplayError> {
                serde_json::from_value(value(key)?)
                    .map_err(|e| bad(format!("malformed `{key}`: {e}")))
            };
            let (o, x, y) = (triple("origin")?, triple("x_axis")?, triple("y_axis")?);
            let field = HeightField {
                origin: Point3::new(o[0], o[1], o[2]),
                x_axis: Vector3::new(x[0], x[1], x[2]),
                y_axis: Vector3::new(y[0], y[1], y[2]),
                size: serde_json::from_value(value("size")?)
                    .map_err(|e| bad(format!("malformed `size`: {e}")))?,
                knots_u: numbers("knots_u")?,
                knots_v: numbers("knots_v")?,
                heights: serde_json::from_value(value("heights")?)
                    .map_err(|e| bad(format!("malformed `heights`: {e}")))?,
            };
            let new_solid = height_field_solid(model, &field, &Default::default())
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        // `POST /api/geometry/scaled_loft` and `.../path_sweep`: each made of
        // nothing in the model, and recorded as the request it was.
        "scaled_loft" => {
            let loft = from_whole(kind, inner)?;
            let new_solid = geometry_engine::operations::scaled_loft::scaled_loft(
                model,
                &loft,
                &Default::default(),
            )
            .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }
        "path_sweep" => {
            let sweep = from_whole(kind, inner)?;
            let made = geometry_engine::operations::path_sweep::path_sweep(
                model,
                &sweep,
                &Default::default(),
            )
            .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(made.solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        // `POST /api/geometry/shell` (and the AI executor's shell): hollow a
        // solid, opening `faces_to_remove`. The recorded list is the opening
        // AFTER the kernel's coplanar expansion, which re-expands to itself.
        // Faces are resolved by their raw recorded id (faces never enter the
        // remap), exact on a full replay; a subset replay refuses this event
        // through `raw_topology_references` instead. `intersection_handling`
        // absent (recorded before the field was) is `Trim`: every production
        // caller of `offset_solid` has always passed `Trim`.
        "offset_solid" => {
            use geometry_engine::operations::offset::{
                offset_solid, IntersectionHandling, OffsetOptions, OffsetType,
            };
            let solid_raw = num_field(inner, "solid_id", kind)? as u64;
            let solid = remap_id(solid_raw, id_remap) as SolidId;
            let thickness = num_field(inner, "thickness", kind)?;
            let max_deviation = num_field(inner, "max_deviation", kind)?;
            let faces: Vec<FaceId> = inner
                .get("faces_to_remove")
                .and_then(|v| v.as_array())
                .ok_or_else(|| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing `faces_to_remove`".to_string(),
                })?
                .iter()
                .map(|v| {
                    v.as_u64()
                        .map(|id| remap_id(id, id_remap) as FaceId)
                        .ok_or_else(|| ReplayError::InvalidParameters {
                            kind: kind.to_string(),
                            reason: format!("`faces_to_remove` entry {v} is not a face id"),
                        })
                })
                .collect::<Result<_, _>>()?;
            let intersection_handling = match inner.get("intersection_handling").map(|v| v.as_str())
            {
                None => IntersectionHandling::Trim,
                Some(Some("Trim")) => IntersectionHandling::Trim,
                Some(Some("Keep")) => IntersectionHandling::Keep,
                Some(Some("Fail")) => IntersectionHandling::Fail,
                Some(other) => {
                    return Err(ReplayError::InvalidParameters {
                        kind: kind.to_string(),
                        reason: format!("unknown `intersection_handling` {other:?}"),
                    });
                }
            };
            let options = OffsetOptions {
                offset_type: OffsetType::Distance(thickness),
                intersection_handling,
                max_deviation,
                ..OffsetOptions::default()
            };
            let new_solid = offset_solid(model, solid, thickness, faces, options)
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        // ----------------------------------------------------------------
        // Datums (`/api/datums*`). Datums live in the model, and anchors and
        // derived datums read them, so each event re-runs its mediator. The
        // store hands out ids in creation order, so a faithful replay
        // re-issues the recorded id; a different id means the replayed
        // history is not the recorded one and is refused, never renumbered.
        // ----------------------------------------------------------------
        "datum_create" => {
            use geometry_engine::primitives::datum::AxisDirection;
            let recorded_id = datum_id_field(inner, "datum_id", kind)?;
            let name = str_field(inner, "name", kind)?.to_string();
            let created = match str_field(inner, "kind", kind)? {
                "plane" => {
                    let rows = rows4_field(inner, "transform", kind)?;
                    model.create_datum_plane(name, Matrix4::from_rows_array(rows))
                }
                "axis" => {
                    let origin = vec3_field(inner, "origin").ok_or_else(|| {
                        ReplayError::InvalidParameters {
                            kind: kind.to_string(),
                            reason: "missing or malformed `origin` [x, y, z]".to_string(),
                        }
                    })?;
                    let direction = match str_field(inner, "direction", kind)? {
                        "x" => AxisDirection::X,
                        "y" => AxisDirection::Y,
                        "z" => AxisDirection::Z,
                        other => {
                            return Err(ReplayError::InvalidParameters {
                                kind: kind.to_string(),
                                reason: format!(
                                    "axis direction `{other}` carries no recorded vector"
                                ),
                            });
                        }
                    };
                    model.create_datum_axis(
                        name,
                        Point3::new(origin.x, origin.y, origin.z),
                        direction,
                    )
                }
                "point" => {
                    let p = vec3_field(inner, "position").ok_or_else(|| {
                        ReplayError::InvalidParameters {
                            kind: kind.to_string(),
                            reason: "missing or malformed `position` [x, y, z]".to_string(),
                        }
                    })?;
                    model.create_datum_point(name, Point3::new(p.x, p.y, p.z))
                }
                other => {
                    return Err(ReplayError::InvalidParameters {
                        kind: kind.to_string(),
                        reason: format!("unknown datum kind `{other}`"),
                    });
                }
            }
            .map_err(|e| kernel_err(kind, &e))?;
            same_datum_id(kind, recorded_id, created)
        }
        // A derived datum re-evaluates its recorded recipe against the
        // rebuilt model (the recipe, not the baked frame, is the durable
        // fact). Its vertex/edge/face references are raw recorded ids — see
        // `raw_topology_references`.
        "datum_create_derived" => {
            let recorded_id = datum_id_field(inner, "datum_id", kind)?;
            let name = str_field(inner, "name", kind)?.to_string();
            let source: geometry_engine::primitives::datum::DatumSource = inner
                .get("source")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .ok_or_else(|| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing or malformed `source` recipe".to_string(),
                })?;
            let created = model
                .create_derived_datum(name, source)
                .map_err(|e| kernel_err(kind, &e))?;
            same_datum_id(kind, recorded_id, created)
        }
        "datum_rename" => {
            let id = datum_id_field(inner, "datum_id", kind)?;
            let name = str_field(inner, "name", kind)?.to_string();
            model
                .rename_datum(id, name)
                .map(|_| ())
                .map_err(|e| kernel_err(kind, &e))
        }
        "datum_set_transform" => {
            let id = datum_id_field(inner, "datum_id", kind)?;
            let rows = rows4_field(inner, "transform", kind)?;
            model
                .set_datum_transform(id, Matrix4::from_rows_array(rows))
                .map(|_| ())
                .map_err(|e| kernel_err(kind, &e))
        }
        "datum_set_visibility" => {
            let id = datum_id_field(inner, "datum_id", kind)?;
            let visible = inner
                .get("visible")
                .and_then(|v| v.as_bool())
                .ok_or_else(|| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing or non-boolean `visible`".to_string(),
                })?;
            model
                .set_datum_visibility(id, visible)
                .map(|_| ())
                .ok_or_else(|| ReplayError::DanglingReference {
                    kind: kind.to_string(),
                    entity: format!("datum:{id}"),
                })
        }
        "datum_delete" => {
            let id = datum_id_field(inner, "datum_id", kind)?;
            model
                .delete_datum(id)
                .map(|_| ())
                .map_err(|e| kernel_err(kind, &e))
        }

        // GD&T edits (`/api/agent/parts/{id}/datums*`, `/fcf*`,
        // `/size-tolerance`): datum features and tolerance annotations live
        // on the model, so each event re-runs the mediator that recorded it —
        // validation included — against the part as it stands at this point
        // of the history. The part is the recorded solid followed through the
        // replay's remap; the feature is named by persistent id.
        "gdt_datum_designate"
        | "gdt_datum_update"
        | "gdt_datum_delete"
        | "gdt_annotation_create"
        | "gdt_annotation_update"
        | "gdt_annotation_delete" => {
            let solid_raw = num_field(inner, "solid_id", kind)? as u64;
            let solid = remap_id(solid_raw, id_remap) as SolidId;
            replay_gdt(model, kind, inner, solid)
        }

        // `POST /api/agent/parts/{id}/reanchor`: the geometry move is the
        // `transform_solid` event `anchor_solid` recorded just before this
        // one, so this arm restores ONLY the anchor (datum + applied local
        // frame) — re-running `reanchor_solid` would move the solid twice. An
        // event recorded before `local_transform` was is refused naming it:
        // the preserved local frame it relied on is not recoverable.
        "solid_reanchor" => {
            let solid_raw = num_field(inner, "solid_id", kind)? as u64;
            let solid = remap_id(solid_raw, id_remap) as SolidId;
            let datum = datum_id_field(inner, "new_datum_id", kind)?;
            if inner.get("local_transform").is_none() {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: concat!(
                        "missing `local_transform`: this re-anchor was recorded before ",
                        "the applied local frame was, so the anchor cannot be restored"
                    )
                    .to_string(),
                });
            }
            let rows = rows4_field(inner, "local_transform", kind)?;
            if model.datums.get(datum).is_none() {
                return Err(ReplayError::DanglingReference {
                    kind: kind.to_string(),
                    entity: format!("datum:{datum}"),
                });
            }
            model
                .set_solid_anchor(solid, datum, Matrix4::from_rows_array(rows))
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        "boolean_union" | "boolean_intersection" | "boolean_difference" => {
            let op = match kind {
                "boolean_union" => BooleanOp::Union,
                "boolean_intersection" => BooleanOp::Intersection,
                "boolean_difference" => BooleanOp::Difference,
                _ => unreachable!(),
            };
            let a_raw = num_field(inner, "solid_a", kind)? as u64;
            let b_raw = num_field(inner, "solid_b", kind)? as u64;
            let a = remap_id(a_raw, id_remap) as SolidId;
            let b = remap_id(b_raw, id_remap) as SolidId;
            let new_solid = boolean_operation(model, a, b, op, BooleanOptions::default())
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        "boolean_union_all" | "boolean_difference_all" => {
            use geometry_engine::operations::boolean_general::{difference_all, union_all};
            // Many solids in one call, by the boolean that recorded it; a
            // difference names its target apart from the solids it cuts away.
            let solids = inner
                .get("solids")
                .and_then(|v| v.as_array())
                .and_then(|ids| ids.iter().map(Value::as_u64).collect::<Option<Vec<u64>>>())
                .ok_or_else(|| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing or non-integer field `solids`".to_string(),
                })?;
            let solids: Vec<SolidId> = solids
                .into_iter()
                .map(|s| remap_id(s, id_remap) as SolidId)
                .collect();
            let new_solid = if kind == "boolean_union_all" {
                union_all(model, &solids, BooleanOptions::default())
            } else {
                let target = num_field(inner, "target", kind)? as u64;
                let target = remap_id(target, id_remap) as SolidId;
                difference_all(model, target, &solids, BooleanOptions::default())
            }
            .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        "fillet_edges" => {
            // Recorded as inputs[0] = solid_id, inputs[1..] = edge ids
            // (see fillet.rs:187-188).
            let inputs = parameters
                .get("inputs")
                .and_then(|v| v.as_array())
                .ok_or_else(|| missing_inputs(kind))?;
            if inputs.is_empty() {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "empty inputs[]".to_string(),
                });
            }
            let solid_raw = parse_entity_ref(&inputs[0], "solid").ok_or_else(|| {
                ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "inputs[0] expected `solid:<id>`".to_string(),
                }
            })?;
            let recorded_ids: Vec<EdgeId> = inputs
                .iter()
                .skip(1)
                .filter_map(|v| parse_entity_ref(v, "edge"))
                .map(|id| id as EdgeId)
                .collect();
            let edge_ids: Vec<EdgeId> = recorded_ids
                .iter()
                .map(|&id| remap_id(u64::from(id), id_remap) as EdgeId)
                .collect();
            let solid = remap_id(solid_raw, id_remap) as SolidId;
            // #64 Slice 5 (Decision d) + #27 edge-PID close-out: bind each
            // referenced edge to a live entity by its DURABLE persistent-id (the
            // Kripac name recorded at authoring time), preferring it over the
            // transient remap. Primitive + boolean edges now carry PIDs, so a
            // blend on such an edge FOLLOWS it by PID across a mould, and a
            // topology-changing mould that renumbered/consumed the named edge is
            // caught as a typed DanglingReference (its PID no longer resolves)
            // instead of filleting a wrong edge silently. Edges without a
            // recorded PID fall back to the transient-remap liveness check.
            let recorded_pids = parse_recorded_edge_pids(inner);
            let edge_ids = bind_blend_edges(model, kind, &edge_ids, &recorded_pids)?;
            // The APPLIED radius, `fillet_type` first (#14).
            //
            // `fillet_type` is the profile the kernel actually executes:
            // `validate_fillet_inputs` and the blend surgery both read the
            // radius out of it, and `options.radius` is a secondary field
            // that uniform-constant callers (`/api/geometry/fillet`, the MCP
            // surface) leave at the `FilletOptions::default()` value of 5.0.
            // Recorders older than 155cdff8 wrote that untouched field into
            // `"radius"`, so EVERY such event on disk states two different
            // radii — and the scalar is the wrong one. Reading it rebuilt a
            // 5.0 blend: infeasible on the measured flange/lap-joint parts
            // (`Invalid radius: 5` → the whole document quarantined), and on
            // a part where 5.0 happened to fit it would have silently
            // rebuilt a WRONG-SIZED blend.
            //
            // Preferring `fillet_type` heals those events without guessing:
            // the field has carried `format!("{:?}", options.fillet_type)`
            // continuously since the fillet record block was introduced, so
            // no on-disk event has the lying scalar WITHOUT the honest
            // profile beside it. Where both are present and honest (recorder
            // ≥ 155cdff8) they name the same number, so this is a no-op.
            //
            // The `radius` scalar remains the fallback for events recorded
            // without a `fillet_type`.
            // Re-run the SAME call: the recorded propagation (a `Debug`
            // string — `None` / `Tangent` / `Smooth` / `All`) and the
            // recorded round-what-it-can mode. Replaying with the default
            // `Tangent` widened an API call recorded with `None` onto
            // tangent neighbours the original never touched, so the replay
            // was refused and an undo silently dropped the fillet. An event
            // recorded before these keys existed keeps the old defaults.
            let propagation =
                parse_fillet_propagation(inner).ok_or_else(|| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!(
                        "unknown propagation {:?}",
                        inner.get("propagation").cloned().unwrap_or(Value::Null)
                    ),
                })?;
            let graceful_corner_skip = inner
                .get("graceful_corner_skip")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let fillet_type = recorded_fillet_type(kind, inner, &recorded_ids, &edge_ids)?;
            // Radii given per edge name every edge built, so none is added.
            let propagation = match fillet_type {
                FilletType::PerEdgeConstant(_) | FilletType::PerEdgeProfile(_) => {
                    PropagationMode::None
                }
                _ => propagation,
            };
            // The shape chosen where convex and concave edges meet. An event
            // from before there was a choice was refused (or skipped the edges)
            // at such a corner, and still is.
            let mixed_corner = match inner.get("mixed_corner") {
                None | Some(Value::Null) => MixedCornerShape::Refuse,
                Some(v) => v
                    .as_str()
                    .and_then(MixedCornerShape::from_name)
                    .ok_or_else(|| ReplayError::InvalidParameters {
                        kind: kind.to_string(),
                        reason: format!("unknown mixed_corner {v}"),
                    })?,
            };
            // Given by its reach along the faces, it is that again: the radii
            // beside it are what it came to on the part as it was.
            let reach = inner.get("reach").and_then(Value::as_f64);
            let options = FilletOptions {
                fillet_type,
                propagation,
                graceful_corner_skip,
                mixed_corner,
                section: recorded_section(kind, inner)?,
                reach,
                bridge: recorded_bridge(kind, inner)?,
                setback: inner.get("setback").and_then(Value::as_f64),
                ride_rims: inner
                    .get("ride_rims")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                holds_freeform: recorded_holds_freeform(inner),
                ..FilletOptions::default()
            };
            // An event recorded before fillets reported what they built (no
            // `skipped_edges` key) lists every REQUESTED edge as an input, and
            // the kernel of that day dropped the unbuildable ones silently.
            // Today an explicit list with such an edge is refused, naming it;
            // for those old events only, the replay rebuilds what the original
            // call built — the same list minus exactly the edges the kernel
            // names — so a document recorded then still opens as it was. An edge
            // that kernel had no room for is left out first: today's may have
            // learned to build it.
            let legacy_unreported = inner.get("skipped_edges").is_none();
            let (mut edge_ids, mut options) = (edge_ids, options);
            if legacy_unreported {
                let had_room: Vec<EdgeId> = edge_ids
                    .iter()
                    .copied()
                    .filter(|&e| legacy_fillet_had_room(model, e, &options.fillet_type))
                    .collect();
                let had_room = if graceful_corner_skip {
                    legacy_fillet_had_ends(model, had_room)
                } else {
                    had_room
                };
                // With none left the call failed, and was not recorded.
                if !had_room.is_empty() && had_room.len() < edge_ids.len() {
                    keep_radii_of(&mut options.fillet_type, &had_room);
                    edge_ids = had_room;
                }
            }
            match fillet_edges(model, solid, edge_ids.clone(), options.clone()) {
                Ok(_) => {}
                Err(OperationError::BlendFailed(failure)) if legacy_unreported => {
                    let BlendFailure::EdgesNotBuildable { edges: unbuilt } = failure.as_ref()
                    else {
                        return Err(kernel_err(kind, &OperationError::BlendFailed(failure)));
                    };
                    let rest: Vec<EdgeId> = edge_ids
                        .iter()
                        .copied()
                        .filter(|e| !unbuilt.iter().any(|s| s.edge == *e))
                        .collect();
                    if rest.is_empty() {
                        return Err(kernel_err(kind, &OperationError::BlendFailed(failure)));
                    }
                    keep_radii_of(&mut options.fillet_type, &rest);
                    fillet_edges(model, solid, rest, options).map_err(|e| kernel_err(kind, &e))?;
                }
                Err(e) => return Err(kernel_err(kind, &e)),
            }
            // Fillet outputs are face IDs; downstream replay does not
            // currently reference fillet faces by recorded ID, so we
            // leave the remap untouched here.
            Ok(())
        }

        "chamfer_edges" => {
            let inputs = parameters
                .get("inputs")
                .and_then(|v| v.as_array())
                .ok_or_else(|| missing_inputs(kind))?;
            if inputs.is_empty() {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "empty inputs[]".to_string(),
                });
            }
            let solid_raw = parse_entity_ref(&inputs[0], "solid").ok_or_else(|| {
                ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "inputs[0] expected `solid:<id>`".to_string(),
                }
            })?;
            let edge_ids: Vec<EdgeId> = inputs
                .iter()
                .skip(1)
                .filter_map(|v| parse_entity_ref(v, "edge"))
                .map(|id| remap_id(id, id_remap) as EdgeId)
                .collect();
            let solid = remap_id(solid_raw, id_remap) as SolidId;
            // #64 Slice 5 (Decision d) + #27: bind by durable edge-PID, following
            // the edge across a mould and reporting a typed DanglingReference when
            // it was renumbered/consumed (see fillet_edges above).
            let recorded_pids = parse_recorded_edge_pids(inner);
            let edge_ids = bind_blend_edges(model, kind, &edge_ids, &recorded_pids)?;
            let chamfer_type = recorded_chamfer_type(kind, inner, &edge_ids)?;
            let first_faces = recorded_first_faces(model, kind, inner, &edge_ids, &chamfer_type)?;
            // An event that names the faces names every edge chamfered.
            let propagation = match inner.get("propagation").and_then(Value::as_str) {
                None | Some("None") => ChamferPropagation::None,
                Some(_) if !first_faces.is_empty() => ChamferPropagation::None,
                Some("Tangent") => ChamferPropagation::Tangent,
                Some("Smooth") => ChamferPropagation::Smooth,
                Some(other) => {
                    return Err(ReplayError::InvalidParameters {
                        kind: kind.to_string(),
                        reason: format!("unknown propagation {other}"),
                    })
                }
            };
            // An event from before two chamfers could meet beside a sharp edge
            // was refused (or dropped the edges) there, and still is.
            let join_corners = inner
                .get("join_corners")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let options = ChamferOptions {
                chamfer_type,
                propagation,
                first_faces,
                join_corners,
                holds_freeform: recorded_holds_freeform(inner),
                ..ChamferOptions::default()
            };
            let _faces =
                chamfer_edges(model, solid, edge_ids, options).map_err(|e| kernel_err(kind, &e))?;
            Ok(())
        }

        // ----------------------------------------------------------------
        // Solid cloning. `deep_clone_solid` MINTS a solid, so it is a producer
        // and must stamp the replay remap — every later event naming the clone
        // depends on it. The live gap this closes: `POST
        // /api/geometry/pattern/circular` (and `/linear`) build each instance
        // as clone + `transform_solid`; only the transform recorded, so boot
        // hit "Solid not found" on the transform and QUARANTINED the whole
        // post-pattern tail (measured 2026-08-09: 7 of 14 events served).
        //
        // A clone whose SOURCE no longer resolves is NOT idempotent the way
        // `delete_solid` is — there is no "intended end state already holds"
        // reading for a copy of something absent — so it breaks honestly
        // through the kernel's own liveness check.
        "deep_clone_solid" => {
            let source_raw = num_field(inner, "source_solid_id", kind)? as u64;
            let source = remap_id(source_raw, id_remap) as SolidId;
            let offset = vec3_field(inner, "vertex_offset");
            let new_solid =
                deep_clone_solid(model, source, offset).map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        // Legacy mirrors: before the kernel `mirror` recorded its own event it
        // persisted the bare reflection as a "transform_solid" whose matrix has
        // a NEGATIVE determinant. The kernel `transform_solid` now restores each
        // face's orientation itself whenever the determinant is negative (the
        // same per-face restore `mirror` runs), so such an event replays as a
        // correct mirror, not with its loops wound backwards. (It does NOT
        // reproduce what the live call returned then: the old mirror flipped
        // every face and so returned its analytic faces inside-out.) Every other
        // producer of a negative-determinant transform (an anchored primitive
        // on a left-handed datum frame, the executor's negative scale before it
        // was refused) needs that same restore to be a valid solid, so none of
        // them is replayed wrongly by it.
        //
        // `update_parameterization` is replayed as recorded; an event written
        // before the field existed replays with `TransformOptions::default()`'s
        // `true`, which is what every such event was recorded with.
        "transform_solid" => {
            let solid_raw = num_field(inner, "solid_id", kind)? as u64;
            let solid = remap_id(solid_raw, id_remap) as SolidId;
            let transform = matrix4_field(inner, "transform", kind)?;
            let options = TransformOptions {
                update_parameterization: recorded_update_parameterization(inner),
                ..TransformOptions::default()
            };
            transform_solid(model, solid, transform, options).map_err(|e| kernel_err(kind, &e))?;
            Ok(())
        }

        // A mirror is ONE recorded event carrying the plane; replay re-runs the
        // kernel `mirror` (reflection + per-face orientation restore) from it,
        // so the replayed solid is the one the live call returned.
        "mirror" => {
            let solid_raw = num_field(inner, "solid_id", kind)? as u64;
            let solid = remap_id(solid_raw, id_remap) as SolidId;
            let plane_origin = vec3_field(inner, "plane_origin").ok_or_else(|| {
                ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing or malformed `plane_origin` [x, y, z]".to_string(),
                }
            })?;
            let plane_normal = vec3_field(inner, "plane_normal").ok_or_else(|| {
                ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing or malformed `plane_normal` [x, y, z]".to_string(),
                }
            })?;
            let options = TransformOptions {
                update_parameterization: recorded_update_parameterization(inner),
                ..TransformOptions::default()
            };
            mirror(
                model,
                vec![solid],
                Point3::new(plane_origin.x, plane_origin.y, plane_origin.z),
                plane_normal,
                options,
            )
            .map_err(|e| kernel_err(kind, &e))?;
            Ok(())
        }

        "transform_faces" => {
            let inputs = parameters
                .get("inputs")
                .and_then(|v| v.as_array())
                .ok_or_else(|| missing_inputs(kind))?;
            let face_ids: Vec<FaceId> = inputs
                .iter()
                .filter_map(|v| parse_entity_ref(v, "face"))
                .map(|id| remap_id(id, id_remap) as FaceId)
                .collect();
            let transform = matrix4_field(inner, "transform", kind)?;
            transform_faces(model, face_ids, transform, TransformOptions::default())
                .map_err(|e| kernel_err(kind, &e))?;
            Ok(())
        }

        "transform_edges" => {
            let inputs = parameters
                .get("inputs")
                .and_then(|v| v.as_array())
                .ok_or_else(|| missing_inputs(kind))?;
            let edge_ids: Vec<EdgeId> = inputs
                .iter()
                .filter_map(|v| parse_entity_ref(v, "edge"))
                .map(|id| remap_id(id, id_remap) as EdgeId)
                .collect();
            let transform = matrix4_field(inner, "transform", kind)?;
            transform_edges(model, edge_ids, transform, TransformOptions::default())
                .map_err(|e| kernel_err(kind, &e))?;
            Ok(())
        }

        // ----------------------------------------------------------------
        // Solid deletion (durability #39, Slice 1.1). The live DELETE
        // endpoints (`delete_solid_core`: `DELETE /api/geometry/{id}`, its
        // `/api/agent/parts/{id}` alias, and `clear_parts` →
        // `DELETE /api/agent/parts`) record ONE `delete_solid` per removed
        // solid — a CASCADE delete of the kernel B-Rep. Without a replay arm
        // this kind hit the `UnknownKind` fallback and QUARANTINED the whole
        // post-delete tail on boot (the landmine found live: a mid-session
        // `clear_parts` at sequence 3 made 42 downstream events unservable).
        //
        // Semantics mirror the live op exactly (`operations::delete::delete_solid`
        // with `cascade`): the solid and its shells/faces/edges/loops are gone,
        // debris is pruned, and any later event that still references the removed
        // solid dangles honestly (the kernel rejects it → a typed break) rather
        // than being silently rebound. The recorded `solid_id` is resolved through
        // the replay `id_remap` to the live entity. A delete of a solid that no
        // longer resolves — already consumed by an upstream boolean, or removed by
        // an earlier delete — is an idempotent no-op: the intended end-state (the
        // solid absent) already holds, so it is NOT a replay break (mirrors the
        // idempotent `assembly.delete` arm). The uuid↔solid mapping is not touched
        // here — boot re-derives it from the surviving solids after replay, so a
        // deleted solid simply never receives a fresh uuid.
        "delete_solid" => {
            let solid_raw = num_field(inner, "solid_id", kind)? as u64;
            let solid = remap_id(solid_raw, id_remap) as SolidId;
            let cascade = inner
                .get("cascade")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if model.solids.get(solid).is_some() {
                geometry_engine::operations::delete::delete_solid(model, solid, cascade)
                    .map_err(|e| kernel_err(kind, &e))?;
            }
            // Drop any remap entries that pointed at the now-removed live solid so
            // a stale recorded id cannot later resolve to a deleted entity; a
            // genuine later reference to it then falls through to the kernel's
            // own liveness check and dangles honestly.
            id_remap.retain(|_, v| *v != solid as u64);
            Ok(())
        }

        // `DELETE /api/agent/parts`'s orphan sweep (BUG 1 fix): every solid
        // is already individually replayed via its own `delete_solid` event
        // above, so by the time this event replays, `model.solids` should
        // already be empty on a faithful replay — this call reproduces the
        // sweep of whatever non-solid orphan topology (vertices/edges/
        // curves/faces/loops that were never folded into a solid)
        // accumulated in the LIVE session. Without this arm, the non-dotted
        // `"clear_geometry"` kind falls through to `fallback_error` →
        // `ReplayError::UnknownKind`, which `certify_rebuild` treats as a
        // genuine replay break — quarantining the boot at the FIRST
        // `clear_geometry` event ever recorded and refusing everything
        // built after it.
        //
        // `BRepModel::clear_geometry` wipes `self.solids` unconditionally —
        // fine for its one production caller, which always deletes every
        // solid first — but replay must not inherit that blindly: a
        // `delete_solid` earlier in THIS log that failed to replay (skipped
        // with a warning, per `run_replay`'s `Err` arm) would leave a live
        // solid here, and calling through would silently destroy it with no
        // diagnostic. Mirrors `delete_solid`'s own guard
        // (`if model.solids.get(solid).is_some()`): refuse loudly instead of
        // wiping developed state the live session did not.
        "clear_geometry" => {
            if !model.solids.is_empty() {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!(
                        "clear_geometry replayed with {} live solid(s) still present — \
                         this event only ever fires after every solid was already \
                         deleted individually; refusing to silently destroy them",
                        model.solids.len()
                    ),
                });
            }
            let _ = model.clear_geometry();
            Ok(())
        }

        // DURABILITY Slice 1.2 — a recorded `revolve_face` references the
        // INTERNAL profile face the kernel built inside a revolve (created by
        // `create_face_from_profile*`), which is never emitted as a recorded
        // output and therefore never enters `id_remap`. Resolving `face_raw` by
        // raw fallback would revolve whatever UNRELATED live face happened to
        // share that numeric id — a silent wrong-solid (or, when the id resolved
        // to nothing buildable, a phantom served event with no geometry). Such an
        // event is unreplayable by construction: fail LOUD as a dangling
        // reference so boot QUARANTINES honestly at it, never serves a phantom.
        // New logs record the self-contained `revolve_typed` / `revolve_meridian`
        // events below instead; only pre-1.2 logs reach this arm, and they must
        // break rather than lie.
        "revolve_face" => {
            let face_raw = num_field(inner, "face_id", kind)? as u64;
            if !id_remap.contains_key(&face_raw) {
                return Err(ReplayError::DanglingReference {
                    kind: kind.to_string(),
                    entity: format!("face:{face_raw}"),
                });
            }
            let face_id = remap_id(face_raw, id_remap) as FaceId;
            let axis_origin_v = vec3_field(inner, "axis_origin").unwrap_or(Vector3::ZERO);
            let axis_direction = vec3_field(inner, "axis_direction").unwrap_or(Vector3::Z);
            let angle = num_field(inner, "angle", kind).unwrap_or(std::f64::consts::TAU);
            let pitch = inner.get("pitch").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let segments = inner
                .get("segments")
                .and_then(|v| v.as_u64())
                .map(|n| n as u32)
                .unwrap_or(32);
            let cap_ends = inner
                .get("cap_ends")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let options = RevolveOptions {
                axis_origin: Point3::new(axis_origin_v.x, axis_origin_v.y, axis_origin_v.z),
                axis_direction,
                angle,
                pitch,
                segments,
                cap_ends,
                ..RevolveOptions::default()
            };
            let new_solid =
                revolve_face(model, face_id, options).map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        // DURABILITY Slice 1.2 — self-contained typed piecewise-analytic revolve
        // (the `POST /api/geometry/revolve` `profile_segments` path). Carries the
        // typed profile edges + world axis, so it rebuilds from an empty model
        // with ZERO session-local references, through the SAME strict kernel
        // entry the live endpoint uses (`revolve_profile_regions_strict`) — no
        // live/replay drift, no faceted fallback.
        "revolve_typed" => {
            let edges: Vec<geometry_engine::sketch2d::sketch_topology::ProfileEdge> = inner
                .get("profile_segments")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .ok_or_else(|| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing/malformed `profile_segments`".to_string(),
                })?;
            let axis_origin_v = vec3_field(inner, "axis_origin").unwrap_or(Vector3::ZERO);
            let axis_direction = vec3_field(inner, "axis_direction").unwrap_or(Vector3::Z);
            let segments = inner
                .get("segments")
                .and_then(|v| v.as_u64())
                .map(|n| n as u32)
                .unwrap_or(48);
            let (axis, e1, _e2) = geometry_engine::operations::revolve::axis_frame(axis_direction)
                .map_err(|e| kernel_err(kind, &e))?;
            let region = geometry_engine::operations::extrude::ProfileRegion {
                outer: geometry_engine::operations::extrude::ProfileLoop::Edges(edges),
                holes: Vec::new(),
            };
            let new_solid = geometry_engine::operations::revolve::revolve_profile_regions_strict(
                model,
                Point3::new(axis_origin_v.x, axis_origin_v.y, axis_origin_v.z),
                e1,
                axis,
                &[region],
                [0.0, 0.0],
                [0.0, 1.0],
                // The typed endpoint is full-360° only (it refuses partial
                // angles); replay the identical full revolution.
                std::f64::consts::TAU,
                segments,
                geometry_engine::math::Tolerance::default(),
            )
            .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        // DURABILITY Slice 1.2 — self-contained sampled `(r,z)`-meridian revolve
        // (the `POST /api/geometry/revolve` `profile` polyline path, all four
        // modes). The recorded mode flags select the SAME
        // `revolve_sampled_dispatch` branch the live endpoint took, so the
        // durable replay runs the identical kernel entry.
        "revolve_meridian" => {
            let profile: Vec<(f64, f64)> = inner
                .get("profile")
                .cloned()
                .and_then(|v| serde_json::from_value::<Vec<(f64, f64)>>(v).ok())
                .ok_or_else(|| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing/malformed `profile` [r,z] polyline".to_string(),
                })?;
            let axis_origin_v = vec3_field(inner, "axis_origin").unwrap_or(Vector3::ZERO);
            let axis_direction = vec3_field(inner, "axis_direction").unwrap_or(Vector3::Z);
            let angle_deg = num_field(inner, "angle_deg", kind).unwrap_or(360.0);
            let segments = inner
                .get("segments")
                .and_then(|v| v.as_u64())
                .map(|n| n as u32)
                .unwrap_or(48);
            let smooth = inner
                .get("smooth")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let bore_radius = inner
                .get("bore_radius")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let wall_thickness = inner
                .get("wall_thickness")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let options = RevolveOptions {
                axis_origin: Point3::new(axis_origin_v.x, axis_origin_v.y, axis_origin_v.z),
                axis_direction,
                angle: angle_deg.to_radians(),
                segments,
                ..RevolveOptions::default()
            };
            let new_solid = geometry_engine::operations::revolve::revolve_sampled_dispatch(
                model,
                &profile,
                smooth,
                bore_radius,
                wall_thickness,
                options,
            )
            .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        // A profile turned about an axis and raised along it (a thread): the
        // event holds the whole of the sweep, so the kernel's own entry makes it
        // again from nothing else.
        "helical_sweep" => {
            let spec = geometry_engine::operations::thread::ThreadSpec::from_recorded(inner)
                .map_err(|field| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!("missing/malformed `{field}`"),
                })?;
            let new_solid = geometry_engine::operations::thread::helical_sweep(model, &spec)
                .map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        // ----------------------------------------------------------------
        // Sweep — `inputs` is `[profile_edge_0, ..., profile_edge_{n-1},
        // path_edge]`. `params.profile_edge_count = n` partitions them.
        // The kernel ignores the bulk of `SweepOptions` apart from
        // `sweep_type` / `quality` / scaling; the replayed call uses
        // defaults for path-tangent / twist / quality controls. Lossy
        // for those — but the **topology** is reproducible, which is
        // what timeline replay must preserve.
        // ----------------------------------------------------------------
        "sweep_profile" => {
            let inputs_arr = parameters
                .get("inputs")
                .and_then(|v| v.as_array())
                .ok_or_else(|| missing_inputs(kind))?;
            let profile_edge_count = inner
                .get("profile_edge_count")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .ok_or_else(|| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing `profile_edge_count`".to_string(),
                })?;
            if inputs_arr.len() != profile_edge_count + 1 {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!(
                        "inputs length {} does not match profile_edge_count + 1 = {}",
                        inputs_arr.len(),
                        profile_edge_count + 1
                    ),
                });
            }
            let raw_inputs: Vec<u64> = inputs_arr
                .iter()
                .filter_map(|v| parse_entity_ref(v, "edge"))
                .collect();
            if raw_inputs.len() != inputs_arr.len() {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "inputs[] contains non-`edge:<id>` entries".to_string(),
                });
            }
            let profile: Vec<EdgeId> = raw_inputs[..profile_edge_count]
                .iter()
                .map(|&id| remap_id(id, id_remap) as EdgeId)
                .collect();
            let path_raw = raw_inputs[profile_edge_count];
            let path = remap_id(path_raw, id_remap) as EdgeId;
            // Recover sweep_type / quality from their Debug-formatted
            // strings (the original options carry non-Serialize
            // function-pointer fields, hence the Debug round-trip).
            let sweep_type = inner
                .get("sweep_type")
                .and_then(|v| v.as_str())
                .map(parse_sweep_type)
                .unwrap_or(SweepType::Path);
            let quality = inner
                .get("quality")
                .and_then(|v| v.as_str())
                .map(parse_sweep_quality)
                .unwrap_or(SweepQuality::Standard);
            let options = SweepOptions {
                sweep_type,
                quality,
                ..SweepOptions::default()
            };
            let new_solid =
                sweep_profile(model, profile, path, options).map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        // ----------------------------------------------------------------
        // Loft — `inputs` is the flat concatenation of profile edges,
        // partitioned by `params.profile_edge_counts: [usize; n]`.
        // Lossy for guide curves and explicit vertex correspondence
        // (those carry types that don't round-trip through JSON);
        // replay falls back to the kernel's automatic correspondence.
        // ----------------------------------------------------------------
        "loft_profiles" => {
            let inputs_arr = parameters
                .get("inputs")
                .and_then(|v| v.as_array())
                .ok_or_else(|| missing_inputs(kind))?;
            let counts: Vec<usize> = inner
                .get("profile_edge_counts")
                .and_then(|v| v.as_array())
                .ok_or_else(|| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing `profile_edge_counts`".to_string(),
                })?
                .iter()
                .filter_map(|v| v.as_u64().map(|n| n as usize))
                .collect();
            let raw_inputs: Vec<u64> = inputs_arr
                .iter()
                .filter_map(|v| parse_entity_ref(v, "edge"))
                .collect();
            if raw_inputs.len() != counts.iter().sum::<usize>() {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!(
                        "inputs length {} does not match Σ profile_edge_counts {:?}",
                        raw_inputs.len(),
                        counts
                    ),
                });
            }
            let mut cursor = 0usize;
            let mut profiles: Vec<Vec<EdgeId>> = Vec::with_capacity(counts.len());
            for c in &counts {
                let slice: Vec<EdgeId> = raw_inputs[cursor..cursor + c]
                    .iter()
                    .map(|&id| remap_id(id, id_remap) as EdgeId)
                    .collect();
                profiles.push(slice);
                cursor += c;
            }
            let loft_type = inner
                .get("loft_type")
                .and_then(|v| v.as_str())
                .map(parse_loft_type)
                .unwrap_or(LoftType::Linear);
            let closed = inner
                .get("closed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let create_solid = inner
                .get("create_solid")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let options = LoftOptions {
                loft_type,
                closed,
                create_solid,
                ..LoftOptions::default()
            };
            let new_solid =
                loft_profiles(model, profiles, options).map_err(|e| kernel_err(kind, &e))?;
            stamp_outputs(new_solid as u64, &recorded_outputs, id_remap);
            Ok(())
        }

        // ----------------------------------------------------------------
        // Sketch-domain operations (SKETCH-DCM #45 Slice 6): trim /
        // extend / offset / mirror / patterns / construction-flag edits
        // on a live csketch. These events are DESIGN-HISTORY records —
        // the sketch container lives in the api-server, not in the
        // B-Rep model, so their model effect is nil BY CONSTRUCTION:
        // the downstream `sketch_extrude` event is fully
        // self-contained (frame + materialised profile loops) and
        // rebuilds the identical solid whether or not the sketch ops
        // that shaped the profile are replayed. Validating the payload
        // shape (rather than erroring UnknownKind) keeps full-timeline
        // replays of sketch-op sessions at `events_skipped == 0`.
        // A finished sketch kept as a step of its own (2026-12-12): the
        // frame, the sketch and its profile, building nothing -- a feature
        // made from it carries its own copy. Validated, then a no-op.
        "sketch_create" => {
            for key in ["origin", "u_axis", "v_axis", "source"] {
                if inner.get(key).is_none() {
                    return Err(ReplayError::InvalidParameters {
                        kind: kind.to_string(),
                        reason: format!("missing `{key}`"),
                    });
                }
            }
            Ok(())
        }

        "csketch_trim"
        | "csketch_extend"
        | "csketch_offset"
        | "csketch_mirror"
        | "csketch_pattern_linear"
        | "csketch_pattern_circular"
        | "csketch_pattern_curve"
        | "csketch_pattern_phyllotaxis"
        | "csketch_fillet"
        | "csketch_chamfer"
        | "csketch_slot"
        | "csketch_rounded_rectangle"
        | "csketch_construction" => {
            if inner.get("csketch_id").and_then(|v| v.as_str()).is_none() {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing `csketch_id`".to_string(),
                });
            }
            Ok(())
        }

        // The WS `ExecuteOperation` command appends the client's description
        // of an operation to main as `timeline_operation` and executes
        // NOTHING against the kernel — the handler only writes the event. Its
        // model effect is therefore nil by construction, and replaying it as
        // anything but a validated no-op would build geometry the live model
        // never had. Classified here (like the csketch design-history
        // records) so it does not fall to `UnknownKind` and refuse every
        // undo/redo/replay of main that covers it.
        "timeline_operation" => {
            if !inner.is_object() {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "payload is not an object".to_string(),
                });
            }
            Ok(())
        }

        // DURABILITY Slice 3 (#39, spec §2.3) — durable part display name.
        // `rename_part_by_uuid` and `persist_display_name` append a `set_name`
        // event: `inputs[0]` = `solid:<id>` (the named solid), `params.name` =
        // the string. The name RIDES the model — it is written to `Solid::name`
        // here — so it survives EVERY replay path (boot, scrub, undo/redo), not
        // just a boot-side restore. A target that was consumed by a later op
        // (boolean/delete) is a benign no-op: naming a solid that no longer
        // exists changes no geometry and is not a soundness break.
        "set_name" => {
            let name = inner.get("name").and_then(|v| v.as_str()).ok_or_else(|| {
                ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing `name`".to_string(),
                }
            })?;
            let target_raw = parameters
                .get("inputs")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|v| parse_entity_ref(v, "solid"))
                .ok_or_else(|| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "inputs[0] expected `solid:<id>`".to_string(),
                })?;
            let target = remap_id(target_raw, id_remap) as SolidId;
            if let Some(solid) = model.solids.get_mut(target) {
                solid.name = Some(name.to_string());
            }
            Ok(())
        }

        // DURABILITY Slice 3 (#39, spec §2.3) — durable part colour. Colour is a
        // DISPLAY-registry property (`AppState.solid_colors`), NOT a B-Rep
        // property, so replaying a `set_color` event is a geometry no-op here:
        // it changes nothing in the model. It must NOT be an `UnknownKind`
        // (which would quarantine the tail) — it is a recognised, geometry-
        // neutral document event. The colour itself is re-attached at boot by
        // `durability::boot_replay`, which scans `set_color` events and re-keys
        // them onto the rebuilt solids through this replay's `id_remap`. We
        // still validate the payload so a corrupt record surfaces honestly.
        "set_color" => {
            let ok = inner
                .get("rgb")
                .and_then(|v| v.as_array())
                .map(|a| a.len() == 3)
                .unwrap_or(false);
            if !ok {
                return Err(ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: "missing/malformed `rgb` [r,g,b]".to_string(),
                });
            }
            Ok(())
        }

        // An imported file (`crate::import_replay`): re-run the import from
        // the stored bytes the step names and splice the parts exactly as the
        // live route did. Every recorded output maps, in splice order, to the
        // part the re-import produced -- so the `set_name` steps after it, and
        // every later op on an imported part, resolve. Anything short of the
        // recorded parts is a typed refusal, never a partial import.
        "import_step" | "import_ros" => {
            let unreplayable = |sha256: &str, reason: String| ReplayError::ImportUnreplayable {
                kind: kind.to_string(),
                sha256: sha256.to_string(),
                reason,
            };
            let record = crate::import_replay::ImportRecord::from_params(inner)
                .map_err(|reason| unreplayable("unknown", reason))?;
            let replayer = crate::import_replay::import_replayer().ok_or_else(|| {
                unreplayable(
                    &record.sha256,
                    "no import replayer is installed in this process".to_string(),
                )
            })?;
            let recorded_solids: Vec<u64> = parameters
                .get("outputs")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| parse_entity_ref(v, "solid"))
                        .collect()
                })
                .unwrap_or_default();
            // The replayer re-imports off to the side and splices into
            // `model` only when the file still yields the recorded parts.
            let new_solids = replayer
                .replay_import(model, &record, recorded_solids.len())
                .map_err(|e| unreplayable(&record.sha256, e.to_string()))?;
            if new_solids.len() != recorded_solids.len() {
                return Err(unreplayable(
                    &record.sha256,
                    format!(
                        "the re-import produced {} parts, the step recorded {}",
                        new_solids.len(),
                        recorded_solids.len()
                    ),
                ));
            }
            // Which re-imported part is which recorded part: by the part's
            // persistent id (content-derived), never by the order the
            // importer emitted them in -- that order is not stable from one
            // import of a file to the next (measured: a two-part file's parts
            // came back swapped, names and all). A step recorded without
            // PIDs, or whose parts carry none (a `.ros` snapshot), pairs
            // positionally.
            if record.solid_pids.len() == recorded_solids.len()
                && record.solid_pids.iter().all(|p| !p.is_empty())
            {
                let by_pid: HashMap<String, SolidId> = new_solids
                    .iter()
                    .filter_map(|&s| {
                        model
                            .solid_pid(s)
                            .map(|p| (crate::import_replay::pid_hex(p), s))
                    })
                    .collect();
                for (recorded, pid) in recorded_solids.iter().zip(&record.solid_pids) {
                    let new = by_pid.get(pid).ok_or_else(|| {
                        unreplayable(
                            &record.sha256,
                            format!(
                                "the re-import has no part with persistent id {pid} \
                                 (recorded as solid:{recorded})"
                            ),
                        )
                    })?;
                    id_remap.insert(*recorded, *new as u64);
                }
            } else {
                for (recorded, new) in recorded_solids.iter().zip(&new_solids) {
                    id_remap.insert(*recorded, *new as u64);
                }
            }
            Ok(())
        }

        // The part graph's target layer (`crate::part_graph_projection`): a
        // requirement or a completion, no geometry. Applied as a no-op -- not
        // a stale document record, not a skipped step.
        "target.declare" | "target.amend" | "node.complete" => Ok(()),

        unknown => Err(fallback_error(unknown)),
    }
}

// =====================================================================
// Helpers
// =====================================================================

/// Pull the inner parameter object out of a `record_and_push`-style
/// payload. The recorder serializes `TimelineOperation::CreateNd` as the
/// externally tagged `{ "<Variant>": { "primitive_type": ..., "parameters": {...} } }`.
fn extract_create_params<'a>(inner: &'a Value, variant: &str) -> Result<&'a Value, ReplayError> {
    let v = inner
        .get(variant)
        .ok_or_else(|| ReplayError::InvalidParameters {
            kind: variant.to_string(),
            reason: format!("missing top-level {} variant", variant),
        })?;
    v.get("parameters")
        .ok_or_else(|| ReplayError::InvalidParameters {
            kind: variant.to_string(),
            reason: "missing nested parameters object".to_string(),
        })
}

fn num_field(v: &Value, name: &str, kind: &str) -> Result<f64, ReplayError> {
    v.get(name)
        .and_then(|x| x.as_f64())
        .ok_or_else(|| ReplayError::InvalidParameters {
            kind: kind.to_string(),
            reason: format!("missing or non-numeric field `{}`", name),
        })
}

fn str_field<'a>(v: &'a Value, name: &str, kind: &str) -> Result<&'a str, ReplayError> {
    v.get(name)
        .and_then(|x| x.as_str())
        .ok_or_else(|| ReplayError::InvalidParameters {
            kind: kind.to_string(),
            reason: format!("missing or non-string field `{}`", name),
        })
}

/// A recorded datum id (`u32` in the store).
fn datum_id_field(v: &Value, name: &str, kind: &str) -> Result<u32, ReplayError> {
    v.get(name)
        .and_then(|x| x.as_u64())
        .and_then(|id| u32::try_from(id).ok())
        .ok_or_else(|| ReplayError::InvalidParameters {
            kind: kind.to_string(),
            reason: format!("missing or invalid datum id `{}`", name),
        })
}

/// A recorded row-major 4x4 matrix (`[[f64; 4]; 4]`).
fn rows4_field(v: &Value, name: &str, kind: &str) -> Result<[[f64; 4]; 4], ReplayError> {
    v.get(name)
        .cloned()
        .and_then(|x| serde_json::from_value(x).ok())
        .ok_or_else(|| ReplayError::InvalidParameters {
            kind: kind.to_string(),
            reason: format!("missing or malformed row-major 4x4 `{}`", name),
        })
}

/// A replayed datum creation must re-issue the id the live creation got;
/// anything else means the replayed history is not the recorded one.
fn same_datum_id(kind: &str, recorded: u32, replayed: u32) -> Result<(), ReplayError> {
    if recorded == replayed {
        Ok(())
    } else {
        Err(ReplayError::KernelError {
            kind: kind.to_string(),
            message: format!(
                "replay issued datum id {replayed} where the recorded history issued {recorded}"
            ),
        })
    }
}

fn vec3_field(v: &Value, name: &str) -> Option<Vector3> {
    let arr = v.get(name)?.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    Some(Vector3::new(
        arr[0].as_f64()?,
        arr[1].as_f64()?,
        arr[2].as_f64()?,
    ))
}

/// The recorded `update_parameterization` of a transform/mirror event. Absent
/// (an event written before the field was recorded) → `true`, the
/// `TransformOptions::default()` every such event was recorded with.
fn recorded_update_parameterization(v: &Value) -> bool {
    v.get("update_parameterization")
        .and_then(|x| x.as_bool())
        .unwrap_or(true)
}

fn matrix4_field(v: &Value, name: &str, kind: &str) -> Result<Matrix4, ReplayError> {
    let raw = v
        .get(name)
        .cloned()
        .ok_or_else(|| ReplayError::InvalidParameters {
            kind: kind.to_string(),
            reason: format!("missing `{}` field", name),
        })?;
    serde_json::from_value(raw).map_err(|e| ReplayError::InvalidParameters {
        kind: kind.to_string(),
        reason: format!("`{}` deserialize: {}", name, e),
    })
}

fn missing_inputs(kind: &str) -> ReplayError {
    ReplayError::InvalidParameters {
        kind: kind.to_string(),
        reason: "missing inputs[]".to_string(),
    }
}

/// Three numbers as a vector (`[x, y, z]`).
fn json_vec3(v: &serde_json::Value) -> Option<geometry_engine::math::Vector3> {
    let a = v.as_array()?;
    Some(geometry_engine::math::Vector3::new(
        a.first()?.as_f64()?,
        a.get(1)?.as_f64()?,
        a.get(2)?.as_f64()?,
    ))
}

/// A recorded sketch frame -- `origin`, `u_axis`, `v_axis` of a sketch step
/// or a feature built from one -- read back. Replay and the live routes that
/// build from a finished sketch read it the same way.
pub fn sketch_frame_from_json(
    params: &serde_json::Value,
) -> Option<(
    geometry_engine::math::Point3,
    geometry_engine::math::Vector3,
    geometry_engine::math::Vector3,
)> {
    let o = json_vec3(params.get("origin")?)?;
    Some((
        geometry_engine::math::Point3::new(o.x, o.y, o.z),
        json_vec3(params.get("u_axis")?)?,
        json_vec3(params.get("v_axis")?)?,
    ))
}

/// A recorded sketch profile (`regions`) read back into kernel regions.
/// Loop payloads (SKETCH-DCM #45 Slice 5): a plain vertex array `[[u, v],
/// ...]` is a materialised polygon (the legacy shape, still replayable);
/// `{"edges": [...]}` carries typed analytic `ProfileEdge`s, so a bore stays
/// a TRUE cylinder. Replay and the live routes that build from a finished
/// sketch read it the same way.
pub fn profile_regions_from_json(
    regions: &serde_json::Value,
) -> Option<Vec<geometry_engine::operations::extrude::ProfileRegion>> {
    use geometry_engine::operations::extrude::{ProfileLoop, ProfileRegion};
    let profile_loop = |v: &serde_json::Value| -> Option<ProfileLoop> {
        if let Some(points) = v.as_array() {
            let polygon: Option<Vec<[f64; 2]>> = points
                .iter()
                .map(|p| {
                    let pa = p.as_array()?;
                    Some([pa.first()?.as_f64()?, pa.get(1)?.as_f64()?])
                })
                .collect();
            return Some(ProfileLoop::Polygon(polygon?));
        }
        let edges: Vec<geometry_engine::sketch2d::sketch_topology::ProfileEdge> =
            serde_json::from_value(v.get("edges")?.clone()).ok()?;
        Some(ProfileLoop::Edges(edges))
    };
    regions
        .as_array()?
        .iter()
        .map(|r| {
            let outer = profile_loop(r.get("outer")?)?;
            let holes: Option<Vec<_>> = r
                .get("holes")?
                .as_array()?
                .iter()
                .map(&profile_loop)
                .collect();
            Some(ProfileRegion {
                outer,
                holes: holes?,
            })
        })
        .collect()
}

fn kernel_err<E: std::fmt::Display>(kind: &str, e: &E) -> ReplayError {
    ReplayError::KernelError {
        kind: kind.to_string(),
        message: e.to_string(),
    }
}

/// Classify a kind that reached a dispatch fallback (#31). Document-level events
/// live in a dotted namespace (`drawing.*`, `gdt.*`, `label.*`, `export.*`,
/// `part.*`, legacy `assembly.*` snapshots), while every geometry kernel
/// operation kind is underscore-cased and contains no `.` (`create_box_3d`,
/// `boolean_difference`, `fillet_edges`, `sketch_extrude`, …). A dotted kind at
/// a fallback is therefore a non-geometry event with no B-Rep replay arm —
/// returned as a typed [`ReplayError::NonGeometryStale`] so the rebuild
/// certificate can skip it honestly (a `Stale` verdict, not a soundness
/// `Failed`). A non-dotted unknown is a genuine geometry replay failure and
/// falls through to [`ReplayError::UnknownKind`]. (`param.*` metadata kinds
/// never reach a fallback — they are folded out before dispatch by
/// [`crate::mould::is_param_meta`].)
/// Replay one recorded GD&T edit on `solid` through the kernel mediator that
/// recorded it (`geometry_engine::gdt::edit`).
///
/// The feature is resolved by its recorded persistent id. A face that resolves
/// is re-validated exactly as the live edit was (membership, surface kind,
/// frame rules); one that does not resolve at this point of the history (an
/// upstream edit removed it) keeps the recorded decision on that persistent id
/// — it is then reported DANGLING, never dropped and never re-attached to
/// another face.
fn replay_gdt(
    model: &mut BRepModel,
    kind: &str,
    inner: &Value,
    solid: SolidId,
) -> Result<(), ReplayError> {
    use geometry_engine::gdt::edit::{datum_kind_name, parse_datum_kind, parse_pid_hex};
    use geometry_engine::gdt::model::Annotation;
    use geometry_engine::gdt::FeatureTarget;

    let invalid = |reason: String| ReplayError::InvalidParameters {
        kind: kind.to_string(),
        reason,
    };
    let recorded_kind = inner
        .get("kind")
        .and_then(Value::as_str)
        .and_then(parse_datum_kind);
    let target = |model: &BRepModel| -> Result<FeatureTarget, ReplayError> {
        let hex = str_field(inner, "feature_pid", kind)?;
        let feature = parse_pid_hex(hex)
            .ok_or_else(|| invalid(format!("`feature_pid` {hex:?} is not a persistent id")))?;
        Ok(match model.face_by_pid(feature) {
            Some(face) => FeatureTarget::Face(face),
            None => FeatureTarget::Recorded {
                feature,
                kind: recorded_kind,
            },
        })
    };
    let annotation = || -> Result<Annotation, ReplayError> {
        let raw = inner
            .get("annotation")
            .cloned()
            .ok_or_else(|| invalid("missing `annotation`".to_string()))?;
        serde_json::from_value(raw).map_err(|e| invalid(format!("malformed `annotation`: {e}")))
    };
    let same_kind = |designated: geometry_engine::gdt::DatumKind| match recorded_kind {
        Some(k) if k != designated => Err(ReplayError::KernelError {
            kind: kind.to_string(),
            message: format!(
                "replay designated a {} datum where the history recorded a {}",
                datum_kind_name(designated),
                datum_kind_name(k)
            ),
        }),
        _ => Ok(()),
    };

    match kind {
        "gdt_datum_designate" => {
            let label = str_field(inner, "label", kind)?;
            let t = target(model)?;
            let datum = model
                .gdt_designate_datum(solid, label, t)
                .map_err(|e| kernel_err(kind, &e))?;
            same_kind(datum.kind)
        }
        "gdt_datum_update" => {
            let label = str_field(inner, "label", kind)?;
            let new_label = str_field(inner, "new_label", kind)?;
            let t = target(model)?;
            let datum = model
                .gdt_update_datum_as_recorded(solid, label, Some(new_label), Some(t))
                .map_err(|e| kernel_err(kind, &e))?;
            same_kind(datum.kind)
        }
        "gdt_datum_delete" => {
            let label = str_field(inner, "label", kind)?;
            model
                .gdt_delete_datum(solid, label)
                .map(|_| ())
                .map_err(|e| kernel_err(kind, &e))
        }
        "gdt_annotation_create" => {
            let id = str_field(inner, "annotation_id", kind)?;
            let t = target(model)?;
            model
                .gdt_create_annotation_as_recorded(solid, id, t, annotation()?)
                .map(|_| ())
                .map_err(|e| kernel_err(kind, &e))
        }
        "gdt_annotation_update" => {
            let id = str_field(inner, "annotation_id", kind)?;
            let t = target(model)?;
            model
                .gdt_update_annotation_as_recorded(solid, id, Some(t), annotation()?)
                .map(|_| ())
                .map_err(|e| kernel_err(kind, &e))
        }
        "gdt_annotation_delete" => {
            let id = str_field(inner, "annotation_id", kind)?;
            model
                .gdt_delete_annotation(solid, id)
                .map(|_| ())
                .map_err(|e| kernel_err(kind, &e))
        }
        other => Err(ReplayError::UnknownKind(other.to_string())),
    }
}

fn fallback_error(kind: &str) -> ReplayError {
    if kind.contains('.') {
        ReplayError::NonGeometryStale {
            kind: kind.to_string(),
            reason: "no B-Rep replay arm; the geometry is unaffected, the document record is stale"
                .to_string(),
        }
    } else {
        ReplayError::UnknownKind(kind.to_string())
    }
}

/// Pair the new ID(s) returned by the kernel call with the recorded
/// outputs. Most operations produce exactly one entity — the recorder
/// puts one ID in `outputs` — so a positional pairing is sufficient.
fn stamp_outputs(new_id: u64, recorded: &[u64], id_remap: &mut HashMap<u64, u64>) {
    if let Some(&recorded_id) = recorded.first() {
        id_remap.insert(recorded_id, new_id);
    }
}

/// The radii a fillet was made with.
///
/// From `edge_radii`, where there is one: per edge a number,
/// `{"linear": [start, end]}` or `{"stations": [[parameter, radius], ...]}`.
/// Else from the text `fillet_type`; a text naming edges names them as
/// `recorded` does (ids of when it was recorded), and `live` are the same edges
/// now. A radius given as a function is in neither, and is refused. A step
/// without the text has the one number `radius`.
fn recorded_fillet_type(
    kind: &str,
    inner: &Value,
    recorded: &[EdgeId],
    live: &[EdgeId],
) -> Result<FilletType, ReplayError> {
    let refuse = |reason: String| ReplayError::InvalidParameters {
        kind: kind.to_string(),
        reason,
    };
    let Some(radii) = inner.get("edge_radii").filter(|v| !v.is_null()) else {
        let Some(text) = inner.get("fillet_type").and_then(Value::as_str) else {
            let radius = inner.get("radius").and_then(Value::as_f64);
            return Ok(FilletType::Constant(radius.unwrap_or(1.0)));
        };
        let edges = EdgesThenAndNow {
            recorded,
            live,
            skipped: inner
                .get("skipped_edges")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|s| s.get("edge")?.as_u64()).collect())
                .unwrap_or_default(),
        };
        return match crate::blend_text::fillet(text) {
            Some(FilletType::PerEdgeConstant(m)) => edges.pair(m).map(FilletType::PerEdgeConstant),
            Some(FilletType::PerEdgeProfile(m)) => edges.pair(m).map(FilletType::PerEdgeProfile),
            other => other,
        }
        .ok_or_else(|| {
            refuse(format!(
                "the fillet was made with {text}, which does not say the radius of each of its edges"
            ))
        });
    };
    let profile = |v: &Value| -> Option<BlendRadius> {
        if let Some(r) = v.as_f64() {
            return Some(BlendRadius::Constant(r));
        }
        let pair = |v: &Value| match v.as_array()?.as_slice() {
            [a, b] => Some((a.as_f64()?, b.as_f64()?)),
            _ => None,
        };
        if let Some(ends) = v.get("linear") {
            let (start, end) = pair(ends)?;
            return Some(BlendRadius::Linear { start, end });
        }
        let stations = v.get("stations")?.as_array()?;
        stations
            .iter()
            .map(pair)
            .collect::<Option<Vec<_>>>()
            .map(BlendRadius::Variable)
    };
    let radii: Vec<BlendRadius> = radii
        .as_array()
        .and_then(|a| a.iter().map(profile).collect())
        .filter(|r: &Vec<BlendRadius>| r.len() == live.len())
        .ok_or_else(|| refuse("edge_radii must give one radius per edge".to_string()))?;
    let edges = live.iter().copied();
    let numbers: Option<Vec<f64>> = radii
        .iter()
        .map(|r| match r {
            BlendRadius::Constant(r) => Some(*r),
            _ => None,
        })
        .collect();
    Ok(match numbers {
        Some(numbers) => FilletType::PerEdgeConstant(edges.zip(numbers).collect()),
        None => FilletType::PerEdgeProfile(
            edges
                .zip(radii.into_iter().map(EdgeFilletProfile::Radius))
                .collect(),
        ),
    })
}

/// Whether the kernels that dropped edges in silence (before 2026-12-04) had
/// room for the round on `edge`: its radius no longer than the shortest edge
/// that meets it. This is the rule of that day, kept as it was: it says what is
/// in the old documents, not what can be built now.
fn legacy_fillet_had_room(model: &BRepModel, edge: EdgeId, fillet: &FilletType) -> bool {
    let radius = match fillet {
        FilletType::Constant(r) => *r,
        FilletType::Variable(a, b) => a.max(*b),
        FilletType::VariableStations(at) => at.iter().map(|&(_, r)| r).fold(0.0, f64::max),
        FilletType::PerEdgeConstant(radii) => match radii.get(&edge) {
            Some(r) => *r,
            None => return true,
        },
        FilletType::PerEdgeProfile(radii) => match radii.get(&edge) {
            Some(EdgeFilletProfile::Radius(r)) => r.max_value().max(0.0),
            Some(EdgeFilletProfile::Chord(_)) | None => return true,
        },
        FilletType::Function(_) | FilletType::Chord(_) => return true,
    };
    let Some(this) = model.edges.get(edge) else {
        return true;
    };
    let ends = [this.start_vertex, this.end_vertex];
    model
        .edges
        .iter()
        .filter(|(id, e)| {
            *id != edge && (ends.contains(&e.start_vertex) || ends.contains(&e.end_vertex))
        })
        .filter_map(|(_, e)| e.compute_arc_length(&model.curves, model.tolerance).ok())
        .all(|length| radius <= length)
}

/// Those of `edges` whose ends the kernels before 2026-12-04 could close. They
/// looked for the face an edge ends on by its outer loop alone, so the corner of a
/// pocket's mouth had none, and an edge rounded alone there was left out; what
/// that leaves alone at another corner goes the same way.
fn legacy_fillet_had_ends(model: &BRepModel, mut edges: Vec<EdgeId>) -> Vec<EdgeId> {
    let meets = |edge: EdgeId, vertex: VertexId| {
        let edge = model.edges.get(edge);
        edge.is_some_and(|e| e.start_vertex == vertex || e.end_vertex == vertex)
    };
    let closed_by_an_outer_loop = |edge: EdgeId, vertex: VertexId| {
        model.faces.iter().any(|(_, face)| {
            let holds = |l| model.loops.get(l).is_some_and(|l| l.edges.contains(&edge));
            let outer = model.loops.get(face.outer_loop);
            !face.all_loops().into_iter().any(holds)
                && outer.is_some_and(|l| l.edges.iter().any(|&e| meets(e, vertex)))
        })
    };
    loop {
        let kept: Vec<EdgeId> = edges
            .iter()
            .copied()
            .filter(|&edge| {
                let Some(e) = model.edges.get(edge) else {
                    return true;
                };
                e.start_vertex == e.end_vertex
                    || [e.start_vertex, e.end_vertex].into_iter().all(|v| {
                        edges.iter().any(|&o| o != edge && meets(o, v))
                            || closed_by_an_outer_loop(edge, v)
                    })
            })
            .collect();
        if kept.len() == edges.len() {
            return kept;
        }
        edges = kept;
    }
}

/// Leaves only the radii of `edges` in a fillet that gives one for each edge.
fn keep_radii_of(fillet: &mut FilletType, edges: &[EdgeId]) {
    match fillet {
        FilletType::PerEdgeConstant(m) => m.retain(|e, _| edges.contains(e)),
        FilletType::PerEdgeProfile(m) => m.retain(|e, _| edges.contains(e)),
        _ => {}
    }
}

/// The edges a step built, by the ids of when it was recorded and by today's,
/// and those it was asked for and did not build.
struct EdgesThenAndNow<'a> {
    recorded: &'a [EdgeId],
    live: &'a [EdgeId],
    skipped: Vec<u64>,
}

impl EdgesThenAndNow<'_> {
    /// `given` by today's ids, if it names each built edge and no edge the step
    /// does not account for.
    fn pair<T>(&self, mut given: HashMap<EdgeId, T>) -> Option<HashMap<EdgeId, T>> {
        let paired: HashMap<EdgeId, T> = self
            .recorded
            .iter()
            .zip(self.live)
            .map(|(then, &now)| Some((now, given.remove(then)?)))
            .collect::<Option<_>>()?;
        let accounted = given.keys().all(|&e| self.skipped.contains(&u64::from(e)));
        (accounted && paired.len() == self.live.len()).then_some(paired)
    }
}

/// The section a fillet was made with. A step from before there was a choice has
/// the ball's.
fn recorded_section(kind: &str, inner: &Value) -> Result<Section, ReplayError> {
    let refuse = |reason: String| ReplayError::InvalidParameters {
        kind: kind.to_string(),
        reason,
    };
    let name = match inner.get("section") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| refuse(format!("unknown section {v}")))?,
        ),
    };
    let number = |key: &str| inner.get(key).and_then(Value::as_f64);
    Section::from_parts(name, number("rho"), number("center_radius")).map_err(refuse)
}

/// The request a step was recorded as, whole; what else the record holds is
/// what was measured of the result.
fn from_whole<T: serde::de::DeserializeOwned>(kind: &str, inner: &Value) -> Result<T, ReplayError> {
    serde_json::from_value(inner.clone()).map_err(|e| ReplayError::InvalidParameters {
        kind: kind.to_string(),
        reason: e.to_string(),
    })
}

/// Whether a blend was held to the freeform faces beside it: one recorded
/// before that was measured was not, and is built as it was.
fn recorded_holds_freeform(inner: &Value) -> bool {
    inner
        .get("holds_freeform")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// What a fillet did with the face between its edges.
fn recorded_bridge(kind: &str, inner: &Value) -> Result<Bridge, ReplayError> {
    match inner.get("bridge") {
        None | Some(Value::Null) => Ok(Bridge::None),
        Some(v) => {
            v.as_str()
                .and_then(Bridge::named)
                .ok_or_else(|| ReplayError::InvalidParameters {
                    kind: kind.to_string(),
                    reason: format!("unknown bridge {v}"),
                })
        }
    }
}

/// The sort and sizes of a chamfer, from the text `chamfer_type`: the numbers
/// beside it were once written as the caller left them. A step without the text
/// has the one number `distance1`. A distance for every edge is in
/// `edge_distances`, in the order of `edges`.
fn recorded_chamfer_type(
    kind: &str,
    inner: &Value,
    edges: &[EdgeId],
) -> Result<ChamferType, ReplayError> {
    if let Some(own) = inner.get("edge_distances").filter(|v| !v.is_null()) {
        let own: Option<Vec<f64>> = own
            .as_array()
            .and_then(|a| a.iter().map(Value::as_f64).collect());
        return own
            .filter(|own| own.len() == edges.len())
            .map(|own| ChamferType::PerEdge(edges.iter().copied().zip(own).collect()))
            .ok_or_else(|| ReplayError::InvalidParameters {
                kind: kind.to_string(),
                reason: "edge_distances must give one distance per edge".to_string(),
            });
    }
    let Some(text) = inner.get("chamfer_type").and_then(Value::as_str) else {
        let distance = inner.get("distance1").and_then(Value::as_f64);
        return Ok(ChamferType::EqualDistance(distance.unwrap_or(1.0)));
    };
    crate::blend_text::chamfer(text).ok_or_else(|| ReplayError::InvalidParameters {
        kind: kind.to_string(),
        reason: format!("the chamfer was made with {text}, which is not a chamfer's sizes"),
    })
}

/// The face each edge's first distance is measured on: by its persistent id,
/// or by its id for a face that has none. Empty where both sides are alike.
///
/// An event from before the faces were recorded is refused where they matter.
fn recorded_first_faces(
    model: &BRepModel,
    kind: &str,
    inner: &Value,
    edges: &[EdgeId],
    sort: &ChamferType,
) -> Result<HashMap<EdgeId, FaceId>, ReplayError> {
    match sort {
        ChamferType::EqualDistance(_) | ChamferType::PerEdge(_) => return Ok(HashMap::new()),
        ChamferType::TwoDistances(a, b) if a == b => return Ok(HashMap::new()),
        _ => {}
    }
    let list = |key: &str| inner.get(key).and_then(Value::as_array);
    let ids = list("first_faces")
        .filter(|a| a.len() == edges.len())
        .ok_or_else(|| ReplayError::InvalidParameters {
            kind: kind.to_string(),
            reason: format!(
                "the chamfer was made with {sort:?}, and the face its first distance is \
                 measured on was not recorded for each edge"
            ),
        })?;
    let dangling = |entity: String| ReplayError::DanglingReference {
        kind: kind.to_string(),
        entity,
    };
    edges
        .iter()
        .enumerate()
        .map(|(i, &edge)| {
            let pid = list("first_face_pids")
                .and_then(|a| a.get(i)?.as_str()?.parse::<u128>().ok())
                .map(geometry_engine::primitives::persistent_id::PersistentId);
            let face = match pid {
                Some(pid) => model
                    .face_by_pid(pid)
                    .ok_or_else(|| dangling(format!("face-pid:{}", pid.as_u128())))?,
                None => ids[i]
                    .as_u64()
                    .and_then(|id| FaceId::try_from(id).ok())
                    .filter(|&f| model.faces.get(f).is_some())
                    .ok_or_else(|| dangling(format!("face:{}", ids[i])))?,
            };
            Ok((edge, face))
        })
        .collect()
}

/// The recorded fillet propagation (`format!("{:?}", options.propagation)`).
/// Absent — an event recorded before the key existed — is the kernel default
/// the original call ran with (`Tangent`); an unrecognised string is `None`
/// (the caller refuses the event rather than guessing).
fn parse_fillet_propagation(params: &Value) -> Option<PropagationMode> {
    match params.get("propagation") {
        None | Some(Value::Null) => Some(FilletOptions::default().propagation),
        Some(v) => match v.as_str()? {
            "None" => Some(PropagationMode::None),
            "Tangent" => Some(PropagationMode::Tangent),
            "Smooth" => Some(PropagationMode::Smooth),
            "All" => Some(PropagationMode::All),
            _ => None,
        },
    }
}

/// Recover a `SweepType` from its Debug-formatted string. Sweep records
/// use `format!("{:?}", options.sweep_type)` because `SweepOptions`
/// carries non-`Serialize` callback fields and cannot round-trip through
/// JSON directly. Unknown strings fall back to `Path` (the default).
fn parse_sweep_type(s: &str) -> SweepType {
    match s {
        "Path" => SweepType::Path,
        "MultiGuide" => SweepType::MultiGuide,
        "Rail" => SweepType::Rail,
        "BiRail" => SweepType::BiRail,
        _ => SweepType::Path,
    }
}

/// Recover a `SweepQuality` from its Debug string. Unknown → `Standard`.
fn parse_sweep_quality(s: &str) -> SweepQuality {
    match s {
        "Draft" => SweepQuality::Draft,
        "Standard" => SweepQuality::Standard,
        "High" => SweepQuality::High,
        _ => SweepQuality::Standard,
    }
}

/// Recover a `LoftType` from its Debug string. Unknown → `Linear`.
fn parse_loft_type(s: &str) -> LoftType {
    match s {
        "Linear" => LoftType::Linear,
        "Cubic" => LoftType::Cubic,
        "MinimalTwist" => LoftType::MinimalTwist,
        "Guided" => LoftType::Guided,
        _ => LoftType::Linear,
    }
}

/// Erase the `GeometryId` discriminant — see the matching kernel-side
/// helper in `topology_builder.rs`. Used here because `TopologyBuilder`
/// methods return typed `GeometryId` and the remap stores raw `u64`.
fn geometry_id_to_u64(id: GeometryId) -> u64 {
    match id {
        GeometryId::Face(i) => i as u64,
        GeometryId::Solid(i) => i as u64,
        GeometryId::Edge(i) => i as u64,
        GeometryId::Vertex(i) => i as u64,
    }
}

/// Parse a recorded entity reference (`"<kind>:<id>"` form, as emitted
/// by `geometry-engine/src/operations/recorder.rs::entity_ref`) and
/// return the numeric id when the kind matches. Pre-2026-05-10 events
/// recorded inputs as bare numeric `u64` values; for backward
/// compatibility we accept those too (the bare form has no kind tag,
/// so we trust the caller's positional contract).
///
/// Returning `None` for a kind mismatch lets call sites use
/// `filter_map` to drop entries of the wrong kind silently — useful
/// when `inputs[]` interleaves multiple kinds and only one is wanted
/// (e.g. fillet recording `[solid, edge, edge, ...]`).
fn parse_entity_ref(v: &Value, expected_kind: &str) -> Option<u64> {
    if let Some(s) = v.as_str() {
        let (kind, id) = s.split_once(':')?;
        if kind != expected_kind {
            return None;
        }
        id.parse::<u64>().ok()
    } else {
        v.as_u64()
    }
}

/// Parse a recorded `drawing:<uuid>` output reference into its UUID (#32). The
/// drawing registry keys on UUID, not the numeric kernel-id namespace the other
/// entity refs use, so it gets its own parser.
fn parse_drawing_ref(v: &Value) -> Option<uuid::Uuid> {
    let s = v.as_str()?;
    let id = s.strip_prefix("drawing:")?;
    uuid::Uuid::parse_str(id).ok()
}

/// Extract the numeric id from any recorded entity reference, ignoring
/// its kind. Used for `recorded_outputs` because `stamp_outputs` keys
/// the remap by the recorded id only — the kind is fixed by the kernel
/// call's return type at the matching site.
fn parse_any_entity_ref(v: &Value) -> Option<u64> {
    if let Some(s) = v.as_str() {
        let (_, id) = s.split_once(':')?;
        id.parse::<u64>().ok()
    } else {
        v.as_u64()
    }
}

/// Parse the recorded `edge_pids` array (aligned 1:1 with the fillet/chamfer
/// `inputs[1..]` edge list) into optional persistent-ids. #27: the kernel records
/// each referenced edge's PID (a decimal `u128` string) at authoring time; a
/// `null` marks an edge that had no PID (an older op output), for which replay
/// falls back to the transient remap. An unparseable entry is treated as `null`.
fn parse_recorded_edge_pids(
    inner: &Value,
) -> Vec<Option<geometry_engine::primitives::persistent_id::PersistentId>> {
    use geometry_engine::primitives::persistent_id::PersistentId;
    inner
        .get("edge_pids")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .map(|e| {
                    e.as_str()
                        .and_then(|s| s.parse::<u128>().ok())
                        .map(PersistentId)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Bind each edge a blend (fillet / chamfer) references to a LIVE `EdgeId`,
/// preferring the durable persistent-id recorded at authoring time (the Kripac
/// name) over the transient remap. #27 — closes the #64 slice-5 residual:
///
/// * When a recorded PID resolves via [`BRepModel::edge_by_pid`], that live edge
///   is used — so the blend FOLLOWS its edge by PID across a mould even if the
///   transient id would have named a different edge (primitive + boolean edges
///   now carry PIDs, which is what makes this reachable).
/// * When a recorded PID no longer resolves — the edge vanished OR a
///   topology-changing upstream mould silently RENUMBERED it (its neighbour
///   faces changed → a different canonical PID) — a typed
///   [`ReplayError::DanglingReference`] is raised naming the PID, so the rebuild
///   certificate reports `Dangling` instead of the blend binding a wrong edge
///   (a silent lie the whole-model soundness backstop only sometimes catches).
/// * An edge recorded WITHOUT a PID falls back to the transient remap + a
///   liveness check (the pre-#27 behaviour), preserving replay of older events.
fn bind_blend_edges(
    model: &BRepModel,
    kind: &str,
    remapped_edges: &[EdgeId],
    recorded_pids: &[Option<geometry_engine::primitives::persistent_id::PersistentId>],
) -> Result<Vec<EdgeId>, ReplayError> {
    let mut out = Vec::with_capacity(remapped_edges.len());
    for (i, &eid) in remapped_edges.iter().enumerate() {
        match recorded_pids.get(i).copied().flatten() {
            Some(pid) => match model.edge_by_pid(pid) {
                Some(live) => out.push(live),
                None => {
                    return Err(ReplayError::DanglingReference {
                        kind: kind.to_string(),
                        entity: format!("edge-pid:{}", pid.as_u128()),
                    });
                }
            },
            None => {
                if model.edges.get(eid).is_none() {
                    return Err(ReplayError::DanglingReference {
                        kind: kind.to_string(),
                        entity: format!("edge:{eid}"),
                    });
                }
                out.push(eid);
            }
        }
    }
    Ok(out)
}

/// The faces and edges an event's replay resolves by their RAW recorded
/// runtime id — as `face:<id>` / `edge:<id>` strings, in recorded order.
///
/// Replay threads ONE `id_remap` through a rebuild, and only solids are ever
/// stamped into it (`stamp_outputs` pairs the first output). A face or edge
/// reference therefore always takes `remap_id`'s fallback — the raw id the
/// kernel handed out when the event was first recorded — unless it carries a
/// durable persistent-id (fillet/chamfer edges with a recorded `edge_pids`
/// entry, which [`bind_blend_edges`] binds by PID instead). That fallback is
/// exact only when the replay allocates kernel ids in exactly the order the
/// recording model did. A caller replaying a SUBSET of what the recording
/// model executed (one branch of an interleaved multi-branch log) uses this to
/// refuse such an event instead of letting it bind a different face.
///
/// This mirrors the dispatch arms that resolve faces/edges through
/// `remap_id`: `extrude_face`, `revolve_face`, `transform_faces`,
/// `transform_edges`, `fillet_edges` / `chamfer_edges` (PID-less edges only),
/// `sweep_profile`, `loft_profiles` and `offset_solid` (its opened faces), plus
/// `datum_create_derived`, whose recorded `DatumSource` recipe names vertices,
/// edges and faces by raw id — the [`RAW_FACE_EDGE_ARMS`] list. The
/// structural test `raw_reference_mirrors_match_the_dispatch_arms` fails when
/// a dispatch arm gains a face/edge remap (or a recipe read) without being
/// listed there.
pub fn raw_topology_references(event: &TimelineEvent) -> Vec<String> {
    let Operation::Generic {
        command_type,
        parameters,
    } = &event.operation
    else {
        return Vec::new();
    };
    if !RAW_FACE_EDGE_ARMS.contains(&command_type.as_str()) {
        return Vec::new();
    }
    let inner = parameters.get("params").unwrap_or(parameters);
    let inputs: Vec<&Value> = parameters
        .get("inputs")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    let refs_of = |kind: &str, list: &[&Value]| -> Vec<String> {
        list.iter()
            .filter_map(|v| parse_entity_ref(v, kind))
            .map(|id| format!("{kind}:{id}"))
            .collect()
    };
    match command_type.as_str() {
        "extrude_face" | "revolve_face" => inner
            .get("face_id")
            .and_then(|v| v.as_f64())
            .map(|id| vec![format!("face:{}", id as u64)])
            .unwrap_or_default(),
        "transform_faces" | "offset_solid" => refs_of("face", &inputs),
        "transform_edges" | "sweep_profile" | "loft_profiles" => refs_of("edge", &inputs),
        "datum_create_derived" => ["vertex", "edge", "face"]
            .iter()
            .flat_map(|k| refs_of(k, &inputs))
            .collect(),
        "fillet_edges" | "chamfer_edges" => {
            let pids = parse_recorded_edge_pids(inner);
            inputs
                .iter()
                .skip(1)
                .filter_map(|v| parse_entity_ref(v, "edge"))
                .enumerate()
                .filter(|(i, _)| pids.get(*i).copied().flatten().is_none())
                .map(|(_, id)| format!("edge:{id}"))
                .chain(raw_first_faces(inner))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// The first faces of a chamfer that have no persistent id.
fn raw_first_faces(inner: &Value) -> Vec<String> {
    let list = |key: &str| {
        inner
            .get(key)
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
    };
    let pids = list("first_face_pids");
    list("first_faces")
        .iter()
        .enumerate()
        .filter(|(i, _)| pids.get(*i).is_none_or(Value::is_null))
        .map(|(_, id)| format!("face:{id}"))
        .collect()
}

/// The `dispatch_generic` arms that resolve a face or edge through
/// `remap_id` — exactly the kinds [`raw_topology_references`] handles. The
/// structural drift gate `raw_reference_mirrors_match_the_dispatch_arms`
/// compares this list with the arms of `dispatch_generic` that cast a
/// remapped id `as FaceId` / `as EdgeId`.
const RAW_FACE_EDGE_ARMS: &[&str] = &[
    "extrude_face",
    "revolve_face",
    "transform_faces",
    "transform_edges",
    "sweep_profile",
    "loft_profiles",
    "fillet_edges",
    "chamfer_edges",
    "offset_solid",
    "datum_create_derived",
];

/// The `params` keys under which `dispatch_generic` arms (and
/// [`rederive_part_drawing`]) read a recorded SOLID id. The structural drift
/// gate checks every `num_field(inner, "<key>", kind)? as u64` read in an arm
/// that casts `as SolidId` against this list (plus `face_id`, a face).
const SOLID_PARAM_KEYS: &[&str] = &[
    "solid_a",
    "solid_b",
    "solid_id",
    "source_solid_id",
    "target",
];

/// The recorded solid ids an event's replay takes as INPUT: every
/// [`SOLID_PARAM_KEYS`] value in its `params`, every id in its `solids` (a
/// boolean of many), and every `solid:<id>` in its recorded `inputs`. Replay resolves each through `id_remap`, which holds
/// only solids some EARLIER replayed event produced; any other id takes the
/// raw fallback and binds whatever solid now carries that number. A caller
/// replaying a history uses this with [`recorded_solid_outputs`] to refuse an
/// event whose solid input that history never produced.
pub fn recorded_solid_inputs(event: &TimelineEvent) -> Vec<u64> {
    let Operation::Generic { parameters, .. } = &event.operation else {
        return Vec::new();
    };
    let inner = parameters.get("params").unwrap_or(parameters);
    let mut ids: Vec<u64> = SOLID_PARAM_KEYS
        .iter()
        .filter_map(|key| inner.get(*key).and_then(|v| v.as_f64()))
        .map(|id| id as u64)
        .collect();
    if let Some(solids) = inner.get("solids").and_then(|v| v.as_array()) {
        ids.extend(solids.iter().filter_map(Value::as_u64));
    }
    if let Some(inputs) = parameters.get("inputs").and_then(|v| v.as_array()) {
        ids.extend(inputs.iter().filter_map(|v| parse_entity_ref(v, "solid")));
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// The recorded solid ids an event PRODUCED — every `solid:<id>` in its
/// recorded `outputs` (the ids `stamp_outputs` maps on replay).
pub fn recorded_solid_outputs(event: &TimelineEvent) -> Vec<u64> {
    let Operation::Generic { parameters, .. } = &event.operation else {
        return Vec::new();
    };
    parameters
        .get("outputs")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| parse_entity_ref(v, "solid"))
                .collect()
        })
        .unwrap_or_default()
}

/// [`ReplayBoundary::kind`] of an event that addresses a face or edge by its
/// raw recorded kernel id after an event outside the replayed history ran in
/// the same runtime model.
pub const INTERLEAVED_FOREIGN_HISTORY: &str = "interleaved_foreign_history";

/// [`ReplayBoundary::kind`] of an event whose recorded solid input no earlier
/// event of the replayed history produced.
pub const FOREIGN_SOLID_INPUT: &str = "foreign_solid_input";

/// The first event of a history that a replay of that history ALONE cannot
/// reproduce faithfully: its sequence number, a stable kind
/// ([`INTERLEAVED_FOREIGN_HISTORY`] / [`FOREIGN_SOLID_INPUT`]) and a reason
/// naming the reference that cannot be bound.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ReplayBoundary {
    /// Sequence number of the refused event.
    pub sequence: u64,
    /// Stable machine-readable kind.
    pub kind: String,
    /// Plain-language reason naming the unbindable reference.
    pub reason: String,
}

/// Record kinds whose replay touches no kernel id counter: a sketch op
/// (`csketch_*`, replayed with nil model effect), a display name or colour
/// bound to an existing solid. Their handlers record them directly, without
/// the model's allocation cursor.
const ALLOCATES_NOTHING: &[&str] = &["set_name", "set_color"];

/// Whether `event` is a geometry step recorded without an allocation cursor
/// (a step from before document-stable ids). Document-level records
/// (dotted kinds: drawings, labels, assemblies), `param.*` metadata and the
/// part graph's targets allocate no kernel ids, so they shift nothing.
fn allocates_unstamped(event: &TimelineEvent) -> bool {
    let Operation::Generic { command_type, .. } = &event.operation else {
        return false;
    };
    !command_type.contains('.')
        && !crate::mould::is_param_meta(command_type)
        && !crate::part_graph_projection::is_part_graph_kind(command_type)
        && !ALLOCATES_NOTHING.contains(&command_type.as_str())
        && !command_type.starts_with("csketch_")
        // A cursor in a pinned part's numbering restores nothing in the
        // document's model this guard is about.
        && recorded_allocation(event)
            .filter(|facet| facet.space.is_none())
            .is_none()
}

/// Where the first event of a subset replay sits that its history alone
/// cannot reproduce — or `None` when every event of `history` binds only
/// what `history` itself produced.
///
/// A replay resolves recorded ids through ONE `id_remap` that holds only the
/// solids earlier replayed events produced; every other reference takes the
/// raw recorded number and binds whatever the rebuilt model now carries
/// under it. Two cases are therefore refused instead of replayed wrong:
///
/// * [`INTERLEAVED_FOREIGN_HISTORY`] — an event that addresses a face or edge
///   by its raw recorded id ([`raw_topology_references`]) AFTER
///   `first_foreign`, the earliest event outside this history that ran in
///   the same runtime model. That event allocated kernel ids the replay will
///   not allocate, so the raw number now names a different face.
/// * [`FOREIGN_SOLID_INPUT`] — an event whose recorded solid input
///   ([`recorded_solid_inputs`]) no earlier event of `history` produced
///   ([`recorded_solid_outputs`]). `producer_outside(solid, before)` names
///   the latest event below sequence `before` that did produce it, when one
///   exists outside the history.
///
/// `history` must be in ascending sequence order. Both the durability boot
/// replay and the runtime subset replays (branch switch, undo/redo) call
/// this, so every replay of a subset of what the recording model executed
/// refuses the same events for the same reasons.
pub fn subset_replay_boundary<F>(
    history: &[TimelineEvent],
    first_foreign: Option<(u64, crate::types::BranchId)>,
    producer_outside: F,
) -> Option<ReplayBoundary>
where
    F: Fn(u64, u64) -> Option<(u64, crate::types::BranchId)>,
{
    let interleave_break = first_foreign.and_then(|(foreign_seq, foreign_branch)| {
        // A step that carries its allocation cursor replays onto exactly the
        // ids it recorded, whatever ran in between (document-stable ids): the
        // foreign events shift nothing while every geometry step since them
        // is stamped. The first UNSTAMPED geometry step after them (a legacy
        // record) re-allocates from a shifted counter, and from there on a
        // raw reference cannot be reproduced.
        let mut shifted = false;
        history
            .iter()
            .filter(|e| e.sequence_number > foreign_seq)
            .find_map(|e| {
                shifted |= allocates_unstamped(e);
                let refs = raw_topology_references(e);
                (shifted && !refs.is_empty()).then(|| ReplayBoundary {
                    sequence: e.sequence_number,
                    kind: INTERLEAVED_FOREIGN_HISTORY.to_string(),
                    reason: format!(
                        concat!(
                            "event at sequence {} addresses {} by its raw recorded kernel ",
                            "id, but branch {} recorded sequence {} into the same runtime ",
                            "model before it; replaying this branch alone shifts kernel ",
                            "ids, so the reference cannot be reproduced and is refused"
                        ),
                        e.sequence_number,
                        refs.join(", "),
                        foreign_branch,
                        foreign_seq
                    ),
                })
            })
    });
    let solid_break = {
        let mut produced: std::collections::HashSet<u64> = std::collections::HashSet::new();
        let mut found = None;
        for event in history {
            let missing = recorded_solid_inputs(event)
                .into_iter()
                .find(|id| !produced.contains(id));
            if let Some(solid) = missing {
                let origin = match producer_outside(solid, event.sequence_number) {
                    Some((seq, branch)) => format!(
                        "it was produced by sequence {} on branch {}, outside this history",
                        seq, branch
                    ),
                    None => "no persisted event produced it".to_string(),
                };
                found = Some(ReplayBoundary {
                    sequence: event.sequence_number,
                    kind: FOREIGN_SOLID_INPUT.to_string(),
                    reason: format!(
                        concat!(
                            "event at sequence {} takes solid:{} as input, but no earlier ",
                            "event in this branch's history produced it ({}); replay would ",
                            "bind whatever solid carries that number, so it is refused"
                        ),
                        event.sequence_number, solid, origin
                    ),
                });
                break;
            }
            produced.extend(recorded_solid_outputs(event));
        }
        found
    };
    [interleave_break, solid_break]
        .into_iter()
        .flatten()
        .min_by_key(|b| b.sequence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Author, EventId, EventMetadata};
    use chrono::Utc;
    use uuid::Uuid;

    /// The NIST CTC 01 pentagon (0,0),(100,0),(100,80),(90,90),(0,90), 50
    /// thick, built straight in the kernel; returns the model, the solid and
    /// its five vertical edges in profile order. R20 fits the three right-
    /// angle corners; the two at the ends of the 14.1 mm side share one round,
    /// which kernels before 2026-12-04 could not make and left out.
    fn ctc01_pentagon() -> (BRepModel, SolidId, Vec<EdgeId>) {
        use geometry_engine::math::Tolerance;
        use geometry_engine::operations::extrude::extrude_polygon;
        let corners = [
            (0.0, 0.0),
            (100.0, 0.0),
            (100.0, 80.0),
            (90.0, 90.0),
            (0.0, 90.0),
        ];
        let mut m = BRepModel::new();
        let pts: Vec<Point3> = corners
            .iter()
            .map(|&(x, y)| Point3::new(x, y, 0.0))
            .collect();
        let s = extrude_polygon(
            &mut m,
            &pts,
            ExtrudeOptions {
                direction: Vector3::Z,
                distance: 50.0,
                ..ExtrudeOptions::default()
            },
            Tolerance::default(),
        )
        .expect("prism");
        let mut vertical = Vec::new();
        for &(x, y) in &corners {
            let on = |p: [f64; 3]| (p[0] - x).abs() < 1e-6 && (p[1] - y).abs() < 1e-6;
            let hit: Vec<EdgeId> = m
                .edges
                .iter()
                .filter(|(_, e)| {
                    let a = m.vertices.get(e.start_vertex).map(|v| v.position);
                    let b = m.vertices.get(e.end_vertex).map(|v| v.position);
                    matches!((a, b), (Some(a), Some(b)) if on(a) && on(b))
                })
                .map(|(id, _)| id)
                .collect();
            assert_eq!(hit.len(), 1);
            vertical.push(hit[0]);
        }
        (m, s, vertical)
    }

    fn ctc01_fillet_event(solid: SolidId, edges: &[EdgeId], extra: Value) -> TimelineEvent {
        let mut params = serde_json::json!({
            "solid_id": solid,
            "fillet_type": "Constant(20.0)",
            "radius": 20.0,
            "propagation": "None",
        });
        if let (Some(p), Some(x)) = (params.as_object_mut(), extra.as_object()) {
            for (k, v) in x {
                p.insert(k.clone(), v.clone());
            }
        }
        let mut inputs = vec![format!("solid:{solid}")];
        inputs.extend(edges.iter().map(|e| format!("edge:{e}")));
        mk_event(
            "fillet_edges",
            serde_json::json!({ "params": params, "inputs": inputs, "outputs": [format!("solid:{solid}")] }),
        )
    }

    /// An event recorded BEFORE fillets reported what they built lists every
    /// requested edge, and that kernel built only the buildable ones. Its
    /// replay rebuilds exactly that: the three R20 corners, not a refusal.
    /// Mutation proof: let `legacy_fillet_had_room` say yes to every edge and
    /// the old document opens with a fourth round it never had.
    #[test]
    fn a_legacy_fillet_event_replays_the_edges_its_kernel_built() {
        let (mut m, s, edges) = ctc01_pentagon();
        let before = m.calculate_solid_volume(s).expect("volume");
        let ev = ctc01_fillet_event(s, &edges, serde_json::json!({}));
        apply_event(
            &mut m,
            &mut AssemblyStore::default(),
            &ev,
            &mut HashMap::new(),
        )
        .expect("the legacy event replays what it built");
        let loss = 3.0 * 400.0 * (1.0 - std::f64::consts::FRAC_PI_4) * 50.0;
        let after = m.calculate_solid_volume(s).expect("volume");
        assert!(
            (after - (before - loss)).abs() < 1e-3 * before,
            "three R20 corners: {after} vs {}",
            before - loss
        );
    }

    /// The kernel of that day left out the uprights of a pocket when it rounded
    /// what it could: they end on an inner loop of the face above. Its document
    /// opens with them sharp, though today's kernel rounds them.
    /// Mutation proof: let `legacy_fillet_had_ends` keep every edge.
    #[test]
    fn a_legacy_fillet_event_leaves_a_pockets_uprights_sharp() {
        use geometry_engine::math::Tolerance;
        use geometry_engine::operations::extrude::{
            extrude_profile_regions, ProfileLoop, ProfileRegion,
        };
        let square = |a: f64, b: f64| ProfileLoop::Polygon(vec![[a, a], [b, a], [b, b], [a, b]]);
        let region = ProfileRegion {
            outer: square(0.0, 200.0),
            holes: vec![square(60.0, 140.0)],
        };
        let mut m = BRepModel::new();
        let s = extrude_profile_regions(
            &mut m,
            Point3::ORIGIN,
            Vector3::X,
            Vector3::Y,
            &[region],
            50.0,
            None,
            Tolerance::default(),
        )
        .expect("a plate with a pocket");
        let edges: Vec<EdgeId> = m
            .edges
            .iter()
            .filter(|(_, e)| {
                let at = |v| m.vertices.get_position(v).expect("a vertex");
                let (a, b) = (at(e.start_vertex), at(e.end_vertex));
                (a[2] - b[2]).abs() > 1.0
            })
            .map(|(id, _)| id)
            .collect();
        assert_eq!(edges.len(), 8);
        let before = m.calculate_solid_volume(s).expect("volume");
        let replayed = |m: &mut BRepModel, extra| {
            let ev = ctc01_fillet_event(s, &edges, extra);
            let mut store = AssemblyStore::default();
            apply_event(m, &mut store, &ev, &mut HashMap::new()).expect("it replays");
            m.calculate_solid_volume(s).expect("volume")
        };
        let corner = 400.0 * (1.0 - std::f64::consts::FRAC_PI_4) * 50.0;
        let skip = serde_json::json!({ "graceful_corner_skip": true });
        let then = replayed(&mut m, skip);
        assert!((then - (before - 4.0 * corner)).abs() < 1e-3, "{then}");
    }

    /// A REPORTED event (it carries `skipped_edges`) names only built edges;
    /// one that names an edge the kernel cannot build is refused, never
    /// quietly reduced. And the recorded propagation is read: a value the
    /// arm does not know is refused, typed, rather than replaced by the
    /// kernel default (mutation: ignore the key, and the bogus value
    /// replays).
    #[test]
    fn a_reported_fillet_event_is_held_to_its_edges_and_its_propagation() {
        // R60 at both ends of the 90 mm side: no room, and nothing to round over.
        let (mut m, s, edges) = ctc01_pentagon();
        let ev = ctc01_fillet_event(
            s,
            &[edges[0], edges[4]],
            serde_json::json!({
                "skipped_edges": [], "fillet_type": "Constant(60.0)", "radius": 60.0
            }),
        );
        let err = apply_event(
            &mut m,
            &mut AssemblyStore::default(),
            &ev,
            &mut HashMap::new(),
        )
        .expect_err("an unbuildable edge in a reported event is refused");
        assert!(err.to_string().contains("cannot be built"), "{err}");

        let (mut m, s, edges) = ctc01_pentagon();
        let ev = ctc01_fillet_event(
            s,
            &[edges[0]],
            serde_json::json!({ "skipped_edges": [], "propagation": "Sideways" }),
        );
        let err = apply_event(
            &mut m,
            &mut AssemblyStore::default(),
            &ev,
            &mut HashMap::new(),
        )
        .expect_err("an unknown propagation is refused");
        assert!(
            matches!(err, ReplayError::InvalidParameters { .. }),
            "{err:?}"
        );
        assert_eq!(
            parse_fillet_propagation(&serde_json::json!({ "propagation": "None" })),
            Some(PropagationMode::None)
        );
        assert_eq!(
            parse_fillet_propagation(&serde_json::json!({})),
            Some(PropagationMode::Tangent),
            "an event recorded before the key existed ran with the default"
        );
    }

    fn mk_event(kind: &str, params: Value) -> TimelineEvent {
        TimelineEvent {
            id: EventId(Uuid::new_v4()),
            sequence_number: 0,
            timestamp: Utc::now(),
            author: Author::System,
            operation: Operation::Generic {
                command_type: kind.to_string(),
                parameters: params,
            },
            inputs: Default::default(),
            outputs: Default::default(),
            metadata: EventMetadata::default(),
        }
    }

    fn mk_box(seq: u64, edge: f64, output: u64) -> TimelineEvent {
        let mut e = mk_event(
            "create_box_3d",
            serde_json::json!({
                "params": { "Create3D": {
                    "primitive_type": "box",
                    "parameters": { "width": edge, "height": edge, "depth": edge },
                    "timestamp": 0
                }},
                "inputs": [], "outputs": [format!("solid:{output}")]
            }),
        );
        e.sequence_number = seq;
        e
    }

    /// A clear recorded BEFORE document-stable ids (no allocation cursor) was
    /// made by a model that restarted its numbering at zero there, so every
    /// step after it recorded ids from zero. Replaying it must restart the
    /// numbering too: kept counters hand the next box solid 1 and face 6,
    /// and a later step naming solid 0 or face 0..5 binds nothing (the stored
    /// 569-step document quarantined at step 465, "solid_id=33 not found",
    /// after its third clear; 2026-12-11).
    ///
    /// Mutation: replay every clear with kept counters -> RED.
    #[test]
    fn a_legacy_clear_restarts_the_numbering_as_its_recording_model_did() {
        let first = mk_box(0, 10.0, 0);
        let mut delete = mk_event(
            "delete_solid",
            serde_json::json!({ "params": { "solid_id": 0 }, "inputs": ["solid:0"], "outputs": [] }),
        );
        delete.sequence_number = 1;
        let mut clear = mk_event("clear_geometry", serde_json::json!({ "params": {} }));
        clear.sequence_number = 2;
        let second = mk_box(3, 4.0, 0);

        let mut m = BRepModel::new();
        let outcome = rebuild_model_from_events(&mut m, &[first, delete, clear, second]);
        assert_eq!(outcome.events_skipped, 0, "{:?}", outcome.first_failure);
        let solids: Vec<u32> = m.solids.iter().map(|(id, _)| id).collect();
        assert_eq!(
            solids,
            vec![0],
            "the box after the clear is solid 0, as recorded"
        );
        assert!(m.faces.get(0).is_some(), "and owns face 0 again");
    }

    /// DURABILITY Slice 1.2 anti-silent-no-op pin (item 4): a legacy
    /// `revolve_face` event names an INTERNAL profile face (`face_id`) that was
    /// never emitted as a recorded output — so it is not in `id_remap`. Even
    /// when a live face with that numeric id EXISTS (here the box owns faces
    /// 0..=5), replaying must NOT revolve that unrelated face: it must fail loud
    /// as a `Dangling` break so boot quarantines honestly instead of serving a
    /// silent wrong-solid.
    ///
    /// Mutation proof: delete the `id_remap.contains_key(&face_raw)` guard in the
    /// `revolve_face` arm and this regresses — the kernel revolves the box's
    /// face 3 (a coincidental success, or a `KernelError` that is not `Dangling`),
    /// so `first_break` is either None or a non-Dangling verdict and both asserts
    /// below fail.
    #[test]
    fn legacy_revolve_face_event_dangles_never_revolves_a_coincidental_face() {
        // seq 0: a box (owns faces 0..=5, none of them a recorded output).
        let mut boxx = mk_event(
            "create_box_3d",
            serde_json::json!({
                "params": { "Create3D": {
                    "primitive_type": "box",
                    "parameters": { "width": 20.0, "height": 20.0, "depth": 20.0 },
                    "timestamp": 0
                }},
                "inputs": [], "outputs": ["solid:1"]
            }),
        );
        boxx.sequence_number = 0;

        // seq 1: a pre-1.2 `revolve_face` naming face 3 — a real box face, but
        // never a recorded output, so unreplayable by construction.
        let mut rev = mk_event(
            "revolve_face",
            serde_json::json!({
                "params": {
                    "face_id": 3,
                    "axis_origin": [0.0, 0.0, 0.0],
                    "axis_direction": [0.0, 0.0, 1.0],
                    "angle": std::f64::consts::TAU,
                    "pitch": 0.0,
                    "segments": 32,
                    "cap_ends": true
                },
                "inputs": ["face:3"], "outputs": ["solid:2"]
            }),
        );
        rev.sequence_number = 1;

        let events = vec![boxx, rev];
        let (_model, cert) = crate::rebuild_certificate::certify_rebuild(&events, None);

        let first = cert
            .first_break()
            .expect("the unreplayable revolve_face must be a break, never a silent success");
        assert_eq!(
            first.kind, "revolve_face",
            "the break must be attributed to the revolve_face event; got {first:?}"
        );
        assert!(
            matches!(
                first.status,
                crate::rebuild_certificate::FeatureStatus::Dangling { .. }
            ),
            "a revolve_face whose face id was never a recorded output must DANGLE (not \
             revolve a coincidentally-numbered live face); got {:?}",
            first.status
        );
        assert!(
            !cert.is_sound(),
            "a dangling revolve_face taints the rebuild soundness"
        );
    }

    #[test]
    fn replay_create_box_3d() {
        let mut model = BRepModel::new();
        let event = mk_event(
            "create_box_3d",
            serde_json::json!({
                "params": {
                    "Create3D": {
                        "primitive_type": "box",
                        "parameters": {
                            "width": 10.0,
                            "height": 20.0,
                            "depth": 30.0
                        },
                        "timestamp": 0
                    }
                },
                "inputs": [],
                "outputs": [42]
            }),
        );
        let outcome = rebuild_model_from_events(&mut model, &[event]);
        assert_eq!(outcome.events_applied, 1);
        assert_eq!(outcome.events_skipped, 0);
        assert!(model.solids.len() >= 1, "expected at least one solid");
        // Recorded output 42 should be remapped to whatever solid index
        // the fresh model assigned.
        assert!(outcome.id_remap.contains_key(&42));
    }

    #[test]
    fn replay_create_sphere_then_cylinder_remap() {
        let mut model = BRepModel::new();
        let events = vec![
            mk_event(
                "create_sphere_3d",
                serde_json::json!({
                    "params": {
                        "Create3D": {
                            "primitive_type": "sphere",
                            "parameters": {
                                "center_x": 0.0, "center_y": 0.0, "center_z": 0.0,
                                "radius": 5.0
                            },
                            "timestamp": 0
                        }
                    },
                    "inputs": [],
                    "outputs": [0]
                }),
            ),
            mk_event(
                "create_cylinder_3d",
                serde_json::json!({
                    "params": {
                        "Create3D": {
                            "primitive_type": "cylinder",
                            "parameters": {
                                "base_x": 0.0, "base_y": 0.0, "base_z": 0.0,
                                "axis_x": 0.0, "axis_y": 0.0, "axis_z": 1.0,
                                "radius": 2.0, "height": 10.0
                            },
                            "timestamp": 0
                        }
                    },
                    "inputs": [],
                    "outputs": [1]
                }),
            ),
        ];
        let outcome = rebuild_model_from_events(&mut model, &events);
        assert_eq!(outcome.events_applied, 2);
        assert!(model.solids.len() >= 2);
    }

    #[test]
    fn assembly_events_rebuild_documents() {
        // RED → GREEN for the §2.3.2 replay lie (kinematic-assembly campaign,
        // Slice 1, defect c): `assembly.*` events were recorded into the same
        // timeline as kernel ops but replay dispatched only BRep kinds — every
        // assembly event died as `UnknownKind` and NO assembly state was ever
        // reconstructed. Assemblies were not event-sourced.
        //
        // Pre-fix signature (captured 2026-07-17, HEAD 45d8ffee):
        //   events_applied = 0, events_skipped = 3, assemblies empty.
        let mut model = BRepModel::new();
        let assembly_id = Uuid::new_v4();
        let instance_id = Uuid::new_v4();
        let part_id = Uuid::new_v4();
        let identity = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let moved = [
            [1.0, 0.0, 0.0, 7.0],
            [0.0, 1.0, 0.0, 8.0],
            [0.0, 0.0, 1.0, 9.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let events = vec![
            mk_event(
                "assembly.create",
                serde_json::json!({
                    "params": { "name": "rig", "assembly_id": assembly_id },
                    "inputs": [], "outputs": [format!("assembly:{assembly_id}")]
                }),
            ),
            mk_event(
                "assembly.add_instance",
                serde_json::json!({
                    "params": {
                        "assembly_id": assembly_id,
                        "instance_id": instance_id,
                        "part_id": part_id,
                        "transform": identity,
                        "name": "wheel",
                        "color": [10, 20, 30]
                    },
                    "inputs": [], "outputs": []
                }),
            ),
            mk_event(
                "assembly.transform_instance",
                serde_json::json!({
                    "params": {
                        "assembly_id": assembly_id,
                        "instance_id": instance_id,
                        "transform": moved
                    },
                    "inputs": [], "outputs": []
                }),
            ),
        ];
        let outcome = rebuild_model_from_events(&mut model, &events);
        assert_eq!(
            outcome.events_skipped, 0,
            "assembly events must REPLAY, not die as UnknownKind"
        );
        assert_eq!(outcome.events_applied, 3);
        let rebuilt = outcome
            .assemblies
            .get(&assembly_id)
            .unwrap_or_else(|| panic!("assembly {assembly_id} must be reconstructed"));
        assert_eq!(rebuilt.name, "rig");
        assert_eq!(rebuilt.instance_count(), 1);
        let inst = &rebuilt.instances()[0];
        assert_eq!(inst.id.0, instance_id, "instance id must be replay-stable");
        assert_eq!(inst.part_id, part_id);
        assert_eq!(inst.name.as_deref(), Some("wheel"));
        assert_eq!(inst.color, Some([10, 20, 30]));
        assert!((inst.transform[(0, 3)] - 7.0).abs() < 1e-12);
        assert!((inst.transform[(1, 3)] - 8.0).abs() < 1e-12);
        assert!((inst.transform[(2, 3)] - 9.0).abs() < 1e-12);
    }

    #[test]
    fn assembly_remove_and_delete_replay() {
        // Companion coverage for the defect-c fix: instance removal and
        // assembly deletion are part of the event-sourced lifecycle too.
        let mut model = BRepModel::new();
        let a1 = Uuid::new_v4();
        let a2 = Uuid::new_v4();
        let inst = Uuid::new_v4();
        let part = Uuid::new_v4();
        let identity = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let events = vec![
            mk_event(
                "assembly.create",
                serde_json::json!({ "params": { "name": "keep", "assembly_id": a1 } }),
            ),
            mk_event(
                "assembly.create",
                serde_json::json!({ "params": { "name": "drop", "assembly_id": a2 } }),
            ),
            mk_event(
                "assembly.add_instance",
                serde_json::json!({ "params": {
                    "assembly_id": a1, "instance_id": inst, "part_id": part,
                    "transform": identity, "name": null, "color": null
                } }),
            ),
            mk_event(
                "assembly.remove_instance",
                serde_json::json!({ "params": { "assembly_id": a1, "instance_id": inst } }),
            ),
            mk_event(
                "assembly.delete",
                serde_json::json!({ "params": { "assembly_id": a2 } }),
            ),
        ];
        let outcome = rebuild_model_from_events(&mut model, &events);
        assert_eq!(outcome.events_skipped, 0);
        assert_eq!(outcome.events_applied, 5);
        let kept = outcome.assemblies.get(&a1);
        assert!(kept.is_some_and(|a| a.instance_count() == 0));
        assert!(
            outcome.assemblies.get(&a2).is_none(),
            "deleted assembly stays deleted"
        );
    }

    #[test]
    fn legacy_assembly_create_from_outputs_ref() {
        // Backwards compatibility: pre-slice-1 `assembly.create` events (the
        // legacy mate-centric surface) carried only `{name}` in params, with
        // the id in the outputs ref. Old timelines must keep replaying — the
        // shell document is reconstructed from the outputs fallback.
        let mut model = BRepModel::new();
        let id = Uuid::new_v4();
        let event = mk_event(
            "assembly.create",
            serde_json::json!({
                "params": { "name": "legacy" },
                "inputs": [], "outputs": [format!("assembly:{id}")]
            }),
        );
        let outcome = rebuild_model_from_events(&mut model, &[event]);
        assert_eq!(outcome.events_skipped, 0);
        assert!(outcome
            .assemblies
            .get(&id)
            .is_some_and(|a| a.name == "legacy"));
    }

    #[test]
    fn dotted_nongeometry_kind_is_nongeometrystale_not_unknown() {
        // A non-geometry, document-level event (the LIVE-bug kind) has no B-Rep
        // replay arm — it must surface as the typed `NonGeometryStale`, NOT the
        // `UnknownKind` that a genuinely-unrecognised GEOMETRY op gets.
        let mut model = BRepModel::new();
        let mut assemblies = AssemblyStore::default();
        let mut remap = HashMap::new();
        let drawing = mk_event(
            "drawing.create_from_part",
            serde_json::json!({"params": {}, "inputs": [], "outputs": []}),
        );
        match apply_event(&mut model, &mut assemblies, &drawing, &mut remap) {
            Err(ReplayError::NonGeometryStale { kind, .. }) => {
                assert_eq!(kind, "drawing.create_from_part");
            }
            other => {
                panic!("expected NonGeometryStale for a dotted non-geometry kind, got {other:?}")
            }
        }
        // A non-dotted unrecognised kind is a genuine geometry replay failure.
        let bogus = mk_event(
            "totally_made_up_kind",
            serde_json::json!({"params": {}, "inputs": [], "outputs": []}),
        );
        match apply_event(&mut model, &mut assemblies, &bogus, &mut remap) {
            Err(ReplayError::UnknownKind(_)) => {}
            other => panic!("expected UnknownKind for a non-dotted unknown kind, got {other:?}"),
        }
    }

    #[test]
    fn unknown_kind_is_skipped_not_panic() {
        let mut model = BRepModel::new();
        let event = mk_event(
            "totally_made_up_kind",
            serde_json::json!({"params": {}, "inputs": [], "outputs": []}),
        );
        let outcome = rebuild_model_from_events(&mut model, &[event]);
        assert_eq!(outcome.events_applied, 0);
        assert_eq!(outcome.events_skipped, 1);
    }

    // ---- #11 slice 40-G: replay-driven persistent-id lineage ----

    fn box_event(width: f64, seq: u64) -> TimelineEvent {
        let mut e = mk_event(
            "create_box_3d",
            serde_json::json!({
                "params": { "Create3D": {
                    "primitive_type": "box",
                    "parameters": { "width": width, "height": 10.0, "depth": 10.0 },
                    "timestamp": 0
                }},
                "inputs": [],
                "outputs": [0]
            }),
        );
        e.sequence_number = seq;
        e
    }

    fn only_solid(m: &BRepModel) -> SolidId {
        m.solids.iter().next().map(|(id, _)| id).expect("one solid")
    }

    /// The planar face of `solid` whose outward normal points along `nz`·Z.
    fn face_along_z(m: &BRepModel, solid: SolidId, nz: f64) -> FaceId {
        use geometry_engine::primitives::surface::Plane;
        let s = m.solids.get(solid).expect("solid");
        let shell = m.shells.get(s.outer_shell).expect("shell");
        shell
            .faces
            .iter()
            .copied()
            .find(|&f| {
                let face = m.faces.get(f).expect("face");
                m.surfaces
                    .get(face.surface_id)
                    .and_then(|s| s.as_any().downcast_ref::<Plane>())
                    .is_some_and(|p| (p.normal * face.orientation.sign()).z * nz > 0.99)
            })
            .expect("a face along Z")
    }

    fn gdt_event(kind: &str, seq: u64, params: Value) -> TimelineEvent {
        let mut e = mk_event(
            kind,
            serde_json::json!({ "params": params, "inputs": [], "outputs": [] }),
        );
        e.sequence_number = seq;
        e
    }

    /// GD&T edits replay into the model through the mediators that recorded
    /// them — so a prefix replay (what undo does) holds the earlier state —
    /// and a history without any GD&T event replays exactly as before.
    /// Written with the `gdt_*` arms (no separate RED run: before them the
    /// GD&T vocabulary it uses did not exist); the end-to-end RED is the
    /// restart / undo tests in `api-server` `gdt_history_tests`.
    #[test]
    fn gdt_edits_replay_into_the_model_and_a_history_without_them_is_unchanged() {
        use geometry_engine::gdt::edit::pid_hex;
        use geometry_engine::gdt::model::Annotation;

        let base = vec![box_event(10.0, 1)];
        let mut plain = BRepModel::new();
        let out = rebuild_model_from_events(&mut plain, &base);
        assert_eq!(out.events_skipped, 0);
        assert!(plain.drf.is_empty() && plain.gdt.is_empty());
        let s = only_solid(&plain);
        let bottom = plain.face_pid(face_along_z(&plain, s, -1.0)).expect("pid");
        let top = plain.face_pid(face_along_z(&plain, s, 1.0)).expect("pid");

        let parallel = |tol: f64| {
            serde_json::to_value(Annotation::Geometric(
                geometry_engine::gdt::model::FeatureControlFrame::orientation(
                    geometry_engine::gdt::model::GeometricCharacteristic::Parallelism,
                    tol,
                    "A",
                ),
            ))
            .expect("annotation json")
        };
        let mut history = base.clone();
        history.push(gdt_event(
            "gdt_datum_designate",
            2,
            serde_json::json!({ "solid_id": 0, "label": "A",
                                "feature_pid": pid_hex(bottom), "kind": "plane" }),
        ));
        history.push(gdt_event(
            "gdt_annotation_create",
            3,
            serde_json::json!({ "solid_id": 0, "annotation_id": "par",
                                "feature_pid": pid_hex(top), "annotation": parallel(0.05) }),
        ));
        history.push(gdt_event(
            "gdt_annotation_update",
            4,
            serde_json::json!({ "solid_id": 0, "annotation_id": "par",
                                "feature_pid": pid_hex(top), "annotation": parallel(0.02) }),
        ));
        // A designation recorded on a feature that does not exist at this
        // point of the history is kept, dangling — not dropped, not moved.
        let ghost = geometry_engine::primitives::persistent_id::PersistentId::root(b"gone");
        history.push(gdt_event(
            "gdt_datum_designate",
            5,
            serde_json::json!({ "solid_id": 0, "label": "B",
                                "feature_pid": pid_hex(ghost), "kind": "plane" }),
        ));

        let tolerance = |m: &BRepModel| match m.gdt.identified("par") {
            Some((_, Annotation::Geometric(f))) => Some(f.tolerance_value),
            _ => None,
        };
        let mut m = BRepModel::new();
        let out = rebuild_model_from_events(&mut m, &history);
        assert_eq!(out.events_skipped, 0, "{:?}", out.first_failure);
        let s = only_solid(&m);
        let frame = m.drf.get(&s).expect("the part's datum frame");
        let labels: Vec<&str> = frame.datums.iter().map(|d| d.label.as_str()).collect();
        assert_eq!(labels, vec!["A", "B"]);
        assert!(matches!(
            geometry_engine::gdt::resolve_datum(&m, s, &frame.datums[1]),
            geometry_engine::gdt::DatumResolution::Dangling
        ));
        assert_eq!(tolerance(&m), Some(0.02));

        // Undo replays the prefix: the edit is taken back.
        let mut undone = BRepModel::new();
        rebuild_model_from_events(&mut undone, &history[..3]);
        assert_eq!(tolerance(&undone), Some(0.05));

        // The history without GD&T events: the same model as before.
        let mut again = BRepModel::new();
        rebuild_model_from_events(&mut again, &base);
        assert!(again.drf.is_empty() && again.gdt.is_empty());
        assert_eq!(again.faces.len(), plain.faces.len());
        assert_eq!(
            again.face_pid(face_along_z(&again, only_solid(&again), 1.0)),
            Some(top),
            "persistent ids are unchanged"
        );
    }

    fn max_abs_x(m: &BRepModel) -> f64 {
        let mut mx = 0.0_f64;
        for vid in 0..m.vertices.len() as u32 {
            if let Some(p) = m.vertices.get_position(vid) {
                mx = mx.max(p[0].abs());
            }
        }
        mx
    }

    #[test]
    fn replay_assigns_stable_pids_and_mould_preserves_them() {
        // Replay is PID-deterministic: the SAME timeline → the SAME persistent
        // ids, because the kernel seeds root PIDs from each event's stable
        // sequence number (set by apply_event).
        let mut m1 = BRepModel::new();
        rebuild_model_from_events(&mut m1, &[box_event(10.0, 5)]);
        let s1 = only_solid(&m1);
        let solid_pid = m1.solid_pid(s1).expect("solid has a persistent id");
        let face0 = {
            let solid = m1.solids.get(s1).unwrap();
            m1.shells.get(solid.outer_shell).unwrap().faces[0]
        };
        let face_pid = m1.face_pid(face0).expect("face has a persistent id");

        let mut m2 = BRepModel::new();
        rebuild_model_from_events(&mut m2, &[box_event(10.0, 5)]);
        let s2 = only_solid(&m2);
        assert_eq!(
            m2.solid_pid(s2),
            Some(solid_pid),
            "replaying the same timeline re-derives the same solid PID"
        );

        // MOULD: same event (sequence 5), width 10 -> 25. Re-evaluate.
        let mut m3 = BRepModel::new();
        rebuild_model_from_events(&mut m3, &[box_event(25.0, 5)]);
        let s3 = only_solid(&m3);

        // The agent's durable references SURVIVE the dimension edit.
        assert_eq!(
            m3.solid_pid(s3),
            Some(solid_pid),
            "solid PID survives the mould (depends on the event, not the dimension)"
        );
        assert!(
            m3.face_by_pid(face_pid).is_some(),
            "the face PID still resolves after the mould"
        );

        // And the edit actually took effect: the box really is wider.
        assert!((max_abs_x(&m1) - 5.0).abs() < 1e-6, "original half-width 5");
        assert!(
            (max_abs_x(&m3) - 12.5).abs() < 1e-6,
            "moulded half-width 12.5"
        );
    }

    // ---- #64 Slice 2: mould on the REAL timeline via an appended override ----

    /// Box(20³) → cylinder drill (r, through +Z) → boolean difference. Returns
    /// the ordered event log (seq 0,1,2). The cylinder is the mould target
    /// (sequence 1, parameter "radius").
    fn box_drill_events(drill_radius: f64) -> Vec<TimelineEvent> {
        let mut boxx = mk_event(
            "create_box_3d",
            serde_json::json!({
                "params": { "Create3D": {
                    "primitive_type": "box",
                    "parameters": { "width": 20.0, "height": 20.0, "depth": 20.0 },
                    "timestamp": 0
                }},
                "inputs": [], "outputs": ["solid:1"]
            }),
        );
        boxx.sequence_number = 0;
        let mut cyl = mk_event(
            "create_cylinder_3d",
            serde_json::json!({
                "params": { "Create3D": {
                    "primitive_type": "cylinder",
                    "parameters": {
                        "base_x": 0.0, "base_y": 0.0, "base_z": -20.0,
                        "axis_x": 0.0, "axis_y": 0.0, "axis_z": 1.0,
                        "radius": drill_radius, "height": 40.0
                    },
                    "timestamp": 0
                }},
                "inputs": [], "outputs": ["solid:2"]
            }),
        );
        cyl.sequence_number = 1;
        let mut diff = mk_event(
            "boolean_difference",
            serde_json::json!({
                "params": { "solid_a": 1, "solid_b": 2 },
                "inputs": ["solid:1", "solid:2"],
                "outputs": ["solid:3"]
            }),
        );
        diff.sequence_number = 2;
        vec![boxx, cyl, diff]
    }

    /// The bore's radius: the smallest-radius cylindrical face of `solid`
    /// (the drilled inner wall), plus its face id.
    fn bore_face(m: &BRepModel, solid: SolidId) -> Option<(FaceId, f64)> {
        use geometry_engine::primitives::surface::Cylinder;
        let s = m.solids.get(solid)?;
        let mut faces: Vec<FaceId> = Vec::new();
        for shid in std::iter::once(s.outer_shell)
            .chain(s.inner_shells.iter().copied())
            .chain(s.peer_shells.iter().copied())
        {
            if let Some(sh) = m.shells.get(shid) {
                faces.extend(sh.faces.iter().copied());
            }
        }
        let mut best: Option<(FaceId, f64)> = None;
        for fid in faces {
            let Some(face) = m.faces.get(fid) else {
                continue;
            };
            let Some(surf) = m.surfaces.get(face.surface_id) else {
                continue;
            };
            if let Some(cyl) = surf.as_any().downcast_ref::<Cylinder>() {
                if best.is_none_or(|(_, r)| cyl.radius < r) {
                    best = Some((fid, cyl.radius));
                }
            }
        }
        best
    }

    /// A planar box SIDE face (|normal·X| ≈ 1) — unpierced by the +Z bore, so
    /// its identity and geometry are radius-independent.
    fn box_side_face(m: &BRepModel, solid: SolidId) -> Option<FaceId> {
        use geometry_engine::primitives::surface::Plane;
        let s = m.solids.get(solid)?;
        let shell = m.shells.get(s.outer_shell)?;
        for &fid in &shell.faces {
            let Some(face) = m.faces.get(fid) else {
                continue;
            };
            let Some(surf) = m.surfaces.get(face.surface_id) else {
                continue;
            };
            if let Some(p) = surf.as_any().downcast_ref::<Plane>() {
                if p.normal
                    .normalize()
                    .unwrap_or(Vector3::Z)
                    .dot(&Vector3::X)
                    .abs()
                    > 0.99
                {
                    return Some(fid);
                }
            }
        }
        None
    }

    /// #64 Slice 2 GATE — mould a box→drill chain's drill diameter through an
    /// APPENDED `param.mould` override event; the boolean re-derives, the bore
    /// is the new diameter, the model stays SOUND, PID references survive, and
    /// the original event is unchanged in the log (append-only preserved).
    #[test]
    fn mould_drill_diameter_rederives_downstream_and_preserves_references() {
        // Baseline: drill radius 3.
        let base_events = box_drill_events(3.0);
        let mut m1 = BRepModel::new();
        let o1 = rebuild_model_from_events(&mut m1, &base_events);
        assert_eq!(o1.events_skipped, 0, "baseline chain replays cleanly");
        let diff_solid = *o1.id_remap.get(&3).expect("difference output remapped") as SolidId;

        let (bore1, r1) = bore_face(&m1, diff_solid).expect("a drilled bore face");
        assert!(
            (r1 - 3.0).abs() < 1e-6,
            "baseline bore radius is 3, got {r1}"
        );
        let bore_pid = m1.face_pid(bore1).expect("bore face has a persistent id");
        let side1 = box_side_face(&m1, diff_solid).expect("a box side face");
        let side_pid = m1.face_pid(side1).expect("side face has a persistent id");
        let faces1 = m1
            .solids
            .get(diff_solid)
            .and_then(|s| m1.shells.get(s.outer_shell))
            .map(|sh| sh.faces.len())
            .unwrap_or(0);

        // MOULD: append a `param.mould` override event (Decision A1) targeting
        // the cylinder (sequence 1), radius 3 → 8. The targeted event is NOT
        // mutated — the override is appended as its own event.
        let mut moulded_events = base_events.clone();
        let mut mould = mk_event("placeholder", serde_json::json!({}));
        mould.operation = crate::mould::mould_operation(1, None, "radius", 8.0);
        mould.sequence_number = 3;
        moulded_events.push(mould);

        let mut m2 = BRepModel::new();
        let o2 = rebuild_model_from_events(&mut m2, &moulded_events);
        assert_eq!(
            o2.events_skipped, 0,
            "the moulded chain re-derives cleanly (boolean re-runs on the wider drill)"
        );
        let diff_solid2 = *o2.id_remap.get(&3).expect("difference output remapped") as SolidId;

        // (i) The bore is the NEW diameter — the downstream boolean re-derived.
        let (bore2, r2) = bore_face(&m2, diff_solid2).expect("a drilled bore face after mould");
        assert!(
            (r2 - 8.0).abs() < 1e-6,
            "the mould took effect: bore radius is now 8, got {r2}"
        );

        // (ii) References survive the dimensional edit (PID lineage excludes
        // dimensions): both the bore face and an unpierced box side face still
        // resolve by their pre-mould persistent ids.
        assert_eq!(
            m2.face_by_pid(bore_pid),
            Some(bore2),
            "the bore's PID still names the bore after the diameter edit"
        );
        assert!(
            m2.face_by_pid(side_pid).is_some(),
            "the box side face PID survives the mould"
        );

        // (iii) The model stays SOUND — topology preserved (same face count),
        // exactly one drilled solid, volume dropped because the bore grew.
        let faces2 = m2
            .solids
            .get(diff_solid2)
            .and_then(|s| m2.shells.get(s.outer_shell))
            .map(|sh| sh.faces.len())
            .unwrap_or(0);
        assert_eq!(faces1, faces2, "topology preserved across the mould");
        let vol1 = geometry_engine::primitives::mass_properties::integrate_solid(
            diff_solid, &m1, 1.0, 1e-6,
        )
        .map(|p| p.volume)
        .expect("baseline volume");
        let vol2 = geometry_engine::primitives::mass_properties::integrate_solid(
            diff_solid2,
            &m2,
            1.0,
            1e-6,
        )
        .map(|p| p.volume)
        .expect("moulded volume");
        assert!(
            vol2 < vol1 - 1.0,
            "the bigger bore removes more material: {vol2} should be well below {vol1}"
        );

        // (iv) APPEND-ONLY preserved — the original cylinder event in the log
        // still carries radius 3.0 verbatim; the mould is a separate event.
        let Operation::Generic { parameters, .. } = &moulded_events[1].operation else {
            panic!("cylinder is a generic op");
        };
        assert_eq!(
            parameters["params"]["Create3D"]["parameters"]["radius"],
            serde_json::json!(3.0),
            "the targeted event is never mutated — its recorded radius is still 3"
        );
        assert_eq!(
            moulded_events.len(),
            4,
            "the log grew by exactly one appended override event"
        );

        // (v) Determinism — replay the same moulded log again → identical PIDs.
        let mut m3 = BRepModel::new();
        let o3 = rebuild_model_from_events(&mut m3, &moulded_events);
        let diff_solid3 = *o3.id_remap.get(&3).expect("remap") as SolidId;
        assert_eq!(
            m3.solid_pid(diff_solid3),
            m2.solid_pid(diff_solid2),
            "replaying the same moulded log re-derives the same solid PID"
        );
    }

    /// #64 Slice 2 HONESTY signal — a mould that DRIVES A DOWNSTREAM OP TO FAIL
    /// is detectable: replaying the moulded log skips more events than the
    /// baseline. This is exactly the signal the `POST /api/timeline/mould`
    /// endpoint keys on to REFUSE a broken edit (typed verdict) rather than
    /// return a silent bad model. A box whose width is moulded to a degenerate
    /// (non-positive) value can no longer be created — the kernel rejects it.
    #[test]
    fn mould_to_degenerate_dimension_surfaces_as_a_replay_skip() {
        let base = vec![box_event(10.0, 0)];
        let mut m_base = BRepModel::new();
        let o_base = rebuild_model_from_events(&mut m_base, &base);
        assert_eq!(o_base.events_skipped, 0, "the healthy box builds");
        assert_eq!(m_base.solids.len(), 1);

        // MOULD the width to a degenerate 0.0 → create_box_3d must reject it.
        let mut moulded = base.clone();
        let mut mould = mk_event("placeholder", serde_json::json!({}));
        mould.operation = crate::mould::mould_operation(0, None, "width", 0.0);
        mould.sequence_number = 1;
        moulded.push(mould);

        let mut m_bad = BRepModel::new();
        let o_bad = rebuild_model_from_events(&mut m_bad, &moulded);
        assert!(
            o_bad.events_skipped > o_base.events_skipped,
            "the degenerate mould breaks the downstream op — replay skips it \
             (baseline {}, moulded {})",
            o_base.events_skipped,
            o_bad.events_skipped
        );
        assert!(
            m_bad.solids.is_empty(),
            "no solid is produced — the endpoint refuses this as a broken model"
        );
    }

    // ---- #64 Slice 0: live-path vs replay-path persistent-id parity ----

    fn solid_of_geo(g: GeometryId) -> SolidId {
        match g {
            GeometryId::Solid(s) => s,
            other => panic!("expected a solid, got {other:?}"),
        }
    }

    /// GAP CHARACTERIZATION (#64 Slice 0 / #11 40-G open gap): a kernel op
    /// invoked with NO event key — exactly what today's api-server live
    /// handlers do — seeds its root persistent-ids from the model-local
    /// `__local:{root_counter}` fallback, which does NOT match the
    /// `evt:{sequence_number}` seed a replay of the same operation uses. So a
    /// reference grabbed against the LIVE model would not resolve after a
    /// rebuild. This asserts the divergence exists (it is a stable property of
    /// the no-event-key path, not a transient bug).
    #[test]
    fn live_path_without_event_key_diverges_from_replay_pids() {
        // LIVE path today: op runs with `current_event_key == None`.
        let mut live = BRepModel::new();
        let g = TopologyBuilder::new(&mut live)
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("live box builds");
        let live_pid = live
            .solid_pid(solid_of_geo(g))
            .expect("live solid has a persistent id");

        // REPLAY path: rebuild the same op from the event log at sequence 0,
        // which seeds `evt:0` (apply_event).
        let mut replayed = BRepModel::new();
        rebuild_model_from_events(&mut replayed, &[box_event(10.0, 0)]);
        let replay_pid = replayed
            .solid_pid(only_solid(&replayed))
            .expect("replayed solid has a persistent id");

        assert_ne!(
            live_pid, replay_pid,
            "no-event-key live path (__local seed) must diverge from replay (evt:seq seed) — this is the gap Slice 0 closes"
        );
    }

    /// FIX MECHANISM (#64 Slice 0): seeding the live event key from
    /// `Timeline::next_sequence_number()` BEFORE the kernel op makes the
    /// live-created persistent-ids identical to the ones a subsequent replay
    /// of that event re-derives. This proves the decision-independent seam:
    /// no mould, no log mutation — only aligning the root-pid seed the live
    /// path uses with the one replay already uses.
    #[test]
    fn event_key_from_next_sequence_achieves_live_replay_parity() {
        use crate::timeline::Timeline;
        use crate::types::TimelineConfig;

        // A fresh timeline: the next appended event will get sequence 0.
        let timeline = Timeline::new(TimelineConfig::default());
        let next = timeline.next_sequence_number();
        assert_eq!(next, 0, "fresh timeline's next sequence number is 0");

        // WIRED live path: set the event key from the peeked sequence number
        // before invoking the kernel, exactly as a fixed live handler would.
        let mut live = BRepModel::new();
        live.set_event_key(Some(format!("evt:{next}")));
        let g = TopologyBuilder::new(&mut live)
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("live box builds");
        live.set_event_key(None);
        let live_pid = live
            .solid_pid(solid_of_geo(g))
            .expect("live solid has a persistent id");

        // REPLAY the equivalent event at the same sequence number.
        let mut replayed = BRepModel::new();
        rebuild_model_from_events(&mut replayed, &[box_event(10.0, next)]);
        let replay_pid = replayed
            .solid_pid(only_solid(&replayed))
            .expect("replayed solid has a persistent id");

        assert_eq!(
            live_pid, replay_pid,
            "seeding the live event key from next_sequence_number() closes the live/replay PID gap"
        );
    }

    /// Analytic cylinder faces on the outer shell of `solid`, as radii
    /// (SKETCH-DCM #45 Slice 5 replay assertions).
    fn cylinder_face_radii(m: &BRepModel, solid: SolidId) -> Vec<f64> {
        let solid_ref = m.solids.get(solid).expect("solid");
        let shell = m.shells.get(solid_ref.outer_shell).expect("shell");
        let mut radii = Vec::new();
        for &fid in &shell.faces {
            let face = m.faces.get(fid).expect("face");
            let surface = m.surfaces.get(face.surface_id).expect("surface");
            if let Some(cyl) = surface
                .as_any()
                .downcast_ref::<geometry_engine::primitives::surface::Cylinder>()
            {
                radii.push(cyl.radius);
            }
        }
        radii
    }

    /// SKETCH-DCM #45 Slice 5: a `sketch_extrude` event whose hole
    /// loop carries typed analytic edges (`{"edges": [...]}`) replays
    /// to a solid with a TRUE cylindrical bore face — byte-equivalent
    /// to the live analytic build, not a re-sampled 64-gon.
    #[test]
    fn replay_sketch_extrude_typed_edges_rebuilds_analytic_bore() {
        let mut model = BRepModel::new();
        let event = mk_event(
            "sketch_extrude",
            serde_json::json!({
                "params": {
                    "origin": [0.0, 0.0, 0.0],
                    "u_axis": [1.0, 0.0, 0.0],
                    "v_axis": [0.0, 1.0, 0.0],
                    "regions": [{
                        // Mixed schema on purpose: legacy polygon outer
                        // + typed analytic hole in ONE event.
                        "outer": [[0.0, 0.0], [40.0, 0.0], [40.0, 30.0], [0.0, 30.0]],
                        "holes": [{ "edges": [
                            { "kind": "circle", "center": [20.0, 15.0], "radius": 6.0 }
                        ]}],
                    }],
                    "distance": 10.0,
                    "direction": [0.0, 0.0, 1.0],
                },
                "inputs": [],
                "outputs": [99]
            }),
        );
        let outcome = rebuild_model_from_events(&mut model, &[event]);
        assert_eq!(outcome.events_applied, 1, "event must apply");
        assert_eq!(outcome.events_skipped, 0);
        let solid = only_solid(&model);
        let radii = cylinder_face_radii(&model, solid);
        assert_eq!(
            radii.len(),
            1,
            "typed-edge replay must rebuild ONE analytic cylinder bore face"
        );
        let radius = radii.first().copied().expect("one bore radius");
        assert!(
            (radius - 6.0).abs() < 1e-9,
            "replayed bore radius must be exact: {radius}"
        );
    }

    /// Pre-Slice-5 `sketch_extrude` events (plain polygon arrays) must
    /// keep replaying — and must reproduce the RECORDED polygonal
    /// geometry, not be silently upgraded to analytic faces.
    #[test]
    fn replay_sketch_extrude_legacy_polygon_payload_unchanged() {
        let mut model = BRepModel::new();
        // A coarse 8-gon "circle" hole, exactly as an old event would
        // have materialised it.
        let hole: Vec<[f64; 2]> = (0..8)
            .map(|i| {
                let a = (i as f64) * std::f64::consts::TAU / 8.0;
                [20.0 + 6.0 * a.cos(), 15.0 + 6.0 * a.sin()]
            })
            .collect();
        let event = mk_event(
            "sketch_extrude",
            serde_json::json!({
                "params": {
                    "origin": [0.0, 0.0, 0.0],
                    "u_axis": [1.0, 0.0, 0.0],
                    "v_axis": [0.0, 1.0, 0.0],
                    "regions": [{
                        "outer": [[0.0, 0.0], [40.0, 0.0], [40.0, 30.0], [0.0, 30.0]],
                        "holes": [hole],
                    }],
                    "distance": 10.0,
                    "direction": [0.0, 0.0, 1.0],
                },
                "inputs": [],
                "outputs": [99]
            }),
        );
        let outcome = rebuild_model_from_events(&mut model, &[event]);
        assert_eq!(outcome.events_applied, 1, "legacy event must apply");
        assert_eq!(outcome.events_skipped, 0);
        let solid = only_solid(&model);
        assert!(
            cylinder_face_radii(&model, solid).is_empty(),
            "legacy polygon payloads replay as recorded (planar facets), \
             never silently upgraded to analytic faces"
        );
    }

    /// SKETCH-DCM #45 Slice 6: sketch-op events (trim / offset /
    /// mirror / patterns / construction) are design-history records —
    /// the sketch lives in the api-server, and the downstream
    /// `sketch_extrude` event is fully self-contained. A timeline
    /// carrying them must replay with `events_skipped == 0` and a
    /// model state identical to the extrude event alone.
    #[test]
    fn replay_csketch_op_events_are_design_history_records_with_nil_model_effect() {
        let op_event = |kind: &str| {
            mk_event(
                kind,
                serde_json::json!({
                    "params": {
                        "csketch_id": "6a1f0c9e-2c1e-4b3a-9a53-1de1cbbf0000",
                        "distance": 5.0,
                    },
                    "inputs": [],
                    "outputs": []
                }),
            )
        };
        let extrude_event = mk_event(
            "sketch_extrude",
            serde_json::json!({
                "params": {
                    "origin": [0.0, 0.0, 0.0],
                    "u_axis": [1.0, 0.0, 0.0],
                    "v_axis": [0.0, 1.0, 0.0],
                    "regions": [{
                        "outer": [[0.0, 0.0], [40.0, 0.0], [40.0, 30.0], [0.0, 30.0]],
                        "holes": [{ "edges": [
                            { "kind": "circle", "center": [20.0, 15.0], "radius": 6.0 }
                        ]}],
                    }],
                    "distance": 10.0,
                    "direction": [0.0, 0.0, 1.0],
                },
                "inputs": [],
                "outputs": [99]
            }),
        );

        // Sketch-op events alone leave the model untouched.
        let mut ops_only = BRepModel::new();
        let events: Vec<_> = [
            "csketch_trim",
            "csketch_extend",
            "csketch_offset",
            "csketch_mirror",
            "csketch_pattern_linear",
            "csketch_pattern_circular",
            "csketch_pattern_curve",
            "csketch_pattern_phyllotaxis",
            "csketch_fillet",
            "csketch_chamfer",
            "csketch_slot",
            "csketch_rounded_rectangle",
            "csketch_construction",
        ]
        .iter()
        .map(|k| op_event(k))
        .collect();
        let outcome = rebuild_model_from_events(&mut ops_only, &events);
        assert_eq!(outcome.events_applied, 13, "all op kinds must apply");
        assert_eq!(
            outcome.events_skipped, 0,
            "no skips — full-timeline honesty"
        );
        assert_eq!(ops_only.solids.len(), 0, "nil model effect by construction");

        // Ops + extrude replay to the SAME state as the extrude alone.
        let mut with_ops = BRepModel::new();
        let mut sequence = events;
        sequence.push(extrude_event.clone());
        let outcome = rebuild_model_from_events(&mut with_ops, &sequence);
        assert_eq!(outcome.events_applied, 14);
        assert_eq!(outcome.events_skipped, 0);

        let mut extrude_only = BRepModel::new();
        rebuild_model_from_events(&mut extrude_only, &[extrude_event]);
        let (s1, s2) = (only_solid(&with_ops), only_solid(&extrude_only));
        assert_eq!(
            cylinder_face_radii(&with_ops, s1),
            cylinder_face_radii(&extrude_only, s2),
            "identical replayed state with or without the sketch-op events"
        );
    }

    /// SKETCH-DCM #45 Slice 7: a `sketch_extrude` event whose outer
    /// loop carries a typed NURBS edge (`{"kind": "nurbs", ...}`)
    /// replays through the SAME kernel entry as the live analytic
    /// build — an organic (spline-walled) profile round-trips through
    /// the timeline as exact geometry, never a re-sampled polygon.
    #[test]
    fn replay_sketch_extrude_typed_nurbs_edges_rebuilds_solid() {
        let mut model = BRepModel::new();
        // Base line (0,0)->(30,0) plus a clamped cubic arch back from
        // (30,0) to (0,0) — a closed two-edge organic profile.
        let event = mk_event(
            "sketch_extrude",
            serde_json::json!({
                "params": {
                    "origin": [0.0, 0.0, 0.0],
                    "u_axis": [1.0, 0.0, 0.0],
                    "v_axis": [0.0, 1.0, 0.0],
                    "regions": [{
                        "outer": { "edges": [
                            { "kind": "line", "start": [0.0, 0.0], "end": [30.0, 0.0] },
                            { "kind": "nurbs",
                              "degree": 3,
                              "control_points": [[30.0, 0.0], [28.0, 12.0], [2.0, 12.0], [0.0, 0.0]],
                              "weights": null,
                              "knots": [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0] }
                        ]},
                        "holes": [],
                    }],
                    "distance": 5.0,
                    "direction": [0.0, 0.0, 1.0],
                },
                "inputs": [],
                "outputs": [99]
            }),
        );
        let outcome = rebuild_model_from_events(&mut model, &[event]);
        assert_eq!(outcome.events_applied, 1, "typed NURBS event must apply");
        assert_eq!(outcome.events_skipped, 0);
        let solid = only_solid(&model);
        // 2 caps + 1 planar wall + 1 NURBS ruled wall.
        let face_count = model
            .solid_outer_face_count(solid)
            .expect("outer face count");
        assert_eq!(face_count, 4, "2 caps + line wall + NURBS wall");
        let volume = model
            .calculate_solid_volume(solid)
            .expect("volume computable");
        // Green's-theorem area of the arch profile is 208.8 (dense
        // boundary quadrature over the exact cubic, converged to
        // 1e-8); the mesh volume oracle tessellates the true NURBS
        // ruled wall adaptively — 2e-3 relative bounds it well clear
        // of any sampled-polygon signature.
        let expected = 208.8 * 5.0;
        let rel = (volume - expected).abs() / expected;
        assert!(
            rel < 2e-3,
            "replayed organic volume must match the boundary oracle: {volume} vs {expected} (rel {rel})"
        );
    }

    /// SKETCH-DCM #45 follow-ups B (item 2): a `sketch_extrude` event
    /// whose outer loop is ONE CLOSED typed NURBS edge (first CP ==
    /// last CP) replays to a SOUND solid — the kernel seam-splits the
    /// closed edge into two open exact halves, so the old
    /// zero-triangle closed-ruled refusal is retired and typed closed
    /// blobs round-trip through the timeline as exact geometry.
    #[test]
    fn replay_sketch_extrude_closed_nurbs_edge_rebuilds_seam_split_solid() {
        let mut model = BRepModel::new();
        let event = mk_event(
            "sketch_extrude",
            serde_json::json!({
                "params": {
                    "origin": [0.0, 0.0, 0.0],
                    "u_axis": [1.0, 0.0, 0.0],
                    "v_axis": [0.0, 1.0, 0.0],
                    "regions": [{
                        "outer": { "edges": [
                            { "kind": "nurbs",
                              "degree": 3,
                              "control_points": [
                                  [10.0, 0.0], [14.0, 9.0], [-2.0, 12.0],
                                  [-8.0, 2.0], [2.0, -7.0], [10.0, 0.0]
                              ],
                              "weights": null,
                              "knots": [0.0, 0.0, 0.0, 0.0, 1.0/3.0, 2.0/3.0,
                                        1.0, 1.0, 1.0, 1.0] }
                        ]},
                        "holes": [],
                    }],
                    "distance": 5.0,
                    "direction": [0.0, 0.0, 1.0],
                },
                "inputs": [],
                "outputs": [99]
            }),
        );
        let outcome = rebuild_model_from_events(&mut model, &[event]);
        assert_eq!(outcome.events_applied, 1, "closed-NURBS event must apply");
        assert_eq!(outcome.events_skipped, 0);
        let solid = only_solid(&model);
        let gt = model.ground_truth(solid).expect("ground truth");
        assert!(
            gt.certificate.is_sound(),
            "replayed closed-blob solid must be SOUND: {:?}",
            gt.certificate
        );
        let face_count = model
            .solid_outer_face_count(solid)
            .expect("outer face count");
        assert_eq!(face_count, 4, "2 caps + 2 seam-split NURBS walls");
    }

    /// SKETCH-DCM #45 follow-ups B (item 5): a `sketch_revolve` event
    /// with typed Line edges replays through the SAME kernel entry the
    /// live csketch route uses — the washer rebuilds as 4 analytic
    /// faces (2 Cylinder bands at the exact radii + 2 planar annuli),
    /// never a band explosion or a sampled ring.
    #[test]
    fn replay_sketch_revolve_typed_edges_rebuilds_analytic_washer() {
        let mut model = BRepModel::new();
        let event = mk_event(
            "sketch_revolve",
            serde_json::json!({
                "params": {
                    "origin": [0.0, 0.0, 0.0],
                    "u_axis": [1.0, 0.0, 0.0],
                    "v_axis": [0.0, 1.0, 0.0],
                    "regions": [{
                        "outer": { "edges": [
                            { "kind": "line", "start": [5.0, 0.0], "end": [8.0, 0.0] },
                            { "kind": "line", "start": [8.0, 0.0], "end": [8.0, 2.0] },
                            { "kind": "line", "start": [8.0, 2.0], "end": [5.0, 2.0] },
                            { "kind": "line", "start": [5.0, 2.0], "end": [5.0, 0.0] }
                        ]},
                        "holes": [],
                    }],
                    "axis_origin": [0.0, 0.0],
                    "axis_direction": [0.0, 1.0],
                    "angle": std::f64::consts::TAU,
                    "segments": 48,
                },
                "inputs": [],
                "outputs": [99]
            }),
        );
        let outcome = rebuild_model_from_events(&mut model, &[event]);
        assert_eq!(outcome.events_applied, 1, "revolve event must apply");
        assert_eq!(outcome.events_skipped, 0);
        let solid = only_solid(&model);
        let radii = cylinder_face_radii(&model, solid);
        assert_eq!(
            radii.len(),
            2,
            "washer replay must rebuild TWO analytic cylinder bands, got {radii:?}"
        );
        let mut sorted = radii.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        assert!(
            (sorted[0] - 5.0).abs() < 1e-9 && (sorted[1] - 8.0).abs() < 1e-9,
            "replayed band radii must be exact: {sorted:?}"
        );
        let face_count = model
            .solid_outer_face_count(solid)
            .expect("outer face count");
        assert_eq!(face_count, 4, "2 cylinder bands + 2 planar annuli");
        let gt = model.ground_truth(solid).expect("ground truth");
        assert!(
            gt.certificate.is_sound(),
            "replayed washer must be SOUND: {:?}",
            gt.certificate
        );
    }

    /// SKETCH-DCM #45 follow-ups B (item 6): the payload shape the
    /// CLICK-DRAFT extrude now records for a circle shape — a typed
    /// analytic circle OUTER loop — replays to the analytic cylinder
    /// solid (2 caps + 1 Cylinder lateral at the exact radius), i.e.
    /// the SAME solid the live click-draft build produced. Pre-item-6
    /// click-draft events recorded a 64-gon polygon here and replay
    /// rebuilt a 66-face prism — live-vs-replay drift, now retired
    /// (old polygon events still replay unchanged: the legacy pin
    /// above stands).
    #[test]
    fn replay_click_draft_circle_event_rebuilds_analytic_cylinder() {
        let mut model = BRepModel::new();
        let event = mk_event(
            "sketch_extrude",
            serde_json::json!({
                "params": {
                    "origin": [0.0, 0.0, 0.0],
                    "u_axis": [1.0, 0.0, 0.0],
                    "v_axis": [0.0, 1.0, 0.0],
                    "regions": [{
                        "outer": { "edges": [
                            { "kind": "circle", "center": [12.5, -3.0], "radius": 4.0 }
                        ]},
                        "holes": [],
                    }],
                    "distance": 6.0,
                    "direction": [0.0, 0.0, 1.0],
                },
                "inputs": [],
                "outputs": [99]
            }),
        );
        let outcome = rebuild_model_from_events(&mut model, &[event]);
        assert_eq!(
            outcome.events_applied, 1,
            "click-draft circle event applies"
        );
        assert_eq!(outcome.events_skipped, 0);
        let solid = only_solid(&model);
        let radii = cylinder_face_radii(&model, solid);
        assert_eq!(
            radii.len(),
            1,
            "the replayed boss lateral is ONE analytic cylinder face"
        );
        let radius = radii.first().copied().expect("radius");
        assert!(
            (radius - 4.0).abs() < 1e-9,
            "replayed radius must be exact: {radius}"
        );
        let face_count = model
            .solid_outer_face_count(solid)
            .expect("outer face count");
        assert_eq!(
            face_count, 3,
            "2 caps + 1 cylinder lateral (not a 64-gon prism)"
        );
    }

    /// A sketch-op event with no `csketch_id` is malformed and must be
    /// rejected (skipped with a logged error), not silently accepted.
    #[test]
    fn replay_csketch_op_event_without_sketch_id_is_invalid() {
        let mut model = BRepModel::new();
        let event = mk_event(
            "csketch_offset",
            serde_json::json!({ "params": { "distance": 5.0 }, "inputs": [], "outputs": [] }),
        );
        let outcome = rebuild_model_from_events(&mut model, &[event]);
        assert_eq!(outcome.events_applied, 0);
        assert_eq!(
            outcome.events_skipped, 1,
            "malformed op event must be skipped"
        );
    }

    // ==================================================================
    // Task #14 — HISTORICAL FILLET RADIUS PRECEDENCE.
    //
    // Before 155cdff8 the kernel recorded `"radius": options.radius` —
    // the SECONDARY `FilletOptions` field, which every uniform-constant
    // caller (`/api/geometry/fillet`, the MCP surface) leaves at the
    // `FilletOptions::default()` value of 5.0 — while it APPLIED the
    // constant carried in `options.fillet_type`. Each such event on disk
    // therefore states two different radii and replay read the wrong one:
    // on the measured flange/lap-joint parts a 5.0 blend is infeasible,
    // so the event broke with `Invalid radius: 5` and the document was
    // quarantined; on a part where 5.0 happened to fit it would have
    // silently rebuilt a WRONG-SIZED blend.
    //
    // The truth is recoverable. Verified from the raw pre-fix blob
    // (`git show 155cdff8^:roshera-backend/geometry-engine/src/operations/
    // fillet.rs`): the record has carried
    // `"fillet_type": format!("{:?}", options.fillet_type)` continuously
    // since the record block was introduced, and `"radius"` was added
    // LATER. So there is no on-disk class that has the lying scalar
    // without the honest `fillet_type` beside it, and the heal is a
    // precedence change — not a guess.
    //
    // Replay therefore reads `fillet_type` FIRST and only falls back to
    // the `radius` scalar when the event carries no `fillet_type`. The
    // other kinds, whose Debug forms (`Variable(`, `VariableStations(`,
    // `PerEdgeConstant(`, `PerEdgeProfile(`, `Function(`, `Chord(`) are all
    // distinct from `Constant(`, are built from `edge_radii` or refused.
    // ==================================================================

    /// A 4×4×4 box event. `validate_fillet_parameters` rejects a 5.0
    /// radius on this box (its edges are 4 mm) and accepts 0.5, so the
    /// lie and the truth are separated by a hard kernel refusal.
    ///
    /// The recorded solid output is deliberately `solid:100` so the
    /// id-remap entry for the box can never collide with the small live
    /// edge id the fillet event references.
    fn task14_box4(seq: u64) -> TimelineEvent {
        let mut e = mk_event(
            "create_box_3d",
            serde_json::json!({
                "params": { "Create3D": {
                    "primitive_type": "box",
                    "parameters": { "width": 4.0, "height": 4.0, "depth": 4.0 },
                    "timestamp": 0
                }},
                "inputs": [], "outputs": ["solid:100"]
            }),
        );
        e.sequence_number = seq;
        e
    }

    /// The first open (non-loop) edge of the replayed box — the same
    /// deterministic id the recorder would have written.
    fn task14_box_edge() -> EdgeId {
        let mut m = BRepModel::new();
        rebuild_model_from_events(&mut m, &[task14_box4(0)]);
        let edge = m
            .edges
            .iter()
            .find(|(_, e)| !e.is_loop())
            .map(|(id, _)| id)
            .expect("a box has open edges");
        edge
    }

    fn task14_only_solid(model: &BRepModel) -> SolidId {
        model
            .solids
            .iter()
            .next()
            .map(|(id, _)| id)
            .expect("the replayed model owns exactly one solid")
    }

    fn task14_volume(model: &mut BRepModel, solid: SolidId) -> f64 {
        model
            .calculate_solid_volume(solid)
            .expect("the filleted box has a computable volume")
    }

    /// The volume the kernel ACTUALLY produces for a `Constant(r)` fillet
    /// on the box's first open edge, obtained by calling `fillet_edges`
    /// directly. Used as the oracle instead of an analytic figure so the
    /// assertion pins "replay applied r", not "the blend surface matches
    /// my closed form".
    fn task14_reference_volume(r: f64) -> f64 {
        let mut m = BRepModel::new();
        rebuild_model_from_events(&mut m, &[task14_box4(0)]);
        let solid = task14_only_solid(&m);
        let edge = task14_box_edge();
        fillet_edges(
            &mut m,
            solid,
            vec![edge],
            FilletOptions {
                fillet_type: FilletType::Constant(r),
                radius: r,
                ..FilletOptions::default()
            },
        )
        .unwrap_or_else(|e| panic!("reference Constant({r}) fillet must construct: {e}"));
        task14_volume(&mut m, solid)
    }

    /// Build `[box, fillet_edges]` where the fillet event's `params` are
    /// exactly `params`, and certify the rebuild.
    fn task14_replay_fillet(
        params: serde_json::Value,
    ) -> (BRepModel, crate::rebuild_certificate::RebuildCertificate) {
        let edge = task14_box_edge();
        let mut inner = params;
        if let Some(obj) = inner.as_object_mut() {
            obj.insert("solid_id".to_string(), serde_json::json!(100));
        }
        let mut fillet = mk_event(
            "fillet_edges",
            serde_json::json!({
                "params": inner,
                "inputs": ["solid:100", format!("edge:{edge}")],
                "outputs": ["solid:100"]
            }),
        );
        fillet.sequence_number = 1;
        crate::rebuild_certificate::certify_rebuild(&[task14_box4(0), fillet], None)
    }

    /// RED (task #14): an OLD-FORMAT event — the exact shape the pre-
    /// 155cdff8 recorder wrote for a `/api/geometry/fillet` R0.5 request:
    /// `fillet_type` = `"Constant(0.5)"` (the applied profile) alongside
    /// `radius` = 5.0 (the untouched `FilletOptions` default). Replay
    /// must rebuild the 0.5 blend the kernel actually applied.
    ///
    /// Against the pre-fix precedence this fails as
    /// `Failed { reason: "kernel error in fillet_edges: Invalid radius: 5" }`
    /// — byte-for-byte the live quarantine signature.
    ///
    /// Mutation proof: restore `inner.get("radius")` as the FIRST source
    /// in the `fillet_edges` arm and this regresses to that exact break.
    #[test]
    fn old_format_fillet_event_replays_the_applied_constant_not_the_lying_radius() {
        let (mut model, cert) = task14_replay_fillet(serde_json::json!({
            "fillet_type": "Constant(0.5)",
            "radius": 5.0,
            "propagation": "Tangent",
            "preserve_edges": true,
            "quality": "Standard"
        }));

        assert!(
            cert.first_break().is_none(),
            "an old-format fillet event carries its applied radius in \
             `fillet_type`; replay must heal it instead of quarantining the \
             document. Break: {:?}",
            cert.first_break()
        );

        let solid = task14_only_solid(&model);
        let replayed = task14_volume(&mut model, solid);
        let expected = task14_reference_volume(0.5);
        assert!(
            (replayed - expected).abs() < 1e-9,
            "replay must apply the fillet_type constant 0.5 (volume {expected}), \
             not the recorded scalar or a default; got {replayed}"
        );
        // Discriminator: the 1.0 fallback (`unwrap_or(1.0)`) and the 0.5
        // truth must not be confusable.
        assert!(
            (replayed - task14_reference_volume(1.0)).abs() > 1e-6,
            "the 0.5 and 1.0 blends must be volumetrically distinguishable, \
             otherwise this test cannot see a fallback"
        );
    }

    /// GUARD: a NEW-format event (recorder ≥ 155cdff8, where `radius`
    /// already equals the applied constant) replays byte-identically
    /// under the new precedence — both sources name 0.5.
    #[test]
    fn new_format_fillet_event_is_unchanged_by_the_precedence_flip() {
        let (mut model, cert) = task14_replay_fillet(serde_json::json!({
            "fillet_type": "Constant(0.5)",
            "radius": 0.5,
            "propagation": "Tangent",
            "preserve_edges": true,
            "quality": "Standard"
        }));
        assert!(
            cert.first_break().is_none(),
            "new-format fillet must replay clean: {:?}",
            cert.first_break()
        );
        let solid = task14_only_solid(&model);
        let replayed = task14_volume(&mut model, solid);
        assert!(
            (replayed - task14_reference_volume(0.5)).abs() < 1e-9,
            "new-format replay must still apply 0.5; got {replayed}"
        );
    }

    /// Where the text does not say the radius of the step's own edge, `radius` is
    /// a default nobody asked for: refused naming the text, never built from it.
    #[test]
    fn a_fillet_type_that_does_not_say_its_radii_is_refused() {
        for fillet_type in [
            "PerEdgeConstant([(9999, 2.0)])",
            "PerEdgeProfile([(9999, Radius(Constant(2.0)))])",
            "Variable(2.0)",
            "Function(\"<function>\")",
        ] {
            let (_, cert) = task14_replay_fillet(serde_json::json!({
                "fillet_type": fillet_type,
                "radius": 0.5,
                "propagation": "Tangent",
                "preserve_edges": true,
                "quality": "Standard"
            }));
            let broken = format!("{:?}", cert.first_break());
            let name = fillet_type.split('(').next().unwrap_or_default();
            assert!(broken.contains(name), "{fillet_type}: {broken}");
        }
    }

    /// GUARD: a TRULY-old event (recorded before the `radius` key
    /// existed, i.e. at or before 26ddf33c) carries only `fillet_type`.
    /// The parse path is the ONLY source and must still work.
    #[test]
    fn truly_old_fillet_event_without_radius_key_uses_the_fillet_type_constant() {
        let (mut model, cert) = task14_replay_fillet(serde_json::json!({
            "fillet_type": "Constant(0.5)",
            "propagation": "Tangent"
        }));
        assert!(
            cert.first_break().is_none(),
            "a pre-`radius` event must replay from `fillet_type`: {:?}",
            cert.first_break()
        );
        let solid = task14_only_solid(&model);
        let replayed = task14_volume(&mut model, solid);
        assert!(
            (replayed - task14_reference_volume(0.5)).abs() < 1e-9,
            "pre-`radius` replay must apply 0.5; got {replayed}"
        );
    }

    /// GUARD (#14 interaction with `param.mould`): a radius mould rewrites
    /// the NUMERIC `radius` key only — `set_numeric_recursive` cannot touch
    /// the Debug-formatted `fillet_type` STRING beside it. So a moulded
    /// fillet event carries a fresh scalar next to a stale profile, and a
    /// naive "fillet_type always wins" precedence would silently discard
    /// the user's edit and rebuild the OLD radius. The moulded scalar is
    /// authored AFTER the record, so it must win.
    #[test]
    fn a_radius_mould_beats_the_recorded_fillet_type_profile() {
        let edge = task14_box_edge();
        let mut fillet = mk_event(
            "fillet_edges",
            serde_json::json!({
                "params": {
                    "solid_id": 100,
                    // What the kernel recorded when the fillet was authored
                    // at R1.0 — both encodings agree at record time.
                    "fillet_type": "Constant(1.0)",
                    "radius": 1.0,
                    "propagation": "Tangent"
                },
                "inputs": ["solid:100", format!("edge:{edge}")],
                "outputs": ["solid:100"]
            }),
        );
        fillet.sequence_number = 1;
        let mut mould = mk_event(crate::mould::MOULD_COMMAND, serde_json::json!(null));
        mould.operation = crate::mould::mould_operation(1, None, "radius", 0.5);
        mould.sequence_number = 2;

        let (mut model, cert) =
            crate::rebuild_certificate::certify_rebuild(&[task14_box4(0), fillet, mould], Some(1));
        assert!(
            cert.first_break().is_none(),
            "the moulded fillet must rebuild: {:?}",
            cert.first_break()
        );
        let solid = task14_only_solid(&model);
        let replayed = task14_volume(&mut model, solid);
        assert!(
            (replayed - task14_reference_volume(0.5)).abs() < 1e-9,
            "a `radius` mould to 0.5 must be APPLIED, not silently overruled by \
             the stale recorded `fillet_type` Constant(1.0); expected the 0.5 \
             volume {}, got {replayed}",
            task14_reference_volume(0.5)
        );
    }

    /// An edit of `radius` does not turn an old event of a changing radius into a
    /// constant one: refused as it is without the edit.
    #[test]
    fn a_radius_mould_does_not_make_a_changing_radius_one() {
        let edge = task14_box_edge();
        let mut fillet = mk_event(
            "fillet_edges",
            serde_json::json!({
                "params": {
                    "solid_id": 100,
                    "fillet_type": "Variable(2.0, 3.0)",
                    "radius": 1.0,
                    "propagation": "Tangent"
                },
                "inputs": ["solid:100", format!("edge:{edge}")],
                "outputs": ["solid:100"]
            }),
        );
        fillet.sequence_number = 1;
        let mut mould = mk_event(crate::mould::MOULD_COMMAND, serde_json::json!(null));
        mould.operation = crate::mould::mould_operation(1, None, "radius", 0.5);
        mould.sequence_number = 2;

        let (_, cert) =
            crate::rebuild_certificate::certify_rebuild(&[task14_box4(0), fillet, mould], Some(1));
        let broken = format!("{:?}", cert.first_break());
        assert!(broken.contains("Variable(2.0, 3.0)"), "{broken}");
    }

    /// GUARD: an event with ONLY the `radius` scalar and no `fillet_type`
    /// at all — the shape the in-repo `rebuild_certificate` fixtures use
    /// — must keep replaying off that scalar.
    #[test]
    fn fillet_event_with_only_a_radius_scalar_still_replays_from_it() {
        let (mut model, cert) = task14_replay_fillet(serde_json::json!({ "radius": 0.5 }));
        assert!(
            cert.first_break().is_none(),
            "a radius-only fillet event must replay: {:?}",
            cert.first_break()
        );
        let solid = task14_only_solid(&model);
        let replayed = task14_volume(&mut model, solid);
        assert!(
            (replayed - task14_reference_volume(0.5)).abs() < 1e-9,
            "radius-only replay must apply 0.5; got {replayed}"
        );
    }

    /// `raw_topology_references` names exactly the face/edge references the
    /// dispatch arms resolve by raw recorded id: an extruded face, every
    /// transformed face, and only the blend edges WITHOUT a recorded PID.
    #[test]
    fn raw_topology_references_names_raw_face_and_pidless_edge_refs() {
        let extrude = mk_event(
            "extrude_face",
            serde_json::json!({ "params": { "face_id": 10, "distance": 3.0 }, "inputs": [], "outputs": [] }),
        );
        assert_eq!(
            raw_topology_references(&extrude),
            vec!["face:10".to_string()]
        );

        let faces = mk_event(
            "transform_faces",
            serde_json::json!({ "params": {}, "inputs": ["face:4", "face:7"], "outputs": [] }),
        );
        assert_eq!(
            raw_topology_references(&faces),
            vec!["face:4".to_string(), "face:7".to_string()]
        );

        let fillet = mk_event(
            "fillet_edges",
            serde_json::json!({
                "params": { "edge_pids": ["12345", null] },
                "inputs": ["solid:0", "edge:3", "edge:9"],
                "outputs": []
            }),
        );
        assert_eq!(
            raw_topology_references(&fillet),
            vec!["edge:9".to_string()],
            "an edge with a recorded PID is bound by PID, not by raw id"
        );

        let create = mk_event(
            "create_box_3d",
            serde_json::json!({ "params": {}, "inputs": [], "outputs": ["solid:0"] }),
        );
        assert!(raw_topology_references(&create).is_empty());
    }

    /// Every kind in `RAW_FACE_EDGE_ARMS` is actually handled by the mirror:
    /// a synthetic event carrying a face id and PID-less edge/face inputs
    /// yields at least one raw reference for each.
    #[test]
    fn every_listed_face_edge_arm_is_handled_by_the_mirror() {
        for kind in RAW_FACE_EDGE_ARMS {
            let event = mk_event(
                kind,
                serde_json::json!({
                    "params": { "face_id": 1 },
                    "inputs": ["solid:0", "face:1", "edge:1", "edge:2"],
                    "outputs": []
                }),
            );
            assert!(
                !raw_topology_references(&event).is_empty(),
                "{kind} is listed as a raw face/edge arm but the mirror names nothing for it"
            );
        }

        // A derived datum's recipe may name only vertices (three-point
        // plane); those raw ids shift under an interleaved history too.
        let derived = mk_event(
            "datum_create_derived",
            serde_json::json!({
                "params": { "source": { "kind": "three_points", "p0": 4, "p1": 5, "p2": 6 } },
                "inputs": ["vertex:4", "vertex:5", "vertex:6"],
                "outputs": ["datum:7"]
            }),
        );
        assert_eq!(
            raw_topology_references(&derived),
            vec!["vertex:4", "vertex:5", "vertex:6"],
            "a derived datum's vertex references are raw references"
        );
    }

    /// Solid inputs come from the `SOLID_PARAM_KEYS` params and the recorded
    /// `solid:` inputs; outputs from the recorded `solid:` outputs.
    #[test]
    fn recorded_solid_inputs_and_outputs_read_the_recorded_channels() {
        let boolean = mk_event(
            "boolean_difference",
            serde_json::json!({
                "params": { "solid_a": 0, "solid_b": 1 },
                "inputs": ["solid:0", "solid:1"],
                "outputs": ["solid:3"]
            }),
        );
        assert_eq!(recorded_solid_inputs(&boolean), vec![0, 1]);
        assert_eq!(recorded_solid_outputs(&boolean), vec![3]);
        let clone = mk_event(
            "deep_clone_solid",
            serde_json::json!({
                "params": { "source_solid_id": 4 },
                "inputs": [],
                "outputs": ["solid:5"]
            }),
        );
        assert_eq!(recorded_solid_inputs(&clone), vec![4]);
        assert_eq!(recorded_solid_outputs(&clone), vec![5]);
        let many = mk_event(
            "boolean_difference_all",
            serde_json::json!({
                "params": { "target": 6, "solids": [7, 8] },
                "inputs": [],
                "outputs": ["solid:9"]
            }),
        );
        assert_eq!(recorded_solid_inputs(&many), vec![6, 7, 8]);
    }

    /// Structural drift gate for the raw-reference mirrors. `dispatch_generic`
    /// is split into its match arms (headers at the arm indentation, so
    /// nested matches and line-wrapping do not matter):
    /// - the arms that cast a remapped id `as FaceId` / `as EdgeId`, or read
    ///   a `DatumSource` recipe (raw vertex/edge/face ids), must be exactly
    ///   `RAW_FACE_EDGE_ARMS`;
    /// - every `num_field(inner, "<key>", kind)? as u64` read in an arm that
    ///   casts `as SolidId` must be a `SOLID_PARAM_KEYS` key (or `face_id`).
    ///
    /// A new face/edge remap arm, or a solid read under a new key, fails here
    /// until the mirror covers it — otherwise a subset replay could bind it
    /// silently.
    #[test]
    fn raw_reference_mirrors_match_the_dispatch_arms() {
        let source = include_str!("replay.rs");
        let production = source.split("#[cfg(test)]").next().unwrap_or_default();
        let start = production
            .find("fn dispatch_generic(")
            .expect("dispatch_generic must exist");
        let body = &production[start..];
        let end = body[1..].find("\nfn ").map(|i| i + 1).unwrap_or(body.len());
        let body = &body[..end];

        let mut arms: Vec<(Vec<String>, String)> = Vec::new();
        for line in body.lines() {
            let is_header = line.starts_with("        \"") && line.contains("=>");
            if is_header {
                let header = line.split("=>").next().unwrap_or_default();
                let names: Vec<String> = header
                    .split('"')
                    .enumerate()
                    .filter(|(i, _)| i % 2 == 1)
                    .map(|(_, s)| s.to_string())
                    .collect();
                arms.push((names, String::new()));
            }
            if let Some((_, text)) = arms.last_mut() {
                text.push(' ');
                text.push_str(line.trim());
            }
        }
        assert!(
            arms.len() > 20,
            "dispatch_generic arms must parse; got {}",
            arms.len()
        );

        let mut face_edge: Vec<String> = arms
            .iter()
            .filter(|(_, text)| {
                (text.contains("remap_id(")
                    && (text.contains("as FaceId") || text.contains("as EdgeId")))
                    || text.contains("DatumSource")
            })
            .flat_map(|(names, _)| names.clone())
            .collect();
        face_edge.sort();
        let mut listed: Vec<String> = RAW_FACE_EDGE_ARMS.iter().map(|s| s.to_string()).collect();
        listed.sort();
        assert_eq!(
            face_edge, listed,
            "the face/edge remap arms of dispatch_generic must equal RAW_FACE_EDGE_ARMS"
        );

        for (names, text) in arms.iter().filter(|(_, t)| t.contains("as SolidId")) {
            for piece in text.split("num_field(inner, \"").skip(1) {
                let Some((key, rest)) = piece.split_once('"') else {
                    continue;
                };
                if rest.trim_start().starts_with(", kind)? as u64") {
                    assert!(
                        SOLID_PARAM_KEYS.contains(&key) || key == "face_id",
                        "arm {names:?} reads a recorded id under `{key}`, not in SOLID_PARAM_KEYS"
                    );
                }
            }
        }
    }

    fn replay_error(model: &mut BRepModel, event: &TimelineEvent) -> String {
        let mut remap = HashMap::new();
        match apply_event(model, &mut AssemblyStore::default(), event, &mut remap) {
            Ok(()) => panic!("the event must be refused, not replayed"),
            Err(e) => e.to_string(),
        }
    }

    /// A `nurbs_loft` recorded before its rings were (the record carried only
    /// the section COUNT) cannot be rebuilt: it is refused naming the missing
    /// field, never re-skinned through guessed rings.
    #[test]
    fn nurbs_loft_without_section_points_is_refused_naming_the_field() {
        let mut model = BRepModel::new();
        let old = mk_event(
            "nurbs_loft",
            serde_json::json!({
                "params": { "sections": 3, "ring_points": 12, "degree_u": 3, "degree_v": 3 },
                "inputs": [],
                "outputs": ["solid:0"]
            }),
        );
        let msg = replay_error(&mut model, &old);
        assert!(msg.contains("missing `section_points`"), "{msg}");
        assert!(!msg.contains("  "), "no absorbed indentation: {msg:?}");
        assert!(
            model.solids.is_empty(),
            "nothing is built for a refused loft"
        );
    }

    /// A `solid_reanchor` recorded before the applied local frame was cannot
    /// restore the anchor it made (the preserved frame it relied on is not
    /// recoverable); it is refused naming the field.
    #[test]
    fn solid_reanchor_without_local_transform_is_refused_naming_the_field() {
        let mut model = BRepModel::new();
        let outcome = rebuild_model_from_events(&mut model, &[box_event(4.0, 0)]);
        assert_eq!(outcome.events_skipped, 0);
        let old = mk_event(
            "solid_reanchor",
            serde_json::json!({
                "params": {
                    "solid_id": 0, "previous_datum_id": 0, "new_datum_id": 1,
                    "local_transform_supplied": false
                },
                "inputs": ["solid:0", "datum:1"],
                "outputs": ["solid:0"]
            }),
        );
        let msg = replay_error(&mut model, &old);
        assert!(msg.contains("missing `local_transform`"), "{msg}");
        assert!(!msg.contains("  "), "no absorbed indentation: {msg:?}");
    }

    /// A derived datum re-evaluates its recorded recipe against the rebuilt
    /// model and lands at the recorded id.
    #[test]
    fn derived_datum_replays_its_recipe_at_the_recorded_id() {
        let mut model = BRepModel::new();
        let outcome = rebuild_model_from_events(&mut model, &[box_event(4.0, 0)]);
        assert_eq!(outcome.events_skipped, 0);
        let (vertex, position) = model
            .vertices
            .iter()
            .map(|(id, v)| (id, v.position))
            .next()
            .expect("the box has vertices");
        let next_id = model.datums.len() as u64;
        let derived = mk_event(
            "datum_create_derived",
            serde_json::json!({
                "params": {
                    "datum_id": next_id,
                    "name": "Corner",
                    "source": { "kind": "vertex_point", "vertex": vertex }
                },
                "inputs": [format!("vertex:{vertex}")],
                "outputs": [format!("datum:{next_id}")]
            }),
        );
        let outcome = rebuild_model_from_events(&mut model, &[derived]);
        assert_eq!(outcome.events_skipped, 0, "{:?}", outcome.first_failure);
        let datum = model
            .datums
            .get(next_id as u32)
            .expect("the derived datum is rebuilt at its recorded id");
        assert_eq!(datum.name, "Corner");
        assert_eq!(
            [datum.origin.x, datum.origin.y, datum.origin.z],
            position,
            "the recipe is re-evaluated against the rebuilt vertex"
        );
    }

    /// A datum creation that the replay would issue under a different id than
    /// the recorded one is refused: the replayed history is not the recorded
    /// one, and renumbering would re-point every later reference.
    #[test]
    fn datum_create_under_a_different_id_is_refused() {
        let mut model = BRepModel::new();
        let recorded = model.datums.len() as u64 + 2;
        let ev = mk_event(
            "datum_create",
            serde_json::json!({
                "params": {
                    "datum_id": recorded, "kind": "point", "name": "Probe",
                    "position": [1.0, 2.0, 3.0]
                },
                "inputs": [],
                "outputs": [format!("datum:{recorded}")]
            }),
        );
        let msg = replay_error(&mut model, &ev);
        assert!(
            msg.contains(&format!("where the recorded history issued {recorded}")),
            "{msg}"
        );
    }

    /// `src` with every comment removed and every `#[cfg(test)]`-gated item
    /// (a `mod x;` declaration, or a braced module / fn) cut out, so only
    /// production code is scanned. A file carrying `#![cfg(test)]` is test
    /// code in its entirety and yields nothing.
    fn production_code(src: &str) -> String {
        let chars: Vec<char> = src.replace("\r\n", "\n").chars().collect();
        let mut code = String::with_capacity(src.len());
        let mut i = 0usize;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            if c == '\'' {
                // A char literal (`'"'`, `'\''`, `'{'`) is copied whole so its
                // content cannot open a string or a comment; a lifetime is
                // copied as the single quote it starts with.
                let len = if next == Some('\\') {
                    chars
                        .get(i + 3..)
                        .and_then(|tail| tail.iter().position(|&ch| ch == '\''))
                        .map_or(1, |p| p + 4)
                } else if chars.get(i + 2) == Some(&'\'') {
                    3
                } else {
                    1
                };
                code.extend(&chars[i..(i + len).min(chars.len())]);
                i += len;
                continue;
            }
            if c == '"' {
                let preceding_hashes = code.chars().rev().take_while(|&ch| ch == '#').count();
                let raw = code.chars().rev().nth(preceding_hashes) == Some('r');
                let hashes = if raw { preceding_hashes } else { 0 };
                code.push(c);
                i += 1;
                while i < chars.len() {
                    let ch = chars[i];
                    code.push(ch);
                    i += 1;
                    if !raw && ch == '\\' {
                        if let Some(&escaped) = chars.get(i) {
                            code.push(escaped);
                            i += 1;
                        }
                        continue;
                    }
                    if ch == '"'
                        && chars[i..]
                            .iter()
                            .take(hashes)
                            .filter(|&&h| h == '#')
                            .count()
                            == hashes
                    {
                        break;
                    }
                }
                continue;
            }
            if c == '/' && next == Some('/') {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            if c == '/' && next == Some('*') {
                let mut depth = 0usize;
                while i < chars.len() {
                    if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                        depth += 1;
                        i += 2;
                    } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            code.push(c);
            i += 1;
        }
        if code.contains("#![cfg(test)]") {
            return String::new();
        }
        let mut from = 0usize;
        while let Some(rel) = code[from..].find("#[cfg(test)]") {
            let at = from + rel;
            // Only an attribute opening its own line gates an item; the
            // same text inside a string literal does not.
            let line_start = code[..at].rfind('\n').map_or(0, |i| i + 1);
            if !code[line_start..at].trim().is_empty() {
                from = at + 1;
                continue;
            }
            from = at;
            let after = at + "#[cfg(test)]".len();
            let rest = &code[after..];
            let semi = rest.find(';');
            let brace = rest.find('{');
            let end = match (semi, brace) {
                (Some(s), Some(b)) if s < b => after + s + 1,
                (Some(s), None) => after + s + 1,
                (_, Some(b)) => after + b + matching_brace(&rest[b..]) + 1,
                (None, None) => code.len(),
            };
            code.replace_range(at..end.min(code.len()), "");
        }
        code
    }

    /// Byte offset of the `}` closing the `{` that `text` starts with,
    /// skipping string, raw-string and char literals.
    fn matching_brace(text: &str) -> usize {
        let bytes = text.as_bytes();
        let mut depth = 0i64;
        let mut i = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return i;
                    }
                }
                b'"' => {
                    let raw_hashes = {
                        let mut j = i;
                        let mut hashes = 0usize;
                        while j > 0 && bytes[j - 1] == b'#' {
                            hashes += 1;
                            j -= 1;
                        }
                        (j > 0 && bytes[j - 1] == b'r').then_some(hashes)
                    };
                    i += 1;
                    match raw_hashes {
                        Some(hashes) => {
                            let close = format!("\"{}", "#".repeat(hashes));
                            i += text[i..].find(&close).unwrap_or(text.len() - i) + close.len();
                            continue;
                        }
                        None => {
                            while i < bytes.len() && bytes[i] != b'"' {
                                if bytes[i] == b'\\' {
                                    i += 1;
                                }
                                i += 1;
                            }
                        }
                    }
                }
                b'\'' => {
                    if bytes.get(i + 1) == Some(&b'\\') {
                        i += 3;
                        while i < bytes.len() && bytes[i] != b'\'' {
                            i += 1;
                        }
                    } else if bytes.get(i + 2) == Some(&b'\'') {
                        i += 2;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        text.len().saturating_sub(1)
    }

    fn collect_rust_sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rust_sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// Every kind named by a quoted string at the arm indentation of
    /// `dispatch_generic` (single and `|`-joined multi-line headers).
    fn dispatch_generic_arm_kinds() -> std::collections::BTreeSet<String> {
        let source = include_str!("replay.rs");
        let production = source.split("#[cfg(test)]").next().unwrap_or_default();
        let start = production
            .find("fn dispatch_generic(")
            .expect("dispatch_generic must exist");
        let body = &production[start..];
        let end = body[1..].find("\nfn ").map(|i| i + 1).unwrap_or(body.len());
        let mut kinds = std::collections::BTreeSet::new();
        for line in body[..end].lines() {
            let Some(rest) = line.strip_prefix("        ") else {
                continue;
            };
            if !(rest.starts_with('"') || rest.starts_with("| \"")) {
                continue;
            }
            let header = rest.split("=>").next().unwrap_or_default();
            for (i, piece) in header.split('"').enumerate() {
                if i % 2 == 1 {
                    kinds.insert(piece.to_string());
                }
            }
        }
        kinds
    }

    /// Kinds that are recorded but deliberately have no replay arm, as
    /// `(kind, reason, scope, needles)`. The needles are the production calls
    /// that would make the kind reachable; the gate asserts that no scanned
    /// production file whose path contains `scope` (outside the file that
    /// defines the called fn) contains one, so an exemption dies the moment a
    /// route can emit the kind.
    const RECORDED_WITHOUT_ARM: &[(&str, &str, &str, &[&str])] = &[
        (
            "imprint_curves_on_face",
            "no production caller; its record names transient curve ids, not curve geometry",
            "/src/",
            &["imprint_curves_on_face("],
        ),
        (
            "delete_vertex_cascade",
            "no production caller outside the kernel's own tests",
            "/src/",
            &[".delete_vertex_cascade("],
        ),
        (
            "delete_edge_cascade",
            "no production caller outside the kernel's own tests",
            "/src/",
            &[".delete_edge_cascade("],
        ),
        (
            "delete_face_cascade",
            "no production caller outside the kernel's own tests",
            "/src/",
            &[".delete_face_cascade("],
        ),
        (
            "delete_loop_cascade",
            "no production caller outside the kernel's own tests",
            "/src/",
            &[".delete_loop_cascade("],
        ),
        (
            "update_parameters",
            "no production caller; TopologyBuilder::update_parameters is unreached",
            "/src/",
            &[".update_parameters("],
        ),
        (
            "Export",
            SESSION_COMMAND_PROCESSOR,
            "api-server/src/",
            SESSION_COMMAND_PROCESSOR_ENTRIES,
        ),
        (
            "ChangeView",
            SESSION_COMMAND_PROCESSOR,
            "api-server/src/",
            SESSION_COMMAND_PROCESSOR_ENTRIES,
        ),
        (
            "SessionControl",
            SESSION_COMMAND_PROCESSOR,
            "api-server/src/",
            SESSION_COMMAND_PROCESSOR_ENTRIES,
        ),
        (
            "Analyze",
            SESSION_COMMAND_PROCESSOR,
            "api-server/src/",
            SESSION_COMMAND_PROCESSOR_ENTRIES,
        ),
    ];

    /// The session-manager `CommandProcessor` pushes these kinds (and
    /// non-`Generic` operation variants) straight onto the timeline. The
    /// server never drives it: no api-server code calls into the processor
    /// or the `FullIntegrationExecutor` that wraps it, and the
    /// `handlers::session` undo/redo handlers that reach it are not routed.
    const SESSION_COMMAND_PROCESSOR: &str = concat!(
        "session-manager CommandProcessor kind; no api-server route drives the ",
        "processor, so the server never records it"
    );
    const SESSION_COMMAND_PROCESSOR_ENTRIES: &[&str] = &[
        ".process_command(",
        ".process_command_with_ot(",
        "process_command_with_timeline(",
        "command_processor()",
        "full_integration_executor.",
        "session::undo_operation",
        "session::redo_operation",
        "handlers::undo_operation",
        "handlers::redo_operation",
    ];

    /// Replay-coverage gate: every operation kind production code RECORDS
    /// has a `dispatch_generic` arm, or sits on [`RECORDED_WITHOUT_ARM`]
    /// with a justification the gate re-verifies. A kind without an arm
    /// falls to `UnknownKind`, which quarantines a document at boot and
    /// refuses its undo/redo — a part built with it does not survive a
    /// restart.
    ///
    /// Recorded kinds are read from the production sources of every crate
    /// that drives the kernel (geometry-engine, api-server, ai-integration,
    /// session-manager, export-engine, assembly-engine):
    /// - every literal `RecordedOperation::new("<kind>")` (dotted kinds are
    ///   document events classified by `fallback_error`, not geometry);
    /// - the primitive kinds `record_and_push` derives from a
    ///   `primitive_type: "<p>"` literal (`create_<p>_2d` / `create_<p>_3d`);
    /// - the kinds each known dynamic site (`RecordedOperation::new(<ident>)`)
    ///   emits. A dynamic site not listed here fails the gate.
    #[test]
    fn every_recorded_kind_has_a_replay_arm() {
        use std::collections::BTreeSet;
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        // Every workspace crate that drives the kernel in production.
        let roots = [
            manifest.join("../geometry-engine/src"),
            manifest.join("../api-server/src"),
            manifest.join("../ai-integration/src"),
            manifest.join("../session-manager/src"),
            manifest.join("../export-engine/src"),
            manifest.join("../assembly-engine/src"),
            manifest.join("../timeline-engine/src"),
            manifest.join("../ros-format/src"),
            manifest.join("../verdict-harness/src"),
        ];
        let mut files = Vec::new();
        for root in &roots {
            collect_rust_sources(root, &mut files);
        }
        assert!(
            files.len() > 50,
            "source scan found only {} files",
            files.len()
        );
        let sources: Vec<(String, String)> = files
            .iter()
            .filter_map(|p| {
                let name = p.to_string_lossy().replace('\\', "/");
                // A `*_tests.rs` file is test code by definition (backend
                // CLAUDE.md "Tests vs. production"): it is declared
                // `#[cfg(test)] mod x_tests;` from its parent, so the file
                // itself carries no `#[cfg(test)]` block to cut.
                if name.ends_with("_tests.rs") {
                    return None;
                }
                let text = std::fs::read_to_string(p).ok()?;
                Some((name, production_code(&text)))
            })
            .collect();

        fn literals_of(text: &str) -> Vec<String> {
            text.split('"')
                .enumerate()
                .filter(|(i, _)| i % 2 == 1)
                .map(|(_, s)| s.to_string())
                .collect()
        }
        fn is_kind_literal(s: &str) -> bool {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        }
        // (file suffix, identifier, extractor naming the kinds the site can
        // emit, read from that file's production code).
        let dynamic_sites: &[(&str, &str, fn(&str) -> Vec<String>)] = &[
            // `let op_kind = match operation { BooleanOp::X => "boolean_x" … }`.
            ("operations/boolean/mod.rs", "op_kind", |code| {
                literals_of(code)
                    .into_iter()
                    .filter(|s| s.starts_with("boolean_") && is_kind_literal(s))
                    .collect()
            }),
            // The general boolean's writer: `let op_kind = match op {
            // BooleanOp::X => "boolean_x" … }`, the same three kinds the
            // classic boolean records, so the same replay arms.
            ("operations/boolean_general/write.rs", "op_kind", |code| {
                literals_of(code)
                    .into_iter()
                    .filter(|s| s.starts_with("boolean_") && is_kind_literal(s))
                    .collect()
            }),
            // Many solids in one boolean: `let op_kind = match target { … }`.
            ("operations/boolean_general/many.rs", "op_kind", |code| {
                literals_of(code)
                    .into_iter()
                    .filter(|s| s.starts_with("boolean_") && is_kind_literal(s))
                    .collect()
            }),
            // `record_cascade("delete_<entity>_cascade", …)`; the sibling
            // `record_and_push` site is read from `primitive_type` below.
            ("primitives/topology_builder.rs", "kind", |code| {
                literals_of(code)
                    .into_iter()
                    .filter(|s| s.starts_with("delete_") && s.ends_with("_cascade"))
                    .collect()
            }),
            // `RecordedOperation::new(stored.format.kind())`: an import step
            // records one of the two import kinds (`crate::import_replay`).
            ("api-server/src/import_blobs.rs", "stored", |_code| {
                vec![
                    crate::import_replay::IMPORT_STEP_KIND.to_string(),
                    crate::import_replay::IMPORT_ROS_KIND.to_string(),
                ]
            }),
            // `record_csketch_op(state, "<kind>", …)` call sites.
            ("api-server/src/csketch.rs", "kind", |code| {
                code.split("record_csketch_op(")
                    .skip(1)
                    .filter_map(|call| {
                        // The KIND is the second argument; a call passing it
                        // through a variable (`kind`) names no literal there
                        // -- a JSON key later in the call ("corner") is not a
                        // kind.
                        let kind_arg = call.split(',').nth(1).unwrap_or_default();
                        literals_of(kind_arg).into_iter().next()
                    })
                    .filter(|s| is_kind_literal(s))
                    .collect()
            }),
            // `RecordedOperation::new(DIMENSION_UPDATE_EVENT)`: the value of
            // that const. A dotted kind is a drawing event (no B-Rep arm),
            // excluded exactly like a dotted literal above.
            (
                "api-server/src/drawing_annotate.rs",
                "DIMENSION_UPDATE_EVENT",
                |code| {
                    code.split("pub const DIMENSION_UPDATE_EVENT: &str = \"")
                        .nth(1)
                        .and_then(|rest| rest.split('"').next())
                        .filter(|kind| !kind.contains('.'))
                        .map(|kind| vec![kind.to_string()])
                        .unwrap_or_default()
                },
            ),
            // `RecordedOperation::new(hands::LAYOUT_UPDATE_EVENT)`: a layout
            // verb records the kernel's layout-update kind. It is a dotted
            // drawing event (replayed by `drawing_history`, no B-Rep arm),
            // excluded exactly like the dotted kinds above.
            ("api-server/src/drawing_hands.rs", "hands", |_code| {
                Some(geometry_engine::drawing::LAYOUT_UPDATE_EVENT)
                    .filter(|kind| !kind.contains('.'))
                    .map(|kind| vec![kind.to_string()])
                    .unwrap_or_default()
            }),
            // `RecordedOperation::new(kind)` in the part graph's routes: the
            // three part-graph kinds, each with its explicit no-op arm.
            ("api-server/src/part_graph.rs", "kind", |_code| {
                [
                    crate::part_graph_projection::TARGET_DECLARE,
                    crate::part_graph_projection::TARGET_AMEND,
                    crate::part_graph_projection::NODE_COMPLETE,
                ]
                .iter()
                .map(|k| k.to_string())
                .collect()
            }),
            // `RecordedOperation::new(LAYOUT_UPDATE_EVENT)` in the dimension
            // verbs (imported bare from `geometry_engine::drawing`): the SAME
            // dotted layout-update kind as the `hands` site above, replayed by
            // `drawing_history`, no B-Rep arm.
            (
                "api-server/src/drawing_dimensions.rs",
                "LAYOUT_UPDATE_EVENT",
                |_code| {
                    Some(geometry_engine::drawing::LAYOUT_UPDATE_EVENT)
                        .filter(|kind| !kind.contains('.'))
                        .map(|kind| vec![kind.to_string()])
                        .unwrap_or_default()
                },
            ),
            // `RecordedOperation::new(timeline_engine::replay::DRAWING_SET_SHEET_KIND)`:
            // the sheet route records this crate's own sheet-pin kind, a
            // dotted drawing event (replayed by `drawing_history`, no B-Rep
            // arm), excluded exactly like the dotted kinds above.
            (
                "api-server/src/drawing_mgr.rs",
                "timeline_engine",
                |_code| {
                    Some(DRAWING_SET_SHEET_KIND)
                        .filter(|kind| !kind.contains('.'))
                        .map(|kind| vec![kind.to_string()])
                        .unwrap_or_default()
                },
            ),
            // `RecordedOperation::new(DRAWING_SET_SCHEME_KIND)`: the scheme
            // route records this crate's own location-scheme kind, a dotted
            // drawing event like the sheet's pin above.
            (
                "api-server/src/drawing_scheme.rs",
                "DRAWING_SET_SCHEME_KIND",
                |_code| {
                    Some(DRAWING_SET_SCHEME_KIND)
                        .filter(|kind| !kind.contains('.'))
                        .map(|kind| vec![kind.to_string()])
                        .unwrap_or_default()
                },
            ),
        ];

        let mut recorded: BTreeSet<String> = BTreeSet::new();
        let mut dynamic_seen: BTreeSet<String> = BTreeSet::new();
        let mut sites = 0usize;
        let mut generic_sites = 0usize;
        for (name, code) in &sources {
            for piece in code.split("RecordedOperation::new(").skip(1) {
                sites += 1;
                let arg = piece.trim_start();
                if let Some(rest) = arg.strip_prefix('"') {
                    let kind = rest.split('"').next().unwrap_or_default();
                    if !kind.contains('.') {
                        recorded.insert(kind.to_string());
                    }
                    continue;
                }
                let ident: String = arg
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                let site = dynamic_sites
                    .iter()
                    .find(|(suffix, id, _)| name.ends_with(suffix) && *id == ident);
                let Some((suffix, id, extract)) = site else {
                    panic!(
                        concat!(
                            "{name}: `RecordedOperation::new({ident})` is a dynamic recording ",
                            "site this gate does not know; list the kinds it can emit in ",
                            "`dynamic_sites`"
                        ),
                        name = name,
                        ident = ident
                    );
                };
                dynamic_seen.insert(format!("{suffix}:{id}"));
                recorded.extend(extract(code));
            }
            // Events pushed straight onto the timeline as
            // `Operation::Generic { command_type: "<kind>", .. }` (the WS
            // `ExecuteOperation` route, the session-manager command
            // processor) never pass through a `RecordedOperation`.
            for piece in code.split("Generic {").skip(1) {
                let head = piece.split_once('}').map_or(piece, |(h, _)| h);
                if let Some(kind) = head
                    .split("command_type: \"")
                    .nth(1)
                    .and_then(|k| k.split('"').next())
                {
                    generic_sites += 1;
                    if !kind.contains('.') {
                        recorded.insert(kind.to_string());
                    }
                }
            }
            if name.ends_with("primitives/topology_builder.rs") {
                for (variant, dim) in [("Create2D", "2d"), ("Create3D", "3d")] {
                    for piece in code
                        .split(&format!("TimelineOperation::{variant} {{"))
                        .skip(1)
                    {
                        let head = piece.split_once('}').map_or(piece, |(h, _)| h);
                        if let Some(p) = head
                            .split("primitive_type: \"")
                            .nth(1)
                            .and_then(|p| p.split('"').next())
                        {
                            recorded.insert(format!("create_{p}_{dim}"));
                        }
                    }
                }
                for variant in ["Extrude", "Revolve", "Boolean"] {
                    for piece in code
                        .split(&format!("TimelineOperation::{variant} {{"))
                        .skip(1)
                    {
                        let is_pattern = piece
                            .split_once('}')
                            .is_some_and(|(_, after)| after.trim_start().starts_with("=>"));
                        assert!(
                            is_pattern,
                            concat!(
                                "TimelineOperation::{variant} is constructed in production; ",
                                "record_and_push records it under a kind this gate must check"
                            ),
                            variant = variant
                        );
                    }
                }
                if code.contains("TimelineOperation::UpdateParameters {\n") {
                    recorded.insert("update_parameters".to_string());
                }
            }
        }
        assert!(sites >= 60, "scanner found only {sites} recording sites");
        assert!(
            generic_sites >= 1,
            "scanner found no `Generic {{ command_type: \"..\" }}` site; the scan is broken"
        );
        let expected_dynamic: BTreeSet<String> = dynamic_sites
            .iter()
            .map(|(s, i, _)| format!("{s}:{i}"))
            .collect();
        assert_eq!(
            dynamic_seen, expected_dynamic,
            "every listed dynamic site must still exist"
        );
        for kind in ["create_box_3d", "boolean_union", "csketch_trim", "set_name"] {
            assert!(
                recorded.contains(kind),
                "scan missed `{kind}`: {recorded:?}"
            );
        }

        let arms = dispatch_generic_arm_kinds();
        let exempt: BTreeSet<&str> = RECORDED_WITHOUT_ARM.iter().map(|(k, _, _, _)| *k).collect();
        let missing: Vec<&String> = recorded
            .iter()
            .filter(|k| !arms.contains(*k) && !exempt.contains(k.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            concat!(
                "recorded kinds with no replay arm (a part built with one does not ",
                "survive a restart): {missing:?}"
            ),
            missing = missing
        );

        for (kind, reason, scope, needles) in RECORDED_WITHOUT_ARM {
            assert!(
                recorded.contains(*kind),
                "`{kind}` is exempt ({reason}) but nothing records it any more; drop the entry"
            );
            assert!(
                !arms.contains(*kind),
                "`{kind}` has a replay arm; drop its exemption"
            );
            for needle in needles.iter() {
                let callers: Vec<&String> = sources
                    .iter()
                    .filter(|(name, code)| {
                        name.contains(scope)
                            && code.contains(needle)
                            && !code.contains(&format!("fn {}", needle.trim_start_matches('.')))
                    })
                    .map(|(name, _)| name)
                    .collect();
                assert!(
                    callers.is_empty(),
                    "`{kind}` is exempt ({reason}) but production code calls `{needle}`: {callers:?}"
                );
            }
        }
    }
}

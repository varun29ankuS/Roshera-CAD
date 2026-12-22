//! `ModelSnapshot` — deep copy of a [`BRepModel`] for transactional
//! operations.
//!
//! Many kernel operations (fillet, boolean, shell, extrude) mutate
//! several entity stores before they know whether they can commit.
//! When such an operation fails partway through the model is left in
//! an inconsistent state — boundary edges from a half-built fillet,
//! orphaned faces from a broken boolean, validation-failure aftermath
//! from a degenerate spine. The historical answer was "rerun the
//! whole timeline from the previous valid checkpoint", which is
//! O(history) for a single failure.
//!
//! This module provides the load-bearing primitive for F2-δ
//! (validation lifecycle): take a snapshot before the op, drop it
//! cheaply if the op succeeds, restore it if the op fails. It is
//! also the primitive used by the push-pull preview endpoint
//! (PP-1) so the live drag can extrude+tessellate at one offset and
//! roll back before the next drag tick.
//!
//! ## What the snapshot contains
//!
//! - All nine entity stores (`Vertex` / `Curve` / `PCurve` /
//!   `Edge` / `Loop` / `Surface` / `Face` / `Shell` / `Solid`)
//!   deep-copied through each store's `pub(crate) fn deep_copy`.
//!   The deep copies own their own `DashMap` indexes and break
//!   the `Arc<RwLock<…>>` sharing inside each `Solid`'s `features`
//!   and `history` (see `Solid::deep_copy`).
//! - `sketch_planes`, `datums`, `datum_graph`, `location_cache`,
//!   `tolerance` — every field of the model that contributes to
//!   geometric identity.
//! - `solid_construction` — per-solid source-sketch geometry, so a
//!   rolled-back transform undoes the sketch move in lock-step with
//!   the solid (FIX 1 / FIX 2).
//!
//! ## What the snapshot deliberately does NOT capture
//!
//! - `recorder`: a snapshot/restore round-trip is exactly the
//!   semantics of "the operation never happened". Replaying a
//!   recorder event for an operation that never happened would be
//!   wrong. Operation cancellation surfaces through the recorder
//!   contract (only successful ops emit events); the snapshot
//!   layer does not interact with the recorder.
//!
//! ## Cost
//!
//! Approximately O(N) over total topology cardinality, with a copy
//! of every `Vec`-backed buffer and every `DashMap` index rebuilt
//! by iteration. For a 10 k-vertex / 30 k-edge / 5 k-face part this
//! is well under a millisecond and well under 10 MB resident, which
//! is the budget the live-preview path requires.

use crate::math::{Point3, Tolerance};
use crate::primitives::topology_builder::{BRepModel, SketchPlane};
use dashmap::DashMap;

use crate::primitives::curve::CurveStore;
use crate::primitives::datum::{DatumGraph, DatumStore, LocationDescriptorCache};
use crate::primitives::edge::{EdgeId, EdgeStore};
use crate::primitives::face::{FaceId, FaceStore};
use crate::primitives::p_curve::PCurveStore;
use crate::primitives::persistent_id::PersistentId;
use crate::primitives::r#loop::LoopStore;
use crate::primitives::shell::ShellStore;
use crate::primitives::solid::SolidId;
use crate::primitives::solid::SolidStore;
use crate::primitives::surface::SurfaceStore;
use crate::primitives::vertex::VertexId;
use crate::primitives::vertex::VertexStore;
use std::collections::HashMap;

/// Owned deep copy of a [`BRepModel`].
///
/// Constructed via [`ModelSnapshot::take`]; consumed by
/// [`ModelSnapshot::restore`]. Dropping a snapshot without restoring
/// is the success path — the original model has moved on and the
/// snapshot's owned allocations are freed.
#[derive(Debug)]
pub struct ModelSnapshot {
    vertices: VertexStore,
    curves: CurveStore,
    pcurves: PCurveStore,
    edges: EdgeStore,
    loops: LoopStore,
    surfaces: SurfaceStore,
    faces: FaceStore,
    shells: ShellStore,
    solids: SolidStore,
    sketch_planes: DashMap<String, SketchPlane>,
    datums: DatumStore,
    datum_graph: DatumGraph,
    location_cache: LocationDescriptorCache,
    tolerance: Tolerance,
    vertex_pids: HashMap<VertexId, PersistentId>,
    edge_pids: HashMap<EdgeId, PersistentId>,
    face_pids: HashMap<FaceId, PersistentId>,
    solid_pids: HashMap<SolidId, PersistentId>,
    pid_to_vertex: HashMap<PersistentId, VertexId>,
    pid_to_edge: HashMap<PersistentId, EdgeId>,
    pid_to_face: HashMap<PersistentId, FaceId>,
    pid_to_solid: HashMap<PersistentId, SolidId>,
    root_counter: u64,
    allocation_divergences: Vec<crate::primitives::allocation::AllocationFacet>,
    allocation_space: Option<uuid::Uuid>,
    /// GD&T annotation sidecar. Keyed by persistent id (also snapshotted), so a
    /// rolled-back op that authored a tolerance is undone with the geometry.
    gdt: crate::gdt::sidecar::GdtSidecar,
    drf: std::collections::HashMap<
        crate::primitives::solid::SolidId,
        crate::gdt::drf::DatumReferenceFrame,
    >,
    /// Construction-geometry sidecar (FIX 1). Snapshotted so a rolled-back
    /// transform that moved a solid's source sketch is undone in lock-step
    /// with the geometry — otherwise the sketch would stay moved while the
    /// solid rolled back, exactly the divergence FIX 2 exists to catch.
    solid_construction: HashMap<SolidId, crate::primitives::provenance::ConstructionGeometry>,
    /// Assembly-occurrence sidecar: keyed by solid id like the geometry it
    /// describes, so a rolled-back op restores the two together.
    solid_occurrence: HashMap<SolidId, crate::primitives::provenance::AssemblyOccurrence>,
    /// Assembly-placement sidecar, restored with the occurrences.
    solid_placement: HashMap<SolidId, crate::math::Matrix4>,
    /// Missing-part sidecar, restored with the occurrences it sits beside.
    missing_occurrences: Vec<(crate::primitives::provenance::AssemblyOccurrence, String)>,
    /// Label sidecar (names → entities/sections). Keyed by persistent id (also
    /// snapshotted), so a rolled-back op that named a feature is undone with the
    /// geometry — same contract as the GD&T sidecar.
    labels: crate::labels::LabelSidecar,
    /// Which operation made each solid. Keyed by solid id like the geometry:
    /// left out, a copy of the model forgot how every solid was made, and a
    /// rolled-back op left its entry for the next solid given that id.
    solid_provenance: HashMap<SolidId, crate::primitives::provenance::SolidProvenance>,
    /// The recorded inside point of each sphere-cap face, which picks the cap
    /// the tessellator draws. Keyed by face id: left out, a copy lost the hint
    /// of every cap, and a rolled-back op's hint stayed for a reused face id.
    cap_apex_hint: DashMap<FaceId, Point3>,
    /// The document's length unit. Left out, a model swapped for its edited
    /// copy turned an inch document back into millimetres.
    document_unit: crate::units::LengthUnit,
}

impl ModelSnapshot {
    /// Take a deep snapshot of `model`.
    ///
    /// The snapshot is a value-type owning its own allocations; the
    /// original model is borrowed immutably. Cost is O(total topology
    /// cardinality) — see module docs.
    pub fn take(model: &BRepModel) -> Self {
        let sketch_planes = DashMap::with_capacity(model.sketch_planes.len());
        for kv in model.sketch_planes.iter() {
            sketch_planes.insert(kv.key().clone(), kv.value().clone());
        }
        Self {
            vertices: model.vertices.deep_copy(),
            curves: model.curves.deep_copy(),
            pcurves: model.pcurves.deep_copy(),
            edges: model.edges.deep_copy(),
            loops: model.loops.deep_copy(),
            surfaces: model.surfaces.deep_copy(),
            faces: model.faces.deep_copy(),
            shells: model.shells.deep_copy(),
            solids: model.solids.deep_copy(),
            sketch_planes,
            datums: model.datums.deep_copy(),
            datum_graph: model.datum_graph.deep_copy(),
            location_cache: model.location_cache.deep_copy(),
            tolerance: model.tolerance,
            vertex_pids: model.vertex_pids.clone(),
            edge_pids: model.edge_pids.clone(),
            face_pids: model.face_pids.clone(),
            solid_pids: model.solid_pids.clone(),
            pid_to_vertex: model.pid_to_vertex.clone(),
            pid_to_edge: model.pid_to_edge.clone(),
            pid_to_face: model.pid_to_face.clone(),
            pid_to_solid: model.pid_to_solid.clone(),
            root_counter: model.root_counter,
            allocation_divergences: model.allocation_divergences.clone(),
            allocation_space: model.allocation_space,
            gdt: model.gdt.clone(),
            drf: model.drf.clone(),
            solid_construction: model.solid_construction.clone(),
            solid_occurrence: model.solid_occurrence.clone(),
            solid_placement: model.solid_placement.clone(),
            missing_occurrences: model.missing_occurrences.clone(),
            labels: model.labels.clone(),
            solid_provenance: model.solid_provenance.clone(),
            cap_apex_hint: model.cap_apex_hint.clone(),
            document_unit: model.document_unit,
        }
    }

    /// Restore `model` to the state captured at `take` time.
    ///
    /// Consumes the snapshot. The `recorder` field is intentionally
    /// preserved on the model — see module docs.
    pub fn restore(self, model: &mut BRepModel) {
        model.vertices = self.vertices;
        model.curves = self.curves;
        model.pcurves = self.pcurves;
        model.edges = self.edges;
        model.loops = self.loops;
        model.surfaces = self.surfaces;
        model.faces = self.faces;
        model.shells = self.shells;
        model.solids = self.solids;
        model.sketch_planes = self.sketch_planes;
        model.datums = self.datums;
        model.datum_graph = self.datum_graph;
        model.location_cache = self.location_cache;
        model.tolerance = self.tolerance;
        model.vertex_pids = self.vertex_pids;
        model.edge_pids = self.edge_pids;
        model.face_pids = self.face_pids;
        model.solid_pids = self.solid_pids;
        model.pid_to_vertex = self.pid_to_vertex;
        model.pid_to_edge = self.pid_to_edge;
        model.pid_to_face = self.pid_to_face;
        model.pid_to_solid = self.pid_to_solid;
        model.root_counter = self.root_counter;
        model.allocation_divergences = self.allocation_divergences;
        model.allocation_space = self.allocation_space;
        // A restored model's allocation boundary is where it now stands: an
        // operation run on it (a bounded op's clone, a rolled-back attempt)
        // starts here, whatever the original's last record was.
        *model.allocation_mark.lock() = model.allocation_cursor();
        model.gdt = self.gdt;
        model.drf = self.drf;
        model.solid_construction = self.solid_construction;
        model.solid_occurrence = self.solid_occurrence;
        model.solid_placement = self.solid_placement;
        model.missing_occurrences = self.missing_occurrences;
        model.labels = self.labels;
        model.solid_provenance = self.solid_provenance;
        model.cap_apex_hint = self.cap_apex_hint;
        model.document_unit = self.document_unit;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Point3, Vector3};
    use crate::primitives::solid::HistoryNode;
    use crate::primitives::topology_builder::TopologyBuilder;
    use std::collections::HashMap;

    fn build_box_model() -> BRepModel {
        let mut model = BRepModel::new();
        {
            let mut builder = TopologyBuilder::new(&mut model);
            let _ = builder.create_box_3d(10.0, 10.0, 10.0);
        }
        model
    }

    fn topology_counts(model: &BRepModel) -> (usize, usize, usize, usize, usize, usize) {
        (
            model.vertices.len(),
            model.edges.len(),
            model.loops.len(),
            model.faces.len(),
            model.shells.len(),
            model.solids.len(),
        )
    }

    /// A copy of a model is the whole model: how each solid was made, each
    /// sphere cap's inside point and the document's unit go with it, and a
    /// restore takes back what an op wrote to them.
    #[test]
    fn snapshot_carries_provenance_cap_hints_and_the_unit() {
        let mut model = build_box_model();
        let solid = model.solids.iter().next().map(|(id, _)| id).expect("box");
        let face = model.faces.iter().next().map(|(id, _)| id).expect("face");
        let hint = Point3::new(1.0, 2.0, 3.0);
        model.cap_apex_hint.insert(face, hint);
        model.document_unit = crate::units::LengthUnit::Inch;
        assert!(model.solid_provenance(solid).is_some(), "setup");

        let mut copy = BRepModel::new();
        ModelSnapshot::take(&model).restore(&mut copy);
        assert_eq!(
            copy.solid_provenance(solid).map(|p| p.created_by.label()),
            model.solid_provenance(solid).map(|p| p.created_by.label())
        );
        assert!(copy.solid_provenance(solid).is_some());
        assert_eq!(copy.cap_apex_hint.get(&face).map(|h| *h), Some(hint));
        assert_eq!(copy.document_unit, crate::units::LengthUnit::Inch);

        let before = ModelSnapshot::take(&model);
        model.cap_apex_hint.insert(face + 1000, hint);
        model.solid_provenance.remove(&solid);
        before.restore(&mut model);
        assert!(model.cap_apex_hint.get(&(face + 1000)).is_none());
        assert!(model.solid_provenance(solid).is_some());
    }

    fn marker_history_node(id: u32, solid: crate::primitives::solid::SolidId) -> HistoryNode {
        HistoryNode {
            id,
            operation: "snapshot_test_marker".into(),
            inputs: Vec::new(),
            output: solid,
            parameters: HashMap::new(),
            timestamp: std::time::SystemTime::now(),
        }
    }

    #[test]
    fn snapshot_roundtrip_on_empty_model() {
        let mut model = BRepModel::new();
        let snap = ModelSnapshot::take(&model);
        // Mutate something trivial: add a sketch plane.
        let plane = SketchPlane::new(
            "scratch".into(),
            Point3::ORIGIN,
            Vector3::new(0.0, 0.0, 1.0),
            10.0,
        );
        model.sketch_planes.insert("scratch".into(), plane);
        assert_eq!(model.sketch_planes.len(), 1);
        snap.restore(&mut model);
        assert_eq!(model.sketch_planes.len(), 0);
    }

    #[test]
    fn snapshot_roundtrip_preserves_box_topology() {
        let mut model = build_box_model();
        let before = topology_counts(&model);
        let snap = ModelSnapshot::take(&model);

        // Mutate: add a second box. Counts will not match `before`.
        {
            let mut builder = TopologyBuilder::new(&mut model);
            let _ = builder.create_box_3d(1.0, 1.0, 1.0);
        }
        let after_mutation = topology_counts(&model);
        assert_ne!(before, after_mutation, "second box must change counts");

        snap.restore(&mut model);
        let after_restore = topology_counts(&model);
        assert_eq!(
            before, after_restore,
            "restore must reset topology counts to snapshot time"
        );
    }

    #[test]
    fn snapshot_breaks_solid_arc_sharing() {
        // Solid carries `features` and `history` as `Arc<RwLock<…>>`;
        // a naive derived `Clone` would share the inner allocation
        // and a later mutation through the original would leak into
        // the snapshot. `Solid::deep_copy` unshares — verify.
        let mut model = build_box_model();
        let solid_id = model
            .solids
            .iter()
            .next()
            .map(|(id, _)| id)
            .expect("box build produced exactly one solid");
        let history_before = model
            .solids
            .get(solid_id)
            .expect("solid id valid by construction")
            .get_history()
            .len();
        let snap = ModelSnapshot::take(&model);

        // Push a history node on the live solid after the snapshot.
        {
            let solid = model
                .solids
                .get_mut(solid_id)
                .expect("solid id valid by construction");
            solid.add_history(marker_history_node(99_999, solid_id));
            assert_eq!(
                solid.get_history().len(),
                history_before + 1,
                "mutation must extend history"
            );
        }

        snap.restore(&mut model);
        let solid_after = model
            .solids
            .get(solid_id)
            .expect("solid id stable across snapshot/restore");
        assert_eq!(
            solid_after.get_history().len(),
            history_before,
            "restored solid must not see post-snapshot history mutation"
        );

        // Make sure the box is still valid by spot-checking basic counts.
        assert!(model.vertices.len() >= 8);
        assert!(model.faces.len() >= 6);
    }

    #[test]
    fn snapshot_roundtrip_preserves_and_rolls_back_pcurves() {
        use crate::math::Point2;
        use crate::primitives::curve::ParameterRange;
        use crate::primitives::p_curve::{PCurve, PCurve2dKind};

        let mut model = BRepModel::new();
        let seed_id = model
            .pcurves
            .add(PCurve::new(
                7,
                PCurve2dKind::Line {
                    start: Point2::ZERO,
                    end: Point2::new(1.0, 0.0),
                },
                ParameterRange::unit(),
                1e-6,
            ))
            .expect("seed pcurve");
        assert_eq!(model.pcurves.len(), 1);

        let snap = ModelSnapshot::take(&model);

        // Mutate the live store after the snapshot.
        let _added = model
            .pcurves
            .add(PCurve::new(
                11,
                PCurve2dKind::Line {
                    start: Point2::ZERO,
                    end: Point2::new(0.0, 1.0),
                },
                ParameterRange::unit(),
                1e-6,
            ))
            .expect("post-snapshot pcurve");
        assert_eq!(model.pcurves.len(), 2);

        snap.restore(&mut model);
        assert_eq!(model.pcurves.len(), 1, "restore must roll back pcurve adds");
        let kept = model.pcurves.get(seed_id).expect("seed pcurve survives");
        assert_eq!(kept.face, 7);
    }
}

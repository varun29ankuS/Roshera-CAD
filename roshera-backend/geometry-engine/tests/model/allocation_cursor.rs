// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Document-stable kernel ids: the allocation cursor (spec
//! `Roshera-vault/specs/2026-12-11-document-stable-ids.md`).
//!
//! Every recorded operation carries the cursor it started at and the one it
//! ended at, so a replay allocates exactly its ids; the counters never go
//! back (a raise never lowers, a clear keeps them), so no id is handed out
//! twice in a document.

use geometry_engine::operations::recorder::{OperationRecorder, RecordedOperation, RecorderError};
use geometry_engine::primitives::allocation::{AllocationCursor, AllocationFacet};
use geometry_engine::primitives::snapshot::ModelSnapshot;
use geometry_engine::primitives::topology_builder::{BRepModel, TopologyBuilder};
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct Capture {
    records: Mutex<Vec<RecordedOperation>>,
}

impl OperationRecorder for Capture {
    fn record(&self, operation: RecordedOperation) -> Result<(), RecorderError> {
        self.records.lock().unwrap().push(operation);
        Ok(())
    }
}

fn facet(op: &RecordedOperation) -> AllocationFacet {
    op.facets
        .facet::<AllocationFacet>(AllocationFacet::NAME)
        .unwrap_or_else(|| panic!("{} carries no allocation facet", op.kind))
        .unwrap()
}

fn model_with_capture() -> (BRepModel, Arc<Capture>) {
    let mut m = BRepModel::new();
    let capture = Arc::new(Capture::default());
    m.attach_recorder(Some(capture.clone() as Arc<dyn OperationRecorder>));
    (m, capture)
}

/// Each record says where its op began and ended; the next op begins where
/// the last one ended, and the range covers exactly what the op created.
#[test]
fn every_record_carries_where_its_op_began_and_ended() {
    let (mut m, capture) = model_with_capture();
    TopologyBuilder::new(&mut m)
        .create_box_3d(10.0, 10.0, 10.0)
        .unwrap();
    let after_box = m.allocation_cursor();
    TopologyBuilder::new(&mut m)
        .create_box_3d(4.0, 4.0, 4.0)
        .unwrap();
    let after_second = m.allocation_cursor();

    let records = capture.records.lock().unwrap().clone();
    assert!(records.len() >= 2, "two boxes recorded: {records:?}");
    let first = facet(&records[0]);
    let last = facet(records.last().unwrap());
    assert_eq!(
        first.start,
        AllocationCursor::default(),
        "a fresh model starts at zero"
    );
    assert_eq!(first.end, after_box);
    assert_eq!(last.end, after_second);
    assert_eq!(
        last.start, after_box,
        "the second op starts where the first ended"
    );
    assert_eq!(
        after_second.solids - after_box.solids,
        1,
        "one solid in the second range"
    );
    assert_eq!(
        after_second.faces - after_box.faces,
        6,
        "six faces in the second range"
    );
}

/// A raise never lowers a counter, and it is a boundary: the next op starts
/// at the raised cursor.
#[test]
fn a_raise_never_lowers_and_the_next_op_starts_there() {
    let (mut m, capture) = model_with_capture();
    TopologyBuilder::new(&mut m)
        .create_box_3d(10.0, 10.0, 10.0)
        .unwrap();
    let before = m.allocation_cursor();
    let high = AllocationCursor {
        faces: before.faces + 100,
        solids: before.solids + 7,
        ..before
    };
    m.raise_allocation_cursor(high);
    m.raise_allocation_cursor(AllocationCursor::default());
    assert_eq!(m.allocation_cursor(), high, "a lower raise changes nothing");

    let id = TopologyBuilder::new(&mut m)
        .create_box_3d(4.0, 4.0, 4.0)
        .unwrap();
    assert!(
        matches!(id, geometry_engine::primitives::topology_builder::GeometryId::Solid(s) if s == high.solids),
        "the next solid takes the raised id: {id:?}"
    );
    let last = facet(capture.records.lock().unwrap().last().unwrap());
    assert_eq!(
        last.start, high,
        "the op after a raise starts at the raised cursor"
    );
}

/// A clear empties the stores but keeps the counters: a part made after it
/// never takes an id that named something before it.
#[test]
fn a_clear_keeps_the_counters() {
    let mut m = BRepModel::new();
    TopologyBuilder::new(&mut m)
        .create_box_3d(10.0, 10.0, 10.0)
        .unwrap();
    let before = m.allocation_cursor();
    m.clear_geometry();
    assert_eq!(m.solids.len(), 0);
    assert_eq!(
        m.allocation_cursor(),
        before,
        "the counters carry on across a clear"
    );
}

/// A model restored from a snapshot (a bounded op's copy, a rolled-back
/// attempt) starts its next op where it now stands.
#[test]
fn a_restored_model_starts_its_next_op_where_it_stands() {
    let (mut m, _capture) = model_with_capture();
    TopologyBuilder::new(&mut m)
        .create_box_3d(10.0, 10.0, 10.0)
        .unwrap();
    // Orphans left by an op that failed in place: ids used, nothing recorded.
    m.vertices.add(1.0, 2.0, 3.0);
    let with_orphans = m.allocation_cursor();

    let mut copy = BRepModel::new();
    ModelSnapshot::take(&m).restore(&mut copy);
    let capture = Arc::new(Capture::default());
    copy.attach_recorder(Some(capture.clone() as Arc<dyn OperationRecorder>));
    TopologyBuilder::new(&mut copy)
        .create_box_3d(4.0, 4.0, 4.0)
        .unwrap();
    let record = facet(capture.records.lock().unwrap().last().unwrap());
    assert_eq!(
        record.start, with_orphans,
        "the copy's op starts past the orphans"
    );
}

/// A pinned part's model counts its own ids: every step it records says
/// whose numbering its cursors are in, so a replay of the document's model
/// leaves them alone. The document's own model says nothing (`None`).
#[test]
fn a_record_says_whose_numbering_its_cursors_count() {
    let (mut doc, doc_capture) = model_with_capture();
    TopologyBuilder::new(&mut doc)
        .create_box_3d(10.0, 10.0, 10.0)
        .unwrap();
    assert_eq!(
        facet(doc_capture.records.lock().unwrap().last().unwrap()).space,
        None
    );

    let (mut part, part_capture) = model_with_capture();
    let part_id = uuid::Uuid::new_v4();
    part.allocation_space = Some(part_id);
    TopologyBuilder::new(&mut part)
        .create_box_3d(4.0, 4.0, 4.0)
        .unwrap();
    assert_eq!(
        facet(part_capture.records.lock().unwrap().last().unwrap()).space,
        Some(part_id)
    );
}

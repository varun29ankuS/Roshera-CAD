// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A fillet never reports an edge it did not build (NIST CTC 01, defect d).
//!
//! The agent filleted listed edges; the kernel rounded some, dropped the rest
//! silently at a pre-flight, answered "ok", recorded every listed edge as
//! blended (so a retry failed "conflicting blend") and recorded every listed
//! edge as the timeline event's input. The recipe from the findings: the
//! pentagon (0,0),(100,0),(100,80),(90,90),(0,90), 50 thick, R20 on all five
//! vertical edges. The two edges at the ends of the 14.1 mm side cannot take
//! R20; the other three can.

use std::sync::{Arc, Mutex};

use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::diagnostics::{BlendEdgeSkipReason, BlendFailure};
use geometry_engine::operations::extrude::{extrude_polygon, ExtrudeOptions};
use geometry_engine::operations::fillet::{
    fillet_edges, fillet_edges_reported, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::operations::recorder::{OperationRecorder, RecordedOperation, RecorderError};
use geometry_engine::operations::OperationError;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::topology_builder::BRepModel;

/// An L with a foot 15 wide: no ball of 20 goes round the foot's end, whose two
/// edges stand 15 apart between parallel sides.
const PLAN: [(f64, f64); 6] = [
    (0.0, 0.0),
    (100.0, 0.0),
    (100.0, 15.0),
    (50.0, 15.0),
    (50.0, 90.0),
    (0.0, 90.0),
];
const THICK: f64 = 50.0;
const PRISM_VOLUME: f64 = (100.0 * 15.0 + 50.0 * 75.0) * THICK;

#[derive(Debug, Default)]
struct Capture {
    events: Mutex<Vec<RecordedOperation>>,
}

impl OperationRecorder for Capture {
    fn record(&self, operation: RecordedOperation) -> Result<(), RecorderError> {
        self.events
            .lock()
            .expect("capture poisoned")
            .push(operation);
        Ok(())
    }
}

fn foot_prism() -> (BRepModel, u32) {
    let mut m = BRepModel::new();
    let pts: Vec<Point3> = PLAN.iter().map(|&(x, y)| Point3::new(x, y, 0.0)).collect();
    let opts = ExtrudeOptions {
        direction: Vector3::Z,
        distance: THICK,
        ..ExtrudeOptions::default()
    };
    let s = extrude_polygon(&mut m, &pts, opts, Tolerance::default()).expect("prism");
    (m, s)
}

/// The vertical edge standing on profile corner `(x, y)`.
fn vertical_edge_at(m: &BRepModel, x: f64, y: f64) -> EdgeId {
    let mut found = Vec::new();
    for (eid, e) in m.edges.iter() {
        let (Some(a), Some(b)) = (m.vertices.get(e.start_vertex), m.vertices.get(e.end_vertex))
        else {
            continue;
        };
        let (pa, pb) = (a.position, b.position);
        let on = |p: [f64; 3]| (p[0] - x).abs() < 1e-6 && (p[1] - y).abs() < 1e-6;
        if on(pa) && on(pb) && (pa[2] - pb[2]).abs() > 1.0 {
            found.push(eid);
        }
    }
    assert_eq!(
        found.len(),
        1,
        "one vertical edge at ({x},{y}), got {found:?}"
    );
    found[0]
}

fn all_vertical(m: &BRepModel) -> Vec<EdgeId> {
    PLAN.iter()
        .map(|&(x, y)| vertical_edge_at(m, x, y))
        .collect()
}

fn r20(graceful: bool) -> FilletOptions {
    FilletOptions {
        fillet_type: FilletType::Constant(20.0),
        radius: 20.0,
        propagation: PropagationMode::None,
        graceful_corner_skip: graceful,
        ..FilletOptions::default()
    }
}

/// Material a constant-radius fillet removes along a straight vertical edge
/// whose profile corner turns the boundary through `turn` radians.
fn fillet_loss(r: f64, turn: f64) -> f64 {
    r * r * ((turn / 2.0).tan() - turn / 2.0) * THICK
}

fn volume(m: &mut BRepModel, s: u32) -> f64 {
    m.calculate_solid_volume(s).expect("volume")
}

#[test]
fn an_explicit_list_with_unbuildable_edges_is_refused_naming_each_edge() {
    let (mut m, s) = foot_prism();
    let edges = all_vertical(&m);
    let short_side = [edges[1], edges[2]]; // (100,0) and (100,15)
    let faces_before = m.faces.len();

    let err = fillet_edges(&mut m, s, edges.clone(), r20(false))
        .expect_err("R20 cannot round the edges at the 15 mm side: the call must be refused");
    let OperationError::BlendFailed(failure) = &err else {
        panic!("typed BlendFailed refusal expected, got {err:?}");
    };
    let BlendFailure::EdgesNotBuildable { edges: named } = failure.as_ref() else {
        panic!("EdgesNotBuildable expected, got {failure:?}");
    };
    let named_ids: Vec<EdgeId> = named.iter().map(|s| s.edge).collect();
    assert_eq!(
        named_ids,
        short_side.to_vec(),
        "exactly the two short-side edges, in request order"
    );
    for skip in named {
        match &skip.reason {
            BlendEdgeSkipReason::RadiusExceedsNeighbour {
                radius,
                neighbour_length: Some(len),
                ..
            } => {
                assert_eq!(*radius, 20.0);
                assert!(
                    (len - 15.0).abs() < 1e-6,
                    "the limiting neighbour is the 15 mm side, got {len}"
                );
            }
            other => panic!(
                "edge {}: neighbour-room reason expected, got {other:?}",
                skip.edge
            ),
        }
    }
    let msg = err.to_string();
    assert!(
        msg.contains(&format!("edge {}", short_side[0]))
            && msg.contains(&format!("edge {}", short_side[1])),
        "the message names both edges: {msg}"
    );

    // Refused means untouched.
    assert_eq!(m.faces.len(), faces_before, "no face was added or removed");
    assert!((volume(&mut m, s) - PRISM_VOLUME).abs() < 1e-6 * PRISM_VOLUME);
    for e in &edges {
        assert!(
            m.edges.get(*e).is_some(),
            "edge {e} survives a refused call"
        );
    }
}

#[test]
fn the_graceful_report_lists_exactly_the_edges_whose_faces_were_built() {
    let (mut m, s) = foot_prism();
    let capture = Arc::new(Capture::default());
    m.attach_recorder(Some(capture.clone() as Arc<dyn OperationRecorder>));
    let edges = all_vertical(&m);
    let buildable = vec![edges[0], edges[3], edges[4], edges[5]];
    let short_side = vec![edges[1], edges[2]];

    let report = fillet_edges_reported(&mut m, s, edges.clone(), r20(true))
        .expect("round-what-it-can builds the four feasible edges");

    assert_eq!(
        report.built_edges, buildable,
        "built = the four corners away from the foot's end"
    );
    assert_eq!(report.faces.len(), 4, "one roll face per built edge");
    let skipped: Vec<EdgeId> = report.skipped_edges.iter().map(|s| s.edge).collect();
    assert_eq!(
        skipped, short_side,
        "the two short-side edges come back as skipped"
    );

    // The report is the geometry: built edges were consumed by the surgery,
    // skipped edges are still sharp, and the volume is
    // three convex fillets' worth less the concave one's.
    for e in &buildable {
        assert!(
            m.edges.get(*e).is_none(),
            "built edge {e} was replaced by its blend"
        );
    }
    for e in &short_side {
        assert!(m.edges.get(*e).is_some(), "skipped edge {e} is still there");
    }
    let expected = PRISM_VOLUME - 2.0 * fillet_loss(20.0, std::f64::consts::FRAC_PI_2);
    let got = volume(&mut m, s);
    assert!(
        (got - expected).abs() < 1e-3 * expected,
        "volume {got} must equal the R20 fillets' worth ({expected})"
    );

    // The timeline event's inputs are the BUILT edges, and its parameters
    // carry the skipped list and the mode, so a replay asks for exactly the
    // work that was done.
    let events = capture.events.lock().expect("capture poisoned");
    let fillet = events
        .iter()
        .rev()
        .find(|e| e.kind == "fillet_edges")
        .expect("fillet recorded");
    let input_edges: Vec<String> = fillet
        .inputs
        .iter()
        .filter(|i| i.starts_with("edge:"))
        .cloned()
        .collect();
    let want: Vec<String> = buildable.iter().map(|e| format!("edge:{e}")).collect();
    assert_eq!(input_edges, want, "recorded inputs = built edges only");
    assert_eq!(
        fillet.parameters["graceful_corner_skip"],
        serde_json::json!(true)
    );
    assert_eq!(
        fillet.parameters["skipped_edges"]
            .as_array()
            .map(|a| a.len()),
        Some(2),
        "the recorded event keeps the skipped list"
    );
}

#[test]
fn a_retry_after_a_skip_or_a_refusal_is_not_blocked_by_a_blend_record() {
    // After the graceful call skipped the two short-side edges, they are
    // still sharp edges of the part: a retry at a radius that fits must
    // round them, not fail "conflicting blend on edge N".
    let (mut m, s) = foot_prism();
    let edges = all_vertical(&m);
    let short_side = vec![edges[1], edges[2]];
    fillet_edges_reported(&mut m, s, edges.clone(), r20(true)).expect("graceful round");

    let small = FilletOptions {
        fillet_type: FilletType::Constant(5.0),
        radius: 5.0,
        propagation: PropagationMode::None,
        ..FilletOptions::default()
    };
    let report = fillet_edges_reported(&mut m, s, short_side.clone(), small.clone())
        .expect("the skipped edges are not blended: a fitting retry rounds them");
    assert_eq!(report.built_edges, short_side);
    assert!(report.skipped_edges.is_empty());

    // And after an explicit refusal (nothing built, nothing recorded) the
    // feasible subset goes straight through.
    let (mut m2, s2) = foot_prism();
    let edges2 = all_vertical(&m2);
    fillet_edges(&mut m2, s2, edges2.clone(), r20(false)).expect_err("refused");
    let feasible = vec![edges2[0], edges2[3], edges2[4], edges2[5]];
    let report2 = fillet_edges_reported(&mut m2, s2, feasible.clone(), r20(false))
        .expect("the feasible edges after a refusal");
    assert_eq!(report2.built_edges, feasible);
    let expected = PRISM_VOLUME - 2.0 * fillet_loss(20.0, std::f64::consts::FRAC_PI_2);
    let got = volume(&mut m2, s2);
    assert!(
        (got - expected).abs() < 1e-3 * expected,
        "volume {got} vs {expected}"
    );
}

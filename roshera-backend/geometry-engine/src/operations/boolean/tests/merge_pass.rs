use super::*;

// =============================================
// merge_same_origin_fragments (Task #36 Slice 2)
// =============================================

/// Build a minimal `BRepModel` carrying a single XY plane surface,
/// the four corner vertices of an outer rectangle, the four corner
/// vertices of an inner axis-aligned square, the eight straight
/// edges that close each cycle, and return
/// `(surface_id, outer_edges, inner_edges)` ready to drop into a
/// `SplitFace` boundary.
///
/// Geometry:
///   * Outer: `(0,0)–(4,0)–(4,4)–(0,4)` (CCW in UV looking +Z).
///   * Inner: `(1,1)–(3,1)–(3,3)–(1,3)` (CCW in UV; centroid at
///     `(2,2)`, which lies strictly inside the outer rectangle).
///
/// All vertices are at `z=0` so projection onto the XY plane is
/// the identity. Each edge carries a `Line` curve with start/end
/// matching the vertex pair.
fn make_rect_in_rect_fixture(
    model: &mut BRepModel,
) -> (
    crate::primitives::surface::SurfaceId,
    Vec<(EdgeId, bool)>,
    Vec<(EdgeId, bool)>,
) {
    use crate::primitives::curve::{Line, ParameterRange};
    use crate::primitives::edge::EdgeOrientation;
    use crate::primitives::surface::Plane;

    let plane = Plane::from_point_normal(Point3::ORIGIN, Vector3::Z).expect("xy plane");
    let surface_id = model.surfaces.add(Box::new(plane));

    let mk_v = |model: &mut BRepModel, x: f64, y: f64| model.vertices.add(x, y, 0.0);
    let mk_edge = |model: &mut BRepModel, va, vb, ps: Point3, pe: Point3| -> EdgeId {
        let curve_id = model.curves.add(Box::new(Line::new(ps, pe)));
        let edge = crate::primitives::edge::Edge::new(
            0,
            va,
            vb,
            curve_id,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        );
        model.edges.add(edge)
    };

    // Outer rectangle.
    let ov0 = mk_v(model, 0.0, 0.0);
    let ov1 = mk_v(model, 4.0, 0.0);
    let ov2 = mk_v(model, 4.0, 4.0);
    let ov3 = mk_v(model, 0.0, 4.0);
    let oe0 = mk_edge(
        model,
        ov0,
        ov1,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(4.0, 0.0, 0.0),
    );
    let oe1 = mk_edge(
        model,
        ov1,
        ov2,
        Point3::new(4.0, 0.0, 0.0),
        Point3::new(4.0, 4.0, 0.0),
    );
    let oe2 = mk_edge(
        model,
        ov2,
        ov3,
        Point3::new(4.0, 4.0, 0.0),
        Point3::new(0.0, 4.0, 0.0),
    );
    let oe3 = mk_edge(
        model,
        ov3,
        ov0,
        Point3::new(0.0, 4.0, 0.0),
        Point3::new(0.0, 0.0, 0.0),
    );

    // Inner square.
    let iv0 = mk_v(model, 1.0, 1.0);
    let iv1 = mk_v(model, 3.0, 1.0);
    let iv2 = mk_v(model, 3.0, 3.0);
    let iv3 = mk_v(model, 1.0, 3.0);
    let ie0 = mk_edge(
        model,
        iv0,
        iv1,
        Point3::new(1.0, 1.0, 0.0),
        Point3::new(3.0, 1.0, 0.0),
    );
    let ie1 = mk_edge(
        model,
        iv1,
        iv2,
        Point3::new(3.0, 1.0, 0.0),
        Point3::new(3.0, 3.0, 0.0),
    );
    let ie2 = mk_edge(
        model,
        iv2,
        iv3,
        Point3::new(3.0, 3.0, 0.0),
        Point3::new(1.0, 3.0, 0.0),
    );
    let ie3 = mk_edge(
        model,
        iv3,
        iv0,
        Point3::new(1.0, 3.0, 0.0),
        Point3::new(1.0, 1.0, 0.0),
    );

    (
        surface_id,
        vec![(oe0, true), (oe1, true), (oe2, true), (oe3, true)],
        vec![(ie0, true), (ie1, true), (ie2, true), (ie3, true)],
    )
}

/// Hex-in-rect Difference case: the source face produced two
/// sibling fragments — an outer rect (Outside the cutter) and an
/// inner square (Inside the cutter) — and the merge pass attaches
/// the inner square's reversed boundary to the outer's
/// `inner_loops`, dropping the inner fragment from the survivor
/// list. After Slice 3 wires this nesting into the topology
/// builder, the result is a single Face with one outer loop and
/// one inner hole loop.
#[test]
fn merge_pass_nests_inner_in_outer_under_difference() {
    let mut model = BRepModel::new();
    let (surface_id, outer_edges, inner_edges) = make_rect_in_rect_fixture(&mut model);

    let original_face: FaceId = 99;
    let from_solid: SolidId = 0; // solid_a
    let faces = vec![
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: outer_edges,
            classification: FaceClassification::Outside,
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: inner_edges.clone(),
            classification: FaceClassification::Inside,
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    let merged = merge_same_origin_fragments(
        &model,
        faces,
        BooleanOp::Difference,
        0,
        1,
        &Tolerance::default(),
    );

    assert_eq!(
        merged.len(),
        1,
        "expected the inner fragment to be absorbed; survivors = {}",
        merged.len(),
    );
    let outer = &merged[0];
    assert_eq!(
        outer.classification,
        FaceClassification::Outside,
        "the surviving fragment must be the outer one",
    );
    assert_eq!(
        outer.inner_loops.len(),
        1,
        "expected one inner-loop hole; got {}",
        outer.inner_loops.len(),
    );
    let hole = &outer.inner_loops[0];
    assert_eq!(
        hole.len(),
        inner_edges.len(),
        "hole loop edge count must equal the inner fragment's boundary edge count",
    );
    // Reversed walk: edges in opposite order with flipped `forward` bits.
    for (h, src) in hole.iter().zip(inner_edges.iter().rev()) {
        assert_eq!(
            h.0, src.0,
            "hole edge id must match source (reversed order)"
        );
        assert_eq!(h.1, !src.1, "hole edge forward bit must be flipped");
    }
}

/// Same fixture under Intersection: the outer rectangle would be
/// dropped (Outside the cutter) and the inner square kept (Inside
/// the cutter). Nesting is the wrong answer here — the inner
/// fragment must stand alone as a standalone face after selection.
/// The merge pass therefore leaves both fragments un-merged.
#[test]
fn merge_pass_skips_nesting_under_intersection() {
    let mut model = BRepModel::new();
    let (surface_id, outer_edges, inner_edges) = make_rect_in_rect_fixture(&mut model);

    let original_face: FaceId = 99;
    let from_solid: SolidId = 0;
    let faces = vec![
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: outer_edges,
            classification: FaceClassification::Outside,
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: inner_edges,
            classification: FaceClassification::Inside,
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    let merged = merge_same_origin_fragments(
        &model,
        faces,
        BooleanOp::Intersection,
        0,
        1,
        &Tolerance::default(),
    );

    assert_eq!(
        merged.len(),
        2,
        "Intersection should not merge: both fragments live on",
    );
    assert!(
        merged.iter().all(|f| f.inner_loops.is_empty()),
        "no fragment should carry an inner_loops hint",
    );
}

/// Two fragments from the same source face whose boundaries are
/// geometrically disjoint (neither contains the other in UV) must
/// remain as separate siblings — the merge pass only nests when
/// the containment test fires.
#[test]
fn merge_pass_skips_disjoint_siblings() {
    use crate::primitives::curve::{Line, ParameterRange};
    use crate::primitives::edge::EdgeOrientation;
    use crate::primitives::surface::Plane;

    let mut model = BRepModel::new();
    let plane = Plane::from_point_normal(Point3::ORIGIN, Vector3::Z).expect("xy plane");
    let surface_id = model.surfaces.add(Box::new(plane));

    let mk_v = |model: &mut BRepModel, x: f64, y: f64| model.vertices.add(x, y, 0.0);
    let mk_edge = |model: &mut BRepModel, va, vb, ps: Point3, pe: Point3| -> EdgeId {
        let curve_id = model.curves.add(Box::new(Line::new(ps, pe)));
        let edge = crate::primitives::edge::Edge::new(
            0,
            va,
            vb,
            curve_id,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        );
        model.edges.add(edge)
    };

    // Square A at (0..1, 0..1) — disjoint from square B at (5..6, 5..6).
    let a0 = mk_v(&mut model, 0.0, 0.0);
    let a1 = mk_v(&mut model, 1.0, 0.0);
    let a2 = mk_v(&mut model, 1.0, 1.0);
    let a3 = mk_v(&mut model, 0.0, 1.0);
    let ae0 = mk_edge(
        &mut model,
        a0,
        a1,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(1.0, 0.0, 0.0),
    );
    let ae1 = mk_edge(
        &mut model,
        a1,
        a2,
        Point3::new(1.0, 0.0, 0.0),
        Point3::new(1.0, 1.0, 0.0),
    );
    let ae2 = mk_edge(
        &mut model,
        a2,
        a3,
        Point3::new(1.0, 1.0, 0.0),
        Point3::new(0.0, 1.0, 0.0),
    );
    let ae3 = mk_edge(
        &mut model,
        a3,
        a0,
        Point3::new(0.0, 1.0, 0.0),
        Point3::new(0.0, 0.0, 0.0),
    );

    let b0 = mk_v(&mut model, 5.0, 5.0);
    let b1 = mk_v(&mut model, 6.0, 5.0);
    let b2 = mk_v(&mut model, 6.0, 6.0);
    let b3 = mk_v(&mut model, 5.0, 6.0);
    let be0 = mk_edge(
        &mut model,
        b0,
        b1,
        Point3::new(5.0, 5.0, 0.0),
        Point3::new(6.0, 5.0, 0.0),
    );
    let be1 = mk_edge(
        &mut model,
        b1,
        b2,
        Point3::new(6.0, 5.0, 0.0),
        Point3::new(6.0, 6.0, 0.0),
    );
    let be2 = mk_edge(
        &mut model,
        b2,
        b3,
        Point3::new(6.0, 6.0, 0.0),
        Point3::new(5.0, 6.0, 0.0),
    );
    let be3 = mk_edge(
        &mut model,
        b3,
        b0,
        Point3::new(5.0, 6.0, 0.0),
        Point3::new(5.0, 5.0, 0.0),
    );

    let original_face: FaceId = 77;
    let from_solid: SolidId = 0;
    let faces = vec![
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: vec![(ae0, true), (ae1, true), (ae2, true), (ae3, true)],
            classification: FaceClassification::Outside,
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: vec![(be0, true), (be1, true), (be2, true), (be3, true)],
            classification: FaceClassification::Inside,
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    let merged = merge_same_origin_fragments(
        &model,
        faces,
        BooleanOp::Difference,
        0,
        1,
        &Tolerance::default(),
    );

    assert_eq!(
        merged.len(),
        2,
        "disjoint siblings must both survive: no UV containment, no merge",
    );
    assert!(
        merged.iter().all(|f| f.inner_loops.is_empty()),
        "no fragment should carry an inner_loops hint",
    );
}

/// `uv_point_in_polygon`: basic positive / negative / boundary
/// behaviour on a unit-square polygon.
#[test]
fn uv_point_in_polygon_unit_square() {
    let square: Vec<(f64, f64)> = vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
    assert!(uv_point_in_polygon(&square, (0.5, 0.5)));
    assert!(!uv_point_in_polygon(&square, (1.5, 0.5)));
    assert!(!uv_point_in_polygon(&square, (-0.5, 0.5)));
    // Degenerate input: <3 vertices is treated as "no containment".
    assert!(!uv_point_in_polygon(&[(0.0, 0.0), (1.0, 1.0)], (0.5, 0.5)));
}

// =====================================================================
// EXACT PREDICATES Slice-1 REDs (spec 2026-07-16, census §2.3 row #10).
//
// Each case below was found by `tests/adversarial_predicate_census.rs`
// (seeded corpus vs a BigRational oracle — every finite f64 is an exact
// dyadic rational, so the recorded truth is ground truth, not opinion).
// The raw ray-cast implementations returned the WRONG side because the
// `x_cross` division rounds across the query point. GREEN since the
// Slice-2 exact-core migration; these are its mutation proof (reverting
// a call site to the float compare re-fails them).
// =====================================================================

/// Slice-2 RED: `point_in_polygon_2d` lies on an edge-graze query.
/// Oracle truth: OUTSIDE (the +x ray's crossing parity is even); the
/// division-based cast counts one crossing too many.
#[test]
fn point_in_polygon_2d_exact_on_edge_graze() {
    let poly: Vec<(f64, f64)> = vec![
        (7.225625928452673, 2.7768500608312636),
        (6.072631636028047, 2.672881766295894),
        (-2.5291854002345886, 4.638069284829017),
        (-7.650869387878803, 2.918458308232573),
        (8.586012336985753, -2.444888441654245),
    ];
    let p = (2.5467869206826865, -0.45001894902491996);
    assert!(
        !point_in_polygon_2d(p.0, p.1, &poly),
        "rational-oracle truth is OUTSIDE (census first v1 lie); \
             the raw f64 ray cast reports inside"
    );
}

/// Slice-2 RED: `uv_point_in_polygon` lies on an edge-graze query.
/// Oracle truth: INSIDE; the t-parameter division rounds the crossing
/// to the wrong side of the query.
#[test]
fn uv_point_in_polygon_exact_on_edge_graze() {
    let poly: Vec<(f64, f64)> = vec![
        (-1.239582485255542, 7.479570865958778),
        (-4.238166112769274, 7.81764288716935),
        (-5.78909933898001, -5.872542076305808),
    ];
    let p = (-5.540080621045283, -5.141711495058385);
    assert!(
        uv_point_in_polygon(&poly, p),
        "rational-oracle truth is INSIDE (census first v2 lie); \
             the raw f64 ray cast reports outside"
    );
}

/// Slice-2 RED: `segments_properly_intersect_2d` misses a genuine proper
/// crossing whose orientation quad has one determinant within ulps of
/// zero (an endpoint almost on the other segment's carrier line).
/// Oracle truth: the four rational orientation signs are strictly
/// opposite on both quads — a proper crossing.
#[test]
fn segments_properly_intersect_2d_exact_on_near_collinear_quad() {
    let p1 = (0.968691646732285, 0.8609623040483099);
    let p2 = (0.8139453654162878, 0.42924481339292414);
    let p3 = (1.2341322683967864, 0.5444102712336032);
    let p4 = (0.5099263106731315, 0.34591881397829927);
    assert!(
        segments_properly_intersect_2d(p1, p2, p3, p4),
        "rational-oracle truth is a PROPER CROSSING (census first \
             crossing lie); the raw f64 cross products miss it"
    );
}

/// Degenerate input: empty fragment vector returns empty without
/// panicking. Guards against `groups.values()` UB on an empty
/// HashMap and against the `Vec::with_capacity(0 - 0)` arithmetic
/// being silently mis-handled.
#[test]
fn merge_pass_empty_input_returns_empty() {
    let model = BRepModel::new();
    let merged = merge_same_origin_fragments(
        &model,
        Vec::new(),
        BooleanOp::Difference,
        0,
        1,
        &Tolerance::default(),
    );
    assert!(merged.is_empty(), "empty input must yield empty output");
}

/// A single fragment in a group cannot nest with itself: the group's
/// `indices.len() < 2` short-circuit must skip the pair-iteration
/// entirely. Verifies the fragment survives unmodified.
#[test]
fn merge_pass_single_fragment_passes_through() {
    let mut model = BRepModel::new();
    let (surface_id, outer_edges, _inner) = make_rect_in_rect_fixture(&mut model);

    let original_face: FaceId = 99;
    let from_solid: SolidId = 0;
    let faces = vec![SplitFace {
        was_split: true,
        original_face,
        surface: surface_id,
        boundary_edges: outer_edges.clone(),
        classification: FaceClassification::Outside,
        from_solid,
        interior_point: None,
        inner_loops: Vec::new(),
    }];

    let merged = merge_same_origin_fragments(
        &model,
        faces,
        BooleanOp::Difference,
        0,
        1,
        &Tolerance::default(),
    );

    assert_eq!(merged.len(), 1, "single fragment must survive untouched");
    assert!(
        merged[0].inner_loops.is_empty(),
        "single fragment must not pick up any nesting",
    );
    assert_eq!(merged[0].boundary_edges, outer_edges);
}

/// Two fragments with the same `original_face` but different
/// `from_solid` ids belong to different groups (one per source
/// solid). The merge pass must not cross the group boundary even
/// when their UV polygons would nest. Pins the group key contract.
#[test]
fn merge_pass_skips_cross_solid_grouping() {
    let mut model = BRepModel::new();
    let (surface_id, outer_edges, inner_edges) = make_rect_in_rect_fixture(&mut model);

    let original_face: FaceId = 99;
    let faces = vec![
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: outer_edges,
            classification: FaceClassification::Outside,
            from_solid: 0, // solid_a
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: inner_edges,
            classification: FaceClassification::Inside,
            from_solid: 1, // solid_b — different group key
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    let merged = merge_same_origin_fragments(
        &model,
        faces,
        BooleanOp::Difference,
        0,
        1,
        &Tolerance::default(),
    );

    assert_eq!(
        merged.len(),
        2,
        "fragments from different source solids must not merge",
    );
    assert!(
        merged.iter().all(|f| f.inner_loops.is_empty()),
        "no fragment should carry an inner_loops hint",
    );
}

/// Two fragments from the same solid but different `original_face`
/// ids must not merge — the merge pass restores hole topology
/// within a single source face, not across faces. Pins the second
/// half of the group key contract.
#[test]
fn merge_pass_skips_cross_face_grouping() {
    let mut model = BRepModel::new();
    let (surface_id, outer_edges, inner_edges) = make_rect_in_rect_fixture(&mut model);

    let faces = vec![
        SplitFace {
            was_split: true,
            original_face: 99,
            surface: surface_id,
            boundary_edges: outer_edges,
            classification: FaceClassification::Outside,
            from_solid: 0,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face: 100, // different source face
            surface: surface_id,
            boundary_edges: inner_edges,
            classification: FaceClassification::Inside,
            from_solid: 0,
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    let merged = merge_same_origin_fragments(
        &model,
        faces,
        BooleanOp::Difference,
        0,
        1,
        &Tolerance::default(),
    );

    assert_eq!(
        merged.len(),
        2,
        "fragments from different source faces must not merge",
    );
    assert!(
        merged.iter().all(|f| f.inner_loops.is_empty()),
        "no fragment should carry an inner_loops hint",
    );
}

/// Outer fragment arrives with a pre-populated `inner_loops`
/// (representing nesting already discovered by an upstream pass).
/// The merge pass must **append** to it, not replace, so the
/// final outer carries both the pre-existing loop and the newly
/// discovered one.
#[test]
fn merge_pass_preserves_existing_inner_loops() {
    let mut model = BRepModel::new();
    let (surface_id, outer_edges, inner_edges) = make_rect_in_rect_fixture(&mut model);

    // Synthesise a pre-existing inner_loops entry (a single dummy
    // edge id with a known forward bit) so we can assert the
    // merge pass's append-not-replace contract.
    use crate::primitives::curve::{Line, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation};
    let dummy_vs = model.vertices.add(99.0, 99.0, 0.0);
    let dummy_ve = model.vertices.add(99.0, 100.0, 0.0);
    let dummy_curve = model.curves.add(Box::new(Line::new(
        Point3::new(99.0, 99.0, 0.0),
        Point3::new(99.0, 100.0, 0.0),
    )));
    let dummy_edge = model.edges.add(Edge::new(
        0,
        dummy_vs,
        dummy_ve,
        dummy_curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ));
    let pre_existing = vec![(dummy_edge, true)];

    let original_face: FaceId = 99;
    let from_solid: SolidId = 0;
    let faces = vec![
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: outer_edges,
            classification: FaceClassification::Outside,
            from_solid,
            interior_point: None,
            inner_loops: vec![pre_existing.clone()],
        },
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: inner_edges,
            classification: FaceClassification::Inside,
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    let merged = merge_same_origin_fragments(
        &model,
        faces,
        BooleanOp::Difference,
        0,
        1,
        &Tolerance::default(),
    );

    assert_eq!(merged.len(), 1, "inner fragment must be absorbed");
    let outer = &merged[0];
    assert_eq!(
        outer.inner_loops.len(),
        2,
        "pre-existing inner loop must be preserved, new loop appended",
    );
    assert_eq!(
        outer.inner_loops[0], pre_existing,
        "pre-existing loop must remain at index 0 (append semantics)",
    );
    assert_eq!(
        outer.inner_loops[1].len(),
        4,
        "newly discovered inner loop must be the absorbed inner's 4-edge boundary",
    );
}

/// One outer rect with TWO disjoint inner squares nested inside.
/// The merge pass must absorb both inners and attach each as a
/// separate inner_loops entry on the survivor.
#[test]
fn merge_pass_handles_multiple_holes_in_one_outer() {
    use crate::primitives::surface::Plane;

    let mut model = BRepModel::new();
    let plane = Plane::from_point_normal(Point3::ORIGIN, Vector3::Z).expect("xy plane");
    let surface_id = model.surfaces.add(Box::new(plane));

    // Outer 10x10 rect; two inner 1x1 squares far apart inside it.
    let outer = mk_square_edges(&mut model, 0.0, 0.0, 10.0, 10.0);
    let inner_a = mk_square_edges(&mut model, 1.0, 1.0, 2.0, 2.0);
    let inner_b = mk_square_edges(&mut model, 7.0, 7.0, 8.0, 8.0);

    let original_face: FaceId = 50;
    let from_solid: SolidId = 0;
    let faces = vec![
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: outer,
            classification: FaceClassification::Outside,
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: inner_a,
            classification: FaceClassification::Inside,
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: inner_b,
            classification: FaceClassification::Inside,
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    let merged = merge_same_origin_fragments(
        &model,
        faces,
        BooleanOp::Difference,
        0,
        1,
        &Tolerance::default(),
    );

    assert_eq!(
        merged.len(),
        1,
        "both inner squares must be absorbed into the outer rect",
    );
    let outer = &merged[0];
    assert_eq!(
        outer.classification,
        FaceClassification::Outside,
        "the surviving fragment must be the outer one",
    );
    assert_eq!(
        outer.inner_loops.len(),
        2,
        "outer must carry two distinct hole loops",
    );
    for hole in &outer.inner_loops {
        assert_eq!(hole.len(), 4, "each hole must be a 4-edge square loop");
    }
}

/// Two same-origin fragments both classified `Outside` — under
/// `Difference`, both survive selection (`from_a` solids' outside
/// fragments are kept). The merge pass must NOT absorb the inner
/// (both faces stay), but it MUST attach the inner's reversed rim
/// to the outer as a hole loop: in a DCEL partition a fragment
/// strictly inside another's UV polygon is by construction the
/// outer's hole region, and without the shared rim EdgeIds the two
/// kept faces land in disconnected shell components (box∪cylinder
/// with the cap flush on a box face failed exactly this way —
/// `component 1 has only 1 planar face`).
#[test]
fn merge_pass_attaches_hole_when_both_fragments_survive_difference() {
    let mut model = BRepModel::new();
    let (surface_id, outer_edges, inner_edges) = make_rect_in_rect_fixture(&mut model);

    let original_face: FaceId = 99;
    let from_solid: SolidId = 0; // solid_a, so Outside is kept by Difference
    let faces = vec![
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: outer_edges,
            classification: FaceClassification::Outside,
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: inner_edges,
            classification: FaceClassification::Outside, // both Outside
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    let merged = merge_same_origin_fragments(
        &model,
        faces,
        BooleanOp::Difference,
        0,
        1,
        &Tolerance::default(),
    );

    assert_eq!(
        merged.len(),
        2,
        "both fragments survive selection — the island must NOT be absorbed",
    );
    let outer = merged
        .iter()
        .find(|f| !f.inner_loops.is_empty())
        .expect("the containing outer must carry the island's rim as a hole loop");
    assert_eq!(
        outer.inner_loops.len(),
        1,
        "exactly one hole loop (the kept island's reversed rim)",
    );
    assert_eq!(
        outer.inner_loops[0].len(),
        4,
        "the hole must be the island's 4-edge square loop",
    );
    let islands: Vec<_> = merged.iter().filter(|f| f.inner_loops.is_empty()).collect();
    assert_eq!(islands.len(), 1, "the island itself carries no holes");
}

/// Mirror of the Difference case under Union: outer Outside is
/// kept, inner Inside is dropped → merge must fire (the kept
/// outer absorbs the dropped inner's reversed boundary). Pins
/// that the keep/drop rule is applied per-operation, not
/// hard-coded to Difference.
#[test]
fn merge_pass_nests_inner_in_outer_under_union() {
    let mut model = BRepModel::new();
    let (surface_id, outer_edges, inner_edges) = make_rect_in_rect_fixture(&mut model);

    let original_face: FaceId = 99;
    let from_solid: SolidId = 0;
    let faces = vec![
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: outer_edges,
            classification: FaceClassification::Outside, // Union keeps Outside
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
        SplitFace {
            was_split: true,
            original_face,
            surface: surface_id,
            boundary_edges: inner_edges,
            classification: FaceClassification::Inside, // Union drops Inside
            from_solid,
            interior_point: None,
            inner_loops: Vec::new(),
        },
    ];

    let merged =
        merge_same_origin_fragments(&model, faces, BooleanOp::Union, 0, 1, &Tolerance::default());

    assert_eq!(
        merged.len(),
        1,
        "inner fragment must be absorbed under Union"
    );
    assert_eq!(merged[0].inner_loops.len(), 1, "outer carries one hole");
}

/// `uv_polygon_strictly_contains` is directional / asymmetric: a
/// strictly smaller polygon B can be contained in A, but A cannot
/// be contained in B. Guards against accidentally symmetric
/// implementations (e.g. "do any vertex of one lie in the other").
#[test]
fn uv_polygon_strictly_contains_directional() {
    let big: Vec<(f64, f64)> = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
    let small: Vec<(f64, f64)> = vec![(2.0, 2.0), (3.0, 2.0), (3.0, 3.0), (2.0, 3.0)];
    assert!(
        uv_polygon_strictly_contains(&big, &small),
        "big polygon must contain small polygon",
    );
    assert!(
        !uv_polygon_strictly_contains(&small, &big),
        "small polygon must NOT contain big polygon — directional contract",
    );
}

/// Equal-vertex polygons: every vertex of inner lies ON the
/// boundary of outer. The ray-cast is non-strict at edges
/// (the half-open interval `v1 <= v && v2 > v` deliberately
/// counts one edge but not the other), so the result is
/// unspecified at vertices. Pin the observed behaviour:
/// `uv_polygon_strictly_contains` must NOT return true in both
/// directions, otherwise the merge pass would pick an arbitrary
/// "outer" and silently corrupt nesting for concentric duplicate
/// fragments.
#[test]
fn uv_polygon_strictly_contains_rejects_concentric_duplicates() {
    let a: Vec<(f64, f64)> = vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
    let b = a.clone();
    let a_in_b = uv_polygon_strictly_contains(&b, &a);
    let b_in_a = uv_polygon_strictly_contains(&a, &b);
    assert!(
        !(a_in_b && b_in_a),
        "duplicate concentric polygons must not be reported as containing each other \
             in BOTH directions (a_in_b={a_in_b}, b_in_a={b_in_a})",
    );
}

/// Degenerate input — either polygon has < 3 vertices — must
/// return false rather than panic or accept by default.
#[test]
fn uv_polygon_strictly_contains_degenerate_inputs() {
    let triangle: Vec<(f64, f64)> = vec![(0.0, 0.0), (2.0, 0.0), (1.0, 2.0)];
    let two_pts: Vec<(f64, f64)> = vec![(0.0, 0.0), (1.0, 0.0)];
    let one_pt: Vec<(f64, f64)> = vec![(0.5, 0.5)];
    let empty: Vec<(f64, f64)> = vec![];
    assert!(!uv_polygon_strictly_contains(&triangle, &two_pts));
    assert!(!uv_polygon_strictly_contains(&two_pts, &triangle));
    assert!(!uv_polygon_strictly_contains(&triangle, &one_pt));
    assert!(!uv_polygon_strictly_contains(&triangle, &empty));
    assert!(!uv_polygon_strictly_contains(&empty, &triangle));
}

/// Partial overlap (neither nests fully): both polygons share
/// some vertices on the other side of the boundary. Must reject
/// in both directions — the merge pass relies on this to avoid
/// nesting siblings produced by overlapping (but not nested)
/// face splits.
#[test]
fn uv_polygon_strictly_contains_partial_overlap() {
    // Square A spans [0..2, 0..2]; square B spans [1..3, 1..3] —
    // overlap in [1..2, 1..2] but neither contains the other.
    let a: Vec<(f64, f64)> = vec![(0.0, 0.0), (2.0, 0.0), (2.0, 2.0), (0.0, 2.0)];
    let b: Vec<(f64, f64)> = vec![(1.0, 1.0), (3.0, 1.0), (3.0, 3.0), (1.0, 3.0)];
    assert!(
        !uv_polygon_strictly_contains(&a, &b),
        "overlapping non-nested polygons must not be reported as nested (a⊃b)",
    );
    assert!(
        !uv_polygon_strictly_contains(&b, &a),
        "overlapping non-nested polygons must not be reported as nested (b⊃a)",
    );
}

/// `uv_point_in_polygon` on a non-convex (concave L-shape)
/// polygon: the ray-cast must correctly identify interior points
/// of the L and reject points in the concavity. Guards against
/// implementations that assume convex polygons.
#[test]
fn uv_point_in_polygon_concave_l_shape() {
    // L-shape: outline of an "L" anchored at origin, 3 wide, 3 tall,
    // with the upper-right 2x2 quadrant carved out.
    let l: Vec<(f64, f64)> = vec![
        (0.0, 0.0),
        (3.0, 0.0),
        (3.0, 1.0),
        (1.0, 1.0),
        (1.0, 3.0),
        (0.0, 3.0),
    ];
    // Interior points (inside the L itself).
    assert!(uv_point_in_polygon(&l, (0.5, 0.5)), "in horizontal leg");
    assert!(uv_point_in_polygon(&l, (0.5, 2.5)), "in vertical leg");
    // Point in the carved-out quadrant — must be Outside.
    assert!(
        !uv_point_in_polygon(&l, (2.0, 2.0)),
        "concavity must classify as Outside",
    );
    // Point far outside the L's bounding box.
    assert!(!uv_point_in_polygon(&l, (5.0, 5.0)), "outside bbox");
}

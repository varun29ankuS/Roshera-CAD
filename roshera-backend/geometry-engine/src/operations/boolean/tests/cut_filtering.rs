use super::*;

/// Task #54 fixtures: a face whose boundary carries a full circular rim.
/// Returns `(model, graph, rim_edge)` with the rim registered as a
/// `Boundary` edge.
///
/// Mirrors the nozzle throat (`frustum_union_frustum_throat_27`): the two
/// frustums meet along a shared r=6 circle at z=-12, which is at once a rim
/// of both cone faces and the true surface-surface intersection.
fn rim_fixture() -> (BRepModel, IntersectionGraph, EdgeId) {
    use crate::primitives::curve::{Circle, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation};

    let mut model = BRepModel::new();
    let rim = Circle::new(Point3::new(0.0, 0.0, -12.0), Vector3::Z, 6.0).expect("rim");
    let rim_curve = model.curves.add(Box::new(rim));
    let seam = model.vertices.add_or_find(6.0, 0.0, -12.0, 1e-9);
    let rim_edge = model.edges.add(Edge::new(
        0,
        seam,
        seam,
        rim_curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ));
    let mut graph = IntersectionGraph::new();
    graph.add_edge(rim_edge, EdgeType::Boundary);
    (model, graph, rim_edge)
}

/// Add an arc of the rim circle spanning `[t0, t1]` of the full turn as a
/// `Splitting` cut, with fresh endpoint vertices at its own ends.
fn add_rim_arc_cut(
    model: &mut BRepModel,
    graph: &mut IntersectionGraph,
    t0: f64,
    t1: f64,
) -> EdgeId {
    use crate::primitives::curve::{Arc, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation};

    let two_pi = std::f64::consts::PI * 2.0;
    let (a0, a1) = (t0 * two_pi, t1 * two_pi);
    let arc = Arc::new(Point3::new(0.0, 0.0, -12.0), Vector3::Z, 6.0, a0, a1).expect("arc");
    let v0 = model
        .vertices
        .add_or_find(6.0 * a0.cos(), 6.0 * a0.sin(), -12.0, 1e-9);
    let v1 = model
        .vertices
        .add_or_find(6.0 * a1.cos(), 6.0 * a1.sin(), -12.0, 1e-9);
    let curve = model.curves.add(Box::new(arc));
    let eid = model.edges.add(Edge::new(
        0,
        v0,
        v1,
        curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ));
    graph.add_edge(eid, EdgeType::Splitting);
    eid
}

/// Task #54: a cut lying ON a boundary rim but spanning only PART of it —
/// with fresh endpoint vertices in the rim's interior — must be recognised
/// as boundary-coincident.
///
/// The predecessor filters keyed on the cut's endpoint VERTEX PAIR matching
/// a boundary edge's vertex pair, so a partial arc whose endpoints are fresh
/// vertices matched nothing and survived as a splitting edge, duplicating a
/// stretch of the rim. Coincidence is a property of GEOMETRY, not of
/// endpoint identity: a cut lying on the rim retraces it whether it covers
/// all of the rim or a twelfth of it.
#[test]
fn partial_arc_on_rim_is_boundary_coincident() {
    let (mut model, mut graph, _rim) = rim_fixture();
    // One twelfth of the rim, matching the observed traced fragment.
    let frag = add_rim_arc_cut(&mut model, &mut graph, 0.0, 1.0 / 12.0);
    graph.resolve_vertices(&model);
    assert!(
        graph.edges.contains_key(&frag),
        "fixture must register the fragment as a splitting edge"
    );

    drop_cuts_coincident_with_boundary(&mut graph, &model, &Tolerance::default());

    assert!(
        !graph.edges.contains_key(&frag),
        "a cut lying on the rim for a twelfth of its length still RETRACES the rim \
and must be dropped; leaving it duplicates rim topology and breaks the DCEL cycle walk"
    );
}

/// Guard for the fix above: dropping must be driven by lying ON the
/// boundary, never by being short. A stubby cut in the face INTERIOR is a
/// legitimate splitting curve and must survive — this is what separates a
/// geometric coincidence test from a fragment filter, which would silently
/// discard valid open branches.
#[test]
fn short_interior_cut_is_kept() {
    use crate::primitives::curve::{Line, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation};

    let (mut model, mut graph, _rim) = rim_fixture();
    // A short chord well inside the rim (radius 6): (0,0) to (0.5,0.5).
    let v0 = model.vertices.add_or_find(0.0, 0.0, -12.0, 1e-9);
    let v1 = model.vertices.add_or_find(0.5, 0.5, -12.0, 1e-9);
    let line = Line::new(Point3::new(0.0, 0.0, -12.0), Point3::new(0.5, 0.5, -12.0));
    let curve = model.curves.add(Box::new(line));
    let cut = model.edges.add(Edge::new(
        0,
        v0,
        v1,
        curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ));
    graph.add_edge(cut, EdgeType::Splitting);
    graph.resolve_vertices(&model);

    drop_cuts_coincident_with_boundary(&mut graph, &model, &Tolerance::default());

    assert!(
        graph.edges.contains_key(&cut),
        "a short cut in the face interior is a genuine split and must be kept — \
coincidence must be decided by lying on the boundary, not by length"
    );
}

/// Guard: a cut lying on a boundary edge's underlying CURVE but outside that
/// edge's own parametric extent is not retracing it and must be kept.
///
/// Built on a straight line so the projection genuinely lands ON the curve
/// with a near-zero residual, leaving the parametric extent as the ONLY
/// thing that can distinguish the two stretches. (An arc fixture cannot test
/// this: `closest_point` clamps to the arc, so the residual alone rejects
/// the cut and the extent check is never exercised.)
///
/// Shape: one curve is the line x in [0, 10] at y=0, z=-12. The boundary
/// edge covers only x in [0, 3]. The cut lies on x in [5, 7] — same line,
/// disjoint stretch, so it splits the face and must survive.
#[test]
fn cut_on_boundary_curve_outside_its_extent_is_kept() {
    use crate::primitives::curve::{Line, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation};

    let mut model = BRepModel::new();
    let spine = Line::new(Point3::new(0.0, 0.0, -12.0), Point3::new(10.0, 0.0, -12.0));
    let spine_curve = model.curves.add(Box::new(spine));

    // Boundary edge: only the first 30% of the line (x in [0, 3]).
    let v_a = model.vertices.add_or_find(0.0, 0.0, -12.0, 1e-9);
    let v_b = model.vertices.add_or_find(3.0, 0.0, -12.0, 1e-9);
    let bnd = model.edges.add(Edge::new(
        0,
        v_a,
        v_b,
        spine_curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 0.3),
    ));
    let mut graph = IntersectionGraph::new();
    graph.add_edge(bnd, EdgeType::Boundary);

    // Cut: a separate stretch of the SAME line, x in [5, 7].
    let cut_line = Line::new(Point3::new(5.0, 0.0, -12.0), Point3::new(7.0, 0.0, -12.0));
    let cut_curve = model.curves.add(Box::new(cut_line));
    let v_c = model.vertices.add_or_find(5.0, 0.0, -12.0, 1e-9);
    let v_d = model.vertices.add_or_find(7.0, 0.0, -12.0, 1e-9);
    let cut_edge = model.edges.add(Edge::new(
        0,
        v_c,
        v_d,
        cut_curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ));
    graph.add_edge(cut_edge, EdgeType::Splitting);
    graph.resolve_vertices(&model);

    drop_cuts_coincident_with_boundary(&mut graph, &model, &Tolerance::default());

    assert!(
        graph.edges.contains_key(&cut_edge),
        "a cut on the boundary edge's underlying CURVE but outside that edge's \
parametric extent lies on a different stretch entirely — it splits the face and \
must be kept"
    );
}

/// Task #54 RED (fragmented rim): a cut that retraces a rim which a prior
/// pre-split has broken into several boundary arcs must still be recognised
/// as boundary-coincident.
///
/// This is the measured mechanism behind `frustum_union_frustum_throat_27`.
/// The unified marcher (#55) traces the shared throat as a full closed
/// circle. Imprinting it registers the cut and then
/// `presplit_boundary_t_junctions` splits the rim boundary edge at the cut's
/// endpoints, so by the time `drop_cuts_coincident_with_boundary` runs the
/// rim is no longer one edge but a chain of arcs over the SAME circle curve.
/// The full-circle cut lies across every arc; no single arc contains all of
/// its samples. The earlier formulation asked "does one boundary edge
/// contain every sample", answered no, kept the cut, and it doubled the rim
/// (`loop[0] edges=[2, 44, 43, 42, 2, ...]`, edge 2 traversed twice → 198
/// boundary edges).
///
/// Coincidence with the rim is a property of the rim as a whole, not of any
/// one fragment of it: every sample of the cut lies on SOME rim arc.
#[test]
fn cut_retracing_a_presplit_fragmented_rim_is_dropped() {
    use crate::primitives::curve::{Circle, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation};

    let mut model = BRepModel::new();
    // One rim circle curve, shared by both boundary arcs — exactly what a
    // pre-split of a closed rim produces (sub-ranges of one curve).
    let rim = Circle::new(Point3::new(0.0, 0.0, -12.0), Vector3::Z, 6.0).expect("rim");
    let rim_curve = model.curves.add(Box::new(rim));
    let seam = model.vertices.add_or_find(6.0, 0.0, -12.0, 1e-9);
    let mid = model.vertices.add_or_find(-6.0, 0.0, -12.0, 1e-9);
    // Rim fragmented into two half-circle boundary arcs [0,0.5] and [0.5,1].
    let arc_a = model.edges.add(Edge::new(
        0,
        seam,
        mid,
        rim_curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 0.5),
    ));
    let arc_b = model.edges.add(Edge::new(
        0,
        mid,
        seam,
        rim_curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.5, 1.0),
    ));
    let mut graph = IntersectionGraph::new();
    graph.add_edge(arc_a, EdgeType::Boundary);
    graph.add_edge(arc_b, EdgeType::Boundary);

    // Cut: the whole rim, on the same circle, as one splitting edge.
    let cut = add_rim_arc_cut(&mut model, &mut graph, 0.0, 1.0);
    graph.resolve_vertices(&model);
    assert!(
        graph.edges.contains_key(&cut),
        "fixture must register the whole-rim cut as a splitting edge"
    );

    drop_cuts_coincident_with_boundary(&mut graph, &model, &Tolerance::default());

    assert!(
        !graph.edges.contains_key(&cut),
        "a cut retracing a rim that was pre-split into arcs still retraces the \
rim; each sample lands on one arc or another and the cut must be dropped, not \
kept to double the rim"
    );
}

/// Task #54 RED (marched residual): a cut that is a MARCHED approximation of
/// the rim — off it by a few × the distance tolerance, as the surface-surface
/// marcher legitimately produces near a shallow-angle (near-tangent)
/// intersection — must still be recognised as boundary-coincident.
///
/// The throat of two coaxial cones is where they meet at a shallow angle.
/// The marcher's corrector drives its constraint residual to `tol` but the
/// near-tangency amplifies that into a positional error of ~1.16e-6 at
/// tol=1e-6 (measured on `frustum_union_frustum_throat_27`). Judged at
/// exactly 1·tol the throat curve reads as "off the rim" and is kept,
/// doubling it. The coincidence band must budget for the marched residual.
///
/// Fixture: a cut arc on a circle offset radially by 1.5e-6 from the rim —
/// above 1·tol (would be rejected by the old band) and far below the real
/// feature scale.
#[test]
fn marched_cut_offset_within_coincidence_band_is_dropped() {
    use crate::primitives::curve::{Arc, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation};

    let (mut model, mut graph, _rim) = rim_fixture();

    // A quarter-turn arc on a circle 1.5e-6 outside the rim (radius
    // 6 + 1.5e-6): every sample lies 1.5e-6 off the true rim.
    let offset = 6.0 + 1.5e-6;
    let two_pi = std::f64::consts::PI * 2.0;
    let (a0, a1) = (0.0, 0.25 * two_pi);
    let arc = Arc::new(Point3::new(0.0, 0.0, -12.0), Vector3::Z, offset, a0, a1).expect("arc");
    let v0 = model
        .vertices
        .add_or_find(offset * a0.cos(), offset * a0.sin(), -12.0, 1e-9);
    let v1 = model
        .vertices
        .add_or_find(offset * a1.cos(), offset * a1.sin(), -12.0, 1e-9);
    let curve = model.curves.add(Box::new(arc));
    let cut = model.edges.add(Edge::new(
        0,
        v0,
        v1,
        curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ));
    graph.add_edge(cut, EdgeType::Splitting);
    graph.resolve_vertices(&model);

    drop_cuts_coincident_with_boundary(&mut graph, &model, &Tolerance::default());

    assert!(
        !graph.edges.contains_key(&cut),
        "a marched cut sitting 1.5e-6 off the rim (a few × the 1e-6 tolerance, \
as a near-tangent intersection legitimately produces) still retraces the rim and \
must be dropped; a 1·tol band rejects it and lets it double the rim"
    );
}

//! Crossings are found between EDGES, not between their carrier curves.
//!
//! The blister tray's X drill (2026-12-10): a drafted cone strip's side edge
//! rides a STEP B-spline whose parameters run 0..14, and the T-junction
//! pre-split had cut it into three sub-edges at the drill's two cut ends.
//! `compute_edge_intersections` searched each cut against the WHOLE carrier of
//! every sub-edge, so a cut "crossed" the sub-edge below it at a point on the
//! sub-edge above; and it read the hit's native parameter (6.9) against 0..1,
//! so the hit counted as that sub-edge's end vertex. The cut was split at its
//! start onto a vertex 2.3 mm away -- a zero-length edge joining two distant
//! vertices -- and the face's region walk went round it twice: the cone wall
//! came out unsplit and the drill left the part open.

use super::super::edge_intersections::compute_edge_intersections;
use super::*;
use crate::primitives::curve::{Line, NurbsCurve, ParameterRange};
use crate::primitives::edge::{Edge, EdgeOrientation};

/// Every graph edge starts and ends where its curve does over its range.
fn edges_end_on_their_curves(model: &BRepModel, graph: &IntersectionGraph) -> Vec<String> {
    let mut bad = Vec::new();
    for (&eid, ge) in &graph.edges {
        let Some(edge) = model.edges.get(eid) else {
            continue;
        };
        let Some(curve) = model.curves.get(edge.curve_id) else {
            continue;
        };
        for (vid, t) in [
            (ge.start_vertex, edge.param_range.start),
            (ge.end_vertex, edge.param_range.end),
        ] {
            let (Some(p), Ok(q)) = (model.vertices.get_position(vid), curve.point_at(t)) else {
                continue;
            };
            let gap = ((p[0] - q.x).powi(2) + (p[1] - q.y).powi(2) + (p[2] - q.z).powi(2)).sqrt();
            if gap > 1e-6 {
                bad.push(format!(
                    "edge {eid} vertex v{vid} at ({:.3},{:.3},{:.3}) is {gap:.3} from its curve at t={t}",
                    p[0], p[1], p[2]
                ));
            }
        }
    }
    bad
}

/// A cut ending within tolerance PAST a stretch's end meets the stretch at
/// its end; one ending far past it meets nothing. The stretch filter dropped
/// every hit whose parameter left the stretch by more than 1e-9, so the
/// end-point polish's terminal hits a fit residual beyond the end (s =
/// 1.000009 on a NURBS barrel's cap line) were lost and the pocket's cut arcs
/// dangled (8 open edges, 2026-12-10 gate). The test is in 3D: the stretch's
/// end within the distance tolerance of the hit keeps it, clamped to the end.
///
/// Mutation: drop every hit off the stretch again (the 1e-9 parameter slack)
/// -> the near hit is lost -> RED.
#[test]
fn a_cut_ending_a_hair_past_a_stretch_meets_its_end() {
    use super::super::edge_intersections::find_edge_crossings;
    let carrier = NurbsCurve::from_bspline(
        1,
        vec![Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 0.0, 0.0)],
        vec![0.0, 0.0, 10.0, 10.0],
    )
    .expect("carrier");
    let tol = Tolerance::default();
    let hair = 0.5 * tol.distance();
    // The cut starts half a tolerance beyond the stretch [0, 4]'s end.
    let near = Line::new(
        Point3::new(4.0 + hair, 0.0, 0.0),
        Point3::new(4.0 + hair, 5.0, 0.0),
    );
    let hits = find_edge_crossings(&near, (0.0, 1.0), &carrier, (0.0, 4.0), &tol).expect("search");
    assert_eq!(
        hits.len(),
        1,
        "the cut meets the stretch at its end: {hits:?}"
    );
    let (ta, tb, _) = hits[0];
    assert!(
        ta.abs() < 1e-9 && (tb - 4.0).abs() < 1e-9,
        "at the cut's start and the stretch's end: {hits:?}"
    );
    // A cut starting 2 units past the end meets nothing.
    let far = Line::new(Point3::new(6.0, 0.0, 0.0), Point3::new(6.0, 5.0, 0.0));
    let none = find_edge_crossings(&far, (0.0, 1.0), &carrier, (0.0, 4.0), &tol).expect("search");
    assert!(
        none.is_empty(),
        "a cut far past the stretch meets nothing: {none:?}"
    );
}

/// The end-point polish of the crossing search projects a curve's end onto
/// the OTHER curve's whole carrier: a cut starting on the carrier past a
/// sub-edge's end was "polished" onto that point, a parameter outside the
/// sub-edge, read as the sub-edge's end vertex 9 mm away (the blister floor's
/// hole round a dome; its section line ended right on the hole's carrier).
///
/// Mutation: keep hits outside either edge's stretch -> the cut is split
/// onto the sub-edge's far end -> RED.
#[test]
fn a_cut_from_a_circle_meets_no_other_stretch_of_it() {
    use crate::primitives::curve::Circle;
    let mut model = BRepModel::new();
    // As a STEP rim: the circle's exact rational spline (a FREEFORM carrier,
    // whose terminal hits reuse the edge's end vertex).
    let circle = Circle::new(Point3::ORIGIN, Vector3::Z, 10.0)
        .expect("circle")
        .to_nurbs();
    let tau = std::f64::consts::TAU;
    let at = |a: f64| Point3::new(10.0 * a.cos(), 10.0 * a.sin(), 0.0);
    let carrier = model.curves.add(Box::new(circle));
    // The sub-edge over angles 0..0.4 turn, and the cut starting on the
    // circle at 0.7 turn, running out radially.
    let (a0, a1, ac) = (0.0, 0.4 * tau, 0.7 * tau);
    let v0 = model.vertices.add_or_find(at(a0).x, at(a0).y, 0.0, 1e-9);
    let v1 = model.vertices.add_or_find(at(a1).x, at(a1).y, 0.0, 1e-9);
    let c0 = model.vertices.add_or_find(at(ac).x, at(ac).y, 0.0, 1e-9);
    let out = at(ac) * 1.5;
    let c1 = model.vertices.add_or_find(out.x, out.y, 0.0, 1e-9);
    let (t0, t1) = {
        let c = model.curves.get(carrier).expect("carrier");
        let range = c.parameter_range();
        let t1 = c
            .closest_point(&at(a1), Tolerance::from_distance(1e-12))
            .expect("project")
            .0;
        (range.start, t1)
    };
    let stretch = model.edges.add(Edge::new(
        0,
        v0,
        v1,
        carrier,
        EdgeOrientation::Forward,
        ParameterRange::new(t0, t1),
    ));
    let cut_curve = model.curves.add(Box::new(Line::new(at(ac), out)));
    let cut = model.edges.add(Edge::new(
        0,
        c0,
        c1,
        cut_curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ));
    let mut graph = IntersectionGraph::new();
    graph.add_edge(stretch, EdgeType::Boundary);
    graph.add_edge(cut, EdgeType::Splitting);

    let tol = Tolerance::default();
    compute_edge_intersections(&mut graph, &mut model, &tol).expect("edge intersections");

    let bad = edges_end_on_their_curves(&model, &graph);
    assert!(
        bad.is_empty(),
        "edges that do not end on their curves:\n{}",
        bad.join("\n")
    );
    let cut_edges: Vec<(u32, u32)> = graph
        .edges
        .values()
        .filter(|ge| ge.edge_type == EdgeType::Splitting)
        .map(|ge| (ge.start_vertex, ge.end_vertex))
        .collect();
    assert_eq!(
        cut_edges,
        vec![(c0, c1)],
        "the cut meets nothing: it stays one edge"
    );
}

/// Mutation: search the whole carrier curves again -> the cut "crosses" the
/// sub-edge below at x = 7, the hit reads as that sub-edge's end (t = 7 > 1),
/// and the cut is split onto x = 4 -> RED (measured before the fix).
#[test]
fn a_cut_meets_only_the_sub_edge_it_lies_on() {
    let mut model = BRepModel::new();
    // Carrier: the x axis from 0 to 10, parameters 0..10 (as STEP B-splines are).
    let carrier = NurbsCurve::from_bspline(
        1,
        vec![Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 0.0, 0.0)],
        vec![0.0, 0.0, 10.0, 10.0],
    )
    .expect("carrier");
    let carrier = model.curves.add(Box::new(carrier));
    let v0 = model.vertices.add_or_find(0.0, 0.0, 0.0, 1e-9);
    let v1 = model.vertices.add_or_find(4.0, 0.0, 0.0, 1e-9);
    let c0 = model.vertices.add_or_find(7.0, 0.0, 0.0, 1e-9);
    let v2 = model.vertices.add_or_find(10.0, 0.0, 0.0, 1e-9);
    let c1 = model.vertices.add_or_find(7.0, 5.0, 0.0, 1e-9);
    let sub = |model: &mut BRepModel, a, b, t0, t1| {
        model.edges.add(Edge::new(
            0,
            a,
            b,
            carrier,
            EdgeOrientation::Forward,
            ParameterRange::new(t0, t1),
        ))
    };
    // The boundary after the T-junction pre-split at the cut's start x = 7.
    let below = sub(&mut model, v0, v1, 0.0, 4.0);
    let mid = sub(&mut model, v1, c0, 4.0, 7.0);
    let above = sub(&mut model, c0, v2, 7.0, 10.0);
    let cut_curve = model.curves.add(Box::new(Line::new(
        Point3::new(7.0, 0.0, 0.0),
        Point3::new(7.0, 5.0, 0.0),
    )));
    let cut = model.edges.add(Edge::new(
        0,
        c0,
        c1,
        cut_curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ));
    let mut graph = IntersectionGraph::new();
    for e in [below, mid, above] {
        graph.add_edge(e, EdgeType::Boundary);
    }
    graph.add_edge(cut, EdgeType::Splitting);

    let tol = Tolerance::default();
    compute_edge_intersections(&mut graph, &mut model, &tol).expect("edge intersections");

    let bad = edges_end_on_their_curves(&model, &graph);
    assert!(
        bad.is_empty(),
        "edges that do not end on their curves:\n{}",
        bad.join("\n")
    );
    let cut_edges: Vec<(u32, u32)> = graph
        .edges
        .values()
        .filter(|ge| ge.edge_type == EdgeType::Splitting)
        .map(|ge| (ge.start_vertex, ge.end_vertex))
        .collect();
    assert_eq!(
        cut_edges,
        vec![(c0, c1)],
        "the cut crosses nothing: it stays one edge"
    );
}

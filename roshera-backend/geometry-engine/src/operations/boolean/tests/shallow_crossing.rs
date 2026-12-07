//! A shallow crossing is a crossing (module review finding #7).
//!
//! `compute_edge_intersections` skipped every hit whose tangents met at under
//! ~0.57 degrees as "touching, not crossing", whatever the distance the curve
//! travels on the far side. A circle of radius 10.0004 crossing the line
//! y = 10 meets it at 0.51 degrees but runs 4e-4 past it -- 400 times the
//! distance tolerance -- so the line must split where the circle crosses it.
//! A circle EXACTLY tangent to the line (#86) must still not split it.

use super::super::edge_intersections::compute_edge_intersections;
use super::*;
use crate::primitives::curve::{Circle, Line, ParameterRange};
use crate::primitives::edge::{Edge, EdgeOrientation};

/// The line y = 10, x -20..20, as a Boundary edge, and a full circle of
/// radius `r` about the origin as one Splitting edge.
fn line_and_circle(r: f64) -> (BRepModel, IntersectionGraph) {
    let mut model = BRepModel::new();
    let line = Line::new(Point3::new(-20.0, 10.0, 0.0), Point3::new(20.0, 10.0, 0.0));
    let l0 = model.vertices.add_or_find(-20.0, 10.0, 0.0, 1e-9);
    let l1 = model.vertices.add_or_find(20.0, 10.0, 0.0, 1e-9);
    let line_curve = model.curves.add(Box::new(line));
    let line_edge = model.edges.add(Edge::new(
        0,
        l0,
        l1,
        line_curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ));
    let circle = Circle::new(Point3::ORIGIN, Vector3::Z, r).expect("circle");
    let range = circle.parameter_range();
    let seam = circle.point_at(range.start).expect("seam point");
    let s = model.vertices.add_or_find(seam.x, seam.y, seam.z, 1e-9);
    let circle_curve = model.curves.add(Box::new(circle));
    let circle_edge = model.edges.add(Edge::new(
        0,
        s,
        s,
        circle_curve,
        EdgeOrientation::Forward,
        ParameterRange::new(range.start, range.end),
    ));
    let mut graph = IntersectionGraph::new();
    graph.add_edge(line_edge, EdgeType::Boundary);
    graph.add_edge(circle_edge, EdgeType::Splitting);
    (model, graph)
}

/// Graph nodes lying on the line y = 10 strictly between its two ends.
fn split_points_on_the_line(model: &BRepModel, graph: &IntersectionGraph) -> Vec<f64> {
    let mut xs: Vec<f64> = graph
        .nodes
        .keys()
        .filter_map(|&vid| model.vertices.get_position(vid))
        .filter(|p| (p[1] - 10.0).abs() < 1e-6 && p[0].abs() < 19.0)
        .map(|p| p[0])
        .collect();
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    xs
}

/// Mutation: restore "under 0.57 degrees is a touch" -> no split -> RED.
#[test]
fn a_shallow_crossing_splits_the_line_where_the_circle_crosses_it() {
    let r: f64 = 10.0004;
    let (mut model, mut graph) = line_and_circle(r);
    let tol = Tolerance::default();
    presplit_closed_loop_edges(&mut graph, &mut model, &tol).expect("presplit");
    compute_edge_intersections(&mut graph, &mut model, &tol).expect("edge intersections");
    let x = (r * r - 100.0).sqrt();
    let xs = split_points_on_the_line(&model, &graph);
    eprintln!("split points on the line: {xs:?} (expected +-{x:.6})");
    assert_eq!(xs.len(), 2, "the circle crosses the line twice: {xs:?}");
    assert!(
        (xs[0] + x).abs() < 1e-6 && (xs[1] - x).abs() < 1e-6,
        "{xs:?}"
    );
}

/// Guard (#86): a circle exactly tangent to the line touches it once and
/// does not cross; the line must not be split.
#[test]
fn an_exactly_tangent_circle_does_not_split_the_line() {
    let (mut model, mut graph) = line_and_circle(10.0);
    let tol = Tolerance::default();
    presplit_closed_loop_edges(&mut graph, &mut model, &tol).expect("presplit");
    compute_edge_intersections(&mut graph, &mut model, &tol).expect("edge intersections");
    let xs = split_points_on_the_line(&model, &graph);
    assert!(xs.is_empty(), "a tangent touch is not a crossing: {xs:?}");
}

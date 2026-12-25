// Reason: test code -- panicking (unwrap/expect/assert) is the failure signal.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::primitives::curve::NurbsCurve;
use crate::primitives::edge::{Edge, EdgeOrientation};

/// A model of one edge: the Bezier curve through control points spaced evenly
/// along x from 0 to 10, at the heights given.
fn bezier(heights: &[f64]) -> (BRepModel, u32) {
    let mut m = BRepModel::new();
    let n = heights.len() - 1;
    let points: Vec<Point3> = heights
        .iter()
        .enumerate()
        .map(|(k, &y)| Point3::new(10.0 * k as f64 / n as f64, y, 0.0))
        .collect();
    let (s, e) = (
        m.vertices.add(0.0, heights[0], 0.0),
        m.vertices.add(10.0, heights[n], 0.0),
    );
    let knots = [vec![0.0; n + 1], vec![1.0; n + 1]].concat();
    let curve = NurbsCurve::new(n, points, vec![1.0; n + 1], knots).unwrap();
    let curve = m.curves.add(Box::new(curve));
    let edge = Edge::new_auto_range(0, s, e, curve, EdgeOrientation::Forward);
    let edge = m.edges.add(edge);
    (m, edge)
}

/// `y = h·x(4x − 1)(2x − 1)(4x − 3)(x − 1)` crosses its chord at a quarter, a
/// half and three quarters of its length: three points on the chord do not
/// make an edge straight, and its box holds its crests.
#[test]
fn a_wave_through_its_own_chord_is_not_straight() {
    let h = 20.0;
    let (m, id) = bezier(&[0.0, 0.6, -1.3, 1.3, -0.6, 0.0].map(|y| y * h));
    let mut pool = VertexPool::new(tol::LINEAR).unwrap();
    let e = read_edge(&m, id, &mut pool).unwrap();
    for f in [0.25, 0.5, 0.75] {
        assert!(e.curve.point_at(f).unwrap().y.abs() < 1e-12);
    }
    assert!(!e.straight && e.freeform);
    for k in 0..=1000 {
        let y = e.curve.point_at(f64::from(k) / 1000.0).unwrap().y;
        assert!(e.bbox.0.y <= y && y <= e.bbox.1.y, "{y} in {:?}", e.bbox);
    }
}

/// A line written as a spline is straight, and a parabola's arc, a conic, is
/// not taken for a freeform curve.
#[test]
fn a_spline_that_is_a_line_or_a_conic_is_read_as_one() {
    let read = |heights: &[f64]| {
        let (m, id) = bezier(heights);
        let mut pool = VertexPool::new(tol::LINEAR).unwrap();
        let e = read_edge(&m, id, &mut pool).unwrap();
        (e.straight, e.freeform)
    };
    assert_eq!(read(&[1.0, 2.0, 3.0, 4.0]), (true, false));
    assert_eq!(read(&[0.0, 5.0, 0.0]), (false, false));
    assert_eq!(read(&[0.0, 5.0, 5.0, 0.0]), (false, true));
}

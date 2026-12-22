use super::*;

/// A circle that crosses a straight line transversally must report BOTH
/// crossings. Regression guard for the pattern-search refinement in
/// `find_curve_curve_intersections`: the previous step-halving-every-iteration
/// refinement converged only for crossings within ~2× the seed step, so a
/// circle crossing a box edge (the sphere corner-poke case) refined to a
/// non-zero residual and was dropped, leaving the planar face un-imprinted.
#[test]
fn circle_line_transversal_crossings_found() {
    use crate::primitives::curve::{Circle, Line};
    // Circle centre (0,2,0), normal +Y, r=2.75 in the x-z plane; line at
    // x=2, y=2, z∈[-2,2]. Cross at (2,2,±1.887).
    let circle = Circle::new(
        Point3::new(0.0, 2.0, 0.0),
        Vector3::new(0.0, 1.0, 0.0),
        2.75,
    )
    .expect("circle");
    let line = Line::new(Point3::new(2.0, 2.0, -2.0), Point3::new(2.0, 2.0, 2.0));
    let tol = Tolerance::default();
    let hits = find_curve_curve_intersections(&circle, &line, &tol).expect("xsect");
    assert_eq!(hits.len(), 2, "both transversal crossings must be found");
    for (ta, _tb, d) in &hits {
        assert!(
            *d < tol.distance(),
            "crossing residual {d:.2e} above tolerance"
        );
        let p = circle.point_at(*ta).unwrap();
        assert!(
            (p.x - 2.0).abs() < 1e-4 && (p.z.abs() - 1.887).abs() < 1e-2,
            "crossing at unexpected point ({:.3},{:.3},{:.3})",
            p.x,
            p.y,
            p.z
        );
    }
}

#[test]
fn crossing_lines_yield_one_intersection() {
    // Sanity: two perpendicular lines crossing in the middle should
    // yield exactly one hit at (t_a, t_b) ≈ (0.5, 0.5).
    use crate::primitives::curve::Line;

    let line_a = Line::new(Point3::new(0.0, 5.0, 0.0), Point3::new(10.0, 5.0, 0.0));
    let line_b = Line::new(Point3::new(5.0, 0.0, 0.0), Point3::new(5.0, 10.0, 0.0));

    let tol = Tolerance::default();
    let hits = find_curve_curve_intersections(&line_a, &line_b, &tol).unwrap();

    assert_eq!(hits.len(), 1, "Crossing lines should yield 1 hit");
    let (t_a, t_b, dist) = hits[0];
    assert!(dist < tol.distance(), "Hit distance {dist} exceeds tol");
    assert!((t_a - 0.5).abs() < 0.05, "Expected t_a ≈ 0.5, got {t_a}");
    assert!((t_b - 0.5).abs() < 0.05, "Expected t_b ≈ 0.5, got {t_b}");
}

#[test]
fn line_through_circle_yields_two_crossings() {
    // A diameter line through a circle of radius 5 produces two
    // crossings — one at each end of the diameter. The closest-point
    // search returns only the global minimum (the deepest of two
    // ties), so the boolean's split-op loop would emit a single
    // T-junction and the face arrangement loop closure would fail.
    use crate::primitives::curve::{Circle, Line};

    let circle = Circle::new(Point3::ORIGIN, Vector3::Z, 5.0).unwrap();
    let line = Line::new(Point3::new(-10.0, 0.0, 0.0), Point3::new(10.0, 0.0, 0.0));
    let tol = Tolerance::default();

    let hits = find_curve_curve_intersections(&line, &circle, &tol).unwrap();

    assert_eq!(
        hits.len(),
        2,
        "Diameter line should cross circle twice, got {} hits",
        hits.len()
    );
    for (t_a, _t_b, dist) in &hits {
        assert!(*dist < tol.distance(), "Hit distance {dist} exceeds tol");
        assert!(
            (0.0..=1.0).contains(t_a),
            "Curve A parameter {t_a} out of [0, 1]"
        );
    }
    // Sorted ascending by t_a: line crosses circle at x = -5 (t_a ≈ 0.25)
    // and x = +5 (t_a ≈ 0.75).
    assert!(
        hits[0].0 < hits[1].0,
        "Hits should be sorted by curve-A parameter"
    );
    assert!(
        (hits[0].0 - 0.25).abs() < 0.05,
        "First crossing expected near t_a = 0.25, got {}",
        hits[0].0
    );
    assert!(
        (hits[1].0 - 0.75).abs() < 0.05,
        "Second crossing expected near t_a = 0.75, got {}",
        hits[1].0
    );
}

#[test]
fn parallel_lines_yield_zero_crossings() {
    // Two parallel lines never cross. The closest-point search
    // returns a single best-pair with positive separation; the
    // tolerance gate must drop it.
    use crate::primitives::curve::Line;

    let line_a = Line::new(Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 0.0, 0.0));
    let line_b = Line::new(Point3::new(0.0, 1.0, 0.0), Point3::new(10.0, 1.0, 0.0));
    let tol = Tolerance::default();

    let hits = find_curve_curve_intersections(&line_a, &line_b, &tol).unwrap();
    assert_eq!(
        hits.len(),
        0,
        "Parallel lines must not cross, got {} hits",
        hits.len()
    );
}

#[test]
fn tangent_line_to_circle_yields_one_crossing() {
    // A line tangent to a circle touches at exactly one point.
    // Without dedup, adjacent grid seeds along the tangent line
    // would all converge to the same minimum and emit duplicate
    // crossings.
    use crate::primitives::curve::{Circle, Line};

    let circle = Circle::new(Point3::ORIGIN, Vector3::Z, 5.0).unwrap();
    // Horizontal line tangent to top of circle (y = 5).
    let line = Line::new(Point3::new(-10.0, 5.0, 0.0), Point3::new(10.0, 5.0, 0.0));
    let tol = Tolerance::default();

    let hits = find_curve_curve_intersections(&line, &circle, &tol).unwrap();
    assert_eq!(
        hits.len(),
        1,
        "Tangent line should touch circle once, got {} hits",
        hits.len()
    );
    assert!(hits[0].2 < tol.distance());
}

#[test]
fn perpendicular_circles_yield_two_crossings() {
    // Two circles in perpendicular planes (XY and XZ), both centered
    // at the origin with the same radius, cross at the two points
    // where their planes meet (the X-axis): (+5, 0, 0) and (-5, 0, 0).
    // This is the canonical curve-curve multi-crossing case that
    // closest-point silently collapses to a single hit.
    use crate::primitives::curve::Circle;

    let circle_a = Circle::new(Point3::ORIGIN, Vector3::Z, 5.0).unwrap();
    let circle_b = Circle::new(Point3::ORIGIN, Vector3::Y, 5.0).unwrap();
    let tol = Tolerance::default();

    let hits = find_curve_curve_intersections(&circle_a, &circle_b, &tol).unwrap();
    assert_eq!(
        hits.len(),
        2,
        "Perpendicular circles should cross twice, got {} hits",
        hits.len()
    );
    for (_, _, dist) in &hits {
        assert!(*dist < tol.distance(), "Hit distance {dist} exceeds tol");
    }
}

/// A spline crossing an edge twice between two of the search's samples: both
/// crossings are found.
#[test]
fn spline_crossings_closer_than_the_samples_are_found() {
    use crate::primitives::curve::{Line, NurbsCurve};
    // One narrow tooth in a long straight run: it crosses y = 0.5 at two
    // points 0.02 apart on a curve 100 long.
    let mut points: Vec<Point3> = (0..=100).map(|i| Point3::new(i as f64, 0.0, 0.0)).collect();
    points.splice(
        51..51,
        [
            Point3::new(50.5, 0.0, 0.0),
            Point3::new(50.52, 1.0, 0.0),
            Point3::new(50.54, 0.0, 0.0),
        ],
    );
    let n = points.len();
    let mut knots = vec![0.0];
    knots.extend((0..n).map(|i| i as f64));
    knots.push((n - 1) as f64);
    let tooth = NurbsCurve::new(1, points, vec![1.0; n], knots).expect("tooth");
    let line = Line::new(Point3::new(-1.0, 0.5, 0.0), Point3::new(101.0, 0.5, 0.0));
    let tol = Tolerance::default();
    let hits = find_curve_curve_intersections(&tooth, &line, &tol).expect("xsect");
    assert_eq!(hits.len(), 2, "{hits:?}");
    for (t, _, _) in hits {
        assert!((tooth.point_at(t).unwrap().y - 0.5).abs() < 1e-6);
    }
}

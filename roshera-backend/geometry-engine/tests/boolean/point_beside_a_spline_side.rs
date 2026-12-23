//! Which side of a prism with one spline side a point lies on, read against
//! the prism's own definition: its outline, and its two flat ends.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::queries::point::{classify_point, BoundaryIndex, PointClass};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;

const HEIGHT: f64 = 10.0;

/// The spline side's `x` at the height `y = 30 t` of the outline (its control
/// points are evenly spaced in `y`, so `y` is linear in `t`).
fn side(t: f64) -> f64 {
    let u = 1.0 - t;
    40.0 * u * u * u + 165.0 * u * u * t + 90.0 * u * t * t + 40.0 * t * t * t
}

#[test]
fn a_point_round_a_spline_sided_prism_is_placed_right() {
    let line = |start, end| ProfileEdge::Line { start, end };
    let outer = vec![
        line([0.0, 0.0], [40.0, 0.0]),
        ProfileEdge::Nurbs {
            degree: 3,
            control_points: vec![[40.0, 0.0], [55.0, 10.0], [30.0, 20.0], [40.0, 30.0]],
            weights: None,
            knots: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        },
        line([40.0, 30.0], [0.0, 30.0]),
        line([0.0, 30.0], [0.0, 0.0]),
    ];
    let mut m = BRepModel::new();
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(outer),
        holes: Vec::new(),
    };
    let s = extrude_profile_regions(
        &mut m,
        Point3::ZERO,
        Vector3::X,
        Vector3::Y,
        &[region],
        HEIGHT,
        None,
        Tolerance::default(),
    )
    .unwrap();
    let index = BoundaryIndex::of_solid(&m, s).unwrap();
    let mut wrong = Vec::new();
    let mut asked = [0usize; 2];
    for x in [-20.0, 7.0, 33.0, 39.0, 41.0, 46.0, 60.0, 80.0, 1000.0] {
        for y in [-20.0, -1.0, 4.0, 14.0, 26.0, 31.0, 60.0] {
            for z in [-20.0, -1.0, 3.0, 11.0, 40.0] {
                let p = Point3::new(x, y, z);
                let inside = (0.0..=30.0).contains(&y)
                    && (0.0..=HEIGHT).contains(&z)
                    && x > 0.0
                    && x < side(y / 30.0);
                asked[usize::from(inside)] += 1;
                let want = if inside {
                    PointClass::Inside
                } else {
                    PointClass::Outside
                };
                let got = classify_point(&m, s, p, 1e-7);
                if got != want {
                    wrong.push(format!("{p:?}: {got:?}, is {want:?}"));
                }
                // Both searches name the same place.
                let (a, b) = (index.nearest(p).unwrap(), index.nearest_exact(p).unwrap());
                if (a.distance - b.distance).abs() > 1e-6 || a.feature != b.feature {
                    wrong.push(format!("{p:?}: {a:?} and {b:?}"));
                }
            }
        }
    }
    assert!(asked[0] > 200 && asked[1] > 8, "{asked:?}");
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

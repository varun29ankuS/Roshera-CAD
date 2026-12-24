// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Faces that touch and do not cross are no self-intersection, however far
//! the one runs past the other's outline; faces that cross by a little are.

use std::f64::consts::PI;

use geometry_engine::harness::self_intersection::self_intersection_report;
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::boolean;
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::point::{classify_point, classify_points, PointClass};

fn rod(m: &mut BRepModel, base: Point3, r: f64, h: f64, pose: Matrix4) -> u32 {
    let made = TopologyBuilder::new(m).create_cylinder_3d(base, Vector3::Z, r, h);
    let id = match made.unwrap() {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    };
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

fn poses() -> [Matrix4; 2] {
    let axis = Vector3::new(0.3, -0.7, 0.5);
    [
        Matrix4::IDENTITY,
        Matrix4::rotation_axis(Point3::new(5.0, 5.0, 5.0), axis, 0.83).unwrap(),
    ]
}

/// Rod sizes and the direction of the ruling they touch along: `(R, r, t)`.
const RODS: [(f64, f64, f64); 4] = [
    (3.980736, 2.755562, 3.4),
    (2.245242, 0.601654, 2.72),
    (4.679083, 3.670853, 4.56),
    (3.0, 1.0, 0.0),
];

/// A rod with a shorter one cut out of it that touches its wall from inside
/// along a line: the hollow's end discs touch the wall at a point, and the
/// wall runs past their planes on both sides.
#[test]
fn a_hollow_that_touches_the_wall_from_inside_is_a_solid() {
    for (big, small, t) in RODS {
        for (k, pose) in poses().into_iter().enumerate() {
            let mut m = BRepModel::new();
            let a = rod(&mut m, Point3::ORIGIN, big, 9.0, pose);
            let at = Point3::new((big - small) * t.cos(), (big - small) * t.sin(), 2.0);
            let b = rod(&mut m, at, small, 5.0, pose);
            let s = boolean(
                &mut m,
                a,
                b,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .unwrap_or_else(|e| panic!("R {big} r {small} pose {k}: {e}"));
            let want = PI * (big * big * 9.0 - small * small * 5.0);
            let got = m.mass_properties_for(s).unwrap().volume;
            assert!((got - want).abs() < 1e-9 * want, "{got}, want {want}");
        }
    }
}

/// The control: the same hollow pushed through the wall by `over`, put
/// together by hand. A hundredth of a millimetre is a self-intersection.
#[test]
fn a_hollow_pushed_through_the_wall_is_a_self_intersection() {
    for over in [1e-2, 1e-1] {
        for (big, small, t) in RODS {
            for (k, pose) in poses().into_iter().enumerate() {
                let mut m = BRepModel::new();
                let a = rod(&mut m, Point3::ORIGIN, big, 9.0, pose);
                let off = big - small + over;
                let at = Point3::new(off * t.cos(), off * t.sin(), 2.0);
                let b = rod(&mut m, at, small, 5.0, pose);
                let hollow = m.solids.get(b).unwrap().outer_shell;
                m.solids.get_mut(a).unwrap().inner_shells.push(hollow);
                let r = self_intersection_report(&m, a, 0.5);
                assert!(
                    r.intersects,
                    "R {big} r {small} pose {k} over {over}: {r:?}"
                );
            }
        }
    }
}

/// Holes in a row that touch along a line: a point in one of them, straight
/// across from the line of contact, is as near the next hole's wall as its
/// own, and is outside the plate.
#[test]
fn a_point_in_one_of_two_touching_holes_is_outside_the_plate() {
    let r = 0.544_482_593_165_796_2;
    for (k, pose) in poses().into_iter().enumerate() {
        let mut m = BRepModel::new();
        let made = TopologyBuilder::new(&mut m).create_box_3d(10.0, 4.0, 2.0);
        let mut plate = match made.unwrap() {
            GeometryId::Solid(id) => id,
            other => panic!("expected a solid, got {other:?}"),
        };
        transform_solid(&mut m, plate, pose, TransformOptions::default()).unwrap();
        let axes: Vec<f64> = (0..4).map(|i| 2.0 * r * i as f64 - 2.0).collect();
        for x in &axes {
            let hole = rod(&mut m, Point3::new(*x, 0.0, -2.0), r, 4.0, pose);
            plate = boolean(
                &mut m,
                plate,
                hole,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .unwrap_or_else(|e| panic!("hole at {x} pose {k}: {e}"));
        }
        for x in &axes {
            for off in [-0.4, -0.02, 0.02, 0.4] {
                let p = pose.transform_point(&Point3::new(x + off * r, 0.0, 0.3));
                let side = classify_point(&m, plate, p, 1e-9);
                assert_eq!(side, PointClass::Outside, "hole {x} off {off} pose {k}");
            }
        }
        let beside = pose.transform_point(&Point3::new(-2.0 + r, 0.05, 0.3));
        assert_eq!(classify_point(&m, plate, beside, 1e-9), PointClass::Inside);
    }
}

/// Two blocks that stand corner to corner on one slab: a single body whose
/// surface passes along the line where they touch twice. It is closed, and
/// has no hole through it, though four faces meet along the line.
#[test]
fn blocks_that_touch_along_an_edge_on_one_slab_are_a_solid() {
    let block = |m: &mut BRepModel, at: [f64; 3], size: [f64; 3], pose: Matrix4| {
        let made = TopologyBuilder::new(m).create_box_3d(size[0], size[1], size[2]);
        let id = match made.unwrap() {
            GeometryId::Solid(id) => id,
            other => panic!("expected a solid, got {other:?}"),
        };
        let to = Matrix4::from_translation(&Vector3::new(at[0], at[1], at[2]));
        transform_solid(m, id, pose * to, TransformOptions::default()).unwrap();
        id
    };
    for (k, pose) in poses().into_iter().enumerate() {
        let mut m = BRepModel::new();
        let slab = block(&mut m, [0.0, 0.0, -0.5], [4.0, 4.0, 1.0], pose);
        let one = block(&mut m, [-1.0, -1.0, 0.75], [2.0, 2.0, 1.5], pose);
        let two = block(&mut m, [1.0, 1.0, 0.75], [2.0, 2.0, 1.5], pose);
        let mut s = slab;
        for tool in [one, two] {
            s = boolean(&mut m, s, tool, BooleanOp::Union, BooleanOptions::default())
                .unwrap_or_else(|e| panic!("pose {k}: {e}"));
        }
        assert_eq!(m.solids.get(s).unwrap().all_shells().len(), 1, "pose {k}");
        let c = m.certify_solid(s);
        assert!(
            c.watertight && c.manifold && c.oriented,
            "pose {k}: {:?}",
            c.errors
        );
        let got = m.mass_properties_for(s).unwrap().volume;
        assert!((got - 28.0).abs() < 1e-9, "pose {k}: {got}");
    }
}

/// A round post that stands against the walls of one or two blocks, cut by
/// them: the post, its rims split where the walls touch it.
#[test]
fn a_post_cut_by_the_blocks_it_touches_stays_the_post() {
    let slab = |m: &mut BRepModel, x: f64, y: f64, pose: Matrix4| {
        let made = TopologyBuilder::new(m).create_box_3d(4.0, 20.0, 12.0);
        let id = match made.unwrap() {
            GeometryId::Solid(id) => id,
            other => panic!("expected a solid, got {other:?}"),
        };
        let turn = if y < 0.0 {
            Matrix4::from_axis_angle(&Vector3::Z, PI / 2.0).unwrap()
        } else {
            Matrix4::IDENTITY
        };
        let at = pose * Matrix4::from_translation(&Vector3::new(x, y, 4.0)) * turn;
        transform_solid(m, id, at, TransformOptions::default()).unwrap();
        id
    };
    for walls in 1..=2 {
        for (k, pose) in poses().into_iter().enumerate() {
            let mut m = BRepModel::new();
            let mut post = rod(&mut m, Point3::new(4.0, 4.0, 1.0), 4.0, 7.0, pose);
            // A wall at x = 0, then one at y = 0.
            for (x, y) in [(-2.0, 4.0), (4.0, -2.0)].into_iter().take(walls) {
                let b = slab(&mut m, x, y, pose);
                post = boolean(
                    &mut m,
                    post,
                    b,
                    BooleanOp::Difference,
                    BooleanOptions::default(),
                )
                .unwrap_or_else(|e| panic!("{walls} walls, pose {k}: {e}"));
            }
            let got = m.mass_properties_for(post).unwrap().volume;
            let want = PI * 16.0 * 7.0;
            assert!((got - want).abs() < 1e-9 * want, "{got}, want {want}");
        }
    }
}

/// Many points asked at once are answered as each alone.
#[test]
fn points_asked_together_are_answered_as_each_alone() {
    let mut m = BRepModel::new();
    let made = TopologyBuilder::new(&mut m).create_cylinder_3d(
        Point3::new(1.0, -2.0, 0.5),
        Vector3::new(0.3, -0.7, 0.5),
        1.5,
        3.0,
    );
    let GeometryId::Solid(rod) = made.unwrap() else {
        panic!("a solid")
    };
    let points: Vec<Point3> = (0..400)
        .map(|k| {
            let a = f64::from(k) * 0.37;
            Point3::new(
                1.0 + 3.0 * a.cos(),
                -2.0 + 3.0 * (1.3 * a).sin(),
                3.0 * (0.7 * a).cos(),
            )
        })
        .collect();
    let together = classify_points(&m, rod, &points, 1e-9);
    let alone: Vec<_> = points
        .iter()
        .map(|&p| classify_point(&m, rod, p, 1e-9))
        .collect();
    assert_eq!(together, alone);
    assert!(together.contains(&PointClass::Inside) && together.contains(&PointClass::Outside));
}

/// Nine holes in a square that touch each their neighbours: the walls touch
/// along lines at every quarter of a turn, most of them where neither wall has
/// an edge, and the plate left over is five pieces that hold together along
/// lines only. Counted as sheets that pass each other there, its surface is
/// closed.
#[test]
fn nine_touching_holes_leave_a_plate() {
    let (r, h) = (1.823_281_999_685_654_6, 1.915_373_977_927_615);
    let (edge, side) = (1.830_505_260_019_855_7, 10.954_138_518_782_33);
    for (k, pose) in poses().into_iter().enumerate() {
        let mut m = BRepModel::new();
        let made = TopologyBuilder::new(&mut m).create_box_3d(side, side, h);
        let GeometryId::Solid(mut plate) = made.unwrap() else {
            panic!("a solid")
        };
        let to = Matrix4::from_translation(&Vector3::new(side / 2.0, side / 2.0, h / 2.0));
        transform_solid(&mut m, plate, pose * to, TransformOptions::default()).unwrap();
        for i in 0..9 {
            let at = |n: i32| edge + 2.0 * r * f64::from(n);
            let hole = rod(
                &mut m,
                Point3::new(at(i / 3), at(i % 3), -1.0),
                r,
                h + 2.0,
                pose,
            );
            plate = boolean(
                &mut m,
                plate,
                hole,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .unwrap_or_else(|e| panic!("hole {i} pose {k}: {e}"));
        }
        let want = (side * side - 9.0 * PI * r * r) * h;
        let got = m.mass_properties_for(plate).unwrap().volume;
        assert!(
            (got - want).abs() < 1e-9 * side * side * h,
            "pose {k}: {got}, want {want}"
        );
    }
}

/// A rod through a hole a little wider than itself and off its axis: what is
/// left of the rod is a strip beside the hole, and the opening in its side
/// ends in a tip between two samples of its edge. A point in the hole beside
/// the tip reads outside it.
#[test]
fn a_point_by_the_tip_of_an_opening_is_told_right() {
    let (radius, thick, wide) = (
        1.834_674_990_709_099_6,
        4.673_779_972_526_775,
        6.466_764_997_038_63,
    );
    let (r, y, z) = (1.791_746_793_293_308, 3.799_980_621_563_386_2, 0.5 * thick);
    let (long, half) = (4.629_864_978_688_009, 0.5 * wide);
    let mut m = BRepModel::new();
    let made = TopologyBuilder::new(&mut m).create_box_3d(long, wide, thick);
    let GeometryId::Solid(plate) = made.unwrap() else {
        panic!("a solid")
    };
    let to = Matrix4::from_translation(&Vector3::new(0.0, half, z));
    transform_solid(&mut m, plate, to, TransformOptions::default()).unwrap();
    let id = Matrix4::IDENTITY;
    let hole = rod(
        &mut m,
        Point3::new(0.0, half, -1.0),
        radius,
        thick + 2.0,
        id,
    );
    let made = TopologyBuilder::new(&mut m).create_cylinder_3d(
        Point3::new(-0.5 * long - 1.0, y, z),
        Vector3::X,
        r,
        long + 2.0,
    );
    let GeometryId::Solid(across) = made.unwrap() else {
        panic!("a solid")
    };
    let options = BooleanOptions::default;
    let left = boolean(&mut m, plate, hole, BooleanOp::Difference, options()).unwrap();
    let left = boolean(&mut m, left, across, BooleanOp::Intersection, options()).unwrap();
    let off = |p: Point3| {
        let hole = radius - p.x.hypot(p.y - half);
        (p.x.abs() - 0.5 * long)
            .max((p.y - y).hypot(p.z - z) - r)
            .max(hole)
    };
    let mut points = vec![
        Point3::new(
            -0.192_492_444_199_136,
            4.840_174_346_902_884,
            1.103_265_071_464_413_2,
        ),
        Point3::new(
            -0.319_080_314_710_137,
            4.835_258_717_840_35,
            1.121_841_902_217_278_5,
        ),
    ];
    for i in 0..1200 {
        let t = |k: f64| (0.5 + k * f64::from(i)).fract();
        points.push(Point3::new(
            long * (t(0.819_172_513_396_164_4) - 0.5),
            2.0 + 3.6 * t(0.671_043_606_703_789_3),
            thick * t(0.549_700_477_901_970_2),
        ));
    }
    let read = classify_points(&m, left, &points, 1e-7);
    for (p, class) in points.into_iter().zip(read) {
        let d = off(p);
        if d.abs() > 1e-6 {
            let want = if d < 0.0 {
                PointClass::Inside
            } else {
                PointClass::Outside
            };
            assert_eq!(class, want, "{p:?}, {d} off");
        }
    }
}

/// Two holes that touch, on the second one's axis past the plate: its whole
/// rim is as near there, and so is the first one's where the two touch, whose
/// faces put the point inside the plate. Which of the two is met first is
/// rounding's, so it is asked in many positions.
#[test]
fn a_point_on_a_touching_holes_axis_past_the_plate_is_outside() {
    let (r, h) = (1.823_281_999_685_654_6, 1.915_373_977_927_615);
    let (at, long, wide) = (1.830_505_260_019_855_7, 7.307_574_519_4, 3.661);
    let axis = Vector3::new(0.3, -0.7, 0.5);
    for k in 0..24 {
        let turn = 0.13 * f64::from(k);
        let pose = Matrix4::rotation_axis(Point3::new(5.0, 5.0, 5.0), axis, turn).unwrap();
        let mut m = BRepModel::new();
        let made = TopologyBuilder::new(&mut m).create_box_3d(wide, long, h);
        let GeometryId::Solid(mut plate) = made.unwrap() else {
            panic!("a solid")
        };
        let to = Matrix4::from_translation(&Vector3::new(wide / 2.0, long / 2.0, h / 2.0));
        transform_solid(&mut m, plate, pose * to, TransformOptions::default()).unwrap();
        for y in [at, at + 2.0 * r] {
            let hole = rod(&mut m, Point3::new(at, y, -1.0), r, h + 2.0, pose);
            let op = BooleanOp::Difference;
            plate = boolean(&mut m, plate, hole, op, BooleanOptions::default())
                .unwrap_or_else(|e| panic!("position {k}: {e}"));
        }
        for y in [at, at + 2.0 * r] {
            for z in [-1.0, -0.3, -1e-6, h + 1e-6, h + 0.4, h + 1.0] {
                let p = pose.transform_point(&Point3::new(at, y, z));
                let class = classify_point(&m, plate, p, 1e-9);
                assert_eq!(class, PointClass::Outside, "position {k}: {y}, {z}");
            }
        }
    }
}

/// A cone lying on a block touches it along one line, which cuts neither. In
/// some positions the one point the cone's side is asked at falls on that
/// line, a few ulps inside the block's face, and the side was dropped as
/// lying in the block.
#[test]
fn a_cone_lying_on_a_block_keeps_its_side_wherever_the_two_are() {
    for k in 0..400 {
        let at = f64::from(k);
        let (h, r) = (3.0 + 0.01 * at, 1.0 + 0.004 * at);
        let lean = (r / h).atan();
        let axis = Vector3::new((1.1 * at).sin(), (0.7 * at).cos(), (2.3 * at).sin());
        let turn = 0.13 * at;
        let pose = Matrix4::rotation_axis(Point3::new(5.0, 5.0, 5.0), axis, turn).unwrap();
        let mut m = BRepModel::new();
        let made = TopologyBuilder::new(&mut m).create_box_3d(9.0, 8.0, 3.0);
        let GeometryId::Solid(block) = made.unwrap() else {
            panic!("a solid")
        };
        let made =
            TopologyBuilder::new(&mut m).create_cone_3d(Point3::ORIGIN, Vector3::Z, r, 0.0, h);
        let GeometryId::Solid(cone) = made.unwrap() else {
            panic!("a solid")
        };
        // Its tip at the origin, the line it lies on along `-x` in the plane
        // of the block's top.
        let about = |axis, angle| Matrix4::rotation_axis(Point3::ORIGIN, axis, angle).unwrap();
        let base = Vector3::new(-h * lean.cos(), 0.3, h * lean.sin());
        let lay = Matrix4::from_translation(&base)
            * about(Vector3::Y, PI / 2.0 + lean)
            * about(Vector3::Z, PI / 2.0);
        let under = Matrix4::from_translation(&Vector3::new(-2.5, 0.0, -1.5));
        for (s, to) in [(block, under), (cone, lay)] {
            transform_solid(&mut m, s, pose * to, TransformOptions::default()).unwrap();
        }
        let op = BooleanOp::Union;
        let both = boolean(&mut m, block, cone, op, BooleanOptions::default())
            .unwrap_or_else(|e| panic!("position {k}: {e}"));
        let got = m.mass_properties_for(both).unwrap().volume;
        let want = 216.0 + PI * r * r * h / 3.0;
        assert!(
            (got - want).abs() < 1e-9 * want,
            "position {k}: {got}, want {want}"
        );
    }
}

/// Parts tens of metres across cross themselves nowhere: two facets side by
/// side in one flat strip of a wall lie in one plane to rounding, and
/// rounding made up a crossing between them.
#[test]
fn a_part_tens_of_metres_across_does_not_cross_itself() {
    let mut m = BRepModel::new();
    let base = Point3::new(0.0, 0.0, 10_000.0);
    let rod = TopologyBuilder::new(&mut m)
        .create_cylinder_3d(base, Vector3::Z, 50_000.0, 70_000.0)
        .unwrap();
    let cone = TopologyBuilder::new(&mut m)
        .create_cone_3d(Point3::ORIGIN, Vector3::Z, 70_000.0, 20_000.0, 60_000.0)
        .unwrap();
    for made in [rod, cone] {
        let GeometryId::Solid(id) = made else {
            panic!("a solid")
        };
        assert!(m.certify_solid(id).self_intersection_free, "{id}");
    }
}

/// A ball taken out of a bigger one it touches from inside leaves a hollow
/// that meets the skin at one point, and the skin's mesh, coarser there, cuts
/// a little of the hollow's off. Which of the two holds the other is read at
/// points clear of the contact.
#[test]
fn a_ball_out_of_a_ball_it_touches_from_inside_leaves_a_hollow() {
    let (small, big) = (1.8535317594993204, 6.1004776306407384);
    let mut m = BRepModel::new();
    let ball = |m: &mut BRepModel, at: Point3, r: f64| {
        let made = TopologyBuilder::new(m).create_sphere_3d(at, r).unwrap();
        let GeometryId::Solid(id) = made else {
            panic!("a solid")
        };
        id
    };
    let b = ball(&mut m, Point3::ORIGIN, small);
    let a = ball(&mut m, Point3::new(big - small, 0.0, 0.0), big);
    let s = boolean(
        &mut m,
        a,
        b,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap();
    let want = 4.0 / 3.0 * PI * (big.powi(3) - small.powi(3));
    let got = m.mass_properties_for(s).unwrap().volume;
    assert!((got - want).abs() < 1e-9 * want, "{got}, want {want}");
}

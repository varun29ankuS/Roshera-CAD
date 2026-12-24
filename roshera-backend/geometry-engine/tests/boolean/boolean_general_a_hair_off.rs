// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Faces a hair from touching, on either side of it. The gap or the overlap
//! is too thin to hold and says nothing: the neck between the two faces is
//! `sqrt(2·gap·radius)` wide, thousands of times the gap, and the parts are
//! what they are when the faces touch. An answer must be right to what the
//! hair can change, be a sound solid, and be measured exactly; anything else
//! must be refused with the model as it was.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::{boolean, GeneralBooleanError};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::solid::MassPropertiesMethod;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

use BooleanOp::{Difference as Diff, Intersection as Inter, Union};

type Make = Box<dyn Fn(&mut BRepModel, Matrix4) -> (u32, u32)>;

/// Two operands, their volumes and what they have in common.
struct Case {
    name: String,
    make: Make,
    volumes: (f64, f64),
    common: f64,
}

fn poses() -> [Matrix4; 2] {
    let axis = Vector3::new(0.3, -0.7, 0.5);
    [
        Matrix4::IDENTITY,
        Matrix4::rotation_axis(Point3::new(5.0, 5.0, 5.0), axis, 0.83).unwrap(),
    ]
}

fn placed(m: &mut BRepModel, g: GeometryId, pose: Matrix4) -> u32 {
    let id = match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    };
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

fn rod(m: &mut BRepModel, pose: Matrix4, base: Point3, axis: Vector3, r: f64, h: f64) -> u32 {
    let g = TopologyBuilder::new(m).create_cylinder_3d(base, axis, r, h);
    placed(m, g.unwrap(), pose)
}

fn ball(m: &mut BRepModel, pose: Matrix4, c: Point3, r: f64) -> u32 {
    let g = TopologyBuilder::new(m).create_sphere_3d(c, r);
    placed(m, g.unwrap(), pose)
}

fn boxed(m: &mut BRepModel, pose: Matrix4, lo: [f64; 3], hi: [f64; 3]) -> u32 {
    let g = TopologyBuilder::new(m).create_box_3d(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]);
    let mid = |i: usize| 0.5 * (lo[i] + hi[i]);
    let to = Matrix4::from_translation(&Vector3::new(mid(0), mid(1), mid(2)));
    placed(m, g.unwrap(), pose * to)
}

fn ball_v(r: f64) -> f64 {
    4.0 / 3.0 * PI * r * r * r
}

/// What `op` came to: `None` where it was refused.
fn outcome(case: &Case, pose: Matrix4, op: BooleanOp) -> Option<f64> {
    let what = format!("{} {op:?}", case.name);
    let mut m = BRepModel::new();
    let (a, b) = (case.make)(&mut m, pose);
    let before = (m.faces.len(), m.edges.len(), m.solids.len());
    let id = match boolean(&mut m, a, b, op, BooleanOptions::default()) {
        Ok(id) => id,
        Err(GeneralBooleanError::EmptyResult) => return Some(0.0),
        Err(e) => {
            let after = (m.faces.len(), m.edges.len(), m.solids.len());
            assert_eq!(before, after, "{what}: refused and wrote ({e})");
            eprintln!("{what}: refused: {e}");
            return None;
        }
    };
    let c = m.certify_solid(id);
    let sound = c.brep_valid && c.watertight && c.manifold && c.oriented;
    assert!(sound && c.self_intersection_free, "{what}: {:?}", c.errors);
    let p = m.mass_properties_for(id).unwrap();
    assert!(
        matches!(p.method, MassPropertiesMethod::Analytical),
        "{what}: {:?}",
        p.method
    );
    Some(p.volume)
}

/// Every answer is right; returns how many of the case's six were refused.
fn right_or_refused(case: &Case) -> usize {
    let (va, vb) = case.volumes;
    let mut refused = 0;
    for pose in poses() {
        for (op, want) in [
            (Union, va + vb - case.common),
            (Inter, case.common),
            (Diff, va - case.common),
        ] {
            match outcome(case, pose, op) {
                Some(got) => assert!(
                    (got - want).abs() < 2e-5,
                    "{} {op:?}: {got}, want {want}",
                    case.name
                ),
                None => refused += 1,
            }
        }
    }
    refused
}

fn case(name: String, volumes: (f64, f64), common: f64, make: Make) -> Case {
    Case {
        name,
        make,
        volumes,
        common,
    }
}

#[test]
fn a_plane_a_hair_from_tangent_is_answered_right() {
    let mut cases = Vec::new();
    for g in [-9e-8_f64, -3e-7, -5e-8, 5e-8] {
        cases.push(case(
            format!("a rod {g:e} past a block's face"),
            (4000.0, PI * 25.0 * 12.0),
            PI * 25.0 * 10.0,
            Box::new(move |m, pose| {
                (
                    boxed(m, pose, [0.0; 3], [20.0, 20.0, 10.0]),
                    rod(
                        m,
                        pose,
                        Point3::new(5.0 + g, 10.0, -1.0),
                        Vector3::Z,
                        5.0,
                        12.0,
                    ),
                )
            }),
        ));
    }
    let x = 7.0_f64.sqrt();
    let segment = 0.5 * (x * 3.0 + 16.0 * (x / 4.0).asin()) - 3.0 * x;
    for eps in [5e-8_f64, 2e-7] {
        cases.push(case(
            format!("a box {eps:e} past a cylinder along its edge"),
            (PI * 96.0, 18.0 * (1.0 + eps)),
            6.0 * segment,
            Box::new(move |m, pose| {
                (
                    rod(m, pose, Point3::ORIGIN, Vector3::Z, 4.0, 6.0),
                    boxed(m, pose, [0.0, 3.0, 0.0], [3.0, 4.0 + eps, 6.0]),
                )
            }),
        ));
    }
    cases.push(case(
        "a box a hair into a ball's top".into(),
        (ball_v(5.0), 108.0),
        0.0,
        Box::new(|m, pose| {
            (
                ball(m, pose, Point3::ORIGIN, 5.0),
                boxed(m, pose, [-3.0, -3.0, 5.0 - 5e-8], [3.0, 3.0, 8.0]),
            )
        }),
    ));
    let refused: Vec<usize> = cases.iter().map(right_or_refused).collect();
    assert!(refused.iter().all(|&n| n == 0), "refused {refused:?}");
}

#[test]
fn curved_faces_a_hair_from_touching_are_answered_right() {
    let hair = 5e-8;
    let cases = [
        case(
            "a ball in a ball a hair short of its skin".into(),
            (ball_v(2.0), ball_v(1.5)),
            ball_v(1.5),
            Box::new(move |m, pose| {
                (
                    ball(m, pose, Point3::ORIGIN, 2.0),
                    ball(m, pose, Point3::new(0.5 - hair, 0.0, 0.0), 1.5),
                )
            }),
        ),
        case(
            "balls overlapping by ten hairs".into(),
            (ball_v(2.0), ball_v(1.5)),
            0.0,
            Box::new(move |m, pose| {
                (
                    ball(m, pose, Point3::ORIGIN, 2.0),
                    ball(m, pose, Point3::new(3.5 - 10.0 * hair, 0.0, 0.0), 1.5),
                )
            }),
        ),
        case(
            "rods side by side overlapping by a hair".into(),
            (PI * 20.0, PI * 5.0),
            0.0,
            Box::new(move |m, pose| {
                let at = Point3::new(3.0 - hair, 0.0, 0.0);
                (
                    rod(m, pose, Point3::ORIGIN, Vector3::Z, 2.0, 5.0),
                    rod(m, pose, at, Vector3::Z, 1.0, 5.0),
                )
            }),
        ),
        case(
            "crossing rods whose radii differ by a hair".into(),
            (PI * 40.0, PI * 40.0),
            128.0 / 3.0,
            Box::new(move |m, pose| {
                (
                    rod(m, pose, Point3::new(0.0, 0.0, -5.0), Vector3::Z, 2.0, 10.0),
                    rod(
                        m,
                        pose,
                        Point3::new(-5.0, 0.0, 0.0),
                        Vector3::X,
                        2.0 + hair,
                        10.0,
                    ),
                )
            }),
        ),
    ];
    let refused: Vec<usize> = cases.iter().map(right_or_refused).collect();
    eprintln!("refused {refused:?}");
}

/// Rods that cross a little past touching, or as equal rods whose axes miss
/// by a little: every one is answered, and the union and the common part add
/// up to the two rods.
#[test]
fn crossing_rods_near_their_nodes_add_up() {
    let across = |r1: f64, r2: f64, off: f64| -> Make {
        Box::new(move |m, pose| {
            (
                rod(m, pose, Point3::new(0.0, 0.0, -5.0), Vector3::Z, r1, 10.0),
                rod(m, pose, Point3::new(-5.0, off, 0.0), Vector3::X, r2, 10.0),
            )
        })
    };
    let mut cases = Vec::new();
    for miss in [2e-5, 2e-4, 2e-3, 1e-2] {
        cases.push((
            format!("equal rods missing by {miss:e}"),
            across(2.0, 2.0, miss),
        ));
    }
    for over in [2e-6, 2e-5, 1e-4] {
        cases.push((
            format!("rods past touching by {over:e}"),
            across(2.0, 1.2, 3.2 - over),
        ));
    }
    for (name, make) in cases {
        let case = case(name, (0.0, 0.0), 0.0, make);
        let (r1, r2) = if case.name.starts_with("equal") {
            (2.0, 2.0)
        } else {
            (2.0, 1.2)
        };
        let (va, vb) = (PI * r1 * r1 * 10.0, PI * r2 * r2 * 10.0);
        for pose in poses() {
            let get = |op| outcome(&case, pose, op).unwrap_or_else(|| panic!("{}", case.name));
            let (union, common, cut) = (get(Union), get(Inter), get(Diff));
            let gaps = [union + common - va - vb, cut + common - va];
            assert!(
                gaps.iter().all(|g| g.abs() < 1e-9 * (va + vb)),
                "{}: {gaps:?}",
                case.name
            );
        }
    }
}

/// A ball hollowed by a smaller one that touches its skin from inside: one
/// body with a void, whatever the mesh of each does near the contact.
#[test]
fn a_hollow_that_touches_the_skin_is_a_void() {
    let (r, big) = (1.853_531_759_499_320_4, 6.100_477_630_640_738);
    let hollow = case(
        "a ball less one touching its skin".into(),
        (ball_v(big), ball_v(r)),
        ball_v(r),
        Box::new(move |m, pose| {
            (
                ball(m, pose, Point3::new(big - r, 0.0, 0.0), big),
                ball(m, pose, Point3::ORIGIN, r),
            )
        }),
    );
    for pose in poses() {
        let got = outcome(&hollow, pose, Diff).expect("answered");
        let want = ball_v(big) - ball_v(r);
        assert!((got - want).abs() < 1e-9 * want, "{got}, want {want}");
    }
}

/// Rods about one axis whose radii differ by two micrometres, one longer:
/// the ring between them is that wide, and its two rims stay apart in every
/// face's mesh.
#[test]
fn rods_about_one_axis_two_micrometres_apart_are_answered() {
    let (big, small) = (2.094_434, 2.094_431_93);
    let volumes = (PI * big * big * 4.8, PI * small * small * 9.6);
    let rods = case(
        "coaxial rods".into(),
        volumes,
        PI * small * small * 4.8,
        Box::new(move |m, pose| {
            (
                rod(m, pose, Point3::new(0.0, 0.0, 2.6), Vector3::Z, big, 4.8),
                rod(m, pose, Point3::new(0.0, 0.0, 2.3), Vector3::Z, small, 9.6),
            )
        }),
    );
    assert_eq!(right_or_refused(&rods), 0);
}

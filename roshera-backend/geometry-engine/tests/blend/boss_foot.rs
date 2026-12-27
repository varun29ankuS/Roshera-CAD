// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Bevels on the closed round edges of a boss and a blind hole, hollow and
//! raised, after either boolean; and points asked beside a rounded block.
//!
//! Volumes are closed forms: a bevel of `d` by `d` takes or adds a triangle of
//! area d^2/2 turned about the axis at its centroid (Pappus).

use super::mixed_corner::{edges_of, options, HOLLOW};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{fillet_edges, FilletType};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::point::{classify_points, nearest_boundary, PointClass};
use std::f64::consts::PI;

fn solid(g: GeometryId) -> SolidId {
    let GeometryId::Solid(s) = g else {
        panic!("not a solid")
    };
    s
}

/// The round edge of radius `r` at height `z`.
fn rim(m: &BRepModel, s: SolidId, r: f64, z: f64) -> Vec<EdgeId> {
    let mut e: Vec<EdgeId> = edges_of(m, s)
        .into_keys()
        .filter(|&e| {
            let e = m.edges.get(e).unwrap();
            [0.1, 0.6].iter().all(|&t| {
                let p = e.evaluate(t, &m.curves).unwrap();
                (p.x.hypot(p.y) - r).abs() < 1e-9 && (p.z - z).abs() < 1e-9
            })
        })
        .collect();
    e.sort_unstable();
    e
}

#[test]
fn bevels_on_hollow_and_raised_rims() {
    const R: f64 = 12.0;
    let plate = 60.0 * 50.0 * 10.0;
    let boss = PI * R * R * 15.0;
    let ring = |d: f64, side: f64| 2.0 * PI * (R + side * d / 3.0) * d * d / 2.0;
    let mut wrong = Vec::new();
    for general in [false, true] {
        for (d_wall, d_flat) in [(2.0, 2.0), (1.0, 3.0)] {
            // The boss's foot (adds outside), its top (takes inside), a blind
            // hole's floor (adds inside), its mouth (takes outside).
            for (name, op, z, side, sign) in [
                ("foot", BooleanOp::Union, 5.0, 1.0, 1.0),
                ("top", BooleanOp::Union, 20.0, -1.0, -1.0),
                ("floor", BooleanOp::Difference, -1.0, -1.0, 1.0),
                ("mouth", BooleanOp::Difference, 5.0, 1.0, -1.0),
            ] {
                let mut m = BRepModel::new();
                let a = solid(
                    TopologyBuilder::new(&mut m)
                        .create_box_3d(60.0, 50.0, 10.0)
                        .unwrap(),
                );
                let (low, tall) = if op == BooleanOp::Union {
                    (5.0, 15.0)
                } else {
                    (-1.0, 10.0)
                };
                let b = solid(
                    TopologyBuilder::new(&mut m)
                        .create_cylinder_3d(Point3::new(0.0, 0.0, low), Vector3::Z, R, tall)
                        .unwrap(),
                );
                let options = BooleanOptions::default();
                let s = if general {
                    boolean_general::boolean(&mut m, a, b, op, options).unwrap()
                } else {
                    boolean_operation(&mut m, a, b, op, options).unwrap()
                };
                let sharp = if op == BooleanOp::Union {
                    plate + boss
                } else {
                    plate - PI * R * R * 6.0
                };
                let case = format!("{name}, {d_wall} by {d_flat}, general {general}");
                let was = m.calculate_solid_volume(s).unwrap();
                if (was - sharp).abs() > 1e-6 {
                    wrong.push(format!("{case}: before the bevel {was}, not {sharp}"));
                    continue;
                }
                let edges = rim(&m, s, R, z);
                assert!(!edges.is_empty(), "{case}");
                // The wall is the face the first distance is on.
                let wall = edges_of(&m, s)[&edges[0]]
                    .iter()
                    .copied()
                    .find(|&f| {
                        let id = m.faces.get(f).unwrap().surface_id;
                        m.surfaces.get(id).unwrap().type_name() == "Cylinder"
                    })
                    .unwrap();
                let kind = if d_wall == d_flat {
                    ChamferType::EqualDistance(d_wall)
                } else {
                    ChamferType::TwoDistances(d_wall, d_flat)
                };
                let options = ChamferOptions {
                    chamfer_type: kind,
                    first_faces: edges.iter().map(|&e| (e, wall)).collect(),
                    ..Default::default()
                };
                if let Err(e) = chamfer_edges(&mut m, s, edges, options) {
                    wrong.push(format!("{case}: refused: {e}"));
                    continue;
                }
                let band = if d_wall == d_flat {
                    ring(d_wall, side)
                } else {
                    2.0 * PI * (R + side * d_flat / 3.0) * d_wall * d_flat / 2.0
                };
                let want = sharp + sign * band;
                let got = m.calculate_solid_volume(s).unwrap();
                let sound = m.certify_solid(s).is_sound();
                println!(
                    "{case}: {got:.6}, closed form {want:.6}, off {:.1e}",
                    got - want
                );
                if (got - want).abs() > 1e-6 || !sound {
                    wrong.push(format!("{case}: {got}, not {want}; sound {sound}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The part this was first seen wrong on, after either union: 54,594.20.
#[test]
fn the_foot_of_a_rod_on_a_block() {
    let want = 60.0 * 40.0 * 20.0 + PI * (2000.0 + 99.0);
    assert!((want - 54_594.20).abs() < 0.01);
    for general in [false, true] {
        let mut m = BRepModel::new();
        let a = TopologyBuilder::new(&mut m)
            .create_box_3d(60.0, 40.0, 20.0)
            .unwrap();
        let b = TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, 10.0), Vector3::Z, 10.0, 20.0)
            .unwrap();
        let (a, b) = (solid(a), solid(b));
        let (op, o) = (BooleanOp::Union, BooleanOptions::default());
        let s = if general {
            boolean_general::boolean(&mut m, a, b, op, o).unwrap()
        } else {
            boolean_operation(&mut m, a, b, op, o).unwrap()
        };
        let edges = rim(&m, s, 10.0, 10.0);
        let options = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(3.0),
            distance1: 3.0,
            distance2: 3.0,
            ..Default::default()
        };
        chamfer_edges(&mut m, s, edges, options).unwrap();
        let got = m.calculate_solid_volume(s).unwrap();
        println!("rod on a block, general {general}: {got:.6}, closed form {want:.6}");
        assert!(
            (got - want).abs() < 1e-6,
            "general {general}: {got}, not {want}"
        );
        assert!(m.certify_solid(s).is_sound(), "general {general}");
    }
}

/// The rims of a cylinder and of frustums, together and one alone, rounded and
/// bevelled, lying every way. A rounded frustum is measured by its circles: the profile's radius is a
/// line between two arcs of the ball.
#[test]
fn the_rims_of_turned_bodies() {
    use geometry_engine::math::Matrix4;
    use geometry_engine::operations::transform::{transform_solid, TransformOptions};
    use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
    let mut wrong = Vec::new();
    for turn in [0.0, 2.399963229728653] {
        let place = Matrix4::rotation_x(turn) * Matrix4::rotation_z(1.3 * turn);
        for ((low, high, tall, r, bevel), at_low, at_high) in [
            (5.0, 5.0, 9.0, 1.2, true),
            (5.0, 5.0, 9.0, 1.2, false),
            (5.2, 5.7, 9.2, 0.9, false),
            (7.3, 3.3, 4.9, 0.8, false),
            (2.3, 3.2, 3.4, 0.4, false),
        ]
        .into_iter()
        .flat_map(|c| [(c, true, true), (c, true, false), (c, false, true)])
        {
            let mut m = BRepModel::new();
            let mut t = TopologyBuilder::new(&mut m);
            let s = solid(if low == high {
                t.create_cylinder_3d(Point3::ORIGIN, Vector3::Z, low, tall)
                    .unwrap()
            } else {
                t.create_cone_3d(Point3::ORIGIN, Vector3::Z, low, high, tall)
                    .unwrap()
            });
            let ends = [rim(&m, s, low, 0.0), rim(&m, s, high, tall)];
            assert_eq!(ends.concat().len(), 2);
            let [foot_rim, head_rim] = ends;
            let mut edges = if at_low { foot_rim } else { Vec::new() };
            edges.extend(if at_high { head_rim } else { Vec::new() });
            transform_solid(&mut m, s, place, TransformOptions::default()).unwrap();
            let case = format!("{low} to {high} by {tall}, {r}, bevel {bevel}, turn {turn}, low {at_low}, high {at_high}");
            let made = if bevel {
                let options = ChamferOptions {
                    chamfer_type: ChamferType::EqualDistance(r),
                    ..Default::default()
                };
                chamfer_edges(&mut m, s, edges, options)
            } else {
                fillet_edges(&mut m, s, edges, options(FilletType::Constant(r), HOLLOW))
            };
            if let Err(e) = made {
                wrong.push(format!("{case}: refused: {e}"));
                continue;
            }
            let k: f64 = (high - low) / tall;
            let slant = (1.0 + k * k).sqrt();
            // The ball's circle at height `z`, and the arc from the cap (angle 0)
            // to the wall.
            let ball = |z: f64| low + k * z - r * slant;
            let arc = |big: f64, to: f64| {
                const STEPS: usize = 2000;
                let d = to / STEPS as f64;
                let f = |a: f64| PI * (big + r * a.sin()).powi(2) * r * a.sin();
                (0..=STEPS)
                    .map(|i| {
                        let c = [2.0, 4.0][i % 2];
                        let c = if i == 0 || i == STEPS { 1.0 } else { c };
                        c * f(i as f64 * d) * d / 3.0
                    })
                    .sum::<f64>()
            };
            // Where the wall's own part starts and ends, and what the arcs hold.
            let mut arcs = 0.0;
            let (mut foot, mut head) = (0.0, tall);
            if at_low {
                foot = r - r * k / slant;
                arcs += arc(ball(r), (k / slant).acos());
            }
            if at_high {
                head = tall - r - r * k / slant;
                arcs += arc(ball(tall - r), (-k / slant).acos());
            }
            let (a, b) = (low + k * foot, low + k * head);
            let want = if bevel {
                let (a, b) = (low - r, low);
                let ends = f64::from(u8::from(at_low) + u8::from(at_high));
                PI * (b * b * (tall - ends * r) + ends * r * (a * a + a * b + b * b) / 3.0)
            } else {
                PI * (head - foot) * (a * a + a * b + b * b) / 3.0 + arcs
            };
            let got = m.calculate_solid_volume(s).unwrap();
            let sound = m.certify_solid(s).is_sound();
            println!(
                "{case}: {got:.6}, closed form {want:.6}, off {:.1e}",
                got - want
            );
            if (got - want).abs() > 1e-7 * want || !sound {
                let exact = integrate_solid_exact_boundary(s, &m, 1.0).map(|b| b.properties.volume);
                wrong.push(format!(
                    "{case}: {got}, not {want}; sound {sound}; on its boundary {exact:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A block with every edge rounded is what lies within `r` of the block `r`
/// smaller all round: a point's side is told by its distance to that.
#[test]
fn points_beside_a_rounded_block() {
    let (half, r) = ([10.0, 8.0, 5.0], 2.0);
    let mut m = BRepModel::new();
    let s = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(20.0, 16.0, 10.0)
            .unwrap(),
    );
    let mut edges: Vec<EdgeId> = edges_of(&m, s).into_keys().collect();
    edges.sort_unstable();
    fillet_edges(&mut m, s, edges, options(FilletType::Constant(r), HOLLOW)).unwrap();
    let mut points = Vec::new();
    for k in 1..=4000 {
        let part = |step: f64| 2.2 * (k as f64 * step).fract() - 1.1;
        points.push(Point3::new(
            half[0] * part(0.754877666),
            half[1] * part(0.569840296),
            half[2] * part(0.4142135623),
        ));
    }
    let told = classify_points(&m, s, &points, 1e-9);
    let off = |p: &Point3| {
        let past = |c: f64, h: f64| (c.abs() - (h - r)).max(0.0);
        let (x, y, z) = (past(p.x, half[0]), past(p.y, half[1]), past(p.z, half[2]));
        (x * x + y * y + z * z).sqrt()
    };
    let bad: Vec<_> = points
        .iter()
        .zip(&told)
        .filter(|(p, t)| (**t == PointClass::Inside) != (off(p) < r))
        .collect();
    let nearest: Vec<_> = bad
        .iter()
        .take(5)
        .map(|(p, told)| {
            let n = nearest_boundary(&m, s, **p).unwrap();
            let on = m.faces.get(n.face).unwrap().surface_id;
            (p, told, n, m.surfaces.get(on).unwrap().type_name())
        })
        .collect();
    assert!(bad.is_empty(), "{} of 4000: {nearest:#?}", bad.len());
}

/// The ends of a hole right through a plate, one at a time and together. After a
/// boolean the two need not run the same way round.
#[test]
fn the_ends_of_a_hole() {
    const R: f64 = 2.5;
    const D: f64 = 1.5;
    let plate = 60.0 * 50.0 * 10.0;
    // What one end takes: its section turned about the axis (Pappus).
    let round = {
        let area = D * D * (1.0 - PI / 4.0);
        2.0 * PI * (R * area + D.powi(3) * (5.0 / 6.0 - PI / 4.0))
    };
    let bevel = 2.0 * PI * (R + D / 3.0) * D * D / 2.0;
    let mut wrong = Vec::new();
    for general in [false, true] {
        for (rounded, one) in [(true, round), (false, bevel)] {
            for ends in [&[-5.0][..], &[5.0], &[-5.0, 5.0]] {
                let mut m = BRepModel::new();
                let mut make = TopologyBuilder::new(&mut m);
                let a = solid(make.create_box_3d(60.0, 50.0, 10.0).unwrap());
                let from = Point3::new(7.0, 7.0, -8.0);
                let b = solid(make.create_cylinder_3d(from, Vector3::Z, R, 20.0).unwrap());
                let options_of = BooleanOptions::default();
                let s = if general {
                    boolean_general::boolean(&mut m, a, b, BooleanOp::Difference, options_of)
                        .unwrap()
                } else {
                    boolean_operation(&mut m, a, b, BooleanOp::Difference, options_of).unwrap()
                };
                let mut edges: Vec<EdgeId> = edges_of(&m, s)
                    .into_keys()
                    .filter(|&e| {
                        let e = m.edges.get(e).unwrap();
                        [0.1, 0.6].iter().all(|&t| {
                            let p = e.evaluate(t, &m.curves).unwrap();
                            ((p.x - 7.0).hypot(p.y - 7.0) - R).abs() < 1e-9
                                && ends.iter().any(|z| (p.z - z).abs() < 1e-9)
                        })
                    })
                    .collect();
                edges.sort_unstable();
                assert!(edges.len() >= ends.len());
                let done = if rounded {
                    fillet_edges(&mut m, s, edges, options(FilletType::Constant(D), HOLLOW))
                } else {
                    let options = ChamferOptions {
                        chamfer_type: ChamferType::EqualDistance(D),
                        ..Default::default()
                    };
                    chamfer_edges(&mut m, s, edges, options)
                };
                let case = format!("rounded {rounded}, ends {ends:?}, general {general}");
                if let Err(e) = done {
                    wrong.push(format!("{case}: refused: {e}"));
                    continue;
                }
                let want = plate - PI * R * R * 10.0 - one * ends.len() as f64;
                let got = m.calculate_solid_volume(s).unwrap();
                let sound = m.certify_solid(s).is_sound();
                println!(
                    "{case}: {got:.6}, closed form {want:.6}, off {:.1e}",
                    got - want
                );
                if (got - want).abs() > 1e-6 || !sound {
                    wrong.push(format!("{case}: {got}, not {want}; sound {sound}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

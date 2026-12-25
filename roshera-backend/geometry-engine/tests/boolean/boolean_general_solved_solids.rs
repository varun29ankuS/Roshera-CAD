// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Solids cut along branches no closed form holds: a ring against a skew
//! rod, cone and ring, and cones against skew rods and cones. Each result is
//! sound, measured by the exact boundary integral, and the volumes keep
//! `A ∪ B + A ∩ B = A + B` and `A \ B + A ∩ B = A` to 1e-9, in three poses;
//! then cut again across the edges it was given.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::solid::{Exactness, MassPropMethod, MassPropertiesMethod};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

use BooleanOp::{Difference as Diff, Intersection as Inter, Union};

fn poses() -> Vec<(&'static str, Matrix4)> {
    let turned = Matrix4::rotation_axis(
        Point3::new(5.0, 5.0, 5.0),
        Vector3::new(0.3, -0.7, 0.5),
        0.83,
    )
    .unwrap();
    let moved = Matrix4::from_translation(&Vector3::new(-12.5, 3.25, 40.0))
        * Matrix4::rotation_axis(Point3::ORIGIN, Vector3::new(-0.6, 0.2, 0.9), 2.1).unwrap();
    vec![
        ("unrotated", Matrix4::IDENTITY),
        ("turned", turned),
        ("turned and moved", moved),
    ]
}

/// A solid as this file describes it.
#[derive(Clone, Copy, Debug)]
enum S {
    Ring(Point3, Vector3, f64, f64),
    Rod(Point3, Vector3, f64, f64),
    /// From the base's centre along the axis: base and top radius, height.
    Cone(Point3, Vector3, f64, f64, f64),
}

impl S {
    fn build(&self, m: &mut BRepModel, pose: Matrix4) -> u32 {
        let mut b = TopologyBuilder::new(m);
        let unit = |a: Vector3| a * (1.0 / a.magnitude());
        let id = match *self {
            S::Ring(c, a, big, small) => b.create_torus_3d(c, unit(a), big, small),
            S::Rod(o, a, r, h) => b.create_cylinder_3d(o, unit(a), r, h),
            S::Cone(o, a, r0, r1, h) => b.create_cone_3d(o, unit(a), r0, r1, h),
        };
        let GeometryId::Solid(id) = id.unwrap() else {
            panic!("not a solid")
        };
        transform_solid(m, id, pose, TransformOptions::default()).unwrap();
        id
    }
    fn volume(&self) -> f64 {
        match *self {
            S::Ring(_, _, big, small) => 2.0 * PI * PI * big * small * small,
            S::Rod(_, _, r, h) => PI * r * r * h,
            S::Cone(_, _, a, b, h) => PI * h * (a * a + a * b + b * b) / 3.0,
        }
    }
}

/// The result's volume, exactly measured, and that it is sound.
fn measured(m: &mut BRepModel, id: u32, what: &str) -> Result<f64, String> {
    let c = m.certify_solid(id);
    if !c.is_sound() {
        return Err(format!("{what}: not sound: {:?}", c.errors));
    }
    let r = m
        .mass_properties_for(id)
        .ok_or(format!("{what}: not measured"))?;
    let exact = matches!(r.method, MassPropertiesMethod::Analytical)
        && matches!(
            r.provenance.volume,
            Exactness::Exact
                | Exactness::Approximate {
                    method: MassPropMethod::AnalyticQuadrature,
                    ..
                }
        );
    if !exact {
        return Err(format!(
            "{what}: measured by {:?} ({:?})",
            r.method, r.provenance.volume
        ));
    }
    Ok(r.volume)
}

fn cut(a: &S, b: &S, op: BooleanOp, pose: Matrix4) -> Result<(BRepModel, u32), String> {
    let mut m = BRepModel::new();
    let (x, y) = (a.build(&mut m, pose), b.build(&mut m, pose));
    let id = boolean_general::boolean(&mut m, x, y, op, BooleanOptions::default())
        .map_err(|e| format!("{op:?}: refused: {e}"))?;
    Ok((m, id))
}

fn pairs() -> Vec<(&'static str, S, S)> {
    let v = Vector3::new;
    let ring = S::Ring(Point3::ORIGIN, Vector3::Z, 6.0, 2.0);
    vec![
        (
            "ring and skew rod",
            ring,
            S::Rod(v(5.7, 0.4, -5.0), v(0.1, 0.2, 1.0), 0.8, 11.0),
        ),
        (
            "ring and rod across",
            ring,
            S::Rod(v(-10.0, 0.7, 0.3), v(1.0, 0.1, 0.05), 1.1, 21.0),
        ),
        (
            "ring and rod ending in the tube",
            ring,
            S::Rod(v(5.5, 0.6, 0.2), v(0.3, 0.2, 1.0), 0.9, 8.0),
        ),
        (
            "ring and wide rod",
            ring,
            S::Rod(v(1.0, 1.0, -6.0), v(0.1, 0.3, 1.0), 4.5, 13.0),
        ),
        (
            "ring and skew cone",
            ring,
            S::Cone(v(5.0, 1.0, -5.0), v(0.1, -0.15, 1.0), 1.7, 0.4, 10.0),
        ),
        (
            "two rings",
            ring,
            S::Ring(v(9.0, 0.3, 0.2), v(0.2, 1.0, 0.3), 3.0, 1.0),
        ),
        (
            "two linked rings",
            ring,
            S::Ring(v(5.0, 0.3, 0.2), v(0.2, 1.0, 0.3), 3.5, 1.0),
        ),
        (
            "two skew cones",
            S::Cone(v(0.0, 0.0, 0.0), v(0.0, 0.0, 1.0), 3.0, 1.0, 9.0),
            S::Cone(v(-6.0, 0.4, 4.0), v(1.0, 0.1, 0.1), 0.6, 1.5, 12.0),
        ),
        (
            "cone and skew rod",
            S::Cone(v(0.0, 0.0, 0.0), v(0.0, 0.0, 1.0), 3.0, 1.0, 9.0),
            S::Rod(v(-6.0, 0.7, 3.0), v(1.0, 0.1, 0.2), 1.4, 12.0),
        ),
    ]
}

/// Each pair in one pose, the poses taken in turn.
fn posed(share: usize) -> Vec<((&'static str, S, S), (&'static str, Matrix4))> {
    let all = pairs().into_iter().zip(poses().into_iter().cycle());
    all.enumerate()
        .filter(|(k, _)| k % 3 == share)
        .map(|(_, x)| x)
        .collect()
}

#[test]
fn the_volumes_add_up() {
    volumes(posed(0));
}

#[test]
fn the_volumes_add_up_turned() {
    volumes(posed(1));
}

#[test]
fn the_volumes_add_up_turned_and_moved() {
    volumes(posed(2));
}

/// A ring pressed into a cone's side: the common part's piece of the cone is
/// bounded by one closed edge, as a cap round the apex is, but lies beside
/// the axis. It was drawn as a cone run up to its apex, and open.
#[test]
fn a_patch_in_a_cones_side_is_not_drawn_to_the_apex() {
    let v = Vector3::new;
    let cone = S::Cone(
        v(1.4619695846596255, -0.0397245694380004, -3.6927614616457043),
        v(-0.7558326056719369, 0.33668805419217557, 0.5615676507487384),
        2.8849207649506563,
        0.25437552812316816,
        10.477912816494051,
    );
    let ring = S::Ring(
        v(-1.6284638496365538, -0.20754450228834465, 2.070124394892332),
        v(
            -0.02032545453608512,
            0.9325499977491544,
            0.36046827543620763,
        ),
        3.904659100990858,
        1.0467629934007747,
    );
    let volume = |op: BooleanOp| {
        let (mut m, id) = cut(&cone, &ring, op, Matrix4::IDENTITY).unwrap();
        measured(&mut m, id, "a ring in a cone's side").unwrap()
    };
    let rel = (volume(Diff) + volume(Inter)) / cone.volume() - 1.0;
    assert!(rel.abs() < 1e-9, "{rel:e}");
}

fn volumes(cases: Vec<((&'static str, S, S), (&'static str, Matrix4))>) {
    let mut wrong = Vec::new();
    for ((name, a, b), (pose_name, pose)) in cases {
        {
            let t = std::time::Instant::now();
            let v = |x: &S, y: &S, op: BooleanOp| -> Result<f64, String> {
                let (mut m, id) = cut(x, y, op, pose)?;
                measured(&mut m, id, &format!("{op:?}"))
            };
            let all = [
                v(&a, &b, Union),
                v(&a, &b, Inter),
                v(&a, &b, Diff),
                v(&b, &a, Diff),
            ];
            let label = format!("{name}, {pose_name}");
            let refused: Vec<String> = all.iter().filter_map(|r| r.clone().err()).collect();
            if !refused.is_empty() {
                wrong.push(format!("{label}: {refused:?}"));
                continue;
            }
            let [u, i, ab, ba] = all.map(|r| r.unwrap());
            let (va, vb) = (a.volume(), b.volume());
            for (what, got, want) in [
                ("∪ + ∩", u + i, va + vb),
                ("a \\ b + ∩", ab + i, va),
                ("b \\ a + ∩", ba + i, vb),
            ] {
                let rel = (got / want - 1.0).abs();
                if rel > 1e-9 {
                    wrong.push(format!("{label}: {what} is {got}, want {want} ({rel:.1e})"));
                }
            }
            eprintln!("{label}: common {i:.6} in {:.2?}", t.elapsed());
            if i <= 0.0 || i >= va.min(vb) {
                wrong.push(format!("{label}: common {i}"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// The result as an operand: sawn across the edges it was given, its two
/// halves add up to it; drilled by a second skew rod whose own cut crosses
/// the first, what is taken and what is left do too.
#[test]
fn a_result_is_cut_again_across_its_solved_edges() {
    let v = Vector3::new;
    let mut wrong = Vec::new();
    for (k, (pose_name, pose)) in poses().into_iter().enumerate() {
        // A ring by a rod, by a ring, and a cone by a rod.
        for (name, a, b) in pairs().into_iter().skip([0, 5, 8][k]).take(1) {
            let tools = [
                (
                    "saw",
                    S::Rod(v(5.6, 0.45, 0.13), v(0.05, 0.1, 1.0), 40.0, 60.0),
                ),
                (
                    "second rod",
                    S::Rod(v(5.2, 0.9, -7.0), v(0.05, -0.1, 1.0), 0.7, 15.0),
                ),
            ];
            for (tool_name, tool) in tools {
                let run = |op: BooleanOp| -> Result<(f64, f64), String> {
                    let (mut m, first) = cut(&a, &b, Diff, pose)?;
                    let v0 = measured(&mut m, first, "first")?;
                    let t = tool.build(&mut m, pose);
                    let id = match boolean_general::boolean(
                        &mut m,
                        first,
                        t,
                        op,
                        BooleanOptions::default(),
                    ) {
                        Ok(id) => id,
                        Err(boolean_general::GeneralBooleanError::EmptyResult) => {
                            return Ok((v0, 0.0))
                        }
                        Err(e) => return Err(format!("{op:?}: refused: {e}")),
                    };
                    Ok((v0, measured(&mut m, id, "again")?))
                };
                match (run(Diff), run(Inter)) {
                    (Ok((v0, left)), Ok((_, taken))) => {
                        let rel = ((left + taken) / v0 - 1.0).abs();
                        if rel > 1e-9 {
                            wrong.push(format!("{name}, {pose_name}, {tool_name}: {left} + {taken} is not {v0} ({rel:.1e})"));
                        }
                    }
                    (x, y) => wrong.push(format!(
                        "{name}, {pose_name}, {tool_name}: {:?} {:?}",
                        x.err(),
                        y.err()
                    )),
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

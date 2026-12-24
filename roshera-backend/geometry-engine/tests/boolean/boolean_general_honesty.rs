// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! P3d4-H: results of the general boolean that certified sound and measured
//! right while a query read them wrong. Every result here is judged against
//! closed forms of its operands, computed in this file from their sizes, at
//! points sampled through it: the point query (`classify_points`) must place
//! every one on its true side. Both boolean paths are held to it where the
//! code that reads the result is shared.
//!
//! Every case runs unrotated (the operands axis-aligned, as the suite places
//! them) and turned about a direction off every axis.

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::point::{classify_points, PointClass};

/// The poses the whole configuration is placed in.
fn poses() -> Vec<(&'static str, Matrix4)> {
    let turned = Matrix4::rotation_axis(
        Point3::new(5.0, 5.0, 5.0),
        Vector3::new(0.3, -0.7, 0.5),
        0.83,
    )
    .unwrap();
    vec![("unrotated", Matrix4::IDENTITY), ("turned", turned)]
}

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// The box from `lo` to `hi`, placed by `pose`.
fn boxed(m: &mut BRepModel, pose: Matrix4, lo: [f64; 3], hi: [f64; 3]) -> u32 {
    let size = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let id = solid(
        TopologyBuilder::new(m)
            .create_box_3d(size[0], size[1], size[2])
            .unwrap(),
    );
    let centre = Vector3::new(
        0.5 * (lo[0] + hi[0]),
        0.5 * (lo[1] + hi[1]),
        0.5 * (lo[2] + hi[2]),
    );
    transform_solid(
        m,
        id,
        pose * Matrix4::from_translation(&centre),
        TransformOptions::default(),
    )
    .unwrap();
    id
}

/// The ball of radius `r` about `c`, placed by `pose`.
fn ball(m: &mut BRepModel, pose: Matrix4, c: Point3, r: f64) -> u32 {
    let id = solid(TopologyBuilder::new(m).create_sphere_3d(c, r).unwrap());
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

/// `n` points spread through the box `lo`..`hi` by a fixed sequence, so
/// every run asks about the same points.
fn sample(lo: [f64; 3], hi: [f64; 3], n: usize) -> Vec<Point3> {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 11) as f64) / ((1u64 << 53) as f64)
    };
    (0..n)
        .map(|_| {
            Point3::new(
                lo[0] + next() * (hi[0] - lo[0]),
                lo[1] + next() * (hi[1] - lo[1]),
                lo[2] + next() * (hi[2] - lo[2]),
            )
        })
        .collect()
}

/// The points of `pts` (given unplaced) that `classify_points` puts on the
/// wrong side of the result `id` built in `pose`, against `inside`, the
/// closed form; points within 1e-6 of a boundary are not judged.
fn misplaced(
    m: &BRepModel,
    id: u32,
    pose: Matrix4,
    pts: &[Point3],
    inside: &dyn Fn(Point3) -> Option<bool>,
) -> Vec<Point3> {
    let tol = Tolerance::default().distance();
    let placed: Vec<Point3> = pts.iter().map(|q| pose.transform_point(q)).collect();
    let read = classify_points(m, id, &placed, tol);
    pts.iter()
        .zip(read)
        .filter(|&(&q, class)| {
            let Some(truth) = inside(q) else {
                return false;
            };
            match class {
                PointClass::Inside => !truth,
                PointClass::Outside => truth,
                PointClass::On => false,
                PointClass::Undetermined => true,
            }
        })
        .map(|(q, _)| *q)
        .collect()
}

/// Which side of the closed surface `d` (signed: negative inside) a point
/// lies on, `None` within 1e-6 of it.
fn side(d: f64) -> Option<bool> {
    (d.abs() > 1e-6).then_some(d < 0.0)
}

/// The long-chains-295b28f3 dent (P3d4 PREP, `dent_probe.py`): a 20 mm cube
/// less a ball poking out through its top face leaves a spherical dent. The
/// general writer's reversed sphere face read as the cap ABOVE the top face,
/// and 687 of 3000 points round the dent were placed in the solid. Both
/// paths, both poses: none may be misplaced.
#[test]
fn a_box_less_a_ball_through_its_top_reads_its_dent_empty() {
    let c = Point3::new(14.410060090171392, 9.20813321105892, 19.63885765965359);
    let r = 2.002940640963054;
    let pts = sample([12.0, 7.0, 17.5], [16.5, 11.5, 20.0], 3000);
    let inside = |q: Point3| {
        let in_box = q.z < 20.0 - 1e-6;
        let ball = (q - c).magnitude() - r;
        let box_d = (q.z - 20.0).abs();
        if box_d <= 1e-6 {
            return None;
        }
        side(-ball).map(|out_of_ball| in_box && out_of_ball)
    };
    let mut failures = Vec::new();
    for general in [true, false] {
        for (name, pose) in poses() {
            let mut m = BRepModel::new();
            let a = boxed(&mut m, pose, [0.0; 3], [20.0; 3]);
            let b = ball(&mut m, pose, c, r);
            let id = if general {
                boolean_general::boolean(&mut m, a, b, BooleanOp::Difference, Default::default())
                    .map_err(|e| e.to_string())
            } else {
                boolean_operation(
                    &mut m,
                    a,
                    b,
                    BooleanOp::Difference,
                    BooleanOptions::default(),
                )
                .map_err(|e| e.to_string())
            };
            let id = match id {
                Ok(id) => id,
                Err(e) => {
                    failures.push(format!("{name} general={general}: refused: {e}"));
                    continue;
                }
            };
            let wrong = misplaced(&m, id, pose, &pts, &inside);
            if !wrong.is_empty() {
                failures.push(format!(
                    "{name} general={general}: {} of {} misplaced, e.g. {:?}",
                    wrong.len(),
                    pts.len(),
                    &wrong[..wrong.len().min(3)]
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The same dent, copied (`deep_clone_solid`, as the suite adapter copies
/// every handle) and the copy moved: the copy must read as the original.
/// A copied face forgot its recorded interior point (`cap_apex_hint`), so
/// the copy's dent fell back to its loop's direction and read filled.
#[test]
fn a_copied_and_moved_dent_reads_as_the_original() {
    use geometry_engine::operations::deep_clone::deep_clone_solid;
    let c = Point3::new(14.410060090171392, 9.20813321105892, 19.63885765965359);
    let r = 2.002940640963054;
    let pts = sample([12.0, 7.0, 17.5], [16.5, 11.5, 20.0], 3000);
    let inside = |q: Point3| {
        if (q.z - 20.0).abs() <= 1e-6 {
            return None;
        }
        side(-((q - c).magnitude() - r)).map(|out_of_ball| q.z < 20.0 && out_of_ball)
    };
    let shift = Vector3::new(3.5, -7.25, -30.0);
    let mut failures = Vec::new();
    for general in [true, false] {
        for (name, pose) in poses() {
            for offset in [None, Some(shift)] {
                let mut m = BRepModel::new();
                let a = boxed(&mut m, pose, [0.0; 3], [20.0; 3]);
                let b = ball(&mut m, pose, c, r);
                let id = if general {
                    boolean_general::boolean(
                        &mut m,
                        a,
                        b,
                        BooleanOp::Difference,
                        Default::default(),
                    )
                    .unwrap()
                } else {
                    boolean_operation(
                        &mut m,
                        a,
                        b,
                        BooleanOp::Difference,
                        BooleanOptions::default(),
                    )
                    .unwrap()
                };
                let copy = deep_clone_solid(&mut m, id, offset).unwrap();
                let moved = Matrix4::from_translation(&Vector3::new(-4.0, 2.5, 6.0));
                transform_solid(&mut m, copy, moved, TransformOptions::default()).unwrap();
                let placed =
                    moved * Matrix4::from_translation(&offset.unwrap_or(Vector3::ZERO)) * pose;
                let wrong = misplaced(&m, copy, placed, &pts, &inside);
                if !wrong.is_empty() {
                    failures.push(format!(
                        "{name} general={general} offset={offset:?}: {} of {} misplaced",
                        wrong.len(),
                        pts.len()
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// A cylinder as the suite places one: built along +z from its frame's
/// origin, its frame's columns `x`, `y`, `z` (orthonormal), radius `r`,
/// height `h`.
#[derive(Clone, Copy)]
struct Rod {
    o: [f64; 3],
    x: [f64; 3],
    y: [f64; 3],
    z: [f64; 3],
    r: f64,
    h: f64,
}

impl Rod {
    fn frame(&self) -> Matrix4 {
        let v = |a: [f64; 3]| Vector3::new(a[0], a[1], a[2]);
        Matrix4::from_cols(v(self.x), v(self.y), v(self.z), v(self.o))
    }

    /// The rod in `m`, placed by `pose`.
    fn build(&self, m: &mut BRepModel, pose: Matrix4) -> u32 {
        let id = solid(
            TopologyBuilder::new(m)
                .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, self.r, self.h)
                .unwrap(),
        );
        transform_solid(m, id, pose * self.frame(), TransformOptions::default()).unwrap();
        id
    }

    /// Signed distance-like value: negative inside, positive outside, its
    /// magnitude the distance to the nearer of the wall and the end planes
    /// (exact near the boundary, which is all `side` reads).
    fn signed(&self, q: Point3) -> f64 {
        let d = [q.x - self.o[0], q.y - self.o[1], q.z - self.o[2]];
        let dot = |a: [f64; 3]| a[0] * d[0] + a[1] * d[1] + a[2] * d[2];
        let (lx, ly, lz) = (dot(self.x), dot(self.y), dot(self.z));
        let radial = lx.hypot(ly) - self.r;
        let axial = (-lz).max(lz - self.h);
        if radial <= 0.0 && axial <= 0.0 {
            radial.max(axial)
        } else {
            radial.max(0.0).hypot(axial.max(0.0))
        }
    }
}

/// `a ∩ b` by the general path for rods `a` and `b` in every pose, judged
/// at `n` points through `lo`..`hi` and at `extra`: the misplaced points of
/// each run, named. (The old path answers these lenses wrong or refuses
/// them; the suite judges it.)
fn rods_meet(
    a: Rod,
    b: Rod,
    lo: [f64; 3],
    hi: [f64; 3],
    n: usize,
    extra: &[[f64; 3]],
) -> Vec<String> {
    let mut pts = sample(lo, hi, n);
    pts.extend(extra.iter().map(|q| Point3::new(q[0], q[1], q[2])));
    let inside = |q: Point3| Some(side(a.signed(q))? && side(b.signed(q))?);
    let mut failures = Vec::new();
    for (name, pose) in poses() {
        let mut m = BRepModel::new();
        let (ia, ib) = (a.build(&mut m, pose), b.build(&mut m, pose));
        let id = match boolean_general::boolean(
            &mut m,
            ia,
            ib,
            BooleanOp::Intersection,
            Default::default(),
        ) {
            Ok(id) => id,
            Err(e) => {
                failures.push(format!("{name}: refused: {e}"));
                continue;
            }
        };
        let wrong = misplaced(&m, id, pose, &pts, &inside);
        if !wrong.is_empty() {
            failures.push(format!(
                "{name}: {} of {} misplaced, e.g. {:?}",
                wrong.len(),
                pts.len(),
                &wrong[..wrong.len().min(3)]
            ));
        }
    }
    failures
}

/// crossing-near-tangent-1f49ac52: two crossing rods overlapping by 0.28 mm
/// cut a thin lens. The lens certified and measured right (1.0215847585,
/// the closed form to 4e-15), and 7 of 20 000 points just outside it read
/// inside: a foot on the lens face just inside its curved trim was dropped
/// by the trim's chord polygon, and the trim edge's pseudonormal decided a
/// point it is not nearest to.
#[test]
fn a_thin_lens_of_two_crossing_rods_reads_its_outside_outside() {
    let a = Rod {
        o: [-12.14492202527089, 0.0, 0.0],
        x: [0.0, 1.0, 0.0],
        y: [0.0, 0.0, 1.0],
        z: [1.0, 0.0, 0.0],
        r: 5.072461012635445,
        h: 24.28984405054178,
    };
    let b = Rod {
        o: [0.0, -12.14492202527089, 8.323706071613667],
        x: [1.0, 0.0, 0.0],
        y: [0.0, 0.0, -1.0],
        z: [0.0, 1.0, 0.0],
        r: 3.5308044893289425,
        h: 24.28984405054178,
    };
    // The points the suite's sampling found misplaced (P3d4 PREP).
    let found = [
        [1.066913069250016, 1.0647377169299261, 5.000175102826786],
        [1.3546501470941967, 0.31537686489120453, 5.0534863746957965],
        [0.35232253476516373, 1.6068186605968187, 4.825583279399758],
        [-1.1588235563305322, 0.9039465475423016, 5.02551622327418],
        [1.1710402644779592, -0.8786196444106658, 5.032144679884494],
        [-1.1975918976861695, -0.8413053382737381, 5.00044175541388],
        [0.8518480081185826, -1.319050694021378, 4.882777475903777],
    ];
    let failures = rods_meet(a, b, [-3.6, -2.4, 4.7], [3.6, 2.4, 5.1], 3000, &found);
    assert!(failures.is_empty(), "{failures:#?}");
}

/// crossing-near-tangent-14a2cc4c: the same, a thin rod grazing a thick one.
#[test]
fn a_thin_rod_grazing_a_thick_one_reads_its_lens_right() {
    let a = Rod {
        o: [-13.278621627268148, 0.0, 0.0],
        x: [0.0, 1.0, 0.0],
        y: [0.0, 0.0, 1.0],
        z: [1.0, 0.0, 0.0],
        r: 1.17546572990784,
        h: 26.557243254536296,
    };
    let b = Rod {
        o: [0.0, -13.278621627268148, 6.790567309506717],
        x: [1.0, 0.0, 0.0],
        y: [0.0, 0.0, -1.0],
        z: [0.0, 1.0, 0.0],
        r: 5.639310813634074,
        h: 26.557243254536296,
    };
    let failures = rods_meet(a, b, [-1.2, -1.2, 1.1], [1.2, 1.2, 1.2], 6000, &[]);
    assert!(failures.is_empty(), "{failures:#?}");
}

/// drilled-plates-bba10bd9: a plate drilled by six holes, then cut by a rod
/// along it that runs through every hole: the rod's piece inside the plate,
/// whose walls are cut by the holes' walls (curved against curved). Volume
/// right (108.541597362 against the closed form to 2.6e-10); points beside
/// the hole walls read on the wrong side.
#[test]
fn a_rod_through_a_drilled_plate_reads_its_hole_walls_right() {
    let up = |x: f64| Rod {
        o: [x, 3.233382498519315, -1.0],
        x: [1.0, 0.0, 0.0],
        y: [0.0, 1.0, 0.0],
        z: [0.0, 0.0, 1.0],
        r: 1.8346749907090996,
        h: 6.673779972526775,
    };
    let holes = [
        2.314932489344004,
        6.944797468032013,
        11.574662446720021,
        16.20452742540803,
        20.834392404096036,
        25.464257382784048,
    ]
    .map(up);
    let size = [27.77918987212805, 6.46676499703863, 4.673779972526775];
    let rod = Rod {
        o: [-1.0, 3.7999806215633862, 2.3368899862633876],
        x: [0.0, 1.0, 0.0],
        y: [0.0, 0.0, 1.0],
        z: [1.0, 0.0, 0.0],
        r: 1.791746793293308,
        h: 29.77918987212805,
    };
    let inside = |q: Point3| {
        let plate = (-q.x)
            .max(q.x - size[0])
            .max((-q.y).max(q.y - size[1]))
            .max((-q.z).max(q.z - size[2]));
        let mut material = side(plate)?;
        for h in &holes {
            material &= !side(h.signed(q))?;
        }
        Some(material && side(rod.signed(q))?)
    };
    let pts = sample([-0.5, 1.9, 0.4], [28.3, 5.7, 4.3], 6000);
    let mut failures = Vec::new();
    for (name, pose) in poses() {
        let mut m = BRepModel::new();
        let mut plate = boxed(&mut m, pose, [0.0; 3], size);
        for h in &holes {
            let hole = h.build(&mut m, pose);
            plate = boolean_general::boolean(
                &mut m,
                plate,
                hole,
                BooleanOp::Difference,
                Default::default(),
            )
            .unwrap();
        }
        let r = rod.build(&mut m, pose);
        let id = match boolean_general::boolean(
            &mut m,
            plate,
            r,
            BooleanOp::Intersection,
            Default::default(),
        ) {
            Ok(id) => id,
            Err(e) => {
                failures.push(format!("{name}: refused: {e}"));
                continue;
            }
        };
        let wrong = misplaced(&m, id, pose, &pts, &inside);
        if !wrong.is_empty() {
            failures.push(format!(
                "{name}: {} of {} misplaced, e.g. {:?}",
                wrong.len(),
                pts.len(),
                &wrong[..wrong.len().min(3)]
            ));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The lens two balls cut where they overlap by `hair`: the closed form.
fn lens(r1: f64, r2: f64, d: f64) -> f64 {
    std::f64::consts::PI
        * (r1 + r2 - d).powi(2)
        * (d * d + 2.0 * d * r2 - 3.0 * r2 * r2 + 2.0 * d * r1 + 6.0 * r2 * r1 - 3.0 * r1 * r1)
        / (12.0 * d)
}

/// spheres-nearly-touching-ec066cbc and -50ad6ad4: two balls overlapping by a
/// hair cut a cap about 1e-3 of a radius across. The kernel's exact
/// boundary integral refused the face holding it (its integration pole
/// within 1e-3 of the cap's rim) and the mesh value was served in its
/// place, 2.26e-4 of the volume short, as if exact. Now every result is
/// measured exactly or refused: these are answered, and right.
#[test]
fn balls_a_hair_apart_measure_exactly() {
    use geometry_engine::primitives::solid::MassPropertiesMethod;
    let ball = |r: f64| 4.0 / 3.0 * std::f64::consts::PI * r.powi(3);
    let cases = [
        // (r1, r2, centre distance, op, the closed form)
        (
            8.851870522138288,
            9.47519841745027,
            18.327060087718035,
            BooleanOp::Difference,
        ),
        (
            4.81054603444915,
            1.8001823227266573,
            3.010365511904815,
            BooleanOp::Intersection,
        ),
    ];
    let mut failures = Vec::new();
    for (r1, r2, d, op) in cases {
        let l = lens(r1, r2, d);
        let want = match op {
            BooleanOp::Difference => ball(r1) - l,
            _ => l,
        };
        for (name, pose) in poses() {
            let mut m = BRepModel::new();
            let a = ball_at(&mut m, pose, Point3::ORIGIN, r1);
            let b = ball_at(&mut m, pose, Point3::new(d, 0.0, 0.0), r2);
            let id = match boolean_general::boolean(&mut m, a, b, op, Default::default()) {
                Ok(id) => id,
                Err(e) => {
                    failures.push(format!("{name} r1 {r1} {op:?}: refused: {e}"));
                    continue;
                }
            };
            let r = m.mass_properties_for(id).unwrap();
            let rel = (r.volume - want).abs() / want;
            if !matches!(r.method, MassPropertiesMethod::Analytical) || rel > 1e-9 {
                failures.push(format!(
                    "{name} r1 {r1} {op:?}: {:?} volume {} want {want} (rel {rel:.2e})",
                    r.method, r.volume
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The ball of radius `r` about `c`, placed by `pose`.
fn ball_at(m: &mut BRepModel, pose: Matrix4, c: Point3, r: f64) -> u32 {
    ball(m, pose, c, r)
}

/// The volume of the cap of a ball of radius `r` cut off by a chord circle
/// of radius `a` (the smaller side): `pi h^2 (3r - h) / 3`, its height
/// `h = a^2 / (r + sqrt(r^2 - a^2))` taken without cancellation.
fn cap_on_rim(r: f64, a: f64) -> f64 {
    let h = a * a / (r + (r * r - a * a).sqrt());
    std::f64::consts::PI * h * h * (3.0 * r - h) / 3.0
}

/// spheres-nearly-touching-ec066cbc (a ∩ b) and sphere-shaved-by-a-hair
/// 556013fd and 4b591ca6 (a ∩ b): results of 1e-9 to 1e-12 mm³, small
/// against their operands. The exact boundary integral measured them 5% to
/// 70% off (in the suite's moved pose: served, labelled 1e-12), and the
/// faces' own closed forms disagreed with it. Every result here is one rim
/// circle with a sphere cap (or two) on it: its volume is the caps' closed
/// form on the WRITTEN rim's radius (so the pose's rounding of the operands
/// is not charged to the measure). The served volume must lie within its own
/// label of it, the label must be narrow (1e-6), and the method `Analytical`:
/// unrotated, turned, and moved far from the origin as the suite moves it.
#[test]
fn tiny_results_measure_within_their_label() {
    use geometry_engine::primitives::curve::{Arc, Circle};
    use geometry_engine::primitives::solid::{Exactness, MassPropertiesMethod};
    use geometry_engine::primitives::surface::Sphere;
    let far = Matrix4::from_translation(&Vector3::new(37.5, -42.25, 29.0))
        * Matrix4::rotation_axis(Point3::ORIGIN, Vector3::new(0.62, -0.28, 0.73), 2.1).unwrap();
    let mut placed = poses();
    placed.push(("far", far));
    // (name, ball radius, second operand: Ok(ball radius, centre x) or
    // Err(box lo z, box side, box height) with the box centred over the ball).
    let cases: [(&str, f64, Result<(f64, f64), (f64, f64, f64)>); 3] = [
        (
            "ec066 lens",
            8.851870522138288,
            Ok((9.47519841745027, 18.327060087718035)),
        ),
        (
            "556013 cap",
            7.758466922627455,
            Err((7.7584591641605325, 46.55080153576473, 15.51694160372183)),
        ),
        (
            "4b591 cap",
            1.162637471636338,
            Err((1.1626363089988663, 6.975824829818027, 2.325276105910147)),
        ),
    ];
    let mut failures = Vec::new();
    for (case, r, other) in cases {
        for (name, pose) in &placed {
            let mut m = BRepModel::new();
            let a = ball_at(&mut m, *pose, Point3::ORIGIN, r);
            let b = match other {
                Ok((r2, d)) => ball_at(&mut m, *pose, Point3::new(d, 0.0, 0.0), r2),
                Err((z0, side, height)) => boxed(
                    &mut m,
                    *pose,
                    [-0.5 * side, -0.5 * side, z0],
                    [0.5 * side, 0.5 * side, z0 + height],
                ),
            };
            let id = match boolean_general::boolean(
                &mut m,
                a,
                b,
                BooleanOp::Intersection,
                Default::default(),
            ) {
                Ok(id) => id,
                Err(e) => {
                    failures.push(format!("{case} {name}: refused: {e}"));
                    continue;
                }
            };
            // The written rim: every edge of the result is on one circle.
            let mut rims = Vec::new();
            let mut spheres = Vec::new();
            let solid = m.solids.get(id).unwrap();
            for shell in solid.all_shells() {
                for &f in &m.shells.get(shell).unwrap().faces {
                    let face = m.faces.get(f).unwrap();
                    let surface = m.surfaces.get(face.surface_id).unwrap();
                    if let Some(s) = surface.as_any().downcast_ref::<Sphere>() {
                        spheres.push(s.radius);
                    }
                    for l in
                        std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied())
                    {
                        for &e in &m.loops.get(l).unwrap().edges {
                            let curve = m.curves.get(m.edges.get(e).unwrap().curve_id).unwrap();
                            let any = curve.as_any();
                            if let Some(c) = any.downcast_ref::<Circle>() {
                                rims.push(c.radius());
                            } else if let Some(c) = any.downcast_ref::<Arc>() {
                                rims.push(c.radius);
                            } else {
                                failures.push(format!("{case} {name}: an edge is not a circle"));
                            }
                        }
                    }
                }
            }
            let Some(&rim) = rims.first() else {
                failures.push(format!("{case} {name}: no rim"));
                continue;
            };
            if rims.iter().any(|x| (x - rim).abs() > 1e-12 * rim) {
                failures.push(format!("{case} {name}: rims differ {rims:?}"));
            }
            let want: f64 = spheres.iter().map(|&s| cap_on_rim(s, rim)).sum();
            let report = m.mass_properties_for(id).unwrap();
            let label = match report.provenance.volume {
                Exactness::Exact => 0.0,
                Exactness::Approximate {
                    rel_error_bound, ..
                } => rel_error_bound,
                Exactness::Unavailable => f64::INFINITY,
            };
            let rel = (report.volume - want).abs() / want;
            eprintln!(
                "{case} {name}: volume {:e} closed form {want:e} rel {rel:.3e} label {label:.3e} {:?}",
                report.volume, report.method
            );
            if !matches!(report.method, MassPropertiesMethod::Analytical)
                || rel > label
                || label > 1e-6
            {
                failures.push(format!(
                    "{case} {name}: {:?} volume {:e} closed form {want:e} (rel {rel:.3e}, label \
                     {label:.3e})",
                    report.method, report.volume
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The volume where a rod of radius `ra` along x (axis through the origin)
/// meets a rod of radius `rb` along y (axis at height `zb`) that it overlaps
/// by a hair from below: `∫ ra²·f(Y(x)/ra) dx` over `|x| ≤ X`, `Y(x)` the
/// half width of the overlap at `x` and `f(z) = asin z − z·√(1 − z²)`
/// summed as its series (no cancellation), `x = X·sin φ` and the periodic
/// trapezoid rule in `φ` (the integrand vanishes like `cos⁴ φ` at both ends).
fn crossing_lens(ra: f64, rb: f64, zb: f64) -> f64 {
    let f = |z: f64| {
        let (mut c, mut sum, mut zk) = (1.0_f64, 0.0_f64, z * z * z);
        for k in 0..40 {
            let term = 2.0 * c * zk / (2.0 * k as f64 + 3.0);
            sum += term;
            if term.abs() <= 1e-18 * sum.abs() {
                break;
            }
            c *= (2.0 * k as f64 + 1.0) / (2.0 * k as f64 + 2.0);
            zk *= z * z;
        }
        sum
    };
    // zb − ra and rb − (zb − ra) are exact (Sterbenz) or nearly so for
    // these rods: the overlap is read to 1e-12 of itself or better.
    let gap = zb - ra;
    let x2_max = (rb - gap) * (rb + gap);
    let x_max = x2_max.sqrt();
    let n = 20_000;
    let h = std::f64::consts::PI / n as f64;
    let mut sum = 0.0;
    for i in 1..n {
        let phi = -std::f64::consts::FRAC_PI_2 + h * i as f64;
        let x = x_max * phi.sin();
        let root = (rb * rb - x * x).sqrt();
        let below = (x2_max - x * x) / (root + gap);
        let c = zb - root;
        let y = (below * (ra + c)).sqrt();
        sum += ra * ra * f(y / ra) * x_max * phi.cos();
    }
    sum * h
}

/// crossing-near-tangent 178e8b0e, f6152fec, 78d4b017, 5c215345 and
/// ec12fbd1 (a ∩ b): two rods crossing at right angles, overlapping by a
/// hair, meet in a thin lens bounded by one swept intersection loop. The
/// exact boundary integral refused it (`NotConverged`): beside the loop's
/// turns the loop's points are a root of the difference of two nearly
/// equal lengths, good to about 1e-11 of the integrand, and the rule
/// bisected that rounding to its depth cap. Answered now, `Analytical`, within its
/// label of the lens's own integral, built as the suite builds the rods
/// (along +z at the origin, then placed by their frames), in every pose.
#[test]
fn crossing_rods_a_hair_apart_measure_exactly() {
    use geometry_engine::primitives::solid::{Exactness, MassPropertiesMethod};
    let far = Matrix4::from_translation(&Vector3::new(37.5, -42.25, 29.0))
        * Matrix4::rotation_axis(Point3::ORIGIN, Vector3::new(0.62, -0.28, 0.73), 2.1).unwrap();
    let mut placed = poses();
    placed.push(("far", far));
    // (name, origin x of a, ra, length, height of b's axis, rb)
    let cases = [
        (
            "178e",
            -13.51749934411459,
            5.758749672057295,
            27.03499868822918,
            8.902367967227653,
            3.143940565709884,
        ),
        (
            "f615",
            -13.370406639224132,
            1.7699191375809855,
            26.740813278448265,
            7.448032821090426,
            5.685203319612066,
        ),
        (
            "78d4",
            -13.331105789981478,
            5.665552894990739,
            26.662211579962957,
            8.890098068282443,
            3.226350633987022,
        ),
        (
            "5c21",
            -12.999675867454284,
            5.160321455709365,
            25.99935173490857,
            10.65727514565671,
            5.499837933727142,
        ),
        (
            "ec12",
            -11.040190016047452,
            4.520095008023726,
            22.080380032094904,
            8.927764303247644,
            4.415558942012675,
        ),
    ];
    let rod = |m: &mut BRepModel, frame: Matrix4, r: f64, len: f64| {
        let id = solid(
            TopologyBuilder::new(m)
                .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, r, len)
                .unwrap(),
        );
        transform_solid(m, id, frame, TransformOptions::default()).unwrap();
        id
    };
    let mut failures = Vec::new();
    for (case, ox, ra, len, zb, rb) in cases {
        let want = crossing_lens(ra, rb, zb);
        for (name, pose) in &placed {
            let mut m = BRepModel::new();
            let frame_a = Matrix4::from_cols(
                Vector3::new(0.0, 1.0, 0.0),
                Vector3::new(0.0, 0.0, 1.0),
                Vector3::new(1.0, 0.0, 0.0),
                Vector3::new(ox, 0.0, 0.0),
            );
            let frame_b = Matrix4::from_cols(
                Vector3::new(1.0, 0.0, 0.0),
                Vector3::new(0.0, 0.0, -1.0),
                Vector3::new(0.0, 1.0, 0.0),
                Vector3::new(0.0, ox, zb),
            );
            let a = rod(&mut m, *pose * frame_a, ra, len);
            let b = rod(&mut m, *pose * frame_b, rb, len);
            let id = match boolean_general::boolean(
                &mut m,
                a,
                b,
                BooleanOp::Intersection,
                Default::default(),
            ) {
                Ok(id) => id,
                Err(e) => {
                    failures.push(format!("{case} {name}: refused: {e}"));
                    continue;
                }
            };
            let report = m.mass_properties_for(id).unwrap();
            let label = match report.provenance.volume {
                Exactness::Exact => 0.0,
                Exactness::Approximate {
                    rel_error_bound, ..
                } => rel_error_bound,
                Exactness::Unavailable => f64::INFINITY,
            };
            let rel = (report.volume - want).abs() / want;
            eprintln!(
                "{case} {name}: volume {:e} lens {want:e} rel {rel:.3e} label {label:.3e} {:?}",
                report.volume, report.method
            );
            if !matches!(report.method, MassPropertiesMethod::Analytical)
                || rel > label
                || label > 1e-6
            {
                failures.push(format!(
                    "{case} {name}: {:?} volume {:e} lens {want:e} (rel {rel:.3e}, label {label:.3e})",
                    report.method, report.volume
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// sphere-clusters-4a09c939 (operand `a`): three balls joined by the old
/// boolean, as the suite builds them (about the origin, then moved onto
/// their centres, each operand copied before each join). Copies did not
/// keep their sphere faces' interior points, so the join was refused by
/// accident ("neither provably a void nor a separate body"); copies keep
/// them now (`deep_clone.rs`) and the join is answered as it is for the
/// uncopied balls, before this round too: 597.6 mm³ and not a valid B-rep. Answered, it must certify and
/// lie between the inclusion-exclusion bounds: the balls less their three
/// lenses, plus at most the smallest lens (the triple overlap).
#[test]
#[ignore = "old path: boolean_operation returns this chained union uncertified (the tracked #27 \
            Ok-but-unsound lane, deliberately not gated in operations/boolean/mod.rs); a general \
            certificate gate there is a decision for Varun"]
fn three_joined_balls_are_a_valid_solid_or_refused() {
    use geometry_engine::operations::deep_clone::deep_clone_solid;
    let balls = [
        (Point3::new(0.0, 0.0, 0.0), 4.1048292355213905),
        (
            Point3::new(-4.050140895846049, -0.3255605364570219, 2.158937158277095),
            4.065964381184019,
        ),
        (
            Point3::new(0.9406806047792542, -2.492406752106646, -2.976172422933422),
            4.268987965438709,
        ),
    ];
    let whole: f64 = balls
        .iter()
        .map(|&(_, r): &(Point3, f64)| 4.0 / 3.0 * std::f64::consts::PI * r.powi(3))
        .sum();
    let mut lenses = Vec::new();
    for i in 0..3 {
        for j in i + 1..3 {
            let (ci, ri) = balls[i];
            let (cj, rj) = balls[j];
            lenses.push(lens(ri, rj, (cj - ci).magnitude()));
        }
    }
    let low = whole - lenses.iter().sum::<f64>();
    let high = low + lenses.iter().copied().fold(f64::INFINITY, f64::min);
    let mut m = BRepModel::new();
    let ids: Vec<u32> = balls
        .iter()
        .map(|&(c, r)| {
            let id = solid(
                TopologyBuilder::new(&mut m)
                    .create_sphere_3d(Point3::ORIGIN, r)
                    .unwrap(),
            );
            transform_solid(
                &mut m,
                id,
                Matrix4::from_translation(&c),
                TransformOptions::default(),
            )
            .unwrap();
            id
        })
        .collect();
    // As the suite's adapter runs it: each operand copied first.
    let union = |m: &mut BRepModel, a: u32, b: u32| {
        let a = deep_clone_solid(m, a, None)?;
        let b = deep_clone_solid(m, b, None)?;
        boolean_operation(m, a, b, BooleanOp::Union, BooleanOptions::default())
    };
    let joined = union(&mut m, ids[0], ids[1]).and_then(|ab| union(&mut m, ab, ids[2]));
    let id = match joined {
        Ok(id) => id,
        Err(e) => {
            eprintln!("refused: {e}");
            return;
        }
    };
    let c = m.certify_solid(id);
    let sound = c.brep_valid
        && c.watertight
        && c.manifold
        && c.oriented
        && c.shells_outward
        && c.self_intersection_free
        && c.topology.consistent.is_sound();
    let volume = m.mass_properties_for(id).map(|r| r.volume);
    eprintln!("answered: sound {sound} volume {volume:?} (between {low} and {high})");
    assert!(
        sound && volume.is_some_and(|v| v >= low * (1.0 - 1e-6) && v <= high * (1.0 + 1e-6)),
        "three joined balls: certified {sound}, volume {volume:?}, want {low}..{high}"
    );
}

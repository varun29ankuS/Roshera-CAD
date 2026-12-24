// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! Phase P3b of the general boolean port: faces of the kernel's model read as
//! domains on their surfaces (`boolean_general::probe::face_domain`), and the
//! split-curves stage.
//!
//! Every face of a box, a cylinder, three cones (apex up, apex down, a
//! frustum), a sphere and a torus, and of three results the old boolean gets
//! right (a box less a cylinder through it, a cylinder less a box notch across
//! its seam, a sphere less a half space), each in four general poses, is
//! checked for:
//! - the round trip: every trim's image maps back to its curve within LINEAR;
//! - the loops close in the parameter plane, seams included;
//! - the area: the area element integrated over the domain by Green's theorem
//!   along the trims, against the exact area from the dimensions, to 1e-9;
//! - point location against the face's own oracle: random points of the
//!   surface, and points 0.5·LINEAR (On) and 2·LINEAR (In, Out) off its edges.

#[path = "../domain_cases/mod.rs"]
mod domain_cases;

use domain_cases::{build_all, margin, poses, Built, CaseFace, Rng};
use geometry_engine::math::{Point3, Vector2, Vector3};
use geometry_engine::operations::boolean_general::probe::{face_domain, FaceDomain};
use geometry_engine::operations::boolean_general::{tol, Where};
use geometry_engine::primitives::topology_builder::BRepModel;

const L: f64 = tol::LINEAR;

/// Gauss–Legendre nodes and weights on [-1, 1], 16 points.
fn gauss16() -> ([f64; 16], [f64; 16]) {
    let x = [
        -0.989_400_934_991_649_9,
        -0.944_575_023_073_232_6,
        -0.865_631_202_387_831_8,
        -0.755_404_408_355_003,
        -0.617_876_244_402_643_8,
        -0.458_016_777_657_227_4,
        -0.281_603_550_779_258_9,
        -0.095_012_509_837_637_44,
        0.095_012_509_837_637_44,
        0.281_603_550_779_258_9,
        0.458_016_777_657_227_4,
        0.617_876_244_402_643_8,
        0.755_404_408_355_003,
        0.865_631_202_387_831_8,
        0.944_575_023_073_232_6,
        0.989_400_934_991_649_9,
    ];
    let w = [
        0.027_152_459_411_754_1,
        0.062_253_523_938_647_89,
        0.095_158_511_682_492_78,
        0.124_628_971_255_533_9,
        0.149_595_988_816_576_7,
        0.169_156_519_395_002_5,
        0.182_603_415_044_923_6,
        0.189_450_610_455_068_5,
        0.189_450_610_455_068_5,
        0.182_603_415_044_923_6,
        0.169_156_519_395_002_5,
        0.149_595_988_816_576_7,
        0.124_628_971_255_533_9,
        0.095_158_511_682_492_78,
        0.062_253_523_938_647_89,
        0.027_152_459_411_754_1,
    ];
    (x, w)
}

/// The face's area by Green's theorem, ∬ g(v) du dv = ∮ u·g(v) dv, with
/// g = |∂S/∂u × ∂S/∂v| read off the surface at each point, along every trim
/// of every loop: 16-point Gauss on 16 stretches of each, each stretch halved
/// until its halves agree with it to 1e-14 mm² (an image that swings round a
/// pole within a hair's stretch of its trim needs it).
fn green_area(d: &FaceDomain) -> f64 {
    let (x, w) = gauss16();
    let gauss = |l: usize, k: usize, a: f64, b: f64| -> f64 {
        let mut sum = 0.0;
        for (xi, wi) in x.iter().zip(&w) {
            let f = 0.5 * (a + b) + 0.5 * (b - a) * xi;
            let (_, uv, rate) = d.trim_at(l, k, f).expect("trim image");
            let (_, su, sv) = d.d1(uv);
            let g = su.cross(&sv).magnitude();
            sum += wi * 0.5 * (b - a) * uv.x * g * rate.y;
        }
        sum
    };
    fn adapt(g: &dyn Fn(f64, f64) -> f64, a: f64, b: f64, whole: f64, depth: u32) -> f64 {
        let m = 0.5 * (a + b);
        let (left, right) = (g(a, m), g(m, b));
        if (left + right - whole).abs() <= 1e-14 || depth >= 40 {
            return left + right;
        }
        adapt(g, a, m, left, depth + 1) + adapt(g, m, b, right, depth + 1)
    }
    let mut sum = 0.0;
    for l in 0..d.loop_count() {
        for k in 0..d.trim_count(l) {
            let g = |a: f64, b: f64| gauss(l, k, a, b);
            let pieces = 16;
            for j in 0..pieces {
                let (a, b) = (j as f64 / pieces as f64, (j + 1) as f64 / pieces as f64);
                sum += adapt(&g, a, b, g(a, b), 0);
            }
        }
    }
    sum
}

/// What a point's place is, as the tests score it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Is {
    In,
    On,
    Out,
}

fn is(w: Where) -> Is {
    match w {
        Where::Inside(_) => Is::In,
        Where::Boundary => Is::On,
        Where::Outside => Is::Out,
    }
}

/// The foot of `p` on the face's surface.
fn onto(d: &FaceDomain, p: Point3) -> Point3 {
    d.eval(d.project(p))
}

/// One face's checks; returns the number of points located.
fn check_face(
    b: &Built,
    cf: &CaseFace,
    d: &FaceDomain,
    rng: &mut Rng,
    fails: &mut Vec<String>,
) -> usize {
    let tag = format!("{} / {} (face {})", b.name, cf.spec.label, cf.face);
    let pose = &b.pose;
    // The round trip and the loops closing.
    for l in 0..d.loop_count() {
        let n = d.trim_count(l);
        for k in 0..n {
            for i in 0..=8 {
                let f = i as f64 / 8.0;
                let (p, uv, _) = d.trim_at(l, k, f).expect("trim image");
                let off = d.eval(uv).distance(&p);
                if off > L {
                    fails.push(format!(
                        "{tag}: trim {l}.{k} at {f}: image {off:e} off its curve"
                    ));
                }
            }
            let (_, end) = d.trim_ends(l, k).unwrap();
            let (next, _) = d.trim_ends(l, (k + 1) % n).unwrap();
            if (end - next).magnitude() > 1e-12 * (1.0 + end.magnitude()) {
                fails.push(format!(
                    "{tag}: loop {l} opens after trim {k}: {end:?} to {next:?}"
                ));
            }
            let (_, at_end, _) = d.trim_at(l, k, 1.0).unwrap();
            if (at_end - end).magnitude() > 1e-9 * (1.0 + end.magnitude()) {
                fails.push(format!(
                    "{tag}: trim {l}.{k}'s image ends at {at_end:?}, not {end:?}"
                ));
            }
        }
    }
    // The loops keep the face on their left: +1 about an interior point.
    match d.interior_point() {
        Some(uv) => {
            let w = d.winding(uv);
            if w != 1 {
                fails.push(format!(
                    "{tag}: winding {w} about the interior point {uv:?}"
                ));
            }
        }
        None => fails.push(format!("{tag}: no interior point")),
    }
    // The area.
    let area = green_area(d);
    let rel = (area - cf.spec.area).abs() / cf.spec.area;
    if rel > 1e-9 {
        fails.push(format!(
            "{tag}: area {area} against {} (relative {rel:e})",
            cf.spec.area
        ));
    }
    let mut located = 0;
    // Random points of the surface over the window grown by a fifth.
    let (lo, hi) = d.window();
    let span = hi - lo;
    for _ in 0..48 {
        let uv = Vector2::new(
            lo.x - 0.2 * span.x + 1.4 * span.x * rng.next(),
            lo.y - 0.2 * span.y + 1.4 * span.y * rng.next(),
        );
        let s = d.surface();
        let uv = match s {
            geometry_engine::operations::boolean_general::AnalyticSurface::Cone { .. } => {
                Vector2::new(uv.x, uv.y.max(0.0))
            }
            geometry_engine::operations::boolean_general::AnalyticSurface::Sphere { .. } => {
                Vector2::new(uv.x, uv.y.clamp(-1.5707, 1.5707))
            }
            _ => uv,
        };
        let p = d.eval(uv);
        if margin(cf, pose, p) < 0.05 {
            continue;
        }
        let want = if (cf.spec.inside)(pose.to_local(p)) {
            Is::In
        } else {
            Is::Out
        };
        let (g3, g2) = (is(d.locate(p)), is(d.locate_uv(uv)));
        located += 1;
        if g3 != want || g2 != want {
            fails.push(format!(
                "{tag}: random point {p:?} (uv {uv:?}): 3D {g3:?}, uv {g2:?}, want {want:?}"
            ));
        }
    }
    // Points just off each edge, at 0.5·LINEAR (On) and 2·LINEAR (In, Out).
    for l in 0..d.loop_count() {
        for k in 0..d.trim_count(l) {
            if d.trim_kind(l, k) != "edge" {
                continue;
            }
            for f in [0.3, 0.7] {
                let (p, uv, _) = d.trim_at(l, k, f).unwrap();
                let (q, _, _) = d.trim_at(l, k, f + 1e-6).unwrap();
                let tangent = (q - p).normalize().unwrap();
                let normal = d.outward(uv);
                let across = normal.cross(&tangent).normalize().unwrap();
                let side = |s: f64| (cf.spec.inside)(pose.to_local(onto(d, p + across * s)));
                let into = match (side(1e-3), side(-1e-3)) {
                    (true, false) => across,
                    (false, true) => -across,
                    other => {
                        fails.push(format!(
                            "{tag}: edge {l}.{k} at {f}: oracle sides {other:?}"
                        ));
                        continue;
                    }
                };
                for (s, want) in [
                    (0.5 * L, Is::On),
                    (-0.5 * L, Is::On),
                    (2.0 * L, Is::In),
                    (-2.0 * L, Is::Out),
                ] {
                    let x = onto(d, p + into * s);
                    let got = is(d.locate(x));
                    located += 1;
                    if got != want {
                        fails.push(format!(
                            "{tag}: {s:e} off edge {l}.{k} at {f}: {got:?}, want {want:?}"
                        ));
                    }
                }
            }
        }
    }
    located
}

fn faces_of(name_filter: &dyn Fn(&str) -> bool) -> (usize, usize, Vec<String>) {
    let mut fails = Vec::new();
    let (mut faces, mut points) = (0, 0);
    let mut rng = Rng(0x5eed_d0a1);
    for pose in poses() {
        let mut m = BRepModel::new();
        for b in build_all(&mut m, pose) {
            if !name_filter(b.name) {
                continue;
            }
            for cf in &b.faces {
                match face_domain(&m, cf.face) {
                    Ok(d) => {
                        faces += 1;
                        points += check_face(&b, cf, &d, &mut rng, &mut fails);
                    }
                    Err(e) => fails.push(format!("{} / {}: refused: {e}", b.name, cf.spec.label)),
                }
            }
        }
    }
    (faces, points, fails)
}

fn report(what: &str, (faces, points, fails): (usize, usize, Vec<String>)) {
    println!(
        "{what}: {faces} faces, {points} points located, {} failures",
        fails.len()
    );
    for f in fails.iter().take(40) {
        println!("  {f}");
    }
    assert!(fails.is_empty(), "{what}: {} failures", fails.len());
}

const PRIMITIVES: [&str; 7] = [
    "box",
    "cylinder",
    "cone apex up",
    "cone apex down",
    "frustum",
    "sphere",
    "torus",
];

#[test]
fn every_primitive_face_in_four_poses() {
    report("primitives", faces_of(&|n| PRIMITIVES.contains(&n)));
}

#[test]
fn faces_with_holes_and_across_seams_from_old_boolean_results() {
    report("boolean results", faces_of(&|n| !PRIMITIVES.contains(&n)));
}

/// The face of `name` labelled `label`, in the identity pose.
fn one_face<R>(
    name: &str,
    label: &str,
    check: impl FnOnce(&Built, &CaseFace, &FaceDomain) -> R,
) -> R {
    let mut m = BRepModel::new();
    let pose = poses()[0];
    let built = build_all(&mut m, pose);
    let b = built.iter().find(|b| b.name == name).expect("case");
    let cf = b
        .faces
        .iter()
        .find(|f| f.spec.label == label)
        .expect("face");
    let d = face_domain(&m, cf.face).expect("domain");
    check(b, cf, &d)
}

fn kinds(d: &FaceDomain) -> Vec<&'static str> {
    (0..d.loop_count())
        .flat_map(|l| (0..d.trim_count(l)).map(move |k| (l, k)))
        .map(|(l, k)| d.trim_kind(l, k))
        .collect()
}

#[test]
fn a_sphere_caps_face_holds_its_pole() {
    one_face("sphere - half space", "sphere zone", |_, _, d| {
        let k = kinds(d);
        assert!(
            k.contains(&"pole"),
            "the zone's domain closes at the pole: {k:?}"
        );
        // The south pole itself, and points a hair from it, are in the face.
        let south = Point3::new(0.0, 0.0, -2.0);
        assert_eq!(is(d.locate(south)), Is::In, "the pole is in the face");
        for a in 0..8 {
            let t = a as f64 * 0.785;
            let p = Point3::new(1e-9 * t.cos(), 1e-9 * t.sin(), -2.0);
            assert_eq!(
                is(d.locate(onto(d, p))),
                Is::In,
                "beside the pole at angle {t}"
            );
        }
        // Above the cut: out.
        assert_eq!(is(d.locate(Point3::new(0.0, 0.0, 2.0))), Is::Out);
    });
    one_face("sphere", "sphere", |_, _, d| {
        for p in [Point3::new(0.0, 0.0, 2.0), Point3::new(0.0, 0.0, -2.0)] {
            assert_eq!(
                is(d.locate(p)),
                Is::In,
                "a whole sphere holds its pole {p:?}"
            );
        }
        // On its seam meridian (u = 0 of its frame) too.
        let s = d.eval(Vector2::new(0.0, 0.4));
        assert_eq!(is(d.locate(s)), Is::In, "the seam is inside");
    });
}

#[test]
fn a_cones_face_at_its_apex() {
    for name in ["cone apex up", "cone apex down"] {
        one_face(name, "cone side", |b, cf, d| {
            let k = kinds(d);
            assert!(
                k.contains(&"apex"),
                "{name}: the domain closes at the apex: {k:?}"
            );
            let apex = b.pose.to_world(cf.spec.apex.unwrap());
            assert_eq!(is(d.locate(apex)), Is::On, "{name}: the apex is boundary");
            // Along a generator 0.5·LINEAR from the apex: on; 2·LINEAR and
            // more: in.
            let rim = d.eval(Vector2::new(0.7, 3.0));
            let down = (rim - apex).normalize().unwrap();
            assert_eq!(is(d.locate(apex + down * (0.5 * L))), Is::On, "{name}");
            for s in [2.0 * L, 1e-3, 1.0] {
                assert_eq!(
                    is(d.locate(apex + down * s)),
                    Is::In,
                    "{name}: {s} from the apex"
                );
            }
        });
    }
}

#[test]
fn a_torus_face_wraps_both_ways() {
    one_face("torus", "torus", |_, _, d| {
        let (lo, hi) = d.window();
        let tau = std::f64::consts::TAU;
        assert!(
            hi.x - lo.x >= tau - 1e-9 && hi.y - lo.y >= tau - 1e-9,
            "window {lo:?}..{hi:?}"
        );
        // Points on both seam circles and where they cross: in.
        for uv in [
            lo,
            Vector2::new(lo.x, lo.y + 1.0),
            Vector2::new(lo.x + 2.0, lo.y),
            hi,
        ] {
            assert_eq!(is(d.locate(d.eval(uv))), Is::In, "seam point at {uv:?}");
        }
        for i in 0..40 {
            let uv = Vector2::new(i as f64 * 0.37, i as f64 * 1.13);
            assert_eq!(is(d.locate_uv(uv)), Is::In, "torus point {uv:?}");
        }
    });
}

#[test]
fn a_cylinder_face_whose_boundary_crosses_the_seam() {
    one_face("cylinder - notch", "notched side", |b, cf, d| {
        // The seam is at u = 0 (the local +x): the notch spans it, so the
        // model keeps the seam edge below the notch and the loop runs along it
        // there, while the notch's own edges lie on both sides of it.
        let k = kinds(d);
        assert!(k.contains(&"seam"), "the seam edge is in the loop: {k:?}");
        let tau = std::f64::consts::TAU;
        let mut sides = (false, false);
        for l in 0..d.loop_count() {
            for t in 0..d.trim_count(l) {
                if d.trim_kind(l, t) != "edge" {
                    continue;
                }
                let (_, uv, _) = d.trim_at(l, t, 0.5).unwrap();
                let u = uv.x.rem_euclid(tau);
                sides.0 |= u < 1.1 && uv.y > 2.5;
                sides.1 |= u > tau - 1.1 && uv.y > 2.5;
            }
        }
        assert!(
            sides.0 && sides.1,
            "the notch's edges lie on both sides of the seam"
        );
        let at = |angle: f64, z: f64| {
            b.pose
                .to_world(Point3::new(2.0 * angle.cos(), 2.0 * angle.sin(), z))
        };
        for (angle, z, want) in [
            (0.0, 1.0, Is::In),
            (0.0, 3.0, Is::Out),
            (0.0, 2.5, Is::On),
            (0.0, 2.5 - 2.0 * L, Is::In),
            (0.0, 2.5 + 2.0 * L, Is::Out),
            (0.0, 0.0, Is::On),
            (1e-9, 3.0, Is::Out),
            (-1e-9, 3.0, Is::Out),
            (std::f64::consts::PI, 3.0, Is::In),
            (1.0, 3.0, Is::Out),
            (1.1, 3.0, Is::In),
        ] {
            let p = at(angle, z);
            assert_eq!(is(d.locate(p)), want, "angle {angle}, z {z}");
            if want != Is::On {
                let inside = (cf.spec.inside)(b.pose.to_local(p));
                assert_eq!(inside, want == Is::In, "oracle at angle {angle}, z {z}");
            }
        }
    });
}

#[test]
fn faces_read_their_outward_normals_from_the_model() {
    // A cylinder hole's face points into the hole, against its surface.
    one_face("box - cylinder", "hole", |_, _, d| {
        let uv = Vector2::new(0.3, 0.0);
        let p = d.eval(uv);
        let axis = Point3::new(0.5, 0.25, p.z);
        let out = d.outward(uv);
        assert!(d.reversed(), "the hole's face is reversed");
        assert!(
            out.dot(&(axis - p)) > 0.0,
            "the hole's outward normal points to its axis"
        );
    });
    one_face("cylinder", "cylinder side", |_, _, d| {
        assert!(!d.reversed());
        let uv = Vector2::new(0.3, 1.0);
        let p = d.eval(uv);
        assert!(d.outward(uv).dot(&Vector3::new(p.x, p.y, 0.0)) > 0.0);
    });
}

#[test]
fn a_boundary_passing_a_hair_beside_a_pole() {
    use geometry_engine::math::Matrix4;
    use geometry_engine::operations::transform::{transform_solid, TransformOptions};
    use geometry_engine::operations::{boolean_operation, BooleanOp, BooleanOptions};
    use geometry_engine::primitives::topology_builder::{GeometryId, TopologyBuilder};
    // A sphere r 2 less the half space x < -c: the cut circle passes c from
    // both poles, on the side away from the face, so near each pole its
    // image swings through half a turn of u within a stretch of about c.
    let (r, c) = (2.0, 1e-3);
    let mut m = BRepModel::new();
    let sid = |g: GeometryId| match g {
        GeometryId::Solid(id) => id,
        o => panic!("{o:?}"),
    };
    let sp = sid(TopologyBuilder::new(&mut m)
        .create_sphere_3d(Point3::ORIGIN, r)
        .unwrap());
    let hb = sid(TopologyBuilder::new(&mut m)
        .create_box_3d(6.0, 6.0, 6.0)
        .unwrap());
    transform_solid(
        &mut m,
        hb,
        Matrix4::from_translation(&Vector3::new(-3.0 - c, 0.0, 0.0)),
        TransformOptions::default(),
    )
    .unwrap();
    let res = boolean_operation(
        &mut m,
        sp,
        hb,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap();
    let face = domain_cases::solid_faces(&m, res)
        .into_iter()
        .find(|&f| {
            let s = m.faces.get(f).unwrap().surface_id;
            m.surfaces.get(s).unwrap().type_name() == "Sphere"
        })
        .unwrap();
    let d = face_domain(&m, face).expect("domain");
    let area = green_area(&d);
    let want = 2.0 * std::f64::consts::PI * r * (r + c);
    assert!(
        ((area - want) / want).abs() <= 1e-9,
        "area {area} against {want}"
    );
    for pole in [Point3::new(0.0, 0.0, r), Point3::new(0.0, 0.0, -r)] {
        assert_eq!(is(d.locate(pole)), Is::In, "the pole {pole:?}");
        for (x, want) in [(-0.5 * c, Is::In), (-2.0 * c, Is::Out), (0.5 * c, Is::In)] {
            let p = onto(&d, pole + Vector3::new(x, 1e-5, 0.0));
            assert_eq!(is(d.locate(p)), want, "beside the pole {pole:?} at x {x}");
        }
    }
}

/// The area of the ball of radius `r` over `x0..x1` by `y0..y1`.
fn area_over(r: f64, [x0, x1, y0, y1]: [f64; 4]) -> f64 {
    let (n, w) = gauss16();
    let (hx, hy) = (0.5 * (x1 - x0), 0.5 * (y1 - y0));
    let mut sum = 0.0;
    for (a, wa) in n.iter().zip(&w) {
        for (b, wb) in n.iter().zip(&w) {
            let (x, y) = (x0 + hx * (1.0 + a), y0 + hy * (1.0 + b));
            sum += wa * wb * hx * hy * r / (r * r - x * x - y * y).sqrt();
        }
    }
    sum
}

/// A patch of a ball with a corner at the ball's pole, of a quarter turn, a
/// half turn and three quarters: its boundary comes to the pole at one angle
/// and leaves at another, wherever round it the loop is begun.
#[test]
fn a_patch_with_a_corner_at_a_pole_holds_what_lies_beside_the_pole() {
    use geometry_engine::math::Matrix4;
    use geometry_engine::operations::boolean_general::boolean;
    use geometry_engine::operations::transform::{transform_solid, TransformOptions};
    use geometry_engine::operations::{BooleanOp, BooleanOptions};
    use geometry_engine::primitives::curve::ParameterRange;
    use geometry_engine::primitives::topology_builder::{GeometryId, TopologyBuilder};
    let (r, a, b) = (3.0, 1.2, 0.9);
    let pole = Point3::new(0.0, 0.0, r);
    let sid = |g: GeometryId| match g {
        GeometryId::Solid(id) => id,
        o => panic!("{o:?}"),
    };
    let post = |m: &mut BRepModel, [x0, x1, y0, y1]: [f64; 4]| {
        let made = TopologyBuilder::new(m).create_box_3d(x1 - x0, y1 - y0, 6.0);
        let id = sid(made.unwrap());
        let to = Vector3::new(0.5 * (x0 + x1), 0.5 * (y0 + y1), 4.0);
        let to = Matrix4::from_translation(&to);
        transform_solid(m, id, to, TransformOptions::default()).unwrap();
        id
    };
    let quarter = [-a, 0.0, -b, 0.0];
    for (keep, less) in [
        ([0.0, a, 0.0, b], None),
        ([-a, a, 0.0, b], None),
        ([-a, a, -b, b], Some(quarter)),
    ] {
        let mut m = BRepModel::new();
        let ball = sid(TopologyBuilder::new(&mut m)
            .create_sphere_3d(Point3::ORIGIN, r)
            .unwrap());
        let tool = post(&mut m, keep);
        let options = BooleanOptions::default;
        let mut got = boolean(&mut m, ball, tool, BooleanOp::Intersection, options()).unwrap();
        if let Some(less) = less {
            let tool = post(&mut m, less);
            got = boolean(&mut m, got, tool, BooleanOp::Difference, options()).unwrap();
        }
        let face = domain_cases::solid_faces(&m, got)
            .into_iter()
            .find(|&f| {
                let s = m.faces.get(f).unwrap().surface_id;
                m.surfaces.get(s).unwrap().type_name() == "Sphere"
            })
            .unwrap();
        let lid = m.faces.get(face).unwrap().outer_loop;
        // An edge that runs through the pole, in two there.
        let edges = m.loops.get(lid).unwrap().edges.clone();
        for (k, &eid) in edges.iter().enumerate() {
            let e = m.edges.get(eid).unwrap().clone();
            let (t0, t1) = (e.param_range.start, e.param_range.end);
            let mid = 0.5 * (t0 + t1);
            let at = m.curves.get(e.curve_id).unwrap().point_at(mid).unwrap();
            if at.distance(&pole) > 1e-9 {
                continue;
            }
            let v = m.vertices.add(pole.x, pole.y, pole.z);
            let (mut one, mut two) = (e.clone(), e.clone());
            one.param_range = ParameterRange::new(t0, mid);
            two.param_range = ParameterRange::new(mid, t1);
            if e.orientation.is_forward() {
                (one.end_vertex, two.start_vertex) = (v, v);
            } else {
                (one.start_vertex, two.end_vertex) = (v, v);
            }
            let (one, two) = (m.edges.add(one), m.edges.add(two));
            let lp = m.loops.get_mut(lid).unwrap();
            let along = lp.orientations[k] == e.orientation.is_forward();
            let pair = if along { [one, two] } else { [two, one] };
            lp.edges.splice(k..=k, pair);
            lp.orientations.insert(k, lp.orientations[k]);
            break;
        }
        let want = area_over(r, keep) - less.map_or(0.0, |l| area_over(r, l));
        let n = m.loops.get(lid).unwrap().edges.len();
        for turn in 0..n {
            let what = format!("{keep:?} begun at {turn}");
            let d = face_domain(&m, face).expect("domain");
            let area = green_area(&d);
            assert!(
                ((area - want) / want).abs() < 1e-9,
                "{what}: {area} for {want}"
            );
            for near in [1e-3, 0.1, 0.7] {
                for k in 0..16 {
                    let (s, c) = ((k as f64 + 0.5) * std::f64::consts::PI / 8.0).sin_cos();
                    let (x, y) = (near * c, near * s);
                    let holds = |[x0, x1, y0, y1]: [f64; 4]| x0 < x && x < x1 && y0 < y && y < y1;
                    let inside = holds(keep) && !less.is_some_and(holds);
                    let p = Point3::new(x, y, (r * r - x * x - y * y).sqrt());
                    let want = if inside { Is::In } else { Is::Out };
                    assert_eq!(is(d.locate(p)), want, "{what}: {p:?}");
                }
            }
            let lp = m.loops.get_mut(lid).unwrap();
            lp.edges.rotate_left(1);
            lp.orientations.rotate_left(1);
        }
    }
}

// ------------------------------------------------------------- split curves

mod split_curves {
    use super::L;
    use geometry_engine::math::{Point3, Vector3};
    use geometry_engine::operations::boolean_general::split::{
        split_curves, BaseCurve, Origin, Split,
    };
    use geometry_engine::operations::boolean_general::VertexPool;
    use geometry_engine::primitives::curve::{Circle, Curve, Line, Polyline};

    fn line(a: [f64; 3], b: [f64; 3]) -> Line {
        Line::new(Point3::new(a[0], a[1], a[2]), Point3::new(b[0], b[1], b[2]))
    }

    fn edge<'a>(c: &'a dyn Curve, ends: (usize, usize), id: u32) -> BaseCurve<'a> {
        BaseCurve {
            curve: c,
            range: (0.0, 1.0),
            closed: false,
            ends: Some(ends),
            tol: L,
            origin: Origin::Edge(id),
        }
    }

    fn ends_of(s: &Split, base: usize) -> Vec<(usize, usize)> {
        s.of_base[base]
            .iter()
            .map(|&i| s.pieces[i].ends.unwrap())
            .collect()
    }

    #[test]
    fn known_vertices_at_known_parameters_cut_a_line_and_a_circle() {
        let mut pool = VertexPool::new(L).unwrap();
        let ln = line([0.0, 0.0, 0.0], [10.0, 0.0, 0.0]);
        let a = pool.vertex(Point3::new(0.0, 0.0, 0.0)).unwrap();
        let b = pool.vertex(Point3::new(10.0, 0.0, 0.0)).unwrap();
        let m1 = pool.vertex(Point3::new(7.0, 0.0, 0.0)).unwrap();
        let m0 = pool.vertex(Point3::new(2.5, 0.0, 0.0)).unwrap();
        // Off the line by far more than the tolerance: not a cut.
        pool.vertex(Point3::new(5.0, 1e-5, 0.0)).unwrap();
        let s = split_curves(&[edge(&ln, (a, b), 1)], &mut pool).unwrap();
        assert_eq!(ends_of(&s, 0), vec![(a, m0), (m0, m1), (m1, b)]);
        let ranges: Vec<(f64, f64)> = s.of_base[0].iter().map(|&i| s.pieces[i].range).collect();
        for (got, want) in ranges.iter().zip([(0.0, 0.25), (0.25, 0.7), (0.7, 1.0)]) {
            assert!(
                (got.0 - want.0).abs() < 1e-12 && (got.1 - want.1).abs() < 1e-12,
                "{got:?}"
            );
        }
        // A closed circle edge from its seam vertex, cut at a quarter and a
        // half turn.
        let c = Circle::new(Point3::new(0.0, 0.0, 1.0), Vector3::Z, 2.0).unwrap();
        let at = |t: f64| c.point_at(t).unwrap();
        let v = pool.vertex(at(0.0)).unwrap();
        let q1 = pool.vertex(at(0.5)).unwrap();
        let q0 = pool.vertex(at(0.25)).unwrap();
        let base = BaseCurve {
            curve: &c,
            range: (0.0, 1.0),
            closed: true,
            ends: Some((v, v)),
            tol: L,
            origin: Origin::Edge(2),
        };
        let s = split_curves(&[base], &mut pool).unwrap();
        assert_eq!(ends_of(&s, 0), vec![(v, q0), (q0, q1), (q1, v)]);
        let r: Vec<(f64, f64)> = s.of_base[0].iter().map(|&i| s.pieces[i].range).collect();
        assert!(
            (r[0].1 - 0.25).abs() < 1e-12 && (r[1].1 - 0.5).abs() < 1e-12,
            "{r:?}"
        );
    }

    #[test]
    fn a_vertex_just_off_the_curve_grows_its_tolerance() {
        // The curve carries a tolerance of 1e-6 (an input's): an exact vertex
        // 5e-7 off it lies on it, and must grow to hold the piece's end.
        let mut pool = VertexPool::new(1e-6).unwrap();
        let ln = line([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
        let a = pool.vertex(Point3::new(0.0, 0.0, 0.0)).unwrap();
        let b = pool.vertex(Point3::new(4.0, 0.0, 0.0)).unwrap();
        let near = pool.vertex(Point3::new(1.0, 5e-7, 0.0)).unwrap();
        let far = pool.vertex(Point3::new(3.0, 2e-6, 0.0)).unwrap();
        let mut base = edge(&ln, (a, b), 1);
        base.tol = 1e-6;
        let s = split_curves(&[base], &mut pool).unwrap();
        assert_eq!(ends_of(&s, 0), vec![(a, near), (near, b)]);
        let grown = pool.tolerance(near).unwrap();
        assert!((grown - 5e-7).abs() < 1e-15, "the vertex grew to {grown:e}");
        assert_eq!(
            pool.tolerance(far),
            Some(L),
            "a vertex off the curve keeps its tolerance"
        );
        assert_eq!(pool.tolerance(a), Some(L));
    }

    #[test]
    fn two_overlapping_edges_are_one_piece_with_both_origins() {
        let mut pool = VertexPool::new(L).unwrap();
        let p = |x: f64| Point3::new(x, 1.0, -2.0);
        let (v0, v1, v2, v3) = (
            pool.vertex(p(0.0)).unwrap(),
            pool.vertex(p(3.0)).unwrap(),
            pool.vertex(p(1.0)).unwrap(),
            pool.vertex(p(5.0)).unwrap(),
        );
        let a = line([0.0, 1.0, -2.0], [3.0, 1.0, -2.0]);
        let b = line([1.0, 1.0, -2.0], [5.0, 1.0, -2.0]);
        let s = split_curves(&[edge(&a, (v0, v1), 7), edge(&b, (v2, v3), 9)], &mut pool).unwrap();
        assert_eq!(ends_of(&s, 0), vec![(v0, v2), (v2, v1)]);
        assert_eq!(ends_of(&s, 1), vec![(v2, v1), (v1, v3)]);
        // The shared stretch is one piece, kept from the first edge.
        assert_eq!(s.of_base[0][1], s.of_base[1][0]);
        let shared = &s.pieces[s.of_base[0][1]];
        assert_eq!(shared.origins, vec![Origin::Edge(7), Origin::Edge(9)]);
        assert_eq!(shared.base, 0);
        assert_eq!(s.pieces.len(), 3);
        // An intersection branch along the same stretch joins it, after the
        // edges.
        let c = line([3.0, 1.0, -2.0], [1.0, 1.0, -2.0]);
        let branch = BaseCurve {
            curve: &c,
            range: (0.0, 1.0),
            closed: false,
            ends: Some((v1, v2)),
            tol: L,
            origin: Origin::Branch(0),
        };
        let s = split_curves(
            &[branch, edge(&a, (v0, v1), 7), edge(&b, (v2, v3), 9)],
            &mut pool,
        )
        .unwrap();
        let shared = &s.pieces[s.of_base[0][0]];
        assert_eq!(
            shared.origins,
            vec![Origin::Edge(7), Origin::Edge(9), Origin::Branch(0)]
        );
        assert_eq!(shared.base, 1, "the edge's piece is kept over the branch's");
    }

    fn closed_branch(c: &Circle) -> BaseCurve<'_> {
        BaseCurve {
            curve: c,
            range: (0.0, 1.0),
            closed: true,
            ends: None,
            tol: L,
            origin: Origin::Branch(3),
        }
    }

    #[test]
    fn a_closed_circle_stays_whole_or_starts_at_its_one_vertex() {
        let c = Circle::new(Point3::new(1.0, 2.0, 3.0), Vector3::new(1.0, 1.0, 0.0), 1.5).unwrap();
        // No vertex on it: one whole closed piece with no ends.
        let mut pool = VertexPool::new(L).unwrap();
        pool.vertex(Point3::new(9.0, 9.0, 9.0)).unwrap();
        let s = split_curves(&[closed_branch(&c)], &mut pool).unwrap();
        assert_eq!(s.pieces.len(), 1);
        assert_eq!(s.pieces[0].ends, None);
        assert_eq!(s.pieces[0].range, (0.0, 1.0));
        // One vertex at 0.4 of the way round: one piece from it, round, back
        // to it.
        let v = pool.vertex(c.point_at(0.4).unwrap()).unwrap();
        let s = split_curves(&[closed_branch(&c)], &mut pool).unwrap();
        assert_eq!(s.pieces.len(), 1);
        let p = &s.pieces[0];
        assert_eq!(p.ends, Some((v, v)));
        assert!(
            (p.range.0 - 0.4).abs() < 1e-9 && (p.range.1 - 1.4).abs() < 1e-9,
            "{:?}",
            p.range
        );
        let b = closed_branch(&c);
        let mid = c.point_at(p.wrap(&b, 0.9)).unwrap();
        assert!(mid.distance(&c.point_at(0.9).unwrap()) < 1e-12);
        assert!((p.wrap(&b, 1.2) - 0.2).abs() < 1e-12);
    }

    /// A figure eight in the plane z = 0, from the origin round through
    /// (2, 2), (2, 0), (0, 2) and back: its first and third segments cross at
    /// (1, 1), at t = 1/8 and t = 5/8 (a polyline's parameter runs over its
    /// four segments in quarters).
    ///
    /// The general boolean's own intersection never hands the stage such a
    /// branch: Viviani's curve (a sphere r 2 and a cylinder r 1 through its
    /// centre's axis at x = 1) comes back as four open branches cut at its
    /// node, and two equal cylinders crossing at right angles as two ellipses,
    /// each through each touching point once (logs/probe_fig8.log). A curve
    /// that crosses itself comes from the model's own edges, or from branches
    /// P3c joins.
    fn figure_eight() -> Polyline {
        Polyline::new(vec![
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(2.0, 2.0, 0.0),
            Point3::new(2.0, 0.0, 0.0),
            Point3::new(0.0, 2.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
        ])
        .unwrap()
    }

    fn ranges(s: &Split, base: usize) -> Vec<(f64, f64)> {
        s.of_base[base].iter().map(|&i| s.pieces[i].range).collect()
    }

    fn same_ranges(got: &[(f64, f64)], want: &[(f64, f64)]) -> bool {
        got.len() == want.len()
            && got
                .iter()
                .zip(want)
                .all(|(g, w)| (g.0 - w.0).abs() < 1e-12 && (g.1 - w.1).abs() < 1e-12)
    }

    #[test]
    fn a_curve_crossing_itself_is_cut_twice_at_the_crossing() {
        let eight = figure_eight();
        let mut pool = VertexPool::new(L).unwrap();
        let start = pool.vertex(Point3::new(0.0, 0.0, 0.0)).unwrap();
        let node = pool.vertex(Point3::new(1.0, 1.0, 0.0)).unwrap();
        // As a closed edge from its vertex at the origin: three pieces, the
        // middle one the loop from the node back to it.
        let edge = BaseCurve {
            curve: &eight,
            range: (0.0, 1.0),
            closed: true,
            ends: Some((start, start)),
            tol: L,
            origin: Origin::Edge(4),
        };
        let s = split_curves(&[edge], &mut pool).unwrap();
        assert_eq!(
            ends_of(&s, 0),
            vec![(start, node), (node, node), (node, start)]
        );
        let r = ranges(&s, 0);
        assert!(
            same_ranges(&r, &[(0.0, 0.125), (0.125, 0.625), (0.625, 1.0)]),
            "{r:?}"
        );
        // As a closed branch with no vertex of its own (none at the origin
        // either): two loops, each from the node round to it, the second
        // running on past the range's end.
        let mut pool = VertexPool::new(L).unwrap();
        let node = pool.vertex(Point3::new(1.0, 1.0, 0.0)).unwrap();
        let branch = BaseCurve {
            ends: None,
            origin: Origin::Branch(1),
            ..edge
        };
        let s = split_curves(&[branch], &mut pool).unwrap();
        assert_eq!(ends_of(&s, 0), vec![(node, node), (node, node)]);
        let r = ranges(&s, 0);
        assert!(same_ranges(&r, &[(0.125, 0.625), (0.625, 1.125)]), "{r:?}");
    }

    /// The corner path: an open branch with no end vertices, traced through a
    /// sharp tip at the origin, starts and ends there. Its nearest pass of the
    /// tip's vertex is at one end of its range; the other end, which lies at
    /// the range's limit, counts only because the curve turns a corner there.
    #[test]
    fn a_loop_through_a_sharp_tip_starts_and_ends_there() {
        let tip = Polyline::new(vec![
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(2.0, 1.0, 0.0),
            Point3::new(2.0, -1.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
        ])
        .unwrap();
        let mut pool = VertexPool::new(L).unwrap();
        let v = pool.vertex(Point3::new(0.0, 0.0, 0.0)).unwrap();
        pool.vertex(Point3::new(5.0, 5.0, 5.0)).unwrap();
        let branch = BaseCurve {
            curve: &tip,
            range: (0.0, 1.0),
            closed: false,
            ends: None,
            tol: L,
            origin: Origin::Branch(0),
        };
        let s = split_curves(&[branch], &mut pool).unwrap();
        assert_eq!(
            ends_of(&s, 0),
            vec![(v, v)],
            "one piece, from the tip back to it"
        );
        let r = ranges(&s, 0);
        assert!(same_ranges(&r, &[(0.0, 1.0)]), "{r:?}");
    }

    #[test]
    fn the_split_is_deterministic() {
        let run = || {
            let mut pool = VertexPool::new(L).unwrap();
            let pts = [
                [0.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [3.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                // 1.03e-7 from the last, but 5e-8 along the line: one place
                // on it.
                [2.0 + 5e-8, 9e-8, 0.0],
            ];
            let ids: Vec<usize> = pts
                .iter()
                .map(|p| pool.vertex(Point3::new(p[0], p[1], p[2])).unwrap())
                .collect();
            let a = line([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
            let b = line([1.0, 0.0, 0.0], [3.0, 0.0, 0.0]);
            let s = split_curves(
                &[edge(&a, (ids[0], ids[1]), 1), edge(&b, (ids[2], ids[3]), 2)],
                &mut pool,
            )
            .unwrap();
            assert_eq!(
                ends_of(&s, 0).len(),
                4,
                "two vertices a hair apart along the line are one: {:?}",
                ends_of(&s, 0)
            );
            let tols: Vec<f64> = (0..pool.len())
                .map(|i| pool.tolerance(i).unwrap())
                .collect();
            format!("{s:?} {tols:?}")
        };
        let first = run();
        for _ in 0..5 {
            assert_eq!(run(), first);
        }
    }
}

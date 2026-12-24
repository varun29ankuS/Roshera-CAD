// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Phase P3d6-G: operands that touch, or nearly touch, in the general
//! boolean, judged as the suite judges a result: the certificate's solidity
//! flags, the exact boundary integral labelled so, volume and area to 1e-9
//! of closed forms computed here, and the bodies and voids the peer-body
//! contract lays out. A result that touches itself or whose bodies touch is
//! valid: what these tests exercise is as much the readers of a contact (the
//! point query, the certificate, the sphere mesher) as the boolean.
//!
//! Every case runs unrotated (the operands axis-aligned, as the suite places
//! them) and turned about a direction off every axis.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::{self, probe_write, GeneralBooleanError};
use geometry_engine::operations::recorder::{OperationRecorder, RecordedOperation, RecorderError};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::shell::ShellId;
use geometry_engine::primitives::solid::{Exactness, MassPropMethod, MassPropertiesMethod};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::point::{self, classify_point, BoundaryIndex, PointClass};
use geometry_engine::tessellation::{tessellate_solid, TessellationParams};

use BooleanOp::{Difference as Diff, Intersection as Inter, Union};

/// The poses the whole configuration is placed in.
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

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// Which side of one shell `p` lies on.
fn side_of_shell(m: &BRepModel, shell: ShellId, p: Point3, tol: f64) -> Option<bool> {
    point::side_of_shell(shell, &BoundaryIndex::over_shells(m, &[shell]), p, tol)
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

/// The cylinder of radius `r` along z from `base` up `h`, placed by `pose`.
fn cylinder(m: &mut BRepModel, pose: Matrix4, base: Point3, r: f64, h: f64) -> u32 {
    let id = solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(base, Vector3::Z, r, h)
            .unwrap(),
    );
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

/// The ball of radius `r` about `c`, placed by `pose`.
fn ball(m: &mut BRepModel, pose: Matrix4, c: Point3, r: f64) -> u32 {
    let id = solid(TopologyBuilder::new(m).create_sphere_3d(c, r).unwrap());
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

/// What a result must be.
struct Want {
    volume: f64,
    area: f64,
    bodies: usize,
    voids: usize,
}

/// What the certificate says of the result a refusal withheld.
fn why(make: &dyn Fn(&mut BRepModel) -> (u32, u32), op: BooleanOp) -> String {
    let mut m = BRepModel::new();
    let (a, b) = make(&mut m);
    match probe_write::unchecked(&mut m, a, b, op) {
        Ok(id) => format!("{:?}", m.certify_solid(id).errors),
        Err(e) => format!("not built: {e}"),
    }
}

/// `op` of the operands `make` builds, in a fresh model: the result checked
/// against `want`, or `None` where the result must be empty.
fn check(
    name: &str,
    make: &dyn Fn(&mut BRepModel) -> (u32, u32),
    op: BooleanOp,
    want: Option<Want>,
    failures: &mut Vec<String>,
) {
    let mut m = BRepModel::new();
    let (a, b) = make(&mut m);
    let r = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default());
    let Some(want) = want else {
        if !matches!(r, Err(GeneralBooleanError::EmptyResult)) {
            failures.push(format!("{name} {op:?}: want the empty solid, got {r:?}"));
        }
        return;
    };
    let id = match r {
        Ok(id) => id,
        Err(e) => {
            failures.push(format!("{name} {op:?}: refused: {e} {}", why(make, op)));
            return;
        }
    };
    let c = m.certify_solid(id);
    let flags = [
        (c.brep_valid, "B-rep validation failed"),
        (c.watertight, "not watertight"),
        (c.manifold, "not manifold"),
        (c.oriented, "inconsistently oriented"),
        (c.shells_outward, "a shell faces inward"),
        (c.self_intersection_free, "self-intersecting"),
        (c.topology.consistent.is_sound(), "topology inconsistent"),
    ];
    for (ok, what) in flags {
        if !ok {
            failures.push(format!("{name} {op:?}: {what} {:?}", c.errors));
        }
    }
    let s = m.solids.get(id).unwrap();
    let (bodies, voids) = (1 + s.peer_shells.len(), s.inner_shells.len());
    if (bodies, voids) != (want.bodies, want.voids) {
        failures.push(format!(
            "{name} {op:?}: {bodies} bodies and {voids} voids, want {} and {}",
            want.bodies, want.voids
        ));
    }
    let Some(r) = m.mass_properties_for(id) else {
        failures.push(format!("{name} {op:?}: not measured"));
        return;
    };
    // The exact boundary integral, or (a result of planes alone) the exact
    // polyhedron sum: never the mesh.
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
        failures.push(format!(
            "{name} {op:?}: measured by {:?} ({:?}), not the exact boundary integral",
            r.method, r.provenance.volume
        ));
    }
    // Relative, with a floor of 1 mm³ / mm²: a piece a hair thick (the cap
    // a ball pokes out of another by) is held to 1e-9 mm³, the rounding of
    // boundary integrals over parts of a few mm, not to 1e-9 of itself.
    let rel = |got: f64, want: f64| (got - want).abs() / want.abs().max(1.0);
    if rel(r.volume, want.volume) > 1e-9 || rel(r.surface_area, want.area) > 1e-9 {
        failures.push(format!(
            "{name} {op:?}: volume {} want {} (rel {:.2e}), area {} want {} (rel {:.2e})",
            r.volume,
            want.volume,
            rel(r.volume, want.volume),
            r.surface_area,
            want.area,
            rel(r.surface_area, want.area)
        ));
    }
}

fn want(volume: f64, area: f64, bodies: usize, voids: usize) -> Option<Want> {
    Some(Want {
        volume,
        area,
        bodies,
        voids,
    })
}

/// The cylinder of radius `r` along unit `axis` from `base` for `h`, placed
/// by `pose`.
fn rod(m: &mut BRepModel, pose: Matrix4, base: Point3, axis: Vector3, r: f64, h: f64) -> u32 {
    let id = solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(base, axis, r, h)
            .unwrap(),
    );
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

/// `want` for `op` of the operands, both ways round for a difference.
fn all_ops(
    name: &str,
    make: &dyn Fn(&mut BRepModel) -> (u32, u32),
    wants: [Option<Want>; 4],
    failures: &mut Vec<String>,
) {
    let [u, i, ab, ba] = wants;
    check(name, make, Union, u, failures);
    check(name, make, Inter, i, failures);
    check(name, make, Diff, ab, failures);
    let flip = |m: &mut BRepModel| {
        let (a, b) = make(m);
        (b, a)
    };
    check(&format!("{name} (b - a)"), &flip, Diff, ba, failures);
}

fn report(failures: Vec<String>) {
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn cylinder_measure(r: f64, h: f64) -> (f64, f64) {
    (PI * r * r * h, 2.0 * PI * r * (r + h))
}

fn ball_measure(r: f64) -> (f64, f64) {
    (4.0 / 3.0 * PI * r * r * r, 4.0 * PI * r * r)
}

/// Every op of operands that share no volume: two bodies, nothing, and each
/// operand as it was.
fn apart(
    name: &str,
    make: &dyn Fn(&mut BRepModel) -> (u32, u32),
    a: (f64, f64),
    b: (f64, f64),
    failures: &mut Vec<String>,
) {
    all_ops(
        name,
        make,
        [
            want(a.0 + b.0, a.1 + b.1, 2, 0),
            None,
            want(a.0, a.1, 1, 0),
            want(b.0, b.1, 1, 0),
        ],
        failures,
    );
}

/// A rod of radius 4 along x and one of radius 1.5 along y, the second's
/// axis `d` above the first's (the suite's rod-nodes, outer twin).
fn crossed_rods(m: &mut BRepModel, pose: Matrix4, d: f64) -> (u32, u32) {
    (
        rod(m, pose, Point3::new(-4.5, 0.0, 0.0), Vector3::X, 4.0, 9.0),
        rod(m, pose, Point3::new(0.0, -7.0, d), Vector3::Y, 1.5, 14.0),
    )
}

/// Crossed rods a hair clear of touching are apart, however small the hair;
/// ones that overlap by no more than the linear tolerance are taken as
/// touching. Two bodies either way, each measured whole.
#[test]
fn crossed_rods_a_hair_from_touching_outside() {
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        for gap in [
            0.0, 1e-9, 5e-8, 1e-7, 5e-7, 1e-6, 1e-5, 1e-4, -1e-9, -5e-8, -9.9e-8,
        ] {
            let make = move |m: &mut BRepModel| crossed_rods(m, pose, 5.5 + gap);
            apart(
                &format!("rods {gap:e} from touching, {pose_name}"),
                &make,
                cylinder_measure(4.0, 9.0),
                cylinder_measure(1.5, 14.0),
                &mut failures,
            );
        }
    }
    report(failures);
}

/// Every operation recorded on a model.
#[derive(Debug, Default)]
struct Log(std::sync::Mutex<Vec<RecordedOperation>>);

impl OperationRecorder for Log {
    fn record(&self, operation: RecordedOperation) -> Result<(), RecorderError> {
        self.0.lock().unwrap().push(operation);
        Ok(())
    }
}

/// An overlap taken as a contact is said: the recorded operation gives how
/// deep it was and where. One that touches exactly, or stands clear, says
/// nothing of the kind.
#[test]
fn an_overlap_taken_as_a_contact_is_recorded() {
    for (overlap, said) in [(5e-8, true), (0.0, false), (-5e-8, false)] {
        let mut m = BRepModel::new();
        let (a, b) = crossed_rods(&mut m, Matrix4::IDENTITY, 5.5 - overlap);
        let log = std::sync::Arc::new(Log::default());
        m.attach_recorder(Some(log.clone()));
        boolean_general::boolean(&mut m, a, b, Union, BooleanOptions::default()).unwrap();
        let recorded = log.0.lock().unwrap();
        let op = recorded.iter().find(|o| o.kind == "boolean_union").unwrap();
        let taken = op.parameters.get("taken_as_contact");
        assert_eq!(taken.is_some(), said, "overlap {overlap:e}: {taken:?}");
        if let Some(t) = taken {
            let deep = t[0]["overlap_mm"].as_f64().unwrap();
            let at: Vec<f64> = (0..3).map(|k| t[0]["at"][k].as_f64().unwrap()).collect();
            assert!((deep - overlap).abs() < 1e-12, "{deep:e}");
            assert!(at[0].abs() < 1e-9 && at[1].abs() < 1e-9 && (at[2] - 4.0).abs() < 1e-6);
        }
    }
}

/// Balls that overlap by no more than the tolerance are taken as touching,
/// as rods are.
#[test]
fn balls_overlapping_within_the_tolerance_touch() {
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        for overlap in [1e-9, 5e-8, 9.9e-8] {
            let make = move |m: &mut BRepModel| {
                (
                    ball(m, pose, Point3::ORIGIN, 2.0),
                    ball(m, pose, Point3::new(5.0 - overlap, 0.0, 0.0), 3.0),
                )
            };
            apart(
                &format!("balls overlapping by {overlap:e}, {pose_name}"),
                &make,
                ball_measure(2.0),
                ball_measure(3.0),
                &mut failures,
            );
        }
    }
    report(failures);
}

/// Past the tolerance an overlap is no contact: the lens is there, however
/// thin. To first order in its depth `d` it stands on an ellipse of half axes
/// `sqrt(2 * 4 * d)` and `sqrt(2 * 1.5 * d)`, and holds half that times `d`.
#[test]
fn crossed_rods_overlapping_past_the_tolerance_share_a_lens() {
    let mut failures = Vec::new();
    let (a, b) = (cylinder_measure(4.0, 9.0), cylinder_measure(1.5, 14.0));
    for (pose_name, pose) in poses() {
        for overlap in [2e-7, 1e-6, 5e-6] {
            let side = PI * 24f64.sqrt() * overlap;
            let lens = 0.5 * side * overlap;
            let make = move |m: &mut BRepModel| crossed_rods(m, pose, 5.5 - overlap);
            all_ops(
                &format!("rods overlapping by {overlap:e}, {pose_name}"),
                &make,
                [
                    want(a.0 + b.0 - lens, a.1 + b.1 - 2.0 * side, 1, 0),
                    want(lens, 2.0 * side, 1, 0),
                    want(a.0 - lens, a.1, 1, 0),
                    want(b.0 - lens, b.1, 1, 0),
                ],
                &mut failures,
            );
        }
    }
    report(failures);
}

/// The other pairs that can stand outside each other, a hair clear: two
/// balls, a ball beside a rod, two rods side by side (level ends and not).
#[test]
fn balls_and_side_by_side_rods_a_hair_clear() {
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        for gap in [1e-9, 5e-8, 5e-7, 1e-5] {
            let two_balls = move |m: &mut BRepModel| {
                (
                    ball(m, pose, Point3::ORIGIN, 2.0),
                    ball(m, pose, Point3::new(5.0 + gap, 0.0, 0.0), 3.0),
                )
            };
            apart(
                &format!("balls {gap:e} clear, {pose_name}"),
                &two_balls,
                ball_measure(2.0),
                ball_measure(3.0),
                &mut failures,
            );
            let ball_rod = move |m: &mut BRepModel| {
                (
                    ball(m, pose, Point3::new(5.0 + gap, 0.0, 0.0), 3.0),
                    cylinder(m, pose, Point3::new(0.0, 0.0, -6.0), 2.0, 12.0),
                )
            };
            apart(
                &format!("ball {gap:e} clear of a rod, {pose_name}"),
                &ball_rod,
                ball_measure(3.0),
                cylinder_measure(2.0, 12.0),
                &mut failures,
            );
            for (ends, z, h) in [("level", 0.0, 6.0), ("staggered", 1.0, 3.0)] {
                let rods = move |m: &mut BRepModel| {
                    (
                        cylinder(m, pose, Point3::ORIGIN, 2.0, 6.0),
                        cylinder(m, pose, Point3::new(3.5 + gap, 0.0, z), 1.5, h),
                    )
                };
                apart(
                    &format!("rods side by side {gap:e} clear, {ends}, {pose_name}"),
                    &rods,
                    cylinder_measure(2.0, 6.0),
                    cylinder_measure(1.5, h),
                    &mut failures,
                );
            }
        }
    }
    report(failures);
}

/// The thinner band of the suite's circle-contact e04282fb, 0.002 of the
/// ball's radius wide: no point on it is clear enough of its rims to be a pole
/// of the exact integral, which is taken about the band's own axis. In this
/// pose it was refused before; in the axis-aligned one the integral still does
/// not converge, and the union stays refused with that reason, never measured
/// from its mesh.
#[test]
fn a_ball_barely_wider_than_the_rod_round_it() {
    let (r, big, h) = (3.2448608126391614_f64, 3.2448672354013297_f64, 10.0);
    let z = (big * big - r * r).sqrt();
    let (vc, ac) = cap(big, big - z);
    let ((va, sa), (vb, sb)) = (cylinder_measure(r, h), ball_measure(big));
    let shared = PI * r * r * 2.0 * z + 2.0 * vc;
    let area = sa - 2.0 * PI * r * 2.0 * z + sb - 2.0 * ac;
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                cylinder(m, pose, Point3::new(0.0, 0.0, -5.0), r, h),
                ball(m, pose, Point3::ORIGIN, big),
            )
        };
        if pose_name != "turned" {
            let mut m = BRepModel::new();
            let (a, b) = make(&mut m);
            let out = boolean_general::boolean(&mut m, a, b, Union, BooleanOptions::default());
            if matches!(out, Err(GeneralBooleanError::Unmeasured(_))) {
                continue;
            }
        }
        check(
            &format!("ball barely wider than its rod, {pose_name}"),
            &make,
            Union,
            want(va + vb - shared, area, 1, 0),
            &mut failures,
        );
    }
    report(failures);
}

/// Points of a grid over `lo..hi` in the operands' own frame, `n` a side,
/// off every plane of symmetry.
fn grid(lo: [f64; 3], hi: [f64; 3], n: usize) -> Vec<Point3> {
    let at = |k: usize, i: usize| lo[k] + (hi[k] - lo[k]) * (i as f64 + 0.4137) / n as f64;
    let mut out = Vec::with_capacity(n * n * n);
    for i in 0..n {
        for j in 0..n {
            for k in 0..n {
                out.push(Point3::new(at(0, i), at(1, j), at(2, k)));
            }
        }
    }
    out
}

/// The points of `points` the point query places on the wrong side of
/// `solid`, `inside` saying which side each is on in the operands' frame.
fn misplaced(
    m: &BRepModel,
    solid: u32,
    pose: Matrix4,
    points: &[Point3],
    inside: &dyn Fn(Point3) -> bool,
) -> Vec<String> {
    points
        .iter()
        .filter_map(|&q| {
            let got = classify_point(m, solid, pose.transform_point(&q), 1e-6);
            let right = matches!(
                (got, inside(q)),
                (PointClass::Inside, true) | (PointClass::Outside, false) | (PointClass::On, _)
            );
            (!right).then(|| format!("{q:?} read {got:?}, inside is {}", inside(q)))
        })
        .collect()
}

/// One half of a rod less an equal rod crossing it square. The half runs out
/// at two points to a tip, a cusp: the two rods' surfaces are tangent there
/// and the material between them has no angle at all. A tip is the nearest
/// boundary point of a whole region of space, and the angle-weighted normals
/// cancel at it: the query read their rounding noise and answered at random.
#[test]
fn points_nearest_a_cusp_are_placed_right() {
    let (r, h) = (2.0, 8.0);
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        for (name, flip) in [("a - b", false), ("b - a", true)] {
            let mut m = BRepModel::new();
            let a = cylinder(&mut m, pose, Point3::new(0.0, 0.0, -4.0), r, h);
            let b = rod(&mut m, pose, Point3::new(-4.0, 0.0, 0.0), Vector3::X, r, h);
            let (x, y) = if flip { (b, a) } else { (a, b) };
            let both = probe_write::unchecked(&mut m, x, y, Diff).unwrap();
            let shells = {
                let s = m.solids.get(both).unwrap();
                assert_eq!((s.peer_shells.len(), s.inner_shells.len()), (1, 0));
                s.all_shells()
            };
            let in_a = |q: Point3| q.x * q.x + q.y * q.y < r * r && q.z.abs() < 4.0;
            let in_b = |q: Point3| q.z * q.z + q.y * q.y < r * r && q.x.abs() < 4.0;
            let far = pose.transform_point(&Point3::new(31.0, 17.0, 23.0));
            for shell in shells {
                let outside = side_of_shell(&m, shell, far, 1e-6).unwrap();
                // Which half it is: the one its own end's middle is in.
                let probe = |s: f64| {
                    if flip {
                        Point3::new(s, 0.0, 0.0)
                    } else {
                        Point3::new(0.0, 0.0, s)
                    }
                };
                let holds = |q: Point3| {
                    side_of_shell(&m, shell, pose.transform_point(&q), 1e-6).map(|s| s != outside)
                };
                let sign = if holds(probe(3.5)) == Some(true) {
                    1.0
                } else {
                    -1.0
                };
                let inside = |q: Point3| {
                    if flip {
                        in_b(q) && !in_a(q) && q.x * sign > 0.0
                    } else {
                        in_a(q) && !in_b(q) && q.z * sign > 0.0
                    }
                };
                let points = grid([-4.5, -3.5, -4.5], [4.5, 3.5, 4.5], 14);
                let wrong: Vec<Point3> = points
                    .iter()
                    .copied()
                    .filter(|&q| holds(q).is_some_and(|got| got != inside(q)))
                    .collect();
                let undecided: Vec<&Point3> =
                    points.iter().filter(|&&q| holds(q).is_none()).collect();
                if !wrong.is_empty() || !undecided.is_empty() {
                    failures.push(format!(
                        "{name}, half {sign}, {pose_name}: {} of {} points wrong, {} undecided, first {:?} {:?}",
                        wrong.len(),
                        points.len(),
                        undecided.len(),
                        wrong.first(),
                        undecided.iter().take(4).collect::<Vec<_>>()
                    ));
                }
            }
        }
    }
    report(failures);
}

/// A cusp along an edge: a rod with a bore touching its wall from inside,
/// halved by a plane through the line of contact. The half's wall runs out to
/// nothing along that line.
#[test]
fn points_nearest_a_cusp_edge_are_placed_right() {
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let mut m = BRepModel::new();
        let a = cylinder(&mut m, pose, Point3::ORIGIN, 3.0, 5.0);
        let below = boxed(&mut m, pose, [-9.0, -9.0, -1.0], [9.0, 0.0, 6.0]);
        let half =
            boolean_general::boolean(&mut m, a, below, Diff, BooleanOptions::default()).unwrap();
        let bore = cylinder(&mut m, pose, Point3::new(1.0, 0.0, -1.0), 2.0, 7.0);
        let id = probe_write::unchecked(&mut m, half, bore, Diff).unwrap();
        let inside = |q: Point3| {
            q.x * q.x + q.y * q.y < 9.0
                && q.y > 0.0
                && (q.x - 1.0).powi(2) + q.y * q.y > 4.0
                && q.z > 0.0
                && q.z < 5.0
        };
        let points = grid([-4.0, -4.0, -1.0], [6.0, 4.0, 6.0], 14);
        let wrong = misplaced(&m, id, pose, &points, &inside);
        if !wrong.is_empty() {
            failures.push(format!(
                "{pose_name}: {} of {} points, first {}",
                wrong.len(),
                points.len(),
                wrong[0]
            ));
        }
    }
    report(failures);
}

/// The cap of height `h` of a ball of radius `r`: its volume and its curved
/// area.
fn cap(r: f64, h: f64) -> (f64, f64) {
    (PI * h * h * (3.0 * r - h) / 3.0, 2.0 * PI * r * h)
}

/// Two balls, all but one inside the other: the suite's
/// spheres-nearly-touching 82cdb3f8 (a lens 0.0037 wide pokes out) and
/// 13159dcd (they overlap in one as thin).
#[test]
fn balls_that_share_a_thin_lens() {
    let mut failures = Vec::new();
    for (name, ra, rb, d) in [
        (
            "82cdb3f8",
            7.436171622776866,
            7.256412572077394,
            0.17983161482519272,
        ),
        (
            "13159dcd",
            7.35569121055311,
            5.3170551292755235,
            12.672693169277341,
        ),
        ("inside", 7.4, 7.2, 0.200_1),
        ("outside", 7.3, 5.3, 12.599_9),
    ] {
        // The cut circle's plane, from the first centre.
        let x0 = (ra * ra - rb * rb + d * d) / (2.0 * d);
        let rho2 = ra * ra - x0 * x0;
        assert!(rho2 > 0.0, "{name}: the balls do not cross");
        // Heights from the circle: the first ball's cap beyond it, and the
        // second's cap on the near side of it.
        let ha = rho2 / (ra + x0);
        let near = x0 - d;
        let hb = if near > 0.0 {
            2.0 * rb - rho2 / (rb + near)
        } else {
            rho2 / (rb - near)
        };
        let (va, aa) = cap(ra, ha);
        let (vb, ab) = cap(rb, hb);
        let (whole_a, whole_b) = (ball_measure(ra), ball_measure(rb));
        let (v, s) = (va + vb, aa + ab);
        for (pose_name, pose) in poses() {
            let make = move |m: &mut BRepModel| {
                (
                    ball(m, pose, Point3::ORIGIN, ra),
                    ball(m, pose, Point3::new(d, 0.0, 0.0), rb),
                )
            };
            all_ops(
                &format!("balls {name}, {pose_name}"),
                &make,
                [
                    want(whole_a.0 + whole_b.0 - v, whole_a.1 + whole_b.1 - s, 1, 0),
                    want(v, s, 1, 0),
                    want(whole_a.0 - v, whole_a.1 - aa + ab, 1, 0),
                    want(whole_b.0 - v, whole_b.1 - ab + aa, 1, 0),
                ],
                &mut failures,
            );
        }
    }
    report(failures);
}

/// A ball of radius 10 and a rod of radius 2 through it 1.5 off its centre
/// (the suite's ball-beside-rod 7bd36997): the ball's pole lies inside the
/// rod. The volumes shared are the suite's closed form.
#[test]
fn a_rod_through_a_ball_over_its_pole() {
    let shared = 245.893_729_464_196;
    let mut failures = Vec::new();
    let (va, _) = ball_measure(10.0);
    let (vb, _) = cylinder_measure(2.0, 26.0);
    for (pose_name, pose) in poses() {
        for (op, flip, volume) in [
            (Union, false, va + vb - shared),
            (Inter, false, shared),
            (Diff, false, va - shared),
            (Diff, true, vb - shared),
        ] {
            let mut m = BRepModel::new();
            let name = format!("{op:?} flip {flip}, {pose_name}");
            let make = |m: &mut BRepModel| {
                let a = ball(m, pose, Point3::ORIGIN, 10.0);
                let b = cylinder(m, pose, Point3::new(1.5, 0.0, -13.0), 2.0, 26.0);
                if flip {
                    (b, a)
                } else {
                    (a, b)
                }
            };
            let (x, y) = make(&mut m);
            match boolean_general::boolean(&mut m, x, y, op, BooleanOptions::default()) {
                Ok(id) => {
                    let got = m.mass_properties_for(id).unwrap().volume;
                    if (got - volume).abs() > 1e-9 * volume {
                        failures.push(format!("{name}: volume {got}, want {volume}"));
                    }
                }
                Err(e) => failures.push(format!("{name}: refused: {e} {}", why(&make, op))),
            }
        }
    }
    report(failures);
}

/// A rod less a ball it runs through: each end's skin is a wall, a flat and
/// the hollow the ball leaves, which holds the ball's pole. Every point is on
/// its right side of each.
#[test]
fn points_round_a_hollow_over_a_pole_are_placed_right() {
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let mut m = BRepModel::new();
        let a = ball(&mut m, pose, Point3::ORIGIN, 10.0);
        let b = cylinder(&mut m, pose, Point3::new(1.5, 0.0, -13.0), 2.0, 26.0);
        let id = probe_write::unchecked(&mut m, b, a, Diff).unwrap();
        let far = pose.transform_point(&Point3::new(61.0, 37.0, 43.0));
        for shell in m.solids.get(id).unwrap().all_shells() {
            let outside = side_of_shell(&m, shell, far, 1e-6).unwrap();
            let holds = |q: Point3| {
                side_of_shell(&m, shell, pose.transform_point(&q), 1e-6).map(|s| s != outside)
            };
            let sign = if holds(Point3::new(1.4, 0.1, 12.0)) == Some(true) {
                1.0
            } else {
                -1.0
            };
            let inside = |q: Point3| {
                (q.x - 1.5).powi(2) + q.y * q.y < 4.0
                    && q.x * q.x + q.y * q.y + q.z * q.z > 100.0
                    && q.z * sign > 0.0
                    && q.z.abs() < 13.0
            };
            let mut points = grid([-3.5, -5.0, -16.0], [6.5, 5.0, 16.0], 12);
            for z in [-13.0, -9.5, 9.5, 13.0] {
                points.push(Point3::new(3.5, 0.0, z));
            }
            let wrong: Vec<Point3> = points
                .iter()
                .copied()
                .filter(|&q| holds(q).is_some_and(|got| got != inside(q)))
                .filter(|q| q.x != 3.5 || q.z * sign < 0.0)
                .collect();
            if !wrong.is_empty() {
                failures.push(format!(
                    "end {sign}, {pose_name}: {} of {} points wrong, {:?}",
                    wrong.len(),
                    points.len(),
                    wrong.iter().take(6).collect::<Vec<_>>()
                ));
            }
        }
    }
    report(failures);
}

/// A rod with a ball on its axis a hair wider than it (the suite's
/// circle-contact 90b0586b): the ball shows as a thin band round the rod.
#[test]
fn a_ball_a_hair_wider_than_the_rod_round_it() {
    let mut failures = Vec::new();
    for (r, big) in [(2.09624083100564, 2.096575546053518), (2.0, 2.01)] {
        let h = 10.0;
        // The band's half height, and what the ball holds within the rod.
        let z = (big * big - r * r as f64).sqrt();
        let (vc, ac) = cap(big, big - z);
        let shared = PI * r * r * 2.0 * z + 2.0 * vc;
        let shared_area = 2.0 * PI * r * 2.0 * z + 2.0 * ac;
        let ((va, sa), (vb, sb)) = (cylinder_measure(r, h), ball_measure(big));
        let band = sb - 2.0 * ac;
        let wall = 2.0 * PI * r * 2.0 * z;
        for (pose_name, pose) in poses() {
            let make = move |m: &mut BRepModel| {
                (
                    cylinder(m, pose, Point3::new(0.0, 0.0, -5.0), r, h),
                    ball(m, pose, Point3::ORIGIN, big),
                )
            };
            all_ops(
                &format!("ball {big} on a rod {r}, {pose_name}"),
                &make,
                [
                    want(va + vb - shared, sa - wall + band, 1, 0),
                    want(shared, shared_area, 1, 0),
                    want(va - shared, sa - wall + 2.0 * ac, 2, 0),
                    want(vb - shared, band + wall, 1, 0),
                ],
                &mut failures,
            );
        }
    }
    report(failures);
}

/// Every face of `solid`'s outer shell seen from its other side.
fn turn_inside_out(m: &mut BRepModel, solid: u32) {
    let shell = m.solids.get(solid).unwrap().outer_shell;
    for f in m.shells.get(shell).unwrap().faces.clone() {
        let face = m.faces.get_mut(f).unwrap();
        face.orientation = face.orientation.flipped();
        let loops: Vec<u32> = std::iter::once(face.outer_loop)
            .chain(face.inner_loops.iter().copied())
            .collect();
        for l in loops {
            let l = m.loops.get_mut(l).unwrap();
            l.edges.reverse();
            l.orientations.reverse();
            l.orientations.iter_mut().for_each(|o| *o = !*o);
        }
    }
    // Through the store's mutable accessor, which drops the certificate.
    let _ = m.solids.get_mut(solid);
}

/// The ring a ball leaves round a rod 0.0003 mm thinner is thinner than its
/// mesh stands off it, so the sign of the mesh's volume says nothing: the
/// ring stands the right way out, and turned inside out it is refused.
#[test]
fn a_ring_thinner_than_its_mesh_is_off_is_told_from_one_inside_out() {
    let (r, big) = (2.09624083100564, 2.096575546053518);
    // A ball with a round hole through its middle holds what a ball as wide
    // as the hole is deep does.
    let z = (big * big - r * r as f64).sqrt();
    let ring = 4.0 / 3.0 * PI * z * z * z;
    for (name, pose) in poses() {
        let mut m = BRepModel::new();
        let rod = cylinder(&mut m, pose, Point3::new(0.0, 0.0, -5.0), r, 10.0);
        let round = ball(&mut m, pose, Point3::ORIGIN, big);
        let id = probe_write::unchecked(&mut m, round, rod, Diff).unwrap();
        let c = m.certify_solid(id);
        assert!(c.shells_outward, "{name}: {:?}", c.misoriented_shells);
        turn_inside_out(&mut m, id);
        let c = m.certify_solid(id);
        assert!(!c.shells_outward, "{name}: inside out, and not refused");
        let got = c.misoriented_shells[0].signed_volume;
        assert!((got + ring).abs() < 1e-9, "{name}: {got}, want {}", -ring);
    }
}

/// The suite's long-chains db49caa9 cut down to what fails: a cube with a
/// smaller one standing half out of its side, against a tilted cube. All
/// faces are planes; the volumes are held by the identities.
#[test]
fn a_tilted_cube_against_two_joined_cubes() {
    let tilt = Matrix4::from_cols(
        Vector3::new(0.6583962478318613, -0.7245065078620925, 0.20397230426310753),
        Vector3::new(0.0, 0.27099777971677047, 0.9625799724638886),
        Vector3::new(
            -0.7526714959668169,
            -0.6337590421083209,
            0.17842392133628704,
        ),
        Vector3::new(-2.218559257388235, 19.86955264403556, -13.556096638175232),
    );
    let small = 4.514018275623664;
    let corner = [17.49795110510736, 0.0423306869196689, 11.94937126481259];
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let make = |m: &mut BRepModel| {
            let a = boxed(m, pose, [0.0; 3], [20.0; 3]);
            let s = boxed(m, pose, corner, corner.map(|x| x + small));
            let a = boolean_general::boolean(m, a, s, Union, BooleanOptions::default()).unwrap();
            let b = boxed(m, pose * tilt, [0.0; 3], [40.0; 3]);
            (a, b)
        };
        let joined = 8000.0 + small.powi(3) - (20.0 - corner[0]) * small * small;
        let mut volume = |op, flip: bool| -> Option<f64> {
            let mut m = BRepModel::new();
            let (a, b) = make(&mut m);
            let (x, y) = if flip { (b, a) } else { (a, b) };
            match boolean_general::boolean(&mut m, x, y, op, BooleanOptions::default()) {
                Ok(id) => Some(m.mass_properties_for(id).unwrap().volume),
                Err(e) => {
                    failures.push(format!("{op:?} flip {flip}, {pose_name}: refused: {e}"));
                    None
                }
            }
        };
        let all = (
            volume(Union, false),
            volume(Inter, false),
            volume(Diff, false),
            volume(Diff, true),
        );
        if let (Some(u), Some(i), Some(ab), Some(ba)) = all {
            for (what, off) in [
                ("union", u + i - joined - 64000.0),
                ("a - b", ab + i - joined),
                ("b - a", ba + i - 64000.0),
            ] {
                if off.abs() > 1e-7 {
                    failures.push(format!("{what}, {pose_name}: off by {off:e}"));
                }
            }
        }
    }
    report(failures);
}

/// Two balls touching at a point, outside each other and one in the other.
#[test]
fn balls_that_touch() {
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let outside = move |m: &mut BRepModel| {
            (
                ball(m, pose, Point3::ORIGIN, 2.0),
                ball(m, pose, Point3::new(5.0, 0.0, 0.0), 3.0),
            )
        };
        apart(
            &format!("balls touching, {pose_name}"),
            &outside,
            ball_measure(2.0),
            ball_measure(3.0),
            &mut failures,
        );
        let inside = move |m: &mut BRepModel| {
            (
                ball(m, pose, Point3::ORIGIN, 3.0),
                ball(m, pose, Point3::new(1.0, 0.0, 0.0), 2.0),
            )
        };
        let ((va, sa), (vb, sb)) = (ball_measure(3.0), ball_measure(2.0));
        all_ops(
            &format!("a ball in a ball against its skin, {pose_name}"),
            &inside,
            [
                want(va, sa, 1, 0),
                want(vb, sb, 1, 0),
                want(va - vb, sa + sb, 1, 1),
                None,
            ],
            &mut failures,
        );
    }
    report(failures);
}

/// A ball in a cube touching its six faces, in a rod touching its wall at a
/// point, and in a rod touching it all
/// round: a void against the skin each time.
#[test]
fn a_ball_that_touches_the_skin_round_it() {
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        type Make = Box<dyn Fn(&mut BRepModel) -> (u32, u32)>;
        let cases: [(&str, Make, (f64, f64), f64); 3] = [
            (
                "in a cube",
                Box::new(move |m| {
                    (
                        boxed(m, pose, [0.0; 3], [10.0; 3]),
                        ball(m, pose, Point3::new(5.0, 5.0, 5.0), 5.0),
                    )
                }),
                (1000.0, 600.0),
                5.0,
            ),
            (
                "beside a rod's axis",
                Box::new(move |m| {
                    (
                        cylinder(m, pose, Point3::new(0.0, 0.0, -4.0), 2.0, 8.0),
                        ball(m, pose, Point3::new(1.0, 0.0, 0.0), 1.0),
                    )
                }),
                cylinder_measure(2.0, 8.0),
                1.0,
            ),
            (
                "round a rod's inside",
                Box::new(move |m| {
                    (
                        cylinder(m, pose, Point3::new(0.0, 0.0, -4.0), 2.0, 8.0),
                        ball(m, pose, Point3::ORIGIN, 2.0),
                    )
                }),
                cylinder_measure(2.0, 8.0),
                2.0,
            ),
        ];
        for (name, make, (va, sa), r) in cases {
            let (vb, sb) = ball_measure(r);
            all_ops(
                &format!("ball {name}, {pose_name}"),
                &*make,
                [
                    want(va, sa, 1, 0),
                    want(vb, sb, 1, 0),
                    want(va - vb, sa + sb, 1, 1),
                    None,
                ],
                &mut failures,
            );
        }
    }
    report(failures);
}

/// Two equal rods crossing square through each other's axis: the Steinmetz
/// solid shared, 16r³/3 of volume and 16r² of skin, half of it from each rod;
/// each rod less the other is two bodies whose tips meet at two points.
#[test]
fn equal_rods_through_their_nodes() {
    let mut failures = Vec::new();
    for r in [0.4, 2.0, 40.0] {
        let h = 4.0 * r;
        let (v, s) = cylinder_measure(r, h);
        let (vi, si) = (16.0 * r * r * r / 3.0, 16.0 * r * r);
        for (pose_name, pose) in poses() {
            let make = move |m: &mut BRepModel| {
                (
                    cylinder(m, pose, Point3::new(0.0, 0.0, -0.5 * h), r, h),
                    rod(m, pose, Point3::new(-0.5 * h, 0.0, 0.0), Vector3::X, r, h),
                )
            };
            all_ops(
                &format!("equal rods of radius {r}, {pose_name}"),
                &make,
                [
                    want(2.0 * v - vi, 2.0 * s - si, 1, 0),
                    want(vi, si, 1, 0),
                    want(v - vi, s, 2, 0),
                    want(v - vi, s, 2, 0),
                ],
                &mut failures,
            );
        }
    }
    report(failures);
}

/// A square bar less the rod that touches its four sides along their middles:
/// four corners joined along the lines of contact.
#[test]
fn a_bar_bored_out_to_its_sides() {
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                boxed(m, pose, [-5.0, -5.0, 0.0], [5.0, 5.0, 8.0]),
                cylinder(m, pose, Point3::ORIGIN, 5.0, 8.0),
            )
        };
        let (vb, sb) = cylinder_measure(5.0, 8.0);
        all_ops(
            &format!("bar and rod, {pose_name}"),
            &make,
            [
                want(800.0, 520.0, 1, 0),
                want(vb, sb, 1, 0),
                want(800.0 - vb, 520.0 - 50.0 * PI + 80.0 * PI, 1, 0),
                None,
            ],
            &mut failures,
        );
    }
    report(failures);
}

/// A ring cut by the plane that touches its tube's inside (the suite's
/// torus-parallel-cuts at c = 4): the section is a figure eight, and what is
/// left on either side narrows to the point where it crosses itself. Both
/// parts certify in every pose. Placed on the axes they are answered, and make
/// up the ring; turned, the section's exact integral may not converge at the
/// crossing, and then the part is refused with that reason, never measured
/// from its mesh.
#[test]
fn a_ring_cut_where_its_section_crosses_itself() {
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let mut volumes = Vec::new();
        for op in [Inter, Diff] {
            let make = |m: &mut BRepModel| {
                (
                    ring(m, pose, Point3::ORIGIN, 6.0, 2.0),
                    boxed(m, pose, [4.0, -20.0, -20.0], [40.0, 20.0, 20.0]),
                )
            };
            let mut m = BRepModel::new();
            let (a, b) = make(&mut m);
            let id = probe_write::unchecked(&mut m, a, b, op).unwrap();
            let c = m.certify_solid(id);
            if !(c.brep_valid && c.manifold && c.watertight && c.topology.consistent.is_sound()) {
                failures.push(format!("{op:?}, {pose_name}: {:?}", c.errors));
            }
            let mut m = BRepModel::new();
            let (a, b) = make(&mut m);
            match boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default()) {
                Ok(id) => volumes.push(m.mass_properties_for(id).unwrap().volume),
                Err(GeneralBooleanError::Unmeasured(_)) if pose_name != "unrotated" => {}
                Err(e) => failures.push(format!("{op:?}, {pose_name}: {e}")),
            }
        }
        if let [i, d] = volumes[..] {
            let whole = 2.0 * PI * PI * 6.0 * 4.0;
            if (i + d - whole).abs() > 1e-9 * whole {
                failures.push(format!("{pose_name}: {i} + {d} is not {whole}"));
            }
        }
    }
    report(failures);
}

/// A ring and a ball resting in it, 3e-5 clear all round (the suite's
/// circle-contact 534e537a), united by the live boolean: two bodies, and the
/// certificate reads them as two. Every point of the ball lies outside the
/// ring, and every point of space is on its right side of each.
#[test]
fn a_ball_resting_in_a_ring_is_a_second_body() {
    let (big, small, r, up) = (
        1.906728610779761,
        0.3475748925065904,
        3.0328437413660523,
        2.791382290486156,
    );
    let frame = Matrix4::from_cols(
        Vector3::new(
            0.26838801234600973,
            0.9584678326678551,
            -0.09647428968353433,
        ),
        Vector3::new(-0.49414228133027, 0.22294952349591046, 0.8403076316294306),
        Vector3::new(0.8269167313766691, -0.17785646941826683, 0.5334564608807308),
        Vector3::new(0.09750308049442236, -2.40035968703738, -0.2887610656387194),
    );
    let mut failures = Vec::new();
    for (pose_name, pose) in poses().into_iter().chain([("the suite's", frame)]) {
        let mut m = BRepModel::new();
        let a = ring(&mut m, pose, Point3::ORIGIN, big, small);
        // The ring alone, as it is made.
        let wrong = misplaced(
            &m,
            a,
            pose,
            &grid([-3.0, -3.0, -1.0], [3.0, 3.0, 6.0], 11),
            &|q: Point3| (q.x.hypot(q.y) - big).hypot(q.z) < small,
        );
        if !wrong.is_empty() {
            failures.push(format!(
                "{pose_name}, the ring alone: {} points wrong, {}",
                wrong.len(),
                wrong[0]
            ));
        }
        let b = ball(&mut m, pose, Point3::new(0.0, 0.0, up), r);
        let id = boolean_operation(&mut m, a, b, Union, BooleanOptions::default()).unwrap();
        let c = m.certify_solid(id);
        if !c.is_sound() {
            failures.push(format!("{pose_name}: {:?}", c.errors));
        }
        let in_ring = |q: Point3| (q.x.hypot(q.y) - big).hypot(q.z) < small;
        let in_ball = |q: Point3| q.x.hypot(q.y).hypot(q.z - up) < r;
        let far = pose.transform_point(&Point3::new(31.0, 17.0, 23.0));
        let mut points = grid([-3.0, -3.0, -1.0], [3.0, 3.0, 6.0], 11);
        for i in 0..24 {
            for j in 0..12 {
                let (u, v) = (0.2618 * i as f64, 0.13 + 0.25 * j as f64);
                points.push(Point3::new(
                    r * v.sin() * u.cos(),
                    r * v.sin() * u.sin(),
                    up + r * v.cos(),
                ));
            }
        }
        for shell in m.solids.get(id).unwrap().all_shells() {
            let outside = side_of_shell(&m, shell, far, 1e-6).unwrap();
            let holds = |q: Point3| {
                side_of_shell(&m, shell, pose.transform_point(&q), 1e-6).map(|s| s != outside)
            };
            let is_ball = holds(Point3::new(0.0, 0.0, up)) == Some(true);
            let wrong: Vec<&Point3> = points
                .iter()
                .filter(|&&q| {
                    let truth = if is_ball { in_ball(q) } else { in_ring(q) };
                    holds(q).is_some_and(|got| got != truth)
                })
                .collect();
            if !wrong.is_empty() {
                failures.push(format!(
                    "{pose_name}, ball {is_ball}: {} of {} points wrong, {:?}",
                    wrong.len(),
                    points.len(),
                    wrong.iter().take(4).collect::<Vec<_>>()
                ));
            }
        }
    }
    report(failures);
}

/// The torus about the line through `c` along z, placed by `pose`.
fn ring(m: &mut BRepModel, pose: Matrix4, c: Point3, big: f64, small: f64) -> u32 {
    let id = solid(
        TopologyBuilder::new(m)
            .create_torus_3d(c, Vector3::Z, big, small)
            .unwrap(),
    );
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

/// Five boxes, two of them apart from the rest, and the ball that joins two
/// others (the suite's `stacked-boxes-aabb3438683a29a0`).
fn stacked_boxes_and_a_ball(m: &mut BRepModel, pose: Matrix4) -> (u32, u32) {
    let boxes = [
        ([3.0, 0.0, 0.0], [7.0, 2.0, 3.0]),
        ([0.0, 4.0, 3.0], [5.0, 8.0, 6.0]),
        ([4.0, 3.0, 6.0], [9.0, 7.0, 9.0]),
        ([1.0, 0.0, 9.0], [3.0, 2.0, 11.0]),
        ([3.0, 4.0, 11.0], [9.0, 8.0, 12.0]),
    ];
    let mut a = boxed(m, pose, boxes[0].0, boxes[0].1);
    for (lo, hi) in &boxes[1..] {
        let b = boxed(m, pose, *lo, *hi);
        a = boolean_general::boolean(m, a, b, Union, BooleanOptions::default()).unwrap();
    }
    let c = Point3::new(1.064186731105318, 2.3040176549426, 1.481187387715452);
    (a, ball(m, pose, c, 2.9923949653418394))
}

/// One solid has one mesh, however often it is meshed. The sphere meshers
/// walked their open edges in a hash map's order, so the facets round a rim,
/// and with them the certificate, differed from run to run: the suite passed
/// this union one day and refused it the next, on the same program.
#[test]
fn a_solid_meshes_the_same_every_time() {
    let mut failures = Vec::new();
    for (name, pose) in poses() {
        let mut m = BRepModel::new();
        let (a, b) = stacked_boxes_and_a_ball(&mut m, pose);
        let id = probe_write::unchecked(&mut m, a, b, Union).unwrap();
        for chord in [0.5, 0.1, 0.02] {
            let params = TessellationParams {
                chord_tolerance: chord,
                ..TessellationParams::default()
            };
            let mesh = || {
                let t = tessellate_solid(m.solids.get(id).unwrap(), &m, &params);
                let at: Vec<[u64; 3]> = t
                    .vertices
                    .iter()
                    .map(|v| [v.position.x, v.position.y, v.position.z].map(f64::to_bits))
                    .collect();
                (at, t.triangles)
            };
            let first = mesh();
            let other = (1..12).filter(|_| mesh() != first).count();
            if other > 0 {
                failures.push(format!("{name}, chord {chord}: {other} of 11 differ"));
            }
        }
    }
    report(failures);
}

/// The union itself certifies, every time it is made.
#[test]
fn stacked_boxes_and_a_ball_unite_every_time() {
    let mut failures = Vec::new();
    for (name, pose) in poses() {
        for k in 0..6 {
            check(
                &format!("{name}, time {k}"),
                &|m| stacked_boxes_and_a_ball(m, pose),
                Union,
                want(284.045617787631, 415.1381277214232, 3, 0),
                &mut failures,
            );
        }
    }
    report(failures);
}

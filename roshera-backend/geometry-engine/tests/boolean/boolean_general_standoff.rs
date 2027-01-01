// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The general boolean on a part whose freeform face lies near the tool's box
//! and is proved never to come near the tool: beside it, round it, and wholly
//! inside it, where the cut takes the face away or keeps it.

use std::f64::consts::PI;

use geometry_engine::math::bspline::KnotVector;
use geometry_engine::math::nurbs::{self as math, NurbsSurface};
use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general::{self, GeneralBooleanError};
use geometry_engine::operations::deep_clone::deep_clone_solid;
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::nurbs_loft::{nurbs_loft, NurbsLoftOptions};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::curve::{Arc, Curve, NurbsCurve};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::{GeneralNurbsSurface, RuledSurface};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;

/// The plate's volume: 40 × 30, and 37.5 more under the spline, 10 thick.
const PLATE: f64 = 12_375.0;

/// The spline side's control points: `x` runs 40 to 40 through 55 and 30, and
/// `y` is 30 t.
const SIDE: [[f64; 2]; 4] = [[40.0, 0.0], [55.0, 10.0], [30.0, 20.0], [40.0, 30.0]];

/// How clear a face must stand, mm.
const CLEAR: f64 = 1e-5;

const BOTH: [BooleanOp; 2] = [BooleanOp::Difference, BooleanOp::Intersection];

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("not a solid: {other:?}"),
    }
}

fn line(start: [f64; 2], end: [f64; 2]) -> ProfileEdge {
    ProfileEdge::Line { start, end }
}

fn cubic(control_points: Vec<[f64; 2]>) -> ProfileEdge {
    ProfileEdge::Nurbs {
        degree: 3,
        control_points,
        weights: None,
        knots: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
    }
}

fn extruded(
    m: &mut BRepModel,
    outer: Vec<ProfileEdge>,
    holes: Vec<Vec<ProfileEdge>>,
    height: f64,
) -> SolidId {
    extrude_profile_regions(
        m,
        Point3::ZERO,
        Vector3::X,
        Vector3::Y,
        &[ProfileRegion {
            outer: ProfileLoop::Edges(outer),
            holes: holes.into_iter().map(ProfileLoop::Edges).collect(),
        }],
        height,
        None,
        Tolerance::default(),
    )
    .unwrap()
}

/// A plate over z 0..10 whose side near x = 40 is a cubic.
fn plate(m: &mut BRepModel) -> SolidId {
    let outer = vec![
        line([0.0, 0.0], [40.0, 0.0]),
        cubic(SIDE.to_vec()),
        line([40.0, 30.0], [0.0, 30.0]),
        line([0.0, 30.0], [0.0, 0.0]),
    ];
    extruded(m, outer, Vec::new(), 10.0)
}

/// Writes every ruled spline strip of `s` as the spline sheet it is, the way
/// a STEP file brings one in. How many there were.
fn as_sheets(m: &mut BRepModel, s: SolidId) -> usize {
    let mut n = 0;
    for f in faces(m, s) {
        let id = m.faces.get(f).unwrap().surface_id;
        let sheet = {
            let any = m.surfaces.get(id).unwrap().as_any();
            let Some(r) = any.downcast_ref::<RuledSurface>() else {
                continue;
            };
            let rail = |c: &dyn std::any::Any| c.downcast_ref::<NurbsCurve>().unwrap().clone();
            let (a, b) = (rail(r.curve1.as_any()), rail(r.curve2.as_any()));
            GeneralNurbsSurface {
                nurbs: NurbsSurface {
                    control_points: a
                        .control_points
                        .iter()
                        .zip(&b.control_points)
                        .map(|(p, q)| vec![*p, *q])
                        .collect(),
                    weights: a
                        .weights
                        .iter()
                        .zip(&b.weights)
                        .map(|(p, q)| vec![*p, *q])
                        .collect(),
                    knots_u: KnotVector::new(a.knots.clone()).unwrap(),
                    knots_v: KnotVector::new(vec![0.0, 0.0, 1.0, 1.0]).unwrap(),
                    degree_u: a.degree,
                    degree_v: 1,
                },
            }
        };
        m.surfaces.replace(id, Box::new(sheet)).unwrap();
        n += 1;
    }
    n
}

fn faces(m: &BRepModel, s: SolidId) -> Vec<u32> {
    m.solids
        .get(s)
        .unwrap()
        .all_shells()
        .into_iter()
        .flat_map(|sh| m.shells.get(sh).unwrap().faces.clone())
        .collect()
}

fn free_faces(m: &BRepModel, s: SolidId) -> Vec<u32> {
    let known = ["Plane", "Cylinder", "Cone", "Sphere", "Torus"];
    faces(m, s)
        .into_iter()
        .filter(|&f| {
            let id = m.faces.get(f).unwrap().surface_id;
            !known.contains(&m.surfaces.get(id).unwrap().type_name())
        })
        .collect()
}

fn rod(m: &mut BRepModel, x: f64, y: f64, r: f64) -> SolidId {
    solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::new(x, y, -60.0), Vector3::Z, r, 120.0)
            .unwrap(),
    )
}

fn block(m: &mut BRepModel, lo: [f64; 3], hi: [f64; 3]) -> SolidId {
    let id = solid(
        TopologyBuilder::new(m)
            .create_box_3d(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2])
            .unwrap(),
    );
    let mid = |k: usize| 0.5 * (lo[k] + hi[k]);
    place(m, id, Vector3::new(mid(0), mid(1), mid(2)));
    id
}

fn place(m: &mut BRepModel, id: SolidId, by: Vector3) {
    let pose = Matrix4::from_translation(&by);
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
}

fn volume(m: &BRepModel, s: SolidId) -> f64 {
    integrate_solid_exact_boundary(s, m, 1.0)
        .unwrap()
        .properties
        .volume
}

fn boolean(
    m: &mut BRepModel,
    a: SolidId,
    b: SolidId,
    op: BooleanOp,
) -> Result<SolidId, GeneralBooleanError> {
    boolean_general::boolean(m, a, b, op, BooleanOptions::default())
}

fn close(got: f64, want: f64, what: &str) {
    assert!(
        (got - want).abs() <= 1e-9 * want.abs(),
        "{what}: volume {got}, want {want}"
    );
}

/// The two halves `part` falls into over `tool`: each sound, the one inside
/// the tool of volume `inside`, the two of the part's, with `free` freeform
/// faces outside the tool and inside it.
fn halves(
    what: &str,
    part: impl Fn(&mut BRepModel) -> SolidId,
    tool: impl Fn(&mut BRepModel) -> SolidId,
    inside: Option<f64>,
    free: [usize; 2],
) {
    let mut sum = 0.0;
    let mut whole = 0.0;
    for (op, free) in BOTH.into_iter().zip(free) {
        let mut m = BRepModel::new();
        let a = part(&mut m);
        whole = volume(&m, a);
        let b = tool(&mut m);
        let got = boolean(&mut m, a, b, op).unwrap_or_else(|e| panic!("{what} {op:?}: {e}"));
        let truth = m.ground_truth(got).unwrap();
        assert!(
            truth.certificate.is_sound(),
            "{what} {op:?}: {:?}",
            truth.certificate
        );
        assert_eq!(
            free_faces(&m, got).len(),
            free,
            "{what} {op:?}: freeform faces"
        );
        let v = volume(&m, got);
        if let (BooleanOp::Intersection, Some(want)) = (op, inside) {
            close(v, want, what);
        }
        sum += v;
    }
    close(sum, whole, &format!("{what}: the halves together"));
}

/// The plate with its side as the extrusion wrote it, and as a sheet.
fn plates() -> [(&'static str, fn(&mut BRepModel) -> SolidId); 2] {
    [
        ("strip", plate),
        ("sheet", |m| {
            let s = plate(m);
            assert_eq!(as_sheets(m, s), 1);
            s
        }),
    ]
}

/// Rod, ball, cone, ring and block let into the plate beside its spline side,
/// within the side's box and hull and some 3 mm off the side itself.
#[test]
fn a_tool_of_every_kind_beside_a_spline_side() {
    let two_mm = |m: &mut BRepModel| rod(m, 33.0, 22.0, 2.0);
    halves("rod, strip", plate, two_mm, Some(40.0 * PI), [1, 0]);
    let sheet = plates()[1].1;
    halves("rod", sheet, two_mm, Some(40.0 * PI), [1, 0]);
    let made = |make: fn(&mut TopologyBuilder<'_>) -> GeometryId| {
        move |m: &mut BRepModel| solid(make(&mut TopologyBuilder::new(m)))
    };
    let ball = made(|t| {
        t.create_sphere_3d(Point3::new(33.0, 22.0, 10.0), 2.0)
            .unwrap()
    });
    halves("ball", sheet, ball, Some(16.0 / 3.0 * PI), [1, 0]);
    let cone = made(|t| {
        t.create_cone_3d(Point3::new(33.0, 22.0, 4.0), Vector3::Z, 0.0, 2.4, 12.0)
            .unwrap()
    });
    // From its point at z 4 to the plate's top, 1.2 across there.
    halves("cone", sheet, cone, Some(PI * 1.44 * 2.0), [1, 0]);
    let ring = made(|t| {
        t.create_torus_3d(Point3::new(33.0, 22.0, 10.0), Vector3::Z, 2.0, 0.5)
            .unwrap()
    });
    halves("ring", sheet, ring, Some(0.5 * PI * PI), [1, 0]);
    // A block's corner reaching into the side's hull.
    let corner = |m: &mut BRepModel| block(m, [30.0, 18.0, -5.0], [36.0, 24.0, 15.0]);
    halves("block", sheet, corner, Some(360.0), [1, 0]);
}

/// A wavy pillar of one spline sheet and two flat ends, 40 high, about 10
/// across.
fn pillar(m: &mut BRepModel) -> SolidId {
    let ring = |z: f64, r: f64| -> Vec<Point3> {
        (0..16)
            .map(|k| {
                let a = 2.0 * PI * k as f64 / 16.0;
                let r = r + 0.8 * (3.0 * a).cos();
                Point3::new(r * a.cos(), r * a.sin(), z)
            })
            .collect()
    };
    let rings = vec![
        ring(0.0, 10.0),
        ring(13.0, 8.0),
        ring(27.0, 11.0),
        ring(40.0, 9.0),
    ];
    nurbs_loft(m, rings, NurbsLoftOptions::default()).unwrap()
}

/// A bore down the middle of a sculpted pillar: the pillar's skin is one
/// sheet round the drill, and its box holds the drill's whole width.
#[test]
fn a_bore_inside_a_sculpted_skin() {
    halves(
        "pillar",
        pillar,
        |m| rod(m, 0.3, -0.2, 4.0),
        Some(16.0 * PI * 40.0),
        [1, 0],
    );
}

/// The same, ten metres out.
#[test]
fn far_from_the_origin() {
    let out = Vector3::new(1e4, -1e4, 1e4);
    let away = |make: fn(&mut BRepModel) -> SolidId| {
        move |m: &mut BRepModel| {
            let s = make(m);
            place(m, s, out);
            s
        }
    };
    halves(
        "plate far out",
        away(|m| plates()[1].1(m)),
        away(|m| rod(m, 33.0, 22.0, 2.0)),
        None,
        [1, 0],
    );
}

/// A 60 × 60 plate with a round-cornered hole of four spline sides, about 20
/// across.
fn pierced(m: &mut BRepModel) -> SolidId {
    // Clockwise, as a hole runs.
    let c = [[20.0, 20.0], [20.0, 40.0], [40.0, 40.0], [40.0, 20.0]];
    let square = |c: [[f64; 2]; 4]| (0..4).map(move |k| (c[k], c[(k + 1) % 4]));
    let outer = square([[0.0, 0.0], [60.0, 0.0], [60.0, 60.0], [0.0, 60.0]])
        .map(|(a, b)| line(a, b))
        .collect();
    let hole = square(c)
        .map(|(a, b)| {
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            // Out one way and as far in, so the hole keeps 20 × 20.
            let at =
                |f: f64, o: f64| [a[0] + f * dx + o * dy / 20.0, a[1] + f * dy - o * dx / 20.0];
            cubic(vec![a, at(1.0 / 3.0, 3.0), at(2.0 / 3.0, -3.0), b])
        })
        .collect();
    let s = extruded(m, outer, vec![hole], 10.0);
    assert_eq!(as_sheets(m, s), 4);
    s
}

/// A drill that swallows a spline-sided hole: the hole's sides lie wholly
/// inside it, go with what it takes, and are nowhere in what it leaves.
#[test]
fn spline_faces_wholly_inside_the_tool() {
    halves(
        "pierced",
        pierced,
        |m| rod(m, 30.0, 30.0, 20.0),
        Some((400.0 * PI - 400.0) * 10.0),
        [0, 4],
    );
}

/// A block with the plate's shape hollowed out of its middle.
fn hollow(m: &mut BRepModel) -> SolidId {
    let hole = plates()[1].1(m);
    let b = block(m, [-20.0, -20.0, -20.0], [80.0, 60.0, 40.0]);
    let s = boolean(m, b, hole, BooleanOp::Difference).unwrap();
    assert_eq!(m.solids.get(s).unwrap().all_shells().len(), 2);
    s
}

/// A closed hollow with a spline side, its box overlapping the drill's: bored
/// through, past, and swallowed. The hollow stays a hollow where nothing
/// reaches it, on whichever half it falls.
#[test]
fn a_hollow_with_a_spline_side() {
    // Through its floor and roof, beside its spline side.
    halves(
        "bored",
        hollow,
        |m| rod(m, 33.0, 22.0, 2.0),
        Some(4.0 * PI * 50.0),
        [1, 0],
    );
    // Beside it, in the bight its spline side leaves: x 41 to 45 at y 22, and
    // the side is at x 38 there.
    halves(
        "passed",
        hollow,
        |m| rod(m, 41.5, 22.0, 1.0),
        Some(PI * 60.0),
        [1, 0],
    );
    // Swallowed whole: the hollow goes with the core.
    halves(
        "swallowed",
        hollow,
        |m| rod(m, 22.0, 17.0, 31.0),
        Some(961.0 * PI * 60.0 - PLATE),
        [0, 1],
    );
}

/// The point of the plate's side at `t`, and the unit normal into the plate.
fn side_at(t: f64) -> ([f64; 2], [f64; 2]) {
    let u = 1.0 - t;
    let x = 40.0 * u * u * u + 165.0 * t * u * u + 90.0 * t * t * u + 40.0 * t * t * t;
    let dx = 45.0 * u * u - 150.0 * t * u + 30.0 * t * t;
    let len = dx.hypot(30.0);
    ([x, 30.0 * t], [-30.0 / len, dx / len])
}

/// A Ø3 rod inside the plate, `gap` off its spline side.
fn beside(m: &mut BRepModel, gap: f64) -> SolidId {
    let (p, n) = side_at(0.75);
    let off = 1.5 + gap;
    rod(m, p[0] + n[0] * off, p[1] + n[1] * off, 1.5)
}

/// How much thinner the pin gets, a mm up.
const TAPER: f64 = 1e-3;

/// A pin where the rod of [`beside`] stands, as wide at z 0 and hardly
/// tapered.
fn pin(m: &mut BRepModel, gap: f64) -> SolidId {
    let (p, n) = side_at(0.75);
    let off = 1.5 + gap;
    let foot = Point3::new(p[0] + n[0] * off, p[1] + n[1] * off, -60.0);
    let (low, high) = (1.5 + 60.0 * TAPER, 1.5 - 60.0 * TAPER);
    solid(
        TopologyBuilder::new(m)
            .create_cone_3d(foot, Vector3::Z, low, high, 120.0)
            .unwrap(),
    )
}

/// A ring where the rod of [`beside`] stands, as wide and halfway up. No
/// freeform face is cut by a ring yet, so one within the margin is refused.
fn ring(m: &mut BRepModel, gap: f64) -> SolidId {
    let (p, n) = side_at(0.75);
    let off = 1.5 + gap;
    let mid = Point3::new(p[0] + n[0] * off, p[1] + n[1] * off, 5.0);
    solid(
        TopologyBuilder::new(m)
            .create_torus_3d(mid, Vector3::Z, 1.0, 0.5)
            .unwrap(),
    )
}

/// What the ring takes of the plate.
const RING: f64 = 2.0 * PI * PI * 1.0 * 0.25;

/// How much of a disc of radius `r` lies in the plate, its middle where that of
/// [`beside`] is: its strips along `x`, each as far as the side, by the midpoint
/// rule.
fn disc(gap: f64, r: f64) -> f64 {
    const STEPS: usize = 400_000;
    let (p, n) = side_at(0.75);
    let (x, y) = (p[0] + n[0] * (1.5 + gap), p[1] + n[1] * (1.5 + gap));
    let step = PI / STEPS as f64;
    (0..STEPS)
        .map(|k| {
            let (sin, cos) = (-0.5 * PI + step * (k as f64 + 0.5)).sin_cos();
            let half = r * cos;
            let side = side_at((y + r * sin) / 30.0).0[0];
            ((x + half).min(side) - (x - half)).max(0.0) * half * step
        })
        .sum()
}

/// What the rod of [`beside`] takes of the plate.
fn rodded(gap: f64) -> f64 {
    10.0 * disc(gap, 1.5)
}

/// What the pin takes of it, z 0 to 10, by Simpson's rule.
fn pinned(gap: f64) -> f64 {
    let at = |z: f64| disc(gap, 1.5 - z * TAPER);
    10.0 / 6.0 * (at(0.0) + 4.0 * at(5.0) + at(10.0))
}

fn refused(r: &Result<SolidId, GeneralBooleanError>) -> bool {
    matches!(r, Err(GeneralBooleanError::UnsupportedSurface { .. }))
}

/// Just within the margin the cut is refused for the face, and just past it not:
/// whatever else then stops it so near is not the margin.
#[test]
fn the_margin_is_ten_bands() {
    for (gap, taken) in [
        (0.98 * CLEAR, false),
        (1.02 * CLEAR, true),
        (0.0, false),
        (-0.5, false),
    ] {
        for (name, plate) in plates() {
            let mut m = BRepModel::new();
            let a = plate(&mut m);
            let b = ring(&mut m, gap);
            let got = boolean(&mut m, a, b, BooleanOp::Difference);
            assert_eq!(!refused(&got), taken, "gap {gap:e} {name}: {got:?}");
            if let Ok(got) = got {
                close(volume(&m, got), PLATE - RING, name);
            } else {
                close(volume(&m, a), PLATE, "the plate after a refusal");
            }
        }
    }
}

/// What the pin takes of the plate `n` of [`plates`], or leaves of it.
fn pinned_right(gap: f64, n: usize, op: BooleanOp) {
    let inside = pinned(gap);
    let want = if op == BooleanOp::Difference {
        PLATE - inside
    } else {
        inside
    };
    let mut m = BRepModel::new();
    let a = plates()[n].1(&mut m);
    let b = pin(&mut m, gap);
    let got = boolean(&mut m, a, b, op).unwrap();
    assert!(m.ground_truth(got).unwrap().certificate.is_sound());
    let v = volume(&m, got);
    assert!(
        (v - want).abs() < 1e-7 * want,
        "gap {gap:e}: {v} for {want}"
    );
}

#[test]
fn a_pin_either_side_of_the_margin_is_cut_right() {
    for gap in [0.98 * CLEAR, 1.02 * CLEAR] {
        pinned_right(gap, 0, BooleanOp::Difference);
        pinned_right(gap, 1, BooleanOp::Intersection);
    }
}

#[test]
fn a_pin_into_the_side_is_taken_from_it() {
    pinned_right(-0.5, 0, BooleanOp::Difference);
}

#[test]
fn what_a_pin_into_the_side_shares_with_it() {
    pinned_right(-0.5, 1, BooleanOp::Intersection);
}

/// The rod of [`beside`] taken from the plate, and kept of it, at each `gap`
/// and with the plate's edges declaring so much: each half sound and as large
/// as reckoned without the kernel, or, where it `may` be, refused.
fn rods(cases: &[(f64, Option<f64>)], may: bool) {
    let mut wrong = Vec::new();
    for &(gap, declared) in cases {
        let inside = rodded(gap);
        for (op, want) in BOTH.into_iter().zip([PLATE - inside, inside]) {
            let mut m = BRepModel::new();
            let a = plates()[1].1(&mut m);
            let b = beside(&mut m, gap);
            if let Some(d) = declared {
                declare(&mut m, a, d);
            }
            let what = format!("gap {gap:e}, declared {declared:?}, {op:?}");
            let began = std::time::Instant::now();
            let got = boolean(&mut m, a, b, op);
            println!("{what}: cut in {:?}", began.elapsed());
            match got {
                Err(e) => {
                    println!("{what}: refused, {e}");
                    if !may {
                        wrong.push(format!("{what}: refused, {e}"));
                    }
                }
                Ok(got) => {
                    let sound = m.ground_truth(got).unwrap().certificate.is_sound();
                    let v = volume(&m, got);
                    println!(
                        "{what}: {v}, off by {:e}, sound {sound}, {:?}",
                        v - want,
                        began.elapsed()
                    );
                    if !sound || (v - want).abs() > 1e-7 * want {
                        wrong.push(format!("{what}: {v} for {want}, sound {sound}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A rod may cut the side: one beside it or plainly through it is cut right.
#[test]
fn a_rod_beside_the_side_or_through_it_is_cut() {
    rods(
        &[
            (1e-3, None),
            (0.98 * CLEAR, None),
            (-2.5, None),
            (-1.5, None),
            (-0.5, None),
            (-0.02, None),
            (0.045, Some(0.05)),
            (-0.5, Some(0.05)),
        ],
        false,
    );
}

/// One that all but touches it is cut right or refused.
#[test]
fn a_rod_all_but_touching_the_side_is_cut_right_or_refused() {
    rods(&[1e-7, 0.0, -1e-7].map(|g| (g, None)), true);
}

/// One a micrometre into it is cut right.
#[test]
fn a_rod_a_micrometre_into_the_side_is_cut() {
    rods(&[(-1e-3, None)], false);
}

/// One a hundredth of that into it crosses it at a fraction of a degree: its
/// edges are known no better than their rounding many times over, and the
/// measure along them asks for no more.
#[test]
fn a_rod_that_barely_enters_the_side_is_cut() {
    rods(&[(-1e-5, None)], false);
}

/// Has every edge of `s` declare that it stands off its faces by `by`.
fn declare(m: &mut BRepModel, s: SolidId, by: f64) {
    for f in faces(m, s) {
        for l in m.faces.get(f).unwrap().all_loops() {
            for e in m.loops.get(l).unwrap().edges.clone() {
                m.edges.set_tolerance(e, by);
            }
        }
    }
}

/// An edge may stand off its face by the tolerance it declares, the part's
/// and the tool's alike: the margin holds both.
#[test]
fn the_margin_holds_what_the_edges_declare() {
    const DECLARED: f64 = 0.05;
    for (whose, gap, taken) in [
        (0, 0.045, false),
        (0, 0.055, true),
        (1, 0.045, false),
        (1, 0.055, true),
        (2, 0.095, false),
        (2, 0.105, true),
    ] {
        let mut m = BRepModel::new();
        let a = plates()[1].1(&mut m);
        let b = ring(&mut m, gap);
        for (k, s) in [a, b].into_iter().enumerate() {
            if whose == k || whose == 2 {
                declare(&mut m, s, DECLARED);
            }
        }
        let got = boolean(&mut m, a, b, BooleanOp::Difference);
        assert_eq!(!refused(&got), taken, "whose {whose} gap {gap}: {got:?}");
    }
}

/// The spline side pushed in by its middle, its edges as they were. A little,
/// and the rod beside it is still clear; into the rod, and only the side's own
/// surface tells.
#[test]
fn a_side_that_bulges_between_its_edges() {
    let bulged = |m: &mut BRepModel, by: f64| {
        let s = plates()[1].1(m);
        let id = m.faces.get(free_faces(m, s)[0]).unwrap().surface_id;
        let mut sheet = m
            .surfaces
            .get(id)
            .unwrap()
            .as_any()
            .downcast_ref::<GeneralNurbsSurface>()
            .unwrap()
            .clone();
        let n = &mut sheet.nurbs;
        for (i, row) in n.control_points.iter_mut().enumerate() {
            let mut mid = row[0] + (row[1] - row[0]) * 0.5;
            if (1..3).contains(&i) {
                mid.x -= by;
            }
            row.insert(1, mid);
        }
        for row in &mut n.weights {
            row.insert(1, 1.0);
        }
        n.knots_v = KnotVector::new(vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]).unwrap();
        n.degree_v = 2;
        m.surfaces.replace(id, Box::new(sheet)).unwrap();
        s
    };
    // `by` over 30 x 10 mm, a half of it one way and a third the other.
    let less = |m: &mut BRepModel| bulged(m, 2.0);
    let mut m = BRepModel::new();
    let a = less(&mut m);
    close(volume(&m, a), PLATE - 100.0, "the bulged plate");
    let two_mm = |m: &mut BRepModel| rod(m, 33.0, 22.0, 2.0);
    halves("bulge", less, two_mm, Some(40.0 * PI), [1, 0]);
    let mut m = BRepModel::new();
    let a = bulged(&mut m, 20.0);
    let b = solid(
        TopologyBuilder::new(&mut m)
            .create_torus_3d(Point3::new(33.0, 22.0, 5.0), Vector3::Z, 1.5, 0.5)
            .unwrap(),
    );
    let got = boolean(&mut m, a, b, BooleanOp::Difference);
    assert!(refused(&got), "{got:?}");
    // A rod may cut the side, and does.
    halves("into the rod", |m| bulged(m, 20.0), two_mm, None, [1, 1]);
}

/// Declares nothing and strays all the same: an edge of the spline side that
/// bows into the rod while the side itself stands 3 mm off, a corner of the
/// side drawn off its edges to the rod's skin, and a corner of the rod drawn
/// out towards the side. Each is read where it is, not where its face is.
#[test]
fn what_an_edge_does_not_declare_is_found() {
    let case = |spoil: &dyn Fn(&mut BRepModel, SolidId, SolidId), at: [f64; 2], r: f64| {
        let mut m = BRepModel::new();
        let a = plates()[1].1(&mut m);
        let b = rod(&mut m, at[0], at[1], r);
        spoil(&mut m, a, b);
        boolean(&mut m, a, b, BooleanOp::Difference)
    };
    let (beside, corner) = ([33.0, 22.0], [34.0, 27.0]);
    let sound = |_: &mut BRepModel, _: SolidId, _: SolidId| {};
    case(&sound, beside, 2.0).unwrap();
    case(&sound, corner, 2.0).unwrap();

    let bowed = |m: &mut BRepModel, a: SolidId, _: SolidId| {
        let side = m.faces.get(free_faces(m, a)[0]).unwrap().all_loops()[0];
        let edges = m.loops.get(side).unwrap().edges.clone();
        let top = edges
            .into_iter()
            .find(|&e| {
                let (lo, hi) = {
                    let c = m.edges.get(e).unwrap().curve_id;
                    m.curves.get(c).unwrap().bounding_box()
                };
                lo.z > 9.0 && hi.y - lo.y > 20.0
            })
            .unwrap();
        let id = m.edges.get(top).unwrap().curve_id;
        let mut c = m
            .curves
            .get(id)
            .unwrap()
            .as_any()
            .downcast_ref::<NurbsCurve>()
            .unwrap()
            .clone();
        for p in &mut c.control_points[1..3] {
            p.x -= 12.0;
        }
        let bow = m.curves.add(Box::new(c));
        m.edges.get_mut(top).unwrap().curve_id = bow;
    };
    let got = case(&bowed, beside, 2.0);
    assert!(refused(&got), "a bowed edge: {got:?}");

    let vertex = |m: &BRepModel, near: Point3| {
        m.vertices
            .iter()
            .find(|(_, v)| v.point().distance(&near) < 1e-6)
            .map(|(id, _)| id)
            .unwrap()
    };
    let drawn = |m: &mut BRepModel, _: SolidId, _: SolidId| {
        let v = vertex(m, Point3::new(40.0, 30.0, 10.0));
        assert!(m.vertices.set_position(v, 35.4, 28.4, 10.0));
    };
    let got = case(&drawn, corner, 2.0);
    assert!(got.is_err(), "a corner off its edges");

    // The rod's top corner, 0.05 off its skin, the side 0.04 off it.
    let mut m = BRepModel::new();
    let a = plates()[1].1(&mut m);
    let b = self::beside(&mut m, 0.04);
    let v = faces(&m, b)
        .into_iter()
        .flat_map(|f| m.faces.get(f).unwrap().all_loops())
        .flat_map(|l| m.loops.get(l).unwrap().edges.clone())
        .map(|e| m.edges.get(e).unwrap().start_vertex)
        .next()
        .unwrap();
    let p = m.vertices.get(v).unwrap().point();
    let ([x, y], [nx, ny]) = side_at(0.75);
    let out = Vector3::new(p.x - (x + 1.54 * nx), p.y - (y + 1.54 * ny), 0.0);
    let to = p + out * (0.05 / out.magnitude());
    assert!(m.vertices.set_position(v, to.x, to.y, to.z));
    let got = boolean(&mut m, a, b, BooleanOp::Difference);
    assert!(got.is_err(), "a corner off the rod");
}

/// A block 40 × 30 × 10 with a Ø16 hole at its (15, 15), the hole's rims
/// written as splines, as a STEP file may: as the conic arcs a circle is, or
/// of a degree raised by `raise`, which does not say what it is.
fn spline_rimmed(m: &mut BRepModel, raise: usize) -> SolidId {
    let b = block(m, [0.0; 3], [40.0, 30.0, 10.0]);
    let hole = rod(m, 15.0, 15.0, 8.0);
    let s = boolean(m, b, hole, BooleanOp::Difference).unwrap();
    let mut rims = 0;
    for f in faces(m, s) {
        for l in m.faces.get(f).unwrap().all_loops() {
            for e in m.loops.get(l).unwrap().edges.clone() {
                let id = m.edges.get(e).unwrap().curve_id;
                let c = m.curves.get(id).unwrap();
                if ["Arc", "Circle"].contains(&c.type_name()) {
                    let range = c.parameter_range();
                    assert_eq!((range.start, range.end), (0.0, 1.0));
                    let s = c.to_nurbs();
                    let mut s =
                        math::NurbsCurve::new(s.control_points, s.weights, s.knots, s.degree)
                            .unwrap();
                    s.elevate_degree(raise).unwrap();
                    let knots = s.knots.values().to_vec();
                    let spline =
                        NurbsCurve::new(s.degree, s.control_points, s.weights, knots).unwrap();
                    let spline = m.curves.add(Box::new(spline));
                    m.edges.get_mut(e).unwrap().curve_id = spline;
                    rims += 1;
                }
            }
        }
    }
    assert!(rims >= 2, "{rims} rims");
    s
}

/// A spline edge between two faces that are read: beside the tool, across it,
/// and along its floor. The rims are written as conic arcs, and as cubics and
/// quintics that do not say what they are.
#[test]
fn a_spline_edge_of_faces_that_are_read() {
    // A rod of radius 3 about a point of the rim, less what the hole of
    // radius 8 takes of it.
    let lens = 9.0 * (3.0_f64 / 16.0).acos() + 64.0 * (119.0_f64 / 128.0).acos()
        - 0.5 * (3.0 * 13.0 * 3.0 * 19.0_f64).sqrt();
    let shared = 9.0 * PI - lens;
    for raise in [0, 1, 3] {
        let part = |m: &mut BRepModel| spline_rimmed(m, raise);
        let beside = |m: &mut BRepModel| rod(m, 23.3, 23.3, 3.0);
        halves("beside the rim", part, beside, Some(90.0 * PI), [0, 0]);
        let across = |m: &mut BRepModel| rod(m, 23.0, 15.0, 3.0);
        halves("over the rim", part, across, Some(10.0 * shared), [0, 0]);
        // A post that stands on the top face, over the rim.
        let mut m = BRepModel::new();
        let a = part(&mut m);
        let whole = volume(&m, a);
        let post = solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(23.0, 15.0, 10.0), Vector3::Z, 3.0, 5.0)
                .unwrap(),
        );
        let got = boolean(&mut m, a, post, BooleanOp::Union)
            .unwrap_or_else(|e| panic!("post, degree raised by {raise}: {e}"));
        assert!(m.ground_truth(got).unwrap().certificate.is_sound());
        close(volume(&m, got), whole + 45.0 * PI, "a post over the rim");
        // A block's side through the hole's axis takes half of it.
        halves(
            "half the hole",
            part,
            |m| block(m, [15.0, -5.0, -5.0], [40.0, 40.0, 20.0]),
            Some(10.0 * (25.0 * 30.0 - 32.0 * PI)),
            [0, 0],
        );
    }
}

/// A blind hole beside a spline side: its floor's plane runs through the
/// side, which stands off the floor's box.
#[test]
fn a_blind_hole_beside_a_spline_side() {
    let blind = |m: &mut BRepModel| {
        solid(
            TopologyBuilder::new(m)
                .create_cylinder_3d(Point3::new(33.0, 22.0, 6.0), Vector3::Z, 2.0, 30.0)
                .unwrap(),
        )
    };
    halves("blind hole", plates()[1].1, blind, Some(16.0 * PI), [1, 0]);
}

/// A freeform face clear of the cut that the exact integral does not measure
/// says so, and not that it is a freeform face.
#[test]
fn a_face_that_cannot_be_measured_says_so() {
    let mut m = BRepModel::new();
    let a = plates()[1].1(&mut m);
    // Its sheet folded to a line: no area, and no edge of it on it.
    let id = m.faces.get(free_faces(&m, a)[0]).unwrap().surface_id;
    let mut flat = m
        .surfaces
        .get(id)
        .unwrap()
        .as_any()
        .downcast_ref::<GeneralNurbsSurface>()
        .unwrap()
        .clone();
    for row in &mut flat.nurbs.control_points {
        for p in row {
            *p = Point3::new(39.0, p.y, 5.0);
        }
    }
    m.surfaces.replace(id, Box::new(flat)).unwrap();
    let b = rod(&mut m, 12.0, 15.0, 5.0);
    let copy = deep_clone_solid(&mut m, a, None).unwrap();
    let got = boolean(&mut m, copy, b, BooleanOp::Difference);
    assert!(
        matches!(got, Err(GeneralBooleanError::UnmeasuredFace { .. })),
        "{got:?}"
    );
}

/// A bar in the plate with a blunt edge, all but flat, 0.03 off the plate's
/// spline side where that comes farthest in: the planes either side of the edge
/// pass the whole side by. The edge bows `sag` toward the side at half height
/// and declares a millionth, as an importer that sampled it past the bow would
/// have it.
fn bowed_bar(m: &mut BRepModel, sag: f64) -> SolidId {
    // Where the side's x stands still: 75 t^2 - 80 t + 15 = 0.
    let t = (80.0 + 1900.0_f64.sqrt()) / 150.0;
    let (u, y) = (1.0 - t, 30.0 * t);
    let wall = 40.0 * (u * u * u + t * t * t) + 165.0 * t * u * u + 90.0 * t * t * u;
    let (corner, out) = (Point3::new(wall - 0.03, y, 0.0), Vector3::X);
    let profile = [
        [30.0, y - 3.0],
        [corner.x - 0.03, y - 3.0],
        [corner.x, y],
        [corner.x - 0.03, y + 3.0],
        [30.0, y + 3.0],
    ];
    let sides = (0..5).map(|k| line(profile[k], profile[(k + 1) % 5]));
    let id = extruded(m, sides.collect(), Vec::new(), 20.0);
    place(m, id, Vector3::Z * -5.0);
    if sag == 0.0 {
        return id;
    }
    let near = |p: Point3| (p.x - corner.x).hypot(p.y - corner.y) < 1e-9;
    let point = |m: &BRepModel, v: u32| m.vertices.get(v).unwrap().point();
    let (eid, a, b) = m
        .edges
        .iter()
        .map(|(eid, e)| (eid, point(m, e.start_vertex), point(m, e.end_vertex)))
        .find(|(_, a, b)| near(*a) && near(*b))
        .expect("the bar's edge by the side");
    let r = (100.0 + sag * sag) / (2.0 * sag);
    let centre = (a + b) * 0.5 - out * (r - sag);
    let turn = 2.0 * (10.0 / r).asin();
    let normal = out.cross(&(b - a)).normalize().unwrap();
    let mut arc = Arc::new(centre, normal, r, 0.0, turn).unwrap();
    arc.x_axis = (a - centre).normalize().unwrap();
    assert!(arc.point_at(0.0).unwrap().distance(&a) < 1e-8);
    assert!(arc.point_at(1.0).unwrap().distance(&b) < 1e-8);
    assert!((arc.point_at(0.5).unwrap() - corner).dot(&out) > 0.99 * sag);
    let e = m.edges.get_mut(eid).unwrap();
    assert!(e.orientation.is_forward());
    e.set_tolerance(1e-6);
    let curve = e.curve_id;
    e.param_range = geometry_engine::primitives::curve::ParameterRange::new(0.0, 1.0);
    *m.curves.get_mut(curve).unwrap() = Box::new(arc);
    id
}

/// The bar's edge bows 0.05 through a side 0.03 away: its faces stand clear of
/// the side, and the edge does not. Straight, the cut goes through.
#[test]
fn an_edge_that_bows_off_its_faces_is_not_clear() {
    let sheet = plates()[1].1;
    halves("straight", sheet, |m| bowed_bar(m, 0.0), None, [1, 0]);
    for op in BOTH {
        let mut m = BRepModel::new();
        let a = sheet(&mut m);
        let b = bowed_bar(&mut m, 0.05);
        let got = boolean(&mut m, a, b, op);
        assert!(
            matches!(got, Err(GeneralBooleanError::UnsupportedSurface { .. })),
            "{op:?}: {got:?}"
        );
    }
}

/// A ring 4 high: a round outline of radius 10 with one notch down to radius
/// 7.6, about a hole of radius 7.5 set back from the notch, so that the ring is
/// widest where the notch is. The outline is one spline over 0 to 128, written
/// as two halves each drawn by 64 chords. The notch lies between 0 and 1: the
/// outline as it is drawn has none.
fn notched_ring(m: &mut BRepModel) -> SolidId {
    let notch = [
        (0.0, 0.0, 10.0),
        (0.2, 0.3, 7.6),
        (0.8, 0.7, 7.6),
        (1.0, 0.98, 10.0),
    ];
    let notch = notch.map(|(a, u, r)| (a * PI / 32.0, u, r));
    let round = (1..=8).map(|k| (f64::from(k) * PI / 4.0, 16.0 * f64::from(k), 10.0));
    // The angle, the parameter and the radius of each joint.
    let at: Vec<(f64, f64, f64)> = notch.into_iter().chain(round).collect();
    let mut points = vec![[10.0, 0.0]];
    let mut knots = vec![0.0; 4];
    for w in at.windows(2) {
        let ((a, _, r), (b, u, s)) = (w[0], w[1]);
        let handle = 4.0 / 3.0 * ((b - a) / 4.0).tan();
        let ((ps, pc), (qs, qc)) = (a.sin_cos(), b.sin_cos());
        points.push([r * (pc - ps * handle), r * (ps + pc * handle)]);
        points.push([s * (qc + qs * handle), s * (qs - qc * handle)]);
        points.push([s * qc, s * qs]);
        knots.extend([u; 3]);
    }
    knots.push(128.0);
    let last = points.len() - 1;
    points[last] = points[0];
    let outer = ProfileEdge::Nurbs {
        degree: 3,
        control_points: points,
        weights: None,
        knots,
    };
    let disc = extruded(m, vec![outer], Vec::new(), 4.0);
    let hole = rod(m, -1.69, -0.22, 7.5);
    boolean(m, disc, hole, BooleanOp::Difference).unwrap()
}

/// A pin standing in the notch touches nothing, and the ring comes back whole.
#[test]
fn a_pin_in_a_notch_that_is_not_drawn() {
    let mut m = BRepModel::new();
    let ring = notched_ring(&mut m);
    let whole = volume(&m, ring);
    let pin = rod(&mut m, 7.887, 0.248, 0.08);
    let got = boolean(&mut m, ring, pin, BooleanOp::Difference).unwrap();
    close(volume(&m, got), whole, "the ring");
}

/// A trough 4 long and 10 wide, its floor `floor` thick and its sides thin. The
/// inside is one spline, and once made its edges are given other knots, on the
/// same points: all of it but the last fifth of a millimetre lies in the first
/// of the 64 chords an edge is drawn by. As drawn, the ends are full squares.
fn trough(m: &mut BRepModel, floor: f64) -> SolidId {
    let at = [
        [10.0, 10.0],
        [9.2, floor],
        [0.8, floor],
        [0.2, 10.0],
        [0.0, 10.0],
    ];
    let mut points = vec![at[0]];
    let mut knots = vec![0.0; 4];
    for (w, end) in at.windows(2).zip([1.0, 2.0, 3.0, 4.0]) {
        // Every piece leaves and arrives level.
        let half = 0.5 * (w[1][0] - w[0][0]);
        points.push([w[0][0] + half, w[0][1]]);
        points.push([w[1][0] - half, w[1][1]]);
        points.push(w[1]);
        knots.extend([end; 3]);
    }
    knots.push(4.0);
    let inside = ProfileEdge::Nurbs {
        degree: 3,
        control_points: points,
        weights: None,
        knots,
    };
    let sides = [
        line([0.0, 10.0], [0.0, 0.0]),
        line([0.0, 0.0], [10.0, 0.0]),
        line([10.0, 0.0], [10.0, 10.0]),
    ];
    let outline = sides.into_iter().chain([inside]).collect();
    let id = extruded(m, outline, Vec::new(), 4.0);
    let ends = [0.0, 0.3, 0.6, 0.9, 64.0];
    let mut changed = 0;
    for eid in m.edges.iter().map(|(eid, _)| eid).collect::<Vec<_>>() {
        let curve = m.edges.get(eid).unwrap().curve_id;
        let curve = m.curves.get_mut(curve).unwrap();
        let Some(spline) = curve.as_any().downcast_ref::<NurbsCurve>() else {
            continue;
        };
        assert_eq!(spline.range.end, 4.0);
        let knots = spline.knots.iter().map(|&k| ends[k as usize]).collect();
        let (points, weights) = (spline.control_points.clone(), spline.weights.clone());
        *curve = Box::new(NurbsCurve::new(3, points, weights, knots).unwrap());
        m.edges.get_mut(eid).unwrap().param_range =
            geometry_engine::primitives::curve::ParameterRange::new(0.0, 64.0);
        changed += 1;
    }
    assert_eq!(changed, 2);
    id
}

/// A rod lying in a trough touches nothing. The point of the trough's ends
/// farthest from what is drawn is in the rod and not in the trough. Where the
/// floor is thick another point tried is in it, and the trough comes back
/// whole; where it is thin none is, and the cut is refused.
#[test]
fn a_rod_in_a_trough_drawn_full() {
    let mut m = BRepModel::new();
    let part = trough(&mut m, 4.0);
    let whole = volume(&m, part);
    let tool = rod(&mut m, 5.0, 7.0, 2.5);
    let got = boolean(&mut m, part, tool, BooleanOp::Difference).unwrap();
    close(volume(&m, got), whole, "the trough");

    let mut m = BRepModel::new();
    let part = trough(&mut m, 0.5);
    let tool = rod(&mut m, 5.0, 7.0, 2.5);
    let got = boolean(&mut m, part, tool, BooleanOp::Difference);
    assert!(
        matches!(got, Err(GeneralBooleanError::Undecided { .. })),
        "{got:?}"
    );
}

// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Five wrong answers a manufacturability report gave on real parts, each
//! rebuilt as a small part whose right answer is known by hand:
//!
//! 1. a fillet whose rims are splines was reported as a hole;
//! 2. a lower bound was compared as if it were a measured wall (its tests
//!    sit beside the fold, in `dfm::packs::common` and `dfm::packs::fdm`);
//! 3. a thin web beside a hole was skipped without a word;
//! 4. two bores on one axis were measured as one;
//! 5. one violation hid every other finding of its rule.
//!
//! Each finding also has the opposite cases: a real hole with a spline rim
//! is still a hole, air between two bosses is not a wall.

use geometry_engine::dfm::analyzers::features::concave_features;
use geometry_engine::dfm::analyzers::holes::hole_census;
use geometry_engine::dfm::{
    analyze, CastingParams, CncMillingParams, CncTurningParams, PackParams, SheetMetalParams,
};
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::curve::{
    Arc, Circle, Curve, NurbsCurve, ParameterRange, Polyline,
};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use serde_json::Value;

// ── Building the parts ───────────────────────────────────────────────────────

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        o => panic!("{o:?}"),
    }
}

fn place(m: &mut BRepModel, s: SolidId, t: Matrix4) -> SolidId {
    transform_solid(m, s, t, TransformOptions::default()).unwrap();
    s
}

/// Box `w x h x d` centred at `c`.
fn block(m: &mut BRepModel, size: [f64; 3], c: [f64; 3]) -> SolidId {
    let s = solid(
        TopologyBuilder::new(m)
            .create_box_3d(size[0], size[1], size[2])
            .unwrap(),
    );
    if c == [0.0; 3] {
        return s;
    }
    place(
        m,
        s,
        Matrix4::from_translation(&Vector3::new(c[0], c[1], c[2])),
    )
}

fn rod(m: &mut BRepModel, base: [f64; 3], axis: Vector3, r: f64, h: f64) -> SolidId {
    solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::new(base[0], base[1], base[2]), axis, r, h)
            .unwrap(),
    )
}

fn cut(m: &mut BRepModel, a: SolidId, b: SolidId) -> SolidId {
    boolean_operation(m, a, b, BooleanOp::Difference, BooleanOptions::default()).unwrap()
}

fn fuse(m: &mut BRepModel, a: SolidId, b: SolidId) -> SolidId {
    boolean_operation(m, a, b, BooleanOp::Union, BooleanOptions::default()).unwrap()
}

fn drill(m: &mut BRepModel, s: SolidId, base: [f64; 3], axis: Vector3, r: f64, h: f64) -> SolidId {
    let t = rod(m, base, axis, r, h);
    cut(m, s, t)
}

fn sound(m: &mut BRepModel, s: SolidId) {
    let gt = m.ground_truth(s).expect("ground truth");
    assert!(
        gt.certificate.is_sound(),
        "fixture must be sound: {}",
        gt.summary()
    );
}

/// Rewrite every circular edge of `s` as the same curve in spline form (an
/// exact rational spline over the same arc). STEP files arrive like this:
/// the wall is a cylinder, its rims are splines.
fn spline_rims(m: &mut BRepModel, s: SolidId) -> usize {
    let mut edges = std::collections::BTreeSet::new();
    let sol = m.solids.get(s).unwrap();
    for sh in sol.all_shells() {
        for &f in &m.shells.get(sh).unwrap().faces {
            let face = m.faces.get(f).unwrap();
            for l in face.all_loops() {
                edges.extend(m.loops.get(l).unwrap().edges.iter().copied());
            }
        }
    }
    let mut changed = 0;
    for e in edges {
        let (cid, range) = {
            let ed = m.edges.get(e).unwrap();
            (ed.curve_id, ed.param_range)
        };
        let arc = {
            let c = m.curves.get(cid).unwrap();
            if let Some(a) = c.as_any().downcast_ref::<Arc>() {
                a.clone()
            } else if let Some(c) = c.as_any().downcast_ref::<Circle>() {
                let x = c.point_at(0.0).unwrap() - c.center();
                Arc::with_x_axis(
                    c.center(),
                    c.normal(),
                    x,
                    c.radius(),
                    0.0,
                    std::f64::consts::TAU,
                )
                .unwrap()
            } else {
                continue;
            }
        };
        let mut piece = arc.clone();
        piece.start_angle = arc.start_angle + arc.sweep_angle * range.start;
        piece.sweep_angle = arc.sweep_angle * (range.end - range.start);
        let spline: NurbsCurve = piece.to_nurbs();
        let new_range = spline.parameter_range();
        let before: Vec<Point3> = [0.0, 1.0]
            .iter()
            .map(|&t| m.edges.get(e).unwrap().evaluate(t, &m.curves).unwrap())
            .collect();
        let id = m.curves.add(Box::new(spline));
        let ed = m.edges.get_mut(e).unwrap();
        ed.curve_id = id;
        ed.param_range = new_range;
        for (k, t) in [0.0, 1.0].into_iter().enumerate() {
            let p = m.edges.get(e).unwrap().evaluate(t, &m.curves).unwrap();
            assert!(
                (p - before[k]).magnitude() < 1e-9,
                "edge {e} moved: {p:?} vs {:?}",
                before[k]
            );
        }
        changed += 1;
    }
    changed
}

// ── Reading the report as the wire carries it ────────────────────────────────

fn report(m: &BRepModel, s: SolidId, p: PackParams) -> Value {
    let r = analyze(m, s, p).expect("the check runs");
    serde_json::to_value(&r).unwrap()
}

fn cnc() -> PackParams {
    PackParams::Cnc3Axis(CncMillingParams::default())
}

fn rule<'a>(r: &'a Value, id: &str) -> &'a Value {
    r["verdicts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["rule"] == id)
        .unwrap_or_else(|| panic!("no rule {id}"))
}

fn kind<'a>(r: &'a Value, id: &str) -> &'a str {
    rule(r, id)["verdict"]["kind"].as_str().unwrap()
}

/// The rule's worst value, when it is violated.
fn worst(r: &Value, id: &str) -> f64 {
    assert_eq!(kind(r, id), "violation", "{id}: {}", rule(r, id));
    rule(r, id)["verdict"]["measured"]["value"]
        .as_f64()
        .unwrap()
}

/// `(value, verdict)` of every feature row of a rule.
fn rows(r: &Value, id: &str) -> Vec<(f64, String)> {
    rule(r, id)["features"]
        .as_array()
        .unwrap_or_else(|| panic!("{id} lists no features: {}", rule(r, id)))
        .iter()
        .map(|f| {
            assert!(f["faces"].is_array() && f["limit"].is_number(), "{f}");
            (
                f["value"].as_f64().unwrap(),
                f["verdict"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

const WALL: &str = "cnc.min_wall";

// ── 1. Fillets are not holes ─────────────────────────────────────────────────

/// 60 x 40 x 20 plate with a half-round notch of radius `r` milled down its
/// +X side.
fn notched(m: &mut BRepModel, r: f64) -> SolidId {
    let p = block(m, [60.0, 40.0, 20.0], [0.0; 3]);
    drill(m, p, [30.0, 0.0, -15.0], Vector3::Z, r, 30.0)
}

#[test]
fn f1_a_corner_round_with_spline_rims_is_a_corner_and_not_a_hole() {
    let mut m = BRepModel::new();
    let s = notched(&mut m, 1.0);
    sound(&mut m, s);
    assert!(spline_rims(&mut m, s) >= 2, "both rims became splines");
    let f = concave_features(&m, s).unwrap();
    let c = hole_census(&m, s, &f);
    assert!(c.holes.is_empty() && c.unrecognised.is_empty(), "{c:?}");
    let sweep = f.cavity_cylinders[0].sweep.expect("the sweep is read");
    assert!(
        (sweep - std::f64::consts::PI).abs() < 1e-6,
        "half a turn, got {sweep}"
    );
    let r = report(&m, s, cnc());
    for hole_rule in [
        "cnc.hole_depth_ratio",
        "cnc.min_hole_diameter",
        "cnc.standard_drill_size",
        "cnc.hole_access",
    ] {
        assert_eq!(kind(&r, hole_rule), "not_applicable", "{hole_rule}");
    }
    // The round is judged where it belongs: radius 1 under a 3 mm tool, and
    // 20 deep over a 2 mm width.
    assert!(near(worst(&r, "cnc.internal_corner_radius"), 1.0));
    assert!(near(worst(&r, "cnc.corner_reach"), 10.0));
}

/// The rim is a true intersection curve (an ellipse cut by a slanted top),
/// not a rewritten arc.
#[test]
fn f1_a_corner_round_cut_by_a_slanted_top_is_not_a_hole() {
    let mut m = BRepModel::new();
    let s = notched(&mut m, 3.0);
    let lid = block(&mut m, [200.0, 200.0, 40.0], [0.0; 3]);
    let tilt = Matrix4::from_translation(&Vector3::new(0.0, 0.0, 25.0))
        * Matrix4::from_axis_angle(&Vector3::Y, 0.2).unwrap();
    let lid = place(&mut m, lid, tilt);
    let s = cut(&mut m, s, lid);
    let f = concave_features(&m, s).unwrap();
    let c = hole_census(&m, s, &f);
    assert!(c.holes.is_empty() && c.unrecognised.is_empty(), "{c:?}");
    assert!(f.cavity_cylinders.iter().all(|c| c.is_partial()));
}

/// Rims in a few straight chords, more than 0.1 off the wall they bound: how far round the wall goes
/// cannot be read. It is neither a hole nor a corner, and is refused.
#[test]
fn f1_a_wall_that_cannot_be_read_is_not_called_a_hole() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [60.0, 40.0, 20.0], [0.0; 3]);
    let s = drill(&mut m, p, [0.0, 0.0, -15.0], Vector3::Z, 5.0, 30.0);
    let ids: Vec<u32> = m.edges.iter().map(|(id, _)| id).collect();
    for e in ids {
        let (cid, r) = {
            let ed = m.edges.get(e).unwrap();
            (ed.curve_id, ed.param_range)
        };
        let c = m.curves.get(cid).unwrap();
        if !c.as_any().is::<Arc>() && !c.as_any().is::<Circle>() {
            continue;
        }
        let points: Vec<_> = (0..=3)
            .map(|k| {
                let t = r.start + (r.end - r.start) * f64::from(k) / 3.0;
                c.point_at(t).unwrap()
            })
            .collect();
        let middle = points[0] + (points[1] - points[0]) * 0.5;
        assert!(
            middle.x.hypot(middle.y) < 4.9,
            "the chord strays: {middle:?}"
        );
        let id = m.curves.add(Box::new(Polyline::new(points).unwrap()));
        let ed = m.edges.get_mut(e).unwrap();
        ed.curve_id = id;
        ed.param_range = ParameterRange::new(0.0, 1.0);
    }
    let f = concave_features(&m, s).unwrap();
    let c = hole_census(&m, s, &f);
    assert!(c.holes.is_empty() && c.unrecognised.is_empty(), "{c:?}");
    assert_eq!(c.unread.len(), 1, "{c:?}");
    assert!(c.unread[0].why.contains("off the cylinder"), "{c:?}");
}

#[test]
fn f1_a_real_hole_with_spline_rims_is_still_a_hole() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [60.0, 40.0, 20.0], [0.0; 3]);
    let s = drill(&mut m, p, [0.0, 0.0, -15.0], Vector3::Z, 0.4, 30.0);
    assert!(spline_rims(&mut m, s) >= 2);
    let f = concave_features(&m, s).unwrap();
    assert!(f.cavity_cylinders[0].is_full_turn(), "{f:?}");
    let c = hole_census(&m, s, &f);
    assert_eq!(c.holes.len() + c.unrecognised.len(), 1, "{c:?}");
    let r = report(&m, s, cnc());
    assert!(near(worst(&r, "cnc.min_hole_diameter"), 0.8));
}

/// A cross hole through a round bar: both rims are saddle curves.
#[test]
fn f1_a_cross_hole_in_a_round_bar_is_still_a_hole() {
    let mut m = BRepModel::new();
    let bar = rod(&mut m, [0.0, 0.0, 0.0], Vector3::Z, 10.0, 40.0);
    let s = drill(&mut m, bar, [-20.0, 0.0, 20.0], Vector3::X, 2.0, 40.0);
    let f = concave_features(&m, s).unwrap();
    let c = hole_census(&m, s, &f);
    assert_eq!(c.holes.len() + c.unrecognised.len(), 1, "{c:?}");
    assert!(f.cavity_cylinders.iter().all(|c| c.is_full_turn()), "{f:?}");
}

/// The printing rule reads bores through another analyzer; a corner round
/// must not reach it as a bore either.
#[test]
fn f1_a_corner_round_is_not_a_bore_for_printing() {
    let mut m = BRepModel::new();
    let s = notched(&mut m, 0.3);
    let r = report(
        &m,
        s,
        PackParams::Fdm {
            nozzle_diameter: 0.4,
            build_direction: [0.0, 0.0, 1.0],
        },
    );
    assert_eq!(kind(&r, "fdm.min_bore"), "not_applicable");
}

/// A round groove along a turned part's own axis is not a bore to bore out.
#[test]
fn f1_a_coaxial_groove_is_not_a_turned_bore() {
    // Half a tube: a bored bar sawn in two along its axis, both halves of
    // the outside gone but one.
    let mut m = BRepModel::new();
    let bar = rod(&mut m, [0.0, 0.0, 0.0], Vector3::Z, 10.0, 60.0);
    let s = drill(&mut m, bar, [0.0, 0.0, -1.0], Vector3::Z, 2.0, 62.0);
    let saw = block(&mut m, [40.0, 40.0, 100.0], [20.0, 0.0, 30.0]);
    let s = cut(&mut m, s, saw);
    let r = report(&m, s, PackParams::CncTurning(CncTurningParams::default()));
    assert_ne!(
        kind(&r, "turn.bore_depth_ratio"),
        "violation",
        "{}",
        rule(&r, "turn.bore_depth_ratio")
    );
}

// ── 3. Thin webs beside holes ────────────────────────────────────────────────

#[test]
fn f3_a_thin_web_between_a_hole_and_a_side_is_measured() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [40.0, 40.0, 10.0], [0.0; 3]);
    let s = drill(&mut m, p, [14.9, 0.0, -10.0], Vector3::Z, 5.0, 20.0);
    sound(&mut m, s);
    let r = report(&m, s, cnc());
    assert!(near(worst(&r, WALL), 0.1), "{}", worst(&r, WALL));
}

#[test]
fn f3_a_thin_web_between_two_parallel_holes_is_measured() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [40.0, 40.0, 10.0], [0.0; 3]);
    let s = drill(&mut m, p, [-5.05, 0.0, -10.0], Vector3::Z, 5.0, 20.0);
    let s = drill(&mut m, s, [5.05, 0.0, -10.0], Vector3::Z, 5.0, 20.0);
    sound(&mut m, s);
    let r = report(&m, s, cnc());
    assert!(near(worst(&r, WALL), 0.1), "{}", worst(&r, WALL));
}

#[test]
fn f3_a_thin_web_between_two_crossing_holes_is_measured() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [40.0, 40.0, 40.0], [0.0; 3]);
    let s = drill(&mut m, p, [-30.0, 0.0, 5.05], Vector3::X, 5.0, 60.0);
    let s = drill(&mut m, s, [0.0, -30.0, -5.05], Vector3::Y, 5.0, 60.0);
    sound(&mut m, s);
    let r = report(&m, s, cnc());
    assert!(near(worst(&r, WALL), 0.1), "{}", worst(&r, WALL));
}

/// Neither parallel nor square: 40 degrees between the two drills.
#[test]
fn f3_a_thin_web_between_two_skew_holes_is_measured() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [40.0, 40.0, 40.0], [0.0; 3]);
    let a = 40.0f64.to_radians();
    let d = Vector3::new(a.cos(), a.sin(), 0.0);
    let s = drill(&mut m, p, [-30.0, 0.0, 5.05], Vector3::X, 5.0, 60.0);
    let s = drill(&mut m, s, [-40.0 * d.x, -40.0 * d.y, -5.05], d, 5.0, 80.0);
    let r = report(&m, s, cnc());
    assert!(near(worst(&r, WALL), 0.1), "{}", worst(&r, WALL));
}

/// A hole near the rim of a round plate: the web is `R - offset - r`, and
/// "axis distance minus the radii" is negative here.
#[test]
fn f3_a_thin_web_between_a_hole_and_a_round_rim_is_measured() {
    let mut m = BRepModel::new();
    let disc = rod(&mut m, [0.0, 0.0, 0.0], Vector3::Z, 20.0, 10.0);
    let s = drill(&mut m, disc, [16.5, 0.0, -5.0], Vector3::Z, 3.0, 20.0);
    sound(&mut m, s);
    let r = report(&m, s, cnc());
    assert!(near(worst(&r, WALL), 0.5), "{}", worst(&r, WALL));
}

/// A drill entering at 5 degrees to a side face comes close to it only at
/// the bottom: 5 + 1 off the centre line at the start, thinner with depth.
#[test]
fn f3_a_thin_web_beside_a_tilted_hole_is_measured() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [40.0, 40.0, 40.0], [0.0; 3]);
    let a = 5.0f64.to_radians();
    let d = Vector3::new(a.sin(), 0.0, a.cos());
    // Centre line x = 13.0 at mid height; 20 up it is 13 + 20 tan 5.
    let c = 13.0;
    let s = drill(&mut m, p, [c - 40.0 * d.x, 0.0, -40.0 * d.z], d, 5.0, 80.0);
    let r = report(&m, s, cnc());
    // Thinnest at the top face z = 20: the wall's nearest line there is
    // c + 20 tan a + r / cos a from the middle, so 20 minus that.
    let want = 20.0 - (c + 20.0 * a.tan() + 5.0 / a.cos());
    let got = worst(&r, WALL);
    assert!((got - want).abs() < 5e-3, "want {want}, got {got}");
}

/// A drafted rib, half a millimetre at the top: its two sides are not
/// parallel, so the parallel-plane check never saw them.
#[test]
fn f3_a_thin_tapered_rib_is_measured() {
    let mut m = BRepModel::new();
    let mut s = block(&mut m, [40.0, 40.0, 40.0], [0.0; 3]);
    let a = 3.0f64.to_radians();
    for side in [-1.0, 1.0] {
        // A tool whose inner side leans away from the rib by 3 degrees and
        // passes 0.25 from the middle at the top (z = 20).
        let t = block(&mut m, [60.0, 60.0, 60.0], [0.0; 3]);
        let place_at = Matrix4::from_translation(&Vector3::new(side * 0.25, 0.0, 20.0))
            * Matrix4::from_axis_angle(&Vector3::Y, -side * a).unwrap()
            * Matrix4::from_translation(&Vector3::new(side * 30.0, 0.0, 15.0));
        let t = place(&mut m, t, place_at);
        s = cut(&mut m, s, t);
    }
    let r = report(&m, s, cnc());
    let got = worst(&r, WALL);
    // Square to one side it is 0.502: that line starts 0.026 below the top.
    assert!((got - 0.502).abs() < 1e-3, "0.502 at the top, got {got}");
}

/// Two bosses 0.2 mm apart stand in air: the gap is not a wall.
#[test]
fn f3_the_air_between_two_bosses_is_not_a_wall() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [40.0, 40.0, 10.0], [0.0; 3]);
    let a = rod(&mut m, [-5.1, 0.0, 0.0], Vector3::Z, 5.0, 15.0);
    let s = fuse(&mut m, p, a);
    let b = rod(&mut m, [5.1, 0.0, 0.0], Vector3::Z, 5.0, 15.0);
    let s = fuse(&mut m, s, b);
    sound(&mut m, s);
    let r = report(&m, s, cnc());
    assert_ne!(kind(&r, WALL), "violation", "{}", rule(&r, WALL));
}

/// The gap between a boss and a wall face beside it is air too.
#[test]
fn f3_the_air_between_a_boss_and_a_face_is_not_a_wall() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [40.0, 40.0, 10.0], [0.0; 3]);
    let w = block(&mut m, [5.0, 40.0, 20.0], [-17.5, 0.0, 15.0]);
    let s = fuse(&mut m, p, w); // inner face at x = -15
    let b = rod(&mut m, [-9.8, 0.0, 0.0], Vector3::Z, 5.0, 15.0);
    let s = fuse(&mut m, s, b); // 0.2 from it
    let r = report(&m, s, cnc());
    assert_ne!(kind(&r, WALL), "violation", "{}", rule(&r, WALL));
}

/// Two posts on a plate: one hollowed by half a bore of 5, the other half a
/// round bar of 5.3, on the other side of the same axis and as tall. The 0.3
/// between the radii is no wall.
#[test]
fn f3_round_walls_on_opposite_sides_of_an_axis_share_no_wall() {
    let mut m = BRepModel::new();
    let hollow = block(&mut m, [14.0, 24.0, 15.0], [-8.0, 0.0, 7.5]); // x -15 to -1
    let hollow = drill(&mut m, hollow, [0.0, 0.0, -5.0], Vector3::Z, 5.0, 30.0);
    let bar = rod(&mut m, [0.0, 0.0, 0.0], Vector3::Z, 5.3, 15.0);
    let away = block(&mut m, [20.0, 40.0, 60.0], [-9.0, 0.0, 0.0]); // keeps x > 1
    let bar = cut(&mut m, bar, away);
    let plate = block(&mut m, [40.0, 40.0, 10.0], [0.0; 3]);
    let s = fuse(&mut m, plate, hollow);
    let s = fuse(&mut m, s, bar);
    sound(&mut m, s);
    let r = report(&m, s, cnc());
    let v = rule(&r, WALL);
    assert_ne!(v["verdict"]["kind"], "violation", "{v}");
}

/// Two blind holes from opposite sides, 0.1 apart seen from above but 10 mm
/// apart in height: no wall stands between them.
#[test]
fn f3_holes_that_never_face_each_other_share_no_wall() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [40.0, 40.0, 30.0], [0.0; 3]);
    let s = drill(&mut m, p, [-5.05, 0.0, 5.0], Vector3::Z, 5.0, 20.0);
    let s = drill(&mut m, s, [5.05, 0.0, -25.0], Vector3::Z, 5.0, 20.0);
    sound(&mut m, s);
    let r = report(&m, s, cnc());
    let v = rule(&r, WALL);
    // The two ends of the block are refused by the parallel-plane check
    // (round outlines); nothing may be said about the two holes.
    assert_ne!(v["verdict"]["kind"], "violation", "{v}");
    assert!(rows(&r, WALL).iter().all(|(value, _)| *value > 5.0), "{v}");
    assert!(
        !v["refused"].to_string().contains("opposite each other"),
        "{v}"
    );
}

/// A blind cross hole that stops 8 mm short of the other bore: their axes
/// pass 10.1 apart, but where the first one would be nearest it is not cut.
#[test]
fn f3_a_blind_hole_that_stops_short_has_no_web() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [60.0, 40.0, 40.0], [0.0; 3]);
    let s = drill(&mut m, p, [0.0, -30.0, -5.05], Vector3::Y, 5.0, 60.0);
    let s = drill(&mut m, s, [-40.0, 0.0, 5.05], Vector3::X, 5.0, 27.0);
    sound(&mut m, s);
    let r = report(&m, s, cnc());
    assert_ne!(kind(&r, WALL), "violation", "{}", rule(&r, WALL));
}

/// The web between a hole and a cut edge must not be taken for the sheet's
/// gauge, nor for a place where the sheet is too thin: the hole-to-edge
/// rule owns it.
#[test]
fn f3_a_hole_near_the_edge_does_not_change_the_sheet_gauge() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [100.0, 60.0, 2.0], [0.0; 3]);
    let s = drill(&mut m, p, [47.0, 0.0, -5.0], Vector3::Z, 2.5, 10.0);
    let r = report(&m, s, PackParams::SheetMetal(SheetMetalParams::default()));
    let edge = rule(&r, "sheet.hole_to_edge");
    assert_eq!(edge["verdict"]["kind"], "violation", "{edge}");
    assert_eq!(edge["verdict"]["limit"]["value"], 4.0, "2 x the 2 mm gauge");
    assert!(near(worst(&r, "sheet.hole_to_edge"), 0.5));
    assert_eq!(kind(&r, "sheet.uniform_thickness"), "pass");
}

// ── 4. One bore, one length ──────────────────────────────────────────────────

fn hole_lengths(m: &BRepModel, s: SolidId) -> Vec<f64> {
    let f = concave_features(m, s).unwrap();
    let c = hole_census(m, s, &f);
    let mut v: Vec<f64> = c
        .holes
        .iter()
        .map(|h| h.drilled_length)
        .chain(c.unrecognised.iter().map(|b| b.wall_length))
        .collect();
    v.sort_by(f64::total_cmp);
    v
}

/// A fork: one drill pass through two 10 mm ears, 40 apart.
#[test]
fn f4_two_bores_on_one_axis_stay_two() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [60.0, 20.0, 30.0], [0.0; 3]);
    let gap = block(&mut m, [40.0, 40.0, 25.0], [0.0, 0.0, 5.0]);
    let s = cut(&mut m, p, gap);
    let s = drill(&mut m, s, [-40.0, 0.0, 5.0], Vector3::X, 2.5, 80.0);
    sound(&mut m, s);
    let l = hole_lengths(&m, s);
    assert_eq!(l.len(), 2, "{l:?}");
    assert!(l.iter().all(|&x| near(x, 10.0)), "{l:?}");
}

/// A through hole drilled half from each side: the two halves of its wall
/// count their depth from the middle in opposite directions.
#[test]
fn f4_a_hole_drilled_from_both_sides_has_its_full_length() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [40.0, 40.0, 20.0], [0.0; 3]);
    let s = drill(&mut m, p, [0.0; 3], Vector3::Z, 3.0, 15.0);
    let down = Vector3::new(0.0, 0.0, -1.0);
    let s = drill(&mut m, s, [0.0; 3], down, 3.0, 15.0);
    let l = hole_lengths(&m, s);
    assert_eq!(l.len(), 1, "{l:?}");
    assert!(near(l[0], 20.0), "{l:?}");
}

/// Two pocket corners in line, 60 apart: each reaches only its own depth.
#[test]
fn f4_corner_rounds_in_line_are_not_one_long_corner() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [60.0, 40.0, 80.0], [0.0; 3]);
    let s = drill(&mut m, p, [30.0, 0.0, 30.0], Vector3::Z, 2.0, 20.0);
    let s = drill(&mut m, s, [30.0, 0.0, -50.0], Vector3::Z, 2.0, 20.0);
    sound(&mut m, s);
    let r = report(&m, s, cnc());
    // 10 deep over a 4 mm width is 2.5, under the limit of 4.
    assert_eq!(
        kind(&r, "cnc.corner_reach"),
        "pass",
        "{}",
        rule(&r, "cnc.corner_reach")
    );
}

// ── 5. Every feature is reported ─────────────────────────────────────────────

/// Holes of 0.6, 0.8 and 5 mm: three rows, two of them violations, each
/// with its own faces and number.
#[test]
fn f5_every_hole_has_its_own_row() {
    let mut m = BRepModel::new();
    let mut s = block(&mut m, [60.0, 40.0, 5.0], [0.0; 3]);
    for (x, r) in [(-20.0, 0.3), (0.0, 0.4), (20.0, 2.5)] {
        s = drill(&mut m, s, [x, 0.0, -5.0], Vector3::Z, r, 10.0);
    }
    let r = report(&m, s, cnc());
    let id = "cnc.min_hole_diameter";
    assert!(near(worst(&r, id), 0.6));
    let got = rows(&r, id);
    assert_eq!(got.len(), 3, "{got:?}");
    let has = |v: f64, k: &str| got.iter().any(|(x, y)| near(*x, v) && y == k);
    assert!(
        has(0.6, "violation") && has(0.8, "violation") && has(5.0, "pass"),
        "{got:?}"
    );
}

/// Hole A is provably too deep; hole B's depth is not known. The rule is a
/// violation, and B's refusal is still on the report.
#[test]
fn f5_a_violation_does_not_hide_a_refusal() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [40.0, 40.0, 60.0], [0.0; 3]);
    let s = drill(&mut m, p, [-10.0, 0.0, -40.0], Vector3::Z, 1.0, 80.0);
    // B breaks out through a slanted cut, so it is no recognised hole.
    let wedge = block(&mut m, [40.0, 60.0, 40.0], [0.0; 3]);
    let at = Matrix4::from_translation(&Vector3::new(24.0, 0.0, 34.0))
        * Matrix4::from_axis_angle(&Vector3::Y, 0.6).unwrap();
    let wedge = place(&mut m, wedge, at);
    let s = cut(&mut m, s, wedge);
    let s = drill(&mut m, s, [14.0, 0.0, -40.0], Vector3::Z, 3.0, 80.0);
    let r = report(&m, s, cnc());
    let id = "cnc.hole_depth_ratio";
    assert!(
        near(worst(&r, id), 30.0),
        "60 deep over 2: {}",
        rule(&r, id)
    );
    let refused = rule(&r, id)["refused"].as_array();
    assert_eq!(
        refused.map(Vec::len),
        Some(1),
        "the slanted hole: {}",
        rule(&r, id)
    );
    let one = &refused.unwrap()[0];
    assert!(one["faces"].is_array() && one["reason"]["kind"].is_string());
}

/// A plain block has no holes. That is not a pass by 1e300 mm.
#[test]
fn f5_a_rule_with_nothing_to_judge_is_not_applicable() {
    let mut m = BRepModel::new();
    let s = block(&mut m, [40.0, 40.0, 10.0], [0.0; 3]);
    for pack in [
        cnc(),
        PackParams::Casting(CastingParams::default()),
        PackParams::Fdm {
            nozzle_diameter: 0.4,
            build_direction: [0.0, 0.0, 1.0],
        },
    ] {
        let r = report(&m, s, pack);
        let text = r.to_string();
        assert!(
            !text.contains("e300") && !text.contains("e+300"),
            "a made-up margin is on the wire: {text}"
        );
    }
    let r = report(&m, s, cnc());
    for id in ["cnc.min_hole_diameter", "cnc.corner_reach"] {
        let v = &rule(&r, id)["verdict"];
        assert_eq!(v["kind"], "not_applicable", "{v}");
        assert!(v["reason"].as_str().is_some_and(|s| !s.is_empty()), "{v}");
    }
    assert_eq!(r["summary"]["kind"], "pass", "{}", r["summary"]);
}

/// No rule may read as a pass while it lists something it refused.
#[test]
fn f5_no_pass_carries_a_refusal() {
    let mut m = BRepModel::new();
    let p = block(&mut m, [40.0, 40.0, 40.0], [0.0; 3]);
    let s = drill(&mut m, p, [-30.0, 0.0, 0.0], Vector3::X, 3.0, 60.0);
    let ball = solid(
        TopologyBuilder::new(&mut m)
            .create_sphere_3d(Point3::new(0.0, 0.0, 20.0), 6.0)
            .unwrap(),
    );
    let s = cut(&mut m, s, ball);
    for pack in [cnc(), PackParams::Casting(CastingParams::default())] {
        let r = report(&m, s, pack);
        for v in r["verdicts"].as_array().unwrap() {
            let refused = v["refused"].as_array().map_or(0, Vec::len);
            let k = v["verdict"]["kind"].as_str().unwrap();
            assert!(
                refused == 0 || k == "violation" || k == "unverifiable",
                "{v}"
            );
        }
    }
}

/// Two holes too small to drill: the quoted number is the smaller one's, so
/// the drill in the explanation goes down THAT hole, not the first failing one.
#[test]
fn f5_the_drill_is_shown_in_the_hole_whose_number_is_quoted() {
    use geometry_engine::dfm::animation::animate_report;
    for (small, large) in [(-10.0_f64, 10.0), (10.0, -10.0)] {
        let mut m = BRepModel::new();
        let p = block(&mut m, [40.0, 40.0, 4.0], [0.0; 3]);
        let first = small.min(large);
        let (r1, r2) = if first == small {
            (0.25, 0.4)
        } else {
            (0.4, 0.25)
        };
        let s = drill(&mut m, p, [-10.0, 0.0, -10.0], Vector3::Z, r1, 20.0);
        let s = drill(&mut m, s, [10.0, 0.0, -10.0], Vector3::Z, r2, 20.0);
        sound(&mut m, s);
        let r = analyze(&m, s, cnc()).unwrap();
        let shown = animate_report(&m, s, &r)
            .into_iter()
            .find(|a| a.rule == "cnc.min_hole_diameter")
            .expect("an explanation");
        let x = shown.actors[0].keys[0].position[0];
        assert!((x - small).abs() < 1e-6, "drill at x = {x}, not {small}");
    }
}

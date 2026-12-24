// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Operands drawn as profiles, extruded and revolved: a tube, whose round
//! hole the extrusion draws the same way round as its outline, and a sector
//! of a ball, whose round end is a cap bounded by one circle.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use geometry_engine::harness::watertight::manifold_report;
use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general::boolean;
use geometry_engine::operations::extrude::{
    extrude_profile_regions_checked, ProfileLoop, ProfileRegion,
};
use geometry_engine::operations::revolve::revolve_profile_regions_strict;
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;

use BooleanOp::{Difference as Diff, Intersection as Inter, Union};

fn tolerance() -> Tolerance {
    Tolerance::from_distance(1e-7)
}

/// The tube of radii 5 and 2 along `z = x × y` from the origin, 10 long.
fn tube(m: &mut BRepModel, x: Vector3, y: Vector3) -> u32 {
    let ring = |radius| {
        ProfileLoop::Edges(vec![ProfileEdge::Circle {
            center: [0.0, 0.0],
            radius,
        }])
    };
    let region = ProfileRegion {
        outer: ring(5.0),
        holes: vec![ring(2.0)],
    };
    extrude_profile_regions_checked(m, Point3::ORIGIN, x, y, &[region], 10.0, None, tolerance())
        .unwrap()
        .0
}

fn frames() -> [(Vector3, Vector3); 2] {
    let z = Vector3::new(0.3, -0.7, 0.5).normalize().unwrap();
    let x = z.cross(&Vector3::X).normalize().unwrap();
    [(Vector3::X, Vector3::Y), (x, z.cross(&x))]
}

#[test]
fn a_shaft_off_the_bore_of_an_extruded_tube_cuts_and_joins() {
    // The shaft's section with the bore: two discs of radius 2 whose centres
    // stand 1 apart.
    let lens = 2.0 * 4.0 * 0.25_f64.acos() - 0.5 * (16.0_f64 - 1.0).sqrt();
    let (tube_v, rod_v) = (PI * 21.0 * 10.0, PI * 4.0 * 12.0);
    let common = (PI * 4.0 - lens) * 10.0;
    for (k, (x, y)) in frames().into_iter().enumerate() {
        for (op, want) in [
            (Union, tube_v + rod_v - common),
            (Inter, common),
            (Diff, tube_v - common),
        ] {
            let mut m = BRepModel::new();
            let a = tube(&mut m, x, y);
            let z = x.cross(&y);
            let made = TopologyBuilder::new(&mut m).create_cylinder_3d(
                Point3::ORIGIN + x - z,
                z,
                2.0,
                12.0,
            );
            let b = match made.unwrap() {
                GeometryId::Solid(id) => id,
                other => panic!("expected a solid, got {other:?}"),
            };
            let s = boolean(&mut m, a, b, op, BooleanOptions::default())
                .unwrap_or_else(|e| panic!("frame {k} {op:?}: {e}"));
            let got = m.mass_properties_for(s).unwrap().volume;
            assert!(
                (got - want).abs() < 1e-9 * want,
                "{op:?}: {got}, want {want}"
            );
        }
    }
}

/// The sector of the ball of radius 5 within `half` of `axis`, its tip at
/// `tip`.
fn sector(m: &mut BRepModel, tip: Point3, x: Vector3, axis: Vector3, half: f64) -> u32 {
    let rim = [5.0 * half.sin(), 5.0 * half.cos()];
    let edges = vec![
        ProfileEdge::Line {
            start: [0.0, 0.0],
            end: rim,
        },
        ProfileEdge::Arc {
            center: [0.0, 0.0],
            radius: 5.0,
            start_angle: FRAC_PI_2 - half,
            end_angle: FRAC_PI_2,
            ccw: true,
        },
        ProfileEdge::Line {
            start: [0.0, 5.0],
            end: [0.0, 0.0],
        },
    ];
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(edges),
        holes: Vec::new(),
    };
    revolve_profile_regions_strict(
        m,
        tip,
        x,
        axis,
        &[region],
        [0.0, 0.0],
        [0.0, 1.0],
        TAU,
        32,
        tolerance(),
    )
    .unwrap_or_else(|e| panic!("half angle {half}: {e:?}"))
}

#[test]
fn a_ball_sector_revolved_closes_on_its_own_cap() {
    for tip in [Point3::ORIGIN, Point3::new(3.25, -1.8, -1.6)] {
        for (x, axis) in frames() {
            for half in [0.2, 0.5, 1.0, FRAC_PI_2, 2.0] {
                let mut m = BRepModel::new();
                let s = sector(&mut m, tip, x, axis, half);
                let want = TAU * 125.0 * (1.0 - half.cos()) / 3.0;
                let got = m.mass_properties_for(s).unwrap().volume;
                assert!(
                    (got - want).abs() < 1e-9 * want,
                    "{tip:?} {half}: {got}, want {want}"
                );
                let c = m.certify_solid(s);
                assert!(
                    c.brep_valid && c.watertight && c.manifold && c.oriented,
                    "{tip:?} {half}"
                );
            }
        }
    }
}

/// The solid angle two circular cones about axes `phi` apart share, their
/// half angles `a` and `b`, where neither holds the other.
fn shared_angle(a: f64, b: f64, phi: f64) -> f64 {
    let ((sa, ca), (sb, cb), (sp, cp)) = (a.sin_cos(), b.sin_cos(), phi.sin_cos());
    TAU - 2.0 * ((cp - ca * cb) / (sa * sb)).acos()
        - 2.0 * ca * ((cb - ca * cp) / (sa * sp)).acos()
        - 2.0 * cb * ((ca - cb * cp) / (sb * sp)).acos()
}

/// Two sectors of one ball, on one tip: their cones cross in two lines
/// through it.
#[test]
fn two_ball_sectors_on_one_tip_join_and_cut() {
    let tip = Point3::new(3.25, -1.8, -1.6);
    for (x, axis) in frames() {
        for (a, b, phi) in [
            (0.5, 0.5, 0.2),
            (0.4, 0.7, 0.6),
            (1.2, 0.5, 1.0),
            (0.5, 0.7, 1.1),
        ] {
            let whole = |half: f64| TAU * 125.0 * (1.0 - half.cos()) / 3.0;
            let common = 125.0 * shared_angle(a, b, phi) / 3.0;
            for (op, want) in [
                (Union, whole(a) + whole(b) - common),
                (Inter, common),
                (Diff, whole(a) - common),
            ] {
                let mut m = BRepModel::new();
                let s1 = sector(&mut m, tip, x, axis, a);
                let (sp, cp) = phi.sin_cos();
                let s2 = sector(&mut m, tip, x * cp - axis * sp, axis * cp + x * sp, b);
                let s = boolean(&mut m, s1, s2, op, BooleanOptions::default())
                    .unwrap_or_else(|e| panic!("{a} {b} {phi} {op:?}: {e}"));
                let got = m.mass_properties_for(s).unwrap().volume;
                assert!(
                    (got - want).abs() < 1e-9 * want,
                    "{a} {b} {phi} {op:?}: {got}, want {want}"
                );
            }
        }
    }
}

/// A shaft as wide as the bore, half a micrometre and a hundredth of one off
/// its axis, towards the shaft's seam and square to it (the seam's end is a
/// tip then): what the tube and the shaft share is a crescent that wide at its
/// middle and nothing at its tips, where the chords of its two arcs cross
/// although the arcs do not. Off towards neither, in a frame that is square to
/// nothing, both its walls have a seam's vertex part-way along their rims, and
/// the facets of the two crossed by the thousand.
#[test]
fn a_shaft_a_hair_off_the_bore_shares_a_crescent_with_the_tube() {
    for d in [5e-4_f64, 1e-5] {
        for (x, y) in frames() {
            let z = x.cross(&y);
            let seam = z.perpendicular().normalize().unwrap();
            crescent(d, (x, y), seam);
            crescent(d, (x, y), z.cross(&seam));
        }
    }
    let ((sa, ca), (sb, cb)) = (0.4_f64.sin_cos(), 0.3_f64.sin_cos());
    let x = Vector3::new(cb, 0.0, -sb);
    let y = Vector3::new(sa * sb, ca, sa * cb);
    let (s, c) = 1.0_f64.sin_cos();
    crescent(1e-5, (x, y), x * c + y * s);
}

/// What the shaft, moved by `d` along the unit vector `off`, and the tube
/// give, the tube drawn on `x` and `y`.
fn crescent(d: f64, (x, y): (Vector3, Vector3), off: Vector3) {
    // Two discs of radius 2 whose centres stand `d` apart, by the angle whose
    // sine is d/4: what the one has outside the other.
    let half = (d / 4.0).asin();
    let crescent = 8.0 * half + 0.5 * d * (16.0 - d * d).sqrt();
    let (tube_v, rod_v) = (PI * 21.0 * 10.0, PI * 4.0 * 12.0);
    let common = crescent * 10.0;
    for (op, want) in [
        (Union, tube_v + rod_v - common),
        (Inter, common),
        (Diff, tube_v - common),
    ] {
        let mut m = BRepModel::new();
        let a = tube(&mut m, x, y);
        let z = x.cross(&y);
        let base = Point3::ORIGIN + off * d - z;
        let made = TopologyBuilder::new(&mut m).create_cylinder_3d(base, z, 2.0, 12.0);
        let GeometryId::Solid(b) = made.unwrap() else {
            panic!("a solid")
        };
        let got = boolean(&mut m, a, b, op, BooleanOptions::default())
            .unwrap_or_else(|e| panic!("{op:?} {d} off along {off:?}: {e}"));
        let v = m.mass_properties_for(got).unwrap().volume;
        assert!(
            (v - want).abs() < 1e-9 * rod_v,
            "{op:?} {d} off along {off:?}: {v} for {want}"
        );
    }
}

/// A rod whose hole for the other runs more than half way round it and back:
/// its wall is not a band between two rings, and was meshed as one.
#[test]
fn a_hole_past_half_way_round_a_rod_leaves_a_wall_with_a_hole() {
    let base = Point3::new(-11.290_811_632_212, -11.896_287_680_806, 26.354_496_045_475);
    let axis = Vector3::new(
        0.488_854_483_420_374_8,
        0.120_023_088_902_133_65,
        -0.864_069_298_245_237_1,
    );
    let first = Vector3::new(
        0.081_374_852_769_223_28,
        -0.601_631_438_679_522_6,
        0.794_617_987_041_065_6,
    );
    let volume = |op: BooleanOp| {
        let mut m = BRepModel::new();
        let mut rod = |at: Point3, along: Vector3, r: f64| {
            let made = TopologyBuilder::new(&mut m).create_cylinder_3d(at, along, r, 30.0);
            let GeometryId::Solid(s) = made.unwrap() else {
                panic!("a solid")
            };
            s
        };
        let a = rod(Point3::ORIGIN, first, 6.810_083_204_109_373);
        let b = rod(base, axis, 5.612_347_579_746_061);
        let got = boolean(&mut m, a, b, op, BooleanOptions::default())
            .unwrap_or_else(|e| panic!("{op:?}: {e}"));
        m.mass_properties_for(got).unwrap().volume
    };
    let rods = PI * 30.0 * (6.810_083_204_109_373_f64.powi(2) + 5.612_347_579_746_061_f64.powi(2));
    let (all, shared) = (volume(Union), volume(Inter));
    assert!(
        (all + shared - rods).abs() < 1e-9 * rods,
        "{all} + {shared} for {rods}"
    );
}

/// A post whose side runs through a ball's pole: a point at the other pole
/// lies on the ball's face, though the edge through the first one jumps half a
/// turn there.
#[test]
fn a_post_whose_side_runs_through_a_balls_pole_is_cut_and_joined() {
    let (r, w, z) = (
        9.022_169_263_766_402_f64,
        3.630_310_907_219_167,
        2.706_650_779_129_921,
    );
    let h = 8.747_213_215_163_631;
    let volume = |op: BooleanOp| {
        let mut m = BRepModel::new();
        let made = TopologyBuilder::new(&mut m).create_sphere_3d(Point3::ORIGIN, r);
        let GeometryId::Solid(ball) = made.unwrap() else {
            panic!("a solid")
        };
        let made = TopologyBuilder::new(&mut m).create_box_3d(w, w, h);
        let GeometryId::Solid(post) = made.unwrap() else {
            panic!("a solid")
        };
        let to = Matrix4::from_translation(&Vector3::new(0.5 * w, 0.0, z + 0.5 * h));
        transform_solid(&mut m, post, to, TransformOptions::default()).unwrap();
        let got = boolean(&mut m, ball, post, op, BooleanOptions::default())
            .unwrap_or_else(|e| panic!("{op:?}: {e}"));
        m.mass_properties_for(got).unwrap().volume
    };
    let (ball, post) = (4.0 / 3.0 * PI * r.powi(3), w * w * h);
    let (all, shared, left) = (volume(Union), volume(Inter), volume(Diff));
    assert!(
        (all + shared - ball - post).abs() < 1e-9 * ball,
        "{all} + {shared}"
    );
    assert!(
        (left + shared - ball).abs() < 1e-9 * ball,
        "{left} + {shared}"
    );
}

/// A box of `w` by `d` from the corner `lo`, its upright edges rounded to
/// `r`, from `z` up by `h`.
fn rounded(m: &mut BRepModel, [lo, w, d, r]: [f64; 4], z: f64, h: f64) -> u32 {
    let (x0, y0, x1, y1) = (lo + r, lo + r, lo + w - r, lo + d - r);
    let arc = |center: [f64; 2], quarter: f64| ProfileEdge::Arc {
        center,
        radius: r,
        start_angle: quarter * FRAC_PI_2,
        end_angle: (quarter + 1.0) * FRAC_PI_2,
        ccw: true,
    };
    let line = |start: [f64; 2], end: [f64; 2]| ProfileEdge::Line { start, end };
    let outer = ProfileLoop::Edges(vec![
        arc([x0, y0], 2.0),
        line([x0, lo], [x1, lo]),
        arc([x1, y0], 3.0),
        line([lo + w, y0], [lo + w, y1]),
        arc([x1, y1], 0.0),
        line([x1, lo + d], [x0, lo + d]),
        arc([x0, y1], 1.0),
        line([lo, y1], [lo, y0]),
    ]);
    let region = ProfileRegion {
        outer,
        holes: Vec::new(),
    };
    let at = Point3::new(0.0, 0.0, z);
    let (x, y) = (Vector3::X, Vector3::Y);
    extrude_profile_regions_checked(m, at, x, y, &[region], h, None, tolerance())
        .unwrap()
        .0
}

/// A post standing in the round corner of a pocket, as wide as the round: it
/// lies on the corner for a quarter of its turn, and the tray takes nothing
/// from it. Its wall comes back whole between rims split at the quarter.
#[test]
fn a_post_in_the_round_corner_of_a_pocket_stays_whole() {
    let (thick, r) = (2.350515772942874, 4.205333105066899);
    let (w, d, h) = (26.909357553451052, 28.476987448445424, 19.203440275147376);
    let mut m = BRepModel::new();
    let block = rounded(&mut m, [0.0, w, d, thick + r], 0.0, h);
    let inside = [thick, w - 2.0 * thick, d - 2.0 * thick, r];
    let pocket = rounded(&mut m, inside, thick, h);
    let tray = boolean(&mut m, block, pocket, Diff, BooleanOptions::default()).unwrap();
    let corner = Point3::new(thick + r, thick + r, thick);
    let post = TopologyBuilder::new(&mut m).create_cylinder_3d(corner, Vector3::Z, r, 8.734);
    let GeometryId::Solid(post) = post.unwrap() else {
        panic!("a solid")
    };
    let left = boolean(&mut m, post, tray, Diff, BooleanOptions::default())
        .unwrap_or_else(|e| panic!("the post less the tray: {e}"));
    let got = m.mass_properties_for(left).unwrap().volume;
    let want = PI * r * r * 8.734;
    assert!((got - want).abs() < 1e-9 * want, "{got}, want {want}");
}

/// The crescent of a tube and a shaft whose seams both stand on their frame's
/// first axis, a few tenths of a micrometre off each other along a line
/// between the axes: the crescent's two arcs run so close that the chords
/// drawn on them cross where the arcs do not.
#[test]
fn a_crescent_whose_arcs_chords_cross_is_no_crossing() {
    let x = Vector3::new(0.75180311028979, 0.09266202098014445, 0.6528444173204465);
    let z = Vector3::new(-0.6593876578253758, 0.10566113589837714, 0.7443410784500811);
    let y = z.cross(&x);
    for (dx, dy) in [
        (0.00013241566537608093, 0.00035618266600560855),
        (7.496083826533106e-05, -0.0003929133145190167),
    ] {
        let mut m = BRepModel::new();
        let a = tube(&mut m, x, y);
        let made =
            TopologyBuilder::new(&mut m).create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 12.0);
        let GeometryId::Solid(b) = made.unwrap() else {
            panic!("a solid")
        };
        let to = Matrix4::from_cols(x, y, z, x * dx + y * dy - z);
        transform_solid(&mut m, b, to, TransformOptions::default()).unwrap();
        let got = boolean(&mut m, a, b, Inter, BooleanOptions::default())
            .unwrap_or_else(|e| panic!("({dx}, {dy}): {e}"));
        let v = m.mass_properties_for(got).unwrap().volume;
        let d = f64::hypot(dx, dy);
        let want = 10.0 * (8.0 * (d / 4.0).asin() + 0.5 * d * (16.0 - d * d).sqrt());
        assert!((v - want).abs() < 1e-9 * want.max(150.0), "{v} for {want}");
    }
}

/// A bar that drops round two arcs at its end, cut to a round of
/// radius 15: both rims of the round's wall climb steeply beside its rail, on
/// arcs of their own, and a strip stitched between them there folds over
/// itself (CADGenBench part 135).
#[test]
fn a_round_wall_whose_rims_climb_beside_its_rail_is_meshed_unfolded() {
    let line = |start, end| ProfileEdge::Line { start, end };
    for (inner, thick) in [
        (2.0, 2.0),
        (2.0, 1.0),
        (2.0, 0.5),
        (4.0, 1.0),
        (1.0, 3.0),
        (1.0, 0.3),
    ] {
        let arc = |radius, start_angle, end_angle, ccw| ProfileEdge::Arc {
            center: [inner, 0.0],
            radius,
            start_angle,
            end_angle,
            ccw,
        };
        let over: f64 = inner + thick;
        let top = (over * over - inner * inner).sqrt();
        let bar = ProfileRegion {
            outer: ProfileLoop::Edges(vec![
                line([0.0, top], [0.0, 0.0]),
                arc(inner, PI, FRAC_PI_2, false),
                line([inner, inner], [10.0, inner]),
                line([10.0, inner], [10.0, over]),
                line([10.0, over], [inner, over]),
                arc(over, FRAC_PI_2, PI - (inner / over).acos(), true),
            ]),
            holes: vec![],
        };
        let mut m = BRepModel::new();
        let (at, y, z) = (Point3::new(-20.0, 0.0, 0.0), Vector3::Y, Vector3::Z);
        let bar =
            extrude_profile_regions_checked(&mut m, at, y, z, &[bar], 20.0, None, tolerance())
                .unwrap()
                .0;
        let made = TopologyBuilder::new(&mut m).create_cylinder_3d(
            Point3::new(0.0, 0.0, -5.0),
            Vector3::Z,
            15.0,
            15.0,
        );
        let GeometryId::Solid(rod) = made.unwrap() else {
            panic!("a solid")
        };
        let got = boolean(&mut m, bar, rod, Inter, BooleanOptions::default()).unwrap();
        for chord in [0.2, 0.1, 0.05, 0.02, 0.01] {
            let r = manifold_report(&m, got, chord, 1e-6).expect("a mesh");
            assert!(r.closed && r.manifold && r.oriented, "at {chord}: {r:?}");
        }
    }
}

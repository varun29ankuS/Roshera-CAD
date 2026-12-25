// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Solids of revolution whose walls are quadrics (a spheroid, a paraboloid's
//! cup, a hyperboloid's waist) drawn as conics and revolved, cut by planes,
//! rods and each other. Every volume is held to a closed form or to the
//! balance of the three results, in three poses.
//!
//! A plane cuts a spheroid as its affine image cuts a ball, so with `δ` the
//! plane's distance from the centre over the spheroid's reach that way,
//! `√(a² n² + b² k²)`, the cap past it holds `π a² b (2 − 3δ + δ³)/3`.

use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general::{boolean, GeneralBooleanError};
use geometry_engine::operations::extrude::{ProfileLoop, ProfileRegion};
use geometry_engine::operations::revolve::revolve_profile_regions_strict;
use geometry_engine::operations::section::section_solid_by_plane;
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::distance::solid_distance;
use geometry_engine::queries::point::{classify_points, PointClass};
use geometry_engine::queries::raycast::raycast_all;
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use geometry_engine::tessellation::{tessellate_solid, TessellationParams};

use BooleanOp::{Difference as Diff, Intersection as Inter, Union};

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// Three poses: as drawn, turned, and turned and moved off.
fn poses() -> [Matrix4; 3] {
    let k = Vector3::new(0.3, -0.7, 0.5).normalize().unwrap();
    let turn = Matrix4::from_axis_angle(&k, 1.1).unwrap();
    let away = Matrix4::from_translation(&Vector3::new(31.0, -17.5, 8.25));
    [Matrix4::IDENTITY, turn, away * turn]
}

fn place(m: &mut BRepModel, s: u32, by: Matrix4) -> u32 {
    transform_solid(m, s, by, TransformOptions::default()).expect("placed");
    s
}

/// The arc from `a` to `b` whose tangents meet at `apex`, of middle weight
/// `w`.
fn conic(a: [f64; 2], apex: [f64; 2], b: [f64; 2], w: f64) -> ProfileEdge {
    ProfileEdge::Nurbs {
        degree: 2,
        control_points: vec![a, apex, b],
        weights: Some(vec![1.0, w, 1.0]),
        knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    }
}

fn line(start: [f64; 2], end: [f64; 2]) -> ProfileEdge {
    ProfileEdge::Line { start, end }
}

/// The profile in `(ρ, z)`, turned about z through `at`.
fn turned(m: &mut BRepModel, edges: Vec<ProfileEdge>, at: Point3) -> u32 {
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(edges),
        holes: Vec::new(),
    };
    revolve_profile_regions_strict(
        m,
        at,
        Vector3::X,
        Vector3::Z,
        &[region],
        [0.0, 0.0],
        [0.0, 1.0],
        TAU,
        32,
        Tolerance::from_distance(1e-7),
    )
    .expect("revolved")
}

fn spheroid(m: &mut BRepModel, a: f64, b: f64, at: Point3) -> u32 {
    let w = FRAC_1_SQRT_2;
    turned(
        m,
        vec![
            conic([0.0, -b], [a, -b], [a, 0.0], w),
            conic([a, 0.0], [a, b], [0.0, b], w),
            line([0.0, b], [0.0, -b]),
        ],
        at,
    )
}

/// The cup `z = ρ²/8` up to `z = 8`, filled.
fn cup(m: &mut BRepModel) -> u32 {
    turned(
        m,
        vec![
            conic([0.0, 0.0], [4.0, 0.0], [8.0, 8.0], 1.0),
            line([8.0, 8.0], [0.0, 8.0]),
            line([0.0, 8.0], [0.0, 0.0]),
        ],
        Point3::ORIGIN,
    )
}

/// The waist `ρ² = a² + (a/b)² z²` between `z = ±h`, filled. The tangents at
/// its ends meet on the plane of its neck, at `ρ = a²/ρ(h)`.
fn waist(m: &mut BRepModel, a: f64, b: f64, h: f64) -> u32 {
    let r = a * (1.0 + (h / b) * (h / b)).sqrt();
    turned(
        m,
        vec![
            line([0.0, -h], [r, -h]),
            conic([r, -h], [a * a / r, 0.0], [r, h], r / a),
            line([r, h], [0.0, h]),
            line([0.0, h], [0.0, -h]),
        ],
        Point3::ORIGIN,
    )
}

/// The box from `lo` to `hi`.
fn block(m: &mut BRepModel, lo: [f64; 3], hi: [f64; 3]) -> u32 {
    let size = [0, 1, 2].map(|k| hi[k] - lo[k]);
    let s = solid(
        TopologyBuilder::new(m)
            .create_box_3d(size[0], size[1], size[2])
            .expect("box"),
    );
    let mid = [0, 1, 2].map(|k| 0.5 * (hi[k] + lo[k]));
    place(
        m,
        s,
        Matrix4::from_translation(&Vector3::new(mid[0], mid[1], mid[2])),
    )
}

fn rod(m: &mut BRepModel, at: Point3, along: Vector3, r: f64, long: f64) -> u32 {
    let made =
        TopologyBuilder::new(m).create_cylinder_3d(at - along * (0.5 * long), along, r, long);
    solid(made.expect("rod"))
}

fn volume(m: &mut BRepModel, s: u32) -> f64 {
    m.mass_properties_for(s).expect("mass").volume
}

/// `s` is a sound solid with a closed mesh.
fn sound(m: &mut BRepModel, s: u32, name: &str) {
    let c = m.certify_solid(s);
    for (ok, what) in [
        (c.brep_valid, "valid"),
        (c.watertight, "watertight"),
        (c.manifold, "manifold"),
        (c.oriented, "oriented"),
        (c.shells_outward, "outward"),
        (c.self_intersection_free, "free of itself"),
    ] {
        assert!(ok, "{name}: not {what}");
    }
}

type Make<'a> = &'a dyn Fn(&mut BRepModel) -> (u32, u32);

/// `a op b` in every pose for every operation: sound, of volume `common` for
/// the intersection where that is known, and all three in balance to 1e-9.
/// Returns the common volume.
fn balanced(name: &str, make: Make<'_>, common: Option<f64>) -> f64 {
    let mut found = 0.0;
    let (va, vb) = {
        let mut m = BRepModel::new();
        let (a, b) = make(&mut m);
        (volume(&mut m, a), volume(&mut m, b))
    };
    for (k, pose) in poses().into_iter().enumerate() {
        let run = |op: BooleanOp| {
            let mut m = BRepModel::new();
            let (a, b) = make(&mut m);
            place(&mut m, a, pose);
            place(&mut m, b, pose);
            let s = boolean(&mut m, a, b, op, BooleanOptions::default())
                .unwrap_or_else(|e| panic!("{name}, pose {k}, {op:?}: {e}"));
            // The boolean certifies its own result; that the certificate can
            // be asked for again is seen once.
            if k == 0 {
                sound(&mut m, s, &format!("{name}, pose {k}, {op:?}"));
            }
            volume(&mut m, s)
        };
        let i = run(Inter);
        let near = |got: f64, want: f64, what: &str| {
            assert!(
                (got - want).abs() <= 1e-9 * va.max(vb),
                "{name}, pose {k}: {what} {got}, want {want}"
            );
        };
        if let Some(c) = common {
            near(i, c, "common volume");
        }
        near(run(Diff), va - i, "difference");
        near(run(Union), va + vb - i, "union");
        found = i;
    }
    found
}

/// The volume of the spheroid past a plane at `d` from its centre whose
/// normal makes the cosine `nz` with its axis.
fn cap(a: f64, b: f64, nz: f64, d: f64) -> f64 {
    let t = d / (a * a * (1.0 - nz * nz) + b * b * nz * nz).sqrt();
    PI * a * a * b * (2.0 - 3.0 * t + t * t * t) / 3.0
}

/// Volume and area of the spheroid by their closed forms.
#[test]
fn a_spheroid_measures_as_its_closed_forms() {
    for (a, b) in [(6.0, 3.0), (3.0, 6.0), (4.0, 4.0)] {
        let mut m = BRepModel::new();
        let s = spheroid(&mut m, a, b, Point3::new(1.0, 2.0, -3.0));
        let got = m.mass_properties_for(s).unwrap();
        let v = 4.0 / 3.0 * PI * a * a * b;
        let e2: f64 = 1.0 - (b.min(a) / b.max(a)).powi(2);
        let e = e2.sqrt();
        let area = if a > b {
            TAU * a * a * (1.0 + (1.0 - e2) / e * e.atanh())
        } else if a < b {
            TAU * a * a * (1.0 + b / (a * e) * e.asin())
        } else {
            2.0 * TAU * a * a
        };
        assert!((got.volume - v).abs() < 1e-9 * v, "{a} {b}: {}", got.volume);
        assert!(
            (got.surface_area - area).abs() < 1e-9 * area,
            "{a} {b}: area {} want {area}",
            got.surface_area
        );
        sound(&mut m, s, "spheroid");
    }
}

#[test]
fn a_plane_square_to_its_axis_cuts_a_spheroid() {
    for (a, b, z) in [
        (6.0, 3.0, -0.9),
        (6.0, 3.0, 1.5),
        (3.0, 6.0, 5.0),
        (3.0, 6.0, 5.99999),
        (6.0, 3.0, 0.0),
    ] {
        let name = format!("{a} {b} at {z}");
        balanced(
            &name,
            &|m| {
                (
                    spheroid(m, a, b, Point3::ORIGIN),
                    block(m, [-8.0, -8.0, z], [8.0, 8.0, 8.0]),
                )
            },
            Some(cap(a, b, 1.0, z)),
        );
    }
}

/// Planes along the axis: holding it, and beside it.
#[test]
fn a_plane_along_its_axis_cuts_a_spheroid() {
    for (a, b, x) in [
        (6.0, 3.0, 0.0),
        (3.0, 6.0, 0.0),
        (6.0, 3.0, 2.0),
        (3.0, 6.0, -1.2),
    ] {
        balanced(
            &format!("{a} {b} beside by {x}"),
            &|m| {
                (
                    spheroid(m, a, b, Point3::ORIGIN),
                    block(m, [x, -8.0, -8.0], [9.0, 8.0, 8.0]),
                )
            },
            Some(cap(a, b, 0.0, x)),
        );
    }
}

#[test]
fn a_slanting_plane_cuts_a_spheroid() {
    for (a, b, slant, d) in [
        (6.0, 3.0, 0.7_f64, 1.0),
        (3.0, 6.0, 1.2, -0.4),
        (6.0, 3.0, 0.4, 0.0),
    ] {
        balanced(
            &format!("{a} {b} slanting by {slant}"),
            &|m| {
                let s = spheroid(m, a, b, Point3::ORIGIN);
                let c = block(m, [-20.0, -20.0, d], [20.0, 20.0, 30.0]);
                let turn = Matrix4::from_axis_angle(&Vector3::Y, slant).unwrap();
                (s, place(m, c, turn))
            },
            Some(cap(a, b, slant.cos(), d)),
        );
    }
}

/// A rod along the axis: what it shares is the part of the spheroid within
/// its radius, `4/3 π b (a³ − (a² − r²)^{3/2})/a`.
#[test]
fn a_rod_along_its_axis_bores_a_spheroid() {
    for (a, b, r) in [(6.0_f64, 3.0, 2.0_f64), (3.0, 6.0, 2.0)] {
        let want = 4.0 / 3.0 * PI * b * (a.powi(3) - (a * a - r * r).powf(1.5)) / a;
        balanced(
            &format!("{a} {b} bored"),
            &|m| {
                (
                    spheroid(m, a, b, Point3::ORIGIN),
                    rod(m, Point3::ORIGIN, Vector3::Z, r, 20.0),
                )
            },
            Some(want),
        );
    }
}

/// A rod askew of the axis: the three results balance.
#[test]
fn a_rod_askew_cuts_a_spheroid() {
    let along = Vector3::new(0.8, 0.3, 0.5).normalize().unwrap();
    for (a, b) in [(6.0, 3.0), (3.0, 6.0)] {
        balanced(
            &format!("{a} {b} askew"),
            &|m| {
                (
                    spheroid(m, a, b, Point3::ORIGIN),
                    rod(m, Point3::new(0.3, 0.5, 0.2), along, 1.0, 24.0),
                )
            },
            None,
        );
    }
}

/// Equal half axes are a ball's: the same cut of a sphere gives the same
/// volume and area.
#[test]
fn a_spheroid_of_equal_axes_answers_as_the_ball() {
    let cut = |ball: bool| {
        let mut m = BRepModel::new();
        let s = if ball {
            solid(
                TopologyBuilder::new(&mut m)
                    .create_sphere_3d(Point3::ORIGIN, 4.0)
                    .expect("ball"),
            )
        } else {
            spheroid(&mut m, 4.0, 4.0, Point3::ORIGIN)
        };
        let c = block(&mut m, [-20.0, -20.0, 1.0], [20.0, 20.0, 30.0]);
        let c = place(
            &mut m,
            c,
            Matrix4::from_axis_angle(&Vector3::X, 0.8).unwrap(),
        );
        let r = boolean(&mut m, s, c, Diff, BooleanOptions::default()).expect("cut");
        let p = m.mass_properties_for(r).expect("mass");
        (p.volume, p.surface_area)
    };
    let (a, b) = (cut(true), cut(false));
    assert!((a.0 - b.0).abs() < 1e-11 * a.0, "{a:?} {b:?}");
    assert!((a.1 - b.1).abs() < 1e-11 * a.1, "{a:?} {b:?}");
}

/// Two spheroids of one shape meet in a plane halfway between them: what
/// they share is two caps.
#[test]
fn spheroids_of_one_shape_share_two_caps() {
    for (a, b, by) in [
        (6.0, 3.0, [0.0_f64, 0.0, 2.0]),
        (3.0, 6.0, [0.0, 0.0, 5.0]),
        (6.0, 3.0, [7.0, 0.0, 0.0]),
        (3.0, 6.0, [2.0, 0.0, 3.0]),
    ] {
        let far = (by[0] * by[0] + by[2] * by[2]).sqrt();
        // The plane they meet in is conjugate to the way between them.
        let n = Vector3::new(by[0] / (a * a), 0.0, by[2] / (b * b));
        let d = 0.5 * (n.x * by[0] + n.z * by[2]) / n.magnitude();
        let nz = n.z / n.magnitude();
        balanced(
            &format!("{a} {b} and its like {far} off"),
            &|m| {
                (
                    spheroid(m, a, b, Point3::ORIGIN),
                    spheroid(m, a, b, Point3::new(by[0], by[1], by[2])),
                )
            },
            Some(2.0 * cap(a, b, nz, d)),
        );
    }
}

/// A spheroid turned about its own axis is the same solid.
#[test]
fn a_spheroid_and_itself_turned_are_one_solid() {
    for (a, b) in [(6.0, 3.0), (3.0, 6.0), (4.0, 4.0)] {
        for pose in poses() {
            for op in [Inter, Union, Diff] {
                let mut m = BRepModel::new();
                let s = spheroid(&mut m, a, b, Point3::ORIGIN);
                let t = spheroid(&mut m, a, b, Point3::ORIGIN);
                let turn = Matrix4::from_axis_angle(&Vector3::Z, 1.0).unwrap();
                place(&mut m, t, pose * turn);
                place(&mut m, s, pose);
                let v = volume(&mut m, s);
                let got = boolean(&mut m, s, t, op, BooleanOptions::default());
                if op == Diff {
                    assert!(
                        matches!(got, Err(GeneralBooleanError::EmptyResult)),
                        "{a} {b}: {got:?}"
                    );
                } else {
                    let r = got.unwrap_or_else(|e| panic!("{a} {b} {op:?}: {e}"));
                    sound(&mut m, r, "one solid");
                    assert!((volume(&mut m, r) - v).abs() < 1e-9 * v);
                }
            }
        }
    }
}

/// The result is the next operand: a spheroid cut by a plane, bored along
/// its axis, then cut across the bore.
#[test]
fn a_cut_spheroid_is_cut_again() {
    let (a, b, r) = (6.0_f64, 3.0, 2.0_f64);
    let mut m = BRepModel::new();
    let s = spheroid(&mut m, a, b, Point3::ORIGIN);
    let top = block(&mut m, [-8.0, -8.0, 1.0], [8.0, 8.0, 8.0]);
    let s = boolean(&mut m, s, top, Diff, BooleanOptions::default()).expect("first");
    let bore = rod(&mut m, Point3::ORIGIN, Vector3::Z, r, 20.0);
    let s = boolean(&mut m, s, bore, Diff, BooleanOptions::default()).expect("second");
    let half = block(&mut m, [0.0, -9.0, -9.0], [9.0, 9.0, 9.0]);
    let s = boolean(&mut m, s, half, Diff, BooleanOptions::default()).expect("third");
    sound(&mut m, s, "cut three times");
    // Below z = 1, outside the bore: rings from r out to the wall.
    let half_height = |r: f64| b * (1.0 - r * r / (a * a)).sqrt();
    let ring_top = 1.0_f64;
    let rho1 = a * (1.0 - ring_top * ring_top / (b * b)).sqrt();
    let shell = |lo: f64, hi: f64| {
        // ∫ 2πρ b√(1-ρ²/a²) dρ
        TAU * a * a * b / 3.0
            * ((1.0 - lo * lo / (a * a)).powf(1.5) - (1.0 - hi * hi / (a * a)).max(0.0).powf(1.5))
    };
    assert!(half_height(rho1) - ring_top < 1e-12);
    let want = 0.5 * (shell(r, a) + PI * (rho1 * rho1 - r * r) * ring_top + shell(rho1, a));
    let got = volume(&mut m, s);
    assert!((got - want).abs() < 1e-9 * want, "{got} want {want}");
}

#[test]
fn planes_and_rods_cut_a_paraboloid() {
    let all = 256.0 * PI;
    let mut m = BRepModel::new();
    let s = cup(&mut m);
    assert!((volume(&mut m, s) - all).abs() < 1e-9 * all);
    balanced(
        "cup, square",
        &|m| (cup(m), block(m, [-9.0, -9.0, -2.0], [9.0, 9.0, 3.0])),
        Some(36.0 * PI),
    );
    balanced(
        "cup, a sliver of its tip",
        &|m| (cup(m), block(m, [-9.0, -9.0, -2.0], [9.0, 9.0, 0.01])),
        Some(4.0 * PI * 1e-4),
    );
    balanced(
        "cup, along the axis",
        &|m| (cup(m), block(m, [0.0, -9.0, -2.0], [9.0, 9.0, 9.0])),
        Some(0.5 * all),
    );
    balanced(
        "cup, beside the axis",
        &|m| (cup(m), block(m, [2.0, -9.0, -2.0], [9.0, 9.0, 9.0])),
        None,
    );
    // Under z = m x + c: a disc of radius² 8c + 16m² seen from above.
    let (slope, up) = (0.3_f64, 2.0);
    let r2 = 8.0 * up + 16.0 * slope * slope;
    balanced(
        "cup, slanting",
        &|m| {
            let s = cup(m);
            let c = block(m, [-30.0, -30.0, -40.0], [30.0, 30.0, 0.0]);
            let turn = Matrix4::from_axis_angle(&Vector3::Y, -slope.atan()).unwrap();
            let lift = Matrix4::from_translation(&Vector3::new(0.0, 0.0, up));
            (s, place(m, c, lift * turn))
        },
        Some(PI * r2 * r2 / 16.0),
    );
    balanced(
        "cup, bored",
        &|m| (cup(m), rod(m, Point3::ORIGIN, Vector3::Z, 2.0, 40.0)),
        Some(31.0 * PI),
    );
}

#[test]
fn planes_and_rods_cut_a_hyperboloid() {
    let (a, b, h) = (2.0_f64, 3.0_f64, 4.0_f64);
    let part = |z: f64| PI * (a * a * z + (a / b) * (a / b) * z.powi(3) / 3.0);
    let mut m = BRepModel::new();
    let s = waist(&mut m, a, b, h);
    let all = 2.0 * part(h);
    assert!((volume(&mut m, s) - all).abs() < 1e-9 * all);
    balanced(
        "waist, square",
        &|m| {
            (
                waist(m, a, b, h),
                block(m, [-9.0, -9.0, 1.0], [9.0, 9.0, 9.0]),
            )
        },
        Some(part(h) - part(1.0)),
    );
    balanced(
        "waist, along the axis",
        &|m| {
            (
                waist(m, a, b, h),
                block(m, [0.0, -9.0, -9.0], [9.0, 9.0, 9.0]),
            )
        },
        Some(0.5 * all),
    );
    for x in [1.0, 2.5] {
        balanced(
            &format!("waist, beside the axis by {x}"),
            &|m| {
                (
                    waist(m, a, b, h),
                    block(m, [x, -9.0, -9.0], [9.0, 9.0, 9.0]),
                )
            },
            None,
        );
    }
    balanced(
        "waist, slanting through its middle",
        &|m| {
            let s = waist(m, a, b, h);
            let c = block(m, [-30.0, -30.0, 0.0], [30.0, 30.0, 40.0]);
            (
                s,
                place(m, c, Matrix4::from_axis_angle(&Vector3::Y, 0.4).unwrap()),
            )
        },
        Some(0.5 * all),
    );
    for r in [1.0_f64, 2.5] {
        // Within r of the axis: the whole height as far as the neck, less
        // the hollow beside it past that.
        let gone = if r > a {
            // ∫ 2πρ 2b√(ρ²/a² - 1) dρ from the neck to r
            4.0 / 3.0 * PI * a * a * b * (r * r / (a * a) - 1.0).powf(1.5)
        } else {
            0.0
        };
        balanced(
            &format!("waist, bored by {r}"),
            &|m| {
                (
                    waist(m, a, b, h),
                    rod(m, Point3::ORIGIN, Vector3::Z, r, 40.0),
                )
            },
            Some(PI * r * r * 2.0 * h - gone),
        );
    }
}

/// The solid under the arc from `(0, -4)` to `(0, 4)` of the circle of
/// radius 5 about `(side·3, 0)`: a lemon for `side = -1`, an apple for `1`.
fn spindle(m: &mut BRepModel, side: f64, at: Point3) -> u32 {
    let tip = 4.0_f64.atan2(-3.0 * side);
    turned(
        m,
        vec![
            ProfileEdge::Arc {
                center: [3.0 * side, 0.0],
                radius: 5.0,
                start_angle: -tip,
                end_angle: tip,
                ccw: true,
            },
            line([0.0, 4.0], [0.0, -4.0]),
        ],
        at,
    )
}

/// A lemon's volume from `z` to its tip, `π ∫ (√(25-t²) - 3)² dt`.
fn lemon_above(z: f64) -> f64 {
    let part = |t: f64| {
        let root = (25.0 - t * t).sqrt();
        34.0 * t - t * t * t / 3.0 - 3.0 * (t * root + 25.0 * (t / 5.0).asin())
    };
    PI * (part(4.0) - part(z))
}

/// The lemon by its closed form; the apple by Pappus, whose rule for the
/// whole disc counts the lemon as less than nothing.
#[test]
fn a_lemon_and_an_apple_measure_as_their_closed_forms() {
    let mut m = BRepModel::new();
    let lemon = spindle(&mut m, -1.0, Point3::new(20.0, 1.0, 2.0));
    let apple = spindle(&mut m, 1.0, Point3::ORIGIN);
    let (l, a) = (
        m.mass_properties_for(lemon).unwrap(),
        m.mass_properties_for(apple).unwrap(),
    );
    let want = 2.0 * lemon_above(0.0);
    assert!((l.volume - want).abs() < 1e-9 * want, "{} {want}", l.volume);
    let want = want + 150.0 * PI * PI;
    assert!((a.volume - want).abs() < 1e-9 * want, "{} {want}", a.volume);
    // Pappus again: the arc's length times the way its middle travels.
    let h = 4.0_f64.atan2(3.0);
    for (got, half, sign) in [(l.surface_area, h, -1.0), (a.surface_area, PI - h, 1.0)] {
        let want = TAU * (sign * 3.0 * 5.0 * 2.0 * half + 2.0 * 25.0 * half.sin());
        assert!((got - want).abs() < 1e-9 * want, "area {got} want {want}");
    }
    sound(&mut m, lemon, "lemon");
    sound(&mut m, apple, "apple");
}

#[test]
fn planes_cut_a_lemon() {
    let whole = 2.0 * lemon_above(0.0);
    for z in [0.0, 1.5, 3.99, 3.9999] {
        balanced(
            &format!("lemon square at {z}"),
            &|m| {
                (
                    spindle(m, -1.0, Point3::ORIGIN),
                    block(m, [-7.0, -7.0, z], [7.0, 7.0, 7.0]),
                )
            },
            Some(lemon_above(z)),
        );
    }
    balanced(
        "lemon along its axis",
        &|m| {
            (
                spindle(m, -1.0, Point3::ORIGIN),
                block(m, [0.0, -7.0, -7.0], [7.0, 7.0, 7.0]),
            )
        },
        Some(0.5 * whole),
    );
}

#[test]
fn a_plane_along_its_axis_cuts_an_apple() {
    let whole = 2.0 * lemon_above(0.0) + 150.0 * PI * PI;
    balanced(
        "apple along its axis",
        &|m| {
            (
                spindle(m, 1.0, Point3::ORIGIN),
                block(m, [0.0, -12.0, -12.0], [12.0, 12.0, 12.0]),
            )
        },
        Some(0.5 * whole),
    );
}

/// Between its rim and the tip it keeps, a spindle is cut square again: the
/// tip is a place on the face with no edge to show it.
#[test]
fn a_cut_lemon_and_a_cut_apple_are_cut_again() {
    for side in [-1.0, 1.0] {
        let mut m = BRepModel::new();
        let whole = spindle(&mut m, side, Point3::ORIGIN);
        let all = volume(&mut m, whole);
        let above = |m: &mut BRepModel, z: f64| block(m, [-9.0, -9.0, z], [9.0, 9.0, 9.0]);
        let top = above(&mut m, 2.0);
        let s = boolean(&mut m, whole, top, Diff, BooleanOptions::default()).expect("first");
        let left = volume(&mut m, s);
        if side < 0.0 {
            let want = all - lemon_above(2.0);
            assert!((left - want).abs() < 1e-9 * want, "{left} want {want}");
        }
        let mut parts = Vec::new();
        for op in [Diff, Inter] {
            let mut m = BRepModel::new();
            let whole = spindle(&mut m, side, Point3::ORIGIN);
            let top = above(&mut m, 2.0);
            let s = boolean(&mut m, whole, top, Diff, BooleanOptions::default()).expect("first");
            let top = above(&mut m, 0.75);
            let s = boolean(&mut m, s, top, op, BooleanOptions::default())
                .unwrap_or_else(|e| panic!("side {side}: cut again: {e}"));
            sound(&mut m, s, "cut again");
            parts.push(volume(&mut m, s));
        }
        assert!(
            (parts[0] + parts[1] - left).abs() < 1e-9 * left,
            "side {side}: {parts:?} of {left}"
        );
    }
}

/// Half a hyperboloid's waist, a face much wider in its chart than it is on
/// the surface: its mesh is as large as the face, with no facet standing
/// off it.
#[test]
fn a_half_waist_is_meshed_on_its_surface() {
    let mut m = BRepModel::new();
    let s = waist(&mut m, 2.0, 3.0, 4.0);
    let b = block(&mut m, [0.0, -9.0, -9.0], [9.0, 9.0, 9.0]);
    let s = boolean(&mut m, s, b, Diff, BooleanOptions::default()).expect("half");
    let exact = m.mass_properties_for(s).expect("mass").surface_area;
    let held = m.solids.get(s).expect("solid");
    let params = TessellationParams::mass_properties(held, &m);
    let mesh = tessellate_solid(held, &m, &params);
    let mut area = 0.0;
    let mut off = 0;
    for t in &mesh.triangles {
        let [a, b, c] = t.map(|i| &mesh.vertices[i as usize]);
        let x = (b.position - a.position).cross(&(c.position - a.position));
        area += 0.5 * x.magnitude();
        let n = (a.normal + b.normal + c.normal)
            .normalize()
            .expect("normal");
        off += usize::from(x.dot(&n) < 0.99 * x.magnitude());
    }
    assert_eq!(off, 0, "facets stand off the surface");
    assert!((area - exact).abs() < 2e-4 * exact, "{area} for {exact}");
}

/// A corner along the axis takes a quarter of a solid out: what is left runs
/// three quarters of the way round each pole, the far way from the one side of
/// the cut to the other.
#[test]
fn a_corner_along_its_axis_takes_a_quarter() {
    let corner = |m: &mut BRepModel| block(m, [0.0, 0.0, -20.0], [20.0, 20.0, 20.0]);
    let all = 4.0 / 3.0 * PI * 36.0 * 3.0;
    balanced(
        "spheroid less a quarter",
        &|m| (spheroid(m, 6.0, 3.0, Point3::ORIGIN), corner(m)),
        Some(0.25 * all),
    );
    balanced(
        "cup less a quarter",
        &|m| (cup(m), corner(m)),
        Some(64.0 * PI),
    );
    balanced(
        "lemon less a quarter",
        &|m| (spindle(m, -1.0, Point3::ORIGIN), corner(m)),
        Some(0.5 * lemon_above(0.0)),
    );
    // A half along the plane its one edge lies in: that edge is then a cut.
    balanced(
        "lemon parted along its own edge",
        &|m| {
            (
                spindle(m, -1.0, Point3::ORIGIN),
                block(m, [-20.0, 0.0, -20.0], [20.0, 20.0, 20.0]),
            )
        },
        Some(lemon_above(0.0)),
    );
    balanced(
        "apple less a quarter",
        &|m| (spindle(m, 1.0, Point3::ORIGIN), corner(m)),
        None,
    );
}

/// Round a spindle's tips no one normal says which side a point is on. Points
/// all round both tips, and far off them, against the closed form: of the
/// whole lemon and apple, and of the parts a corner along the axis cuts.
#[test]
fn points_round_a_spindles_tips_are_on_their_side() {
    let far = poses()[2];
    for side in [-1.0, 1.0] {
        for part in ["whole", "quarter", "rest"] {
            let mut m = BRepModel::new();
            let a = spindle(&mut m, side, Point3::ORIGIN);
            let s = if part == "whole" {
                a
            } else {
                let b = block(&mut m, [0.0, 0.0, -20.0], [20.0, 20.0, 20.0]);
                let op = if part == "quarter" { Inter } else { Diff };
                boolean(&mut m, a, b, op, BooleanOptions::default())
                    .unwrap_or_else(|e| panic!("{side} {part}: {e}"))
            };
            place(&mut m, s, far);
            let holds = |p: &Point3| {
                let (r, half) = (p.x.hypot(p.y), (25.0 - p.z * p.z).max(0.0).sqrt());
                // Past its tips the lemon has ended and the apple is hollow.
                let past = p.z.abs() >= 4.0;
                let round = r < 3.0 * side + half && !(past && (side < 0.0 || r < 3.0 - half));
                let corner = p.x > 0.0 && p.y > 0.0;
                round
                    && match part {
                        "quarter" => corner,
                        "rest" => !corner,
                        _ => true,
                    }
            };
            let mut points = Vec::new();
            for tip in [-4.0, 4.0] {
                for reach in [0.05, 0.7, 15.0] {
                    for k in 0..60 {
                        // Turned by the golden angle, so none is on a cut.
                        let z = 1.0 - (2.0 * k as f64 + 1.0) / 60.0;
                        let (r, t) = ((1.0 - z * z).sqrt(), 2.399_963 * k as f64 + 0.1);
                        points.push(
                            Point3::new(0.0, 0.0, tip)
                                + Vector3::new(r * t.cos(), r * t.sin(), z) * reach,
                        );
                    }
                }
            }
            let there: Vec<Point3> = points.iter().map(|p| far.transform_point(p)).collect();
            let found = classify_points(&m, s, &there, 1e-7);
            for (p, class) in points.iter().zip(found) {
                let want = if holds(p) {
                    PointClass::Inside
                } else {
                    PointClass::Outside
                };
                assert_eq!(class, want, "{side} {part} {p:?}");
            }
        }
    }
}

/// Two solids that touch at one point share nothing there, and joined they
/// are the two of them: tip to tip, side to side, and a lemon stood on its
/// tip.
#[test]
fn solids_that_touch_at_a_point_stay_themselves() {
    for (a, b, by) in [
        (6.0, 3.0, [0.0, 0.0, 6.0]),
        (3.0, 6.0, [0.0, 0.0, 12.0]),
        (6.0, 3.0, [12.0, 0.0, 0.0]),
    ] {
        apart(&format!("{a} {b} beside its like"), &|m| {
            (
                spheroid(m, a, b, Point3::ORIGIN),
                spheroid(m, a, b, Point3::new(by[0], by[1], by[2])),
            )
        });
    }
    apart("a lemon on its tip", &|m| {
        (
            spindle(m, -1.0, Point3::ORIGIN),
            block(m, [-9.0, -9.0, 4.0], [9.0, 9.0, 9.0]),
        )
    });
}

/// Joined, the two keep both their volumes; cut, the first keeps its own.
fn apart(name: &str, make: Make<'_>) {
    for (k, pose) in poses().into_iter().enumerate() {
        for op in [Union, Diff] {
            let mut m = BRepModel::new();
            let (a, b) = make(&mut m);
            place(&mut m, a, pose);
            place(&mut m, b, pose);
            let (va, vb) = (volume(&mut m, a), volume(&mut m, b));
            let s = boolean(&mut m, a, b, op, BooleanOptions::default())
                .unwrap_or_else(|e| panic!("{name}, pose {k}, {op:?}: {e}"));
            sound(&mut m, s, &format!("{name}, pose {k}, {op:?}"));
            let want = if op == Union { va + vb } else { va };
            let got = volume(&mut m, s);
            assert!(
                (got - want).abs() <= 1e-9 * want,
                "{name}, pose {k}, {op:?}: {got}, want {want}"
            );
        }
    }
}

/// Points, rays, sections and distances of cut solids answer as their closed
/// forms do: half a spheroid through its axis, less what stands above z 1.
#[test]
fn queries_of_a_cut_spheroid_answer_as_its_closed_form() {
    let mut m = BRepModel::new();
    let s = spheroid(&mut m, 6.0, 3.0, Point3::ORIGIN);
    let b = block(&mut m, [0.0, -20.0, -20.0], [20.0, 20.0, 1.0]);
    let s = boolean(&mut m, s, b, Inter, BooleanOptions::default()).expect("cut");
    let beyond = |p: Point3| {
        ((p.x * p.x + p.y * p.y) / 36.0 + p.z * p.z / 9.0 - 1.0)
            .max(-p.x)
            .max(p.z - 1.0)
    };
    let mut seed = 0.3_f64;
    let mut next = |lo: f64, hi: f64| {
        seed = (seed * 997.0 + 0.618_033_988_749_895).fract();
        lo + (hi - lo) * seed
    };
    let mut points = Vec::new();
    while points.len() < 3000 {
        let p = Point3::new(next(-2.0, 7.0), next(-7.0, 7.0), next(-4.0, 2.0));
        if beyond(p).abs() > 1e-6 {
            points.push(p);
        }
    }
    let found = classify_points(&m, s, &points, 1e-7);
    for (p, c) in points.iter().zip(found) {
        assert_eq!(c == PointClass::Inside, beyond(*p) < 0.0, "{p:?}");
    }

    // Every ray from outside: where it goes in and out of the closed form.
    let mut struck = 0;
    for _ in 0..400 {
        let from = Point3::new(next(-9.0, -8.0), next(-8.0, 8.0), next(-6.0, 6.0));
        let to = Point3::new(next(0.0, 6.0), next(-6.0, 6.0), next(-3.0, 1.0));
        let d = (to - from).normalize().unwrap();
        let (qa, qb, qc) = (
            (d.x * d.x + d.y * d.y) / 36.0 + d.z * d.z / 9.0,
            (from.x * d.x + from.y * d.y) / 36.0 + from.z * d.z / 9.0,
            (from.x * from.x + from.y * from.y) / 36.0 + from.z * from.z / 9.0 - 1.0,
        );
        let inside = qb * qb - qa * qc;
        let (mut lo, mut hi) = if inside > 0.0 {
            ((-qb - inside.sqrt()) / qa, (-qb + inside.sqrt()) / qa)
        } else {
            (1.0, 0.0)
        };
        // x ≥ 0 and z ≤ 1 along it.
        lo = lo.max(-from.x / d.x);
        let top = (1.0 - from.z) / d.z;
        if d.z > 0.0 {
            hi = hi.min(top);
        } else {
            lo = lo.max(top);
        }
        if (hi - lo).abs() < 1e-3 {
            continue;
        }
        let hits = raycast_all(&m, s, from, d).expect("ray decided");
        if hi < lo {
            assert!(hits.is_empty(), "{from:?} {d:?}: {hits:?}");
        } else {
            struck += 1;
            assert_eq!(hits.len(), 2, "{from:?} {d:?}: {hits:?}");
            for (h, t) in hits.iter().zip([lo, hi]) {
                assert!((h.distance - t).abs() < 1e-8, "{h:?}, want {t}");
            }
        }
    }
    assert!(struck > 100, "{struck} rays struck");

    // A section square to the axis is half a disc, one along it part of an
    // ellipse; the caps are of chords, each a little short.
    let area = |at: Point3, n: Vector3| -> f64 {
        section_solid_by_plane(&m, s, at, n, Tolerance::default())
            .expect("section")
            .iter()
            .flat_map(|c| {
                c.indices.iter().map(|t| {
                    let [a, b, d] = t.map(|i| c.vertices[i as usize]);
                    0.5 * (b - a).cross(&(d - a)).magnitude()
                })
            })
            .sum()
    };
    let half_disc = 0.5 * PI * 36.0 * (1.0 - 1.0 / 9.0);
    let got = area(Point3::new(0.0, 0.0, -1.0), Vector3::Z);
    assert!(
        (got - half_disc).abs() < 5e-3 * half_disc,
        "{got} {half_disc}"
    );
    // Under z = 1 the ellipse holds π/2 + asin(1/3) + (1/3)√(8/9) of ab,
    // half of it on this side.
    let third = 1.0_f64 / 3.0;
    let quarter = 0.5 * 18.0 * (0.5 * PI + third.asin() + third * (8.0_f64 / 9.0).sqrt());
    let got = area(Point3::ORIGIN, Vector3::Y);
    assert!((got - quarter).abs() < 5e-3 * quarter, "{got} {quarter}");

    // How far it is from a block below its foot and one beside its widest.
    let below = block(&mut m, [-20.0, -20.0, -9.0], [20.0, 20.0, -5.0]);
    let beside = block(&mut m, [8.0, -20.0, -20.0], [9.0, 20.0, 20.0]);
    for (other, want) in [(below, 2.0), (beside, 2.0)] {
        let d = solid_distance(&m, s, other).expect("distance");
        assert!((d.distance - want).abs() < 1e-7, "{} {want}", d.distance);
        assert!(d.lower_bound <= want + 1e-9, "{}", d.lower_bound);
    }
}

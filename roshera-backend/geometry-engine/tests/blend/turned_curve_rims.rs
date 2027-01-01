// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The rim of a face that is any curve turned about the axis.
//!
//! Two measures. An arc drawn as a spline is the arc: every rim of
//! [`super::coaxial_rims`] that has one keeps its figures. And round a half
//! ellipsoid the ball and the bevel are found here by halving, and what they take
//! added up ring by ring.

use super::changing_round::volume;
use super::coaxial_rims::{blend, edges_of, largest_named, rim, turned_edges, RIMS};
use super::mixed_corner;
use super::rim_rides::{block, combined};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::BooleanOp;
use geometry_engine::operations::extrude::{ProfileLoop, ProfileRegion};
use geometry_engine::operations::revolve::revolve_profile_regions_strict;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::SurfaceType;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use std::f64::consts::{FRAC_PI_2, PI};

/// An arc as rational quadratics, none more than a quarter turn.
fn spline(e: ProfileEdge) -> ProfileEdge {
    let ProfileEdge::Arc {
        center,
        radius,
        start_angle,
        end_angle,
        ..
    } = e
    else {
        return e;
    };
    let turn = end_angle - start_angle;
    let pieces = (turn.abs() / FRAC_PI_2 - 1e-9).ceil().max(1.0) as usize;
    let half = 0.5 * turn / pieces as f64;
    let at = |a: f64, r: f64| [center[0] + r * a.cos(), center[1] + r * a.sin()];
    let mut control_points = vec![at(start_angle, radius)];
    let (mut weights, mut knots) = (vec![1.0], vec![0.0; 3]);
    for k in 0..pieces {
        let from = start_angle + 2.0 * half * k as f64;
        control_points.push(at(from + half, radius / half.cos()));
        control_points.push(at(from + 2.0 * half, radius));
        weights.extend([half.cos(), 1.0]);
        let end = if k + 1 == pieces { 3 } else { 2 };
        knots.extend(vec![(k + 1) as f64; end]);
    }
    ProfileEdge::Nurbs {
        degree: 2,
        control_points,
        weights: Some(weights),
        knots,
    }
}

fn type_of(m: &BRepModel, face: u32) -> SurfaceType {
    let id = m.faces.get(face).unwrap().surface_id;
    m.surfaces.get(id).unwrap().surface_type()
}

#[test]
fn an_arc_drawn_as_a_spline_is_blended_as_the_arc() {
    let (mut wrong, mut made) = (Vec::new(), 0);
    for case in RIMS {
        let drawn: Vec<ProfileEdge> = edges_of(case.section).into_iter().map(spline).collect();
        let curved = |e: &ProfileEdge| matches!(e, ProfileEdge::Nurbs { .. });
        if !drawn.iter().any(curved) {
            continue;
        }
        for &(size, rounded, chamfered) in case.sizes {
            for (round, want) in [(true, rounded), (false, chamfered)] {
                let mut m = BRepModel::new();
                let s = turned_edges(&mut m, drawn.clone());
                let e = rim(&m, s, case.at);
                let what = format!("{}, {size}, round {round}", case.name);
                match blend(&mut m, s, e, size, round) {
                    Ok(faces) => {
                        let (got, sound) = (volume(&m, s), m.certify_solid(s).is_sound());
                        let kind = type_of(&m, faces[0]);
                        if (got - want).abs() > 1e-6 || !sound {
                            wrong.push(format!("{what}: {kind:?}, {got} for {want}, {sound}"));
                        }
                        made += 1;
                    }
                    Err(e) => wrong.push(format!("{what}: {e}")),
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
    assert!(made > 20, "{made} rims");
}

/// Half an ellipsoid, `WIDE` across from its axis and `TALL`, on its flat side.
const WIDE: f64 = 6.0;
const TALL: f64 = 4.0;

fn dome(m: &mut BRepModel) -> SolidId {
    let quarter = ProfileEdge::Nurbs {
        degree: 2,
        control_points: vec![[WIDE, 0.0], [WIDE, TALL], [0.0, TALL]],
        weights: Some(vec![1.0, 0.5_f64.sqrt(), 1.0]),
        knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    };
    let line = |start, end| ProfileEdge::Line { start, end };
    let base = line([0.0, 0.0], [WIDE, 0.0]);
    turned_edges(m, vec![base, quarter, line([0.0, TALL], [0.0, 0.0])])
}

fn on(a: f64) -> [f64; 2] {
    [WIDE * a.cos(), TALL * a.sin()]
}

fn apart(p: [f64; 2], q: [f64; 2]) -> f64 {
    (p[0] - q[0]).hypot(p[1] - q[1])
}

/// Where `below` stops holding between `lo`, where it does, and `hi`.
fn halved(mut lo: f64, mut hi: f64, below: impl Fn(f64) -> bool) -> f64 {
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        if below(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// The place of the dome's side nearest `q`, a point inside near its foot.
fn nearest(q: [f64; 2]) -> f64 {
    // Square to the side, `q` is as far one way along it as the other.
    let along = |a: f64| {
        let p = on(a);
        (q[0] - p[0]) * -WIDE * a.sin() + (q[1] - p[1]) * TALL * a.cos()
    };
    halved(0.0, FRAC_PI_2, |a| along(a) > 0.0)
}

/// What is taken off the dome below `top`, where the blend's section is `inner`
/// away from the axis.
fn taken(top: f64, inner: impl Fn(f64) -> f64) -> f64 {
    let steps = 200_000;
    // Close together at both ends, where the ball's arc runs flat.
    let at = |i: usize| FRAC_PI_2 * (i as f64 + 0.5) / steps as f64 * 2.0;
    (0..steps)
        .map(|i| {
            let a = at(i);
            let z = 0.5 * top * (1.0 - a.cos());
            let out = WIDE * WIDE * (1.0 - (z / TALL).powi(2));
            let width = 0.5 * top * a.sin() * PI / steps as f64;
            PI * (out - inner(z).powi(2)) * width
        })
        .sum()
}

#[test]
fn a_dome_is_rounded_and_bevelled_round_its_foot() {
    let whole = 2.0 / 3.0 * PI * WIDE * WIDE * TALL;
    for size in [0.2, 0.7, 1.3] {
        // The ball on the flat, as far out as it goes.
        let x = halved(0.0, WIDE, |x| {
            let q = [x, size];
            apart(q, on(nearest(q))) > size
        });
        let foot = on(nearest([x, size]));
        let ball = |z: f64| x + (size * size - (z - size).powi(2)).max(0.0).sqrt();
        let rounded = whole - taken(foot[1], ball);

        let corner = [WIDE, 0.0];
        let foot = on(halved(0.0, FRAC_PI_2, |a| apart(on(a), corner) < size));
        let from = WIDE - size;
        let line = |z: f64| from + (foot[0] - from) * z / foot[1];
        let bevelled = whole - taken(foot[1], line);

        for (round, want, kind) in [
            (true, rounded, SurfaceType::Torus),
            (false, bevelled, SurfaceType::Cone),
        ] {
            let mut m = BRepModel::new();
            let s = dome(&mut m);
            assert!((volume(&m, s) - whole).abs() < 1e-7);
            let e = rim(&m, s, (WIDE, 0.0));
            let faces = blend(&mut m, s, e, size, round).unwrap();
            assert_eq!(type_of(&m, faces[0]), kind);
            let got = volume(&m, s);
            assert!((got - want).abs() < 1e-6, "{size}, {round}: {got}, {want}");
            let c = m.certify_solid(s);
            assert!(c.is_sound(), "{size}, {round}: {c:?}");
        }
    }
}

/// A size that is too large names the largest, and that is the largest.
#[test]
fn a_dome_names_the_largest_that_fits() {
    for round in [true, false] {
        let go = |size: f64| {
            let mut m = BRepModel::new();
            let s = dome(&mut m);
            let e = rim(&m, s, (WIDE, 0.0));
            blend(&mut m, s, e, size, round).map(|_| m.certify_solid(s).is_sound())
        };
        let largest = largest_named(&go(9.0).unwrap_err().to_string());
        assert!(largest > 1.5 && largest < WIDE, "{largest}");
        assert!(go(0.99 * largest).unwrap(), "{round}: {largest}");
        assert!(go(1.01 * largest).is_err(), "{round}: {largest}");
    }
}

/// A ring turned from one closed spline, begun a little below where it is cut flat: the
/// surface begins and ends nearer to the rim than the blend goes. What is taken is turned
/// from its section, closed by many straights.
#[test]
fn a_rim_beside_where_a_turned_spline_begins_is_blended() {
    let poles: Vec<[f64; 2]> = (0..13)
        .map(|k| {
            let t = std::f64::consts::TAU * f64::from(k) / 10.0;
            [8.0 + 4.0 * t.cos(), 3.0 * t.sin()]
        })
        .collect();
    let at = |t: f64| {
        let k = (t.floor() as usize).min(9);
        let u = t - k as f64;
        let v = 1.0 - u;
        let b = [
            v * v * v / 6.0,
            (3.0 * u * u * u - 6.0 * u * u + 4.0) / 6.0,
            (-3.0 * u * u * u + 3.0 * u * u + 3.0 * u + 1.0) / 6.0,
            u * u * u / 6.0,
        ];
        [0, 1].map(|i| (0..4).map(|j| b[j] * poles[k + j][i]).sum::<f64>())
    };
    let flat = at(0.0)[1] + 0.1;
    // Down the outside from the flat, going back past where the spline begins.
    let (mut under, mut over) = (0.0, 0.5);
    for _ in 0..50 {
        let middle = 0.5 * (under + over);
        if at(middle)[1] < flat {
            under = middle;
        } else {
            over = middle;
        }
    }
    let side = |i: u32| at((under - f64::from(i) * 1e-3).rem_euclid(10.0));
    let corner = side(0);
    let turned = |section: &[[f64; 2]]| {
        let next = section.iter().cycle().skip(1);
        let cones = section.iter().zip(next).map(|(a, b)| {
            let across = a[0] * a[0] + a[0] * b[0] + b[0] * b[0];
            PI / 3.0 * (b[1] - a[1]) * across
        });
        cones.sum::<f64>().abs()
    };
    const SIZE: f64 = 0.5;
    let gap = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
    let wall = |to: u32| (0..=to).map(side);
    let far = (0..2_000).find(|&i| gap(side(i), corner) >= SIZE).unwrap();
    // Just as far back, between the two places looked at.
    let (short, long) = (side(far - 1), side(far));
    let part = (SIZE - gap(short, corner)) / (gap(long, corner) - gap(short, corner));
    let end = [0, 1].map(|i| short[i] + part * (long[i] - short[i]));
    let mut bevel = vec![[corner[0] - SIZE, flat], corner];
    bevel.extend(wall(far - 1).chain([end]));
    // The ball's centre as far below the flat, and in from the nearest of the wall.
    let nearest = |c: [f64; 2]| {
        let of = |&i: &u32| gap(side(i), c);
        let i = (0..2_000).min_by(|a, b| of(a).total_cmp(&of(b)));
        i.unwrap()
    };
    let (mut low, mut high) = (corner[0] - 2.0, corner[0]);
    for _ in 0..40 {
        let middle = 0.5 * (low + high);
        let c = [middle, flat - SIZE];
        if gap(side(nearest(c)), c) > SIZE {
            low = middle;
        } else {
            high = middle;
        }
    }
    let centre = [low, flat - SIZE];
    let foot = side(nearest(centre));
    let end = (foot[1] - centre[1]).atan2(foot[0] - centre[0]);
    let mut round = vec![[centre[0], flat], corner];
    round.extend(wall(nearest(centre)));
    round.extend((0..=2000).map(|i| {
        let a = end + (FRAC_PI_2 - end) * f64::from(i) / 2000.0;
        [centre[0] + SIZE * a.cos(), centre[1] + SIZE * a.sin()]
    }));
    for (rounded, want) in [(true, turned(&round)), (false, turned(&bevel))] {
        let mut m = BRepModel::new();
        let outline = ProfileEdge::Nurbs {
            degree: 3,
            control_points: poles.clone(),
            weights: None,
            knots: (0..17).map(f64::from).collect(),
        };
        let region = ProfileRegion {
            outer: ProfileLoop::Edges(vec![outline]),
            holes: Vec::new(),
        };
        let ring = revolve_profile_regions_strict(
            &mut m,
            Point3::ORIGIN,
            Vector3::X,
            Vector3::Z,
            &[region],
            [0.0, 0.0],
            [0.0, 1.0],
            std::f64::consts::TAU,
            32,
            Tolerance::default(),
        );
        let above = block(&mut m, [-20.0, -20.0, flat], [40.0, 40.0, 20.0]);
        let s = combined(&mut m, ring.unwrap(), above, BooleanOp::Difference);
        let on_rim = |e: &EdgeId| {
            let e = m.edges.get(*e).unwrap();
            [0.0, 0.3, 0.7].iter().all(|t| {
                let p = e.evaluate(*t, &m.curves).unwrap();
                (p.x.hypot(p.y) - corner[0]).abs() < 1e-7 && (p.z - flat).abs() < 1e-7
            })
        };
        let rims: Vec<EdgeId> = mixed_corner::edges_of(&m, s)
            .into_keys()
            .filter(on_rim)
            .collect();
        assert_eq!(rims.len(), 1);
        let e = rims[0];
        let before = volume(&m, s);
        blend(&mut m, s, e, SIZE, rounded).unwrap_or_else(|e| panic!("round {rounded}: {e}"));
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "round {rounded}: {c:?}");
        let got = before - volume(&m, s);
        assert!(
            (got - want).abs() < 2e-5 * want,
            "round {rounded}: {got} {want}"
        );
    }
}

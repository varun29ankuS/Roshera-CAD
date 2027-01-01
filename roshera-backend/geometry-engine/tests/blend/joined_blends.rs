// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Blends along edges that run on into one another: the loop round a plate, a
//! pocket or a slot whose corners are rounded, whether the corners were drawn
//! round or rounded by an earlier call.
//!
//! The volumes are closed forms. A blend's section takes the area `A` between
//! the corner and the ball (or the bevel), whose middle is `x` from the wall;
//! along a straight it takes `A` times the length, round a corner of radius `R`
//! turning by `f` it takes `A f (R - x)` where the solid is inside the corner and
//! `A f (R + x)` where it is outside (Pappus). A round of radius `r` has
//! `A = r^2 (1 - pi/4)` and `A x = r^3 (5/6 - pi/4)`; a bevel of `d` has
//! `A = d^2/2`, `A x = d^3/6`.

use super::changing_round::volume;
use super::mixed_corner::{assert_smooth, boxed, edges_of, options, position, HOLLOW};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::chamfer::{
    chamfer_edges, ChamferOptions, ChamferType, PropagationMode as Along,
};
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::fillet::{
    fillet_edges, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::operations::OperationResult;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::queries::point::{classify_points, nearest_boundary, PointClass};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use std::f64::consts::{FRAC_PI_4, PI, TAU};

/// A closed line of straights and arcs, each corner of `points` rounded by its
/// own radius (or left sharp at none), and what it measures.
pub(super) struct Outline {
    pub edges: Vec<ProfileEdge>,
    /// Lengths of the straights, and the arcs: radius, turn, and whether the
    /// inside of the outline is on the arc's own inside.
    pub straights: Vec<f64>,
    pub arcs: Vec<(f64, f64, bool)>,
    pub area: f64,
}

pub(super) fn outline(points: &[[f64; 2]], radii: &[f64]) -> Outline {
    let n = points.len();
    let sub = |a: [f64; 2], b: [f64; 2]| [a[0] - b[0], a[1] - b[1]];
    let len = |a: [f64; 2]| a[0].hypot(a[1]);
    let unit = |a: [f64; 2]| [a[0] / len(a), a[1] / len(a)];
    let on = |a: [f64; 2], d: [f64; 2], t: f64| [a[0] + t * d[0], a[1] + t * d[1]];
    let cross = |a: [f64; 2], b: [f64; 2]| a[0] * b[1] - a[1] * b[0];
    // How far each corner's arc starts from it.
    let cut: Vec<(f64, f64, f64)> = (0..n)
        .map(|i| {
            let into = unit(sub(points[i], points[(i + n - 1) % n]));
            let away = unit(sub(points[(i + 1) % n], points[i]));
            let turn = cross(into, away).atan2(into[0] * away[0] + into[1] * away[1]);
            (radii[i] * (turn.abs() / 2.0).tan(), turn, radii[i])
        })
        .collect();
    let mut out = Outline {
        edges: Vec::new(),
        straights: Vec::new(),
        arcs: Vec::new(),
        area: 0.0,
    };
    for i in 0..n {
        let j = (i + 1) % n;
        out.area += 0.5 * cross(points[i], points[j]);
        let d = unit(sub(points[j], points[i]));
        let (start, end) = (on(points[i], d, cut[i].0), on(points[j], d, -cut[j].0));
        out.edges.push(ProfileEdge::Line { start, end });
        out.straights.push(len(sub(end, start)));
        let (c, turn, r) = cut[j];
        if r == 0.0 {
            continue;
        }
        let left = turn.signum();
        let centre = [end[0] - left * r * d[1], end[1] + left * r * d[0]];
        let from = (end[1] - centre[1]).atan2(end[0] - centre[0]);
        out.edges.push(ProfileEdge::Arc {
            center: centre,
            radius: r,
            start_angle: from,
            end_angle: from + turn,
            ccw: turn > 0.0,
        });
        out.arcs.push((r, turn.abs(), turn > 0.0));
        out.area -= left * (r * c - 0.5 * r * r * turn.abs());
    }
    out
}

impl Outline {
    /// What a section of area `a` and first moment `m` off the wall takes along
    /// all of it; `inside` where it lies inside the outline.
    fn swept(&self, a: f64, m: f64, inside: bool) -> f64 {
        let straight: f64 = self.straights.iter().sum::<f64>() * a;
        let round: f64 = self
            .arcs
            .iter()
            .map(|&(r, turn, convex)| {
                let way = if convex == inside { -1.0 } else { 1.0 };
                turn * (r * a + way * m)
            })
            .sum();
        straight + round
    }

    pub(super) fn pieces(&self) -> usize {
        self.straights.len() + self.arcs.len()
    }
}

pub(super) fn round_section(r: f64) -> (f64, f64) {
    (
        r * r * (1.0 - FRAC_PI_4),
        r.powi(3) * (5.0 / 6.0 - FRAC_PI_4),
    )
}

fn bevel_section(d: f64) -> (f64, f64) {
    (d * d / 2.0, d.powi(3) / 6.0)
}

pub(super) const HEIGHT: f64 = 7.0;

pub(super) fn prism(m: &mut BRepModel, outer: &Outline, hole: Option<&Outline>) -> SolidId {
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(outer.edges.clone()),
        holes: hole
            .map(|h| ProfileLoop::Edges(h.edges.clone()))
            .into_iter()
            .collect(),
    };
    let (u, v) = (Vector3::X, Vector3::Y);
    let tol = Tolerance::default();
    extrude_profile_regions(m, Point3::ORIGIN, u, v, &[region], HEIGHT, None, tol).unwrap()
}

/// The edges all of which are at height `z` and pass `keep`, in id order.
pub(super) fn level(
    m: &BRepModel,
    s: SolidId,
    z: f64,
    keep: &dyn Fn(Vector3) -> bool,
) -> Vec<EdgeId> {
    let mut found: Vec<EdgeId> = edges_of(m, s)
        .into_keys()
        .filter(|&e| {
            let e = m.edges.get(e).unwrap();
            [0.0, 0.5, 1.0].iter().all(|&t| {
                let p = e.evaluate(t, &m.curves).unwrap();
                (p.z - z).abs() < 1e-9 && keep(Vector3::new(p.x, p.y, p.z))
            })
        })
        .collect();
    found.sort_unstable();
    found
}

pub(super) fn blend(
    m: &mut BRepModel,
    s: SolidId,
    edges: Vec<EdgeId>,
    size: f64,
    round: bool,
) -> OperationResult<Vec<FaceId>> {
    if round {
        let o = FilletOptions {
            propagation: PropagationMode::Tangent,
            ..options(FilletType::Constant(size), HOLLOW)
        };
        fillet_edges(m, s, edges, o)
    } else {
        let o = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(size),
            distance1: size,
            distance2: size,
            propagation: Along::Tangent,
            ..Default::default()
        };
        chamfer_edges(m, s, edges, o)
    }
}

/// The solid is sound and as large as `want`; its edges, vertices and faces are
/// as many as `counts`.
fn measured(m: &mut BRepModel, s: SolidId, want: f64, counts: [usize; 3], what: &str) {
    let got = volume(m, s);
    assert!(
        (got - want).abs() < 1e-8 * want,
        "{what}: {got} mm3, not {want}, off by {:e}",
        got - want
    );
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{what}: {c:?}");
    let edges = edges_of(m, s);
    let mut faces: Vec<FaceId> = edges.values().flatten().copied().collect();
    faces.sort_unstable();
    faces.dedup();
    let mut ends: Vec<u32> = edges
        .keys()
        .flat_map(|&e| {
            let e = m.edges.get(e).unwrap();
            [e.start_vertex, e.end_vertex]
        })
        .collect();
    ends.sort_unstable();
    ends.dedup();
    assert_eq!([edges.len(), ends.len(), faces.len()], counts, "{what}");
}

impl Outline {
    /// How deep inside the outline `p` is, less than nothing outside it.
    fn depth(&self, p: [f64; 2]) -> f64 {
        let far = |q: [f64; 2]| (p[0] - q[0]).hypot(p[1] - q[1]);
        let mut near = f64::INFINITY;
        // The turn the outline makes as seen from the point.
        let mut turn = 0.0;
        let mut seen = |a: [f64; 2], b: [f64; 2]| {
            let (a, b) = ([a[0] - p[0], a[1] - p[1]], [b[0] - p[0], b[1] - p[1]]);
            turn += (a[0] * b[1] - a[1] * b[0]).atan2(a[0] * b[0] + a[1] * b[1]);
        };
        for edge in &self.edges {
            match edge {
                ProfileEdge::Line { start, end } => {
                    let d = [end[0] - start[0], end[1] - start[1]];
                    let along = (p[0] - start[0]) * d[0] + (p[1] - start[1]) * d[1];
                    let t = (along / (d[0] * d[0] + d[1] * d[1])).clamp(0.0, 1.0);
                    near = near.min(far([start[0] + t * d[0], start[1] + t * d[1]]));
                    seen(*start, *end);
                }
                ProfileEdge::Arc {
                    center,
                    radius,
                    start_angle,
                    end_angle,
                    ..
                } => {
                    let steps = 64;
                    let angle = |i: usize| {
                        start_angle + (end_angle - start_angle) * i as f64 / steps as f64
                    };
                    let on = |a: f64| [center[0] + radius * a.cos(), center[1] + radius * a.sin()];
                    let (mid, half) = (angle(steps / 2), (end_angle - start_angle).abs() / 2.0);
                    let off = (p[1] - center[1]).atan2(p[0] - center[0]) - mid;
                    if off.sin().atan2(off.cos()).abs() <= half {
                        near = near.min((far(*center) - radius).abs());
                    }
                    near = near.min(far(on(*start_angle))).min(far(on(*end_angle)));
                    (0..steps).for_each(|i| seen(on(angle(i)), on(angle(i + 1))));
                }
                _ => unreachable!("an outline of straights and arcs"),
            }
        }
        if turn.abs() > PI {
            near
        } else {
            -near
        }
    }
}

/// Every point of a lattice round the prism on `shape`, blended round the loop at
/// height `level`, is on the side of the solid it should be.
fn sides_told(
    m: &BRepModel,
    s: SolidId,
    shape: &Outline,
    level: f64,
    (size, round): (f64, bool),
    what: &str,
) {
    const CLEAR: f64 = 0.02;
    let mut points = Vec::new();
    let mut inside = Vec::new();
    for i in 0..13 {
        for j in 0..11 {
            for k in 0..9 {
                let at = |i: usize, n: usize, a: f64, b: f64| {
                    a + (b - a) * (i as f64 + 0.4142) / n as f64
                };
                let (x, y) = (at(i, 13, -7.3, 35.1), at(j, 11, -4.7, 30.3));
                let z = at(k, 9, -0.4, HEIGHT + 0.5);
                let (w, t) = (
                    shape.depth([x, y]),
                    (HEIGHT - 2.0 * level).signum() * (z - level),
                );
                // How far in from the walls and the two ends, and past the blend.
                let mut deep = w.min(t).min(HEIGHT - t);
                if w < size && t < size {
                    deep = deep.min(if round {
                        size - (size - w).hypot(size - t)
                    } else {
                        (w + t - size) / 2.0_f64.sqrt()
                    });
                }
                if deep.abs() > CLEAR {
                    points.push(Point3::new(x, y, z));
                    inside.push(deep > 0.0);
                }
            }
        }
    }
    let told = classify_points(m, s, &points, 1e-7);
    let wrong: Vec<_> = points
        .iter()
        .zip(&inside)
        .zip(&told)
        .filter(|((_, &want), &got)| (got == PointClass::Inside) != want)
        .collect();
    if let Some(((p, want), got)) = wrong.first() {
        let near = nearest_boundary(m, s, **p).unwrap();
        let face = m.faces.get(near.face).unwrap();
        let surface = m.surfaces.get(face.surface_id).unwrap();
        panic!(
            "{what}: {} of {} points told wrong; {p:?} is inside: {want}, told {got:?} by {near:?} \
             on a {}",
            wrong.len(),
            points.len(),
            surface.type_name()
        );
    }
}

/// Seven corners, one of them turning in, no two alike.
fn seven() -> Outline {
    outline(
        &[
            [0.0, 0.0],
            [30.0, 2.0],
            [33.0, 20.0],
            [20.0, 16.0],
            [15.0, 28.0],
            [4.0, 27.0],
            [-3.0, 12.0],
        ],
        &[3.0, 2.5, 2.0, 4.0, 3.5, 2.2, 5.0],
    )
}

/// Half circles at both ends: no straight corner at all.
fn slot(at: [f64; 2], long: f64, r: f64) -> Outline {
    let [x, y] = at;
    Outline {
        edges: vec![
            ProfileEdge::Line {
                start: [x, y - r],
                end: [x + long, y - r],
            },
            ProfileEdge::Arc {
                center: [x + long, y],
                radius: r,
                start_angle: -PI / 2.0,
                end_angle: PI / 2.0,
                ccw: true,
            },
            ProfileEdge::Line {
                start: [x + long, y + r],
                end: [x, y + r],
            },
            ProfileEdge::Arc {
                center: [x, y],
                radius: r,
                start_angle: PI / 2.0,
                end_angle: 3.0 * PI / 2.0,
                ccw: true,
            },
        ],
        straights: vec![long, long],
        arcs: vec![(r, PI, true), (r, PI, true)],
        area: PI * r * r + 2.0 * r * long,
    }
}

fn section(size: f64, round: bool) -> (f64, f64) {
    if round {
        round_section(size)
    } else {
        bevel_section(size)
    }
}

/// The loop round a plate with rounded corners, from one edge picked and from
/// all of them, on top and underneath.
#[test]
fn the_loop_round_a_plate() {
    for round in [true, false] {
        for (shape, size) in [
            (seven(), 1.1),
            (seven(), 0.3),
            (slot([1.0, 2.0], 9.0, 3.0), 1.4),
        ] {
            for (z, pick_all) in [(HEIGHT, false), (0.0, true)] {
                let mut m = BRepModel::new();
                let s = prism(&mut m, &shape, None);
                let mut picks = level(&m, s, z, &|_| true);
                let n = picks.len();
                assert_eq!(n, shape.pieces());
                if !pick_all {
                    picks.truncate(1);
                }
                let what = format!("{n} edges at {z}, {size}, round {round}");
                let made =
                    blend(&mut m, s, picks, size, round).unwrap_or_else(|e| panic!("{what}: {e}"));
                assert_eq!(made.len(), n, "{what}: one face an edge");
                let (a, x) = section(size, round);
                let want = shape.area * HEIGHT - shape.swept(a, x, true);
                measured(&mut m, s, want, [5 * n, 3 * n, 2 * n + 2], &what);
                sides_told(&m, s, &shape, z, (size, round), &what);
                if round {
                    // Nothing to be seen anywhere along the round.
                    let away = |p: Vector3| (p.z - z).abs() > size + 1e-9;
                    let upright = |p: Vector3| away(p) || (p.z - (HEIGHT - z)).abs() < 1e-9;
                    assert_smooth(&mut m, s, &upright, &what);
                }
            }
        }
    }
}

/// The mouth of a window and the foot of a post: the solid lies outside the loop.
#[test]
fn the_loop_round_a_window() {
    let plate = outline(
        &[[-8.0, -8.0], [42.0, -8.0], [42.0, 38.0], [-8.0, 38.0]],
        &[0.0; 4],
    );
    for round in [true, false] {
        for (shape, size) in [(seven(), 1.1), (slot([5.0, 9.0], 9.0, 3.0), 1.4)] {
            let mut m = BRepModel::new();
            let s = prism(&mut m, &plate, Some(&shape));
            let inner = |p: Vector3| p.x > -7.9 && p.x < 41.9 && p.y > -7.9 && p.y < 37.9;
            let mut picks = level(&m, s, HEIGHT, &inner);
            let n = picks.len();
            picks.truncate(1);
            let what = format!("a window of {n} edges, {size}, round {round}");
            blend(&mut m, s, picks, size, round).unwrap_or_else(|e| panic!("{what}: {e}"));
            let (a, x) = section(size, round);
            let want = (plate.area - shape.area) * HEIGHT - shape.swept(a, x, false);
            measured(&mut m, s, want, [12 + 5 * n, 8 + 3 * n, 6 + 2 * n], &what);
        }
    }
}

/// The uprights of a block rounded in one call and the loop on top in the next:
/// what the first call left runs on round the corners.
#[test]
fn the_loop_after_the_uprights() {
    let (w, d, corner) = (20.0, 14.0, 3.0);
    for (size, round) in [(1.2, true), (2.9, true), (1.2, false)] {
        let mut m = BRepModel::new();
        let s = boxed(&mut m, [0.0; 3], [w, d, HEIGHT]);
        let mut uprights: Vec<EdgeId> = edges_of(&m, s)
            .into_keys()
            .filter(|&e| {
                let e = m.edges.get(e).unwrap();
                let (a, b) = (position(&m, e.start_vertex), position(&m, e.end_vertex));
                (a.z - b.z).abs() > 1.0
            })
            .collect();
        uprights.sort_unstable();
        blend(&mut m, s, uprights, corner, true).unwrap();
        let top = level(&m, s, HEIGHT, &|_| true);
        assert_eq!(top.len(), 8);
        let what = format!("{size} after the uprights, round {round}");
        blend(&mut m, s, vec![top[0]], size, round).unwrap_or_else(|e| panic!("{what}: {e}"));
        let shape = outline(&[[0.0, 0.0], [w, 0.0], [w, d], [0.0, d]], &[corner; 4]);
        let (a, x) = section(size, round);
        let want = shape.area * HEIGHT - shape.swept(a, x, true);
        measured(&mut m, s, want, [40, 24, 18], &what);
        sides_told(&m, s, &shape, HEIGHT, (size, round), &what);
    }
}

/// Corners all but as tight as the ball: its ring round them all but closes up in
/// the middle.
#[test]
fn corners_a_hair_wider_than_the_round() {
    let size = 2.5;
    for over in [1e-3, 1e-4, 1e-5, 1e-6, 1e-7] {
        let corner = size * (1.0 + over);
        let shape = outline(
            &[[0.0, 0.0], [20.0, 0.0], [23.0, 14.0], [0.0, 17.0]],
            &[corner; 4],
        );
        let mut m = BRepModel::new();
        let s = prism(&mut m, &shape, None);
        let top = level(&m, s, HEIGHT, &|_| true);
        let what = format!("a corner {over:e} wider");
        blend(&mut m, s, vec![top[0]], size, true).unwrap_or_else(|e| panic!("{what}: {e}"));
        let (a, x) = section(size, true);
        let want = shape.area * HEIGHT - shape.swept(a, x, true);
        let got = volume(&m, s);
        let told = m.mass_properties_for(s).unwrap().volume;
        assert!(
            (got - want).abs() < 1e-6 * want && (told - want).abs() < 1e-6 * want,
            "{what}: {got} and {told}, not {want}"
        );
        assert!(m.certify_solid(s).is_sound(), "{what}");
    }
}

/// A bevel as deep as the corners are round comes to a point at each of them, on
/// the top of a plate and on the floor of a pocket.
#[test]
fn a_bevel_that_comes_to_the_corners_middle() {
    use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
    let shape = outline(
        &[[0.0, 0.0], [20.0, 0.0], [22.0, 13.0], [1.0, 12.0]],
        &[2.0; 4],
    );
    let (a, x) = section(2.0, false);
    let taken = shape.swept(a, x, true);
    for pocket in [false, true] {
        for all in [false, true] {
            let what = format!("pocket {pocket}, all {all}");
            let mut m = BRepModel::new();
            let (s, z) = if pocket {
                let wide = [[-10.0, -10.0], [30.0, -10.0], [30.0, 30.0], [-10.0, 30.0]];
                let walls = prism(&mut m, &outline(&wide, &[0.0; 4]), Some(&shape));
                let under = boxed(&mut m, [-10.0, -10.0, -4.0], [30.0, 30.0, 0.0]);
                let o = BooleanOptions::default();
                let s = boolean_operation(&mut m, walls, under, BooleanOp::Union, o).unwrap();
                (s, 0.0)
            } else {
                (prism(&mut m, &shape, None), HEIGHT)
            };
            let before = volume(&m, s);
            let inside = |p: Vector3| p.x > -9.0 && p.x < 29.0 && p.y > -9.0 && p.y < 29.0;
            let mut picks = level(&m, s, z, &inside);
            assert_eq!(picks.len(), 8, "{what}");
            if !all {
                picks.truncate(1);
            }
            let made =
                blend(&mut m, s, picks, 2.0, false).unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(made.len(), 8, "{what}: a face an edge");
            let want = before + if pocket { taken } else { -taken };
            let got = volume(&m, s);
            assert!(
                (got - want).abs() < 1e-8 * want,
                "{what}: {got}, not {want}"
            );
            let c = m.certify_solid(s);
            assert!(c.is_sound(), "{what}: {c:?}");
            assert_eq!(
                level(&m, s, z, &inside).len(),
                4,
                "{what}: the level face ends in points at the corners"
            );
        }
    }
}

/// Part of the loop only, its ends running out on flat faces square to it: the
/// edge between a round corner and a sharp one.
#[test]
fn a_run_that_ends_at_sharp_corners() {
    let shape = outline(
        &[[0.0, 0.0], [20.0, 0.0], [20.0, 12.0], [0.0, 12.0]],
        &[0.0, 4.0, 0.0, 0.0],
    );
    for round in [true, false] {
        let mut m = BRepModel::new();
        let s = prism(&mut m, &shape, None);
        // From the sharp corner at the origin to the sharp one across.
        let on = |p: Vector3| p.y < 1e-9 || p.x > 20.0 - 1e-9 || (p.x > 16.0 && p.y < 4.0);
        let run = level(&m, s, HEIGHT, &on);
        assert_eq!(run.len(), 3);
        let size = 1.5;
        blend(&mut m, s, vec![run[1]], size, round).unwrap_or_else(|e| panic!("{round}: {e}"));
        let (a, x) = section(size, round);
        let taken = a * (16.0 + 8.0) + PI / 2.0 * (4.0 * a - x);
        let want = shape.area * HEIGHT - taken;
        // Edges: five at the foot, five upright, five round the top face, three
        // where the blends reach the walls, two between them and two at the ends.
        measured(
            &mut m,
            s,
            want,
            [22, 14, 10],
            &format!("a run, round {round}"),
        );
    }
}

/// Another size on the edge that goes on is no joint.
#[test]
fn another_size_does_not_run_on() {
    let shape = seven();
    let mut m = BRepModel::new();
    let s = prism(&mut m, &shape, None);
    let before = volume(&m, s);
    let top = level(&m, s, HEIGHT, &|_| true);
    let radii = top
        .iter()
        .enumerate()
        .map(|(i, &e)| (e, 1.0 + 0.1 * (i % 2) as f64));
    let kind = FilletType::PerEdgeConstant(radii.collect());
    let refused = fillet_edges(&mut m, s, top.clone(), options(kind, HOLLOW));
    let why = refused.unwrap_err().to_string();
    assert!(!why.contains("runs on into"), "planned as a joint: {why}");
    assert_eq!(volume(&m, s), before);
    // The same radius on each of them is one run.
    let kind = FilletType::PerEdgeConstant(top.iter().map(|&e| (e, 1.0)).collect());
    fillet_edges(&mut m, s, top, options(kind, HOLLOW)).unwrap();
    let (a, x) = round_section(1.0);
    let want = before - shape.swept(a, x, true);
    assert!((volume(&m, s) - want).abs() < 1e-8 * want);
}

/// Two blocks side by side, the one's top on a level with the other's foot: along
/// one line the edge turns from raised to hollow, with the same two directions
/// of its faces on either side.
#[test]
fn an_edge_that_turns_from_raised_to_hollow_is_two_rounds() {
    use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
    let mut m = BRepModel::new();
    let a = boxed(&mut m, [0.0, 0.0, 0.0], [10.0, 6.0, 5.0]);
    let b = boxed(&mut m, [10.0, -6.0, 0.0], [20.0, 0.0, 5.0]);
    let c = boxed(&mut m, [10.0, 0.0, 0.0], [20.0, 6.0, 9.0]);
    let kind = BooleanOp::Union;
    let bc = boolean_operation(&mut m, b, c, kind, BooleanOptions::default()).unwrap();
    let s = boolean_operation(&mut m, bc, a, kind, BooleanOptions::default()).unwrap();
    let before = volume(&m, s);
    let line = |p: Vector3| p.y.abs() < 1e-9;
    let along = level(&m, s, 5.0, &line);
    assert_eq!(along.len(), 2, "one edge raised and one hollow");
    fillet_edges(&mut m, s, along, options(FilletType::Constant(1.0), HOLLOW)).unwrap();
    assert!(m.certify_solid(s).is_sound());
    // The one takes as much as the other fills.
    assert!((volume(&m, s) - before).abs() < 1e-9 * before);
    let (a, _) = round_section(1.0);
    let raised = boxed(&mut m, [0.0, -6.0, 0.0], [10.0, 6.0, 9.0]);
    let kind = BooleanOp::Intersection;
    let half = boolean_operation(&mut m, s, raised, kind, BooleanOptions::default()).unwrap();
    let want = 10.0 * 6.0 * 5.0 - 10.0 * a;
    assert!((volume(&m, half) - want).abs() < 1e-8 * want);
}

/// At a bend too slight for a corner and too sharp for one round to run on over it the
/// two rounds end in the plane that halves it.
#[test]
fn two_rounds_at_a_slight_bend_are_cut_at_its_middle() {
    let shape = outline(
        &[
            [0.0, 0.0],
            [10.0, -0.005],
            [20.0, 0.0],
            [20.0, 12.0],
            [0.0, 12.0],
        ],
        &[0.0; 5],
    );
    // What each loses at the bend it has more of at the wall, which leans as much.
    for round in [true, false] {
        let mut m = BRepModel::new();
        let s = prism(&mut m, &shape, None);
        let before = volume(&m, s);
        let along = level(&m, s, HEIGHT, &|p| {
            p.y < 1.0 && p.x > 0.0 - 1e-9 && p.y > -0.011
        });
        let along: Vec<EdgeId> = along
            .into_iter()
            .filter(|&e| {
                let e = m.edges.get(e).unwrap();
                [e.start_vertex, e.end_vertex]
                    .iter()
                    .all(|&v| position(&m, v).y < 1.0)
            })
            .collect();
        assert_eq!(along.len(), 2);
        blend(&mut m, s, along, 1.5, round).unwrap();
        assert!(m.certify_solid(s).is_sound());
        let (a, _) = if round {
            round_section(1.5)
        } else {
            bevel_section(1.5)
        };
        let want = before - 2.0 * a * 10.0_f64.hypot(0.005);
        let got = volume(&m, s);
        assert!(
            (got - want).abs() < 1e-9 * want,
            "{round}: {got} for {want}"
        );
    }
}

/// What propagation adds needs room as what was asked for does: the refusal names
/// the largest that fits, and that fits.
#[test]
fn the_run_has_room_for_its_size() {
    // A neck 3 wide, away from the edge that is picked.
    let shape = outline(
        &[
            [0.0, 0.0],
            [12.0, 0.0],
            [12.0, 6.0],
            [24.0, 6.0],
            [24.0, 0.0],
            [36.0, 0.0],
            [36.0, 14.0],
            [24.0, 14.0],
            [24.0, 9.0],
            [12.0, 9.0],
            [12.0, 14.0],
            [0.0, 14.0],
        ],
        &[2.0, 2.0, 0.5, 0.5, 2.0, 2.0, 2.0, 2.0, 0.5, 0.5, 2.0, 2.0],
    );
    let pick = |m: &BRepModel, s: SolidId| {
        level(m, s, HEIGHT, &|p| p.x < 1e-9)
            .into_iter()
            .take(1)
            .collect::<Vec<_>>()
    };
    let mut m = BRepModel::new();
    let s = prism(&mut m, &shape, None);
    let before = volume(&m, s);
    let edges = pick(&m, s);
    let why = blend(&mut m, s, edges, 1.6, true).unwrap_err().to_string();
    let told = ["1.5", "1.4999"]
        .iter()
        .any(|n| why.contains(&format!("the largest that fits is just under {n}")));
    assert!(told, "{why}");
    assert_eq!(volume(&m, s), before);
    let edges = pick(&m, s);
    blend(&mut m, s, edges, 1.45, true).unwrap();
    let (a, x) = round_section(1.45);
    let want = before - shape.swept(a, x, true);
    assert!((volume(&m, s) - want).abs() < 1e-8 * want);

    // A small hole under the strip round a corner, clear of the straights.
    let plate = outline(
        &[[0.0, 0.0], [20.0, 0.0], [20.0, 16.0], [0.0, 16.0]],
        &[5.0; 4],
    );
    let (c, r) = ([5.0 - 3.3, 5.0 - 3.3], 0.3);
    let hole = Outline {
        edges: vec![ProfileEdge::Arc {
            center: c,
            radius: r,
            start_angle: 0.0,
            end_angle: TAU,
            ccw: true,
        }],
        straights: Vec::new(),
        arcs: Vec::new(),
        area: PI * r * r,
    };
    let gap = 5.0 - 3.3 * 2f64.sqrt() - r;
    for round in [true, false] {
        let mut m = BRepModel::new();
        let s = prism(&mut m, &plate, Some(&hole));
        let edges = level(&m, s, HEIGHT, &|p| p.x < 1e-9);
        let why = blend(&mut m, s, edges.clone(), 0.5, round)
            .unwrap_err()
            .to_string();
        assert!(
            why.contains("the largest that fits is just under 0.03"),
            "{why}, {gap}"
        );
        blend(&mut m, s, edges, 0.03, round).unwrap();
        assert!(m.certify_solid(s).is_sound());
    }

    // The straight by itself: the round walls it goes on into do not cut it short.
    let mut m = BRepModel::new();
    let s = prism(&mut m, &plate, Some(&hole));
    let before = volume(&m, s);
    let straight = level(&m, s, HEIGHT, &|p| p.x < 1e-9);
    let alone = ChamferOptions {
        chamfer_type: ChamferType::EqualDistance(0.5),
        distance1: 0.5,
        distance2: 0.5,
        propagation: Along::None,
        ..Default::default()
    };
    let took = match chamfer_edges(&mut m, s, straight, alone) {
        Ok(_) => 0.125 * 6.0,
        Err(_) => 0.0,
    };
    let (got, want) = (volume(&m, s), before - took);
    assert!((got - want).abs() < 1e-9 * want, "{got} for {want}");
}

/// Cuts away what of `s` is beyond the plane through `on` with the normal `out`.
pub(super) fn cut_by_plane(m: &mut BRepModel, s: SolidId, on: Vector3, out: Vector3) -> SolidId {
    use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
    let away = beyond(m, on, out);
    let options = BooleanOptions::default();
    boolean_operation(m, s, away, BooleanOp::Difference, options).unwrap()
}

/// A wide block on the plane through `on` with the normal `out`.
pub(super) fn beyond(m: &mut BRepModel, on: Vector3, out: Vector3) -> SolidId {
    let u = out.perpendicular().normalize().unwrap();
    let v = out.cross(&u);
    let wide = [[-60.0, -60.0], [60.0, -60.0], [60.0, 60.0], [-60.0, 60.0]];
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(outline(&wide, &[0.0; 4]).edges),
        holes: Vec::new(),
    };
    let tol = Tolerance::default();
    extrude_profile_regions(m, on, u, v, &[region], 60.0, None, tol).unwrap()
}

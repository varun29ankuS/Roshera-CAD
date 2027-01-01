// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A round whose ball comes to an earlier round before it touches the flat between
//! them: it rolls over onto one that bends away from it, and is trimmed against
//! one that bends its own way.
//!
//! Each part is compared with one swept from the outline the two rounds leave,
//! worked out here from the two circles.

use super::changing_round::{edge_between, volume};
use super::coaxial_rims::{blend, edges_of, rim, turned, Piece};
use super::mixed_corner::{options, HOLLOW};
use super::rim_rides::{block, combined};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::BooleanOp;
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::fillet::{fillet_edges, FilletType, PropagationMode};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::{BlendKind, SolidId};
use geometry_engine::primitives::surface::Cylinder;
use geometry_engine::primitives::topology_builder::BRepModel;
use std::f64::consts::PI;
use Piece::{Arc, Line};

const TALL: f64 = 4.0;

fn at(x: f64, y: f64, z: f64) -> Vector3 {
    Vector3::new(x, y, z)
}

fn prism(m: &mut BRepModel, loops: &[&[Piece]]) -> SolidId {
    let mut loops = loops.iter().map(|l| ProfileLoop::Edges(edges_of(l)));
    let region = ProfileRegion {
        outer: loops.next().unwrap(),
        holes: loops.collect(),
    };
    extrude_profile_regions(
        m,
        Point3::ORIGIN,
        Vector3::X,
        Vector3::Y,
        &[region],
        TALL,
        None,
        Tolerance::default(),
    )
    .unwrap()
}

fn lines(p: &[(f64, f64)]) -> Vec<Piece> {
    let next = p.iter().cycle().skip(1);
    let line = |(a, b): (&(f64, f64), &(f64, f64))| Line(a.0, a.1, b.0, b.1);
    p.iter().zip(next).map(line).collect()
}

fn upright(m: &BRepModel, s: SolidId, (x, y): (f64, f64)) -> EdgeId {
    edge_between(m, s, at(x, y, 0.0), at(x, y, TALL))
}

fn round(m: &mut BRepModel, s: SolidId, e: EdgeId, r: f64) {
    let made = fillet_edges(m, s, vec![e], options(FilletType::Constant(r), HOLLOW));
    let made = made.unwrap_or_else(|e| panic!("{r}: {e}"));
    assert_eq!(made.len(), 1);
    let solid = m.solids.get(s).unwrap();
    assert_eq!(solid.blend_kind_at_face(made[0]), Some(BlendKind::Fillet));
}

fn same(m: &mut BRepModel, s: SolidId, want: f64, what: &str) {
    let got = volume(m, s);
    assert!((got - want).abs() < 1e-7, "{what}: {got} for {want}");
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{what}: {c:?}");
}

/// The arc about `c` from `a` to `b`, the short way.
fn arc(c: (f64, f64), a: (f64, f64), b: (f64, f64)) -> Piece {
    let angle = |p: (f64, f64)| (p.1 - c.1).atan2(p.0 - c.0);
    let from = angle(a);
    let turn = (angle(b) - from + PI).rem_euclid(2.0 * PI) - PI;
    Arc(c.0, c.1, (a.0 - c.0).hypot(a.1 - c.1), from, from + turn)
}

/// A step of an L: its inner corner at (6, 5), its outer at (9, 5).
const STEP: [(f64, f64); 6] = [
    (0.0, 0.0),
    (9.0, 0.0),
    (9.0, 5.0),
    (6.0, 5.0),
    (6.0, 11.0),
    (0.0, 11.0),
];

/// The step with the outer corner rounded `convex` and the inner `hollow`, the one
/// that came second rolled over onto the other: their circles touch.
fn s_curve(convex: f64, hollow: f64, convex_first: bool) -> Vec<Piece> {
    let (x1, x2) = (9.0 - convex, 6.0 + hollow);
    let up = ((convex + hollow).powi(2) - (x1 - x2).powi(2)).sqrt();
    let (c1, c2) = if convex_first {
        ((x1, 5.0 - convex), (x2, 5.0 - convex + up))
    } else {
        ((x1, 5.0 + hollow - up), (x2, 5.0 + hollow))
    };
    let part = convex / (convex + hollow);
    let meet = (c1.0 + part * (c2.0 - c1.0), c1.1 + part * (c2.1 - c1.1));
    let (start, end) = ((9.0, c1.1), (6.0, c2.1));
    let mut p = vec![Line(0.0, 0.0, 9.0, 0.0), Line(9.0, 0.0, 9.0, start.1)];
    p.push(arc(c1, start, meet));
    p.push(arc(c2, meet, end));
    p.extend([
        Line(6.0, end.1, 6.0, 11.0),
        Line(6.0, 11.0, 0.0, 11.0),
        Line(0.0, 11.0, 0.0, 0.0),
    ]);
    p
}

const S_CURVES: [(f64, f64); 4] = [(1.5, 2.0), (1.0, 2.4), (2.0, 1.05), (1.2, 2.6)];

#[test]
fn a_round_rolls_over_onto_one_that_bends_away() {
    for (convex, hollow) in S_CURVES {
        for convex_first in [true, false] {
            let mut m = BRepModel::new();
            let s = prism(&mut m, &[&lines(&STEP)]);
            let mut calls = [((9.0, 5.0), convex), ((6.0, 5.0), hollow)];
            if !convex_first {
                calls.reverse();
            }
            for (corner, r) in calls {
                let e = upright(&m, s, corner);
                round(&mut m, s, e, r);
            }
            let mut reference = BRepModel::new();
            let outline = s_curve(convex, hollow, convex_first);
            let r = prism(&mut reference, &[&outline]);
            let want = volume(&mut reference, r);
            same(
                &mut m,
                s,
                want,
                &format!("{convex}, {hollow}, {convex_first}"),
            );
            // Two rounds, each still a cylinder of its own size.
            let mut radii: Vec<f64> = m
                .surfaces
                .iter()
                .filter_map(|(_, s)| s.as_any().downcast_ref::<Cylinder>().map(|c| c.radius))
                .collect();
            radii.sort_by(f64::total_cmp);
            radii.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
            for want in [convex, hollow] {
                assert!(radii.iter().any(|r| (r - want).abs() < 1e-9), "{radii:?}");
            }
        }
    }
}

#[test]
fn so_does_one_round_a_turned_step() {
    for (convex, hollow) in S_CURVES {
        for convex_first in [true, false] {
            let mut m = BRepModel::new();
            let s = turned(&mut m, &lines(&STEP));
            let mut calls = [((9.0, 5.0), convex), ((6.0, 5.0), hollow)];
            if !convex_first {
                calls.reverse();
            }
            for (corner, r) in calls {
                let e = rim(&m, s, corner);
                blend(&mut m, s, e, r, true).unwrap_or_else(|e| panic!("{r}: {e}"));
            }
            let mut reference = BRepModel::new();
            let r = turned(&mut reference, &s_curve(convex, hollow, convex_first));
            let want = volume(&mut reference, r);
            same(
                &mut m,
                s,
                want,
                &format!("{convex}, {hollow}, {convex_first}"),
            );
        }
    }
}

/// A slot's end 2 wide and 10 long, its corners rounded `a` and `b`: the two arcs
/// cross.
fn slot(a: f64, b: f64) -> Vec<Piece> {
    let (ca, cb) = ((a, a), (2.0 - b, b));
    // The lower of the two places the circles share.
    let (dx, dy) = (cb.0 - ca.0, cb.1 - ca.1);
    let d = dx.hypot(dy);
    let along = (d * d + a * a - b * b) / (2.0 * d);
    let half = (a * a - along * along).sqrt();
    let on = |side: f64| {
        (
            ca.0 + (dx * along - dy * half * side) / d,
            ca.1 + (dy * along + dx * half * side) / d,
        )
    };
    let meet = if on(1.0).1 < on(-1.0).1 {
        on(1.0)
    } else {
        on(-1.0)
    };
    vec![
        arc(ca, (0.0, a), meet),
        arc(cb, meet, (2.0, b)),
        Line(2.0, b, 2.0, 10.0),
        Line(2.0, 10.0, 0.0, 10.0),
        Line(0.0, 10.0, 0.0, a),
    ]
}

#[test]
fn a_round_is_trimmed_against_one_that_bends_its_own_way() {
    let sharp = [(0.0, 0.0), (2.0, 0.0), (2.0, 10.0), (0.0, 10.0)];
    let frame = [(-4.0, -4.0), (6.0, -4.0), (6.0, 14.0), (-4.0, 14.0)];
    for (a, b) in [(1.5, 1.2), (1.2, 1.5), (1.7, 0.4), (1.4, 1.4), (1.05, 1.0)] {
        for pocket in [false, true] {
            let parts = |inner: Vec<Piece>| {
                if pocket {
                    vec![lines(&frame), inner]
                } else {
                    vec![inner]
                }
            };
            let build = |m: &mut BRepModel, inner| {
                let loops = parts(inner);
                let loops: Vec<&[Piece]> = loops.iter().map(Vec::as_slice).collect();
                prism(m, &loops)
            };
            let mut m = BRepModel::new();
            let s = build(&mut m, lines(&sharp));
            for (corner, r) in [((0.0, 0.0), a), ((2.0, 0.0), b)] {
                let e = upright(&m, s, corner);
                round(&mut m, s, e, r);
            }
            let mut reference = BRepModel::new();
            let r = build(&mut reference, slot(a, b));
            let want = volume(&mut reference, r);
            same(&mut m, s, want, &format!("{a}, {b}, pocket {pocket}"));
        }
    }
}

const EAVE: f64 = 0.8;
const EDGE: f64 = 0.4;
const LONG: f64 = 12.0;

/// The section of a round `r` whose flat, `wide`, runs on into a round `own` that
/// bends away: all of it, and what of it is on the ball's side of the flat.
fn rolled(r: f64, own: f64, wide: f64) -> [f64; 2] {
    let [all, above, _] = sections(r, own, wide);
    [all, above]
}

/// The first of them, and its moment about the wall.
fn moments(r: f64, own: f64, wide: f64) -> [f64; 2] {
    let [all, _, moment] = sections(r, own, wide);
    [all, moment]
}

fn sections(r: f64, own: f64, wide: f64) -> [f64; 3] {
    let up = ((own + r).powi(2) - (r - wide).powi(2)).sqrt() - own;
    let to = wide + (r - wide) * own / (own + r);
    let steps = 200_000;
    let width = to / f64::from(steps);
    let mut sums = [0.0; 3];
    for i in 0..steps {
        // Close together where the ball's arc is steep, at the wall.
        let u = (f64::from(i) + 0.5) / f64::from(steps);
        let (x, dx) = (to * u * u, 2.0 * u * width);
        let ball = up - (r * r - (x - r).powi(2)).sqrt();
        let flat = if x > wide {
            (own * own - (x - wide).powi(2)).sqrt() - own
        } else {
            0.0
        };
        sums[0] += (ball - flat) * dx;
        sums[1] += ball.max(0.0) * dx;
        sums[2] += (ball - flat) * dx * x;
    }
    sums
}

/// A house under a wider slab, the eave along one wall rounded and the slab's rim
/// beside it, either first.
#[test]
fn an_eave_and_the_rim_beside_it() {
    for gap in [0.85, 1.0, 1.15] {
        for eave_first in [true, false] {
            let mut m = BRepModel::new();
            let house = block(&mut m, [0.0, 0.0, -3.0], [LONG, 8.0, 3.0]);
            let slab = block(
                &mut m,
                [-gap, -gap, 0.0],
                [LONG + 2.0 * gap, 8.0 + 2.0 * gap, 2.0],
            );
            let s = combined(&mut m, house, slab, BooleanOp::Union);
            let before = volume(&mut m, s);
            let eave = (at(0.0, 0.0, 0.0), at(LONG, 0.0, 0.0), EAVE);
            let edge = (at(-gap, -gap, 0.0), at(LONG + gap, -gap, 0.0), EDGE);
            let calls = if eave_first {
                [eave, edge]
            } else {
                [edge, eave]
            };
            for (a, b, r) in calls {
                let e = edge_between(&m, s, a, b);
                round(&mut m, s, e, r);
            }
            let whole = LONG + 2.0 * gap;
            let corner = |r: f64| (1.0 - PI / 4.0) * r * r;
            let want = if eave_first {
                let [all, above] = rolled(EDGE, EAVE, gap - EAVE);
                before + LONG * corner(EAVE) - LONG * all - (whole - LONG) * above
            } else {
                let [all, _] = rolled(EAVE, EDGE, gap - EDGE);
                before - whole * corner(EDGE) + LONG * all
            };
            same(
                &mut m,
                s,
                want,
                &format!("gap {gap}, eave first {eave_first}"),
            );
        }
    }
}

/// A groove whose round side starts along the wall beside it: the edge between them
/// has no angle, and the ball rests `2 sqrt(R r)` down the wall. The same outline
/// with the groove's middle filled is a slit, which the ball fills.
#[test]
fn a_ball_rests_where_a_wall_runs_into_a_groove() {
    let (groove, tall) = (8.0, 12.0);
    let block = [
        Line(0.0, 0.0, 16.0, 0.0),
        Line(16.0, 0.0, 16.0, tall),
        Arc(groove, tall, groove, 0.0, -PI),
        Line(0.0, tall, 0.0, 0.0),
    ];
    let disc_on_a_wall = [
        Arc(groove, tall, groove, -PI, 0.0),
        Line(16.0, tall, 16.0, 20.0),
        Line(16.0, 20.0, -5.0, 20.0),
        Line(-5.0, 20.0, -5.0, 0.0),
        Line(-5.0, 0.0, 0.0, 0.0),
        Line(0.0, 0.0, 0.0, tall),
    ];
    for r in [0.3_f64, 0.7, 1.2] {
        let down = 2.0 * (groove * r).sqrt();
        // Between the wall and the two circles, which touch.
        let to_groove = down.atan2(groove - r);
        let to_ball = PI - to_groove;
        let between =
            down * (groove + r) / 2.0 - 0.5 * groove * groove * to_groove - 0.5 * r * r * to_ball;
        for (outline, adds) in [(&block[..], -1.0), (&disc_on_a_wall[..], 1.0)] {
            let mut m = BRepModel::new();
            let s = prism(&mut m, &[outline]);
            let before = volume(&mut m, s);
            let e = upright(&m, s, (0.0, tall));
            round(&mut m, s, e, r);
            same(
                &mut m,
                s,
                before + adds * between * TALL,
                &format!("{r}, {adds}"),
            );
        }
    }
}

/// The groove and the slit again, chamfered: straight from as far down the wall as along
/// the chord of the groove.
#[test]
fn a_chamfer_where_a_wall_runs_into_a_groove() {
    let (groove, tall) = (8.0, 12.0);
    let block = [
        Line(0.0, 0.0, 16.0, 0.0),
        Line(16.0, 0.0, 16.0, tall),
        Arc(groove, tall, groove, 0.0, -PI),
        Line(0.0, tall, 0.0, 0.0),
    ];
    let disc_on_a_wall = [
        Arc(groove, tall, groove, -PI, 0.0),
        Line(16.0, tall, 16.0, 20.0),
        Line(16.0, 20.0, -5.0, 20.0),
        Line(-5.0, 20.0, -5.0, 0.0),
        Line(-5.0, 0.0, 0.0, 0.0),
        Line(0.0, 0.0, 0.0, tall),
    ];
    for d in [0.3_f64, 0.8, 1.2] {
        let turn = 2.0 * (d / (2.0 * groove)).asin();
        let under_the_chord = 0.5 * groove * groove * (turn - turn.sin());
        let between = 0.5 * d * groove * (1.0 - turn.cos()) - under_the_chord;
        for (outline, adds) in [(&block[..], -1.0), (&disc_on_a_wall[..], 1.0)] {
            let mut m = BRepModel::new();
            let s = prism(&mut m, &[outline]);
            let before = volume(&mut m, s);
            let e = upright(&m, s, (0.0, tall));
            let options = ChamferOptions {
                chamfer_type: ChamferType::EqualDistance(d),
                ..Default::default()
            };
            chamfer_edges(&mut m, s, vec![e], options).unwrap_or_else(|e| panic!("{d}: {e}"));
            same(
                &mut m,
                s,
                before + adds * between * TALL,
                &format!("chamfer {d}, {adds}"),
            );
        }
    }
}

/// The same eave and rim all the way round a house with rounded corners: each goes
/// along four walls and round four corners in one call. By Pappus a corner's piece
/// is its section's area times the way its middle goes.
#[test]
fn an_eave_all_round_and_the_rim_all_round() {
    // Where the second lands on the first, and where they come just to one another and
    // nothing flat is left between.
    for gap in [1.0, EAVE + EDGE] {
        eave_and_rim_all_round(gap, false);
    }
}

/// And with the house's corners rounded by a call of their own first.
#[test]
fn an_eave_all_round_a_house_whose_corners_were_rounded_first() {
    for gap in [1.0, EAVE + EDGE] {
        eave_and_rim_all_round(gap, true);
    }
}

fn eave_and_rim_all_round(gap: f64, corners_first: bool) {
    let (wide, deep, corner) = (12.0, 9.0, 1.2);
    let rounded = |grow: f64| {
        let (x0, x1) = (-grow, wide + grow);
        let (y0, y1) = (-grow, deep + grow);
        let r = corner + grow;
        vec![
            Line(x0 + r, y0, x1 - r, y0),
            Arc(x1 - r, y0 + r, r, -PI / 2.0, 0.0),
            Line(x1, y0 + r, x1, y1 - r),
            Arc(x1 - r, y1 - r, r, 0.0, PI / 2.0),
            Line(x1 - r, y1, x0 + r, y1),
            Arc(x0 + r, y1 - r, r, PI / 2.0, PI),
            Line(x0, y1 - r, x0, y0 + r),
            Arc(x0 + r, y0 + r, r, PI, 1.5 * PI),
        ]
    };
    let straight = 2.0 * (wide + deep) - 8.0 * corner;
    for eave_first in [true, false] {
        for all_named in [true, false] {
            let mut m = BRepModel::new();
            let swept = |m: &mut BRepModel, grow: f64, low: f64, tall: f64| {
                let region = ProfileRegion {
                    outer: ProfileLoop::Edges(edges_of(&rounded(grow))),
                    holes: Vec::new(),
                };
                let base = at(0.0, 0.0, low);
                let tol = Tolerance::default();
                let (x, y) = (Vector3::X, Vector3::Y);
                extrude_profile_regions(m, base, x, y, &[region], tall, None, tol).unwrap()
            };
            let house = if corners_first {
                super::rim_rides::block(&mut m, [0.0, 0.0, -3.0], [wide, deep, 3.0])
            } else {
                swept(&mut m, 0.0, -3.0, 3.0)
            };
            let slab = swept(&mut m, gap, 0.0, 2.0);
            let s = combined(&mut m, house, slab, BooleanOp::Union);
            if corners_first {
                let all = super::mixed_corner::edges_of(&m, s).into_keys();
                let uprights: Vec<EdgeId> = all
                    .filter(|&e| {
                        let e = m.edges.get(e).unwrap();
                        let ends = [0.0, 1.0].map(|t| e.evaluate(t, &m.curves).unwrap());
                        let at_corner = |p: Vector3| {
                            let (x, y) = (p.x.min(wide - p.x), p.y.min(deep - p.y));
                            x.abs() < 1e-9 && y.abs() < 1e-9 && p.z < 1e-9
                        };
                        let upright = (ends[0] - ends[1]).z.abs() > 1.0;
                        upright && ends.into_iter().all(at_corner)
                    })
                    .collect();
                assert_eq!(uprights.len(), 4);
                let rounds = options(FilletType::Constant(corner), HOLLOW);
                fillet_edges(&mut m, s, uprights, rounds).unwrap();
            }
            let before = volume(&mut m, s);
            let loop_at = |m: &BRepModel, grow: f64| -> Vec<EdgeId> {
                let level = |p: Vector3| {
                    let middle = at(wide / 2.0, deep / 2.0, 0.0);
                    let d = p - middle;
                    let dx = d.x.abs() - (wide / 2.0 - corner);
                    let dy = d.y.abs() - (deep / 2.0 - corner);
                    let off = dx.max(0.0).hypot(dy.max(0.0)) - corner;
                    p.z.abs() < 1e-7 && (off - grow).abs() < 1e-7
                };
                let all = super::mixed_corner::edges_of(m, s).into_keys();
                let mut on: Vec<EdgeId> = all
                    .filter(|&e| {
                        let e = m.edges.get(e).unwrap();
                        (0..5).all(|i| level(e.evaluate(f64::from(i) / 4.0, &m.curves).unwrap()))
                    })
                    .collect();
                on.sort_unstable();
                assert_eq!(on.len(), 8);
                on
            };
            let mut calls = [(0.0, EAVE), (gap, EDGE)];
            if !eave_first {
                calls.reverse();
            }
            for (grow, r) in calls {
                let mut edges = loop_at(&m, grow);
                let mut o = options(FilletType::Constant(r), HOLLOW);
                if !all_named {
                    edges.truncate(1);
                    o.propagation = PropagationMode::Tangent;
                }
                let made = fillet_edges(&mut m, s, edges, o);
                assert_eq!(made.unwrap_or_else(|e| panic!("{r}: {e}")).len(), 8);
            }
            // The sections by the way out from the house's wall: how much, and its
            // moment about the wall, taken along the way round.
            let round_all =
                |[area, moment]: [f64; 2]| area * straight + 2.0 * PI * (corner * area + moment);
            let spandrel = |r: f64| {
                let area = (1.0 - PI / 4.0) * r * r;
                // Of the square less that of the quarter disc in its far corner.
                [
                    area,
                    r.powi(3) / 2.0 - (PI / 4.0 * r.powi(3) - r.powi(3) / 3.0),
                ]
            };
            let from_rim = |[area, moment]: [f64; 2]| [area, gap * area - moment];
            let want = if eave_first {
                let rim = moments(EDGE, EAVE, gap - EAVE);
                before + round_all(spandrel(EAVE)) - round_all(from_rim(rim))
            } else {
                let eave = moments(EAVE, EDGE, gap - EDGE);
                before - round_all(from_rim(spandrel(EDGE))) + round_all(eave)
            };
            same(
                &mut m,
                s,
                want,
                &format!("{gap}, {eave_first}, {all_named}"),
            );
        }
    }
}

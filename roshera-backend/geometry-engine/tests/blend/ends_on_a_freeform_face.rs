// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Upright edges rounded and bevelled down to a freeform face they end on: the
//! blend is cut by that face, and the volume is a sum done here over its plan.

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::operations::height_field::{height_field_solid, HeightField};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, OperationError};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

/// Control heights of a cubic top on the ground plan 30 × 24.
const TOP: [[f64; 4]; 4] = [
    [6.0, 7.5, 7.0, 6.0],
    [7.0, 9.0, 6.0, 5.5],
    [6.5, 7.0, 8.0, 7.0],
    [6.0, 5.0, 7.0, 8.0],
];

fn plate(m: &mut BRepModel) -> SolidId {
    let ends = vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
    let field = HeightField {
        origin: Point3::ORIGIN,
        x_axis: Vector3::X,
        y_axis: Vector3::Y,
        size: [30.0, 24.0],
        knots_u: ends.clone(),
        knots_v: ends,
        heights: TOP.iter().map(|r| r.to_vec()).collect(),
    };
    height_field_solid(m, &field, &Default::default()).unwrap()
}

/// The top over `(x, y)`, by Bernstein's weights.
fn top(x: f64, y: f64) -> f64 {
    let w = |t: f64| {
        let s = 1.0 - t;
        [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t]
    };
    let (u, v) = (w(x / 30.0), w(y / 24.0));
    (0..4)
        .map(|i| (0..4).map(|j| u[i] * v[j] * TOP[i][j]).sum::<f64>())
        .sum()
}

pub(super) fn boxed(m: &mut BRepModel, lo: [f64; 3], hi: [f64; 3]) -> SolidId {
    let size = [0, 1, 2].map(|i| hi[i] - lo[i]);
    let GeometryId::Solid(s) = TopologyBuilder::new(m)
        .create_box_3d(size[0], size[1], size[2])
        .unwrap()
    else {
        panic!("a box")
    };
    let mid = [0, 1, 2].map(|i| 0.5 * (hi[i] + lo[i]));
    let to = geometry_engine::math::Matrix4::from_translation(&Vector3::from(mid));
    transform_solid(m, s, to, TransformOptions::default()).unwrap();
    s
}

/// What is blended: a post standing on the plate, a pit sunk into it, or a
/// post whose front is the plate's own.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Post,
    Pit,
    Flush,
}

impl Kind {
    fn plan(self) -> ([f64; 2], [f64; 2]) {
        match self {
            Kind::Flush => ([11.0, 0.0], [17.0, 7.0]),
            _ => ([11.0, 9.0], [17.0, 16.0]),
        }
    }
}

fn base(kind: Kind) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let p = plate(&mut m);
    let (lo, hi) = kind.plan();
    let (z, op) = match kind {
        Kind::Pit => ([2.0, 20.0], BooleanOp::Difference),
        _ => ([1.0, 15.0], BooleanOp::Union),
    };
    let tool = boxed(&mut m, [lo[0], lo[1], z[0]], [hi[0], hi[1], z[1]]);
    let s = boolean_general::boolean(&mut m, p, tool, op, Default::default()).unwrap();
    (m, s)
}

/// The edge through `at`, along z.
fn upright(m: &BRepModel, at: [f64; 2]) -> EdgeId {
    let on = |e: EdgeId| {
        let edge = m.edges.get(e).unwrap();
        [0.0, 1.0].iter().all(|t| {
            let p = edge.evaluate(*t, &m.curves).unwrap();
            (p.x - at[0]).hypot(p.y - at[1]) < 1e-7
        })
    };
    let all: Vec<EdgeId> = m.edges.iter().map(|(id, _)| id).collect();
    all.into_iter().find(|e| on(*e)).unwrap()
}

fn blended(
    m: &mut BRepModel,
    s: SolidId,
    e: EdgeId,
    round: bool,
    d: f64,
) -> Result<(), OperationError> {
    if round {
        let options = FilletOptions {
            fillet_type: FilletType::Constant(d),
            radius: d,
            ..Default::default()
        };
        fillet_edges(m, s, vec![e], options).map(drop)
    } else {
        let options = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(d),
            ..Default::default()
        };
        chamfer_edges(m, s, vec![e], options).map(drop)
    }
}

/// `∫∫ f` over what a blend of size `d` takes in plan at the corner `at`, `out`
/// the signs out of the section.
fn over_corner(
    f: impl Fn(f64, f64) -> f64,
    at: [f64; 2],
    out: [f64; 2],
    round: bool,
    d: f64,
) -> f64 {
    const X: [f64; 4] = [
        0.183_434_642_495_649_8,
        0.525_532_409_916_329,
        0.796_666_477_413_626_7,
        0.960_289_856_497_536_3,
    ];
    const W: [f64; 4] = [
        0.362_683_783_378_362,
        0.313_706_645_877_887_3,
        0.222_381_034_453_374_5,
        0.101_228_536_290_376_26,
    ];
    let gauss = |g: &dyn Fn(f64) -> f64, a: f64, b: f64| {
        let (m, h) = (0.5 * (a + b), 0.5 * (b - a));
        (0..4)
            .map(|i| W[i] * (g(m - h * X[i]) + g(m + h * X[i])))
            .sum::<f64>()
            * h
    };
    let at = |u: f64, v: f64| f(at[0] - out[0] * (d - u), at[1] - out[1] * (d - v));
    if round {
        gauss(
            &|a: f64| d * a.cos() * gauss(&|v| at(d * a.sin(), v), d * a.cos(), d),
            0.0,
            std::f64::consts::FRAC_PI_2,
        )
    } else {
        gauss(&|u| gauss(&|v| at(u, v), d - u, d), 0.0, d)
    }
}

fn volume(m: &BRepModel, s: SolidId) -> f64 {
    integrate_solid_exact_boundary(s, m, 1.0)
        .unwrap()
        .properties
        .volume
}

/// Every edge ends where the corners it names are.
fn meets_its_corners(m: &BRepModel, s: SolidId) {
    let solid = m.solids.get(s).unwrap();
    for shell in solid.all_shells() {
        for &f in &m.shells.get(shell).unwrap().faces {
            for l in m.faces.get(f).unwrap().all_loops() {
                for &e in &m.loops.get(l).unwrap().edges {
                    let edge = m.edges.get(e).unwrap();
                    for (t, v) in [(0.0, edge.start_vertex), (1.0, edge.end_vertex)] {
                        let at = Point3::from(m.vertices.get(v).unwrap().position);
                        let off = edge.evaluate(t, &m.curves).unwrap().distance(&at);
                        assert!(off < 1e-6, "edge {e} ends {off} off corner {v}");
                    }
                }
            }
        }
    }
}

/// The blend at one corner of the base, on its left or its right, against the
/// volume it takes or fills down to the top.
fn cut_by_the_top(kind: Kind, left: bool, round: bool) {
    let (lo, hi) = kind.plan();
    let (x, sx) = if left { (lo[0], -1.0) } else { (hi[0], 1.0) };
    let (y, sy) = if kind == Kind::Flush {
        (lo[1], -1.0)
    } else {
        (hi[1], 1.0)
    };
    let (corner, out) = ([x, y], [sx, sy]);
    let (mut m, s) = base(kind);
    let before = volume(&m, s);
    let e = upright(&m, corner);
    blended(&mut m, s, e, round, 1.3).unwrap();
    assert!(m.certify_solid(s).is_sound());
    meets_its_corners(&m, s);
    let change = match kind {
        Kind::Pit => over_corner(|x, y| top(x, y) - 2.0, corner, out, round, 1.3),
        _ => -over_corner(|x, y| 15.0 - top(x, y), corner, out, round, 1.3),
    };
    let got = volume(&m, s) - before;
    assert!((got - change).abs() < 1e-7, "{got}, want {change}");
}

#[test]
fn a_round_down_a_post_is_cut_by_the_top() {
    cut_by_the_top(Kind::Post, false, true);
}

#[test]
fn a_bevel_down_a_post_is_cut_by_the_top() {
    cut_by_the_top(Kind::Post, true, false);
}

#[test]
fn a_round_up_a_pit_is_cut_by_the_top() {
    cut_by_the_top(Kind::Pit, false, true);
}

#[test]
fn a_bevel_up_a_pit_is_cut_by_the_top() {
    cut_by_the_top(Kind::Pit, true, false);
}

/// The front wall goes on beside the edge, so that its own border with the top
/// is carried on past the corner to the blend.
#[test]
fn a_round_on_a_post_flush_with_the_side() {
    cut_by_the_top(Kind::Flush, false, true);
}

#[test]
fn a_bevel_on_a_post_flush_with_the_side() {
    cut_by_the_top(Kind::Flush, false, false);
}

#[test]
fn a_round_on_the_other_side_of_a_flush_post() {
    cut_by_the_top(Kind::Flush, true, true);
}

/// A flat slope under a flush post: its front border is a line, cut at the post
/// and carried on to the blend.
#[test]
fn a_line_is_carried_on_to_the_blend() {
    let slope = |x: f64, y: f64| 5.0 + 0.1 * x + 0.05 * y;
    for (left, round) in [(false, true), (true, true), (true, false)] {
        let mut m = BRepModel::new();
        let field = HeightField {
            origin: Point3::ORIGIN,
            x_axis: Vector3::X,
            y_axis: Vector3::Y,
            size: [20.0, 20.0],
            knots_u: vec![0.0, 0.0, 1.0, 1.0],
            knots_v: vec![0.0, 0.0, 1.0, 1.0],
            heights: [0.0, 20.0]
                .iter()
                .map(|&x| vec![slope(x, 0.0), slope(x, 20.0)])
                .collect(),
        };
        let p = height_field_solid(&mut m, &field, &Default::default()).unwrap();
        let tool = boxed(&mut m, [8.0, 0.0, 1.0], [12.0, 4.0, 15.0]);
        let op = BooleanOp::Union;
        let s = boolean_general::boolean(&mut m, p, tool, op, Default::default()).unwrap();
        let before = volume(&m, s);
        let (x, sx) = if left { (8.0, -1.0) } else { (12.0, 1.0) };
        let e = upright(&m, [x, 0.0]);
        blended(&mut m, s, e, round, 1.0).unwrap();
        assert!(m.certify_solid(s).is_sound());
        meets_its_corners(&m, s);
        let over = |x: f64, y: f64| 15.0 - slope(x, y);
        let want = -over_corner(over, [x, 0.0], [sx, -1.0], round, 1.0);
        let got = volume(&m, s) - before;
        assert!((got - want).abs() < 1e-7, "{got}, want {want}");
    }
}

/// A round on a pocket's mouth takes the bevel on the next side of it on past
/// the pocket's own corner, and the bevel's top edge, a straight spline, with it.
#[test]
fn a_bevels_edge_is_carried_on_to_the_next_round() {
    let mut m = BRepModel::new();
    let block = boxed(&mut m, [0.0, 0.0, 0.0], [40.0, 40.0, 12.0]);
    let tool = boxed(&mut m, [14.0, 14.0, 6.0], [26.0, 26.0, 13.0]);
    let op = BooleanOp::Difference;
    let s = boolean_general::boolean(&mut m, block, tool, op, Default::default()).unwrap();
    let before = volume(&m, s);
    let (d, r) = (2.0, 1.5);
    for (over, round, size) in [([26.0, 20.0], false, d), ([20.0, 26.0], true, r)] {
        let on = Point3::new(over[0], over[1], 12.0);
        let near = |e: &EdgeId| {
            let edge = m.edges.get(*e).unwrap();
            let [a, b] = [0.0, 1.0].map(|t| edge.evaluate(t, &m.curves).unwrap());
            let along = (b - a).normalize().unwrap();
            let off = on - a;
            let t = off.dot(&along);
            t > 0.0 && t < a.distance(&b) && (off - along * t).magnitude() < 1e-7
        };
        let all: Vec<EdgeId> = m.edges.iter().map(|(id, _)| id).collect();
        let e = all.into_iter().find(near).unwrap();
        blended(&mut m, s, e, round, size).unwrap();
        meets_its_corners(&m, s);
    }
    assert!(m.certify_solid(s).is_sound());
    // Level by level the mouth is a rectangle, wider by the bevel one way and
    // by the round the other.
    let quarter = 1.0 - std::f64::consts::FRAC_PI_4;
    let both = r * r * ((d - r) * quarter + r / 6.0);
    let want = -(12.0 * (d * d / 2.0 + r * r * quarter) + both);
    let got = volume(&m, s) - before;
    assert!((got - want).abs() < 1e-7, "{got}, want {want}");
}

/// Two corners of a post, one after the other: the second ends on a face the
/// first has cut.
#[test]
fn two_corners_of_a_post() {
    let (mut m, s) = base(Kind::Post);
    let before = volume(&m, s);
    let (lo, hi) = Kind::Post.plan();
    let mut want = 0.0;
    for (k, (sx, sy)) in [(-1.0, -1.0), (1.0, -1.0)].into_iter().enumerate() {
        let at = [
            if sx < 0.0 { lo[0] } else { hi[0] },
            if sy < 0.0 { lo[1] } else { hi[1] },
        ];
        let (round, d) = (k % 2 == 0, 0.7 + 0.4 * k as f64);
        let e = upright(&m, at);
        blended(&mut m, s, e, round, d).unwrap();
        want -= over_corner(|x, y| 15.0 - top(x, y), at, [sx, sy], round, d);
    }
    assert!(m.certify_solid(s).is_sound());
    let got = volume(&m, s) - before;
    assert!((got - want).abs() < 4e-7, "{got}, want {want}");
}

/// One too large for the wall it runs along is refused, with the size that
/// fits, and leaves the part alone.
#[test]
fn a_blend_past_the_end_of_a_wall_is_refused() {
    let (mut m, s) = base(Kind::Post);
    let before = volume(&m, s);
    for round in [true, false] {
        let e = upright(&m, [17.0, 16.0]);
        let told = blended(&mut m, s, e, round, 6.5).unwrap_err().to_string();
        assert!(told.contains("largest"), "{told}");
        assert!(m.certify_solid(s).is_sound());
        assert_eq!(volume(&m, s), before);
    }
}

/// A round whose foot would run into a pit beside the post is refused: the
/// face it ends on stops there. One that stays clear of the pit is made.
#[test]
fn a_blend_that_runs_into_a_hole_of_that_face_is_refused() {
    // The plate under the post's corner is the pit's far corner here: the pit
    // is cut into a block's own freeform top, and the block's edge is rounded.
    let mut m = BRepModel::new();
    let p = plate(&mut m);
    let hole = boxed(&mut m, [26.6, 21.0, 2.0], [28.9, 22.9, 20.0]);
    let s = boolean_general::boolean(&mut m, p, hole, BooleanOp::Difference, Default::default())
        .unwrap();
    let before = volume(&m, s);
    let e = upright(&m, [30.0, 24.0]);
    let told = blended(&mut m, s, e, true, 8.0).unwrap_err().to_string();
    assert!(told.contains("runs into edge"), "{told}");
    assert_eq!(volume(&m, s), before);
    blended(&mut m, s, e, true, 1.0).unwrap();
    let want = -over_corner(top, [30.0, 24.0], [1.0, 1.0], true, 1.0);
    let got = volume(&m, s) - before;
    assert!((got - want).abs() < 1e-7, "{got}, want {want}");
}

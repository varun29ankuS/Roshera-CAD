// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Blends whose section is not the ball's arc: a conic, and the G2 section that
//! leaves each face as flat as the face is.
//!
//! What a section takes off is worked out here from its definition, by Simpson's
//! rule over the curve, and carried along the edge or round the axis.

use super::changing_round::{edge_between, volume};
use super::coaxial_rims::{largest_named, rim, turned, Piece};
use super::fillet_chamfer_dihedral_matrix::extrude_polygon;
use super::mixed_corner::{boxed, edges_of, less, position};
use super::room_beside_an_edge::{upright, TALL};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::fillet::{
    fillet_edges_reported, FilletOptions, FilletReport, FilletType, PropagationMode,
};
use geometry_engine::operations::section_round::Section;
use geometry_engine::operations::{OperationError, OperationResult};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::queries::boundary_form::BoundaryForm;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

type V2 = (f64, f64);

/// A plan with corners of 90, 60 and wider angles.
const PLAN: [V2; 5] = [(0.0, 0.0), (9.0, 0.0), (12.0, 5.0), (4.0, 10.0), (0.0, 6.0)];

const EVEN: Section = Section::CurvatureContinuous {
    center_radius: None,
};

fn conic(rho: f64) -> Section {
    Section::Conic { rho }
}

fn shaped(
    m: &mut BRepModel,
    s: SolidId,
    edges: Vec<EdgeId>,
    section: Section,
    size: Result<f64, f64>,
) -> OperationResult<FilletReport> {
    // `Ok` a radius, `Err` a reach along the faces.
    let options = FilletOptions {
        fillet_type: FilletType::Constant(size.unwrap_or(1.0)),
        radius: size.unwrap_or(1.0),
        propagation: PropagationMode::Tangent,
        section,
        reach: size.err(),
        ..Default::default()
    };
    fillet_edges_reported(m, s, edges, options)
}

/// How far along the two legs the conic of `rho` is at `t`.
fn conic_at(rho: f64, t: f64) -> V2 {
    let (w, s) = (rho / (1.0 - rho), 1.0 - t);
    let d = s * s + 2.0 * w * s * t + t * t;
    (s * s / d, t * t / d)
}

/// The area between a corner with legs `a` and `b` and the curve that is `at(t)`
/// along them, and that area's centroid from the corner.
fn cut(at: &dyn Fn(f64) -> V2, a: V2, b: V2) -> (f64, V2) {
    let n = 2000;
    let p = |t: f64| {
        let (x, y) = at(t);
        (a.0 * x + b.0 * y, a.1 * x + b.1 * y)
    };
    // Fans from the corner: each a triangle with its centroid at two thirds.
    let (mut area, mut first) = (0.0, (0.0, 0.0));
    let h = 1.0 / n as f64;
    for i in 0..n {
        let t = i as f64 * h;
        // Simpson with the derivative by a central difference of the curve.
        for (u, w) in [(t, 1.0), (t + 0.5 * h, 4.0), (t + h, 1.0)] {
            let e = 1e-5;
            let (lo, hi) = ((u - e).max(0.0), (u + e).min(1.0));
            let (q, l, r) = (p(u), p(lo), p(hi));
            let d = ((r.0 - l.0) / (hi - lo), (r.1 - l.1) / (hi - lo));
            let fan = 0.5 * (q.0 * d.1 - q.1 * d.0) * w * h / 6.0;
            area += fan;
            first.0 += fan * q.0 * 2.0 / 3.0;
            first.1 += fan * q.1 * 2.0 / 3.0;
        }
    }
    (area.abs(), (first.0 / area, first.1 / area))
}

fn unit(a: V2, b: V2) -> V2 {
    let (x, y) = (b.0 - a.0, b.1 - a.1);
    let l = x.hypot(y);
    (x / l, y / l)
}

/// The two directions from corner `i` of `plan`, and the angle between them.
fn legs(plan: &[V2], i: usize) -> (V2, V2, f64) {
    let n = plan.len();
    let a = unit(plan[i], plan[(i + n - 1) % n]);
    let b = unit(plan[i], plan[(i + 1) % n]);
    (a, b, (a.0 * b.0 + a.1 * b.1).acos())
}

fn times(a: V2, by: f64) -> V2 {
    (a.0 * by, a.1 * by)
}

/// The area a round of `r` takes of a corner of angle `alpha`.
fn spandrel(r: f64, alpha: f64) -> f64 {
    let turn = PI - alpha;
    r * r * ((0.5 * turn).tan() - 0.5 * turn)
}

/// Every upright edge of the prism, one at a time and at several fullnesses, by
/// its reach.
#[test]
fn a_conic_starts_at_its_reach_and_takes_off_what_it_should() {
    for (i, reach, rho) in [
        (0, 1.5, 0.35),
        (1, 2.0, 0.5),
        (2, 1.0, 0.8),
        (3, 2.5, 0.1),
        (4, 0.7, 0.6),
    ] {
        let mut m = BRepModel::new();
        let s = extrude_polygon(&mut m, &PLAN, TALL);
        let whole = volume(&m, s);
        let e = upright(&m, s, PLAN[i]);
        shaped(&mut m, s, vec![e], conic(rho), Err(reach)).unwrap();
        assert!(m.certify_solid(s).is_sound());
        let (a, b, _) = legs(&PLAN, i);
        let (off, _) = cut(&|t| conic_at(rho, t), times(a, reach), times(b, reach));
        let made = whole - volume(&m, s);
        assert!(
            (made - off * TALL).abs() < 1e-7,
            "corner {i}: {made} against {}",
            off * TALL
        );
        // Its contacts are edges of the part, all the way up.
        for d in [a, b] {
            let (x, y) = (PLAN[i].0 + d.0 * reach, PLAN[i].1 + d.1 * reach);
            edge_between(&m, s, Vector3::new(x, y, 0.0), Vector3::new(x, y, TALL));
        }
    }
}

/// The conic that is a circle is the ball's round.
#[test]
fn the_conic_of_the_balls_own_fullness_is_the_round() {
    let mut m = BRepModel::new();
    let s = extrude_polygon(&mut m, &PLAN, TALL);
    let whole = volume(&m, s);
    let (_, _, alpha) = legs(&PLAN, 1);
    let w = (0.5 * alpha).sin();
    let e = upright(&m, s, PLAN[1]);
    shaped(&mut m, s, vec![e], conic(w / (1.0 + w)), Ok(1.2)).unwrap();
    let off = whole - volume(&m, s);
    assert!((off - spandrel(1.2, alpha) * TALL).abs() < 1e-11, "{off}");
}

/// Several edges in one call: the reach is the same on each, the ball's radius is
/// not.
#[test]
fn one_reach_does_for_edges_of_different_angles() {
    let mut m = BRepModel::new();
    let s = extrude_polygon(&mut m, &PLAN, TALL);
    let whole = volume(&m, s);
    let edges: Vec<EdgeId> = (0..5).map(|i| upright(&m, s, PLAN[i])).collect();
    let report = shaped(&mut m, s, edges, conic(0.45), Err(1.1)).unwrap();
    assert_eq!(report.faces.len(), 5);
    assert!(m.certify_solid(s).is_sound());
    let off: f64 = (0..5)
        .map(|i| {
            let (a, b, _) = legs(&PLAN, i);
            cut(&|t| conic_at(0.45, t), times(a, 1.1), times(b, 1.1)).0
        })
        .sum();
    assert!((whole - volume(&m, s) - off * TALL).abs() < 1e-7);
}

/// Flat where it leaves each face, and as much taken off as the ball's round
/// between the same contacts; or bending at its middle as asked.
#[test]
fn a_g2_section_leaves_its_faces_flat() {
    for (i, r, center) in [
        (0, 1.0, None),
        (1, 0.8, None),
        (2, 1.5, Some(0.6)),
        (3, 1.0, Some(2.0)),
        (4, 0.9, Some(0.5)),
    ] {
        let mut m = BRepModel::new();
        let s = extrude_polygon(&mut m, &PLAN, TALL);
        let whole = volume(&m, s);
        let e = upright(&m, s, PLAN[i]);
        let section = Section::CurvatureContinuous {
            center_radius: center,
        };
        shaped(&mut m, s, vec![e], section, Ok(r)).unwrap();
        assert!(m.certify_solid(s).is_sound());
        let (a, b, alpha) = legs(&PLAN, i);
        let reach = r / (0.5 * alpha).tan();
        if center.is_none() {
            let off = whole - volume(&m, s);
            assert!((off - spandrel(r, alpha) * TALL).abs() < 1e-10, "{off}");
        }
        let form = BoundaryForm::of_solid(&m, s).unwrap();
        let bend = |p: V2| {
            form.curvature(Point3::new(p.0, p.1, 0.5 * TALL))
                .expect("no crease at the contact")
        };
        let from = |d: V2, by: f64| (PLAN[i].0 + d.0 * by, PLAN[i].1 + d.1 * by);
        for d in [a, b] {
            for by in [reach * 0.9999, reach, reach * 1.0001] {
                let [k1, k2] = bend(from(d, by));
                assert!(k1.abs() < 0.01 / r && k2.abs() < 1e-9, "{k1} {k2}");
            }
        }
        if let Some(center) = center {
            // From the corner along the middle, the nearest of the boundary is the
            // section's own middle.
            let middle = unit((0.0, 0.0), (a.0 + b.0, a.1 + b.1));
            let [k1, k2] = bend(from(middle, 1e-3));
            assert!((k1 * center - 1.0).abs() < 1e-6, "{k1} against 1/{center}");
            assert!(k2.abs() < 1e-9);
        }
    }
}

/// In a corner that goes in, material is added; the shape is the same.
#[test]
fn a_hollow_corner_is_filled_by_the_same_section() {
    let mut m = BRepModel::new();
    let block = boxed(&mut m, [0.0; 3], [6.0; 3]);
    let s = less(&mut m, block, [2.0, 3.0, -1.0], [7.0, 7.0, 7.0]);
    let whole = volume(&m, s);
    let at = |z: f64| Vector3::new(2.0, 3.0, z);
    let e = edge_between(&m, s, at(0.0), at(6.0));
    shaped(&mut m, s, vec![e], conic(0.6), Err(1.25)).unwrap();
    assert!(m.certify_solid(s).is_sound());
    let (off, _) = cut(&|t| conic_at(0.6, t), (1.25, 0.0), (0.0, 1.25));
    let added = volume(&m, s) - whole;
    assert!((added - off * 6.0).abs() < 1e-8, "{added}");
}

/// The top edge of a wedge-ended bar ends on two leaning faces: the blend goes on
/// to one and stops short at the other, in the same curve seen along the edge.
#[test]
fn a_section_ends_on_slanted_faces() {
    for section in [conic(0.3), conic(0.7), EVEN] {
        let mut m = BRepModel::new();
        // Seen from the front: the bottom longer than the top on the right, shorter
        // on the left.
        let front = [(0.0, 0.0), (10.0, 0.0), (8.0, 4.0), (-1.0, 4.0)];
        let s = extrude_polygon(&mut m, &front, 5.0);
        let whole = volume(&m, s);
        let e = edge_between(
            &m,
            s,
            Vector3::new(8.0, 4.0, 5.0),
            Vector3::new(-1.0, 4.0, 5.0),
        );
        shaped(&mut m, s, vec![e], section, Err(1.5)).unwrap();
        assert!(m.certify_solid(s).is_sound());
        let (area, centroid) = match section {
            Section::Conic { rho } => cut(&|t| conic_at(rho, t), (1.5, 0.0), (0.0, 1.5)),
            // The area is the round's; how far down its middle is, is not worked out.
            _ => {
                let v = (whole - volume(&m, s)) / spandrel(1.5, FRAC_PI_2);
                assert!(v > 9.0 && v < 9.0 + 1.5 / 4.0, "{v}");
                continue;
            }
        };
        // `centroid.0` below the top the bar is longer by the lean of its ends.
        let long = 9.0 + centroid.0 * (2.0 - 1.0) / 4.0;
        let off = whole - volume(&m, s);
        assert!((off - area * long).abs() < 1e-7, "{off} {}", area * long);
    }
}

/// Round the top rim of a drum and of a cone, and in the foot of a boss.
#[test]
fn a_section_goes_round_a_whole_rim() {
    use Piece::Line;
    // A drum 3 across its top, 4 at its foot, on a plate: corners at the plate's
    // top edge, at the foot and at the top.
    let section = [
        Line(0.0, 0.0, 7.0, 0.0),
        Line(7.0, 0.0, 7.0, 2.0),
        Line(7.0, 2.0, 4.0, 2.0),
        Line(4.0, 2.0, 3.0, 6.0),
        Line(3.0, 6.0, 0.0, 6.0),
        Line(0.0, 6.0, 0.0, 0.0),
    ];
    let rims = [
        ((7.0, 2.0), (7.0, 0.0), (4.0, 2.0), -1.0),
        ((4.0, 2.0), (7.0, 2.0), (3.0, 6.0), 1.0),
        ((3.0, 6.0), (4.0, 2.0), (0.0, 6.0), -1.0),
    ];
    for (at, one, other, sign) in rims {
        for rho in [0.25, 0.65] {
            let mut m = BRepModel::new();
            let s = turned(&mut m, &section);
            let whole = volume(&m, s);
            let e = rim(&m, s, at);
            shaped(&mut m, s, vec![e], conic(rho), Err(0.8)).unwrap();
            assert!(m.certify_solid(s).is_sound());
            let (a, b) = (times(unit(at, one), 0.8), times(unit(at, other), 0.8));
            let (area, centroid) = cut(&|t| conic_at(rho, t), a, b);
            let off = sign * area * TAU * (at.0 + centroid.0);
            let made = volume(&m, s) - whole;
            assert!((made - off).abs() < 1e-7, "{at:?}: {made} against {off}");
        }
        let mut m = BRepModel::new();
        let s = turned(&mut m, &section);
        let e = rim(&m, s, at);
        shaped(&mut m, s, vec![e], EVEN, Ok(0.8)).unwrap();
        assert!(m.certify_solid(s).is_sound());
    }
}

/// The largest that fits is said in what it was asked by, and is right.
#[test]
fn a_reach_too_far_names_the_furthest() {
    let mut m = BRepModel::new();
    let s = extrude_polygon(&mut m, &PLAN, TALL);
    let e = upright(&m, s, PLAN[1]);
    let why = shaped(&mut m, s, vec![e], conic(0.5), Err(7.0))
        .unwrap_err()
        .to_string();
    // The shorter of the two sides beside the corner.
    let side = 3f64.hypot(5.0);
    let largest = largest_named(&why);
    assert!((largest - side).abs() < 1e-3, "{why}");
    let mut near = |reach: f64| {
        let mut m = BRepModel::new();
        let s = extrude_polygon(&mut m, &PLAN, TALL);
        let e = upright(&m, s, PLAN[1]);
        shaped(&mut m, s, vec![e], conic(0.5), Err(reach)).map(|_| m.certify_solid(s).is_sound())
    };
    assert_eq!(near(largest * 0.9999).ok(), Some(true));
    assert!(near(side * 1.0001).is_err());

    // One of two that has no room is left out, its size said the same way.
    let mut m = BRepModel::new();
    let s = extrude_polygon(&mut m, &PLAN, TALL);
    let edges = [0, 2].map(|i| upright(&m, s, PLAN[i])).to_vec();
    let what_fits = FilletOptions {
        section: conic(0.5),
        reach: Some(5.9),
        graceful_corner_skip: true,
        ..Default::default()
    };
    let report = fillet_edges_reported(&mut m, s, edges.clone(), what_fits).unwrap();
    assert_eq!(report.built_edges, edges[..1]);
    let why = format!("{:?}", report.skipped_edges);
    assert!((largest_named(&why) - side).abs() < 1e-3, "{why}");

    // A leaning end takes more of the edges beside it than the reach.
    let front = [(0.0, 0.0), (10.0, 0.0), (8.0, 4.0), (-1.0, 4.0)];
    for (reach, fits) in [(4.2, false), (3.99, true)] {
        let mut m = BRepModel::new();
        let s = extrude_polygon(&mut m, &front, 5.0);
        let ends = [8.0, -1.0].map(|x| Vector3::new(x, 4.0, 5.0));
        let e = edge_between(&m, s, ends[0], ends[1]);
        match shaped(&mut m, s, vec![e], conic(0.5), Err(reach)) {
            Ok(_) => assert!(fits && m.certify_solid(s).is_sound()),
            Err(e) => {
                let largest = largest_named(&e.to_string());
                assert!(!fits && (largest - 4.0).abs() < 1e-3, "{e}");
            }
        }
    }
}

/// What it does not make it refuses by name, and leaves the part as it was.
#[test]
fn what_no_section_is_made_for_is_refused() {
    let mut m = BRepModel::new();
    let s = boxed(&mut m, [0.0; 3], [5.0; 3]);
    let before = volume(&m, s);
    let corner = Vector3::new(5.0, 5.0, 5.0);
    let along_x = edge_between(&m, s, corner, Vector3::new(0.0, 5.0, 5.0));
    let along_y = edge_between(&m, s, corner, Vector3::new(5.0, 0.0, 5.0));
    for section in [conic(0.5), EVEN] {
        let e = shaped(&mut m, s, vec![along_x, along_y], section, Ok(1.0)).unwrap_err();
        assert!(
            matches!(&e, OperationError::NotImplemented(w) if w.contains("meet at vertex")),
            "{e}"
        );
    }
    let changing = FilletOptions {
        fillet_type: FilletType::Variable(0.5, 1.0),
        radius: 1.0,
        section: conic(0.5),
        ..Default::default()
    };
    let e = fillet_edges_reported(&mut m, s, vec![along_x], changing).unwrap_err();
    assert!(matches!(e, OperationError::NotImplemented(_)), "{e}");
    for section in [
        conic(0.0),
        conic(1.0),
        Section::CurvatureContinuous {
            center_radius: Some(0.0),
        },
    ] {
        let e = shaped(&mut m, s, vec![along_x], section, Ok(1.0)).unwrap_err();
        assert!(matches!(e, OperationError::InvalidInput { .. }), "{e}");
    }
    let e = shaped(&mut m, s, vec![along_x], conic(0.5), Err(-1.0)).unwrap_err();
    assert!(matches!(e, OperationError::InvalidInput { .. }), "{e}");
    assert_eq!(volume(&m, s), before);
    assert_eq!(edges_of(&m, s).len(), 12);
    let ends = m.edges.get(along_x).map(|e| [e.start_vertex, e.end_vertex]);
    assert!(ends
        .unwrap()
        .iter()
        .any(|&v| (position(&m, v) - corner).magnitude() < 1e-12));
}

/// A reach goes for the ordinary round as well: on a square edge it is the radius.
#[test]
fn a_reach_sizes_an_ordinary_round() {
    let mut m = BRepModel::new();
    let s = extrude_polygon(&mut m, &PLAN, TALL);
    let whole = volume(&m, s);
    let e = upright(&m, s, PLAN[1]);
    shaped(&mut m, s, vec![e], Section::Circular, Err(2.0)).unwrap();
    let (_, _, alpha) = legs(&PLAN, 1);
    let r = 2.0 * (0.5 * alpha).tan();
    let off = whole - volume(&m, s);
    assert!((off - spandrel(r, alpha) * TALL).abs() < 1e-10, "{off}");
}

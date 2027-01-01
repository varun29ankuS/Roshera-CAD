// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Two blended edges meeting at a corner whose third edge stays sharp: the top
//! edges of a block, the floor of a pocket.
//!
//! Expected figures come from the shape's definition, not from the kernel. Cut
//! level by level, such a body is its plan with every side moved in by what the
//! blend's profile takes there; the volume is that area integrated over the
//! depth, and a point is inside where it is inside that plan.

use super::mixed_corner::*;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::operations::mixed_corner::MixedCornerShape;
use geometry_engine::operations::recorder::{OperationRecorder, RecordedOperation, RecorderError};
use geometry_engine::operations::transform::{translate, TransformOptions};
use geometry_engine::operations::{OperationError, OperationResult};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::{Plane, SurfaceType};
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::queries::point::{classify_points, PointClass};
use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, PI};
use std::sync::{Arc, Mutex};

type P = [f64; 2];

/// What a side's edge gets.
#[derive(Clone, Copy, Debug)]
enum Cut {
    Sharp,
    Round(f64),
    /// Setback on the level face, setback down the wall.
    Bevel(f64, f64),
}

/// One side of the plan: the angle between the level face and the wall inside
/// the material (or, for a pocket, inside the void), and its blend.
#[derive(Clone, Copy, Debug)]
struct Side {
    lean: f64,
    cut: Cut,
}

fn upright(cut: Cut) -> Side {
    Side {
        lean: FRAC_PI_2,
        cut,
    }
}

impl Side {
    /// Depth at which the blend has run out on the wall.
    fn depth(&self) -> f64 {
        match self.cut {
            Cut::Sharp => 0.0,
            Cut::Round(r) => r / (0.5 * self.lean).tan() * self.lean.sin(),
            Cut::Bevel(_, s) => s * self.lean.sin(),
        }
    }

    /// How far in the side stands at depth `z`.
    fn inset(&self, z: f64) -> f64 {
        let end = self.depth();
        if z >= end {
            return z * self.lean.cos() / self.lean.sin();
        }
        match self.cut {
            Cut::Sharp => 0.0,
            Cut::Round(r) => {
                r / (0.5 * self.lean).tan() - (r * r - (r - z).powi(2)).max(0.0).sqrt()
            }
            Cut::Bevel(c, s) => c + (s * self.lean.cos() - c) * z / end,
        }
    }
}

fn area(p: &[P]) -> f64 {
    (0..p.len())
        .map(|i| {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            0.5 * (a[0] * b[1] - a[1] * b[0])
        })
        .sum()
}

/// The plan (counter-clockwise) with side `i` moved in by `by(i)`.
fn moved(plan: &[P], by: &dyn Fn(usize) -> f64) -> Vec<P> {
    let n = plan.len();
    let line = |i: usize| {
        let (a, b) = (plan[i], plan[(i + 1) % n]);
        let l = (b[0] - a[0]).hypot(b[1] - a[1]);
        let inward = [-(b[1] - a[1]) / l, (b[0] - a[0]) / l];
        (inward, inward[0] * a[0] + inward[1] * a[1] + by(i))
    };
    (0..n)
        .map(|i| {
            let ((m, h), (n, k)) = (line((i + n - 1) % n), line(i));
            let det = m[0] * n[1] - m[1] * n[0];
            [(h * n[1] - k * m[1]) / det, (m[0] * k - n[0] * h) / det]
        })
        .collect()
}

struct Shape {
    plan: Vec<P>,
    sides: Vec<Side>,
}

impl Shape {
    fn all(plan: &[P], side: Side) -> Self {
        Self {
            plan: plan.to_vec(),
            sides: vec![side; plan.len()],
        }
    }

    fn section(&self, z: f64) -> Vec<P> {
        moved(&self.plan, &|i| self.sides[i].inset(z))
    }

    /// Area of the section, integrated from 0 to `h`.
    fn volume(&self, h: f64) -> f64 {
        let mut stops: Vec<f64> = self.sides.iter().map(Side::depth).collect();
        stops.extend([0.0, h]);
        stops.sort_by(f64::total_cmp);
        // Over z = u^2 the integrand is smooth between the stops.
        let f = |u: f64| area(&self.section(u * u)) * 2.0 * u;
        const STEPS: usize = 4000;
        stops
            .windows(2)
            .map(|w| {
                // A hair inside, where each profile is on its own piece.
                let (a, b) = (w[0].sqrt(), w[1].sqrt());
                let d = (b - a) / STEPS as f64;
                (0..=STEPS)
                    .map(|k| {
                        let c = match k {
                            0 | STEPS => 1.0,
                            k if k % 2 == 1 => 4.0,
                            _ => 2.0,
                        };
                        c * f(a + d * k as f64) * d / 3.0
                    })
                    .sum::<f64>()
            })
            .sum()
    }

    fn inside(&self, p: P, z: f64) -> bool {
        let poly = self.section(z);
        let mut c = false;
        for i in 0..poly.len() {
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            if (a[1] > p[1]) != (b[1] > p[1])
                && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
            {
                c = !c;
            }
        }
        c
    }
}

/// The body under the plan, `h` deep, its top at height 0.
fn block(m: &mut BRepModel, s: &Shape, h: f64) -> SolidId {
    let n = s.plan.len();
    let foot = moved(&s.plan, &|i| {
        h * s.sides[i].lean.cos() / s.sides[i].lean.sin()
    });
    let mut at = |p: &P, z: f64| m.vertices.add(p[0], p[1], z);
    let top: Vec<u32> = s.plan.iter().map(|p| at(p, 0.0)).collect();
    let low: Vec<u32> = foot.iter().map(|p| at(p, -h)).collect();
    let mut polygons = vec![top.clone(), low.iter().rev().copied().collect()];
    for i in 0..n {
        let j = (i + 1) % n;
        polygons.push(vec![low[i], low[j], top[j], top[i]]);
    }
    solid_of(m, &polygons)
}

/// The edge over each side of the plan at height `z`.
fn level(m: &BRepModel, s: SolidId, plan: &[P], z: f64) -> Vec<EdgeId> {
    let near = |v: Vector3, p: &P| (v - Vector3::new(p[0], p[1], z)).magnitude() < 1e-9;
    let edges = edges_of(m, s);
    (0..plan.len())
        .map(|i| {
            let (a, b) = (&plan[i], &plan[(i + 1) % plan.len()]);
            *edges
                .keys()
                .find(|&&e| {
                    let e = m.edges.get(e).unwrap();
                    let (p, q) = (position(m, e.start_vertex), position(m, e.end_vertex));
                    near(p, a) && near(q, b) || near(p, b) && near(q, a)
                })
                .unwrap()
        })
        .collect()
}

/// The level face an edge lies on.
fn level_face(m: &BRepModel, s: SolidId, e: EdgeId) -> FaceId {
    let faces = &edges_of(m, s)[&e];
    let flat = |f: &&FaceId| {
        let id = m.faces.get(**f).unwrap().surface_id;
        let plane = m.surfaces.get(id).unwrap();
        plane
            .as_any()
            .downcast_ref::<Plane>()
            .unwrap()
            .normal
            .z
            .abs()
            > 0.99
    };
    *faces.iter().find(flat).unwrap()
}

/// Blends the edges as the shape says: all rounds, or all bevels of one size.
fn blend(m: &mut BRepModel, s: SolidId, edges: &[EdgeId], shape: &Shape) -> OperationResult<()> {
    let mut radii = HashMap::new();
    let mut bevel = None;
    let mut list = Vec::new();
    for (&e, side) in edges.iter().zip(&shape.sides) {
        match side.cut {
            Cut::Sharp => continue,
            Cut::Round(r) => drop(radii.insert(e, r)),
            Cut::Bevel(c, s) => bevel = Some((c, s)),
        }
        list.push(e);
    }
    let Some((c, d)) = bevel else {
        let one = radii.values().copied().next().unwrap();
        let kind = if radii.values().all(|&r| r == one) {
            FilletType::Constant(one)
        } else {
            FilletType::PerEdgeConstant(radii)
        };
        return fillet_edges(m, s, list, options(kind, HOLLOW)).map(drop);
    };
    let kind = if c == d {
        ChamferType::EqualDistance(c)
    } else {
        ChamferType::TwoDistances(c, d)
    };
    let options = ChamferOptions {
        chamfer_type: kind,
        distance1: c,
        distance2: d,
        symmetric: c == d,
        first_faces: list.iter().map(|&e| (e, level_face(m, s, e))).collect(),
        ..Default::default()
    };
    chamfer_edges(m, s, list, options).map(drop)
}

fn surfaces(m: &BRepModel, s: SolidId) -> Vec<SurfaceType> {
    let shell = m.solids.get(s).unwrap().outer_shell;
    let faces = &m.shells.get(shell).unwrap().faces;
    let of = |f: &FaceId| m.surfaces.get(m.faces.get(*f).unwrap().surface_id).unwrap();
    faces.iter().map(|f| of(f).surface_type()).collect()
}

/// Sound, of the volume `want`, every face exact, and points on the right side.
fn check(
    m: &mut BRepModel,
    s: SolidId,
    want: f64,
    holds: &dyn Fn([f64; 3]) -> bool,
    reach: [P; 3],
    lone_bevels: usize,
) -> Result<(), String> {
    let c = m.certify_solid(s);
    if !c.is_sound() {
        return Err(format!("not sound: {c:?}"));
    }
    let got = m.calculate_solid_volume(s).unwrap();
    println!(
        "volume {got:.6}, by the sections {want:.6}, off {:.1e}",
        got - want
    );
    if (got - want).abs() > 1e-7 * want {
        let exact = integrate_solid_exact_boundary(s, m, 1.0).map(|b| b.properties.volume);
        return Err(format!(
            "volume {got}, by the sections {want}: {:e}; on its boundary {exact:?}",
            got - want
        ));
    }
    // A bevel that meets no other is flat, kept between its two lines.
    let exact = [SurfaceType::Plane, SurfaceType::Cylinder];
    let mut others = surfaces(m, s);
    others.retain(|t| !exact.contains(t));
    if others != vec![SurfaceType::Ruled; lone_bevels] {
        return Err(format!("faces on {others:?}"));
    }
    // Points on no level or line of the body: steps by irrational parts.
    let mut points = Vec::new();
    for k in 1..=1500 {
        let part = |step: f64| (k as f64 * step).fract();
        let at = [part(0.754877666), part(0.569840296), part(0.4142135623)];
        points.push([0, 1, 2].map(|i| reach[i][0] + at[i] * (reach[i][1] - reach[i][0])));
    }
    let asked: Vec<Point3> = points
        .iter()
        .map(|p| Point3::new(p[0], p[1], p[2]))
        .collect();
    let told = classify_points(m, s, &asked, 1e-9);
    let bad: Vec<_> = points
        .iter()
        .zip(&told)
        .filter(|(p, t)| (**t == PointClass::Inside) != holds(**p))
        .collect();
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} points on the wrong side: {:?}",
            bad.len(),
            &bad[..bad.len().min(4)]
        ))
    }
}

/// Blends the top of the block and checks it.
fn try_block(shape: &Shape, h: f64) -> Result<(), String> {
    let mut m = BRepModel::new();
    let s = block(&mut m, shape, h);
    let edges = level(&m, s, &shape.plan, 0.0);
    blend(&mut m, s, &edges, shape).map_err(|e| format!("refused: {e}"))?;
    let near = |i: usize| {
        let v = || shape.plan.iter().map(|p| p[i]);
        [
            v().fold(f64::MAX, f64::min) - 0.5,
            v().fold(f64::MIN, f64::max) + 0.5,
        ]
    };
    let deepest = shape.sides.iter().map(Side::depth).fold(0.0, f64::max);
    let holds = |p: [f64; 3]| p[2] < 0.0 && shape.inside([p[0], p[1]], -p[2]);
    let n = shape.sides.len();
    let sharp = |i: usize| matches!(shape.sides[i % n].cut, Cut::Sharp);
    let lone = |&i: &usize| {
        matches!(shape.sides[i].cut, Cut::Bevel(..)) && sharp(i + 1) && sharp(i + n - 1)
    };
    check(
        &mut m,
        s,
        shape.volume(h),
        &holds,
        [near(0), near(1), [-1.2 * deepest, 0.1]],
        (0..n).filter(lone).count(),
    )
}

const RECT: [P; 4] = [[0.0, 0.0], [20.0, 0.0], [20.0, 16.0], [0.0, 16.0]];
const ELL: [P; 6] = [
    [0.0, 0.0],
    [24.0, 0.0],
    [24.0, 10.0],
    [11.0, 10.0],
    [11.0, 22.0],
    [0.0, 22.0],
];

fn regular(n: usize, r: f64) -> Vec<P> {
    let at = |i: usize| 2.0 * PI * i as f64 / n as f64 + 0.3;
    (0..n).map(|i| [r * at(i).cos(), r * at(i).sin()]).collect()
}

fn report(cases: Vec<(String, Result<(), String>)>) {
    let bad: Vec<_> = cases.iter().filter(|c| c.1.is_err()).collect();
    assert!(bad.is_empty(), "{} of {}: {bad:#?}", bad.len(), cases.len());
}

/// The block of the brief, against closed forms: a side set in by the profile
/// `i` leaves (a-2i)(b-2i), and over a quarter round the integrals of `i` and
/// `i^2` are r^2(1-pi/4) and r^3(5/3-pi/2); over a bevel d^2/2 and d^3/3.
#[test]
fn four_top_edges_of_a_block() {
    let (a, b, h) = (20.0, 16.0, 10.0);
    let forms = |one: f64, two: f64| a * b * h - 2.0 * (a + b) * one + 4.0 * two;
    let r: f64 = 2.0;
    for (cut, want) in [
        (
            Cut::Round(r),
            forms(r * r * (1.0 - PI / 4.0), r.powi(3) * (5.0 / 3.0 - PI / 2.0)),
        ),
        (Cut::Bevel(r, r), forms(r * r / 2.0, r.powi(3) / 3.0)),
    ] {
        let shape = Shape::all(&RECT, upright(cut));
        assert!((shape.volume(h) - want).abs() < 1e-8, "the integration");
        try_block(&shape, h).unwrap();
    }
}

#[test]
fn unequal_rounds_mitre() {
    let mut cases = Vec::new();
    for r in [
        [2.0, 1.0, 2.0, 1.0],
        [3.0, 0.5, 1.0, 2.5],
        [1.0, 1.1, 1.0, 1.0],
    ] {
        let sides = r.map(|r| upright(Cut::Round(r))).to_vec();
        let shape = Shape {
            plan: RECT.to_vec(),
            sides,
        };
        cases.push((format!("{r:?}"), try_block(&shape, 10.0)));
    }
    report(cases);
}

#[test]
fn plans_that_are_not_square() {
    let mut cases = Vec::new();
    for n in [3, 5, 6, 8] {
        for cut in [Cut::Round(1.5), Cut::Bevel(1.5, 1.5), Cut::Bevel(2.0, 1.0)] {
            let shape = Shape::all(&regular(n, 12.0), upright(cut));
            cases.push((format!("{n} sides, {cut:?}"), try_block(&shape, 8.0)));
        }
        let mut shape = Shape::all(&regular(n, 12.0), upright(Cut::Round(1.0)));
        shape.sides[0].cut = Cut::Round(2.0);
        cases.push((format!("{n} sides, one of 2"), try_block(&shape, 8.0)));
    }
    report(cases);
}

#[test]
fn some_of_the_edges() {
    let mut cases = Vec::new();
    for cut in [Cut::Round(2.0), Cut::Bevel(2.0, 2.0), Cut::Bevel(1.0, 3.0)] {
        for sharp in [vec![0], vec![1], vec![2, 3]] {
            let mut shape = Shape::all(&RECT, upright(cut));
            for i in &sharp {
                shape.sides[*i].cut = Cut::Sharp;
            }
            cases.push((format!("{cut:?} but {sharp:?}"), try_block(&shape, 10.0)));
        }
    }
    report(cases);
}

#[test]
fn a_plan_with_an_inside_corner() {
    let mut cases = Vec::new();
    for cut in [Cut::Round(2.0), Cut::Bevel(2.0, 2.0), Cut::Bevel(2.0, 1.0)] {
        let shape = Shape::all(&ELL, upright(cut));
        cases.push((format!("{cut:?}"), try_block(&shape, 10.0)));
    }
    // Two sizes, either going further down, and walls that lean.
    for r in [[1.0, 1.5, 2.0], [2.0, 1.5, 1.0]] {
        let mut shape = Shape::all(&ELL, upright(Cut::Round(1.5)));
        for (side, r) in shape.sides[2..5].iter_mut().zip(r) {
            side.cut = Cut::Round(r);
        }
        cases.push((format!("{r:?}"), try_block(&shape, 10.0)));
    }
    for degrees in [80.0_f64, 100.0] {
        let lean = degrees.to_radians();
        let cut = Cut::Round(1.5);
        let shape = Shape::all(&ELL, Side { lean, cut });
        cases.push((format!("all at {degrees}"), try_block(&shape, 6.0)));
    }
    // A plan that turns back by less than a right angle.
    let mut dent = RECT.to_vec();
    dent.insert(1, [10.0, 4.0]);
    for cut in [Cut::Round(1.0), Cut::Round(2.0), Cut::Bevel(1.0, 1.0)] {
        let shape = Shape::all(&dent, upright(cut));
        cases.push((format!("dent, {cut:?}"), try_block(&shape, 10.0)));
    }
    report(cases);
}

#[test]
fn leaning_walls() {
    let mut cases = Vec::new();
    for degrees in [70.0_f64, 100.0, 120.0] {
        for cut in [Cut::Round(1.5), Cut::Bevel(1.5, 1.5), Cut::Bevel(1.0, 2.0)] {
            let lean = degrees.to_radians();
            let shape = Shape::all(&RECT, Side { lean, cut });
            cases.push((format!("all at {degrees}, {cut:?}"), try_block(&shape, 6.0)));
            let mut shape = Shape::all(&RECT, upright(cut));
            shape.sides[1].lean = lean;
            cases.push((format!("one at {degrees}, {cut:?}"), try_block(&shape, 6.0)));
        }
    }
    report(cases);
}

/// A blend that stops at a leaning wall left sharp: one edge alone, two that
/// meet, and three of the four.
#[test]
fn some_of_the_edges_between_leaning_walls() {
    let mut cases = Vec::new();
    for degrees in [70.0_f64, 100.0, 120.0] {
        for cut in [Cut::Round(1.5), Cut::Bevel(1.5, 1.5), Cut::Bevel(1.0, 2.0)] {
            for sharp in [vec![1, 2, 3], vec![2, 3], vec![2]] {
                let lean = degrees.to_radians();
                let mut shape = Shape::all(&RECT, Side { lean, cut });
                for i in &sharp {
                    shape.sides[*i].cut = Cut::Sharp;
                }
                let case = format!("{degrees}, {cut:?} but {sharp:?}");
                cases.push((case, try_block(&shape, 6.0)));
            }
        }
    }
    report(cases);
}

/// The loop round a pocket's floor: the same shape, with space and material
/// changed over.
#[test]
fn a_pocket_floor() {
    let mut cases = Vec::new();
    let two = |cut| {
        vec![
            upright(cut),
            upright(Cut::Round(1.0)),
            upright(cut),
            upright(cut),
        ]
    };
    let shapes = [
        ("round", RECT.to_vec(), vec![upright(Cut::Round(2.0)); 4]),
        (
            "bevel",
            RECT.to_vec(),
            vec![upright(Cut::Bevel(2.0, 2.0)); 4],
        ),
        (
            "uneven bevel",
            RECT.to_vec(),
            vec![upright(Cut::Bevel(1.0, 2.0)); 4],
        ),
        ("two sizes", RECT.to_vec(), two(Cut::Round(2.0))),
        (
            "ell, round",
            ELL.to_vec(),
            vec![upright(Cut::Round(2.0)); 6],
        ),
        (
            "ell, bevel",
            ELL.to_vec(),
            vec![upright(Cut::Bevel(2.0, 2.0)); 6],
        ),
    ];
    for (name, plan, sides) in shapes {
        let shape = Shape { plan, sides };
        let mut m = BRepModel::new();
        let around = boxed(&mut m, [-5.0, -5.0, -5.0], [30.0, 30.0, 8.0]);
        let tool = block(&mut m, &shape, 12.0);
        translate(
            &mut m,
            vec![tool],
            Vector3::Z,
            12.0,
            TransformOptions::default(),
        )
        .unwrap();
        let cut = BooleanOptions::default();
        let s = boolean_operation(&mut m, around, tool, BooleanOp::Difference, cut).unwrap();
        let edges = level(&m, s, &shape.plan, 0.0);
        let made = blend(&mut m, s, &edges, &shape).map_err(|e| format!("refused: {e}"));
        let holds = |p: [f64; 3]| p[2] < 0.0 || !shape.inside([p[0], p[1]], p[2]);
        let want = 35.0 * 35.0 * 13.0 - shape.volume(8.0);
        let reach = [[-1.0, 25.0], [-1.0, 23.0], [-0.1, 2.5]];
        cases.push((
            name.to_string(),
            made.and_then(|()| check(&mut m, s, want, &holds, reach, 0)),
        ));
    }
    report(cases);
}

/// A size with no room is refused, and nothing is changed.
#[test]
fn a_size_with_no_room_is_refused() {
    for cut in [Cut::Round(8.5), Cut::Bevel(8.5, 2.0)] {
        let shape = Shape::all(&RECT, upright(cut));
        let mut m = BRepModel::new();
        let s = block(&mut m, &shape, 30.0);
        let edges = level(&m, s, &shape.plan, 0.0);
        let before = m.calculate_solid_volume(s).unwrap();
        let e = blend(&mut m, s, &edges, &shape).unwrap_err().to_string();
        assert!(e.contains("largest"), "{cut:?}: {e}");
        assert_eq!(surfaces(&m, s).len(), 6);
        assert_eq!(m.calculate_solid_volume(s).unwrap(), before);
    }
}

#[derive(Debug, Default)]
struct Log(Mutex<Vec<RecordedOperation>>);
impl OperationRecorder for Log {
    fn record(&self, op: RecordedOperation) -> Result<(), RecorderError> {
        self.0.lock().unwrap().push(op);
        Ok(())
    }
}

/// The event says that such corners are made, so that one without the word can
/// replay as it was: refused.
#[test]
fn the_event_says_that_corners_are_joined() {
    let mut m = BRepModel::new();
    let shape = Shape::all(&RECT, upright(Cut::Bevel(1.0, 1.0)));
    let s = block(&mut m, &shape, 10.0);
    let edges = level(&m, s, &shape.plan, 0.0);
    let mut old = ChamferOptions {
        join_corners: false,
        ..Default::default()
    };
    let e = chamfer_edges(&mut m, s, edges.clone(), old.clone()).unwrap_err();
    assert!(matches!(e, OperationError::NotImplemented(_)), "{e}");
    let was = FilletOptions {
        ride_rims: false,
        ..options(FilletType::Constant(1.0), MixedCornerShape::Refuse)
    };
    let e = fillet_edges(&mut m, s, edges.clone(), was).unwrap_err();
    assert!(matches!(e, OperationError::NotImplemented(_)), "{e}");

    let log = Arc::new(Log::default());
    m.attach_recorder(Some(log.clone()));
    old.join_corners = true;
    chamfer_edges(&mut m, s, edges, old).unwrap();
    let ops = log.0.lock().unwrap();
    assert_eq!(ops[0].parameters["join_corners"], serde_json::json!(true));
}

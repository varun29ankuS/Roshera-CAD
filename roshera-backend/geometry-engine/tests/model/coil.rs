// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A coil: a strip of rectangular section wound round an axis. Its exact volume
//! costs its length, whichever of its sides' parameters runs along it: measured
//! up the coil it once cost the length squared. Its walls, on cylinders, mesh
//! along their rulings, however unevenly their edges' parameters run.

use std::f64::consts::TAU;
use std::time::Instant;

use geometry_engine::math::nurbs::NurbsSurface;
use geometry_engine::math::nurbs::{interpolate_nurbs_curve, ParameterizationType};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::curve::{Curve, Line, NurbsCurve, ParameterRange};
use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
use geometry_engine::primitives::face::{Face, FaceOrientation};
use geometry_engine::primitives::r#loop::{Loop, LoopType};
use geometry_engine::primitives::shell::{Shell, ShellType};
use geometry_engine::primitives::solid::{Solid, SolidId};
use geometry_engine::primitives::surface::{Cylinder, GeneralNurbsSurface, Plane, Surface};
use geometry_engine::primitives::topology_builder::BRepModel;

const INNER: f64 = 5.0;
const OUTER: f64 = 8.0;
const PITCH: f64 = 2.0;

/// The helix of radius `r` from height `z0`, its parameter running along it
/// evenly but for `warp`.
fn helix(r: f64, z0: f64, warp: f64, turns: f64) -> NurbsCurve {
    let n = (100.0 * turns) as i32;
    let points: Vec<Point3> = (0..=n)
        .map(|k| {
            let s = f64::from(k) / f64::from(n);
            let a = TAU * turns * (s + warp * (TAU * s).sin() / TAU);
            Point3::new(r * a.cos(), r * a.sin(), z0 + PITCH * a / TAU)
        })
        .collect();
    let fit = interpolate_nurbs_curve(&points, 3, ParameterizationType::Uniform).unwrap();
    let knots = fit.knots.values().to_vec();
    NurbsCurve::new(fit.degree, fit.control_points, fit.weights, knots).unwrap()
}

/// The sheet of straight lines from `a` to `b`, along the coil in its second
/// parameter, or `turned`, in its first.
fn flank(a: &NurbsCurve, b: &NurbsCurve, turned: bool) -> GeneralNurbsSurface {
    // The same sheet, its parameters exchanged and its normal kept.
    if turned {
        let pair = |x: &[Point3], y: &[Point3]| {
            y.iter()
                .zip(x)
                .map(|(q, p)| vec![*q, *p])
                .collect::<Vec<_>>()
        };
        let w = b
            .weights
            .iter()
            .zip(&a.weights)
            .map(|(q, p)| vec![*q, *p])
            .collect();
        return GeneralNurbsSurface {
            nurbs: NurbsSurface::new(
                pair(&a.control_points, &b.control_points),
                w,
                a.knots.clone(),
                vec![0.0, 0.0, 1.0, 1.0],
                a.degree,
                1,
            )
            .unwrap(),
        };
    }
    GeneralNurbsSurface {
        nurbs: NurbsSurface::new(
            vec![a.control_points.clone(), b.control_points.clone()],
            vec![a.weights.clone(), b.weights.clone()],
            vec![0.0, 0.0, 1.0, 1.0],
            a.knots.clone(),
            1,
            a.degree,
        )
        .unwrap(),
    }
}

/// A strip `thick` thick between radius 5 and radius 8, wound round the axis.
/// Its upper edges run along their helices at another pace than its lower.
fn coil(m: &mut BRepModel, thick: f64, warp: f64, turns: f64, turned: bool) -> SolidId {
    // Corner (radius, height) of the section, and its helix.
    let corners = [(INNER, 0.0), (OUTER, 0.0), (OUTER, thick), (INNER, thick)];
    let helices = corners.map(|(r, z)| helix(r, z, if z > 0.0 { warp } else { 0.0 }, turns));
    let ends = helices.each_ref().map(|h| {
        let r = h.parameter_range();
        [r.start, r.end].map(|t| h.point_at(t).unwrap())
    });
    let v = ends.map(|e| e.map(|p| m.vertices.add(p.x, p.y, p.z)));
    let long: Vec<u32> = (0..4)
        .map(|i| {
            let range = helices[i].parameter_range();
            let c = m.curves.add(Box::new(helices[i].clone()));
            let along = EdgeOrientation::Forward;
            m.edges.add(Edge::new(0, v[i][0], v[i][1], c, along, range))
        })
        .collect();
    // Side `i` of the section runs from corner `i` to the next.
    let mut side = |i: usize, end: usize| {
        let j = (i + 1) % 4;
        let c = m
            .curves
            .add(Box::new(Line::new(ends[i][end], ends[j][end])));
        m.edges.add(Edge::new(
            0,
            v[i][end],
            v[j][end],
            c,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        ))
    };
    let short: [[u32; 4]; 2] = [0, 1].map(|end| [0, 1, 2, 3].map(|i| side(i, end)));
    let mut faces = Vec::new();
    let mut face =
        |m: &mut BRepModel, s: Box<dyn Surface>, out: Vector3, at: Point3, uses: &[(u32, bool)]| {
            let (u, w) = s.closest_point(&at, Default::default()).unwrap();
            let along = s.normal_at(u, w).unwrap().dot(&out) > 0.0;
            let surface = m.surfaces.add(s);
            let mut l = Loop::new(0, LoopType::Outer);
            uses.iter().for_each(|&(e, fwd)| l.add_edge(e, fwd));
            let l = m.loops.add(l);
            let turned = if along {
                FaceOrientation::Forward
            } else {
                FaceOrientation::Backward
            };
            faces.push(m.faces.add(Face::new(0, surface, l, turned)));
        };
    // Out of the section at each side, at the coil's start, where the way
    // along the coil is +y (and a little up).
    let out = [-Vector3::Z, Vector3::X, Vector3::Z, -Vector3::X];
    let height = PITCH * turns + thick;
    for i in 0..4 {
        let j = (i + 1) % 4;
        let surface: Box<dyn Surface> = if i % 2 == 0 {
            Box::new(flank(&helices[i], &helices[j], turned))
        } else {
            Box::new(Cylinder::new_finite(Point3::ZERO, Vector3::Z, corners[i].0, height).unwrap())
        };
        let at = (ends[i][0] + ends[j][0]) * 0.5;
        // Anticlockwise seen from outside, with +y ahead.
        let uses = [
            (short[0][i], false),
            (long[i], true),
            (short[1][i], true),
            (long[j], false),
        ];
        face(m, surface, out[i], at, &uses);
    }
    for (end, ahead) in [(0, -1.0), (1, 1.0)] {
        let a = TAU * turns * end as f64;
        let n = Vector3::new(-a.sin(), a.cos(), 0.0) * ahead;
        let at = ends[0][end];
        let radial = Vector3::new(a.cos(), a.sin(), 0.0);
        let plane = Plane::new(at, n, radial).unwrap();
        // The section runs anticlockwise seen from behind the start.
        let mut uses = short[end].map(|e| (e, end == 0));
        if end == 1 {
            uses.reverse();
        }
        face(m, Box::new(plane), n, at, &uses);
    }
    let mut shell = Shell::new(0, ShellType::Closed);
    faces.into_iter().for_each(|f| shell.add_face(f));
    let shell = m.shells.add(shell);
    m.solids.add(Solid::new(0, shell))
}

fn volume(m: &BRepModel, s: SolidId) -> f64 {
    integrate_solid_exact_boundary(s, m, 1.0)
        .unwrap()
        .properties
        .volume
}

#[test]
fn a_coil_is_measured_as_fast_along_either_parameter() {
    let (thick, turns) = (0.5, 2.65);
    let want = 0.5 * TAU * turns * (OUTER * OUTER - INNER * INNER) * thick;
    let took = [false, true].map(|turned| {
        let mut m = BRepModel::new();
        let c = coil(&mut m, thick, 0.1, turns, turned);
        let t = Instant::now();
        let got = volume(&m, c);
        assert!(
            (got - want).abs() < 1e-9 * want,
            "turned {turned}: volume {got}, want {want}"
        );
        t.elapsed().as_secs_f64()
    });
    let [along, across] = took;
    assert!(
        along.max(across) < 6.0 * along.min(across),
        "{along} s with the coil in the second parameter, {across} s in the first"
    );
}

/// The walls' two edges have as many points each, at other angles: joined in
/// the order they come, the facets leaned over the wall, 74 degrees off it.
#[test]
fn a_coil_whose_edges_run_at_different_paces_is_sound() {
    for (thick, warp, turns) in [(0.1, 0.3, 0.4), (0.1, -0.3, 0.9), (0.5, 0.1, 5.3)] {
        let mut m = BRepModel::new();
        let c = coil(&mut m, thick, warp, turns, false);
        let cert = m.certify_solid(c);
        assert!(
            cert.is_sound(),
            "thick {thick}, warp {warp}, {turns} turns: {:?}",
            cert.errors
        );
    }
}

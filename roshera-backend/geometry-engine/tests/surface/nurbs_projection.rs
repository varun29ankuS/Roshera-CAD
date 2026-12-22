#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Projecting a 3D point onto a NURBS surface (the footpoint, `closest_point`)
//! must find the TRUE footpoint, to tolerance, or say it could not.
//!
//! The mesher builds every curved face's outline by projecting its edge
//! samples onto the surface. Each projection started from scratch -- an
//! 11 × 11 grid search, then 20 half-strength Newton steps with a stopping
//! test that cannot fire for a point off the surface -- and returned `Ok`
//! whatever it reached. On the GrabCAD bench vice that made outlines that
//! crossed themselves (the face then meshed to nothing) and cost seconds a
//! face. A footpoint is a property of the geometry: these tests pin it.

use geometry_engine::math::{Point3, Tolerance};
use geometry_engine::operations::nurbs_loft::{nurbs_loft, NurbsLoftOptions};
use geometry_engine::primitives::surface::Surface;
use geometry_engine::primitives::topology_builder::BRepModel;

fn ring(n: usize, r: f64, z: f64) -> Vec<Point3> {
    (0..n)
        .map(|i| {
            let a = i as f64 * std::f64::consts::TAU / n as f64;
            Point3::new(r * a.cos(), r * a.sin(), z)
        })
        .collect()
}

/// The NURBS wall of a vice-sized barrel (Ø40–Ø70, 60 mm tall).
fn barrel_wall() -> (BRepModel, u32) {
    let mut m = BRepModel::new();
    let sections = vec![
        ring(20, 20.0, 0.0),
        ring(20, 30.0, 15.0),
        ring(20, 35.0, 30.0),
        ring(20, 30.0, 45.0),
        ring(20, 20.0, 60.0),
    ];
    let s = nurbs_loft(&mut m, sections, NurbsLoftOptions::default()).expect("barrel");
    let solid = m.solids.get(s).expect("solid");
    let shell = m.shells.get(solid.outer_shell).expect("shell");
    let surface_id = shell
        .faces
        .iter()
        .map(|&f| m.faces.get(f).expect("face").surface_id)
        .find(|&sid| m.surfaces.get(sid).expect("surface").type_name() == "NurbsSurface")
        .expect("a NURBS wall");
    (m, surface_id)
}

/// Interior parameter samples (away from the domain border).
fn interior_samples(surface: &dyn Surface) -> Vec<(f64, f64)> {
    let ((u0, u1), (v0, v1)) = surface.parameter_bounds();
    let mut out = Vec::new();
    for i in 1..12 {
        for j in 1..12 {
            out.push((
                u0 + (u1 - u0) * i as f64 / 12.0,
                v0 + (v1 - v0) * j as f64 / 12.0,
            ));
        }
    }
    out
}

#[test]
fn a_point_on_a_nurbs_surface_projects_onto_itself() {
    let (m, sid) = barrel_wall();
    let surface = m.surfaces.get(sid).expect("surface");
    let mut worst = 0.0_f64;
    for (u, v) in interior_samples(surface) {
        let p = surface.point_at(u, v).expect("point");
        let (fu, fv) = surface
            .closest_point(&p, Tolerance::default())
            .expect("footpoint");
        let q = surface.point_at(fu, fv).expect("point");
        worst = worst.max(p.distance(&q));
    }
    assert!(
        worst <= 1e-7,
        "a point ON the surface must project onto itself; worst miss {worst:.3e} mm"
    );
}

#[test]
fn a_point_off_a_nurbs_surface_projects_to_its_true_footpoint() {
    let (m, sid) = barrel_wall();
    let surface = m.surfaces.get(sid).expect("surface");
    let mut worst = 0.0_f64;
    for (u, v) in interior_samples(surface) {
        let foot = surface.point_at(u, v).expect("point");
        let n = surface.normal_at(u, v).expect("normal");
        // 0.2 mm off, along the normal: well inside every radius of curvature
        // here, so `foot` is the unique nearest point.
        for d in [0.2, -0.2] {
            let p = foot + n * d;
            let (fu, fv) = surface
                .closest_point(&p, Tolerance::default())
                .expect("footpoint");
            let q = surface.point_at(fu, fv).expect("point");
            worst = worst.max(foot.distance(&q));
        }
    }
    assert!(
        worst <= 1e-6,
        "a point 0.2 mm off the surface must project to its footpoint; worst miss {worst:.3e} mm"
    );
}

// ---------------------------------------------------------------------------
// Surfaces with many knot spans: the seeded search's grid can miss the span
// that holds the footpoint, and the solver then settles on a TRUE local
// footpoint (orthogonal, stationary) in the wrong basin. CADGenBench part
// 238's thread flanks sent OCCT's face points 1.3 mm away, to the next turn;
// part 242's hooked blend (face 848) sent them 0.08 mm away, to a corner.
// Truth here never comes from `closest_point`: a point ON the surface is at
// distance zero, and a point off it is judged against a dense search on
// every knot span refined by the LOCAL solver.
// ---------------------------------------------------------------------------

use geometry_engine::math::nurbs::NurbsSurface;
use geometry_engine::primitives::surface::GeneralNurbsSurface;

/// A thread flank: rational degree (1, 2), 2 x 321 poles, twenty turns of
/// 45-degree arcs (interior knots doubled) at a 1.5 mm pitch -- the shape
/// of part 238's flanks. Adjacent turns stand 1.3 mm apart along the normal.
fn thread_flank() -> GeneralNurbsSurface {
    const TURNS: usize = 20;
    const ARCS: usize = 8 * TURNS;
    const PITCH: f64 = 1.5;
    let half = std::f64::consts::FRAC_PI_8;
    let w_mid = half.cos();
    // The flank's two edges: (radius, axial offset).
    let edges = [(10.0, 0.0), (10.8, 0.46)];
    let mut poles = Vec::new();
    let mut weights = Vec::new();
    for &(r, z0) in &edges {
        let mut row = Vec::new();
        let mut wrow = Vec::new();
        for j in 0..=2 * ARCS {
            let a = j as f64 * half;
            let rr = if j % 2 == 1 { r / w_mid } else { r };
            row.push(Point3::new(
                rr * a.cos(),
                rr * a.sin(),
                z0 + PITCH * a / std::f64::consts::TAU,
            ));
            wrow.push(if j % 2 == 1 { w_mid } else { 1.0 });
        }
        poles.push(row);
        weights.push(wrow);
    }
    let mut knots_v = vec![0.0; 3];
    for k in 1..ARCS {
        let t = k as f64 / ARCS as f64;
        knots_v.extend([t, t]);
    }
    knots_v.extend([1.0; 3]);
    GeneralNurbsSurface {
        nurbs: NurbsSurface::new(poles, weights, vec![0.0, 0.0, 1.0, 1.0], knots_v, 1, 2)
            .expect("thread flank"),
    }
}

/// A hooked blend: degree (3, 3), 16 x 6 poles, non-rational, its u knots
/// crowding u = 1 where the profile climbs and then turns back -- the shape
/// of part 242's face 848.
fn hooked_blend() -> GeneralNurbsSurface {
    let profile = [
        (0.00, 0.00),
        (0.12, 0.00),
        (0.25, 0.06),
        (0.52, 0.29),
        (0.66, 0.46),
        (0.92, 0.86),
        (1.04, 1.08),
        (1.22, 1.43),
        (1.27, 1.55),
        (1.33, 1.74),
        (1.36, 1.80),
        (1.39, 1.89),
        (1.40, 1.92),
        (1.43, 1.96),
        (1.45, 1.92),
        (1.46, 1.89),
    ];
    let poles: Vec<Vec<Point3>> = profile
        .iter()
        .map(|&(s, h)| (0..6).map(|j| Point3::new(s, 0.2 * j as f64, h)).collect())
        .collect();
    let knots_u = vec![
        0.0, 0.0, 0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 0.875, 0.875, 0.9375, 0.9375,
        0.96875, 0.96875, 1.0, 1.0, 1.0, 1.0,
    ];
    let knots_v = vec![0.0, 0.0, 0.0, 0.0, 0.5, 0.5, 1.0, 1.0, 1.0, 1.0];
    GeneralNurbsSurface {
        nurbs: NurbsSurface::new(poles, vec![vec![1.0; 6]; 16], knots_u, knots_v, 3, 3)
            .expect("hooked blend"),
    }
}

/// Distinct values of a clamped knot vector: the knot-span breaks.
fn breaks(knots: &[f64]) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    for &k in knots {
        if out.last().map_or(true, |l| k > *l) {
            out.push(k);
        }
    }
    out
}

/// Distance from `p` to the surface by a dense search on EVERY knot span,
/// refined by the local solver from the nearest sample. Independent of the
/// global `closest_point` under test.
fn dense_distance(s: &GeneralNurbsSurface, p: &Point3) -> f64 {
    const PER_SPAN: usize = 5;
    let mut best = (f64::INFINITY, (0.0, 0.0));
    for a in breaks(s.nurbs.knots_u.values()).windows(2) {
        for b in breaks(s.nurbs.knots_v.values()).windows(2) {
            for i in 0..=PER_SPAN {
                let u = a[0] + (a[1] - a[0]) * i as f64 / PER_SPAN as f64;
                for j in 0..=PER_SPAN {
                    let v = b[0] + (b[1] - b[0]) * j as f64 / PER_SPAN as f64;
                    let d = s.point_at(u, v).expect("point").distance(p);
                    if d < best.0 {
                        best = (d, (u, v));
                    }
                }
            }
        }
    }
    let (u, v) = s
        .closest_point_near(p, best.1, Tolerance::default())
        .expect("local footpoint");
    best.0.min(s.point_at(u, v).expect("point").distance(p))
}

/// How far `closest_point` lands from `p`.
fn projected_distance(s: &GeneralNurbsSurface, p: &Point3) -> f64 {
    let (u, v) = s.closest_point(p, Tolerance::default()).expect("footpoint");
    s.point_at(u, v).expect("point").distance(p)
}

/// Parameter samples: the given u fractions, `nv` v values off the knots.
fn samples(s: &GeneralNurbsSurface, us: &[f64], nv: usize) -> Vec<(f64, f64)> {
    let ((u0, u1), (v0, v1)) = s.parameter_bounds();
    let mut out = Vec::new();
    for &f in us {
        for j in 0..nv {
            out.push((
                u0 + (u1 - u0) * f,
                v0 + (v1 - v0) * (j as f64 + 0.37) / nv as f64,
            ));
        }
    }
    out
}

fn hook_us() -> Vec<f64> {
    (0..30).map(|i| 0.85 + 0.15 * i as f64 / 29.0).collect()
}

#[test]
fn a_point_on_a_many_turn_thread_flank_projects_onto_itself() {
    let s = thread_flank();
    let mut worst = (0.0_f64, (0.0, 0.0));
    for (u, v) in samples(&s, &[0.1, 0.5, 0.9], 40) {
        let p = s.point_at(u, v).expect("point");
        let d = projected_distance(&s, &p);
        if d > worst.0 {
            worst = (d, (u, v));
        }
    }
    assert!(
        worst.0 <= 1e-7,
        "a point ON a 20-turn thread flank must project onto itself; worst miss {:.3e} mm at {:?}",
        worst.0,
        worst.1
    );
}

#[test]
fn a_point_off_a_many_turn_thread_flank_projects_to_its_nearest_point() {
    let s = thread_flank();
    let mut worst = (0.0_f64, (0.0, 0.0));
    for (u, v) in samples(&s, &[0.1, 0.5, 0.9], 20) {
        let foot = s.point_at(u, v).expect("point");
        let n = s.normal_at(u, v).expect("normal");
        // 0.2 mm off: far inside the 10 mm radius and the 1.3 mm gap to the
        // next turn, so the nearest point is 0.2 mm away.
        for d in [0.2, -0.2] {
            let p = foot + n * d;
            let truth = dense_distance(&s, &p);
            assert!(
                (truth - 0.2).abs() <= 1e-6,
                "dense oracle: {truth} at {:?}",
                (u, v)
            );
            let excess = projected_distance(&s, &p) - truth;
            if excess > worst.0 {
                worst = (excess, (u, v));
            }
        }
    }
    assert!(
        worst.0 <= 1e-6,
        "a point 0.2 mm off a thread flank must land on its nearest point; worst excess {:.3e} mm at {:?}",
        worst.0,
        worst.1
    );
}

#[test]
fn a_point_on_a_hooked_blend_projects_onto_itself() {
    let s = hooked_blend();
    let mut worst = (0.0_f64, (0.0, 0.0));
    for (u, v) in samples(&s, &hook_us(), 12) {
        let p = s.point_at(u, v).expect("point");
        let d = projected_distance(&s, &p);
        if d > worst.0 {
            worst = (d, (u, v));
        }
    }
    assert!(
        worst.0 <= 1e-7,
        "a point ON the hooked blend must project onto itself; worst miss {:.3e} mm at {:?}",
        worst.0,
        worst.1
    );
}

#[test]
fn a_point_off_a_hooked_blend_projects_to_its_nearest_point() {
    let s = hooked_blend();
    let mut worst = (0.0_f64, (0.0, 0.0));
    for (u, v) in samples(&s, &hook_us(), 12) {
        let foot = s.point_at(u, v).expect("point");
        let n = s.normal_at(u, v).expect("normal");
        for d in [0.01, -0.01] {
            let p = foot + n * d;
            let excess = projected_distance(&s, &p) - dense_distance(&s, &p);
            if excess > worst.0 {
                worst = (excess, (u, v));
            }
        }
    }
    assert!(
        worst.0 <= 1e-6,
        "a point 0.01 mm off the hooked blend must land on its nearest point; worst excess {:.3e} mm at {:?}",
        worst.0,
        worst.1
    );
}

//! Marched intersection branches keep their traced geometry (module review
//! finding #2, `Research/2026-12-06-boolean-module-review.md`).
//!
//! The marcher returns one polyline per branch. Branches that meet end to end
//! are chained into one curve; a branch that meets nothing is passed through
//! as traced. Until 2026-12-07 a branch that chained to nothing was REPLACED by
//! the line (0,0,0)->(1,0,0) with placeholder parameter maps, and chaining only
//! tried end->start, so two halves of one loop traced outward from a seed (end
//! meets END) were both replaced.

use super::*;
use crate::primitives::surface::Torus;

/// Samples of the unit-radius circle about `centre` (in the xy plane) from
/// angle `a0` to `a1` in `n` steps, with each sample's angle as its parameter.
fn arc_branch(centre: Point3, a0: f64, a1: f64, n: usize) -> TracedBranch {
    let mut points = Vec::new();
    let mut params = Vec::new();
    for k in 0..=n {
        let a = a0 + (a1 - a0) * k as f64 / n as f64;
        points.push(Point3::new(
            centre.x + a.cos(),
            centre.y + a.sin(),
            centre.z,
        ));
        params.push((a, 0.0));
    }
    TracedBranch::new(points, params.clone(), params).expect("parallel lists")
}

/// Two halves of one loop traced OUTWARD from a seed at angle 0 meet end to
/// END at angle pi. They chain into one closed loop, every sample still on the
/// circle and each sample's parameters still describing that sample.
///
/// Mutation: drop the reversal (attach only end->start) -> two branches -> RED.
#[test]
fn two_halves_traced_outward_from_a_seed_chain_into_one_closed_loop() {
    let pi = std::f64::consts::PI;
    let upper = arc_branch(Point3::ORIGIN, 0.0, pi, 32);
    let lower = arc_branch(Point3::ORIGIN, 0.0, -pi, 32);
    let tol = Tolerance::from_distance(1e-6);

    let chained = chain_traced_branches(vec![upper, lower], &tol);
    assert_eq!(chained.len(), 1, "the two halves are one loop");
    let loop_ = &chained[0];
    assert_eq!(
        loop_.points.len(),
        33 + 33 - 1,
        "the shared end sample is kept once"
    );
    let (first, last) = (loop_.points[0], loop_.points[loop_.points.len() - 1]);
    assert!((first - last).magnitude() < 1e-9, "the chained loop closes");
    for (p, (a, _)) in loop_.points.iter().zip(&loop_.params_a) {
        assert!(((p.x * p.x + p.y * p.y).sqrt() - 1.0).abs() < 1e-12);
        let at_param = Point3::new(a.cos(), a.sin(), 0.0);
        assert!(
            (*p - at_param).magnitude() < 1e-9,
            "a sample's parameter no longer describes it after chaining"
        );
    }
}

/// Two loops that touch nothing come back exactly as traced.
///
/// Mutation: restore the singleton replacement -> the samples are the unit
/// x-segment -> RED.
#[test]
fn disjoint_branches_pass_through_exactly_as_traced() {
    let two_pi = 2.0 * std::f64::consts::PI;
    let a = arc_branch(Point3::ORIGIN, 0.0, two_pi, 24);
    let b = arc_branch(Point3::new(10.0, 0.0, 0.0), 0.0, two_pi, 24);
    let (pa, pb) = (a.points.clone(), b.points.clone());
    let tol = Tolerance::from_distance(1e-6);

    let chained = chain_traced_branches(vec![a, b], &tol);
    assert_eq!(chained.len(), 2);
    assert_eq!(chained[0].points, pa);
    assert_eq!(chained[1].points, pb);
}

/// Distance of `p` from the torus with centre at the origin, axis z.
fn torus_residual(p: Point3, major: f64, minor: f64) -> f64 {
    let ring = (p.x * p.x + p.y * p.y).sqrt() - major;
    ((ring * ring + p.z * p.z).sqrt() - minor).abs()
}

/// Distance of `p` from the infinite cylinder of radius `r` about the x axis.
fn x_cylinder_residual(p: Point3, r: f64) -> f64 {
    ((p.y * p.y + p.z * p.z).sqrt() - r).abs()
}

/// A rod (r = 1, along x through the origin) pierces a torus tube (R = 10,
/// r = 3, axis z) on both sides: four disjoint closed loops, near x = +-7 and
/// x = +-13. Every curve the marcher returns must lie on BOTH surfaces; the
/// placeholder unit line lies on neither (its points have y = z = 0, one unit
/// off the rod).
///
/// Mutation: restore the singleton replacement -> the returned curves include
/// (0,0,0)->(1,0,0) -> RED on the rod residual.
#[test]
fn every_marched_branch_lies_on_both_surfaces() {
    let (major, minor, rod) = (10.0_f64, 3.0_f64, 1.0_f64);
    let torus = Torus::new(Point3::ORIGIN, Vector3::Z, major, minor).expect("torus");
    // Finite, as a boolean operand's lateral face is: x from -15 to 15.
    let cylinder =
        Cylinder::new_finite(Point3::new(-15.0, 0.0, 0.0), Vector3::X, rod, 30.0).expect("rod");
    let tol = Tolerance::from_distance(1e-6);

    let curves = march_surface_intersection(&torus, &cylinder, &tol).expect("marching SSI");
    eprintln!("torus x rod: {} curve(s)", curves.len());
    assert!(
        !curves.is_empty(),
        "the rod pierces the tube: the marcher must find intersection curves"
    );

    // The fitted curve may deviate from the surfaces by its fit error; the
    // placeholder line is a whole unit off, so 1e-2 separates them cleanly.
    const ON_SURFACE: f64 = 1e-2;
    let mut sides = (false, false);
    for (k, c) in curves.iter().enumerate() {
        let range = c.curve.parameter_range();
        for i in 0..=16 {
            let t = range.start + (range.end - range.start) * (i as f64) / 16.0;
            let p = c.curve.point_at(t).expect("curve evaluates");
            let on_torus = torus_residual(p, major, minor);
            let on_rod = x_cylinder_residual(p, rod);
            assert!(
                on_torus < ON_SURFACE && on_rod < ON_SURFACE,
                "curve {k} at t={t:.3} is ({:.4},{:.4},{:.4}): {on_torus:.3e} off the torus, \
                 {on_rod:.3e} off the rod -- not intersection geometry",
                p.x,
                p.y,
                p.z
            );
            if p.x > 0.0 {
                sides.0 = true;
            } else {
                sides.1 = true;
            }
        }
    }
    assert!(
        sides.0 && sides.1,
        "the rod pierces the tube on both sides of the axis; curves found on +x: {}, -x: {}",
        sides.0,
        sides.1
    );
}

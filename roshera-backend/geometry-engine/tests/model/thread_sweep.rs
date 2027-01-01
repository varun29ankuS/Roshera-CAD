// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A straight-sided profile swept along a helix: a closed solid of shared
//! faces, exactly as large as the closed form says, or a refusal that says why.

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::thread::{helical_sweep, ThreadSpec};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::curve::Curve;
use geometry_engine::primitives::helicoid::{Helicoid, HelicoidForm};
use geometry_engine::primitives::spiral::{Spiral, SPLINE_ERROR};
use geometry_engine::primitives::surface::{Surface, SurfaceType};
use geometry_engine::primitives::topology_builder::BRepModel;
use std::f64::consts::TAU;

/// A 60° ridge of 1.25 pitch, 4 at the crest.
fn ridge(turns: f64) -> ThreadSpec {
    ThreadSpec {
        origin: Point3::ZERO,
        axis: Vector3::Z,
        out: Vector3::X,
        profile: vec![[3.2, 0.0], [4.0, 0.45], [4.0, 0.6], [3.2, 1.05]],
        rise: 1.25 / TAU,
        from: 0.0,
        to: turns * TAU,
    }
}

fn volume(model: &BRepModel, solid: u32) -> f64 {
    integrate_solid_exact_boundary(solid, model, 1.0)
        .expect("measured")
        .properties
        .volume
}

#[test]
fn a_thread_encloses_what_its_profile_sweeps() {
    for turns in [0.2, 0.5, 1.0, 1.7, 3.0, 6.0, 8.5, 22.0, 100.0] {
        for left in [false, true] {
            for back in [false, true] {
                let mut spec = ridge(turns);
                if left {
                    spec.rise = -spec.rise;
                }
                if back {
                    spec.to = -spec.to;
                }
                let mut model = BRepModel::new();
                let solid = helical_sweep(&mut model, &spec)
                    .unwrap_or_else(|e| panic!("{turns} turns, left {left}, back {back}: {e}"));
                let (is, should) = (volume(&model, solid), spec.volume());
                assert!(
                    (is - should).abs() < 1e-10 * should,
                    "{turns} turns, left {left}, back {back}: {is} against {should}"
                );
            }
        }
    }
}

/// Stretched along its axis or across it, a flank is no helicoid: refused, and
/// the thread left as it was.
#[test]
fn a_thread_scaled_one_way_is_refused() {
    let spec = ridge(16.0);
    for by in [Vector3::new(1.0, 1.0, 2.0), Vector3::new(1.5, 1.0, 1.0)] {
        let mut model = BRepModel::new();
        let solid = helical_sweep(&mut model, &spec).expect("built");
        let why = transform_solid(
            &mut model,
            solid,
            Matrix4::from_scale(&by),
            TransformOptions::default(),
        )
        .expect_err("refused")
        .to_string();
        assert!(why.contains("thread"), "{why}");
        let (is, should) = (volume(&model, solid), spec.volume());
        assert!((is - should).abs() < 1e-10 * should, "{is} {should}");
    }
}

/// What every caller reads, and not the exact integral alone: the volume served
/// after the mesh has agreed with it, and the certificate. A whole number of
/// turns is where samples spread over all of them fall on one angle.
#[test]
fn a_thread_of_any_turns_certifies_and_reads_its_volume() {
    for turns in [
        1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 12.0, 15.0, 16.0, 16.5, 22.0, 32.0,
    ] {
        let spec = ridge(turns);
        let mut model = BRepModel::new();
        let solid = helical_sweep(&mut model, &spec).expect("swept");
        let c = model.certify_solid(solid);
        assert!(
            c.brep_valid
                && c.watertight
                && c.manifold
                && c.oriented
                && c.shells_outward
                && c.self_intersection_free
                && c.topology.consistent.is_sound(),
            "{turns} turns: {c:?}"
        );
        let (is, should) = (
            model.mass_properties_for(solid).expect("measured").volume,
            spec.volume(),
        );
        assert!(
            (is - should).abs() < 1e-10 * should,
            "{turns} turns: {is} against {should}"
        );
    }
}

/// The closed form itself, by hand: a rectangle's area times the way its
/// middle goes round.
#[test]
fn the_closed_form_is_pappus() {
    let mut spec = ridge(2.0);
    spec.profile = vec![[3.0, 0.0], [5.0, 0.0], [5.0, 0.5], [3.0, 0.5]];
    assert!((spec.volume() - 2.0 * 0.5 * 4.0 * 2.0 * TAU).abs() < 1e-12);
}

#[test]
fn a_square_thread_and_a_bent_one_are_built() {
    for profile in [
        vec![[3.0, 0.0], [5.0, 0.0], [5.0, 0.5], [3.0, 0.5]],
        // Hooked: a corner that turns in.
        vec![[3.0, 0.0], [5.0, 0.2], [4.0, 0.4], [5.0, 0.9], [3.0, 0.7]],
        // The same ways round the other way.
        vec![[3.0, 0.5], [5.0, 0.5], [5.0, 0.0], [3.0, 0.0]],
    ] {
        let mut spec = ridge(4.25);
        spec.profile = profile;
        let mut model = BRepModel::new();
        let solid = helical_sweep(&mut model, &spec).expect("built");
        let (is, should) = (volume(&model, solid), spec.volume());
        assert!((is - should).abs() < 1e-10 * should, "{is} {should}");
    }
}

#[test]
fn what_cannot_be_swept_is_refused_and_says_why() {
    let with = |change: &dyn Fn(&mut ThreadSpec)| {
        let mut spec = ridge(3.0);
        change(&mut spec);
        spec
    };
    let cases: Vec<(&str, ThreadSpec)> = vec![
        ("clear of the axis", with(&|s| s.profile[0][0] = 0.0)),
        ("clear of the axis", with(&|s| s.profile[0][0] = -1.0)),
        ("pitch is zero", with(&|s| s.rise = 0.0)),
        ("angle is zero", with(&|s| s.to = s.from)),
        ("not finite", with(&|s| s.rise = f64::NAN)),
        ("fewer than three", with(&|s| s.profile.truncate(2))),
        ("one place", with(&|s| s.profile[1] = s.profile[0])),
        ("meets itself", with(&|s| s.profile.swap(1, 2))),
        ("too little", with(&|s| s.profile[2][0] += 5e-8)),
        ("runs into the next", with(&|s| s.rise = 1.05 / TAU)),
        ("runs into the next", with(&|s| s.rise = 0.4 / TAU)),
        ("at most", with(&|s| s.to = 1e5)),
        (
            "square to each other",
            with(&|s| s.out = Vector3::new(0.6, 0.0, 0.8)),
        ),
    ];
    for (says, spec) in cases {
        let mut model = BRepModel::new();
        let why = helical_sweep(&mut model, &spec)
            .expect_err(says)
            .to_string();
        assert!(why.contains(says), "wanted {says:?}, got {why:?}");
        assert_eq!(model.solids.len(), 0, "{says}: nothing is left behind");
    }
    // Short of a whole turn the same profile meets nothing.
    let mut model = BRepModel::new();
    let mut spec = ridge(0.95);
    spec.rise = 0.4 / TAU;
    helical_sweep(&mut model, &spec).expect("less than a turn");
}

#[test]
fn a_moved_and_a_mirrored_thread_is_still_a_thread() {
    let moves = [
        Matrix4::from_translation(&Vector3::new(30.0, -20.0, 7.0))
            * Matrix4::from_axis_angle(&Vector3::new(1.0, 2.0, 2.0), 0.7).expect("turn"),
        Matrix4::from_scale(&Vector3::new(1.0, 1.0, -1.0)),
        Matrix4::from_scale(&Vector3::new(-2.0, 2.0, 2.0)),
    ];
    for (i, m) in moves.into_iter().enumerate() {
        let spec = ridge(2.3);
        let mut model = BRepModel::new();
        let solid = helical_sweep(&mut model, &spec).expect("built");
        transform_solid(&mut model, solid, m, TransformOptions::default()).expect("moved");
        let should = spec.volume() * m.determinant().abs();
        let is = volume(&model, solid);
        assert!((is - should).abs() < 1e-10 * should, "{i}: {is} {should}");
        let shell = model.solids.get(solid).expect("solid").outer_shell;
        let flanks: Vec<Helicoid> = model
            .shells
            .get(shell)
            .expect("shell")
            .faces
            .iter()
            .filter_map(|&f| {
                let s = model.faces.get(f)?.surface_id;
                model.surfaces.get(s)?.as_any().downcast_ref().copied()
            })
            .collect();
        assert_eq!(flanks.len(), 2, "{i}");
        let left = m.determinant() < 0.0;
        assert!(flanks.iter().all(|h| (h.form.rise < 0.0) == left), "{i}");
    }
}

fn flank() -> HelicoidForm {
    HelicoidForm::new(
        Point3::new(1.0, 2.0, 3.0),
        (Vector3::Y, Vector3::X),
        0.577,
        -0.2,
    )
    .expect("form")
}

/// The derivatives against differences, the normal against their product, the
/// inverse against the point.
#[test]
fn a_flanks_closed_forms_agree_with_each_other() {
    let s = Helicoid::new(flank(), (-9.0, 40.0), (3.0, 5.0)).expect("flank");
    assert_eq!(s.surface_type(), SurfaceType::Helicoid);
    let h = 1e-5;
    for (u, v) in [(-8.0, 3.1), (0.3, 4.0), (17.7, 4.9), (39.0, 3.0)] {
        let e = s.evaluate_full(u, v).expect("evaluated");
        let at = |a: f64, b: f64| s.point_at(a, b).expect("point");
        let near = |a: Vector3, b: Vector3, tol: f64| assert!((a - b).magnitude() < tol, "{u} {v}");
        near(e.du, (at(u + h, v) - at(u - h, v)) * (0.5 / h), 1e-8);
        near(e.dv, (at(u, v + h) - at(u, v - h)) * (0.5 / h), 1e-8);
        let (p, n) = (s.partials_at(u + h, v), s.partials_at(u - h, v));
        let (p, n) = (p.expect("partials"), n.expect("partials"));
        near(e.duu, (p.1 - n.1) * (0.5 / h), 1e-8);
        near(e.duv, (p.2 - n.2) * (0.5 / h), 1e-8);
        near(
            e.normal,
            e.du.cross(&e.dv).normalize().expect("normal"),
            1e-14,
        );
        let (iu, iv) = s.form.invert(e.position);
        assert!(
            (iu - u).abs() < 1e-13 * 50.0 && (iv - v).abs() < 1e-13,
            "{iu} {iv}"
        );
        // Its principal directions bend as it says: second form over first.
        for (k, d) in [(e.k1, e.dir1), (e.k2, e.dir2)] {
            let (a, b) = {
                let (g11, g12, g22) = (e.du.dot(&e.du), e.du.dot(&e.dv), e.dv.dot(&e.dv));
                let (b1, b2) = (d.dot(&e.du), d.dot(&e.dv));
                let det = g11 * g22 - g12 * g12;
                ((g22 * b1 - g12 * b2) / det, (g11 * b2 - g12 * b1) / det)
            };
            let bends = (e.duu * (a * a) + e.duv * (2.0 * a * b) + e.dvv * (b * b)).dot(&e.normal);
            assert!((bends - k).abs() < 1e-12, "{bends} {k}");
        }
    }
}

/// The nearest point against a dense search, for points on, beside and far
/// from the surface, on its axis too.
#[test]
fn the_nearest_point_of_a_flank_is_the_nearest() {
    let s = Helicoid::new(flank(), (-4.0, 11.0), (3.0, 5.0)).expect("flank");
    let f = s.form;
    let mut points = vec![f.origin, f.origin + f.z * 30.0, f.origin + f.x * 90.0];
    for k in 0..60 {
        let t = f64::from(k);
        points.push(
            f.origin
                + f.x * (6.0 * (1.7 * t).sin())
                + f.y() * (6.0 * (2.3 * t).cos())
                + f.z * (4.0 * (0.9 * t).sin()),
        );
        let (u, v) = (-4.0 + 0.24 * t, 3.0 + 2.0 * (0.7 * t).sin().abs());
        points.push(f.point(u, v) + f.normal(u, v) * (0.05 * (t - 30.0) / 30.0));
    }
    for q in points {
        let (u, v) = s.closest_point(&q, Tolerance::default()).expect("foot");
        let got = s.point_at(u, v).expect("point").distance(&q);
        let mut least = f64::INFINITY;
        for i in 0..=3000 {
            for j in 0..=40 {
                let p = f.point(-4.0 + 0.005 * f64::from(i), 3.0 + 0.05 * f64::from(j));
                least = least.min(p.distance(&q));
            }
        }
        assert!(got <= least + 1e-12, "{q:?}: {got} but {least} is nearer");
        assert!((-4.0..=11.0).contains(&u) && (3.0..=5.0).contains(&v));
    }
}

#[test]
fn a_spirals_closed_forms_agree_with_each_other() {
    let s = Spiral::new(
        Point3::new(1.0, 2.0, 3.0),
        (Vector3::Y, Vector3::X),
        (4.0, 0.03),
        (1.0, -0.2),
        (-3.0, 25.0),
    )
    .expect("spiral");
    let h = 1e-5;
    for t in [-2.9, 0.0, 6.5, 24.0] {
        for n in 1..=5 {
            let d = (s.derivative(t + h, n - 1) - s.derivative(t - h, n - 1)) * (0.5 / h);
            assert!((d - s.derivative(t, n)).magnitude() < 1e-8, "{t} {n}");
        }
    }
    // Its length against chords, and the way back from a length.
    let tol = Tolerance::default();
    let n = 200_000;
    let step = 28.0 / f64::from(n);
    let chords: f64 = (0..n)
        .map(|i| {
            let t = -3.0 + step * f64::from(i);
            s.at(t).distance(&s.at(t + step))
        })
        .sum();
    assert!((s.arc_length(tol) - chords).abs() < 1e-6 * chords);
    let t = s.parameter_at_length(0.3 * chords, tol).expect("there");
    assert!((s.arc_length_between(-3.0, t, tol).expect("length") - 0.3 * chords).abs() < 1e-10);
    // The spline form keeps its parameters and its promise.
    let c = s.to_nurbs();
    let mut worst: f64 = 0.0;
    for i in 0..=5000 {
        let t = -3.0 + 28.0 * f64::from(i) / 5000.0;
        worst = worst.max(c.point_at(t).expect("point").distance(&s.at(t)));
    }
    assert!(worst <= SPLINE_ERROR * 1.001 && worst > 0.0, "{worst}");
    // Turned round, it runs back over the same points.
    let r = s.reversed();
    for t in [-3.0, 4.0, 25.0] {
        assert!(r.point_at(t).expect("point").distance(&s.at(22.0 - t)) < 1e-13);
    }
    let (lo, hi) = s.bounding_box();
    for i in 0..=5000 {
        let p = s.at(-3.0 + 28.0 * f64::from(i) / 5000.0);
        assert!(p.x >= lo.x && p.y >= lo.y && p.z >= lo.z);
        assert!(p.x <= hi.x && p.y <= hi.y && p.z <= hi.z);
    }
}

#[test]
fn the_nearest_point_of_a_spiral_is_the_nearest() {
    let frame = (Vector3::X, Vector3::Z);
    for (r, z) in [
        ((4.0, 0.0), (0.0, 0.2)),
        ((4.0, 0.1), (0.0, 0.0)),
        ((4.0, 0.05), (1.0, -0.1)),
    ] {
        let s = Spiral::new(Point3::ZERO, frame, r, z, (-3.0, 30.0)).expect("spiral");
        for k in 0..200 {
            let t = f64::from(k);
            let q = if k % 2 == 0 {
                Point3::new(8.0 * (1.7 * t).sin(), 8.0 * (2.3 * t).cos(), 7.0 * t.sin())
            } else {
                s.at(-3.0 + 0.16 * t) + Vector3::new(0.01, -0.02, 0.03)
            };
            let got = s.at(s.nearest(q)).distance(&q);
            let least = (0..=33_000)
                .map(|i| s.at(-3.0 + 0.001 * f64::from(i)).distance(&q))
                .fold(f64::INFINITY, f64::min);
            assert!(got <= least + 1e-12, "{q:?}: {got} but {least} is nearer");
        }
    }
}

/// Whether the point is in the sweep, by its own words: at one of its angles
/// about the axis it stands in the profile raised by that angle.
fn within(spec: &ThreadSpec, p: Point3) -> bool {
    let (rho, first) = (p.x.hypot(p.y), p.y.atan2(p.x));
    let mut angle = first + TAU * ((spec.from - first) / TAU).ceil();
    while angle <= spec.to {
        let h = p.z - spec.rise * angle;
        let n = spec.profile.len();
        let mut inside = false;
        for i in 0..n {
            let (a, b) = (spec.profile[i], spec.profile[(i + 1) % n]);
            if (a[1] > h) != (b[1] > h) && rho < a[0] + (h - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
                inside = !inside;
            }
        }
        if inside {
            return true;
        }
        angle += TAU;
    }
    false
}

/// A ray meets a thread where the thread begins, not a facet's width off, and
/// one that misses it misses it.
#[test]
fn a_ray_meets_a_thread_where_it_begins() {
    use geometry_engine::queries::raycast::raycast_solid;
    let spec = ridge(8.5);
    let mut model = BRepModel::new();
    let solid = helical_sweep(&mut model, &spec).expect("swept");
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let (mut met, mut missed) = (0, 0);
    for _ in 0..400 {
        let (a, b) = (next() * TAU, next() * TAU);
        let from = Point3::new(9.0 * a.cos(), 9.0 * a.sin(), next() * 16.0 - 2.0);
        let to = Point3::new(4.0 * b.cos(), 4.0 * b.sin(), next() * 14.0 - 1.0);
        let d = (to - from).normalize().expect("a way");
        let hit = raycast_solid(&model, solid, from, d).expect("answered");
        let end = hit.as_ref().map_or(20.0, |h| h.distance);
        let before = (0..2000)
            .map(|i| end * (f64::from(i) + 0.5) / 2000.0)
            .filter(|&t| t < end - 1e-9)
            .find(|&t| within(&spec, from + d * t));
        assert_eq!(before, None, "in the thread before {hit:?}");
        match hit {
            Some(h) => {
                met += 1;
                let along = h.normal.dot(&d);
                assert!(along < 0.0, "met from inside: {h:?}");
                // Past a hit that does not graze, the thread.
                if along < -0.05 {
                    assert!(within(&spec, from + d * (end + 1e-6)), "{h:?}");
                }
            }
            None => missed += 1,
        }
    }
    assert!(met > 100 && missed > 20, "{met} met, {missed} missed");
}

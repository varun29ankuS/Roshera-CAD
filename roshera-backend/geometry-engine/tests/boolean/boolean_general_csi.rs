// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! The general boolean's meet (phase P3a): curve × surface and curve × curve
//! intersection, and the vertex pool.
//!
//! Every curve kind the kernel's edges carry (and the SSI's own swept and
//! fitted branches) against each of the five surfaces in four general-position
//! placements, checked against this file's own dense oracle and, where a closed
//! form exists, against exact values computed here; tangent touches; near
//! misses either side of the tolerance; curves lying in surfaces; edge × edge
//! crossings, touches, grazes and overlaps; and the pool's merging.

#[path = "../csi_cases/mod.rs"]
mod csi_cases;

use csi_cases::{at, curves, nurbs, oracle, poses, surfaces, unit, Pose, C, S};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean_general::cci::{
    curve_curve_near, grazing, on_three, GRAZE_GAP,
};
use geometry_engine::operations::boolean_general::csi::{proved_curve_surface, TOUCH};
use geometry_engine::operations::boolean_general::{
    curve_curve, curve_surface, tol, AnalyticSurface, CsiError, CurveSurfaceMeet, HitKind,
    VertexPool,
};
use geometry_engine::primitives::curve::{Circle, Curve, Ellipse, Line, Polyline};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

const L: f64 = tol::LINEAR;

fn meet(c: &dyn Curve, range: (f64, f64), s: &S) -> CurveSurfaceMeet {
    curve_surface(c, range, &s.build())
        .unwrap_or_else(|e| panic!("{} x {}: refused: {e}", c.type_name(), s.kind()))
}

fn whole(c: &dyn Curve) -> (f64, f64) {
    let r = c.parameter_range();
    (r.start, r.end)
}

/// The hits of a meeting, checked against the contract every hit keeps: the
/// kernel's own point at its parameter, within LINEAR of the surface, in the
/// range, in order.
fn checked_hits(
    c: &dyn Curve,
    range: (f64, f64),
    s: &S,
    m: &CurveSurfaceMeet,
) -> Vec<(f64, Point3, HitKind)> {
    let CurveSurfaceMeet::Meets { hits, .. } = m else {
        return Vec::new();
    };
    let mut last = f64::NEG_INFINITY;
    for h in hits {
        let q = at(c, h.t);
        assert!(
            h.point.distance(&q) <= 1e-9 * (1.0 + q.magnitude()),
            "hit point is not the kernel's point at its parameter: {h:?} vs {q:?}"
        );
        let d = s.sd(q);
        assert!(
            d.abs() <= L * (1.0 + 1e-9),
            "hit off the surface by {d:e}: {h:?}"
        );
        assert!(
            h.t >= range.0 && h.t <= range.1,
            "hit outside the range: {h:?}"
        );
        assert!(h.t >= last, "hits out of order");
        last = h.t;
    }
    hits.iter().map(|h| (h.t, h.point, h.kind)).collect()
}

// ---------------------------------------------------- general position

#[test]
fn every_curve_kind_meets_every_surface_as_the_dense_oracle_sees() {
    let mut failures = Vec::new();
    let mut crossings = 0;
    let mut per_family: std::collections::BTreeMap<(&str, &str), usize> = Default::default();
    for (pi, pose) in poses().iter().enumerate() {
        for c in curves(pose) {
            let mut ss = surfaces(pose);
            ss.extend(csi_cases::surfaces_through(c.curve.as_ref(), pose));
            for s in ss {
                let range = c.range();
                let label = format!("pose {pi}: {} x {}", c.name, s.kind());
                let m = match curve_surface(c.curve.as_ref(), range, &s.build()) {
                    Ok(m) => m,
                    Err(e) => {
                        failures.push(format!("{label}: refused: {e}"));
                        continue;
                    }
                };
                if m == CurveSurfaceMeet::InSurface {
                    failures.push(format!("{label}: said to lie in the surface"));
                    continue;
                }
                let got = checked_hits(c.curve.as_ref(), range, &s, &m);
                let seen = oracle(c.curve.as_ref(), range, &s, 4000);
                let seen_x: Vec<_> = seen.iter().filter(|o| o.crossing).collect();
                crossings += seen_x.len();
                *per_family.entry((c.kind, s.kind())).or_default() += seen_x.len();
                for o in &seen_x {
                    if !got.iter().any(|g| g.1.distance(&o.point) <= 1e-6) {
                        failures.push(format!("{label}: missed the crossing at t = {}", o.t));
                    }
                }
                let got_x = got.iter().filter(|g| g.2 == HitKind::Crossing).count();
                if got_x != seen_x.len() || got.len() != seen.len() {
                    failures.push(format!(
                        "{label}: {} hits ({got_x} crossings), oracle {} ({} crossings)",
                        got.len(),
                        seen.len(),
                        seen_x.len()
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // The placements are general: most pairs cross.
    println!("{crossings} crossings across the cases");
    // No family is vacuous: every (curve kind, surface) pair crosses somewhere.
    let empty: Vec<_> = per_family.iter().filter(|(_, &n)| n == 0).collect();
    assert!(empty.is_empty(), "families with no crossing: {empty:?}");
    assert_eq!(per_family.len(), 8 * 5, "{:?}", per_family.keys());
    assert!(
        crossings >= 500,
        "only {crossings} crossings across the cases"
    );
}

/// The exact meetings of a line `a + t (b − a)`, `t ∈ [0, 1]`, with a plane,
/// sphere or cylinder, from this file's own quadratic.
fn exact_line(a: Point3, b: Point3, s: &S) -> Vec<f64> {
    let d = b - a;
    let (qa, qb, qc) = match *s {
        S::Plane { o, n } => return vec![(o - a).dot(&n) / d.dot(&n)],
        S::Sphere { c, r } => {
            let w = a - c;
            (d.dot(&d), 2.0 * w.dot(&d), w.dot(&w) - r * r)
        }
        S::Cyl { o, a: ax, r } => {
            let w = a - o;
            let (wp, dp) = (w - ax * w.dot(&ax), d - ax * d.dot(&ax));
            (dp.dot(&dp), 2.0 * wp.dot(&dp), wp.dot(&wp) - r * r)
        }
        _ => return Vec::new(),
    };
    let disc = qb * qb - 4.0 * qa * qc;
    if disc < 0.0 {
        return Vec::new();
    }
    vec![
        (-qb - disc.sqrt()) / (2.0 * qa),
        (-qb + disc.sqrt()) / (2.0 * qa),
    ]
}

#[test]
fn closed_form_pairs_hit_the_exact_values() {
    for pose in poses() {
        let ss = surfaces(&pose);
        // Lines against the plane, the cylinder and the sphere.
        for (a, b) in [
            ([-9.0, -2.3, -3.1], [8.7, 3.9, 2.6]),
            ([1.5, -17.0, -8.0], [-2.0, 14.5, 7.5]),
        ] {
            let (pa, pb) = (pose.pa(a), pose.pa(b));
            let l = Line::new(pa, pb);
            for s in [ss[0], ss[1], ss[2]] {
                let want: Vec<f64> = exact_line(pa, pb, &s)
                    .into_iter()
                    .filter(|t| (0.0..=1.0).contains(t))
                    .collect();
                let m = meet(&l, (0.0, 1.0), &s);
                let got = checked_hits(&l, (0.0, 1.0), &s, &m);
                assert_eq!(got.len(), want.len(), "line x {}", s.kind());
                for (g, w) in got.iter().zip(&want) {
                    let err = g.1.distance(&(pa + (pb - pa) * *w));
                    assert!(err <= 1e-9, "line x {}: {err:e} from exact", s.kind());
                    assert_eq!(g.2, HitKind::Crossing);
                }
            }
        }
        // A circle against the plane: the angles where the height is zero,
        // and against the sphere: the section circle's meetings.
        let c = Circle::new(pose.p(0.5, 0.2, -0.3), pose.v(0.2, 0.3, 1.0), 3.7).unwrap();
        for s in [ss[0], ss[2]] {
            let m = meet(&c, whole(&c), &s);
            let got = checked_hits(&c, whole(&c), &s, &m);
            let seen = oracle(&c, whole(&c), &s, 20_000);
            assert_eq!(got.len(), seen.len(), "circle x {}", s.kind());
            for (g, o) in got.iter().zip(&seen) {
                assert!(g.1.distance(&o.point) <= 1e-9, "circle x {}", s.kind());
            }
        }
    }
}

// ---------------------------------------------------------------- touches

/// The single touch of a meeting, its distance from `want`.
fn one_touch(m: &CurveSurfaceMeet, want: Point3, what: &str) -> f64 {
    let hits = m.hits();
    assert_eq!(hits.len(), 1, "{what}: {m:?}");
    assert_eq!(hits[0].kind, HitKind::Touch, "{what}");
    hits[0].point.distance(&want)
}

#[test]
fn tangent_contacts_are_one_touch_at_the_contact() {
    for pose in poses() {
        // A line tangent to a cylinder of radius 3 about z.
        let cyl = S::cyl(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 3.0);
        let l = Line::new(pose.p(-5.0, 3.0, -2.0), pose.p(6.0, 3.0, 1.5));
        let want = {
            // The point of the line nearest the axis, on y = 3.
            let (a, b) = ([-5.0, -2.0], [6.0, 1.5]);
            let t = -a[0] / (b[0] - a[0]);
            pose.p(0.0, 3.0, a[1] + t * (b[1] - a[1]))
        };
        assert!(one_touch(&meet(&l, (0.0, 1.0), &cyl), want, "line on cylinder") <= 1e-9);
        // A circle tangent to a sphere from outside, in a plane through the
        // sphere's centre.
        let sph = S::sphere(&pose, [0.0, 0.0, 0.0], 4.0);
        let c = Circle::new(pose.p(6.5, 0.0, 0.0), pose.v(0.0, 0.3, 1.0), 2.5).unwrap();
        assert!(
            one_touch(
                &meet(&c, whole(&c), &sph),
                pose.p(4.0, 0.0, 0.0),
                "circle on sphere"
            ) <= 1e-9
        );
        // A circle inside a sphere touching it from within.
        let c = Circle::new(pose.p(-1.0, 0.0, 0.0), pose.v(0.0, 0.0, 1.0), 3.0).unwrap();
        assert!(
            one_touch(
                &meet(&c, whole(&c), &sph),
                pose.p(-4.0, 0.0, 0.0),
                "circle in sphere"
            ) <= 1e-9
        );
        // A line grazing a torus's tube on top, and its outer equator.
        let tor = S::torus(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 5.0, 1.6);
        let l = Line::new(pose.p(-4.0, 5.0, 1.6), pose.p(3.0, 5.0, 1.6));
        assert!(
            one_touch(
                &meet(&l, (0.0, 1.0), &tor),
                pose.p(0.0, 5.0, 1.6),
                "line on tube top"
            ) <= 1e-3
        );
        let l = Line::new(pose.p(-4.0, 6.6, 0.0), pose.p(3.0, 6.6, 0.0));
        assert!(
            one_touch(
                &meet(&l, (0.0, 1.0), &tor),
                pose.p(0.0, 6.6, 0.0),
                "line on equator"
            ) <= 1e-6
        );
    }
}

/// Near-miss cases: the curve at offset `off` (mm, positive outside) from
/// tangency, and where the tangent contact is.
fn near_misses(pose: &Pose, off: f64) -> Vec<(&'static str, Box<dyn Curve>, S, Point3)> {
    let r = 3.0;
    let cyl = S::cyl(pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], r);
    let sph = S::sphere(pose, [0.0, 0.0, 0.0], 4.0);
    let tor = S::torus(pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 5.0, 1.6);
    let half = 0.45_f64;
    let cone = S::cone(pose, [0.0, 0.0, -6.0], [0.0, 0.0, 1.0], half);
    // A straight cubic NURBS along x at y = r + off.
    let straight = |y: f64, z: f64| -> Box<dyn Curve> {
        Box::new(nurbs(
            pose,
            3,
            &[
                [-4.0, y, z],
                [-1.5, y, z],
                [1.0, y, z],
                [3.5, y, z],
                [6.0, y, z],
            ],
            &[1.0; 5],
            &[0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0],
        ))
    };
    // A circle in the plane z = 0 touching the cone's section (radius
    // 6 tan α there) from outside; the cone leans by α, so the gap in the
    // plane is off / cos α.
    let sec = 6.0 * half.tan();
    let rho = 1.5;
    vec![
        (
            "line x cylinder",
            Box::new(Line::new(
                pose.p(-5.0, r + off, -2.0),
                pose.p(6.0, r + off, 1.5),
            )) as Box<dyn Curve>,
            cyl,
            pose.p(0.0, r, -2.0 + 5.0 / 11.0 * 3.5),
        ),
        (
            "circle x sphere",
            Box::new(Circle::new(pose.p(6.5 + off, 0.0, 0.0), pose.v(0.0, 0.3, 1.0), 2.5).unwrap()),
            sph,
            pose.p(4.0, 0.0, 0.0),
        ),
        (
            "line x torus tube top",
            Box::new(Line::new(
                pose.p(-4.0, 5.0, 1.6 + off),
                pose.p(3.0, 5.0, 1.6 + off),
            )),
            tor,
            pose.p(0.0, 5.0, 1.6),
        ),
        (
            "cubic NURBS x cylinder",
            straight(r + off, 0.7),
            cyl,
            pose.p(0.0, r, 0.7),
        ),
        (
            "cubic NURBS x torus tube top",
            straight(5.0, 1.6 + off),
            tor,
            pose.p(0.0, 5.0, 1.6),
        ),
        (
            "circle x cone",
            Box::new(
                Circle::new(
                    pose.p(sec + rho + off / half.cos(), 0.0, 0.0),
                    pose.v(0.0, 0.0, 1.0),
                    rho,
                )
                .unwrap(),
            ),
            cone,
            pose.p(sec, 0.0, 0.0),
        ),
        (
            "circle x torus equator",
            Box::new(
                Circle::new(
                    pose.p(6.6 + 1.2 + off, 0.0, 0.0),
                    pose.v(0.0, 0.0, 1.0),
                    1.2,
                )
                .unwrap(),
            ),
            tor,
            pose.p(6.6, 0.0, 0.0),
        ),
    ]
}

/// How far from the contact a touch may sit: on a torus's tube top a line
/// meets the surface to fourth order, so the band within the tolerance is
/// some 0.07 mm long and the extreme is pinned to the cube root of rounding.
fn reach(name: &str) -> f64 {
    if name.contains("tube top") {
        1e-3
    } else {
        1e-6
    }
}

#[test]
fn a_pass_within_the_tolerance_is_one_touch_and_beyond_it_nothing() {
    for pose in poses() {
        for (off, expect) in [(0.5 * L, 1usize), (2.0 * L, 0)] {
            for (name, c, s, want) in near_misses(&pose, off) {
                let m = meet(c.as_ref(), whole(c.as_ref()), &s);
                checked_hits(c.as_ref(), whole(c.as_ref()), &s, &m);
                if expect == 0 {
                    assert!(m.hits().is_empty(), "{name} at +{off:e}: {m:?}");
                } else {
                    let err = one_touch(&m, want, name);
                    assert!(
                        err <= reach(name),
                        "{name} at +{off:e}: touch {err:e} from the contact"
                    );
                }
            }
        }
    }
}

#[test]
fn a_dip_within_the_touch_limit_is_one_touch_and_beyond_it_two_crossings() {
    for pose in poses() {
        for off in [-0.5 * TOUCH, -0.5 * L, -2.0 * L] {
            for (name, c, s, want) in near_misses(&pose, off) {
                // A line and a circle are what they say to rounding; a
                // fitted curve is no truer than the tolerance.
                let limit = if name.contains("NURBS") { L } else { TOUCH };
                let expect = if -off <= limit { 1 } else { 2 };
                let m = meet(c.as_ref(), whole(c.as_ref()), &s);
                checked_hits(c.as_ref(), whole(c.as_ref()), &s, &m);
                if expect == 1 {
                    let err = one_touch(&m, want, name);
                    assert!(
                        err <= reach(name),
                        "{name} at {off:e}: touch {err:e} from the contact"
                    );
                } else {
                    let hits = m.hits();
                    assert_eq!(hits.len(), 2, "{name} at {off:e}: {m:?}");
                    assert!(hits.iter().all(|h| h.kind == HitKind::Crossing), "{name}");
                    for h in hits {
                        // Either side of the contact, about √(2 R dip) away.
                        let d = h.point.distance(&want);
                        assert!(
                            d > 1e-5 && d < 0.2,
                            "{name}: crossing {d:e} from the contact"
                        );
                    }
                }
            }
        }
    }
}

// ------------------------------------------------------ lying in a surface

#[test]
fn a_curve_lying_in_a_surface_is_reported_as_such() {
    for pose in poses() {
        let cyl = S::cyl(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 3.0);
        let sph = S::sphere(&pose, [0.0, 0.0, 0.0], 4.0);
        let pln = S::plane(&pose, [0.0, 0.0, 1.0], [0.0, 0.0, 1.0]);
        let tor = S::torus(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 5.0, 1.6);
        let half = 0.45_f64;
        let cone = S::cone(&pose, [0.0, 0.0, -6.0], [0.0, 0.0, 1.0], half);
        let (sa, ca) = half.sin_cos();
        let gen = |s: f64| pose.p(s * sa, 0.0, -6.0 + s * ca);
        let lying: Vec<(&str, Box<dyn Curve>, S)> = vec![
            (
                "generator on a cylinder",
                Box::new(Line::new(pose.p(3.0, 0.0, -4.0), pose.p(3.0, 0.0, 5.0))),
                cyl,
            ),
            (
                "section of a cylinder",
                Box::new(Circle::new(pose.p(0.0, 0.0, 2.0), pose.v(0.0, 0.0, 1.0), 3.0).unwrap()),
                cyl,
            ),
            (
                "small circle on a sphere",
                Box::new(Circle::new(pose.p(0.0, 0.0, 2.4), pose.v(0.0, 0.0, 1.0), 3.2).unwrap()),
                sph,
            ),
            (
                "tilted great circle",
                Box::new(Circle::new(pose.p(0.0, 0.0, 0.0), pose.v(0.3, -0.5, 1.0), 4.0).unwrap()),
                sph,
            ),
            (
                "line in a plane",
                Box::new(Line::new(pose.p(-3.0, 2.0, 1.0), pose.p(4.0, -1.0, 1.0))),
                pln,
            ),
            (
                "ellipse in a plane",
                Box::new(
                    Ellipse::new(
                        pose.p(1.0, 1.0, 1.0),
                        pose.v(1.0, 0.0, 0.0),
                        pose.v(0.0, 1.0, 0.0),
                        5.0,
                        2.0,
                    )
                    .unwrap(),
                ),
                pln,
            ),
            (
                "outer equator of a torus",
                Box::new(Circle::new(pose.p(0.0, 0.0, 0.0), pose.v(0.0, 0.0, 1.0), 6.6).unwrap()),
                tor,
            ),
            (
                "meridian of a torus",
                Box::new(Circle::new(pose.p(5.0, 0.0, 0.0), pose.v(0.0, 1.0, 0.0), 1.6).unwrap()),
                tor,
            ),
            (
                "generator of a cone",
                Box::new(Line::new(gen(1.0), gen(9.0))),
                cone,
            ),
            (
                "section of a cone",
                Box::new(
                    Circle::new(
                        pose.p(0.0, 0.0, 0.0),
                        pose.v(0.0, 0.0, 1.0),
                        6.0 * half.tan(),
                    )
                    .unwrap(),
                ),
                cone,
            ),
            (
                "straight cubic in a plane",
                Box::new(nurbs(
                    &pose,
                    3,
                    &[
                        [-4.0, 1.0, 1.0],
                        [-1.0, 2.0, 1.0],
                        [2.0, -3.0, 1.0],
                        [5.0, 1.0, 1.0],
                    ],
                    &[1.0; 4],
                    &[0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
                )),
                pln,
            ),
        ];
        for (name, c, s) in lying {
            let m = meet(c.as_ref(), whole(c.as_ref()), &s);
            assert_eq!(m, CurveSurfaceMeet::InSurface, "{name}");
        }
        // A generator run on through the apex leaves the cone there: it lies
        // in it from the apex on, and nowhere before.
        let l = Line::new(gen(-4.0), gen(6.0));
        match meet(&l, (0.0, 1.0), &cone) {
            CurveSurfaceMeet::Meets { hits, along } => {
                assert!(hits.is_empty(), "{hits:?}");
                assert_eq!(along.len(), 1);
                assert!(
                    (along[0].0 - 0.4).abs() <= 1e-9 && along[0].1 == 1.0,
                    "{along:?}"
                );
            }
            other => panic!("generator through the apex: {other:?}"),
        }
        // A polyline with one segment in the plane: that segment, and the
        // crossings of the others.
        let p = Polyline::new(vec![
            pose.p(0.0, 0.0, -2.0),
            pose.p(1.0, 0.0, 1.0),
            pose.p(3.0, 1.0, 1.0),
            pose.p(4.0, 2.0, 3.0),
        ])
        .unwrap();
        match meet(&p, (0.0, 1.0), &pln) {
            CurveSurfaceMeet::Meets { hits, along } => {
                assert_eq!(along.len(), 1, "{along:?}");
                assert!(
                    (along[0].0 - 1.0 / 3.0).abs() <= 1e-9
                        && (along[0].1 - 2.0 / 3.0).abs() <= 1e-9
                );
                assert!(
                    hits.is_empty(),
                    "the segment's ends are its run's: {hits:?}"
                );
            }
            other => panic!("polyline: {other:?}"),
        }
        // A swept branch lies in both its surfaces.
        let a =
            AnalyticSurface::cylinder(pose.p(0.0, 0.0, 0.0), pose.v(1.0, 0.1, 0.05), 2.5).unwrap();
        let b = AnalyticSurface::sphere(pose.p(0.5, 0.4, 0.3), 3.5).unwrap();
        for br in csi_cases::swept_branches(&pose) {
            for s in [&a, &b] {
                assert_eq!(
                    curve_surface(br.as_ref(), whole(br.as_ref()), s).unwrap(),
                    CurveSurfaceMeet::InSurface
                );
            }
        }
    }
}

// ----------------------------------------------------------- refusals

#[test]
fn bad_ranges_and_degenerate_curves_are_typed_refusals() {
    let pose = poses()[1];
    let s = S::sphere(&pose, [0.0, 0.0, 0.0], 4.0).build();
    let l = Line::new(pose.p(-5.0, 0.0, 0.0), pose.p(5.0, 0.0, 0.0));
    assert!(matches!(
        curve_surface(&l, (0.8, 0.2), &s),
        Err(CsiError::BadRange(_))
    ));
    assert!(matches!(
        curve_surface(&l, (0.0, 1.5), &s),
        Err(CsiError::BadRange(_))
    ));
    assert!(matches!(
        curve_surface(&l, (f64::NAN, 1.0), &s),
        Err(CsiError::BadRange(_))
    ));
    let dot = Line::new(pose.p(1.0, 1.0, 1.0), pose.p(1.0, 1.0, 1.0));
    assert!(matches!(
        curve_surface(&dot, (0.0, 1.0), &s),
        Err(CsiError::DegenerateCurve(_))
    ));
}

#[test]
fn closed_forms_and_pieces_are_proved_and_the_sampler_is_not() {
    let pose = poses()[2];
    let ss = surfaces(&pose);
    for c in curves(&pose) {
        for s in &ss {
            let p = proved_curve_surface(c.curve.as_ref(), c.range(), &s.build()).unwrap();
            match c.kind {
                "swept" => assert!(p.is_none(), "{}", c.name),
                _ => {
                    let p = p.unwrap_or_else(|| panic!("{} x {} not proved", c.name, s.kind()));
                    assert_eq!(p, meet(c.curve.as_ref(), c.range(), s), "{}", c.name);
                }
            }
        }
    }
}

// ------------------------------------------------------- curve x curve

#[test]
fn curves_crossing_touching_grazing_and_overlapping() {
    for pose in poses() {
        // Two lines crossing at a point.
        let x = pose.p(0.7, -0.4, 1.1);
        let a = Line::new(
            x - pose.v(3.0, 1.0, 0.5),
            x + pose.v(4.0, 1.0 + 1.0 / 3.0, 2.0 / 3.0),
        );
        let b = Line::new(x - pose.v(-1.0, 2.0, 1.0), x + pose.v(-2.0, 4.0, 2.0));
        let m = curve_curve(&a, (0.0, 1.0), &b, (0.0, 1.0)).unwrap();
        assert_eq!(m.hits.len(), 1, "{m:?}");
        assert!(m.hits[0].point.distance(&x) <= 1e-9 && m.hits[0].kind == HitKind::Crossing);
        assert!(
            (at(&a, m.hits[0].t1).distance(&x)) <= 1e-9
                && at(&b, m.hits[0].t2).distance(&x) <= 1e-9
        );
        // Skew lines apart by half and twice the tolerance.
        let side = unit(pose.v(3.0, 1.0, 0.5).cross(&pose.v(-1.0, 2.0, 1.0)));
        for (gap, n) in [(0.5 * L, 1), (2.0 * L, 0)] {
            let b = Line::new(
                x + side * gap - pose.v(-1.0, 2.0, 1.0),
                x + side * gap + pose.v(-2.0, 4.0, 2.0),
            );
            let m = curve_curve(&a, (0.0, 1.0), &b, (0.0, 1.0)).unwrap();
            assert_eq!(m.hits.len(), n, "skew by {gap:e}: {m:?}");
        }
        // Collinear lines sharing a stretch, and end to end.
        let d = pose.v(1.0, 0.5, -0.25);
        let a = Line::new(x, x + d * 4.0);
        let b = Line::new(x + d * 3.0, x + d * 6.0);
        let m = curve_curve(&a, (0.0, 1.0), &b, (0.0, 1.0)).unwrap();
        assert!(m.hits.is_empty() && m.overlaps.len() == 1, "{m:?}");
        let o = m.overlaps[0];
        assert!(
            (o.t1.0 - 0.75).abs() <= 1e-12 && (o.t1.1 - 1.0).abs() <= 1e-12,
            "{o:?}"
        );
        assert!(
            (o.t2.0 - 0.0).abs() <= 1e-12 && (o.t2.1 - 1.0 / 3.0).abs() <= 1e-12,
            "{o:?}"
        );
        let b = Line::new(x + d * 4.0, x + d * 6.0);
        let m = curve_curve(&a, (0.0, 1.0), &b, (0.0, 1.0)).unwrap();
        assert!(
            m.overlaps.is_empty() && m.hits.len() == 1 && m.hits[0].kind == HitKind::Touch,
            "{m:?}"
        );
        // Parallel and apart.
        let b = Line::new(x + side, x + side + d * 4.0);
        assert_eq!(
            curve_curve(&a, (0.0, 1.0), &b, (0.0, 1.0)).unwrap(),
            Default::default()
        );

        // A line through a circle in its plane, tangent to it, and through
        // its plane at a point of it.
        let n = pose.v(0.0, 0.0, 1.0);
        let c = Circle::new(pose.p(0.0, 0.0, 0.0), n, 2.0).unwrap();
        let l = Line::new(pose.p(-3.0, 1.0, 0.0), pose.p(3.0, 1.0, 0.0));
        let m = curve_curve(&l, (0.0, 1.0), &c, (0.0, 1.0)).unwrap();
        assert_eq!(m.hits.len(), 2);
        for h in &m.hits {
            assert!(
                h.kind == HitKind::Crossing
                    && ((h.point - pose.p(0.0, 0.0, 0.0)).magnitude() - 2.0).abs() <= 1e-9
            );
            assert!(
                at(&c, h.t2).distance(&h.point) <= 1e-9 && at(&l, h.t1).distance(&h.point) <= 1e-9
            );
        }
        let l = Line::new(pose.p(-3.0, 2.0, 0.0), pose.p(3.0, 2.0, 0.0));
        let m = curve_curve(&c, (0.0, 1.0), &l, (0.0, 1.0)).unwrap();
        assert!(
            m.hits.len() == 1 && m.hits[0].kind == HitKind::Touch,
            "{m:?}"
        );
        assert!(m.hits[0].point.distance(&pose.p(0.0, 2.0, 0.0)) <= 1e-9);
        let q = pose.p(2.0 * 0.6, 2.0 * 0.8, 0.0);
        let l = Line::new(q - pose.v(0.3, 0.1, 2.0), q + pose.v(0.3, 0.1, 2.0));
        let m = curve_curve(&l, (0.0, 1.0), &c, (0.0, 1.0)).unwrap();
        assert!(
            m.hits.len() == 1 && m.hits[0].point.distance(&q) <= 1e-9,
            "{m:?}"
        );

        // Two coplanar circles crossing, and touching.
        let c2 = Circle::new(pose.p(3.0, 0.0, 0.0), n, 2.0).unwrap();
        let m = curve_curve(&c, (0.0, 1.0), &c2, (0.0, 1.0)).unwrap();
        assert_eq!(m.hits.len(), 2);
        for h in &m.hits {
            assert!(
                h.point.distance(&pose.p(1.5, (1.75f64).sqrt(), 0.0)) <= 1e-9
                    || h.point.distance(&pose.p(1.5, -(1.75f64).sqrt(), 0.0)) <= 1e-9
            );
        }
        let c3 = Circle::new(pose.p(0.0, 3.5, 0.0), n, 1.5).unwrap();
        let m = curve_curve(&c, (0.0, 1.0), &c3, (0.0, 1.0)).unwrap();
        assert!(
            m.hits.len() == 1 && m.hits[0].kind == HitKind::Touch,
            "{m:?}"
        );
        assert!(m.hits[0].point.distance(&pose.p(0.0, 2.0, 0.0)) <= 1e-9);
        // A circle against itself shares its whole turn.
        let m = curve_curve(&c, (0.0, 1.0), &c, (0.0, 1.0)).unwrap();
        assert!(m.hits.is_empty() && !m.overlaps.is_empty(), "{m:?}");

        // A planar cubic against a line in its plane: every crossing the
        // dense oracle sees.
        let cubic = nurbs(
            &pose,
            3,
            &[
                [-6.0, -2.0, 0.0],
                [-3.0, 4.0, 0.0],
                [0.0, -4.0, 0.0],
                [3.0, 4.0, 0.0],
                [6.0, -2.0, 0.0],
            ],
            &[1.0; 5],
            &[0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0],
        );
        let l = Line::new(pose.p(-7.0, 0.3, 0.0), pose.p(7.0, 0.1, 0.0));
        let m = curve_curve(&cubic, (0.0, 1.0), &l, (0.0, 1.0)).unwrap();
        let side_of = |p: Point3| {
            let (a, b) = (pose.p(-7.0, 0.3, 0.0), pose.p(7.0, 0.1, 0.0));
            (b - a).cross(&(p - a)).dot(&n)
        };
        let k = 4000;
        let vals: Vec<f64> = (0..=k)
            .map(|i| side_of(at(&cubic, i as f64 / k as f64)))
            .collect();
        let changes = vals
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        assert!(changes >= 3);
        assert_eq!(m.hits.len(), changes, "{m:?}");
        for h in &m.hits {
            assert!(side_of(h.point).abs() <= 1e-6 && h.kind == HitKind::Crossing);
            assert!(
                at(&cubic, h.t1).distance(&h.point) <= 1e-7
                    && at(&l, h.t2).distance(&h.point) <= 1e-7
            );
        }
        // A cubic against itself: one shared stretch over its whole range.
        let m = curve_curve(&cubic, (0.0, 1.0), &cubic, (0.0, 1.0)).unwrap();
        assert!(m.hits.is_empty() && m.overlaps.len() == 1, "{m:?}");
        assert!(m.overlaps[0].t1 == (0.0, 1.0), "{m:?}");

        // Grazing: the cubic and itself turned by 3e-7 rad about its point at
        // 0.4 run within the graze gap and cross there.
        let p0 = at(&cubic, 0.4);
        let turn = |q: Point3| {
            let w = q - p0;
            let (u, v) = (pose.v(1.0, 0.0, 0.0), pose.v(0.0, 1.0, 0.0));
            let (x, y) = (w.dot(&u), w.dot(&v));
            let (s, c) = (3e-7f64).sin_cos();
            p0 + u * (c * x - s * y) + v * (s * x + c * y) + n * w.dot(&n)
        };
        let turned = geometry_engine::primitives::curve::NurbsCurve::new(
            3,
            cubic.control_points.iter().map(|&q| turn(q)).collect(),
            vec![1.0; 5],
            cubic.knots.clone(),
        )
        .unwrap();
        let g = grazing(&cubic, (0.0, 1.0), &turned, (0.0, 1.0)).unwrap();
        assert_eq!(g.len(), 1, "{g:?}");
        assert!(
            g[0].point.distance(&p0) <= 1e-4,
            "graze at {:e} from the turn",
            g[0].point.distance(&p0)
        );
        let _ = GRAZE_GAP;

        // Gauss-Newton from near a crossing.
        let a = Line::new(
            x - pose.v(3.0, 1.0, 0.5),
            x + pose.v(4.0, 1.0 + 1.0 / 3.0, 2.0 / 3.0),
        );
        let b = Line::new(x - pose.v(-1.0, 2.0, 1.0), x + pose.v(-2.0, 4.0, 2.0));
        let (p, t, sine) = curve_curve_near(
            &a,
            (0.0, 1.0),
            &b,
            (0.0, 1.0),
            x + pose.v(0.01, 0.0, 0.0),
            0.3,
            None,
        )
        .unwrap()
        .expect("crossing");
        assert!(p.distance(&x) <= 1e-9 && at(&b, t).distance(&x) <= 1e-9 && sine > 0.1);
    }
}

#[test]
fn three_planes_meet_at_their_point() {
    let pose = poses()[3];
    let x = pose.p(1.0, -2.0, 0.5);
    let a = AnalyticSurface::plane(x, pose.v(1.0, 0.2, 0.0)).unwrap();
    let b = AnalyticSurface::plane(x, pose.v(0.0, 1.0, 0.3)).unwrap();
    let c = AnalyticSurface::sphere(x + pose.v(0.0, 0.0, 2.0), 2.0).unwrap();
    let p = on_three([&a, &b, &c], x + pose.v(0.1, 0.1, 0.1)).expect("a point");
    assert!(p.distance(&x) <= 1e-9, "{:e}", p.distance(&x));
    let d = AnalyticSurface::plane(x + pose.v(1.0, 0.2, 0.0) * 0.5, pose.v(1.0, 0.2, 0.0)).unwrap();
    assert!(
        on_three([&a, &d, &c], x).is_none(),
        "parallel planes fix no point"
    );
}

// --------------------------------------------------------------- the pool

#[test]
fn the_pool_merges_within_tolerance_and_keeps_apart_beyond() {
    let pose = poses()[1];
    let x = pose.p(3.0, -1.0, 2.0);
    let e = unit(pose.v(0.3, 0.9, -0.2));
    let mut pool = VertexPool::new(L).unwrap();
    let a = pool.vertex(x).unwrap();
    assert_eq!(
        pool.vertex(x + e * (0.9 * L)).unwrap(),
        a,
        "within LINEAR: one vertex"
    );
    let b = pool.vertex(x + e * (1.5 * L)).unwrap();
    assert_ne!(b, a, "1.5 LINEAR from an exact vertex: a vertex of its own");
    // Across a cell wall: points either side of a multiple of CELL.
    let wall = Point3::new(1e-3 * 1234.0, 0.5, 0.5);
    let c = pool.vertex(wall - Vector3::new(0.4 * L, 0.0, 0.0)).unwrap();
    assert_eq!(
        pool.vertex(wall + Vector3::new(0.4 * L, 0.0, 0.0)).unwrap(),
        c,
        "across a cell wall"
    );
    // The nearest of two coinciding vertices.
    let mut pool = VertexPool::new(1e-3).unwrap();
    let p = pool.vertex_with(x, 1e-4).unwrap();
    let q = pool.vertex_with(x + e * 3e-4, 1e-4).unwrap();
    assert_ne!(p, q);
    assert_eq!(
        pool.vertex_with(x + e * 1.4e-4, 1e-4).unwrap(),
        p,
        "nearer to the first"
    );
    assert_eq!(
        pool.vertex_with(x + e * 1.6e-4, 1e-4).unwrap(),
        q,
        "nearer to the second"
    );
}

#[test]
fn a_tolerant_vertex_grows_to_hold_a_point_but_never_past_the_widest_input() {
    let x = Point3::new(10.0, -4.0, 2.5);
    let e = Vector3::new(0.6, 0.0, 0.8);
    // The widest input is 1e-4: a point 1.5e-4 away with tolerance 1e-4
    // coincides (1e-4 + 1e-4 − LINEAR), and would need 2.5e-4 to hold its
    // sphere: the cap stops it at 1e-4.
    let mut pool = VertexPool::new(1e-4).unwrap();
    let v = pool.vertex_with(x, 1e-4).unwrap();
    assert_eq!(pool.vertex_with(x + e * 1.5e-4, 1e-4).unwrap(), v);
    assert!(
        (pool.tolerance(v).unwrap() - 1e-4).abs() <= 1e-18,
        "{:e}",
        pool.tolerance(v).unwrap()
    );
    assert!(pool.widest() <= 1e-4 + 1e-18);
    // With a wider input on record the vertex grows to hold the sphere.
    let mut pool = VertexPool::new(1e-3).unwrap();
    let v = pool.vertex_with(x, 1e-4).unwrap();
    assert_eq!(pool.vertex_with(x + e * 1.5e-4, 1e-4).unwrap(), v);
    assert!(
        (pool.tolerance(v).unwrap() - 2.5e-4).abs() <= 1e-12,
        "{:e}",
        pool.tolerance(v).unwrap()
    );
    // An exact point near an exact vertex grows nothing.
    let w = pool.vertex(x + Vector3::new(5.0, 0.0, 0.0)).unwrap();
    assert_eq!(pool.vertex(x + Vector3::new(5.0, 0.0, 0.5 * L)).unwrap(), w);
    assert_eq!(pool.tolerance(w), Some(L));
    // A grown vertex now reaches a point an exact vertex would not.
    assert_eq!(pool.vertex(x + e * 2.4e-4).unwrap(), v);
}

#[test]
fn the_pool_is_deterministic_and_refuses_what_is_not_finite() {
    let pts: Vec<Point3> = (0..400)
        .map(|i| {
            let f = i as f64;
            Point3::new(
                (f * 0.37).sin() * 1e-3,
                (f * 0.91).cos() * 1e-3,
                ((f * 0.13).sin() * 1e-6).round() * 1e-7,
            )
        })
        .collect();
    let run = || {
        let mut pool = VertexPool::new(L).unwrap();
        pts.iter()
            .map(|&p| pool.vertex(p).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(run(), run());
    // Two vertices equally near a point: the earlier is taken.
    let mut pool = VertexPool::new(L).unwrap();
    let h = 2f64.powi(-24);
    let a = pool.vertex(Point3::new(-h, 0.0, 0.0)).unwrap();
    let b = pool.vertex(Point3::new(h, 0.0, 0.0)).unwrap();
    assert_ne!(a, b);
    assert_eq!(pool.vertex(Point3::new(0.0, 0.0, 0.0)).unwrap(), a);
    // Not finite: refused, typed.
    assert!(matches!(
        pool.vertex(Point3::new(f64::NAN, 0.0, 0.0)),
        Err(CsiError::NotFinite(_))
    ));
    assert!(matches!(
        pool.vertex_with(Point3::new(0.0, 0.0, 0.0), f64::INFINITY),
        Err(CsiError::NotFinite(_))
    ));
    assert!(matches!(
        pool.vertex_with(Point3::new(0.0, 0.0, 0.0), -1.0),
        Err(CsiError::NotFinite(_))
    ));
    // A huge finite tolerance scans the pool instead of its cells.
    let mut pool = VertexPool::new(L).unwrap();
    let a = pool.vertex(Point3::new(0.0, 0.0, 0.0)).unwrap();
    assert_eq!(
        pool.vertex_with(Point3::new(1e5, 0.0, 0.0), 1e300).unwrap(),
        a
    );
    let _ = (TOUCH, FRAC_PI_2, PI, TAU, C::range);
}

/// The point of a curve furthest along `u`, by a dense scan settled by
/// golden-section search on the kernel's points.
fn extreme(c: &dyn Curve, u: Vector3) -> (f64, Point3) {
    let (lo, hi) = whole(c);
    let n = 20_000;
    let mut k = 0;
    let mut best = f64::NEG_INFINITY;
    for i in 0..=n {
        let h = at(c, lo + (hi - lo) * i as f64 / n as f64).dot(&u);
        if h > best {
            best = h;
            k = i;
        }
    }
    let step = (hi - lo) / n as f64;
    let (mut a, mut b) = (
        (lo + step * k as f64 - step).max(lo),
        (lo + step * k as f64 + step).min(hi),
    );
    let g = 0.5 * (5f64.sqrt() - 1.0);
    for _ in 0..200 {
        let (x1, x2) = (b - g * (b - a), a + g * (b - a));
        if at(c, x1).dot(&u) >= at(c, x2).dot(&u) {
            b = x2;
        } else {
            a = x1;
        }
    }
    let t = 0.5 * (a + b);
    (t, at(c, t))
}

#[test]
fn the_sampled_search_finds_a_shaved_cap_and_the_touches_of_a_swept_branch() {
    for pose in poses() {
        let br = csi_cases::swept_branches(&pose).remove(0);
        let u = unit(pose.v(0.2, 0.9, 0.4));
        let (_, top) = extreme(br.as_ref(), u);
        let h = top.dot(&u);
        let plane = |depth: f64| {
            let o = top - u * depth;
            S::Plane { o, n: u }
        };
        // A cap 1e-4 deep: two crossings about 0.03 mm apart on a branch some
        // 15 mm long, far closer than its readings.
        let s = plane(1e-4);
        let m = meet(br.as_ref(), whole(br.as_ref()), &s);
        let hits = checked_hits(br.as_ref(), whole(br.as_ref()), &s, &m);
        assert_eq!(hits.len(), 2, "cap 1e-4: {m:?}");
        assert!(hits.iter().all(|x| x.2 == HitKind::Crossing));
        // Passes and dips about the top.
        for (depth, want) in [
            (-2.0 * L, 0usize),
            (-0.5 * L, 1),
            (0.5 * L, 1),
            (2.0 * L, 2),
        ] {
            let s = plane(depth);
            let m = meet(br.as_ref(), whole(br.as_ref()), &s);
            let hits = checked_hits(br.as_ref(), whole(br.as_ref()), &s, &m);
            assert_eq!(hits.len(), want, "depth {depth:e}: {m:?}");
            match want {
                1 => {
                    assert_eq!(hits[0].2, HitKind::Touch, "depth {depth:e}");
                    let along = (hits[0].1 - top) - u * (hits[0].1 - top).dot(&u);
                    assert!(
                        along.magnitude() <= 1e-4,
                        "touch {:e} from the top",
                        along.magnitude()
                    );
                }
                2 => assert!(hits.iter().all(|x| x.2 == HitKind::Crossing)),
                _ => {}
            }
        }
        let _ = h;
    }
}

#[test]
fn a_point_past_the_grid_s_reach_is_still_pooled_not_overflowed() {
    // Enough vertices that a lookup reads the grid's cells, not the pool.
    let mut pool = VertexPool::new(L).unwrap();
    for i in 0..40 {
        pool.vertex(Point3::new(i as f64, 0.5 * i as f64, -0.25 * i as f64))
            .unwrap();
    }
    // A coordinate whose cell index saturates an i64: the neighbouring cells
    // lie past it.
    for far in [1e17, -1e17, 9.3e15] {
        let p = Point3::new(far, 3.0, -far);
        let a = pool.vertex(p).unwrap();
        assert_eq!(
            pool.vertex(p).unwrap(),
            a,
            "the same far point twice is one vertex"
        );
        assert_eq!(pool.point(a), Some(p));
    }
}

/// A direction along which the curve's furthest point is interior and stands
/// clear of every other local top by more than `gap`, with that point.
fn clear_top(c: &dyn Curve, pose: &Pose, gap: f64) -> Option<(Vector3, Point3)> {
    let dirs = [
        [0.2, 0.9, 0.4],
        [0.0, 0.0, 1.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [-0.6, 0.3, 0.7],
        [0.5, -0.8, 0.3],
        [0.0, 0.0, -1.0],
        [-1.0, 0.2, 0.0],
    ];
    let (lo, hi) = whole(c);
    let n = 4000;
    for d in dirs {
        let u = unit(pose.va(d));
        let hs: Vec<f64> = (0..=n)
            .map(|i| at(c, lo + (hi - lo) * i as f64 / n as f64).dot(&u))
            .collect();
        let mut tops: Vec<(f64, usize)> = (1..n)
            .filter(|&i| hs[i] >= hs[i - 1] && hs[i] >= hs[i + 1])
            .map(|i| (hs[i], i))
            .collect();
        tops.sort_by(|a, b| b.0.total_cmp(&a.0));
        let Some(&(best, k)) = tops.first() else {
            continue;
        };
        let ends_low = hs[0] < best - gap && hs[n] < best - gap;
        let alone = tops.get(1).is_none_or(|t| t.0 < best - gap);
        if k > 20 && k < n - 20 && ends_low && alone {
            let (_, top) = extreme(c, u);
            return Some((u, top));
        }
    }
    None
}

#[test]
fn shaved_caps_of_every_depth_are_two_crossings_on_every_route() {
    let depths = [1e-3, 1e-4, 1e-5, 1e-6, 3.0 * L];
    for pose in poses() {
        let mut cs: Vec<(String, Box<dyn Curve>)> = curves(&pose)
            .into_iter()
            .filter(|c| {
                [
                    "cubic NURBS",
                    "rational quadratic NURBS",
                    "ellipse",
                    "arc from 0.7 rad",
                ]
                .contains(&c.name)
            })
            .map(|c| (c.name.to_string(), c.curve))
            .collect();
        for (i, b) in csi_cases::swept_branches(&pose).into_iter().enumerate() {
            cs.push((format!("swept branch {i}"), b));
        }
        assert_eq!(cs.len(), 6);
        for (name, c) in &cs {
            let (u, top) = clear_top(c.as_ref(), &pose, 3e-3)
                .unwrap_or_else(|| panic!("{name}: no clear interior top"));
            for depth in depths {
                let s = S::Plane {
                    o: top - u * depth,
                    n: u,
                };
                let m = meet(c.as_ref(), whole(c.as_ref()), &s);
                let hits = checked_hits(c.as_ref(), whole(c.as_ref()), &s, &m);
                assert_eq!(hits.len(), 2, "{name}: cap {depth:e} deep: {m:?}");
                assert!(
                    hits.iter().all(|h| h.2 == HitKind::Crossing),
                    "{name}: cap {depth:e} deep: {m:?}"
                );
            }
        }
    }
}

/// A clamped uniform NURBS of `degree` through `pts`, unit weights.
fn uniform_nurbs(
    degree: usize,
    pts: Vec<Point3>,
) -> geometry_engine::primitives::curve::NurbsCurve {
    let n = pts.len();
    let inner = n - degree - 1;
    let mut knots = vec![0.0; degree + 1];
    knots.extend((1..=inner).map(|i| i as f64 / (inner + 1) as f64));
    knots.extend(vec![1.0; degree + 1]);
    geometry_engine::primitives::curve::NurbsCurve::new(degree, pts, vec![1.0; n], knots).unwrap()
}

/// Points winding round a torus's tube near its surface, `n` of them.
fn round_the_tube(pose: &Pose, n: usize, turns: f64, wobbles: f64) -> Vec<Point3> {
    (0..n)
        .map(|i| {
            let f = i as f64 / n as f64;
            let (phi, psi) = (TAU * f, TAU * turns * f);
            let rad = 1.6 + 0.3 * (TAU * wobbles * f + 0.7).sin();
            let rho = 5.0 + rad * psi.cos();
            pose.p(rho * phi.cos(), rho * phi.sin(), rad * psi.sin())
        })
        .collect()
}

#[test]
fn every_work_cap_ends_in_a_typed_refusal_never_an_empty_answer() {
    let pose = poses()[1];
    let tor = S::torus(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 5.0, 1.6).build();
    // The pieces cap: a zigzag of 16 500 straight spans through a plane.
    let pln = S::plane(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0]).build();
    let zig: Vec<Point3> = (0..16_501)
        .map(|i| pose.p(i as f64 * 1e-3, 0.0, if i % 2 == 0 { 1.0 } else { -1.0 }))
        .collect();
    let c = uniform_nurbs(1, zig);
    assert!(
        matches!(
            curve_surface(&c, (0.0, 1.0), &pln),
            Err(CsiError::Budget {
                what: "polynomial pieces",
                ..
            })
        ),
        "16 500 pieces"
    );
    // The sample cap: a quintic of 5 600 spans round a torus's tube, whose
    // implicit form (degree 20) is past the piece solver's, so it is sampled,
    // 12 readings a span.
    let c = uniform_nurbs(5, round_the_tube(&pose, 5_605, 37.0, 11.0));
    assert!(
        matches!(
            curve_surface(&c, (0.0, 1.0), &tor),
            Err(CsiError::Budget {
                what: "distance samples",
                ..
            })
        ),
        "5 600 sampled spans"
    );
    // The same cap where only the first spans come near the torus and the
    // rest run far off: no reading interval opens for densification there,
    // so the cap must bite before the readings are taken, not while they are
    // refined.
    let mut pts = round_the_tube(&pose, 60, 4.0, 3.0);
    let last = *pts.last().unwrap();
    pts.extend((1..5_600).map(|i| last + pose.v(0.0, 0.0, 40.0 + i as f64 * 0.01)));
    let c = uniform_nurbs(5, pts);
    assert!(
        matches!(
            curve_surface(&c, (0.0, 1.0), &tor),
            Err(CsiError::Budget {
                what: "distance samples",
                ..
            })
        ),
        "5 600 sampled spans, most far off"
    );
    // The piece solver's degree bound is a route, not a refusal: a quintic
    // against a torus (degree 20 along it) is answered by the bounded sampler,
    // unproved, and every crossing the oracle sees is found; a cubic (degree
    // 12) is solved through its pieces, proved.
    let s = S::torus(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 5.0, 1.6);
    for (degree, proved) in [(5, false), (3, true)] {
        let c = uniform_nurbs(degree, round_the_tube(&pose, 40, 3.0, 2.0));
        let p = proved_curve_surface(&c, (0.0, 1.0), &tor).unwrap();
        assert_eq!(p.is_some(), proved, "degree {degree}");
        let m = meet(&c, (0.0, 1.0), &s);
        let got = checked_hits(&c, (0.0, 1.0), &s, &m);
        let seen = oracle(&c, (0.0, 1.0), &s, 20_000);
        assert!(seen.len() >= 4, "degree {degree}: the tube path crosses");
        assert_eq!(got.len(), seen.len(), "degree {degree}: {m:?}");
        for o in &seen {
            assert!(
                got.iter().any(|g| g.1.distance(&o.point) <= 1e-6),
                "degree {degree}"
            );
        }
    }
}

/// A parabola written as a curve of degree 9, dipping `deep` into a cylinder
/// of radius 50 and out again: both crossings, at `k²u² + (1 + 2k(R − d))u +
/// (R − d)² − R² = 0` with `u = x²`, are proved however shallow the dip.
#[test]
fn a_curve_of_degree_nine_is_proved_against_a_cylinder() {
    let (r, k, lo, long) = (50.0_f64, 0.01, -8.0, 17.0);
    let knots: Vec<f64> = (0..20).map(|i| f64::from(i / 10)).collect();
    for pose in poses() {
        let s = S::cyl(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], r);
        for deep in [1.0, 1e-2, 1e-5] {
            let pts: Vec<[f64; 3]> = (0..10)
                .map(|i| {
                    let i = f64::from(i);
                    let x = lo + long * i / 9.0;
                    let xx =
                        lo * lo + 2.0 * lo * long * i / 9.0 + long * long * i * (i - 1.0) / 72.0;
                    [x, r - deep + k * xx, 3.0 + 0.5 * x]
                })
                .collect();
            let c = nurbs(&pose, 9, &pts, &[1.0; 10], &knots);
            let met = proved_curve_surface(&c, (0.0, 1.0), &s.build()).unwrap();
            let Some(CurveSurfaceMeet::Meets { hits, along }) = met else {
                panic!("{deep} deep: {met:?}");
            };
            let b = 1.0 + 2.0 * k * (r - deep);
            let below = deep * (2.0 * r - deep);
            let u = 2.0 * below / (b + (b * b + 4.0 * k * k * below).sqrt());
            assert!(along.is_empty());
            assert_eq!(hits.len(), 2, "{deep} deep");
            for (h, x) in hits.iter().zip([-u.sqrt(), u.sqrt()]) {
                assert_eq!(h.kind, HitKind::Crossing);
                let want = pose.p(x, r - deep + k * u, 3.0 + 0.5 * x);
                // `LINEAR` off the cylinder is further along a shallow curve.
                let slope = 2.0 * (k + 0.5 / r) * u.sqrt();
                let off = h.point.distance(&want);
                assert!(off <= 1.2 * L / slope.min(1.0), "{deep} deep: {off}");
            }
        }
    }
}

#[test]
fn kernel_planes_are_unbounded_as_faces_carry_them() {
    // Evidence for the head to head: a box built by the kernel carries its
    // planar faces as unbounded planes, the window being the face's, not the
    // surface's.
    use geometry_engine::primitives::surface::SurfaceType;
    use geometry_engine::primitives::topology_builder::{BRepModel, TopologyBuilder};
    let mut model = BRepModel::new();
    TopologyBuilder::new(&mut model)
        .create_box_3d(2.0, 3.0, 4.0)
        .unwrap();
    let mut planes = 0;
    for f in model.faces.iter() {
        let s = model.surfaces.get(f.1.surface_id).unwrap();
        if s.surface_type() == SurfaceType::Plane {
            let ((u0, u1), _) = s.parameter_bounds();
            assert!(!u0.is_finite() && !u1.is_finite());
            planes += 1;
        }
    }
    assert_eq!(planes, 6);
}

#[test]
fn a_cap_in_the_last_reading_interval_of_a_range_is_found() {
    // The range ends 0.01 mm past a swept branch's top, so the cap (half
    // width about √(2 R d) ≈ 7e-3 mm at d = 1e-5) lies whole in the last
    // reading interval, nearer the end reading; that reading has no next
    // one, so no least of the readings stands beside the cap.
    for pose in poses() {
        let br = csi_cases::swept_branches(&pose).remove(0);
        let c = br.as_ref();
        let (u, top) = clear_top(c, &pose, 3e-3).expect("a clear top");
        let (t_top, _) = extreme(c, u);
        let (lo, hi) = whole(c);
        let dt = 1e-6 * (hi - lo);
        let speed = at(c, t_top + dt).distance(&at(c, t_top - dt)) / (2.0 * dt);
        let end = t_top + 0.01 / speed;
        assert!(end < hi);
        for depth in [1e-5, 1e-6] {
            let s = S::Plane {
                o: top - u * depth,
                n: u,
            };
            let m = meet(c, (lo, end), &s);
            let hits = checked_hits(c, (lo, end), &s, &m);
            assert_eq!(hits.len(), 2, "cap {depth:e} at the range's end: {m:?}");
            assert!(hits.iter().all(|h| h.2 == HitKind::Crossing));
        }
    }
}

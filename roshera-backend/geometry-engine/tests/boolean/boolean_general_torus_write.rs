// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Phase P3d5-T, step T1: torus results through the general boolean's writer,
//! measured before the pipeline makes any.
//!
//! Results are assembled by hand, as the pipeline's sewing stage hands them
//! to the writer, from a torus primitive (R = 6, r = 2), unrotated and turned:
//! - half the torus cut by a plane through its axis (kentron's `half_a_torus`
//!   oracle, AGPL-3.0-or-later, used here as a closed form only: volume
//!   π²Rr², half the whole torus's 2π²Rr²), the half that does not cross the
//!   kernel's seam meridian and the half that does, the latter written as one
//!   face and as two faces split along that meridian;
//! - the band of the torus between the planes z = ±h (two bands round the
//!   axis, each with a seam along a meridian arc, and two annuli).
//!
//! Each must certify (the seven flags) and be measured by the exact boundary
//! integral, LABELLED so, to 1e-9 of its closed form: a value served from the
//! mesh fails here. A band written WITHOUT a seam (its loops each winding
//! round the torus) has no closed lifted boundary: the exact integral must
//! refuse it, typed, and never return a number.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::probe;
use geometry_engine::operations::boolean_general::probe_write::{
    write, FaceSurface, PieceCurve, Sewn, SewnEdge, SewnFace,
};
use geometry_engine::operations::boolean_general::Where;
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::boundary_mass_properties::{
    integrate_solid_exact_boundary, BoundaryRefusal,
};
use geometry_engine::primitives::solid::{Exactness, MassPropMethod, MassPropertiesMethod};
use geometry_engine::primitives::surface::Torus;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::primitives::torus_primitive::{TorusParameters, TorusPrimitive};

const BIG: f64 = 6.0;
const SMALL: f64 = 2.0;

/// The torus primitive in `pose`, its one face, and its frame as the kernel
/// holds it.
struct Ring {
    face: u32,
    o: Point3,
    x: Vector3,
    y: Vector3,
    z: Vector3,
}

impl Ring {
    fn radial(&self, u: f64) -> Vector3 {
        self.x * u.cos() + self.y * u.sin()
    }

    /// The torus's point at `(u, v)`.
    fn at(&self, u: f64, v: f64) -> Point3 {
        self.o + self.radial(u) * (BIG + SMALL * v.cos()) + self.z * (SMALL * v.sin())
    }

    /// The meridian circle at `u`, run with `v` rising.
    fn meridian(&self, u: f64) -> PieceCurve {
        let e = self.radial(u);
        PieceCurve::Circle {
            centre: self.o + e * BIG,
            normal: e.cross(&self.z),
            radius: SMALL,
        }
    }

    /// The parallel at `v`, run with `u` rising.
    fn parallel(&self, v: f64) -> PieceCurve {
        PieceCurve::Circle {
            centre: self.o + self.z * (SMALL * v.sin()),
            normal: self.z,
            radius: BIG + SMALL * v.cos(),
        }
    }
}

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// The torus of radii `big` and `small` about `r`'s own centre and axis, put
/// under `r`'s face.
fn reshaped(m: &mut BRepModel, r: &Ring, big: f64, small: f64) -> Torus {
    let t = Torus::new(r.o, r.z, big, small).unwrap();
    let surface = m.surfaces.add(Box::new(t.clone()));
    m.faces.get_mut(r.face).unwrap().surface_id = surface;
    t
}

/// A dome: the disc of radius `big` at `z = small`, rounded down to the disc
/// of radius `big + small` at `z = 0` by the quarter `v ∈ [0, π/2]` of the
/// torus. The round never comes nearer the axis than `big`, whatever the
/// torus does beyond it.
fn dome(m: &mut BRepModel, t: &Torus, from: u32) -> u32 {
    let (big, small, z) = (t.major_radius, t.minor_radius, t.axis);
    let (x, y) = (t.ref_dir, z.cross(&t.ref_dir));
    let top = t.center + z * small;
    let mut plan = Plan::default();
    let a = plan.vertex(t.center + x * (big + small));
    let b = plan.vertex(top + x * big);
    let ring = |centre, radius| PieceCurve::Circle {
        centre,
        normal: z,
        radius,
    };
    let lo = plan.edge(a, a, ring(t.center, big + small));
    let hi = plan.edge(b, b, ring(top, big));
    let seam = plan.edge(
        a,
        b,
        PieceCurve::Circle {
            centre: t.center + x * big,
            normal: x.cross(&z),
            radius: small,
        },
    );
    let diagonal = std::f64::consts::FRAC_1_SQRT_2 * small;
    let inside = t.center + y * (big + diagonal) + z * diagonal;
    plan.faces.push(SewnFace {
        surface: FaceSurface::Copy {
            from,
            flipped: false,
        },
        loops: vec![vec![(lo, true), (seam, true), (hi, false), (seam, false)]],
        inside: Some(inside),
    });
    plan.plane_face(top, z, vec![vec![(hi, true)]]);
    plan.plane_face(t.center, -z, vec![vec![(lo, false)]]);
    write(m, &plan.sewn()).unwrap()
}

/// The poses: unrotated (as the suite places operands) and turned.
fn poses() -> Vec<(&'static str, Option<Matrix4>)> {
    vec![
        ("unrotated", None),
        (
            "turned",
            Some(
                Matrix4::from_translation(&Vector3::new(1.5, -2.0, 0.75))
                    * Matrix4::rotation_y(0.7)
                    * Matrix4::rotation_x(-0.4),
            ),
        ),
    ]
}

fn ring(m: &mut BRepModel, pose: Option<Matrix4>) -> Ring {
    let id = solid(
        TopologyBuilder::new(m)
            .create_torus_3d(Point3::ORIGIN, Vector3::Z, BIG, SMALL)
            .unwrap(),
    );
    if let Some(t) = pose {
        transform_solid(m, id, t, TransformOptions::default()).unwrap();
    }
    let s = m.solids.get(id).unwrap();
    let face = m.shells.get(s.outer_shell).unwrap().faces[0];
    let f = m.faces.get(face).unwrap();
    let t = m
        .surfaces
        .get(f.surface_id)
        .unwrap()
        .as_any()
        .downcast_ref::<Torus>()
        .unwrap()
        .clone();
    let z = t.axis.normalize().unwrap();
    let x = t.ref_dir.normalize().unwrap();
    Ring {
        face,
        o: t.center,
        x,
        y: z.cross(&x),
        z,
    }
}

/// A result being assembled: vertex copies, edge copies, faces.
#[derive(Default)]
struct Plan {
    points: Vec<Point3>,
    edges: Vec<SewnEdge>,
    faces: Vec<SewnFace>,
}

impl Plan {
    fn vertex(&mut self, p: Point3) -> usize {
        self.points.push(p);
        self.points.len() - 1
    }

    fn edge(&mut self, a: usize, b: usize, curve: PieceCurve) -> usize {
        self.edges.push(SewnEdge {
            a,
            b,
            curve,
            tol: 0.0,
        });
        self.edges.len() - 1
    }

    fn torus_face(&mut self, r: &Ring, loops: Vec<Vec<(usize, bool)>>, inside: Point3) {
        self.faces.push(SewnFace {
            surface: FaceSurface::Copy {
                from: r.face,
                flipped: false,
            },
            loops,
            inside: Some(inside),
        });
    }

    fn plane_face(&mut self, origin: Point3, normal: Vector3, loops: Vec<Vec<(usize, bool)>>) {
        self.faces.push(SewnFace {
            surface: FaceSurface::Plane { origin, normal },
            loops,
            inside: None,
        });
    }

    fn sewn(self) -> Sewn {
        let n = self.faces.len();
        Sewn {
            points: self.points,
            edges: self.edges,
            faces: self.faces,
            bodies: vec![(0..n).collect()],
            voids: Vec::new(),
        }
    }
}

/// The certificate's solidity flags, then the exact, labelled measure.
fn assert_exact_solid(name: &str, m: &mut BRepModel, id: u32, volume: f64, area: f64) {
    let c = m.certify_solid(id);
    let flags = [
        (c.brep_valid, "B-rep validation failed"),
        (c.watertight, "not watertight"),
        (c.manifold, "not manifold"),
        (c.oriented, "inconsistently oriented"),
        (c.shells_outward, "a shell faces inward"),
        (c.self_intersection_free, "self-intersecting"),
        (c.topology.consistent.is_sound(), "topology inconsistent"),
    ];
    let bad: Vec<&str> = flags.iter().filter(|f| !f.0).map(|f| f.1).collect();
    assert!(
        bad.is_empty(),
        "{name}: does not certify: {} (errors {:?})",
        bad.join(", "),
        c.errors
    );
    let exact = integrate_solid_exact_boundary(id, m, 1.0);
    assert!(
        exact.is_ok(),
        "{name}: the exact boundary integral refuses it: {:?}",
        exact.err()
    );
    let r = m
        .mass_properties_for(id)
        .unwrap_or_else(|| panic!("{name}: not measured"));
    assert!(
        matches!(r.method, MassPropertiesMethod::Analytical)
            && matches!(
                r.provenance.volume,
                Exactness::Approximate {
                    method: MassPropMethod::AnalyticQuadrature,
                    ..
                }
            ),
        "{name}: served {:?} labelled {:?}, not the exact boundary integral",
        r.method,
        r.provenance.volume
    );
    let rel = |got: f64, want: f64| (got - want).abs() / want;
    assert!(
        rel(r.volume, volume) <= 1e-9,
        "{name}: volume {} vs {volume} (rel {:.3e})",
        r.volume,
        rel(r.volume, volume)
    );
    assert!(
        rel(r.surface_area, area) <= 1e-9,
        "{name}: area {} vs {area} (rel {:.3e})",
        r.surface_area,
        rel(r.surface_area, area)
    );
}

/// The torus faces of solid `id`, each read back as a domain: `inside` must
/// lie in one of them and `outside` (a point of the torus off the result) in
/// none.
fn assert_read_back(name: &str, m: &BRepModel, id: u32, inside: Point3, outside: Point3) {
    let s = m.solids.get(id).unwrap();
    let faces = m.shells.get(s.outer_shell).unwrap().faces.clone();
    let mut held = 0;
    for f in faces {
        let sid = m.faces.get(f).unwrap().surface_id;
        if !m.surfaces.get(sid).unwrap().as_any().is::<Torus>() {
            continue;
        }
        let d = probe::face_domain(m, f)
            .unwrap_or_else(|e| panic!("{name}: face {f} reads back as no domain: {e:?}"));
        if matches!(d.locate(inside), Where::Inside(_)) {
            held += 1;
        }
        assert!(
            matches!(d.locate(outside), Where::Outside),
            "{name}: face {f} holds a point of the torus off the result"
        );
    }
    assert_eq!(held, 1, "{name}: its interior point lies in {held} faces");
}

/// The half `u ∈ [u1, u1 + π]` of the torus, cut along the meridians at
/// `u1` and `u1 + π`, with its two discs; `split` writes it as two faces
/// either side of the meridian at `u1 + π/2`.
fn half(m: &mut BRepModel, r: &Ring, u1: f64, split: bool) -> u32 {
    let u2 = u1 + PI;
    let mut plan = Plan::default();
    let (p1, p2) = (plan.vertex(r.at(u1, 0.0)), plan.vertex(r.at(u2, 0.0)));
    let m1 = plan.edge(p1, p1, r.meridian(u1));
    let m2 = plan.edge(p2, p2, r.meridian(u2));
    if split {
        let um = u1 + PI / 2.0;
        let pm = plan.vertex(r.at(um, 0.0));
        let mm = plan.edge(pm, pm, r.meridian(um));
        let s1 = plan.edge(p1, pm, r.parallel(0.0));
        let s2 = plan.edge(pm, p2, r.parallel(0.0));
        plan.torus_face(
            r,
            vec![vec![(s1, true), (mm, true), (s1, false), (m1, false)]],
            r.at(u1 + PI / 4.0, PI / 2.0),
        );
        plan.torus_face(
            r,
            vec![vec![(s2, true), (m2, true), (s2, false), (mm, false)]],
            r.at(u1 + 3.0 * PI / 4.0, PI / 2.0),
        );
    } else {
        let s = plan.edge(p1, p2, r.parallel(0.0));
        plan.torus_face(
            r,
            vec![vec![(s, true), (m2, true), (s, false), (m1, false)]],
            r.at(u1 + PI / 2.0, PI / 2.0),
        );
    }
    // The discs: each meridian run the other way, about the cut plane's
    // outward normal (away from the half's middle).
    let out = -r.radial(u1 + PI / 2.0);
    plan.plane_face(r.o + r.radial(u1) * BIG, out, vec![vec![(m1, true)]]);
    plan.plane_face(r.o + r.radial(u2) * BIG, out, vec![vec![(m2, false)]]);
    write(m, &plan.sewn()).unwrap()
}

fn half_volume() -> f64 {
    PI * PI * BIG * SMALL * SMALL
}

fn half_area() -> f64 {
    2.0 * PI * PI * BIG * SMALL + 2.0 * PI * SMALL * SMALL
}

#[test]
fn half_a_torus_clear_of_its_seam_certifies_and_measures_exactly() {
    for (pose, t) in poses() {
        let mut m = BRepModel::new();
        let r = ring(&mut m, t);
        let id = half(&mut m, &r, PI / 2.0, false);
        let name = format!("half a torus, u in [pi/2, 3pi/2], {pose}");
        assert_exact_solid(&name, &mut m, id, half_volume(), half_area());
        assert_read_back(&name, &m, id, r.at(PI, 1.0), r.at(0.0, 1.0));
    }
}

#[test]
fn half_a_torus_across_its_seam_certifies_and_measures_exactly() {
    for (pose, t) in poses() {
        for split in [false, true] {
            let mut m = BRepModel::new();
            let r = ring(&mut m, t);
            let id = half(&mut m, &r, -PI / 2.0, split);
            let name = format!("half a torus, u in [-pi/2, pi/2], split {split}, {pose}");
            assert_exact_solid(&name, &mut m, id, half_volume(), half_area());
            assert_read_back(&name, &m, id, r.at(0.3, 1.0), r.at(PI, 1.0));
        }
    }
}

/// The torus between the planes `z = ±h` of its own frame: the band round
/// its outside and the band round its hole, each with a seam along the
/// meridian arc at `u = 0`, and the two annuli. With `seamless` the bands are
/// written without their seams, each bounded by its two parallels alone.
fn slab(m: &mut BRepModel, r: &Ring, h: f64, seamless: bool) -> u32 {
    let v1 = (h / SMALL).asin();
    let mut plan = Plan::default();
    // Outer band v ∈ [−v1, v1], inner band v ∈ [π − v1, π + v1].
    let (q_lo, q_hi) = (plan.vertex(r.at(0.0, -v1)), plan.vertex(r.at(0.0, v1)));
    let (i_hi, i_lo) = (
        plan.vertex(r.at(0.0, PI - v1)),
        plan.vertex(r.at(0.0, PI + v1)),
    );
    let lo = plan.edge(q_lo, q_lo, r.parallel(-v1));
    let hi = plan.edge(q_hi, q_hi, r.parallel(v1));
    let inner_hi = plan.edge(i_hi, i_hi, r.parallel(PI - v1));
    let inner_lo = plan.edge(i_lo, i_lo, r.parallel(PI + v1));
    if seamless {
        plan.torus_face(r, vec![vec![(lo, true)], vec![(hi, false)]], r.at(PI, 0.0));
        plan.torus_face(
            r,
            vec![vec![(inner_hi, true)], vec![(inner_lo, false)]],
            r.at(PI, PI),
        );
    } else {
        let seam = plan.edge(q_lo, q_hi, r.meridian(0.0));
        let inner_seam = plan.edge(i_hi, i_lo, r.meridian(0.0));
        plan.torus_face(
            r,
            vec![vec![(lo, true), (seam, true), (hi, false), (seam, false)]],
            r.at(PI, 0.0),
        );
        plan.torus_face(
            r,
            vec![vec![
                (inner_hi, true),
                (inner_seam, true),
                (inner_lo, false),
                (inner_seam, false),
            ]],
            r.at(PI, PI),
        );
    }
    plan.plane_face(
        r.o + r.z * h,
        r.z,
        vec![vec![(hi, true)], vec![(inner_hi, false)]],
    );
    plan.plane_face(
        r.o - r.z * h,
        -r.z,
        vec![vec![(lo, false)], vec![(inner_lo, true)]],
    );
    write(m, &plan.sewn()).unwrap()
}

#[test]
fn a_band_of_a_torus_between_two_planes_certifies_and_measures_exactly() {
    let h = 0.5 * SMALL;
    let v1 = (h / SMALL).asin();
    let strip = 2.0 * (h * (SMALL * SMALL - h * h).sqrt() + SMALL * SMALL * v1);
    let volume = 2.0 * PI * BIG * strip;
    let area = 8.0 * PI * BIG * SMALL * v1 + 8.0 * PI * BIG * SMALL * v1.cos();
    for (pose, t) in poses() {
        let mut m = BRepModel::new();
        let r = ring(&mut m, t);
        let id = slab(&mut m, &r, h, false);
        let name = format!("the torus between z = ±h, {pose}");
        assert_exact_solid(&name, &mut m, id, volume, area);
        assert_read_back(&name, &m, id, r.at(2.0, 0.2), r.at(2.0, PI / 2.0));
    }
}

#[test]
fn a_band_without_a_seam_is_refused_by_the_exact_integral_not_measured() {
    for (pose, t) in poses() {
        let mut m = BRepModel::new();
        let r = ring(&mut m, t);
        let id = slab(&mut m, &r, 0.5 * SMALL, true);
        match integrate_solid_exact_boundary(id, &m, 1.0) {
            Err(BoundaryRefusal::TorusLoopWinds { .. }) => {}
            other => panic!(
                "a seamless band, {pose}: the exact integral must refuse it \
                 (TorusLoopWinds), got {other:?}"
            ),
        }
    }
}

/// A round whose radius equals its ring's radius (13 of the 81 CADGenBench
/// parts hold one) or exceeds it lies on a torus that meets its own axis, far
/// from the round itself. The measure is exact there as on any torus: it was
/// refused for the whole surface, so every cut of such a part was refused.
#[test]
fn a_round_on_a_torus_that_meets_its_axis_measures_exactly() {
    for (kind, big, small) in [
        ("ring", 8.0, 2.0),
        ("horn", 5.0, 5.0),
        ("spindle", 2.0, 5.0),
    ] {
        for (pose, at) in poses() {
            let mut m = BRepModel::new();
            let r = ring(&mut m, at);
            let t = reshaped(&mut m, &r, big, small);
            let id = dome(&mut m, &t, r.face);
            let volume = PI
                * (big * big * small
                    + 0.5 * PI * big * small * small
                    + 2.0 / 3.0 * small * small * small);
            let area = 2.0 * PI * (0.5 * PI * big * small + small * small)
                + PI * (big + small) * (big + small)
                + PI * big * big;
            assert_exact_solid(&format!("a {kind} dome, {pose}"), &mut m, id, volume, area);
        }
    }
}

/// A whole torus wider than its ring passes through itself, and its seam
/// across the tube runs through the axis: refused, never measured. The builder
/// refuses to make one; a file can still hold one, so it is made here past
/// that check.
#[test]
fn a_whole_torus_that_crosses_itself_is_not_measured() {
    assert!(TorusParameters::new(Point3::ORIGIN, Vector3::Z, SMALL, BIG).is_err());
    let mut m = BRepModel::new();
    let crossing = TorusParameters {
        center: Point3::ORIGIN,
        axis: Vector3::Z,
        major_radius: SMALL,
        minor_radius: BIG,
        major_angle_range: None,
        minor_angle_range: None,
    };
    let id = TorusPrimitive::create(&crossing, &mut m).expect("built past the check");
    let got = integrate_solid_exact_boundary(id, &m, 1.0);
    assert!(
        matches!(got, Err(BoundaryRefusal::SingularBoundary)),
        "a whole spindle torus: {got:?}"
    );
}

/// A spool: two discs joined by the part of the ring nearest its axis, which
/// the solid lies outside of, so the face looks against the ring's normal.
/// With no seam its two rims leave both parts of the tube open, and only the
/// recorded point says which one to draw.
#[test]
fn a_spool_is_drawn_with_the_near_side_of_its_ring() {
    for (pose_name, pose) in poses() {
        // Less and more of the tube than the far part.
        for v in [2.2_f64, 1.2] {
            let mut m = BRepModel::new();
            let r = ring(&mut m, pose);
            let mut plan = Plan::default();
            let (a, b) = (plan.vertex(r.at(0.0, -v)), plan.vertex(r.at(0.0, v)));
            let lo = plan.edge(a, a, r.parallel(-v));
            let hi = plan.edge(b, b, r.parallel(v));
            plan.faces.push(SewnFace {
                surface: FaceSurface::Copy {
                    from: r.face,
                    flipped: true,
                },
                loops: vec![vec![(lo, true)], vec![(hi, false)]],
                inside: Some(r.at(1.0, PI)),
            });
            let up = r.z * (SMALL * v.sin());
            plan.plane_face(r.o + up, r.z, vec![vec![(hi, true)]]);
            plan.plane_face(r.o - up, -r.z, vec![vec![(lo, false)]]);
            let id = write(&mut m, &plan.sewn()).unwrap();
            let name = format!("{pose_name}, to {v}");
            let c = m.certify_solid(id);
            assert!(
                c.watertight && c.manifold && c.oriented,
                "{name}: {:?}",
                c.errors
            );
            // π ∫ (R + r cos t)² d(r sin t), from −(π − v) to π − v about π.
            let steps = 4000;
            let h = 2.0 * (PI - v) / steps as f64;
            let want: f64 = (0..steps)
                .map(|k| {
                    let t = v + h * (k as f64 + 0.5);
                    -PI * (BIG + SMALL * t.cos()).powi(2) * SMALL * t.cos() * h
                })
                .sum();
            let got = m.calculate_solid_volume(id).unwrap();
            assert!(
                (got - want).abs() < 5e-3 * want,
                "{name}: volume {got}, want {want}"
            );
        }
    }
}

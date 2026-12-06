use super::*;

// =============================================
// Spherical circular-trim membership calibration
// =============================================

/// Lock the geometry of `spherical_circular_membership` in isolation: a
/// sphere (centre origin, r=2.5) cut by the plane z=2 (circle r=1.5). The
/// CAP face (outer = that circle) keeps the far cap z>2; the CENTRAL face
/// (inner-loop hole = that circle) keeps the near side z<2.
///
/// ★ The two faces traverse the shared rim in OPPOSITE senses. That is not
/// a detail of this fixture, it is what a closed 2-manifold requires of any
/// two faces adjacent along an edge, and since the predicate now derives
/// the kept half-space from the traversal (`D = N_s x T`) the fixture has
/// to satisfy it to mean anything. It previously did NOT — both loops were
/// built with `add_edge(eid, true)` — and the old sphere-centre rule could
/// not tell, because it never read the walk. So the fixture asserted a
/// topologically impossible pair and passed. Getting the same two answers
/// out of a now-valid pair is the actual calibration.
#[test]
fn spherical_circular_membership_calibration() {
    use crate::primitives::curve::{Circle, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation};
    use crate::primitives::face::{Face, FaceOrientation};
    use crate::primitives::r#loop::{Loop, LoopType};

    let mut m = BRepModel::new();
    let sid = m
        .surfaces
        .add(Box::new(Sphere::new(Point3::ORIGIN, 2.5).unwrap()));
    let circle = Circle::new(Point3::new(0.0, 0.0, 2.0), Vector3::Z, 1.5).unwrap();
    let cid = m.curves.add(Box::new(circle));
    let vid = m.vertices.add(1.5, 0.0, 2.0);
    let eid = m.edges.add(Edge::new(
        0,
        vid,
        vid,
        cid,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ));

    // Build BOTH faces (all mutations) before borrowing the model.
    let mut cap_loop = Loop::new(0, LoopType::Outer);
    cap_loop.add_edge(eid, true);
    let cap_loop_id = m.loops.add(cap_loop);
    let cap_fid = m
        .faces
        .add(Face::new(0, sid, cap_loop_id, FaceOrientation::Forward));

    let empty_loop_id = m.loops.add(Loop::new(0, LoopType::Outer));
    let mut inner = Loop::new(0, LoopType::Inner);
    // Opposite sense to `cap_loop` above — the co-edge opposition, see the
    // doc comment. `false` is what makes this face keep z<2.
    inner.add_edge(eid, false);
    let inner_id = m.loops.add(inner);
    let mut central = Face::new(0, sid, empty_loop_id, FaceOrientation::Forward);
    central.inner_loops.push(inner_id);
    let central_fid = m.faces.add(central);

    let tol = Tolerance::default();
    let surf = m.surfaces.get(sid).unwrap();
    let cap_face = m.faces.get(cap_fid).unwrap();
    let central_face = m.faces.get(central_fid).unwrap();

    let cap = |p: Point3| spherical_circular_membership(&m, cap_face, surf, &p, &tol);
    assert_eq!(
        cap(Point3::new(0.0, 0.0, 2.5)),
        Some(true),
        "north pole in cap"
    );
    assert_eq!(
        cap(Point3::new(0.0, 0.0, -2.5)),
        Some(false),
        "south pole not in cap"
    );
    assert_eq!(
        cap(Point3::new(2.5, 0.0, 0.0)),
        Some(false),
        "equator not in cap"
    );

    let cen = |p: Point3| spherical_circular_membership(&m, central_face, surf, &p, &tol);
    assert_eq!(
        cen(Point3::new(0.0, 0.0, 2.5)),
        Some(false),
        "north pole in hole"
    );
    assert_eq!(
        cen(Point3::new(0.0, 0.0, -2.5)),
        Some(true),
        "south pole in central"
    );
    assert_eq!(
        cen(Point3::new(2.5, 0.0, 0.0)),
        Some(true),
        "equator in central"
    );
}

/// EXACT PREDICATES Slice 4, census row #2/#3 family — REPURPOSED, and the
/// reason is the point of the test.
///
/// It used to search for a trim circle whose plane passes ALMOST exactly
/// through the sphere centre, such that the f64 sign of `(centre − c)·n`
/// disagrees with the exact sidedness, and then assert the predicate still
/// picked the exact-far cap. That guarded a real hazard: the cap-vs-hole
/// calibration read the CENTRE's side of the trim plane, a pure
/// cancellation on a near-great-circle cut, and getting it wrong flipped
/// which cap the whole face claimed.
///
/// ★ That quantity is no longer computed. The kept side is now derived from
/// the loop's own traversal (`D = N_s x T`), whose magnitude is `rho / r` —
/// a quantity that does not cancel, and does not involve the centre's
/// offset from the plane at all. So the hazard is closed **by construction
/// rather than by exact arithmetic**, and the old assertion is not merely
/// redundant, it is FALSE: the cap keeps whichever side its walk says,
/// which for a near-great-circle cut has no reason to be the exact-far one.
///
/// So the search is kept — it still produces a configuration where the old
/// reference was demonstrably a lie — and the assertion is replaced by the
/// property that now has to hold on exactly that configuration:
/// **the answer is decided by the walk sense and is independent of the
/// sphere centre's side.** Reversing the loop reverses the kept half-space;
/// nothing about the (lying) centre projection changes either answer.
/// Re-introducing any centre term breaks this, which is what makes it a
/// gate and not a restatement.
#[test]
fn spherical_membership_near_great_circle_exact_side() {
    use crate::primitives::curve::{Circle, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation};
    use crate::primitives::face::{Face, FaceOrientation};
    use crate::primitives::r#loop::{Loop, LoopType};
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};
    use std::cmp::Ordering as O;

    // Deterministic search: circle plane (c, n) with the sphere centre
    // s nearly in the circle's plane, such that — ON THE STORED DATA,
    // i.e. after the circle's own normal storage and `loop_circle`'s
    // re-normalization — the f64 `(s − c)·n` sign disagrees with the
    // exact sidedness.
    let float_sign = |x: f64| {
        if x > 0.0 {
            O::Greater
        } else if x < 0.0 {
            O::Less
        } else {
            O::Equal
        }
    };
    let mut rng = StdRng::seed_from_u64(0x5EA5_1DE5_0FC1_0B00);
    let mut found: Option<(Circle, Vector3, Point3, O)> = None;
    for _ in 0..200_000u32 {
        let c = Point3::new(
            rng.gen_range(-3.0..3.0),
            rng.gen_range(-3.0..3.0),
            rng.gen_range(-3.0..3.0),
        );
        let n_raw = Vector3::new(
            rng.gen_range(-1.0..1.0),
            rng.gen_range(-1.0..1.0),
            rng.gen_range(-1.0..1.0),
        );
        let Ok(n) = n_raw.normalize() else { continue };
        // In-plane basis (Gram-Schmidt, float — construction only).
        let helper = if n.x.abs() < 0.7 {
            Vector3::X
        } else {
            Vector3::Y
        };
        let Ok(e1) = (helper - n * helper.dot(&n)).normalize() else {
            continue;
        };
        let e2 = n.cross(&e1);
        // Sphere centre nearly in the circle's plane.
        let a: f64 = rng.gen_range(0.2..1.5);
        let b: f64 = rng.gen_range(0.2..1.5);
        let s = c + e1 * a + e2 * b;
        // Mirror the production data path exactly: Circle stores the
        // normal; `loop_circle` re-normalizes what `circle.normal()`
        // returns.
        let Ok(circle) = Circle::new(c, n, 1.0) else {
            continue;
        };
        let Ok(n_stored) = circle.normal().normalize() else {
            continue;
        };
        let o_float = (s - c).dot(&n_stored);
        let o_exact = crate::math::point_plane_sidedness(&n_stored, &c, &s);
        if o_exact != O::Equal && float_sign(o_float) != o_exact {
            found = Some((circle, n_stored, s, o_exact));
            break;
        }
    }
    let (circle, n_stored, s, o_exact) = found.expect(
        "adversarial search exhausted: no f64-sign lie found for the \
             near-great-circle centre projection — widen the search",
    );
    let c = circle.center();

    let radius = 2.5;
    let mut m = BRepModel::new();
    let sid = m
        .surfaces
        .add(Box::new(Sphere::new(s, radius).expect("sphere")));
    let cid = m.curves.add(Box::new(circle));
    let rim = c + Vector3::new(n_stored.y, -n_stored.x, 0.0) * 0.1; // any vertex; unused by the test
    let vid = m.vertices.add(rim.x, rim.y, rim.z);
    let eid = m.edges.add(Edge::new(
        0,
        vid,
        vid,
        cid,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ));
    // The SAME face geometry built twice, differing only in the walk sense
    // of its single rim edge — the one input the answer may depend on.
    let mut fwd_loop = Loop::new(0, LoopType::Outer);
    fwd_loop.add_edge(eid, true);
    let fwd_loop_id = m.loops.add(fwd_loop);
    let fwd_fid = m
        .faces
        .add(Face::new(0, sid, fwd_loop_id, FaceOrientation::Forward));

    let mut rev_loop = Loop::new(0, LoopType::Outer);
    rev_loop.add_edge(eid, false);
    let rev_loop_id = m.loops.add(rev_loop);
    let rev_fid = m
        .faces
        .add(Face::new(0, sid, rev_loop_id, FaceOrientation::Forward));

    let tol = Tolerance::default();
    let surf = m.surfaces.get(sid).expect("surface stored");
    let fwd_face = m.faces.get(fwd_fid).expect("face stored");
    let rev_face = m.faces.get(rev_fid).expect("face stored");

    // Two probes, one per side of the trim plane, both unambiguously off
    // it so the Regime-T boundary band cannot answer for us.
    let plus = s + n_stored * radius;
    let minus = s - n_stored * radius;
    for p in [plus, minus] {
        assert!(
            ((p - c).dot(&n_stored)).abs() > tol.distance() * 10.0,
            "probe must clear the on-plane band"
        );
    }

    let f_plus = spherical_circular_membership(&m, fwd_face, surf, &plus, &tol);
    let f_minus = spherical_circular_membership(&m, fwd_face, surf, &minus, &tol);
    let r_plus = spherical_circular_membership(&m, rev_face, surf, &plus, &tol);
    let r_minus = spherical_circular_membership(&m, rev_face, surf, &minus, &tol);

    // Decisive: each face keeps exactly one of the two sides.
    assert_eq!(
        (f_plus, f_minus),
        (Some(true), Some(false)),
        "a CCW-about-n rim must keep the +n cap on a near-great-circle cut \
             (c={c:?}, n={n_stored:?}, s={s:?}, exact centre side {o_exact:?} \
             — a side the answer must NOT depend on)"
    );
    assert_eq!(
        (r_plus, r_minus),
        (Some(false), Some(true)),
        "reversing the rim walk must reverse the kept cap, on the same \
             geometry — the kept side is the traversal's, not the centre's"
    );
}

// =============================================
// Ray-surface intersection tests
// =============================================

#[test]
fn test_ray_plane_intersection() {
    let plane = Plane::new(Point3::new(0.0, 0.0, 5.0), Vector3::Z, Vector3::X).unwrap();
    let tol = Tolerance::default();

    let origin = Point3::ORIGIN;
    let direction = Vector3::Z;
    let t = ray_surface_intersection(&origin, &direction, &plane, &tol)
        .unwrap()
        .unwrap();
    assert!((t - 5.0).abs() < 1e-10, "Expected t=5.0, got {t}");
}

#[test]
fn test_ray_plane_parallel_no_hit() {
    let plane = Plane::new(Point3::new(0.0, 0.0, 5.0), Vector3::Z, Vector3::X).unwrap();
    let tol = Tolerance::default();

    let origin = Point3::ORIGIN;
    let direction = Vector3::X;
    let result = ray_surface_intersection(&origin, &direction, &plane, &tol).unwrap();
    assert!(result.is_none(), "Parallel ray should not hit plane");
}

#[test]
fn test_ray_plane_behind_origin() {
    let plane = Plane::new(Point3::new(0.0, 0.0, -5.0), Vector3::Z, Vector3::X).unwrap();
    let tol = Tolerance::default();

    let origin = Point3::ORIGIN;
    let direction = Vector3::Z;
    let result = ray_surface_intersection(&origin, &direction, &plane, &tol).unwrap();
    assert!(
        result.is_none(),
        "Plane behind ray origin should not be hit"
    );
}

#[test]
fn test_ray_sphere_intersection() {
    let sphere = Sphere::new(Point3::new(0.0, 0.0, 10.0), 3.0).unwrap();
    let tol = Tolerance::default();

    let origin = Point3::ORIGIN;
    let direction = Vector3::Z;
    let t = ray_surface_intersection(&origin, &direction, &sphere, &tol)
        .unwrap()
        .unwrap();
    assert!((t - 7.0).abs() < 1e-10, "Expected t=7.0, got {t}");
}

#[test]
fn test_ray_sphere_miss() {
    let sphere = Sphere::new(Point3::new(10.0, 0.0, 0.0), 3.0).unwrap();
    let tol = Tolerance::default();

    let origin = Point3::ORIGIN;
    let direction = Vector3::Z;
    let result = ray_surface_intersection(&origin, &direction, &sphere, &tol).unwrap();
    assert!(result.is_none(), "Ray should miss sphere");
}

#[test]
fn test_ray_cylinder_intersection() {
    let cylinder = Cylinder::new(Point3::ORIGIN, Vector3::Z, 3.0).unwrap();
    let tol = Tolerance::default();

    // Ray from x=10 along -X should hit cylinder at x=3 (t=7)
    let origin = Point3::new(10.0, 0.0, 0.0);
    let direction = Vector3::new(-1.0, 0.0, 0.0);
    let t = ray_surface_intersection(&origin, &direction, &cylinder, &tol)
        .unwrap()
        .unwrap();
    assert!((t - 7.0).abs() < 1e-10, "Expected t=7.0, got {t}");
}

// =============================================
// Phase 3: Curved body boolean tests
// =============================================

#[test]
fn test_ray_cylinder_all_intersections_returns_two() {
    let cylinder = Cylinder::new(Point3::ORIGIN, Vector3::Z, 5.0).unwrap();
    let tol = Tolerance::default();

    // Ray through cylinder center along X should hit at x=-5 and x=+5
    let origin = Point3::new(-10.0, 0.0, 0.0);
    let direction = Vector3::X;
    let hits = ray_surface_all_intersections(&origin, &direction, &cylinder, &tol).unwrap();

    assert_eq!(
        hits.len(),
        2,
        "Ray through cylinder should hit twice, got {}",
        hits.len()
    );
    // First hit at x = -5 → t = 5
    assert!(
        (hits[0] - 5.0).abs() < 1e-6,
        "First hit expected at t=5, got {}",
        hits[0]
    );
    // Second hit at x = +5 → t = 15
    assert!(
        (hits[1] - 15.0).abs() < 1e-6,
        "Second hit expected at t=15, got {}",
        hits[1]
    );
}

#[test]
fn test_ray_sphere_all_intersections_returns_two() {
    let sphere = Sphere::new(Point3::new(0.0, 0.0, 10.0), 3.0).unwrap();
    let tol = Tolerance::default();

    let origin = Point3::ORIGIN;
    let direction = Vector3::Z;
    let hits = ray_surface_all_intersections(&origin, &direction, &sphere, &tol).unwrap();

    assert_eq!(
        hits.len(),
        2,
        "Ray through sphere should hit twice, got {}",
        hits.len()
    );
    // Enter at z = 7, exit at z = 13
    assert!(
        (hits[0] - 7.0).abs() < 1e-6,
        "First hit expected at t=7, got {}",
        hits[0]
    );
    assert!(
        (hits[1] - 13.0).abs() < 1e-6,
        "Second hit expected at t=13, got {}",
        hits[1]
    );
}

/// A ray through the middle of a torus pierces the tube FOUR times.
///
/// This is the same defect class the `Cone` arm documents at the
/// `SurfaceType::Cone` match arm: the general fallback
/// (`ray_surface_numerical`) returns at most ONE hit, so every extra
/// crossing is dropped and `ray_cast_classification`'s odd/even parity
/// flips. Torus is the surface fillets are built from, so a boolean
/// against any filleted solid inherits the misclassification.
#[test]
fn test_ray_torus_all_intersections_returns_four() {
    use crate::primitives::surface::Torus;

    // Tube spans radius 4..6 in the z=0 plane.
    let torus = Torus::new(Point3::ORIGIN, Vector3::Z, 5.0, 1.0).unwrap();
    let tol = Tolerance::default();

    // Along +X through the centre: crosses x = -6, -4, +4, +6.
    let origin = Point3::new(-10.0, 0.0, 0.0);
    let direction = Vector3::X;
    let hits = ray_surface_all_intersections(&origin, &direction, &torus, &tol).unwrap();

    assert_eq!(
        hits.len(),
        4,
        "Ray through torus centre should hit four times, got {}: {hits:?}",
        hits.len()
    );
    for (i, expected) in [4.0_f64, 6.0, 14.0, 16.0].iter().enumerate() {
        assert!(
            (hits[i] - expected).abs() < 1e-6,
            "Hit {i} expected at t={expected}, got {}",
            hits[i]
        );
    }
}

/// Parity guard: a ray starting in the torus's central hole (outside the
/// solid) crosses one side of the tube exactly twice, so the even count
/// must classify the start point as OUTSIDE. Returning a single hit here
/// is what flips the classification to Inside.
#[test]
fn test_ray_torus_from_hole_returns_two() {
    use crate::primitives::surface::Torus;

    let torus = Torus::new(Point3::ORIGIN, Vector3::Z, 5.0, 1.0).unwrap();
    let tol = Tolerance::default();

    let origin = Point3::ORIGIN;
    let direction = Vector3::X;
    let hits = ray_surface_all_intersections(&origin, &direction, &torus, &tol).unwrap();

    assert_eq!(
        hits.len(),
        2,
        "Ray from torus hole should hit twice (even ⇒ outside), got {}: {hits:?}",
        hits.len()
    );
    assert!(
        (hits[0] - 4.0).abs() < 1e-6,
        "Enter expected t=4, got {}",
        hits[0]
    );
    assert!(
        (hits[1] - 6.0).abs() < 1e-6,
        "Exit expected t=6, got {}",
        hits[1]
    );
}

#[test]
fn test_ray_cylinder_tangent_returns_one_or_zero() {
    let cylinder = Cylinder::new(Point3::ORIGIN, Vector3::Z, 5.0).unwrap();
    let tol = Tolerance::default();

    // Ray tangent to cylinder at y=5
    let origin = Point3::new(-10.0, 5.0, 0.0);
    let direction = Vector3::X;
    let hits = ray_surface_all_intersections(&origin, &direction, &cylinder, &tol).unwrap();

    // Tangent ray should yield 1 (degenerate double root) or 0 intersections
    assert!(
        hits.len() <= 1,
        "Tangent ray should hit at most once, got {}",
        hits.len()
    );
}

#[test]
fn test_ray_cylinder_miss() {
    let cylinder = Cylinder::new(Point3::ORIGIN, Vector3::Z, 5.0).unwrap();
    let tol = Tolerance::default();

    // Ray far from cylinder
    let origin = Point3::new(-10.0, 10.0, 0.0);
    let direction = Vector3::X;
    let hits = ray_surface_all_intersections(&origin, &direction, &cylinder, &tol).unwrap();

    assert!(hits.is_empty(), "Ray should miss cylinder");
}

#[test]
fn test_is_point_in_face_basic() {
    let mut model = BRepModel::new();

    // Create a plane surface
    let plane = Plane::new(Point3::ORIGIN, Vector3::Z, Vector3::X).unwrap();
    let surface_id = model.surfaces.add(Box::new(plane));

    // Create a simple face with no edges (untrimmed)
    let loop_data =
        crate::primitives::r#loop::Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
    let loop_id = model.loops.add(loop_data);

    let face = crate::primitives::face::Face::new(
        0,
        surface_id,
        loop_id,
        crate::primitives::face::FaceOrientation::Forward,
    );
    let face_id = model.faces.add(face);

    let tol = Tolerance::default();

    // Point on the plane should be inside (untrimmed face → always true)
    let result = is_point_in_face(&model, face_id, &Point3::new(0.5, 0.5, 0.0), &tol);
    assert!(result.is_ok());
}

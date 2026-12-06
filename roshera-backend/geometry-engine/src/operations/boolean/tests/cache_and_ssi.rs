use super::*;

/// No GWN cache entry outlives the boolean that made it: the model can be
/// freed and its address reused by another whose solids share ids.
///
/// Mutation: drop the `GwnCacheScope` guard from `boolean_operation` ->
/// the operands' meshes stay cached -> RED.
#[test]
fn a_boolean_leaves_no_gwn_cache_entries_behind() {
    let mut m = BRepModel::new();
    let a = match TopologyBuilder::new(&mut m).create_box_3d(10.0, 10.0, 10.0) {
        Ok(crate::primitives::topology_builder::GeometryId::Solid(s)) => s,
        other => unreachable!("box: {other:?}"),
    };
    let b = match TopologyBuilder::new(&mut m).create_cylinder_3d(
        Point3::new(0.0, 0.0, -10.0),
        Vector3::Z,
        2.0,
        20.0,
    ) {
        Ok(crate::primitives::topology_builder::GeometryId::Solid(s)) => s,
        other => unreachable!("cylinder: {other:?}"),
    };
    let r = boolean_operation(
        &mut m,
        a,
        b,
        BooleanOp::Difference,
        BooleanOptions::default(),
    );
    assert!(r.is_ok(), "{r:?}");
    let key = gwn_model_key(&m);
    let left = GWN_TRI_CACHE.with(|c| c.borrow().keys().filter(|(k, _)| *k == key).count());
    assert_eq!(left, 0, "cache entries survived the op");
}

/// The GWN operand cache serves a solid's triangles only to the model
/// they were built from: two models whose solids share an id (every
/// parallel copy of a part does) each get their own mesh, and opening an
/// op on one model leaves the other's entries alone.
///
/// Mutation: key the cache by SolidId alone -> the second model is
/// served the first model's (smaller) box -> RED.
#[test]
fn the_gwn_cache_never_serves_one_models_triangles_to_another() {
    let solid = |m: &mut BRepModel, size: f64| match TopologyBuilder::new(m)
        .create_box_3d(size, size, size)
    {
        Ok(crate::primitives::topology_builder::GeometryId::Solid(s)) => s,
        other => unreachable!("box: {other:?}"),
    };
    let mut small = BRepModel::new();
    let mut large = BRepModel::new();
    let a = solid(&mut small, 2.0);
    let b = solid(&mut large, 20.0);
    assert_eq!(a, b, "fixture: the two solids share an id");
    let extent = |t: &[[Point3; 3]]| {
        t.iter()
            .flat_map(|tri| tri.iter())
            .map(|p| p.x.abs())
            .fold(0.0_f64, f64::max)
    };
    let first = solid_gwn_triangles_cached(&small, a);
    let second = solid_gwn_triangles_cached(&large, b);
    assert!((extent(&first) - 1.0).abs() < 1e-9, "{}", extent(&first));
    assert!((extent(&second) - 10.0).abs() < 1e-9, "{}", extent(&second));
    clear_gwn_triangle_cache(&large);
    let again = solid_gwn_triangles_cached(&small, a);
    assert!(
        std::rc::Rc::ptr_eq(&first, &again),
        "small's entry survives"
    );
}

/// A plane TANGENT to a cylinder -- its distance from the axis equal to the
/// radius up to rounding -- meets it in one generator, which the chord
/// formula gives as two coincident lines (acos(1) = 0); the tangency
/// witness relies on exactly that. One ulp past the radius, acos(d / r)
/// was NaN and both chord lines were NaN.
#[test]
fn a_plane_tangent_to_a_cylinder_gives_its_generator_not_nan() {
    let cyl = Cylinder::new(Point3::ORIGIN, Vector3::Z, 2.0).expect("cylinder");
    for eps in [0.0, 1e-15, 1e-13] {
        let touch = Point3::new(2.0 * (1.0 + eps), 0.0, 0.0);
        let lines = create_cylinder_parallel_intersection_lines(&cyl, Vector3::X, touch)
            .expect("tangent plane intersects");
        assert_eq!(lines.len(), 2, "two (coincident) chord lines");
        for l in &lines {
            for t in [0.0, 0.5, 1.0] {
                let p = l.curve.evaluate(t).expect("evaluates").position;
                assert!(
                    p.x.is_finite() && p.y.is_finite() && p.z.is_finite(),
                    "eps {eps}: the tangent generator is {p:?}"
                );
                assert!(
                    (p.x - 2.0).abs() < 1e-9 && p.y.abs() < 1e-6,
                    "eps {eps}: off the generator at {p:?}"
                );
            }
        }
    }
}

/// Task 47 -- the tangency refusal must name the dimensions that ACTUALLY
/// failed, not a fixed five.
///
/// `ValidityCertificate::is_sound()` is a conjunction of NINE terms
/// (brep_valid, watertight, manifold, oriented, self_intersection_free,
/// construction_consistent, eyes_consistent, tessellation.clean,
/// mesh_quality.clean). A refusal that quotes only four of them plus the
/// Euler number -- which is NOT one of the conjuncts -- can print five
/// `true`s next to the word UNSOUND and then assert a cause ("cannot
/// represent as a manifold boundary") that its own evidence contradicts.
/// That is exactly the class of statement this kernel exists not to make.
///
/// The synthetic certificate here fails on ONE conjunct the old message
/// never quoted, so it is RED against a fixed-five formatter and green only
/// against one that reports the real failure set.
#[test]
fn tangency_refusal_names_only_the_conjuncts_that_failed() {
    let contacts = [TangentialContact {
        face_a: 2,
        face_b: 8,
        first: 17,
        second: 18,
        tolerance: 1e-6,
    }];
    let mut cert = crate::primitives::provenance::ValidityCertificate::fully_sound_for_test();
    cert.mesh_quality.clean = false;
    assert!(!cert.is_sound(), "fixture must be unsound to be refusable");

    let msg = tangential_contact_refusal(&contacts, &cert);

    assert!(
        msg.contains("mesh_quality.clean=false"),
        "the failing conjunct must be named: {msg}"
    );
    for sound_term in [
        "brep_valid=false",
        "watertight=false",
        "manifold=false",
        "oriented=false",
        "self_intersection_free=false",
    ] {
        assert!(
            !msg.contains(sound_term),
            "must not report {sound_term} on a certificate where it is true: {msg}"
        );
    }
    assert!(
        !msg.contains("manifold boundary"),
        "the manifold-boundary cause must not be asserted when manifold and watertight both hold: {msg}"
    );
    assert!(!msg.contains("  "), "doubled spaces in message: {msg}");
    assert!(msg.is_ascii(), "message must be ASCII: {msg}");
}

/// The other side of the same rule: when the manifold/watertight dimensions
/// ARE the ones that failed -- the Task 45 fixture's real certificate -- the
/// refusal names them, states the manifold-boundary cause it has earned, and
/// names EVERY witness pair rather than the first.
#[test]
fn tangency_refusal_states_the_cause_it_earned_and_names_every_witness() {
    let contacts = [
        TangentialContact {
            face_a: 2,
            face_b: 8,
            first: 17,
            second: 18,
            tolerance: 1e-6,
        },
        TangentialContact {
            face_a: 4,
            face_b: 8,
            first: 19,
            second: 20,
            tolerance: 1e-6,
        },
    ];
    let mut cert = crate::primitives::provenance::ValidityCertificate::fully_sound_for_test();
    cert.brep_valid = false;
    cert.watertight = false;
    cert.manifold = false;
    cert.oriented = false;

    let msg = tangential_contact_refusal(&contacts, &cert);

    assert!(msg.contains("TANGENTIALLY"), "{msg}");
    assert!(msg.contains("brep_valid=false"), "{msg}");
    assert!(msg.contains("manifold=false"), "{msg}");
    assert!(
        msg.contains("manifold boundary"),
        "the cause IS earned here and must be stated: {msg}"
    );
    assert!(
        !msg.contains("mesh_quality.clean=false"),
        "must not report a conjunct that holds: {msg}"
    );
    assert!(
        msg.contains("faces 2 and 8") && msg.contains("faces 4 and 8"),
        "both tangent loci must be named, not just the first: {msg}"
    );
    assert!(!msg.contains("  "), "doubled spaces in message: {msg}");
    assert!(msg.is_ascii(), "message must be ASCII: {msg}");
}
/// Task #55 — the boolean's general SSI marcher must reach a large feature.
///
/// The deleted duplicate marcher stepped a fixed `tolerance × 10` chord with
/// no curvature adaptation under a shared step budget, giving a total reach
/// of ~2 world units regardless of feature size: any intersection curve
/// longer than that was traced part-way and then discarded, so the boolean
/// silently reported "no intersection" on ordinary large features.
/// Delegating to the canonical marcher (geometry-aware step) restores reach.
///
/// A large curved NURBS patch (a ~100×100 bowl in z) crossed by a coaxial
/// cylinder of radius 30 meets in a closed loop of radius ≈ 30 (bbox
/// diagonal ≈ 84, circumference ≈ 188) — far beyond the old ~2-unit reach.
/// A `NURBS` surface forms no closed-form pair with `Cylinder`, so
/// `surface_surface_intersection` routes to `march_surface_intersection`,
/// the exact path the boolean uses in production. The open patch has
/// distinct parameter corners, so the general-position marcher seeds it
/// (a periodic surface such as a full torus collapses the seed prefilter —
/// a separate seeding limitation, deliberately avoided here).
#[test]
fn boolean_marcher_reaches_large_nurbs_cylinder_ring_55() {
    use crate::math::nurbs::NurbsSurface;
    use crate::primitives::surface::GeneralNurbsSurface;

    // 5×5 clamped bicubic control net over x,y ∈ [0,100], with a bowl in z
    // (z ranges ~[-10, +20]) so the patch is unambiguously non-planar.
    let deg = 3usize;
    let n = 5usize;
    let coord = |k: usize| 25.0 * k as f64; // 0, 25, 50, 75, 100
    let mut grid: Vec<Vec<Point3>> = Vec::with_capacity(n);
    for i in 0..n {
        let mut row = Vec::with_capacity(n);
        for j in 0..n {
            let x = coord(i);
            let y = coord(j);
            let z = 0.006 * ((x - 50.0).powi(2) + (y - 50.0).powi(2)) - 10.0;
            row.push(Point3::new(x, y, z));
        }
        grid.push(row);
    }
    let weights = vec![vec![1.0; n]; n];
    // Clamped knot vector for n=5, degree=3: one interior knot at 0.5.
    let knots = vec![0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0];
    let nurbs = NurbsSurface::new(grid, weights, knots.clone(), knots, deg, deg)
        .expect("valid clamped nurbs patch");
    let patch = GeneralNurbsSurface { nurbs };

    let cyl = Cylinder::new(Point3::new(50.0, 50.0, 0.0), Vector3::Z, 30.0).expect("cylinder");
    let tol = Tolerance::from_distance(1e-6);

    let curves = surface_surface_intersection(&patch, &cyl, &tol).expect("ssi");

    assert!(
        !curves.is_empty(),
        "large NURBS-patch × cylinder intersection was discarded — marcher \
             reach did not scale with feature size (curves={})",
        curves.len()
    );

    // The traced geometry must span the feature, not a ~2-unit stub. The
    // radius-30 loop has a bbox diagonal ≈ 84; the old reach was ~2, so any
    // extent past a few units proves the marcher covered the whole feature.
    let mut max_extent = 0.0_f64;
    for sic in &curves {
        let range = sic.curve.parameter_range();
        let (mut lo, mut hi) = (
            Point3::new(f64::MAX, f64::MAX, f64::MAX),
            Point3::new(f64::MIN, f64::MIN, f64::MIN),
        );
        for i in 0..=64 {
            let t = range.start + (range.end - range.start) * (i as f64 / 64.0);
            let p = sic.curve.point_at(t).expect("curve point");
            lo = Point3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
            hi = Point3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
        }
        max_extent = max_extent.max((hi - lo).magnitude());
    }
    assert!(
        max_extent > 20.0,
        "traced curve spans only {max_extent:.3} world units — a partial stub, \
             not the radius-30 loop (expected bbox diagonal ≈ 84)"
    );
}

/// Task #50 — work-budget instrumentation for the general SSI marcher.
///
/// The boolean face-face marcher used to (a) re-march the *same*
/// intersection branch once per grid seed that landed on it, because it had
/// no branch consumption, and (b) step by a fixed multiple of the distance
/// tolerance regardless of feature size. On a large feature the two compound:
/// each of ~20 seeds burns the whole step cap on the same doomed partial
/// trace, discards it, and starts over — ~10^8 surface evaluations, observed
/// live as a multi-minute boolean hang.
///
/// This wrapper counts surface evaluations and *aborts* once a budget is
/// exceeded, so the pathological case is observed as a bounded, fast failure
/// (an exceeded budget) instead of a hang. The assertion is on evaluation
/// count and traced structure — never on wall-clock.
mod ssi_work_budget {
    use crate::math::{MathError, MathResult, Matrix4, Point3, Tolerance};
    use crate::primitives::surface::{
        OffsetSurface, Surface, SurfaceIntersectionResult, SurfacePoint, SurfaceType,
    };
    use std::any::Any;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// A `Surface` decorator that tallies every evaluation and refuses to
    /// evaluate past `budget`, converting a runaway march into a prompt
    /// typed error.
    #[derive(Debug)]
    pub struct CountingSurface {
        inner: Box<dyn Surface>,
        pub evals: Arc<AtomicUsize>,
        budget: usize,
    }

    impl CountingSurface {
        pub fn new(inner: Box<dyn Surface>, evals: Arc<AtomicUsize>, budget: usize) -> Self {
            Self {
                inner,
                evals,
                budget,
            }
        }

        fn charge(&self) -> MathResult<()> {
            let n = self.evals.fetch_add(1, Ordering::Relaxed);
            if n >= self.budget {
                return Err(MathError::InvalidParameter(format!(
                    "ssi-work-budget: surface evaluation budget {} exceeded",
                    self.budget
                )));
            }
            Ok(())
        }
    }

    impl Surface for CountingSurface {
        fn surface_type(&self) -> SurfaceType {
            self.inner.surface_type()
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn clone_box(&self) -> Box<dyn Surface> {
            self.inner.clone_box()
        }
        fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
            self.charge()?;
            self.inner.evaluate_full(u, v)
        }
        fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
            self.inner.parameter_bounds()
        }
        fn is_closed_u(&self) -> bool {
            self.inner.is_closed_u()
        }
        fn is_closed_v(&self) -> bool {
            self.inner.is_closed_v()
        }
        fn transform(&self, matrix: &Matrix4) -> Box<dyn Surface> {
            self.inner.transform(matrix)
        }
        fn type_name(&self) -> &'static str {
            self.inner.type_name()
        }
        fn closest_point(&self, point: &Point3, tolerance: Tolerance) -> MathResult<(f64, f64)> {
            self.charge()?;
            self.inner.closest_point(point, tolerance)
        }
        fn offset(&self, distance: f64) -> Box<dyn Surface> {
            self.inner.offset(distance)
        }
        fn offset_exact(&self, distance: f64, tolerance: Tolerance) -> MathResult<OffsetSurface> {
            self.inner.offset_exact(distance, tolerance)
        }
        fn offset_variable(
            &self,
            distance_fn: Box<dyn Fn(f64, f64) -> f64 + Send + Sync>,
            tolerance: Tolerance,
        ) -> MathResult<Box<dyn Surface>> {
            self.inner.offset_variable(distance_fn, tolerance)
        }
        fn intersect(
            &self,
            other: &dyn Surface,
            tolerance: Tolerance,
        ) -> Vec<SurfaceIntersectionResult> {
            self.inner.intersect(other, tolerance)
        }
    }
}

/// Task #50 RED: marching a surface pair must cost O(step cap), not
/// O(seeds x step cap).
///
/// Fixture: a diameter-100 cylinder (radius 50, axis +Z, height 20 centred
/// on z = 0) against the plane z = 0 — the thin-wall / capped-tube pairing
/// that produced the observed hang. The intersection is a single circle of
/// radius 50, circumference ~314.
///
/// The seeder's 20x20 grid puts its middle `v` row exactly on z = 0, so 20
/// seeds land on that one circle. The marching step is a fixed
/// `tolerance * 10` ~ 1e-5, so covering 314 units would need ~3e7 steps:
/// the march cannot complete and is discarded as unreliable. That much is
/// by design. What is NOT by design is doing it twenty times over — every
/// seed re-runs the identical doomed march, which is ~1e8 surface
/// evaluations and the >120 s hang that was observed live.
///
/// The invariant this pins: the step budget is spent by the surface PAIR,
/// so an unmarchable pair costs one cap's worth of work no matter how many
/// seeds sit on it. Asserted on evaluation count, never on wall-clock.
#[test]
fn unmarchable_pair_costs_one_step_budget_not_one_per_seed() {
    use ssi_work_budget::CountingSurface;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // One exhausted 200 000-step budget costs ~1.2e6 surface evaluations
    // (~6 per step). The budget below admits that single march with room to
    // spare while being far below the ~2.4e6 a SECOND full march would
    // reach — so re-marching the same doomed branch trips it.
    const EVAL_BUDGET: usize = 2_000_000;

    let r = 50.0_f64;
    let evals = Arc::new(AtomicUsize::new(0));
    let cyl =
        Cylinder::new_finite(Point3::new(0.0, 0.0, -10.0), Vector3::Z, r, 20.0).expect("cylinder");
    let plane = Plane::new(Point3::ORIGIN, Vector3::Z, Vector3::X).expect("plane");
    let sa = CountingSurface::new(Box::new(cyl), Arc::clone(&evals), EVAL_BUDGET);
    let sb = CountingSurface::new(Box::new(plane), Arc::clone(&evals), EVAL_BUDGET);

    let tol = Tolerance::from_distance(1e-6);
    let result = march_surface_intersection(&sa, &sb, &tol);
    let used = evals.load(Ordering::Relaxed);

    eprintln!("unmarchable_pair: evaluations={used} ok={}", result.is_ok());

    assert!(
        result.is_ok(),
        "marching SSI blew the {EVAL_BUDGET}-evaluation budget ({used} used) on a single circle of radius {r:.1}: {:?}. The step budget is being spent once per seed instead of once per surface pair.",
        result.err()
    );
    assert!(
        used < EVAL_BUDGET,
        "marching SSI used {used} surface evaluations on one unmarchable pair (budget {EVAL_BUDGET}) — the doomed march is being repeated per seed"
    );
}

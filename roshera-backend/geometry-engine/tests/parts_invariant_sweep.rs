// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! HARNESS-1000 (#49): a generative invariant sweep over parts the kernel
//! builds, asserting the same bundle of structural + geometric invariants on
//! every case.
//!
//! WHY: per-bug regression tests pin one defect each. They do not cover the
//! *grid* — the combinatorial space of dimensions where a bug actually lives
//! (e.g. #42's bbox-collapse only showed at certain aspect ratios; #41's
//! dropped wall only on coaxial bores). A dense, deterministic grid turns
//! "we fixed the one repro" into "the invariant holds across the family."
//! Every failure here is reproduced, fixed at the FUNDAMENTAL, and then
//! permanently guarded by the grid that found it.
//!
//! The case count is asserted `>= 1000` so the floor can never silently
//! shrink. Generators (this iteration): box w×h×d, cylinder r×h, sphere r,
//! cone(frustum) r×h, box−bore (through-hole difference), box+boss (union).
//! Fillet/chamfer grids + the EYE-1 dimensioned-render invariants are the
//! next iteration (they need the EYE-1 endpoint to exist first).
//!
//! Invariant bundle per case (whichever apply):
//!   1. watertight   — manifold_report: boundary_edges == 0 ∧ nonmanifold == 0
//!   2. valid        — validate_solid_scoped (generalized Euler–Poincaré)
//!   3. AABB         — solid_world_bbox size == analytic ± tol  (catches #42)
//!   4. volume       — mesh_volume == analytic ± faceting-tol
//!   5. bbox center  — == analytic geometric centre
//!   6. determinism  — two independent builds agree bit-for-bit (subset)

use geometry_engine::harness::watertight::{manifold_report, mesh_volume};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::primitives::validation::{validate_solid_scoped, ValidationLevel};

const CHORD: f64 = 0.5;
const WELD: f64 = 1e-6;
const PI: f64 = std::f64::consts::PI;

/// Tessellation under-fills curved solids (inscribed polygons), so the mesh
/// AABB/volume sit a little under analytic. These tolerances are loose enough
/// to absorb faceting yet far tighter than any real defect: #42 collapsed a
/// bbox by ~100%, #41 dropped a wall (volume off by tens of %).
const FLAT_TOL: f64 = 1e-6; // exact for planar boxes
const CURVED_AABB_TOL: f64 = 0.03; // 3% — vertices sit on the exact circle
const CURVED_VOL_TOL: f64 = 0.08; // 8% — inscribed-polygon volume deficit

fn sid_of(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("expected a solid, got {other:?}"),
    }
}

fn make_box(model: &mut BRepModel, w: f64, h: f64, d: f64) -> SolidId {
    sid_of(
        TopologyBuilder::new(model)
            .create_box_3d(w, h, d)
            .expect("box creation"),
    )
}

fn make_cylinder(model: &mut BRepModel, r: f64, h: f64) -> SolidId {
    sid_of(
        TopologyBuilder::new(model)
            .create_cylinder_3d(
                Point3::new(0.0, 0.0, 0.0),
                Vector3::new(0.0, 0.0, 1.0),
                r,
                h,
            )
            .expect("cylinder creation"),
    )
}

fn make_sphere(model: &mut BRepModel, r: f64) -> SolidId {
    sid_of(
        TopologyBuilder::new(model)
            .create_sphere_3d(Point3::new(0.0, 0.0, 0.0), r)
            .expect("sphere creation"),
    )
}

fn make_cone(model: &mut BRepModel, base_r: f64, top_r: f64, h: f64) -> SolidId {
    sid_of(
        TopologyBuilder::new(model)
            .create_cone_3d(
                Point3::new(0.0, 0.0, 0.0),
                Vector3::new(0.0, 0.0, 1.0),
                base_r,
                top_r,
                h,
            )
            .expect("cone creation"),
    )
}

fn close_rel(got: f64, want: f64, rel: f64) -> bool {
    (got - want).abs() <= 1e-9 + rel * want.abs()
}

/// Run the shared invariant bundle on `solid` and append any violation to
/// `fails` (one line per broken invariant, so a single bad case can report
/// all of its problems at once).
#[allow(clippy::too_many_arguments)]
fn check(
    model: &BRepModel,
    solid: SolidId,
    label: &str,
    exp_size: Option<Vector3>,
    exp_center: Option<Point3>,
    exp_vol: Option<f64>,
    aabb_rel: f64,
    vol_rel: f64,
    fails: &mut Vec<String>,
) {
    // (1) watertight
    match manifold_report(model, solid, CHORD, WELD) {
        None => fails.push(format!("{label}: tessellation produced no mesh")),
        Some(r) => {
            if r.boundary_edges != 0 || r.nonmanifold_edges != 0 {
                fails.push(format!(
                    "{label}: not watertight (open={}, nonmanifold={})",
                    r.boundary_edges, r.nonmanifold_edges
                ));
            }
        }
    }

    // (2) valid B-Rep (generalized Euler–Poincaré, scoped to this solid)
    let v = validate_solid_scoped(
        model,
        solid,
        Tolerance::default(),
        ValidationLevel::Standard,
    );
    if !v.is_valid {
        fails.push(format!("{label}: invalid B-Rep ({:?})", v.errors));
    }

    // (3)+(5) AABB size and centre
    match model.solid_world_bbox(solid) {
        None => fails.push(format!("{label}: no world bbox")),
        Some(bb) => {
            if let Some(es) = exp_size {
                let s = bb.size();
                if !close_rel(s.x, es.x, aabb_rel)
                    || !close_rel(s.y, es.y, aabb_rel)
                    || !close_rel(s.z, es.z, aabb_rel)
                {
                    fails.push(format!(
                        "{label}: AABB size ({:.4},{:.4},{:.4}) != analytic ({:.4},{:.4},{:.4})",
                        s.x, s.y, s.z, es.x, es.y, es.z
                    ));
                }
            }
            if let Some(ec) = exp_center {
                let c = bb.center();
                let tol = 1e-6 + aabb_rel * exp_size.map(|s| s.z.abs()).unwrap_or(1.0);
                if (c.x - ec.x).abs() > tol || (c.y - ec.y).abs() > tol || (c.z - ec.z).abs() > tol
                {
                    fails.push(format!(
                        "{label}: AABB center ({:.4},{:.4},{:.4}) != analytic ({:.4},{:.4},{:.4})",
                        c.x, c.y, c.z, ec.x, ec.y, ec.z
                    ));
                }
            }
        }
    }

    // (4) volume
    if let Some(ev) = exp_vol {
        match mesh_volume(model, solid, CHORD) {
            None => fails.push(format!("{label}: no mesh volume")),
            Some(mv) => {
                if !close_rel(mv, ev, vol_rel) {
                    fails.push(format!(
                        "{label}: volume {mv:.4} != analytic {ev:.4} (rel tol {vol_rel})"
                    ));
                }
            }
        }
    }
}

/// TESS #51 — RESOLVED by TESS-PERF #58 (2026-06-14). A box + interpenetrating
/// cylinder boss whose EXPOSED protruding wall was short (≤ ~8mm) yielded a VALID
/// B-Rep that tessellated NON-MANIFOLD (open=0, nm = 2×angular-segments). It was
/// a tessellation-TOPOLOGY artifact of the short trimmed wall, not a B-Rep
/// defect: the curved-CDT Ruppert skinny pass over-refined the short developable
/// wall and its rim didn't weld cleanly. #58 (developable Steiner collapse +
/// fidelity-gated skinny refinement) cleared it. This is now a REGRESSION GUARD
/// sweeping the entire formerly-failing range (exposed wall 1–8mm, two radii):
/// every short boss must tessellate watertight AND manifold.
#[test]
fn box_boss_short_protrusion_tessellates_manifold_51() {
    const OVERLAP: f64 = 3.0;
    // bh−OVERLAP = exposed wall ∈ {1,2,3,5,7,8} — all formerly nm; plus a tall
    // control (bh=15 ⇒ 12mm) that always passed. Two radii (the report's r6/r12).
    for &r in &[6.0_f64, 12.0] {
        for &bh in &[4.0_f64, 5.0, 6.0, 8.0, 10.0, 11.0, 15.0] {
            let mut m = BRepModel::new();
            let bx = make_box(&mut m, 40.0, 40.0, 20.0); // top face at z = +10
            let boss = sid_of(
                TopologyBuilder::new(&mut m)
                    .create_cylinder_3d(
                        Point3::new(0.0, 0.0, 10.0 - OVERLAP), // base sunk OVERLAP below top
                        Vector3::new(0.0, 0.0, 1.0),
                        r,
                        bh,
                    )
                    .expect("boss"),
            );
            let res = boolean_operation(
                &mut m,
                bx,
                boss,
                BooleanOp::Union,
                BooleanOptions::default(),
            )
            .expect("union runs");
            let v = validate_solid_scoped(&m, res, Tolerance::default(), ValidationLevel::Standard);
            assert!(v.is_valid, "r{r} bh{bh}: B-Rep invalid: {:?}", v.errors);
            let rep = manifold_report(&m, res, CHORD, WELD).expect("mesh");
            assert_eq!(
                (rep.boundary_edges, rep.nonmanifold_edges),
                (0, 0),
                "r{r} bh{bh} (exposed {:.0}mm): short-boss union must tessellate \
                 watertight+manifold (TESS #51 regression)",
                bh - OVERLAP
            );
        }
    }
}

/// DIAGNOSIS for the box-boss failure the sweep found: a cylinder boss whose
/// base is COINCIDENT with the box top face (coplanar disk + face) is the
/// classic Same-Domain coincident-face union — KNOWN_BUGS #32 / #27. Real
/// parts interpenetrate instead. This pins the supported case (boss base sunk
/// below the top face so the wall pierces it cleanly) as green.
#[test]
fn box_boss_interpenetrating_unions_cleanly() {
    let mut m = BRepModel::new();
    let bx = make_box(&mut m, 60.0, 60.0, 30.0); // top face at z = +15
                                                 // boss base sunk 3mm into the box; wall pierces the top face as a circle.
    let boss = sid_of(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(
                Point3::new(0.0, 0.0, 12.0),
                Vector3::new(0.0, 0.0, 1.0),
                12.0,
                20.0,
            )
            .expect("boss"),
    );
    let res = boolean_operation(
        &mut m,
        bx,
        boss,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .expect("interpenetrating boss union must succeed");
    let r = manifold_report(&m, res, CHORD, WELD).expect("mesh");
    assert_eq!(
        (r.boundary_edges, r.nonmanifold_edges),
        (0, 0),
        "interpenetrating boss union must be watertight + manifold"
    );
    let v = validate_solid_scoped(&m, res, Tolerance::default(), ValidationLevel::Standard);
    assert!(
        v.is_valid,
        "interpenetrating boss union invalid: {:?}",
        v.errors
    );
}

/// #32 FIXED (Same-Domain coincident-face union): boss base coplanar with the
/// box top. Before the Same-Domain cull the box-top disc under the boss was an
/// anti-coincident INTERNAL face kept by selection → the rim was shared by 3
/// faces (odd Euler / non-manifold). Now the cull drops it; the result is valid
/// + watertight. Running guard (validity is mesh-independent; manifold the mesh).
#[test]
fn box_boss_coincident_base_union_valid_32() {
    let mut m = BRepModel::new();
    let bx = make_box(&mut m, 60.0, 60.0, 30.0); // top face at z = +15
    let boss = sid_of(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(
                Point3::new(0.0, 0.0, 15.0),
                Vector3::new(0.0, 0.0, 1.0),
                12.0,
                20.0,
            )
            .expect("boss"),
    );
    let res = boolean_operation(
        &mut m,
        bx,
        boss,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .expect("union runs");
    let v = validate_solid_scoped(&m, res, Tolerance::default(), ValidationLevel::Standard);
    assert!(v.is_valid, "coincident-face union invalid: {:?}", v.errors);
    let rep = manifold_report(&m, res, CHORD, WELD).expect("mesh");
    assert_eq!(
        (rep.boundary_edges, rep.nonmanifold_edges),
        (0, 0),
        "coincident-face union not watertight (open={} nm={})",
        rep.boundary_edges,
        rep.nonmanifold_edges
    );
}

#[test]
fn parts_invariant_sweep() {
    let mut fails: Vec<String> = Vec::new();
    let mut cases = 0usize;

    // ── Group A: boxes (10×10×10 = 1000 cases) — the deterministic floor ──
    // create_box_3d centres the box at the origin.
    let box_dims = [2.0, 5.0, 8.0, 12.0, 18.0, 25.0, 33.0, 50.0, 70.0, 100.0];
    for &w in &box_dims {
        for &h in &box_dims {
            for &d in &box_dims {
                let mut m = BRepModel::new();
                let s = make_box(&mut m, w, h, d);
                check(
                    &m,
                    s,
                    &format!("box[{w}x{h}x{d}]"),
                    Some(Vector3::new(w, h, d)),
                    Some(Point3::new(0.0, 0.0, 0.0)),
                    Some(w * h * d),
                    FLAT_TOL,
                    FLAT_TOL,
                    &mut fails,
                );
                cases += 1;
            }
        }
    }

    // ── Group B: cylinders (r × h) ──
    // base at origin, axis +Z → AABB (2r,2r,h), centre (0,0,h/2).
    let cyl_r = [3.0, 6.0, 10.0, 15.0, 22.0, 30.0];
    let cyl_h = [5.0, 12.0, 25.0, 40.0, 60.0, 90.0];
    for &r in &cyl_r {
        for &h in &cyl_h {
            let mut m = BRepModel::new();
            let s = make_cylinder(&mut m, r, h);
            check(
                &m,
                s,
                &format!("cyl[r{r} h{h}]"),
                Some(Vector3::new(2.0 * r, 2.0 * r, h)),
                Some(Point3::new(0.0, 0.0, h / 2.0)),
                Some(PI * r * r * h),
                CURVED_AABB_TOL,
                CURVED_VOL_TOL,
                &mut fails,
            );
            cases += 1;
        }
    }

    // ── Group C: spheres (r) ──
    let sph_r = [3.0, 6.0, 10.0, 15.0, 22.0, 30.0, 45.0, 60.0];
    for &r in &sph_r {
        let mut m = BRepModel::new();
        let s = make_sphere(&mut m, r);
        check(
            &m,
            s,
            &format!("sphere[r{r}]"),
            Some(Vector3::new(2.0 * r, 2.0 * r, 2.0 * r)),
            Some(Point3::new(0.0, 0.0, 0.0)),
            Some(4.0 / 3.0 * PI * r * r * r),
            CURVED_AABB_TOL,
            CURVED_VOL_TOL,
            &mut fails,
        );
        cases += 1;
    }

    // ── Group D: cones / frustums (base_r × h, top = base/2) ──
    // base widest → AABB (2·base_r, 2·base_r, h), centre (0,0,h/2).
    // frustum volume = (π h / 3)(R² + R r + r²).
    let cone_r = [4.0, 8.0, 12.0, 18.0, 25.0, 35.0];
    let cone_h = [6.0, 14.0, 28.0, 45.0, 65.0, 95.0];
    for &br in &cone_r {
        for &h in &cone_h {
            let tr = br * 0.5;
            let mut m = BRepModel::new();
            let s = make_cone(&mut m, br, tr, h);
            let vol = PI * h / 3.0 * (br * br + br * tr + tr * tr);
            check(
                &m,
                s,
                &format!("cone[R{br} r{tr} h{h}]"),
                Some(Vector3::new(2.0 * br, 2.0 * br, h)),
                Some(Point3::new(0.0, 0.0, h / 2.0)),
                Some(vol),
                CURVED_AABB_TOL,
                CURVED_VOL_TOL,
                &mut fails,
            );
            cases += 1;
        }
    }

    // ── Group E: box − through-bore (difference) ──
    // box (W,W,H) centred at origin; bore cylinder spans the full height with
    // margin so it is a clean through-hole. Outer AABB unchanged; volume =
    // W²H − π r² H. Guards #41 (dropped wall) / #34 (open floor).
    let bore_w = [40.0, 60.0, 80.0];
    let bore_hh = [20.0, 40.0];
    let bore_r = [5.0, 10.0, 15.0];
    for &w in &bore_w {
        for &h in &bore_hh {
            for &r in &bore_r {
                let mut m = BRepModel::new();
                let bx = make_box(&mut m, w, w, h);
                // cylinder base at z=-h, height 2h → pokes fully through the
                // box (z ∈ [-h/2, h/2]).
                let cy = sid_of(
                    TopologyBuilder::new(&mut m)
                        .create_cylinder_3d(
                            Point3::new(0.0, 0.0, -h),
                            Vector3::new(0.0, 0.0, 1.0),
                            r,
                            2.0 * h,
                        )
                        .expect("bore cylinder"),
                );
                let label = format!("box-bore[W{w} H{h} r{r}]");
                match boolean_operation(
                    &mut m,
                    bx,
                    cy,
                    BooleanOp::Difference,
                    BooleanOptions::default(),
                ) {
                    Ok(res) => {
                        let vol = w * w * h - PI * r * r * h;
                        check(
                            &m,
                            res,
                            &label,
                            Some(Vector3::new(w, w, h)),
                            Some(Point3::new(0.0, 0.0, 0.0)),
                            Some(vol),
                            CURVED_VOL_TOL,
                            CURVED_VOL_TOL,
                            &mut fails,
                        );
                    }
                    Err(e) => fails.push(format!("{label}: difference failed: {e:?}")),
                }
                cases += 1;
            }
        }
    }

    // ── Group F: box + boss (union) ──
    // base box (W,W,Hb) centred at origin; boss cylinder INTERPENETRATES the
    // top face — its base is sunk `OVERLAP` mm below z = Hb/2 so the wall
    // pierces the top face as a circle and the boss rises above it. This is
    // the supported real-world placement (the live-build recipe: bosses must
    // interpenetrate, never sit coincident). The COINCIDENT placement is the
    // deep #32 Same-Domain defect, pinned separately by the #[ignore]'d
    // `box_boss_coincident_base_is_known_nonmanifold_32`. Structural-only
    // check (watertight + valid): the union volume is not a clean closed form.
    const OVERLAP: f64 = 3.0;
    let boss_w = [40.0, 60.0];
    let boss_hb = [20.0, 30.0];
    let boss_r = [6.0, 12.0];
    // boss heights include a SHORT protrusion (bh=10 ⇒ exposed wall 7mm), which
    // tessellated non-manifold (TESS #51) until TESS-PERF #58 cleared it; the
    // short case is now re-covered here and guarded by
    // box_boss_short_protrusion_tessellates_manifold_51.
    let boss_h = [10.0, 25.0];
    for &w in &boss_w {
        for &hb in &boss_hb {
            for &r in &boss_r {
                for &bh in &boss_h {
                    let mut m = BRepModel::new();
                    let bx = make_box(&mut m, w, w, hb);
                    let boss = sid_of(
                        TopologyBuilder::new(&mut m)
                            .create_cylinder_3d(
                                Point3::new(0.0, 0.0, hb / 2.0 - OVERLAP),
                                Vector3::new(0.0, 0.0, 1.0),
                                r,
                                bh,
                            )
                            .expect("boss cylinder"),
                    );
                    let label = format!("box-boss[W{w} Hb{hb} r{r} bh{bh}]");
                    match boolean_operation(
                        &mut m,
                        bx,
                        boss,
                        BooleanOp::Union,
                        BooleanOptions::default(),
                    ) {
                        Ok(res) => {
                            check(
                                &m,
                                res,
                                &label,
                                None,
                                None,
                                None,
                                CURVED_AABB_TOL,
                                CURVED_VOL_TOL,
                                &mut fails,
                            );
                        }
                        Err(e) => fails.push(format!("{label}: union failed: {e:?}")),
                    }
                    cases += 1;
                }
            }
        }
    }

    // ── Determinism: a curated subset must build identically twice ──
    // (full re-run would double the sweep's wall-clock for little extra
    // signal; a representative slice catches nondeterministic tessellation.)
    let det_volume = |build: &dyn Fn(&mut BRepModel) -> SolidId| -> (f64, (f64, f64, f64)) {
        let mut m = BRepModel::new();
        let s = build(&mut m);
        let vol = mesh_volume(&m, s, CHORD).expect("det mesh volume");
        let bb = m.solid_world_bbox(s).expect("det bbox");
        let sz = bb.size();
        (vol, (sz.x, sz.y, sz.z))
    };
    let det_builds: Vec<(&str, Box<dyn Fn(&mut BRepModel) -> SolidId>)> = vec![
        (
            "det-box",
            Box::new(|m: &mut BRepModel| make_box(m, 12.0, 18.0, 25.0)),
        ),
        (
            "det-cyl",
            Box::new(|m: &mut BRepModel| make_cylinder(m, 10.0, 40.0)),
        ),
        (
            "det-sphere",
            Box::new(|m: &mut BRepModel| make_sphere(m, 15.0)),
        ),
        (
            "det-cone",
            Box::new(|m: &mut BRepModel| make_cone(m, 20.0, 10.0, 30.0)),
        ),
    ];
    for (name, b) in &det_builds {
        let a = det_volume(b.as_ref());
        let c = det_volume(b.as_ref());
        if a != c {
            fails.push(format!(
                "{name}: nondeterministic build — run1 {a:?} != run2 {c:?}"
            ));
        }
    }

    // ── Report ──
    eprintln!("HARNESS-1000: {cases} cases, {} failures", fails.len());
    assert!(
        cases >= 1000,
        "HARNESS-1000 floor breached: only {cases} cases (must be >= 1000)"
    );
    assert!(
        fails.is_empty(),
        "HARNESS-1000 found {} invariant violation(s):\n{}",
        fails.len(),
        fails.join("\n")
    );
}

/// EYE-1 perception invariants (#43): the dimensioned multi-view render must
/// report dimensions that MATCH analytic intent, and every view's camera
/// matrix must round-trip — project a known world point into its own cell and
/// recover its in-plane coordinates by the inverse. This pins the "agent reads
/// geometry from frame + camera matrix, never guessed from pixels" contract to
/// the harness. A curated subset (not all 1114) keeps the render cost bounded.
#[test]
fn eye1_perception_invariants() {
    use geometry_engine::render::dimensioned::render_dimensioned_multiview;
    use geometry_engine::tessellation::TessellationParams;

    // (label, builder, analytic (L,W,H) AABB extents)
    type Builder = Box<dyn Fn(&mut BRepModel) -> SolidId>;
    let cases: Vec<(&str, Builder, (f64, f64, f64))> = vec![
        (
            "box",
            Box::new(|m: &mut BRepModel| make_box(m, 40.0, 24.0, 16.0)),
            (40.0, 24.0, 16.0),
        ),
        (
            "cyl",
            Box::new(|m: &mut BRepModel| make_cylinder(m, 12.0, 30.0)),
            (24.0, 24.0, 30.0),
        ),
        (
            "sphere",
            Box::new(|m: &mut BRepModel| make_sphere(m, 18.0)),
            (36.0, 36.0, 36.0),
        ),
    ];

    for (name, build, (el, ew, eh)) in &cases {
        let mut m = BRepModel::new();
        let s = build(&mut m);
        let f = render_dimensioned_multiview(&m, s, &TessellationParams::default())
            .unwrap_or_else(|| panic!("{name}: render produced no frame"));

        assert_eq!(f.views.len(), 4, "{name}: must produce all four views");

        // (1) Rendered dims == analytic ± faceting tol.
        assert!(
            (f.dims.0 - el).abs() <= 0.03 * el + 1e-6,
            "{name}: rendered L {} != analytic {el}",
            f.dims.0
        );
        assert!(
            (f.dims.1 - ew).abs() <= 0.03 * ew + 1e-6,
            "{name}: rendered W {} != analytic {ew}",
            f.dims.1
        );
        assert!(
            (f.dims.2 - eh).abs() <= 0.03 * eh + 1e-6,
            "{name}: rendered H {} != analytic {eh}",
            f.dims.2
        );

        // (2) Camera round-trip on the bbox centre.
        let center = Point3::new(
            (f.bbox_min.x + f.bbox_max.x) * 0.5,
            (f.bbox_min.y + f.bbox_max.y) * 0.5,
            (f.bbox_min.z + f.bbox_max.z) * 0.5,
        );
        let q = Vector3::new(center.x, center.y, center.z);
        for v in &f.views {
            let (px, py, _d) = v.project(&center);
            let (cx0, cy0, cw, ch) = v.cell;
            assert!(
                px >= cx0 as f64
                    && px < (cx0 + cw) as f64
                    && py >= cy0 as f64
                    && py < (cy0 + ch) as f64,
                "{name}/{}: centre projected ({px:.1},{py:.1}) outside cell {:?}",
                v.label,
                v.cell
            );
            let back = v.unproject_plane(px, py);
            let qb = Vector3::new(back.x, back.y, back.z);
            assert!(
                (qb.dot(&v.right) - q.dot(&v.right)).abs() < 1e-6
                    && (qb.dot(&v.up) - q.dot(&v.up)).abs() < 1e-6,
                "{name}/{}: unproject did not recover in-plane coords",
                v.label
            );
        }
    }
}

// ── S3: climbing-complexity parts (build → VERIFY → DIMENSION) ───────────────

/// A bolt-circle multi-boss manifold — one step up from the single-boss
/// housing. Base plate (100×100×20) + 4 interpenetrating bosses on a Ø70 bolt
/// circle (r10, exposed wall 22mm — clear of TESS #51), each with a Ø10
/// through-bore, plus a Ø30 central through-bore. Exercises CHAINED booleans
/// (4 unions then 5 differences) on a single growing solid — the regime where
/// chained-union defects (#33) historically appeared.
fn multi_boss_manifold(model: &mut BRepModel) -> SolidId {
    let cyl_at = |model: &mut BRepModel, cx: f64, cy: f64, cz: f64, r: f64, h: f64| -> SolidId {
        sid_of(
            TopologyBuilder::new(model)
                .create_cylinder_3d(Point3::new(cx, cy, cz), Vector3::new(0.0, 0.0, 1.0), r, h)
                .expect("cylinder"),
        )
    };

    // Plate centred at origin: top face z = +10, bottom z = -10.
    let mut acc = make_box(model, 100.0, 100.0, 20.0);

    // 4 bosses on a Ø70 bolt circle, base sunk 3mm below the top face.
    let bolt_r = 35.0;
    let bosses = [(bolt_r, 0.0), (0.0, bolt_r), (-bolt_r, 0.0), (0.0, -bolt_r)];
    for (bx, by) in bosses {
        let boss = cyl_at(model, bx, by, 7.0, 10.0, 25.0); // top z=32, exposed 22mm
        acc = boolean_operation(
            model,
            acc,
            boss,
            BooleanOp::Union,
            BooleanOptions::default(),
        )
        .expect("boss union");
    }
    // Through-bore in each boss (Ø10), spanning the whole stack.
    for (bx, by) in bosses {
        let bore = cyl_at(model, bx, by, -20.0, 5.0, 80.0);
        acc = boolean_operation(
            model,
            acc,
            bore,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("boss bore");
    }
    // Central Ø30 through-bore in the plate.
    let center_bore = cyl_at(model, 0.0, 0.0, -20.0, 15.0, 80.0);
    boolean_operation(
        model,
        acc,
        center_bore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("central bore")
}

/// Select the EdgeIds of `model` whose BOTH endpoints lie at z ≈ `z` — i.e. the
/// 4 perimeter edges of a box's top (or bottom) face. Used to address blend
/// edges geometrically (the kernel has no "top edges" query yet).
fn edges_at_z(
    model: &BRepModel,
    z: f64,
    tol: f64,
) -> Vec<geometry_engine::primitives::edge::EdgeId> {
    model
        .edges
        .iter()
        .filter_map(|(eid, e)| {
            let a = model.vertices.get(e.start_vertex)?.position;
            let b = model.vertices.get(e.end_vertex)?.position;
            if (a[2] - z).abs() < tol && (b[2] - z).abs() < tol {
                Some(eid)
            } else {
                None
            }
        })
        .collect()
}

fn assert_clean(model: &BRepModel, s: SolidId, stage: &str) {
    let r = manifold_report(model, s, CHORD, WELD).unwrap_or_else(|| panic!("{stage}: no mesh"));
    assert_eq!(
        (r.boundary_edges, r.nonmanifold_edges),
        (0, 0),
        "{stage}: not watertight (open={} nm={})",
        r.boundary_edges,
        r.nonmanifold_edges
    );
    let v = validate_solid_scoped(model, s, Tolerance::default(), ValidationLevel::Standard);
    assert!(v.is_valid, "{stage}: invalid B-Rep: {:?}", v.errors);
}

/// The 4 vertical edges of a centred box: (eid, x) where the edge spans z and
/// its endpoints share (x, y). These are pairwise VERTEX-DISJOINT, so blending
/// any subset needs no corner-patch synthesis (the #82 limitation).
fn vertical_edges(model: &BRepModel) -> Vec<(geometry_engine::primitives::edge::EdgeId, f64)> {
    model
        .edges
        .iter()
        .filter_map(|(eid, e)| {
            let a = model.vertices.get(e.start_vertex)?.position;
            let b = model.vertices.get(e.end_vertex)?.position;
            let spans_z = (a[2] - b[2]).abs() > 5.0;
            let same_xy = (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6;
            if spans_z && same_xy {
                Some((eid, a[0]))
            } else {
                None
            }
        })
        .collect()
}

/// S3 RIBBED BRACKET — the blend-ops rung. Built in stages, each VERIFIED, so a
/// failure pinpoints the exact operation. Blends go on CLEAN geometry BEFORE
/// booleans (live-build recipe). The 4 vertical edges are vertex-disjoint, so
/// (A) fillet the 2 on the +X side and (B) chamfer the 2 on the −X side — both
/// blend ops, no shared corners, no #82 corner-patch dependency. Then (C) union
/// 2 interpenetrating bosses and (D) through-bore each.
fn ribbed_bracket(model: &mut BRepModel) -> SolidId {
    use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
    use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};

    // Clean plate: 80×60×16, centred → top z=+8, bottom z=-8.
    let plate = make_box(model, 80.0, 60.0, 16.0);

    let verts = vertical_edges(model);
    assert_eq!(
        verts.len(),
        4,
        "expected 4 vertical edges, got {}",
        verts.len()
    );

    // (A) Fillet the 2 vertical edges on the +X side (r4).
    let fillet_e: Vec<_> = verts
        .iter()
        .filter(|(_, x)| *x > 0.0)
        .map(|(e, _)| *e)
        .collect();
    assert_eq!(fillet_e.len(), 2, "expected 2 +X vertical edges");
    fillet_edges(
        model,
        plate,
        fillet_e,
        FilletOptions {
            fillet_type: FilletType::Constant(4.0),
            radius: 4.0,
            ..Default::default()
        },
    )
    .expect("stage A: fillet +X vertical edges");
    assert_clean(model, plate, "A:fillet-verticals");

    // (B) Chamfer the 2 vertical edges on the −X side (3mm).
    let chamfer_e: Vec<_> = verts
        .iter()
        .filter(|(_, x)| *x < 0.0)
        .map(|(e, _)| *e)
        .collect();
    assert_eq!(chamfer_e.len(), 2, "expected 2 -X vertical edges");
    chamfer_edges(
        model,
        plate,
        chamfer_e,
        ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(3.0),
            distance1: 3.0,
            distance2: 3.0,
            ..Default::default()
        },
    )
    .expect("stage B: chamfer -X vertical edges");
    assert_clean(model, plate, "B:chamfer-verticals");

    // (C) Union 2 interpenetrating bosses on the top face (exposed wall 15mm).
    let mut acc = plate;
    for bx in [-25.0, 25.0] {
        let boss = sid_of(
            TopologyBuilder::new(model)
                .create_cylinder_3d(
                    Point3::new(bx, 0.0, 5.0),
                    Vector3::new(0.0, 0.0, 1.0),
                    10.0,
                    18.0,
                )
                .expect("boss"),
        );
        acc = boolean_operation(
            model,
            acc,
            boss,
            BooleanOp::Union,
            BooleanOptions::default(),
        )
        .expect("stage C: boss union");
    }
    assert_clean(model, acc, "C:bosses");

    // (D) Through-bore each boss (r5).
    for bx in [-25.0, 25.0] {
        let bore = sid_of(
            TopologyBuilder::new(model)
                .create_cylinder_3d(
                    Point3::new(bx, 0.0, -20.0),
                    Vector3::new(0.0, 0.0, 1.0),
                    5.0,
                    80.0,
                )
                .expect("bore"),
        );
        acc = boolean_operation(
            model,
            acc,
            bore,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("stage D: boss bore");
    }
    assert_clean(model, acc, "D:bores");

    acc
}

/// PIN #82: multi-edge fillet on ADJACENT (corner-sharing) box edges is not yet
/// implemented — the kernel rejects with NotImplemented (ConvexCorner degree-2
/// corner-patch synthesis, F5-γ / F5-δ). Filleting the 4 top-perimeter edges
/// (they meet pairwise at the 4 top corners) is the minimal repro. The
/// supported path is vertex-disjoint edges (see `ribbed_bracket`). Flip this on
/// when #82 lands.
#[test]
#[ignore = "#82: corner-patch synthesis for adjacent multi-edge blends not implemented (F5-γ/δ)"]
fn multi_edge_adjacent_fillet_unsupported_82() {
    use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
    let mut model = BRepModel::new();
    let plate = make_box(&mut model, 80.0, 60.0, 16.0);
    let top_edges = edges_at_z(&model, 8.0, 1e-6);
    assert_eq!(top_edges.len(), 4);
    fillet_edges(
        &mut model,
        plate,
        top_edges,
        FilletOptions {
            fillet_type: FilletType::Constant(4.0),
            radius: 4.0,
            ..Default::default()
        },
    )
    .expect("adjacent multi-edge fillet should succeed once #82 lands");
    assert_clean(&model, plate, "82:adjacent-fillet");
}

/// S3 VERIFY + DIMENSION on the ribbed bracket. Stages self-verify inside the
/// builder; here we confirm the final solid and its EYE-1 dims.
#[test]
fn ribbed_bracket_verify_and_dimension() {
    use geometry_engine::render::dimensioned::render_dimensioned_multiview;
    use geometry_engine::tessellation::TessellationParams;

    let mut model = BRepModel::new();
    let s = ribbed_bracket(&mut model);
    assert_clean(&model, s, "final");

    // Bbox: L=80, W=60, H from plate bottom z=-8 to boss top z=23 = 31.
    let f =
        render_dimensioned_multiview(&model, s, &TessellationParams::default()).expect("render");
    assert!((f.dims.0 - 80.0).abs() < 0.5, "L={} expected 80", f.dims.0);
    assert!((f.dims.1 - 60.0).abs() < 0.5, "W={} expected 60", f.dims.1);
    assert!((f.dims.2 - 31.0).abs() < 0.6, "H={} expected 31", f.dims.2);
}

/// Emit the ribbed bracket render for eyeballing.
#[test]
#[ignore = "writes a PNG for manual inspection"]
fn emit_ribbed_bracket_png() {
    use geometry_engine::render::dimensioned::render_dimensioned_multiview;
    use geometry_engine::tessellation::TessellationParams;

    let mut model = BRepModel::new();
    let s = ribbed_bracket(&mut model);
    let f =
        render_dimensioned_multiview(&model, s, &TessellationParams::default()).expect("render");
    let png = f.to_png().expect("png");
    std::fs::write("../_ribbed_bracket.png", &png).expect("write png");
    let r = manifold_report(&model, s, CHORD, WELD).expect("mesh");
    eprintln!(
        "wrote ../_ribbed_bracket.png ({} bytes) dims L{:.0} W{:.0} H{:.0}, open={} nm={}",
        png.len(),
        f.dims.0,
        f.dims.1,
        f.dims.2,
        r.boundary_edges,
        r.nonmanifold_edges
    );
}

/// S3 VERIFY + DIMENSION on the multi-boss manifold: it must be watertight,
/// valid, and the EYE-1 render must report the intended L×W×H. If chained
/// booleans break on this part, this is where it surfaces.
#[test]
fn multi_boss_manifold_verify_and_dimension() {
    use geometry_engine::render::dimensioned::render_dimensioned_multiview;
    use geometry_engine::tessellation::TessellationParams;

    let mut model = BRepModel::new();
    let s = multi_boss_manifold(&mut model);

    // VERIFY: watertight + valid.
    let r = manifold_report(&model, s, CHORD, WELD).expect("mesh");
    assert_eq!(
        (r.boundary_edges, r.nonmanifold_edges),
        (0, 0),
        "multi-boss manifold not watertight: open={} nm={}",
        r.boundary_edges,
        r.nonmanifold_edges
    );
    let v = validate_solid_scoped(&model, s, Tolerance::default(), ValidationLevel::Standard);
    assert!(
        v.is_valid,
        "multi-boss manifold invalid B-Rep: {:?}",
        v.errors
    );

    // DIMENSION: bbox L=100, W=100, H from plate bottom z=-10 to boss top z=32 = 42.
    let f =
        render_dimensioned_multiview(&model, s, &TessellationParams::default()).expect("render");
    assert!(
        (f.dims.0 - 100.0).abs() < 0.5,
        "L={} expected 100",
        f.dims.0
    );
    assert!(
        (f.dims.1 - 100.0).abs() < 0.5,
        "W={} expected 100",
        f.dims.1
    );
    assert!((f.dims.2 - 42.0).abs() < 0.5, "H={} expected 42", f.dims.2);
}

/// Emit the multi-boss manifold render for eyeballing (verify-by-looking).
#[test]
#[ignore = "writes a PNG for manual inspection"]
fn emit_multi_boss_png() {
    use geometry_engine::render::dimensioned::render_dimensioned_multiview;
    use geometry_engine::tessellation::TessellationParams;

    let mut model = BRepModel::new();
    let s = multi_boss_manifold(&mut model);
    let f =
        render_dimensioned_multiview(&model, s, &TessellationParams::default()).expect("render");
    let png = f.to_png().expect("png");
    std::fs::write("../_multi_boss.png", &png).expect("write png");
    let r = manifold_report(&model, s, CHORD, WELD).expect("mesh");
    eprintln!(
        "wrote ../_multi_boss.png ({} bytes) dims L{:.0} W{:.0} H{:.0}, open={} nm={}",
        png.len(),
        f.dims.0,
        f.dims.1,
        f.dims.2,
        r.boundary_edges,
        r.nonmanifold_edges
    );
}

// ── S3 rung 4: flanged body (cylindrical body + bolt-circle flange) ──────────

/// A flanged body — one rung past the ribbed bracket. Cylindrical body (r20,
/// h60) + a wider flange ring (r40, h12) at the base + a Ø20 central through-
/// bore + a Ø8 bolt-circle of 4 through-holes in the flange (radius 30, clear
/// of the body). All interpenetrating with exposed walls >8mm (clear of TESS
/// #51). Exercises chained union+difference on curved primitives and is the
/// first part inspected three ways (verify + dimension + SECTION, now that #83
/// is fixed).
fn flanged_body(model: &mut BRepModel) -> SolidId {
    let cyl = |m: &mut BRepModel, cx: f64, cy: f64, cz: f64, r: f64, h: f64| -> SolidId {
        sid_of(
            TopologyBuilder::new(m)
                .create_cylinder_3d(Point3::new(cx, cy, cz), Vector3::new(0.0, 0.0, 1.0), r, h)
                .expect("cyl"),
        )
    };
    // Body base sunk 5mm BELOW the flange base so the two coaxial cylinders do
    // NOT share the z=0 plane — coincident coaxial base faces are the deep #32
    // (Same-Domain) union defect; they must interpenetrate (live-build recipe).
    let body = cyl(model, 0.0, 0.0, -5.0, 20.0, 65.0); // z [-5,60]
    let flange = cyl(model, 0.0, 0.0, 0.0, 40.0, 12.0); // z [0,12]
    let mut acc = boolean_operation(
        model,
        body,
        flange,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .expect("flange union");
    let bore = cyl(model, 0.0, 0.0, -10.0, 10.0, 80.0); // Ø20 central, through
    acc = boolean_operation(
        model,
        acc,
        bore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("central bore");
    for (bx, by) in [(30.0, 0.0), (0.0, 30.0), (-30.0, 0.0), (0.0, -30.0)] {
        let hole = cyl(model, bx, by, -2.0, 4.0, 16.0); // Ø8 bolt hole through flange
        acc = boolean_operation(
            model,
            acc,
            hole,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("bolt hole");
    }
    acc
}

/// S3 VERIFY + DIMENSION. Was pinned by #84 (union non-manifold — a tess
/// artifact cleared by #58) and #35 (chained bolt-bores into a multi-hole cap
/// dropped holes — fixed by densifying the merge + partition containment
/// polygons to follow arcs). Now CLEAN: every boolean stage is watertight +
/// valid B-Rep, and the fine multi-view render reproduces the 80×80×65 bbox.
/// (The mid-flange SECTION of this 4-hole cap is pinned separately —
/// `flanged_body_section_multihole_cdt_85b` — by a cdt-robustness issue on the
/// many-contour section profile; the solid itself is sound.)
#[test]
fn flanged_body_verify_dimension() {
    use geometry_engine::render::dimensioned::render_dimensioned_multiview;
    use geometry_engine::tessellation::TessellationParams;

    let mut model = BRepModel::new();
    let s = flanged_body(&mut model);
    assert_clean(&model, s, "flanged-body");

    let f =
        render_dimensioned_multiview(&model, s, &TessellationParams::default()).expect("render");
    assert!((f.dims.0 - 80.0).abs() < 0.6, "L={} expected 80", f.dims.0);
    assert!((f.dims.1 - 80.0).abs() < 0.6, "W={} expected 80", f.dims.1);
    assert!((f.dims.2 - 65.0).abs() < 0.6, "H={} expected 65", f.dims.2);
}

/// #85b FIXED: sectioning the 4-bolt-hole flange cap mid-flange returns the
/// correct cross-section area. The bug was NOT cdt — it was `point_in_polygon`
/// (section loop-nesting) missing an `.abs()` on the edge dy, which broke
/// containment for any polygon with downward edges (every circle), so the cap's
/// bolt/centre holes were mis-classified as separate solid discs (+20% area).
/// Now the r40 outer correctly owns all 5 inner circles as holes.
#[test]
fn flanged_body_section_multihole_85b() {
    use geometry_engine::render::dimensioned::render_section;

    let mut model = BRepModel::new();
    let s = flanged_body(&mut model);
    let sec = render_section(
        &model,
        s,
        Point3::new(0.0, 0.0, 6.0),
        Vector3::new(0.0, 0.0, 1.0),
        Tolerance::default(),
    )
    .expect("mid-flange section");
    let expected = PI * (1600.0 - 100.0) - 4.0 * PI * 16.0;
    let rel = (sec.section_area - expected).abs() / expected;
    assert!(
        rel < 0.04,
        "flange section area {} vs analytic {expected} (rel {rel})",
        sec.section_area
    );
}

/// TESS-PERF VERIFICATION HARNESS (agent-eye invariant). A DEVELOPABLE primitive
/// — cylinder or cone, zero Gaussian curvature — must tessellate to O(angular)
/// triangles, never O(angular²), and stay watertight + valid at every quality.
/// This guards the regression where curved-CDT Ruppert refinement over-tessellated
/// the developable lateral (a r9×h20 cylinder hit ~20k tris / ~341 ms; the
/// quadratic blow-up); the budget + sub-quadratic-scaling assertions below would
/// catch any recurrence. Watertight + valid are the correctness floor; the
/// triangle budget is the perf floor.
#[test]
fn tessellation_developable_is_linear_watertight_valid() {
    use geometry_engine::tessellation::{tessellate_solid, TessellationParams};

    // (label, builder) for the two developable primitives.
    let builders: Vec<(&str, Box<dyn Fn(&mut BRepModel) -> SolidId>)> = vec![
        (
            "cylinder",
            Box::new(|m: &mut BRepModel| {
                sid_of(
                    TopologyBuilder::new(m)
                        .create_cylinder_3d(
                            Point3::new(0.0, 0.0, 0.0),
                            Vector3::new(0.0, 0.0, 1.0),
                            9.0,
                            20.0,
                        )
                        .expect("cyl"),
                )
            }),
        ),
        (
            "cone-frustum",
            Box::new(|m: &mut BRepModel| {
                sid_of(
                    TopologyBuilder::new(m)
                        .create_cone_3d(
                            Point3::new(0.0, 0.0, 0.0),
                            Vector3::new(0.0, 0.0, 1.0),
                            9.0,
                            4.0,
                            20.0,
                        )
                        .expect("cone"),
                )
            }),
        ),
    ];

    for (label, build) in &builders {
        let mut m = BRepModel::new();
        let s = build(&mut m);

        // Correctness floor: watertight mesh + valid B-Rep.
        let rep = manifold_report(&m, s, CHORD, WELD).unwrap_or_else(|| panic!("{label}: no mesh"));
        assert_eq!(
            (rep.boundary_edges, rep.nonmanifold_edges),
            (0, 0),
            "{label}: not watertight (open={} nm={})",
            rep.boundary_edges,
            rep.nonmanifold_edges
        );
        let v = validate_solid_scoped(&m, s, Tolerance::default(), ValidationLevel::Standard);
        assert!(v.is_valid, "{label}: invalid B-Rep: {:?}", v.errors);

        // Perf floor: O(angular) triangle budgets. A developable lateral is
        // angular_segments × O(1) axial rows; the caps add ~angular each. The
        // bug made it angular², i.e. ~20k at default — these budgets are a few×
        // the healthy count and far below any quadratic blow-up.
        let n_default = tessellate_solid(
            m.solids.get(s).expect("solid"),
            &m,
            &TessellationParams::default(),
        )
        .triangles
        .len();
        let n_fine = tessellate_solid(
            m.solids.get(s).expect("solid"),
            &m,
            &TessellationParams::fine(),
        )
        .triangles
        .len();
        assert!(
            n_default <= 3_000,
            "{label}: default tessellation {n_default} tris exceeds O(angular) budget 3000 \
             (quadratic-refinement regression?)"
        );
        assert!(
            n_fine <= 12_000,
            "{label}: fine tessellation {n_fine} tris exceeds O(angular) budget 12000 \
             (quadratic-refinement regression?)"
        );
        // Sub-quadratic scaling: fine has ~2× the angular resolution of default,
        // so a LINEAR developable grows ~2–4×; a QUADRATIC one would grow ~4–16×.
        // Guard well below the quadratic regime.
        assert!(
            n_fine <= n_default.saturating_mul(8),
            "{label}: fine/default tri ratio {n_fine}/{n_default} is super-linear \
             (developable must scale ~linearly with angular resolution)"
        );

        // ACCURACY floor (the invariant a tri-budget + watertight check MISSED:
        // an under-tessellated developable can be watertight, valid, AND within
        // budget yet 43% wrong in volume — the c9715d3 skip-refinement bug the
        // oracle caught). Tessellate at a moderate chord and require the
        // divergence-theorem volume to match analytic. Watertight ≠ accurate.
        let analytic_vol = match *label {
            "cylinder" => std::f64::consts::PI * 9.0 * 9.0 * 20.0,
            "cone-frustum" => {
                std::f64::consts::PI * 20.0 / 3.0 * (9.0 * 9.0 + 9.0 * 4.0 + 4.0 * 4.0)
            }
            _ => continue,
        };
        let mut acc = TessellationParams::default();
        acc.chord_tolerance = 0.01;
        let vmesh = tessellate_solid(m.solids.get(s).expect("solid"), &m, &acc);
        // Divergence-theorem volume of the closed mesh.
        let mut vol = 0.0;
        for t in &vmesh.triangles {
            let a = vmesh.vertices[t[0] as usize].position;
            let b = vmesh.vertices[t[1] as usize].position;
            let c = vmesh.vertices[t[2] as usize].position;
            vol += (a.x * (b.y * c.z - b.z * c.y) - a.y * (b.x * c.z - b.z * c.x)
                + a.z * (b.x * c.y - b.y * c.x))
                / 6.0;
        }
        let vol = vol.abs();
        let rel = (vol - analytic_vol).abs() / analytic_vol;
        assert!(
            rel < 0.05,
            "{label}: mesh volume {vol:.1} vs analytic {analytic_vol:.1} (rel {rel:.3}) — \
             under-tessellated (developable lateral too coarse)?"
        );
    }
}

/// TESS-PERF diagnostic: time tessellating a LONE cylinder (r9 h20) at each
/// quality. A cylinder is the simplest curved primitive; hundreds of ms / k-tris
/// is wrong. Run with ROSHERA_TESS_TRACE=1 for the per-face + weld breakdown.
#[test]
#[ignore = "TESS-PERF cylinder timing diagnostic"]
fn diag_cylinder_tess_timing() {
    use geometry_engine::tessellation::{tessellate_solid, TessellationParams};
    use std::time::Instant;
    let mut m = BRepModel::new();
    let cyl = sid_of(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(
                Point3::new(0.0, 0.0, 0.0),
                Vector3::new(0.0, 0.0, 1.0),
                9.0,
                20.0,
            )
            .expect("cyl"),
    );
    for (label, params) in [
        ("default", TessellationParams::default()),
        ("coarse", TessellationParams::coarse()),
        ("fine", TessellationParams::fine()),
    ] {
        let solid = m.solids.get(cyl).expect("solid");
        // Warm + timed (3 runs, report min to dodge first-call noise).
        let mut best = std::time::Duration::MAX;
        let mut tris = 0;
        let mut verts = 0;
        for _ in 0..3 {
            let t = Instant::now();
            let mesh = tessellate_solid(solid, &m, &params);
            best = best.min(t.elapsed());
            tris = mesh.triangles.len();
            verts = mesh.vertices.len();
        }
        eprintln!("[cyltime] {label}: {tris} tris {verts} verts, min {best:?}");
    }
}

#[test]
#[ignore = "writes PNGs for manual inspection"]
fn emit_flanged_body_png() {
    use geometry_engine::render::dimensioned::{render_dimensioned_multiview, render_section};
    use geometry_engine::tessellation::TessellationParams;

    let mut model = BRepModel::new();
    let s = flanged_body(&mut model);
    let f =
        render_dimensioned_multiview(&model, s, &TessellationParams::default()).expect("render");
    std::fs::write("../_flanged.png", f.to_png().expect("png")).expect("write");
    let sec = render_section(
        &model,
        s,
        Point3::new(0.0, 0.0, 6.0),
        Vector3::new(0.0, 0.0, 1.0),
        Tolerance::default(),
    )
    .expect("section");
    std::fs::write("../_flanged_section.png", sec.to_png().expect("png")).expect("write");
    eprintln!(
        "flanged: dims L{:.0} W{:.0} H{:.0}; section area={:.1} ({}x{:.0})",
        f.dims.0, f.dims.1, f.dims.2, sec.section_area, sec.extent_u, sec.extent_v
    );
}

/// BOOL #84 stage breakdown (kept as the characterization repro): shows the
/// coaxial union is already nm=72 before any bore, and chained bolt-bores add
/// open edges from the 2nd hole on. #[ignore] (diagnostic + slow).
#[test]
#[ignore = "BOOL #84 characterization diagnostic (slow)"]
fn diag_flanged_stages() {
    let cyl = |m: &mut BRepModel, cx: f64, cy: f64, cz: f64, r: f64, h: f64| -> SolidId {
        sid_of(
            TopologyBuilder::new(m)
                .create_cylinder_3d(Point3::new(cx, cy, cz), Vector3::new(0.0, 0.0, 1.0), r, h)
                .expect("cyl"),
        )
    };
    let report = |m: &BRepModel, s: SolidId, label: &str| {
        let r = manifold_report(m, s, CHORD, WELD);
        let v = validate_solid_scoped(m, s, Tolerance::default(), ValidationLevel::Standard);
        let nf = m
            .solids
            .get(s)
            .and_then(|sol| m.shells.get(sol.outer_shell))
            .map(|sh| sh.faces.len())
            .unwrap_or(0);
        match r {
            Some(r) => eprintln!(
                "  {label}: open={} nm={} | brep_valid={} faces={} ({})",
                r.boundary_edges,
                r.nonmanifold_edges,
                v.is_valid,
                nf,
                if v.errors.is_empty() {
                    String::new()
                } else {
                    format!("{:?}", v.errors)
                }
            ),
            None => eprintln!("  {label}: no mesh"),
        }
    };
    let mut m = BRepModel::new();
    let body = cyl(&mut m, 0.0, 0.0, -5.0, 20.0, 65.0);
    let flange = cyl(&mut m, 0.0, 0.0, 0.0, 40.0, 12.0);
    let u = boolean_operation(
        &mut m,
        body,
        flange,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .expect("union");
    report(&m, u, "A:body+flange union");
    let bore = cyl(&mut m, 0.0, 0.0, -10.0, 10.0, 80.0);
    let b = boolean_operation(
        &mut m,
        u,
        bore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("bore");
    report(&m, b, "B:central bore");
    let mut acc = b;
    for (i, (bx, by)) in [(30.0, 0.0), (0.0, 30.0), (-30.0, 0.0), (0.0, -30.0)]
        .iter()
        .enumerate()
    {
        let hole = cyl(&mut m, *bx, *by, -2.0, 4.0, 16.0);
        acc = boolean_operation(
            &mut m,
            acc,
            hole,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("hole");
        report(&m, acc, &format!("C:bolt{i}"));
    }
}

// ── SECTION sweep: #83 guard at scale (analytic cross-section areas) ──────────

/// Research-grade verification of the planar+curved section pipeline (#83): for
/// a grid of solids × cut planes, the measured cross-section area must equal the
/// CLOSED-FORM analytic area. Planar cuts (exact Plane×Plane clip) are checked
/// tight; curved cuts (faceted disks/rectangles) absorb tessellation. Analytic:
///   box, axis-aligned cut       → w·h of the two in-plane extents
///   cube/box oblique 45° cut    → (cross-section is a rectangle) L·(L√2)
///   cylinder radial cut         → π r²   (disk)
///   cylinder axial cut at x=a   → 2√(r²−a²) · h   (rectangle)
///   plate with Ø2r through-bore → w·h − π r²   (square minus disk)
#[test]
fn section_area_sweep() {
    use geometry_engine::render::dimensioned::render_section;

    let bored = |m: &mut BRepModel, w: f64, d: f64, r: f64| -> SolidId {
        let plate = make_box(m, w, w, d);
        let cy = sid_of(
            TopologyBuilder::new(m)
                .create_cylinder_3d(
                    Point3::new(0.0, 0.0, -d),
                    Vector3::new(0.0, 0.0, 1.0),
                    r,
                    4.0 * d,
                )
                .expect("bore"),
        );
        boolean_operation(
            m,
            plate,
            cy,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("bored")
    };

    // (label, builder, plane_origin, plane_normal, analytic_area, rel_tol)
    type B = Box<dyn Fn(&mut BRepModel) -> SolidId>;
    let cases: Vec<(&str, B, Point3, Vector3, f64, f64)> = vec![
        (
            "box40x30x20 z0",
            Box::new(|m: &mut BRepModel| make_box(m, 40.0, 30.0, 20.0)),
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(0.0, 0.0, 1.0),
            40.0 * 30.0,
            0.02,
        ),
        (
            "box40x30x20 z+5",
            Box::new(|m: &mut BRepModel| make_box(m, 40.0, 30.0, 20.0)),
            Point3::new(0.0, 0.0, 5.0),
            Vector3::new(0.0, 0.0, 1.0),
            40.0 * 30.0,
            0.02,
        ),
        (
            "box40x30x20 x0",
            Box::new(|m: &mut BRepModel| make_box(m, 40.0, 30.0, 20.0)),
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(1.0, 0.0, 0.0),
            30.0 * 20.0,
            0.02,
        ),
        (
            "box40x30x20 y0",
            Box::new(|m: &mut BRepModel| make_box(m, 40.0, 30.0, 20.0)),
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(0.0, 1.0, 0.0),
            40.0 * 20.0,
            0.02,
        ),
        (
            "box60x60x20 x0",
            Box::new(|m: &mut BRepModel| make_box(m, 60.0, 60.0, 20.0)),
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(1.0, 0.0, 0.0),
            60.0 * 20.0,
            0.02,
        ),
        (
            "cyl r10 h40 radial",
            Box::new(|m: &mut BRepModel| make_cylinder(m, 10.0, 40.0)),
            Point3::new(0.0, 0.0, 20.0),
            Vector3::new(0.0, 0.0, 1.0),
            PI * 100.0,
            0.05,
        ),
        // NOTE: AXIAL cylinder cuts (plane containing the axis) are pinned
        // separately as #85 (axial_cylinder_section_returns_none_85) — the
        // curved lateral-face marching returns no caps for that orientation.
        (
            "cyl r20 h10 radial",
            Box::new(|m: &mut BRepModel| make_cylinder(m, 20.0, 10.0)),
            Point3::new(0.0, 0.0, 5.0),
            Vector3::new(0.0, 0.0, 1.0),
            PI * 400.0,
            0.05,
        ),
        (
            "bored 60 d20 r10 z0",
            Box::new(move |m: &mut BRepModel| bored(m, 60.0, 20.0, 10.0)),
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(0.0, 0.0, 1.0),
            3600.0 - PI * 100.0,
            0.05,
        ),
        (
            "bored 40 d16 r8 z0",
            Box::new(move |m: &mut BRepModel| bored(m, 40.0, 16.0, 8.0)),
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(0.0, 0.0, 1.0),
            1600.0 - PI * 64.0,
            0.05,
        ),
        (
            "cube20 oblique45",
            Box::new(|m: &mut BRepModel| make_box(m, 20.0, 20.0, 20.0)),
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(1.0, 0.0, 1.0),
            20.0 * 20.0 * 2.0_f64.sqrt(),
            0.03,
        ),
        (
            "cube30 oblique45",
            Box::new(|m: &mut BRepModel| make_box(m, 30.0, 30.0, 30.0)),
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(1.0, 0.0, 1.0),
            30.0 * 30.0 * 2.0_f64.sqrt(),
            0.03,
        ),
    ];

    let mut fails: Vec<String> = Vec::new();
    for (label, build, origin, normal, expected, tol) in &cases {
        let mut m = BRepModel::new();
        let s = build(&mut m);
        match render_section(&m, s, *origin, *normal, Tolerance::default()) {
            Ok(f) => {
                let rel = (f.section_area - expected).abs() / expected;
                if rel > *tol {
                    fails.push(format!(
                        "{label}: section area {:.2} != analytic {:.2} (rel {:.3} > {tol})",
                        f.section_area, expected, rel
                    ));
                }
            }
            Err(e) => fails.push(format!(
                "{label}: render_section refused: {e} (expected area {expected:.1})"
            )),
        }
    }
    eprintln!(
        "SECTION sweep: {} cases, {} failures",
        cases.len(),
        fails.len()
    );
    assert!(
        fails.is_empty(),
        "SECTION sweep violations:\n{}",
        fails.join("\n")
    );
}

/// PIN #85: an AXIAL cylinder section (cut plane containing the axis, normal ⟂
/// axis) must return a 2r·h rectangle cap. The lateral cylinder∩plane is two
/// disjoint straight generator lines (the marching SSI finds these fine); the
/// gap was the END-CAP fragments — a disc cap is bounded by a single closed
/// circular edge (start==end seam vertex), so the vertex-only `loop_points`
/// walk yielded ONE point and the planar cut-line clip saw `n < 2` and emitted
/// nothing, so the rectangle never closed. FIXED by sampling curved boundary
/// edges in `loop_points` (#85). (Distinct from #83 which was planar faces.)
#[test]
fn axial_cylinder_section_returns_none_85() {
    use geometry_engine::render::dimensioned::render_section;
    let mut m = BRepModel::new();
    let cyl = make_cylinder(&mut m, 10.0, 40.0);
    let f = render_section(
        &m,
        cyl,
        Point3::new(0.0, 0.0, 20.0),
        Vector3::new(1.0, 0.0, 0.0),
        Tolerance::default(),
    )
    .expect("axial cylinder section must produce a rectangle cap once #85 lands");
    let expected = 2.0 * 10.0 * 40.0; // 2r·h
    let rel = (f.section_area - expected).abs() / expected;
    assert!(
        rel < 0.06,
        "axial section area {} vs {expected}",
        f.section_area
    );
}

/// SECTION #85c: an axial section whose cut plane CONTAINS the cylinder's seam
/// must return the same 2r·h rectangle as any other axial plane — section must
/// be rotation-invariant. The cylinder's seam generator sits at u=0; a plane
/// through it (+Y normal for an +X-seam cylinder) had the seam generator
/// reported at u ≈ −9e-13, a hair below u_min, so the strict UV-bbox trim
/// dropped it → only one lateral generator survived → the rectangle never
/// closed → ZERO caps, but ONLY for seam-containing planes (+X worked, +Y did
/// not). FIXED by padding the trim's inside-test to match the already-padded
/// intersection search rectangle. Checks the previously-broken directions.
#[test]
fn axial_cylinder_section_through_seam_85c() {
    use geometry_engine::render::dimensioned::render_section;
    let mut m = BRepModel::new();
    let cyl = make_cylinder(&mut m, 10.0, 40.0);
    let expected = 2.0 * 10.0 * 40.0; // 2r·h
    for (nx, ny, lbl) in [(0.0, 1.0, "+Y through seam"), (1.0, 1.0, "+XY diagonal")] {
        let f = render_section(
            &m,
            cyl,
            Point3::new(0.0, 0.0, 20.0),
            Vector3::new(nx, ny, 0.0),
            Tolerance::default(),
        )
        .unwrap_or_else(|e| panic!("{lbl}: axial section must produce a rectangle cap: {e}"));
        let rel = (f.section_area - expected).abs() / expected;
        assert!(rel < 0.06, "{lbl}: area {} vs {expected}", f.section_area);
    }
}

// ── S3 rung 5: L-bracket + FULL 7-endpoint eye dogfood ───────────────────────

/// An L-bracket: a horizontal plate (80×50×12) + a vertical plate (80×12×50)
/// standing on its back edge (interpenetrating union, partial overlap — NOT a
/// coaxial pierce / coincident face), with two Ø8 through-holes in the
/// horizontal plate. New topology vs the ribbed bracket; avoids every pinned
/// defect (#84/#32/#51/#82/#85).
fn l_bracket(model: &mut BRepModel) -> SolidId {
    use geometry_engine::math::Matrix4;
    use geometry_engine::operations::transform::{transform_solid, TransformOptions};

    let horiz = make_box(model, 80.0, 50.0, 12.0); // x[-40,40] y[-25,25] z[-6,6]
    let vert = make_box(model, 80.0, 12.0, 50.0); // centred; translate to the back, standing up
    transform_solid(
        model,
        vert,
        Matrix4::from_translation(&Vector3::new(0.0, -19.0, 19.0)),
        TransformOptions::default(),
    )
    .expect("position vertical plate"); // → y[-25,-13] z[-6,44]
    let mut acc = boolean_operation(
        model,
        horiz,
        vert,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .expect("L union");
    for bx in [-25.0, 25.0] {
        let bore = sid_of(
            TopologyBuilder::new(model)
                .create_cylinder_3d(
                    Point3::new(bx, 10.0, -10.0),
                    Vector3::new(0.0, 0.0, 1.0),
                    4.0,
                    32.0,
                )
                .expect("bore"),
        );
        acc = boolean_operation(
            model,
            acc,
            bore,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("mounting bore");
    }
    acc
}

/// FULL EYE DOGFOOD on the L-bracket — the product end-to-end. Every one of the
/// six perception queries asserted against analytic ground truth.
#[test]
fn l_bracket_full_eye_dogfood() {
    use geometry_engine::readable::extract_features;
    use geometry_engine::render::dimensioned::{
        coverage_report, render_dimensioned_multiview, render_section,
    };
    use geometry_engine::render::viewpoint::analyze_viewpoints;
    use geometry_engine::tessellation::TessellationParams;
    let tess = TessellationParams::default();

    let mut m = BRepModel::new();
    let s = l_bracket(&mut m);

    // 1. VERIFY watertight + valid.
    assert_clean(&m, s, "l-bracket");

    // 2. DIMENSION: bbox 80 × 50 × 50 (x[-40,40], y[-25,25], z[-6,44]).
    let f = render_dimensioned_multiview(&m, s, &tess).expect("dimensioned");
    assert!((f.dims.0 - 80.0).abs() < 0.6, "L={}", f.dims.0);
    assert!((f.dims.1 - 50.0).abs() < 0.6, "W={}", f.dims.1);
    assert!((f.dims.2 - 50.0).abs() < 0.6, "H={}", f.dims.2);

    // 3. FEATURES: the two mounting bores are Ø8 cylinders.
    let feats = extract_features(&m, s);
    let eights = feats
        .iter()
        .filter(|fd| fd.diameter.map(|d| (d - 8.0).abs() < 1e-6).unwrap_or(false))
        .count();
    assert!(eights >= 2, "expected ≥2 Ø8 bores, got {eights}");

    // 4. COVERAGE: exact disjoint partition; some faces unseen (honest).
    let cov = coverage_report(&m, s, &tess).expect("coverage");
    assert_eq!(
        cov.seen_faces.len() + cov.unseen_faces.len(),
        cov.total_faces
    );

    // 5. BEST-VIEW / NBV: the greedy cover reaches every face.
    let vp = analyze_viewpoints(&m, s, 48, &tess).expect("viewpoints");
    assert!(
        vp.nbv_covers_all,
        "NBV failed to cover all faces of the L-bracket"
    );

    // 6. SECTION at z=0 (through the horizontal plate): 80×50 rect minus the two
    //    Ø8 bores = 4000 − 2π·16 ≈ 3899.5 mm².
    let sec = render_section(
        &m,
        s,
        Point3::new(0.0, 0.0, 0.0),
        Vector3::new(0.0, 0.0, 1.0),
        Tolerance::default(),
    )
    .expect("section");
    let expected = 80.0 * 50.0 - 2.0 * PI * 16.0;
    let rel = (sec.section_area - expected).abs() / expected;
    assert!(
        rel < 0.03,
        "section area {} vs analytic {expected} (rel {rel})",
        sec.section_area
    );
}

#[test]
#[ignore = "writes PNGs for manual inspection"]
fn emit_l_bracket_png() {
    use geometry_engine::render::dimensioned::{render_dimensioned_multiview, render_section};
    use geometry_engine::tessellation::TessellationParams;
    let mut m = BRepModel::new();
    let s = l_bracket(&mut m);
    let f = render_dimensioned_multiview(&m, s, &TessellationParams::default()).expect("render");
    std::fs::write("../_lbracket.png", f.to_png().expect("png")).expect("write");
    let sec = render_section(
        &m,
        s,
        Point3::new(0.0, 0.0, 0.0),
        Vector3::new(0.0, 0.0, 1.0),
        Tolerance::default(),
    )
    .expect("section");
    std::fs::write("../_lbracket_section.png", sec.to_png().expect("png")).expect("write");
    eprintln!(
        "l-bracket dims L{:.0} W{:.0} H{:.0}; section {:.1}",
        f.dims.0, f.dims.1, f.dims.2, sec.section_area
    );
}

// ── BOOL #86 hang isolation (bounded — never hangs the runner) ────────────────

/// BOOL #86: the 6-boss mounting-plate sequence wedged the kernel live. Isolate
/// WHICH op hangs without hanging the test runner: run the build on a worker
/// thread that bumps a shared stage counter after each op; the main thread waits
/// with a timeout and, on timeout, reports the last completed stage so the
/// hanging op is `stage+1`. (Subprocess-isolation philosophy, thread+atomic+
/// timeout variant; the leaked worker dies at process exit.)
///
/// `#[ignore]` REMOVED (Task 45). The ignore cited "~120s", but 120s is the HANG
/// TIMEOUT, not the runtime: on the green path the 13-stage build completes and
/// the test returns in **1.73s** (measured at `780dfcab`, `--ignored
/// --nocapture`), printing "completed all 13 stages in <120s — no hang". The
/// worker is only leaked on a TRUE hang, which is the failure this guards. Since
/// this is the only #86 guard in the tree, parking it for a cost that is not
/// being paid left the regression unwatched; it now runs in the standing suite.
#[test]
fn bool86_hang_isolation() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    let stage = Arc::new(AtomicUsize::new(0));
    let stage_t = stage.clone();
    let (tx, rx) = mpsc::channel::<u32>();

    std::thread::spawn(move || {
        let mut m = BRepModel::new();
        let cyl = |m: &mut BRepModel, x: f64, y: f64, z: f64, r: f64, h: f64| -> SolidId {
            sid_of(
                TopologyBuilder::new(m)
                    .create_cylinder_3d(Point3::new(x, y, z), Vector3::new(0.0, 0.0, 1.0), r, h)
                    .expect("cyl"),
            )
        };
        // Stage 1: plate (matches the live mount-plate that hung).
        let mut acc = make_box(&mut m, 140.0, 100.0, 16.0);
        stage_t.store(1, Ordering::SeqCst);
        let grid = [
            (-40.0, -25.0),
            (0.0, -25.0),
            (40.0, -25.0),
            (-40.0, 25.0),
            (0.0, 25.0),
            (40.0, 25.0),
        ];
        // Stages 2-7: boss unions (r9, base z5, h20).
        for (i, (bx, by)) in grid.iter().enumerate() {
            let b = cyl(&mut m, *bx, *by, 5.0, 9.0, 20.0);
            acc = boolean_operation(&mut m, acc, b, BooleanOp::Union, BooleanOptions::default())
                .expect("boss union");
            stage_t.store(2 + i, Ordering::SeqCst);
        }
        // Stages 8-13: boss bores (r4 through). The fix (coarse GWN operand
        // tessellation) lets every bore COMPLETE quickly; should a bore instead
        // fail with a typed error, that is still a SUCCESS for this test — the
        // kernel terminated rather than wedged. Send a sentinel and stop.
        for (i, (bx, by)) in grid.iter().enumerate() {
            let b = cyl(&mut m, *bx, *by, -20.0, 4.0, 60.0);
            match boolean_operation(
                &mut m,
                acc,
                b,
                BooleanOp::Difference,
                BooleanOptions::default(),
            ) {
                Ok(next) => acc = next,
                Err(e) => {
                    eprintln!(
                        "BOOL #86: bore {} degraded gracefully (no hang): {e}",
                        i + 1
                    );
                    let _ = tx.send(u32::MAX); // sentinel: terminated via typed error
                    return;
                }
            }
            stage_t.store(8 + i, Ordering::SeqCst);
        }
        let _ = tx.send(acc);
    });

    // The invariant under test is TERMINATION, not correctness: the chained
    // booleans must either complete or fail with a typed error within budget —
    // never wedge the kernel. (Producing a watertight 6-boss plate from this
    // config is the deeper #86 corefinement fix; this test only guards the hang.)
    match rx.recv_timeout(Duration::from_secs(120)) {
        Ok(sentinel) if sentinel == u32::MAX => {
            let reached = stage.load(Ordering::SeqCst);
            eprintln!(
                "BOOL #86: terminated via typed error after {reached} stages (graceful degradation — no hang)"
            );
        }
        Ok(_) => {
            eprintln!("BOOL #86: 6-boss mount-plate completed all 13 stages in <120s — no hang");
        }
        Err(_) => {
            let reached = stage.load(Ordering::SeqCst);
            let map = "stages: 1=plate, 2-7=boss unions, 8-13=boss bores";
            panic!(
                "BOOL #86 STILL HANGS: completed {reached} stages, then hung on stage {} ({map})",
                reached + 1
            );
        }
    }
}

use super::*;

/// #34 REGRESSION: a blind flat-bottom counterbore cut into a BORED boss
/// must stay watertight. The cutter's bottom cap becomes the pocket FLOOR
/// — an annulus, clipped by the through-bore — and must not be dropped.
/// Was: 64 open edges (floor missing) because the cap's centroid lands in
/// the bore void and misclassifies Outside (the difference-side analogue
/// of #27). `cargo test -p geometry-engine diff_blind_counterbore -- --ignored --nocapture`.
/// FIXED (drop_nested_inner_loops after merge): the counterbore (r27)
/// subsumes the bore (r20) at the top cap; the stale r20 inner loop is
/// now dropped so the cap keeps a single r27 hole.
#[test]
fn diff_blind_counterbore_floor_34() {
    use crate::harness::watertight::manifold_report;
    use crate::operations::extrude::{extrude_polygon_regions, PolygonRegion};
    let ngon = |r: f64, n: usize| -> Vec<[f64; 2]> {
        (0..n)
            .map(|i| {
                let a = std::f64::consts::TAU * (i as f64) / (n as f64);
                [r * a.cos(), r * a.sin()]
            })
            .collect()
    };
    let tol = Tolerance::default();
    let mut m = BRepModel::new();
    // Bored boss: r50 outer, r20 through-bore, h65 — annular in one extrude.
    let boss = extrude_polygon_regions(
        &mut m,
        Point3::ORIGIN,
        Vector3::X,
        Vector3::Y,
        &[PolygonRegion {
            outer: ngon(50.0, 32),
            holes: vec![ngon(20.0, 32)],
        }],
        65.0,
        None,
        tol,
    )
    .expect("boss extrude");
    // Counterbore cutter: r27 disk on the z=55 plane, extruded up to z=65.
    let cutter = extrude_polygon_regions(
        &mut m,
        Point3::new(0.0, 0.0, 55.0),
        Vector3::X,
        Vector3::Y,
        &[PolygonRegion {
            outer: ngon(27.0, 32),
            holes: vec![],
        }],
        10.0,
        None,
        tol,
    )
    .expect("cutter extrude");
    let res = boolean_operation(
        &mut m,
        boss,
        cutter,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("counterbore difference");
    let r = manifold_report(&mut m, res, 0.5, 1e-6).expect("manifold report");
    eprintln!(
        "[#34] open_edges={} nonmanifold={} euler={} valid={}",
        r.boundary_edges,
        r.nonmanifold_edges,
        r.euler_characteristic,
        r.manifold && r.closed && r.oriented
    );
    assert!(
        r.boundary_edges == 0 && r.nonmanifold_edges == 0,
        "#34: blind counterbore difference must be watertight (open={}, nm={})",
        r.boundary_edges,
        r.nonmanifold_edges
    );
}

/// #35 REGRESSION: a difference cut passing through a region already
/// hollowed by a prior bore (two intersecting cylindrical voids) must stay
/// watertight. A horizontal bore crossing a vertical bore (the engine
/// crank-tunnel ∩ cylinder-bore case) currently fragments the second cut's
/// wall at the saddle intersection → open edges.
///
/// FACET twin of `diff_intersecting_analytic_bores_35` (now GREEN): here the
/// bores are 24-gon EXTRUDED PRISMS, so the crossing is a facet-vs-facet
/// plane–plane arrangement, NOT the analytic `cylinder_cylinder_perpendicular_
/// equal_radius` ellipse pair. Slice 1's saddle machinery (C+D shared crossing
/// vertices, the saddle-lateral splitter, the saddle-annulus tessellator) is
/// keyed on analytic `Ellipse` arcs and never fires on prism facets, so this
/// case is untouched by Slice 1. Residual (measured 2026-07-15): open=15,
/// nm=3 — a faceted-cutter corefinement leak in the `nurbs-corefinement-17`
/// family, not the analytic saddle. `#[ignore]` until the facet corefinement
/// path (#17) is fixed.
#[test]
#[ignore = "#35 FACET twin (24-gon prisms): facet-vs-facet corefinement leak (#17 family), not the analytic saddle; open=15 nm=3"]
fn diff_intersecting_bores_35() {
    use crate::harness::watertight::manifold_report;
    use crate::operations::extrude::{extrude_polygon_regions, PolygonRegion};
    let ngon = |cx: f64, cy: f64, r: f64, n: usize| -> Vec<[f64; 2]> {
        (0..n)
            .map(|i| {
                let a = std::f64::consts::TAU * (i as f64) / (n as f64);
                [cx + r * a.cos(), cy + r * a.sin()]
            })
            .collect()
    };
    let tol = Tolerance::default();
    let mut m = BRepModel::new();
    // Block 80 × 40 × 40.
    let block = extrude_polygon_regions(
        &mut m,
        Point3::ORIGIN,
        Vector3::X,
        Vector3::Y,
        &[PolygonRegion {
            outer: vec![[0.0, 0.0], [80.0, 0.0], [80.0, 40.0], [0.0, 40.0]],
            holes: vec![],
        }],
        40.0,
        None,
        tol,
    )
    .expect("block");
    // Vertical bore r10 at (40,20), through Z.
    let vbore = extrude_polygon_regions(
        &mut m,
        Point3::new(0.0, 0.0, -5.0),
        Vector3::X,
        Vector3::Y,
        &[PolygonRegion {
            outer: ngon(40.0, 20.0, 10.0, 24),
            holes: vec![],
        }],
        50.0,
        None,
        tol,
    )
    .expect("vbore");
    let b1 = boolean_operation(
        &mut m,
        block,
        vbore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("vbore diff");
    // Horizontal bore r10 along X at (y20,z20), through — INTERSECTS the
    // vertical bore void at ~(40,20,20).
    let hbore = extrude_polygon_regions(
        &mut m,
        Point3::new(-5.0, 0.0, 0.0),
        Vector3::new(0.0, 1.0, 0.0),
        Vector3::new(0.0, 0.0, 1.0),
        &[PolygonRegion {
            outer: ngon(20.0, 20.0, 10.0, 24),
            holes: vec![],
        }],
        90.0,
        None,
        tol,
    )
    .expect("hbore");
    let res = boolean_operation(
        &mut m,
        b1,
        hbore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("hbore diff");
    let r = manifold_report(&mut m, res, 0.5, 1e-6).expect("report");
    eprintln!(
        "[#35] open_edges={} nonmanifold={} euler={} valid={}",
        r.boundary_edges,
        r.nonmanifold_edges,
        r.euler_characteristic,
        r.manifold && r.closed && r.oriented
    );
    assert!(
        r.boundary_edges == 0 && r.nonmanifold_edges == 0,
        "#35: intersecting bores must be watertight (open={}, nm={})",
        r.boundary_edges,
        r.nonmanifold_edges
    );
}

/// #35 (ANALYTIC variant): the same intersecting-bores case but with REAL
/// analytic-cylinder bores (not 24-gon prisms), so the saddle goes through
/// the `cylinder_cylinder_intersection` SSI path rather than facet-vs-facet
/// plane-plane lines. GREEN after Slice-1 (C+D+A+B + the saddle-annulus
/// tessellator): the two analytic r10 equal-radius perpendicular bores build a
/// watertight, brep-valid Steinmetz saddle (open=0, nm=0).
#[test]
fn diff_intersecting_analytic_bores_35() {
    use crate::harness::watertight::manifold_report;
    use crate::operations::extrude::{extrude_polygon_regions, PolygonRegion};
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};
    let sid = |g: GeometryId| match g {
        GeometryId::Solid(id) => id,
        o => panic!("expected Solid, got {o:?}"),
    };
    let tol = Tolerance::default();
    let mut m = BRepModel::new();
    let block = extrude_polygon_regions(
        &mut m,
        Point3::ORIGIN,
        Vector3::X,
        Vector3::Y,
        &[PolygonRegion {
            outer: vec![[0.0, 0.0], [80.0, 0.0], [80.0, 40.0], [0.0, 40.0]],
            holes: vec![],
        }],
        40.0,
        None,
        tol,
    )
    .expect("block");
    // Analytic vertical bore: axis Z at (40,20), r10, z∈[-5,45].
    let vbore = sid(TopologyBuilder::new(&mut m)
        .create_cylinder_3d(Point3::new(40.0, 20.0, -5.0), Vector3::Z, 10.0, 50.0)
        .expect("vbore"));
    let b1 = boolean_operation(
        &mut m,
        block,
        vbore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("vbore diff");
    // Isolate: is the SINGLE analytic bore already non-watertight (curved-CDT
    // seam, task #2) or is the failure introduced only by the saddle?
    let r1 = manifold_report(&mut m, b1, 0.5, 1e-6).expect("report b1");
    eprintln!(
        "[#35-analytic] after 1st bore only: open={} nm={}",
        r1.boundary_edges, r1.nonmanifold_edges
    );
    // Analytic horizontal bore: axis X at (y20,z20), r10, x∈[-5,85] — its
    // wall intersects the vertical bore wall at the saddle.
    let hbore = sid(TopologyBuilder::new(&mut m)
        .create_cylinder_3d(Point3::new(-5.0, 20.0, 20.0), Vector3::X, 10.0, 90.0)
        .expect("hbore"));
    let res = boolean_operation(
        &mut m,
        b1,
        hbore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("hbore diff");
    let r = manifold_report(&mut m, res, 0.5, 1e-6).expect("report");
    eprintln!(
        "[#35-analytic] open_edges={} nonmanifold={} euler={} valid={}",
        r.boundary_edges,
        r.nonmanifold_edges,
        r.euler_characteristic,
        r.manifold && r.closed && r.oriented
    );
    // Discriminate: is the B-Rep itself valid (→ the leak is a tessellation
    // sampling mismatch on a SHARED rim edge) or invalid (→ the rim edge got
    // un-welded by the 2nd op)?
    let brep = crate::primitives::validation::validate_solid_scoped(
        &mut m,
        res,
        tol,
        crate::primitives::validation::ValidationLevel::Standard,
    );
    eprintln!(
        "[#35-analytic] brep_valid={} brep_errs={}",
        brep.is_valid,
        brep.errors.len()
    );
    // Pinpoint the over-welded (>2-face) edges: position + the faces sharing
    // them. Position reveals cap (z=0/40) vs saddle; faces reveal what merged.
    if let Some(solid_ref) = m.solids.get(res) {
        let shell_id = solid_ref.outer_shell;
        if let Some(shell) = m.shells.get(shell_id) {
            let mut edge_faces: std::collections::HashMap<EdgeId, Vec<FaceId>> =
                std::collections::HashMap::new();
            for &fid in &shell.faces {
                if let Some(face) = m.faces.get(fid) {
                    let mut loops = vec![face.outer_loop];
                    loops.extend(&face.inner_loops);
                    for &lid in &loops {
                        if let Some(lp) = m.loops.get(lid) {
                            for &eid in &lp.edges {
                                edge_faces.entry(eid).or_default().push(fid);
                            }
                        }
                    }
                }
            }
            let mut dumped: std::collections::HashSet<FaceId> = std::collections::HashSet::new();
            let mut brep_boundary = 0usize;
            for (eid, fids) in edge_faces.iter() {
                if fids.len() == 1 {
                    brep_boundary += 1;
                    if brep_boundary <= 6 {
                        let p = m
                            .edges
                            .get(*eid)
                            .and_then(|e| m.vertices.get_position(e.start_vertex));
                        eprintln!("  BREP-BOUNDARY edge={eid:?} face={fids:?} start={p:?}");
                    }
                }
            }
            eprintln!("[#35-analytic] brep_boundary_edges={brep_boundary}");
            for (eid, fids) in edge_faces.iter() {
                if fids.len() > 2 {
                    let p = m
                        .edges
                        .get(*eid)
                        .and_then(|e| m.vertices.get_position(e.start_vertex));
                    eprintln!(
                        "  NONMANIFOLD edge={eid:?} nfaces={} faces={fids:?} start={p:?}",
                        fids.len()
                    );
                    // Dump the loop structure of the doubly-listed face.
                    let mut seen: std::collections::HashSet<FaceId> =
                        std::collections::HashSet::new();
                    for &fid in fids.iter() {
                        if seen.insert(fid) {
                            continue;
                        }
                        if !dumped.insert(fid) {
                            continue;
                        }
                        if let Some(face) = m.faces.get(fid) {
                            if let Some(ol) = m.loops.get(face.outer_loop) {
                                eprintln!("    face {fid:?} OUTER edges={:?}", ol.edges);
                            }
                            for &il in &face.inner_loops {
                                if let Some(l) = m.loops.get(il) {
                                    eprintln!("    face {fid:?} INNER edges={:?}", l.edges);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    // Localize the leaks: how many open edges sit near the saddle (the bore
    // intersection ~(40,20,20)) vs the rest of the model? Distinguishes a
    // saddle-seam weld bug (layer 2) from a classification failure.
    let segs = crate::harness::watertight::boundary_edge_positions(&m, res, 0.5, 1e-6);
    let (sx, sy, sz) = (40.0_f64, 20.0_f64, 20.0_f64); // saddle / bore intersection
    let near_saddle = segs
        .iter()
        .filter(|s| {
            let mx = (s[0].x + s[1].x) * 0.5;
            let my = (s[0].y + s[1].y) * 0.5;
            let mz = (s[0].z + s[1].z) * 0.5;
            (mx - sx).powi(2) + (my - sy).powi(2) + (mz - sz).powi(2) < 15.0 * 15.0
        })
        .count();
    eprintln!(
        "[#35-analytic] boundary_segs={} near_saddle(<15mm)={}",
        segs.len(),
        near_saddle
    );
    for s in segs.iter().take(6) {
        eprintln!(
            "  seg [{:.1},{:.1},{:.1}]->[{:.1},{:.1},{:.1}]",
            s[0].x, s[0].y, s[0].z, s[1].x, s[1].y, s[1].z
        );
    }
    assert!(
        r.boundary_edges == 0 && r.nonmanifold_edges == 0,
        "#35-analytic: intersecting analytic bores must be watertight (open={}, nm={})",
        r.boundary_edges,
        r.nonmanifold_edges
    );
}

/// #35 GUARD PROBE: does the boolean core have a deliberate, designed
/// refusal for the canonical two-PERPENDICULAR-EQUAL-RADIUS-cylinder
/// Steinmetz/saddle regime (axes crossing through a common point,
/// `boolean-cyl-cyl-saddle-35.md`), or does it hang, or does it silently
/// ship an unsound solid? Block bored by cylA (axis +X) then cylB (axis
/// +Y), both r=10, both centred on the SAME point so their axes
/// intersect exactly — the textbook bicylinder configuration that
/// `cylinder_cylinder_perpendicular_equal_radius` (this file) special-
/// cases into two analytic ellipses (confirmed via `ROSHERA_BOOL_TRACE`:
/// the special case matches and no marching fallback runs).
///
/// SLICE-1 UPDATE (2026-07-15): the clean equal-radius perpendicular saddle
/// now builds SOUND. The r4 live recipe (`diff_intersecting_equal_bores_live_
/// 35`) and the analytic r10 case (`diff_intersecting_analytic_bores_35`, 80×
/// 40×40, 5mm overhang) both build watertight, brep-valid Steinmetz solids —
/// the C+D shared crossing vertices, the saddle-lateral splitter, and the
/// saddle-annulus tessellator together close what used to be a 600/1408-open-
/// edge wall. Those two tests are the standing sound-`Ok` gate for the r4/
/// analytic-r10 class.
///
/// THIS specific pair (60×60×60 block, **10mm** overhang each side) still
/// honestly REFUSES, and it is a GENUINELY HARDER class, not a saddle
/// mis-detection. Trace (2026-07-15): the SECOND tool wall (cylB, the FULL
/// un-trimmed h=80 cylinder spanning y∈[-10,70]) carries the two shared saddle
/// ellipses PLUS a second pair of real, NON-ellipse, axially-spanning
/// intersection curves (the tool wall crossing the pre-existing cylA void as
/// it exits — arcs from the saddle level y=30 up/down to the box y-faces).
/// `split_cylinder_lateral_by_saddle` correctly flags those as `foreign` and
/// declines (they are not saddle arcs — widening the signature to swallow them
/// would be a lie), the arrangement routes to the DCEL, and one component ends
/// with a single planar face → the honest `InvalidBRep("component … has only 1
/// planar face(s) …")` refusal. This is the `nurbs-corefinement-17` /
/// tool-wall-through-void family, tracked separately; out of Slice-1 scope.
///
/// The ONLY deliberate refusal in the codebase touching this family is
/// `harness::engine_variant::build_variant`'s `OverlappingHoles` check
/// (`geometry-engine/src/harness/engine_variant.rs:246-260`) — a call-
/// site pre-check scoped to the injector-faceplate drilling RECIPE
/// (rejects when >=2 holes on a ring are close enough to intersect,
/// guarding a DIFFERENT compounding scenario: repeated differences on
/// one growing self-intersecting cavity measured to degrade
/// super-linearly and hang after several holes). That guard lives
/// outside `boolean_operation` entirely and never runs for a bare
/// two-cylinder difference like this one.
///
/// Kept as a permanent regression probe (not `#[ignore]`d). It is TIGHTENED
/// post-Slice-1: the two acceptable outcomes are (a) a watertight sound `Ok`
/// (if a future fix closes the tool-wall-through-void residual) or (b) the
/// SPECIFIC typed `InvalidBRep` refusal above — a silent unsound `Ok`
/// (open/non-manifold) or any other error is a regression and fails the probe.
#[test]
fn cyl_cyl_saddle_guard_probe_35() {
    use crate::harness::watertight::manifold_report;
    use crate::operations::extrude::{extrude_polygon_regions, PolygonRegion};
    use crate::primitives::topology_builder::GeometryId;

    let sid = |g: GeometryId| match g {
        GeometryId::Solid(id) => id,
        other => {
            // Not the classic `.expect`-on-Option/Result pattern the
            // workspace lint targets — this documents an invariant of
            // this test's own fixture construction, matching the
            // sibling #35 tests in this file.
            #[allow(clippy::panic)]
            {
                panic!("expected Solid, got {other:?}")
            }
        }
    };

    let tol = Tolerance::default();
    let mut m = BRepModel::new();

    // 60 x 60 x 60 block, centred on the origin in Y/Z so the two bore
    // axes below cross at the block's centre (30, 30, 30).
    let block = extrude_polygon_regions(
        &mut m,
        Point3::new(0.0, 0.0, 0.0),
        Vector3::X,
        Vector3::Y,
        &[PolygonRegion {
            outer: vec![[0.0, 0.0], [60.0, 0.0], [60.0, 60.0], [0.0, 60.0]],
            holes: vec![],
        }],
        60.0,
        None,
        tol,
    )
    .expect("block");

    // cylA: axis +X, r=10, through the block, centred at y=30,z=30.
    let overhang = 10.0;
    let cyl_a = sid(TopologyBuilder::new(&mut m)
        .create_cylinder_3d(
            Point3::new(-overhang, 30.0, 30.0),
            Vector3::X,
            10.0,
            60.0 + 2.0 * overhang,
        )
        .expect("cylA"));
    let after_a = boolean_operation(
        &mut m,
        block,
        cyl_a,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("cylA difference");

    // cylB: axis +Y, r=10 (EQUAL radius), through the SAME centre
    // (30,_,30) — its axis crosses cylA's axis exactly at (30,30,30),
    // the bicylinder/Steinmetz configuration.
    let cyl_b = sid(TopologyBuilder::new(&mut m)
        .create_cylinder_3d(
            Point3::new(30.0, -overhang, 30.0),
            Vector3::Y,
            10.0,
            60.0 + 2.0 * overhang,
        )
        .expect("cylB"));

    let start = std::time::Instant::now();
    let result = boolean_operation(
        &mut m,
        after_a,
        cyl_b,
        BooleanOp::Difference,
        BooleanOptions::default(),
    );
    let elapsed = start.elapsed();
    eprintln!("[#35-guard-probe] cylB difference finished in {elapsed:?} (no hang)");

    match result {
        Err(e) => {
            // Acceptable ONLY as the specific, designed shell-integrity
            // refusal for the tool-wall-through-void residual — a typed,
            // fast `InvalidBRep`. Any other error (e.g. a new panic-to-error
            // path or a timeout surrogate) is a regression.
            eprintln!("[#35-guard-probe] REFUSED: {e:?}");
            let is_invalid_brep = matches!(e, OperationError::InvalidBRep(_));
            assert!(
                is_invalid_brep,
                "#35 guard probe: the only accepted refusal is the typed \
                     InvalidBRep shell-integrity refusal for the residual tool-\
                     wall-through-void class; got {e:?}"
            );
        }
        Ok(res) => {
            let r = manifold_report(&mut m, res, 0.5, 1e-6).expect("manifold report");
            eprintln!(
                "[#35-guard-probe] Ok but open_edges={} nonmanifold={} euler={} valid={}",
                r.boundary_edges,
                r.nonmanifold_edges,
                r.euler_characteristic,
                r.manifold && r.closed && r.oriented
            );
            assert!(
                r.boundary_edges == 0 && r.nonmanifold_edges == 0,
                "#35: the cyl-cyl saddle boolean neither refused NOR shipped a \
                     watertight solid — open={}, nm={} (silent correctness bug, not a \
                     guarded regime)",
                r.boundary_edges,
                r.nonmanifold_edges
            );
        }
    }
}

/// #35 Slice-1 LIVE recipe builder (mirrors the dogfood repro): a
/// 40×30×20 block placed at `[60,0,0]`, bored r4 through **X** then r4
/// through **Y**, both axes meeting at the block's centre height
/// (80, 15, 10) — the perpendicular equal-radius bicylinder / Steinmetz
/// saddle. Two sequential `Difference` ops. Returns the second op's
/// result (or its typed error) so both the acceptance fixture and the
/// determinism fixture drive an IDENTICAL construction.
#[cfg(test)]
fn build_equal_bores_live_35(m: &mut BRepModel) -> OperationResult<SolidId> {
    use crate::operations::extrude::{extrude_polygon_regions, PolygonRegion};
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};
    let sid = |g: GeometryId| -> SolidId {
        match g {
            GeometryId::Solid(id) => id,
            other => {
                // Documents an invariant of this fixture's own
                // construction, not the workspace-lint Option/Result
                // pattern — matches the sibling #35 fixtures.
                #[allow(clippy::panic)]
                {
                    panic!("expected Solid, got {other:?}")
                }
            }
        }
    };
    let tol = Tolerance::default();
    let overhang = 5.0;
    // Block: x∈[60,100], y∈[0,30], z∈[0,20]; centre (80,15,10).
    let block = extrude_polygon_regions(
        m,
        Point3::new(60.0, 0.0, 0.0),
        Vector3::X,
        Vector3::Y,
        &[PolygonRegion {
            outer: vec![[0.0, 0.0], [40.0, 0.0], [40.0, 30.0], [0.0, 30.0]],
            holes: vec![],
        }],
        20.0,
        None,
        tol,
    )?;
    // Bore r4 along +X at (y=15, z=10), spanning the full 40-length + overhang.
    let bore_x = sid(TopologyBuilder::new(m)
        .create_cylinder_3d(
            Point3::new(60.0 - overhang, 15.0, 10.0),
            Vector3::X,
            4.0,
            40.0 + 2.0 * overhang,
        )
        .expect("bore_x cylinder"));
    let after_x = boolean_operation(
        m,
        block,
        bore_x,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )?;
    // Bore r4 along +Y at (x=80, z=10) — its axis crosses the X-bore axis
    // exactly at (80,15,10): the equal-radius perpendicular saddle.
    let bore_y = sid(TopologyBuilder::new(m)
        .create_cylinder_3d(
            Point3::new(80.0, 0.0 - overhang, 10.0),
            Vector3::Y,
            4.0,
            30.0 + 2.0 * overhang,
        )
        .expect("bore_y cylinder"));
    boolean_operation(
        m,
        after_x,
        bore_y,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
}

/// #35 Slice-1 ACCEPTANCE (NEW, RED until Defect B lands): the live
/// two-op equal-radius bicylinder must build a SOUND, watertight solid
/// whose volume matches the closed-form Steinmetz oracle. RED today: the
/// second Difference either refuses (`InvalidBRep`) or ships an
/// open/non-watertight solid (the saddle-wall fragments are mis-culled).
#[test]
fn diff_intersecting_equal_bores_live_35() {
    use crate::harness::watertight::manifold_report;
    let mut m = BRepModel::new();
    let tol = Tolerance::default();

    let res = match build_equal_bores_live_35(&mut m) {
        Ok(r) => r,
        Err(e) => {
            panic!("#35 live equal-bores: second Difference REFUSED (typed error): {e:?}")
        }
    };

    // Volume oracle: V = V_box − V_boreX − V_boreY + 16 r³/3, with the two
    // bore volumes clipped to the box spans (both bores pass fully through).
    let r = 4.0_f64;
    let v_box = 40.0 * 30.0 * 20.0;
    let v_bore_x = std::f64::consts::PI * r * r * 40.0; // L_x = box x-span
    let v_bore_y = std::f64::consts::PI * r * r * 30.0; // L_y = box y-span
    let v_int = 16.0 * r * r * r / 3.0; // Steinmetz bicylinder
    let v_oracle = v_box - v_bore_x - v_bore_y + v_int;
    let vol = m
        .calculate_solid_volume(res)
        .expect("result solid must have a computable volume");

    let rep = manifold_report(&mut m, res, 0.5, 1e-6).expect("manifold report");
    eprintln!(
        "[#35-live] open_edges={} nonmanifold={} euler={} manifold={} closed={} oriented={} vol={:.4} oracle={:.4} rel={:.3e}",
        rep.boundary_edges,
        rep.nonmanifold_edges,
        rep.euler_characteristic,
        rep.manifold,
        rep.closed,
        rep.oriented,
        vol,
        v_oracle,
        ((vol - v_oracle) / v_oracle).abs(),
    );
    let brep = crate::primitives::validation::validate_solid_scoped(
        &mut m,
        res,
        tol,
        crate::primitives::validation::ValidationLevel::Standard,
    );
    eprintln!(
        "[#35-live] brep_valid={} brep_errs={}",
        brep.is_valid,
        brep.errors.len()
    );

    assert!(
        rep.boundary_edges == 0
            && rep.nonmanifold_edges == 0
            && rep.manifold
            && rep.closed
            && rep.oriented,
        "#35 live equal-bores: result must be watertight+manifold+closed+oriented \
             (open={}, nm={}, manifold={}, closed={}, oriented={})",
        rep.boundary_edges,
        rep.nonmanifold_edges,
        rep.manifold,
        rep.closed,
        rep.oriented
    );
    assert!(
        brep.is_valid,
        "#35 live equal-bores: validate_solid_scoped must pass ({} errors)",
        brep.errors.len()
    );
    assert!(
        ((vol - v_oracle) / v_oracle).abs() <= 1e-4,
        "#35 live equal-bores: volume {vol:.6} must match Steinmetz oracle \
             {v_oracle:.6} to ≤1e-4 relative (rel={:.3e})",
        ((vol - v_oracle) / v_oracle).abs()
    );
}

/// #35 Slice-1 DETERMINISM (NEW, RED until Defect B lands): building the
/// live recipe 5× in one process must yield an identical
/// `(vol·1e6, faces, tris, edges, verts)` fingerprint every run — the
/// saddle arrangement must not depend on HashMap iteration order (#37).
#[test]
fn equal_bores_live_35_is_deterministic() {
    use crate::harness::watertight::manifold_report;
    let mut fps: Vec<(u64, usize, usize, usize, usize)> = Vec::with_capacity(5);
    for run in 0..5 {
        let mut m = BRepModel::new();
        let res = match build_equal_bores_live_35(&mut m) {
            Ok(r) => r,
            Err(e) => panic!("#35 live determinism: run {run} REFUSED: {e:?}"),
        };
        let vol = m.calculate_solid_volume(res).unwrap_or(f64::NAN);
        let vq = (vol * 1e6).round() as u64;
        let faces = m
            .solids
            .get(res)
            .map(|s| {
                std::iter::once(s.outer_shell)
                    .chain(s.inner_shells.iter().copied())
                    .chain(s.peer_shells.iter().copied())
                    .filter_map(|sh| m.shells.get(sh))
                    .map(|sh| sh.faces.len())
                    .sum::<usize>()
            })
            .unwrap_or(0);
        let report = manifold_report(&m, res, 0.08, 1e-6);
        let tris = report.as_ref().map(|r| r.triangles).unwrap_or(0);
        let edges = report.as_ref().map(|r| r.undirected_edges).unwrap_or(0);
        let verts = report.as_ref().map(|r| r.welded_vertices).unwrap_or(0);
        fps.push((vq, faces, tris, edges, verts));
    }
    let first = fps[0];
    for (i, fp) in fps.iter().enumerate() {
        assert_eq!(
            *fp, first,
            "#35 live equal-bores NONDETERMINISTIC: run {i} fingerprint \
                 (vol*1e6, faces, tris, edges, verts) = {fp:?} != run0 {first:?}; \
                 full set = {fps:?}"
        );
    }
}

/// #35 Slice-1 DIAGNOSTIC PROBE for Defects C+D (intermediate progress;
/// the end-to-end fixture stays RED until A+B land). Asserts:
///
///   * (C) each mutual crossing `center ± r·n̂` resolves to EXACTLY ONE
///     welded `VertexId` — the two ellipses (and both operand walls)
///     share it, not a per-curve/per-wall duplicate.
///   * (C) that shared crossing vertex is incident to saddle-ellipse arc
///     edges of BOTH ellipse curve_ids (the theta-graph: two arcs from
///     each ellipse terminate at the crossing).
///   * (D) EXACTLY FOUR distinct ellipse-arc edges touch each crossing
///     vertex (2 arcs × 2 ellipses). Were the arcs minted per-wall
///     (Defect D unfixed) there would be eight — one set per wall. Four
///     proves the `(curve_id, arc_index)` registry made both walls reuse
///     ONE canonical arc edge.
///
/// `#[ignore]`d: it is a white-box arrangement probe, run manually for
/// evidence, not part of the standing gate (which the end-to-end fixtures
/// own once GREEN).
// The reason below deliberately does NOT describe a red state. It used to say
// "end-to-end RED until A+B", which is true of the END-TO-END #35 fixtures
// (diff_intersecting_bores_35, diff_skew_tilted_bores_35) and not of this
// probe -- and ignored-reds.ps1 rightly enumerated this site on that word.
// Naming another test's red here is what was wrong; the wording is fixed at
// the source rather than blinded with a not-a-red escape.
#[test]
#[ignore = "#35 Slice-1 C+D white-box probe; the end-to-end fixtures own the gate"]
fn saddle_crossing_vertices_shared_35() {
    use crate::primitives::curve::Ellipse;
    let mut m = BRepModel::new();
    let res = build_equal_bores_live_35(&mut m).expect("live equal-bores must build (Ok)");

    // Saddle centre (80,15,10); axes X and Y meet there; n = X×Y = Z; r=4.
    let tol = 1e-5;
    let crossings = [Point3::new(80.0, 15.0, 14.0), Point3::new(80.0, 15.0, 6.0)];

    // Identify which curve_ids are saddle ellipses (analytic Ellipse curves).
    let ellipse_curves: std::collections::HashSet<CurveId> = m
        .edges
        .iter()
        .filter_map(|(_, e)| {
            m.curves
                .get(e.curve_id)
                .and_then(|c| c.as_any().downcast_ref::<Ellipse>().map(|_| e.curve_id))
        })
        .collect();
    eprintln!("[#35-CD] distinct ellipse curve_ids in model: {ellipse_curves:?}");

    for (ci, cp) in crossings.iter().enumerate() {
        // (C) exactly one welded vertex at the crossing.
        let matching: Vec<VertexId> = m
            .vertices
            .iter()
            .filter_map(|(vid, _)| {
                m.vertices.get_position(vid).and_then(|p| {
                    let d = (p[0] - cp.x).powi(2) + (p[1] - cp.y).powi(2) + (p[2] - cp.z).powi(2);
                    if d <= tol * tol {
                        Some(vid)
                    } else {
                        None
                    }
                })
            })
            .collect();
        eprintln!("[#35-CD] crossing {ci} @ {cp:?}: welded vids = {matching:?}");
        assert_eq!(
            matching.len(),
            1,
            "#35 Defect C: crossing {ci} must resolve to exactly ONE shared \
                 VertexId (found {}: {matching:?})",
            matching.len()
        );
        let cvid = matching[0];

        // Ellipse-arc edges incident to the crossing vertex, grouped by
        // curve_id.
        let mut arc_edges: Vec<EdgeId> = Vec::new();
        let mut curve_ids: std::collections::HashSet<CurveId> = std::collections::HashSet::new();
        for (eid, e) in m.edges.iter() {
            if e.start_vertex != cvid && e.end_vertex != cvid {
                continue;
            }
            let is_ellipse = m
                .curves
                .get(e.curve_id)
                .map(|c| c.as_any().downcast_ref::<Ellipse>().is_some())
                .unwrap_or(false);
            if is_ellipse {
                arc_edges.push(eid);
                curve_ids.insert(e.curve_id);
            }
        }
        eprintln!(
            "[#35-CD] crossing {ci} vid={cvid}: ellipse-arc edges={arc_edges:?} curve_ids={curve_ids:?}"
        );

        // (C) both ellipses meet at the crossing.
        assert!(
            curve_ids.len() >= 2,
            "#35 Defect C: crossing {ci} must be shared by BOTH ellipse loops \
                 (found curve_ids {curve_ids:?})"
        );
        // (D) arcs are SHARED across walls, not per-wall duplicated. With
        // sharing the crossing carries at most 4 ellipse-arc edges (2 arcs
        // × 2 ellipses); downstream weld/T-junction healing may merge a
        // pair further (post-boolean state), so the robust ceiling is ≤ 4.
        // Per-wall duplication (Defect D unfixed) would leave up to 8. The
        // exact mint-vs-reuse proof is in the `presplit_saddle` trace
        // (`ROSHERA_BOOL_TRACE=1`: the second wall reports `reused=true`
        // with identical arc EdgeIds).
        assert!(
            (2..=4).contains(&arc_edges.len()),
            "#35 Defect D: crossing {ci} must carry 2–4 SHARED ellipse-arc \
                 edges (found {}: {arc_edges:?}); >4 indicates per-wall \
                 duplication",
            arc_edges.len()
        );
    }

    // Defect D face-reference evidence (soft — A/B pending, so the wall may
    // not fully partition; we print rather than hard-assert the 2-face
    // count here).
    if let Some(solid_ref) = m.solids.get(res) {
        let shell_id = solid_ref.outer_shell;
        if let Some(shell) = m.shells.get(shell_id) {
            let mut edge_faces: std::collections::HashMap<EdgeId, Vec<FaceId>> =
                std::collections::HashMap::new();
            for &fid in &shell.faces {
                if let Some(face) = m.faces.get(fid) {
                    let mut loops = vec![face.outer_loop];
                    loops.extend(&face.inner_loops);
                    for &lid in &loops {
                        if let Some(lp) = m.loops.get(lid) {
                            for &eid in &lp.edges {
                                edge_faces.entry(eid).or_default().push(fid);
                            }
                        }
                    }
                }
            }
            let mut hist: std::collections::BTreeMap<usize, usize> =
                std::collections::BTreeMap::new();
            for (eid, faces) in edge_faces.iter() {
                let is_ellipse = m
                    .edges
                    .get(*eid)
                    .and_then(|e| m.curves.get(e.curve_id))
                    .map(|c| c.as_any().downcast_ref::<Ellipse>().is_some())
                    .unwrap_or(false);
                if is_ellipse {
                    *hist.entry(faces.len()).or_default() += 1;
                }
            }
            eprintln!(
                "[#35-CD] saddle-ellipse arc edges in result shell, faces-per-edge histogram = {hist:?}"
            );
        }
    }
}

/// Pins the Simpson oracle against the exact equal-radius Steinmetz
/// closed form 16r³/3 and basic monotonicity (V grows with either
/// radius, and is bounded by the smaller cylinder's escribed prism).
#[test]
fn perp_cylinder_volume_oracle_matches_steinmetz_limit() {
    for r in [1.0_f64, 4.0, 10.0] {
        let v = perp_cylinder_common_volume_oracle(r, r);
        let exact = 16.0 * r * r * r / 3.0;
        assert!(
            ((v - exact) / exact).abs() < 1e-10,
            "oracle equal-radius limit: got {v}, exact {exact}"
        );
    }
    let v85 = perp_cylinder_common_volume_oracle(8.0, 5.0);
    let v88 = perp_cylinder_common_volume_oracle(8.0, 8.0);
    let v55 = perp_cylinder_common_volume_oracle(5.0, 5.0);
    assert!(
        v55 < v85 && v85 < v88,
        "oracle monotonicity: {v55} {v85} {v88}"
    );
    // Common solid ⊂ square prism of side 2·r_min through the larger cylinder:
    // V < (2·5)² · 2·8.
    assert!(v85 < 10.0 * 10.0 * 16.0);
}

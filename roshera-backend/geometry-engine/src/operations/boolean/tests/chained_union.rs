use super::*;

/// REGRESSION SPEC for #27 (chained-union B-Rep bug, 2026-06-13).
/// PRISM chained union faithful to the live csketch repro
/// (polygon→extrude prisms, all planar). A union whose operand is
/// itself a PRIOR boolean result leaves the composite's buried
/// interior faces: the 3-tier coaxial hub comes out with 135 B-Rep
/// faces / 61 non-manifold mesh edges / euler 34 / +7.6% volume
/// instead of a clean genus-0 solid. The identical FRESH pairwise
/// union (step1) is clean (68 faces, euler 2, valid) — so the
/// defect is the SECOND union's handling of the composite operand,
/// localized to the coplanar-imprint + classify path
/// (compute_face_intersections reports coplanar_curves_a=64,
/// coplanar_curves_b=0 — ZERO transverse curves — and the buried
/// regions classify Outside instead of Inside, so they are kept).
///
/// #27 REGRESSION TEST (fixed): chaining coaxial prism unions must
/// produce a valid closed manifold solid. Closed by the GWN classifier
/// (default-on) + the material interior-point fix for annular faces.
#[test]
fn prism_chain_diag_27() {
    use crate::harness::watertight::{manifold_report, mesh_volume};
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
    let extrude_disc = |model: &mut BRepModel, r: f64, h: f64| -> SolidId {
        extrude_polygon_regions(
            model,
            Point3::ORIGIN,
            Vector3::X,
            Vector3::Y,
            &[PolygonRegion {
                outer: ngon(r, 32),
                holes: vec![],
            }],
            h,
            None,
            tol,
        )
        .expect("prism extrude ok")
    };
    let face_count = |model: &BRepModel, sid: SolidId| -> usize {
        let mut n = 0;
        if let Some(solid) = model.solids.get(sid) {
            if let Some(shell) = model.shells.get(solid.outer_shell) {
                n += shell.face_count();
            }
            for &is in solid.inner_shells.iter().chain(solid.peer_shells.iter()) {
                if let Some(sh) = model.shells.get(is) {
                    n += sh.face_count();
                }
            }
        }
        n
    };
    let closed_form_vol = |model: &mut BRepModel, sid: SolidId| -> f64 {
        let Some(mut solid) = model.solids.get(sid).cloned() else {
            return f64::NAN;
        };
        solid
            .volume(
                &mut model.shells,
                &mut model.faces,
                &mut model.loops,
                &model.vertices,
                &model.edges,
                &model.surfaces,
                tol,
            )
            .unwrap_or(f64::NAN)
    };
    let chord = 0.5;
    let report = |model: &mut BRepModel, sid: SolidId, label: &str| {
        let cf = closed_form_vol(model, sid);
        let mv = mesh_volume(model, sid, chord).unwrap_or(f64::NAN);
        let fc = face_count(model, sid);
        let (nm, oe, eu, man) = manifold_report(model, sid, chord, 1e-6)
            .map(|r| {
                (
                    r.nonmanifold_edges,
                    r.boundary_edges,
                    r.euler_characteristic,
                    r.manifold && r.closed && r.oriented,
                )
            })
            .unwrap_or((9999, 9999, -999, false));
        eprintln!(
            "[#27] {label}: closed_form_vol={cf:.0} mesh_vol={mv:.0} brep_faces={fc} nonmanifold_edges={nm} open_edges={oe} euler={eu} valid_solid={man}"
        );
    };

    let mut m = BRepModel::new();
    let disc = extrude_disc(&mut m, 80.0, 12.0);
    let boss = extrude_disc(&mut m, 60.0, 36.0);
    let tower = extrude_disc(&mut m, 35.0, 60.0);
    let u1 = boolean_operation(
        &mut m,
        disc,
        boss,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .expect("u1 ok");
    report(&mut m, u1, "step1 disc∪boss (target ~509k)");
    let u2 = boolean_operation(
        &mut m,
        u1,
        tower,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .expect("u2 ok");
    report(&mut m, u2, "step2 ∪tower    (target ~601k)");

    // The spec: the chained union must be a valid closed manifold
    // solid. Fails today (the bug); the fix makes this pass and the
    // test is un-ignored.
    let valid = manifold_report(&mut m, u2, chord, 1e-6)
        .map(|r| r.manifold && r.closed && r.oriented)
        .unwrap_or(false);
    assert!(
        valid,
        "#27: chained prism union must be a valid manifold solid",
    );
}

// ---- Chained-union regression suite (#27 fix lock-in) --------------
//
// A single diagnostic case is not enough coverage for the fundamental
// fix (annular material interior-point + GWN classification). These
// assert the chained-union INVARIANT across configurations: a union
// whose operand is itself a prior boolean result must stay a valid
// closed manifold solid at EVERY step, since that composite carries
// annular faces that broke classification before the fix.

/// Coaxial regular-n-gon prism on z=0, centred at (cx, cy).
fn ngon_prism(model: &mut BRepModel, cx: f64, cy: f64, r: f64, h: f64, n: usize) -> SolidId {
    use crate::operations::extrude::{extrude_polygon_regions, PolygonRegion};
    let outer: Vec<[f64; 2]> = (0..n)
        .map(|i| {
            let a = std::f64::consts::TAU * (i as f64) / (n as f64);
            [cx + r * a.cos(), cy + r * a.sin()]
        })
        .collect();
    extrude_polygon_regions(
        model,
        Point3::ORIGIN,
        Vector3::X,
        Vector3::Y,
        &[PolygonRegion {
            outer,
            holes: vec![],
        }],
        h,
        None,
        Tolerance::default(),
    )
    .expect("prism extrude ok")
}

/// Chain-union `solids` left to right, asserting EVERY intermediate
/// result is a valid closed manifold solid. Returns the final solid.
fn assert_chained_union_valid(model: &mut BRepModel, solids: &[SolidId], label: &str) -> SolidId {
    use crate::harness::watertight::manifold_report;
    let chord = 0.5;
    let mut acc = solids[0];
    for (i, &next) in solids.iter().enumerate().skip(1) {
        acc = boolean_operation(
            model,
            acc,
            next,
            BooleanOp::Union,
            BooleanOptions::default(),
        )
        .expect("chained union step must succeed");
        let valid = manifold_report(model, acc, chord, 1e-6)
            .map(|r| r.manifold && r.closed && r.oriented)
            .unwrap_or(false);
        assert!(valid, "{label}: union step {i} produced an invalid solid");
    }
    acc
}

#[test]
fn chained_union_four_level_coaxial_stack() {
    use crate::harness::watertight::mesh_volume;
    let mut m = BRepModel::new();
    let s: Vec<SolidId> = [(90.0, 10.0), (70.0, 30.0), (50.0, 55.0), (30.0, 85.0)]
        .iter()
        .map(|&(r, h)| ngon_prism(&mut m, 0.0, 0.0, r, h, 32))
        .collect();
    let result = assert_chained_union_valid(&mut m, &s, "four-level coaxial stack");
    assert!(
        mesh_volume(&m, result, 0.5).unwrap_or(0.0) > 0.0,
        "four-level stack must enclose positive volume"
    );
}

/// #37 REGRESSION: a solid with a face that has a HOLE must validate.
/// Box B pierces box A's top face (interpenetration, not coincident
/// faces), so the union's top becomes an annulus — one inner loop
/// (R=1). The generalized Euler–Poincaré identity holds: V-E+F-R = 2.
/// The old naive check (V-E+F = 2) saw the raw count as 3 and FALSELY
/// rejected the solid, which in turn blocked any downstream
/// chamfer/fillet (their post-validation ran the same check). Closed by
/// the R-aware check in `validate_euler_characteristic_for_solid`.
#[test]
fn pierced_face_union_passes_euler_poincare_validation_37() {
    use crate::math::Matrix4;
    use crate::operations::transform::{transform_solid, TransformOptions};
    use crate::primitives::validation::{validate_model_enhanced, ValidationLevel};

    let mut m = BRepModel::new();
    let a = make_box(&mut m, (80.0, 80.0, 40.0)); // z ∈ [-20, 20]
    let b = make_box(&mut m, (30.0, 30.0, 60.0)); // z ∈ [-30, 30]
                                                  // Lift B so its bottom (-5) stays inside A but its top (55) pierces
                                                  // out through A's top face (20): interpenetration, one face-hole.
    transform_solid(
        &mut m,
        b,
        Matrix4::from_translation(&Vector3::new(0.0, 0.0, 25.0)),
        TransformOptions::default(),
    )
    .expect("translate B");
    let result = boolean_operation(&mut m, a, b, BooleanOp::Union, BooleanOptions::default())
        .expect("pierce union must succeed");

    let report = validate_model_enhanced(&m, Tolerance::default(), ValidationLevel::Standard);
    assert!(
        report.is_valid,
        "pierced-face union must validate under Euler–Poincaré (a face with a hole is \
             legal); errors: {:?}",
        report.errors
    );
    // Sanity: the result really does carry a face with an inner loop.
    let has_hole = m
        .solids
        .get(result)
        .and_then(|s| m.shells.get(s.outer_shell))
        .map(|sh| {
            sh.faces.iter().any(|&fid| {
                m.faces
                    .get(fid)
                    .map(|f| !f.inner_loops.is_empty())
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false);
    assert!(
        has_hole,
        "expected an annular (face-with-hole) top after the pierce"
    );
}

/// #33 REGRESSION (fixed): offset/partial-overlap chained union. Closed
/// by the world-space line-extent fix in create_line_intersection_curve —
/// wall∩wall (RuledSurface∩RuledSurface) transverse crossings no longer
/// truncate, so the overlap seam welds shut.
#[test]
fn chained_union_offset_overlapping_prisms() {
    // Non-coaxial: partial overlaps rather than nesting, so the
    // composite operand's annular/clipped faces differ from the
    // coaxial case.
    let mut m = BRepModel::new();
    let a = ngon_prism(&mut m, 0.0, 0.0, 40.0, 20.0, 24);
    let b = ngon_prism(&mut m, 30.0, 0.0, 40.0, 30.0, 24);
    let c = ngon_prism(&mut m, 15.0, 25.0, 40.0, 25.0, 24);
    assert_chained_union_valid(&mut m, &[a, b, c], "offset overlapping prisms");
}

#[test]
fn chained_union_stepped_hub_volume_is_accurate() {
    use crate::harness::watertight::mesh_volume;
    // The original #27 hub: assert not just validity but that the mesh
    // volume matches the analytic 32-gon stack within faceting tolerance.
    let mut m = BRepModel::new();
    let disc = ngon_prism(&mut m, 0.0, 0.0, 80.0, 12.0, 32);
    let boss = ngon_prism(&mut m, 0.0, 0.0, 60.0, 36.0, 32);
    let tower = ngon_prism(&mut m, 0.0, 0.0, 35.0, 60.0, 32);
    let result = assert_chained_union_valid(&mut m, &[disc, boss, tower], "stepped hub");
    // 32-gon area = (n/2)·r²·sin(2π/n) = 16·r²·sin(11.25°). The union
    // stacks: r80 over z0..12, r60 over z12..36, r35 over z36..60.
    let area = |r: f64| 16.0 * r * r * (std::f64::consts::TAU / 32.0).sin();
    let expected = area(80.0) * 12.0 + area(60.0) * 24.0 + area(35.0) * 24.0;
    let v = mesh_volume(&m, result, 0.5).unwrap_or(0.0);
    let rel = (v - expected).abs() / expected;
    assert!(
        rel < 0.02,
        "stepped hub volume {v:.0} vs expected {expected:.0} (rel {rel:.3})"
    );
}

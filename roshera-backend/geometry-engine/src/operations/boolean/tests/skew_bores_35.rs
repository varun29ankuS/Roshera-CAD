use super::*;

/// #35 Slice-3 volume oracle: common volume of the bore-Z cylinder
/// `(axis Z through (bx, by), radius r_z)` and a GENERAL tool cylinder
/// `(axis through t0 along unit d̂, radius r_t)` — skew/tilted axes, no
/// closed form. Integrates the tool-axis-aligned chord length through
/// the bore over the tool's cross-section disk:
///
///   V = ∬_{ρ ≤ r_t} len(ρ, θ) dA,   len = √Δ(ρ,θ)/A  (the same Levin
///   resolvent as the SSI producer, evaluated at interior radial ρ),
///
/// midpoint rule on a 1600×800 (θ, ρ) grid. Valid for FULL-PIERCING
/// configurations (Δ > 0 on the whole disk — the transversal regime the
/// Slice-3 fixtures exercise), where the integrand is smooth and the
/// midpoint error is ≪1e-5 relative.
#[cfg(test)]
fn skew_cylinder_common_volume_oracle(
    bore_axis_pt: Point3,
    r_z: f64,
    tool_pt: Point3,
    tool_dir: Vector3,
    r_t: f64,
) -> f64 {
    let d = tool_dir;
    // Tool cross-section frame ⟂ d̂.
    let seed = if d.x.abs() < 0.9 {
        Vector3::new(1.0, 0.0, 0.0)
    } else {
        Vector3::new(0.0, 1.0, 0.0)
    };
    #[allow(clippy::expect_used)] // fixed fixture frames are never degenerate
    let e1 = d.cross(&seed).normalize().expect("tool frame");
    let e2 = d.cross(&e1);
    let a_axis = Vector3::Z;
    let c = d.dot(&a_axis);
    let a_coef = 1.0 - c * c;
    let n_th = 1600usize;
    let n_r = 800usize;
    let mut acc = 0.0_f64;
    for it in 0..n_th {
        let th = std::f64::consts::TAU * (it as f64 + 0.5) / (n_th as f64);
        for ir in 0..n_r {
            let rho = r_t * (ir as f64 + 0.5) / (n_r as f64);
            let p = tool_pt + e1 * (rho * th.cos()) + e2 * (rho * th.sin());
            let q = p - bore_axis_pt;
            let b_coef = 2.0 * (q.dot(&d) - c * q.dot(&a_axis));
            let c_coef = q.dot(&q) - q.dot(&a_axis).powi(2) - r_z * r_z;
            let disc = b_coef * b_coef - 4.0 * a_coef * c_coef;
            if disc > 0.0 {
                acc += disc.sqrt() / a_coef * rho;
            }
        }
    }
    acc * (std::f64::consts::TAU / n_th as f64) * (r_t / n_r as f64)
}

/// Pins the skew oracle against the perpendicular intersecting-axes
/// closed form (they must agree in that limit).
#[test]
fn skew_volume_oracle_matches_perpendicular_limit() {
    let v_skew = skew_cylinder_common_volume_oracle(
        Point3::new(80.0, 15.0, 0.0),
        8.0,
        Point3::new(80.0, 15.0, 10.0),
        Vector3::X,
        5.0,
    );
    let v_perp = perp_cylinder_common_volume_oracle(8.0, 5.0);
    assert!(
        ((v_skew - v_perp) / v_perp).abs() < 1e-5,
        "skew oracle perpendicular limit: {v_skew} vs {v_perp}"
    );
}

/// #35 Slice-3 shared builder: block − bore(r_z, axis Z through the
/// block centre XY) − tool(r_t along `tool_dir` through `tool_pt`) —
/// GENERAL-POSITION cross-bores (skew and/or non-perpendicular axes).
/// Block: x∈[60,100], y∈[0,30], z∈[0,20].
#[cfg(test)]
fn build_skew_bores_35(
    m: &mut BRepModel,
    r_z: f64,
    r_t: f64,
    tool_start: Point3,
    tool_dir: Vector3,
    tool_len: f64,
) -> OperationResult<SolidId> {
    use crate::operations::extrude::{extrude_polygon_regions, PolygonRegion};
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};
    let sid = |g: GeometryId| -> SolidId {
        match g {
            GeometryId::Solid(id) => id,
            other => {
                // Fixture-construction invariant (matches sibling #35 fixtures).
                #[allow(clippy::panic)]
                {
                    panic!("expected Solid, got {other:?}")
                }
            }
        }
    };
    let tol = Tolerance::default();
    let overhang = 5.0;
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
    let bore_z = sid(TopologyBuilder::new(m)
        .create_cylinder_3d(
            Point3::new(80.0, 15.0, -overhang),
            Vector3::Z,
            r_z,
            20.0 + 2.0 * overhang,
        )
        .expect("bore_z cylinder"));
    let after_z = boolean_operation(
        m,
        block,
        bore_z,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )?;
    let tool = sid(TopologyBuilder::new(m)
        .create_cylinder_3d(tool_start, tool_dir, r_t, tool_len)
        .expect("tool cylinder"));
    boolean_operation(
        m,
        after_z,
        tool,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
}

/// #35 Slice-3 shared assertion body (mirrors the Slice-2 one; the tool
/// volume inside the block is `π r_t²·(span/|d̂·n̂_faces|)` — the slant
/// length between the two entry faces).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn assert_skew_bores_sound_35(
    label: &str,
    r_z: f64,
    r_t: f64,
    tool_start: Point3,
    tool_dir: Vector3,
    tool_len: f64,
    v_tool_in_block: f64,
    vol_bars: (f64, f64),
) {
    use crate::harness::watertight::manifold_report;
    let mut m = BRepModel::new();
    let tol = Tolerance::default();
    let res = match build_skew_bores_35(&mut m, r_z, r_t, tool_start, tool_dir, tool_len) {
        Ok(r) => r,
        Err(e) => panic!("#35 {label}: second Difference REFUSED (typed error): {e:?}"),
    };

    let v_box = 40.0 * 30.0 * 20.0;
    let v_bore_z = std::f64::consts::PI * r_z * r_z * 20.0;
    // Common-volume oracle needs a point on the tool axis: reconstruct
    // from the start point + direction.
    let v_common = skew_cylinder_common_volume_oracle(
        Point3::new(80.0, 15.0, 0.0),
        r_z,
        tool_start + tool_dir * (tool_len * 0.5),
        tool_dir,
        r_t,
    );
    let v_oracle = v_box - v_bore_z - v_tool_in_block + v_common;
    let vol = m
        .calculate_solid_volume(res)
        .expect("result solid must have a computable volume");
    let ultra = crate::tessellation::TessellationParams {
        max_angle_deviation: 0.005,
        chord_tolerance: 2e-5,
        min_segments: 16,
        max_segments: 800,
        ..crate::tessellation::TessellationParams::fine()
    };
    let vol_dense = m
        .solids
        .get(res)
        .map(|s| crate::tessellation::tessellate_solid(s, &m, &ultra))
        .map(|mesh| {
            let mut six_v = 0.0;
            for tri in &mesh.triangles {
                let p0 = mesh.vertices[tri[0] as usize].position;
                let p1 = mesh.vertices[tri[1] as usize].position;
                let p2 = mesh.vertices[tri[2] as usize].position;
                six_v += p0.dot(&p1.cross(&p2));
            }
            (six_v / 6.0).abs()
        })
        .expect("result solid must tessellate");

    let rep = manifold_report(&mut m, res, 0.5, 1e-6).expect("manifold report");
    eprintln!(
        "[#35-s3 {label}] open_edges={} nonmanifold={} euler={} manifold={} closed={} \
             oriented={} vol={:.4} vol_dense={:.4} oracle={:.4} rel={:.3e} rel_dense={:.3e}",
        rep.boundary_edges,
        rep.nonmanifold_edges,
        rep.euler_characteristic,
        rep.manifold,
        rep.closed,
        rep.oriented,
        vol,
        vol_dense,
        v_oracle,
        ((vol - v_oracle) / v_oracle).abs(),
        ((vol_dense - v_oracle) / v_oracle).abs(),
    );
    let brep = crate::primitives::validation::validate_solid_scoped(
        &mut m,
        res,
        tol,
        crate::primitives::validation::ValidationLevel::Standard,
    );
    eprintln!(
        "[#35-s3 {label}] brep_valid={} brep_errs={}",
        brep.is_valid,
        brep.errors.len()
    );
    assert!(
        rep.boundary_edges == 0
            && rep.nonmanifold_edges == 0
            && rep.manifold
            && rep.closed
            && rep.oriented,
        "#35 {label}: result must be watertight+manifold+closed+oriented \
             (open={}, nm={}, manifold={}, closed={}, oriented={})",
        rep.boundary_edges,
        rep.nonmanifold_edges,
        rep.manifold,
        rep.closed,
        rep.oriented
    );
    assert!(
        brep.is_valid,
        "#35 {label}: validate_solid_scoped must pass ({} errors)",
        brep.errors.len()
    );
    let (dense_bar, live_bar) = vol_bars;
    assert!(
        ((vol_dense - v_oracle) / v_oracle).abs() <= dense_bar,
        "#35 {label}: dense-mesh volume {vol_dense:.6} vs oracle {v_oracle:.6} \
             must be ≤{dense_bar:.0e} relative (rel={:.3e})",
        ((vol_dense - v_oracle) / v_oracle).abs()
    );
    assert!(
        ((vol - v_oracle) / v_oracle).abs() <= live_bar,
        "#35 {label}: live volume {vol:.6} vs oracle {v_oracle:.6} must be \
             ≤{live_bar:.0e} relative (rel={:.3e})",
        ((vol - v_oracle) / v_oracle).abs()
    );
}

/// #35 Slice-3 ACCEPTANCE (spec §4 Slice 3, two-component skew): bore r8
/// (axis Z) crossed by tool r5 along +Y whose axis is OFFSET 2 mm in X —
/// perpendicular but NON-INTERSECTING (skew) axes. Two quartic ovals in
/// general position; must build SOUND with the disk-integral oracle.
#[test]
fn diff_skew_perp_bores_35() {
    assert_skew_bores_sound_35(
        "skew-perp r8/r5 offset2",
        8.0,
        5.0,
        Point3::new(78.0, -5.0, 10.0),
        Vector3::Y,
        40.0,
        std::f64::consts::PI * 25.0 * 30.0,
        (1e-4, 5e-4),
    );
}

/// #35 Slice-3 (general position): tool r5 tilted 5° off +Y
/// (direction (0, cos5°, sin5°)) with its axis offset 2 mm in X from the
/// bore axis — NON-PERPENDICULAR and NON-INTERSECTING. The tool enters
/// the y-faces obliquely (elliptical entry rings) and its intersection
/// with the bore wall is a general-position quartic oval pair.
///
/// `#[ignore]`d with a verified diagnosis (2026-07-17): the QSIC quartic
/// machinery handles this pair (the SSI white-box below proves the
/// tilted-skew curves analytic and on-surface to 1e-9, and the bore-wall
/// window split fires correctly), but the TOOL's own oblique ENTRY
/// rings are broken upstream of #35: `plane_cylinder_intersection`'s
/// Ellipse cut edges arrive as 1-RADIAN SLIVERS (a `[0,1]` param range
/// stamped on the radian-parameterized `Ellipse` — graph evidence:
/// curve=23 arc θ 3.14→2.14, curve=24 arc θ 3.14→4.14), so the entry
/// rings never close and the tool wall cannot band-split (measured
/// signature: mass-props tessellation empty → "no computable volume").
/// This is the same mis-parameterization class the Slice-1 saddle
/// presplit documents for its own curves — an ellipse-imprint (#89
/// family) fix, orthogonal to the QSIC work. Un-ignore when oblique
/// plane×cylinder entry rings arrive whole.
#[test]
#[ignore = "#35 Slice-3 residual: oblique plane×cylinder entry rings arrive as 1-radian Ellipse slivers (#89 family, upstream of the QSIC machinery); quartic SSI itself proven by skew_cylinder_ssi_returns_analytic_quartic_35"]
fn diff_skew_tilted_bores_35() {
    let alpha = 5.0_f64.to_radians();
    let dir = Vector3::new(0.0, alpha.cos(), alpha.sin());
    // Axis passes through (78, 15, 10); start 20/cos α before y=0... use
    // y-span [−5, 35] along the axis: start at y=−5 ⇒ axis-parameter
    // −20/cos α from the mid point.
    let start = Point3::new(78.0, 15.0, 10.0) + dir * (-20.0 / alpha.cos());
    assert_skew_bores_sound_35(
        "skew-tilted r8/r5 5deg offset2",
        8.0,
        5.0,
        start,
        dir,
        40.0 / alpha.cos(),
        std::f64::consts::PI * 25.0 * (30.0 / alpha.cos()),
        (1e-4, 5e-4),
    );
}

/// #35 Slice-3 DETERMINISM: the skew-perp recipe 5× in one process.
#[test]
fn skew_bores_35_is_deterministic() {
    use crate::harness::watertight::manifold_report;
    let mut fps: Vec<(u64, usize, usize, usize, usize)> = Vec::with_capacity(5);
    for run in 0..5 {
        let mut m = BRepModel::new();
        let res = match build_skew_bores_35(
            &mut m,
            8.0,
            5.0,
            Point3::new(78.0, -5.0, 10.0),
            Vector3::Y,
            40.0,
        ) {
            Ok(r) => r,
            Err(e) => panic!("#35 s3 determinism: run {run} REFUSED: {e:?}"),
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
            "#35 s3 skew-bores NONDETERMINISTIC: run {i} fingerprint {fp:?} != run0 {first:?}; full set = {fps:?}"
        );
    }
}

/// #35 Slice-3 SSI WHITE-BOX: skew unequal pairs — perpendicular-offset
/// AND tilted general position — must return TWO analytic quartic ovals
/// lying on both surfaces to ≤1e-9 (the curve layer for the spec's
/// "two-component skew" class, independent of the entry-ring residual).
#[test]
fn skew_cylinder_ssi_returns_analytic_quartic_35() {
    use crate::primitives::surface::Cylinder;
    let tol = Tolerance::default();
    let alpha = 5.0_f64.to_radians();
    let tilted_dir = Vector3::new(0.0, alpha.cos(), alpha.sin());
    let cases: Vec<(&str, Point3, Vector3, f64)> = vec![
        ("skew-perp", Point3::new(78.0, -5.0, 10.0), Vector3::Y, 5.0),
        (
            "skew-tilted-5deg",
            Point3::new(78.0, 15.0, 10.0) + tilted_dir * -20.0,
            tilted_dir,
            5.0,
        ),
    ];
    for (label, b_origin, b_dir, r_b) in cases {
        let cyl_a = Cylinder::new_finite(Point3::new(80.0, 15.0, -5.0), Vector3::Z, 8.0, 30.0)
            .expect("cyl_a");
        let cyl_b = Cylinder::new_finite(b_origin, b_dir, r_b, 40.0).expect("cyl_b");
        let curves = cylinder_cylinder_intersection(&cyl_a, &cyl_b, &tol)
            .expect("skew cyl-cyl SSI must succeed");
        assert_eq!(
            curves.len(),
            2,
            "{label}: transversal cyl-cyl must yield exactly TWO quartic ovals, got {}",
            curves.len()
        );
        for (i, c) in curves.iter().enumerate() {
            assert_ne!(
                c.curve.type_name(),
                "NurbsCurve",
                "{label} oval {i}: must be analytic"
            );
            assert!(c.curve.is_closed(), "{label} oval {i}: must be closed");
            assert!(
                !c.crossings.is_empty(),
                "{label} oval {i}: must carry pre-split points"
            );
            let mut max_res = 0.0_f64;
            for k in 0..=512 {
                let t = k as f64 / 512.0;
                let p = c.curve.point_at(t).expect("eval");
                let da = {
                    let d = p - Point3::new(80.0, 15.0, -5.0);
                    let ax = d.dot(&Vector3::Z);
                    ((d - Vector3::Z * ax).magnitude() - 8.0).abs()
                };
                let db = {
                    let d = p - b_origin;
                    let ax = d.dot(&b_dir);
                    ((d - b_dir * ax).magnitude() - r_b).abs()
                };
                max_res = max_res.max(da).max(db);
            }
            assert!(
                max_res <= 1e-9,
                "{label} oval {i}: on-both-surfaces residual {max_res:.3e} must be ≤1e-9"
            );
        }
    }
}

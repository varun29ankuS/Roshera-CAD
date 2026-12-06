use super::*;

/// #35 Slice-2 shared builder: block − bore(r_z, axis Z) − bore(r_x,
/// axis X), both bores through the block centreline so their axes
/// intersect perpendicularly at the block centre — the UNEQUAL-radius
/// (r_z ≠ r_x) generalization of the Slice-1 Steinmetz saddle. The
/// intersection curve of the two bore walls is a genuine spatial
/// QUARTIC: two closed ovals (one where the smaller bore enters the
/// larger bore's void, one where it exits), NOT the two crossing
/// ellipses of the equal-radius degeneracy.
///
/// Block: x∈[60, 60+len_x], y∈[0, len_y], z∈[0, len_z]; centre
/// (60+len_x/2, len_y/2, len_z/2). Returns the second op's result (or
/// its typed error) so the acceptance, near-tangent and determinism
/// fixtures drive an identical construction.
#[cfg(test)]
fn build_unequal_bores_35(
    m: &mut BRepModel,
    r_z: f64,
    r_x: f64,
    (len_x, len_y, len_z): (f64, f64, f64),
) -> OperationResult<SolidId> {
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
    let (cx, cy, cz) = (60.0 + len_x * 0.5, len_y * 0.5, len_z * 0.5);
    let block = extrude_polygon_regions(
        m,
        Point3::new(60.0, 0.0, 0.0),
        Vector3::X,
        Vector3::Y,
        &[PolygonRegion {
            outer: vec![[0.0, 0.0], [len_x, 0.0], [len_x, len_y], [0.0, len_y]],
            holes: vec![],
        }],
        len_z,
        None,
        tol,
    )?;
    // Bore r_z along +Z through the centre, spanning the full height + overhang.
    let bore_z = sid(TopologyBuilder::new(m)
        .create_cylinder_3d(
            Point3::new(cx, cy, -overhang),
            Vector3::Z,
            r_z,
            len_z + 2.0 * overhang,
        )
        .expect("bore_z cylinder"));
    let after_z = boolean_operation(
        m,
        block,
        bore_z,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )?;
    // Bore r_x along +X through the centre — its axis crosses the Z-bore
    // axis exactly at the block centre: perpendicular UNEQUAL-radius
    // intersecting bores.
    let bore_x = sid(TopologyBuilder::new(m)
        .create_cylinder_3d(
            Point3::new(60.0 - overhang, cy, cz),
            Vector3::X,
            r_x,
            len_x + 2.0 * overhang,
        )
        .expect("bore_x cylinder"));
    boolean_operation(
        m,
        after_z,
        bore_x,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
}

/// #35 Slice-2 shared assertion body: the result must be SOUND
/// (watertight + manifold + closed + oriented + brep-valid) with volume
/// matching `V_box − V_boreZ − V_boreX + V_common` to ≤1e-4 relative,
/// where `V_common` is the unequal-radius Steinmetz oracle.
/// `vol_bars = (dense_bar, live_bar)`: relative volume tolerances for
/// the dense-mesh oracle check and the live `calculate_solid_volume`
/// path respectively. The r8/r5 acceptance holds the spec's 1e-4 on the
/// dense mesh; the near-tangent stress fixture carries measured, looser
/// bars — see its doc-comment for the forensic breakdown.
#[cfg(test)]
fn assert_unequal_bores_sound_35(
    label: &str,
    r_z: f64,
    r_x: f64,
    dims: (f64, f64, f64),
    vol_bars: (f64, f64),
) {
    use crate::harness::watertight::manifold_report;
    let (len_x, len_y, len_z) = dims;
    let mut m = BRepModel::new();
    let tol = Tolerance::default();
    let res = match build_unequal_bores_35(&mut m, r_z, r_x, dims) {
        Ok(r) => r,
        Err(e) => panic!("#35 {label}: second Difference REFUSED (typed error): {e:?}"),
    };

    let v_box = len_x * len_y * len_z;
    let v_bore_z = std::f64::consts::PI * r_z * r_z * len_z;
    let v_bore_x = std::f64::consts::PI * r_x * r_x * len_x;
    let v_common = perp_cylinder_common_volume_oracle(r_z, r_x);
    let v_oracle = v_box - v_bore_z - v_bore_x + v_common;
    let vol = m
        .calculate_solid_volume(res)
        .expect("result solid must have a computable volume");
    // Discretization-controlled volume: the live mass-props path
    // tessellates at `fine()` whose 200-segment cap leaves an
    // inscribed-facet deficit on an r8–r10 bore wall (measured: rel
    // 1.7e-4 at fine(), converging to 2.0e-5 at the denser mesh below —
    // pure faceting, biggest mover the CDT'd bore lateral). The TIGHT
    // 1e-4 oracle assertion therefore reads a mesh whose resolution is
    // sufficient for the bore radii under test; `calculate_solid_volume`
    // keeps a looser live-path sanity bound.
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
        "[#35-s2 {label}] open_edges={} nonmanifold={} euler={} manifold={} closed={} \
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
        "[#35-s2 {label}] brep_valid={} brep_errs={}",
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
        "#35 {label}: dense-mesh volume {vol_dense:.6} must match the \
             generalized-Steinmetz oracle {v_oracle:.6} to ≤{dense_bar:.0e} relative \
             (rel={:.3e})",
        ((vol_dense - v_oracle) / v_oracle).abs()
    );
    assert!(
        ((vol - v_oracle) / v_oracle).abs() <= live_bar,
        "#35 {label}: live mass-props volume {vol:.6} must stay within \
             {live_bar:.0e} of the oracle {v_oracle:.6} (fine()'s 200-segment cap \
             bounds this path for r8–r10 bores; rel={:.3e})",
        ((vol - v_oracle) / v_oracle).abs()
    );
}

/// #35 Slice-2 ACCEPTANCE (spec §4 Slice 2, RED until the Levin-pencil
/// quartic + band/oval splitters land): cross-drilled block with UNEQUAL
/// bores r8 (axis Z) and r5 (axis X) through a common centre must build
/// SOUND with the generalized-Steinmetz volume.
#[test]
fn diff_intersecting_unequal_bores_35() {
    // Dense-mesh oracle at the spec's 1e-4 (measured 2.2e-5); live
    // mass-props path at 5e-4 (measured 2.4e-4 — fine()'s 200-segment
    // cap faceting on the r8 bore wall, converges to 2e-5 when dense).
    assert_unequal_bores_sound_35("unequal r8/r5", 8.0, 5.0, (40.0, 30.0, 20.0), (1e-4, 5e-4));
}

/// #35 Slice-2/3 white-box FORENSIC PROBE (`#[ignore]`d, run manually —
/// this is the instrumented trail cited by the near-tangent fixture's
/// volume-bar disposition). On the near-tangent build it reports:
///
///   * open-mesh-segment localization by wall;
///   * mesh-volume chord convergence + per-face divergence contributions
///     at `fine()` vs a dense re-mesh (the residual is faceting iff the
///     total converges toward the oracle);
///   * ANALYTIC per-wall divergence truths (numeric integrals over the
///     exact trim domains) to pin a face whose trim deviates;
///   * unrolled-chart raster of the windowed bore wall vs the analytic
///     membership (bulge/gap cells), winding audit, radial-deviation
///     audit, area/moment split;
///   * curved-CDT boundary-projection audit (per-loop UV spans) for any
///     hole-carrying cylinder face.
#[test]
#[ignore = "#35 Slice-2/3 forensic probe (near-tangent build); run manually for evidence"]
fn unequal_bores_mesh_diag_35() {
    use crate::harness::watertight::boundary_edge_positions;
    let mut m = BRepModel::new();
    let res = build_unequal_bores_35(&mut m, 10.0, 9.99, (40.0, 44.0, 44.0))
        .expect("near-tangent bores must build (Ok)");
    let (r_z, r_x, cy, cz) = (10.0_f64, 9.99_f64, 22.0_f64, 22.0_f64);
    let segs = boundary_edge_positions(&m, res, 0.5, 1e-6);
    let (mut on_bore_z, mut on_tool_x, mut other) = (0usize, 0usize, 0usize);
    let mut other_samples: Vec<Point3> = Vec::new();
    for s in &segs {
        let mid = (s[0] + s[1]) * 0.5;
        let d_bore = (((mid.x - 80.0).powi(2) + (mid.y - cy).powi(2)).sqrt() - r_z).abs();
        let d_tool = (((mid.y - cy).powi(2) + (mid.z - cz).powi(2)).sqrt() - r_x).abs();
        if d_bore < 0.3 {
            on_bore_z += 1;
        } else if d_tool < 0.3 {
            on_tool_x += 1;
        } else {
            other += 1;
            if other_samples.len() < 8 {
                other_samples.push(mid);
            }
        }
    }
    eprintln!(
        "[#35-s2 diag] open segs={} | on bore-Z wall={} on tool-X wall={} other={} \
             other_samples={other_samples:?}",
        segs.len(),
        on_bore_z,
        on_tool_x,
        other
    );

    // Chord-convergence of the mesh volume vs the analytic oracle: pure
    // discretization converges toward the oracle as the chord tightens; a
    // geometry bug converges to the WRONG value.
    {
        use crate::harness::watertight::mesh_volume;
        let v_box = 40.0 * 44.0 * 44.0;
        let v_oracle = v_box
            - std::f64::consts::PI * r_z * r_z * 44.0
            - std::f64::consts::PI * r_x * r_x * 40.0
            + perp_cylinder_common_volume_oracle(r_z, r_x);
        for chord in [0.5_f64, 0.1, 0.02, 0.005] {
            if let Some(v) = mesh_volume(&m, res, chord) {
                eprintln!(
                    "[#35-s2 diag] chord={chord}: mesh_vol={v:.5} rel={:.3e}",
                    ((v - v_oracle) / v_oracle).abs()
                );
            }
        }
        let default_vol = m.calculate_solid_volume(res);
        eprintln!("[#35-s2 diag] calculate_solid_volume={default_vol:?} oracle={v_oracle:.5}");

        // Per-face divergence-theorem contribution at fine() so the
        // biggest-error face is identifiable.
        if let Some(solid_ref) = m.solids.get(res) {
            let mesh = crate::tessellation::tessellate_solid(
                solid_ref,
                &m,
                &crate::tessellation::TessellationParams::fine(),
            );
            let mut per_face: std::collections::BTreeMap<u32, (f64, usize)> =
                std::collections::BTreeMap::new();
            for (ti, tri) in mesh.triangles.iter().enumerate() {
                let fid = mesh.face_map.get(ti).copied().unwrap_or(u32::MAX);
                let p0 = mesh.vertices[tri[0] as usize].position;
                let p1 = mesh.vertices[tri[1] as usize].position;
                let p2 = mesh.vertices[tri[2] as usize].position;
                let c = per_face.entry(fid).or_insert((0.0, 0));
                c.0 += p0.dot(&p1.cross(&p2)) / 6.0;
                c.1 += 1;
            }
            let total: f64 = per_face.values().map(|v| v.0).sum();
            eprintln!("[#35-s2 diag] fine() total_vol={total:.5}");
            for (fid, (v, n)) in &per_face {
                eprintln!("[#35-s2 diag]   face={fid} tris={n} div_contrib={v:.5}");
            }

            // Ultra-dense re-mesh: per-face movement identifies the
            // face whose faceting carries the volume residual.
            let ultra = crate::tessellation::TessellationParams {
                max_angle_deviation: 0.005,
                chord_tolerance: 2e-5,
                min_segments: 16,
                max_segments: 800,
                ..crate::tessellation::TessellationParams::fine()
            };
            let mesh2 = crate::tessellation::tessellate_solid(solid_ref, &m, &ultra);
            let mut per_face2: std::collections::BTreeMap<u32, f64> =
                std::collections::BTreeMap::new();
            for (ti, tri) in mesh2.triangles.iter().enumerate() {
                let fid = mesh2.face_map.get(ti).copied().unwrap_or(u32::MAX);
                let p0 = mesh2.vertices[tri[0] as usize].position;
                let p1 = mesh2.vertices[tri[1] as usize].position;
                let p2 = mesh2.vertices[tri[2] as usize].position;
                *per_face2.entry(fid).or_insert(0.0) += p0.dot(&p1.cross(&p2)) / 6.0;
            }
            let total2: f64 = per_face2.values().sum();
            eprintln!(
                "[#35-s2 diag] ultra total_vol={total2:.5} rel={:.3e}",
                ((total2 - v_oracle) / v_oracle).abs()
            );

            // ANALYTIC per-face divergence truth for the two cylindrical
            // wall families, integrated numerically over the exact
            // intended trim domains. Mismatch vs the converged mesh
            // contribution pins the face whose TRIM is wrong.
            {
                let (bz_c, bz_r) = ((80.0, 22.0), 10.0); // bore-Z axis/radius
                let (tx_c, tx_r) = ((22.0, 22.0), 9.99); // tool-X axis (y,z)/radius
                                                         // Bore-Z wall, z∈[0,44], kept where OUTSIDE the tool.
                let n_u = 12000usize;
                let n_z = 6000usize;
                let mut acc = 0.0_f64;
                for iu in 0..n_u {
                    let u = std::f64::consts::TAU * (iu as f64 + 0.5) / (n_u as f64);
                    for iz in 0..n_z {
                        let z = 44.0 * (iz as f64 + 0.5) / (n_z as f64);
                        let y = bz_c.1 + bz_r * u.sin();
                        let in_tool = (y - tx_c.0).powi(2) + (z - tx_c.1).powi(2) < tx_r * tx_r;
                        if !in_tool {
                            // p·n̂ with n̂ = −radial (solid outward normal
                            // on a bore wall points toward the axis).
                            let p_dot_n = -(bz_c.0 * u.cos() + bz_c.1 * u.sin() + bz_r);
                            acc += p_dot_n;
                        }
                    }
                }
                let d_a = (std::f64::consts::TAU * bz_r / n_u as f64) * (44.0 / n_z as f64);
                eprintln!(
                    "[#35-s2 diag] ANALYTIC bore-Z wall contrib = {:.5}",
                    acc * d_a / 3.0
                );
                // Same integral EXCLUDING the isthmus corridors (kept
                // points within 0.12 of the tool wall): if THIS matches
                // the converged mesh, the mesh is missing the corridors.
                let mut acc_nc = 0.0_f64;
                let mut a_corr = 0.0_f64;
                for iu in 0..n_u {
                    let u = std::f64::consts::TAU * (iu as f64 + 0.5) / (n_u as f64);
                    for iz in 0..n_z {
                        let z = 44.0 * (iz as f64 + 0.5) / (n_z as f64);
                        let y = bz_c.1 + bz_r * u.sin();
                        let d_tool = ((y - tx_c.0).powi(2) + (z - tx_c.1).powi(2)).sqrt();
                        if d_tool >= tx_r {
                            let p_dot_n = -(bz_c.0 * u.cos() + bz_c.1 * u.sin() + bz_r);
                            if d_tool >= tx_r + 0.12 {
                                acc_nc += p_dot_n;
                            } else {
                                a_corr += 1.0;
                            }
                        }
                    }
                }
                eprintln!(
                    "[#35-s2 diag] ANALYTIC bore-Z wall SANS corridors = {:.5} (corridor area = {:.4})",
                    acc_nc * d_a / 3.0,
                    a_corr * d_a
                );
                // Tool-X wall, x∈[60,100], kept where OUTSIDE bore-Z.
                let mut acc_t = 0.0_f64;
                for iu in 0..n_u {
                    let u = std::f64::consts::TAU * (iu as f64 + 0.5) / (n_u as f64);
                    for ix in 0..n_z {
                        let x = 60.0 + 40.0 * (ix as f64 + 0.5) / (n_z as f64);
                        let y = tx_c.0 + tx_r * u.cos();
                        let z = tx_c.1 + tx_r * u.sin();
                        let in_bore = (x - bz_c.0).powi(2) + (y - bz_c.1).powi(2) < bz_r * bz_r;
                        if !in_bore {
                            // n̂ = −radial in the (y,z) plane.
                            let p_dot_n = -(tx_c.0 * u.cos() + tx_c.1 * u.sin() + tx_r);
                            acc_t += p_dot_n;
                        }
                    }
                }
                let d_a_t = (std::f64::consts::TAU * tx_r / n_u as f64) * (40.0 / n_z as f64);
                eprintln!(
                    "[#35-s2 diag] ANALYTIC tool-X wall contrib (both bands total) = {:.5}",
                    acc_t * d_a_t / 3.0
                );
            }

            // Chart rasterization diff for face 19: mesh coverage vs
            // intended membership (outside-tool) on the bore wall.
            {
                let (bz_c, bz_r) = ((80.0_f64, 22.0_f64), 10.0_f64);
                let (tx_c, tx_r) = ((22.0_f64, 22.0_f64), 9.99_f64);
                let nu = 1600usize;
                let nz = 800usize;
                let mut covered = vec![false; nu * nz];
                for (ti, tri) in mesh2.triangles.iter().enumerate() {
                    if mesh2.face_map.get(ti).copied() != Some(19) {
                        continue;
                    }
                    let uz = |i: usize| -> (f64, f64) {
                        let p = mesh2.vertices[tri[i] as usize].position;
                        (
                            (p.y - bz_c.1)
                                .atan2(p.x - bz_c.0)
                                .rem_euclid(std::f64::consts::TAU),
                            p.z,
                        )
                    };
                    let (u0, z0) = uz(0);
                    let (mut u1, z1) = uz(1);
                    let (mut u2, z2) = uz(2);
                    // Unwrap the triangle around its first vertex.
                    for u in [&mut u1, &mut u2] {
                        while *u - u0 > std::f64::consts::PI {
                            *u -= std::f64::consts::TAU;
                        }
                        while *u - u0 < -std::f64::consts::PI {
                            *u += std::f64::consts::TAU;
                        }
                    }
                    // Proper rasterization: cell centres inside the
                    // triangle over its (unwrapped) bbox.
                    let du_cell = std::f64::consts::TAU / nu as f64;
                    let dz_cell = 44.0 / nz as f64;
                    let (ulo, uhi) = (u0.min(u1).min(u2), u0.max(u1).max(u2));
                    let (zlo, zhi) = (z0.min(z1).min(z2), z0.max(z1).max(z2));
                    let iu_lo = (ulo / du_cell).floor() as i64 - 1;
                    let iu_hi = (uhi / du_cell).ceil() as i64 + 1;
                    let iz_lo = ((zlo / dz_cell).floor() as i64 - 1).max(0);
                    let iz_hi = ((zhi / dz_cell).ceil() as i64 + 1).min(nz as i64 - 1);
                    let det = (u1 - u0) * (z2 - z0) - (u2 - u0) * (z1 - z0);
                    if det.abs() < 1e-18 {
                        continue;
                    }
                    for giu in iu_lo..=iu_hi {
                        let uc = (giu as f64 + 0.5) * du_cell;
                        for giz in iz_lo..=iz_hi {
                            let zc = (giz as f64 + 0.5) * dz_cell;
                            let l1 = ((uc - u0) * (z2 - z0) - (u2 - u0) * (zc - z0)) / det;
                            let l2 = ((u1 - u0) * (zc - z0) - (uc - u0) * (z1 - z0)) / det;
                            let l0 = 1.0 - l1 - l2;
                            if l0 >= -0.02 && l1 >= -0.02 && l2 >= -0.02 {
                                let iu = (giu.rem_euclid(nu as i64)) as usize;
                                covered[iu * nz + giz as usize] = true;
                            }
                        }
                    }
                }
                let mut bulge = 0usize;
                let mut gap = 0usize;
                let mut bulge_samples: Vec<(f64, f64)> = Vec::new();
                let mut gap_samples: Vec<(f64, f64)> = Vec::new();
                for iu in 0..nu {
                    let u = std::f64::consts::TAU * (iu as f64 + 0.5) / nu as f64;
                    for iz in 0..nz {
                        let z = 44.0 * (iz as f64 + 0.5) / nz as f64;
                        let y = bz_c.1 + bz_r * u.sin();
                        let d_tool = ((y - tx_c.0).powi(2) + (z - tx_c.1).powi(2)).sqrt();
                        let kept = d_tool >= tx_r;
                        let cov = covered[iu * nz + iz];
                        // Skip cells within a band of the window boundary
                        // (rasterization noise).
                        if (d_tool - tx_r).abs() < 0.02 {
                            continue;
                        }
                        if cov && !kept {
                            bulge += 1;
                            if bulge_samples.len() < 6 {
                                bulge_samples.push((u, z));
                            }
                        } else if !cov && kept {
                            gap += 1;
                            if gap_samples.len() < 6 {
                                gap_samples.push((u, z));
                            }
                        }
                    }
                }
                let cell = (std::f64::consts::TAU * bz_r / nu as f64) * (44.0 / nz as f64);
                eprintln!(
                    "[#35-s2 diag] face19 raster: bulge_cells={bulge} (~{:.3} mm²) at {bulge_samples:?}; gap_cells={gap} (~{:.3} mm²) at {gap_samples:?}",
                    bulge as f64 * cell,
                    gap as f64 * cell
                );

                // Winding audit: chart-signed areas of face-19 triangles.
                // Overlapping reversed pairs hide from both the raster
                // and the directed-edge manifold check but corrupt the
                // divergence volume.
                let mut pos_area = 0.0_f64;
                let mut neg_area = 0.0_f64;
                let mut neg_count = 0usize;
                let mut neg_samples: Vec<(f64, f64)> = Vec::new();
                for (ti, tri) in mesh2.triangles.iter().enumerate() {
                    if mesh2.face_map.get(ti).copied() != Some(19) {
                        continue;
                    }
                    let uz = |i: usize| -> (f64, f64) {
                        let p = mesh2.vertices[tri[i] as usize].position;
                        (
                            (p.y - bz_c.1)
                                .atan2(p.x - bz_c.0)
                                .rem_euclid(std::f64::consts::TAU),
                            p.z,
                        )
                    };
                    let (u0, z0) = uz(0);
                    let (mut u1, z1) = uz(1);
                    let (mut u2, z2) = uz(2);
                    for u in [&mut u1, &mut u2] {
                        while *u - u0 > std::f64::consts::PI {
                            *u -= std::f64::consts::TAU;
                        }
                        while *u - u0 < -std::f64::consts::PI {
                            *u += std::f64::consts::TAU;
                        }
                    }
                    let a2 = ((u1 - u0) * (z2 - z0) - (u2 - u0) * (z1 - z0)) * bz_r * 0.5;
                    if a2 >= 0.0 {
                        pos_area += a2;
                    } else {
                        neg_area += a2;
                        neg_count += 1;
                        if neg_samples.len() < 6 {
                            neg_samples.push((0.5 * (u0 + u1), 0.5 * (z0 + z1)));
                        }
                    }
                }
                eprintln!(
                    "[#35-s2 diag] face19 winding: pos_area={pos_area:.4} neg_area={neg_area:.4} neg_tris={neg_count} at {neg_samples:?}"
                );

                // Radial-deviation audit: face-19 vertices off the r=10
                // bore surface displace the divergence integrand
                // directly.
                let mut seen_v: std::collections::HashSet<u32> = std::collections::HashSet::new();
                let mut worst = 0.0_f64;
                let mut worst_at = (0.0_f64, 0.0_f64);
                let mut sum_dev = 0.0_f64;
                let mut n_dev = 0usize;
                for (ti, tri) in mesh2.triangles.iter().enumerate() {
                    if mesh2.face_map.get(ti).copied() != Some(19) {
                        continue;
                    }
                    for &vi in tri {
                        if !seen_v.insert(vi) {
                            continue;
                        }
                        let p = mesh2.vertices[vi as usize].position;
                        let r = ((p.x - bz_c.0).powi(2) + (p.y - bz_c.1).powi(2)).sqrt();
                        let dev = r - bz_r;
                        sum_dev += dev;
                        n_dev += 1;
                        if dev.abs() > worst.abs() {
                            worst = dev;
                            worst_at = (
                                (p.y - bz_c.1)
                                    .atan2(p.x - bz_c.0)
                                    .rem_euclid(std::f64::consts::TAU),
                                p.z,
                            );
                        }
                    }
                }
                eprintln!(
                    "[#35-s2 diag] face19 radial dev: n={n_dev} mean={:.6} worst={worst:.6} at (u={:.4}, z={:.4})",
                    sum_dev / n_dev.max(1) as f64,
                    worst_at.0,
                    worst_at.1
                );

                // Split the divergence into area and angular-moment
                // terms: contrib = −(r·A + ∫c·radial dA)/3 for a wall
                // whose normals point at the axis. Compare each term
                // mesh-vs-analytic to see WHICH deviates.
                let mut mesh_area = 0.0_f64;
                let mut mesh_crad = 0.0_f64;
                for (ti, tri) in mesh2.triangles.iter().enumerate() {
                    if mesh2.face_map.get(ti).copied() != Some(19) {
                        continue;
                    }
                    let p0 = mesh2.vertices[tri[0] as usize].position;
                    let p1 = mesh2.vertices[tri[1] as usize].position;
                    let p2 = mesh2.vertices[tri[2] as usize].position;
                    let area = 0.5 * (p1 - p0).cross(&(p2 - p0)).magnitude();
                    let cen = (p0 + p1 + p2) * (1.0 / 3.0);
                    let rd = ((cen.x - bz_c.0).powi(2) + (cen.y - bz_c.1).powi(2)).sqrt();
                    let radial = ((cen.x - bz_c.0) / rd, (cen.y - bz_c.1) / rd);
                    mesh_area += area;
                    mesh_crad += (bz_c.0 * radial.0 + bz_c.1 * radial.1) * area;
                }
                let mut an_area = 0.0_f64;
                let mut an_crad = 0.0_f64;
                let n_u2 = 8000usize;
                let n_z2 = 4000usize;
                for iu in 0..n_u2 {
                    let u = std::f64::consts::TAU * (iu as f64 + 0.5) / (n_u2 as f64);
                    for iz in 0..n_z2 {
                        let z = 44.0 * (iz as f64 + 0.5) / (n_z2 as f64);
                        let y = bz_c.1 + bz_r * u.sin();
                        let in_tool = (y - tx_c.0).powi(2) + (z - tx_c.1).powi(2) < tx_r * tx_r;
                        if !in_tool {
                            an_area += 1.0;
                            an_crad += bz_c.0 * u.cos() + bz_c.1 * u.sin();
                        }
                    }
                }
                let da2 = (std::f64::consts::TAU * bz_r / n_u2 as f64) * (44.0 / n_z2 as f64);
                eprintln!(
                    "[#35-s2 diag] face19 split: mesh_area={mesh_area:.4} an_area={:.4} | mesh_crad={mesh_crad:.4} an_crad={:.4}",
                    an_area * da2,
                    an_crad * da2
                );
            }

            // Orientation forensics on the fine() mesh: weld vertices,
            // then report directed edges used ≥2 in the SAME direction
            // (winding conflicts), grouped by the face pairs involved.
            {
                let weld = 1e-6_f64;
                let key = |p: Point3| -> (i64, i64, i64) {
                    (
                        (p.x / weld).round() as i64,
                        (p.y / weld).round() as i64,
                        (p.z / weld).round() as i64,
                    )
                };
                let mut ids: std::collections::HashMap<(i64, i64, i64), u32> =
                    std::collections::HashMap::new();
                let mut wid: Vec<u32> = Vec::with_capacity(mesh.vertices.len());
                for v in &mesh.vertices {
                    let n = ids.len() as u32;
                    let id = *ids.entry(key(v.position)).or_insert(n);
                    wid.push(id);
                }
                let mut directed: std::collections::HashMap<(u32, u32), Vec<u32>> =
                    std::collections::HashMap::new();
                for (ti, tri) in mesh.triangles.iter().enumerate() {
                    let fid = mesh.face_map.get(ti).copied().unwrap_or(u32::MAX);
                    let (a, b, c) = (
                        wid[tri[0] as usize],
                        wid[tri[1] as usize],
                        wid[tri[2] as usize],
                    );
                    for (s, e) in [(a, b), (b, c), (c, a)] {
                        if s != e {
                            directed.entry((s, e)).or_default().push(fid);
                        }
                    }
                }
                let mut conflict_pairs: std::collections::BTreeMap<Vec<u32>, usize> =
                    std::collections::BTreeMap::new();
                for ((_s, _e), faces) in directed.iter() {
                    if faces.len() >= 2 {
                        let mut f = faces.clone();
                        f.sort_unstable();
                        f.dedup();
                        *conflict_pairs.entry(f).or_insert(0) += 1;
                    }
                }
                eprintln!("[#35-s2 diag] winding-conflict face groups: {conflict_pairs:?}");
            }

            // Hole-carrying-lateral forensics: project every cylinder
            // face with inner loops to UV exactly as curved-CDT does
            // and audit the polygon (span, signed area,
            // self-intersections, per-loop projection on failure).
            let forensic_targets: Vec<u32> = m
                .solids
                .get(res)
                .into_iter()
                .flat_map(|s| {
                    std::iter::once(s.outer_shell)
                        .chain(s.inner_shells.iter().copied())
                        .chain(s.peer_shells.iter().copied())
                })
                .filter_map(|sh| m.shells.get(sh))
                .flat_map(|sh| sh.faces.iter().copied())
                .filter(|&fid| {
                    m.faces
                        .get(fid)
                        .map(|f| {
                            !f.inner_loops.is_empty()
                                && m.surfaces
                                    .get(f.surface_id)
                                    .map(|s| s.type_name() == "Cylinder")
                                    .unwrap_or(false)
                        })
                        .unwrap_or(false)
                })
                .collect();
            for &fid in &forensic_targets {
                let Some(face) = m.faces.get(fid) else {
                    continue;
                };
                let Some(surface) = m.surfaces.get(face.surface_id) else {
                    continue;
                };
                let cache = crate::tessellation::edge_cache::EdgeSampleCache::new(
                    &crate::tessellation::TessellationParams::fine(),
                );
                match crate::tessellation::curved_cdt::run_boundary_projection(
                    face, &m, &cache, surface,
                ) {
                    Ok((outer, inners, bbox)) => {
                        let poly = &outer.points_uv;
                        let mut area = 0.0;
                        for i in 0..poly.len() {
                            let (x1, y1) = poly[i];
                            let (x2, y2) = poly[(i + 1) % poly.len()];
                            area += x1 * y2 - x2 * y1;
                        }
                        // Segment-pair self-intersection scan (O(n²), diag only).
                        let mut crossings = 0usize;
                        let n = poly.len();
                        for i in 0..n {
                            let (a, b) = (poly[i], poly[(i + 1) % n]);
                            for j in (i + 2)..n {
                                if i == 0 && j == n - 1 {
                                    continue;
                                }
                                let (c, d) = (poly[j], poly[(j + 1) % n]);
                                let cross = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| {
                                    (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
                                };
                                let d1 = cross(a, b, c);
                                let d2 = cross(a, b, d);
                                let d3 = cross(c, d, a);
                                let d4 = cross(c, d, b);
                                if d1 * d2 < 0.0 && d3 * d4 < 0.0 {
                                    crossings += 1;
                                    if crossings <= 5 {
                                        eprintln!(
                                            "[#35-s2 diag]   SELF-X seg{i} {a:?}-{b:?} × seg{j} {c:?}-{d:?}"
                                        );
                                    }
                                }
                            }
                        }
                        eprintln!(
                            "[#35-s2 diag] face={fid} outer: {} pts, signed_area/2={:.4}, bbox={bbox:?}, self_crossings={crossings}, inners={}",
                            poly.len(),
                            area * 0.5,
                            inners.len()
                        );
                        for (k, inn) in inners.iter().enumerate() {
                            let ip = &inn.points_uv;
                            let (mut ulo, mut uhi) = (f64::INFINITY, f64::NEG_INFINITY);
                            for &(u, _) in ip {
                                ulo = ulo.min(u);
                                uhi = uhi.max(u);
                            }
                            eprintln!(
                                "[#35-s2 diag]   inner {k}: {} pts, u∈[{ulo:.4},{uhi:.4}]",
                                ip.len()
                            );
                        }
                    }
                    Err(e) => {
                        eprintln!("[#35-s2 diag] face={fid} projection FAILED {e:?}");
                        // Per-loop projection to find WHICH loop fails.
                        for (li, lid) in std::iter::once(face.outer_loop)
                            .chain(face.inner_loops.iter().copied())
                            .enumerate()
                        {
                            let Some(lp) = m.loops.get(lid) else { continue };
                            match crate::tessellation::curved_cdt::project_loop_to_uv(
                                lp, &m, &cache, surface,
                            ) {
                                Ok(pl) => {
                                    let poly = &pl.points_uv;
                                    let mut area = 0.0;
                                    for i in 0..poly.len() {
                                        let (x1, y1) = poly[i];
                                        let (x2, y2) = poly[(i + 1) % poly.len()];
                                        area += x1 * y2 - x2 * y1;
                                    }
                                    let (mut ulo, mut uhi, mut vlo, mut vhi) = (
                                        f64::INFINITY,
                                        f64::NEG_INFINITY,
                                        f64::INFINITY,
                                        f64::NEG_INFINITY,
                                    );
                                    for &(u, v) in poly {
                                        ulo = ulo.min(u);
                                        uhi = uhi.max(u);
                                        vlo = vlo.min(v);
                                        vhi = vhi.max(v);
                                    }
                                    eprintln!(
                                        "[#35-s2 diag]   loop {li}: {} pts area/2={:.5} u∈[{ulo:.4},{uhi:.4}] v∈[{vlo:.4},{vhi:.4}]",
                                        poly.len(),
                                        area * 0.5
                                    );
                                }
                                Err(e2) => {
                                    eprintln!("[#35-s2 diag]   loop {li}: projection err {e2:?}")
                                }
                            }
                        }
                    }
                }
            }
            for (fid, v2) in &per_face2 {
                let v1 = per_face.get(fid).map(|c| c.0).unwrap_or(0.0);
                eprintln!(
                    "[#35-s2 diag]   face={fid} ultra={v2:.5} moved={:+.5}",
                    v2 - v1
                );
            }
        }
    }

    // Per-face loop anatomy of the result: surface kind + loop edge
    // counts + which loops carry quartic arcs.
    if let Some(solid_ref) = m.solids.get(res) {
        let shells: Vec<_> = std::iter::once(solid_ref.outer_shell)
            .chain(solid_ref.inner_shells.iter().copied())
            .chain(solid_ref.peer_shells.iter().copied())
            .collect();
        for sh in shells {
            let Some(shell) = m.shells.get(sh) else {
                continue;
            };
            for &fid in &shell.faces {
                let Some(face) = m.faces.get(fid) else {
                    continue;
                };
                let surf = m
                    .surfaces
                    .get(face.surface_id)
                    .map(|s| s.type_name())
                    .unwrap_or("?");
                let loop_info = |lid| -> (usize, usize) {
                    let Some(lp) = m.loops.get(lid) else {
                        return (0, 0);
                    };
                    let quartic = lp
                        .edges
                        .iter()
                        .filter(|&&eid| {
                            m.edges
                                .get(eid)
                                .and_then(|e| m.curves.get(e.curve_id))
                                .map(|c| {
                                    c.as_any()
                                        .downcast_ref::<crate::primitives::qsic_curve::QsicCurve>()
                                        .is_some()
                                })
                                .unwrap_or(false)
                        })
                        .count();
                    (lp.edges.len(), quartic)
                };
                let outer = loop_info(face.outer_loop);
                let inners: Vec<(usize, usize)> =
                    face.inner_loops.iter().map(|&l| loop_info(l)).collect();
                eprintln!(
                    "[#35-s2 diag] face={fid} surf={surf} outer(edges,quartic)={outer:?} inners={inners:?}"
                );
                // Bore-wall anatomy: dump ALL loops' edges in the
                // surface's own UV frame (u from closest_point) to see
                // where the seam sits relative to the window holes.
                if surf == "Cylinder" && !face.inner_loops.is_empty() {
                    for (li, lid) in std::iter::once(face.outer_loop)
                        .chain(face.inner_loops.iter().copied())
                        .enumerate()
                    {
                        let Some(lp) = m.loops.get(lid) else { continue };
                        eprintln!("[#35-s2 diag]  loop {li} (0=outer):");
                        for &eid in &lp.edges {
                            let Some(e) = m.edges.get(eid) else { continue };
                            let sp = m.vertices.get_position(e.start_vertex);
                            let ep = m.vertices.get_position(e.end_vertex);
                            let uv = |p: Option<[f64; 3]>| -> Option<(f64, f64)> {
                                let p = p?;
                                m.surfaces
                                    .get(face.surface_id)?
                                    .closest_point(
                                        &Point3::new(p[0], p[1], p[2]),
                                        Tolerance::default(),
                                    )
                                    .ok()
                            };
                            eprintln!(
                                "[#35-s2 diag]   outer e{eid} curve={} uv_s={:?} uv_e={:?}",
                                m.curves
                                    .get(e.curve_id)
                                    .map(|c| c.type_name())
                                    .unwrap_or("?"),
                                uv(sp),
                                uv(ep)
                            );
                        }
                    }
                }
            }
        }
    }
}

/// #35 Slice-2 NEAR-TANGENT (spec §4 Slice 2): r_z=10, r_x=9.99 — just
/// outside the equal-radius gate (|Δr| ≫ τ_weld), approaching the
/// figure-8 tangency boundary. The two quartic ovals pass within
/// 2√(r_z²−r_x²) ≈ 0.894 of each other — well above every weld band, so
/// the machinery must resolve them as SEPARATE loops and still build
/// sound. (The genuinely-degenerate figure-8 itself lives only AT
/// r_z = r_x, which the equal-radius Slice-1 path owns.)
///
/// Volume bars (measured, forensically dispositioned — see
/// `unequal_bores_mesh_diag_35` for the instrumented trail): the B-Rep
/// is EXACT (unrolled-chart raster of the windowed bore wall vs the
/// analytic membership: 0 bulge / 0 gap cells; signed chart area matches
/// the analytic kept-area to 1e-3 of 1968.6 mm²; every mesh vertex on
/// the surface to <1e-9). The residual (dense rel ≈2e-4, plateaued
/// 800→3000 segments) is curved-CDT MESH QUALITY: near the two giant
/// window boundaries (halfwidth ≈ 87.4°) the Steiner clearance culling
/// leaves chord strips whose sag does not shrink with the segment cap —
/// a tessellation-hardening follow-up, not a boolean-correctness gap.
#[test]
fn unequal_bores_near_tangent_35() {
    assert_unequal_bores_sound_35(
        "near-tangent r10/r9.99",
        10.0,
        9.99,
        (40.0, 44.0, 44.0),
        (5e-4, 5e-3),
    );
}

/// #35 Slice-2 DETERMINISM: building the r8/r5 recipe 5× in one process
/// must yield an identical `(vol·1e6, faces, tris, edges, verts)`
/// fingerprint every run (#37 HashMap-iteration class).
#[test]
fn unequal_bores_35_is_deterministic() {
    use crate::harness::watertight::manifold_report;
    let mut fps: Vec<(u64, usize, usize, usize, usize)> = Vec::with_capacity(5);
    for run in 0..5 {
        let mut m = BRepModel::new();
        let res = match build_unequal_bores_35(&mut m, 8.0, 5.0, (40.0, 30.0, 20.0)) {
            Ok(r) => r,
            Err(e) => panic!("#35 s2 determinism: run {run} REFUSED: {e:?}"),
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
            "#35 s2 unequal-bores NONDETERMINISTIC: run {i} fingerprint \
                 (vol*1e6, faces, tris, edges, verts) = {fp:?} != run0 {first:?}; \
                 full set = {fps:?}"
        );
    }
}

/// #35 Slice-2 SSI WHITE-BOX (spec §4 Slice 2 invariant "the quartic
/// curve is returned analytic"): `cylinder_cylinder_intersection` on two
/// perpendicular UNEQUAL-radius cylinders with intersecting axes must
/// return the TWO closed analytic quartic ovals (the Levin-pencil
/// branches), each lying on BOTH cylinders to ≤1e-9, each carrying its
/// pre-split points — NOT a marched `NurbsCurve` fit.
#[test]
fn unequal_perp_cylinder_ssi_returns_analytic_quartic_35() {
    use crate::primitives::surface::Cylinder;
    let tol = Tolerance::default();
    let cyl_a =
        Cylinder::new_finite(Point3::new(80.0, 15.0, -5.0), Vector3::Z, 8.0, 30.0).expect("cyl_a");
    let cyl_b =
        Cylinder::new_finite(Point3::new(55.0, 15.0, 10.0), Vector3::X, 5.0, 50.0).expect("cyl_b");
    let curves = cylinder_cylinder_intersection(&cyl_a, &cyl_b, &tol)
        .expect("unequal perpendicular cyl-cyl SSI must succeed");
    eprintln!(
        "[#35-s2 ssi] {} curve(s): {:?}",
        curves.len(),
        curves
            .iter()
            .map(|c| (c.curve.type_name(), c.curve.is_closed(), c.crossings.len()))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        curves.len(),
        2,
        "unequal perpendicular intersecting-axes cyl-cyl must yield exactly TWO \
             quartic ovals (entry + exit), got {}",
        curves.len()
    );
    for (i, c) in curves.iter().enumerate() {
        assert_ne!(
            c.curve.type_name(),
            "NurbsCurve",
            "oval {i}: the quartic must be ANALYTIC (Levin-pencil branch), not a \
                 marched NurbsCurve fit (#89 down-conversion)"
        );
        assert!(c.curve.is_closed(), "oval {i}: must be a CLOSED loop");
        assert!(
            !c.crossings.is_empty(),
            "oval {i}: must carry pre-split points so the arcs are shared \
                 across both operand walls (Defect C/D mechanism)"
        );
        // Curve-on-both-surfaces residuals: sample densely; every point
        // must lie on BOTH cylinder surfaces to ≤1e-9 (exact analytic
        // evaluation, far below τ_weld=1e-6).
        let mut max_res_a = 0.0_f64;
        let mut max_res_b = 0.0_f64;
        for k in 0..=512 {
            let t = k as f64 / 512.0;
            let p = c.curve.point_at(t).expect("quartic eval");
            let da = {
                let d = p - Point3::new(80.0, 15.0, -5.0);
                let ax = d.dot(&Vector3::Z);
                ((d - Vector3::Z * ax).magnitude() - 8.0).abs()
            };
            let db = {
                let d = p - Point3::new(55.0, 15.0, 10.0);
                let ax = d.dot(&Vector3::X);
                ((d - Vector3::X * ax).magnitude() - 5.0).abs()
            };
            max_res_a = max_res_a.max(da);
            max_res_b = max_res_b.max(db);
        }
        eprintln!(
            "[#35-s2 ssi] oval {i}: max residual on A = {max_res_a:.3e}, on B = {max_res_b:.3e}"
        );
        assert!(
            max_res_a <= 1e-9 && max_res_b <= 1e-9,
            "oval {i}: curve-on-both-surfaces residuals must be ≤1e-9 \
                 (got A={max_res_a:.3e}, B={max_res_b:.3e})"
        );
    }
}

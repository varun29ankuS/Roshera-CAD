use super::*;

/// #40 REGRESSION: differencing a faceted (RuledSurface-walled) cutter
/// from a solid that carries an ANALYTIC cylinder fillet face must NOT
/// fail with the spurious "Invalid surface types for plane-cylinder
/// intersection". The SSI dispatch classifies a flat RuledSurface as
/// Planar; `plane_cylinder_intersection` now identifies the cylinder by
/// downcast and accepts any planar surface as the plane.
#[test]
fn diff_faceted_cutter_against_fillet_cylinder_40() {
    use crate::operations::extrude::{extrude_polygon_regions, PolygonRegion};
    use crate::operations::fillet::{fillet_edges, FilletOptions, FilletType, PropagationMode};
    let tol = Tolerance::default();
    let mut m = BRepModel::new();
    let blk = make_box(&mut m, (80.0, 80.0, 40.0)); // centered: corners (±40,±40), z∈[-20,20]

    // Find a vertical edge (constant x,y; z spans) and fillet it → the
    // fillet emits an analytic Cylinder face at that corner.
    let edge_snapshot: Vec<(EdgeId, VertexId, VertexId)> = m
        .edges
        .iter()
        .map(|(id, e)| (id, e.start_vertex, e.end_vertex))
        .collect();
    let (vedge, cx, cy) = edge_snapshot
        .iter()
        .find_map(|&(id, sv, ev)| {
            let a = m.vertices.get_position(sv)?;
            let b = m.vertices.get_position(ev)?;
            if (a[2] - b[2]).abs() > 1.0 && (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6
            {
                Some((id, a[0], a[1]))
            } else {
                None
            }
        })
        .expect("box must have a vertical edge");
    fillet_edges(
        &mut m,
        blk,
        vec![vedge],
        FilletOptions {
            radius: 10.0,
            fillet_type: FilletType::Constant(10.0),
            propagation: PropagationMode::None,
            ..Default::default()
        },
    )
    .expect("fillet a vertical edge → analytic cylinder fillet face");

    // Faceted 16-gon cutter, inset toward the body so it overlaps the
    // fillet's cylinder face, spanning the full Z extent of the block.
    let ncx = cx * 0.8;
    let ncy = cy * 0.8;
    let outer: Vec<[f64; 2]> = (0..16)
        .map(|i| {
            let a = std::f64::consts::TAU * (i as f64) / 16.0;
            [ncx + 8.0 * a.cos(), ncy + 8.0 * a.sin()]
        })
        .collect();
    let cutter = extrude_polygon_regions(
        &mut m,
        Point3::new(0.0, 0.0, -25.0),
        Vector3::X,
        Vector3::Y,
        &[PolygonRegion {
            outer,
            holes: vec![],
        }],
        50.0,
        None,
        tol,
    )
    .expect("faceted cutter prism");

    // The cut must not hit the #40 SSI dispatch error. (Downstream
    // watertightness of a cutter-meets-fillet diff is its own concern;
    // this gate pins specifically that the plane∩cylinder routine
    // accepts a planar RuledSurface cutter facet.)
    if let Err(e) = boolean_operation(
        &mut m,
        blk,
        cutter,
        BooleanOp::Difference,
        BooleanOptions::default(),
    ) {
        let msg = format!("{e:?}");
        assert!(
            !msg.contains("Invalid surface types") && !msg.contains("neither surface downcasts"),
            "#40: plane∩cylinder SSI must accept a planar RuledSurface cutter facet; got: {msg}"
        );
    }
}

/// #24 REGRESSION: a round bore made by differencing an ANALYTIC cylinder
/// from a block must be watertight AND stay smooth — one analytic cylinder
/// wall face, not N planar facets (the axial-seam-lines symptom). A faceted
/// N-gon bore would add N side faces; an analytic bore keeps the count
/// small. Exposed live via POST /api/geometry/cylinder.
#[test]
fn analytic_cylinder_bore_is_smooth_and_watertight_24() {
    use crate::harness::watertight::manifold_report;
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};
    let mut m = BRepModel::new();
    let blk = make_box(&mut m, (80.0, 80.0, 40.0)); // z ∈ [-20, 20]
    let cyl = match TopologyBuilder::new(&mut m)
        .create_cylinder_3d(Point3::new(0.0, 0.0, -25.0), Vector3::Z, 15.0, 50.0)
        .expect("analytic cylinder")
    {
        GeometryId::Solid(id) => id,
        other => panic!("expected solid, got {other:?}"),
    };
    let res = boolean_operation(
        &mut m,
        blk,
        cyl,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("analytic-cylinder bore difference must succeed");
    let r = manifold_report(&mut m, res, 0.5, 1e-6).expect("manifold report");
    assert!(
        r.manifold && r.closed && r.oriented,
        "#24: analytic bore must be watertight (open={}, nm={})",
        r.boundary_edges,
        r.nonmanifold_edges
    );
    // Smooth, not faceted: a round through-hole adds ONE analytic cylinder
    // wall face. A 24-gon bore would push the face count past 24.
    let fcount = m
        .solids
        .get(res)
        .and_then(|s| m.shells.get(s.outer_shell))
        .map(|sh| sh.faces.len())
        .unwrap_or(0);
    assert!(
        fcount <= 10,
        "#24: analytic bore must stay smooth (≤10 faces, one cylinder wall); \
             got {fcount} — faceted?"
    );
}

/// #41 REGRESSION: a coaxial cylinder tube — outer cylinder r30 minus a
/// concentric inner cylinder r15 — must be watertight. The outer wall
/// (r30) is entirely OUTSIDE the r15 cutter and must be kept; the bug
/// drops it (600 open). Minimal isolation of the boss+coaxial-bore case.
#[test]
fn diff_coaxial_cylinder_tube_41() {
    use crate::harness::watertight::manifold_report;
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};
    let mut m = BRepModel::new();
    let outer = match TopologyBuilder::new(&mut m)
        .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 30.0, 40.0)
        .expect("outer cylinder")
    {
        GeometryId::Solid(id) => id,
        o => panic!("{o:?}"),
    };
    let inner = match TopologyBuilder::new(&mut m)
        .create_cylinder_3d(Point3::new(0.0, 0.0, -5.0), Vector3::Z, 15.0, 50.0)
        .expect("inner cylinder")
    {
        GeometryId::Solid(id) => id,
        o => panic!("{o:?}"),
    };
    let res = boolean_operation(
        &mut m,
        outer,
        inner,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("coaxial tube difference");
    let r = manifold_report(&mut m, res, 0.5, 1e-6).expect("manifold report");
    eprintln!("[#41] open={} nm={}", r.boundary_edges, r.nonmanifold_edges);
    assert!(
        r.boundary_edges == 0 && r.nonmanifold_edges == 0,
        "#41: coaxial tube must be watertight (open={}, nm={})",
        r.boundary_edges,
        r.nonmanifold_edges
    );
}

/// SSI-LEVEL harness for the cone×plane intersection (task #1 sub-step).
/// Independent of the full boolean stitch: it asserts that every point of
/// every curve `surface_surface_intersection` returns for a cone cut by a
/// plane lies on BOTH the plane AND the cone (a distance-to-true-surface
/// oracle), across the conic orientations:
///   * perpendicular (normal ∥ axis)  → circle,
///   * axial (plane contains the axis) → two generator lines  ← the #1
///     "radial-face+x" family,
///   * offset-parallel (normal ⊥ axis, offset) → hyperbola arc.
/// This LOCALIZES #1: the SSI arm is correct (this passes), so the
/// cone-radial conic-cut defect (`cone_radial_conic_cut_pin_1`) lives
/// DOWNSTREAM of the SSI — the cone lateral patch is dropped/mis-stitched
/// in split/classify, NOT because the intersection curve is missing or
/// wrong. Cone: apex origin, axis +Z, half-angle atan(0.5), frustum band
/// v∈[1,3] (base radius 0.5→1.5).
#[test]
fn cone_plane_ssi_points_lie_on_both_surfaces_1() {
    use crate::primitives::surface::Cone;

    let half_angle = 0.5_f64.atan();
    let k = half_angle.tan(); // 0.5
    let cone =
        Cone::truncated(Point3::ORIGIN, Vector3::Z, half_angle, 1.0, 3.0).expect("frustum cone");
    let tol = Tolerance::default();

    // (label, plane_point, plane_normal, min curves expected)
    let cases: [(&str, Point3, Vector3, usize); 3] = [
        (
            "perpendicular→circle",
            Point3::new(0.0, 0.0, 2.0),
            Vector3::Z,
            1,
        ),
        ("axial→two-lines", Point3::ORIGIN, Vector3::X, 2),
        (
            "offset-parallel→hyperbola",
            Point3::new(0.4, 0.0, 0.0),
            Vector3::X,
            1,
        ),
    ];

    for (label, p_pt, p_n, min_curves) in cases {
        let plane = Plane::new(p_pt, p_n, p_n.perpendicular()).expect("plane");
        let curves = surface_surface_intersection(&plane, &cone, &tol)
            .unwrap_or_else(|e| panic!("{label}: SSI errored: {e:?}"));
        assert!(
            curves.len() >= min_curves,
            "{label}: expected ≥{min_curves} curve(s), got {}",
            curves.len()
        );
        // In-plane direction ⊥ axis: the two generator lines of the axial
        // cut must straddle it (one on each side), i.e. the cut PARTITIONS
        // the cone's full angular range. If the SSI handed split_faces only
        // a one-sided cut, the missing inside strip would be the SSI's
        // fault; this proves it is NOT — the partition is complete, so the
        // dropped inside cone-lateral patch (#1) is purely downstream in
        // split_face_by_curves' UV arrangement.
        let m_hat = cone.axis.cross(&p_n);
        let mut side_min = f64::INFINITY;
        let mut side_max = f64::NEG_INFINITY;
        let mut n_pts = 0usize;
        for sic in &curves {
            let range = sic.curve.parameter_range();
            const N: usize = 24;
            let mid = sic
                .curve
                .point_at(0.5 * (range.start + range.end))
                .expect("curve mid");
            let side = (mid - cone.apex).dot(&m_hat);
            side_min = side_min.min(side);
            side_max = side_max.max(side);
            for i in 0..=N {
                let t = range.start + (range.end - range.start) * (i as f64 / N as f64);
                let p = sic.curve.point_at(t).expect("curve point");
                // On the plane: signed distance along the normal.
                let d_plane = (p - p_pt).dot(&p_n).abs();
                assert!(
                    d_plane < 1e-4,
                    "{label}: point {p:?} off plane by {d_plane:.2e}"
                );
                // On the cone: implicit residual (r − v·k)·cos(half_angle)
                // ≈ perpendicular distance to the cone surface.
                let w = p - cone.apex;
                let v = w.dot(&cone.axis);
                let radial = (w - cone.axis * v).magnitude();
                let d_cone = ((radial - v * k) * half_angle.cos()).abs();
                assert!(
                    d_cone < 1e-3,
                    "{label}: point {p:?} off cone by {d_cone:.2e} (v={v:.3} r={radial:.3})"
                );
                n_pts += 1;
            }
        }
        if label == "axial→two-lines" {
            assert!(
                side_min < -1e-6 && side_max > 1e-6,
                "axial cut must straddle the in-plane ⊥-axis direction \
                     (complete two-sided partition): side range [{side_min:.3},{side_max:.3}]"
            );
        }
        eprintln!(
            "[cone-plane SSI #1] {label}: {} curve(s), {n_pts} points all on both surfaces",
            curves.len()
        );
    }
}

/// ISOLATED SSI test (BOOL #7): the analytic cylinder×sphere arm. A coaxial
/// sphere (centre on the cylinder axis) cuts the lateral in circles ONLY
/// when rs > rc; rs ≤ rc is tangent/inside → no separating section. Verifies
/// every returned curve point lies on BOTH surfaces (distance oracle) and
/// the count is right per case. Cylinder: origin (0,0,-5), axis +Z, rc=5,
/// height [0,10] (z∈[-5,5]); sphere at origin.
#[test]
fn cylinder_sphere_ssi_arm_7() {
    use crate::primitives::surface::{Cylinder, Sphere};
    let tol = Tolerance::default();
    let cyl =
        Cylinder::new_finite(Point3::new(0.0, 0.0, -5.0), Vector3::Z, 5.0, 10.0).expect("cyl");
    // (rs, expected curve count)
    let cases: [(f64, usize); 3] = [
        (6.0, 2), // pokes through the wall → two transverse circles
        (5.0, 0), // tangent to the wall → no separating section
        (4.0, 0), // fully inside the wall → none
    ];
    for (rs, want) in cases {
        let sphere = Sphere::new(Point3::ORIGIN, rs).expect("sphere");
        let curves = surface_surface_intersection(&cyl, &sphere, &tol)
            .unwrap_or_else(|e| panic!("rs={rs}: SSI errored {e:?}"));
        assert_eq!(
            curves.len(),
            want,
            "rs={rs}: expected {want} circle(s), got {}",
            curves.len()
        );
        for sic in &curves {
            let range = sic.curve.parameter_range();
            for i in 0..=24 {
                let t = range.start + (range.end - range.start) * (i as f64 / 24.0);
                let p = sic.curve.point_at(t).expect("curve point");
                // On the cylinder lateral: radial distance from axis == rc.
                let rel = p - Point3::new(0.0, 0.0, -5.0);
                let radial = (rel - Vector3::Z * rel.dot(&Vector3::Z)).magnitude();
                assert!(
                    (radial - 5.0).abs() < 1e-6,
                    "rs={rs}: point {p:?} off cylinder (radial {radial})"
                );
                // On the sphere: distance from centre == rs.
                let dr = (p - Point3::ORIGIN).magnitude();
                assert!(
                    (dr - rs).abs() < 1e-6,
                    "rs={rs}: point {p:?} off sphere (dist {dr})"
                );
            }
        }
    }
}

/// GENERAL-POSITION cyl×sphere SSI WHITE-BOX (bool7 residual): an
/// OFF-AXIS sphere centre gives a genuine spatial quartic —
/// `surface_surface_intersection` must return it ANALYTIC (QsicCurve),
/// with on-both-surfaces residuals ≤1e-9 and 4 producer pre-split
/// crossings per loop; near-tangency must stay marcher-owned (#86
/// honesty fence, clearance margin = authority::TAU_COINCIDE).
///
/// RED baseline (pre-producer, recorded 2026-07-17, marching fallback):
///   * bite SSI (r5 cyl × r4 sphere at d≈6.58): marcher returned
///     0 curves — end-to-end the boolean then mis-treated the sphere as
///     FULLY ENCLOSED and silently subtracted a whole spherical void
///     (bite-7 fixture: open=0 closed=true brep_valid=true but
///     vol_dense rel 2.99e-1, live vol NaN — a clean-LOOKING wrong
///     solid);
///   * pierce e2e (drilled-ball-7, r3 bore × r8 sphere at d=2):
///     open=200, closed=false, brep_valid=false, vol rel 1.87e-2.
#[test]
fn cylinder_sphere_offaxis_ssi_returns_analytic_quartic_7() {
    use crate::primitives::qsic_curve::QsicCurve;
    use crate::primitives::surface::{Cylinder, Sphere};
    let tol = Tolerance::default();

    let on_surfaces_residual =
        |sic: &SurfaceIntersectionCurve, cyl: &Cylinder, sph: &Sphere| -> (f64, f64) {
            let mut max_c = 0.0_f64;
            let mut max_s = 0.0_f64;
            for i in 0..=512 {
                let t = i as f64 / 512.0;
                let p = sic.curve.point_at(t).expect("curve point");
                let rel = p - cyl.origin;
                let radial = (rel - cyl.axis * rel.dot(&cyl.axis)).magnitude();
                max_c = max_c.max((radial - cyl.radius).abs());
                max_s = max_s.max(((p - sph.center).magnitude() - sph.radius).abs());
            }
            (max_c, max_s)
        };

    // PARTIAL BITE: one analytic closed loop, 4 crossings.
    {
        let cyl =
            Cylinder::new_finite(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 5.0, 10.0).expect("cyl");
        let sph = Sphere::new(Point3::new(6.5, 1.0, 5.0), 4.0).expect("sphere");
        let curves = surface_surface_intersection(&cyl, &sph, &tol).expect("SSI");
        eprintln!(
            "[cyl-sphere SSI #7] bite: {} curve(s): {:?}",
            curves.len(),
            curves
                .iter()
                .map(|c| c.curve.type_name())
                .collect::<Vec<_>>()
        );
        assert_eq!(curves.len(), 1, "bite: expected ONE closed loop");
        let sic = &curves[0];
        assert!(
            sic.curve.as_any().downcast_ref::<QsicCurve>().is_some(),
            "bite: curve must be the analytic QsicCurve, got {}",
            sic.curve.type_name()
        );
        assert_eq!(sic.crossings.len(), 4, "bite: 4 pre-split crossings");
        let (rc_res, rs_res) = on_surfaces_residual(sic, &cyl, &sph);
        assert!(
            rc_res < 1.0e-9 && rs_res < 1.0e-9,
            "bite: residuals cyl={rc_res:.3e} sphere={rs_res:.3e}"
        );
    }

    // FULL PIERCE: two analytic closed ovals.
    {
        let cyl =
            Cylinder::new_finite(Point3::new(2.0, 0.0, -12.0), Vector3::Z, 3.0, 24.0).expect("cyl");
        let sph = Sphere::new(Point3::ORIGIN, 8.0).expect("sphere");
        // Operand order flipped vs the bite case to cover (Sphere, Cylinder).
        let curves = surface_surface_intersection(&sph, &cyl, &tol).expect("SSI");
        eprintln!(
            "[cyl-sphere SSI #7] pierce: {} curve(s): {:?}",
            curves.len(),
            curves
                .iter()
                .map(|c| c.curve.type_name())
                .collect::<Vec<_>>()
        );
        assert_eq!(curves.len(), 2, "pierce: expected TWO ovals");
        for (i, sic) in curves.iter().enumerate() {
            assert!(
                sic.curve.as_any().downcast_ref::<QsicCurve>().is_some(),
                "pierce oval {i}: curve must be the analytic QsicCurve, got {}",
                sic.curve.type_name()
            );
            assert_eq!(sic.crossings.len(), 4, "pierce oval {i}: 4 crossings");
            let (rc_res, rs_res) = on_surfaces_residual(sic, &cyl, &sph);
            assert!(
                rc_res < 1.0e-9 && rs_res < 1.0e-9,
                "pierce oval {i}: residuals cyl={rc_res:.3e} sphere={rs_res:.3e}"
            );
        }
    }

    // NEAR-TANGENCY (outer graze, clearance 1e-7 < TAU_COINCIDE = 1e-5):
    // must NOT be claimed analytically — marching keeps ownership.
    {
        let cyl =
            Cylinder::new_finite(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 5.0, 10.0).expect("cyl");
        let d = 6.5_f64;
        let sph = Sphere::new(Point3::new(d, 0.0, 5.0), (5.0 + d) - 1.0e-7).expect("sphere");
        let curves = surface_surface_intersection(&cyl, &sph, &tol).expect("SSI");
        eprintln!(
            "[cyl-sphere SSI #7] near-tangent: {} curve(s): {:?}",
            curves.len(),
            curves
                .iter()
                .map(|c| c.curve.type_name())
                .collect::<Vec<_>>()
        );
        for sic in &curves {
            assert!(
                sic.curve.as_any().downcast_ref::<QsicCurve>().is_none(),
                "near-tangency must stay marcher-owned (#86 fence), got analytic {}",
                sic.curve.type_name()
            );
        }
    }
}

/// ISOLATED SSI test (BOOL #7): the analytic cone×cylinder arm. A coaxial
/// cone meets the cylinder lateral in ONE circle where the cone radius equals
/// rc — but only when that circle is STRICTLY interior to both surfaces; a
/// rim-coincident circle (cone enclosed, or base rim == cap) → empty.
/// Cylinder: origin (0,0,0), axis +Z, rc=5, height 10 (z∈[0,10]).
#[test]
fn cone_cylinder_ssi_arm_7() {
    use crate::primitives::surface::{Cone, Cylinder};
    let tol = Tolerance::default();
    let cyl = Cylinder::new_finite(Point3::ORIGIN, Vector3::Z, 5.0, 10.0).expect("cyl");
    let axis_down = Vector3::new(0.0, 0.0, -1.0);
    // (label, half_angle, [bottom,top] from apex at (0,0,10), expected count)
    let cases: [(&str, f64, f64, f64, usize); 3] = [
        ("transverse", 0.8_f64.atan(), 0.0, 10.0, 1), // base r8 → v*=6.25 interior
        ("enclosed", 0.3_f64.atan(), 0.0, 10.0, 0),   // base r3 → v*=16.7 beyond
        ("rim-coincident", 1.0_f64.atan(), 0.0, 5.0, 0), // base r5 → v*=5=cv_hi
    ];
    for (label, ha, bot, top, want) in cases {
        let cone =
            Cone::truncated(Point3::new(0.0, 0.0, 10.0), axis_down, ha, bot, top).expect("cone");
        let curves = surface_surface_intersection(&cone, &cyl, &tol)
            .unwrap_or_else(|e| panic!("{label}: SSI errored {e:?}"));
        assert_eq!(
            curves.len(),
            want,
            "{label}: expected {want} circle(s), got {}",
            curves.len()
        );
        let k = ha.tan();
        for sic in &curves {
            let range = sic.curve.parameter_range();
            for i in 0..=24 {
                let t = range.start + (range.end - range.start) * (i as f64 / 24.0);
                let p = sic.curve.point_at(t).expect("pt");
                // On the cylinder: radial distance from the axis == rc.
                let rel_c = p - Point3::ORIGIN;
                let cyl_radial = (rel_c - Vector3::Z * rel_c.dot(&Vector3::Z)).magnitude();
                assert!(
                    (cyl_radial - 5.0).abs() < 1e-6,
                    "{label}: point {p:?} off cylinder (radial {cyl_radial})"
                );
                // On the cone: radial == v·tan(half_angle), v from apex.
                let rel = p - Point3::new(0.0, 0.0, 10.0);
                let v = rel.dot(&axis_down);
                let cone_radial = (rel - axis_down * v).magnitude();
                assert!(
                    (cone_radial - v * k).abs() < 1e-6,
                    "{label}: point {p:?} off cone (radial {cone_radial} vs {})",
                    v * k
                );
            }
        }
    }
}

/// ISOLATED SSI test (BOOL #7): the analytic cone×sphere arm. A coaxial
/// sphere meets the cone lateral where (v−s)²+(v·tanα)²=rs² → up to two
/// circles; each emitted only when strictly interior to the cone extent.
/// Cone: apex (0,0,10), axis −Z, base r5 at z=0 (half-angle atan(0.5)).
#[test]
fn cone_sphere_ssi_arm_7() {
    use crate::primitives::surface::{Cone, Sphere};
    let tol = Tolerance::default();
    let ha = 0.5_f64.atan();
    let k = ha.tan();
    let apex = Point3::new(0.0, 0.0, 10.0);
    let axis_down = Vector3::new(0.0, 0.0, -1.0);
    let cone = Cone::truncated(apex, axis_down, ha, 0.0, 10.0).expect("cone");
    // (label, sphere centre z, radius, expected count)
    let cases: [(&str, f64, f64, usize); 3] = [
        ("transverse", 0.0, 6.0, 1), // s=10: one root interior, other beyond base
        ("tip", 8.0, 3.0, 1),        // s=2: one positive interior root
        ("enclosed", 2.5, 1.5, 0),   // sphere inside the cone → no lateral crossing
    ];
    for (label, sz, sr, want) in cases {
        let sphere = Sphere::new(Point3::new(0.0, 0.0, sz), sr).expect("sphere");
        let curves = surface_surface_intersection(&cone, &sphere, &tol)
            .unwrap_or_else(|e| panic!("{label}: SSI errored {e:?}"));
        assert_eq!(
            curves.len(),
            want,
            "{label}: expected {want} circle(s), got {}",
            curves.len()
        );
        for sic in &curves {
            let range = sic.curve.parameter_range();
            for i in 0..=24 {
                let t = range.start + (range.end - range.start) * (i as f64 / 24.0);
                let p = sic.curve.point_at(t).expect("pt");
                let rel = p - apex;
                let v = rel.dot(&axis_down);
                let cone_radial = (rel - axis_down * v).magnitude();
                assert!(
                    (cone_radial - v * k).abs() < 1e-6,
                    "{label}: point {p:?} off cone"
                );
                let dr = (p - Point3::new(0.0, 0.0, sz)).magnitude();
                assert!(
                    (dr - sr).abs() < 1e-6,
                    "{label}: point {p:?} off sphere (dist {dr})"
                );
            }
        }
    }
}

/// Task #27 (cone-band winding) — a DIVERGENT frustum lateral (base radius >
/// top radius, so the base is the wide end FAR from the apex) must not have
/// its `split_cone_face_by_circles` band inverted.
///
/// The banding decomposes a cut cone lateral into axial frustum bands; each
/// band's OUTER loop must be the larger-radius rim (the annulus develops with
/// the apex at the origin, so the larger `v` is the outer boundary). The old
/// code made the smaller (apex-side) rim the outer loop, which is correct only
/// when the cone narrows away from the apex. For a divergent frustum unioned
/// to a convergent one at a coincident throat, that inverted the divergent
/// lateral, so its wide exit rim was traversed by the exit cap with the SAME
/// orientation and `validate_solid_scoped` rejected the solid (a real B-Rep
/// orientation defect, not a tessellation artifact). This is the lib-layer
/// mechanism guard for the `frustum_union_frustum_throat_27` integration RED.
#[test]
fn cone_band_divergent_frustum_orientation_27() {
    let mut m = BRepModel::new();
    // convergent: r6 @ z=-12 (throat) → r20 @ z=0
    let conv = expect_solid(
        TopologyBuilder::new(&mut m)
            .create_cone_3d(Point3::new(0.0, 0.0, -12.0), Vector3::Z, 6.0, 20.0, 12.0)
            .expect("convergent frustum"),
    );
    // divergent: r18 @ z=-30 (exit) → r6 @ z=-12 (throat, coincident)
    let div = expect_solid(
        TopologyBuilder::new(&mut m)
            .create_cone_3d(Point3::new(0.0, 0.0, -30.0), Vector3::Z, 18.0, 6.0, 18.0)
            .expect("divergent frustum"),
    );
    let res = boolean_operation(
        &mut m,
        conv,
        div,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .expect("nozzle union must succeed");
    let v = crate::primitives::validation::validate_solid_scoped(
        &mut m,
        res,
        Tolerance::default(),
        crate::primitives::validation::ValidationLevel::Standard,
    );
    assert!(
        v.is_valid,
        "divergent-frustum throat union must be orientation-valid, got errors: {:?}",
        v.errors
    );
}

// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A committed stand-in for the Volvo bracket (whose file is customer data
//! and stays out of git): `fixtures/revolved_profile_bands.step`, an annular
//! solid of revolution about +Z whose outer wall is three
//! `SURFACE_OF_REVOLUTION` faces -- a revolved LINE (r 4, z 0..3), a revolved
//! CIRCLE arc (centre r 4 z 5, radius 2, out to r 6) and a revolved cubic
//! B-spline (r 6 z 5 to r 3 z 9) -- between planar annuli, round a bore of
//! radius 1. The importer turns each into a kernel `SurfaceOfRevolution`; the
//! sheet draws with hidden lines, and rays through the part agree with
//! `classify_point` everywhere. Unrotated and turned.

use export_engine::ExportEngine;
use geometry_engine::drawing::{
    frame_for_drawing, standard_drawing_auto_with_options, ProjectionAngle,
};
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::{transform_solid, TransformOptions};
use geometry_engine::primitives::surface::SurfaceOfRevolution;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::queries::point::{classify_point, nearest_boundary, PointClass};

fn fixture_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("revolved_profile_bands.step")
}

fn turned() -> Matrix4 {
    Matrix4::rotation_axis(
        Point3::new(5.0, 5.0, 5.0),
        Vector3::new(0.3, -0.7, 0.5),
        0.83,
    )
    .expect("turn")
}

/// The fixture imported, its one solid moved by `pose`.
fn imported(pose: Matrix4) -> (BRepModel, u32) {
    let content = std::fs::read_to_string(fixture_path()).expect("the fixture is in the repo");
    let (mut model, _report) = ExportEngine::new()
        .import_step_content(&content, "revolved_profile_bands")
        .expect("imports");
    let solids: Vec<u32> = model.solids.iter().map(|(id, _)| id).collect();
    assert_eq!(solids.len(), 1, "one solid");
    let sid = solids[0];
    transform_solid(&mut model, sid, pose, TransformOptions::default()).expect("pose");
    (model, sid)
}

/// The kernel profile kind of every surface-of-revolution face.
fn revolution_profiles(model: &BRepModel) -> Vec<&'static str> {
    let mut kinds: Vec<&'static str> = model
        .faces
        .iter()
        .filter_map(|(_, f)| {
            model
                .surfaces
                .get(f.surface_id)?
                .as_any()
                .downcast_ref::<SurfaceOfRevolution>()
                .map(|r| r.profile_curve.type_name())
        })
        .collect();
    kinds.sort_unstable();
    kinds
}

#[test]
fn the_revolved_profile_fixture_draws_with_hidden_lines() {
    for (pose_name, pose) in [("unrotated", Matrix4::IDENTITY), ("turned", turned())] {
        let (mut model, sid) = imported(pose);
        let kinds = revolution_profiles(&model);
        println!("{pose_name}: revolution profiles {kinds:?}");
        assert_eq!(
            kinds.len(),
            3,
            "{pose_name}: three revolution faces: {kinds:?}"
        );
        for want in ["Line", "Circle", "NURBS"] {
            assert!(
                kinds.iter().any(|k| k.contains(want)),
                "{pose_name}: a revolved {want}: {kinds:?}"
            );
        }
        assert!(
            model.certify_solid(sid).is_sound(),
            "{pose_name}: the part is sound"
        );
        let _ = frame_for_drawing(&mut model, sid);
        let d = standard_drawing_auto_with_options(
            &model,
            sid,
            uuid::Uuid::nil(),
            ProjectionAngle::default(),
            None,
        )
        .unwrap_or_else(|e| panic!("{pose_name}: the sheet draws: {e}"));
        let visible: usize = d.views.iter().map(|v| v.polylines.len()).sum();
        let hidden: usize = d.views.iter().map(|v| v.hidden_polylines.len()).sum();
        let hidden_rims: usize = d.views.iter().map(|v| v.hidden_circles.len()).sum();
        println!(
            "{pose_name}: {} views, {visible} visible and {hidden} hidden polylines, \
             {hidden_rims} hidden circles, section {}",
            d.views.len(),
            !d.sections.is_empty()
        );
        assert!(d.views.len() >= 3, "{pose_name}: the standard views");
        assert!(
            hidden + hidden_rims > 0,
            "{pose_name}: the bore behind the walls is drawn hidden"
        );
    }
}

/// Ray parity (`raycast_all`, through the revolution faces' exact solve)
/// against `classify_point` (no ray) on a 12^3 grid of the part's box,
/// skipping points within 1e-3 of the boundary or that classify cannot
/// decide: they must agree everywhere and no ray may refuse.
#[test]
fn rays_through_the_revolved_profile_fixture_agree_with_classification() {
    for (pose_name, pose) in [("unrotated", Matrix4::IDENTITY), ("turned", turned())] {
        let (model, sid) = imported(pose);
        let bb = model.solid_world_bbox(sid).expect("box");
        let dir = Vector3::new(0.3141, 0.5926, 0.7413);
        let n = 12;
        let (mut checked, mut disagree, mut refused) = (0, 0, 0);
        let mut samples = Vec::new();
        for i in 0..n {
            for j in 0..n {
                for k in 0..n {
                    let f = |t: usize, a: f64, b: f64| a + (b - a) * (t as f64 + 0.37) / n as f64;
                    let p = Point3::new(
                        f(i, bb.min.x - 1.0, bb.max.x + 1.0),
                        f(j, bb.min.y - 1.0, bb.max.y + 1.0),
                        f(k, bb.min.z - 1.0, bb.max.z + 1.0),
                    );
                    if nearest_boundary(&model, sid, p).is_none_or(|nb| nb.distance < 1e-3) {
                        continue;
                    }
                    let truth = match classify_point(&model, sid, p, 1e-9) {
                        PointClass::Inside => true,
                        PointClass::Outside => false,
                        _ => continue,
                    };
                    checked += 1;
                    match geometry_engine::queries::raycast_all(&model, sid, p, dir) {
                        Ok(hits) => {
                            if (hits.len() % 2 == 1) != truth {
                                disagree += 1;
                                if samples.len() < 5 {
                                    samples.push(format!(
                                        "{p:?}: classify inside {truth}, {} crossings",
                                        hits.len()
                                    ));
                                }
                            }
                        }
                        Err(e) => {
                            refused += 1;
                            if samples.len() < 5 {
                                samples.push(format!("{p:?}: refused: {e}"));
                            }
                        }
                    }
                }
            }
        }
        println!(
            "{pose_name}: checked {checked}, disagree {disagree}, refused {refused} {samples:?}"
        );
        assert!(
            checked > 300,
            "{pose_name}: fixture: enough decided points ({checked})"
        );
        assert_eq!(
            (disagree, refused),
            (0, 0),
            "{pose_name}: rays and classification agree: {samples:?}"
        );
    }
}

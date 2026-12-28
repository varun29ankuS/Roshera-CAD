// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The customer demo part `volvo/import/linkage-bracket.step` (STEP ->
//! drawing, the Volvo demo) carries four SURFACE_OF_REVOLUTION faces, each
//! the revolution of a degree-6 B-spline profile. Its standard sheet -- the
//! drawing route's own path: squared to the part's frame, then the automatic
//! sheet with hidden lines and the section -- must draw. When rays refused
//! surfaces of revolution (S1 round 1), the hidden-line views refused and the
//! demo sheet did not draw at all.

use export_engine::ExportEngine;
use geometry_engine::drawing::{
    frame_for_drawing, standard_drawing_auto_with_options, ProjectionAngle,
};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::primitives::surface::SurfaceOfRevolution;
use geometry_engine::queries::point::{classify_point, nearest_boundary, PointClass};

fn bracket_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("volvo")
        .join("import")
        .join("linkage-bracket.step")
}

#[test]
#[ignore = "needs the customer part volvo/import/linkage-bracket.step, kept out of git; run with --ignored"]
fn the_linkage_bracket_demo_sheet_draws() {
    let content = std::fs::read_to_string(bracket_path()).expect("the demo part is in the repo");
    let (mut model, _report) = ExportEngine::new()
        .import_step_content(&content, "linkage-bracket")
        .expect("imports");
    let revolutions = model
        .faces
        .iter()
        .filter(|(_, f)| {
            model
                .surfaces
                .get(f.surface_id)
                .is_some_and(|s| s.as_any().is::<SurfaceOfRevolution>())
        })
        .count();
    println!("faces on a surface of revolution: {revolutions}");
    assert!(
        revolutions > 0,
        "fixture: the part carries revolution faces"
    );
    let solids: Vec<u32> = model.solids.iter().map(|(id, _)| id).collect();
    assert!(!solids.is_empty(), "the part imports as a solid");
    let mut fails = Vec::new();
    for sid in solids {
        let _ = frame_for_drawing(&mut model, sid);
        match standard_drawing_auto_with_options(
            &model,
            sid,
            uuid::Uuid::nil(),
            ProjectionAngle::default(),
            None,
        ) {
            Ok(d) => {
                let hidden: usize = d.views.iter().map(|v| v.hidden_polylines.len()).sum();
                let visible: usize = d.views.iter().map(|v| v.polylines.len()).sum();
                println!(
                    "solid {sid}: {} views, {visible} visible and {hidden} hidden polylines, \
                     section {}",
                    d.views.len(),
                    !d.sections.is_empty()
                );
                let length = |lines: &[geometry_engine::drawing::Polyline2d]| -> f64 {
                    lines
                        .iter()
                        .flat_map(|l| l.points.windows(2))
                        .map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt())
                        .sum()
                };
                let rims = |circles: &[geometry_engine::drawing::types::ProjectedCircle],
                            ellipses: &[geometry_engine::drawing::types::ProjectedEllipse]|
                 -> f64 {
                    let tau = std::f64::consts::TAU;
                    circles.iter().map(|c| tau * c.r).sum::<f64>()
                        + ellipses
                            .iter()
                            .map(|e| {
                                // Ramanujan's perimeter of the whole ellipse.
                                let (a, b) = (e.rx, e.ry);
                                std::f64::consts::PI
                                    * (3.0 * (a + b) - ((3.0 * a + b) * (a + 3.0 * b)).sqrt())
                            })
                            .sum::<f64>()
                };
                for (i, v) in d.views.iter().enumerate() {
                    println!(
                        "  view {i}: visible {} lines {:.3} long + {} circles/ellipses {:.3}, \
                         hidden {} lines {:.3} long + {} circles/ellipses {:.3}",
                        v.polylines.len(),
                        length(&v.polylines),
                        v.circles.len() + v.ellipses.len(),
                        rims(&v.circles, &v.ellipses),
                        v.hidden_polylines.len(),
                        length(&v.hidden_polylines),
                        v.hidden_circles.len() + v.hidden_ellipses.len(),
                        rims(&v.hidden_circles, &v.hidden_ellipses)
                    );
                }
            }
            Err(e) => {
                println!("solid {sid}: REFUSED: {e}");
                fails.push(format!("solid {sid}: {e}"));
            }
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// What the sheet's hidden lines rest on, checked on the part itself: ray
/// parity (`raycast_all`, through the revolution faces' exact profile solve)
/// against `classify_point` (the pseudonormal at the nearest boundary point,
/// no ray) over a 10^3 grid of the part's box, skipping points within 1e-3
/// of the boundary or that classify cannot decide. They must agree
/// everywhere.
#[test]
#[ignore = "needs the customer part volvo/import/linkage-bracket.step, kept out of git; run with --ignored"]
fn rays_through_the_linkage_bracket_agree_with_classification() {
    let content = std::fs::read_to_string(bracket_path()).expect("the demo part is in the repo");
    let (model, _report) = ExportEngine::new()
        .import_step_content(&content, "linkage-bracket")
        .expect("imports");
    let (sid, _) = model.solids.iter().next().expect("a solid");
    let bb = model.solid_world_bbox(sid).expect("box");
    let dir = Vector3::new(0.3141, 0.5926, 0.7413);
    let n = 10;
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
                let class = classify_point(&model, sid, p, 1e-9);
                let truth = match class {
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
                                    "{p:?}: classify {class:?}, {} crossings",
                                    hits.len()
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        refused += 1;
                        if samples.len() < 5 {
                            samples.push(format!("{p:?}: {e}"));
                        }
                    }
                }
            }
        }
    }
    println!("checked {checked}, disagree {disagree}, refused {refused} {samples:?}");
    assert!(
        checked > 300,
        "fixture: the grid reaches the part ({checked})"
    );
    assert!(disagree == 0 && refused == 0, "{samples:?}");
}

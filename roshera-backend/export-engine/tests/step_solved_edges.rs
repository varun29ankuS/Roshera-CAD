// Reason: integration-test crate -- panicking (unwrap/expect/assert/index) is
// the test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Edges no closed form holds (a ring's cut by a skew rod or another ring),
//! written to STEP: each goes out as a cubic within the 1e-7 mm the file
//! states as its uncertainty, not as 64 chords, and the part read back is a
//! sound solid of the same volume. In the native format it is written as what
//! it is, proved again on the way in, sound, and cut again.

use export_engine::formats::ros_snapshot::{BRepSnapshot, CurveData};
use export_engine::ExportEngine;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::{boolean_general, BooleanOp, BooleanOptions};
use geometry_engine::primitives::curve::ParameterRange;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use tempfile::TempDir;

/// The distance of `p` from a ring about `c` along the unit `a`.
fn off_ring(p: Point3, c: Point3, a: Vector3, big: f64, small: f64) -> f64 {
    let w = p - c;
    let h = w.dot(&a);
    (((w - a * h).magnitude() - big).hypot(h) - small).abs()
}

#[tokio::test]
async fn a_solved_edge_goes_out_within_the_files_uncertainty() {
    let unit = |v: Vector3| v * (1.0 / v.magnitude());
    let axis = unit(Vector3::new(0.2, 1.0, 0.3));
    let at = Point3::new(9.0, 0.3, 0.2);
    let mut wrong = Vec::new();
    for (name, rod) in [("rod", true), ("ring", false)] {
        for op in [
            BooleanOp::Union,
            BooleanOp::Difference,
            BooleanOp::Intersection,
        ] {
            let mut m = BRepModel::new();
            let solid = |g: GeometryId| match g {
                GeometryId::Solid(id) => id,
                other => panic!("expected a solid, got {other:?}"),
            };
            let a = solid(
                TopologyBuilder::new(&mut m)
                    .create_torus_3d(Point3::ORIGIN, Vector3::Z, 6.0, 2.0)
                    .unwrap(),
            );
            let b = solid(if rod {
                TopologyBuilder::new(&mut m)
                    .create_cylinder_3d(at - axis * 9.0, axis, 1.5, 18.0)
                    .unwrap()
            } else {
                TopologyBuilder::new(&mut m)
                    .create_torus_3d(at, axis, 3.0, 1.0)
                    .unwrap()
            });
            let id = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default()).unwrap();
            let want = m.calculate_solid_volume(id).unwrap();
            let mut solved = 0;
            for (edge, curve) in m
                .edges
                .iter()
                .map(|(_, e)| (e, m.curves.get(e.curve_id).unwrap()))
            {
                if curve.type_name() != "SolvedIntersectionBranch" {
                    continue;
                }
                let snapshot = BRepSnapshot::from_model(&m).unwrap();
                let index = m
                    .curves
                    .iter()
                    .position(|(c, _)| c == edge.curve_id)
                    .unwrap();
                let CurveData::Solved { fitted, .. } = &snapshot.curves[index].1 else {
                    wrong.push(format!(
                        "{name} {op:?}: a solved edge did not go out as one"
                    ));
                    continue;
                };
                let CurveData::Nurbs {
                    control_points,
                    weights,
                    knots,
                    degree,
                } = &**fitted
                else {
                    panic!("{name} {op:?}: a solved edge fitted by no cubic");
                };
                assert_eq!(*degree, 3);
                let spline = geometry_engine::primitives::curve::NurbsCurve::new(
                    3,
                    control_points
                        .iter()
                        .map(|p| Point3::new(p[0], p[1], p[2]))
                        .collect(),
                    weights.clone(),
                    knots.clone(),
                )
                .unwrap();
                use geometry_engine::primitives::curve::Curve;
                let r = spline.parameter_range();
                for k in 0..=2000 {
                    let p = spline
                        .point_at(r.start + (r.end - r.start) * k as f64 / 2000.0)
                        .unwrap();
                    let d = off_ring(p, Point3::ORIGIN, Vector3::Z, 6.0, 2.0);
                    let e = if rod {
                        ((p - at) - axis * (p - at).dot(&axis)).magnitude() - 1.5
                    } else {
                        off_ring(p, at, axis, 3.0, 1.0)
                    };
                    assert!(d.max(e.abs()) <= 1e-7, "{name} {op:?}: off by {d:e}, {e:e}");
                }
                solved += 1;
            }
            assert!(
                solved > 0 || !wrong.is_empty(),
                "{name} {op:?}: no solved edge"
            );
            // The native format, through its bytes.
            let bytes = serde_json::to_vec(&BRepSnapshot::from_model(&m).unwrap()).unwrap();
            let mut own = serde_json::from_slice::<BRepSnapshot>(&bytes)
                .unwrap()
                .to_model(export_engine::formats::Reading::NOW)
                .unwrap();
            let kept = own
                .curves
                .iter()
                .filter(|(_, c)| c.type_name() == "SolvedIntersectionBranch")
                .count();
            let written = m
                .curves
                .iter()
                .filter(|(_, c)| c.type_name() == "SolvedIntersectionBranch")
                .count();
            assert_eq!(kept, written, "{name} {op:?}: solved edges read back");
            // Nothing in the file is taken at its word: a station moved off the
            // surfaces, and the fitted spline is read instead.
            let mut moved = BRepSnapshot::from_model(&m).unwrap();
            for (_, c) in &mut moved.curves {
                if let CurveData::Solved { stations, .. } = c {
                    stations[1][0] += 1e-6;
                }
            }
            let moved = moved
                .to_model(export_engine::formats::Reading::NOW)
                .unwrap();
            assert!(moved
                .curves
                .iter()
                .all(|(_, c)| c.type_name() != "SolvedIntersectionBranch"));
            // Every edge runs over the same part of the same curve.
            for ((_, was), (_, is)) in m.edges.iter().zip(own.edges.iter()) {
                let (c, d) = (
                    m.curves.get(was.curve_id).unwrap(),
                    own.curves.get(is.curve_id).unwrap(),
                );
                for k in 0..=50 {
                    let at = |r: &ParameterRange| r.start + (r.end - r.start) * k as f64 / 50.0;
                    let off = c
                        .point_at(at(&was.param_range))
                        .unwrap()
                        .distance(&d.point_at(at(&is.param_range)).unwrap());
                    assert!(
                        off < 1e-12,
                        "{name} {op:?}: a {} edge {off:e} away",
                        c.type_name()
                    );
                }
            }
            // The solid it bounds is sound, of the same volume, and can be cut
            // again: sawn across its solved edges, the halves add up to it.
            let again = own.solids.iter().map(|(i, _)| i).last().unwrap();
            assert!(
                own.certify_solid(again).is_sound(),
                "{name} {op:?}: native, not sound"
            );
            let got = own.calculate_solid_volume(again).unwrap();
            assert!(
                (got / want - 1.0).abs() < 1e-12,
                "{name} {op:?}: native {got} for {want}"
            );
            let halves = [BooleanOp::Difference, BooleanOp::Intersection].map(|cut| {
                let mut own = serde_json::from_slice::<BRepSnapshot>(&bytes)
                    .unwrap()
                    .to_model(export_engine::formats::Reading::NOW)
                    .unwrap();
                let saw = solid(
                    TopologyBuilder::new(&mut own)
                        .create_cylinder_3d(Point3::new(27.0, 0.4, -20.0), Vector3::Z, 20.3, 40.0)
                        .unwrap(),
                );
                let id =
                    boolean_general::boolean(&mut own, again, saw, cut, BooleanOptions::default())
                        .unwrap_or_else(|e| panic!("{name} {op:?}: read back and cut: {e}"));
                own.calculate_solid_volume(id).unwrap()
            });
            let sum = halves[0] + halves[1];
            assert!(
                (sum / want - 1.0).abs() < 1e-9,
                "{name} {op:?}: {halves:?} for {want}"
            );
            let temp = TempDir::new().unwrap();
            let engine =
                ExportEngine::with_output_directory(temp.path().to_string_lossy().to_string());
            let file = engine.export_step_solids(&m, &[id], "part").await.unwrap();
            let text = std::fs::read_to_string(temp.path().join(file)).unwrap();
            let (mut back, _) = ExportEngine::new()
                .import_step_content(&text, "part")
                .unwrap();
            let ids: Vec<u32> = back.solids.iter().map(|(i, _)| i).collect();
            let sound = ids.iter().all(|&i| back.certify_solid(i).is_sound());
            let got: f64 = ids
                .iter()
                .map(|&i| back.calculate_solid_volume(i).unwrap())
                .sum();
            let rel = (got / want - 1.0).abs();
            eprintln!("{name} {op:?}: {solved} solved edges, {want} read back as {got} ({rel:.1e}), sound {sound}");
            if !sound || rel > 1e-7 {
                wrong.push(format!(
                    "{name} {op:?}: {want} read back as {got}, sound {sound}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

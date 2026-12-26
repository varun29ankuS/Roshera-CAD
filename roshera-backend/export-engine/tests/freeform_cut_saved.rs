// Reason: integration-test crate -- panicking (unwrap/expect/assert/index) is
// the test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A freeform face sawn and drilled, saved and opened again in both formats:
//! the part is sound, of the same volume, and can be cut again.

use export_engine::formats::ros_snapshot::BRepSnapshot;
use export_engine::formats::Reading;
use export_engine::ExportEngine;
use geometry_engine::math::nurbs::NurbsSurface;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::{boolean_general, BooleanOp, BooleanOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::GeneralNurbsSurface;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use tempfile::TempDir;

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// A block over `|x|, |y| <= 10`, `-5 <= z <= 5`, its flat top replaced by a
/// patch through the same four edges, pulled up in the middle.
fn bulged(m: &mut BRepModel) -> SolidId {
    let made = TopologyBuilder::new(m).create_box_3d(20.0, 20.0, 10.0);
    let id = solid(made.unwrap());
    let point = |i: usize, j: usize| {
        let up = if (i, j) == (1, 1) { 6.0 } else { 0.0 };
        Point3::new(10.0 * (i as f64 - 1.0), 10.0 * (j as f64 - 1.0), 5.0 + up)
    };
    let net = (0..3).map(|i| (0..3).map(|j| point(i, j)).collect());
    let k = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let ones = vec![vec![1.0; 3]; 3];
    let nurbs = NurbsSurface::new(net.collect(), ones, k.clone(), k, 2, 2).unwrap();
    let shell = m.solids.get(id).unwrap().outer_shell;
    let faces = m.shells.get(shell).unwrap().faces.clone();
    let top = faces.into_iter().find(|&f| {
        let lp = m.loops.get(m.faces.get(f).unwrap().outer_loop).unwrap();
        lp.edges.iter().all(|&e| {
            let v = m.edges.get(e).unwrap().start_vertex;
            m.vertices.get(v).unwrap().point().z > 0.0
        })
    });
    let surface = m.surfaces.add(Box::new(GeneralNurbsSurface { nurbs }));
    let face = m.faces.get_mut(top.unwrap()).unwrap();
    face.surface_id = surface;
    face.uv_bounds = [0.0, 1.0, 0.0, 1.0];
    id
}

fn cylinder(m: &mut BRepModel, x: f64, r: f64) -> SolidId {
    let foot = Point3::new(x, 0.0, -30.0);
    solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(foot, Vector3::Z, r, 60.0)
            .unwrap(),
    )
}

/// `id` cut again by a drill across the edges of the first cut: its two parts.
fn cut_again(open: &dyn Fn() -> (BRepModel, SolidId), name: &str) -> f64 {
    let parts = [BooleanOp::Difference, BooleanOp::Intersection].map(|op| {
        let (mut m, id) = open();
        let drill = cylinder(&mut m, 3.0, 1.5);
        let id = boolean_general::boolean(&mut m, id, drill, op, BooleanOptions::default())
            .unwrap_or_else(|e| panic!("{name}, opened and cut again, {op:?}: {e}"));
        assert!(m.certify_solid(id).is_sound(), "{name}, cut again, {op:?}");
        m.calculate_solid_volume(id).unwrap()
    });
    parts[0] + parts[1]
}

#[tokio::test]
async fn a_cut_freeform_face_is_saved_sound_and_can_be_cut_again() {
    for (name, x, r) in [("sawn", 63.0, 60.0), ("drilled", 0.0, 3.0)] {
        for op in [BooleanOp::Difference, BooleanOp::Intersection] {
            let name = format!("{name} {op:?}");
            let mut m = BRepModel::new();
            let part = bulged(&mut m);
            let tool = if r > 10.0 {
                // The side of a box stands at x = 3.
                let made = TopologyBuilder::new(&mut m).create_box_3d(60.0, 60.0, 60.0);
                let id = solid(made.unwrap());
                let to =
                    geometry_engine::math::Matrix4::from_translation(&(Vector3::X * (x - 30.0)));
                geometry_engine::operations::transform::transform_solid(
                    &mut m,
                    id,
                    to,
                    Default::default(),
                )
                .unwrap();
                id
            } else {
                cylinder(&mut m, x, r)
            };
            let id = boolean_general::boolean(&mut m, part, tool, op, BooleanOptions::default())
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            let want = m.calculate_solid_volume(id).unwrap();
            let was = m.certify_solid(id);
            assert!(was.is_sound(), "{name}, before saving: {was:?}");

            let bytes = serde_json::to_vec(&BRepSnapshot::from_model(&m).unwrap()).unwrap();
            let native = || {
                let own = serde_json::from_slice::<BRepSnapshot>(&bytes)
                    .unwrap()
                    .to_model(Reading::NOW)
                    .unwrap();
                let id = own.solids.iter().map(|(i, _)| i).last().unwrap();
                (own, id)
            };
            let temp = TempDir::new().unwrap();
            let engine =
                ExportEngine::with_output_directory(temp.path().to_string_lossy().to_string());
            let file = engine.export_step_solids(&m, &[id], "part").await.unwrap();
            let text = std::fs::read_to_string(temp.path().join(file)).unwrap();
            let step = || {
                let (back, _) = ExportEngine::new()
                    .import_step_content(&text, "part")
                    .unwrap();
                let ids: Vec<SolidId> = back.solids.iter().map(|(i, _)| i).collect();
                assert_eq!(ids.len(), 1, "{name}: bodies in the STEP file");
                (back, ids[0])
            };
            let ways: [(&str, &dyn Fn() -> (BRepModel, SolidId)); 2] =
                [("native", &native), ("STEP", &step)];
            for (way, open) in ways {
                let (mut back, id) = open();
                let is = back.certify_solid(id);
                assert!(is.is_sound(), "{name}, {way}: {is:?}");
                let got = back.calculate_solid_volume(id).unwrap();
                eprintln!("{name}, {way}: {got} for {want}");
                assert!((got - want).abs() < 1e-5, "{name}, {way}: {got} for {want}");
                let sum = cut_again(open, &format!("{name}, {way}"));
                assert!((sum - want).abs() < 1e-5, "{name}, {way}: {sum} for {want}");
            }
        }
    }
}

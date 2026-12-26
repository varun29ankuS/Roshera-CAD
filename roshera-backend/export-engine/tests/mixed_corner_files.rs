// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The corner where three convex and three concave fillets meet, in both its
//! shapes, goes out to STEP and to the native file and comes back as it was.

use export_engine::formats::ros::{
    export_brep_to_ros, import_ros_to_brep, RosExportOptions, RosExportPayload,
};
use export_engine::formats::step::import_step_to_brep;
use export_engine::ExportEngine;
use geometry_engine::math::Vector3;
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::fillet::{
    fillet_edges, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::operations::mixed_corner::MixedCornerShape;
use geometry_engine::operations::transform::{translate, TransformOptions};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

fn boxed(m: &mut BRepModel, lo: [f64; 3], hi: [f64; 3]) -> SolidId {
    let GeometryId::Solid(s) = TopologyBuilder::new(m)
        .create_box_3d(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2])
        .unwrap()
    else {
        panic!("a box is a solid")
    };
    for (i, d) in [Vector3::X, Vector3::Y, Vector3::Z].into_iter().enumerate() {
        let c = 0.5 * (hi[i] + lo[i]);
        if c != 0.0 {
            translate(m, vec![s], d, c, TransformOptions::default()).unwrap();
        }
    }
    s
}

fn corner(shape: MixedCornerShape) -> BRepModel {
    let mut m = BRepModel::new();
    let mut s = boxed(&mut m, [-4.0; 3], [4.0; 3]);
    for lo in [[0.0, 0.0, -4.0], [0.0, -4.0, 0.0], [-4.0, 0.0, 0.0]] {
        let b = boxed(&mut m, lo, [4.0; 3]);
        s = boolean_operation(
            &mut m,
            s,
            b,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .unwrap();
    }
    let zero = |v: u32| {
        let p = m.vertices.get(v).unwrap().position;
        p.iter().all(|c| c.abs() < 1e-9)
    };
    let mut edges: Vec<EdgeId> = m
        .edges
        .iter()
        .filter(|(_, e)| zero(e.start_vertex) != zero(e.end_vertex))
        .map(|(id, _)| id)
        .collect();
    edges.sort_unstable();
    assert_eq!(edges.len(), 6);
    let options = FilletOptions {
        fillet_type: FilletType::Constant(1.0),
        propagation: PropagationMode::None,
        mixed_corner: shape,
        ..FilletOptions::default()
    };
    fillet_edges(&mut m, s, edges, options).unwrap();
    m
}

fn assert_same(m: &mut BRepModel, want: (f64, f64), what: &str) {
    let ids: Vec<SolidId> = m.solids.iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), 1, "{what}");
    let c = m.certify_solid(ids[0]);
    assert!(c.is_sound(), "{what}: {c:?}");
    let v = m.calculate_solid_volume(ids[0]).unwrap();
    let a = m.calculate_solid_surface_area(ids[0]).unwrap();
    assert!(
        (v - want.0).abs() < 1e-6 && (a - want.1).abs() < 1e-6,
        "{what}: {v}, {a}; worked out by hand {want:?}"
    );
}

#[tokio::test]
async fn both_shapes_survive_step_and_the_native_file() {
    for (shape, volume) in [
        (MixedCornerShape::Hollow, 255.6589837016549),
        (MixedCornerShape::Raised, 256.3410162983451),
    ] {
        let want = (volume, 279.1018705998481);
        let mut m = corner(shape);
        assert_same(&mut m, want, &format!("{shape:?} as made"));

        let dir = tempfile::TempDir::new().unwrap();
        let engine = ExportEngine::with_output_directory(dir.path().to_string_lossy().to_string());
        let name = engine.export_step(&m, "corner").await.unwrap();
        let mut back = import_step_to_brep(&dir.path().join(name)).await.unwrap();
        assert_same(&mut back, want, &format!("{shape:?} from STEP"));

        let path = dir.path().join("corner.ros");
        let payload = RosExportPayload {
            model: &m,
            history: None,
            aipr: None,
        };
        export_brep_to_ros(payload, &path, RosExportOptions::default())
            .await
            .unwrap();
        let mut back = import_ros_to_brep(&path, None).await.unwrap();
        assert_same(&mut back, want, &format!("{shape:?} from the native file"));
    }
}

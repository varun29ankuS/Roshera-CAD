//! What each operation of the kernel leaves can be saved, and comes back as it
//! was. A save refuses what would not open again (a range that runs back, a
//! direction not of length one), so an operation that left such a thing would
//! leave its user a part that cannot be kept.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/model_facts.rs"]
mod model_facts;

use export_engine::formats::ros::{
    export_brep_to_ros, import_ros, RosExportOptions, RosExportPayload,
};
use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::draft::{apply_draft, DraftOptions};
use geometry_engine::operations::extrude::{extrude_polygon, ExtrudeOptions};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::operations::height_field::{height_field_solid, HeightField};
use geometry_engine::operations::nurbs_loft::{nurbs_loft, NurbsLoftOptions};
use geometry_engine::operations::offset::{offset_solid, OffsetOptions};
use geometry_engine::operations::path_sweep::{path_sweep, PathSpline, PathSweep};
use geometry_engine::operations::revolve::{revolve_profile, RevolveOptions};
use geometry_engine::operations::scaled_loft::{scaled_loft, Outline, ScaledLoft};
use geometry_engine::operations::transform::{mirror, rotate, scale, TransformOptions};
use geometry_engine::operations::{
    boolean_operation, loft_profiles, sweep_profile, transform_solid, BooleanOp, BooleanOptions,
    LoftOptions, SweepOptions,
};
use geometry_engine::primitives::curve::{Circle, Line, ParameterRange};
use geometry_engine::primitives::edge::{Edge, EdgeId, EdgeOrientation};
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use model_facts::{differences, facts};
use std::fmt::Debug;

fn solid(made: Result<GeometryId, impl Debug>) -> SolidId {
    match made.expect("made") {
        GeometryId::Solid(id) => id,
        other => panic!("not a solid: {other:?}"),
    }
}

fn block(m: &mut BRepModel) -> SolidId {
    solid(TopologyBuilder::new(m).create_box_3d(20.0, 14.0, 10.0))
}

/// A rod, its axis on no coordinate direction, that crosses the block.
fn rod(m: &mut BRepModel) -> SolidId {
    let axis = Vector3::new(0.3, 0.2, 1.0).normalize().expect("axis");
    let foot = Point3::new(2.0, 1.0, 0.0) - axis * 12.0;
    solid(TopologyBuilder::new(m).create_cylinder_3d(foot, axis, 3.0, 24.0))
}

fn faces(m: &BRepModel, s: SolidId) -> Vec<FaceId> {
    let shell = m.solids.get(s).expect("solid").outer_shell;
    m.shells.get(shell).expect("shell").faces.clone()
}

/// The face of a block that looks along `way`.
fn facing(m: &BRepModel, s: SolidId, way: Vector3) -> FaceId {
    let looks = |f: &FaceId| {
        let face = m.faces.get(*f).expect("face");
        let n = m.surfaces.get(face.surface_id).expect("surface");
        n.normal_at(0.5, 0.5).expect("normal").dot(&way) > 0.9
    };
    let found = faces(m, s).into_iter().find(looks);
    found.expect("a face that way")
}

fn side(m: &BRepModel, s: SolidId) -> FaceId {
    facing(m, s, Vector3::X)
}

fn an_edge(m: &BRepModel, s: SolidId) -> EdgeId {
    let face = m.faces.get(side(m, s)).expect("face");
    m.loops.get(face.outer_loop).expect("loop").edges[0]
}

fn line(m: &mut BRepModel, a: Point3, b: Point3) -> EdgeId {
    let [p, q] = [a, b].map(|p| m.vertices.add_or_find(p.x, p.y, p.z, 1e-6));
    let c = m.curves.add(Box::new(Line::new(a, b)));
    let way = EdgeOrientation::Forward;
    m.edges
        .add(Edge::new(0, p, q, c, way, ParameterRange::unit()))
}

fn circle(m: &mut BRepModel, z: f64, r: f64) -> Vec<EdgeId> {
    let seam = m.vertices.add_or_find(r, 0.0, z, 1e-6);
    let round = Circle::new(Point3::new(0.0, 0.0, z), Vector3::Z, r).expect("circle");
    let c = m.curves.add(Box::new(round));
    let way = EdgeOrientation::Forward;
    vec![m
        .edges
        .add(Edge::new(0, seam, seam, c, way, ParameterRange::unit()))]
}

fn revolved(m: &mut BRepModel, angle: f64) {
    let p = [(3.0, 0.0), (7.0, 0.0), (5.0, 6.0), (3.0, 6.0)].map(|(x, z)| Point3::new(x, 0.0, z));
    let edges = (0..4).map(|k| line(m, p[k], p[(k + 1) % 4])).collect();
    let options = RevolveOptions {
        axis_origin: Point3::ORIGIN,
        axis_direction: Vector3::Z,
        angle,
        ..Default::default()
    };
    revolve_profile(m, edges, options).expect("revolved");
}

fn cut(m: &mut BRepModel, op: BooleanOp) -> SolidId {
    let (a, b) = (block(m), rod(m));
    boolean_operation(m, a, b, op, BooleanOptions::default()).expect("boolean")
}

type Build = fn(&mut BRepModel);

/// A round outline on the ground.
fn round_outline() -> Outline {
    Outline {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        outer: vec![ProfileEdge::Circle {
            center: [0.0, 0.0],
            radius: 2.0,
        }],
        holes: Vec::new(),
    }
}

const OPERATIONS: [(&str, Build); 23] = [
    ("extrude", |m| {
        let p = [(0.0, 0.0), (9.0, 1.0), (7.0, 8.0), (4.0, 3.0)];
        let p = p.map(|(x, y)| Point3::new(x, y, 0.0));
        let options = ExtrudeOptions {
            distance: 5.0,
            ..Default::default()
        };
        extrude_polygon(m, &p, options, Tolerance::default()).expect("extruded");
    }),
    ("revolve", |m| revolved(m, std::f64::consts::TAU)),
    ("revolve part way", |m| revolved(m, 1.9)),
    ("sweep", |m| {
        let profile = circle(m, 0.0, 2.0);
        let path = line(m, Point3::ORIGIN, Point3::new(0.0, 0.0, 15.0));
        sweep_profile(m, profile, path, SweepOptions::default()).expect("swept");
    }),
    ("loft", |m| {
        let sections = vec![circle(m, 0.0, 7.0), circle(m, 20.0, 4.5)];
        let options = LoftOptions {
            create_solid: true,
            ..Default::default()
        };
        loft_profiles(m, sections, options).expect("lofted");
    }),
    ("spline loft", |m| {
        let section = |z: f64, h: f64| {
            [(-h, -h), (h, -h), (h, h), (-h, h)]
                .map(|(x, y)| Point3::new(x, y, z))
                .to_vec()
        };
        let sections = vec![section(0.0, 5.0), section(10.0, 3.0)];
        nurbs_loft(m, sections, NurbsLoftOptions::default()).expect("lofted");
    }),
    ("height field", |m| {
        let field = HeightField {
            origin: Point3::new(1.0, 2.0, 3.0),
            x_axis: Vector3::X,
            y_axis: Vector3::Y,
            size: [20.0, 12.0],
            knots_u: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            knots_v: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            heights: vec![
                vec![5.0, 6.0, 5.5],
                vec![6.0, 8.0, 6.5],
                vec![5.0, 7.0, 4.0],
            ],
        };
        height_field_solid(m, &field, &Default::default()).expect("built");
    }),
    ("scaled loft", |m| {
        let loft = ScaledLoft {
            outline: round_outline(),
            height: 9.0,
            scale: 0.6,
            about: [3.0, 1.0],
        };
        scaled_loft(m, &loft, &Default::default()).expect("built");
    }),
    ("path sweep", |m| {
        let sweep = PathSweep {
            outline: round_outline(),
            path: PathSpline {
                degree: 3,
                control_points: vec![
                    [0.0; 3],
                    [0.0, 0.0, 5.0],
                    [2.0, 1.0, 10.0],
                    [6.0, 2.0, 12.0],
                ],
                weights: None,
                knots: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
            },
            twist: 0.3,
        };
        path_sweep(m, &sweep, &Default::default()).expect("built");
    }),
    ("union", |m| {
        cut(m, BooleanOp::Union);
    }),
    ("difference", |m| {
        cut(m, BooleanOp::Difference);
    }),
    ("intersection", |m| {
        cut(m, BooleanOp::Intersection);
    }),
    ("fillet", |m| {
        let s = block(m);
        let options = FilletOptions {
            fillet_type: FilletType::Constant(1.5),
            radius: 1.5,
            ..Default::default()
        };
        fillet_edges(m, s, vec![an_edge(m, s)], options).expect("rounded");
    }),
    ("fillet of a corner", |m| {
        let s = block(m);
        let all: Vec<EdgeId> = m.edges.iter().map(|(id, _)| id).collect();
        let options = FilletOptions {
            fillet_type: FilletType::Constant(1.5),
            radius: 1.5,
            ..Default::default()
        };
        fillet_edges(m, s, all, options).expect("rounded");
    }),
    ("chamfer", |m| {
        let s = block(m);
        let options = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(1.0),
            distance1: 1.0,
            distance2: 1.0,
            symmetric: true,
            ..Default::default()
        };
        chamfer_edges(m, s, vec![an_edge(m, s)], options).expect("cut back");
    }),
    ("shell", |m| {
        let s = block(m);
        let open = facing(m, s, Vector3::Z);
        offset_solid(m, s, 1.0, vec![open], OffsetOptions::default()).expect("hollowed");
    }),
    ("draft", |m| {
        let s = block(m);
        let face = side(m, s);
        apply_draft(m, s, vec![face], DraftOptions::default()).expect("drafted");
    }),
    ("mirror", |m| {
        let s = cut(m, BooleanOp::Difference);
        let n = Vector3::new(1.0, 2.0, 0.5).normalize().expect("normal");
        let at = Point3::new(30.0, 0.0, 0.0);
        mirror(m, vec![s], at, n, TransformOptions::default()).expect("mirrored");
    }),
    ("scale", |m| {
        let s = cut(m, BooleanOp::Difference);
        let by = Vector3::new(2.5, 2.5, 2.5);
        scale(m, vec![s], Point3::ORIGIN, by, TransformOptions::default()).expect("scaled");
    }),
    ("rotate", |m| {
        let s = cut(m, BooleanOp::Union);
        let about = Vector3::new(1.0, 2.0, 2.0).normalize().expect("axis");
        rotate(
            m,
            vec![s],
            Point3::ORIGIN,
            about,
            0.7,
            TransformOptions::default(),
        )
        .expect("turned");
    }),
    // What rounding leaves of a direction adds up.
    ("rotate two thousand times", |m| {
        let s = cut(m, BooleanOp::Difference);
        let about = Vector3::new(1.0, 2.0, 2.0).normalize().expect("axis");
        for _ in 0..2000 {
            let turn = Matrix4::from_axis_angle(&about, 0.7).expect("turn");
            transform_solid(m, s, turn, TransformOptions::default()).expect("turned");
        }
    }),
    ("ball", |m| {
        solid(TopologyBuilder::new(m).create_sphere_3d(Point3::new(1.0, 2.0, 3.0), 5.0));
    }),
    ("cone", |m| {
        let up = Vector3::new(0.1, 0.4, 1.0).normalize().expect("axis");
        solid(TopologyBuilder::new(m).create_cone_3d(Point3::ORIGIN, up, 4.0, 1.0, 6.0));
    }),
];

#[test]
fn what_every_operation_leaves_is_saved_and_comes_back() {
    let run = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let dir = tempfile::tempdir().expect("dir");
    let mut wrong = Vec::new();
    for (what, build) in OPERATIONS {
        let mut m = BRepModel::new();
        build(&mut m);
        let at = dir.path().join(format!("{what}.ros"));
        let payload = RosExportPayload {
            model: &m,
            history: None,
            aipr: None,
        };
        let saved = run.block_on(export_brep_to_ros(
            payload,
            &at,
            RosExportOptions::default(),
        ));
        if let Err(e) = saved {
            wrong.push(format!("{what}: not saved: {e}"));
            continue;
        }
        match run
            .block_on(import_ros(&at, None))
            .and_then(|f| f.into_model())
        {
            Err(e) => wrong.push(format!("{what}: not opened: {e}")),
            Ok(back) => {
                let d = differences(&facts(&m), &facts(&back));
                if let Some(first) = d.first() {
                    wrong.push(format!("{what}: {} differ, first {first:?}", d.len()));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

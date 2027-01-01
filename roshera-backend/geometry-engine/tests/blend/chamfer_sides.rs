// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Which face each distance of a chamfer is measured on, and that a chamfer's
//! size is said once.

#[path = "../blend_fixtures/mod.rs"]
mod blend_fixtures;

use blend_fixtures::make_square_pyramid_solid;
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::CommonOptions;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

fn faces_of(m: &BRepModel, e: EdgeId) -> Vec<FaceId> {
    m.faces
        .iter()
        .filter(|(_, f)| {
            std::iter::once(&f.outer_loop)
                .chain(&f.inner_loops)
                .any(|&l| m.loops.get(l).is_some_and(|l| l.edges.contains(&e)))
        })
        .map(|(id, _)| id)
        .collect()
}

/// The least distance from the corners of face `f` to the line `a`-`b`.
fn from_line(m: &BRepModel, f: FaceId, [a, b]: [[f64; 3]; 2]) -> f64 {
    let sub = |p: [f64; 3], q: [f64; 3]| [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
    let dot = |p: [f64; 3], q: [f64; 3]| p[0] * q[0] + p[1] * q[1] + p[2] * q[2];
    let along = sub(b, a);
    let l = m.loops.get(m.faces.get(f).unwrap().outer_loop).unwrap();
    l.edges
        .iter()
        .flat_map(|&e| {
            let e = m.edges.get(e).unwrap();
            [e.start_vertex, e.end_vertex]
        })
        .map(|v| {
            let p = sub(m.vertices.get(v).unwrap().position, a);
            (dot(p, p) - dot(p, along).powi(2) / dot(along, along))
                .max(0.0)
                .sqrt()
        })
        .fold(f64::INFINITY, f64::min)
}

/// The first distance is cut back along the face that is named, whichever of
/// the two it is; a face elsewhere is refused with nothing changed.
#[test]
fn the_first_distance_is_measured_on_the_named_face() {
    for which in 0..2 {
        let mut m = BRepModel::new();
        let GeometryId::Solid(s) = TopologyBuilder::new(&mut m)
            .create_box_3d(10.0, 10.0, 10.0)
            .unwrap()
        else {
            panic!("a box is a solid")
        };
        let e = m.edges.iter().map(|(id, _)| id).min().unwrap();
        let sides = faces_of(&m, e);
        let elsewhere = m
            .faces
            .iter()
            .map(|(id, _)| id)
            .find(|f| !sides.contains(f))
            .unwrap();
        let (first, second) = (sides[which], sides[1 - which]);
        let options = |face| ChamferOptions {
            chamfer_type: ChamferType::TwoDistances(1.0, 2.0),
            first_faces: [(e, face)].into(),
            ..ChamferOptions::default()
        };
        let before = m.faces.len();
        let line = {
            let e = m.edges.get(e).unwrap();
            [e.start_vertex, e.end_vertex].map(|v| m.vertices.get(v).unwrap().position)
        };
        let why = chamfer_edges(&mut m, s, vec![e], options(elsewhere)).unwrap_err();
        assert!(
            why.to_string().contains(&format!("face {elsewhere}")),
            "{why}"
        );
        assert_eq!(m.faces.len(), before);
        chamfer_edges(&mut m, s, vec![e], options(first)).unwrap();
        assert!(m.certify_solid(s).is_sound());
        assert!((from_line(&m, first, line) - 1.0).abs() < 1e-9);
        assert!((from_line(&m, second, line) - 2.0).abs() < 1e-9);
        assert!((m.calculate_solid_volume(s).unwrap() - 990.0).abs() < 1e-9);
    }
}

/// Four equal chamfers meeting at a point: the options' other two distances
/// are left as they are by default, and change nothing.
#[test]
fn an_equal_chamfer_takes_its_distance_from_one_place() {
    let volume = |stated: Option<f64>| {
        let mut m = BRepModel::new();
        let s = make_square_pyramid_solid(&mut m, 10.0, 10.0);
        let high = |v: u32| m.vertices.get(v).unwrap().position[2] > 5.0;
        let edges: Vec<EdgeId> = m
            .edges
            .iter()
            .filter(|(_, e)| high(e.start_vertex) || high(e.end_vertex))
            .map(|(id, _)| id)
            .collect();
        assert_eq!(edges.len(), 4);
        let mut options = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(0.5),
            common: CommonOptions {
                validate_result: false,
                ..Default::default()
            },
            ..ChamferOptions::default()
        };
        if let Some(d) = stated {
            (options.distance1, options.distance2) = (d, d);
        }
        chamfer_edges(&mut m, s, edges, options).unwrap();
        m.calculate_solid_volume(s).unwrap()
    };
    let (left, stated) = (volume(None), volume(Some(0.5)));
    assert!((left - stated).abs() < 1e-9, "{left} for {stated}");
}

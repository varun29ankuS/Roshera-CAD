//! The bounded rule: two faces whose meshes cross are a self-intersection
//! unless their SURFACES run through each other no deeper than
//! [`SELF_INTERSECTION_DEPTH_BOUND`], in which case the crossing is accepted
//! and named with its measured depth.

use super::*;
use crate::primitives::face::{Face, FaceOrientation};
use crate::primitives::surface::Plane;

/// Two planar faces crossing along the X axis: face A in the plane z = 0,
/// face B in the plane through the X axis that rises `slope` per unit of y.
/// One facet each, spanning y from -1 to 1, so each surface gets `slope`
/// (to first order) on either side of the other: they run through each
/// other to that depth. Returns the model, the two face ids, and the
/// "coarse mesh" of the two facets with the pair that crosses.
fn two_faces_crossing_to_a_depth_of(
    slope: f64,
) -> (BRepModel, (u32, u32), TriangleMesh, Vec<(usize, usize)>) {
    let mut model = BRepModel::new();
    let flat = model.surfaces.add(Box::new(
        Plane::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, Vector3::X).expect("plane"),
    ));
    let tilted = model.surfaces.add(Box::new(
        Plane::new(
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(0.0, -slope, 1.0),
            Vector3::X,
        )
        .expect("plane"),
    ));
    let fa = model
        .faces
        .add(Face::new(0, flat, 0, FaceOrientation::Forward));
    let fb = model
        .faces
        .add(Face::new(0, tilted, 0, FaceOrientation::Forward));
    let mut mesh = TriangleMesh::new();
    for (face, corners) in [(fa, facet_of(0.0, 0.0)), (fb, facet_of(slope, 0.3))] {
        let ids: Vec<u32> = corners
            .iter()
            .map(|&position| {
                mesh.add_vertex(crate::tessellation::MeshVertex {
                    position,
                    normal: Vector3::Z,
                    uv: None,
                })
            })
            .collect();
        mesh.add_triangle(ids[0], ids[1], ids[2]);
        mesh.face_map.push(face);
    }
    (model, (fa, fb), mesh, vec![(0, 1)])
}

/// A facet in the plane z = slope * y, from y = -1 to y = 1; `shift` moves
/// its apex along x so that the two facets share no corner.
fn facet_of(slope: f64, shift: f64) -> [Point3; 3] {
    let inset = if slope == 0.0 { 0.0 } else { 2.0 };
    [
        Point3::new(inset, -1.0, -slope),
        Point3::new(10.0 - inset, -1.0, -slope),
        Point3::new(5.0 + shift, 1.0, slope),
    ]
}

/// The confirmation step with the faces "meshed again" as the very facets
/// the coarse mesh has: what is under test is the judgement, not a mesher.
fn judged(
    model: &BRepModel,
    mesh: &TriangleMesh,
    pairs: &[(usize, usize)],
) -> SelfIntersectionReport {
    judge_crossings(
        model,
        mesh,
        pairs,
        &TessellationParams::audit(),
        &|face_id, _, _, out| {
            for (t, tri) in mesh.triangles.iter().enumerate() {
                if mesh.face_map[t] != face_id {
                    continue;
                }
                let ids = tri.map(|v| out.add_vertex(mesh.vertices[v as usize]));
                out.add_triangle(ids[0], ids[1], ids[2]);
            }
        },
    )
}

/// The fixture is what it says: the two facets cross.
#[test]
fn the_two_facets_cross() {
    let (_, _, mesh, _) = two_faces_crossing_to_a_depth_of(0.0005);
    assert!(mesh_self_intersects_mesh(&mesh));
}

/// Half a micrometre deep: under the bound. Not a self-intersection -- and
/// said: the pair is named, with its depth and the bound.
#[test]
fn faces_crossing_half_a_micrometre_deep_are_accepted_and_named() {
    let (model, (fa, fb), mesh, pairs) = two_faces_crossing_to_a_depth_of(0.0005);
    let report = judged(&model, &mesh, &pairs);
    assert!(!report.intersects, "{report:?}");
    assert_eq!(report.accepted.len(), 1, "the pair is named: {report:?}");
    let accepted = report.accepted[0];
    assert_eq!(accepted.faces, (fa.min(fb), fa.max(fb)));
    assert!(
        (accepted.depth - 0.0005).abs() < 1e-6,
        "with its measured depth: {accepted:?}"
    );
    assert_eq!(accepted.bound, SELF_INTERSECTION_DEPTH_BOUND);
}

/// Just above the bound -- 1.1 micrometres: a self-intersection, as before.
/// Nothing is accepted.
#[test]
fn faces_crossing_just_deeper_than_the_bound_self_intersect() {
    let (model, _, mesh, pairs) = two_faces_crossing_to_a_depth_of(0.0011);
    let report = judged(&model, &mesh, &pairs);
    assert!(report.intersects, "{report:?}");
    assert!(report.accepted.is_empty(), "{report:?}");
}

/// A face whose own facets cross each other is folded through itself: that
/// has no depth to be shallow in, and is never accepted.
#[test]
fn a_face_crossing_itself_is_never_accepted() {
    let (model, (fa, _), mut mesh, pairs) = two_faces_crossing_to_a_depth_of(0.0005);
    mesh.face_map = vec![fa, fa];
    let report = judged(&model, &mesh, &pairs);
    assert!(report.intersects, "{report:?}");
    assert!(report.accepted.is_empty(), "{report:?}");
}

/// The bound is one micrometre. A change to it is a change to the
/// certificate and is the founder's to make.
#[test]
fn the_bound_is_one_micrometre() {
    assert_eq!(SELF_INTERSECTION_DEPTH_BOUND, 1.0e-3);
}

//! Settling a mesh crossing by two measures that must agree: a finer mesh,
//! and the surfaces' measured depth ([`judge_crossings`]).
//!
//! Every fixture is two planar faces crossing along the X axis -- face A in
//! the plane z = 0, face B in the plane through the X axis that rises
//! `slope` per unit of y -- so each surface gets `slope * y` on either side
//! of the other and the depth over a strip of half-width `w` is
//! `slope * w`. What varies is how wide each FACE is, how wide its facet
//! is, and what the "finer mesh" hands back.

use super::*;
use crate::primitives::curve::{Line, ParameterRange};
use crate::primitives::edge::{Edge, EdgeOrientation};
use crate::primitives::face::{Face, FaceOrientation};
use crate::primitives::r#loop::{Loop, LoopType};
use crate::primitives::surface::Plane;

/// The chord of the first confirmation mesh in these tests; each further
/// level is a quarter of the one before.
const FIRST_CHORD: f64 = 0.03125;

/// A rectangular planar face: x from `x.0` to `x.1`, y from `y.0` to `y.1`,
/// in the plane z = slope * y.
fn strip_face(model: &mut BRepModel, slope: f64, x: (f64, f64), y: (f64, f64)) -> u32 {
    let surface = model.surfaces.add(Box::new(
        Plane::new(
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(0.0, -slope, 1.0),
            Vector3::X,
        )
        .expect("plane"),
    ));
    let corners = [
        Point3::new(x.0, y.0, slope * y.0),
        Point3::new(x.1, y.0, slope * y.0),
        Point3::new(x.1, y.1, slope * y.1),
        Point3::new(x.0, y.1, slope * y.1),
    ];
    let vertices: Vec<u32> = corners
        .iter()
        .map(|p| model.vertices.add(p.x, p.y, p.z))
        .collect();
    let mut outer = Loop::new(0, LoopType::Outer);
    for k in 0..4 {
        let curve = model
            .curves
            .add(Box::new(Line::new(corners[k], corners[(k + 1) % 4])));
        let edge = model.edges.add(Edge::new(
            0,
            vertices[k],
            vertices[(k + 1) % 4],
            curve,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        ));
        outer.add_edge(edge, true);
    }
    let outer = model.loops.add(outer);
    model
        .faces
        .add(Face::new(0, surface, outer, FaceOrientation::Forward))
}

/// A facet in the plane z = slope * y, from y = -1 to y = 1; `inset` and
/// `shift` keep two such facets from sharing a corner.
fn facet(slope: f64, inset: f64, shift: f64) -> [Point3; 3] {
    [
        Point3::new(inset, -1.0, -slope),
        Point3::new(10.0 - inset, -1.0, -slope),
        Point3::new(5.0 + shift, 1.0, slope),
    ]
}

/// A mesh of the given facets, one per face.
fn mesh_of(facets: &[(u32, [Point3; 3])]) -> TriangleMesh {
    let mut mesh = TriangleMesh::new();
    for (face, corners) in facets {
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
        mesh.face_map.push(*face);
    }
    mesh
}

/// Two faces of the given widths crossing to `slope` per unit of y, with
/// one facet each spanning y from -1 to 1: the model, the faces, and the
/// two crossing facets.
struct Crossing {
    model: BRepModel,
    faces: (u32, u32),
    facets: Vec<(u32, [Point3; 3])>,
}

fn crossing(slope: f64, a_width: (f64, f64), b_width: (f64, f64)) -> Crossing {
    let mut model = BRepModel::new();
    let fa = strip_face(&mut model, 0.0, (0.0, 10.0), a_width);
    let fb = strip_face(&mut model, slope, (0.0, 10.0), b_width);
    Crossing {
        model,
        faces: (fa, fb),
        facets: vec![(fa, facet(0.0, 0.0, 0.0)), (fb, facet(slope, 2.0, 0.3))],
    }
}

/// Judge the crossing with a "mesher" that hands back `at_level(chord)` for
/// each face: the facets of that face among the ones it returns.
fn judged(
    c: &Crossing,
    at_level: &dyn Fn(f64) -> Vec<(u32, [Point3; 3])>,
) -> SelfIntersectionReport {
    let coarse = mesh_of(&c.facets);
    let params = TessellationParams {
        chord_tolerance: FIRST_CHORD,
        ..TessellationParams::audit()
    };
    judge_crossings(
        &c.model,
        &coarse,
        &[(0, 1)],
        &params,
        &|face_id, p, _, out| {
            for (face, corners) in at_level(p.chord_tolerance) {
                if face != face_id {
                    continue;
                }
                let ids = corners.map(|position| {
                    out.add_vertex(crate::tessellation::MeshVertex {
                        position,
                        normal: Vector3::Z,
                        uv: None,
                    })
                });
                out.add_triangle(ids[0], ids[1], ids[2]);
            }
        },
    )
}

/// The same two crossing facets at every density: a crossing no finer mesh
/// removes.
fn persists(c: &Crossing) -> SelfIntersectionReport {
    judged(c, &|_| c.facets.clone())
}

/// The fixture is what it says: the two facets cross.
#[test]
fn the_two_facets_cross() {
    let c = crossing(0.0005, (-1.5, 1.5), (-1.5, 1.5));
    assert!(mesh_self_intersects_mesh(&mesh_of(&c.facets)));
}

/// The mesh crosses at every density and the faces run half a micrometre
/// through each other: under the bound. Not a self-intersection -- and
/// said: the pair is named, with its depth, its error bar and the bound.
#[test]
fn faces_crossing_half_a_micrometre_deep_are_accepted_and_named() {
    let c = crossing(0.0005, (-1.5, 1.5), (-1.5, 1.5));
    let report = persists(&c);
    assert!(!report.intersects, "{report:?}");
    assert!(report.unresolved.is_empty(), "{report:?}");
    assert_eq!(report.accepted.len(), 1, "the pair is named: {report:?}");
    let accepted = report.accepted[0];
    assert_eq!(
        accepted.faces,
        (c.faces.0.min(c.faces.1), c.faces.0.max(c.faces.1))
    );
    assert!(
        (accepted.depth - 0.0005).abs() < 1e-6,
        "with its measured depth: {accepted:?}"
    );
    assert!(accepted.error < 1e-6, "and its error bar: {accepted:?}");
    assert_eq!(accepted.bound, 1.0e-3);
}

/// Just above the bound -- 1.1 micrometres over the faces themselves: a
/// self-intersection, plainly. Nothing accepted, nothing unresolved.
#[test]
fn faces_crossing_just_deeper_than_the_bound_self_intersect() {
    let c = crossing(0.0011, (-1.5, 1.5), (-1.5, 1.5));
    let report = persists(&c);
    assert!(report.intersects, "{report:?}");
    assert!(report.accepted.is_empty(), "{report:?}");
    assert!(report.unresolved.is_empty(), "{report:?}");
}

/// A crossing that is plainly deep -- 50 micrometres over the faces -- is a
/// self-intersection on the first reading: no finer mesh is asked for.
#[test]
fn a_plainly_deep_crossing_is_settled_without_a_finer_mesh() {
    let c = crossing(0.05, (-1.5, 1.5), (-1.5, 1.5));
    let finer_meshes = std::cell::Cell::new(0usize);
    let report = judged(&c, &|chord| {
        if chord < FIRST_CHORD {
            finer_meshes.set(finer_meshes.get() + 1);
        }
        c.facets.clone()
    });
    assert!(report.intersects, "{report:?}");
    assert!(
        report.accepted.is_empty() && report.unresolved.is_empty(),
        "{report:?}"
    );
    assert_eq!(finer_meshes.get(), 0, "no finer mesh was made");
}

/// The crossing goes away at the next finer mesh. That verdict uses no
/// tolerance: free, and NOTHING is accepted or listed.
#[test]
fn a_crossing_a_finer_mesh_removes_is_free_and_accepts_nothing() {
    let c = crossing(0.0005, (-1.5, 1.5), (-1.5, 1.5));
    let apart = vec![
        c.facets[0],
        (
            c.facets[1].0,
            c.facets[1].1.map(|p| p + Vector3::new(0.0, 0.0, 1.0)),
        ),
    ];
    let report = judged(&c, &|chord| {
        if chord >= FIRST_CHORD {
            c.facets.clone()
        } else {
            apart.clone()
        }
    });
    assert_eq!(report, SelfIntersectionReport::default(), "{report:?}");
}

/// The finest mesh is clean, at a chord of 0.49 micrometres -- but the
/// surfaces are measured 0.99 micrometres through each other over the
/// faces, more than a mesh within 0.49 of both could miss (and still under
/// the bound, so nothing called it a plain self-intersection first). The
/// two measures disagree: that is a failure, and it is named.
#[test]
fn a_clean_finer_mesh_the_depth_contradicts_is_a_named_disagreement() {
    let c = crossing(0.00099, (-1.5, 1.5), (-1.5, 1.5));
    let apart = vec![
        c.facets[0],
        (
            c.facets[1].0,
            c.facets[1].1.map(|p| p + Vector3::new(0.0, 0.0, 1.0)),
        ),
    ];
    // Crossing down to a chord of a 16th of the first; apart at the next.
    let report = judged(&c, &|chord| {
        if chord >= FIRST_CHORD / 16.0 {
            c.facets.clone()
        } else {
            apart.clone()
        }
    });
    assert!(report.intersects, "{report:?}");
    assert!(report.accepted.is_empty(), "{report:?}");
    assert_eq!(report.unresolved.len(), 1, "{report:?}");
    assert!(
        report.unresolved[0].contains("disagree"),
        "{:?}",
        report.unresolved
    );
}

/// Past the first confirmation mesh, facets of different faces that share a
/// corner and cross keep the mesh from being called clean: adjacent faces
/// cross in exactly those facets, and the ordinary scan prunes them.
#[test]
fn facets_sharing_a_corner_that_cross_are_not_a_clean_mesh() {
    let c = crossing(0.0005, (-1.5, 1.5), (-1.5, 1.5));
    let corner = Point3::new(0.0, 0.0, 0.0);
    // A's facet in z = 0; B's stands on the shared corner and its far side
    // passes through A's interior at (8, 0, 0).
    let sharing = vec![
        (
            c.faces.0,
            [
                corner,
                Point3::new(10.0, -1.0, 0.0),
                Point3::new(10.0, 1.0, 0.0),
            ],
        ),
        (
            c.faces.1,
            [
                corner,
                Point3::new(8.0, 0.0, -1.0),
                Point3::new(8.0, 0.0, 1.0),
            ],
        ),
    ];
    assert!(
        crossing_pairs(&mesh_of(&sharing), 8).is_empty(),
        "the ordinary scan prunes the pair"
    );
    assert_eq!(shared_corner_crossings(&mesh_of(&sharing), 8), vec![(0, 1)]);
    let report = judged(&c, &|chord| {
        if chord >= FIRST_CHORD {
            c.facets.clone()
        } else {
            sharing.clone()
        }
    });
    // Whatever the depth then makes of it, it is not the tolerance-free
    // "the crossing went away": that verdict accepts nothing and says
    // nothing.
    assert_ne!(report, SelfIntersectionReport::default(), "{report:?}");
}

/// Face A pierces face B right at B's outline: B ends at the line the two
/// cross on, so the points of A's far side are BESIDE B, not over it. Over
/// the faces themselves nothing straddles; counting the points beside, A is
/// 10 micrometres through B's surface. That is not zero and not accepted:
/// it is unresolved, and says both figures.
#[test]
fn a_piercing_at_the_other_faces_outline_is_unresolved_never_zero() {
    let c = crossing(0.01, (-1.5, 1.5), (0.0, 1.5));
    let report = persists(&c);
    assert!(report.intersects, "{report:?}");
    assert!(report.accepted.is_empty(), "never accepted: {report:?}");
    assert_eq!(report.unresolved.len(), 1, "{report:?}");
    assert!(
        report.unresolved[0].contains("not resolved"),
        "{:?}",
        report.unresolved
    );
}

/// A facet reaches past its own face (as a facet along a narrow face's
/// outline does), and past it the two surfaces are further apart. Only
/// points OF the face are read: both faces are 1 wide, both facets 2 wide,
/// and the depth is that of the faces -- half a micrometre -- not the
/// micrometre the facets' far corners would give.
#[test]
fn points_a_facet_has_past_its_own_face_are_not_read() {
    let c = crossing(0.001, (-0.5, 0.5), (-0.5, 0.5));
    let report = persists(&c);
    assert!(!report.intersects, "{report:?}");
    assert_eq!(report.accepted.len(), 1, "{report:?}");
    assert!(
        report.accepted[0].depth < 0.00052,
        "the depth over the faces' own half-width of 0.5: {report:?}"
    );
    assert!(
        report.accepted[0].depth > 0.0004,
        "and found there, at the faces' edge: {report:?}"
    );
}

/// Two separate crossings on one solid are two questions. One goes away at
/// the next finer mesh and one is half a micrometre deep at every density:
/// the first is free and says nothing, the second is accepted and named --
/// and neither spends the other's budget.
#[test]
fn separate_crossings_are_settled_separately() {
    let mut model = BRepModel::new();
    let faces: Vec<u32> = [(0.0, 10.0), (100.0, 110.0)]
        .into_iter()
        .flat_map(|x| {
            let a = strip_face(&mut model, 0.0, x, (-1.5, 1.5));
            let b = strip_face(&mut model, 0.0005, x, (-1.5, 1.5));
            [a, b]
        })
        .collect();
    // The second pair of faces is the first moved 100 along x: the same
    // two planes further along, so its depth reads the same.
    let along = Vector3::new(100.0, 0.0, 0.0);
    let (flat, tilted) = (facet(0.0, 0.0, 0.0), facet(0.0005, 2.0, 0.3));
    let crossing_everywhere = vec![
        (faces[0], flat),
        (faces[1], tilted),
        (faces[2], flat.map(|p| p + along)),
        (faces[3], tilted.map(|p| p + along)),
    ];
    let mut first_pair_apart = crossing_everywhere.clone();
    first_pair_apart[1].1 = tilted.map(|p| p + Vector3::new(0.0, 0.0, 1.0));
    let c = Crossing {
        model,
        faces: (faces[0], faces[1]),
        facets: crossing_everywhere.clone(),
    };
    let coarse = mesh_of(&c.facets);
    let params = TessellationParams {
        chord_tolerance: FIRST_CHORD,
        ..TessellationParams::audit()
    };
    let report = judge_crossings(
        &c.model,
        &coarse,
        &[(0, 1), (2, 3)],
        &params,
        &|face_id, p, _, out| {
            let facets = if p.chord_tolerance >= FIRST_CHORD {
                &crossing_everywhere
            } else {
                &first_pair_apart
            };
            for (face, corners) in facets {
                if *face != face_id {
                    continue;
                }
                let ids = corners.map(|position| {
                    out.add_vertex(crate::tessellation::MeshVertex {
                        position,
                        normal: Vector3::Z,
                        uv: None,
                    })
                });
                out.add_triangle(ids[0], ids[1], ids[2]);
            }
        },
    );
    assert!(!report.intersects, "{report:?}");
    assert_eq!(
        report.accepted.len(),
        1,
        "only the one that persists: {report:?}"
    );
    assert_eq!(report.accepted[0].faces, (faces[2], faces[3]));
}

/// A face whose own facets cross each other is folded through itself: that
/// has no depth to be shallow in, and is never accepted.
#[test]
fn a_face_crossing_itself_is_never_accepted() {
    let mut c = crossing(0.0005, (-1.5, 1.5), (-1.5, 1.5));
    c.facets[1].0 = c.faces.0;
    let report = persists(&c);
    assert!(report.intersects, "{report:?}");
    assert!(report.accepted.is_empty(), "{report:?}");
}

/// The bound is one micrometre. A change to it is a change to the
/// certificate and is the founder's to make.
#[test]
fn the_bound_is_one_micrometre() {
    assert_eq!(SELF_INTERSECTION_DEPTH_BOUND, 1.0e-3);
}

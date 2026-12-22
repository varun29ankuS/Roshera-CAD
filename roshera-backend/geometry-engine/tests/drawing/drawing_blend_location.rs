// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A hole, a notch and a slot end are located by their centres; a round is
//! located by the faces it blends, whatever its ends run into.
//!
//! `readable::extract_dimensions` gives every cylindrical face a diameter, a
//! length and two axis positions; `drawing::arcs` states an arc of half a
//! turn or less by its radius, and drops its length and positions when it is
//! a round. A slot's end is tangent to both slot walls too, but it is no
//! round: the walls face each other, there is no corner it rounds off, and a
//! drafter locates the slot by the centre of its end.
//!
//! Which of an arc's edges are its SIDES decides the round: CADGenBench part
//! 104's R3 fillet (floor to wall) runs into a countersink's cone at one end;
//! that end edge, not a rim circle and not tangent, was counted as a side,
//! and the fillet kept a position ("58.49") locating it by where its axis
//! starts.

use geometry_engine::drawing::dimensioning::visible_dimensions;
use geometry_engine::drawing::types::ProjectionType;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::extrude::{
    create_face_from_profile_with_plane, extrude_face, ExtrudeOptions,
};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::primitives::curve::{Arc, Circle, Curve, Line, ParameterRange};
use geometry_engine::primitives::edge::{Edge, EdgeId, EdgeOrientation};
use geometry_engine::primitives::r#loop::{Loop, LoopType};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::Cylinder;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

/// One segment of a z = 0 profile, `a` to `b`, as a kernel edge.
fn line(m: &mut BRepModel, a: (f64, f64), b: (f64, f64)) -> u32 {
    let va = m.vertices.add_or_find(a.0, a.1, 0.0, 1e-9);
    let vb = m.vertices.add_or_find(b.0, b.1, 0.0, 1e-9);
    let cid = m.curves.add(Box::new(Line::new(
        Point3::new(a.0, a.1, 0.0),
        Point3::new(b.0, b.1, 0.0),
    )));
    m.edges.add(Edge::new(
        0,
        va,
        vb,
        cid,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ))
}

/// An arc of a z = 0 profile about `c`, radius `r`, from `start` sweeping
/// `sweep` (radians) about `normal`.
fn arc(m: &mut BRepModel, c: (f64, f64), r: f64, normal: Vector3, start: f64, sweep: f64) -> u32 {
    let curve = Arc::new(Point3::new(c.0, c.1, 0.0), normal, r, start, sweep).expect("arc");
    let p0 = curve.point_at(0.0).expect("arc start");
    let p1 = curve.point_at(1.0).expect("arc end");
    let va = m.vertices.add_or_find(p0.x, p0.y, 0.0, 1e-9);
    let vb = m.vertices.add_or_find(p1.x, p1.y, 0.0, 1e-9);
    let cid = m.curves.add(Box::new(curve));
    m.edges.add(Edge::new(
        0,
        va,
        vb,
        cid,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ))
}

/// An 80 x 60 x 10 plate (x in [-40, 40], y in [-30, 30]) with:
/// - a Ø8 through bore at (0, 15);
/// - a U-notch R5 cut into its bottom edge, centred at (-20, -30), meeting
///   the edge at square corners;
/// - an open slot 10 wide into its right edge, its R5 end centred at (25, 0)
///   and tangent to both slot walls.
fn plate_with_bore_notch_and_slot() -> (BRepModel, SolidId) {
    use std::f64::consts::PI;
    let mut m = BRepModel::new();
    let down = Vector3::new(0.0, 0.0, -1.0);
    let edges = vec![
        line(&mut m, (-40.0, -30.0), (-25.0, -30.0)),
        arc(&mut m, (-20.0, -30.0), 5.0, down, PI, PI),
        line(&mut m, (-15.0, -30.0), (40.0, -30.0)),
        line(&mut m, (40.0, -30.0), (40.0, -5.0)),
        line(&mut m, (40.0, -5.0), (25.0, -5.0)),
        arc(&mut m, (25.0, 0.0), 5.0, down, 0.5 * PI, PI),
        line(&mut m, (25.0, 5.0), (40.0, 5.0)),
        line(&mut m, (40.0, 5.0), (40.0, 30.0)),
        line(&mut m, (40.0, 30.0), (-40.0, 30.0)),
        line(&mut m, (-40.0, 30.0), (-40.0, -30.0)),
    ];
    let face = create_face_from_profile_with_plane(&mut m, edges, Point3::ZERO, Vector3::Z)
        .expect("profile face");
    let circle = Circle::new(Point3::new(0.0, 15.0, 0.0), Vector3::Z, 4.0).expect("circle");
    let seam = circle.point_at(0.0).expect("seam");
    let v = m.vertices.add_or_find(seam.x, seam.y, seam.z, 1e-9);
    let cid = m.curves.add(Box::new(circle));
    let he = m.edges.add(Edge::new(
        0,
        v,
        v,
        cid,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ));
    let mut hole = Loop::new(0, LoopType::Inner);
    hole.add_edge(he, true);
    let hole = m.loops.add(hole);
    m.faces.get_mut(face).expect("face").add_inner_loop(hole);
    let part = extrude_face(
        &mut m,
        face,
        ExtrudeOptions {
            direction: Vector3::Z,
            distance: 10.0,
            ..ExtrudeOptions::default()
        },
    )
    .expect("extrude the plate");
    assert!(m.certify_solid(part).is_sound(), "fixture: a sound part");
    (m, part)
}

/// The faces on a `Cylinder` of radius `r` whose axis passes through `at`.
fn cylinder_faces(m: &BRepModel, r: f64, at: (f64, f64)) -> Vec<u32> {
    let mut out: Vec<u32> = m
        .faces
        .iter()
        .filter(|(_, f)| {
            m.surfaces.get(f.surface_id).is_some_and(|s| {
                s.as_any().downcast_ref::<Cylinder>().is_some_and(|c| {
                    (c.radius - r).abs() < 1e-9
                        && (c.origin.x - at.0).abs() < 1e-6
                        && (c.origin.y - at.1).abs() < 1e-6
                })
            })
        })
        .map(|(id, _)| id)
        .collect();
    out.sort_unstable();
    out
}

/// The TOP view's dimensions naming any of `faces`: their kinds, sorted.
fn top_kinds(m: &BRepModel, part: SolidId, faces: &[u32]) -> Vec<String> {
    let mut out: Vec<String> = visible_dimensions(m, part, ProjectionType::Top, 1e-3)
        .into_iter()
        .filter(|d| d.entities.iter().any(|e| faces.contains(e)))
        .map(|d| d.kind)
        .collect();
    out.sort();
    out
}

/// The bore and the square-cornered notch were located before; the slot's
/// end, tangent to both its walls, was taken for a round and lost both its
/// positions -- nothing on the sheet said where the slot is.
///
/// Mutation: drop the length and positions of every tangent arc again,
/// whatever its walls -> the slot end has no position -> RED.
#[test]
fn a_bore_a_notch_and_a_slot_end_are_located_by_their_centres() {
    let (m, part) = plate_with_bore_notch_and_slot();
    // The notch's centre is ON the plate's bottom edge: its y offset from
    // the corner is 0 and reads nowhere, so it is located in x alone.
    for (what, r, at, located) in [
        ("the Ø8 bore", 4.0, (0.0, 15.0), 2),
        ("the R5 notch", 5.0, (-20.0, -30.0), 1),
        ("the R5 slot end", 5.0, (25.0, 0.0), 2),
    ] {
        let faces = cylinder_faces(&m, r, at);
        assert!(!faces.is_empty(), "fixture: {what} is a cylinder");
        let kinds = top_kinds(&m, part, &faces);
        let positions = kinds.iter().filter(|k| *k == "position").count();
        assert_eq!(
            positions, located,
            "{what} is located by its centre: TOP states {kinds:?}"
        );
    }
}

/// A 40 x 60 x 10 plate (x in [-40, 0], y in [-30, 30]) with a tab out of
/// its right edge whose end is an R5 arc centred at (30, 0). The tab's walls
/// are tangent to the arc and close in 3 degrees each toward its end, so the
/// arc covers 174 degrees: the rounded end of a tapered tab, as on
/// CADGenBench part 117 (its face 353, 174 degrees).
fn plate_with_tapered_tab() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let half = 87.0_f64.to_radians();
    let r = 5.0;
    let c = (30.0, 0.0);
    let top = (c.0 + r * half.cos(), c.1 + r * half.sin());
    let bottom = (top.0, -top.1);
    // Each wall leaves its tangent point square to the radius there, back
    // toward the plate, and meets the plate's edge x = 0.
    let wall_y = top.1 + top.0 / half.sin() * half.cos();
    let end = arc(&mut m, c, r, Vector3::Z, -half, 2.0 * half);
    let ends = {
        let e = m.edges.get(end).expect("tab end edge");
        let at = |v: u32| m.vertices.get(v).expect("vertex").position;
        (at(e.start_vertex), at(e.end_vertex))
    };
    for (got, want) in [(ends.0, bottom), (ends.1, top)] {
        assert!(
            (got[0] - want.0).abs() < 1e-9 && (got[1] - want.1).abs() < 1e-9,
            "fixture: the tab's end runs from its lower to its upper tangent point ({got:?} vs {want:?})"
        );
    }
    let edges = vec![
        line(&mut m, (-40.0, -30.0), (0.0, -30.0)),
        line(&mut m, (0.0, -30.0), (0.0, -wall_y)),
        line(&mut m, (0.0, -wall_y), bottom),
        end,
        line(&mut m, top, (0.0, wall_y)),
        line(&mut m, (0.0, wall_y), (0.0, 30.0)),
        line(&mut m, (0.0, 30.0), (-40.0, 30.0)),
        line(&mut m, (-40.0, 30.0), (-40.0, -30.0)),
    ];
    let face = create_face_from_profile_with_plane(&mut m, edges, Point3::ZERO, Vector3::Z)
        .expect("profile face");
    let part = extrude_face(
        &mut m,
        face,
        ExtrudeOptions {
            direction: Vector3::Z,
            distance: 10.0,
            ..ExtrudeOptions::default()
        },
    )
    .expect("extrude the plate");
    assert!(m.certify_solid(part).is_sound(), "fixture: a sound part");
    (m, part)
}

/// The rounded end of a tapered tab is no round: its walls close in 3
/// degrees each, they meet no corner the arc could round off, and a drafter
/// locates the end by its centre, as for a slot's end. Covering 174 degrees,
/// just under half a turn, it was taken for a round and lost both positions,
/// and with them the tab's length (part 117's "93").
///
/// Mutation: let a round cover up to half a turn again -> the tab's end has
/// no position -> RED.
#[test]
fn the_rounded_end_of_a_tapered_tab_is_located_by_its_centre() {
    let (m, part) = plate_with_tapered_tab();
    let faces = cylinder_faces(&m, 5.0, (30.0, 0.0));
    assert!(!faces.is_empty(), "fixture: the tab's end is a cylinder");
    let kinds = top_kinds(&m, part, &faces);
    assert!(
        kinds.iter().any(|k| k == "radius"),
        "the tab's end is stated by its radius: TOP states {kinds:?}"
    );
    assert_eq!(
        kinds.iter().filter(|k| *k == "position").count(),
        2,
        "the tab's end is located by its centre in x and y: TOP states {kinds:?}"
    );
}

fn edge_between(model: &BRepModel, a: [f64; 3], b: [f64; 3]) -> EdgeId {
    let near = |p: [f64; 3], q: [f64; 3]| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-9);
    model
        .edges
        .iter()
        .find(|(_, e)| {
            let pa = model.vertices.get(e.start_vertex).map(|v| v.position);
            let pb = model.vertices.get(e.end_vertex).map(|v| v.position);
            matches!((pa, pb), (Some(pa), Some(pb))
                if (near(pa, a) && near(pb, b)) || (near(pa, b) && near(pb, a)))
        })
        .map(|(id, _)| id)
        .unwrap_or_else(|| panic!("no edge between {a:?} and {b:?}"))
}

/// A 10 mm cube (centred) whose vertical edge at (5, 5) is rounded R1, then
/// whose top edge along y = 5 is chamfered 0.5: the chamfer's plane
/// y + z = 9.5 crosses the round's top, so the round ends partly on the top
/// face (a rim arc) and partly on the chamfer -- an ellipse, convex, no rim
/// of the round. (The canonical fixture of `chamfer_crosses_fillet`, sound
/// with its closed-form volume.) The kernel carries its round on a
/// `CylindricalFillet`; an imported part -- what the drawing reads -- carries
/// the same face on a plain `Cylinder`, so the round's face is re-carried on
/// the identical cylinder (axis through (4, 4), radius 1) with its outward
/// normal kept.
fn round_cut_by_chamfer() -> (BRepModel, SolidId, u32) {
    let mut m = BRepModel::new();
    let cube = match TopologyBuilder::new(&mut m)
        .create_box_3d(10.0, 10.0, 10.0)
        .expect("cube")
    {
        GeometryId::Solid(s) => s,
        o => panic!("expected a solid, got {o:?}"),
    };
    let vertical = edge_between(&m, [5.0, 5.0, -5.0], [5.0, 5.0, 5.0]);
    fillet_edges(
        &mut m,
        cube,
        vec![vertical],
        FilletOptions {
            fillet_type: FilletType::Constant(1.0),
            radius: 1.0,
            ..Default::default()
        },
    )
    .expect("R1 on the vertical edge");
    let top = m
        .edges
        .iter()
        .find(|(_, e)| {
            let on = |v: u32| {
                m.vertices.get(v).is_some_and(|v| {
                    (v.position[1] - 5.0).abs() < 1e-9 && (v.position[2] - 5.0).abs() < 1e-9
                })
            };
            on(e.start_vertex)
                && on(e.end_vertex)
                && m.curves
                    .get(e.curve_id)
                    .is_some_and(|c| c.type_name() == "Line")
        })
        .map(|(id, _)| id)
        .expect("the trimmed top edge");
    chamfer_edges(
        &mut m,
        cube,
        vec![top],
        ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(0.5),
            distance1: 0.5,
            distance2: 0.5,
            symmetric: true,
            ..Default::default()
        },
    )
    .expect("0.5 chamfer crossing the round");
    assert!(m.certify_solid(cube).is_sound(), "fixture: a sound part");

    // The round: the face on a curved surface whose every vertex is one unit
    // from the line x = y = 4.
    let on_round = |p: [f64; 3]| ((p[0] - 4.0).hypot(p[1] - 4.0) - 1.0).abs() < 1e-6;
    let (face, sid, orientation) = m
        .faces
        .iter()
        .find(|(_, f)| {
            m.surfaces
                .get(f.surface_id)
                .is_some_and(|s| s.type_name() != "Plane")
                && m.loops.get(f.outer_loop).is_some_and(|lp| {
                    lp.edges.iter().all(|&e| {
                        m.edges.get(e).is_some_and(|e| {
                            [e.start_vertex, e.end_vertex]
                                .iter()
                                .all(|&v| m.vertices.get(v).is_some_and(|v| on_round(v.position)))
                        })
                    })
                })
        })
        .map(|(id, f)| (id, f.surface_id, f.orientation))
        .expect("the round's face");
    let cylinder =
        Cylinder::new(Point3::new(4.0, 4.0, -5.0), Vector3::Z, 1.0).expect("the round's cylinder");
    // Keep the face's outward normal: compare the old carrier's (oriented)
    // normal with the cylinder's radial one at a point of the face.
    let c45 = 0.5_f64.sqrt();
    let probe = Point3::new(4.0 + c45, 4.0 + c45, 0.0);
    let old = m.surfaces.get(sid).expect("old carrier");
    let (u, v) = old
        .closest_point(&probe, m.tolerance())
        .expect("probe on the round");
    let n_old = old.normal_at(u, v).expect("old normal") * orientation.sign();
    let radial = Vector3::new(c45, c45, 0.0);
    m.surfaces.replace(sid, Box::new(cylinder));
    if n_old.dot(&radial) < 0.0 {
        let f = m.faces.get_mut(face).expect("round face");
        f.orientation = f.orientation.flipped();
    }
    assert!(
        m.certify_solid(cube).is_sound(),
        "fixture: sound on its cylinder"
    );
    (m, cube, face)
}

/// The round is stated by its radius alone in every view: no length, no
/// axis position. Before, the chamfer's ellipse at its top end counted as a
/// non-tangent side, the round was no longer "tangent at both ends", and it
/// kept its length and both axis positions.
///
/// Mutation: count every edge that is not a rim circle as a side again ->
/// the round keeps its positions -> RED.
#[test]
fn a_round_whose_end_runs_into_a_chamfer_is_located_by_the_faces_it_blends() {
    let (m, part, round) = round_cut_by_chamfer();
    for view in [
        ProjectionType::Top,
        ProjectionType::Front,
        ProjectionType::Right,
    ] {
        let mut kinds: Vec<String> = visible_dimensions(&m, part, view, 1e-3)
            .into_iter()
            .filter(|d| d.entities.contains(&round))
            .map(|d| d.kind)
            .collect();
        kinds.sort();
        kinds.dedup();
        assert!(
            kinds.iter().all(|k| k == "radius"),
            "{view:?}: the round is stated by its radius alone, located by the faces it \
             blends; it is dimensioned {kinds:?}"
        );
    }
    let top: Vec<String> = visible_dimensions(&m, part, ProjectionType::Top, 1e-3)
        .into_iter()
        .filter(|d| d.entities.contains(&round))
        .map(|d| d.label)
        .collect();
    assert_eq!(top, vec!["R1".to_string()], "TOP states the round's radius");
}

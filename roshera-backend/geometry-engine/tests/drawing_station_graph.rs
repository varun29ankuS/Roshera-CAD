// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The station graph (vault spec 2026-11-29, step 1): is a sheet fully
//! dimensioned, axis by axis? Each test builds a part, takes its automatic
//! sheet as the template, and states exactly the dimensions it means to,
//! so what is missing, redundant, exempt or not covered is known exactly.

use geometry_engine::drawing::dimensioning::{standard_drawing_auto, Dimension2d};
use geometry_engine::drawing::projection::project_point;
use geometry_engine::drawing::station_graph::{station_completeness, StationCompleteness};
use geometry_engine::drawing::types::{Drawing, ProjectionType};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::extrude::{
    create_face_from_profile_with_plane, extrude_face, ExtrudeOptions,
};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::primitives::curve::{Line, ParameterRange};
use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::readable::adjacency::{attributed_adjacency_graph, FaceGeometry};

const X: [f64; 3] = [1.0, 0.0, 0.0];
const Y: [f64; 3] = [0.0, 1.0, 0.0];
const Z: [f64; 3] = [0.0, 0.0, 1.0];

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

/// An L block 10 thick: x in [0, 40], y in [0, 20], with the corner
/// x in [25, 40], y in [10, 20] cut away. Planes: x = 0, 25, 40; y = 0, 10,
/// 20; z = 0, 10.
fn l_block() -> (BRepModel, SolidId) {
    l_block_at(25.0, 10.0)
}

/// The L block with its inside corner at (`cx`, `cy`): the same faces, by
/// the same ids, wherever the corner is.
fn l_block_at(cx: f64, cy: f64) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let pts = [
        (0.0, 0.0),
        (40.0, 0.0),
        (40.0, cy),
        (cx, cy),
        (cx, 20.0),
        (0.0, 20.0),
    ];
    let edges: Vec<u32> = (0..pts.len())
        .map(|i| line(&mut m, pts[i], pts[(i + 1) % pts.len()]))
        .collect();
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
    .expect("extrude");
    assert!(m.certify_solid(part).is_sound(), "fixture: a sound part");
    (m, part)
}

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        o => panic!("expected a solid, got {o:?}"),
    }
}

/// The face on the plane square to `axis` at `offset`.
fn plane_face(m: &BRepModel, part: SolidId, axis: usize, offset: f64) -> u32 {
    attributed_adjacency_graph(m, part)
        .nodes
        .iter()
        .find(|n| match &n.geometry {
            FaceGeometry::Plane { origin, normal } => {
                normal[axis].abs() > 1.0 - 1e-9 && (origin[axis] - offset).abs() < 1e-9
            }
            _ => false,
        })
        .map(|n| n.face)
        .unwrap_or_else(|| panic!("no plane square to axis {axis} at {offset}"))
}

/// A linear dimension, made from a template of the sheet's own kind, with no
/// drawn ends (so nothing but its faces and value resolves it).
fn dim(
    template: &Dimension2d,
    id: &str,
    kind: &str,
    value: f64,
    entities: Vec<u32>,
    dir: [f64; 3],
) -> Dimension2d {
    let mut d = template.clone();
    d.id = id.to_string();
    d.kind = kind.to_string();
    d.value = value;
    d.label = format!("{value}");
    d.entities = entities;
    d.dir3 = Some(dir);
    d.axis3 = None;
    d.pid = None;
    d.datum = None;
    d.members = Vec::new();
    d.member_points = Vec::new();
    d.chain_from = None;
    d.a = [0.0, 0.0];
    d.b = [0.0, 0.0];
    d
}

/// The automatic sheet of `part` with every dimension replaced by `dims`
/// (all in its first view) and, unless kept, no hole table.
fn sheet_stating(
    m: &BRepModel,
    part: SolidId,
    keep_holes: bool,
    dims: impl FnOnce(&Dimension2d) -> Vec<Dimension2d>,
) -> Drawing {
    let mut sheet = standard_drawing_auto(m, part, uuid::Uuid::nil()).expect("auto sheet");
    let template = sheet
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .next()
        .expect("the automatic sheet has a dimension to copy")
        .clone();
    for v in &mut sheet.views {
        v.dimensions.clear();
    }
    sheet.views[0].dimensions = dims(&template);
    if !keep_holes {
        sheet.hole_sites.clear();
    }
    sheet
}

fn verdict(m: &BRepModel, part: SolidId, sheet: &Drawing) -> StationCompleteness {
    station_completeness(m, part, sheet).expect("the part has a box")
}

fn axis<'a>(
    v: &'a StationCompleteness,
    name: &str,
) -> &'a geometry_engine::drawing::station_graph::AxisCompleteness {
    v.per_axis.iter().find(|a| a.axis == name).expect("axis")
}

/// The L block's extents on all three axes and the step's wall from x = 0.
fn extents_and_wall(m: &BRepModel, part: SolidId, t: &Dimension2d) -> Vec<Dimension2d> {
    vec![
        dim(t, "ex", "extent", 40.0, vec![], X),
        dim(t, "ey", "extent", 20.0, vec![], Y),
        dim(t, "ez", "extent", 10.0, vec![], Z),
        dim(
            t,
            "wall",
            "position",
            25.0,
            vec![plane_face(m, part, 0, 25.0)],
            X,
        ),
    ]
}

/// The step's height (y = 10) is left off: Y reports it missing, named by
/// the step's face, while X and Z are complete. RED before the station graph
/// existed: the certificate's `complete` cannot see a missing step.
#[test]
fn a_step_left_off_is_missing_and_named_by_its_face() {
    let (m, part) = l_block();
    let sheet = sheet_stating(&m, part, false, |t| extents_and_wall(&m, part, t));
    let v = verdict(&m, part, &sheet);
    let step = plane_face(&m, part, 1, 10.0);
    let y = axis(&v, "Y");
    assert_eq!(y.missing.len(), 1, "Y: one group unlocated: {y:?}");
    assert!(
        y.missing[0].faces.contains(&step),
        "Y names the step's face {step}: {y:?}"
    );
    assert!(
        (y.missing[0].offsets[0] - 10.0).abs() < 1e-9,
        "at y = 10: {y:?}"
    );
    assert!(axis(&v, "X").missing.is_empty(), "X is complete: {v:?}");
    assert!(axis(&v, "Z").missing.is_empty(), "Z is complete: {v:?}");
    assert!(!v.all_located());
    assert!(
        v.unresolved.is_empty(),
        "every dimension resolves: {:?}",
        v.unresolved
    );
    // What the agent says and the card shows: one line per axis.
    assert_eq!(v.summary.len(), 3, "{:?}", v.summary);
    assert_eq!(v.summary[0], "X \u{00B7} 3 of 3 located \u{2713}");
    assert_eq!(
        v.summary[1],
        format!(
            "Y \u{00B7} 2 of 3 located \u{2717} \u{00B7} y = 10 (face {step}) located by nothing"
        )
    );
}

/// The certificate carries the station graph: `certify_drawing` -- the
/// production path every sheet's certificate takes -- computes it.
#[test]
fn the_certificate_carries_the_station_graph() {
    let (m, part) = l_block();
    let sheet = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("auto sheet");
    let cert = geometry_engine::drawing::sheet_certificate::certify_drawing(&m, &sheet);
    let stations = cert
        .station_completeness
        .expect("the certificate carries the station graph");
    assert_eq!(stations.per_axis.len(), 3);
    assert_eq!(stations.summary.len(), 3, "{:?}", stations.summary);
}

/// A chain of two 10s and the overall 20 close exactly one cycle, named.
#[test]
fn a_chain_and_its_overall_close_one_redundant_cycle() {
    let (m, part) = l_block();
    let (y0, y10, y20) = (
        plane_face(&m, part, 1, 0.0),
        plane_face(&m, part, 1, 10.0),
        plane_face(&m, part, 1, 20.0),
    );
    let sheet = sheet_stating(&m, part, false, |t| {
        let mut d = extents_and_wall(&m, part, t);
        d.push(dim(t, "lo", "length", 10.0, vec![y0, y10], Y));
        d.push(dim(t, "hi", "length", 10.0, vec![y10, y20], Y));
        d
    });
    let v = verdict(&m, part, &sheet);
    assert!(v.all_located(), "{v:?}");
    let y = axis(&v, "Y");
    assert_eq!(y.redundant.len(), 1, "one cycle on Y: {y:?}");
    let mut cycle = y.redundant[0].dimensions.clone();
    cycle.sort();
    assert_eq!(
        cycle,
        vec!["ey", "hi", "lo"],
        "the cycle names its three dimensions"
    );
    for other in ["X", "Z"] {
        assert!(
            axis(&v, other).redundant.is_empty(),
            "{other}: no cycle: {v:?}"
        );
    }
}

/// From the datum: the step from y = 0 and the overall height. Complete, no
/// redundancy, every station located.
#[test]
fn a_baseline_from_the_datum_is_complete_without_redundancy() {
    let (m, part) = l_block();
    let (y0, y10) = (plane_face(&m, part, 1, 0.0), plane_face(&m, part, 1, 10.0));
    let sheet = sheet_stating(&m, part, false, |t| {
        let mut d = extents_and_wall(&m, part, t);
        d.push(dim(t, "step", "position", 10.0, vec![y0, y10], Y));
        d
    });
    let v = verdict(&m, part, &sheet);
    assert!(v.all_located(), "{v:?}");
    for a in &v.per_axis {
        assert!(a.redundant.is_empty(), "{}: no redundancy: {a:?}", a.axis);
        assert_eq!(
            a.located, a.stations,
            "{}: every station located: {a:?}",
            a.axis
        );
    }
    assert_eq!(axis(&v, "Y").stations, 3, "y = 0, 10, 20");
    assert!(
        v.not_covered.is_empty(),
        "every face is square to an axis: {:?}",
        v.not_covered
    );
}

/// A block with its four vertical edges rounded R3, dimensioned by its
/// extents and the rounds' radius alone: no round is a station, nothing is
/// missing, and the four rounds are counted exempt.
#[test]
fn rounds_stated_by_their_radius_are_exempt() {
    let mut m = BRepModel::new();
    let part = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 30.0, 10.0)
            .expect("box"),
    );
    let vertical: Vec<u32> = m
        .edges
        .iter()
        .filter(|(_, e)| {
            let p = m.vertices.get(e.start_vertex).expect("v").position;
            let q = m.vertices.get(e.end_vertex).expect("v").position;
            (p[0] - q[0]).abs() < 1e-9 && (p[1] - q[1]).abs() < 1e-9
        })
        .map(|(id, _)| id)
        .collect();
    assert_eq!(vertical.len(), 4, "fixture: four vertical edges");
    fillet_edges(
        &mut m,
        part,
        vertical,
        FilletOptions {
            fillet_type: FilletType::Constant(3.0),
            radius: 3.0,
            ..Default::default()
        },
    )
    .expect("R3 on the vertical edges");
    assert!(m.certify_solid(part).is_sound(), "fixture: a sound part");
    let rounds: Vec<u32> = attributed_adjacency_graph(&m, part)
        .nodes
        .iter()
        .filter(|n| !matches!(n.geometry, FaceGeometry::Plane { .. }))
        .map(|n| n.face)
        .collect();
    let sheet = sheet_stating(&m, part, false, |t| {
        vec![
            dim(t, "ex", "extent", 40.0, vec![], X),
            dim(t, "ey", "extent", 30.0, vec![], Y),
            dim(t, "ez", "extent", 10.0, vec![], Z),
            dim(t, "r", "radius", 3.0, rounds.clone(), Z),
        ]
    });
    let v = verdict(&m, part, &sheet);
    assert!(v.all_located(), "no round is owed a position: {v:?}");
    assert_eq!(
        v.blends_exempt,
        rounds.len(),
        "every round is exempt: {v:?}"
    );
}

/// A 40 x 30 x 10 plate whose outline has R3 corners: each corner is a plain
/// cylinder covering a quarter turn, as an imported part carries its rounds
/// (a kernel-made fillet sits on its own surface type, tested above).
/// Stated by the extents and the corners' radius alone, no corner is a
/// station and nothing is missing.
///
/// Mutation: never exempt a cylinder covering under half a turn -> each
/// corner's axis and inner tangent are stations located by nothing -> RED.
#[test]
fn plain_cylinder_rounds_stated_by_their_radius_are_exempt() {
    use geometry_engine::primitives::curve::{Arc, Curve};
    let mut m = BRepModel::new();
    let arc = |m: &mut BRepModel, c: (f64, f64), start_deg: f64| -> u32 {
        let curve = Arc::new(
            Point3::new(c.0, c.1, 0.0),
            Vector3::Z,
            3.0,
            start_deg.to_radians(),
            90f64.to_radians(),
        )
        .expect("arc");
        let p0 = curve.point_at(0.0).expect("start");
        let p1 = curve.point_at(1.0).expect("end");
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
    };
    let edges = vec![
        line(&mut m, (3.0, 0.0), (37.0, 0.0)),
        arc(&mut m, (37.0, 3.0), -90.0),
        line(&mut m, (40.0, 3.0), (40.0, 27.0)),
        arc(&mut m, (37.0, 27.0), 0.0),
        line(&mut m, (37.0, 30.0), (3.0, 30.0)),
        arc(&mut m, (3.0, 27.0), 90.0),
        line(&mut m, (0.0, 27.0), (0.0, 3.0)),
        arc(&mut m, (3.0, 3.0), 180.0),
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
    .expect("extrude");
    assert!(m.certify_solid(part).is_sound(), "fixture: a sound part");
    let corners: Vec<u32> = attributed_adjacency_graph(&m, part)
        .nodes
        .iter()
        .filter(|n| matches!(n.geometry, FaceGeometry::Cylinder { .. }))
        .map(|n| n.face)
        .collect();
    assert_eq!(corners.len(), 4, "fixture: four plain-cylinder corners");
    let sheet = sheet_stating(&m, part, false, |t| {
        vec![
            dim(t, "ex", "extent", 40.0, vec![], X),
            dim(t, "ey", "extent", 30.0, vec![], Y),
            dim(t, "ez", "extent", 10.0, vec![], Z),
            dim(t, "r", "radius", 3.0, corners.clone(), Z),
        ]
    });
    let v = verdict(&m, part, &sheet);
    assert!(v.all_located(), "no corner is owed a position: {v:?}");
    assert_eq!(v.blends_exempt, 4, "the four corners are exempt: {v:?}");
    let mut named = corners.clone();
    named.sort_unstable();
    assert_eq!(v.blend_faces, named, "the exempt corners are named: {v:?}");
}

/// A chamfered edge's face is square to no axis: listed `not_covered` --
/// never claimed complete -- unless a chamfer callout states it.
#[test]
fn an_angled_face_is_not_covered_unless_a_chamfer_states_it() {
    let mut m = BRepModel::new();
    let part = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 30.0, 10.0)
            .expect("box"),
    );
    let top_front = m
        .edges
        .iter()
        .find(|(_, e)| {
            let p = m.vertices.get(e.start_vertex).expect("v").position;
            let q = m.vertices.get(e.end_vertex).expect("v").position;
            [p, q]
                .iter()
                .all(|v| (v[1] + 15.0).abs() < 1e-9 && (v[2] - 5.0).abs() < 1e-9)
        })
        .map(|(id, _)| id)
        .expect("the top front edge");
    chamfer_edges(
        &mut m,
        part,
        vec![top_front],
        ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(2.0),
            distance1: 2.0,
            distance2: 2.0,
            symmetric: true,
            ..Default::default()
        },
    )
    .expect("2 x 45 chamfer");
    assert!(m.certify_solid(part).is_sound(), "fixture: a sound part");
    let angled: Vec<u32> = attributed_adjacency_graph(&m, part)
        .nodes
        .iter()
        // The chamfer face: the one face that is not a plane square to an
        // axis (the kernel may carry it on a plane or on its own surface).
        .filter(|n| {
            !matches!(&n.geometry,
                FaceGeometry::Plane { normal, .. } if normal.iter().any(|c| c.abs() > 1.0 - 1e-6))
        })
        .map(|n| n.face)
        .collect();
    assert_eq!(angled.len(), 1, "fixture: one chamfer face");
    let extents = |t: &Dimension2d| {
        vec![
            dim(t, "ex", "extent", 40.0, vec![], X),
            dim(t, "ey", "extent", 30.0, vec![], Y),
            dim(t, "ez", "extent", 10.0, vec![], Z),
        ]
    };
    let bare = verdict(&m, part, &sheet_stating(&m, part, false, extents));
    assert_eq!(
        bare.not_covered, angled,
        "the chamfer face is not covered: {bare:?}"
    );
    let stated = verdict(
        &m,
        part,
        &sheet_stating(&m, part, false, |t| {
            let mut d = extents(t);
            d.push(dim(t, "c", "chamfer", 2.0, angled.clone(), X));
            d
        }),
    );
    assert!(
        stated.not_covered.is_empty(),
        "a chamfer callout states it: {stated:?}"
    );
}

/// A plate with a bore located only by the hole table: the bore's axis (and
/// its tangents, tied to it by the diameter) is located on both table axes.
#[test]
fn a_hole_table_row_locates_its_bore() {
    use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
    let mut m = BRepModel::new();
    let plate = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(60.0, 40.0, 10.0)
            .expect("plate"),
    );
    let bore = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(12.0, -6.0, -20.0), Vector3::Z, 4.0, 40.0)
            .expect("bore"),
    );
    let part = boolean_operation(
        &mut m,
        plate,
        bore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("bore through the plate");
    let sheet = sheet_stating(&m, part, true, |t| {
        vec![
            dim(t, "ex", "extent", 60.0, vec![], X),
            dim(t, "ey", "extent", 40.0, vec![], Y),
            dim(t, "ez", "extent", 10.0, vec![], Z),
        ]
    });
    assert_eq!(sheet.hole_sites.len(), 1, "fixture: one hole-table row");
    let v = verdict(&m, part, &sheet);
    for a in ["X", "Y"] {
        assert!(
            axis(&v, a).missing.is_empty(),
            "{a}: the bore is located by its row: {v:?}"
        );
    }
    let without = verdict(
        &m,
        part,
        &sheet_stating(&m, part, false, |t| {
            vec![
                dim(t, "ex", "extent", 60.0, vec![], X),
                dim(t, "ey", "extent", 40.0, vec![], Y),
                dim(t, "ez", "extent", 10.0, vec![], Z),
            ]
        }),
    );
    assert!(
        !axis(&without, "X").missing.is_empty() && !axis(&without, "Y").missing.is_empty(),
        "without its row the bore is located by nothing: {without:?}"
    );
}

/// The automatic sheet of the L block draws every dimension on the stations
/// it measures; a length whose drawn end is moved 3 mm off its plane is
/// reported off its station, with both positions.
#[test]
fn a_dimension_drawn_off_its_plane_is_reported() {
    let (m, part) = l_block();
    let auto = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("auto sheet");
    let v = verdict(&m, part, &auto);
    assert!(
        v.off_station.is_empty(),
        "the automatic sheet draws on its stations: {:?}",
        v.off_station
    );

    let (y0, y10) = (plane_face(&m, part, 1, 0.0), plane_face(&m, part, 1, 10.0));
    let draw = |shift: f64| {
        let mut sheet = sheet_stating(&m, part, false, |t| {
            let mut d = extents_and_wall(&m, part, t);
            let mut step = dim(t, "step", "position", 10.0, vec![y0, y10], Y);
            step.a = project_point(ProjectionType::Top, Point3::new(5.0, 0.0, 0.0));
            let b = project_point(ProjectionType::Top, Point3::new(5.0, 10.0, 0.0));
            step.b = [b[0], b[1] + shift];
            d.push(step);
            d
        });
        sheet.views[0].projection = ProjectionType::Top;
        verdict(&m, part, &sheet)
    };
    assert!(draw(0.0).off_station.is_empty(), "drawn on its planes");
    let off = draw(3.0);
    assert_eq!(off.off_station.len(), 1, "{:?}", off.off_station);
    assert_eq!(off.off_station[0].dimension, "step");
    assert!(
        off.all_located(),
        "an off-station dimension still locates: {off:?}"
    );
}

/// The dimensions of the automatic sheet that the station graph owed
/// (spec step 3): measured from the part's end, `datum.kind == "station"`.
fn owed(sheet: &Drawing) -> Vec<Dimension2d> {
    sheet
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .filter(|d| d.datum.as_ref().is_some_and(|x| x.kind == "station"))
        .cloned()
        .collect()
}

/// Step 3: the automatic sheet states what the station graph owes. The L
/// block's table locates neither the wall at x = 25 nor the step at y = 10
/// (it holds the box's extents and nothing between); the sheet now carries
/// one length from the part's end to each -- 25 along X, 10 along Y, each
/// naming its face and the face at the end -- and its certificate finds
/// every station on every axis located, each owed length re-measured on the
/// live model and consistent, closing no cycle. RED before step 3: the
/// automatic sheet left both unlocated.
///
/// Mutation: owe nothing -> the sheet carries no owed length, X and Y
/// missing -> RED.
#[test]
fn the_automatic_sheet_states_what_the_station_graph_owes() {
    let (m, part) = l_block();
    let sheet = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("auto sheet");
    let mut values: Vec<(String, f64, Vec<u32>)> = owed(&sheet)
        .iter()
        .map(|d| {
            let k = d
                .dir3
                .map_or(9, |v| (0..3).find(|&i| v[i].abs() > 0.5).unwrap_or(9));
            (
                ["X", "Y", "Z"].get(k).unwrap_or(&"?").to_string(),
                d.value,
                d.entities.clone(),
            )
        })
        .collect();
    values.sort_by(|a, b| a.0.cmp(&b.0));
    let (wall, x0) = (plane_face(&m, part, 0, 25.0), plane_face(&m, part, 0, 0.0));
    let (step, y0) = (plane_face(&m, part, 1, 10.0), plane_face(&m, part, 1, 0.0));
    assert_eq!(
        values,
        vec![
            ("X".to_string(), 25.0, vec![wall, x0]),
            ("Y".to_string(), 10.0, vec![step, y0]),
        ],
        "one length from the end to the wall and one to the step"
    );

    let cert = geometry_engine::drawing::sheet_certificate::certify_drawing(&m, &sheet);
    let stations = cert.station_completeness.clone().expect("station graph");
    assert!(stations.all_located(), "{:?}", stations.summary);
    for a in &stations.per_axis {
        assert!(a.redundant.is_empty(), "{} closes no cycle: {a:?}", a.axis);
    }
    let owed_facts: Vec<_> = cert
        .facts
        .iter()
        .filter(|f| f.datum.as_ref().is_some_and(|d| d.kind == "station"))
        .collect();
    assert_eq!(owed_facts.len(), 2, "{owed_facts:?}");
    for f in owed_facts {
        assert_eq!(
            f.live.verdict,
            geometry_engine::drawing::sheet_certificate::SheetVerdict::Consistent,
            "{f:?}"
        );
    }
    assert!(cert.sound, "{:?}", cert.counts);
}

/// An owed length is re-measured between its faces on the LIVE model, not
/// looked up in a table: the L block's sheet, certified against the same
/// block with its corner moved to (22, 12), reads its 25 and 10 stale with
/// the live 22 and 12 -- and the sheet unsound.
///
/// Mutation: certify an owed length as consistent without re-measuring ->
/// RED.
#[test]
fn an_owed_length_is_remeasured_on_the_live_model() {
    let (m, part) = l_block();
    let sheet = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("auto sheet");
    let (moved, moved_part) = l_block_at(22.0, 12.0);
    assert_eq!(moved_part, part, "fixture: the same solid id");
    assert_eq!(
        plane_face(&moved, moved_part, 0, 22.0),
        plane_face(&m, part, 0, 25.0),
        "fixture: the wall keeps its face id"
    );
    let cert = geometry_engine::drawing::sheet_certificate::certify_drawing(&moved, &sheet);
    let mut live: Vec<(f64, Option<f64>, String)> = cert
        .facts
        .iter()
        .filter(|f| f.datum.as_ref().is_some_and(|d| d.kind == "station"))
        .map(|f| {
            (
                f.value.unwrap_or(0.0),
                f.live.measured,
                format!("{:?}", f.live.verdict),
            )
        })
        .collect();
    live.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    assert_eq!(live.len(), 2, "{live:?}");
    assert_eq!(live[0].0, 10.0);
    assert!((live[0].1.unwrap_or(0.0) - 12.0).abs() < 1e-9, "{live:?}");
    assert_eq!(live[1].0, 25.0);
    assert!((live[1].1.unwrap_or(0.0) - 22.0).abs() < 1e-9, "{live:?}");
    assert!(live.iter().all(|l| l.2 == "Stale"), "{live:?}");
    assert!(!cert.sound, "a stale owed length makes the sheet unsound");
}

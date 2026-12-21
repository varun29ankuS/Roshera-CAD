// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Positions and lengths go to the view where their feature is true shape
//! and VISIBLE (drawings round D-A, F2).
//!
//! Practice (ISO 129-1, ASME Y14.5): dimension a feature where it shows its
//! true shape, to visible lines. A bore's position went to the view with
//! the largest projected span, ties to the lowest index -- FRONT -- where
//! the bore is a pair of hidden lines (the linkage's FRONT ladder of
//! locations to dashed holes, DIMENSIONING_AUDIT section 4.2).

use geometry_engine::drawing::dimensioning::standard_drawing_auto;
use geometry_engine::drawing::types::{Drawing, ProjectionType};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::readable::bore_face_ids;

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        o => panic!("{o:?}"),
    }
}

/// An angle bracket: a base plate 90 x 50 x 8 with an upright flange 10
/// thick standing 40 high along its back edge, and three through holes in
/// the plate of three sizes (so each is located on its own, not as a
/// pattern). In FRONT and RIGHT the holes are hidden lines; in TOP they are
/// circles.
fn bracket_with_three_holes() -> (BRepModel, SolidId) {
    bracket(false)
}

/// The bracket with a top flange 90 x 50 x 8 on its upright (z in [38, 46]):
/// a C section whose top flange covers the plate, so the holes are hidden
/// lines in EVERY view -- circles only in TOP.
fn channel_with_three_covered_holes() -> (BRepModel, SolidId) {
    bracket(true)
}

fn bracket(covered: bool) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("vc-plate".to_string()));
    let plate = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(90.0, 50.0, 8.0)
            .unwrap(),
    );
    m.set_event_key(Some("vc-flange-tool".to_string()));
    // The flange: x in [-45, 45], y in [15, 25], z in [2, 42] -- the box
    // primitive is centred on the origin, moved so it overlaps the plate's
    // top half (a proper union, no coincident faces).
    let flange = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(90.0, 10.0, 40.0)
            .unwrap(),
    );
    geometry_engine::operations::transform::transform_solid(
        &mut m,
        flange,
        geometry_engine::math::Matrix4::translation(0.0, 20.0, 22.0),
        geometry_engine::operations::transform::TransformOptions::default(),
    )
    .expect("move the flange");
    m.set_event_key(Some("vc-flange".to_string()));
    let mut s = boolean_operation(
        &mut m,
        plate,
        flange,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .expect("flange");
    if covered {
        m.set_event_key(Some("vc-top-tool".to_string()));
        let top = solid(
            TopologyBuilder::new(&mut m)
                .create_box_3d(90.0, 50.0, 8.0)
                .unwrap(),
        );
        geometry_engine::operations::transform::transform_solid(
            &mut m,
            top,
            geometry_engine::math::Matrix4::translation(0.0, 0.0, 42.0),
            geometry_engine::operations::transform::TransformOptions::default(),
        )
        .expect("move the top flange");
        m.set_event_key(Some("vc-top".to_string()));
        s = boolean_operation(&mut m, s, top, BooleanOp::Union, BooleanOptions::default())
            .expect("top flange");
    }
    for (i, (x, r)) in [(-28.0, 3.0), (0.0, 4.0), (28.0, 5.0)]
        .into_iter()
        .enumerate()
    {
        m.set_event_key(Some(format!("vc-drill-tool-{i}")));
        let c = solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(x, -8.0, -10.0), Vector3::Z, r, 20.0)
                .unwrap(),
        );
        m.set_event_key(Some(format!("vc-drill-{i}")));
        s = boolean_operation(
            &mut m,
            s,
            c,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("drill");
    }
    m.set_event_key(None);
    assert!(m.certify_solid(s).is_sound(), "fixture: a sound part");
    (m, s)
}

fn view_index(d: &Drawing, p: ProjectionType) -> usize {
    d.views
        .iter()
        .position(|v| v.projection == p)
        .unwrap_or_else(|| panic!("no {p:?} view"))
}

/// Every position of a bore is stated in TOP, where the bores are circles,
/// and none in FRONT or RIGHT, where they are hidden lines.
///
/// Mutation: take `position` out of the axial kinds in
/// `dedup_dimensions_global` -> the X positions go to FRONT -> RED.
#[test]
fn hole_positions_go_to_the_view_where_the_holes_are_circles() {
    let (m, s) = bracket_with_three_holes();
    let bores = bore_face_ids(&m, s);
    assert_eq!(bores.len(), 3, "fixture: three bores");
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let top = view_index(&d, ProjectionType::Top);
    let mut positions = Vec::new();
    for (vi, v) in d.views.iter().enumerate() {
        for x in v
            .dimensions
            .iter()
            .filter(|x| x.kind == "position" && x.entities.iter().any(|e| bores.contains(e)))
        {
            positions.push((vi, v.name.clone(), x.label.clone()));
        }
    }
    let listing = d
        .views
        .iter()
        .map(|v| {
            format!(
                "{}: {}",
                v.name,
                v.dimensions
                    .iter()
                    .map(|x| format!("{}={}", x.kind, x.label))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        positions.len() >= 3,
        "fixture: the bores are located by positions:\n{listing}"
    );
    for (vi, name, label) in &positions {
        assert_eq!(
            *vi, top,
            "position {label} is in {name}, not TOP:\n{listing}"
        );
    }
}

/// Holes hidden in every view (under a top flange) are still located where
/// they are circles: visibility cannot choose, the view along their axis
/// does -- TOP, not FRONT.
///
/// Mutation: take `position` out of the axial kinds in
/// `dedup_dimensions_global` -> FRONT (the lowest index) -> RED.
#[test]
fn covered_hole_positions_go_to_the_view_along_their_axis() {
    let (m, s) = channel_with_three_covered_holes();
    let bores = bore_face_ids(&m, s);
    assert_eq!(bores.len(), 3, "fixture: three bores");
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let top = view_index(&d, ProjectionType::Top);
    let positions: Vec<(usize, String, String)> = d
        .views
        .iter()
        .enumerate()
        .flat_map(|(vi, v)| {
            v.dimensions
                .iter()
                .filter(|x| x.kind == "position" && x.entities.iter().any(|e| bores.contains(e)))
                .map(move |x| (vi, v.name.clone(), x.label.clone()))
        })
        .collect();
    assert!(
        positions.len() >= 3,
        "fixture: located by positions {positions:?}"
    );
    for (vi, name, label) in &positions {
        assert_eq!(*vi, top, "position {label} is in {name}, not TOP");
    }
}

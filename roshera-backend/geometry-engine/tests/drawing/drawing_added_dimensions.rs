// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Dimensions ADDED to a sheet (drawing tools slice 2, section C): the agent
//! chooses what to dimension and where; the kernel measures every number,
//! records what was measured by the persistent ids of the faces, re-measures
//! it on every rebuild, and certifies it like every other dimension --
//! consistent, stale when the part moved, dangling when a face is gone.

use geometry_engine::drawing::added_dimension::{
    materialize_added_dimensions, plan_add, plan_add_group, plan_count, plan_delete, plan_reattach,
    plan_restore, plan_restyle, suppressed_dimensions, Along, CalloutKind, CountMode,
    DimensionRequest, FeaturePick, GroupStyle, ReattachRequest, RestyleRequest, Side,
};

/// The bored block with a second, smaller hole cut after it (its own event):
/// an edit of the part that does not touch the faces an added dimension
/// names.
fn bored_block_and_a_second_hole() -> (BRepModel, SolidId) {
    let (mut m, s) = bored_block();
    m.set_event_key(Some("tool-2".to_string()));
    let c = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(12.0, 12.0, -15.0), Vector3::Z, 2.0, 30.0)
            .unwrap(),
    );
    m.set_event_key(Some("hole-2".to_string()));
    let s = boolean_operation(
        &mut m,
        s,
        c,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap();
    m.set_event_key(None);
    (m, s)
}

/// A 60 x 40 x 10 plate with two Ø8 bosses on top, at x = -15 and x = +15.
fn plate_with_two_bosses() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("plate".to_string()));
    let mut s = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(60.0, 40.0, 10.0)
            .unwrap(),
    );
    for (i, x) in [-15.0, 15.0].into_iter().enumerate() {
        m.set_event_key(Some(format!("boss-tool-{i}")));
        let boss = solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(x, 0.0, 5.0), Vector3::Z, 4.0, 10.0)
                .unwrap(),
        );
        m.set_event_key(Some(format!("boss-{i}")));
        s = boolean_operation(&mut m, s, boss, BooleanOp::Union, BooleanOptions::default())
            .unwrap();
    }
    m.set_event_key(None);
    (m, s)
}

/// A 60 x 40 x 10 block with two Ø6 holes along Z at x = -15 and x = +15:
/// a linear pattern of two.
fn twice_bored_block() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("block".to_string()));
    let mut s = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(60.0, 40.0, 10.0)
            .unwrap(),
    );
    for (i, x) in [-15.0, 15.0].into_iter().enumerate() {
        m.set_event_key(Some(format!("drill-{i}")));
        let c = solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(x, 0.0, -10.0), Vector3::Z, 3.0, 20.0)
                .unwrap(),
        );
        m.set_event_key(Some(format!("hole-{i}")));
        s = boolean_operation(
            &mut m,
            s,
            c,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .unwrap();
    }
    m.set_event_key(None);
    (m, s)
}

/// An Ø85 x 12 flange with a Ø22 bore and four Ø11 holes on a Ø60 pitch
/// circle (the round-part fixture of `drawing_round_part.rs`).
fn bolted_flange() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let cyl = |m: &mut BRepModel, key: &str, x: f64, y: f64, z: f64, r: f64, h: f64| {
        m.set_event_key(Some(key.to_string()));
        solid(
            TopologyBuilder::new(m)
                .create_cylinder_3d(Point3::new(x, y, z), Vector3::Z, r, h)
                .unwrap(),
        )
    };
    let mut s = cyl(&mut m, "disc", 0.0, 0.0, 0.0, 42.5, 12.0);
    let bore = cyl(&mut m, "bore-tool", 0.0, 0.0, -1.0, 11.0, 14.0);
    m.set_event_key(Some("bore".to_string()));
    s = boolean_operation(
        &mut m,
        s,
        bore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap();
    for (i, (x, y)) in [(30.0, 0.0), (0.0, 30.0), (-30.0, 0.0), (0.0, -30.0)]
        .into_iter()
        .enumerate()
    {
        let h = cyl(&mut m, &format!("bolt-tool-{i}"), x, y, -1.0, 5.5, 14.0);
        m.set_event_key(Some(format!("bolt-{i}")));
        s = boolean_operation(
            &mut m,
            s,
            h,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .unwrap();
    }
    m.set_event_key(None);
    (m, s)
}

/// A 40 x 30 x 10 box with its top front edge chamfered 2 x 45°.
fn chamfered_box() -> (BRepModel, SolidId, u32) {
    use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
    let (mut m, part) = block("block", 40.0, 30.0, 10.0);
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
    m.set_event_key(Some("chamfer".to_string()));
    let bevel = chamfer_edges(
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
    m.set_event_key(None);
    let bevel = *bevel.first().expect("the bevel face");
    (m, part, bevel)
}

/// The sheet without the automatic callouts of `kind` on any of `faces`:
/// what the agent adds is then the kernel's own recognition, not a second
/// statement of the automatic one (a repetition the drawing policy judges).
fn without(mut d: Drawing, kind: &str, faces: &[u32]) -> Drawing {
    for v in &mut d.views {
        v.dimensions
            .retain(|x| !(x.kind == kind && x.entities.iter().any(|f| faces.contains(f))));
    }
    d
}

/// C4: a hole PATTERN's callout, from the kernel's recognition of the two
/// equal holes -- "2× Ø6 THRU" -- certified consistent.
///
/// Mutation: invert the count test in `callout_record`'s pattern lookup ->
/// no pattern record is found -> RED.
#[test]
fn a_pattern_callout_is_the_kernels_recognition() {
    let (m, s) = twice_bored_block();
    let holes = cylinder_faces(&m, s, 3.0);
    let d = without(sheet(&m, s), "hole_callout", &holes);
    let plan = plan_add(
        &m,
        &d,
        "TOP",
        &DimensionRequest::Callout {
            callout: CalloutKind::Pattern,
            face: holes[0],
        },
        "agent",
    )
    .expect("a pattern callout");
    let x = find(&plan.drawing, &plan.dimensions[0]);
    assert_eq!(x.kind, "hole_callout");
    assert!(
        x.label.starts_with("2\u{00D7}") && x.label.contains("\u{00D8}6"),
        "{}",
        x.label
    );
    let cert = certify_drawing(&m, &plan.drawing);
    assert_eq!(fact(&cert.facts, x).live.verdict, SheetVerdict::Consistent);
}

/// C4: a bolt circle's PITCH CIRCLE, from the round part's recognition --
/// "Ø60 PCD" -- certified consistent.
///
/// Mutation: look the PCD up under another kind in `callout_record` -> no
/// record -> RED.
#[test]
fn a_pitch_circle_callout_is_the_kernels_recognition() {
    let (m, s) = bolted_flange();
    let holes = cylinder_faces(&m, s, 5.5);
    let d = without(sheet(&m, s), "pcd", &holes);
    let plan = plan_add(
        &m,
        &d,
        "TOP",
        &DimensionRequest::Callout {
            callout: CalloutKind::Pcd,
            face: holes[0],
        },
        "agent",
    )
    .expect("a pitch circle callout");
    let x = find(&plan.drawing, &plan.dimensions[0]);
    assert_eq!(x.kind, "pcd");
    assert!((x.value - 60.0).abs() < 1e-6, "{}", x.value);
    assert!(x.label.contains("60"), "{}", x.label);
    let cert = certify_drawing(&m, &plan.drawing);
    assert_eq!(fact(&cert.facts, x).live.verdict, SheetVerdict::Consistent);
}

/// C4, never invented: a planar 2 x 45° chamfer on a box edge is one the
/// drafting table does not recognise as a chamfer callout (the automatic
/// sheet states none), so asking for its chamfer callout is refused typed,
/// naming the face -- the kernel does not make one up.
#[test]
fn a_chamfer_the_kernel_does_not_recognise_is_refused() {
    let (m, s, bevel) = chamfered_box();
    let d = sheet(&m, s);
    assert!(
        d.views
            .iter()
            .flat_map(|v| v.dimensions.iter())
            .all(|x| x.kind != "chamfer"),
        "fixture: the table states no chamfer on this part"
    );
    let err = plan_add(
        &m,
        &d,
        "RIGHT",
        &DimensionRequest::Callout {
            callout: CalloutKind::Chamfer,
            face: bevel,
        },
        "agent",
    )
    .unwrap_err();
    assert_eq!(err.reason, "not_a_chamfer", "{err}");
    assert!(d.added_dimensions.is_empty());
}
/// The persistent ids an added dimension names survive an unrelated edit of
/// the part: a second hole cut elsewhere (a boolean, which re-mints faces)
/// leaves the far face and the bore resolvable, so the rebuilt sheet draws
/// the dimension again, re-measured. (What the persistent-id lineage of a
/// boolean actually does here is the finding this test pins.)
#[test]
fn an_added_dimension_survives_an_unrelated_boolean() {
    let (m1, s1) = bored_block();
    let d1 = sheet(&m1, s1);
    let x_hi = plane_face(&m1, s1, 0, 20.0);
    let bore = cylinder_faces(&m1, s1, 5.0)[0];
    let plan = plan_add(
        &m1,
        &d1,
        "TOP",
        &DimensionRequest::Linear {
            from: plane(x_hi),
            to: FeaturePick::Axis { face: bore },
            along: Along::X,
        },
        "agent",
    )
    .expect("far face to the bore");
    let id = plan.dimensions[0].clone();

    let (m2, s2) = bored_block_and_a_second_hole();
    let mut d2 = sheet(&m2, s2);
    d2.added_dimensions = plan.drawing.added_dimensions.clone();
    let drawn = materialize_added_dimensions(&m2, &mut d2, None);
    assert_eq!(drawn.len(), 1);
    assert!(
        drawn[0].refused.is_none(),
        "the faces it names survived the second hole: {:?}",
        drawn[0].refused
    );
    let x = find(&d2, &id);
    assert!((x.value - 20.0).abs() < 1e-9, "re-measured: {}", x.value);
    let cert = certify_drawing(&m2, &d2);
    assert_eq!(fact(&cert.facts, x).live.verdict, SheetVerdict::Consistent);
}

/// A diameter the automatic sheet states, added again in another view, is a
/// repetition the layout check counts (what the drawing policy's
/// `std.iso129_1.dimension_once` reads): the restatement carries the table
/// record's identity, so it cannot slip past as a different dimension.
///
/// Mutation: drop the record-direction adoption in `draw_one` -> the
/// restated diameter's direction differs from the table's and the check
/// counts no repetition -> RED.
#[test]
fn a_restated_diameter_is_a_repetition_the_standard_sees() {
    let (m, s) = plate_with_two_bosses();
    let d = sheet(&m, s);
    let bosses = cylinder_faces(&m, s, 4.0);
    // The boss whose diameter the sheet inks (a count's head names one).
    let boss = d
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .filter(|x| x.kind == "diameter")
        .find_map(|x| x.entities.iter().copied().find(|f| bosses.contains(f)))
        .expect("fixture: the automatic sheet states a boss's diameter");
    let redundant = |d: &Drawing| {
        geometry_engine::drawing::verify::verify_drawing(d)
            .issues
            .iter()
            .filter(|i| {
                i.kind == geometry_engine::drawing::verify::DrawingIssueKind::RedundantDimension
            })
            .count()
    };
    let stated_in = d
        .views
        .iter()
        .find(|v| {
            v.dimensions
                .iter()
                .any(|x| x.kind == "diameter" && x.entities.contains(&boss))
        })
        .map(|v| v.name.clone())
        .expect("fixture: the automatic sheet states the boss's diameter");
    let other = ["FRONT", "TOP", "RIGHT"]
        .into_iter()
        .find(|v| {
            *v != stated_in
                && plan_add(
                    &m,
                    &d,
                    v,
                    &DimensionRequest::Diameter { face: boss },
                    "agent",
                )
                .is_ok()
        })
        .expect("another view shows the boss");
    let plan = plan_add(
        &m,
        &d,
        other,
        &DimensionRequest::Diameter { face: boss },
        "agent",
    )
    .unwrap();
    assert!(
        redundant(&plan.drawing) > redundant(&d),
        "the boss's diameter stated in {stated_in} and again in {other} is counted a repetition"
    );
}

/// C8 on the automatic sheet: the two bosses' locations from the plate's
/// corner, restyled as a CHAIN, state the second from the first (30, not
/// 45), each link re-measured consistent, the sheet as complete as before;
/// a rebuilt sheet re-applies the chain; restyled back to a baseline the
/// locations read from the corner again.
///
/// Mutation: drop `apply_chains` from `materialize_in_frame` -> the rebuilt
/// sheet loses the chain -> RED.
#[test]
fn automatic_locations_are_restyled_as_a_chain_and_back() {
    let (m, s) = plate_with_two_bosses();
    let d = sheet(&m, s);
    // Two placed locations of the bosses from one datum along X, in one view.
    let layout = compute_layout(&d);
    let mut found: Option<(String, Vec<Dimension2d>)> = None;
    for (vi, v) in d.views.iter().enumerate() {
        let xs: Vec<Dimension2d> = v
            .dimensions
            .iter()
            .filter(|x| {
                x.kind == "position"
                    && x.dir3.is_some_and(|u| u[0].abs() > 1.0 - 1e-9)
                    && x.datum.is_some()
                    && layout
                        .dimensions
                        .iter()
                        .any(|p| p.owner_view == vi && p.dim_id == x.id)
            })
            .cloned()
            .collect();
        if xs.len() >= 2 {
            found = Some((v.name.clone(), xs));
            break;
        }
    }
    let (view, xs) = found.expect("fixture: a view inks two boss locations along X from one datum");
    let mut values: Vec<f64> = xs.iter().map(|x| x.value).collect();
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(values, vec![15.0, 45.0], "{view}: {xs:?}");
    let ids: Vec<String> = xs.iter().map(|x| x.id.clone()).collect();
    let before = certify_drawing(&m, &d);

    let chain = plan_restyle(
        &m,
        &d,
        &RestyleRequest {
            dimensions: ids.clone(),
            view: None,
            along: None,
            style: GroupStyle::Chain,
        },
    )
    .expect("restyled as a chain");
    let mut now: Vec<f64> = ids.iter().map(|i| find(&chain.drawing, i).value).collect();
    now.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(now, vec![15.0, 30.0], "the second from the first");
    let cert = certify_drawing(&m, &chain.drawing);
    for i in &ids {
        let x = find(&chain.drawing, i);
        assert_eq!(
            fact(&cert.facts, x).live.verdict,
            SheetVerdict::Consistent,
            "{i} re-measured at both ends"
        );
    }
    assert_eq!(
        cert.omissions.len(),
        before.omissions.len(),
        "the chain states what the baseline stated"
    );

    // Rebuilt: the automatic sheet again, the edits re-applied.
    let mut rebuilt = sheet(&m, s);
    rebuilt.dimension_edits = chain.drawing.dimension_edits.clone();
    materialize_added_dimensions(&m, &mut rebuilt, None);
    let mut again: Vec<f64> = ids.iter().map(|i| find(&rebuilt, i).value).collect();
    again.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(again, vec![15.0, 30.0], "the rebuilt sheet keeps the chain");

    let back = plan_restyle(
        &m,
        &chain.drawing,
        &RestyleRequest {
            dimensions: ids.clone(),
            view: None,
            along: None,
            style: GroupStyle::Baseline,
        },
    )
    .expect("back to a baseline");
    let mut base: Vec<f64> = ids.iter().map(|i| find(&back.drawing, i).value).collect();
    base.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(base, vec![15.0, 45.0], "from the corner again");
    assert!(ids
        .iter()
        .all(|i| find(&back.drawing, i).chain_from.is_none()));
}

/// A tangent of the bore, from the block's -x face along X: the bore's
/// left tangent stands 15 from it (the block's half width 20, minus 5).
///
/// Mutation: swap the two sides in `station` -> 25 -> RED.
#[test]
fn a_length_to_a_tangent_line_is_measured() {
    let (m, s) = bored_block();
    let d = sheet(&m, s);
    let bore = cylinder_faces(&m, s, 5.0)[0];
    let x_min = plane_face(&m, s, 0, -20.0);
    let plan = plan_add(
        &m,
        &d,
        "TOP",
        &DimensionRequest::Linear {
            from: plane(x_min),
            to: FeaturePick::Tangent {
                face: bore,
                side: Side::Min,
            },
            along: Along::X,
        },
        "agent",
    )
    .expect("a length to a tangent");
    let x = find(&plan.drawing, &plan.dimensions[0]);
    assert!((x.value - 15.0).abs() < 1e-9, "{}", x.value);
    let to_axis = plan_add(
        &m,
        &d,
        "TOP",
        &DimensionRequest::Linear {
            from: plane(x_min),
            to: FeaturePick::Axis { face: bore },
            along: Along::Horizontal,
        },
        "agent",
    )
    .expect("a length to the bore's axis");
    assert!((find(&to_axis.drawing, &to_axis.dimensions[0]).value - 20.0).abs() < 1e-9);
}
use geometry_engine::drawing::dimension_edit::{DimTolerance, DimensionEdit, Waiver};
use geometry_engine::drawing::dimensioning::{standard_drawing_auto, Dimension2d};
use geometry_engine::drawing::layout::compute_layout;
use geometry_engine::drawing::sheet_certificate::{certify_drawing, SheetFact, SheetVerdict};
use geometry_engine::drawing::station_graph::station_completeness;
use geometry_engine::drawing::svg::render_drawing_svg;
use geometry_engine::drawing::types::Drawing;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::readable::adjacency::{attributed_adjacency_graph, FaceGeometry};
use std::collections::BTreeMap;

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        o => panic!("expected a solid, got {o:?}"),
    }
}

/// A box `x` by `y` by `z`, centred on the origin, made under event key
/// `key`: the same key mints the same persistent face ids.
fn block(key: &str, x: f64, y: f64, z: f64) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some(key.to_string()));
    let s = solid(TopologyBuilder::new(&mut m).create_box_3d(x, y, z).unwrap());
    m.set_event_key(None);
    (m, s)
}

/// A 40 x 40 x 20 block with a Ø10 bore through it along Z.
fn bored_block() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("block".to_string()));
    let b = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 20.0)
            .unwrap(),
    );
    m.set_event_key(Some("tool".to_string()));
    let c = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -15.0), Vector3::Z, 5.0, 30.0)
            .unwrap(),
    );
    m.set_event_key(Some("bore".to_string()));
    let s = boolean_operation(
        &mut m,
        b,
        c,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap();
    m.set_event_key(None);
    (m, s)
}

/// A 60 x 40 x 10 plate with two equal R8 notches cut into its long edges.
fn twice_notched_plate() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("plate".to_string()));
    let mut plate = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(60.0, 40.0, 10.0)
            .unwrap(),
    );
    for (i, (x, y)) in [(-10.0, -20.0), (10.0, 20.0)].iter().enumerate() {
        m.set_event_key(Some(format!("notch-tool-{i}")));
        let tool = solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(*x, *y, -10.0), Vector3::Z, 8.0, 30.0)
                .unwrap(),
        );
        m.set_event_key(Some(format!("notch-{i}")));
        plate = boolean_operation(
            &mut m,
            plate,
            tool,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .unwrap();
    }
    m.set_event_key(None);
    (m, plate)
}

/// A stepped block: a 40 x 20 x 10 base (z in [-5, 5]) with a 20 x 20 x 10
/// step on its -x half (z in [5, 15]). Planes square to Z at -5, 5 and 15.
fn stepped_block() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("base".to_string()));
    let base = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 20.0, 10.0)
            .unwrap(),
    );
    m.set_event_key(Some("step-tool".to_string()));
    let step = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(20.0, 20.0, 10.0)
            .unwrap(),
    );
    // Moved to x in [-20, 0], z in [5, 15].
    geometry_engine::operations::transform::transform_solid(
        &mut m,
        step,
        geometry_engine::math::Matrix4::from_translation(&Vector3::new(-10.0, 0.0, 10.0)),
        geometry_engine::operations::transform::TransformOptions::default(),
    )
    .unwrap();
    m.set_event_key(Some("step".to_string()));
    let s = boolean_operation(
        &mut m,
        base,
        step,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .unwrap();
    m.set_event_key(None);
    (m, s)
}

/// The face on the plane square to `axis` at `offset`.
fn plane_face(m: &BRepModel, s: SolidId, axis: usize, offset: f64) -> u32 {
    attributed_adjacency_graph(m, s)
        .nodes
        .iter()
        .find(|n| match &n.geometry {
            FaceGeometry::Plane { origin, normal } => {
                normal[axis].abs() > 1.0 - 1e-9 && (origin[axis] - offset).abs() < 1e-6
            }
            _ => false,
        })
        .map(|n| n.face)
        .unwrap_or_else(|| panic!("no plane square to axis {axis} at {offset}"))
}

/// The cylinder faces of radius `r`.
fn cylinder_faces(m: &BRepModel, s: SolidId, r: f64) -> Vec<u32> {
    attributed_adjacency_graph(m, s)
        .nodes
        .iter()
        .filter(|n| matches!(&n.geometry, FaceGeometry::Cylinder { radius, .. } if (radius - r).abs() < 1e-6))
        .map(|n| n.face)
        .collect()
}

/// The automatic sheet as the drawing routes make it -- its views given the
/// stable ids a sheet keeps on replay ([`Drawing::stabilize_view_ids`]), so
/// a sheet derived again from the part (a rebuild) has the same view ids.
fn sheet(m: &BRepModel, s: SolidId) -> Drawing {
    let mut d = standard_drawing_auto(m, s, uuid::Uuid::nil()).expect("auto sheet");
    d.id.0 = uuid::Uuid::from_u128(0x5eed);
    d.stabilize_view_ids();
    d
}

fn plane(face: u32) -> FeaturePick {
    FeaturePick::Plane { face }
}

fn find<'d>(d: &'d Drawing, id: &str) -> &'d Dimension2d {
    d.views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .find(|x| x.id == id)
        .unwrap_or_else(|| panic!("dimension {id} is not on the sheet"))
}

fn fact<'c>(facts: &'c [SheetFact], d: &Dimension2d) -> &'c SheetFact {
    facts
        .iter()
        .find(|f| f.label.contains(&d.label) && f.face_ids == d.entities)
        .unwrap_or_else(|| panic!("no fact for {} ({})", d.id, d.label))
}

/// Z length from the block's bottom to its top, added in FRONT.
fn add_height(m: &BRepModel, s: SolidId, d: &Drawing, z: f64) -> (Drawing, String) {
    let bottom = plane_face(m, s, 2, -0.5 * z);
    let top = plane_face(m, s, 2, 0.5 * z);
    let plan = plan_add(
        m,
        d,
        "FRONT",
        &DimensionRequest::Linear {
            from: plane(bottom),
            to: plane(top),
            along: Along::Z,
        },
        "agent",
    )
    .expect("the height is a measurement");
    (plan.drawing, plan.dimensions[0].clone())
}

/// C1: a length the agent adds between two planes is MEASURED (no value is
/// ever given), drawn on its stations in the view it names, and seen by the
/// station graph: the axis group nothing located is located after it.
///
/// Mutation: record the added length as kind "linear" instead of "length"
/// in `measure_linear` -> the station graph ignores it and Z stays missing
/// -> RED.
#[test]
fn an_added_length_is_measured_and_locates_what_nothing_located() {
    let (m, s) = block("block", 40.0, 30.0, 20.0);
    let mut d = sheet(&m, s);
    // A sheet stating nothing: every station but the origin is unlocated.
    for v in &mut d.views {
        v.dimensions.clear();
    }
    let before = station_completeness(&m, s, &d).expect("box");
    let z = before.per_axis.iter().find(|a| a.axis == "Z").unwrap();
    assert!(!z.missing.is_empty(), "fixture: Z is located by nothing");

    let (after, id) = add_height(&m, s, &d, 20.0);
    let dim = find(&after, &id);
    assert_eq!(dim.kind, "length");
    assert!((dim.value - 20.0).abs() < 1e-9, "measured, {}", dim.value);
    assert_eq!(dim.label, "20");
    assert!(id.starts_with('a'), "an added dimension's id: {id}");
    // Drawn on its stations: FRONT draws Z vertically, 20 apart.
    assert!(((dim.a[1] - dim.b[1]).abs() - 20.0).abs() < 1e-9, "{dim:?}");

    let v = station_completeness(&m, s, &after).expect("box");
    let z = v.per_axis.iter().find(|a| a.axis == "Z").unwrap();
    assert!(
        z.missing.is_empty(),
        "the added height locates Z's stations: {:?}",
        v.summary
    );
    assert!(
        z.joins.iter().any(|j| j.source == id),
        "the station graph joined it as a statement: {:?}",
        z.joins
    );

    let cert = certify_drawing(&m, &after);
    let f = fact(&cert.facts, dim);
    assert_eq!(f.live.verdict, SheetVerdict::Consistent, "{f:?}");
    assert_eq!(f.live.measured, Some(20.0));
}

/// Persistence: the record names faces by persistent id, so a sheet rebuilt
/// from the model (a fresh automatic sheet, its records re-applied) draws
/// the same dimension -- same id, re-measured. When the part changes the
/// sheet that has not been rebuilt is STALE (both numbers); the rebuilt one
/// reads the new value and is consistent.
///
/// Mutation: drop the `push` of the drawn dimension in
/// `materialize_in_frame` -> the rebuilt sheet carries no added dimension ->
/// RED.
#[test]
fn an_added_dimension_survives_a_rebuild_and_follows_the_part() {
    let (m1, s1) = block("block", 40.0, 30.0, 20.0);
    let (d1, id) = add_height(&m1, s1, &sheet(&m1, s1), 20.0);

    // The same part, taller: the same event key mints the same face ids.
    let (m2, s2) = block("block", 40.0, 30.0, 25.0);
    let stale = certify_drawing(&m2, &d1);
    let f = fact(&stale.facts, find(&d1, &id));
    assert_eq!(f.live.verdict, SheetVerdict::Stale, "{f:?}");
    assert_eq!(f.live.measured, Some(25.0), "the part's height now");
    assert!(!stale.sound);

    // Rebuilt: a fresh sheet of the changed part, the records re-applied.
    let mut d2 = sheet(&m2, s2);
    d2.added_dimensions = d1.added_dimensions.clone();
    let drawn = materialize_added_dimensions(&m2, &mut d2, None);
    assert!(drawn.iter().all(|x| x.refused.is_none()), "{drawn:?}");
    let dim = find(&d2, &id);
    assert!(
        (dim.value - 25.0).abs() < 1e-9,
        "re-measured: {}",
        dim.value
    );
    let cert = certify_drawing(&m2, &d2);
    assert_eq!(
        fact(&cert.facts, dim).live.verdict,
        SheetVerdict::Consistent
    );
}

/// A face that is gone is reported, never moved: the sheet built before is
/// DANGLING for the added dimension, and a rebuilt sheet cannot draw it --
/// the certificate lists it as an added dimension not on the sheet.
///
/// Mutation: make `is_gone` answer false -> the verdict reads stale -> RED.
#[test]
fn an_added_dimension_whose_face_is_gone_is_dangling() {
    let (m1, s1) = block("block", 40.0, 30.0, 20.0);
    let (d1, id) = add_height(&m1, s1, &sheet(&m1, s1), 20.0);
    // Another part entirely: none of the recorded face ids resolves.
    let (m3, s3) = block("another", 40.0, 30.0, 20.0);
    let cert = certify_drawing(&m3, &d1);
    let f = fact(&cert.facts, find(&d1, &id));
    assert_eq!(f.live.verdict, SheetVerdict::Dangling, "{f:?}");

    let mut d3 = sheet(&m3, s3);
    d3.added_dimensions = d1.added_dimensions.clone();
    let drawn = materialize_added_dimensions(&m3, &mut d3, None);
    assert_eq!(drawn.len(), 1);
    assert_eq!(drawn[0].refused.as_ref().map(|r| r.reason), Some("gone"));
    assert!(
        d3.views
            .iter()
            .flat_map(|v| v.dimensions.iter())
            .all(|x| x.id != id),
        "never moved to another face"
    );
    let cert = certify_drawing(&m3, &d3);
    let gone = cert
        .facts
        .iter()
        .find(|f| f.label.contains(&format!("added dimension {id}")))
        .expect("the certificate names the added dimension it cannot draw");
    assert_eq!(gone.live.verdict, SheetVerdict::Dangling);
    assert!(!cert.sound);
}

/// A request that does not define a measurement is refused with a typed
/// reason, and nothing is added.
///
/// Mutation: drop the `shows_true` test in `measure_linear` -> the Y length
/// in FRONT (which looks along Y) is added -> RED.
#[test]
fn a_request_that_defines_no_measurement_is_refused_typed() {
    let (m, s) = block("block", 40.0, 30.0, 20.0);
    let d = sheet(&m, s);
    let (x_max, y_min, y_max) = (
        plane_face(&m, s, 0, 20.0),
        plane_face(&m, s, 1, -15.0),
        plane_face(&m, s, 1, 15.0),
    );
    let refused = |view: &str, req: DimensionRequest| {
        plan_add(&m, &d, view, &req, "agent")
            .err()
            .map(|r| r.reason)
            .unwrap_or("ADDED")
    };
    // FRONT looks along Y: a Y length there would be drawn as a point.
    assert_eq!(
        refused(
            "FRONT",
            DimensionRequest::Linear {
                from: plane(y_min),
                to: plane(y_max),
                along: Along::Y,
            }
        ),
        "foreshortened"
    );
    // Aligned with the x face: the y face is not square to its normal.
    assert_eq!(
        refused(
            "TOP",
            DimensionRequest::Linear {
                from: plane(x_max),
                to: plane(y_max),
                along: Along::Aligned,
            }
        ),
        "not_square"
    );
    assert_eq!(
        refused(
            "TOP",
            DimensionRequest::Linear {
                from: plane(y_max),
                to: plane(y_max),
                along: Along::Y,
            }
        ),
        "coincident"
    );
    assert_eq!(
        refused("TOP", DimensionRequest::Diameter { face: x_max }),
        "not_a_cylinder"
    );
    assert_eq!(
        refused(
            "TOP",
            DimensionRequest::Callout {
                callout: CalloutKind::Thread,
                face: x_max,
            }
        ),
        "no_thread_data"
    );
    assert_eq!(
        refused("NOPE", DimensionRequest::Diameter { face: x_max }),
        "no_such_view"
    );
    assert_eq!(
        refused("TOP", DimensionRequest::Diameter { face: 999_999 }),
        "not_on_part"
    );
    assert!(d.added_dimensions.is_empty());
}

/// C2: a diameter and a radius on the bore, the angle between two faces,
/// all measured; the same dimension asked twice is refused.
///
/// Mutation: return the radius as the diameter's value in
/// `measure_diameter` -> 5, not 10 -> RED.
#[test]
fn diameters_radii_and_angles_are_measured() {
    let (m, s) = bored_block();
    let mut d = sheet(&m, s);
    let bore = cylinder_faces(&m, s, 5.0)[0];
    // The hole table states the bore's size: a diameter would state it
    // twice.
    if !d.hole_sites.is_empty() {
        assert_eq!(
            plan_add(
                &m,
                &d,
                "TOP",
                &DimensionRequest::Diameter { face: bore },
                "agent"
            )
            .unwrap_err()
            .reason,
            "already_stated"
        );
        d.hole_sites.clear();
    }
    for v in &mut d.views {
        v.dimensions.retain(|x| !x.entities.contains(&bore));
    }
    let dia = plan_add(
        &m,
        &d,
        "TOP",
        &DimensionRequest::Diameter { face: bore },
        "agent",
    )
    .expect("a bore's diameter");
    let x = find(&dia.drawing, &dia.dimensions[0]);
    assert_eq!(x.kind, "diameter");
    assert!((x.value - 10.0).abs() < 1e-9);
    assert_eq!(x.label, "\u{00D8}10");
    let r = plan_add(
        &m,
        &d,
        "TOP",
        &DimensionRequest::Radius { face: bore },
        "agent",
    )
    .expect("a bore's radius");
    let x = find(&r.drawing, &r.dimensions[0]);
    assert_eq!((x.kind.as_str(), x.label.as_str()), ("radius", "R5"));
    // Two faces of the block, seen edge-on in TOP: 90 degrees.
    let (x_max, y_max) = (plane_face(&m, s, 0, 20.0), plane_face(&m, s, 1, 20.0));
    let a = plan_add(
        &m,
        &d,
        "TOP",
        &DimensionRequest::Angle {
            from: plane(x_max),
            to: plane(y_max),
            opening: None,
        },
        "agent",
    )
    .expect("an angle between two faces");
    let x = find(&a.drawing, &a.dimensions[0]);
    assert!((x.value - 90.0).abs() < 1e-9);
    assert_eq!(x.label, "90\u{00B0}");
    // ...but not in FRONT, which does not see the y face edge-on.
    let err = plan_add(
        &m,
        &d,
        "FRONT",
        &DimensionRequest::Angle {
            from: plane(x_max),
            to: plane(y_max),
            opening: None,
        },
        "agent",
    )
    .unwrap_err();
    assert_eq!(err.reason, "not_edge_on");
    // Asked twice: refused, naming the first.
    let again = plan_add(
        &m,
        &dia.drawing,
        "TOP",
        &DimensionRequest::Diameter { face: bore },
        "agent",
    )
    .unwrap_err();
    assert_eq!(again.reason, "already_added");
    let cert = certify_drawing(&m, &dia.drawing);
    let f = fact(&cert.facts, find(&dia.drawing, &dia.dimensions[0]));
    assert_eq!(f.live.verdict, SheetVerdict::Consistent, "{f:?}");
}

/// C2: an arc length along a notch's arc (a half circle), measured.
///
/// Mutation: halve the sweep in `measure_arc_length` -> RED.
#[test]
fn an_arc_length_is_measured_along_its_arc() {
    let (m, s) = twice_notched_plate();
    let d = sheet(&m, s);
    let notch = cylinder_faces(&m, s, 8.0)[0];
    let top = plane_face(&m, s, 2, 5.0);
    let plan = plan_add(
        &m,
        &d,
        "TOP",
        &DimensionRequest::ArcLength {
            edge: FeaturePick::Edge {
                edge: None,
                faces: Some([notch, top]),
            },
        },
        "agent",
    )
    .expect("an arc length");
    let x = find(&plan.drawing, &plan.dimensions[0]);
    assert_eq!(x.kind, "arc_length");
    assert!(
        (x.value - 8.0 * std::f64::consts::PI).abs() < 1e-3,
        "a half circle of R8: {}",
        x.value
    );
    assert!(x.label.starts_with('\u{2312}'), "{}", x.label);
    // On a leader: it is placed.
    let layout = compute_layout(&plan.drawing);
    assert!(layout.dimensions.iter().any(|p| p.dim_id == x.id));
}

/// C4: a hole callout comes from the kernel's own hole recognition; a hole
/// the hole table already states is not stated twice; a thread is refused.
///
/// Mutation: label the callout with its drill alone (no depth) in
/// `callout_record` -> no THRU -> RED.
#[test]
fn a_hole_callout_is_the_kernels_recognition() {
    let (m, s) = bored_block();
    let mut d = sheet(&m, s);
    let bore = cylinder_faces(&m, s, 5.0)[0];
    let req = DimensionRequest::Callout {
        callout: CalloutKind::Hole,
        face: bore,
    };
    // The sheet's hole table states the bore already.
    if !d.hole_sites.is_empty() {
        assert_eq!(
            plan_add(&m, &d, "TOP", &req, "agent").unwrap_err().reason,
            "already_stated"
        );
        d.hole_sites.clear();
        for v in &mut d.views {
            v.dimensions.retain(|x| !x.entities.contains(&bore));
        }
    }
    let plan = plan_add(&m, &d, "TOP", &req, "agent").expect("a hole callout");
    let x = find(&plan.drawing, &plan.dimensions[0]);
    assert_eq!(x.kind, "hole_callout");
    assert!(
        x.label.contains("\u{00D8}10") && x.label.contains("THRU"),
        "{}",
        x.label
    );
    // Not a pattern: there is one hole.
    let pattern = DimensionRequest::Callout {
        callout: CalloutKind::Pattern,
        face: bore,
    };
    assert_eq!(
        plan_add(&m, &d, "TOP", &pattern, "agent")
            .unwrap_err()
            .reason,
        "not_in_pattern"
    );
    let cert = certify_drawing(&m, &plan.drawing);
    assert_eq!(fact(&cert.facts, x).live.verdict, SheetVerdict::Consistent);
}

/// C3 and C8: a group from one datum -- baseline 10, 20 then restyled as a
/// chain 10, 10 (each from the one before), re-measured; a chain on both
/// sides of its datum is refused.
///
/// Mutation: in `group_specs` measure every chain link from the datum ->
/// the chain reads 10, 20 -> RED.
#[test]
fn a_group_is_added_and_restyled_by_the_kernel() {
    let (m, s) = stepped_block();
    let d = sheet(&m, s);
    let (z_lo, z_mid, z_hi) = (
        plane_face(&m, s, 2, -5.0),
        plane_face(&m, s, 2, 5.0),
        plane_face(&m, s, 2, 15.0),
    );
    let plan = plan_add_group(
        &m,
        &d,
        "FRONT",
        &plane(z_lo),
        &[plane(z_hi), plane(z_mid)],
        Along::Z,
        GroupStyle::Baseline,
        "agent",
    )
    .expect("a baseline group");
    let mut values: Vec<f64> = plan
        .dimensions
        .iter()
        .map(|id| find(&plan.drawing, id).value)
        .collect();
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(values, vec![10.0, 20.0]);

    let chained = plan_restyle(
        &m,
        &plan.drawing,
        &RestyleRequest {
            dimensions: plan.dimensions.clone(),
            view: None,
            along: None,
            style: GroupStyle::Chain,
        },
    )
    .expect("restyled as a chain");
    let values: Vec<f64> = chained
        .dimensions
        .iter()
        .map(|id| find(&chained.drawing, id).value)
        .collect();
    assert_eq!(values, vec![10.0, 10.0], "each link from the one before");
    let cert = certify_drawing(&m, &chained.drawing);
    for id in &chained.dimensions {
        let x = find(&chained.drawing, id);
        assert_eq!(
            fact(&cert.facts, x).live.verdict,
            SheetVerdict::Consistent,
            "{id}"
        );
    }
    // A chain from the middle plane to both ends runs two ways.
    let err = plan_add_group(
        &m,
        &d,
        "FRONT",
        &plane(z_mid),
        &[plane(z_lo), plane(z_hi)],
        Along::Z,
        GroupStyle::Chain,
        "agent",
    )
    .unwrap_err();
    assert_eq!(err.reason, "both_sides");
}

/// C13: the automatic sheet's "2× R8" uncounted states each notch on its
/// own; counting them again is one callout; the certificate omits neither.
///
/// Mutation: skip `uncount_heads` in `materialize_in_frame` -> the second
/// notch is not restated -> RED.
#[test]
fn equal_features_are_counted_and_uncounted() {
    let (m, s) = twice_notched_plate();
    let d = sheet(&m, s);
    let head = d
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .find(|x| x.kind == "radius" && x.members.len() == 2)
        .expect("fixture: the sheet counts the two notches")
        .clone();
    let un = plan_count(&m, &d, &[head.id.clone()], CountMode::Uncount).expect("uncount");
    let radii: Vec<&Dimension2d> = un
        .drawing
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .filter(|x| x.kind == "radius")
        .collect();
    assert_eq!(radii.len(), 2, "each notch stated: {radii:?}");
    assert!(radii.iter().all(|x| x.label == "R8"), "{radii:?}");
    let cert = certify_drawing(&m, &un.drawing);
    assert!(
        cert.omissions.iter().all(|o| o.kind != "radius"),
        "{:?}",
        cert.omissions
    );

    let ids: Vec<String> = radii.iter().map(|x| x.id.clone()).collect();
    let counted = plan_count(&m, &un.drawing, &ids, CountMode::Count).expect("count");
    let layout = compute_layout(&counted.drawing);
    let inked: Vec<&str> = layout
        .dimensions
        .iter()
        .filter(|p| ids.contains(&p.dim_id))
        .map(|p| p.label.as_str())
        .collect();
    assert_eq!(inked, vec!["2\u{00D7} R8"], "one callout, counting both");
    let cert = certify_drawing(&m, &counted.drawing);
    assert!(
        cert.omissions.iter().all(|o| o.kind != "radius"),
        "the counted notch is stated by the callout: {:?}",
        cert.omissions
    );
    assert!(cert
        .facts
        .iter()
        .any(|f| f.label == "2\u{00D7} R8" && f.live.verdict == SheetVerdict::Consistent));
    // Unequal features are not counted.
    let err = plan_count(&m, &un.drawing, &[ids[0].clone()], CountMode::Count).unwrap_err();
    assert_eq!(err.reason, "too_few");
}

/// C10: a suppressed dimension is listed with who and why, and restored.
///
/// Mutation: let `plan_restore` leave the suppression on (`clone` for
/// `take`) -> the list still holds it after the restore -> RED.
#[test]
fn a_suppressed_dimension_is_listed_and_restored() {
    let (m, s) = block("block", 40.0, 30.0, 20.0);
    let mut d = sheet(&m, s);
    let x = d
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .find(|x| x.key.is_some())
        .expect("a keyed dimension")
        .clone();
    d.set_dimension_edit(
        &x.id,
        DimensionEdit {
            suppressed: Some(Waiver {
                by: "agent".to_string(),
                reason: "stated by the note".to_string(),
                awaiting_person: false,
            }),
            ..DimensionEdit::default()
        },
        false,
    )
    .unwrap();
    let listed = suppressed_dimensions(&d);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id.as_deref(), Some(x.id.as_str()));
    assert_eq!(listed[0].reason, "stated by the note");
    let back = plan_restore(&d, &x.id).expect("restored");
    assert!(suppressed_dimensions(&back.drawing).is_empty());
    assert_eq!(
        plan_restore(&back.drawing, &x.id).unwrap_err().reason,
        "not_suppressed"
    );
    let _ = m;
}

/// C11: an added dimension pointed at another face is re-measured; its id
/// and key stay. An automatic one is refused, naming the tools to use.
///
/// Mutation: invert the `unchanged` test in `plan_reattach` -> the real
/// reattach is refused -> RED.
#[test]
fn an_added_dimension_is_reattached_and_re_measured() {
    let (m, s) = stepped_block();
    let d = sheet(&m, s);
    let (z_lo, z_mid, z_hi) = (
        plane_face(&m, s, 2, -5.0),
        plane_face(&m, s, 2, 5.0),
        plane_face(&m, s, 2, 15.0),
    );
    let plan = plan_add(
        &m,
        &d,
        "FRONT",
        &DimensionRequest::Linear {
            from: plane(z_lo),
            to: plane(z_hi),
            along: Along::Z,
        },
        "agent",
    )
    .unwrap();
    let id = plan.dimensions[0].clone();
    assert!((find(&plan.drawing, &id).value - 20.0).abs() < 1e-9);
    let re = plan_reattach(
        &m,
        &plan.drawing,
        &id,
        &ReattachRequest {
            from: None,
            to: Some(plane(z_mid)),
            along: None,
            face: None,
            edge: None,
        },
    )
    .expect("reattached");
    let x = find(&re.drawing, &id);
    assert!((x.value - 10.0).abs() < 1e-9, "re-measured: {}", x.value);
    assert_eq!(re.drawing.added_dimensions.len(), 1, "the same record");
    let auto = d
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .next()
        .unwrap()
        .id
        .clone();
    let err = plan_reattach(
        &m,
        &d,
        &auto,
        &ReattachRequest {
            from: None,
            to: Some(plane(z_mid)),
            along: None,
            face: None,
            edge: None,
        },
    )
    .unwrap_err();
    assert_eq!(err.reason, "not_added");
    assert!(err.message.contains("drawing_remove_dimension"));
    // Delete takes it off for good.
    let gone = plan_delete(&re.drawing, &id).unwrap();
    assert!(gone.drawing.added_dimensions.is_empty());
    assert!(gone
        .drawing
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .all(|x| x.id != id));
}

/// C7: a precision that rounds the value by more than the oracle is a
/// stale fact (the printed number is not the part's); one that does not is
/// consistent. An inspection dimension is inked in an oval.
///
/// Mutation: drop the precision check in `dimension_ink_check` -> the
/// over-rounded "40" reads consistent -> RED.
#[test]
fn precision_and_inspection_are_inked_and_certified() {
    let (m, s) = block("block", 40.37, 30.0, 20.0);
    let d = sheet(&m, s);
    let plan = plan_add(
        &m,
        &d,
        "FRONT",
        &DimensionRequest::Linear {
            from: plane(plane_face(&m, s, 0, -20.185)),
            to: plane(plane_face(&m, s, 0, 20.185)),
            along: Along::X,
        },
        "agent",
    )
    .unwrap();
    let id = plan.dimensions[0].clone();
    let key = find(&plan.drawing, &id).key.clone().unwrap();
    let with = |decimals: u8, inspection: bool| {
        let mut x = plan.drawing.clone();
        x.apply_dimension_edit(
            &key,
            DimensionEdit {
                decimals: Some(decimals),
                inspection,
                ..DimensionEdit::default()
            },
        );
        x
    };
    let coarse = with(0, false);
    let cert = certify_drawing(&m, &coarse);
    let f = cert
        .facts
        .iter()
        .find(|f| f.label == "40")
        .expect("printed to whole millimetres");
    assert_eq!(f.live.verdict, SheetVerdict::Stale, "{f:?}");
    assert!(f.live.detail.as_deref().unwrap_or("").contains("precision"));

    let fine = with(1, true);
    let cert = certify_drawing(&m, &fine);
    let f = cert.facts.iter().find(|f| f.label == "40.4").expect("40.4");
    assert_eq!(f.live.verdict, SheetVerdict::Consistent, "{f:?}");
    assert!(render_drawing_svg(&fine).contains("dim-inspection"));
}

/// C7: a dimension made a REFERENCE (inked in parentheses) is information,
/// not a statement: the station graph no longer joins it, so the cycle it
/// closed is gone.
///
/// Mutation: drop the Reference test in `station_graph::states_on_sheet`
/// -> the cycle stays -> RED.
#[test]
fn a_reference_dimension_states_nothing_to_the_station_graph() {
    let (m, s) = stepped_block();
    let mut d = sheet(&m, s);
    for v in &mut d.views {
        v.dimensions.clear();
    }
    let (z_lo, z_mid, z_hi) = (
        plane_face(&m, s, 2, -5.0),
        plane_face(&m, s, 2, 5.0),
        plane_face(&m, s, 2, 15.0),
    );
    let chain = plan_add_group(
        &m,
        &d,
        "FRONT",
        &plane(z_lo),
        &[plane(z_mid), plane(z_hi)],
        Along::Z,
        GroupStyle::Chain,
        "agent",
    )
    .unwrap();
    let overall = plan_add(
        &m,
        &chain.drawing,
        "FRONT",
        &DimensionRequest::Linear {
            from: plane(z_lo),
            to: plane(z_hi),
            along: Along::Z,
        },
        "agent",
    )
    .unwrap();
    let cycles = |d: &Drawing| {
        station_completeness(&m, s, d)
            .unwrap()
            .per_axis
            .iter()
            .find(|a| a.axis == "Z")
            .unwrap()
            .redundant
            .len()
    };
    assert_eq!(
        cycles(&overall.drawing),
        1,
        "10 + 10 under 20 closes a cycle"
    );
    let mut referenced = overall.drawing.clone();
    let key = find(&referenced, &overall.dimensions[0])
        .key
        .clone()
        .unwrap();
    referenced.apply_dimension_edit(
        &key,
        DimensionEdit {
            tolerance: Some(DimTolerance::Reference),
            ..DimensionEdit::default()
        },
    );
    assert_eq!(cycles(&referenced), 0, "the reference closes nothing");
    // Suppressed, likewise.
    let mut suppressed = overall.drawing.clone();
    suppressed.apply_dimension_edit(
        &key,
        DimensionEdit {
            suppressed: Some(Waiver {
                by: "agent".to_string(),
                reason: "test".to_string(),
                awaiting_person: false,
            }),
            ..DimensionEdit::default()
        },
    );
    assert_eq!(
        cycles(&suppressed),
        0,
        "a suppressed dimension closes nothing"
    );
}

/// C7: arrows and text turned to the other side of the line, and an
/// ORDINATE group written as values in a band whatever its length.
///
/// Mutation: make `flip_arrows` return at once -> the arrows point as they
/// did -> RED.
#[test]
fn arrows_text_and_ordinate_style_change_the_ink() {
    let (m, s) = stepped_block();
    let d = sheet(&m, s);
    let (z_lo, z_mid, z_hi) = (
        plane_face(&m, s, 2, -5.0),
        plane_face(&m, s, 2, 5.0),
        plane_face(&m, s, 2, 15.0),
    );
    let plan = plan_add(
        &m,
        &d,
        "FRONT",
        &DimensionRequest::Linear {
            from: plane(z_lo),
            to: plane(z_hi),
            along: Along::Z,
        },
        "agent",
    )
    .unwrap();
    let id = plan.dimensions[0].clone();
    let key = find(&plan.drawing, &id).key.clone().unwrap();
    let placed = |d: &Drawing| {
        compute_layout(d)
            .dimensions
            .into_iter()
            .find(|p| p.dim_id == id)
            .expect("placed")
    };
    let plain = placed(&plan.drawing);
    let mut flipped = plan.drawing.clone();
    flipped.apply_dimension_edit(
        &key,
        DimensionEdit {
            arrows_flipped: true,
            text_flipped: true,
            ..DimensionEdit::default()
        },
    );
    let f = placed(&flipped);
    assert_eq!(f.arrows[0].tip, plain.arrows[0].tip, "the tips stay");
    assert_eq!(f.arrows[0].dir[0], -plain.arrows[0].dir[0]);
    assert_eq!(f.arrows[0].dir[1], -plain.arrows[0].dir[1]);
    assert_ne!(f.text_anchor, plain.text_anchor, "the text moved across");

    let ordinate = plan_add_group(
        &m,
        &d,
        "FRONT",
        &plane(z_lo),
        &[plane(z_mid), plane(z_hi)],
        Along::Z,
        GroupStyle::Ordinate,
        "agent",
    )
    .unwrap();
    let layout = compute_layout(&ordinate.drawing);
    for id in &ordinate.dimensions {
        let p = layout
            .dimensions
            .iter()
            .find(|p| &p.dim_id == id)
            .expect("placed");
        assert!(p.ordinate, "{id} is an ordinate value");
    }
}

// ── Review round: what the sheet prints must be what the kernel measured ──

use geometry_engine::drawing::added_dimension::{AngleOpening, DimensionPlan};
use geometry_engine::drawing::{DrawnFrame, LayoutEdit};

/// The sheet as `rebuild_drawings` makes it: the automatic sheet of the part
/// as it stands, every recorded layout edit applied in order, then every
/// added dimension and reshape measured onto it (`only: None`).
fn replayed(m: &BRepModel, s: SolidId, edits: &[&LayoutEdit]) -> Drawing {
    let mut d = sheet(m, s);
    for e in edits {
        d.apply_layout_edit(e).expect("the edit replays");
    }
    materialize_added_dimensions(m, &mut d, None);
    d
}

/// A 100 x 40 x 10 plate with four bosses of different sizes on top, along
/// X, unevenly spaced: 10, 24, 38 and 55 from its -x face.
fn plate_with_four_bosses() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("plate".to_string()));
    let mut s = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(100.0, 40.0, 10.0)
            .unwrap(),
    );
    for (i, (x, r)) in [(10.0, 3.0), (24.0, 4.0), (38.0, 5.0), (55.0, 6.0)]
        .into_iter()
        .enumerate()
    {
        m.set_event_key(Some(format!("boss-tool-{i}")));
        let boss = solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(x - 50.0, 0.0, 5.0), Vector3::Z, r, 10.0)
                .unwrap(),
        );
        m.set_event_key(Some(format!("boss-{i}")));
        s = boolean_operation(&mut m, s, boss, BooleanOp::Union, BooleanOptions::default())
            .unwrap();
    }
    m.set_event_key(None);
    (m, s)
}

/// The four bosses' locations along X from one datum, inked in one view:
/// their ids, nearest the datum first, and their values.
fn four_locations(d: &Drawing) -> (Vec<String>, Vec<f64>) {
    let layout = compute_layout(d);
    for (vi, v) in d.views.iter().enumerate() {
        let mut xs: Vec<&Dimension2d> = v
            .dimensions
            .iter()
            .filter(|x| {
                x.kind == "position"
                    && x.pid.is_some()
                    && x.dir3.is_some_and(|u| u[0].abs() > 1.0 - 1e-9)
                    && x.datum.is_some()
                    && layout
                        .dimensions
                        .iter()
                        .any(|p| p.owner_view == vi && p.dim_id == x.id)
            })
            .collect();
        if xs.len() == 4 {
            xs.sort_by(|a, b| a.value.partial_cmp(&b.value).unwrap());
            return (
                xs.iter().map(|x| x.id.clone()).collect(),
                xs.iter().map(|x| x.value).collect(),
            );
        }
    }
    let all: Vec<(String, String, f64)> = d
        .views
        .iter()
        .flat_map(|v| {
            v.dimensions
                .iter()
                .map(move |x| (v.name.clone(), x.kind.clone(), x.value))
        })
        .collect();
    panic!("fixture: one view inks the four boss locations along X: {all:?}")
}

fn restyle(m: &BRepModel, d: &Drawing, ids: &[&String], style: GroupStyle) -> DimensionPlan {
    plan_restyle(
        m,
        d,
        &RestyleRequest {
            dimensions: ids.iter().map(|s| s.to_string()).collect(),
            view: None,
            along: None,
            style,
        },
    )
    .unwrap_or_else(|e| panic!("restyled {ids:?} as {style:?}: {e}"))
}

/// Live and rebuilt state the same locations: value, label and link.
fn assert_same_chain(what: &str, live: &Drawing, rebuilt: &Drawing, ids: &[&String]) {
    for id in ids {
        let (l, r) = (find(live, id), find(rebuilt, id));
        assert!(
            (l.value - r.value).abs() < 1e-9 && l.label == r.label && l.chain_from == r.chain_from,
            "{what}: {id} live {} ({:?}) but rebuilt {} ({:?})",
            l.value,
            l.chain_from,
            r.value,
            r.chain_from
        );
    }
}

fn assert_values(what: &str, d: &Drawing, expect: &[(&String, f64)]) {
    for (id, v) in expect {
        let x = find(d, id);
        assert!(
            (x.value - v).abs() < 1e-9,
            "{what}: {id} states {} where {v} was meant",
            x.value
        );
    }
}

/// Review 1: a chain restyle is recorded as WHICH location each is restated
/// from, so the live sheet and the sheet rebuilt from the history state the
/// same chain -- two chains from one datum stay two; a chain extended over a
/// chained pair relinks it; a location taken out of a chain leaves the next
/// one linked as it was. The answer counts only what changed.
#[test]
fn a_chain_restyle_is_the_same_live_and_rebuilt() {
    let (m, s) = plate_with_four_bosses();
    let d = sheet(&m, s);
    let (ids, v) = four_locations(&d);
    // Nearest first: A, C, B, D (A = 10, C = 24, B = 38, D = 55).
    let (a, c, b, dd) = (&ids[0], &ids[1], &ids[2], &ids[3]);
    let all = [a, b, c, dd];

    // Two chains: [A, B], then [C, D].
    let p1 = restyle(&m, &d, &[a, b], GroupStyle::Chain);
    let p2 = restyle(&m, &p1.drawing, &[c, dd], GroupStyle::Chain);
    assert_values(
        "two chains, live",
        &p2.drawing,
        &[(a, v[0]), (b, v[2] - v[0]), (c, v[1]), (dd, v[3] - v[1])],
    );
    let rebuilt = replayed(&m, s, &[&p1.edit, &p2.edit]);
    assert_same_chain("two chains", &p2.drawing, &rebuilt, &all);

    // [A, B], then [A, B, C]: C joins between them; A is as it was.
    let q2 = restyle(&m, &p1.drawing, &[a, b, c], GroupStyle::Chain);
    assert_values(
        "an extended chain, live",
        &q2.drawing,
        &[(a, v[0]), (c, v[1] - v[0]), (b, v[2] - v[1])],
    );
    assert_eq!(
        q2.dimensions.len(),
        2,
        "C joined and B relinked; A did not change: {}",
        q2.done
    );
    let rebuilt = replayed(&m, s, &[&p1.edit, &q2.edit]);
    assert_same_chain("an extended chain", &q2.drawing, &rebuilt, &all);

    // One chain [A, C, B, D], then [B, C] back to the datum: D stays linked
    // to B, the location it was restated from.
    let one = restyle(&m, &d, &[a, b, c, dd], GroupStyle::Chain);
    let base = restyle(&m, &one.drawing, &[b, c], GroupStyle::Baseline);
    assert_values(
        "a chain broken, live",
        &base.drawing,
        &[(a, v[0]), (c, v[1]), (b, v[2]), (dd, v[3] - v[2])],
    );
    let rebuilt = replayed(&m, s, &[&one.edit, &base.edit]);
    assert_same_chain("a chain broken", &base.drawing, &rebuilt, &all);
    let cert = certify_drawing(&m, &base.drawing);
    for id in all {
        let x = find(&base.drawing, id);
        assert_eq!(
            fact(&cert.facts, x).live.verdict,
            SheetVerdict::Consistent,
            "{id} ({}) re-measured",
            x.label
        );
    }
}

/// A box `size` centred at `at`, made under event key `key`.
fn boxed(m: &mut BRepModel, key: &str, size: [f64; 3], at: [f64; 3]) -> SolidId {
    m.set_event_key(Some(key.to_string()));
    let b = solid(
        TopologyBuilder::new(m)
            .create_box_3d(size[0], size[1], size[2])
            .unwrap(),
    );
    geometry_engine::operations::transform::transform_solid(
        m,
        b,
        geometry_engine::math::Matrix4::from_translation(&Vector3::new(at[0], at[1], at[2])),
        geometry_engine::operations::transform::TransformOptions::default(),
    )
    .unwrap();
    b
}

/// A Ø20 x 20 shaft (z in [0, 20]) with a bridge on its cap: two 6 x 6
/// legs standing across the rim at -y and +y, joined by a beam above. The
/// cap and the shaft's side meet in TWO arcs between the legs (one of them
/// cut in two by the cylinder's seam).
fn bridged_shaft() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("shaft".to_string()));
    let s = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 10.0, 20.0)
            .unwrap(),
    );
    let l0 = boxed(&mut m, "leg-0", [6.0, 6.0, 6.0], [0.0, -10.0, 23.0]);
    let l1 = boxed(&mut m, "leg-1", [6.0, 6.0, 6.0], [0.0, 10.0, 23.0]);
    let beam = boxed(&mut m, "beam", [6.0, 26.0, 3.0], [0.0, 0.0, 26.5]);
    m.set_event_key(Some("bridge-a".to_string()));
    let tool = boolean_operation(
        &mut m,
        l0,
        beam,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .unwrap();
    m.set_event_key(Some("bridge-b".to_string()));
    let tool = boolean_operation(
        &mut m,
        tool,
        l1,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .unwrap();
    m.set_event_key(Some("bridged".to_string()));
    let s =
        boolean_operation(&mut m, s, tool, BooleanOp::Union, BooleanOptions::default()).unwrap();
    m.set_event_key(None);
    (m, s)
}
/// A Ø20 x 20 shaft end (z in [0, 20]) with two flats 8.66 from its axis:
/// the cap keeps two 120° arcs of the shaft's circle.
fn double_d_shaft() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("shaft".to_string()));
    let mut s = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 10.0, 20.0)
            .unwrap(),
    );
    let flat = 10.0 * (30.0_f64).to_radians().cos();
    for (i, side) in [-1.0, 1.0].into_iter().enumerate() {
        m.set_event_key(Some(format!("flat-tool-{i}")));
        let cut = solid(
            TopologyBuilder::new(&mut m)
                .create_box_3d(20.0, 40.0, 40.0)
                .unwrap(),
        );
        geometry_engine::operations::transform::transform_solid(
            &mut m,
            cut,
            geometry_engine::math::Matrix4::from_translation(&Vector3::new(
                side * (flat + 10.0),
                0.0,
                10.0,
            )),
            geometry_engine::operations::transform::TransformOptions::default(),
        )
        .unwrap();
        m.set_event_key(Some(format!("flat-{i}")));
        s = boolean_operation(
            &mut m,
            s,
            cut,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .unwrap();
    }
    m.set_event_key(None);
    (m, s)
}

fn arc_length(edge: Option<u32>, faces: Option<[u32; 2]>) -> DimensionRequest {
    DimensionRequest::ArcLength {
        edge: FeaturePick::Edge { edge, faces },
    }
}

/// Review 2: an arc length measures the arc PICKED -- the edge named, joined
/// only to the pieces of the same arc (a seam's split) -- never every arc the
/// two faces share; named by its faces alone where they share two arcs, it
/// is refused, naming the edges. The certificate re-measures the picked arc.
#[test]
fn an_arc_length_measures_the_arc_picked() {
    let (m, s) = bridged_shaft();
    let d = sheet(&m, s);
    let sides = cylinder_faces(&m, s, 10.0);
    assert_eq!(sides.len(), 1, "fixture: the shaft's side is one face");
    let (bore, top) = (sides[0], plane_face(&m, s, 2, 20.0));
    let aag = attributed_adjacency_graph(&m, s);
    let rims: Vec<u32> = aag.arcs_between(bore, top).iter().map(|a| a.edge).collect();
    assert_eq!(
        rims.len(),
        3,
        "fixture: the cap and the side meet in two arcs, one cut by the seam: {rims:?}"
    );
    // Each arc between the 6 mm legs sweeps 180° - 2 asin(3/10).
    let one_arc = 10.0 * (std::f64::consts::PI - 2.0 * (0.3_f64).asin());

    // Whichever edge is picked -- a whole arc, or a piece of the one the
    // seam cuts -- the arc it is part of is measured.
    for e in &rims {
        let picked =
            plan_add(&m, &d, "TOP", &arc_length(Some(*e), None), "agent").expect("the picked arc");
        let x = find(&picked.drawing, &picked.dimensions[0]);
        assert!(
            (x.value - one_arc).abs() < 1e-3,
            "edge {e}: the picked arc is {one_arc:.3}, not the two together: {}",
            x.value
        );
    }
    let picked =
        plan_add(&m, &d, "TOP", &arc_length(Some(rims[0]), None), "agent").expect("the picked arc");
    let x = find(&picked.drawing, &picked.dimensions[0]);
    let cert = certify_drawing(&m, &picked.drawing);
    assert_eq!(fact(&cert.facts, x).live.verdict, SheetVerdict::Consistent);
    let rebuilt = replayed(&m, s, &[&picked.edit]);
    assert!((find(&rebuilt, &x.id).value - one_arc).abs() < 1e-3);

    let err = plan_add(&m, &d, "TOP", &arc_length(None, Some([bore, top])), "agent").unwrap_err();
    assert_eq!(err.reason, "ambiguous_edge", "{err}");
    assert!(
        rims.iter().all(|e| err.message.contains(&e.to_string())),
        "the refusal names the edges: {err}"
    );

    // The double-D shaft end: whichever topology the flats leave, the
    // picked arc is one 120° arc of the Ø20 circle.
    let (m, s) = double_d_shaft();
    let d = sheet(&m, s);
    let cap = plane_face(&m, s, 2, 20.0);
    let sides = cylinder_faces(&m, s, 10.0);
    let aag = attributed_adjacency_graph(&m, s);
    let arcs: Vec<u32> = sides
        .iter()
        .flat_map(|f| aag.arcs_between(*f, cap))
        .map(|a| a.edge)
        .collect();
    eprintln!(
        "double-D: {} cylinder face(s), {} cap arc edge(s)",
        sides.len(),
        arcs.len()
    );
    let picked =
        plan_add(&m, &d, "TOP", &arc_length(Some(arcs[0]), None), "agent").expect("a double-D arc");
    let x = find(&picked.drawing, &picked.dimensions[0]);
    assert!(
        (x.value - 10.0 * 2.0 * std::f64::consts::FRAC_PI_3).abs() < 1e-3,
        "one 120° arc of R10: {}",
        x.value
    );
}

/// The bridged shaft with a Ø2 hole drilled down through its bridge's beam
/// (its own events, after the bridge): an edit that touches neither the cap
/// nor the shaft's side.
fn drilled_bridge_shaft() -> (BRepModel, SolidId) {
    let (mut m, s) = bridged_shaft();
    m.set_event_key(Some("beam-hole-tool".to_string()));
    let c = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, 24.0), Vector3::Z, 1.0, 6.0)
            .unwrap(),
    );
    m.set_event_key(Some("beam-hole".to_string()));
    let s = boolean_operation(
        &mut m,
        s,
        c,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap();
    m.set_event_key(None);
    (m, s)
}

/// Review 2, kept: an edge picked by its id (where its faces meet in two
/// arcs) is found again on the part rebuilt from its history -- the same
/// events replayed into a fresh model -- and after a later edit that leaves
/// it alone; never dangling, never the other arc.
#[test]
fn a_picked_edge_is_found_again_on_a_rebuilt_part() {
    let (a, s) = bridged_shaft();
    let d = sheet(&a, s);
    let side = cylinder_faces(&a, s, 10.0)[0];
    let top = plane_face(&a, s, 2, 20.0);
    let rims: Vec<u32> = attributed_adjacency_graph(&a, s)
        .arcs_between(side, top)
        .iter()
        .map(|x| x.edge)
        .collect();
    let one_arc = 10.0 * (std::f64::consts::PI - 2.0 * (0.3_f64).asin());
    for e in &rims {
        let plan =
            plan_add(&a, &d, "TOP", &arc_length(Some(*e), None), "agent").expect("the picked arc");
        let id = &plan.dimensions[0];
        for (what, (m, s)) in [
            ("replayed into a fresh model", bridged_shaft()),
            ("after a later edit", drilled_bridge_shaft()),
        ] {
            let mut rebuilt = sheet(&m, s);
            rebuilt.apply_layout_edit(&plan.edit).expect("replays");
            let out = materialize_added_dimensions(&m, &mut rebuilt, None);
            assert!(
                out.iter().all(|x| x.refused.is_none()),
                "edge {e}, {what}: {out:?}"
            );
            let x = find(&rebuilt, id);
            assert!(
                (x.value - one_arc).abs() < 1e-3,
                "edge {e}, {what}: {}",
                x.value
            );
        }
    }
}
/// A 60 x 40 x 10 plate with three equal R8 notches.
fn thrice_notched_plate() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("plate".to_string()));
    let mut plate = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(60.0, 40.0, 10.0)
            .unwrap(),
    );
    for (i, (x, y)) in [(-15.0, -20.0), (15.0, -20.0), (0.0, 20.0)]
        .iter()
        .enumerate()
    {
        m.set_event_key(Some(format!("notch-tool-{i}")));
        let tool = solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(*x, *y, -10.0), Vector3::Z, 8.0, 30.0)
                .unwrap(),
        );
        m.set_event_key(Some(format!("notch-{i}")));
        plate = boolean_operation(
            &mut m,
            plate,
            tool,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .unwrap();
    }
    m.set_event_key(None);
    (m, plate)
}

fn view_of(d: &Drawing, id: &str) -> String {
    d.views
        .iter()
        .find(|v| v.dimensions.iter().any(|x| x.id == id))
        .map(|v| v.name.clone())
        .unwrap_or_else(|| panic!("{id} is on no view"))
}

/// Review 3: a callout the sheet already counts ("2× R8") cannot head a
/// count -- its ink would read "2× 2× R8"; uncount it first. Extending an
/// explicit count says the count the ink prints.
#[test]
fn a_count_onto_a_counted_callout_is_refused_and_a_count_says_its_ink() {
    let (m, s) = twice_notched_plate();
    let d = sheet(&m, s);
    let head = d
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .find(|x| x.kind == "radius" && x.members.len() == 2)
        .expect("fixture: the sheet counts the two notches")
        .clone();
    let notch = cylinder_faces(&m, s, 8.0)[0];
    let single = plan_add(
        &m,
        &d,
        &view_of(&d, &head.id),
        &DimensionRequest::Radius { face: notch },
        "agent",
    )
    .expect("a radius");
    let err = plan_count(
        &m,
        &single.drawing,
        &[head.id.clone(), single.dimensions[0].clone()],
        CountMode::Count,
    )
    .unwrap_err();
    assert_eq!(err.reason, "already_counted", "{err}");

    // Three notches: the automatic "3× R8" uncounted, two counted, then the
    // third counted onto them -- the answer and the ink both say 3×.
    let (m, s) = thrice_notched_plate();
    let d = sheet(&m, s);
    let head = d
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .find(|x| x.kind == "radius" && x.members.len() == 3)
        .expect("fixture: the sheet counts the three notches")
        .clone();
    let un = plan_count(&m, &d, &[head.id.clone()], CountMode::Uncount).expect("uncount");
    let singles: Vec<String> = un
        .drawing
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .filter(|x| x.kind == "radius")
        .map(|x| x.id.clone())
        .collect();
    assert_eq!(singles.len(), 3, "{singles:?}");
    let two = plan_count(
        &m,
        &un.drawing,
        &[singles[0].clone(), singles[1].clone()],
        CountMode::Count,
    )
    .expect("two counted");
    let three = plan_count(
        &m,
        &two.drawing,
        &[singles[0].clone(), singles[2].clone()],
        CountMode::Count,
    )
    .expect("the third counted onto them");
    let ink = compute_layout(&three.drawing)
        .dimensions
        .into_iter()
        .find(|p| p.dim_id == singles[0])
        .expect("the head is inked")
        .label;
    assert_eq!(ink, "3\u{00D7} R8");
    assert!(
        three.done.contains("3\u{00D7}") && three.done.contains("counted 3"),
        "the answer says what the ink says: {}",
        three.done
    );
}

/// A regular hexagon prism, 20 across its flats, 10 high (z in [-5, 5]):
/// a box intersected with two taller copies turned 60° and 120° about Z.
fn hexagon_prism() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("hex".to_string()));
    let mut s = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(20.0, 60.0, 10.0)
            .unwrap(),
    );
    for (i, deg) in [60.0_f64, 120.0].into_iter().enumerate() {
        m.set_event_key(Some(format!("hex-tool-{i}")));
        let b = solid(
            TopologyBuilder::new(&mut m)
                .create_box_3d(20.0, 60.0, 20.0)
                .unwrap(),
        );
        geometry_engine::operations::transform::transform_solid(
            &mut m,
            b,
            geometry_engine::math::Matrix4::rotation_z(deg.to_radians()),
            geometry_engine::operations::transform::TransformOptions::default(),
        )
        .unwrap();
        m.set_event_key(Some(format!("hex-{i}")));
        s = boolean_operation(
            &mut m,
            s,
            b,
            BooleanOp::Intersection,
            BooleanOptions::default(),
        )
        .unwrap();
    }
    m.set_event_key(None);
    (m, s)
}

/// A 200 mm cube on the side of the plane through `p` that the unit normal
/// `n` (in XZ) points to: a cutter whose face lies on that plane.
fn cutter_xz(m: &mut BRepModel, key: &str, p: [f64; 3], n: [f64; 3]) -> SolidId {
    m.set_event_key(Some(key.to_string()));
    let c = solid(
        TopologyBuilder::new(m)
            .create_box_3d(200.0, 200.0, 200.0)
            .unwrap(),
    );
    let phi = (-n[2]).atan2(n[0]);
    let centre = Vector3::new(p[0] + 100.0 * n[0], p[1], p[2] + 100.0 * n[2]);
    geometry_engine::operations::transform::transform_solid(
        m,
        c,
        geometry_engine::math::Matrix4::from_translation(&centre)
            * geometry_engine::math::Matrix4::rotation_y(phi),
        geometry_engine::operations::transform::TransformOptions::default(),
    )
    .unwrap();
    c
}

/// A dovetail along Y: a 40 x 30 x 10 block (z in [-5, 5]) whose two flanks
/// rise from its base at 60° (the base 30 wide, the top narrower).
fn dovetail() -> (BRepModel, SolidId) {
    let (mut m, mut s) = block("dovetail", 40.0, 30.0, 10.0);
    let (sin, cos) = (60.0_f64).to_radians().sin_cos();
    for (i, side) in [-1.0_f64, 1.0].into_iter().enumerate() {
        // The removed side's normal: away from the material, up and out.
        let n = [side * sin, 0.0, cos];
        let c = cutter_xz(
            &mut m,
            &format!("flank-tool-{i}"),
            [side * 15.0, 0.0, -5.0],
            n,
        );
        m.set_event_key(Some(format!("flank-{i}")));
        s = boolean_operation(
            &mut m,
            s,
            c,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .unwrap();
    }
    m.set_event_key(None);
    (m, s)
}

/// The planar faces of `s` whose normal lies in the plane square to `axis`.
fn side_planes(m: &BRepModel, s: SolidId, axis: usize) -> Vec<(u32, [f64; 3])> {
    attributed_adjacency_graph(m, s)
        .nodes
        .iter()
        .filter_map(|n| match &n.geometry {
            FaceGeometry::Plane { normal, .. } if normal[axis].abs() < 1e-9 => {
                Some((n.face, *normal))
            }
            _ => None,
        })
        .collect()
}

fn angle_between(
    m: &BRepModel,
    d: &Drawing,
    view: &str,
    from: FeaturePick,
    to: FeaturePick,
) -> f64 {
    let plan = plan_add(
        m,
        d,
        view,
        &DimensionRequest::Angle {
            from,
            to,
            opening: None,
        },
        "agent",
    )
    .unwrap_or_else(|e| panic!("an angle: {e}"));
    find(&plan.drawing, &plan.dimensions[0]).value
}

/// Review 4: an angle between two faces that meet is the wedge AT the edge
/// they share (the material's, at a convex edge): a hexagon's corner is
/// 120°, a dovetail's flank 60° to its base. Two edges that meet at a corner
/// make the corner's angle. Two faces that do not meet make two
/// supplementary angles: refused, typed.
#[test]
fn an_angle_is_the_corner_the_material_makes() {
    let (m, s) = hexagon_prism();
    let d = sheet(&m, s);
    let sides = side_planes(&m, s, 2);
    assert_eq!(sides.len(), 6, "fixture: a hexagon prism: {sides:?}");
    let at = |deg: f64| {
        sides
            .iter()
            .find(|(_, n)| {
                let a = n[1].atan2(n[0]).to_degrees().rem_euclid(360.0);
                ((a - deg).rem_euclid(360.0)).min((deg - a).rem_euclid(360.0)) < 1e-6
            })
            .map(|(f, _)| *f)
            .unwrap_or_else(|| panic!("a side facing {deg}°: {sides:?}"))
    };
    let (s0, s60, s120) = (at(0.0), at(60.0), at(120.0));
    let corner = angle_between(&m, &d, "TOP", plane(s0), plane(s60));
    assert!(
        (corner - 120.0).abs() < 1e-6,
        "a hexagon's corner: {corner}"
    );
    let top = plane_face(&m, s, 2, 5.0);
    let edges = angle_between(
        &m,
        &d,
        "TOP",
        FeaturePick::Edge {
            edge: None,
            faces: Some([top, s0]),
        },
        FeaturePick::Edge {
            edge: None,
            faces: Some([top, s60]),
        },
    );
    assert!((edges - 120.0).abs() < 1e-6, "the top's corner: {edges}");
    let err = plan_add(
        &m,
        &d,
        "TOP",
        &DimensionRequest::Angle {
            from: plane(s0),
            to: plane(s120),
            opening: None,
        },
        "agent",
    )
    .unwrap_err();
    assert_eq!(err.reason, "ambiguous_angle", "{err}");
    // Named, it is measured: the acute or the obtuse one.
    for (opening, want) in [(AngleOpening::Acute, 60.0), (AngleOpening::Obtuse, 120.0)] {
        let plan = plan_add(
            &m,
            &d,
            "TOP",
            &DimensionRequest::Angle {
                from: plane(s0),
                to: plane(s120),
                opening: Some(opening),
            },
            "agent",
        )
        .expect("a named angle");
        let x = find(&plan.drawing, &plan.dimensions[0]);
        assert!((x.value - want).abs() < 1e-6, "{opening:?}: {}", x.value);
    }

    let (m, s) = dovetail();
    let d = sheet(&m, s);
    let base = plane_face(&m, s, 2, -5.0);
    let flank = side_planes(&m, s, 1)
        .into_iter()
        .find(|(_, n)| n[0] < -0.5 && n[2] > 0.1)
        .map(|(f, _)| f)
        .expect("fixture: the -x flank");
    let a = angle_between(&m, &d, "FRONT", plane(base), plane(flank));
    assert!((a - 60.0).abs() < 1e-6, "a 60° dovetail: {a}");
}

/// Review 5: a sheet drawn in a part frame whose move cannot be made now
/// measures NOTHING on the unmoved part: a plan is refused typed, and a
/// rebuild leaves each added dimension off its view with the reason.
#[test]
fn a_frame_that_cannot_be_applied_measures_nothing() {
    let (m, s) = bored_block();
    let d = sheet(&m, s);
    let bore = cylinder_faces(&m, s, 5.0)[0];
    let x_min = plane_face(&m, s, 0, -20.0);
    let req = |along| DimensionRequest::Linear {
        from: plane(x_min),
        to: FeaturePick::Axis { face: bore },
        along,
    };
    let added = plan_add(&m, &d, "TOP", &req(Along::X), "agent").expect("added");
    let mut broken = added.drawing.clone();
    broken.drawn_frame = Some(DrawnFrame {
        rows: [[0.0; 4]; 4],
        tilt_deg: 0.0,
        placement_undone: false,
    });
    let err = plan_add(&m, &broken, "TOP", &req(Along::Horizontal), "agent").unwrap_err();
    assert_eq!(err.reason, "frame_failed", "{err}");
    let out = materialize_added_dimensions(&m, &mut broken, None);
    assert!(
        !out.is_empty()
            && out.iter().all(|x| x
                .refused
                .as_ref()
                .is_some_and(|r| r.reason == "frame_failed")),
        "{out:?}"
    );
    let key = find(&added.drawing, &added.dimensions[0]).key.clone();
    assert!(
        broken
            .views
            .iter()
            .flat_map(|v| v.dimensions.iter())
            .all(|x| x.key != key),
        "nothing measured on the unmoved part is on the sheet"
    );
}

/// Review 6: an edge the kernel cannot evaluate is refused, naming it --
/// never measured from the samples that happened to evaluate.
#[test]
fn an_edge_that_cannot_be_read_is_refused_typed() {
    let (mut m, s) = twice_notched_plate();
    let d = sheet(&m, s);
    let notch = cylinder_faces(&m, s, 8.0)[0];
    let top = plane_face(&m, s, 2, 5.0);
    let edge = attributed_adjacency_graph(&m, s).arcs_between(notch, top)[0].edge;
    m.edges.get_mut(edge).expect("the edge").curve_id = u32::MAX;
    let err = plan_add(
        &m,
        &d,
        "TOP",
        &arc_length(None, Some([notch, top])),
        "agent",
    )
    .unwrap_err();
    assert_eq!(err.reason, "unreadable_edge", "{err}");
    assert!(err.message.contains(&edge.to_string()), "{err}");
}

/// Review 7: a reattached dimension keeps its key (what was authored on it
/// stays), and that key no longer stands for its first spec: the first spec
/// may be added again; its new spec may not be added a second time, nor
/// may another be reattached onto it.
#[test]
fn a_reattached_dimension_frees_its_first_spec_and_owns_its_new_one() {
    let (m, s) = bored_block();
    let d = sheet(&m, s);
    let bore = cylinder_faces(&m, s, 5.0)[0];
    let (x_min, x_max) = (plane_face(&m, s, 0, -20.0), plane_face(&m, s, 0, 20.0));
    let linear = |from: u32| DimensionRequest::Linear {
        from: plane(from),
        to: FeaturePick::Axis { face: bore },
        along: Along::X,
    };
    let a = plan_add(&m, &d, "TOP", &linear(x_min), "agent").unwrap();
    let id = a.dimensions[0].clone();
    let re = plan_reattach(
        &m,
        &a.drawing,
        &id,
        &ReattachRequest {
            from: Some(plane(x_max)),
            to: None,
            along: None,
            face: None,
            edge: None,
        },
    )
    .expect("reattached");
    let again = plan_add(&m, &re.drawing, "TOP", &linear(x_min), "agent")
        .expect("the first spec is free again");
    assert_ne!(again.dimensions[0], id);
    assert_eq!(again.drawing.added_dimensions.len(), 2);
    let err = plan_add(&m, &re.drawing, "TOP", &linear(x_max), "agent").unwrap_err();
    assert_eq!(err.reason, "already_added", "{err}");
    assert!(err.message.contains(&id), "names the reattached one: {err}");
    let onto = plan_reattach(
        &m,
        &again.drawing,
        &again.dimensions[0],
        &ReattachRequest {
            from: Some(plane(x_max)),
            to: None,
            along: None,
            face: None,
            edge: None,
        },
    )
    .unwrap_err();
    assert_eq!(onto.reason, "already_added", "{onto}");
}

/// Review 8: a group that names one feature twice is refused, typed -- never
/// two records under one key and an id that is not on the sheet.
#[test]
fn a_group_naming_a_feature_twice_is_refused() {
    let (m, s) = stepped_block();
    let d = sheet(&m, s);
    let (z_lo, z_hi) = (plane_face(&m, s, 2, -5.0), plane_face(&m, s, 2, 15.0));
    let err = plan_add_group(
        &m,
        &d,
        "FRONT",
        &plane(z_lo),
        &[plane(z_hi), plane(z_hi)],
        Along::Z,
        GroupStyle::Baseline,
        "agent",
    )
    .unwrap_err();
    assert_eq!(err.reason, "duplicate_feature", "{err}");
}

/// Where the layout puts every dimension: line and text, by id.
fn placements(d: &Drawing) -> BTreeMap<String, ([[f64; 2]; 2], [f64; 2])> {
    compute_layout(d)
        .dimensions
        .into_iter()
        .map(|p| (p.dim_id.clone(), (p.line, p.text_anchor)))
        .collect()
}

fn assert_same_layout(what: &str, live: &Drawing, rebuilt: &Drawing) {
    let (l, r) = (placements(live), placements(rebuilt));
    assert_eq!(
        l.keys().collect::<Vec<_>>(),
        r.keys().collect::<Vec<_>>(),
        "{what}: the same dimensions placed"
    );
    for (id, (line, text)) in &l {
        let (rline, rtext) = &r[id];
        let close =
            |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9;
        assert!(
            close(line[0], rline[0]) && close(line[1], rline[1]) && close(*text, *rtext),
            "{what}: {id} is placed at {line:?} / {text:?} live but {rline:?} / {rtext:?} rebuilt"
        );
    }
}

/// Review 9: three added dimensions and a reattach, and an uncount between
/// two adds, are laid out where they were after the sheet is rebuilt from
/// its history (a restart).
#[test]
fn added_dimensions_are_laid_out_the_same_live_and_rebuilt() {
    let (m, s) = stepped_block();
    let d = sheet(&m, s);
    let (z_lo, z_mid, z_hi) = (
        plane_face(&m, s, 2, -5.0),
        plane_face(&m, s, 2, 5.0),
        plane_face(&m, s, 2, 15.0),
    );
    let (x_lo, x_hi) = (plane_face(&m, s, 0, -20.0), plane_face(&m, s, 0, 20.0));
    let lin = |a: u32, b: u32, along| DimensionRequest::Linear {
        from: plane(a),
        to: plane(b),
        along,
    };
    let p1 = plan_add(&m, &d, "FRONT", &lin(z_lo, z_hi, Along::Z), "agent").unwrap();
    let p2 = plan_add(&m, &p1.drawing, "TOP", &lin(x_lo, x_hi, Along::X), "agent").unwrap();
    let p3 = plan_add(
        &m,
        &p2.drawing,
        "FRONT",
        &lin(z_mid, z_hi, Along::Z),
        "agent",
    )
    .unwrap();
    let p4 = plan_reattach(
        &m,
        &p3.drawing,
        &p1.dimensions[0],
        &ReattachRequest {
            from: None,
            to: Some(plane(z_mid)),
            along: None,
            face: None,
            edge: None,
        },
    )
    .unwrap();
    let rebuilt = replayed(&m, s, &[&p1.edit, &p2.edit, &p3.edit, &p4.edit]);
    assert_same_layout("three added, one reattached", &p4.drawing, &rebuilt);

    let (m, s) = twice_notched_plate();
    let d = sheet(&m, s);
    let head = d
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .find(|x| x.kind == "radius" && x.members.len() == 2)
        .expect("fixture: the sheet counts the two notches")
        .clone();
    let (x_lo, x_hi) = (plane_face(&m, s, 0, -30.0), plane_face(&m, s, 0, 30.0));
    let (z_lo, z_hi) = (plane_face(&m, s, 2, -5.0), plane_face(&m, s, 2, 5.0));
    let q1 = plan_add(&m, &d, "TOP", &lin(x_lo, x_hi, Along::X), "agent").unwrap();
    let q2 = plan_count(&m, &q1.drawing, &[head.id.clone()], CountMode::Uncount).unwrap();
    let q3 = plan_add(
        &m,
        &q2.drawing,
        "FRONT",
        &lin(z_lo, z_hi, Along::Z),
        "agent",
    )
    .unwrap();
    let rebuilt = replayed(&m, s, &[&q1.edit, &q2.edit, &q3.edit]);
    assert_same_layout("an uncount between two adds", &q3.drawing, &rebuilt);
}

// ── Review round 3 ─────────────────────────────────────────────────────────

use geometry_engine::drawing::added_dimension::{AddedSpec, Feature};
use geometry_engine::drawing::hands::{certificate_gate_allowing, KeyedDimensionEdit};

fn cut_with(m: &mut BRepModel, key: &str, s: SolidId, tool: SolidId) -> SolidId {
    m.set_event_key(Some(key.to_string()));
    let out =
        boolean_operation(m, s, tool, BooleanOp::Difference, BooleanOptions::default()).unwrap();
    m.set_event_key(None);
    out
}

/// A 60 x 40 x 20 block (z in [-10, 10]) with a Ø9 bore countersunk 90° at
/// x = -15, and a 118° conical recess (a drill point's shape) at x = +15.
fn cone_block() -> (BRepModel, SolidId) {
    let (mut m, mut s) = block("block", 60.0, 40.0, 20.0);
    m.set_event_key(Some("bore-tool".to_string()));
    let bore = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(-15.0, 0.0, -15.0), Vector3::Z, 4.5, 30.0)
            .unwrap(),
    );
    s = cut_with(&mut m, "bore", s, bore);
    m.set_event_key(Some("csk-tool".to_string()));
    let csk = solid(
        TopologyBuilder::new(&mut m)
            .create_cone_3d(Point3::new(-15.0, 0.0, 5.5), Vector3::Z, 4.5, 9.0, 4.5)
            .unwrap(),
    );
    s = cut_with(&mut m, "csk", s, csk);
    let h = 8.0;
    m.set_event_key(Some("point-tool".to_string()));
    let point = solid(
        TopologyBuilder::new(&mut m)
            .create_cone_3d(
                Point3::new(15.0, 0.0, 6.0),
                Vector3::Z,
                0.0,
                h * (59.0_f64).to_radians().tan(),
                h,
            )
            .unwrap(),
    );
    s = cut_with(&mut m, "point", s, point);
    (m, s)
}

/// The cone faces of `s` with their half-angles, degrees.
fn cone_faces(m: &BRepModel, s: SolidId) -> Vec<(u32, f64)> {
    attributed_adjacency_graph(m, s)
        .nodes
        .iter()
        .filter_map(|n| match &n.geometry {
            FaceGeometry::Cone { half_angle, .. } => Some((n.face, half_angle.to_degrees())),
            _ => None,
        })
        .collect()
}

fn cone_angle(m: &BRepModel, d: &Drawing, face: u32) -> Dimension2d {
    let plan = plan_add(
        m,
        d,
        "FRONT",
        &DimensionRequest::ConeAngle { face },
        "agent",
    )
    .unwrap_or_else(|e| panic!("a cone angle: {e}"));
    find(&plan.drawing, &plan.dimensions[0]).clone()
}

/// Round 3, H1: a cone is stated as the kernel's own convention states it
/// (`cone_angles`) -- a countersink and a drill point by their included
/// angle, a weld bevel by its angle from the end face -- never the
/// half-angle; a cone the automatic sheet states already is that statement
/// restated (it carries its identity).
#[test]
fn a_cone_angle_is_stated_by_the_kernels_convention() {
    let (m, s) = cone_block();
    let d = sheet(&m, s);
    let cones = cone_faces(&m, s);
    let at = |deg: f64| {
        cones
            .iter()
            .find(|(_, h)| (h - deg).abs() < 1e-6)
            .map(|(f, _)| *f)
            .unwrap_or_else(|| panic!("fixture: a cone of half-angle {deg}: {cones:?}"))
    };
    let csk = cone_angle(&m, &d, at(45.0));
    assert!(
        (csk.value - 90.0).abs() < 1e-6,
        "a 90° countersink: {}",
        csk.value
    );
    let point_face = at(59.0);
    let point = cone_angle(&m, &d, point_face);
    assert!(
        (point.value - 118.0).abs() < 1e-6,
        "a 118° drill point: {}",
        point.value
    );
    if let Some(auto) = d
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .find(|x| x.kind == "angle" && x.entities == vec![point_face])
    {
        assert!((auto.value - 118.0).abs() < 1e-6, "{auto:?}");
        assert_eq!(point.pid, auto.pid, "restates the automatic 118°");
    }

    // A weld bevel: an external cone steeper than 45° to its axis ending the
    // part at its end face -- stated from the end face, 90° - half.
    let mut m = BRepModel::new();
    m.set_event_key(Some("bevel".to_string()));
    let s = solid(
        TopologyBuilder::new(&mut m)
            .create_cone_3d(
                Point3::new(0.0, 0.0, 0.0),
                Vector3::Z,
                10.0,
                7.0,
                3.0 * (37.5_f64).to_radians().tan(),
            )
            .unwrap(),
    );
    m.set_event_key(None);
    let d = sheet(&m, s);
    let bevel = cone_faces(&m, s)[0].0;
    let x = cone_angle(&m, &d, bevel);
    assert!(
        (x.value - 37.5).abs() < 1e-6,
        "a 37.5° weld bevel: {}",
        x.value
    );
}

/// Round 3, H2: a group restyled keeps each record on ITS feature -- what was
/// authored on it (a tolerance) stays on the length it was written for,
/// through a chain and back, live and rebuilt.
#[test]
fn a_group_restyle_keeps_each_record_on_its_feature() {
    let (m, s) = stepped_block();
    let d = sheet(&m, s);
    let (z_lo, z_mid, z_hi) = (
        plane_face(&m, s, 2, -5.0),
        plane_face(&m, s, 2, 5.0),
        plane_face(&m, s, 2, 15.0),
    );
    let group = plan_add_group(
        &m,
        &d,
        "FRONT",
        &plane(z_lo),
        &[plane(z_hi), plane(z_mid)],
        Along::Z,
        GroupStyle::Baseline,
        "agent",
    )
    .unwrap();
    let far = group
        .dimensions
        .iter()
        .find(|id| (find(&group.drawing, id).value - 20.0).abs() < 1e-9)
        .cloned()
        .expect("the 20");
    let key = find(&group.drawing, &far).key.clone().unwrap();
    let to_of = |d: &Drawing| match &d.added_dimensions[&key].spec {
        AddedSpec::Linear { to, .. } => to.clone(),
        o => panic!("{o:?}"),
    };
    let far_feature = to_of(&group.drawing);
    let tol = LayoutEdit {
        dimension_edits: vec![KeyedDimensionEdit {
            key: key.clone(),
            edit: DimensionEdit {
                tolerance: Some(DimTolerance::Symmetric { pm: 0.1 }),
                ..DimensionEdit::default()
            },
        }],
        ..LayoutEdit::default()
    };
    let mut live = group.drawing.clone();
    live.apply_layout_edit(&tol).unwrap();
    let ids: Vec<&String> = group.dimensions.iter().collect();
    let chain = restyle(&m, &live, &ids, GroupStyle::Chain);
    assert_eq!(
        to_of(&chain.drawing),
        far_feature,
        "in the chain it still ends at its feature"
    );
    let back = restyle(&m, &chain.drawing, &ids, GroupStyle::Baseline);
    assert_eq!(to_of(&back.drawing), far_feature);
    assert!(
        (find(&back.drawing, &far).value - 20.0).abs() < 1e-9,
        "the toleranced length is the 20 again: {}",
        find(&back.drawing, &far).value
    );
    let rebuilt = replayed(&m, s, &[&group.edit, &tol, &chain.edit, &back.edit]);
    assert!((find(&rebuilt, &far).value - 20.0).abs() < 1e-9);
}

fn suppress(d: &mut Drawing, id: &str) {
    let key = find(d, id).key.clone().unwrap();
    let mut e = d.dimension_edits.get(&key).cloned().unwrap_or_default();
    e.suppressed = Some(Waiver {
        by: "V. Sharma".to_string(),
        reason: "a test".to_string(),
        awaiting_person: false,
    });
    d.apply_dimension_edit(&key, e);
}

/// The thrice-notched plate's automatic "3× R8" uncounted: its three radii.
fn three_radii() -> (BRepModel, SolidId, Drawing, Vec<String>) {
    let (m, s) = thrice_notched_plate();
    let d = sheet(&m, s);
    let head = d
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .find(|x| x.kind == "radius" && x.members.len() == 3)
        .expect("fixture: the sheet counts the three notches")
        .clone();
    let un = plan_count(&m, &d, &[head.id], CountMode::Uncount).expect("uncount");
    let singles: Vec<String> = un
        .drawing
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .filter(|x| x.kind == "radius")
        .map(|x| x.id.clone())
        .collect();
    assert_eq!(singles.len(), 3, "{singles:?}");
    (m, s, un.drawing, singles)
}

/// Round 3, H3: a suppressed head's members may be counted onto another
/// head; restoring the first would state them twice -- refused, typed.
#[test]
fn restoring_a_head_whose_members_are_counted_elsewhere_is_refused() {
    let (m, _, d, r) = three_radii();
    let (h1, h2, member) = (&r[0], &r[1], &r[2]);
    let by_h2 = plan_count(&m, &d, &[h2.clone(), member.clone()], CountMode::Count).unwrap();
    let mut off = by_h2.drawing.clone();
    suppress(&mut off, h2);
    // Off the sheet, a head counts nothing more.
    let err = plan_count(&m, &off, &[h2.clone(), h1.clone()], CountMode::Count).unwrap_err();
    assert_eq!(err.reason, "suppressed", "{err}");
    let by_h1 = plan_count(&m, &off, &[h1.clone(), member.clone()], CountMode::Count)
        .expect("counted onto the other head while the first is off the sheet");
    let err = plan_restore(&by_h1.drawing, h2).unwrap_err();
    assert_eq!(err.reason, "double_count", "{err}");
    assert!(err.message.contains(member.as_str()), "{err}");
}

/// Round 3, H4: a counted member suppressed leaves its head's count -- the
/// ink and the certificate print the same count, and the member is a waived
/// omission.
#[test]
fn a_suppressed_member_leaves_its_count_on_the_ink_and_the_certificate() {
    let (m, _, d, r) = three_radii();
    let all = plan_count(&m, &d, &r, CountMode::Count).expect("all three counted");
    let mut off = all.drawing.clone();
    suppress(&mut off, &r[1]);
    let ink = compute_layout(&off)
        .dimensions
        .into_iter()
        .find(|p| p.dim_id == r[0])
        .expect("the head is inked")
        .label;
    assert_eq!(ink, "2\u{00D7} R8");
    let cert = certify_drawing(&m, &off);
    let head = find(&off, &r[0]);
    let fact = cert
        .facts
        .iter()
        .find(|f| f.face_ids == head.entities && f.label.ends_with("R8"))
        .expect("the head's fact");
    assert_eq!(
        fact.label, ink,
        "the certificate states what the paper prints"
    );
    let key = find(&off, &r[1]).key.clone();
    assert!(
        cert.omissions
            .iter()
            .any(|o| o.waiver.is_some() && o.entities == find(&off, &r[1]).entities),
        "the suppressed member is a waived omission: {:?} ({key:?})",
        cert.omissions
    );
}

/// Round 3, H5: a chained location is stated only while the location it is
/// chained from is: suppressing a chain's middle leaves the location after
/// it unlocated -- an omission the gate refuses, never a "10 from" a place
/// the sheet no longer states.
#[test]
fn a_chain_without_its_anchor_states_nothing() {
    let (m, s) = plate_with_four_bosses();
    let d = sheet(&m, s);
    let (ids, _) = four_locations(&d);
    let (a, c, b) = (&ids[0], &ids[1], &ids[2]);
    let chain = restyle(&m, &d, &[a, c, b], GroupStyle::Chain);
    let before = certify_drawing(&m, &chain.drawing);
    let mut off = chain.drawing.clone();
    suppress(&mut off, c);
    let after = certify_drawing(&m, &off);
    let b_faces = find(&off, b).entities.clone();
    assert!(
        after
            .omissions
            .iter()
            .any(|o| o.waiver.is_none() && o.entities == b_faces),
        "the location chained from the suppressed one is owed again: {:?}",
        after.omissions
    );
    let c_key = find(&off, c).key.clone().unwrap();
    let gate = certificate_gate_allowing(&before, &after, &[c_key].into());
    assert!(gate.is_err(), "the gate refuses it: {gate:?}");
}

/// Round 3, H6: an added dimension belongs to its VIEW, not to its view's
/// name: renamed, the view keeps it; another view renamed to the old name
/// does not adopt it -- live and rebuilt alike.
#[test]
fn an_added_dimension_stays_on_its_view_when_views_are_renamed() {
    let (m, s) = bored_block();
    let d = sheet(&m, s);
    let bore = cylinder_faces(&m, s, 5.0)[0];
    let x_min = plane_face(&m, s, 0, -20.0);
    let plan = plan_add(
        &m,
        &d,
        "TOP",
        &DimensionRequest::Linear {
            from: plane(x_min),
            to: FeaturePick::Axis { face: bore },
            along: Along::X,
        },
        "agent",
    )
    .unwrap();
    let id = plan.dimensions[0].clone();
    let top_id = view_of(&plan.drawing, &id);
    let top = plan
        .drawing
        .views
        .iter()
        .find(|v| v.name == top_id)
        .map(|v| v.id)
        .unwrap();
    let rename = |d: &mut Drawing| {
        for v in &mut d.views {
            if v.id == top {
                v.name = "PLAN".to_string();
            } else if v.name == "FRONT" {
                v.name = "TOP".to_string();
            }
        }
    };
    let mut live = plan.drawing.clone();
    rename(&mut live);
    let out = materialize_added_dimensions(&m, &mut live, None);
    assert!(out.iter().all(|x| x.refused.is_none()), "{out:?}");
    assert_eq!(view_of(&live, &id), "PLAN", "it stays on its view");
    let mut rebuilt = sheet(&m, s);
    rebuilt.apply_layout_edit(&plan.edit).unwrap();
    rename(&mut rebuilt);
    let out = materialize_added_dimensions(&m, &mut rebuilt, None);
    assert!(out.iter().all(|x| x.refused.is_none()), "{out:?}");
    assert_eq!(view_of(&rebuilt, &id), "PLAN");
    assert!((find(&rebuilt, &id).value - find(&live, &id).value).abs() < 1e-9);
}

/// The four-boss plate with its third boss (the 38) made again under other
/// event keys: the same part, but that boss's faces -- and so its location's
/// record -- are new.
fn plate_with_four_bosses_remade() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("plate".to_string()));
    let mut s = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(100.0, 40.0, 10.0)
            .unwrap(),
    );
    for (i, (x, r)) in [(10.0, 3.0), (24.0, 4.0), (38.0, 5.0), (55.0, 6.0)]
        .into_iter()
        .enumerate()
    {
        let tag = if i == 1 {
            "remade-".to_string()
        } else {
            String::new()
        };
        m.set_event_key(Some(format!("{tag}boss-tool-{i}")));
        let boss = solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(x - 50.0, 0.0, 5.0), Vector3::Z, r, 10.0)
                .unwrap(),
        );
        m.set_event_key(Some(format!("{tag}boss-{i}")));
        s = boolean_operation(&mut m, s, boss, BooleanOp::Union, BooleanOptions::default())
            .unwrap();
    }
    m.set_event_key(None);
    (m, s)
}

/// Round 3, M1: a chained location whose record the part no longer has is
/// taken out of its chain -- never relinked from the link it printed --
/// so the sheet a later change plans equals the sheet rebuilt.
#[test]
fn a_chained_location_that_cannot_be_restated_leaves_its_chain() {
    let (m, s) = plate_with_four_bosses();
    let d = sheet(&m, s);
    let (ids, _) = four_locations(&d);
    let (a, c, b) = (&ids[0], &ids[1], &ids[2]);
    let chain = restyle(&m, &d, &[a, c, b], GroupStyle::Chain);
    // The part changes (C's boss made again); a later change of the sheet
    // is planned on it.
    let (m2, s2) = plate_with_four_bosses_remade();
    let (z_lo, z_hi) = (plane_face(&m2, s2, 2, -5.0), plane_face(&m2, s2, 2, 5.0));
    let later = plan_add(
        &m2,
        &chain.drawing,
        "FRONT",
        &DimensionRequest::Linear {
            from: plane(z_lo),
            to: plane(z_hi),
            along: Along::Z,
        },
        "agent",
    )
    .expect("a later change");
    let rebuilt = replayed(&m2, s2, &[&chain.edit, &later.edit]);
    let b_live = find(&later.drawing, b);
    let b_rebuilt = find(&rebuilt, b);
    assert!(
        (b_live.value - b_rebuilt.value).abs() < 1e-9 && b_live.chain_from == b_rebuilt.chain_from,
        "live {} ({:?}) but rebuilt {} ({:?})",
        b_live.value,
        b_live.chain_from,
        b_rebuilt.value,
        b_rebuilt.chain_from
    );
}

/// Round 3: one measurement named two ways is one dimension -- an edge by
/// its faces either way round or by its id, a vertex by its id or its
/// faces, a length from either end.
#[test]
fn the_same_measurement_named_two_ways_is_one_dimension() {
    let (m, s) = block("block", 40.0, 30.0, 20.0);
    let d = sheet(&m, s);
    let (x_min, x_max) = (plane_face(&m, s, 0, -20.0), plane_face(&m, s, 0, 20.0));
    let (y_max, top) = (plane_face(&m, s, 1, 15.0), plane_face(&m, s, 2, 10.0));
    let edge = attributed_adjacency_graph(&m, s).arcs_between(top, x_max)[0].edge;
    let corner = {
        let e = m.edges.get(edge).unwrap();
        [e.start_vertex, e.end_vertex]
            .into_iter()
            .find(|v| (m.vertices.get(*v).unwrap().position[1] - 15.0).abs() < 1e-9)
            .unwrap()
    };
    let to = |feature: FeaturePick| DimensionRequest::Linear {
        from: plane(x_min),
        to: feature,
        along: Along::X,
    };
    let twice = |first: DimensionRequest, second: DimensionRequest, what: &str| {
        let added = plan_add(&m, &d, "TOP", &first, "agent")
            .unwrap_or_else(|e| panic!("{what}: the first: {e}"));
        let err = plan_add(&m, &added.drawing, "TOP", &second, "agent")
            .err()
            .unwrap_or_else(|| panic!("{what}: the second was added too"));
        assert_eq!(err.reason, "already_added", "{what}: {err}");
    };
    twice(
        to(FeaturePick::Edge {
            edge: None,
            faces: Some([top, x_max]),
        }),
        to(FeaturePick::Edge {
            edge: None,
            faces: Some([x_max, top]),
        }),
        "an edge's faces either way round",
    );
    twice(
        to(FeaturePick::Edge {
            edge: Some(edge),
            faces: None,
        }),
        to(FeaturePick::Edge {
            edge: None,
            faces: Some([top, x_max]),
        }),
        "an edge by its id and by its faces",
    );
    twice(
        to(FeaturePick::Vertex {
            vertex: Some(corner),
            faces: None,
        }),
        to(FeaturePick::Vertex {
            vertex: None,
            faces: Some(vec![y_max, top, x_max]),
        }),
        "a vertex by its id and by its faces",
    );
    twice(
        DimensionRequest::Linear {
            from: plane(x_min),
            to: plane(x_max),
            along: Along::X,
        },
        DimensionRequest::Linear {
            from: plane(x_max),
            to: plane(x_min),
            along: Along::X,
        },
        "a length from either end",
    );
    let _ = Feature::Plane {
        face: String::new(),
    };
}

/// Round 3: a restyle by ids passes over a suppressed location, as a
/// restyle of a whole view does.
#[test]
fn a_restyle_by_ids_passes_over_a_suppressed_location() {
    let (m, s) = plate_with_four_bosses();
    let d = sheet(&m, s);
    let (ids, _) = four_locations(&d);
    let (a, c, b) = (&ids[0], &ids[1], &ids[2]);
    let mut off = d.clone();
    suppress(&mut off, c);
    let chain = restyle(&m, &off, &[a, c, b], GroupStyle::Chain);
    assert!(!chain.dimensions.contains(c), "{}", chain.done);
    let c_key = find(&off, c).key.clone().unwrap();
    assert!(chain
        .drawing
        .dimension_edits
        .get(&c_key)
        .is_none_or(|e| e.style.is_none()));
}

/// Round 3: a location the sheet prints as a reference -- "(38)" -- keeps
/// its parentheses when it is restated in a chain and back.
#[test]
fn a_reference_location_keeps_its_parentheses_in_a_chain() {
    let (m, s) = plate_with_four_bosses();
    let mut d = sheet(&m, s);
    let (ids, v) = four_locations(&d);
    let (a, b) = (&ids[0], &ids[2]);
    for view in &mut d.views {
        for x in &mut view.dimensions {
            if &x.id == b {
                x.label = format!("({})", v[2]);
            }
        }
    }
    let chain = restyle(&m, &d, &[a, b], GroupStyle::Chain);
    assert_eq!(find(&chain.drawing, b).label, format!("({})", v[2] - v[0]));
    let back = restyle(&m, &chain.drawing, &[a, b], GroupStyle::Baseline);
    assert_eq!(find(&back.drawing, b).label, format!("({})", v[2]));
}

/// Round 3: a sheet whose frame cannot be applied, with chains and no added
/// dimension, says its chains were not restated -- never silent.
#[test]
fn a_frame_failure_names_the_reshapes_it_could_not_apply() {
    let (m, s) = plate_with_four_bosses();
    let d = sheet(&m, s);
    let (ids, _) = four_locations(&d);
    let chain = restyle(&m, &d, &[&ids[0], &ids[2]], GroupStyle::Chain);
    let mut broken = chain.drawing.clone();
    assert!(broken.added_dimensions.is_empty());
    broken.drawn_frame = Some(DrawnFrame {
        rows: [[0.0; 4]; 4],
        tilt_deg: 0.0,
        placement_undone: false,
    });
    let out = materialize_added_dimensions(&m, &mut broken, None);
    assert!(
        !out.is_empty()
            && out.iter().all(|x| x
                .refused
                .as_ref()
                .is_some_and(|r| r.reason == "frame_failed")),
        "{out:?}"
    );
}

/// Every stale verdict of an added dimension names its reason where it is
/// decided (review fix 4): a part that changed under the ink is
/// `stale_value`; a callout whose ink no longer reads what the part does is
/// `label_mismatch`.
///
/// Mutation: drop the `reads_otherwise` arm of the code in
/// `added_live_check` -> the callout carries no code -> RED.
#[test]
fn an_added_dimension_names_why_it_is_stale() {
    use geometry_engine::drawing::sheet_certificate::ReasonCode;
    let (m1, s1) = block("block", 40.0, 30.0, 20.0);
    let (d1, id) = add_height(&m1, s1, &sheet(&m1, s1), 20.0);
    let (m2, _) = block("block", 40.0, 30.0, 25.0);
    let stale = certify_drawing(&m2, &d1);
    let f = fact(&stale.facts, find(&d1, &id));
    assert_eq!(f.live.verdict, SheetVerdict::Stale, "{f:?}");
    assert_eq!(f.live.code, Some(ReasonCode::StaleValue), "{f:?}");

    let (m, s) = twice_bored_block();
    let holes = cylinder_faces(&m, s, 3.0);
    let d = without(sheet(&m, s), "hole_callout", &holes);
    let plan = plan_add(
        &m,
        &d,
        "TOP",
        &DimensionRequest::Callout {
            callout: CalloutKind::Pattern,
            face: holes[0],
        },
        "agent",
    )
    .expect("a pattern callout");
    let mut drawing = plan.drawing.clone();
    let dim_id = plan.dimensions[0].clone();
    for v in &mut drawing.views {
        for x in &mut v.dimensions {
            if x.id == dim_id {
                x.label = x.label.replacen('2', "3", 1);
            }
        }
    }
    let cert = certify_drawing(&m, &drawing);
    let f = fact(&cert.facts, find(&drawing, &dim_id));
    assert_eq!(f.live.verdict, SheetVerdict::Stale, "{f:?}");
    assert_eq!(f.live.code, Some(ReasonCode::LabelMismatch), "{f:?}");
}

// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Reading a part: which faces a look shows, which a section cuts, and the
//! reading rules' findings -- what has not been looked at, what no outside
//! view reaches, and what has not been said about the part.

use std::collections::{BTreeMap, BTreeSet};

use geometry_engine::guidance::{
    best_direction, check, faces_cut_by_plane, faces_visible_from, part_facts, Actor, Decision,
    DecisionTopic, Evidence, Facts, Finding, PartFacts, SheetInputs,
};
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::fillet::{FilletType, PropagationMode};
use geometry_engine::operations::revolve::{revolve_meridian, RevolveOptions};
use geometry_engine::operations::{
    boolean_operation, fillet_edges, transform_solid, BooleanOp, BooleanOptions, FilletOptions,
    TransformOptions,
};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::render::dimensioned::coverage_report;
use geometry_engine::tessellation::TessellationParams;

fn solid(g: Result<GeometryId, impl std::fmt::Debug>) -> SolidId {
    match g {
        Ok(GeometryId::Solid(s)) => s,
        other => panic!("expected a solid: {other:?}"),
    }
}

fn moved(m: &mut BRepModel, s: SolidId, by: [f64; 3]) {
    transform_solid(
        m,
        s,
        Matrix4::from_translation(&Vector3::new(by[0], by[1], by[2])),
        TransformOptions::default(),
    )
    .expect("translate");
}

/// A 100 x 60 x 20 block (centred on the origin) with a 30 x 20 x 8 pocket
/// cut into its BOTTOM face.
fn block_with_bottom_pocket() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let block = solid(TopologyBuilder::new(&mut m).create_box_3d(100.0, 60.0, 20.0));
    let pocket = solid(TopologyBuilder::new(&mut m).create_box_3d(30.0, 20.0, 10.0));
    moved(&mut m, pocket, [0.0, 0.0, -7.0]);
    let s = boolean_operation(
        &mut m,
        block,
        pocket,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("cut the pocket");
    (m, s)
}

/// A 60 mm cube with a 20 mm cubic void at its centre, open to nothing.
fn cube_with_void() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let cube = solid(TopologyBuilder::new(&mut m).create_box_3d(60.0, 60.0, 60.0));
    let void = solid(TopologyBuilder::new(&mut m).create_box_3d(20.0, 20.0, 20.0));
    let s = boolean_operation(
        &mut m,
        cube,
        void,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("cut the void");
    assert_eq!(
        m.solids.get(s).map(|x| x.inner_shells.len()),
        Some(1),
        "fixture: the void is an inner shell"
    );
    (m, s)
}

/// A turned sleeve, axis Z: bore Ø20, outside Ø40, 100 long, with an
/// internal groove Ø26 x 10 at mid-length -- faces no outside view reaches.
fn grooved_sleeve() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let meridian = [
        (10.0, 0.0),
        (20.0, 0.0),
        (20.0, 100.0),
        (10.0, 100.0),
        (10.0, 55.0),
        (13.0, 55.0),
        (13.0, 45.0),
        (10.0, 45.0),
    ];
    let s = revolve_meridian(
        &mut m,
        &meridian,
        RevolveOptions {
            axis_origin: Point3::new(0.0, 0.0, 0.0),
            axis_direction: Vector3::new(0.0, 0.0, 1.0),
            angle: std::f64::consts::TAU,
            segments: 96,
            ..Default::default()
        },
    )
    .expect("revolve the sleeve");
    (m, s)
}

/// A 40 x 40 x 20 block with one edge filleted R3: the fillet's faces.
fn block_with_a_fillet() -> (BRepModel, SolidId, Vec<u32>) {
    let mut m = BRepModel::new();
    let s = solid(TopologyBuilder::new(&mut m).create_box_3d(40.0, 40.0, 20.0));
    let edge = m
        .edges
        .iter()
        .find_map(|(id, e)| {
            let a = m.vertices.get(e.start_vertex)?.position;
            let b = m.vertices.get(e.end_vertex)?.position;
            let top_front = |p: [f64; 3]| (p[1] - 20.0).abs() < 1e-9 && (p[2] - 10.0).abs() < 1e-9;
            (top_front(a) && top_front(b)).then_some(id)
        })
        .expect("the top front edge");
    let faces = fillet_edges(
        &mut m,
        s,
        vec![edge],
        FilletOptions {
            fillet_type: FilletType::Constant(3.0),
            radius: 3.0,
            propagation: PropagationMode::None,
            ..Default::default()
        },
    )
    .expect("fillet the edge");
    (m, s, faces)
}

const ISO: [f64; 3] = [
    -0.577_350_269_189_625_8,
    -0.577_350_269_189_625_8,
    -0.577_350_269_189_625_8,
];
const FRONT: [f64; 3] = [0.0, -1.0, 0.0];
const TOP: [f64; 3] = [0.0, 0.0, -1.0];
const RIGHT: [f64; 3] = [-1.0, 0.0, 0.0];

fn reading_params() -> serde_json::Value {
    serde_json::json!({ "ignore_area_fraction": 0.002, "ignore_blends": true })
}

fn facts(part: PartFacts, evidence: Evidence) -> Facts {
    Facts {
        part: Some(part),
        sheet: SheetInputs::default(),
        evidence,
        plan_confirmed: false,
        lifecycle: None,
        profile: None,
    }
}

fn run(name: &str, f: &Facts) -> Vec<Finding> {
    check(name).unwrap_or_else(|| panic!("no check {name}"))(f, &reading_params())
}

/// The keys of the faces `dirs` (camera to scene) show.
fn seen_from(m: &BRepModel, s: SolidId, pf: &PartFacts, dirs: &[[f64; 3]]) -> BTreeSet<String> {
    let shown =
        faces_visible_from(m, s, dirs, 256, &TessellationParams::default()).expect("visibility");
    pf.faces
        .iter()
        .filter(|f| shown.contains_key(&f.id))
        .map(|f| f.key())
        .collect()
}

/// The four standard views (iso, front, top, right) never see a pocket cut
/// into the bottom face. The direction that shows most of what is unseen
/// looks UP (from below), and looking from where it points, then again from
/// wherever the next best look points, sees every outside face.
///
/// Mutation: make `faces_visible_from` ignore `dirs` (always the four
/// standard views) -> the best direction is never below -> RED.
#[test]
fn the_four_standard_views_miss_a_bottom_pocket_and_the_best_direction_looks_up() {
    let (m, s) = block_with_bottom_pocket();
    let pf = part_facts(&m, s).expect("part facts");
    let pocket: Vec<String> = pf
        .faces
        .iter()
        .filter(|f| f.centroid[2] > -9.5 && f.centroid[2] < -1.5)
        .map(|f| f.key())
        .collect();
    assert_eq!(
        pocket.len(),
        5,
        "fixture: the pocket's floor and four walls"
    );

    let mut evidence = Evidence {
        seen: seen_from(&m, s, &pf, &[ISO, FRONT, TOP, RIGHT]),
        ..Evidence::default()
    };
    let found = run("unseen_faces", &facts(pf.clone(), evidence.clone()));
    assert_eq!(found.len(), 1, "{found:?}");
    for k in &pocket {
        assert!(
            found[0].elements.contains(k),
            "pocket face {k} unseen: {found:?}"
        );
    }
    let call = &found[0].calls[0];
    assert_eq!(call.tool, "render_part");
    assert_eq!(call.args["mode"], "ids");

    let unseen: BTreeSet<u32> = pf
        .faces
        .iter()
        .filter(|f| found[0].elements.contains(&f.key()))
        .map(|f| f.id)
        .collect();
    let (toward, shows) = best_direction(&m, s, &unseen).expect("a best direction");
    assert!(toward[2] < -0.5, "the best look is from below: {toward:?}");
    assert!(shows >= 4, "{shows}");

    let mut looks = 0;
    loop {
        let open = run("unseen_faces", &facts(pf.clone(), evidence.clone()));
        if open.is_empty() {
            break;
        }
        looks += 1;
        assert!(
            looks <= 3,
            "three looks from the best direction see it all: {open:?}"
        );
        let unseen: BTreeSet<u32> = pf
            .faces
            .iter()
            .filter(|f| open[0].elements.contains(&f.key()))
            .map(|f| f.id)
            .collect();
        let (from, _) = best_direction(&m, s, &unseen).expect("best");
        let dir = [-from[0], -from[1], -from[2]];
        evidence.seen.extend(seen_from(&m, s, &pf, &[dir]));
    }
}

/// A void inside a cube is unseen from every outside direction; the section
/// the rule proposes cuts at least four of its six faces; once they are
/// cut, nothing is left to find.
///
/// Mutation: drop the cut set from `internal_unseen` -> the finding stays
/// after the section -> RED.
#[test]
fn an_internal_void_is_unseen_from_every_outside_direction_and_a_section_through_it_cuts_it() {
    let (m, s) = cube_with_void();
    let pf = part_facts(&m, s).expect("part facts");
    let void: Vec<&geometry_engine::guidance::FaceFact> = pf
        .faces
        .iter()
        .filter(|f| f.centroid.iter().all(|c| c.abs() <= 10.0 + 1e-6))
        .collect();
    assert_eq!(void.len(), 6, "fixture: six void faces");
    for f in &void {
        assert!(
            !pf.outside_visible.contains(&f.key()),
            "{} seen from outside: {:?}",
            f.id,
            pf.faces
                .iter()
                .map(|x| (x.id, x.key(), x.centroid))
                .collect::<Vec<_>>()
        );
    }
    let found = run("internal_unseen", &facts(pf.clone(), Evidence::default()));
    assert_eq!(found.len(), 1, "{found:?}");
    for f in &void {
        assert!(found[0].elements.contains(&f.key()));
    }
    let call = &found[0].calls[0];
    assert_eq!(call.tool, "section_view");
    let v3 = |v: &serde_json::Value| -> [f64; 3] {
        let a = v.as_array().expect("array");
        [
            a[0].as_f64().unwrap(),
            a[1].as_f64().unwrap(),
            a[2].as_f64().unwrap(),
        ]
    };
    let (origin, normal) = (v3(&call.args["p"]), v3(&call.args["normal"]));
    let cut =
        faces_cut_by_plane(&m, s, origin, normal, &TessellationParams::default()).expect("cut");
    let void_cut: Vec<u32> = void
        .iter()
        .map(|f| f.id)
        .filter(|id| cut.contains(id))
        .collect();
    assert!(
        void_cut.len() >= 4,
        "the proposed section cuts {void_cut:?}"
    );
    assert_eq!(
        found[0].values.get("k").map(String::as_str),
        Some(void_cut.len().to_string().as_str()),
        "k counts the faces the plane cuts"
    );

    let evidence = Evidence {
        cut: void.iter().map(|f| f.key()).collect(),
        ..Evidence::default()
    };
    assert!(run("internal_unseen", &facts(pf, evidence)).is_empty());
}

/// A turned part is sectioned through its axis: the proposed plane's normal
/// is square to the turned axis.
#[test]
fn a_turned_part_is_sectioned_through_its_axis() {
    let (m, s) = grooved_sleeve();
    let pf = part_facts(&m, s).expect("part facts");
    let (_, axis) = pf.turned_axis.expect("the sleeve is turned");
    let found = run("internal_unseen", &facts(pf.clone(), Evidence::default()));
    assert_eq!(found.len(), 1, "the groove is inside: {found:?}");
    let n = found[0].calls[0].args["normal"]
        .as_array()
        .expect("normal")
        .clone();
    let n: Vec<f64> = n.iter().map(|x| x.as_f64().unwrap()).collect();
    let dot = n[0] * axis[0] + n[1] * axis[1] + n[2] * axis[2];
    assert!(dot.abs() < 1e-9, "normal {n:?} against axis {axis:?}");
}

/// A blend is never reported unseen: located by the faces it joins.
#[test]
fn blends_and_slivers_are_never_unseen() {
    let (m, s, fillet) = block_with_a_fillet();
    assert!(!fillet.is_empty(), "fixture: the fillet made faces");
    let pf = part_facts(&m, s).expect("part facts");
    for f in &fillet {
        let fact = pf.faces.iter().find(|x| x.id == *f).expect("fillet face");
        assert!(fact.blend, "face {f} is a blend: {fact:?}");
    }
    let keys: BTreeSet<String> = pf
        .faces
        .iter()
        .filter(|f| fillet.contains(&f.id))
        .map(|f| f.key())
        .collect();
    for name in ["unseen_faces", "internal_unseen"] {
        for found in run(name, &facts(pf.clone(), Evidence::default())) {
            for e in &found.elements {
                assert!(!keys.contains(e), "{name} names blend {e}");
            }
        }
    }
}

/// `coverage_report` over the four standard views reads the same as it did
/// before it was rebuilt on `faces_visible_from` (captured 2026-12-04 on
/// this fixture) — except face 20, the block's -X side. No standard view
/// faces it; the old, non-watertight raster edge test let it paint pixels
/// along an edge it is seen edge-on across, and it was reported "seen" from
/// one view (with a single-view note). With the watertight edge test (NIST
/// CTC 01 finding f) it is, correctly, unseen.
#[test]
fn coverage_report_is_unchanged() {
    let (m, s) = block_with_bottom_pocket();
    let r = coverage_report(&m, s, &TessellationParams::default()).expect("report");
    let outward = |id: u32| {
        let f = m.faces.get(id).expect("face");
        m.surfaces
            .get(f.surface_id)
            .and_then(|s| {
                s.as_any()
                    .downcast_ref::<geometry_engine::primitives::surface::Plane>()
                    .map(|p| p.normal * f.orientation.sign())
            })
            .expect("a planar face")
    };
    // Face 20 is the block's -X side: no standard view faces it, the top and
    // front views see it edge-on. Face 18 is its front (-Y), which FRONT looks
    // at, and face 19 its back, which FRONT looked at until 2026-12-27.
    assert!(outward(20).x < -0.999, "face 20: {:?}", outward(20));
    assert!(outward(18).y < -0.999, "face 18: {:?}", outward(18));
    assert!(outward(19).y > 0.999, "face 19: {:?}", outward(19));
    assert_eq!(r.total_faces, 11, "{r:?}");
    assert_eq!(r.seen_faces, vec![17, 18, 21], "{r:?}");
    assert_eq!(
        r.unseen_faces,
        vec![12, 13, 14, 15, 16, 19, 20, 22],
        "{r:?}"
    );
    assert!(r.single_view_faces.is_empty(), "{r:?}");
    assert!((r.coverage_fraction - 3.0 / 11.0).abs() < 1e-12, "{r:?}");
    assert_eq!(r.notes.len(), 1, "{:?}", r.notes);
}

/// What has not been said is listed: with the function recorded, the
/// process and the mating faces are missing.
#[test]
fn reading_missing_lists_what_was_not_said() {
    let (m, s) = block_with_bottom_pocket();
    let pf = part_facts(&m, s).expect("part facts");
    let evidence = Evidence {
        decisions: vec![Decision {
            topic: DecisionTopic::Function,
            value: serde_json::json!("a mounting plate"),
            reason: "it carries the motor".to_string(),
            by: Actor::Agent("claude".to_string()),
            at: "2026-12-04T00:00:00Z".to_string(),
        }],
        ..Evidence::default()
    };
    let found = run("reading_missing", &facts(pf.clone(), evidence));
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].values,
        BTreeMap::from([("missing".to_string(), "process, mating faces".to_string())])
    );
    let all = Evidence {
        decisions: [
            DecisionTopic::Function,
            DecisionTopic::Process,
            DecisionTopic::MatingFaces,
        ]
        .into_iter()
        .map(|topic| Decision {
            topic,
            value: serde_json::json!("x"),
            reason: "r".to_string(),
            by: Actor::Agent("claude".to_string()),
            at: "t".to_string(),
        })
        .collect(),
        ..Evidence::default()
    };
    assert!(run("reading_missing", &facts(pf, all)).is_empty());
}

/// A drilled block is not a turned part: a bore is no outer boundary.
#[test]
fn a_drilled_block_is_not_turned() {
    let mut m = BRepModel::new();
    let block = solid(TopologyBuilder::new(&mut m).create_box_3d(60.0, 60.0, 20.0));
    let bore = solid(TopologyBuilder::new(&mut m).create_cylinder_3d(
        Point3::new(0.0, 0.0, -15.0),
        Vector3::Z,
        5.0,
        30.0,
    ));
    let s = boolean_operation(
        &mut m,
        block,
        bore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("drill");
    let pf = part_facts(&m, s).expect("part facts");
    assert_eq!(pf.turned_axis, None);
    assert_eq!(pf.turned_ld, None);
}

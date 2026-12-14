// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Independent measurement of target nodes (part-graph spec §4.4, D3, §11.2
//! rule 5): every value is read from the exact B-Rep -- a cylinder's radius,
//! an axis's distance from a datum plane -- never from the operation that
//! made it; a node is found by where the target places it, and two equally
//! good candidates are never resolved by "the first found".

use std::collections::BTreeMap;

use geometry_engine::gdt::drf::designate_datum;
use geometry_engine::gdt::model::DimensionalTolerance;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::part_graph::measure::{
    measure_node, DatumGeometry, MeasureFrame, NodeMeasurement,
};
use geometry_engine::part_graph::{
    BodyForm, EdgeSelector, FaceRole, FeatureKind, HoleForm, IntentSource, LengthOrAngle, NodeId,
    NodeIntent, PlacementAxis, PlacementDim, Reference, Relation, Size, TargetNode,
};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        o => panic!("{o:?}"),
    }
}

fn cylinder(m: &mut BRepModel, x: f64, y: f64, z: f64, r: f64, h: f64) -> SolidId {
    solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::new(x, y, z), Vector3::Z, r, h)
            .unwrap(),
    )
}

fn cut(m: &mut BRepModel, a: SolidId, b: SolidId) -> SolidId {
    boolean_operation(m, a, b, BooleanOp::Difference, BooleanOptions::default()).unwrap()
}

/// 60 x 40 x 10, centred: its corner (the datums' origin) is (-30, -20).
fn plate(m: &mut BRepModel) -> SolidId {
    solid(
        TopologyBuilder::new(m)
            .create_box_3d(60.0, 40.0, 10.0)
            .unwrap(),
    )
}

/// A through hole of `diameter` at (x, y) measured from the plate's corner.
fn drill(m: &mut BRepModel, s: SolidId, x: f64, y: f64, diameter: f64) -> SolidId {
    let tool = cylinder(m, x - 30.0, y - 20.0, -10.0, diameter / 2.0, 20.0);
    cut(m, s, tool)
}

fn mm(nominal: f64, tol: f64) -> Size {
    Size {
        tol: DimensionalTolerance::symmetric(nominal, tol),
        unit: LengthOrAngle::Millimetre,
    }
}

fn node(id: &str, kind: FeatureKind) -> TargetNode {
    TargetNode {
        id: NodeId::from(id),
        name: format!("node {id}"),
        kind,
        parameters: BTreeMap::new(),
        placement: Vec::new(),
        relations: Vec::new(),
        requirements: Vec::new(),
        intent: NodeIntent {
            text: "as drawn".to_string(),
            source: IntentSource::DesignRationale,
        },
    }
}

/// Hole T2: Ø`diameter` ±0.05, X 15 ±0.1 from A, Y 20 ±0.1 from B, on T1's top.
fn hole_target(diameter: f64, through: bool) -> TargetNode {
    let mut n = node(
        "T2",
        FeatureKind::Hole {
            form: HoleForm::Simple,
            through,
        },
    );
    n.parameters
        .insert("diameter".to_string(), mm(diameter, 0.05));
    n.placement = vec![
        PlacementDim {
            reference: Reference::Datum("A".to_string()),
            axis: PlacementAxis::X,
            value: mm(15.0, 0.1),
        },
        PlacementDim {
            reference: Reference::Datum("B".to_string()),
            axis: PlacementAxis::Y,
            value: mm(20.0, 0.1),
        },
    ];
    n.relations = vec![Relation::OnFace {
        node: NodeId::from("T1"),
        role: FaceRole::Top,
    }];
    n
}

/// Datum A: the plane x = -30 (the plate's left side); B: y = -20 (its front).
fn corner_frame() -> MeasureFrame {
    let mut datums = BTreeMap::new();
    datums.insert(
        "A".to_string(),
        DatumGeometry::Plane {
            point: [-30.0, 0.0, 0.0],
            normal: [-1.0, 0.0, 0.0],
        },
    );
    datums.insert(
        "B".to_string(),
        DatumGeometry::Plane {
            point: [0.0, -20.0, 0.0],
            normal: [0.0, -1.0, 0.0],
        },
    );
    MeasureFrame { datums }
}

fn found(m: NodeMeasurement) -> Vec<geometry_engine::part_graph::CheckResult> {
    match m {
        NodeMeasurement::Found { checks } => checks,
        other => panic!("expected Found, got {other:?}"),
    }
}

/// The planar face of `s` whose outward normal is `n` at the extreme of the
/// solid in that direction.
fn side_face(m: &BRepModel, s: SolidId, n: [f64; 3]) -> u32 {
    let sol = m.solids.get(s).unwrap();
    let shell = m.shells.get(sol.outer_shell).unwrap();
    for &f in &shell.faces {
        let face = m.faces.get(f).unwrap();
        let surf = m.surfaces.get(face.surface_id).unwrap();
        if let Some(p) = surf
            .as_any()
            .downcast_ref::<geometry_engine::primitives::surface::Plane>()
        {
            let k = face.orientation.sign();
            let nn = [p.normal.x * k, p.normal.y * k, p.normal.z * k];
            if (nn[0] - n[0]).abs() < 1e-9
                && (nn[1] - n[1]).abs() < 1e-9
                && (nn[2] - n[2]).abs() < 1e-9
            {
                return f;
            }
        }
    }
    panic!("no face with outward normal {n:?}")
}

#[test]
fn a_drilled_plate_verifies_its_hole() {
    let mut m = BRepModel::new();
    let p = plate(&mut m);
    let s = drill(&mut m, p, 15.0, 20.0, 8.0);
    // The datums designated on the part itself (the GD&T frame), read back
    // as geometry by the production path.
    let left = side_face(&m, s, [-1.0, 0.0, 0.0]);
    let front = side_face(&m, s, [0.0, -1.0, 0.0]);
    designate_datum(&mut m, s, "A", left).unwrap();
    designate_datum(&mut m, s, "B", front).unwrap();
    let (frame, missing) = MeasureFrame::of_solid(&m, s, ["A", "B", "C"].iter().copied());
    assert_eq!(missing, vec!["C".to_string()], "C is not designated");
    assert_eq!(frame.datums.len(), 2);

    let checks = found(measure_node(&m, s, &hole_target(8.0, true), &frame));
    assert!(checks.iter().all(|c| c.within), "{checks:?}");
    let dia = checks.iter().find(|c| c.check == "diameter").unwrap();
    assert!((dia.measured.unwrap() - 8.0).abs() < 1e-9, "{dia:?}");
    for (check, nominal) in [("position X from A", 15.0), ("position Y from B", 20.0)] {
        let c = checks
            .iter()
            .find(|c| c.check == check)
            .unwrap_or_else(|| panic!("{check} in {checks:?}"));
        assert!((c.measured.unwrap() - nominal).abs() < 1e-9, "{c:?}");
    }
    assert!(checks.iter().any(|c| c.check == "through" && c.within));
}

#[test]
fn an_oversize_hole_deviates_on_diameter() {
    let mut m = BRepModel::new();
    let p = plate(&mut m);
    let s = drill(&mut m, p, 15.0, 20.0, 8.2);
    let checks = found(measure_node(
        &m,
        s,
        &hole_target(8.0, true),
        &corner_frame(),
    ));
    let dia = checks.iter().find(|c| c.check == "diameter").unwrap();
    assert!(!dia.within, "{dia:?}");
    assert!((dia.measured.unwrap() - 8.2).abs() < 1e-9, "{dia:?}");
    assert_eq!(dia.nominal, 8.0);
}

#[test]
fn a_missing_hole_is_not_found() {
    let mut m = BRepModel::new();
    let p = plate(&mut m);
    // A hole elsewhere is not the target's hole.
    let s = drill(&mut m, p, 45.0, 20.0, 8.0);
    assert!(matches!(
        measure_node(&m, s, &hole_target(8.0, true), &corner_frame()),
        NodeMeasurement::NotFound
    ));
}

/// Two Ø8 holes 0.05 apart would overlap into one cut, so the two equal
/// candidates are two coaxial blind holes, one drilled from the top and one
/// from the bottom: both sit exactly where the target places its hole.
#[test]
fn two_equal_candidates_are_unconfirmed() {
    let mut m = BRepModel::new();
    let p = plate(&mut m);
    let top = cylinder(&mut m, -15.0, 0.0, 2.0, 4.0, 10.0);
    let s = cut(&mut m, p, top);
    let bottom = cylinder(&mut m, -15.0, 0.0, -10.0, 4.0, 8.0);
    let s = cut(&mut m, s, bottom);
    let mut target = hole_target(8.0, false);
    target.parameters.insert("depth".to_string(), mm(3.0, 0.1));
    match measure_node(&m, s, &target, &corner_frame()) {
        NodeMeasurement::Ambiguous { reason: why } => assert!(why.contains('2'), "{why}"),
        other => panic!("two equal candidates must be Ambiguous, got {other:?}"),
    }
}

/// The straight edges of `s` running along Z at |x| = hx, |y| = hy.
fn vertical_edges(m: &BRepModel, s: SolidId, hx: f64, hy: f64) -> Vec<EdgeId> {
    let mut out = Vec::new();
    let sol = m.solids.get(s).unwrap();
    let shell = m.shells.get(sol.outer_shell).unwrap();
    for &f in &shell.faces {
        for l in m.faces.get(f).unwrap().all_loops() {
            for &e in &m.loops.get(l).unwrap().edges {
                let ed = m.edges.get(e).unwrap();
                let a = m.vertices.get_position(ed.start_vertex).unwrap();
                let b = m.vertices.get_position(ed.end_vertex).unwrap();
                let corner =
                    |p: [f64; 3]| (p[0].abs() - hx).abs() < 1e-9 && (p[1].abs() - hy).abs() < 1e-9;
                if corner(a)
                    && corner(b)
                    && (a[0] - b[0]).abs() < 1e-9
                    && (a[1] - b[1]).abs() < 1e-9
                    && !out.contains(&e)
                {
                    out.push(e);
                }
            }
        }
    }
    out
}

#[test]
fn a_fillet_measures_its_radius() {
    let mut m = BRepModel::new();
    let s = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 30.0, 20.0)
            .unwrap(),
    );
    let edge = vertical_edges(&m, s, 20.0, 15.0)[0];
    fillet_edges(
        &mut m,
        s,
        vec![edge],
        FilletOptions {
            fillet_type: FilletType::Constant(3.0),
            radius: 3.0,
            ..Default::default()
        },
    )
    .unwrap();
    let mut target = node("T4", FeatureKind::Fillet);
    target.parameters.insert("radius".to_string(), mm(3.0, 0.1));
    target.relations = vec![Relation::Edges {
        of: NodeId::from("T1"),
        selector: EdgeSelector::ParallelTo(PlacementAxis::Z),
    }];
    let checks = found(measure_node(&m, s, &target, &corner_frame()));
    let r = checks.iter().find(|c| c.check == "radius").unwrap();
    assert!(r.within, "{r:?}");
    assert!((r.measured.unwrap() - 3.0).abs() < 1e-9, "{r:?}");
    // An R4 target on the same part deviates.
    target.parameters.insert("radius".to_string(), mm(4.0, 0.1));
    let checks = found(measure_node(&m, s, &target, &corner_frame()));
    assert!(!checks.iter().find(|c| c.check == "radius").unwrap().within);
}

#[test]
fn a_boss_measures_diameter_and_height() {
    let mut m = BRepModel::new();
    let p = plate(&mut m);
    // Ø10 x 6 on the top face (z = 5), at (15, 20) from the corner.
    let boss = cylinder(&mut m, -15.0, 0.0, 5.0, 5.0, 6.0);
    let s =
        boolean_operation(&mut m, p, boss, BooleanOp::Union, BooleanOptions::default()).unwrap();
    let mut target = hole_target(10.0, true);
    target.id = NodeId::from("T3");
    target.kind = FeatureKind::Boss;
    target.parameters.insert("height".to_string(), mm(6.0, 0.1));
    let checks = found(measure_node(&m, s, &target, &corner_frame()));
    assert!(checks.iter().all(|c| c.within), "{checks:?}");
    let d = checks.iter().find(|c| c.check == "diameter").unwrap();
    assert!((d.measured.unwrap() - 10.0).abs() < 1e-9, "{d:?}");
    let h = checks.iter().find(|c| c.check == "height").unwrap();
    assert!((h.measured.unwrap() - 6.0).abs() < 1e-9, "{h:?}");
}

#[test]
fn a_body_measures_its_extents() {
    let mut m = BRepModel::new();
    let s = plate(&mut m);
    let mut target = node(
        "T1",
        FeatureKind::Body {
            form: BodyForm::Prismatic,
        },
    );
    for (p, v) in [("length", 60.0), ("width", 40.0), ("height", 10.0)] {
        target.parameters.insert(p.to_string(), mm(v, 0.1));
    }
    let checks = found(measure_node(&m, s, &target, &corner_frame()));
    assert_eq!(checks.len(), 3, "{checks:?}");
    assert!(checks.iter().all(|c| c.within), "{checks:?}");
}

#[test]
fn a_pocket_node_is_not_measurable_yet() {
    let mut m = BRepModel::new();
    let s = plate(&mut m);
    match measure_node(&m, s, &node("T6", FeatureKind::Pocket), &corner_frame()) {
        NodeMeasurement::NotMeasurable { reason: why } => assert!(why.contains("pocket"), "{why}"),
        other => panic!("{other:?}"),
    }
}

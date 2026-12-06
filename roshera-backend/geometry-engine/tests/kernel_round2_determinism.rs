// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! K5 (CADGenBench 101, 2026-12-04): the same 49-op program was refused
//! twice ("12 tangential pairs") and then returned an UNSOUND solid. A kernel
//! op must give the same answer for the same recipe, every time.

use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::extrude::{extrude_polygon, ExtrudeOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

fn cylinder(m: &mut BRepModel, r: f64, h: f64, base: [f64; 3]) -> SolidId {
    match TopologyBuilder::new(m)
        .create_cylinder_3d(Point3::new(base[0], base[1], base[2]), Vector3::Z, r, h)
        .expect("cylinder")
    {
        GeometryId::Solid(s) => s,
        other => panic!("cylinder built {other:?}"),
    }
}

fn prism(m: &mut BRepModel, pts: &[[f64; 2]], z0: f64, h: f64) -> SolidId {
    let profile: Vec<Point3> = pts.iter().map(|p| Point3::new(p[0], p[1], z0)).collect();
    extrude_polygon(
        m,
        &profile,
        ExtrudeOptions {
            direction: Vector3::Z,
            distance: h,
            ..ExtrudeOptions::default()
        },
        Tolerance::default(),
    )
    .expect("prism")
}

const CAVITY: [[f64; 2]; 18] = [
    [84.145, -41.9],
    [85.874, -38.234],
    [90.358, -25.91],
    [93.085, -13.082],
    [94.0, 0.0],
    [93.085, 13.082],
    [90.358, 25.91],
    [85.874, 38.234],
    [84.145, 41.9],
    [-84.145, 41.9],
    [-85.874, 38.234],
    [-90.358, 25.91],
    [-93.085, 13.082],
    [-94.0, 0.0],
    [-93.085, -13.082],
    [-90.358, -25.91],
    [-85.874, -38.234],
    [-84.145, -41.9],
];

/// The K5 cavity tool: the faceted cavity prism minus the four boss
/// clearances and the two hub cylinders (ops 19-33 of program #24).
fn cavity_tool(m: &mut BRepModel) -> Result<SolidId, String> {
    let mut tool = prism(m, &CAVITY, -1.0, 25.0);
    for (x, y) in [(57.0, 54.0), (-57.0, 54.0), (57.0, -54.0), (-57.0, -54.0)] {
        let c = cylinder(m, 18.0, 30.0, [x, y, -2.0]);
        tool = boolean_operation(m, tool, c, BooleanOp::Difference, BooleanOptions::default())
            .map_err(|e| format!("boss clearance at ({x},{y}): {e}"))?;
    }
    for (r, x) in [(25.0, 40.0), (19.0, -20.0)] {
        let c = cylinder(m, r, 25.0, [x, 0.0, 5.0]);
        tool = boolean_operation(m, tool, c, BooleanOp::Difference, BooleanOptions::default())
            .map_err(|e| format!("hub r{r}: {e}"))?;
    }
    Ok(tool)
}

/// One run's outcome, reduced to what must not vary between runs.
fn outcome(m: &mut BRepModel, r: Result<SolidId, String>) -> String {
    match r {
        Ok(s) => {
            let cert = m.certify_solid(s);
            let v = m.calculate_solid_volume(s).unwrap_or(f64::NAN);
            format!(
                "ok sound={} open={} nm={} vol={:.3}",
                cert.is_sound(),
                cert.boundary_edges,
                cert.nonmanifold_edges,
                v
            )
        }
        Err(e) => format!("err {e}"),
    }
}

/// K5 cut down: the cavity tool alone, built repeatedly in fresh models,
/// must come out the same every time.
#[test]
fn k5_the_cavity_tool_is_built_the_same_way_every_time() {
    let mut seen: Vec<String> = Vec::new();
    for _ in 0..6 {
        let mut m = BRepModel::new();
        let r = cavity_tool(&mut m);
        seen.push(outcome(&mut m, r));
    }
    for s in &seen {
        assert_eq!(s, &seen[0], "non-deterministic outcome: {seen:#?}");
    }
}
const BASE: [[f64; 2]; 26] = [
    [84.1665, -54.0],
    [86.603, -50.0],
    [91.355, -40.674],
    [95.106, -30.902],
    [97.815, -20.791],
    [99.452, -10.453],
    [100.0, 0.0],
    [99.452, 10.453],
    [97.815, 20.791],
    [95.106, 30.902],
    [91.355, 40.674],
    [86.603, 50.0],
    [84.1665, 54.0],
    [-84.1665, 54.0],
    [-86.603, 50.0],
    [-91.355, 40.674],
    [-95.106, 30.902],
    [-97.815, 20.791],
    [-99.452, 10.453],
    [-100.0, 0.0],
    [-99.452, -10.453],
    [-97.815, -20.791],
    [-95.106, -30.902],
    [-91.355, -40.674],
    [-86.603, -50.0],
    [-84.1665, -54.0],
];

const LEDGE: [[f64; 2]; 22] = [
    [80.821, -48.0],
    [85.874, -38.234],
    [89.4, -29.048],
    [91.946, -19.544],
    [93.485, -9.826],
    [94.0, 0.0],
    [93.485, 9.826],
    [91.946, 19.544],
    [89.4, 29.048],
    [85.874, 38.234],
    [80.821, 48.0],
    [-80.821, 48.0],
    [-85.874, 38.234],
    [-89.4, 29.048],
    [-91.946, 19.544],
    [-93.485, 9.826],
    [-94.0, 0.0],
    [-93.485, -9.826],
    [-91.946, -19.544],
    [-89.4, -29.048],
    [-85.874, -38.234],
    [-80.821, -48.0],
];

const PLATFORM: [[f64; 2]; 62] = [
    [-3.756, 25.222],
    [-5.0, 25.981],
    [-9.739, 28.191],
    [-14.79, 29.544],
    [-20.0, 30.0],
    [-25.21, 29.544],
    [-30.261, 28.191],
    [-35.0, 25.981],
    [-39.284, 22.981],
    [-42.981, 19.284],
    [-45.981, 15.0],
    [-48.191, 10.261],
    [-49.544, 5.21],
    [-50.0, 0.0],
    [-49.544, -5.21],
    [-48.191, -10.261],
    [-45.981, -15.0],
    [-42.981, -19.284],
    [-39.284, -22.981],
    [-35.0, -25.981],
    [-30.261, -28.191],
    [-25.21, -29.544],
    [-20.0, -30.0],
    [-14.79, -29.544],
    [-9.739, -28.191],
    [-5.0, -25.981],
    [-3.756, -25.222],
    [-0.421, -23.848],
    [3.05, -23.726],
    [6.353, -24.8],
    [9.176, -27.035],
    [13.646, -31.408],
    [19.5, -35.507],
    [25.977, -38.527],
    [32.88, -40.377],
    [40.0, -41.0],
    [47.12, -40.377],
    [54.023, -38.527],
    [60.5, -35.507],
    [66.354, -31.408],
    [71.408, -26.354],
    [75.507, -20.5],
    [78.527, -14.023],
    [80.377, -7.12],
    [81.0, 0.0],
    [80.377, 7.12],
    [78.527, 14.023],
    [75.507, 20.5],
    [71.408, 26.354],
    [66.354, 31.408],
    [60.5, 35.507],
    [54.023, 38.527],
    [47.12, 40.377],
    [40.0, 41.0],
    [32.88, 40.377],
    [25.977, 38.527],
    [19.5, 35.507],
    [13.646, 31.408],
    [9.176, 27.035],
    [6.353, 24.8],
    [3.05, 23.726],
    [-0.421, 23.848],
];

/// The K5 body: base, ledge, four flush bosses and the figure-8 platform
/// (ops 0-18 of program #24).
fn body(m: &mut BRepModel) -> Result<SolidId, String> {
    let mut b = prism(m, &BASE, 0.0, 30.0);
    let ledge = prism(m, &LEDGE, 28.0, 7.0);
    b = boolean_operation(m, b, ledge, BooleanOp::Union, BooleanOptions::default())
        .map_err(|e| format!("ledge: {e}"))?;
    for (x, y) in [(57.0, 54.0), (-57.0, 54.0), (57.0, -54.0), (-57.0, -54.0)] {
        let boss = cylinder(m, 12.0, 35.0, [x, y, 0.0]);
        b = boolean_operation(m, b, boss, BooleanOp::Union, BooleanOptions::default())
            .map_err(|e| format!("boss at ({x},{y}): {e}"))?;
    }
    let platform = prism(m, &PLATFORM, 33.0, 12.0);
    boolean_operation(m, b, platform, BooleanOp::Union, BooleanOptions::default())
        .map_err(|e| format!("platform: {e}"))
}

/// K5 as the agent ran it: the body minus the cavity tool (op 34).
#[test]
fn k5_the_body_minus_the_cavity_gives_the_same_answer_every_time() {
    let mut seen: Vec<String> = Vec::new();
    for _ in 0..4 {
        let mut m = BRepModel::new();
        let r = body(&mut m).and_then(|b| {
            let tool = cavity_tool(&mut m)?;
            boolean_operation(
                &mut m,
                b,
                tool,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .map_err(|e| format!("cavity: {e}"))
        });
        seen.push(outcome(&mut m, r));
    }
    eprintln!("K5 outcomes: {seen:#?}");
    for s in &seen {
        assert_eq!(s, &seen[0], "non-deterministic outcome: {seen:#?}");
    }
}

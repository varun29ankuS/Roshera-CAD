// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Spheroids, paraboloids, hyperboloids, lemons and apples, whole and cut,
//! written to STEP and to the native format and read back: the same volume
//! and area, sound, the same points inside, and fit to be cut again. STEP
//! carries no interior point for a face, so which part of its closed surface
//! a face is must come from its loops and its neighbours.

use export_engine::formats::ros::{
    export_brep_to_ros, import_ros, RosExportOptions, RosExportPayload,
};
use export_engine::ExportEngine;
use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::extrude::{ProfileLoop, ProfileRegion};
use geometry_engine::operations::revolve::revolve_profile_regions_strict;
use geometry_engine::operations::{transform_solid, BooleanOp, BooleanOptions, TransformOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::point::{classify_points, PointClass};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use std::f64::consts::{FRAC_1_SQRT_2, TAU};
use tempfile::TempDir;

fn conic(a: [f64; 2], apex: [f64; 2], b: [f64; 2], w: f64) -> ProfileEdge {
    ProfileEdge::Nurbs {
        degree: 2,
        control_points: vec![a, apex, b],
        weights: Some(vec![1.0, w, 1.0]),
        knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    }
}

fn line(start: [f64; 2], end: [f64; 2]) -> ProfileEdge {
    ProfileEdge::Line { start, end }
}

/// The solids, each with whether a point (in its own frame) is in it.
#[derive(Clone, Copy, Debug)]
enum Turned {
    Spheroid,
    Cup,
    Waist,
    Lemon,
    Apple,
}

impl Turned {
    fn profile(self) -> Vec<ProfileEdge> {
        let w = FRAC_1_SQRT_2;
        match self {
            Turned::Spheroid => vec![
                conic([0.0, -3.0], [6.0, -3.0], [6.0, 0.0], w),
                conic([6.0, 0.0], [6.0, 3.0], [0.0, 3.0], w),
                line([0.0, 3.0], [0.0, -3.0]),
            ],
            Turned::Cup => vec![
                conic([0.0, 0.0], [4.0, 0.0], [8.0, 8.0], 1.0),
                line([8.0, 8.0], [0.0, 8.0]),
                line([0.0, 8.0], [0.0, 0.0]),
            ],
            Turned::Waist => {
                let r = 2.0 * (1.0_f64 + 16.0 / 9.0).sqrt();
                vec![
                    line([0.0, -4.0], [r, -4.0]),
                    conic([r, -4.0], [4.0 / r, 0.0], [r, 4.0], r / 2.0),
                    line([r, 4.0], [0.0, 4.0]),
                    line([0.0, 4.0], [0.0, -4.0]),
                ]
            }
            Turned::Lemon | Turned::Apple => {
                let side = if matches!(self, Turned::Lemon) {
                    -1.0
                } else {
                    1.0
                };
                let tip = 4.0_f64.atan2(-3.0 * side);
                vec![
                    ProfileEdge::Arc {
                        center: [3.0 * side, 0.0],
                        radius: 5.0,
                        start_angle: -tip,
                        end_angle: tip,
                        ccw: true,
                    },
                    line([0.0, 4.0], [0.0, -4.0]),
                ]
            }
        }
    }

    /// Below zero inside.
    fn beyond(self, p: Point3) -> f64 {
        let rho = p.x.hypot(p.y);
        let z = p.z;
        match self {
            Turned::Spheroid => (rho / 6.0).hypot(z / 3.0) - 1.0,
            Turned::Cup => (rho * rho / 8.0 - z).max(z - 8.0),
            Turned::Waist => (rho - 2.0 * (z / 3.0).hypot(1.0)).max(z.abs() - 4.0),
            Turned::Lemon => (rho + 3.0).hypot(z) - 5.0,
            Turned::Apple => (rho - 3.0).hypot(z) - 5.0,
        }
    }

    fn made(self, m: &mut BRepModel) -> u32 {
        let region = ProfileRegion {
            outer: ProfileLoop::Edges(self.profile()),
            holes: Vec::new(),
        };
        revolve_profile_regions_strict(
            m,
            Point3::ORIGIN,
            Vector3::X,
            Vector3::Z,
            &[region],
            [0.0, 0.0],
            [0.0, 1.0],
            TAU,
            32,
            Tolerance::from_distance(1e-7),
        )
        .expect("revolved")
    }
}

/// The half space `n·p > at`, as a block far larger than the solids.
fn beside(m: &mut BRepModel, n: Vector3, at: f64) -> u32 {
    let GeometryId::Solid(b) = TopologyBuilder::new(m)
        .create_box_3d(60.0, 60.0, 60.0)
        .expect("block")
    else {
        panic!("a solid");
    };
    let turn = Vector3::Z.cross(&n);
    let turn = match turn.normalize() {
        Ok(k) if turn.magnitude() > 1e-12 => {
            Matrix4::from_axis_angle(&k, turn.magnitude().atan2(n.z)).expect("turn")
        }
        _ => Matrix4::IDENTITY,
    };
    let pose = Matrix4::from_translation(&(n * (at + 30.0))) * turn;
    transform_solid(m, b, pose, TransformOptions::default()).expect("placed");
    b
}

fn whole(m: &mut BRepModel, name: &str) -> (f64, f64) {
    let ids: Vec<u32> = m.solids.iter().map(|(id, _)| id).collect();
    let [id] = ids[..] else {
        panic!("one solid, not {ids:?}");
    };
    let c = m.certify_solid(id);
    assert!(
        c.brep_valid && c.watertight && c.manifold && c.oriented && c.shells_outward,
        "{name} is not sound: {c:?}"
    );
    let p = m.mass_properties_for(id).expect("mass");
    (p.volume, p.surface_area)
}

/// Points spread through a box about the solids that `holds` is sure of.
fn astray(m: &BRepModel, holds: &dyn Fn(Point3) -> f64) -> usize {
    let mut points = Vec::new();
    let mut seed = 0.5_f64;
    for _ in 0..1500 {
        let mut next = || {
            seed = (seed + 0.754_877_666_246_692_7).fract();
            seed
        };
        let r = |x: f64| 20.0 * x - 10.0;
        points.push(Point3::new(
            r(next()),
            r((next() * 7.0).fract()),
            r((next() * 13.0).fract()),
        ));
    }
    points.retain(|&p| holds(p).abs() > 1e-3);
    assert!(points.len() > 1000);
    let id = m.solids.iter().next().expect("solid").0;
    let found = classify_points(m, id, &points, 1e-6);
    points
        .iter()
        .zip(found)
        .filter(|(&p, c)| matches!(c, PointClass::Inside) != (holds(p) < 0.0))
        .count()
}

/// What is made of a turned solid.
#[derive(Clone, Copy, Debug)]
enum Made {
    Whole,
    /// Less the half space past a plane.
    Cut(Vector3, f64),
    /// The half space past a plane less the solid: a pocket, whose wall looks
    /// the other way.
    Pocket(Vector3, f64),
}

async fn there_and_back(solid: Turned, made: Made) {
    let name = format!("{solid:?} {made:?}");
    let mut m = BRepModel::new();
    let mut id = solid.made(&mut m);
    if let Made::Cut(n, at) | Made::Pocket(n, at) = made {
        let b = beside(&mut m, n, at);
        let (from, less) = match made {
            Made::Pocket(..) => (b, id),
            _ => (id, b),
        };
        id = boolean_general::boolean(
            &mut m,
            from,
            less,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    }
    let holds = move |p: Point3| {
        let own = solid.beyond(p);
        match made {
            Made::Whole => own,
            Made::Cut(n, at) => own.max(p.dot(&n) - at),
            Made::Pocket(n, at) => (-own).max(at - p.dot(&n)),
        }
    };
    let had = whole(&mut m, &name);
    assert_eq!(astray(&m, &holds), 0, "{name}: points astray before");

    let dir = TempDir::new().expect("tmp");
    let engine = ExportEngine::with_output_directory(dir.path().to_string_lossy().to_string());
    let file = engine
        .export_step_solids(&m, &[id], "turned")
        .await
        .expect("STEP written");
    let text = std::fs::read_to_string(dir.path().join(file)).expect("STEP file");
    let path = dir.path().join("turned.ros");
    export_brep_to_ros(
        RosExportPayload {
            model: &m,
            history: None,
            aipr: None,
        },
        &path,
        RosExportOptions::default(),
    )
    .await
    .expect("native file written");
    let native = import_ros(&path, None)
        .await
        .expect("native file read")
        .snapshot
        .expect("geometry");
    let read = |form: &str| match form {
        "STEP" => {
            ExportEngine::new()
                .import_step_content(&text, "turned")
                .unwrap_or_else(|e| panic!("{name}: STEP read: {e:?}"))
                .0
        }
        _ => native
            .to_model(export_engine::formats::Reading::NOW)
            .expect("whole"),
    };

    for form in ["STEP", "native"] {
        let mut back = read(form);
        let got = whole(&mut back, &format!("{name} {form}"));
        for (got, had, what) in [(got.0, had.0, "volume"), (got.1, had.1, "area")] {
            assert!(
                (got - had).abs() <= 1e-9 * had,
                "{name} {form}: {what} {got}, was {had}"
            );
        }
        assert_eq!(astray(&back, &holds), 0, "{name} {form}: points astray");
        // Cut again, square to the way it was cut and off its middle: the
        // two parts make up the whole. A plane beside a spindle's axis meets
        // it in a quartic, which has no closed form: that one is cut square
        // to its axis.
        let (across, at) = match (solid, made) {
            (Turned::Lemon | Turned::Apple, Made::Pocket(_, at)) => (Vector3::Z, at + 1.0),
            (Turned::Lemon | Turned::Apple, _) => (Vector3::Z, 0.75),
            _ => (Vector3::Y, 0.75),
        };
        let mut parts = 0.0;
        for op in [BooleanOp::Difference, BooleanOp::Intersection] {
            let mut m = read(form);
            let id = m.solids.iter().next().expect("solid").0;
            let b = beside(&mut m, across, at);
            let part = boolean_general::boolean(&mut m, id, b, op, BooleanOptions::default())
                .unwrap_or_else(|e| panic!("{name} {form}: cut again: {e}"));
            parts += m.mass_properties_for(part).expect("mass").volume;
        }
        assert!(
            (parts - had.0).abs() <= 1e-9 * had.0,
            "{name} {form}: its parts make {parts}, not {}",
            had.0
        );
    }
}

#[tokio::test]
async fn spheroids_come_back() {
    there_and_back(Turned::Spheroid, Made::Whole).await;
    // Square to the axis off and on the equator, through the axis, beside
    // it, and slanting.
    there_and_back(Turned::Spheroid, Made::Cut(Vector3::Z, 1.5)).await;
    there_and_back(Turned::Spheroid, Made::Cut(Vector3::Z, 0.0)).await;
    there_and_back(Turned::Spheroid, Made::Cut(Vector3::X, 0.0)).await;
    there_and_back(Turned::Spheroid, Made::Cut(Vector3::X, -2.0)).await;
    there_and_back(
        Turned::Spheroid,
        Made::Cut(Vector3::new(0.6, 0.0, 0.8), 1.0),
    )
    .await;
}

#[tokio::test]
async fn paraboloids_and_hyperboloids_come_back() {
    there_and_back(Turned::Cup, Made::Whole).await;
    there_and_back(Turned::Cup, Made::Cut(Vector3::Z, 3.0)).await;
    there_and_back(Turned::Cup, Made::Cut(Vector3::X, 0.0)).await;
    there_and_back(Turned::Waist, Made::Whole).await;
    there_and_back(Turned::Waist, Made::Cut(Vector3::Z, 1.0)).await;
    there_and_back(Turned::Waist, Made::Cut(Vector3::X, 0.0)).await;
}

#[tokio::test]
async fn lemons_and_apples_come_back() {
    there_and_back(Turned::Lemon, Made::Whole).await;
    there_and_back(Turned::Lemon, Made::Cut(Vector3::Z, 2.0)).await;
    there_and_back(Turned::Apple, Made::Whole).await;
}

#[tokio::test]
async fn pockets_come_back() {
    there_and_back(Turned::Spheroid, Made::Pocket(Vector3::Z, 1.0)).await;
    there_and_back(Turned::Spheroid, Made::Pocket(Vector3::X, -2.0)).await;
    there_and_back(Turned::Cup, Made::Pocket(Vector3::Z, 3.0)).await;
    // One tip in the block, the wall going on past its widest.
    there_and_back(Turned::Lemon, Made::Pocket(Vector3::Z, 2.0)).await;
    there_and_back(Turned::Lemon, Made::Pocket(Vector3::Z, -2.0)).await;
    there_and_back(Turned::Apple, Made::Pocket(Vector3::Z, 2.0)).await;
}

// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Round solids metres across, as the brep-conformance suite's
//! `scale/microns-to-metres-*` families build them, are made, placed,
//! certified and measured in bounded time.
//!
//! Four of those cases timed out (30 s, release) while making their
//! operands. The cylinder of radius 37 m and height 300 m stalled inside
//! `transform_solid`'s validation of the placed solid: the planar-face
//! self-overlap check follows each curved boundary edge until every chord
//! lies within an ABSOLUTE 1e-5 mm of the curve, which on a 37 m circle is
//! 16 x 2^14 = 262144 samples, and then tests every pair of the outline's
//! segments for a crossing: 3.4e10 pair tests per call, run on every
//! validation of every cap.
//!
//! Each operand is built in a worker thread and must be done within the
//! budget; a stall fails the test rather than hanging it.

use std::f64::consts::PI;
use std::sync::mpsc;
use std::time::Duration;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

/// Far above what a debug build needs for a solid of three faces, far below
/// the stall.
const BUDGET: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug)]
enum Round {
    Cylinder(f64, f64),
    Cone(f64, f64, f64),
}

impl Round {
    fn volume(self) -> f64 {
        match self {
            Round::Cylinder(r, h) => PI * r * r * h,
            Round::Cone(a, b, h) => PI * h * (a * a + a * b + b * b) / 3.0,
        }
    }
}

/// Build, place (the suite's frame), certify and measure; the outcome as
/// text, `Ok` with the measured volume's relative error.
fn run(round: Round, z: Vector3) -> Result<(f64, String), String> {
    let mut m = BRepModel::new();
    let g = {
        let mut b = TopologyBuilder::new(&mut m);
        match round {
            Round::Cylinder(r, h) => b.create_cylinder_3d(Point3::ORIGIN, Vector3::Z, r, h),
            Round::Cone(a, c, h) => b.create_cone_3d(Point3::ORIGIN, Vector3::Z, a, c, h),
        }
        .map_err(|e| format!("build: {e:?}"))?
    };
    let GeometryId::Solid(id) = g else {
        return Err(format!("built {g:?}"));
    };
    let z = z.normalize().unwrap();
    let x = z.perpendicular().normalize().unwrap();
    let y = z.cross(&x);
    let frame = Matrix4::from_cols(x, y, z, Vector3::new(1250.0, -730.0, 410.0));
    transform_solid(&mut m, id, frame, TransformOptions::default())
        .map_err(|e| format!("place: {e:?}"))?;
    let c = m.certify_solid(id);
    let checks = format!(
        "brep_valid {} watertight {} manifold {} oriented {} outward {} self_intersection_free {} \
         topology {:?}",
        c.brep_valid,
        c.watertight,
        c.manifold,
        c.oriented,
        c.shells_outward,
        c.self_intersection_free,
        c.topology.consistent
    );
    let r = m
        .mass_properties_for(id)
        .ok_or_else(|| format!("not measured; {checks}"))?;
    Ok(((r.volume - round.volume()).abs() / round.volume(), checks))
}

fn within_budget(name: &str, round: Round, z: Vector3) {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(run(round, z));
    });
    match rx.recv_timeout(BUDGET) {
        Ok(Ok((dv, checks))) => {
            assert!(
                checks
                    == "brep_valid true watertight true manifold true oriented true outward true \
                        self_intersection_free true topology Consistent",
                "{name}: {checks}"
            );
            assert!(
                dv < 1e-9,
                "{name}: volume off by {dv:.3e} of the closed form"
            );
        }
        Ok(Err(e)) => panic!("{name}: {e}"),
        Err(_) => panic!("{name}: not made, placed, certified and measured in {BUDGET:?}"),
    }
}

/// scale/microns-to-metres-crossing-cylinders scaled-60556b6bf167bf5e, a.
#[test]
fn a_cylinder_37_metres_across_is_made_in_bounded_time() {
    within_budget(
        "cylinder r=37253 h=300000",
        Round::Cylinder(37253.323420088316, 300000.0),
        Vector3::Z,
    );
}

/// scale/microns-to-metres-crossing-cylinders scaled-60556b6bf167bf5e, b:
/// turned.
#[test]
fn a_turned_cylinder_57_metres_across_is_made_in_bounded_time() {
    within_budget(
        "cylinder r=57208 h=300000 turned",
        Round::Cylinder(57207.837125356986, 300000.0),
        Vector3::new(
            -0.03145740713429918,
            -0.4359894267394246,
            0.8994018297222965,
        ),
    );
}

/// scale/microns-to-metres-cone-and-cylinder scaled-aa5a0d8ed87030ad, a.
#[test]
fn a_cone_70_metres_across_is_made_in_bounded_time() {
    within_budget(
        "cone 70000/20000 h=60000",
        Round::Cone(70000.0, 20000.0, 60000.0),
        Vector3::Z,
    );
}

/// scale/microns-to-metres-cone-and-cylinder scaled-aa5a0d8ed87030ad, b: a
/// cylinder 50 m in radius and 70 m tall, which the suite found
/// self-intersecting once it could be made at all.
#[test]
fn a_cylinder_100_metres_across_is_made_in_bounded_time() {
    within_budget(
        "cylinder r=50000 h=70000",
        Round::Cylinder(50000.0, 70000.0),
        Vector3::Z,
    );
}

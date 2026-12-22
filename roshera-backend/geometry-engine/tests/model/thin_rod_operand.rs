// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Thin rods and micron-sized round solids, as the brep-conformance suite
//! builds them, certify and measure exactly.
//!
//! The suite's `tolerance/thin-walls` family places a rod of radius
//! 0.0016-0.0088 mm and length 8-13 mm across a box, and its
//! `scale/microns-to-metres-*` families build cylinders and cones a few
//! microns across. Every such operand failed before any boolean ran:
//!
//! * **Not watertight, topology inconsistent.** The certificate meshes at a
//!   0.1 mm chord. The edge-sample cache collapses an arc shorter than the
//!   chord to one segment, and meant to spare a whole circle; but it told a
//!   circle from an arc by its probe's turning, which leaves out the turn
//!   where the probe closes (15/16 of a full turn), so a whole circle shorter
//!   than the chord became one segment from its vertex back to itself. Each
//!   cap then had a single sample and meshed to nothing, and the wall's rim
//!   was left open: 126 open edges.
//! * **Measured from the mesh, 2 % off in area.** The exact boundary integral
//!   was right, but the mass-properties mesh it is checked against collapsed
//!   the rod's wall to 8 columns: the wall's grid drops a direction that reads
//!   straight by the chord, and a whole turn of a rod thinner than the chord
//!   reads straight. That undid the angle criterion, which had asked for 200
//!   columns. The mesh came out 8.7 % low in volume, the guard threw the exact
//!   value away, and the mesh value was served.
//!
//! Every expected value is a closed form of the primitive's own sizes.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::solid::{Exactness, MassPropMethod, MassPropertiesMethod};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

/// A round primitive as the suite gives it.
#[derive(Clone, Copy, Debug)]
enum Round {
    /// Radius and height.
    Cylinder(f64, f64),
    /// Bottom radius, top radius and height.
    Cone(f64, f64, f64),
}

impl Round {
    fn volume(self) -> f64 {
        match self {
            Round::Cylinder(r, h) => PI * r * r * h,
            Round::Cone(a, b, h) => PI * h * (a * a + a * b + b * b) / 3.0,
        }
    }

    fn area(self) -> f64 {
        match self {
            Round::Cylinder(r, h) => 2.0 * PI * r * r + 2.0 * PI * r * h,
            Round::Cone(a, b, h) => PI * (a * a + b * b) + PI * (a + b) * ((a - b).hypot(h)),
        }
    }
}

/// The operands of the failing suite cases.
fn operands() -> Vec<(&'static str, Round)> {
    vec![
        // tolerance/thin-walls thin-solids-dfe3e5b3cd134349, operand b.
        (
            "rod r=0.00178 h=10.3",
            Round::Cylinder(0.001782314449527358, 10.275170248069974),
        ),
        // tolerance/thin-walls thin-solids-08e80594c755666d, operand b.
        (
            "rod r=0.0088 h=12.7",
            Round::Cylinder(0.008802462208593065, 12.657053615928112),
        ),
        // scale/microns-to-metres-crossing-cylinders scaled-b09732b13caacf7c, a.
        (
            "micron cylinder r=0.0072 h=0.03",
            Round::Cylinder(0.007173807691792167, 0.03),
        ),
        // scale/microns-to-metres-cone-and-cylinder scaled-e2c7950316e1d294, a.
        (
            "micron cone 0.002/0.008 h=0.009",
            Round::Cone(0.002, 0.008, 0.009),
        ),
    ]
}

/// The poses: unrotated at the origin, as the suite places the thin-walls
/// rod (axis along x), and turned about a direction off every axis.
fn poses() -> Vec<(&'static str, Matrix4)> {
    let v = |x: f64, y: f64, z: f64| Vector3::new(x, y, z);
    let suite = Matrix4::from_cols(
        v(0.0, 1.0, 0.0),
        v(0.0, 0.0, 1.0),
        v(1.0, 0.0, 0.0),
        v(-1.0, 2.0358009310629512, 1.3098442600574456),
    );
    let z = v(0.3, -0.5, 0.8).normalize().unwrap();
    let x = v(1.0, 0.2, 0.0).cross(&z).normalize().unwrap();
    let y = z.cross(&x);
    let turned = Matrix4::from_cols(x, y, z, v(2.5, -1.25, 0.75));
    vec![
        ("unrotated", Matrix4::IDENTITY),
        ("as the suite places it", suite),
        ("turned", turned),
    ]
}

fn build(m: &mut BRepModel, round: Round, pose: Matrix4) -> u32 {
    let g = {
        let mut b = TopologyBuilder::new(m);
        match round {
            Round::Cylinder(r, h) => b.create_cylinder_3d(Point3::ORIGIN, Vector3::Z, r, h),
            Round::Cone(a, c, h) => b.create_cone_3d(Point3::ORIGIN, Vector3::Z, a, c, h),
        }
        .unwrap()
    };
    let GeometryId::Solid(id) = g else {
        panic!("expected a solid, got {g:?}");
    };
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

/// Every operand in every pose is a valid, closed, manifold, oriented solid
/// whose mesh counts the same Betti numbers as its B-rep: the suite's `check`.
#[test]
fn thin_and_micron_round_solids_certify() {
    let mut failures = Vec::new();
    for (name, round) in operands() {
        for (pose_name, pose) in poses() {
            let mut m = BRepModel::new();
            let id = build(&mut m, round, pose);
            let c = m.certify_solid(id);
            let flags = [
                (c.brep_valid, "B-rep validation failed"),
                (c.watertight, "not watertight"),
                (c.manifold, "not manifold"),
                (c.oriented, "inconsistently oriented"),
                (c.shells_outward, "a shell faces inward"),
                (c.self_intersection_free, "self-intersecting"),
                (c.topology.consistent.is_sound(), "topology inconsistent"),
            ];
            let bad: Vec<&str> = flags.iter().filter(|f| !f.0).map(|f| f.1).collect();
            if !bad.is_empty() {
                failures.push(format!(
                    "{name}, {pose_name}: {} ({} open mesh edges)",
                    bad.join(", "),
                    c.boundary_edges
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Every operand in every pose is measured by the exact boundary integral,
/// labelled so, to 1e-9 of its closed-form volume and area: a right value
/// served from the mesh under the mesh's label is a failure here.
#[test]
fn thin_and_micron_round_solids_measure_exactly() {
    let mut failures = Vec::new();
    for (name, round) in operands() {
        for (pose_name, pose) in poses() {
            let mut m = BRepModel::new();
            let id = build(&mut m, round, pose);
            let Some(r) = m.mass_properties_for(id) else {
                failures.push(format!("{name}, {pose_name}: not measured"));
                continue;
            };
            let rel = |got: f64, want: f64| (got - want).abs() / want;
            let analytical = matches!(r.method, MassPropertiesMethod::Analytical)
                && matches!(
                    r.provenance.volume,
                    Exactness::Approximate {
                        method: MassPropMethod::AnalyticQuadrature,
                        ..
                    }
                );
            let (dv, da) = (
                rel(r.volume, round.volume()),
                rel(r.surface_area, round.area()),
            );
            if !analytical || dv > 1e-9 || da > 1e-9 {
                failures.push(format!(
                    "{name}, {pose_name}: method {:?} volume label {:?}, volume off {dv:.3e}, \
                     area off {da:.3e}",
                    r.method, r.provenance.volume
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

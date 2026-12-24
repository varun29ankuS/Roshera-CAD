// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The general boolean on a part with a face far thinner than its long edges'
//! drawing. Every curved edge is drawn as as many chords, so of two edges that
//! run side by side the one in fewer pieces is drawn worse. Along the crest of
//! a screw thread (CADGenBench part 243) the difference is more than the strip
//! between them: its area came out with the wrong sign, and the part did not
//! sew, though the drill came nowhere near the thread.

use std::f64::consts::PI;

use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::curve::ParameterRange;
use geometry_engine::primitives::edge::Edge;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;

const R: f64 = 8.0;

/// Half a disc of radius 8, on the side of `+y`, from `z = 0` to `thick`.
fn half_disc(m: &mut BRepModel, thick: f64) -> SolidId {
    let outer = vec![
        ProfileEdge::Arc {
            center: [0.0, 0.0],
            radius: R,
            start_angle: 0.0,
            end_angle: PI,
            ccw: true,
        },
        ProfileEdge::Line {
            start: [-R, 0.0],
            end: [R, 0.0],
        },
    ];
    extrude_profile_regions(
        m,
        Point3::ZERO,
        Vector3::X,
        Vector3::Y,
        &[ProfileRegion {
            outer: ProfileLoop::Edges(outer),
            holes: Vec::new(),
        }],
        thick,
        None,
        Tolerance::default(),
    )
    .unwrap()
}

/// Cuts the half disc's arc at height `z` into `n` edges of the same curve.
fn cut_arc(m: &mut BRepModel, z: f64, n: usize) {
    let height = |m: &BRepModel, v: u32| m.vertices.get(v).unwrap().position[2];
    let arcs: Vec<u32> = m
        .edges
        .iter()
        .filter(|(_, e)| {
            let line = m
                .curves
                .get(e.curve_id)
                .unwrap()
                .is_linear(Tolerance::default());
            !line && (height(m, e.start_vertex) - z).abs() < 1e-9
        })
        .map(|(id, _)| id)
        .collect();
    let [arc] = arcs[..] else {
        panic!("one arc at {z}: {arcs:?}");
    };
    let whole = m.edges.get(arc).unwrap().clone();
    assert!(whole.orientation.is_forward());
    let (t0, t1) = (whole.param_range.start, whole.param_range.end);
    let at = |k: usize| t0 + (t1 - t0) * k as f64 / n as f64;
    let mut ends = vec![whole.start_vertex];
    for k in 1..n {
        let p = m
            .curves
            .get(whole.curve_id)
            .unwrap()
            .point_at(at(k))
            .unwrap();
        ends.push(m.vertices.add(p.x, p.y, p.z));
    }
    ends.push(whole.end_vertex);
    let pieces: Vec<u32> = (0..n)
        .map(|k| {
            let range = ParameterRange::new(at(k), at(k + 1));
            let (a, b) = (ends[k], ends[k + 1]);
            m.edges
                .add(Edge::new(0, a, b, whole.curve_id, whole.orientation, range))
        })
        .collect();
    let loops: Vec<u32> = m.loops.iter().map(|(id, _)| id).collect();
    for l in loops {
        let l = m.loops.get_mut(l).unwrap();
        if let Some(i) = l.edges.iter().position(|&e| e == arc) {
            let along = l.orientations[i];
            let mut run = pieces.clone();
            if !along {
                run.reverse();
            }
            l.edges.splice(i..=i, run);
            l.orientations.splice(i..=i, vec![along; n]);
        }
    }
    m.edges.remove(arc);
}

fn volume(m: &BRepModel, s: SolidId) -> f64 {
    integrate_solid_exact_boundary(s, m, 1.0)
        .unwrap()
        .properties
        .volume
}

/// A hole through a half disc 0.005 thick whose rim is one arc on one side and
/// four on the other, whichever side that is.
#[test]
fn a_hole_through_a_disc_thinner_than_its_rim_is_drawn() {
    let thick = 0.005;
    for cut_at in [0.0, thick] {
        for (op, area) in [
            (BooleanOp::Difference, PI * (0.5 * R * R - 1.0)),
            (BooleanOp::Intersection, PI),
        ] {
            let what = format!("arc at {cut_at} in four, {op:?}");
            let mut m = BRepModel::new();
            let part = half_disc(&mut m, thick);
            cut_arc(&mut m, cut_at, 4);
            let made = m.certify_solid(part);
            assert!(made.is_sound(), "{what}: as made: {:?}", made.errors);
            let drill = TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(0.0, 3.0, -1.0), Vector3::Z, 1.0, 2.0)
                .unwrap();
            let GeometryId::Solid(drill) = drill else {
                panic!("a drill is a solid");
            };
            let got = boolean_general::boolean(&mut m, part, drill, op, BooleanOptions::default())
                .unwrap_or_else(|e| panic!("{what}: {e}"));
            let cert = m.certify_solid(got);
            assert!(cert.is_sound(), "{what}: {:?}", cert.errors);
            let (got, want) = (volume(&m, got), area * thick);
            assert!(
                (got - want).abs() < 1e-9 * want,
                "{what}: volume {got}, want {want}"
            );
        }
    }
}

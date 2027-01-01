// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A round beside a face narrower than it: the ball rests on the rim where
//! that face ends.
//!
//! The sizes are closed forms. With the narrow face `g` wide and the radius
//! `r`, both faces square to each other, the ball touches the wall
//! `h = sqrt(r^2 - (r - g)^2)` up and the section is the rectangle `g x h` less
//! what the disc has of it; a turned one is measured against the same body
//! turned in one piece.

use super::changing_round::{edge_between, volume};
use super::coaxial_rims::{blend, rim, turned, Piece};
use super::mixed_corner::{options, HOLLOW};
use geometry_engine::math::Vector3;
use geometry_engine::operations::boolean::{BooleanOp, BooleanOptions};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::edge_classification::{
    classify_dihedral, find_adjacent_faces, DihedralClass,
};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::operations::transform::{translate, TransformOptions};
use geometry_engine::operations::OperationResult;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::persistent_id::PersistentId;
use geometry_engine::primitives::solid::{BlendKind, SolidId};
use geometry_engine::primitives::surface::{Cylinder, Torus};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use std::collections::BTreeSet;
use std::f64::consts::PI;
use Piece::{Arc, Line};

const RATIOS: [f64; 5] = [0.31, 0.495, 0.7, 1.0 - 1e-6, 1.0];

fn at(x: f64, y: f64, z: f64) -> Vector3 {
    Vector3::new(x, y, z)
}

pub(super) fn block(m: &mut BRepModel, low: [f64; 3], size: [f64; 3]) -> SolidId {
    let made = TopologyBuilder::new(m).create_box_3d(size[0], size[1], size[2]);
    let GeometryId::Solid(s) = made.unwrap() else {
        panic!("a solid")
    };
    let to = at(
        low[0] + size[0] / 2.0,
        low[1] + size[1] / 2.0,
        low[2] + size[2] / 2.0,
    );
    let far = to.magnitude();
    let way = to.normalize().unwrap();
    translate(m, vec![s], way, far, TransformOptions::default()).unwrap();
    s
}

pub(super) fn combined(m: &mut BRepModel, a: SolidId, b: SolidId, op: BooleanOp) -> SolidId {
    boolean_general::boolean(m, a, b, op, BooleanOptions::default()).unwrap()
}

/// How far up the wall the ball touches, and the section.
fn ridden(r: f64, g: f64) -> (f64, f64) {
    let d = r - g;
    let h = (r * r - d * d).sqrt();
    let disc = PI * r * r / 4.0 - 0.5 * (d * h + r * r * (d / r).asin());
    (h, g * h - disc)
}

/// A wall standing `g` back from the front of a ledge, and the edge at its foot.
fn ledge(m: &mut BRepModel, g: f64) -> (SolidId, EdgeId) {
    let a = block(m, [0.0, 0.0, 0.0], [10.0, 30.0, 4.0]);
    let b = block(m, [g, 5.0, 4.0], [4.0, 20.0, 6.0]);
    let s = combined(m, a, b, BooleanOp::Union);
    let e = edge_between(m, s, at(g, 5.0, 4.0), at(g, 25.0, 4.0));
    (s, e)
}

/// A step `g` tall on a slab, and the edge along the top of its front.
fn step(m: &mut BRepModel, g: f64) -> (SolidId, EdgeId) {
    let a = block(m, [0.0, 0.0, 0.0], [12.0, 30.0, 6.0]);
    let b = block(m, [0.0, 5.0, 6.0], [8.0, 20.0, g]);
    let s = combined(m, a, b, BooleanOp::Union);
    let e = edge_between(m, s, at(8.0, 5.0, 6.0 + g), at(8.0, 25.0, 6.0 + g));
    (s, e)
}

fn round(m: &mut BRepModel, s: SolidId, e: EdgeId, r: f64) -> OperationResult<Vec<FaceId>> {
    fillet_edges(m, s, vec![e], options(FilletType::Constant(r), HOLLOW))
}

fn faces(m: &BRepModel, s: SolidId) -> Vec<FaceId> {
    let shells = m.solids.get(s).unwrap().all_shells();
    shells
        .into_iter()
        .flat_map(|sh| m.shells.get(sh).unwrap().faces.clone())
        .collect()
}

fn names(m: &BRepModel, s: SolidId) -> BTreeSet<u128> {
    let pid = |f| m.face_pid(f).map(|p: PersistentId| p.as_u128());
    faces(m, s).into_iter().filter_map(pid).collect()
}

fn sound(m: &mut BRepModel, s: SolidId, want: f64, what: &str) {
    let got = volume(m, s);
    assert!((got - want).abs() < 1e-7, "{what}: {got} for {want}");
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{what}: {c:?}");
}

#[test]
fn a_wall_beside_a_narrow_ledge_is_rounded_onto_the_ledges_rim() {
    for r in [1.6, 2.7] {
        for q in RATIOS {
            let (g, what) = (r * q, format!("r {r} ratio {q}"));
            let mut m = BRepModel::new();
            let (s, e) = ledge(&mut m, g);
            let made = round(&mut m, s, e, r).unwrap_or_else(|e| panic!("{what}: {e}"));
            sound(&mut m, s, 1680.0 + 20.0 * ridden(r, g).1, &what);
            let face = m.faces.get(made[0]).unwrap();
            let round = m.surfaces.get(face.surface_id).unwrap();
            let round = round.as_any().downcast_ref::<Cylinder>().unwrap();
            assert!((round.radius - r).abs() < 1e-12, "{what}");
        }
    }
}

#[test]
fn the_edge_over_a_low_step_is_rounded_down_to_the_steps_foot() {
    for r in [1.6, 2.7] {
        for q in RATIOS {
            let (g, what) = (r * q, format!("r {r} ratio {q}"));
            let mut m = BRepModel::new();
            let (s, e) = step(&mut m, g);
            round(&mut m, s, e, r).unwrap_or_else(|e| panic!("{what}: {e}"));
            let want = 2160.0 + 160.0 * g - 20.0 * ridden(r, g).1;
            sound(&mut m, s, want, &what);
        }
    }
}

/// The section of a disc `disc` across and 4 thick with a boss `g` inside its
/// rim, and with the boss's foot rounded.
fn boss(disc: f64, g: f64, r: f64) -> (Vec<Piece>, Vec<Piece>) {
    let (b, h) = (disc - g, ridden(r, g).0);
    let foot = [Line(0.0, 0.0, disc, 0.0), Line(disc, 0.0, disc, 4.0)];
    let top = [Line(b, 10.0, 0.0, 10.0), Line(0.0, 10.0, 0.0, 0.0)];
    let from = (-h).atan2(disc - (b + r));
    let sharp = [Line(disc, 4.0, b, 4.0), Line(b, 4.0, b, 10.0)];
    let round = [Arc(b + r, 4.0 + h, r, from, -PI), Line(b, 4.0 + h, b, 10.0)];
    let with = |m: [Piece; 2]| foot.into_iter().chain(m).chain(top).collect();
    (with(sharp), with(round))
}

#[test]
fn a_boss_near_the_rim_of_its_disc_is_rounded_onto_the_rim() {
    for q in RATIOS {
        let (r, disc) = (2.3, 11.0);
        let g = r * q;
        let (sharp, rounded) = boss(disc, g, r);
        let mut m = BRepModel::new();
        let want = turned(&mut m, &rounded);
        let want = volume(&m, want);
        let s = turned(&mut m, &sharp);
        let e = rim(&m, s, (disc - g, 4.0));
        let made = blend(&mut m, s, e, r, true).unwrap_or_else(|e| panic!("ratio {q}: {e}"));
        sound(&mut m, s, want, &format!("ratio {q}"));
        let face = m.faces.get(made[0]).unwrap();
        let ring = m.surfaces.get(face.surface_id).unwrap();
        let ring = ring.as_any().downcast_ref::<Torus>().unwrap();
        assert!((ring.minor_radius - r).abs() < 1e-12);
    }
}

#[test]
fn a_low_boss_is_rounded_down_to_its_foot() {
    for q in RATIOS {
        let (r, disc, b) = (2.3, 11.0, 8.0);
        let g = r * q;
        let (h, top) = (ridden(r, g).0, 6.0 + g);
        let from = (6.0 - (top - r)).atan2(h);
        let around = |m: [Piece; 2]| -> Vec<Piece> {
            let foot = [
                Line(0.0, 0.0, disc, 0.0),
                Line(disc, 0.0, disc, 6.0),
                Line(disc, 6.0, b, 6.0),
            ];
            let axis = [Line(0.0, top, 0.0, 0.0)];
            foot.into_iter().chain(m).chain(axis).collect()
        };
        let sharp = around([Line(b, 6.0, b, top), Line(b, top, 0.0, top)]);
        let rounded = around([
            Arc(b - h, top - r, r, from, PI / 2.0),
            Line(b - h, top, 0.0, top),
        ]);
        let mut m = BRepModel::new();
        let want = turned(&mut m, &rounded);
        let want = volume(&m, want);
        let s = turned(&mut m, &sharp);
        let e = rim(&m, s, (b, top));
        blend(&mut m, s, e, r, true).unwrap_or_else(|e| panic!("ratio {q}: {e}"));
        sound(&mut m, s, want, &format!("ratio {q}"));
    }
}

#[test]
fn every_face_but_the_round_keeps_its_name() {
    let mut m = BRepModel::new();
    let (s, e) = ledge(&mut m, 1.2);
    let before = names(&m, s);
    let made = round(&mut m, s, e, 2.0).unwrap();
    let after = names(&m, s);
    let new: Vec<_> = after.difference(&before).copied().collect();
    let own = m.face_pid(made[0]).unwrap().as_u128();
    assert_eq!(new, vec![own], "only the round is new");
    // The ledge is still one face, wide beside the wall and at its two ends.
    assert_eq!(before.difference(&after).count(), 0);
    for f in faces(&m, s) {
        let pid = m.face_pid(f).unwrap();
        assert_eq!(m.pid_to_face.get(&pid), Some(&f), "a name leads back");
    }
}

#[test]
fn an_earlier_round_is_still_known_as_one() {
    let mut m = BRepModel::new();
    let (s, _) = ledge(&mut m, 1.2);
    let far = edge_between(&m, s, at(10.0, 0.0, 0.0), at(10.0, 0.0, 4.0));
    let first = round(&mut m, s, far, 1.0).unwrap();
    let name = m.face_pid(first[0]).unwrap();
    let e = edge_between(&m, s, at(1.2, 5.0, 4.0), at(1.2, 25.0, 4.0));
    let second = round(&mut m, s, e, 2.0).unwrap();
    let first = *m.pid_to_face.get(&name).unwrap();
    assert!(faces(&m, s).contains(&first));
    let part = m.solids.get(s).unwrap();
    for f in [first, second[0]] {
        assert_eq!(part.blend_kind_at_face(f), Some(BlendKind::Fillet));
    }
}

/// The round is refused, and the part is as it was.
fn refused(m: &mut BRepModel, s: SolidId, e: EdgeId, r: f64, what: &str) {
    let (before, had) = (volume(m, s), names(m, s));
    let said = round(m, s, e, r).expect_err(what).to_string();
    assert!(said.contains("the largest that fits"), "{what}: {said}");
    assert_eq!(names(m, s), had, "{what}");
    assert!((volume(m, s) - before).abs() < 1e-12, "{what}");
    assert!(m.edges.get(e).is_some(), "{what}");
}

#[test]
fn a_part_the_round_does_not_suit_is_refused_as_before() {
    let mut m = BRepModel::new();
    let (s, e) = ledge(&mut m, 1.2);
    let hole = block(&mut m, [0.4, 14.0, -1.0], [0.4, 1.0, 9.0]);
    let s = combined(&mut m, s, hole, BooleanOp::Difference);
    let e2 = edge_between(&m, s, at(1.2, 5.0, 4.0), at(1.2, 25.0, 4.0));
    refused(&mut m, s, e2, 2.0, "a hole in the ledge");
    let _ = e;

    let mut m = BRepModel::new();
    let (s, _) = ledge(&mut m, 1.2);
    let slot = block(&mut m, [-1.0, 14.0, 4.5], [20.0, 1.0, 0.5]);
    let s = combined(&mut m, s, slot, BooleanOp::Difference);
    let e = edge_between(&m, s, at(1.2, 5.0, 4.0), at(1.2, 25.0, 4.0));
    refused(&mut m, s, e, 2.0, "a slot in the wall");

    // The ball is up the wall further than the wall is tall.
    let mut m = BRepModel::new();
    let a = block(&mut m, [0.0, 0.0, 0.0], [10.0, 30.0, 4.0]);
    let b = block(&mut m, [1.5, 5.0, 4.0], [4.0, 20.0, 1.0]);
    let s = combined(&mut m, a, b, BooleanOp::Union);
    let e = edge_between(&m, s, at(1.5, 5.0, 4.0), at(1.5, 25.0, 4.0));
    refused(&mut m, s, e, 2.0, "a low wall");

    // A second wall beyond the ledge, which the ball would go into.
    let mut m = BRepModel::new();
    let a = block(&mut m, [0.0, 0.0, 0.0], [10.0, 30.0, 4.0]);
    let b = block(&mut m, [0.0, 0.0, 4.0], [3.0, 30.0, 6.0]);
    let c = block(&mut m, [4.2, 0.0, 4.0], [3.0, 30.0, 6.0]);
    let s = combined(&mut m, a, b, BooleanOp::Union);
    let s = combined(&mut m, s, c, BooleanOp::Union);
    let e = edge_between(&m, s, at(4.2, 0.0, 4.0), at(4.2, 30.0, 4.0));
    refused(&mut m, s, e, 2.0, "a trench");

    // The ledge's front runs out part way along the wall.
    let mut m = BRepModel::new();
    let (s, _) = ledge(&mut m, 1.2);
    let bite = block(&mut m, [-1.0, 20.0, -1.0], [1.5, 20.0, 9.0]);
    let s = combined(&mut m, s, bite, BooleanOp::Difference);
    let e = edge_between(&m, s, at(1.2, 5.0, 4.0), at(1.2, 25.0, 4.0));
    refused(&mut m, s, e, 2.0, "a rim beside part of the edge");
}

#[test]
fn a_step_recorded_before_there_was_a_choice_is_refused_as_it_was() {
    let mut m = BRepModel::new();
    let (s, e) = ledge(&mut m, 1.2);
    let old = FilletOptions {
        ride_rims: false,
        ..options(FilletType::Constant(2.0), HOLLOW)
    };
    let said = fillet_edges(&mut m, s, vec![e], old).unwrap_err();
    assert!(said.to_string().contains("the largest that fits"), "{said}");
    round(&mut m, s, e, 2.0).unwrap();
}

/// The step taken off an edge to tell which side a face is on may be longer
/// than the face is high.
#[test]
fn both_rims_of_a_thin_disc_are_outside_corners() {
    for high in [0.05, 0.3, 0.713, 0.8, 1.0, 5.0] {
        let mut m = BRepModel::new();
        let sides = [
            Line(0.0, 0.0, 8.0, 0.0),
            Line(8.0, 0.0, 8.0, high),
            Line(8.0, high, 0.0, high),
            Line(0.0, high, 0.0, 0.0),
        ];
        let s = turned(&mut m, &sides);
        for z in [0.0, high] {
            let e = rim(&m, s, (8.0, z));
            let sides = find_adjacent_faces(&m, e);
            assert_eq!(sides.len(), 2);
            let told = classify_dihedral(&m, e).unwrap();
            assert_eq!(told, Some(DihedralClass::Convex), "{high} high, at {z}");
        }
    }
}

// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The general boolean on parts that carry fillets, chamfers and part turns.
//! The kernel writes those faces as surfaces of its own kinds, each exactly a
//! cylinder, torus, cone or plane: refused by kind, no filleted or chamfered
//! part could be cut at all.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{boolean_general, BooleanOp, BooleanOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

const R: f64 = 3.0;

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("not a solid: {other:?}"),
    }
}

fn rod(m: &mut BRepModel, x: f64, y: f64, r: f64) -> SolidId {
    let at = Point3::new(x, y, -30.0);
    solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(at, Vector3::Z, r, 60.0)
            .unwrap(),
    )
}

/// The 60 × 40 × 20 block about the origin, or the Ø40 × 20 disc.
fn body(m: &mut BRepModel, round: bool) -> SolidId {
    let mut b = TopologyBuilder::new(m);
    solid(if round {
        b.create_cylinder_3d(Point3::new(0.0, 0.0, -10.0), Vector3::Z, 20.0, 20.0)
            .unwrap()
    } else {
        b.create_box_3d(60.0, 40.0, 20.0).unwrap()
    })
}

/// The edge of `s` whose middle is nearest `p`.
fn edge_at(m: &BRepModel, s: SolidId, p: Point3) -> u32 {
    let shell = m.solids.get(s).unwrap().outer_shell;
    let mut best = (f64::INFINITY, 0);
    for &f in &m.shells.get(shell).unwrap().faces {
        let face = m.faces.get(f).unwrap();
        for l in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            for &e in &m.loops.get(l).unwrap().edges {
                let edge = m.edges.get(e).unwrap();
                let c = m.curves.get(edge.curve_id).unwrap();
                let mid = 0.5 * (edge.param_range.start + edge.param_range.end);
                let d = c.point_at(mid).unwrap().distance(&p);
                if d < best.0 {
                    best = (d, e);
                }
            }
        }
    }
    best.1
}

/// The body with one edge rolled over or cut off, and the volume that takes.
fn blended(m: &mut BRepModel, round: bool, fillet: bool) -> (SolidId, f64) {
    let s = body(m, round);
    let edge = if round {
        edge_at(m, s, Point3::new(-20.0, 0.0, 10.0))
    } else {
        edge_at(m, s, Point3::new(0.0, 20.0, 10.0))
    };
    let (section, inset) = blend(m, s, edge, fillet);
    let swept = if round {
        2.0 * PI * (20.0 - inset)
    } else {
        60.0
    };
    (s, section * swept)
}

/// Blends `edge`. The corner's section between its faces and the blend (a
/// square less a quarter disc, or half a square), and how far its centroid
/// is from the corner along either face.
fn blend(m: &mut BRepModel, s: SolidId, edge: u32, fillet: bool) -> (f64, f64) {
    if fillet {
        let options = FilletOptions {
            fillet_type: FilletType::Constant(R),
            radius: R,
            ..Default::default()
        };
        fillet_edges(m, s, vec![edge], options).expect("fillet");
    } else {
        let options = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(R),
            distance1: R,
            distance2: R,
            ..Default::default()
        };
        chamfer_edges(m, s, vec![edge], options).expect("chamfer");
    }
    if fillet {
        let area = R * R * (1.0 - PI / 4.0);
        let from_corner = (R * R * R / 2.0 - R * R * PI / 4.0 * (R - 4.0 * R / (3.0 * PI))) / area;
        (area, from_corner)
    } else {
        (R * R / 2.0, R / 3.0)
    }
}

fn full(round: bool) -> f64 {
    if round {
        8000.0 * PI
    } else {
        48000.0
    }
}

fn check(what: &str, m: &mut BRepModel, out: SolidId, want: f64, wrong: &mut Vec<String>) {
    let got = m.calculate_solid_volume(out).unwrap_or(f64::NAN);
    let c = m.certify_solid(out);
    if !((got - want).abs() < 1e-9 * want) || !c.is_sound() {
        wrong.push(format!("{what}: volume {got}, want {want}; {:?}", c.errors));
    }
}

const KINDS: [(&str, bool, bool); 4] = [
    ("a filleted block", false, true),
    ("a chamfered block", false, false),
    ("a filleted disc", true, true),
    ("a chamfered disc", true, false),
];

/// A hole that leaves the blend alone.
#[test]
fn a_blended_part_is_drilled_away_from_its_blend() {
    let mut wrong = Vec::new();
    for (what, round, fillet) in KINDS {
        let mut m = BRepModel::new();
        let (s, taken) = blended(&mut m, round, fillet);
        let drill = rod(&mut m, 0.0, 0.0, 4.0);
        match boolean_general::boolean(
            &mut m,
            s,
            drill,
            BooleanOp::Difference,
            BooleanOptions::default(),
        ) {
            Ok(out) => {
                let want = full(round) - taken - 320.0 * PI;
                check(what, &mut m, out, want, &mut wrong);
            }
            Err(e) => wrong.push(format!("{what}: {e}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A hole through the blend: what it takes and what it leaves make the part.
#[test]
fn a_hole_through_a_blend_conserves_material() {
    let mut wrong = Vec::new();
    for (what, round, fillet) in KINDS {
        let mut sum = 0.0;
        let mut whole = 0.0;
        for op in [BooleanOp::Difference, BooleanOp::Intersection] {
            let mut m = BRepModel::new();
            let (s, taken) = blended(&mut m, round, fillet);
            whole = full(round) - taken;
            let drill = if round {
                rod(&mut m, 0.0, 17.0, 4.5)
            } else {
                rod(&mut m, 5.0, 17.0, 4.5)
            };
            match boolean_general::boolean(&mut m, s, drill, op, BooleanOptions::default()) {
                Ok(out) => {
                    let c = m.certify_solid(out);
                    if !c.is_sound() {
                        wrong.push(format!("{what}, {op:?}: {:?}", c.errors));
                    }
                    sum += m.calculate_solid_volume(out).unwrap_or(f64::NAN);
                }
                Err(e) => wrong.push(format!("{what}, {op:?}: {e}")),
            }
        }
        if !((sum - whole).abs() < 1e-9 * whole) {
            wrong.push(format!(
                "{what}: the two parts make {sum}, the part is {whole}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The block with a boss standing on it, round (r 10) or a wall across it
/// (10 thick), 20 high, and the corner between them filled by a fillet or a
/// chamfer: material the blend looks away from. Its volume with it.
fn filled(m: &mut BRepModel, round: bool, fillet: bool) -> (SolidId, f64) {
    let block = body(m, false);
    // Standing 10 deep in the block.
    let (boss, stands) = if round {
        let g = TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 10.0, 30.0)
            .unwrap();
        (solid(g), 2000.0 * PI)
    } else {
        let w = solid(
            TopologyBuilder::new(m)
                .create_box_3d(60.0, 10.0, 30.0)
                .unwrap(),
        );
        let up = Matrix4::from_translation(&Vector3::new(0.0, 0.0, 15.0));
        transform_solid(m, w, up, TransformOptions::default()).unwrap();
        (w, 12000.0)
    };
    let s = boolean_general::boolean(m, block, boss, BooleanOp::Union, BooleanOptions::default())
        .expect("boss");
    let edge = if round {
        edge_at(m, s, Point3::new(-10.0, 0.0, 10.0))
    } else {
        edge_at(m, s, Point3::new(0.0, 5.0, 10.0))
    };
    let (section, inset) = blend(m, s, edge, fillet);
    let swept = if round {
        2.0 * PI * (10.0 + inset)
    } else {
        60.0
    };
    (s, 48000.0 + stands + section * swept)
}

const FILLED: [(&str, bool, bool); 3] = [
    ("a fillet round a boss", true, true),
    ("a fillet along a wall", false, true),
    ("a chamfer along a wall", false, false),
];

/// A blend that fills an inside corner looks against its surface: drilled
/// away from it, and cut through it.
#[test]
fn a_part_with_filled_corners_is_cut() {
    let mut wrong = Vec::new();
    for (what, round, fillet) in FILLED {
        let mut m = BRepModel::new();
        let (s, whole) = filled(&mut m, round, fillet);
        check(what, &mut m, s, whole, &mut wrong);
        let drill = rod(&mut m, 22.0, 14.0, 4.0);
        let options = BooleanOptions::default();
        match boolean_general::boolean(&mut m, s, drill, BooleanOp::Difference, options) {
            Ok(out) => check(what, &mut m, out, whole - 320.0 * PI, &mut wrong),
            Err(e) => wrong.push(format!("{what}, drilled: {e}")),
        }
        let mut sum = 0.0;
        for op in [BooleanOp::Difference, BooleanOp::Intersection] {
            let mut m = BRepModel::new();
            let (s, _) = filled(&mut m, round, fillet);
            // Everything past x = 2.
            let half = solid(
                TopologyBuilder::new(&mut m)
                    .create_box_3d(60.0, 80.0, 80.0)
                    .unwrap(),
            );
            let aside = Matrix4::from_translation(&Vector3::new(32.0, 0.0, 0.0));
            transform_solid(&mut m, half, aside, TransformOptions::default()).unwrap();
            match boolean_general::boolean(&mut m, s, half, op, BooleanOptions::default()) {
                Ok(out) => {
                    let c = m.certify_solid(out);
                    if !c.is_sound() {
                        wrong.push(format!("{what}, sawn, {op:?}: {:?}", c.errors));
                    }
                    sum += m.calculate_solid_volume(out).unwrap_or(f64::NAN);
                }
                Err(e) => wrong.push(format!("{what}, sawn, {op:?}: {e}")),
            }
        }
        if !((sum - whole).abs() < 1e-9 * whole) {
            wrong.push(format!(
                "{what}: the halves make {sum}, the part is {whole}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A ring's groove in the top of the block, less and more than half the tube
/// deep: the groove looks against its ring's normal, and its two rims alone
/// do not say which part of the tube it is.
#[test]
fn a_ring_groove_keeps_the_part_of_the_tube_in_the_block() {
    let mut wrong = Vec::new();
    for up in [1.0_f64, -1.0] {
        let mut m = BRepModel::new();
        let block = body(&mut m, false);
        let ring = solid(
            TopologyBuilder::new(&mut m)
                .create_torus_3d(Point3::new(0.0, 0.0, 10.0 + up), Vector3::Z, 12.0, R)
                .unwrap(),
        );
        // The tube's section below the top, turned about the axis at the
        // tube's centre.
        let section = R * R * (up / R).acos() - up * (R * R - up * up).sqrt();
        let want = 48000.0 - 2.0 * PI * 12.0 * section;
        let what = format!("tube centre {up} over the top");
        let options = BooleanOptions::default();
        match boolean_general::boolean(&mut m, block, ring, BooleanOp::Difference, options) {
            Ok(out) => check(&what, &mut m, out, want, &mut wrong),
            Err(e) => wrong.push(format!("{what}: {e}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

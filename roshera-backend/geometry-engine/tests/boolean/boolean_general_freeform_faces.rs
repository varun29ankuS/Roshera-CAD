// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The general boolean cutting a freeform face with flat ones: a block whose
//! top bulges, whose volume either side of any plane across it is known.

use geometry_engine::math::nurbs::NurbsSurface;
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::{self, GeneralBooleanError};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::face::FaceOrientation;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::GeneralNurbsSurface;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

const HALF: f64 = 10.0;
const TALL: f64 = 10.0;
const RISE: f64 = 6.0;

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("not a solid: {other:?}"),
    }
}

/// A block over `|x|, |y| <= 10`, `-5 <= z <= 5`, its flat top replaced by a
/// patch through the same four edges, pulled up in the middle and moved up
/// by `off`. `against`: the patch's own normal points into the block.
fn bulged(m: &mut BRepModel, off: f64, against: bool) -> SolidId {
    let at = [-HALF, 0.0, HALF];
    let point = |i: usize, j: usize| {
        let up = if (i, j) == (1, 1) { RISE } else { 0.0 };
        let (x, y) = if against {
            (at[j], at[i])
        } else {
            (at[i], at[j])
        };
        Point3::new(x, y, 0.5 * TALL + up + off)
    };
    let net = (0..3)
        .map(|i| (0..3).map(|j| point(i, j)).collect())
        .collect();
    topped(m, net, against)
}

/// The block with the patch `net` draws in place of its flat top.
fn topped(m: &mut BRepModel, net: Vec<Vec<Point3>>, against: bool) -> SolidId {
    let made = TopologyBuilder::new(m).create_box_3d(2.0 * HALF, 2.0 * HALF, TALL);
    let id = solid(made.unwrap());
    patched(m, id, net, against, |p| p.z > 0.0);
    id
}

/// Puts the patch `net` draws in place of the surface of the flat side of
/// `id` whose corners are all `on` it.
fn patched(
    m: &mut BRepModel,
    id: SolidId,
    net: Vec<Vec<Point3>>,
    against: bool,
    on: impl Fn(Point3) -> bool,
) {
    let k = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let nurbs = NurbsSurface::new(net, vec![vec![1.0; 3]; 3], k.clone(), k, 2, 2).unwrap();
    let shell = m.solids.get(id).unwrap().outer_shell;
    let top = m
        .shells
        .get(shell)
        .unwrap()
        .faces
        .iter()
        .copied()
        .find(|&f| {
            let face = m.faces.get(f).unwrap();
            let l = m.loops.get(face.outer_loop).unwrap();
            l.edges.iter().all(|&e| {
                let e = m.edges.get(e).unwrap();
                [e.start_vertex, e.end_vertex]
                    .iter()
                    .all(|&v| on(m.vertices.get(v).unwrap().point()))
            })
        });
    let surface = m.surfaces.add(Box::new(GeneralNurbsSurface { nurbs }));
    let face = m.faces.get_mut(top.unwrap()).unwrap();
    face.surface_id = surface;
    face.orientation = if against {
        FaceOrientation::Backward
    } else {
        FaceOrientation::Forward
    };
    face.uv_bounds = [0.0, 1.0, 0.0, 1.0];
}

/// What of the block lies below `x`.
fn below(x: f64) -> f64 {
    let s = (x + HALF) / (2.0 * HALF);
    let bulge = RISE * 4.0 * HALF * HALF / 3.0 * (s * s - 2.0 * s * s * s / 3.0);
    4.0 * HALF * HALF * TALL * s + bulge
}

fn block(m: &mut BRepModel, lo: [f64; 3], hi: [f64; 3]) -> SolidId {
    let made = TopologyBuilder::new(m).create_box_3d(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]);
    let id = solid(made.unwrap());
    let mid = |k: usize| 0.5 * (lo[k] + hi[k]);
    let pose = Matrix4::from_translation(&Vector3::new(mid(0), mid(1), mid(2)));
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

fn volume(m: &BRepModel, s: SolidId) -> f64 {
    let whole = integrate_solid_exact_boundary(s, m, 1.0).unwrap();
    whole.properties.volume
}

type Made = Result<(BRepModel, SolidId), GeneralBooleanError>;

fn cut(
    op: BooleanOp,
    part: impl Fn(&mut BRepModel) -> SolidId,
    tool: impl Fn(&mut BRepModel) -> SolidId,
) -> Made {
    let mut m = BRepModel::new();
    let (a, b) = (part(&mut m), tool(&mut m));
    let out = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default())?;
    Ok((m, out))
}

fn sound(m: &mut BRepModel, s: SolidId) {
    let cert = m.certify_solid(s);
    assert!(cert.is_sound(), "{cert:?}");
}

/// Both halves of the block, sawn at several places, whichever way its
/// freeform top looks.
#[test]
fn a_saw_through_a_freeform_top_leaves_two_exact_halves() {
    for against in [false, true] {
        for x in [-7.0, -0.5, 0.0, 3.3] {
            let tool = |m: &mut BRepModel| block(m, [x, -30.0, -30.0], [40.0, 30.0, 40.0]);
            for (op, want) in [
                (BooleanOp::Difference, below(x)),
                (BooleanOp::Intersection, below(HALF) - below(x)),
            ] {
                let (mut m, s) = cut(op, |m| bulged(m, 0.0, against), tool)
                    .unwrap_or_else(|e| panic!("{op:?} at {x}, against {against}: {e}"));
                let got = volume(&m, s);
                assert!((got - want).abs() < 1e-6, "{op:?} at {x}: {got} not {want}");
                sound(&mut m, s);
            }
        }
    }
}

/// A file's edges stand farther off a freeform face than they declare: how
/// far is measured, and the result's edges say it. Past what a reader of
/// files takes for a gap, the cut is refused.
#[test]
fn an_edge_farther_off_its_freeform_face_than_it_says_is_measured() {
    let off = 3.5e-6;
    let tool = |m: &mut BRepModel| block(m, [2.0, -30.0, -30.0], [40.0, 30.0, 40.0]);
    let part = |m: &mut BRepModel| bulged(m, off, false);
    let (mut m, s) = cut(BooleanOp::Difference, part, tool).expect("edges 3.5e-6 off");
    let got = volume(&m, s);
    assert!((got - below(2.0)).abs() < 2e-3, "{got}");
    sound(&mut m, s);
    let shell = m.solids.get(s).unwrap().outer_shell;
    let mut said = 0;
    for &f in &m.shells.get(shell).unwrap().faces {
        let face = m.faces.get(f).unwrap();
        if m.surfaces.get(face.surface_id).unwrap().type_name() == "Plane" {
            continue;
        }
        for &e in &m.loops.get(face.outer_loop).unwrap().edges {
            said += usize::from(m.edges.get(e).unwrap().tolerance >= off);
        }
    }
    assert_eq!(said, 3, "the three of its edges the file gave");
    let far = |m: &mut BRepModel| bulged(m, 0.2, false);
    assert!(cut(BooleanOp::Difference, far, tool).is_err());
}

/// The block tilted, and a tool whose top edge passes over the freeform face
/// within the box round the face's edges: it is clear of the face, and the
/// cut is the one a taller tool makes.
#[test]
fn a_tools_edge_inside_the_box_round_a_freeform_face_is_told_clear_of_it() {
    let tilted = |m: &mut BRepModel| {
        let id = bulged(m, 0.0, false);
        let pose = Matrix4::rotation_y(30.0_f64.to_radians());
        transform_solid(m, id, pose, TransformOptions::default()).unwrap();
        id
    };
    let half = |top: f64| {
        let tool = move |m: &mut BRepModel| block(m, [0.0, -30.0, -30.0], [40.0, 30.0, top]);
        let (mut m, s) = cut(BooleanOp::Difference, tilted, tool).expect("tilted");
        sound(&mut m, s);
        volume(&m, s)
    };
    let (tall, near) = (half(40.0), half(9.2));
    assert!((tall - near).abs() < 1e-6, "{near} not {tall}");
}

/// A cut that meets a face at a slant passes an edge standing off that face
/// farther away than the edge stands off it.
#[test]
fn a_slanting_cut_ends_on_an_edge_that_stands_off_its_face() {
    let half = |off: f64| {
        let tool = |m: &mut BRepModel| {
            let id = block(m, [0.0, -60.0, -60.0], [90.0, 60.0, 60.0]);
            let pose = Matrix4::rotation_y(65.0_f64.to_radians());
            transform_solid(m, id, pose, TransformOptions::default()).unwrap();
            let up = Matrix4::from_translation(&Vector3::new(0.0, 0.0, 4.0));
            transform_solid(m, id, up, TransformOptions::default()).unwrap();
            id
        };
        let part = |m: &mut BRepModel| bulged(m, off, false);
        let (mut m, s) =
            cut(BooleanOp::Difference, part, tool).unwrap_or_else(|e| panic!("{off:e} off: {e}"));
        sound(&mut m, s);
        volume(&m, s)
    };
    let on = half(0.0);
    // As far as files' edges are found to stand, the bend of the face between
    // the edge and the end of the cut counts as well: one way it is farther
    // than the slant alone says, the other way nearer.
    for by in [3.5e-6, 5e-3, -5e-3] {
        let off = half(by);
        assert!(
            (on - off).abs() < 500.0 * f64::abs(by),
            "{by:e}: {off} not {on}"
        );
    }
}

/// A patch that runs on past its face and sags there: a slot into the side
/// meets what is left over of the patch and not the face, which is kept with
/// every edge it shares with the flat sides.
#[test]
fn a_freeform_face_whose_surplus_alone_is_met_keeps_every_edge() {
    // z = 5 + 0.015 (x + 10) (10 - x) (1 - (y / 10)^2), over x from -10 to 30.
    let part = |m: &mut BRepModel| {
        let (rise, along) = ([0.0, 6.0, -12.0], [-HALF, HALF, 3.0 * HALF]);
        let point = |i: usize, j: usize| {
            let up = if j == 1 { 2.0 * rise[i] } else { 0.0 };
            Point3::new(along[i], HALF * (j as f64 - 1.0), 0.5 * TALL + up)
        };
        let net = (0..3).map(|i| (0..3).map(|j| point(i, j)).collect());
        topped(m, net.collect(), false)
    };
    let slot = |m: &mut BRepModel| block(m, [5.0, -30.0, -3.0], [40.0, 30.0, 3.0]);
    let (full, gone) = (4000.0 + 0.015 * 4000.0 / 3.0 * 40.0 / 3.0, 5.0 * 20.0 * 6.0);
    for (op, want) in [
        (BooleanOp::Difference, full - gone),
        (BooleanOp::Intersection, gone),
    ] {
        let (mut m, s) = cut(op, part, slot).unwrap_or_else(|e| panic!("{op:?}: {e}"));
        let got = volume(&m, s);
        assert!((got - want).abs() < 1e-6, "{op:?}: {got} not {want}");
        sound(&mut m, s);
    }
}

/// A saw with a hollow in it, which lies in the bulge of the freeform face
/// above every flat side of the block: the hollow is in the block, though
/// only the freeform face says so. It is kept, or the cut is refused because
/// no ray tells the side of the hollow: it is never lost.
#[test]
fn a_hollow_of_the_tool_under_a_freeform_face_is_never_lost() {
    let want = below(HALF) - below(3.0) - 1.0 * 2.0 * 0.5;
    for turn in [0.0_f64, 180.0] {
        let turned = |m: &mut BRepModel, id: SolidId| {
            let pose = Matrix4::rotation_x(turn.to_radians());
            transform_solid(m, id, pose, TransformOptions::default()).unwrap();
            id
        };
        let part = |m: &mut BRepModel| {
            let id = bulged(m, 0.0, false);
            turned(m, id)
        };
        let tool = |m: &mut BRepModel| {
            let full = block(m, [3.0, -30.0, -30.0], [40.0, 30.0, 40.0]);
            let hollow = block(m, [4.5, -1.0, 5.2], [5.5, 1.0, 5.7]);
            let options = BooleanOptions::default();
            let id = boolean_general::boolean(m, full, hollow, BooleanOp::Difference, options);
            turned(m, id.unwrap())
        };
        let (mut m, s) = cut(BooleanOp::Intersection, part, tool)
            .unwrap_or_else(|e| panic!("turned {turn}: {e}"));
        let got = volume(&m, s);
        assert!((got - want).abs() < 1e-6, "turned {turn}: {got} not {want}");
        sound(&mut m, s);
    }
}

/// Two freeform faces that share an edge no flat side has.
#[test]
fn a_saw_through_two_freeform_faces_and_the_edge_between_them() {
    let part = |m: &mut BRepModel| {
        let id = bulged(m, 0.0, false);
        let (x, z) = ([-HALF, 0.0, HALF], [-0.5 * TALL, 0.0, 0.5 * TALL]);
        let out = |i: usize, j: usize| if (i, j) == (1, 1) { RISE } else { 0.0 };
        let net = (0..3)
            .map(|i| {
                (0..3)
                    .map(|j| Point3::new(x[j], HALF + out(i, j), z[i]))
                    .collect()
            })
            .collect();
        patched(m, id, net, false, |p| p.y > 0.0);
        id
    };
    let at = 3.3;
    let s = (at + HALF) / (2.0 * HALF);
    let side = |s: f64| RISE * TALL * 2.0 * HALF / 3.0 * (s * s - 2.0 * s * s * s / 3.0);
    let tool = |m: &mut BRepModel| block(m, [at, -30.0, -30.0], [40.0, 30.0, 40.0]);
    let (low, full) = (below(at) + side(s), below(HALF) + side(1.0));
    for (op, want) in [
        (BooleanOp::Difference, low),
        (BooleanOp::Intersection, full - low),
    ] {
        let (mut m, s) = cut(op, part, tool).unwrap_or_else(|e| panic!("{op:?}: {e}"));
        let got = volume(&m, s);
        assert!((got - want).abs() < 1e-6, "{op:?}: {got} not {want}");
        sound(&mut m, s);
    }
}

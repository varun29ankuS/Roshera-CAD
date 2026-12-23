//! Phase P3c: the general boolean end to end on operands whose faces are all
//! planes (`boolean_general::boolean`): boxes, and booleans of boxes, in
//! general poses.
//!
//! Every expected value (volume, face count, body count, Betti numbers) is
//! computed here from the boxes' sizes and placements; the kernel only
//! answers. Every result is judged by the certificate (`certify_solid`) on
//! the suite adapter's solidity fields: B-rep validity, closure,
//! manifoldness, orientation, outward shells, no self-intersection, and
//! consistent topology.

#[path = "../planar_suite_cases/mod.rs"]
mod planar_suite_cases;
#[path = "../planar_tolerance_cases/mod.rs"]
mod planar_tolerance_cases;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::{self, probe_arrange, GeneralBooleanError};
use geometry_engine::operations::deep_clone::deep_clone_solid;
use geometry_engine::operations::{transform_solid, BooleanOp, BooleanOptions, TransformOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::point::{classify_point, PointClass};

/// A pose: a rotation about a non-axis direction, and a translation.
#[derive(Clone, Copy)]
struct Pose {
    axis: [f64; 3],
    angle: f64,
    at: [f64; 3],
}

const POSES: [Pose; 3] = [
    Pose {
        axis: [1.0, 2.0, 3.0],
        angle: 0.7,
        at: [3.25, -1.5, 2.0],
    },
    Pose {
        axis: [-2.0, 1.0, 0.5],
        angle: 1.9,
        at: [-10.0, 4.0, 7.75],
    },
    Pose {
        axis: [0.3, -0.8, 0.52],
        angle: 2.6,
        at: [120.0, -75.5, 33.0],
    },
];

impl Pose {
    fn matrix(&self) -> Matrix4 {
        let axis = Vector3::new(self.axis[0], self.axis[1], self.axis[2]);
        let r = Matrix4::from_axis_angle(&axis, self.angle).unwrap_or(Matrix4::IDENTITY);
        Matrix4::from_translation(&Vector3::new(self.at[0], self.at[1], self.at[2])) * r
    }
}

fn solid_of(g: GeometryId) -> SolidId {
    let GeometryId::Solid(id) = g else {
        panic!("primitive is not a solid: {g:?}")
    };
    id
}

/// A box of `size` whose corner is at `corner` in the pose's frame, its
/// edges along the frame's axes, placed as the suite adapter places a box.
fn boxed(m: &mut BRepModel, pose: &Pose, corner: [f64; 3], size: [f64; 3]) -> SolidId {
    let id = solid_of(
        TopologyBuilder::new(m)
            .create_box_3d(size[0], size[1], size[2])
            .unwrap_or_else(|e| panic!("box: {e:?}")),
    );
    let local = Matrix4::from_translation(&Vector3::new(
        corner[0] + size[0] / 2.0,
        corner[1] + size[1] / 2.0,
        corner[2] + size[2] / 2.0,
    ));
    transform_solid(m, id, pose.matrix() * local, TransformOptions::default())
        .unwrap_or_else(|e| panic!("placing a box: {e:?}"));
    id
}

fn run(
    m: &mut BRepModel,
    a: SolidId,
    b: SolidId,
    op: BooleanOp,
) -> Result<SolidId, GeneralBooleanError> {
    boolean_general::boolean(m, a, b, op, BooleanOptions::default())
}

/// What a result must be.
#[derive(Clone, Copy)]
struct Want {
    volume: f64,
    faces: Option<usize>,
    bodies: usize,
    voids: usize,
    betti: (usize, usize, usize),
}

fn want(volume: f64, faces: usize, bodies: usize) -> Want {
    Want {
        volume,
        faces: Some(faces),
        bodies,
        voids: 0,
        betti: (bodies, 0, 0),
    }
}

/// The certificate's solidity fields, as the suite adapter's `check` reads
/// them: the names of those that fail.
fn certificate_failures(m: &mut BRepModel, id: SolidId) -> Vec<String> {
    let c = m.certify_solid(id);
    let flags = [
        (c.brep_valid, "brep_valid"),
        (c.watertight, "watertight"),
        (c.manifold, "manifold"),
        (c.oriented, "oriented"),
        (c.shells_outward, "shells_outward"),
        (c.self_intersection_free, "self_intersection_free"),
        (c.topology.consistent.is_sound(), "topology"),
    ];
    flags
        .iter()
        .filter(|(ok, _)| !ok)
        .map(|(_, n)| format!("{n} ({:?})", c.topology.notes))
        .collect()
}

fn volume(m: &mut BRepModel, id: SolidId, what: &str) -> f64 {
    m.mass_properties_for(id)
        .unwrap_or_else(|| panic!("{what}: not measured"))
        .volume
}

/// The result's volume, shells, faces and certificate against `w`.
fn judge(m: &mut BRepModel, id: SolidId, w: &Want, what: &str) {
    let (outer, peers, voids) = {
        let s = m
            .solids
            .get(id)
            .unwrap_or_else(|| panic!("{what}: no result solid"));
        (s.outer_shell, s.peer_shells.clone(), s.inner_shells.clone())
    };
    assert_eq!(1 + peers.len(), w.bodies, "{what}: bodies");
    assert_eq!(voids.len(), w.voids, "{what}: voids");
    if let Some(n) = w.faces {
        let faces: usize = std::iter::once(outer)
            .chain(peers.iter().copied())
            .chain(voids.iter().copied())
            .map(|sh| m.shells.get(sh).map_or(0, |s| s.faces.len()))
            .sum();
        assert_eq!(faces, n, "{what}: faces");
    }
    let v = volume(m, id, what);
    let rel = (v - w.volume).abs() / w.volume.abs().max(1.0);
    assert!(rel <= 1e-9, "{what}: volume {v} against {}", w.volume);
    let bad = certificate_failures(m, id);
    assert!(bad.is_empty(), "{what}: certificate fails {bad:?}");
    let b = m
        .certify_solid(id)
        .topology
        .brep
        .unwrap_or_else(|| panic!("{what}: no Betti numbers"));
    assert_eq!((b.b0, b.b1, b.b2), w.betti, "{what}: Betti numbers");
}

/// The volume a solid's planar faces bound, by the divergence theorem over
/// its exact polygons (Green's theorem on each face), each loop's vertices
/// taken in loop order and measured from the solid's first vertex so that a
/// solid far from the origin keeps its digits. Peers add, voids (facing
/// inward) subtract, by their own orientation.
fn polyhedral_volume(m: &BRepModel, id: SolidId) -> Option<f64> {
    let s = m.solids.get(id)?;
    let mut origin: Option<Vector3> = None;
    let mut sum = 0.0;
    for sh in s.all_shells() {
        for &f in &m.shells.get(sh)?.faces {
            let face = m.faces.get(f)?;
            let sign = if face.orientation.is_forward() {
                1.0
            } else {
                -1.0
            };
            for &l in std::iter::once(&face.outer_loop).chain(&face.inner_loops) {
                let lp = m.loops.get(l)?;
                let mut pts = Vec::new();
                for (&e, &fwd) in lp.edges.iter().zip(&lp.orientations) {
                    let edge = m.edges.get(e)?;
                    let v = if fwd {
                        edge.start_vertex
                    } else {
                        edge.end_vertex
                    };
                    pts.push(m.vertices.get(v)?.point());
                }
                let Some(&first) = pts.first() else {
                    continue;
                };
                let o = *origin.get_or_insert(first);
                let n = pts.len();
                for i in 1..n.saturating_sub(1) {
                    let (a, b, c) = (pts[0] - o, pts[i] - o, pts[i + 1] - o);
                    sum += sign * a.dot(&b.cross(&c)) / 6.0;
                }
            }
        }
    }
    Some(sum)
}

fn expect_empty(r: Result<SolidId, GeneralBooleanError>, what: &str) {
    assert!(
        matches!(r, Err(GeneralBooleanError::EmptyResult)),
        "{what}: want the empty result, got {r:?}"
    );
}

/// A box given as its corner and size in a pose's frame.
type Bx = ([f64; 3], [f64; 3]);

fn vol(b: &Bx) -> f64 {
    b.1[0] * b.1[1] * b.1[2]
}

/// `op` of boxes `a` and `b` in `pose`, built fresh.
fn of(
    pose: &Pose,
    a: &Bx,
    b: &Bx,
    op: BooleanOp,
) -> (BRepModel, Result<SolidId, GeneralBooleanError>) {
    let mut m = BRepModel::new();
    let x = boxed(&mut m, pose, a.0, a.1);
    let y = boxed(&mut m, pose, b.0, b.1);
    let r = run(&mut m, x, y, op);
    (m, r)
}

fn check(pose: &Pose, k: usize, a: &Bx, b: &Bx, op: BooleanOp, w: Option<Want>, what: &str) {
    let (mut m, r) = of(pose, a, b, op);
    let what = format!("pose {k} {what}");
    match w {
        Some(w) => {
            let id = r.unwrap_or_else(|e| panic!("{what}: {e}"));
            judge(&mut m, id, &w, &what);
        }
        None => expect_empty(r, &what),
    }
}

use BooleanOp::{Difference as Diff, Intersection as Inter, Union};

/// Two boxes overlapping on a corner: A = [0,2]×[0,3]×[0,4],
/// B = [1,4]×[1.5,3.5]×[2,4.5], overlapping in 1×1.5×2.
#[test]
fn overlap_on_a_corner() {
    let a: Bx = ([0.0, 0.0, 0.0], [2.0, 3.0, 4.0]);
    let b: Bx = ([1.0, 1.5, 2.0], [3.0, 2.0, 2.5]);
    let o = 1.0 * 1.5 * 2.0;
    for (k, pose) in POSES.iter().enumerate() {
        check(
            pose,
            k,
            &a,
            &b,
            Union,
            Some(want(vol(&a) + vol(&b) - o, 12, 1)),
            "a ∪ b",
        );
        check(pose, k, &a, &b, Inter, Some(want(o, 6, 1)), "a ∩ b");
        check(
            pose,
            k,
            &a,
            &b,
            Diff,
            Some(want(vol(&a) - o, 9, 1)),
            "a ∖ b",
        );
        check(
            pose,
            k,
            &b,
            &a,
            Diff,
            Some(want(vol(&b) - o, 9, 1)),
            "b ∖ a",
        );
    }
}

/// A box resting on another, its footprint inside the other's top: the
/// union is one body whose top keeps a hole where the upper box stands; the
/// intersection is empty; a difference keeps the minuend whole.
#[test]
fn flush_box_on_a_box() {
    let a: Bx = ([0.0, 0.0, 0.0], [4.0, 3.0, 2.0]);
    let b: Bx = ([1.0, 0.5, 2.0], [2.0, 2.0, 1.0]);
    for (k, pose) in POSES.iter().enumerate() {
        check(
            pose,
            k,
            &a,
            &b,
            Union,
            Some(want(vol(&a) + vol(&b), 11, 1)),
            "a ∪ b",
        );
        check(pose, k, &a, &b, Inter, None, "a ∩ b");
        check(pose, k, &a, &b, Diff, Some(want(vol(&a), 6, 1)), "a ∖ b");
        check(pose, k, &b, &a, Diff, Some(want(vol(&b), 6, 1)), "b ∖ a");
    }
}

/// Two boxes of one height overlapping: their tops and bottoms are
/// coplanar, facing one way. The union's top is one face, its bottom one
/// face: an octagonal prism of 10 faces.
#[test]
fn flush_tops_merge_into_one_face() {
    let a: Bx = ([0.0, 0.0, 0.0], [4.0, 3.0, 2.0]);
    let b: Bx = ([2.0, 1.0, 0.0], [4.0, 3.0, 2.0]);
    let o = 2.0 * 2.0 * 2.0;
    for (k, pose) in POSES.iter().enumerate() {
        check(
            pose,
            k,
            &a,
            &b,
            Union,
            Some(want(vol(&a) + vol(&b) - o, 10, 1)),
            "a ∪ b",
        );
        check(pose, k, &a, &b, Inter, Some(want(o, 6, 1)), "a ∩ b");
        check(
            pose,
            k,
            &a,
            &b,
            Diff,
            Some(want(vol(&a) - o, 8, 1)),
            "a ∖ b",
        );
    }
}

/// A box flush against a box's side, its contact reaching that side's top
/// edge (suite case boxes-touching-70fb6276691b251a): the union's face there
/// is the side less a notch, a U of 8 edges with no hole. Its corners and
/// middle all lie in the face, so a face judged by sampled points passes as
/// its whole parameter rectangle, and the notch is measured as material.
/// Unrotated, as the suite places it, the face's parameter rectangle is the
/// U's own bounding box; turned, the rectangle's corners fall outside the U.
#[test]
fn a_flush_contact_notching_a_side_is_measured_without_the_notch() {
    let a: Bx = ([0.0, 0.0, 0.0], [5.0, 5.0, 3.0]);
    let b: Bx = ([5.0, 2.0, 2.0], [4.0, 1.0, 6.0]);
    let unturned = Pose {
        axis: [0.0, 0.0, 1.0],
        angle: 0.0,
        at: [0.0, 0.0, 0.0],
    };
    for (k, pose) in std::iter::once(&unturned).chain(&POSES).enumerate() {
        check(
            pose,
            k,
            &a,
            &b,
            Union,
            Some(want(vol(&a) + vol(&b), 12, 1)),
            "a ∪ b",
        );
    }
}

/// Boxes touching along an edge, and at a vertex: a union is two bodies,
/// each with its own copy of the contact; an intersection is empty; a
/// difference keeps the minuend.
#[test]
fn touching_along_an_edge_and_at_a_vertex() {
    let a: Bx = ([0.0, 0.0, 0.0], [2.0, 3.0, 4.0]);
    let edge: Bx = ([2.0, 3.0, 0.5], [1.0, 2.0, 2.5]);
    let vertex: Bx = ([2.0, 3.0, 4.0], [1.0, 2.0, 1.0]);
    for (k, pose) in POSES.iter().enumerate() {
        for (b, name) in [(edge, "edge"), (vertex, "vertex")] {
            check(
                pose,
                k,
                &a,
                &b,
                Union,
                Some(want(vol(&a) + vol(&b), 12, 2)),
                &format!("{name} a ∪ b"),
            );
            check(pose, k, &a, &b, Inter, None, &format!("{name} a ∩ b"));
            check(
                pose,
                k,
                &a,
                &b,
                Diff,
                Some(want(vol(&a), 6, 1)),
                &format!("{name} a ∖ b"),
            );
            check(
                pose,
                k,
                &b,
                &a,
                Diff,
                Some(want(vol(&b), 6, 1)),
                &format!("{name} b ∖ a"),
            );
        }
    }
}

/// Each body keeps its own copy of the contact: no vertex or edge of the
/// result is shared by the two bodies' shells.
#[test]
fn touching_bodies_share_no_vertex_or_edge() {
    let a: Bx = ([0.0, 0.0, 0.0], [2.0, 3.0, 4.0]);
    let edge: Bx = ([2.0, 3.0, 0.0], [1.0, 2.0, 4.0]);
    let (m, r) = of(&POSES[0], &a, &edge, Union);
    let id = r.unwrap_or_else(|e| panic!("{e}"));
    let s = m.solids.get(id).unwrap_or_else(|| panic!("no solid"));
    let shells = [s.outer_shell, s.peer_shells[0]];
    let mut edges: Vec<std::collections::BTreeSet<u32>> = Vec::new();
    let mut verts: Vec<std::collections::BTreeSet<u32>> = Vec::new();
    for sh in shells {
        let (mut es, mut vs) = (
            std::collections::BTreeSet::new(),
            std::collections::BTreeSet::new(),
        );
        for &f in &m.shells.get(sh).unwrap_or_else(|| panic!("shell")).faces {
            let face = m.faces.get(f).unwrap_or_else(|| panic!("face"));
            for &l in std::iter::once(&face.outer_loop).chain(&face.inner_loops) {
                for &e in &m.loops.get(l).unwrap_or_else(|| panic!("loop")).edges {
                    es.insert(e);
                    let edge = m.edges.get(e).unwrap_or_else(|| panic!("edge"));
                    vs.insert(edge.start_vertex);
                    vs.insert(edge.end_vertex);
                }
            }
        }
        edges.push(es);
        verts.push(vs);
    }
    assert!(edges[0].is_disjoint(&edges[1]), "bodies share an edge");
    assert!(verts[0].is_disjoint(&verts[1]), "bodies share a vertex");
    // And the contact is there in both: two vertices at each end of it.
    let p = |v: u32| {
        m.vertices
            .get(v)
            .unwrap_or_else(|| panic!("vertex"))
            .point()
    };
    let both = verts[0]
        .iter()
        .filter(|&&u| verts[1].iter().any(|&w| p(u).distance(&p(w)) <= 1e-9))
        .count();
    assert_eq!(
        both, 2,
        "each body has its own copy of the contact's two ends"
    );
}

/// Boxes apart: two bodies under union, empty under intersection, the
/// minuend under difference.
#[test]
fn apart() {
    let a: Bx = ([0.0, 0.0, 0.0], [2.0, 3.0, 4.0]);
    let b: Bx = ([5.0, -1.0, 2.0], [1.0, 1.5, 1.0]);
    for (k, pose) in POSES.iter().enumerate() {
        check(
            pose,
            k,
            &a,
            &b,
            Union,
            Some(want(vol(&a) + vol(&b), 12, 2)),
            "a ∪ b",
        );
        check(pose, k, &a, &b, Inter, None, "a ∩ b");
        check(pose, k, &a, &b, Diff, Some(want(vol(&a), 6, 1)), "a ∖ b");
    }
}

/// A box inside a box: a difference is a body with a void; a union is the
/// outer box; an intersection the inner one.
#[test]
fn contained() {
    let a: Bx = ([0.0, 0.0, 0.0], [5.0, 4.0, 3.0]);
    let b: Bx = ([1.0, 1.0, 1.0], [2.0, 1.0, 1.0]);
    for (k, pose) in POSES.iter().enumerate() {
        let void = Want {
            volume: vol(&a) - vol(&b),
            faces: Some(12),
            bodies: 1,
            voids: 1,
            betti: (1, 0, 1),
        };
        check(pose, k, &a, &b, Diff, Some(void), "a ∖ b");
        check(pose, k, &a, &b, Union, Some(want(vol(&a), 6, 1)), "a ∪ b");
        check(pose, k, &a, &b, Inter, Some(want(vol(&b), 6, 1)), "a ∩ b");
        check(pose, k, &b, &a, Diff, None, "b ∖ a");
    }
}

/// A box through a box: a hole is a tunnel (b1 = 1); a slot open on one
/// side is not.
#[test]
fn through_hole_and_through_slot() {
    let a: Bx = ([0.0, 0.0, 0.0], [5.0, 4.0, 3.0]);
    let hole: Bx = ([1.0, 1.0, -1.0], [2.0, 1.0, 5.0]);
    let slot: Bx = ([1.0, -1.0, -1.0], [2.0, 3.0, 5.0]);
    for (k, pose) in POSES.iter().enumerate() {
        let tunnel = Want {
            volume: vol(&a) - 2.0 * 1.0 * 3.0,
            faces: Some(10),
            bodies: 1,
            voids: 0,
            betti: (1, 1, 0),
        };
        check(pose, k, &a, &hole, Diff, Some(tunnel), "a ∖ hole");
        check(
            pose,
            k,
            &a,
            &slot,
            Diff,
            Some(want(vol(&a) - 2.0 * 2.0 * 3.0, 10, 1)),
            "a ∖ slot",
        );
    }
}

/// A boolean of booleans, as the suite's chains run: (A ∪ B) is one box
/// once its coplanar faces merge; minus C it has a hole; with D it grows a
/// post through its side.
#[test]
fn chains_of_booleans() {
    for (k, pose) in POSES.iter().enumerate() {
        let mut m = BRepModel::new();
        let a = boxed(&mut m, pose, [0.0, 0.0, 0.0], [4.0, 4.0, 1.0]);
        let b = boxed(&mut m, pose, [3.0, 0.0, 0.0], [3.0, 4.0, 1.0]);
        let ab = run(&mut m, a, b, Union).unwrap_or_else(|e| panic!("pose {k} a ∪ b: {e}"));
        judge(&mut m, ab, &want(24.0, 6, 1), &format!("pose {k} a ∪ b"));
        let c = boxed(&mut m, pose, [1.0, 1.0, -1.0], [1.0, 2.0, 3.0]);
        let abc = run(&mut m, ab, c, Diff).unwrap_or_else(|e| panic!("pose {k} − c: {e}"));
        let holed = Want {
            volume: 22.0,
            faces: Some(10),
            bodies: 1,
            voids: 0,
            betti: (1, 1, 0),
        };
        judge(&mut m, abc, &holed, &format!("pose {k} (a ∪ b) ∖ c"));
        let d = boxed(&mut m, pose, [5.0, 1.0, 0.5], [3.0, 1.0, 2.5]);
        let abcd = run(&mut m, abc, d, Union).unwrap_or_else(|e| panic!("pose {k} ∪ d: {e}"));
        let grown = Want {
            volume: 22.0 + 7.5 - 0.5,
            faces: None,
            bodies: 1,
            voids: 0,
            betti: (1, 1, 0),
        };
        judge(&mut m, abcd, &grown, &format!("pose {k} ((a ∪ b) ∖ c) ∪ d"));
        let e = boxed(&mut m, pose, [-1.0, 3.0, 0.25], [9.0, 2.0, 0.5]);
        let cut = run(&mut m, abcd, e, Inter).unwrap_or_else(|e| panic!("pose {k} ∩ e: {e}"));
        // The plate's strip y ∈ [3,4], z ∈ [0.25,0.75] over x ∈ [0,6]; the
        // post lies at y ∈ [1,2], outside it.
        judge(
            &mut m,
            cut,
            &want(6.0 * 1.0 * 0.5, 6, 1),
            &format!("pose {k} … ∩ e"),
        );
    }
}

/// A ∪ A, A ∩ A and A ∖ A of two identical boxes: A, A and empty. None
/// hangs. One solid given as both operands is refused.
#[test]
fn a_solid_with_itself() {
    let a: Bx = ([0.0, 0.0, 0.0], [2.0, 3.0, 4.0]);
    for (k, pose) in POSES.iter().enumerate() {
        check(pose, k, &a, &a, Union, Some(want(vol(&a), 6, 1)), "a ∪ a");
        check(pose, k, &a, &a, Inter, Some(want(vol(&a), 6, 1)), "a ∩ a");
        check(pose, k, &a, &a, Diff, None, "a ∖ a");
        // One solid with itself is refused, as `boolean_operation` refuses
        // it: the operands must be two solids.
        let mut m = BRepModel::new();
        let x = boxed(&mut m, pose, a.0, a.1);
        let r = run(&mut m, x, x, Union);
        assert!(
            matches!(r, Err(GeneralBooleanError::Operation(_))),
            "pose {k} x ∪ x (one solid): {r:?}"
        );
        assert!(m.solids.get(x).is_some(), "the operand is untouched");
    }
}

/// The torus (R 1.5, r 0.4) about `(1, 1.5, 2)` along z, cut to the slab
/// `z = 2 ± 0.2`, its two bands round the axis written WITHOUT a seam (each
/// bounded by its two parallels alone) and its two annuli: a valid solid whose
/// torus faces wind round the axis with no meridian of their own, so no
/// annulus chart of them is cut along a seam of the face.
fn seamless_torus_band(m: &mut BRepModel) -> SolidId {
    use geometry_engine::operations::boolean_general::probe_write::{
        write, FaceSurface, PieceCurve, Sewn, SewnEdge, SewnFace,
    };
    let (o, big, small, h) = (Point3::new(1.0, 1.5, 2.0), 1.5, 0.4, 0.2);
    let ring = solid_of(
        TopologyBuilder::new(m)
            .create_torus_3d(o, Vector3::Z, big, small)
            .unwrap_or_else(|e| panic!("torus: {e:?}")),
    );
    let face = {
        let s = m.solids.get(ring).unwrap_or_else(|| panic!("torus solid"));
        m.shells
            .get(s.outer_shell)
            .unwrap_or_else(|| panic!("torus shell"))
            .faces[0]
    };
    let v1 = (h / small).asin();
    let at = |v: f64| o + Vector3::X * (big + small * v.cos()) + Vector3::Z * (small * v.sin());
    let parallel = |v: f64| PieceCurve::Circle {
        centre: o + Vector3::Z * (small * v.sin()),
        normal: Vector3::Z,
        radius: big + small * v.cos(),
    };
    let pi = std::f64::consts::PI;
    let points = vec![at(-v1), at(v1), at(pi - v1), at(pi + v1)];
    let edges = vec![
        SewnEdge {
            tol: 0.0,
            a: 0,
            b: 0,
            curve: parallel(-v1),
        },
        SewnEdge {
            tol: 0.0,
            a: 1,
            b: 1,
            curve: parallel(v1),
        },
        SewnEdge {
            tol: 0.0,
            a: 2,
            b: 2,
            curve: parallel(pi - v1),
        },
        SewnEdge {
            tol: 0.0,
            a: 3,
            b: 3,
            curve: parallel(pi + v1),
        },
    ];
    let torus = |loops: Vec<Vec<(usize, bool)>>, inside: Point3| SewnFace {
        surface: FaceSurface::Copy {
            from: face,
            flipped: false,
        },
        loops,
        inside: Some(inside),
    };
    let faces = vec![
        torus(vec![vec![(0, true)], vec![(1, false)]], at(0.0)),
        torus(vec![vec![(2, true)], vec![(3, false)]], at(pi)),
        SewnFace {
            surface: FaceSurface::Plane {
                origin: o + Vector3::Z * h,
                normal: Vector3::Z,
            },
            loops: vec![vec![(1, true)], vec![(2, false)]],
            inside: None,
        },
        SewnFace {
            surface: FaceSurface::Plane {
                origin: o - Vector3::Z * h,
                normal: -Vector3::Z,
            },
            loops: vec![vec![(0, false)], vec![(3, true)]],
            inside: None,
        },
    ];
    write(
        m,
        &Sewn {
            points,
            edges,
            faces,
            bodies: vec![vec![0, 1, 2, 3]],
            voids: Vec::new(),
        },
    )
    .unwrap_or_else(|e| panic!("writing the band: {e:?}"))
}

/// A box with an operand the general boolean does not take is refused with
/// its type, and nothing is written to the model. The operand is re-pointed
/// as the pipeline's reach grows: a cylinder until P3d1 took cylinders, a cone
/// until P3d3 took cones, a torus primitive until P3d5 took tori; now a torus
/// face that winds round its axis with no meridian seam (a band written
/// without a seam), which no annulus chart of the face can be cut along.
#[test]
fn a_curved_operand_is_refused_and_nothing_is_written() {
    let mut m = BRepModel::new();
    let a = boxed(&mut m, &POSES[0], [0.0, 0.0, 0.0], [2.0, 3.0, 4.0]);
    let c = seamless_torus_band(&mut m);
    let before = (
        m.faces.len(),
        m.edges.len(),
        m.vertices.len(),
        m.solids.len(),
    );
    for op in [Union, Inter, Diff] {
        let r = run(&mut m, a, c, op);
        assert!(
            matches!(
                r,
                Err(GeneralBooleanError::UnsupportedSurface { solid, kind, .. })
                    if solid == c && kind.starts_with("torus face that winds")
            ),
            "{op:?}: want UnsupportedSurface (a torus face winding with no seam), got {r:?}"
        );
    }
    let after = (
        m.faces.len(),
        m.edges.len(),
        m.vertices.len(),
        m.solids.len(),
    );
    assert_eq!(before, after, "nothing written");
    assert!(m.solids.get(a).is_some() && m.solids.get(c).is_some());
}

/// A torus (R 1.2, r 0.4) inside a box of 4, every pose: the box with a
/// torus, which this file refused until P3d5 took tori, now answered. Union
/// is the box, intersection the torus, difference the box with a toroidal
/// void; each certified and measured by the exact boundary integral.
#[test]
fn a_torus_inside_a_box_is_answered() {
    use geometry_engine::primitives::solid::{Exactness, MassPropMethod, MassPropertiesMethod};
    let pi = std::f64::consts::PI;
    let (vt, at) = (2.0 * pi * pi * 1.2 * 0.16, 4.0 * pi * pi * 1.2 * 0.4);
    for (k, pose) in POSES.iter().enumerate() {
        for (op, volume, area, voids) in [
            (Union, 64.0, 96.0, 0),
            (Inter, vt, at, 0),
            (Diff, 64.0 - vt, 96.0 + at, 1),
        ] {
            let mut m = BRepModel::new();
            let a = boxed(&mut m, pose, [0.0, 0.0, 0.0], [4.0, 4.0, 4.0]);
            let c = solid_of(
                TopologyBuilder::new(&mut m)
                    .create_torus_3d(Point3::new(2.0, 2.0, 2.0), Vector3::Z, 1.2, 0.4)
                    .unwrap_or_else(|e| panic!("torus: {e:?}")),
            );
            transform_solid(&mut m, c, pose.matrix(), TransformOptions::default())
                .unwrap_or_else(|e| panic!("placing the torus: {e:?}"));
            let what = format!("pose {k} box with a torus inside {op:?}");
            let id = run(&mut m, a, c, op).unwrap_or_else(|e| panic!("{what}: {e}"));
            let bad = certificate_failures(&mut m, id);
            assert!(bad.is_empty(), "{what}: {bad:?}");
            let s = m
                .solids
                .get(id)
                .unwrap_or_else(|| panic!("{what}: no solid"));
            assert_eq!(
                (s.peer_shells.len(), s.inner_shells.len()),
                (0, voids),
                "{what}"
            );
            let r = m
                .mass_properties_for(id)
                .unwrap_or_else(|| panic!("{what}: not measured"));
            assert!(
                matches!(r.method, MassPropertiesMethod::Analytical)
                    && matches!(
                        r.provenance.volume,
                        Exactness::Exact
                            | Exactness::Approximate {
                                method: MassPropMethod::AnalyticQuadrature,
                                ..
                            }
                    ),
                "{what}: measured by {:?}",
                r.method
            );
            let rel = |g: f64, w: f64| (g - w).abs() / w;
            assert!(
                rel(r.volume, volume) <= 1e-9 && rel(r.surface_area, area) <= 1e-9,
                "{what}: volume {} want {volume}, area {} want {area}",
                r.volume,
                r.surface_area
            );
        }
    }
}

/// The arrangement's contract on every face of the families above: the
/// regions tile the face (their areas sum to its own to 1e-9), every cut is
/// used once each way or not at all (a dead end), and every boundary piece
/// once.
#[test]
fn regions_tile_each_face() {
    let a: Bx = ([0.0, 0.0, 0.0], [4.0, 3.0, 2.0]);
    let others: [Bx; 5] = [
        ([1.0, 1.5, 1.0], [3.0, 2.0, 2.5]),
        ([1.0, 0.5, 2.0], [2.0, 2.0, 1.0]),
        ([2.0, 1.0, 0.0], [4.0, 3.0, 2.0]),
        ([1.0, 1.0, -1.0], [2.0, 1.0, 5.0]),
        ([4.0, 3.0, 0.5], [1.0, 2.0, 1.0]),
    ];
    let mut regions = 0;
    let mut split = 0;
    for (k, pose) in POSES.iter().enumerate() {
        for b in &others {
            let mut m = BRepModel::new();
            let x = boxed(&mut m, pose, a.0, a.1);
            let y = boxed(&mut m, pose, b.0, b.1);
            for op in [Union, Inter, Diff] {
                let reports = probe_arrange::face_reports(&m, x, y, op)
                    .unwrap_or_else(|e| panic!("pose {k} {op:?}: {e}"));
                for r in &reports {
                    let area: f64 = r
                        .regions
                        .iter()
                        .flat_map(|reg| reg.iter())
                        .map(|lp| shoelace(lp))
                        .sum();
                    assert!(
                        (area - r.area).abs() <= 1e-9 * r.area.abs(),
                        "pose {k} face {}: regions {area} against face {}",
                        r.face,
                        r.area
                    );
                    regions += r.regions.len();
                    split += usize::from(r.regions.len() > 1);
                    let mut uses: std::collections::BTreeMap<usize, (usize, usize)> =
                        std::collections::BTreeMap::new();
                    for &(p, from, to) in r.halves.iter().flatten().flatten() {
                        let e = uses.entry(p).or_default();
                        if from < to {
                            e.0 += 1;
                        } else {
                            e.1 += 1;
                        }
                    }
                    for (&p, &(fwd, back)) in &uses {
                        if r.boundary.contains(&p) {
                            assert_eq!(
                                fwd + back,
                                1,
                                "pose {k} face {}: boundary piece {p}",
                                r.face
                            );
                        } else {
                            assert!(r.cuts.contains(&p), "piece {p} neither boundary nor cut");
                            assert_eq!((fwd, back), (1, 1), "pose {k} face {}: cut {p}", r.face);
                        }
                    }
                    for p in &r.boundary {
                        assert!(
                            uses.contains_key(p),
                            "pose {k} face {}: boundary piece {p} lost",
                            r.face
                        );
                    }
                }
            }
        }
    }
    assert!(split > 0 && regions > 0, "some face was split");
}

fn shoelace(p: &[(f64, f64)]) -> f64 {
    let n = p.len();
    (0..n)
        .map(|i| {
            let (a, b) = (p[i], p[(i + 1) % n]);
            a.0 * b.1 - a.1 * b.0
        })
        .sum::<f64>()
        * 0.5
}

/// Holes and islands nest: a square with a square hole, cut by a square
/// loop round the hole, is a ring (holding the loop as its hole) and an
/// island inside that hole (holding the face's own hole).
#[test]
fn an_island_inside_a_hole_holds_the_inner_hole() {
    let pts = [
        (0.0, 0.0),
        (10.0, 0.0),
        (10.0, 10.0),
        (0.0, 10.0),
        (4.0, 4.0),
        (4.0, 6.0),
        (6.0, 6.0),
        (6.0, 4.0),
        (2.0, 2.0),
        (8.0, 2.0),
        (8.0, 8.0),
        (2.0, 8.0),
    ];
    let boundary = vec![vec![0, 1, 2, 3], vec![4, 5, 6, 7]];
    let cuts = [(8, 9), (9, 10), (10, 11), (11, 8)];
    let regions = probe_arrange::arrange_polygon(&pts, &boundary, &cuts)
        .unwrap_or_else(|e| panic!("arrange: {e}"));
    assert_eq!(regions.len(), 2, "{regions:?}");
    let area = |l: &Vec<usize>| shoelace(&l.iter().map(|&v| pts[v]).collect::<Vec<_>>());
    let total = |r: &Vec<Vec<usize>>| r.iter().map(area).sum::<f64>();
    let ring = regions
        .iter()
        .find(|r| area(&r[0]) > 50.0)
        .unwrap_or_else(|| panic!("no ring"));
    let island = regions
        .iter()
        .find(|r| area(&r[0]) < 50.0)
        .unwrap_or_else(|| panic!("no island"));
    assert_eq!(ring.len(), 2, "the ring holds one hole");
    assert!(
        (total(ring) - 64.0).abs() < 1e-12,
        "ring area {}",
        total(ring)
    );
    assert_eq!(island.len(), 2, "the island holds the face's hole");
    assert!(
        (total(island) - 32.0).abs() < 1e-12,
        "island area {}",
        total(island)
    );
    let mut hole: Vec<usize> = island[1].clone();
    hole.sort_unstable();
    assert_eq!(
        hole,
        vec![4, 5, 6, 7],
        "the face's own hole is the island's"
    );
}

/// The suite's box-with-box cases, operands as the adapter builds them, each
/// through ∪, ∩ both ways and ∖ both ways: every result certified, and the
/// suite's volume identities B3, B4 and B5 hold against the operands' exact
/// volumes, to the tolerance band over the operands' area. Volumes are the
/// exact polyhedral ones (the kernel's mass properties refuse an inertia
/// tensor far from the origin, for the operands as well).
#[test]
fn suite_box_cases() {
    use planar_suite_cases::{Placed, CASES};
    fn place(m: &mut BRepModel, p: &Placed) -> SolidId {
        let id = solid_of(
            TopologyBuilder::new(m)
                .create_box_3d(p.size[0], p.size[1], p.size[2])
                .unwrap_or_else(|e| panic!("box: {e:?}")),
        );
        let v = |a: [f64; 3]| Vector3::new(a[0], a[1], a[2]);
        let frame = Matrix4::from_cols(v(p.x), v(p.y), v(p.z), v(p.origin));
        let corner = Matrix4::from_translation(&Vector3::new(
            p.size[0] / 2.0,
            p.size[1] / 2.0,
            p.size[2] / 2.0,
        ));
        transform_solid(m, id, frame * corner, TransformOptions::default())
            .unwrap_or_else(|e| panic!("placing: {e:?}"));
        id
    }
    let mut failures: Vec<String> = Vec::new();
    let mut failed_cases = std::collections::BTreeSet::new();
    for case in CASES {
        let va = case.a.size.iter().product::<f64>();
        let vb = case.b.size.iter().product::<f64>();
        let measure = |first: &Placed, second: &Placed, op: BooleanOp| -> Result<f64, String> {
            let mut m = BRepModel::new();
            let x = place(&mut m, first);
            let y = place(&mut m, second);
            match run(&mut m, x, y, op) {
                Ok(id) => {
                    let bad = certificate_failures(&mut m, id);
                    if !bad.is_empty() {
                        return Err(format!("{op:?}: certificate {bad:?}"));
                    }
                    polyhedral_volume(&m, id).ok_or_else(|| format!("{op:?}: not measured"))
                }
                Err(GeneralBooleanError::EmptyResult) => Ok(0.0),
                Err(e) => Err(format!("{op:?}: {e}")),
            }
        };
        let got = (|| -> Result<(f64, f64, f64, f64, f64), String> {
            Ok((
                measure(&case.a, &case.b, Union)?,
                measure(&case.a, &case.b, Inter)?,
                measure(&case.b, &case.a, Inter)?,
                measure(&case.a, &case.b, Diff)?,
                measure(&case.b, &case.a, Diff)?,
            ))
        })();
        let (u, i, i2, d1, d2) = match got {
            Ok(x) => x,
            Err(e) => {
                failures.push(format!("{} {}: {e}", case.test, case.id));
                failed_cases.insert(case.id);
                continue;
            }
        };
        let area = |p: &Placed| {
            let [x, y, z] = p.size;
            2.0 * (x * y + y * z + z * x)
        };
        // Faces within the band (ten tolerances) of each other are one
        // face, so a result may differ by that band over the operands'
        // area: the suite's own volume bound, `10·area·ε + 1e-9·volume`.
        let band = suite_volume_bound(area(&case.a) + area(&case.b), va + vb);
        for (name, off) in [
            ("B3", u + i - va - vb),
            ("B4 a", d1 + i - va),
            ("B4 b", d2 + i - vb),
            ("B5", i - i2),
        ] {
            if off.abs() > band {
                failures.push(format!(
                    "{} {}: {name} off by {off:e} (band {band:e})",
                    case.test, case.id
                ));
                failed_cases.insert(case.id);
            }
        }
    }
    let fixed = CASES
        .iter()
        .filter(|c| c.failed_b4 && !failed_cases.contains(c.id))
        .count();
    let b4 = CASES.iter().filter(|c| c.failed_b4).count();
    eprintln!(
        "suite box cases: {} of {} pass; {fixed} of the {b4} that failed in run b4 pass",
        CASES.len() - failed_cases.len(),
        CASES.len()
    );
    // Every case passes: a case that starts failing is a regression.
    const KNOWN: [&str; 0] = [];
    for f in &failures {
        eprintln!("FAIL {f}");
    }
    let unexpected: Vec<&String> = failures
        .iter()
        .filter(|f| !KNOWN.iter().any(|k| f.contains(k)))
        .collect();
    let now_pass: Vec<&&str> = KNOWN
        .iter()
        .filter(|k| !failed_cases.contains(**k))
        .collect();
    assert!(
        unexpected.is_empty() && now_pass.is_empty(),
        "{} of {} suite cases fail; unexpected:\n{}\nknown failures that now pass (remove them): {now_pass:?}",
        failed_cases.len(),
        CASES.len(),
        unexpected.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n")
    );
}

/// Coplanar tops whose boundaries part by a hair: B's side stands 1.5e-7
/// inside A's, within the band, so the two sides are one face and B's top
/// cuts no sliver from A's (the union is one block, and A ∖ B is A
/// whole); 1e-5 inside, past the band, A's top is cut into a sliver lying
/// in B's top, On the same: the union keeps one copy and merges it into one
/// top, and A ∖ B keeps the slab.
#[test]
fn a_coplanar_sliver_inside_its_partner_is_on_it() {
    let a: Bx = ([0.0, 0.0, 0.0], [4.0, 3.0, 2.0]);
    for (hair, kept) in [(1.5e-7, 0.0), (1e-5, 1e-5)] {
        let b: Bx = ([4.0 - hair, 0.0, 0.0], [2.0 + hair, 3.0, 2.0]);
        for (k, pose) in POSES.iter().enumerate() {
            check(
                pose,
                k,
                &a,
                &b,
                Union,
                Some(want(6.0 * 3.0 * 2.0, 6, 1)),
                &format!("hair {hair}: a ∪ b"),
            );
            check(
                pose,
                k,
                &a,
                &b,
                Diff,
                Some(want((4.0 - kept) * 3.0 * 2.0, 6, 1)),
                &format!("hair {hair}: a ∖ b"),
            );
        }
    }
}

/// The arrangement, reached without the snap (which makes faces a hair apart
/// one before it), still settles a coplanar strip thinner than the
/// tolerance: the strip where two coplanar faces overlap by 1.5e-7 lies
/// within the tolerance of the partner's edge, and is on the partner, the
/// side the cuts along that edge leave it on. The snap refuses a move its
/// guards do not admit, and such a pair then reaches the arrangement as is.
#[test]
fn a_coplanar_strip_thinner_than_the_tolerance_is_on_its_partner() {
    let a: Bx = ([0.0, 0.0, 0.0], [4.0, 3.0, 2.0]);
    let b: Bx = ([4.0 - 1.5e-7, 0.0, 0.0], [2.0 + 1.5e-7, 3.0, 2.0]);
    for (k, pose) in POSES.iter().enumerate() {
        let mut m = BRepModel::new();
        let x = boxed(&mut m, pose, a.0, a.1);
        let y = boxed(&mut m, pose, b.0, b.1);
        for op in [Union, Inter, Diff] {
            let reports = probe_arrange::face_reports(&m, x, y, op)
                .unwrap_or_else(|e| panic!("pose {k} {op:?}: {e}"));
            let mut strips = 0;
            for r in &reports {
                for (reg, class) in r.regions.iter().zip(&r.classes) {
                    let area: f64 = reg.iter().map(|lp| shoelace(lp)).sum();
                    if area.abs() < 1e-5 {
                        strips += 1;
                        assert_eq!(
                            *class, "on-same",
                            "pose {k} {op:?}: side {} face {} strip of area {area}",
                            r.side, r.face
                        );
                    }
                }
            }
            // The four faces each box shares a plane with the other's, on
            // both sides.
            assert_eq!(strips, 8, "pose {k} {op:?}: strips found");
        }
    }
}

/// The snap writes to the second operand before the pipeline runs; a
/// refusal after it leaves the operand where it was. Two boxes a hair apart
/// have no common volume: their intersection is refused as empty after the
/// snap has moved the second box's face onto the first's.
#[test]
fn a_refusal_after_the_snap_leaves_the_second_operand_where_it_was() {
    let a: Bx = ([0.0, 0.0, 0.0], [4.0, 3.0, 2.0]);
    let b: Bx = ([4.0 + 1.5e-7, 0.5, 0.5], [2.0, 2.0, 1.0]);
    for (k, pose) in POSES.iter().enumerate() {
        let mut m = BRepModel::new();
        let x = boxed(&mut m, pose, a.0, a.1);
        let y = boxed(&mut m, pose, b.0, b.1);
        let before: Vec<_> = m.vertices.iter().map(|(id, v)| (id, v.point())).collect();
        let r = run(&mut m, x, y, Inter);
        assert!(
            matches!(r, Err(GeneralBooleanError::EmptyResult)),
            "pose {k}: want EmptyResult, got {r:?}"
        );
        let after: Vec<_> = m.vertices.iter().map(|(id, v)| (id, v.point())).collect();
        assert_eq!(before, after, "pose {k}: every vertex where it was");
        assert!(m.solids.get(x).is_some() && m.solids.get(y).is_some());
    }
}

/// A cut that ends inside the face, where nothing else does (a contact the
/// other solid only touches the face along), bounds no region: the face
/// stays one region, its loop without the slit.
#[test]
fn a_cut_with_a_dead_end_bounds_nothing() {
    let pts = [
        (0.0, 0.0),
        (4.0, 0.0),
        (4.0, 4.0),
        (0.0, 4.0),
        (2.0, 1.0),
        (3.0, 2.0),
    ];
    let boundary = vec![vec![0, 1, 2, 3]];
    let regions = probe_arrange::arrange_polygon(&pts, &boundary, &[(0, 4), (4, 5)])
        .unwrap_or_else(|e| panic!("arrange: {e}"));
    assert_eq!(regions, vec![vec![vec![0, 1, 2, 3]]], "{regions:?}");
}

// ---------------------------------------------------------------------
// The suite's tolerance families, judged as the suite judges them.
// ---------------------------------------------------------------------

/// The suite's tolerance (`run::TOLERANCE`), at which a case passes or fails.
const SUITE_EPS: f64 = 1e-7;

/// What the suite keeps of a result: its volume, area and the adapter's
/// `check` issues (an unmeasurable solid is an issue too, and NaN).
#[derive(Clone, Debug)]
struct Measured {
    volume: f64,
    area: f64,
    issues: Vec<String>,
}

/// A result as the adapter hands it back: a solid, or the empty solid.
#[derive(Clone, Copy, Debug)]
enum Res {
    Solid(SolidId),
    Empty,
}

/// One case of the families: its operands built as the adapter builds
/// them, every operation the suite runs, and every clause the suite judges
/// that the adapter offers.
struct SuiteCase<'c> {
    case: &'c planar_tolerance_cases::Case,
    m: BRepModel,
    a: SolidId,
    b: SolidId,
}

/// The adapter's box: built about the origin, its corner moved to the
/// origin, then onto the frame.
fn place_suite_box(m: &mut BRepModel, b: &planar_tolerance_cases::Bx) -> SolidId {
    let id = solid_of(
        TopologyBuilder::new(m)
            .create_box_3d(b.size[0], b.size[1], b.size[2])
            .unwrap_or_else(|e| panic!("box: {e:?}")),
    );
    let v = |a: [f64; 3]| Vector3::new(a[0], a[1], a[2]);
    let frame = Matrix4::from_cols(v(b.x), v(b.y), v(b.z), v(b.origin));
    let corner = Matrix4::from_translation(&Vector3::new(
        b.size[0] / 2.0,
        b.size[1] / 2.0,
        b.size[2] / 2.0,
    ));
    transform_solid(m, id, frame * corner, TransformOptions::default())
        .unwrap_or_else(|e| panic!("placing: {e:?}"));
    id
}

/// `a` and `b` of a case (or of its moved copy): `a` a box, or a block less
/// its pocket by the general boolean, as the adapter makes it.
fn suite_operands(
    m: &mut BRepModel,
    boxes: &[planar_tolerance_cases::Bx],
) -> Result<(SolidId, SolidId), String> {
    let last = boxes.len() - 1;
    let a = if last == 2 {
        let block = place_suite_box(m, &boxes[0]);
        let pocket = place_suite_box(m, &boxes[1]);
        run(m, block, pocket, Diff).map_err(|e| format!("making a: {e}"))?
    } else {
        place_suite_box(m, &boxes[0])
    };
    let b = place_suite_box(m, &boxes[last]);
    Ok((a, b))
}

/// Whether `p` lies in the box (its closed set).
fn in_suite_box(b: &planar_tolerance_cases::Bx, p: [f64; 3]) -> bool {
    let d = [p[0] - b.origin[0], p[1] - b.origin[1], p[2] - b.origin[2]];
    let dot = |u: [f64; 3]| d[0] * u[0] + d[1] * u[1] + d[2] * u[2];
    let l = [dot(b.x), dot(b.y), dot(b.z)];
    (0..3).all(|k| l[k] >= 0.0 && l[k] <= b.size[k])
}

/// The suite's world box round a box: its eight corners' bounds.
fn suite_bounds(b: &planar_tolerance_cases::Bx) -> ([f64; 3], [f64; 3]) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for i in 0..8 {
        let l = [
            if i & 1 == 0 { 0.0 } else { b.size[0] },
            if i & 2 == 0 { 0.0 } else { b.size[1] },
            if i & 4 == 0 { 0.0 } else { b.size[2] },
        ];
        for k in 0..3 {
            let w = b.origin[k] + l[0] * b.x[k] + l[1] * b.y[k] + l[2] * b.z[k];
            lo[k] = lo[k].min(w);
            hi[k] = hi[k].max(w);
        }
    }
    (lo, hi)
}

/// The suite's sample of a box: the first `n` points of the Halton sequence
/// in bases 2, 3 and 5, shifted (`oracle::samples`).
fn suite_samples((lo, hi): ([f64; 3], [f64; 3]), n: u64) -> Vec<[f64; 3]> {
    fn radical_inverse(mut i: u64, base: u64) -> f64 {
        let (mut f, mut r) = (1.0, 0.0);
        while i > 0 {
            f /= base as f64;
            r += f * (i % base) as f64;
            i /= base;
        }
        r
    }
    const SHIFT: [f64; 3] = [
        0.414_213_562_373_095,
        0.732_050_807_568_877,
        0.236_067_977_499_790,
    ];
    (1..=n)
        .map(|i| {
            let u = [
                (radical_inverse(i, 2) + SHIFT[0]).fract(),
                (radical_inverse(i, 3) + SHIFT[1]).fract(),
                (radical_inverse(i, 5) + SHIFT[2]).fract(),
            ];
            [0, 1, 2].map(|k| lo[k] + (hi[k] - lo[k]) * u[k])
        })
        .collect()
}

/// The suite's `near_boundary`: a probe 1.2 · `band` toward each of a
/// cube's 26 directions lands on the other side.
fn suite_near_boundary(holds: &dyn Fn([f64; 3]) -> bool, p: [f64; 3], band: f64) -> bool {
    let side = holds(p);
    let r = 1.2 * band;
    (0..27).filter(|&i| i != 13).any(|i| {
        let d = [i % 3, i / 3 % 3, i / 9].map(|k| k as f64 - 1.0);
        let s = r / (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        holds([p[0] + d[0] * s, p[1] + d[1] * s, p[2] + d[2] * s]) != side
    })
}

/// The suite's volume bound: `10·area·ε` plus `1e-9·volume`.
fn suite_volume_bound(area: f64, volume: f64) -> f64 {
    10.0 * area * SUITE_EPS + 1e-9 * volume.abs()
}

/// The suite's area bound for a solid of `volume`.
fn suite_area_bound_of(area: f64, volume: f64) -> f64 {
    let slope = if volume > 0.0 {
        10.0 * area * area / volume
    } else {
        0.0
    };
    slope * SUITE_EPS + 1e-6 * area.abs() + 1e-9
}

/// What the case states exactly (the suite's generator, again): the
/// intersection's volume and area, whether it is small (held to its own
/// size), and the points each result must hold or leave, and the points of
/// the intersection's boundary with their outward directions.
#[derive(Default)]
struct Stated {
    volume: Option<f64>,
    area: Option<f64>,
    small: bool,
    /// (result: 0 a∖b, 1 b∖a, 2 a∩b; point).
    clear: Vec<(usize, [f64; 3])>,
    across: Vec<([f64; 3], [f64; 3])>,
}

impl<'c> SuiteCase<'c> {
    fn new(case: &'c planar_tolerance_cases::Case) -> Result<SuiteCase<'c>, String> {
        let mut m = BRepModel::new();
        let (a, b) = suite_operands(&mut m, case.operands)?;
        Ok(SuiteCase { case, m, a, b })
    }

    /// Whether `p` lies in the exact `a` (a box, or the block less its
    /// pocket, as the suite's oracle reads a difference) and `b`.
    fn exact_a(&self, p: [f64; 3]) -> bool {
        let o = self.case.operands;
        if o.len() == 3 {
            in_suite_box(&o[0], p) && !in_suite_box(&o[1], p)
        } else {
            in_suite_box(&o[0], p)
        }
    }

    fn exact_b(&self, p: [f64; 3]) -> bool {
        in_suite_box(&self.case.operands[self.case.operands.len() - 1], p)
    }

    fn stated(&self) -> Stated {
        let o = self.case.operands;
        let mut st = Stated::default();
        let identity = |b: &planar_tolerance_cases::Bx| {
            b.x == [1.0, 0.0, 0.0] && b.y == [0.0, 1.0, 0.0] && b.z == [0.0, 0.0, 1.0]
        };
        if self.case.key {
            let (pocket, key) = (&o[1], &o[2]);
            let d = [0, 1, 2].map(|k| key.origin[k] - pocket.origin[k]);
            let raw = d[0] * pocket.x[0] + d[1] * pocket.x[1] + d[2] * pocket.x[2];
            // The key's move across its pocket, one of the suite's moves.
            let s = [0.0, 1.0, 1.6, 5.0, 20.0, 500.0]
                .map(|t| t * SUITE_EPS)
                .into_iter()
                .min_by(|x, y| (x - raw).abs().total_cmp(&(y - raw).abs()))
                .unwrap_or(raw);
            let kept = s > 0.0 && s > 10.0 * SUITE_EPS;
            let across_band = s > 40.0 * SUITE_EPS;
            st.volume = Some(12.0 * s);
            st.area = kept.then_some(24.0 + 14.0 * s);
            st.small = across_band;
            // Points in the pocket's frame g, whose origin is the block's.
            let at = |l: [f64; 3]| {
                [0, 1, 2].map(|k| {
                    pocket.origin[k]
                        + (l[0] + 2.0) * pocket.x[k]
                        + (l[1] + 2.0) * pocket.y[k]
                        + (l[2] - 3.0) * pocket.z[k]
                })
            };
            let x = 2.0 + s / 2.0;
            if kept {
                st.across.push((at([x, 0.0, 6.0]), pocket.z));
                st.across.push((at([x, -2.0, 4.5]), pocket.y.map(|v| -v)));
                st.across.push((at([x, 2.0, 4.5]), pocket.y));
            }
            if across_band {
                st.clear.push((2, at([x, -1.0, 4.5])));
                st.clear.push((2, at([x, 1.0, 4.5])));
            }
        } else if identity(&o[0]) && identity(&o[1]) && o[0].origin == [0.0; 3] {
            let s = o[0].size;
            let lo = o[1].origin;
            let hi = [0, 1, 2].map(|k| lo[k] + o[1].size[k]);
            let span = [0, 1, 2].map(|k| hi[k].min(s[k]) - lo[k].max(0.0));
            let (x, y, z) = (span[0], span[1], span[2]);
            st.volume = Some(x * y * z);
            st.area = Some(2.0 * (x * y + y * z + z * x));
            let mid = [0, 1, 2].map(|k| (hi[k].min(s[k]) + lo[k].max(0.0)) / 2.0);
            for k in 0..3 {
                for (face, off) in [(0.0, lo[k]), (s[k], hi[k] - s[k])] {
                    if off.abs() > 40.0 * SUITE_EPS {
                        let mut p = mid;
                        p[k] = face + off / 2.0;
                        let outward = if face == 0.0 { off < 0.0 } else { off > 0.0 };
                        st.clear.push((usize::from(outward), p));
                    }
                }
            }
        }
        st
    }

    /// What the adapter's `check`, `volume` and `area` give for a result.
    fn measure(&mut self, r: Res) -> Measured {
        let Res::Solid(id) = r else {
            return Measured {
                volume: 0.0,
                area: 0.0,
                issues: Vec::new(),
            };
        };
        let mut issues = certificate_failures(&mut self.m, id);
        let (volume, area) = match self.m.mass_properties_for(id) {
            Some(p) => (p.volume, p.surface_area),
            None => {
                issues.push("the engine could not measure this solid".into());
                (f64::NAN, f64::NAN)
            }
        };
        Measured {
            volume,
            area,
            issues,
        }
    }

    /// `op` of copies of `x` and `y`, as the adapter runs every boolean.
    fn op(&mut self, x: SolidId, y: SolidId, op: BooleanOp) -> Result<Res, String> {
        let x = deep_clone_solid(&mut self.m, x, None).map_err(|e| format!("{e:?}"))?;
        let y = deep_clone_solid(&mut self.m, y, None).map_err(|e| format!("{e:?}"))?;
        match run(&mut self.m, x, y, op) {
            Ok(id) => Ok(Res::Solid(id)),
            Err(GeneralBooleanError::EmptyResult) => Ok(Res::Empty),
            Err(e) => Err(e.to_string()),
        }
    }

    /// The adapter's `holds`: in or on.
    fn holds(&self, r: Res, p: [f64; 3]) -> Result<bool, String> {
        Ok(self.side(r, p)? != PointClass::Outside)
    }

    fn side(&self, r: Res, p: [f64; 3]) -> Result<PointClass, String> {
        let Res::Solid(id) = r else {
            return Ok(PointClass::Outside);
        };
        match classify_point(
            &self.m,
            id,
            Point3::new(p[0], p[1], p[2]),
            geometry_engine::math::Tolerance::default().distance(),
        ) {
            PointClass::Undetermined => Err("the engine could not decide a point's side".into()),
            c => Ok(c),
        }
    }

    /// Every clause, as the suite judges this case: `Ok` when it passes,
    /// else what failed or was refused.
    fn judge(mut self) -> Result<(), Vec<String>> {
        let mut bad: Vec<String> = Vec::new();
        let (a, b) = (self.a, self.b);
        let ma = self.measure(Res::Solid(a));
        let mb = self.measure(Res::Solid(b));
        let mut results: Vec<(&str, Option<Res>, Option<Measured>)> = Vec::new();
        for (name, x, y, op) in [
            ("a ∪ b", a, b, Union),
            ("a ∩ b", a, b, Inter),
            ("b ∩ a", b, a, Inter),
            ("a ∖ b", a, b, Diff),
            ("b ∖ a", b, a, Diff),
        ] {
            match self.op(x, y, op) {
                Ok(r) => {
                    let g = self.measure(r);
                    results.push((name, Some(r), Some(g)));
                }
                Err(e) => {
                    bad.push(format!("{name}: refused: {e}"));
                    results.push((name, None, None));
                }
            }
        }
        let moved = {
            let mut mm = BRepModel::new();
            match suite_operands(&mut mm, self.case.moved) {
                Ok((x, y)) => {
                    let mut moved = SuiteCase {
                        case: self.case,
                        m: mm,
                        a: x,
                        b: y,
                    };
                    match moved.op(x, y, Inter) {
                        Ok(r) => Some(moved.measure(r)),
                        Err(e) => {
                            bad.push(format!("moved a ∩ moved b: refused: {e}"));
                            None
                        }
                    }
                }
                Err(e) => {
                    bad.push(format!("moved operands: refused: {e}"));
                    None
                }
            }
        };
        let again = match self.op(a, b, Inter) {
            Ok(r) => Some(self.measure(r)),
            Err(e) => {
                bad.push(format!("a ∩ b again: refused: {e}"));
                None
            }
        };
        let get = |n: &str| results.iter().find(|r| r.0 == n).and_then(|r| r.2.clone());
        let res = |n: &str| results.iter().find(|r| r.0 == n).and_then(|r| r.1);
        // B1: every result valid, the operands among them.
        for (name, g) in [("a", Some(ma.clone())), ("b", Some(mb.clone()))]
            .into_iter()
            .chain(results.iter().map(|r| (r.0, r.2.clone())))
        {
            if let Some(g) = g {
                if !g.issues.is_empty() {
                    bad.push(format!("B1 {name}: {:?}", g.issues));
                }
            }
        }
        let vb = suite_volume_bound(ma.area + mb.area, ma.volume + mb.volume);
        let near = |got: f64, want: f64, bound: f64| (got - want).abs() <= bound;
        // B0: a primitive operand is its closed form.
        let o = self.case.operands;
        let mut prims = vec![("b", &mb, &o[o.len() - 1])];
        if o.len() == 2 {
            prims.push(("a", &ma, &o[0]));
        }
        for (name, g, bx) in prims {
            let [x, y, z] = bx.size;
            let (v, s) = (x * y * z, 2.0 * (x * y + y * z + z * x));
            if !(near(g.volume, v, vb) && near(g.area, s, 1e-6 * s + 1e-9)) {
                bad.push(format!(
                    "B0 {name}: {} {} against {v} {s}",
                    g.volume, g.area
                ));
            }
        }
        let st = self.stated();
        let (u, i, ib, dab, dba) = (
            get("a ∪ b"),
            get("a ∩ b"),
            get("b ∩ a"),
            get("a ∖ b"),
            get("b ∖ a"),
        );
        // B2: the closed forms.
        if let (Some(i), Some(want)) = (&i, st.volume) {
            let own = match (st.small, st.area) {
                (true, Some(area)) => suite_volume_bound(area, want),
                _ => vb,
            };
            if !near(i.volume, want, own) {
                bad.push(format!("B2 volume {} against {want}", i.volume));
            }
        }
        if let (Some(i), Some(want)) = (&i, st.area) {
            let v = st.volume.unwrap_or(i.volume);
            if !near(i.area, want, suite_area_bound_of(want, v)) {
                bad.push(format!("B2 area {} against {want}", i.area));
            }
        }
        // B3, B4, B5: the volume identities; B6 moved; B20 again.
        if let (Some(u), Some(i)) = (&u, &i) {
            let d = u.volume + i.volume - ma.volume - mb.volume;
            if !(d.abs() <= vb) {
                bad.push(format!("B3 {d:e}"));
            }
        }
        if let (Some(d1), Some(d2), Some(i)) = (&dab, &dba, &i) {
            for (n, e) in [
                ("a", d1.volume + i.volume - ma.volume),
                ("b", d2.volume + i.volume - mb.volume),
            ] {
                if !(e.abs() <= vb) {
                    bad.push(format!("B4 {n} {e:e}"));
                }
            }
        }
        if let (Some(i), Some(ib)) = (&i, &ib) {
            if !((i.volume - ib.volume).abs() <= vb) {
                bad.push(format!("B5 {:e}", i.volume - ib.volume));
            }
        }
        if let (Some(i), Some(im)) = (&i, &moved) {
            if !((im.volume - i.volume).abs() <= vb) {
                bad.push(format!("B6 {:e}", im.volume - i.volume));
            }
        }
        if let (Some(i), Some(g)) = (&i, &again) {
            if i.volume.to_bits() != g.volume.to_bits() || i.area.to_bits() != g.area.to_bits() {
                bad.push("B20 the intersection twice differs".into());
            }
        }
        // B9: the suite's sample of the exact intersection, placed by the
        // kernel's intersection; at most one point wrong away from the
        // boundary.
        let (ba, bb) = (suite_bounds(&o[0]), suite_bounds(&o[o.len() - 1]));
        let lo = [0, 1, 2].map(|k| ba.0[k].max(bb.0[k]));
        let hi = [0, 1, 2].map(|k| ba.1[k].min(bb.1[k]));
        let exact_i = |p: [f64; 3]| self.exact_a(p) && self.exact_b(p);
        if let Some(r) = res("a ∩ b") {
            if (0..3).all(|k| hi[k] > lo[k]) {
                let mut off = 0;
                let mut undecided = None;
                for p in suite_samples((lo, hi), 4096) {
                    match self.holds(r, p) {
                        Ok(g) => {
                            if g != exact_i(p)
                                && !suite_near_boundary(&exact_i, p, 10.0 * SUITE_EPS)
                            {
                                off += 1;
                            }
                        }
                        Err(e) => {
                            undecided = Some(e);
                            break;
                        }
                    }
                }
                if let Some(e) = undecided {
                    bad.push(format!("B9 {e}"));
                } else if off > 1 {
                    bad.push(format!("B9 {off} sample points placed wrongly"));
                }
            }
        }
        // B9: marked points clear of the boundary; B41: points of the
        // intersection's boundary, "on", or right a tolerance either side.
        for &(which, p) in &st.clear {
            let (name, exact): (&str, Box<dyn Fn([f64; 3]) -> bool + '_>) = match which {
                0 => ("a ∖ b", Box::new(|q| self.exact_a(q) && !self.exact_b(q))),
                1 => ("b ∖ a", Box::new(|q| self.exact_b(q) && !self.exact_a(q))),
                _ => ("a ∩ b", Box::new(exact_i)),
            };
            if let Some(r) = res(name) {
                match self.holds(r, p) {
                    Ok(g) if g == exact(p) => {}
                    Ok(_) => bad.push(format!("B9 {name}: marked point {p:?} placed wrongly")),
                    Err(e) => bad.push(format!("B9 {name}: {e}")),
                }
            }
        }
        if let Some(r) = res("a ∩ b") {
            for &(p, u) in &st.across {
                let held = match self.side(r, p) {
                    Ok(PointClass::On) => true,
                    Ok(_) => [-1.0, 1.0].iter().all(|&sg| {
                        let q = [0, 1, 2].map(|k| p[k] + sg * SUITE_EPS * u[k]);
                        match self.side(r, q) {
                            Ok(PointClass::On) => true,
                            Ok(c) => (c == PointClass::Inside) == exact_i(q),
                            Err(_) => false,
                        }
                    }),
                    Err(_) => false,
                };
                if !held {
                    bad.push(format!("B41 boundary point {p:?} not held"));
                }
            }
        }
        if bad.is_empty() {
            Ok(())
        } else {
            Err(bad)
        }
    }
}

/// The suite case `id` of the tolerance families, judged.
fn suite_tolerance_case(id: &str) -> Result<(), Vec<String>> {
    let case = planar_tolerance_cases::CASES
        .iter()
        .find(|c| c.id.ends_with(id))
        .unwrap_or_else(|| panic!("no case {id}"));
    SuiteCase::new(case).map_err(|e| vec![e])?.judge()
}

fn expect_suite_pass(ids: &[&str]) {
    let failed: Vec<String> = ids
        .iter()
        .filter_map(|id| {
            suite_tolerance_case(id)
                .err()
                .map(|e| format!("{id}: {e:?}"))
        })
        .collect();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// Boxes whose faces lie a hair apart, within the band of ten tolerances
/// where the suite lets the sliver between them go: each pair is one face,
/// and every result is a valid solid. Faces 1e-7 to 1e-6 apart leave
/// slivers thinner than the model's own identity tolerance (1e-6), which
/// its B-rep validation and certificate mesh cannot see; kept, every case
/// here failed the certificate.
#[test]
fn faces_a_hair_apart_within_the_band_are_one_face() {
    expect_suite_pass(&[
        "df79b51042a3b106",
        "1b5129f9e2322b1e",
        "e45604da1386107a",
        "f39d997a8737569e",
        "2e8f83e05d062ab2",
        "84c5e4c9121886cf",
        "40bfd7ea56d0e008",
    ]);
}

/// A key moved across its pocket by 1, 1.6 and 5 tolerances, inside the
/// band: it fills the pocket, and every result is valid.
#[test]
fn a_key_moved_within_the_band_fills_its_pocket() {
    expect_suite_pass(&[
        "c07da60a10d4f2fd",
        "a0b1d83f7e9e588d",
        "f10b05f2a43ed1fe",
        "288a8a06f67a4c8c",
        "90c645af6ddcb68e",
        "448d169d78057710",
    ]);
}

/// A box and a copy turned about its centre by 1e-7 rad: every face of the
/// copy lies within the band of the box's, so the copy is the box.
#[test]
fn a_copy_turned_within_the_band_is_the_box() {
    expect_suite_pass(&[
        "3b088d2e791e5fbe",
        "a0bf629dc465435a",
        "875d0fb2226c5db7",
        "24f9aa4cd1fcfdcf",
        "012d904f061589bf",
        "6d63fa2bf6efe636",
    ]);
}

/// A box and a copy turned about its centre by about 1e-6 rad: each face of
/// the copy crosses the box's at that angle, within 3-9e-6 of it, leaving
/// wedges that taper to nothing at the crossing, which no resolution holds
/// whole. Each pair is one face, as the kernel unifies planes within
/// `τ_coincide`, and every result is valid (the suite states nothing more
/// for a turned copy). Kept, each case failed the certificate or was
/// refused in sewing.
#[test]
fn a_copy_turned_a_microradian_is_the_box() {
    expect_suite_pass(&["5151dfb5f8554325", "947cdf59f08c2dbe", "ba411e3bef0c4d0c"]);
}

/// Every case of the suite's two tolerance families, judged on every
/// clause the suite asks of them (B0 to B6, B9, B20, B41), as the suite
/// judges: the cases that fail here are the cases that fail in the suite.
#[test]
fn suite_tolerance_cases() {
    let mut failed: Vec<(&str, Vec<String>)> = Vec::new();
    for case in planar_tolerance_cases::CASES {
        let r = SuiteCase::new(case)
            .map_err(|e| vec![e])
            .and_then(|c| c.judge());
        if let Err(e) = r {
            failed.push((case.id, e));
        }
    }
    for (id, why) in &failed {
        eprintln!("FAIL {id}: {}", why.join(" | "));
    }
    let ids: Vec<&str> = failed.iter().map(|f| f.0).collect();
    eprintln!(
        "suite tolerance cases: {} of {} pass",
        planar_tolerance_cases::CASES.len() - ids.len(),
        planar_tolerance_cases::CASES.len()
    );
    // Known, with its cause: a key moved 2e-6 across its pocket. The suite
    // asks for the 2e-6 sliver (past the band), and the certificate mesh's
    // weld (4e-6) tears it. The old boolean fails it too.
    const KNOWN: [&str; 2] = [
        "key-in-pocket-d174653d6ed70c1b",
        "key-in-pocket-c45eb7508ab023e2",
    ];
    let unexpected: Vec<&&str> = ids.iter().filter(|i| !KNOWN.contains(i)).collect();
    let now_pass: Vec<&&str> = KNOWN.iter().filter(|k| !ids.contains(k)).collect();
    assert!(
        unexpected.is_empty() && now_pass.is_empty(),
        "unexpected failures {unexpected:?}; known failures that now pass {now_pass:?}"
    );
}

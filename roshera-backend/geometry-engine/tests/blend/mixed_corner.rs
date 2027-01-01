// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Fillets where convex and concave edges meet at one vertex.
//!
//! The main body is the box [-4, 4]^3 less three quadrant prisms: at the origin
//! three convex edges (+x, +y, +z) and three concave ones (-x, -y, -z) meet,
//! turn about. The expected figures come from outside the kernel: 25-digit
//! integration of the shape worked out by hand (the void ball rolling on two
//! convex fillets, and resting on three), checked against the shape's definition
//! by random points.

use super::coaxial_rims::least_named;
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::diagnostics::{BlendFailure, VertexBlendUnsupportedReason};
use geometry_engine::operations::fillet::{
    fillet_edges_reported, FilletOptions, FilletReport, FilletType, PropagationMode,
};
use geometry_engine::operations::mixed_corner::MixedCornerShape;
use geometry_engine::operations::transform::{translate, TransformOptions};
use geometry_engine::operations::{OperationError, OperationResult};
use geometry_engine::primitives::curve::{Line, ParameterRange};
use geometry_engine::primitives::edge::{Edge, EdgeId, EdgeOrientation};
use geometry_engine::primitives::face::{Face, FaceId, FaceOrientation};
use geometry_engine::primitives::r#loop::{Loop, LoopType};
use geometry_engine::primitives::shell::{Shell, ShellType};
use geometry_engine::primitives::solid::{Solid, SolidId};
use geometry_engine::primitives::surface::{Plane, SurfaceType};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use std::collections::HashMap;

pub(super) const HOLLOW: MixedCornerShape = MixedCornerShape::Hollow;
pub(super) const RAISED: MixedCornerShape = MixedCornerShape::Raised;

pub(super) fn boxed(m: &mut BRepModel, lo: [f64; 3], hi: [f64; 3]) -> SolidId {
    let GeometryId::Solid(s) = TopologyBuilder::new(m)
        .create_box_3d(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2])
        .unwrap()
    else {
        panic!("a box is a solid")
    };
    for (i, d) in [Vector3::X, Vector3::Y, Vector3::Z].iter().enumerate() {
        let c = 0.5 * (hi[i] + lo[i]);
        if c != 0.0 {
            translate(m, vec![s], *d, c, TransformOptions::default()).unwrap();
        }
    }
    s
}

pub(super) fn less(m: &mut BRepModel, a: SolidId, lo: [f64; 3], hi: [f64; 3]) -> SolidId {
    let b = boxed(m, lo, hi);
    boolean_operation(m, a, b, BooleanOp::Difference, BooleanOptions::default()).unwrap()
}

/// Three convex and three concave edges at the origin.
pub(super) fn stepped(m: &mut BRepModel) -> SolidId {
    let mut s = boxed(m, [-4.0; 3], [4.0; 3]);
    for lo in [[0.0, 0.0, -4.0], [0.0, -4.0, 0.0], [-4.0, 0.0, 0.0]] {
        s = less(m, s, lo, [4.0; 3]);
    }
    s
}

fn faces_of(m: &BRepModel, s: SolidId) -> Vec<FaceId> {
    let shells = m.solids.get(s).unwrap().all_shells().into_iter();
    shells
        .flat_map(|s| m.shells.get(s).unwrap().faces.clone())
        .collect()
}

/// Each edge of the solid with the faces on it.
pub(super) fn edges_of(m: &BRepModel, s: SolidId) -> HashMap<EdgeId, Vec<FaceId>> {
    let mut out: HashMap<EdgeId, Vec<FaceId>> = HashMap::new();
    for f in faces_of(m, s) {
        for l in m.faces.get(f).unwrap().all_loops() {
            for &e in &m.loops.get(l).unwrap().edges {
                out.entry(e).or_default().push(f);
            }
        }
    }
    out
}

pub(super) fn position(m: &BRepModel, v: u32) -> Vector3 {
    let p = m.vertices.get(v).unwrap().position;
    Vector3::new(p[0], p[1], p[2])
}

/// The edges at `at`, with their directions away from it.
pub(super) fn edges_at(m: &BRepModel, s: SolidId, at: Vector3) -> Vec<(EdgeId, Vector3)> {
    let mut out = Vec::new();
    for e in edges_of(m, s).into_keys() {
        let ed = m.edges.get(e).unwrap();
        let (a, b) = (position(m, ed.start_vertex), position(m, ed.end_vertex));
        if (a - at).magnitude() < 1e-9 {
            out.push((e, (b - a).normalize().unwrap()));
        } else if (b - at).magnitude() < 1e-9 {
            out.push((e, (a - b).normalize().unwrap()));
        }
    }
    out.sort_unstable_by_key(|e| e.0);
    out
}

pub(super) fn ids(e: &[(EdgeId, Vector3)]) -> Vec<EdgeId> {
    e.iter().map(|e| e.0).collect()
}

/// `convex` on the edges running to positive coordinates, `concave` on others.
pub(super) fn by_kind(e: &[(EdgeId, Vector3)], convex: f64, concave: f64) -> FilletType {
    if convex == concave {
        return FilletType::Constant(convex);
    }
    FilletType::PerEdgeConstant(
        e.iter()
            .map(|(e, d)| {
                (
                    *e,
                    if d.x + d.y + d.z > 0.0 {
                        convex
                    } else {
                        concave
                    },
                )
            })
            .collect(),
    )
}

/// Why a blend was refused goes with a failing test's output.
pub(super) fn say_why() {
    let asked = std::env::var("RUST_LOG").unwrap_or("geometry_engine::blend=debug".into());
    let log = tracing_subscriber::fmt().with_env_filter(asked);
    // Set once for all the tests of the program.
    let _ = log.with_test_writer().try_init();
}

pub(super) fn options(kind: FilletType, shape: MixedCornerShape) -> FilletOptions {
    say_why();
    FilletOptions {
        fillet_type: kind,
        radius: 1.0,
        propagation: PropagationMode::None,
        mixed_corner: shape,
        ..Default::default()
    }
}

pub(super) fn fillet(
    m: &mut BRepModel,
    s: SolidId,
    e: Vec<EdgeId>,
    kind: FilletType,
    shape: MixedCornerShape,
) -> OperationResult<FilletReport> {
    fillet_edges_reported(m, s, e, options(kind, shape))
}

/// The outward unit normal of a face at a point on it, and how far the point is
/// off the face's surface.
fn normal_at(m: &BRepModel, f: FaceId, p: Point3) -> (Vector3, f64) {
    let face = m.faces.get(f).unwrap();
    let s = m.surfaces.get(face.surface_id).unwrap();
    let (u, v) = s.closest_point(&p, Tolerance::new(1e-10, 1e-10)).unwrap();
    let off = (s.point_at(u, v).unwrap() - p).magnitude();
    (s.normal_at(u, v).unwrap() * face.orientation.sign(), off)
}

fn surface_of(m: &BRepModel, f: FaceId) -> SurfaceType {
    let id = m.faces.get(f).unwrap().surface_id;
    m.surfaces.get(id).unwrap().surface_type()
}

/// The certificate holds, and across every edge that is not on the body's own
/// sides the two faces share their normal all the way along.
pub(super) fn assert_smooth(
    m: &mut BRepModel,
    s: SolidId,
    on_side: &dyn Fn(Vector3) -> bool,
    what: &str,
) {
    assert_smooth_within(m, s, on_side, 2e-9, what);
}

/// As [`assert_smooth`], edges lying on their faces within `off`.
pub(super) fn assert_smooth_within(
    m: &mut BRepModel,
    s: SolidId,
    on_side: &dyn Fn(Vector3) -> bool,
    off: f64,
    what: &str,
) {
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{what}: {c:?}");
    let mut joins = 0;
    for (e, faces) in edges_of(m, s) {
        assert_eq!(faces.len(), 2, "{what}: edge {e} lies on {faces:?}");
        let edge = m.edges.get(e).unwrap();
        let at = |t: f64| edge.evaluate(t, &m.curves).unwrap();
        if on_side(at(0.37)) {
            continue;
        }
        joins += 1;
        for k in 0..=40 {
            let p = at(k as f64 / 40.0);
            let ((a, da), (b, db)) = (normal_at(m, faces[0], p), normal_at(m, faces[1], p));
            assert!(
                da.max(db) < off,
                "{what}: edge {e} is {da:e}, {db:e} off its faces ({:?}) at {p:?}",
                faces.iter().map(|&f| surface_of(m, f)).collect::<Vec<_>>()
            );
            let turn = a.cross(&b).magnitude().atan2(a.dot(&b));
            assert!(turn < 1e-6, "{what}: {turn:e} rad across edge {e} at {p:?}");
        }
    }
    assert!(joins > 0, "{what}: no joins were looked at");
}

/// On a side of the box [-4, 4]^3.
pub(super) fn on_box(p: Vector3) -> bool {
    [p.x, p.y, p.z].iter().any(|c| c.abs() > 4.0 - 1e-6)
}

fn figures(m: &mut BRepModel, s: SolidId) -> (f64, f64) {
    (
        m.calculate_solid_volume(s).unwrap(),
        m.calculate_solid_surface_area(s).unwrap(),
    )
}

fn assert_figures(m: &mut BRepModel, s: SolidId, want: (f64, f64), what: &str) {
    let (v, a) = figures(m, s);
    assert!(
        (v - want.0).abs() < 1e-6 && (a - want.1).abs() < 1e-6,
        "{what}: volume {v}, area {a}; worked out by hand {want:?}"
    );
}

fn count(m: &BRepModel, faces: &[FaceId], t: SurfaceType) -> usize {
    faces.iter().filter(|&&f| surface_of(m, f) == t).count()
}

/// Both shapes, equal and unequal radii, against the figures worked out by hand.
#[test]
fn six_edges_make_both_shapes() {
    // convex radius, concave radius, hollow (volume, area), raised (volume, area)
    let cases = [
        (
            1.0,
            1.0,
            (255.6589837016549, 279.1018705998481),
            (256.3410162983451, 279.1018705998481),
        ),
        (
            0.8,
            1.2,
            (257.7026712363571, 279.5896325981591),
            (258.3769818686828, 279.6668522418036),
        ),
        (
            1.2,
            0.8,
            (253.6230181313172, 278.6367634261114),
            (254.2973287636429, 278.5595437824670),
        ),
    ];
    for (convex, concave, hollow, raised) in cases {
        for (shape, want) in [(HOLLOW, hollow), (RAISED, raised)] {
            let what = format!("{shape:?} {convex}/{concave}");
            let mut m = BRepModel::new();
            let s = stepped(&mut m);
            let e = edges_at(&m, s, Vector3::ZERO);
            assert_eq!(e.len(), 6);
            let r = fillet(&mut m, s, ids(&e), by_kind(&e, convex, concave), shape)
                .unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(r.built_edges.len(), 6, "{what}");
            assert_eq!(count(&m, &r.faces, SurfaceType::Cylinder), 6, "{what}");
            assert_eq!(count(&m, &r.faces, SurfaceType::NURBS), 3, "{what}");
            assert_eq!(count(&m, &r.faces, SurfaceType::Sphere), 1, "{what}");
            assert_smooth(&mut m, s, &on_box, &what);
            assert_figures(&mut m, s, want, &what);
        }
    }
}

/// Leaving the choice out makes the hollow shape.
#[test]
fn hollow_is_the_default() {
    let mut m = BRepModel::new();
    let s = stepped(&mut m);
    let e = ids(&edges_at(&m, s, Vector3::ZERO));
    let o = FilletOptions {
        fillet_type: FilletType::Constant(1.0),
        propagation: PropagationMode::None,
        ..Default::default()
    };
    fillet_edges_reported(&mut m, s, e, o).unwrap();
    assert_figures(&mut m, s, (255.6589837016549, 279.1018705998481), "default");
}

/// The vertex a refusal names, and its reason.
pub(super) fn refused(e: OperationError) -> (u32, String) {
    match e {
        OperationError::BlendFailed(b) => match *b {
            BlendFailure::VertexBlendUnsupported {
                vertex,
                reason: VertexBlendUnsupportedReason::MixedCorner { detail },
                ..
            } => (vertex, detail),
            other => panic!("not a corner refusal: {other}"),
        },
        other => panic!("not a corner refusal: {other}"),
    }
}

pub(super) fn origin_vertex(m: &BRepModel) -> u32 {
    let at = |v: [f64; 3]| v.iter().all(|c| c.abs() < 1e-9);
    m.vertices
        .iter()
        .find(|(id, v)| at(v.position) && m.edges.iter().any(|(_, e)| e.start_vertex == *id))
        .unwrap()
        .0
}

/// Some of the six edges, mixed, as an event from before rounds ran on past a corner:
/// refused by name, nothing changed.
#[test]
fn some_of_the_six_are_refused_naming_the_corner() {
    let mut m = BRepModel::new();
    let s = stepped(&mut m);
    let e = edges_at(&m, s, Vector3::ZERO);
    let before = figures(&mut m, s);
    let counts = (m.vertices.len(), m.edges.len(), m.faces.len());
    let corner = origin_vertex(&m);
    let mut tried = 0;
    for mask in 1u32..63 {
        let some: Vec<_> = (0..6)
            .filter(|i| mask >> i & 1 == 1)
            .map(|i| e[i])
            .collect();
        let up = some.iter().filter(|(_, d)| d.x + d.y + d.z > 0.0).count();
        if up == 0 || up == some.len() {
            continue;
        }
        tried += 1;
        for shape in [HOLLOW, RAISED] {
            let old = FilletOptions {
                ride_rims: false,
                ..options(FilletType::Constant(1.0), shape)
            };
            let err = fillet_edges_reported(&mut m, s, ids(&some), old).unwrap_err();
            let (vertex, why) = refused(err);
            assert_eq!(vertex, corner);
            assert!(why.contains("left sharp"), "{why}");
            assert_eq!((m.vertices.len(), m.edges.len(), m.faces.len()), counts);
        }
    }
    assert_eq!(tried, 48);
    assert_eq!(figures(&mut m, s), before);
}

/// A ball too large for the fillets it must roll over, unequal radii on the
/// edges made last, and edges too short are refused by name.
#[test]
fn what_the_ball_cannot_do_is_refused() {
    let corner_of = |m: &BRepModel| origin_vertex(m);
    let mut m = BRepModel::new();
    let s = stepped(&mut m);
    let e = edges_at(&m, s, Vector3::ZERO);
    let counts = (m.vertices.len(), m.edges.len(), m.faces.len());
    let mut try_it = |kind: FilletType, shape, word: &str| {
        let corner = corner_of(&m);
        let (v, why) = refused(fillet(&mut m, s, ids(&e), kind, shape).unwrap_err());
        assert_eq!(v, corner);
        assert!(why.contains(word), "{why}");
        assert_eq!((m.vertices.len(), m.edges.len(), m.faces.len()), counts);
    };
    // Square corner: the centre's tightest bend is (R + r) / sqrt 2, so the
    // convex radius must exceed (sqrt 2 - 1) times the concave one.
    try_it(by_kind(&e, 0.41, 1.0), HOLLOW, "bend");
    try_it(by_kind(&e, 1.0, 0.41), RAISED, "bend");
    let mut one_off: HashMap<EdgeId, f64> = e.iter().map(|e| (e.0, 1.0)).collect();
    let concave = e.iter().find(|(_, d)| d.x + d.y + d.z < 0.0).unwrap().0;
    one_off.insert(concave, 0.9);
    try_it(FilletType::PerEdgeConstant(one_off), HOLLOW, "one radius");
    try_it(FilletType::Constant(3.9999999), HOLLOW, "too short");
}

/// Just inside the limit the shape is made and is still smooth.
#[test]
fn close_to_the_limit_it_is_still_right() {
    let mut m = BRepModel::new();
    let s = stepped(&mut m);
    let e = edges_at(&m, s, Vector3::ZERO);
    fillet(&mut m, s, ids(&e), by_kind(&e, 0.43, 1.0), HOLLOW).unwrap();
    assert_smooth(&mut m, s, &on_box, "0.43/1");
}

pub(super) fn directions(rays: &[(f64, f64)]) -> Vec<Vector3> {
    rays.iter()
        .map(|&(a, e)| {
            let (a, e) = (a.to_radians(), e.to_radians());
            Vector3::new(a.cos() * e.cos(), a.sin() * e.cos(), e.sin())
        })
        .collect()
}

/// A corner with the given edges, counter-clockwise seen from above, each as
/// (azimuth, elevation) in degrees: the solid under the faces between them,
/// `reach` long along each edge and closed square across it.
pub(super) fn pointed(m: &mut BRepModel, rays: &[(f64, f64)], reach: f64) -> SolidId {
    let n = rays.len();
    let d = directions(rays);
    // Below every end.
    let lowest = d.iter().map(|d| d.z).fold(0.0, f64::min);
    let floor = if lowest > -0.6 { -0.625 } else { lowest - 0.2 } * reach;
    // Where three planes `p . x = h` meet.
    let meet = |p: [(Vector3, f64); 3]| {
        let det = p[0].0.dot(&p[1].0.cross(&p[2].0));
        (p[1].0.cross(&p[2].0) * p[0].1
            + p[2].0.cross(&p[0].0) * p[1].1
            + p[0].0.cross(&p[1].0) * p[2].1)
            * (1.0 / det)
    };
    let mut at = |p: Vector3| m.vertices.add(p.x, p.y, p.z);
    let tip = at(Vector3::ZERO);
    let ends: Vec<u32> = d.iter().map(|&d| at(d * reach)).collect();
    let next = |i: usize| (i + 1) % n;
    let mut above = Vec::new();
    let mut below = Vec::new();
    for i in 0..n {
        let (a, b) = ((d[i], reach), (d[next(i)], reach));
        above.push(at(meet([(d[i].cross(&d[next(i)]), 0.0), a, b])));
        below.push(at(meet([(Vector3::Z, floor), a, b])));
    }
    let mut polygons: Vec<Vec<u32>> = vec![below.iter().rev().copied().collect()];
    for i in 0..n {
        let j = next(i);
        polygons.push(vec![tip, ends[i], above[i], ends[j]]);
        polygons.push(vec![ends[j], above[i], below[i], below[j], above[j]]);
    }
    solid_of(m, &polygons)
}

/// The solid bounded by flat polygons, each counter-clockwise from outside.
pub(super) fn solid_of(m: &mut BRepModel, polygons: &[Vec<u32>]) -> SolidId {
    let mut edges: HashMap<(u32, u32), EdgeId> = HashMap::new();
    let mut shell = Shell::new(0, ShellType::Closed);
    for p in polygons {
        let mut l = Loop::new(0, LoopType::Outer);
        for (i, &a) in p.iter().enumerate() {
            let b = p[(i + 1) % p.len()];
            if let Some(&e) = edges.get(&(b, a)) {
                l.add_edge(e, false);
                continue;
            }
            let c = m
                .curves
                .add(Box::new(Line::new(position(m, a), position(m, b))));
            let range = ParameterRange::new(0.0, 1.0);
            let e = m
                .edges
                .add(Edge::new(0, a, b, c, EdgeOrientation::Forward, range));
            edges.insert((a, b), e);
            l.add_edge(e, true);
        }
        let l = m.loops.add(l);
        // The plane through its widest corner that turns as the whole does.
        let at: Vec<Vector3> = p.iter().map(|&v| position(m, v)).collect();
        let n = at.len();
        let turn = |i: usize| (at[(i + 1) % n] - at[i]).cross(&(at[(i + n - 1) % n] - at[i]));
        let all = (1..n - 1).fold(Vector3::ZERO, |sum, i| {
            sum + (at[i] - at[0]).cross(&(at[i + 1] - at[0]))
        });
        let i = (0..n)
            .max_by(|&i, &j| turn(i).dot(&all).total_cmp(&turn(j).dot(&all)))
            .unwrap();
        let (a, b, c) = (at[(i + n - 1) % n], at[i], at[(i + 1) % n]);
        let s = m
            .surfaces
            .add(Box::new(Plane::from_three_points(a, b, c).unwrap()));
        shell.add_face(m.faces.add(Face::new(0, s, l, FaceOrientation::Forward)));
    }
    let shell = m.shells.add(shell);
    m.solids.add(Solid::new(0, shell))
}

/// General corners: the shape is smooth, closed, and has the volume the shape's
/// definition gives. The figures are from a separate program that rolls a ball
/// over the sharp corner's rounded wedges on a grid; its own error, measured on
/// the square six-edge corner, is what `GRID` allows.
#[test]
fn corners_of_other_angles_and_counts() {
    let mut wrong = Vec::new();
    for &(name, rays, radii, shape, change) in GENERAL {
        let what = format!("{name} {shape:?} {radii:?}");
        let mut m = BRepModel::new();
        let s = pointed(&mut m, rays, 4.0);
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "{what}: the sharp body: {c:?}");
        let before = m.calculate_solid_volume(s).unwrap();
        let e = edges_at(&m, s, Vector3::ZERO);
        let d = directions(rays);
        let radius = |at: Vector3| {
            let i = d.iter().position(|d| (*d - at).magnitude() < 1e-9);
            radii[i.unwrap()]
        };
        let kind = FilletType::PerEdgeConstant(e.iter().map(|&(e, at)| (e, radius(at))).collect());
        if let Err(e) = fillet(&mut m, s, ids(&e), kind, shape) {
            wrong.push(format!("{what}: {e}"));
            continue;
        }
        let on_side = |p: Vector3| p.z < -2.5 + 1e-6 || d.iter().any(|d| p.dot(d) > 4.0 - 1e-6);
        assert_smooth(&mut m, s, &on_side, &what);
        let got = m.calculate_solid_volume(s).unwrap() - before;
        println!("{what}: volume change {got}, by the grid {change}");
        if (got - change).abs() > GRID {
            wrong.push(format!("{what}: {got} for {change}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Name, edges, the radius on each, shape, and the change of volume by the grid.
type General = (
    &'static str,
    &'static [(f64, f64)],
    &'static [f64],
    MixedCornerShape,
    f64,
);
const SADDLE: &[(f64, f64)] = &[(0.0, 30.0), (90.0, -30.0), (180.0, 30.0), (270.0, -30.0)];
const FOUR: &[(f64, f64)] = &[(0.0, 35.0), (80.0, -25.0), (170.0, 25.0), (255.0, -35.0)];
const SIX_UP: &[(f64, f64)] = &[
    (0.0, 30.0),
    (58.0, -25.0),
    (122.0, 30.0),
    (180.0, -27.0),
    (238.0, 32.0),
    (300.0, -25.0),
];
const SIX_DOWN: &[(f64, f64)] = &[
    (0.0, 20.0),
    (58.0, -25.0),
    (122.0, 22.0),
    (180.0, -24.0),
    (237.0, 18.0),
    (300.0, -26.0),
];
pub(super) const GRID: f64 = 1e-3;
const GENERAL: &[General] = &[
    ("four, even", SADDLE, &[1.0; 4], HOLLOW, 0.00672),
    ("four, even", SADDLE, &[0.9, 1.1, 0.9, 1.1], RAISED, 0.11249),
    (
        "four, uneven",
        FOUR,
        &[1.1, 0.9, 1.1, 0.9],
        HOLLOW,
        -0.11777,
    ),
    ("four, uneven", FOUR, &[1.0; 4], RAISED, -0.00568),
    ("six, uneven", SIX_UP, &[1.0; 6], HOLLOW, 0.26992),
    (
        "six, uneven",
        SIX_UP,
        &[0.9, 1.1, 0.9, 1.1, 0.9, 1.1],
        HOLLOW,
        0.89411,
    ),
    ("six, uneven", SIX_DOWN, &[1.0; 6], RAISED, -0.18147),
    (
        "six, uneven",
        SIX_DOWN,
        &[0.9, 1.1, 0.9, 1.1, 0.9, 1.1],
        RAISED,
        0.17540,
    ),
    // Different radii on the edges made first: patches without a closed form.
    (
        "six, uneven",
        SIX_UP,
        &[1.1, 1.0, 0.95, 1.0, 1.2, 1.0],
        HOLLOW,
        -0.00489,
    ),
    (
        "four, uneven",
        FOUR,
        &[1.2, 1.0, 0.9, 1.0],
        HOLLOW,
        -0.01361,
    ),
    ("four, uneven", FOUR, &[1.0, 1.2, 1.0, 0.9], RAISED, 0.06239),
];

/// Three different radii on the edges made first: the patches have no closed
/// form there, and must still be smooth to what is asked of the exact ones.
#[test]
fn three_radii_on_the_edges_made_first() {
    for (shape, change) in [(HOLLOW, -0.45718), (RAISED, 0.45714)] {
        let mut m = BRepModel::new();
        let s = stepped(&mut m);
        let e = edges_at(&m, s, Vector3::ZERO);
        let radii = e.iter().map(|&(e, d)| {
            let made_first = (d.x + d.y + d.z > 0.0) == (shape == HOLLOW);
            let own = 0.9 * d.x.abs() + d.y.abs() + 1.15 * d.z.abs();
            (e, if made_first { own } else { 1.0 })
        });
        let kind = FilletType::PerEdgeConstant(radii.collect());
        fillet(&mut m, s, ids(&e), kind, shape).unwrap();
        assert_smooth(&mut m, s, &on_box, "three radii");
        let got = m.calculate_solid_volume(s).unwrap() - 256.0;
        println!("three radii, {shape:?}: volume change {got}, by the grid {change}");
        assert!((got - change).abs() < GRID, "{shape:?}: {got} for {change}");
    }
}

/// Three edges, two of one kind: the lone one is made first whatever shape is
/// asked for, and the others run over it in a torus. The volume is Pappus's.
#[test]
fn three_edges_take_a_torus() {
    use std::f64::consts::PI;
    // The sliver between two walls and their fillet: area and the distance of
    // its centroid from either wall.
    let area = |r: f64| (1.0 - PI / 4.0) * r * r;
    let off = |r: f64| r - r / (6.0 * (1.0 - PI / 4.0));
    // A box with a quarter cut away for its whole height (one concave edge up, two
    // convex round its top) or its upper half cut to a quarter (one convex, two concave).
    for (convex, concave) in [(1.0, 1.0), (0.7, 1.2), (1.3, 0.6)] {
        for shape in [HOLLOW, RAISED] {
            for lone_concave in [true, false] {
                let what = format!("{convex}/{concave} {shape:?} lone concave {lone_concave}");
                let mut m = BRepModel::new();
                let mut s = boxed(&mut m, [-4.0; 3], [4.0; 3]);
                let corner = if lone_concave {
                    s = less(&mut m, s, [0.0, 0.0, -4.0], [4.0; 3]);
                    Vector3::new(0.0, 0.0, 4.0)
                } else {
                    s = less(&mut m, s, [0.0, -4.0, 0.0], [4.0; 3]);
                    s = less(&mut m, s, [-4.0, 0.0, 0.0], [4.0; 3]);
                    Vector3::ZERO
                };
                let before = m.calculate_solid_volume(s).unwrap();
                let e = edges_at(&m, s, corner);
                assert_eq!(e.len(), 3, "{what}");
                let kind = FilletType::PerEdgeConstant(
                    e.iter()
                        .map(|(e, d)| {
                            let lone = d.z.abs() > 0.5;
                            (
                                *e,
                                if lone == lone_concave {
                                    concave
                                } else {
                                    convex
                                },
                            )
                        })
                        .collect(),
                );
                let r = fillet(&mut m, s, ids(&e), kind, shape)
                    .unwrap_or_else(|e| panic!("{what}: {e}"));
                assert_eq!(count(&m, &r.faces, SurfaceType::Torus), 1, "{what}");
                let (lone, rolled) = if lone_concave {
                    (concave, convex)
                } else {
                    (convex, concave)
                };
                let swept = area(rolled) * (2.0 * (4.0 - lone) + PI / 2.0 * (lone + off(rolled)));
                let change = (area(lone) * if lone_concave { 8.0 } else { 4.0 } - swept)
                    * if lone_concave { 1.0 } else { -1.0 };
                let got = m.calculate_solid_volume(s).unwrap() - before;
                assert!((got - change).abs() < 1e-6, "{what}: {got} for {change}");
                assert_smooth(&mut m, s, &on_box, &what);
            }
        }
    }
}

/// Two six-edge corners in one body, sharing a convex edge: both are made, in
/// one call, and the volume is the straight fillets' plus twice the corner's.
#[test]
fn two_corners_sharing_an_edge() {
    let body = |m: &mut BRepModel, apart: f64| {
        let (a, b) = (6.0, 6.0 + apart);
        let mut s = boxed(m, [0.0, 0.0, -12.0], [b + 6.0, 12.0, 0.0]);
        s = less(m, s, [a, 6.0, -12.0], [b, 12.0, 0.0]);
        s = less(m, s, [0.0, 6.0, -6.0], [a, 12.0, 0.0]);
        s = less(m, s, [a, 0.0, -6.0], [b, 6.0, 0.0]);
        s = less(m, s, [b, 6.0, -6.0], [b + 6.0, 12.0, 0.0]);
        let mut e = ids(&edges_at(m, s, Vector3::new(a, 6.0, -6.0)));
        e.extend(ids(&edges_at(m, s, Vector3::new(b, 6.0, -6.0))));
        e.sort_unstable();
        e.dedup();
        assert_eq!(e.len(), 11);
        (s, e)
    };
    let sliver = 1.0 - std::f64::consts::PI / 4.0;
    for (shape, corner) in [
        (HOLLOW, 255.6589837016549 - 256.0),
        (RAISED, 256.3410162983451 - 256.0),
    ] {
        let mut m = BRepModel::new();
        let (s, e) = body(&mut m, 6.0);
        let before = m.calculate_solid_volume(s).unwrap();
        fillet(&mut m, s, e, FilletType::Constant(1.0), shape).unwrap();
        let on_side = |p: Vector3| {
            p.x < 1e-6
                || p.x > 18.0 - 1e-6
                || p.y < 1e-6
                || p.y > 12.0 - 1e-6
                || p.z > -1e-6
                || p.z < -12.0 + 1e-6
        };
        assert_smooth(&mut m, s, &on_side, "two corners");
        // Six concave edges and five convex ones, each 6 long.
        let want = 2.0 * corner + sliver * (36.0 - 30.0);
        let got = m.calculate_solid_volume(s).unwrap() - before;
        assert!((got - want).abs() < 1e-6, "{shape:?}: {got} for {want}");
    }
    // Too close together for the two to have the edge between them.
    let mut m = BRepModel::new();
    let (s, e) = body(&mut m, 1.5);
    let before = (m.faces.len(), m.edges.len(), m.vertices.len());
    let err = fillet(&mut m, s, e, FilletType::Constant(1.0), HOLLOW).unwrap_err();
    assert_eq!((m.faces.len(), m.edges.len(), m.vertices.len()), before);
    let named = least_named(&err.to_string());
    assert!(named > 0.25 && named < 0.75 + 1e-9, "{err}");
    // The same corners, as far apart for their size as the ones above.
    let mut m = BRepModel::new();
    let (s, e) = body(&mut m, 1.5);
    fillet(&mut m, s, e, FilletType::Constant(0.25), HOLLOW).unwrap();
    assert!(m.certify_solid(s).is_sound());
}

/// Every edge of the body at once: the six-edge corner, three corners of one
/// concave and two convex edges, and the box's own convex ones.
#[test]
fn every_edge_of_the_body() {
    for shape in [HOLLOW, RAISED] {
        let mut m = BRepModel::new();
        let s = stepped(&mut m);
        let mut e: Vec<EdgeId> = edges_of(&m, s).into_keys().collect();
        e.sort_unstable();
        let n = e.len();
        let r = fillet(&mut m, s, e, FilletType::Constant(1.0), shape).unwrap();
        assert_eq!(r.built_edges.len(), n);
        assert_eq!(count(&m, &r.faces, SurfaceType::Torus), 3);
        // The kernel's own strips between two all-convex corners stop up to 3e-6
        // short of their ends, with or without a mixed corner in the body (seen on a plain box).
        assert_smooth_within(&mut m, s, &|_| false, 5e-6, "every edge");
    }
}

/// Five edges, two of the concave ones side by side: the tip of the face between
/// those two stands in the ball's way. Refused by name, nothing changed.
#[test]
fn five_edges_are_refused_naming_the_corner() {
    let rays = &[
        (0.0, 25.0),
        (75.0, -20.0),
        (150.0, 25.0),
        (220.0, -20.0),
        (290.0, -20.0),
    ];
    for shape in [HOLLOW, RAISED] {
        let mut m = BRepModel::new();
        let s = pointed(&mut m, rays, 4.0);
        let sharp = m.certify_solid(s);
        assert!(sharp.is_sound(), "{sharp:?}");
        let counts = (m.vertices.len(), m.edges.len(), m.faces.len());
        let e = ids(&edges_at(&m, s, Vector3::ZERO));
        assert_eq!(e.len(), 5);
        let tip = origin_vertex(&m);
        let (v, why) = refused(fillet(&mut m, s, e, FilletType::Constant(1.0), shape).unwrap_err());
        assert_eq!(v, tip);
        assert!(why.contains("blocked"), "{why}");
        assert_eq!((m.vertices.len(), m.edges.len(), m.faces.len()), counts);
    }
}

/// The mouth of a pocket: its four rounded corners run into the round of the rim,
/// which lies on a hole in the top face.
#[test]
fn a_pocket_and_its_rim() {
    use std::f64::consts::PI;
    let mut m = BRepModel::new();
    let s = boxed(&mut m, [-30.0, -20.0, -15.0], [30.0, 20.0, 15.0]);
    let s = less(&mut m, s, [-20.0, -10.0, 5.0], [20.0, 10.0, 25.0]);
    let before = m.calculate_solid_volume(s).unwrap();
    let mut e = Vec::new();
    for (x, y) in [(-20.0, -10.0), (20.0, -10.0), (20.0, 10.0), (-20.0, 10.0)] {
        e.extend(ids(&edges_at(&m, s, Vector3::new(x, y, 15.0))));
    }
    e.sort_unstable();
    e.dedup();
    assert_eq!(e.len(), 8);
    let r = fillet(&mut m, s, e, FilletType::Constant(1.5), HOLLOW).unwrap();
    assert_eq!(count(&m, &r.faces, SurfaceType::Torus), 4);
    let on_side =
        |p: Vector3| p.z < 5.0 + 1e-6 || p.x.abs() > 30.0 - 1e-6 || p.y.abs() > 20.0 - 1e-6;
    assert_smooth(&mut m, s, &on_side, "pocket");
    let sliver = (1.0 - PI / 4.0) * 1.5 * 1.5;
    let deep = 1.5 - 1.5 / (6.0 * (1.0 - PI / 4.0));
    let rim = 2.0 * (37.0 + 17.0) + 2.0 * PI * (1.5 + deep);
    let want = sliver * 4.0 * 10.0 - sliver * rim;
    let got = m.calculate_solid_volume(s).unwrap() - before;
    assert!((got - want).abs() < 1e-6, "{got} for {want}");
}

/// Two of a box's edges that share a corner are rounded and cut against each other, unless the
/// caller wants no corner made: that is refused as it always was, and the box is left alone.
#[test]
fn a_corner_that_is_not_wanted_is_not_made() {
    for (shape, wanted) in [
        (MixedCornerShape::Hollow, true),
        (MixedCornerShape::Refuse, false),
    ] {
        let mut m = BRepModel::new();
        let s = boxed(&mut m, [0.0; 3], [20.0; 3]);
        let corner = Vector3::new(20.0, 20.0, 20.0);
        let flat = |e: &(EdgeId, Vector3)| e.1.z.abs() < 0.5;
        let e = edges_at(&m, s, corner)
            .into_iter()
            .filter(flat)
            .collect::<Vec<_>>();
        assert_eq!(e.len(), 2);
        let made = fillet(&mut m, s, ids(&e), FilletType::Constant(3.0), shape);
        assert_eq!(made.is_ok(), wanted, "{shape:?}: {made:?}");
        assert_eq!(faces_of(&m, s).len(), if wanted { 8 } else { 6 });
    }
}

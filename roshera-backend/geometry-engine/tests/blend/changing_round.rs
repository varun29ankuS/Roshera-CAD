// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A round whose radius changes along its edge.
//!
//! Every expected figure here is worked out from the ball itself: where its
//! centre stands for each point of the edge, and how much of the corner no ball
//! reaches. Nothing is read back from the kernel.

use super::fillet_chamfer_dihedral_matrix::extrude_polygon;
use super::mixed_corner::{boxed, edges_of, less, options, position, HOLLOW};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::fillet::{fillet_edges, FilletType};
use geometry_engine::operations::OperationError;
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::SurfaceType;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use geometry_engine::tessellation::{tessellate_solid, TessellationParams};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};
use std::sync::Arc;

/// Of a square corner, what a quarter circle of radius 1 leaves outside it.
const SPANDREL: f64 = 1.0 - FRAC_PI_4;

pub(super) fn volume(m: &BRepModel, s: SolidId) -> f64 {
    integrate_solid_exact_boundary(s, m, 1.0)
        .unwrap()
        .properties
        .volume
}

/// The edge whose two ends are at `a` and `b`, either way round.
pub(super) fn edge_between(m: &BRepModel, s: SolidId, a: Vector3, b: Vector3) -> EdgeId {
    let near = |p: Vector3, q: Vector3| (p - q).magnitude() < 1e-9;
    let mut found: Vec<EdgeId> = edges_of(m, s)
        .into_keys()
        .filter(|&e| {
            let e = m.edges.get(e).unwrap();
            let (p, q) = (position(m, e.start_vertex), position(m, e.end_vertex));
            (near(p, a) && near(q, b)) || (near(p, b) && near(q, a))
        })
        .collect();
    assert_eq!(found.len(), 1, "one edge from {a:?} to {b:?}: {found:?}");
    found.remove(0)
}

/// The least of `f` over `[lo, hi]`.
fn least(f: &dyn Fn(f64) -> f64, lo: f64, hi: f64) -> f64 {
    let n = 400;
    let at = |i: usize| lo + (hi - lo) * i as f64 / n as f64;
    let i = (0..=n)
        .min_by(|&i, &j| f(at(i)).total_cmp(&f(at(j))))
        .unwrap();
    let (mut a, mut b) = (at(i.saturating_sub(1)), at((i + 1).min(n)));
    for _ in 0..200 {
        let (p, q) = (a + 0.382 * (b - a), b - 0.382 * (b - a));
        if f(p) < f(q) {
            b = q;
        } else {
            a = p;
        }
    }
    f(0.5 * (a + b)).min(f(a)).min(f(b))
}

/// Seen in a flat cut through `corner`, a point of the edge: the area between
/// the edge's two faces, which the cut meets along `a` and `b`, that a ball
/// changing evenly from `from` to `to` (centre, radius) never reaches.
fn cut_area(
    corner: Vector3,
    [a, b]: [Vector3; 2],
    from: (Vector3, f64),
    to: (Vector3, f64),
) -> f64 {
    let (a, b) = (a.normalize().unwrap(), b.normalize().unwrap());
    let whole = a.dot(&b).acos();
    let (w, dr) = (to.0 - from.0, to.1 - from.1);
    let c = corner - from.0;
    // At `rho` along the ray, `|p - centre(t)|^2 - r(t)^2` is `A t^2 - 2 B t + C`;
    // some ball just reaches the point where `A C = B^2`: a quadratic in `rho`,
    // of which the near root with a real ball (`r > 0`) is meant.
    let first = |phi: f64| {
        let ray = a * ((whole - phi).sin() / whole.sin()) + b * (phi.sin() / whole.sin());
        let big = w.dot(&w) - dr * dr;
        let (b1, b0) = (ray.dot(&w), c.dot(&w) + from.1 * dr);
        let p = big - b1 * b1;
        let q = big * ray.dot(&c) - b1 * b0;
        let k = big * (c.dot(&c) - from.1 * from.1) - b0 * b0;
        // At the faces themselves the two roots are one.
        let root = (q * q - p * k).max(0.0).sqrt();
        [(-q - root) / p, (-q + root) / p]
            .into_iter()
            .filter(|rho| *rho > 0.0 && from.1 + dr * (b1 * rho + b0) / big > 0.0)
            .fold(f64::INFINITY, f64::min)
    };
    // Simpson over each half in `t`, the angle from the near face being `t^2`:
    // a ray that grazes the ball at the face has a square root in it.
    let n = 400;
    let top = (0.5 * whole).sqrt();
    let mut area = 0.0;
    for from_b in [false, true] {
        for i in 1..=n {
            let t = top * i as f64 / n as f64;
            let rho = first(if from_b { whole - t * t } else { t * t });
            let weight = match i {
                _ if i == n => 1.0,
                _ if i % 2 == 1 => 4.0,
                _ => 2.0,
            };
            area += weight * rho * rho * t * top / (3.0 * n as f64);
        }
    }
    area
}

/// How far the farthest point of `face`'s mesh is off the ball that rolls from
/// `centre(0)` to `centre(1)`, `radius` as it goes. The mesh's corners lie on
/// the face.
fn off_the_ball(
    m: &BRepModel,
    s: SolidId,
    face: FaceId,
    centre: &dyn Fn(f64) -> Vector3,
    radius: &dyn Fn(f64) -> f64,
) -> f64 {
    let mesh = tessellate_solid(m.solids.get(s).unwrap(), m, &TessellationParams::default());
    let mut worst: f64 = 0.0;
    let mut seen = 0;
    for (t, &f) in mesh.triangles.iter().zip(&mesh.face_map) {
        if f != face {
            continue;
        }
        for &i in t {
            let p = mesh.vertices[i as usize].position;
            let p = Vector3::new(p.x, p.y, p.z);
            seen += 1;
            let d = least(&|t| (p - centre(t)).magnitude() - radius(t), -0.5, 1.5);
            worst = worst.max(d.abs());
        }
    }
    assert!(seen > 20, "{seen} points looked at");
    worst
}

fn surface_type(m: &BRepModel, f: FaceId) -> SurfaceType {
    let id = m.faces.get(f).unwrap().surface_id;
    m.surfaces.get(id).unwrap().surface_type()
}

/// Radius changing evenly along a straight edge between flat faces, raised and
/// hollow, each way round: the face is a cone, no point of it is off the ball,
/// and the volume is the ball's own.
#[test]
fn an_even_change_is_a_cone() {
    let mut wrong = Vec::new();
    for hollow in [false, true] {
        // The last goes so quickly that its ends are cut in hyperbolas.
        for (r0, r1, len) in [
            (1.0, 2.0, 7.0),
            (2.0, 0.5, 7.0),
            (1.0, 1.0001, 7.0),
            (2.4, 0.3, 7.0),
            (0.2, 4.0, 1.0),
        ] {
            let mut m = BRepModel::new();
            // The edge runs up from (0, 0, 0), the ball on its -x -y side where
            // it is raised and on its +x +y side where it is hollow.
            let (s, before) = if hollow {
                let s = boxed(&mut m, [-5.0, -5.0, 0.0], [5.0, 5.0, len]);
                let s = less(&mut m, s, [0.0, 0.0, -1.0], [6.0, 6.0, len + 1.0]);
                (s, 75.0 * len)
            } else {
                (
                    boxed(&mut m, [-5.0, -5.0, 0.0], [0.0, 0.0, len]),
                    25.0 * len,
                )
            };
            let e = edge_between(&m, s, Vector3::ZERO, Vector3::Z * len);
            // The edge may have been made either way round.
            let up = m
                .vertices
                .get(m.edges.get(e).unwrap().start_vertex)
                .unwrap();
            let up = up.position[2] < 0.5 * len;
            let kind = if up {
                FilletType::Variable(r0, r1)
            } else {
                FilletType::Variable(r1, r0)
            };
            let what = format!("hollow {hollow}, {r0} to {r1}");
            let faces = match fillet_edges(&mut m, s, vec![e], options(kind, HOLLOW)) {
                Ok(f) => f,
                Err(e) => {
                    wrong.push(format!("{what}: {e}"));
                    continue;
                }
            };
            let r = |t: f64| r0 + (r1 - r0) * t;
            let side = if hollow { 1.0 } else { -1.0 };
            let centre = |t: f64| Vector3::new(side * r(t), side * r(t), t * len);
            let off = off_the_ball(&m, s, faces[0], &centre, &r);
            // Sections square to the edge are alike, their areas as `r^2`.
            let sides = [Vector3::X * side, Vector3::Y * side];
            let one =
                cut_area(Vector3::ZERO, sides, (centre(0.0), r0), (centre(1.0), r1)) / (r0 * r0);
            let took = one * len * (r0 * r0 + r0 * r1 + r1 * r1) / 3.0;
            let want = before + side * took;
            let got = volume(&m, s);
            let kind = surface_type(&m, faces[0]);
            let sound = m.certify_solid(s).is_sound();
            println!("{what}: volume {got} for {want}, {off:e} off the ball, {kind:?}");
            if kind != SurfaceType::Cone || off > 1e-8 || (got - want).abs() > 1e-6 || !sound {
                wrong.push(format!(
                    "{what}: {kind:?}, {off:e} off the ball, volume {got} for {want}, sound {sound}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The same where the edge ends on faces that are not square to it, and where
/// its two faces are not square to each other.
#[test]
fn an_even_change_ends_on_a_slant() {
    let mut m = BRepModel::new();
    // Lying on its side: the edge runs along x at the top (y = 6), from a face
    // leaning in at x = 0..2 to one leaning out at x = 12..9.
    let ring = [(0.0, 0.0), (9.0, 0.0), (12.0, 6.0), (2.0, 6.0)];
    let s = extrude_polygon(&mut m, &ring, 8.0);
    let e = edge_between(
        &m,
        s,
        Vector3::new(2.0, 6.0, 8.0),
        Vector3::new(12.0, 6.0, 8.0),
    );
    let forward = position(&m, m.edges.get(e).unwrap().start_vertex).x < 7.0;
    let (r0, r1) = (0.8, 1.7);
    let kind = if forward {
        FilletType::Variable(r0, r1)
    } else {
        FilletType::Variable(r1, r0)
    };
    let faces = fillet_edges(&mut m, s, vec![e], options(kind, HOLLOW)).unwrap();
    assert_eq!(surface_type(&m, faces[0]), SurfaceType::Cone);
    let r = |t: f64| r0 + (r1 - r0) * t;
    let centre = |t: f64| Vector3::new(2.0 + 10.0 * t, 6.0 - r(t), 8.0 - r(t));
    let off = off_the_ball(&m, s, faces[0], &centre, &r);
    assert!(off < 1e-8, "{off:e} off the ball");
    assert!(m.certify_solid(s).is_sound());
    // Each end lies in its slanted face, corner to corner.
    for (e, on) in edges_of(&m, s) {
        for f in on {
            let sf = m.surfaces.get(m.faces.get(f).unwrap().surface_id).unwrap();
            for k in 0..=20 {
                let p = m.edges.get(e).unwrap();
                let p = p.evaluate(f64::from(k) / 20.0, &m.curves).unwrap();
                let (u, v) = sf.closest_point(&p, Tolerance::new(1e-10, 1e-10)).unwrap();
                let d = sf.point_at(u, v).unwrap().distance(&p);
                assert!(d < 1e-8, "edge {e} is {d:e} off face {f}");
            }
        }
    }
    // What the ball leaves over at each end, seen from where its radius would
    // come to nothing, is a pyramid on the cut there.
    let apex = Vector3::new(2.0 - r0 * 10.0 / (r1 - r0), 6.0, 8.0);
    let ends = [
        (Vector3::new(2.0, 6.0, 8.0), Vector3::new(-2.0, -6.0, 0.0)),
        (Vector3::new(12.0, 6.0, 8.0), Vector3::new(-3.0, -6.0, 0.0)),
    ];
    let [near, far] = ends.map(|(corner, down)| {
        let area = cut_area(
            corner,
            [-Vector3::Z, down],
            (centre(0.0), r0),
            (centre(1.0), r1),
        );
        let square = down.cross(&Vector3::Z).normalize().unwrap();
        area * (corner - apex).dot(&square).abs() / 3.0
    });
    let want = 0.5 * (9.0 + 10.0) * 6.0 * 8.0 - (far - near);
    let got = volume(&m, s);
    assert!((got - want).abs() < 1e-6, "volume {got} for {want}");
}

/// Any other course of the radius on a straight edge between flat faces: each
/// section square to the edge is the ball's own circle there, so the volume is
/// the integral of its square.
#[test]
fn any_other_course_takes_the_balls_own_section() {
    type Law = Arc<dyn Fn(f64) -> f64 + Send + Sync>;
    let stations = vec![(0.0, 0.8), (0.4, 1.6), (1.0, 1.0)];
    let bent = stations.clone();
    let cases: Vec<(&str, FilletType, Law)> = vec![
        (
            "stations",
            FilletType::VariableStations(stations),
            Arc::new(move |t: f64| {
                let i = usize::from(t > bent[1].0);
                let ((a, p), (b, q)) = (bent[i], bent[i + 1]);
                p + (q - p) * (t - a) / (b - a)
            }),
        ),
        (
            "a wave",
            FilletType::Function(Arc::new(|t: f64| 1.2 + 0.4 * (PI * t).sin())),
            Arc::new(|t: f64| 1.2 + 0.4 * (PI * t).sin()),
        ),
        (
            "less than a hundredth",
            FilletType::Function(Arc::new(|t: f64| 1.0 + 0.008 * t * t)),
            Arc::new(|t: f64| 1.0 + 0.008 * t * t),
        ),
    ];
    let mut wrong = Vec::new();
    for (what, kind, law) in cases {
        let mut m = BRepModel::new();
        let len = 6.0;
        let s = boxed(&mut m, [-5.0, -5.0, 0.0], [0.0, 0.0, len]);
        let e = edge_between(&m, s, Vector3::ZERO, Vector3::Z * len);
        fillet_edges(&mut m, s, vec![e], options(kind, HOLLOW)).unwrap();
        let n = 2000;
        let square: f64 = (0..n)
            .map(|i| law((i as f64 + 0.5) / n as f64).powi(2) / n as f64)
            .sum();
        let want = 25.0 * len - SPANDREL * len * square;
        let got = volume(&m, s);
        let sound = m.certify_solid(s).is_sound();
        println!("{what}: {got} for {want}");
        if (got - want).abs() > 2e-6 || !sound {
            wrong.push(format!("{what}: {got} for {want}, sound {sound}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A quarter of a round bar, its top edge rounded from one flat side to the
/// other: the ball touches the wall where the wall is, not where the wall's
/// tangent plane at the edge is.
#[test]
fn a_changing_round_follows_a_round_wall() {
    let (big, h) = (5.0, 4.0);
    let mut m = BRepModel::new();
    let line = |start, end| ProfileEdge::Line { start, end };
    let arc = ProfileEdge::Arc {
        center: [0.0, 0.0],
        radius: big,
        start_angle: 0.0,
        end_angle: FRAC_PI_2,
        ccw: true,
    };
    let outer = ProfileLoop::Edges(vec![
        line([0.0, 0.0], [big, 0.0]),
        arc,
        line([0.0, big], [0.0, 0.0]),
    ]);
    let region = ProfileRegion {
        outer,
        holes: Vec::new(),
    };
    let s = extrude_profile_regions(
        &mut m,
        Point3::ORIGIN,
        Vector3::X,
        Vector3::Y,
        &[region],
        h,
        None,
        Tolerance::default(),
    )
    .unwrap();
    let e = edge_between(&m, s, Vector3::new(big, 0.0, h), Vector3::new(0.0, big, h));
    let forward = position(&m, m.edges.get(e).unwrap().start_vertex).x > 1.0;
    let (r0, r1) = (0.5, 1.2);
    let kind = if forward {
        FilletType::Variable(r0, r1)
    } else {
        FilletType::Variable(r1, r0)
    };
    fillet_edges(&mut m, s, vec![e], options(kind, HOLLOW)).unwrap();
    assert!(m.certify_solid(s).is_sound());
    // In the half-plane at each angle the left-over is a quarter circle's
    // spandrel, its centroid (10 - 3 pi) / (12 - 3 pi) of the radius in.
    let inward = (10.0 - 3.0 * PI) / (12.0 - 3.0 * PI);
    let n = 2000;
    let took: f64 = (0..n)
        .map(|i| r0 + (r1 - r0) * (i as f64 + 0.5) / n as f64)
        .map(|r| SPANDREL * r * r * (big - inward * r) * FRAC_PI_2 / n as f64)
        .sum();
    let want = FRAC_PI_4 * big * big * h - took;
    let got = volume(&m, s);
    assert!((got - want).abs() < 2e-5, "volume {got} for {want}");
}

/// The top of a half-round block has two edges only: the round of one trims the
/// other at both its ends. A round of one radius takes, by Pappus, half a turn
/// of the corner's section; one between two radii takes something between.
#[test]
fn the_arc_of_a_half_round_top_is_rounded() {
    use super::coaxial_rims::Piece::{Arc, Line};

    let (big, high) = (10.0, 12.0);
    let half = |m: &mut BRepModel| {
        let outer = [Arc(0.0, 0.0, big, 0.0, PI), Line(-big, 0.0, big, 0.0)].map(|p| match p {
            Arc(x, y, radius, from, to) => ProfileEdge::Arc {
                center: [x, y],
                radius,
                start_angle: from,
                end_angle: to,
                ccw: true,
            },
            Line(a, b, c, d) => ProfileEdge::Line {
                start: [a, b],
                end: [c, d],
            },
        });
        let region = ProfileRegion {
            outer: ProfileLoop::Edges(outer.to_vec()),
            holes: Vec::new(),
        };
        let tol = Tolerance::default();
        let (o, x, y) = (Point3::new(0.0, 0.0, 0.0), Vector3::X, Vector3::Y);
        let s = extrude_profile_regions(m, o, x, y, &[region], high, None, tol).unwrap();
        let arc = edges_of(m, s).into_keys().find(|&e| {
            let p = m.edges.get(e).unwrap().evaluate(0.5, &m.curves).unwrap();
            (p - Point3::new(0.0, big, high)).magnitude() < 1e-9
        });
        (s, arc.expect("the arc round the top"))
    };
    let left = |r: f64| {
        let corner = (1.0 - PI / 4.0) * r * r;
        let out = big - r * (10.0 - 3.0 * PI) / (12.0 - 3.0 * PI);
        PI * (0.5 * big * big * high - corner * out)
    };
    let rounded = |kind: FilletType| {
        let mut m = BRepModel::new();
        let (s, e) = half(&mut m);
        let e = vec![e];
        fillet_edges(&mut m, s, e, options(kind, HOLLOW)).unwrap();
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "{c:?}");
        volume(&m, s)
    };
    assert!((rounded(FilletType::Constant(1.5)) - left(1.5)).abs() < 1e-6);
    for (a, b) in [(1.0, 2.0), (2.0, 1.0)] {
        let got = rounded(FilletType::Variable(a, b));
        assert!(left(2.0) < got && got < left(1.0), "{got}");
        // Nearly what the sections alone would take, one by one.
        let steps = 4000;
        let sum: f64 = (0..steps)
            .map(|i| left(1.0 + (f64::from(i) + 0.5) / f64::from(steps)))
            .sum();
        assert!((got - sum / f64::from(steps)).abs() < 0.5, "{got}");
    }
}

/// A closed edge has no ends: from one radius to another the round would jump
/// where it comes round again, so it is told so. The same radius twice is one.
#[test]
fn a_closed_edge_takes_one_radius() {
    use super::coaxial_rims::{rim, turned, Piece::Line};

    let (big, high) = (5.0, 4.0);
    let post = [
        Line(0.0, 0.0, big, 0.0),
        Line(big, 0.0, big, high),
        Line(big, high, 0.0, high),
        Line(0.0, high, 0.0, 0.0),
    ];
    let round = |kind: FilletType| {
        let mut m = BRepModel::new();
        let s = turned(&mut m, &post);
        let e = rim(&m, s, (big, high));
        let made = fillet_edges(&mut m, s, vec![e], options(kind, HOLLOW));
        made.map(|_| volume(&m, s))
    };
    let why = round(FilletType::Variable(0.5, 0.8)).unwrap_err();
    let told = matches!(why, OperationError::InvalidInput { .. });
    assert!(told && why.to_string().contains("no ends"), "{why}");
    let whole = PI * big * big * high;
    let left = |r: f64| {
        let inward = (10.0 - 3.0 * PI) / (12.0 - 3.0 * PI);
        whole - 2.0 * PI * SPANDREL * r * r * (big - inward * r)
    };
    let got = round(FilletType::Variable(0.5, 0.5)).unwrap();
    assert!((got - left(0.5)).abs() < 1e-7, "{got}");
}

//! A trimmed sphere face meshed from its edges, whatever its loops: the
//! check every special-case sphere mesher in [`super::surface`] is held to
//! ([`meets_its_rims`]), and the general mesher that answers where one of
//! them fails it ([`mesh_from_rims`]).
//!
//! The general mesher triangulates in a stereographic chart projected from a
//! point of the sphere OUTSIDE the face. Such a point always exists for a
//! trimmed face, and from it the face is a bounded region of the plane, a
//! polygon with holes, wherever it lies on the sphere, whatever poles it
//! holds and however many loops bound it. The projection carries circles to
//! circles, so the plane's constrained Delaunay triangulation is the
//! sphere's. The outline is the edges' cached samples, taken as they are, so
//! the face meets its neighbours bit for bit.
//!
//! Which side of its loops the face is on is read from its recorded interior
//! point (`BRepModel::cap_apex_hint`), which a sphere's loops alone cannot
//! say; a face without one is not taken.

// Reason: rim points, segments and triangles are indexed by positions
// bounded by their own lengths, built together here.
#![allow(clippy::indexing_slicing)]

use std::collections::HashMap;

use super::edge_cache::EdgeSampleCache;
use super::mesh::{MeshVertex, TriangleMesh};
use crate::math::{Point3, Vector3};
use crate::primitives::face::Face;
use crate::primitives::surface::Sphere;
use crate::primitives::topology_builder::BRepModel;

/// The spacing of the lattice positions are matched on: rim samples are
/// copies of the cache's, so equal ones agree to the last bit.
const SAME: f64 = 1e-9;

type Key = (i64, i64, i64);

fn key(p: &Point3) -> Key {
    let q = |x: f64| (x / SAME).round() as i64;
    (q(p.x), q(p.y), q(p.z))
}

/// The outline of a face as its neighbours read it: the cached samples of
/// its edges, each distinct point once, and the segments between consecutive
/// ones. A segment the loops walk both ways (a seam) bounds nothing and is
/// left out.
pub(crate) struct Rims {
    pub(super) points: Vec<Point3>,
    pub(super) segments: Vec<[usize; 2]>,
}

/// `face`'s [`Rims`]; `None` where an edge or a loop is missing, or no
/// segment is left (an untrimmed sphere).
pub(crate) fn rims(face: &Face, model: &BRepModel, cache: &EdgeSampleCache) -> Option<Rims> {
    let mut points: Vec<Point3> = Vec::new();
    let mut index: HashMap<Key, usize> = HashMap::new();
    // How often each undirected segment is walked.
    let mut walked: HashMap<[usize; 2], usize> = HashMap::new();
    let mut order: Vec<[usize; 2]> = Vec::new();
    for lid in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
        let lp = model.loops.get(lid)?;
        for &eid in &lp.edges {
            let samples = cache.get_or_compute(eid, model);
            let mut prev: Option<usize> = None;
            for p in samples.iter() {
                let i = *index.entry(key(p)).or_insert_with(|| {
                    points.push(*p);
                    points.len() - 1
                });
                if let Some(q) = prev.filter(|&q| q != i) {
                    let s = [q.min(i), q.max(i)];
                    let n = walked.entry(s).or_insert(0);
                    if *n == 0 {
                        order.push(s);
                    }
                    *n += 1;
                }
                prev = Some(i);
            }
        }
    }
    let segments: Vec<[usize; 2]> = order.into_iter().filter(|s| walked[s] % 2 == 1).collect();
    (!segments.is_empty()).then_some(Rims { points, segments })
}

/// Whether `part`, a face's own mesh, is a surface that ends exactly on
/// `rims`: every directed edge walked once, every edge either walked both
/// ways or a segment of the rims, and every segment of the rims there. A
/// neighbour across an edge meshes the same samples, so a face that fails
/// this leaves the shell open, folded or doubled along it.
pub(crate) fn meets_its_rims(part: &TriangleMesh, rims: &Rims) -> bool {
    let mut index: HashMap<Key, u32> = HashMap::with_capacity(part.vertices.len());
    for p in &rims.points {
        let n = index.len() as u32;
        index.entry(key(p)).or_insert(n);
    }
    let ids: Vec<u32> = part
        .vertices
        .iter()
        .map(|v| {
            let n = index.len() as u32;
            *index.entry(key(&v.position)).or_insert(n)
        })
        .collect();
    let mut edges: HashMap<(u32, u32), u32> = HashMap::with_capacity(3 * part.triangles.len());
    for t in &part.triangles {
        let [a, b, c] = [ids[t[0] as usize], ids[t[1] as usize], ids[t[2] as usize]];
        if a == b || b == c || c == a {
            continue;
        }
        for e in [(a, b), (b, c), (c, a)] {
            let n = edges.entry(e).or_insert(0);
            *n += 1;
            if *n > 1 {
                return false;
            }
        }
    }
    let mut open = 0usize;
    let bounds: std::collections::HashSet<(u32, u32)> = rims
        .segments
        .iter()
        .map(|&[a, b]| (a as u32, b as u32))
        .collect();
    for &(a, b) in edges.keys() {
        if !edges.contains_key(&(b, a)) {
            if !bounds.contains(&(a.min(b), a.max(b))) {
                return false;
            }
            open += 1;
        }
    }
    open == bounds.len()
}

/// Whether every facet of `part`, the mesh of `face` on `sphere`, is seen
/// from the side the face looks to. A mesh can end on its rims and still be
/// folded over itself, or cover the rest of the ball: then facets look the
/// other way. A facet whose plane passes near the centre is seen edge on and
/// says nothing, nor does one thinner than the tolerance.
pub(crate) fn faces_its_way(part: &TriangleMesh, face: &Face, sphere: &Sphere) -> bool {
    let (o, r, out) = (sphere.center, sphere.radius, face.orientation.sign());
    part.triangles.iter().all(|t| {
        let [a, b, c] = t.map(|i| part.vertices[i as usize].position);
        let normal = (b - a).cross(&(c - a));
        let (twice, longest) = (
            normal.magnitude(),
            a.distance(&b).max(b.distance(&c)).max(c.distance(&a)),
        );
        twice <= longest * crate::operations::boolean_general::tol::LINEAR
            || normal.dot(&(a - o)) * out > -0.5 * r * twice
    })
}

/// Whether `part`, a mesh on `sphere`, holds the point `inside`, seen from
/// the centre. A mesh that ends on a face's rims and faces its way covers
/// the face or the rest of the ball, and a point inside the face says which.
pub(crate) fn holds(part: &TriangleMesh, sphere: &Sphere, inside: Point3) -> bool {
    let o = sphere.center;
    let d = inside - o;
    part.triangles.iter().any(|t| {
        let [a, b, c] = t.map(|i| part.vertices[i as usize].position - o);
        // `d` within the cone over the facet: on one side of its three
        // walls, whichever way the facet is walked. A wall `d` lies on, to
        // rounding, does not shut it out.
        let walls = [
            a.cross(&b).dot(&d),
            b.cross(&c).dot(&d),
            c.cross(&a).dot(&d),
        ];
        let slack = 1e-12 * sphere.radius * sphere.radius * d.magnitude();
        (a + b + c).dot(&d) > 0.0
            && (walls.iter().all(|w| *w >= -slack) || walls.iter().all(|w| *w <= slack))
    })
}

/// The stereographic projection of the unit sphere from `pole`.
struct Projection {
    pole: Vector3,
    e1: Vector3,
    e2: Vector3,
}

impl Projection {
    fn from(pole: Vector3) -> Option<Projection> {
        let seed = if pole.x.abs() < 0.9 {
            Vector3::X
        } else {
            Vector3::Y
        };
        let e1 = (seed - pole * seed.dot(&pole)).normalize().ok()?;
        Some(Projection {
            pole,
            e1,
            e2: pole.cross(&e1),
        })
    }

    fn map(&self, d: &Vector3) -> (f64, f64) {
        let den = 1.0 - d.dot(&self.pole);
        (d.dot(&self.e1) / den, d.dot(&self.e2) / den)
    }
}

/// Whether `q` lies inside the closed outline `segments` of `pts`, by the
/// parity of a ray's crossings.
pub(super) fn encloses(pts: &[(f64, f64)], segments: &[[usize; 2]], q: (f64, f64)) -> bool {
    let mut inside = false;
    for &[a, b] in segments {
        let (p, r) = (pts[a], pts[b]);
        if (p.1 > q.1) != (r.1 > q.1) && q.0 < p.0 + (q.1 - p.1) * (r.0 - p.0) / (r.1 - p.1) {
            inside = !inside;
        }
    }
    inside
}

/// `n` unit directions spread evenly over the sphere (a Fibonacci lattice).
fn spread(n: usize) -> impl Iterator<Item = Vector3> {
    let golden = std::f64::consts::PI * (3.0 - 5.0_f64.sqrt());
    (0..n).map(move |i| {
        let z = 1.0 - (2.0 * i as f64 + 1.0) / n as f64;
        let rho = (1.0 - z * z).max(0.0).sqrt();
        let (s, c) = (golden * i as f64).sin_cos();
        Vector3::new(rho * c, rho * s, z)
    })
}

/// Directions a chart may be projected from: spread over the sphere, and
/// close beside the outline on either side of it, where a hole too small for
/// the first is found.
pub(super) fn poles(dirs: &[Vector3], segments: &[[usize; 2]]) -> Vec<(f64, Vector3)> {
    let mut out: Vec<Vector3> = spread(POLES).collect();
    let step = segments.len().div_ceil(POLES);
    for &[a, b] in segments.iter().step_by(step) {
        let (p, q) = (dirs[a], dirs[b]);
        let across = p.cross(&q);
        let reach = 2.0 * (q - p).magnitude();
        for side in [reach, -reach] {
            let Ok(n) = across.normalize() else { continue };
            out.extend((p + q).normalize().ok().map(|m| m + n * side));
        }
    }
    let centre = dirs.iter().fold(Vector3::ZERO, |s, d| s + *d);
    out.extend([centre, -centre]);
    let mut out: Vec<(f64, Vector3)> = out
        .into_iter()
        .filter_map(|d| d.normalize().ok())
        .map(|d| {
            let clear = dirs
                .iter()
                .map(|q| (*q - d).magnitude_squared())
                .fold(f64::INFINITY, f64::min);
            (clear, d)
        })
        .collect();
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    out
}

/// How many directions [`poles`] spreads over the sphere.
const POLES: usize = 96;

/// `face`, on `sphere`, meshed from `rims`, with interior points
/// about `step` radians apart. `None` where the face records no interior
/// point, no chart holds it, its outline crosses itself between samples, or
/// what comes out does not meet its rims.
pub(crate) fn mesh_from_rims(
    face: &Face,
    sphere: &Sphere,
    model: &BRepModel,
    rims: &Rims,
    step: f64,
) -> Option<TriangleMesh> {
    let (o, r) = (sphere.center, sphere.radius);
    let inside = model.cap_apex_hint.get(&face.id).map(|p| *p)?;
    let inside = (inside - o).normalize().ok()?;
    let dirs: Vec<Vector3> = rims
        .points
        .iter()
        .map(|p| (*p - o).normalize().ok())
        .collect::<Option<_>>()?;
    // The point farthest from the outline of those the face does not hold:
    // seen from outside the face, its interior point is within the outline.
    let (chart, outline) = poles(&dirs, &rims.segments)
        .into_iter()
        .filter(|&(clear, _)| clear > 0.0)
        .find_map(|(_, pole)| {
            let chart = Projection::from(pole)?;
            let outline: Vec<(f64, f64)> = dirs.iter().map(|d| chart.map(d)).collect();
            encloses(&outline, &rims.segments, chart.map(&inside)).then_some((chart, outline))
        })?;
    // Interior points, clear of the outline by half their spacing.
    let count = interior_points(step);
    let clear2 = 0.25 * step * step;
    let mut points = outline.clone();
    let mut free: Vec<Vector3> = Vec::new();
    for d in spread(count.min(MAX_INTERIOR)) {
        if dirs.iter().any(|q| (*q - d).magnitude_squared() < clear2) {
            continue;
        }
        let q = chart.map(&d);
        if encloses(&outline, &rims.segments, q) {
            points.push(q);
            free.push(d);
        }
    }
    let (triangles, split) =
        super::curved_cdt::triangulate_segments(&points, &rims.segments).ok()?;
    if !split.is_empty() {
        return None;
    }
    let out = face.orientation.sign();
    let mut mesh = TriangleMesh::new();
    for (p, d) in rims
        .points
        .iter()
        .copied()
        .zip(dirs.iter().copied())
        .chain(free.iter().map(|&d| (o + d * r, d)))
    {
        mesh.add_vertex(MeshVertex {
            position: p,
            normal: d * out,
            uv: None,
        });
    }
    // The chart keeps one handedness over the whole face: its triangles all
    // face out or all face in, and the larger ones say which.
    let facing: f64 = triangles
        .iter()
        .map(|&[a, b, c]| {
            let at = |i: usize| mesh.vertices[i].position;
            (at(b) - at(a)).cross(&(at(c) - at(a))).dot(&(at(a) - o))
        })
        .sum();
    for [a, b, c] in triangles {
        let (a, b, c) = (a as u32, b as u32, c as u32);
        if facing * out >= 0.0 {
            mesh.add_triangle(a, b, c);
        } else {
            mesh.add_triangle(a, c, b);
        }
    }
    meets_its_rims(&mesh, rims).then_some(mesh)
}

/// How many points `step` radians apart cover a whole sphere.
fn interior_points(step: f64) -> usize {
    ((4.0 * std::f64::consts::PI) / (step * step * 0.75_f64.sqrt())).ceil() as usize
}

/// Whether [`mesh_from_rims`] can put its points `step` radians apart: past
/// [`MAX_INTERIOR`] of them its mesh is coarser than that.
pub(crate) fn as_fine_as(step: f64) -> bool {
    interior_points(step) <= MAX_INTERIOR
}

/// The most interior points a face is given.
const MAX_INTERIOR: usize = 20_000;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)] // Reason: test assertions
mod tests {
    use super::*;
    use crate::operations::boolean_general::probe_write;
    use crate::operations::BooleanOp;
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};
    use crate::tessellation::TessellationParams;

    /// A ball of radius 5 less a rod through it 1.5 off its centre: its one
    /// sphere face has two holes no plane cuts, and holds one pole.
    fn holed_ball() -> (BRepModel, u32) {
        let mut m = BRepModel::new();
        let solid = |g| match g {
            GeometryId::Solid(id) => id,
            other => panic!("{other:?}"),
        };
        let a = solid(
            TopologyBuilder::new(&mut m)
                .create_sphere_3d(Point3::ORIGIN, 5.0)
                .unwrap(),
        );
        let b = solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(1.5, 0.0, -9.0), Vector3::Z, 1.0, 18.0)
                .unwrap(),
        );
        let id = probe_write::unchecked(&mut m, a, b, BooleanOp::Difference).unwrap();
        let shell = m.solids.get(id).unwrap().outer_shell;
        let face = *m
            .shells
            .get(shell)
            .unwrap()
            .faces
            .iter()
            .find(|&&f| {
                let s = m.faces.get(f).unwrap().surface_id;
                m.surfaces.get(s).unwrap().type_name() == "Sphere"
            })
            .unwrap();
        (m, face)
    }

    fn area(mesh: &TriangleMesh) -> f64 {
        mesh.triangles
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|i| mesh.vertices[i as usize].position);
                0.5 * (b - a).cross(&(c - a)).magnitude()
            })
            .sum()
    }

    /// The face from its edges: it ends on them, faces out all over, and
    /// covers the sphere less its two holes.
    #[test]
    fn a_ball_with_two_oval_holes_is_meshed_from_its_edges() {
        let (m, face) = holed_ball();
        let face = m.faces.get(face).unwrap();
        let params = TessellationParams::default();
        let cache = EdgeSampleCache::new(&params);
        let sphere = Sphere::new(Point3::ORIGIN, 5.0).unwrap();
        let rims = rims(face, &m, &cache).unwrap();
        let mesh = mesh_from_rims(face, &sphere, &m, &rims, 0.06).unwrap();
        assert!(meets_its_rims(&mesh, &rims));
        for t in &mesh.triangles {
            let [a, b, c] = t.map(|i| mesh.vertices[i as usize].position);
            assert!((b - a).cross(&(c - a)).dot(&(a + b + c)) > 0.0);
        }
        // The two caps cut out: ∬ dA over the disc about (1.5, 0) of radius
        // 1 of 5 / √(25 − ρ²), twice.
        let n = 400;
        let mut holes = 0.0;
        for i in 0..n {
            for j in 0..n {
                let r = (i as f64 + 0.5) / n as f64;
                let t = std::f64::consts::TAU * (j as f64 + 0.5) / n as f64;
                let (x, y) = (1.5 + r * t.cos(), r * t.sin());
                holes += 2.0 * 5.0 / (25.0 - x * x - y * y).sqrt() * r * std::f64::consts::TAU
                    / (n * n) as f64;
            }
        }
        let want = 100.0 * std::f64::consts::PI - holes;
        assert!((area(&mesh) - want).abs() < 2e-3 * want);
    }

    /// What the check is for: a triangle missing, one doubled, one turned
    /// over, and a mesh that stops short of its edges all fail it.
    #[test]
    fn a_mesh_that_does_not_end_on_its_edges_is_caught() {
        let (m, face) = holed_ball();
        let face = m.faces.get(face).unwrap();
        let params = TessellationParams::default();
        let cache = EdgeSampleCache::new(&params);
        let sphere = Sphere::new(Point3::ORIGIN, 5.0).unwrap();
        let rims = rims(face, &m, &cache).unwrap();
        let good = mesh_from_rims(face, &sphere, &m, &rims, 0.06).unwrap();
        let mut missing = good.clone();
        missing.triangles.remove(good.triangles.len() / 2);
        let mut doubled = good.clone();
        doubled.triangles.push(good.triangles[7]);
        let mut turned = good.clone();
        turned.triangles[7].swap(0, 1);
        let mut short = good.clone();
        let on_rim = rims.points.len() as u32;
        short.triangles.retain(|t| t.iter().all(|&v| v >= on_rim));
        for (what, mesh) in [
            ("missing", missing),
            ("doubled", doubled),
            ("turned", turned),
            ("short", short),
        ] {
            assert!(!meets_its_rims(&mesh, &rims), "{what}");
        }
    }

    /// A mesh that ends on its edges and is folded, or covers the ball
    /// turned about, meets its rims all the same: which way its facets look
    /// is what tells it.
    #[test]
    fn a_folded_mesh_that_ends_on_its_edges_is_caught() {
        let (m, face) = holed_ball();
        let face = m.faces.get(face).unwrap();
        let params = TessellationParams::default();
        let cache = EdgeSampleCache::new(&params);
        let sphere = Sphere::new(Point3::ORIGIN, 5.0).unwrap();
        let rims = rims(face, &m, &cache).unwrap();
        let good = mesh_from_rims(face, &sphere, &m, &rims, 0.06).unwrap();
        assert!(faces_its_way(&good, face, &sphere));
        let mut turned = good.clone();
        for t in &mut turned.triangles {
            t.swap(0, 1);
        }
        let mut folded = good.clone();
        let (from, to) = (rims.points.len(), rims.points.len() + 1);
        let over = folded.vertices[to].position;
        let turn = crate::math::Matrix4::rotation_axis(Point3::ORIGIN, Vector3::X, 0.3).unwrap();
        folded.vertices[from].position = turn.transform_point(&over);
        for (what, mesh) in [("turned", turned), ("folded", folded)] {
            assert!(meets_its_rims(&mesh, &rims), "{what}: ends on its edges");
            assert!(!faces_its_way(&mesh, face, &sphere), "{what}");
        }
    }
}

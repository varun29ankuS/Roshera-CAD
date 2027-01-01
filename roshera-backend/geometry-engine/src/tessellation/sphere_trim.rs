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

/// `face`, on `sphere`, meshed from `rims`, with interior points about `spacing` radians
/// apart and none of its facets much wider, but for those beside an edge whose own samples
/// are farther apart; and whether it is so fine: past [`MAX_INTERIOR`] of them they are
/// farther. The ball's poles are among them: a facet round a pole has its corners all round
/// in `u`, which only one with a corner there may. `None` where the face records no interior
/// point, no chart holds it, its outline crosses itself between samples, or
/// what comes out does not meet its rims.
pub(crate) fn mesh_from_rims(
    face: &Face,
    sphere: &Sphere,
    model: &BRepModel,
    rims: &Rims,
    spacing: &dyn Fn(f64) -> f64,
) -> Option<(TriangleMesh, bool)> {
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
    let cap = Cap::around(&dirs, &chart, |d| {
        encloses(&outline, &rims.segments, chart.map(d))
    })?;
    let step = spacing(cap.reach());
    let count = cap.points(step);
    let mut fine = count <= MAX_INTERIOR;
    let mut on_rims = Near::new(0.5 * step);
    dirs.iter().for_each(|d| on_rims.put(*d));
    let within = |d: &Vector3| {
        let q = chart.map(d);
        (!on_rims.any(d) && encloses(&outline, &rims.segments, q)).then_some(q)
    };
    let mut points = outline.clone();
    let mut free: Vec<Vector3> = Vec::new();
    const ON_IT: f64 = 1e-3;
    for d in [sphere.north_dir, -sphere.north_dir] {
        // However near the outline: only on it is the one a corner already.
        let on_it = dirs.iter().any(|q| (*q - d).magnitude() < ON_IT * step);
        let q = chart.map(&d);
        if !on_it && encloses(&outline, &rims.segments, q) {
            points.push(q);
            free.push(d);
        }
    }
    let mut inner = Near::new(0.5 * step);
    free.iter().for_each(|d| inner.put(*d));
    let poles = free.len();
    for d in cap.spread(count.min(MAX_INTERIOR)) {
        if free[..poles]
            .iter()
            .any(|q| (*q - d).magnitude() < 0.5 * step)
        {
            continue;
        }
        if let Some(q) = within(&d) {
            points.push(q);
            free.push(d);
            inner.put(d);
        }
    }
    // Where the points leave a gap, by the outline or a pole, a facet is wider than the
    // rest: it is parted at the middle of the circle round it.
    const ROUNDS: usize = 8;
    let widest = 0.75 * step;
    let mut triangles;
    let mut round = 0;
    loop {
        let split;
        (triangles, split) =
            super::curved_cdt::triangulate_segments(&points, &rims.segments).ok()?;
        if !split.is_empty() {
            return None;
        }
        if !fine || round == ROUNDS {
            break;
        }
        round += 1;
        let at = |i: usize| match i.checked_sub(dirs.len()) {
            None => dirs[i],
            Some(i) => free[i],
        };
        let mut new: Vec<(Vector3, (f64, f64))> = Vec::new();
        for t in &triangles {
            let Some(d) = middle_of(t.map(at), widest) else {
                continue;
            };
            // Another point is so near only where the outline runs between the two.
            if inner.any(&d) {
                continue;
            }
            if let Some(q) = within(&d) {
                inner.put(d);
                new.push((d, q));
            }
        }
        if new.is_empty() {
            break;
        }
        free.extend(new.iter().map(|m| m.0));
        points.extend(new.iter().map(|m| m.1));
        fine = free.len() <= MAX_INTERIOR;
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
    meets_its_rims(&mesh, rims).then_some((mesh, fine))
}

/// Directions, by which cube as wide as `reach` each is in: those nearer than that to
/// another are in its cube or one beside it.
struct Near {
    reach: f64,
    cubes: HashMap<[i64; 3], Vec<Vector3>>,
}

impl Near {
    fn new(reach: f64) -> Self {
        let cubes = HashMap::new();
        Near { reach, cubes }
    }

    fn cube(&self, d: &Vector3) -> [i64; 3] {
        [d.x, d.y, d.z].map(|x| (x / self.reach).floor() as i64)
    }

    fn put(&mut self, d: Vector3) {
        self.cubes.entry(self.cube(&d)).or_default().push(d);
    }

    /// Whether one of them is nearer to `d`.
    fn any(&self, d: &Vector3) -> bool {
        let [x, y, z] = self.cube(d);
        let beside = || -1..=1;
        beside()
            .flat_map(|i| beside().flat_map(move |j| beside().map(move |k| [x + i, y + j, z + k])))
            .filter_map(|cube| self.cubes.get(&cube))
            .flatten()
            .any(|q| (*q - *d).magnitude_squared() < self.reach * self.reach)
    }
}

/// The direction the middle of the circle through three is in, where that circle is wider
/// than `widest` on the unit sphere.
fn middle_of([a, b, c]: [Vector3; 3], widest: f64) -> Option<Vector3> {
    let up = (b - a).cross(&(c - a)).normalize().ok()?;
    let up = if up.dot(&(a + b + c)) < 0.0 { -up } else { up };
    ((a - up).magnitude() > widest).then_some(up)
}

/// The part of the unit sphere within an angle of a direction.
struct Cap {
    frame: Projection,
    /// How far its rim is below its top: 2 for the whole sphere.
    deep: f64,
}

impl Cap {
    /// One that holds the face the outline `dirs` bounds, which `chart` maps and which
    /// `holds` tells the points of. The outline is all within the cap, so the rest of the
    /// sphere is all face or all not; the direction opposite its middle says which.
    fn around(
        dirs: &[Vector3],
        chart: &Projection,
        holds: impl Fn(&Vector3) -> bool,
    ) -> Option<Cap> {
        // The chart's own pole is off the face, and has no place on the chart.
        const AT_POLE: f64 = 1e-12;
        let middle = dirs.iter().fold(Vector3::ZERO, |s, d| s + *d).normalize();
        let tries = [middle.ok(), Some(-chart.pole)];
        let clear = |d: &Vector3| 1.0 + d.dot(&chart.pole) < AT_POLE || !holds(&-*d);
        let deep = |d: &Vector3| {
            let far = dirs.iter().map(|q| (*q - *d).magnitude_squared());
            0.5 * far.fold(0.0, f64::max)
        };
        let (deep, top) = tries
            .into_iter()
            .flatten()
            .filter(clear)
            .map(|d| (deep(&d), d))
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        Some(Cap {
            frame: Projection::from(top)?,
            deep: deep.min(2.0),
        })
    }

    /// The angle from one side of it to the other.
    fn reach(&self) -> f64 {
        2.0 * (1.0 - self.deep).clamp(-1.0, 1.0).acos()
    }

    /// How many points `step` radians apart cover it.
    fn points(&self, step: f64) -> usize {
        let area = std::f64::consts::TAU * self.deep;
        (area / (step * step * 0.75_f64.sqrt())).ceil() as usize
    }

    /// `n` directions spread evenly over it.
    fn spread(&self, n: usize) -> impl Iterator<Item = Vector3> + '_ {
        let golden = std::f64::consts::PI * (3.0 - 5.0_f64.sqrt());
        (0..n).map(move |i| {
            let down = self.deep * (i as f64 + 0.5) / n as f64;
            let rho = (down * (2.0 - down)).max(0.0).sqrt();
            let (s, c) = (golden * i as f64).sin_cos();
            let Projection { pole, e1, e2 } = self.frame;
            pole * (1.0 - down) + e1 * (rho * c) + e2 * (rho * s)
        })
    }
}

/// The most interior points a face is given.
const MAX_INTERIOR: usize = 60_000;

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
        let mesh = mesh_from_rims(face, &sphere, &m, &rims, &|_| 0.06)
            .unwrap()
            .0;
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

    #[test]
    fn what_is_near_is_found_by_its_cube() {
        let cap = Cap {
            frame: Projection::from(Vector3::Z).unwrap(),
            deep: 2.0,
        };
        let all: Vec<Vector3> = cap.spread(700).collect();
        for reach in [0.02, 0.11, 0.7] {
            let mut near = Near::new(reach);
            all.iter().step_by(2).for_each(|d| near.put(*d));
            for d in all.iter().skip(1).step_by(2) {
                let mut others = all.iter().step_by(2);
                let found = others.any(|q| (*q - *d).magnitude() < reach);
                assert_eq!(near.any(d), found, "{reach} {d:?}");
            }
        }
    }

    /// A small face of a large ball is meshed as finely as asked: the points are put on
    /// the face, not all over its ball.
    #[test]
    fn a_shallow_crown_is_meshed_as_finely_as_asked() {
        const R: f64 = 800.0;
        let mut m = BRepModel::new();
        let solid = |g| match g {
            GeometryId::Solid(id) => id,
            other => panic!("{other:?}"),
        };
        let ball = solid(
            TopologyBuilder::new(&mut m)
                .create_sphere_3d(Point3::ORIGIN, R)
                .unwrap(),
        );
        let rod = |m: &mut BRepModel, x: f64, r: f64| {
            let from = Point3::new(x, 0.0, 700.0);
            let made = TopologyBuilder::new(m).create_cylinder_3d(from, Vector3::Z, r, 200.0);
            solid(made.unwrap())
        };
        let (wide, thin) = (rod(&mut m, 0.0, 100.0), rod(&mut m, 40.0, 10.0));
        let crown = probe_write::unchecked(&mut m, ball, wide, BooleanOp::Intersection).unwrap();
        let s = probe_write::unchecked(&mut m, crown, thin, BooleanOp::Difference).unwrap();
        let shell = m.solids.get(s).unwrap().outer_shell;
        let faces = m.shells.get(shell).unwrap().faces.clone();
        let on_ball = |f: &u32| {
            let s = m.faces.get(*f).unwrap().surface_id;
            m.surfaces.get(s).unwrap().type_name() == "Sphere"
        };
        let id = faces.into_iter().find(on_ball).unwrap();
        let face = m.faces.get(id).unwrap();
        let cache = EdgeSampleCache::new(&TessellationParams::default());
        let sphere = Sphere::new(Point3::ORIGIN, R).unwrap();
        let rims = rims(face, &m, &cache).unwrap();
        const STEP: f64 = 0.005;
        let (mesh, fine) = mesh_from_rims(face, &sphere, &m, &rims, &|_| STEP).unwrap();
        assert!(fine);
        // No facet is wider than one and a half of `STEP`, wherever it is.
        let own = rims.points.len() as u32;
        let mut off = 0.0_f64;
        for t in &mesh.triangles {
            if t.iter().any(|&i| i < own) {
                continue;
            }
            let [a, b, c] = t.map(|i| mesh.vertices[i as usize].position);
            let up = (b - a).cross(&(c - a)).normalize().unwrap();
            off = off.max(R - (a - Point3::ORIGIN).dot(&up).abs());
        }
        let chord = R * (1.0 - (0.75 * STEP).cos());
        assert!(off < chord * (1.0 + 1e-3), "{off} for {chord}");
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
        let good = mesh_from_rims(face, &sphere, &m, &rims, &|_| 0.06)
            .unwrap()
            .0;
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
        let good = mesh_from_rims(face, &sphere, &m, &rims, &|_| 0.06)
            .unwrap()
            .0;
        assert!(faces_its_way(&good, face, &sphere));
        let mut turned = good.clone();
        for t in &mut turned.triangles {
            t.swap(0, 1);
        }
        let mut folded = good.clone();
        let from = rims.points.len();
        let own = folded.vertices[from].position;
        let across = own.perpendicular();
        let turn = crate::math::Matrix4::rotation_axis(Point3::ORIGIN, across, 0.3).unwrap();
        folded.vertices[from].position = turn.transform_point(&own);
        for (what, mesh) in [("turned", turned), ("folded", folded)] {
            assert!(meets_its_rims(&mesh, &rims), "{what}: ends on its edges");
            assert!(!faces_its_way(&mesh, face, &sphere), "{what}");
        }
    }
}

//! Chords two sheets of one shell share, parted.
//!
//! Where a body touches itself or runs out to a cusp (a rod less an equal rod
//! crossing it ends in two tips where its wall and the cut are tangent), two
//! of its faces come together, and both may join the same two boundary
//! samples by a facet edge of their own: the chord lies in the inside of both.
//! Each face's mesh is right and the surface is one, but by position four
//! facets meet in that edge, and the mesh reads as not a manifold: to the
//! certificate, and to whoever reads the exported triangles.
//!
//! The faces do not meet there, only their chords do. One of the two is given
//! a vertex of its own beside the chord, on its surface, and its two facets
//! become four. A shell with no such chord is not touched.

// Reason: vertices and triangles are indexed by the mesh's own ids.
#![allow(clippy::indexing_slicing)]

use std::collections::HashMap;

use super::edge_cache::EdgeSampleCache;
use super::mesh::{MeshVertex, TriangleMesh};
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::shell::Shell;
use crate::primitives::topology_builder::{BRepModel, CERTIFICATE_MESH_WELD_EPS};

/// A facet may lie on two such chords; each round parts chords that share no
/// facet.
const ROUNDS: usize = 8;

/// How far beside the chord the new vertex may stand, of the way from the
/// chord's middle to the far corner of one of the two facets, in the order
/// tried: where the surface stands off the chord by more than a tenth of a
/// thin facet's height, a vertex that near the chord turns a facet over.
const BESIDE: [f64; 4] = [0.1, 0.3, 0.6, 0.03];

type Key = (i64, i64, i64);

/// The lattice the certificate welds positions on.
fn key(p: &Point3) -> Key {
    let q = |x: f64| (x / CERTIFICATE_MESH_WELD_EPS).round() as i64;
    (q(p.x), q(p.y), q(p.z))
}

/// One facet's walk along an edge: the triangle, and whether it runs from
/// the edge's lower id to its higher.
type Walk = (usize, bool);

/// A face's own two facets on a chord another face shares.
struct Shared {
    triangles: [usize; 2],
    /// How far the face's surface stands off the chord's middle.
    sag: f64,
    planar: bool,
}

/// Parts the chords shared by faces of `shell`, whose welded mesh is the
/// triangles of `mesh` from `first` on.
pub(crate) fn part_shared_chords(
    shell: &Shell,
    model: &BRepModel,
    cache: &EdgeSampleCache,
    mesh: &mut TriangleMesh,
    first: usize,
) {
    if shell.faces.len() < 2 || mesh.face_map.len() != mesh.triangles.len() {
        return;
    }
    // Both ends of such a chord are samples of the faces' edges.
    let mut samples: HashMap<Key, u32> = HashMap::new();
    for &f in &shell.faces {
        let Some(face) = model.faces.get(f) else {
            continue;
        };
        for l in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            for &e in model.loops.get(l).iter().flat_map(|l| &l.edges) {
                for p in cache.get_or_compute(e, model).iter() {
                    let n = samples.len() as u32;
                    samples.entry(key(p)).or_insert(n);
                }
            }
        }
    }
    for _ in 0..ROUNDS {
        if !part_once(model, &samples, mesh, first) {
            return;
        }
    }
}

/// One round of [`part_shared_chords`]: whether it parted any.
fn part_once(
    model: &BRepModel,
    samples: &HashMap<Key, u32>,
    mesh: &mut TriangleMesh,
    first: usize,
) -> bool {
    let mut known: HashMap<u32, Option<u32>> = HashMap::new();
    let mut walks: HashMap<(u32, u32), Vec<Walk>> = HashMap::new();
    for (t, tri) in mesh.triangles.iter().enumerate().skip(first) {
        let ids = tri.map(|v| {
            *known.entry(v).or_insert_with(|| {
                samples
                    .get(&key(&mesh.vertices[v as usize].position))
                    .copied()
            })
        });
        for k in 0..3 {
            if let (Some(a), Some(b)) = (ids[k], ids[(k + 1) % 3]) {
                if a != b {
                    walks
                        .entry((a.min(b), a.max(b)))
                        .or_default()
                        .push((t, a < b));
                }
            }
        }
    }
    let mut crowded: Vec<((u32, u32), Vec<Walk>)> =
        walks.into_iter().filter(|(_, w)| w.len() > 2).collect();
    crowded.sort_unstable_by_key(|(e, _)| *e);
    let mut taken: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let mut parted = false;
    for (_, walk) in crowded {
        if walk.len() % 2 == 1 {
            continue;
        }
        let mut by_face: Vec<(u32, Vec<Walk>)> = Vec::new();
        for &w in &walk {
            let f = mesh.face_map[w.0];
            match by_face.iter_mut().find(|(g, _)| *g == f) {
                Some((_, ws)) => ws.push(w),
                None => by_face.push((f, vec![w])),
            }
        }
        // The faces that hold the chord in their inside: walked there and
        // back by two facets of the one face.
        let mut own: Vec<(u32, Shared)> = by_face
            .iter()
            .filter(|(_, ws)| ws.len() == 2 && ws[0].1 != ws[1].1)
            .filter_map(|(f, ws)| Some((*f, shared(model, mesh, *f, [ws[0].0, ws[1].0])?)))
            .collect();
        own.sort_by(|a, b| {
            b.1.sag
                .total_cmp(&a.1.sag)
                .then(b.1.planar.cmp(&a.1.planar))
                .then(a.0.cmp(&b.0))
        });
        // All the faces but one, whichever can be: a facet too thin to take
        // a vertex on one face leaves it to the next.
        let mut left = walk.len() / 2 - 1;
        for (f, s) in own {
            if left == 0 {
                break;
            }
            if s.triangles.iter().any(|t| taken.contains(t)) {
                parted = true; // again next round, on what this one leaves
                left -= 1;
                continue;
            }
            if part(model, mesh, f, &s) {
                taken.extend(s.triangles);
                parted = true;
                left -= 1;
            }
        }
    }
    parted
}

/// The two corners `a`, `b` the triangles share and the far corner of each,
/// the first triangle running `a → b`.
fn quad(mesh: &TriangleMesh, [s, t]: [usize; 2]) -> Option<[u32; 4]> {
    let (x, y) = (mesh.triangles[s], mesh.triangles[t]);
    let same = |p: u32, q: u32| {
        key(&mesh.vertices[p as usize].position) == key(&mesh.vertices[q as usize].position)
    };
    (0..3).find_map(|i| {
        let (a, b, c) = (x[i], x[(i + 1) % 3], x[(i + 2) % 3]);
        (0..3).find_map(|j| {
            let (p, q, d) = (y[j], y[(j + 1) % 3], y[(j + 2) % 3]);
            (same(a, q) && same(b, p)).then_some([a, b, c, d])
        })
    })
}

fn shared(
    model: &BRepModel,
    mesh: &TriangleMesh,
    face: u32,
    triangles: [usize; 2],
) -> Option<Shared> {
    let [a, b, ..] = quad(mesh, triangles)?;
    let mid = (mesh.vertices[a as usize].position + mesh.vertices[b as usize].position) * 0.5;
    let surface = model.surfaces.get(model.faces.get(face)?.surface_id)?;
    let (u, v) = surface.closest_point(&mid, Tolerance::default()).ok()?;
    Some(Shared {
        triangles,
        sag: surface.point_at(u, v).ok()?.distance(&mid),
        planar: surface.type_name() == "Plane",
    })
}

/// The two facets of `s` made four about a vertex beside their chord, on
/// the face's surface: whether they were (not where the vertex would turn a
/// facet over).
fn part(model: &BRepModel, mesh: &mut TriangleMesh, face: u32, s: &Shared) -> bool {
    let Some([a, b, c, d]) = quad(mesh, s.triangles) else {
        return false;
    };
    let Some(surface) = model
        .faces
        .get(face)
        .and_then(|f| model.surfaces.get(f.surface_id))
    else {
        return false;
    };
    let at = |v: u32| mesh.vertices[v as usize].position;
    let (pa, pb, pc, pd) = (at(a), at(b), at(c), at(d));
    let area = |p: Point3, q: Point3, r: Point3| (q - p).cross(&(r - p));
    let out: Vector3 = area(pa, pb, pc) + area(pb, pa, pd);
    let mid = (pa + pb) * 0.5;
    let ways = BESIDE
        .iter()
        .flat_map(|&share| [pc, pd].map(|far| mid + (far - mid) * share));
    for beside in ways {
        let Some(m) = surface
            .closest_point(&beside, Tolerance::default())
            .ok()
            .and_then(|(u, v)| surface.point_at(u, v).ok())
        else {
            continue;
        };
        let fan = [
            (b, c, pb, pc),
            (c, a, pc, pa),
            (a, d, pa, pd),
            (d, b, pd, pb),
        ];
        if fan
            .iter()
            .any(|&(_, _, p, q)| area(m, p, q).dot(&out) <= 0.0)
        {
            continue;
        }
        let n = [a, b, c, d]
            .iter()
            .fold(Vector3::ZERO, |n, &v| n + mesh.vertices[v as usize].normal);
        let normal = n.normalize().unwrap_or(mesh.vertices[a as usize].normal);
        let new = mesh.add_vertex(MeshVertex {
            position: m,
            normal,
            uv: None,
        });
        mesh.triangles[s.triangles[0]] = [new, b, c];
        mesh.triangles[s.triangles[1]] = [new, a, d];
        for t in [[new, c, a], [new, d, b]] {
            mesh.triangles.push(t);
            mesh.face_map.push(face);
        }
        return true;
    }
    false
}

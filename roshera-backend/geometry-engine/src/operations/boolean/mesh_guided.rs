//! Mesh-guided intersection curves: TOPOLOGY from the operands' meshes,
//! GEOMETRY from their exact surfaces.
//!
//! The general surface marcher traces an intersection on two UNBOUNDED
//! surfaces: it can miss a branch (no seed), trace a branch that lies on
//! neither face, run past a face into its neighbour's, and leave a closed
//! loop a step short of closing -- each a defect found on one FreeCAD
//! blister tray (2026-12-09), each patched downstream in turn. The meshes of
//! the two operands answer those questions exactly instead:
//!
//! * Every triangle of A is intersected with every triangle of B whose box it
//!   meets. Each intersection point is KEYED by what produced it -- mesh edge
//!   `e` of one operand crossing triangle `t` of the other -- and the edge is
//!   always tested from its lower vertex to its higher, so the two triangles
//!   sharing `e` produce the SAME point under the same key. Segments chain by
//!   key: every branch is found, bounded to its faces, and closed when it
//!   closes, by construction.
//! * Each chain is cut into PIECES, one per (face of A, face of B) pair it
//!   crosses. A piece's interior points are lifted onto both exact surfaces
//!   (alternating projection). A piece's end lies on a mesh edge between two
//!   faces of one operand -- a B-Rep edge -- and is lifted to the EXACT corner
//!   where that edge meets the other operand's surface, computed from the
//!   key, so both pieces meeting there get the same point.
//! * A face pair whose triangles touch degenerately (a vertex on a face,
//!   coplanar triangles, a key used more than twice) is not answered: the
//!   caller keeps its own path for that pair. Nothing is dropped silently.
//!
//! Spike on the blister tray (2026-12-10): the X drill's four rings came back
//! as four closed loops through the right faces, in 13 ms, every lifted point
//! within 1.5e-14 of both surfaces.

use super::*;
use crate::tessellation::{tessellate_solid, TessellationParams};

/// One side of the arrangement.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
enum Side {
    A,
    B,
}

/// A point of the arrangement: mesh edge `edge` (sorted vertex pair) of
/// `edge_side` crossing triangle `tri` of the other side.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
struct Key {
    edge_side: Side,
    edge: (u32, u32),
    tri: u32,
}

/// An operand's mesh: positions, triangles, and each triangle's face.
struct OperandMesh {
    pts: Vec<Point3>,
    tris: Vec<[u32; 3]>,
    face_of: Vec<FaceId>,
    /// Each mesh edge's distinct faces (two for an edge on a B-Rep edge).
    edge_faces: HashMap<(u32, u32), Vec<FaceId>>,
}

impl OperandMesh {
    fn of(model: &BRepModel, solid: SolidId) -> Option<Self> {
        let s = model.solids.get(solid)?;
        let m = tessellate_solid(s, model, &TessellationParams::default());
        if m.face_map.len() != m.triangles.len() {
            return None;
        }
        // One vertex per POSITION. The tessellator gives each face its own
        // vertices where it shades flat (a box: every face), so a mesh edge
        // along a B-Rep edge was two edges, each of one face, and a key on
        // it never read as a corner. Faces share their edges' samples
        // exactly (one cache per edge), so equal positions are one point.
        let mut index_of: HashMap<[u64; 3], u32> = HashMap::new();
        let mut pts: Vec<Point3> = Vec::new();
        let canonical: Vec<u32> = m
            .vertices
            .iter()
            .map(|v| {
                let p = v.position;
                // `+ 0.0` folds -0.0 into 0.0.
                let key = [
                    (p.x + 0.0).to_bits(),
                    (p.y + 0.0).to_bits(),
                    (p.z + 0.0).to_bits(),
                ];
                *index_of.entry(key).or_insert_with(|| {
                    pts.push(p);
                    (pts.len() - 1) as u32
                })
            })
            .collect();
        let tris: Vec<[u32; 3]> = m
            .triangles
            .iter()
            .map(|t| t.map(|i| canonical[i as usize]))
            .collect();
        let mut edge_faces: HashMap<(u32, u32), Vec<FaceId>> = HashMap::new();
        for (t, tri) in tris.iter().enumerate() {
            let f = m.face_map[t];
            for e in 0..3 {
                let (u, v) = (tri[e], tri[(e + 1) % 3]);
                let list = edge_faces.entry((u.min(v), u.max(v))).or_default();
                if !list.contains(&f) {
                    list.push(f);
                }
            }
        }
        Some(Self {
            pts,
            tris,
            face_of: m.face_map.clone(),
            edge_faces,
        })
    }

    fn tri_box(&self, t: usize) -> ([f64; 3], [f64; 3]) {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for &i in &self.tris[t] {
            let p = self.pts[i as usize];
            for (k, x) in [p.x, p.y, p.z].into_iter().enumerate() {
                lo[k] = lo[k].min(x);
                hi[k] = hi[k].max(x);
            }
        }
        (lo, hi)
    }
}

/// The open segment `p -> q` crossing the triangle `(a, b, c)`, if it does.
fn segment_crosses_triangle(
    p: Point3,
    q: Point3,
    a: Point3,
    b: Point3,
    c: Point3,
) -> Option<Point3> {
    let d = q - p;
    let e1 = b - a;
    let e2 = c - a;
    let h = d.cross(&e2);
    let det = e1.dot(&h);
    let scale = d.magnitude() * e1.magnitude() * e2.magnitude();
    if !(det.abs() > 1e-12 * scale.max(f64::MIN_POSITIVE)) {
        return None;
    }
    let f = 1.0 / det;
    let s = p - a;
    let u = f * s.dot(&h);
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let qv = s.cross(&e1);
    let v = f * d.dot(&qv);
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = f * e2.dot(&qv);
    if !(0.0..=1.0).contains(&t) {
        return None;
    }
    Some(p + d * t)
}

/// One lifted piece: exact points on both faces' surfaces, in order.
pub(super) struct LiftedPiece {
    points: Vec<Point3>,
    closed: bool,
}

/// The mesh-guided intersection of two operands: lifted pieces per face pair.
pub(super) struct MeshGuide {
    pieces: HashMap<(FaceId, FaceId), Vec<LiftedPiece>>,
    degenerate: HashSet<(FaceId, FaceId)>,
}

impl MeshGuide {
    /// Build the arrangement of `solid_a` and `solid_b` and lift every piece.
    pub(super) fn build(
        model: &BRepModel,
        solid_a: SolidId,
        solid_b: SolidId,
        tolerance: &Tolerance,
    ) -> Option<Self> {
        let a = OperandMesh::of(model, solid_a)?;
        let b = OperandMesh::of(model, solid_b)?;
        let mut degenerate: HashSet<(FaceId, FaceId)> = HashSet::new();

        // Grid over B's triangles.
        let boxes_b: Vec<_> = (0..b.tris.len()).map(|t| b.tri_box(t)).collect();
        let (mut glo, mut ghi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for (lo, hi) in &boxes_b {
            for k in 0..3 {
                glo[k] = glo[k].min(lo[k]);
                ghi[k] = ghi[k].max(hi[k]);
            }
        }
        const CELLS: usize = 64;
        let cell = |x: f64, k: usize| -> usize {
            let span = (ghi[k] - glo[k]).max(1e-9);
            (((x - glo[k]) / span) * CELLS as f64)
                .floor()
                .clamp(0.0, (CELLS - 1) as f64) as usize
        };
        let mut grid: HashMap<(usize, usize, usize), Vec<u32>> = HashMap::new();
        for (t, (lo, hi)) in boxes_b.iter().enumerate() {
            for i in cell(lo[0], 0)..=cell(hi[0], 0) {
                for j in cell(lo[1], 1)..=cell(hi[1], 1) {
                    for k in cell(lo[2], 2)..=cell(hi[2], 2) {
                        grid.entry((i, j, k)).or_default().push(t as u32);
                    }
                }
            }
        }

        // Segments, keyed.
        let mut points: HashMap<Key, Point3> = HashMap::new();
        let mut segments: Vec<(Key, Key, FaceId, FaceId)> = Vec::new();
        let mut seen: HashSet<(u32, u32)> = HashSet::new();
        for ta in 0..a.tris.len() {
            let (lo, hi) = a.tri_box(ta);
            if (0..3).any(|k| hi[k] < glo[k] || lo[k] > ghi[k]) {
                continue;
            }
            let mut cands: Vec<u32> = Vec::new();
            for i in cell(lo[0], 0)..=cell(hi[0], 0) {
                for j in cell(lo[1], 1)..=cell(hi[1], 1) {
                    for k in cell(lo[2], 2)..=cell(hi[2], 2) {
                        if let Some(v) = grid.get(&(i, j, k)) {
                            cands.extend(v.iter().copied());
                        }
                    }
                }
            }
            cands.sort_unstable();
            cands.dedup();
            for tb in cands {
                let (blo, bhi) = boxes_b[tb as usize];
                if (0..3).any(|k| hi[k] < blo[k] || lo[k] > bhi[k]) {
                    continue;
                }
                if !seen.insert((ta as u32, tb)) {
                    continue;
                }
                let ia = a.tris[ta];
                let ib = b.tris[tb as usize];
                let pa = ia.map(|i| a.pts[i as usize]);
                let pb = ib.map(|i| b.pts[i as usize]);
                let mut hits: Vec<(Key, Point3)> = Vec::new();
                for e in 0..3 {
                    // A's edge e against B's triangle, lower vertex first.
                    let (u, v) = (ia[e], ia[(e + 1) % 3]);
                    let (lo_v, hi_v) = (u.min(v), u.max(v));
                    if let Some(x) = segment_crosses_triangle(
                        a.pts[lo_v as usize],
                        a.pts[hi_v as usize],
                        pb[0],
                        pb[1],
                        pb[2],
                    ) {
                        hits.push((
                            Key {
                                edge_side: Side::A,
                                edge: (lo_v, hi_v),
                                tri: tb,
                            },
                            x,
                        ));
                    }
                    // B's edge e against A's triangle, lower vertex first.
                    let (u, v) = (ib[e], ib[(e + 1) % 3]);
                    let (lo_v, hi_v) = (u.min(v), u.max(v));
                    if let Some(x) = segment_crosses_triangle(
                        b.pts[lo_v as usize],
                        b.pts[hi_v as usize],
                        pa[0],
                        pa[1],
                        pa[2],
                    ) {
                        hits.push((
                            Key {
                                edge_side: Side::B,
                                edge: (lo_v, hi_v),
                                tri: ta as u32,
                            },
                            x,
                        ));
                    }
                }
                let pair = (a.face_of[ta], b.face_of[tb as usize]);
                match hits.len() {
                    0 => {}
                    2 => {
                        for (k, x) in &hits {
                            points.entry(*k).or_insert(*x);
                        }
                        segments.push((hits[0].0, hits[1].0, pair.0, pair.1));
                    }
                    _ => {
                        degenerate.insert(pair);
                    }
                }
            }
        }

        // Pieces: chain each face pair's segments by key.
        let mut by_pair: HashMap<(FaceId, FaceId), Vec<(Key, Key)>> = HashMap::new();
        for &(k1, k2, fa, fb) in &segments {
            by_pair.entry((fa, fb)).or_default().push((k1, k2));
        }
        let mut lifted_cache: HashMap<Key, Option<Point3>> = HashMap::new();
        let mut pieces: HashMap<(FaceId, FaceId), Vec<LiftedPiece>> = HashMap::new();
        let mut pairs: Vec<_> = by_pair.keys().copied().collect();
        pairs.sort_unstable();
        for pair in pairs {
            if degenerate.contains(&pair) {
                continue;
            }
            let segs = &by_pair[&pair];
            let mut adj: HashMap<Key, Vec<usize>> = HashMap::new();
            for (i, (k1, k2)) in segs.iter().enumerate() {
                adj.entry(*k1).or_default().push(i);
                adj.entry(*k2).or_default().push(i);
            }
            if adj.values().any(|v| v.len() > 2) {
                degenerate.insert(pair);
                continue;
            }
            let mut used = vec![false; segs.len()];
            let mut starts: Vec<Key> = adj
                .iter()
                .filter(|(_, v)| v.len() == 1)
                .map(|(k, _)| *k)
                .collect();
            starts.sort_unstable();
            let mut rest: Vec<Key> = adj.keys().copied().collect();
            rest.sort_unstable();
            starts.extend(rest);
            let mut chains: Vec<(Vec<Key>, bool)> = Vec::new();
            for start in starts {
                let Some(&first) = adj[&start].iter().find(|&&i| !used[i]) else {
                    continue;
                };
                let mut keys = vec![start];
                let (mut cur, mut seg) = (start, first);
                let mut closed = false;
                loop {
                    used[seg] = true;
                    let (k1, k2) = segs[seg];
                    let next = if k1 == cur { k2 } else { k1 };
                    if next == start {
                        closed = true;
                        break;
                    }
                    keys.push(next);
                    cur = next;
                    match adj[&cur].iter().find(|&&i| !used[i]) {
                        Some(&i) => seg = i,
                        None => break,
                    }
                }
                chains.push((keys, closed));
            }
            let mut lifted_pieces = Vec::new();
            let mut ok = true;
            for (keys, closed) in chains {
                let mut pts = Vec::with_capacity(keys.len() + 1);
                for k in &keys {
                    let lifted = *lifted_cache.entry(*k).or_insert_with(|| {
                        lift_key(model, &a, &b, *k, points.get(k).copied(), tolerance)
                    });
                    match lifted {
                        Some(p) => pts.push(p),
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    break;
                }
                if closed {
                    if let Some(&p0) = pts.first() {
                        pts.push(p0);
                    }
                }
                if pts.len() >= 2 {
                    lifted_pieces.push(LiftedPiece {
                        points: pts,
                        closed,
                    });
                }
            }
            if ok {
                pieces.insert(pair, lifted_pieces);
            } else {
                degenerate.insert(pair);
            }
        }
        join_touching_pieces(&mut pieces, tolerance.distance());
        Some(Self { pieces, degenerate })
    }

    /// The lifted intersection curves of `face_a` (of solid A) and `face_b`
    /// (of solid B): `None` when the guide cannot answer for the pair
    /// (degenerate contact), `Some(empty)` when the meshes do not meet there.
    pub(super) fn curves_for(
        &self,
        face_a: FaceId,
        face_b: FaceId,
        tolerance: &Tolerance,
    ) -> Option<Vec<SurfaceIntersectionCurve>> {
        if self.degenerate.contains(&(face_a, face_b)) {
            return None;
        }
        let Some(pieces) = self.pieces.get(&(face_a, face_b)) else {
            return Some(Vec::new());
        };
        let mut out = Vec::with_capacity(pieces.len());
        for piece in pieces {
            let curve = fit_lifted_piece(&piece.points, piece.closed, tolerance)?;
            if super::pipeline_trace_enabled() {
                let r = curve.parameter_range();
                eprintln!(
                    "[bool]     lifted piece ({face_a},{face_b}): {} points {:?} .. {:?}; curve {:?} .. {:?}",
                    piece.points.len(),
                    piece.points.first(),
                    piece.points.last(),
                    curve.point_at(r.start).ok(),
                    curve.point_at(r.end).ok()
                );
            }
            let n = piece.points.len().max(2);
            let params = vec![(0.0, 0.0); n];
            out.push(SurfaceIntersectionCurve {
                curve,
                on_surface_a: create_parametric_curve(&params),
                on_surface_b: create_parametric_curve(&params),
                crossings: Vec::new(),
            });
        }
        Some(out)
    }
}

/// Join the open pieces of one face pair that meet at a point where no other
/// piece -- of any pair -- ends: there the chain only touched a face
/// boundary (a slot wall tangent to a rim), crossing nothing, and a vertex
/// there would sit on an edge that is never split. A point where pieces of
/// two pairs end is a real corner and joins nothing. Pieces that close up
/// become closed.
fn join_touching_pieces(pieces: &mut HashMap<(FaceId, FaceId), Vec<LiftedPiece>>, tol: f64) {
    let near = |a: &Point3, b: &Point3| (*a - *b).magnitude() <= tol;
    // A piece of no length is no cut: where a cap only grazes a plane at a
    // rim's touch point its chain is that point, and its two ends made the
    // touch read as a corner of two pairs.
    for list in pieces.values_mut() {
        list.retain(|p| {
            let Some(first) = p.points.first() else {
                return false;
            };
            p.points.iter().any(|q| !near(q, first))
        });
    }
    // Every open piece end, with its pair.
    let mut ends: Vec<((FaceId, FaceId), Point3)> = Vec::new();
    for (&pair, list) in pieces.iter() {
        for piece in list.iter().filter(|p| !p.closed) {
            if let (Some(&a), Some(&b)) = (piece.points.first(), piece.points.last()) {
                ends.push((pair, a));
                ends.push((pair, b));
            }
        }
    }
    let lone_meeting = |pair: (FaceId, FaceId), at: &Point3| -> bool {
        let here: Vec<&((FaceId, FaceId), Point3)> =
            ends.iter().filter(|(_, q)| near(q, at)).collect();
        here.len() == 2 && here.iter().all(|(p, _)| *p == pair)
    };
    let mut keys: Vec<(FaceId, FaceId)> = pieces.keys().copied().collect();
    keys.sort_unstable();
    for pair in keys {
        let Some(list) = pieces.get_mut(&pair) else {
            continue;
        };
        loop {
            // Find two open pieces sharing a lone meeting point.
            let mut found: Option<(usize, usize)> = None;
            'search: for i in 0..list.len() {
                for j in (i + 1)..list.len() {
                    if list[i].closed || list[j].closed {
                        continue;
                    }
                    let (Some(ie), Some(je)) = (
                        list[i].points.first().zip(list[i].points.last()),
                        list[j].points.first().zip(list[j].points.last()),
                    ) else {
                        continue;
                    };
                    for at in [ie.0, ie.1] {
                        if (near(at, je.0) || near(at, je.1)) && lone_meeting(pair, at) {
                            found = Some((i, j));
                            break 'search;
                        }
                    }
                }
            }
            let Some((i, j)) = found else {
                break;
            };
            let second = list.remove(j);
            let first = &mut list[i];
            let (Some(&f0), Some(&f1)) = (first.points.first(), first.points.last()) else {
                break;
            };
            let (Some(&s0), Some(&s1)) = (second.points.first(), second.points.last()) else {
                break;
            };
            let mut a = first.points.clone();
            let mut b = second.points;
            // Orient so that a's last point meets b's first.
            let meets = |x: &Point3, y: &Point3| near(x, y) && lone_meeting(pair, x);
            if meets(&f1, &s0) {
            } else if meets(&f1, &s1) {
                b.reverse();
            } else if meets(&f0, &s1) {
                std::mem::swap(&mut a, &mut b);
            } else {
                // f0 meets s0.
                a.reverse();
            }
            a.extend(b.into_iter().skip(1));
            let closed = match (a.first(), a.last()) {
                (Some(x), Some(y)) => a.len() > 3 && near(x, y),
                _ => false,
            };
            first.points = a;
            first.closed = closed;
        }
    }
}

/// A NURBS through the lifted points whose ends are EXACTLY the first and
/// last points (the exact corners), so pieces meeting there share a point.
fn fit_lifted_piece(
    points: &[Point3],
    closed: bool,
    tolerance: &Tolerance,
) -> Option<Box<dyn Curve>> {
    use crate::primitives::curve::{Line, NurbsCurve};
    // Consecutive points closer than the tolerance are one point.
    let mut pts: Vec<Point3> = Vec::with_capacity(points.len());
    for &p in points {
        if pts.last().map_or(true, |q: &Point3| {
            (p - *q).magnitude() > tolerance.distance()
        }) {
            pts.push(p);
        }
    }
    // A closed piece ends EXACTLY where it starts.
    if closed {
        if let (Some(&p0), Some(last)) = (points.first(), pts.last_mut()) {
            *last = p0;
        }
        if pts.len() < 4 {
            return None;
        }
    }
    if pts.len() < 2 {
        return None;
    }
    if pts.len() == 2 {
        return Some(Box::new(Line::new(pts[0], pts[1])));
    }
    let mut fitted = NurbsCurve::fit_to_points(&pts, 3, tolerance.distance()).ok()?;
    // Pin the ends: a clamped NURBS ends at its end control points.
    let (first, last) = (pts[0], pts[pts.len() - 1]);
    if let Some(c) = fitted.control_points.first_mut() {
        *c = first;
    }
    if let Some(c) = fitted.control_points.last_mut() {
        *c = last;
    }
    Some(Box::new(fitted))
}

/// Lift a key's mesh point onto the exact geometry.
///
/// The key's point lies on mesh edge `e` of one operand and triangle `t` of
/// the other. When `e` lies inside one face of its operand, the point is
/// lifted onto that face's surface and the other operand's face surface (the
/// face of `t`) by alternating projection. When `e` lies on a B-Rep edge (its
/// triangles belong to two faces), the point is the EXACT corner where that
/// B-Rep edge meets the surface of `t`'s face.
fn lift_key(
    model: &BRepModel,
    a: &OperandMesh,
    b: &OperandMesh,
    key: Key,
    raw: Option<Point3>,
    tolerance: &Tolerance,
) -> Option<Point3> {
    let raw = raw?;
    let (edge_mesh, tri_mesh) = match key.edge_side {
        Side::A => (a, b),
        Side::B => (b, a),
    };
    let tri_face = *tri_mesh.face_of.get(key.tri as usize)?;
    let edge_faces = edge_mesh.edge_faces.get(&key.edge)?;
    let surface_of = |f: FaceId| {
        model
            .faces
            .get(f)
            .and_then(|face| model.surfaces.get(face.surface_id))
    };
    let partner = surface_of(tri_face)?;
    match edge_faces.as_slice() {
        [own] => {
            let own = surface_of(*own)?;
            alternating_projection(own, partner, raw, tolerance)
        }
        [f1, f2] => corner_on_shared_edge(model, *f1, *f2, partner, raw, tolerance),
        _ => None,
    }
}

/// The point on both surfaces nearest `p`, by alternating projection.
fn alternating_projection(
    s1: &dyn Surface,
    s2: &dyn Surface,
    p: Point3,
    tolerance: &Tolerance,
) -> Option<Point3> {
    let foot = |s: &dyn Surface, x: Point3| -> Option<Point3> {
        let (u, v) = s.closest_point(&x, *tolerance).ok()?;
        s.point_at(u, v).ok()
    };
    let mut q = p;
    for _ in 0..60 {
        let q1 = foot(s1, q)?;
        let q2 = foot(s2, q1)?;
        let next = Point3::new(
            0.5 * (q1.x + q2.x),
            0.5 * (q1.y + q2.y),
            0.5 * (q1.z + q2.z),
        );
        let step = (next - q).magnitude();
        q = next;
        if step < tolerance.distance() * 1e-3 {
            break;
        }
    }
    let off = (foot(s1, q)? - q)
        .magnitude()
        .max((foot(s2, q)? - q).magnitude());
    (off <= tolerance.distance()).then_some(q)
}

/// Where the B-Rep edge shared by faces `f1` and `f2` meets `partner`, near
/// `p`.
fn corner_on_shared_edge(
    model: &BRepModel,
    f1: FaceId,
    f2: FaceId,
    partner: &dyn Surface,
    p: Point3,
    tolerance: &Tolerance,
) -> Option<Point3> {
    let edges_of = |f: FaceId| -> HashSet<EdgeId> {
        model
            .faces
            .get(f)
            .map(|face| {
                face.all_loops()
                    .into_iter()
                    .filter_map(|l| model.loops.get(l))
                    .flat_map(|l| l.edges.iter().copied())
                    .collect()
            })
            .unwrap_or_default()
    };
    let shared: Vec<EdgeId> = edges_of(f1).intersection(&edges_of(f2)).copied().collect();
    let mut best: Option<(f64, Point3)> = None;
    for eid in shared {
        let Some(edge) = model.edges.get(eid) else {
            continue;
        };
        let Some(curve) = model.curves.get(edge.curve_id) else {
            continue;
        };
        // The mesh point is within a chord of the edge: search near it.
        let band = 1.0;
        if let Some(q) = super::clip_curve::edge_meets_surface_near(
            curve,
            edge.param_range.start,
            edge.param_range.end,
            partner,
            p,
            band,
            tolerance,
        ) {
            let d = (q - p).magnitude();
            if best.map_or(true, |(bd, _)| d < bd) {
                best = Some((d, q));
            }
        }
    }
    best.map(|(_, q)| q)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    /// Two pieces of one face pair that meet where no other piece ends are
    /// one cut: the chain only TOUCHED a face boundary there. A slot whose
    /// inner wall is tangent to a barrel's rim (w05) was cut into four
    /// pieces meeting at the two touch points, a vertex landed on each rim
    /// where nothing crosses it, and the slot walls came loose from the
    /// barrel as their own shell (2026-12-10). Where pieces of two pairs
    /// meet -- a real corner -- nothing is joined.
    ///
    /// Mutation: skip the join -> two pieces for pair P -> RED.
    #[test]
    fn pieces_meeting_where_nothing_else_ends_are_one_cut() {
        let p = |x: f64, y: f64| Point3::new(x, y, 0.0);
        let piece = |pts: Vec<Point3>| LiftedPiece {
            points: pts,
            closed: false,
        };
        let pair_p: (FaceId, FaceId) = (0, 5);
        let pair_q: (FaceId, FaceId) = (0, 7);
        let mut pieces: HashMap<(FaceId, FaceId), Vec<LiftedPiece>> = HashMap::new();
        // P: two pieces touching at (0, 0); the first also ends at (1, 1),
        // where Q's piece starts (a real corner).
        pieces.insert(
            pair_p,
            vec![
                piece(vec![p(1.0, 1.0), p(0.5, 0.2), p(0.0, 0.0)]),
                piece(vec![p(0.0, 0.0), p(-0.5, 0.2), p(-1.0, 1.0)]),
            ],
        );
        pieces.insert(pair_q, vec![piece(vec![p(1.0, 1.0), p(1.0, 2.0)])]);
        // R only grazes at the touch point: a piece of no length, no cut.
        let pair_r: (FaceId, FaceId) = (1, 5);
        pieces.insert(pair_r, vec![piece(vec![p(0.0, 0.0), p(0.0, 0.0)])]);
        join_touching_pieces(&mut pieces, 1e-9);
        let joined = &pieces[&pair_p];
        assert_eq!(joined.len(), 1, "P's two pieces are one cut");
        let pts = &joined[0].points;
        assert_eq!(pts.len(), 5, "the shared point once: {pts:?}");
        assert!(
            pts.contains(&p(0.0, 0.0)) && pts.contains(&p(1.0, 1.0)) && pts.contains(&p(-1.0, 1.0)),
            "{pts:?}"
        );
        assert_eq!(pieces[&pair_q].len(), 1, "the corner joins nothing");
    }

    /// A mesh edge along a B-Rep edge belongs to BOTH faces of that edge:
    /// that is how a key on it is recognised as a corner and lifted to the
    /// exact point where the edge meets the other operand. A box meshed face
    /// by face (each face its own vertices, for its own flat normal) gave
    /// every such mesh edge one face, so the pocket's lifted pieces ended by
    /// alternating projection 4.2e-5 past the box's edges, the edges were
    /// split there, and the weld dragged their vertices off the box's planes
    /// (eight NURBS barrel pockets invalid, 2026-12-10).
    ///
    /// Mutation: key the mesh by the tessellator's vertex indices again ->
    /// one face per box-edge mesh edge -> RED.
    #[test]
    fn a_box_edge_is_seen_by_both_of_its_faces() {
        let mut model = BRepModel::new();
        let solid = match TopologyBuilder::new(&mut model)
            .create_box_3d(2.0, 2.0, 2.0)
            .expect("box")
        {
            GeometryId::Solid(s) => s,
            other => panic!("not a solid: {other:?}"),
        };
        let mesh = OperandMesh::of(&model, solid).expect("mesh");
        let on_face = |c: f64| (c.abs() - 1.0).abs() < 1e-9;
        let mut along_edges = 0;
        for (&(u, v), faces) in &mesh.edge_faces {
            let (p, q) = (mesh.pts[u as usize], mesh.pts[v as usize]);
            let shared = [(p.x, q.x), (p.y, q.y), (p.z, q.z)]
                .into_iter()
                .filter(|&(a, b)| on_face(a) && (a - b).abs() < 1e-12)
                .count();
            if shared >= 2 {
                along_edges += 1;
                assert_eq!(
                    faces.len(),
                    2,
                    "mesh edge {p:?} -> {q:?} lies along a box edge: {faces:?}"
                );
            }
        }
        assert!(
            along_edges >= 12,
            "the box's 12 edges are meshed ({along_edges})"
        );
    }
}

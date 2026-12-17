//! Joining the kept faces into bodies, as the peer-body contract lays them
//! out (`Roshera-vault/specs/2026-12-16-general-boolean-port.md`, "Peer
//! bodies: the contract"):
//! - where more than two faces use one piece (bodies touching along an
//!   edge), each use pairs with its neighbour across the wedge of material
//!   both bound;
//! - coplanar faces of one body that share a piece used by those two alone
//!   merge into one face, its loops traced again;
//! - every piece is used twice in opposite directions, or by pairs of uses;
//! - a sheet is the faces joined across each piece to their partners; one
//!   with positive volume is a body, one with negative volume a void, hosted
//!   by the smallest body round it;
//! - each body keeps its own copy of every vertex and edge: an edge copy per
//!   pair of uses, a vertex copy per fan of edge copies its faces' corners
//!   join, so bodies touching along an edge or at a point share nothing.
//!
//! Ported from springrep `src/boolean/sew.rs` (`uses`, `pair_uses`,
//! `around_uses`, `merge_same_domain`/`merge_group`, `check_uses`, the sheet
//! union-find, volume signs, `THIN` sheets, void hosting) and
//! `src/boolean/unify.rs` (the same-surface merge) (MIT OR Apache-2.0,
//! Copyright (c) 2026 Springcraft, Inc.). See `geometry-engine/NOTICE`.
//!
//! Departure, by the contract: springrep joins sheets that touch along an
//! edge or at a vertex into one solid that shares the contact's vertices and
//! edges (`build` with `share`); here each sheet is a body of its own with
//! its own copies. Radial order is read from exact plane directions, not a
//! step into curved faces.

// Reason: faces, loops, uses and union-find parents are indexed by
// positions bounded by their own lengths, built together here.
#![allow(clippy::indexing_slicing)]

use std::collections::BTreeMap;

use super::arrange::{self, Half};
use super::classify::{self, RayFace};
use super::domain::Where;
use super::error::GeneralBooleanError;
use super::planar::{KeptFace, Selected};
use super::tol;
use crate::math::{Point3, Vector2, Vector3};

type Result<T> = std::result::Result<T, GeneralBooleanError>;

/// The average thickness below which a separate sheet of a result holds no
/// material (springrep's `THIN`).
const THIN: f64 = 10.0 * tol::LINEAR;

/// A face's use of a piece: the face, the loop and the half-edge.
type Use = (usize, usize, usize);

/// A face of the result, its loops along edge copies.
#[derive(Clone, Debug)]
pub(crate) struct SewnFace {
    pub origin: Point3,
    pub normal: Vector3,
    /// Each loop as `(edge copy, runs from the copy's first vertex)`, outer
    /// first.
    pub loops: Vec<Vec<(usize, bool)>>,
}

/// The bodies to write: vertex copies, edge copies between them, faces, and
/// which faces make each body and each void.
#[derive(Clone, Debug)]
pub(crate) struct Sewn {
    pub points: Vec<Point3>,
    pub edges: Vec<(usize, usize)>,
    pub faces: Vec<SewnFace>,
    /// Each body's faces, the first body the outer one.
    pub bodies: Vec<Vec<usize>>,
    pub voids: Vec<Vec<usize>>,
}

fn find(p: &mut [usize], i: usize) -> usize {
    let mut r = i;
    while p[r] != r {
        r = p[r];
    }
    let mut k = i;
    while p[k] != r {
        let nx = p[k];
        p[k] = r;
        k = nx;
    }
    r
}

fn join(p: &mut [usize], a: usize, c: usize) {
    let (a, c) = (find(p, a), find(p, c));
    if a != c {
        p[a.max(c)] = a.min(c);
    }
}

/// Each piece's uses.
fn uses(faces: &[KeptFace]) -> BTreeMap<usize, Vec<Use>> {
    let mut out: BTreeMap<usize, Vec<Use>> = BTreeMap::new();
    for (fi, f) in faces.iter().enumerate() {
        for (li, l) in f.loops.iter().enumerate() {
            for (ti, h) in l.iter().enumerate() {
                out.entry(h.piece).or_default().push((fi, li, ti));
            }
        }
    }
    out
}

fn half(faces: &[KeptFace], (f, l, t): Use) -> Half {
    faces[f].loops[l][t]
}

fn unit(v: Vector3) -> Option<Vector3> {
    let n = v.magnitude();
    (n.is_finite() && n > 0.0).then(|| v * (1.0 / n))
}

/// Where more than two faces use one piece, each use's partner across the
/// wedge of material both bound (springrep's `pair_uses`): the faces are
/// ordered round the piece by the direction each runs into its material,
/// and a face whose material lies ahead of it turning about the piece pairs
/// with the next.
fn pair_uses(faces: &[KeptFace], sel: &Selected) -> Result<BTreeMap<Use, Use>> {
    let mut out = BTreeMap::new();
    for (piece, us) in uses(faces) {
        if us.len() <= 2 {
            continue;
        }
        let (a, b) = sel.pieces[piece];
        let refused = || {
            let m = (sel.points[a] + sel.points[b]) * 0.5;
            GeneralBooleanError::Sew(format!(
                "the {} faces round the edge through ({:.6}, {:.6}, {:.6}) do not pair off",
                us.len(),
                m.x,
                m.y,
                m.z
            ))
        };
        if us.len() % 2 == 1 {
            return Err(refused());
        }
        let u = unit(sel.points[b] - sel.points[a]).ok_or_else(refused)?;
        let e1 = unit(u.perpendicular()).ok_or_else(refused)?;
        let e2 = u.cross(&e1);
        let mut round: Vec<(f64, usize, bool)> = Vec::with_capacity(us.len());
        for (i, &x) in us.iter().enumerate() {
            let h = half(faces, x);
            let n = faces[x.0].normal;
            let travel = unit(sel.points[h.to] - sel.points[h.from]).ok_or_else(refused)?;
            let into = n.cross(&travel);
            let theta = into.dot(&e2).atan2(into.dot(&e1));
            let ahead = n.dot(&u.cross(&into)) < 0.0;
            round.push((theta, i, ahead));
        }
        round.sort_by(|p, q| p.0.total_cmp(&q.0).then(p.1.cmp(&q.1)));
        let k = round.len();
        let mut partner = vec![usize::MAX; k];
        for j in 0..k {
            partner[j] = if round[j].2 {
                (j + 1) % k
            } else {
                (j + k - 1) % k
            };
        }
        for j in 0..k {
            let p = partner[j];
            let (x, y) = (us[round[j].1], us[round[p].1]);
            if partner[p] != j || half(faces, x).from == half(faces, y).from {
                return Err(refused());
            }
            out.insert(x, y);
        }
    }
    Ok(out)
}

/// Whether every vertex of face `g` lies within `LINEAR` of face `f`'s
/// plane and the two face one way.
fn same_plane(faces: &[KeptFace], points: &[Point3], f: usize, g: usize) -> bool {
    let (x, y) = (&faces[f], &faces[g]);
    x.normal.dot(&y.normal) > 0.0
        && y.loops
            .iter()
            .flatten()
            .all(|h| x.normal.dot(&(points[h.from] - x.origin)).abs() <= tol::LINEAR)
}

/// Coplanar neighbours merged: faces on one plane, facing one way, that
/// share a piece only they use, become one face whose loops are traced
/// again from what is left when each such piece's two uses cancel. A face
/// that runs along a piece both ways is traced again alone.
fn merge_coplanar(faces: Vec<KeptFace>, sel: &Selected) -> Result<Vec<KeptFace>> {
    let n = faces.len();
    let mut parent: Vec<usize> = (0..n).collect();
    let mut again = vec![false; n];
    let all = uses(&faces);
    for us in all.values() {
        if us.len() != 2 {
            continue;
        }
        let (f, g) = (us[0].0, us[1].0);
        if f == g {
            again[f] = true;
        } else if same_plane(&faces, &sel.points, f, g) && same_plane(&faces, &sel.points, g, f) {
            join(&mut parent, f, g);
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for f in 0..n {
        let r = find(&mut parent, f);
        groups.entry(r).or_default().push(f);
    }
    let mut out = Vec::with_capacity(n);
    for (_, group) in groups {
        if group.len() == 1 && !again[group[0]] {
            out.push(faces[group[0]].clone());
            continue;
        }
        let base = &faces[group[0]];
        let mut hs: Vec<Half> = group
            .iter()
            .flat_map(|&f| faces[f].loops.iter().flatten().copied())
            .collect();
        // Each piece only the group uses, both ways, is inside the merged
        // face; a contact (more uses) stays.
        let mut gone = vec![false; hs.len()];
        for i in 0..hs.len() {
            if gone[i] || all.get(&hs[i].piece).map_or(0, Vec::len) != 2 {
                continue;
            }
            if let Some(j) = (i + 1..hs.len()).find(|&j| !gone[j] && hs[j] == hs[i].reversed()) {
                gone[i] = true;
                gone[j] = true;
            }
        }
        let mut k = 0;
        hs.retain(|_| {
            k += 1;
            !gone[k - 1]
        });
        let at = |v: usize| base.uv(sel.points[v]);
        let regions = arrange::trace(&at, hs, Vec::new()).map_err(|e| {
            GeneralBooleanError::Sew(format!("merging coplanar faces: {}", e.what()))
        })?;
        for loops in regions {
            out.push(KeptFace {
                loops,
                ..base.clone()
            });
        }
    }
    Ok(out)
}

/// Every piece used twice in opposite directions, or by pairs of uses that
/// run opposite ways.
fn check_uses(faces: &[KeptFace], sel: &Selected, partners: &BTreeMap<Use, Use>) -> Result<()> {
    for (piece, us) in uses(faces) {
        let ok = if us.len() == 2 {
            half(faces, us[0]).from == half(faces, us[1]).to
        } else {
            us.len() > 2 && us.iter().all(|u| partners.contains_key(u))
        };
        if !ok {
            let (a, b) = sel.pieces[piece];
            let m = (sel.points[a] + sel.points[b]) * 0.5;
            let by: Vec<String> = us
                .iter()
                .map(|u| format!("operand {} face {}", faces[u.0].from.0, faces[u.0].from.1))
                .collect();
            return Err(GeneralBooleanError::Sew(format!(
                "the edge (piece {piece}) through ({:.6}, {:.6}, {:.6}) would be used by {} faces{} ({})",
                m.x,
                m.y,
                m.z,
                us.len(),
                if us.len() == 2 {
                    " in the same direction"
                } else {
                    ""
                },
                by.join(", ")
            )));
        }
    }
    Ok(())
}

/// A face's area, its loops' shoelace sums in its plane seen from outside.
fn face_area(f: &KeptFace, points: &[Point3]) -> f64 {
    f.loops
        .iter()
        .map(|l| {
            let poly: Vec<Vector2> = l.iter().map(|h| f.uv(points[h.from])).collect();
            arrange::polygon_area(&poly)
        })
        .sum()
}

/// Where `p` lies relative to a kept face.
fn locate(f: &KeptFace, points: &[Point3], p: Point3) -> Where {
    if f.normal.dot(&(p - f.origin)).abs() > tol::LINEAR {
        return Where::Outside;
    }
    let q = f.uv(p);
    let mut inside = false;
    for l in &f.loops {
        let poly: Vec<Vector2> = l.iter().map(|h| f.uv(points[h.from])).collect();
        let m = poly.len();
        if (0..m).any(|i| arrange::segment_distance(q, poly[i], poly[(i + 1) % m]) <= tol::LINEAR) {
            return Where::Boundary;
        }
        if arrange::inside_polygon(&poly, q) {
            inside = !inside;
        }
    }
    if inside {
        Where::Inside(q)
    } else {
        Where::Outside
    }
}

fn face_box(f: &KeptFace, points: &[Point3]) -> (Point3, Point3) {
    let mut lo = Vector3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
    let mut hi = -lo;
    for h in f.loops.iter().flatten() {
        lo = lo.min(&points[h.from]);
        hi = hi.max(&points[h.from]);
    }
    let pad = Vector3::new(tol::LINEAR, tol::LINEAR, tol::LINEAR);
    (lo - pad, hi + pad)
}

/// The vertices a merge leaves in the middle of a straight edge taken out:
/// where exactly two corners of the result meet at a vertex (the two faces
/// of one edge, nothing else touching there), and the two pieces through it
/// run straight on (the vertex within `LINEAR` of the line through their far
/// ends), the two pieces become one, in both faces. A contact, where more
/// faces meet, keeps its vertex. Merged neighbours that were cut apart leave
/// such vertices, a tolerance apart where faces a hair apart cut them, and
/// they bound nothing.
fn drop_straight_vertices(faces: &mut [KeptFace], sel: &mut Selected) {
    loop {
        let mut corners: BTreeMap<usize, usize> = BTreeMap::new();
        for h in faces.iter().flat_map(|f| f.loops.iter().flatten()) {
            *corners.entry(h.to).or_default() += 1;
        }
        let all = uses(faces);
        let straight = |u: usize, v: usize, w: usize| {
            let (a, b, q) = (sel.points[u], sel.points[w], sel.points[v]);
            let ab = b - a;
            let len2 = ab.dot(&ab);
            len2 > 0.0 && {
                let t = (q - a).dot(&ab) / len2;
                t > 0.0 && t < 1.0 && q.distance(&(a + ab * t)) <= tol::LINEAR
            }
        };
        // One such vertex: the face, loop and position of the half-edge into
        // it.
        let mut found: Option<(usize, usize, usize)> = None;
        'search: for (fi, f) in faces.iter().enumerate() {
            for (li, l) in f.loops.iter().enumerate() {
                let m = l.len();
                if m <= 3 {
                    continue;
                }
                for ti in 0..m {
                    let (h1, h2) = (l[ti], l[(ti + 1) % m]);
                    let v = h1.to;
                    if corners.get(&v) == Some(&2)
                        && h1.piece != h2.piece
                        && all.get(&h1.piece).map_or(0, Vec::len) == 2
                        && all.get(&h2.piece).map_or(0, Vec::len) == 2
                        && straight(h1.from, v, h2.to)
                    {
                        found = Some((fi, li, ti));
                        break 'search;
                    }
                }
            }
        }
        let Some((fi, li, ti)) = found else {
            return;
        };
        let l = &faces[fi].loops[li];
        let (h1, h2) = (l[ti], l[(ti + 1) % l.len()]);
        let piece = sel.pieces.len();
        sel.pieces.push((h1.from, h2.to));
        // Every corner at the vertex: this one, and the other face's, which
        // runs the two pieces the other way.
        for f in faces.iter_mut() {
            for l in f.loops.iter_mut() {
                let m = l.len();
                let Some(k) = (0..m).find(|&k| {
                    let (x, y) = (l[k], l[(k + 1) % m]);
                    x.to == h1.to
                        && ((x.piece == h1.piece && y.piece == h2.piece)
                            || (x.piece == h2.piece && y.piece == h1.piece))
                }) else {
                    continue;
                };
                let joined = Half {
                    piece,
                    from: l[k].from,
                    to: l[(k + 1) % m].to,
                };
                let next = (k + 1) % m;
                l[k] = joined;
                l.remove(next);
            }
        }
    }
}

/// The kept faces joined into bodies and voids, each with its own copies of
/// its vertices and edges.
pub(crate) fn sew(mut sel: Selected) -> Result<Sewn> {
    let mut faces = merge_coplanar(sel.faces.clone(), &sel)?;
    drop_straight_vertices(&mut faces, &mut sel);
    loop {
        let partners = pair_uses(&faces, &sel)?;
        check_uses(&faces, &sel, &partners)?;
        let n = faces.len();
        let all = uses(&faces);
        // Sheets: faces joined across each piece to their partners.
        let mut parent: Vec<usize> = (0..n).collect();
        for us in all.values() {
            if us.len() == 2 {
                join(&mut parent, us[0].0, us[1].0);
            }
        }
        for (u, p) in &partners {
            join(&mut parent, u.0, p.0);
        }
        let mut sheets: Vec<Vec<usize>> = Vec::new();
        let mut index: BTreeMap<usize, usize> = BTreeMap::new();
        let mut sheet_of = vec![0usize; n];
        for (f, s) in sheet_of.iter_mut().enumerate() {
            let r = find(&mut parent, f);
            let k = *index.entry(r).or_insert_with(|| {
                sheets.push(Vec::new());
                sheets.len() - 1
            });
            sheets[k].push(f);
            *s = k;
        }
        // Each sheet's volume, positive where it bounds material from
        // outside, and its area.
        let areas: Vec<f64> = faces.iter().map(|f| face_area(f, &sel.points)).collect();
        let volumes: Vec<f64> = sheets
            .iter()
            .map(|s| {
                s.iter()
                    .map(|&f| faces[f].normal.dot(&faces[f].origin) * areas[f] / 3.0)
                    .sum()
            })
            .collect();
        let flat: Vec<bool> = sheets
            .iter()
            .zip(&volumes)
            .map(|(s, &v)| {
                let area: f64 = s.iter().map(|&f| areas[f]).sum();
                v.abs() <= THIN * tol::MODEL_SIZE * tol::MODEL_SIZE && 2.0 * v.abs() <= THIN * area
            })
            .collect();
        if flat.iter().any(|&x| x) && !flat.iter().all(|&x| x) {
            faces = faces
                .into_iter()
                .enumerate()
                .filter(|(i, _)| !flat[sheet_of[*i]])
                .map(|(_, f)| f)
                .collect();
            continue;
        }
        let bodies: Vec<usize> = (0..sheets.len()).filter(|&k| volumes[k] > 0.0).collect();
        if bodies.is_empty() {
            return Err(GeneralBooleanError::EmptyResult);
        }
        // A void lies in the smallest body round it.
        let mut voids: Vec<usize> = Vec::new();
        for k in (0..sheets.len()).filter(|&k| volumes[k] <= 0.0) {
            let f0 = &faces[sheets[k][0]];
            let polys: Vec<Vec<Vector2>> = f0
                .loops
                .iter()
                .map(|l| l.iter().map(|h| f0.uv(sel.points[h.from])).collect())
                .collect();
            let (q, _) = arrange::interior_point(&polys).ok_or_else(|| {
                GeneralBooleanError::Sew("a void's face has no interior point".into())
            })?;
            let probe = f0.origin + f0.e1 * q.x + f0.e2 * q.y;
            let host = bodies
                .iter()
                .copied()
                .filter(|&b| {
                    let rays: Vec<RayFace> = sheets[b]
                        .iter()
                        .map(|&f| {
                            let face = &faces[f];
                            let pts = &sel.points;
                            RayFace {
                                origin: face.origin,
                                normal: face.normal,
                                bbox: face_box(face, pts),
                                locate: Box::new(move |p| locate(face, pts, p)),
                            }
                        })
                        .collect();
                    classify::contains(&rays, probe) == Some(true)
                })
                .min_by(|&a, &b| volumes[a].total_cmp(&volumes[b]));
            if host.is_none() {
                return Err(GeneralBooleanError::Sew(
                    "a shell encloses negative volume and lies in no body".into(),
                ));
            }
            voids.push(k);
        }
        return Ok(copies(&faces, &sel, &partners, &sheets, &bodies, &voids));
    }
}

/// The edge and vertex copies: one edge copy per piece and pair of uses,
/// one vertex copy per fan of edge copies at a vertex.
fn copies(
    faces: &[KeptFace],
    sel: &Selected,
    partners: &BTreeMap<Use, Use>,
    sheets: &[Vec<usize>],
    bodies: &[usize],
    voids: &[usize],
) -> Sewn {
    let mut copy_of: BTreeMap<Use, usize> = BTreeMap::new();
    let mut edge_piece: Vec<usize> = Vec::new();
    for (piece, us) in uses(faces) {
        for &u in &us {
            if copy_of.contains_key(&u) {
                continue;
            }
            let c = edge_piece.len();
            edge_piece.push(piece);
            copy_of.insert(u, c);
            let mate = if us.len() == 2 {
                us.iter().copied().find(|&x| x != u)
            } else {
                partners.get(&u).copied()
            };
            if let Some(m) = mate {
                copy_of.insert(m, c);
            }
        }
    }
    // Fans: an edge copy's end at a vertex, joined to the next copy at each
    // corner of a face's loop there.
    let mut ends: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    for (c, &piece) in edge_piece.iter().enumerate() {
        let (a, b) = sel.pieces[piece];
        for v in [a, b] {
            let k = ends.len();
            ends.entry((v, c)).or_insert(k);
        }
    }
    let mut parent: Vec<usize> = (0..ends.len()).collect();
    for (fi, f) in faces.iter().enumerate() {
        for (li, l) in f.loops.iter().enumerate() {
            let m = l.len();
            for ti in 0..m {
                let next = (ti + 1) % m;
                let v = l[ti].to;
                let (Some(&c0), Some(&c1)) =
                    (copy_of.get(&(fi, li, ti)), copy_of.get(&(fi, li, next)))
                else {
                    continue;
                };
                if let (Some(&x), Some(&y)) = (ends.get(&(v, c0)), ends.get(&(v, c1))) {
                    join(&mut parent, x, y);
                }
            }
        }
    }
    let mut points: Vec<Point3> = Vec::new();
    let mut vertex_of_root: BTreeMap<usize, usize> = BTreeMap::new();
    let mut vertex_at: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    for (&(v, c), &k) in &ends {
        let r = find(&mut parent, k);
        let id = *vertex_of_root.entry(r).or_insert_with(|| {
            points.push(sel.points[v]);
            points.len() - 1
        });
        vertex_at.insert((v, c), id);
    }
    let edges: Vec<(usize, usize)> = edge_piece
        .iter()
        .enumerate()
        .map(|(c, &piece)| {
            let (a, b) = sel.pieces[piece];
            (
                vertex_at.get(&(a, c)).copied().unwrap_or(usize::MAX),
                vertex_at.get(&(b, c)).copied().unwrap_or(usize::MAX),
            )
        })
        .collect();
    let sewn_faces: Vec<SewnFace> = faces
        .iter()
        .enumerate()
        .map(|(fi, f)| SewnFace {
            origin: f.origin,
            normal: f.normal,
            loops: f
                .loops
                .iter()
                .enumerate()
                .map(|(li, l)| {
                    l.iter()
                        .enumerate()
                        .map(|(ti, h)| {
                            let c = copy_of.get(&(fi, li, ti)).copied().unwrap_or(usize::MAX);
                            (c, h.from == sel.pieces[h.piece].0)
                        })
                        .collect()
                })
                .collect(),
        })
        .collect();
    Sewn {
        points,
        edges,
        faces: sewn_faces,
        bodies: bodies.iter().map(|&k| sheets[k].clone()).collect(),
        voids: voids.iter().map(|&k| sheets[k].clone()).collect(),
    }
}

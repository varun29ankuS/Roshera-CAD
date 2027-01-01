//! Joining the kept faces into bodies, as the peer-body contract lays them
//! out (`Roshera-vault/specs/2026-12-16-general-boolean-port.md`, "Peer
//! bodies: the contract"):
//! - where more than two faces use one piece (bodies touching along an
//!   edge), each use pairs with its neighbour across the wedge of material
//!   both bound;
//! - faces of one body on the same surface that share a piece used by those
//!   two alone merge into one face, its loops traced again: coplanar faces,
//!   and regions of one operand face;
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
//! its own copies. Radial order is read from the faces' outward normals and
//! the piece's direction at its middle. A planar face's area and volume are
//! the shoelace sums of P3c; a curved face's are integrated over its chart
//! ([`face_measure`]), which only signs sheets and sizes their hosts.

// Reason: faces, loops, uses and union-find parents are indexed by
// positions bounded by their own lengths, built together here.
#![allow(clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::f64::consts::TAU;

use super::arrange::{self, Half};
use super::chart::Chart;
use super::classify::{self, RayFace, RaySurface};
use super::csi;
use super::domain::Where;
use super::error::GeneralBooleanError;
use super::piece::{smooth_spans, ChartGeo, PieceCurve, PieceShape};
use super::planar::{loop_centre, KeptFace, Part, Selected};
use super::surface::{helicoid_form, AnalyticSurface, Frame};
use super::tol;
use crate::math::{Point3, Vector2, Vector3};
use crate::primitives::curve::Curve;
use crate::primitives::face::FaceId;

#[path = "revolved_measure.rs"]
mod revolved_measure;

#[path = "helicoid_measure.rs"]
mod helicoid_measure;

type Result<T> = std::result::Result<T, GeneralBooleanError>;

/// The average thickness below which a separate sheet of a result holds no
/// material (springrep's `THIN`).
const THIN: f64 = 10.0 * tol::LINEAR;

/// A face's use of a piece: the face, the loop and the half-edge.
type Use = (usize, usize, usize);

/// What surface a face of the result lies on.
#[derive(Clone, Debug, PartialEq)]
pub enum FaceSurface {
    /// A new plane through `origin` whose normal is the face's outward
    /// normal `normal`.
    Plane { origin: Point3, normal: Vector3 },
    /// The surface of operand face `from`, the face's outward normal the
    /// operand face's, or against it where `flipped`.
    Copy { from: FaceId, flipped: bool },
    /// The surface of operand face `from`, which the pipeline does not read,
    /// exactly as it is; `cut` where the face is only a region of it.
    Whole {
        from: FaceId,
        flipped: bool,
        cut: bool,
    },
}

/// An edge copy of the result: its two vertex copies and its curve, run
/// from the first to the second.
#[derive(Clone, Debug, PartialEq)]
pub struct SewnEdge {
    pub a: usize,
    pub b: usize,
    pub curve: PieceCurve,
    /// The widest tolerance an operand's edge declares along it; zero for a
    /// new edge.
    pub tol: f64,
}

/// A face of the result, its loops along edge copies.
#[derive(Clone, Debug)]
pub struct SewnFace {
    pub surface: FaceSurface,
    /// Each loop as `(edge copy, runs from the copy's first vertex)`, outer
    /// first; none for a whole closed surface.
    pub loops: Vec<Vec<(usize, bool)>>,
    /// A point inside the face, for a curved face: on a sphere it says which
    /// side of the face's loops the face is.
    pub inside: Option<Point3>,
}

/// The bodies to write: vertex copies, edge copies between them, faces, and
/// which faces make each body and each void.
#[derive(Clone, Debug)]
pub struct Sewn {
    pub points: Vec<Point3>,
    pub edges: Vec<SewnEdge>,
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

/// The pieces drawn in face `f`'s chart.
fn geo<'a>(f: &KeptFace, sel: &'a Selected) -> ChartGeo<'a> {
    ChartGeo {
        chart: f.chart,
        shapes: &sel.shapes,
        points: &sel.points,
    }
}

/// Points inside face `f`, spread over it.
fn points_of(f: &KeptFace, sel: &Selected) -> Vec<Point3> {
    /// Of each kind of point, how many.
    const EACH: usize = 3;
    if f.whole.is_some() {
        return vec![f.inside];
    }
    let mut found = if f.is_plane() {
        Vec::new()
    } else {
        vec![f.inside]
    };
    if !f.unbounded {
        let g = geo(f, sel);
        let polys: Vec<Vec<Vector2>> = f
            .loops
            .iter()
            .map(|l| arrange::loop_polygon(&g, l))
            .collect();
        let inside = arrange::interior_points(&polys).into_iter().take(EACH);
        let spread = arrange::spread_points(&polys).into_iter().take(EACH);
        found.extend(inside.chain(spread).map(|(q, _)| f.chart.inverse(q)));
    }
    if let AnalyticSurface::Sphere { frame, radius } = f.surface {
        for d in [frame.x, frame.y, frame.z] {
            found.extend(
                [d * radius, -d * radius]
                    .into_iter()
                    .map(|w| frame.origin + w)
                    .filter(|&p| matches!(locate(f, sel, p), Where::Inside(_))),
            );
        }
    }
    found
}

/// How fast face `f` bends away from its tangent at `at`, going `into` it,
/// towards `turn` (its curvature that way, signed): zero for a plane.
fn bend(f: &KeptFace, at: Point3, into: Vector3, turn: Vector3) -> f64 {
    let round = |frame: &Frame| {
        let w = at - frame.origin;
        w.dot(&frame.x).hypot(w.dot(&frame.y))
    };
    let size = match &f.surface {
        AnalyticSurface::Plane { .. } => return 0.0,
        AnalyticSurface::Cylinder { radius, .. } | AnalyticSurface::Sphere { radius, .. } => {
            *radius
        }
        AnalyticSurface::Cone { frame, .. } | AnalyticSurface::Helicoid { frame, .. } => {
            round(frame)
        }
        AnalyticSurface::Torus { minor, .. } => *minor,
        AnalyticSurface::Revolved { meridian, .. } => meridian.finest(),
    };
    let step = 1e-2 * size;
    let p = at + into * step;
    match f.surface.normal_near(p) {
        Some(n) if step > 0.0 => {
            -2.0 * csi::signed_distance(&f.surface, p) * n.dot(&turn) / (step * step)
        }
        _ => 0.0,
    }
}

/// The faces round a piece put in the order they come in turning about it:
/// by the angle each leaves it at, and faces that leave it along one tangent
/// (two walls that touch along the piece) by how they bend from there. The
/// turn starts past the widest gap, so that no such faces lie on either side
/// of the start.
fn in_turn(round: &mut [(f64, usize, bool, f64)]) {
    /// Angles this near are one tangent: as faces that touch are read.
    const ONE_TANGENT: f64 = 1e-6;
    round.sort_by(|p, q| p.0.total_cmp(&q.0).then(p.1.cmp(&q.1)));
    let k = round.len();
    let gap = |j: usize| {
        let turned = if j == 0 { TAU } else { 0.0 };
        round[j].0 + turned - round[(j + k - 1) % k].0
    };
    let start = (0..k)
        .max_by(|&i, &j| gap(i).total_cmp(&gap(j)))
        .unwrap_or(0);
    round.rotate_left(start);
    let mut from = 0;
    while from < k {
        let mut to = from + 1;
        while to < k && (round[to].0 - round[to - 1].0).rem_euclid(TAU) <= ONE_TANGENT {
            to += 1;
        }
        round[from..to].sort_by(|p, q| p.3.total_cmp(&q.3).then(p.1.cmp(&q.1)));
        from = to;
    }
}

/// Where more than two faces use one piece, each use's partner across the
/// wedge of material both bound (springrep's `pair_uses`): the faces are
/// ordered round the piece by the direction each runs into its material,
/// and a face whose material lies ahead of it turning about the piece pairs
/// with the next. Read at the piece's middle, along its direction there.
fn pair_uses(faces: &[KeptFace], sel: &Selected) -> Result<BTreeMap<Use, Use>> {
    let mut out = BTreeMap::new();
    for (piece, us) in uses(faces) {
        if us.len() <= 2 {
            continue;
        }
        // Clear of the other operand, more faces than two round one of its
        // edges are the operand's own contact, and a face taken whole has no
        // normal here to order them by.
        if us.iter().any(|u| faces[u.0].whole.is_some()) {
            return Err(GeneralBooleanError::UnsupportedContact(
                "an operand touches itself along the edge of a face it cannot cut".into(),
            ));
        }
        let (a, b) = sel.pieces[piece];
        let shape = &sel.shapes[piece];
        let at = if shape.straight {
            (sel.points[a] + sel.points[b]) * 0.5
        } else {
            shape.mid()
        };
        let refused = || {
            GeneralBooleanError::Sew(format!(
                "the {} faces round the edge through ({:.6}, {:.6}, {:.6}) do not pair off",
                us.len(),
                at.x,
                at.y,
                at.z
            ))
        };
        if us.len() % 2 == 1 {
            return Err(refused());
        }
        let along = if shape.straight {
            sel.points[b] - sel.points[a]
        } else {
            shape.mid_tangent()
        };
        let u = unit(along).ok_or_else(refused)?;
        let e1 = unit(u.perpendicular()).ok_or_else(refused)?;
        let e2 = u.cross(&e1);
        let mut round: Vec<(f64, usize, bool, f64)> = Vec::with_capacity(us.len());
        for (i, &x) in us.iter().enumerate() {
            let h = half(faces, x);
            let n = faces[x.0].outward_at(at);
            let travel = if shape.straight {
                unit(sel.points[h.to] - sel.points[h.from]).ok_or_else(refused)?
            } else if h.fwd {
                u
            } else {
                -u
            };
            let into = n.cross(&travel);
            let theta = into.dot(&e2).atan2(into.dot(&e1));
            let ahead = n.dot(&u.cross(&into)) < 0.0;
            round.push((theta, i, ahead, bend(&faces[x.0], at, into, u.cross(&into))));
        }
        in_turn(&mut round);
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
            if partner[p] != j || half(faces, x).fwd == half(faces, y).fwd {
                return Err(refused());
            }
            out.insert(x, y);
        }
    }
    Ok(out)
}

/// Whether every vertex of face `g` lies within `LINEAR` of face `f`'s
/// plane and the two face one way.
///
/// The middles of `g`'s pieces are read with its corners: two flat faces cut
/// from a round body on either side of a sharp ridge have the ridge's two ends
/// for their only corners, both on both planes, and were merged across it.
fn same_plane(faces: &[KeptFace], sel: &Selected, f: usize, g: usize) -> bool {
    let (x, y) = (&faces[f], &faces[g]);
    let on = |p: Point3, stray: f64| x.normal.dot(&(p - x.origin)).abs() <= tol::LINEAR + stray;
    x.normal.dot(&y.normal) > 0.0
        && y.loops.iter().flatten().all(|h| {
            let shape = &sel.shapes[h.piece];
            on(sel.points[h.from], 0.0) && on(shape.mid(), shape.tol)
        })
}

/// Whether faces `f` and `g` lie on one surface facing one way: two planes
/// as [`same_plane`] reads them, or two regions of one curved operand face
/// kept the same way round.
fn same_surface(faces: &[KeptFace], sel: &Selected, f: usize, g: usize) -> bool {
    let (x, y) = (&faces[f], &faces[g]);
    if x.whole.is_some() || y.whole.is_some() {
        return false;
    }
    match (x.is_plane(), y.is_plane()) {
        (true, true) => same_plane(faces, sel, f, g) && same_plane(faces, sel, g, f),
        (false, false) => x.from == y.from && x.flipped == y.flipped,
        _ => false,
    }
}

/// Whether a kept face lies on a torus.
fn torus(f: &KeptFace) -> bool {
    matches!(f.surface, AnalyticSurface::Torus { .. })
}

/// Whether two faces lie on one torus, of one operand or of two, facing one way.
fn same_torus(x: &KeptFace, y: &KeptFace) -> bool {
    let (
        AnalyticSurface::Torus {
            frame: a,
            major,
            minor,
        },
        AnalyticSurface::Torus {
            frame: b,
            major: other_major,
            minor: other_minor,
        },
    ) = (x.surface, y.surface)
    else {
        return false;
    };
    x.reversed == y.reversed
        && (a.origin - b.origin).magnitude() <= tol::LINEAR
        && a.z.cross(&b.z).magnitude() * (major + minor) <= tol::LINEAR
        && (major - other_major).abs() <= tol::LINEAR
        && (minor - other_minor).abs() <= tol::LINEAR
}

/// Whether no piece of `f` comes to the meridian the torus chart `chart` is cut
/// along, or goes over it.
fn clear_of_the_cut(chart: &Chart, f: &KeptFace, sel: &Selected) -> bool {
    const HALF: f64 = std::f64::consts::PI;
    let off = |p: Point3| {
        let (up, _) = chart.torus_angles(p)?;
        let near = tol::ANGULAR.sqrt();
        (up > near && up < 2.0 * HALF - near).then_some(up)
    };
    f.loops.iter().flatten().all(|h| {
        let ends = [h.from, h.to].map(|v| off(sel.points[v]));
        let ([Some(from), Some(to)], Some(mid)) = (ends, off(sel.shapes[h.piece].mid())) else {
            return false;
        };
        (from - mid).abs() < HALF && (to - mid).abs() < HALF && (to - from).abs() < HALF
    })
}

/// Whether a face of these loops comes to one of its vertices more than once.
fn touches_itself(loops: &[Vec<Half>]) -> bool {
    let mut met = std::collections::BTreeSet::new();
    !loops.iter().flatten().all(|h| met.insert(h.from))
}

/// Faces on one surface merged: faces on one surface, facing one way, that
/// share a piece only they use, become one face whose loops are traced
/// again from what is left when each such piece's two uses cancel. A face
/// that runs along a piece both ways is traced again alone.
fn merge_same_surface(faces: Vec<KeptFace>, sel: &Selected) -> Result<Vec<KeptFace>> {
    let n = faces.len();
    let mut parent: Vec<usize> = (0..n).collect();
    // The same, joined only where both faces are pieces of one operand face.
    let mut piece_of: Vec<usize> = (0..n).collect();
    let mut again = vec![false; n];
    let all = uses(&faces);
    for us in all.values() {
        if us.len() != 2 {
            continue;
        }
        let (f, g) = (us[0].0, us[1].0);
        // A face taken whole has no chart to be traced again in.
        if [f, g].iter().any(|&k| faces[k].whole.is_some()) {
            continue;
        }
        let rings = torus(&faces[f]) || torus(&faces[g]);
        if f == g {
            again[f] = !rings;
        } else if same_surface(&faces, sel, f, g) || rings && same_torus(&faces[f], &faces[g]) {
            join(&mut parent, f, g);
            if faces[f].from == faces[g].from {
                join(&mut piece_of, f, g);
            }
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
        // A torus face is traced in a chart cut along a meridian, where a
        // vertex on the cut is two nodes: its loops, read back with the
        // vertices' own ids, are not traced again, and regions either side
        // of the cut stay two faces sharing the cut's pieces.
        let clear = |&f: &usize| clear_of_the_cut(&base.chart, &faces[f], sel);
        if torus(base) && !group.iter().all(clear) {
            out.extend(group.iter().map(|&f| faces[f].clone()));
            continue;
        }
        let mut hs: Vec<Half> = group
            .iter()
            .flat_map(|&f| faces[f].loops.iter().flatten().copied())
            .collect();
        // Each piece only the group uses, both ways, is inside the merged
        // face; a contact (more uses) stays. A seam (a piece one face runs
        // both ways) stays too: it is the face's own.
        let mut gone = vec![false; hs.len()];
        for i in 0..hs.len() {
            if gone[i] || all.get(&hs[i].piece).map_or(0, Vec::len) != 2 {
                continue;
            }
            let Some(j) = (i + 1..hs.len()).find(|&j| !gone[j] && hs[j] == hs[i].reversed()) else {
                continue;
            };
            let us = &all[&hs[i].piece];
            if us[0].0 == us[1].0 && !base.is_plane() {
                continue;
            }
            gone[i] = true;
            gone[j] = true;
        }
        if !base.is_plane() {
            keep_seams_whole(&hs, &mut gone, sel);
        }
        let mut k = 0;
        hs.retain(|_| {
            k += 1;
            !gone[k - 1]
        });
        let sphere = matches!(base.chart, Chart::Sphere { .. });
        let (regions, open) =
            arrange::trace_on(&geo(base, sel), hs, Vec::new(), sphere).map_err(|e| {
                GeneralBooleanError::Sew(format!("merging faces on one surface: {}", e.what()))
            })?;
        // Where a plane touches the inside of the tube, two pieces of it make a face that
        // touches itself there: they stay the two they were, each with a plain outline.
        if torus(base) && regions.iter().any(|loops| touches_itself(loops)) {
            out.extend(group.iter().map(|&f| faces[f].clone()));
            continue;
        }
        let whole = regions.len() == 1;
        for (ri, loops) in regions.into_iter().enumerate() {
            // Its members: the whole group, or those bounding this region
            // where the group falls apart at a vertex.
            let bounds = |f: usize| {
                let own = |h: &Half| faces[f].loops.iter().flatten().any(|k| k == h);
                loops.iter().flatten().any(own)
            };
            let members: Vec<usize> = group
                .iter()
                .copied()
                .filter(|&f| whole || bounds(f))
                .collect();
            let parts = parts_of(&faces, &members, &mut piece_of, &loops, sel);
            out.push(KeptFace {
                loops,
                parts,
                unbounded: open == Some(ri),
                ..base.clone()
            });
        }
    }
    Ok(out)
}

/// Puts back the pieces of a merged face's seam that were taken out
/// (`gone`) because two of its regions met along them. A seam runs from one
/// edge of its face to another; where something lay over half of it, that
/// half had a region on either side and the other half one region on both, and
/// what was left ended in the middle of the face. From each such end the piece
/// that runs straight on is the seam's own.
fn keep_seams_whole(hs: &[Half], gone: &mut [bool], sel: &Selected) {
    /// The sine of the angle two pieces of one seam may turn by.
    const STRAIGHT: f64 = 1e-6;
    // The way a half sets out from its first vertex.
    let sets_out = |h: &Half| -> Option<Vector3> {
        let shape = &sel.shapes[h.piece];
        let near = shape.near[usize::from(!h.fwd)][0];
        (near - sel.points[h.from]).normalize().ok()
    };
    let twin = |i: usize| hs.iter().position(|h| *h == hs[i].reversed());
    let mut open: Vec<usize> = (0..hs.len())
        .filter(|&i| !gone[i] && twin(i).is_some_and(|j| !gone[j]))
        .collect();
    // Each turn follows one end, and puts back a piece or drops the end.
    while let Some(i) = open.pop() {
        let end = hs[i].to;
        let ends_here = |h: &Half| h.from == end || h.to == end;
        if (0..hs.len()).any(|k| !gone[k] && hs[k].piece != hs[i].piece && ends_here(&hs[k])) {
            continue;
        }
        let Some(back) = sets_out(&hs[i].reversed()) else {
            continue;
        };
        let on = (0..hs.len()).find(|&k| {
            gone[k]
                && hs[k].from == end
                && sets_out(&hs[k])
                    .is_some_and(|d| d.dot(&back) < 0.0 && d.cross(&back).magnitude() <= STRAIGHT)
        });
        if let Some((k, j)) = on.and_then(|k| Some((k, twin(k)?))) {
            gone[k] = false;
            gone[j] = false;
            open.push(k);
        }
    }
}

/// The parts of a face merged from `members`, whose loops are now `loops`:
/// one for each operand face's pieces that are joined to each other
/// (`piece_of`).
fn parts_of(
    faces: &[KeptFace],
    members: &[usize],
    piece_of: &mut [usize],
    loops: &[Vec<Half>],
    sel: &Selected,
) -> Vec<Part> {
    let at = |v: usize| sel.points[v];
    let mut joined: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &f in members {
        joined.entry(find(piece_of, f)).or_default().push(f);
    }
    let alone = joined.len() == 1;
    joined
        .into_values()
        .map(|fs| {
            let first = &faces[fs[0]];
            let area = fs
                .iter()
                .map(|&f| face_measure(&faces[f], sel, faces[f].inside).0.abs())
                .sum();
            // One operand face's pieces, joined again, have the merged
            // face's own outline; beside another's they keep what they had.
            let centre = if alone {
                loop_centre(loops, at)
            } else {
                let sum = fs
                    .iter()
                    .fold(Vector3::ZERO, |s, &f| s + loop_centre(&faces[f].loops, at));
                sum * (1.0 / fs.len() as f64)
            };
            Part {
                from: first.from,
                // Grown by another operand face, it is no longer the face it was.
                cut: !alone || fs.iter().any(|&f| faces[f].parts.iter().any(|p| p.cut)),
                centre,
                area,
            }
        })
        .collect()
}

/// Every piece used twice in opposite directions, or by pairs of uses that
/// run opposite ways.
fn check_uses(faces: &[KeptFace], sel: &Selected, partners: &BTreeMap<Use, Use>) -> Result<()> {
    for (piece, us) in uses(faces) {
        let ok = if us.len() == 2 {
            half(faces, us[0]) == half(faces, us[1]).reversed()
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

/// A planar face's area, its loops' shoelace sums in its plane seen from
/// outside (a curved piece followed between its samples).
fn face_area(f: &KeptFace, sel: &Selected) -> f64 {
    let g = geo(f, sel);
    f.loops.iter().map(|l| arrange::loop_area(&g, l)).sum()
}

/// Gauss–Legendre nodes and weights on `[-1, 1]`, five points, in order.
const GAUSS: [(f64, f64); 5] = [
    (-0.906_179_845_938_664, 0.236_926_885_056_189_1),
    (-0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
    (0.0, 0.568_888_888_888_888_9),
    (0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
    (0.906_179_845_938_664, 0.236_926_885_056_189_1),
];

/// How near its own displacement the sum of a curve's derivative over a part
/// must come, relative to the curve's size, for the part's nodes to follow
/// the curve ([`curve_nodes`]).
const FOLLOWS: f64 = 1e-11;

/// Halvings of one part at most: a curve still not followed there has a
/// corner in it, on a part too short to matter.
const HALVINGS: u32 = 30;

/// The parts [`curve_nodes`] may add to those it is asked for.
const EXTRA_PARTS: usize = 2048;

/// Gauss–Legendre nodes along the curve `at(t) = (point, derivative)` from
/// `t0` to `t1`, in order: point, derivative and weight. `parts` equal parts,
/// and any the nodes do not follow the curve over halved until they do: over
/// each, the derivative's sum must be the way the curve went. Where two faces
/// all but touch, their curve turns by a right angle within a ten-thousandth
/// of its length: equal parts stepped over it, and the volume of two crossing
/// rods whose axes miss by 5e-8 came out 2e-3 mm³ off. No part is halved for
/// less than `rough`, how far rounding alone leaves such a sum from the way
/// the curve went ([`SolvedBranch::roughness`]): a rod 1e-5 deep in a spline
/// side was still being measured after twenty minutes. `None` where the curve
/// does not evaluate.
fn curve_nodes(
    at: &dyn Fn(f64) -> Option<(Point3, Vector3)>,
    t0: f64,
    t1: f64,
    parts: usize,
    rough: f64,
) -> Option<Vec<(Point3, Vector3, f64)>> {
    let step = (t1 - t0) / parts as f64;
    let mut ends = Vec::with_capacity(parts + 1);
    for k in 0..=parts {
        ends.push(at(t0 + step * k as f64)?.0);
    }
    let size = ends
        .iter()
        .fold(0.0_f64, |m, p| m.max(p.distance(&ends[0])));
    let far = ends.iter().fold(0.0_f64, |m, p| m.max(p.magnitude()));
    let slack = FOLLOWS * size + 64.0 * f64::EPSILON * far + rough;
    let mut extra = 0;
    let mut out = Vec::with_capacity(parts * GAUSS.len());
    for k in 0..parts {
        let a = t0 + step * k as f64;
        let mut open = vec![(a, ends[k], a + step, ends[k + 1], 0)];
        while let Some((a, pa, b, pb, depth)) = open.pop() {
            let (mid, half) = (0.5 * (a + b), 0.5 * (b - a));
            let from = out.len();
            let mut went = Vector3::ZERO;
            for (node, w) in GAUSS {
                let (p, d) = at(mid + half * node)?;
                went = went + d * (w * half);
                out.push((p, d, w * half));
            }
            if (pa + went).distance(&pb) > slack && depth < HALVINGS && extra < EXTRA_PARTS {
                extra += 1;
                out.truncate(from);
                let pm = at(mid)?.0;
                open.push((mid, pm, b, pb, depth + 1));
                open.push((a, pa, mid, pm, depth + 1));
            }
        }
    }
    Some(out)
}

/// What [`curve_nodes`] is to let pass between `t0` and `t1` of piece `piece`.
fn roughness(sel: &Selected, piece: usize, t0: f64, t1: f64) -> f64 {
    match &sel.shapes[piece].curve {
        PieceCurve::Solved { branch, .. } => branch.roughness(t0, t1),
        _ => 0.0,
    }
}

/// Scan lines a curved face's chart region is integrated along.
const SCAN_LINES: usize = 96;

/// `∬ (area, ⅓ (x − c)·n, x)` over the region the closed polygons `polys`
/// bound by parity in the chart, `n` the face's outward normal, by
/// Gauss–Legendre along scan lines and the midpoint rule across them.
fn integrate_region(f: &KeptFace, polys: &[Vec<Vector2>], c: Point3) -> (f64, f64, Vector3) {
    let pts = || polys.iter().flatten();
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut xlo, mut xhi) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in pts() {
        lo = lo.min(p.y);
        hi = hi.max(p.y);
        xlo = xlo.min(p.x);
        xhi = xhi.max(p.x);
    }
    if !(hi > lo) {
        return (0.0, 0.0, Vector3::ZERO);
    }
    let dy = (hi - lo) / SCAN_LINES as f64;
    let h = 1e-6 * (hi - lo).max(xhi - xlo);
    let (mut area, mut volume, mut moment) = (0.0, 0.0, Vector3::ZERO);
    for k in 0..SCAN_LINES {
        let y = lo + dy * (k as f64 + 0.5);
        let mut xs: Vec<f64> = Vec::new();
        for poly in polys {
            let n = poly.len();
            for i in 0..n {
                let (a, b) = (poly[i], poly[(i + 1) % n]);
                if (a.y > y) != (b.y > y) {
                    xs.push(a.x + (y - a.y) * (b.x - a.x) / (b.y - a.y));
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        for pair in xs.chunks_exact(2) {
            let (x0, x1) = (pair[0], pair[1]);
            let (mid, half) = (0.5 * (x0 + x1), 0.5 * (x1 - x0));
            for (node, w) in GAUSS {
                let q = Vector2::new(mid + half * node, y);
                let x = f.chart.inverse(q);
                let du = f.chart.inverse(Vector2::new(q.x + h, q.y))
                    - f.chart.inverse(Vector2::new(q.x - h, q.y));
                let dv = f.chart.inverse(Vector2::new(q.x, q.y + h))
                    - f.chart.inverse(Vector2::new(q.x, q.y - h));
                let jac = du.cross(&dv).magnitude() / (4.0 * h * h);
                let weight = w * half * dy * jac;
                area += weight;
                volume += weight * (x - c).dot(&f.outward_at(x)) / 3.0;
                moment += x * weight;
            }
        }
    }
    (area, volume, moment)
}

/// A face's area and its share of the enclosed volume, `⅓ ∬ (x − c)·n dA`
/// about a point `c` near the parts: exact shoelace sums on a plane,
/// integrated over the chart on a curved face (a sphere's unbounded region
/// as the whole sphere less its holes). A closed sheet's sum is its volume
/// about any point; about the world origin, far from it, each face's share
/// is its distance times its area, and the chart quadrature's error on a
/// curved face, times that distance, outweighs the volume itself (a
/// Steinmetz pair 3e5 mm out lost its sign and came back empty).
fn face_measure(f: &KeptFace, sel: &Selected, c: Point3) -> (f64, f64) {
    if let Some(whole) = &f.whole {
        return whole.share.about(c);
    }
    let (area, share) = surface_measure(f, sel, c);
    // A strip that cannot be read leaves the measure unknown, and the result
    // refused for it.
    let strips = strip_share(f, sel, c, CURVE_PARTS).unwrap_or(f64::NAN);
    (area, share + strips)
}

/// Whether piece `piece` may stand off the faces it bounds, by more than two
/// points that are one: half a millionth of a millimetre along a part's long
/// edges is already more than the two exact measures may differ by.
fn stands_off(sel: &Selected, piece: usize) -> bool {
    sel.shapes[piece].tol > tol::LINEAR
}

/// The point of `surface` nearest `p`, and how fast it moves where `p` moves
/// with `d`. `None` where `p` has no one nearest point (a cylinder's axis, a
/// ball's centre).
fn foot_rate(surface: &AnalyticSurface, p: Point3, d: Vector3) -> Option<(Point3, Vector3)> {
    // The unit vector along `w`, which moves with `dw`, and its rate.
    let direction = |w: Vector3, dw: Vector3| -> Option<(Vector3, Vector3)> {
        let len = w.magnitude();
        let u = unit(w)?;
        Some((u, (dw - u * dw.dot(&u)) * (1.0 / len)))
    };
    // The same of `w`'s part square to the axis `z`.
    let radial = |w: Vector3, z: Vector3| direction(w - z * w.dot(&z), d - z * d.dot(&z));
    Some(match *surface {
        AnalyticSurface::Plane { frame } => {
            let n = frame.z;
            (p - n * (p - frame.origin).dot(&n), d - n * d.dot(&n))
        }
        AnalyticSurface::Cylinder { frame, radius } => {
            let (w, z) = (p - frame.origin, frame.z);
            let (e, de) = radial(w, z)?;
            (
                frame.origin + z * w.dot(&z) + e * radius,
                z * d.dot(&z) + de * radius,
            )
        }
        AnalyticSurface::Cone { frame, half_angle } => {
            let (w, z) = (p - frame.origin, frame.z);
            let (e, de) = radial(w, z)?;
            let (sa, ca) = half_angle.sin_cos();
            let (g, dg) = (z * ca + e * sa, de * sa);
            let (t, dt) = (w.dot(&g), d.dot(&g) + w.dot(&dg));
            (frame.origin + g * t, g * dt + dg * t)
        }
        AnalyticSurface::Sphere { frame, radius } => {
            let (e, de) = direction(p - frame.origin, d)?;
            (frame.origin + e * radius, de * radius)
        }
        AnalyticSurface::Torus {
            frame,
            major,
            minor,
        } => {
            let (e, de) = radial(p - frame.origin, frame.z)?;
            let (ring, dring) = (frame.origin + e * major, de * major);
            let (q, dq) = direction(p - ring, d - dring)?;
            (ring + q * minor, dring + dq * minor)
        }
        AnalyticSurface::Revolved { frame, meridian } => {
            super::revolved::foot_rate(&frame, &meridian, p, d)?
        }
        AnalyticSurface::Helicoid { frame, slope, rise } => {
            helicoid_measure::foot_rate(&helicoid_form(&frame, slope, rise), p, d)?
        }
    })
}

/// A node of a line integral along a piece that stands off a face.
struct OffNode {
    /// The point of the edge, and its rate.
    edge: (Point3, Vector3),
    /// The point of the face below it, and its rate.
    foot: (Point3, Vector3),
    weight: f64,
}

impl OffNode {
    /// What the strip ruled from the face to the edge here adds to three
    /// times the volume about `c`.
    fn strip(&self, c: Point3) -> f64 {
        // The two-point rule on [0, 1]: the integrand is of the second degree
        // across the strip.
        const ACROSS: [f64; 2] = [0.211_324_865_405_187_1, 0.788_675_134_594_812_9];
        let ((p, d), (r, dr)) = (self.edge, self.foot);
        let across = p - r;
        ACROSS
            .iter()
            .map(|&t| {
                let along = dr + (d - dr) * t;
                0.5 * self.weight * (r + across * t - c).dot(&across.cross(&along))
            })
            .sum()
    }
}

/// Gauss–Legendre nodes along piece `piece`, from its first vertex to its
/// last, the joins that close its curve up to them included, `parts` parts to
/// each smooth span: on the edge, and on `f`'s surface below it. `None` where
/// the curve does not evaluate or has no point below it.
fn off_nodes(f: &KeptFace, sel: &Selected, piece: usize, parts: usize) -> Option<Vec<OffNode>> {
    let mut out = Vec::new();
    let mut walk = |at: &dyn Fn(f64) -> Option<(Point3, Vector3)>, t0: f64, t1: f64| {
        let rough = roughness(sel, piece, t0, t1);
        for (p, d, weight) in curve_nodes(at, t0, t1, parts, rough)? {
            out.push(OffNode {
                edge: (p, d),
                foot: foot_rate(&f.surface, p, d)?,
                weight,
            });
        }
        Some(())
    };
    let segment = |a: Point3, b: Point3| move |t: f64| Some((a + (b - a) * t, b - a));
    let (first, last) = sel.pieces[piece];
    let Some((at, t0, t1)) = piece_curve(sel, piece) else {
        walk(&segment(sel.points[first], sel.points[last]), 0.0, 1.0)?;
        return Some(out);
    };
    let (before, after): (Vec<_>, Vec<_>) = joins(sel, piece)
        .into_iter()
        .partition(|(a, _)| first != last && *a == sel.points[first]);
    for (a, b) in before {
        walk(&segment(a, b), 0.0, 1.0)?;
    }
    let cuts = match &sel.shapes[piece].curve {
        PieceCurve::Kept { curve, .. } => smooth_spans(curve.as_ref(), t0, t1),
        PieceCurve::Spiral { spiral, .. } => smooth_spans(spiral, t0, t1),
        PieceCurve::Solved { branch, .. } => smooth_spans(branch.as_ref(), t0, t1),
        PieceCurve::Conic { curve, .. } => {
            let mut cuts = vec![t0];
            cuts.extend(curve.knots.iter().copied().filter(|&k| k > t0 && k < t1));
            cuts.push(t1);
            cuts.dedup();
            cuts
        }
        _ => vec![t0, t1],
    };
    for w in cuts.windows(2) {
        walk(&*at, w[0], w[1])?;
    }
    for (a, b) in after {
        walk(&segment(a, b), 0.0, 1.0)?;
    }
    Some(out)
}

/// What the strips between a face's surface and the edges that stand off it
/// add to its share of the volume about `c`: each ruled straight across from
/// the point of the surface below the edge to the edge. The two faces at an
/// edge meet at the edge itself, each strip part of the boundary, so without
/// them the boundary stands open there and the volume depends on `c`. The
/// face runs along its side of the strip with the face on its left, so the
/// strip's normal is across × along. Taken as `h (n × dx)` at the edge it
/// was right only to the first power of the height `h`: 0.1 mm³ off on a part
/// whose edges stand 0.03 off its rounds. `None` where it cannot be read.
fn strip_share(f: &KeptFace, sel: &Selected, c: Point3, parts: usize) -> Option<f64> {
    let mut share = 0.0;
    for h in f.loops.iter().flatten() {
        if !stands_off(sel, h.piece) {
            continue;
        }
        let mut sum = 0.0;
        for n in off_nodes(f, sel, h.piece, parts)? {
            sum += n.strip(c);
        }
        share += if h.fwd { sum } else { -sum };
    }
    Some(share / 3.0)
}

/// A face's area and share of the volume about `c`, on its surface.
fn surface_measure(f: &KeptFace, sel: &Selected, c: Point3) -> (f64, f64) {
    if f.is_plane() {
        if let Some(m) = plane_measure(f, sel, c, CURVE_PARTS) {
            return m;
        }
        let area = face_area(f, sel);
        return (area, f.normal.dot(&(f.origin - c)) * area / 3.0);
    }
    if let Some(m) = exact_measure(f, sel, c) {
        return m;
    }
    let (area, volume, _) = curved_integrals(f, sel, c);
    (area, volume)
}

/// What sewing measured of the result: its volume and area as the sum of
/// its faces' measures ([`face_measure`]), and bounds on their errors
/// ([`measure_bound`]). An independent measure of the written solid must
/// agree with it within those bounds (the self-check in `mod.rs`).
#[derive(Clone, Copy, Debug)]
pub struct SewnMeasure {
    /// The faces' shares of the volume, summed.
    pub volume: f64,
    /// The faces' areas, summed.
    pub area: f64,
    /// The sum of the shares' magnitudes: the scale the sum's rounding is
    /// relative to (shares about a sheet's centre cancel in a thin result).
    pub share_scale: f64,
    /// A bound on the error of `volume`, from the faces' measures.
    pub volume_bound: f64,
    /// A bound on the error of `area`.
    pub area_bound: f64,
}

/// Bounds on the errors of a face's measured `(area, share)`: on a face
/// measured from its loops (a plane's, a cylinder's, a cone's, a sphere's),
/// the change from
/// half the Gauss–Legendre parts (the error of the coarser rule, which
/// bounds the finer one's on these smooth integrands); on a face measured
/// by the chart's quadrature, the whole of each ([`QUADRATURE_RESOLVES`]):
/// nothing finer is known of it. A face taken whole was measured on its
/// operand by the integral that measures the written result: agreeing, the two
/// say it was written as it was, not that the integral is right about it.
fn measure_bound(f: &KeptFace, sel: &Selected, c: Point3, measured: (f64, f64)) -> (f64, f64) {
    if let Some(whole) = &f.whole {
        return whole.share.bounds;
    }
    let strips = strip_share(f, sel, c, CURVE_PARTS / 2).unwrap_or(f64::NAN);
    if f.is_plane() {
        return match plane_measure(f, sel, c, CURVE_PARTS / 2) {
            Some((a, v)) => ((a - measured.0).abs(), (v + strips - measured.1).abs()),
            // Measured by its polygons: their error is not bounded here.
            None => (measured.0.abs(), measured.1.abs()),
        };
    }
    let coarse = match f.surface {
        AnalyticSurface::Cylinder { .. } => cylinder_measure_at(f, sel, c, CURVE_PARTS / 2),
        AnalyticSurface::Cone { .. } => cone_measure_at(f, sel, c, CURVE_PARTS / 2),
        AnalyticSurface::Sphere { .. } => sphere_measure_at(f, sel, c, CURVE_PARTS / 2),
        AnalyticSurface::Torus { .. } => torus_measure_at(f, sel, c, CURVE_PARTS / 2),
        AnalyticSurface::Revolved { .. } => revolved_measure::at(f, sel, c, CURVE_PARTS / 2),
        AnalyticSurface::Helicoid { .. } => {
            helicoid_measure::at(f, sel, c, turn_parts(CURVE_PARTS) / 2)
        }
        _ => None,
    };
    match (exact_measure(f, sel, c), coarse) {
        (Some(_), Some((a, v))) => ((a - measured.0).abs(), (v + strips - measured.1).abs()),
        _ => (measured.0.abs(), QUADRATURE_RESOLVES * measured.1.abs()),
    }
}

/// A planar face's area and share of the volume from its loops alone: its
/// area is its vector area along its outward normal, `½ n·∮ (x − o) × dx`
/// ([`loop_moment`]: closed form on segments and circles, Gauss–Legendre
/// along ellipses, conics and swept pieces), and its share `⅓ (o − c)·n`
/// times that. Its loops' polygons ([`face_area`]) draw a curved piece by its
/// samples: a plate's face round a hole of radius 1.25 measured 7.9e-3 mm³
/// off the plate's volume of 764.2 that way, past every exact check.
/// `None` where a piece does not evaluate.
fn plane_measure(f: &KeptFace, sel: &Selected, c: Point3, parts: usize) -> Option<(f64, f64)> {
    let mut twice = Vector3::ZERO;
    for h in f.loops.iter().flatten() {
        twice = twice + loop_moment(sel, h, f.origin, parts)?;
    }
    let area = 0.5 * twice.dot(&f.normal);
    let share = f.normal.dot(&(f.origin - c)) * area / 3.0;
    (area.is_finite() && share.is_finite()).then_some((area, share))
}

/// A curved face's area and share of the volume from its loops alone
/// ([`cylinder_measure`], [`cone_measure`]); `None` where they do not give
/// it, and the chart quadrature does.
fn exact_measure(f: &KeptFace, sel: &Selected, c: Point3) -> Option<(f64, f64)> {
    match f.surface {
        AnalyticSurface::Cylinder { .. } => cylinder_measure(f, sel, c),
        AnalyticSurface::Cone { .. } => cone_measure(f, sel, c),
        AnalyticSurface::Sphere { .. } => sphere_measure(f, sel, c),
        AnalyticSurface::Torus { .. } => torus_measure_at(f, sel, c, CURVE_PARTS),
        AnalyticSurface::Revolved { .. } => revolved_measure::at(f, sel, c, CURVE_PARTS),
        AnalyticSurface::Helicoid { .. } => {
            helicoid_measure::at(f, sel, c, turn_parts(CURVE_PARTS))
        }
        AnalyticSurface::Plane { .. } => None,
    }
}

/// The fraction of a face's share of the volume the chart quadrature
/// ([`integrate_region`]) is held to resolve, where no sheet of a result
/// bounds material: a sheet (not flat) whose volume is within this of its
/// chart-measured shares has no known sign, and is refused rather than
/// answered empty. On a cylinder's sleeve the quadrature erred by 2e-4 and
/// 1e-3 of the share (`sew::tests::a_cylinder_faces_share_is_exact`); on a
/// ball 2.6e-6 of its radius wider than the cylinder it sits in (the
/// suite's sphere-in-a-cylinder, b − a, a ring of 1.4e-6 mm³ round a band
/// of the ball whose share is 0.27 mm³) the ring came back empty with this
/// set to 1e-2: the band's share erred by 3.3e-2 of itself, 1.5e-3 to
/// 2.8e-3 at 1e-4 of the radius, 2e-4 at 1e-2
/// (`sew::tests::a_thin_ball_band_share_is_within_the_quadrature_bound`).
/// So the whole share, 30 times the worst measured: an empty answer stands
/// only where a sheet's volume is more negative than its chart-measured
/// shares together.
const QUADRATURE_RESOLVES: f64 = 1.0;

/// A cylinder face's area and its share of the enclosed volume,
/// `⅓ ∬ (x − c)·n dA`, from its loops alone by Stokes' theorem on the
/// cylinder, as springrep's `measure.rs` turns face integrals into loop
/// integrals with the inner integral in closed form.
///
/// With `θ` the angle about the axis from `frame.x` and `z` the height
/// along it, `dA = r dθ dz`; the outward normal is `s·e(θ)` (`s = −1` on a
/// face turned against its surface), so `(x − c)·n = s·g(θ)` with
/// `g(θ) = r + (o − c)·e(θ)`, free of `z`. The one-form `−z f(θ) dθ` is
/// single valued round the cylinder and its exterior derivative is
/// `f dθ∧dz`, so `∬ f dθ dz = s ∮ −z f(θ) dθ` round the face's loops (they
/// run counter-clockwise about the outward normal, `(θ, z)`'s own sense
/// where `s = 1`). `z` is measured from `c`'s height: `∮ f(θ) dθ` round
/// a region's whole boundary is zero, so the origin of `z` changes nothing
/// but the rounding.
///
/// A ruling adds nothing (`dθ = 0`); a circle round the axis has one `z`
/// and `∫ g dθ` in closed form; an ellipse (a plane's oblique cut, a
/// Steinmetz edge) is integrated along its own parameter by Gauss–Legendre,
/// its integrand smooth there. The chart quadrature this replaces, on a
/// thin coaxial sleeve, erred by about the sleeve's own volume
/// (`sew::tests::a_cylinder_faces_share_is_exact` measures it), and the
/// sleeve came back empty. `None` for a face whose loops run along any
/// other piece (a swept branch): the chart quadrature measures it.
fn cylinder_measure(f: &KeptFace, sel: &Selected, c: Point3) -> Option<(f64, f64)> {
    cylinder_measure_at(f, sel, c, CURVE_PARTS)
}

/// [`cylinder_measure`] with `parts` Gauss–Legendre parts per curved piece
/// (a conic's: per knot span, a quarter of them).
fn cylinder_measure_at(
    f: &KeptFace,
    sel: &Selected,
    c: Point3,
    parts: usize,
) -> Option<(f64, f64)> {
    let AnalyticSurface::Cylinder { frame, radius: r } = f.surface else {
        return None;
    };
    let s = if f.reversed { -1.0 } else { 1.0 };
    let oc = frame.origin - c;
    let (ga, gb) = (oc.dot(&frame.x), oc.dot(&frame.y));
    let zc = (c - frame.origin).dot(&frame.z);
    let local = |p: Point3| {
        let w = p - frame.origin;
        (w.dot(&frame.x), w.dot(&frame.y), w.dot(&frame.z) - zc)
    };
    let angle = |p: Point3| {
        let (x, y, _) = local(p);
        y.atan2(x)
    };
    let g = |t: f64| r + ga * t.cos() + gb * t.sin();
    // `∫ g dθ` from `t0` to `t1`.
    let g_from =
        |t0: f64, t1: f64| r * (t1 - t0) + ga * (t1.sin() - t0.sin()) - gb * (t1.cos() - t0.cos());
    // `∫ −z dθ` and `∫ −z g(θ) dθ` along a curve `at(t) = (point,
    // derivative)` from `t0` to `t1` ([`curve_nodes`]); `None` where it does
    // not evaluate or meets the axis.
    let along_cylinder = |at: &dyn Fn(f64) -> Option<(Point3, Vector3)>,
                          t0: f64,
                          t1: f64,
                          parts: usize,
                          rough: f64|
     -> Option<(f64, f64)> {
        let (mut a, mut v) = (0.0, 0.0);
        for (p, d, w) in curve_nodes(at, t0, t1, parts, rough)? {
            let (x, y, z) = local(p);
            let (dx, dy) = (d.dot(&frame.x), d.dot(&frame.y));
            let rho2 = x * x + y * y;
            if !(rho2 > 0.0) {
                return None;
            }
            let weight = w * (x * dy - y * dx) / rho2;
            a -= weight * z;
            v -= weight * z * g(y.atan2(x));
        }
        Some((a, v))
    };
    // `∮ −z dθ` and `∮ −z g(θ) dθ` round the loops.
    let (mut i_area, mut i_volume) = (0.0, 0.0);
    for h in f.loops.iter().flatten() {
        let (first, last) = sel.pieces[h.piece];
        let along = if h.fwd { 1.0 } else { -1.0 };
        if stands_off(sel, h.piece) {
            for n in off_nodes(f, sel, h.piece, parts)? {
                let (x, y, z) = local(n.foot.0);
                let (dx, dy) = (n.foot.1.dot(&frame.x), n.foot.1.dot(&frame.y));
                let weight = along * n.weight * (x * dy - y * dx) / (r * r);
                i_area -= weight * z;
                i_volume -= weight * z * g(y.atan2(x));
            }
            continue;
        }
        for (a, b) in joins(sel, h.piece) {
            let at = |t: f64| Some((a + (b - a) * t, b - a));
            let (da, dv) = along_cylinder(&at, 0.0, 1.0, 1, 0.0)?;
            i_area += along * da;
            i_volume += along * dv;
        }
        match &sel.shapes[h.piece].curve {
            PieceCurve::Line => {
                // A ruling: both ends at one angle about the axis, to the
                // pool's rounding.
                let (px, py, _) = local(sel.points[first]);
                let (qx, qy, _) = local(sel.points[last]);
                if (px * qy - py * qx).abs() > tol::LINEAR * r || px * qx + py * qy <= 0.0 {
                    return None;
                }
            }
            PieceCurve::Circle {
                centre,
                normal,
                radius,
            } => {
                let (cx, cy, z) = local(*centre);
                let up = normal.dot(&frame.z);
                if (up.abs() - 1.0).abs() > 1e-12
                    || cx.hypot(cy) > tol::LINEAR
                    || (radius - r).abs() > tol::LINEAR
                {
                    // An arc of a circle that is not one of the cylinder's
                    // own: another's, beside whose tip it lies on this one
                    // too (two equal bores a hundredth of a micrometre
                    // apart). Followed along itself, as an ellipse is.
                    let (at, t0, t1) = piece_curve(sel, h.piece)?;
                    let (a, v) = along_cylinder(&*at, t0, t1, parts, 0.0)?;
                    i_area += along * a;
                    i_volume += along * v;
                    continue;
                }
                // Counter-clockwise about `normal` from the piece's first
                // vertex to its last, all the way round where they are one.
                let t0 = angle(sel.points[first]);
                let turn = if first == last {
                    std::f64::consts::TAU
                } else {
                    (up.signum() * (angle(sel.points[last]) - t0)).rem_euclid(std::f64::consts::TAU)
                };
                let t1 = t0 + up.signum() * turn;
                i_area -= along * z * (t1 - t0);
                i_volume -= along * z * g_from(t0, t1);
            }
            PieceCurve::Ellipse {
                centre,
                major_axis,
                minor_axis,
                major,
                minor,
                t0,
                t1,
            } => {
                let at = |t: f64| {
                    let (st, ct) = t.sin_cos();
                    Some((
                        *centre + *major_axis * (major * ct) + *minor_axis * (minor * st),
                        *major_axis * (-major * st) + *minor_axis * (minor * ct),
                    ))
                };
                let (a, v) = along_cylinder(&at, *t0, *t1, parts, 0.0)?;
                i_area += along * a;
                i_volume += along * v;
            }
            // A cut of this cylinder by a curved surface: the same line
            // integral along the curve's own parameter. Its share was read
            // from the chart's quadrature (2e-4 to 1e-3 of it), which hid a
            // measure the kernel's boundary integral then read 0.48 % low on
            // two crossing cylinders, and a sum no exact check could hold.
            PieceCurve::Swept { branch, t0, t1 } => {
                let at = |t: f64| {
                    let q = branch.evaluate(t).ok()?;
                    Some((q.position, q.derivative1))
                };
                let (a, v) = along_cylinder(&at, *t0, *t1, parts, 0.0)?;
                i_area += along * a;
                i_volume += along * v;
            }
            PieceCurve::Solved { branch, t0, t1 } => {
                let at = |t: f64| {
                    let q = branch.evaluate(t).ok()?;
                    Some((q.position, q.derivative1))
                };
                for w in smooth_spans(branch.as_ref(), *t0, *t1).windows(2) {
                    let (a, v) = along_cylinder(
                        &at,
                        w[0],
                        w[1],
                        span_parts(parts),
                        branch.roughness(w[0], w[1]),
                    )?;
                    i_area += along * a;
                    i_volume += along * v;
                }
            }
            PieceCurve::Conic { curve, t0, t1 } => {
                let at = |t: f64| {
                    let q = curve.evaluate(t).ok()?;
                    Some((q.position, q.derivative1))
                };
                let mut cuts: Vec<f64> = vec![*t0];
                cuts.extend(curve.knots.iter().copied().filter(|&k| k > *t0 && k < *t1));
                cuts.push(*t1);
                cuts.dedup();
                for w in cuts.windows(2) {
                    let (a, v) = along_cylinder(&at, w[0], w[1], (parts / 4).max(1), 0.0)?;
                    i_area += along * a;
                    i_volume += along * v;
                }
            }
            PieceCurve::Spiral { spiral, t0, t1 } => {
                let at = |t: f64| Some((spiral.at(t), spiral.derivative(t, 1)));
                for w in smooth_spans(spiral, *t0, *t1).windows(2) {
                    let (a, v) = along_cylinder(&at, w[0], w[1], turn_parts(parts), 0.0)?;
                    i_area += along * a;
                    i_volume += along * v;
                }
            }
            PieceCurve::Kept { curve, t0, t1 } => {
                let at = |t: f64| {
                    let q = curve.evaluate(t).ok()?;
                    Some((q.position, q.derivative1))
                };
                for w in smooth_spans(curve.as_ref(), *t0, *t1).windows(2) {
                    let (a, v) = along_cylinder(&at, w[0], w[1], parts, 0.0)?;
                    i_area += along * a;
                    i_volume += along * v;
                }
            }
        }
    }
    let (area, volume) = (s * r * i_area, r * i_volume / 3.0);
    (area.is_finite() && volume.is_finite()).then_some((area, volume))
}

/// Piece `piece` as a curve `at(t) = (point, derivative)` over `(t0, t1)`,
/// from its first vertex to its last: a circle by its angle from the first
/// vertex, an ellipse, a swept branch and a conic by their own parameters.
/// `None` for a straight piece and where a curve has no frame.
#[allow(clippy::type_complexity)]
fn piece_curve(
    sel: &Selected,
    piece: usize,
) -> Option<(Box<dyn Fn(f64) -> Option<(Point3, Vector3)> + '_>, f64, f64)> {
    let (first, last) = sel.pieces[piece];
    match &sel.shapes[piece].curve {
        PieceCurve::Line => None,
        PieceCurve::Circle {
            centre,
            normal,
            radius,
        } => {
            let x = unit(sel.points[first] - *centre)?;
            let y = normal.cross(&x);
            let turn = if first == last {
                std::f64::consts::TAU
            } else {
                let q = sel.points[last] - *centre;
                q.dot(&y).atan2(q.dot(&x)).rem_euclid(std::f64::consts::TAU)
            };
            let (c, r) = (*centre, *radius);
            Some((
                Box::new(move |t: f64| {
                    let (st, ct) = t.sin_cos();
                    Some((c + (x * ct + y * st) * r, (y * ct - x * st) * r))
                }),
                0.0,
                turn,
            ))
        }
        PieceCurve::Ellipse {
            centre,
            major_axis,
            minor_axis,
            major,
            minor,
            t0,
            t1,
        } => {
            let (c, ma, mi, a, b) = (*centre, *major_axis, *minor_axis, *major, *minor);
            Some((
                Box::new(move |t: f64| {
                    let (st, ct) = t.sin_cos();
                    Some((
                        c + ma * (a * ct) + mi * (b * st),
                        ma * (-a * st) + mi * (b * ct),
                    ))
                }),
                *t0,
                *t1,
            ))
        }
        PieceCurve::Swept { branch, t0, t1 } => Some((
            Box::new(move |t: f64| {
                let q = branch.evaluate(t).ok()?;
                Some((q.position, q.derivative1))
            }),
            *t0,
            *t1,
        )),
        PieceCurve::Solved { branch, t0, t1 } => Some((
            Box::new(move |t: f64| {
                let q = branch.evaluate(t).ok()?;
                Some((q.position, q.derivative1))
            }),
            *t0,
            *t1,
        )),
        PieceCurve::Conic { curve, t0, t1 } => Some((
            Box::new(move |t: f64| {
                let q = curve.evaluate(t).ok()?;
                Some((q.position, q.derivative1))
            }),
            *t0,
            *t1,
        )),
        PieceCurve::Spiral { spiral, t0, t1 } => Some((
            Box::new(move |t: f64| Some((spiral.at(t), spiral.derivative(t, 1)))),
            *t0,
            *t1,
        )),
        PieceCurve::Kept { curve, t0, t1 } => Some((
            Box::new(move |t: f64| {
                let q = curve.evaluate(t).ok()?;
                Some((q.position, q.derivative1))
            }),
            *t0,
            *t1,
        )),
    }
}

/// A torus face's area and its share of the enclosed volume,
/// `⅓ ∬ (x − c)·n dA`, from its loops alone, with `parts` Gauss–Legendre
/// parts per piece: Green's theorem on the lifted parameter plane, as
/// springrep's `measure.rs` turns a face integral into a boundary one
/// (`face_sum` over every coedge, both uses of each seam included;
/// `coedge_integral` along each coedge's lifted image) with the inner
/// integral along the tube in closed form (MIT OR Apache-2.0, Copyright (c)
/// 2026 Springcraft, Inc.; see `geometry-engine/NOTICE`).
///
/// With `u` about the axis from `frame.x` and `v` round the tube,
/// `dA = r(R + r cos v) du dv` and the natural normal `cos v·e(u) + sin
/// v·z` points out of the tube (`s = −1` on a face turned against it). The
/// loops run with the face on their left about its outward normal, so
/// `∬ F du dv = s ∮ −G du` with `G(u, v) = ∫₀^v F(u, t) dt`. The area's
/// `G` is `r(Rv + r sin v)`. `(x − c)·n = s(K cos v + B sin v + r)` with
/// `K(u) = (o − c)·e(u) + R` and `B = (o − c)·z`, so the share is
/// `⅓ ∮ −G_V du` (the two signs `s` cancel), `G_V` the closed form of
/// `∫₀^v r(R + r cos t)(K cos t + B sin t + r) dt`.
///
/// `(u, v)` is lifted continuously round each whole loop, its seams' uses
/// too: the two uses of a seam along a parallel lie a period of `v` apart,
/// and they are what measure a band round the tube. A loop whose lift does
/// not close (it winds round the torus: a band written without a seam)
/// bounds nothing Green's theorem reads: `None`.
fn torus_measure_at(f: &KeptFace, sel: &Selected, c: Point3, parts: usize) -> Option<(f64, f64)> {
    let AnalyticSurface::Torus {
        frame,
        major: big,
        minor: r,
    } = f.surface
    else {
        return None;
    };
    let s = if f.reversed { -1.0 } else { 1.0 };
    let tau = std::f64::consts::TAU;
    let oc = frame.origin - c;
    let (ga, gb, bz) = (oc.dot(&frame.x), oc.dot(&frame.y), oc.dot(&frame.z));
    let angles = |p: Point3| {
        let w = p - frame.origin;
        let (lx, ly, lz) = (w.dot(&frame.x), w.dot(&frame.y), w.dot(&frame.z));
        (ly.atan2(lx), lz.atan2(lx.hypot(ly) - big))
    };
    let near = |x: f64, prev: f64| x + ((prev - x) / tau).round() * tau;
    let g_area = |v: f64| r * (big * v + r * v.sin());
    let g_vol = |u: f64, v: f64| {
        let k = ga * u.cos() + gb * u.sin() + big;
        let (sv, cv) = v.sin_cos();
        r * (big * k * sv
            + big * bz * (1.0 - cv)
            + big * r * v
            + r * k * (0.5 * v + 0.25 * (2.0 * v).sin())
            + 0.5 * r * bz * sv * sv
            + r * r * sv)
    };
    let (mut i_area, mut i_volume) = (0.0, 0.0);
    for lp in &f.loops {
        let mut first: Option<(f64, f64)> = None;
        let mut prev: Option<(f64, f64)> = None;
        for h in lp {
            let mut walk: Vec<(Point3, Vector3, f64)> = Vec::new();
            if stands_off(sel, h.piece) {
                let along = if h.fwd { 1.0 } else { -1.0 };
                walk.extend(
                    off_nodes(f, sel, h.piece, parts)?
                        .into_iter()
                        .map(|n| (n.foot.0, n.foot.1, along * n.weight)),
                );
                if !h.fwd {
                    walk.reverse();
                }
            } else {
                let (at, t0, t1) = piece_curve(sel, h.piece)?;
                let (a, b) = if h.fwd { (t0, t1) } else { (t1, t0) };
                if let PieceCurve::Solved { branch, .. } = &sel.shapes[h.piece].curve {
                    let mut cuts = smooth_spans(branch.as_ref(), t0, t1);
                    if !h.fwd {
                        cuts.reverse();
                    }
                    for w in cuts.windows(2) {
                        let rough = branch.roughness(w[0], w[1]);
                        walk.extend(curve_nodes(&*at, w[0], w[1], span_parts(parts), rough)?);
                    }
                } else {
                    walk = curve_nodes(&*at, a, b, parts, 0.0)?;
                }
            }
            for (p, d, w) in walk {
                let (u0, v0) = angles(p);
                let (u, v) = match prev {
                    Some((pu, pv)) => (near(u0, pu), near(v0, pv)),
                    None => (u0, v0),
                };
                first.get_or_insert((u, v));
                prev = Some((u, v));
                let rho = big + r * v.cos();
                if !(rho.abs() > 0.0) {
                    return None;
                }
                let du = d.dot(&(frame.y * u.cos() - frame.x * u.sin())) / rho;
                let weight = w * du;
                i_area -= g_area(v) * weight;
                i_volume -= g_vol(u, v) * weight;
            }
        }
        // The lift must close: back at its first point on the same branch.
        if let (Some((fu, fv)), Some((lu, lv))) = (first, prev) {
            if (near(fu, lu) - fu).abs() > 1.0 || (near(fv, lv) - fv).abs() > 1.0 {
                return None;
            }
        }
    }
    let (area, volume) = (s * i_area, i_volume / 3.0);
    (area.is_finite() && volume.is_finite()).then_some((area, volume))
}

/// Equal parts of a curved piece's parameter range (or of each of a
/// conic's knot spans), each integrated by [`GAUSS`], for [`vector_area`].
const CURVE_PARTS: usize = 32;

/// The parts each span of a solved branch is given where a whole curved piece
/// is given `parts`: a branch has many spans, each short beside its bends.
fn span_parts(parts: usize) -> usize {
    (parts / 8).max(1)
}

/// The parts each turn of a spiral is given where a whole curved piece is
/// given `parts`.
fn turn_parts(parts: usize) -> usize {
    (parts / 4).max(1)
}

/// `∫ (p − o) × dp` along half-edge `h`, from its first vertex to its last:
/// closed form on a segment and on a circle's arc, Gauss–Legendre along the
/// curve's own parameter on an ellipse, a conic (span by span: smooth within
/// each) and a swept branch. `None` where a curve does not evaluate.
fn loop_moment(sel: &Selected, h: &Half, o: Point3, parts: usize) -> Option<Vector3> {
    let (first, last) = sel.pieces[h.piece];
    let along = if h.fwd { 1.0 } else { -1.0 };
    let gauss = |f: &dyn Fn(f64) -> Option<(Point3, Vector3)>, t0: f64, t1: f64, parts: usize| {
        let nodes = curve_nodes(f, t0, t1, parts, roughness(sel, h.piece, t0, t1))?;
        Some(
            nodes
                .into_iter()
                .fold(Vector3::ZERO, |sum, (p, d, w)| sum + (p - o).cross(&d) * w),
        )
    };
    let m = match &sel.shapes[h.piece].curve {
        PieceCurve::Line => (sel.points[first] - o).cross(&(sel.points[last] - o)),
        PieceCurve::Circle {
            centre,
            normal,
            radius,
        } => {
            // Counter-clockwise about `normal` from the piece's first vertex
            // to its last, all the way round where they are one.
            let x = unit(sel.points[first] - *centre)?;
            let y = normal.cross(&x);
            let turn = if first == last {
                std::f64::consts::TAU
            } else {
                let d = sel.points[last] - *centre;
                d.dot(&y).atan2(d.dot(&x)).rem_euclid(std::f64::consts::TAU)
            };
            let (s1, c1) = turn.sin_cos();
            let u1 = x * c1 + y * s1;
            // ∫ (c' + r u) × r u' dφ = r c' × (u(φ₁) − u(φ₀)) + r² φ₁ n.
            (*centre - o).cross(&((u1 - x) * *radius)) + *normal * (radius * radius * turn)
        }
        PieceCurve::Ellipse {
            centre,
            major_axis,
            minor_axis,
            major,
            minor,
            t0,
            t1,
        } => {
            let at = |t: f64| {
                let (st, ct) = t.sin_cos();
                Some((
                    *centre + *major_axis * (major * ct) + *minor_axis * (minor * st),
                    *major_axis * (-major * st) + *minor_axis * (minor * ct),
                ))
            };
            gauss(&at, *t0, *t1, parts)?
        }
        PieceCurve::Swept { branch, t0, t1 } => {
            let at = |t: f64| {
                let q = branch.evaluate(t).ok()?;
                Some((q.position, q.derivative1))
            };
            gauss(&at, *t0, *t1, parts)?
        }
        PieceCurve::Solved { branch, t0, t1 } => {
            let at = |t: f64| {
                let q = branch.evaluate(t).ok()?;
                Some((q.position, q.derivative1))
            };
            let mut sum = Vector3::ZERO;
            for w in smooth_spans(branch.as_ref(), *t0, *t1).windows(2) {
                sum = sum + gauss(&at, w[0], w[1], span_parts(parts))?;
            }
            sum
        }
        PieceCurve::Conic { curve, t0, t1 } => {
            let at = |t: f64| {
                let q = curve.evaluate(t).ok()?;
                Some((q.position, q.derivative1))
            };
            // Span by span: each span is one rational quadratic piece.
            let mut cuts: Vec<f64> = vec![*t0];
            cuts.extend(curve.knots.iter().copied().filter(|&k| k > *t0 && k < *t1));
            cuts.push(*t1);
            cuts.dedup();
            let mut sum = Vector3::ZERO;
            for w in cuts.windows(2) {
                sum = sum + gauss(&at, w[0], w[1], (parts / 4).max(1))?;
            }
            sum
        }
        PieceCurve::Spiral { spiral, t0, t1 } => {
            let at = |t: f64| Some((spiral.at(t), spiral.derivative(t, 1)));
            let mut sum = Vector3::ZERO;
            for w in smooth_spans(spiral, *t0, *t1).windows(2) {
                sum = sum + gauss(&at, w[0], w[1], turn_parts(parts))?;
            }
            sum
        }
        PieceCurve::Kept { curve, t0, t1 } => {
            let at = |t: f64| {
                let q = curve.evaluate(t).ok()?;
                Some((q.position, q.derivative1))
            };
            let mut sum = Vector3::ZERO;
            for w in smooth_spans(curve.as_ref(), *t0, *t1).windows(2) {
                sum = sum + gauss(&at, w[0], w[1], parts)?;
            }
            sum
        }
    };
    let m = joins(sel, h.piece)
        .into_iter()
        .fold(m, |m, (a, b)| m + (a - o).cross(&(b - o)))
        * along;
    m.is_finite().then_some(m)
}

/// [`loop_moment`] on `f`'s own surface: where the piece stands off it, along
/// the points of the surface below the piece. What lies between is the
/// strip's ([`strip_share`]).
fn surface_moment(
    f: &KeptFace,
    sel: &Selected,
    h: &Half,
    o: Point3,
    parts: usize,
) -> Option<Vector3> {
    if !stands_off(sel, h.piece) {
        return loop_moment(sel, h, o, parts);
    }
    let sum = off_nodes(f, sel, h.piece, parts)?
        .iter()
        .fold(Vector3::ZERO, |sum, n| {
            sum + (n.foot.0 - o).cross(&n.foot.1) * n.weight
        });
    let m = if h.fwd { sum } else { -sum };
    m.is_finite().then_some(m)
}

/// A cone face's area and its share of the enclosed volume,
/// `⅓ ∬ (x − c)·n dA`, from its loops alone.
///
/// On a cone `x − apex` runs along a ruling, in the tangent plane, so
/// `(x − apex)·n = 0` over the whole face and the share is
/// `⅓ (apex − c)·V`, `V = ∬ n dA` the face's vector area, which is
/// `½ ∮ (x − apex) × dx` round its loops (counter-clockwise about the
/// outward normal, as every loop here runs; a ruling adds nothing). The
/// outward normal makes the constant angle with the axis whose cosine is
/// `∓ sin α` (`−` where the face is the surface's own way round), so
/// the face's area is its vector area along the axis over that:
/// `A = ∓ z·V / sin α`, the projection's area `½ ∮ ρ² dθ` over
/// `sin α`. No quadrature over the face, and none near the apex: a face
/// holding it is measured as any other.
fn cone_measure(f: &KeptFace, sel: &Selected, c: Point3) -> Option<(f64, f64)> {
    cone_measure_at(f, sel, c, CURVE_PARTS)
}

/// [`cone_measure`] with `parts` Gauss–Legendre parts per curved piece.
fn cone_measure_at(f: &KeptFace, sel: &Selected, c: Point3, parts: usize) -> Option<(f64, f64)> {
    let AnalyticSurface::Cone { frame, half_angle } = f.surface else {
        return None;
    };
    let apex = frame.origin;
    let mut twice = Vector3::ZERO;
    for h in f.loops.iter().flatten() {
        twice = twice + surface_moment(f, sel, h, apex, parts)?;
    }
    let v = twice * 0.5;
    let side = if f.reversed { 1.0 } else { -1.0 };
    let area = side * frame.z.dot(&v) / half_angle.sin();
    let share = (apex - c).dot(&v) / 3.0;
    (area.is_finite() && share.is_finite()).then_some((area, share))
}

/// A sphere face's area and its share of the enclosed volume,
/// `⅓ ∬ (x − c)·n dA`, from its loops alone.
///
/// About the centre `o`, `(x − o)·n = σR` (`σ = −1` on a face turned
/// against its surface), so the share is `⅓ (σR·A + (o − c)·V)`, `V = ∬ n
/// dA = ½ ∮ (x − o) × dx` round the loops. The area is `R² ∮ (1 − cos φ)
/// dθ` about a pole `N` whose antipode `S` is off the face (`φ` from `N`,
/// `θ` about it): along a loop that is `∮ (w₁ dw₂ − w₂ dw₁) / (1 + w·N)`
/// for the unit `w = (x − o)/R`, smooth wherever the loop keeps clear of
/// `S`. `S` is the chart's pole, the point farthest from every piece of
/// the face; a face holding it is the whole sphere less the region its
/// loops bound the other way. Gauss–Legendre along each piece's own
/// parameter. The chart quadrature this replaces erred by up to 3e-2 of a
/// thin band's share (`a_thin_ball_band_share_is_within_the_quadrature_
/// bound`).
fn sphere_measure(f: &KeptFace, sel: &Selected, c: Point3) -> Option<(f64, f64)> {
    sphere_measure_at(f, sel, c, CURVE_PARTS)
}

/// [`sphere_measure`] with `parts` Gauss–Legendre parts per curved piece.
fn sphere_measure_at(f: &KeptFace, sel: &Selected, c: Point3, parts: usize) -> Option<(f64, f64)> {
    let AnalyticSurface::Sphere { frame, radius: r } = f.surface else {
        return None;
    };
    let Chart::Sphere { d, .. } = f.chart else {
        return None;
    };
    let o = frame.origin;
    let sigma = if f.reversed { -1.0 } else { 1.0 };
    let n = -d;
    let e1 = unit(n.perpendicular())?;
    let e2 = n.cross(&e1);
    let mut twice = Vector3::ZERO;
    let mut turns = 0.0;
    for h in f.loops.iter().flatten() {
        twice = twice + surface_moment(f, sel, h, o, parts)?;
        turns += loop_cap_angle(f, sel, h, o, r, n, e1, e2, parts)?;
    }
    let whole = 4.0 * std::f64::consts::PI * r * r;
    let area = sigma * r * r * turns + if f.unbounded { whole } else { 0.0 };
    let share = (sigma * r * area + (o - c).dot(&(twice * 0.5))) / 3.0;
    (area.is_finite() && share.is_finite()).then_some((area, share))
}

/// `∮ (1 − cos φ) dθ` along half-edge `h` on the sphere about `o` of
/// radius `r`, `φ` from the pole `n` and `θ` about it from `e1` toward `e2`
/// ([`sphere_measure`]). `None` where a curve does not evaluate or passes
/// through the antipode of `n`.
#[allow(clippy::too_many_arguments)]
fn loop_cap_angle(
    f: &KeptFace,
    sel: &Selected,
    h: &Half,
    o: Point3,
    r: f64,
    n: Vector3,
    e1: Vector3,
    e2: Vector3,
    parts: usize,
) -> Option<f64> {
    let (first, last) = sel.pieces[h.piece];
    let along = if h.fwd { 1.0 } else { -1.0 };
    let form = |p: Point3, d: Vector3| -> Option<f64> {
        let w = (p - o) * (1.0 / r);
        let dw = d * (1.0 / r);
        let den = 1.0 + w.dot(&n);
        (den > 1e-12).then(|| (w.dot(&e1) * dw.dot(&e2) - w.dot(&e2) * dw.dot(&e1)) / den)
    };
    if stands_off(sel, h.piece) {
        let mut sum = 0.0;
        for node in off_nodes(f, sel, h.piece, parts)? {
            sum += form(node.foot.0, node.foot.1)? * node.weight;
        }
        return sum.is_finite().then_some(sum * along);
    }
    let gauss = |at: &dyn Fn(f64) -> Option<(Point3, Vector3)>, t0: f64, t1: f64| {
        let mut sum = 0.0;
        for (p, d, w) in curve_nodes(at, t0, t1, parts, roughness(sel, h.piece, t0, t1))? {
            sum += form(p, d)? * w;
        }
        Some(sum)
    };
    let v = match &sel.shapes[h.piece].curve {
        PieceCurve::Line => return None,
        PieceCurve::Circle {
            centre,
            normal,
            radius,
        } => {
            let x = unit(sel.points[first] - *centre)?;
            let y = normal.cross(&x);
            let turn = if first == last {
                std::f64::consts::TAU
            } else {
                let q = sel.points[last] - *centre;
                q.dot(&y).atan2(q.dot(&x)).rem_euclid(std::f64::consts::TAU)
            };
            let at = |t: f64| {
                let (st, ct) = t.sin_cos();
                Some((
                    *centre + (x * ct + y * st) * *radius,
                    (y * ct - x * st) * *radius,
                ))
            };
            gauss(&at, 0.0, turn)?
        }
        PieceCurve::Ellipse {
            centre,
            major_axis,
            minor_axis,
            major,
            minor,
            t0,
            t1,
        } => {
            let at = |t: f64| {
                let (st, ct) = t.sin_cos();
                Some((
                    *centre + *major_axis * (major * ct) + *minor_axis * (minor * st),
                    *major_axis * (-major * st) + *minor_axis * (minor * ct),
                ))
            };
            gauss(&at, *t0, *t1)?
        }
        PieceCurve::Swept { branch, t0, t1 } => {
            let at = |t: f64| {
                let q = branch.evaluate(t).ok()?;
                Some((q.position, q.derivative1))
            };
            gauss(&at, *t0, *t1)?
        }
        PieceCurve::Solved { branch, t0, t1 } => {
            let at = |t: f64| {
                let q = branch.evaluate(t).ok()?;
                Some((q.position, q.derivative1))
            };
            let mut sum = 0.0;
            for w in smooth_spans(branch.as_ref(), *t0, *t1).windows(2) {
                sum += gauss(&at, w[0], w[1])?;
            }
            sum
        }
        PieceCurve::Conic { curve, t0, t1 } => {
            let at = |t: f64| {
                let q = curve.evaluate(t).ok()?;
                Some((q.position, q.derivative1))
            };
            gauss(&at, *t0, *t1)?
        }
        // No spiral about an axis lies in a sphere.
        PieceCurve::Spiral { .. } => return None,
        PieceCurve::Kept { curve, t0, t1 } => {
            let at = |t: f64| {
                let q = curve.evaluate(t).ok()?;
                Some((q.position, q.derivative1))
            };
            let mut sum = 0.0;
            for w in smooth_spans(curve.as_ref(), *t0, *t1).windows(2) {
                sum += gauss(&at, w[0], w[1])?;
            }
            sum
        }
    };
    let mut v = v;
    for (a, b) in joins(sel, h.piece) {
        let at = |t: f64| Some((a + (b - a) * t, b - a));
        v += gauss(&at, 0.0, 1.0)?;
    }
    let v = v * along;
    v.is_finite().then_some(v)
}

/// [`integrate_region`] over a curved face's region (a sphere's unbounded
/// region as the whole sphere less its holes).
fn curved_integrals(f: &KeptFace, sel: &Selected, c: Point3) -> (f64, f64, Vector3) {
    let g = geo(f, sel);
    let polys: Vec<Vec<Vector2>> = f
        .loops
        .iter()
        .map(|l| super::piece::loop_polygon(&g, l))
        .collect();
    if !f.unbounded {
        return integrate_region(f, &polys, c);
    }
    let AnalyticSurface::Sphere { frame, radius } = f.surface else {
        // Any other whole is measured from its loops alone, or not known.
        let none = f64::NAN;
        return (none, none, Vector3::new(none, none, none));
    };
    // The whole sphere: `⅓ ∬ (x − c)·n dA` is `±r/3` of its area, `∬ n dA`
    // over a closed surface is zero, and `∬ x dA` is its area at its centre.
    let whole_area = 4.0 * std::f64::consts::PI * radius * radius;
    let side = if f.reversed { -1.0 } else { 1.0 };
    let whole_volume = side * radius * whole_area / 3.0;
    let (mut area, mut volume, mut moment) = (whole_area, whole_volume, frame.origin * whole_area);
    for p in &polys {
        let (a, v, m) = integrate_region(f, std::slice::from_ref(p), c);
        area -= a;
        volume -= v;
        moment = moment - m;
    }
    (area, volume, moment)
}

/// How far, on the unit sphere, the kernel's boundary integral wants the
/// pole it puts at a sphere face's recorded point, and the antipodal pole,
/// from every boundary point (its `MIN_POLE_CLEARANCE` is 1e-5: this asks
/// far more, where the face allows it).
const HINT_CLEARANCE: f64 = 0.1;

/// The point a sphere face is recorded by (`cap_apex_hint`), inside the
/// face. The kernel reads it twice: its sphere mesher fans an arc-bounded
/// face from it, best from the region's centroid; its boundary integral
/// puts one pole there and the other opposite, both clear of the boundary.
/// So the centroid moved out onto the sphere where it is inside and both it
/// and its antipode stand clear; else, of the points tried (the centroid,
/// the point the face was classified at, the chart's pole, the frame's axes
/// and the classifier's directions), the inside one whose poles stand
/// farthest from the boundary; else the point it was classified at.
fn sphere_hint(f: &KeptFace, sel: &Selected) -> Point3 {
    let AnalyticSurface::Sphere { frame, radius } = f.surface else {
        return f.inside;
    };
    let c = frame.origin;
    let rim: Vec<Vector3> = f
        .loops
        .iter()
        .flatten()
        .flat_map(|h| {
            let s = &sel.shapes[h.piece];
            s.samples.iter().copied().chain([sel.points[h.from]])
        })
        .filter_map(|q| unit(q - c))
        .collect();
    // The nearer of the two poles' distances to the boundary, on the unit
    // sphere.
    let poles_clear = |p: Point3| -> f64 {
        let Some(d) = unit(p - c) else {
            return 0.0;
        };
        rim.iter()
            .map(|q| (*q - d).magnitude().min((*q + d).magnitude()))
            .fold(f64::INFINITY, f64::min)
    };
    let inside = |p: Point3| matches!(locate(f, sel, p), Where::Inside(_));
    let (area, _, moment) = curved_integrals(f, sel, c);
    let centroid = (area > 0.0)
        .then(|| unit(moment * (1.0 / area) - c))
        .flatten()
        .map(|d| c + d * radius);
    if let Some(p) = centroid {
        if poles_clear(p) >= HINT_CLEARANCE && inside(p) {
            return p;
        }
    }
    let mut dirs: Vec<Vector3> = Vec::new();
    if let Chart::Sphere { d, .. } = f.chart {
        dirs.push(d);
    }
    for axis in [frame.x, frame.y, frame.z] {
        dirs.push(axis);
        dirs.push(-axis);
    }
    dirs.extend(
        classify::DIRECTIONS
            .iter()
            .filter_map(|d| unit(Vector3::new(d[0], d[1], d[2]))),
    );
    let mut tries: Vec<Point3> = centroid.into_iter().collect();
    tries.push(f.inside);
    tries.extend(dirs.iter().map(|&d| c + d * radius));
    // The mesher reads which side of a rim circle the face is from the
    // point's side of the circle's plane through the centre, so points are
    // first sought within 60° of the centroid, turned from it toward each
    // direction tried, and only then anywhere.
    let toward = centroid.and_then(|p| unit(p - c));
    let near: Vec<Point3> = match toward {
        Some(cd) => dirs
            .iter()
            .filter_map(|&d| unit(cd + d * 0.75))
            .chain(dirs.iter().copied())
            .filter(|d| d.dot(&cd) >= 0.5)
            .map(|d| c + d * radius)
            .collect(),
        None => Vec::new(),
    };
    let best = |points: Vec<Point3>| {
        points
            .into_iter()
            .filter(|&p| inside(p))
            .map(|p| (poles_clear(p), p))
            .max_by(|a, b| a.0.total_cmp(&b.0))
    };
    match best(near) {
        Some((clear, p)) if clear >= HINT_CLEARANCE => p,
        _ => best(tries).map_or(f.inside, |(_, p)| p),
    }
}

/// Where `p` lies relative to a kept face.
fn locate(f: &KeptFace, sel: &Selected, p: Point3) -> Where {
    if f.whole.is_some() {
        return Where::Boundary;
    }
    if f.is_plane() {
        if f.normal.dot(&(p - f.origin)).abs() > tol::LINEAR {
            return Where::Outside;
        }
        let g = geo(f, sel);
        let q = f.uv(p);
        let mut inside = false;
        for l in &f.loops {
            let poly: Vec<Vector2> = arrange::loop_polygon(&g, l);
            let m = poly.len();
            if (0..m)
                .any(|i| arrange::segment_distance(q, poly[i], poly[(i + 1) % m]) <= tol::LINEAR)
            {
                return Where::Boundary;
            }
            if arrange::inside_polygon(&poly, q) {
                inside = !inside;
            }
        }
        return if inside {
            Where::Inside(q)
        } else {
            Where::Outside
        };
    }
    if f.surface.distance(p) > tol::LINEAR {
        return Where::Outside;
    }
    // On a curved face the boundary is read along the pieces' samples in
    // space; inside by parity in the chart.
    for h in f.loops.iter().flatten() {
        let s = &sel.shapes[h.piece];
        let near = s.samples.windows(2).any(|w| {
            let (a, b) = (w[0], w[1]);
            let ab = b - a;
            let len2 = ab.dot(&ab);
            let t = if len2 > 0.0 {
                ((p - a).dot(&ab) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            p.distance(&(a + ab * t)) <= 10.0 * tol::LINEAR
        });
        if near {
            return Where::Boundary;
        }
    }
    let g = geo(f, sel);
    let q = f.chart.map(p);
    let mut inside = f.unbounded;
    for l in &f.loops {
        if arrange::inside_polygon(&super::piece::loop_polygon(&g, l), q) {
            inside = !inside;
        }
    }
    if inside {
        Where::Inside(q)
    } else {
        Where::Outside
    }
}

fn face_box(f: &KeptFace, sel: &Selected) -> (Point3, Point3) {
    if let Some(whole) = &f.whole {
        return whole.bbox;
    }
    let mut lo = Vector3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
    let mut hi = -lo;
    for h in f.loops.iter().flatten() {
        lo = lo.min(&sel.points[h.from]);
        hi = hi.max(&sel.points[h.from]);
        let s = &sel.shapes[h.piece];
        if s.straight {
            continue;
        }
        for p in &s.samples {
            lo = lo.min(p);
            hi = hi.max(p);
        }
    }
    if let AnalyticSurface::Sphere { frame, radius } = f.surface {
        if f.unbounded || f.loops.is_empty() {
            let r = Vector3::new(radius, radius, radius);
            lo = lo.min(&(frame.origin - r));
            hi = hi.max(&(frame.origin + r));
        }
    }
    // A torus face reaches round its tube past its edges: the whole torus's
    // box.
    if let AnalyticSurface::Torus {
        frame,
        major,
        minor,
    } = f.surface
    {
        let r = Vector3::new(major + minor, major + minor, major + minor);
        lo = lo.min(&(frame.origin - r));
        hi = hi.max(&(frame.origin + r));
    }
    if let AnalyticSurface::Revolved { frame, meridian } = f.surface {
        let bb = super::whole::turned_box(&frame, &meridian, (lo, hi));
        lo = lo.min(&bb.0);
        hi = hi.max(&bb.1);
    }
    // A cone face holding its apex reaches it, past every edge.
    if let AnalyticSurface::Cone { frame, .. } = f.surface {
        let g = geo(f, sel);
        let q = f.chart.map(frame.origin);
        let holds = f
            .loops
            .iter()
            .filter(|l| arrange::inside_polygon(&arrange::loop_polygon(&g, l), q))
            .count()
            % 2
            == 1;
        if holds {
            lo = lo.min(&frame.origin);
            hi = hi.max(&frame.origin);
        }
    }
    let pad = Vector3::new(tol::LINEAR, tol::LINEAR, tol::LINEAR);
    (lo - pad, hi + pad)
}

/// A kept face as a ray meets it.
fn ray_surface(f: &KeptFace) -> RaySurface<'static> {
    if let Some(whole) = &f.whole {
        return match whole.ray.clone() {
            Some(t) => RaySurface::Freeform(Box::new(move |p, d| t.crossings(p, d))),
            None => RaySurface::Whole,
        };
    }
    match f.surface {
        AnalyticSurface::Cylinder { frame, radius } => RaySurface::Cylinder {
            o: frame.origin,
            z: frame.z,
            r: radius,
        },
        AnalyticSurface::Sphere { frame, radius } => RaySurface::Sphere {
            c: frame.origin,
            r: radius,
        },
        AnalyticSurface::Cone { frame, half_angle } => RaySurface::Cone {
            apex: frame.origin,
            z: frame.z,
            sin: half_angle.sin(),
            cos: half_angle.cos(),
        },
        AnalyticSurface::Torus { .. } => RaySurface::Torus(f.surface),
        AnalyticSurface::Revolved { .. } => RaySurface::Turned(f.surface),
        AnalyticSurface::Helicoid { .. } => RaySurface::Helicoid(f.surface),
        AnalyticSurface::Plane { .. } => RaySurface::Plane {
            origin: f.origin,
            normal: f.normal,
        },
    }
}

/// The vertices a merge leaves in the middle of a straight edge taken out:
/// where exactly two corners of the result meet at a vertex (the two faces
/// of one edge, nothing else touching there), and the two straight pieces
/// through it run straight on (the vertex within `LINEAR` of the line
/// through their far ends), the two pieces become one, in both faces. A
/// contact, where more faces meet, keeps its vertex. Merged neighbours that
/// were cut apart leave such vertices, a tolerance apart where faces a hair
/// apart cut them, and they bound nothing.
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
                        && !sel.shapes[h1.piece].is_kept()
                        && !sel.shapes[h2.piece].is_kept()
                        && sel.shapes[h1.piece].straight
                        && sel.shapes[h2.piece].straight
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
        let tol = sel.shapes[h1.piece].tol.max(sel.shapes[h2.piece].tol);
        sel.shapes.push(PieceShape {
            tol,
            ..PieceShape::line(sel.points[h1.from], sel.points[h2.to])
        });
        // Every corner at the vertex: this one, and the other face's, which
        // runs the two pieces the other way (on a seam, the same face's
        // other side of it).
        for f in faces.iter_mut() {
            for l in f.loops.iter_mut() {
                while let Some(k) = {
                    let m = l.len();
                    (0..m).find(|&k| {
                        let (x, y) = (l[k], l[(k + 1) % m]);
                        x.to == h1.to
                            && ((x.piece == h1.piece && y.piece == h2.piece)
                                || (x.piece == h2.piece && y.piece == h1.piece))
                    })
                } {
                    let m = l.len();
                    let (from, to) = (l[k].from, l[(k + 1) % m].to);
                    let joined = Half {
                        piece,
                        from,
                        to,
                        fwd: from == h1.from,
                    };
                    let next = (k + 1) % m;
                    l[k] = joined;
                    l.remove(next);
                }
            }
        }
    }
}

/// Where piece `piece`'s curve ends off its vertices, the straight joins that
/// close it up: from its first vertex to its start, and from its end to its
/// last vertex. A segment is drawn between its vertices and has none.
fn joins(sel: &Selected, piece: usize) -> Vec<(Point3, Point3)> {
    let (first, last) = sel.pieces[piece];
    let Some((at, t0, t1)) = piece_curve(sel, piece) else {
        return Vec::new();
    };
    let (Some((start, _)), Some((end, _))) = (at(t0), at(t1)) else {
        return Vec::new();
    };
    // Round a closed piece the way out to its vertex is the way back.
    let (from, to) = if first == last {
        (end, start)
    } else {
        (sel.points[first], sel.points[last])
    };
    let ends = if first == last {
        vec![(from, to)]
    } else {
        vec![(from, start), (end, to)]
    };
    ends.into_iter()
        .filter(|(a, b)| a.distance(b) > tol::LINEAR)
        .collect()
}

/// The kept faces joined into bodies and voids, each with its own copies of
/// its vertices and edges.
///
/// Also what each written face came from, in the order of [`Sewn::faces`].
pub(crate) fn sew(mut sel: Selected) -> Result<(Sewn, SewnMeasure, Vec<Vec<Part>>)> {
    let mut faces = merge_same_surface(sel.faces.clone(), &sel)?;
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
        // Each sheet measured about the middle of its own box
        // ([`face_measure`]): a sheet's volume is the same about any point,
        // its quadrature error is not, and grows with the distance.
        let centres: Vec<Point3> = sheets
            .iter()
            .map(|s| {
                let mut lo = Vector3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
                let mut hi = -lo;
                for &f in s {
                    let (a, b) = face_box(&faces[f], &sel);
                    lo = lo.min(&a);
                    hi = hi.max(&b);
                }
                let mid = (lo + hi) * 0.5;
                if mid.is_finite() {
                    mid
                } else {
                    Point3::ZERO
                }
            })
            .collect();
        let measures: Vec<(f64, f64)> = faces
            .iter()
            .enumerate()
            .map(|(i, f)| face_measure(f, &sel, centres[sheet_of[i]]))
            .collect();
        let volumes: Vec<f64> = sheets
            .iter()
            .map(|s| s.iter().map(|&f| measures[f].1).sum())
            .collect();
        let flat: Vec<bool> = sheets
            .iter()
            .zip(&volumes)
            .map(|(s, &v)| {
                let area: f64 = s.iter().map(|&f| measures[f].0).sum();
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
            // No sheet bounds material. Where a sheet's volume is within
            // what its chart-measured faces resolve, its sign is not known,
            // and an empty answer would be a guess: refused instead.
            let unresolved = sheets
                .iter()
                .zip(&volumes)
                .zip(&flat)
                .any(|((s, &v), &thin)| {
                    if thin {
                        return false;
                    }
                    let resolves: f64 = s
                        .iter()
                        .filter(|&&f| {
                            !faces[f].is_plane()
                                && faces[f].whole.is_none()
                                && exact_measure(&faces[f], &sel, centres[sheet_of[f]]).is_none()
                        })
                        .map(|&f| QUADRATURE_RESOLVES * measures[f].1.abs())
                        .sum();
                    v.abs() <= resolves
                });
            return Err(if unresolved {
                GeneralBooleanError::UnsupportedContact(
                    "a result whose volume is below what its curved faces' measure resolves".into(),
                )
            } else {
                GeneralBooleanError::EmptyResult
            });
        }
        // A void lies in the smallest body round it.
        let mut voids: Vec<usize> = Vec::new();
        for k in (0..sheets.len()).filter(|&k| volumes[k] <= 0.0) {
            let probes: Vec<Point3> = sheets[k]
                .iter()
                .flat_map(|&f| points_of(&faces[f], &sel))
                .collect();
            let host = bodies
                .iter()
                .copied()
                .filter(|&b| {
                    let rays: Vec<RayFace> = sheets[b]
                        .iter()
                        .map(|&f| {
                            let face = &faces[f];
                            let sel = &sel;
                            RayFace {
                                surface: ray_surface(face),
                                bbox: face_box(face, sel),
                                locate: Box::new(move |p| locate(face, sel, p)),
                            }
                        })
                        .collect();
                    // A void may touch the body's wall from inside, and a
                    // point of the contact reads either way: most say.
                    let read: Vec<bool> = probes
                        .iter()
                        .filter_map(|&p| classify::contains(&rays, p))
                        .collect();
                    2 * read.iter().filter(|r| **r).count() > read.len()
                })
                .min_by(|&a, &b| volumes[a].total_cmp(&volumes[b]));
            if host.is_none() {
                return Err(GeneralBooleanError::Sew(
                    "a shell encloses negative volume and lies in no body".into(),
                ));
            }
            voids.push(k);
        }
        // The result's own measure, from the faces' measures above: every
        // sheet is written (bodies and voids), each face's share about its
        // sheet's centre, so the sum is the result's volume.
        let mut measure = SewnMeasure {
            volume: volumes.iter().sum(),
            area: measures.iter().map(|m| m.0).sum(),
            share_scale: measures.iter().map(|m| m.1.abs()).sum(),
            volume_bound: 0.0,
            area_bound: 0.0,
        };
        for (i, f) in faces.iter().enumerate() {
            let (area_bound, volume_bound) =
                measure_bound(f, &sel, centres[sheet_of[i]], measures[i]);
            measure.area_bound += area_bound;
            measure.volume_bound += volume_bound;
        }
        return Ok((
            copies(&faces, &sel, &partners, &sheets, &bodies, &voids),
            measure,
            faces.into_iter().map(|f| f.parts).collect(),
        ));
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
    let edges: Vec<SewnEdge> = edge_piece
        .iter()
        .enumerate()
        .map(|(c, &piece)| {
            let (a, b) = sel.pieces[piece];
            SewnEdge {
                a: vertex_at.get(&(a, c)).copied().unwrap_or(usize::MAX),
                b: vertex_at.get(&(b, c)).copied().unwrap_or(usize::MAX),
                curve: sel.shapes[piece].curve.clone(),
                tol: sel.shapes[piece].tol,
            }
        })
        .collect();
    let sewn_faces: Vec<SewnFace> = faces
        .iter()
        .enumerate()
        .map(|(fi, f)| SewnFace {
            surface: if f.whole.is_some() {
                FaceSurface::Whole {
                    from: f.from.1,
                    flipped: f.flipped,
                    cut: f.whole.as_ref().is_some_and(|w| w.cut),
                }
            } else if f.is_plane() {
                FaceSurface::Plane {
                    origin: f.origin,
                    normal: f.normal,
                }
            } else {
                FaceSurface::Copy {
                    from: f.from.1,
                    flipped: f.flipped,
                }
            },
            loops: f
                .loops
                .iter()
                .enumerate()
                .map(|(li, l)| {
                    l.iter()
                        .enumerate()
                        .map(|(ti, h)| {
                            let c = copy_of.get(&(fi, li, ti)).copied().unwrap_or(usize::MAX);
                            (c, h.fwd)
                        })
                        .collect()
                })
                .collect(),
            inside: (!f.is_plane() && f.whole.is_none()).then(|| sphere_hint(f, sel)),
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

#[cfg(test)]
mod tests {
    use super::super::planar;
    use super::*;
    use crate::math::Matrix4;
    use crate::operations::transform::{transform_solid, TransformOptions};
    use crate::operations::BooleanOp;
    use crate::primitives::solid::SolidId;
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
    use std::f64::consts::PI;

    /// The strip between a rim and a wider or narrower edge about it is a
    /// flat ring: its area times its height above `c`, whatever the width.
    /// Its rulings run longer the farther out, which no cut through a part
    /// shows: there it is of the second power of the width.
    #[test]
    fn a_strip_beside_a_rim_is_a_ring() {
        const NODES: usize = 8;
        let (r, z) = (10.0, 7.0);
        for wide in [3.0, -3.0, 0.02] {
            let at = |radius: f64, turn: f64| {
                (
                    Point3::new(radius * turn.cos(), radius * turn.sin(), z),
                    Vector3::new(-radius * turn.sin(), radius * turn.cos(), 0.0),
                )
            };
            let c = Point3::new(1.0, -2.0, 3.0);
            let got: f64 = (0..NODES)
                .map(|i| {
                    let turn = 2.0 * PI * i as f64 / NODES as f64;
                    let node = OffNode {
                        edge: at(r + wide, turn),
                        foot: at(r, turn),
                        weight: 2.0 * PI / NODES as f64,
                    };
                    node.strip(c)
                })
                .sum();
            let ring = PI * ((r + wide) * (r + wide) - r * r);
            let want = ring * (z - c.z);
            assert!(
                (got - want).abs() <= 1e-12 * want.abs(),
                "{wide}: {got}, want {want}"
            );
        }
    }

    fn rod(
        m: &mut BRepModel,
        pose: Matrix4,
        base: Point3,
        axis: Vector3,
        r: f64,
        h: f64,
    ) -> SolidId {
        let GeometryId::Solid(id) = TopologyBuilder::new(m)
            .create_cylinder_3d(base, axis, r, h)
            .expect("cylinder")
        else {
            panic!("not a solid")
        };
        transform_solid(m, id, pose, TransformOptions::default()).expect("pose");
        id
    }

    fn poses() -> [(&'static str, Matrix4); 2] {
        [
            ("unrotated", Matrix4::IDENTITY),
            (
                "turned",
                Matrix4::rotation_axis(
                    Point3::new(5.0, 5.0, 5.0),
                    Vector3::new(0.3, -0.7, 0.5),
                    0.83,
                )
                .expect("rotation"),
            ),
        ]
    }

    /// The faces `sew` measures for `op` of `a` and `b`, and the middle of
    /// their box it measures them about.
    fn kept(
        m: &BRepModel,
        a: SolidId,
        b: SolidId,
        op: BooleanOp,
    ) -> (Vec<KeptFace>, Selected, Point3) {
        let work = planar::Work::new(m, a, b).expect("work");
        let (mut sel, _) = work.select(op).expect("select");
        let mut faces = merge_same_surface(sel.faces.clone(), &sel).expect("merge");
        drop_straight_vertices(&mut faces, &mut sel);
        let mut lo = Vector3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut hi = -lo;
        for f in &faces {
            let (p, q) = face_box(f, &sel);
            lo = lo.min(&p);
            hi = hi.max(&q);
        }
        (faces, sel, (lo + hi) * 0.5)
    }

    /// `∬ (area, ⅓ (x − c)·n)` over the part of the cone with apex `apex`,
    /// axis `z`, first axis `e1`, half angle `alpha` where `θ` (about `z`
    /// from `e1`) runs over `t0..t1` and the slant distance from the apex
    /// over `s0..s1`, its outward normal the surface's (`side` 1) or
    /// against it (`side` -1): by Gauss–Legendre over the rectangle, the
    /// integrand `(x − c)·n` read directly (not through the apex identity
    /// [`cone_measure`] rests on).
    #[allow(clippy::too_many_arguments)]
    fn cone_patch(
        apex: Point3,
        z: Vector3,
        e1: Vector3,
        alpha: f64,
        (t0, t1): (f64, f64),
        (s0, s1): (f64, f64),
        side: f64,
        c: Point3,
    ) -> (f64, f64) {
        let e2 = z.cross(&e1);
        let (sa, ca) = alpha.sin_cos();
        let n = 64;
        let (dt, ds) = ((t1 - t0) / n as f64, (s1 - s0) / n as f64);
        let (mut area, mut share) = (0.0, 0.0);
        for i in 0..n {
            for (gi, wi) in GAUSS {
                let t = t0 + dt * (i as f64 + 0.5 + 0.5 * gi);
                let e = e1 * t.cos() + e2 * t.sin();
                let normal = (e * ca - z * sa) * side;
                for j in 0..n {
                    for (gj, wj) in GAUSS {
                        let s = s0 + ds * (j as f64 + 0.5 + 0.5 * gj);
                        let x = apex + (e * sa + z * ca) * s;
                        let w = wi * wj * 0.25 * dt * ds * s * sa;
                        area += w;
                        share += w * (x - c).dot(&normal) / 3.0;
                    }
                }
            }
        }
        (area, share)
    }

    fn cone_solid(
        m: &mut BRepModel,
        pose: Matrix4,
        base: Point3,
        bottom: f64,
        top: f64,
        h: f64,
    ) -> SolidId {
        let GeometryId::Solid(id) = TopologyBuilder::new(m)
            .create_cone_3d(base, Vector3::Z, bottom, top, h)
            .expect("cone")
        else {
            panic!("not a solid")
        };
        transform_solid(m, id, pose, TransformOptions::default()).expect("pose");
        id
    }

    fn box_solid(m: &mut BRepModel, pose: Matrix4, lo: [f64; 3], hi: [f64; 3]) -> SolidId {
        let GeometryId::Solid(id) = TopologyBuilder::new(m)
            .create_box_3d(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2])
            .expect("box")
        else {
            panic!("not a solid")
        };
        let centre = Vector3::new(
            0.5 * (lo[0] + hi[0]),
            0.5 * (lo[1] + hi[1]),
            0.5 * (lo[2] + hi[2]),
        );
        transform_solid(
            m,
            id,
            pose * Matrix4::from_translation(&centre),
            TransformOptions::default(),
        )
        .expect("pose");
        id
    }

    /// A cone face's area and share ([`cone_measure`]) against the same
    /// integrals taken over the face's rectangle in `(θ, s)`: the wedge a
    /// plane through the apex leaves (its loop runs through the apex), the
    /// whole lateral face round the apex turned inside out (a void), and a
    /// frustum's band between two circles; unrotated and turned, about a
    /// point off the axis.
    #[test]
    fn a_cone_faces_measure_is_exact() {
        // Apex at the origin opening along z, radius 2 at height 4.
        let alpha = 0.5_f64.atan();
        let l = 20.0_f64.sqrt();
        for (pose_name, pose) in poses() {
            let map = |v: Vector3| pose.transform_vector(&v);
            let apex = pose.transform_point(&Point3::ORIGIN);
            let (z, e1) = (map(Vector3::Z), map(Vector3::X));
            // The wedge x ≥ 0: θ from -π/2 to π/2.
            let mut m = BRepModel::new();
            let a = cone_solid(&mut m, pose, Point3::ORIGIN, 0.0, 2.0, 4.0);
            let b = box_solid(&mut m, pose, [0.0, -10.0, -1.0], [10.0, 10.0, 5.0]);
            let (faces, sel, c) = kept(&m, a, b, BooleanOp::Intersection);
            let c = c + Vector3::new(0.7, -1.3, 0.4);
            let want = cone_patch(apex, z, e1, alpha, (-0.5 * PI, 0.5 * PI), (0.0, l), 1.0, c);
            check_cone_faces(&faces, &sel, c, &[want], &format!("wedge {pose_name}"));
            // The whole face round the apex, a void's (box less cone).
            let mut m = BRepModel::new();
            let a = cone_solid(&mut m, pose, Point3::ORIGIN, 0.0, 2.0, 4.0);
            let b = box_solid(&mut m, pose, [-5.0, -5.0, -1.0], [5.0, 5.0, 5.0]);
            let (faces, sel, c) = kept(&m, b, a, BooleanOp::Difference);
            let c = c + Vector3::new(0.7, -1.3, 0.4);
            let want = cone_patch(apex, z, e1, alpha, (0.0, 2.0 * PI), (0.0, l), -1.0, c);
            check_cone_faces(&faces, &sel, c, &[want], &format!("void {pose_name}"));
            // A frustum (radius 1 at z 0, 3 at z 2: apex at z -1, tan 1)
            // cut by a coaxial cylinder of radius 2 at z 1: the band z 1..2
            // outside it (the union) is kept.
            let mut m = BRepModel::new();
            let a = cone_solid(&mut m, pose, Point3::ORIGIN, 1.0, 3.0, 2.0);
            let b = rod(
                &mut m,
                pose,
                Point3::new(0.0, 0.0, -1.0),
                Vector3::Z,
                2.0,
                4.0,
            );
            let (faces, sel, c) = kept(&m, a, b, BooleanOp::Union);
            let c = c + Vector3::new(0.7, -1.3, 0.4);
            let apex = pose.transform_point(&Point3::new(0.0, 0.0, -1.0));
            let s2 = 2.0_f64.sqrt();
            let want = cone_patch(
                apex,
                z,
                e1,
                0.25 * PI,
                (0.0, 2.0 * PI),
                (2.0 * s2, 3.0 * s2),
                1.0,
                c,
            );
            check_cone_faces(&faces, &sel, c, &[want], &format!("band {pose_name}"));
        }
    }

    /// A sphere face's area and share ([`sphere_measure`]) against closed
    /// forms, about a point off the centre: a ball of radius 3 cut by the
    /// plane z = 1 (the cap kept by an intersection with the box above it,
    /// and the rest of the ball, holding the chart's far pole, by a
    /// difference), and the band a rod of radius 2 along the axis leaves
    /// (ball less rod); unrotated and turned.
    #[test]
    fn a_sphere_faces_measure_is_exact() {
        let r = 3.0_f64;
        for (pose_name, pose) in poses() {
            let map = |v: Vector3| pose.transform_vector(&v);
            let o = pose.transform_point(&Point3::ORIGIN);
            let z = map(Vector3::Z);
            let ball = |m: &mut BRepModel| {
                let GeometryId::Solid(id) = TopologyBuilder::new(m)
                    .create_sphere_3d(Point3::ORIGIN, r)
                    .expect("ball")
                else {
                    panic!("not a solid")
                };
                transform_solid(m, id, pose, TransformOptions::default()).expect("pose");
                id
            };
            let off = Vector3::new(0.7, -1.3, 0.4);
            // The cap z >= 1 and the rest.
            let a2 = r * r - 1.0;
            let cap = 2.0 * PI * r * (r - 1.0);
            for (op, area, vz) in [
                (BooleanOp::Intersection, cap, PI * a2),
                (BooleanOp::Difference, 4.0 * PI * r * r - cap, -PI * a2),
            ] {
                let mut m = BRepModel::new();
                let a = ball(&mut m);
                let b = box_solid(&mut m, pose, [-5.0, -5.0, 1.0], [5.0, 5.0, 5.0]);
                let (faces, sel, c) = kept(&m, a, b, op);
                let c = c + off;
                let share = (r * area + (o - c).dot(&(z * vz))) / 3.0;
                check_sphere_faces(
                    &faces,
                    &sel,
                    c,
                    (area, share),
                    &format!("{op:?} {pose_name}"),
                );
            }
            // The band |z| <= h a rod of radius 2 leaves.
            let mut m = BRepModel::new();
            let a = ball(&mut m);
            let b = rod(
                &mut m,
                pose,
                Point3::new(0.0, 0.0, -5.0),
                Vector3::Z,
                2.0,
                10.0,
            );
            let (faces, sel, c) = kept(&m, a, b, BooleanOp::Difference);
            let c = c + off;
            let h = (r * r - 4.0_f64).sqrt();
            let area = 2.0 * PI * r * 2.0 * h;
            check_sphere_faces(
                &faces,
                &sel,
                c,
                (area, r * area / 3.0),
                &format!("band {pose_name}"),
            );
        }
    }

    /// The one sphere face of `faces` measured against `want`, to 1e-11.
    fn check_sphere_faces(
        faces: &[KeptFace],
        sel: &Selected,
        c: Point3,
        want: (f64, f64),
        what: &str,
    ) {
        let got: Vec<(f64, f64)> = faces
            .iter()
            .filter(|f| matches!(f.surface, AnalyticSurface::Sphere { .. }))
            .map(|f| sphere_measure(f, sel, c).expect("measured"))
            .collect();
        assert_eq!(got.len(), 1, "{what}: sphere faces {got:?}");
        let (a, s) = got[0];
        assert!(
            (a - want.0).abs() <= 1e-11 * want.0
                && (s - want.1).abs() <= 1e-11 * want.0.max(want.1.abs()),
            "{what}: area {a} share {s}, want {want:?}"
        );
    }

    /// Every cone face of `faces` measured, against `want` (area, share) in
    /// any order, to 1e-11 of the area.
    fn check_cone_faces(
        faces: &[KeptFace],
        sel: &Selected,
        c: Point3,
        want: &[(f64, f64)],
        what: &str,
    ) {
        let got: Vec<(f64, f64)> = faces
            .iter()
            .filter(|f| matches!(f.surface, AnalyticSurface::Cone { .. }))
            .map(|f| cone_measure(f, sel, c).expect("measured"))
            .collect();
        assert_eq!(got.len(), want.len(), "{what}: cone faces");
        for &(wa, ws) in want {
            assert!(
                got.iter().any(|&(a, s)| (a - wa).abs() <= 1e-11 * wa
                    && (s - ws).abs() <= 1e-11 * wa.max(ws.abs())),
                "{what}: want area {wa} share {ws}, got {got:?}"
            );
        }
    }

    /// A thin coaxial sleeve, b - a: b of radius `2(1 + rel)` over z 2..8,
    /// a of radius 2 over z 0..10. Each lateral face's share about any
    /// point is `±r·A/3` (`A = 2πr·6`, the cosine terms of `g` integrate to
    /// nothing round a whole turn), within 1e-12 of itself measured
    /// exactly; the chart quadrature's error on each is printed beside it
    /// (run with `--nocapture`): it is the measurement the exact share
    /// replaced it for. The sleeve's whole volume comes out positive and
    /// within the caps' polygon error (64 sides: 1.6e-3 of their shares).
    #[test]
    fn a_cylinder_faces_share_is_exact() {
        for rel in [1e-4, 1e-6] {
            for (pose_name, pose) in poses() {
                let mut m = BRepModel::new();
                let r = 2.0;
                let rb = r * (1.0 + rel);
                let b = rod(
                    &mut m,
                    pose,
                    Point3::new(0.0, 0.0, 2.0),
                    Vector3::Z,
                    rb,
                    6.0,
                );
                let a = rod(
                    &mut m,
                    pose,
                    Point3::new(0.0, 0.0, 0.0),
                    Vector3::Z,
                    r,
                    10.0,
                );
                let (faces, sel, c) = kept(&m, b, a, BooleanOp::Difference);
                let ring = PI * (rb * rb - r * r) * 6.0;
                let mut total = 0.0;
                let mut laterals = 0;
                for f in &faces {
                    let (area, share) = face_measure(f, &sel, c);
                    total += share;
                    let AnalyticSurface::Cylinder { radius, .. } = f.surface else {
                        continue;
                    };
                    laterals += 1;
                    let want_area = 2.0 * PI * radius * 6.0;
                    let want_share = if f.reversed { -1.0 } else { 1.0 } * radius * want_area / 3.0;
                    let (q_area, q_share, _) = curved_integrals(f, &sel, c);
                    eprintln!(
                        "sleeve {rel:e} {pose_name} r {radius}: exact share err {:.3e}, quadrature share err {:.3e} (rel {:.3e}), quadrature area err {:.3e}; sleeve {ring:.6e}",
                        share - want_share,
                        q_share - want_share,
                        (q_share - want_share) / want_share.abs(),
                        q_area - want_area
                    );
                    assert!(
                        (area - want_area).abs() <= 1e-12 * want_area,
                        "{rel:e} {pose_name}: area {area} want {want_area}"
                    );
                    assert!(
                        (share - want_share).abs() <= 1e-12 * want_share.abs(),
                        "{rel:e} {pose_name}: share {share} want {want_share}"
                    );
                }
                assert_eq!(laterals, 2, "{rel:e} {pose_name}: lateral faces");
                assert!(
                    (total - ring).abs() <= 1e-2 * ring,
                    "{rel:e} {pose_name}: sleeve {total} want {ring}"
                );
            }
        }
    }

    /// The ball's band of the ring a ball a hair wider than its cylinder
    /// leaves (b − a, ball of radius `R` on the axis of a cylinder of
    /// radius `ρ`): a zone `|z| <= h`, `h = √(R² − ρ²)`, of area `2πR·2h`
    /// and share `R·A/3` about any point on the axis plane of symmetry
    /// (its vector area is zero). The chart quadrature's error on that
    /// share is printed (`--nocapture`) and held within
    /// [`QUADRATURE_RESOLVES`] of the share, the bound the empty-result
    /// guard assumes.
    #[test]
    fn a_thin_ball_band_share_is_within_the_quadrature_bound() {
        for rel in [2.6e-6, 1e-4, 1e-2] {
            for (pose_name, pose) in poses() {
                let mut m = BRepModel::new();
                let rho = 3.058_721_005_716_573;
                let rr = rho * (1.0 + rel);
                let GeometryId::Solid(b) = TopologyBuilder::new(&mut m)
                    .create_sphere_3d(Point3::ORIGIN, rr)
                    .expect("ball")
                else {
                    panic!("not a solid")
                };
                transform_solid(&mut m, b, pose, TransformOptions::default()).expect("pose");
                let a = rod(
                    &mut m,
                    pose,
                    Point3::new(0.0, 0.0, -5.0),
                    Vector3::Z,
                    rho,
                    10.0,
                );
                let (faces, sel, _) = kept(&m, b, a, BooleanOp::Difference);
                let h = (rr * rr - rho * rho).sqrt();
                let want_area = 2.0 * PI * rr * 2.0 * h;
                let want_share = rr * want_area / 3.0;
                let c = pose.transform_point(&Point3::ORIGIN);
                let mut spheres = 0;
                for f in &faces {
                    if !matches!(f.surface, AnalyticSurface::Sphere { .. }) {
                        continue;
                    }
                    spheres += 1;
                    let (area, share, _) = curved_integrals(f, &sel, c);
                    let err = (share - want_share).abs() / want_share;
                    eprintln!(
                        "ball band {rel:e} {pose_name}: share {share:.6e} want {want_share:.6e} (rel err {err:.3e}), area {area:.6e} want {want_area:.6e}"
                    );
                    assert!(
                        err <= QUADRATURE_RESOLVES,
                        "{rel:e} {pose_name}: share error {err} of the share"
                    );
                }
                assert_eq!(spheres, 1, "{rel:e} {pose_name}: ball faces kept");
            }
        }
    }

    /// Equal cylinders of radius 2 crossing square (the Steinmetz pair):
    /// a ∩ b is bounded by four cylinder faces, each cut by ellipse arcs,
    /// and its volume `16r³/3` and area `16r²` are the faces' exact shares
    /// summed, to 1e-10.
    #[test]
    fn ellipse_bounded_cylinder_faces_sum_to_the_steinmetz_solid() {
        for (pose_name, pose) in poses() {
            let mut m = BRepModel::new();
            let r = 2.0;
            let a = rod(
                &mut m,
                pose,
                Point3::new(0.0, 0.0, -5.0),
                Vector3::Z,
                r,
                10.0,
            );
            let b = rod(
                &mut m,
                pose,
                Point3::new(-5.0, 0.0, 0.0),
                Vector3::X,
                r,
                10.0,
            );
            let (faces, sel, c) = kept(&m, a, b, BooleanOp::Intersection);
            let (mut area, mut volume) = (0.0, 0.0);
            for f in &faces {
                assert!(
                    cylinder_measure(f, &sel, c).is_some(),
                    "{pose_name}: a face not measured exactly"
                );
                let (fa, fv) = face_measure(f, &sel, c);
                area += fa;
                volume += fv;
            }
            let (want_v, want_a) = (16.0 * r * r * r / 3.0, 16.0 * r * r);
            assert!(
                (volume - want_v).abs() <= 1e-10 * want_v,
                "{pose_name}: volume {volume} want {want_v}"
            );
            assert!(
                (area - want_a).abs() <= 1e-10 * want_a,
                "{pose_name}: area {area} want {want_a}"
            );
        }
    }
}

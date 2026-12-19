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

use super::arrange::{self, Half};
use super::chart::Chart;
use super::classify::{self, RayFace, RaySurface};
use super::domain::Where;
use super::error::GeneralBooleanError;
use super::piece::{ChartGeo, PieceCurve, PieceShape};
use super::planar::{KeptFace, Selected};
use super::surface::AnalyticSurface;
use super::tol;
use crate::math::{Point3, Vector2, Vector3};
use crate::primitives::face::FaceId;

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
}

/// An edge copy of the result: its two vertex copies and its curve, run
/// from the first to the second.
#[derive(Clone, Debug, PartialEq)]
pub struct SewnEdge {
    pub a: usize,
    pub b: usize,
    pub curve: PieceCurve,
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
        let mut round: Vec<(f64, usize, bool)> = Vec::with_capacity(us.len());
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
fn same_plane(faces: &[KeptFace], points: &[Point3], f: usize, g: usize) -> bool {
    let (x, y) = (&faces[f], &faces[g]);
    x.normal.dot(&y.normal) > 0.0
        && y.loops
            .iter()
            .flatten()
            .all(|h| x.normal.dot(&(points[h.from] - x.origin)).abs() <= tol::LINEAR)
}

/// Whether faces `f` and `g` lie on one surface facing one way: two planes
/// as [`same_plane`] reads them, or two regions of one curved operand face
/// kept the same way round.
fn same_surface(faces: &[KeptFace], points: &[Point3], f: usize, g: usize) -> bool {
    let (x, y) = (&faces[f], &faces[g]);
    match (x.is_plane(), y.is_plane()) {
        (true, true) => same_plane(faces, points, f, g) && same_plane(faces, points, g, f),
        (false, false) => x.from == y.from && x.flipped == y.flipped,
        _ => false,
    }
}

/// Faces on one surface merged: faces on one surface, facing one way, that
/// share a piece only they use, become one face whose loops are traced
/// again from what is left when each such piece's two uses cancel. A face
/// that runs along a piece both ways is traced again alone.
fn merge_same_surface(faces: Vec<KeptFace>, sel: &Selected) -> Result<Vec<KeptFace>> {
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
        } else if same_surface(&faces, &sel.points, f, g) {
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
        for (ri, loops) in regions.into_iter().enumerate() {
            out.push(KeptFace {
                loops,
                unbounded: open == Some(ri),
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
/// outside (a curved piece drawn by its samples).
fn face_area(f: &KeptFace, sel: &Selected) -> f64 {
    let g = geo(f, sel);
    f.loops
        .iter()
        .map(|l| arrange::polygon_area(&arrange::loop_polygon(&g, l)))
        .sum()
}

/// Gauss–Legendre nodes and weights on `[-1, 1]`, five points.
const GAUSS: [(f64, f64); 5] = [
    (0.0, 0.568_888_888_888_888_9),
    (-0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
    (0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
    (-0.906_179_845_938_664, 0.236_926_885_056_189_1),
    (0.906_179_845_938_664, 0.236_926_885_056_189_1),
];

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
    if f.is_plane() {
        let area = face_area(f, sel);
        return (area, f.normal.dot(&(f.origin - c)) * area / 3.0);
    }
    if let Some(m) = cylinder_measure(f, sel, c) {
        return m;
    }
    let (area, volume, _) = curved_integrals(f, sel, c);
    (area, volume)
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

/// Equal parts of an ellipse piece's parameter range, each integrated by
/// [`GAUSS`], for [`cylinder_measure`].
const ELLIPSE_PARTS: usize = 32;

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
    // `∮ −z dθ` and `∮ −z g(θ) dθ` round the loops.
    let (mut i_area, mut i_volume) = (0.0, 0.0);
    for h in f.loops.iter().flatten() {
        let (first, last) = sel.pieces[h.piece];
        let along = if h.fwd { 1.0 } else { -1.0 };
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
                    return None;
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
                let step = (t1 - t0) / ELLIPSE_PARTS as f64;
                for k in 0..ELLIPSE_PARTS {
                    let mid = t0 + step * (k as f64 + 0.5);
                    for (node, w) in GAUSS {
                        let t = mid + 0.5 * step * node;
                        let (st, ct) = t.sin_cos();
                        let p = *centre + *major_axis * (major * ct) + *minor_axis * (minor * st);
                        let d = *major_axis * (-major * st) + *minor_axis * (minor * ct);
                        let (x, y, z) = local(p);
                        let (dx, dy) = (d.dot(&frame.x), d.dot(&frame.y));
                        let rho2 = x * x + y * y;
                        if !(rho2 > 0.0) {
                            return None;
                        }
                        let dtheta = (x * dy - y * dx) / rho2;
                        let weight = along * w * 0.5 * step * dtheta;
                        i_area -= weight * z;
                        i_volume -= weight * z * g(y.atan2(x));
                    }
                }
            }
            PieceCurve::Swept { .. } => return None,
        }
    }
    let (area, volume) = (s * r * i_area, r * i_volume / 3.0);
    (area.is_finite() && volume.is_finite()).then_some((area, volume))
}

/// [`integrate_region`] over a curved face's region (a sphere's unbounded
/// region as the whole sphere less its holes).
fn curved_integrals(f: &KeptFace, sel: &Selected, c: Point3) -> (f64, f64, Vector3) {
    let g = geo(f, sel);
    let polys: Vec<Vec<Vector2>> = f
        .loops
        .iter()
        .map(|l| arrange::loop_polygon(&g, l))
        .collect();
    if !f.unbounded {
        return integrate_region(f, &polys, c);
    }
    let AnalyticSurface::Sphere { frame, radius } = f.surface else {
        return integrate_region(f, &polys, c);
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
/// from every boundary point (its `MIN_POLE_CLEARANCE` is 0.05).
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
        if arrange::inside_polygon(&arrange::loop_polygon(&g, l), q) {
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
    let pad = Vector3::new(tol::LINEAR, tol::LINEAR, tol::LINEAR);
    (lo - pad, hi + pad)
}

/// A kept face as a ray meets it.
fn ray_surface(f: &KeptFace) -> RaySurface {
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
        _ => RaySurface::Plane {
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
        sel.shapes
            .push(PieceShape::line(sel.points[h1.from], sel.points[h2.to]));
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

/// The kept faces joined into bodies and voids, each with its own copies of
/// its vertices and edges.
pub(crate) fn sew(mut sel: Selected) -> Result<Sewn> {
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
                                && cylinder_measure(&faces[f], &sel, centres[sheet_of[f]]).is_none()
                        })
                        .map(|&f| QUADRATURE_RESOLVES * measures[f].1.abs())
                        .sum();
                    v.abs() <= resolves
                });
            return Err(if unresolved {
                GeneralBooleanError::UnsupportedContact(
                    "a result whose volume is below what its curved faces' measure resolves",
                )
            } else {
                GeneralBooleanError::EmptyResult
            });
        }
        // A void lies in the smallest body round it.
        let mut voids: Vec<usize> = Vec::new();
        for k in (0..sheets.len()).filter(|&k| volumes[k] <= 0.0) {
            let f0 = &faces[sheets[k][0]];
            let probe = if f0.is_plane() {
                let g = geo(f0, &sel);
                let polys: Vec<Vec<Vector2>> = f0
                    .loops
                    .iter()
                    .map(|l| arrange::loop_polygon(&g, l))
                    .collect();
                let (q, _) = arrange::interior_point(&polys).ok_or_else(|| {
                    GeneralBooleanError::Sew("a void's face has no interior point".into())
                })?;
                f0.origin + f0.e1 * q.x + f0.e2 * q.y
            } else {
                f0.inside
            };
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
    let edges: Vec<SewnEdge> = edge_piece
        .iter()
        .enumerate()
        .map(|(c, &piece)| {
            let (a, b) = sel.pieces[piece];
            SewnEdge {
                a: vertex_at.get(&(a, c)).copied().unwrap_or(usize::MAX),
                b: vertex_at.get(&(b, c)).copied().unwrap_or(usize::MAX),
                curve: sel.shapes[piece].curve.clone(),
            }
        })
        .collect();
    let sewn_faces: Vec<SewnFace> = faces
        .iter()
        .enumerate()
        .map(|(fi, f)| SewnFace {
            surface: if f.is_plane() {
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
            inside: (!f.is_plane()).then(|| sphere_hint(f, sel)),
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

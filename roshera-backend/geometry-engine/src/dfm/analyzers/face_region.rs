//! A plane or cylinder face laid out flat: its trimmed boundary as straight
//! pieces in the carrier's own millimetre coordinates.
//!
//! * a PLANE is laid out in any in-plane frame;
//! * a CYLINDER is unrolled: `u = radius x angle`, `v` = height along the
//!   axis. Unrolling keeps lengths, and `u` repeats every full turn.
//!
//! Two questions are answered from the same layout, whatever curve an edge
//! runs along (line, arc, spline, ellipse):
//!
//! * how far round its axis a cylinder wall goes ([`angular_extent`]), which
//!   decides hole or corner;
//! * whether a point of the carrier is on the face, and how far it is from
//!   the face's edge ([`FaceRegion::contains`],
//!   [`FaceRegion::edge_near`]), which decides whether two faces really
//!   stand opposite each other ([`super::webs`]).
//!
//! ## How close the layout is
//!
//! Lines are exact. Arcs are cut every 2 degrees, which leaves the boundary
//! at most `radius x 1.6e-4` inside the true arc. Any other curve is halved
//! until halving again moves it by less than [`SAG_TOL`] (or, for a rough
//! curve, [`ROUGH_SAG`]), or refused.
//! [`FaceRegion::fuzz`] carries the largest gap left, and callers treat a
//! point closer to the edge than that as undecided.

use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Arc, Circle, CurveStore, Line};
use crate::primitives::edge::{Edge, EdgeStore};
use crate::primitives::face::Face;
use crate::primitives::r#loop::LoopStore;
use crate::primitives::surface::{Cylinder, Plane, SurfaceStore};
use std::f64::consts::TAU;

/// Longest piece of an arc, radians.
const ARC_STEP: f64 = TAU / 180.0;
/// Largest gap between a boundary curve and its straight pieces, mm.
const SAG_TOL: f64 = 1e-3;
/// Pieces an intersection curve is cut into at first and at most.
const FIRST_PIECES: usize = 16;
const MOST_PIECES: usize = 1024;
/// How far a STEP file's edges may stand off the surface they trim, mm.
/// Measured on real parts: up to 0.04.
const EDGE_STANDOFF: f64 = 0.05;
/// What is still accepted from a rough curve, which halving never brings
/// below [`SAG_TOL`] in good time: no more than the edge itself may be off.
/// Intersection curves in real STEP files wander by up to 0.02 between
/// their points. The region carries the gap in its `fuzz`.
const ROUGH_SAG: f64 = EDGE_STANDOFF;

/// The surface a region lies on, with the face's OUTWARD side.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Carrier {
    Plane {
        origin: Point3,
        /// Outward unit normal of the face.
        normal: Vector3,
        e1: Vector3,
        e2: Vector3,
    },
    Cylinder {
        origin: Point3,
        axis: Vector3,
        radius: f64,
        /// `+1`: material inside (a shaft). `-1`: material outside (a bore).
        sign: f64,
        e1: Vector3,
        e2: Vector3,
    },
}

impl Carrier {
    /// The carrier of `face`, or `None` for any other surface.
    pub(crate) fn of(face: &Face, surfaces: &SurfaceStore) -> Option<Self> {
        let any = surfaces.get(face.surface_id)?.as_any();
        let sign = face.orientation.sign();
        if let Some(p) = any.downcast_ref::<Plane>() {
            let normal = p.normal * sign;
            let e1 = normal.perpendicular();
            return Some(Self::Plane {
                origin: p.origin,
                normal,
                e1,
                e2: normal.cross(&e1),
            });
        }
        let c = any.downcast_ref::<Cylinder>()?;
        let e1 = c.axis.perpendicular();
        (c.radius > 0.0).then(|| Self::Cylinder {
            origin: c.origin,
            axis: c.axis,
            radius: c.radius,
            sign,
            e1,
            e2: c.axis.cross(&e1),
        })
    }

    /// Length after which `u` repeats.
    fn period(&self) -> Option<f64> {
        match self {
            Self::Plane { .. } => None,
            Self::Cylinder { radius, .. } => Some(TAU * radius),
        }
    }

    /// Layout position of (the foot of) `p`.
    pub(crate) fn uv(&self, p: Point3) -> [f64; 2] {
        match self {
            Self::Plane { origin, e1, e2, .. } => {
                let d = p - *origin;
                [d.dot(e1), d.dot(e2)]
            }
            Self::Cylinder {
                origin,
                axis,
                radius,
                e1,
                e2,
                ..
            } => {
                let d = p - *origin;
                [radius * d.dot(e2).atan2(d.dot(e1)), d.dot(axis)]
            }
        }
    }

    /// Point and outward unit normal at a layout position.
    pub(crate) fn at(&self, uv: [f64; 2]) -> (Point3, Vector3) {
        match self {
            Self::Plane {
                origin,
                normal,
                e1,
                e2,
            } => (*origin + *e1 * uv[0] + *e2 * uv[1], *normal),
            Self::Cylinder {
                origin,
                axis,
                radius,
                sign,
                e1,
                e2,
            } => {
                let (s, c) = (uv[0] / radius).sin_cos();
                let radial = *e1 * c + *e2 * s;
                (*origin + *axis * uv[1] + radial * *radius, radial * *sign)
            }
        }
    }
}

/// A face laid out flat (see the module docs).
#[derive(Debug, Clone)]
pub(crate) struct FaceRegion {
    pub(crate) carrier: Carrier,
    /// Straight boundary pieces. On a cylinder each is unwrapped by itself.
    pieces: Vec<[[f64; 2]; 2]>,
    /// Largest gap between the pieces and the true boundary, mm.
    pub(crate) fuzz: f64,
    /// Box round every piece: `[u0, u1, v0, v1]`; a cylinder's `u` spans a
    /// whole turn when its pieces do not fit in less.
    pub(crate) bounds: [f64; 4],
    /// For each of equal strips of `u`, the pieces that reach into it.
    strips: Vec<Vec<u32>>,
}

fn edge_points(edge: &Edge, curves: &CurveStore, n: usize) -> Result<Vec<Point3>, String> {
    (0..=n)
        .map(|k| {
            edge.evaluate(k as f64 / n as f64, curves)
                .map_err(|e| format!("a boundary edge could not be evaluated ({e})"))
        })
        .collect()
}

/// Steps aside, mm, to a line that misses a gap in the boundary: up to as far
/// as a STEP edge may stand off its face.
const BESIDE: [f64; 5] = [0.0, 1e-6, 1e-4, 1e-2, EDGE_STANDOFF];

impl FaceRegion {
    /// Lay `face` out. `Err` says in plain words why it cannot be done.
    pub(crate) fn of(
        face: &Face,
        loops: &LoopStore,
        edges: &EdgeStore,
        curves: &CurveStore,
        surfaces: &SurfaceStore,
    ) -> Result<Self, String> {
        let carrier = Carrier::of(face, surfaces).ok_or("not a plane or a cylinder")?;
        let mut pieces = Vec::new();
        let mut fuzz = 1e-9f64;
        for loop_id in face.all_loops() {
            let lp = loops.get(loop_id).ok_or("a boundary loop is missing")?;
            for &e in &lp.edges {
                let edge = edges.get(e).ok_or("a boundary edge is missing")?;
                let sag = lay_out_edge(&carrier, edge, curves, &mut pieces)
                    .map_err(|why| format!("edge {e}: {why}"))?;
                fuzz = fuzz.max(sag);
            }
        }
        if pieces.is_empty() {
            return Err("the face has no boundary".to_string());
        }
        Ok(Self::from_pieces(carrier, pieces, fuzz))
    }

    fn from_pieces(carrier: Carrier, pieces: Vec<[[f64; 2]; 2]>, fuzz: f64) -> Self {
        let mut b = [
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ];
        for p in pieces.iter().flatten() {
            b = [
                b[0].min(p[0]),
                b[1].max(p[0]),
                b[2].min(p[1]),
                b[3].max(p[1]),
            ];
        }
        let mut region = Self {
            carrier,
            pieces,
            fuzz,
            bounds: b,
            strips: Vec::new(),
        };
        if let Carrier::Cylinder { radius, .. } = carrier {
            let covered = region.covered_angles(1e-9);
            // One stretch: the face sits inside it. More, or a whole turn:
            // take the turn.
            let [u0, u1] = match covered.as_slice() {
                [one] if one[1] - one[0] < TAU => *one,
                _ => [0.0, TAU],
            };
            region.bounds[0] = u0 * radius;
            region.bounds[1] = u1 * radius;
        }
        let mut strips = vec![Vec::new(); region.pieces.len().clamp(8, 512)];
        for (k, p) in region.pieces.iter().enumerate() {
            // One strip more on each side, so rounding never loses a piece.
            let first = region.strip_of(p[0][0].min(p[1][0]), strips.len()) - 1;
            let last = region.strip_of(p[0][0].max(p[1][0]), strips.len()) + 1;
            let n = strips.len() as i64;
            for s in first..=last {
                let s = if carrier.period().is_some() {
                    if s >= first + n {
                        break; // once round: every strip has it
                    }
                    s.rem_euclid(n)
                } else if (0..n).contains(&s) {
                    s
                } else {
                    continue;
                };
                strips[s as usize].push(k as u32);
            }
        }
        region.strips = strips;
        region
    }

    /// Which of `n` equal strips `u` falls in; below 0 or beyond `n` when it
    /// is outside a plane's box, or on another lap of a cylinder.
    fn strip_of(&self, u: f64, n: usize) -> i64 {
        let (from, width) = match self.carrier.period() {
            Some(turn) => (0.0, turn),
            None => (self.bounds[0], self.bounds[1] - self.bounds[0]),
        };
        ((u - from) / width.max(1e-9) * n as f64).floor() as i64
    }

    /// The pieces a line along `v` at `u` can cross.
    fn pieces_at(&self, u: f64) -> &[u32] {
        let n = self.strips.len();
        let mut s = self.strip_of(u, n);
        if self.carrier.period().is_some() {
            s = s.rem_euclid(n as i64);
        } else if s == n as i64 {
            s -= 1; // the box's own far side
        }
        usize::try_from(s)
            .ok()
            .and_then(|s| self.strips.get(s))
            .map_or(&[], Vec::as_slice)
    }

    /// A face with straight sides through `corners`, for tests of the search.
    #[cfg(test)]
    pub(crate) fn polygon(carrier: Carrier, corners: &[Point3]) -> Self {
        let sides: Vec<[Point3; 2]> = (0..corners.len())
            .map(|k| [corners[k], corners[(k + 1) % corners.len()]])
            .collect();
        Self::from_sides(carrier, &sides)
    }

    /// The same from its sides, each running either way, as a B-Rep's do.
    #[cfg(test)]
    pub(crate) fn from_sides(carrier: Carrier, sides: &[[Point3; 2]]) -> Self {
        let sides = sides.iter().map(|s| s.map(|p| carrier.uv(p))).collect();
        Self::from_pieces(carrier, sides, 1e-9)
    }

    /// Angles (radians) the boundary covers, as disjoint ascending
    /// stretches; stretches closer than `join` are one. Every generator line
    /// that meets the face crosses its boundary, so this is exactly the set
    /// of angles the face covers. A whole turn is one stretch of `TAU`.
    fn covered_angles(&self, join: f64) -> Vec<[f64; 2]> {
        let Carrier::Cylinder { radius, .. } = self.carrier else {
            return Vec::new();
        };
        union_on_circle(
            self.pieces.iter().map(|p| {
                let (a, b) = (p[0][0] / radius, p[1][0] / radius);
                [a.min(b), a.max(b)]
            }),
            join,
        )
    }

    /// Places where the straight line `from + t x dir` crosses the boundary,
    /// ascending in `t`. `dir` must be a unit vector; on a cylinder it must
    /// run along the axis (`[0, 1]`).
    fn crossings(&self, from: [f64; 2], dir: [f64; 2]) -> Vec<f64> {
        let side = |p: [f64; 2]| dir[0] * (p[1] - from[1]) - dir[1] * (p[0] - from[0]);
        let along = |p: [f64; 2]| dir[0] * (p[0] - from[0]) + dir[1] * (p[1] - from[1]);
        let mut out = Vec::new();
        let mut cross = |piece: &[[f64; 2]; 2]| {
            let shift = match self.carrier.period() {
                None => 0.0,
                // Bring the piece's middle within half a turn of the line.
                Some(turn) => {
                    let mid = 0.5 * (piece[0][0] + piece[1][0]);
                    ((from[0] - mid) / turn).round() * turn
                }
            };
            let a = [piece[0][0] + shift, piece[0][1]];
            let b = [piece[1][0] + shift, piece[1][1]];
            let (sa, sb) = (side(a), side(b));
            if (sa < 0.0) != (sb < 0.0) {
                let w = sa / (sa - sb);
                out.push(along(a) + w * (along(b) - along(a)));
            }
        };
        if dir[0] == 0.0 {
            for &k in self.pieces_at(from[0]) {
                cross(&self.pieces[k as usize]);
            }
        } else {
            self.pieces.iter().for_each(cross);
        }
        out.sort_by(f64::total_cmp);
        out
    }

    /// Stretches of the line `from + t x dir` lying on the face. `None` when
    /// the line runs into a gap of the boundary (an odd number of
    /// crossings): the caller tries a line beside it.
    pub(crate) fn stretches(&self, from: [f64; 2], dir: [f64; 2]) -> Option<Vec<[f64; 2]>> {
        let c = self.crossings(from, dir);
        (c.len() % 2 == 0).then(|| c.chunks_exact(2).map(|w| [w[0], w[1]]).collect())
    }

    /// Is this layout position on the face? Where the line through it slips
    /// into a gap between two edges (a STEP file's edges need not quite
    /// meet), counting would call everything beyond the gap "inside", so the
    /// nearest lines beside it that read cleanly answer: on the face when
    /// either says so.
    pub(crate) fn contains(&self, uv: [f64; 2]) -> bool {
        if !(self.bounds[2]..=self.bounds[3]).contains(&uv[1]) {
            return false;
        }
        let on = |du: f64| {
            self.stretches([uv[0] + du, uv[1]], [0.0, 1.0])
                .map(|on| on.iter().any(|s| s[0] <= 0.0 && 0.0 < s[1]))
        };
        BESIDE
            .iter()
            .find_map(|&du| match (on(du), on(-du)) {
                (None, None) => None,
                (left, right) => Some(left == Some(true) || right == Some(true)),
            })
            .unwrap_or(false)
    }

    /// The straight boundary pieces, in the layout.
    pub(crate) fn sides(&self) -> &[[[f64; 2]; 2]] {
        &self.pieces
    }

    /// Every boundary piece, for [`FaceRegion::edge_near`].
    pub(crate) fn all_pieces(&self) -> Vec<u32> {
        (0..self.pieces.len() as u32).collect()
    }

    /// Distance from a layout position to the nearest of the boundary pieces
    /// `among`, and those of them within `reach`. A caller that halves a
    /// patch of the face again and again passes each half the list it got
    /// for the whole, which stays right because a half reaches no further.
    pub(crate) fn edge_near(&self, among: &[u32], uv: [f64; 2], reach: f64) -> (f64, Vec<u32>) {
        let turn = self.carrier.period();
        let mut best = f64::INFINITY;
        let mut near = Vec::new();
        for &k in among {
            let piece = &self.pieces[k as usize];
            let shift = turn.map_or(0.0, |t| {
                ((uv[0] - 0.5 * (piece[0][0] + piece[1][0])) / t).round() * t
            });
            let a = [piece[0][0] + shift - uv[0], piece[0][1] - uv[1]];
            let d = [piece[1][0] - piece[0][0], piece[1][1] - piece[0][1]];
            let l2 = d[0] * d[0] + d[1] * d[1];
            let w = if l2 > 0.0 {
                (-(a[0] * d[0] + a[1] * d[1]) / l2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let off = (a[0] + w * d[0]).hypot(a[1] + w * d[1]);
            best = best.min(off);
            if off <= reach {
                near.push(k);
            }
        }
        (best, near)
    }

    /// Corner points of the boundary pieces, on the carrier.
    pub(crate) fn boundary_points(&self) -> impl Iterator<Item = Point3> + '_ {
        self.pieces
            .iter()
            .flatten()
            .map(|&uv| self.carrier.at(uv).0)
    }

    /// Box round the whole face in space, `(min, max)`.
    pub(crate) fn space_box(&self) -> ([f64; 3], [f64; 3]) {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        let mut take = |p: Point3, pad: f64| {
            for (k, c) in [p.x, p.y, p.z].into_iter().enumerate() {
                lo[k] = lo[k].min(c - pad);
                hi[k] = hi[k].max(c + pad);
            }
        };
        match self.carrier {
            Carrier::Plane { .. } => {
                for p in self.boundary_points() {
                    take(p, self.fuzz);
                }
            }
            Carrier::Cylinder { radius, .. } => {
                // The wall bulges past its rims' corners: walk both ends of
                // it every 5 degrees and pad by what the steps leave out.
                const STEPS: usize = 72;
                let [u0, u1, v0, v1] = self.bounds;
                let pad = self.fuzz + radius * (1.0 - (TAU / STEPS as f64 / 2.0).cos());
                for k in 0..=STEPS {
                    let u = u0 + (u1 - u0) * k as f64 / STEPS as f64;
                    take(self.carrier.at([u, v0]).0, pad);
                    take(self.carrier.at([u, v1]).0, pad);
                }
            }
        }
        (lo, hi)
    }
}

/// Lay one edge out as straight pieces; returns the gap they leave.
fn lay_out_edge(
    carrier: &Carrier,
    edge: &Edge,
    curves: &CurveStore,
    out: &mut Vec<[[f64; 2]; 2]>,
) -> Result<f64, String> {
    let curve = curves.get(edge.curve_id).ok_or("its curve is missing")?;
    let any = curve.as_any();
    let dt = (edge.param_range.end - edge.param_range.start).abs();
    let arc = if let Some(a) = any.downcast_ref::<Arc>() {
        Some((a.radius, a.sweep_angle.abs() * dt))
    } else {
        any.downcast_ref::<Circle>().map(|c| (c.radius(), TAU * dt))
    };
    if any.is::<Line>() || arc.is_some() {
        let (n, sag) = match arc {
            None => (1, 0.0),
            Some((r, sweep)) => {
                let n = (sweep / ARC_STEP).ceil().max(1.0);
                (n as usize, r * (1.0 - (sweep / n / 2.0).cos()))
            }
        };
        let points = edge_points(edge, curves, n)?;
        near_carrier(carrier, &points)?;
        out.extend(pieces_of(carrier, &points)?);
        return Ok(sag);
    }
    let mut n = FIRST_PIECES;
    let mut points = edge_points(edge, curves, n)?;
    loop {
        let finer = edge_points(edge, curves, 2 * n)?;
        // The new points sit between the old ones: how far off the straight
        // piece do they fall? Halving a smooth curve's piece quarters it.
        let sag = points
            .windows(2)
            .zip(finer.iter().skip(1).step_by(2))
            .map(|(w, m)| (*m - (w[0] + (w[1] - w[0]) * 0.5)).magnitude())
            .fold(0.0f64, f64::max);
        n *= 2;
        points = finer;
        // A corner of a rough curve may stand further off than the point
        // tried: count its gap double.
        let gap = if sag <= SAG_TOL {
            Some(sag)
        } else if n >= MOST_PIECES && sag <= ROUGH_SAG {
            Some(2.0 * sag)
        } else {
            None
        };
        if let Some(gap) = gap {
            let slack = gap.max(SAG_TOL);
            near_carrier(carrier, &points)?; // before any point is left out
            out.extend(pieces_of(carrier, &thinned(&points, slack))?);
            return Ok(gap + slack);
        }
        if n >= MOST_PIECES {
            return Err(format!(
                "its curve is still {sag:.4} mm off its straight pieces after {n} of them"
            ));
        }
    }
}

/// The chain with every point left out that the straight line between its kept
/// neighbours passes within `slack` of (Douglas and Peucker's rule).
fn thinned(points: &[Point3], slack: f64) -> Vec<Point3> {
    let last = points.len().saturating_sub(1);
    let mut keep = vec![false; points.len()];
    let mut todo = vec![(0, last)];
    while let Some((i, j)) = todo.pop() {
        keep[i] = true;
        keep[j] = true;
        let chord = points[j] - points[i];
        let l2 = chord.dot(&chord);
        let far = (i + 1..j)
            .map(|k| {
                let d = points[k] - points[i];
                let w = if l2 > 0.0 {
                    (d.dot(&chord) / l2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                (k, (d - chord * w).magnitude())
            })
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((k, off)) = far {
            if off > slack {
                todo.push((i, k));
                todo.push((k, j));
            }
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(p, k)| k.then_some(*p))
        .collect()
}

/// Refuse an edge that strays from the cylinder it bounds.
fn near_carrier(carrier: &Carrier, points: &[Point3]) -> Result<(), String> {
    if let Carrier::Cylinder {
        origin,
        axis,
        radius,
        ..
    } = carrier
    {
        for p in points {
            let d = *p - *origin;
            let off = (d - *axis * d.dot(axis)).magnitude();
            if (off - radius).abs() > EDGE_STANDOFF.max(0.02 * radius) || off < 0.5 * radius {
                return Err(format!(
                    "it stands {:.4} mm off the cylinder it bounds",
                    (off - radius).abs()
                ));
            }
        }
    }
    Ok(())
}

/// Unroll a chain of points into pieces, each shorter than half a turn.
fn pieces_of(carrier: &Carrier, points: &[Point3]) -> Result<Vec<[[f64; 2]; 2]>, String> {
    let turn = carrier.period();
    points
        .windows(2)
        .map(|w| {
            let (a, mut b) = (carrier.uv(w[0]), carrier.uv(w[1]));
            if let Some(t) = turn {
                b[0] -= ((b[0] - a[0]) / t).round() * t;
                if (b[0] - a[0]).abs() > 0.4 * t {
                    return Err("one piece of it goes nearly half round the axis".to_string());
                }
            }
            Ok([a, b])
        })
        .collect()
}

/// Union of angle stretches on the circle, disjoint and ascending; gaps up
/// to `join` are closed. A whole turn comes back as `[[0, TAU]]`.
fn union_on_circle(parts: impl Iterator<Item = [f64; 2]>, join: f64) -> Vec<[f64; 2]> {
    let mut v: Vec<[f64; 2]> = Vec::new();
    for [a, b] in parts {
        if b - a >= TAU - join {
            return vec![[0.0, TAU]];
        }
        let s = a.rem_euclid(TAU);
        v.push([s, s + (b - a)]);
    }
    v.sort_by(|x, y| x[0].total_cmp(&y[0]));
    let mut out: Vec<[f64; 2]> = Vec::new();
    for p in v {
        match out.last_mut() {
            Some(last) if p[0] <= last[1] + join => last[1] = last[1].max(p[1]),
            _ => out.push(p),
        }
    }
    // The last stretches may run past the full turn into the first ones.
    while out.len() > 1 {
        let (first, last) = (out[0], out[out.len() - 1]);
        if last[1] + join < first[0] + TAU {
            break;
        }
        let end = last[1].max(first[1] + TAU);
        out.remove(0);
        if let Some(l) = out.last_mut() {
            l[1] = end;
        }
    }
    if let [one] = out.as_slice() {
        if one[1] - one[0] >= TAU - join {
            return vec![[0.0, TAU]];
        }
    }
    out
}

/// How far round its axis a cylinder wall goes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AngularExtent {
    /// The wall closes on itself round the axis.
    Full,
    /// It covers this much, radians, and does not close.
    Partial(f64),
    /// It could not be read; the text says why.
    Unknown(String),
}

/// Generator lines tried when looking for a closed ring.
const COLUMNS: usize = 360;

/// How far round the axis the faces of ONE cylinder wall go together.
///
/// The angles covered are the union of the boundary pieces' angles, exact up
/// to the layout. Covering every angle is not yet a hole: two half shells
/// one above the other cover them all. The wall is a full turn only when it
/// CLOSES, i.e. one can walk round it on the material without stepping off:
/// neighbouring generator lines must meet the wall in stretches that
/// overlap, all the way round. A cross hole or a keyway end does not break
/// that; a slot along the whole wall does.
pub(crate) fn angular_extent(regions: &[Result<FaceRegion, String>]) -> AngularExtent {
    let mut faces = Vec::with_capacity(regions.len());
    for r in regions {
        match r {
            Ok(r) => faces.push(r),
            Err(why) => return AngularExtent::Unknown(why.clone()),
        }
    }
    let Some(Carrier::Cylinder {
        origin,
        axis,
        radius,
        e1,
        ..
    }) = faces.first().map(|r| r.carrier)
    else {
        return AngularExtent::Unknown("not a cylinder".to_string());
    };
    // Each face measures angles from its own reference direction, and maybe
    // along the opposite axis: bring them all into the first one's.
    let e2 = axis.cross(&e1);
    let frames: Vec<(f64, f64, f64)> = faces
        .iter()
        .map(|r| match r.carrier {
            Carrier::Cylinder {
                origin: o,
                axis: k,
                e1: x,
                ..
            } => (
                x.dot(&e2).atan2(x.dot(&e1)),
                if k.dot(&axis) < 0.0 { -1.0 } else { 1.0 },
                (o - origin).dot(&axis),
            ),
            Carrier::Plane { .. } => (0.0, 1.0, 0.0),
        })
        .collect();
    // A slit narrower than an edge's own stand-off is not a slit.
    let join = (EDGE_STANDOFF / radius).min(0.1);
    let covered = union_on_circle(
        faces.iter().zip(&frames).flat_map(|(r, (turn, flip, _))| {
            r.pieces.iter().map(move |p| {
                let a = turn + flip * p[0][0] / radius;
                let b = turn + flip * p[1][0] / radius;
                [a.min(b), a.max(b)]
            })
        }),
        join,
    );
    let total: f64 = covered.iter().map(|c| c[1] - c[0]).sum();
    if total < TAU - 1e-9 {
        return AngularExtent::Partial(total);
    }

    // Every angle is covered: does the wall close?
    let gap = EDGE_STANDOFF;
    let mut columns: Vec<Vec<[f64; 2]>> = Vec::with_capacity(COLUMNS);
    for c in 0..COLUMNS {
        // Off the round numbers, where seams like to sit.
        let mut found = None;
        for nudge in [0.37, 0.61, 0.13, 0.87] {
            let angle = TAU * (c as f64 + nudge) / COLUMNS as f64;
            let mut all: Vec<[f64; 2]> = Vec::new();
            let ok = faces.iter().zip(&frames).all(|(r, (turn, flip, off))| {
                let u = radius * flip * (angle - turn);
                r.stretches([u, 0.0], [0.0, 1.0]).is_some_and(|s| {
                    all.extend(s.iter().map(|w| {
                        let (a, b) = (off + flip * w[0], off + flip * w[1]);
                        [a.min(b), a.max(b)]
                    }));
                    true
                })
            });
            if ok {
                found = Some(all);
                break;
            }
        }
        let Some(mut all) = found else {
            return AngularExtent::Unknown("its boundary does not close".to_string());
        };
        all.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut merged: Vec<[f64; 2]> = Vec::new();
        for s in all {
            match merged.last_mut() {
                Some(l) if s[0] <= l[1] + gap => l[1] = l[1].max(s[1]),
                _ => merged.push(s),
            }
        }
        columns.push(merged);
    }
    if closes(&columns, gap) {
        AngularExtent::Full
    } else {
        // Largest single face: what one piece of the wall covers.
        let widest = faces
            .iter()
            .flat_map(|r| r.covered_angles(join))
            .map(|c| c[1] - c[0])
            .fold(0.0f64, f64::max);
        AngularExtent::Partial(widest.min(TAU - join))
    }
}

/// Can one walk round the columns, from overlapping stretch to overlapping
/// stretch, and come back to the start one turn on?
fn closes(columns: &[Vec<[f64; 2]>], gap: f64) -> bool {
    let n = columns.len();
    let mut lap: Vec<Vec<Option<i64>>> = columns.iter().map(|c| vec![None; c.len()]).collect();
    for c0 in 0..n {
        for s0 in 0..columns[c0].len() {
            if lap[c0][s0].is_some() {
                continue;
            }
            lap[c0][s0] = Some(0);
            let mut todo = vec![(c0, s0, 0i64)];
            while let Some((c, s, l)) = todo.pop() {
                let here = columns[c][s];
                let next = if c + 1 == n { (0, l + 1) } else { (c + 1, l) };
                let back = if c == 0 { (n - 1, l - 1) } else { (c - 1, l) };
                for (d, m) in [next, back] {
                    for (t, there) in columns[d].iter().enumerate() {
                        if here[0] > there[1] + gap || there[0] > here[1] + gap {
                            continue;
                        }
                        match lap[d][t] {
                            None => {
                                lap[d][t] = Some(m);
                                todo.push((d, t, m));
                            }
                            Some(seen) if seen != m => return true,
                            Some(_) => {}
                        }
                    }
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles_join_across_the_start_of_the_turn() {
        let u = union_on_circle([[6.0, 6.5], [0.1, 1.0]].into_iter(), 1e-9);
        assert_eq!(u.len(), 1, "{u:?}");
        assert!((u[0][1] - u[0][0] - (TAU + 1.0 - 6.0)).abs() < 1e-12);
        let half = std::f64::consts::PI;
        let u = union_on_circle([[0.0, half], [half, TAU]].into_iter(), 1e-9);
        assert_eq!(u, vec![[0.0, TAU]]);
    }

    /// The same half shells through the whole routine, laid out as faces of
    /// one bore.
    #[test]
    fn f1_a_wall_that_does_not_close_is_not_a_full_turn() {
        let carrier = Carrier::Cylinder {
            origin: Point3::new(0.0, 0.0, 0.0),
            axis: Vector3::new(0.0, 0.0, 1.0),
            radius: 5.0,
            sign: -1.0,
            e1: Vector3::new(1.0, 0.0, 0.0),
            e2: Vector3::new(0.0, 1.0, 0.0),
        };
        let shell = |half: usize, v: f64| {
            // Half a turn in ten steps, 5 high.
            let u = |k: usize| 5.0 * std::f64::consts::PI * (half as f64 + k as f64 / 10.0);
            let mut sides = vec![[[u(0), v], [u(0), v + 5.0]], [[u(10), v], [u(10), v + 5.0]]];
            for k in 0..10 {
                for at in [v, v + 5.0] {
                    sides.push([[u(k), at], [u(k + 1), at]]);
                }
            }
            Ok(FaceRegion::from_pieces(carrier, sides, 1e-9))
        };
        assert_eq!(
            angular_extent(&[shell(0, 0.0), shell(1, 0.0)]),
            AngularExtent::Full
        );
        assert!(matches!(
            angular_extent(&[shell(0, 0.0), shell(1, 20.0)]),
            AngularExtent::Partial(_)
        ));
    }

    /// Two edges of a STEP face that miss each other by a hundredth: a line
    /// through that gap crosses the outline once. Nothing beyond the face is
    /// on it all the same, and everything on it still is.
    #[test]
    fn f3_a_gap_at_a_corner_does_not_open_the_face() {
        let carrier = Carrier::Plane {
            origin: Point3::new(0.0, 0.0, 0.0),
            normal: Vector3::Z,
            e1: Vector3::X,
            e2: Vector3::Y,
        };
        let face = FaceRegion::from_pieces(
            carrier,
            vec![
                [[0.0, 0.0], [10.0, 0.0]],
                [[10.0, 0.0], [10.0, 5.0]],
                [[9.99, 5.0], [0.0, 5.0]],
                [[0.0, 5.0], [0.0, 0.0]],
            ],
            1e-9,
        );
        assert!(!face.contains([9.995, -30.0]) && !face.contains([9.995, 30.0]));
        assert!(!face.contains([9.995, -0.01]));
        assert!(face.contains([9.995, 2.5]) && face.contains([5.0, 2.5]));
    }

    /// The strips only speed the question up: a leaning rectangle holds
    /// exactly the points its four sides say, right up to its far end.
    #[test]
    fn f3_a_point_is_found_on_the_face_wherever_it_lies() {
        let e1 = Vector3::new(1.0, 0.0, 0.0);
        let e2 = Vector3::new(0.0, 1.0, 0.0);
        let carrier = Carrier::Plane {
            origin: Point3::new(3.0, -2.0, 0.0),
            normal: Vector3::new(0.0, 0.0, 1.0),
            e1,
            e2,
        };
        for lean in [0.0f64, 0.3, 1.2] {
            let (s, c) = lean.sin_cos();
            let (along, across) = (e1 * c + e2 * s, e2 * c - e1 * s);
            let at = |x: f64, y: f64| Point3::new(1.0, 1.0, 0.0) + along * x + across * y;
            let r = FaceRegion::polygon(
                carrier,
                &[at(0.0, 0.0), at(40.0, 0.0), at(40.0, 15.0), at(0.0, 15.0)],
            );
            for i in -5..45 {
                for j in -5..20 {
                    let (x, y) = (f64::from(i) + 0.5, f64::from(j) + 0.5);
                    let inside = (0.0..40.0).contains(&x) && (0.0..15.0).contains(&y);
                    assert_eq!(
                        r.contains(carrier.uv(at(x, y))),
                        inside,
                        "lean {lean}, {x}, {y}"
                    );
                }
            }
        }
    }

    /// A curve with sharp corners is still laid out, and says how closely.
    #[test]
    fn f1_a_curve_with_corners_is_laid_out() {
        use crate::primitives::curve::{ParameterRange, Polyline};
        use crate::primitives::edge::EdgeOrientation;
        let corners = [(0.0, 0.0), (5.0, 0.0), (5.0, 5.0), (10.0, 5.0)];
        let line = Polyline::new(corners.map(|(x, y)| Point3::new(x, y, 0.0)).to_vec()).unwrap();
        let mut curves = CurveStore::new();
        let id = curves.add(Box::new(line));
        let edge = Edge::new(
            0,
            0,
            1,
            id,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        );
        let carrier = Carrier::Plane {
            origin: Point3::new(0.0, 0.0, 0.0),
            normal: Vector3::new(0.0, 0.0, 1.0),
            e1: Vector3::new(1.0, 0.0, 0.0),
            e2: Vector3::new(0.0, 1.0, 0.0),
        };
        let mut out = Vec::new();
        let gap = lay_out_edge(&carrier, &edge, &curves, &mut out).unwrap();
        assert!(gap > SAG_TOL && gap <= 4.0 * ROUGH_SAG, "gap {gap}");
        assert!(
            out.len() < 20,
            "{} pieces for three straight runs",
            out.len()
        );
        assert_eq!(out.first().unwrap()[0], [0.0, 0.0]);
        assert_eq!(out.last().unwrap()[1], [10.0, 5.0]);
    }

    /// Two half shells, one above the other: every angle is covered, but
    /// nothing closes. Side by side they do.
    #[test]
    fn half_shells_at_different_heights_do_not_close() {
        let col = |c: usize, stacked: bool| {
            if c < 180 || !stacked {
                vec![[0.0, 5.0]]
            } else {
                vec![[20.0, 25.0]]
            }
        };
        let stacked: Vec<_> = (0..360).map(|c| col(c, true)).collect();
        let ring: Vec<_> = (0..360).map(|c| col(c, false)).collect();
        assert!(!closes(&stacked, 0.05));
        assert!(closes(&ring, 0.05));
    }
}

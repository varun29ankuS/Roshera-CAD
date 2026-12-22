//! Where a rational spline curve meets another, and where it meets a plane.
//!
//! Both searches work on the curves' polynomial pieces and drop a part only
//! where its control points prove there is nothing to find, so no meeting is
//! passed over for falling between samples.
//!
//! - Two pieces no plane tried tells apart are looked at more closely. Where
//!   their directions of travel have none in common they meet at most once --
//!   were there two meetings, the chord between them would be a direction of
//!   both -- and Newton's method finds the one. Otherwise the longer is
//!   halved. (After Sederberg & Meyers, "Loop detection in surface patch
//!   intersections", 1988.)
//! - The signed distance of a piece from a plane is a polynomial over a
//!   positive weight. Descartes' rule on its Bernstein coefficients tells how
//!   many roots a stretch can hold.

// Reason: indices are bounded by `degree <= STACK_DEGREE` and the arrays'
// sizes.
#![allow(clippy::indexing_slicing)]

use super::spline_view::{BezierPiece, CurveView, STACK_DEGREE};
use super::{Point3, Vector3};

/// A place two curves meet, or a stretch they run along together.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Meeting {
    /// The parameter of each curve where they are nearest.
    pub at: (f64, f64),
    /// The first curve's stretch within the tolerance of the second; both
    /// ends are `at.0` where they cross.
    pub a: (f64, f64),
    /// The second curve's, in the first's direction.
    pub b: (f64, f64),
}

/// Pairs of parts looked at before a search gives up.
const MAX_PAIRS: usize = 200_000;

/// Halvings before two parts that stay together are tried as one stretch.
const TOGETHER_DEPTH: usize = 4;

/// The range of `n . p` over a part's control points.
fn extent(p: &[Vector3], n: &Vector3) -> (f64, f64) {
    p.iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), q| {
            let d = q.dot(n);
            (lo.min(d), hi.max(d))
        })
}

struct Part {
    piece: BezierPiece,
    p: [Vector3; STACK_DEGREE + 1],
    n: usize,
    depth: usize,
}

impl Part {
    fn new(piece: BezierPiece, depth: usize) -> Self {
        let mut p = [Vector3::ZERO; STACK_DEGREE + 1];
        let mut n = 0;
        for q in piece.points() {
            p[n] = q;
            n += 1;
        }
        Part { piece, p, n, depth }
    }

    fn points(&self) -> &[Vector3] {
        &self.p[..self.n]
    }

    fn box_(&self) -> [(f64, f64); 3] {
        [Vector3::X, Vector3::Y, Vector3::Z].map(|x| extent(self.points(), &x))
    }

    /// The direction from end to end, and the widest angle any part of the
    /// way makes with it; `None` where the ends meet or the way turns back.
    fn heading(&self) -> Option<(Vector3, f64)> {
        let p = self.points();
        let along = (p[p.len() - 1] - p[0]).normalize().ok()?;
        let mut least = 1.0f64;
        for w in p.windows(2) {
            let step = w[1] - w[0];
            let long = step.magnitude();
            if long > 0.0 {
                least = least.min(step.dot(&along) / long);
            }
        }
        (least > 0.0).then(|| (along, least.min(1.0).acos()))
    }

    fn halves(&self) -> [Part; 2] {
        let (l, r) = self.piece.halves();
        [Part::new(l, self.depth + 1), Part::new(r, self.depth + 1)]
    }
}

/// The longest side of a box.
fn side(b: &[(f64, f64); 3]) -> f64 {
    b.iter().map(|x| x.1 - x.0).fold(0.0, f64::max)
}

/// Whether the two parts lie more than `tolerance` apart, as far as the axes
/// and the plane along the first and square to the way across show.
fn apart(a: &Part, ba: &[(f64, f64); 3], b: &Part, bb: &[(f64, f64); 3], tolerance: f64) -> bool {
    let gap: f64 = ba
        .iter()
        .zip(bb)
        .map(|(x, y)| (y.0 - x.1).max(x.0 - y.1).max(0.0).powi(2))
        .sum();
    if gap > tolerance * tolerance {
        return true;
    }
    let (p, q) = (a.points(), b.points());
    let along = p[p.len() - 1] - p[0];
    let across = (q[0] + q[q.len() - 1]) - (p[0] + p[p.len() - 1]);
    let long = along.magnitude_squared();
    if long == 0.0 {
        return false;
    }
    let Ok(n) = (across - along * (across.dot(&along) / long)).normalize() else {
        return false;
    };
    extent(q, &n).0 - extent(p, &n).1 > tolerance
}

/// The parameters in `[0, 1]` where the two pieces are nearest near `(s, t)`,
/// and how far apart they are there: Gauss-Newton kept inside both.
fn nearest_pair(a: &BezierPiece, b: &BezierPiece, mut s: f64, mut t: f64) -> (f64, f64, f64) {
    let gap = |s: f64, t: f64| (a.jet(s).0 - b.jet(t).0).magnitude();
    let mut best = (s, t, gap(s, t));
    for _ in 0..24 {
        let ((p, dp, _), (q, dq, _)) = (a.jet(s), b.jet(t));
        let r = p - q;
        let (aa, ab, bb) = (dp.dot(&dp), dp.dot(&dq), dq.dot(&dq));
        let (ra, rb) = (r.dot(&dp), r.dot(&dq));
        let det = aa * bb - ab * ab;
        let (mut s1, mut t1) = if det > 1e-14 * aa * bb {
            (s + (ab * rb - bb * ra) / det, t + (aa * rb - ab * ra) / det)
        } else {
            (s - 0.5 * ra / aa, t + 0.5 * rb / bb)
        };
        // Held at an end, the other parameter alone does what it can.
        if !(0.0..=1.0).contains(&s1) {
            s1 = s1.clamp(0.0, 1.0);
            t1 = t + (rb + ab * (s1 - s)) / bb;
        }
        if !(0.0..=1.0).contains(&t1) {
            t1 = t1.clamp(0.0, 1.0);
            s1 = (s + (ab * (t1 - t) - ra) / aa).clamp(0.0, 1.0);
        }
        if !(s1.is_finite() && t1.is_finite()) {
            break;
        }
        let moved = (s1 - s).abs().max((t1 - t).abs());
        (s, t) = (s1, t1);
        let d = gap(s, t);
        if d < best.2 {
            best = (s, t, d);
        }
        if moved <= 4.0 * f64::EPSILON {
            break;
        }
    }
    best
}

impl CurveView<'_> {
    /// The curve over `range`, piece by piece, seen from `origin`.
    fn parts(&self, range: (f64, f64), origin: Point3) -> Option<Vec<Part>> {
        let mut out = Vec::new();
        for s in self.spans() {
            let piece = self.piece(s, origin)?;
            if let Some(piece) = piece.between(range.0, range.1) {
                out.push(Part::new(piece, 0));
            }
        }
        Some(out)
    }

    /// Where this curve over `range` and `other` over `other_range` come
    /// within `tolerance` of one another, in order along this one. `None`
    /// above [`STACK_DEGREE`], or where the curves are so entangled that the
    /// search was given up.
    pub fn meetings(
        &self,
        range: (f64, f64),
        other: &CurveView<'_>,
        other_range: (f64, f64),
        tolerance: f64,
    ) -> Option<Vec<Meeting>> {
        let origin = self.point(range.0);
        let (first, second) = (
            self.parts(range, origin)?,
            other.parts(other_range, origin)?,
        );
        let mut found: Vec<Meeting> = Vec::new();
        let mut seen = 0usize;
        let mut waiting: Vec<(Part, Part)> = Vec::new();
        let boxes: Vec<_> = second.iter().map(|b| b.box_()).collect();
        for a in first {
            let ba = a.box_();
            for (b, bb) in second.iter().zip(&boxes) {
                if !apart(&a, &ba, b, bb, tolerance) {
                    waiting.push((Part::new(a.piece, 0), Part::new(b.piece, 0)));
                }
            }
            while let Some((a, b)) = waiting.pop() {
                seen += 1;
                if seen > MAX_PAIRS {
                    return None;
                }
                let (ba, bb) = (a.box_(), b.box_());
                if apart(&a, &ba, &b, &bb, tolerance) {
                    continue;
                }
                let (la, lb) = (side(&ba), side(&bb));
                let once = match (a.heading(), b.heading()) {
                    (Some((x, wx)), Some((y, wy))) => {
                        x.dot(&y).abs().min(1.0).acos() > (wx + wy) * (1.0 + 1e-9)
                    }
                    _ => false,
                };
                let small = la <= tolerance && lb <= tolerance;
                if once || small {
                    let (s, t, gap) = nearest_pair(&a.piece, &b.piece, 0.5, 0.5);
                    if gap <= tolerance {
                        let at = (a.piece.at(s), b.piece.at(t));
                        found.push(Meeting {
                            at,
                            a: (at.0, at.0),
                            b: (at.1, at.1),
                        });
                        continue;
                    }
                    if small {
                        continue;
                    }
                } else if a.depth >= TOGETHER_DEPTH {
                    if let Some(m) = other.runs_along(&a.piece, origin, other_range, tolerance) {
                        found.push(m);
                        continue;
                    }
                }
                if la >= lb {
                    for h in a.halves() {
                        waiting.push((h, Part::new(b.piece, b.depth)));
                    }
                } else {
                    for h in b.halves() {
                        waiting.push((Part::new(a.piece, a.depth), h));
                    }
                }
            }
        }
        Some(self.joined_up(found, other, tolerance))
    }

    /// `piece` as a stretch along this curve, if all of it is within
    /// `tolerance`.
    fn runs_along(
        &self,
        piece: &BezierPiece,
        origin: Point3,
        range: (f64, f64),
        tolerance: f64,
    ) -> Option<Meeting> {
        let mut near = (f64::INFINITY, 0.0, 0.0);
        let mut ends = (0.0, 0.0);
        const N: usize = 6;
        for i in 0..=N {
            let s = i as f64 / N as f64;
            let p = origin + piece.jet(s).0;
            let (t, q) = self.closest_point(&p);
            let gap = q.distance(&p);
            if gap > tolerance || t < range.0 || t > range.1 {
                return None;
            }
            if gap < near.0 {
                near = (gap, piece.at(s), t);
            }
            if i == 0 {
                ends.0 = t;
            }
            ends.1 = t;
        }
        Some(Meeting {
            at: (near.1, near.2),
            a: (piece.at(0.0), piece.at(1.0)),
            b: ends,
        })
    }

    /// The meetings found part by part, those that are one meeting made one.
    fn joined_up(
        &self,
        mut found: Vec<Meeting>,
        other: &CurveView<'_>,
        tolerance: f64,
    ) -> Vec<Meeting> {
        found.sort_by(|x, y| x.a.0.total_cmp(&y.a.0).then(x.a.1.total_cmp(&y.a.1)));
        // One spot: neither curve leaves it between the two parameters.
        let still = |c: &CurveView<'_>, u: f64, v: f64| {
            let p = c.point(u);
            [0.25, 0.5, 0.75, 1.0]
                .iter()
                .all(|k| c.point(u + (v - u) * k).distance(&p) <= 4.0 * tolerance)
        };
        let gap = |m: &Meeting| self.point(m.at.0).distance(&other.point(m.at.1));
        let mut out: Vec<Meeting> = Vec::new();
        for m in found {
            let known = out.iter_mut().rev().find(|k| {
                // Overlapping stretches of both, or neighbours at one spot.
                let within = |x: (f64, f64), v: f64| x.0.min(x.1) <= v && v <= x.0.max(x.1);
                let first = within(k.a, m.a.0) || still(self, k.a.1, m.a.0);
                first && (within(k.b, m.b.0) || still(other, k.b.1, m.b.0))
            });
            let Some(k) = known else {
                out.push(m);
                continue;
            };
            if m.a.1 > k.a.1 {
                k.a.1 = m.a.1;
                k.b.1 = m.b.1;
            }
            if gap(&m) < gap(k) {
                k.at = m.at;
            }
        }
        // A stretch no longer than a spot is a spot.
        for m in &mut out {
            if still(self, m.a.0, m.a.1) && still(other, m.b.0, m.b.1) {
                m.a = (m.at.0, m.at.0);
                m.b = (m.at.1, m.at.1);
            }
        }
        out
    }

    /// The parameters where the curve crosses or touches the plane through
    /// `on` with unit normal `normal`, in order; a stretch lying in the plane
    /// is given by its two ends. A touch is a near pass within `tolerance`.
    /// `None` above [`STACK_DEGREE`].
    pub fn plane_meetings(
        &self,
        on: &Point3,
        normal: &Vector3,
        tolerance: f64,
    ) -> Option<Vec<f64>> {
        let mut out: Vec<f64> = Vec::new();
        // Where a stretch in the plane has got to.
        let mut flat_to: Option<f64> = None;
        for s in self.spans() {
            let piece = self.piece(s, *on)?;
            let d = piece.degree();
            let mut g = [0.0; STACK_DEGREE + 1];
            let mut flat = true;
            for (i, p) in piece.points().enumerate() {
                let off = p.dot(normal);
                flat &= off.abs() <= tolerance;
                g[i] = off * piece.weight(i);
            }
            if flat {
                if flat_to == Some(piece.at(0.0)) {
                    out.pop();
                } else {
                    out.push(piece.at(0.0));
                }
                out.push(piece.at(1.0));
                flat_to = Some(piece.at(1.0));
                continue;
            }
            let mut at: Vec<f64> = Vec::new();
            bernstein_roots(&g, d, &mut at);
            // Where the distance turns it may touch and go back.
            let mut slope = [0.0; STACK_DEGREE + 1];
            for i in 0..d {
                slope[i] = g[i + 1] - g[i];
            }
            let mut turns: Vec<f64> = vec![0.0, 1.0];
            if d >= 2 {
                bernstein_roots(&slope, d - 1, &mut turns);
            }
            at.extend(
                turns
                    .into_iter()
                    .filter(|t| piece.jet(*t).0.dot(normal).abs() <= tolerance),
            );
            out.extend(at.into_iter().map(|t| piece.at(t)));
        }
        out.sort_by(f64::total_cmp);
        // One spot counted once: the curve does not leave the plane, nor get
        // anywhere, between the two.
        let off = |u: f64| (self.point(u) - *on).dot(normal).abs();
        let mut kept: Vec<f64> = Vec::new();
        for u in out {
            match kept.last_mut() {
                Some(k)
                    if self.point(*k).distance(&self.point(u)) <= tolerance
                        && off(0.5 * (*k + u)) <= tolerance =>
                {
                    if off(u) < off(*k) {
                        *k = u;
                    }
                }
                _ => kept.push(u),
            }
        }
        Some(kept)
    }
}

/// Adds to `out` the roots in `[0, 1]` of the polynomial with Bernstein
/// coefficients `c[..=d]`; a root of even order counts where rounding leaves
/// one.
fn bernstein_roots(c: &[f64; STACK_DEGREE + 1], d: usize, out: &mut Vec<f64>) {
    let size = c[..=d].iter().fold(0.0f64, |m, x| m.max(x.abs()));
    let zero = 32.0 * f64::EPSILON * size;
    let mut waiting = vec![(*c, 0.0f64, 1.0f64)];
    while let Some((c, a, b)) = waiting.pop() {
        let (mut changes, mut last) = (0, 0.0f64);
        for x in c[..=d].iter().filter(|x| x.abs() > zero) {
            if last * x < 0.0 {
                changes += 1;
            }
            last = x.signum();
        }
        if c[0].abs() <= zero {
            out.push(a);
        }
        if c[d].abs() <= zero {
            out.push(b);
        }
        if changes == 0 {
            continue;
        }
        if b - a < 1e-14 {
            out.push(0.5 * (a + b));
            continue;
        }
        if changes == 1 && c[0] * c[d] < 0.0 && c[0].abs() > zero && c[d].abs() > zero {
            out.push(a + (b - a) * only_root(&c, d));
            continue;
        }
        let (l, r, _) = split(&c, d, 0.5);
        let m = 0.5 * (a + b);
        waiting.push((l, a, m));
        waiting.push((r, m, b));
    }
}

type Coefficients = [f64; STACK_DEGREE + 1];

/// The two sides of `t`, and the slope there.
fn split(c: &Coefficients, d: usize, t: f64) -> (Coefficients, Coefficients, f64) {
    let (mut l, mut r) = (*c, *c);
    let mut slope = 0.0;
    for k in (0..d).rev() {
        if k == 0 {
            slope = d as f64 * (r[1] - r[0]);
        }
        for i in 0..=k {
            r[i] = (1.0 - t) * r[i] + t * r[i + 1];
        }
        l[d - k] = r[0];
    }
    (l, r, slope)
}

/// The one root between the ends, which differ in sign.
fn only_root(c: &Coefficients, d: usize) -> f64 {
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    let mut x = c[0] / (c[0] - c[d]);
    for _ in 0..100 {
        let (_, r, slope) = split(c, d, x);
        let f = r[0];
        if f == 0.0 {
            break;
        }
        if (f < 0.0) == (c[0] < 0.0) {
            lo = x;
        } else {
            hi = x;
        }
        let newton = x - f / slope;
        let next = if newton > lo && newton < hi {
            newton
        } else {
            0.5 * (lo + hi)
        };
        let step = (next - x).abs();
        x = next;
        if step <= f64::EPSILON {
            break;
        }
    }
    x
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::math::nurbs::{interpolate_nurbs_curve, NurbsCurve, ParameterizationType};

    fn through(points: &[(f64, f64, f64)]) -> NurbsCurve {
        let p: Vec<Point3> = points.iter().map(|q| Point3::new(q.0, q.1, q.2)).collect();
        interpolate_nurbs_curve(&p, 3.min(p.len() - 1), ParameterizationType::ChordLength).unwrap()
    }

    fn wave(n: usize, height: f64, phase: f64) -> NurbsCurve {
        let p: Vec<_> = (0..=n)
            .map(|i| {
                let x = 10.0 * i as f64 / n as f64;
                (x, height * (3.0 * x + phase).sin(), 0.0)
            })
            .collect();
        through(&p)
    }

    fn meet(a: &NurbsCurve, b: &NurbsCurve, tolerance: f64) -> Vec<Meeting> {
        let (a, b) = (a.view(), b.view());
        let got = a.meetings(a.bounds(), &b, b.bounds(), tolerance).unwrap();
        for m in &got {
            assert!(a.point(m.at.0).distance(&b.point(m.at.1)) <= tolerance);
        }
        got
    }

    #[test]
    fn a_wave_crosses_a_line_as_often_as_it_changes_side() {
        let a = wave(120, 1.0, 0.4);
        let line = through(&[(-1.0, 0.1, 0.0), (11.0, 0.15, 0.0)]);
        let got = meet(&a, &line, 1e-7);
        // Counted on a fine sample.
        let v = a.view();
        let side = |u: f64| {
            let p = v.point(u);
            p.y - 0.1 - 0.05 * (p.x + 1.0) / 12.0
        };
        let us: Vec<f64> = (0..=20_000).map(|i| i as f64 / 20_000.0).collect();
        let want = us
            .windows(2)
            .filter(|w| side(w[0]) * side(w[1]) < 0.0)
            .count();
        assert_eq!(got.len(), want, "{got:?}");
        assert!(got
            .iter()
            .all(|m| m.a.0 == m.a.1 && side(m.at.0).abs() < 1e-7));
    }

    #[test]
    fn two_crossings_a_hair_apart_are_two() {
        // A parabola dipping 1e-4 below the line: its crossings are 0.02
        // apart on a curve 20 long.
        let bow = NurbsCurve::new(
            vec![
                Point3::new(-10.0, 100.0 - 1e-4, 0.0),
                Point3::new(0.0, -100.0 - 1e-4, 0.0),
                Point3::new(10.0, 100.0 - 1e-4, 0.0),
            ],
            vec![1.0; 3],
            vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            2,
        )
        .unwrap();
        let line = through(&[(-20.0, 0.0, 0.0), (20.0, 0.0, 0.0)]);
        let got = meet(&bow, &line, 1e-9);
        assert_eq!(got.len(), 2, "{got:?}");
        for (m, x) in got.iter().zip([-0.01, 0.01]) {
            assert!((bow.view().point(m.at.0).x - x).abs() < 1e-7);
        }
    }

    #[test]
    fn a_touch_is_one_meeting() {
        let bow = through(&[(-1.0, 1.0, 0.0), (0.0, 0.0, 0.0), (1.0, 1.0, 0.0)]);
        let line = through(&[(-3.0, 0.0, 0.0), (2.0, 0.0, 0.0)]);
        let got = meet(&bow, &line, 1e-6);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(bow.view().point(got[0].at.0).x.abs() < 2e-3);
        let above = through(&[(-3.0, -1e-3, 0.0), (2.0, -1e-3, 0.0)]);
        assert!(meet(&bow, &above, 1e-6).is_empty());
    }

    #[test]
    fn a_shared_stretch_is_given_by_its_ends() {
        let a = wave(60, 1.0, 0.0);
        let (lo, hi) = a.view().bounds();
        let at = |k: f64| lo + (hi - lo) * k;
        let b = a.subcurve(at(0.31), at(0.72)).unwrap();
        for (b, flipped) in [(b.reversed().unwrap(), true), (b, false)] {
            let got = meet(&a, &b, 1e-6);
            assert_eq!(got.len(), 1, "{got:?}");
            let m = got[0];
            assert!((m.a.0 - at(0.31)).abs() < 1e-4 && (m.a.1 - at(0.72)).abs() < 1e-4);
            assert_eq!(m.b.0 > m.b.1, flipped, "{m:?}");
        }
    }

    #[test]
    fn a_curve_passing_twice_through_a_point_meets_twice_there() {
        // A figure of eight and a line through its middle.
        let p: Vec<_> = (0..=80)
            .map(|i| {
                let t = std::f64::consts::TAU * i as f64 / 80.0 + 0.6;
                (4.0 * t.sin(), 2.0 * (2.0 * t).sin(), 0.0)
            })
            .collect();
        let eight = through(&p);
        let line = through(&[(0.0, -5.0, 0.0), (0.0, 5.0, 0.0)]);
        assert_eq!(meet(&eight, &line, 1e-6).len(), 2);
    }

    #[test]
    fn only_the_asked_stretches_count() {
        let a = wave(60, 1.0, 0.0);
        let line = through(&[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0)]);
        let (v, l) = (a.view(), line.view());
        let all = v.meetings((0.0, 1.0), &l, (0.0, 1.0), 1e-7).unwrap();
        let half = v.meetings((0.0, 1.0), &l, (0.0, 0.5), 1e-7).unwrap();
        let want = all.iter().filter(|m| m.at.1 <= 0.5).count();
        assert!(want > 0 && half.len() == want, "{half:?}");
        // Skew lines pass, however close their shadows.
        let lifted = through(&[(0.0, 0.0, 1e-3), (10.0, 0.0, 1e-3)]);
        assert!(meet(&a, &lifted, 1e-6).is_empty());
    }

    #[test]
    fn a_plane_is_met_where_the_distance_changes_sign_or_touches() {
        let a = wave(120, 1.0, 0.4);
        let v = a.view();
        for h in [-0.7, 0.0, 0.3] {
            let on = Point3::new(0.0, h, 0.0);
            let got = v.plane_meetings(&on, &Vector3::Y, 1e-8).unwrap();
            let us: Vec<f64> = (0..=20_000).map(|i| i as f64 / 20_000.0).collect();
            let want = us
                .windows(2)
                .filter(|w| (v.point(w[0]).y - h) * (v.point(w[1]).y - h) < 0.0)
                .count();
            assert_eq!(got.len(), want, "{got:?}");
            assert!(got.iter().all(|u| (v.point(*u).y - h).abs() < 1e-9));
        }
        let bow = through(&[(-1.0, 1.0, 0.0), (0.0, 0.0, 0.0), (1.0, 1.0, 0.0)]);
        let touch = bow.view().plane_meetings(&Point3::ZERO, &Vector3::Y, 1e-7);
        assert_eq!(touch.unwrap().len(), 1);
        let clear = Point3::new(0.0, -1e-3, 0.0);
        assert!(bow
            .view()
            .plane_meetings(&clear, &Vector3::Y, 1e-7)
            .unwrap()
            .is_empty());
        // Lying in the plane throughout: its ends.
        let flat = a
            .view()
            .plane_meetings(&Point3::ZERO, &Vector3::Z, 1e-7)
            .unwrap();
        assert_eq!(flat, [0.0, 1.0]);
    }
}

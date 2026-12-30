//! The set-back corner between three curvature-continuous fillets.
//!
//! Along `u`, the distance in from a face, let `φ(d·β(t)) = α/(α + β)`, where `α`
//! and `β` are the legs of the fillets' section at `t` and `d` is where it leaves
//! the faces: 1 on the face, 0 from `d` on. The two faces and the fillet between
//! them are `φ(u₀) + φ(u₁) = 1`, and what is kept at a corner set back by `s` is
//!
//! `φ(u₀) + φ(u₁) + φ(u₂) + B(u₀)·B(u₁)·B(u₂) ≤ 1`, `B(u) = (1 - u/s)⁴` up to `s`.
//!
//! From `s` on along an edge that is its fillet exactly. Nearer, the boundary is
//! one surface of continuous curvature, which this module fits with nine quintic
//! splines and says how closely: over each flat a dip, along each fillet a strip,
//! and round the middle three pieces of a core. Dips and strips and the pieces of
//! the core are each one shape turned, and so fitted once.
//!
//! The shape, its cutting into nine and the choice of parameters are springrep's,
//! `src/blend/shaped/corner.rs`, MIT OR Apache-2.0, Copyright (c) 2026
//! Springcraft, Inc.; see `geometry-engine/NOTICE`. Changed: roots by Newton
//! steps, the fit by elimination without exchanges, its error measured and held
//! to the tolerance, and the boundary put together by the kernel's own.

use super::section_round::{equal_area_weight, legs_at, Section};
use super::set_back_corner::{numeric, torn, Corner, Maker};
use super::{OperationError, OperationResult};
use crate::math::nurbs::NurbsSurface;
use crate::math::{Point3, Tolerance};
use crate::primitives::curve::{Curve, NurbsCurve};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::surface::{GeneralNurbsSurface, Surface};
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;
use std::f64::consts::FRAC_PI_2;

const DEGREE: usize = 5;

/// Spans along a strip's section, and half as many along a side of the core's
/// pieces.
const SECTION_SPANS: usize = 48;

/// The corner's shape: its fillets leave the faces at `d` and are set back `s`.
struct Shape {
    d: f64,
    s: f64,
    w: f64,
}

impl Shape {
    fn legs(&self, t: f64) -> [f64; 2] {
        legs_at(self.w, t).0
    }

    /// The denominator of the section, which its rational form has for a weight.
    fn below(&self, t: f64) -> f64 {
        let s = 1.0 - t;
        (s.powi(3) + t.powi(3)) * (1.0 - self.w + self.w * t) * (1.0 - self.w * t)
    }

    /// `φ` at `u`, and its slope.
    fn phi(&self, u: f64) -> (f64, f64) {
        if u >= self.d {
            return (0.0, 0.0);
        }
        if u <= 0.0 {
            return (1.0, 0.0);
        }
        // The section's parameter where its far leg is u.
        let want = u / self.d;
        let (mut lo, mut hi) = (0.0, 1.0);
        let mut t = 0.5;
        for _ in 0..64 {
            let (v, dv) = legs_at(self.w, t);
            let off = v[1] - want;
            if off < 0.0 {
                lo = t;
            } else {
                hi = t;
            }
            let step = t - off / dv[1];
            let next = if step > lo && step < hi {
                step
            } else {
                0.5 * (lo + hi)
            };
            let moved = (next - t).abs();
            t = next;
            if moved <= 2.0 * f64::EPSILON {
                break;
            }
        }
        let ([a, b], [da, db]) = legs_at(self.w, t);
        let sum = a + b;
        let slope = (da * b - a * db) / (sum * sum) / (db * self.d);
        (a / sum, if slope.is_finite() { slope } else { 0.0 })
    }

    fn bump(&self, u: f64) -> (f64, f64) {
        let left = (1.0 - u / self.s).max(0.0);
        (left.powi(4), -4.0 * left.powi(3) / self.s)
    }

    /// Less than nothing inside what is kept, more outside; and how it changes
    /// along `dir`.
    fn level(&self, u: [f64; 3], dir: [f64; 3]) -> (f64, f64) {
        let phi = u.map(|x| self.phi(x));
        let bump = u.map(|x| self.bump(x));
        let value =
            phi.iter().map(|p| p.0).sum::<f64>() + bump.iter().map(|b| b.0).product::<f64>() - 1.0;
        let slope = (0..3)
            .map(|i| {
                let others = bump[(i + 1) % 3].0 * bump[(i + 2) % 3].0;
                (phi[i].1 + bump[i].1 * others) * dir[i]
            })
            .sum();
        (value, slope)
    }

    /// Where the ray from `from`, inside, against `dir` comes out, within `reach`.
    fn on_ray(&self, from: [f64; 3], dir: [f64; 3], reach: f64) -> [f64; 3] {
        let at = |x: f64| [0, 1, 2].map(|i| from[i] - x * dir[i]);
        let back = dir.map(|d| -d);
        let (mut lo, mut hi) = (0.0, reach);
        if self.level(at(hi), back).0 <= 0.0 {
            return at(hi);
        }
        let mut x = 0.5 * reach;
        for _ in 0..80 {
            let (value, slope) = self.level(at(x), back);
            if value < 0.0 {
                lo = x;
            } else {
                hi = x;
            }
            let step = x - value / slope;
            let next = if step > lo && step < hi {
                step
            } else {
                0.5 * (lo + hi)
            };
            let moved = (next - x).abs();
            x = next;
            if moved <= 4.0 * f64::EPSILON * reach {
                break;
            }
        }
        at(x)
    }

    /// Over a flat, `x` and `y` from the other two, both past `d`.
    fn dip(&self, x: f64, y: f64) -> [f64; 3] {
        if x >= self.s || y >= self.s {
            return [x, y, 0.0];
        }
        self.on_ray([x, y, self.d], [0.0, 0.0, 1.0], self.d)
    }

    /// Along an edge at `y`, past `d`, at the section's parameter `t`: the
    /// distances from the edge's two faces, then `y`.
    fn strip(&self, t: f64, y: f64) -> [f64; 3] {
        let [a, b] = self.legs(t);
        if y >= self.s {
            return [self.d * b, self.d * a, y];
        }
        let dir = [1.0 - b, 1.0 - a, 0.0];
        self.on_ray([self.d, self.d, y], dir, self.d / dir[0].max(dir[1]))
    }

    /// The core nearest a flat, by the section's parameters from the middle to
    /// each side: the distances from the other two, then from it, the least.
    fn core(&self, p: f64, q: f64) -> [f64; 3] {
        let lean = |t: f64| {
            let [a, b] = self.legs(t);
            (1.0 - b) / (1.0 - a)
        };
        self.on_ray([self.d; 3], [lean(p), lean(q), 1.0], self.d)
    }
}

/// A clamped quintic spline basis over even knots.
struct Basis {
    knots: Vec<f64>,
    sites: Vec<f64>,
}

impl Basis {
    fn even(lo: f64, hi: f64, spans: usize) -> Self {
        let mut knots = vec![lo; DEGREE + 1];
        knots.extend((1..spans).map(|i| lo + (hi - lo) * i as f64 / spans as f64));
        knots.extend([hi; DEGREE + 1]);
        let n = spans + DEGREE;
        let mut sites: Vec<f64> = (0..n)
            .map(|i| knots[i + 1..=i + DEGREE].iter().sum::<f64>() / DEGREE as f64)
            .collect();
        sites[0] = lo;
        sites[n - 1] = hi;
        Basis { knots, sites }
    }

    /// The first of the six functions that are not nothing at `t`, and all six.
    fn at(&self, t: f64) -> (usize, [f64; DEGREE + 1]) {
        let k = &self.knots;
        let last = self.sites.len() - 1;
        let span = (DEGREE..=last).rev().find(|&i| k[i] <= t).unwrap_or(DEGREE);
        let mut own = [0.0; DEGREE + 1];
        own[0] = 1.0;
        for j in 1..=DEGREE {
            let mut saved = 0.0;
            for r in 0..j {
                let (left, right) = (k[span + 1 + r - j], k[span + 1 + r]);
                let share = own[r] / (right - left);
                own[r] = saved + (right - t) * share;
                saved = (t - left) * share;
            }
            own[j] = saved;
        }
        (span - DEGREE, own)
    }

    /// The coefficients of the splines with `values` at the sites, a row to a site.
    /// The system is totally positive, so rows need no exchanging.
    fn through<const N: usize>(&self, mut values: Vec<[f64; N]>) -> Vec<[f64; N]> {
        let n = self.sites.len();
        let mut rows = vec![vec![0.0; n]; n];
        for (row, &t) in rows.iter_mut().zip(&self.sites) {
            let (first, own) = self.at(t);
            row[first..=first + DEGREE].copy_from_slice(&own);
        }
        for i in 0..n {
            for below in i + 1..n.min(i + DEGREE + 1) {
                let by = rows[below][i] / rows[i][i];
                if by == 0.0 {
                    continue;
                }
                for c in i..n.min(i + DEGREE + 1) {
                    rows[below][c] -= by * rows[i][c];
                }
                for c in 0..N {
                    values[below][c] -= by * values[i][c];
                }
            }
        }
        for i in (0..n).rev() {
            for c in 0..N {
                let known: f64 = (i + 1..n.min(i + DEGREE + 1))
                    .map(|j| rows[i][j] * values[j][c])
                    .sum();
                values[i][c] = (values[i][c] - known) / rows[i][i];
            }
        }
        values
    }
}

/// A fitted piece in its own axes. Control points go by the first parameter, then
/// the second, each with its weight last.
struct Fit {
    bases: [Basis; 2],
    control: Vec<Vec<[f64; 4]>>,
    off: f64,
}

type Weight<'a> = &'a dyn Fn(f64) -> f64;

impl Fit {
    /// The spline through `f` at the sites, its weight the product of `weight`,
    /// polynomials of degree five at most.
    fn through(
        f: &dyn Fn(f64, f64) -> [f64; 3],
        weight: [Weight; 2],
        range: [(f64, f64); 2],
        spans: [usize; 2],
    ) -> Self {
        let bases = [0, 1].map(|k| Basis::even(range[k].0, range[k].1, spans[k]));
        let [us, vs] = [&bases[0].sites, &bases[1].sites];
        let by_u: Vec<Vec<[f64; 4]>> = us
            .iter()
            .map(|&u| {
                let row = vs.iter().map(|&v| {
                    let (p, w) = (f(u, v), weight[0](u) * weight[1](v));
                    [p[0] * w, p[1] * w, p[2] * w, w]
                });
                bases[1].through(row.collect())
            })
            .collect();
        let mut control = vec![vec![[0.0; 4]; vs.len()]; us.len()];
        for j in 0..vs.len() {
            let column = by_u.iter().map(|row| row[j]).collect();
            for (row, value) in control.iter_mut().zip(bases[0].through(column)) {
                row[j] = value;
            }
        }
        let mut made = Fit {
            bases,
            control,
            off: 0.0,
        };
        // Between the sites, where a fit is worst.
        let between =
            |sites: &[f64]| -> Vec<f64> { sites.windows(2).map(|w| 0.5 * (w[0] + w[1])).collect() };
        let (us, vs) = (between(&made.bases[0].sites), between(&made.bases[1].sites));
        for &u in &us {
            for &v in &vs {
                let (p, q) = (f(u, v), made.at(u, v));
                let d = [0, 1, 2].map(|i| p[i] - q[i]);
                let off = d.iter().map(|x| x * x).sum::<f64>().sqrt();
                made.off = made.off.max(off);
            }
        }
        made
    }

    fn at(&self, u: f64, v: f64) -> [f64; 3] {
        let ((i, us), (j, vs)) = (self.bases[0].at(u), self.bases[1].at(v));
        let mut sum = [0.0; 4];
        for (row, a) in self.control[i..].iter().zip(us) {
            for (p, b) in row[j..].iter().zip(vs) {
                for (s, x) in sum.iter_mut().zip(p) {
                    *s += a * b * x;
                }
            }
        }
        [0, 1, 2].map(|i| sum[i] / sum[3])
    }

    fn middle(&self) -> [f64; 3] {
        let half = |b: &Basis| 0.5 * (b.sites[0] + b.sites[b.sites.len() - 1]);
        self.at(half(&self.bases[0]), half(&self.bases[1]))
    }

    fn surface(&self, place: &dyn Fn([f64; 3]) -> Point3) -> OperationResult<Box<dyn Surface>> {
        let point = |p: &[f64; 4]| place([0, 1, 2].map(|i| p[i] / p[3]));
        let nurbs = NurbsSurface::new(
            self.control
                .iter()
                .map(|row| row.iter().map(point).collect())
                .collect(),
            self.control
                .iter()
                .map(|row| row.iter().map(|p| p[3]).collect())
                .collect(),
            self.bases[0].knots.clone(),
            self.bases[1].knots.clone(),
            DEGREE,
            DEGREE,
        );
        Ok(Box::new(GeneralNurbsSurface {
            nurbs: nurbs.map_err(numeric)?,
        }))
    }

    /// The side where the parameter `across` starts, or ends where `last`.
    fn side(
        &self,
        across: usize,
        last: bool,
        place: &dyn Fn([f64; 3]) -> Point3,
    ) -> OperationResult<NurbsCurve> {
        let pick = |n: usize| if last { n - 1 } else { 0 };
        let row: Vec<[f64; 4]> = if across == 0 {
            self.control[pick(self.control.len())].clone()
        } else {
            self.control.iter().map(|r| r[pick(r.len())]).collect()
        };
        let points = row
            .iter()
            .map(|p| place([0, 1, 2].map(|i| p[i] / p[3])))
            .collect();
        let weights = row.iter().map(|p| p[3]).collect();
        let knots = self.bases[1 - across].knots.clone();
        NurbsCurve::new(DEGREE, points, weights, knots).map_err(numeric)
    }
}

/// The three shapes the patch is made of, for fillets of one size.
pub(super) struct Smooth {
    shape: Shape,
    dip: Fit,
    strip: Fit,
    core: Fit,
}

impl Smooth {
    /// Fits the corner of fillets that leave the faces at `d`, set back `s`.
    pub(super) fn fit(d: f64, s: f64, tol: Tolerance) -> OperationResult<Self> {
        let w = equal_area_weight(FRAC_PI_2);
        let shape = Shape { d, s, w };
        let along = ((6.0 * (s - d) / d).ceil() as usize).clamp(8, 64);
        let below = |t: f64| shape.below(t);
        let even = |_: f64| 1.0;
        let reach = (d, s);
        let dip = Fit::through(
            &|x, y| shape.dip(x, y),
            [&even, &even],
            [reach, reach],
            [along, along],
        );
        let strip = Fit::through(
            &|t, y| shape.strip(t, y),
            [&below, &even],
            [(0.0, 1.0), reach],
            [SECTION_SPANS, along],
        );
        let core = Fit::through(
            &|p, q| shape.core(p, q),
            [&below, &below],
            [(0.5, 1.0), (0.5, 1.0)],
            [SECTION_SPANS / 2, SECTION_SPANS / 2],
        );
        let made = Smooth {
            shape,
            dip,
            strip,
            core,
        };
        let off = made.deviation();
        if !(off <= tol.distance()) {
            return Err(OperationError::NotImplemented(format!(
                "a curvature-continuous corner of size {d} set back {s} is fitted to {off:.1e} \
                 and no closer, over the tolerance of {:.1e}",
                tol.distance()
            )));
        }
        Ok(made)
    }

    /// How far at most a fitted piece is off the shape it stands for.
    pub(super) fn deviation(&self) -> f64 {
        self.dip.off.max(self.strip.off).max(self.core.off)
    }

    pub(super) fn setback(&self) -> f64 {
        self.shape.s
    }

    /// Where the fillets leave the faces.
    pub(super) fn reach(&self) -> f64 {
        self.shape.d
    }

    pub(super) fn section(&self) -> Section {
        Section::CurvatureContinuous {
            center_radius: None,
        }
    }

    /// At most how far a point is outside what is kept.
    pub(super) fn outside(&self, u: [f64; 3]) -> f64 {
        self.shape.level(u, [0.0; 3]).0 * self.shape.d
    }

    /// Makes the nine faces. `feet` and `ends` are the fillets' ends, `borders`
    /// the flats' new sides, which meet at `outs`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn faces(
        &self,
        make: &mut Maker,
        corner: &Corner,
        feet: [[VertexId; 2]; 3],
        ends: [EdgeId; 3],
        outs: [VertexId; 3],
        borders: [[EdgeId; 2]; 3],
        used: &mut HashMap<EdgeId, bool>,
    ) -> OperationResult<Vec<FaceId>> {
        // A piece's own axes are the two after its own, then its own.
        let place = |m: usize| {
            move |l: [f64; 3]| {
                let mut u = [0.0; 3];
                (u[(m + 1) % 3], u[(m + 2) % 3], u[m]) = (l[0], l[1], l[2]);
                corner.place(u)
            }
        };
        let d = self.shape.d;
        let centre = make.vertex(place(0)(self.core.at(0.5, 0.5)));
        let mids = [0, 1, 2].map(|j| make.vertex(place(j)(self.strip.at(0.5, d))));
        let lows = [0, 1, 2].map(|k| make.vertex(place(k)(self.dip.at(d, d))));
        let whole = |c: NurbsCurve| Box::new(c) as Box<dyn Curve>;
        let (mut beside, mut inner, mut seams) = ([[0; 2]; 3], [[0; 2]; 3], [0; 3]);
        for j in 0..3 {
            let (next, prev) = ((j + 1) % 3, (j + 2) % 3);
            let [one, other] = [false, true].map(|last| self.strip.side(0, last, &place(j)));
            beside[j] = [
                make.edge(whole(one?), lows[next], feet[j][0])?,
                make.edge(whole(other?), lows[prev], feet[j][1])?,
            ];
            let across = self.strip.side(1, false, &place(j))?;
            let (first, second) = across.split(0.5).map_err(numeric)?;
            inner[j] = [
                make.edge(first, lows[next], mids[j])?,
                make.edge(second, mids[j], lows[prev])?,
            ];
            let seam = self.core.side(1, false, &place(prev))?;
            seams[j] = make.edge(whole(seam), centre, mids[j])?;
        }
        let out = corner.outward();
        let mut made = Vec::with_capacity(9);
        for k in 0..3 {
            let (a, b) = ((k + 1) % 3, (k + 2) % 3);
            let sides = [
                (beside[a][1], lows[k]),
                (borders[k][0], feet[a][1]),
                (borders[k][1], outs[k]),
                (beside[b][0], feet[b][0]),
            ];
            let at = place(k);
            let middle = at(self.dip.middle());
            made.push(make.face(self.dip.surface(&at)?, middle, out, &sides, used)?);
        }
        for k in 0..3 {
            let (a, b) = ((k + 1) % 3, (k + 2) % 3);
            let sides = [
                (inner[k][0], lows[a]),
                (inner[k][1], mids[k]),
                (beside[k][1], lows[b]),
                (ends[k], feet[k][1]),
                (beside[k][0], feet[k][0]),
            ];
            let at = place(k);
            let middle = at(self.strip.middle());
            made.push(make.face(self.strip.surface(&at)?, middle, out, &sides, used)?);
        }
        for k in 0..3 {
            let (a, b) = ((k + 1) % 3, (k + 2) % 3);
            let sides = [
                (seams[a], centre),
                (inner[a][1], mids[a]),
                (inner[b][0], lows[k]),
                (seams[b], mids[b]),
            ];
            let at = place(k);
            let middle = at(self.core.middle());
            made.push(make.face(self.core.surface(&at)?, middle, out, &sides, used)?);
        }
        if made.len() != 9 {
            return Err(torn());
        }
        Ok(made)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Past the setback the shape is the fillet, and the fits hold it.
    #[test]
    fn the_fits_hold_the_shape() {
        for (d, s) in [(1.0, 3.0), (1.6, 4.0), (0.8, 2.8), (1.0, 1.3)] {
            let made = Smooth::fit(d, s, Tolerance::default()).expect("a corner");
            assert!(made.deviation() < 2e-8 * d, "{d} {s}: {}", made.deviation());
            let shape = &made.shape;
            for i in 0..=10 {
                let t = i as f64 / 10.0;
                let [a, b] = shape.legs(t);
                for u in [
                    [d * b, d * a, s],
                    made.strip.at(t, d + (s - d) * 0.37),
                    made.core.at(0.5 + 0.5 * t, 0.81),
                    made.dip.at(d + (s - d) * t, d + 0.2 * (s - d)),
                ] {
                    assert!(made.outside(u).abs() < 1e-7 * d, "{d} {s} {t}: {u:?}");
                }
            }
        }
    }

    /// The slope is that of the value.
    #[test]
    fn the_level_has_its_slope() {
        let shape = Shape {
            d: 1.2,
            s: 3.0,
            w: equal_area_weight(FRAC_PI_2),
        };
        let u = [0.7, 0.9, 0.4];
        for i in 0..3 {
            let mut dir = [0.0; 3];
            dir[i] = 1.0;
            let h = 1e-6;
            let by = |x: f64| [0, 1, 2].map(|k| u[k] + x * dir[k]);
            let want = (shape.level(by(h), dir).0 - shape.level(by(-h), dir).0) / (2.0 * h);
            assert!((shape.level(u, dir).1 - want).abs() < 1e-7);
        }
    }
}

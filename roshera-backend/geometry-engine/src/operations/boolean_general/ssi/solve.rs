//! Every branch of two surfaces' intersection inside a box, each found by a
//! search that proves there is no other and traced as a curve that is the
//! solution on both ([`SolvedBranch`]). Asks of the surfaces only what
//! [`Carrier`] and [`Patch`] give.
//!
//! 1. **Search.** One surface is taken as a map `S(u, v)`, the other as its
//!    signed distance `f`, and `φ = f ∘ S` is searched over the map's cells. By
//!    Taylor's theorem with the cell's bounds of `S`'s and `f`'s derivatives a
//!    cell is dropped where `φ` cannot vanish in it, and kept where `φ` rises
//!    along one direction all over it. In a kept cell the curve `φ = 0` is a
//!    graph across that direction, so it holds no closed loop and every part
//!    of it runs out through the cell's edges. Any other cell is cut. So
//!    each branch crosses an edge of a kept cell, and the roots of `φ` on those
//!    edges, isolated with the same bounds, reach them all.
//! 2. **Walk.** From a root no traced branch holds, the branch is walked both
//!    ways, each step a span proved whole ([`super::super::guide`]). The walk
//!    cannot step onto a neighbour, and a root inside a traced tube is on that
//!    branch, one outside every tube on another.
//! 3. **Touches.** Cells left at the floor hold a tangency. Where the critical
//!    point of `φ` in them is a strict extreme over all of them, at a value of
//!    zero to [`EXACT`], the surfaces touch at that point alone: a touch,
//!    proved. Where it is a saddle at a value that parts its two branches by
//!    no more than [`tol::BAND`], they cross there: a node, and each of its
//!    four arms is walked up to it. Anything else (surfaces tangent along a
//!    curve, a branch through an apex) is refused.
//!
//! The first two follow what is known of implicit curves on a rectangle
//! (Snyder, "Interval analysis for computer graphics", SIGGRAPH 1992, whose
//! global parameterizability test the kept cells pass; Sederberg and Meyers,
//! "Loop detection in surface patch intersections", CAGD 5, 1988).

use std::sync::Arc;

use crate::math::{Point3, Vector2, Vector3};
use crate::operations::boolean_general::carrier::{Carrier, Cell, Patch, Reach};
use crate::operations::boolean_general::error::GeneralSsiError;
use crate::operations::boolean_general::guide::{
    both, join, prove, rounding, size, step_across, Pair, Span, Station,
};
use crate::operations::boolean_general::solved::SolvedBranch;
use crate::operations::boolean_general::surface::AnalyticSurface;
use crate::operations::boolean_general::swept::EXACT;
use crate::operations::boolean_general::tol;

type Result<T> = std::result::Result<T, GeneralSsiError>;

/// The most cells examined.
pub const MAX_CELLS: usize = 200_000;
/// The most cells left at the floor.
const MAX_TIGHT: usize = 4096;
/// The most spans of one walk.
const MAX_SPANS: usize = 4096;
/// The most branches traced.
const MAX_BRANCHES: usize = 256;
/// The size, a share of the box's diagonal, a cell is not cut below: a gap
/// of [`EXACT`] parts two surfaces over a few hundred times this.
const FLOOR: f64 = 2e-8;
/// The size, a share of the box's diagonal, below which a cut cell says the
/// surfaces all but touch.
const NEARLY: f64 = 1e-4;
/// How far past the box a branch is walked, a share of its diagonal; a kept
/// cell that reaches the box lies within it.
const MARGIN: f64 = 0.02;
/// The least width, a share of its length, of the strip a curve is looked for
/// in beside a cell's edge.
const STRIP: f64 = 1e-6;

/// What two surfaces have in common inside a box.
#[derive(Clone, Debug, Default)]
pub struct Found {
    /// The branches, closed or running out of the box.
    pub branches: Vec<SolvedBranch>,
    /// The points where the surfaces touch and no branch passes.
    pub touching: Vec<Point3>,
    /// The points where the surfaces are tangent and two branches cross: the
    /// arms end within [`tol::BAND`] of them.
    pub nodes: Vec<Point3>,
    /// Whether they come so near touching somewhere that a caller should check
    /// what it makes of them.
    pub near: bool,
}

/// `φ = f ∘ S` at the middle of a cell, with bounds over all of it.
struct Reading {
    value: f64,
    /// `φ_u`, `φ_v`.
    slope: [f64; 2],
    /// Bounds of `φ_uu`, `φ_uv`, `φ_vv`.
    curl: [f64; 3],
}

struct Search<'a> {
    patch: &'a dyn Patch,
    other: &'a dyn Carrier,
    /// The larger of the two surfaces' sizes.
    size: f64,
}

/// A point where `φ` vanishes on a cell's edge, and its image on the map.
type Root = (Point3, Vector2, Vector2);

/// What tight cells hold.
enum Tangency {
    /// The surfaces touch at this point alone.
    Touch(Point3),
    /// Two branches cross at it.
    Node(Point3),
}

/// What a search finds.
#[derive(Default)]
struct Searched {
    /// The roots that reach every branch.
    roots: Vec<Root>,
    touching: Vec<Point3>,
    nodes: Vec<Point3>,
    /// Whether the surfaces all but touch somewhere.
    near: bool,
}

impl Search<'_> {
    /// `φ` over a cell whose middle is `s` and whose image keeps within `r` of
    /// it; `None` where the other surface has no bound there.
    fn read(
        &self,
        jet: &(Point3, Vector3, Vector3),
        r: f64,
        reach: &Reach,
        near: Vector2,
    ) -> Option<(Reading, Vector2)> {
        let (s, su, sv) = jet;
        let h = self.other.bend(*s, r, near)?;
        let l = self.other.local(*s, near)?;
        // The gradient turns by at most `h·r` over the ball.
        let g = l.grad.magnitude() + h * r;
        Some((
            Reading {
                value: l.value,
                slope: [l.grad.dot(su), l.grad.dot(sv)],
                curl: [
                    h * reach.su * reach.su + g * reach.suu,
                    h * reach.su * reach.sv + g * reach.suv,
                    h * reach.sv * reach.sv + g * reach.svv,
                ],
            },
            l.uv,
        ))
    }

    /// `φ` and its derivative along `u` or `v` at a point.
    fn edge(
        &self,
        uv: Vector2,
        along_u: bool,
        near: Vector2,
    ) -> Option<(f64, f64, Point3, Vector2)> {
        let (s, su, sv) = self.patch.jet(uv);
        let l = self.other.local(s, near)?;
        let d = l.grad.dot(if along_u { &su } else { &sv });
        (l.value.is_finite() && d.is_finite()).then_some((l.value, d, s, l.uv))
    }

    /// The roots of `φ` along one edge of a kept cell, `curl` bounding its
    /// second derivative along it and `speed` how fast its point moves.
    fn roots(
        &self,
        at: &dyn Fn(f64) -> Vector2,
        along_u: bool,
        range: (f64, f64),
        (curl, speed): (f64, f64),
        near: Vector2,
        out: &mut Vec<Root>,
    ) -> Option<()> {
        let mut stack = vec![range];
        while let Some((t0, t1)) = stack.pop() {
            let (m, w) = (0.5 * (t0 + t1), 0.5 * (t1 - t0));
            let (v, d, s, uv) = self.edge(at(m), along_u, near)?;
            if v.abs() > d.abs() * w + 0.5 * curl * w * w {
                continue;
            }
            if d.abs() > curl * w {
                // Monotone: one root where the ends' signs part, else none.
                let ends = [t0, t1].map(|t| self.edge(at(t), along_u, near).map(|e| e.0));
                let [Some(v0), Some(v1)] = ends else {
                    return None;
                };
                if v0 != 0.0 && v1 != 0.0 && (v0 > 0.0) == (v1 > 0.0) {
                    continue;
                }
                out.push(self.settle(at, along_u, (t0, t1), v1 > v0, near)?);
            } else if let Some(root) = self.beside(at(m), along_u, w, (v, d, curl), uv) {
                out.push(root);
            } else if w * speed <= rounding(s, self.size) {
                out.push((s, at(m), uv));
            } else {
                stack.push((t0, m));
                stack.push((m, t1));
            }
        }
        Some(())
    }

    /// A point of the one curve an edge's stretch, `w` either way of `mid`,
    /// runs beside; `None` where there may be more than one, or none.
    ///
    /// With `|φ| ≤ most` on the stretch and `φ` changing across it at least at
    /// a rate `m` all over the strip `x` either way of it, `most ≤ m·x` gives
    /// `φ = 0` exactly one point on every line across the strip: one curve,
    /// which holds every root on the stretch, were `φ` zero all along it.
    fn beside(
        &self,
        mid: Vector2,
        along_u: bool,
        w: f64,
        (v, d, curl): (f64, f64, f64),
        near: Vector2,
    ) -> Option<Root> {
        let jet = self.patch.jet(mid);
        let l = self.other.local(jet.0, near)?;
        let (su, sv) = (jet.1.magnitude(), jet.2.magnitude());
        let (rate, scale) = if along_u {
            (l.grad.dot(&jet.2).abs(), su / sv)
        } else {
            (l.grad.dot(&jet.1).abs(), sv / su)
        };
        let most = v.abs() + d.abs() * w + 0.5 * curl * w * w;
        // Twice what the rate at the middle asks for, and never no width.
        let x = (2.0 * most / rate).max(STRIP * w * scale);
        if !(x > 0.0 && x.is_finite()) {
            return None;
        }
        let (hu, hv) = if along_u { (w, x) } else { (x, w) };
        let strip = Cell {
            u: (mid.x - hu, mid.x + hu),
            v: (mid.y - hv, mid.y + hv),
        };
        let reach = self.patch.reach(&strip);
        let (r, _) = self.read(&jet, reach.su * hu + reach.sv * hv, &reach, near)?;
        let [muu, muv, mvv] = r.curl;
        let least = if along_u {
            rate - (muv * hu + mvv * hv)
        } else {
            rate - (muu * hu + muv * hv)
        };
        // Not a number is no proof.
        if !(least > 0.0 && most <= least * x) {
            return None;
        }
        let (at, c): (Box<dyn Fn(f64) -> Vector2>, f64) = if along_u {
            (Box::new(move |t| Vector2::new(mid.x, t)), mid.y)
        } else {
            (Box::new(move |t| Vector2::new(t, mid.y)), mid.x)
        };
        let rising = r.slope[usize::from(along_u)] > 0.0;
        self.settle(at.as_ref(), !along_u, (c - x, c + x), rising, near)
    }

    /// The root of `φ` between `a` and `b`, where it is monotone: Newton's
    /// method held to the bracket.
    fn settle(
        &self,
        at: &dyn Fn(f64) -> Vector2,
        along_u: bool,
        (mut a, mut b): (f64, f64),
        rising: bool,
        near: Vector2,
    ) -> Option<Root> {
        let mut t = 0.5 * (a + b);
        for _ in 0..80 {
            let (v, d, ..) = self.edge(at(t), along_u, near)?;
            if v == 0.0 {
                break;
            }
            if (v > 0.0) == rising {
                b = t;
            } else {
                a = t;
            }
            let step = t - v / d;
            let next = if step > a && step < b {
                step
            } else {
                0.5 * (a + b)
            };
            let still = (next - t).abs() <= 1e-15 * (1.0 + t.abs());
            t = next;
            if still {
                break;
            }
        }
        let (_, _, s, uv) = self.edge(at(t), along_u, near)?;
        Some((s, at(t), uv))
    }

    /// The four edges' roots of a kept cell.
    fn edges(
        &self,
        c: &Cell,
        reach: &Reach,
        curl: [f64; 3],
        near: Vector2,
        out: &mut Vec<Root>,
    ) -> Option<()> {
        for v in [c.v.0, c.v.1] {
            self.roots(
                &|u| Vector2::new(u, v),
                true,
                c.u,
                (curl[0], reach.su),
                near,
                out,
            )?;
        }
        for u in [c.u.0, c.u.1] {
            self.roots(
                &|v| Vector2::new(u, v),
                false,
                c.v,
                (curl[2], reach.sv),
                near,
                out,
            )?;
        }
        Some(())
    }

    /// The critical point of `φ` near `uv`, with `φ` there, its second
    /// derivatives and the point.
    fn critical(&self, uv: Vector2, near: Vector2) -> Option<(Vector2, f64, [f64; 3], Point3)> {
        let mut z = uv;
        for _ in 0..30 {
            let (s, su, sv) = self.patch.jet(z);
            let l = self.other.local(s, near)?;
            let [suu, suv, svv] = self.patch.second(z);
            let (hu, hv) = (
                self.other.second(s, near, su)?,
                self.other.second(s, near, sv)?,
            );
            let (gu, gv) = (l.grad.dot(&su), l.grad.dot(&sv));
            let h = [
                hu.dot(&su) + l.grad.dot(&suu),
                hu.dot(&sv) + l.grad.dot(&suv),
                hv.dot(&sv) + l.grad.dot(&svv),
            ];
            let det = h[0] * h[2] - h[1] * h[1];
            let (du, dv) = ((h[1] * gv - h[2] * gu) / det, (h[1] * gu - h[0] * gv) / det);
            if !(du.is_finite() && dv.is_finite()) {
                return None;
            }
            z = Vector2::new(z.x + du, z.y + dv);
            if du.abs().max(dv.abs()) <= 1e-13 * (1.0 + z.x.abs().max(z.y.abs())) {
                return Some((z, l.value, h, s));
            }
        }
        None
    }

    /// The touch or the node the tight cells about `first`'s critical point
    /// hold, taken out of `tight`; `None` where neither is proved.
    ///
    /// Over the cells' hull, in `a = su·δu`, `b = sv·δv` with `m = max(|a|, |b|)`
    /// from the critical point: `|φ − φ* − ½Q(a, b)| ≤ K·m³/6` with `K` from the
    /// third derivatives, and `|Q| ≥ λ·m²`. Where `λ > K·m` at the hull's `m`,
    /// `φ − φ*` keeps `Q`'s sign and is at least `λm²/3` in size, so `φ` with
    /// `|φ*| ≤ EXACT` vanishes only within `√(3·EXACT/λ)` of the point where `Q`
    /// has one sign. Where it has both, `φ = φ*` is two arcs that cross at the
    /// point and nothing else in the hull, and `φ = 0` lies `√(2|φ*|/λ)` from them.
    fn tangency(&self, tight: &mut Vec<(Cell, Vector2)>) -> Option<Tangency> {
        let &(first, near) = tight.last()?;
        let (z, value, h, s) = self.critical(first.mid(), near)?;
        if value.abs() > EXACT {
            return None;
        }
        let r0 = self.patch.reach(&first);
        let size = |c: &Cell| {
            let ((hu, hv), m) = (c.half(), c.mid());
            (((m.x - z.x).abs() + hu) * r0.su).max(((m.y - z.y).abs() + hv) * r0.sv)
        };
        let about = 64.0 * (first.half().0 * r0.su + first.half().1 * r0.sv);
        let (held, left): (Vec<_>, Vec<_>) = tight.iter().partition(|(c, _)| size(c) <= about);
        if !held.iter().any(|(c, _)| *c == first) {
            return None;
        }
        let m = held.iter().map(|(c, _)| size(c)).fold(0.0, f64::max);
        let hull = Cell {
            u: (z.x - m / r0.su, z.x + m / r0.su),
            v: (z.y - m / r0.sv, z.y + m / r0.sv),
        };
        let r = self.patch.reach(&hull);
        let (su, sv) = (r.su / r0.su, r.sv / r0.sv);
        let ball = (su + sv) * m;
        let bend = self.other.bend(s, ball, near)?;
        let twist = self.other.twist(s, ball, near)?;
        let l1 = su + sv;
        let l2 = r.suu / (r0.su * r0.su) + 2.0 * r.suv / (r0.su * r0.sv) + r.svv / (r0.sv * r0.sv);
        let l3 = self.patch.third(&hull)? * (1.0 / r0.su + 1.0 / r0.sv).powi(3);
        let k = twist * l1.powi(3) + 3.0 * bend * l1 * l2 + (1.0 + bend * ball) * l3;
        let q = [
            h[0] / (r0.su * r0.su),
            h[1] / (r0.su * r0.sv),
            h[2] / (r0.sv * r0.sv),
        ];
        let (half, det) = (0.5 * (q[0] + q[2]), q[0] * q[2] - q[1] * q[1]);
        let least = det.abs() / (half.abs() + (half * half - det).max(0.0).sqrt());
        if !(det != 0.0 && least > k * m) {
            return None;
        }
        let found = if det > 0.0 {
            Tangency::Touch(s)
        } else if (2.0 * value.abs() / least).sqrt() <= tol::BAND {
            Tangency::Node(s)
        } else {
            return None;
        };
        *tight = left;
        Some(found)
    }

    /// Searches the box from `lo` to `hi`.
    fn run(&self, lo: Point3, hi: Point3) -> Result<Searched> {
        let diag = (hi - lo).magnitude();
        let (floor, margin) = (FLOOR * diag, MARGIN * diag);
        let start = Vector2::ZERO;
        let mut stack: Vec<(Cell, Vector2)> = self
            .patch
            .cells(lo, hi)
            .into_iter()
            .map(|c| (c, start))
            .collect();
        let (mut roots, mut tight, mut near) = (Vec::new(), Vec::new(), false);
        let mut seen = 0usize;
        while let Some((c, guess)) = stack.pop() {
            seen += 1;
            if seen > MAX_CELLS {
                return Err(GeneralSsiError::MarchBudget {
                    what: "cells",
                    limit: MAX_CELLS,
                });
            }
            let mid = c.mid();
            let jet = self.patch.jet(mid);
            let reach = self.patch.reach(&c);
            let (hu, hv) = c.half();
            let (ru, rv) = (reach.su * hu, reach.sv * hv);
            let r = ru + rv;
            let s = jet.0;
            let past = (lo.x - s.x)
                .max(s.x - hi.x)
                .max(lo.y - s.y)
                .max(s.y - hi.y)
                .max((lo.z - s.z).max(s.z - hi.z));
            if past > r || self.other.clear(s, r, guess) {
                continue;
            }
            let read = self.read(&jet, r, &reach, guess);
            let mut next = guess;
            if let Some((p, uv)) = read {
                next = uv;
                let [fu, fv] = p.slope;
                let [muu, muv, mvv] = p.curl;
                let first = fu.abs() * hu + fv.abs() * hv;
                let rest = 0.5 * (muu * hu * hu + 2.0 * muv * hu * hv + mvv * hv * hv);
                if p.value.abs() > first + rest {
                    continue;
                }
                // How far φ_u and φ_v stray from the middle's.
                let (wu, wv) = (muu * hu + muv * hv, muv * hu + mvv * hv);
                let (du, dv) = (fu / (reach.su * reach.su), fv / (reach.sv * reach.sv));
                let rises = fu.abs() > wu
                    || fv.abs() > wv
                    || fu * du + fv * dv > du.abs() * wu + dv.abs() * wv;
                if rises && 2.0 * r + past.max(0.0) <= margin.max(-past) {
                    self.edges(&c, &reach, p.curl, uv, &mut roots)
                        .ok_or(UNREAD)?;
                    continue;
                }
                near |= !rises && r <= NEARLY * diag;
            }
            if r <= floor {
                tight.push((c, next));
                if tight.len() > MAX_TIGHT {
                    return Err(TANGENT);
                }
                continue;
            }
            let (cut_u, cut_v) = (ru >= 0.5 * rv, rv >= 0.5 * ru);
            let parts = |(a, b): (f64, f64), cut: bool| {
                let m = 0.5 * (a + b);
                if cut {
                    vec![(a, m), (m, b)]
                } else {
                    vec![(a, b)]
                }
            };
            for u in parts(c.u, cut_u) {
                stack.extend(parts(c.v, cut_v).into_iter().map(|v| (Cell { u, v }, next)));
            }
        }
        let (mut touching, mut nodes): (Vec<Point3>, Vec<Point3>) = (Vec::new(), Vec::new());
        while !tight.is_empty() {
            let (known, p) = match self.tangency(&mut tight).ok_or(TANGENT)? {
                Tangency::Touch(p) => (&mut touching, p),
                Tangency::Node(p) => (&mut nodes, p),
            };
            // One on the map's seam is held by cells on both its sides.
            if known.iter().all(|q| q.distance(&p) > tol::LINEAR) {
                known.push(p);
            }
        }
        near |= !(touching.is_empty() && nodes.is_empty());
        Ok(Searched {
            roots,
            touching,
            nodes,
            near,
        })
    }
}

const UNREAD: GeneralSsiError =
    GeneralSsiError::Unproved("a surface could not be read beside the other");
const TANGENT: GeneralSsiError =
    GeneralSsiError::Unproved("the surfaces are tangent where no single touching point is proved");
const LOST: GeneralSsiError = GeneralSsiError::Unproved("no span of a branch could be proved");

/// The point of both surfaces nearest `p`, by Newton's method along their
/// normals, no further off than `reach`.
fn land(pair: &Pair, p: Point3, mut uv: [Vector2; 2], reach: f64) -> Option<Station> {
    let mut x = p;
    for _ in 0..16 {
        let (v, g, next) = both(pair, x, uv)?;
        let run = g[0].cross(&g[1]);
        let step = step_across(v, g, run * (1.0 / run.magnitude()))?;
        x += step;
        uv = next;
        if x.distance(&p) > reach {
            return None;
        }
        // The step is rounding over the sine the surfaces cross at.
        if step.magnitude() * run.magnitude() <= rounding(x, size(pair)) {
            return Station::at(pair, x, uv, None);
        }
    }
    None
}

/// The point of both surfaces in the plane across the station's tangent a
/// length `h` on.
fn ahead(pair: &Pair, from: &Station, h: f64) -> Option<Station> {
    let mut x = from.at + from.along * h;
    let mut uv = from.uv;
    for _ in 0..12 {
        let (v, g, next) = both(pair, x, uv)?;
        let step = step_across(v, g, from.along)?;
        x += step;
        uv = next;
        if x.distance(&from.at) > 2.0 * h {
            return None;
        }
        let sine = g[0].cross(&g[1]).magnitude();
        if step.magnitude() * sine <= rounding(x, size(pair)) {
            return Station::at(pair, x, uv, Some(from.along));
        }
    }
    None
}

/// A branch walked from a station: the stations after it, the span to each,
/// and whether the last span closes on it. It ends at a node.
fn walk(
    pair: &Pair,
    from: &Station,
    (lo, hi): (Point3, Point3),
    nodes: &[Point3],
) -> Result<(Vec<Station>, Vec<Span>, bool)> {
    let diag = (hi - lo).magnitude();
    let least = FLOOR * 1e-2 * diag;
    let bend = [0, 1]
        .into_iter()
        .filter_map(|k: usize| pair.get(k)?.bend(from.at, 0.0, from.uv[k]))
        .fold(0.0, f64::max);
    let most = 0.25 * diag;
    let mut h = most.min(0.6 / bend);
    let (mut stations, mut spans): (Vec<Station>, Vec<Span>) = (Vec::new(), Vec::new());
    let mut p = *from;
    while spans.len() < MAX_SPANS {
        let mut found = None;
        while h >= least {
            if let Some(q) = ahead(pair, &p, h) {
                if let Some(s) = prove(pair, &p, &q) {
                    found = Some((q, s));
                    break;
                }
            }
            h *= 0.6;
        }
        let at_node = |p: Point3, near: f64| nodes.iter().any(|n| n.distance(&p) <= near);
        let Some((q, span)) = found else {
            if at_node(p.at, tol::BAND) {
                return Ok((stations, spans, false));
            }
            // Close by a node rounding hides where the branch is, and the way there is
            // straight: from the last station that is far enough off to be sure of.
            for i in (0..=stations.len()).rev() {
                let p = if i == 0 { *from } else { stations[i - 1] };
                let rest = nodes.iter().map(|n| *n - p.at);
                let ahead = rest.filter(|w| w.dot(&p.along) > 0.0);
                let Some(w) = ahead.min_by(|a, b| a.magnitude().total_cmp(&b.magnitude())) else {
                    break;
                };
                // Short of it: there the branch has no tangent.
                let at = p.at + w * (1.0 - 0.25 * tol::BAND / w.magnitude());
                let q = Station::at(pair, at, p.uv, Some(p.along));
                if let Some((q, span)) = q.and_then(|q| Some((q, join(pair, &p, &q)?))) {
                    stations.truncate(i);
                    spans.truncate(i);
                    stations.push(q);
                    spans.push(span);
                    return Ok((stations, spans, false));
                }
                if w.magnitude() > MARGIN * diag {
                    break;
                }
            }
            return Err(LOST);
        };
        // Back at the start: inside this span's tube, or just past its end.
        let back = from.at - p.at;
        let round = spans.len() >= 2
            && back.dot(&span.dir) > 0.0
            && (span.holds(pair, &p, from.at).is_some()
                || q.at.distance(&from.at) <= 0.25 * span.chord);
        if round {
            if let Some(last) = prove(pair, &p, from) {
                spans.push(last);
                return Ok((stations, spans, true));
            }
            if span.holds(pair, &p, from.at).is_some() {
                // On this branch, and a shorter span will reach it.
                h = 0.5 * span.chord;
                if h < least {
                    return Err(GeneralSsiError::Unproved(
                        "a branch comes back beside its start",
                    ));
                }
                continue;
            }
        }
        spans.push(span);
        stations.push(q);
        p = q;
        let out = q.at.x < lo.x
            || q.at.y < lo.y
            || q.at.z < lo.z
            || q.at.x > hi.x
            || q.at.y > hi.y
            || q.at.z > hi.z;
        let held = pair.iter().zip(q.uv).all(|(c, uv)| c.holds(uv));
        if out || !held || at_node(q.at, tol::LINEAR) {
            return Ok((stations, spans, false));
        }
        h = (h * 1.5).min(most);
    }
    Err(GeneralSsiError::MarchBudget {
        what: "spans of one branch",
        limit: MAX_SPANS,
    })
}

/// The whole branch through a station.
fn trace(
    pair: &Pair,
    from: Station,
    bounds: (Point3, Point3),
    nodes: &[Point3],
) -> Result<SolvedBranch> {
    let (after, spans, closed) = walk(pair, &from, bounds, nodes)?;
    let (stations, spans) = if closed {
        (std::iter::once(from).chain(after).collect(), spans)
    } else {
        let turned = |s: &Station| Station {
            along: -s.along,
            ..*s
        };
        let (before, back, met) = walk(pair, &turned(&from), bounds, nodes)?;
        if met {
            return Err(GeneralSsiError::Unproved(
                "a branch closes one way round and not the other",
            ));
        }
        let mut stations: Vec<Station> = before.iter().rev().map(turned).collect();
        stations.push(from);
        stations.extend(after);
        let mut all: Vec<Span> = back
            .iter()
            .rev()
            .map(|s| Span { dir: -s.dir, ..*s })
            .collect();
        all.extend(spans);
        (stations, all)
    };
    let whole = SolvedBranch::new(pair.clone(), stations, spans, closed);
    whole.ok_or(GeneralSsiError::Unproved("a branch has no span"))
}

/// The intersection of `a` and `b` inside the box from `lo` to `hi`, `patch`
/// the map of `a`: every branch, proved, and every touch, proved; anything
/// else is refused ([`GeneralSsiError::Unproved`]).
pub fn intersect_carriers(
    patch: &dyn Patch,
    a: &Arc<dyn Carrier>,
    b: &Arc<dyn Carrier>,
    lo: Point3,
    hi: Point3,
) -> Result<Found> {
    if !(lo.x <= hi.x && lo.y <= hi.y && lo.z <= hi.z) {
        return Ok(Found::default());
    }
    if !(lo.is_finite() && hi.is_finite()) {
        return Err(GeneralSsiError::Unbounded);
    }
    let pair: Pair = [a.clone(), b.clone()];
    let search = Search {
        patch,
        other: b.as_ref(),
        size: size(&pair),
    };
    let Searched {
        mut roots,
        touching,
        nodes,
        near,
    } = search.run(lo, hi)?;
    let diag = (hi - lo).magnitude();
    let grown = Vector3::new(1.0, 1.0, 1.0) * (MARGIN * diag);
    let bounds = (lo - grown, hi + grown);
    let mut branches: Vec<SolvedBranch> = Vec::new();
    // Beside a node rounding hides where a branch is, and none can be walked from there:
    // it is, from the point on it farthest off.
    let far = |p: &Point3| {
        let all = nodes.iter().map(|n| n.distance(p));
        all.fold(f64::INFINITY, f64::min)
    };
    roots.sort_by(|a, b| far(&b.0).total_cmp(&far(&a.0)));
    for (p, uv_a, uv_b) in roots {
        // Each arm of a node has others farther out.
        if nodes.iter().any(|n| n.distance(&p) <= tol::BAND) {
            continue;
        }
        let from = land(&pair, p, [uv_a, uv_b], MARGIN * diag);
        let from = from.ok_or(GeneralSsiError::Unproved(
            "a point found on both surfaces leads to no branch",
        ))?;
        if branches.iter().any(|b| b.holds(from.at)) {
            continue;
        }
        if branches.len() >= MAX_BRANCHES {
            return Err(GeneralSsiError::MarchBudget {
                what: "branches",
                limit: MAX_BRANCHES,
            });
        }
        branches.push(trace(&pair, from, bounds, &nodes)?);
    }
    Ok(Found {
        branches,
        touching,
        nodes,
        near,
    })
}

/// [`intersect_carriers`] for two of the five kinds: the one whose map has
/// no point where it folds (a torus, then a cylinder, a plane) is searched.
pub(crate) fn intersect(
    a: &AnalyticSurface,
    b: &AnalyticSurface,
    lo: Point3,
    hi: Point3,
) -> Result<Found> {
    if [a, b].iter().any(|s| {
        matches!(
            s,
            AnalyticSurface::Revolved { .. } | AnalyticSurface::Helicoid { .. }
        )
    }) {
        return Err(GeneralSsiError::NoClosedForm {
            a: a.kind(),
            b: b.kind(),
        });
    }
    let rank = |s: &AnalyticSurface| match s {
        AnalyticSurface::Torus { major, minor, .. } if major > minor => 0,
        AnalyticSurface::Cylinder { .. } => 1,
        AnalyticSurface::Plane { .. } => 2,
        AnalyticSurface::Cone { .. } => 3,
        _ => 4,
    };
    let (a, b) = if rank(b) < rank(a) { (b, a) } else { (a, b) };
    let (ca, cb): (Arc<dyn Carrier>, Arc<dyn Carrier>) = (Arc::new(*a), Arc::new(*b));
    intersect_carriers(a, &ca, &cb, lo, hi)
}

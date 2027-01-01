//! A freeform patch as a solved curve asks a surface ([`super::carrier`]): a
//! tensor-product rational spline, held as its Bezier pieces, that gives its
//! signed distance near a point, its map with exact derivatives, and bounds
//! of both that hold everywhere in a ball or a cell.
//!
//! **Where the bounds come from.** On a piece, `S = N/w` with `N` and `w`
//! polynomial in Bernstein form. A polynomial lies in the hull of its
//! coefficients, and so do its derivatives, whose coefficients are differences
//! of its own (Piegl & Tiller 1997, §3.3), and its restriction to any
//! rectangle, whose coefficients de Casteljau's steps give. With `c` a fixed
//! point and `A = N − c·w`:
//!
//! `S − c = A/w`, `S_u = (A_u − w_u (S − c))/w`,
//! `S_uv = (A_uv − w_u S_v − w_v S_u − w_uv (S − c))/w`,
//!
//! so upper bounds of the coefficients of `A`, `w` and their derivatives, and
//! a lower bound of `w`, bound every derivative of `S`. `c` is taken on the
//! piece, which keeps `S − c` small. The second derivatives do not cancel in
//! that sum as they do in the surface, so it is not close however small the
//! cell; there each is bounded by its value in the middle and what the third,
//! bounded the same way, can add to it on the way to the cell's ends. No
//! bound is read off samples.
//!
//! **The signed distance.** At a point `p` with foot `S(u, v)`, normal `n` and
//! `f = (p − S)·n`: `∇f = n`, and with `G` and `L` the first and second
//! fundamental forms a step `d` of `p` moves the foot by the `δ` of
//! `(G − f L) δ = (S_u·d, S_v·d)` and turns `n` by `−(S_u, S_v) G⁻¹ L δ`.

// Reason: coefficients are indexed by the degrees the piece was checked
// against when it was read (`(pu + 1)(pv + 1)` of them).
#![allow(clippy::indexing_slicing)]

use std::sync::Arc;

use super::carrier::{Carrier, Cell, Local, Patch, Reach};
use super::surface::unit;
use super::tol;
use crate::math::nurbs::NurbsSurface;
use crate::math::{Matrix4, Point3, Vector2, Vector3};

#[path = "sheet_ray.rs"]
mod ray;

/// What rounding may take off a bound, relative to it.
const SAFE: f64 = 1.0 + 1e-9;
/// Newton steps to a foot.
const STEPS: usize = 24;
/// How far past its rectangle, in parts of its sides, a patch is carried on by
/// its end pieces.
const PAST: f64 = 0.05;
/// How often a rectangle is doubled before a ball's bend is given up.
const GROWTHS: usize = 8;
/// How often a piece is halved to show that it stands off a ball.
const HALVINGS: usize = 8;

/// A tensor-product polynomial of four components in Bernstein form over the
/// unit square: `(x·w, y·w, z·w, w)`, or a derivative of them.
#[derive(Clone, Debug)]
struct Net {
    p: usize,
    q: usize,
    /// `at[i·(q + 1) + j]` belongs to `B_i(s) B_j(t)`.
    at: Vec<[f64; 4]>,
}

fn mix(a: &[f64; 4], b: &[f64; 4], x: f64) -> [f64; 4] {
    std::array::from_fn(|k| (1.0 - x) * a[k] + x * b[k])
}

/// De Casteljau's steps on `n` coefficients at `x`, in place; with `upper` the
/// coefficients of the part over `[x, 1]` are left, without it of `[0, x]`.
/// `x` may lie outside `[0, 1]`: the part is then the polynomial carried on.
fn cut(c: &mut [[f64; 4]], x: f64, upper: bool) {
    let n = c.len();
    for r in 1..n {
        if upper {
            for i in 0..n - r {
                c[i] = mix(&c[i], &c[i + 1], x);
            }
        } else {
            for i in (r..n).rev() {
                c[i] = mix(&c[i - 1], &c[i], x);
            }
        }
    }
}

/// The coefficients over `[a, b]` of a polynomial given over `[0, 1]`. The end
/// that leaves the longer part is cut first, so that no step divides by a
/// short one.
fn restrict(c: &mut [[f64; 4]], a: f64, b: f64) {
    let steps = if b.abs() >= (1.0 - a).abs() {
        [(b, false), (a / b, true)]
    } else {
        [(a, true), ((b - a) / (1.0 - a), false)]
    };
    for (x, upper) in steps {
        if x != if upper { 0.0 } else { 1.0 } {
            cut(c, x, upper);
        }
    }
}

impl Net {
    fn value(&self, s: f64, t: f64) -> [f64; 4] {
        // A foot is a few hundred of these: none of them asks for memory
        // unless its degree is past any in use.
        const HELD: usize = 16;
        let (p, q) = (self.p + 1, self.q + 1);
        if p <= HELD && q <= HELD {
            let (mut rows, mut row) = ([[0.0; 4]; HELD], [[0.0; 4]; HELD]);
            self.value_in((s, t), &mut rows[..p], &mut row[..q])
        } else {
            self.value_in((s, t), &mut vec![[0.0; 4]; p], &mut vec![[0.0; 4]; q])
        }
    }

    /// [`Self::value`], worked out in `rows` and `row`.
    fn value_in(
        &self,
        (s, t): (f64, f64),
        rows: &mut [[f64; 4]],
        row: &mut [[f64; 4]],
    ) -> [f64; 4] {
        for (held, own) in rows.iter_mut().zip(self.at.chunks_exact(row.len())) {
            row.copy_from_slice(own);
            cut(row, t, true);
            *held = row[0];
        }
        cut(rows, s, true);
        rows[0]
    }

    /// The derivative by the first variable (`along`) or the second, for a
    /// piece `len` long in it.
    fn slope(&self, along: bool, len: f64) -> Net {
        let (p, q) = (self.p, self.q);
        let get = |i: usize, j: usize| &self.at[i * (q + 1) + j];
        let n = if along { p } else { q };
        if n == 0 {
            return Net {
                p,
                q,
                at: vec![[0.0; 4]; self.at.len()],
            };
        }
        let k = n as f64 / len;
        let (p2, q2) = if along { (p - 1, q) } else { (p, q - 1) };
        let mut at = Vec::with_capacity((p2 + 1) * (q2 + 1));
        for i in 0..=p2 {
            for j in 0..=q2 {
                let a = get(i, j);
                let b = if along { get(i + 1, j) } else { get(i, j + 1) };
                at.push(std::array::from_fn(|c| k * (b[c] - a[c])));
            }
        }
        Net { p: p2, q: q2, at }
    }

    /// The same polynomial over the rectangle `s`, `t`.
    fn part(&self, s: (f64, f64), t: (f64, f64)) -> Net {
        let q = self.q + 1;
        let mut at = self.at.clone();
        for row in at.chunks_mut(q) {
            restrict(row, t.0, t.1);
        }
        let mut column = vec![[0.0; 4]; self.p + 1];
        for j in 0..q {
            for i in 0..=self.p {
                column[i] = at[i * q + j];
            }
            restrict(&mut column, s.0, s.1);
            for i in 0..=self.p {
                at[i * q + j] = column[i];
            }
        }
        Net {
            p: self.p,
            q: self.q,
            at,
        }
    }

    /// The largest `|(x, y, z) − c·w|` of its coefficients.
    fn off(&self, c: Point3) -> f64 {
        self.at
            .iter()
            .map(|h| {
                Vector3::new(h[0] - c.x * h[3], h[1] - c.y * h[3], h[2] - c.z * h[3]).magnitude()
            })
            .fold(0.0, f64::max)
    }

    /// The largest size of its weights.
    fn heavy(&self) -> f64 {
        self.at.iter().map(|h| h[3].abs()).fold(0.0, f64::max)
    }

    /// The control points along one of its sides, across `s` or `t`.
    fn side(&self, across_s: bool, last: bool) -> Vec<Point3> {
        let at = |i: usize, j: usize| {
            let h = &self.at[i * (self.q + 1) + j];
            Point3::new(h[0] / h[3], h[1] / h[3], h[2] / h[3])
        };
        if across_s {
            let i = if last { self.p } else { 0 };
            (0..=self.q).map(|j| at(i, j)).collect()
        } else {
            let j = if last { self.q } else { 0 };
            (0..=self.p).map(|i| at(i, j)).collect()
        }
    }

    /// The box of its control points; `None` where a weight is not positive.
    fn hull(&self) -> Option<(Point3, Point3)> {
        let mut lo = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut hi = Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for h in &self.at {
            if !(h[3] > 0.0) {
                return None;
            }
            let p = Point3::new(h[0] / h[3], h[1] / h[3], h[2] / h[3]);
            lo = lo.min(&p);
            hi = hi.max(&p);
        }
        Some((lo, hi))
    }
}

/// One polynomial piece: its rectangle, its net, and its derivatives' nets by
/// the surface's own parameters.
#[derive(Clone, Debug)]
struct Piece {
    cell: Cell,
    net: Net,
    nu: Net,
    nv: Net,
    nuu: Net,
    nuv: Net,
    nvv: Net,
    /// By `u` three times, twice, once and never, the rest by `v`.
    thirds: [Net; 4],
}

impl Piece {
    fn new(cell: Cell, net: Net) -> Piece {
        let (lu, lv) = (cell.u.1 - cell.u.0, cell.v.1 - cell.v.0);
        let (nu, nv) = (net.slope(true, lu), net.slope(false, lv));
        let (nuu, nvv) = (nu.slope(true, lu), nv.slope(false, lv));
        Piece {
            thirds: [
                nuu.slope(true, lu),
                nuu.slope(false, lv),
                nvv.slope(true, lu),
                nvv.slope(false, lv),
            ],
            nuv: nu.slope(false, lv),
            nuu,
            nvv,
            cell,
            net,
            nu,
            nv,
        }
    }

    fn local(&self, uv: Vector2) -> (f64, f64) {
        let c = &self.cell;
        (
            (uv.x - c.u.0) / (c.u.1 - c.u.0),
            (uv.y - c.v.0) / (c.v.1 - c.v.0),
        )
    }

    /// The point and its derivatives to the second.
    fn jet(&self, uv: Vector2) -> Jet {
        let (s, t) = self.local(uv);
        let h = self.net.value(s, t);
        let w = h[3];
        let v = |h: &[f64; 4]| Vector3::new(h[0], h[1], h[2]);
        let at = v(&h) / w;
        let (hu, hv) = (self.nu.value(s, t), self.nv.value(s, t));
        let du = (v(&hu) - at * hu[3]) / w;
        let dv = (v(&hv) - at * hv[3]) / w;
        let (huu, huv, hvv) = (
            self.nuu.value(s, t),
            self.nuv.value(s, t),
            self.nvv.value(s, t),
        );
        Jet {
            at: Point3::new(at.x, at.y, at.z),
            du,
            dv,
            duu: (v(&huu) - du * (2.0 * hu[3]) - at * huu[3]) / w,
            duv: (v(&huv) - dv * hu[3] - du * hv[3] - at * huv[3]) / w,
            dvv: (v(&hvv) - dv * (2.0 * hv[3]) - at * hvv[3]) / w,
        }
    }

    /// Bounds of the derivatives over a rectangle, the last of every third
    /// one; the rectangle may reach past the piece's own. `None` where a
    /// weight there is not positive.
    fn reach(&self, cell: &Cell) -> Option<(Reach, f64)> {
        let (a, b) = (
            self.local(Vector2::new(cell.u.0, cell.v.0)),
            self.local(Vector2::new(cell.u.1, cell.v.1)),
        );
        let part = |n: &Net| n.part((a.0, b.0), (a.1, b.1));
        let net = part(&self.net);
        let light = net.at.iter().map(|h| h[3]).fold(f64::INFINITY, f64::min);
        if !(light > 0.0) {
            return None;
        }
        let k = SAFE / light;
        let mid = self.jet(cell.mid());
        let c = mid.at;
        let out = net.off(c) * k;
        // A derivative's own share, `|A_x| + |w_x| |S − c|`, and `|w_x|`.
        let own = |n: &Net| {
            let n = part(n);
            let w = n.heavy();
            (n.off(c) + w * out, w)
        };
        let ((au, wu), (av, wv)) = (own(&self.nu), own(&self.nv));
        let (su, sv) = (au * k, av * k);
        let ((auu, wuu), (auv, wuv), (avv, wvv)) = (own(&self.nuu), own(&self.nuv), own(&self.nvv));
        let suu = (auu + 2.0 * wu * su) * k;
        let suv = (auv + wu * sv + wv * su) * k;
        let svv = (avv + 2.0 * wv * sv) * k;
        let [a3, a21, a12, a03] = &self.thirds;
        let (suuu, suuv, suvv, svvv) = (
            (own(a3).0 + 3.0 * (wu * suu + wuu * su)) * k,
            (own(a21).0 + 2.0 * (wu * suv + wuv * su) + wv * suu + wuu * sv) * k,
            (own(a12).0 + 2.0 * (wv * suv + wuv * sv) + wu * svv + wvv * su) * k,
            (own(a03).0 + 3.0 * (wv * svv + wvv * sv)) * k,
        );
        let (hu, hv) = (0.5 * (cell.u.1 - cell.u.0), 0.5 * (cell.v.1 - cell.v.0));
        let close = |at: Vector3, tu: f64, tv: f64| (at.magnitude() + tu * hu + tv * hv) * SAFE;
        let r = Reach {
            su,
            sv,
            suu: suu.min(close(mid.duu, suuu, suuv)),
            suv: suv.min(close(mid.duv, suuv, suvv)),
            svv: svv.min(close(mid.dvv, suvv, svvv)),
        };
        [r.su, r.sv, r.suu, r.suv, r.svv]
            .iter()
            .all(|x| x.is_finite())
            .then_some((r, suuu.max(suuv).max(suvv).max(svvv)))
    }
}

/// A point of the patch and its derivatives.
#[derive(Clone, Copy, Debug)]
struct Jet {
    at: Point3,
    du: Vector3,
    dv: Vector3,
    duu: Vector3,
    duv: Vector3,
    dvv: Vector3,
}

/// Solves the symmetric `[[a, b], [b, c]] x = r`.
fn solve(a: f64, b: f64, c: f64, r: (f64, f64)) -> Option<(f64, f64)> {
    let det = a * c - b * b;
    let size = (a.abs() + b.abs()) * (c.abs() + b.abs());
    (det.is_finite() && det.abs() > 1e-14 * size)
        .then(|| ((c * r.0 - b * r.1) / det, (a * r.1 - b * r.0) / det))
}

/// The least stretch of a map with the derivatives `a`, `b`: its smaller
/// singular value.
fn least(a: Vector3, b: Vector3) -> f64 {
    let (e, f, g) = (a.dot(&a), a.dot(&b), b.dot(&b));
    let (sum, area) = (e + g, a.cross(&b).magnitude());
    let root = ((e - g) * (e - g) + 4.0 * f * f).sqrt();
    // The product of the two singular values over the larger one.
    let big = (0.5 * (sum + root)).sqrt();
    if big > 0.0 {
        area / big
    } else {
        0.0
    }
}

/// Why a spline surface is not one a proof can lean on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flaw {
    /// Its pieces do not tile a rectangle, or a control point is not finite.
    Shape,
    /// A weight is not positive.
    Weight,
    /// Two pieces do not meet in one tangent plane at one speed.
    Crease,
}

/// A freeform patch.
#[derive(Clone, Debug)]
pub struct Sheet {
    /// The pieces, those of one `u` interval together.
    pieces: Vec<Piece>,
    /// The parameters the pieces meet at, ends included.
    us: Vec<f64>,
    vs: Vec<f64>,
    /// Whether the second derivatives carry on across every seam too. Where
    /// they jump, what the third bound on one piece says nothing of the next.
    even: bool,
    /// Whether it closes on itself in `v`, smoothly: the parameters of its two
    /// sides across `v` are one place.
    round: bool,
    /// The largest coordinate of its points.
    size: f64,
}

/// A point a whole side of a patch narrows to. A way to it ends at any of the
/// side's parameters, which one is told by the way.
pub(crate) struct Narrow {
    pub at: Point3,
    /// The one place of the side's that stands for the point.
    pub tip: Vector2,
    mid: Vector2,
    across_u: bool,
}

impl Narrow {
    /// The place on the side that a way from `uv` runs to.
    pub(crate) fn beside(&self, uv: Vector2) -> Vector2 {
        if self.across_u {
            Vector2::new(self.tip.x, uv.y)
        } else {
            Vector2::new(uv.x, self.tip.y)
        }
    }

    /// The place level with `uv` in the middle of the patch: seen from the
    /// tip, ways to the point stand in the order they do round the point.
    pub(crate) fn before(&self, uv: Vector2) -> Vector2 {
        if self.across_u {
            Vector2::new(self.mid.x, uv.y)
        } else {
            Vector2::new(uv.x, self.mid.y)
        }
    }
}

/// The largest coordinate of the pieces' points.
fn widest(pieces: &[Piece]) -> f64 {
    pieces
        .iter()
        .filter_map(|p| p.net.hull())
        .flat_map(|(a, b)| [a.x, a.y, a.z, b.x, b.y, b.z])
        .fold(0.0, |m, x| m.max(x.abs()))
}

impl Sheet {
    /// The patch of `s`, where it is one a proof can lean on.
    pub fn new(s: &NurbsSurface) -> Result<Sheet, Flaw> {
        let mut pieces: Vec<Piece> = Vec::new();
        for b in s.to_bezier_patches() {
            let (p, q) = (b.degree_u, b.degree_v);
            let whole = b.control_points.len() == p + 1
                && b.weights.len() == p + 1
                && b.control_points.iter().all(|r| r.len() == q + 1)
                && b.weights.iter().all(|r| r.len() == q + 1);
            let cell = Cell {
                u: b.domain_u,
                v: b.domain_v,
            };
            if !whole || !(cell.u.1 > cell.u.0 && cell.v.1 > cell.v.0) {
                return Err(Flaw::Shape);
            }
            let mut at = Vec::with_capacity((p + 1) * (q + 1));
            for (row, weights) in b.control_points.iter().zip(&b.weights) {
                for (c, &w) in row.iter().zip(weights) {
                    if !(w.is_finite() && w > 0.0) {
                        return Err(Flaw::Weight);
                    }
                    if !c.is_finite() {
                        return Err(Flaw::Shape);
                    }
                    at.push([c.x * w, c.y * w, c.z * w, w]);
                }
            }
            pieces.push(Piece::new(cell, Net { p, q, at }));
        }
        let ends = |of: fn(&Cell) -> (f64, f64)| {
            let mut e: Vec<f64> = pieces
                .iter()
                .flat_map(|p| [of(&p.cell).0, of(&p.cell).1])
                .collect();
            e.sort_by(f64::total_cmp);
            e.dedup();
            e
        };
        let (us, vs) = (ends(|c| c.u), ends(|c| c.v));
        if us.len() < 2 || vs.len() < 2 || pieces.len() != (us.len() - 1) * (vs.len() - 1) {
            return Err(Flaw::Shape);
        }
        pieces.sort_by(|a, b| {
            (a.cell.u.0.total_cmp(&b.cell.u.0)).then(a.cell.v.0.total_cmp(&b.cell.v.0))
        });
        let mut sheet = Sheet {
            pieces,
            us,
            vs,
            even: false,
            round: false,
            size: 0.0,
        };
        sheet.size = widest(&sheet.pieces);
        let n = sheet.vs.len() - 1;
        let tiled = sheet.pieces.iter().enumerate().all(|(k, p)| {
            let (i, j) = (k / n, k % n);
            p.cell.u == (sheet.us[i], sheet.us[i + 1]) && p.cell.v == (sheet.vs[j], sheet.vs[j + 1])
        });
        if !tiled {
            Err(Flaw::Shape)
        } else if !sheet.smooth(false) {
            Err(Flaw::Crease)
        } else {
            sheet.even = sheet.smooth(true);
            Ok(sheet)
        }
    }

    /// The points whole sides of the patch narrow to.
    fn narrows(&self) -> Vec<Narrow> {
        let (m, n) = (self.us.len() - 1, self.vs.len() - 1);
        let d = self.domain();
        let mid = d.mid();
        let mut out = Vec::new();
        for (across_u, last) in [(true, false), (true, true), (false, false), (false, true)] {
            let (rows, end) = if across_u {
                let i = if last { m - 1 } else { 0 };
                let row = (0..n).flat_map(|j| self.piece(i, j).net.side(true, last));
                (row.collect(), if last { d.u.1 } else { d.u.0 })
            } else {
                let j = if last { n - 1 } else { 0 };
                let row = (0..m).flat_map(|i| self.piece(i, j).net.side(false, last));
                (row.collect(), if last { d.v.1 } else { d.v.0 })
            };
            let rows: Vec<Point3> = rows;
            let Some(&at) = rows.first() else { continue };
            if rows.iter().all(|p| p.distance(&at) <= tol::LINEAR) {
                let tip = if across_u {
                    Vector2::new(end, mid.y)
                } else {
                    Vector2::new(mid.x, end)
                };
                out.push(Narrow {
                    at,
                    tip,
                    mid,
                    across_u,
                });
            }
        }
        out
    }

    /// The point the patch narrows to within `within` of `p`.
    pub(crate) fn narrow(&self, p: Point3, within: f64) -> Option<Narrow> {
        let near = |n: &Narrow| n.at.distance(&p) <= within;
        self.narrows().into_iter().find(near)
    }

    fn piece(&self, i: usize, j: usize) -> &Piece {
        &self.pieces[i * (self.vs.len() - 1) + j]
    }

    /// Whether neighbouring pieces share their edge and their derivative
    /// across it: each has the coefficients of the other's, to rounding, up
    /// to one factor along the edge (their weights may differ by it); with
    /// `second`, their second derivatives too.
    fn smooth(&self, second: bool) -> bool {
        let (m, n) = (self.us.len() - 1, self.vs.len() - 1);
        let meet = |a: &Piece, b: &Piece, across_u: bool| -> bool {
            // Points enough to settle a polynomial identity of the products'
            // degree, on the shared edge.
            let along = if across_u { a.net.q } else { a.net.p };
            let count = 6 * along + 2;
            (0..=count).all(|k| {
                let x = k as f64 / count as f64;
                let c = &a.cell;
                let uv = if across_u {
                    Vector2::new(c.u.1, c.v.0 + (c.v.1 - c.v.0) * x)
                } else {
                    Vector2::new(c.u.0 + (c.u.1 - c.u.0) * x, c.v.1)
                };
                let (ja, jb) = (a.jet(uv), b.jet(uv));
                let (da, db) = if across_u {
                    (ja.du, jb.du)
                } else {
                    (ja.dv, jb.dv)
                };
                let size = 1.0 + ja.at.magnitude();
                let slope = da.magnitude().max(db.magnitude());
                let bent = |j: &Jet| if across_u { j.duu } else { j.dvv };
                let (ba, bb) = (bent(&ja), bent(&jb));
                let near = (ba - bb).magnitude()
                    <= 1e-9 * ba.magnitude().max(bb.magnitude()) + 1e-9 * slope + 1e-12 * size;
                ja.at.distance(&jb.at) <= 1e-12 * size
                    && (da - db).magnitude() <= 1e-9 * slope + 1e-12 * size
                    && (near || !second)
            })
        };
        (0..m).all(|i| {
            (0..n).all(|j| {
                (i + 1 == m || meet(self.piece(i, j), self.piece(i + 1, j), true))
                    && (j + 1 == n || meet(self.piece(i, j), self.piece(i, j + 1), false))
            })
        })
    }

    /// The patch, which its caller knows to close on itself in `v`.
    pub(crate) fn going_round(self) -> Sheet {
        Sheet {
            round: true,
            ..self
        }
    }

    /// Whether it closes on itself in `v`.
    pub(crate) fn goes_round(&self) -> bool {
        self.round
    }

    /// The parameter ranges.
    pub fn domain(&self) -> Cell {
        let ends = |e: &[f64]| (e[0], e[e.len() - 1]);
        Cell {
            u: ends(&self.us),
            v: ends(&self.vs),
        }
    }

    /// The piece at `uv`, the end one past an end.
    fn find(&self, uv: Vector2) -> &Piece {
        let slot = |e: &[f64], x: f64| {
            e.partition_point(|&k| k <= x)
                .saturating_sub(1)
                .min(e.len() - 2)
        };
        self.piece(slot(&self.us, uv.x), slot(&self.vs, uv.y))
    }

    /// `uv` with its turn, on a patch that goes round, brought into the range.
    pub(crate) fn home(&self, uv: Vector2) -> Vector2 {
        if !self.round {
            return uv;
        }
        let (lo, hi) = self.domain().v;
        Vector2::new(uv.x, lo + (uv.y - lo).rem_euclid(hi - lo))
    }

    fn at(&self, uv: Vector2) -> Jet {
        let uv = self.home(uv);
        self.find(uv).jet(uv)
    }

    /// The point at `uv`.
    pub fn point(&self, uv: Vector2) -> Point3 {
        self.at(uv).at
    }

    /// The foot of `p` found from `near`: the point whose offset to `p` is
    /// square to the patch, within the rectangle and a little past it, or any
    /// way round one that goes round.
    fn foot(&self, p: Point3, near: Vector2) -> Option<(Vector2, Jet)> {
        let d = self.domain();
        let (lu, lv) = (d.u.1 - d.u.0, d.v.1 - d.v.0);
        let keep = |uv: Vector2| {
            Vector2::new(
                uv.x.clamp(d.u.0 - PAST * lu, d.u.1 + PAST * lu),
                if self.round {
                    uv.y
                } else {
                    uv.y.clamp(d.v.0 - PAST * lv, d.v.1 + PAST * lv)
                },
            )
        };
        if !(near.x.is_finite() && near.y.is_finite()) {
            return None;
        }
        let mut uv = keep(near);
        let mut j = self.at(uv);
        let (mut settled, mut last) = (false, f64::INFINITY);
        for _ in 0..STEPS {
            let w = p - j.at;
            let r = (w.dot(&j.du), w.dot(&j.dv));
            let (e, f, g) = (j.du.dot(&j.du), j.du.dot(&j.dv), j.dv.dot(&j.dv));
            // Newton on the two equations where the distance curves up there,
            // else the tangent plane's step.
            let (a, b, c) = (e - w.dot(&j.duu), f - w.dot(&j.duv), g - w.dot(&j.dvv));
            let step = if a > 0.0 && a * c - b * b > 1e-6 * e * g {
                solve(a, b, c, r)
            } else {
                solve(e, f, g, r)
            }?;
            let next = keep(Vector2::new(uv.x + step.0, uv.y + step.1));
            let moved = j.du * (next.x - uv.x) + j.dv * (next.y - uv.y);
            uv = next;
            j = self.at(uv);
            let (scale, len) = (1.0 + p.magnitude().max(self.size), moved.magnitude());
            // Or no step is shorter than the one before: they are what
            // rounding makes them, of the point or of the parameters.
            let turns = len >= 0.5 * last && len <= 1e-12 * scale;
            if len <= 4.0 * f64::EPSILON * scale || turns {
                settled = true;
                break;
            }
            last = len;
        }
        // Settled at the edge of what is carried on is not at a foot.
        let w = p - j.at;
        let off = |d: Vector3| unit(d).map(|t| w.dot(&t).abs());
        let small = 1e-12 * (1.0 + p.magnitude().max(self.size));
        (settled && off(j.du)? <= small && off(j.dv)? <= small).then_some((uv, j))
    }

    /// Bounds over a rectangle that may cross pieces and reach past the ends.
    /// The third derivatives have none where the second jump in it.
    fn over(&self, cell: &Cell) -> Option<(Reach, f64)> {
        let (m, n) = (self.us.len() - 1, self.vs.len() - 1);
        // An end piece answers for what lies past it.
        let part = |e: &[f64], k: usize, last: usize, r: (f64, f64)| {
            let lo = if k == 0 { r.0 } else { r.0.max(e[k]) };
            let hi = if k == last { r.1 } else { r.1.min(e[k + 1]) };
            (hi > lo).then_some((lo, hi))
        };
        // One that goes round comes by its pieces again: twice round holds any
        // rectangle that starts on it and is at most once round.
        let (lo, hi) = self.domain().v;
        let round = if self.round { hi - lo } else { 0.0 };
        let start = self.home(Vector2::new(cell.u.0, cell.v.0)).y;
        let tall = cell.v.1 - cell.v.0;
        let turned = if self.round {
            (start, start + tall.min(round))
        } else {
            cell.v
        };
        let mut all: Option<(Reach, f64)> = None;
        let mut count = 0;
        for i in 0..m {
            let Some(u) = part(&self.us, i, m - 1, cell.u) else {
                continue;
            };
            for k in 0..if self.round { 2 * n } else { n } {
                let (j, back) = (k % n, if k < n { 0.0 } else { round });
                let v = (turned.0 - back, turned.1 - back);
                let v = if self.round {
                    let v = (v.0.max(self.vs[j]), v.1.min(self.vs[j + 1]));
                    (v.1 > v.0).then_some(v)
                } else {
                    part(&self.vs, j, n - 1, v)
                };
                let Some(v) = v else {
                    continue;
                };
                let (r, third) = self.piece(i, j).reach(&Cell { u, v })?;
                count += 1;
                all = Some(match all {
                    None => (r, third),
                    Some((a, t)) => (
                        Reach {
                            su: a.su.max(r.su),
                            sv: a.sv.max(r.sv),
                            suu: a.suu.max(r.suu),
                            suv: a.suv.max(r.suv),
                            svv: a.svv.max(r.svv),
                        },
                        t.max(third),
                    ),
                });
            }
        }
        all.map(|(r, third)| {
            let known = self.even || count == 1;
            (r, if known { third } else { f64::INFINITY })
        })
    }
}

/// The offset from a box to a point.
fn off_box(lo: &Point3, hi: &Point3, p: &Point3) -> f64 {
    let gap = |l: f64, h: f64, x: f64| (l - x).max(x - h).max(0.0);
    Vector3::new(
        gap(lo.x, hi.x, p.x),
        gap(lo.y, hi.y, p.y),
        gap(lo.z, hi.z, p.z),
    )
    .magnitude()
}

/// The net's two halves, across its longer way.
fn halved(net: &Net) -> [Net; 2] {
    let at = |k: usize| {
        let h = &net.at[k];
        Point3::new(h[0] / h[3], h[1] / h[3], h[2] / h[3])
    };
    let (n, m) = (net.q + 1, net.at.len());
    let corners = [at(0), at(n - 1), at(m - n), at(m - 1)];
    let long = |a: usize, b: usize| corners[a].distance(&corners[b]);
    let (low, high, whole) = ((0.0, 0.5), (0.5, 1.0), (0.0, 1.0));
    if long(0, 2).max(long(1, 3)) >= long(0, 1).max(long(2, 3)) {
        [net.part(low, whole), net.part(high, whole)]
    } else {
        [net.part(whole, low), net.part(whole, high)]
    }
}

/// Whether the net's surface certainly stays out of the box.
fn stays_out(net: &Net, bb: &(Point3, Point3), halvings: usize) -> bool {
    let Some((lo, hi)) = net.hull() else {
        return false;
    };
    let apart = |a0: f64, a1: f64, b0: f64, b1: f64| a0 > b1 || b0 > a1;
    apart(lo.x, hi.x, bb.0.x, bb.1.x)
        || apart(lo.y, hi.y, bb.0.y, bb.1.y)
        || apart(lo.z, hi.z, bb.0.z, bb.1.z)
        || halvings > 0 && halved(net).iter().all(|h| stays_out(h, bb, halvings - 1))
}

/// Whether the net's surface certainly stands further than `radius` off `p`.
fn stands_off(net: &Net, p: &Point3, radius: f64, halvings: usize) -> bool {
    let far = radius * SAFE + 1e-12 * p.magnitude();
    let Some((lo, hi)) = net.hull() else {
        return false;
    };
    if off_box(&lo, &hi, p) > far {
        return true;
    }
    let at: Vec<Vector3> = (net.at.iter())
        .map(|h| Point3::new(h[0] / h[3], h[1] / h[3], h[2] / h[3]) - *p)
        .collect();
    let n = net.q + 1;
    let corners = [at[0], at[n - 1], at[at.len() - n], at[at.len() - 1]];
    // The corners are on the surface.
    if corners.iter().any(|c| c.magnitude() <= far) {
        return false;
    }
    // A plane between: square to the way there, or along the surface.
    let way = corners[0] + corners[1] + corners[2] + corners[3];
    let up = (corners[3] - corners[0]).cross(&(corners[1] - corners[2]));
    if [way, up].into_iter().filter_map(unit).any(|d| {
        let along = |f: fn(f64, f64) -> f64, from: f64| at.iter().map(|c| c.dot(&d)).fold(from, f);
        along(f64::min, f64::INFINITY) > far || along(f64::max, f64::NEG_INFINITY) < -far
    }) {
        return true;
    }
    if halvings == 0 {
        return false;
    }
    halved(net)
        .iter()
        .all(|h| stands_off(h, p, radius, halvings - 1))
}

impl Sheet {
    /// Whether the patch is proved to stay out of the box: its control points
    /// may reach into it where the patch does not.
    pub(crate) fn stays_out(&self, bb: &(Point3, Point3)) -> bool {
        self.pieces.iter().all(|p| stays_out(&p.net, bb, HALVINGS))
    }
}

impl Carrier for Sheet {
    fn local(&self, p: Point3, near: Vector2) -> Option<Local> {
        let (uv, j) = self.foot(p, near)?;
        let grad = unit(j.du.cross(&j.dv))?;
        Some(Local {
            value: (p - j.at).dot(&grad),
            grad,
            uv,
        })
    }

    fn image(&self, p: Point3, near: Vector2) -> Option<Vector2> {
        self.foot(p, near).map(|(uv, _)| uv)
    }

    fn second(&self, p: Point3, near: Vector2, d: Vector3) -> Option<Vector3> {
        let (_, j) = self.foot(p, near)?;
        let n = unit(j.du.cross(&j.dv))?;
        let f = (p - j.at).dot(&n);
        let (e, g, h) = (j.du.dot(&j.du), j.du.dot(&j.dv), j.dv.dot(&j.dv));
        let (l, m, k) = (j.duu.dot(&n), j.duv.dot(&n), j.dvv.dot(&n));
        let x = solve(
            e - f * l,
            g - f * m,
            h - f * k,
            (j.du.dot(&d), j.dv.dot(&d)),
        )?;
        let y = solve(e, g, h, (l * x.0 + m * x.1, m * x.0 + k * x.1))?;
        Some((j.du * y.0 + j.dv * y.1) * -1.0)
    }

    /// The feet of a ball's points are reached from its centre's by moving
    /// along straight lines, at a speed the patch's bend bounds: a rectangle
    /// they cannot leave holds them all.
    ///
    /// Over that rectangle the curvature is at most what it is at the foot
    /// plus what the second fundamental form can change by: `S_xy` by the
    /// third derivatives times the way, and the normal by the turn of the
    /// tangent plane. (`|S_uu|` itself would count the parameter's own
    /// gathering of speed as bend.)
    fn bend(&self, centre: Point3, radius: f64, near: Vector2) -> Option<f64> {
        let (uv, j) = self.foot(centre, near)?;
        let (a, b) = (j.du.magnitude(), j.dv.magnitude());
        if !(a > 0.0 && b > 0.0) {
            return None;
        }
        // The map by parameters in which both first derivatives are of length
        // one at the foot.
        let stretch = least(j.du / a, j.dv / b);
        let n = unit(j.du.cross(&j.dv))?;
        let bend = {
            let (e, f, g) = (j.du.dot(&j.du), j.du.dot(&j.dv), j.dv.dot(&j.dv));
            let (l, m, k) = (j.duu.dot(&n), j.duv.dot(&n), j.dvv.dot(&n));
            let area = e * g - f * f;
            let mean = (e * k - 2.0 * f * m + g * l) / (2.0 * area);
            let gauss = (l * k - m * m) / area;
            mean.abs() + (mean * mean - gauss).max(0.0).sqrt()
        };
        let far = (centre - j.at).magnitude() + radius;
        let mut half = 2.0 * radius / stretch;
        for _ in 0..GROWTHS {
            let (hu, hv) = (half / a, half / b);
            let cell = Cell {
                u: (uv.x - hu, uv.x + hu),
                v: (uv.y - hv, uv.y + hv),
            };
            let (r, third) = self.over(&cell)?;
            let turn = ((r.suu * hu + r.suv * hv) / a).hypot((r.suv * hu + r.svv * hv) / b);
            let kept = (1.0 - turn / stretch) / SAFE;
            if kept > 0.0 {
                // The tangent plane turns by an angle of at most this sine.
                let tilt = std::f64::consts::SQRT_2 * (turn / stretch).min(1.0);
                let change = |s: f64| third * (hu + hv) + s * tilt;
                let size = |f: &dyn Fn(f64) -> f64| {
                    ((f(r.suu) / (a * a)).max(f(r.svv) / (b * b)) + f(r.suv) / (a * b))
                        / (stretch * stretch)
                };
                let k = (bend + size(&change)).min(size(&|s| s)) / (kept * kept) * SAFE;
                let room = 1.0 - k * far;
                if room > 0.0 && radius / (stretch * kept * room) < half {
                    return Some(k / room * SAFE);
                }
            }
            half *= 1.5;
        }
        None
    }

    fn clear(&self, centre: Point3, radius: f64, _near: Vector2) -> bool {
        self.pieces
            .iter()
            .all(|p| stands_off(&p.net, &centre, radius, HALVINGS))
    }

    fn size(&self) -> f64 {
        self.size
    }

    fn holds(&self, uv: Vector2) -> bool {
        let d = self.domain();
        let level = self.round || uv.y >= d.v.0 && uv.y <= d.v.1;
        uv.x >= d.u.0 && uv.x <= d.u.1 && level
    }

    fn moved(&self, m: &Matrix4, _k: f64) -> Option<Arc<dyn Carrier>> {
        let mut pieces = Vec::with_capacity(self.pieces.len());
        for p in &self.pieces {
            let mut net = p.net.clone();
            for h in &mut net.at {
                let w = h[3];
                let q = m.transform_point(&Point3::new(h[0] / w, h[1] / w, h[2] / w));
                if !q.is_finite() {
                    return None;
                }
                *h = [q.x * w, q.y * w, q.z * w, w];
            }
            pieces.push(Piece::new(p.cell, net));
        }
        let size = widest(&pieces);
        Some(Arc::new(Sheet {
            pieces,
            size,
            us: self.us.clone(),
            vs: self.vs.clone(),
            even: self.even,
            round: self.round,
        }))
    }
}

impl Patch for Sheet {
    fn cells(&self, lo: Point3, hi: Point3) -> Vec<Cell> {
        let apart = |(a, b): (Point3, Point3)| {
            a.x > hi.x || b.x < lo.x || a.y > hi.y || b.y < lo.y || a.z > hi.z || b.z < lo.z
        };
        self.pieces
            .iter()
            .filter(|p| !p.net.hull().is_some_and(apart))
            .map(|p| p.cell)
            .collect()
    }

    fn jet(&self, uv: Vector2) -> (Point3, Vector3, Vector3) {
        let j = self.at(uv);
        (j.at, j.du, j.dv)
    }

    fn second(&self, uv: Vector2) -> [Vector3; 3] {
        let j = self.at(uv);
        [j.duu, j.duv, j.dvv]
    }

    fn reach(&self, cell: &Cell) -> Reach {
        let none = f64::INFINITY;
        self.over(cell).map_or(
            Reach {
                su: none,
                sv: none,
                suu: none,
                suv: none,
                svv: none,
            },
            |(r, _)| r,
        )
    }

    fn third(&self, cell: &Cell) -> Option<f64> {
        (self.over(cell).map(|(_, third)| third)).filter(|t| t.is_finite())
    }
}

#[cfg(test)]
#[path = "sheet_tests.rs"]
mod sheet_tests;

#[cfg(test)]
#[path = "sheet_meet_tests.rs"]
mod sheet_meet_tests;

//! Proof that a freeform face stands clear of another face.
//!
//! Two boxes that overlap say nothing: a drill may run down the middle of a
//! sculpted wall's box and never come near the wall. Where the other face
//! lies on a plane, a cylinder, a cone, a sphere or a torus, the question has
//! an exact form. A patch `X(s,t)/W(s,t)` with `W > 0`, put into the equation
//! of the surface moved toward it by the clearance, is a polynomial in
//! Bernstein form, and a polynomial whose Bernstein coefficients are all
//! positive is positive all over its square. The patch then lies on one side
//! of the moved surface, so farther than the clearance from the surface
//! itself.
//!
//! **Every sign is proved.** The coefficients are outward-rounded intervals
//! ([`Interval`]) from the control points on, through knot insertion,
//! products and halving, and a coefficient counts as positive only where its
//! lower end is. An infinite or undefined end is never positive.
//!
//! **The margin is a distance, not a value of the equation.** With `ρ` the
//! distance from the axis, `h` the height along it, `m` the clearance:
//!
//! | surface | farther than `m` outside | farther than `m` inside |
//! |---|---|---|
//! | plane | `h − m > 0` | `−h − m > 0` |
//! | cylinder | `ρ² − (r+m)² > 0` | `(r−m)² − ρ² > 0`, `r > m` |
//! | sphere | `d² − (r+m)² > 0` | `(r−m)² − d² > 0`, `r > m` |
//! | cone | `ρ²c² − (hs+m)² > 0`, or `hs + m < 0` | `hs − m > 0` and `(hs−m)² − ρ²c² > 0` |
//! | torus | `S² − 4R²ρ² > 0`, `q = r+m` | `4R²ρ² − S² > 0`, `q = r−m > 0` |
//!
//! `s`, `c` are the sine and cosine of the cone's half angle; the point's
//! signed distance to the line the cone's one nappe runs along is `ρc − hs`,
//! and the nappe is no nearer than its line. Behind the apex `hs + m < 0`
//! alone says enough, which is what keeps the cone's other nappe, a sheet of
//! the equation and not of the face, from being taken for it. On the torus
//! `S = d² + R² − q²`, and `S − 2Rρ` is the squared distance to the tube's
//! centre circle less `q²`; `S > 0` where `R > q`, and a torus whose tube
//! reaches its axis within the margin has no proof here.
//!
//! **What is not proved is not clear.** A cell with no sign is halved up to
//! [`DEEPEST`] times, and all that is asked of one pair of faces shares one
//! [`WORK`]; when either runs out the answer is `false`.
//!
//! **An edge within a distance.** A face is held to its surface, and its
//! edges may stand off that by more than they say. [`curve_within`] proves how
//! far at most: every polynomial above, turned round, is positive.
//!
//! The other face is only part of its surface, so each cell may stand clear
//! of the face's box instead, and different cells by different proofs: what
//! is proved is that no point of the patch comes within the margin of the
//! face. The whole patch is tested, not the part inside the face's trims.
//!
//! A face on a plane, a cylinder or a cone may be held clear too
//! ([`trimmed_clear`]): a rectangle, or the strip between two circles, is such
//! a patch of degree 1 by 1 or 2 by 1.

// Reason: nets and grids are indexed within the sizes they are built with.
#![allow(clippy::indexing_slicing)]

use super::meridian::Meridian;
use super::surface::{AnalyticSurface, Frame};
use super::whole::Box3;
use crate::math::enclosure::Interval;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Arc, Circle, Curve, Ellipse, Line, NurbsCurve};
use crate::primitives::surface::{GeneralNurbsSurface, RuledSurface, Surface};
use std::cell::Cell;

/// Times a cell is halved before it is given up. Near the point of a patch
/// that comes nearest the surface a cell of size `l` stands about `l²/8R` off
/// the hull of its coefficients: a dozen halvings each way tell a hundredth
/// of the margin on a patch 100 mm across.
const DEEPEST: usize = 36;

/// Means of two coefficients worked out for one face against another, its
/// edges with it, before the pair is given up: under half a second.
pub(crate) const WORK: usize = 40_000_000;

/// Rounding units of its reach a control point the kernel works out (a line's
/// end, an arc as a spline) may lie off the true one.
const WORKED_OUT: f64 = 64.0;

/// Binomials up to this degree are whole numbers an `f64` holds exactly.
const HIGHEST: usize = 56;

/// A face to stand clear of: its surface, a box that holds it, and by how
/// much, in mm.
#[derive(Clone, Debug)]
pub(crate) struct Against {
    pub on: AnalyticSurface,
    pub bbox: Box3,
    pub margin: f64,
    /// What is left of [`WORK`], whatever is held against this face.
    pub left: Cell<usize>,
}

/// Whether the whole of `s` is proved clear of `face`. `false` for a surface
/// that is not a spline, or not one of positive weights.
pub(crate) fn surface_clear(s: &dyn Surface, face: &Against) -> bool {
    let any = s.as_any();
    if let Some(s) = any.downcast_ref::<GeneralNurbsSurface>() {
        let n = &s.nurbs;
        return spline_clear(
            &n.control_points,
            &n.weights,
            (n.knots_u.values(), n.degree_u),
            (n.knots_v.values(), n.degree_v),
            face,
        )
        .unwrap_or(false);
    }
    if let Some(s) = any.downcast_ref::<RuledSurface>() {
        // Between two splines of the same knots the strip is itself a spline,
        // straight across: the weights only move points along each ruling.
        let (Some(a), Some(b)) = (
            s.curve1.as_any().downcast_ref::<NurbsCurve>(),
            s.curve2.as_any().downcast_ref::<NurbsCurve>(),
        ) else {
            return false;
        };
        let same = a.degree == b.degree
            && a.knots == b.knots
            && a.control_points.len() == b.control_points.len()
            && (a.range.start, a.range.end) == (b.range.start, b.range.end);
        return same
            && spline_clear(
                &[a.control_points.clone(), b.control_points.clone()],
                &[a.weights.clone(), b.weights.clone()],
                (&[0.0, 0.0, 1.0, 1.0], 1),
                (&a.knots, a.degree),
                face,
            )
            .unwrap_or(false);
    }
    false
}

/// Whether `c` over `range` is proved clear of `face`. `false` for a curve
/// the kernel has no exact spline of.
pub(crate) fn curve_clear(c: &dyn Curve, range: (f64, f64), face: &Against) -> bool {
    curve_nets(c, range).is_some_and(|nets| nets.iter().all(|n| net_clear(n, face)))
}

/// Whether `c` over `range` is proved to stay within `by` of `on`, in mm.
/// `false` for a curve the kernel has no exact spline of. `left` is what
/// remains of the work it may take.
pub(crate) fn curve_within(
    c: &dyn Curve,
    range: (f64, f64),
    on: &AnalyticSurface,
    by: f64,
    left: &Cell<usize>,
) -> bool {
    // No box: nothing here is excused by where the face ends.
    let far = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
    let face = Against {
        on: *on,
        bbox: (-far, far),
        margin: by,
        left: Cell::new(0),
    };
    curve_nets(c, range).is_some_and(|nets| {
        nets.iter()
            .all(|n| within(n, on, by).is_some_and(|ways| cell_clear(n, &ways, &face, 0, left)))
    })
}

/// Whether a face on `s`, a plane, a cylinder or a cone, whose edges `rim`
/// holds, is proved clear of `face`. Between the lowest and the highest of its
/// edges the whole way round is tested, and a plane's face as a rectangle, so
/// a face that is only part of that may stand clear and not be told so.
/// `false` for any other surface.
pub(crate) fn trimmed_clear(s: &AnalyticSurface, rim: &Box3, face: &Against) -> bool {
    let nets = match *s {
        AnalyticSurface::Plane { frame } => rectangle(&frame, rim).map(|n| vec![n]),
        AnalyticSurface::Cylinder { frame, radius } => {
            let (lo, hi) = reach_along(rim, &frame, frame.z);
            barrel(&frame, (lo, radius), (hi, radius))
        }
        AnalyticSurface::Cone { frame, half_angle } => {
            // A face may hold the apex with no edge there.
            let (_, hi) = reach_along(rim, &frame, frame.z);
            let hi = hi.max(0.0);
            barrel(&frame, (0.0, 0.0), (hi, hi * half_angle.tan()))
        }
        _ => None,
    };
    nets.is_some_and(|nets| nets.iter().all(|n| net_clear(n, face)))
}

/// How far along `a` from `frame`'s origin `bb` reaches.
fn reach_along(bb: &Box3, frame: &Frame, a: Vector3) -> (f64, f64) {
    super::whole::heights(*bb, frame.origin, a)
}

/// The rectangle of `frame`'s plane that holds what `rim` does of it.
fn rectangle(frame: &Frame, rim: &Box3) -> Option<Net> {
    let ((x0, x1), (y0, y1)) = (
        reach_along(rim, frame, frame.x),
        reach_along(rim, frame, frame.y),
    );
    let corner = |x: f64, y: f64| {
        let p = frame.origin + frame.x * x + frame.y * y;
        let far = furthest(&[p, frame.origin]).max(x.abs()).max(y.abs());
        around(&p, far, exact(1.0)?)
    };
    let at = vec![
        corner(x0, y0)?,
        corner(x0, y1)?,
        corner(x1, y0)?,
        corner(x1, y1)?,
    ];
    Some(Net { p: 1, q: 1, at })
}

/// The surface straight between two circles about `frame`'s axis, each given
/// by its height and its radius: a cylinder, or a cone from its apex.
fn barrel(frame: &Frame, low: (f64, f64), high: (f64, f64)) -> Option<Vec<Net>> {
    let ring = |(h, r): (f64, f64)| {
        let centre = frame.origin + frame.z * h;
        // The unit circle's own pieces, so that both rings run alike.
        let unit = Circle::new(Point3::ZERO, frame.z, 1.0).ok()?.to_nurbs();
        let far = furthest(&[frame.origin]).max(h.abs()) + 2.0 * r.abs();
        let net: Vec<Homogeneous> = unit
            .control_points
            .iter()
            .zip(&unit.weights)
            .map(|(x, &w)| around(&(centre + *x * r), far, worked_out(w, w)?))
            .collect::<Option<_>>()?;
        let (k, p) = (&unit.knots, unit.degree);
        spans(k, p, net.len())?
            .into_iter()
            .map(|s| bezier(&net[s - p..=s], k, p, s))
            .collect::<Option<Vec<_>>>()
    };
    let (a, b) = (ring(low)?, ring(high)?);
    Some(
        a.into_iter()
            .zip(b)
            .map(|(a, b)| Net {
                p: a.len() - 1,
                q: 1,
                at: a.into_iter().zip(b).flat_map(|(x, y)| [x, y]).collect(),
            })
            .collect(),
    )
}

/// The largest coordinate of `ps`.
fn furthest(ps: &[Point3]) -> f64 {
    ps.iter().fold(0.0_f64, |m, p| {
        m.max(p.x.abs()).max(p.y.abs()).max(p.z.abs())
    })
}

/// `p`, worked out from numbers as large as `far`, of weight `w`.
fn around(p: &Point3, far: f64, w: Interval) -> Option<Homogeneous> {
    Some(weighed(
        [
            worked_out(p.x, far)?,
            worked_out(p.y, far)?,
            worked_out(p.z, far)?,
        ],
        w,
    ))
}

/// Whether everything in `bb` is proved clear of `face`.
pub(crate) fn box_clear(bb: &Box3, face: &Against) -> bool {
    let read = || {
        let side = |lo: f64, hi: f64| Interval::enclosing(lo, hi).ok();
        Some(Net {
            p: 0,
            q: 0,
            at: vec![[
                side(bb.0.x, bb.1.x)?,
                side(bb.0.y, bb.1.y)?,
                side(bb.0.z, bb.1.z)?,
                exact(1.0)?,
            ]],
        })
    };
    read().is_some_and(|n| net_clear(&n, face))
}

/// `(w·x, w·y, w·z, w)`.
pub(super) type Homogeneous = [Interval; 4];

/// A rational Bezier patch of degrees `p`, `q`: its control points, `q + 1`
/// to a row. A curve has `q = 0`, a point both.
#[derive(Clone, Debug)]
pub(super) struct Net {
    pub p: usize,
    pub q: usize,
    pub at: Vec<Homogeneous>,
}

impl Net {
    /// A curve's two halves, in order.
    pub(super) fn along(&self) -> Option<[Net; 2]> {
        halves(self, &[], false).map(|[(a, _), (b, _)]| [a, b])
    }
}

/// A polynomial of degrees `p`, `q` by its Bernstein coefficients.
#[derive(Clone, Debug)]
struct Grid {
    p: usize,
    q: usize,
    at: Vec<Interval>,
}

/// One way to be clear: every polynomial positive. `outside` is the side of
/// the surface it puts the patch on.
#[derive(Clone, Debug)]
struct Way {
    outside: bool,
    all: Vec<Grid>,
}

fn exact(x: f64) -> Option<Interval> {
    Interval::point(x).ok()
}

/// `x`, worked out by the kernel from numbers as large as `reach`: a sum may
/// come out small and carry the rounding of what it is a sum of.
fn worked_out(x: f64, reach: f64) -> Option<Interval> {
    let by = WORKED_OUT * f64::EPSILON * reach;
    Interval::enclosing(x - by, x + by).ok()
}

fn weighed(p: [Interval; 3], w: Interval) -> Homogeneous {
    [p[0].mul(&w), p[1].mul(&w), p[2].mul(&w), w]
}

/// A tensor spline proved clear, piece by piece; `None` where it is not a
/// spline of positive weights.
fn spline_clear(
    points: &[Vec<Point3>],
    weights: &[Vec<f64>],
    (ku, p): (&[f64], usize),
    (kv, q): (&[f64], usize),
    face: &Against,
) -> Option<bool> {
    let (nu, nv) = (points.len(), points.first()?.len());
    if weights.len() != nu {
        return None;
    }
    let mut net: Vec<Vec<Homogeneous>> = Vec::with_capacity(nu);
    for (row, ws) in points.iter().zip(weights) {
        if row.len() != nv || ws.len() != nv {
            return None;
        }
        net.push(
            row.iter()
                .zip(ws)
                .map(|(x, w)| control(x, *w))
                .collect::<Option<_>>()?,
        );
    }
    let (spans_u, spans_v) = (spans(ku, p, nu)?, spans(kv, q, nv)?);
    for &s in &spans_u {
        // This span's strip, Bezier along u and still a spline along v.
        let columns: Vec<Vec<Homogeneous>> = (0..nv)
            .map(|j| {
                let column: Vec<Homogeneous> = (s - p..=s).map(|i| net[i][j]).collect();
                bezier(&column, ku, p, s)
            })
            .collect::<Option<_>>()?;
        for &t in &spans_v {
            // The piece lies in the hull of the control points it is a
            // blend of: most are done with here.
            let hull: Vec<Homogeneous> = (s - p..=s)
                .flat_map(|i| net[i][t - q..=t].iter().copied())
                .collect();
            if off_box(&hull, face)? {
                continue;
            }
            let mut at = Vec::with_capacity((p + 1) * (q + 1));
            for i in 0..=p {
                let row: Vec<Homogeneous> = (t - q..=t).map(|j| columns[j][i]).collect();
                at.extend(bezier(&row, kv, q, t)?);
            }
            if !net_clear(&Net { p, q, at }, face) {
                return Some(false);
            }
        }
    }
    Some(true)
}

/// A control point as stored; `None` where its weight is not positive.
fn control(x: &Point3, w: f64) -> Option<Homogeneous> {
    if !(w > 0.0) {
        return None;
    }
    Some(weighed([exact(x.x)?, exact(x.y)?, exact(x.z)?], exact(w)?))
}

/// The spans of positive length a spline of degree `p` with `n` control
/// points runs over: `s` for the one from knot `s` to knot `s + 1`. `None`
/// where the knots are not a spline's.
fn spans(k: &[f64], p: usize, n: usize) -> Option<Vec<usize>> {
    let sound = p >= 1
        && n > p
        && k.len() == n + p + 1
        && k.iter().all(|x| x.is_finite())
        && k.windows(2).all(|w| w[0] <= w[1]);
    let out: Vec<usize> = (p..n).filter(|&s| sound && k[s] < k[s + 1]).collect();
    (!out.is_empty()).then_some(out)
}

/// The Bezier control points of span `s` of a spline of degree `p`, from the
/// `p + 1` control points it is a blend of: the spline's blossom at the
/// span's two ends, each step a mean of two points.
fn bezier(points: &[Homogeneous], k: &[f64], p: usize, s: usize) -> Option<Vec<Homogeneous>> {
    let (a, b) = (exact(k[s])?, exact(k[s + 1])?);
    (0..=p)
        .map(|j| {
            let mut d = points.to_vec();
            for r in 1..=p {
                let t = if r <= j { b } else { a };
                for i in (r..=p).rev() {
                    let (lo, hi) = (exact(k[s - p + i])?, exact(k[s + 1 + i - r])?);
                    let long = hi.sub(&lo);
                    let (on, off) = (t.sub(&lo).div(&long).ok()?, hi.sub(&t).div(&long).ok()?);
                    d[i] = std::array::from_fn(|c| d[i - 1][c].mul(&off).add(&d[i][c].mul(&on)));
                }
            }
            d.last().copied()
        })
        .collect()
}

/// `c` over `range` as Bezier pieces that hold it.
pub(super) fn curve_nets(c: &dyn Curve, range: (f64, f64)) -> Option<Vec<Net>> {
    let any = c.as_any();
    let reach = furthest;
    if let Some(line) = any.downcast_ref::<Line>() {
        // Between the edge's ends, which may be nearer than the segment's.
        let ends = [c.point_at(range.0).ok()?, c.point_at(range.1).ok()?];
        let far = reach(&ends).max(reach(&[line.start, line.end]));
        let at = ends
            .iter()
            .map(|p| {
                Some(weighed(
                    [
                        worked_out(p.x, far)?,
                        worked_out(p.y, far)?,
                        worked_out(p.z, far)?,
                    ],
                    exact(1.0)?,
                ))
            })
            .collect::<Option<_>>()?;
        return Some(vec![Net { p: 1, q: 0, at }]);
    }
    // How far from the origin what a conic is worked out from reaches.
    let within = |o: Point3, r: f64| reach(&[o]).max(r.abs());
    let from = if let Some(a) = any.downcast_ref::<Arc>() {
        Some(within(a.center, a.radius))
    } else if let Some(c) = any.downcast_ref::<Circle>() {
        Some(within(c.center(), c.radius()))
    } else {
        any.downcast_ref::<Ellipse>()
            .map(|e| within(e.center, e.major_length).max(e.minor_length.abs()))
    };
    if from.is_none() && !any.is::<NurbsCurve>() {
        return None;
    }
    let conic = from.is_some();
    let held = c.parameter_range();
    if !(held.start <= range.0.min(range.1) && range.0.max(range.1) <= held.end) {
        return None;
    }
    // Of a circle, only the arc the edge runs over.
    let round = any
        .downcast_ref::<Circle>()
        .map_or_else(|| any.downcast_ref::<Arc>(), |c| Some(c.arc()));
    let spline = round.map_or_else(
        || c.to_nurbs(),
        |a| {
            Arc {
                start_angle: a.start_angle + a.sweep_angle * range.0.min(range.1),
                sweep_angle: a.sweep_angle * (range.1 - range.0).abs(),
                ..a.clone()
            }
            .to_nurbs()
        },
    );
    let far = reach(&spline.control_points).max(from.unwrap_or(0.0));
    let net: Vec<Homogeneous> = spline
        .control_points
        .iter()
        .zip(&spline.weights)
        .map(|(x, &w)| {
            let stored = control(x, w)?;
            if !conic {
                return Some(stored);
            }
            Some(weighed(
                [
                    worked_out(x.x, far)?,
                    worked_out(x.y, far)?,
                    worked_out(x.z, far)?,
                ],
                worked_out(w, w)?,
            ))
        })
        .collect::<Option<_>>()?;
    if net.len() != spline.control_points.len() {
        return None;
    }
    let (k, p) = (&spline.knots, spline.degree);
    spans(k, p, net.len())?
        .into_iter()
        // A spline curve is read by its own knots: a span past the range is
        // no part of the edge.
        .filter(|&s| conic || (k[s] <= range.0.max(range.1) && range.0.min(range.1) <= k[s + 1]))
        .map(|s| {
            Some(Net {
                p,
                q: 0,
                at: bezier(&net[s - p..=s], k, p, s)?,
            })
        })
        .collect()
}

/// Whether the patch is proved clear of `face`.
pub(super) fn net_clear(net: &Net, face: &Against) -> bool {
    if off_box(&net.at, face).unwrap_or(false) {
        return true;
    }
    let Some(ways) = ways(net, &face.on, face.margin) else {
        return false;
    };
    cell_clear(net, &ways, face, 0, &face.left)
}

/// Whether the points with homogeneous control points `at` lie past one side
/// of the face's box by the margin.
fn off_box(at: &[Homogeneous], face: &Against) -> Option<bool> {
    let m = exact(face.margin)?;
    let (lo, hi) = (face.bbox.0, face.bbox.1);
    for (k, (lo, hi)) in [(lo.x, hi.x), (lo.y, hi.y), (lo.z, hi.z)]
        .into_iter()
        .enumerate()
    {
        let (lo, hi) = (exact(lo)?.sub(&m), exact(hi)?.add(&m));
        if at.iter().all(|c| c[k].sub(&hi.mul(&c[3])).lo() > 0.0)
            || at.iter().all(|c| lo.mul(&c[3]).sub(&c[k]).lo() > 0.0)
        {
            return Some(true);
        }
    }
    Some(false)
}

fn cell_clear(net: &Net, ways: &[Way], face: &Against, depth: usize, left: &Cell<usize>) -> bool {
    let clear = |at: &[Homogeneous], signed: bool| signed || off_box(at, face).unwrap_or(false);
    if clear(&net.at, ways.iter().any(Way::positive)) {
        return true;
    }
    let coefficients = net.at.len() * 4
        + ways
            .iter()
            .flat_map(|w| &w.all)
            .map(|g| g.at.len())
            .sum::<usize>();
    let work = coefficients * (1 + net.p.max(net.q));
    if depth == DEEPEST || left.get() < work || net.p + net.q == 0 {
        return false;
    }
    left.set(left.get() - work);
    // A corner is a point of the patch. One not clear by itself settles it,
    // and so do two on either side of the surface within the face's box.
    let (mut inside, mut outside) = (false, false);
    for (i, j) in [(0, 0), (0, net.q), (net.p, 0), (net.p, net.q)] {
        let corner = net.at[i * (net.q + 1) + j];
        let mut signed = false;
        for w in ways.iter().filter(|w| w.positive_at(i > 0, j > 0)) {
            signed = true;
            inside |= !w.outside;
            outside |= w.outside;
        }
        if !clear(&[corner], signed) {
            return false;
        }
    }
    if inside && outside && within_box(&net.at, face).unwrap_or(false) {
        return false;
    }
    halves(net, ways, split_across(net, ways, depth)).is_some_and(|cells| {
        cells
            .iter()
            .all(|(n, w)| cell_clear(n, w, face, depth + 1, left))
    })
}

/// Which way to halve a cell: the way the equation changes more, and every
/// third time the way the patch is longer, which its box needs. Along a wall
/// beside a drill the equation is constant and halving tells it nothing.
fn split_across(net: &Net, ways: &[Way], depth: usize) -> bool {
    if net.p == 0 || net.q == 0 {
        return net.p == 0;
    }
    // The most any line of coefficients moves from end to end, back and forth.
    let moved = |(p, q): (usize, usize), across: bool, at: &dyn Fn(usize) -> f64| {
        let (degree, lines) = if across { (q, p + 1) } else { (p, q + 1) };
        let i = |l: usize, k: usize| {
            if across {
                l * (q + 1) + k
            } else {
                k * (q + 1) + l
            }
        };
        (0..lines)
            .map(|l| {
                (0..degree)
                    .map(|k| (at(i(l, k + 1)) - at(i(l, k))).abs())
                    .sum::<f64>()
            })
            .fold(0.0, f64::max)
    };
    let equation = ways.last().and_then(|w| w.all.last());
    match equation.filter(|_| depth % 3 != 2) {
        Some(g) => {
            let at = |i: usize| g.at[i].lo();
            moved((g.p, g.q), true, &at) > moved((g.p, g.q), false, &at)
        }
        None => {
            let long = |across: bool| {
                (0..3)
                    .map(|c| {
                        moved((net.p, net.q), across, &|i| {
                            net.at[i][c].lo() / net.at[i][3].lo()
                        })
                    })
                    .fold(0.0, f64::max)
            };
            long(true) > long(false)
        }
    }
}

/// Whether the control points all lie in the face's box.
fn within_box(at: &[Homogeneous], face: &Against) -> Option<bool> {
    let (lo, hi) = (face.bbox.0, face.bbox.1);
    for (k, (lo, hi)) in [(lo.x, hi.x), (lo.y, hi.y), (lo.z, hi.z)]
        .into_iter()
        .enumerate()
    {
        let (lo, hi) = (exact(lo)?, exact(hi)?);
        if !at
            .iter()
            .all(|c| hi.mul(&c[3]).sub(&c[k]).lo() > 0.0 && c[k].sub(&lo.mul(&c[3])).lo() > 0.0)
        {
            return Some(false);
        }
    }
    Some(true)
}

/// The two halves of a cell, along its first parameter or `across` it.
fn halves(net: &Net, ways: &[Way], across: bool) -> Option<[(Net, Vec<Way>); 2]> {
    let half = exact(0.5)?;
    let mean = |a: &Interval, b: &Interval| a.add(b).mul(&half);
    let (a, b) = halve(&net.at, (net.p, net.q), across, |x, y| {
        std::array::from_fn(|c| mean(&x[c], &y[c]))
    });
    let (mut wa, mut wb) = (Vec::new(), Vec::new());
    for w in ways {
        let (mut ga, mut gb) = (Vec::new(), Vec::new());
        for g in &w.all {
            let (x, y) = halve(&g.at, (g.p, g.q), across, mean);
            ga.push(Grid { at: x, ..*g });
            gb.push(Grid { at: y, ..*g });
        }
        wa.push(Way { all: ga, ..*w });
        wb.push(Way { all: gb, ..*w });
    }
    Some([(Net { at: a, ..*net }, wa), (Net { at: b, ..*net }, wb)])
}

/// de Casteljau at the middle of one parameter.
fn halve<T: Copy>(
    at: &[T],
    (p, q): (usize, usize),
    across: bool,
    mean: impl Fn(&T, &T) -> T,
) -> (Vec<T>, Vec<T>) {
    let (mut a, mut b) = (at.to_vec(), at.to_vec());
    let (degree, lines) = if across { (q, p + 1) } else { (p, q + 1) };
    for l in 0..lines {
        let i = |k: usize| {
            if across {
                l * (q + 1) + k
            } else {
                k * (q + 1) + l
            }
        };
        let mut d: Vec<T> = (0..=degree).map(|k| at[i(k)]).collect();
        for r in 0..=degree {
            a[i(r)] = d[0];
            b[i(degree - r)] = d[degree - r];
            for k in 0..degree - r {
                d[k] = mean(&d[k], &d[k + 1]);
            }
        }
    }
    (a, b)
}

impl Way {
    fn positive(&self) -> bool {
        self.all.iter().all(|g| g.at.iter().all(|c| c.lo() > 0.0))
    }

    /// At a corner of the square: a coefficient there is the value there.
    fn positive_at(&self, far: bool, across: bool) -> bool {
        self.all.iter().all(|g| {
            let (i, j) = (if far { g.p } else { 0 }, if across { g.q } else { 0 });
            g.at[i * (g.q + 1) + j].lo() > 0.0
        })
    }
}

/// `C(n, k)` for every `k`, exactly.
fn binomials(n: usize) -> Option<Vec<Interval>> {
    if n > HIGHEST {
        return None;
    }
    let mut row: Vec<u64> = vec![1];
    for _ in 0..n {
        let mut next = vec![1; row.len() + 1];
        for k in 1..row.len() {
            next[k] = row[k - 1] + row[k];
        }
        row = next;
    }
    row.into_iter().map(|c| exact(c as f64)).collect()
}

impl Grid {
    /// `k·X` of a net's homogeneous coordinates `X`.
    fn of(net: &Net, k: [Interval; 4]) -> Grid {
        Grid {
            p: net.p,
            q: net.q,
            at: net
                .at
                .iter()
                .map(|c| {
                    let part: [Interval; 4] = std::array::from_fn(|i| c[i].mul(&k[i]));
                    part[0].add(&part[1]).add(&part[2]).add(&part[3])
                })
                .collect(),
        }
    }

    fn times(&self, o: &Grid) -> Option<Grid> {
        let (p, q) = (self.p + o.p, self.q + o.q);
        // Each coefficient times its binomials, the product is a plain one.
        let scaled = |g: &Grid| -> Option<Vec<Interval>> {
            let (bp, bq) = (binomials(g.p)?, binomials(g.q)?);
            Some(
                g.at.iter()
                    .enumerate()
                    .map(|(k, c)| c.mul(&bp[k / (g.q + 1)]).mul(&bq[k % (g.q + 1)]))
                    .collect(),
            )
        };
        let (a, b) = (scaled(self)?, scaled(o)?);
        let mut at: Vec<Option<Interval>> = vec![None; (p + 1) * (q + 1)];
        for (i, x) in a.iter().enumerate() {
            for (j, y) in b.iter().enumerate() {
                let to =
                    (i / (self.q + 1) + j / (o.q + 1)) * (q + 1) + i % (self.q + 1) + j % (o.q + 1);
                let term = x.mul(y);
                at[to] = Some(at[to].map_or(term, |s| s.add(&term)));
            }
        }
        let (bp, bq) = (binomials(p)?, binomials(q)?);
        let at = at
            .into_iter()
            .enumerate()
            .map(|(k, c)| c?.div(&bp[k / (q + 1)]).ok()?.div(&bq[k % (q + 1)]).ok())
            .collect::<Option<_>>()?;
        Some(Grid { p, q, at })
    }

    fn square(&self) -> Option<Grid> {
        self.times(self)
    }

    /// `self + k·o`, of one degree.
    fn plus(&self, k: Interval, o: &Grid) -> Grid {
        Grid {
            p: self.p,
            q: self.q,
            at: self
                .at
                .iter()
                .zip(&o.at)
                .map(|(a, b)| a.add(&k.mul(b)))
                .collect(),
        }
    }

    fn scaled(&self, k: Interval) -> Grid {
        Grid {
            p: self.p,
            q: self.q,
            at: self.at.iter().map(|a| a.mul(&k)).collect(),
        }
    }
}

/// The patch in the frame's terms: homogeneous, so each of degree one in the
/// weight. `z` is taken as it is stored, not as a unit: `along` is `|z|·h`,
/// `across` is `|z|·ρ` squared.
struct Placed {
    along: Grid,
    across: Grid,
    /// The distance from the origin, squared.
    away: Grid,
    weight: Grid,
    /// The weight squared.
    weight2: Grid,
    /// `|z|²` and `|z|`.
    zz: Interval,
    z: Interval,
}

impl Placed {
    fn new(net: &Net, f: &Frame) -> Option<Placed> {
        let zero = exact(0.0)?;
        let o = [exact(f.origin.x)?, exact(f.origin.y)?, exact(f.origin.z)?];
        let xyz = |v: Vector3| Some([exact(v.x)?, exact(v.y)?, exact(v.z)?]);
        let [zx, zy, zz] = xyz(f.z)?;
        // `k·(x − o)`, a linear form of the homogeneous point.
        let form = |k: [Interval; 3]| {
            let at_o = k[0].mul(&o[0]).add(&k[1].mul(&o[1])).add(&k[2].mul(&o[2]));
            Grid::of(net, [k[0], k[1], k[2], at_o.neg()])
        };
        let one = exact(1.0)?;
        let sum = |forms: [Grid; 3]| -> Option<Grid> {
            let [a, b, c] = forms;
            Some(a.square()?.plus(one, &b.square()?).plus(one, &c.square()?))
        };
        let weight = Grid::of(net, [zero, zero, zero, one]);
        let len2 = zx.mul(&zx).add(&zy.mul(&zy)).add(&zz.mul(&zz));
        Some(Placed {
            along: form([zx, zy, zz]),
            across: sum([
                form([zero, zz, zy.neg()]),
                form([zz.neg(), zero, zx]),
                form([zy, zx.neg(), zero]),
            ])?,
            away: sum([
                form([one, zero, zero]),
                form([zero, one, zero]),
                form([zero, zero, one]),
            ])?,
            weight2: weight.square()?,
            weight,
            zz: len2,
            z: len2.sqrt_nonneg(),
        })
    }
}

/// The ways the patch may be farther than `margin` from `on` (the module's
/// table). Each is enough alone. `None` where the degree is past what
/// [`binomials`] holds.
fn ways(net: &Net, on: &AnalyticSurface, margin: f64) -> Option<Vec<Way>> {
    let m = exact(margin)?;
    let g = Placed::new(net, on.frame())?;
    let one = exact(1.0)?;
    let square = |x: Interval| x.mul(&x);
    let way = |outside: bool, all: Vec<Grid>| Way { outside, all };
    let mut out = Vec::new();
    match *on {
        AnalyticSurface::Plane { .. } => {
            let by = m.mul(&g.z).neg();
            out.push(way(true, vec![g.along.plus(by, &g.weight)]));
            out.push(way(
                false,
                vec![g.along.scaled(one.neg()).plus(by, &g.weight)],
            ));
        }
        AnalyticSurface::Cylinder { radius, .. } => {
            let r = exact(radius)?;
            let far = square(r.add(&m)).mul(&g.zz);
            out.push(way(true, vec![g.across.plus(far.neg(), &g.weight2)]));
            let near = r.sub(&m);
            if near.lo() > 0.0 {
                let near = square(near).mul(&g.zz);
                out.push(way(
                    false,
                    vec![g.weight2.scaled(near).plus(one.neg(), &g.across)],
                ));
            }
        }
        AnalyticSurface::Sphere { radius, .. } => {
            let r = exact(radius)?;
            let far = square(r.add(&m));
            out.push(way(true, vec![g.away.plus(far.neg(), &g.weight2)]));
            let near = r.sub(&m);
            if near.lo() > 0.0 {
                let near = square(near);
                out.push(way(
                    false,
                    vec![g.weight2.scaled(near).plus(one.neg(), &g.away)],
                ));
            }
        }
        AnalyticSurface::Cone { half_angle, .. } => {
            let (s, c) = half_angle.sin_cos();
            let (s, c) = (worked_out(s, s.abs())?, worked_out(c, c.abs())?);
            let by = m.mul(&g.z);
            let steep = g.along.scaled(s);
            let wide = g.across.scaled(square(c));
            let past = steep.plus(by, &g.weight);
            out.push(way(true, vec![past.scaled(one.neg())]));
            out.push(way(true, vec![wide.plus(one.neg(), &past.square()?)]));
            let short = steep.plus(by.neg(), &g.weight);
            let within = short.square()?.plus(one.neg(), &wide);
            out.push(way(false, vec![short, within]));
        }
        AnalyticSurface::Torus { major, minor, .. } => {
            let (big, r) = (exact(major)?, exact(minor)?);
            if !(big.sub(&r.add(&m)).lo() > 0.0) {
                return Some(out);
            }
            // `4R²ρ²` and `S²`, both times `|z|²`.
            let ring = g
                .across
                .times(&g.weight2)?
                .scaled(exact(4.0)?.mul(&square(big)));
            let tube = |q: Interval| -> Option<Grid> {
                let s = g.away.plus(square(big).sub(&square(q)), &g.weight2);
                Some(s.square()?.scaled(g.zz))
            };
            out.push(way(true, vec![tube(r.add(&m))?.plus(one.neg(), &ring)]));
            let near = r.sub(&m);
            if near.lo() > 0.0 {
                out.push(way(false, vec![ring.plus(one.neg(), &tube(near)?)]));
            }
        }
        // A spheroid `1 + m/r` times as large, `r` its lesser half axis, has
        // every tangent plane farther out by `m` or more, and one `1 − m/r`
        // times as large farther in: past them is farther than `m`.
        AnalyticSurface::Revolved {
            meridian: Meridian::Ellipse { a, b },
            ..
        } => {
            let (a2, b2) = (square(exact(a)?), square(exact(b)?));
            let r = a.min(b);
            let of = g.across.scaled(b2).plus(a2, &g.along.square()?);
            let by = |scale: Interval| square(scale).mul(&a2.mul(&b2)).mul(&g.zz);
            // Over and under the quotient's rounding.
            let share = worked_out(margin / r, 1.0 + margin / r)?;
            out.push(way(
                true,
                vec![of.plus(by(one.add(&share)).neg(), &g.weight2)],
            ));
            let near = one.sub(&share);
            if near.lo() > 0.0 {
                out.push(way(
                    false,
                    vec![g.weight2.scaled(by(near)).plus(one.neg(), &of)],
                ));
            }
        }
        // No proof is worked out for the others: only their boxes tell.
        AnalyticSurface::Revolved { .. } | AnalyticSurface::Helicoid { .. } => {}
    }
    Some(out)
}

/// The ways the patch may lie within `by` of `on`: each of [`ways`] to be
/// farther turned round, all at once. `None` where the surface has no such
/// proof.
///
/// The cone's equation is of the lines its nappe runs along, on past the
/// apex; it is read at half the distance, and not farther than that behind
/// the apex. Of a point there nearer the apex than any of the nappe, `ρ` is
/// less than `by/√2` and `h` no more than `by/2`: the apex is within `by`.
fn within(net: &Net, on: &AnalyticSurface, by: f64) -> Option<Vec<Way>> {
    let minus = exact(1.0)?.neg();
    let way = |all: Vec<Grid>| Way {
        outside: false,
        all,
    };
    let AnalyticSurface::Cone { frame, .. } = on else {
        let not = ways(net, on, by)?;
        return (!not.is_empty()).then(|| {
            vec![way(not
                .iter()
                .flat_map(|w| &w.all)
                .map(|g| g.scaled(minus))
                .collect())]
        });
    };
    let half = 0.5 * by;
    let g = Placed::new(net, frame)?;
    let ahead = g.along.plus(exact(half)?.mul(&g.z), &g.weight);
    let not = ways(net, on, half)?;
    let [behind, outside, inside] = not.as_slice() else {
        return None;
    };
    // Not inside: short of the line by so much, or past the nappe there.
    Some(
        inside
            .all
            .iter()
            .map(|one| {
                let mut all = vec![ahead.clone(), one.scaled(minus)];
                all.extend(
                    behind
                        .all
                        .iter()
                        .chain(&outside.all)
                        .map(|g| g.scaled(minus)),
                );
                way(all)
            })
            .collect(),
    )
}

#[cfg(test)]
#[path = "standoff_tests.rs"]
mod tests;

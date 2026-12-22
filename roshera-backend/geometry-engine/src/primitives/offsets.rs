//! Curves and surfaces moved off themselves: a curve sideways in its plane or
//! by any given shift, a surface along its normal.
//!
//! Lines, arcs, planes and the round surfaces have offsets of their own kind,
//! made where each is defined. The offset of a spline is not a spline (its
//! normal has a square root in it), so what is made here is a spline through
//! or near points of the true offset, refined until it is measured to be
//! within the tolerance between those points too. It keeps the parameters of
//! what it came from. Where no offset exists -- a fold, a crease that opens --
//! it is an error, never the curve or surface unmoved.

use super::curve::{Curve, NurbsCurve, ParameterRange};
use super::surface::{GeneralNurbsSurface, RuledSurface, Surface};
use crate::math::nurbs::NurbsSurface;
use crate::math::{spline_fit, MathError, MathResult, Point3, Tolerance, Vector3};

const DEGREE: usize = 3;
/// Two directions this far apart are the same across a joint.
const SMOOTH: f64 = 1e-6;
/// How far to the side of a joint its other side is read, of the whole range.
const ASIDE: f64 = 1e-9;

fn no(why: &str) -> MathError {
    MathError::InvalidParameter(why.to_string())
}

/// A parameter at which the offset is less smooth than elsewhere.
#[derive(Clone, Copy)]
struct Joint {
    at: f64,
    /// How many derivatives of the curve or surface agree across it, 0 to 2.
    /// The offset has one fewer: with none, a corner that opens.
    smooth: usize,
}

/// The joints inside a spline's range: where it has up to two continuous
/// derivatives.
fn joints(knots: &[f64], degree: usize) -> Vec<Joint> {
    let inside = &knots[(degree + 1).min(knots.len())..knots.len().saturating_sub(degree + 1)];
    inside
        .chunk_by(|a, b| a == b)
        .map(|k| Joint {
            at: k[0],
            smooth: degree.saturating_sub(k.len()),
        })
        .filter(|j| j.smooth <= 2)
        .collect()
}

fn joints_of(curve: &dyn Curve) -> Vec<Joint> {
    let any = curve.as_any();
    if let Some(c) = any.downcast_ref::<NurbsCurve>() {
        return joints(&c.knots, c.degree);
    }
    if let Some(c) = any.downcast_ref::<super::curve::Polyline>() {
        let r = c.parameter_range();
        let n = c.segment_count();
        return (1..n)
            .map(|i| Joint {
                at: r.start + (r.end - r.start) * i as f64 / n as f64,
                smooth: 0,
            })
            .collect();
    }
    Vec::new()
}

/// The curve whose point at `t` is the point of `curve` there moved by
/// `shift(t, point, direction)`, within `tolerance`.
pub(crate) fn moved_by(
    curve: &dyn Curve,
    shift: &dyn Fn(f64, Point3, Vector3) -> MathResult<Vector3>,
    tolerance: Tolerance,
) -> MathResult<NurbsCurve> {
    const MOST: usize = 2048;
    let r = curve.parameter_range();
    let whole = r.end - r.start;
    if !(whole > 0.0 && whole.is_finite()) {
        return Err(no("a curve with no length of parameter has no offset"));
    }
    let at = |t: f64| -> MathResult<Point3> {
        let e = curve.evaluate(t)?;
        Ok(e.position + shift(t, e.position, e.derivative1)?)
    };
    let mut ends = vec![(r.start, at(r.start)?)];
    // Where the offset has a derivative the fit finds its own knots.
    for Joint { at: t, smooth } in joints_of(curve).into_iter().filter(|j| j.smooth < 2) {
        let here = at(t)?;
        if smooth == 0 && at(t - ASIDE * whole)?.distance(&here) > tolerance.distance() {
            return Err(no("the offset of a curve with a corner comes apart there"));
        }
        ends.push((t, here));
    }
    ends.push((r.end, at(r.end)?));

    let within = tolerance.distance();
    let mut out: Option<NurbsCurve> = None;
    for w in ends.windows(2) {
        let ((a, first), (b, last)) = (w[0], w[1]);
        let mut n = 32;
        let piece = loop {
            let t = |i: usize, of: usize| a + (b - a) * i as f64 / of as f64;
            let params: Vec<f64> = (0..=n).map(|i| if i == n { b } else { t(i, n) }).collect();
            let mut points = vec![first];
            for u in &params[1..n] {
                points.push(at(*u)?);
            }
            points.push(last);
            // Half for the points, so that between them there is some to spare.
            let (ctrl, knots) =
                match spline_fit::approximate(&points, &params, DEGREE, 0.5 * within)? {
                    Some(fit) => fit,
                    None => spline_fit::interpolate(&points, &params, DEGREE)?,
                };
            let weights = vec![1.0; ctrl.len()];
            let mut fit = NurbsCurve::new(DEGREE, ctrl, weights, knots)?;
            fit.range = ParameterRange::new(a, b);
            let mut close = true;
            for i in 0..n {
                let u = t(2 * i + 1, 2 * n);
                if fit.point_at(u)?.distance(&at(u)?) > within {
                    close = false;
                    break;
                }
            }
            if close {
                break fit;
            }
            n *= 2;
            if n > MOST {
                return Err(no("no spline was found within the tolerance of the offset"));
            }
        };
        out = Some(match out {
            None => piece,
            Some(so_far) => so_far
                .joined(&piece)
                .ok_or_else(|| no("the pieces of the offset do not join"))?,
        });
    }
    out.ok_or_else(|| no("a curve with no length of parameter has no offset"))
}

/// `curve` moved `distance` to its left in the plane with `normal`: along
/// `normal x direction`. An error where the offset folds back, which is where
/// the curve bends towards it more tightly than `distance`.
pub(crate) fn sideways(
    curve: &dyn Curve,
    distance: f64,
    normal: &Vector3,
    tolerance: Tolerance,
) -> MathResult<NurbsCurve> {
    let n = normal.normalize()?;
    let left = |_: f64, _: Point3, along: Vector3| -> MathResult<Vector3> {
        if n.dot(&along).abs() > 1e-6 * along.magnitude() {
            return Err(no("the curve leaves the plane it is to be offset in"));
        }
        Ok(n.cross(&along).normalize()? * distance)
    };
    const LOOKS: usize = 256;
    let r = curve.parameter_range();
    for i in 0..=LOOKS {
        let e = curve.evaluate(r.start + (r.end - r.start) * i as f64 / LOOKS as f64)?;
        let (d1, d2) = (e.derivative1, e.derivative2.unwrap_or(Vector3::ZERO));
        let speed = d1.magnitude();
        if distance * n.dot(&d1.cross(&d2)) >= speed * speed * speed {
            return Err(no("the offset folds: the curve bends more tightly than it"));
        }
    }
    moved_by(curve, &left, tolerance)
}

/// The knots at which a surface is to be fitted in pieces, along `u` and `v`.
fn surface_joints(s: &dyn Surface) -> [Vec<Joint>; 2] {
    let any = s.as_any();
    if let Some(s) = any.downcast_ref::<GeneralNurbsSurface>() {
        return [
            joints(&s.nurbs.knots_u.to_vec(), s.nurbs.degree_u),
            joints(&s.nurbs.knots_v.to_vec(), s.nurbs.degree_v),
        ];
    }
    if let Some(s) = any.downcast_ref::<RuledSurface>() {
        let mut u = joints_of(s.curve1.as_ref());
        u.extend(joints_of(s.curve2.as_ref()));
        u.sort_by(|a, b| a.at.total_cmp(&b.at));
        u.dedup_by(|b, a| {
            let same = b.at - a.at < ASIDE;
            if same {
                a.smooth = a.smooth.min(b.smooth);
            }
            same
        });
        return [u, Vec::new()];
    }
    [Vec::new(), Vec::new()]
}

/// The parameters one direction is sampled at: `n` steps in each piece.
fn steps(ends: &[f64], n: usize) -> Vec<f64> {
    let mut out = vec![ends[0]];
    for w in ends.windows(2) {
        out.extend((1..n).map(|i| w[0] + (w[1] - w[0]) * i as f64 / n as f64));
        out.push(w[1]);
    }
    out
}

/// Control points and knots of the spline through `points`, `n` steps to each
/// piece and the pieces meeting at `joints`: there it has as many derivatives
/// as an offset has.
fn through(
    points: &[Point3],
    params: &[f64],
    n: usize,
    joints: &[Joint],
) -> MathResult<(Vec<Point3>, Vec<f64>)> {
    let (mut ctrl, mut knots): (Vec<Point3>, Vec<f64>) = (Vec::new(), Vec::new());
    // Runs of pieces between the joints where the first derivative may jump.
    for run in run_ends(joints).windows(2) {
        let (from, to) = (run[0] * n, run[1] * n);
        let (points, params) = (&points[from..=to], &params[from..=to]);
        let (c, k) = if run[1] - run[0] == 1 {
            spline_fit::interpolate(points, params, DEGREE)?
        } else {
            // Each joint's knot twice, and the rest of the knots spread
            // through the pieces: `n - 2` each, but one fewer in the first.
            let mut inside = Vec::with_capacity(params.len());
            for piece in 0..run[1] - run[0] {
                let (a, b) = (params[piece * n], params[(piece + 1) * n]);
                if piece > 0 {
                    inside.extend([a, a]);
                }
                let count = n - 2 - usize::from(piece == 0);
                let share = |i: usize| (i + 1) as f64 / (count + 1) as f64;
                inside.extend((0..count).map(|i| a + (b - a) * share(i)));
            }
            spline_fit::interpolate_over(points, params, DEGREE, &inside)?
        };
        let shared = usize::from(from > 0);
        // The joint's knot is there `DEGREE` times, its control point once.
        knots.truncate(knots.len() - shared);
        knots.extend(&k[shared * (DEGREE + 1)..]);
        ctrl.extend(&c[shared..]);
    }
    Ok((ctrl, knots))
}

/// The pieces, counted from 0, that start a run: the first, each after a joint
/// where the offset's derivative may jump, and one past the last.
fn run_ends(joints: &[Joint]) -> Vec<usize> {
    let mut out = vec![0];
    out.extend(
        (0..joints.len())
            .filter(|&i| joints[i].smooth < 2)
            .map(|i| i + 1),
    );
    out.push(joints.len() + 1);
    out
}

/// The spline surface whose point at `(u, v)` is that of `s` moved along the
/// normal by `amount(u, v)`, and the furthest it was found from that. The
/// error can be more than `tolerance` only where the finest fit tried still
/// misses it.
pub(crate) fn along_normal(
    s: &dyn Surface,
    amount: &dyn Fn(f64, f64) -> f64,
    tolerance: Tolerance,
) -> MathResult<(GeneralNurbsSurface, f64)> {
    /// The most steps in one direction: over all its pieces, or in each.
    const MOST: usize = 256;
    const MOST_IN_EACH: usize = 16;
    let (bu, bv) = s.parameter_bounds();
    for (a, b) in [bu, bv] {
        if !(b > a && (b - a).is_finite()) {
            return Err(no("a surface without ends has no fitted offset"));
        }
    }
    let at = |u: f64, v: f64| -> MathResult<Point3> {
        Ok(s.point_at(u, v)? + s.normal_at(u, v)? * amount(u, v))
    };
    let [ju, jv] = surface_joints(s);
    for k in 0..5 {
        let share = |(a, b): (f64, f64)| a + (b - a) * (k as f64 + 0.5) / 5.0;
        let (u, v) = (share(bu), share(bv));
        let turn = |a: MathResult<Vector3>, b: MathResult<Vector3>| -> MathResult<()> {
            if (a? - b?).magnitude() > SMOOTH {
                return Err(no(
                    "the offset of a surface with a crease comes apart there",
                ));
            }
            Ok(())
        };
        for Joint { at: t, .. } in ju.iter().filter(|j| j.smooth == 0) {
            let aside = ASIDE * (bu.1 - bu.0);
            turn(s.normal_at(t - aside, v), s.normal_at(t + aside, v))?;
        }
        for Joint { at: t, .. } in jv.iter().filter(|j| j.smooth == 0) {
            let aside = ASIDE * (bv.1 - bv.0);
            turn(s.normal_at(u, t - aside), s.normal_at(u, t + aside))?;
        }
    }
    let ends = |b: (f64, f64), j: &[Joint]| -> Vec<f64> {
        let mut e = vec![b.0];
        e.extend(j.iter().map(|j| j.at));
        e.push(b.1);
        e
    };
    let (eu, ev) = (ends(bu, &ju), ends(bv, &jv));
    let (mut nu, mut nv) = (4, 4);
    loop {
        let (pu, pv) = (steps(&eu, nu), steps(&ev, nv));
        let mut rows = Vec::with_capacity(pu.len());
        let mut knots_v = Vec::new();
        for u in &pu {
            let row = pv
                .iter()
                .map(|v| at(*u, *v))
                .collect::<MathResult<Vec<_>>>()?;
            let (c, k) = through(&row, &pv, nv, &jv)?;
            rows.push(c);
            knots_v = k;
        }
        let count_v = rows[0].len();
        let mut net: Vec<Vec<Point3>> = Vec::new();
        let mut knots_u = Vec::new();
        for j in 0..count_v {
            let column: Vec<Point3> = rows.iter().map(|r| r[j]).collect();
            let (c, k) = through(&column, &pu, nu, &ju)?;
            net.resize(c.len(), Vec::with_capacity(count_v));
            for (row, p) in net.iter_mut().zip(c) {
                row.push(p);
            }
            knots_u = k;
        }
        let weights = vec![vec![1.0; count_v]; net.len()];
        let nurbs = NurbsSurface::new(net, weights, knots_u, knots_v, DEGREE, DEGREE)
            .map_err(|e| MathError::InvalidParameter(format!("fitted offset: {e}")))?;
        let gap = |u: f64, v: f64| -> MathResult<f64> {
            let fit = nurbs.evaluate_derivatives(u, v, 0, 0).point;
            Ok(fit.distance(&at(u, v)?))
        };
        // Half way between the samples of one direction the fit in the other
        // is exact, so each direction's miss is its own.
        let (mut miss_u, mut miss_v) = (0.0f64, 0.0f64);
        for w in pu.windows(2) {
            for v in &pv {
                miss_u = miss_u.max(gap(0.5 * (w[0] + w[1]), *v)?);
            }
        }
        for w in pv.windows(2) {
            for u in &pu {
                miss_v = miss_v.max(gap(*u, 0.5 * (w[0] + w[1]))?);
            }
        }
        let within = 0.5 * tolerance.distance();
        let finer = |n: usize, miss: f64, pieces: usize| {
            miss > within && (2 * n * pieces <= MOST || 2 * n <= MOST_IN_EACH)
        };
        let more = (
            finer(nu, miss_u, eu.len() - 1),
            finer(nv, miss_v, ev.len() - 1),
        );
        if !more.0 && !more.1 {
            return Ok((GeneralNurbsSurface { nurbs }, miss_u + miss_v));
        }
        nu *= 1 + usize::from(more.0);
        nv *= 1 + usize::from(more.1);
    }
}

/// Whether moving `s` by `distance` along its normal folds it: it bends
/// towards that side more tightly than `distance` somewhere on a grid.
pub(crate) fn folds(s: &dyn Surface, distance: f64) -> MathResult<bool> {
    const LOOKS: usize = 24;
    let ((u0, u1), (v0, v1)) = s.parameter_bounds();
    for i in 0..LOOKS * LOOKS {
        let share = |k: usize| (k as f64 + 0.5) / LOOKS as f64;
        let (u, v) = (share(i / LOOKS), share(i % LOOKS));
        let e = s.evaluate_full(u0 + (u1 - u0) * u, v0 + (v1 - v0) * v)?;
        if distance * e.k1.max(e.k2) >= 1.0 || distance * e.k1.min(e.k2) >= 1.0 {
            return Ok(true);
        }
    }
    Ok(false)
}

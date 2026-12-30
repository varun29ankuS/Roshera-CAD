//! Where a plane cuts a thread's flank.
//!
//! The flank's rulings are straight, so the plane meets each at one point in
//! closed form: with `n = (nρ out at the angle φ, nz along the axis)` and `D`
//! the plane's height over the flank's origin,
//!
//! `v(u) = (D − nz·rise·u) / (nz·slope + nρ·cos(u − φ))`.
//!
//! The cut enters and leaves the band `v0 ..= v1` where
//! `D − nz·rise·u − v·(nz·slope + nρ·cos(u − φ)) = 0` at one of its edges `v`.
//! Between the stationary points of that, `sin(u − φ) = nz·rise / (v·nρ)`, each
//! is met once at most, so every piece of the cut is found, on any number of
//! turns.

use crate::math::{Point3, Vector3};
use crate::primitives::helicoid::Helicoid;
use std::f64::consts::{PI, TAU};

/// How far past its own bounds a flank is cut, of its reach: the crossings of
/// its edges lie on the cut, not at the ends of it.
const PAST: f64 = 1e-3;

/// Pieces shorter than this, in radians, run along a ruling, which is straight.
const ALONG_RULING: f64 = 1e-9;

/// One end of a piece: the angle, and the edge of the band where it is one.
type End = (f64, Option<f64>);

/// The curves in which the plane through `origin` square to the unit `normal`
/// cuts the flank, each as points on both with chords that turn by no more than
/// `turn` and lie within `sag` of it. A plane that holds the whole of a ruling
/// gives that ruling.
pub(super) fn flank_curves(
    h: &Helicoid,
    origin: Point3,
    normal: Vector3,
    (turn, sag): (f64, f64),
) -> Vec<Vec<Point3>> {
    let f = &h.form;
    let nz = normal.dot(&f.z);
    let (nx, ny) = (normal.dot(&f.x), normal.dot(&f.y()));
    let (across, toward) = (nx.hypot(ny), ny.atan2(nx));
    let lift = (origin - f.origin).dot(&normal);
    let over = |u: f64| lift - nz * f.rise * u;
    let under = |u: f64| nz * f.slope + across * (u - toward).cos();
    let gap = |u: f64, v: f64| over(u) - v * under(u);

    let (v0, v1) = (h.v.0 * (1.0 - PAST), h.v.1 * (1.0 + PAST));
    let (u0, u1) = (h.u.0 - PAST, h.u.1 + PAST);
    let mut ends: Vec<End> = vec![(u0, None), (u1, None)];
    for v in [v0, v1] {
        let mut knots = vec![u0, u1];
        let sine = nz * f.rise / (v * across);
        if sine.abs() < 1.0 {
            for first in [toward + sine.asin(), toward + PI - sine.asin()] {
                let mut u = first + TAU * ((u0 - first) / TAU).ceil();
                while u < u1 {
                    knots.push(u);
                    u += TAU;
                }
            }
        }
        knots.sort_by(f64::total_cmp);
        for w in knots.windows(2) {
            let &[a, b] = w else { continue };
            if let Some(u) = root(&|u| gap(u, v), a, b) {
                ends.push((u, Some(v)));
            }
        }
    }
    ends.sort_by(|a, b| a.0.total_cmp(&b.0));

    let at = |(u, v): End| f.point(u, v.unwrap_or_else(|| over(u) / under(u)));
    let mut out = Vec::new();
    for w in ends.windows(2) {
        let &[a, b] = w else { continue };
        if b.0 - a.0 <= ALONG_RULING {
            // Straight from one edge of the band to the other.
            if a.1.is_some() && b.1.is_some() && a.1 != b.1 {
                out.push(vec![at(a), at(b)]);
            }
            continue;
        }
        let v = over(0.5 * (a.0 + b.0)) / under(0.5 * (a.0 + b.0));
        if !(v0..=v1).contains(&v) {
            continue;
        }
        let parts = ((b.0 - a.0) / (PI / 8.0)).ceil().max(2.0) as usize;
        let mut points = vec![at(a)];
        let mut from = a;
        for i in 1..=parts {
            let to = if i == parts {
                b
            } else {
                (a.0 + (b.0 - a.0) * i as f64 / parts as f64, None)
            };
            between(&at, from, to, (turn, sag), 0, &mut points);
            points.push(at(to));
            from = to;
        }
        out.push(points);
    }
    out
}

/// The root of `g` between `a` and `b` where it changes sign there.
fn root(g: &dyn Fn(f64) -> f64, mut a: f64, mut b: f64) -> Option<f64> {
    let below = g(a) < 0.0;
    if below == (g(b) < 0.0) {
        return None;
    }
    for _ in 0..200 {
        let mid = 0.5 * (a + b);
        if mid <= a || mid >= b {
            break;
        }
        if (g(mid) < 0.0) == below {
            a = mid;
        } else {
            b = mid;
        }
    }
    Some(if g(a).abs() <= g(b).abs() { a } else { b })
}

/// The points between two of the curve that bring its chords within bounds.
fn between(
    at: &dyn Fn(End) -> Point3,
    a: End,
    b: End,
    bounds: (f64, f64),
    depth: usize,
    out: &mut Vec<Point3>,
) {
    const DEEPEST: usize = 16;
    if depth >= DEEPEST || b.0 - a.0 <= ALONG_RULING {
        return;
    }
    let mid = (0.5 * (a.0 + b.0), None);
    let (p, m, q) = (at(a), at(mid), at(b));
    let (one, two) = (m - p, q - m);
    let off = (m - (p + (q - p) * 0.5)).magnitude();
    let bend = one.cross(&two).magnitude().atan2(one.dot(&two));
    // How far the middle is off the chord, not from the chord's own middle: a
    // curve run unevenly is not a bent one.
    let long = (q - p).magnitude();
    let aside = if long > 0.0 {
        (q - p).cross(&one).magnitude() / long
    } else {
        off
    };
    if bend <= bounds.0 && aside <= bounds.1 && depth > 0 {
        return;
    }
    between(at, a, mid, bounds, depth + 1, out);
    out.push(m);
    between(at, mid, b, bounds, depth + 1, out);
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::primitives::helicoid::HelicoidForm;

    /// Every place a flank's angle grid changes side of the plane at some
    /// distance from the axis has a curve through it, and every point of a
    /// curve is on both.
    #[test]
    fn a_plane_cuts_a_flank_wherever_they_meet() {
        for (slope, rise) in [(0.5625, 0.2), (-0.5, -0.2), (0.0, 0.3)] {
            let form =
                HelicoidForm::new(Point3::ORIGIN, (Vector3::X, Vector3::Z), slope, rise).unwrap();
            let h = Helicoid::new(form, (-2.0, 17.0), (3.2, 4.0)).unwrap();
            for (o, n) in [
                (Point3::ORIGIN, Vector3::Y),
                (Point3::new(0.0, 1.0, 0.0), Vector3::Y),
                (Point3::new(0.0, 3.6, 0.0), Vector3::Y),
                (Point3::new(0.0, 0.0, 2.1), Vector3::Z),
                (Point3::new(0.0, 0.0, 1.0), Vector3::new(0.3, -0.5, 1.0)),
                (Point3::new(0.0, 0.0, 1.0), Vector3::new(1.0, 0.2, 0.1)),
            ] {
                let n = n.normalize().unwrap();
                let curves = flank_curves(&h, o, n, (0.01, 1e-3));
                for p in curves.iter().flatten() {
                    assert!((*p - o).dot(&n).abs() < 1e-9, "{slope} {n:?}: {p:?}");
                    let (u, v) = form.invert(*p);
                    assert!((form.point(u, v) - *p).magnitude() < 1e-9);
                }
                // Along a helix: its crossings are on curves, one for one.
                for v in [3.2, 3.45, 4.0] {
                    let g = |u: f64| (form.point(u, v) - o).dot(&n);
                    let mut crossings = 0;
                    for i in 0..40_000 {
                        let u = |i: i32| -2.0 + 19.0 * (f64::from(i) + 0.137) / 40_000.137;
                        if (g(u(i)) < 0.0) == (g(u(i + 1)) < 0.0) {
                            continue;
                        }
                        crossings += 1;
                        let p = form.point(u(i), v);
                        let near = curves
                            .iter()
                            .flat_map(|c| c.windows(2))
                            .map(|w| {
                                let way = w[1] - w[0];
                                let t = (p - w[0]).dot(&way) / way.dot(&way).max(1e-30);
                                (w[0] + way * t.clamp(0.0, 1.0) - p).magnitude()
                            })
                            .fold(f64::INFINITY, f64::min);
                        assert!(near < 4e-3, "{slope} {n:?} at {v}, {}: {near}", u(i));
                    }
                    let through: usize = curves
                        .iter()
                        .map(|c| {
                            let side = |p: &Point3| form.invert(*p).1 < v;
                            c.windows(2).filter(|w| side(&w[0]) != side(&w[1])).count()
                        })
                        .sum();
                    assert_eq!(through, crossings, "{slope} {rise} {o:?} {n:?} at {v}");
                }
            }
        }
    }
}

//! Two samples of a face's outline that lie nearer each other than a footpoint is
//! searched to.
//!
//! A sample is looked for from where the one before it was found, and a footpoint
//! within a tenth of a micrometre or so is as good as any. Where a patch narrows to a
//! side a few millionths of a millimetre long (a round that is hardly wider than the
//! one it runs on across), the second end of that side is found where the first is. The
//! two are one point of the chart then, the facet on that side is left out, and the
//! faces beside it, which keep both, stand open along it.

use super::curved_cdt::UvPoint;
use crate::math::Point3;
use crate::primitives::surface::Surface;

/// Nearer than this two samples are one point, to rounding.
const ONE_POINT: f64 = 1e-7;

/// Farther apart than this two samples are never found in one place.
const FAR: f64 = 1e-3;

/// Finds samples next to each other that share a footpoint, though they are apart, and
/// looks along the chart's two directions for that of the one that misses.
pub(super) fn part(surface: &dyn Surface, points: &[Point3], uv: &mut [UvPoint]) {
    if surface.period_u().is_some() || surface.period_v().is_some() {
        return;
    }
    let n = points.len().min(uv.len());
    let on = |at: UvPoint| surface.point_at(at.0, at.1).ok();
    for i in 0..n {
        let j = (i + 1) % n;
        let (Some(&a), Some(&b)) = (points.get(i), points.get(j)) else {
            continue;
        };
        let apart = a.distance(&b);
        if !(apart > ONE_POINT && apart < FAR) {
            continue;
        }
        for (k, p) in [(i, a), (j, b)] {
            let (Some(&here), Some(&other)) = (uv.get(k), uv.get(i + j - k)) else {
                continue;
            };
            let (Some(at), Some(beside)) = (on(here), on(other)) else {
                continue;
            };
            let miss = at.distance(&p);
            if at.distance(&beside) >= 0.5 * apart || miss <= 0.25 * apart {
                continue;
            }
            let found = [true, false].map(|along_u| nearest(surface, &p, here, along_u));
            let best = found
                .into_iter()
                .flatten()
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let (Some((found, _)), Some(at)) = (best.filter(|b| b.1 < 0.5 * miss), uv.get_mut(k))
            {
                *at = found;
            }
        }
    }
}

/// The nearest place to `p` on the line of the chart through `from`, and how far it is.
fn nearest(
    surface: &dyn Surface,
    p: &Point3,
    from: UvPoint,
    along_u: bool,
) -> Option<(UvPoint, f64)> {
    const STEPS: usize = 16;
    let ((u_lo, u_hi), (v_lo, v_hi)) = surface.parameter_bounds();
    let (lo, hi) = if along_u { (u_lo, u_hi) } else { (v_lo, v_hi) };
    if !(lo.is_finite() && hi.is_finite() && hi > lo) {
        return None;
    }
    let place = |t: f64| {
        if along_u {
            (t, from.1)
        } else {
            (from.0, t)
        }
    };
    let off = |t: f64| {
        let (u, v) = place(t);
        let there = surface.point_at(u, v);
        there.map_or(f64::INFINITY, |q| q.distance(p))
    };
    let step = (hi - lo) / STEPS as f64;
    let stations = (0..=STEPS).map(|k| {
        let t = if k == STEPS { hi } else { lo + step * k as f64 };
        (t, off(t))
    });
    let mut best = stations.min_by(|a, b| a.1.total_cmp(&b.1))?;
    let (mut a, mut b) = ((best.0 - step).max(lo), (best.0 + step).min(hi));
    for _ in 0..60 {
        let third = (b - a) / 3.0;
        let (one, two) = (a + third, b - third);
        if off(one) <= off(two) {
            b = two;
        } else {
            a = one;
        }
    }
    let middle = 0.5 * (a + b);
    let there = off(middle);
    if there < best.1 {
        best = (middle, there);
    }
    Some((place(best.0), best.1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::nurbs::NurbsSurface;
    use crate::primitives::surface::GeneralNurbsSurface;

    /// A flat patch 10 long whose far side is `end` long.
    fn patch(end: f64) -> GeneralNurbsSurface {
        let at = |x: f64, y: f64| Point3::new(x, y, 0.0);
        let net = vec![
            vec![at(0.0, 0.0), at(0.0, 10.0)],
            vec![at(1.0, 0.0), at(end, 10.0)],
        ];
        let knots = vec![0.0, 0.0, 1.0, 1.0];
        let ones = vec![vec![1.0; 2]; 2];
        GeneralNurbsSurface {
            nurbs: NurbsSurface::new(net, ones, knots.clone(), knots, 1, 1).unwrap(),
        }
    }

    #[test]
    fn the_two_ends_of_a_side_millionths_long_are_two_places() {
        for end in [2e-7, 2e-6, 1e-5, 5e-4] {
            let on = patch(end);
            let points = [
                Point3::new(0.0, 0.0, 0.0),
                Point3::new(1.0, 0.0, 0.0),
                Point3::new(end, 10.0, 0.0),
                Point3::new(0.0, 10.0, 0.0),
            ];
            let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
            // Either end found where the other is.
            for (k, other) in [(2, 3), (3, 2)] {
                let mut uv = corners;
                uv[k] = corners[other];
                part(&on, &points, &mut uv);
                for (got, want) in uv.iter().zip(corners) {
                    let off = (got.0 - want.0).hypot(got.1 - want.1);
                    assert!(off < 1e-6, "{end}: {got:?}, not {want:?}");
                }
            }
            // What was found right stays.
            let mut uv = corners;
            part(&on, &points, &mut uv);
            assert_eq!(uv, corners);
        }
    }

    #[test]
    fn a_side_that_is_one_point_stays_one() {
        let on = patch(0.0);
        let top = Point3::new(0.0, 10.0, 0.0);
        let points = [Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0), top, top];
        let mut uv = [(0.0, 0.0), (1.0, 0.0), (0.5, 1.0), (0.5, 1.0)];
        let before = uv;
        part(&on, &points, &mut uv);
        assert_eq!(uv, before);
    }
}

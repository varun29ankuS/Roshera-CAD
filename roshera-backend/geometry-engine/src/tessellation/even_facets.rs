//! Facets as near equal-sided as their points allow, whatever chart they
//! were laid out in.
//!
//! A triangulation that is Delaunay in a chart is Delaunay on the surface
//! only where the chart keeps angles. One that draws a hyperboloid's waist
//! sixteen times as wide as it is tall joins points far apart up it to ones
//! hardly apart round it, in facets a tenth as wide as long that stand well
//! off the surface. Here every edge inside the face is turned to the other
//! diagonal of its two facets where the angles facing it, in space, are
//! together more than a half turn (C. Lawson, *Software for C¹ surface
//! interpolation*, 1977). The four angles so faced and their four
//! neighbours are a quadrilateral's, together at most a whole turn, so an
//! edge just turned is not turned back.

// Reason: corners are read by positions 0..3 taken modulo 3, and facets by
// indices this module's own table holds.
#![allow(clippy::indexing_slicing)]

use crate::math::Point3;
use std::collections::HashMap;

/// How far below nothing the two cotangents' sum must be: past rounding.
const PAST: f64 = 1e-9;

fn key(a: usize, b: usize) -> (usize, usize) {
    (a.min(b), a.max(b))
}

/// `triangles` of the points at `at`, drawn at `drawn` in their chart, with
/// their edges turned; the outline's, with a facet on one side alone, stay. A
/// turned edge's facets keep the chart's winding, so the triangulation still
/// covers what it did.
pub(super) fn evened(
    mut triangles: Vec<[usize; 3]>,
    at: &[Point3],
    drawn: &[(f64, f64)],
) -> Vec<[usize; 3]> {
    let mut users: HashMap<(usize, usize), Vec<usize>> =
        HashMap::with_capacity(2 * triangles.len());
    for (t, tri) in triangles.iter().enumerate() {
        for k in 0..3 {
            users
                .entry(key(tri[k], tri[(k + 1) % 3]))
                .or_default()
                .push(t);
        }
    }
    let winding = |t: [usize; 3]| {
        let [a, b, c] = t.map(|i| drawn[i]);
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    };
    // The cotangent of the angle at `c` between the ways to `a` and `b`.
    let cot = |c: usize, a: usize, b: usize| {
        let (u, v) = (at[a] - at[c], at[b] - at[c]);
        u.dot(&v) / u.cross(&v).magnitude().max(f64::MIN_POSITIVE)
    };
    let mut ask: Vec<(usize, usize)> = triangles
        .iter()
        .flat_map(|t| (0..3).map(|k| (t[k], t[(k + 1) % 3])))
        .filter(|(a, b)| a < b)
        .collect();
    // In a plane each turn raises the smallest angle, and that ends it; a
    // bound for a face bent more than its facets follow.
    let mut left = 16 * ask.len();
    while let Some((a, b)) = ask.pop() {
        if left == 0 {
            break;
        }
        left -= 1;
        let Some(&[s, t]) = users.get(&key(a, b)).map(Vec::as_slice) else {
            continue;
        };
        // The facet that runs from `a` to `b`, and the corners across.
        let runs =
            |f: usize| (0..3).find(|&k| triangles[f][k] == a && triangles[f][(k + 1) % 3] == b);
        let ((one, k), two) = match (runs(s), runs(t)) {
            (Some(k), None) => ((s, k), t),
            (None, Some(k)) => ((t, k), s),
            _ => continue,
        };
        let c = triangles[one][(k + 2) % 3];
        let Some(&d) = triangles[two].iter().find(|&&i| i != a && i != b) else {
            continue;
        };
        if !(cot(c, a, b) + cot(d, a, b) < -PAST) || users.contains_key(&key(c, d)) {
            continue;
        }
        let was = winding(triangles[one]);
        let (first, second) = ([c, a, d], [d, b, c]);
        if !(was * winding(first) > 0.0 && was * winding(second) > 0.0) {
            continue;
        }
        triangles[one] = first;
        triangles[two] = second;
        users.remove(&key(a, b));
        users.insert(key(c, d), vec![one, two]);
        // `a`–`d` was the second's, `b`–`c` the first's.
        for (edge, from, to) in [(key(a, d), two, one), (key(b, c), one, two)] {
            for f in users.get_mut(&edge).into_iter().flatten() {
                if *f == from {
                    *f = to;
                }
            }
        }
        ask.extend([key(a, d), key(d, b), key(b, c), key(c, a)]);
    }
    triangles
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tessellation::curved_cdt::triangulate_segments;

    /// A square of points laid out in a chart sixteen times as wide: the
    /// facets come out as even as the points allow and cover the square once,
    /// the outline's sides still among them.
    #[test]
    fn facets_laid_out_in_a_stretched_chart_come_out_even() {
        let n = 12;
        let mut at = Vec::new();
        for i in 0..=n {
            for j in 0..=n {
                // Rows half a step on, as rings are set.
                let on = if j % 2 == 1 && i < n && i > 0 {
                    0.5
                } else {
                    0.0
                };
                at.push(Point3::new(f64::from(i) + on, f64::from(j), 0.0));
            }
        }
        let id = |i: i32, j: i32| (i * (n + 1) + j) as usize;
        let mut outline = Vec::new();
        for k in 0..n {
            outline.push([id(0, k), id(0, k + 1)]);
            outline.push([id(n, k), id(n, k + 1)]);
            outline.push([id(k, 0), id(k + 1, 0)]);
            outline.push([id(k, n), id(k + 1, n)]);
        }
        let drawn: Vec<(f64, f64)> = at.iter().map(|p| (16.0 * p.x, p.y)).collect();
        let widest = |tris: &[[usize; 3]]| {
            tris.iter()
                .flat_map(|t| (0..3).map(|k| [t[k], t[(k + 1) % 3], t[(k + 2) % 3]]))
                .map(|[a, b, c]| {
                    let (u, v) = (at[b] - at[a], at[c] - at[a]);
                    u.cross(&v).magnitude().atan2(u.dot(&v)).to_degrees()
                })
                .fold(0.0, f64::max)
        };
        let area = |tris: &[[usize; 3]]| -> f64 {
            tris.iter()
                .map(|t| {
                    let [a, b, c] = t.map(|i| at[i]);
                    0.5 * (b - a).cross(&(c - a)).z
                })
                .sum()
        };
        let (laid, split) = triangulate_segments(&drawn, &outline).expect("triangulated");
        assert!(split.is_empty());
        let even = evened(laid.clone(), &at, &drawn);
        let (had, has) = (widest(&laid), widest(&even));
        assert!(had > 120.0, "the chart lays them even: {had}");
        assert!(has < 110.0, "{has} from {had}");
        assert_eq!(even.len(), laid.len());
        assert!((area(&even).abs() - f64::from(n * n)).abs() < 1e-9);
        for s in &outline {
            assert!(even.iter().any(|t| s.iter().all(|e| t.contains(e))));
        }
        // Nothing is left to turn.
        assert_eq!(evened(even.clone(), &at, &drawn), even);
    }
}

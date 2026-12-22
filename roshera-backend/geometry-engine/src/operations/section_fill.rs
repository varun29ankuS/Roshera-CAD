//! Filling a section's outlines with triangles, when the tessellator's
//! triangulator will not.
//!
//! `cdt` refuses, or fills the wrong side of, some outlines that touch or
//! nearly touch themselves, and a section through real parts has many: on
//! CADGenBench part 134 it filled 253 mm² more than the outlines hold, and
//! the section was drawn so. Ear clipping with exact orientation tests has no
//! such cases (Meisters 1975; holes joined to the outline by a bridge first,
//! Eberly, *Triangulation by Ear Clipping*). It is quadratic, which a drawing's
//! few thousand points do not feel. Whichever made the triangles, they are
//! kept only if their area is the outlines' own.

// Every index here is a position in `points` handed in with them, or in a ring
// taken modulo its length.
#![allow(clippy::indexing_slicing)]

use crate::math::{Orientation, Vector2};

type P = (f64, f64);

fn turn(a: P, b: P, c: P) -> Orientation {
    let v = |p: P| Vector2::new(p.0, p.1);
    crate::math::orient2d(&v(a), &v(b), &v(c))
}

/// Twice the signed area of a closed outline.
fn twice_area(points: &[P], ring: &[usize]) -> f64 {
    let Some(&first) = ring.first() else {
        return 0.0;
    };
    let o = points[first];
    ring.iter()
        .zip(ring.iter().cycle().skip(1))
        .map(|(&i, &j)| {
            let (a, b) = (points[i], points[j]);
            (a.0 - o.0) * (b.1 - o.1) - (b.0 - o.0) * (a.1 - o.1)
        })
        .sum()
}

/// Whether the triangles cover the outline less its holes, once: their area
/// is the same to a part in a million.
pub(super) fn fills(points: &[P], rings: &[Vec<usize>], tris: &[[usize; 3]]) -> bool {
    let mut areas = rings.iter().map(|r| twice_area(points, r).abs());
    let want = areas.next().unwrap_or(0.0) - areas.sum::<f64>();
    let got: f64 = tris
        .iter()
        .map(|t| twice_area(points, t.as_slice()).abs())
        .sum();
    want > 0.0 && (got - want).abs() <= 1e-6 * want
}

/// Triangulate the first ring less the others by ear clipping. `None` when
/// the rings cross, so that no ear is left.
pub(super) fn clip_ears(points: &[P], rings: &[Vec<usize>]) -> Option<Vec<[usize; 3]>> {
    let (outer, holes) = rings.split_first()?;
    let mut ring = wound(points, outer, true);
    let mut holes: Vec<Vec<usize>> = holes.iter().map(|h| wound(points, h, false)).collect();
    // Rightmost hole first: its bridge cannot cross a hole not yet joined.
    let right = |h: &[usize]| {
        h.iter()
            .enumerate()
            .max_by(|a, b| points[*a.1].0.total_cmp(&points[*b.1].0))
            .map(|(k, &i)| (k, points[i].0))
    };
    holes.sort_by(|a, b| {
        let x = |h: &[usize]| right(h).map_or(f64::NEG_INFINITY, |r| r.1);
        x(b).total_cmp(&x(a))
    });
    for hole in holes {
        let (k, _) = right(&hole)?;
        let at = bridge(points, &ring, hole[k])?;
        let mut joined = Vec::with_capacity(ring.len() + hole.len() + 2);
        joined.extend_from_slice(&ring[..=at]);
        joined.extend_from_slice(&hole[k..]);
        joined.extend_from_slice(&hole[..=k]);
        joined.extend_from_slice(&ring[at..]);
        ring = joined;
    }
    let mut tris = Vec::with_capacity(ring.len());
    let mut k = 0;
    let mut passed = 0;
    while ring.len() > 3 {
        let n = ring.len();
        k %= n;
        let (i, j, l) = (ring[(k + n - 1) % n], ring[k], ring[(k + 1) % n]);
        let (a, b, c) = (points[i], points[j], points[l]);
        let ear = match turn(a, b, c) {
            Orientation::CounterClockwise => !ring.iter().any(|&m| {
                let p = points[m];
                // The bridges' copies of the ear's own corners are not in it.
                p != a
                    && p != b
                    && p != c
                    && turn(a, b, p) != Orientation::Clockwise
                    && turn(b, c, p) != Orientation::Clockwise
                    && turn(c, a, p) != Orientation::Clockwise
            }),
            // A point along a side, or a spike there and back: no area.
            Orientation::Collinear => {
                ring.remove(k);
                passed = 0;
                k = k.saturating_sub(1);
                continue;
            }
            Orientation::Clockwise => false,
        };
        if ear {
            tris.push([i, j, l]);
            ring.remove(k);
            passed = 0;
            // On past the next corner: clipping one corner over and over
            // gives a fan of slivers.
        } else {
            passed += 1;
            if passed > n {
                return None;
            }
        }
        k += 1;
    }
    if let [i, j, l] = ring[..] {
        if turn(points[i], points[j], points[l]) == Orientation::CounterClockwise {
            tris.push([i, j, l]);
        }
    }
    Some(tris)
}

fn wound(points: &[P], ring: &[usize], left: bool) -> Vec<usize> {
    let mut r = ring.to_vec();
    if (twice_area(points, ring) > 0.0) != left {
        r.reverse();
    }
    r
}

/// The place in `ring` a hole's rightmost point `m` can be joined to: the
/// ring's edge nearest to the right of it is found, then the ring's corner in
/// the triangle between them that `m` sees at the shallowest angle.
fn bridge(points: &[P], ring: &[usize], m: usize) -> Option<usize> {
    let p = points[m];
    let n = ring.len();
    let mut best: Option<(f64, usize)> = None;
    for k in 0..n {
        let (a, b) = (points[ring[k]], points[ring[(k + 1) % n]]);
        // The ring runs with its inside on the left: the edge to the right of
        // an inside point runs up.
        if !(a.1 <= p.1 && p.1 <= b.1) || a.1 == b.1 {
            continue;
        }
        if turn(a, b, p) == Orientation::Clockwise {
            continue;
        }
        let x = a.0 + (b.0 - a.0) * ((p.1 - a.1) / (b.1 - a.1));
        if best.is_none_or(|(x0, _)| x < x0) {
            best = Some((x, if a.0 > b.0 { k } else { (k + 1) % n }));
        }
    }
    let (x, corner) = best?;
    let q = points[ring[corner]];
    let hit = (x, p.1);
    let (t0, t1, t2) = if q.1 > p.1 { (p, hit, q) } else { (p, q, hit) };
    let within = |r: P| {
        turn(t0, t1, r) != Orientation::Clockwise
            && turn(t1, t2, r) != Orientation::Clockwise
            && turn(t2, t0, r) != Orientation::Clockwise
    };
    let slope = |r: P| ((r.1 - p.1) / (r.0 - p.0)).abs();
    let mut pick = corner;
    for k in 0..n {
        let r = points[ring[k]];
        if r == q || r.0 <= p.0 || !within(r) {
            continue;
        }
        let (a, b) = (points[ring[(k + n - 1) % n]], points[ring[(k + 1) % n]]);
        // Only a corner that turns inwards can stand in the way.
        if turn(a, r, b) == Orientation::CounterClockwise {
            continue;
        }
        let best = points[ring[pick]];
        if slope(r) < slope(best) || (slope(r) == slope(best) && r.0 < best.0) {
            pick = k;
        }
    }
    Some(pick)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(points: &mut Vec<P>, of: &[P]) -> Vec<usize> {
        points.extend_from_slice(of);
        (points.len() - of.len()..points.len()).collect()
    }

    fn circle(c: P, r: f64, n: usize) -> Vec<P> {
        (0..n)
            .map(|i| {
                let t = std::f64::consts::TAU * i as f64 / n as f64;
                (c.0 + r * t.cos(), c.1 + r * t.sin())
            })
            .collect()
    }

    #[test]
    fn a_plate_with_a_grid_of_holes_is_filled() {
        let mut p = Vec::new();
        let mut rings = vec![ring(
            &mut p,
            &[(0.0, 0.0), (60.0, 0.0), (60.0, 40.0), (0.0, 40.0)],
        )];
        for i in 0..5 {
            for j in 0..3 {
                let hole = circle((10.0 + 10.0 * i as f64, 10.0 + 10.0 * j as f64), 4.0, 64);
                rings.push(ring(&mut p, &hole));
            }
        }
        let tris = clip_ears(&p, &rings).expect("ears");
        assert!(fills(&p, &rings, &tris));
    }

    /// An outline pinched to a point, and one whose hole touches it.
    #[test]
    fn outlines_that_touch_themselves_are_filled() {
        let mut p = Vec::new();
        let pinched = [
            (0.0, 0.0),
            (10.0, 0.0),
            (10.0, 10.0),
            (20.0, 10.0),
            (20.0, 20.0),
            (10.0, 20.0),
            (10.0, 10.0),
            (0.0, 10.0),
        ];
        let rings = vec![ring(&mut p, &pinched)];
        let tris = clip_ears(&p, &rings).expect("ears");
        assert!(fills(&p, &rings, &tris));

        let mut p = Vec::new();
        let rings = vec![
            ring(
                &mut p,
                &[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)],
            ),
            ring(&mut p, &[(10.0, 5.0), (5.0, 7.0), (5.0, 3.0)]),
        ];
        let tris = clip_ears(&p, &rings).expect("ears");
        assert!(fills(&p, &rings, &tris));
    }

    #[test]
    fn a_crossed_outline_is_not_passed_off_as_filled() {
        let mut p = Vec::new();
        let rings = vec![ring(
            &mut p,
            &[(0.0, 0.0), (3.0, 2.0), (3.0, 0.0), (0.0, 1.0)],
        )];
        let made = clip_ears(&p, &rings).unwrap_or_default();
        assert!(!fills(&p, &rings, &made));
    }
}

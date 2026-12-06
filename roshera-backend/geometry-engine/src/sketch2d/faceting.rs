//! Faceted-arc detection: a chain of straight segments standing in for a
//! circular arc (Varun 2026-12-04: "why are cylinders looking like
//! polygons? every fillet too").
//!
//! When arcs were refused, agents drew bores, rounds and R-ends as closed
//! polylines with a vertex every few degrees. The solid then carries one
//! planar strip face per segment -- the vertical lines in the viewport are
//! real B-Rep edges between them -- and a drawing can never dimension the
//! result as Ø or R. The kernel refuses the stand-in and names the exact
//! arc to send instead.
//!
//! # The test
//!
//! A run of consecutive polyline vertices is a FACETED ARC when all of
//! these hold:
//!
//! 1. **uniform sampling** -- every segment of the run has the same length
//!    and every interior vertex turns the same way by the same angle,
//!    within the rounding of hand-typed coordinates ([`CHORD_TOL`],
//!    [`TURN_TOL`]). Equal chords and equal turning are the signature of
//!    points placed on a circle at a fixed angular step; a smooth
//!    non-circular curve (an airfoil, an involute) changes curvature and
//!    breaks it within a few vertices.
//! 2. **fine facets** -- the turn at each vertex is at most
//!    [`MAX_FACET_TURN`] (15°, at least 24 facets per full circle). Every
//!    deliberate polygon turns more: a hexagon 60°, an octagon 45°, a
//!    dodecagon 30°, a 16-gon 22.5°.
//! 3. **a real arc** -- the run spans at least [`MIN_RUN_VERTICES`]
//!    vertices and turns through at least [`MIN_TOTAL_TURN`] (30°) in all,
//!    so a gently curving chain that happens to be locally even never
//!    reads as an arc.
//! 4. **co-circular** -- every vertex of the run lies on the circle
//!    through its first, middle and last vertex within [`FIT_TOL`].
//!
//! The run is then extended over the neighbouring vertices that also lie
//! on that circle and keep turning the same way (an agent's R100 end is
//! often bounded by vertices that are on the circle but at an uneven
//! step, like the flat's end point), so the suggested arc runs exactly
//! from where the facets start to where they stop.
//!
//! Indexing into the vertex, segment-length and claim arrays uses indices
//! bounded by the polyline's vertex count (every index is taken mod `n`).
#![allow(clippy::indexing_slicing)]

use super::Point2d;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// Largest turn per vertex that still reads as a facet (15°).
pub const MAX_FACET_TURN: f64 = PI / 12.0;
/// Smallest turn per vertex that counts as turning at all; below it two
/// segments are collinear (0.05°).
const MIN_FACET_TURN: f64 = 0.05 * PI / 180.0;
/// Turning angles of one run agree within this (radians): hand-typed
/// coordinates rounded to 1e-3 mm on 1 mm chords move a turn by ~2e-3.
pub const TURN_TOL: f64 = 3e-3;
/// Chord lengths of one run agree within this fraction (or 2e-3 mm).
pub const CHORD_TOL: f64 = 3e-3;
/// Minimum vertices in a faceted run (three segments).
pub const MIN_RUN_VERTICES: usize = 4;
/// Minimum total turn of a faceted run (30°).
pub const MIN_TOTAL_TURN: f64 = PI / 6.0;
/// Vertices lie on the fitted circle within this (mm), or 1e-4 of the
/// radius for very large arcs.
pub const FIT_TOL: f64 = 2e-3;

/// One run of polyline vertices that stands in for a circular arc.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FacetedArc {
    /// Index of the run's first vertex.
    pub first_vertex: usize,
    /// Index of the run's last vertex (may be below `first_vertex` when
    /// the run wraps the end of a closed polyline).
    pub last_vertex: usize,
    /// Vertices in the run.
    pub vertex_count: usize,
    /// Fitted centre.
    pub center: [f64; 2],
    /// Fitted radius.
    pub radius: f64,
    /// The run turns counter-clockwise.
    pub ccw: bool,
    /// Turn per facet (degrees).
    pub facet_turn_deg: f64,
    /// Total turn of the run (degrees).
    pub total_turn_deg: f64,
    /// Largest distance of a run vertex from the fitted circle (mm).
    pub max_deviation: f64,
    /// The run covers the whole closed polyline: it is a faceted CIRCLE.
    pub full_circle: bool,
    /// The run's first vertex (the arc's start).
    pub start: [f64; 2],
    /// The run's last vertex (the arc's end).
    pub end: [f64; 2],
}

fn sub(a: Point2d, b: Point2d) -> [f64; 2] {
    [a.x - b.x, a.y - b.y]
}

fn len(v: [f64; 2]) -> f64 {
    v[0].hypot(v[1])
}

/// Signed turn from segment `a` to segment `b`.
fn turn(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] * b[1] - a[1] * b[0]).atan2(a[0] * b[0] + a[1] * b[1])
}

/// Circle through three points, `None` when they are collinear.
fn circumcircle(a: Point2d, b: Point2d, c: Point2d) -> Option<([f64; 2], f64)> {
    let d = 2.0 * (a.x * (b.y - c.y) + b.x * (c.y - a.y) + c.x * (a.y - b.y));
    if d.abs() < 1e-12 {
        return None;
    }
    let a2 = a.x * a.x + a.y * a.y;
    let b2 = b.x * b.x + b.y * b.y;
    let c2 = c.x * c.x + c.y * c.y;
    let ux = (a2 * (b.y - c.y) + b2 * (c.y - a.y) + c2 * (a.y - b.y)) / d;
    let uy = (a2 * (c.x - b.x) + b2 * (a.x - c.x) + c2 * (b.x - a.x)) / d;
    let r = (a.x - ux).hypot(a.y - uy);
    r.is_finite().then_some(([ux, uy], r))
}

/// Every run of `points` that stands in for a circular arc (see the module
/// doc for the test). `closed` treats the last vertex as joined to the
/// first. Runs are reported in vertex order and never overlap.
pub fn faceted_arcs(points: &[Point2d], closed: bool) -> Vec<FacetedArc> {
    let n = points.len();
    if n < MIN_RUN_VERTICES {
        return Vec::new();
    }
    // Segment k runs from vertex k to vertex k+1 (mod n when closed).
    let seg_count = if closed { n } else { n - 1 };
    let seg = |k: usize| sub(points[(k + 1) % n], points[k % n]);
    // Turn at vertex v is between segment v-1 and segment v; defined for
    // every vertex of a closed polyline, interior vertices of an open one.
    let turn_at = |v: usize| -> Option<f64> {
        if !closed && (v == 0 || v + 1 >= n) {
            return None;
        }
        let prev = seg((v + n - 1) % n);
        let next = seg(v % n);
        if len(prev) <= 0.0 || len(next) <= 0.0 {
            return None;
        }
        Some(turn(prev, next))
    };
    // A 15-degree step is the common hand-faceting (6 segments a quarter
    // turn): inclusive, within the turn tolerance.
    let is_facet_turn = |t: f64| t.abs() >= MIN_FACET_TURN && t.abs() <= MAX_FACET_TURN + TURN_TOL;
    let chords_agree = |a: f64, b: f64| (a - b).abs() <= (CHORD_TOL * a.max(b)).max(2e-3);

    // Grow maximal uniform runs of SEGMENTS: segment k joins the run of
    // segment k-1 when the turn between them (at vertex k) is a facet turn
    // agreeing with the run's turn, and its length agrees with the run's
    // chord. A closed polyline is scanned from a vertex where uniformity
    // breaks, so a run that wraps vertex 0 is found whole; with no break
    // at all the polyline is one uniform run -- a faceted circle.
    let seg_len: Vec<f64> = (0..seg_count).map(|k| len(seg(k))).collect();
    let local_turn = |k: usize| -> Option<f64> {
        let t = turn_at(k % n)?;
        is_facet_turn(t).then_some(t)
    };
    let offset = if closed {
        (0..seg_count)
            .find(|&k| {
                local_turn(k).is_none()
                    || !chords_agree(seg_len[(k + seg_count - 1) % seg_count], seg_len[k])
            })
            .unwrap_or(0)
    } else {
        0
    };
    let mut runs: Vec<(usize, usize)> = Vec::new(); // (first segment, segment count)
    let mut run: Option<(usize, usize, f64, Option<f64>)> = None; // (first, count, chord, turn)
    for i in 0..seg_count {
        let k = (offset + i) % seg_count;
        let extended = match run.as_mut() {
            Some((_, count, chord, run_turn)) => {
                let fits = local_turn(k).filter(|&t| {
                    chords_agree(*chord, seg_len[k])
                        && match run_turn {
                            Some(rt) => (t - *rt).abs() <= TURN_TOL && t.signum() == rt.signum(),
                            None => true,
                        }
                });
                match fits {
                    Some(t) => {
                        *count += 1;
                        if run_turn.is_none() {
                            *run_turn = Some(t);
                        }
                        true
                    }
                    None => false,
                }
            }
            None => false,
        };
        if !extended {
            if let Some((first, count, _, _)) = run.take() {
                runs.push((first, count));
            }
            run = Some((k, 1, seg_len[k], None));
        }
    }
    if let Some((first, count, _, _)) = run.take() {
        runs.push((first, count));
    }
    runs.retain(|&(_, count)| count + 1 >= MIN_RUN_VERTICES);

    let mut out: Vec<FacetedArc> = Vec::new();
    let mut claimed = vec![false; n];
    for (first_seg, count) in runs {
        let full = closed && count >= seg_count;
        // Vertices first_seg ..= first_seg + count (mod n).
        let mut verts: Vec<usize> = (0..=count.min(n - 1))
            .map(|i| (first_seg + i) % n)
            .collect();
        if full {
            verts = (0..n).collect();
        }
        // Runs share at most an end vertex (two tangent arcs meet there).
        if !full && verts[1..verts.len() - 1].iter().any(|v| claimed[*v]) {
            continue;
        }
        let (a, b, c) = (
            points[verts[0]],
            points[verts[verts.len() / 2]],
            points[*verts.last().unwrap_or(&verts[0])],
        );
        let Some((center, radius)) = circumcircle(a, b, c) else {
            continue;
        };
        let fit_tol = FIT_TOL.max(1e-4 * radius);
        let on_circle =
            |v: usize| ((points[v].x - center[0]).hypot(points[v].y - center[1]) - radius).abs();
        if verts.iter().any(|&v| on_circle(v) > fit_tol) {
            continue;
        }
        let direction = turn_at(verts[1]).map(f64::signum).unwrap_or(0.0);
        // Extend over neighbours on the circle that keep the direction.
        if !full {
            loop {
                let first = verts[0];
                if !closed && first == 0 {
                    break;
                }
                let prev = (first + n - 1) % n;
                if claimed[prev] || verts.contains(&prev) || on_circle(prev) > fit_tol {
                    break;
                }
                let t = turn(sub(points[first], points[prev]), seg(first));
                if t.signum() != direction || t.abs() > MAX_FACET_TURN + TURN_TOL {
                    break;
                }
                verts.insert(0, prev);
            }
            loop {
                let last = *verts.last().unwrap_or(&verts[0]);
                if !closed && last + 1 >= n {
                    break;
                }
                let next = (last + 1) % n;
                if claimed[next] || verts.contains(&next) || on_circle(next) > fit_tol {
                    break;
                }
                let before = verts[verts.len() - 2];
                let t = turn(
                    sub(points[last], points[before]),
                    sub(points[next], points[last]),
                );
                if t.signum() != direction || t.abs() > MAX_FACET_TURN + TURN_TOL {
                    break;
                }
                verts.push(next);
            }
        }
        // Total turn = angle swept about the centre.
        let ang = |v: usize| (points[v].y - center[1]).atan2(points[v].x - center[0]);
        let mut total = 0.0;
        for w in verts.windows(2) {
            let mut d = ang(w[1]) - ang(w[0]);
            while d > PI {
                d -= 2.0 * PI;
            }
            while d < -PI {
                d += 2.0 * PI;
            }
            total += d;
        }
        if full {
            total = 2.0 * PI * direction;
        }
        if total.abs() < MIN_TOTAL_TURN {
            continue;
        }
        let max_deviation = verts.iter().map(|&v| on_circle(v)).fold(0.0, f64::max);
        for &v in &verts {
            claimed[v] = true;
        }
        let first_vertex = verts[0];
        let last_vertex = *verts.last().unwrap_or(&first_vertex);
        out.push(FacetedArc {
            first_vertex,
            last_vertex,
            vertex_count: verts.len(),
            center,
            radius,
            ccw: direction > 0.0,
            facet_turn_deg: (total / (verts.len().max(2) - 1) as f64).abs().to_degrees(),
            total_turn_deg: total.abs().to_degrees(),
            max_deviation,
            full_circle: full,
            start: [points[first_vertex].x, points[first_vertex].y],
            end: [points[last_vertex].x, points[last_vertex].y],
        });
    }
    out.sort_by_key(|f| f.first_vertex);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f64, y: f64) -> Point2d {
        Point2d::new(x, y)
    }

    /// Line 3 of the CADGenBench 101 program (2026-12-04): the Ø200 D-base
    /// drawn as 26 points, R100 ends sampled every 6° to 3 decimals.
    fn cg101_d_base() -> Vec<Point2d> {
        [
            [84.1665, -54.0],
            [86.603, -50.0],
            [91.355, -40.674],
            [95.106, -30.902],
            [97.815, -20.791],
            [99.452, -10.453],
            [100.0, 0.0],
            [99.452, 10.453],
            [97.815, 20.791],
            [95.106, 30.902],
            [91.355, 40.674],
            [86.603, 50.0],
            [84.1665, 54.0],
            [-84.1665, 54.0],
            [-86.603, 50.0],
            [-91.355, 40.674],
            [-95.106, 30.902],
            [-97.815, 20.791],
            [-99.452, 10.453],
            [-100.0, 0.0],
            [-99.452, -10.453],
            [-97.815, -20.791],
            [-95.106, -30.902],
            [-91.355, -40.674],
            [-86.603, -50.0],
            [-84.1665, -54.0],
        ]
        .iter()
        .map(|q| p(q[0], q[1]))
        .collect()
    }

    fn regular(n: usize, r: f64) -> Vec<Point2d> {
        (0..n)
            .map(|i| {
                let a = 2.0 * PI * i as f64 / n as f64;
                p(r * a.cos(), r * a.sin())
            })
            .collect()
    }

    #[test]
    fn the_cg101_d_base_is_two_faceted_r100_arcs_from_flat_end_to_flat_end() {
        let arcs = faceted_arcs(&cg101_d_base(), true);
        assert_eq!(arcs.len(), 2, "{arcs:#?}");
        for a in &arcs {
            assert!((a.radius - 100.0).abs() < 0.01, "radius {}", a.radius);
            assert!(a.center[0].abs() < 0.01 && a.center[1].abs() < 0.01);
            assert!(!a.full_circle);
            assert_eq!(a.vertex_count, 13, "{a:?}");
        }
        assert_eq!((arcs[0].first_vertex, arcs[0].last_vertex), (0, 12));
        assert_eq!((arcs[1].first_vertex, arcs[1].last_vertex), (13, 25));
        assert_eq!(arcs[0].start, [84.1665, -54.0]);
        assert_eq!(arcs[0].end, [84.1665, 54.0]);
        assert!(arcs[0].ccw && arcs[1].ccw);
    }

    #[test]
    fn a_faceted_bore_is_a_full_circle() {
        let arcs = faceted_arcs(&regular(60, 9.0), true);
        assert_eq!(arcs.len(), 1);
        assert!(arcs[0].full_circle);
        assert!((arcs[0].radius - 9.0).abs() < 1e-9);
    }

    #[test]
    fn deliberate_polygons_are_not_facets() {
        for n in [3, 4, 5, 6, 8, 12, 16] {
            assert!(
                faceted_arcs(&regular(n, 20.0), true).is_empty(),
                "a regular {n}-gon is a polygon"
            );
        }
    }

    #[test]
    fn a_chamfer_chain_and_a_rectangle_are_not_facets() {
        let chamfered = [
            p(0.0, 0.0),
            p(40.0, 0.0),
            p(45.0, 5.0),
            p(45.0, 30.0),
            p(40.0, 35.0),
            p(0.0, 35.0),
        ];
        assert!(faceted_arcs(&chamfered, true).is_empty());
        let rect = [p(0.0, 0.0), p(10.0, 0.0), p(10.0, 5.0), p(0.0, 5.0)];
        assert!(faceted_arcs(&rect, true).is_empty());
    }

    #[test]
    fn a_naca_airfoil_is_not_an_arc() {
        // NACA 2412, 61 cosine-spaced stations a side, chord 100.
        let (m, pp, t) = (0.02, 0.4, 0.12);
        let station = |beta: f64| 0.5 * (1.0 - beta.cos());
        let mut upper = Vec::new();
        let mut lower = Vec::new();
        for i in 0..=60 {
            let x = station(PI * i as f64 / 60.0);
            let yt = 5.0
                * t
                * (0.2969 * x.sqrt() - 0.1260 * x - 0.3516 * x * x + 0.2843 * x.powi(3)
                    - 0.1015 * x.powi(4));
            let (yc, dyc) = if x < pp {
                (
                    m / (pp * pp) * (2.0 * pp * x - x * x),
                    2.0 * m / (pp * pp) * (pp - x),
                )
            } else {
                (
                    m / ((1.0 - pp) * (1.0 - pp)) * (1.0 - 2.0 * pp + 2.0 * pp * x - x * x),
                    2.0 * m / ((1.0 - pp) * (1.0 - pp)) * (pp - x),
                )
            };
            let th = dyc.atan();
            upper.push(p(100.0 * (x - yt * th.sin()), 100.0 * (yc + yt * th.cos())));
            lower.push(p(100.0 * (x + yt * th.sin()), 100.0 * (yc - yt * th.cos())));
        }
        let mut outline: Vec<Point2d> = upper.into_iter().rev().collect();
        outline.extend(lower.into_iter().skip(1));
        outline.pop();
        assert!(
            faceted_arcs(&outline, true).is_empty(),
            "{:#?}",
            faceted_arcs(&outline, true)
        );
    }

    #[test]
    fn a_faceted_fillet_inside_an_open_chain_is_found_with_its_tangent_ends() {
        // L-bracket edge: a line, an R5 round sampled every 15 deg, a line.
        let mut pts = vec![p(0.0, 20.0), p(0.0, 5.0)];
        for i in 1..6 {
            let a = PI + (i as f64) * PI / 12.0;
            pts.push(p(5.0 + 5.0 * a.cos(), 5.0 + 5.0 * a.sin()));
        }
        pts.push(p(5.0, 0.0));
        pts.push(p(30.0, 0.0));
        let arcs = faceted_arcs(&pts, false);
        assert_eq!(arcs.len(), 1, "{arcs:#?}");
        let a = &arcs[0];
        assert_eq!((a.first_vertex, a.last_vertex), (1, 7));
        assert!((a.radius - 5.0).abs() < 1e-9);
        assert!((a.center[0] - 5.0).abs() < 1e-9 && (a.center[1] - 5.0).abs() < 1e-9);
        assert!(a.ccw, "the round turns left walking down then right");
    }
}

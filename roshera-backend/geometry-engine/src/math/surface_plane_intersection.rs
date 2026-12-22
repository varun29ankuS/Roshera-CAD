//! Surface-Plane Intersection Algorithm
//!
//! Computes intersection curves between an arbitrary parametric surface and a
//! plane by extracting the zero-set of the signed plane-distance field
//! `d(u,v) = (S(u,v) - origin) · normal` over the surface parameter domain.
//!
//! # Algorithm Overview
//!
//! 1. **Grid sampling** — evaluate `d(u,v)` on a uniform `(n+1)×(n+1)` grid.
//! 2. **Marching squares** — for every grid cell, the corner signs of `d`
//!    determine which of the four cell edges the contour crosses; the crossing
//!    on each edge is found by linear interpolation and snapped onto `d = 0`
//!    with one Newton step. Edge crossings are stored ONCE per grid edge so the
//!    two cells sharing an edge reference the same point — this is what makes
//!    the linking exact.
//! 3. **Linking** — within each cell the crossings are paired into segments
//!    (the 16 marching-squares cases; saddles disambiguated by the cell-centre
//!    sign). Segments are then walked end-to-end into polylines: chains that
//!    start at a domain-boundary crossing are OPEN curves; the rest are CLOSED
//!    loops.
//!
//! Unlike predictor-corrector curve tracing, this is **bounded** — O(cells)
//! work, no marching step that can stall or oscillate on a closed/periodic
//! surface (the failure mode that hung the boolean on a lofted barrel). It also
//! recovers multiple disjoint branches and interior loops for free.
//!
//! # References
//!
//! - Patrikalakis, N.M. & Maekawa, T. (2002). *Shape Interrogation for Computer
//!   Aided Design and Manufacturing*. Springer. (§ surface intersection)
//! - Lorensen & Cline (1987), "Marching cubes" — the 2-D specialisation here.
//!
//! Indexed access into the `(Nu × Nv)` signed-distance grid is the canonical
//! idiom — all `grid[i][j]` sites use indices bounded by the sampling grid
//! dimensions established at solver entry.
#![allow(clippy::indexing_slicing)]

use crate::math::{point_plane_sidedness, MathError, MathResult, Point3, Tolerance, Vector3};
use crate::primitives::surface::Surface;
use std::collections::HashMap;

/// Regime-T on-contour node band, as a fraction of the grid's maximum
/// absolute signed distance: a node with `|d| ≤ max_abs · FRAC` is treated as
/// ON the contour and classified positive by the degeneracy policy (see the
/// Simulation-of-Simplicity block in [`intersect_surface_plane`]). Named per
/// the EXACT PREDICATES boundary contract — the band is a tolerance decision
/// with its own owner, applied BEFORE the exact node sidedness sign, never
/// fused with it. (Slice 5's tolerance authority owns the derivation rule.)
const ON_CONTOUR_BAND_FRAC: f64 = 1e-9;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Configuration for surface-plane intersection computation.
#[derive(Debug, Clone)]
pub struct SurfacePlaneIntersectionConfig {
    /// Geometric distance tolerance for convergence checks.
    pub tolerance: Tolerance,
    /// Subdivisions along each parameter axis for the signed-distance grid.
    /// Higher resolves finer features at O(n²) evaluations. The contour is
    /// exact at grid resolution; features thinner than one cell can be missed,
    /// so callers with a tight known feature size should raise this.
    pub grid_resolution: usize,
    /// Retained for API compatibility; the marching-squares core does not march
    /// in fixed steps, so this is unused by the contour extractor.
    pub marching_step: f64,
    /// Hard cap on the number of intersection curves returned.
    pub max_curves: usize,
    /// Optional override for the `(u, v)` rectangle searched, as
    /// `((u_min, u_max), (v_min, v_max))`. When `None`, uses
    /// `surface.parameter_bounds()` clamped to `±1e6`.
    pub param_bounds_override: Option<((f64, f64), (f64, f64))>,
    /// Find each contour point ON its grid line (a one-dimensional root)
    /// instead of sliding it onto the plane in both parameters. Slower by a
    /// few evaluations a point; the two copies of a closed surface's seam then
    /// give the same point, so a curve can be followed across it.
    pub nodes_on_grid_lines: bool,
}

impl Default for SurfacePlaneIntersectionConfig {
    fn default() -> Self {
        Self {
            tolerance: Tolerance::default(),
            grid_resolution: 48,
            marching_step: 0.01,
            max_curves: 64,
            param_bounds_override: None,
            nodes_on_grid_lines: false,
        }
    }
}

/// A single point on the intersection curve, carrying 3-D position and the
/// surface parameter coordinates where the intersection was found.
#[derive(Debug, Clone, Copy)]
pub struct ParametricIntersectionPoint {
    pub position: Point3,
    pub u: f64,
    pub v: f64,
}

/// An ordered, possibly closed, intersection curve.
#[derive(Debug, Clone)]
pub struct ParametricIntersectionCurve {
    pub points: Vec<ParametricIntersectionPoint>,
    /// `true` when the last point connects back to the first within tolerance.
    pub is_closed: bool,
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// Compute intersection curves between an arbitrary parametric surface and a
/// plane defined by `(plane_origin, plane_normal)`.
///
/// Returns one [`ParametricIntersectionCurve`] per connected branch of the
/// intersection; an empty vector when the surface does not meet the plane.
///
/// # Errors
/// * `MathError::InvalidParameter` — `plane_normal` is zero-length.
pub fn intersect_surface_plane(
    surface: &dyn Surface,
    plane_origin: Point3,
    plane_normal: Vector3,
    config: &SurfacePlaneIntersectionConfig,
) -> MathResult<Vec<ParametricIntersectionCurve>> {
    let normal = plane_normal
        .normalize()
        .map_err(|_| MathError::InvalidParameter("plane_normal must be non-zero".into()))?;

    let ((raw_u_min, raw_u_max), (raw_v_min, raw_v_max)) = config
        .param_bounds_override
        .unwrap_or_else(|| surface.parameter_bounds());

    let clamp_bound = 1e6;
    let u_min = raw_u_min.max(-clamp_bound);
    let u_max = raw_u_max.min(clamp_bound);
    let v_min = raw_v_min.max(-clamp_bound);
    let v_max = raw_v_max.min(clamp_bound);

    if u_min >= u_max || v_min >= v_max {
        return Ok(Vec::new());
    }

    let n = config.grid_resolution.max(2);
    let du = (u_max - u_min) / n as f64;
    let dv = (v_max - v_min) / n as f64;

    // Step 1 — signed-distance grid + EXACT node sidedness (EXACT PREDICATES
    // Slice 4, census row #12). Each node stores:
    //   * `grid[i][j]` — the f64 signed distance, consumed as a MAGNITUDE
    //     (crossing interpolation `lerp_t`, saddle disambiguation, the
    //     on-contour band below) — Regime T;
    //   * `negative[i][j]` — the node's SIDE of the plane, decided by the
    //     exact sign of `n·(pos − origin)` (`math::point_plane_sidedness`,
    //     expansion-exact in the evaluated node position and the stored
    //     plane) — Regime E. The f64 dot product could return the wrong
    //     sign for a node whose true distance is below its rounding error
    //     yet outside the on-contour band (a surface hugging the plane at
    //     large coordinates), silently moving a crossing to the wrong grid
    //     edge. The evaluated `pos` is itself derived data (spec §3.0): the
    //     sign is exactly the sign of the evaluated configuration.
    let mut grid = vec![vec![0.0_f64; n + 1]; n + 1];
    let mut negative = vec![vec![false; n + 1]; n + 1];
    let mut max_abs = 0.0_f64;
    for i in 0..=n {
        let u = u_min + i as f64 * du;
        for j in 0..=n {
            let v = v_min + j as f64 * dv;
            let pos = surface.point_at(u, v)?;
            let d = (pos - plane_origin).dot(&normal);
            grid[i][j] = d;
            negative[i][j] =
                point_plane_sidedness(&normal, &plane_origin, &pos) == std::cmp::Ordering::Less;
            max_abs = max_abs.max(d.abs());
        }
    }

    // Symbolic perturbation of on-contour grid nodes (Edelsbrunner & Mücke,
    // *Simulation of Simplicity*, ACM TOG 1990). DEGENERACY POLICY (spec
    // §3.3): **a node on (or numerically indistinguishable from) the plane
    // classifies POSITIVE** — one consistent infinitesimal push for every
    // tied node. The `crosses` predicate is a pure sign test, so a node whose
    // signed distance is exactly zero contributes no sign change of its own;
    // when the zero-set runs ALONG a grid line — the canonical case is an
    // axis-perpendicular cutting plane that coincides with a lofted surface's
    // iso-parameter section (a horizontal z=const plane slicing a barrel
    // lofted along z, where the section rings sit on grid rows) — an entire
    // row of nodes sits within evaluation noise of zero with MIXED float
    // signs, fragmenting the contour into zigzag pieces (or, exactly on it,
    // dropping it: 0 branches → the boolean never imprints the cut → the cap
    // face is left unsplit → a non-watertight result). Pushing every node
    // inside the ON_CONTOUR_BAND to the same infinitesimal POSITIVE value
    // breaks the tie the same way for all of them: the contour then crosses
    // cleanly onto the grid edges between the perturbed row and its
    // strictly-negative neighbour. The shift is far below the geometric
    // tolerance, so the Newton corrector in `make_node` re-snaps each node
    // back onto d=0 exactly — the perturbation only affects the discrete
    // sign topology, never the returned geometry.
    //
    // The band is a named Regime-T gate applied BEFORE the exact sign is
    // consumed (never fused with it): inside the band the policy answers,
    // outside it the exact sign answers.
    if max_abs > 0.0 {
        let zero_eps = max_abs * ON_CONTOUR_BAND_FRAC;
        for (row, neg_row) in grid.iter_mut().zip(negative.iter_mut()) {
            for (d, neg) in row.iter_mut().zip(neg_row.iter_mut()) {
                if d.abs() <= zero_eps {
                    *d = zero_eps;
                    *neg = false; // on-contour ⇒ positive, by policy
                }
            }
        }
    }

    // Steps 2+3 — marching-squares contour extraction.
    let mut curves = contour_zero_set(
        surface,
        &normal,
        plane_origin,
        &grid,
        &negative,
        u_min,
        du,
        v_min,
        dv,
        n,
        config,
    );
    if curves.len() > config.max_curves {
        curves.truncate(config.max_curves);
    }
    Ok(curves)
}

// ---------------------------------------------------------------------------
// Marching-squares contour extraction
// ---------------------------------------------------------------------------

/// Orientation tag for a grid edge: `H` is the horizontal edge from `(i,j)` to
/// `(i+1,j)`, `V` the vertical edge from `(i,j)` to `(i,j+1)`.
type EdgeKey = (u8, usize, usize);
const H: u8 = 0;
const V: u8 = 1;

#[allow(clippy::too_many_arguments)]
fn contour_zero_set(
    surface: &dyn Surface,
    normal: &Vector3,
    plane_origin: Point3,
    grid: &[Vec<f64>],
    negative: &[Vec<bool>],
    u_min: f64,
    du: f64,
    v_min: f64,
    dv: f64,
    n: usize,
    config: &SurfacePlaneIntersectionConfig,
) -> Vec<ParametricIntersectionCurve> {
    // --- Pass 1: one crossing point per grid edge that changes sign. ---
    let mut nodes: Vec<ParametricIntersectionPoint> = Vec::new();
    let mut node_of_edge: HashMap<EdgeKey, usize> = HashMap::new();

    let uv = |i: usize, j: usize| (u_min + i as f64 * du, v_min + j as f64 * dv);

    // Horizontal edges: (i,j)->(i+1,j).
    for i in 0..n {
        for j in 0..=n {
            if !crosses(negative[i][j], negative[i + 1][j]) {
                continue;
            }
            let da = grid[i][j];
            let db = grid[i + 1][j];
            let (ua, va) = uv(i, j);
            let (ub, vb) = uv(i + 1, j);
            let t = lerp_t(da, db);
            let (us, vs) = (ua + t * (ub - ua), va);
            if let Some(node) = make_node(
                surface,
                normal,
                plane_origin,
                us,
                vs,
                config,
                ((ua, va), (ub, vb)),
            ) {
                let id = nodes.len();
                nodes.push(node);
                node_of_edge.insert((H, i, j), id);
            }
        }
    }
    // Vertical edges: (i,j)->(i,j+1).
    for i in 0..=n {
        for j in 0..n {
            if !crosses(negative[i][j], negative[i][j + 1]) {
                continue;
            }
            let da = grid[i][j];
            let db = grid[i][j + 1];
            let (ua, va) = uv(i, j);
            let (ub, vb) = uv(i, j + 1);
            let t = lerp_t(da, db);
            let (us, vs) = (ua, va + t * (vb - va));
            if let Some(node) = make_node(
                surface,
                normal,
                plane_origin,
                us,
                vs,
                config,
                ((ua, va), (ub, vb)),
            ) {
                let id = nodes.len();
                nodes.push(node);
                node_of_edge.insert((V, i, j), id);
            }
        }
    }

    if nodes.is_empty() {
        return Vec::new();
    }

    // --- Pass 2: pair crossings within each cell into adjacency. ---
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut connect = |a: usize, b: usize, adj: &mut Vec<Vec<usize>>| {
        if a != b {
            adj[a].push(b);
            adj[b].push(a);
        }
    };
    for i in 0..n {
        for j in 0..n {
            // Cell edges.
            let b = node_of_edge.get(&(H, i, j)).copied();
            let t = node_of_edge.get(&(H, i, j + 1)).copied();
            let l = node_of_edge.get(&(V, i, j)).copied();
            let r = node_of_edge.get(&(V, i + 1, j)).copied();

            let present: Vec<usize> = [b, r, t, l].into_iter().flatten().collect();
            match present.len() {
                0 => {}
                2 => connect(present[0], present[1], &mut adj),
                4 => {
                    // Saddle — disambiguate by the cell-centre sign. The
                    // centre value is a four-node AVERAGE (interpolated,
                    // derived data): a resolution heuristic choosing between
                    // two topologically valid pairings, not a point-vs-plane
                    // sidedness decision — it stays f64 by design.
                    let centre =
                        0.25 * (grid[i][j] + grid[i + 1][j] + grid[i][j + 1] + grid[i + 1][j + 1]);
                    // Unwraps guarded: all four are Some here.
                    let (bb, rr, tt, ll) = (
                        b.unwrap_or(present[0]),
                        r.unwrap_or(present[0]),
                        t.unwrap_or(present[0]),
                        l.unwrap_or(present[0]),
                    );
                    if centre < 0.0 {
                        connect(bb, ll, &mut adj);
                        connect(tt, rr, &mut adj);
                    } else {
                        connect(bb, rr, &mut adj);
                        connect(tt, ll, &mut adj);
                    }
                }
                // 1 or 3 crossings: a corner sits exactly on the plane (d == 0)
                // so an edge pair is degenerate. Connect the available pair if
                // two exist; a lone crossing is a dangling node (left as a
                // degree-≤1 endpoint, harmless to the walk).
                _ => {
                    if present.len() >= 2 {
                        connect(present[0], present[1], &mut adj);
                    }
                }
            }
        }
    }

    // --- Pass 3: walk adjacency into polylines (open chains first). ---
    let mut curves: Vec<ParametricIntersectionCurve> = Vec::new();

    // Open chains start at a node that currently has a single connection
    // (a contour terminating on the domain boundary).
    loop {
        let start = (0..adj.len()).find(|&k| adj[k].len() == 1);
        let start = match start {
            Some(s) => s,
            None => break,
        };
        let chain = walk_chain(start, &mut adj);
        push_curve(&mut curves, &nodes, &chain, config.tolerance);
    }
    // Remaining connected nodes form closed loops.
    loop {
        let start = (0..adj.len()).find(|&k| !adj[k].is_empty());
        let start = match start {
            Some(s) => s,
            None => break,
        };
        let chain = walk_chain(start, &mut adj);
        push_curve(&mut curves, &nodes, &chain, config.tolerance);
    }

    curves
}

/// Cut existence on a grid edge: the two endpoint nodes lie on OPPOSITE sides
/// of the plane. The inputs are the per-node exact sidedness bits computed at
/// grid fill (`math::point_plane_sidedness`, with the on-contour band's
/// nodes already forced positive by the §3.3 degeneracy policy) — the
/// crossing decision itself is a pure Regime-E sign question with no epsilon
/// (EXACT PREDICATES Slice 4, census row #12).
fn crosses(a_negative: bool, b_negative: bool) -> bool {
    a_negative != b_negative
}

/// Interpolation parameter of the zero-crossing along an edge `[da, db]`.
fn lerp_t(da: f64, db: f64) -> f64 {
    let denom = da - db;
    if denom.abs() < 1e-30 {
        0.5
    } else {
        (da / denom).clamp(0.0, 1.0)
    }
}

/// Build a contour node at `(u, v)`, snapping onto `d = 0` with Newton when
/// possible and falling back to the raw surface point otherwise.
fn make_node(
    surface: &dyn Surface,
    normal: &Vector3,
    plane_origin: Point3,
    u: f64,
    v: f64,
    config: &SurfacePlaneIntersectionConfig,
    grid_line: ((f64, f64), (f64, f64)),
) -> Option<ParametricIntersectionPoint> {
    if config.nodes_on_grid_lines {
        return root_on_grid_line(surface, normal, plane_origin, grid_line);
    }
    if let Some(refined) = newton_correct(surface, normal, plane_origin, u, v, config) {
        return Some(refined);
    }
    surface
        .point_at(u, v)
        .ok()
        .map(|position| ParametricIntersectionPoint { position, u, v })
}

/// The point where the surface curve from `a` to `b` (parameter pairs, on
/// opposite sides of the plane) crosses the plane, by bisection.
fn root_on_grid_line(
    surface: &dyn Surface,
    normal: &Vector3,
    plane_origin: Point3,
    (a, b): ((f64, f64), (f64, f64)),
) -> Option<ParametricIntersectionPoint> {
    let at = |t: f64| {
        let (u, v) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        let position = surface.point_at(u, v).ok()?;
        let d = (position - plane_origin).dot(normal);
        Some((ParametricIntersectionPoint { position, u, v }, d))
    };
    let (mut lo, mut hi) = (0.0, 1.0);
    let below = at(lo)?.1 < 0.0;
    for _ in 0..44 {
        let mid = 0.5 * (lo + hi);
        if (at(mid)?.1 < 0.0) == below {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at(0.5 * (lo + hi)).map(|(p, _)| p)
}

/// Walk a chain from `start`, consuming connections, until a dead end or a
/// return to `start` (closed loop). Returns the ordered node ids.
fn walk_chain(start: usize, adj: &mut [Vec<usize>]) -> Vec<usize> {
    let mut chain = vec![start];
    let mut cur = start;
    loop {
        let next = match adj[cur].first().copied() {
            Some(nx) => nx,
            None => break,
        };
        remove_first(&mut adj[cur], next);
        remove_first(&mut adj[next], cur);
        chain.push(next);
        cur = next;
        if cur == start {
            break; // closed loop
        }
    }
    chain
}

fn remove_first(v: &mut Vec<usize>, x: usize) {
    if let Some(p) = v.iter().position(|&y| y == x) {
        v.swap_remove(p);
    }
}

/// Append a curve built from a node-id chain (if it has ≥2 distinct points).
fn push_curve(
    curves: &mut Vec<ParametricIntersectionCurve>,
    nodes: &[ParametricIntersectionPoint],
    chain: &[usize],
    tolerance: Tolerance,
) {
    if chain.len() < 2 {
        return;
    }
    let mut closed = chain.len() >= 4 && chain.first() == chain.last();
    let slice = if closed {
        &chain[..chain.len() - 1]
    } else {
        chain
    };
    if slice.len() < 2 {
        return;
    }
    let pts: Vec<ParametricIntersectionPoint> = slice.iter().map(|&id| nodes[id]).collect();
    // Endpoint separation in 3D.
    let span = (pts[pts.len() - 1].position - pts[0].position).magnitude();
    // Periodic-seam closure: a contour that wraps a surface's periodic
    // direction (e.g. a horizontal z=const plane cutting a barrel lofted along
    // z produces a FULL section circle in the u-parameter) is walked as an OPEN
    // chain in the non-periodic (u_min..u_max) grid — its two ends land on the
    // seam, the SAME 3D point but DISTINCT grid nodes (so `first()==last()` is
    // false). Such a chain is geometrically CLOSED. Detect it by 3D-coincident
    // endpoints with enough points to bound real area, and tag it closed so the
    // downstream face-split treats it as a closed imprint loop. Without this,
    // the `span < tolerance` guard below — meant to drop hair-thin degenerate
    // chains — silently discards the entire section circle, the cutter cap face
    // is never split, and the boolean is not watertight (#17).
    if !closed && slice.len() >= 3 && span < tolerance.distance() {
        closed = true;
    }
    // Reject a hair-thin degenerate OPEN chain (all points coincident, too few
    // to be a real loop).
    if !closed && span < tolerance.distance() {
        return;
    }
    curves.push(ParametricIntersectionCurve {
        points: pts,
        is_closed: closed,
    });
}

// ---------------------------------------------------------------------------
// Newton corrector
// ---------------------------------------------------------------------------

/// Newton-Raphson corrector: from an approximate `(u, v)`, iterate until
/// `d(u,v) = 0` within tolerance. Returns `None` if derivatives are degenerate.
fn newton_correct(
    surface: &dyn Surface,
    normal: &Vector3,
    plane_origin: Point3,
    mut u: f64,
    mut v: f64,
    config: &SurfacePlaneIntersectionConfig,
) -> Option<ParametricIntersectionPoint> {
    let tol = config.tolerance.distance();
    let max_iter = 16;
    let ((raw_u_min, raw_u_max), (raw_v_min, raw_v_max)) = config
        .param_bounds_override
        .unwrap_or_else(|| surface.parameter_bounds());
    let clamp_bound = 1e6;
    let u_min = raw_u_min.max(-clamp_bound);
    let u_max = raw_u_max.min(clamp_bound);
    let v_min = raw_v_min.max(-clamp_bound);
    let v_max = raw_v_max.min(clamp_bound);

    for _ in 0..max_iter {
        let eval = surface.evaluate_full(u, v).ok()?;
        let d = (eval.position - plane_origin).dot(normal);
        if d.abs() < tol {
            return Some(ParametricIntersectionPoint {
                position: eval.position,
                u,
                v,
            });
        }
        let grad_u = eval.du.dot(normal);
        let grad_v = eval.dv.dot(normal);
        let grad_mag_sq = grad_u * grad_u + grad_v * grad_v;
        if grad_mag_sq < 1e-30 {
            return None; // tangent plane parallel to cutting plane
        }
        let scale = -d / grad_mag_sq;
        u = (u + scale * grad_u).clamp(u_min, u_max);
        v = (v + scale * grad_v).clamp(v_min, v_max);
    }

    let pos = surface.point_at(u, v).ok()?;
    let d = (pos - plane_origin).dot(normal);
    if d.abs() < tol * 100.0 {
        Some(ParametricIntersectionPoint {
            position: pos,
            u,
            v,
        })
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Point3, Tolerance, Vector3};
    use crate::primitives::surface::Plane as SurfacePlane;

    /// Intersect a tilted plane surface with a horizontal cutting plane.
    #[test]
    fn test_plane_plane_intersection() {
        let s2 = std::f64::consts::FRAC_1_SQRT_2;
        let surface = SurfacePlane::new_bounded(
            Point3::ZERO,
            Vector3::new(s2, 0.0, s2),
            Vector3::new(s2, 0.0, -s2),
            (-5.0, 5.0),
            (-5.0, 5.0),
        )
        .expect("plane construction should succeed");

        let config = SurfacePlaneIntersectionConfig {
            tolerance: Tolerance::from_distance(1e-8),
            grid_resolution: 20,
            marching_step: 0.02,
            max_curves: 10,
            ..Default::default()
        };

        let curves = intersect_surface_plane(&surface, Point3::ZERO, Vector3::Z, &config)
            .expect("intersection should succeed");

        assert!(
            !curves.is_empty(),
            "expected at least one intersection curve"
        );
        for curve in &curves {
            for pt in &curve.points {
                assert!(
                    pt.position.z.abs() < 1e-6,
                    "point z = {} should be ~0",
                    pt.position.z
                );
            }
        }
    }

    /// A surface entirely above the cutting plane yields no intersection.
    #[test]
    fn test_no_intersection() {
        let surface = SurfacePlane::new_bounded(
            Point3::new(0.0, 0.0, 10.0),
            Vector3::Z,
            Vector3::X,
            (-5.0, 5.0),
            (-5.0, 5.0),
        )
        .expect("plane construction should succeed");

        let config = SurfacePlaneIntersectionConfig::default();
        let curves = intersect_surface_plane(&surface, Point3::ZERO, Vector3::Z, &config)
            .expect("should succeed with empty result");
        assert!(curves.is_empty(), "no intersection expected");
    }

    /// Zero-length plane normal must return an error.
    #[test]
    fn test_zero_normal_error() {
        let surface = SurfacePlane::new_bounded(
            Point3::ZERO,
            Vector3::Z,
            Vector3::X,
            (-1.0, 1.0),
            (-1.0, 1.0),
        )
        .expect("plane construction should succeed");
        let config = SurfacePlaneIntersectionConfig::default();
        let result = intersect_surface_plane(&surface, Point3::ZERO, Vector3::ZERO, &config);
        assert!(result.is_err(), "zero normal should produce an error");
    }

    /// EXACT PREDICATES Slice 4 PIN (census row #12, node sidedness): a
    /// surface HUGGING the cutting plane at large coordinates. Every node's
    /// f64 plane-evaluation `(pos − origin)·normal` is a catastrophic
    /// cancellation of ~1e5-magnitude terms down to a ~1e-9 result — the
    /// regime where the raw dot's SIGN can be wrong by ±1–2 grid cells of
    /// true signed distance. The exact node sidedness
    /// (`math::point_plane_sidedness`) makes the sign a pure function of the
    /// evaluated node and the stored plane; this test pins the resulting
    /// clean single-chain contour (9 row crossings + 5 column-change
    /// crossings for this deterministic construction).
    ///
    /// HONEST LIMIT (ledger row #12): a float-revert of the node sign does
    /// NOT fail this fixture — for an affine surface evaluation the dot's
    /// rounding error is itself near-affine in (u, v), so the wrong signs
    /// stay COHERENT and merely shift the reported contour by a
    /// sub-tolerance distance rather than fragmenting it (measured
    /// 2026-07-16 across 8 scale/tilt configurations). The lie class is
    /// proven at predicate level by the adversarial census (BigRational
    /// oracle); the on-column band test below carries the discriminating
    /// mutation proof for this call site's other arm.
    #[test]
    fn hugging_plane_contour_is_one_clean_chain() {
        // Horizontal plane surface at huge offset: pos = (x0+u, y0+v, z0).
        let x0 = 3.0e15;
        let y0 = -1.5e15;
        let z0 = 12.345;
        let surface = SurfacePlane::new_bounded(
            Point3::new(x0, y0, z0),
            Vector3::Z,
            Vector3::X,
            (-5.0, 5.0),
            (-5.0, 5.0),
        )
        .expect("plane construction should succeed");

        // Cutting plane with a tiny tilt, anchored FAR from the surface patch
        // (at the world origin) so the plane evaluation's terms are huge and
        // cancelling. zc re-centres the plane so the zero line crosses the
        // patch interior.
        let alpha = 1.0e-10;
        let beta = 0.7e-10;
        let zc = z0 + alpha * (x0 + 0.31) + beta * y0;
        let n = 8usize;
        let config = SurfacePlaneIntersectionConfig {
            tolerance: Tolerance::from_distance(1e-8),
            grid_resolution: n,
            marching_step: 0.02,
            max_curves: 16,
            param_bounds_override: None,
            nodes_on_grid_lines: false,
        };
        let curves = intersect_surface_plane(
            &surface,
            Point3::new(0.0, 0.0, zc),
            Vector3::new(alpha, beta, 1.0),
            &config,
        )
        .expect("intersection should succeed");

        let total: usize = curves.iter().map(|c| c.points.len()).sum();
        assert_eq!(
            curves.len(),
            1,
            "one transversal contour expected, got {} chains ({total} points): \
             node signs must be exact, not f64-dot noise",
            curves.len()
        );
        // One H crossing per grid row (n+1) plus one V crossing per column
        // change of the tilted line (5 for beta/alpha = 0.7 over 8 rows):
        // 14 nodes, pinned deterministically.
        assert_eq!(
            curves[0].points.len(),
            14,
            "clean chain: 9 row crossings + 5 column-change crossings"
        );
    }

    /// Degeneracy-policy pin (spec §3.3; the `:158-162` documented failure
    /// class): the contour runs exactly ALONG a grid column whose nodes carry
    /// sub-noise mixed-sign distances (the barrel-section configuration: an
    /// iso-parameter line of the surface on the cutting plane). The
    /// ON_CONTOUR_BAND forces every such node positive — one consistent
    /// SoS push — so the contour crosses cleanly onto the adjacent column
    /// and comes out as ONE chain with one crossing per row.
    ///
    /// Mutation evidence (2026-07-16): with the band push removed, the
    /// mixed-sign column contributes a spurious extra crossing (10 chain
    /// nodes instead of 9) and this test FAILS; with the band it passes.
    #[test]
    fn on_column_contour_survives_via_on_contour_band() {
        // Tilted plane surface: pos = (s2·u, v, −s2·u); the u = 0 node column
        // lies exactly on z = 0.
        let s2 = std::f64::consts::FRAC_1_SQRT_2;
        let surface = SurfacePlane::new_bounded(
            Point3::ZERO,
            Vector3::new(s2, 0.0, s2),
            Vector3::new(s2, 0.0, -s2),
            (-5.0, 5.0),
            (-5.0, 5.0),
        )
        .expect("plane construction should succeed");

        // Cutting plane ≈ z = 0 with a 1e-16 y-tilt: the u = 0 column's true
        // signed distances are ±1e-16·v — mixed signs, far inside the
        // ON_CONTOUR_BAND (max_abs·1e-9 ≈ 3.5e-9).
        let eta = 1.0e-16;
        let n = 8usize;
        let config = SurfacePlaneIntersectionConfig {
            tolerance: Tolerance::from_distance(1e-8),
            grid_resolution: n,
            marching_step: 0.02,
            max_curves: 16,
            param_bounds_override: None,
            nodes_on_grid_lines: false,
        };
        let curves =
            intersect_surface_plane(&surface, Point3::ZERO, Vector3::new(0.0, eta, 1.0), &config)
                .expect("intersection should succeed");

        let total: usize = curves.iter().map(|c| c.points.len()).sum();
        assert_eq!(
            curves.len(),
            1,
            "the on-column contour must survive as one chain, got {} chains \
             ({total} points)",
            curves.len()
        );
        assert_eq!(
            curves[0].points.len(),
            n + 1,
            "one crossing per row between the pushed column and its negative \
             neighbour"
        );
    }

    /// Boundedness guard: a tilted plane fully crossing the cutting plane must
    /// return quickly with a bounded number of points — the regression test for
    /// the predictor-corrector stall that hung the boolean. Marching-squares is
    /// O(cells), so the point count cannot exceed a few per cell.
    #[test]
    fn test_contour_is_bounded() {
        let s2 = std::f64::consts::FRAC_1_SQRT_2;
        let surface = SurfacePlane::new_bounded(
            Point3::ZERO,
            Vector3::new(s2, 0.0, s2),
            Vector3::new(s2, 0.0, -s2),
            (-5.0, 5.0),
            (-5.0, 5.0),
        )
        .expect("plane");
        let config = SurfacePlaneIntersectionConfig {
            tolerance: Tolerance::from_distance(1e-7),
            grid_resolution: 32,
            marching_step: 0.01,
            max_curves: 16,
            param_bounds_override: None,
            nodes_on_grid_lines: false,
        };
        let curves = intersect_surface_plane(&surface, Point3::ZERO, Vector3::Z, &config)
            .expect("section should succeed");
        assert!(!curves.is_empty(), "expected an intersection");
        let total: usize = curves.iter().map(|c| c.points.len()).sum();
        // Far below any unbounded-marching blowup: O(grid_resolution) per branch.
        assert!(
            total < 16 * 64,
            "contour must be bounded, got {total} points"
        );
    }
}

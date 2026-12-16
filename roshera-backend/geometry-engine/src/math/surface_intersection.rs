//! Canonical surface-surface intersection (SSI).
//!
//! This module consolidates the kernel's surface-surface intersection
//! algorithms into a single implementation. Higher layers (`operations`) wrap
//! its output into trait-object curves when needed; `operations/fillet.rs`
//! and `operations/intersect.rs` consume it directly.
//!
//! # Algorithm
//!
//! 1. **Seed search** — a grid sample on surface 1 is projected onto surface
//!    2 via Newton minimization of the squared distance. A sample is retained
//!    as a seed when the projected distance drops below `tolerance.distance()`.
//! 2. **Tangent** — computed as the (normalized) cross product of the two
//!    surface normals, with a degenerate-case fallback when the surfaces are
//!    tangent.
//! 3. **Tracing** — predictor–corrector in both directions from each seed.
//!    The predictor is a fixed step along the tangent; the corrector is an
//!    alternating projection (Newton minimization on each surface in turn).
//! 4. **Closure detection** — a loop close is detected when the traced point
//!    returns within tolerance of the seed; the curve is then marked
//!    `is_closed = true`.
//!
//! Analytical specializations for the plane/plane pair are handled directly
//! by producing a line segment; other pairs currently delegate to the
//! marching core.
//!
//! # References
//!
//! - Patrikalakis, N.M. & Maekawa, T. (2002). *Shape Interrogation for
//!   Computer Aided Design and Manufacturing*. Springer, Ch. 5.
//! - Barnhill, R.E., Farin, G., Jordan, M. & Piper, B.R. (1987). "Surface/
//!   surface intersection". *Computer Aided Geometric Design*, 4(1-2).
//!
//! Indexed access into seed-grid sample arrays and Newton-iteration scratch
//! buffers is the canonical idiom for SSI tracing — all `arr[i]` sites use
//! indices bounded by sampling grid dimensions or solver state vectors.
//! Matches the numerical-kernel pattern used in nurbs.rs.
#![allow(clippy::indexing_slicing)]

use crate::math::bspline::KnotVector;
use crate::math::nurbs::NurbsCurve;
use crate::math::{MathError, MathResult, Point3, Tolerance, Vector3};
use crate::primitives::development::Development;
use crate::primitives::surface::{Surface, SurfaceType};

/// A single discretized point on a surface-surface intersection curve.
#[derive(Debug, Clone, Copy)]
pub struct IntersectionPoint {
    /// 3-D position on both surfaces (averaged after Newton convergence).
    pub position: Point3,
    /// `(u, v)` parameters on the first surface.
    pub uv1: (f64, f64),
    /// `(u, v)` parameters on the second surface.
    pub uv2: (f64, f64),
    /// Unit tangent at this point (cross of surface normals when defined).
    pub tangent: Vector3,
}

/// Discretized intersection curve between two surfaces in SoA layout.
#[derive(Debug, Clone)]
pub struct IntersectionCurve {
    /// 3-D polyline samples along the curve.
    pub points: Vec<Point3>,
    /// Parameters on the first surface, one per sample.
    pub params1: Vec<(f64, f64)>,
    /// Parameters on the second surface, one per sample.
    pub params2: Vec<(f64, f64)>,
    /// Unit tangents, one per sample.
    pub tangents: Vec<Vector3>,
    /// `true` when the traced polyline closes on itself within tolerance.
    pub is_closed: bool,
}

impl IntersectionCurve {
    /// Number of samples on the curve.
    #[inline]
    pub fn len(&self) -> usize {
        self.points.len()
    }

    /// `true` when the curve has no samples.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }
}

/// Compute all intersection curves between two surfaces.
///
/// Returns an empty vector when the surfaces do not intersect.
pub fn intersect_surfaces(
    surface1: &dyn Surface,
    surface2: &dyn Surface,
    tolerance: &Tolerance,
) -> MathResult<Vec<IntersectionCurve>> {
    match (surface1.surface_type(), surface2.surface_type()) {
        (SurfaceType::Plane, SurfaceType::Plane) => {
            intersect_plane_plane(surface1, surface2, tolerance)
        }
        (SurfaceType::Plane, SurfaceType::Cylinder)
        | (SurfaceType::Cylinder, SurfaceType::Plane) => {
            intersect_surfaces_marching(surface1, surface2, tolerance)
        }
        (SurfaceType::Plane, SurfaceType::Sphere) | (SurfaceType::Sphere, SurfaceType::Plane) => {
            intersect_surfaces_marching(surface1, surface2, tolerance)
        }
        (SurfaceType::Cylinder, SurfaceType::Cylinder) => {
            intersect_surfaces_marching(surface1, surface2, tolerance)
        }
        _ => intersect_surfaces_marching(surface1, surface2, tolerance),
    }
}

/// Plane-plane intersection — emits a single long line segment sampled
/// along the cross product of the two normals, or an empty vector when the
/// planes are parallel (or coincident).
fn intersect_plane_plane(
    plane1: &dyn Surface,
    plane2: &dyn Surface,
    tolerance: &Tolerance,
) -> MathResult<Vec<IntersectionCurve>> {
    let normal1 = plane1.normal_at(0.5, 0.5)?;
    let normal2 = plane2.normal_at(0.5, 0.5)?;
    let point1 = plane1.evaluate_full(0.5, 0.5)?.position;
    let point2 = plane2.evaluate_full(0.5, 0.5)?.position;

    let cross = normal1.cross(&normal2);
    if cross.magnitude_squared() < tolerance.distance_squared() {
        return Ok(Vec::new());
    }

    let line_dir = cross.normalize()?;

    // Plane equation offsets n·x + d = 0.
    let d1 = -normal1.dot(&Vector3::new(point1.x, point1.y, point1.z));
    let d2 = -normal2.dot(&Vector3::new(point2.x, point2.y, point2.z));

    // Pick the dominant component of `cross` to avoid a divide-by-small.
    // The 2×2 subsystem we solve uses the axis we zero out; selecting by the
    // largest |cross.k| ensures the determinant (which equals cross.k) is
    // well-conditioned regardless of the two normals' orientation.
    let (cx, cy, cz) = (cross.x.abs(), cross.y.abs(), cross.z.abs());
    let point_on_line = if cx >= cy && cx >= cz {
        let y = (d2 * normal1.z - d1 * normal2.z) / cross.x;
        let z = (d1 * normal2.y - d2 * normal1.y) / cross.x;
        Point3::new(0.0, y, z)
    } else if cy >= cz {
        let x = (d1 * normal2.z - d2 * normal1.z) / cross.y;
        let z = (d2 * normal1.x - d1 * normal2.x) / cross.y;
        Point3::new(x, 0.0, z)
    } else {
        let x = (d2 * normal1.y - d1 * normal2.y) / cross.z;
        let y = (d1 * normal2.x - d2 * normal1.x) / cross.z;
        Point3::new(x, y, 0.0)
    };

    let mut curve = IntersectionCurve {
        points: Vec::with_capacity(100),
        params1: Vec::with_capacity(100),
        params2: Vec::with_capacity(100),
        tangents: Vec::with_capacity(100),
        is_closed: false,
    };

    // Sample uniformly on [-10, 10] — callers that need tight bounds should
    // clip against the face domain.
    for i in 0..100 {
        let t = (i as f64 / 99.0) * 20.0 - 10.0;
        let point = point_on_line + line_dir * t;
        curve.points.push(point);
        curve.params1.push((0.5, 0.5));
        curve.params2.push((0.5, 0.5));
        curve.tangents.push(line_dir);
    }

    Ok(vec![curve])
}

/// Legacy fixed nominal chord, retained only as the fallback for a seed cloud
/// too sparse to measure a feature size from. Unit-scale by construction.
const FALLBACK_NOMINAL_STEP: f64 = 0.01;

/// Nominal marching chords across the intersection's own bounding diagonal.
///
/// The chord that the adaptive step law converges to is `TURN_TARGET · R`,
/// where `R` is the local radius of curvature of the intersection curve; the
/// nominal chord only has to sit inside the `[MIN_STEP_FACTOR, MAX_STEP_FACTOR]`
/// window around it. For a circular branch the seed-cloud diagonal is `2√2·R`,
/// so `diagonal / 64 ≈ 0.044·R` lands comfortably above the window's lower
/// edge (`0.2·R / 8 = 0.025·R`) at every model scale.
const CHORDS_PER_FEATURE_DIAGONAL: f64 = 64.0;

/// Geometry-aware nominal marching chord, derived from the world-space extent
/// of the seed cloud — i.e. from the size of the feature actually being traced.
///
/// A chord tied to the distance *tolerance* instead makes the marcher's maximum
/// reach (`chord × step budget`) a constant independent of model scale: a
/// diameter-100 ring at a 1e-5 chord needs ~3·10⁷ steps and can never be
/// covered, so every trace is truncated and discarded. Deriving the chord from
/// the feature makes the step count scale-free.
fn nominal_march_step(seeds: &[IntersectionPoint], tolerance: &Tolerance) -> f64 {
    if seeds.len() < 2 {
        return FALLBACK_NOMINAL_STEP;
    }
    let (mut lo, mut hi) = (
        Point3::new(f64::MAX, f64::MAX, f64::MAX),
        Point3::new(f64::MIN, f64::MIN, f64::MIN),
    );
    for s in seeds {
        lo = Point3::new(
            lo.x.min(s.position.x),
            lo.y.min(s.position.y),
            lo.z.min(s.position.z),
        );
        hi = Point3::new(
            hi.x.max(s.position.x),
            hi.y.max(s.position.y),
            hi.z.max(s.position.z),
        );
    }
    let diagonal = (hi - lo).magnitude();
    if !diagonal.is_finite() || diagonal <= 0.0 {
        return FALLBACK_NOMINAL_STEP;
    }
    (diagonal / CHORDS_PER_FEATURE_DIAGONAL).max(tolerance.distance() * 10.0)
}

/// The work a single [`intersect_surfaces`] march may do, as COUNTS derived
/// from the input -- never wall-clock time, so a refusal is deterministic.
/// Reaching any of them is [`MathError::WorkBoundExceeded`]: the march is
/// refused, never returned cut short.
#[derive(Clone, Copy, Debug)]
struct MarchBudget {
    /// Accepted samples in one direction of one branch.
    steps_per_branch: usize,
    /// Predictor-corrector iterations (accepted steps AND retries) summed
    /// over every branch of the call.
    total_iterations: usize,
    /// Branches traced (one per seed not already on a traced branch).
    max_branches: usize,
}

/// A branch's longest legitimate length, in diameters of the region the
/// marcher samples: a closed branch spanning the whole region is a circle of
/// length `pi * D`; twice that admits a branch that winds once more.
const BRANCH_LENGTH_IN_DIAMETERS: f64 = 2.0 * std::f64::consts::PI;
/// Head-room over the step-law estimate, for the step law's own back-offs
/// (a chord halves on every rejected turn or sagitta).
const STEP_HEADROOM: f64 = 4.0;
/// Floor on [`MarchBudget::steps_per_branch`]: a small region still gets
/// enough samples for its curvature to be resolved at the turn target.
const MIN_STEPS_PER_BRANCH: usize = 4_096;
/// Ceiling on [`MarchBudget::steps_per_branch`] -- sized so a full circular
/// branch is traceable at the sagitta chord across the model scales the
/// kernel supports: a diameter-100 ring at `tol = 1e-6` has a sagitta chord of
/// `sqrt(8 * 50 * 1e-6) = 0.02` against a circumference of 314, i.e. ~15,700
/// samples.
const MAX_STEPS_PER_BRANCH: usize = 65_536;
/// Branch-equivalents of iterations one call may spend in total.
const TOTAL_ITERATIONS_IN_BRANCHES: usize = 16;

impl MarchBudget {
    /// Budget for a march over a region of diameter `extent` (the diagonal of
    /// surface 1's sampled box), at the given nominal chord, with a seed grid
    /// of `n_u x n_v` samples.
    ///
    /// The step law (see [`trace_direction`]) settles at the smaller of the
    /// step ceiling (`8 x nominal`, a straight branch) and the sagitta chord
    /// `sqrt(8 R tol)`; over a branch bending at the region's own scale
    /// (`R = D/2`) that is `sqrt(4 D tol)`. A branch of the longest legitimate
    /// length then needs `length / chord` samples, given [`STEP_HEADROOM`] and
    /// clamped to `[MIN_STEPS_PER_BRANCH, MAX_STEPS_PER_BRANCH]`.
    ///
    /// Branches: a curve crosses each row and each column of the seed grid a
    /// bounded number of times, so the distinct branches a grid can seed are
    /// bounded by its row-plus-column count; twice that is the cap.
    fn derive(
        extent: f64,
        nominal_step: f64,
        n_u: usize,
        n_v: usize,
        tolerance: &Tolerance,
    ) -> Self {
        let tol = tolerance.distance().max(f64::MIN_POSITIVE);
        let extent = if extent.is_finite() && extent > 0.0 {
            extent
        } else {
            nominal_step * CHORDS_PER_FEATURE_DIAGONAL
        };
        let ceiling_chord = nominal_step * 8.0;
        let sagitta_chord = (4.0 * extent * tol).sqrt();
        let chord = ceiling_chord.min(sagitta_chord).max(tol * 10.0);
        let estimate = BRANCH_LENGTH_IN_DIAMETERS * extent / chord * STEP_HEADROOM;
        let steps_per_branch = if estimate.is_finite() {
            (estimate.ceil() as usize).clamp(MIN_STEPS_PER_BRANCH, MAX_STEPS_PER_BRANCH)
        } else {
            MAX_STEPS_PER_BRANCH
        };
        Self {
            steps_per_branch,
            total_iterations: steps_per_branch * TOTAL_ITERATIONS_IN_BRANCHES,
            max_branches: 2 * (n_u + n_v),
        }
    }
}

/// Points binned on a cubic grid, for "is any of them within `radius` of this
/// point" in time proportional to the points near it -- the marcher's seed
/// consumption and curve de-duplication were all-pairs scans, quadratic in
/// the samples of a long trace.
struct PointBins {
    cell: f64,
    bins: std::collections::HashMap<(i64, i64, i64), Vec<Point3>>,
}

impl PointBins {
    fn new(points: &[Point3], radius: f64) -> Self {
        let cell = radius.max(f64::MIN_POSITIVE);
        let mut bins: std::collections::HashMap<(i64, i64, i64), Vec<Point3>> =
            std::collections::HashMap::new();
        for p in points {
            bins.entry(Self::key(cell, p)).or_default().push(*p);
        }
        Self { cell, bins }
    }

    fn key(cell: f64, p: &Point3) -> (i64, i64, i64) {
        // Saturating float-to-int casts: a non-finite or huge coordinate lands
        // in an extreme bin rather than wrapping.
        (
            (p.x / cell).floor() as i64,
            (p.y / cell).floor() as i64,
            (p.z / cell).floor() as i64,
        )
    }

    /// Whether some binned point lies strictly within `radius` (at most the
    /// cell size) of `p`.
    fn any_within(&self, p: &Point3, radius: f64) -> bool {
        let r_sq = radius * radius;
        let (i, j, k) = Self::key(self.cell, p);
        for di in -1..=1_i64 {
            for dj in -1..=1_i64 {
                for dk in -1..=1_i64 {
                    let key = (
                        i.saturating_add(di),
                        j.saturating_add(dj),
                        k.saturating_add(dk),
                    );
                    if let Some(bin) = self.bins.get(&key) {
                        if bin.iter().any(|q| (*q - *p).magnitude_squared() < r_sq) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
}

/// Predictor–corrector marching from grid-found seeds.
///
/// Each connected intersection branch is traced once: after a seed is traced,
/// every remaining seed lying on the traced polyline is consumed so the same
/// branch is not re-traced from every grid seed that landed on it. This is
/// what turns the (deduplicated) seed *cloud* into one curve per component.
///
/// The marching chord is derived from the traced feature's size
/// ([`nominal_march_step`]), so the step budget covers a branch at any model
/// scale. The work is bounded by a [`MarchBudget`] derived from the sampled
/// region; two surfaces that share an AREA are refused at seeding
/// ([`MathError::CoincidentSurfaces`]).
fn intersect_surfaces_marching(
    surface1: &dyn Surface,
    surface2: &dyn Surface,
    tolerance: &Tolerance,
) -> MathResult<Vec<IntersectionCurve>> {
    let t_start = std::time::Instant::now();
    let cloud = find_intersection_seeds(surface1, surface2, tolerance)?;
    let nominal_step = nominal_march_step(&cloud.seeds, tolerance);
    let budget = MarchBudget::derive(cloud.extent, nominal_step, cloud.n_u, cloud.n_v, tolerance);

    if ssi_trace_enabled() {
        eprintln!(
            "[ssi] pair {:?}x{:?} seeds={} nominal_step={:.6e} tol={:.3e} budget={:?} (seeding {:.1?})",
            surface1.surface_type(),
            surface2.surface_type(),
            cloud.seeds.len(),
            nominal_step,
            tolerance.distance(),
            budget,
            t_start.elapsed(),
        );
        for (k, s) in cloud.seeds.iter().enumerate() {
            eprintln!(
                "[ssi]   seed {k}: pos=({:.4},{:.4},{:.4}) tangent=({:.3},{:.3},{:.3}) uv1=({:.4},{:.4}) uv2=({:.4},{:.4})",
                s.position.x,
                s.position.y,
                s.position.z,
                s.tangent.x,
                s.tangent.y,
                s.tangent.z,
                s.uv1.0,
                s.uv1.1,
                s.uv2.0,
                s.uv2.1
            );
        }
    }

    let curves = march_seeds(
        surface1,
        surface2,
        &cloud.seeds,
        nominal_step,
        tolerance,
        &budget,
    )?;

    if ssi_trace_enabled() {
        eprintln!(
            "[ssi] pair done: {} curve(s), total {:.1?}",
            curves.len(),
            t_start.elapsed(),
        );
    }
    Ok(curves)
}

/// Trace one branch per unconsumed seed, within `budget`.
fn march_seeds(
    surface1: &dyn Surface,
    surface2: &dyn Surface,
    seeds: &[IntersectionPoint],
    nominal_step: f64,
    tolerance: &Tolerance,
    budget: &MarchBudget,
) -> MathResult<Vec<IntersectionCurve>> {
    let mut curves = Vec::new();
    let mut consumed = vec![false; seeds.len()];
    let mut work = 0usize;
    let mut branches = 0usize;

    // Coverage radius for consuming seeds that fall on an already-traced
    // branch. Generous relative to the nominal chord so a seed sitting
    // between two traced samples is still absorbed.
    let coverage = (nominal_step * 4.0).max(tolerance.distance() * 100.0);

    for i in 0..seeds.len() {
        if consumed[i] {
            continue;
        }
        consumed[i] = true;
        branches += 1;
        if branches > budget.max_branches {
            return Err(MathError::WorkBoundExceeded {
                what: format!(
                    "branches traced by the surface-surface marcher ({} seeds left untraced)",
                    consumed.iter().filter(|c| !**c).count()
                ),
                bound: budget.max_branches,
            });
        }

        let t_branch = std::time::Instant::now();
        let curve = match trace_intersection_curve(
            surface1,
            surface2,
            seeds[i],
            tolerance,
            nominal_step,
            budget,
            &mut work,
        ) {
            Ok(c) if c.points.len() >= 2 => c,
            Ok(_) => continue,
            // The march's own refusals end the march: a bound reached, or a
            // trace that ran along a band of tangential contact. Any other
            // trace failure drops that one seed, as before.
            Err(e @ (MathError::WorkBoundExceeded { .. } | MathError::CoincidentSurfaces(_))) => {
                return Err(e)
            }
            Err(_) => continue,
        };
        if ssi_trace_enabled() {
            eprintln!(
                "[ssi]   branch from seed {i}: points={} closed={} ({:.1?})",
                curve.points.len(),
                curve.is_closed,
                t_branch.elapsed(),
            );
        }

        // Consume every remaining seed that lies on this traced branch.
        let bins = PointBins::new(&curve.points, coverage);
        for (j, seed) in seeds.iter().enumerate() {
            if !consumed[j] && bins.any_within(&seed.position, coverage) {
                consumed[j] = true;
            }
        }

        curves.push(curve);
    }

    deduplicate_curves(&mut curves, tolerance);
    Ok(curves)
}

/// `ROSHERA_SSI_TRACE=1` turns on step-level marcher diagnostics on stderr.
/// Off by default and read once; a marcher that cannot be observed cannot be
/// diagnosed, and the previous unification attempt stalled precisely because
/// its non-termination had no instrumentation to name a mechanism.
fn ssi_trace_enabled() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("ROSHERA_SSI_TRACE").is_ok_and(|v| v != "0"))
}

/// Total seed samples per surface (the historical 20 × 20).
const SEED_BUDGET: usize = 400;

/// Seed grid for surface 1 over its parameter box: `(n_u, n_v, cell)`, the
/// sample counts along `u` and `v` and the world-space size of one cell.
///
/// A DEVELOPABLE surface (cylinder / cone, [`Development`]) is gridded in
/// TRUE lengths: the counts are proportioned to the box's real extent along
/// `u` (the widest iso-`v` arc) and `v` (the ruling length), and the cell size
/// is the true cell diagonal. The historical rule — 20 × 20 in parameters,
/// cell = (corner-to-corner distance)/20 — is anisotropic on these: a
/// cylinder's (u_lo, v_lo) and (u_hi, v_hi) corners sit at the SAME angle, so
/// the cell scale was the height alone while the angular step was R·2π/19,
/// and on a wide short band a cut between angular samples was filtered out at
/// every sample (the branch silently vanished). Any other surface keeps the
/// historical grid unchanged.
fn seed_grid(
    surface1: &dyn Surface,
    bounds1: ((f64, f64), (f64, f64)),
) -> MathResult<(usize, usize, f64)> {
    let ((u_lo, u_hi), (v_lo, v_hi)) = bounds1;
    let corners = [(u_lo, v_lo), (u_hi, v_hi), (u_lo, v_hi), (u_hi, v_lo)];
    if let Some(dev) = Development::for_region(surface1, &corners) {
        // True length of an iso-v arc / iso-u ruling, measured in the
        // development (exact for the straight ruling, chord-summed for the
        // arc).
        let arc_u = |v: f64| -> f64 {
            const N: usize = 64;
            (0..N)
                .map(|k| {
                    let ua = u_lo + (u_hi - u_lo) * k as f64 / N as f64;
                    let ub = u_lo + (u_hi - u_lo) * (k + 1) as f64 / N as f64;
                    let (xa, ya) = dev.to_development(ua, v);
                    let (xb, yb) = dev.to_development(ub, v);
                    ((xb - xa).powi(2) + (yb - ya).powi(2)).sqrt()
                })
                .sum()
        };
        let len_u = arc_u(v_lo).max(arc_u(v_hi));
        let (xa, ya) = dev.to_development(u_lo, v_lo);
        let (xb, yb) = dev.to_development(u_lo, v_hi);
        let len_v = ((xb - xa).powi(2) + (yb - ya).powi(2)).sqrt();
        if len_u > 0.0 && len_v > 0.0 {
            let aspect = len_u / len_v;
            let n_u = ((SEED_BUDGET as f64 * aspect).sqrt().round() as usize).clamp(4, 200);
            let n_v = (SEED_BUDGET / n_u).clamp(4, 200);
            let du = len_u / (n_u - 1) as f64;
            let dv = len_v / (n_v - 1) as f64;
            return Ok((n_u, n_v, (du * du + dv * dv).sqrt()));
        }
    }
    // Any other surface: the historical 20 x 20 grid, with the cell size
    // MEASURED on the grid itself -- the largest step between neighbouring
    // samples along u and along v, combined into a diagonal. The historical
    // rule (corner-to-corner distance / 20) reads ZERO on a doubly periodic
    // surface, whose (u_lo, v_lo) and (u_hi, v_hi) corners are the same point:
    // on a torus the pre-filter collapsed to its floor and every sample was
    // rejected, so a torus intersected nothing (a rod through a torus tube
    // returned no curves at all).
    let grid = 20usize;
    let mut samples = Vec::with_capacity(grid * grid);
    for i in 0..grid {
        let u = u_lo + (u_hi - u_lo) * i as f64 / (grid - 1) as f64;
        for j in 0..grid {
            let v = v_lo + (v_hi - v_lo) * j as f64 / (grid - 1) as f64;
            samples.push(surface1.evaluate_full(u, v)?.position);
        }
    }
    let (mut du, mut dv) = (0.0_f64, 0.0_f64);
    for i in 0..grid {
        for j in 0..grid {
            let p = samples[i * grid + j];
            if i + 1 < grid {
                du = du.max((samples[(i + 1) * grid + j] - p).magnitude());
            }
            if j + 1 < grid {
                dv = dv.max((samples[i * grid + j + 1] - p).magnitude());
            }
        }
    }
    Ok((grid, grid, (du * du + dv * dv).sqrt()))
}

/// The seeds of one march and the sampling they came from.
struct SeedCloud {
    seeds: Vec<IntersectionPoint>,
    /// Seed-grid sample counts along `u` and `v` on surface 1.
    n_u: usize,
    n_v: usize,
    /// Diagonal of the box of surface 1's grid samples: the size of the
    /// region the march can visit.
    extent: f64,
}

/// Grid-sample surface 1 and project each sample onto surface 2; retain
/// samples whose projection lands within distance tolerance.
///
/// **Area contact is refused here.** A sample lying ON surface 2 with the
/// two normals parallel is a point of tangential contact. Along a transversal
/// or tangential CURVE such samples are measure-zero: a curve can pass
/// exactly through at most about one sample per grid row and column. When
/// more than `n_u + n_v` samples are such contact points, the surfaces share
/// an AREA, every sample of it is a "seed", and the march has no curve to
/// trace -- it walks the shared patch without end (2026-12-16: a torus and an
/// identical torus seeded 361 of 400 samples, each traced to the full step
/// budget). That is [`MathError::CoincidentSurfaces`], before any tracing.
fn find_intersection_seeds(
    surface1: &dyn Surface,
    surface2: &dyn Surface,
    tolerance: &Tolerance,
) -> MathResult<SeedCloud> {
    let mut seeds = Vec::new();

    let raw_bounds = surface1.parameter_bounds();

    // Clamp infinite bounds (e.g. open cylinders/cones) to a finite sampling
    // window so the grid sample doesn't emit non-finite parameters. The span
    // is deliberately generous — callers with a specific face domain should
    // pass a trimmed surface or tighten themselves.
    const INF_CLAMP: f64 = 1.0e3;
    let clamp = |lo: f64, hi: f64| -> (f64, f64) {
        let lo = if lo.is_finite() { lo } else { -INF_CLAMP };
        let hi = if hi.is_finite() { hi } else { INF_CLAMP };
        (lo, hi)
    };
    let bounds1 = (
        clamp(raw_bounds.0 .0, raw_bounds.0 .1),
        clamp(raw_bounds.1 .0, raw_bounds.1 .1),
    );

    // Grid counts along u / v and the characteristic world-space size of one
    // grid cell on surface1 — the cell size sizes the seeding pre-filter so
    // that cells that *straddle* the intersection still admit their
    // nearest-sample as a candidate.
    let (grid_u, grid_v, cell_scale) = seed_grid(surface1, bounds1)?;
    let seed_prefilter = (cell_scale * 2.0).max(tolerance.distance() * 1e4);

    let mut lo = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
    let mut hi = Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut contact_samples = 0usize;
    let contact_limit = grid_u + grid_v;

    for i in 0..grid_u {
        for j in 0..grid_v {
            let u_t = i as f64 / (grid_u - 1) as f64;
            let v_t = j as f64 / (grid_v - 1) as f64;
            let u1 = bounds1.0 .0 + u_t * (bounds1.0 .1 - bounds1.0 .0);
            let v1 = bounds1.1 .0 + v_t * (bounds1.1 .1 - bounds1.1 .0);

            let eval1 = surface1.evaluate_full(u1, v1)?;
            let point1 = eval1.position;
            lo = Point3::new(lo.x.min(point1.x), lo.y.min(point1.y), lo.z.min(point1.z));
            hi = Point3::new(hi.x.max(point1.x), hi.y.max(point1.y), hi.z.max(point1.z));

            let closest = match find_closest_point_on_surface(surface2, &point1, tolerance) {
                Ok(c) => c,
                Err(_) => continue,
            };
            let gap = (closest.position - point1).magnitude();
            if gap > seed_prefilter {
                continue;
            }
            if gap <= tolerance.distance() {
                let tangential = surface2
                    .normal_at(closest.uv.0, closest.uv.1)
                    .map(|n2| eval1.normal.cross(&n2).magnitude() <= tolerance.parallel_threshold())
                    .unwrap_or(false);
                if tangential {
                    contact_samples += 1;
                    if contact_samples > contact_limit {
                        return Err(MathError::CoincidentSurfaces(format!(
                            "{:?} and {:?}: more than {contact_limit} of {} grid samples lie on \
                             both surfaces with parallel normals -- a shared patch, not a curve",
                            surface1.surface_type(),
                            surface2.surface_type(),
                            grid_u * grid_v
                        )));
                    }
                }
            }

            // Joint alternating projection: bounce between the two surfaces
            // until both parameter pairs describe (nearly) the same 3D point.
            let Some(converged) =
                refine_seed_alternating(surface1, surface2, (u1, v1), closest.uv, tolerance)
            else {
                continue;
            };

            let tangent =
                compute_intersection_tangent(surface1, surface2, converged.uv1, converged.uv2)?;
            seeds.push(IntersectionPoint {
                position: converged.position,
                uv1: converged.uv1,
                uv2: converged.uv2,
                tangent,
            });
        }
    }

    deduplicate_seeds(&mut seeds, tolerance);

    let extent = (hi - lo).magnitude();
    Ok(SeedCloud {
        seeds,
        n_u: grid_u,
        n_v: grid_v,
        extent: if extent.is_finite() { extent } else { 0.0 },
    })
}

/// Joint refinement of a candidate `(uv1, uv2)` pair by alternating
/// closest-point projections across the two surfaces. Converges when the
/// two evaluations agree within `tolerance.distance()`. Returns `None` if
/// the candidate does not converge within a small iteration budget — most
/// common when the grid sample is near a surface where the two patches are
/// not actually close.
struct RefinedSeed {
    position: Point3,
    uv1: (f64, f64),
    uv2: (f64, f64),
}

fn refine_seed_alternating(
    surface1: &dyn Surface,
    surface2: &dyn Surface,
    uv1_init: (f64, f64),
    uv2_init: (f64, f64),
    tolerance: &Tolerance,
) -> Option<RefinedSeed> {
    let mut uv1 = uv1_init;
    let mut uv2 = uv2_init;
    let mut point1 = surface1.evaluate_full(uv1.0, uv1.1).ok()?.position;
    let mut point2 = surface2.evaluate_full(uv2.0, uv2.1).ok()?.position;

    for _ in 0..15 {
        let gap = (point2 - point1).magnitude();
        if gap < tolerance.distance() {
            return Some(RefinedSeed {
                position: (point1 + point2) * 0.5,
                uv1,
                uv2,
            });
        }

        let projected_onto_2 =
            find_closest_point_on_surface_from(surface2, &point1, Some(uv2), tolerance).ok()?;
        uv2 = projected_onto_2.uv;
        point2 = projected_onto_2.position;

        let projected_onto_1 =
            find_closest_point_on_surface_from(surface1, &point2, Some(uv1), tolerance).ok()?;
        uv1 = projected_onto_1.uv;
        point1 = projected_onto_1.position;
    }

    // Accept if the final gap is within tolerance even without a clean early exit.
    let final_gap = (point2 - point1).magnitude();
    if final_gap < tolerance.distance() {
        Some(RefinedSeed {
            position: (point1 + point2) * 0.5,
            uv1,
            uv2,
        })
    } else {
        None
    }
}

/// Closest-point result on a single surface.
#[derive(Debug, Clone, Copy)]
struct ClosestPoint {
    position: Point3,
    uv: (f64, f64),
}

/// Fold a parameter into `[lo, hi]`. On a *periodic* parameter the value wraps
/// modulo the span (so a Newton step or a predicted point that crosses the
/// seam of a closed surface — a cylinder's or sphere's longitude — continues
/// on the far side instead of being pinned at the boundary). On a
/// non-periodic parameter it clamps. Wrapping is exact because a periodic
/// surface satisfies `S(x + span) = S(x)`.
#[inline]
fn fold_param(x: f64, lo: f64, hi: f64, periodic: bool) -> f64 {
    if periodic && hi > lo && x.is_finite() {
        let span = hi - lo;
        lo + (x - lo).rem_euclid(span)
    } else {
        x.clamp(lo, hi)
    }
}

/// Newton minimization of `||S(u,v) - target||²` over `(u, v)` with damping
/// and box-constraint clamping to the surface's parameter bounds. Starts
/// from the midpoint of the (clamped) parameter domain.
fn find_closest_point_on_surface(
    surface: &dyn Surface,
    target: &Point3,
    tolerance: &Tolerance,
) -> MathResult<ClosestPoint> {
    // A local Newton started only at the parameter box's midpoint finds
    // whichever stationary point of the distance it starts near: on a
    // cylinder the midpoint u = pi is the far side, so points on the near
    // side projected to the FARTHEST point and every seed there was filtered
    // out (2026-12-09 blister tray: one of two mirror-image walls got no seed).
    // So the surface's own footpoint (global: exact on the analytic surfaces,
    // multi-start on NURBS) is a second start, refined by the same Newton --
    // some surfaces' own footpoints are coarse (`RuledSurface` samples a grid)
    // -- and the nearer of the two answers is kept. Never worse than the
    // midpoint start alone, on any surface.
    let from_midpoint = find_closest_point_on_surface_from(surface, target, None, tolerance);
    let from_footpoint = surface
        .closest_point(target, *tolerance)
        .ok()
        .and_then(|uv| {
            find_closest_point_on_surface_from(surface, target, Some(uv), tolerance).ok()
        });
    let gap = |c: &ClosestPoint| (c.position - *target).magnitude_squared();
    match (from_midpoint, from_footpoint) {
        (Ok(m), Some(f)) => Ok(if gap(&f) < gap(&m) { f } else { m }),
        (Ok(m), None) => Ok(m),
        (Err(_), Some(f)) => Ok(f),
        (Err(e), None) => Err(e),
    }
}

/// Variant of closest-point that accepts an explicit `(u, v)` initial guess.
/// Necessary when the surface domain is periodic or unbounded, where the
/// parameter-midpoint may sit far from the true optimum and the Gauss-Newton
/// iteration would otherwise converge to a non-global minimum.
fn find_closest_point_on_surface_from(
    surface: &dyn Surface,
    target: &Point3,
    initial_guess: Option<(f64, f64)>,
    tolerance: &Tolerance,
) -> MathResult<ClosestPoint> {
    let raw_bounds = surface.parameter_bounds();
    const INF_CLAMP: f64 = 1.0e3;
    let u_lo = if raw_bounds.0 .0.is_finite() {
        raw_bounds.0 .0
    } else {
        -INF_CLAMP
    };
    let u_hi = if raw_bounds.0 .1.is_finite() {
        raw_bounds.0 .1
    } else {
        INF_CLAMP
    };
    let v_lo = if raw_bounds.1 .0.is_finite() {
        raw_bounds.1 .0
    } else {
        -INF_CLAMP
    };
    let v_hi = if raw_bounds.1 .1.is_finite() {
        raw_bounds.1 .1
    } else {
        INF_CLAMP
    };
    let periodic_u = surface.is_periodic_u();
    let periodic_v = surface.is_periodic_v();
    let (mut u, mut v) = match initial_guess {
        Some((gu, gv)) => (
            fold_param(gu, u_lo, u_hi, periodic_u),
            fold_param(gv, v_lo, v_hi, periodic_v),
        ),
        None => ((u_lo + u_hi) * 0.5, (v_lo + v_hi) * 0.5),
    };
    let bounds = ((u_lo, u_hi), (v_lo, v_hi));

    for _ in 0..20 {
        let surf_point = surface.evaluate_full(u, v)?;
        let delta = surf_point.position - *target;

        if delta.magnitude_squared() < tolerance.distance_squared() {
            return Ok(ClosestPoint {
                position: surf_point.position,
                uv: (u, v),
            });
        }

        let f_u = delta.dot(&surf_point.du);
        let f_v = delta.dot(&surf_point.dv);

        let f_uu = surf_point.du.magnitude_squared() + delta.dot(&surf_point.duu);
        let f_uv = surf_point.du.dot(&surf_point.dv) + delta.dot(&surf_point.duv);
        let f_vv = surf_point.dv.magnitude_squared() + delta.dot(&surf_point.dvv);

        let det = f_uu * f_vv - f_uv * f_uv;
        // A DEGENERATE parametrisation here (a sphere pole, a cone apex): the
        // first derivatives no longer span the tangent plane. The Hessian
        // determinant does not show it — at a pole `∂P/∂u = 0` but
        // `∂²P/∂u∂v ≠ 0`, so `det = −f_uv²` is far from zero and Newton takes
        // pure-u steps, which do not move the point at all. The march then
        // stalled at its seed ("stationary-at-floor", measured on a cylinder ∩
        // sphere whose loop passes through the sphere's poles). The
        // surface's own closest point is exact for the analytic surfaces and
        // independent of the parametrisation; use it when available.
        let span = surf_point.du.cross(&surf_point.dv).magnitude();
        let scale = surf_point.du.magnitude_squared() + surf_point.dv.magnitude_squared();
        let degenerate = !(span > 1e-9 * scale);
        if degenerate || det.abs() < 1e-10 {
            if let Ok((cu, cv)) = surface.closest_point(target, *tolerance) {
                let position = surface.evaluate_full(cu, cv)?.position;
                return Ok(ClosestPoint {
                    position,
                    uv: (cu, cv),
                });
            }
            break;
        }

        let du = -(f_vv * f_u - f_uv * f_v) / det;
        let dv = -(f_uu * f_v - f_uv * f_u) / det;

        u += du * 0.7;
        v += dv * 0.7;

        u = fold_param(u, bounds.0 .0, bounds.0 .1, periodic_u);
        v = fold_param(v, bounds.1 .0, bounds.1 .1, periodic_v);
    }

    let position = surface.evaluate_full(u, v)?.position;
    Ok(ClosestPoint {
        position,
        uv: (u, v),
    })
}

/// Tangent direction as the normalized cross of surface normals; when the
/// surfaces are tangent (parallel normals) a perpendicular basis vector is
/// returned as a fallback.
fn compute_intersection_tangent(
    surface1: &dyn Surface,
    surface2: &dyn Surface,
    uv1: (f64, f64),
    uv2: (f64, f64),
) -> MathResult<Vector3> {
    let normal1 = surface1.normal_at(uv1.0, uv1.1)?;
    let normal2 = surface2.normal_at(uv2.0, uv2.1)?;

    let tangent = normal1.cross(&normal2);
    if tangent.magnitude_squared() < 1e-10 {
        if normal1.x.abs() < 0.9 {
            Ok(Vector3::X.cross(&normal1).normalize()?)
        } else {
            Ok(Vector3::Y.cross(&normal1).normalize()?)
        }
    } else {
        tangent.normalize()
    }
}

/// Length, in nominal chords, of a stretch of consecutive traced samples with
/// parallel normals that ends a trace as a band of tangential contact.
///
/// Measured as a LENGTH, never a sample count: a transversal branch passing
/// an isolated tangency (two equal cylinders crossing at right angles touch
/// at two points their curves pass through) has parallel normals only within
/// `R x angle-tolerance` of that point -- about 2e-3 on a unit cylinder -- but
/// the step law shrinks toward it, so it can take dozens of samples there.
/// A shared band carries the trace for chords on end.
const TANGENTIAL_RUN_CHORDS: f64 = 4.0;

/// Whether the two surfaces' normals at `uv1` / `uv2` are parallel (either
/// sense) within the angular tolerance.
fn normals_parallel(
    surface1: &dyn Surface,
    surface2: &dyn Surface,
    uv1: (f64, f64),
    uv2: (f64, f64),
    tolerance: &Tolerance,
) -> bool {
    match (
        surface1.normal_at(uv1.0, uv1.1),
        surface2.normal_at(uv2.0, uv2.1),
    ) {
        (Ok(n1), Ok(n2)) => n1.cross(&n2).magnitude() <= tolerance.parallel_threshold(),
        _ => false,
    }
}

/// Remove seed points within distance tolerance of each other.
fn deduplicate_seeds(seeds: &mut Vec<IntersectionPoint>, tolerance: &Tolerance) {
    let mut i = 0;
    while i < seeds.len() {
        let mut j = i + 1;
        while j < seeds.len() {
            let dist = (seeds[i].position - seeds[j].position).magnitude_squared();
            if dist < tolerance.distance_squared() {
                seeds.remove(j);
            } else {
                j += 1;
            }
        }
        i += 1;
    }
}

/// Drop curves that re-trace an already-retained branch. Two traces started
/// from different seeds on the same connected component cover the same point
/// set (with different starting samples), so a first-sample comparison misses
/// them; instead a curve is a duplicate when a large fraction of its samples
/// lie on a retained curve. The richer (longer) curve is kept.
fn deduplicate_curves(curves: &mut Vec<IntersectionCurve>, tolerance: &Tolerance) {
    // Keep the point-richest curves first so a coarse re-trace is dropped in
    // favour of the dense one.
    curves.sort_by(|a, b| b.points.len().cmp(&a.points.len()));

    /// Fraction of a curve's samples that must lie on another for it to count
    /// as a re-trace. Below 1.0 so that two branches merely *crossing* at
    /// isolated points are not mistaken for duplicates.
    const OVERLAP_FRACTION: f64 = 0.7;

    let mut i = 0;
    while i < curves.len() {
        // Coverage radius: a re-trace of the same branch samples within about
        // one chord of the retained curve's samples. Size it from the retained
        // curve's mean chord, with a tolerance-scaled floor.
        let mean_chord = {
            let pts = &curves[i].points;
            if pts.len() < 2 {
                tolerance.distance() * 10.0
            } else {
                let mut total = 0.0;
                for k in 1..pts.len() {
                    total += (pts[k] - pts[k - 1]).magnitude();
                }
                total / (pts.len() - 1) as f64
            }
        };
        let cover = (mean_chord * 1.5).max(tolerance.distance() * 10.0);
        // Binned once per retained curve: the all-pairs point scan this
        // replaces was quadratic in the samples of two long traces.
        let retained = PointBins::new(&curves[i].points, cover);

        let mut j = i + 1;
        while j < curves.len() {
            let candidate = &curves[j];
            let total = candidate.points.len();
            let dup = if total == 0 {
                true
            } else {
                let on = candidate
                    .points
                    .iter()
                    .filter(|p| retained.any_within(p, cover))
                    .count();
                (on as f64) >= OVERLAP_FRACTION * total as f64
            };
            if dup {
                curves.remove(j);
            } else {
                j += 1;
            }
        }
        i += 1;
    }
}

/// Trace a curve in both directions from the seed. Sets `is_closed` when
/// the forward trace returns to the seed.
fn trace_intersection_curve(
    surface1: &dyn Surface,
    surface2: &dyn Surface,
    seed: IntersectionPoint,
    tolerance: &Tolerance,
    nominal_step: f64,
    budget: &MarchBudget,
    work: &mut usize,
) -> MathResult<IntersectionCurve> {
    let mut curve = IntersectionCurve {
        points: vec![seed.position],
        params1: vec![seed.uv1],
        params2: vec![seed.uv2],
        tangents: vec![seed.tangent],
        is_closed: false,
    };

    let mut closed = false;
    trace_direction(
        surface1,
        surface2,
        &mut curve,
        seed,
        1.0,
        tolerance,
        nominal_step,
        budget,
        work,
        &mut closed,
    )?;

    if closed {
        curve.is_closed = true;
        return Ok(curve);
    }

    // Reverse so the seed becomes the end, then trace the other way.
    curve.points.reverse();
    curve.params1.reverse();
    curve.params2.reverse();
    curve.tangents.reverse();

    let reversed_seed = IntersectionPoint {
        position: seed.position,
        uv1: seed.uv1,
        uv2: seed.uv2,
        tangent: -seed.tangent,
    };
    let mut closed_back = false;
    trace_direction(
        surface1,
        surface2,
        &mut curve,
        reversed_seed,
        1.0,
        tolerance,
        nominal_step,
        budget,
        work,
        &mut closed_back,
    )?;

    if closed_back {
        curve.is_closed = true;
    }

    Ok(curve)
}

/// Single-direction predictor–corrector tracing with curvature-adaptive step
/// control and tangent-consistent loop closure.
///
/// **Step control.** Two criteria bound the chord, and the smaller wins.
///
/// 1. *Sagitta (accuracy).* The polyline this function emits is consumed as a
///    geometric approximation of the intersection curve, so its deviation from
///    the true curve must respect the caller's DISTANCE tolerance. For a chord
///    `c` on a curve of local radius `R` the mid-chord deviation is
///    `s = c²/(8R)`, so `s ≤ tol` requires `c ≤ √(8·R·tol)`. `R` is estimated
///    from the step just taken as `travel / turn`.
/// 2. *Turn (shape fidelity).* The curve turns by no more than `TURN_TARGET`
///    radians per sample, so a branch is never caricatured by a handful of
///    long chords even when `tol` is loose.
///
/// A turn criterion ALONE is scale-free and therefore tolerance-blind: it
/// fixes the chord at `TURN_TARGET·R` and the sagitta at `TURN_TARGET²/8 · R`
/// ≈ 0.5 % of the radius, whatever tolerance the caller passed. At `R = 6`
/// with `tol = 1e-6` that is a polyline 0.03–0.04 from the true curve —
/// ~30,000× coarser than requested, and silently so. The sagitta term is what
/// makes this function honour its own contract. (Arc-length / curvature step
/// law: Patrikalakis & Maekawa (2002) §5.8.)
///
/// **Divergence.** When the corrector declares divergence (near-tangency, or
/// a predicted point in the wrong basin) the step is halved and retried down
/// to `MIN_STEP_FACTOR`; below that the trace terminates cleanly and returns
/// the partial curve — never a runaway noise polyline.
///
/// **Closure.** A loop is closed when a sample returns within a chord-scaled
/// radius of the seed *and* the local tangent is aligned with the seed
/// tangent (Euclidean-plus-directional test), preventing a spurious close
/// where an open branch merely passes near the seed.
#[allow(clippy::too_many_arguments)]
fn trace_direction(
    surface1: &dyn Surface,
    surface2: &dyn Surface,
    curve: &mut IntersectionCurve,
    mut current: IntersectionPoint,
    direction: f64,
    tolerance: &Tolerance,
    nominal_step: f64,
    budget: &MarchBudget,
    work: &mut usize,
    closed_out: &mut bool,
) -> MathResult<()> {
    // Sample budget for ONE direction of ONE branch, and the call-wide
    // iteration budget `work` is counted against: see `MarchBudget`. Every
    // branch the kernel legitimately traces finishes well inside them; one
    // that does not is refused (`WorkBoundExceeded`) -- a trace cut short is
    // a curve with a missing piece, never returned as if whole.
    /// Ceiling on step growth over gentle (near-flat) curve regions so the
    /// trace covers length efficiently without under-sampling. Kept modest so
    /// the chord-scaled closure radius stays tight enough to close a loop near
    /// its true seed rather than a step early.
    const MAX_STEP_FACTOR: f64 = 8.0;
    /// Target curve turning per sample (radians). ~11.5°.
    const TURN_TARGET: f64 = 0.20;

    let tol = tolerance.distance();

    // Absolute floor on the prediction chord, in world units. The step law now
    // works in world units rather than in multiples of nominal, because the
    // sagitta chord is an ABSOLUTE length: on a large feature it is a far
    // smaller fraction of nominal than any fixed factor floor would permit, so
    // a factor floor (the previous `nominal/64`) would clamp the step ABOVE
    // the accuracy requirement and the trace could never meet its tolerance.
    //
    // The floor is also the divergence give-up point: when the corrector still
    // fails at this chord the trace ends cleanly with a valid partial curve.
    // It must stay strictly positive — a step law that can halve toward zero
    // cannot terminate, and a bound that is never reached is not a bound.
    let step_floor = (tol * 10.0).max(f64::MIN_POSITIVE);
    let step_ceiling = nominal_step * MAX_STEP_FACTOR;
    let mut tangential_run = 0.0_f64;

    let seed_pos = curve.points.first().copied().unwrap_or(current.position);
    let seed_tangent = current.tangent * direction;

    let mut step_size = nominal_step.max(step_floor);
    let mut total_steps = 0usize;
    // Diagnostics: retries never advance `total_steps`, so they are the only
    // way this loop can spin without consuming budget. Counting them by cause
    // is what distinguishes "unbounded stepping" from "non-terminating retry".
    let (mut n_diverge, mut n_stationary, mut n_reject, mut n_iters) =
        (0usize, 0usize, 0usize, 0usize);
    let why: &str;

    loop {
        if total_steps >= budget.steps_per_branch {
            if ssi_trace_enabled() {
                eprintln!(
                    "[ssi]     dir {direction:+.0}: step bound {} reached (iters={n_iters})",
                    budget.steps_per_branch
                );
            }
            return Err(MathError::WorkBoundExceeded {
                what: "steps in one direction of one surface-surface intersection branch"
                    .to_string(),
                bound: budget.steps_per_branch,
            });
        }
        *work += 1;
        if *work > budget.total_iterations {
            return Err(MathError::WorkBoundExceeded {
                what: "predictor-corrector iterations of one surface-surface intersection"
                    .to_string(),
                bound: budget.total_iterations,
            });
        }
        n_iters += 1;
        let predicted_pos = current.position + current.tangent * (step_size * direction);

        let corrected_opt = correct_to_intersection(
            surface1,
            surface2,
            &predicted_pos,
            current.uv1,
            current.uv2,
            tolerance,
        )?;

        let corrected = match corrected_opt {
            Some(c) => c,
            None => {
                // Divergence at this step. Halve the prediction
                // distance and retry from the same anchor — a smaller
                // chord is easier for the corrector when the surfaces
                // are nearly tangent or the seed pair is on the wrong
                // side of an inflection. If we've already halved
                // below the floor, declare the trace done; the
                // partial curve up to `current` is still valid.
                n_diverge += 1;
                if step_size <= step_floor {
                    why = "diverged-at-floor";
                    break;
                }
                step_size = (step_size * 0.5).max(step_floor);
                continue;
            }
        };

        if is_out_of_bounds(surface1, corrected.uv1) || is_out_of_bounds(surface2, corrected.uv2) {
            why = "out-of-bounds";
            break;
        }

        // Orient the corrected tangent to point along the direction of travel
        // so the turning angle is measured consistently.
        let travel = corrected.position - current.position;
        let travel_len = travel.magnitude();
        if travel_len < tolerance.distance() {
            // The corrector fell back onto (essentially) the anchor — no
            // forward progress. Shrink and retry; give up at the floor so a
            // stationary corrector can never spin the full step budget.
            n_stationary += 1;
            if step_size <= step_floor {
                why = "stationary-at-floor";
                break;
            }
            step_size = (step_size * 0.5).max(step_floor);
            continue;
        }
        let oriented_tangent = if corrected.tangent.dot(&travel) < 0.0 {
            -corrected.tangent
        } else {
            corrected.tangent
        };

        // Curvature estimate via the turning angle over this chord.
        let cos_turn = (current.tangent * direction)
            .dot(&oriented_tangent)
            .clamp(-1.0, 1.0);
        let turn = cos_turn.acos();

        // Reject a step that violates either criterion and retry at half the
        // chord from the same anchor:
        //   * turn  — the chord skipped a high-curvature bend;
        //   * sagitta — the chord's mid-point deviation from the true arc,
        //     `travel·turn/8` (substituting `R = travel/turn` into `c²/8R`),
        //     exceeds the caller's distance tolerance.
        // Both are gated on `step_size > step_floor` so the retry always
        // terminates: the chord strictly decreases and the floor is positive.
        let over_turn = turn > 2.0 * TURN_TARGET;
        let over_sagitta = travel_len * turn * 0.125 > tol;
        if (over_turn || over_sagitta) && step_size > step_floor {
            n_reject += 1;
            step_size = (step_size * 0.5).max(step_floor);
            continue;
        }

        // Loop closure: near the seed in position AND aligned in tangent.
        // The radius tracks the just-travelled chord so it closes within a
        // step of the true seed, not a large step early.
        if curve.points.len() > 8 {
            let close_radius = (travel_len * 1.5).max(tolerance.distance() * 10.0);
            let dist_to_seed = (corrected.position - seed_pos).magnitude();
            let tangent_aligned = oriented_tangent.dot(&seed_tangent) > 0.5;
            if dist_to_seed < close_radius && tangent_aligned {
                *closed_out = true;
                why = "closed";
                break;
            }
        }

        // A sample where the two normals are parallel is a point of
        // TANGENTIAL contact: the "tangent" there is the arbitrary fallback
        // of `compute_intersection_tangent`, so the trace no longer follows
        // any curve. A run of them means the surfaces touch along a band --
        // a shared patch the seeding missed (it covered too few samples to
        // tell), or a tangential contact the marcher cannot follow. Refused:
        // a march through it walks the band at random and hands back curves
        // that are on neither face's boundary nor on a cut (2026-12-16: two
        // coincident cones traced 11 such "curves", and the boolean then spent
        // minutes splitting faces along them).
        if normals_parallel(surface1, surface2, corrected.uv1, corrected.uv2, tolerance) {
            tangential_run += travel_len;
            if tangential_run > TANGENTIAL_RUN_CHORDS * nominal_step {
                return Err(MathError::CoincidentSurfaces(format!(
                    "{:?} and {:?}: the trace ran {tangential_run:.3e} (over \
                     {TANGENTIAL_RUN_CHORDS} nominal chords of {nominal_step:.3e}) with \
                     parallel normals -- a band of tangential contact, not a transversal curve",
                    surface1.surface_type(),
                    surface2.surface_type()
                )));
            }
        } else {
            tangential_run = 0.0;
        }

        curve.points.push(corrected.position);
        curve.params1.push(corrected.uv1);
        curve.params2.push(corrected.uv2);
        curve.tangents.push(oriented_tangent);

        current = IntersectionPoint {
            tangent: oriented_tangent,
            ..corrected
        };
        total_steps += 1;

        // Curvature-adaptive step update: scale toward the turning target,
        // then clamp to the sagitta chord for the local radius of curvature.
        let scale = if turn > 1e-9 {
            (TURN_TARGET / turn).clamp(0.5, 2.0)
        } else {
            2.0
        };
        // R = travel / turn. A vanishing turn means a locally straight branch,
        // where the sagitta imposes no bound at all.
        let sagitta_chord = if turn > 1e-9 {
            (8.0 * (travel_len / turn) * tol).sqrt()
        } else {
            f64::INFINITY
        };
        step_size = (step_size * scale)
            .min(sagitta_chord)
            .min(step_ceiling)
            .max(step_floor);
    }

    if ssi_trace_enabled() {
        eprintln!(
            "[ssi]     dir {direction:+.0}: {why} steps={total_steps} iters={n_iters}              retries(diverge={n_diverge} stationary={n_stationary} reject={n_reject})              final_step={step_size:.3e} floor={step_floor:.3e}"
        );
    }

    Ok(())
}

/// Corrector: pull the *predicted* point back onto the intersection curve.
///
/// The predictor advances the last accepted point a small chord along the
/// curve tangent, landing `predicted` slightly off the intersection. This
/// corrector projects `predicted` onto each surface (seeded at the anchor
/// parameters `uv{1,2}_init` so the Newton stays on the local branch), then
/// runs von-Neumann alternating projection between the two surfaces until the
/// inter-surface gap collapses — the standard relaxation corrector of
/// Patrikalakis & Maekawa (2002) §5.8.2 and Barnhill, Farin, Jordan & Piper
/// (1987).
///
/// **Advance is essential.** A prior revision took `predicted` but ignored it,
/// re-projecting from the *anchor's own* parameters; since the anchor already
/// lies on the intersection, the corrector returned the anchor unchanged and
/// the trace never moved — every "curve" collapsed to a single repeated point.
/// Seeding the projection from `predicted` is what makes each step move the
/// solution forward by one chord.
///
/// Returns:
/// - `Ok(Some(point))` when the corrector converged (gap below
///   `tolerance.distance()`).
/// - `Ok(None)` when the corrector *diverged* — the inter-surface gap failed
///   to monotonically decrease for `DIVERGENCE_PATIENCE` consecutive
///   iterations, or the budget was exhausted. The caller subdivides the
///   prediction step and retries, or terminates the trace cleanly.
/// - `Err(_)` for evaluation / closest-point errors the caller cannot recover
///   from.
fn correct_to_intersection(
    surface1: &dyn Surface,
    surface2: &dyn Surface,
    predicted: &Point3,
    uv1_init: (f64, f64),
    uv2_init: (f64, f64),
    tolerance: &Tolerance,
) -> MathResult<Option<IntersectionPoint>> {
    /// Patience for the monotonic-decrease check. Numerical noise can
    /// produce a single non-decreasing iteration even on a healthy
    /// corrector path; three in a row is a clean "the seed pair is in
    /// the wrong basin" signal.
    const DIVERGENCE_PATIENCE: usize = 3;
    /// Hard iteration cap. Alternating projection is linearly convergent in
    /// the worst case; 40 iterations is a generous upper bound for a pair of
    /// well-conditioned smooth surfaces. Hitting the cap without converging is
    /// treated as divergence — the caller subdivides and retries.
    const MAX_ITERATIONS: usize = 40;

    // Seed the corrector by projecting the PREDICTED point onto each surface,
    // starting the Newton from the anchor parameters so the foot-point stays
    // on the local branch (critical on periodic / unbounded domains). This is
    // what advances the trace by one chord.
    let mut uv1 =
        find_closest_point_on_surface_from(surface1, predicted, Some(uv1_init), tolerance)?.uv;
    let mut uv2 =
        find_closest_point_on_surface_from(surface2, predicted, Some(uv2_init), tolerance)?.uv;

    let mut prev_gap_sq = f64::INFINITY;
    let mut non_decreasing_streak: usize = 0;
    let tol_sq = tolerance.distance_squared();

    for _ in 0..MAX_ITERATIONS {
        let p1 = surface1.evaluate_full(uv1.0, uv1.1)?.position;
        let p2 = surface2.evaluate_full(uv2.0, uv2.1)?.position;

        let f = p1 - p2;
        let gap_sq = f.magnitude_squared();
        if gap_sq < tol_sq {
            let position = (p1 + p2) * 0.5;
            let tangent = compute_intersection_tangent(surface1, surface2, uv1, uv2)?;
            return Ok(Some(IntersectionPoint {
                position,
                uv1,
                uv2,
                tangent,
            }));
        }

        // Monotone-decrease check. A small slack factor (0.999) keeps
        // numerical jitter at the lower end of the convergence trail
        // from spuriously triggering divergence on a corrector that
        // is in fact converging — but only just.
        if gap_sq >= prev_gap_sq * 0.999 {
            non_decreasing_streak += 1;
            if non_decreasing_streak >= DIVERGENCE_PATIENCE {
                return Ok(None);
            }
        } else {
            non_decreasing_streak = 0;
        }
        prev_gap_sq = gap_sq;

        // Von-Neumann alternating projection with anchor-local Newton seeds:
        // project surface-2's point onto surface 1, then that onto surface 2.
        // For transversal intersections this converges to the shared point
        // nearest the current iterate.
        uv1 = find_closest_point_on_surface_from(surface1, &p2, Some(uv1), tolerance)?.uv;
        let p1_new = surface1.evaluate_full(uv1.0, uv1.1)?.position;
        uv2 = find_closest_point_on_surface_from(surface2, &p1_new, Some(uv2), tolerance)?.uv;
    }

    // Budget exhausted without converging. Treat as divergence so the
    // caller can subdivide rather than absorb the best-so-far gap into
    // the traced curve.
    Ok(None)
}

/// `true` when `uv` lies strictly outside the surface's parameter bounds. A
/// *periodic* parameter is never out of bounds — it wraps — so a trace that
/// crosses a closed surface's seam continues instead of terminating there.
fn is_out_of_bounds(surface: &dyn Surface, uv: (f64, f64)) -> bool {
    let bounds = surface.parameter_bounds();
    let u_out = !surface.is_periodic_u() && (uv.0 < bounds.0 .0 || uv.0 > bounds.0 .1);
    let v_out = !surface.is_periodic_v() && (uv.1 < bounds.1 .0 || uv.1 > bounds.1 .1);
    u_out || v_out
}

/// Convert a traced intersection curve into a NURBS curve by interpolating
/// the sample points with chord-length parameterization.
pub fn intersection_curve_to_nurbs(
    curve: &IntersectionCurve,
    degree: usize,
) -> MathResult<NurbsCurve> {
    if curve.points.len() < degree + 1 {
        return Err(MathError::InvalidParameter(format!(
            "Need at least {} points for degree {} curve",
            degree + 1,
            degree
        )));
    }

    let mut chord_lengths = vec![0.0];
    let mut total_length = 0.0;
    for i in 1..curve.points.len() {
        let length = (curve.points[i] - curve.points[i - 1]).magnitude();
        total_length += length;
        chord_lengths.push(total_length);
    }
    if total_length > 0.0 {
        for length in &mut chord_lengths {
            *length /= total_length;
        }
    }

    fit_nurbs_curve_through_points(&curve.points, &chord_lengths, degree)
}

/// Calibrated bound on [`intersection_curve_to_nurbs_checked`]'s measured
/// deviation, as a multiple of the caller's requested distance tolerance.
///
/// [`intersection_curve_to_nurbs`] does not solve a true interpolation
/// system — it seeds a clamped B-spline's CONTROL POINTS directly with the
/// marched samples, which pins the curve exactly at the first and last
/// sample but only approximately at the interior ones. Measured on this
/// crate's own dense marched fixtures (sagitta-adaptive stepper, so chords
/// are already tolerance-scaled): sphere-sphere overlap measured
/// 1.93× the requested tolerance at 2066 points, orthogonal cylinders
/// 1.88× at 3721 points. Both cluster tightly, so the residual is a
/// property of using raw samples as control points, not of either fixture's
/// curvature. `3.0` sits with real headroom above both measurements — a
/// densely-marched, well-behaved curve passes; a curve decimated to a
/// fraction of its samples (this module's own red case) measures far
/// beyond it and correctly refuses.
const MAX_FIT_DEVIATION_FACTOR: f64 = 3.0;

/// [`intersection_curve_to_nurbs`], but MEASURES how far the fitted curve
/// deviates from the true surface-surface intersection it approximates and
/// refuses — [`MathError::ToleranceExceeded`], naming both numbers — when
/// that deviation exceeds the caller's tolerance by more than
/// [`MAX_FIT_DEVIATION_FACTOR`].
///
/// The traced sample points lie on the true intersection within the
/// marching tolerance; the fitted curve is only PINNED at those samples
/// (see [`MAX_FIT_DEVIATION_FACTOR`] for why even that is approximate) and
/// makes no promise about hugging the true curve BETWEEN them. This
/// evaluates the fit at the midpoint of every consecutive sample pair (the
/// point on the fit furthest, by construction, from an anchor) and measures
/// its distance to both `surface1` and `surface2` via closest-point
/// projection, seeded from that sample's own recorded `(u, v)` — not the
/// domain midpoint, which `find_closest_point_on_surface`'s own docs warn
/// converges to the wrong minimum on periodic/unbounded domains and would
/// overstate the deviation into a false refusal. A point genuinely on the
/// true intersection lies on both surfaces at once, so the achieved
/// deviation is the larger of the two per-checkpoint distances, maximized
/// over every checkpoint — always a magnitude (a distance is never
/// negative), not a signed requested-minus-measured comparison; there is no
/// meaningful single "direction" for two independent per-surface distances
/// the way `queries::fidelity`'s single-quantity comparisons have one.
///
/// Follows the same discipline `queries::fidelity` establishes elsewhere in
/// this kernel: requested vs measured, and NOTHING measured is never
/// reported as a pass — a curve with fewer than two samples (nothing lies
/// BETWEEN them to check) is refused by the underlying
/// [`intersection_curve_to_nurbs`] call before any measurement is attempted,
/// never silently accepted with an invented zero deviation.
pub fn intersection_curve_to_nurbs_checked(
    curve: &IntersectionCurve,
    degree: usize,
    surface1: &dyn Surface,
    surface2: &dyn Surface,
    tolerance: &Tolerance,
) -> MathResult<NurbsCurve> {
    let fitted = intersection_curve_to_nurbs(curve, degree)?;

    let n = curve.points.len();
    let mut chord = vec![0.0_f64; n];
    let mut total = 0.0;
    for i in 1..n {
        total += (curve.points[i] - curve.points[i - 1]).magnitude();
        chord[i] = total;
    }
    if total > 0.0 {
        for c in &mut chord {
            *c /= total;
        }
    }

    let mut achieved: f64 = 0.0;
    for i in 0..n.saturating_sub(1) {
        let t_mid = 0.5 * (chord[i] + chord[i + 1]);
        let p = fitted.evaluate(t_mid).point;
        let c1 =
            find_closest_point_on_surface_from(surface1, &p, Some(curve.params1[i]), tolerance)?;
        let c2 =
            find_closest_point_on_surface_from(surface2, &p, Some(curve.params2[i]), tolerance)?;
        let d1 = (c1.position - p).magnitude();
        let d2 = (c2.position - p).magnitude();
        achieved = achieved.max(d1.max(d2));
    }

    let allowed = tolerance.distance() * MAX_FIT_DEVIATION_FACTOR;
    if achieved > allowed {
        return Err(MathError::ToleranceExceeded {
            requested: tolerance.distance(),
            achieved,
        });
    }

    Ok(fitted)
}

/// Fit a NURBS curve that passes (approximately) through the given points
/// at the given parameter values, using averaging for interior knots.
fn fit_nurbs_curve_through_points(
    points: &[Point3],
    params: &[f64],
    degree: usize,
) -> MathResult<NurbsCurve> {
    let n = points.len();
    let num_control_points = n;

    let mut knots = vec![0.0_f64; degree + 1];
    for i in 1..num_control_points - degree {
        let mut sum = 0.0;
        for j in 0..degree {
            sum += params[i + j];
        }
        knots.push(sum / degree as f64);
    }
    knots.extend(vec![1.0_f64; degree + 1]);

    let knot_vector = KnotVector::new(knots)?;

    NurbsCurve::new(
        points.to_vec(),
        vec![1.0; points.len()],
        knot_vector.values().to_vec(),
        degree,
    )
    .map_err(|e| MathError::InvalidParameter(format!("Failed to create NURBS curve: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::surface::{Cylinder, Plane, Sphere};

    fn tol() -> Tolerance {
        Tolerance::from_distance(1e-6)
    }

    /// The seed search projects every grid sample onto the other surface
    /// with no initial guess. A local Newton started at the parameter box's
    /// midpoint (u = pi, the far side of a cylinder) converges to whichever
    /// stationary point of the distance it starts near -- for points on the
    /// near side, the FARTHEST point, a diameter away -- so every sample on
    /// that side failed the seed pre-filter and a real branch got no seed
    /// (2026-12-09 blister tray: an X drill through mirror-image NURBS walls
    /// found 67 seeds on one wall and 0 on the other). The projection must
    /// be the global footpoint wherever the point sits around the axis.
    #[test]
    fn seed_projection_finds_the_nearest_point_all_round_a_cylinder() {
        let cyl = Cylinder::new_finite(Point3::new(-30.0, 0.0, -10.0), Vector3::X, 2.0, 60.0)
            .expect("finite cylinder");
        let x_dir = cyl.ref_dir;
        let y_dir = cyl.axis.cross(&x_dir);
        let t = tol();
        let off = 0.05;
        for k in 0..16 {
            let angle = std::f64::consts::TAU * k as f64 / 16.0;
            let radial = x_dir * angle.cos() + y_dir * angle.sin();
            let target = cyl.origin + cyl.axis * 30.0 + radial * (2.0 + off);
            let found = find_closest_point_on_surface(&cyl, &target, &t).expect("projection");
            let gap = (found.position - target).magnitude();
            assert!(
                (gap - off).abs() < 1e-6,
                "angle {angle:.3}: footpoint {gap:.4} mm away, the surface is {off} mm away"
            );
        }
    }

    #[test]
    fn plane_plane_transverse_yields_line() {
        // XY plane at z = 0 and XZ plane at y = 0 → intersection along X axis.
        let xy = Plane::xy(0.0);
        let xz = Plane::from_point_normal(Point3::ORIGIN, Vector3::Y).expect("xz plane");
        let t = tol();
        let curves = intersect_surfaces(&xy, &xz, &t).expect("ssi");
        assert_eq!(curves.len(), 1, "expected single line of intersection");
        let c = &curves[0];
        assert!(!c.points.is_empty());
        // Every sample should lie on both planes: y ≈ 0 and z ≈ 0.
        for p in &c.points {
            assert!(p.y.abs() < 1e-6, "y={}", p.y);
            assert!(p.z.abs() < 1e-6, "z={}", p.z);
        }
        // Tangent aligns with ±X axis.
        let tang = c.tangents[0];
        assert!((tang.x.abs() - 1.0).abs() < 1e-6);
        assert!(tang.y.abs() < 1e-6 && tang.z.abs() < 1e-6);
        assert!(!c.is_closed);
    }

    #[test]
    fn plane_plane_parallel_yields_empty() {
        // Two parallel XY planes at different Z heights.
        let low = Plane::xy(0.0);
        let high = Plane::xy(5.0);
        let t = tol();
        let curves = intersect_surfaces(&low, &high, &t).expect("ssi");
        assert!(curves.is_empty(), "parallel planes must yield no curves");
    }

    #[test]
    fn non_intersecting_objects_yield_empty() {
        // Two small spheres placed far apart.
        let s1 = Sphere::new(Point3::ORIGIN, 1.0).expect("s1");
        let s2 = Sphere::new(Point3::new(100.0, 0.0, 0.0), 1.0).expect("s2");
        let t = tol();
        let curves = intersect_surfaces(&s1, &s2, &t).expect("ssi");
        assert!(curves.is_empty());
    }

    #[test]
    fn plane_cylinder_axial_cut_yields_curve() {
        // Cylinder along Z axis, radius 1, intersected with plane z = 0.
        let cyl = Cylinder::new(Point3::new(0.0, 0.0, -2.0), Vector3::Z, 1.0).expect("cyl");
        let plane = Plane::xy(0.0);
        let t = tol();
        let curves = intersect_surfaces(&cyl, &plane, &t).expect("ssi");
        assert!(!curves.is_empty(), "expected ≥1 intersection curve");
        // Every sample lies on z = 0 and at radius ≈ 1 from the axis.
        for c in &curves {
            for p in &c.points {
                assert!(p.z.abs() < 1e-3, "z = {} not near 0", p.z);
                let r = (p.x * p.x + p.y * p.y).sqrt();
                assert!((r - 1.0).abs() < 1e-2, "radius {} not near 1", r);
            }
        }
    }

    #[test]
    fn sphere_plane_equator_yields_closed_circle() {
        // Plane through sphere center produces the equator — a closed unit circle.
        let sphere = Sphere::new(Point3::ORIGIN, 1.0).expect("sphere");
        let plane = Plane::xy(0.0);
        let t = tol();
        let curves = intersect_surfaces(&sphere, &plane, &t).expect("ssi");
        assert!(!curves.is_empty(), "sphere equator must intersect plane");
        // At least one traced curve should be closed and lie on the unit circle.
        let mut found_equator = false;
        for c in &curves {
            if c.points.is_empty() {
                continue;
            }
            let all_on_equator = c.points.iter().all(|p| {
                let r = (p.x * p.x + p.y * p.y).sqrt();
                p.z.abs() < 1e-3 && (r - 1.0).abs() < 1e-2
            });
            // Closure: explicit flag or polyline endpoints within tolerance.
            let endpoint_close = {
                let first = c.points[0];
                let last = c.points[c.points.len() - 1];
                (first - last).magnitude() < 1e-2
            };
            if all_on_equator && (c.is_closed || endpoint_close) {
                found_equator = true;
                break;
            }
        }
        assert!(
            found_equator,
            "expected at least one closed equator curve on the unit circle"
        );
    }

    #[test]
    fn cylinder_cylinder_orthogonal_yields_intersection() {
        // Two unit cylinders whose axes cross at the origin at a right angle
        // (Z-axis and X-axis). The marching algorithm should find at least one
        // traced curve whose samples lie on both surfaces within tolerance.
        let cyl_z = Cylinder::new(Point3::new(0.0, 0.0, -3.0), Vector3::Z, 1.0).expect("cyl_z");
        let cyl_x = Cylinder::new(Point3::new(-3.0, 0.0, 0.0), Vector3::X, 1.0).expect("cyl_x");
        let t = tol();
        let curves = intersect_surfaces(&cyl_z, &cyl_x, &t).expect("ssi");
        assert!(
            !curves.is_empty(),
            "orthogonal cylinder pair must intersect"
        );
        // Every sample must lie on both cylindrical surfaces: radius 1 from each axis.
        for c in &curves {
            for p in &c.points {
                let r_z = (p.x * p.x + p.y * p.y).sqrt();
                let r_x = (p.y * p.y + p.z * p.z).sqrt();
                assert!(
                    (r_z - 1.0).abs() < 5e-2,
                    "distance from Z-axis {} not near 1",
                    r_z
                );
                assert!(
                    (r_x - 1.0).abs() < 5e-2,
                    "distance from X-axis {} not near 1",
                    r_x
                );
            }
        }
    }

    #[test]
    fn sphere_sphere_externally_tangent_terminates_cleanly() {
        // Two unit spheres whose surfaces just touch at the origin's
        // +X direction: centres at -1 and +1 along X, radius 1 each.
        // The intersection set is a single point (measure-zero in the
        // 1-D curve sense). Pre-F1-δ, the corrector would absorb the
        // best-so-far ~zero-gap output into the trace and either spin
        // for 1000 steps producing noise or generate a long degenerate
        // curve. Post-F1-δ, divergence detection terminates the trace
        // cleanly; the result is either no curve or a tiny stub at
        // the contact point, never a 1000-point noise polyline.
        let s1 = Sphere::new(Point3::new(-1.0, 0.0, 0.0), 1.0).expect("s1");
        let s2 = Sphere::new(Point3::new(1.0, 0.0, 0.0), 1.0).expect("s2");
        let t = tol();
        let curves = intersect_surfaces(&s1, &s2, &t).expect("ssi");
        // Whatever the marcher produced must not be a runaway long
        // polyline — the failure mode this slice closes is producing
        // hundreds of points that aren't actually on the intersection.
        // A handful of points clustered near the contact is acceptable;
        // hundreds is not.
        for c in &curves {
            assert!(
                c.points.len() < 50,
                "tangent contact must not produce {} trace points",
                c.points.len()
            );
            // Every produced point must lie close to the shared
            // tangent point (the origin) since that is the only
            // geometric intersection. Allow generous slack since
            // tangent-corrector convergence is intrinsically noisy.
            for p in &c.points {
                let dist = (*p - Point3::ORIGIN).magnitude();
                assert!(
                    dist < 0.1,
                    "tangent-contact trace point {:?} too far from origin (dist {})",
                    p,
                    dist
                );
            }
        }
    }

    #[test]
    fn corrector_diverges_on_non_intersection_seed() {
        // The corrector is internal; exercise it through a scenario
        // where the marching seeder might in principle hand back a
        // bad pair. Two coaxial cylinders of different radii (no
        // intersection) — the seed pre-filter rules out grid samples
        // far from the other surface, and the corrector divergence
        // path closes any residual seed that slipped through. The
        // intersect_surfaces contract: empty result, not a runaway
        // trace.
        let inner = Cylinder::new(Point3::new(0.0, 0.0, -2.0), Vector3::Z, 0.5).expect("inner");
        let outer = Cylinder::new(Point3::new(0.0, 0.0, -2.0), Vector3::Z, 1.5).expect("outer");
        let t = tol();
        let curves = intersect_surfaces(&inner, &outer, &t).expect("ssi");
        assert!(
            curves.is_empty(),
            "coaxial cylinders of distinct radii must yield no intersection, got {} curves",
            curves.len()
        );
    }

    #[test]
    fn sphere_sphere_overlap_yields_intersection() {
        // Two unit spheres offset by 1 along X — they intersect in the plane x = 0.5
        // on a circle of radius sqrt(3)/2. Exercises marching on a purely numerical
        // path (no analytical specialization), analogous to a NURBS-NURBS case.
        let s1 = Sphere::new(Point3::ORIGIN, 1.0).expect("s1");
        let s2 = Sphere::new(Point3::new(1.0, 0.0, 0.0), 1.0).expect("s2");
        let t = tol();
        let curves = intersect_surfaces(&s1, &s2, &t).expect("ssi");
        assert!(!curves.is_empty(), "overlapping spheres must intersect");
        let expected_radius = (3.0_f64).sqrt() / 2.0;
        for c in &curves {
            for p in &c.points {
                assert!((p.x - 0.5).abs() < 5e-2, "sample x = {} not near 0.5", p.x);
                let r = (p.y * p.y + p.z * p.z).sqrt();
                assert!(
                    (r - expected_radius).abs() < 5e-2,
                    "radius {} not near {}",
                    r,
                    expected_radius
                );
            }
        }
    }

    // ===== Fix 3 (exact-curves brief): the NURBS fit states its own error =====

    #[test]
    fn checked_fit_of_a_densely_marched_curve_meets_tolerance() {
        // Sphere-sphere overlap: the marcher's canonical "no analytic
        // specialization" fixture, densely sampled by the sagitta-adaptive
        // stepper. A healthy fit through dense samples must MEASURE within
        // the calibrated bound and succeed — Fix 3 must not make every
        // marched fit refuse, only genuinely bad ones.
        let s1 = Sphere::new(Point3::ORIGIN, 1.0).expect("s1");
        let s2 = Sphere::new(Point3::new(1.0, 0.0, 0.0), 1.0).expect("s2");
        let t = tol();
        let curves = intersect_surfaces(&s1, &s2, &t).expect("ssi");
        let c = curves
            .iter()
            .find(|c| c.points.len() >= 4)
            .expect("a curve with >= 4 points");
        let fitted = intersection_curve_to_nurbs_checked(c, 3, &s1, &s2, &t)
            .expect("a densely-marched fit must meet the calibrated bound");
        // Sanity: still the same interpolant `intersection_curve_to_nurbs`
        // would have produced (Fix 3 measures, it does not change the fit).
        assert_eq!(fitted.control_points.len(), c.points.len());
    }

    #[test]
    fn checked_fit_of_a_decimated_curve_refuses_naming_the_deviation() {
        // Keep only every 8th sample of a genuine marched curve — the
        // resulting curve is still a valid `IntersectionCurve` (its own
        // points still lie on both spheres), but interpolating a cubic
        // through 8x-sparser anchors bulges well off the true sphere-sphere
        // circle BETWEEN them. This is the case Fix 3 exists to catch: a fit
        // that looks exactly like a healthy one (same struct, same "always
        // succeeds" prior behavior) and is not.
        let s1 = Sphere::new(Point3::ORIGIN, 1.0).expect("s1");
        let s2 = Sphere::new(Point3::new(1.0, 0.0, 0.0), 1.0).expect("s2");
        let t = tol();
        let curves = intersect_surfaces(&s1, &s2, &t).expect("ssi");
        let dense = curves
            .iter()
            .find(|c| c.points.len() >= 64)
            .expect("a curve with plenty of points to decimate");
        let sparse = IntersectionCurve {
            points: dense.points.iter().step_by(8).copied().collect(),
            params1: dense.params1.iter().step_by(8).copied().collect(),
            params2: dense.params2.iter().step_by(8).copied().collect(),
            tangents: dense.tangents.iter().step_by(8).copied().collect(),
            is_closed: dense.is_closed,
        };
        assert!(sparse.points.len() >= 4, "decimation left too few points");

        let result = intersection_curve_to_nurbs_checked(&sparse, 3, &s1, &s2, &t);
        match result {
            Err(MathError::ToleranceExceeded {
                requested,
                achieved,
            }) => {
                assert!((requested - t.distance()).abs() < 1e-15);
                assert!(
                    achieved > requested,
                    "a refusal must name a deviation that actually exceeds what was requested \
                     (achieved={achieved:e}, requested={requested:e})"
                );
            }
            other => panic!(
                "expected a typed ToleranceExceeded refusal naming the achieved deviation, got: \
                 {other:?}"
            ),
        }
    }

    #[test]
    fn checked_fit_omits_measurement_rather_than_reports_green_when_too_few_points() {
        // Fewer than 2 samples: there is nothing BETWEEN samples to check, so
        // the deviation measurement has nothing to measure. This must not be
        // silently reported as "0 deviation, passes" — the underlying
        // `intersection_curve_to_nurbs` already refuses below degree+1
        // points, so the checked variant inherits that honest refusal
        // rather than inventing a green verdict over an unmeasured curve.
        let s1 = Sphere::new(Point3::ORIGIN, 1.0).expect("s1");
        let s2 = Sphere::new(Point3::new(1.0, 0.0, 0.0), 1.0).expect("s2");
        let t = tol();
        let too_few = IntersectionCurve {
            points: vec![Point3::new(0.5, 0.0, 1.0), Point3::new(0.5, 0.5, 0.866)],
            params1: vec![(0.0, 0.0); 2],
            params2: vec![(0.0, 0.0); 2],
            tangents: vec![Vector3::Z; 2],
            is_closed: false,
        };
        assert!(intersection_curve_to_nurbs_checked(&too_few, 3, &s1, &s2, &t).is_err());
    }

    // ===== Work bounds: a march never runs unbounded, and never returns cut short =====

    /// Seeds and nominal chord for two orthogonal unit cylinders -- a pair
    /// with two closed branches the default budget traces comfortably.
    fn orthogonal_cylinders() -> (Cylinder, Cylinder, SeedCloud, f64) {
        let cyl_z = Cylinder::new(Point3::new(0.0, 0.0, -3.0), Vector3::Z, 1.0).expect("cyl_z");
        let cyl_x = Cylinder::new(Point3::new(-3.0, 0.0, 0.0), Vector3::X, 1.0).expect("cyl_x");
        let cloud = find_intersection_seeds(&cyl_z, &cyl_x, &tol()).expect("seeds");
        let nominal = nominal_march_step(&cloud.seeds, &tol());
        (cyl_z, cyl_x, cloud, nominal)
    }

    #[test]
    fn the_derived_budget_traces_orthogonal_cylinders_without_refusal() {
        let (a, b, cloud, nominal) = orthogonal_cylinders();
        let budget = MarchBudget::derive(cloud.extent, nominal, cloud.n_u, cloud.n_v, &tol());
        assert!(budget.steps_per_branch >= MIN_STEPS_PER_BRANCH);
        assert!(budget.steps_per_branch <= MAX_STEPS_PER_BRANCH);
        let curves = march_seeds(&a, &b, &cloud.seeds, nominal, &tol(), &budget)
            .expect("a well-posed march fits its derived budget");
        assert!(!curves.is_empty());
    }

    #[test]
    fn a_branch_past_its_step_bound_is_refused_not_truncated() {
        let (a, b, cloud, nominal) = orthogonal_cylinders();
        let budget = MarchBudget {
            steps_per_branch: 10,
            total_iterations: usize::MAX,
            max_branches: usize::MAX,
        };
        match march_seeds(&a, &b, &cloud.seeds, nominal, &tol(), &budget) {
            Err(MathError::WorkBoundExceeded { bound, what }) => {
                assert_eq!(bound, 10);
                assert!(what.contains("steps"), "{what}");
            }
            other => panic!("a 10-step bound must refuse the trace, got {other:?}"),
        }
    }

    #[test]
    fn a_march_past_its_iteration_bound_is_refused() {
        let (a, b, cloud, nominal) = orthogonal_cylinders();
        let budget = MarchBudget {
            steps_per_branch: usize::MAX,
            total_iterations: 25,
            max_branches: usize::MAX,
        };
        match march_seeds(&a, &b, &cloud.seeds, nominal, &tol(), &budget) {
            Err(MathError::WorkBoundExceeded { bound, what }) => {
                assert_eq!(bound, 25);
                assert!(what.contains("iterations"), "{what}");
            }
            other => panic!("a 25-iteration bound must refuse the march, got {other:?}"),
        }
    }

    #[test]
    fn a_march_past_its_branch_bound_is_refused() {
        let (a, b, cloud, nominal) = orthogonal_cylinders();
        assert!(cloud.seeds.len() >= 2, "the fixture needs two seeds");
        let budget = MarchBudget {
            steps_per_branch: usize::MAX,
            total_iterations: usize::MAX,
            max_branches: 0,
        };
        match march_seeds(&a, &b, &cloud.seeds, nominal, &tol(), &budget) {
            Err(MathError::WorkBoundExceeded { bound, what }) => {
                assert_eq!(bound, 0);
                assert!(what.contains("branches"), "{what}");
            }
            other => panic!("a zero-branch bound must refuse the march, got {other:?}"),
        }
    }

    /// A sphere and the same sphere: every sample lies on both with parallel
    /// normals -- refused at seeding, before a single step is traced.
    #[test]
    fn a_shared_patch_is_refused_at_seeding() {
        let s1 = Sphere::new(Point3::new(1.0, 2.0, 3.0), 2.5).expect("s1");
        let mut s2 = s1;
        s2.ref_dir = Vector3::new(0.0, 1.0, 0.0);
        s2.north_dir = Vector3::new(0.0, 0.0, -1.0);
        match intersect_surfaces(&s1, &s2, &tol()) {
            Err(MathError::CoincidentSurfaces(msg)) => {
                assert!(msg.contains("shared patch"), "{msg}");
            }
            other => panic!("identical spheres must be refused as coincident, got {other:?}"),
        }
    }

    /// A trace that starts on a shared patch -- seeded directly, past the
    /// seeding's own area-contact refusal, as a patch too small for the grid
    /// to see would be -- is refused once it has run a few chords along
    /// parallel normals, instead of wandering the patch and returning
    /// "curves" that are on no boundary.
    #[test]
    fn a_trace_along_a_band_of_tangential_contact_is_refused() {
        let mut a = Cylinder::new(Point3::ORIGIN, Vector3::Z, 2.0).expect("cylinder");
        a.height_limits = Some([0.0, 10.0]);
        let mut b = a;
        b.ref_dir = Vector3::Y;
        let uv1 = (0.7, 4.0);
        let position = a.point_at(uv1.0, uv1.1).expect("point");
        let uv2 = b.closest_point(&position, tol()).expect("foot");
        let seed = IntersectionPoint {
            position,
            uv1,
            uv2,
            tangent: compute_intersection_tangent(&a, &b, uv1, uv2).expect("tangent"),
        };
        let nominal = 0.05;
        let budget = MarchBudget::derive(12.0, nominal, 20, 20, &tol());
        let mut work = 0;
        match trace_intersection_curve(&a, &b, seed, &tol(), nominal, &budget, &mut work) {
            Err(MathError::CoincidentSurfaces(msg)) => {
                assert!(msg.contains("band of tangential contact"), "{msg}");
            }
            other => panic!("a trace along a shared patch must be refused, got {other:?}"),
        }
    }

    /// Point bins answer exactly what the all-pairs scan answered.
    #[test]
    fn point_bins_match_the_all_pairs_scan() {
        let pts: Vec<Point3> = (0..200)
            .map(|k| {
                let t = k as f64 * 0.173;
                Point3::new(t.cos() * 3.0, t.sin() * 3.0, t * 0.05 - 2.0)
            })
            .collect();
        let radius = 0.37;
        let bins = PointBins::new(&pts, radius);
        for k in 0..500 {
            let t = k as f64 * 0.0731;
            let q = Point3::new(t.sin() * 3.2, (t * 1.3).cos() * 2.9, t * 0.011 - 2.0);
            let brute = pts
                .iter()
                .any(|p| (*p - q).magnitude_squared() < radius * radius);
            assert_eq!(bins.any_within(&q, radius), brute, "query {q:?}");
        }
    }
}

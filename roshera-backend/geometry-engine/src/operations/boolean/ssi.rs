use super::*;
use crate::operations::boolean_general::AnalyticSurface;

/// Compute intersection curves between two surfaces
///
/// Uses specialized algorithms based on surface type pairs for maximum efficiency:
/// - Plane-Plane: Analytical line intersection
/// - Plane-Cylinder: Analytical circle/ellipse intersection
/// - Cylinder-Cylinder: Analytical quartic solving
/// - General case: Robust marching algorithm with adaptive step size
pub(super) fn surface_surface_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    match analytic_surface_intersection_curves(surface_a, surface_b, tolerance)? {
        Some(curves) => Ok(curves),
        // No closed-form handler covers this pair (e.g. NURBS×NURBS,
        // NURBS×Cylinder). Marching solver is the last resort.
        None => march_surface_intersection(surface_a, surface_b, tolerance),
    }
}

/// The closed-form half of [`surface_surface_intersection`]: every pair this
/// crate has an analytic solution for, and `None` for the pairs that do not
/// (the caller marches those). Factored out so this ONE match is the single
/// source of truth for "does an exact curve exist for this pair" — every
/// crate-internal consumer that needs an exact curve when one exists, not
/// just the boolean pipeline, calls [`analytic_surface_intersection`] (the
/// thin `Box<dyn Curve>`-only wrapper below) instead of re-deriving its own
/// notion of which pairs are analytic. See
/// `.superpowers/sdd/2026-08-16-exact-curves/brief.md` Fix 1: this crate
/// used to have `math::surface_intersection::intersect_surfaces` (marching,
/// no closed forms beyond plane∘plane) as a second, independently-consulted
/// answer for the very same question this match already settles — the
/// two-implementations defect the brief closes. `math::surface_intersection`
/// remains the marching PRIMITIVE (still used by [`march_surface_intersection`]
/// below and validated directly by its own hardening tests); it is no longer
/// consulted as a first answer by anything that could ask this match instead.
fn analytic_surface_intersection_curves(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Option<Vec<SurfaceIntersectionCurve>>> {
    // Dispatch by analytical role, NOT surface_type alone. A RuledSurface
    // built for an extrusion side wall reports surface_type=RuledSurface
    // but is geometrically planar — and a Plane-vs-planar-RuledSurface
    // intersection has a closed-form Line solution we must NOT route to
    // the marching solver (grid sampling misses thin intersection
    // lines, returning 0 curves and causing the boolean to silently
    // skip the cut). Same logic for the planar-vs-Cylinder /
    // planar-vs-Sphere paths.
    // Two coincident curved surfaces (the same cylinder, cone, sphere or
    // torus, however each is parametrized) are the same point set: there is
    // no intersection CURVE, and faces on them share area, which the boolean
    // resolves by classification. Answered here, before any pair is matched,
    // so no coincident pair can reach the marcher -- which on a coincident
    // pair finds a seed at every sample and never ends (cone x cone and torus
    // x torus have no closed-form arm below). Coincident planes are reported
    // by `plane_plane_intersection` as `CoplanarFaces`.
    if coincident_surfaces(surface_a, surface_b, tolerance).is_some() {
        return Ok(Some(Vec::new()));
    }
    let kind_a = analytical_surface_kind(surface_a, tolerance);
    let kind_b = analytical_surface_kind(surface_b, tolerance);
    use AnalyticalSurfaceKind::*;
    match (kind_a, kind_b) {
        (Planar, Planar) => plane_plane_intersection(surface_a, surface_b, tolerance).map(Some),
        (Planar, Cylinder) | (Cylinder, Planar) => {
            plane_cylinder_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        (Cylinder, Cylinder) => {
            cylinder_cylinder_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        (Planar, Sphere) | (Sphere, Planar) => {
            plane_sphere_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        (Sphere, Sphere) => sphere_sphere_intersection(surface_a, surface_b, tolerance).map(Some),
        (Cylinder, Sphere) | (Sphere, Cylinder) => {
            cylinder_sphere_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        (Planar, Cone) | (Cone, Planar) => {
            plane_cone_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        (Cone, Cylinder) | (Cylinder, Cone) => {
            cone_cylinder_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        (Cone, Sphere) | (Sphere, Cone) => {
            cone_sphere_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        // A PLANE cutting a general (NURBS / freeform) surface — the F1
        // cockpit-cut case. The intersection is the zero-set of the scalar
        // field d(u,v) = (S(u,v) - p0)·n over the general surface's parameter
        // domain, which `intersect_surface_plane` traces robustly
        // (marching-squares seeds + predictor-corrector). This is far more
        // reliable than the generic surface×surface marcher, which grid-samples
        // BOTH surfaces and routinely misses thin plane∩freeform curves —
        // leaving the freeform face un-split and the boolean rejecting the
        // result. Routing the plane case here is the fix for #17.
        (Planar, Other) | (Other, Planar) => {
            // A torus classifies as `Other`, so plane∘torus lands HERE, never in
            // the `plane_torus_intersection` arm below. The axis-perpendicular
            // section has an exact closed form (two latitude circles); every
            // other plane∘torus keeps the general plane tracer.
            if let Some(circles) = plane_torus_latitude_circles(surface_a, surface_b, tolerance)? {
                return Ok(Some(circles));
            }
            plane_general_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        _ => {
            use crate::primitives::surface::SurfaceType;
            if matches!(
                (surface_a.surface_type(), surface_b.surface_type()),
                (SurfaceType::Plane, SurfaceType::Torus) | (SurfaceType::Torus, SurfaceType::Plane)
            ) {
                return plane_torus_intersection(surface_a, surface_b, tolerance).map(Some);
            }
            Ok(None)
        }
    }
}

/// Crate-wide entry point for "give me the exact curve(s) this pair of
/// surfaces intersects in, if a closed form exists" — the single source of
/// truth every surface-surface consumer that wants exactness should call
/// FIRST, falling back to its own marching + curve-fit only on `Ok(None)`.
///
/// Thin: delegates to [`analytic_surface_intersection_curves`] (this
/// module's boolean-pipeline dispatcher) and discards the boolean-specific
/// `SurfaceIntersectionCurve` wrapper fields (`on_surface_a`/`on_surface_b`
/// parametric images, saddle `crossings`) that only the boolean face-split
/// pipeline consumes, keeping just the 3D curve.
///
/// Layering note: this lives in `operations::boolean` rather than `math::`
/// because the full analytic suite (~2500 lines: the quartic cylinder∘cylinder
/// solver, the general-position cylinder∘sphere QSIC, the torus quartic, the
/// saddle-crossing bookkeeping) is deeply interleaved with boolean-pipeline
/// helpers, and a mechanical relocation carries real regression risk for a
/// crate-cornerstone module with no matching payoff — `math::` cannot safely
/// re-delegate to boolean's OWN marching fallback without calling back into
/// itself (see [`march_surface_intersection`]'s doc comment), so the analytic
/// dispatch has to stay where its fallback already lives. `operations::intersect`
/// calling this is an ordinary same-layer sibling call. `primitives::surface`
/// calling this (its `dispatch_via_math_ssi` fallback) reaches from a lower
/// layer into a higher one — a real, acknowledged layering wart — but it is
/// the ONLY way to give that trait method's fallback branch an exact answer
/// without duplicating ~2500 lines of analytic geometry a second time, and a
/// crate-wide grep confirms zero production callers reach that trait method
/// today (`Surface::intersect()` has none outside test code), so the wart is
/// structural, not a live behavioral risk. See Fix 1 in
/// `.superpowers/sdd/2026-08-16-exact-curves/brief.md` for the full
/// assessment of why a full lift into `math::` was rejected.
pub(crate) fn analytic_surface_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Option<Vec<Box<dyn Curve>>>> {
    Ok(
        analytic_surface_intersection_curves(surface_a, surface_b, tolerance)?
            .map(|curves| curves.into_iter().map(|c| c.curve).collect()),
    )
}

/// Analytical role of a surface for boolean-intersection dispatch.
///
/// Distinguishes "this surface admits a closed-form intersection with
/// another planar/cylindrical/spherical surface" from "use the marching
/// solver". A `RuledSurface` whose normal is constant across its UV
/// domain (e.g. an extrusion side wall) is `Planar` here even though
/// `surface_type()` returns `RuledSurface`.
#[derive(Copy, Clone, Debug)]
pub(super) enum AnalyticalSurfaceKind {
    Planar,
    Cylinder,
    Sphere,
    Cone,
    Other,
}

pub(super) fn analytical_surface_kind(
    surface: &dyn Surface,
    tolerance: &Tolerance,
) -> AnalyticalSurfaceKind {
    use crate::primitives::surface::SurfaceType;
    match surface.surface_type() {
        SurfaceType::Plane => AnalyticalSurfaceKind::Planar,
        SurfaceType::Cylinder => AnalyticalSurfaceKind::Cylinder,
        SurfaceType::Sphere => AnalyticalSurfaceKind::Sphere,
        SurfaceType::Cone => AnalyticalSurfaceKind::Cone,
        _ => {
            if surface.is_planar(*tolerance) {
                AnalyticalSurfaceKind::Planar
            } else {
                AnalyticalSurfaceKind::Other
            }
        }
    }
}

/// Intersect a PLANE with a general (NURBS/freeform) surface by tracing the
/// zero-set of the signed plane-distance field over the general surface's
/// parameter domain. Uses `math::surface_plane_intersection` (marching-squares
/// seeds + predictor-corrector), which is robust where the generic dual-surface
/// marcher is not. Returns one [`SurfaceIntersectionCurve`] per traced branch.
fn plane_general_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    use crate::math::surface_plane_intersection::{
        intersect_surface_plane, SurfacePlaneIntersectionConfig,
    };

    // Identify the planar side. Exactly one of the pair is planar here (the
    // (Planar, Planar) case is handled by plane_plane_intersection upstream).
    let a_is_plane = surface_a.is_planar(*tolerance);
    let b_is_plane = surface_b.is_planar(*tolerance);
    let (plane, general, general_is_a) = match (a_is_plane, b_is_plane) {
        (true, false) => (surface_a, surface_b, false),
        (false, true) => (surface_b, surface_a, true),
        // Neither (or both) planar — not our case; fall back to marching.
        _ => return march_surface_intersection(surface_a, surface_b, tolerance),
    };

    // Plane through `evaluate_full(0,0)` (position + normal are constant on a
    // plane regardless of the (u,v) chosen).
    let pe = plane.evaluate_full(0.0, 0.0)?;
    let plane_origin = pe.position;
    let plane_normal = pe.normal;

    // Search the general surface's real parameter domain; scale the grid +
    // marching step to it. A denser grid than the generic marcher's default
    // (48² vs 20²) makes thin/curved intersections reliable without being
    // expensive (one scalar eval per node).
    let ((u0, u1), (v0, v1)) = general.parameter_bounds();
    let span_u = (u1 - u0).abs().clamp(1e-6, 1e6);
    let span_v = (v1 - v0).abs().clamp(1e-6, 1e6);
    let config = SurfacePlaneIntersectionConfig {
        tolerance: *tolerance,
        grid_resolution: 48,
        marching_step: span_u.min(span_v) / 200.0,
        max_curves: 64,
        param_bounds_override: Some(((u0, u1), (v0, v1))),
        nodes_on_grid_lines: false,
    };

    let branches = intersect_surface_plane(general, plane_origin, plane_normal, &config)?;

    let mut out = Vec::with_capacity(branches.len());
    for branch in branches {
        if branch.points.len() < 2 {
            continue;
        }
        let mut pts = Vec::with_capacity(branch.points.len());
        let mut general_params = Vec::with_capacity(branch.points.len());
        let mut plane_params = Vec::with_capacity(branch.points.len());
        for p in &branch.points {
            let gp = (p.u, p.v);
            // Plane params are dropped downstream (classification reads only the
            // 3D curve); compute a best-effort (u,v) so the parametric curve is
            // well-formed.
            let pp = plane
                .closest_point(&p.position, *tolerance)
                .unwrap_or((0.0, 0.0));
            let (pa, pb) = if general_is_a { (gp, pp) } else { (pp, gp) };
            pts.push(IntersectionPoint {
                position: p.position,
                params_a: pa,
                params_b: pb,
            });
            general_params.push(gp);
            plane_params.push(pp);
        }
        let curve = fit_curve_to_points(&pts, tolerance)?;
        let (params_a, params_b) = if general_is_a {
            (general_params, plane_params)
        } else {
            (plane_params, general_params)
        };
        out.push(SurfaceIntersectionCurve {
            curve,
            on_surface_a: create_parametric_curve(&params_a),
            on_surface_b: create_parametric_curve(&params_b),
            crossings: Vec::new(),
        });
    }
    Ok(out)
}

/// General surface-surface intersection for the boolean pipeline, delegated to
/// the kernel's canonical marcher (task #55).
///
/// This used to be a second, independent implementation of predictor-corrector
/// marching (`find_initial_intersection_points` + `march_from_point`), living
/// alongside [`crate::math::surface_intersection::intersect_surfaces`] and
/// disagreeing with it. The duplicate had a chord fixed at `tolerance × 10`
/// with no curvature adaptation, giving a total reach of `cap × chord` ≈ 2
/// world units regardless of feature size, so any curve larger than that was
/// traced partially and then discarded — the boolean silently saw "no
/// intersection" on ordinary large features. One marcher, one step law, one
/// set of guarantees.
pub(super) fn march_surface_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    use crate::math::MathError;
    let traced =
        crate::math::surface_intersection::intersect_surfaces(surface_a, surface_b, tolerance)
            .map_err(|e| match e {
                // The marcher's two honest refusals: a pair sharing an AREA
                // (no curve to trace) and a march past its derived work bound.
                // Both are outside what this boolean can answer -- refused,
                // typed, never a hang and never a truncated curve.
                MathError::CoincidentSurfaces(_) | MathError::WorkBoundExceeded { .. } => {
                    OperationError::NotImplemented(format!("surface-surface intersection: {e}"))
                }
                other => {
                    OperationError::NumericalError(format!("surface-surface intersection: {other}"))
                }
            })?;

    let mut branches = Vec::with_capacity(traced.len());
    for mut t in traced {
        // The marcher closes a loop when it comes back within a step of its
        // seed, and stops there: the last sample is up to a chord short of the
        // first. Everything downstream judges closure at the distance
        // tolerance, so such a loop read as OPEN, its fitted ends a step apart
        // -- and once trimmed to a face, its two halves met nowhere, leaving
        // the cut path broken at the seam (2026-12-09: a drill across a cone
        // strip, ends 4.7e-3 apart). The marcher's verdict closes the polyline
        // exactly, on its own first sample.
        if t.is_closed {
            if let (Some(&p), Some(&a), Some(&b)) =
                (t.points.first(), t.params1.first(), t.params2.first())
            {
                t.points.push(p);
                t.params1.push(a);
                t.params2.push(b);
            }
        }
        branches.push(TracedBranch::new(t.points, t.params1, t.params2)?);
    }
    chain_traced_branches(branches, tolerance)
        .into_iter()
        .map(|b| b.into_curve_on(surface_a, surface_b, tolerance))
        .collect()
}

/// How far, as a fraction of a traced curve's own size, the curve written
/// for two quadrics' intersection may lie from either surface: the kernel's
/// exact boundary integral holds every boundary curve to `1e-9` of the
/// part's size (which is no smaller than the curve's) before it measures.
const ON_BOTH_REL: f64 = 1e-9;

/// Rounds of halving the samples' spacing before giving up on
/// [`ON_BOTH_REL`]: each is about sixteen times closer for a cubic.
const ON_BOTH_ROUNDS: usize = 8;

/// The samples [`TracedBranch::into_curve_on`] starts from.
const ON_BOTH_START: usize = 16;

/// The degree of the curve through them: smooth to its fourth derivative,
/// for the integral's adaptive rule.
const ON_BOTH_DEGREE: usize = 5;

/// `p` moved onto the intersection of `a` and `b` (Newton on the two signed
/// distances, each surface's normal at its nearest point): `None` where it
/// does not settle within `eps` of both, or a normal is undefined (an apex,
/// a torus's pinch) or the two are parallel there (a tangency).
fn onto_both(a: &AnalyticSurface, b: &AnalyticSurface, p: Point3, eps: f64) -> Option<Point3> {
    let mut x = p;
    for _ in 0..30 {
        let (na, nb) = (a.normal_near(x)?, b.normal_near(x)?);
        let (fa, fb) = ((x - a.foot(x)).dot(&na), (x - b.foot(x)).dot(&nb));
        if fa.abs() <= eps && fb.abs() <= eps {
            return Some(x);
        }
        let c = na.dot(&nb);
        let det = 1.0 - c * c;
        if !(det > 1e-12) {
            return None;
        }
        // The least move `λ na + μ nb` cancelling both distances.
        let lambda = (fa - c * fb) / det;
        let mu = (fb - c * fa) / det;
        x = x - na * lambda - nb * mu;
    }
    None
}

impl TracedBranch {
    /// [`Self::into_curve`] where both surfaces are quadrics or a torus: the
    /// samples moved onto both surfaces exactly ([`onto_both`]) and the curve
    /// interpolated through them, with samples added between until it lies on
    /// both to [`ON_BOTH_REL`] of its size. The marcher's samples lie only
    /// within its tolerance of the intersection (5.2e-7 mm off on a drill
    /// across a cone strip), and a curve fitted through them that far off its
    /// faces is refused by the exact boundary integral (`CurveOffSurface`):
    /// both results of that drill were served their mesh estimates, and did
    /// not conserve the part's volume (export-engine
    /// `step_marched_curves_trimmed_to_faces`). Any other pair, or a curve
    /// that will not come that close, is fitted as before (its measure then
    /// stays the labelled mesh estimate).
    pub(super) fn into_curve_on(
        self,
        surface_a: &dyn Surface,
        surface_b: &dyn Surface,
        tolerance: &Tolerance,
    ) -> OperationResult<SurfaceIntersectionCurve> {
        if let Some(curve) = self.on_both(surface_a, surface_b) {
            return Ok(SurfaceIntersectionCurve {
                curve,
                on_surface_a: create_parametric_curve(&self.params_a),
                on_surface_b: create_parametric_curve(&self.params_b),
                crossings: Vec::new(),
            });
        }
        self.into_curve(tolerance)
    }

    /// The curve of [`Self::into_curve_on`], or `None`.
    fn on_both(&self, surface_a: &dyn Surface, surface_b: &dyn Surface) -> Option<Box<dyn Curve>> {
        use crate::primitives::curve::NurbsCurve;
        let a = AnalyticSurface::from_surface(surface_a).ok()?;
        let b = AnalyticSurface::from_surface(surface_b).ok()?;
        if self.points.len() < 4 {
            return None;
        }
        let mut lo = Vector3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut hi = -lo;
        for p in &self.points {
            lo = lo.min(p);
            hi = hi.max(p);
        }
        let size = (hi - lo).magnitude();
        let reach = lo.magnitude().max(hi.magnitude());
        if !(size.is_finite() && size > 0.0) {
            return None;
        }
        let allowed = ON_BOTH_REL * size;
        // Settled well inside the allowance, and not below what the
        // coordinates can hold.
        let eps = (1e-3 * allowed).max(4.0 * f64::EPSILON * reach);
        if eps >= allowed {
            return None;
        }
        let closed = self.points.len() > 1
            && self
                .points
                .first()
                .zip(self.points.last())
                .is_some_and(|(f, l)| f == l);
        // As few samples as hold the curve: the marcher's (thousands, a
        // chord of its tolerance apart) make a curve of as many spans, which
        // the integral's adaptive rule does not get through. Every
        // `stride`-th, and the last; halved below until close enough.
        let stride = (self.points.len() / ON_BOTH_START).max(1);
        let mut picked: Vec<Point3> = self.points.iter().step_by(stride).copied().collect();
        if let (Some(&last), Some(&end)) = (picked.last(), self.points.last()) {
            if last != end {
                picked.push(end);
            }
        }
        let mut points: Vec<Point3> = picked
            .iter()
            .map(|&p| onto_both(&a, &b, p, eps))
            .collect::<Option<_>>()?;
        if closed {
            let first = *points.first()?;
            *points.last_mut()? = first;
        }
        for _ in 0..=ON_BOTH_ROUNDS {
            let curve = NurbsCurve::fit_to_points(&points, ON_BOTH_DEGREE, eps).ok()?;
            // Measured between every pair of samples (four points each),
            // over the curve's own parameter range.
            let (t0, t1) = (curve.range.start, curve.range.end);
            let checks = 4 * points.len();
            let mut worst = 0.0_f64;
            for k in 0..=checks {
                let t = t0 + (t1 - t0) * k as f64 / checks as f64;
                let q = curve.point_at(t).ok()?;
                worst = worst.max(a.distance(q)).max(b.distance(q));
            }
            if worst <= allowed {
                return Some(Box::new(curve));
            }
            // Halve the spacing: a sample moved onto both surfaces between
            // every two.
            let mut finer = Vec::with_capacity(2 * points.len());
            for w in points.windows(2) {
                finer.push(w[0]);
                finer.push(onto_both(&a, &b, (w[0] + w[1]) * 0.5, eps)?);
            }
            finer.push(*points.last()?);
            points = finer;
        }
        None
    }
}

/// Fit a curve to intersection points
pub(super) fn fit_curve_to_points(
    points: &[IntersectionPoint],
    tolerance: &Tolerance,
) -> OperationResult<Box<dyn Curve>> {
    let positions: Vec<Point3> = points.iter().map(|p| p.position).collect();
    fit_curve_to_polyline(&positions, tolerance)
}

/// Fit a curve through a traced 3-D polyline.
///
/// Two samples give a `Line`; more give a cubic NURBS fit.
fn fit_curve_to_polyline(
    positions: &[Point3],
    tolerance: &Tolerance,
) -> OperationResult<Box<dyn Curve>> {
    use crate::primitives::curve::{Line, NurbsCurve};

    if positions.len() == 2 {
        Ok(Box::new(Line::new(positions[0], positions[1])))
    } else {
        let nurbs = NurbsCurve::fit_to_points(positions, 3, tolerance.distance())?;
        Ok(Box::new(nurbs))
    }
}

/// Create parametric curve from parameter values
pub(super) fn create_parametric_curve(params: &[(f64, f64)]) -> ParametricCurve {
    let params = params.to_vec();
    let params_clone = params.clone();
    let n = params.len() as f64 - 1.0;

    ParametricCurve {
        u_of_t: Box::new(move |t| {
            let index = (t * n).clamp(0.0, n);
            let i = index.floor() as usize;
            let frac = index - i as f64;

            if i >= params.len().saturating_sub(1) {
                // Fall back to (0.0, 0.0) when params is empty; otherwise
                // return the final sample. This keeps the parametric curve
                // total on all inputs without panicking.
                params.last().map(|p| p.0).unwrap_or(0.0)
            } else {
                params[i].0 * (1.0 - frac) + params[i + 1].0 * frac
            }
        }),
        v_of_t: Box::new(move |t| {
            let index = (t * n).clamp(0.0, n);
            let i = index.floor() as usize;
            let frac = index - i as f64;

            if i >= params_clone.len().saturating_sub(1) {
                params_clone.last().map(|p| p.1).unwrap_or(0.0)
            } else {
                params_clone[i].1 * (1.0 - frac) + params_clone[i + 1].1 * frac
            }
        }),
        t_range: (0.0, 1.0),
    }
}

/// One traced branch of a surface-surface intersection: its 3-D samples and
/// each sample's `(u, v)` on surface A and on surface B, index for index.
///
/// Branches are chained HERE, on the traced samples, before any curve is
/// fitted: joining two fitted curves would mean resampling them, which loses
/// the marcher's own step control.
pub(super) struct TracedBranch {
    pub(super) points: Vec<Point3>,
    pub(super) params_a: Vec<(f64, f64)>,
    pub(super) params_b: Vec<(f64, f64)>,
}

impl TracedBranch {
    /// A branch from parallel sample lists. The three lists describe the same
    /// samples, so lists of different lengths are a marcher defect and are
    /// refused rather than silently truncated.
    pub(super) fn new(
        points: Vec<Point3>,
        params_a: Vec<(f64, f64)>,
        params_b: Vec<(f64, f64)>,
    ) -> OperationResult<Self> {
        if points.len() != params_a.len() || points.len() != params_b.len() {
            return Err(OperationError::NumericalError(format!(
                "traced intersection branch has {} points but {} and {} parameter pairs",
                points.len(),
                params_a.len(),
                params_b.len()
            )));
        }
        Ok(Self {
            points,
            params_a,
            params_b,
        })
    }

    fn head(&self) -> Option<Point3> {
        self.points.first().copied()
    }

    fn tail(&self) -> Option<Point3> {
        self.points.last().copied()
    }

    fn reverse(&mut self) {
        self.points.reverse();
        self.params_a.reverse();
        self.params_b.reverse();
    }

    /// Closed: more than two samples and the ends coincide.
    fn is_closed(&self, distance: f64) -> bool {
        match (self.head(), self.tail()) {
            (Some(h), Some(t)) => self.points.len() > 2 && (h - t).magnitude() < distance,
            _ => false,
        }
    }

    /// Append `next`, whose first sample coincides with this branch's last;
    /// the shared sample is kept once.
    fn append(&mut self, next: TracedBranch) {
        self.points.extend(next.points.into_iter().skip(1));
        self.params_a.extend(next.params_a.into_iter().skip(1));
        self.params_b.extend(next.params_b.into_iter().skip(1));
    }

    /// Fit the branch: a `Line` for two samples, a cubic NURBS through more.
    pub(super) fn into_curve(
        self,
        tolerance: &Tolerance,
    ) -> OperationResult<SurfaceIntersectionCurve> {
        let curve = fit_curve_to_polyline(&self.points, tolerance)?;
        Ok(SurfaceIntersectionCurve {
            curve,
            on_surface_a: create_parametric_curve(&self.params_a),
            on_surface_b: create_parametric_curve(&self.params_b),
            crossings: Vec::new(),
        })
    }
}

/// Chain traced branches that meet end to end into single branches.
///
/// A branch is attached at either end of the growing chain, in whichever
/// direction makes it meet: end to start as traced, or reversed when two
/// branches meet end to END or start to START (the two halves of one loop
/// traced outward from a seed meet that way). A chain stops growing once it
/// closes on itself. A branch that meets nothing is returned exactly as traced
/// -- no geometry is ever synthesised. Branches with fewer than two samples
/// carry no curve and are dropped.
pub(super) fn chain_traced_branches(
    branches: Vec<TracedBranch>,
    tolerance: &Tolerance,
) -> Vec<TracedBranch> {
    let distance = tolerance.distance();
    let near = |a: Point3, b: Point3| (a - b).magnitude() < distance;
    let mut pool: Vec<Option<TracedBranch>> = branches
        .into_iter()
        .filter(|b| b.points.len() >= 2)
        .map(Some)
        .collect();
    let mut out = Vec::new();
    for i in 0..pool.len() {
        let Some(mut chain) = pool[i].take() else {
            continue;
        };
        while !chain.is_closed(distance) {
            let (Some(head), Some(tail)) = (chain.head(), chain.tail()) else {
                break;
            };
            let mut grown = false;
            for slot in pool.iter_mut() {
                let Some((start, end)) = slot.as_ref().and_then(|b| b.head().zip(b.tail())) else {
                    continue;
                };
                if near(tail, start) || near(tail, end) {
                    if let Some(mut next) = slot.take() {
                        if !near(tail, start) {
                            next.reverse();
                        }
                        chain.append(next);
                        grown = true;
                        break;
                    }
                } else if near(head, end) || near(head, start) {
                    if let Some(mut prev) = slot.take() {
                        if !near(head, end) {
                            prev.reverse();
                        }
                        prev.append(chain);
                        chain = prev;
                        grown = true;
                        break;
                    }
                }
            }
            if !grown {
                break;
            }
        }
        out.push(chain);
    }
    out
}

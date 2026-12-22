use super::*;

/// Robust membership for a **spherical** face trimmed only by coplanar circles
/// (a sphere cut by box-face planes — the curved-Boolean poke-through case).
///
/// Returns `Some(inside)` when the test applies, or `None` when the surface is
/// not a sphere, any trim loop is not a single coplanar circle, or a loop's
/// kept side is not decisive — in which case the caller falls back to the
/// legacy `(u, v)` polygon test.
///
/// Why this is needed: a cut circle on a sphere sits at constant surface
/// parameter, so its `(u, v)` footprint is a zero-area line and the winding /
/// shoelace tests degenerate (a cap renders as the whole sphere; a multi-hole
/// central region can't be expressed at all). We test each circle's PLANE
/// half-space instead: each cutting plane splits the sphere into two caps, and
/// the face keeps a definite one of them per loop. Which one is derived from
/// the loop's traversal — see below.
///
/// This is exact for planar circular trims and handles caps (one outer loop)
/// and central regions (N inner-loop holes) uniformly, by ONE rule rather than
/// a rule per loop kind.
///
/// ## Which side each loop keeps is DERIVED, not assumed
///
/// The "outer keeps far / inner keeps near" phrasing above describes what the
/// poke-through case happens to look like; it is not the rule. The rule is the
/// loop's own traversal. At a point `q` on a trim loop, with `N_s` the SURFACE
/// normal and `T` the walk-directed tangent, `D = N_s x T` points into the
/// face's own patch — the material-left convention every boolean-minted walk is
/// put into by `orient_minted_walk_material_left`. The kept half-space is
/// therefore the one `D` points into: `sign((p - c).n) == sign(D.n)`.
///
/// For a trim circle of radius `rho` on a sphere of radius `r` this evaluates
/// to `D.n = tau * rho / r`, where `tau = +-1` is the walk's rotational sense
/// about the circle's axis. Note what is absent: `h`, the plane's offset from
/// the sphere centre. The measure is **independent of how the plane sits
/// relative to the centre**, which is exactly the degeneracy that broke the
/// previous rule.
///
/// ★ What this replaced, and why. The reference used to be the SPHERE CENTRE:
/// an outer loop kept the cap on the opposite side of the plane from the
/// centre. For a GREAT circle the centre lies exactly ON the trim plane, so its
/// sidedness is `Equal`, no side is "opposite" to it, and an outer loop
/// rejected EVERY point in space — the whole hemisphere face vanished from
/// `nearest_on_solid`, `raycast_all` parity and the agent-facing
/// `signed_distance`. That behaviour was DOCUMENTED in the code as intended,
/// which is why it survived review: for an ordinary small cap the centre
/// reference gives the right answer, and a documented behaviour reads as a
/// decided one. It was still wrong for a face that genuinely IS a hemisphere.
/// The centre rule also silently encoded "the kept cap is the smaller one",
/// which is not true in general; the traversal rule encodes nothing.
///
/// ⚠ This makes the predicate depend on loop orientation, which it previously
/// did not. That dependency is the point — orientation is the B-Rep's own
/// record of which side is material — but it means a producer that mints a
/// spherical circular trim with an arbitrary walk sense would now get a
/// confidently flipped face rather than a lucky-right one. `None` is returned
/// (falling back to the legacy `(u, v)` path) when the measure is not
/// decisive; it is NOT returned for a walk that is decisively wrong, because
/// nothing here can tell that from a decisively right one.
pub(crate) fn spherical_circular_membership(
    model: &BRepModel,
    face: &crate::primitives::face::Face,
    surface: &dyn Surface,
    point: &Point3,
    tolerance: &Tolerance,
) -> Option<bool> {
    use crate::primitives::curve::Circle;
    use crate::primitives::surface::Sphere;

    let sphere = surface.as_any().downcast_ref::<Sphere>()?;
    let center = sphere.center;
    let tol = tolerance.distance();

    // Pull a single coplanar circle (centre C, axis n) out of a loop's edges,
    // or `None` if the loop is not such a circle.
    let loop_circle = |lid: crate::primitives::r#loop::LoopId| -> Option<(Point3, Vector3)> {
        let lp = model.loops.get(lid)?;
        if lp.edges.is_empty() {
            return None;
        }
        let mut plane: Option<(Point3, Vector3)> = None;
        for &eid in &lp.edges {
            let edge = model.edges.get(eid)?;
            let curve = model.curves.get(edge.curve_id)?;
            let circle = curve.as_any().downcast_ref::<Circle>()?;
            let c = circle.center();
            let n = circle.normal().normalize().ok()?;
            match plane {
                None => plane = Some((c, n)),
                Some((pc, pn)) => {
                    if (c - pc).dot(&pn).abs() > tol * 10.0 || pn.cross(&n).magnitude() > 1e-4 {
                        return None;
                    }
                }
            }
        }
        plane
    };

    // Which half-space of a trim loop's plane the face occupies, as the sign of
    // `D.n = (N_s x T).n` accumulated along the loop's own walk (see the
    // "DERIVED, not assumed" section of this function's doc). Returns the sign
    // NORMALISED by the sampled walk length, so the magnitude is the scale-free
    // `rho / r` in [0, 1] and the decisiveness threshold is an angle rather
    // than a length.
    //
    // `N_s` is read at an on-curve sample and is analytic for a sphere
    // (`(q - centre) / r`) — no `closest_point` inversion is needed or wanted
    // here, since this runs per query point. `T` is the CHORD direction, which
    // costs a `cos(delta/2)` factor in the magnitude and nothing at all in the
    // sign; the sign is the entire answer.
    //
    // The walk sense is vertex-level (`true` = start_vertex first), so the
    // samples are anchored on the tail vertex when the subcurve's two ends are
    // geometrically distinct, and fall back to the sense flag on the parameter
    // direction for a closed edge (a full circle, where both ends coincide).
    // This is the same convention `orient_minted_walk_material_left` and
    // `face_outer_polyline_2d` use — the three must agree or the material-left
    // guarantee the minting seam establishes does not reach this predicate.
    const KEPT_SIGN_SAMPLES_PER_EDGE: usize = 8;
    let loop_kept_sign = |lid: crate::primitives::r#loop::LoopId, n: Vector3| -> Option<f64> {
        let lp = model.loops.get(lid)?;
        let mut score = 0.0_f64;
        let mut length = 0.0_f64;
        for (i, &eid) in lp.edges.iter().enumerate() {
            let fwd = lp.orientations.get(i).copied().unwrap_or(true);
            let edge = model.edges.get(eid)?;
            let curve = model.curves.get(edge.curve_id)?;
            let sub = curve
                .subcurve(edge.param_range.start, edge.param_range.end)
                .ok()?;
            let mut pts: Vec<Point3> = Vec::with_capacity(KEPT_SIGN_SAMPLES_PER_EDGE + 1);
            for k in 0..=KEPT_SIGN_SAMPLES_PER_EDGE {
                pts.push(
                    sub.point_at_share(k as f64 / KEPT_SIGN_SAMPLES_PER_EDGE as f64)
                        .ok()?,
                );
            }
            let tail_vid = if fwd {
                edge.start_vertex
            } else {
                edge.end_vertex
            };
            let anchored = model.vertices.get(tail_vid).and_then(|tv| {
                let tp = Point3::new(tv.position[0], tv.position[1], tv.position[2]);
                let d_first = (pts[0] - tp).magnitude();
                let d_last = (pts[pts.len() - 1] - tp).magnitude();
                ((d_first - d_last).abs() > tol).then_some(d_last < d_first)
            });
            if anchored.unwrap_or(!fwd) {
                pts.reverse();
            }
            for w in pts.windows(2) {
                let t_vec = w[1] - w[0];
                let len = t_vec.magnitude();
                if len <= tol {
                    continue;
                }
                let Ok(t_hat) = t_vec.normalize() else {
                    continue;
                };
                let Ok(ns) = (w[0] - center).normalize() else {
                    continue;
                };
                score += ns.cross(&t_hat).dot(&n) * len;
                length += len;
            }
        }
        if length <= tol {
            return None;
        }
        let normalised = score / length;
        // Indecisive: a trim circle whose angular radius is below the angular
        // tolerance is not a resolvable boundary (`rho / r` IS the sine of
        // that angle). Decline rather than commit to a sign that is noise.
        (normalised.abs() > tolerance.angle()).then_some(normalised)
    };

    // The point must lie on the kept side of the circle's plane (on-plane
    // counts as inside / boundary).
    //
    // DECOMPOSED per the EXACT PREDICATES boundary contract (Slice 4): the
    // on-plane band is a Regime-T gate (applied first, unchanged); OUTSIDE
    // it, which side of the trim circle's stored plane the query point
    // occupies is a Regime-E SIGN question, decided exactly
    // (`math::point_plane_sidedness`, expansion-exact in the stored
    // (centre, axis) carrier — the circle's own plane is authoritative, spec
    // §3.2). Only the QUERY point's side needs that exactness: `kept` is a
    // property of the face, computed once per loop from geometry that is not
    // near-cancelling (see `loop_kept_sign`), so it carries no tolerance band.
    let on_kept_side = |c: Point3, n: Vector3, kept: f64| -> bool {
        let p = (*point - c).dot(&n);
        if p.abs() <= tol {
            return true; // Regime-T band: on the cutting plane → boundary
        }
        match crate::math::point_plane_sidedness(&n, &c, point) {
            std::cmp::Ordering::Greater => kept > 0.0,
            std::cmp::Ordering::Less => kept < 0.0,
            // Unreachable in practice: the Regime-T band above already
            // returned for everything the exact predicate can call `Equal`.
            std::cmp::Ordering::Equal => true,
        }
    };

    // Outer loop, then inner loops (holes) — ONE rule for both, because
    // `D = N_s x T` points into the face's patch from either loop kind. A
    // non-circular or empty outer loop is allowed only when the surface is
    // otherwise circle-trimmed (the central region has an empty outer loop) —
    // but if the outer loop has edges that are NOT a circle, bail to the
    // legacy path.
    let mut lids: Vec<crate::primitives::r#loop::LoopId> = Vec::new();
    if let Some(l) = model.loops.get(face.outer_loop) {
        if !l.edges.is_empty() {
            lids.push(face.outer_loop);
        }
    }
    lids.extend(face.inner_loops.iter().copied());

    // The face's recorded interior point (`BRepModel::cap_apex_hint`), put
    // on the sphere: where it lies clear of a loop's plane, the face keeps
    // the side it lies on. That is the face itself, read without its loops'
    // direction, and it decides first. The traversal rule below reads the
    // walk about the SURFACE normal, as the old boolean mints its loops; the
    // general boolean (and the STEP importer) wind them about the FACE's
    // outward normal, so on a reversed face the two disagree. A 20 mm cube
    // less a ball through its top face (long-chains-295b28f3) kept the cap
    // ABOVE the top face as its dent, and 706 of 3000 points round the dent
    // read inside the solid (`tests/boolean_general_honesty.rs`). A face
    // with no recorded point, or one lying in the plane's band, keeps the
    // traversal's reading.
    let interior = model.cap_apex_hint.get(&face.id).and_then(|h| {
        let d = *h.value() - center;
        let len = d.magnitude();
        (len > tol).then(|| center + d * (sphere.radius / len))
    });
    let interior_kept = |c: Point3, n: Vector3| -> Option<f64> {
        let s = (interior? - c).dot(&n);
        (s.abs() > 10.0 * tol).then_some(s.signum())
    };

    for lid in lids {
        let (c, n) = loop_circle(lid)?;
        let kept = match interior_kept(c, n) {
            Some(kept) => kept,
            None => loop_kept_sign(lid, n)?,
        };
        if !on_kept_side(c, n, kept) {
            return Some(false);
        }
    }

    Some(true)
}

/// Robust membership for a CONE lateral band, trimmed by coplanar circles
/// perpendicular to the axis (a cone poking through box caps). A cut circle on
/// a cone is iso-parametric (constant axial distance), so the `(u, v)` polygon
/// test degenerates exactly as on the sphere. Instead we test the AXIAL range:
/// the band is the cone region whose axial distance from the apex lies between
/// its bounding circles. Two boundary circles → a frustum band (between them);
/// one boundary circle → the apex tip band (apex .. circle). An untrimmed cone
/// lateral has its single base-rim circle, giving the whole `[0, base]` range.
///
/// Returns `None` when the surface is not a cone or any boundary loop is not a
/// single coplanar circle, so the caller falls back to the legacy test.
fn conical_band_membership(
    model: &BRepModel,
    face: &crate::primitives::face::Face,
    surface: &dyn Surface,
    point: &Point3,
    tolerance: &Tolerance,
) -> Option<bool> {
    use crate::primitives::curve::Circle;
    use crate::primitives::surface::Cone;

    let cone = surface.as_any().downcast_ref::<Cone>()?;
    let apex = cone.apex;
    let axis = cone.axis;
    let tol = tolerance.distance();

    let loop_circle_v = |lid: crate::primitives::r#loop::LoopId| -> Option<f64> {
        let lp = model.loops.get(lid)?;
        if lp.edges.is_empty() {
            return None;
        }
        let mut center: Option<Point3> = None;
        for &eid in &lp.edges {
            let edge = model.edges.get(eid)?;
            let curve = model.curves.get(edge.curve_id)?;
            let circle = curve.as_any().downcast_ref::<Circle>()?;
            match center {
                None => center = Some(circle.center()),
                Some(c) => {
                    if (circle.center() - c).magnitude() > tol * 10.0 {
                        return None;
                    }
                }
            }
        }
        center.map(|c| (c - apex).dot(&axis))
    };

    let mut vs: Vec<f64> = Vec::new();
    if let Some(l) = model.loops.get(face.outer_loop) {
        if !l.edges.is_empty() {
            vs.push(loop_circle_v(face.outer_loop)?);
        }
    }
    for &il in &face.inner_loops {
        vs.push(loop_circle_v(il)?);
    }
    if vs.is_empty() {
        return Some(true);
    }

    let v_p = (*point - apex).dot(&axis);
    let (v_lo, v_hi) = if vs.len() >= 2 {
        (
            vs.iter().cloned().fold(f64::INFINITY, f64::min),
            vs.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
        )
    } else {
        // Single circle ⇒ the apex tip band (apex at v=0 up to the circle).
        (0.0_f64.min(vs[0]), 0.0_f64.max(vs[0]))
    };
    Some(v_p >= v_lo - tol && v_p <= v_hi + tol)
}

/// Samples per boundary edge for the parameter-space membership polygon.
const MEMBERSHIP_SAMPLES_PER_EDGE: usize = 32;

/// Point-in-face for a curved face, read in its surface's parameter space
/// with the boundary SAMPLED along every edge of every loop.
///
/// The corner-vertex polygon this replaces read a curved edge as its chord
/// (a cone strip's curved edge to its NURBS neighbour sat 1.5e-3 off it, so
/// every cut trimmed on the cone stopped that far short), gave no polygon at
/// all for a loop of fewer than three corners (an ellipse closing on a seam:
/// every point on the surface read "inside"), and never tested inner loops.
///
/// * Each loop is chained by GEOMETRY: an open edge's samples are reversed
///   when their last point, not their first, meets the chain's end, and the
///   first edge runs whichever way meets the second (the stored loop
///   orientations are not trusted for open edges; some producers fill them
///   inconsistently). A closed edge (a rim circle) has no direction in its
///   end points and takes the stored orientation.
/// * Across a periodic seam `u` (and `v`) are unwrapped sample to sample, so
///   a loop through the seam stays one polygon.
/// * A loop that winds once round a periodic direction (a cylinder's rim
///   circle) bounds a band, not a disc: it is closed far off along the
///   other parameter, on the same side for every such loop, so the even-odd
///   count over all loops is the band between them.
///
/// `None` when the boundary cannot be sampled; the caller falls back.
fn sampled_parameter_membership(
    model: &BRepModel,
    face: &crate::primitives::face::Face,
    surface: &dyn Surface,
    (u, v): (f64, f64),
    tolerance: &Tolerance,
) -> Option<bool> {
    // A seam -- an edge the face's loops walk once down each side -- bounds
    // nothing: the face lies on both sides of it. A face bounded by seams
    // alone is its whole closed surface (a full torus's loop of four seam
    // walks read as a (u, v) rectangle, and points near its sides fell out
    // by rounding, 2026-12-10).
    {
        let mut uses: HashMap<EdgeId, usize> = HashMap::new();
        for loop_id in face.all_loops() {
            if let Some(lp) = model.loops.get(loop_id) {
                for &e in &lp.edges {
                    *uses.entry(e).or_insert(0) += 1;
                }
            }
        }
        if !uses.is_empty() && uses.values().all(|&n| n == 2) {
            return Some(true);
        }
    }
    let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();
    let period_u = (surface.is_periodic_u() && (u_max - u_min).is_finite())
        .then_some(u_max - u_min)
        .filter(|p| *p > 0.0);
    let period_v = (surface.is_periodic_v() && (v_max - v_min).is_finite())
        .then_some(v_max - v_min)
        .filter(|p| *p > 0.0);
    let boundary = cached_parameter_boundary(model, face, surface, period_u, period_v, tolerance)?;
    let (polygons, area) = (&boundary.0, boundary.1);
    // A boundary of no area (a full periodic face whose only loop is its
    // seam): no trim in that direction; the caller's bounds check stands.
    if area < tolerance.distance() * tolerance.distance() {
        return Some(true);
    }
    // The test point, shifted by whole periods to sit in each polygon's range.
    let shifted = |poly: &[(f64, f64)], x: f64, idx: usize, period: Option<f64>| -> f64 {
        let Some(p) = period else {
            return x;
        };
        let lo = poly
            .iter()
            .map(|q| if idx == 0 { q.0 } else { q.1 })
            .fold(f64::INFINITY, f64::min);
        x - ((x - lo) / p).floor() * p
    };
    let crossings = polygons
        .iter()
        .filter(|poly| {
            let su = shifted(poly, u, 0, period_u);
            let sv = shifted(poly, v, 1, period_v);
            crate::math::point_in_polygon_2d(su, sv, poly)
        })
        .count();
    Some(crossings % 2 == 1)
}

/// A face's parameter-space boundary polygons and their total area.
type ParameterBoundary = std::rc::Rc<(Vec<Vec<(f64, f64)>>, f64)>;

thread_local! {
    /// Each face's sampled parameter boundary, built once per boolean: a
    /// point-in-face query otherwise re-samples and re-projects every edge of
    /// every loop (a NURBS footpoint is itself a grid search), which slowed
    /// the boolean suite by half. Keyed by the model and a fingerprint of
    /// everything the polygons are built from -- surface, loops, edges, their
    /// curves, ranges, vertices and positions -- so a face whose edges a split
    /// changed gets a fresh boundary. Cleared with the GWN cache at every
    /// `boolean_operation` entry and exit.
    static PARAMETER_BOUNDARY_CACHE: std::cell::RefCell<
        HashMap<(usize, u64), Option<ParameterBoundary>>,
    > = std::cell::RefCell::new(HashMap::new());
}

thread_local! {
    /// Each planar face's loop polygons in its plane's frame (outer loop
    /// first; `None` for a loop that cannot be sampled), under the same key
    /// and lifetime as [`PARAMETER_BOUNDARY_CACHE`]: a polygon follows its
    /// curves to within [`planar_loop_sag`], hundreds of points on a round
    /// rim, too many to rebuild for every query.
    static PLANAR_LOOP_CACHE: std::cell::RefCell<
        HashMap<(usize, u64), std::rc::Rc<Vec<Option<Vec<(f64, f64)>>>>>,
    > = std::cell::RefCell::new(HashMap::new());
}

/// Drop `model_key`'s cached face boundaries.
pub(super) fn clear_parameter_boundary_cache(model_key: usize) {
    PARAMETER_BOUNDARY_CACHE.with(|c| c.borrow_mut().retain(|(m, _), _| *m != model_key));
    PLANAR_LOOP_CACHE.with(|c| c.borrow_mut().retain(|(m, _), _| *m != model_key));
}

/// How far a planar face's sampled boundary may stray from its curves: a
/// tenth of the smallest band the exact corner is looked for in
/// (`tolerance * 1e3`, `clip_curve::exact_trim_parameter`), so a trim the
/// polygon brackets always has its true corner within reach.
fn planar_loop_sag(tolerance: &Tolerance) -> f64 {
    tolerance.distance() * 1e2
}

fn face_boundary_fingerprint(model: &BRepModel, face: &crate::primitives::face::Face) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    face.surface_id.hash(&mut h);
    // The orientation decides which side of a lone winding rim is the face.
    face.orientation.is_forward().hash(&mut h);
    for loop_id in face.all_loops() {
        loop_id.hash(&mut h);
        let Some(lp) = model.loops.get(loop_id) else {
            continue;
        };
        lp.orientations.hash(&mut h);
        for &edge_id in &lp.edges {
            edge_id.hash(&mut h);
            if let Some(e) = model.edges.get(edge_id) {
                e.curve_id.hash(&mut h);
                e.param_range.start.to_bits().hash(&mut h);
                e.param_range.end.to_bits().hash(&mut h);
                for vid in [e.start_vertex, e.end_vertex] {
                    vid.hash(&mut h);
                    if let Some(p) = model.vertices.get_position(vid) {
                        for c in p {
                            c.to_bits().hash(&mut h);
                        }
                    }
                }
            }
        }
    }
    h.finish()
}

fn cached_parameter_boundary(
    model: &BRepModel,
    face: &crate::primitives::face::Face,
    surface: &dyn Surface,
    period_u: Option<f64>,
    period_v: Option<f64>,
    tolerance: &Tolerance,
) -> Option<ParameterBoundary> {
    let key = (
        model as *const BRepModel as usize,
        face_boundary_fingerprint(model, face),
    );
    if let Some(hit) = PARAMETER_BOUNDARY_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let built = build_parameter_boundary(model, face, surface, period_u, period_v, tolerance).map(
        |polygons| {
            let area: f64 = polygons
                .iter()
                .map(|poly| {
                    let n = poly.len();
                    (0..n)
                        .map(|i| {
                            let (x1, y1) = poly[i];
                            let (x2, y2) = poly[(i + 1) % n];
                            x1 * y2 - x2 * y1
                        })
                        .sum::<f64>()
                        .abs()
                        * 0.5
                })
                .sum();
            std::rc::Rc::new((polygons, area))
        },
    );
    PARAMETER_BOUNDARY_CACHE.with(|c| c.borrow_mut().insert(key, built.clone()));
    built
}

/// The sampled boundary polygons of `face` in `surface`'s parameter space
/// (see [`sampled_parameter_membership`]).
fn build_parameter_boundary(
    model: &BRepModel,
    face: &crate::primitives::face::Face,
    surface: &dyn Surface,
    period_u: Option<f64>,
    period_v: Option<f64>,
    tolerance: &Tolerance,
) -> Option<Vec<Vec<(f64, f64)>>> {
    let unwrap = |x: f64, prev: f64, period: Option<f64>| -> f64 {
        match period {
            Some(p) => x - ((x - prev) / p).round() * p,
            None => x,
        }
    };

    let mut polygons: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut open_loops: Vec<(Vec<(f64, f64)>, bool, bool)> = Vec::new();
    for loop_id in face.all_loops() {
        let lp = model.loops.get(loop_id)?;
        if lp.edges.is_empty() {
            continue;
        }
        // Each edge's 3D samples, start to end of its parameter range.
        let mut pieces: Vec<Vec<Point3>> = Vec::with_capacity(lp.edges.len());
        for &edge_id in &lp.edges {
            let edge = model.edges.get(edge_id)?;
            let curve = model.curves.get(edge.curve_id)?;
            let (a, b) = (edge.param_range.start, edge.param_range.end);
            let mut pts = Vec::with_capacity(MEMBERSHIP_SAMPLES_PER_EDGE + 1);
            for i in 0..=MEMBERSHIP_SAMPLES_PER_EDGE {
                let t = a + (b - a) * i as f64 / MEMBERSHIP_SAMPLES_PER_EDGE as f64;
                pts.push(curve.point_at(t).ok()?);
            }
            pieces.push(pts);
        }
        // Chain by geometry. A CLOSED edge (a rim circle: it starts and ends
        // at one point) carries no direction in its end points, so it takes
        // the loop's stored orientation -- the only record of its direction
        // (on a cylinder wall's loop the top rim runs backwards; read forwards
        // the polygon spanned two periods and the even-odd test lied).
        let closed = |piece: &[Point3]| -> bool {
            match (piece.first(), piece.last()) {
                (Some(a), Some(b)) => (*a - *b).magnitude() <= tolerance.distance() * 10.0,
                _ => false,
            }
        };
        let forward_flag = |i: usize| lp.orientations.get(i).copied().unwrap_or(true);
        // The first OPEN edge runs whichever way makes its end meet the next
        // edge: taken forwards blindly, a cone strip's first generator ran
        // the wrong way and the chain jumped across the face, a chord 0.034
        // rad inside its straight edge (2026-12-10).
        let first_reversed = if closed(&pieces[0]) {
            !forward_flag(0)
        } else if let Some(next) = pieces.get(1) {
            let near = |p: Point3| -> f64 {
                match (next.first(), next.last()) {
                    (Some(a), Some(b)) => (*a - p).magnitude().min((*b - p).magnitude()),
                    _ => f64::INFINITY,
                }
            };
            match (pieces[0].first(), pieces[0].last()) {
                (Some(&s), Some(&e)) => near(s) < near(e),
                _ => false,
            }
        } else {
            false
        };
        let mut chain: Vec<Point3> = if first_reversed {
            pieces[0].iter().rev().copied().collect()
        } else {
            pieces[0].clone()
        };
        for (i, piece) in pieces.iter().enumerate().skip(1) {
            let end = *chain.last()?;
            let (first, last) = (*piece.first()?, *piece.last()?);
            let reverse = if closed(piece) {
                !forward_flag(i)
            } else {
                (last - end).magnitude() < (first - end).magnitude()
            };
            if reverse {
                chain.extend(piece.iter().rev().skip(1).copied());
            } else {
                chain.extend(piece.iter().skip(1).copied());
            }
        }
        // A single forward edge may run end-to-start against the loop: the
        // chain is closed either way, and even-odd does not read direction.
        let mut uv: Vec<(f64, f64)> = Vec::with_capacity(chain.len());
        for p in &chain {
            let (mut pu, mut pv) = surface.closest_point(p, *tolerance).ok()?;
            if let Some(&(lu, lv)) = uv.last() {
                pu = unwrap(pu, lu, period_u);
                pv = unwrap(pv, lv, period_v);
            }
            uv.push((pu, pv));
        }
        if uv.len() < 2 {
            continue;
        }
        // Does the loop wind round a periodic direction?
        let (&(u0, v0), &(u1, v1)) = (uv.first()?, uv.last()?);
        let winds_u = period_u.is_some_and(|p| ((u1 - u0).abs() - p).abs() < 0.25 * p);
        let winds_v = period_v.is_some_and(|p| ((v1 - v0).abs() - p).abs() < 0.25 * p);
        open_loops.push((uv, winds_u, winds_v));
    }
    // Winding loops are closed far off along the other parameter, ALL on one
    // common far line, so the even-odd count between them is exact. "Far" is
    // measured from the loops themselves (a surface's bounds may be infinite:
    // an imported cylinder has no height limits).
    let (mut lo_u, mut hi_u, mut lo_v, mut hi_v) = (
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
    );
    for (uv, _, _) in &open_loops {
        for &(pu, pv) in uv {
            lo_u = lo_u.min(pu);
            hi_u = hi_u.max(pu);
            lo_v = lo_v.min(pv);
            hi_v = hi_v.max(pv);
        }
    }
    // WHICH side the far line lies on matters only for an odd number of
    // winding loops: a band between two rims is the same band either way,
    // but ONE rim bounds two faces -- the cap on one side and its complement
    // on the other (a sphere cap's rim, a cone's rim round its apex). The
    // loop records which: the face's material lies to the LEFT of its walk
    // under the FACE normal (the surface normal, flipped for a Backward face
    // -- the convention the tessellator meshes by and STEP writes). The far
    // line goes on the material side of the outermost winding loop; with an
    // odd count the region beyond that loop is then the face's.
    let far_side = |winding_u: bool| -> f64 {
        let loops: Vec<&Vec<(f64, f64)>> = open_loops
            .iter()
            .filter(|(_, wu, wv)| if winding_u { *wu } else { *wv && !*wu })
            .map(|(uv, _, _)| uv)
            .collect();
        if loops.len() % 2 == 0 {
            return 1.0;
        }
        // The other coordinate's mean places a loop across the band.
        let across = |uv: &Vec<(f64, f64)>| -> f64 {
            let s: f64 = uv.iter().map(|q| if winding_u { q.1 } else { q.0 }).sum();
            s / uv.len().max(1) as f64
        };
        let Some(outer) = loops.iter().max_by(|a, b| {
            across(a)
                .partial_cmp(&across(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        }) else {
            return 1.0;
        };
        winding_material_side(outer, winding_u, face, surface).unwrap_or(1.0)
    };
    let side_v = far_side(true);
    let side_u = far_side(false);
    let far_v = if side_v > 0.0 {
        hi_v + (hi_v - lo_v).abs().max(1.0) * 1e3
    } else {
        lo_v - (hi_v - lo_v).abs().max(1.0) * 1e3
    };
    let far_u = if side_u > 0.0 {
        hi_u + (hi_u - lo_u).abs().max(1.0) * 1e3
    } else {
        lo_u - (hi_u - lo_u).abs().max(1.0) * 1e3
    };
    for (mut uv, winds_u, winds_v) in open_loops {
        let (Some(&(u0, v0)), Some(&(u1, v1))) = (uv.first(), uv.last()) else {
            continue;
        };
        if winds_u {
            uv.push((u1, far_v));
            uv.push((u0, far_v));
        } else if winds_v {
            uv.push((far_u, v1));
            uv.push((far_u, v0));
        }
        if uv.len() >= 3 {
            polygons.push(uv);
        }
    }
    if polygons.is_empty() {
        return None;
    }
    Some(polygons)
}

/// The side, across the period it winds round, on which a winding loop's
/// face lies: `+1.0` toward increasing `v` (for a loop winding in `u`; `u` for
/// one winding in `v`), `-1.0` toward decreasing. The face's material is to
/// the LEFT of the loop's walk under the face normal; in a parameter chart
/// that is right-handed under that normal the left of a `+u` walk is `+v` and
/// the left of a `+v` walk is `-u`. `None` when the surface cannot be
/// evaluated on the loop.
fn winding_material_side(
    uv: &[(f64, f64)],
    winding_u: bool,
    face: &crate::primitives::face::Face,
    surface: &dyn Surface,
) -> Option<f64> {
    let (&(u0, v0), &(u1, v1)) = (uv.first()?, uv.last()?);
    let walk = if winding_u { u1 - u0 } else { v1 - v0 }.signum();
    if walk == 0.0 {
        return None;
    }
    // The chart's handedness under the surface normal, read on the loop
    // (folded back into the surface's own parameter bounds).
    let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();
    let fold = |x: f64, lo: f64, hi: f64, periodic: bool| -> f64 {
        let p = hi - lo;
        if periodic && p.is_finite() && p > 0.0 {
            x - ((x - lo) / p).floor() * p
        } else {
            x
        }
    };
    let &(su, sv) = uv.get(uv.len() / 2)?;
    let eval = surface
        .evaluate_full(
            fold(su, u_min, u_max, surface.is_periodic_u()),
            fold(sv, v_min, v_max, surface.is_periodic_v()),
        )
        .ok()?;
    let chart = eval.du.cross(&eval.dv).dot(&eval.normal);
    if chart == 0.0 || !chart.is_finite() {
        return None;
    }
    let orient = if face.orientation.is_forward() {
        1.0
    } else {
        -1.0
    };
    let left = if winding_u { 1.0 } else { -1.0 };
    Some(walk * chart.signum() * orient * left)
}

/// Check if a 3D point lies inside a face's boundary.
///
/// Projects the point to UV parameter space, then uses a 2D ray-casting
/// winding test against the face's edge loops projected into the same UV space.
/// Falls back to parameter-bounds check if edges can't be projected.
pub(super) fn is_point_in_face(
    model: &BRepModel,
    face_id: FaceId,
    point: &Point3,
    tolerance: &Tolerance,
) -> OperationResult<bool> {
    let face = model
        .faces
        .get(face_id)
        .ok_or_else(|| OperationError::InvalidInput {
            parameter: "face_id".to_string(),
            expected: "valid face ID".to_string(),
            received: format!("{:?}", face_id),
        })?;

    let surface =
        model
            .surfaces
            .get(face.surface_id)
            .ok_or_else(|| OperationError::InvalidInput {
                parameter: "surface_id".to_string(),
                expected: "valid surface ID".to_string(),
                received: format!("{:?}", face.surface_id),
            })?;

    // For surfaces dispatched as `AnalyticalSurfaceKind::Planar` (including
    // RuledSurface side walls from polyline extrusions that are
    // geometrically flat rectangles), do the entire point-in-face test
    // in 3D plane-projected 2D coordinates, bypassing the unreliable
    // `closest_point` UV map.
    //
    // Rationale: `RuledSurface::closest_point` uses 31×11 coarse grid
    // sampling that (a) returns UV coordinates with 0.03–0.1 unit
    // residual error and (b) CLAMPS to UV bounds for points outside the
    // surface's parameter rectangle. The clamp is the load-bearing bug:
    // a ray-plane hit at (4.260, 4.260, 2.260) lies ON the pentagon
    // wall V1-V2's plane (signed_dist ≈ 0) but is BEYOND vertex V1 in
    // the wall direction (u ≈ -0.85). closest_point clamps to UV
    // (0.0, 0.8) — a point on the polygon's LEFT edge — and the
    // subsequent UV polygon test counts a crossing of the polygon's
    // RIGHT edge (u_cross=1.0, test_u=0.0 < 1.0), yielding "inside"
    // even though the hit is outside the wall. This double-counts ray
    // crossings during interior-point classification, flipping the
    // pentagon fragment from Inside to Outside in Difference selection.
    //
    // Plane-projected 2D bypasses both the residual error and the
    // clamp: the test point is verified on the plane via signed
    // distance, then projected into an orthonormal in-plane basis
    // together with the boundary cycle vertices (which are exact 3D
    // points on the plane). The 2D point-in-polygon test runs against
    // the polygon's true plane footprint with no UV remapping.
    if matches!(
        analytical_surface_kind(surface, tolerance),
        AnalyticalSurfaceKind::Planar,
    ) {
        let eval = surface.evaluate_full(0.0, 0.0)?;
        let signed_dist = (*point - eval.position).dot(&eval.normal);
        if signed_dist.abs() > tolerance.distance() * 10.0 {
            return Ok(false);
        }
        // Build an orthonormal plane basis (e1, e2) perpendicular to
        // the surface normal. Pick the world axis least aligned with
        // the normal as the seed, project out the normal component,
        // and renormalize; e2 = n × e1.
        let n = eval.normal;
        let helper = if n.x.abs() <= n.y.abs() && n.x.abs() <= n.z.abs() {
            Vector3::new(1.0, 0.0, 0.0)
        } else if n.y.abs() <= n.z.abs() {
            Vector3::new(0.0, 1.0, 0.0)
        } else {
            Vector3::new(0.0, 0.0, 1.0)
        };
        let e1 = match (helper - n * helper.dot(&n)).normalize() {
            Ok(v) => v,
            Err(_) => return Ok(false),
        };
        let e2 = n.cross(&e1);

        let project = |p: &Point3| -> (f64, f64) {
            let d = *p - eval.position;
            (d.dot(&e1), d.dot(&e2))
        };

        let outer_loop = match model.loops.get(face.outer_loop) {
            Some(l) => l,
            None => return Ok(true),
        };
        if outer_loop.edges.is_empty() {
            return Ok(true);
        }
        // EVERY loop bounds the face: a point in a hole is off it. Each loop
        // is its own closed polygon and the verdict is the even-odd count
        // over them. (The outer loop alone called a point in a planar face's
        // hole "on the face": a ray through the hole counted a hit there,
        // and the blister top face's section line read as on the face right
        // across its pocket, 2026-12-10.)
        let (test_x, test_y) = project(point);
        let key = (
            model as *const BRepModel as usize,
            face_boundary_fingerprint(model, face),
        );
        let polygons = match PLANAR_LOOP_CACHE.with(|c| c.borrow().get(&key).cloned()) {
            Some(hit) => hit,
            None => {
                let built: std::rc::Rc<Vec<Option<Vec<(f64, f64)>>>> = std::rc::Rc::new(
                    std::iter::once(face.outer_loop)
                        .chain(face.inner_loops.iter().copied())
                        .map(|loop_id| {
                            model
                                .loops
                                .get(loop_id)
                                .and_then(|lp| sampled_planar_loop(model, lp, &project, tolerance))
                        })
                        .collect(),
                );
                PLANAR_LOOP_CACHE.with(|c| c.borrow_mut().insert(key, built.clone()));
                built
            }
        };
        let mut inside = false;
        for (k, polygon) in polygons.iter().enumerate() {
            let Some(polygon) = polygon else {
                if k == 0 {
                    // Boundary genuinely unrecoverable -- "not in face" so the
                    // caller doesn't get a spurious OnBoundary.
                    return Ok(false);
                }
                continue;
            };
            // EXACT (Slice 2 of the exact-predicates campaign): crossing
            // parity via the shared exact ray cast -- this counter is the
            // inside/outside verdict for ray-cast classification, where a
            // single miscounted graze flips a fragment's selection (the #81
            // petal-drop class).
            if crate::math::point_in_polygon_2d(test_x, test_y, polygon) {
                inside = !inside;
            }
        }
        return Ok(inside);
    }
    is_point_in_curved_face(model, face, surface, point, tolerance)
}

/// One loop of a planar face as a closed polygon in the plane's 2D frame,
/// each edge's CURVE sampled in loop order; `None` when an entity is missing
/// or fewer than three points result.
fn sampled_planar_loop(
    model: &BRepModel,
    lp: &crate::primitives::r#loop::Loop,
    project: &dyn Fn(&Point3) -> (f64, f64),
    tolerance: &Tolerance,
) -> Option<Vec<(f64, f64)>> {
    {
        // Build the polygon footprint by densely sampling each boundary edge's
        // CURVE in loop-traversal order (respecting each edge's orientation),
        // NOT just its corner vertices. Sampling is load-bearing for CURVED
        // boundaries:
        //   * A cap bounded by a single closed seam edge (a circle with
        //     start_vertex == end_vertex) has <3 corner vertices; using corners
        //     reported every coplanar point "inside", so disjoint-cylinder
        //     Union fired a spurious OnBoundary and dropped the cap.
        //   * A cap whose circle has been PRESPLIT into arcs (the coincident-
        //     cap case: a fat cylinder's cap clipped by the box side planes)
        //     has ≥3 corner vertices, so the corner-only polygon is the
        //     INSCRIBED chord polygon — and a cut-chord midpoint lying on a
        //     square edge falls exactly on an inscribed-polygon edge, making
        //     the even-odd crossing test flicker. The clip-to-face pass then
        //     wrongly drops 3 of the 4 legitimate petal chords and the cap
        //     never splits into petals (#81 coincident-cap Union deficit).
        // Sampling the arc captures its outward bulge so such midpoints test
        // strictly inside. Straight edges sample to collinear points, so
        // polygonal faces are unchanged.
        let mut polygon: Vec<(f64, f64)> = Vec::new();
        const SAMPLES_PER_EDGE: u32 = 24;
        // Each edge is walked away from the vertex the previous one ended at,
        // so consecutive samples form one connected closed path whatever the
        // stored orientation flags say (some builders write them
        // inconsistently); the first edge is walked toward the vertex it
        // shares with the second. A flag decides only where geometry cannot.
        let same = |a: VertexId, b: VertexId| -> bool {
            a == b
                || match (model.vertices.get(a), model.vertices.get(b)) {
                    (Some(va), Some(vb)) => {
                        (va.point() - vb.point()).magnitude() <= tolerance.distance()
                    }
                    _ => false,
                }
        };
        let ends: Vec<(VertexId, VertexId)> = lp
            .edges
            .iter()
            .map(|&e| {
                model
                    .edges
                    .get(e)
                    .map(|ed| (ed.start_vertex, ed.end_vertex))
            })
            .collect::<Option<_>>()?;
        let mut cursor: Option<VertexId> = None;
        for (idx, &edge_id) in lp.edges.iter().enumerate() {
            let edge = model.edges.get(edge_id)?;
            let curve = model.curves.get(edge.curve_id)?;
            let flag = lp.orientations.get(idx).copied().unwrap_or(true);
            let (s, e) = ends[idx];
            let forward = match cursor {
                Some(c) if same(s, c) && !same(e, c) => true,
                Some(c) if same(e, c) && !same(s, c) => false,
                Some(_) => flag,
                None => match ends.get(1) {
                    Some(&(s1, e1)) if ends.len() > 1 => {
                        let end_shared = same(e, s1) || same(e, e1);
                        let start_shared = same(s, s1) || same(s, e1);
                        match (end_shared, start_shared) {
                            (true, false) => true,
                            (false, true) => false,
                            _ => flag,
                        }
                    }
                    _ => flag,
                },
            };
            cursor = Some(if forward { e } else { s });
            let (p_from, p_to) = if forward {
                (edge.param_range.start, edge.param_range.end)
            } else {
                (edge.param_range.end, edge.param_range.start)
            };
            // Sample [p_from, p_to) — drop the endpoint; the next edge supplies
            // it as its own start, avoiding a duplicate at each shared vertex.
            // Each of the SAMPLES_PER_EDGE spans is halved until its chord
            // stays within `planar_loop_sag` of the curve (a straight edge
            // never splits; a round rim of radius 3 takes ~400 points).
            let at = |t: f64| curve.point_at(t).ok().map(|p| project(&p));
            let sag = planar_loop_sag(tolerance);
            for i in 0..SAMPLES_PER_EDGE {
                let t0 = p_from + (p_to - p_from) * (i as f64) / (SAMPLES_PER_EDGE as f64);
                let t1 = p_from + (p_to - p_from) * ((i + 1) as f64) / (SAMPLES_PER_EDGE as f64);
                let (Some(a), Some(b)) = (at(t0), at(t1)) else {
                    if let Some(a) = at(t0) {
                        polygon.push(a);
                    }
                    continue;
                };
                push_within_sag(&at, (t0, a), (t1, b), sag, 0, &mut polygon);
            }
        }
        (polygon.len() >= 3).then_some(polygon)
    }
}

/// Push `a` and the points of the curve between `a` and `b` that keep every
/// chord within `sag` of the curve (judged at each chord's middle), not `b`.
fn push_within_sag(
    at: &dyn Fn(f64) -> Option<(f64, f64)>,
    (ta, a): (f64, (f64, f64)),
    (tb, b): (f64, (f64, f64)),
    sag: f64,
    depth: u32,
    out: &mut Vec<(f64, f64)>,
) {
    const MAX_DEPTH: u32 = 12;
    let tm = 0.5 * (ta + tb);
    if depth < MAX_DEPTH {
        if let Some(m) = at(tm) {
            let off =
                ((m.0 - 0.5 * (a.0 + b.0)).powi(2) + (m.1 - 0.5 * (a.1 + b.1)).powi(2)).sqrt();
            if off > sag {
                push_within_sag(at, (ta, a), (tm, m), sag, depth + 1, out);
                push_within_sag(at, (tm, m), (tb, b), sag, depth + 1, out);
                return;
            }
        }
    }
    out.push(a);
}

/// [`is_point_in_face`] for a face that is not planar: the surface's
/// footpoint, then its parameter-space boundary.
fn is_point_in_curved_face(
    model: &BRepModel,
    face: &crate::primitives::face::Face,
    surface: &dyn Surface,
    point: &Point3,
    tolerance: &Tolerance,
) -> OperationResult<bool> {
    // Non-planar path: original closest_point + UV polygon test.
    let (u, v) = surface.closest_point(point, *tolerance)?;
    let surf_point = surface.point_at(u, v)?;
    let dist = (*point - surf_point).magnitude();
    if dist > tolerance.distance() * 10.0 {
        return Ok(false);
    }

    // Check parameter bounds first as quick rejection
    let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();
    if u < u_min - tolerance.distance()
        || u > u_max + tolerance.distance()
        || v < v_min - tolerance.distance()
        || v > v_max + tolerance.distance()
    {
        return Ok(false);
    }

    // Robust path for a sphere trimmed by coplanar cut circles: the `(u, v)`
    // polygon test degenerates (an iso-parametric cut circle has zero area), so
    // test the circle-plane half-spaces instead. Untrimmed sphere operand faces
    // have no circular loops and resolve to `Some(true)` here, matching the
    // legacy behaviour; non-sphere surfaces return `None` and fall through.
    if let Some(inside) = spherical_circular_membership(model, face, surface, point, tolerance) {
        return Ok(inside);
    }
    // Same degeneracy for a cone lateral cut by axis-perpendicular circles: test
    // the axial band range instead of the `(u, v)` polygon.
    if let Some(inside) = conical_band_membership(model, face, surface, point, tolerance) {
        return Ok(inside);
    }

    // The face's boundary in parameter space, every loop, every edge SAMPLED:
    // a curved edge is not its chord. Even-odd over all loops (holes count).
    if let Some(inside) = sampled_parameter_membership(model, face, surface, (u, v), tolerance) {
        return Ok(inside);
    }

    // Fallback when the boundary cannot be sampled: the corner-vertex polygon.
    let outer_loop = match model.loops.get(face.outer_loop) {
        Some(l) => l,
        None => return Ok(true), // No loop info → assume inside if on surface
    };

    if outer_loop.edges.is_empty() {
        // No edges → untrimmed face, parameter bounds suffice
        return Ok(true);
    }

    // Build UV polygon from loop's ordered corner vertices.
    //
    // We cannot rely on `outer_loop.orientations[i]` alone because some
    // callers (e.g., `create_box_faces` in topology_builder) populate it
    // inconsistently with the actual edge ordering — producing zig-zag
    // polygons when curves are sampled in their intrinsic direction.
    //
    // Instead, walk consecutive edges and use the *shared endpoint* as the
    // next polygon vertex. This matches `extract_cycle_vertices_3d` and is
    // robust to arbitrary `orientations` storage. For boxes with straight
    // line edges, this yields exactly the rectangle's four corners — all
    // that's needed for the planar point-in-polygon test below.
    let mut uv_polygon: Vec<(f64, f64)> = Vec::new();
    let cycle_vertices = extract_cycle_vertices_3d(&outer_loop.edges, model);
    for pt3d in &cycle_vertices {
        if let Ok((eu, ev)) = surface.closest_point(pt3d, *tolerance) {
            uv_polygon.push((eu, ev));
        }
    }

    if uv_polygon.len() < 3 {
        // Not enough boundary points, fall back to parameter bounds
        return Ok(true);
    }

    // Degenerate UV polygon (near-zero area) ⇒ the loop collapsed to a line in
    // parameter space. The canonical case is a **full untrimmed periodic face**
    // (e.g. a closed cylinder/cone/sphere lateral) whose only boundary loop is
    // the seam: every boundary vertex maps to the same `u` (the seam angle), so
    // the polygon is a zero-width sliver and the point-in-polygon test below
    // would reject every point off the seam line — making ray-cast
    // classification miss every crossing of the lateral and misclassify
    // interior points as Outside. Such a face has no real trim in the collapsed
    // direction, so an on-surface point already inside the parameter bounds
    // (verified above) is inside the face.
    let poly_area2 = {
        let mut a = 0.0;
        let n = uv_polygon.len();
        for i in 0..n {
            let (x1, y1) = uv_polygon[i];
            let (x2, y2) = uv_polygon[(i + 1) % n];
            a += x1 * y2 - x2 * y1;
        }
        a.abs() * 0.5
    };
    if poly_area2 < tolerance.distance() * tolerance.distance() {
        return Ok(true);
    }

    // 2D even-odd point-in-polygon test in UV space. EXACT (Slice 2 of the
    // exact-predicates campaign): crossing parity via the shared exact ray
    // cast (`math::exact_predicates::point_in_polygon_2d`).
    Ok(crate::math::point_in_polygon_2d(u, v, &uv_polygon))
}

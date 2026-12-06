use super::*;

/// Polygon-polygon overlap predicate for 2D simple polygons.
/// `tolerance.distance()` is used as AABB slack so faces whose AABBs
/// merely graze (e.g. two extrusions abutting along one edge) reject
/// cleanly as disjoint.
pub(super) fn polygons_overlap_2d(
    a: &[(f64, f64)],
    b: &[(f64, f64)],
    tolerance: &Tolerance,
) -> bool {
    // AABB rejection.
    let (a_min_x, a_max_x, a_min_y, a_max_y) = polygon_aabb_2d(a);
    let (b_min_x, b_max_x, b_min_y, b_max_y) = polygon_aabb_2d(b);
    let slack = tolerance.distance();
    if a_max_x < b_min_x - slack
        || b_max_x < a_min_x - slack
        || a_max_y < b_min_y - slack
        || b_max_y < a_min_y - slack
    {
        return false;
    }

    // Edge-edge intersection. The strict-inequality cross-product test
    // classifies edge-sharing as "not crossing", which is the right
    // call for the CAD use case: two extrusions abutting along one
    // edge share boundary, not interior, and should not block a Union.
    let n_a = a.len();
    let n_b = b.len();
    for i in 0..n_a {
        let p1 = a[i];
        let p2 = a[(i + 1) % n_a];
        for j in 0..n_b {
            let p3 = b[j];
            let p4 = b[(j + 1) % n_b];
            if segments_properly_intersect_2d(p1, p2, p3, p4) {
                return true;
            }
        }
    }

    // Containment: if no boundary crossings, the polygons are either
    // fully disjoint, or one is fully inside the other.
    if point_in_polygon_2d(a[0].0, a[0].1, b) {
        return true;
    }
    if point_in_polygon_2d(b[0].0, b[0].1, a) {
        return true;
    }

    false
}

fn polygon_aabb_2d(poly: &[(f64, f64)]) -> (f64, f64, f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(x, y) in poly {
        if x < min_x {
            min_x = x;
        }
        if x > max_x {
            max_x = x;
        }
        if y < min_y {
            min_y = y;
        }
        if y > max_y {
            max_y = y;
        }
    }
    (min_x, max_x, min_y, max_y)
}

/// Proper 2D segment intersection (interiors cross). Collinear or
/// endpoint-touching segments report `false` — by design, see the
/// caller's comment on edge-sharing.
///
/// EXACT (Slice 2 of the exact-predicates campaign): the four orientation
/// signs are decided by the Shewchuk adaptive `orient2d` cascade instead of
/// raw f64 cross products, which missed genuine crossings whose quad had a
/// determinant within ulps of zero (pinned by
/// `segments_properly_intersect_2d_exact_on_near_collinear_quad`).
pub(super) fn segments_properly_intersect_2d(
    p1: (f64, f64),
    p2: (f64, f64),
    p3: (f64, f64),
    p4: (f64, f64),
) -> bool {
    crate::math::segments_properly_intersect_2d(p1, p2, p3, p4)
}

/// 2D even-odd point-in-polygon. The polygon is closed implicitly by
/// connecting the last vertex back to the first.
///
/// EXACT (Slice 2 of the exact-predicates campaign): delegates to the shared
/// exact ray cast (`math::exact_predicates::point_in_polygon_2d`) — the
/// crossing side is an exact `orient2d` sign, replacing the `x_cross`
/// division that rounded across the query point (census row #10; pinned by
/// `point_in_polygon_2d_exact_on_edge_graze`).
pub(super) fn point_in_polygon_2d(px: f64, py: f64, poly: &[(f64, f64)]) -> bool {
    crate::math::point_in_polygon_2d(px, py, poly)
}

/// Strict polygon-in-polygon test for the merge pass: every vertex of
/// `inner` must lie inside `outer`. Asymmetric and directional —
/// rejects concentric pairs whose centroids both satisfy the looser
/// point-in-polygon test but neither polygon strictly encloses the
/// other (e.g. two equal-size squares sharing a centroid).
///
/// Returns `false` when either polygon has < 3 vertices (treats
/// degenerate input as "no containment", matching
/// [`uv_point_in_polygon`]'s degenerate-fall-through).
pub(super) fn uv_polygon_strictly_contains(outer: &[(f64, f64)], inner: &[(f64, f64)]) -> bool {
    if outer.len() < 3 || inner.len() < 3 {
        return false;
    }
    inner.iter().all(|p| uv_point_in_polygon(outer, *p))
}

/// 2D point-in-polygon test via horizontal ray-casting in the +u
/// direction. Kept as a standalone helper because
/// [`merge_same_origin_fragments`] operates on pre-projected
/// `Vec<(f64, f64)>` polygons rather than face ids, and would
/// otherwise re-project on every call.
///
/// EXACT (Slice 2 of the exact-predicates campaign): delegates to the shared
/// exact ray cast — the `(v1<=v && v2>v)‖(v2<=v && v1>v)` straddle is the
/// same predicate as `(v1>v)!=(v2>v)`, and the `u < u_cross` division is
/// replaced by the exact `orient2d` crossing side (census row #10; pinned by
/// `uv_point_in_polygon_exact_on_edge_graze`).
pub(super) fn uv_point_in_polygon(polygon: &[(f64, f64)], (u, v): (f64, f64)) -> bool {
    crate::math::point_in_polygon_2d(u, v, polygon)
}

use super::edge_intersections::{
    find_curve_curve_intersections, find_or_create_intersection_vertex,
};
use super::*;
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::surface::{Cylinder, Plane, Sphere};
use crate::primitives::topology_builder::{BRepModel, TopologyBuilder};

mod bores_35;
mod broad_phase;
mod cache_and_ssi;
mod chained_union;
mod circle_clip;
mod coplanar;
mod curve_crossings;
mod cut_filtering;
mod edge_range_crossings;
mod face_loops;
mod intersection_vertex;
mod lone_cylinder;
mod membership_curved_boundary;
mod membership_ray;
mod merge_pass;
mod notched_disc;
mod planar_boundary;
mod proptests;
mod recording;
mod section_curves_on_both_faces;
mod selection;
mod shallow_crossing;
mod skew_bores_35;
mod smoke;
mod ssi_arms;
mod ssi_chaining;
mod unequal_bores_35;
mod weld_residual;

/// Unwrap a `GeometryId::Solid`, panicking with context on the unit-test
/// error path only (contract-violation inside the harness itself).
fn expect_solid(geom: crate::primitives::topology_builder::GeometryId) -> SolidId {
    match geom {
        crate::primitives::topology_builder::GeometryId::Solid(id) => id,
        other => panic!("expected GeometryId::Solid, got {other:?}"),
    }
}

/// Build an axis-aligned box at the origin from explicit dimensions.
/// Unlike the previous `make_random_box`, this is a pure constructor —
/// the dimensions arrive from a proptest strategy.
fn make_box(model: &mut BRepModel, dims: (f64, f64, f64)) -> SolidId {
    let (w, h, d) = dims;
    let geom = TopologyBuilder::new(model)
        .create_box_3d(w, h, d)
        .expect("strategy bounds guarantee positive dimensions");
    expect_solid(geom)
}

// =====================================================================
// Task #36 Slice 2 — extended hardening gauntlet for the merge pass
// and `uv_polygon_strictly_contains` helper.
//
// The four core tests above pin the happy path (Difference nest),
// operation gating (Intersection skip), disjoint-sibling skip, and
// basic point-in-polygon behaviour. The tests below stress the
// edge cases a Parasolid-style implementation has to survive:
// empty/single inputs, cross-solid grouping, cross-face grouping,
// pre-existing nesting, multi-hole nesting, equal-classification
// sibling pairs, and the helper's directional contract.
// =====================================================================

/// Build an axis-aligned square loop on the XY plane and return its
/// 4 oriented edges. Used by the multi-hole and pre-existing-nesting
/// tests to compose ad-hoc fixtures without copying the
/// rect-in-rect setup boilerplate.
fn mk_square_edges(
    model: &mut BRepModel,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
) -> Vec<(EdgeId, bool)> {
    use crate::primitives::curve::{Line, ParameterRange};
    use crate::primitives::edge::EdgeOrientation;

    let v0 = model.vertices.add(x0, y0, 0.0);
    let v1 = model.vertices.add(x1, y0, 0.0);
    let v2 = model.vertices.add(x1, y1, 0.0);
    let v3 = model.vertices.add(x0, y1, 0.0);
    let mk_edge = |model: &mut BRepModel, va, vb, ps: Point3, pe: Point3| -> EdgeId {
        let curve_id = model.curves.add(Box::new(Line::new(ps, pe)));
        let edge = crate::primitives::edge::Edge::new(
            0,
            va,
            vb,
            curve_id,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        );
        model.edges.add(edge)
    };
    let e0 = mk_edge(
        model,
        v0,
        v1,
        Point3::new(x0, y0, 0.0),
        Point3::new(x1, y0, 0.0),
    );
    let e1 = mk_edge(
        model,
        v1,
        v2,
        Point3::new(x1, y0, 0.0),
        Point3::new(x1, y1, 0.0),
    );
    let e2 = mk_edge(
        model,
        v2,
        v3,
        Point3::new(x1, y1, 0.0),
        Point3::new(x0, y1, 0.0),
    );
    let e3 = mk_edge(
        model,
        v3,
        v0,
        Point3::new(x0, y1, 0.0),
        Point3::new(x0, y0, 0.0),
    );
    vec![(e0, true), (e1, true), (e2, true), (e3, true)]
}

/// #35 Slice-2 volume oracle: the common volume of two PERPENDICULAR
/// right circular cylinders with INTERSECTING axes and radii
/// `r_max ≥ r_min` (the generalized/unequal Steinmetz bicylinder).
///
///   V = 8 ∫₀^{r_min} √((r_max²−x²)(r_min²−x²)) dx
///     = 8 r_min² ∫₀^{π/2} cos²t √(r_max² − r_min² sin²t) dt   (x = r_min sin t)
///
/// The closed form is elliptic (V = (8 r_max/3)[(r_max²+r_min²)E(k) −
/// (r_max²−r_min²)K(k)], k = r_min/r_max — MathWorld "Steinmetz Solid";
/// generalized-Steinmetz treatment arXiv:2512.22555). Rather than carry
/// K/E evaluators into the test we integrate the SUBSTITUTED (smooth,
/// C^∞ on [0,π/2]) integrand with composite Simpson at n=4096, whose
/// truncation error is ~(π/2)⁵·max|f⁗|/(180·4096⁴) ≪ 1e-12 relative —
/// far below the 1e-4 fixture tolerance. The equal-radius limit is
/// pinned against the exact 16r³/3 below.
#[cfg(test)]
fn perp_cylinder_common_volume_oracle(r_a: f64, r_b: f64) -> f64 {
    let (r_max, r_min) = if r_a >= r_b { (r_a, r_b) } else { (r_b, r_a) };
    let f = |t: f64| -> f64 {
        let c = t.cos();
        c * c * (r_max * r_max - r_min * r_min * t.sin().powi(2)).sqrt()
    };
    let n = 4096usize; // even
    let h = std::f64::consts::FRAC_PI_2 / (n as f64);
    let mut acc = f(0.0) + f(std::f64::consts::FRAC_PI_2);
    for i in 1..n {
        let w = if i % 2 == 1 { 4.0 } else { 2.0 };
        acc += w * f(h * i as f64);
    }
    8.0 * r_min * r_min * acc * h / 3.0
}

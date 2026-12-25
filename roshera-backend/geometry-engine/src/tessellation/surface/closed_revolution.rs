//! The mesh of a whole surface of revolution that closes at both ends (a
//! lemon, an apple, a drop): one edge, the meridian, run up and back.
//!
//! The rows stand at the meridian's own samples, turned about the axis, so
//! every vertex is on the surface and the two sides of the cut are one
//! column. The columns are as many as the widest row needs to keep a chord
//! within the tolerance of its circle, `r (1 - cos(π/n)) <= tol`.

use super::surface_outward_at;
use crate::math::{Point3, Vector3};
use crate::primitives::face::Face;
use crate::primitives::r#loop::Loop;
use crate::primitives::surface::SurfaceOfRevolution;
use crate::primitives::topology_builder::BRepModel;
use crate::tessellation::edge_cache::EdgeSampleCache;
use crate::tessellation::{MeshVertex, TessellationParams, TriangleMesh};
use std::f64::consts::{PI, TAU};

/// Fewest and most columns round the axis.
const COLUMNS: (f64, f64) = (12.0, 512.0);

/// Mesh `face` if it is one: `false`, with nothing written, if not.
pub(super) fn mesh(
    face: &Face,
    around: &Loop,
    model: &BRepModel,
    params: &TessellationParams,
    cache: &EdgeSampleCache,
    out: &mut TriangleMesh,
) -> bool {
    let (&[up, down], &[a, b]) = (around.edges.as_slice(), around.orientations.as_slice()) else {
        return false;
    };
    if up != down || a == b {
        return false;
    }
    let Some(surface) = model.surfaces.get(face.surface_id) else {
        return false;
    };
    let Some(turned) = surface.as_any().downcast_ref::<SurfaceOfRevolution>() else {
        return false;
    };
    let Ok(axis) = turned.axis_direction.normalize() else {
        return false;
    };
    let origin = turned.axis_origin;
    let split = |p: Point3| {
        let w = p - origin;
        let h = w.dot(&axis);
        (origin + axis * h, w - axis * h)
    };
    let line = cache.get_or_compute(up, model);
    let [first, inner @ .., last] = line.as_slice() else {
        return false;
    };
    if inner.is_empty()
        || [first, last]
            .iter()
            .any(|&&p| split(p).1.magnitude() > 1e-6)
    {
        return false;
    }
    let widest = inner
        .iter()
        .map(|&p| split(p).1.magnitude())
        .fold(0.0, f64::max);
    let sag = (params.chord_tolerance / widest).clamp(1e-9, 1.0);
    let step = (2.0 * (1.0 - sag).acos()).min(params.max_angle_deviation.max(1e-3));
    let columns = (TAU / step).ceil().clamp(COLUMNS.0, COLUMNS.1) as usize;

    let sign = face.orientation.sign();
    // At a tip the surface has no normal of its own: the solid's way out
    // there is along the axis.
    let along = if (*last - *first).dot(&axis) >= 0.0 {
        axis
    } else {
        -axis
    };
    let mut add = |p: Point3, spare: Vector3| {
        out.add_vertex(MeshVertex {
            position: p,
            normal: surface_outward_at(surface, sign, p).unwrap_or(spare),
            uv: None,
        })
    };
    let start = add(*first, -along);
    let end = add(*last, along);
    let rows: Vec<Vec<u32>> = inner
        .iter()
        .map(|&p| {
            let (foot, r) = split(p);
            let across = axis.cross(&r);
            (0..columns)
                .map(|k| {
                    let (sin, cos) = (TAU * k as f64 / columns as f64).sin_cos();
                    let way = r * cos + across * sin;
                    add(foot + way, way.normalize().unwrap_or(axis))
                })
                .collect()
        })
        .collect();

    let mut facets: Vec<[u32; 3]> = Vec::with_capacity(2 * columns * inner.len());
    for k in 0..columns {
        let l = (k + 1) % columns;
        if let Some(row) = rows.first() {
            facets.push([start, row[l], row[k]]);
        }
        for pair in rows.windows(2) {
            facets.push([pair[0][k], pair[0][l], pair[1][l]]);
            facets.push([pair[0][k], pair[1][l], pair[1][k]]);
        }
        if let Some(row) = rows.last() {
            facets.push([row[k], row[l], end]);
        }
    }
    // All of them turn one way: the widest row's says which.
    let at = inner
        .iter()
        .position(|&p| split(p).1.magnitude() >= widest)
        .unwrap_or(0);
    let (foot, r) = split(inner[at]);
    let half = PI / columns as f64;
    let probe = foot + r * half.cos() + axis.cross(&r) * half.sin();
    let ahead = inner.get(at + 1).copied().unwrap_or(*last) - inner[at];
    let faces_out = surface_outward_at(surface, sign, probe)
        .is_none_or(|n| axis.cross(&r).cross(&ahead).dot(&n) >= 0.0);
    for [i, j, k] in facets {
        if faces_out {
            out.add_triangle(i, j, k);
        } else {
            out.add_triangle(i, k, j);
        }
    }
    true
}

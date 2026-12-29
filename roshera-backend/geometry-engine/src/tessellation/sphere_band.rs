//! A band of a sphere between two circles about one axis, meshed from the
//! circles' own samples: rows of points between, stitched ring to ring.

use super::edge_cache::EdgeSampleCache;
use super::mesh::{MeshVertex, TriangleMesh};
use super::surface::stitch_rings;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Arc, Circle};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::Face;
use crate::primitives::surface::Sphere;
use crate::primitives::topology_builder::BRepModel;

/// `face`, on `sphere`, with rows about `step` radians apart. `None` where it is
/// not a band: two circles about an axis through the centre, and a seam between
/// them.
pub(super) fn mesh(
    face: &Face,
    sphere: &Sphere,
    model: &BRepModel,
    cache: &EdgeSampleCache,
    step: f64,
) -> Option<TriangleMesh> {
    let edges = &model.loops.get(face.outer_loop)?.edges;
    let mut rings: Vec<EdgeId> = Vec::with_capacity(2);
    let mut seams: Vec<EdgeId> = Vec::with_capacity(2);
    for &e in edges {
        if model.edges.get(e)?.is_loop() {
            rings.push(e);
        } else {
            seams.push(e);
        }
    }
    let ([a, b], [s, t]) = (&rings[..], &seams[..]) else {
        return None;
    };
    if s != t || a == b || !face.inner_loops.is_empty() {
        return None;
    }
    let (o, r) = (sphere.center, sphere.radius);
    let axis = circle(model, *a)?.normal;
    let near = model.tolerance.distance();
    for e in [*a, *b] {
        let c = circle(model, e)?;
        let off = c.center - o;
        if (off - axis * off.dot(&axis)).magnitude() > near
            || c.normal.cross(&axis).magnitude() * c.radius > near
        {
            return None;
        }
    }
    let round = |e: EdgeId| -> Option<Vec<Point3>> {
        let mut ring = cache.get_or_compute(e, model).as_ref().clone();
        ring.pop();
        // The same way about the axis, whichever way the edge is stored.
        let turn: f64 = ring
            .windows(2)
            .map(|w| (w[0] - o).cross(&(w[1] - o)).dot(&axis))
            .sum();
        if turn < 0.0 {
            ring.reverse();
        }
        (ring.len() >= 3).then_some(ring)
    };
    let (from, to) = (round(*a)?, round(*b)?);
    let polar = |p: Point3| {
        let d = p - o;
        let h = d.dot(&axis);
        (d - axis * h).magnitude().atan2(h)
    };
    let (start, end) = (polar(*from.first()?), polar(*to.first()?));
    let rows = ((end - start).abs() / step).ceil().max(1.0) as usize;

    let mut mesh = TriangleMesh::new();
    let way = face.orientation.sign();
    let mut ring = |points: &[Point3]| -> Vec<(Point3, u32)> {
        points
            .iter()
            .map(|&p| {
                let normal = (p - o) * (way / r);
                let id = mesh.add_vertex(MeshVertex {
                    position: p,
                    normal,
                    uv: None,
                });
                (p, id)
            })
            .collect()
    };
    let more = if from.len() >= to.len() { &from } else { &to };
    let mut all = vec![ring(&from)];
    for k in 1..rows {
        let angle = start + (end - start) * k as f64 / rows as f64;
        let row: Vec<Point3> = more
            .iter()
            .map(|&p| {
                let d = p - o;
                let out = d - axis * d.dot(&axis);
                let out = out / out.magnitude();
                o + (out * angle.sin() + axis * angle.cos()) * r
            })
            .collect();
        all.push(ring(&row));
    }
    all.push(ring(&to));
    let outward = |p: Point3| (p - o) * way;
    for w in all.windows(2) {
        stitch_rings(&w[0], &w[1], &outward, &mut mesh);
    }
    Some(mesh)
}

/// The circle an edge runs all the way round.
fn circle(model: &BRepModel, edge: EdgeId) -> Option<&Arc> {
    let curve = model.curves.get(model.edges.get(edge)?.curve_id)?.as_any();
    curve
        .downcast_ref::<Circle>()
        .map(Circle::arc)
        .or_else(|| curve.downcast_ref::<Arc>())
}

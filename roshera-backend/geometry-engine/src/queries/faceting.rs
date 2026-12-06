//! Faceted cylinders on a SOLID: a fan of narrow planar faces standing in
//! for a cylindrical wall (F1, Varun 2026-12-04: "why are cylinders looking
//! like polygons? every fillet too ... lots of vertical lines").
//!
//! The sketch path now refuses a polyline that stands in for an arc
//! (`sketch2d::faceting`), but a solid can still carry the stand-in -- an
//! older part, a STEP import, a profile built before the refusal. This is
//! the solid-level check: a FIDELITY warning on the certificate, never a
//! soundness failure (the faceted solid IS a closed, valid B-Rep; it is
//! just not the round the design meant).
//!
//! # The test
//!
//! Two planar faces are FACET NEIGHBOURS when they share a straight edge,
//! both normals are perpendicular to it, and the normals turn by a small
//! angle across it (at most [`MAX_FACET_TURN`], 15°: a box turns 90°, a
//! hexagonal prism 60°). A connected chain of at least [`MIN_FAN_FACES`]
//! facet neighbours sharing one edge direction is a FAN when every face is
//! tangent to one common cylinder about that direction: in the plane
//! across the axis each face is a line `n·x = c`, and `n·a + ρ = c` for a
//! single axis point `a` and distance `ρ`, solved by least squares and
//! confirmed within [`FAN_FIT_TOL`] for every face. The fan names its
//! faces, the fitted axis and the radius of the circle through the facet
//! edges (the round the facets approximate).

use crate::math::{Point3, Vector3};
use crate::primitives::curve::Line;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Plane;
use crate::primitives::topology_builder::BRepModel;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Largest normal turn across a facet edge (15°, as in
/// `sketch2d::faceting::MAX_FACET_TURN`), plus a little for rounding.
pub const MAX_FACET_TURN: f64 = std::f64::consts::PI / 12.0 + 3e-3;
/// Fewest faces in a reported fan.
pub const MIN_FAN_FACES: usize = 4;
/// Every face of a fan is tangent to the fitted cylinder within this (mm),
/// or 1e-4 of the radius for very large fans.
pub const FAN_FIT_TOL: f64 = 2e-3;

/// A fan of planar faces standing in for a cylindrical wall.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FacetedFan {
    /// The planar faces of the fan, in chain order.
    pub faces: Vec<FaceId>,
    /// A point on the fitted axis.
    pub axis_point: [f64; 3],
    /// The fitted axis direction (unit).
    pub axis_direction: [f64; 3],
    /// Radius of the circle through the facet edges: the round the facets
    /// approximate.
    pub radius: f64,
    /// Distance from the axis to each face (the cylinder the faces touch).
    pub tangent_radius: f64,
    /// Mean normal turn between neighbouring faces (degrees).
    pub facet_turn_deg: f64,
    /// The faces bound material on the axis side (a faceted boss or round)
    /// rather than away from it (a faceted bore).
    pub convex: bool,
    /// Largest misfit of a face to the fitted cylinder (mm).
    pub max_deviation: f64,
}

fn solid_face_ids(model: &BRepModel, solid_id: SolidId) -> Vec<FaceId> {
    let mut out = Vec::new();
    let Some(solid) = model.solids.get(solid_id) else {
        return out;
    };
    for sid in solid.all_shells() {
        if let Some(shell) = model.shells.get(sid) {
            out.extend(shell.faces.iter().copied());
        }
    }
    out
}

/// Outward unit normal and a point of a planar face.
fn planar_face(model: &BRepModel, face_id: FaceId) -> Option<(Vector3, Point3)> {
    let face = model.faces.get(face_id)?;
    let plane = model
        .surfaces
        .get(face.surface_id)?
        .as_any()
        .downcast_ref::<Plane>()?;
    let n = plane.normal.normalize().ok()? * face.orientation.sign();
    Some((n, plane.origin))
}

/// Every edge of a face (outer and inner loops).
fn face_edges(model: &BRepModel, face_id: FaceId) -> Vec<EdgeId> {
    let Some(face) = model.faces.get(face_id) else {
        return Vec::new();
    };
    std::iter::once(face.outer_loop)
        .chain(face.inner_loops.iter().copied())
        .filter_map(|l| model.loops.get(l))
        .flat_map(|l| l.edges.iter().copied())
        .collect()
}

/// Unit direction of a straight edge (`None` for a curved one).
fn line_direction(model: &BRepModel, edge_id: EdgeId) -> Option<Vector3> {
    let edge = model.edges.get(edge_id)?;
    model
        .curves
        .get(edge.curve_id)?
        .as_any()
        .downcast_ref::<Line>()?;
    let a = model.vertices.get(edge.start_vertex)?.point();
    let b = model.vertices.get(edge.end_vertex)?.point();
    (b - a).normalize().ok()
}

/// Solve the 3x3 system `m · x = r` (Cramer); `None` when singular.
fn solve3(m: [[f64; 3]; 3], r: [f64; 3]) -> Option<[f64; 3]> {
    let det = |m: [[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let d = det(m);
    if d.abs() < 1e-14 {
        return None;
    }
    let mut out = [0.0; 3];
    for (c, slot) in out.iter_mut().enumerate() {
        let mut mc = m;
        for row in 0..3 {
            mc[row][c] = r[row];
        }
        *slot = det(mc) / d;
    }
    Some(out)
}

/// Every fan of planar faces of `solid_id` standing in for a cylindrical
/// wall (see the module doc). Empty for a solid with no such fan.
pub fn faceted_cylinder_fans(model: &BRepModel, solid_id: SolidId) -> Vec<FacetedFan> {
    let faces = solid_face_ids(model, solid_id);
    let planar: BTreeMap<FaceId, (Vector3, Point3)> = faces
        .iter()
        .filter_map(|&f| planar_face(model, f).map(|p| (f, p)))
        .collect();
    // Edge -> the planar faces of this solid that use it.
    let mut edge_faces: BTreeMap<EdgeId, Vec<FaceId>> = BTreeMap::new();
    for &f in planar.keys() {
        for e in face_edges(model, f) {
            let list = edge_faces.entry(e).or_default();
            if !list.contains(&f) {
                list.push(f);
            }
        }
    }
    // Facet-neighbour links, each with the shared edge's direction.
    let mut links: BTreeMap<FaceId, Vec<(FaceId, Vector3, f64)>> = BTreeMap::new();
    for (&e, fs) in &edge_faces {
        let [f1, f2] = fs.as_slice() else { continue };
        let Some(d) = line_direction(model, e) else {
            continue;
        };
        let (Some(&(n1, _)), Some(&(n2, _))) = (planar.get(f1), planar.get(f2)) else {
            continue;
        };
        if n1.dot(&d).abs() > 1e-6 || n2.dot(&d).abs() > 1e-6 {
            continue;
        }
        let turn = n1.dot(&n2).clamp(-1.0, 1.0).acos();
        if turn < 1e-6 || turn > MAX_FACET_TURN {
            continue;
        }
        links.entry(*f1).or_default().push((*f2, d, turn));
        links.entry(*f2).or_default().push((*f1, d, turn));
    }

    let mut seen: BTreeSet<FaceId> = BTreeSet::new();
    let mut fans = Vec::new();
    for &start in links.keys() {
        if seen.contains(&start) {
            continue;
        }
        // Connected component over links sharing the start's axis.
        let Some(&(_, axis, _)) = links.get(&start).and_then(|l| l.first()) else {
            continue;
        };
        let mut component = vec![start];
        let mut turns = Vec::new();
        let mut stack = vec![start];
        seen.insert(start);
        while let Some(f) = stack.pop() {
            for &(g, d, turn) in links.get(&f).map(|v| v.as_slice()).unwrap_or(&[]) {
                if d.cross(&axis).magnitude() > 1e-6 {
                    continue;
                }
                if f < g {
                    turns.push(turn);
                }
                if seen.insert(g) {
                    component.push(g);
                    stack.push(g);
                }
            }
        }
        if component.len() < MIN_FAN_FACES {
            continue;
        }
        // Frame across the axis.
        let u = {
            let trial = if axis.x.abs() < 0.9 {
                Vector3::new(1.0, 0.0, 0.0)
            } else {
                Vector3::new(0.0, 1.0, 0.0)
            };
            match axis.cross(&trial).normalize() {
                Ok(v) => v,
                Err(_) => continue,
            }
        };
        let v = axis.cross(&u);
        // Least squares for (a_u, a_v, rho): n·a + rho = c per face.
        let rows: Vec<([f64; 3], f64)> = component
            .iter()
            .filter_map(|f| planar.get(f))
            .map(|&(n, p)| {
                let (nu, nv) = (n.dot(&u), n.dot(&v));
                let c = nu * p.dot(&u) + nv * p.dot(&v);
                ([nu, nv, 1.0], c)
            })
            .collect();
        let mut ata = [[0.0; 3]; 3];
        let mut atb = [0.0; 3];
        for (row, c) in &rows {
            for i in 0..3 {
                for j in 0..3 {
                    ata[i][j] += row[i] * row[j];
                }
                atb[i] += row[i] * c;
            }
        }
        let Some([au, av, rho]) = solve3(ata, atb) else {
            continue;
        };
        let max_deviation = rows
            .iter()
            .map(|(row, c)| (row[0] * au + row[1] * av + rho - c).abs())
            .fold(0.0, f64::max);
        if max_deviation > FAN_FIT_TOL.max(1e-4 * rho.abs()) || rho.abs() < 1e-9 {
            continue;
        }
        let mean_turn = if turns.is_empty() {
            0.0
        } else {
            turns.iter().sum::<f64>() / turns.len() as f64
        };
        let tangent_radius = rho.abs();
        let axis_point = u * au + v * av;
        component.sort_unstable();
        fans.push(FacetedFan {
            faces: component,
            axis_point: [axis_point.x, axis_point.y, axis_point.z],
            axis_direction: [axis.x, axis.y, axis.z],
            radius: tangent_radius / (0.5 * mean_turn).cos(),
            tangent_radius,
            facet_turn_deg: mean_turn.to_degrees(),
            // Outward normals face away from the axis on a boss (c > n·a).
            convex: rho > 0.0,
            max_deviation,
        });
    }
    fans
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::extrude::{extrude_polygon, ExtrudeOptions};
    use crate::primitives::topology_builder::TopologyBuilder;

    fn prism(points: Vec<Point3>) -> (BRepModel, SolidId) {
        let mut model = BRepModel::new();
        let options = ExtrudeOptions {
            direction: Vector3::new(0.0, 0.0, 1.0),
            distance: 10.0,
            ..ExtrudeOptions::default()
        };
        let id = extrude_polygon(
            &mut model,
            &points,
            options,
            crate::math::Tolerance::default(),
        )
        .expect("prism");
        (model, id)
    }

    #[test]
    fn a_faceted_cylinder_carries_one_fan_naming_its_axis_and_radius() {
        let pts: Vec<Point3> = (0..36)
            .map(|i| {
                let a = std::f64::consts::TAU * i as f64 / 36.0;
                Point3::new(5.0 + 20.0 * a.cos(), -3.0 + 20.0 * a.sin(), 0.0)
            })
            .collect();
        let (model, solid) = prism(pts);
        let fans = faceted_cylinder_fans(&model, solid);
        assert_eq!(fans.len(), 1, "{fans:#?}");
        let f = &fans[0];
        assert_eq!(f.faces.len(), 36);
        assert!((f.radius - 20.0).abs() < 1e-6, "radius {}", f.radius);
        assert!((f.axis_direction[2].abs() - 1.0).abs() < 1e-9);
        assert!((f.axis_point[0] - 5.0).abs() < 1e-6 && (f.axis_point[1] + 3.0).abs() < 1e-6);
        assert!((f.facet_turn_deg - 10.0).abs() < 1e-6);
        assert!(f.convex);
    }

    #[test]
    fn a_true_cylinder_and_a_hexagonal_prism_carry_no_fan() {
        let mut model = BRepModel::new();
        TopologyBuilder::new(&mut model)
            .create_cylinder_3d(
                Point3::new(0.0, 0.0, 0.0),
                Vector3::new(0.0, 0.0, 1.0),
                8.0,
                20.0,
            )
            .expect("cylinder");
        let solid = model.solids.iter().last().map(|(id, _)| id).expect("solid");
        assert!(faceted_cylinder_fans(&model, solid).is_empty());

        let hex: Vec<Point3> = (0..6)
            .map(|i| {
                let a = std::f64::consts::TAU * i as f64 / 6.0;
                Point3::new(10.0 * a.cos(), 10.0 * a.sin(), 0.0)
            })
            .collect();
        let (model, solid) = prism(hex);
        assert!(faceted_cylinder_fans(&model, solid).is_empty());
    }
}

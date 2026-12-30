//! How a solid's boundary lies at a point: its outward unit normal, and its
//! two principal curvatures.
//!
//! Both are read from the surface of the face the point is on, never from a
//! mesh. Where faces meet at an angle there is no tangent plane and no answer;
//! where they meet smoothly (a fillet's contact line) the normal is one, and
//! the curvature is that of the face the point is nearest to.

use super::point::{BoundaryIndex, NearestFeature};
use crate::math::{Point3, Vector3};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;

/// The angle, in radians, up to which the normals of faces that meet are one:
/// what a fitted seam may turn, and three orders below a crease the eye or a
/// reflection shows.
const ONE_NORMAL: f64 = 1e-4;

/// The boundary of one solid, prepared for many points.
pub struct BoundaryForm<'m> {
    model: &'m BRepModel,
    index: BoundaryIndex<'m>,
    beside_edge: HashMap<EdgeId, Vec<FaceId>>,
    round_vertex: HashMap<VertexId, Vec<FaceId>>,
    tolerance: f64,
}

impl<'m> BoundaryForm<'m> {
    /// `None` when there is no such solid.
    pub fn of_solid(model: &'m BRepModel, solid: SolidId) -> Option<Self> {
        let index = BoundaryIndex::of_solid(model, solid)?;
        let mut beside_edge: HashMap<EdgeId, Vec<FaceId>> = HashMap::new();
        let mut round_vertex: HashMap<VertexId, Vec<FaceId>> = HashMap::new();
        let shells = model.solids.get(solid)?.all_shells();
        let shells = shells.iter().filter_map(|&s| model.shells.get(s));
        for &id in shells.flat_map(|s| s.faces.iter()) {
            for edge in edges_of(model, id) {
                let faces = beside_edge.entry(edge).or_default();
                if !faces.contains(&id) {
                    faces.push(id);
                }
                if let Some(e) = model.edges.get(edge) {
                    for v in [e.start_vertex, e.end_vertex] {
                        let faces = round_vertex.entry(v).or_default();
                        if !faces.contains(&id) {
                            faces.push(id);
                        }
                    }
                }
            }
        }
        Some(Self {
            model,
            index,
            beside_edge,
            round_vertex,
            tolerance: model.tolerance().distance(),
        })
    }

    /// A face `p` lies on, to the model's tolerance.
    pub fn face_at(&self, p: Point3) -> Option<FaceId> {
        let near = self.index.nearest_exact(p)?;
        (near.distance <= self.tolerance).then_some(near.face)
    }

    /// The outward unit normal at `p`; `None` off the boundary, and where the
    /// faces that meet at `p` meet at an angle.
    pub fn normal(&self, p: Point3) -> Option<Vector3> {
        let near = self.index.nearest_exact(p)?;
        if near.distance > self.tolerance {
            return None;
        }
        self.at(near.face, near.feature, &near.point)
            .map(|(_, n)| n)
    }

    /// The principal curvatures `[k1, k2]`, `k1 >= k2`, at the point of the
    /// boundary nearest `p`: positive where the boundary bends away from its
    /// outward normal, as on a ball. `None` on a crease.
    pub fn curvature(&self, p: Point3) -> Option<[f64; 2]> {
        let near = self.index.nearest_exact(p)?;
        let (face, normal) = self.at(near.face, near.feature, &near.point)?;
        let surface = self
            .model
            .surfaces
            .get(self.model.faces.get(face)?.surface_id)?;
        let (u, v) = surface
            .closest_point(&near.point, self.model.tolerance())
            .ok()?;
        let s = surface.evaluate_full(u, v).ok()?;
        let (e, f, g) = (s.du.dot(&s.du), s.du.dot(&s.dv), s.dv.dot(&s.dv));
        let area = e * g - f * f;
        if !(area > 1e-15 * e * g) {
            return None;
        }
        // About the inward normal, so that a ball's are positive.
        let bend = |d: &Vector3| -d.dot(&normal);
        let (l, m, n) = (bend(&s.duu), bend(&s.duv), bend(&s.dvv));
        let mean = (e * n - 2.0 * f * m + g * l) / (2.0 * area);
        let gauss = (l * n - m * m) / area;
        let apart = (mean * mean - gauss).max(0.0).sqrt();
        Some([mean + apart, mean - apart])
    }

    /// The face at a boundary point and the one normal of all the faces there.
    fn at(&self, face: FaceId, feature: NearestFeature, q: &Point3) -> Option<(FaceId, Vector3)> {
        let normal = super::cd::face_outward_normal_at(self.model, face, q);
        let round: &[FaceId] = match feature {
            NearestFeature::ConeApex => return None,
            NearestFeature::Edge(e) => self.beside_edge.get(&e)?,
            NearestFeature::Vertex(v) => self.round_vertex.get(&v)?,
            // A point on an edge to rounding may be answered by the face.
            NearestFeature::Face => match self.edge_at(face, q) {
                None => return Some((face, normal?)),
                Some(e) => self.beside_edge.get(&e)?,
            },
        };
        let normal = normal?;
        for &other in round {
            let n = super::cd::face_outward_normal_at(self.model, other, q)?;
            if n.cross(&normal).magnitude() > ONE_NORMAL || n.dot(&normal) < 0.0 {
                return None;
            }
        }
        Some((face, normal))
    }

    /// An edge of `face` that `q` lies on, to the model's tolerance.
    fn edge_at(&self, face: FaceId, q: &Point3) -> Option<EdgeId> {
        edges_of(self.model, face).into_iter().find(|&id| {
            let on = || {
                let edge = self.model.edges.get(id)?;
                let curve = self.model.curves.get(edge.curve_id)?;
                let (t, _) = curve.closest_point(q, self.model.tolerance()).ok()?;
                let (a, b) = (edge.param_range.start, edge.param_range.end);
                let at = curve.point_at(t.clamp(a.min(b), a.max(b))).ok()?;
                Some(at.distance(q) <= self.tolerance)
            };
            on() == Some(true)
        })
    }
}

fn edges_of(model: &BRepModel, face: FaceId) -> Vec<EdgeId> {
    model.faces.get(face).map_or_else(Vec::new, |f| {
        std::iter::once(f.outer_loop)
            .chain(f.inner_loops.iter().copied())
            .filter_map(|l| model.loops.get(l))
            .flat_map(|l| l.edges.iter().copied())
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    fn sid(g: GeometryId) -> SolidId {
        match g {
            GeometryId::Solid(s) => s,
            o => panic!("expected a solid, got {o:?}"),
        }
    }

    fn near(got: Option<[f64; 2]>, want: [f64; 2]) {
        let got = got.expect("a curvature");
        assert!(
            (got[0] - want[0]).abs() < 1e-9 && (got[1] - want[1]).abs() < 1e-9,
            "{got:?} against {want:?}"
        );
    }

    /// A ball bends by 1/r both ways, a cylinder's wall by 1/r one way, and a
    /// torus's inner equator away from its outward normal one way and towards
    /// it the other.
    #[test]
    fn a_round_body_bends_positively_and_a_flat_one_not() {
        let mut m = BRepModel::new();
        let z = Vector3::Z;
        let ball = sid(TopologyBuilder::new(&mut m)
            .create_sphere_3d(Point3::ORIGIN, 2.0)
            .expect("ball"));
        let rod = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ORIGIN, z, 4.0, 6.0)
            .expect("rod"));
        let ring = sid(TopologyBuilder::new(&mut m)
            .create_torus_3d(Point3::ORIGIN, z, 5.0, 1.0)
            .expect("ring"));
        let at = |s: SolidId, p: [f64; 3]| {
            BoundaryForm::of_solid(&m, s)
                .expect("solid")
                .curvature(Point3::new(p[0], p[1], p[2]))
        };
        let s = 2.0 / 3f64.sqrt();
        near(at(ball, [s, s, s]), [0.5, 0.5]);
        near(at(rod, [2.4, 3.2, 3.0]), [0.25, 0.0]);
        near(at(rod, [1.0, 1.0, 6.0]), [0.0, 0.0]);
        near(at(ring, [2.4, 3.2, 0.0]), [1.0, -0.25]);
        assert!(at(rod, [2.4, 3.2, 6.0]).is_none(), "a rim is a crease");
    }

    #[test]
    fn a_normal_points_out_and_a_crease_has_none() {
        let mut m = BRepModel::new();
        let b = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(4.0, 4.0, 4.0)
            .expect("box"));
        let form = BoundaryForm::of_solid(&m, b).expect("solid");
        let n = form.normal(Point3::new(-2.0, 0.5, 0.5)).expect("a face");
        assert!((n.x + 1.0).abs() < 1e-12);
        assert!(form.normal(Point3::new(-2.0, 2.0, 0.5)).is_none());
        assert!(form.normal(Point3::new(-2.0, 2.0, 2.0)).is_none());
        assert!(form.normal(Point3::new(0.0, 0.5, 0.5)).is_none());
    }
}

//! Reads one corner off the model: its edges and faces in order round the
//! vertex, which edges are convex, and the radius each one takes.

use super::Unmade;
use crate::math::{Point3, Vector3};
use crate::operations::fillet_clearance::face_on_left;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Plane;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;

/// Two directions closer than this (radians) are the same direction: the
/// angular half of the kernel's default tolerance.
pub(super) fn angle_tol() -> f64 {
    crate::math::Tolerance::default().angle()
}

/// One vertex seen from outside, counter-clockwise: face `i` lies between
/// edge `i` and edge `i + 1`. All positions are relative to the vertex.
pub(super) struct Ring {
    pub vertex: VertexId,
    pub at: Point3,
    pub edges: Vec<EdgeId>,
    pub faces: Vec<FaceId>,
    /// Unit direction of each edge, away from the vertex.
    pub dir: Vec<Vector3>,
    /// Outward unit normal of each face.
    pub normal: Vec<Vector3>,
    pub convex: Vec<bool>,
}

impl Ring {
    pub fn len(&self) -> usize {
        self.edges.len()
    }
}

/// The face boundary passing through `vertex`, taken with the face on its left:
/// the edge it leaves along, the face, and the edge it arrives along.
type Corner = (EdgeId, FaceId, EdgeId);

fn corners_at(model: &BRepModel, solid: SolidId, vertex: VertexId) -> Result<Vec<Corner>, Unmade> {
    let mut out = Vec::new();
    let Some(s) = model.solids.get(solid) else {
        return Ok(out);
    };
    for shell in std::iter::once(s.outer_shell)
        .chain(s.inner_shells.iter().copied())
        .chain(s.peer_shells.iter().copied())
    {
        let Some(shell) = model.shells.get(shell) else {
            continue;
        };
        for &face in &shell.faces {
            let Some(f) = model.faces.get(face) else {
                continue;
            };
            for id in f.all_loops() {
                let Some(l) = model.loops.get(id) else {
                    continue;
                };
                let n = l.edges.len();
                for i in 0..n {
                    let j = (i + 1) % n;
                    let (Some(into), Some(out_of)) =
                        (model.edges.get(l.edges[i]), model.edges.get(l.edges[j]))
                    else {
                        continue;
                    };
                    let arrives = if l.orientations[i] {
                        into.end_vertex
                    } else {
                        into.start_vertex
                    };
                    let leaves = if l.orientations[j] {
                        out_of.start_vertex
                    } else {
                        out_of.end_vertex
                    };
                    if arrives == vertex && leaves == vertex {
                        out.push(match face_on_left(model, f, id) {
                            Some(false) => (l.edges[i], face, l.edges[j]),
                            Some(true) => (l.edges[j], face, l.edges[i]),
                            None => {
                                return Err(Unmade::new(format!(
                                    "which side of its boundary face {face} lies on cannot be told"
                                )))
                            }
                        });
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Reads the ring of `vertex`. Refused unless every face there is flat, every
/// edge straight, and the faces close up once round the vertex.
pub(super) fn read(model: &BRepModel, solid: SolidId, vertex: VertexId) -> Result<Ring, Unmade> {
    let corners = corners_at(model, solid, vertex)?;
    let first = corners
        .iter()
        .min_by_key(|c| c.0)
        .ok_or_else(|| Unmade::new("no face of the solid meets it"))?;
    let at = model
        .vertices
        .get(vertex)
        .map(|v| Point3::new(v.position[0], v.position[1], v.position[2]))
        .ok_or_else(|| Unmade::new("the vertex is not in the model"))?;

    let mut edges = Vec::new();
    let mut faces = Vec::new();
    let mut here = first.0;
    for _ in 0..corners.len() {
        let mut leaving = corners.iter().filter(|c| c.0 == here);
        let (Some(c), None) = (leaving.next(), leaving.next()) else {
            return Err(Unmade::new("the faces round it do not form one ring"));
        };
        edges.push(c.0);
        faces.push(c.1);
        here = c.2;
    }
    let mut seen = faces.clone();
    seen.sort_unstable();
    seen.dedup();
    if here != first.0 || seen.len() != faces.len() {
        return Err(Unmade::new("the faces round it do not form one ring"));
    }

    let n = edges.len();
    if n < 3 {
        return Err(Unmade::new("fewer than three edges meet there"));
    }
    let mut dir = Vec::with_capacity(n);
    let mut end = Vec::with_capacity(n);
    for &e in &edges {
        let edge = model
            .edges
            .get(e)
            .ok_or_else(|| Unmade::new("an edge there is missing"))?;
        let curve = model
            .curves
            .get(edge.curve_id)
            .ok_or_else(|| Unmade::new("an edge there has no curve"))?;
        if !curve.is_linear(crate::math::Tolerance::default()) {
            return Err(Unmade::new(format!("edge {e} there is not straight")));
        }
        let far = edge
            .other_vertex(vertex)
            .and_then(|v| model.vertices.get(v))
            .ok_or_else(|| Unmade::new("an edge there has no far end"))?
            .position;
        let far = Point3::new(far[0], far[1], far[2]) - at;
        let d = far
            .normalize()
            .map_err(|_| Unmade::new(format!("edge {e} there has no length")))?;
        dir.push(d);
        end.push(far);
    }
    let mut normal = Vec::with_capacity(n);
    for &f in &faces {
        let face = model
            .faces
            .get(f)
            .ok_or_else(|| Unmade::new("a face there is missing"))?;
        let plane = model
            .surfaces
            .get(face.surface_id)
            .and_then(|s| s.as_any().downcast_ref::<Plane>())
            .ok_or_else(|| Unmade::new(format!("face {f} there is not flat")))?;
        normal.push(plane.normal * face.orientation.sign());
    }
    // The normals the ball rolls on are taken from the edges themselves, so
    // that edge and face agree to rounding: the plane's own normal only gives
    // the side. The plane must still hold both edges to their far ends.
    let near = model.tolerance.distance();
    let mut convex = Vec::with_capacity(n);
    for i in 0..n {
        let j = (i + 1) % n;
        let off = end[i]
            .dot(&normal[i])
            .abs()
            .max(end[j].dot(&normal[i]).abs());
        if off > near {
            return Err(Unmade::new(format!(
                "an edge of face {} there runs {off:.1e} off its plane",
                faces[i]
            )));
        }
        let c = dir[i].cross(&dir[j]);
        if c.magnitude() > angle_tol() {
            if let Ok(c) = c.normalize() {
                normal[i] = if c.dot(&normal[i]) < 0.0 { -c } else { c };
            }
        }
    }
    for i in 0..n {
        let before = normal[(i + n - 1) % n];
        let into = normal[i].cross(&dir[i]);
        let lift = into.dot(&before);
        if lift.abs() <= angle_tol() {
            return Err(Unmade::new(format!(
                "the faces beside edge {} there are flush",
                edges[i]
            )));
        }
        convex.push(lift < 0.0);
    }
    Ok(Ring {
        vertex,
        at,
        edges,
        faces,
        dir,
        normal,
        convex,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    /// The box [-4, 4]^3 and its corner at (4, 4, 4).
    fn corner() -> (BRepModel, SolidId, VertexId) {
        let mut m = BRepModel::new();
        let GeometryId::Solid(s) = TopologyBuilder::new(&mut m)
            .create_box_3d(8.0, 8.0, 8.0)
            .unwrap()
        else {
            panic!("a box is a solid")
        };
        let v = m
            .vertices
            .iter()
            .find(|(_, v)| v.position.iter().all(|c| *c > 3.0))
            .unwrap()
            .0;
        (m, s, v)
    }

    /// Turns the plane of one face at the corner by `turn` about an edge there.
    fn turned(turn: f64) -> Result<Ring, Unmade> {
        let (mut m, s, v) = corner();
        let ring = read(&m, s, v).unwrap();
        let n = ring.normal[0] * turn.cos() + ring.dir[0].cross(&ring.normal[0]) * turn.sin();
        let f = m.faces.get(ring.faces[0]).unwrap();
        let (id, n) = (f.surface_id, n * f.orientation.sign());
        let plane = Plane::from_point_normal(ring.at, n).unwrap();
        m.surfaces.replace(id, Box::new(plane));
        read(&m, s, v)
    }

    #[test]
    fn a_plane_off_the_far_end_of_an_edge_is_refused() {
        assert!(turned(0.0).is_ok());
        // 8 mm along the edge: 8e-9 off is nothing, 3.2e-4 is not the face.
        assert!(turned(1e-9).is_ok());
        for turn in [1e-6, 4e-5] {
            let why = turned(turn).map(|_| ()).unwrap_err().0;
            assert!(why.contains("off"), "{turn:e}: {why}");
        }
    }

    /// A face whose boundary goes round nothing, seen along its own plane, has no
    /// inside to tell: not taken as if it were on the left.
    #[test]
    fn a_face_whose_side_cannot_be_told_is_refused() {
        let (mut m, s, v) = corner();
        let ring = read(&m, s, v).unwrap();
        // Planes standing on their faces: the area each boundary goes round has
        // no part along the normal.
        for i in 0..3 {
            let id = m.faces.get(ring.faces[i]).unwrap().surface_id;
            let plane = Plane::from_point_normal(ring.at, ring.dir[i]).unwrap();
            m.surfaces.replace(id, Box::new(plane));
        }
        let why = read(&m, s, v).map(|_| ()).unwrap_err().0;
        assert!(why.contains("side"), "{why}");
    }
}

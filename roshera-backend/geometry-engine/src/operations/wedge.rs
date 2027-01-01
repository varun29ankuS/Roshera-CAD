//! What a blend of a straight raised edge takes away, against what is hidden
//! there: a void inside the solid, or a tunnel that comes out at an end.
//!
//! The piece taken away is a prism on the triangle between the edge and the two
//! lines where the blend starts, less the ball's segment for a round. Its ends
//! are looked at exactly ([`hole_under`]); a void or a tunnel is looked at through
//! its mesh, with the mesh's chord as the margin.

use super::fillet_clearance::{hole_under, into_face};
use crate::math::Vector3;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::r#loop::LoopId;
use crate::primitives::shell::ShellId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Plane;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use crate::tessellation::{edge_cache::EdgeSampleCache, surface::tessellate_face};
use crate::tessellation::{TessellationParams, TriangleMesh};

/// The blend of one edge: how far in it starts on each of its two faces.
pub(super) struct Wedge {
    pub edge: EdgeId,
    pub sides: [(FaceId, f64); 2],
    /// The radius of a round.
    pub radius: Option<f64>,
}

/// What lies wholly in the piece a blend takes away, and goes with it.
#[derive(Debug, Default)]
pub(super) struct Swallowed {
    voids: Vec<ShellId>,
    tunnels: Vec<Tunnel>,
}

impl Swallowed {
    pub(super) fn is_empty(&self) -> bool {
        self.voids.is_empty() && self.tunnels.is_empty()
    }

    /// Adds what another edge's blend swallows; two may take the same thing.
    pub(super) fn join(&mut self, other: Self) {
        for v in other.voids {
            if !self.voids.contains(&v) {
                self.voids.push(v);
            }
        }
        for t in other.tunnels {
            if self.tunnels.iter().all(|own| own.mouths != t.mouths) {
                self.tunnels.push(t);
            }
        }
    }
}

/// The walls of a hole, and where it comes out: loops of the faces it is in.
#[derive(Debug)]
struct Tunnel {
    walls: Vec<FaceId>,
    mouths: Vec<(FaceId, LoopId)>,
}

impl Tunnel {
    /// The hole of `solid` behind the inner loop `mouth` of `face`, where it comes
    /// out only through inner loops.
    fn behind(model: &BRepModel, solid: SolidId, face: FaceId, mouth: LoopId) -> Option<Self> {
        let all = faces_of(model, solid);
        let mut walls: Vec<FaceId> = Vec::new();
        let mut mouths = vec![(face, mouth)];
        let mut rims = model.loops.get(mouth)?.edges.clone();
        while let Some(rim) = rims.pop() {
            for &f in &all {
                let loops = model.faces.get(f)?.all_loops();
                let holds =
                    |l: &LoopId| model.loops.get(*l).is_some_and(|l| l.edges.contains(&rim));
                let Some(at) = loops.iter().copied().find(holds) else {
                    continue;
                };
                if walls.contains(&f) || mouths.contains(&(f, at)) {
                    continue;
                }
                if model.faces.get(f)?.outer_loop != at {
                    mouths.push((f, at));
                } else {
                    walls.push(f);
                }
                for l in loops {
                    if walls.contains(&f) || l == at {
                        rims.extend(model.loops.get(l)?.edges.iter().copied());
                    }
                }
            }
        }
        // A face it comes out of is not also one of its walls.
        let apart = mouths.iter().all(|(f, _)| !walls.contains(f));
        mouths.sort_unstable();
        apart.then_some(Self { walls, mouths })
    }

    fn rims(&self, model: &BRepModel) -> Vec<EdgeId> {
        let loops = self.mouths.iter().filter_map(|(_, l)| model.loops.get(*l));
        loops.flat_map(|l| l.edges.iter().copied()).collect()
    }
}

fn outward(model: &BRepModel, face: FaceId) -> Option<Vector3> {
    let f = model.faces.get(face)?;
    let plane = model.surfaces.get(f.surface_id)?;
    Some(plane.as_any().downcast_ref::<Plane>()?.normal * f.orientation.sign())
}

/// The voids and tunnels of `solid` that lie wholly in what the blend takes away,
/// which go with it; or why it cannot be made. `ends_at` says whether the blend stops at a
/// vertex, and does not go on into another.
///
/// Edges that are not straight between flat faces are not looked at.
pub(super) fn hidden_under(
    model: &BRepModel,
    solid: SolidId,
    wedge: &Wedge,
    ends_at: &dyn Fn(VertexId) -> bool,
) -> Result<Swallowed, String> {
    look(model, solid, wedge, ends_at).unwrap_or_else(|| Ok(Swallowed::default()))
}

fn look(
    model: &BRepModel,
    solid: SolidId,
    wedge: &Wedge,
    ends_at: &dyn Fn(VertexId) -> bool,
) -> Option<Result<Swallowed, String>> {
    let edge = model.edges.get(wedge.edge)?;
    let curve = model.curves.get(edge.curve_id)?;
    if edge.is_loop() || !curve.is_linear(model.tolerance) {
        return None;
    }
    let a = edge.evaluate(0.0, &model.curves).ok()?;
    let b = edge.evaluate(1.0, &model.curves).ok()?;
    let along = (b - a).normalize().ok()?;
    let [(f1, c1), (f2, c2)] = wedge.sides;
    let across = [
        into_face(model, f1, wedge.edge, along)?,
        into_face(model, f2, wedge.edge, along)?,
    ];
    let normals = [outward(model, f1)?, outward(model, f2)?];
    if across[1].dot(&normals[0]) >= 0.0 {
        // A hollow edge gains material, in space that is already open.
        return None;
    }
    let starts = [across[0] * c1, across[1] * c2];

    // From the line between the two starts, up to the edge.
    let chord = (starts[1] - starts[0]).cross(&along).normalize().ok()?;
    let up = if chord.dot(&starts[0]) > 0.0 {
        -chord
    } else {
        chord
    };
    let axis = wedge.radius.map(|r| (starts[0] - normals[0] * r, r));
    let out = (starts[0] + starts[1]).normalize().ok()? * -1.0;
    let length = (b - a).magnitude();
    let params = TessellationParams::coarse();
    let slack = params.chord_tolerance;
    // Where the hole with these walls is to the piece. A tunnel comes out at an end
    // of the solid, given by its normal and a point: a boss stands out from there.
    let place = |walls: &[FaceId], comes_out: Option<(Vector3, Vector3)>| -> Option<Place> {
        let mut mesh = TriangleMesh::new();
        let cache = EdgeSampleCache::new(&params);
        for &f in walls {
            tessellate_face(model.faces.get(f)?, model, &params, &cache, &mut mesh);
        }
        let points: Vec<Vector3> = mesh.vertices.iter().map(|v| v.position - a).collect();
        // The least and the most of a distance over the hole.
        let span = |f: &dyn Fn(&Vector3) -> f64| {
            points
                .iter()
                .map(f)
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), d| {
                    (lo.min(d), hi.max(d))
                })
        };
        if let Some((n, end)) = comes_out {
            if span(&|p| (*p + a - end).dot(&n)).1 > model.tolerance.distance() {
                return Some(Place::Cut);
            }
        }
        let tunnel = comes_out.is_some();
        let run = span(&|p| p.dot(&along));
        let under = normals.map(|n| span(&|p| -p.dot(&n)));
        let over = span(&|p| (*p - starts[0]).dot(&up));
        let in_ball = axis.is_some_and(|(centre, r)| {
            let off = span(&|p| (*p - centre).cross(&along).magnitude());
            off.1 <= r - slack
        });
        if points.is_empty()
            || (!tunnel && (run.1 <= -slack || run.0 >= length + slack))
            || under.iter().any(|u| u.1 <= -slack)
            || over.1 <= -slack
            || in_ball
        {
            return Some(Place::Clear);
        }
        let beyond = match axis {
            Some((centre, r)) => span(&|p| (*p - centre).dot(&out)).0 >= r + slack,
            None => over.0 >= slack,
        };
        let within = (tunnel || (run.0 >= slack && run.1 <= length - slack))
            && under.iter().all(|u| u.0 >= slack)
            && beyond;
        Some(if within { Place::Within } else { Place::Cut })
    };

    let mut swallowed = Swallowed::default();
    for (vertex, end) in [(edge.start_vertex, a), (edge.end_vertex, b)] {
        if !ends_at(vertex) {
            continue;
        }
        for face in faces_at(model, solid, vertex) {
            if face == f1 || face == f2 {
                continue;
            }
            let Some(n) = outward(model, face) else {
                continue;
            };
            let slope = n.dot(&along);
            if slope.abs() <= model.tolerance.angle() {
                continue;
            }
            let onto = |v: Vector3| end + v - along * (v.dot(&n) / slope);
            let outline = [end, onto(starts[0]), onto(starts[1])];
            let mut own = edges_at(model, face, vertex);
            if !hole_under(model, face, &own, &outline) {
                continue;
            }
            for &mouth in &model.faces.get(face)?.inner_loops {
                let Some(tunnel) = Tunnel::behind(model, solid, face, mouth) else {
                    continue;
                };
                if matches!(place(&tunnel.walls, Some((n, end)))?, Place::Within) {
                    own.extend(tunnel.rims(model));
                    swallowed.join(Swallowed {
                        voids: Vec::new(),
                        tunnels: vec![tunnel],
                    });
                }
            }
            if hole_under(model, face, &own, &outline) {
                return Some(Err(format!(
                    "the blend of edge {} would cut into a hole in face {face}, at its end",
                    wedge.edge
                )));
            }
        }
    }

    for &id in &model.solids.get(solid)?.inner_shells {
        let shell = model.shells.get(id)?;
        if shell.faces.contains(&f1) {
            continue;
        }
        match place(&shell.faces, None)? {
            Place::Clear => {}
            Place::Within => swallowed.voids.push(id),
            Place::Cut => {
                return Some(Err(format!(
                    "the blend of edge {} would cut into a void inside the solid",
                    wedge.edge
                )));
            }
        }
    }
    Some(Ok(swallowed))
}

/// Where a hole is to the piece a blend takes away.
enum Place {
    Clear,
    Within,
    Cut,
}

/// Takes what a blend swallowed out of `solid`.
pub(super) fn drop_swallowed(model: &mut BRepModel, solid: SolidId, gone: &Swallowed) {
    if let Some(s) = model.solids.get_mut(solid) {
        s.inner_shells.retain(|v| !gone.voids.contains(v));
    }
    for &v in &gone.voids {
        let faces = model.shells.remove(v).map(|s| s.faces).unwrap_or_default();
        for f in faces {
            model.faces.remove(f);
        }
    }
    let shells = shells_of(model, solid);
    for tunnel in &gone.tunnels {
        for &(face, mouth) in &tunnel.mouths {
            if let Some(f) = model.faces.get_mut(face) {
                f.inner_loops.retain(|l| *l != mouth);
            }
            model.loops.remove(mouth);
        }
        for &wall in &tunnel.walls {
            for &s in &shells {
                if let Some(s) = model.shells.get_mut(s) {
                    s.remove_face(wall);
                }
            }
            model.faces.remove(wall);
        }
    }
}

fn shells_of(model: &BRepModel, solid: SolidId) -> Vec<ShellId> {
    let shells = model.solids.get(solid).map(|s| s.all_shells());
    shells.into_iter().flatten().collect()
}

fn faces_of(model: &BRepModel, solid: SolidId) -> Vec<FaceId> {
    let shells = shells_of(model, solid).into_iter();
    let shells = shells.filter_map(|id| model.shells.get(id));
    shells.flat_map(|s| s.faces.iter().copied()).collect()
}

fn faces_at(model: &BRepModel, solid: SolidId, vertex: VertexId) -> Vec<FaceId> {
    let mut faces = faces_of(model, solid);
    faces.retain(|&f| !edges_at(model, f, vertex).is_empty());
    faces
}

/// The edges of `face` that end at `vertex`.
fn edges_at(model: &BRepModel, face: FaceId, vertex: VertexId) -> Vec<EdgeId> {
    let Some(f) = model.faces.get(face) else {
        return Vec::new();
    };
    f.all_loops()
        .into_iter()
        .filter_map(|l| model.loops.get(l))
        .flat_map(|l| l.edges.iter().copied())
        .filter(|&e| {
            model
                .edges
                .get(e)
                .is_some_and(|e| e.start_vertex == vertex || e.end_vertex == vertex)
        })
        .collect()
}

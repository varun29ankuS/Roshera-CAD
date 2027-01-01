//! Two blended edges that run on into one another: no corner at all.
//!
//! Where both edges leave a vertex along one line, and on either side they have
//! one face or two that meet in an edge from there, the ball rolls from the one
//! edge onto the other without stopping. The section the first blend ends in is
//! the section the second starts in: one edge between the two, and the vertex
//! goes. The edge between two faces of one side ends on that section instead.
//!
//! Two faces that meet across the line in an edge that leaves it have one tangent
//! plane there, so nothing else has to be asked of them.

use super::close::{broken, finish, numeric, Work};
use super::cut_end::run_on;
use super::pair::Blend;
use super::rig::angle_tol;
use super::roll::SAME;
use crate::math::Vector3;
use crate::operations::edge_blend_topology::{rewire_edge_vertex, BlendEdgeSurgery};
use crate::operations::{OperationError, OperationResult};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::straight_round;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;

/// The sine of the angle two edges in line may still make, for rounding.
const LINE: f64 = 1e-7;

/// The faces on either side of every edge of a solid that ends at one of a few
/// vertices.
pub(in crate::operations) struct Around {
    faces: HashMap<EdgeId, Vec<FaceId>>,
}

impl Around {
    pub(in crate::operations) fn read(
        model: &BRepModel,
        solid: SolidId,
        at: &dyn Fn(VertexId) -> bool,
    ) -> Self {
        let mut faces: HashMap<EdgeId, Vec<FaceId>> = HashMap::new();
        let shells = model.solids.get(solid).map(|s| s.all_shells());
        let own = shells.iter().flatten().filter_map(|&s| model.shells.get(s));
        for face in own.flat_map(|s| s.faces.iter().copied()) {
            let loops = model.faces.get(face).map(|f| f.all_loops());
            let loops = loops.into_iter().flatten();
            for &e in loops
                .filter_map(|l| model.loops.get(l))
                .flat_map(|l| &l.edges)
            {
                let ends = model.edges.get(e);
                if ends.is_some_and(|e| at(e.start_vertex) || at(e.end_vertex)) {
                    faces.entry(e).or_default().push(face);
                }
            }
        }
        Self { faces }
    }

    /// The two faces an edge lies between, where it is not a seam of one.
    pub(super) fn beside(&self, edge: EdgeId) -> Option<[FaceId; 2]> {
        match self.faces.get(&edge)?[..] {
            [a, b] if a != b => Some([a, b]),
            _ => None,
        }
    }

    /// The edges that end at `vertex`, in id order.
    pub(super) fn ending_at(&self, model: &BRepModel, vertex: VertexId) -> Vec<EdgeId> {
        let ends = |e: &&EdgeId| {
            let e = model.edges.get(**e);
            e.is_some_and(|e| e.start_vertex == vertex || e.end_vertex == vertex)
        };
        let mut found: Vec<EdgeId> = self.faces.keys().filter(ends).copied().collect();
        found.sort_unstable();
        found
    }
}

/// One side of the two edges: the face of each, and the edge between those where
/// they are two.
pub(in crate::operations) struct Side {
    faces: [FaceId; 2],
    border: Option<EdgeId>,
}

impl Side {
    pub(in crate::operations) fn faces(&self) -> [FaceId; 2] {
        self.faces
    }
}

pub(crate) struct Joint {
    vertex: VertexId,
    edges: [EdgeId; 2],
    sides: [Side; 2],
    /// Whether the two edges are in line to rounding, not only nearly.
    smooth: bool,
}

/// Which way `edge` leaves `vertex`.
pub(in crate::operations) fn leaving(
    model: &BRepModel,
    edge: EdgeId,
    vertex: VertexId,
) -> Option<Vector3> {
    let e = model.edges.get(edge).filter(|e| !e.is_loop())?;
    let (t, way) = if e.start_vertex == vertex {
        (0.0, 1.0)
    } else {
        (1.0, -1.0)
    };
    let along = e.tangent_at(t, &model.curves).ok()?.normalize().ok()?;
    Some(along * way)
}

/// Whether the two `edges` leave `vertex` along one line.
pub(in crate::operations) fn in_line(
    model: &BRepModel,
    vertex: VertexId,
    edges: [EdgeId; 2],
) -> bool {
    let [Some(a), Some(b)] = edges.map(|e| leaving(model, e, vertex)) else {
        return false;
    };
    a.dot(&b) < 0.0 && a.cross(&b).magnitude() <= angle_tol()
}

/// The two sides of the `edges` in line at `vertex`, each a face of the first and
/// the one it runs on into along the second; nothing where the solid changes
/// there.
pub(in crate::operations) fn sides_of(
    model: &BRepModel,
    around: &Around,
    vertex: VertexId,
    edges: [EdgeId; 2],
) -> Option<[Side; 2]> {
    let [[p, q], [r, s]] = [around.beside(edges[0])?, around.beside(edges[1])?];
    let there = around.ending_at(model, vertex);
    let others: Vec<(EdgeId, [FaceId; 2])> = there
        .into_iter()
        .filter(|e| !edges.contains(e))
        .map(|e| Some((e, around.beside(e)?)))
        .collect::<Option<_>>()?;
    // Nothing else ends there but the edge between the two faces of a side.
    let side = |faces: [FaceId; 2]| {
        let between = |f: &[FaceId; 2]| f.contains(&faces[0]) && f.contains(&faces[1]);
        let border = others.iter().find(|(_, f)| between(f)).map(|(e, _)| *e);
        (faces[0] == faces[1] || border.is_some()).then_some(Side { faces, border })
    };
    let sides = |one: [FaceId; 2], two: [FaceId; 2]| {
        let sides = [side(one)?, side(two)?];
        let taken = sides.iter().filter(|s| s.border.is_some()).count();
        (taken == others.len()).then_some(sides)
    };
    sides([p, r], [q, s]).or_else(|| sides([p, s], [q, r]))
}

impl Joint {
    /// The joint of the two `edges` in line at `vertex`, or nothing where the
    /// solid, or what is asked for, changes there.
    pub(super) fn of(
        model: &BRepModel,
        around: &Around,
        vertex: VertexId,
        edges: [EdgeId; 2],
        blend: &dyn Fn(EdgeId, VertexId) -> Option<Blend>,
    ) -> Option<Self> {
        let sides = sides_of(model, around, vertex, edges)?;
        let same = |a: f64, b: f64| (a - b).abs() <= SAME * a.max(b);
        let alike = match (blend(edges[0], vertex)?, blend(edges[1], vertex)?) {
            (Blend::Round(a), Blend::Round(b)) => same(a, b),
            (one @ Blend::Bevel { .. }, two @ Blend::Bevel { .. }) => {
                sides
                    .iter()
                    .all(|s| match (one.on(s.faces[0]), two.on(s.faces[1])) {
                        (Some(a), Some(b)) => same(a, b),
                        _ => false,
                    })
            }
            _ => false,
        };
        let [a, b] = edges.map(|e| leaving(model, e, vertex));
        let smooth = a
            .zip(b)
            .is_some_and(|(a, b)| a.cross(&b).magnitude() <= LINE);
        alike.then_some(Self {
            vertex,
            edges,
            sides,
            smooth,
        })
    }

    pub(super) fn vertex(&self) -> VertexId {
        self.vertex
    }

    /// Makes the ends of the two blends one, once both are in.
    pub(crate) fn build(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<()> {
        let mut one = self.end(0, surgeries, blend_of)?;
        let mut two = self.end(1, surgeries, blend_of)?;
        // Whether both sections run from the same side of the line.
        let from = |model: &BRepModel, end: &End| {
            let start = model.edges.get(end.cap).map(|e| e.start_vertex);
            end.feet.iter().position(|&v| Some(v) == start)
        };
        let alike = from(model, &one) == from(model, &two);
        let mut old = vec![self.vertex];
        if self.smooth && one.feet != two.feet {
            // A straight one goes as far as the other does.
            for k in [0, 1] {
                if self.draw(model, k, [&one, &two], surgeries)? {
                    let ends = [one.feet, two.feet];
                    let drawn = if k == 0 { &mut one } else { &mut two };
                    old.extend(drawn.feet);
                    drawn.feet = ends[1 - k];
                    if k == 0 {
                        std::mem::swap(&mut one, &mut two);
                    }
                    break;
                }
            }
        }
        let middle = |cap: EdgeId| {
            let e = model
                .edges
                .get(cap)
                .ok_or_else(|| broken("a blend has lost its end"))?;
            e.evaluate(0.5, &model.curves).map_err(numeric)
        };
        let off = (middle(one.cap)? - middle(two.cap)?).magnitude();
        let drawn = old.len() > 1;
        if one.feet != two.feet || (!drawn && off > model.tolerance.distance()) {
            let [a, b] = self.edges;
            if !self.smooth {
                return Err(OperationError::InvalidGeometry(format!(
                    "edges {a} and {b} meet at a slight angle, too sharp for their blends to run \
                     on into one another and too flat for a corner; make them tangent, or blend \
                     one of them alone"
                )));
            }
            return Err(OperationError::NotImplemented(format!(
                "edge {a} runs on into edge {b}, but their blends end {off:.4} apart: the walls \
                 beside them lean there, and a blend is not carried over such a place yet; blend \
                 one of them alone"
            )));
        }

        // The end of the first is the end of the second too.
        let boundary = model.faces.get(two.face).map(|f| f.outer_loop);
        let boundary = boundary
            .and_then(|l| model.loops.get_mut(l))
            .ok_or_else(|| broken("a blend has no boundary"))?;
        let k = boundary
            .find_edge(two.cap)
            .ok_or_else(|| broken("a blend has lost its end"))?;
        let way = boundary
            .orientations
            .get(k)
            .is_some_and(|&way| way == alike);
        boundary.remove_edge(k);
        boundary.insert_edge(k, one.cap, way);
        model.edges.remove(two.cap);

        for (side, foot) in self.sides.iter().zip(one.feet) {
            let Some(border) = side.border else {
                continue;
            };
            let ends_here = model
                .edges
                .get(border)
                .is_some_and(|e| e.end_vertex == self.vertex);
            rewire_edge_vertex(model, border, self.vertex, foot, ends_here, true)?;
        }
        let beside = self.sides.iter().flat_map(|s| s.faces);
        let mut touched: Vec<FaceId> = beside.chain([one.face, two.face]).collect();
        touched.sort_unstable();
        touched.dedup();
        let feet = one.feet;
        old.retain(|v| !feet.contains(v));
        finish(model, solid, &[], touched, old)
    }

    /// Where the walls lean, a round that goes round one of them ends in another place
    /// than the straight one along the edge before it. Takes the straight round of edge
    /// `k` on, or back, to where the other of the `ends` is; tells whether it was one
    /// and that is on its way.
    fn draw(
        &self,
        model: &mut BRepModel,
        k: usize,
        ends: [&End; 2],
        surgeries: &[BlendEdgeSurgery],
    ) -> OperationResult<bool> {
        let (own, other) = (ends[k], ends[1 - k]);
        let edge = self.edges[k];
        let near = model.tolerance.distance();
        let on = model.faces.get(own.face).map(|f| f.surface_id);
        let on = on.and_then(|s| model.surfaces.get(s));
        let Some((on, axis, radius)) = on.and_then(straight_round) else {
            return Ok(false);
        };
        let s = surgeries.iter().find(|s| s.original_edge == edge);
        let s = s.ok_or_else(|| broken(format!("edge {edge} has no blend to join")))?;
        let borders = if s.face1 == self.sides[0].faces[k] {
            [s.trim1_edge, s.trim2_edge]
        } else {
            [s.trim2_edge, s.trim1_edge]
        };
        let linear = |e: EdgeId| {
            let curve = model.edges.get(e).map(|e| e.curve_id);
            curve
                .and_then(|c| model.curves.get(c))
                .is_some_and(|c| c.is_linear(model.tolerance))
        };
        if !borders.into_iter().all(linear) {
            return Ok(false);
        }
        let cap = model.edges.get(other.cap);
        let cap = cap.ok_or_else(|| broken("a blend has lost its end"))?;
        for i in 0..=8 {
            let p = cap.evaluate(f64::from(i) / 8.0, &model.curves);
            let d = p.map_err(numeric)? - on;
            if ((d - axis * d.dot(&axis)).magnitude() - radius).abs() > near {
                return Ok(false);
            }
        }
        let mut w = Work::new(model, Vector3::ZERO, near);
        let mut moves = Vec::with_capacity(2);
        for ((border, from), to) in borders.into_iter().zip(own.feet).zip(other.feet) {
            let (here, far) = w.span(border, from)?;
            let there = w.model.vertices.get(to).map(|v| Vector3::from(v.position));
            let there = there.ok_or_else(|| broken("a blend has lost its end"))?;
            let (long, left) = (far - here, far - there);
            // On the same line, and something of it left.
            if long.cross(&left).magnitude() > near * long.magnitude() {
                return Ok(false);
            }
            if long.dot(&left) <= near * long.magnitude() {
                return Err(OperationError::InvalidGeometry(format!(
                    "edge {edge} is too short for a blend of {radius}: the one it runs on into \
                     takes all of it"
                )));
            }
            moves.push((border, from, to, there));
        }
        for (border, from, to, there) in moves {
            w.restart(border, from, to, there)?;
        }
        run_on(w.model, own.face)?;
        Ok(true)
    }

    /// How the blend of edge `k` ends here.
    fn end(
        &self,
        k: usize,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<End> {
        let edge = self.edges[k];
        let missing = || broken(format!("edge {edge} has no blend to join"));
        let s = surgeries
            .iter()
            .find(|s| s.original_edge == edge)
            .ok_or_else(missing)?;
        let (cap, on1, on2) = if s.original_v0 == self.vertex {
            (s.cap_v0_edge, s.v_t1_start, s.v_t2_start)
        } else {
            (s.cap_v1_edge, s.v_t1_end, s.v_t2_end)
        };
        let feet = if s.face1 == self.sides[0].faces[k] {
            [on1, on2]
        } else {
            [on2, on1]
        };
        Ok(End {
            face: *blend_of.get(&edge).ok_or_else(missing)?,
            cap,
            feet,
        })
    }
}

/// The end of a blend at a joint: the edge it ends in, and where that stands on
/// each side.
struct End {
    face: FaceId,
    cap: EdgeId,
    feet: [VertexId; 2],
}

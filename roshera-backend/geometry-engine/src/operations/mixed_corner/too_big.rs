//! The edges among those of a call that a ball of its size is too big to roll along:
//! what is made there instead, once the rounds beside them are in.

use super::stepped::Stepped;
use super::swallowed::WallCorner;
use super::{Blend, Take, Unmade};
use crate::operations::edge_blend_topology::BlendEdgeSurgery;
use crate::operations::OperationResult;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;

pub(crate) enum Swallowed {
    /// Along a round wall between two others.
    Wall(Box<WallCorner>),
    /// Across the end of an earlier round.
    Stepped(Box<Stepped>),
}

impl Swallowed {
    /// The plan for `edge`, one of `chosen`, all with the round `radius_of` gives;
    /// `None` where it is no such edge.
    pub(crate) fn of(
        model: &BRepModel,
        solid: SolidId,
        chosen: &[EdgeId],
        edge: EdgeId,
        radius_of: &dyn Fn(EdgeId) -> Option<f64>,
    ) -> Option<Result<Self, Unmade>> {
        if let Some(c) = WallCorner::of(model, solid, chosen, edge, radius_of) {
            return Some(c.map(|c| Self::Wall(Box::new(c))));
        }
        let made = Stepped::of(model, solid, chosen, edge, radius_of)?;
        Some(made.map(|s| Self::Stepped(Box::new(s))))
    }

    /// The plan for `edge`, one of `chosen`, all with the bevel `blend` gives.
    pub(super) fn of_bevel(
        model: &BRepModel,
        solid: SolidId,
        chosen: &[EdgeId],
        edge: EdgeId,
        blend: &dyn Fn(EdgeId) -> Option<Blend>,
    ) -> Option<Result<Self, Unmade>> {
        let made = WallCorner::of_bevel(model, solid, chosen, edge, blend)?;
        Some(made.map(|c| Self::Wall(Box::new(c))))
    }

    /// Whether this one and `other` leave something of a face both take from.
    pub(super) fn clears(&self, other: &Self, near: f64) -> bool {
        match (self, other) {
            (Self::Stepped(a), Self::Stepped(b)) => a.clears(b, near),
            _ => true,
        }
    }

    pub(crate) fn edge(&self) -> EdgeId {
        match self {
            Self::Wall(c) => c.edge(),
            Self::Stepped(s) => s.edge(),
        }
    }

    pub(crate) fn vertices(&self) -> [VertexId; 2] {
        match self {
            Self::Wall(c) => c.vertices(),
            Self::Stepped(s) => s.vertices(),
        }
    }

    /// The two edges beside it.
    pub(super) fn lines(&self) -> [EdgeId; 2] {
        match self {
            Self::Wall(c) => c.lines(),
            Self::Stepped(s) => s.lines(),
        }
    }

    /// How much of `edge` it takes at `vertex`.
    pub(super) fn takes(&self, vertex: VertexId, edge: EdgeId) -> Option<Take> {
        match self {
            Self::Wall(c) => c.takes(vertex, edge),
            Self::Stepped(s) => s.takes(vertex, edge),
        }
    }

    /// Joins the two rounds beside it and returns the piece between them.
    pub(crate) fn build(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<FaceId> {
        match self {
            Self::Wall(c) => c.build(model, solid, surgeries, blend_of),
            Self::Stepped(s) => s.build(model, solid, surgeries, blend_of),
        }
    }
}

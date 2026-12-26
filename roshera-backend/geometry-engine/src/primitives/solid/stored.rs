//! What a solid keeps in its private fields, for the native file: read out in
//! a fixed order, and put back as it was read.

use super::{BlendKind, Feature, HistoryNode, Solid, VertexBlendKindSet};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::vertex::VertexId;
use serde::{Deserialize, Serialize};

/// Which edges, vertices and faces of a solid blends have been put on: what
/// the next blend is judged against. Every list is in order of its ids.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredBlends {
    /// The edges blended.
    pub edges: Vec<(EdgeId, BlendKind)>,
    /// The kinds of blend at a vertex.
    pub vertices: Vec<(VertexId, VertexBlendKindSet)>,
    /// The faces a blend made.
    pub faces: Vec<(FaceId, BlendKind)>,
    /// The corners still to be closed, and how many blends each waits for.
    pub pending_corners: Vec<(VertexId, usize)>,
    /// The rims about each corner still to be closed.
    pub corner_rims: Vec<(VertexId, Vec<(EdgeId, BlendKind)>)>,
}

impl StoredBlends {
    /// Whether no blend was ever put on the solid.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A map's entries in order of their keys.
fn in_order<V: Clone>(map: &std::collections::HashMap<u32, V>) -> Vec<(u32, V)> {
    let mut out: Vec<(u32, V)> = map.iter().map(|(&k, v)| (k, v.clone())).collect();
    out.sort_unstable_by_key(|(k, _)| *k);
    out
}

impl Solid {
    /// The blends put on this solid.
    pub fn stored_blends(&self) -> StoredBlends {
        StoredBlends {
            edges: in_order(&self.blended_edges),
            vertices: in_order(&self.blended_vertices),
            faces: in_order(&self.blend_faces_by_kind),
            pending_corners: in_order(&self.pending_mixed_kind_corners),
            corner_rims: in_order(&self.corner_cap_rim_edges),
        }
    }

    /// Its features in order of their ids.
    pub fn stored_features(&self) -> Vec<Feature> {
        in_order(&self.features.read())
            .into_iter()
            .map(|(_, f)| f)
            .collect()
    }

    /// Put back what [`Self::stored_blends`], [`Self::stored_features`] and
    /// [`Self::get_history`] gave of the solid this one is read from.
    pub fn restore_stored(
        &mut self,
        blends: StoredBlends,
        features: Vec<Feature>,
        history: Vec<HistoryNode>,
    ) {
        self.blended_edges = blends.edges.into_iter().collect();
        self.blended_vertices = blends.vertices.into_iter().collect();
        self.blend_faces_by_kind = blends.faces.into_iter().collect();
        self.pending_mixed_kind_corners = blends.pending_corners.into_iter().collect();
        self.corner_cap_rim_edges = blends.corner_rims.into_iter().collect();
        *self.features.write() = features.into_iter().map(|f| (f.id, f)).collect();
        *self.history.write() = history;
        self.invalidate_cache();
    }
}

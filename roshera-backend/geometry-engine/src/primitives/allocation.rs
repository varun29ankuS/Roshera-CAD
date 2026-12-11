//! Document-stable kernel ids: the allocation cursor.
//!
//! Every topology store hands out ids from its own counter. A kernel id
//! names one entity for the life of a DOCUMENT -- on every branch, through
//! every rebuild -- when two things hold (spec
//! `Roshera-vault/specs/2026-12-11-document-stable-ids.md`):
//!
//! 1. The live model's counters never go back. A rebuilt model (branch
//!    switch, undo/redo, a size edit, boot) is raised to the document's
//!    high-water mark before it becomes live, so an id is never handed out
//!    twice, whichever branch is live.
//! 2. Every recorded operation carries the cursor it started at and the one
//!    it ended at (the [`AllocationFacet`]). Replay restores the start before
//!    re-running the op; the op is deterministic, so it allocates exactly the
//!    ids it recorded -- even when the replayed history is a subset of what
//!    the recording model ran (one branch of several).
//!
//! The cursor covers the six stores whose ids operations reference: vertex,
//! edge, loop, face, shell, solid.

use serde::{Deserialize, Serialize};

/// The next id of each topology store.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AllocationCursor {
    /// Next vertex id.
    pub vertices: u32,
    /// Next edge id.
    pub edges: u32,
    /// Next loop id.
    pub loops: u32,
    /// Next face id.
    pub faces: u32,
    /// Next shell id.
    pub shells: u32,
    /// Next solid id.
    pub solids: u32,
}

impl AllocationCursor {
    /// Componentwise maximum: the cursor past every id either has used.
    #[must_use]
    pub fn max(self, other: Self) -> Self {
        Self {
            vertices: self.vertices.max(other.vertices),
            edges: self.edges.max(other.edges),
            loops: self.loops.max(other.loops),
            faces: self.faces.max(other.faces),
            shells: self.shells.max(other.shells),
            solids: self.solids.max(other.solids),
        }
    }

    /// Whether every counter of `self` is at or below `other`'s: a model at
    /// `self` can be raised to `other` exactly.
    pub fn at_or_below(&self, other: &Self) -> bool {
        self.vertices <= other.vertices
            && self.edges <= other.edges
            && self.loops <= other.loops
            && self.faces <= other.faces
            && self.shells <= other.shells
            && self.solids <= other.solids
    }

    /// The half-open id range `[self, end)` of one store, by its wire kind
    /// (`vertex`, `edge`, `loop`, `face`, `shell`, `solid`): the ids an
    /// operation that ran from `self` to `end` handed out in that store.
    pub fn range_to(&self, end: &Self, kind: &str) -> Option<std::ops::Range<u32>> {
        let (a, b) = match kind {
            "vertex" => (self.vertices, end.vertices),
            "edge" => (self.edges, end.edges),
            "loop" => (self.loops, end.loops),
            "face" => (self.faces, end.faces),
            "shell" => (self.shells, end.shells),
            "solid" => (self.solids, end.solids),
            _ => return None,
        };
        Some(a..b)
    }
}

/// The `alloc` facet a recorded operation carries: the allocation cursor it
/// started at and the one it ended at.
///
/// `start` is the cursor at the operation's model's last allocation
/// boundary: the last record, the last restore from a snapshot, or the last
/// raise. An operation that failed in place and left orphans behind moves
/// the true start past it; a replay then ends at a different cursor than
/// `end`, sees the divergence, and refuses a later reference into the
/// shifted ids rather than binding it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllocationFacet {
    /// The cursor when the operation began.
    pub start: AllocationCursor,
    /// The cursor when it recorded.
    pub end: AllocationCursor,
    /// Whose numbering the cursors count: `None` for the document's own
    /// model, `Some(part)` for a pinned part's model (each part model has its
    /// own counters). A replay restores and checks only cursors in the
    /// numbering of the model it rebuilds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<uuid::Uuid>,
}

impl AllocationFacet {
    /// The facet's name in a record's facet container.
    pub const NAME: &'static str = "alloc";
}

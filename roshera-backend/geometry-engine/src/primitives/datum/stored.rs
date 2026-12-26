//! A model's datums and what hangs on them, for the native file: read out in
//! a fixed order, and put back as they were read.

use super::{Datum, DatumGraph, DatumId, DatumStore};
use dashmap::DashMap;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

/// Every datum, in order of its id, and the next id.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredDatums {
    /// The datums.
    pub datums: Vec<Datum>,
    /// The id the next one gets.
    pub next_id: DatumId,
}

/// What depends on what, every list in order of its first id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredDatumGraph {
    /// The datums that hang on a datum.
    pub datum_to_datums: Vec<(u32, Vec<u32>)>,
    /// The solids placed against a datum.
    pub datum_to_solids: Vec<(u32, Vec<u32>)>,
    /// The datums that hang on a vertex.
    pub vertex_to_datums: Vec<(u32, Vec<u32>)>,
    /// The datums that hang on an edge.
    pub edge_to_datums: Vec<(u32, Vec<u32>)>,
    /// The datums that hang on a face.
    pub face_to_datums: Vec<(u32, Vec<u32>)>,
}

impl DatumStore {
    /// Every datum there is and the next id.
    pub fn stored(&self) -> StoredDatums {
        let mut datums: Vec<Datum> = self.datums.iter().map(|d| d.value().clone()).collect();
        datums.sort_unstable_by_key(|d| d.id);
        StoredDatums {
            datums,
            next_id: *self.next_id.lock(),
        }
    }

    /// The store [`Self::stored`] was read from. The seven every model starts
    /// with are among them, so none is added to the ones a new model has.
    pub fn from_stored(stored: StoredDatums) -> Self {
        let above = stored.datums.iter().map(|d| d.id.saturating_add(1)).max();
        Self {
            next_id: Mutex::new(stored.next_id.max(above.unwrap_or(0))),
            datums: stored.datums.into_iter().map(|d| (d.id, d)).collect(),
        }
    }
}

fn out(map: &DashMap<u32, Vec<u32>>) -> Vec<(u32, Vec<u32>)> {
    let mut all: Vec<_> = map
        .iter()
        .map(|kv| (*kv.key(), kv.value().clone()))
        .collect();
    all.sort_unstable_by_key(|(k, _)| *k);
    all
}

impl DatumGraph {
    /// Everything that hangs on something.
    pub fn stored(&self) -> StoredDatumGraph {
        StoredDatumGraph {
            datum_to_datums: out(&self.datum_to_datums),
            datum_to_solids: out(&self.datum_to_solids),
            vertex_to_datums: out(&self.vertex_to_datums),
            edge_to_datums: out(&self.edge_to_datums),
            face_to_datums: out(&self.face_to_datums),
        }
    }

    /// The graph [`Self::stored`] was read from.
    pub fn from_stored(stored: StoredDatumGraph) -> Self {
        let map = |all: Vec<(u32, Vec<u32>)>| all.into_iter().collect::<DashMap<_, _>>();
        Self {
            datum_to_datums: map(stored.datum_to_datums),
            datum_to_solids: map(stored.datum_to_solids),
            vertex_to_datums: map(stored.vertex_to_datums),
            edge_to_datums: map(stored.edge_to_datums),
            face_to_datums: map(stored.face_to_datums),
        }
    }
}

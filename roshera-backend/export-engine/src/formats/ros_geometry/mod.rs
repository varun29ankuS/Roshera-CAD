//! The GEOM chunk of a native file, version 2: a model bit for bit.
//!
//! A chunk holds the whole of a model -- every curve and surface with all its
//! numbers, the topology under the ids it had, and everything the kernel keeps
//! beside it -- as one MessagePack map ([`rows::ModelRows`]). What it holds
//! comes back the same; what it cannot hold is refused by name when the file
//! is written, and what is not right in a file is refused when it is read.
//!
//! # Versions
//!
//! The version is the chunk's own, in its index entry. Version 1 is what
//! [`super::ros_snapshot::BRepSnapshot`] reads: files are opened by the rules
//! they were written under. Version 2 is the same map with more in it: a kind
//! a version 1 reader knows keeps its name and its fields, so such a reader
//! opens a version 2 file of planes, cylinders and splines as it always did,
//! and refuses one that has a kind it does not know. A field this reader does
//! not know is refused too, so whatever is added later needs version 3.
//!
//! # Adding a kind of curve or surface
//!
//! One variant in [`curve_rows::CurveRow`] or [`surface_rows::SurfaceRow`],
//! one arm each in its `of` and `to_kernel`, and one entry in
//! `tests/support/everything.rs`, which every round trip is proved on. Until
//! then the kind is refused, never drawn as something near it.

pub mod attribute_rows;
mod capture;
pub mod curve_rows;
mod restore;
pub mod rows;
pub mod state_rows;
pub mod surface_rows;

use super::ros_snapshot::BRepSnapshot;
use super::Reading;
use geometry_engine::primitives::topology_builder::BRepModel;
use rows::ModelRows;
use serde::Deserialize;
use shared_types::ExportError;
use uuid::Uuid;

/// Three numbers: a point or a direction.
pub type Num3 = [f64; 3];

/// The version of the GEOM chunk this writes, and the last it reads.
pub const GEOMETRY_VERSION: u32 = 2;

/// How deep one value may stand in another. A blend of blends of
/// surfaces of revolution, and a step's own parameters, stay far under it; a
/// file made to exhaust the reader's stack does not.
const DEEPEST_VALUE: usize = 128;

/// A model as a file holds it, by the rules of the version it was written in.
#[derive(Debug, Clone)]
pub enum RosGeometry {
    /// Version 1.
    Snapshot(Box<BRepSnapshot>),
    /// Version 2.
    Rows(Box<ModelRows>),
}

impl RosGeometry {
    /// The bytes of `model`, or why there are none.
    pub fn encode(model: &BRepModel) -> Result<Vec<u8>, ExportError> {
        let rows = capture::capture(model)?;
        restore::can_be_restored(&rows, model)?;
        let bytes = rmp_serde::to_vec_named(&rows)
            .map_err(|e| refused(format!("geometry not written: {e}")))?;
        // A file that does not open again is no file: whatever the reader
        // refuses is refused now, while the model is still there.
        Self::decode(GEOMETRY_VERSION, &bytes)?
            .to_model(Reading::NOW)
            .map_err(|e| refused(format!("the file would not open again: {e}")))?;
        Ok(bytes)
    }

    /// The model in `bytes`, written in `version`, not yet built.
    pub fn decode(version: u32, bytes: &[u8]) -> Result<Self, ExportError> {
        let unread =
            |e: rmp_serde::decode::Error| refused(format!("the GEOM chunk cannot be read: {e}"));
        let mut from = rmp_serde::Deserializer::from_read_ref(bytes);
        from.set_max_depth(DEEPEST_VALUE);
        match version {
            1 => BRepSnapshot::deserialize(&mut from)
                .map(|s| Self::Snapshot(Box::new(s)))
                .map_err(unread),
            GEOMETRY_VERSION => ModelRows::deserialize(&mut from)
                .map(|r| Self::Rows(Box::new(r)))
                .map_err(unread),
            later => Err(refused(format!(
                "the GEOM chunk is of version {later}; this program reads up to {GEOMETRY_VERSION}"
            ))),
        }
    }

    /// The kernel's model, or why it cannot be built.
    pub fn to_model(&self, by: Reading) -> Result<BRepModel, ExportError> {
        let mut model = match self {
            Self::Snapshot(s) => s.to_model(by),
            Self::Rows(r) => restore::restore(r),
        }?;
        restore::turn_the_twice_turned(&mut model);
        Ok(model)
    }
}

/// A refusal, in words.
pub(crate) fn refused(why: String) -> ExportError {
    ExportError::ExportFailed { reason: why }
}

/// Whether the numbers are the same bits.
fn same(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

/// What a kernel object calls itself.
fn kind_of(thing: &(impl std::fmt::Debug + ?Sized)) -> String {
    let all = format!("{thing:?}");
    let name = all.split(|c: char| !c.is_alphanumeric()).next();
    name.unwrap_or_default().to_string()
}

/// The id a row stands under or names, from the UUID it is written as.
fn uuid_to_id(uuid: &Uuid) -> Result<u32, ExportError> {
    let bytes = uuid.as_bytes();
    let (name, id) = bytes.split_at(8);
    <[u8; 8]>::try_from(id)
        .ok()
        .filter(|_| name == b"ROSHERA\0")
        .and_then(|id| u32::try_from(u64::from_le_bytes(id)).ok())
        .ok_or_else(|| refused(format!("{uuid} names no entity")))
}

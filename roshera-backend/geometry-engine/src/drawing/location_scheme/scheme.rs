//! What is measured from what: the scheme a person or an agent chooses.
//!
//! It names faces by persistent id and holds no coordinate and no value, so it
//! can be recorded with a sheet and still mean the same after the part moves.

use crate::drawing::added_dimension::{parse_pid, pid_hex};
use crate::primitives::persistent_id::PersistentId;
use serde::{Deserialize, Serialize};

/// A face, by its persistent id in hexadecimal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct FaceRef(String);

impl FaceRef {
    pub(crate) fn new(pid: PersistentId) -> Self {
        Self(pid_hex(pid))
    }

    pub(crate) fn pid(&self) -> Option<PersistentId> {
        parse_pid(&self.0)
    }
}

impl std::fmt::Display for FaceRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A direction of the part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    pub(crate) const ALL: [Self; 3] = [Self::X, Self::Y, Self::Z];

    pub(crate) fn index(self) -> usize {
        match self {
            Self::X => 0,
            Self::Y => 1,
            Self::Z => 2,
        }
    }
}

/// A place on one axis that others are measured from, or lie either side of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Place {
    /// The part's lower end: the corner of its box, face or no face.
    PartEnd,
    /// A flat face square to the axis, or the axis of a round one.
    Face(FaceRef),
    /// Midway between two faces: a centre plane.
    Between(FaceRef, FaceRef),
}

/// The centre a polar pattern goes round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Centre {
    /// The axis of this round face.
    Axis(FaceRef),
    /// The middle of the pattern's own members.
    OfMembers,
}

/// What the angles of a polar pattern are measured from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AngleFrom {
    /// The positive direction of an axis of the part.
    Direction(Axis),
    /// A flat face: the way it lies from the centre, as a key slot's floor
    /// does. A round one: the line from the centre to its axis.
    Face(FaceRef),
}

/// How the features of a group are thought of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "how", rename_all = "snake_case")]
pub(crate) enum Measured {
    /// Each from the datum of its axis.
    FromDatum,
    /// Each from the one before it.
    Chain,
    /// One place, one pitch, and a note that the rest are equally spaced.
    /// Counted only when the sheet shows the note.
    EqualChain { shown: bool },
    /// In pairs about a plane or an axis. Counted only when the sheet shows
    /// it: a centre line with the pair either side.
    SymmetricAbout { place: Place, shown: bool },
    /// By a pitch circle and angles. `equal_spacing` is absent when every
    /// member has its own angle; otherwise whether the sheet shows the note.
    Polar {
        centre: Centre,
        angle_from: AngleFrom,
        equal_spacing: Option<bool>,
    },
}

/// A group of features measured one way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FeatureGroup {
    /// What the group is called where it is reported.
    pub(crate) name: String,
    pub(crate) features: Vec<FaceRef>,
    /// The one direction this holds for; absent for all of them. A plate's
    /// holes may be symmetric across it and chained along it: two groups.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) direction: Option<Axis>,
    pub(crate) measured: Measured,
}

/// What a sheet's locations are measured from, and how. A feature no group
/// names is measured from the datum of its axis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LocationScheme {
    /// For X, Y and Z.
    pub(crate) datums: [Place; 3],
    #[serde(default)]
    pub(crate) groups: Vec<FeatureGroup>,
}

impl LocationScheme {
    /// Everything from the corner of the part's box: what every sheet made
    /// before a scheme was recorded does.
    pub(crate) fn from_the_corner() -> Self {
        Self {
            datums: [Place::PartEnd, Place::PartEnd, Place::PartEnd],
            groups: Vec::new(),
        }
    }
}

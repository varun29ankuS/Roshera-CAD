//! What is measured from what: the scheme a person or an agent chooses.
//!
//! It names faces by persistent id and holds no coordinate and no value, so it
//! can be recorded with a sheet and still mean the same after the part moves.
//! A request names the faces the part has now, by number; the record keeps
//! their persistent ids ([`LocationScheme::named_by`]).

use crate::drawing::added_dimension::{parse_pid, pid_hex};
use crate::primitives::persistent_id::PersistentId;
use serde::{Deserialize, Serialize};

/// A face, by its persistent id in hexadecimal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FaceRef(String);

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
pub enum Axis {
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
pub enum Place<F = FaceRef> {
    /// The part's lower end: the corner of its box, face or no face.
    PartEnd,
    /// A flat face square to the axis, or the axis of a round one.
    Face(F),
    /// Midway between two faces: a centre plane.
    Between(F, F),
}

/// The centre a polar pattern goes round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Centre<F = FaceRef> {
    /// The axis of this round face.
    Axis(F),
    /// The middle of the pattern's own members.
    OfMembers,
}

/// What the angles of a polar pattern are measured from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AngleFrom<F = FaceRef> {
    /// The positive direction of an axis of the part.
    Direction(Axis),
    /// A flat face: the way it lies from the centre, as a key slot's floor
    /// does. A round one: the line from the centre to its axis.
    Face(F),
}

/// How the features of a group are thought of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "how", rename_all = "snake_case")]
pub enum Measured<F = FaceRef> {
    /// Each from the datum of its axis.
    FromDatum,
    /// Each from the one before it.
    Chain,
    /// One place and one pitch, counted: "3× 20 (=60)".
    EqualChain,
    /// In pairs about a plane or an axis: a centre line, and the width of
    /// each pair.
    SymmetricAbout { place: Place<F> },
    /// By a pitch circle: one angle and "EQ SP" when they are equally spaced
    /// round the full circle, else an angle each.
    Polar {
        centre: Centre<F>,
        angle_from: AngleFrom<F>,
        equally_spaced: bool,
    },
}

/// A group of features measured one way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureGroup<F = FaceRef> {
    /// What the group is called where it is reported.
    pub name: String,
    pub features: Vec<F>,
    /// The one direction this holds for; absent for all of them. A plate's
    /// holes may be symmetric across it and chained along it: two groups.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<Axis>,
    pub measured: Measured<F>,
}

/// What a sheet's locations are measured from, and how. A feature no group
/// names is measured from the datum of its axis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocationScheme<F = FaceRef> {
    /// For X, Y and Z.
    pub datums: [Place<F>; 3],
    #[serde(default = "Vec::new")]
    pub groups: Vec<FeatureGroup<F>>,
}

impl LocationScheme {
    /// Everything from the corner of the part's box: what every sheet made
    /// before a scheme was recorded does.
    pub fn from_the_corner() -> Self {
        Self {
            datums: [Place::PartEnd, Place::PartEnd, Place::PartEnd],
            groups: Vec::new(),
        }
    }
}

type Name<'a, F, G, E> = dyn FnMut(&F) -> Result<G, E> + 'a;

impl<F> Place<F> {
    fn named_by<G, E>(&self, name: &mut Name<'_, F, G, E>) -> Result<Place<G>, E> {
        Ok(match self {
            Self::PartEnd => Place::PartEnd,
            Self::Face(f) => Place::Face(name(f)?),
            Self::Between(a, b) => Place::Between(name(a)?, name(b)?),
        })
    }
}

impl<F> Measured<F> {
    fn named_by<G, E>(&self, name: &mut Name<'_, F, G, E>) -> Result<Measured<G>, E> {
        Ok(match self {
            Self::FromDatum => Measured::FromDatum,
            Self::Chain => Measured::Chain,
            Self::EqualChain => Measured::EqualChain,
            Self::SymmetricAbout { place } => Measured::SymmetricAbout {
                place: place.named_by(name)?,
            },
            Self::Polar {
                centre,
                angle_from,
                equally_spaced,
            } => Measured::Polar {
                centre: match centre {
                    Centre::Axis(f) => Centre::Axis(name(f)?),
                    Centre::OfMembers => Centre::OfMembers,
                },
                angle_from: match angle_from {
                    AngleFrom::Direction(d) => AngleFrom::Direction(*d),
                    AngleFrom::Face(f) => AngleFrom::Face(name(f)?),
                },
                equally_spaced: *equally_spaced,
            },
        })
    }
}

impl<F> LocationScheme<F> {
    /// The same scheme with every face named another way.
    pub fn named_by<G, E>(
        &self,
        mut name: impl FnMut(&F) -> Result<G, E>,
    ) -> Result<LocationScheme<G>, E> {
        let name: &mut Name<'_, F, G, E> = &mut name;
        let [x, y, z] = &self.datums;
        let datums = [x.named_by(name)?, y.named_by(name)?, z.named_by(name)?];
        let mut groups = Vec::with_capacity(self.groups.len());
        for g in &self.groups {
            let mut features = Vec::with_capacity(g.features.len());
            for f in &g.features {
                features.push(name(f)?);
            }
            groups.push(FeatureGroup {
                name: g.name.clone(),
                features,
                direction: g.direction,
                measured: g.measured.named_by(name)?,
            });
        }
        Ok(LocationScheme { datums, groups })
    }
}

//! Is every feature of the part placed exactly once? The rank calculation.
//!
//! The station graph ([`super::station_graph`]) asks it axis by axis with a
//! union-find, and always from the corner of the part's box. That cannot say
//! two things a drawing says every day: two holes lie EITHER SIDE of a centre
//! line (`a + b = 2c`, three coordinates in one statement), and a hole lies at
//! a radius and an angle (which ties X to Y). Here the same question is a rank.
//!
//! - **Unknowns** ([`verdict::Quantity`]): every station the graph finds, on
//!   each axis; a centre plane or a circle's centre that has no face; for a
//!   member of a polar pattern its radius and its angle ([`pattern`]); the end
//!   radii and the angle of a cone; the lean of a slanted face.
//! - **Rows** ([`verdict::Row`]): a distance `a - b`; a symmetry `a + b - 2c`;
//!   equal spacing `a - 2b + c`, or a gap that is the full turn over the count;
//!   a datum fixes its own coordinate; a radius; an angle. Symmetry and equal
//!   spacing count only when the caller says the sheet SHOWS them, and only
//!   when they are so on the part.
//! - **Rank** ([`rank`]): the coefficients are whole numbers and so is the
//!   elimination. No tolerance decides a pivot.
//! - **Links** ([`verdict::Link`]): a cone's angle, a slant's angle and a hole
//!   off its circle's centre lines are not linear, so no made-up coefficient
//!   goes in the matrix: when enough of a link's quantities are fixed the
//!   others are, as new rows, until nothing changes. One link is followed at a
//!   time. Two links that only fix each other together are therefore reported
//!   free: this errs towards asking for a dimension, never towards "located".
//!
//! What is left in the null space is FREE, and is named with what hangs on it;
//! a row that follows from others is REPEATED, and is named with them. Two
//! features in line share a coordinate, as they do in the station graph, so
//! dimensioning one of them places both.
//!
//! Given a scheme ([`scheme::LocationScheme`]) that leaves features free,
//! [`complete`] adds the rows it lacks, each only if it fixes something new.
//! What the scheme cannot place is listed with the reason.
//!
//! Which two stations a sheet's length joins is decided by the station graph
//! and taken from it: a length it misreads is misread here too. A callout that
//! COUNTS is read for every feature it counts, by the members it names
//! ("4× 3 × 45°") or the row it steps along ("6× 195 (=1170)"). A count made by hand on the sheet
//! ([`super::added_dimension::counted_members`]) is not read: its features are
//! reported free.
//!
//! A round face's outline, or a chamfer's edge, may end where an unrelated
//! feature is. That places a feature for the graph and so it does here, but it
//! repeats nothing, no completed scheme rests on it, and what it alone places
//! is named ([`verdict::Verdict::lined_up`]).

mod complete;
mod part;
mod pattern;
mod rank;
mod scheme;
mod verdict;

#[cfg(test)]
mod compare;
#[cfg(test)]
mod hand_cases;
#[cfg(test)]
mod part_cases;

pub(crate) use complete::Completion;
pub(crate) use part::{Reading, Unread};
pub(crate) use scheme::{
    AngleFrom, Axis, Centre, FaceRef, FeatureGroup, LocationScheme, Measured, Place,
};
pub(crate) use verdict::{Problem, Statement, Verdict};

use super::types::Drawing;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::readable::DimensionRecord;
use thiserror::Error;

/// Why a scheme cannot be read on a part.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum SchemeError {
    #[error("the sheet's part is not in the model, or has no geometry")]
    NoPart,
    #[error("face {face} of the scheme is no longer on the part")]
    Gone { face: FaceRef },
    #[error("face {face} has no one place on {axis} to measure to")]
    NoPlace { face: FaceRef, axis: &'static str },
    #[error("faces {a} and {b} are at one place on {axis}: nothing lies between them")]
    SamePlace {
        a: FaceRef,
        b: FaceRef,
        axis: &'static str,
    },
    #[error(
        "face {face} is no hole or boss along an axis of the part, so it has no radius and angle"
    )]
    NotRound { face: FaceRef },
    #[error("face {face} is measured two ways on {axis}: in \"{}\" and in \"{}\"", .groups[0], .groups[1])]
    TwoWays {
        face: FaceRef,
        axis: &'static str,
        groups: [String; 2],
    },
    #[error("\"{group}\" is symmetric about a place on more than one axis, or on none: name its direction")]
    WhichDirection { group: String },
    #[error("\"{group}\" is no polar pattern: {why}")]
    NoPattern { group: String, why: String },
    #[error("the scheme ties too many features to each other to be worked out exactly")]
    TooLarge,
}

impl From<rank::TooLarge> for SchemeError {
    fn from(_: rank::TooLarge) -> Self {
        Self::TooLarge
    }
}

/// What a sheet's own dimensions fix, seen from `scheme`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SheetLocations {
    pub(crate) problem: Problem,
    /// The sheet's statements: what the verdict's indices count.
    pub(crate) stated: Vec<Statement>,
    pub(crate) unread: Vec<Unread>,
    pub(crate) verdict: Verdict,
}

/// Which of the sheet's statements a completion starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keep {
    /// All of them: only what they leave free is added.
    All,
    /// The sizes, angles and hole depths: every location is stated anew, the
    /// scheme's way.
    Sizes,
}

/// The part in the frame the sheet is drawn in, and the table its counted
/// callouts come from, as the certificate takes them
/// ([`super::sheet_certificate::certify_drawing`]).
fn as_drawn(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
) -> Result<(Option<BRepModel>, Option<Vec<DimensionRecord>>), SchemeError> {
    let framed = match &drawing.drawn_frame {
        Some(frame) => Some(
            super::part_frame::model_in_drawn_frame(model, solid, frame)
                .ok_or(SchemeError::NoPart)?,
        ),
        None => None,
    };
    let counts_something = drawing
        .views
        .iter()
        .flat_map(|v| &v.dimensions)
        .any(|d| d.members.len() > 1);
    let table = counts_something
        .then(|| super::dimensioning::convention_records(framed.as_ref().unwrap_or(model), solid));
    Ok((framed, table))
}

/// The part, its sheet and the scheme as the plain problem.
pub(crate) fn reading(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
    scheme: &LocationScheme,
) -> Result<Reading, SchemeError> {
    let (framed, table) = as_drawn(model, solid, drawing)?;
    let model = framed.as_ref().unwrap_or(model);
    part::read(model, solid, drawing, table.as_deref(), scheme)
}

/// What the dimensions on `drawing` fix, leave free and say twice, measured
/// from the scheme's datums.
pub(crate) fn sheet_locations(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
    scheme: &LocationScheme,
) -> Result<SheetLocations, SchemeError> {
    let read = reading(model, solid, drawing, scheme)?;
    let stated: Vec<Statement> = read.sheet.into_iter().map(|s| s.statement).collect();
    let verdict = verdict::assess(&read.problem, &stated)?;
    Ok(SheetLocations {
        problem: read.problem,
        stated,
        unread: read.unread,
        verdict,
    })
}

/// The statements to add to the sheet so that every feature is placed exactly
/// once, the scheme's way.
pub(crate) fn complete_sheet(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
    scheme: &LocationScheme,
    keep: Keep,
) -> Result<(Problem, Completion), SchemeError> {
    let read = reading(model, solid, drawing, scheme)?;
    let stated: Vec<Statement> = read
        .sheet
        .into_iter()
        .filter(|s| keep == Keep::All || !s.locates)
        .map(|s| s.statement)
        .collect();
    let completion = complete::complete(&read.problem, &stated, &read.plan)?;
    Ok((read.problem, completion))
}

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
//! A sheet carries the scheme it is measured by
//! ([`Drawing::location_scheme`]). [`draw`] restates the part's dimension
//! table that way before the sheet is made from it, and the certificate reads
//! the finished sheet back through the same calculation ([`sheet_places`]). A
//! sheet that carries none is made exactly as before.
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
mod draw;
mod part;
mod pattern;
mod rank;
mod scheme;
mod verdict;

#[cfg(test)]
mod compare;
#[cfg(test)]
mod draw_cases;
#[cfg(test)]
mod hand_cases;
#[cfg(test)]
mod part_cases;

pub use scheme::{AngleFrom, Axis, Centre, FaceRef, FeatureGroup, LocationScheme, Measured, Place};

pub(crate) use draw::{restate, CentrePlane};

use super::added_dimension::{refuse, DimensionRefusal};
use super::dimensioning::PartFeatures;
use super::station_graph::{AxisCompleteness, MissingStations, RedundantCycle, SheetGraph};
use super::types::{Drawing, ProjectionType};
use crate::math::Point3;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::readable::DimensionRecord;
use part::Source;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thiserror::Error;
use verdict::{Problem, Statement, Verdict, AXES};

/// The scheme a sheet is measured by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetScheme {
    pub scheme: LocationScheme,
    /// Why the part cannot take it, when it cannot: a face it names is gone, a
    /// pair is no longer symmetric. The sheet is then measured from the corner
    /// of the part and says so in its certificate; the scheme is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_applied: Option<String>,
    /// Bores called out beside their views, with no row in the hole table,
    /// because the scheme measures them from another place than the table's
    /// origin.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub called_out: Vec<u32>,
}

/// Why a scheme cannot be read on a part.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SchemeError {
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
    /// What a group says of its features is not so on the part.
    #[error("{what}: {why}")]
    NotSo { what: String, why: String },
    /// No sheet can show what a group says.
    #[error("{what} cannot be drawn: {why}")]
    NotDrawn { what: String, why: String },
    #[error("the scheme ties too many features to each other to be worked out exactly")]
    TooLarge,
}

impl From<rank::TooLarge> for SchemeError {
    fn from(_: rank::TooLarge) -> Self {
        Self::TooLarge
    }
}

/// The part in the frame `drawing` is drawn in, as the certificate takes it
/// ([`super::sheet_certificate::certify_drawing`]); `None` when it is drawn
/// where it is.
fn in_frame(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
) -> Result<Option<BRepModel>, SchemeError> {
    drawing
        .drawn_frame
        .as_ref()
        .map(|frame| {
            super::part_frame::model_in_drawn_frame(model, solid, frame).ok_or(SchemeError::NoPart)
        })
        .transpose()
}

/// The table `drawing` was made from, taken again from the part as it is now:
/// stated by the sheet's scheme when it is measured by one. `model` sits in the
/// frame the sheet is drawn in.
pub(crate) fn sheet_records(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
) -> Vec<DimensionRecord> {
    table_by(model, solid, applied(drawing))
}

/// The part's dimension table, its locations stated the way `scheme` says.
pub(crate) fn table_by(
    model: &BRepModel,
    solid: SolidId,
    scheme: Option<&LocationScheme>,
) -> Vec<DimensionRecord> {
    match scheme {
        Some(_) => PartFeatures::find(model, solid, scheme).convention,
        None => super::dimensioning::convention_records(model, solid),
    }
}

/// The scheme `drawing` is measured by: one it carries and could be made with.
pub(crate) fn applied(drawing: &Drawing) -> Option<&LocationScheme> {
    drawing
        .location_scheme
        .as_ref()
        .filter(|s| s.not_applied.is_none())
        .map(|s| &s.scheme)
}

/// Draw the centre lines a scheme needs: each across every view that sees its
/// plane edge on.
pub(crate) fn ink_centre_planes(drawing: &mut Drawing, planes: &[CentrePlane]) {
    for view in &mut drawing.views {
        if view.projection == ProjectionType::Isometric {
            continue;
        }
        let project = |p: [f64; 3]| {
            super::projection::project_point(view.projection, Point3::new(p[0], p[1], p[2]))
        };
        let zero = project([0.0; 3]);
        for plane in planes {
            let mut on = [0.0; 3];
            on[plane.axis] = 1.0;
            let unit = project(on);
            // The way the axis runs in this view, at true length or not at all.
            let u = [unit[0] - zero[0], unit[1] - zero[1]];
            if (u[0].hypot(u[1]) - 1.0).abs() > EDGE_ON {
                continue;
            }
            let foot = [zero[0] + u[0] * plane.at, zero[1] + u[1] * plane.at];
            let across = [-u[1], u[0]];
            let e = &view.extent;
            let corners = [
                [e.min_x, e.min_y],
                [e.max_x, e.min_y],
                [e.max_x, e.max_y],
                [e.min_x, e.max_y],
            ];
            let along =
                corners.map(|c| (c[0] - foot[0]) * across[0] + (c[1] - foot[1]) * across[1]);
            let lo = along.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = along.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let at = |t: f64| [foot[0] + across[0] * t, foot[1] + across[1] * t];
            view.centerlines.push(super::centerlines::Centerline {
                kind: super::centerlines::CENTRE_PLANE.to_string(),
                segments: vec![super::centerlines::extend_segment(
                    at(lo),
                    at(hi),
                    0.0,
                    CENTRE_LINE_BEYOND_MM / view.scale,
                )],
                entities: plane.faces.clone(),
            });
        }
    }
}

/// How far a view may foreshorten an axis and still see a plane square to it
/// edge on.
const EDGE_ON: f64 = 1e-9;

/// How far a centre line runs past the outline, on paper: clear of the section
/// letters beyond it whatever the scale.
const CENTRE_LINE_BEYOND_MM: f64 = 3.0;

/// A scheme as asked for, its faces named by the numbers they have now, checked
/// on the part and on what a sheet can show, and ready to be recorded.
pub fn plan_scheme(
    model: &BRepModel,
    drawing: &Drawing,
    asked: &LocationScheme<u32>,
) -> Result<LocationScheme, DimensionRefusal> {
    let solid = super::authored_view::solid_of(drawing)?;
    let framed = in_frame(model, solid, drawing)
        .map_err(|e| refuse("scheme_not_readable", e.to_string()))?;
    let model = framed.as_ref().unwrap_or(model);
    let on_part = crate::readable::adjacency::attributed_adjacency_graph(model, solid);
    let mut live: Vec<(FaceRef, u32)> = Vec::new();
    let scheme = asked.named_by(|&face| {
        let pid = on_part
            .node(face)
            .and_then(|_| model.face_pid(face))
            .ok_or_else(|| {
                refuse(
                    "no_such_face",
                    format!("face {face} is not a face of the part this sheet is drawn from"),
                )
            })?;
        let named = FaceRef::new(pid);
        live.push((named.clone(), face));
        Ok(named)
    })?;
    let found = PartFeatures::of_part(model, solid);
    match restate(model, solid, &found, &scheme) {
        Ok(_) => Ok(scheme),
        Err(e) => {
            // The person asked by number, and is answered by number.
            let words = live.iter().fold(e.to_string(), |words, (named, face)| {
                words.replace(&named.to_string(), &face.to_string())
            });
            let reason = match e {
                SchemeError::NotDrawn { .. } => "scheme_not_drawable",
                SchemeError::NotSo { .. } => "scheme_not_so",
                _ => "scheme_not_readable",
            };
            Err(refuse(reason, words))
        }
    }
}

/// A face of a scheme as the part has it now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum FaceNow {
    Here(u32),
    /// No longer on the part.
    Gone {
        gone: FaceRef,
    },
}

/// The scheme `drawing` carries, its faces by the numbers they have now.
pub fn scheme_now(model: &BRepModel, drawing: &Drawing) -> Option<LocationScheme<FaceNow>> {
    let scheme = &drawing.location_scheme.as_ref()?.scheme;
    let on_part = super::authored_view::solid_of(drawing)
        .ok()
        .map(|solid| crate::readable::adjacency::attributed_adjacency_graph(model, solid));
    let now = |f: &FaceRef| {
        let live = f
            .pid()
            .and_then(|pid| model.face_by_pid(pid))
            .filter(|&f| on_part.as_ref().is_some_and(|g| g.node(f).is_some()));
        Ok::<_, std::convert::Infallible>(match live {
            Some(f) => FaceNow::Here(f),
            None => FaceNow::Gone { gone: f.clone() },
        })
    };
    match scheme.named_by(now) {
        Ok(s) => Some(s),
        Err(never) => match never {},
    }
}

/// One thing a sheet leaves free, or says twice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaceNote {
    /// "X", "Y" or "Z"; absent for a radius or an angle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<String>,
    /// Which features, by name, and why.
    pub says: String,
}

/// Is every feature of the part placed exactly once by what the sheet shows?
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetPlaces {
    /// The sheet is measured by a scheme somebody chose, not from the corner
    /// of the part.
    pub by_scheme: bool,
    /// Every feature is placed, and none twice.
    pub exactly_once: bool,
    pub still_free: Vec<PlaceNote>,
    pub said_twice: Vec<PlaceNote>,
}

/// A finished sheet read back: what its own ink fixes, leaves free and says
/// twice, seen from the scheme it is measured by. `graph` is its station
/// graph, `table` the table its counted callouts come from, and `model` sits in
/// the frame the sheet is drawn in.
pub(super) fn sheet_places(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
    table: Option<&[DimensionRecord]>,
    graph: &SheetGraph,
) -> Result<(SheetPlaces, [AxisCompleteness; 3]), SchemeError> {
    let corner = LocationScheme::from_the_corner();
    let chosen = applied(drawing);
    let read = read_sheet(
        model,
        solid,
        drawing,
        table,
        graph,
        chosen.unwrap_or(&corner),
    )?;
    let quantities = &read.problem.quantities;
    let letter = |k: Option<usize>| k.and_then(|k| AXES.get(k)).map(|a| a.to_string());
    let v = &read.verdict;
    let mut still_free: Vec<PlaceNote> = v
        .free
        .iter()
        .map(|f| PlaceNote {
            axis: letter(f.axis),
            says: f.words.clone(),
        })
        .collect();
    still_free.extend(v.lined_up.iter().map(|&q| PlaceNote {
        axis: letter(quantities[q].axis),
        says: format!(
            "{} is placed only by an outline that happens to end there",
            read.problem.name(q)
        ),
    }));
    still_free.extend(v.unplaced.iter().map(|u| PlaceNote {
        axis: None,
        says: format!("face {}: {}", u.face, u.why),
    }));
    let axis_of = |statement: usize| {
        let row = read.stated.get(statement)?.rows.first()?;
        quantities.get(row.terms.first()?.0)?.axis
    };
    // A feature named on the sheet by a letter and a number is easier to find
    // than a dimension's id.
    let label = |id: &str| {
        let dims = drawing.views.iter().flat_map(|v| &v.dimensions);
        let found = dims.into_iter().find(|d| d.id == id);
        found.map_or_else(|| id.to_string(), |d| format!("\"{}\"", d.label))
    };
    let said_twice: Vec<PlaceNote> = v
        .repeats
        .iter()
        .map(|r| {
            let mut others: Vec<String> = r
                .with
                .iter()
                .filter_map(|&i| read.stated.get(i))
                .map(|s| label(&s.name))
                .chain(r.through.iter().cloned())
                .collect();
            // The two halves of one hole size it once.
            let mut named = BTreeSet::new();
            others.retain(|o| named.insert(o.clone()));
            let row = read.stated.get(r.statement);
            let places: Vec<&str> = row
                .iter()
                .flat_map(|s| &s.rows)
                .flat_map(|r| &r.terms)
                .map(|t| read.problem.name(t.0))
                .collect();
            PlaceNote {
                axis: letter(axis_of(r.statement)),
                says: format!(
                    "{} ({}) {} given by {}",
                    row.map_or_else(String::new, |s| label(&s.name)),
                    places.join(" to "),
                    if r.wholly {
                        "is already"
                    } else {
                        "is in part already"
                    },
                    others.join(", ")
                ),
            }
        })
        .collect();

    let per_axis = [0, 1, 2].map(|k| {
        let stations = &graph.stations.axes[k].st;
        let zero = graph.stations.axes[k]
            .box_end(super::station_graph::BoxEnd::Min)
            .and_then(|i| stations.get(i))
            .map_or(0.0, |s| s.offset);
        let on = |q: &&usize| quantities[**q].axis == Some(k) && !quantities[**q].faces.is_empty();
        let mut missing = Vec::new();
        for f in &v.free {
            let moving = f.quantities.iter().chain(&f.carries);
            let moving: Vec<usize> = moving.filter(on).copied().collect();
            if moving.is_empty() {
                continue;
            }
            let mut faces: Vec<u32> = moving
                .iter()
                .flat_map(|&q| quantities[q].faces.iter().copied())
                .collect();
            faces.sort_unstable();
            faces.dedup();
            missing.push(MissingStations {
                offsets: moving.iter().map(|&q| quantities[q].at - zero).collect(),
                faces,
            });
        }
        let real = || {
            (0..stations.len())
                .filter(|&i| !stations[i].synthetic)
                .map(|i| read.first[k] + i)
        };
        let redundant = v
            .repeats
            .iter()
            .filter(|r| axis_of(r.statement) == Some(k))
            .map(|r| RedundantCycle {
                dimensions: std::iter::once(&r.statement)
                    .chain(&r.with)
                    .filter_map(|&i| read.stated.get(i))
                    .map(|s| s.name.clone())
                    .collect(),
            })
            .collect();
        AxisCompleteness {
            axis: AXES[k].to_string(),
            stations: real().count(),
            located: real().filter(|&q| v.fixed[q]).count(),
            components: 1 + missing.len(),
            rank: stations.len().saturating_sub(1 + missing.len()),
            missing,
            redundant,
            joins: Vec::new(),
        }
    });
    let places = SheetPlaces {
        by_scheme: chosen.is_some(),
        exactly_once: v.exactly_once(),
        still_free,
        said_twice,
    };
    Ok((places, per_axis))
}

/// What a sheet's own dimensions fix, seen from `scheme`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SheetLocations {
    pub(crate) problem: Problem,
    /// The sheet's statements: what the verdict's indices count.
    pub(crate) stated: Vec<Statement>,
    pub(crate) verdict: Verdict,
    /// Per axis, its first quantity.
    first: [usize; 3],
}

fn read_sheet(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
    table: Option<&[DimensionRecord]>,
    graph: &SheetGraph,
    scheme: &LocationScheme,
) -> Result<SheetLocations, SchemeError> {
    let read = part::read(
        model,
        solid,
        graph,
        &Source::Sheet { drawing, table },
        scheme,
    )?;
    let stated: Vec<Statement> = read.sheet.into_iter().map(|s| s.statement).collect();
    let verdict = verdict::assess(&read.problem, &stated)?;
    Ok(SheetLocations {
        problem: read.problem,
        stated,
        verdict,
        first: read.first,
    })
}

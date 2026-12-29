//! This calculation beside the station graph's, on one sheet.

use super::complete::{complete, Completion};
use super::part::{graph_of, read, About, Source};
use super::verdict::{Problem, Statement, Verdict};
use super::{
    in_frame, read_sheet, sheet_records, LocationScheme, PartFeatures, SchemeError, SheetLocations,
};
use crate::drawing::station_graph::station_completeness_with;
use crate::drawing::types::Drawing;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use std::collections::BTreeSet;

/// Which of the table's statements a completion starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keep {
    /// All of them: only what they leave free is added.
    All,
    /// None, not even a size.
    Nothing,
    /// The sizes, angles and hole depths: every location is stated anew.
    Sizes,
}

/// What the dimensions on `drawing` fix, leave free and say twice, measured
/// from the scheme's datums.
pub(crate) fn sheet_locations(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
    scheme: &LocationScheme,
) -> Result<SheetLocations, SchemeError> {
    let framed = in_frame(model, solid, drawing)?;
    let model = framed.as_ref().unwrap_or(model);
    let table = sheet_records(model, solid, drawing);
    let source = Source::Sheet {
        drawing,
        table: Some(&table),
    };
    let graph = graph_of(model, solid, &source)?;
    read_sheet(model, solid, drawing, Some(&table), &graph, scheme)
}

/// The statements to add so that every feature is placed exactly once, the
/// scheme's way.
pub(crate) fn complete_part(
    model: &BRepModel,
    solid: SolidId,
    scheme: &LocationScheme,
    keep: Keep,
) -> Result<(Problem, Completion), SchemeError> {
    let found = PartFeatures::of_part(model, solid);
    let source = Source::Table {
        records: &found.convention,
        holes: found.holes.as_ref(),
    };
    let graph = graph_of(model, solid, &source)?;
    let read = read(model, solid, &graph, &source, scheme)?;
    let stated: Vec<Statement> = read
        .sheet
        .into_iter()
        .filter(|s| match keep {
            Keep::All => true,
            Keep::Sizes => s.about == About::Size,
            Keep::Nothing => false,
        })
        .map(|s| s.statement)
        .collect();
    let completion = complete(&read.problem, &stated, &read.plan)?;
    Ok((read.problem, completion))
}

type Named = BTreeSet<String>;

/// Where the two answers differ; every list empty when they agree.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Compared {
    pub(crate) stations: usize,
    pub(crate) located: usize,
    /// Repeats both name, by the same dimensions.
    pub(crate) same_repeats: usize,
    /// Placed by the graph and free here, and the other way round.
    pub(crate) only_graph_places: Vec<String>,
    pub(crate) only_rank_places: Vec<String>,
    /// Repeats only the graph names.
    pub(crate) only_graph_repeats: Vec<Named>,
    /// Repeats only the rank names: closed by the sheet's dimensions alone,
    /// and closed through a size or the picture's centre line.
    pub(crate) only_rank_repeats: Vec<Named>,
    pub(crate) through_a_size: Vec<String>,
    /// Faces only one of them says it cannot place.
    pub(crate) uncovered: Vec<u32>,
    /// Angles and leans that no station stands for.
    pub(crate) no_station: Vec<String>,
    pub(crate) not_credited: Vec<String>,
}

fn repeats(v: &Verdict, stated: &SheetLocations, alone: bool) -> Vec<Named> {
    v.repeats
        .iter()
        .filter(|r| r.alone == alone)
        .map(|r| {
            r.with
                .iter()
                .chain([&r.statement])
                .map(|&i| stated.stated[i].name.clone())
                .collect()
        })
        .collect()
}

pub(crate) fn compare(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
) -> Result<Compared, SchemeError> {
    let framed = in_frame(model, solid, drawing)?;
    let here = framed.as_ref().unwrap_or(model);
    let table = sheet_records(here, solid, drawing);
    let graph =
        station_completeness_with(here, solid, drawing, Some(&table)).ok_or(SchemeError::NoPart)?;
    let rank = sheet_locations(model, solid, drawing, &LocationScheme::from_the_corner())?;
    let mut out = Compared::default();
    let quantities = &rank.problem.quantities;
    let mut old: Vec<Named> = Vec::new();
    for (k, axis) in graph.per_axis.iter().enumerate() {
        let missing: Vec<f64> = axis
            .missing
            .iter()
            .flat_map(|m| m.offsets.clone())
            .collect();
        // The stations come first of all quantities, ascending on each axis:
        // the lowest is the box's own end, or lower.
        let on_axis: Vec<usize> = (0..quantities.len())
            .filter(|&q| quantities[q].axis == Some(k) && !quantities[q].faces.is_empty())
            .filter(|&q| quantities[q].required)
            .collect();
        let zero = rank
            .problem
            .given
            .iter()
            .find(|g| g.name == format!("the origin on {}", axis.axis))
            .and_then(|g| g.rows.first())
            .and_then(|r| r.terms.first())
            .map_or(0.0, |t| quantities[t.0].at);
        for q in on_axis {
            let graph_places = !missing.iter().any(|&m| m == quantities[q].at - zero);
            let rank_places = rank.verdict.fixed[q];
            out.stations += 1;
            out.located += usize::from(graph_places && rank_places);
            let name = quantities[q].name.clone();
            match (graph_places, rank_places) {
                (true, false) => out.only_graph_places.push(name),
                (false, true) => out.only_rank_places.push(name),
                _ => {}
            }
        }
        old.extend(
            axis.redundant
                .iter()
                .map(|r| r.dimensions.iter().cloned().collect()),
        );
    }
    let mut new = repeats(&rank.verdict, &rank, true);
    for set in old {
        match new.iter().position(|n| *n == set) {
            Some(i) => {
                new.remove(i);
                out.same_repeats += 1;
            }
            None => out.only_graph_repeats.push(set),
        }
    }
    out.only_rank_repeats = new;
    out.through_a_size = rank
        .verdict
        .repeats
        .iter()
        .filter(|r| !r.alone)
        .map(|r| r.words.clone())
        .collect();
    let mine: BTreeSet<u32> = rank.problem.unplaced.iter().map(|u| u.face).collect();
    let theirs: BTreeSet<u32> = graph.not_covered.iter().copied().collect();
    out.uncovered = mine.symmetric_difference(&theirs).copied().collect();
    out.no_station = rank
        .verdict
        .free
        .iter()
        .filter(|f| f.axis.is_none())
        .map(|f| f.words.clone())
        .collect();
    out.not_credited = rank
        .verdict
        .not_credited
        .iter()
        .map(|n| format!("{}: {}", rank.stated[n.statement].name, n.why))
        .collect();
    out.not_credited.dedup();
    Ok(out)
}

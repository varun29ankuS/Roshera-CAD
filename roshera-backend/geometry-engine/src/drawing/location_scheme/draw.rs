//! The dimension table of a part restated the way a scheme says.
//!
//! A sheet is made from a table of dimensions
//! ([`crate::drawing::dimensioning::convention_records`]), and everything after
//! it -- which view states what, the lanes, the paper, the certificate's list
//! of what is owed -- reads that table. So a scheme is applied here, once: the
//! table keeps its sizes, its overall lengths and its circles of holes, loses
//! every other location, and gains the ones the scheme needs
//! ([`super::complete`]). Each added statement is drawn as one thing:
//!
//! | the scheme says | the sheet shows |
//! |---|---|
//! | a distance | a length; a hole's two offsets from the datums, its row in the hole table |
//! | equal steps | one pitch that counts them, "3× 20 (=60)" |
//! | either side of a place | a centre line there, and the width of the pair |
//! | from the middle of two faces | a centre line there |
//! | round a circle, equally spaced | the holes' callout and the pitch circle the sheet already has |
//!
//! A statement with no such form refuses the whole scheme, by name: a sheet
//! that left it out would look as if it had been followed.

use super::complete::{complete, How, Plan};
use super::part::{graph_of, read, About, Reading, Source};
use super::scheme::{AngleFrom, Centre, FaceRef, LocationScheme, Measured, Place};
use super::verdict::{Says, Statement, AXES};
use super::SchemeError;
use crate::drawing::dimensioning::{
    bore_records, convention_table, most_common_bore_axis, PartFeatures,
};
use crate::drawing::hole_features::HoleFeatures;
use crate::drawing::round_part::RoundPartCallouts;
use crate::drawing::station_graph::{along, LengthFrom, SheetGraph, Station, ALONG, SCHEME_DATUM};
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::readable::adjacency::attributed_adjacency_graph;
use crate::readable::dimensions::feature_dim_pid;
use crate::readable::{DatumDescriptor, DimensionRecord};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// A plane the sheet draws as a centre line.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CentrePlane {
    pub(crate) axis: usize,
    pub(crate) at: f64,
    /// The faces it lies midway between, or the round face whose axis it is.
    pub(crate) faces: Vec<u32>,
}

/// What a sheet is made from, once a scheme is applied.
#[derive(Debug, Clone)]
pub(crate) struct Restated {
    /// The table the hole table is read from.
    pub(crate) drafting: Vec<DimensionRecord>,
    /// The table the views are read from.
    pub(crate) convention: Vec<DimensionRecord>,
    pub(crate) round: Option<RoundPartCallouts>,
    pub(crate) holes: Option<HoleFeatures>,
    /// Bores with no row in the hole table: at least one of their offsets is
    /// not measured from the table's origin.
    pub(crate) called_out: Vec<u32>,
    pub(crate) centre_planes: Vec<CentrePlane>,
}

fn not_drawn(what: &str, why: impl Into<String>) -> SchemeError {
    SchemeError::NotDrawn {
        what: what.to_string(),
        why: why.into(),
    }
}

/// `found` restated the way `scheme` says, or why no sheet can show it.
pub(crate) fn restate(
    model: &BRepModel,
    solid: SolidId,
    found: &PartFeatures,
    scheme: &LocationScheme,
) -> Result<Restated, SchemeError> {
    let on_part = attributed_adjacency_graph(model, solid);
    let face = |f: &FaceRef| -> Result<u32, SchemeError> {
        f.pid()
            .and_then(|pid| model.face_by_pid(pid))
            .filter(|&f| on_part.node(f).is_some())
            .ok_or_else(|| SchemeError::Gone { face: f.clone() })
    };
    // A face that is gone is named before anything it leads to is.
    scheme.named_by(face)?;

    // A circle of holes stays one callout unless a group names its holes some
    // other way.
    let mut round = found.round.clone();
    let mut other_way: HashSet<u32> = HashSet::new();
    for g in &scheme.groups {
        let faces: HashSet<u32> = g.features.iter().map(face).collect::<Result<_, _>>()?;
        match &g.measured {
            Measured::Polar {
                centre,
                angle_from,
                equally_spaced,
            } => {
                let centre = match centre {
                    Centre::Axis(f) => Some(face(f)?),
                    Centre::OfMembers => None,
                };
                on_a_circle_drawn(
                    &g.name,
                    round.as_ref(),
                    &faces,
                    centre,
                    angle_from,
                    *equally_spaced,
                )?;
            }
            _ => other_way.extend(faces),
        }
    }
    let mut table = found.convention.clone();
    if let Some(rp) = &mut round {
        let before = rp.bolt_circles.len();
        rp.bolt_circles
            .retain(|c| !c.holes.iter().flatten().any(|f| other_way.contains(f)));
        if rp.bolt_circles.len() < before {
            table = convention_table(
                model,
                solid,
                found.drafting.clone(),
                Some(rp),
                found.holes.as_ref(),
            );
        }
    }

    let source = Source::Table {
        records: &table,
        holes: found.holes.as_ref(),
    };
    let graph = graph_of(model, solid, &source)?;
    let reading = read(model, solid, &graph, &source, scheme)?;
    let by_id: BTreeMap<&str, &DimensionRecord> =
        table.iter().map(|r| (r.id.as_str(), r)).collect();
    let overall = |id: &str| by_id.get(id).is_some_and(|r| r.kind == "extent");
    let mut kept: Vec<Statement> = Vec::new();
    let mut restated: HashSet<&str> = HashSet::new();
    for s in &reading.sheet {
        if s.about != About::Place || overall(&s.statement.name) {
            kept.push(s.statement.clone());
        } else {
            restated.insert(s.statement.name.as_str());
        }
    }
    let done = complete(&reading.problem, &kept, &reading.plan)?;
    if let Some(c) = done.cannot.iter().find(|c| c.by_its_group) {
        return Err(SchemeError::NotSo {
            what: c.name.clone(),
            why: c.why.clone(),
        });
    }

    let mut pen = Pen {
        model,
        graph: &graph,
        reading: &reading,
        table: &table,
        lengths: Vec::new(),
        out: Vec::new(),
    };
    pen.sort(&done.added)?;
    pen.pitches(&done.added)?;
    let rows = pen.hole_rows(&HoleRows {
        round: round.as_ref(),
        holes: found.holes.as_ref(),
        found,
    });
    pen.draw_lengths()?;
    let drawn = pen.out;

    let mut convention: Vec<DimensionRecord> = table
        .iter()
        .filter(|r| !restated.contains(r.id.as_str()))
        .cloned()
        .collect();
    convention.extend(drawn);
    let mut drafting: Vec<DimensionRecord> = found
        .drafting
        .iter()
        .filter(|r| r.kind != "position" || !r.entities.iter().any(|f| rows.tabled.contains(f)))
        .cloned()
        .collect();
    drafting.extend(rows.offsets);
    let centre_planes = centre_planes(&reading, scheme);
    Ok(Restated {
        drafting,
        convention,
        round,
        holes: found.holes.clone(),
        called_out: rows.called_out,
        centre_planes,
    })
}

/// A polar group is drawn when it is a circle of holes the sheet calls out.
fn on_a_circle_drawn(
    group: &str,
    round: Option<&RoundPartCallouts>,
    faces: &HashSet<u32>,
    centre: Option<u32>,
    angle_from: &AngleFrom,
    equally_spaced: bool,
) -> Result<(), SchemeError> {
    if !equally_spaced {
        return Err(not_drawn(
            group,
            "the sheet cannot yet print an angle for each hole; only holes equally spaced round \
             the full circle are drawn, as one callout",
        ));
    }
    let circle = round.and_then(|rp| {
        let c = rp.bolt_circles.iter().find(|c| {
            let every_hole = c.holes.iter().all(|h| h.iter().any(|f| faces.contains(f)));
            let of_circle =
                |f: &u32| c.stack_faces.contains(f) || c.holes.iter().flatten().any(|h| h == f);
            every_hole && faces.iter().all(of_circle)
        })?;
        Some((rp, c))
    });
    let Some((rp, _)) = circle else {
        return Err(not_drawn(
            group,
            "a pitch circle is drawn for a full circle of equal, equally spaced holes round the \
             axis of a round part, every hole of it in the group; these are not one",
        ));
    };
    if centre.is_some_and(|f| !rp.coaxial_faces.contains(&f) && !rp.coaxial_cone_faces.contains(&f))
    {
        return Err(not_drawn(
            group,
            "its pitch circle goes round the part's own axis, not round the face named",
        ));
    }
    let printed = AXES
        .iter()
        .zip(rp.ref_dir)
        .find(|(_, v)| *v > 1.0 - ALONG)
        .map_or("a direction of its own", |(a, _)| *a);
    match angle_from {
        AngleFrom::Direction(d) if rp.ref_dir[d.index()] > 1.0 - ALONG => Ok(()),
        _ => Err(not_drawn(
            group,
            format!(
                "the callout prints its first hole's angle from {printed}: measure the angles \
                 from there"
            ),
        )),
    }
}

/// The centre lines a scheme needs: every middle something is measured from,
/// and every place a pair lies either side of.
fn centre_planes(reading: &Reading, scheme: &LocationScheme) -> Vec<CentrePlane> {
    let Plan {
        origin,
        centred,
        groups,
    } = &reading.plan;
    let quantity = |q: usize| reading.problem.quantities.get(q);
    let mut out: Vec<CentrePlane> = Vec::new();
    let mut add = |q: usize, faces: Vec<u32>| {
        let Some((axis, at)) = quantity(q).and_then(|q| Some((q.axis?, q.at))) else {
            return;
        };
        let tol = reading.problem.length_tol;
        if !out
            .iter()
            .any(|c| c.axis == axis && (c.at - at).abs() <= tol)
        {
            out.push(CentrePlane { axis, at, faces });
        }
    };
    for (k, datum) in scheme.datums.iter().enumerate() {
        if matches!(datum, Place::Between(..)) {
            let of = |q: usize| quantity(q).and_then(|q| q.faces.first().copied());
            let faces = centred[k].map_or(Vec::new(), |(a, b)| {
                [of(a), of(b)].into_iter().flatten().collect()
            });
            add(origin[k], faces);
        }
    }
    for g in groups {
        if let How::Symmetric { about, .. } = g.how {
            add(
                about,
                quantity(about).map_or(Vec::new(), |q| q.faces.clone()),
            );
        }
    }
    out
}

/// What decides which bores get a row in the hole table.
struct HoleRows<'a> {
    round: Option<&'a RoundPartCallouts>,
    holes: Option<&'a HoleFeatures>,
    found: &'a PartFeatures,
}

#[derive(Default)]
struct Rows {
    tabled: HashSet<u32>,
    called_out: Vec<u32>,
    offsets: Vec<DimensionRecord>,
}

/// Turns the added statements into rows of the table.
struct Pen<'a> {
    model: &'a BRepModel,
    graph: &'a SheetGraph,
    reading: &'a Reading,
    table: &'a [DimensionRecord],
    /// The distances still to be drawn: to, from.
    lengths: Vec<(usize, usize)>,
    out: Vec<DimensionRecord>,
}

impl Pen<'_> {
    fn name(&self, q: usize) -> &str {
        self.reading.problem.name(q)
    }

    fn at(&self, q: usize) -> f64 {
        self.reading.problem.quantities.get(q).map_or(0.0, |q| q.at)
    }

    /// The station a quantity is, with its axis.
    fn station(&self, q: usize) -> Option<(usize, usize, &Station)> {
        let k = self.reading.problem.quantities.get(q)?.axis?;
        let i = q.checked_sub(self.reading.first[k])?;
        Some((k, i, self.graph.stations.axes[k].st.get(i)?))
    }

    fn id(&self) -> String {
        format!("sc{}", self.out.len())
    }

    /// The distances among the added statements. A symmetry is drawn by its
    /// centre line, a pitch by [`Self::pitches`]; the size of a cone's end and
    /// a slant's angle belong to no scheme, and the certificate names them.
    fn sort(&mut self, added: &[Statement]) -> Result<(), SchemeError> {
        for s in added {
            for row in &s.rows {
                match (row.says, row.terms.as_slice()) {
                    (Says::Distance, &[(to, 1), (from, -1)]) => self.lengths.push((to, from)),
                    (Says::Symmetry | Says::Size, _) => {}
                    (Says::EqualSpacing, terms) if terms.len() == 3 => {}
                    (Says::Angle, &[(q, _)]) if self.reading.problem.is_lean(q) => {}
                    _ => return Err(not_drawn(&s.name, "the sheet has no form for it yet")),
                }
            }
        }
        Ok(())
    }

    /// One counted pitch for every group in equal steps.
    fn pitches(&mut self, added: &[Statement]) -> Result<(), SchemeError> {
        let groups = &self.reading.plan.groups;
        for g in groups
            .iter()
            .filter(|g| matches!(g.how, How::EqualChain { .. }))
        {
            for k in 0..AXES.len() {
                let mut run: Vec<usize> = g
                    .targets
                    .iter()
                    .copied()
                    .filter(|&q| self.reading.problem.quantities[q].axis == Some(k))
                    .collect();
                run.sort_by(|&a, &b| self.at(a).total_cmp(&self.at(b)));
                run.dedup();
                let [first, second, _, ..] = run[..] else {
                    continue; // One place, or one length between two.
                };
                let steps = run.len() - 1;
                let all_equal = added
                    .iter()
                    .filter(|s| s.rows.iter().all(|r| r.says == Says::EqualSpacing))
                    .any(|s| {
                        s.rows.len() == steps - 1
                            && s.rows
                                .iter()
                                .flat_map(|r| &r.terms)
                                .all(|(q, _)| run.contains(q))
                    });
                let pitch = self.lengths.iter().position(|&l| l == (second, first));
                let (Some(pitch), true) = (pitch, all_equal) else {
                    return Err(not_drawn(
                        &g.name,
                        format!(
                            "one of its places on {} is already given by another dimension, so a \
                             pitch for all of them would say it twice: leave that one out",
                            AXES[k]
                        ),
                    ));
                };
                self.lengths.remove(pitch);
                let record = self.pitch(&g.name, k, &run)?;
                self.out.push(record);
            }
        }
        Ok(())
    }

    fn pitch(&self, group: &str, k: usize, run: &[usize]) -> Result<DimensionRecord, SchemeError> {
        let mut faces = Vec::with_capacity(run.len());
        for &q in run {
            let face = self.station(q).and_then(|s| s.2.named_face());
            faces.push(face.ok_or_else(|| {
                not_drawn(
                    group,
                    format!("a pitch cannot run to {}: it is no face", self.name(q)),
                )
            })?);
        }
        let step = self.at(run[1]) - self.at(run[0]);
        let steps = run.len() - 1;
        let unit = self.model.document_unit();
        let number = |v: f64| unit.format_len_bare(v);
        // Drawn over its first step, as the pitch of a pattern is.
        let ends = [0, 1].map(|i| self.graph.stations.part.middle_of(faces[i]));
        let [Some(a), Some(b)] = ends else {
            return Err(not_drawn(group, "a face of it has no edge to measure to"));
        };
        let mut anchor = [0, 1, 2].map(|i| 0.5 * (a[i] + b[i]));
        anchor[k] = 0.5 * (self.at(run[0]) + self.at(run[1]));
        let mut direction = [0.0; 3];
        direction[k] = 1.0;
        let mut origin = anchor;
        origin[k] = self.at(run[0]);
        Ok(DimensionRecord {
            id: self.id(),
            kind: "pitch".to_string(),
            value: step,
            unit: unit.suffix().to_string(),
            label: format!(
                "{}{} (={})",
                crate::drawing::dimensioning::count_prefix(steps),
                number(step),
                number(step * steps as f64)
            ),
            pid: self.pid(&faces, "pitch", k),
            axis: self.axis_of(faces[0]),
            entities: faces,
            anchor,
            direction,
            datum: Some(DatumDescriptor {
                kind: SCHEME_DATUM.to_string(),
                name: self.name(run[0]).to_string(),
                origin,
            }),
        })
    }

    fn pid(&self, faces: &[u32], what: &str, k: usize) -> Option<String> {
        let kind = format!("{SCHEME_DATUM}_{what}_{}", AXES[k].to_lowercase());
        feature_dim_pid(self.model, faces, &kind)
    }

    /// The way a round face runs, when it runs along the part.
    fn axis_of(&self, face: u32) -> Option<[f64; 3]> {
        let k = *self.graph.stations.cylinder_axis.get(&face)?;
        let mut axis = [0.0; 3];
        axis[k] = 1.0;
        Some(axis)
    }

    /// The hole-table rows: a bore both of whose offsets are measured straight
    /// from the datums. Their distances are then not drawn beside the view.
    fn hole_rows(&mut self, by: &HoleRows) -> Rows {
        let mut rows = Rows::default();
        let bores = bore_records(&by.found.drafting, &by.found.bore_faces, by.holes);
        let table_axis = most_common_bore_axis(&bores);
        let mut called: HashSet<u32> = by
            .round
            .map(RoundPartCallouts::callout_faces)
            .unwrap_or_default();
        called.extend(
            by.holes
                .map(HoleFeatures::callout_faces)
                .unwrap_or_default(),
        );
        let mut in_table: BTreeSet<(usize, usize)> = BTreeSet::new();
        for d in bores.iter().filter(|d| d.kind == "diameter") {
            let runs = d.axis.and_then(|a| along(a, ALONG));
            if d.entities.is_empty()
                || runs != Some(table_axis)
                || d.entities.iter().any(|f| called.contains(f))
            {
                continue;
            }
            let mut offsets: Vec<(usize, usize, usize)> = Vec::new();
            for k in (0..AXES.len()).filter(|&k| k != table_axis) {
                let st = &self.graph.stations.axes[k].st;
                let own = |s: &Station| d.entities.iter().any(|f| s.centres.contains(f));
                let Some(i) = st.iter().position(own) else {
                    continue;
                };
                let q = self.reading.first[k] + i;
                let origin = self.reading.plan.origin[k];
                if q == origin || self.lengths.contains(&(q, origin)) {
                    offsets.push((k, q, origin));
                }
            }
            if offsets.len() < AXES.len() - 1 {
                rows.called_out.extend(d.entities.iter().copied());
                continue;
            }
            rows.tabled.extend(d.entities.iter().copied());
            in_table.extend(offsets.iter().map(|&(_, q, origin)| (q, origin)));
            rows.offsets.extend(self.offsets(d, table_axis, &offsets));
        }
        rows.called_out.sort_unstable();
        self.lengths.retain(|l| !in_table.contains(l));
        rows
    }

    /// The two offsets of a hole-table row: signed, along the part's axes,
    /// from the scheme's origin.
    fn offsets(
        &self,
        bore: &DimensionRecord,
        table_axis: usize,
        from: &[(usize, usize, usize)],
    ) -> Vec<DimensionRecord> {
        let mut centre = [0.0; 3];
        let mut origin = [0.0; 3];
        centre[table_axis] = bore.anchor[table_axis];
        origin[table_axis] = bore.anchor[table_axis];
        for &(k, q, o) in from {
            centre[k] = self.at(q);
            origin[k] = self.at(o);
        }
        let unit = self.model.document_unit();
        from.iter()
            .map(|&(k, q, o)| {
                let value = if q == o { 0.0 } else { centre[k] - origin[k] };
                let mut direction = [0.0; 3];
                direction[k] = 1.0;
                let mut anchor = centre;
                anchor[k] = 0.5 * (centre[k] + origin[k]);
                DimensionRecord {
                    id: format!("{}_{}", bore.id, AXES[k].to_lowercase()),
                    kind: "position".to_string(),
                    value,
                    unit: unit.suffix().to_string(),
                    label: format!("{} {}", AXES[k], unit.format_len_bare(value)),
                    entities: bore.entities.clone(),
                    anchor,
                    direction,
                    axis: bore.axis,
                    pid: self.pid(&bore.entities, "position", k),
                    datum: Some(DatumDescriptor {
                        kind: SCHEME_DATUM.to_string(),
                        name: from
                            .iter()
                            .map(|f| self.name(f.2))
                            .collect::<Vec<_>>()
                            .join(" and "),
                        origin,
                    }),
                }
            })
            .collect()
    }

    /// A length for every distance left. One the table already states between
    /// the same two places stays as the table has it, with its identity and so
    /// with whatever was written on it.
    fn draw_lengths(&mut self) -> Result<(), SchemeError> {
        for (to, from) in std::mem::take(&mut self.lengths) {
            let record = self
                .already_in_table(to, from)
                .or_else(|| self.length(to, from))
                .or_else(|| self.length(from, to))
                .ok_or_else(|| {
                    not_drawn(
                        self.name(to),
                        format!(
                            "no dimension line can run from {} to it: name another face",
                            self.name(from)
                        ),
                    )
                })?;
            self.out.push(record);
        }
        Ok(())
    }

    fn already_in_table(&self, to: usize, from: usize) -> Option<DimensionRecord> {
        let (k, a, _) = self.station(to)?;
        let (_, b, _) = self.station(from)?;
        let edges = self.graph.edges[k].iter().filter(|e| e.stated);
        edges
            .filter(|e| (e.a, e.b) == (a, b) || (e.a, e.b) == (b, a))
            .filter_map(|e| self.table.iter().find(|r| r.id == e.source))
            .find(|r| matches!(r.kind.as_str(), "length" | "position" | "location"))
            .cloned()
    }

    fn length(&self, to: usize, from: usize) -> Option<DimensionRecord> {
        let (k, target, station) = self.station(to)?;
        let start = self.station(from).map(|s| s.2);
        let from = LengthFrom {
            at: self.at(from),
            face: start.and_then(Station::named_face),
            kind: SCHEME_DATUM,
            name: self.name(from).to_string(),
        };
        let unit = self.model.document_unit();
        let (mut record, _) = self
            .graph
            .stations
            .length_to(k, target, from, self.id(), unit)?;
        // A place with no face of its own is named by what it is.
        let what = match start {
            Some(s) if s.named_face().is_some() => "length",
            Some(_) => "length_from_end",
            None => "length_from_middle",
        };
        record.pid = self.pid(&record.entities, what, k);
        // To or from a hole's axis: a location, stated where the hole is round.
        let hole = [Some(station), start]
            .into_iter()
            .flatten()
            .filter(|s| s.planes.is_empty())
            .find_map(|s| s.centres.iter().find_map(|&f| self.axis_of(f)));
        if hole.is_some() {
            record.kind = "location".to_string();
            record.axis = hole;
        }
        Some(record)
    }
}

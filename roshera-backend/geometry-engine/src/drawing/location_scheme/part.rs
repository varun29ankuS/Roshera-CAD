//! From a part and its sheet to the plain problem: which quantities there
//! are, what each sheet dimension says about them, and what the scheme names.
//!
//! Which stations a part has, and which two a dimension joins, is read off the
//! station graph ([`crate::drawing::station_graph`]), so this module and the
//! sheet's certificate can only differ in what they conclude from it.

use super::complete::{equal_spacing_rows, Group, How, Plan, Polar};
use super::pattern::{add_members, Member, Round};
use super::scheme::{AngleFrom, Axis, Centre, FaceRef, LocationScheme, Measured, Place};
use super::verdict::{
    number, Basis, Kind, Link, Problem, Quantity, Row, Says, Statement, Unplaced, AXES,
};
use super::SchemeError;
use crate::drawing::dimensioning::{record_identity, Dimension2d};
use crate::drawing::hole_features::HoleFeatures;
use crate::drawing::station_graph::{
    along, centre_planes_drawn, is_reference_label, sheet_graph, states_on_sheet, table_graph,
    view_span, BoxEnd, CentrePlaneInk, FaceRole, SheetGraph, Station, ALONG,
};
use crate::drawing::types::Drawing;
use crate::drawing::{round_part, slants};
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::readable::adjacency::{
    attributed_adjacency_graph, AttributedAdjacencyGraph, FaceGeometry,
};
use crate::readable::DimensionRecord;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// What a statement is about, for a new scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum About {
    /// A size, an angle or a hole's depth: any scheme keeps it.
    Size,
    /// A length, a pitch or a table row: stated anew.
    Place,
    /// A circle of holes, and its holes' spacing.
    Circle,
}

/// A sheet's statement.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OnSheet {
    pub(crate) statement: Statement,
    pub(crate) about: About,
}

/// A dimension that could not be read as a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unread {
    pub(crate) dimension: String,
    pub(crate) why: String,
}

/// A part, its sheet and a scheme, as plain data.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reading {
    pub(crate) problem: Problem,
    pub(crate) sheet: Vec<OnSheet>,
    pub(crate) unread: Vec<Unread>,
    pub(crate) plan: Plan,
    /// Per axis, its first quantity: the stations of the graph follow in
    /// their order.
    pub(crate) first: [usize; 3],
}

/// A hole or another member of a polar pattern, by its axis.
struct Round3 {
    face: u32,
    axis: usize,
    at: [f64; 3],
}

/// A size the sheet prints, on every face it speaks for: a counted callout
/// ("4× 3 × 45°") holds for each feature it counts, not only for the one its
/// leader points at.
struct Said {
    id: String,
    kind: String,
    value: f64,
    faces: BTreeSet<u32>,
}

/// A dimension of a sheet, or a row of the table a sheet is made from.
struct Dim<'a> {
    id: &'a str,
    kind: &'a str,
    label: &'a str,
    value: f64,
    faces: &'a [u32],
    members: &'a [String],
}

/// Where the statements come from.
pub(crate) enum Source<'a> {
    /// A finished sheet: what it does not show does not count. `table` gives
    /// the features its counted callouts name.
    Sheet {
        drawing: &'a Drawing,
        table: Option<&'a [DimensionRecord]>,
    },
    /// The dimension table a sheet will be made from, which shows what a
    /// scheme says.
    Table {
        records: &'a [DimensionRecord],
        holes: Option<&'a HoleFeatures>,
    },
}

/// The angles, chamfers and diameters among `dims`, the counted ones looked up
/// in the dimension table.
fn said(dims: &[Dim], table: Option<&[DimensionRecord]>) -> Vec<Said> {
    let counted: BTreeMap<String, &DimensionRecord> = table
        .unwrap_or_default()
        .iter()
        .map(|r| (record_identity(r), r))
        .collect();
    dims.iter()
        .filter(|d| matches!(d.kind, "angle" | "chamfer" | "diameter"))
        .map(|d| Said {
            id: d.id.to_string(),
            kind: d.kind.to_string(),
            value: d.value.abs(),
            faces: d
                .members
                .iter()
                .filter_map(|m| counted.get(m))
                .flat_map(|r| r.entities.iter())
                .chain(d.faces)
                .copied()
                .collect(),
        })
        .collect()
}

struct Reader<'a> {
    model: &'a BRepModel,
    aag: AttributedAdjacencyGraph,
    graph: &'a SheetGraph,
    /// The first quantity of each axis: its stations follow in their order.
    first: [usize; 3],
    problem: Problem,
    /// Per centre, the members laid out round it: a hole keeps one radius and
    /// one angle, whoever speaks of it.
    members: Vec<([usize; 2], [f64; 2], (usize, usize))>,
    said: Vec<Said>,
    /// Per station that is an outline and nothing else, the axis it is the
    /// outline of ([`Reader::is_outline_of`]).
    outlines: BTreeMap<usize, usize>,
    /// The middles something is measured from: places of their own, whatever
    /// outline happens to end there.
    middles: BTreeSet<usize>,
    /// The centre lines the sheet draws; `None` for a table, which draws the
    /// ones its scheme needs.
    ink: Option<Vec<CentrePlaneInk>>,
}

fn list(faces: &BTreeSet<u32>) -> String {
    let ids: Vec<String> = faces.iter().map(u32::to_string).collect();
    format!(
        "face{} {}",
        if ids.len() == 1 { "" } else { "s" },
        ids.join(", ")
    )
}

fn kind_of(s: &Station) -> Kind {
    if !s.planes.is_empty() {
        Kind::Plane
    } else if !s.centres.is_empty() {
        Kind::Axis
    } else if !s.rims.is_empty() {
        Kind::Rim
    } else if !s.slant_ends.is_empty() {
        Kind::SlantEnd
    } else if s.synthetic {
        Kind::PartEnd
    } else {
        Kind::Outline
    }
}

/// What a station is called: the face, hole or edge it places.
fn station_name(s: &Station, holes: &BTreeMap<u32, String>) -> String {
    match kind_of(s) {
        Kind::Plane => list(&s.planes),
        Kind::Axis => match s.centres.iter().find_map(|f| holes.get(f)) {
            Some(hole) if s.centres.iter().all(|f| holes.get(f) == Some(hole)) => {
                format!("the {hole} hole ({})", list(&s.centres))
            }
            Some(hole) => format!(
                "the axis of the {hole} hole and whatever else is centred there ({})",
                list(&s.centres)
            ),
            None => format!("the axis of {}", list(&s.centres)),
        },
        Kind::Rim => {
            let faces = s.rims.iter().flat_map(|r| [r.0, r.1]).collect();
            format!("the circle where {} meet", list(&faces))
        }
        Kind::SlantEnd => {
            let faces = s.slant_ends.iter().flat_map(|e| [e.0, e.1]).collect();
            format!("the edge where {} meet", list(&faces))
        }
        Kind::PartEnd => "the end of the part".to_string(),
        _ => format!("the outline of {}", list(&s.faces)),
    }
}

/// The graph of a finished sheet, or of the table one is made from. `model`
/// sits in the frame the sheet is drawn in.
pub(crate) fn graph_of(
    model: &BRepModel,
    solid: SolidId,
    from: &Source,
) -> Result<SheetGraph, SchemeError> {
    match *from {
        Source::Sheet { drawing, table } => sheet_graph(model, solid, drawing, table),
        Source::Table { records, holes } => table_graph(model, solid, records, holes),
    }
    .ok_or(SchemeError::NoPart)
}

/// The part, its statements ([`graph_of`]) and the scheme read together.
pub(crate) fn read(
    model: &BRepModel,
    solid: SolidId,
    graph: &SheetGraph,
    from: &Source,
    scheme: &LocationScheme,
) -> Result<Reading, SchemeError> {
    let features = match *from {
        Source::Sheet { drawing, .. } => drawing.hole_features.as_ref(),
        Source::Table { holes, .. } => holes,
    };
    let holes: BTreeMap<u32, String> = features
        .iter()
        .flat_map(|h| h.stacks.iter())
        .flat_map(|s| s.faces().into_iter().map(|f| (f, s.drill_label.clone())))
        .collect();
    let mut problem = Problem {
        length_tol: slants::FAR_END_TOL_MM,
        angle_tol: round_part::ANGLE_TOL_DEG,
        ..Problem::default()
    };
    let mut first = [0; 3];
    for (k, axis) in graph.stations.axes.iter().enumerate() {
        first[k] = problem.quantities.len();
        let zero = axis.box_end(BoxEnd::Min).map_or(0.0, |i| axis.st[i].offset);
        for s in &axis.st {
            problem.quantities.push(Quantity {
                kind: kind_of(s),
                axis: Some(k),
                at: s.offset,
                name: format!(
                    "{} at {} {}",
                    station_name(s, &holes),
                    AXES[k],
                    number(s.offset - zero)
                ),
                faces: s.faces.iter().copied().collect(),
                required: !s.synthetic,
                serves: Vec::new(),
            });
        }
    }
    let dims = match *from {
        Source::Sheet { drawing, .. } => printed(drawing),
        Source::Table { records, .. } => records.iter().map(Dim::of_record).collect(),
    };
    let (said, ink) = match *from {
        Source::Sheet { drawing, table } => {
            (said(&dims, table), Some(centre_planes_drawn(drawing)))
        }
        Source::Table { .. } => (said(&dims, None), None),
    };
    let mut reader = Reader {
        model,
        aag: attributed_adjacency_graph(model, solid),
        graph,
        first,
        problem,
        members: Vec::new(),
        said,
        outlines: BTreeMap::new(),
        middles: BTreeSet::new(),
        ink,
    };
    // The scheme before the sheet: a pattern both speak of takes its angles
    // from where the scheme says.
    let plan = reader.plan(scheme)?;
    let mut unread: Vec<Unread> = graph
        .unresolved
        .iter()
        .map(|u| Unread {
            dimension: u.dimension.clone(),
            why: u.why.clone(),
        })
        .collect();
    reader.sizes();
    let mut sheet = reader.lengths(&dims, &mut unread);
    sheet.extend(reader.to_centre_lines(&mut unread));
    if let Source::Sheet { drawing, .. } = *from {
        sheet.extend(reader.symmetries(drawing, &plan));
    }
    sheet.extend(reader.cones());
    sheet.extend(reader.slants());
    reader.turned_chamfers();
    reader.cannot_place();
    Ok(Reading {
        problem: reader.problem,
        sheet,
        unread,
        plan,
        first,
    })
}

impl<'a> Dim<'a> {
    fn of_record(r: &'a DimensionRecord) -> Self {
        Self {
            id: &r.id,
            kind: &r.kind,
            label: &r.label,
            value: r.value,
            faces: &r.entities,
            members: &[],
        }
    }
}

/// Does the sheet state it, as itself and not as a reference?
fn is_stated(drawing: &Drawing, d: &Dimension2d) -> bool {
    states_on_sheet(drawing, d) && !is_reference_label(&d.label)
}

/// The dimensions the sheet states, each once.
fn printed(drawing: &Drawing) -> Vec<Dim<'_>> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    drawing
        .views
        .iter()
        .flat_map(|v| &v.dimensions)
        .filter(|d| is_stated(drawing, d) && seen.insert(d.id.as_str()))
        .map(|d| Dim {
            id: &d.id,
            kind: &d.kind,
            label: &d.label,
            value: d.value,
            faces: &d.entities,
            members: &d.members,
        })
        .collect()
}

fn stated(name: &str, rows: Vec<Row>, about: About) -> OnSheet {
    OnSheet {
        statement: Statement {
            name: name.to_string(),
            basis: Basis::Stated,
            rows,
        },
        about,
    }
}

impl Reader<'_> {
    fn add(&mut self, quantity: Quantity) -> usize {
        self.problem.quantities.push(quantity);
        self.problem.quantities.len() - 1
    }

    fn given(&mut self, name: String, basis: Basis, row: Row) {
        self.problem.given.push(Statement {
            name,
            basis,
            rows: vec![row],
        });
    }

    /// The station nearest `at` on axis `k`, as a quantity.
    fn station_at(&self, k: usize, at: f64) -> Option<usize> {
        self.graph.stations.axes[k]
            .nearest(at, self.graph.stations.part.tol)
            .map(|i| self.first[k] + i)
    }

    /// The quantity at `at` on axis `k`, made as a [`Kind::Middle`] when the
    /// part has nothing there.
    fn at_or_middle(&mut self, k: usize, at: f64, name: String, required: bool) -> usize {
        let tol = self.graph.stations.part.tol;
        let made =
            |q: &Quantity| q.kind == Kind::Middle && q.axis == Some(k) && (q.at - at).abs() <= tol;
        if let Some(q) = self
            .station_at(k, at)
            .or_else(|| self.problem.quantities.iter().position(made))
        {
            return q;
        }
        self.add(Quantity {
            kind: Kind::Middle,
            axis: Some(k),
            at,
            name,
            faces: Vec::new(),
            required,
            serves: Vec::new(),
        })
    }

    // ── The scheme ────────────────────────────────────────────────────────

    fn face(&self, face: &FaceRef) -> Result<u32, SchemeError> {
        face.pid()
            .and_then(|pid| self.model.face_by_pid(pid))
            .filter(|&f| self.aag.node(f).is_some())
            .ok_or_else(|| SchemeError::Gone { face: face.clone() })
    }

    /// The quantities that place `face` on axis `k`: its plane or its own
    /// axis, else the circles or edges it ends at.
    fn places(&self, face: u32, k: usize) -> Vec<usize> {
        let st = &self.graph.stations.axes[k].st;
        let find = |holds: &dyn Fn(&Station) -> bool| -> Vec<usize> {
            (0..st.len())
                .filter(|&i| holds(&st[i]))
                .map(|i| self.first[k] + i)
                .collect()
        };
        let own = find(&|s| s.planes.contains(&face) || s.centres.contains(&face));
        if !own.is_empty() {
            return own;
        }
        find(&|s| {
            s.rims.iter().any(|r| r.0 == face || r.1 == face)
                || s.slant_ends.iter().any(|e| e.0 == face)
        })
    }

    fn one_place(&self, face: &FaceRef, k: usize) -> Result<usize, SchemeError> {
        match self.places(self.face(face)?, k).as_slice() {
            [one] => Ok(*one),
            _ => Err(SchemeError::NoPlace {
                face: face.clone(),
                axis: AXES[k],
            }),
        }
    }

    /// The quantity of `place` on axis `k`; with the two faces it is midway
    /// between, when it is.
    fn place(
        &mut self,
        place: &Place,
        k: usize,
    ) -> Result<(usize, Option<(usize, usize)>), SchemeError> {
        match place {
            Place::PartEnd => {
                let end = self.graph.stations.axes[k]
                    .box_end(BoxEnd::Min)
                    .ok_or(SchemeError::NoPart)?;
                Ok((self.first[k] + end, None))
            }
            Place::Face(face) => Ok((self.one_place(face, k)?, None)),
            Place::Between(a, b) => {
                let (qa, qb) = (self.one_place(a, k)?, self.one_place(b, k)?);
                if qa == qb {
                    return Err(SchemeError::SamePlace {
                        a: a.clone(),
                        b: b.clone(),
                        axis: AXES[k],
                    });
                }
                let at = [qa, qb].map(|q| self.problem.quantities[q].at);
                let name = format!(
                    "the middle of {} and {}",
                    self.problem.name(qa),
                    self.problem.name(qb)
                );
                let middle = self.at_or_middle(k, 0.5 * (at[0] + at[1]), name.clone(), false);
                self.middles.insert(middle);
                let shown = self.shows_centre_plane(k, 0.5 * (at[0] + at[1]));
                self.given(name, Basis::Picture, Row::symmetry(qa, qb, middle, shown));
                Ok((
                    middle,
                    Some(if at[0] <= at[1] { (qa, qb) } else { (qb, qa) }),
                ))
            }
        }
    }

    fn plan(&mut self, scheme: &LocationScheme) -> Result<Plan, SchemeError> {
        let mut origin = [0; 3];
        let mut centred = [None; 3];
        for (k, datum) in scheme.datums.iter().enumerate() {
            (origin[k], centred[k]) = self.place(datum, k)?;
            self.given(
                format!("the origin on {}", AXES[k]),
                Basis::Picture,
                Row::fixed(Says::Origin, origin[k]),
            );
        }
        let mut taken: BTreeMap<(u32, usize), String> = BTreeMap::new();
        let mut held: BTreeSet<usize> = BTreeSet::new();
        let mut groups = Vec::new();
        for group in &scheme.groups {
            let mut faces = Vec::new();
            for f in &group.features {
                faces.push((f, self.face(f)?));
            }
            let (how, only) = self.how(group, &faces)?;
            let mut targets = Vec::new();
            for &(named, face) in &faces {
                let mut found = false;
                for axis in Axis::ALL {
                    let k = axis.index();
                    if !only[k] || group.direction.is_some_and(|d| d != axis) {
                        continue;
                    }
                    let places = self.places(face, k);
                    if places.is_empty() {
                        continue;
                    }
                    found = true;
                    if let Some(other) = taken.insert((face, k), group.name.clone()) {
                        return Err(SchemeError::TwoWays {
                            face: named.clone(),
                            axis: AXES[k],
                            groups: [other, group.name.clone()],
                        });
                    }
                    // Two features in line share a place; the first group to
                    // name it places it.
                    targets.extend(places.into_iter().filter(|q| held.insert(*q)));
                }
                if !found {
                    return Err(SchemeError::NoPlace {
                        face: named.clone(),
                        axis: group.direction.map_or("any axis", |d| AXES[d.index()]),
                    });
                }
            }
            groups.push(Group {
                name: group.name.clone(),
                targets,
                how,
            });
        }
        Ok(Plan {
            origin,
            centred,
            groups,
        })
    }

    /// How a group is measured, and the axes that holds for.
    fn how(
        &mut self,
        group: &super::scheme::FeatureGroup,
        faces: &[(&FaceRef, u32)],
    ) -> Result<(How, [bool; 3]), SchemeError> {
        const ALL: [bool; 3] = [true; 3];
        Ok(match &group.measured {
            Measured::FromDatum => (How::FromDatum, ALL),
            Measured::Chain => (How::Chain, ALL),
            // The sheet counts the pitch: "3\u{00D7} 20 (=60)".
            Measured::EqualChain => (How::EqualChain { shown: true }, ALL),
            Measured::SymmetricAbout { place } => {
                let mut on = Vec::new();
                for axis in Axis::ALL {
                    if group.direction.is_none_or(|d| d == axis) {
                        match self.place(place, axis.index()) {
                            Ok((about, _)) => on.push((axis.index(), about)),
                            Err(e @ SchemeError::Gone { .. }) => return Err(e),
                            Err(_) => {}
                        }
                    }
                }
                let [(k, about)] = on[..] else {
                    return Err(SchemeError::WhichDirection {
                        group: group.name.clone(),
                    });
                };
                let mut only = [false; 3];
                only[k] = true;
                let shown = self.shows_centre_plane(k, self.value(about));
                (How::Symmetric { about, shown }, only)
            }
            Measured::Polar {
                centre,
                angle_from,
                equally_spaced,
            } => {
                let mut holes = Vec::new();
                for &(named, face) in faces {
                    holes.push(self.round(face).ok_or_else(|| SchemeError::NotRound {
                        face: named.clone(),
                    })?);
                }
                // Its note, "EQ SP", stands in the holes' own callout.
                let equal = equally_spaced.then_some(true);
                let polar = self.polar(&group.name, holes, centre, angle_from, equal)?;
                let mut only = ALL;
                if let Some(axis) = faces.first().and_then(|f| self.round(f.1)).map(|r| r.axis) {
                    only[axis] = false;
                }
                (How::Polar(polar), only)
            }
        })
    }

    // ── Polar patterns ────────────────────────────────────────────────────

    /// A round face square to the part: where its axis is.
    fn round(&self, face: u32) -> Option<Round3> {
        let (at, axis) = match &self.aag.node(face)?.geometry {
            FaceGeometry::Cylinder { origin, axis, .. } => (*origin, *axis),
            FaceGeometry::Cone { apex, axis, .. } => (*apex, *axis),
            _ => return None,
        };
        Some(Round3 {
            face,
            axis: along(axis, ALONG)?,
            at,
        })
    }

    fn polar(
        &mut self,
        name: &str,
        holes: Vec<Round3>,
        centre: &Centre,
        angle_from: &AngleFrom,
        equal_spacing: Option<bool>,
    ) -> Result<Polar, SchemeError> {
        let not_a_pattern = |why: &str| SchemeError::NoPattern {
            group: name.to_string(),
            why: why.to_string(),
        };
        let axis = holes
            .first()
            .map(|h| h.axis)
            .ok_or_else(|| not_a_pattern("it names no member"))?;
        if holes.iter().any(|h| h.axis != axis) {
            return Err(not_a_pattern("its members do not all run the same way"));
        }
        let axes = across(axis);
        let centre = match centre {
            Centre::Axis(face) => {
                let round = self.face(face).map(|f| self.round(f))?;
                let round = round.ok_or_else(|| SchemeError::NotRound { face: face.clone() })?;
                if round.axis != axis {
                    return Err(not_a_pattern(
                        "its centre does not run the way its members do",
                    ));
                }
                axes.map(|k| round.at[k])
            }
            Centre::OfMembers => {
                if equal_spacing.is_none() {
                    return Err(not_a_pattern(
                        "only an equally spaced pattern has a centre of its own: name the round \
                         face it goes about",
                    ));
                }
                self.middle_of(&holes, axes)
            }
        };
        let centre = self.centre(name, axes, centre);
        let mut zero = None;
        let from_degrees = match angle_from {
            AngleFrom::Direction(d) => direction(axis, d.index(), 1.0)
                .ok_or_else(|| not_a_pattern("its angles start along its own axis"))?,
            AngleFrom::Face(named) => {
                let face = self.face(named)?;
                if let Some(round) = self.round(face) {
                    if round.axis != axis {
                        return Err(not_a_pattern("its angles start at a hole across it"));
                    }
                    zero = Some(round);
                    0.0
                } else {
                    let flat = match self.aag.node(face).map(|n| &n.geometry) {
                        Some(FaceGeometry::Plane { origin, normal }) => axes
                            .iter()
                            .position(|&k| normal[k].abs() >= 1.0 - ALONG)
                            .map(|i| (axes[i], origin[axes[i]] - self.value(centre[i]))),
                        _ => None,
                    };
                    flat.and_then(|(k, off)| direction(axis, k, off))
                        .ok_or_else(|| {
                            not_a_pattern("the face its angles start at shows no direction")
                        })?
                }
            }
        };
        let zero = match zero {
            Some(hole) => self
                .lay_out(name, vec![hole], centre, from_degrees)
                .first()
                .map(|m| m.1),
            None => None,
        };
        let mut members = self.lay_out(name, holes, centre, from_degrees);
        members.sort_by(|a, b| self.value(a.1).total_cmp(&self.value(b.1)));
        Ok(Polar {
            members,
            equal_spacing,
            zero,
        })
    }

    fn value(&self, q: usize) -> f64 {
        self.problem.quantities.get(q).map_or(0.0, |q| q.at)
    }

    /// The middle of the members, one hole's several faces counted once.
    fn middle_of(&self, holes: &[Round3], axes: [usize; 2]) -> [f64; 2] {
        let each = self.each_once(holes, axes);
        axes.map(|k| each.iter().map(|h| h.at[k]).sum::<f64>() / each.len().max(1) as f64)
    }

    fn each_once<'h>(&self, holes: &'h [Round3], axes: [usize; 2]) -> Vec<&'h Round3> {
        let tol = self.graph.stations.part.tol;
        let mut out: Vec<&Round3> = Vec::new();
        for h in holes {
            if !out
                .iter()
                .any(|o| axes.iter().all(|&k| (o.at[k] - h.at[k]).abs() <= tol))
            {
                out.push(h);
            }
        }
        out
    }

    fn centre(&mut self, name: &str, axes: [usize; 2], at: [f64; 2]) -> [usize; 2] {
        [0, 1].map(|i| {
            let named = format!("the centre of {name} on {}", AXES[axes[i]]);
            self.at_or_middle(axes[i], at[i], named, true)
        })
    }

    /// The radius and angle of each member about `centre`, made once each.
    fn lay_out(
        &mut self,
        name: &str,
        holes: Vec<Round3>,
        centre: [usize; 2],
        from_degrees: f64,
    ) -> Vec<(usize, usize)> {
        let Some(axis) = holes.first().map(|h| h.axis) else {
            return Vec::new();
        };
        let axes = across(axis);
        let tol = self.graph.stations.part.tol;
        let round = Round {
            axes,
            centre,
            towards_second: axis != 1,
            from_degrees,
        };
        let mut out = Vec::new();
        for (n, hole) in self.each_once(&holes, axes).into_iter().enumerate() {
            let at = axes.map(|k| hole.at[k]);
            let known = self
                .members
                .iter()
                .find(|(c, p, _)| *c == centre && (0..2).all(|i| (p[i] - at[i]).abs() <= tol))
                .map(|m| m.2);
            if let Some(member) = known {
                out.push(member);
                continue;
            }
            let member = Member {
                name: format!("{name} {} (face {})", n + 1, hole.face),
                faces: vec![hole.face],
                at,
                place: [0, 1].map(|i| self.station_at(axes[i], at[i])),
            };
            let made = add_members(&mut self.problem, round, &[member]);
            for m in made {
                self.members.push((centre, at, m));
                out.push(m);
            }
        }
        out
    }

    // ── The sheet ─────────────────────────────────────────────────────────

    /// Does the sheet draw a centre line at `at` on axis `k`?
    fn shows_centre_plane(&self, k: usize, at: f64) -> bool {
        let tol = self.graph.stations.part.tol;
        self.ink.as_ref().is_none_or(|lines| {
            lines
                .iter()
                .any(|l| l.axis == k && (l.at - at).abs() <= tol)
        })
    }

    /// The lengths and table rows measured from a centre line the scheme
    /// speaks of, where the sheet draws it.
    fn to_centre_lines(&mut self, unread: &mut Vec<Unread>) -> Vec<OnSheet> {
        let mut out = Vec::new();
        for e in &self.graph.open_ends {
            let tol = self.graph.stations.part.tol;
            let middle = self.problem.quantities.iter().position(|q| {
                q.kind == Kind::Middle && q.axis == Some(e.axis) && (q.at - e.at).abs() <= tol
            });
            match middle.filter(|_| self.shows_centre_plane(e.axis, e.at)) {
                Some(middle) => {
                    let row = Row::distance(self.first[e.axis] + e.station, middle);
                    out.push(stated(&e.source, vec![row], About::Place));
                }
                None => unread.push(Unread {
                    dimension: e.source.clone(),
                    why: format!(
                        "it ends at {} {}, where the sheet draws no centre line and the part has \
                         no feature",
                        AXES[e.axis],
                        number(e.at)
                    ),
                }),
            }
        }
        out
    }

    /// The pairs the sheet shows symmetric, among those the scheme says are:
    /// a centre line, and in the same view a width that lies equally either
    /// side of it. A reader sees no symmetry in anything less.
    fn symmetries(&self, drawing: &Drawing, plan: &Plan) -> Vec<OnSheet> {
        let tol = self.graph.stations.part.tol;
        let lines = self.ink.as_deref().unwrap_or_default();
        let mut out = Vec::new();
        for g in &plan.groups {
            let How::Symmetric { about, .. } = g.how else {
                continue;
            };
            let Some(k) = self.problem.quantities.get(about).and_then(|q| q.axis) else {
                continue;
            };
            let middle = self.value(about);
            let mut paired: BTreeSet<(usize, usize)> = BTreeSet::new();
            for line in lines
                .iter()
                .filter(|l| l.axis == k && (l.at - middle).abs() <= tol)
            {
                let Some(view) = drawing.views.get(line.view) else {
                    continue;
                };
                for d in view.dimensions.iter().filter(|d| is_stated(drawing, d)) {
                    let Some([a, b]) = view_span(d, view.projection, k) else {
                        continue;
                    };
                    let (Some(a), Some(b)) = (self.station_at(k, a), self.station_at(k, b)) else {
                        continue;
                    };
                    let pair = (a.min(b), a.max(b));
                    let either_side = (self.value(a) + self.value(b) - 2.0 * middle).abs() <= tol;
                    if a != b
                        && either_side
                        && g.targets.contains(&a)
                        && g.targets.contains(&b)
                        && paired.insert(pair)
                    {
                        let name = format!(
                            "{} and {} either side of the centre line in {}",
                            self.problem.name(pair.0),
                            self.problem.name(pair.1),
                            view.name
                        );
                        let row = Row::symmetry(pair.0, pair.1, about, true);
                        out.push(stated(&name, vec![row], About::Place));
                    }
                }
            }
        }
        out
    }

    /// A cylinder's outline is its axis and its size.
    fn sizes(&mut self) {
        // Per axis and end, the faces that end there: another feature on the
        // same axis says nothing about where this one's outline is. A corner
        // round is where the wall it runs into puts it, not the other way
        // about: its radius places no wall.
        let mut ends: BTreeMap<(usize, usize), (usize, BTreeSet<u32>)> = BTreeMap::new();
        let ties = self.graph.stations.ties.iter();
        for tie in ties.filter(|t| t.how == "tangent tie") {
            let k = tie.axis;
            let (Some(c), Some(t)) = (
                self.station_at(k, tie.centre),
                self.station_at(k, tie.tangent),
            ) else {
                continue;
            };
            if c != t {
                let (_, own) = ends.entry((c, t)).or_insert_with(|| (k, BTreeSet::new()));
                let stations = &self.graph.stations.axes[k].st;
                let end = stations.get(t - self.first[k]);
                let at_a_wall = end.is_some_and(|s| !s.planes.is_empty());
                if !(tie.blend && at_a_wall) {
                    own.insert(tie.face);
                }
            }
        }
        for ((c, t), (k, own)) in ends {
            let name = format!("the diameter that ends at {}", self.problem.name(t));
            let basis = if self.is_outline_of(k, t, c, &own) {
                Basis::Size
            } else {
                Basis::LinesUp
            };
            self.given(name, basis, Row::distance(t, c));
        }
    }

    /// Is station `t` the outline of `own`, round faces about station `c`? Two
    /// that reach one bare line have it only once: it is the first one's.
    fn is_outline_of(&mut self, k: usize, t: usize, c: usize, own: &BTreeSet<u32>) -> bool {
        let stations = &self.graph.stations.axes[k].st;
        let Some(end) = stations.get(t - self.first[k]) else {
            return false;
        };
        let bare = end.planes.is_empty();
        self.is_end_of(t, own) && (!bare || *self.outlines.entry(t).or_insert(c) == c)
    }

    /// Is station `q` where the faces `own` end, or another feature's place
    /// that they happen to reach? It is theirs when the wall there runs into
    /// them (a slot's side and its round end, a chamfer and the side it cuts),
    /// or when nothing but their own edge is there.
    fn is_end_of(&self, q: usize, own: &BTreeSet<u32>) -> bool {
        let axis = self.problem.quantities.get(q).and_then(|q| q.axis);
        let Some(st) = axis.and_then(|k| {
            let of_axis = &self.graph.stations.axes[k].st;
            of_axis.get(q.checked_sub(self.first[k])?)
        }) else {
            return false;
        };
        let runs_in = st.planes.iter().any(|&p| {
            let beside = self.aag.neighbours(p);
            beside.into_iter().any(|(_, f)| own.contains(&f))
        });
        let edges: Vec<&(u32, u32)> = st.rims.iter().chain(&st.slant_ends).collect();
        let theirs = |e: &&(u32, u32)| own.contains(&e.0) || own.contains(&e.1);
        runs_in
            || (!self.middles.contains(&q)
                && st.planes.is_empty()
                && st.centres.is_empty()
                && (edges.iter().any(theirs) || (edges.is_empty() && !st.faces.is_disjoint(own))))
    }

    /// Every length, pitch, hole-table row, hole depth and bolt circle the
    /// sheet states, in the order the station graph takes them.
    fn lengths(&mut self, dims: &[Dim], unread: &mut Vec<Unread>) -> Vec<OnSheet> {
        let mut out: Vec<OnSheet> = Vec::new();
        let mut circles: BTreeSet<String> = BTreeSet::new();
        for k in 0..AXES.len() {
            let edges = self.graph.edges[k].clone();
            let mut open: Option<String> = None;
            for e in edges {
                if e.how == "bolt circle" {
                    if circles.insert(e.source.clone()) {
                        if let Some(d) = dims.iter().find(|d| d.id == e.source) {
                            out.extend(self.bolt_circle(d, dims, unread));
                        }
                    }
                    open = None;
                    continue;
                }
                // Not lengths: given as sizes ([`Self::sizes`], [`Self::cones`]).
                if matches!(e.how, "tangent tie" | "cone diameter" | "cone angle") {
                    continue;
                }
                let row = Row::distance(self.first[k] + e.b, self.first[k] + e.a);
                match out.last_mut() {
                    // A pitch ties every neighbour in its row.
                    Some(last) if open.as_ref() == Some(&e.source) => last.statement.rows.push(row),
                    _ => {
                        let about = if e.how == "hole depth" {
                            About::Size
                        } else {
                            About::Place
                        };
                        out.push(stated(&e.source, vec![row], about));
                    }
                }
                open = Some(e.source);
            }
        }
        for d in dims.iter().filter(|d| d.kind == "pcd") {
            if circles.insert(d.id.to_string()) {
                out.extend(self.bolt_circle(d, dims, unread));
            }
        }
        out
    }

    /// A pitch circle's callout: the radius of every hole on it, and what the
    /// holes' own callout says of their angles.
    fn bolt_circle(&mut self, d: &Dim, dims: &[Dim], unread: &mut Vec<Unread>) -> Vec<OnSheet> {
        let holes: Vec<Round3> = d.faces.iter().filter_map(|&f| self.round(f)).collect();
        let axis = holes.first().map(|h| h.axis);
        let polar = match axis.filter(|a| holes.iter().all(|h| h.axis == *a)) {
            Some(axis) => {
                let first = across(axis)[0];
                self.polar(
                    "bolt hole",
                    holes,
                    &Centre::OfMembers,
                    &AngleFrom::Direction(Axis::ALL[first]),
                    Some(true),
                )
                .map_err(|e| e.to_string())
            }
            None => Err("its holes do not all run along one axis of the part".to_string()),
        };
        let polar = match polar {
            Ok(p) => p,
            Err(why) => {
                unread.push(Unread {
                    dimension: d.id.to_string(),
                    why,
                });
                return Vec::new();
            }
        };
        let circle = polar
            .members
            .iter()
            .map(|m| Row {
                comes_to: Some(0.5 * d.value.abs()),
                ..Row::fixed(Says::Radius, m.0)
            })
            .collect();
        let mut out = vec![stated(d.id, circle, About::Circle)];
        // The note is the holes' own callout: it counts when it is printed.
        let callout = dims
            .iter()
            .find(|c| c.kind == "hole_callout" && c.faces.iter().any(|f| d.faces.contains(f)));
        let angles: Vec<usize> = polar.members.iter().map(|m| m.1).collect();
        let shown = callout.is_some_and(|c| c.label.contains("EQ SP"));
        let named = callout.map_or_else(|| format!("{} spacing", d.id), |c| c.id.to_string());
        let mut rows = equal_spacing_rows(&angles, shown);
        if let (Some(&first), true) = (
            angles.first(),
            callout.is_some_and(|c| c.label.contains("1ST AT")),
        ) {
            rows.push(Row::fixed(Says::Angle, first));
        }
        out.push(stated(&named, rows, About::Circle));
        out
    }

    /// Every turned cone: its two end radii and its angle, tied to its length.
    /// Returned are the diameters and angles the sheet states of them.
    fn cones(&mut self) -> Vec<OnSheet> {
        let tol = self.graph.stations.part.tol;
        let mut out: Vec<OnSheet> = Vec::new();
        for n in 0..self.graph.stations.cones.len() {
            let c = &self.graph.stations.cones[n];
            let (axis, centre, ends, angle) = (c.axis, c.centre, c.ends, c.angle.clone());
            let axes = across(axis);
            let own = self.cone_faces(axis, centre, ends);
            let face = own.first().copied();
            let mut difference: Vec<(usize, i64)> = Vec::new();
            for (end, sign) in ends.into_iter().zip([1, -1]) {
                let (along_at, radius) = end;
                if radius <= tol {
                    continue; // The apex: a point, with no size to state.
                }
                let q = self.add(Quantity {
                    kind: Kind::EndRadius,
                    axis: None,
                    at: radius,
                    name: format!(
                        "the \u{00D8}{} end of the cone at {} {}",
                        number(2.0 * radius),
                        AXES[axis],
                        number(along_at)
                    ),
                    faces: Vec::new(),
                    required: false,
                    serves: Vec::new(),
                });
                difference.push((q, sign));
                for k in axes {
                    let Some(c) = self.station_at(k, centre[k]) else {
                        continue;
                    };
                    for side in [1_i32, -1] {
                        let at = centre[k] + f64::from(side) * radius;
                        if let Some(t) = self.station_at(k, at) {
                            let terms = vec![(t, 1), (c, -1), (q, -i64::from(side))];
                            let name = "a round end".to_string();
                            let row = Row {
                                terms,
                                ..Row::distance(t, c)
                            };
                            let basis = if self.is_outline_of(k, t, c, &own) {
                                Basis::Picture
                            } else {
                                Basis::LinesUp
                            };
                            self.given(name, basis, row);
                        }
                    }
                }
                let size = |s: &&Said| (s.value - 2.0 * radius).abs() <= 2.0 * tol;
                let sizing = face.and_then(|f| self.said_on(f, "diameter").find(size));
                if let Some(id) = sizing.map(|s| s.id.clone()) {
                    out.push(stated(&id, vec![Row::fixed(Says::Size, q)], About::Size));
                }
            }
            let lean = self.add(Quantity {
                kind: Kind::Lean,
                axis: None,
                at: (ends[0].1 - ends[1].1)
                    .abs()
                    .atan2((ends[0].0 - ends[1].0).abs())
                    .to_degrees(),
                name: format!(
                    "the angle of the cone at {} {}",
                    AXES[axis],
                    number(ends[0].0)
                ),
                faces: Vec::new(),
                required: false,
                serves: Vec::new(),
            });
            // An end that runs into a round has no station: nothing then says
            // how long the cone is, and its angle gives nothing.
            if let [Some(a), Some(b)] = ends.map(|e| self.station_at(axis, e.0)) {
                if a != b && !difference.is_empty() {
                    self.problem.links.push(Link {
                        name: "a cone".to_string(),
                        forms: vec![difference, vec![(a, 1), (b, -1)], vec![(lean, 1)]],
                        needs: 2,
                    });
                }
            }
            let of_face = |kind| Some(self.said_on(face?, kind).next()?.id.clone());
            let chamfer = of_face("chamfer");
            if let Some(id) = angle.or_else(|| of_face("angle")) {
                out.push(stated(
                    &id,
                    vec![Row::fixed(Says::Angle, lean)],
                    About::Size,
                ));
            }
            if let Some(id) = chamfer {
                let name = format!("the 45\u{00B0} of chamfer {id}");
                self.given(name, Basis::Size, Row::fixed(Says::Angle, lean));
            }
        }
        // The angles last, as the station graph takes them: a cone said three
        // ways is said once too often by its angle.
        out.sort_by_key(|s| s.statement.rows.iter().any(|r| r.says == Says::Angle));
        out
    }

    /// The printed sizes of `kind` that speak for `face`.
    fn said_on<'s>(&'s self, face: u32, kind: &'s str) -> impl Iterator<Item = &'s Said> {
        self.said
            .iter()
            .filter(move |s| s.kind == kind && s.faces.contains(&face))
    }

    /// Where a cone face ends along its own axis, and that axis.
    fn cone_ends(&self, face: u32) -> Option<(usize, [f64; 3], [f64; 2])> {
        let node = self.aag.node(face)?;
        let FaceGeometry::Cone { apex, axis, .. } = node.geometry else {
            return None;
        };
        let along_axis = along(axis, ALONG)?;
        let at = |s: f64| apex[along_axis] + s * axis[along_axis].signum();
        Some((along_axis, apex, node.station_range?.map(at)))
    }

    /// The faces of a turned cone the station graph read: one, or its halves.
    fn cone_faces(&self, axis: usize, centre: [f64; 3], ends: [(f64, f64); 2]) -> BTreeSet<u32> {
        let tol = self.graph.stations.part.tol;
        let near = |a: f64, b: f64| (a - b).abs() <= tol;
        let on_it = |&f: &u32| {
            self.cone_ends(f).is_some_and(|(k, apex, at)| {
                k == axis
                    && (0..3).all(|i| near(apex[i], centre[i]))
                    && (0..2).all(|i| near(at[i], ends[i].0))
            })
        };
        let faces = self.aag.nodes.iter().map(|n| n.face);
        faces.filter(on_it).collect()
    }

    /// The length of every turned chamfer the sheet gives a size: from the
    /// rim it starts at to the rim it ends at. A size and not a location, so
    /// two chamfers that happen to end at one height are not said twice.
    fn turned_chamfers(&mut self) {
        for (id, value, face) in self.chamfers() {
            let Some((k, _, [from, to])) = self.cone_ends(face) else {
                continue;
            };
            if let [Some(a), Some(b)] = [from, to].map(|at| self.station_at(k, at)) {
                self.leg(&id, value, face, a, b);
            }
        }
    }

    /// The two edges a flat cut running along `along` makes with the sides it
    /// joins, furthest apart.
    fn edges_of_cut(&self, face: u32, along: usize) -> Option<[[f64; 3]; 2]> {
        let u = across(along)[0];
        let edges = self.aag.neighbours(face);
        let mut at: Vec<[f64; 3]> = edges
            .iter()
            .filter_map(|(arc, _)| slants::end_edge(self.model, arc.edge, along))
            .collect();
        at.sort_by(|a, b| a[u].total_cmp(&b[u]));
        Some([*at.first()?, *at.last()?])
    }

    fn chamfers(&self) -> Vec<(String, f64, u32)> {
        self.said
            .iter()
            .filter(|s| s.kind == "chamfer")
            .flat_map(|s| s.faces.iter().map(|&f| (s.id.clone(), s.value, f)))
            .collect()
    }

    /// One leg of a chamfer the sheet sizes. The callout is measured on the
    /// part: a leg of another length is not the one it states.
    fn leg(&mut self, id: &str, value: f64, face: u32, a: usize, b: usize) {
        let apart = (self.value(a) - self.value(b)).abs();
        if a != b && (apart - value).abs() <= self.problem.length_tol {
            let own = BTreeSet::from([face]);
            let basis = if [a, b].iter().all(|&q| self.is_end_of(q, &own)) {
                Basis::Size
            } else {
                Basis::LinesUp
            };
            let name = format!("chamfer {id} on face {face}");
            self.given(name, basis, Row::distance(a, b));
        }
    }

    /// Every slanted face a view shows as a line: its lean, tied to its two
    /// ends where both are corners. Returned are the angles the sheet states.
    fn slants(&mut self) -> Vec<OnSheet> {
        let chamfers = self.chamfers();
        // The chamfer a callout points at has no ends in the station graph.
        let pointed_at: HashSet<u32> = self
            .graph
            .stations
            .role
            .iter()
            .filter(|(_, r)| **r == FaceRole::Chamfer)
            .map(|(&f, _)| f)
            .collect();
        let mut leans: BTreeMap<u32, usize> = BTreeMap::new();
        for s in slants::slants_of(self.model, &self.aag, &|f| pointed_at.contains(&f)) {
            let axes = across(s.along);
            let sized: Vec<&(String, f64, u32)> =
                chamfers.iter().filter(|c| c.2 == s.face).collect();
            // The station graph gives the ends a drawing owes a place, one
            // where the angle gives the other; a chamfer has its two edges.
            let ends = match s.ends.as_slice() {
                _ if !sized.is_empty() => self.edges_of_cut(s.face, s.along),
                [a, b] => Some([a.at, b.at]),
                _ => None,
            };
            let run = ends.map(|[a, b]| axes.map(|k| (a[k], b[k])));
            let lean = match (s.angle, run) {
                (Some(a), _) => a.degrees,
                (None, Some([u, v])) => (u.0 - u.1).abs().atan2((v.0 - v.1).abs()).to_degrees(),
                (None, None) => continue,
            };
            let q = self.add(Quantity {
                kind: Kind::Lean,
                axis: None,
                at: lean,
                name: format!("the lean of face {}", s.face),
                faces: vec![s.face],
                required: s.angle.is_some(),
                serves: Vec::new(),
            });
            leans.insert(s.face, q);
            for (id, _, _) in &sized {
                let name = format!("the 45\u{00B0} of chamfer {id} on face {}", s.face);
                self.given(name, Basis::Size, Row::fixed(Says::Angle, q));
            }
            if let Some(run) = run {
                let form = |i: usize| -> Option<Vec<(usize, i64)>> {
                    let a = self.station_at(axes[i], run[i].0)?;
                    let b = self.station_at(axes[i], run[i].1)?;
                    (a != b).then(|| vec![(a, 1), (b, -1)])
                };
                let legs = [form(0), form(1)];
                for (id, value, _) in &sized {
                    for ends in legs.iter().flatten() {
                        self.leg(id, *value, s.face, ends[0].0, ends[1].0);
                    }
                }
                if let ([Some(u), Some(v)], true) = (legs, sized.is_empty()) {
                    self.problem.links.push(Link {
                        name: format!("the slant of face {}", s.face),
                        forms: vec![u, v, vec![(q, 1)]],
                        needs: 2,
                    });
                }
            }
        }
        self.said
            .iter()
            .filter(|s| s.kind == "angle")
            .map(|s| {
                let of = s.faces.iter().filter_map(|f| leans.get(f));
                let rows = of.map(|&q| Row::fixed(Says::Angle, q)).collect();
                stated(&s.id, rows, About::Size)
            })
            .filter(|s| !s.statement.rows.is_empty())
            .collect()
    }

    /// The faces the station graph has no place for, each with the reason.
    fn cannot_place(&mut self) {
        for (&face, role) in &self.graph.stations.role {
            if *role != FaceRole::NotCovered {
                continue;
            }
            let why = match self.aag.node(face).map(|n| &n.geometry) {
                Some(FaceGeometry::Plane { normal, .. }) => match slants::runs_along(*normal) {
                    None => "it leans to all three axes, so no principal view shows it as a line",
                    Some(_) => "it leans, and has no corner that a length could run to",
                },
                Some(FaceGeometry::Other { .. }) | None => {
                    "it is a freeform face: no length or angle places it"
                }
                Some(_) => "its axis runs along no axis of the part",
            };
            self.problem.unplaced.push(Unplaced {
                face,
                why: why.to_string(),
            });
        }
    }
}

/// The two axes square to `axis`.
fn across(axis: usize) -> [usize; 2] {
    match axis {
        0 => [1, 2],
        1 => [0, 2],
        _ => [0, 1],
    }
}

/// The angle, in a pattern whose holes run along `axis`, of the way `k` runs
/// (backwards when `sign` is negative). `None` along the holes, or for no way
/// at all.
fn direction(axis: usize, k: usize, sign: f64) -> Option<f64> {
    if sign == 0.0 || k == axis {
        return None;
    }
    let quarter = if k == across(axis)[0] {
        0.0
    } else if axis != 1 {
        90.0
    } else {
        270.0
    };
    Some(if sign < 0.0 { quarter + 180.0 } else { quarter })
}

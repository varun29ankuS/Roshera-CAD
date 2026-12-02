//! Is the sheet fully dimensioned, axis by axis? The station graph.
//!
//! The certificate's `complete` checks the sheet against our own dimension
//! table ([`super::completeness`]), and that table has no plane-to-plane
//! positions: the steps, walls and slots of a stepped bracket can go
//! undimensioned while the sheet says complete. This module asks the part
//! instead (vault spec `specs/2026-11-29-drawing-station-completeness.md`,
//! approved 2026-11-30 with eight amendments; measured first by the prototype
//! `roshera-eval/drawing-bench/station_graph.py`).
//!
//! **Stations**, per principal axis `k` of the model:
//! - every plane square to `k` is a station at its offset;
//! - the axis of every cylinder, cone, torus or sphere square to `k` is a
//!   station (a bore position), and a cylinder's two tangent lines are
//!   stations too, tied to its axis by the diameter: the tie counts for
//!   connectivity, never as a statement (amendment 3);
//! - a blend is not a station (amendment 1): a cylinder covering less than
//!   half a turn, or any torus or sphere, whose only dimension is a radius;
//! - the part's exact box ends are stations (amendment 5); the box minimum is
//!   the origin (`synthetic_origin`: no datum reference frame is read yet).
//!
//! **Edges**: every linear dimension on the sheet along `k` joins the two
//! stations it measures. Its axis comes from its own 3D direction, its ends
//! from its own faces and its value -- never from its drawn ends alone,
//! which only break ties and are reported when they land off the stations
//! the dimension measures (`off_station`, amendment 2). A dimension that does
//! not resolve is listed in `unresolved` with the reason, never dropped. An
//! extent joins the box ends; a hole-table row joins the hole's axis to the
//! table's datum under its own axis convention (amendment 6); a pitch locates
//! every member of its pattern (amendment 8).
//!
//! **Verdict**, per axis, by union-find: every component that does not hold
//! the origin is MISSING, named by its faces ("the step at Z = 12 (faces 7,
//! 9) is located by nothing"); every stated edge beyond a spanning forest
//! closes one REDUNDANT cycle, named by its dimensions. Faces no per-axis
//! station can locate (an angled plane, an off-axis cylinder, a free-form
//! face) are listed in `not_covered`: this check never claims them complete.
//!
//! **Owed dimensions** (spec step 3): `owed_dimensions` states one length
//! per MISSING group, from the box-minimum datum to the group's plane nearest
//! that datum (else its feature axis). These are `kind = "length"` records with
//! datum kind `STATION_DATUM`. The automatic sheet adds them to its
//! dimension table, so they are drawn and owed like any other dimension. The
//! certificate re-measures each one on the live model (`remeasure_owed`).
//!
//! The verdict still does not change `complete` (that is step 3b).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use super::dimensioning::Dimension2d;
use super::hole_features::HoleStack;
use super::types::{Drawing, ProjectionType};
use crate::math::Point3;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::readable::adjacency::{attributed_adjacency_graph, FaceGeometry};
use crate::readable::DimensionRecord;

const AXES: [&str; 3] = ["X", "Y", "Z"];

/// Dimension kinds that join two stations along one axis.
const LINEAR: [&str; 5] = ["extent", "length", "position", "location", "pitch"];

/// A plane is square to an axis when `|n · e_k| >= 1 - SQUARE`.
const SQUARE: f64 = 1e-9;

/// A feature axis or a measuring direction lies along `e_k` when
/// `|a · e_k| >= 1 - ALONG`.
const ALONG: f64 = 1e-6;

/// A drawn end further than this (view mm) from the station the dimension
/// resolves to is reported off its station.
const OFF_STATION: f64 = 0.1;

/// Half a turn, with the slack a sampled coverage needs.
const HALF_TURN: f64 = std::f64::consts::PI - 1e-6;

/// The station-graph verdict of one sheet. See the module documentation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StationCompleteness {
    /// One entry per principal axis: X, Y, Z.
    pub per_axis: Vec<AxisCompleteness>,
    /// Faces no per-axis station can locate (angled planes, off-axis
    /// cylinders, free-form faces): never claimed complete.
    pub not_covered: Vec<u32>,
    /// Linear dimensions that resolve to no station pair, with the reason.
    pub unresolved: Vec<UnresolvedDimension>,
    /// Dimensions whose drawn ends land off the stations they measure.
    pub off_station: Vec<OffStation>,
    /// Blend faces exempt from location (located by the faces they join).
    pub blends_exempt: usize,
    /// Those faces, by id: what a reader checks an exemption against.
    #[serde(default)]
    pub blend_faces: Vec<u32>,
    /// The origin is the box minimum, not a datum of the part.
    pub synthetic_origin: bool,
    /// The verdict in words, one line per axis, then one for faces not
    /// covered: what the agent says and the sheet card shows.
    pub summary: Vec<String>,
}

/// The verdict in words: per axis, how many of its stations are located,
/// a tick or a cross, and the first groups located by nothing; then the
/// faces no axis station can locate.
fn summarise(per_axis: &[AxisCompleteness], not_covered: &[u32]) -> Vec<String> {
    let mut lines = Vec::new();
    for a in per_axis {
        let mut line = format!(
            "{} \u{00B7} {} of {} located {}",
            a.axis,
            a.located,
            a.stations,
            if a.missing.is_empty() {
                "\u{2713}"
            } else {
                "\u{2717}"
            }
        );
        for m in a.missing.iter().take(3) {
            let at = m
                .offsets
                .first()
                .map(|o| format!("{} = {}", a.axis.to_lowercase(), trim(*o)))
                .unwrap_or_default();
            let faces = m
                .faces
                .iter()
                .take(4)
                .map(|f| f.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            line.push_str(&format!(
                " \u{00B7} {at} (face{} {faces}) located by nothing",
                if m.faces.len() == 1 { "" } else { "s" }
            ));
        }
        if a.missing.len() > 3 {
            line.push_str(&format!(" \u{00B7} {} more", a.missing.len() - 3));
        }
        lines.push(line);
    }
    if !not_covered.is_empty() {
        lines.push(format!(
            "{} face{} square to no axis, not checked here",
            not_covered.len(),
            if not_covered.len() == 1 { "" } else { "s" }
        ));
    }
    lines
}

/// A length in mm as a drawing prints it: no trailing zeros.
fn trim(v: f64) -> String {
    let s = format!("{:.3}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

impl StationCompleteness {
    /// Every station on every axis is located from the origin.
    pub fn all_located(&self) -> bool {
        self.per_axis.iter().all(|a| a.missing.is_empty())
    }
}

/// The verdict on one axis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AxisCompleteness {
    /// "X", "Y" or "Z".
    pub axis: String,
    /// Stations of the part's own faces on this axis (box ends that are no
    /// face's station excluded).
    pub stations: usize,
    /// Of them, located from the origin.
    pub located: usize,
    /// Connected groups of stations.
    pub components: usize,
    /// `stations - components` over every station, box ends included.
    pub rank: usize,
    /// Each group not joined to the origin.
    pub missing: Vec<MissingStations>,
    /// Each stated dimension that closes a cycle.
    pub redundant: Vec<RedundantCycle>,
    /// Every join the verdict rests on: which two stations each dimension
    /// (or tangent tie) joins, and how it was resolved -- so a "located" can
    /// be audited, not taken on trust.
    #[serde(default)]
    pub joins: Vec<StationJoin>,
}

/// One edge of an axis's graph, as the verdict used it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StationJoin {
    /// The dimension's id, or what else joined the two ("diameter (tangent
    /// tie)", "hole table A1").
    pub source: String,
    /// The two stations' offsets from the origin (mm).
    pub offsets: [f64; 2],
    /// How the dimension resolved: "own faces", "from a box end", "from
    /// another station", "past a blend", "extent", "pitch", "hole table",
    /// "tangent tie".
    pub how: String,
}

/// A group of stations nothing on the sheet ties to the origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MissingStations {
    /// Offsets from the origin (mm) of the group's stations.
    pub offsets: Vec<f64>,
    /// The faces whose positions they are.
    pub faces: Vec<u32>,
}

/// A dimension that states what others already state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RedundantCycle {
    /// The dimension that closes the cycle, then the dimensions of the path
    /// it closes.
    pub dimensions: Vec<String>,
}

/// A linear dimension that resolves to no station pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnresolvedDimension {
    pub dimension: String,
    pub label: String,
    pub why: String,
}

/// A dimension drawn off the stations it measures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OffStation {
    pub dimension: String,
    pub label: String,
    /// The drawn ends, along the dimension (view mm).
    pub drawn: [f64; 2],
    /// Where the stations it measures project to (view mm).
    pub stations: [f64; 2],
}

/// One station on one axis.
#[derive(Debug, Clone)]
struct Station {
    offset: f64,
    faces: BTreeSet<u32>,
    /// The planes square to the axis at this station.
    planes: BTreeSet<u32>,
    /// The faces whose own axis (or centre) is this station.
    centres: BTreeSet<u32>,
    box_end: Option<BoxEnd>,
    /// No face is at this station: a box end alone.
    synthetic: bool,
}

impl Station {
    /// The face a dimension to this station names: a plane before a feature
    /// axis (a tangent line alone names none -- its axis is the statement).
    fn named_face(&self) -> Option<u32> {
        self.planes
            .iter()
            .next()
            .or_else(|| self.centres.iter().next())
            .copied()
    }
}

/// What puts a face at a station.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    Plane,
    Centre,
    Tangent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoxEnd {
    Min,
    Max,
}

/// An edge of one axis's graph.
#[derive(Debug, Clone)]
struct Edge {
    a: usize,
    b: usize,
    /// The dimension (or tie) it comes from.
    source: String,
    /// A statement on the sheet; `false` for a tangent's tie to its axis.
    stated: bool,
    /// How it was resolved (see [`StationJoin::how`]).
    how: &'static str,
}

/// What each face of the part is, for the station graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FaceRole {
    Station,
    Blend,
    Chamfer,
    NotCovered,
}

struct Union {
    parent: Vec<usize>,
}

impl Union {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }
    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }
    /// `true` when `a` and `b` were in different groups.
    fn join(&mut self, a: usize, b: usize) -> bool {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return false;
        }
        self.parent[ra] = rb;
        true
    }
}

fn unit(v: [f64; 3]) -> Option<[f64; 3]> {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (n > 1e-12).then(|| [v[0] / n, v[1] / n, v[2] / n])
}

/// The principal axis `v` lies along, if any.
fn along(v: [f64; 3], slack: f64) -> Option<usize> {
    let u = unit(v)?;
    (0..3).find(|&k| u[k].abs() >= 1.0 - slack)
}

/// The stations of one axis, sorted, merged within `merge`.
struct AxisStations {
    st: Vec<Station>,
}

impl AxisStations {
    fn build(
        mut raw: Vec<(f64, u32, At)>,
        merge: f64,
        box_lo: f64,
        box_hi: f64,
        end_tol: f64,
    ) -> Self {
        raw.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut st: Vec<Station> = Vec::new();
        for (offset, face, at) in raw {
            if !st.last().is_some_and(|last| offset - last.offset <= merge) {
                st.push(Station {
                    offset,
                    faces: BTreeSet::new(),
                    planes: BTreeSet::new(),
                    centres: BTreeSet::new(),
                    box_end: None,
                    synthetic: false,
                });
            }
            if let Some(last) = st.last_mut() {
                last.faces.insert(face);
                match at {
                    At::Plane => {
                        last.planes.insert(face);
                    }
                    At::Centre => {
                        last.centres.insert(face);
                    }
                    At::Tangent => {}
                }
            }
        }
        for (end, which) in [(box_lo, BoxEnd::Min), (box_hi, BoxEnd::Max)] {
            match st.iter_mut().find(|s| (s.offset - end).abs() <= end_tol) {
                Some(s) => s.box_end = Some(which),
                None => st.push(Station {
                    offset: end,
                    faces: BTreeSet::new(),
                    planes: BTreeSet::new(),
                    centres: BTreeSet::new(),
                    box_end: Some(which),
                    synthetic: true,
                }),
            }
        }
        st.sort_by(|a, b| {
            a.offset
                .partial_cmp(&b.offset)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        Self { st }
    }

    /// The station nearest `x` within `tol`.
    fn nearest(&self, x: f64, tol: f64) -> Option<usize> {
        let mut best: Option<(usize, f64)> = None;
        for (i, s) in self.st.iter().enumerate() {
            let d = (s.offset - x).abs();
            if d <= tol && best.is_none_or(|(_, bd)| d < bd) {
                best = Some((i, d));
            }
        }
        best.map(|(i, _)| i)
    }

    fn box_end(&self, which: BoxEnd) -> Option<usize> {
        self.st.iter().position(|s| s.box_end == Some(which))
    }
}

/// How a view draws one model axis: the view coordinate along a direction
/// `u` of the point at offset `o` on that axis is `scale * o + shift`.
fn view_axis(projection: ProjectionType, k: usize, u: [f64; 2]) -> Option<(f64, f64)> {
    let mut e = [0.0; 3];
    e[k] = 1.0;
    let p0 = super::projection::project_point(projection, Point3::new(0.0, 0.0, 0.0));
    let p1 = super::projection::project_point(projection, Point3::new(e[0], e[1], e[2]));
    let pk = [p1[0] - p0[0], p1[1] - p0[1]];
    let scale = pk[0] * u[0] + pk[1] * u[1];
    // The axis must project along the dimension, at true length: a principal
    // view, where the other two axes project square to it.
    if (scale.abs() - 1.0).abs() > 1e-6 {
        return None;
    }
    Some((scale, p0[0] * u[0] + p0[1] * u[1]))
}

/// The drawn ends `a`, `b` of a dimension in a view, along its own
/// direction, with the map from axis offsets to that coordinate. `None` when
/// the view does not draw the axis at true length along the dimension.
fn drawn_along(
    a: [f64; 2],
    b: [f64; 2],
    projection: ProjectionType,
    k: usize,
) -> Option<([f64; 2], (f64, f64))> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len = dx.hypot(dy);
    if len < 1e-12 {
        return None;
    }
    let u = [dx / len, dy / len];
    let map = view_axis(projection, k, u)?;
    Some(([a[0] * u[0] + a[1] * u[1], b[0] * u[0] + b[1] * u[1]], map))
}

/// Where a statement is drawn: what breaks ties between equally good
/// station pairs, and what a dimension drawn off its stations is reported
/// against.
#[derive(Debug, Clone, Copy)]
enum Drawn {
    /// On the sheet: its two ends in a view.
    View(ProjectionType, [f64; 2], [f64; 2]),
    /// In the dimension table: a row's two ends in the model,
    /// `anchor -/+ direction * value / 2` ([`super::dimensioning`]).
    Model([f64; 3], [f64; 3]),
}

/// One linear statement: a dimension on the sheet, or a row of the
/// dimension table the sheet is made from.
struct Statement<'a> {
    id: &'a str,
    kind: &'a str,
    label: &'a str,
    value: f64,
    entities: &'a [u32],
    dir3: Option<[f64; 3]>,
    drawn: Drawn,
}

impl<'a> Statement<'a> {
    fn of_dimension(d: &'a Dimension2d, projection: ProjectionType) -> Self {
        Self {
            id: &d.id,
            kind: &d.kind,
            label: &d.label,
            value: d.value,
            entities: &d.entities,
            dir3: d.dir3,
            drawn: Drawn::View(projection, d.a, d.b),
        }
    }

    fn of_record(r: &'a DimensionRecord) -> Self {
        let h = 0.5 * r.value;
        let (c, u) = (r.anchor, r.direction);
        Self {
            id: &r.id,
            kind: &r.kind,
            label: &r.label,
            value: r.value,
            entities: &r.entities,
            dir3: Some(r.direction),
            drawn: Drawn::Model(
                [c[0] - u[0] * h, c[1] - u[1] * h, c[2] - u[2] * h],
                [c[0] + u[0] * h, c[1] + u[1] * h, c[2] + u[2] * h],
            ),
        }
    }

    /// The drawn ends along axis `k`, with the map from axis offsets to
    /// that coordinate.
    fn drawn_along(&self, k: usize) -> Option<([f64; 2], (f64, f64))> {
        match self.drawn {
            Drawn::View(projection, a, b) => drawn_along(a, b, projection, k),
            Drawn::Model(p, q) => Some(([p[k], q[k]], (1.0, 0.0))),
        }
    }
}

/// Inputs every axis shares.
struct Part {
    /// Each face's box: `[min, max]`.
    face_box: HashMap<u32, ([f64; 3], [f64; 3])>,
    tol: f64,
}

/// The two stations a linear dimension measures on axis `k`, resolved through
/// its faces and its value; the drawn ends only break ties. `Err` names why
/// it does not resolve.
fn resolve(
    part: &Part,
    d: &Statement,
    k: usize,
    st: &AxisStations,
    drawn: Option<([f64; 2], (f64, f64))>,
) -> Result<(usize, usize, &'static str), String> {
    let value = d.value.abs();
    let tol = part.tol.max(1e-9 * value);
    let offs: Vec<f64> = st.st.iter().map(|s| s.offset).collect();
    // Distance of a station pair's projection from the drawn ends (0 when the
    // view does not tell): breaks ties between equally good pairs.
    let tie = |i: usize, j: usize| -> f64 {
        drawn.map_or(0.0, |(ends, (scale, shift))| {
            let (pi, pj) = (scale * offs[i] + shift, scale * offs[j] + shift);
            ((pi - ends[0]).abs() + (pj - ends[1]).abs())
                .min((pi - ends[1]).abs() + (pj - ends[0]).abs())
        })
    };

    if d.kind == "extent" || d.entities.is_empty() {
        if d.kind == "extent" {
            if let (Some(lo), Some(hi)) = (st.box_end(BoxEnd::Min), st.box_end(BoxEnd::Max)) {
                if ((offs[hi] - offs[lo]) - value).abs() <= tol.max(1e-6) {
                    return Ok((lo, hi, "extent"));
                }
            }
        }
        return Err(format!(
            "a {} with no faces that is not the part's extent along {}",
            d.kind, AXES[k]
        ));
    }

    let want: HashSet<u32> = d.entities.iter().copied().collect();
    let own: BTreeSet<usize> = st
        .st
        .iter()
        .enumerate()
        .filter(|(_, s)| s.faces.iter().any(|f| want.contains(f)))
        .map(|(i, _)| i)
        .collect();
    let mut ends = own.clone();
    for f in d.entities {
        if let Some((lo, hi)) = part.face_box.get(f) {
            for e in [lo[k], hi[k]] {
                if let Some(j) = st.nearest(e, part.tol) {
                    ends.insert(j);
                }
            }
        }
    }

    // Tier 0: both ends on the dimension's own faces; 1: one on a box end;
    // 2: one on any other station.
    let mut cands: Vec<(u8, f64, usize, usize)> = Vec::new();
    for &i in &ends {
        for target in [offs[i] + value, offs[i] - value] {
            let Some(j) = st.nearest(target, tol) else {
                continue;
            };
            if j == i {
                continue;
            }
            let tier = if ends.contains(&j) {
                0
            } else if st.st[j].box_end.is_some() {
                1
            } else {
                2
            };
            cands.push((tier, tie(i, j), i.min(j), i.max(j)));
        }
    }
    if cands.is_empty() {
        // A length stated between the planes a feature runs between, past
        // the blend or chamfer at its end (amendment 4: a filleted hub is 20
        // high, not its trimmed face's 16.5).
        let reach = (0.25 * value).clamp(1.0, 6.0);
        let mut near: BTreeSet<usize> = BTreeSet::new();
        for f in d.entities {
            if let Some((lo, hi)) = part.face_box.get(f) {
                for (i, &o) in offs.iter().enumerate() {
                    if (lo[k] - reach - tol..=lo[k] + tol).contains(&o)
                        || (hi[k] - tol..=hi[k] + reach + tol).contains(&o)
                    {
                        near.insert(i);
                    }
                }
            }
        }
        for &i in &near {
            if let Some(j) = st.nearest(offs[i] + value, tol) {
                if j != i && near.contains(&j) {
                    cands.push((3, tie(i, j), i.min(j), i.max(j)));
                }
            }
        }
    }
    cands.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
    });
    if let Some(&(tier, _, i, j)) = cands.first() {
        let how = match tier {
            0 => "own faces",
            1 => "from a box end",
            2 => "from another station",
            _ => "past a blend",
        };
        return Ok((i, j, how));
    }
    if matches!(d.kind, "position" | "location") && own.is_empty() {
        return Err(format!(
            "positions a face with no station on {} (a blend, or off-axis)",
            AXES[k]
        ));
    }
    Err(format!(
        "no two stations on {} are {} apart through its faces",
        AXES[k], value
    ))
}

/// Which faces the statements locate, name as a chamfer, or size as a blend:
/// what decides a face's role before any station is joined.
#[derive(Default)]
struct Named {
    locating: HashSet<u32>,
    chamfered: HashSet<u32>,
    sized_as_blend: HashSet<u32>,
}

impl Named {
    fn note(&mut self, kind: &str, entities: &[u32]) {
        if LINEAR.contains(&kind) || kind == "pcd" {
            self.locating.extend(entities.iter().copied());
        }
        if kind == "chamfer" {
            self.chamfered.extend(entities.iter().copied());
        }
        if kind == "radius" || super::dimensioning::is_blend_callout(kind) {
            self.sized_as_blend.extend(entities.iter().copied());
        }
    }
}

/// What the face graph gives before any statement: each face's role and,
/// per axis, its stations and the ties of cylinder tangents to their axes.
struct Stations {
    axes: Vec<AxisStations>,
    part: Part,
    role: BTreeMap<u32, FaceRole>,
    /// (axis, axis offset, tangent offset).
    ties: Vec<(usize, f64, f64)>,
    /// The principal axis each cylinder face's own axis lies along.
    cylinder_axis: HashMap<u32, usize>,
}

/// The stations of `solid`, its faces' roles decided by `named`. `None` when
/// the solid has no exact box (no geometry).
fn stations_of(model: &BRepModel, solid: SolidId, named: &Named) -> Option<Stations> {
    let (box_lo, box_hi) = crate::readable::dimensions::solid_exact_box(model, solid)?;
    let tol = model.tolerance().distance().max(1e-9);
    let aag = attributed_adjacency_graph(model, solid);
    let (locating, chamfered, sized_as_blend) =
        (&named.locating, &named.chamfered, &named.sized_as_blend);

    // How far round each cylinder goes (a blend covers less than half a turn).
    let mut coverage: HashMap<u32, f64> = HashMap::new();
    for wall in super::arcs::cylinder_walls(model, solid) {
        for f in &wall.faces {
            coverage.insert(*f, wall.coverage);
        }
    }

    let mut face_box: HashMap<u32, ([f64; 3], [f64; 3])> = HashMap::new();
    let mut raw: [Vec<(f64, u32, At)>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut ties: Vec<(usize, f64, f64)> = Vec::new();
    let mut role: BTreeMap<u32, FaceRole> = BTreeMap::new();
    let mut cylinder_axis: HashMap<u32, usize> = HashMap::new();
    for node in &aag.nodes {
        let f = node.face;
        if let FaceGeometry::Cylinder { axis, .. } = &node.geometry {
            if let Some(a) = along(*axis, ALONG) {
                cylinder_axis.insert(f, a);
            }
        }
        let Some(b) = crate::queries::region::face_world_box(model, f) else {
            role.insert(f, FaceRole::NotCovered);
            continue;
        };
        let (lo, hi) = ([b.min.x, b.min.y, b.min.z], [b.max.x, b.max.y, b.max.z]);
        face_box.insert(f, (lo, hi));
        let r = match &node.geometry {
            FaceGeometry::Plane { origin, normal } => match along(*normal, SQUARE) {
                Some(k) => {
                    raw[k].push((origin[k], f, At::Plane));
                    FaceRole::Station
                }
                None if chamfered.contains(&f) => FaceRole::Chamfer,
                None => FaceRole::NotCovered,
            },
            FaceGeometry::Cylinder {
                origin,
                axis,
                radius,
            } => match along(*axis, ALONG) {
                None => FaceRole::NotCovered,
                Some(a) => {
                    let covers = coverage.get(&f).copied().unwrap_or(std::f64::consts::TAU);
                    if covers < HALF_TURN && !locating.contains(&f) {
                        FaceRole::Blend
                    } else {
                        for k in (0..3).filter(|&k| k != a) {
                            raw[k].push((origin[k], f, At::Centre));
                            // A drawing dimensions to a tangent line too (104:
                            // "50.6" to the top of a pipe), where the face
                            // reaches it.
                            for t in [origin[k] - radius, origin[k] + radius] {
                                if (lo[k] - t).abs() <= 1e-6 || (hi[k] - t).abs() <= 1e-6 {
                                    raw[k].push((t, f, At::Tangent));
                                    ties.push((k, origin[k], t));
                                }
                            }
                        }
                        FaceRole::Station
                    }
                }
            },
            FaceGeometry::Cone { apex, axis, .. } => match along(*axis, ALONG) {
                None => FaceRole::NotCovered,
                Some(a) => {
                    for k in (0..3).filter(|&k| k != a) {
                        raw[k].push((apex[k], f, At::Centre));
                    }
                    FaceRole::Station
                }
            },
            FaceGeometry::Torus { center, axis, .. } => {
                if !locating.contains(&f) {
                    FaceRole::Blend
                } else {
                    match along(*axis, ALONG) {
                        None => FaceRole::NotCovered,
                        Some(a) => {
                            for k in (0..3).filter(|&k| k != a) {
                                raw[k].push((center[k], f, At::Centre));
                            }
                            FaceRole::Station
                        }
                    }
                }
            }
            FaceGeometry::Sphere { center, .. } => {
                if !locating.contains(&f) {
                    FaceRole::Blend
                } else {
                    for k in 0..3 {
                        raw[k].push((center[k], f, At::Centre));
                    }
                    FaceRole::Station
                }
            }
            // A kernel-made round sits on a fillet surface, not a plain
            // cylinder; it is a blend like any other, and so is any face a
            // radius or fillet callout states while no dimension locates it.
            FaceGeometry::Other { type_name } => {
                if (type_name.contains("Fillet") || sized_as_blend.contains(&f))
                    && !locating.contains(&f)
                {
                    FaceRole::Blend
                } else {
                    FaceRole::NotCovered
                }
            }
        };
        role.insert(f, r);
    }

    let axes: Vec<AxisStations> = (0..3)
        .map(|k| AxisStations::build(std::mem::take(&mut raw[k]), tol, box_lo[k], box_hi[k], 1e-6))
        .collect();
    Some(Stations {
        axes,
        part: Part {
            face_box,
            tol: tol.max(1e-6),
        },
        role,
        ties,
        cylinder_axis,
    })
}

impl Stations {
    /// The tangent ties: for connectivity, never statements.
    fn tie_edges(&self) -> [Vec<Edge>; 3] {
        let mut edges: [Vec<Edge>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for &(k, axis_at, tangent_at) in &self.ties {
            let st = &self.axes[k];
            if let (Some(i), Some(j)) = (
                st.nearest(axis_at, self.part.tol),
                st.nearest(tangent_at, self.part.tol),
            ) {
                if i != j {
                    edges[k].push(Edge {
                        a: i,
                        b: j,
                        source: "diameter (tangent tie)".to_string(),
                        stated: false,
                        how: "tangent tie",
                    });
                }
            }
        }
        edges
    }

    /// Join the two stations of every linear statement; one that does not
    /// resolve is listed with the reason. A dimension on the sheet drawn off
    /// its stations is reported in `off_station`.
    fn join(
        &self,
        statements: &[Statement],
        edges: &mut [Vec<Edge>; 3],
        unresolved: &mut Vec<UnresolvedDimension>,
        off_station: &mut Vec<OffStation>,
    ) {
        let part = &self.part;
        for d in statements {
            if !LINEAR.contains(&d.kind) {
                continue;
            }
            let Some(k) = d.dir3.and_then(|v| along(v, ALONG)) else {
                unresolved.push(UnresolvedDimension {
                    dimension: d.id.to_string(),
                    label: d.label.to_string(),
                    why: "measured along no principal axis".to_string(),
                });
                continue;
            };
            let st = &self.axes[k];
            if d.kind == "pitch" {
                // A pitch locates every member of its pattern (amendment 8):
                // the members' axis stations, equally spaced, are one orbit.
                let mut members: Vec<usize> = d
                    .entities
                    .iter()
                    .filter_map(|f| {
                        let (lo, hi) = part.face_box.get(f)?;
                        st.nearest(0.5 * (lo[k] + hi[k]), part.tol.max(1e-6))
                    })
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                members.sort_by(|a, b| {
                    st.st[*a]
                        .offset
                        .partial_cmp(&st.st[*b].offset)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                if members.len() >= 2 {
                    for (n, pair) in members.windows(2).enumerate() {
                        edges[k].push(Edge {
                            a: pair[0],
                            b: pair[1],
                            source: d.id.to_string(),
                            // The callout states the pitch once.
                            stated: n == 0,
                            how: "pitch",
                        });
                    }
                    continue;
                }
            }
            let drawn = d.drawn_along(k);
            match resolve(part, d, k, st, drawn) {
                Ok((i, j, how)) => {
                    edges[k].push(Edge {
                        a: i,
                        b: j,
                        source: d.id.to_string(),
                        stated: true,
                        how,
                    });
                    // Only a sheet's drawn ends can be drawn off: a table
                    // row's ends are where the row measures.
                    let on_sheet = matches!(d.drawn, Drawn::View(..));
                    if let (true, Some((ends, (scale, shift)))) = (on_sheet, drawn) {
                        let (pi, pj) = (
                            scale * st.st[i].offset + shift,
                            scale * st.st[j].offset + shift,
                        );
                        let off = ((pi - ends[0]).abs().max((pj - ends[1]).abs()))
                            .min((pi - ends[1]).abs().max((pj - ends[0]).abs()));
                        if off > OFF_STATION && how != "from another station" {
                            off_station.push(OffStation {
                                dimension: d.id.to_string(),
                                label: d.label.to_string(),
                                drawn: ends,
                                stations: [pi, pj],
                            });
                        }
                    }
                }
                Err(why) => unresolved.push(UnresolvedDimension {
                    dimension: d.id.to_string(),
                    label: d.label.to_string(),
                    why,
                }),
            }
        }
    }

    /// Hole-table rows: the hole's axis joined to the table's datum along
    /// both table axes, each row under its own convention (amendment 6). The
    /// row's two offsets are tried on each axis square to the hole, either
    /// sign, preferring a box end as the datum.
    fn join_hole_sites(&self, drawing: &Drawing, edges: &mut [Vec<Edge>; 3]) {
        let tol = self.part.tol.max(1e-6);
        for site in &drawing.hole_sites {
            let Some(c) = site.world_centre else {
                continue;
            };
            let Some(hole_axis) = site
                .face_entities
                .iter()
                .find_map(|f| self.cylinder_axis.get(f).copied())
            else {
                continue;
            };
            for k in (0..3).filter(|&k| k != hole_axis) {
                let st = &self.axes[k];
                let Some(i) = st.nearest(c[k], tol) else {
                    continue;
                };
                let mut best: Option<(bool, usize)> = None;
                for v in [site.x_mm, site.y_mm] {
                    for target in [c[k] - v, c[k] + v] {
                        if let Some(j) = st.nearest(target, tol) {
                            let on_box = st.st[j].box_end.is_some();
                            if best.is_none_or(|(b_on_box, _)| on_box && !b_on_box) {
                                best = Some((on_box, j));
                            }
                        }
                    }
                }
                if let Some((_, j)) = best {
                    if j != i {
                        edges[k].push(Edge {
                            a: j,
                            b: i,
                            source: format!("hole table {}", site.tag),
                            stated: true,
                            how: "hole table",
                        });
                    }
                }
            }
        }
    }

    /// A hole's callout (or its hole-table row) states the hole's depths along
    /// its axis from the entry face, so the counterbore's floor and a flat
    /// floor are located by it. A drill point's floor is a cone, not a station,
    /// and a countersink states no axial length. Each pair of stations is
    /// joined once: holes of one size share their floors' stations, and each
    /// hole states its own depth, which closes no chain.
    fn join_hole_depths(&self, stacks: &[&HoleStack], edges: &mut [Vec<Edge>; 3]) {
        let tol = self.part.tol.max(1e-6);
        let mut joined: HashSet<(usize, usize, usize)> = HashSet::new();
        for s in stacks {
            let Some(k) = along(s.axis, ALONG) else {
                continue;
            };
            let st = &self.axes[k];
            let entry = s.entry_point[k];
            let Some(i) = st.nearest(entry, tol) else {
                continue;
            };
            let sign = s.axis[k].signum();
            let mut depths: Vec<(f64, &str)> = Vec::new();
            if let Some(cb) = &s.counterbore {
                depths.push((cb.depth, "counterbore depth"));
            }
            if let (false, Some(d), None) = (s.through, s.depth, s.drill_point_deg) {
                depths.push((d, "depth"));
            }
            for (depth, what) in depths {
                let Some(j) = st.nearest(entry + sign * depth, tol) else {
                    continue;
                };
                if i != j && joined.insert((k, i.min(j), i.max(j))) {
                    edges[k].push(Edge {
                        a: i,
                        b: j,
                        source: format!("hole {} {what}", s.drill_label),
                        stated: true,
                        how: "hole depth",
                    });
                }
            }
        }
    }

    /// Per axis, every station's group, and the group of the origin (the box
    /// minimum).
    fn groups(&self, k: usize, edges: &[Edge]) -> (Union, usize, usize) {
        let st = &self.axes[k];
        let mut all = Union::new(st.st.len());
        for e in edges {
            all.join(e.a, e.b);
        }
        let origin = st.box_end(BoxEnd::Min).unwrap_or(0);
        let root = all.find(origin);
        (all, origin, root)
    }

    /// The verdict, axis by axis, on the stations `edges` join.
    fn verdict(
        &self,
        edges: &[Vec<Edge>; 3],
        unresolved: Vec<UnresolvedDimension>,
        off_station: Vec<OffStation>,
    ) -> StationCompleteness {
        let mut per_axis = Vec::with_capacity(3);
        for k in 0..3 {
            let st = &self.axes[k];
            let n = st.st.len();
            let (mut all, origin, root) = self.groups(k, &edges[k]);
            // Redundancy counts only the sheet's own statements.
            let mut stated = Union::new(n);
            let mut tree: Vec<Vec<(usize, String)>> = vec![Vec::new(); n];
            let mut redundant = Vec::new();
            for e in edges[k].iter().filter(|e| e.stated) {
                if stated.join(e.a, e.b) {
                    tree[e.a].push((e.b, e.source.clone()));
                    tree[e.b].push((e.a, e.source.clone()));
                } else {
                    let mut dimensions = vec![e.source.clone()];
                    dimensions.extend(path(&tree, e.a, e.b));
                    redundant.push(RedundantCycle { dimensions });
                }
            }
            let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
            for i in 0..n {
                let r = all.find(i);
                groups.entry(r).or_default().push(i);
            }
            let origin_at = st.st.get(origin).map_or(0.0, |s| s.offset);
            let mut missing = Vec::new();
            for (r, members) in &groups {
                if *r == root {
                    continue;
                }
                let faces: BTreeSet<u32> = members
                    .iter()
                    .flat_map(|&i| st.st[i].faces.iter().copied())
                    .collect();
                if faces.is_empty() {
                    continue;
                }
                missing.push(MissingStations {
                    offsets: members
                        .iter()
                        .map(|&i| st.st[i].offset - origin_at)
                        .collect(),
                    faces: faces.into_iter().collect(),
                });
            }
            let real = st.st.iter().filter(|s| !s.synthetic).count();
            let located = st
                .st
                .iter()
                .enumerate()
                .filter(|(i, s)| !s.synthetic && all.find(*i) == root)
                .count();
            let joins = edges[k]
                .iter()
                .map(|e| StationJoin {
                    source: e.source.clone(),
                    offsets: [st.st[e.a].offset - origin_at, st.st[e.b].offset - origin_at],
                    how: e.how.to_string(),
                })
                .collect();
            per_axis.push(AxisCompleteness {
                axis: AXES[k].to_string(),
                stations: real,
                located,
                components: groups.len(),
                rank: n - groups.len(),
                missing,
                redundant,
                joins,
            });
        }

        let not_covered: Vec<u32> = self
            .role
            .iter()
            .filter(|(_, r)| **r == FaceRole::NotCovered)
            .map(|(f, _)| *f)
            .collect();
        let summary = summarise(&per_axis, &not_covered);
        let blend_faces: Vec<u32> = self
            .role
            .iter()
            .filter(|(_, r)| **r == FaceRole::Blend)
            .map(|(f, _)| *f)
            .collect();
        StationCompleteness {
            per_axis,
            not_covered,
            unresolved,
            off_station,
            blends_exempt: blend_faces.len(),
            blend_faces,
            synthetic_origin: true,
            summary,
        }
    }
}

/// The station graph of `drawing`, a sheet of `solid`. `None` when the solid
/// has no exact box (no geometry).
pub fn station_completeness(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
) -> Option<StationCompleteness> {
    station_completeness_with(model, solid, drawing, None)
}

/// [`station_completeness`], with the dimension table the sheet was made
/// from: a counted callout ("12× 6", [`super::dimensioning::count_pattern_lengths`])
/// states every member it names, so each member's stations are joined
/// too, not only the head's. Without the table, only the head's.
pub(crate) fn station_completeness_with(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
    table: Option<&[DimensionRecord]>,
) -> Option<StationCompleteness> {
    // The dimensions, each once (a dimension may be drawn in several views),
    // with the projection of the first view that draws it.
    let mut dims: Vec<(&Dimension2d, ProjectionType)> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for view in &drawing.views {
        for d in &view.dimensions {
            if seen.insert(d.id.as_str()) {
                dims.push((d, view.projection));
            }
        }
    }

    // The members a counted linear callout states besides its head.
    let by_identity: HashMap<String, &DimensionRecord> = table
        .unwrap_or_default()
        .iter()
        .map(|r| (super::dimensioning::record_identity(r), r))
        .collect();
    let mut members: Vec<&DimensionRecord> = Vec::new();
    for (d, _) in &dims {
        if d.members.len() < 2 || !LINEAR.contains(&d.kind.as_str()) {
            continue;
        }
        let own = super::dimensioning::dimension_identity(d);
        members.extend(
            d.members
                .iter()
                .filter(|m| **m != own)
                .filter_map(|m| by_identity.get(m).copied()),
        );
    }

    let mut named = Named::default();
    for (d, _) in &dims {
        named.note(&d.kind, &d.entities);
    }
    for r in &members {
        named.note(&r.kind, &r.entities);
    }
    for site in &drawing.hole_sites {
        named.locating.extend(site.face_entities.iter().copied());
    }
    let stations = stations_of(model, solid, &named)?;

    let statements: Vec<Statement> = dims
        .iter()
        .map(|(d, projection)| Statement::of_dimension(d, *projection))
        .chain(members.iter().map(|r| Statement::of_record(r)))
        .collect();
    let mut edges = stations.tie_edges();
    let (mut unresolved, mut off_station) = (Vec::new(), Vec::new());
    stations.join(&statements, &mut edges, &mut unresolved, &mut off_station);
    stations.join_hole_sites(drawing, &mut edges);
    // The holes whose callout or table row is on the sheet state their depths.
    let stated: HashSet<u32> = drawing
        .hole_sites
        .iter()
        .flat_map(|site| site.face_entities.iter().copied())
        .chain(
            dims.iter()
                .filter(|(d, _)| d.kind == "hole_callout")
                .flat_map(|(d, _)| d.entities.iter().copied()),
        )
        .collect();
    let stacks: Vec<&HoleStack> = drawing
        .hole_features
        .iter()
        .flat_map(|h| h.stacks.iter())
        .filter(|s| s.faces().iter().any(|f| stated.contains(f)))
        .collect();
    stations.join_hole_depths(&stacks, &mut edges);
    Some(stations.verdict(&edges, unresolved, off_station))
}

/// The datum kind ([`crate::readable::DatumDescriptor::kind`]) of a
/// dimension the station graph owes ([`owed_dimensions`]): measured from the
/// part's end along its axis -- the box minimum, at the face there when the
/// end is a face.
pub(crate) const STATION_DATUM: &str = "station";

/// A dimension the station graph owes ([`owed_dimensions`]).
pub(crate) fn is_owed_dimension(datum: Option<&crate::readable::DatumDescriptor>) -> bool {
    datum.is_some_and(|d| d.kind == STATION_DATUM)
}

/// The dimensions `table` owes the part (spec step 3): the station graph of
/// the table itself, and, for every group of stations on an axis that
/// nothing in the table ties to the origin, ONE length from the origin to
/// it -- a baseline from the part's end, the convention the table's own
/// locations already follow (every bore is located from the part corner).
/// Each group is joined once, to the origin, so no cycle is closed: run on
/// the table with these added, it owes nothing.
///
/// The length runs to a plane of the group nearest the origin, or failing a
/// plane to a feature axis; it names that face and the face at the origin
/// (none when the origin is the box end alone: a rounded or slanted end),
/// and is measured from the origin. A group with no plane and no feature
/// axis (a tangent line alone) is left to the certificate, which names it.
/// `holes` are the part's hole stacks: the sheet states each one, callout or
/// table row, depths included, so their floors are not owed again.
pub(crate) fn owed_dimensions(
    model: &BRepModel,
    solid: SolidId,
    table: &[DimensionRecord],
    holes: &[&HoleStack],
) -> Vec<DimensionRecord> {
    let mut named = Named::default();
    for r in table {
        named.note(&r.kind, &r.entities);
    }
    let Some(stations) = stations_of(model, solid, &named) else {
        return Vec::new();
    };
    let statements: Vec<Statement> = table.iter().map(Statement::of_record).collect();
    let mut edges = stations.tie_edges();
    let (mut unresolved, mut off_station) = (Vec::new(), Vec::new());
    stations.join(&statements, &mut edges, &mut unresolved, &mut off_station);
    stations.join_hole_depths(holes, &mut edges);

    let unit = model.document_unit();
    let unit_suffix = unit.suffix();
    let mut out = Vec::new();
    for k in 0..3 {
        let st = &stations.axes[k];
        let (mut all, origin, root) = stations.groups(k, &edges[k]);
        let Some(origin_station) = st.st.get(origin) else {
            continue;
        };
        let datum_at = origin_station.offset;
        let datum_face = origin_station.named_face();
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for i in 0..st.st.len() {
            let r = all.find(i);
            if r != root {
                groups.entry(r).or_default().push(i);
            }
        }
        for members in groups.values() {
            let nearest = |of: &dyn Fn(&Station) -> bool| {
                members
                    .iter()
                    .copied()
                    .filter(|&i| of(&st.st[i]))
                    .min_by(|&a, &b| {
                        (st.st[a].offset - datum_at)
                            .abs()
                            .partial_cmp(&(st.st[b].offset - datum_at).abs())
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
            };
            let Some(target) =
                nearest(&|s| !s.planes.is_empty()).or_else(|| nearest(&|s| !s.centres.is_empty()))
            else {
                continue;
            };
            let Some(face) = st.st[target].named_face() else {
                continue;
            };
            let target_at = st.st[target].offset;
            let value = (target_at - datum_at).abs();
            if value <= stations.part.tol {
                continue;
            }
            // Drawn at the target face: its middle across the axis, the two
            // stations along it -- from the origin to the target.
            let Some((lo, hi)) = stations.part.face_box.get(&face) else {
                continue;
            };
            let mut anchor = [
                0.5 * (lo[0] + hi[0]),
                0.5 * (lo[1] + hi[1]),
                0.5 * (lo[2] + hi[2]),
            ];
            anchor[k] = 0.5 * (target_at + datum_at);
            let mut direction = [0.0; 3];
            direction[k] = if target_at >= datum_at { 1.0 } else { -1.0 };
            let mut origin_point = anchor;
            origin_point[k] = datum_at;
            let entities: Vec<u32> = std::iter::once(face).chain(datum_face).collect();
            out.push(DimensionRecord {
                id: format!("st{}{}", AXES[k].to_lowercase(), out.len()),
                kind: "length".to_string(),
                value,
                unit: unit_suffix.to_string(),
                label: format!("L {}", unit.format_len_bare(value)),
                pid: crate::readable::dimensions::feature_dim_pid(model, &entities, STATION_DATUM),
                entities,
                anchor,
                direction,
                axis: None,
                datum: Some(crate::readable::DatumDescriptor {
                    kind: STATION_DATUM.to_string(),
                    name: match datum_face {
                        Some(f) => format!("face {f}"),
                        None => format!("part end ({} min)", AXES[k]),
                    },
                    origin: origin_point,
                }),
            });
        }
    }
    out
}

/// Why a dimension the station graph owes no longer re-measures.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum StationRemeasure {
    /// A face it names is gone.
    Dangling(String),
    /// A face it names no longer stands square to its axis.
    Moved(String),
}

/// Re-measure, on the live model, a dimension [`owed_dimensions`] made: the
/// distance along its axis between its first face's station and its datum --
/// its second face's station, or the part's box minimum when it names one
/// face.
pub(crate) fn remeasure_owed(
    model: &BRepModel,
    solid: SolidId,
    entities: &[u32],
    dir3: Option<[f64; 3]>,
) -> Result<f64, StationRemeasure> {
    let k = dir3
        .and_then(|v| along(v, ALONG))
        .ok_or_else(|| StationRemeasure::Moved("measured along no principal axis".to_string()))?;
    let aag = attributed_adjacency_graph(model, solid);
    let station = |f: u32| -> Result<f64, StationRemeasure> {
        let node = aag
            .nodes
            .iter()
            .find(|n| n.face == f)
            .ok_or_else(|| StationRemeasure::Dangling(format!("face {f} is gone")))?;
        let on_k = |a: &[f64; 3]| along(*a, ALONG).is_some_and(|i| i != k);
        match &node.geometry {
            FaceGeometry::Plane { origin, normal } if along(*normal, SQUARE) == Some(k) => {
                Ok(origin[k])
            }
            FaceGeometry::Cylinder { origin, axis, .. } if on_k(axis) => Ok(origin[k]),
            FaceGeometry::Cone { apex, axis, .. } if on_k(axis) => Ok(apex[k]),
            FaceGeometry::Torus { center, axis, .. } if on_k(axis) => Ok(center[k]),
            FaceGeometry::Sphere { center, .. } => Ok(center[k]),
            _ => Err(StationRemeasure::Moved(format!(
                "face {f} no longer stands at a station on {}",
                AXES[k]
            ))),
        }
    };
    let (Some(&first), rest) = (entities.first(), entities.get(1)) else {
        return Err(StationRemeasure::Dangling("it names no face".to_string()));
    };
    let at = station(first)?;
    let from = match rest {
        Some(&f) => station(f)?,
        None => {
            crate::readable::dimensions::solid_exact_box(model, solid)
                .ok_or_else(|| StationRemeasure::Dangling("the part has no box".to_string()))?
                .0[k]
        }
    };
    Ok((at - from).abs())
}

/// The dimensions on the spanning-tree path from `a` to `b`.
fn path(tree: &[Vec<(usize, String)>], a: usize, b: usize) -> Vec<String> {
    let mut prev: HashMap<usize, Option<(usize, String)>> = HashMap::from([(a, None)]);
    let mut queue = VecDeque::from([a]);
    while let Some(x) = queue.pop_front() {
        if x == b {
            break;
        }
        for (y, source) in &tree[x] {
            if !prev.contains_key(y) {
                prev.insert(*y, Some((x, source.clone())));
                queue.push_back(*y);
            }
        }
    }
    let mut out = Vec::new();
    let mut x = b;
    while let Some(Some((p, source))) = prev.get(&x) {
        out.push(source.clone());
        x = *p;
    }
    out
}

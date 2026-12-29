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
//! A turned profile has stations no plane marks:
//! - where two coaxial turned faces meet (a hub's taper and its weld end) the
//!   circle between them is a station along their axis: a **rim**;
//! - each end of a turned cone is a circle whose radius is a station on the
//!   other two axes, tied to the cone's axis only by a stated diameter of
//!   that end (a cylinder's tangents are tied unconditionally: its one
//!   diameter is owed by the dimension table, [`super::completeness`]);
//! - a cone's angle relates its length and its two end radii, so with the
//!   angle stated any two of the three give the third (ISO 3040); all three
//!   known besides makes the angle redundant.
//!
//! Chamfer cones, blends and the faces of a drilled hole (counterbore,
//! countersink, drill point: its callout states its form) have no rims and
//! no cone ends.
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
//! certificate re-measures each one on the live model (`remeasure_owed`). A
//! length owed to a rim names the rim's two faces, then the datum's face.
//!
//! A slanted face's ends ([`super::slants`]) are stations on the two axes it
//! is seen in, and a length owed to one names the slant, the flat face it
//! ends at, then the datum's face.
//!
//! The verdict still does not change `complete` (that is step 3b).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use super::dimensioning::Dimension2d;
use super::hole_features::{HoleFeatures, HoleStack};
use super::types::{Drawing, ProjectionType};
use crate::math::Point3;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::readable::adjacency::{
    attributed_adjacency_graph, rim_circle, AttributedAdjacencyGraph, FaceGeometry,
};
use crate::readable::DimensionRecord;

const AXES: [&str; 3] = ["X", "Y", "Z"];

/// Dimension kinds that join two stations along one axis.
const LINEAR: [&str; 5] = ["extent", "length", "position", "location", "pitch"];

/// A plane is square to an axis when `|n · e_k| >= 1 - SQUARE`.
const SQUARE: f64 = 1e-9;

/// A feature axis or a measuring direction lies along `e_k` when
/// `|a · e_k| >= 1 - ALONG`.
pub(super) const ALONG: f64 = 1e-6;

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
pub(super) fn summarise(per_axis: &[AxisCompleteness], not_covered: &[u32]) -> Vec<String> {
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
    /// "hole depth", "tangent tie"; a cone's end tied to its axis by a stated
    /// diameter, "cone diameter"; what a cone's stated angle gives, "cone
    /// angle".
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
pub(super) struct Station {
    pub(super) offset: f64,
    pub(super) faces: BTreeSet<u32>,
    /// The planes square to the axis at this station.
    pub(super) planes: BTreeSet<u32>,
    /// The faces whose own axis (or centre) is this station.
    pub(super) centres: BTreeSet<u32>,
    /// The circles at this station where two coaxial turned faces meet (a
    /// hub's taper and its weld end), each by its two faces, ascending.
    pub(super) rims: BTreeSet<(u32, u32)>,
    /// The edges at this station where a slanted face ends, each by the slant
    /// and the flat face it meets.
    pub(super) slant_ends: BTreeSet<(u32, u32)>,
    pub(super) box_end: Option<BoxEnd>,
    /// No face is at this station: a box end alone.
    pub(super) synthetic: bool,
}

impl Station {
    /// The face a dimension to this station names: a plane before a feature
    /// axis (a tangent line alone names none -- its axis is the statement).
    pub(super) fn named_face(&self) -> Option<u32> {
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
    /// A tangent line of a cylinder, or the edge of a cone's end circle seen
    /// side on: a size from the axis, never a statement by itself.
    Tangent,
    /// The plane of a circle where this face meets the coaxial turned face
    /// named.
    Rim(u32),
    /// The edge a slanted face ends at, on the flat face named.
    End(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BoxEnd {
    Min,
    Max,
}

/// An edge of one axis's graph.
#[derive(Debug, Clone)]
pub(super) struct Edge {
    pub(super) a: usize,
    pub(super) b: usize,
    /// The dimension (or tie) it comes from.
    pub(super) source: String,
    /// A statement on the sheet; `false` for a tangent's tie to its axis.
    pub(super) stated: bool,
    /// How it was resolved (see [`StationJoin::how`]).
    pub(super) how: &'static str,
}

/// What each face of the part is, for the station graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FaceRole {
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
pub(super) fn along(v: [f64; 3], slack: f64) -> Option<usize> {
    let u = unit(v)?;
    (0..3).find(|&k| u[k].abs() >= 1.0 - slack)
}

/// The stations of one axis, sorted, merged within `merge`.
pub(super) struct AxisStations {
    pub(super) st: Vec<Station>,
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
                    rims: BTreeSet::new(),
                    slant_ends: BTreeSet::new(),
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
                    At::Rim(other) => {
                        last.faces.insert(other);
                        last.rims.insert((face.min(other), face.max(other)));
                    }
                    At::End(other) => {
                        last.faces.insert(other);
                        last.slant_ends.insert((face, other));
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
                    rims: BTreeSet::new(),
                    slant_ends: BTreeSet::new(),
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
    pub(super) fn nearest(&self, x: f64, tol: f64) -> Option<usize> {
        let mut best: Option<(usize, f64)> = None;
        for (i, s) in self.st.iter().enumerate() {
            let d = (s.offset - x).abs();
            if d <= tol && best.is_none_or(|(_, bd)| d < bd) {
                best = Some((i, d));
            }
        }
        best.map(|(i, _)| i)
    }

    pub(super) fn box_end(&self, which: BoxEnd) -> Option<usize> {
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

/// Where on axis `k` a dimension's two ends are drawn, in the part's own
/// coordinate. `None` when it does not run along `k`, or the view does not
/// draw that axis at true length along it.
pub(super) fn view_span(d: &Dimension2d, projection: ProjectionType, k: usize) -> Option<[f64; 2]> {
    if !LINEAR.contains(&d.kind.as_str()) || along(d.dir3?, ALONG) != Some(k) {
        return None;
    }
    let (ends, (scale, shift)) = drawn_along(d.a, d.b, projection, k)?;
    Some(ends.map(|e| (e - shift) / scale))
}

/// A centre line a view draws for a location scheme.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CentrePlaneInk {
    pub(super) view: usize,
    pub(super) axis: usize,
    /// Its place on that axis, in the part's own coordinate.
    pub(super) at: f64,
}

/// Every centre plane the sheet's views draw as a line, read off the line.
pub(super) fn centre_planes_drawn(drawing: &Drawing) -> Vec<CentrePlaneInk> {
    let mut out = Vec::new();
    for (view, v) in drawing.views.iter().enumerate() {
        let lines = v
            .centerlines
            .iter()
            .filter(|c| c.kind == super::centerlines::CENTRE_PLANE);
        for s in lines.flat_map(|c| &c.segments) {
            let (dx, dy) = (s[2] - s[0], s[3] - s[1]);
            let len = dx.hypot(dy);
            if len < 1e-12 {
                continue;
            }
            // Square to the line, the way the axis it marks runs.
            let u = [dy / len, -dx / len];
            let seen = (0..AXES.len()).find_map(|k| Some((k, view_axis(v.projection, k, u)?)));
            if let Some((axis, (scale, shift))) = seen {
                let at = (s[0] * u[0] + s[1] * u[1] - shift) / scale;
                out.push(CentrePlaneInk { view, axis, at });
            }
        }
    }
    out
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
    /// Made for a location scheme ([`SCHEME_DATUM`]).
    of_scheme: bool,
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
            of_scheme: is_scheme_dimension(d.datum.as_ref()),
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
            of_scheme: is_scheme_dimension(r.datum.as_ref()),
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
pub(super) struct Part {
    /// Each face's box: `[min, max]`.
    face_box: HashMap<u32, ([f64; 3], [f64; 3])>,
    pub(super) tol: f64,
}

impl Part {
    /// The middle of a face's box.
    pub(super) fn middle_of(&self, face: u32) -> Option<[f64; 3]> {
        let (lo, hi) = self.face_box.get(&face)?;
        Some([0, 1, 2].map(|i| 0.5 * (lo[i] + hi[i])))
    }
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
    /// Per face, the diameters stated on it, each with the dimension's id: a
    /// cone's end is tied to its axis by the diameter of that end.
    diameters: HashMap<u32, Vec<(f64, String)>>,
    /// Per cone face, the dimension stating its angle.
    angles: HashMap<u32, String>,
    /// The faces of every drilled hole of the part: the callout states the
    /// hole's form, so its faces have no rims and no cone ends.
    hole_faces: HashSet<u32>,
}

impl Named {
    fn note(&mut self, kind: &str, entities: &[u32], value: f64, id: &str) {
        if LINEAR.contains(&kind) || kind == "pcd" {
            self.locating.extend(entities.iter().copied());
        }
        if kind == "chamfer" {
            self.chamfered.extend(entities.iter().copied());
        }
        if kind == "radius" || super::dimensioning::is_blend_callout(kind) {
            self.sized_as_blend.extend(entities.iter().copied());
        }
        if kind == "diameter" {
            for f in entities {
                self.diameters
                    .entry(*f)
                    .or_default()
                    .push((value.abs(), id.to_string()));
            }
        }
        if kind == "angle" {
            for f in entities {
                self.angles.entry(*f).or_insert_with(|| id.to_string());
            }
        }
    }

    fn note_holes<'a>(&mut self, stacks: impl IntoIterator<Item = &'a HoleStack>) {
        for s in stacks {
            self.hole_faces.extend(s.faces());
        }
    }

    /// The dimension stating a diameter of `radius` on `face`, if any.
    fn diameter_of(&self, face: u32, radius: f64, tol: f64) -> Option<&str> {
        self.diameters.get(&face)?.iter().find_map(|(v, id)| {
            ((v - 2.0 * radius).abs() <= tol.max(1e-9 * v)).then_some(id.as_str())
        })
    }
}

/// A tangent tie: a size that joins a feature's axis station to a station on
/// its circle, for connectivity, never as a statement.
pub(super) struct Tie {
    pub(super) axis: usize,
    /// The feature axis's offset.
    pub(super) centre: f64,
    /// The circle's tangent line's offset.
    pub(super) tangent: f64,
    /// What sizes it: "diameter (tangent tie)" for a cylinder, the diameter
    /// dimension's id for a cone's end.
    pub(super) source: String,
    pub(super) how: &'static str,
    /// The round face it sizes.
    pub(super) face: u32,
    /// That face is a corner round ([`blend_by_shape`]).
    pub(super) blend: bool,
}

/// A turned cone of the part (no chamfer, no hole's countersink or drill
/// point), as the angle closure reads it.
pub(super) struct ConeFrustum {
    /// The principal axis its own axis lies along.
    pub(super) axis: usize,
    /// Its axis's offset on each principal axis (the one along `axis` unused).
    pub(super) centre: [f64; 3],
    /// Each end: its offset along `axis` and its radius.
    pub(super) ends: [(f64, f64); 2],
    /// The dimension stating its angle.
    pub(super) angle: Option<String>,
    /// The dimensions stating its end diameters.
    diameters: Vec<String>,
}

/// What the angle closure knows of one of a cone's three quantities (its
/// length, an end radius).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fact {
    /// Its stations are joined.
    Known,
    /// Its stations exist and are not joined: the angle may join them.
    Open,
    /// A station it needs is not there (the end meets a blend): nothing here
    /// can say whether it is known, so it is never counted as known.
    Unchecked,
}

/// What the face graph gives before any statement: each face's role and,
/// per axis, its stations and the ties of cylinder tangents to their axes.
pub(super) struct Stations {
    pub(super) axes: Vec<AxisStations>,
    pub(super) part: Part,
    pub(super) role: BTreeMap<u32, FaceRole>,
    pub(super) ties: Vec<Tie>,
    /// The principal axis each cylinder face's own axis lies along.
    pub(super) cylinder_axis: HashMap<u32, usize>,
    /// Where each slant's stated end is: the slant, the flat face it meets.
    slant_ends: HashMap<(u32, u32), [f64; 3]>,
    pub(super) cones: Vec<ConeFrustum>,
}

/// Is a face of this shape a blend (amendment 1)? A cylinder covering less
/// than half a turn (`coverage`, radians), any torus or sphere, and a
/// kernel-made fillet surface. The station graph exempts such a face unless
/// a dimension locates it; the guidance rulebook never reports one unseen
/// (`guidance::part`). One rule for both.
pub(crate) fn blend_by_shape(g: &FaceGeometry, coverage: f64) -> bool {
    match g {
        FaceGeometry::Cylinder { .. } => coverage < HALF_TURN,
        FaceGeometry::Torus { .. } | FaceGeometry::Sphere { .. } => true,
        FaceGeometry::Other { type_name } => type_name.contains("Fillet"),
        FaceGeometry::Plane { .. } | FaceGeometry::Cone { .. } => false,
    }
}

/// The turned axis of `solid`: the axis of the largest (by area) set of
/// coaxial cylinder and cone faces whose largest OUTSIDE cylinder (material
/// filling the axis, not a bore) bounds every vertex of the part across that
/// axis -- the part's outer boundary is a surface of revolution about it.
/// `None` for a part no such set bounds: a drilled block's bore is no outer
/// boundary, nor is a boss on a plate. `areas` is each face's area and
/// `points` the part's surface points (its mesh vertices).
pub(crate) fn part_turned_axis_with(
    model: &BRepModel,
    aag: &AttributedAdjacencyGraph,
    areas: &HashMap<u32, f64>,
    points: &[[f64; 3]],
) -> Option<([f64; 3], [f64; 3])> {
    let tol = model.tolerance().distance().max(1e-6);
    // Coaxial groups of turned faces: (axis line, faces).
    let mut groups: Vec<(
        ([f64; 3], [f64; 3]),
        Vec<&crate::readable::adjacency::AagNode>,
    )> = Vec::new();
    for node in &aag.nodes {
        let Some(line) = turned_axis(&node.geometry) else {
            continue;
        };
        match groups.iter_mut().find(|(l, _)| coaxial(*l, line, tol)) {
            Some((_, members)) => members.push(node),
            None => groups.push((line, vec![node])),
        }
    }
    let mut best: Option<(f64, ([f64; 3], [f64; 3]))> = None;
    for (line, members) in &groups {
        let outside = members
            .iter()
            .filter(|n| n.cavity == Some(false))
            .filter_map(|n| match n.geometry {
                FaceGeometry::Cylinder { radius, .. } => Some(radius),
                _ => None,
            })
            .fold(None, |m: Option<f64>, r| Some(m.map_or(r, |m| m.max(r))));
        let Some(r_out) = outside else {
            continue;
        };
        let (o, d) = *line;
        let bounds = points.iter().all(|p| {
            let w = [p[0] - o[0], p[1] - o[1], p[2] - o[2]];
            let s = w[0] * d[0] + w[1] * d[1] + w[2] * d[2];
            let r = [w[0] - s * d[0], w[1] - s * d[1], w[2] - s * d[2]];
            (r[0] * r[0] + r[1] * r[1] + r[2] * r[2]).sqrt() <= r_out + 1e3 * tol
        });
        if !bounds {
            continue;
        }
        let area: f64 = members
            .iter()
            .map(|n| areas.get(&n.face).copied().unwrap_or(0.0))
            .sum();
        if best.is_none_or(|(a, _)| area > a) {
            best = Some((area, *line));
        }
    }
    best.map(|(_, line)| line)
}

/// The turned axis of `solid` ([`part_turned_axis_with`]), its faces' areas
/// and its surface points read from one tessellation.
// gate: allow-ungated because production reads the turned axis through
// `guidance::part::part_facts`, which calls `part_turned_axis_with` on the
// tessellation and graph it already holds; this standalone form is the
// plan's named interface for a caller holding only the model.
pub fn part_turned_axis(model: &BRepModel, solid: SolidId) -> Option<([f64; 3], [f64; 3])> {
    let aag = attributed_adjacency_graph(model, solid);
    let mesh = crate::tessellation::tessellate_solid(
        model.solids.get(solid)?,
        model,
        &crate::tessellation::TessellationParams::default(),
    );
    let points: Vec<[f64; 3]> = mesh
        .vertices
        .iter()
        .map(|v| [v.position.x, v.position.y, v.position.z])
        .collect();
    let mut areas: HashMap<u32, f64> = HashMap::new();
    for (ti, t) in mesh.triangles.iter().enumerate() {
        let (Some(f), Some(a), Some(b), Some(c)) = (
            mesh.face_map.get(ti),
            points.get(t[0] as usize),
            points.get(t[1] as usize),
            points.get(t[2] as usize),
        ) else {
            continue;
        };
        *areas.entry(*f).or_insert(0.0) += triangle_area(*a, *b, *c);
    }
    part_turned_axis_with(model, &aag, &areas, &points)
}

/// The area of the triangle `a b c`.
pub(crate) fn triangle_area(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> f64 {
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let x = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    0.5 * (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt()
}

/// The axis line `(point, unit direction)` of a cylinder or cone.
fn turned_axis(g: &FaceGeometry) -> Option<([f64; 3], [f64; 3])> {
    match g {
        FaceGeometry::Cylinder { .. } | FaceGeometry::Cone { .. } => {
            let (o, d) = g.axis_line()?;
            Some((o, unit(d)?))
        }
        _ => None,
    }
}

/// Do two axis lines coincide (within `tol`)?
fn coaxial((o1, d1): ([f64; 3], [f64; 3]), (o2, d2): ([f64; 3], [f64; 3]), tol: f64) -> bool {
    let dot = d1[0] * d2[0] + d1[1] * d2[1] + d1[2] * d2[2];
    if dot.abs() < 1.0 - 1e-9 {
        return false;
    }
    let w = [o2[0] - o1[0], o2[1] - o1[1], o2[2] - o1[2]];
    let s = w[0] * d1[0] + w[1] * d1[1] + w[2] * d1[2];
    let r = [w[0] - s * d1[0], w[1] - s * d1[1], w[2] - s * d1[2]];
    (r[0] * r[0] + r[1] * r[1] + r[2] * r[2]).sqrt() <= tol
}

/// The rims of `aag`'s turned faces: for each station-role cylinder or cone
/// along a principal axis, every circle where it meets a coaxial one, as
/// `(axis, offset, face, the other face)`. Faces in `skip` (chamfers, a
/// drilled hole's faces) have none.
fn rims_of(
    model: &BRepModel,
    aag: &AttributedAdjacencyGraph,
    role: &BTreeMap<u32, FaceRole>,
    skip: &dyn Fn(u32) -> bool,
    tol: f64,
) -> Vec<(usize, f64, u32, u32)> {
    let turned = |f: u32| -> Option<([f64; 3], [f64; 3])> {
        if role.get(&f) != Some(&FaceRole::Station) || skip(f) {
            return None;
        }
        turned_axis(&aag.node(f)?.geometry)
    };
    let mut out = Vec::new();
    for node in &aag.nodes {
        let f = node.face;
        let Some(line) = turned(f) else {
            continue;
        };
        let Some(a) = along(line.1, ALONG) else {
            continue;
        };
        for (arc, other) in aag.neighbours(f) {
            if other == f || arc.same_surface {
                continue;
            }
            let Some(other_line) = turned(other) else {
                continue;
            };
            if !coaxial(line, other_line, tol.max(1e-6)) {
                continue;
            }
            if let Some(rim) = rim_circle(model, arc.edge, line.0, line.1) {
                out.push((a, line.0[a] + rim.station * line.1[a], f, other));
            }
        }
    }
    out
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
    let mut ties: Vec<Tie> = Vec::new();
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
                    let blend = blend_by_shape(&node.geometry, covers);
                    if blend && !locating.contains(&f) {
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
                                    ties.push(Tie {
                                        axis: k,
                                        centre: origin[k],
                                        tangent: t,
                                        source: "diameter (tangent tie)".to_string(),
                                        how: "tangent tie",
                                        face: f,
                                        blend,
                                    });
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
                if blend_by_shape(&node.geometry, 0.0) && !locating.contains(&f) {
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
                if blend_by_shape(&node.geometry, 0.0) && !locating.contains(&f) {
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
            FaceGeometry::Other { .. } => {
                if (blend_by_shape(&node.geometry, 0.0) || sized_as_blend.contains(&f))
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

    // A slanted face's stated ends ([`super::slants`]): each a station on the
    // two axes the slant is seen in.
    let mut slant_ends: HashMap<(u32, u32), [f64; 3]> = HashMap::new();
    for s in super::slants::slants_of(model, &aag, &|f| chamfered.contains(&f)) {
        role.insert(s.face, FaceRole::Station);
        for end in &s.ends {
            for k in (0..3).filter(|&k| k != s.along) {
                raw[k].push((end.at[k], s.face, At::End(end.other)));
            }
            slant_ends.insert((s.face, end.other), end.at);
        }
    }

    // A turned profile's own stations: the rims where coaxial turned faces
    // meet, and the two end circles of every turned cone.
    let skip = |f: u32| chamfered.contains(&f) || named.hole_faces.contains(&f);
    for (a, offset, f, other) in rims_of(model, &aag, &role, &skip, tol) {
        raw[a].push((offset, f, At::Rim(other)));
    }
    let mut cones: Vec<ConeFrustum> = Vec::new();
    for node in &aag.nodes {
        let f = node.face;
        let FaceGeometry::Cone {
            apex, half_angle, ..
        } = &node.geometry
        else {
            continue;
        };
        if role.get(&f) != Some(&FaceRole::Station) || skip(f) {
            continue;
        }
        let (Some((_, d)), Some([s0, s1]), Some((lo, hi))) = (
            turned_axis(&node.geometry),
            node.station_range,
            face_box.get(&f),
        ) else {
            continue;
        };
        let Some(a) = along(d, ALONG) else {
            continue;
        };
        let tan = half_angle.tan();
        let ends = [s0, s1].map(|s| (apex[a] + s * d[a], s.abs() * tan));
        let r_max = ends[0].1.max(ends[1].1);
        // A cone that goes all the way round reaches its large end's tangent
        // line on both sides of its axis; a part-turn cone is left out.
        let whole = (0..3).filter(|&k| k != a).all(|k| {
            (lo[k] - (apex[k] - r_max)).abs() <= 1e-6 && (hi[k] - (apex[k] + r_max)).abs() <= 1e-6
        });
        if !whole {
            continue;
        }
        let mut diameters: Vec<String> = Vec::new();
        for (_, r) in ends {
            if r <= tol.max(1e-6) {
                continue; // the apex: a point, sized by nothing
            }
            let stated = named.diameter_of(f, r, tol.max(1e-6));
            diameters.extend(stated.map(str::to_string));
            for k in (0..3).filter(|&k| k != a) {
                for t in [apex[k] - r, apex[k] + r] {
                    raw[k].push((t, f, At::Tangent));
                    if let Some(id) = stated {
                        ties.push(Tie {
                            axis: k,
                            centre: apex[k],
                            tangent: t,
                            source: id.to_string(),
                            how: "cone diameter",
                            face: f,
                            blend: false,
                        });
                    }
                }
            }
        }
        cones.push(ConeFrustum {
            axis: a,
            centre: *apex,
            ends,
            angle: named.angles.get(&f).cloned(),
            diameters,
        });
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
        slant_ends,
        cones,
    })
}

impl Stations {
    /// The tangent ties: for connectivity, never statements.
    fn tie_edges(&self) -> [Vec<Edge>; 3] {
        let mut edges: [Vec<Edge>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for tie in &self.ties {
            let st = &self.axes[tie.axis];
            if let (Some(i), Some(j)) = (
                st.nearest(tie.centre, self.part.tol),
                st.nearest(tie.tangent, self.part.tol),
            ) {
                if i != j {
                    edges[tie.axis].push(Edge {
                        a: i,
                        b: j,
                        source: tie.source.clone(),
                        stated: false,
                        how: tie.how,
                    });
                }
            }
        }
        edges
    }

    /// What each cone's stated angle gives (ISO 3040): a cone's length and
    /// its two end radii are related by its angle, so with the angle stated
    /// any two of them known give the third -- joined here, not stated. When
    /// all three are known without using the angle, the angle states one of
    /// them a second time: returned as a redundant cycle on the cone's axis,
    /// naming the angle and then the cone's stated diameters. A quantity
    /// whose station is not there (an end that meets a blend) is never
    /// counted as known, so it neither feeds a join nor makes the angle
    /// redundant. Joins found here can let another cone close, so it runs to
    /// a fixed point.
    fn close_cones(&self, edges: &mut [Vec<Edge>; 3]) -> Vec<(usize, RedundantCycle)> {
        let tol = self.part.tol.max(1e-6);
        let mut used: HashSet<usize> = HashSet::new();
        let mut redundant = Vec::new();
        for _ in 0..=self.cones.len() {
            let mut groups: Vec<Union> = (0..3)
                .map(|k| {
                    let mut u = Union::new(self.axes[k].st.len());
                    for e in &edges[k] {
                        u.join(e.a, e.b);
                    }
                    u
                })
                .collect();
            redundant.clear();
            let mut changed = false;
            for (n, c) in self.cones.iter().enumerate() {
                let Some(angle) = &c.angle else {
                    continue;
                };
                let a = c.axis;
                // The length: both end stations, in one group or not.
                let z = c.ends.map(|e| self.axes[a].nearest(e.0, tol));
                let length = match z {
                    [Some(i), Some(j)] if groups[a].find(i) == groups[a].find(j) => Fact::Known,
                    [Some(_), Some(_)] => Fact::Open,
                    _ => Fact::Unchecked,
                };
                // A radius: its tangent stations joined to the axis on every
                // other axis. The apex (radius 0) is a point, known.
                let cross: Vec<usize> = (0..3).filter(|&k| k != a).collect();
                let radius = |end: (f64, f64), groups: &mut Vec<Union>| -> Fact {
                    if end.1 <= tol {
                        return Fact::Known;
                    }
                    let mut fact = Fact::Known;
                    for &k in &cross {
                        let st = &self.axes[k];
                        let Some(ci) = st.nearest(c.centre[k], tol) else {
                            return Fact::Unchecked;
                        };
                        for t in [c.centre[k] - end.1, c.centre[k] + end.1] {
                            let Some(ti) = st.nearest(t, tol) else {
                                return Fact::Unchecked;
                            };
                            if groups[k].find(ti) != groups[k].find(ci) {
                                fact = Fact::Open;
                            }
                        }
                    }
                    fact
                };
                let r0 = radius(c.ends[0], &mut groups);
                let r1 = radius(c.ends[1], &mut groups);
                let facts = [length, r0, r1];
                let unknown = facts.iter().filter(|f| **f != Fact::Known).count();
                if unknown == 0 {
                    if !used.contains(&n) {
                        let mut dimensions = vec![angle.clone()];
                        dimensions.extend(c.diameters.iter().cloned());
                        redundant.push((a, RedundantCycle { dimensions }));
                    }
                    continue;
                }
                // Only one quantity unknown, and its stations there to join.
                if unknown > 1 || facts.contains(&Fact::Unchecked) {
                    continue;
                }
                if length == Fact::Open {
                    if let [Some(i), Some(j)] = z {
                        edges[a].push(Edge {
                            a: i,
                            b: j,
                            source: angle.clone(),
                            stated: false,
                            how: "cone angle",
                        });
                        used.insert(n);
                        changed = true;
                    }
                    continue;
                }
                let end = if r0 == Fact::Known {
                    c.ends[1]
                } else {
                    c.ends[0]
                };
                for &k in &cross {
                    let st = &self.axes[k];
                    let Some(ci) = st.nearest(c.centre[k], tol) else {
                        continue;
                    };
                    for t in [c.centre[k] - end.1, c.centre[k] + end.1] {
                        if let Some(ti) = st.nearest(t, tol) {
                            if ti != ci {
                                edges[k].push(Edge {
                                    a: ci,
                                    b: ti,
                                    source: angle.clone(),
                                    stated: false,
                                    how: "cone angle",
                                });
                                used.insert(n);
                                changed = true;
                            }
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        redundant
    }

    /// Join the two stations of every linear statement; one that does not
    /// resolve is listed with the reason. A dimension on the sheet drawn off
    /// its stations is reported in `off_station`.
    fn join(
        &self,
        statements: &[Statement],
        holes: Option<&HoleFeatures>,
        edges: &mut [Vec<Edge>; 3],
        open_ends: &mut Vec<OpenEnd>,
        unresolved: &mut Vec<UnresolvedDimension>,
        off_station: &mut Vec<OffStation>,
    ) {
        let part = &self.part;
        for d in statements {
            // A reference dimension is information, not a requirement: it
            // locates nothing (ISO 129-1).
            if is_reference_label(d.label) {
                continue;
            }
            if d.kind == "pcd" {
                self.join_bolt_circle(d, edges);
                continue;
            }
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
                // One that counts its steps names two holes for the row.
                let row = holes.and_then(|h| h.pitch_row(d.label, d.entities));
                let faces: Vec<u32> = row.map_or_else(
                    || d.entities.to_vec(),
                    |r| r.iter().flat_map(|s| s.drill_faces.clone()).collect(),
                );
                let mut members: Vec<usize> = faces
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
                    for pair in members.windows(2) {
                        edges[k].push(Edge {
                            a: pair[0],
                            b: pair[1],
                            source: d.id.to_string(),
                            stated: true,
                            how: "pitch",
                        });
                    }
                    continue;
                }
            }
            let drawn = d.drawn_along(k);
            if d.of_scheme {
                // The hole table's row says it, not a dimension beside it.
                let in_table = d.kind == "position" && matches!(d.drawn, Drawn::View(..));
                if !in_table {
                    self.join_drawn_ends(d, k, drawn, edges, open_ends, unresolved);
                }
                continue;
            }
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

    /// A location scheme's own length is read where it is drawn: it may end at
    /// a centre line, where the part has no face to resolve it by.
    fn join_drawn_ends(
        &self,
        d: &Statement,
        k: usize,
        drawn: Option<([f64; 2], (f64, f64))>,
        edges: &mut [Vec<Edge>; 3],
        open_ends: &mut Vec<OpenEnd>,
        unresolved: &mut Vec<UnresolvedDimension>,
    ) {
        let st = &self.axes[k];
        let ends = drawn.map(|(ends, (scale, shift))| ends.map(|e| (e - shift) / scale));
        let found = ends.map(|e| e.map(|at| (st.nearest(at, self.part.tol), at)));
        match found {
            Some([(Some(i), _), (Some(j), _)]) if i != j => edges[k].push(Edge {
                a: i,
                b: j,
                source: d.id.to_string(),
                stated: true,
                how: "drawn ends",
            }),
            Some([(Some(station), _), (None, at)] | [(None, at), (Some(station), _)]) => {
                open_ends.push(OpenEnd {
                    source: d.id.to_string(),
                    axis: k,
                    station,
                    at,
                });
            }
            _ => unresolved.push(UnresolvedDimension {
                dimension: d.id.to_string(),
                label: d.label.to_string(),
                why: "it is not drawn between two places of the part".to_string(),
            }),
        }
    }

    /// A bolt circle's callout ("Ø180 PCD" under "8× Ø18 EQ SP, 1ST AT
    /// 22.5°") locates every hole of its pattern from the pattern's centre,
    /// on both axes square to the holes: the circle's diameter and the equal
    /// spacing from the first hole's angle give each centre. Each member's
    /// station is joined to the centre's once; the callout states the
    /// circle once, so only its first join is a statement.
    fn join_bolt_circle(&self, d: &Statement, edges: &mut [Vec<Edge>; 3]) {
        let tol = self.part.tol.max(1e-6);
        let members: Vec<([f64; 3], usize)> = d
            .entities
            .iter()
            .filter_map(|f| {
                let axis = *self.cylinder_axis.get(f)?;
                let (lo, hi) = self.part.face_box.get(f)?;
                Some((
                    [
                        0.5 * (lo[0] + hi[0]),
                        0.5 * (lo[1] + hi[1]),
                        0.5 * (lo[2] + hi[2]),
                    ],
                    axis,
                ))
            })
            .collect();
        let Some(&(_, hole_axis)) = members.first() else {
            return;
        };
        if members.len() < 2 || members.iter().any(|m| m.1 != hole_axis) {
            return;
        }
        let n = members.len() as f64;
        let mut stated = true;
        for k in (0..3).filter(|&k| k != hole_axis) {
            let st = &self.axes[k];
            let centre = members.iter().map(|m| m.0[k]).sum::<f64>() / n;
            let Some(ci) = st.nearest(centre, tol) else {
                continue;
            };
            let mut joined: HashSet<usize> = HashSet::new();
            for (c, _) in &members {
                let Some(i) = st.nearest(c[k], tol) else {
                    continue;
                };
                if i != ci && joined.insert(i) {
                    edges[k].push(Edge {
                        a: ci,
                        b: i,
                        source: d.id.to_string(),
                        stated,
                        how: "bolt circle",
                    });
                    stated = false;
                }
            }
        }
    }

    /// Hole-table rows: the hole's axis joined to the table's datum along
    /// both table axes, each row under its own convention (amendment 6). The
    /// row's two offsets are tried on each axis square to the hole, either
    /// sign, preferring a box end as the datum. Only the rows the table
    /// prints: a hole a callout states instead (a bolt circle, a pattern)
    /// keeps its site as data under the sheet, and that is no statement. Each
    /// pair of stations is joined once: two holes at one coordinate state one
    /// station there.
    fn join_hole_sites(
        &self,
        drawing: &Drawing,
        edges: &mut [Vec<Edge>; 3],
        open_ends: &mut Vec<OpenEnd>,
    ) {
        let tol = self.part.tol.max(1e-6);
        let printed = super::layout::tabled_face_ids(drawing);
        let mut joined: HashSet<(usize, usize, usize)> = HashSet::new();
        for site in &drawing.hole_sites {
            if !site.face_entities.iter().any(|f| printed.contains(f)) {
                continue;
            }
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
                // A scheme's row is measured from the scheme's own origin.
                let origin = site
                    .datum
                    .as_ref()
                    .filter(|d| d.kind == SCHEME_DATUM)
                    .map(|d| d.origin[k]);
                if let Some(at) = origin {
                    let from = st.nearest(at, tol);
                    let source = format!("hole table {}", site.tag);
                    match from {
                        Some(j) if j != i && joined.insert((k, i.min(j), i.max(j))) => {
                            edges[k].push(Edge {
                                a: j,
                                b: i,
                                source,
                                stated: true,
                                how: "hole table",
                            });
                        }
                        None if joined.insert((k, i, usize::MAX)) => open_ends.push(OpenEnd {
                            source,
                            axis: k,
                            station: i,
                            at,
                        }),
                        _ => {}
                    }
                    continue;
                }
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
                    if j != i && joined.insert((k, i.min(j), i.max(j))) {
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

    /// The length to a station from a place on its axis, drawn at the face it
    /// runs to: that face's middle across the axis, the two places along it.
    /// It names the face -- a plane or a feature axis; else a rim's two faces,
    /// the second standing for the circle they share; else a slant and the
    /// flat face it ends at -- and then the face it is measured from, if any.
    /// Returned with whether it runs to a corner of a slant; its `pid` is the
    /// caller's to give. `None` when the station has nothing a length can run
    /// to, or is no further than the part's tolerance.
    pub(super) fn length_to(
        &self,
        k: usize,
        target: usize,
        from: LengthFrom,
        id: String,
        unit: crate::units::LengthUnit,
    ) -> Option<(DimensionRecord, bool)> {
        let at = self.axes[k].st.get(target)?;
        let slant_end = at.slant_ends.iter().next().filter(|_| at.rims.is_empty());
        let mut entities: Vec<u32> = match at.named_face() {
            Some(f) => vec![f],
            None => {
                let &(a, b) = at.rims.iter().next().or(slant_end)?;
                vec![a, b]
            }
        };
        let corner = at
            .named_face()
            .is_none()
            .then(|| slant_end.and_then(|e| self.slant_ends.get(e)))
            .flatten();
        let value = (at.offset - from.at).abs();
        if value <= self.part.tol {
            return None;
        }
        let (lo, hi) = self.part.face_box.get(&entities[0])?;
        let mut anchor = match corner {
            Some(corner) => *corner,
            None => [0, 1, 2].map(|i| 0.5 * (lo[i] + hi[i])),
        };
        anchor[k] = 0.5 * (at.offset + from.at);
        let mut direction = [0.0; 3];
        direction[k] = if at.offset >= from.at { 1.0 } else { -1.0 };
        let mut origin = anchor;
        origin[k] = from.at;
        entities.extend(from.face);
        let record = DimensionRecord {
            id,
            kind: "length".to_string(),
            value,
            unit: unit.suffix().to_string(),
            label: format!("L {}", unit.format_len_bare(value)),
            entities,
            anchor,
            direction,
            axis: None,
            pid: None,
            datum: Some(crate::readable::DatumDescriptor {
                kind: from.kind.to_string(),
                name: from.name,
                origin,
            }),
        };
        Some((record, corner.is_some()))
    }

    /// The verdict, axis by axis, on the stations `edges` join.
    fn verdict(
        &self,
        edges: &[Vec<Edge>; 3],
        unresolved: Vec<UnresolvedDimension>,
        off_station: Vec<OffStation>,
        cone_redundant: Vec<(usize, RedundantCycle)>,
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
            redundant.extend(
                cone_redundant
                    .iter()
                    .filter(|(axis, _)| *axis == k)
                    .map(|(_, cycle)| cycle.clone()),
            );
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
    let g = sheet_graph(model, solid, drawing, table)?;
    Some(
        g.stations
            .verdict(&g.edges, g.unresolved, g.off_station, g.cone_redundant),
    )
}

/// [`station_completeness_with`] together with what the sheet leaves free and
/// says twice, by name ([`super::location_scheme::sheet_places`]). On a sheet
/// measured by a location scheme the first is told from the second: a hole
/// centred between two faces is located, though no length runs to it.
pub(crate) fn sheet_reading(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
    table: Option<&[DimensionRecord]>,
) -> (
    Option<StationCompleteness>,
    Option<super::location_scheme::SheetPlaces>,
) {
    let Some(g) = sheet_graph(model, solid, drawing, table) else {
        return (None, None);
    };
    let read = super::location_scheme::sheet_places(model, solid, drawing, table, &g);
    let mut stations = g
        .stations
        .verdict(&g.edges, g.unresolved, g.off_station, g.cone_redundant);
    let places = match read {
        Ok((places, per_axis)) => {
            if places.by_scheme {
                stations.summary = summarise(&per_axis, &stations.not_covered);
                stations.per_axis = per_axis.to_vec();
            }
            Some(places)
        }
        Err(why) => {
            tracing::warn!("the sheet's locations could not be read back: {why}");
            None
        }
    };
    (Some(stations), places)
}

/// A sheet's station graph before its verdict: the part's stations and
/// every join the sheet's statements make.
pub(super) struct SheetGraph {
    pub(super) stations: Stations,
    pub(super) edges: [Vec<Edge>; 3],
    /// Lengths and table rows that end where the part has no station.
    pub(super) open_ends: Vec<OpenEnd>,
    pub(super) unresolved: Vec<UnresolvedDimension>,
    off_station: Vec<OffStation>,
    cone_redundant: Vec<(usize, RedundantCycle)>,
}

/// The station graph of `drawing` ([`station_completeness_with`]).
pub(super) fn sheet_graph(
    model: &BRepModel,
    solid: SolidId,
    drawing: &Drawing,
    table: Option<&[DimensionRecord]>,
) -> Option<SheetGraph> {
    // The dimensions, each once (a dimension may be drawn in several views),
    // with the projection of the first view that draws it.
    let mut dims: Vec<(&Dimension2d, ProjectionType)> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    // A place the hole table gives is not inked beside it: the row is what
    // states it, and only as far as its cells do ([`Stations::join_hole_sites`]).
    let tabled = super::layout::tabled_face_ids(drawing);
    let left_to_table = |d: &Dimension2d| {
        d.kind == "position"
            && !d.entities.is_empty()
            && d.entities.iter().all(|f| tabled.contains(f))
    };
    for view in &drawing.views {
        for d in &view.dimensions {
            if !states_on_sheet(drawing, d) || left_to_table(d) {
                continue;
            }
            if seen.insert(d.id.as_str()) {
                dims.push((d, view.projection));
            }
        }
    }

    // The members a counted callout states besides its head: "4\u{00D7} 3 \u{00D7}
    // 45\u{00B0}" holds for four corners, not the one its leader points at.
    let by_identity: HashMap<String, &DimensionRecord> = table
        .unwrap_or_default()
        .iter()
        .map(|r| (super::dimensioning::record_identity(r), r))
        .collect();
    let mut members: Vec<&DimensionRecord> = Vec::new();
    // The holes whose callout says how deep they go.
    let mut deep: HashSet<u32> = HashSet::new();
    for (d, _) in &dims {
        let says_depth = super::dimensioning::states_whole_hole(d);
        if says_depth {
            deep.extend(d.entities.iter().copied());
        }
        if d.members.len() < 2 {
            continue;
        }
        let own = super::dimensioning::dimension_identity(d);
        let others = d.members.iter().filter(|m| **m != own);
        for m in others.filter_map(|m| by_identity.get(m).copied()) {
            if says_depth {
                deep.extend(m.entities.iter().copied());
            }
            members.push(m);
        }
    }

    let mut named = Named::default();
    for (d, _) in &dims {
        named.note(&d.kind, &d.entities, d.value, &d.id);
    }
    for r in &members {
        named.note(&r.kind, &r.entities, r.value, &r.id);
    }
    for site in &drawing.hole_sites {
        named.locating.extend(site.face_entities.iter().copied());
    }
    named.note_holes(drawing.hole_features.iter().flat_map(|h| h.stacks.iter()));
    let stations = stations_of(model, solid, &named)?;

    let statements: Vec<Statement> = dims
        .iter()
        .map(|(d, projection)| Statement::of_dimension(d, *projection))
        .chain(members.iter().map(|r| Statement::of_record(r)))
        .collect();
    let mut edges = stations.tie_edges();
    let mut open_ends = Vec::new();
    let (mut unresolved, mut off_station) = (Vec::new(), Vec::new());
    stations.join(
        &statements,
        drawing.hole_features.as_ref(),
        &mut edges,
        &mut open_ends,
        &mut unresolved,
        &mut off_station,
    );
    stations.join_hole_sites(drawing, &mut edges, &mut open_ends);
    // The holes whose callout or PRINTED table row is on the sheet state
    // their depths.
    let stated: HashSet<u32> = super::layout::tabled_face_ids(drawing)
        .into_iter()
        .chain(deep)
        .collect();
    let stacks: Vec<&HoleStack> = drawing
        .hole_features
        .iter()
        .flat_map(|h| h.stacks.iter())
        .filter(|s| s.faces().iter().any(|f| stated.contains(f)))
        .collect();
    stations.join_hole_depths(&stacks, &mut edges);
    let cone_redundant = stations.close_cones(&mut edges);
    Some(SheetGraph {
        stations,
        edges,
        open_ends,
        unresolved,
        off_station,
        cone_redundant,
    })
}

/// The station graph of a dimension `table`, before any sheet is made from
/// it. `holes` are the part's holes: a sheet states each one, callout or table
/// row, depths included, and a pitch that counts its steps places its whole
/// row.
pub(super) fn table_graph(
    model: &BRepModel,
    solid: SolidId,
    table: &[DimensionRecord],
    holes: Option<&HoleFeatures>,
) -> Option<SheetGraph> {
    let stacks: Vec<&HoleStack> = holes.iter().flat_map(|h| h.stacks.iter()).collect();
    let mut named = Named::default();
    for r in table {
        named.note(&r.kind, &r.entities, r.value, &r.id);
    }
    named.note_holes(stacks.iter().copied());
    let stations = stations_of(model, solid, &named)?;
    let statements: Vec<Statement> = table.iter().map(Statement::of_record).collect();
    let mut edges = stations.tie_edges();
    let mut open_ends = Vec::new();
    let (mut unresolved, mut off_station) = (Vec::new(), Vec::new());
    stations.join(
        &statements,
        holes,
        &mut edges,
        &mut open_ends,
        &mut unresolved,
        &mut off_station,
    );
    stations.join_hole_depths(&stacks, &mut edges);
    let cone_redundant = stations.close_cones(&mut edges);
    Some(SheetGraph {
        stations,
        edges,
        open_ends,
        unresolved,
        off_station,
        cone_redundant,
    })
}

/// Where a length starts ([`Stations::length_to`]).
pub(super) struct LengthFrom {
    /// Its place on the axis.
    pub(super) at: f64,
    /// The face there, if any.
    pub(super) face: Option<u32>,
    /// The kind and the name of the datum it is.
    pub(super) kind: &'static str,
    pub(super) name: String,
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

/// The datum kind of every length and hole-table row a location scheme makes
/// ([`super::location_scheme`]).
pub(crate) const SCHEME_DATUM: &str = "scheme";

/// A dimension a location scheme made.
pub(crate) fn is_scheme_dimension(datum: Option<&crate::readable::DatumDescriptor>) -> bool {
    datum.is_some_and(|d| d.kind == SCHEME_DATUM)
}

/// Is it one of the lengths that run from one place: an owed one, or a
/// location scheme's? A pitch counts its own steps and is not.
pub(crate) fn is_ladder_member(d: &Dimension2d) -> bool {
    let datum = d.datum.as_ref();
    is_owed_dimension(datum) || (is_scheme_dimension(datum) && d.kind != "pitch")
}

/// A length made to place a feature, owed or a scheme's: never one of a
/// pattern's equal sizes, whatever it comes to.
pub(crate) fn is_made_location(datum: Option<&crate::readable::DatumDescriptor>) -> bool {
    is_owed_dimension(datum) || is_scheme_dimension(datum)
}

/// Is one of the two a length a location scheme made, and the other a round
/// face's size? A blade 4 wide over a Ø4 hole: they come to one number over one
/// interval, and are two facts, each stated.
pub(crate) fn is_place_beside_size(a: &Dimension2d, b: &Dimension2d) -> bool {
    let place = |d: &Dimension2d| is_scheme_dimension(d.datum.as_ref());
    let size = |d: &Dimension2d| matches!(d.kind.as_str(), "diameter" | "hole_callout");
    (place(a) && size(b)) || (place(b) && size(a))
}

/// A length or a table row with one end at a station and the other where the
/// part has none: at a centre line.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct OpenEnd {
    pub(super) source: String,
    pub(super) axis: usize,
    pub(super) station: usize,
    pub(super) at: f64,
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
/// and is measured from the origin. A group with only a rim (where two
/// turned faces meet: a hub's taper and its weld end) gets a length to the
/// rim, naming its two faces, then the face at the origin. A group with no
/// plane, feature axis or rim (a tangent line alone, a cone end's radius) is
/// left to the certificate, which names it. A cone's stated angle locates
/// what it gives (`close_cones`), so a cone stated by its two diameters and
/// its angle owes no length.
/// `holes` are the part's holes: the sheet states each one, callout or table
/// row, depths included, so their floors are not owed again; and a pitch that
/// counts its steps places its whole row.
pub(crate) fn owed_dimensions(
    model: &BRepModel,
    solid: SolidId,
    table: &[DimensionRecord],
    holes: Option<&HoleFeatures>,
) -> Vec<DimensionRecord> {
    let Some(SheetGraph {
        stations, edges, ..
    }) = table_graph(model, solid, table, holes)
    else {
        return Vec::new();
    };

    let unit = model.document_unit();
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
            let Some(target) = nearest(&|s| !s.planes.is_empty())
                .or_else(|| nearest(&|s| !s.centres.is_empty()))
                .or_else(|| nearest(&|s| !s.rims.is_empty()))
                .or_else(|| nearest(&|s| !s.slant_ends.is_empty()))
            else {
                continue;
            };
            let from = LengthFrom {
                at: datum_at,
                face: datum_face,
                kind: STATION_DATUM,
                name: match datum_face {
                    Some(f) => format!("face {f}"),
                    None => format!("part end ({} min)", AXES[k]),
                },
            };
            let id = format!("st{}{}", AXES[k].to_lowercase(), out.len());
            let Some((mut record, corner)) = stations.length_to(k, target, from, id, unit) else {
                continue;
            };
            // A corner is owed up to two lengths, on two axes, that may name
            // the same faces.
            let tag = if corner {
                format!("{STATION_DATUM}_{}", AXES[k].to_lowercase())
            } else {
                STATION_DATUM.to_string()
            };
            record.pid =
                crate::readable::dimensions::feature_dim_pid(model, &record.entities, &tag);
            out.push(record);
        }
    }
    out
}

/// Does the sheet STATE this dimension, as a statement the station graph
/// joins? Not when it is taken off the sheet (a signed suppression), and not
/// when the edit authored on it makes it a REFERENCE dimension (inked in
/// parentheses, [`super::dimension_edit::DimTolerance::Reference`]):
/// information, not a requirement, exactly as a label the automatic sheet
/// printed in parentheses ([`is_reference_label`]).
pub(super) fn states_on_sheet(drawing: &Drawing, d: &Dimension2d) -> bool {
    let edit = d.key.as_ref().and_then(|k| drawing.dimension_edits.get(k));
    !edit.is_some_and(|e| {
        e.suppressed.is_some()
            || matches!(
                e.tolerance,
                Some(super::dimension_edit::DimTolerance::Reference)
            )
    })
}

/// A reference (auxiliary) dimension's label: its value in parentheses, the
/// way ISO 129-1 prints one -- "(54)".
pub(crate) fn is_reference_label(label: &str) -> bool {
    let l = label.trim();
    l.len() > 2 && l.starts_with('(') && l.ends_with(')')
}

/// The label a dimension prints as a reference dimension: its value in
/// parentheses, no axis tag, written as the sheet writes every number
/// ([`super::dimensioning::drafting_number_text`]: "(45)", not "(45.00)").
pub(crate) fn reference_label(value: f64, unit: crate::units::LengthUnit) -> String {
    super::dimensioning::drafting_number_text(&format!("({})", unit.format_len_bare(value)), unit)
}

/// Mark the dimensions a sheet prints twice over as REFERENCE dimensions:
/// wherever the dimensions the sheet PRINTS close a cycle on an axis -- a
/// chain 2 + 20 + 32 under its overall 54 -- one of them is printed in
/// parentheses, "(54)": information, not a requirement (ISO 129-1), and no
/// longer a statement the station graph joins. Repeated until no cycle is
/// left. The part's overall length when it is in the cycle, so every link
/// of the chain stays; else the length reaching farthest from the origin.
/// Only plain lengths, positions and extents, uncounted, are made
/// references: a pitch, a bolt circle or a counted callout states more than
/// one fact. It reads the sheet, never the dimension table: the sheet does
/// not print the whole table, and a cycle the table closes through a
/// dimension the sheet leaves out is no repetition on the sheet. `table` is
/// the table the sheet was made from, for its counted callouts' members.
pub(crate) fn mark_references(
    model: &BRepModel,
    solid: SolidId,
    drawing: &mut Drawing,
    table: Option<&[DimensionRecord]>,
) {
    let unit = model.document_unit();
    // The graph is built ONCE: each cycle is opened on its edges by leaving
    // the marked dimension's joins out (rebuilding it for every mark cost a
    // 1,095-face part 15 s a sheet).
    let Some(g) = sheet_graph(model, solid, drawing, table) else {
        return;
    };
    // What each printed dimension may become: a reference or not, and
    // whether it is the overall length.
    let mut markable: HashMap<String, bool> = HashMap::new();
    for d in drawing.views.iter().flat_map(|v| v.dimensions.iter()) {
        if matches!(
            d.kind.as_str(),
            "extent" | "length" | "position" | "location"
        ) && d.members.len() < 2
            && !is_reference_label(&d.label)
        {
            markable.insert(d.id.clone(), d.kind == "extent");
        }
    }
    let mut marked: HashSet<String> = HashSet::new();
    loop {
        let mut opened = false;
        'axes: for k in 0..3 {
            let st = &g.stations.axes[k];
            let origin_at = st.box_end(BoxEnd::Min).map_or(0.0, |i| st.st[i].offset);
            // How far from the origin each statement reaches on this axis.
            let mut reach: HashMap<&str, f64> = HashMap::new();
            for e in g.edges[k].iter().filter(|e| e.stated) {
                let r = (st.st[e.a].offset - origin_at)
                    .abs()
                    .max((st.st[e.b].offset - origin_at).abs());
                let slot = reach.entry(e.source.as_str()).or_insert(r);
                *slot = slot.max(r);
            }
            let mut joined = Union::new(st.st.len());
            let mut tree: Vec<Vec<(usize, String)>> = vec![Vec::new(); st.st.len()];
            for e in g.edges[k]
                .iter()
                .filter(|e| e.stated && !marked.contains(&e.source))
            {
                if joined.join(e.a, e.b) {
                    tree[e.a].push((e.b, e.source.clone()));
                    tree[e.b].push((e.a, e.source.clone()));
                    continue;
                }
                let mut cycle = vec![e.source.clone()];
                cycle.extend(path(&tree, e.a, e.b));
                let mut pick: Option<(bool, f64, &String)> = None;
                for id in &cycle {
                    let Some(&extent) = markable.get(id) else {
                        continue;
                    };
                    let r = reach.get(id.as_str()).copied().unwrap_or(0.0);
                    if pick.is_none_or(|(pe, pr, _)| (extent, r) > (pe, pr)) {
                        pick = Some((extent, r, id));
                    }
                }
                if let Some((_, _, id)) = pick {
                    marked.insert(id.clone());
                    opened = true;
                    break 'axes;
                }
            }
        }
        if !opened {
            break;
        }
    }
    for d in drawing
        .views
        .iter_mut()
        .flat_map(|v| v.dimensions.iter_mut())
        .filter(|d| marked.contains(&d.id))
    {
        d.label = reference_label(d.value, unit);
    }
}

/// Why a dimension the station graph owes no longer re-measures.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum StationRemeasure {
    /// A face it names is gone.
    Dangling(String),
    /// A face it names no longer stands square to its axis.
    Moved(String),
}

/// Where on axis `k` the slanted face `first` ends at the flat face `partner`.
/// `None` when `first` is no slant.
fn slant_end_station(
    model: &BRepModel,
    aag: &AttributedAdjacencyGraph,
    first: u32,
    partner: Option<u32>,
    k: usize,
) -> Result<Option<f64>, StationRemeasure> {
    let Some(FaceGeometry::Plane { normal, .. }) = aag.node(first).map(|n| &n.geometry) else {
        return Ok(None);
    };
    let Some(w) = super::slants::runs_along(*normal) else {
        return Ok(None);
    };
    let partner = partner.filter(|&f| aag.node(f).is_some()).ok_or_else(|| {
        StationRemeasure::Dangling(format!("the face slant {first} ends at is gone"))
    })?;
    aag.arcs_between(first, partner)
        .iter()
        .find_map(|arc| super::slants::end_edge(model, arc.edge, w))
        .filter(|_| w != k)
        .map(|at| Some(at[k]))
        .ok_or_else(|| {
            StationRemeasure::Moved(format!(
                "faces {first} and {partner} no longer meet along {}",
                AXES[w]
            ))
        })
}

/// Re-measure, on the live model, a dimension [`owed_dimensions`] made: the
/// distance along its axis between its first face's station and its datum --
/// its second face's station, or the part's box minimum when it names one
/// face. When its first face is a cylinder or cone along that axis, the
/// length runs to a rim: the circle where that face meets its second face,
/// and the datum is its third face (or the box minimum). When its first face
/// is a slant, the length runs to the edge where that meets its second face.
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
    let Some(&first) = entities.first() else {
        return Err(StationRemeasure::Dangling("it names no face".to_string()));
    };
    let first_axis = aag
        .node(first)
        .ok_or_else(|| StationRemeasure::Dangling(format!("face {first} is gone")))
        .map(|n| turned_axis(&n.geometry))?;
    let (at, rest) = match first_axis {
        Some(line) if along(line.1, ALONG) == Some(k) => {
            let Some(&partner) = entities.get(1) else {
                return Err(StationRemeasure::Dangling(format!(
                    "the rim of face {first} names no second face"
                )));
            };
            if aag.node(partner).is_none() {
                return Err(StationRemeasure::Dangling(format!(
                    "face {partner} is gone"
                )));
            }
            let rim = aag
                .arcs_between(first, partner)
                .iter()
                .find_map(|arc| rim_circle(model, arc.edge, line.0, line.1))
                .ok_or_else(|| {
                    StationRemeasure::Moved(format!(
                        "faces {first} and {partner} no longer meet in a circle"
                    ))
                })?;
            (line.0[k] + rim.station * line.1[k], entities.get(2))
        }
        _ => match slant_end_station(model, &aag, first, entities.get(1).copied(), k)? {
            Some(at) => (at, entities.get(2)),
            None => (station(first)?, entities.get(1)),
        },
    };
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

// Reason: test module -- panicking (expect/assert) is the test framework's
// failure mechanism; the workspace production deny stands.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::math::Vector3;
    use crate::operations::revolve::{revolve_meridian, RevolveOptions};

    const Z: [f64; 3] = [0.0, 0.0, 1.0];

    fn record(id: &str, kind: &str, value: f64, entities: Vec<u32>) -> DimensionRecord {
        DimensionRecord {
            id: id.to_string(),
            kind: kind.to_string(),
            value,
            unit: "mm".to_string(),
            label: format!("{value}"),
            pid: None,
            entities,
            anchor: [0.0; 3],
            direction: Z,
            axis: None,
            datum: None,
        }
    }

    /// The face of `aag` that `pick` accepts; there must be exactly one.
    fn one_face(aag: &AttributedAdjacencyGraph, pick: impl Fn(&FaceGeometry) -> bool) -> u32 {
        let faces: Vec<u32> = aag
            .nodes
            .iter()
            .filter(|n| pick(&n.geometry))
            .map(|n| n.face)
            .collect();
        assert_eq!(faces.len(), 1, "fixture: one face");
        faces[0]
    }

    /// A table that states a weld neck's hub by its angle alone (no Ø131, no
    /// 48) owes ONE length along the axis: from the raised face to the rim
    /// where the taper meets the weld end, naming the rim's two faces then the
    /// raised face -- and that length re-measures 48 on the live model. The
    /// hub's Ø131, a cone end's size, is not owed as a length: it is left to
    /// the certificate. RED before the stations were widened: the table owed
    /// nothing, the circle at z = 48 being no station.
    ///
    /// Mutation: skip a missing group with no plane and no feature axis (the
    /// step-3 rule) -> nothing owed -> RED.
    #[test]
    fn a_table_that_leaves_the_end_of_a_taper_unlocated_owes_a_length_to_its_rim() {
        let mut m = BRepModel::new();
        let (r_bore, r_rf, r_od, r_hub, r_weld) =
            (107.1 / 2.0, 158.0 / 2.0, 110.0, 131.0 / 2.0, 114.3 / 2.0);
        let meridian = [
            (r_bore, 0.0),
            (r_rf, 0.0),
            (r_rf, 2.0),
            (r_od, 2.0),
            (r_od, 22.0),
            (r_hub, 22.0),
            (r_weld, 48.0),
            (r_weld, 54.0),
            (r_bore, 54.0),
        ];
        let opts = RevolveOptions {
            axis_origin: Point3::new(0.0, 0.0, 0.0),
            axis_direction: Vector3::new(0.0, 0.0, 1.0),
            angle: std::f64::consts::TAU,
            segments: 96,
            ..Default::default()
        };
        let s = revolve_meridian(&mut m, &meridian, opts).expect("revolve the weld neck");
        let aag = attributed_adjacency_graph(&m, s);
        let hub = one_face(&aag, |g| matches!(g, FaceGeometry::Cone { .. }));
        let weld = one_face(
            &aag,
            |g| matches!(g, FaceGeometry::Cylinder { radius, .. } if (radius - r_weld).abs() < 1e-9),
        );
        let plane_at = |z: f64| {
            one_face(&aag, |g| {
                matches!(g, FaceGeometry::Plane { origin, normal }
                    if normal[2].abs() > 1.0 - 1e-9 && (origin[2] - z).abs() < 1e-9)
            })
        };
        let (z0, z2, z22) = (plane_at(0.0), plane_at(2.0), plane_at(22.0));
        let table = vec![
            record("ez", "extent", 54.0, vec![]),
            record("rf", "length", 2.0, vec![z2, z0]),
            record("plate", "length", 22.0, vec![z22, z0]),
            record("taper", "angle", 17.8, vec![hub]),
        ];
        let owed = owed_dimensions(&m, s, &table, None);
        assert_eq!(owed.len(), 1, "{owed:?}");
        let o = &owed[0];
        assert!(o.direction[2].abs() > 0.5, "along the axis: {o:?}");
        assert!((o.value - 48.0).abs() < 1e-6, "{o:?}");
        assert_eq!(o.entities, vec![hub.min(weld), hub.max(weld), z0]);
        assert!(is_owed_dimension(o.datum.as_ref()));
        let live = remeasure_owed(&m, s, &o.entities, Some(o.direction)).expect("re-measures");
        assert!((live - 48.0).abs() < 1e-6, "{live}");
    }

    /// A hub's taper on Z from z = 22 to the rim at z = 48, its Ø131 and
    /// Ø114.3 and its angle stated; `z22` puts a station at its large end
    /// (a plane there) or leaves none (the end meets a blend).
    fn taper(z22: bool) -> Stations {
        let face = 7;
        let radial = || {
            AxisStations::build(
                vec![
                    (0.0, face, At::Centre),
                    (-65.5, face, At::Tangent),
                    (65.5, face, At::Tangent),
                    (-57.15, face, At::Tangent),
                    (57.15, face, At::Tangent),
                ],
                1e-9,
                -110.0,
                110.0,
                1e-6,
            )
        };
        let mut along = vec![(48.0, face, At::Rim(8))];
        if z22 {
            along.push((22.0, 9, At::Plane));
        }
        let mut ties = Vec::new();
        for (r, id) in [(65.5, "d131"), (57.15, "d114")] {
            for k in 0..2 {
                for t in [-r, r] {
                    ties.push(Tie {
                        axis: k,
                        centre: 0.0,
                        tangent: t,
                        source: id.to_string(),
                        how: "cone diameter",
                        face,
                        blend: false,
                    });
                }
            }
        }
        Stations {
            axes: vec![
                radial(),
                radial(),
                AxisStations::build(along, 1e-9, 0.0, 54.0, 1e-6),
            ],
            part: Part {
                face_box: HashMap::new(),
                tol: 1e-6,
            },
            role: BTreeMap::new(),
            ties,
            slant_ends: HashMap::new(),
            cylinder_axis: HashMap::new(),
            cones: vec![ConeFrustum {
                axis: 2,
                centre: [0.0; 3],
                ends: [(22.0, 65.5), (48.0, 57.15)],
                angle: Some("taper".to_string()),
                diameters: vec!["d131".to_string(), "d114".to_string()],
            }],
        }
    }

    /// A cone end that meets a blend has no station, so the cone's length is
    /// not KNOWN there -- it is unchecked: with both end diameters and the
    /// angle stated, the angle is not stated twice, and nothing is joined on
    /// the axis. With a station at that end the length is open and the angle
    /// joins it. RED before (found by a SubQ review of this change,
    /// 2026-12-03): an end with no station counted as known, so the angle of
    /// every fillet-ended hub read redundant.
    ///
    /// Mutation: count a missing end station as known -> RED.
    #[test]
    fn a_cone_end_at_a_blend_leaves_its_length_unchecked_not_known() {
        let at_blend = taper(false);
        let mut edges = at_blend.tie_edges();
        let redundant = at_blend.close_cones(&mut edges);
        assert!(redundant.is_empty(), "{redundant:?}");
        assert!(edges[2].is_empty(), "nothing to join on the axis");

        let at_plane = taper(true);
        let mut edges = at_plane.tie_edges();
        let redundant = at_plane.close_cones(&mut edges);
        assert!(redundant.is_empty(), "{redundant:?}");
        let joins: Vec<(&str, &str)> = edges[2]
            .iter()
            .map(|e| (e.source.as_str(), e.how))
            .collect();
        assert_eq!(
            joins,
            vec![("taper", "cone angle")],
            "the angle gives the length"
        );
    }
}

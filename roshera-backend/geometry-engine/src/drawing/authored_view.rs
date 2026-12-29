//! Views an agent or a person CHOSE for a sheet: a section through a named
//! feature, a detail round named faces, a view square to a slanted face.
//!
//! A record ([`AuthoredView`]) says WHAT the view shows, by the persistent ids
//! of the part's faces and the id of the view it is taken from, never by a
//! coordinate. The kernel works out the plane, the circle and the line work.
//! The live request ([`plan_view`]) and the history ([`replay`]) draw it with
//! the same code: the view is built on the part as it stands, then put on the
//! sheet with its mark (cutting line, circle or arrow) on the view it was
//! taken from. The history draws it at its own place, before the later events
//! that move it or dimension on it.
//!
//! A record whose face is gone keeps its place in [`Drawing::authored_views`]
//! with no view on the sheet: the certificate reports it dangling. It is never
//! moved to another face.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::added_dimension::{
    framed_model, materialize_added_dimensions, refuse, sheet_solid, view_index, DimensionPlan,
    DimensionRefusal, Part,
};
use super::dimensioning::{CuttingPlaneLine, ISO_SCALES};
use super::hands::LayoutEdit;
use super::projection::{looking_along, project_point, view_matrix_for_projection};
use super::section_steps::{stepped_section_view, SectionSteps, SectionStrip};
use super::types::{
    DetailSemantics, Drawing, ProjectedView, ProjectedViewId, ProjectionType, SectionSemantics,
    SheetSection, ViewArrow, ViewSource,
};
use crate::math::{Point3, Vector3};
use crate::primitives::topology_builder::BRepModel;
use crate::readable::adjacency::FaceGeometry;

/// A direction is square to (or along) another within this.
const SQUARE: f64 = 1e-6;
/// The cutting line's overhang past the view's outline, part mm, as the
/// automatic section draws it.
const LINE_OVERHANG: f64 = 5.0;
/// Largest detail circle on paper the kernel picks by itself (diameter, mm).
const DETAIL_PAPER_MM: f64 = 80.0;
/// Room round the faces a detail is taken of, as a share of their reach.
const DETAIL_ROOM: f64 = 1.25;

/// Which way a cutting line through one round feature runs on its view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageDirection {
    Horizontal,
    Vertical,
}

/// One straight piece of a cutting line, by what it passes through:
///
/// * one round face seen end-on (a hole, a boss): through its centre, `along`
///   the page's horizontal or vertical;
/// * two round faces seen end-on: through both centres;
/// * one round face lying in the page: along its axis;
/// * one flat face seen edge-on: parallel to it, `offset_mm` into the part;
/// * two parallel flat faces: midway between them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cut<F> {
    pub through: Vec<F>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub along: Option<PageDirection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_mm: Option<f64>,
}

/// What an authored view shows. `F` is a live face id in a request and a
/// persistent id (hex) in a record; `on` is the view it is taken from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "shows", rename_all = "snake_case")]
pub enum ViewSpec<F> {
    /// The part cut along a line on the view `on`. Several cuts, all parallel,
    /// make one STEPPED section: the kernel puts each step between the
    /// features the cuts name, clear of every hole.
    Section {
        on: String,
        cuts: Vec<Cut<F>>,
        /// Seen from the other side of the plane.
        #[serde(default)]
        flip: bool,
        /// Cut only as far as the centre of the round face the one cut names;
        /// the other half is seen from outside.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        half: bool,
    },
    /// The region round these faces of the view `on`, enlarged.
    Detail { on: String, around: Vec<F> },
    /// The part seen square to a flat face that no principal view shows true.
    /// Its arrow stands on `on`, by default the first view that sees the face
    /// edge-on.
    SquareTo {
        face: F,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<String>,
    },
}

/// One authored view as the sheet records it, under its view id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthoredView {
    /// "B" of SECTION B-B, DETAIL B or VIEW B: its for good.
    pub letter: String,
    pub spec: ViewSpec<String>,
}

impl AuthoredView {
    /// The view's title.
    pub fn name(&self) -> String {
        match self.spec {
            ViewSpec::Section { .. } => format!("SECTION {0}-{0}", self.letter),
            ViewSpec::Detail { .. } => format!("DETAIL {}", self.letter),
            ViewSpec::SquareTo { .. } => format!("VIEW {}", self.letter),
        }
    }
}

/// The next letter no section, detail or arrow of the sheet has or ever had.
/// I, O and Q are not used (they read as 1 and 0).
pub(crate) fn next_letter(drawing: &Drawing) -> Option<String> {
    ('A'..='Z')
        .filter(|c| !matches!(c, 'I' | 'O' | 'Q'))
        .map(String::from)
        .find(|c| !letter_held(drawing, c))
}

fn letter_held(d: &Drawing, letter: &str) -> bool {
    d.sections.iter().any(|s| s.letter == letter)
        || d.details.iter().any(|x| x.letter == letter)
        || d.authored_views.values().any(|a| a.letter == letter)
        || d.retired_letters.iter().any(|l| l == letter)
}

/// Turn a request into the record the sheet keeps: every face by its
/// persistent id, every view by its id, and a letter of its own -- or, for a
/// view that is redrawn (`redraws`), the letter it has.
fn record(
    model: &BRepModel,
    drawing: &Drawing,
    request: &ViewSpec<u32>,
    redraws: Option<Uuid>,
) -> Result<AuthoredView, DimensionRefusal> {
    let framed = framed_model(model, drawing)?;
    let part = Part::new(framed.model(), solid_of(drawing)?)?;
    let pids = |faces: &[u32]| -> Result<Vec<String>, DimensionRefusal> {
        faces.iter().map(|f| part.pid_of(*f)).collect()
    };
    let view = |name: &str| -> Result<String, DimensionRefusal> {
        Ok(drawing.views[view_index(drawing, name)?].id.0.to_string())
    };
    let spec = match request {
        ViewSpec::Section {
            on,
            cuts,
            flip,
            half,
        } => ViewSpec::Section {
            on: view(on)?,
            cuts: cuts
                .iter()
                .map(|c| {
                    Ok(Cut {
                        through: pids(&c.through)?,
                        along: c.along,
                        offset_mm: c.offset_mm,
                    })
                })
                .collect::<Result<_, DimensionRefusal>>()?,
            flip: *flip,
            half: *half,
        },
        ViewSpec::Detail { on, around } => ViewSpec::Detail {
            on: view(on)?,
            around: pids(around)?,
        },
        ViewSpec::SquareTo { face, on } => ViewSpec::SquareTo {
            face: part.pid_of(*face)?,
            on: on.as_deref().map(view).transpose()?,
        },
    };
    let letter = match redraws {
        Some(id) => letter_of(drawing, id, &spec)?,
        None => next_letter(drawing).ok_or_else(|| {
            refuse(
                "no_letter_left",
                "every view letter of this sheet is used: put the view on another sheet",
            )
        })?,
    };
    Ok(AuthoredView { letter, spec })
}

/// The letter of the lettered view `id`, when `spec` is the same kind of view.
fn letter_of(
    drawing: &Drawing,
    id: Uuid,
    spec: &ViewSpec<String>,
) -> Result<String, DimensionRefusal> {
    let vi = view_index(drawing, &id.to_string())?;
    let found = match spec {
        ViewSpec::Section { .. } => drawing.section_in_view(vi).map(|s| s.letter.clone()),
        ViewSpec::Detail { .. } => drawing
            .details
            .iter()
            .find(|d| d.detail_view_idx == vi)
            .map(|d| d.letter.clone()),
        ViewSpec::SquareTo { .. } => drawing
            .view_arrows
            .iter()
            .find(|a| a.view_idx == vi)
            .map(|a| a.letter.clone()),
    };
    found.ok_or_else(|| {
        refuse(
            "other_kind_of_view",
            format!(
                "{} is not that kind of view: a section is redrawn as a section, a detail as a \
                 detail; add a new view for another kind",
                drawing.views[vi].name
            ),
        )
    })
}

pub(super) fn solid_of(drawing: &Drawing) -> Result<u32, DimensionRefusal> {
    sheet_solid(drawing).ok_or_else(|| refuse("part_gone", "the sheet draws no part"))
}

/// What marks the view on the view it was taken from.
#[derive(Debug, Clone)]
enum Mark {
    Section {
        origin: [f64; 3],
        normal: [f64; 3],
        steps: Option<SectionSteps>,
        /// The cutting line from end to end, its turns between.
        path: Vec<[f64; 2]>,
        arrow: [f64; 2],
    },
    Detail {
        centre: [f64; 2],
        radius: f64,
    },
    Arrow {
        tip: [f64; 2],
        dir: [f64; 2],
    },
}

/// An authored view drawn but not yet on the sheet.
#[derive(Debug, Clone)]
struct BuiltView {
    view: ProjectedView,
    parent: Uuid,
    mark: Mark,
}

/// The page of a view that shows the part from outside, by its projection.
struct Page {
    projection: ProjectionType,
    right: Vector3,
    up: Vector3,
    toward: Vector3,
}

impl Page {
    fn of(projection: ProjectionType) -> Self {
        let m = view_matrix_for_projection(projection);
        let (x, y, z) = (
            m.transform_vector(&Vector3::X),
            m.transform_vector(&Vector3::Y),
            m.transform_vector(&Vector3::Z),
        );
        Self {
            projection,
            right: Vector3::new(x.x, y.x, z.x),
            up: Vector3::new(x.y, y.y, z.y),
            toward: -looking_along(projection),
        }
    }

    fn at(&self, p: [f64; 3]) -> [f64; 2] {
        project_point(self.projection, Point3::new(p[0], p[1], p[2]))
    }

    fn across(&self, v: [f64; 3]) -> [f64; 2] {
        let v = vector(v);
        [v.dot(&self.right), v.dot(&self.up)]
    }

    fn out_of(&self, d: [f64; 2]) -> Vector3 {
        self.right * d[0] + self.up * d[1]
    }
}

fn vector(v: [f64; 3]) -> Vector3 {
    Vector3::new(v[0], v[1], v[2])
}

fn unit(v: [f64; 2]) -> Option<[f64; 2]> {
    let l = v[0].hypot(v[1]);
    (l > SQUARE).then(|| [v[0] / l, v[1] / l])
}

/// A named face as a cutting line sees it on the page.
enum Seen {
    /// A round face end-on: its centre.
    Centre([f64; 2]),
    /// A round face lying in the page: a point of its axis and its direction.
    Axis([f64; 2], [f64; 2]),
    /// A flat face edge-on: a point of its trace and its outward direction.
    Edge([f64; 2], [f64; 2]),
}

fn seen(part: &Part, page: &Page, pid: &str) -> Result<Seen, DimensionRefusal> {
    let face = part.face(pid)?;
    let slanted = |what: &str| {
        refuse(
            "not_edge_on",
            format!(
                "{what} face {face} is not square to this view, so a cut through it cannot be \
                 marked here: name a view that sees it edge-on or end-on"
            ),
        )
    };
    match part.geometry(face) {
        Some(FaceGeometry::Plane { origin, normal }) => {
            if vector(*normal).dot(&page.toward).abs() > SQUARE {
                return Err(slanted("flat"));
            }
            let out = unit(page.across(*normal)).ok_or_else(|| slanted("flat"))?;
            Ok(Seen::Edge(page.at(*origin), out))
        }
        Some(FaceGeometry::Sphere { center, .. }) => Ok(Seen::Centre(page.at(*center))),
        Some(g) => {
            let (at, axis) = g.axis_line().ok_or_else(|| {
                refuse(
                    "no_axis",
                    format!("face {face} is neither flat nor round: name one that is"),
                )
            })?;
            match unit(page.across(axis)) {
                None => Ok(Seen::Centre(page.at(at))),
                Some(t) if vector(axis).dot(&page.toward).abs() <= SQUARE => {
                    Ok(Seen::Axis(page.at(at), t))
                }
                Some(_) => Err(slanted("round")),
            }
        }
        None => Err(refuse("gone", format!("face {face} is not on the part"))),
    }
}

/// The line one piece of a cut makes on the page: a point and a direction.
fn cut_line(
    part: &Part,
    page: &Page,
    parent: &ProjectedView,
    cut: &Cut<String>,
) -> Result<([f64; 2], [f64; 2]), DimensionRefusal> {
    if cut.offset_mm.is_some_and(|o| !o.is_finite()) {
        return Err(refuse("bad_offset", "offset_mm must be a finite number"));
    }
    let features = cut
        .through
        .iter()
        .map(|p| seen(part, page, p))
        .collect::<Result<Vec<_>, _>>()?;
    let single = |c: [f64; 2]| {
        let e = &parent.extent;
        let along = cut.along.unwrap_or({
            if e.max_x - e.min_x >= e.max_y - e.min_y {
                PageDirection::Horizontal
            } else {
                PageDirection::Vertical
            }
        });
        let t = match along {
            PageDirection::Horizontal => [1.0, 0.0],
            PageDirection::Vertical => [0.0, 1.0],
        };
        (c, t)
    };
    let one_flat = matches!(features.as_slice(), [Seen::Edge(..)]);
    if cut.offset_mm.is_some() && !one_flat {
        return Err(refuse(
            "offset_needs_one_flat_face",
            "offset_mm is measured from ONE flat face: name that face alone, or leave it out",
        ));
    }
    if cut.along.is_some() && !matches!(features.as_slice(), [Seen::Centre(_)]) {
        return Err(refuse(
            "along_needs_one_round_face",
            "`along` turns a line through ONE round face seen end-on; what is named here already \
             fixes the line's direction",
        ));
    }
    match features.as_slice() {
        [Seen::Centre(c)] => Ok(single(*c)),
        [Seen::Axis(p, t)] => Ok((*p, *t)),
        [Seen::Edge(p, out)] => match cut.offset_mm {
            Some(o) if o.abs() > SQUARE => {
                Ok(([p[0] - out[0] * o, p[1] - out[1] * o], [-out[1], out[0]]))
            }
            _ => Err(refuse(
                "offset_missing",
                "a cut in the plane of a flat face shows no material: give offset_mm, how far \
                 into the part from that face",
            )),
        },
        [Seen::Centre(a), Seen::Centre(b)] => unit([b[0] - a[0], b[1] - a[1]])
            .map(|t| (*a, t))
            .ok_or_else(|| {
                refuse(
                    "same_centre",
                    "the two round faces share one centre: name one of them, and `along`",
                )
            }),
        [Seen::Edge(a, na), Seen::Edge(b, nb)] => {
            if (na[0] * nb[1] - na[1] * nb[0]).abs() > SQUARE {
                return Err(refuse(
                    "not_parallel",
                    "the two flat faces are not parallel, so nothing lies midway between them",
                ));
            }
            Ok(([0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])], [-na[1], na[0]]))
        }
        _ => Err(refuse(
            "no_cut_line",
            "a cut goes through one face, two round faces, or midway between two parallel flat \
             faces",
        )),
    }
}

/// One straight run of a cutting line: a point of it, and where along the
/// line the features it was asked through stand.
struct Run {
    at: [f64; 2],
    place: f64,
}

/// A whole cutting line on the view it is marked on.
struct Trace {
    /// Its runs' one direction, and the side its viewer stands on.
    along: [f64; 2],
    side: [f64; 2],
    /// In order along the line, and where each steps over to the next.
    runs: Vec<Run>,
    turns: Vec<f64>,
    /// Half: which way from the centre, along the line, the part is cut.
    half: Option<(f64, f64)>,
    path: Vec<[f64; 2]>,
}

impl Trace {
    /// How the section is cut, in the part's own coordinates; `None` for one
    /// full plane.
    fn steps(&self, page: &Page) -> Option<SectionSteps> {
        let along = page.out_of(self.along);
        let deep = |r: &Run| Some(dot(self.side, r.at));
        let strips = if let Some((centre, way)) = self.half {
            let cut = SectionStrip {
                from: (way > 0.0).then_some(centre),
                to: (way < 0.0).then_some(centre),
                offset: deep(&self.runs[0]),
            };
            let seen = SectionStrip {
                from: cut.to,
                to: cut.from,
                offset: None,
            };
            vec![cut, seen]
        } else if self.turns.is_empty() {
            return None;
        } else {
            self.runs
                .iter()
                .enumerate()
                .map(|(i, r)| SectionStrip {
                    from: i.checked_sub(1).map(|k| self.turns[k]),
                    to: self.turns.get(i).copied(),
                    offset: deep(r),
                })
                .collect()
        };
        Some(SectionSteps {
            along: [along.x, along.y, along.z],
            strips,
        })
    }
}

fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

/// The cutting line through `cuts` on `parent`.
fn trace(
    part: &Part,
    page: &Page,
    parent: &ProjectedView,
    cuts: &[Cut<String>],
    half: bool,
    flip: bool,
) -> Result<Trace, DimensionRefusal> {
    let Some(first) = cuts.first() else {
        return Err(refuse("no_cut_line", "name what the section cuts through"));
    };
    let (_, t) = cut_line(part, page, parent, first)?;
    // The viewer stands to the right of the line, or above a level one, as the
    // automatic section's does; `flip` crosses over.
    let mut side = [-t[1], t[0]];
    if side[0] < -SQUARE || (side[0].abs() <= SQUARE && side[1] < 0.0) {
        side = [-side[0], -side[1]];
    }
    if flip {
        side = [-side[0], -side[1]];
    }
    let mut runs = Vec::with_capacity(cuts.len());
    for cut in cuts {
        let (at, dir) = cut_line(part, page, parent, cut)?;
        if dot(dir, side).abs() > SQUARE {
            return Err(refuse(
                "cuts_not_parallel",
                "the cuts of one stepped section are parallel: add a section of its own for a \
                 plane at an angle",
            ));
        }
        let (lo, hi) = reach(part, page, &cut.through)?;
        runs.push(Run {
            at,
            place: dot([0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1])], t),
        });
    }
    runs.sort_by(|a, b| a.place.total_cmp(&b.place));
    let crossing = |run: &Run| {
        across_view(parent, run.at, t).ok_or_else(|| {
            refuse(
                "misses_the_part",
                format!("that line does not cross the part in {}", parent.name),
            )
        })
    };
    let ends = [crossing(&runs[0])?[0], crossing(&runs[runs.len() - 1])?[1]];
    let on = |run: &Run, s: f64| {
        let k = s - dot(run.at, t);
        [run.at[0] + k * t[0], run.at[1] + k * t[1]]
    };
    if half {
        return half_trace(part, page, parent, cuts, runs, t, side, ends);
    }
    let holes = holes_end_on(part, page);
    let mut turns = Vec::new();
    let mut path = vec![ends[0]];
    for pair in runs.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if (dot(a.at, side) - dot(b.at, side)).abs() <= SQUARE {
            return Err(refuse(
                "one_line_already",
                "two of the cuts lie on one line: name what they go through in one cut",
            ));
        }
        let s = step_place(a.place, b.place, |s| clear_of(&holes, on(a, s), on(b, s))).ok_or_else(
            || {
                refuse(
                "no_room_for_a_step",
                "there is no place between two of the cuts where the line can step over without \
                 running through a hole: give each its own section",
            )
            },
        )?;
        path.extend([on(a, s), on(b, s)]);
        turns.push(s);
    }
    path.push(ends[1]);
    Ok(Trace {
        along: t,
        side,
        runs,
        turns,
        half: None,
        path,
    })
}

/// A line that stops at the centre of the one round face it names and turns
/// out toward the viewer: that side of the part is cut away as far as there.
#[allow(clippy::too_many_arguments)]
fn half_trace(
    part: &Part,
    page: &Page,
    parent: &ProjectedView,
    cuts: &[Cut<String>],
    runs: Vec<Run>,
    t: [f64; 2],
    side: [f64; 2],
    ends: [[f64; 2]; 2],
) -> Result<Trace, DimensionRefusal> {
    let centre = match cuts {
        [Cut { through, .. }] => match through.as_slice() {
            [face] => match seen(part, page, face)? {
                Seen::Centre(c) => Some(c),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
    .ok_or_else(|| {
        refuse(
            "half_needs_one_centre",
            "a half section turns at the centre of ONE round face seen end-on: name that face \
             alone, on a view that looks along its axis",
        )
    })?;
    // The cut half is drawn on the right of the centre line, or below a level
    // one.
    let normal = page.out_of(side);
    let (right, up) = super::section_view::page_axes(normal)
        .ok_or_else(|| refuse("no_direction", "the cut has no direction"))?;
    let along = page.out_of(t);
    let (x, y) = (along.dot(&right), along.dot(&up));
    let way = if x.abs() >= y.abs() { x } else { -y }.signum();
    let outer = if way > 0.0 { ends[1] } else { ends[0] };
    let out = across_view(parent, centre, side).ok_or_else(|| {
        refuse(
            "misses_the_part",
            format!("that line does not cross the part in {}", parent.name),
        )
    })?;
    Ok(Trace {
        along: t,
        side,
        runs,
        turns: Vec::new(),
        half: Some((dot(centre, t), way)),
        path: vec![outer, centre, out[1]],
    })
}

/// The holes of the part that run into the page: centre and radius.
fn holes_end_on(part: &Part, page: &Page) -> Vec<([f64; 2], f64)> {
    part.bores()
        .into_iter()
        .filter_map(|face| match part.geometry(face)? {
            FaceGeometry::Cylinder {
                origin,
                axis,
                radius,
                ..
            } if vector(*axis).dot(&page.toward).abs() >= 1.0 - SQUARE => {
                Some((page.at(*origin), *radius))
            }
            _ => None,
        })
        .collect()
}

/// Whether the leg from `a` to `b` touches none of the holes.
fn clear_of(holes: &[([f64; 2], f64)], a: [f64; 2], b: [f64; 2]) -> bool {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = (dx * dx + dy * dy).max(f64::MIN_POSITIVE);
    holes.iter().all(|(c, r)| {
        let k = (((c[0] - a[0]) * dx + (c[1] - a[1]) * dy) / len2).clamp(0.0, 1.0);
        (c[0] - a[0] - k * dx).hypot(c[1] - a[1] - k * dy) > r + SQUARE
    })
}

/// The place nearest the middle of `a..b` where a step may stand.
fn step_place(a: f64, b: f64, may: impl Fn(f64) -> bool) -> Option<f64> {
    const TRIES: i32 = 32;
    if b - a <= SQUARE {
        return None;
    }
    let mid = 0.5 * (a + b);
    (0..TRIES)
        .flat_map(|i| [i, -i])
        .map(|i| mid + f64::from(i) * 0.5 * (b - a) / f64::from(TRIES))
        .find(|&s| may(s))
}

/// Where the line `(p, t)` crosses the view's outline box, with the overhang.
fn across_view(v: &ProjectedView, p: [f64; 2], t: [f64; 2]) -> Option<[[f64; 2]; 2]> {
    let e = &v.extent;
    let (lo, hi) = ([e.min_x, e.min_y], [e.max_x, e.max_y]);
    let (mut s0, mut s1) = (f64::NEG_INFINITY, f64::INFINITY);
    for i in 0..2 {
        if t[i].abs() <= SQUARE {
            if p[i] < lo[i] || p[i] > hi[i] {
                return None;
            }
            continue;
        }
        let (a, b) = ((lo[i] - p[i]) / t[i], (hi[i] - p[i]) / t[i]);
        s0 = s0.max(a.min(b));
        s1 = s1.min(a.max(b));
    }
    if s1 <= s0 {
        return None;
    }
    let at = |s: f64| [p[0] + s * t[0], p[1] + s * t[1]];
    Some([at(s0 - LINE_OVERHANG), at(s1 + LINE_OVERHANG)])
}

/// The box of `faces` on the page, from their edges.
fn reach(
    part: &Part,
    page: &Page,
    faces: &[String],
) -> Result<([f64; 2], [f64; 2]), DimensionRefusal> {
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for pid in faces {
        let face = part.face(pid)?;
        for p in part.face_outline(face)? {
            let q = page.at(p);
            for i in 0..2 {
                lo[i] = lo[i].min(q[i]);
                hi[i] = hi[i].max(q[i]);
            }
        }
    }
    if lo[0] > hi[0] {
        return Err(refuse(
            "nothing_named",
            "name at least one face with an edge for the detail to be drawn round",
        ));
    }
    Ok((lo, hi))
}

fn drawing_failed(e: super::projection::ProjectionError) -> DimensionRefusal {
    refuse("could_not_draw", e.to_string())
}

/// Draw `record`'s view on the part as it stands, at `scale` or, when none is
/// asked, at the scale of the view it is taken from (a detail: the largest ISO
/// scale whose circle stays within 80 mm of paper).
fn build(
    model: &BRepModel,
    drawing: &Drawing,
    record: &AuthoredView,
    scale: Option<f64>,
) -> Result<BuiltView, DimensionRefusal> {
    if scale.is_some_and(|s| !s.is_finite() || s <= 0.0) {
        return Err(refuse("bad_scale", "scale must be a positive number"));
    }
    let framed = framed_model(model, drawing)?;
    let model = framed.model();
    let solid = solid_of(drawing)?;
    let part = Part::new(model, solid)?;
    let part_id = drawing.views.first().map(|v| v.source.part_id());
    let source = ViewSource::Part {
        part_id: part_id.unwrap_or_default(),
        solid_id: solid,
    };
    let taken_from = |on: &str| -> Result<&ProjectedView, DimensionRefusal> {
        let v = &drawing.views[view_index(drawing, on)?];
        if v.projection == ProjectionType::Isometric {
            return Err(refuse(
                "pictorial",
                "the isometric shows nothing true to size: take the view from another one",
            ));
        }
        Ok(v)
    };
    match &record.spec {
        ViewSpec::Section {
            on,
            cuts,
            flip,
            half,
        } => {
            let parent = taken_from(on)?;
            let vi = view_index(drawing, on)?;
            if drawing.section_in_view(vi).is_some() {
                return Err(refuse(
                    "cut_of_a_cut",
                    format!(
                        "{} is itself a cut; mark the section on a view of the whole part",
                        parent.name
                    ),
                ));
            }
            let page = Page::of(parent.projection);
            let line = trace(&part, &page, parent, cuts, *half, *flip)?;
            let normal = page.out_of(line.side);
            let steps = line.steps(&page);
            let origin = page.out_of(line.runs[0].at);
            let scale = scale.unwrap_or(parent.scale);
            let name = record.name();
            let view = match &steps {
                None => super::section_view::section_view(
                    model,
                    solid,
                    source.part_id(),
                    Point3::new(origin.x, origin.y, origin.z),
                    normal,
                    &name,
                    [0.0, 0.0],
                    scale,
                ),
                Some(steps) => stepped_section_view(
                    model,
                    solid,
                    source.part_id(),
                    normal,
                    steps,
                    &name,
                    [0.0, 0.0],
                    scale,
                ),
            }
            .map_err(drawing_failed)?
            .ok_or_else(|| {
                refuse(
                    "cuts_no_material",
                    if cuts.len() > 1 {
                        "one of those planes passes through no material between its steps"
                    } else {
                        "that plane passes through no material of the part"
                    },
                )
            })?;
            Ok(BuiltView {
                view,
                parent: parent.id.0,
                mark: Mark::Section {
                    origin: [origin.x, origin.y, origin.z],
                    normal: [normal.x, normal.y, normal.z],
                    steps,
                    path: line.path,
                    arrow: [-line.side[0], -line.side[1]],
                },
            })
        }
        ViewSpec::Detail { on, around } => {
            let parent = taken_from(on)?;
            let page = Page::of(parent.projection);
            let (lo, hi) = reach(&part, &page, around)?;
            let centre = [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1])];
            let radius = (0.5 * (hi[0] - lo[0]).hypot(hi[1] - lo[1]) * DETAIL_ROOM)
                .max(super::detail_view::DETAIL_MIN_RADIUS_MM);
            let scale = match scale {
                Some(s) if s <= parent.scale * (1.0 + SQUARE) => {
                    return Err(refuse(
                        "not_enlarged",
                        format!(
                            "{} is drawn at {} already: a detail is drawn larger",
                            parent.name, parent.scale
                        ),
                    ))
                }
                Some(s) => s,
                None => ISO_SCALES
                    .iter()
                    .copied()
                    .filter(|&k| k > parent.scale * (1.0 + SQUARE))
                    .filter(|&k| 2.0 * radius * k <= DETAIL_PAPER_MM)
                    .fold(None, |best: Option<f64>, k| {
                        Some(best.map_or(k, |b| b.max(k)))
                    })
                    .ok_or_else(|| {
                        refuse(
                            "region_too_large",
                            format!(
                                "the circle round these faces is {:.0} mm across: enlarged it \
                                 would not be a detail. Name fewer or smaller faces",
                                2.0 * radius
                            ),
                        )
                    })?,
            };
            let mut view = super::detail_view::clipped_view(parent, centre, radius);
            view.name = record.name();
            view.scale = scale;
            view.position_mm = [0.0, 0.0];
            Ok(BuiltView {
                view,
                parent: parent.id.0,
                mark: Mark::Detail { centre, radius },
            })
        }
        ViewSpec::SquareTo { face, on } => {
            let live = part.face(face)?;
            let Some(FaceGeometry::Plane { origin, normal }) = part.geometry(live) else {
                return Err(refuse(
                    "not_flat",
                    format!("face {live} is not flat: a view is square to a flat face"),
                ));
            };
            let n = vector(*normal);
            if [n.x, n.y, n.z].iter().any(|c| c.abs() >= 1.0 - SQUARE) {
                return Err(refuse(
                    "a_principal_view_shows_it",
                    format!(
                        "face {live} is square to an axis of the part: add the principal view \
                         that looks at it (front, top, right, left, bottom)"
                    ),
                ));
            }
            let edge_on = |v: &ProjectedView| {
                v.shaded_raster.is_none()
                    && v.projection != ProjectionType::Isometric
                    && n.dot(&looking_along(v.projection)).abs() <= SQUARE
            };
            let parent = match on {
                Some(on) => Some(taken_from(on)?).filter(|v| edge_on(v)),
                None => drawing.views.iter().find(|v| edge_on(v)),
            }
            .ok_or_else(|| {
                refuse(
                    "not_edge_on",
                    format!(
                        "the arrow for this view stands on a view that sees face {live} edge-on, \
                         and {} does not",
                        if on.is_some() {
                            "the one named"
                        } else {
                            "any view of this sheet"
                        }
                    ),
                )
            })?;
            let page = Page::of(parent.projection);
            let (u, v) = super::section_view::page_axes(n)
                .ok_or_else(|| refuse("no_direction", "the face has no direction"))?;
            let view = super::dimensioning::added_view(
                model,
                source,
                ProjectionType::Custom {
                    rotation: [u.x, u.y, u.z, v.x, v.y, v.z, n.x, n.y, n.z],
                },
                record.name(),
                [0.0, 0.0],
                scale.unwrap_or(parent.scale),
            )
            .map_err(drawing_failed)?;
            let (lo, hi) = reach(&part, &page, std::slice::from_ref(face))?;
            let out = unit(page.across(*normal))
                .ok_or_else(|| refuse("not_edge_on", "the face is not seen edge-on"))?;
            // The middle of the face's edge, on its own trace.
            let mid = [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1])];
            let o = page.at(*origin);
            let off = (mid[0] - o[0]) * out[0] + (mid[1] - o[1]) * out[1];
            Ok(BuiltView {
                view,
                parent: parent.id.0,
                mark: Mark::Arrow {
                    tip: [mid[0] - off * out[0], mid[1] - off * out[1]],
                    dir: [-out[0], -out[1]],
                },
            })
        }
    }
}

impl BuiltView {
    /// Put the view on the sheet as `id`, at `position` or -- when none is
    /// given -- at the nearest free paper to the view it is taken from. A view
    /// already there under `id` is replaced where it stands, its dimensions
    /// with it (an added one is measured onto it again by its record). Returns
    /// the position it took.
    fn put(
        mut self,
        drawing: &mut Drawing,
        id: Uuid,
        record: &AuthoredView,
        position: Option<[f64; 2]>,
    ) -> Result<[f64; 2], DimensionRefusal> {
        let on = view_index(drawing, &self.parent.to_string())?;
        let existing = drawing.views.iter().position(|v| v.id.0 == id);
        self.view.id = ProjectedViewId(id);
        if let Some(i) = existing {
            free_of_others(drawing, i)?;
        }
        // A view redrawn keeps its middle where it was on the paper.
        let near = existing.map(|i| {
            let old = &drawing.views[i];
            let middle = |v: &ProjectedView| {
                let e = &v.extent;
                [
                    0.5 * (e.min_x + e.max_x) * v.scale,
                    0.5 * (e.min_y + e.max_y) * v.scale,
                ]
            };
            let (was, now) = (middle(old), middle(&self.view));
            [
                old.position_mm[0] + was[0] - now[0],
                old.position_mm[1] + was[1] - now[1],
            ]
        });
        self.view.position_mm = match position.or(near) {
            Some(p) => p,
            None => match super::layout::free_view_position(drawing, &self.view, Some(on)) {
                Some(p) => p,
                None => return Err(self.no_room(drawing, on)),
            },
        };
        self.view.canonicalize();
        let at = self.view.position_mm;
        give_way(drawing, id, &record.letter);
        let vi = match existing {
            Some(i) => {
                drawing.views[i] = self.view;
                drawing.sections.retain(|s| s.plane.section_view_idx != i);
                drawing.details.retain(|d| d.detail_view_idx != i);
                drawing.view_arrows.retain(|a| a.view_idx != i);
                i
            }
            None => {
                drawing.views.push(self.view);
                drawing.views.len() - 1
            }
        };
        let letter = record.letter.clone();
        match self.mark {
            Mark::Section {
                origin,
                normal,
                steps,
                path,
                arrow,
            } => {
                let line = match path.as_slice() {
                    [p0, corners @ .., p1] => Some(CuttingPlaneLine {
                        ax_view_idx: on,
                        p0: *p0,
                        p1: *p1,
                        corners: corners.to_vec(),
                        arrow_dir: arrow,
                    }),
                    _ => None,
                };
                drawing.sections.push(SheetSection {
                    letter,
                    plane: SectionSemantics {
                        origin,
                        normal,
                        section_view_idx: vi,
                    },
                    steps,
                    line,
                });
                drawing.sections.sort_by(|a, b| a.letter.cmp(&b.letter));
            }
            Mark::Detail { centre, radius } => drawing.details.push(DetailSemantics {
                letter,
                parent_view_idx: on,
                detail_view_idx: vi,
                centre,
                radius,
            }),
            Mark::Arrow { tip, dir } => drawing.view_arrows.push(ViewArrow {
                letter,
                on_view_idx: on,
                view_idx: vi,
                tip,
                dir,
            }),
        }
        drawing.authored_views.insert(id, record.clone());
        Ok(at)
    }

    /// No free paper at this scale: the largest ISO scale that has some.
    fn no_room(&self, drawing: &Drawing, on: usize) -> DimensionRefusal {
        let mut probe = self.view.clone();
        let mut smaller: Vec<f64> = ISO_SCALES
            .iter()
            .copied()
            .filter(|&k| k < self.view.scale * (1.0 - SQUARE))
            .collect();
        smaller.sort_by(|a, b| b.total_cmp(a));
        let fits = smaller.into_iter().find(|&k| {
            probe.scale = k;
            super::layout::free_view_position(drawing, &probe, Some(on)).is_some()
        });
        let sheet = drawing.sheet();
        refuse(
            "no_free_paper",
            match fits {
                Some(k) => format!(
                    "no free paper on the {} sheet for {} at scale {}: it fits at {k}, or on \
                     larger paper",
                    sheet.describe(),
                    self.view.name,
                    self.view.scale
                ),
                None => format!(
                    "no free paper on the {} sheet for {} at any scale: use larger paper or \
                     remove a view",
                    sheet.describe(),
                    self.view.name
                ),
            },
        )
    }
}

/// A view another one is taken from is not redrawn under it: the detail or the
/// marked section would go on showing the view as it was.
fn free_of_others(drawing: &Drawing, vi: usize) -> Result<(), DimensionRefusal> {
    let on_it: Vec<&str> = drawing
        .details
        .iter()
        .filter(|d| d.parent_view_idx == vi)
        .map(|d| d.detail_view_idx)
        .chain(
            drawing
                .view_arrows
                .iter()
                .filter(|a| a.on_view_idx == vi)
                .map(|a| a.view_idx),
        )
        .chain(
            drawing
                .sections
                .iter()
                .filter(|s| s.line.as_ref().is_some_and(|l| l.ax_view_idx == vi))
                .map(|s| s.plane.section_view_idx),
        )
        .filter_map(|i| drawing.views.get(i))
        .map(|v| v.name.as_str())
        .collect();
    if on_it.is_empty() {
        return Ok(());
    }
    Err(refuse(
        "others_taken_from_it",
        format!(
            "{} is taken from {}: remove it first, then redraw this view",
            on_it.join(", "),
            drawing.views[vi].name
        ),
    ))
}

/// `letter` belongs to the authored view `id`. A detail the kernel made by
/// itself on a sheet rebuilt since (the part gained crowded features) may have
/// taken it: that one moves to the next free letter.
fn give_way(drawing: &mut Drawing, id: Uuid, letter: &str) {
    let Some(i) = drawing.details.iter().position(|d| {
        d.letter == letter
            && drawing
                .views
                .get(d.detail_view_idx)
                .is_some_and(|v| v.id.0 != id && !drawing.authored_views.contains_key(&v.id.0))
    }) else {
        return;
    };
    let Some(free) = next_letter(drawing) else {
        return;
    };
    let vi = drawing.details[i].detail_view_idx;
    drawing.details[i].letter = free.clone();
    if let Some(v) = drawing.views.get_mut(vi) {
        v.name = format!("DETAIL {free}");
    }
}

/// One view chosen or redrawn by a layout edit: the record, and where and how
/// large it was drawn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyedAuthoredView {
    pub id: Uuid,
    pub view: AuthoredView,
    pub position_mm: [f64; 2],
    pub scale: f64,
}

/// Plan a chosen view on a copy of the sheet: a new one, or -- `redraws`, a
/// view's name or id -- a section, detail or arrow view drawn again showing
/// something else, under the letter and the id it has. The automatic
/// SECTION A-A is redrawn the same way.
pub fn plan_view(
    model: &BRepModel,
    drawing: &Drawing,
    request: &ViewSpec<u32>,
    redraws: Option<&str>,
    position: Option<[f64; 2]>,
    scale: Option<f64>,
) -> Result<DimensionPlan, DimensionRefusal> {
    if position.is_some_and(|p| p.iter().any(|c| !c.is_finite())) {
        return Err(refuse("bad_position", "position_mm must be two numbers"));
    }
    let was = redraws.map(|v| view_index(drawing, v)).transpose()?;
    let id = was.map_or_else(Uuid::new_v4, |i| drawing.views[i].id.0);
    let view = record(model, drawing, request, was.map(|_| id))?;
    let scale = scale.or(was.map(|i| drawing.views[i].scale));
    let built = build(model, drawing, &view, scale)?;
    let scale = built.view.scale;
    let mut sheet = drawing.clone();
    let position_mm = built.put(&mut sheet, id, &view, position)?;
    let remeasured = remeasure(model, &mut sheet, id);
    Ok(DimensionPlan {
        drawing: sheet,
        done: format!(
            "{} {} at scale {scale}",
            view.name(),
            if was.is_some() {
                "drawn again"
            } else {
                "added"
            }
        ),
        edit: LayoutEdit {
            authored_views: vec![KeyedAuthoredView {
                id,
                view,
                position_mm,
                scale,
            }],
            ..LayoutEdit::default()
        },
        dimensions: remeasured,
    })
}

/// The dimensions added on view `id`, measured onto it again.
fn remeasure(model: &BRepModel, sheet: &mut Drawing, id: Uuid) -> Vec<String> {
    let on_it: BTreeSet<String> = sheet
        .added_dimensions
        .iter()
        .filter(|(_, a)| view_index(sheet, &a.view).is_ok_and(|i| sheet.views[i].id.0 == id))
        .map(|(k, _)| k.clone())
        .collect();
    if on_it.is_empty() {
        return Vec::new();
    }
    materialize_added_dimensions(model, sheet, Some(&on_it))
        .into_iter()
        .filter(|m| m.refused.is_none())
        .map(|m| m.id)
        .collect()
}

/// Draw one recorded view at its place in the history, as the live request
/// did. A record that no longer draws is kept without its view, so the
/// certificate says the sheet has lost it.
pub fn replay(
    model: &BRepModel,
    drawing: &mut Drawing,
    was: &KeyedAuthoredView,
) -> Result<(), DimensionRefusal> {
    let drawn = build(model, drawing, &was.view, Some(was.scale))
        .and_then(|b| b.put(drawing, was.id, &was.view, Some(was.position_mm)));
    if let Err(r) = drawn {
        if drawing.remove_view(ProjectedViewId(was.id)) {
            drawing.retired_letters.retain(|l| *l != was.view.letter);
        }
        drawing.authored_views.insert(was.id, was.view.clone());
        return Err(r);
    }
    Ok(())
}

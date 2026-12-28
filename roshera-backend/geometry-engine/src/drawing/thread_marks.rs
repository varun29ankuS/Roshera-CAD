//! How a tapped hole is drawn (ISO 6410-1): the drilled wall stays the outline
//! it is, and the thread's major diameter is a narrow line round it.
//!
//! - Seen end-on: about three quarters of a circle, open at the upper right.
//! - Cut along its axis: two narrow lines beside the walls, and a wide line
//!   across where the full thread ends.
//! - Behind material: the same, dashed.
//!
//! The narrow line stands off the wall by the real depth of the thread, but
//! never so close on paper that the two run together ([`LEAST_GAP_MM`]), so
//! where it is drawn depends on the view's scale and is worked out when it is
//! inked. Only a confirmed thread is drawn, as only a confirmed one is written.

use super::hole_features::HoleStack;
use super::types::{ProjectedCircle, ProjectedView, ProjectionType};
use crate::gdt::Annotation;
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use serde::{Deserialize, Serialize};

/// Least distance on paper between the lines of the two diameters, mm.
const LEAST_GAP_MM: f64 = 0.7;
/// Where the open circle starts, degrees anticlockwise from the right, and how
/// far it runs. Turned off the centre lines, so its ends do not lie on them.
const ARC_FROM_DEG: f64 = 100.0;
const ARC_SWEEP_DEG: f64 = 270.0;
/// Chord of an arc a detail view cuts short.
const ARC_STEP_DEG: f64 = 3.0;

/// The thread of one hole in one view, in the view's own millimetres.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadMark {
    pub place: ThreadPlace,
    /// Half the drawn width of the drilled hole and of the thread.
    pub minor: f64,
    pub major: f64,
    /// Material stands in front of it.
    pub hidden: bool,
    /// Faces of the drilled wall.
    pub faces: Vec<u32>,
    /// The disc `[x, y, r]` a detail view shows; the mark ends at its edge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<[f64; 3]>,
    /// The strip of a stepped or half section it belongs to; it ends there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band: Option<super::section_steps::Band>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "seen")]
pub enum ThreadPlace {
    EndOn {
        centre: [f64; 2],
    },
    /// Along the axis, from the first full thread to the last. `ends` where the
    /// thread stops inside the hole.
    Along {
        from: [f64; 2],
        to: [f64; 2],
        ends: bool,
    },
}

/// One line of a mark, in the view's millimetres.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadLine {
    pub shape: ThreadShape,
    /// Drawn at the outline's width, not the narrow one.
    pub wide: bool,
    pub dashed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ThreadShape {
    /// Point to point.
    Path(Vec<[f64; 2]>),
    /// Anticlockwise from `from_deg` over `sweep_deg`.
    Arc {
        centre: [f64; 2],
        radius: f64,
        from_deg: f64,
        sweep_deg: f64,
    },
}

impl ThreadShape {
    /// What of it lies in the disc `[x, y, r]`.
    fn inside(self, disc: [f64; 3]) -> Vec<ThreadShape> {
        self.kept(
            |centre, radius| (centre[0] - disc[0]).hypot(centre[1] - disc[1]) + radius <= disc[2],
            |points| super::detail_view::clip_polyline(points, [disc[0], disc[1]], disc[2]),
        )
    }

    /// What of it lies in a strip of a section.
    fn in_band(self, band: &super::section_steps::Band) -> Vec<ThreadShape> {
        let [x, y] = band.along;
        self.kept(
            |c, r| {
                band.holds([c[0] - r * x, c[1] - r * y]) && band.holds([c[0] + r * x, c[1] + r * y])
            },
            |points| band.clip(points),
        )
    }

    /// The shape as it is when its whole ring is kept, else its clipped path.
    fn kept(
        self,
        whole: impl Fn([f64; 2], f64) -> bool,
        clip: impl Fn(&[[f64; 2]]) -> Vec<Vec<[f64; 2]>>,
    ) -> Vec<ThreadShape> {
        let points = match self {
            Self::Path(points) => points,
            Self::Arc {
                centre,
                radius,
                from_deg,
                sweep_deg,
            } => {
                if whole(centre, radius) {
                    return vec![self];
                }
                let steps = (sweep_deg / ARC_STEP_DEG).ceil().max(1.0) as usize;
                (0..=steps)
                    .map(|i| {
                        let a = (from_deg + sweep_deg * i as f64 / steps as f64).to_radians();
                        [centre[0] + radius * a.cos(), centre[1] + radius * a.sin()]
                    })
                    .collect()
            }
        };
        clip(&points)
            .into_iter()
            .filter(|piece| piece.len() > 1)
            .map(Self::Path)
            .collect()
    }
}

impl ProjectedView {
    /// The thread lines this view inks: a hidden one goes with the view's
    /// hidden edges.
    pub fn thread_lines(&self) -> Vec<ThreadLine> {
        self.thread_marks
            .iter()
            .filter(|m| self.show_hidden || !m.hidden)
            .flat_map(|m| m.lines(self.scale))
            .collect()
    }
}

impl ThreadMark {
    /// The lines to ink in a view of this scale.
    pub fn lines(&self, scale: f64) -> Vec<ThreadLine> {
        self.whole_lines(scale)
            .into_iter()
            .flat_map(|l| {
                let (wide, dashed) = (l.wide, l.dashed);
                let in_disc = match self.within {
                    Some(disc) => l.shape.inside(disc),
                    None => vec![l.shape],
                };
                in_disc
                    .into_iter()
                    .flat_map(|shape| match &self.band {
                        Some(band) => shape.in_band(band),
                        None => vec![shape],
                    })
                    .map(move |shape| ThreadLine {
                        shape,
                        wide,
                        dashed,
                    })
            })
            .collect()
    }

    fn whole_lines(&self, scale: f64) -> Vec<ThreadLine> {
        let gap = if scale.is_finite() && scale > 0.0 {
            LEAST_GAP_MM / scale
        } else {
            LEAST_GAP_MM
        };
        let half = self.major.max(self.minor + gap);
        let line = |shape, wide| ThreadLine {
            shape,
            wide: wide && !self.hidden,
            dashed: self.hidden,
        };
        match self.place {
            ThreadPlace::EndOn { centre } => vec![line(
                ThreadShape::Arc {
                    centre,
                    radius: half,
                    from_deg: ARC_FROM_DEG,
                    sweep_deg: ARC_SWEEP_DEG,
                },
                false,
            )],
            ThreadPlace::Along { from, to, ends } => {
                let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
                let len = dx.hypot(dy);
                if len <= 0.0 {
                    return Vec::new();
                }
                let across = [-dy / len * half, dx / len * half];
                let at =
                    |p: [f64; 2], side: f64| [p[0] + side * across[0], p[1] + side * across[1]];
                let run = |a: [f64; 2], b: [f64; 2]| ThreadShape::Path(vec![a, b]);
                let mut lines: Vec<ThreadLine> = [1.0, -1.0]
                    .iter()
                    .map(|&s| line(run(at(from, s), at(to, s)), false))
                    .collect();
                if ends {
                    lines.push(line(run(at(to, 1.0), at(to, -1.0)), true));
                }
                lines
            }
        }
    }
}

/// The page of a view: a world point on it, its right, its up, and the line of
/// sight.
#[derive(Debug, Clone, Copy)]
pub struct Page {
    pub origin: Point3,
    pub right: Vector3,
    pub up: Vector3,
    /// The view cuts the part on the page's own plane.
    pub cut: bool,
}

impl Page {
    /// The page of an orthographic view, through the model's origin: the one
    /// projection every line of the view is drawn with. A pictorial has none.
    pub fn of(projection: ProjectionType) -> Option<Self> {
        if matches!(
            projection,
            ProjectionType::Isometric | ProjectionType::Custom { .. }
        ) {
            return None;
        }
        let m = super::projection::view_matrix_for_projection(projection);
        let page = |v: Vector3| m.transform_vector(&v);
        let (x, y, z) = (page(Vector3::X), page(Vector3::Y), page(Vector3::Z));
        Some(Self {
            origin: Point3::new(0.0, 0.0, 0.0),
            right: Vector3::new(x.x, y.x, z.x),
            up: Vector3::new(x.y, y.y, z.y),
            cut: false,
        })
    }
}

/// The holes of `solid_id` on whose walls a confirmed thread is stated. A part
/// without one is not searched for holes.
pub(crate) fn threaded_holes(model: &BRepModel, solid_id: SolidId) -> Vec<HoleStack> {
    let stated = model.gdt.iter().any(|(_, on)| {
        on.iter()
            .any(|a| matches!(a, Annotation::Thread(c) if c.confirmed))
    });
    if !stated {
        return Vec::new();
    }
    let mut holes = super::hole_features::recognize_hole_stacks(model, solid_id);
    holes.retain(|h| h.thread.is_some());
    holes
}

/// Where the full thread runs, from the entry face along the axis, and whether
/// it stops inside the hole.
struct Run {
    from: f64,
    to: f64,
    ends: bool,
}

fn run_of(model: &BRepModel, hole: &HoleStack, major: f64, tol: f64) -> Option<Run> {
    let axis = Vector3::from(hole.axis);
    let entry = Point3::from(hole.entry_point);
    // The mouth is wider than the thread down to here.
    let bore = hole.counterbore.as_ref().map_or(0.0, |c| c.depth);
    let sink = hole.countersink.as_ref().map_or(0.0, |c| {
        let half = (0.5 * c.angle_deg).to_radians().tan();
        (0.5 * c.diameter - major).max(0.0) / half
    });
    let from = bore.max(sink);
    let wall = hole
        .drill_faces
        .iter()
        .filter_map(|&f| {
            let face = model.faces.get(f)?;
            super::centerlines::face_axial_extent(model, face, entry, axis)
        })
        .map(|(_, far)| far)
        .fold(f64::NEG_INFINITY, f64::max);
    let stated = hole.thread.as_ref()?.claim.depth;
    let to = stated.map_or(wall, |d| d.min(wall));
    (to.is_finite() && to > from + tol).then_some(Run {
        from,
        to,
        ends: to < wall - tol,
    })
}

/// The threads an orthographic view of `solid_id` shows.
pub(crate) fn view_thread_marks(
    model: &BRepModel,
    solid_id: SolidId,
    view: &ProjectedView,
) -> Vec<ThreadMark> {
    Page::of(view.projection).map_or_else(Vec::new, |page| {
        let holes = threaded_holes(model, solid_id);
        thread_marks(model, &holes, &page, &view.circles, &view.hidden_circles)
    })
}

/// The threads of `holes` as a view on `page` shows them. `circles` and
/// `hidden_circles` are the view's own: a thread seen end-on is hidden exactly
/// where its hole is. A hole the page neither faces nor lies along is left
/// without its thread, as pictorial views are.
pub fn thread_marks(
    model: &BRepModel,
    holes: &[HoleStack],
    page: &Page,
    circles: &[ProjectedCircle],
    hidden_circles: &[ProjectedCircle],
) -> Vec<ThreadMark> {
    let tol = model.tolerance();
    holes
        .iter()
        .filter_map(|hole| mark(model, hole, page, circles, hidden_circles, tol))
        .collect()
}

fn mark(
    model: &BRepModel,
    hole: &HoleStack,
    page: &Page,
    circles: &[ProjectedCircle],
    hidden_circles: &[ProjectedCircle],
    tol: Tolerance,
) -> Option<ThreadMark> {
    let major = 0.5 * hole.thread.as_ref()?.claim.size()?.major;
    let minor = 0.5 * hole.diameter;
    let run = run_of(model, hole, major, tol.distance())?;
    let axis = Vector3::from(hole.axis);
    let entry = Point3::from(hole.entry_point);
    let sight = page.right.cross(&page.up);
    let on_page = |p: Point3| {
        let d = p - page.origin;
        [d.dot(&page.right), d.dot(&page.up)]
    };
    let slope = axis.dot(&sight);
    let made = |place, minor, major, hidden| {
        Some(ThreadMark {
            place,
            minor,
            major,
            hidden,
            faces: hole.drill_faces.clone(),
            within: None,
            band: None,
        })
    };

    if axis.cross(&sight).magnitude() <= tol.angle() {
        let centre = on_page(entry);
        let depth = (page.origin - entry).dot(&axis);
        if page.cut && depth > run.from && depth < run.to {
            return made(ThreadPlace::EndOn { centre }, minor, major, false);
        }
        let drawn = |set: &[ProjectedCircle]| {
            set.iter().any(|c| {
                (c.r - minor).abs() <= tol.distance()
                    && c.face_ids.iter().any(|f| hole.drill_faces.contains(f))
            })
        };
        let hidden = !drawn(circles);
        if hidden && !drawn(hidden_circles) {
            return None;
        }
        return made(ThreadPlace::EndOn { centre }, minor, major, hidden);
    }
    if slope.abs() > tol.angle() {
        return None;
    }
    // Where the page cuts beside the axis, it cuts both cylinders narrower.
    let (minor, major) = if page.cut {
        let off = (entry - page.origin).dot(&sight);
        if off.abs() >= minor - tol.distance() {
            return None;
        }
        let half = |r: f64| (r * r - off * off).sqrt();
        (half(minor), half(major))
    } else {
        (minor, major)
    };
    made(
        ThreadPlace::Along {
            from: on_page(entry + axis * run.from),
            to: on_page(entry + axis * run.to),
            ends: run.ends,
        },
        minor,
        major,
        !page.cut,
    )
}

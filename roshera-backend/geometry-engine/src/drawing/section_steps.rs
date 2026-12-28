//! Sections cut in more than one plane: a STEPPED section (parallel planes
//! joined by steps) and a HALF section (one half cut, the other seen from
//! outside).
//!
//! Along the line of sight, what the page shows at a point depends only on how
//! deep the part is cut away THERE. So the page is divided into strips, each
//! with its own depth of cut (none in the uncut half); each strip is the
//! ordinary full section -- or the ordinary outside view -- of the whole part,
//! kept inside the strip. Nothing about cutting, hatching or hiding is done a
//! second way here. Where two strips meet no line is drawn: the step is not an
//! edge of the part (ISO 128-44).

use serde::{Deserialize, Serialize};

use super::projection::ProjectionError;
use super::section_view::{cut_caps, page_axes, section_view, SectionCacheScope};
use super::types::{
    Polyline2d, ProjectedEllipse, ProjectedView, ProjectionType, ViewExtent, ViewSource,
};
use crate::math::{Point3, Vector3};
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;

/// Two lengths on the part are one within this, mm.
const SAME: f64 = 1e-6;
/// Points round a circle or ellipse a strip cuts through.
const RING: usize = 256;

/// One strip of the page and how deep the part is cut away in it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SectionStrip {
    /// Where it starts and ends along [`SectionSteps::along`], measured from
    /// the world's origin; `None` runs on past the part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<f64>,
    /// The plane's distance from the world's origin along the section's
    /// normal. `None`: not cut, seen from outside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<f64>,
}

impl SectionStrip {
    /// Its ends, a missing one endless.
    pub fn span(&self) -> [f64; 2] {
        [
            self.from.unwrap_or(f64::NEG_INFINITY),
            self.to.unwrap_or(f64::INFINITY),
        ]
    }
}

/// How a section that is not one full plane is cut.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectionSteps {
    /// Unit world direction the strips follow one another in: along the
    /// cutting line, square to the section's normal.
    pub along: [f64; 3],
    pub strips: Vec<SectionStrip>,
}

/// A band of the page: what lies between two parallel lines.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Band {
    /// Unit page direction across the band.
    pub along: [f64; 2],
    pub span: [f64; 2],
}

impl Band {
    fn at(&self, p: [f64; 2]) -> f64 {
        p[0] * self.along[0] + p[1] * self.along[1]
    }

    /// Whether the point is in the band, its borders with it.
    pub fn holds(&self, p: [f64; 2]) -> bool {
        let s = self.at(p);
        s >= self.span[0] - SAME && s <= self.span[1] + SAME
    }

    /// The pieces of a polyline inside the band, in order.
    pub fn clip(&self, points: &[[f64; 2]]) -> Vec<Vec<[f64; 2]>> {
        let [lo, hi] = [self.span[0] - SAME, self.span[1] + SAME];
        let mut pieces: Vec<Vec<[f64; 2]>> = Vec::new();
        let mut open = false;
        for w in points.windows(2) {
            let (a, b) = (self.at(w[0]), self.at(w[1]));
            // The share of the segment between the two borders.
            let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
            if (b - a).abs() <= f64::EPSILON * (a.abs() + b.abs()) {
                if a < lo || a > hi {
                    open = false;
                    continue;
                }
            } else {
                let (x, y) = ((lo - a) / (b - a), (hi - a) / (b - a));
                t0 = t0.max(x.min(y));
                t1 = t1.min(x.max(y));
            }
            let len = (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
            if (t1 - t0) * len <= 2.0 * SAME {
                open = false;
                continue;
            }
            let on = |t: f64| {
                if t <= 0.0 {
                    w[0]
                } else if t >= 1.0 {
                    w[1]
                } else {
                    [
                        w[0][0] + t * (w[1][0] - w[0][0]),
                        w[0][1] + t * (w[1][1] - w[0][1]),
                    ]
                }
            };
            match pieces.last_mut().filter(|_| open && t0 <= 0.0) {
                Some(piece) => piece.push(on(t1)),
                None => pieces.push(vec![on(t0), on(t1)]),
            }
            open = t1 >= 1.0;
        }
        pieces
    }

    /// The band with ends that can be written down: an endless side stops
    /// clear of everything in `e`.
    fn within(&self, e: &ViewExtent) -> Self {
        let far = 2.0
            * [e.min_x, e.min_y, e.max_x, e.max_y]
                .iter()
                .fold(1.0_f64, |m, v| m.max(v.abs()));
        Self {
            along: self.along,
            span: [self.span[0].max(-far), self.span[1].min(far)],
        }
    }
}

/// Draw the part cut in `steps`, seen against `normal` (unit), as one view.
/// `Ok(None)` when a strip's plane meets no material inside the strip.
#[allow(clippy::too_many_arguments)]
pub fn stepped_section_view(
    model: &BRepModel,
    solid: SolidId,
    part_id: uuid::Uuid,
    normal: Vector3,
    steps: &SectionSteps,
    name: &str,
    pos: [f64; 2],
    scale: f64,
) -> Result<Option<ProjectedView>, ProjectionError> {
    let _cuts = SectionCacheScope::enter(model);
    let Some((right, up)) = page_axes(normal) else {
        return Ok(None);
    };
    let along = Vector3::new(steps.along[0], steps.along[1], steps.along[2]);
    let dir = [along.dot(&right), along.dot(&up)];
    let mut whole: Option<ProjectedView> = None;
    for strip in &steps.strips {
        let band = Band {
            along: dir,
            span: strip.span(),
        };
        let piece = match strip.offset {
            Some(offset) => {
                let at = Point3::ORIGIN + normal * offset;
                let caps =
                    cut_caps(model, solid, at, normal).map_err(ProjectionError::SectionCut)?;
                let met = caps.iter().any(|cap| {
                    let [lo, hi] = band.span;
                    cap.indices.iter().any(|t| {
                        let s = t
                            .iter()
                            .filter_map(|&i| cap.vertices.get(i as usize))
                            .map(|p| (*p - Point3::ORIGIN).dot(&along))
                            .fold([f64::INFINITY, f64::NEG_INFINITY], |[a, b], s| {
                                [a.min(s), b.max(s)]
                            });
                        s[1].min(hi) - s[0].max(lo) > SAME
                    })
                });
                if !met {
                    return Ok(None);
                }
                section_view(model, solid, part_id, at, normal, name, pos, scale)?
            }
            None => Some(super::dimensioning::added_view(
                model,
                ViewSource::Part {
                    part_id,
                    solid_id: solid,
                },
                ProjectionType::Custom {
                    rotation: [
                        right.x, right.y, right.z, up.x, up.y, up.z, normal.x, normal.y, normal.z,
                    ],
                },
                name,
                pos,
                scale,
            )?),
        };
        let Some(piece) = piece else {
            return Ok(None);
        };
        let kept = inside(piece, &band, strip.offset.is_some());
        whole = Some(match whole {
            None => kept,
            Some(so_far) => joined(so_far, kept),
        });
    }
    Ok(whole.map(|mut v| {
        v.extent = reach(&v).unwrap_or(v.extent);
        v
    }))
}

/// What of a strip's view lies in its band. The centre lines of the part are
/// the same in every strip of a section; a cut strip carries them whole, for
/// an axis on the border of two strips belongs to both.
fn inside(mut v: ProjectedView, band: &Band, cut: bool) -> ProjectedView {
    let clip = |lines: Vec<Polyline2d>| -> Vec<Polyline2d> {
        lines
            .iter()
            .flat_map(|l| band.clip(&l.points))
            .map(Polyline2d::from_points)
            .collect()
    };
    let mut lines = clip(std::mem::take(&mut v.polylines));
    v.circles.retain(|c| {
        let ellipse = ProjectedEllipse {
            cx: c.cx,
            cy: c.cy,
            rx: c.r,
            ry: c.r,
            rotation: 0.0,
            face_ids: Vec::new(),
        };
        round_inside(&ellipse, band, &mut lines)
    });
    v.ellipses.retain(|e| round_inside(e, band, &mut lines));
    v.polylines = lines;
    v.hatch_polylines = clip(std::mem::take(&mut v.hatch_polylines));
    // A section shows what is seen, and only that.
    v.hidden_polylines.clear();
    v.hidden_circles.clear();
    v.hidden_ellipses.clear();
    v.polyline_sources.clear();
    if cut {
        for mark in &mut v.thread_marks {
            mark.band = Some(band.within(&v.extent));
        }
        let scale = v.scale;
        v.thread_marks.retain(|m| !m.lines(scale).is_empty());
    } else {
        v.thread_marks.clear();
        v.centerlines.clear();
    }
    v
}

/// Whether the whole of a ring lies in the band; the arcs of one that is
/// partly in it go to `lines`.
fn round_inside(e: &ProjectedEllipse, band: &Band, lines: &mut Vec<Polyline2d>) -> bool {
    let (s, c) = e.rotation.sin_cos();
    let ring: Vec<[f64; 2]> = (0..=RING)
        .map(|i| {
            let (y, x) = (std::f64::consts::TAU * i as f64 / RING as f64).sin_cos();
            let (x, y) = (e.rx * x, e.ry * y);
            [e.cx + x * c - y * s, e.cy + x * s + y * c]
        })
        .collect();
    if ring.iter().all(|p| band.holds(*p)) {
        return true;
    }
    lines.extend(band.clip(&ring).into_iter().map(Polyline2d::from_points));
    false
}

/// Two strips on one page. A line on their border is in both: kept once.
fn joined(mut a: ProjectedView, b: ProjectedView) -> ProjectedView {
    let close = |p: &[f64; 2], q: &[f64; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) <= SAME;
    let same = |k: &Polyline2d, l: &Polyline2d| {
        k.points.len() == l.points.len()
            && (k.points.iter().zip(&l.points).all(|(p, q)| close(p, q))
                || k.points
                    .iter()
                    .zip(l.points.iter().rev())
                    .all(|(p, q)| close(p, q)))
    };
    for line in b.polylines {
        if !a.polylines.iter().any(|k| same(k, &line)) {
            a.polylines.push(line);
        }
    }
    a.hatch_polylines.extend(b.hatch_polylines);
    a.circles.extend(b.circles);
    a.ellipses.extend(b.ellipses);
    a.thread_marks.extend(b.thread_marks);
    a.centerlines.extend(b.centerlines);
    a.centerlines = super::centerlines::dedup_centerlines(std::mem::take(&mut a.centerlines));
    a
}

/// The box of the lines a view shows.
fn reach(v: &ProjectedView) -> Option<ViewExtent> {
    let rings = v
        .circles
        .iter()
        .map(|c| (c.cx, c.cy, c.r))
        .chain(v.ellipses.iter().map(|e| (e.cx, e.cy, e.rx.max(e.ry))))
        .flat_map(|(x, y, r)| [[x - r, y - r], [x + r, y + r]]);
    v.polylines
        .iter()
        .flat_map(|l| l.points.iter().copied())
        .chain(rings)
        .fold(None, |e: Option<ViewExtent>, p| {
            Some(match e {
                None => ViewExtent {
                    min_x: p[0],
                    min_y: p[1],
                    max_x: p[0],
                    max_y: p[1],
                },
                Some(e) => ViewExtent {
                    min_x: e.min_x.min(p[0]),
                    min_y: e.min_y.min(p[1]),
                    max_x: e.max_x.max(p[0]),
                    max_y: e.max_y.max(p[1]),
                },
            })
        })
}

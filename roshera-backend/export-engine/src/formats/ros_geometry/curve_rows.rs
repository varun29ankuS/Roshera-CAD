//! Curves as the native file holds them: every number of the kernel's own
//! curve, none worked out again on the way back in.
//!
//! The kinds a file has always had keep their names and fields, so a reader
//! that knows only those reads them as it did. What it did not hold stands
//! beside them, left out where it is the value written here at `absent`.

use super::{refused, same, Num3};
use geometry_engine::math::Vector3;
use geometry_engine::operations::boolean_general::{KeptBranch, SolvedBranch, SweptBranch};
use geometry_engine::primitives::curve::{
    Arc, Circle, Curve, Ellipse, Line, NurbsCurve, ParameterRange, Polyline,
};
use geometry_engine::primitives::qsic_curve::{Chart, QsicCurve, ResolvedQuadric};
use geometry_engine::primitives::spiral::Spiral;
use serde::{Deserialize, Serialize};
use shared_types::ExportError;
use std::f64::consts::TAU;

pub(super) fn xyz(v: Vector3) -> Num3 {
    [v.x, v.y, v.z]
}

pub(super) fn vec3(a: Num3) -> Vector3 {
    Vector3::new(a[0], a[1], a[2])
}

/// Every number is one, or the thing is refused by name.
pub(super) fn finite<'a>(
    what: &str,
    numbers: impl IntoIterator<Item = &'a f64>,
) -> Result<(), ExportError> {
    if numbers.into_iter().all(|x| x.is_finite()) {
        return Ok(());
    }
    Err(refused(format!("{what} has a number that is not finite")))
}

/// How far a direction's length may be from one, and two directions of a frame
/// from square: what turning a part many times leaves. The kernel reads
/// distances along them as they are.
const TRUE: f64 = 1e-9;

/// Directions of a frame: each of length one, and square to one another.
pub(super) fn frame(what: &str, all: &[&Num3]) -> Result<(), ExportError> {
    let dot = |a: &Num3, b: &Num3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    for (i, a) in all.iter().enumerate() {
        finite(what, *a)?;
        if (dot(a, a) - 1.0).abs() > 2.0 * TRUE {
            return Err(refused(format!("{what} has a direction not of length one")));
        }
        if all.iter().take(i).any(|b| dot(a, b).abs() > TRUE) {
            return Err(refused(format!("{what} has directions not square")));
        }
    }
    Ok(())
}

/// Numbers from the first of a stretch to its last.
pub(super) fn ordered(what: &str, [lo, hi]: [f64; 2]) -> Result<(), ExportError> {
    finite(what, &[lo, hi])?;
    if lo <= hi {
        return Ok(());
    }
    Err(refused(format!("{what} runs from {lo} back to {hi}")))
}

/// A length that has to be more than nothing.
pub(super) fn positive(what: &str, r: f64) -> Result<(), ExportError> {
    if r.is_finite() && r > 0.0 {
        return Ok(());
    }
    Err(refused(format!("{what} has a size of {r}")))
}

/// A curve.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum CurveRow {
    /// A straight line, `start` at 0 and `end` at 1.
    Line {
        start: Num3,
        end: Num3,
        /// Absent: `[0, 1]`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<[f64; 2]>,
    },
    /// A whole circle.
    Circle {
        center: Num3,
        normal: Num3,
        radius: f64,
        /// From the centre to where the circle starts.
        reference: Num3,
        /// The direction its angles are measured from. Absent: `reference`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x_axis: Option<Num3>,
        /// The angle it starts at. Absent: 0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_angle: Option<f64>,
        /// How far round it goes, and which way. Absent: 2 pi.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sweep: Option<f64>,
        /// Absent: `[0, 1]`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<[f64; 2]>,
    },
    /// Part of a circle.
    Arc {
        center: Num3,
        normal: Num3,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        /// The direction the angles are measured from.
        reference: Num3,
        /// The angle it goes through. Absent: `end_angle - start_angle`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sweep: Option<f64>,
        /// Absent: `[0, 1]`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<[f64; 2]>,
    },
    /// A spline whose weights are all exactly 1.
    BSpline {
        control_points: Vec<Num3>,
        knots: Vec<f64>,
        degree: u32,
        /// Absent: from the knot at `degree` to the one that many from the end.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<[f64; 2]>,
    },
    /// A rational spline.
    Nurbs {
        control_points: Vec<Num3>,
        weights: Vec<f64>,
        knots: Vec<f64>,
        degree: u32,
        /// As a `BSpline`'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<[f64; 2]>,
    },
    /// An ellipse or part of one.
    Ellipse {
        center: Num3,
        /// `major_dir x minor_dir`, for a reader that has no `minor_dir`.
        normal: Num3,
        major_dir: Num3,
        minor_dir: Num3,
        major: f64,
        minor: f64,
        range: [f64; 2],
    },
    /// Straight pieces from point to point.
    Polyline {
        vertices: Vec<Num3>,
        /// Absent: `[0, 1]`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<[f64; 2]>,
    },
    /// Where a cylinder meets another or a sphere, in closed form.
    Quartic(Box<QuarticRow>),
    /// Where two surfaces meet, solved along a swept family: the kernel's own
    /// numbers, believed only where its points lie on both surfaces.
    Swept(Box<SweptBranch>),
    /// Where two surfaces meet and no closed form holds: the points it is
    /// solved between, proved again on the way in.
    Solved(Box<KeptBranch>),
    /// A spiral about an axis: `radius[0] + radius[1]·t` from it and
    /// `height[0] + height[1]·t` along it, `t` the angle from `x_axis`.
    Spiral {
        origin: Num3,
        axis: Num3,
        x_axis: Num3,
        radius: [f64; 2],
        height: [f64; 2],
        range: [f64; 2],
    },
    /// The place of a curve an operation left behind: no edge and no face
    /// uses it, and it is of a kind the file has no row for. It keeps the
    /// ids of the curves after it. See [`stand_in`].
    Unused,
}

/// What stands in the kernel where a file has [`CurveRow::Unused`]: a line of
/// no length, which nothing uses.
pub(super) fn stand_in() -> Line {
    Line::new(Vector3::ZERO, Vector3::ZERO)
}

/// Whether `curve` is a [`stand_in`].
pub(super) fn is_stand_in(curve: &dyn Curve) -> bool {
    let line = curve.as_any().downcast_ref::<Line>();
    line.is_some_and(|l| [l.start, l.end].iter().all(|&p| same(&xyz(p), &[0.0; 3])))
}

/// The numbers of a [`CurveRow::Quartic`], named as the kernel names them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuarticRow {
    pub resolved: QuadricRow,
    pub b_origin: Num3,
    pub b_axis: Num3,
    pub b_radius: f64,
    pub b_ref: Num3,
    pub b_ref2: Num3,
    pub chart: ChartRow,
    pub angle0: f64,
    pub sweep: f64,
}

/// The surface a [`QuarticRow`] is solved on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum QuadricRow {
    Cylinder {
        origin: Num3,
        axis: Num3,
        radius: f64,
    },
    Sphere {
        center: Num3,
        radius: f64,
    },
}

/// How a [`QuarticRow`]'s parameter runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ChartRow {
    Theta {
        branch: f64,
    },
    SphereBite {
        theta_m: f64,
        k: f64,
        s_center: f64,
        w: f64,
    },
}

const UNIT: [f64; 2] = [0.0, 1.0];

fn range_unless(range: ParameterRange, absent: [f64; 2]) -> Option<[f64; 2]> {
    let is = [range.start, range.end];
    (!same(&is, &absent)).then_some(is)
}

fn range_or(range: Option<[f64; 2]>, absent: [f64; 2]) -> ParameterRange {
    let [start, end] = range.unwrap_or(absent);
    ParameterRange { start, end }
}

/// The stretch a spline of these knots is over when nothing else is said.
fn knots_range(knots: &[f64], degree: usize) -> Option<[f64; 2]> {
    let last = knots.len().checked_sub(degree + 1)?;
    Some([*knots.get(degree)?, *knots.get(last)?])
}

impl CurveRow {
    /// `curve` as it is written; a kind the file has no row for is refused by
    /// name, never drawn as another.
    pub fn of(curve: &dyn Curve) -> Result<Self, ExportError> {
        let any = curve.as_any();
        let row = if let Some(l) = any.downcast_ref::<Line>() {
            Self::Line {
                start: xyz(l.start),
                end: xyz(l.end),
                range: range_unless(l.range, UNIT),
            }
        } else if let Some(c) = any.downcast_ref::<Circle>() {
            Self::circle(c.arc())
        } else if let Some(a) = any.downcast_ref::<Arc>() {
            let end_angle = a.start_angle + a.sweep_angle;
            Self::Arc {
                center: xyz(a.center),
                normal: xyz(a.normal),
                radius: a.radius,
                start_angle: a.start_angle,
                end_angle,
                reference: xyz(a.x_axis),
                sweep: (!same(&[a.sweep_angle], &[end_angle - a.start_angle]))
                    .then_some(a.sweep_angle),
                range: range_unless(a.range, UNIT),
            }
        } else if let Some(e) = any.downcast_ref::<Ellipse>() {
            Self::Ellipse {
                center: xyz(e.center),
                normal: xyz(e.major_axis.cross(&e.minor_axis)),
                major_dir: xyz(e.major_axis),
                minor_dir: xyz(e.minor_axis),
                major: e.major_length,
                minor: e.minor_length,
                range: [e.range.start, e.range.end],
            }
        } else if let Some(n) = any.downcast_ref::<NurbsCurve>() {
            Self::spline(n)?
        } else if let Some(p) = any.downcast_ref::<Polyline>() {
            Self::Polyline {
                vertices: p.vertices.iter().map(|&v| xyz(v)).collect(),
                range: range_unless(p.range, UNIT),
            }
        } else if let Some(q) = any.downcast_ref::<QsicCurve>() {
            Self::Quartic(Box::new(QuarticRow::of(q)))
        } else if let Some(s) = any.downcast_ref::<Spiral>() {
            Self::Spiral {
                origin: xyz(s.origin),
                axis: xyz(s.z),
                x_axis: xyz(s.x),
                radius: [s.r0, s.r1],
                height: [s.z0, s.z1],
                range: [s.range.start, s.range.end],
            }
        } else if let Some(b) = any.downcast_ref::<SweptBranch>() {
            Self::Swept(Box::new(b.clone()))
        } else if let Some(b) = any.downcast_ref::<SolvedBranch>() {
            Self::Solved(Box::new(b.kept().ok_or_else(|| {
                refused("a solved curve on a surface the native file has no form for".to_string())
            })?))
        } else {
            return Err(refused(format!(
                "a curve of kind {} has no exact form in the native file",
                super::kind_of(curve)
            )));
        };
        // What is written must open: the reader's own checks, before the file is.
        row.to_kernel()?;
        Ok(row)
    }

    fn circle(a: &Arc) -> Self {
        let from_zero = same(&[a.start_angle], &[0.0]);
        let reference = if from_zero {
            a.x_axis
        } else {
            let y = a.normal.cross(&a.x_axis);
            a.x_axis * a.start_angle.cos() + y * a.start_angle.sin()
        };
        Self::Circle {
            center: xyz(a.center),
            normal: xyz(a.normal),
            radius: a.radius,
            reference: xyz(reference),
            x_axis: (!from_zero).then(|| xyz(a.x_axis)),
            start_angle: (!from_zero).then_some(a.start_angle),
            sweep: (!same(&[a.sweep_angle], &[TAU])).then_some(a.sweep_angle),
            range: range_unless(a.range, UNIT),
        }
    }

    fn spline(n: &NurbsCurve) -> Result<Self, ExportError> {
        let control_points = n.control_points.iter().map(|&p| xyz(p)).collect();
        let degree = u32::try_from(n.degree)
            .map_err(|_| refused(format!("a spline of degree {}", n.degree)))?;
        let range = match knots_range(&n.knots, n.degree) {
            Some(absent) => range_unless(n.range, absent),
            None => Some([n.range.start, n.range.end]),
        };
        let knots = n.knots.clone();
        // Exactly 1: a weight a hair off it is another curve.
        Ok(if n.weights.iter().all(|w| same(&[*w], &[1.0])) {
            Self::BSpline {
                control_points,
                knots,
                degree,
                range,
            }
        } else {
            Self::Nurbs {
                control_points,
                weights: n.weights.clone(),
                knots,
                degree,
                range,
            }
        })
    }

    /// The kernel's curve, number for number; numbers that make no curve are
    /// refused.
    pub fn to_kernel(&self) -> Result<Box<dyn Curve>, ExportError> {
        if let Some(r) = self.stretch() {
            ordered("a curve's range", *r)?;
        }
        Ok(match self {
            Self::Line { start, end, range } => {
                finite("a line", start.iter().chain(end))?;
                let mut l = Line::new(vec3(*start), vec3(*end));
                l.range = range_or(*range, UNIT);
                Box::new(l)
            }
            Self::Circle {
                center,
                normal,
                radius,
                reference,
                x_axis,
                start_angle,
                sweep,
                range,
            } => Box::new(all_round(Arc {
                center: vec3(*center),
                normal: vec3(*normal),
                x_axis: vec3(x_axis.unwrap_or(*reference)),
                radius: *radius,
                start_angle: start_angle.unwrap_or(0.0),
                sweep_angle: sweep.unwrap_or(TAU),
                range: range_or(*range, UNIT),
            })?),
            Self::Arc {
                center,
                normal,
                radius,
                start_angle,
                end_angle,
                reference,
                sweep,
                range,
            } => Box::new(round(Arc {
                center: vec3(*center),
                normal: vec3(*normal),
                x_axis: vec3(*reference),
                radius: *radius,
                start_angle: *start_angle,
                sweep_angle: sweep.unwrap_or(end_angle - start_angle),
                range: range_or(*range, UNIT),
            })?),
            Self::BSpline {
                control_points,
                knots,
                degree,
                range,
            } => spline(control_points, None, knots, *degree, *range)?,
            Self::Nurbs {
                control_points,
                weights,
                knots,
                degree,
                range,
            } => spline(control_points, Some(weights), knots, *degree, *range)?,
            Self::Ellipse {
                center,
                normal: _,
                major_dir,
                minor_dir,
                major,
                minor,
                range,
            } => {
                finite("an ellipse", center)?;
                frame("an ellipse", &[major_dir, minor_dir])?;
                positive("an ellipse", *major)?;
                positive("an ellipse", *minor)?;
                Box::new(Ellipse {
                    center: vec3(*center),
                    major_axis: vec3(*major_dir),
                    minor_axis: vec3(*minor_dir),
                    major_length: *major,
                    minor_length: *minor,
                    range: range_or(Some(*range), UNIT),
                })
            }
            Self::Polyline { vertices, range } => {
                finite("a polyline", vertices.iter().flatten())?;
                let mut p = Polyline::new(vertices.iter().map(|&v| vec3(v)).collect())
                    .map_err(|e| refused(format!("a polyline: {e}")))?;
                p.range = range_or(*range, UNIT);
                Box::new(p)
            }
            Self::Quartic(q) => Box::new(q.to_kernel()?),
            Self::Swept(b) => Box::new(b.as_ref().clone().read_back().ok_or_else(|| {
                refused("a curve where two surfaces meet does not lie on them".to_string())
            })?),
            Self::Solved(b) => Box::new(SolvedBranch::from_kept(b).ok_or_else(|| {
                refused("a solved curve is not proved to join its points".to_string())
            })?),
            Self::Spiral {
                origin,
                axis,
                x_axis,
                radius,
                height,
                range,
            } => Box::new(
                Spiral::new(
                    vec3(*origin),
                    (vec3(*x_axis), vec3(*axis)),
                    (radius[0], radius[1]),
                    (height[0], height[1]),
                    (range[0], range[1]),
                )
                .map_err(|e| refused(e.to_string()))?,
            ),
            Self::Unused => Box::new(stand_in()),
        })
    }

    fn stretch(&self) -> Option<&[f64; 2]> {
        match self {
            Self::Line { range, .. }
            | Self::Circle { range, .. }
            | Self::Arc { range, .. }
            | Self::BSpline { range, .. }
            | Self::Nurbs { range, .. }
            | Self::Polyline { range, .. } => range.as_ref(),
            Self::Ellipse { range, .. } | Self::Spiral { range, .. } => Some(range),
            Self::Quartic(_) | Self::Swept(_) | Self::Solved(_) | Self::Unused => None,
        }
    }
}

fn round(a: Arc) -> Result<Arc, ExportError> {
    let what = "a circle or arc";
    finite(what, &xyz(a.center))?;
    finite(what, &[a.start_angle, a.sweep_angle])?;
    frame(what, &[&xyz(a.normal), &xyz(a.x_axis)])?;
    positive(what, a.radius)?;
    Ok(a)
}

/// The circle `a` is, one way round or the other.
fn all_round(a: Arc) -> Result<Circle, ExportError> {
    let a = round(a)?;
    if (a.sweep_angle.abs() - TAU).abs() > TRUE {
        let by = a.sweep_angle;
        return Err(refused(format!("a circle goes round by {by}, not once")));
    }
    Ok(Circle::from_arc(a))
}

fn spline(
    points: &[Num3],
    weights: Option<&Vec<f64>>,
    knots: &[f64],
    degree: u32,
    range: Option<[f64; 2]>,
) -> Result<Box<dyn Curve>, ExportError> {
    finite("a spline", points.iter().flatten().chain(knots))?;
    let weights = weights.map_or_else(|| vec![1.0; points.len()], Clone::clone);
    finite("a spline", &weights)?;
    let mut n = NurbsCurve::new(
        degree as usize,
        points.iter().map(|&p| vec3(p)).collect(),
        weights,
        knots.to_vec(),
    )
    .map_err(|e| refused(format!("a spline: {e}")))?;
    if let Some(absent) = knots_range(knots, degree as usize) {
        n.range = range_or(range, absent);
    }
    Ok(Box::new(n))
}

impl QuarticRow {
    fn of(q: &QsicCurve) -> Self {
        Self {
            resolved: match q.resolved {
                ResolvedQuadric::Cylinder {
                    origin,
                    axis,
                    radius,
                } => QuadricRow::Cylinder {
                    origin: xyz(origin),
                    axis: xyz(axis),
                    radius,
                },
                ResolvedQuadric::Sphere { center, radius } => QuadricRow::Sphere {
                    center: xyz(center),
                    radius,
                },
            },
            b_origin: xyz(q.b_origin),
            b_axis: xyz(q.b_axis),
            b_radius: q.b_radius,
            b_ref: xyz(q.b_ref),
            b_ref2: xyz(q.b_ref2),
            chart: match q.chart {
                Chart::Theta { branch } => ChartRow::Theta { branch },
                Chart::SphereBite {
                    theta_m,
                    k,
                    s_center,
                    w,
                } => ChartRow::SphereBite {
                    theta_m,
                    k,
                    s_center,
                    w,
                },
            },
            angle0: q.angle0,
            sweep: q.sweep,
        }
    }

    fn to_kernel(&self) -> Result<QsicCurve, ExportError> {
        let what = "a cylinder's meeting curve";
        finite(
            what,
            self.b_origin.iter().chain([&self.angle0, &self.sweep]),
        )?;
        frame(what, &[&self.b_axis, &self.b_ref, &self.b_ref2])?;
        positive(what, self.b_radius)?;
        let resolved = match &self.resolved {
            QuadricRow::Cylinder {
                origin,
                axis,
                radius,
            } => {
                finite(what, origin)?;
                frame(what, &[axis])?;
                positive(what, *radius)?;
                ResolvedQuadric::Cylinder {
                    origin: vec3(*origin),
                    axis: vec3(*axis),
                    radius: *radius,
                }
            }
            QuadricRow::Sphere { center, radius } => {
                finite(what, center)?;
                positive(what, *radius)?;
                ResolvedQuadric::Sphere {
                    center: vec3(*center),
                    radius: *radius,
                }
            }
        };
        let chart = match self.chart {
            ChartRow::Theta { branch } => {
                finite(what, &[branch])?;
                Chart::Theta { branch }
            }
            ChartRow::SphereBite {
                theta_m,
                k,
                s_center,
                w,
            } => {
                finite(what, &[theta_m, k, s_center, w])?;
                Chart::SphereBite {
                    theta_m,
                    k,
                    s_center,
                    w,
                }
            }
        };
        Ok(QsicCurve {
            resolved,
            b_origin: vec3(self.b_origin),
            b_axis: vec3(self.b_axis),
            b_radius: self.b_radius,
            b_ref: vec3(self.b_ref),
            b_ref2: vec3(self.b_ref2),
            chart,
            angle0: self.angle0,
            sweep: self.sweep,
        })
    }
}

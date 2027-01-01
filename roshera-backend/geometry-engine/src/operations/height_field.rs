//! A block whose top is a height field: a rectangle on a plane, four upright
//! sides, and over it the tensor-product spline of the heights given.
//!
//! The control points stand over their Greville abscissae, where a spline
//! reproduces its own parameter: the patch's place over the plane is then the
//! parameters times the block's size, exactly, so its sides are flat and
//! upright and its volume is the integral of the heights. Where the heights
//! are one linear function of the place, the top is written as the plane it
//! is, and a side whose heights are linear has a straight top edge.

#![allow(clippy::indexing_slicing)] // Reason: every index is a corner of the block, below 4.

use super::{lifecycle, CommonOptions, OperationError, OperationResult};
use crate::math::nurbs::NurbsSurface;
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::{
    curve::{Curve, Line, NurbsCurve, ParameterRange},
    edge::{Edge, EdgeId, EdgeOrientation},
    face::{Face, FaceOrientation},
    r#loop::{Loop, LoopType},
    shell::{Shell, ShellType},
    solid::{Solid, SolidId},
    surface::{GeneralNurbsSurface, Plane, Surface},
    topology_builder::BRepModel,
    vertex::VertexId,
};

/// The highest degree a height field is taken at.
const MAX_DEGREE: usize = 7;
/// How near a plane or a line every control point lies for the top or an edge
/// to be written as one, in mm: rounding, not a fit.
const FLAT: f64 = 1e-10;

/// A block under a height field.
#[derive(Debug, Clone, PartialEq)]
pub struct HeightField {
    /// The corner the first height stands over.
    pub origin: Point3,
    /// The ways the two sizes run, square to each other; the heights stand
    /// along `x_axis × y_axis`.
    pub x_axis: Vector3,
    pub y_axis: Vector3,
    /// How long the block is each way, in mm.
    pub size: [f64; 2],
    /// Clamped knot vectors along each; the degree is what they and the count
    /// of the heights leave, `knots − heights − 1`.
    pub knots_u: Vec<f64>,
    pub knots_v: Vec<f64>,
    /// `heights[i][j]`, the control heights in mm, `i` along `x_axis`.
    pub heights: Vec<Vec<f64>>,
}

/// A refusal that says what the field needs.
fn refused(needs: String) -> OperationError {
    OperationError::InvalidGeometry(format!("a height field needs {needs}"))
}

/// The degree of a clamped spline of `count` control points on `knots`, and
/// where its control points stand, `0..=1` of the way along.
fn stations(knots: &[f64], count: usize, along: &str) -> OperationResult<(usize, Vec<f64>)> {
    let degree = (knots.len().checked_sub(count + 1))
        .filter(|p| (1..=MAX_DEGREE).contains(p) && count > *p)
        .ok_or_else(|| {
            refused(format!(
                "along {along}, a degree of 1 to {MAX_DEGREE} from knots − heights − 1, and more \
                 heights than the degree ({} knots and {count} heights given)",
                knots.len()
            ))
        })?;
    let (Some(&lo), Some(&hi)) = (knots.first(), knots.last()) else {
        return Err(refused(format!("knots along {along}")));
    };
    let rising = knots.iter().all(|k| k.is_finite())
        && knots.windows(2).all(|w| matches!(w, [a, b] if a <= b))
        && hi > lo;
    let held = |k: f64| knots.iter().filter(|x| **x == k).count();
    if !rising || held(lo) != degree + 1 || held(hi) != degree + 1 {
        return Err(refused(format!(
            "knots along {along} that never fall, the first and the last {} times each",
            degree + 1
        )));
    }
    // A knot held as often as the degree leaves a crease in the top.
    if let Some(k) = (knots.iter()).find(|k| **k > lo && **k < hi && held(**k) >= degree) {
        return Err(refused(format!(
            "a top without a crease: the knot {k} along {along} is held {} times, and may be held \
             {} at most",
            held(*k),
            degree - 1
        )));
    }
    let at = |i: usize| {
        let sum: f64 = knots.iter().skip(i + 1).take(degree).sum();
        (sum / degree as f64 - lo) / (hi - lo)
    };
    Ok((degree, (0..count).map(at).collect()))
}

/// The plane every point of `net` lies on, over the plane of `x` and `y`,
/// where there is one.
fn flat(net: &[Vec<Point3>], x: Vector3, y: Vector3) -> Option<Plane> {
    let (first, last) = (net.first()?, net.last()?);
    let (o, a, b) = (*first.first()?, *last.first()?, *first.last()?);
    let normal = (a - o).cross(&(b - o)).normalize().ok()?;
    let up = x.cross(&y);
    let on = |p: &Point3| (*p - o).dot(&normal).abs() <= FLAT * normal.dot(&up).abs();
    if !net.iter().flatten().all(on) {
        return None;
    }
    Plane::from_point_normal(o, normal).ok()
}

/// The top edge over one side of the block: straight where it is.
fn rim(degree: usize, points: Vec<Point3>, knots: &[f64]) -> OperationResult<Box<dyn Curve>> {
    if let (Some(&a), Some(&b)) = (points.first(), points.last()) {
        let along = (b - a).normalize()?;
        let on = |p: &Point3| (*p - a).cross(&along).magnitude() <= FLAT;
        if points.iter().all(on) {
            return Ok(Box::new(Line::new(a, b)));
        }
    }
    Ok(Box::new(NurbsCurve::bspline(
        degree,
        points,
        knots.to_vec(),
    )?))
}

/// Builds the block under `field`. Refused, naming what is wrong with it,
/// where a size or a height is not positive, the axes are not square, or the
/// knots do not fit the heights.
pub fn height_field_solid(
    model: &mut BRepModel,
    field: &HeightField,
    common: &CommonOptions,
) -> OperationResult<SolidId> {
    let tol = Tolerance::default();
    let least = tol.distance();
    let [long, wide] = field.size;
    if !(long.is_finite() && wide.is_finite() && long > least && wide > least) {
        return Err(refused(format!(
            "both sizes above {least} mm ({long} and {wide} given)"
        )));
    }
    let (x, y) = (field.x_axis.normalize()?, field.y_axis.normalize()?);
    if x.dot(&y).abs() > 1e-9 || !field.origin.is_finite() {
        return Err(refused(
            "a finite corner and two axes square to each other".to_string(),
        ));
    }
    let up = x.cross(&y);
    let columns = field.heights.first().map_or(0, Vec::len);
    if columns == 0 || field.heights.iter().any(|r| r.len() != columns) {
        return Err(refused("rows of heights of one length".to_string()));
    }
    for (i, row) in field.heights.iter().enumerate() {
        for (j, h) in row.iter().enumerate() {
            if !(h.is_finite() && *h > least) {
                return Err(refused(format!(
                    "every height above {least} mm, so that the top stays clear of the base \
                     (the height at row {i}, column {j} is {h})"
                )));
            }
        }
    }
    let (pu, us) = stations(&field.knots_u, field.heights.len(), "x")?;
    let (pv, vs) = stations(&field.knots_v, columns, "y")?;
    let over = |s: f64, t: f64| field.origin + x * (s * long) + y * (t * wide);
    let net: Vec<Vec<Point3>> = (us.iter().zip(&field.heights))
        .map(|(s, row)| {
            (vs.iter().zip(row))
                .map(|(t, h)| over(*s, *t) + up * *h)
                .collect()
        })
        .collect();
    let weights = vec![vec![1.0; columns]; net.len()];
    let top: Box<dyn Surface> = match flat(&net, x, y) {
        Some(plane) => Box::new(plane),
        None => Box::new(GeneralNurbsSurface {
            nurbs: NurbsSurface::new(
                net.clone(),
                weights,
                field.knots_u.clone(),
                field.knots_v.clone(),
                pu,
                pv,
            )
            .map_err(|e| refused(format!("a top that is a spline surface ({e})")))?,
        }),
    };

    // The corners round the base, counter-clockwise seen from above, and the
    // top edge from each to the next.
    let base = [
        over(0.0, 0.0),
        over(1.0, 0.0),
        over(1.0, 1.0),
        over(0.0, 1.0),
    ];
    let row = |i: usize| net.get(i).cloned().unwrap_or_default();
    let column =
        |j: usize| -> Vec<Point3> { net.iter().filter_map(|r| r.get(j)).copied().collect() };
    let rims = [
        (pu, column(0), &field.knots_u, true),
        (pv, row(net.len() - 1), &field.knots_v, true),
        (pu, column(columns - 1), &field.knots_u, false),
        (pv, row(0), &field.knots_v, false),
    ];

    let operands = Some(std::collections::HashSet::new());
    lifecycle::with_rollback_scoped(model, operands, move |model| {
        let vertex = |model: &mut BRepModel, p: Point3| {
            model.vertices.add_or_find(p.x, p.y, p.z, tol.distance())
        };
        let straight = |model: &mut BRepModel, a: (VertexId, Point3), b: (VertexId, Point3)| {
            let curve = model.curves.add(Box::new(Line::new(a.1, b.1)));
            let range = ParameterRange::new(0.0, 1.0);
            model.edges.add(Edge::new(
                0,
                a.0,
                b.0,
                curve,
                EdgeOrientation::Forward,
                range,
            ))
        };
        let mut low = Vec::with_capacity(4);
        let mut high = Vec::with_capacity(4);
        for (p, (_, points, _, along)) in base.iter().zip(&rims) {
            let corner = if *along {
                points.first()
            } else {
                points.last()
            };
            let corner = *corner
                .ok_or_else(|| OperationError::InternalError("a rim has no points".into()))?;
            low.push((vertex(model, *p), *p));
            high.push((vertex(model, corner), corner));
        }
        let next = |all: &[(VertexId, Point3)], k: usize| all[(k + 1) % 4];
        let mut feet: Vec<EdgeId> = Vec::with_capacity(4);
        let mut uprights: Vec<EdgeId> = Vec::with_capacity(4);
        // Each with whether it runs the way round.
        let mut tops: Vec<(EdgeId, bool)> = Vec::with_capacity(4);
        for (k, (degree, points, knots, along)) in rims.into_iter().enumerate() {
            feet.push(straight(model, low[k], next(&low, k)));
            uprights.push(straight(model, low[k], high[k]));
            let curve = rim(degree, points, knots)?;
            let r = curve.parameter_range();
            let range = ParameterRange::new(r.start, r.end);
            let id = model.curves.add(curve);
            let (a, b) = if along {
                (high[k].0, next(&high, k).0)
            } else {
                (next(&high, k).0, high[k].0)
            };
            let edge = Edge::new(0, a, b, id, EdgeOrientation::Forward, range);
            tops.push((model.edges.add(edge), along));
        }

        // Every surface's own normal looks out, and every loop runs
        // counter-clockwise about it.
        let mut shell = Shell::new(0, ShellType::Closed);
        let mut face = |model: &mut BRepModel, on: Box<dyn Surface>, round: &[(EdgeId, bool)]| {
            let mut lp = Loop::new(0, LoopType::Outer);
            for (e, fwd) in round {
                lp.add_edge(*e, *fwd);
            }
            let (surface, lp) = (model.surfaces.add(on), model.loops.add(lp));
            let id = (model.faces).add(Face::new(0, surface, lp, FaceOrientation::Forward));
            crate::tessellation::surface::measure_and_set_face_uv_bounds(model, id);
            shell.add_face(id);
        };
        let under: Vec<(EdgeId, bool)> = feet.iter().rev().map(|e| (*e, false)).collect();
        let bottom = Plane::from_point_normal(field.origin, -up)?;
        face(model, Box::new(bottom), &under);
        for (k, out) in [-y, x, y, -x].into_iter().enumerate() {
            let side = Plane::from_point_normal(base[k], out)?;
            let (rim, along) = tops[k];
            let round = [
                (feet[k], true),
                (uprights[(k + 1) % 4], true),
                (rim, !along),
                (uprights[k], false),
            ];
            face(model, Box::new(side), &round);
        }
        face(model, top, &tops);

        let shell = model.shells.add(shell);
        let solid = model.solids.add(Solid::new(0, shell));
        model.set_solid_provenance(
            solid,
            crate::primitives::provenance::OperationKind::HeightField,
            Vec::new(),
        );
        if common.validate_result {
            use crate::primitives::validation::{validate_solid_scoped, ValidationLevel};
            let report = validate_solid_scoped(model, solid, tol, ValidationLevel::Standard);
            if !report.is_valid {
                return Err(OperationError::InvalidBRep(format!(
                    "height field result invalid: {:?}",
                    report.errors
                )));
            }
        }
        // It is made of nothing in the model: these are all a replay needs.
        let flat3 = |v: Vector3| [v.x, v.y, v.z];
        model.record_operation(
            crate::operations::recorder::RecordedOperation::new("height_field")
                .with_parameters(serde_json::json!({
                    "origin": flat3(field.origin),
                    "x_axis": flat3(field.x_axis),
                    "y_axis": flat3(field.y_axis),
                    "size": field.size,
                    "knots_u": field.knots_u,
                    "knots_v": field.knots_v,
                    "heights": field.heights,
                }))
                .with_output_solids([solid as u64]),
        );
        Ok(solid)
    })
}

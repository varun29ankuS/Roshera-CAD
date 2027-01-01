//! The round of a straight edge between two walls that both run straight along
//! it: flat ones, and round ones with their axis along the edge.
//!
//! Square to the edge the walls are lines and circles, and the ball's middle is
//! where the two stand off by its radius meet: the crossing of a line or a circle
//! with a circle, nearest the edge. It moves straight along the edge, so the round
//! is a cylinder, exactly.

use super::spine_solver::{ParamTrim, SolverKind, SpineRail, SpineRailSample};
use super::{OperationError, OperationResult};
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::curve::{CurveStore, Line};
use crate::primitives::edge::Edge;
use crate::primitives::fillet_surfaces::straight_round;
use crate::primitives::surface::Surface;

/// What stands off a wall by the ball's radius, square to the edge and seen from
/// it.
#[derive(Clone, Copy)]
enum Off {
    /// All `x` with `x` along the unit vector equal to the number.
    Line(Vector3, f64),
    /// The circle about a middle, and the radius of the wall itself.
    Circle(Vector3, f64, f64),
}

impl Off {
    /// The wall with the outward `normal` on the edge at `at`, `along` the unit
    /// direction of the edge; the ball's middle stands `by` out from it.
    fn of(
        wall: &dyn Surface,
        normal: Vector3,
        at: Point3,
        along: Vector3,
        by: f64,
        tol: Tolerance,
    ) -> Option<Self> {
        let Some((on, axis, radius)) = straight_round(wall) else {
            let flat = super::spine_solver::effective_plane(wall, &tol)?;
            let square = flat.normal.dot(&along).abs() <= tol.angle().sin();
            let out = flat.normal * flat.normal.dot(&normal).signum();
            return square.then_some(Self::Line(out, by));
        };
        if axis.cross(&along).magnitude() > tol.angle().sin() {
            return None;
        }
        let middle = on - at;
        let middle = middle - along * middle.dot(&along);
        let own = radius - normal.dot(&middle).signum() * by;
        (own > tol.distance()).then_some(Self::Circle(middle, own, radius))
    }

    /// Where a ball with its middle at `c` touches the wall.
    fn touched(self, c: Vector3, by: f64) -> Option<Vector3> {
        match self {
            Self::Line(normal, _) => Some(c - normal * by),
            Self::Circle(middle, _, radius) => {
                Some(middle + (c - middle).normalize().ok()? * radius)
            }
        }
    }
}

/// Of the points where the two cross the one nearest the edge.
fn crossing(a: Off, b: Off, along: Vector3) -> Option<Vector3> {
    let (foot, across, half) = match (a, b) {
        (Off::Line(..), Off::Line(..)) => return None,
        (Off::Line(n, by), Off::Circle(m, r, _)) | (Off::Circle(m, r, _), Off::Line(n, by)) => {
            let short = by - n.dot(&m);
            (m + n * short, along.cross(&n), r * r - short * short)
        }
        (Off::Circle(m, r, _), Off::Circle(k, s, _)) => {
            let between = k - m;
            let gap = between.magnitude();
            let n = between.normalize().ok()?;
            let to = (gap * gap + r * r - s * s) / (2.0 * gap);
            (m + n * to, along.cross(&n), r * r - to * to)
        }
    };
    if half < 0.0 {
        return None;
    }
    let half = half.sqrt();
    let [p, q] = [foot + across * half, foot - across * half];
    Some(if p.magnitude() <= q.magnitude() { p } else { q })
}

/// The round of `radius` along the straight `edge` between `walls` with the
/// outward `normals`, its middle standing `out` times the radius out from both.
/// Nothing where the edge or a wall is not straight along it, where the walls are
/// both flat, or where no ball of the size touches both.
#[allow(clippy::too_many_arguments)] // Reason: one edge and its two walls.
pub(super) fn solve(
    curves: &CurveStore,
    edge: &Edge,
    walls: [&dyn Surface; 2],
    normals: [Vector3; 2],
    out: f64,
    radius: f64,
    (trim, stations): (ParamTrim, usize),
    tol: Tolerance,
) -> OperationResult<Option<SpineRail>> {
    let straight = curves.get(edge.curve_id).is_some_and(|c| c.is_linear(tol));
    if !straight || edge.is_loop() {
        return Ok(None);
    }
    let at = edge.evaluate(trim.map(0.0), curves)?;
    let to = edge.evaluate(trim.map(1.0), curves)?;
    let Ok(along) = (to - at).normalize() else {
        return Ok(None);
    };
    let by = out * radius;
    let off = |k: usize| Off::of(walls[k], normals[k], at, along, by, tol);
    let (Some(a), Some(b)) = (off(0), off(1)) else {
        return Ok(None);
    };
    let Some(middle) = crossing(a, b, along) else {
        return Ok(None);
    };
    let (Some(on_a), Some(on_b)) = (a.touched(middle, by), b.touched(middle, by)) else {
        return Ok(None);
    };
    let last = stations.max(2) - 1;
    let samples: Vec<SpineRailSample> = (0..=last)
        .map(|i| {
            let part = i as f64 / last as f64;
            let gone = (to - at) * part;
            SpineRailSample {
                edge_parameter: trim.map(part),
                arc_length: gone.magnitude(),
                center: at + gone + middle,
                contact_a: at + gone + on_a,
                contact_b: at + gone + on_b,
                radius,
            }
        })
        .collect();
    let (Some(first), Some(end)) = (samples.first(), samples.last()) else {
        return Err(OperationError::InternalError(
            "a round without stations".to_string(),
        ));
    };
    Ok(Some(SpineRail {
        spine: Box::new(Line::new(first.center, end.center)),
        rail_a: Box::new(Line::new(first.contact_a, end.contact_a)),
        rail_b: Box::new(Line::new(first.contact_b, end.contact_b)),
        samples,
        frames: Vec::new(),
        solver_kind: SolverKind::AnalyticParallelWalls,
    }))
}

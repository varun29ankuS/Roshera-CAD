//! The shape of a blend's section: what lies, square to the edge, between the
//! lines it leaves the two faces along.
//!
//! A fillet's section is as a rule the arc of the ball that rolls along the edge.
//! Here it may be a conic through the same two contacts, tangent to both faces,
//! of a chosen fullness, or the section of E. Hartmann's G2 blend, which leaves
//! each face as flat as the face is and bends most, or least, at its middle.
//! Both are rational curves over the triangle of the two contacts and the edge,
//! so on a straight edge between flat faces the blend is one ruled surface,
//! exact, and ends in the same curve carried onto the faces it ends on.
//!
//! The G2 section and the search for its shape follow springrep's
//! `src/blend/shaped.rs`, changed: the control points come from products of
//! Bernstein polynomials instead of a linear system, and the area rule has fewer
//! panels. springrep is MIT OR Apache-2.0, Copyright (c) 2026 Springcraft, Inc.
//! See `geometry-engine/NOTICE`.

use super::blend_graph::{BlendGraph, BlendRadius};
use super::fillet::{
    compute_face_angle, get_adjacent_faces, propagate_edge_selection, FilletOptions, FilletType,
    PropagationMode,
};
use super::slanted_end::{end_face, no_room};
use super::spine_solver::{effective_plane, solve_spine_for_edge_with_schedule, SpineOptions};
use super::varying_round::Round;
use super::{OperationError, OperationResult};
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::curve::{Curve, Line, NurbsCurve};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Cone, Cylinder, RuledSurface};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;
use std::f64::consts::PI;

/// The curve a blend is, square to its edge.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Section {
    /// The arc of the rolling ball.
    #[default]
    Circular,
    /// The conic tangent to both faces at the contacts that crosses the line from
    /// the middle of their chord to the edge at `rho` of its length: an ellipse
    /// under one half, a parabola at one half, a hyperbola above.
    Conic { rho: f64 },
    /// The curvature-continuous section: flat against each face where it leaves
    /// it, and bending with `center_radius` at its middle. Without a radius it
    /// takes off as much as the ball's arc between the same contacts.
    CurvatureContinuous { center_radius: Option<f64> },
}

/// A control point of a section, by how far along each leg from the edge it is,
/// and its weight.
type Control = ([f64; 2], f64);

impl Section {
    /// Its name in a recorded step and in a request.
    pub fn name(&self) -> &'static str {
        match self {
            Section::Circular => "circular",
            Section::Conic { .. } => "conic",
            Section::CurvatureContinuous { .. } => "curvature_continuous",
        }
    }

    /// The section a recorded step or a request names, with its numbers. An
    /// `Err` says what is wrong with them.
    pub fn from_parts(
        name: Option<&str>,
        rho: Option<f64>,
        center_radius: Option<f64>,
    ) -> Result<Self, String> {
        let stray = |what: &str, of: &str| Err(format!("{what} belongs to a {of} section"));
        let section = match name.unwrap_or("circular") {
            "conic" => {
                let rho = rho.ok_or("a conic section needs its rho, between 0 and 1")?;
                Section::Conic { rho }
            }
            "curvature_continuous" => Section::CurvatureContinuous { center_radius },
            "circular" => Section::Circular,
            other => {
                return Err(format!(
                    "there is no {other} section: circular, conic or curvature_continuous"
                ))
            }
        };
        if rho.is_some() && !matches!(section, Section::Conic { .. }) {
            return stray("rho", "conic");
        }
        if center_radius.is_some() && !matches!(section, Section::CurvatureContinuous { .. }) {
            return stray("center_radius", "curvature_continuous");
        }
        section.check()?;
        Ok(section)
    }

    /// The fullness of a conic.
    pub fn rho(&self) -> Option<f64> {
        match *self {
            Section::Conic { rho } => Some(rho),
            _ => None,
        }
    }

    /// The radius asked for at the middle of a G2 section.
    pub fn center_radius(&self) -> Option<f64> {
        match *self {
            Section::CurvatureContinuous { center_radius } => center_radius,
            _ => None,
        }
    }

    /// Whether its numbers make a section.
    pub(super) fn check(&self) -> Result<(), String> {
        match *self {
            Section::Conic { rho } if !(rho > 0.0 && rho < 1.0) => {
                Err(format!("rho is {rho}: it lies between 0 and 1"))
            }
            Section::CurvatureContinuous {
                center_radius: Some(r),
            } if !(r.is_finite() && r > 0.0) => {
                Err(format!("the radius at the middle is {r}: it is above 0"))
            }
            _ => Ok(()),
        }
    }

    /// Its control points between legs `reach` long that meet at `alpha`.
    fn control(&self, alpha: f64, reach: f64) -> OperationResult<Vec<Control>> {
        match *self {
            Section::Circular => Ok(conic((0.5 * alpha).sin())),
            Section::Conic { rho } => Ok(conic(rho / (1.0 - rho))),
            Section::CurvatureContinuous { center_radius } => {
                let w = match center_radius {
                    Some(r) => center_weight(alpha, reach, r)?,
                    None => equal_area_weight(alpha),
                };
                Ok(quintic(w))
            }
        }
    }

    /// The curve from the contact at `corner + legs[0]` to `corner + legs[1]`.
    pub(super) fn curve(&self, corner: Point3, legs: [Vector3; 2]) -> OperationResult<NurbsCurve> {
        let [a, b] = legs;
        let reach = 0.5 * (a.magnitude() + b.magnitude());
        let control = self.control(a.angle(&b).map_err(numeric)?, reach)?;
        through(&control, |[s, t]| corner + a * s + b * t)
    }

    /// The curve between `legs`, square to the edge, each point of it put by `at`.
    pub(super) fn carried(
        &self,
        legs: [Vector3; 2],
        at: impl Fn(Vector3) -> Point3,
    ) -> OperationResult<NurbsCurve> {
        let [a, b] = legs;
        let reach = 0.5 * (a.magnitude() + b.magnitude());
        let control = self.control(a.angle(&b).map_err(numeric)?, reach)?;
        through(&control, |[s, t]| at(a * s + b * t))
    }
}

fn numeric(e: impl std::fmt::Display) -> OperationError {
    OperationError::NumericalError(format!("a blend's section: {e}"))
}

fn conic(weight: f64) -> Vec<Control> {
    vec![([1.0, 0.0], 1.0), ([0.0, 0.0], weight), ([0.0, 1.0], 1.0)]
}

fn through(control: &[Control], at: impl Fn([f64; 2]) -> Point3) -> OperationResult<NurbsCurve> {
    let degree = control.len() - 1;
    let mut knots = vec![0.0; degree + 1];
    knots.resize(2 * degree + 2, 1.0);
    let (points, weights) = control.iter().map(|&(legs, w)| (at(legs), w)).unzip();
    NurbsCurve::new(degree, points, weights, knots).map_err(numeric)
}

/// The product of two polynomials given by their Bernstein coefficients.
fn product(a: &[f64], b: &[f64]) -> Vec<f64> {
    let choose = |n: usize, k: usize| (0..k).fold(1.0, |c, i| c * (n - i) as f64 / (i + 1) as f64);
    let (m, n) = (a.len() - 1, b.len() - 1);
    (0..=m + n)
        .map(|k| {
            let terms = (k.saturating_sub(n)..=k.min(m))
                .map(|i| choose(m, i) * a[i] * choose(n, k - i) * b[k - i]);
            terms.sum::<f64>() / choose(m + n, k)
        })
        .collect()
}

/// Hartmann's section of order 2 and thumbweight `w` as a rational quintic. With
/// `s = 1 - t` it is `corner + a·α + b·β`, `α = (1 - w)s⁴(1 - wt)/D` and
/// `β = (1 - w)t⁴(1 - w + wt)/D` over `D = (s³ + t³)(1 - w + wt)(1 - wt)`, whose
/// coefficients, positive for `w < 1`, are the weights.
fn quintic(w: f64) -> Vec<Control> {
    let (rises, falls) = ([1.0 - w, 1.0], [1.0, 1.0 - w]);
    let below = product(&product(&[1.0, 0.0, 0.0, 1.0], &rises), &falls);
    let along_a = product(&[1.0 - w, 0.0, 0.0, 0.0, 0.0], &falls);
    let along_b = product(&[0.0, 0.0, 0.0, 0.0, 1.0 - w], &rises);
    below
        .iter()
        .zip(along_a.iter().zip(&along_b))
        .map(|(&d, (&a, &b))| ([a / d, b / d], d))
        .collect()
}

/// `α` and `β` of [`quintic`] at `t`, and their derivatives, by
/// `α = f(1 - p)`, `β = (1 - f)q`, `f = s³/(s³ + t³)`, `p = t/(1 - w + wt)` and
/// `q = t(1 - w)/(1 - wt)`.
pub(super) fn legs_at(w: f64, t: f64) -> ([f64; 2], [f64; 2]) {
    let s = 1.0 - t;
    let (big, small) = (s.powi(3), t.powi(3));
    let sum = big + small;
    let f = big / sum;
    let df = -3.0 * (s * s * small + big * t * t) / (sum * sum);
    let (d1, d2) = (1.0 - w + w * t, 1.0 - w * t);
    let (p, q) = (t / d1, t * (1.0 - w) / d2);
    let (dp, dq) = ((1.0 - w) / (d1 * d1), (1.0 - w) / (d2 * d2));
    (
        [f * (1.0 - p), (1.0 - f) * q],
        [df * (1.0 - p) - f * dp, -df * q + (1.0 - f) * dq],
    )
}

/// The radius the section bends with at its middle, its legs `reach` long.
fn center_radius(w: f64, alpha: f64, reach: f64) -> f64 {
    let [a1, b1] = legs_at(w, 0.5).1;
    // A five-point difference of the exact first derivatives.
    let h = 1e-3;
    let at = |s: f64| legs_at(w, 0.5 + s * h).1;
    let [far, near, next, last] = [at(-2.0), at(-1.0), at(1.0), at(2.0)];
    let second = |k: usize| (far[k] - 8.0 * near[k] + 8.0 * next[k] - last[k]) / (12.0 * h);
    let (a2, b2) = (second(0), second(1));
    let speed = a1 * a1 + b1 * b1 + 2.0 * a1 * b1 * alpha.cos();
    reach * speed.powf(1.5) / ((a1 * b2 - a2 * b1).abs() * alpha.sin())
}

/// The share of the triangle on its two legs that the section takes off.
fn area_share(w: f64) -> f64 {
    const PANELS: usize = 64;
    const NODES: [(f64, f64); 5] = [
        (0.0, 0.568_888_888_888_888_9),
        (-0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
        (0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
        (-0.906_179_845_938_664, 0.236_926_885_056_189_1),
        (0.906_179_845_938_664, 0.236_926_885_056_189_1),
    ];
    let half = 0.5 / PANELS as f64;
    let mut sum = 0.0;
    for k in 0..PANELS {
        let middle = (2 * k + 1) as f64 * half;
        for (x, weight) in NODES {
            let (v, d) = legs_at(w, middle + half * x);
            sum += weight * half * (v[0] * d[1] - d[0] * v[1]);
        }
    }
    sum
}

/// The `w` under 1 at which `value`, which falls as `w` rises, is `target`.
fn weight_where(value: impl Fn(f64) -> f64, target: f64) -> f64 {
    let (mut lo, mut hi) = (-1.0_f64, 1.0 - 1e-9);
    while value(lo) < target && lo > -1e12 {
        hi = lo;
        lo = 2.0 * lo - 1.0;
    }
    while hi - lo > 1e-15 * (1.0 - lo) {
        let middle = 0.5 * (lo + hi);
        if middle <= lo || middle >= hi {
            break;
        }
        if value(middle) > target {
            lo = middle;
        } else {
            hi = middle;
        }
    }
    0.5 * (lo + hi)
}

/// The thumbweight at which the section takes off what the ball's arc does.
pub(super) fn equal_area_weight(alpha: f64) -> f64 {
    let half = 0.5 * alpha;
    let cot = 1.0 / half.tan();
    let arc = (cot - 0.5 * (PI - alpha)) / (cot * half.cos().powi(2));
    weight_where(area_share, arc)
}

/// The thumbweight at which it bends with radius `center` at its middle.
fn center_weight(alpha: f64, reach: f64, center: f64) -> OperationResult<f64> {
    let w = weight_where(|w| center_radius(w, alpha, reach), center);
    let made = center_radius(w, alpha, reach);
    if (made - center).abs() > 1e-6 * center {
        return Err(OperationError::InvalidInput {
            parameter: "center_radius".to_string(),
            expected: "a radius the section can have at its middle".to_string(),
            received: format!("{center}: with legs {reach:.4} long the nearest is {made:.4}"),
        });
    }
    Ok(w)
}

fn is_flat(model: &BRepModel, face: FaceId, tol: &Tolerance) -> bool {
    let surface = model.faces.get(face).map(|f| f.surface_id);
    surface
        .and_then(|s| model.surfaces.get(s))
        .is_some_and(|s| effective_plane(s, tol).is_some())
}

pub(super) fn is_straight(model: &BRepModel, edge: EdgeId, tol: Tolerance) -> bool {
    let curve = model.edges.get(edge).map(|e| e.curve_id);
    curve
        .and_then(|c| model.curves.get(c))
        .is_some_and(|c| c.is_linear(tol))
}

/// The radius of the ball that touches the faces `sides` at `reach` from `edge`,
/// both faces going straight away from it. `None` where they meet smoothly or one
/// of them bends away.
fn radius_of_reach(
    model: &BRepModel,
    edge: EdgeId,
    sides: [FaceId; 2],
    reach: f64,
    tol: Tolerance,
) -> Option<f64> {
    let whole = model.edges.get(edge)?.is_loop();
    // Round a whole rim a cylinder and a cone go straight away from it as well.
    let round = |f: FaceId| {
        let surface = model.faces.get(f).map(|f| f.surface_id);
        let surface = surface.and_then(|s| model.surfaces.get(s));
        surface.is_some_and(|s| s.as_any().is::<Cylinder>() || s.as_any().is::<Cone>())
    };
    let straight = |f: FaceId| is_flat(model, f, &tol) || whole && round(f);
    if !(sides.into_iter().all(straight) && (whole || is_straight(model, edge, tol))) {
        return None;
    }
    let turn = compute_face_angle(model, edge, sides[0], sides[1]).ok()?;
    let half = (0.5 * turn.abs()).tan();
    (half > tol.parallel_threshold()).then(|| reach / half)
}

/// Turns the `reach` of `options` into each edge's own radius, those of the edges
/// that propagation adds as well. The edges it determines none for are taken from
/// `edges` and given back, where the call rounds what it can; else they refuse it.
pub(super) fn measure_reach(
    model: &BRepModel,
    solid: SolidId,
    edges: &mut Vec<EdgeId>,
    options: &mut FilletOptions,
) -> OperationResult<Vec<EdgeId>> {
    let Some(reach) = options.reach else {
        return Ok(Vec::new());
    };
    let tol = options.common.tolerance;
    if let Some(&unknown) = edges.iter().find(|&&e| model.edges.get(e).is_none()) {
        return Err(OperationError::InvalidGeometry(format!(
            "fillet: there is no edge {unknown}"
        )));
    }
    let mut radii = HashMap::new();
    let mut without = Vec::new();
    let mut found = Vec::new();
    for e in propagate_edge_selection(model, edges.clone(), options.propagation)? {
        let radius = match get_adjacent_faces(model, solid, e) {
            Ok((a, b)) => radius_of_reach(model, e, [a, b], reach, tol),
            // An edge propagation came across that is not on this solid.
            Err(_) if !edges.contains(&e) => continue,
            Err(refusal) => return Err(refusal),
        };
        match radius {
            Some(radius) => {
                radii.insert(e, radius);
                found.push(e);
            }
            None if options.graceful_corner_skip => without.push(e),
            None => {
                return Err(OperationError::InvalidGeometry(format!(
                    "fillet: a reach along the faces sets no radius on edge {e}: that takes a \
                     straight edge between two flat faces, or a whole rim between planes, \
                     cylinders and cones, that meet at an angle. Give a radius for it"
                )))
            }
        }
    }
    if found.is_empty() {
        return Err(OperationError::InvalidGeometry(
            "fillet: a reach along the faces sets a radius on none of the edges".to_string(),
        ));
    }
    options.radius = radii.values().copied().fold(0.0, f64::max);
    options.fillet_type = FilletType::PerEdgeConstant(radii);
    options.propagation = PropagationMode::None;
    *edges = found;
    Ok(without)
}

/// The refusal of a section on an edge whose radius changes.
pub(super) fn changing(section: Section) -> OperationError {
    OperationError::NotImplemented(format!(
        "a {} section keeps one size along its edge: a radius that changes takes a circular one",
        section.name()
    ))
}

/// Whether the section and the reach of `options` can be asked for.
pub(super) fn check(options: &FilletOptions) -> OperationResult<()> {
    let wrong = |parameter: &str, expected: &str, received: String| OperationError::InvalidInput {
        parameter: parameter.to_string(),
        expected: expected.to_string(),
        received,
    };
    if let Err(why) = options.section.check() {
        return Err(wrong("section", "a section that can be made", why));
    }
    if let Some(reach) = options.reach {
        if !(reach.is_finite() && reach > options.common.tolerance.distance()) {
            let above = "a length above the tolerance";
            return Err(wrong("reach", above, reach.to_string()));
        }
    }
    Ok(())
}

/// Refuses two of `edges` that meet, where the section is no ball's: the corners
/// between fillets are the ball's own.
pub(super) fn stand_alone(
    model: &BRepModel,
    edges: &[EdgeId],
    options: &FilletOptions,
) -> OperationResult<()> {
    if options.section == Section::Circular || options.setback.is_some() {
        return Ok(());
    }
    let mut at: HashMap<VertexId, EdgeId> = HashMap::new();
    for &id in edges {
        let Some(edge) = model.edges.get(id).filter(|e| !e.is_loop()) else {
            continue;
        };
        for v in [edge.start_vertex, edge.end_vertex] {
            if let Some(other) = at.insert(v, id).filter(|&other| other != id) {
                return Err(OperationError::NotImplemented(format!(
                    "edges {other} and {id} meet at vertex {v}: the corner between two blends of \
                     a {} section is not made. A circular section makes one",
                    options.section.name()
                )));
            }
        }
    }
    Ok(())
}

/// The blend of `edge`, straight between the flat faces `sides`, whose contacts
/// are those of a ball of `radius`. `size` is the number the caller gave for it.
pub(super) fn round(
    model: &BRepModel,
    edge_id: EdgeId,
    sides: [FaceId; 2],
    section: Section,
    [radius, size]: [f64; 2],
    graph: &BlendGraph,
    tol: Tolerance,
) -> OperationResult<Round> {
    if !(is_straight(model, edge_id, tol) && sides.iter().all(|&f| is_flat(model, f, &tol))) {
        return Err(OperationError::NotImplemented(format!(
            "a {} section is made on a straight edge between flat faces and round a whole rim: \
             edge {edge_id} is neither. A circular one can be made there",
            section.name()
        )));
    }
    let missing = || OperationError::InvalidGeometry(format!("edge {edge_id} has no ends"));
    let edge = model.edges.get(edge_id).ok_or_else(missing)?;
    let vertices = [edge.start_vertex, edge.end_vertex];
    let mut corners = [Point3::ORIGIN; 2];
    for (c, v) in corners.iter_mut().zip(vertices) {
        *c = Point3::from(model.vertices.get(v).ok_or_else(missing)?.position);
    }
    let length = corners[0].distance(&corners[1]);
    let along = (corners[1] - corners[0]).normalize().map_err(numeric)?;

    let options = SpineOptions {
        tolerance: tol,
        ..SpineOptions::default()
    };
    let ball = BlendRadius::Constant(radius);
    let rail =
        solve_spine_for_edge_with_schedule(model, edge_id, sides[0], sides[1], &ball, &options)?;
    let rail = rail.ok_or_else(missing)?;
    let first = rail.samples.first().ok_or_else(missing)?;
    // Square to the edge, from it to the contacts and to the ball's centre.
    let square = |p: Point3| {
        let v = p - corners[0];
        v - along * v.dot(&along)
    };
    let legs = [square(first.contact_a), square(first.contact_b)];
    let centre = square(first.center);
    let reach = 0.5 * (legs[0].magnitude() + legs[1].magnitude());
    let control = section.control(legs[0].angle(&legs[1]).map_err(numeric)?, reach)?;

    let mut curves = Vec::with_capacity(2);
    let mut caps: Vec<Box<dyn Curve>> = Vec::with_capacity(2);
    let mut meets = [[Point3::ORIGIN; 2]; 2];
    for k in [0, 1] {
        let face = end_face(model, vertices[k], sides, graph);
        // Along the edge to the face it ends on, for a point `v` off the edge.
        let slide = |v: Vector3| match face {
            Some((n, _)) => along * (-n.dot(&v) / n.dot(&along)),
            None => Vector3::ZERO,
        };
        let at = |[s, t]: [f64; 2]| {
            let v = legs[0] * s + legs[1] * t;
            corners[k] + v + slide(v)
        };
        meets[k] = [at([1.0, 0.0]), at([0.0, 1.0])];
        curves.push(Box::new(through(&control, at)?) as Box<dyn Curve>);
        let mut around = control.clone();
        if k == 0 {
            around.reverse();
        }
        caps.push(Box::new(through(&around, at)?));
    }
    for side in [0, 1] {
        let left = (meets[1][side] - meets[0][side]).dot(&along);
        if left <= tol.distance() {
            return Err(no_room(edge_id, length, length - left, size));
        }
    }
    let line =
        |side: usize| -> Box<dyn Curve> { Box::new(Line::new(meets[0][side], meets[1][side])) };
    let mut curves = curves.into_iter();
    let (from, to) = curves.next().zip(curves.next()).ok_or_else(missing)?;
    let mut caps = caps.into_iter();
    Ok(Round {
        surface: Box::new(RuledSurface::new(from, to)),
        feet: [line(0), line(1)],
        caps: caps.next().zip(caps.next()).ok_or_else(missing)?,
        ends: corners.map(|c| (c + centre, radius)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The quintic is the section it stands for, all along.
    #[test]
    fn the_quintic_is_hartmanns_section() {
        for w in [-6.0, -0.4, 0.0, 0.55, 0.9] {
            let corner = Point3::ORIGIN;
            let curve = through(&quintic(w), |[s, t]| corner + Vector3::new(s, t, 0.0));
            let curve = curve.expect("a section");
            for i in 0..=20 {
                let t = i as f64 / 20.0;
                let p = curve.point_at(t).expect("a point");
                let [a, b] = legs_at(w, t).0;
                assert!((p.x - a).abs() < 1e-13 && (p.y - b).abs() < 1e-13);
            }
        }
    }

    /// It takes off what the arc does, and bends at its middle as asked.
    #[test]
    fn a_section_is_found_by_its_area_and_by_its_middle() {
        for alpha in [0.7_f64, PI / 2.0, 2.4] {
            let cot = 1.0 / (0.5 * alpha).tan();
            let w = equal_area_weight(alpha);
            let triangle = 0.5 * cot * cot * alpha.sin();
            let arc = cot - 0.5 * (PI - alpha);
            assert!((area_share(w) * triangle - arc).abs() < 1e-12);
            for center in [0.3, 1.0, 4.0] {
                let w = center_weight(alpha, cot, center).expect("a weight");
                assert!((center_radius(w, alpha, cot) - center).abs() < 1e-9 * center);
            }
        }
    }

    #[test]
    fn a_sections_numbers_are_checked() {
        let of = Section::from_parts;
        assert_eq!(of(None, None, None), Ok(Section::Circular));
        assert!(of(Some("conic"), Some(1.0), None).is_err());
        assert!(of(Some("conic"), None, None).is_err());
        assert!(of(Some("circular"), Some(0.5), None).is_err());
        assert!(of(Some("curvature_continuous"), None, Some(-1.0)).is_err());
        assert!(of(Some("oval"), None, None).is_err());
        assert_eq!(
            of(Some("curvature_continuous"), None, None),
            Ok(Section::CurvatureContinuous {
                center_radius: None
            })
        );
    }
}

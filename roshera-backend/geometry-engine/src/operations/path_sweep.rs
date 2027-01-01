//! An outline carried square along a smooth path in space.
//!
//! The outline turns with the path and not about it ([`super::path_frames`]),
//! and by a twist more where one is asked for. A straight or round edge, or a
//! spline, is written as the rational curve it is, `Σ Rᵢ(u)(aᵢ, bᵢ)`, so its
//! wall is one patch, `Σ Rᵢ(u) (C(t) + aᵢN(t) + bᵢB(t))`. Around the path that
//! is exact. Along it, `C`, `N` and `B` are one spline, which is a fit: how far
//! any wall stands off where the outline is carried is measured between the
//! places the spline goes through, told with the result and recorded, and a
//! sweep whose walls are off by more than the model's tolerance is refused.
//!
//! The volume is Pappus's, `∫ (A·|C'| − (m·N + n·B)·T') dt` with `m`, `n` the
//! outline's first moments, and the result is held to it.

// Reason: rows and columns of a 4 × 4 matrix built here.
#![allow(clippy::indexing_slicing)]

use super::extrude::{build_analytic_loop, create_face_from_profile_with_plane, ProfileLoop};
use super::orientation::orient_face_for_outward;
use super::path_frames::{Carried, Fitted, Station};
use super::profile_check::{area_and_moments, check_against_profile, refusal, ProfilePrediction};
use super::scaled_loft::Outline;
use super::{lifecycle, CommonOptions, OperationError, OperationResult};
use crate::math::nurbs::NurbsSurface;
use crate::math::{Matrix4, Point3, Tolerance, Vector3};
use crate::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use crate::primitives::curve::{Arc, Circle, Curve, Line, NurbsCurve, ParameterRange};
use crate::primitives::edge::{Edge, EdgeId, EdgeOrientation};
use crate::primitives::face::{Face, FaceId};
use crate::primitives::r#loop::{Loop, LoopId, LoopType};
use crate::primitives::shell::{Shell, ShellType};
use crate::primitives::solid::{MassPropertiesMethod, Solid, SolidId};
use crate::primitives::surface::{GeneralNurbsSurface, Plane, Surface};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use crate::sketch2d::sketch_topology::ProfileEdge;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::f64::consts::{PI, TAU};

/// How near a wall is asked to be to where the outline is carried, as a part
/// of the model's tolerance.
const AIM: f64 = 0.01;

/// A path: an open spline in space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PathSpline {
    pub degree: usize,
    pub control_points: Vec<[f64; 3]>,
    #[serde(default)]
    pub weights: Option<Vec<f64>>,
    pub knots: Vec<f64>,
}

/// What [`path_sweep`] makes: `outline`, drawn round the start of `path` in
/// the plane square to it, carried to its end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PathSweep {
    pub outline: Outline,
    pub path: PathSpline,
    /// Turned about the path by the end, in radians, from `x_axis` toward
    /// `y_axis`, evenly in the length gone.
    #[serde(default)]
    pub twist: f64,
}

/// A solid [`path_sweep`] made.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Swept {
    pub solid: SolidId,
    /// The most a wall was found off where the outline is carried, in mm.
    pub off: f64,
}

fn refused(needs: String) -> OperationError {
    OperationError::InvalidGeometry(format!("a sweep along a path needs {needs}"))
}

/// `edges` with no arc past half a turn, and no circle, in one piece.
fn halved(edges: &[ProfileEdge]) -> Vec<ProfileEdge> {
    let mut out = Vec::with_capacity(edges.len());
    for e in edges {
        let (center, radius, from, turn) = match e {
            ProfileEdge::Circle { center, radius } => (*center, *radius, 0.0, TAU),
            ProfileEdge::Arc {
                center,
                radius,
                start_angle,
                end_angle,
                ccw,
            } => {
                let turn = super::profile_check::arc_sweep(*start_angle, *end_angle, *ccw);
                (*center, *radius, *start_angle, turn)
            }
            _ => {
                out.push(e.clone());
                continue;
            }
        };
        if turn.abs() <= PI {
            out.push(e.clone());
            continue;
        }
        for k in 0..2 {
            out.push(ProfileEdge::Arc {
                center,
                radius,
                start_angle: from + 0.5 * turn * k as f64,
                end_angle: from + 0.5 * turn * (k + 1) as f64,
                ccw: turn > 0.0,
            });
        }
    }
    out
}

/// An edge of the outline as a rational curve over the path's two axes.
struct Rail {
    degree: usize,
    /// Each control point's place and weight.
    points: Vec<([f64; 2], f64)>,
    knots: Vec<f64>,
}

impl Rail {
    /// `curve` over `range` from the frame `s`. An arc of up to half a turn is
    /// one cubic: its quadratic's degree raised, whose middle point is far away
    /// at half a turn where the cubic's two are not.
    fn of(curve: &dyn Curve, range: ParameterRange, s: &Station) -> OperationResult<Rail> {
        let flat = |p: Point3| [(p - s.at).dot(&s.n), (p - s.at).dot(&s.b)];
        let any = curve.as_any();
        if any.is::<Line>() {
            let ends = [curve.point_at(range.start)?, curve.point_at(range.end)?];
            return Ok(Rail {
                degree: 1,
                points: ends.map(|p| (flat(p), 1.0)).to_vec(),
                knots: vec![0.0, 0.0, 1.0, 1.0],
            });
        }
        let arc = (any.downcast_ref::<Arc>())
            .or_else(|| any.downcast_ref::<Circle>().map(Circle::arc))
            .filter(|a| a.sweep_angle.abs() <= PI * (1.0 + 1e-12));
        if let Some(a) = arc {
            let half = 0.5 * a.sweep_angle;
            let (sin, cos) = (half.sin(), half.cos());
            let y = a.normal.cross(&a.x_axis);
            let out = |angle: f64| a.x_axis * angle.cos() + y * angle.sin();
            let first = out(a.start_angle) * a.radius;
            let last = out(a.start_angle + a.sweep_angle) * a.radius;
            // The quadratic's middle point times its weight, the half turn's
            // cosine: a radius out along the middle, at any turn.
            let middle = out(a.start_angle + half) * a.radius;
            let w = (1.0 + 2.0 * cos) / 3.0;
            if !(w > 0.0) || sin == 0.0 {
                return Err(OperationError::InternalError("an arc of no turn".into()));
            }
            let raised = |end: Vector3| a.center + (end + middle * 2.0) / (1.0 + 2.0 * cos);
            return Ok(Rail {
                degree: 3,
                points: vec![
                    (flat(a.center + first), 1.0),
                    (flat(raised(first)), w),
                    (flat(raised(last)), w),
                    (flat(a.center + last), 1.0),
                ],
                knots: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
            });
        }
        let Some(c) = any.downcast_ref::<NurbsCurve>() else {
            return Err(OperationError::InternalError(format!(
                "an outline's edge is a {}",
                curve.type_name()
            )));
        };
        let points = c.control_points.iter().zip(&c.weights);
        Ok(Rail {
            degree: c.degree,
            points: points.map(|(p, w)| (flat(*p), *w)).collect(),
            knots: c.knots.clone(),
        })
    }

    /// The farthest it reaches from the path: its hull's farthest corner.
    fn reach(&self) -> f64 {
        let out = |([a, b], _): &([f64; 2], f64)| a.hypot(*b);
        self.points.iter().map(out).fold(0.0, f64::max)
    }

    fn wall(&self, fit: &Fitted) -> OperationResult<GeneralNurbsSurface> {
        let row = |([a, b], _): &([f64; 2], f64)| {
            (fit.path.iter().zip(fit.n.iter().zip(&fit.b)))
                .map(|(c, (n, m))| *c + *n * *a + *m * *b)
                .collect::<Vec<Point3>>()
        };
        let along = fit.path.len();
        let nurbs = NurbsSurface::new(
            self.points.iter().map(row).collect(),
            self.points.iter().map(|p| vec![p.1; along]).collect(),
            self.knots.clone(),
            fit.knots.clone(),
            self.degree,
            fit.degree,
        )
        .map_err(|e| OperationError::InternalError(format!("a wall of the sweep: {e}")))?;
        Ok(GeneralNurbsSurface { nurbs })
    }
}

impl PathSpline {
    fn curve(&self) -> OperationResult<NurbsCurve> {
        let points: Vec<Point3> = (self.control_points.iter())
            .map(|[x, y, z]| Point3::new(*x, *y, *z))
            .collect();
        let weights = self.weights.clone();
        let weights = weights.unwrap_or_else(|| vec![1.0; points.len()]);
        let curve = NurbsCurve::new(self.degree, points, weights, self.knots.clone())
            .and_then(|c| c.clamped())
            .map_err(|e| refused(format!("a path that is a spline ({e})")))?;
        let least = Tolerance::default().distance();
        let (a, b) = (
            curve.point_at(curve.range.start)?,
            curve.point_at(curve.range.end)?,
        );
        if a.distance(&b) <= least {
            return Err(refused(
                "a path with two ends: this one ends where it starts".into(),
            ));
        }
        Ok(curve)
    }
}

/// The rigid move of the frame `a` onto the frame `b`.
fn carried(a: &Station, b: &Station) -> Matrix4 {
    let mut m = [[0.0; 4]; 4];
    let axes = |s: &Station| [s.n, s.b, s.t].map(<[f64; 3]>::from);
    let (from, to) = (axes(a), axes(b));
    let (p, q) = (<[f64; 3]>::from(a.at), <[f64; 3]>::from(b.at));
    for (i, row) in m.iter_mut().take(3).enumerate() {
        for (j, x) in row.iter_mut().take(3).enumerate() {
            *x = from.iter().zip(&to).map(|(f, t)| t[i] * f[j]).sum();
        }
        let turned: f64 = row.iter().zip(&p).map(|(r, p)| r * p).sum();
        row[3] = q[i] - turned;
    }
    m[3][3] = 1.0;
    Matrix4::from_rows_array(m)
}

/// `∫ (A·|C'| − (m·N + n·B)·T') dt` over the path: the volume swept.
fn volume(along: &Carried<'_>, [area, m, n]: [f64; 3]) -> OperationResult<f64> {
    Ok(area * along.length() - along.turning([m, n])?)
}

struct Made<'a> {
    model: &'a mut BRepModel,
    fit: Fitted,
    ends: [Station; 2],
    /// Each vertex of the base with its copy at the far end and the edge
    /// between them.
    sides: BTreeMap<VertexId, (VertexId, EdgeId)>,
    /// What moves the base onto the far end.
    to_end: Matrix4,
}

/// Installs the integral over `solid`'s boundary as its mass properties, where
/// there is one; the next reader makes a mesh first where there is none.
fn measure_by_boundary(model: &mut BRepModel, solid: SolidId) {
    const KG_PER_M3_TO_KG_PER_MM3: f64 = 1e-9;
    let Some(density) =
        (model.solids.get(solid)).map(|s| s.attributes.material.density * KG_PER_M3_TO_KG_PER_MM3)
    else {
        return;
    };
    if let Ok(exact) = integrate_solid_exact_boundary(solid, model, density) {
        let props = exact.properties;
        if matches!(props.method, MassPropertiesMethod::Analytical) {
            model.install_checked_mass_properties(solid, props);
        }
    }
}

impl Made<'_> {
    /// The far copy of the base's vertex `v`, and the edge along the path to
    /// it: made once, for both walls that meet there.
    fn side(&mut self, v: VertexId) -> OperationResult<(VertexId, EdgeId)> {
        if let Some(known) = self.sides.get(&v) {
            return Ok(*known);
        }
        let p = (self.model.vertices.get(v))
            .ok_or_else(|| OperationError::InternalError("an outline's corner is gone".into()))?
            .point();
        let s = &self.ends[0];
        let (a, b) = ((p - s.at).dot(&s.n), (p - s.at).dot(&s.b));
        let q = self.ends[1].point([a, b]);
        let far = self.model.vertices.add(q.x, q.y, q.z);
        let along = self.fit.path.iter().zip(self.fit.n.iter().zip(&self.fit.b));
        let points = along.map(|(c, (n, m))| *c + *n * a + *m * b).collect();
        let curve = NurbsCurve::bspline(self.fit.degree, points, self.fit.knots.clone())?;
        let range = curve.parameter_range();
        let curve = self.model.curves.add(Box::new(curve));
        let edge = Edge::new(0, v, far, curve, EdgeOrientation::Forward, range);
        let made = (far, self.model.edges.add(edge));
        self.sides.insert(v, made);
        Ok(made)
    }

    /// The walls over the loop `round` of the base, its material on the left
    /// where `left`, onto `faces`, and the loop's copy at the far end.
    fn walls(
        &mut self,
        round: &[EdgeId],
        left: bool,
        faces: &mut Vec<FaceId>,
    ) -> OperationResult<Vec<EdgeId>> {
        let gone = || OperationError::InternalError("an outline's edge is gone".into());
        let mut far = Vec::with_capacity(round.len());
        for &id in round {
            let edge = self.model.edges.get(id).ok_or_else(gone)?.clone();
            let curve = self.model.curves.get(edge.curve_id).ok_or_else(gone)?;
            let (rail, copy) = (
                Rail::of(curve, edge.param_range, &self.ends[0])?,
                curve.transform(&self.to_end),
            );
            let mid = 0.5 * (edge.param_range.start + edge.param_range.end);
            let (over, runs) = (curve.point_at(mid)?, curve.tangent_at(mid)?);
            let wall = rail.wall(&self.fit)?;
            let (from, up) = self.side(edge.start_vertex)?;
            let (to, down) = self.side(edge.end_vertex)?;
            let copy = self.model.curves.add(copy);
            let copy = Edge::new(0, from, to, copy, edge.orientation, edge.param_range);
            let copy = self.model.edges.add(copy);
            far.push(copy);

            let mut lp = Loop::new(0, LoopType::Outer);
            for (e, forward) in [(id, true), (down, true), (copy, false), (up, false)] {
                lp.add_edge(e, forward);
            }
            // Out of the material: to the right of the way the loop runs.
            let out = runs.cross(&self.ends[0].t) * if left { 1.0 } else { -1.0 };
            let (u, v) = wall.closest_point(&over, Tolerance::default())?;
            let along = wall.normal_at(u, v)?.dot(&out) > 0.0;
            let faces_out = if along {
                crate::primitives::face::FaceOrientation::Forward
            } else {
                crate::primitives::face::FaceOrientation::Backward
            };
            let (wall, lp) = (
                self.model.surfaces.add(Box::new(wall)),
                self.model.loops.add(lp),
            );
            let face = self.model.faces.add(Face::new(0, wall, lp, faces_out));
            crate::tessellation::surface::measure_and_set_face_uv_bounds(self.model, face);
            faces.push(face);
        }
        Ok(far)
    }

    fn ring(&mut self, edges: &[EdgeId], kind: LoopType) -> LoopId {
        let mut lp = Loop::new(0, kind);
        for e in edges {
            lp.add_edge(*e, true);
        }
        self.model.loops.add(lp)
    }
}

/// Makes `sweep`, and says how far off its walls are. Refused, saying what is
/// wrong and what fits, where the outline is not drawn round the start of the
/// path and square to it, where its walls would run through one another, and
/// where they cannot be told to the model's tolerance.
pub fn path_sweep(
    model: &mut BRepModel,
    sweep: &PathSweep,
    common: &CommonOptions,
) -> OperationResult<Swept> {
    let tol = Tolerance::default();
    let least = tol.distance();
    if !sweep.twist.is_finite() {
        return Err(refused("a finite twist".into()));
    }
    let path = sweep.path.curve()?;
    let drawn = sweep.outline.frame()?;
    let along = Carried::new(&path, drawn.x, sweep.twist)?;
    let ends = along.ends()?;
    let start = ends[0];
    if start.at.distance(&drawn.origin) > least
        || drawn.x.cross(&drawn.y).dot(&start.t) < 1.0 - 1e-12
    {
        return Err(refused(format!(
            "its outline drawn at the start of the path and square to it: the path starts at \
             ({:.6}, {:.6}, {:.6}) along ({:.6}, {:.6}, {:.6}), and the outline's axes are to \
             have that point for origin and that way for x × y",
            start.at.x, start.at.y, start.at.z, start.t.x, start.t.y, start.t.z
        )));
    }
    let loops: Vec<Vec<ProfileEdge>> = sweep.outline.loops().map(|l| halved(l)).collect();
    let region = sweep.outline.region();
    let of_region = area_and_moments(&region).map_err(|e| refused(format!("an outline ({e})")))?;
    let holes = sweep.outline.holes.len();
    let predicted = ProfilePrediction {
        regions: 1,
        holes,
        betti: Some([1, holes, 0]),
        betti_note: None,
        volume: Some(volume(&along, of_region)?),
        volume_note: None,
    };

    let operands = Some(std::collections::HashSet::new());
    lifecycle::with_rollback_scoped(model, operands, move |model| {
        let mut rounds: Vec<Vec<EdgeId>> = Vec::with_capacity(loops.len());
        let mut reach: f64 = 0.0;
        for edges in &loops {
            let round = build_analytic_loop(
                model, start.at, start.n, start.b, start.t, start.t, edges, least,
            )?;
            for id in &round {
                let edge = model.edges.get(*id);
                let curve = edge.and_then(|e| Some((model.curves.get(e.curve_id)?, e.param_range)));
                let (curve, range) = curve
                    .ok_or_else(|| OperationError::InternalError("an outline's edge".into()))?;
                reach = reach.max(Rail::of(curve, range, &start)?.reach());
            }
            rounds.push(round);
        }
        along.clears(reach)?;
        let fit = Fitted::new(&along, reach, AIM * least)?;
        let off = fit.off;
        if !(off <= least) {
            return Err(OperationError::NotImplemented(format!(
                "the walls along this path come out {off:.1e} mm off where the outline is \
                 carried, and {least:.0e} is allowed: sweep it in shorter parts"
            )));
        }
        let mut made = Made {
            model,
            fit,
            ends,
            sides: BTreeMap::new(),
            to_end: carried(&ends[0], &ends[1]),
        };
        let mut walls = Vec::new();
        let mut far = Vec::with_capacity(rounds.len());
        for (k, (round, edges)) in rounds.iter().zip(&loops).enumerate() {
            let turns = super::profile_check::signed_area(&ProfileLoop::Edges(edges.clone()))
                .map_err(|e| refused(format!("an outline ({e})")))?;
            far.push(made.walls(round, (turns > 0.0) == (k == 0), &mut walls)?);
        }
        // The two ends: one plane square to the path at each.
        let mut faces = Vec::with_capacity(walls.len() + 2);
        for (rings, s, out) in [(&rounds, &ends[0], -ends[0].t), (&far, &ends[1], ends[1].t)] {
            let (outer, holes) = rings
                .split_first()
                .ok_or_else(|| OperationError::InternalError("an outline of no loop".into()))?;
            let id = create_face_from_profile_with_plane(made.model, outer.clone(), s.at, s.t)?;
            for hole in holes {
                let ring = made.ring(hole, LoopType::Inner);
                if let Some(f) = made.model.faces.get_mut(id) {
                    f.add_inner_loop(ring);
                }
            }
            let plane = Plane::from_point_normal(s.at, s.t)?;
            let looks = orient_face_for_outward(&plane, out)?;
            if let Some(f) = made.model.faces.get_mut(id) {
                f.orientation = looks;
            }
            faces.push(id);
        }
        let model = made.model;
        faces.extend(walls);
        let mut shell = Shell::new(0, ShellType::Closed);
        for f in faces {
            shell.add_face(f);
        }
        let shell = model.shells.add(shell);
        let solid = model.solids.add(Solid::new(0, shell));
        if common.validate_result {
            super::validate_made(model, solid, "sweep along a path")?;
        }
        // What it is held to next is a measure of its own, so no mesh is made
        // to hold the integral to.
        measure_by_boundary(model, solid);
        let check = check_against_profile(model, solid, "sweep along a path", predicted);
        if !check.passed() {
            return Err(refusal(check));
        }
        // The path is proved to clear itself; that the walls do is the
        // certificate's to say, and one that turns fast may not have it.
        if common.validate_result && !model.certify_solid(solid).is_sound() {
            return Err(OperationError::NotImplemented(
                "the walls along this path cannot be certified clear of each other: a smaller \
                 twist, or a sweep in shorter parts, may be"
                    .into(),
            ));
        }
        model.set_solid_provenance(
            solid,
            crate::primitives::provenance::OperationKind::Sweep,
            Vec::new(),
        );
        // It is made of nothing in the model: these are all a replay needs,
        // and how far off its walls were found.
        let mut parameters = serde_json::to_value(sweep)
            .map_err(|e| OperationError::InternalError(format!("the record: {e}")))?;
        if let Some(record) = parameters.as_object_mut() {
            record.insert("walls_off_by_mm".into(), serde_json::json!(off));
        }
        model.record_operation(
            super::recorder::RecordedOperation::new("path_sweep")
                .with_parameters(parameters)
                .with_output_solids([solid as u64]),
        );
        Ok(Swept { solid, off })
    })
}

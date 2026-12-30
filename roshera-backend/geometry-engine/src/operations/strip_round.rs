//! One ball over a whole face: a round between two faces that do not touch,
//! with a flat strip of a face between them that the round takes all of.
//!
//! The strip has four straight sides. Two are named, its rails, each shared with
//! one of the faces the ball runs on; at the other two it ends on a flat face
//! each. The ball either has a radius and must clear the strip, as over a
//! chamfer, or touches the strip as well and so has only one: a full round.
//! Nothing changes but the strip's own surface and the lines round it: the strip
//! becomes the ball's cylinder, the rails move to where the ball touches, and
//! the ends become the arcs the end faces cut. All exact.
//!
//! Everything is worked out and looked over before the model is touched, so a
//! refusal has nothing to put back and no copy is taken.

use super::fillet::{get_adjacent_faces, FilletOptions, FilletReport, FilletType};
use super::fillet_clearance::hole_under;
use super::section_round::Section;
use super::slanted_end::{faces_of, rounded_down};
use super::spine_solver::effective_plane;
use super::{OperationError, OperationResult};
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::curve::{Arc, Curve, Line, NurbsCurve, ParameterRange};
use crate::primitives::edge::{Edge, EdgeId, EdgeOrientation};
use crate::primitives::face::{Face, FaceId};
use crate::primitives::persistent_id::{PersistentId, Role};
use crate::primitives::shell::ShellId;
use crate::primitives::solid::{BlendKind, SolidId};
use crate::primitives::surface::{Cylinder, Plane, Surface};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::f64::consts::TAU;

/// What a fillet does with the face between two of its edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Bridge {
    /// Each edge gets a round of its own.
    #[default]
    None,
    /// One ball of the fillet's radius rolls over the face between the two edges
    /// given and rests on the faces beyond them.
    Ball,
    /// The same, the ball touching the face between as well: that sets its radius.
    Full,
}

impl Bridge {
    /// Its name in a recorded step and in a request.
    pub fn name(&self) -> &'static str {
        match self {
            Bridge::None => "none",
            Bridge::Ball => "ball",
            Bridge::Full => "full",
        }
    }

    /// The one with this name.
    pub fn named(name: &str) -> Option<Self> {
        [Bridge::None, Bridge::Ball, Bridge::Full]
            .into_iter()
            .find(|b| b.name() == name)
    }
}

fn numeric(e: impl std::fmt::Display) -> OperationError {
    OperationError::NumericalError(format!("a round over a face: {e}"))
}

fn missing(what: &str) -> OperationError {
    OperationError::InvalidGeometry(format!("a round over a face: {what} is missing"))
}

fn wrong(parameter: &str, expected: &str, received: String) -> OperationError {
    OperationError::InvalidInput {
        parameter: parameter.to_string(),
        expected: expected.to_string(),
        received,
    }
}

fn edges_of(model: &BRepModel, face: FaceId) -> Vec<EdgeId> {
    let loops = model.faces.get(face).map(Face::all_loops);
    loops
        .into_iter()
        .flatten()
        .filter_map(|l| model.loops.get(l))
        .flat_map(|l| l.edges.iter().copied())
        .collect()
}

/// The two edges a round over the face between `faces` is asked for by: those the
/// face between shares with the first and with the last. `faces` are the two the
/// ball rests on, or those with the one between them in the middle.
pub fn rails_between(
    model: &BRepModel,
    solid: SolidId,
    faces: &[FaceId],
) -> OperationResult<[EdgeId; 2]> {
    let (a, middle, b) = match *faces {
        [a, b] => (a, None, b),
        [a, m, b] => (a, Some(m), b),
        _ => {
            return Err(wrong(
                "faces",
                "two faces, or two with the one between them in the middle",
                format!("{} faces", faces.len()),
            ))
        }
    };
    let all = faces_of(model, solid);
    if let Some(stray) = faces.iter().find(|f| !all.contains(f)) {
        return Err(wrong(
            "faces",
            "faces of this solid",
            format!("face {stray}"),
        ));
    }
    let on = [a, b].map(|f| edges_of(model, f));
    if let Some(e) = on[0].iter().find(|e| on[1].contains(e)) {
        return Err(OperationError::InvalidGeometry(format!(
            "faces {a} and {b} meet in edge {e}: round that edge"
        )));
    }
    let between = |f: FaceId| {
        let own = edges_of(model, f);
        let rails = on.each_ref().map(|side| {
            let shared: Vec<EdgeId> = own.iter().copied().filter(|e| side.contains(e)).collect();
            (shared.len() == 1).then(|| shared[0])
        });
        rails[0].zip(rails[1]).map(|(x, y)| (f, [x, y]))
    };
    // A face that ends the strip touches both sides too, but no opposite rails.
    let found: Vec<(FaceId, [EdgeId; 2])> = all
        .into_iter()
        .filter(|&f| f != a && f != b && middle.map_or(true, |m| m == f))
        .filter_map(between)
        .filter(|&(f, rails)| opposite(model, f, rails).is_some())
        .collect();
    match found[..] {
        [(_, rails)] => Ok(rails),
        [] => Err(OperationError::NotImplemented(format!(
            "between faces {a} and {b} there is no one face with four sides, two of them \
             theirs: a ball is rolled over a single face"
        ))),
        _ => Err(wrong(
            "faces",
            "the face to go over, given between the two",
            format!(
                "{} that lie between: {:?}",
                found.len(),
                found.iter().map(|f| f.0).collect::<Vec<_>>()
            ),
        )),
    }
}

/// The other two sides of a four-sided face where `rails` are opposite ones.
fn opposite(model: &BRepModel, face: FaceId, rails: [EdgeId; 2]) -> Option<[EdgeId; 2]> {
    let f = model.faces.get(face).filter(|f| f.inner_loops.is_empty())?;
    let sides = &model.loops.get(f.outer_loop)?.edges;
    let [a, b, c, d]: [EdgeId; 4] = sides.as_slice().try_into().ok()?;
    if rails == [a, c] || rails == [c, a] {
        Some([b, d])
    } else if rails == [b, d] || rails == [d, b] {
        Some([a, c])
    } else {
        None
    }
}

/// A flat face through its origin, its normal out of the solid.
fn flat(model: &BRepModel, face: FaceId, tol: &Tolerance) -> Option<Plane> {
    let f = model.faces.get(face)?;
    let mut plane = effective_plane(model.surfaces.get(f.surface_id)?, tol)?;
    plane.normal = plane.normal * f.orientation.sign();
    Some(plane)
}

/// The strip and what is round it.
struct Strip {
    face: FaceId,
    rails: [EdgeId; 2],
    ends: [EdgeId; 2],
    /// The faces beyond the rails, and beyond the ends.
    beside: [FaceId; 2],
    caps: [FaceId; 2],
    /// By end and by rail: the strip's corner, and the edge that runs on from it
    /// between the face beyond the rail and that beyond the end.
    corners: [[VertexId; 2]; 2],
    border: [[EdgeId; 2]; 2],
    at: [[Point3; 2]; 2],
    planes: [Plane; 2],
    own: Plane,
    cap_planes: [Plane; 2],
    /// Along the rails, from the first end to the second.
    run: Vector3,
    /// 1 where the strip's edges stick out of the solid, -1 where they go in.
    raised: f64,
}

/// Where a ball rests: its centre at the first end's first corner, its radius,
/// and by end and by rail where it leaves the faces.
struct Rest {
    centre: Point3,
    radius: f64,
    touch: [[Point3; 2]; 2],
}

impl Strip {
    fn read(
        model: &BRepModel,
        solid: SolidId,
        rails: [EdgeId; 2],
        tol: Tolerance,
    ) -> OperationResult<Self> {
        let unlike = |why: &str| {
            OperationError::NotImplemented(format!(
                "one round over the face between edges {} and {}: {why}",
                rails[0], rails[1]
            ))
        };
        let [first, second] = [
            get_adjacent_faces(model, solid, rails[0])?,
            get_adjacent_faces(model, solid, rails[1])?,
        ]
        .map(|(f, g)| [f, g]);
        let face = first
            .into_iter()
            .find(|f| second.contains(f))
            .ok_or_else(|| unlike("the two have no face in common"))?;
        let ends = opposite(model, face, rails)
            .ok_or_else(|| unlike("they are not opposite sides of a face with four"))?;
        let beyond = |e: EdgeId| {
            get_adjacent_faces(model, solid, e).map(|(f, g)| if f == face { g } else { f })
        };
        let beside = [beyond(rails[0])?, beyond(rails[1])?];
        let caps = [beyond(ends[0])?, beyond(ends[1])?];

        let vertices = |e: EdgeId| model.edges.get(e).map(|e| [e.start_vertex, e.end_vertex]);
        let shared = |e: EdgeId, g: EdgeId| {
            let (e, g) = (vertices(e)?, vertices(g)?);
            e.into_iter().find(|v| g.contains(v))
        };
        let around = faces_of(model, solid);
        let mut corners = [[0; 2]; 2];
        let mut border = [[0; 2]; 2];
        let mut at = [[Point3::ORIGIN; 2]; 2];
        for k in [0, 1] {
            for i in [0, 1] {
                let v = shared(ends[k], rails[i]).ok_or_else(|| missing("a corner"))?;
                let mut here: Vec<EdgeId> = around
                    .iter()
                    .flat_map(|&f| edges_of(model, f))
                    .filter(|&e| vertices(e).is_some_and(|ends| ends.contains(&v)))
                    .collect();
                here.sort_unstable();
                here.dedup();
                let straight = |&e: &EdgeId| super::section_round::is_straight(model, e, tol);
                if here.len() != 3 || !here.iter().all(straight) {
                    return Err(unlike("not every corner of it has three straight edges"));
                }
                let on = here.into_iter().find(|e| *e != ends[k] && *e != rails[i]);
                border[k][i] = on.ok_or_else(|| missing("an edge"))?;
                corners[k][i] = v;
                let p = model.vertices.get(v).ok_or_else(|| missing("a corner"))?;
                at[k][i] = Point3::from(p.position);
            }
        }
        let plane = |f: FaceId| {
            flat(model, f, &tol).ok_or_else(|| unlike(&format!("face {f} is not flat")))
        };
        let own = plane(face)?;
        let planes = [plane(beside[0])?, plane(beside[1])?];
        let cap_planes = [plane(caps[0])?, plane(caps[1])?];
        let run = (at[1][0] - at[0][0]).normalize().map_err(numeric)?;
        let square = tol.angle().sin();
        if [&own, &planes[0], &planes[1]]
            .iter()
            .any(|p| p.normal.dot(&run).abs() > square)
        {
            return Err(unlike(
                "the two are not parallel, so no one ball rests on both",
            ));
        }
        if cap_planes
            .iter()
            .any(|p| p.normal.dot(&run).abs() <= square)
        {
            return Err(unlike("a face it ends on runs along it"));
        }
        // A rail sticks out where the strip lies behind the face beyond it.
        let out = [0, 1].map(|i| planes[i].normal.dot(&(at[0][1 - i] - at[0][i])) < 0.0);
        if out[0] != out[1] {
            return Err(unlike("one of the two sticks out and the other goes in"));
        }
        Ok(Strip {
            face,
            rails,
            ends,
            beside,
            caps,
            corners,
            border,
            at,
            planes,
            own,
            cap_planes,
            run,
            raised: if out[0] { 1.0 } else { -1.0 },
        })
    }

    /// Where the planes with `normals`, square to the run, are met by a line along
    /// it: `v` with `normals[i] . v = heights[i]`.
    fn meet(&self, normals: [Vector3; 2], heights: [f64; 2]) -> Option<Vector3> {
        let [a, b] = normals;
        let across = a.cross(&b).dot(&self.run);
        if across.abs() <= 1e-12 * a.magnitude() * b.magnitude() {
            return None;
        }
        let v = b.cross(&self.run) * heights[0] - a.cross(&self.run) * heights[1];
        Some(v / across)
    }

    /// The ball of `radius` on the two faces beyond.
    fn ball(&self, radius: f64) -> Option<Rest> {
        let from = self.at[0][0];
        let by = -self.raised * radius;
        let heights = [0, 1].map(|i| (self.at[0][i] - from).dot(&self.planes[i].normal) + by);
        let v = self.meet([self.planes[0].normal, self.planes[1].normal], heights)?;
        Some(self.rest(from + v, radius))
    }

    /// The ball that touches the strip as well.
    fn full(&self) -> Option<Rest> {
        let from = self.at[0][0];
        // On each side as far below that face as below the strip.
        let normals = [0, 1].map(|i| self.planes[i].normal - self.own.normal);
        let own = |p: Point3| (p - from).dot(&self.own.normal);
        let heights = [0, 1].map(|i| {
            let p = self.at[0][i];
            (p - from).dot(&self.planes[i].normal) - own(p)
        });
        let v = self.meet(normals, heights)?;
        let radius = -self.raised * v.dot(&self.own.normal);
        (radius > 0.0).then(|| self.rest(from + v, radius))
    }

    fn rest(&self, centre: Point3, radius: f64) -> Rest {
        let mut touch = [[Point3::ORIGIN; 2]; 2];
        for (k, ends) in touch.iter_mut().enumerate() {
            for (p, plane) in ends.iter_mut().zip(&self.planes) {
                *p = self.onto(k, centre + plane.normal * (self.raised * radius));
            }
        }
        Rest {
            centre,
            radius,
            touch,
        }
    }

    /// A point carried along the run onto the face beyond end `k`.
    fn onto(&self, k: usize, p: Point3) -> Point3 {
        let n = self.cap_planes[k].normal;
        p + self.run * (n.dot(&(self.at[k][0] - p)) / n.dot(&self.run))
    }

    /// Square to the run in the face beyond rail `i`, away from the strip.
    fn away(&self, i: usize) -> Vector3 {
        let v = self.run.cross(&self.planes[i].normal);
        if v.dot(&self.own.normal) * self.raised < 0.0 {
            v
        } else {
            -v
        }
    }

    /// The radius up to which a ball stays on the borders beside the strip, what
    /// one of `rest` takes of them going up evenly with it; and a border `rest`
    /// itself runs off, with its length.
    fn room(
        &self,
        model: &BRepModel,
        rest: &Rest,
        tol: Tolerance,
    ) -> OperationResult<(f64, Option<(EdgeId, f64, f64)>)> {
        let wider = self.ball(2.0 * rest.radius);
        let mut largest = f64::INFINITY;
        let mut short = None;
        for k in [0, 1] {
            for i in [0, 1] {
                let id = self.border[k][i];
                let edge = model.edges.get(id).ok_or_else(|| missing("an edge"))?;
                let length = edge
                    .compute_arc_length(&model.curves, tol)
                    .map_err(numeric)?;
                let need = rest.touch[k][i].distance(&self.at[k][i]);
                if let Some(wider) = &wider {
                    let more = wider.touch[k][i].distance(&self.at[k][i]) - need;
                    largest = largest.min(rest.radius * (1.0 + (length - need) / more));
                }
                if need > length - tol.distance() && short.is_none() {
                    short = Some((id, need, length));
                }
            }
        }
        Ok((largest, short))
    }

    /// Refuses a ball that does not lie on both faces clear of the strip and of
    /// everything else on the faces round it.
    fn fits(
        &self,
        model: &BRepModel,
        rest: &Rest,
        full: bool,
        tol: Tolerance,
    ) -> OperationResult<()> {
        let (radius, near) = (rest.radius, tol.distance());
        let off = -self.raised * (rest.centre - self.at[0][0]).dot(&self.own.normal);
        if off < radius - near {
            let least = self.full().map(|r| r.radius);
            let hint = least.map_or(String::new(), |r| {
                format!(": the smallest that clears it is {}", rounded_up(r))
            });
            return Err(OperationError::InvalidGeometry(format!(
                "a ball of {radius} between faces {} and {} would cut into face {} between \
                 them{hint}",
                self.beside[0], self.beside[1], self.face
            )));
        }
        let (largest, short) = self.room(model, rest, tol)?;
        if let Some((edge, need, length)) = short {
            let hint = if full {
                String::new()
            } else {
                format!(
                    ": the largest that fits is just under {}",
                    rounded_down(largest)
                )
            };
            return Err(OperationError::InvalidGeometry(format!(
                "a ball of {radius:.4} over face {} takes {need:.4} of edge {edge}, which is \
                 {length:.4} long{hint}",
                self.face
            )));
        }
        for i in [0, 1] {
            let away = self.away(i);
            let clear = [0, 1].map(|k| (rest.touch[k][i] - self.at[k][i]).dot(&away));
            let left = (rest.touch[1][i] - rest.touch[0][i]).dot(&self.run);
            if clear.iter().any(|d| *d <= near) || left <= near {
                return Err(OperationError::InvalidGeometry(format!(
                    "a ball of {radius:.4} over face {} does not come to rest on face {} beside \
                     it",
                    self.face, self.beside[i]
                )));
            }
            let [p, q] = [self.at[0][i], self.at[1][i]];
            let outline = [p, q, rest.touch[1][i], rest.touch[0][i]];
            let own = [self.rails[i], self.border[0][i], self.border[1][i]];
            in_the_way(model, self.beside[i], &own, &outline, tol)?;
        }
        if self.raised > 0.0 {
            for k in [0, 1] {
                let [p, q] = self.at[k];
                let outline = [p, q, rest.touch[k][1], rest.touch[k][0]];
                let own = [self.ends[k], self.border[k][0], self.border[k][1]];
                in_the_way(model, self.caps[k], &own, &outline, tol)?;
            }
        }
        Ok(())
    }

    /// Refuses a void of `solid` that the ball does not leave whole.
    fn keeps_voids(&self, model: &BRepModel, solid: SolidId, rest: &Rest) -> OperationResult<()> {
        use crate::tessellation::{
            edge_cache::EdgeSampleCache, tessellate_shell, TessellationParams, TriangleMesh,
        };
        let inner = model.solids.get(solid).map(|s| s.inner_shells.clone());
        let inner = inner.unwrap_or_default();
        if inner.is_empty() || self.raised < 0.0 {
            return Ok(());
        }
        let ends = [0, 1].map(|k| rest.touch[k].map(|p| (p - rest.centre).dot(&self.run)));
        let low = ends[0][0].min(ends[0][1]);
        let high = ends[1][0].max(ends[1][1]);
        // Up from the chord between the two lines the ball touches in.
        let chord = rest.touch[0][1] - rest.touch[0][0];
        let up = self.run.cross(&chord).normalize().map_err(numeric)?;
        let up = up * up.dot(&self.own.normal).signum();
        let params = TessellationParams::coarse();
        let slack = params.chord_tolerance;
        for id in inner {
            let Some(shell) = model.shells.get(id) else {
                continue;
            };
            if shell.faces.contains(&self.face) {
                continue;
            }
            let mut mesh = TriangleMesh::new();
            tessellate_shell(
                shell,
                model,
                &params,
                &EdgeSampleCache::new(&params),
                &mut mesh,
            );
            let lost = mesh.vertices.iter().any(|v| {
                let p = v.position - rest.centre;
                let along = p.dot(&self.run);
                (low - slack..=high + slack).contains(&along)
                    && (v.position - rest.touch[0][0]).dot(&up) > -slack
                    && (p - self.run * along).magnitude() > rest.radius - slack
            });
            if lost {
                return Err(OperationError::InvalidGeometry(format!(
                    "a ball of {:.4} over face {} would cut into a void inside the solid",
                    rest.radius, self.face
                )));
            }
        }
        Ok(())
    }

    /// The curve the ball's cylinder is cut in at end `k`, from where it leaves the
    /// face beyond rail `from` to the other.
    fn arc(&self, rest: &Rest, k: usize, from: usize) -> OperationResult<Box<dyn Curve>> {
        let spoke = |i: usize| self.planes[i].normal * (self.raised * rest.radius);
        let (x, last) = (spoke(from), spoke(1 - from));
        let over = self.own.normal * self.raised;
        let axis = x.cross(&over).normalize().map_err(numeric)?;
        let y = axis.cross(&x);
        let turn = last.dot(&y).atan2(last.dot(&x)).rem_euclid(TAU);
        let n = self.cap_planes[k].normal;
        let slope = n.dot(&self.run);
        if n.cross(&self.run).magnitude() <= 1e-12 {
            let centre = self.onto(k, rest.centre);
            return Arc::with_x_axis(centre, axis, x, rest.radius, 0.0, turn)
                .map(|a| Box::new(a) as Box<dyn Curve>)
                .map_err(numeric);
        }
        // An ellipse, in pieces of less than half a turn.
        let at = |angle: f64, out: f64| {
            let v = (x * angle.cos() + y * angle.sin()) * out;
            self.onto(k, rest.centre) + v - self.run * (n.dot(&v) / slope)
        };
        let pieces = if turn < 2.5 { 1 } else { 2 };
        let half = 0.5 * turn / pieces as f64;
        let (mut points, mut weights) = (vec![at(0.0, 1.0)], vec![1.0]);
        let mut knots = vec![0.0; 3];
        for i in 0..pieces {
            let start = 2.0 * half * i as f64;
            points.push(at(start + half, 1.0 / half.cos()));
            points.push(at(start + 2.0 * half, 1.0));
            weights.extend([half.cos(), 1.0]);
            knots.extend([(i + 1) as f64 / pieces as f64; 2]);
        }
        knots.push(1.0);
        NurbsCurve::new(2, points, weights, knots)
            .map(|c| Box::new(c) as Box<dyn Curve>)
            .map_err(numeric)
    }

    /// The ball's cylinder over all of its round, starting its turn opposite the
    /// strip.
    fn cylinder(&self, rest: &Rest) -> OperationResult<Cylinder> {
        // Where a leaning face cuts it, a whole turn goes this far either way.
        let reach = |k: usize, way: f64| {
            let n = self.cap_planes[k].normal;
            let middle = (self.onto(k, rest.centre) - rest.centre).dot(&self.run);
            middle + way * rest.radius * n.cross(&self.run).magnitude() / n.dot(&self.run).abs()
        };
        let low = reach(0, -1.0).min(reach(1, -1.0));
        let high = reach(0, 1.0).max(reach(1, 1.0));
        let foot = rest.centre + self.run * low;
        let mut made =
            Cylinder::new_finite(foot, self.run, rest.radius, high - low).map_err(numeric)?;
        made.ref_dir = self.own.normal * -self.raised;
        Ok(made)
    }

    /// The ends of an edge of the strip, by end and rail.
    fn way(&self, model: &BRepModel, edge: EdgeId) -> OperationResult<[(usize, usize); 2]> {
        let e = model.edges.get(edge).ok_or_else(|| missing("an edge"))?;
        let place = |v: VertexId| {
            let all = [(0, 0), (0, 1), (1, 0), (1, 1)];
            all.into_iter().find(|&(k, i)| self.corners[k][i] == v)
        };
        place(e.start_vertex)
            .zip(place(e.end_vertex))
            .map(|(a, b)| [a, b])
            .ok_or_else(|| missing("a corner"))
    }

    /// Puts the round where the strip is and gives the new face.
    fn make(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        rest: &Rest,
        tol: Tolerance,
    ) -> OperationResult<FaceId> {
        // All that can fail comes first.
        let surface: Box<dyn Surface> = Box::new(self.cylinder(rest)?);
        let middle = surface.parameter_bounds().1;
        let middle = 0.5 * (middle.0 + middle.1);
        let orientation = super::orientation::orient_face_for_outward_at(
            surface.as_ref(),
            self.own.normal,
            0.5 * TAU,
            middle,
        )?;
        let mut curves: Vec<(EdgeId, Box<dyn Curve>)> = Vec::with_capacity(4);
        for rail in self.rails {
            let [(k, i), (l, j)] = self.way(model, rail)?;
            curves.push((
                rail,
                Box::new(Line::new(rest.touch[k][i], rest.touch[l][j])),
            ));
        }
        for end in self.ends {
            let [(k, i), _] = self.way(model, end)?;
            curves.push((end, self.arc(rest, k, i)?));
        }
        let mut borders = Vec::with_capacity(4);
        for k in [0, 1] {
            for i in [0, 1] {
                let id = self.border[k][i];
                let edge = model.edges.get(id).ok_or_else(|| missing("an edge"))?;
                let far = if edge.start_vertex == self.corners[k][i] {
                    edge.end_vertex
                } else {
                    edge.start_vertex
                };
                let p = model.vertices.get(far).ok_or_else(|| missing("a corner"))?;
                let (from, to) = (rest.touch[k][i], Point3::from(p.position));
                let line = if far == edge.end_vertex {
                    Line::new(from, to)
                } else {
                    Line::new(to, from)
                };
                borders.push((id, line));
            }
        }
        for (_, curve) in &curves {
            lies_on(curve.as_ref(), surface.as_ref(), tol)?;
        }
        let shell = shell_of(model, solid, self.face).ok_or_else(|| missing("its shell"))?;
        let old = model.faces.get(self.face).ok_or_else(|| missing("it"))?;
        let boundary = old.outer_loop;

        for k in [0, 1] {
            for i in [0, 1] {
                let p = rest.touch[k][i];
                model
                    .vertices
                    .set_position(self.corners[k][i], p.x, p.y, p.z);
            }
        }
        for (id, line) in borders {
            let curve = model.curves.add(Box::new(line));
            if let Some(edge) = model.edges.get_mut(id) {
                edge.curve_id = curve;
                edge.param_range = ParameterRange::new(0.0, 1.0);
                edge.orientation = EdgeOrientation::Forward;
            }
        }
        // An edge given is gone, as any rounded one is: what lies there now is new.
        for (gone, curve) in curves {
            let range = curve.parameter_range();
            let curve = model.curves.add(curve);
            let Some(old) = model.edges.get(gone) else {
                continue;
            };
            let made = Edge::new_with_tolerance(
                0,
                old.start_vertex,
                old.end_vertex,
                curve,
                EdgeOrientation::Forward,
                ParameterRange::new(range.start, range.end),
                tol.distance(),
            );
            let made = model.edges.add(made);
            for face in self.around().into_iter().chain([self.face]) {
                for l in model
                    .faces
                    .get(face)
                    .map(Face::all_loops)
                    .unwrap_or_default()
                {
                    if let Some(l) = model.loops.get_mut(l) {
                        for e in l.edges.iter_mut().filter(|e| **e == gone) {
                            *e = made;
                        }
                        l.invalidate_cache();
                    }
                }
            }
            model.edges.remove(gone);
        }
        let surface = model.surfaces.add(surface);
        let made = model
            .faces
            .add(Face::new(0, surface, boundary, orientation));
        if let Some(shell) = model.shells.get_mut(shell) {
            for f in shell.faces.iter_mut().filter(|f| **f == self.face) {
                *f = made;
            }
        }
        model.faces.remove(self.face);
        super::delete::purge_face_sidecars(model, self.face);
        for f in self.around().into_iter().chain([made]) {
            crate::tessellation::surface::measure_and_set_face_uv_bounds(model, f);
        }
        Ok(made)
    }

    fn around(&self) -> [FaceId; 4] {
        [self.beside[0], self.beside[1], self.caps[0], self.caps[1]]
    }
}

/// To five figures, never less than it is.
fn rounded_up(size: f64) -> f64 {
    let down = rounded_down(size);
    if down >= size || !(size > 0.0) {
        return down;
    }
    down + 10f64.powi(size.log10().floor() as i32 - 4)
}

fn shell_of(model: &BRepModel, solid: SolidId, face: FaceId) -> Option<ShellId> {
    let shells = model.solids.get(solid)?.all_shells();
    shells
        .into_iter()
        .find(|&s| model.shells.get(s).is_some_and(|s| s.faces.contains(&face)))
}

/// Whether a curve keeps to a surface, to the model's tolerance.
fn lies_on(curve: &dyn Curve, surface: &dyn Surface, tol: Tolerance) -> OperationResult<()> {
    const LOOKS: usize = 16;
    let range = curve.parameter_range();
    for i in 0..=LOOKS {
        let p = curve.point_at(range.denormalize(i as f64 / LOOKS as f64))?;
        let (u, v) = surface.closest_point(&p, tol)?;
        let off = surface.point_at(u, v)?.distance(&p);
        if off > tol.distance() {
            return Err(numeric(format!("a border is {off:.1e} off its surface")));
        }
    }
    Ok(())
}

/// Refuses what else bounds `face` where it comes into `outline`, a convex
/// four-sided piece of it. `own` are the sides the piece lies on.
fn in_the_way(
    model: &BRepModel,
    face: FaceId,
    own: &[EdgeId],
    outline: &[Point3; 4],
    tol: Tolerance,
) -> OperationResult<()> {
    const LOOKS: usize = 32;
    let refuse = || {
        Err(OperationError::InvalidGeometry(format!(
            "a round over a face would run over another boundary of face {face} beside it"
        )))
    };
    if hole_under(model, face, own, outline) {
        return refuse();
    }
    // The rest of the boundary the piece itself is on.
    let sides: Vec<Vector3> = (0..4).map(|i| outline[(i + 1) % 4] - outline[i]).collect();
    let area = (0..4)
        .map(|i| (outline[i] - outline[0]).cross(&(outline[(i + 1) % 4] - outline[0])))
        .fold(Vector3::ZERO, |a, b| a + b);
    let normal = area.normalize().map_err(numeric)?;
    let inside = |p: Point3| {
        sides.iter().zip(outline).all(|(side, from)| {
            let depth = normal.cross(side).dot(&(p - *from));
            depth > tol.distance() * side.magnitude()
        })
    };
    for id in edges_of(model, face) {
        let Some(edge) = model.edges.get(id).filter(|_| !own.contains(&id)) else {
            continue;
        };
        for i in 0..=LOOKS {
            if inside(edge.evaluate(i as f64 / LOOKS as f64, &model.curves)?) {
                return refuse();
            }
        }
    }
    Ok(())
}

/// Rounds the face between the two `edges` as `options.bridge` says, and records
/// the step.
pub(super) fn bridge(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
) -> OperationResult<FilletReport> {
    let tol = options.common.tolerance;
    let &[first, second] = edges else {
        return Err(wrong(
            "edges",
            "the two edges either side of the face to go over",
            format!("{} edges", edges.len()),
        ));
    };
    if options.section != Section::Circular || options.reach.is_some() || options.setback.is_some()
    {
        return Err(OperationError::NotImplemented(
            "a round over a face is the ball's own: it takes a radius, and no other section"
                .to_string(),
        ));
    }
    let strip = Strip::read(model, solid, [first, second], tol)?;
    let rest = if options.bridge == Bridge::Full {
        strip.full().ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "no ball touches face {} and both faces beside it from inside",
                strip.face
            ))
        })?
    } else {
        let radius = match &options.fillet_type {
            FilletType::Constant(r) => Some(*r),
            FilletType::PerEdgeConstant(radii) => {
                let of = |e: EdgeId| radii.get(&e).copied();
                of(first).filter(|r| of(second) == Some(*r))
            }
            _ => None,
        };
        let radius = radius.ok_or_else(|| {
            let ask = "one radius: it is one ball";
            wrong("radius", ask, format!("{:?}", options.fillet_type))
        })?;
        if !(radius.is_finite() && radius > tol.distance()) {
            return Err(OperationError::InvalidRadius(radius));
        }
        strip.ball(radius).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "faces {} and {} are parallel: the only ball between them is that of a full \
                 round",
                strip.beside[0], strip.beside[1]
            ))
        })?
    };
    strip.fits(model, &rest, options.bridge == Bridge::Full, tol)?;
    strip.keeps_voids(model, solid, &rest)?;

    let pids: Vec<serde_json::Value> = edges
        .iter()
        .map(|&e| super::fillet::edge_pid_value(model, e))
        .collect();
    let source = model.blend_edge_source_pid(strip.beside[0], strip.beside[1]);
    let made = strip.make(model, solid, &rest, tol)?;
    let role = Role::FilletRoll {
        source_edge_pid: source,
    };
    let pid = PersistentId::derive(&[source], "fillet_edges", &role);
    model.set_face_pid(made, pid);
    if let Some(s) = model.solids.get_mut(solid) {
        for &e in edges {
            s.record_blended_edge(e, BlendKind::Fillet);
        }
        s.record_blend_face(made, BlendKind::Fillet);
        s.invalidate_mass_props_cache();
    }
    model.set_solid_provenance(
        solid,
        crate::primitives::provenance::OperationKind::Fillet,
        Vec::new(),
    );
    model.record_operation(
        crate::operations::recorder::RecordedOperation::new("fillet_edges")
            .with_parameters(serde_json::json!({
                "solid_id": solid,
                "fillet_type": format!("{:?}", FilletType::Constant(rest.radius)),
                "radius": rest.radius,
                "bridge": options.bridge.name(),
                "propagation": "None",
                "edge_pids": pids,
                "skipped_edges": [],
            }))
            .with_input_solids([solid as u64])
            .with_input_edges(edges.iter().map(|&e| e as u64))
            .with_output_solids([solid as u64])
            .with_output_faces([made as u64]),
    );
    Ok(FilletReport {
        faces: vec![made],
        built_edges: edges.to_vec(),
        skipped_edges: Vec::new(),
        deviation: None,
    })
}

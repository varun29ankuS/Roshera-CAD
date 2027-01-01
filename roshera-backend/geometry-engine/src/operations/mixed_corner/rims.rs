//! The rims of a flat face at a vertex with a sharp upright, on walls that stand
//! square to it, flat or round: what [`super::bent`] and [`super::cut_end`] share.
//!
//! Positions are relative to the vertex.

use super::close::{broken, numeric, Work};
use super::joint::{leaving, Around};
use super::roll::JOIN;
use crate::math::{MathError, Point3, Vector3};
use crate::operations::boolean_general::error::GeneralSsiError;
use crate::operations::boolean_general::spline::Spline;
use crate::operations::edge_blend_topology::BlendEdgeSurgery;
use crate::operations::edge_classification::{classify_dihedral, DihedralClass};
use crate::operations::fillet::get_face_oriented_normal;
use crate::operations::orientation::orient_face_for_outward_at;
use crate::operations::OperationResult;
use crate::primitives::curve::Curve;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::straight_round;
use crate::primitives::surface::{Cylinder, Plane, Surface, Torus};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;
use std::f64::consts::FRAC_PI_2;

/// The sine of the angle a wall or an upright may be off square, for rounding.
pub(super) const SQUARE: f64 = 1e-7;

/// The vertex: a flat face between two edges, and the sharp upright across from it.
#[derive(Clone, Copy)]
pub(super) struct Corner {
    pub(super) vertex: VertexId,
    pub(super) at: Point3,
    pub(super) level: FaceId,
    pub(super) sharp: EdgeId,
    /// Square to the level face, to the side the ball of the first edge is on.
    pub(super) down: Vector3,
    /// Whether the first edge is convex, the material under the level face.
    pub(super) convex: bool,
    /// Whether the other one bends the same way: the upright goes down then, and up
    /// where it does not.
    pub(super) alike: bool,
}

/// One of the two edges of the level face.
#[derive(Clone, Copy)]
pub(super) struct Rim {
    pub(super) edge: EdgeId,
    pub(super) wall: FaceId,
    /// Along it, away from the vertex, and into the level face.
    pub(super) dir: Vector3,
    pub(super) level: Vector3,
    /// Its curvature toward the level face; nothing for a straight one.
    pub(super) bend: f64,
}

impl Corner {
    /// The corner at `vertex` where the two `edges` lie on one flat face, with them
    /// as its rims; `None` where the solid is another there.
    pub(super) fn of(
        model: &BRepModel,
        around: &Around,
        vertex: VertexId,
        edges: [EdgeId; 2],
    ) -> Option<(Self, [Rim; 2])> {
        let there = around.ending_at(model, vertex);
        let mut others = there.iter().copied().filter(|e| !edges.contains(e));
        let (3, Some(sharp), None) = (there.len(), others.next(), others.next()) else {
            return None;
        };
        let [one, two] = [around.beside(edges[0])?, around.beside(edges[1])?];
        let level = one.into_iter().find(|f| two.contains(f))?;
        let across = |f: [FaceId; 2]| if f[0] == level { f[1] } else { f[0] };
        let walls = [across(one), across(two)];
        if walls[0] == walls[1] || !around.beside(sharp)?.iter().all(|f| walls.contains(f)) {
            return None;
        }
        let surface = model.surfaces.get(model.faces.get(level)?.surface_id)?;
        if !surface.as_any().is::<Plane>() {
            return None;
        }
        let at: Point3 = model.vertices.get(vertex)?.position.into();
        let normal = get_face_oriented_normal(model, level, &at).ok()?;
        let bends = |e: EdgeId| match classify_dihedral(model, e).ok()?? {
            DihedralClass::Convex => Some(true),
            DihedralClass::Concave => Some(false),
            _ => None,
        };
        let (convex, other) = (bends(edges[0])?, bends(edges[1])?);
        let alike = convex == other;
        let down = if convex { -normal } else { normal };
        let upright = model.curves.get(model.edges.get(sharp)?.curve_id)?;
        let along = leaving(model, sharp, vertex)?;
        if !upright.is_linear(model.tolerance)
            || along.cross(&down).magnitude() > SQUARE
            || (along.dot(&down) > 0.0) != alike
        {
            return None;
        }
        let corner = Self {
            vertex,
            at,
            level,
            sharp,
            down,
            convex,
            alike,
        };
        let rims = [
            corner.rim(model, edges[0], walls[0], convex)?,
            corner.rim(model, edges[1], walls[1], other)?,
        ];
        Some((corner, rims))
    }

    fn rim(&self, model: &BRepModel, edge: EdgeId, wall: FaceId, convex: bool) -> Option<Rim> {
        let dir = leaving(model, edge, self.vertex)?;
        let out = get_face_oriented_normal(model, wall, &self.at).ok()?;
        let into = if convex { -out } else { out };
        let surface = model.surfaces.get(model.faces.get(wall)?.surface_id)?;
        let (level, bend) = if surface.as_any().is::<Plane>() {
            if out.dot(&self.down).abs() > SQUARE {
                return None;
            }
            (into, 0.0)
        } else {
            let (on, axis, radius) = straight_round(surface)?;
            if axis.cross(&self.down).magnitude() > SQUARE {
                return None;
            }
            let to_axis = on - self.at;
            let to_axis = to_axis - self.down * to_axis.dot(&self.down);
            let way = to_axis.dot(&into).signum();
            (to_axis.normalize().ok()? * way, way / radius)
        };
        Some(Rim {
            edge,
            wall,
            dir,
            level,
            bend,
        })
    }
}

impl Rim {
    /// How far in from it `p` is.
    pub(super) fn depth(&self, p: Vector3) -> f64 {
        let (x, y) = (p.dot(&self.dir), p.dot(&self.level));
        if self.bend == 0.0 {
            return y;
        }
        // One less the distance from its middle over its radius, without the loss.
        let (k, square) = (self.bend, x * x + y * y);
        let near = (1.0 - 2.0 * k * y + k * k * square).max(0.0).sqrt();
        (2.0 * y - k * square) / (1.0 + near)
    }

    /// How far round the rim's middle `p` is from the vertex, or how far along a
    /// straight one.
    fn past(&self, p: Vector3) -> f64 {
        let along = p.dot(&self.dir);
        if self.bend == 0.0 {
            return along;
        }
        (along * self.bend.abs()).atan2(1.0 - self.bend * p.dot(&self.level))
    }

    /// How much of the rim lies between the vertex and where `p` is.
    pub(super) fn along(&self, p: Vector3) -> f64 {
        if self.bend == 0.0 {
            self.past(p)
        } else {
            self.past(p) / self.bend.abs()
        }
    }

    /// The point `past` along it, and `y` in.
    fn at(&self, past: f64, y: f64) -> Vector3 {
        if self.bend == 0.0 {
            return self.level * y + self.dir * past;
        }
        let big = 1.0 / self.bend;
        let turned = self.level * -past.cos() + self.dir * (past.sin() * self.bend.signum());
        self.level * big + turned * (big - y)
    }

    /// The point of this rim, run on both ways, that is `y` in from `other`: from
    /// the vertex on without a jump, and along the rim where it sets out beside
    /// `other`. `None` where it never comes that far.
    pub(super) fn meets(&self, other: &Self, y: f64) -> Option<Vector3> {
        // `q.n - k |q|^2 / 2 = y - k y^2 / 2`, `n` and `k` the other's.
        let k = other.bend;
        let far = y - 0.5 * k * y * y;
        let slope = other.level.dot(&self.dir);
        let slope = if slope.abs() <= SQUARE { 0.0 } else { slope };
        // The root of `square t^2 + even t = far` that goes to nothing with `far`.
        let root = |square: f64, even: f64| {
            let under = even * even + 4.0 * square * far;
            let sum = even.abs() + under.max(0.0).sqrt();
            if under < 0.0 {
                None
            } else if far == 0.0 {
                Some(0.0)
            } else {
                (sum > 0.0).then(|| 2.0 * far / sum * if even < 0.0 { -1.0 } else { 1.0 })
            }
        };
        if self.bend == 0.0 {
            return Some(self.dir * root(-0.5 * k, slope)?);
        }
        // `t` is the tangent of half the turn round this one's middle.
        let big = 1.0 / self.bend;
        let across = 2.0 * big * (other.level.dot(&self.level) - k * big);
        let t = root(across - far, 2.0 * slope * big.abs())?;
        let whole = 1.0 + t * t;
        Some(self.dir * (2.0 * t * big.abs() / whole) + self.level * (2.0 * t * t * big / whole))
    }

    /// Points of the line `y` in, from beside `p` back to beside the vertex.
    pub(super) fn border(&self, y: f64, p: Vector3) -> Vec<Vector3> {
        const CHORDS: usize = 16;
        let past = self.past(p);
        (0..=CHORDS)
            .map(|k| self.at(past * (1.0 - k as f64 / CHORDS as f64), y))
            .collect()
    }

    /// Ends `edge`, a line or an arc beside this rim, at `p` in place of `old`.
    pub(super) fn restart(
        &self,
        w: &mut Work<'_>,
        edge: EdgeId,
        old: VertexId,
        new: VertexId,
        p: Vector3,
    ) -> OperationResult<()> {
        if self.bend == 0.0 {
            return w.restart(edge, old, new, p);
        }
        w.restart_arc(edge, old, new, p, self.level * (1.0 / self.bend))
    }

    /// Puts the round of radius `r` along it on its whole torus or cylinder: it may
    /// run on past the vertex, further than the surface it was made with.
    pub(super) fn put_on_whole(
        &self,
        model: &mut BRepModel,
        corner: &Corner,
        strip: &Strip,
        r: f64,
    ) -> OperationResult<()> {
        let middle = (self.level + corner.down) * r;
        let surface: Box<dyn Surface> = if self.bend == 0.0 {
            let mut c = Cylinder::new(middle + corner.at, self.dir, r).map_err(numeric)?;
            // Its seam opposite the strip.
            c.ref_dir = (self.level + corner.down).normalize().map_err(numeric)?;
            Box::new(c)
        } else {
            let big = 1.0 / self.bend;
            let centre = self.level * big + corner.down * r + corner.at;
            let mut t = Torus::new(centre, -corner.down, (big - r).abs(), r).map_err(numeric)?;
            let long = model.edges.get(strip.level);
            let long = long.and_then(|e| e.compute_arc_length(&model.curves, model.tolerance).ok());
            let long = long.ok_or_else(|| broken("a round has lost a border"))?;
            let half = 0.5 * long / (big - r).abs();
            let sign = self.bend.signum();
            t.ref_dir = self.level * (half.cos() * sign) - self.dir * half.sin();
            Box::new(t)
        };
        let out = -(self.level + corner.down).normalize().map_err(numeric)?;
        let (u, v) = surface
            .closest_point(&(middle + out * r + corner.at), model.tolerance)
            .map_err(numeric)?;
        let outward = if corner.convex { out } else { -out };
        let orientation = orient_face_for_outward_at(surface.as_ref(), outward, u, v)?;
        let id = model.surfaces.add(surface);
        let f = model.faces.get_mut(strip.face);
        let f = f.ok_or_else(|| broken("a blend face is missing"))?;
        f.surface_id = id;
        f.orientation = orientation;
        Ok(())
    }
}

/// One rim's ordinary round, seen from the corner.
pub(super) struct Strip {
    pub(super) face: FaceId,
    /// Its borders on the level face and on the wall, and the arc it ends in.
    pub(super) level: EdgeId,
    pub(super) wall: EdgeId,
    pub(super) cap: EdgeId,
    /// Vertices the level and the wall border ended on.
    pub(super) old: [VertexId; 2],
}

impl Strip {
    pub(super) fn of(
        corner: &Corner,
        rim: &Rim,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<Self> {
        let missing = || broken(format!("edge {} has no blend to join", rim.edge));
        let s = surgeries.iter().find(|s| s.original_edge == rim.edge);
        let s = s.ok_or_else(missing)?;
        let (cap, v1, v2) = if s.original_v0 == corner.vertex {
            (s.cap_v0_edge, s.v_t1_start, s.v_t2_start)
        } else {
            (s.cap_v1_edge, s.v_t1_end, s.v_t2_end)
        };
        let (level, wall, old) = if s.face1 == corner.level {
            (s.trim1_edge, s.trim2_edge, [v1, v2])
        } else {
            (s.trim2_edge, s.trim1_edge, [v2, v1])
        };
        Ok(Self {
            face: *blend_of.get(&rim.edge).ok_or_else(missing)?,
            level,
            wall,
            cap,
            old,
        })
    }
}

/// Pieces a curve is first followed in, and how often they are halved.
const PIECES: usize = 8;
const HALVINGS: usize = 7;

/// The curve on a round of radius `r` from the upright to the level face, over the
/// points `over` gives for each distance in from the rim. They are asked for from
/// nothing on, time and again.
pub(super) fn section_through(
    corner: &Corner,
    r: f64,
    over: &dyn Fn(&[f64]) -> OperationResult<Vec<Vector3>>,
) -> OperationResult<Box<dyn Curve>> {
    follow(r, &|at| {
        // One less the cosine, without the loss: a wall that sets out along the rim
        // goes by its root.
        let less = |angle: f64| 2.0 * (0.5 * angle).sin().powi(2);
        let y: Vec<f64> = at.iter().map(|t| r * less(t * FRAC_PI_2)).collect();
        let on = over(&y)?.into_iter().zip(at);
        Ok(on
            .map(|(p, t)| p + corner.down * (r * less((1.0 - t) * FRAC_PI_2)) + corner.at)
            .collect())
    })
}

/// The curve through the points `on` gives for parameters from nothing to one, held
/// to them within a small part of `size`.
pub(super) fn follow(
    size: f64,
    on: &dyn Fn(&[f64]) -> OperationResult<Vec<Point3>>,
) -> OperationResult<Box<dyn Curve>> {
    let fitted = |e: GeneralSsiError| numeric(MathError::InvalidParameter(e.to_string()));
    let mut off = f64::INFINITY;
    for k in 0..HALVINGS {
        let n = PIECES << k;
        // Every other one is not told to the curve, and has to lie on it.
        let at: Vec<f64> = (0..=2 * n).map(|i| i as f64 / (2 * n) as f64).collect();
        let on = on(&at)?;
        let told: Vec<f64> = at.iter().copied().step_by(2).collect();
        let points: Vec<Point3> = on.iter().copied().step_by(2).collect();
        let tried = Spline::interpolate_at(&points, &told).map_err(fitted)?;
        let held = at.iter().zip(&on).skip(1).step_by(2);
        off = held.fold(0.0, |off, (&t, p)| off.max(tried.eval(t).distance(p)));
        if off <= JOIN * 1e-3 * size {
            return Ok(Box::new(tried.to_nurbs().map_err(fitted)?));
        }
    }
    Err(broken(format!(
        "the curve a round ends in stays {off:.1e} off"
    )))
}

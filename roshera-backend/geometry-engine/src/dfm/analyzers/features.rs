//! `concave_features` — the process-agnostic census of a solid's INSIDE
//! geometry that machining, casting and sheet rules all read: sharp concave
//! edges, cavity cylinders (bores, corner radii, slot ends, bend insides),
//! and every edge whose convexity could not be derived.
//!
//! ## Built on the attributed adjacency graph, never a second classifier
//!
//! Convexity comes from [`crate::readable::adjacency`] (exact on analytic
//! rims, the kernel's dihedral classifier elsewhere). The one difference
//! from [`super::blend_radius`]'s sharp-corner arm is honesty about the
//! UNKNOWN: `blend_radius` skips an edge the classifier errors on, so an
//! unclassifiable concave edge could vanish from a corner rule. Here every
//! [`EdgeConvexity::Undetermined`] arc is reported as
//! [`ConcaveFeatures::undetermined`] and the consuming rule refuses on it.
//!
//! ## Cavity cylinders: hole or corner is decided by how far round they go
//!
//! A cavity cylinder (material surrounding the axis — a bore wall, a
//! pocket's vertical corner radius, a slot end, a bend's inside) is one wall:
//! the faces of one cylinder that meet along its axis, joined by the same
//! routine the drawing's hole callouts use
//! ([`crate::drawing::hole_features`]'s `cavity_walls`). Two bores on one
//! axis with a gap between them stay two.
//!
//! How far round the axis the wall goes is read from its own trimmed
//! boundary, whatever curve the rims are ([`super::face_region`]). A wall
//! that closes on itself is a HOLE; one that does not is a corner radius,
//! slot end or bend. When the boundary cannot be read the wall is neither:
//! [`CavityCylinder::unread`] says why, and every rule that asks about holes
//! OR corners refuses it by name. This is the gate that keeps a 1 mm
//! pocket-corner fillet from reading as a Ø2 hole.

use crate::dfm::analyzers::face_region::{angular_extent, AngularExtent, FaceRegion};
use crate::dfm::report::DfmError;
use crate::drawing::hole_features::{cavity_walls, WallKind};
use crate::primitives::curve::{Arc, Circle, Line};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::readable::adjacency::{
    attributed_adjacency_graph, AttributedAdjacencyGraph, EdgeConvexity, FaceGeometry,
};

/// A full turn, with a round-off allowance.
const FULL_TURN: f64 = std::f64::consts::TAU - 1e-9;
/// Parallel-direction threshold on `|a·b|` (the hole recogniser's).
pub(crate) const PARALLEL_COS: f64 = 1.0 - 1e-9;
/// Perpendicular-direction threshold on `|a·b|`.
pub(crate) const PERPENDICULAR_COS: f64 = 1e-9;

/// The curve a concave edge runs along.
#[derive(Debug, Clone, PartialEq)]
pub enum EdgeShape {
    /// A straight edge, unit `direction`.
    Line { direction: [f64; 3] },
    /// A circle or arc: `center`, unit plane `normal`, `radius`.
    Rim {
        center: [f64; 3],
        normal: [f64; 3],
        radius: f64,
    },
    /// Any other curve (intersection NURBS, ellipse, …).
    Other,
}

/// A sharp (unblended) concave edge: the material wedge exceeds 180°.
#[derive(Debug, Clone, PartialEq)]
pub struct ConcaveEdge {
    pub edge: EdgeId,
    /// The two faces meeting at it, ascending.
    pub faces: [FaceId; 2],
    pub shape: EdgeShape,
}

/// An edge whose convexity could not be derived (degenerate or failed
/// classification) — never assumed convex.
#[derive(Debug, Clone, PartialEq)]
pub struct UndeterminedEdge {
    pub edge: EdgeId,
    pub faces: [FaceId; 2],
}

/// One cavity cylinder wall: faces of one cylinder that meet along its axis.
#[derive(Debug, Clone, PartialEq)]
pub struct CavityCylinder {
    /// Faces on the surface, ascending.
    pub faces: Vec<FaceId>,
    pub origin: [f64; 3],
    /// Unit axis as stored on the surface.
    pub axis: [f64; 3],
    pub radius: f64,
    /// `[min, max]` station along `axis` from `origin`, union over faces.
    pub station: [f64; 2],
    /// How far round the axis the wall goes, radians: `2π` when it closes
    /// on itself. `None` when its boundary could not be read.
    pub sweep: Option<f64>,
    /// Why [`Self::sweep`] is `None`.
    pub unread: Option<String>,
    /// True when some face of the wall meets a face of ANOTHER surface
    /// tangentially (a blend transition).
    pub tangent: bool,
}

impl CavityCylinder {
    /// The wall closes on itself: a hole, not a corner.
    pub fn is_full_turn(&self) -> bool {
        self.sweep.is_some_and(|s| s >= FULL_TURN)
    }
    /// The wall does not close: a corner, slot end or bend.
    pub fn is_partial(&self) -> bool {
        self.sweep.is_some_and(|s| s < FULL_TURN)
    }
    /// Why nobody can say whether this is a hole or a corner, in one line;
    /// `None` when it is known.
    pub fn unknown_extent(&self) -> Option<String> {
        self.sweep.is_none().then(|| {
            format!(
                "round face {:?} of radius {:.4}: whether it is a hole or a corner is not known \
                 ({})",
                self.faces,
                self.radius,
                self.unread.as_deref().unwrap_or("its extent was not read")
            )
        })
    }
    /// Axial length of the wall.
    pub fn length(&self) -> f64 {
        self.station[1] - self.station[0]
    }
}

/// The census.
#[derive(Debug, Clone)]
pub struct ConcaveFeatures {
    /// The adjacency graph the census was read from (consumers look up
    /// face geometry in it rather than rebuilding it).
    pub graph: AttributedAdjacencyGraph,
    pub sharp_edges: Vec<ConcaveEdge>,
    pub undetermined: Vec<UndeterminedEdge>,
    pub cavity_cylinders: Vec<CavityCylinder>,
    /// Faces the adjacency graph reports as `Other` that were read exactly
    /// as straight-spine constant-radius fillets ([`fillet_cylinder`]).
    pub resolved_fillets: std::collections::BTreeSet<FaceId>,
}

impl ConcaveFeatures {
    /// Analytic geometry of a face of the solid.
    pub fn geometry(&self, face: FaceId) -> Option<&FaceGeometry> {
        self.graph.node(face).map(|n| &n.geometry)
    }
}

fn unit(v: [f64; 3]) -> Option<[f64; 3]> {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (n > 0.0 && n.is_finite()).then(|| [v[0] / n, v[1] / n, v[2] / n])
}

pub(crate) fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn edge_shape(model: &BRepModel, edge_id: EdgeId) -> EdgeShape {
    let Some(edge) = model.edges.get(edge_id) else {
        return EdgeShape::Other;
    };
    let Some(curve) = model.curves.get(edge.curve_id) else {
        return EdgeShape::Other;
    };
    let any = curve.as_any();
    if let Some(line) = any.downcast_ref::<Line>() {
        let d = line.end - line.start;
        return unit([d.x, d.y, d.z])
            .map_or(EdgeShape::Other, |direction| EdgeShape::Line { direction });
    }
    if let Some(arc) = any.downcast_ref::<Arc>() {
        return EdgeShape::Rim {
            center: [arc.center.x, arc.center.y, arc.center.z],
            normal: [arc.normal.x, arc.normal.y, arc.normal.z],
            radius: arc.radius,
        };
    }
    if let Some(c) = any.downcast_ref::<Circle>() {
        let (o, n) = (c.center(), c.normal());
        return EdgeShape::Rim {
            center: [o.x, o.y, o.z],
            normal: [n.x, n.y, n.z],
            radius: c.radius(),
        };
    }
    EdgeShape::Other
}

/// Is the edge a circle or arc about the axis `(o, k)`?
pub(crate) fn is_rim_about(model: &BRepModel, edge_id: EdgeId, o: [f64; 3], k: [f64; 3]) -> bool {
    let EdgeShape::Rim { center, normal, .. } = edge_shape(model, edge_id) else {
        return false;
    };
    if dot3(normal, k).abs() < PARALLEL_COS {
        return false;
    }
    let d = [center[0] - o[0], center[1] - o[1], center[2] - o[2]];
    let s = dot3(d, k);
    let off = [d[0] - k[0] * s, d[1] - k[1] * s, d[2] - k[2] * s];
    let tol = 1e-6 * o.iter().fold(1.0f64, |m, v| m.max(v.abs()));
    dot3(off, off).sqrt() <= tol
}

/// Build the census for `solid_id`.
pub fn concave_features(model: &BRepModel, solid_id: SolidId) -> Result<ConcaveFeatures, DfmError> {
    if model.solids.get(solid_id).is_none() {
        return Err(DfmError::DanglingSolidRef { solid: solid_id });
    }
    let graph = attributed_adjacency_graph(model, solid_id);

    let mut sharp_edges = Vec::new();
    let mut undetermined = Vec::new();
    for arc in &graph.arcs {
        if arc.faces[0] == arc.faces[1] {
            continue; // a seam: one face meeting itself
        }
        match arc.convexity {
            EdgeConvexity::Concave if !arc.same_surface => sharp_edges.push(ConcaveEdge {
                edge: arc.edge,
                faces: arc.faces,
                shape: edge_shape(model, arc.edge),
            }),
            EdgeConvexity::Undetermined => undetermined.push(UndeterminedEdge {
                edge: arc.edge,
                faces: arc.faces,
            }),
            _ => {}
        }
    }

    let mut cavity_cylinders = Vec::new();
    for wall in cavity_walls(&graph) {
        let WallKind::Cylinder { radius } = wall.kind else {
            continue;
        };
        let mut faces = wall.faces;
        faces.sort_unstable();
        let regions: Vec<_> = faces
            .iter()
            .filter_map(|&f| model.faces.get(f))
            .map(|f| {
                FaceRegion::of(
                    f,
                    &model.loops,
                    &model.edges,
                    &model.curves,
                    &model.surfaces,
                )
            })
            .collect();
        let (sweep, unread) = match angular_extent(&regions) {
            AngularExtent::Full => (Some(std::f64::consts::TAU), None),
            AngularExtent::Partial(s) => (Some(s), None),
            AngularExtent::Unknown(why) => (None, Some(why)),
        };
        let tangent = faces.iter().any(|&f| {
            graph.neighbours(f).into_iter().any(|(a, other)| {
                a.convexity == EdgeConvexity::Tangent && !a.same_surface && !faces.contains(&other)
            })
        });
        cavity_cylinders.push(CavityCylinder {
            faces,
            origin: wall.o,
            axis: wall.k,
            radius,
            station: wall.range,
            sweep,
            unread,
            tangent,
        });
    }

    // Constant-radius fillets on a STRAIGHT spine are exact cylinders the
    // adjacency graph reports as `Other` (their surface is a
    // `CylindricalFillet`, not a `Cylinder`). Read them exactly.
    let mut resolved_fillets = std::collections::BTreeSet::new();
    for n in &graph.nodes {
        if !matches!(n.geometry, FaceGeometry::Other { .. }) {
            continue;
        }
        let Some(fc) = fillet_cylinder(model, n.face) else {
            continue;
        };
        resolved_fillets.insert(n.face);
        if fc.cavity {
            cavity_cylinders.push(CavityCylinder {
                faces: vec![n.face],
                origin: fc.origin,
                axis: fc.axis,
                radius: fc.radius,
                station: fc.station,
                sweep: Some(fc.sweep),
                unread: None,
                tangent: true,
            });
        }
    }
    cavity_cylinders.sort_by_key(|c| c.faces.first().copied().unwrap_or(FaceId::MAX));

    Ok(ConcaveFeatures {
        graph,
        sharp_edges,
        undetermined,
        cavity_cylinders,
        resolved_fillets,
    })
}

/// A `CylindricalFillet` face read as the exact cylinder it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FilletCylinder {
    pub origin: [f64; 3],
    pub axis: [f64; 3],
    pub radius: f64,
    /// Material surrounds the spine (a concave / inside fillet).
    pub cavity: bool,
    /// Station range along `axis` from `origin`, read off the trim edges.
    pub station: [f64; 2],
    /// Angular span of the fillet, radians (always < π by construction).
    pub sweep: f64,
}

/// Read a face whose surface is a constant-radius `CylindricalFillet` on a
/// STRAIGHT spine (a `Line`, constant axis field), or a fillet face kept on a
/// plain cylinder, as an exact cylinder:
/// axis = the spine, radius = the fillet radius. The material side is read
/// from the face's own OUTWARD normal at the surface's mid-parameter
/// against the radial direction there (never assumed from the
/// orientation flag: the fillet surface's native normal convention is its
/// own). `None` for any other surface, a curved spine, or a failed
/// evaluation.
pub fn fillet_cylinder(model: &BRepModel, face_id: FaceId) -> Option<FilletCylinder> {
    use crate::primitives::fillet_surfaces::{straight_round, CylindricalFillet};
    use crate::primitives::solid::BlendKind;
    let face = model.faces.get(face_id)?;
    let surface = model.surfaces.get(face.surface_id)?;
    let own = surface.as_any().downcast_ref::<CylindricalFillet>();
    // A fillet that runs on past a corner is kept on a plain cylinder; any other
    // plain cylinder is a wall.
    let made = |(_, s): (_, &crate::primitives::solid::Solid)| {
        s.blend_kind_at_face(face_id) == Some(BlendKind::Fillet)
    };
    if own.is_none() && !model.solids.iter().any(made) {
        return None;
    }
    let (origin, axis, radius) = straight_round(surface)?;
    let axis = unit([axis.x, axis.y, axis.z])?;
    if own.is_some_and(|f| {
        f.axis_field
            .iter()
            .any(|a| dot3(unit([a.x, a.y, a.z]).unwrap_or([0.0; 3]), axis).abs() < PARALLEL_COS)
    }) {
        return None;
    }
    let origin = [origin.x, origin.y, origin.z];
    let (u, v) = match own {
        Some(_) => (0.5, 0.5),
        None => {
            let e = *model.loops.get(face.outer_loop)?.edges.first()?;
            let on = model.edges.get(e)?.evaluate(0.5, &model.curves).ok()?;
            surface.closest_point(&on, model.tolerance).ok()?
        }
    };
    let p = surface.point_at(u, v).ok()?;
    let n = surface.normal_at(u, v).ok()?;
    let rel = [p.x - origin[0], p.y - origin[1], p.z - origin[2]];
    let s = dot3(rel, axis);
    let radial = [
        rel[0] - axis[0] * s,
        rel[1] - axis[1] * s,
        rel[2] - axis[2] * s,
    ];
    let outward = dot3([n.x, n.y, n.z], radial) * face.orientation.sign();
    if outward.abs() <= 1e-12 {
        return None;
    }
    let (mut least, mut most) = (0.0f64, 0.0f64);
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    let mut loops = vec![face.outer_loop];
    loops.extend_from_slice(&face.inner_loops);
    for lid in loops {
        for &e in &model.loops.get(lid)?.edges {
            let edge = model.edges.get(e)?;
            for k in 0..=8 {
                let q = edge.evaluate(k as f64 / 8.0, &model.curves).ok()?;
                let v = dot3([q.x - origin[0], q.y - origin[1], q.z - origin[2]], axis);
                // Its turn, from the middle of the first edge on: less than
                // half round, so never ambiguous.
                let out = |q: crate::math::Point3| {
                    let q = [q.x - origin[0], q.y - origin[1], q.z - origin[2]];
                    let s = dot3(q, axis);
                    [q[0] - axis[0] * s, q[1] - axis[1] * s, q[2] - axis[2] * s]
                };
                let (a, b) = (radial, out(q));
                let c = [
                    a[1] * b[2] - a[2] * b[1],
                    a[2] * b[0] - a[0] * b[2],
                    a[0] * b[1] - a[1] * b[0],
                ];
                let angle = dot3(c, axis).atan2(dot3(a, b));
                (least, most) = (least.min(angle), most.max(angle));
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
    }
    let sweep = match own {
        Some(f) => f
            .angle_span
            .iter()
            .map(|(a, b)| (b - a).abs())
            .fold(0.0f64, f64::max),
        None => most - least,
    };
    (hi >= lo && sweep > 0.0).then_some(FilletCylinder {
        origin,
        axis,
        radius,
        cavity: outward < 0.0,
        station: [lo, hi],
        sweep,
    })
}

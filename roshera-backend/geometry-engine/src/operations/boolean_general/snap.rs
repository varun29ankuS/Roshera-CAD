//! Faces a hair apart made one: before the arrangement, every face of the
//! second operand that lies a hair from a face of the first it overlaps is
//! moved onto that face's plane, its vertices onto the planes they are moved
//! to, and its edges and plane rebuilt through them. A hair is:
//! - for a face parallel to the other, its vertices all within
//!   [`tol::BAND`] of the other's plane;
//! - for a face whose plane crosses the other's within its own outline, its
//!   vertices all within [`tol::COINCIDE`] of the other's plane.
//!
//! Why: two parallel faces closer than the band leave a sliver between them
//! thinner than the model's identity tolerance (`τ_weld`, 1e-6 mm). Such a
//! sliver is real geometry, but the model cannot hold it: B-rep validation
//! decides a face's inside a `τ_weld` step from its edges, and the
//! certificate mesh welds within `MESH_WELD_CAP`, so a sliver face reads
//! inside out and its mesh tears. The suite's contract leaves the choice
//! open inside the band (ten tolerances: a sliver there may be kept or
//! dropped) and asks for it to be kept past the band, so the band, and no
//! more, is what is made one. The old boolean does the same at `τ_coincide`
//! (`boolean::coplanar::unify_near_coincident_planes`).
//!
//! Two planes that cross at a tiny angle inside a face leave wedges between
//! them that taper to nothing at the crossing: whatever their widest, part
//! of every wedge lies below the model's resolution, so the model can hold
//! none of them whole. Such a pair is made one out to the model's own
//! unification reach, `τ_coincide`; the suite states nothing for it (a copy
//! turned about its centre). A parallel pair never crosses, and keeps the
//! band.
//!
//! The move is all or nothing, and refused (nothing moved) wherever it would
//! not leave the second operand a solid of planar faces: a vertex sent to
//! planes that do not meet in a point near it, a face left off its own
//! plane, an edge that is not a line.
//
// Reason: faces, vertices and planes are indexed by positions bounded by
// their own lengths, built together here.
#![allow(clippy::indexing_slicing)]

use std::collections::{BTreeMap, BTreeSet};

use super::error::GeneralBooleanError;
use super::planar::solid_faces;
use super::tol;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Line, ParameterRange};
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Plane;
use crate::primitives::topology_builder::BRepModel;

type Result<T> = std::result::Result<T, GeneralBooleanError>;

/// A planar face, read.
struct Flat {
    id: FaceId,
    origin: Point3,
    /// The plane's unit normal (the carrier's, not the face's outward one).
    normal: Vector3,
    u_dir: Vector3,
    bounds: Option<[f64; 4]>,
    vertices: Vec<u32>,
    edges: Vec<u32>,
    bbox: (Point3, Point3),
}

/// A plane a vertex is sent to: `normal · x = offset`, by a face within
/// `reach` of it.
#[derive(Clone, Copy)]
struct Target {
    normal: Vector3,
    offset: f64,
    reach: f64,
}

/// Every face of `solid` read as a plane, or `None` where one is not.
fn flats(model: &BRepModel, solid: SolidId) -> Result<Option<Vec<Flat>>> {
    let mut out = Vec::new();
    for fid in solid_faces(model, solid)? {
        let face = model
            .faces
            .get(fid)
            .ok_or(GeneralBooleanError::Missing("face"))?;
        let Some(plane) = model
            .surfaces
            .get(face.surface_id)
            .and_then(|s| s.as_any().downcast_ref::<Plane>())
        else {
            return Ok(None);
        };
        let mut vertices = BTreeSet::new();
        let mut edges = Vec::new();
        for &lid in std::iter::once(&face.outer_loop).chain(face.inner_loops.iter()) {
            let lp = model
                .loops
                .get(lid)
                .ok_or(GeneralBooleanError::Missing("loop"))?;
            for &e in &lp.edges {
                let edge = model
                    .edges
                    .get(e)
                    .ok_or(GeneralBooleanError::Missing("edge"))?;
                vertices.insert(edge.start_vertex);
                vertices.insert(edge.end_vertex);
                edges.push(e);
            }
        }
        let mut lo = Vector3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut hi = -lo;
        for &v in &vertices {
            let p = position(model, v)?;
            lo = lo.min(&p);
            hi = hi.max(&p);
        }
        out.push(Flat {
            id: fid,
            origin: plane.origin,
            normal: plane.normal.normalize_or_zero(),
            u_dir: plane.u_dir,
            bounds: plane.bounds,
            vertices: vertices.into_iter().collect(),
            edges,
            bbox: (lo, hi),
        });
    }
    Ok(Some(out))
}

fn position(model: &BRepModel, v: u32) -> Result<Point3> {
    Ok(model
        .vertices
        .get(v)
        .ok_or(GeneralBooleanError::Missing("vertex"))?
        .point())
}

fn boxes_meet(a: &(Point3, Point3), b: &(Point3, Point3), pad: f64) -> bool {
    a.0.x <= b.1.x + pad
        && b.0.x <= a.1.x + pad
        && a.0.y <= b.1.y + pad
        && b.0.y <= a.1.y + pad
        && a.0.z <= b.1.z + pad
        && b.0.z <= a.1.z + pad
}

/// The point nearest `p` on every plane of `targets` (at most three, whose
/// normals are independent): `p − Nᵀ (N Nᵀ)⁻¹ (N p − d)`. `None` where the
/// planes do not meet in such a point.
fn nearest_on(p: Point3, targets: &[Target]) -> Option<Point3> {
    let k = targets.len();
    if k == 0 || k > 3 {
        return (k == 0).then_some(p);
    }
    // The k × k Gram matrix and the residuals, solved by Gaussian
    // elimination with partial pivoting.
    let mut g = [[0.0f64; 4]; 3];
    for i in 0..k {
        for j in 0..k {
            g[i][j] = targets[i].normal.dot(&targets[j].normal);
        }
        g[i][3] = targets[i].normal.dot(&p) - targets[i].offset;
    }
    for c in 0..k {
        let pivot = (c..k).max_by(|&x, &y| g[x][c].abs().total_cmp(&g[y][c].abs()))?;
        // Normals closer than a hundredth of a radian to dependent are
        // planes that meet far from the vertex, or not at all.
        if g[pivot][c].abs() < 1e-4 {
            return None;
        }
        g.swap(c, pivot);
        for r in 0..k {
            if r != c {
                let f = g[r][c] / g[c][c];
                for j in c..4 {
                    g[r][j] -= f * g[c][j];
                }
            }
        }
    }
    let mut q = p;
    for i in 0..k {
        q = q - targets[i].normal * (g[i][3] / g[i][i]);
    }
    q.is_finite().then_some(q)
}

/// Moves every face of `b` that lies within the band of a face of `a` onto
/// that face's plane, as the module states. Returns how many vertices moved;
/// none where any guard refuses the move, and the model is then untouched.
pub(crate) fn snap_near_coincident(model: &mut BRepModel, a: SolidId, b: SolidId) -> Result<usize> {
    let (Some(fa), Some(fb)) = (flats(model, a)?, flats(model, b)?) else {
        // A face that is not a plane: the pipeline refuses it with its own
        // error.
        return Ok(0);
    };
    let a_vertices: BTreeSet<u32> = fa.iter().flat_map(|f| f.vertices.iter().copied()).collect();
    let mut targets: BTreeMap<u32, Vec<Target>> = BTreeMap::new();
    let mut snapped: Vec<(usize, Target)> = Vec::new();
    for (bi, f) in fb.iter().enumerate() {
        let pts: Vec<Point3> = f
            .vertices
            .iter()
            .map(|&v| position(model, v))
            .collect::<Result<_>>()?;
        // The faces of `a` this face lies a hair from, the farthest its
        // vertices lie from each, and the reach that admitted it.
        let mut near: Vec<(&Flat, f64, f64)> = Vec::new();
        for g in &fa {
            // A prefilter: padded past the band, so that faces exactly the
            // band apart meet however their coordinates round.
            if !boxes_meet(&f.bbox, &g.bbox, 2.0 * tol::COINCIDE) {
                continue;
            }
            let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
            let mut far = pts.first().copied().unwrap_or(Point3::ZERO);
            for p in &pts {
                let d = g.normal.dot(&(*p - g.origin));
                lo = lo.min(d);
                hi = hi.max(d);
                if d.abs() >= lo.abs().max(hi.abs()) {
                    far = *p;
                }
            }
            let worst = lo.abs().max(hi.abs());
            // The planes cross within the face's outline: its vertices lie
            // on both sides of the other's plane, or on it.
            let crosses = lo <= tol::LINEAR && hi >= -tol::LINEAR;
            let reach = if tol::within(worst, tol::BAND, far) {
                tol::BAND
            } else if crosses && tol::within(worst, tol::COINCIDE, far) {
                tol::COINCIDE
            } else {
                continue;
            };
            // Only a face the band admits needs no prefilter of its own.
            if reach == tol::BAND && !boxes_meet(&f.bbox, &g.bbox, 2.0 * tol::BAND) {
                continue;
            }
            near.push((g, worst, reach));
        }
        let Some(&(g, worst, reach)) = near.iter().min_by(|x, y| x.1.total_cmp(&y.1)) else {
            continue;
        };
        // Two planes of `a` within the band of one face are a lamina of `a`
        // thinner than the band: which to move onto is not this face's to
        // decide.
        if near.iter().any(|(h, _, _)| {
            h.normal.dot(&g.normal).abs() < 1.0 - 1e-12
                || h.normal.dot(&(h.origin - g.origin)).abs() > tol::LINEAR
        }) {
            continue;
        }
        if worst == 0.0 {
            continue;
        }
        let t = Target {
            normal: g.normal,
            offset: g.normal.dot(&g.origin),
            reach,
        };
        if f.vertices.iter().any(|v| a_vertices.contains(v)) {
            return Ok(0);
        }
        for &v in &f.vertices {
            let list = targets.entry(v).or_default();
            // One plane reached through two faces is one target.
            let same = list.iter().any(|s| {
                s.normal.dot(&t.normal).abs() >= 1.0 - 1e-12
                    && (s.offset - t.offset * s.normal.dot(&t.normal).signum()).abs() <= tol::LINEAR
            });
            if !same {
                list.push(t);
            }
        }
        snapped.push((bi, t));
    }
    if snapped.is_empty() {
        return Ok(0);
    }
    // Where each vertex goes; every move within its targets' reach.
    let mut moved: BTreeMap<u32, Point3> = BTreeMap::new();
    for (&v, ts) in &targets {
        let p = position(model, v)?;
        let Some(q) = nearest_on(p, ts) else {
            return Ok(0);
        };
        let reach = ts.iter().fold(0.0f64, |r, t| r.max(t.reach));
        if q.distance(&p) > 4.0 * reach {
            return Ok(0);
        }
        if q != p {
            moved.insert(v, q);
        }
    }
    let at = |v: u32| -> Result<Point3> {
        match moved.get(&v) {
            Some(&q) => Ok(q),
            None => position(model, v),
        }
    };
    // Every face left off its own plane by the moves refuses them; every
    // edge through a moved vertex must be a line.
    let snapped_faces: BTreeSet<usize> = snapped.iter().map(|s| s.0).collect();
    for (bi, f) in fb.iter().enumerate() {
        if snapped_faces.contains(&bi) || !f.vertices.iter().any(|v| moved.contains_key(v)) {
            continue;
        }
        for &v in &f.vertices {
            let q = at(v)?;
            if !tol::within(f.normal.dot(&(q - f.origin)).abs(), tol::LINEAR, q) {
                return Ok(0);
            }
        }
    }
    let mut rebuild: BTreeSet<u32> = BTreeSet::new();
    for f in &fb {
        for &e in &f.edges {
            let edge = model
                .edges
                .get(e)
                .ok_or(GeneralBooleanError::Missing("edge"))?;
            if !(moved.contains_key(&edge.start_vertex) || moved.contains_key(&edge.end_vertex)) {
                continue;
            }
            let line = model
                .curves
                .get(edge.curve_id)
                .is_some_and(|c| c.as_any().downcast_ref::<Line>().is_some());
            if !line {
                return Ok(0);
            }
            rebuild.insert(e);
        }
    }
    // The move: vertices, then the edges through them, then the planes.
    for (&v, q) in &moved {
        model.vertices.set_position(v, q.x, q.y, q.z);
    }
    for e in rebuild {
        let Some((s, t, forward)) = model
            .edges
            .get(e)
            .map(|x| (x.start_vertex, x.end_vertex, x.orientation.is_forward()))
        else {
            continue;
        };
        // The curve runs from the start vertex where the edge runs forward
        // along it, else from the end vertex.
        let (from, to) = if forward { (s, t) } else { (t, s) };
        let (p, q) = (position(model, from)?, position(model, to)?);
        let curve = model.curves.add(Box::new(Line::new(p, q)));
        if let Some(edge) = model.edges.get_mut(e) {
            edge.curve_id = curve;
            edge.param_range = ParameterRange::unit();
            edge.invalidate_length_cache();
        }
    }
    for (bi, t) in snapped {
        let f = &fb[bi];
        let normal = if f.normal.dot(&t.normal) >= 0.0 {
            t.normal
        } else {
            -t.normal
        };
        let origin = f.origin - t.normal * (t.normal.dot(&f.origin) - t.offset);
        let mut plane = Plane::new(origin, normal, f.u_dir)
            .map_err(|_| GeneralBooleanError::Operation("a moved face's plane".into()))?;
        plane.bounds = f.bounds;
        let surface = model.surfaces.add(Box::new(plane));
        if let Some(face) = model.faces.get_mut(f.id) {
            face.surface_id = surface;
        }
        crate::tessellation::surface::measure_and_set_face_uv_bounds(model, f.id);
    }
    Ok(moved.len())
}

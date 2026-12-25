//! A point inside every trimmed sphere face that has none recorded.
//!
//! A sphere face's loops part its sphere in two or more, and which part is the
//! face the loops alone do not say (`BRepModel::cap_apex_hint`). A boolean
//! records it; a file does not. The faces beside it do say: each lies on a
//! known side of the edge between them, and this one on the other
//! ([`FacePrep::find_interior`]).
//!
//! So it is with a spheroid, a lemon and an apple. Which side of its loops
//! such a face is on the general boolean's domain reads from the loops and
//! the faces beside it, and the point is one well inside that domain.

use super::*;
use crate::operations::boolean_general::face_domain::closed_domain;
use crate::operations::boolean_general::surface::AnalyticSurface;
use crate::operations::boolean_general::Where;
use crate::primitives::face::FaceId;
use std::collections::HashSet;

/// Records a point inside each trimmed face of solid `solid_id` on a sphere,
/// a spheroid, a lemon or an apple that has none, on the surface and clear of the face's boundary, and says how many
/// it found. A face whose neighbours do not tell its side, or tell another
/// than its own loops do, is left without.
pub fn record_closed_surface_interiors(model: &BRepModel, solid_id: u32) -> usize {
    let Some(solid) = model.solids.get(solid_id) else {
        return 0;
    };
    let faces: Vec<(FaceId, &Face)> = solid
        .all_shells()
        .into_iter()
        .filter_map(|s| model.shells.get(s))
        .flat_map(|s| s.faces.iter().copied())
        .filter_map(|f| Some((f, model.faces.get(f)?)))
        .collect();
    let sphere = |face: &Face| {
        let surface = model.surfaces.get(face.surface_id);
        surface.is_some_and(|s| matches!(s.surface_type(), SurfaceType::Sphere))
    };
    let edges = |face: &Face| -> Vec<u32> {
        face.all_loops()
            .into_iter()
            .filter_map(|l| model.loops.get(l))
            .flat_map(|l| l.edges.iter().copied())
            .collect()
    };
    let mut recorded = 0;
    for (f, face) in &faces {
        let turned = model
            .surfaces
            .get(face.surface_id)
            .is_some_and(|s| matches!(s.surface_type(), SurfaceType::SurfaceOfRevolution));
        if turned && !model.cap_apex_hint.contains_key(f) && trimmed(&edges(face)) {
            if let Some(p) = inside_turned(model, *f) {
                model.cap_apex_hint.insert(*f, p);
                recorded += 1;
            }
        }
    }
    let mut open: Vec<(FaceId, FacePrep)> = faces
        .iter()
        .filter(|(f, face)| sphere(face) && !model.cap_apex_hint.contains_key(f))
        .filter_map(|&(f, face)| Some((f, FacePrep::gather(f, face, model).ok()?)))
        .filter(|(_, prep)| prep.side_unknown())
        .collect();
    let asked: HashSet<FaceId> = open.iter().map(|(f, _)| *f).collect();
    let rims: HashSet<u32> = open
        .iter()
        .flat_map(|(_, prep)| prep.segments.iter().map(|seg| seg.edge_id))
        .collect();
    let beside: Vec<FacePrep> = faces
        .iter()
        .filter(|(f, face)| !asked.contains(f) && edges(face).iter().any(|e| rims.contains(e)))
        .filter_map(|&(f, face)| FacePrep::gather(f, face, model).ok())
        .collect();

    let mut own = Bounds::EMPTY;
    for prep in open.iter().map(|(_, prep)| prep).chain(&beside) {
        for p in prep.segments.iter().flat_map(|seg| &seg.samples) {
            own.grow(p);
        }
    }
    let (about, size) = ((own.lo + own.hi) * 0.5, (own.hi - own.lo).magnitude());
    if !(size.is_finite() && size > 0.0) {
        return recorded;
    }
    let rel = GK_REL_TOL.max(NOISE_FLOOR_ULPS * f64::EPSILON * about.magnitude() / size);
    // Which side of each of its edges' curves a face lies on, once measured.
    let sides = |prep: &FacePrep| -> Vec<(u32, f64)> {
        let Ok(out) = prep.integrate(about, size, rel, size) else {
            return Vec::new();
        };
        prep.segments
            .iter()
            .zip(&out.senses)
            .filter(|(seg, sense)| matches!(seg.curve, Along::Edge(_)) && **sense != 0.0)
            .map(|(seg, sense)| (seg.edge_id, sense * (seg.s1 - seg.s0).signum()))
            .collect()
    };
    let mut along: HashMap<u32, f64> = beside
        .par_iter()
        .map(&sides)
        .collect::<Vec<_>>()
        .into_iter()
        .flatten()
        .collect();
    loop {
        let before = open.len();
        open.retain_mut(|(f, prep)| {
            if !prep.find_interior(&along) {
                return true;
            }
            if let Some(p) = prep.interior_hint.filter(|p| !denied(model, *f, *p)) {
                along.extend(sides(&*prep));
                model.cap_apex_hint.insert(*f, p);
                recorded += 1;
            }
            false
        });
        if open.len() == before {
            return recorded;
        }
    }
}

/// Whether loops of these edges part a surface: a seam alone, run up and
/// back, does not.
fn trimmed(edges: &[u32]) -> bool {
    edges
        .iter()
        .any(|e| edges.iter().filter(|other| *other == e).count() == 1)
}

/// A point well inside face `f`, if it is on a spheroid, a lemon or an apple.
fn inside_turned(model: &BRepModel, f: FaceId) -> Option<Point3> {
    let domain = closed_domain(model, f).ok()?;
    let turned = matches!(domain.surface, AnalyticSurface::Revolved { .. });
    if !(turned && domain.surface.is_closed()) {
        return None;
    }
    Some(domain.surface.eval(domain.interior_point()?))
}

/// Whether face `f`, read by its own loops, does not hold `p`. A face that
/// cannot be read so denies nothing.
fn denied(model: &BRepModel, f: FaceId, p: Point3) -> bool {
    closed_domain(model, f).is_ok_and(|d| !matches!(d.locate(p), Where::Inside(_)))
}

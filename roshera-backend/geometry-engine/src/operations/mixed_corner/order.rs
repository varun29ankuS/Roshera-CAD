//! Which edges of a fillet have to go first.
//!
//! Where three blended edges meet, one of them square to the face between the
//! other two, and the ball has to run round a curve there or be of another size,
//! no one ball touches all three faces and stops. Made in turn there is nothing
//! to stop at: the square one first, whose round ends on that face in an arc, and
//! then the other two, which now run on into one another round it. Where one
//! radius would do for all three the shape is the same as made at once: the round
//! is the ball's sweep between the walls, and the ball that comes along the rim
//! rests on its axis.
//!
//! The other two need not have one radius. The edge with the largest of three goes
//! first then, and the ball changes from the one size to the other on its way round,
//! without a slope at either end.
//!
//! After springrep's `blend/mixed.rs` (see NOTICE).

use super::joint::{leaving, Around};
use super::rig::angle_tol;
use super::roll::SAME;
use crate::operations::edge_classification::{classify_dihedral, DihedralClass};
use crate::operations::fillet::get_face_oriented_normal;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Plane;
use crate::primitives::topology_builder::BRepModel;
use std::collections::{BTreeMap, BTreeSet};

/// An edge to go first, and the level faces it ends on between two others.
pub(in crate::operations) struct Upright {
    pub(in crate::operations) edge: EdgeId,
    pub(in crate::operations) ends: Vec<FaceId>,
}

/// The edges of `edges` to go first, in id order; none where all can go at once,
/// or where one that would have to wait would have to go first elsewhere.
pub(in crate::operations) fn uprights(
    model: &BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    radius_of: &dyn Fn(EdgeId) -> Option<f64>,
) -> Vec<Upright> {
    let mut met: BTreeMap<u32, Vec<EdgeId>> = BTreeMap::new();
    for &id in edges {
        if let Some(e) = model.edges.get(id).filter(|e| !e.is_loop()) {
            met.entry(e.start_vertex).or_default().push(id);
            met.entry(e.end_vertex).or_default().push(id);
        }
    }
    met.retain(|_, e| e.len() == 3);
    let straight = |e: EdgeId| {
        let curve = model
            .edges
            .get(e)
            .and_then(|e| model.curves.get(e.curve_id));
        curve.is_some_and(|c| c.is_linear(model.tolerance))
    };
    let same = |a: f64, b: f64| (a - b).abs() <= SAME * a.max(b);
    // All straight and of one size stop on one ball.
    met.retain(|_, e| {
        let radii: Vec<f64> = e.iter().filter_map(|&e| radius_of(e)).collect();
        match radii[..] {
            [a, b, c] => !(same(a, b) && same(b, c) && e.iter().all(|&e| straight(e))),
            _ => false,
        }
    });
    if met.is_empty() {
        return Vec::new();
    }

    let around = Around::read(model, solid, &|v| met.contains_key(&v));
    let mut first: BTreeMap<EdgeId, Vec<FaceId>> = BTreeMap::new();
    let mut waiting: BTreeSet<EdgeId> = BTreeSet::new();
    for (&v, there) in &met {
        if around.ending_at(model, v).len() != 3 {
            continue;
        }
        let bends = there
            .iter()
            .map(|&e| classify_dihedral(model, e).ok().flatten());
        let bends: Vec<_> = bends.collect();
        let one_way = matches!(
            bends[0],
            Some(DihedralClass::Convex) | Some(DihedralClass::Concave)
        ) && bends.iter().all(|b| *b == bends[0]);
        if !one_way {
            continue;
        }
        let square = (0..3).find_map(|i| {
            let (up, a, b) = (there[i], there[(i + 1) % 3], there[(i + 2) % 3]);
            let [own, one, two] = [radius_of(up)?, radius_of(a)?, radius_of(b)?];
            if !same(one, two) && (own <= one.max(two) || same(own, one.max(two))) {
                return None;
            }
            let beside = around.beside(b)?;
            let level = around.beside(a)?.into_iter().find(|f| beside.contains(f))?;
            let surface = model.surfaces.get(model.faces.get(level)?.surface_id)?;
            let at = model.vertices.get(v)?.position.into();
            let normal = get_face_oriented_normal(model, level, &at).ok()?;
            let along = leaving(model, up, v)?;
            let square = straight(up)
                && surface.as_any().is::<Plane>()
                && along.cross(&normal).magnitude() <= angle_tol();
            square.then_some((up, [a, b], level))
        });
        if let Some((up, rest, level)) = square {
            first.entry(up).or_default().push(level);
            waiting.extend(rest);
        }
    }
    if first.keys().any(|e| waiting.contains(e)) {
        return Vec::new();
    }
    let found = first.into_iter();
    found.map(|(edge, ends)| Upright { edge, ends }).collect()
}

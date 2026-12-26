//! What a merged solid keeps besides its shape: how it looks, what it is made
//! of, the tolerances and names of its parts, the points that say which side
//! of a closed surface a face is on. The merge allocates exactly as it did
//! without this -- it only fills in what is there -- so a document's history
//! still gets the same ids back.
//!
//! What stays behind, because it belongs to the document and not to a solid:
//! labels, GD&T with its datum letters, datums, sketch planes and the unit.

use super::merge::Remap;
use geometry_engine::primitives::solid::{Solid, SolidId, StoredBlends};
use geometry_engine::primitives::topology_builder::BRepModel;
use std::collections::HashMap;

/// The ids of `of` that were copied, as they are now.
fn moved(of: &[u32], map: &HashMap<u32, u32>) -> Vec<u32> {
    of.iter().filter_map(|id| map.get(id).copied()).collect()
}

fn keyed<V: Clone>(of: &[(u32, V)], map: &HashMap<u32, u32>) -> Vec<(u32, V)> {
    of.iter()
        .filter_map(|(id, v)| Some((*map.get(id)?, v.clone())))
        .collect()
}

/// Fill in on the copies in `dst` what their originals in `src` carry.
pub(super) fn carry(dst: &mut BRepModel, src: &BRepModel, from: SolidId, to: SolidId, at: &Remap) {
    for (&old, &new) in &at.vertices {
        if let Some(v) = src.vertices.get(old) {
            dst.vertices.set_tolerance(new, v.tolerance);
        }
        if let Some(all) = src.vertices.get_attributes(old) {
            dst.vertices.set_attributes(new, all);
        }
    }
    for (&old, &new) in &at.edges {
        if let (Some(was), Some(is)) = (src.edges.get(old), dst.edges.get_mut(new)) {
            is.attributes = was.attributes.clone();
        }
    }
    for (&old, &new) in &at.faces {
        if let Some(p) = src.cap_apex_hint.get(&old) {
            dst.cap_apex_hint.insert(new, *p);
        }
        let (Some(was), Some(is)) = (src.faces.get(old), dst.faces.get_mut(new)) else {
            continue;
        };
        is.tolerance = was.tolerance;
        is.attributes = was.attributes.clone();
        if let Some([u0, u1, v0, v1]) = was.measured_uv_bounds() {
            is.set_uv_bounds(u0, u1, v0, v1);
        }
        is.adjacent_faces = was
            .adjacent_faces
            .iter()
            .filter_map(|(e, f)| Some((*at.edges.get(e)?, *at.faces.get(f)?)))
            .collect();
    }
    if let Some(drawn) = src.solid_construction.get(&from) {
        dst.solid_construction.insert(to, drawn.clone());
    }
    if let (Some(was), Some(is)) = (src.solids.get(from), dst.solids.get_mut(to)) {
        solid(is, was, at);
    }
}

fn solid(is: &mut Solid, was: &Solid, at: &Remap) {
    is.attributes = was.attributes.clone();
    let blends = was.stored_blends();
    let blends = StoredBlends {
        edges: keyed(&blends.edges, &at.edges),
        vertices: keyed(&blends.vertices, &at.vertices),
        faces: keyed(&blends.faces, &at.faces),
        pending_corners: keyed(&blends.pending_corners, &at.vertices),
        corner_rims: keyed(&blends.corner_rims, &at.vertices)
            .into_iter()
            .map(|(corner, rims)| (corner, keyed(&rims, &at.edges)))
            .collect(),
    };
    let features = was.stored_features().into_iter().map(|mut f| {
        f.faces = moved(&f.faces, &at.faces);
        f
    });
    is.restore_stored(blends, features.collect(), was.get_history());
}

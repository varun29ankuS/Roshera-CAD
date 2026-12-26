//! What a region cut from a freeform face adds to its solid's area and volume:
//! the region written alone into a model of its own and measured there by the
//! integral that measures the finished solid ([`measure_face`]).

use std::collections::HashMap;

use super::arrange::{Half, Region};
use super::error::GeneralBooleanError;
use super::piece::PieceShape;
use super::write::edge_curve;
use crate::math::Point3;
use crate::primitives::boundary_mass_properties::{measure_face, FaceShare};
use crate::primitives::curve::ParameterRange;
use crate::primitives::edge::{Edge, EdgeOrientation};
use crate::primitives::face::{Face, FaceId, FaceOrientation};
use crate::primitives::r#loop::{Loop, LoopType};
use crate::primitives::surface::Surface;
use crate::primitives::topology_builder::BRepModel;

/// A freeform face a region is cut from.
pub(crate) struct Cut<'a> {
    /// Its id, to name in a refusal.
    pub face: FaceId,
    pub surface: &'a dyn Surface,
    /// Whether it looks against its surface's normal.
    pub reversed: bool,
    /// The pieces and the pool's points its halves name.
    pub shapes: &'a [PieceShape],
    pub points: &'a [Point3],
}

/// `region` of `cut`, its loops keeping the material on their left seen from
/// outside, measured about `about` in a solid `size` across. Refused where the
/// measure finds the region on the other side of a loop: the split and the
/// surface then disagree about which side was kept.
pub(crate) fn measure_region(
    cut: &Cut<'_>,
    region: &Region,
    about: Point3,
    size: f64,
) -> Result<FaceShare, GeneralBooleanError> {
    let unmeasured = |why: String| GeneralBooleanError::UnmeasuredFace {
        face: cut.face,
        why,
    };
    let mut model = BRepModel::new();
    let mut vertices: HashMap<usize, u32> = HashMap::new();
    let mut edges: HashMap<usize, u32> = HashMap::new();
    let mut loops = Vec::with_capacity(region.len());
    for (k, halves) in region.iter().enumerate() {
        let kind = if k == 0 {
            LoopType::Outer
        } else {
            LoopType::Inner
        };
        let mut lp = Loop::new(0, kind);
        let mut walk: Vec<Half> = halves.clone();
        // A model's loop keeps the material on its left about the surface's
        // own normal.
        if cut.reversed {
            walk.reverse();
            walk.iter_mut().for_each(|h| *h = h.reversed());
        }
        for h in walk {
            let edge = match edges.get(&h.piece) {
                Some(&e) => e,
                None => {
                    let ids = if h.fwd {
                        [h.from, h.to]
                    } else {
                        [h.to, h.from]
                    };
                    let e = write_edge(cut, h.piece, ids, &mut model, &mut vertices)
                        .map_err(unmeasured)?;
                    edges.insert(h.piece, e);
                    e
                }
            };
            lp.add_edge(edge, h.fwd);
        }
        loops.push(model.loops.add(lp));
    }
    let Some((&outer, inner)) = loops.split_first() else {
        return Err(unmeasured("a region with no loop".into()));
    };
    let surface = model.surfaces.add(cut.surface.clone_box());
    let orientation = if cut.reversed {
        FaceOrientation::Backward
    } else {
        FaceOrientation::Forward
    };
    let mut face = Face::new(0, surface, outer, orientation);
    for &l in inner {
        face.add_inner_loop(l);
    }
    let id = model.faces.add(face);
    let share =
        measure_face(id, &model, about, size).map_err(|why| unmeasured(format!("{why:?}")))?;
    // Told from outside, where a face that looks against its surface has the
    // loops written above on its right.
    if share.left.iter().any(|&left| left == cut.reversed) {
        return Err(unmeasured("a region lies outside its own loop".into()));
    }
    Ok(share)
}

/// Piece `piece`, from the pool's point `ids[0]` to `ids[1]`, as an edge of
/// `model`.
fn write_edge(
    cut: &Cut<'_>,
    piece: usize,
    ids: [usize; 2],
    model: &mut BRepModel,
    vertices: &mut HashMap<usize, u32>,
) -> Result<u32, String> {
    let shape = cut.shapes.get(piece).ok_or("a region names no piece")?;
    let mut at = [Point3::ZERO; 2];
    let mut v = [0; 2];
    for k in 0..2 {
        at[k] = *cut.points.get(ids[k]).ok_or("a piece ends at no point")?;
        v[k] = *vertices
            .entry(ids[k])
            .or_insert_with(|| model.vertices.add_unchecked(at[k].x, at[k].y, at[k].z));
    }
    let (curve, t0, t1) =
        edge_curve(&shape.curve, at, ids[0] == ids[1]).map_err(|why| why.to_string())?;
    let curve = model.curves.add(curve);
    let range = ParameterRange::new(t0, t1);
    let mut edge = Edge::new(0, v[0], v[1], curve, EdgeOrientation::Forward, range);
    if shape.tol > edge.tolerance {
        edge.set_tolerance(shape.tol);
    }
    Ok(model.edges.add(edge))
}

#[cfg(test)]
#[path = "sheet_measure_tests.rs"]
mod tests;

//! Edges whose two faces lie flush at a place along them: they stand out on one side of it
//! and in on the other. Each side is a course by itself, and its blend dies out there.

use std::collections::HashMap;

use super::course::{link, on, Link, SMOOTH};
use super::join::cut_in_place;
use super::path::{wrong, Path};
use super::wall::Off;
use crate::math::Tolerance;
use crate::operations::OperationResult;
use crate::primitives::edge::EdgeId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;

/// How the faces of `link` stand to one another `f` of the way along it.
struct Stand {
    /// The sine of the angle from the left one's normal to the right one's: more than
    /// nothing where the edge stands out.
    turn: f64,
    /// Whether they face the same way, more or less.
    alike: bool,
}

fn stand(model: &BRepModel, link: Link, f: f64, tol: Tolerance) -> OperationResult<Stand> {
    let (p, way) = on(model, link, f)?;
    let mut out = [way; 2];
    for (out, face) in out.iter_mut().zip(link.sides) {
        let found = Path::wall(model, face, tol)?.off(p);
        *out = found
            .ok_or_else(|| wrong("a face has no normal at the rim"))?
            .1;
    }
    let [a, b] = out;
    Ok(Stand {
        turn: a.cross(&b).dot(&way),
        alike: a.dot(&b) > 0.0,
    })
}

/// Whether the faces of `link` are flush `f` of the way along it.
pub(super) fn flush(
    model: &BRepModel,
    link: Link,
    f: f64,
    tol: Tolerance,
) -> OperationResult<bool> {
    let here = stand(model, link, f, tol)?;
    Ok(here.alike && here.turn.abs() <= SMOOTH)
}

/// Where along the edge of `link` its faces go through flush, in order along it.
fn turning_over(model: &BRepModel, link: Link, tol: Tolerance) -> OperationResult<Vec<f64>> {
    const LOOKS: usize = 16;
    let mut out = Vec::new();
    let mut last: Option<(f64, f64)> = None;
    for i in 0..=LOOKS {
        let at = i as f64 / LOOKS as f64;
        let turn = stand(model, link, at, tol)?.turn;
        if turn.abs() <= SMOOTH {
            continue;
        }
        if let Some((before, was)) = last.filter(|(_, was)| (*was > 0.0) != (turn > 0.0)) {
            let (mut low, mut high) = (before, at);
            loop {
                let middle = 0.5 * (low + high);
                if middle <= low || middle >= high {
                    break;
                }
                let there = stand(model, link, middle, tol)?.turn;
                if there == 0.0 {
                    (low, high) = (middle, middle);
                } else if (there > 0.0) == (was > 0.0) {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            let middle = 0.5 * (low + high);
            // Not where they fold back on one another.
            if flush(model, link, middle, tol)? {
                out.push(middle);
            }
        }
        last = Some((at, turn));
    }
    Ok(out)
}

/// `edges` with each cut where its faces go through flush, and which edge each piece is of.
pub(super) fn parted(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    tol: Tolerance,
) -> OperationResult<(Vec<EdgeId>, HashMap<EdgeId, EdgeId>)> {
    let mut all = Vec::with_capacity(edges.len());
    let mut of = HashMap::new();
    for &edge in edges {
        let link = link(model, solid, edge, true)?;
        let at = turning_over(model, link, tol)?;
        if at.is_empty() {
            all.push(edge);
            continue;
        }
        let (pieces, _) = cut_in_place(model, edge, &link.sides, &at)?;
        of.extend(pieces.iter().map(|&piece| (piece, edge)));
        all.extend(pieces);
    }
    Ok((all, of))
}

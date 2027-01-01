//! The radius of a ball all along a rim: it changes evenly with the length gone along the
//! edge, whatever the edge's own parameter does.

use super::path::missing;
use crate::operations::OperationResult;
use crate::primitives::curve::Curve;
use crate::primitives::edge::{Edge, EdgeId};
use crate::primitives::topology_builder::BRepModel;

/// Pieces the edge's length is added up over.
const PIECES: usize = 64;

/// Nodes and weights of Gauss's rule of four over `[-1, 1]`.
const GAUSS: [(f64, f64); 4] = [
    (-0.861_136_311_594_052_6, 0.347_854_845_137_453_85),
    (-0.339_981_043_584_856_3, 0.652_145_154_862_546_1),
    (0.339_981_043_584_856_3, 0.652_145_154_862_546_1),
    (0.861_136_311_594_052_6, 0.347_854_845_137_453_85),
];

pub(super) struct Radii<'a> {
    /// Shares of the edge's length and the radius there; before the first and after the
    /// last it stays the same.
    given: Vec<(f64, f64)>,
    edge: &'a Edge,
    curve: &'a dyn Curve,
    /// How long the edge is up to each piece's start, and in all.
    sums: Vec<f64>,
}

impl<'a> Radii<'a> {
    pub(super) fn new(
        model: &'a BRepModel,
        edge: EdgeId,
        given: Vec<(f64, f64)>,
    ) -> OperationResult<Self> {
        let edge = model.edges.get(edge).ok_or_else(|| missing("an edge"))?;
        let curve = model.curves.get(edge.curve_id);
        let curve = curve.ok_or_else(|| missing("a curve"))?;
        let mut radii = Radii {
            given,
            edge,
            curve,
            sums: vec![0.0],
        };
        if radii.given.len() > 1 {
            let mut sum = 0.0;
            for i in 0..PIECES {
                let [a, b] = [i, i + 1].map(|i| i as f64 / PIECES as f64);
                sum += radii.stretch(a, b)?;
                radii.sums.push(sum);
            }
        }
        Ok(radii)
    }

    /// How long the edge is from `a` to `b`, in one piece.
    fn stretch(&self, a: f64, b: f64) -> OperationResult<f64> {
        let (middle, half) = (0.5 * (a + b), 0.5 * (b - a));
        let whole = (self.edge.param_range.end - self.edge.param_range.start).abs();
        let mut sum = 0.0;
        for (node, weight) in GAUSS {
            let t = self.edge.edge_to_curve_parameter(middle + half * node);
            sum += weight * self.curve.evaluate(t)?.derivative1.magnitude();
        }
        Ok(sum * half * whole)
    }

    /// The share of the edge's length up to `place`.
    fn share(&self, place: f64) -> OperationResult<f64> {
        let place = place.clamp(0.0, 1.0);
        let i = ((place * PIECES as f64) as usize).min(PIECES - 1);
        let (Some(before), Some(all)) = (self.sums.get(i), self.sums.last()) else {
            return Err(missing("a length"));
        };
        Ok((before + self.stretch(i as f64 / PIECES as f64, place)?) / all)
    }

    /// The radius at `place` of the rim.
    pub(super) fn at(&self, place: f64) -> OperationResult<f64> {
        if let [(_, r)] = self.given[..] {
            return Ok(r);
        }
        let share = self.share(place)?;
        let next = self.given.iter().position(|(at, _)| *at > share);
        Ok(match (next, &self.given[..]) {
            (None, [.., (_, r)]) | (Some(0), [(_, r), ..]) => *r,
            (Some(i), given) => {
                let ((a, from), (b, to)) = (given[i - 1], given[i]);
                from + (to - from) * (share - a) / (b - a)
            }
            (None, []) => return Err(missing("a radius")),
        })
    }

    /// The places where its rate of change jumps.
    pub(super) fn turns(&self) -> OperationResult<Vec<f64>> {
        const HALVINGS: usize = 52;
        let mut out = Vec::new();
        if self.given.len() < 2 {
            return Ok(out);
        }
        for (share, _) in &self.given {
            let (mut low, mut high) = (0.0, 1.0);
            for _ in 0..HALVINGS {
                let middle = 0.5 * (low + high);
                if self.share(middle)? < *share {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            out.push(0.5 * (low + high));
        }
        Ok(out)
    }
}

//! A solved branch as a native file keeps it: the kernel's own numbers, so
//! that it comes back bit for bit, however often it has been moved. Nothing in
//! a file is taken at its word: every span is proved again, and what is kept
//! is used only where it says no more than that proof does.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::super::guide::{both, prove, rounding, size, Pair, Span, Station};
use super::super::surface::AnalyticSurface;
use super::super::tol;
use super::{Guide, SolvedBranch};
use crate::math::{Point3, Vector2, Vector3};

/// How far a kept number may be from the one proved again: what moving the
/// branch, a rounding at a time, leaves, and far under what a span's proof has
/// to spare.
const SAME: f64 = 1e-9;
/// How far it may be and still be that number read worse: far from the origin
/// a point is held to fewer places, and where two surfaces all but touch that
/// tells in what is worked out from it. Past [`SAME`] the number proved now is
/// taken for the one kept, so that none stands on the file's word.
const LIKE: f64 = 1e-6;

/// A station: its point, its tangent, and its images on the two surfaces.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeptStation {
    at: Point3,
    along: Vector3,
    uv: [[f64; 2]; 2],
}

/// A span, as [`Span`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeptSpan {
    dir: Vector3,
    chord: f64,
    tube: f64,
    stiff: f64,
    lean: f64,
}

/// A whole [`SolvedBranch`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeptBranch {
    surfaces: [AnalyticSurface; 2],
    stations: Vec<KeptStation>,
    spans: Vec<KeptSpan>,
    knots: Vec<f64>,
    /// Whether the last station is joined back to the first.
    ring: bool,
    scale: f64,
    range: [f64; 2],
    closed: bool,
    reversed: bool,
}

/// The kept number, or the proved one where they are only alike.
fn settled(kept: f64, proved: f64) -> Option<f64> {
    let (off, size) = ((kept - proved).abs(), kept.abs().max(proved.abs()));
    if off <= SAME * size {
        Some(kept)
    } else {
        (off <= LIKE * size).then_some(proved)
    }
}

/// [`settled`] for a unit direction.
fn settled_way(kept: Vector3, proved: Vector3) -> Option<Vector3> {
    let off = (kept - proved).magnitude();
    if off <= SAME {
        Some(kept)
    } else {
        (off <= LIKE).then_some(proved)
    }
}

impl SolvedBranch {
    /// The branch as a file keeps it; `None` where a surface it lies on is not
    /// an analytic one.
    pub fn kept(&self) -> Option<KeptBranch> {
        let g = &self.guide;
        Some(KeptBranch {
            surfaces: [*g.pair[0].analytic()?, *g.pair[1].analytic()?],
            stations: g
                .stations
                .iter()
                .map(|s| KeptStation {
                    at: s.at,
                    along: s.along,
                    uv: s.uv.map(|p| [p.x, p.y]),
                })
                .collect(),
            spans: g
                .spans
                .iter()
                .map(|s| KeptSpan {
                    dir: s.dir,
                    chord: s.chord,
                    tube: s.tube,
                    stiff: s.stiff,
                    lean: s.lean,
                })
                .collect(),
            knots: g.knots.clone(),
            ring: g.closed,
            scale: g.scale,
            range: [self.range.0, self.range.1],
            closed: self.closed,
            reversed: self.reversed,
        })
    }

    /// The branch a file kept; `None` where a station is off a surface, a span
    /// is not proved, or a kept number is not the proof's.
    pub fn from_kept(k: &KeptBranch) -> Option<SolvedBranch> {
        let [lo, hi] = k.range;
        if !(k.scale > 0.0 && k.scale.is_finite() && lo.is_finite() && lo < hi && hi.is_finite()) {
            return None;
        }
        let pair: Pair = [Arc::new(k.surfaces[0]), Arc::new(k.surfaces[1])];
        let mut stations = Vec::with_capacity(k.stations.len());
        for s in &k.stations {
            let uv = s.uv.map(|[u, v]| Vector2::new(u, v));
            let (v, g, foot) = both(&pair, s.at, uv)?;
            let off = 1e-3 * tol::LINEAR + rounding(s.at, size(&pair));
            if !(0..2).all(|i| v[i].abs() <= off * g[i].magnitude()) {
                return None;
            }
            // Of a parameter near zero its distance from one counts.
            let image = |kept: f64, proved: f64| {
                let off = (kept - proved).abs() / (1.0 + kept.abs());
                if off <= SAME {
                    Some(kept)
                } else {
                    (off <= LIKE).then_some(proved)
                }
            };
            let mut own = uv;
            for i in 0..2 {
                own[i] = Vector2::new(image(uv[i].x, foot[i].x)?, image(uv[i].y, foot[i].y)?);
            }
            let proved = Station::at(&pair, s.at, uv, Some(s.along))?;
            stations.push(Station {
                at: s.at,
                along: settled_way(s.along, proved.along)?,
                uv: own,
            });
        }
        let n = stations.len();
        if k.spans.is_empty()
            || k.spans.len() + usize::from(!k.ring) != n
            || k.knots.len() != k.spans.len() + 1
            || k.knots.first() != Some(&0.0)
        {
            return None;
        }
        let mut spans = Vec::with_capacity(k.spans.len());
        for (i, s) in k.spans.iter().enumerate() {
            let (p, q) = (stations.get(i)?, stations.get((i + 1) % n)?);
            let proved = prove(&pair, p, q)?;
            // The parameter over the span, as a branch is built with it.
            let step = 2.0 * proved.chord
                / (p.along.dot(&proved.dir) + q.along.dot(&proved.dir))
                / k.scale;
            // The knots stay as they are kept: one that is off its place is a
            // jump in the curve, so no more than rounding is let by.
            let gap = k.knots.get(i + 1)? - k.knots.get(i)?;
            let floor = (1.0 + proved.lean)
                * (rounding(p.at, size(&pair)) + rounding(q.at, size(&pair)))
                / k.scale;
            if (gap - step).abs() > SAME * step + floor {
                return None;
            }
            // A bound, where a moved one may be the looser.
            let stiff = if s.stiff >= proved.stiff * (1.0 - SAME) && s.stiff <= proved.stiff * 2.0 {
                s.stiff
            } else {
                settled(s.stiff, proved.stiff)?
            };
            spans.push(Span {
                dir: settled_way(s.dir, proved.dir)?,
                chord: settled(s.chord, proved.chord)?,
                tube: settled(s.tube, proved.tube)?,
                stiff,
                lean: settled(s.lean, proved.lean)?,
            });
        }
        let end = *k.knots.last()?;
        let slack = SAME * end;
        let within = lo >= -slack && hi <= end + slack;
        if !(within || k.ring && hi - lo <= end + slack) || k.closed && !k.ring {
            return None;
        }
        Some(SolvedBranch {
            guide: Arc::new(Guide {
                pair,
                stations,
                spans,
                knots: k.knots.clone(),
                scale: k.scale,
                closed: k.ring,
            }),
            range: (lo, hi),
            closed: k.closed,
            reversed: k.reversed,
        })
    }
}

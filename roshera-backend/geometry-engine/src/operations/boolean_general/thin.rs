//! Faces too thin for their drawing.
//!
//! A curved edge is drawn as a fixed number of chords in its face's chart
//! ([`super::piece::PieceShape`]), however long it is. What a loop bounds, and
//! which way round it runs, is read from that drawing. The strip along the
//! crest of a screw thread is 0.2 mm wide and a metre long: its two long
//! edges' chords stand off them by millimetres, and the area between the
//! drawn edges has whichever sign the chords give it. Such a face is taken
//! whole where no cut comes near ([`super::whole`]), its sides told by its
//! exact measure.

use super::arrange;
use super::chart::Chart;
use super::piece::SAMPLES;
use crate::math::Vector2;
use crate::primitives::curve::Line;
use crate::primitives::topology_builder::BRepModel;

/// How many times over the drawing's error a face must hold.
const SURE: f64 = 2.0;

/// Whether the face bounded by `loops`, as `(edge, runs from its start
/// vertex)`, holds no more in `chart` than its drawn edges may be wrong by.
/// Not said of a face with an edge that does not evaluate.
pub(crate) fn too_thin(model: &BRepModel, loops: &[Vec<(u32, bool)>], chart: &Chart) -> bool {
    // Only a plane's, a cylinder's and a cone's loops are turned by their area.
    if !matches!(
        chart,
        Chart::Plane { .. } | Chart::Cylinder { .. } | Chart::Cone { .. }
    ) {
        return false;
    }
    let mut missed = 0.0;
    let mut areas = Vec::with_capacity(loops.len());
    for l in loops {
        let mut drawn: Vec<Vector2> = Vec::new();
        for &use_ in l {
            let Some(off) = draw(model, use_, chart, &mut drawn) else {
                return false;
            };
            missed += off;
        }
        areas.push(arrange::polygon_area(&drawn).abs());
    }
    // The face's own area: its largest loop less the others.
    let outer = areas.iter().copied().fold(0.0, f64::max);
    let held = 2.0 * outer - areas.iter().sum::<f64>();
    missed > 0.0 && held <= SURE * missed
}

/// Draws one use of an edge into `out`, less its end, and gives the area its
/// chords leave out or take in.
fn draw(
    model: &BRepModel,
    (eid, from_start): (u32, bool),
    chart: &Chart,
    out: &mut Vec<Vector2>,
) -> Option<f64> {
    let edge = model.edges.get(eid)?;
    let curve = model.curves.get(edge.curve_id)?;
    let (t0, t1) = (edge.param_range.start, edge.param_range.end);
    // The curve runs from the start vertex where the edge runs along it.
    let (t0, t1) = if from_start == edge.orientation.is_forward() {
        (t0, t1)
    } else {
        (t1, t0)
    };
    let at = |k: usize, n: usize| {
        let p = curve
            .point_at(t0 + (t1 - t0) * k as f64 / n as f64)
            .ok()
            .filter(|p| p.is_finite())?;
        Some(chart.map(p))
    };
    let mut from = at(0, 1)?;
    if curve.as_any().is::<Line>() {
        out.push(from);
        return Some(0.0);
    }
    let mut missed = 0.0;
    for k in 0..SAMPLES {
        let (mid, to) = (at(2 * k + 1, 2 * SAMPLES)?, at(2 * k + 2, 2 * SAMPLES)?);
        out.push(from);
        missed += 0.5 * (mid - from).perp_dot(&(to - from)).abs();
        from = to;
    }
    // The triangle under a flat arc is three quarters of it.
    Some(missed * 4.0 / 3.0)
}

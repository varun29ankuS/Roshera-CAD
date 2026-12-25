//! A trimmed face of a turned conic, a lemon or an apple, meshed from its
//! edges, whatever its loops.
//!
//! The face is triangulated in the chart the general boolean traces it in
//! ([`Chart`]): a map of the surface into a plane, one-to-one on the face,
//! with no seam and no pole. For a surface that closes on itself that is the
//! stereographic one, projected from a point the face does not hold, and the
//! face's recorded interior point (`BRepModel::cap_apex_hint`) says which
//! side of its loops it is on, as it does for a ball
//! ([`super::sphere_trim`]). The outline is the edges' cached samples taken
//! as they are, so the face meets its neighbours bit for bit.
//!
//! Points inside stand in rings about the axis. On a ring the surface bends
//! by `κ` at most, along its meridian or across it, and a facet of side `s`
//! stands `s² κ/6` off it: the rings, and the points along each, are as far
//! apart as that lets them be.

// Reason: rim points, segments and triangles are indexed by positions
// bounded by their own lengths, built together here.
#![allow(clippy::indexing_slicing)]

use super::edge_cache::EdgeSampleCache;
use super::mesh::{MeshVertex, TriangleMesh};
use super::sphere_trim::{encloses, meets_its_rims, poles, rims, Rims};
use super::TessellationParams;
use crate::math::{Point3, Vector3};
use crate::operations::boolean_general::chart::{onto_ball, Chart};
use crate::operations::boolean_general::meridian::Meridian;
use crate::operations::boolean_general::recognise::{opposed, recognise};
use crate::operations::boolean_general::surface::{AnalyticSurface, Frame};
use crate::operations::boolean_general::{revolved, tol};
use crate::primitives::face::Face;
use crate::primitives::topology_builder::BRepModel;
use std::f64::consts::TAU;

/// The most points inside a face, and the widest angle a facet may span,
/// however coarse the mesh asked for.
const MAX_INSIDE: usize = 40_000;
const WIDEST: f64 = 0.5;

/// `face` meshed from its edges, if it is on such a surface: `None` where it
/// is not, where nothing says which side of its loops it is on, and where its
/// outline crosses itself between samples.
pub(crate) fn mesh(
    face: &Face,
    model: &BRepModel,
    params: &TessellationParams,
    cache: &EdgeSampleCache,
) -> Option<TriangleMesh> {
    let kernel = model.surfaces.get(face.surface_id)?;
    let surface = recognise(kernel).ok()?;
    let AnalyticSurface::Revolved { frame, meridian } = surface else {
        return None;
    };
    let rims = rims(face, model, cache)?;
    let (chart, outline) = laid_out(face, model, &rims, &frame, &meridian)?;

    let mut spacing = Spacing {
        meridian: &meridian,
        sag: params.chord_tolerance.max(tol::LINEAR),
        turn: params.max_angle_deviation.clamp(1e-3, WIDEST),
        longest: params.max_edge_length,
    };
    let reach = {
        let of = rims.points.iter().map(|&p| along(&frame, &meridian, p));
        let (lo, hi) = of.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v), hi.max(v))
        });
        let (first, last) = meridian.poles();
        if meridian.closed() {
            (first.unwrap_or(lo), last.unwrap_or(hi))
        } else {
            (first.unwrap_or(lo), hi)
        }
    };
    // No more sides round its widest ring than the edges round it may have.
    let widest = (0..=32)
        .map(|k| reach.0 + (reach.1 - reach.0) * f64::from(k) / 32.0)
        .fold(0.0, |w: f64, v| w.max(meridian.at(v).0));
    if spacing.longest > 0.0 {
        let least = TAU * widest / params.max_segments.max(1) as f64;
        spacing.longest = spacing.longest.max(least);
    }
    let rings = loop {
        let rings = spacing.rings(reach);
        let count: usize = rings.iter().map(|r| r.2).sum();
        if count <= MAX_INSIDE {
            break rings;
        }
        // The longest side asked for gives way before how close the mesh
        // keeps to the surface does.
        let asked = std::mem::replace(&mut spacing.longest, 0.0);
        let close: usize = spacing.rings(reach).iter().map(|r| r.2).sum();
        if close <= MAX_INSIDE {
            spacing.longest = 1.5 * asked;
        } else {
            spacing.sag *= 2.0;
            spacing.turn *= 1.5;
        }
    };
    let mut points = outline.clone();
    let mut free: Vec<Point3> = Vec::new();
    let across = Rows::of(&outline, &rims.segments);
    for (k, &(v, clear, count)) in rings.iter().enumerate() {
        // The points of the outline that may stand near this ring: all of it
        // is at one height.
        let (_, height) = meridian.at(v);
        let beside: Vec<Point3> = rims
            .points
            .iter()
            .copied()
            .filter(|r| ((*r - frame.origin).dot(&frame.z) - height).abs() < 0.5 * clear)
            .collect();
        // Every other ring half a step round: facets near equal sides.
        let shift = if k % 2 == 0 { 0.0 } else { 0.5 };
        for i in 0..count {
            let (s, c) = (TAU * (i as f64 + shift) / count as f64).sin_cos();
            let p = revolved::point(&frame, &meridian, frame.x * c + frame.y * s, v);
            let q = chart.map(p);
            let q = (q.x, q.y);
            let near = 0.25 * clear * clear;
            if across.enclose(q) && !beside.iter().any(|r| (*r - p).magnitude_squared() < near) {
                points.push(q);
                free.push(p);
            }
        }
    }
    let (triangles, split) =
        super::curved_cdt::triangulate_segments(&points, &rims.segments).ok()?;
    if !split.is_empty() {
        return None;
    }
    let placed: Vec<Point3> = rims.points.iter().chain(&free).copied().collect();
    let triangles = super::even_facets::evened(triangles, &placed, &points);

    let side = if opposed(&surface, kernel)? {
        -1.0
    } else {
        1.0
    };
    let side = side * face.orientation.sign();
    let mut out = TriangleMesh::new();
    for &position in &placed {
        // At a tip the solid's way out is along the axis.
        let normal = surface.normal_near(position).unwrap_or_else(|| {
            let up = (position - frame.origin).dot(&frame.z);
            frame.z * up.signum()
        });
        out.add_vertex(MeshVertex {
            position,
            normal: normal * side,
            uv: None,
        });
    }
    // The chart keeps one handedness over the whole face: its triangles all
    // face out or all face in, and the larger ones say which.
    let facing: f64 = triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| out.vertices[i]);
            (b.position - a.position)
                .cross(&(c.position - a.position))
                .dot(&(a.normal + b.normal + c.normal))
        })
        .sum();
    for t in triangles {
        let [a, b, c] = t.map(|i| i as u32);
        if facing >= 0.0 {
            out.add_triangle(a, b, c);
        } else {
            out.add_triangle(a, c, b);
        }
    }
    meets_its_rims(&out, &rims).then_some(out)
}

/// An outline's segments by the rows of the plane they reach over: a point is
/// asked about its own row's alone.
struct Rows<'a> {
    outline: &'a [(f64, f64)],
    lowest: f64,
    height: f64,
    rows: Vec<Vec<[usize; 2]>>,
}

impl<'a> Rows<'a> {
    fn of(outline: &'a [(f64, f64)], segments: &[[usize; 2]]) -> Self {
        let (lowest, highest) = outline
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| {
                (lo.min(p.1), hi.max(p.1))
            });
        let mut out = Rows {
            outline,
            lowest,
            height: (highest - lowest) / segments.len().max(1) as f64,
            rows: vec![Vec::new(); segments.len().max(1)],
        };
        for &[a, b] in segments {
            let (from, to) = (out.row(outline[a].1), out.row(outline[b].1));
            for row in &mut out.rows[from.min(to)..=from.max(to)] {
                row.push([a, b]);
            }
        }
        out
    }

    fn row(&self, y: f64) -> usize {
        // A row before the first or past the last is that one (`as` clamps).
        (((y - self.lowest) / self.height) as usize).min(self.rows.len() - 1)
    }

    fn enclose(&self, q: (f64, f64)) -> bool {
        encloses(self.outline, &self.rows[self.row(q.1)], q)
    }
}

/// Where along the meridian the surface's point `p` is.
fn along(frame: &Frame, meridian: &Meridian, p: Point3) -> f64 {
    let w = p - frame.origin;
    let z = w.dot(&frame.z);
    meridian.nearest((w - frame.z * z).magnitude(), z)
}

/// A chart one-to-one on the face, and its outline in it.
#[allow(clippy::type_complexity)]
fn laid_out(
    face: &Face,
    model: &BRepModel,
    rims: &Rims,
    frame: &Frame,
    meridian: &Meridian,
) -> Option<(Chart, Vec<(f64, f64)>)> {
    let map = |chart: &Chart, p: Point3| {
        let q = chart.map(p);
        (q.x, q.y)
    };
    let outline = |chart: &Chart| rims.points.iter().map(|&p| map(chart, p)).collect();
    if !meridian.closed() {
        let up = |p: &Point3| (*p - frame.origin).dot(&frame.z);
        let lo = rims.points.iter().map(up).fold(f64::INFINITY, f64::min);
        let hi = rims.points.iter().map(up).fold(f64::NEG_INFINITY, f64::max);
        let chart = Chart::open(*frame, *meridian, lo, hi);
        let drawn = outline(&chart);
        return Some((chart, drawn));
    }
    let inside = model.cap_apex_hint.get(&face.id).map(|p| *p)?;
    let ball: Vec<Vector3> = rims
        .points
        .iter()
        .map(|&p| onto_ball(frame, meridian, p))
        .collect();
    // The point farthest from the outline of those the face does not hold:
    // seen from outside the face, its interior point is within the outline.
    poles(&ball, &rims.segments)
        .into_iter()
        .filter(|&(clear, _)| clear > 0.0)
        .find_map(|(_, d)| {
            let chart = Chart::closed(*frame, *meridian, d);
            let drawn: Vec<(f64, f64)> = outline(&chart);
            encloses(&drawn, &rims.segments, map(&chart, inside)).then_some((chart, drawn))
        })
}

/// How far apart points inside may stand.
struct Spacing<'a> {
    meridian: &'a Meridian,
    /// How far a facet may stand off the surface, mm.
    sag: f64,
    /// The angle a facet's side may turn through.
    turn: f64,
    longest: f64,
}

impl Spacing<'_> {
    /// About the ring at `v`, mm.
    fn at(&self, v: f64) -> f64 {
        let (rho, _) = self.meridian.at(v);
        let (out, _) = self.meridian.normal(v);
        let long = self.meridian.bend(v).abs();
        // Across the meridian the surface bends as its normal leans off the
        // axis; on a pole of a smooth one, as along it.
        let across = if rho > 1e-6 * self.meridian.finest() {
            (out / rho).abs()
        } else {
            long
        };
        let bend = long.max(across);
        let s = (6.0 * self.sag / bend).sqrt().min(self.turn / long);
        if self.longest > 0.0 {
            s.min(self.longest)
        } else {
            s
        }
    }

    /// Rings from `lo` to `hi`: where each is along the meridian, how far
    /// its points stand apart, and how many there are.
    fn rings(&self, (lo, hi): (f64, f64)) -> Vec<(f64, f64, usize)> {
        let (first, last) = self.meridian.poles();
        let mut out = Vec::new();
        let mut v = lo;
        loop {
            let (rho, _) = self.meridian.at(v);
            let s = self.at(v);
            let pole = Some(v) == first || Some(v) == last;
            let count = if pole {
                1
            } else {
                // The normal turns by its part off the axis, once round.
                let (out, _) = self.meridian.normal(v);
                let round = (rho / s).max(out.abs() / self.turn);
                ((TAU * round).ceil() as usize).max(6)
            };
            out.push((v, s, count));
            if v >= hi || out.len() > MAX_INSIDE {
                return out;
            }
            let (dr, dz) = self.meridian.rate(v);
            // Rows of equal-sided facets lie √3/2 of a side apart.
            let step = 0.75_f64.sqrt() * s / dr.hypot(dz);
            // The ring ahead may want its points nearer: half way there says.
            let ahead = (v + 0.5 * step).min(hi);
            let (dr, dz) = self.meridian.rate(ahead);
            let step = step.min(0.75_f64.sqrt() * self.at(ahead) / dr.hypot(dz));
            v = (v + step).min(hi);
        }
    }
}

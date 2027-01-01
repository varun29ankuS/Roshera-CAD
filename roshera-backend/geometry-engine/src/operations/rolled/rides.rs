//! Where the ball leaves a face beside the rim and rolls along an edge of it: a hole in the
//! face, or the root of a post on it, nearer to the rim than its foot would be.

use std::collections::HashSet;

use super::course::{goes, End};
use super::path::{missing, wrong, Path, Size};
use super::wall::Off;
use crate::math::Point3;
use crate::operations::edge_classification::find_adjacent_faces;
use crate::operations::OperationResult;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::BallSection;

/// Where the ball rolls along an edge of a face beside the rim, not on the face: a hole or
/// the root of a post is nearer to the rim there than its foot would be.
#[derive(Clone, Copy)]
pub(super) struct Ride {
    pub edge: EdgeId,
    /// The face it leaves, and the one across the edge.
    pub face: FaceId,
    pub beyond: FaceId,
    /// The places it goes over to the edge and back, and where on the edge that is.
    pub span: [f64; 2],
    pub on_edge: [f64; 2],
}

impl Path<'_> {
    /// How far inside `face` the point `foot` is of it at its edge `edge`, which has it on
    /// the left, seen from outside, gone `forward`, where on the edge it is nearest, and how far from that. `None`
    /// past the edge's ends, where another edge is nearer or it is as deep inside that.
    pub(super) fn inside(
        &self,
        face: FaceId,
        (edge, forward): (EdgeId, bool),
        foot: Point3,
    ) -> OperationResult<Option<(f64, f64, f64)>> {
        let curve = self.curve_of(edge)?;
        let e = self
            .model
            .edges
            .get(edge)
            .ok_or_else(|| missing("an edge"))?;
        let (t, near) = curve.closest_point(&foot, self.tol)?;
        let t = e.curve_to_edge_parameter(t);
        const END: f64 = 1e-9;
        if !e.is_loop() && !(END..=1.0 - END).contains(&t) {
            return Ok(None);
        }
        let way = e.tangent_at(t, &self.model.curves)?;
        let [mut wall, _] = self.walls([face; 2])?;
        let out = wall.off(near).ok_or_else(|| missing("a normal"))?.1;
        let inward = out.cross(&way).normalize()? * if forward { 1.0 } else { -1.0 };
        Ok(Some(((foot - near).dot(&inward), t, foot.distance(&near))))
    }

    /// Where a foot comes over an edge of its face that does not end at the rim.
    pub(super) fn find_rides(&mut self) -> OperationResult<()> {
        const LOOKS: usize = 48;
        if !matches!(self.size, Size::Ball(_)) {
            return Ok(());
        }
        let rim: HashSet<EdgeId> = self.links.iter().map(|l| l.edge).collect();
        let ends_here = self.crossings.iter().flatten().map(|c| c.over);
        let mut ends_here: HashSet<EdgeId> = ends_here.collect();
        for (_, end) in self.ends.iter().flatten() {
            if let End::Cut { over, .. } | End::Trim { over, .. } = end {
                ends_here.extend(over);
            }
        }
        ends_here.extend(self.overs.iter().flatten().map(|o| o.edge));
        let looks = LOOKS * self.links.len();
        let step = 1.0 / LOOKS as f64;
        let sections = (0..=looks)
            .map(|i| {
                let place = i as f64 * step;
                self.section([self.face_at(0, place), self.face_at(1, place)], place)
            })
            .collect::<OperationResult<Vec<_>>>()?;
        let mut found = [Vec::new(), Vec::new()];
        for k in [0, 1] {
            for face in self.faces_on(k) {
                let Some(f) = self.model.faces.get(face) else {
                    continue;
                };
                let out = f.orientation.is_forward();
                let loops = f.all_loops().into_iter();
                let loops = loops.filter_map(|l| self.model.loops.get(l));
                let edges = loops.flat_map(|l| l.edges.iter().zip(&l.orientations));
                let (own, edges): (Vec<_>, Vec<(EdgeId, bool)>) = edges
                    .map(|(&e, &forward)| (e, forward == out))
                    .partition(|(e, _)| rim.contains(e));
                // The face's own seams, which it goes along both ways, bound nothing.
                let both = |e: EdgeId| edges.iter().filter(|(f, _)| *f == e).count() > 1;
                let edges: Vec<(EdgeId, bool)> =
                    edges.iter().copied().filter(|(e, _)| !both(*e)).collect();
                let corners = edges.iter().filter_map(|(e, _)| self.model.edges.get(*e));
                let corners: HashSet<_> = corners
                    .flat_map(|e| [e.start_vertex, e.end_vertex])
                    .collect();
                let corners = corners.into_iter().filter_map(|v| {
                    let v = self.model.vertices.get(v)?;
                    Some(v.point())
                });
                let corners: Vec<Point3> = corners.collect();
                // By the section, the edge its foot is nearest to, and how deep inside.
                let nearest = |s: &BallSection| -> OperationResult<Option<(EdgeId, f64)>> {
                    let mut best: Option<(EdgeId, f64, f64)> = None;
                    if self.face_at(k, s.at) == face {
                        for &side in &edges {
                            if let Some((deep, _, far)) = self.inside(face, side, s.feet[k])? {
                                if best.is_none_or(|b| far < b.2) {
                                    best = Some((side.0, deep, far));
                                }
                            }
                        }
                    }
                    // Nearer to a corner than to any edge it is past that corner: an edge
                    // farther off, which has it on its other side, does not tell.
                    let past = |far: f64| {
                        let mut corners = corners.iter();
                        corners.any(|c| c.distance(&s.feet[k]) < far - self.tol.distance())
                    };
                    let best = best.filter(|(_, _, far)| !past(*far));
                    // So is one that is farther off than the rim: the foot is outside of
                    // the face only as seen from across it.
                    if let Some((_, _, far)) = best.filter(|(_, deep, _)| *deep < 0.0) {
                        for &side in &own {
                            let rim = self.inside(face, side, s.feet[k])?;
                            if rim.is_some_and(|(_, _, by)| by < far - self.tol.distance()) {
                                return Ok(None);
                            }
                        }
                    }
                    Ok(best.map(|(edge, deep, _)| (edge, deep)))
                };
                let nearest = sections
                    .iter()
                    .map(nearest)
                    .collect::<OperationResult<Vec<_>>>()?;
                for &(edge, forward) in edges.iter().filter(|(e, _)| !ends_here.contains(e)) {
                    let side = (edge, forward);
                    let deep = |i: usize| match nearest[i] {
                        Some((e, deep)) if e == edge => deep,
                        _ => f64::INFINITY,
                    };
                    let at = |place: f64| -> OperationResult<(f64, f64)> {
                        let faces = [self.face_at(0, place), self.face_at(1, place)];
                        let foot = self.section(faces, place)?.feet[k];
                        let found = self.inside(face, side, foot)?;
                        Ok(found.map_or((f64::INFINITY, 0.0), |(deep, t, _)| (deep, t)))
                    };
                    // Where it is over the edge, or nearest to it, among those looked at.
                    let mut i = 0;
                    while i <= looks {
                        let lowest = i > 0
                            && i < looks
                            && deep(i).is_finite()
                            && deep(i) <= deep(i - 1)
                            && deep(i) < deep(i + 1);
                        let over = deep(i) < 0.0;
                        if !over && !lowest {
                            i += 1;
                            continue;
                        }
                        let first = i;
                        while over && i < looks && deep(i + 1) < 0.0 {
                            i += 1;
                        }
                        let last = i;
                        i += 1;
                        if first == 0 || last == looks {
                            return Err(wrong(format!(
                                "it is too large: at its end it is over edge {edge} beside it"
                            )));
                        }
                        let around = [(first - 1) as f64 * step, (last + 1) as f64 * step];
                        let mut inner = [first as f64 * step, last as f64 * step];
                        if !over {
                            // It may be over between two that were looked at.
                            let [mut low, mut high] = around;
                            for _ in 0..60 {
                                let third = (high - low) / 3.0;
                                if at(low + third)?.0 < at(high - third)?.0 {
                                    high -= third;
                                } else {
                                    low += third;
                                }
                            }
                            let nearest = 0.5 * (low + high);
                            if at(nearest)?.0 >= -self.tol.distance() {
                                continue;
                            }
                            inner = [nearest; 2];
                        }
                        let mut span = [0.0; 2];
                        for j in [0, 1] {
                            let (mut inside, mut past) = (around[j], inner[j]);
                            for _ in 0..80 {
                                let middle = 0.5 * (inside + past);
                                if at(middle)?.0 < 0.0 {
                                    past = middle;
                                } else {
                                    inside = middle;
                                }
                            }
                            span[j] = 0.5 * (inside + past);
                        }
                        let outer = self.model.loops.get(f.outer_loop);
                        if outer.is_some_and(|l| l.edges.contains(&edge)) {
                            return Err(wrong(format!(
                                "it is too large: it would run over edge {edge} of face {face}"
                            )));
                        }
                        let on_edge = [at(span[0])?.1, at(span[1])?.1];
                        let faces = find_adjacent_faces(self.model, edge);
                        let beyond = faces.iter().copied().find(|f| *f != face);
                        found[k].push(Ride {
                            edge,
                            face,
                            beyond: beyond
                                .ok_or_else(|| wrong("an edge beside it has one face"))?,
                            span,
                            on_edge,
                        });
                    }
                }
            }
            found[k].sort_by(|a: &Ride, b: &Ride| a.span[0].total_cmp(&b.span[0]));
        }
        self.rides = found;
        self.rides_go_alone()
    }

    /// Whether each ride is by itself, with the foot on the other side on one face, and
    /// whether the ball clears the face across the edge all along.
    fn rides_go_alone(&self) -> OperationResult<()> {
        const LOOKS: usize = 16;
        let crossed = self.crossings.iter().flatten().map(|c| c.at);
        let over = self.overs.iter().flatten().flat_map(|o| o.span);
        let crossed: Vec<f64> = crossed.chain(over).collect();
        let mut spans: Vec<[f64; 2]> = self.rides.iter().flatten().map(|r| r.span).collect();
        spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let apart = spans.windows(2).all(|w| w[0][1] < w[1][0]);
        let clear = |s: &[f64; 2]| !crossed.iter().any(|at| s[0] <= *at && *at <= s[1]);
        if !apart || !spans.iter().all(clear) {
            return Err(wrong("two edges beside it are in its way at one place"));
        }
        for k in [0, 1] {
            for ride in &self.rides[k] {
                let left = |face: FaceId| -> OperationResult<(FaceId, bool)> {
                    let goes = goes(self.model, face, ride.edge);
                    let f = self.model.faces.get(face);
                    let (Some(goes), Some(f)) = (goes, f) else {
                        return Err(missing("a face"));
                    };
                    Ok((face, goes == f.orientation.is_forward()))
                };
                let faces = [left(ride.face)?, left(ride.beyond)?];
                let edge = self.model.edges.get(ride.edge);
                let edge = edge.ok_or_else(|| missing("an edge"))?;
                let curve = self.curve_of(ride.edge)?;
                for i in 1..LOOKS {
                    let f = i as f64 / LOOKS as f64;
                    let place = ride.span[0] + (ride.span[1] - ride.span[0]) * f;
                    let supports = [self.support(0, place), self.support(1, place)];
                    let ball = self.resting(supports, place)?;
                    let foot = ball.feet[k];
                    let t = edge.curve_to_edge_parameter(curve.closest_point(&foot, self.tol)?.0);
                    let way = edge.tangent_at(t, &self.model.curves)?;
                    for (face, forward) in faces {
                        let [mut wall, _] = self.walls([face; 2])?;
                        let out = wall.off(foot).ok_or_else(|| missing("a normal"))?.1;
                        let inward = out.cross(&way) * if forward { 1.0 } else { -1.0 };
                        if inward.dot(&(ball.centre - foot)) > self.tol.distance() {
                            return Err(wrong(format!(
                                "it is too large: past edge {} it would cut into face {face}",
                                ride.edge
                            )));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

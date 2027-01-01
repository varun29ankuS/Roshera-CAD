//! A blend whose foot goes over the seam of the face it is on, and comes back.
//!
//! A closed surface begins and ends at its seam, and the boundary of a face all round it goes
//! along the seam there and back. Nothing is there but where the surface is counted from, and
//! the ball does not see it: what is left of the seam ends at the blend on both sides, and the
//! boundary goes round the blend the one way as it comes, and the other way as it goes back.

use super::course::End;
use super::join::Chain;
use super::path::{missing, wrong, Path};
use crate::operations::OperationResult;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::BallSection;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;

/// Where the foot goes over the seam `edge` of its face, and where it comes back.
#[derive(Clone, Copy, Debug)]
pub(super) struct Through {
    pub edge: EdgeId,
    pub face: FaceId,
    /// By the place on the rim, and on the seam.
    pub places: [f64; 2],
    pub on_edge: [f64; 2],
}

impl Path<'_> {
    /// Finds where the feet go over seams that do not end at the rim.
    pub(super) fn find_throughs(&mut self) -> OperationResult<()> {
        const LOOKS: usize = 48;
        let mut found = [Vec::new(), Vec::new()];
        let mut sections: Vec<BallSection> = Vec::new();
        for (k, found) in found.iter_mut().enumerate() {
            for face in self.faces_on(k) {
                let loops = self.model.faces.get(face).map(|f| f.all_loops());
                let loops = loops.unwrap_or_default().into_iter();
                let loops = loops.filter_map(|l| self.model.loops.get(l));
                let edges: Vec<EdgeId> = loops.flat_map(|l| l.edges.iter().copied()).collect();
                for (i, &edge) in edges.iter().enumerate() {
                    if !edges[..i].contains(&edge) || self.comes_to_rim(edge) {
                        continue;
                    }
                    if sections.is_empty() {
                        let place = |i: usize| i as f64 / LOOKS as f64;
                        sections = (0..=LOOKS * self.links.len())
                            .map(|i| self.section_at(place(i)))
                            .collect::<OperationResult<_>>()?;
                    }
                    found.extend(self.over_seam(face, edge, k, &sections)?);
                }
            }
            if found.len() > 1 {
                return Err(wrong("it would cross two seams beside it"));
            }
        }
        self.throughs = found;
        Ok(())
    }

    /// Whether `edge` ends at the rim, where the blend cuts it off.
    fn comes_to_rim(&self, edge: EdgeId) -> bool {
        let ends = self.ends.iter().flatten().flat_map(|(_, end)| match end {
            End::Cut { over, .. } | End::Trim { over, .. } => &over[..],
            End::Vanishes => &[],
        });
        let over = self.crossings.iter().flatten().map(|c| &c.over);
        over.chain(ends).any(|e| *e == edge)
    }

    /// Where the feet on side `k` go over `seam` of `face`, which does not end at the rim.
    fn over_seam(
        &self,
        face: FaceId,
        seam: EdgeId,
        k: usize,
        sections: &[BallSection],
    ) -> OperationResult<Option<Through>> {
        let on = |at: f64, s: &BallSection| -> OperationResult<Option<(f64, f64, f64)>> {
            if self.face_at(k, at) != face {
                return Ok(None);
            }
            self.inside(face, (seam, true), s.feet[k])
        };
        let mut over: Vec<(f64, f64)> = Vec::new();
        let mut last = None;
        for s in sections {
            let here = on(s.at, s)?.map(|(deep, _, far)| (s, deep, far));
            if let (Some((p, was, near)), Some((q, is, far))) = (last, here) {
                let (p, q): (&BallSection, &BallSection) = (p, q);
                let (was, is, near): (f64, f64, f64) = (was, is, near);
                // Round the other side of the face the side of it changes far from it.
                let beside = near.min(far) <= p.feet[k].distance(&q.feet[k]);
                if (was < 0.0) != (is < 0.0) && beside {
                    let (mut low, mut high) = (p.at, q.at);
                    let mut t = None;
                    for _ in 0..80 {
                        let middle = 0.5 * (low + high);
                        let found = on(middle, &self.section_at(middle)?)?;
                        let Some((deep, at, _)) = found else {
                            return Err(crossed(seam));
                        };
                        t = Some(at);
                        if (deep < 0.0) == (was < 0.0) {
                            low = middle;
                        } else {
                            high = middle;
                        }
                    }
                    over.push((0.5 * (low + high), t.ok_or_else(|| crossed(seam))?));
                }
            }
            last = here;
        }
        // All round one hole of the face, which the seam comes to twice.
        let alone = self.ends.is_none() && self.faces_on(k) == [face] && self.overs[k].is_empty();
        match over[..] {
            [] => Ok(None),
            [(a, s), (b, t)] if alone && s != t => Ok(Some(Through {
                edge: seam,
                face,
                places: [a, b],
                on_edge: [s, t],
            })),
            _ => Err(crossed(seam)),
        }
    }
}

fn crossed(seam: EdgeId) -> crate::operations::OperationError {
    wrong(format!("it would cross the seam {seam} beside it"))
}

/// Leads the boundary of the face of `through` round the blend, one of whose sides is a hole
/// of it by now, with a corner at each of `at`.
pub(super) fn led_round(
    model: &mut BRepModel,
    through: &Through,
    at: [VertexId; 2],
) -> OperationResult<()> {
    let gone = || missing("a seam beside it");
    let seam = model.edges.get(through.edge).ok_or_else(gone)?.clone();
    let turned = through.on_edge[0] > through.on_edge[1];
    let ([low, high], [one, other]) = if turned {
        let ([s, t], [a, b]) = (through.on_edge, at);
        ([t, s], [b, a])
    } else {
        (through.on_edge, at)
    };
    if !(low > 0.0 && high < 1.0) {
        return Err(wrong("it comes to a seam beside it at the seam's end"));
    }
    let (mut before, rest) = seam.split_at(low);
    let (_, mut after) = rest.split_at((high - low) / (1.0 - low));
    before.end_vertex = one;
    after.start_vertex = other;
    let (before, after) = (model.edges.add(before), model.edges.add(after));

    let face = model.faces.get(through.face).ok_or_else(gone)?;
    let start_of = |&(e, forward): &(EdgeId, bool)| {
        let e = model.edges.get(e)?;
        Some(if forward {
            e.start_vertex
        } else {
            e.end_vertex
        })
    };
    let around = |l: u32| -> Option<Chain> {
        let l = model.loops.get(l)?;
        let edges = l.edges.iter().copied();
        Some(edges.zip(l.orientations.iter().copied()).collect())
    };
    let mut hole = None;
    for &l in &face.inner_loops {
        let mut all = around(l).ok_or_else(gone)?;
        if let Some(i) = all.iter().position(|e| start_of(e) == Some(one)) {
            all.rotate_left(i);
            hole = Some((l, all));
        }
    }
    let (hole, mut there) = hole.ok_or_else(gone)?;
    let half = there.iter().position(|e| start_of(e) == Some(other));
    let back = there.split_off(half.ok_or_else(gone)?);
    let holds = |l: &u32| {
        let l = model.loops.get(*l);
        l.is_some_and(|l| l.edges.contains(&through.edge))
    };
    let on = face.all_loops().into_iter().find(holds).ok_or_else(gone)?;
    let mut all = Chain::new();
    for (edge, forward) in around(on).ok_or_else(gone)? {
        if edge != through.edge {
            all.push((edge, forward));
        } else if forward {
            all.push((before, true));
            all.extend(&there);
            all.push((after, true));
        } else {
            all.push((after, false));
            all.extend(&back);
            all.push((before, false));
        }
    }
    let l = model.loops.get_mut(on).ok_or_else(gone)?;
    (l.edges, l.orientations) = all.into_iter().unzip();
    l.invalidate_cache();
    let face = model.faces.get_mut(through.face).ok_or_else(gone)?;
    face.inner_loops.retain(|l| *l != hole);
    model.edges.remove(through.edge);
    Ok(())
}

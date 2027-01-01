//! Fillets meeting at a vertex where convex and concave edges meet.
//!
//! At such a vertex the fillets have to be made in an order, and the order
//! shows. Rounding the convex edges first and then rolling a ball of the concave
//! radius in the open side gives one shape (`Hollow`); filling the concave edges
//! first and then rolling a ball of the convex radius inside the material gives
//! the other (`Raised`). Reflecting space and swapping solid for void turns one
//! into the other, so there is one construction, run on flipped normals for
//! `Raised`.
//!
//! What it builds: the cylinders of the edges made first run on past the vertex;
//! over them go the surfaces swept by the ball (tori, or rational canal patches)
//! and, where the ball comes to rest on three supports, a piece of the ball
//! itself. Every new join is tangent.
//!
//! Where every edge at a vertex is of one kind and has one radius, the ball only
//! comes to rest: see [`balls`].
//!
//! `fillet.rs` asks for a [`CornerPlan`] of each such vertex before touching the
//! model, trims the ordinary fillets to it, and calls [`CornerPlan::build`] once
//! they are in. A corner outside what is proved is refused with the reason.

mod balls;
mod bent;
mod close;
mod crossed;
mod cut_end;
pub(super) mod joint;
mod narrower;
mod order;
mod pair;
mod patch;
mod rig;
mod rims;
mod roll;
mod stepped;
mod swallowed;
mod too_big;

pub(super) use joint::leaving;
pub(super) use narrower::too_narrow;
pub(super) use order::{uprights, Upright};
pub(crate) use pair::Blend;
pub(super) use patch::{pipe, ArcBasis, Trig};
pub(crate) use too_big::Swallowed;

use super::blend_graph::{BlendGraph, BlendVertexKind};
use super::diagnostics::{BlendFailure, VertexBlendUnsupportedReason};
use super::edge_classification::find_adjacent_faces;
use super::feasibility::validate_radius_against_curvature;
use super::fillet_clearance::hole_under;
use super::spine_solver::NEAR_FLUSH;
use super::OperationError;
use crate::math::{Point3, Vector3};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Cone;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Which of the two shapes a corner of convex and concave edges takes.
///
/// It matters only where at least two edges of each kind meet. Where one kind
/// has a single edge there, that edge is filleted first and the others run over
/// it, whichever shape is asked for: the other order has nowhere to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MixedCornerShape {
    /// The convex edges are rounded first and the concave fillets run over
    /// them, leaving a dish. The default.
    #[default]
    Hollow,
    /// The concave edges are filled first and the convex fillets run over them,
    /// leaving a dome.
    Raised,
    /// Such a corner is refused (or skipped, when rounding what can be rounded).
    /// What every fillet recorded before the choice existed did, so what a
    /// recorded event without the choice replays as.
    Refuse,
}

impl MixedCornerShape {
    /// The name used in requests and in the recorded event.
    pub fn name(self) -> &'static str {
        match self {
            Self::Hollow => "hollow",
            Self::Raised => "raised",
            Self::Refuse => "refuse",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Hollow, Self::Raised, Self::Refuse]
            .into_iter()
            .find(|s| s.name() == name)
    }
}

/// Why a corner cannot be made, said of the corner ("there").
#[derive(Debug, Clone)]
pub(crate) struct Unmade(String);

impl Unmade {
    fn new(why: impl Into<String>) -> Self {
        Self(why.into())
    }

    pub(crate) fn reason(self) -> String {
        self.0
    }
}

/// What the corners at the ends of an edge take of it.
#[derive(Debug, Clone, Copy, Default)]
struct Take {
    need: f64,
    /// The size asked for, and how much more one larger by one would take.
    size: f64,
    slope: f64,
}

impl Take {
    fn and(self, other: Self) -> Self {
        Self {
            need: self.need + other.need,
            size: self.size.max(other.size),
            slope: self.slope + other.slope,
        }
    }

    /// Said of an edge `len` long that has less than it takes.
    fn no_room(self, edge: EdgeId, len: f64) -> String {
        let Self { need, size, slope } = self;
        let over = if slope > 0.0 {
            (need - len) / slope
        } else {
            size
        };
        let fits = (size - over).max(0.0);
        format!(
            "the blends at the ends of edge {edge} need {need:.4} of it and it is {len:.4} long: \
             the largest size that fits is just under {fits:.4}"
        )
    }
}

/// A corner that can be made, worked out before the model is touched.
pub(crate) struct CornerPlan {
    pub(crate) vertex: VertexId,
    ring: rig::Ring,
    rig: roll::Rig,
    runs: Vec<roll::Run>,
    /// The surface of each stretch of each run.
    patches: Vec<Vec<patch::Patch>>,
    /// +1 where the open side is the outside, -1 for `Raised`.
    side: f64,
    /// Where each ring edge's cylinder stops on the faces beside it: on the face
    /// before the edge, on the face after it.
    stops: Vec<[Vector3; 2]>,
}

impl CornerPlan {
    /// How far from the vertex the ordinary fillet of each edge stops.
    fn setbacks(&self) -> impl Iterator<Item = (EdgeId, f64)> + '_ {
        self.ring.edges.iter().enumerate().map(|(i, &e)| {
            let d = self.ring.dir[i];
            (e, self.stops[i][0].dot(&d).max(self.stops[i][1].dot(&d)))
        })
    }

    /// A face with a hole where the corner lies on it.
    fn hole(&self, model: &BRepModel) -> Option<FaceId> {
        (0..self.ring.len()).find_map(|f| {
            let own = [self.ring.edges[f], self.ring.edges[self.rig.after(f)]];
            let outline: Vec<Point3> = self
                .outline(f)
                .into_iter()
                .map(|p| p + self.ring.at)
                .collect();
            hole_under(model, self.ring.faces[f], &own, &outline).then_some(self.ring.faces[f])
        })
    }

    /// What the corner takes of ring face `f`, up to where the strips beside it
    /// begin: a polygon that covers it.
    fn outline(&self, f: usize) -> Vec<Vector3> {
        /// Chords the ball's track over one stretch is looked at in.
        const CHORDS: usize = 32;
        let g = self.rig.after(f);
        let (from, to) = (self.stops[f][1], self.stops[g][0]);
        let foot = |i: usize, p: Vector3| self.rig.dir[i] * p.dot(&self.rig.dir[i]);
        let mut tracks: Vec<Vec<Vector3>> = Vec::new();
        for s in self.runs.iter().flat_map(|r| &r.stretches) {
            let flat = roll::Support::Flat(f);
            if s.a != flat && s.b != flat {
                continue;
            }
            let at = |k: usize| {
                let t = s.from + (s.to - s.from) * k as f64 / (2 * CHORDS) as f64;
                s.centre.at(t).map(|c| self.rig.contact(flat, c))
            };
            let on: Vec<Vector3> = (0..=2 * CHORDS).filter_map(at).collect();
            // How far the track bulges past its chords, taken twice.
            let bulge = on
                .windows(3)
                .step_by(2)
                .map(|w| (w[1] - (w[0] + w[2]) * 0.5).magnitude())
                .fold(0.0, f64::max);
            let out = |p: Vector3| p * (1.0 + 2.0 * bulge / p.magnitude().max(bulge));
            tracks.push(on.into_iter().step_by(2).map(out).collect());
        }
        let mut outline = vec![Vector3::ZERO, foot(f, from), from];
        let mut here = from;
        while !tracks.is_empty() {
            let gap = |t: &[Vector3]| {
                let ends = [t.first(), t.last()];
                ends.map(|p| p.map_or(f64::INFINITY, |p| (*p - here).magnitude()))
            };
            let mut next = (0, f64::INFINITY, false);
            for (i, t) in tracks.iter().enumerate() {
                let [start, end] = gap(t);
                if start.min(end) < next.1 {
                    next = (i, start.min(end), end < start);
                }
            }
            let mut track = tracks.swap_remove(next.0);
            if next.2 {
                track.reverse();
            }
            here = track.last().copied().unwrap_or(here);
            outline.extend(track);
        }
        outline.extend([to, foot(g, to)]);
        outline
    }
}

/// Every corner of the selection where convex and concave edges meet, or where
/// two blended edges meet a sharp one: how it will be made, or why it cannot be.
/// And every joint, where two run on into one another, and every round corner
/// the ball is too big to follow.
#[derive(Default)]
pub(crate) struct Corners {
    pub(crate) plans: Vec<CornerPlan>,
    pub(crate) balls: Vec<balls::BallCorner>,
    pub(crate) pairs: Vec<pair::PairPlan>,
    pub(crate) bent: Vec<bent::BentPair>,
    pub(crate) ends: Vec<crossed::End>,
    pub(crate) joints: Vec<joint::Joint>,
    pub(crate) swallowed: Vec<Swallowed>,
    pub(crate) unmade: BTreeMap<VertexId, Unmade>,
    /// Those of the unmade that smaller blends would leave room for.
    crowded: HashSet<VertexId>,
}

impl Corners {
    /// `radius_of` gives a selected edge's radius when it is one number, `radius_at`
    /// the one it has at one of its ends, when it comes there without a slope; the
    /// corners in `left_open` are the caller's to finish later.
    pub(crate) fn plan(
        model: &BRepModel,
        solid: SolidId,
        edges: &[EdgeId],
        radius_of: &dyn Fn(EdgeId) -> Option<f64>,
        radius_at: &dyn Fn(EdgeId, VertexId) -> Option<f64>,
        left_open: &[VertexId],
        shape: MixedCornerShape,
    ) -> Self {
        let mut out = Self::default();
        if shape == MixedCornerShape::Refuse || edges.is_empty() {
            return out;
        }
        let mut met: BTreeMap<VertexId, HashMap<EdgeId, f64>> = BTreeMap::new();
        let mut varies: HashSet<VertexId> = HashSet::new();
        for &e in edges {
            let Some(edge) = model.edges.get(e) else {
                continue;
            };
            for v in [edge.start_vertex, edge.end_vertex] {
                let r = radius_of(e);
                if r.is_none() {
                    varies.insert(v);
                }
                met.entry(v).or_default().insert(e, r.unwrap_or(0.0));
            }
        }
        let round = |e: EdgeId| radius_of(e).map(Blend::Round);
        // One edge alone has only its ends.
        if edges.len() > 1 {
            out.add_swallowed(model, solid, edges, radius_of, left_open);
        }
        let open = met.iter().filter(|(v, _)| !left_open.contains(v));
        let open = open.map(|(&v, chosen)| (v, chosen.keys().copied().collect()));
        out.add_bent(model, solid, open, &|e, v| {
            radius_at(e, v).map(Blend::Round)
        });
        let held: HashSet<VertexId> = out.vertices().chain(out.unmade.keys().copied()).collect();
        let ends = met
            .iter()
            .filter(|(v, _)| !left_open.contains(v) && !held.contains(v));
        out.add_joints(
            model,
            solid,
            ends.map(|(&v, chosen)| (v, chosen.keys().copied().collect())),
            &|e, v| radius_at(e, v).map(Blend::Round),
        );
        for (vertex, chosen) in met {
            if chosen.len() < 2
                || left_open.contains(&vertex)
                || held.contains(&vertex)
                || out.has(vertex)
            {
                continue;
            }
            let ring = match rig::read(model, solid, vertex) {
                Ok(ring) => ring,
                // Not a corner this module knows; the ordinary checks speak.
                Err(_) => continue,
            };
            if chosen.values().any(|&r| r < 0.0) {
                continue;
            }
            if out.add_pair(model, &ring, &round, &|e| chosen.contains_key(&e)) {
                continue;
            }
            let kinds: HashSet<bool> = (0..ring.len())
                .filter(|&i| chosen.contains_key(&ring.edges[i]))
                .map(|i| ring.convex[i])
                .collect();
            // Edges of one kind alone are the ordinary corners' business, but
            // three of them are a corner only where nothing else meets.
            let both = ring.convex.contains(&true) && ring.convex.contains(&false);
            if kinds.len() < 2 && !(both && chosen.len() > 2) {
                match balls::BallCorner::of(model, ring, &chosen) {
                    None => {}
                    Some(Ok(b)) => out.balls.push(b),
                    Some(Err(why)) => drop(out.unmade.insert(vertex, why)),
                }
                continue;
            }
            let plan = if varies.contains(&vertex) {
                Err(Unmade::new(
                    "a radius that changes along its edge cannot be carried through such a corner",
                ))
            } else {
                plan_one(ring, &chosen, shape)
            };
            let plan = plan.and_then(|p| match p.hole(model) {
                Some(face) => Err(Unmade::new(format!(
                    "the corner would run over a hole in face {face}"
                ))),
                None => Ok(p),
            });
            match plan {
                Ok(p) => out.plans.push(p),
                Err(why) => {
                    out.unmade.insert(vertex, why);
                }
            }
        }
        out.give_up_crowded_ends(model);
        out
    }

    /// Plans every round corner of `edges` that a ball of its radius is too big
    /// to follow.
    fn add_swallowed(
        &mut self,
        model: &BRepModel,
        solid: SolidId,
        edges: &[EdgeId],
        radius_of: &dyn Fn(EdgeId) -> Option<f64>,
        left_open: &[VertexId],
    ) {
        for &e in edges {
            // How round a cone is changes along it: the corner itself is asked.
            let cone = || {
                find_adjacent_faces(model, e).into_iter().any(|f| {
                    let on = model.faces.get(f).map(|f| f.surface_id);
                    let on = on.and_then(|s| model.surfaces.get(s));
                    on.is_some_and(|s| s.as_any().is::<Cone>())
                })
            };
            let too_big = radius_of(e).is_some_and(|r| {
                !model.edges.get(e).is_some_and(|e| e.is_loop())
                    && (validate_radius_against_curvature(model, &[e], r).is_err() || cone())
            });
            if !too_big {
                continue;
            }
            let plan = Swallowed::of(model, solid, edges, e, radius_of);
            self.keep_swallowed(model, e, plan, left_open);
        }
        let near = model.tolerance.distance();
        let made = &self.swallowed;
        let crossed = made.iter().enumerate().find_map(|(i, a)| {
            let b = made[..i]
                .iter()
                .find(|b| !(a.clears(b, near) && b.clears(a, near)))?;
            Some((a.edge(), b.edge(), a.vertices()[0]))
        });
        if let Some((a, b, vertex)) = crossed {
            let why = format!(
                "the rounds that run on across edges {a} and {b} would leave nothing of the \
                 earlier round between them"
            );
            self.unmade.insert(vertex, Unmade::new(why));
        }
    }

    /// Takes up the plan for the round corner `edge`, if there is one.
    fn keep_swallowed(
        &mut self,
        model: &BRepModel,
        edge: EdgeId,
        plan: Option<Result<Swallowed, Unmade>>,
        left_open: &[VertexId],
    ) {
        match plan {
            None => {}
            Some(Ok(p)) if p.vertices().iter().any(|v| left_open.contains(v)) => {}
            Some(Ok(p)) => self.swallowed.push(p),
            Some(Err(why)) => {
                if let Some(e) = model.edges.get(edge) {
                    self.unmade.insert(e.start_vertex, why);
                }
            }
        }
    }

    /// Whether the ball of one radius goes past `vertex` without a corner that
    /// anything has to be made of: where two blends run on into one another, or
    /// end at a round corner it is too big for.
    pub(crate) fn runs_on(&self, vertex: VertexId) -> bool {
        let past = |s: &Swallowed| s.vertices().contains(&vertex);
        self.joints.iter().any(|j| j.vertex() == vertex) || self.swallowed.iter().any(past)
    }

    /// Whether an ordinary round may end square to its edge at `vertex`: another runs
    /// on from there, or what is planned there ends it anew.
    pub(crate) fn ends_square(&self, vertex: VertexId) -> bool {
        self.runs_on(vertex)
            || self.bent.iter().any(|b| b.vertex() == vertex)
            || self.ends.iter().any(|e| e.vertex() == vertex)
    }

    /// The corners of `edges`, all bevelled, where two of them meet a sharp one.
    pub(crate) fn of_pairs(
        model: &BRepModel,
        solid: SolidId,
        edges: &[EdgeId],
        blend: &dyn Fn(EdgeId) -> Option<Blend>,
        left_open: &[VertexId],
    ) -> Self {
        let mut out = Self::default();
        let mut met: BTreeMap<VertexId, Vec<EdgeId>> = BTreeMap::new();
        for &id in edges {
            let Some(e) = model.edges.get(id) else {
                continue;
            };
            for v in [e.start_vertex, e.end_vertex] {
                met.entry(v).or_default().push(id);
            }
        }
        for &e in edges {
            let plan = Swallowed::of_bevel(model, solid, edges, e, blend);
            out.keep_swallowed(model, e, plan, left_open);
        }
        let open = met.iter().filter(|(v, _)| !left_open.contains(v));
        let open = open.map(|(&v, e)| (v, e.clone()));
        out.add_bent(model, solid, open, &|e, _| blend(e));
        let held: HashSet<VertexId> = out.vertices().chain(out.unmade.keys().copied()).collect();
        let ends = met
            .iter()
            .filter(|(v, _)| !left_open.contains(v) && !held.contains(v));
        out.add_joints(model, solid, ends.map(|(&v, e)| (v, e.clone())), &|e, _| {
            blend(e)
        });
        for (vertex, chosen) in met {
            if chosen.len() != 2
                || left_open.contains(&vertex)
                || held.contains(&vertex)
                || out.has(vertex)
            {
                continue;
            }
            if let Ok(ring) = rig::read(model, solid, vertex) {
                out.add_pair(model, &ring, blend, &|e| edges.contains(&e));
            }
        }
        out.give_up_crowded_ends(model);
        out
    }

    /// Plans the rounds on rims of a flat face at a sharp upright beside a round
    /// wall, two that cross or one that ends there, and two at a slight bend, among
    /// `met`: the vertices of a selection with its edges that end there.
    fn add_bent(
        &mut self,
        model: &BRepModel,
        solid: SolidId,
        met: impl Iterator<Item = (VertexId, Vec<EdgeId>)>,
        blend: &dyn Fn(EdgeId, VertexId) -> Option<Blend>,
    ) {
        let held: HashSet<VertexId> = self.vertices().chain(self.unmade.keys().copied()).collect();
        let found: BTreeMap<VertexId, Vec<EdgeId>> = met
            .filter(|(v, edges)| edges.len() < 3 && !held.contains(v))
            .map(|(v, mut edges)| {
                edges.sort_unstable();
                (v, edges)
            })
            .collect();
        let around = joint::Around::read(model, solid, &|v| found.contains_key(&v));
        for (v, edges) in found {
            let made = match edges[..] {
                [a, b] => bent::BentPair::of(model, &around, v, [a, b], blend)
                    .map(|b| b.map(|b| self.bent.push(b))),
                [e] => crossed::End::of(model, solid, &around, v, e, blend)
                    .map(|end| end.map(|end| self.ends.push(end))),
                _ => None,
            };
            if let Some(Err(why)) = made {
                self.unmade.insert(v, why);
            }
        }
    }

    /// Plans every joint among `met`, the vertices of a selection with its edges
    /// that end there.
    fn add_joints(
        &mut self,
        model: &BRepModel,
        solid: SolidId,
        met: impl Iterator<Item = (VertexId, Vec<EdgeId>)>,
        blend: &dyn Fn(EdgeId, VertexId) -> Option<Blend>,
    ) {
        let lined: BTreeMap<VertexId, [EdgeId; 2]> = met
            .filter_map(|(v, mut edges)| {
                edges.sort_unstable();
                Some((v, <[EdgeId; 2]>::try_from(edges).ok()?))
            })
            .filter(|&(v, edges)| joint::in_line(model, v, edges))
            .collect();
        if lined.is_empty() {
            return;
        }
        let around = joint::Around::read(model, solid, &|v| lined.contains_key(&v));
        let made = lined
            .into_iter()
            .filter_map(|(v, edges)| joint::Joint::of(model, &around, v, edges, blend));
        self.joints.extend(made);
    }

    /// Whether the corner is one of two blended edges and a sharp one, now
    /// planned or known to be unmade.
    fn add_pair(
        &mut self,
        model: &BRepModel,
        ring: &rig::Ring,
        blend: &dyn Fn(EdgeId) -> Option<Blend>,
        chosen: &dyn Fn(EdgeId) -> bool,
    ) -> bool {
        match pair::PairPlan::of(ring, blend, chosen).map(|p| p.and_then(|p| p.checked(model))) {
            None => return false,
            Some(Ok(p)) => self.pairs.push(p),
            Some(Err(why)) => drop(self.unmade.insert(ring.vertex, why)),
        }
        true
    }

    /// Gives up the pairs, the balls' and the swallowed corners with an edge that those at
    /// its two ends use up between them.
    fn give_up_crowded_ends(&mut self, model: &BRepModel) {
        let full = |edges: &[EdgeId]| edges.iter().find_map(|&e| self.used_up(model, e));
        let pairs = self.pairs.iter().map(|p| (p.vertex(), full(&p.edges())));
        let swallowed = self
            .swallowed
            .iter()
            .map(|s| (s.vertices()[0], full(&s.lines())));
        let balls = self.balls.iter().map(|b| (b.vertex(), full(b.edges())));
        let bent = self.bent.iter().map(|b| (b.vertex(), full(&b.edges())));
        let ends = self.ends.iter().map(|e| (e.vertex(), full(&e.edges())));
        let crowded: Vec<(VertexId, Unmade)> = pairs
            .chain(swallowed)
            .chain(balls)
            .chain(bent)
            .chain(ends)
            .filter_map(|(v, why)| Some((v, why?)))
            .collect();
        let gone = |v: VertexId| crowded.iter().any(|(at, _)| *at == v);
        self.pairs.retain(|p| !gone(p.vertex()));
        self.balls.retain(|b| !gone(b.vertex()));
        self.bent.retain(|b| !gone(b.vertex()));
        self.ends.retain(|e| !gone(e.vertex()));
        self.swallowed.retain(|s| !gone(s.vertices()[0]));
        self.crowded.extend(crowded.iter().map(|(v, _)| *v));
        self.unmade.extend(crowded);
    }

    /// Why `edge` is too short for the pairs, the balls and the swallowed corners at
    /// its ends.
    fn used_up(&self, model: &BRepModel, edge: EdgeId) -> Option<Unmade> {
        let e = model.edges.get(edge)?;
        let len = e.compute_arc_length(&model.curves, model.tolerance).ok()?;
        let taken = [e.start_vertex, e.end_vertex].map(|v| {
            let pair = self.pairs.iter().find(|p| p.vertex() == v);
            let pair = pair.and_then(|p| p.takes(edge));
            let swallowed = || self.swallowed.iter().find_map(|s| s.takes(v, edge));
            let ball = || {
                let b = self.balls.iter().find(|b| b.vertex() == v)?;
                b.takes(edge)
            };
            let bent = || {
                let b = self.bent.iter().find(|b| b.vertex() == v)?;
                b.takes(edge)
            };
            let pair = pair.or_else(swallowed).or_else(ball);
            let end = || {
                let e = self.ends.iter().find(|e| e.vertex() == v)?;
                e.takes(edge)
            };
            pair.or_else(bent).or_else(end).unwrap_or_default()
        });
        let taken = taken[0].and(taken[1]);
        let full = taken.need >= len - model.tolerance.distance();
        full.then(|| Unmade::new(taken.no_room(edge, len)))
    }

    /// Gives up the corners with an edge that the corners at its two ends, of any
    /// sort, use up between them.
    pub(crate) fn give_up_crowded(&mut self, model: &BRepModel, graph: &BlendGraph) {
        let full = |e: &EdgeId| {
            let Some(b) = graph.edges.get(e) else {
                return false;
            };
            let taken = b.start_setback.unwrap_or(0.0) + b.end_setback.unwrap_or(0.0);
            model
                .edges
                .get(*e)
                .and_then(|e| e.compute_arc_length(&model.curves, model.tolerance).ok())
                .map_or(true, |len| taken >= len - model.tolerance.distance())
        };
        for p in std::mem::take(&mut self.plans) {
            match p.ring.edges.iter().find(|e| full(e)) {
                None => self.plans.push(p),
                Some(e) => {
                    let why = format!(
                        "the corners at the ends of edge {e} need all of it: it is too short for \
                         these radii"
                    );
                    self.crowded.insert(p.vertex);
                    self.unmade.insert(p.vertex, Unmade::new(why));
                }
            }
        }
    }

    /// Whether what [`Self::refusal`] names is only a matter of size.
    pub(crate) fn wants_room(&self) -> bool {
        let first = self.unmade.keys().next();
        first.is_some_and(|v| self.crowded.contains(v))
    }

    /// How much of `edge` the corner planned at `vertex` takes on `face`.
    pub(crate) fn taken(&self, vertex: VertexId, edge: EdgeId, face: FaceId) -> Option<f64> {
        if let Some(b) = self.balls.iter().find(|b| b.vertex() == vertex) {
            return b.foot(edge);
        }
        let p = self.plans.iter().find(|p| p.vertex == vertex)?;
        let i = p.ring.edges.iter().position(|&e| e == edge)?;
        let side = usize::from(p.ring.faces[i] == face);
        Some(p.stops[i][side].dot(&p.ring.dir[i]))
    }

    pub(crate) fn vertices(&self) -> impl Iterator<Item = VertexId> + '_ {
        let pairs = self.pairs.iter().map(|p| p.vertex());
        let joints = self.joints.iter().map(|j| j.vertex());
        let balls = self.balls.iter().map(|b| b.vertex());
        let bent = self.bent.iter().map(|b| b.vertex());
        let ends = self.ends.iter().map(|e| e.vertex());
        let swallowed = self.swallowed.iter().flat_map(|s| s.vertices());
        self.plans
            .iter()
            .map(|p| p.vertex)
            .chain(pairs)
            .chain(joints)
            .chain(balls)
            .chain(bent)
            .chain(ends)
            .chain(swallowed)
    }

    pub(crate) fn has(&self, vertex: VertexId) -> bool {
        self.vertices().any(|v| v == vertex)
    }

    /// Each corner's vertex and how far from it the ordinary fillet of each of its
    /// edges stops.
    pub(crate) fn setbacks(&self) -> impl Iterator<Item = (VertexId, EdgeId, f64)> + '_ {
        let plans = self.plans.iter();
        let plans = plans.flat_map(|p| p.setbacks().map(|(e, d)| (p.vertex, e, d)));
        let balls = self.balls.iter();
        plans.chain(balls.flat_map(|b| b.setbacks().map(|(e, d)| (b.vertex(), e, d))))
    }

    /// The refusal naming the first corner that cannot be made.
    pub(crate) fn refusal(&self) -> Option<OperationError> {
        self.unmade.iter().next().map(|(&vertex, why)| {
            OperationError::BlendFailed(Box::new(BlendFailure::VertexBlendUnsupported {
                vertex,
                kind: BlendVertexKind::Mixed,
                reason: VertexBlendUnsupportedReason::MixedCorner {
                    detail: why.0.clone(),
                },
            }))
        })
    }
}

fn plan_one(
    ring: rig::Ring,
    chosen: &HashMap<EdgeId, f64>,
    shape: MixedCornerShape,
) -> Result<CornerPlan, Unmade> {
    let n = ring.len();
    let left_out: Vec<EdgeId> = ring
        .edges
        .iter()
        .copied()
        .filter(|e| !chosen.contains_key(e))
        .collect();
    if !left_out.is_empty() {
        return Err(Unmade::new(format!(
            "convex and concave edges meet there and edge(s) {left_out:?} are left sharp; \
             fillet all {n} edges there together"
        )));
    }
    let before = |i: usize| ring.normal[(i + n - 1) % n];
    let flush = |&i: &usize| before(i).cross(&ring.normal[i]).magnitude() < NEAR_FLUSH.sin();
    if let Some(i) = (0..n).find(flush) {
        return Err(Unmade::new(format!(
            "the faces beside edge {} there are too near flush, or folded back, to round",
            ring.edges[i]
        )));
    }
    let convex = ring.convex.iter().filter(|&&c| c).count();
    // The kind made first. A lone edge always is (see `MixedCornerShape`).
    let convex_first = match (convex, n - convex) {
        (1, _) => true,
        (_, 1) => false,
        _ => shape == MixedCornerShape::Hollow,
    };
    let side = if convex_first { 1.0 } else { -1.0 };
    let radius: Vec<f64> = ring.edges.iter().map(|e| chosen[e]).collect();
    let first: Vec<bool> = ring.convex.iter().map(|&c| c == convex_first).collect();
    let rolled: Vec<usize> = (0..n).filter(|&i| !first[i]).collect();
    let ball = radius[rolled[0]];
    if let Some(&i) = rolled
        .iter()
        .find(|&&i| (radius[i] - ball).abs() > roll::SAME * ball)
    {
        return Err(Unmade::new(format!(
            "the {} fillets are made last there and need one radius: edge {} asks for {ball}, \
             edge {} for {}",
            if convex_first { "concave" } else { "convex" },
            ring.edges[rolled[0]],
            ring.edges[i],
            radius[i]
        )));
    }
    let next = |i: usize| (i + 1) % n;
    let rig = roll::Rig {
        dir: ring.dir.clone(),
        normal: ring.normal.iter().map(|&v| v * side).collect(),
        from_first: (0..n).map(|i| ring.normal[i].cross(&ring.dir[i])).collect(),
        from_last: (0..n)
            .map(|i| -ring.normal[i].cross(&ring.dir[next(i)]))
            .collect(),
        wide: (0..n)
            .map(|i| ring.dir[i].cross(&ring.dir[next(i)]).dot(&ring.normal[i]) < 0.0)
            .collect(),
        first,
        radius,
        ball,
    };

    let mut runs: Vec<roll::Run> = Vec::new();
    for &k in &rolled {
        // A run that came out along another rolled edge has done that one too.
        if !runs.iter().any(|r| r.end == roll::End::Edge(k)) {
            runs.push(rig.run(k)?);
        }
    }
    check_closed(&rig, &runs, &rolled)?;
    let stops = stops(&rig, &runs)?;
    for i in 0..n {
        for p in stops[i] {
            if p.dot(&rig.dir[i]) <= 0.0 {
                return Err(Unmade::new(format!(
                    "the fillet of edge {} would have to stop beyond the vertex",
                    ring.edges[i]
                )));
            }
        }
    }
    let patches = runs
        .iter()
        .map(|r| {
            r.stretches
                .iter()
                .map(|s| patch::patch(&rig, s, ring.at))
                .collect()
        })
        .collect::<Result<_, _>>()?;
    Ok(CornerPlan {
        vertex: ring.vertex,
        ring,
        rig,
        runs,
        patches,
        side,
        stops,
    })
}

/// Every run ends somewhere, and runs that end at rest do so three by three, on
/// the same ball, each pair of its supports taken once.
fn check_closed(rig: &roll::Rig, runs: &[roll::Run], rolled: &[usize]) -> Result<(), Unmade> {
    let gap = || Unmade::new("the fillets there do not close up into one corner");
    let mut done: Vec<usize> = Vec::new();
    let mut rest: Vec<Vector3> = Vec::new();
    for r in runs {
        done.push(r.edge);
        match r.end {
            roll::End::Edge(m) => done.push(m),
            roll::End::Rest(c) => rest.push(c),
        }
    }
    done.sort_unstable();
    if done != rolled {
        return Err(gap());
    }
    if rest.is_empty() {
        return Ok(());
    }
    let same = |c: &Vector3| (*c - rest[0]).magnitude() <= 100.0 * roll::SAME * rig.ball;
    if rest.len() != 3 || !rest.iter().all(same) {
        return Err(gap());
    }
    let mut supports: Vec<roll::Support> = runs
        .iter()
        .filter(|r| matches!(r.end, roll::End::Rest(_)))
        .flat_map(|r| [r.last.0, r.last.1])
        .collect();
    let mut kinds: Vec<roll::Support> = Vec::new();
    while let Some(s) = supports.pop() {
        let twin = supports.iter().position(|&o| o == s).ok_or_else(gap)?;
        supports.swap_remove(twin);
        kinds.push(s);
    }
    if kinds.len() == 3 {
        Ok(())
    } else {
        Err(gap())
    }
}

/// Where each edge's fillet stops on the two faces beside it.
fn stops(rig: &roll::Rig, runs: &[roll::Run]) -> Result<Vec<[Vector3; 2]>, Unmade> {
    let n = rig.n();
    let mut out: Vec<[Option<Vector3>; 2]> = vec![[None; 2]; n];
    let mut stop_line = |i: usize, c: Vector3| {
        out[i] = [
            Some(rig.contact(roll::Support::Flat(rig.before(i)), c)),
            Some(rig.contact(roll::Support::Flat(i), c)),
        ];
    };
    for r in runs {
        stop_line(r.edge, r.start);
        if let (roll::End::Edge(m), Some(s)) = (r.end, r.stretches.last()) {
            let c = s
                .centre
                .at(s.to)
                .ok_or_else(|| Unmade::new("the ball loses its support at the corner"))?;
            stop_line(m, c);
        }
    }
    for r in runs {
        for &(e, f, p) in &r.crossings {
            let side = usize::from(f == e);
            if out[e][side].is_some() {
                return Err(Unmade::new(
                    "the ball crosses the same fillet twice at the corner",
                ));
            }
            out[e][side] = Some(p);
        }
    }
    out.into_iter()
        .map(|s| match s {
            [Some(a), Some(b)] => Ok([a, b]),
            _ => Err(Unmade::new(
                "a fillet there is never reached by the ones that should run over it",
            )),
        })
        .collect()
}

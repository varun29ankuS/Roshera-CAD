//! Puts a blend round a closed rim into the part: its strips come where the rim was, the
//! faces beside it end at the strips' sides, and the edges that ended at the rim end there.

use std::collections::HashMap;

use super::course::{goes, End};
use super::over::{run_on, Opened, Over};
use super::path::{wrong, Crossing, Path, Size};
use super::rides::Ride;
use super::seam_through::{led_round, Through};
use super::strips::Strip;
use crate::math::{Point3, Tolerance, Vector3};
use crate::operations::coaxial_rim::ball_arc;
use crate::operations::orientation::orient_face_for_outward_at;
use crate::operations::OperationResult;
use crate::primitives::boundary_mass_properties::record_closed_surface_interiors;
use crate::primitives::curve::{Arc, Circle, Curve, Line, NurbsCurve, ParameterRange};
use crate::primitives::edge::{Edge, EdgeId, EdgeOrientation};
use crate::primitives::face::{Face, FaceId};
use crate::primitives::r#loop::{Loop, LoopType};
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{GeneralNurbsSurface, Surface, SurfaceType};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;

/// Places on the rim nearer than this, in links, are one.
const SAME: f64 = 1e-9;

/// All that is put into the part for one rim, worked out while it is only read.
pub(super) struct Laid {
    strips: Vec<Strip>,
    crossings: [Vec<Crossing>; 2],
    rides: [Vec<Ride>; 2],
    overs: [Vec<Over>; 2],
    throughs: [Vec<Through>; 2],
    /// Its edges in turn, and whether each is gone its own way.
    edges: Vec<(EdgeId, bool)>,
    /// The faces beside its first edge.
    sides: [FaceId; 2],
    ends: Option<[(VertexId, End); 2]>,
    /// Where an end is trimmed, once what it is trimmed along is in the part.
    pub(super) trims: [Option<Trimmed>; 2],
    /// The other edges blended with it.
    with: Vec<EdgeId>,
    round: f64,
    raised: bool,
    size: Size,
    tol: Tolerance,
}

/// An end that is trimmed: where its two sides stop, by the place on the rim, the corners
/// there, the edges from the one to the other, and which of the edges its sides end at it
/// cuts off.
#[derive(Clone)]
pub(super) struct Trimmed {
    pub places: [f64; 2],
    pub corners: [VertexId; 2],
    pub across: Chain,
    pub cuts: [bool; 2],
}

/// What putting one in leaves to be told of the faces, once all of it is in.
pub(super) struct Put {
    pub made: Vec<FaceId>,
    changed: Vec<FaceId>,
    /// Those with their inside point where the blend went.
    gone: Vec<FaceId>,
}

/// The curve across a spline surface at its start, or at its end.
fn across_at(surface: &dyn Surface, end: bool) -> Option<NurbsCurve> {
    let net = &surface
        .as_any()
        .downcast_ref::<GeneralNurbsSurface>()?
        .nurbs;
    let at = if end { net.control_points.len() - 1 } else { 0 };
    let (poles, weights) = (net.control_points.get(at)?, net.weights.get(at)?);
    let mut knots = vec![0.0; net.degree_v + 1];
    knots.resize(2 * net.degree_v + 2, 1.0);
    NurbsCurve::new(net.degree_v, poles.clone(), weights.clone(), knots).ok()
}

impl Laid {
    /// `strips` of `path`, laid with the blends of the edges `with`.
    pub(super) fn of(
        path: &Path<'_>,
        strips: Vec<Strip>,
        with: Vec<EdgeId>,
        tol: Tolerance,
    ) -> OperationResult<Self> {
        Ok(Laid {
            strips,
            trims: [None, None],
            with,
            crossings: path.crossings.clone(),
            rides: path.rides.clone(),
            overs: path.overs.clone(),
            throughs: path.throughs.clone(),
            edges: path.links.iter().map(|l| (l.edge, l.forward)).collect(),
            sides: path.links[0].sides,
            ends: path.ends,
            round: path.round(),
            raised: path.raised,
            size: path.size.clone(),
            tol,
        })
    }

    /// The faces on side `k` of the rim, one after the other.
    pub(super) fn beside(&self, k: usize) -> Vec<FaceId> {
        self.stretches(k).into_iter().map(|s| s.face).collect()
    }

    /// Whether its side `k` lies on `face` somewhere.
    pub(super) fn lies_on(&self, k: usize, face: FaceId) -> bool {
        self.beside(k).contains(&face) || self.overs[k].iter().any(|o| o.beyond == face)
    }

    /// Those faces, and how far each goes along the rim.
    fn stretches(&self, k: usize) -> Vec<Stretch> {
        let all = &self.crossings[k];
        let links = self.edges.len();
        let mut starts: Vec<(FaceId, usize, f64)> =
            all.iter().map(|c| (c.faces[1], c.link, c.at)).collect();
        let trimmed = |e: usize| self.trims[e].as_ref().map(|t| t.places[k]);
        if self.ends.is_some() || all.is_empty() {
            starts.insert(0, (self.sides[k], 0, trimmed(0).unwrap_or(0.0)));
        }
        let stop = if self.ends.is_some() {
            (links, trimmed(1).unwrap_or(self.round))
        } else {
            (links + starts[0].1, self.round + starts[0].2)
        };
        let next = starts.iter().skip(1).map(|s| (s.1, s.2)).chain([stop]);
        let many = starts.len();
        let stretch = |(&(face, link, from), (to_link, to)): (&(FaceId, usize, f64), _)| {
            // Where the faces change by the first corner may be just short of it, and then
            // comes last: from corner to corner is counted round.
            let to_link = if many > 1 && to_link <= link && self.ends.is_none() {
                to_link + links
            } else if many > 1 && to_link > link + links {
                to_link - links
            } else {
                to_link
            };
            Stretch {
                face,
                edges: (link..to_link).map(|i| self.edges[i % links]).collect(),
                from,
                long: to - from,
            }
        };
        starts.iter().zip(next).map(stretch).collect()
    }

    /// Whether `edge` is of the rim, or ends at it and is cut off.
    pub(super) fn touches(&self, edge: EdgeId) -> bool {
        let mut over = self.crossings.iter().flatten().map(|c| c.over);
        let cut = |(_, end): &(VertexId, End)| match end {
            End::Cut { over, .. } | End::Trim { over, .. } => over.contains(&edge),
            End::Vanishes => false,
        };
        let ridden = self.rides.iter().flatten().map(|r| r.edge);
        let ridden = ridden.chain(self.overs.iter().flatten().map(|o| o.edge));
        let mut ridden = ridden.chain(self.throughs.iter().flatten().map(|t| t.edge));
        self.edges.iter().any(|(e, _)| *e == edge)
            || self.with.contains(&edge)
            || over.any(|e| e == edge)
            || ridden.any(|e| e == edge)
            || self.ends.is_some_and(|ends| ends.iter().any(cut))
    }

    /// The faces the blend ends on at its start and at its end, and those across the edges
    /// it rides on or goes over.
    pub(super) fn ends_on(&self) -> Vec<FaceId> {
        let on = |(_, end): &(VertexId, End)| match end {
            End::Cut { on, .. } | End::Trim { on, .. } => Some(*on),
            End::Vanishes => None,
        };
        let ends = self.ends.iter().flatten().filter_map(on);
        ends.chain(self.rides.iter().flatten().map(|r| r.beyond))
            .chain(self.overs.iter().flatten().map(|o| o.beyond))
            .collect()
    }

    /// The first edge of the rim.
    pub(super) fn first_edge(&self) -> EdgeId {
        self.edges[0].0
    }

    pub(super) fn strips(&self) -> &[Strip] {
        &self.strips
    }

    /// From `from` on to `to`, going round.
    fn on_to(&self, from: f64, to: f64) -> f64 {
        if self.ends.is_some() {
            return to - from;
        }
        let by = (to - from).rem_euclid(self.round);
        if by > self.round - SAME {
            0.0
        } else {
            by
        }
    }

    /// `place` as it is on the rim: gone round where that is closed.
    fn gone_round(&self, place: f64) -> f64 {
        if self.ends.is_some() {
            place
        } else {
            place.rem_euclid(self.round)
        }
    }

    /// Puts it in; `renamed` tells what is left of the edges cut off so far.
    pub(super) fn put(
        self,
        model: &mut BRepModel,
        solid: SolidId,
        renamed: &mut HashMap<EdgeId, EdgeId>,
    ) -> OperationResult<Put> {
        let n = self.strips.len();
        // The strips' corners, and the curves across between them.
        let mut corners: Vec<[VertexId; 2]> = Vec::with_capacity(n + 1);
        let mut across: Vec<Chain> = Vec::with_capacity(n + 1);
        let end = |i: usize| {
            self.ends.and_then(|e| match i {
                0 => Some(e[0]),
                i if i == n => Some(e[1]),
                _ => None,
            })
        };
        let starts = self.strips.iter().filter_map(|s| s.marks.first());
        let last = self.strips.last().and_then(|s| s.marks.last());
        let last = last.filter(|_| self.ends.is_some());
        let trim = |i: usize| match i {
            0 => self.trims[0].as_ref(),
            i if i == n => self.trims[1].as_ref(),
            _ => None,
        };
        for (i, mark) in starts.chain(last).enumerate() {
            if let Some(trimmed) = trim(i) {
                corners.push(trimmed.corners);
                across.push(trimmed.across.clone());
                continue;
            }
            if let Some((vertex, End::Vanishes)) = end(i) {
                corners.push([vertex; 2]);
                across.push(Vec::new());
                continue;
            }
            let start = &mark.section;
            let [a, b] = start.feet;
            let ids = [a, b].map(|p| model.vertices.add(p.x, p.y, p.z));
            let curve: Box<dyn Curve> = match self.size {
                Size::Ball(_) => {
                    let r = start.centre.distance(&a);
                    Box::new(ball_arc(start.centre, r, a, b)?)
                }
                Size::Back(_) => Box::new(Line::new(a, b)),
                Size::Conic(_, w) => Box::new(NurbsCurve::new(
                    2,
                    vec![a, start.centre, b],
                    vec![1.0, w, 1.0],
                    vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                )?),
                // The first row of the strip that starts here, or the last of the last.
                Size::Smooth(..) => {
                    let strip = self.strips.get(i).or(self.strips.last());
                    let row = strip.and_then(|s| across_at(s.surface.as_ref(), i == n));
                    Box::new(row.ok_or_else(|| wrong("its section is missing"))?)
                }
            };
            let range = curve.parameter_range();
            let curve = model.curves.add(curve);
            let arc = self.edge(model, ids, curve, [range.start, range.end]);
            across.push(vec![(arc, true)]);
            corners.push(ids);
        }

        // The edges its feet go over.
        let mut opened: [Vec<Opened>; 2] = [Vec::new(), Vec::new()];
        for (own, overs) in opened.iter_mut().zip(&self.overs) {
            for over in overs {
                let along = goes_along(model, over.face, &self.edges)?;
                own.push(Opened::of(model, over, along, &self.edges)?);
            }
        }
        // By the over, what of a side is on the face beyond it, and how far from where.
        let mut beyond = self.overs.each_ref().map(|o| vec![Pieces::new(); o.len()]);

        // Along each side, cut where it goes from face to face.
        let mut vertex_of: HashMap<(usize, usize), VertexId> = HashMap::new();
        let mut over_seam = self.throughs.each_ref().map(|t| vec![[None; 2]; t.len()]);
        let mut along: [Pieces; 2] = [Vec::new(), Vec::new()];
        let mut bounds: Vec<[Chain; 2]> = Vec::with_capacity(n);
        for (i, strip) in self.strips.iter().enumerate() {
            let next = corners[(i + 1) % corners.len()];
            let mut own = [Vec::new(), Vec::new()];
            for k in [0, 1] {
                // A side that is trimmed goes from where it is, or to there.
                let start = trim(i).map_or(strip.span[0], |t| t.places[k]);
                let stop = trim(i + 1).map_or(strip.span[1], |t| t.places[k]);
                let long = stop - start;
                if long <= SAME {
                    return Err(wrong(
                        "it is too large: nothing is left of one of its sides",
                    ));
                }
                let mut stops = vec![(0.0, corners[i][k])];
                for (j, c) in self.crossings[k].iter().enumerate() {
                    let by = self.on_to(start, c.at);
                    if by.abs() <= SAME {
                        vertex_of.insert((k, j), corners[i][k]);
                    } else if by > 0.0 && by < long - SAME {
                        let p = strip.rails[k].point_at(start + by)?;
                        let id = model.vertices.add(p.x, p.y, p.z);
                        vertex_of.insert((k, j), id);
                        stops.push((by, id));
                    }
                }
                for (through, corners_of) in self.throughs[k].iter().zip(&mut over_seam[k]) {
                    for (at, corner) in through.places.into_iter().zip(corners_of) {
                        let by = self.on_to(start, at);
                        if by <= SAME {
                            *corner = Some(corners[i][k]);
                        } else if by < long - SAME {
                            let p = strip.rails[k].point_at(start + by)?;
                            let id = model.vertices.add(p.x, p.y, p.z);
                            *corner = Some(id);
                            stops.push((by, id));
                        }
                    }
                }
                for (over, opened) in self.overs[k].iter().zip(&opened[k]) {
                    for (at, id) in over.span.into_iter().zip(opened.ends) {
                        if at.is_infinite() {
                            continue;
                        }
                        let by = self.on_to(start, at);
                        if by.abs() <= SAME || (by - long).abs() <= SAME {
                            return Err(wrong(
                                "it goes over an edge beside it where it begins or changes",
                            ));
                        }
                        if by > 0.0 && by < long {
                            stops.push((by, id));
                        }
                    }
                }
                let mut ridden: Vec<(f64, Ridden)> = Vec::new();
                for ride in &self.rides[k] {
                    let [from, to] = ride.span.map(|at| self.on_to(start, at));
                    if from > 0.0 && to < long && from < to {
                        let along = goes_along(model, ride.face, &self.edges)?;
                        let made = ridden_on(model, ride, along, &self.edges)?;
                        stops.push((from, made.ends[0]));
                        stops.push((to, made.ends[1]));
                        ridden.push((from, made));
                    }
                }
                stops.sort_by(|a, b| a.0.total_cmp(&b.0));
                stops.push((long, next[k]));
                let curve = model.curves.add(strip.rails[k].clone_box());
                for pair in stops.windows(2) {
                    if let Some(i) = ridden.iter().position(|r| r.0 == pair[0].0) {
                        let made = ridden.swap_remove(i).1;
                        along[k].push((start + pair[0].0, made.kept));
                        own[k].extend(made.taken);
                        continue;
                    }
                    let ends = [pair[0].1, pair[1].1];
                    let range = [start + pair[0].0, start + pair[1].0];
                    let id = self.edge(model, ends, curve, range);
                    let middle = self.gone_round(0.5 * (range[0] + range[1]));
                    let over = self.overs[k].iter().position(|o| o.holds(middle));
                    let on = over.map_or(&mut along[k], |j| &mut beyond[k][j]);
                    on.push((range[0], vec![(id, true)]));
                    own[k].push((id, true));
                }
            }
            bounds.push(own);
        }

        // The faces it leaves go round what is left of the edges gone over instead.
        let first = trim(0).map_or([0.0; 2], |t| t.places);
        for k in [0, 1] {
            for (over, opened) in self.overs[k].iter().zip(&opened[k]) {
                let from = if over.at_end(0) {
                    first[k]
                } else {
                    over.span[0]
                };
                along[k].push((from, opened.kept.clone()));
            }
        }

        // The edges that ended at the rim end at the blend.
        for (k, all) in self.crossings.iter().enumerate() {
            for (j, c) in all.iter().enumerate() {
                let to = vertex_of.get(&(k, j)).copied().ok_or_else(|| {
                    wrong("a place where it goes from face to face is on no strip")
                })?;
                let over = renamed.get(&c.over).copied().unwrap_or(c.over);
                let kept = self.cut(model, over, c, to)?;
                renamed.insert(c.over, kept);
            }
        }

        // By the over, the edges on the face beyond it from where that at an end goes over.
        let mut past = self.overs.each_ref().map(|o| vec![[None; 2]; o.len()]);
        for (i, (vertex, end)) in self.ends.into_iter().flatten().enumerate() {
            let (on, over, cuts) = match (end, &self.trims[i]) {
                (End::Cut { on, over }, _) => (on, over, [true; 2]),
                (End::Trim { on, over, .. }, Some(trimmed)) => (on, over, trimmed.cuts),
                _ => continue,
            };
            let at = i * n;
            let mut stops = corners[at];
            let links = [0, self.edges.len() - 1];
            for k in [0, 1].into_iter().filter(|&k| cuts[k]) {
                let sides = self.beside(k);
                let side = if i == 0 { sides.first() } else { sides.last() };
                let c = Crossing {
                    at: i as f64 * self.round,
                    link: links[i],
                    vertex,
                    over: over[k],
                    faces: [*side.unwrap_or(&self.sides[k]), on],
                };
                let edge = renamed.get(&c.over).copied().unwrap_or(c.over);
                let gone = self.overs[k].iter().position(|o| o.at_end(i));
                if let Some(j) = gone {
                    stops[k] = opened[k][j].ends[i];
                }
                let kept = self.cut(model, edge, &c, stops[k])?;
                renamed.insert(c.over, kept);
                if let Some(j) = gone {
                    let faces = [on, self.overs[k][j].beyond];
                    let ends = [stops[k], corners[at][k]];
                    past[k][j][i] = Some(run_on(model, faces, kept, ends, self.tol)?);
                }
            }
            // What trims an end otherwise is put in when all that meets there is.
            if let (End::Cut { .. }, [(arc, _)]) = (end, &across[at][..]) {
                put_between(model, on, corners[at], *arc)?;
            }
        }

        for (k, opened) in opened.into_iter().enumerate() {
            for (j, opened) in opened.into_iter().enumerate() {
                let over = &self.overs[k][j];
                let from = if over.at_end(0) {
                    first[k]
                } else {
                    over.span[0]
                };
                let mut pieces = std::mem::take(&mut beyond[k][j]);
                pieces.sort_by(|a, b| self.on_to(from, a.0).total_cmp(&self.on_to(from, b.0)));
                let [before, after] = past[k][j];
                let mut chain: Chain = before.into_iter().map(|e| (e, true)).collect();
                chain.extend(pieces.into_iter().flat_map(|p| p.1));
                chain.extend(after.map(|e| (e, false)));
                opened.close(model, over.beyond, chain)?;
            }
        }

        // The faces beside it end at its sides.
        for k in [0, 1] {
            for s in self.stretches(k) {
                let mut pieces: Vec<(f64, &Chain)> = along[k]
                    .iter()
                    .map(|(at, chain)| (self.on_to(s.from, *at), chain))
                    .filter(|(by, _)| *by > -SAME && *by < s.long - SAME)
                    .collect();
                pieces.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut pieces: Chain = pieces.into_iter().flat_map(|p| p.1.clone()).collect();
                if !goes_along(model, s.face, &s.edges)? {
                    pieces = back(pieces);
                }
                replace(model, s.face, &s.edges, pieces)?;
            }
            for (through, corners_of) in self.throughs[k].iter().zip(&over_seam[k]) {
                let [Some(a), Some(b)] = *corners_of else {
                    return Err(wrong("a place where it goes over a seam is on no strip"));
                };
                led_round(model, through, [a, b])?;
            }
        }

        // The blend's own faces.
        let mut made = Vec::with_capacity(n);
        for (i, strip) in self.strips.iter().enumerate() {
            let out = self.out(strip);
            let middle = strip.marks[strip.marks.len() / 2].section.at;
            let u = match self.size {
                Size::Ball(_) | Size::Conic(..) | Size::Smooth(..) => middle,
                Size::Back(_) => (middle - strip.span[0]) / (strip.span[1] - strip.span[0]),
            };
            let orientation = orient_face_for_outward_at(strip.surface.as_ref(), out, u, 0.5)?;
            // With the face on the left seen from outside: back along the first side.
            let [first, second] = std::mem::take(&mut bounds[i]);
            let mut around = back(first);
            around.extend(across[i].iter().copied());
            around.extend(second);
            around.extend(back(across[(i + 1) % across.len()].clone()));
            if !orientation.is_forward() {
                around = back(around);
            }
            let mut boundary = Loop::new(0, LoopType::Outer);
            for (e, forward) in around {
                boundary.add_edge(e, forward);
            }
            let boundary = model.loops.add(boundary);
            let surface = model.surfaces.add(strip.surface.clone_box());
            made.push(
                model
                    .faces
                    .add(Face::new(0, surface, boundary, orientation)),
            );
        }
        for &(edge, _) in &self.edges {
            model.edges.remove(edge);
        }
        let shells: Vec<_> = model
            .solids
            .get(solid)
            .map(|s| s.all_shells())
            .unwrap_or_default();
        let holds = shells.into_iter().find(|&s| {
            let shell = model.shells.get(s);
            shell.is_some_and(|s| s.faces.contains(&self.sides[0]))
        });
        let shell = holds
            .and_then(|s| model.shells.get_mut(s))
            .ok_or_else(|| wrong("its faces are on no shell of the part"))?;
        shell.add_faces(&made);
        let changed = [self.beside(0), self.beside(1), self.ends_on()].concat();
        // A face of a ball is told from the rest of it by a point on it: where the round
        // went over that point, by another.
        let gone: Vec<FaceId> = changed
            .iter()
            .copied()
            .filter(|f| {
                let hint = model.cap_apex_hint.get(f).map(|p| *p);
                hint.is_some_and(|p| self.went_over(p))
            })
            .collect();
        Ok(Put {
            made,
            changed,
            gone,
        })
    }

    /// Whether `p`, on a face beside the rim, may be on what the blend took of it: by how
    /// far the places it was worked out at are apart, it may be told so and not be.
    fn went_over(&self, p: Point3) -> bool {
        self.strips.iter().any(|strip| {
            let marks = &strip.marks;
            let apart = marks.windows(2).map(|w| w[0].rim.distance(&w[1].rim));
            let near = apart.fold(0.0, f64::max);
            marks.iter().any(|m| {
                m.section.feet.iter().any(|foot| {
                    let over = *foot - m.rim;
                    let long = over.dot(&over).max(f64::MIN_POSITIVE);
                    let t = ((p - m.rim).dot(&over) / long).clamp(0.0, 1.0);
                    // The face bends away from the straight way to the foot.
                    p.distance(&(m.rim + over * t)) <= near + 0.5 * long.sqrt()
                })
            })
        })
    }

    /// Out of the part in the middle of `strip`.
    fn out(&self, strip: &Strip) -> Vector3 {
        let section = &strip.marks[strip.marks.len() / 2].section;
        let [a, b] = section.feet;
        let middle = a + (b - a) * 0.5;
        let out = middle - section.centre;
        // The ball is inside of a round that stands out, and the rim outside of a flat.
        let ball = matches!(self.size, Size::Ball(_) | Size::Smooth(..));
        let inward = ball != self.raised;
        let out = if inward { -out } else { out };
        let chord = b - a;
        out - chord * (out.dot(&chord) / chord.dot(&chord))
    }

    fn edge(
        &self,
        model: &mut BRepModel,
        ends: [VertexId; 2],
        curve: u32,
        range: [f64; 2],
    ) -> EdgeId {
        edge_between(model, ends, curve, range, self.tol)
    }

    /// Cuts the edge `id` off at the vertex `to`, on the side of the rim's vertex of `c`.
    fn cut(
        &self,
        model: &mut BRepModel,
        id: EdgeId,
        c: &Crossing,
        to: VertexId,
    ) -> OperationResult<EdgeId> {
        let gone = || wrong("an edge that ends at it is missing");
        let edge = model.edges.get(id).ok_or_else(gone)?;
        let end = Point3::from(model.vertices.get(to).ok_or_else(gone)?.position);
        let curve = model.curves.get(edge.curve_id).ok_or_else(gone)?;
        let (at, near) = curve.closest_point(&end, self.tol)?;
        let t = edge.curve_to_edge_parameter(at);
        let kept = if near.distance(&end) <= self.tol.distance() && t > 0.0 && t < 1.0 {
            let (mut before, mut after) = edge.split_at(t);
            if edge.start_vertex == c.vertex {
                after.start_vertex = to;
                after
            } else {
                before.end_vertex = to;
                before
            }
        } else {
            let edge = edge.clone();
            let off = near.distance(&end);
            grown(model, &edge, [c.vertex, to], end, self.tol).ok_or_else(|| {
                wrong(format!(
                    "it is too large for edge {id}, which ends at the rim: its side comes \
                     {off:.1e} off that edge"
                ))
            })?
        };
        let kept = model.edges.add(kept);
        for face in c.faces {
            let loops = model.faces.get(face).map(|f| f.all_loops());
            for l in loops.unwrap_or_default() {
                let Some(l) = model.loops.get_mut(l) else {
                    continue;
                };
                for e in l.edges.iter_mut().filter(|e| **e == id) {
                    *e = kept;
                }
                l.invalidate_cache();
            }
        }
        model.edges.remove(id);
        Ok(kept)
    }
}

impl Put {
    /// Tells anew what the faces it touched are, when their boundaries are whole.
    pub(super) fn settle(&self, model: &mut BRepModel, solid: SolidId) -> OperationResult<()> {
        for &face in self.made.iter().chain(&self.changed) {
            crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face);
        }
        for face in &self.gone {
            model.cap_apex_hint.remove(face);
        }
        if !self.gone.is_empty() {
            record_closed_surface_interiors(model, solid);
        }
        // The boundary of any other face says itself which part of its surface it is round.
        let by_boundary = |f: &FaceId| {
            let surface = model.faces.get(*f).map(|f| f.surface_id);
            let kind = surface.and_then(|s| model.surfaces.get(s));
            kind.is_some_and(|s| {
                let kind = s.surface_type();
                !matches!(kind, SurfaceType::Sphere | SurfaceType::SurfaceOfRevolution)
            })
        };
        let told = |f: &FaceId| model.cap_apex_hint.contains_key(f) || by_boundary(f);
        if !self.gone.iter().all(told) {
            return Err(wrong("what it leaves of a face beside it cannot be told"));
        }
        Ok(())
    }
}

/// A face beside the rim, and the edges and places of the rim it is beside.
struct Stretch {
    face: FaceId,
    edges: Vec<(EdgeId, bool)>,
    from: f64,
    long: f64,
}

/// `edge` with `to` for its vertex `from`, at `end` on its line, its circle or what more its
/// curve has past that vertex:
/// where the faces beside a rim's end stand back from it, the edge between them goes on to
/// the blend's side. `None` where `end` is not there, or is nearer the edge's other end.
fn grown(
    model: &mut BRepModel,
    edge: &Edge,
    [from, to]: [VertexId; 2],
    end: Point3,
    tol: Tolerance,
) -> Option<Edge> {
    let begins = edge.start_vertex == from;
    let far = if begins {
        edge.end_vertex
    } else {
        edge.start_vertex
    };
    let place = |v: VertexId| model.vertices.get(v).map(|v| Point3::from(v.position));
    let (was, far_at) = (place(from)?, place(far)?);
    // Its ends the way its curve goes.
    let first = begins == (edge.orientation == EdgeOrientation::Forward);
    let [low, high] = if first { [end, far_at] } else { [far_at, end] };
    let curve = model.curves.get(edge.curve_id)?.as_any();
    let arc = curve.downcast_ref::<Arc>();
    let arc = arc.or_else(|| curve.downcast_ref::<Circle>().map(Circle::arc));
    let (longer, share): (Box<dyn Curve>, f64) = if let Some(arc) = arc {
        let normal = arc.normal * arc.sweep_angle.signum();
        let angle = |a: Point3, b: Point3| {
            let (a, b) = (a - arc.center, b - arc.center);
            let turn = a.cross(&b).dot(&normal).atan2(a.dot(&b));
            turn.rem_euclid(std::f64::consts::TAU)
        };
        let out = end - arc.center;
        let off = out.dot(&normal).hypot(out.magnitude() - arc.radius);
        let [more, left] = if first {
            [angle(end, was), angle(far_at, end)]
        } else {
            [angle(was, end), angle(end, far_at)]
        };
        if off > tol.distance() || more >= left {
            return None;
        }
        let circle = Circle::new_starting_at(arc.center, normal, arc.radius, low).ok()?;
        (Box::new(circle), angle(low, high) / std::f64::consts::TAU)
    } else if curve.downcast_ref::<Line>().is_none() {
        // A piece of a longer curve, which a spline cut in pieces still holds all of.
        let held = model.curves.get(edge.curve_id)?;
        let mut whole = held.clone_box();
        if let Some(spline) = held.as_any().downcast_ref::<NurbsCurve>() {
            let mut all = spline.clone();
            let last = all.knots.len().checked_sub(all.degree + 1)?;
            all.range = ParameterRange::new(*all.knots.get(all.degree)?, *all.knots.get(last)?);
            whole = Box::new(all);
        }
        let (at, near) = whole.closest_point(&end, tol).ok()?;
        let t = edge.curve_to_edge_parameter(at);
        let past = if begins { t < 0.0 } else { t > 1.0 };
        if !past || near.distance(&end) > tol.distance() {
            return None;
        }
        let held = edge.param_range;
        let range = if first {
            ParameterRange::new(at, held.end)
        } else {
            ParameterRange::new(held.start, at)
        };
        let [start, stop] = if begins { [to, far] } else { [far, to] };
        let curve = model.curves.add(whole);
        let (way, size) = (edge.orientation, edge.tolerance);
        let mut out = Edge::new_with_tolerance(0, start, stop, curve, way, range, size);
        out.attributes = edge.attributes.clone();
        return Some(out);
    } else {
        let way = (was - far_at).normalize().ok()?;
        let on = end - was;
        let more = on.dot(&way);
        if more <= 0.0 || (on - way * more).magnitude() > tol.distance() {
            return None;
        }
        (Box::new(Line::new(low, high)), 1.0)
    };
    let curve = model.curves.add(longer);
    let [start, stop] = if begins { [to, far] } else { [far, to] };
    let mut out = Edge::new_with_tolerance(
        0,
        start,
        stop,
        curve,
        edge.orientation,
        ParameterRange::new(0.0, share),
        edge.tolerance,
    );
    out.attributes = edge.attributes.clone();
    Some(out)
}

/// The edge from one vertex to another along `curve`, from the first of `range` on.
pub(super) fn edge_between(
    model: &mut BRepModel,
    [from, to]: [VertexId; 2],
    curve: u32,
    [start, end]: [f64; 2],
    tol: Tolerance,
) -> EdgeId {
    model.edges.add(Edge::new_with_tolerance(
        0,
        from,
        to,
        curve,
        EdgeOrientation::Forward,
        ParameterRange::new(start, end),
        tol.distance(),
    ))
}

/// Puts the edge `arc`, from the first of `corners` to the second, in the boundary of
/// `face` between the edges that end at them.
pub(super) fn put_between(
    model: &mut BRepModel,
    face: FaceId,
    corners: [VertexId; 2],
    arc: EdgeId,
) -> OperationResult<()> {
    let ends = |e: EdgeId, forward: bool| {
        let e = model.edges.get(e)?;
        Some(if forward {
            [e.start_vertex, e.end_vertex]
        } else {
            [e.end_vertex, e.start_vertex]
        })
    };
    let loops = model.faces.get(face).map(|f| f.all_loops());
    let mut found = None;
    for l in loops.unwrap_or_default() {
        let Some(b) = model.loops.get(l) else {
            continue;
        };
        let all: Vec<_> = b
            .edges
            .iter()
            .copied()
            .zip(b.orientations.iter().copied())
            .collect();
        for (i, &(e, forward)) in all.iter().enumerate() {
            let (next, on) = all[(i + 1) % all.len()];
            let (Some([_, to]), Some([from, _])) = (ends(e, forward), ends(next, on)) else {
                continue;
            };
            if to != from && corners.contains(&to) && corners.contains(&from) {
                found = Some((l, i + 1, to == corners[0]));
            }
        }
    }
    let (l, i, forward) = found.ok_or_else(|| wrong("the face at its end does not meet it"))?;
    let l = model
        .loops
        .get_mut(l)
        .ok_or_else(|| wrong("a loop is missing"))?;
    l.edges.insert(i, arc);
    l.orientations.insert(i, forward);
    l.invalidate_cache();
    Ok(())
}

/// Edges one after the other, each with whether it is gone along its own way.
pub(super) type Chain = Vec<(EdgeId, bool)>;

/// Chains along a side of a blend, each with the place on the rim it begins at.
type Pieces = Vec<(f64, Chain)>;

/// The same gone the other way.
pub(super) fn back(chain: Chain) -> Chain {
    let turned = chain.into_iter().rev();
    turned.map(|(e, forward)| (e, !forward)).collect()
}

/// Whether the boundary of `face` goes the way of `rim`, of which it has an edge.
fn goes_along(model: &BRepModel, face: FaceId, rim: &[(EdgeId, bool)]) -> OperationResult<bool> {
    let mut rim = rim.iter();
    let found = rim.find_map(|&(e, forward)| Some(goes(model, face, e)? == forward));
    found.ok_or_else(|| wrong(format!("face {face} does not go along it")))
}

/// An edge the ball rides on or goes over, cut where it comes and goes.
pub(super) struct Ridden {
    pub ends: [VertexId; 2],
    /// What is left of the edge's loop, from the first of them to the second.
    pub kept: Chain,
    /// The rest of it, from the first to the second: what a blend that rides on it ends on.
    pub taken: Chain,
}

/// Cuts the edge of `ride` where the ball comes and goes, and takes its loop out of the
/// face the ball leaves, whose boundary goes the way of the rim if `along`.
fn ridden_on(
    model: &mut BRepModel,
    ride: &Ride,
    along: bool,
    rim: &[(EdgeId, bool)],
) -> OperationResult<Ridden> {
    let faces = [ride.face, ride.beyond];
    opened(model, ride.edge, faces, ride.on_edge, along, rim)
}

/// Cuts `edge`, between `leaves` and another face, at the two places `on_edge`, and takes
/// its loop out of the first of them, whose boundary goes the way of `rim` if `along`: the
/// rest of that loop is to join the one along the rim there.
pub(super) fn opened(
    model: &mut BRepModel,
    at_edge: EdgeId,
    [leaves, beyond]: [FaceId; 2],
    [from, to]: [f64; 2],
    along: bool,
    rim: &[(EdgeId, bool)],
) -> OperationResult<Ridden> {
    let gone = || wrong("an edge beside it is missing");
    let (low, high) = (from.min(to), from.max(to));
    if !(low > 0.0 && low < high && high < 1.0) {
        return Err(wrong(
            "the ball comes to an edge beside it at the edge's end",
        ));
    }
    let (pieces, at) = cut_in_place(model, at_edge, &[leaves, beyond], &[low, high])?;
    let (&[one, other], &[_, _, _]) = (&at[..], &pieces[..]) else {
        return Err(gone());
    };

    // The face loses the loop: what is left of it joins the one along the rim.
    let face = model.faces.get(leaves).ok_or_else(gone)?;
    let holds = |edge: EdgeId| {
        let holds = |l: &u32| model.loops.get(*l).is_some_and(|l| l.edges.contains(&edge));
        face.all_loops().into_iter().find(holds)
    };
    let beside = rim.iter().find_map(|(e, _)| holds(*e)).ok_or_else(gone)?;
    let hole = holds(pieces[0]).ok_or_else(gone)?;
    if hole == beside {
        return Err(wrong(
            "an edge beside it is on the outside of its face, and would cut the face in two",
        ));
    }
    let l = model.loops.get(hole).ok_or_else(gone)?;
    let edges = l.edges.iter().copied();
    let mut all: Chain = edges.zip(l.orientations.iter().copied()).collect();
    let start_of = |&(e, forward): &(EdgeId, bool)| {
        let e = model.edges.get(e)?;
        Some(if forward {
            e.start_vertex
        } else {
            e.end_vertex
        })
    };
    let ends = if from < to {
        [one, other]
    } else {
        [other, one]
    };
    // The face's boundary comes to the loop at one of them and goes round to the other.
    let [enters, comes_off] = if along { ends } else { [ends[1], ends[0]] };
    let begins = all.iter().position(|e| start_of(e) == Some(enters));
    all.rotate_left(begins.ok_or_else(gone)?);
    let stops = all.iter().position(|e| start_of(e) == Some(comes_off));
    let taken = all.split_off(stops.ok_or_else(gone)?);
    let (kept, taken) = if along {
        (all, back(taken))
    } else {
        (back(all), taken)
    };
    let face = model.faces.get_mut(leaves).ok_or_else(gone)?;
    if face.outer_loop == hole {
        face.outer_loop = beside;
        face.inner_loops.retain(|l| *l != beside);
        if let Some(l) = model.loops.get_mut(beside) {
            l.loop_type = LoopType::Outer;
        }
    } else {
        face.inner_loops.retain(|l| *l != hole);
    }
    Ok(Ridden { ends, kept, taken })
}

/// Cuts the edge `id` of `faces` at each of `at`, places along it in order, and gives its
/// pieces and the vertices between them.
pub(super) fn cut_in_place(
    model: &mut BRepModel,
    id: EdgeId,
    faces: &[FaceId],
    at: &[f64],
) -> OperationResult<(Vec<EdgeId>, Vec<VertexId>)> {
    let gone = || wrong("an edge to cut is missing");
    let edge = model.edges.get(id).ok_or_else(gone)?.clone();
    let mut pieces = Vec::with_capacity(at.len() + 1);
    let mut between = Vec::with_capacity(at.len());
    let (mut rest, mut from) = (edge.clone(), 0.0);
    for &t in at {
        let p = edge.evaluate(t, &model.curves)?;
        let vertex = model.vertices.add(p.x, p.y, p.z);
        let (mut before, mut after) = rest.split_at((t - from) / (1.0 - from));
        before.end_vertex = vertex;
        after.start_vertex = vertex;
        pieces.push(model.edges.add(before));
        between.push(vertex);
        (rest, from) = (after, t);
    }
    pieces.push(model.edges.add(rest));
    let loops: Vec<_> = faces
        .iter()
        .filter_map(|&face| model.faces.get(face))
        .flat_map(|f| f.all_loops())
        .collect();
    for l in loops {
        let Some(l) = model.loops.get_mut(l) else {
            continue;
        };
        let old: Chain = l
            .edges
            .iter()
            .copied()
            .zip(l.orientations.iter().copied())
            .collect();
        let cut = old.into_iter().flat_map(|(e, forward)| match (e, forward) {
            (e, true) if e == id => pieces.iter().map(|p| (*p, true)).collect(),
            (e, false) if e == id => pieces.iter().rev().map(|p| (*p, false)).collect(),
            other => vec![other],
        });
        let cut: Chain = cut.collect();
        (l.edges, l.orientations) = cut.into_iter().unzip();
        l.invalidate_cache();
    }
    model.edges.remove(id);
    Ok((pieces, between))
}

/// Puts `new` in the boundary of `face` where the edges `old` followed one another.
fn replace(
    model: &mut BRepModel,
    face: FaceId,
    old: &[(EdgeId, bool)],
    new: Chain,
) -> OperationResult<()> {
    let loops = model.faces.get(face).map(|f| f.all_loops());
    let holds = loops.unwrap_or_default().into_iter().find(|&l| {
        let edges = model.loops.get(l).map(|l| &l.edges);
        edges.is_some_and(|all| old.iter().all(|(e, _)| all.contains(e)))
    });
    let l = holds
        .and_then(|l| model.loops.get_mut(l))
        .ok_or_else(|| wrong(format!("face {face} does not go along it")))?;
    let mut all: Vec<(EdgeId, bool)> = l
        .edges
        .iter()
        .copied()
        .zip(l.orientations.iter().copied())
        .collect();
    let n = all.len();
    let is_old = |i: usize| old.iter().any(|(e, _)| *e == all[i % n].0);
    let start = (0..n).find(|&i| is_old(i) && !is_old(i + n - 1));
    let start = start.unwrap_or(0);
    if !(0..old.len()).all(|i| is_old(start + i)) {
        return Err(wrong(format!("face {face} leaves it and comes back")));
    }
    all.rotate_left(start);
    let mut edges = new;
    edges.extend(all.into_iter().skip(old.len()));
    (l.edges, l.orientations) = edges.into_iter().unzip();
    l.invalidate_cache();
    Ok(())
}

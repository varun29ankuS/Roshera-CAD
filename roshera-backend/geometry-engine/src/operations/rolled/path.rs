//! The way of a blend along a rim: where its section stands at every place of the rim.
//!
//! The section at a place of the rim lies across it there: the ball's centre in the plane
//! square to the rim, at the radius from both faces, or the two places as far back from the
//! rim along each face as was asked for. That is three equations for three unknowns
//! wherever the faces are not flush, so the way is followed by where it is on the rim and
//! never by its own length, which may be next to nothing.

use std::collections::HashSet;

use super::course::{ends, on, Course, End, Link, SMOOTH};
use super::over::Over;
use super::radii::Radii;
use super::rides::Ride;
use super::seam_through::Through;
use super::wall::{Off, Rail, Wall};
use crate::math::{Point3, Tolerance, Vector3};
use crate::operations::edge_classification::find_adjacent_faces;
use crate::operations::{OperationError, OperationResult};
use crate::primitives::curve::{Arc, Curve};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::BallSection;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;

/// What is made along the rim.
#[derive(Clone, Debug)]
pub(super) enum Size {
    /// A ball rolled along both faces, by the shares of the rim's length its radius is
    /// given at: it changes evenly between them, and not at all before and after.
    Ball(Vec<(f64, f64)>),
    /// A flat cut from this far back along the first face to this far along the second,
    /// straight across from the rim.
    Back([f64; 2]),
    /// The conic tangent to both faces as far back along each as this, of the weight at its
    /// middle pole.
    Conic(f64, f64),
    /// What bends as the faces do at the contacts of a ball of this radius, and with the
    /// other radius, if one is given, at its middle.
    Smooth(f64, Option<f64>),
}

impl Size {
    /// The radii of the ball whose contacts it has, by the shares of the rim's length.
    fn of_ball(&self) -> Option<Vec<(f64, f64)>> {
        match self {
            Size::Ball(given) => Some(given.clone()),
            Size::Smooth(r, _) => Some(vec![(0.0, *r)]),
            Size::Back(_) | Size::Conic(..) => None,
        }
    }
}

/// Where a foot of the blend goes over from one face to the next, or over a face's seam.
#[derive(Clone, Copy, Debug)]
pub(super) struct Crossing {
    /// The place on the rim.
    pub at: f64,
    /// The link that starts at the rim's vertex there.
    pub link: usize,
    pub vertex: VertexId,
    /// The edge between the two faces, which is cut off where the foot is.
    pub over: EdgeId,
    pub faces: [FaceId; 2],
}

/// What a foot of the blend is on.
#[derive(Clone, Copy)]
pub(super) enum Support {
    Face(FaceId),
    Edge(EdgeId, FaceId),
}

pub(super) struct Path<'a> {
    pub model: &'a BRepModel,
    pub links: Vec<Link>,
    /// Those of a course that is not closed, with the vertices there.
    pub ends: Option<[(VertexId, End); 2]>,
    pub size: Size,
    /// The ball's, where it is one.
    pub radii: Option<Radii<'a>>,
    /// Whether the rim stands out from the part.
    pub raised: bool,
    /// Those of each side, by the place.
    pub crossings: [Vec<Crossing>; 2],
    /// Those of each side, by the place.
    pub rides: [Vec<Ride>; 2],
    /// Where a foot of each side is over a smooth edge of its face that does not end at the
    /// rim.
    pub overs: [Vec<Over>; 2],
    /// Where the feet of each side go over the seam of their face.
    pub throughs: [Vec<Through>; 2],
    /// Whether the ball at a place is the one whose walls' tangents cross straight across
    /// from it, not the one whose centre is ([`super::apex`]).
    pub by_apex: bool,
    pub tol: Tolerance,
}

pub(super) fn wrong(why: impl std::fmt::Display) -> OperationError {
    OperationError::InvalidGeometry(format!("a blend round a rim: {why}"))
}

pub(super) fn missing(what: &str) -> OperationError {
    wrong(format!("{what} is missing"))
}

/// `x` with `rows[i] . x = sides[i]`.
pub(super) fn solved(rows: [Vector3; 3], sides: [f64; 3]) -> Option<Vector3> {
    let [a, b, c] = rows;
    let (bc, ca, ab) = (b.cross(&c), c.cross(&a), a.cross(&b));
    let det = a.dot(&bc);
    if det.abs() <= 1e-9 {
        return None;
    }
    Some((bc * sides[0] + ca * sides[1] + ab * sides[2]) * (1.0 / det))
}

impl<'a> Path<'a> {
    pub(super) fn new(
        model: &'a BRepModel,
        course: Course,
        size: Size,
        named: &[EdgeId],
        tol: Tolerance,
    ) -> OperationResult<Self> {
        let radii = match (size.of_ball(), course.links.first()) {
            (Some(given), Some(link)) => Some(Radii::new(model, link.edge, given)?),
            _ => None,
        };
        let mut path = Path {
            model,
            radii,
            links: course.links,
            ends: None,
            size,
            raised: true,
            crossings: [Vec::new(), Vec::new()],
            rides: [Vec::new(), Vec::new()],
            overs: [Vec::new(), Vec::new()],
            throughs: [Vec::new(), Vec::new()],
            by_apex: false,
            tol,
        };
        if !course.closed {
            path.ends = Some([path.end(false, named)?, path.end(true, named)?]);
        }
        path.raised = path.is_raised()?;
        path.by_apex = path.misses_the_ball();
        path.find_crossings()?;
        path.find_overs()?;
        path.ends_square()?;
        path.find_throughs()?;
        path.find_rides()?;
        Ok(path)
    }

    /// The ball's radius at `place`; nothing where it is none.
    pub(super) fn radius(&self, place: f64) -> OperationResult<f64> {
        self.radii.as_ref().map_or(Ok(0.0), |radii| radii.at(place))
    }

    /// Of how many links the rim is: the places on it go from nothing to that.
    pub(super) fn round(&self) -> f64 {
        self.links.len() as f64
    }

    /// `place` as it is on the course: gone round where that is closed.
    pub(super) fn on_it(&self, place: f64) -> f64 {
        if let Some(ends) = self.ends {
            // Past an end that is trimmed it runs on.
            let runs = |e: usize| matches!(ends[e].1, End::Trim { .. });
            let low = if runs(0) { f64::NEG_INFINITY } else { 0.0 };
            let high = if runs(1) { f64::INFINITY } else { self.round() };
            place.clamp(low, high)
        } else {
            place.rem_euclid(self.round())
        }
    }

    /// The end of the course at its start, or at its `last` vertex.
    fn end(&self, last: bool, named: &[EdgeId]) -> OperationResult<(VertexId, End)> {
        let link = self.links[if last { self.links.len() - 1 } else { 0 }];
        let (from, to) = ends(self.model, link)?;
        let vertex = if last { to } else { from };
        let (p, way) = on(self.model, link, if last { 1.0 } else { 0.0 })?;
        let [mut a, mut b] = self.walls(link.sides)?;
        let (Some((_, a, _)), Some((_, b, _))) = (a.off(p), b.off(p)) else {
            return Err(wrong("a face has no normal at its end"));
        };
        if a.cross(&b).magnitude() <= SMOOTH && a.dot(&b) > 0.0 {
            return Ok((vertex, End::Vanishes));
        }
        let mut over = [0; 2];
        let mut on = [0; 2];
        for k in [0, 1] {
            let mut here = self.ending_at(link.sides[k], vertex);
            here.retain(|&e| e != link.edge);
            let [edge] = here[..] else {
                return Err(wrong("several faces meet at its end"));
            };
            let faces = find_adjacent_faces(self.model, edge);
            let other = faces.iter().find(|&&f| f != link.sides[k]);
            (over[k], on[k]) = (
                edge,
                *other.ok_or_else(|| wrong("a seam runs from its end"))?,
            );
        }
        if on[0] != on[1] {
            return Err(wrong("several faces meet at its end"));
        }
        let on = on[0];
        let with = match over.map(|e| named.contains(&e)) {
            [false, false] => None,
            [true, true] => return Err(wrong("three edges asked for meet at its end")),
            [first, _] => Some(usize::from(!first)),
        };
        let [mut cut, _] = self.walls([on; 2])?;
        let normal = cut.off(p).ok_or_else(|| missing("a normal"))?.1;
        let square = normal.cross(&way).magnitude() <= SMOOTH && cut.surface.type_name() == "Plane";
        Ok((
            vertex,
            if square && with.is_none() {
                End::Cut { on, over }
            } else {
                End::Trim { on, over, with }
            },
        ))
    }

    /// The edges of `face` that end at `vertex`.
    fn ending_at(&self, face: FaceId, vertex: VertexId) -> Vec<EdgeId> {
        let loops = self.model.faces.get(face).map(|f| f.all_loops());
        let loops = loops.unwrap_or_default().into_iter();
        let mut out: Vec<EdgeId> = loops
            .filter_map(|l| self.model.loops.get(l))
            .flat_map(|l| l.edges.iter().copied())
            .filter(|&e| {
                let e = self.model.edges.get(e);
                e.is_some_and(|e| e.start_vertex == vertex || e.end_vertex == vertex)
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Where the section at an end that is cut does not lie on the face that cuts it, it is
    /// trimmed by that face.
    fn ends_square(&mut self) -> OperationResult<()> {
        let Some(mut ends) = self.ends else {
            return Ok(());
        };
        for ((_, end), place) in ends.iter_mut().zip([0.0, self.round()]) {
            if let End::Cut { on, over } = *end {
                let faces = [self.face_at(0, place), self.face_at(1, place)];
                // A foot past the end of its wall is not held back to it.
                let section = self.section_by(faces, place, true)?;
                let [mut cut, _] = self.walls([on; 2])?;
                for p in [section.centre, section.feet[0], section.feet[1]] {
                    let off = cut.off(p).map(|o| o.0.abs());
                    if !off.is_some_and(|o| o <= self.tol.distance()) {
                        let with = None;
                        *end = End::Trim { on, over, with };
                    }
                }
            }
        }
        self.ends = Some(ends);
        Ok(())
    }

    pub(super) fn at(&self, place: f64) -> OperationResult<(Point3, Vector3)> {
        let place = self.on_it(place);
        if place < 0.0 || place > self.round() {
            return self.past(place);
        }
        let i = (place.floor() as usize).min(self.links.len() - 1);
        on(self.model, self.links[i], place - i as f64)
    }

    /// How far the rim goes by a link at its first end or its last.
    pub(super) fn speed(&self, e: usize) -> OperationResult<f64> {
        const STEP: f64 = 1e-4;
        let (link, f, g) = if e == 0 {
            (self.links[0], 0.0, STEP)
        } else {
            (self.links[self.links.len() - 1], 1.0, 1.0 - STEP)
        };
        let far = on(self.model, link, f)?
            .0
            .distance(&on(self.model, link, g)?.0)
            / STEP;
        if far <= self.tol.distance() {
            return Err(wrong("its edge stands still at its end"));
        }
        Ok(far)
    }

    /// The rim past its end at `place`: where its two faces going on would meet, in the
    /// plane square to the way it goes at the end.
    fn past(&self, place: f64) -> OperationResult<(Point3, Vector3)> {
        const STEPS: usize = 48;
        let e = usize::from(place > 0.0);
        let (link, beyond) = if e == 0 {
            (self.links[0], place)
        } else {
            (self.links[self.links.len() - 1], place - self.round())
        };
        let (end, way) = on(self.model, link, e as f64)?;
        let from = end + way * (self.speed(e)? * beyond);
        let mut walls = self.walls([self.rim_face(0, place), self.rim_face(1, place)])?;
        walls.iter_mut().for_each(|w| w.goes_on = true);
        let none = || wrong("its faces do not go on past its end");
        let mut p = from;
        let mut best: Option<(f64, Point3, Vector3)> = None;
        for _ in 0..STEPS {
            let [a, b] = &mut walls;
            let (da, na, _) = a.off(p).ok_or_else(none)?;
            let (db, nb, _) = b.off(p).ok_or_else(none)?;
            let short = [-da, -db, (from - p).dot(&way)];
            let gap = short.iter().fold(0.0_f64, |m, s| m.max(s.abs()));
            if best.is_none_or(|b| gap < b.0) {
                best = Some((gap, p, na.cross(&nb)));
            } else if gap <= 1e-3 * self.tol.distance() {
                break;
            }
            p = p + solved([na, nb, way], short).ok_or_else(none)?;
        }
        let (gap, p, on) = best.ok_or_else(none)?;
        if gap > 1e-3 * self.tol.distance() {
            return Err(none());
        }
        let on = on.normalize()?;
        Ok((p, if on.dot(&way) < 0.0 { -on } else { on }))
    }

    /// The place where the foot on side `k` comes to the edge that face ends at, by the
    /// blend's first end or its last.
    pub(super) fn lands(&self, k: usize, e: usize) -> OperationResult<f64> {
        let Some((vertex, End::Trim { on, over, .. })) = self.ends.map(|ends| ends[e]) else {
            return Err(wrong("an end of it is not trimmed"));
        };
        if self.overs[k].iter().any(|o| o.at_end(e)) {
            return self.comes_to(k, e, on);
        }
        let place = self.end_place(e);
        let face = self.face_at(k, place);
        self.crossed(
            k,
            Crossing {
                at: place,
                link: e * self.links.len(),
                vertex,
                over: over[k],
                faces: [face; 2],
            },
        )
    }

    /// Whether the edge stands out, the same all round.
    fn is_raised(&self) -> OperationResult<bool> {
        const LOOKS: usize = 8;
        let mut found = None;
        for (i, link) in self.links.iter().enumerate() {
            for j in 0..LOOKS {
                let place = i as f64 + (j as f64 + 0.5) / LOOKS as f64;
                let (p, way) = self.at(place)?;
                let mut walls = self.walls(link.sides)?;
                let mut out = walls.iter_mut().map(|w| w.off(p).map(|o| o.1));
                let (Some(Some(a)), Some(Some(b))) = (out.next(), out.next()) else {
                    return Err(wrong("a face has no normal at the rim"));
                };
                let turn = a.cross(&b).dot(&way);
                let touching = |(_, end): &(VertexId, End)| matches!(end, End::Vanishes);
                let dies_out = self.ends.is_some_and(|ends| ends.iter().any(touching));
                let least = if dies_out {
                    SMOOTH
                } else {
                    super::super::spine_solver::NEAR_FLUSH
                };
                if turn.abs() < least {
                    return Err(wrong("its faces are nearly flush somewhere along it"));
                }
                if *found.get_or_insert(turn > 0.0) != (turn > 0.0) {
                    return Err(wrong("it stands out in one place and in in another"));
                }
            }
        }
        found.ok_or_else(|| wrong("it has no edges"))
    }

    pub(super) fn walls(&self, faces: [FaceId; 2]) -> OperationResult<[Wall<'a>; 2]> {
        let [a, b] = faces.map(|face| Self::wall(self.model, face, self.tol));
        Ok([a?, b?])
    }

    /// `face` as a wall.
    pub(super) fn wall(
        model: &'a BRepModel,
        face: FaceId,
        tol: Tolerance,
    ) -> OperationResult<Wall<'a>> {
        let f = model.faces.get(face).ok_or_else(|| missing("a face"))?;
        let surface = model.surfaces.get(f.surface_id);
        Ok(Wall {
            surface: surface.ok_or_else(|| missing("a surface"))?,
            out: f.orientation.sign(),
            near: None,
            goes_on: false,
            tol,
        })
    }

    /// The section at `place`, with its feet on `faces`. By an end that is trimmed one may
    /// come past the face's own end before the other does: that much is cut off.
    pub(super) fn section(&self, faces: [FaceId; 2], place: f64) -> OperationResult<BallSection> {
        let trimmed = self.ends.is_some_and(|ends| {
            let last = place > 0.5 * self.round();
            matches!(ends[usize::from(last)].1, End::Trim { .. })
        });
        self.section_by(faces, place, trimmed)
    }

    /// The section at `place`, with its feet on `faces`, or where each is taken to go on
    /// flat past its surface's end, if it `goes_on`: for finding where a foot comes to the
    /// end, which is told from either side of it.
    fn section_by(
        &self,
        faces: [FaceId; 2],
        place: f64,
        goes_on: bool,
    ) -> OperationResult<BallSection> {
        if let Some(ends) = self.ends {
            let end = if place <= 0.0 { ends[0].1 } else { ends[1].1 };
            if matches!(end, End::Vanishes) && (place <= 0.0 || place >= self.round()) {
                return self.point(faces, place);
            }
        }
        let r = self.radius(place)?;
        let none = || {
            wrong(match self.size {
                Size::Ball(_) | Size::Smooth(..) => {
                    format!("a ball of {r} rests nowhere at some place of it")
                }
                _ => "one of its faces does not go that far back".to_string(),
            })
        };
        let (p, way) = self.at(place)?;
        let mut walls = self.walls(faces)?;
        // A size measured back along a face is looked for past its end too, and is to be
        // on it when found.
        let measured = matches!(self.size, Size::Back(_) | Size::Conic(..));
        let goes = |on: bool, walls: &mut [Wall<'a>; 2]| {
            walls.iter_mut().for_each(|w| w.goes_on = on);
        };
        goes(goes_on || measured, &mut walls);
        let at = place;
        match self.size {
            Size::Ball(_) | Size::Smooth(..) => {
                let [one, other] = &mut walls;
                let (a, b) = (one.off(p), other.off(p));
                let (Some((_, a, _)), Some((_, b, _))) = (a, b) else {
                    return Err(none());
                };
                // Inside of an edge that stands out, outside of one that stands in.
                let side = if self.raised { -1.0 } else { 1.0 };
                let from = p + (a + b) * (side * r / (1.0 + a.dot(&b)));
                let across = (p, way);
                let found = if self.by_apex {
                    self.ball_by_apex([one, other], across, r)
                } else {
                    self.ball([one, other], from, across, r)
                };
                let (centre, feet) = found.ok_or_else(none)?;
                Ok(BallSection { at, centre, feet })
            }
            Size::Back(_) | Size::Conic(..) => {
                let far = match self.size {
                    Size::Back(far) => far,
                    Size::Conic(far, _) => [far; 2],
                    Size::Ball(_) | Size::Smooth(..) => return Err(none()),
                };
                let [a, b] = &mut walls;
                let one = self.back(a, p, way, far[0], 1.0).ok_or_else(none)?;
                let other = self.back(b, p, way, far[1], -1.0).ok_or_else(none)?;
                let feet = [one, other];
                goes(goes_on, &mut walls);
                for (k, (wall, foot)) in walls.iter_mut().zip(feet).enumerate() {
                    let off = wall.off(foot).ok_or_else(none)?;
                    if off.0.abs() > self.tol.distance() {
                        tracing::debug!(
                            target: "geometry_engine::blend",
                            "side {k} at {place} of {}: {foot:?} is {off:?} off {:?}",
                            self.round(), wall.near
                        );
                        return Err(none());
                    }
                }
                // It lies in what it fills, or takes, from both its sides on.
                let side = if self.raised { -1.0 } else { 1.0 };
                for (k, wall) in walls.iter_mut().enumerate() {
                    let out = wall.off(feet[k]).ok_or_else(none)?.1;
                    let across = feet[1 - k] - feet[k];
                    if side * across.dot(&out) <= self.tol.distance() {
                        return Err(wrong("it is too large: it would cut into its own face"));
                    }
                }
                // A conic's middle pole, where its tangents at the feet cross.
                let centre = if let Size::Conic(..) = self.size {
                    let [a, b] = &mut walls;
                    let from = a.off(feet[0]).ok_or_else(none)?.1;
                    let onto = b.off(feet[1]).ok_or_else(none)?.1;
                    let sides = [from.dot(&(feet[0] - p)), onto.dot(&(feet[1] - p)), 0.0];
                    p + solved([from, onto, way], sides).ok_or_else(none)?
                } else {
                    p
                };
                Ok(BallSection { at, centre, feet })
            }
        }
    }

    /// The section at a place where its two faces touch: a point.
    fn point(&self, faces: [FaceId; 2], at: f64) -> OperationResult<BallSection> {
        let p = self.at(at)?.0;
        let [mut wall, _] = self.walls(faces)?;
        let out = wall.off(p).ok_or_else(|| missing("a normal"))?.1;
        let centre = match self.size {
            Size::Ball(_) => {
                let r = self.radius(at)?;
                p + out * if self.raised { -r } else { r }
            }
            _ => return Err(wrong("only a ball's round dies out where its faces touch")),
        };
        Ok(BallSection {
            at,
            centre,
            feet: [p; 2],
        })
    }

    /// What the foot on side `k` is on at `place`.
    pub(super) fn support(&self, k: usize, place: f64) -> Support {
        let place = self.on_it(place);
        let mut ride = self.rides[k].iter();
        let ride = ride.rfind(|r| r.span[0] <= place && place <= r.span[1]);
        ride.map_or(Support::Face(self.face_at(k, place)), |r| {
            Support::Edge(r.edge, r.face)
        })
    }

    /// The section at `place` on `supports`.
    pub(super) fn resting(
        &self,
        supports: [Support; 2],
        place: f64,
    ) -> OperationResult<BallSection> {
        let faces = supports.map(|s| match s {
            Support::Face(f) | Support::Edge(_, f) => f,
        });
        let started = self.section(faces, place)?;
        let Size::Ball(_) = self.size else {
            return Ok(started);
        };
        if supports.iter().all(|s| matches!(s, Support::Face(_))) {
            return Ok(started);
        }
        if self.by_apex {
            return Err(wrong(
                "an edge beside it is in its way where its ball hardly moves",
            ));
        }
        let r = self.radius(place)?;
        let [mut a, mut b] = self.walls(faces)?;
        let mut rails = [self.rail(supports[0])?, self.rail(supports[1])?];
        let [one, other] = &mut rails;
        let one: &mut dyn Off = match one {
            Some(rail) => rail,
            None => &mut a,
        };
        let other: &mut dyn Off = match other {
            Some(rail) => rail,
            None => &mut b,
        };
        let across = self.at(place)?;
        let found = self.ball([one, other], started.centre, across, r);
        let (centre, feet) = found.ok_or_else(|| {
            wrong(format!(
                "a ball of {r} rests nowhere on an edge beside it at some place"
            ))
        })?;
        Ok(BallSection {
            at: place,
            centre,
            feet,
        })
    }

    fn rail(&self, support: Support) -> OperationResult<Option<Rail<'a>>> {
        let Support::Edge(edge, _) = support else {
            return Ok(None);
        };
        Ok(Some(Rail {
            curve: self.curve_of(edge)?,
            side: if self.raised { -1.0 } else { 1.0 },
            tol: self.tol,
        }))
    }

    pub(super) fn curve_of(&self, edge: EdgeId) -> OperationResult<&'a dyn Curve> {
        let model: &'a BRepModel = self.model;
        let edge = model.edges.get(edge).ok_or_else(|| missing("an edge"))?;
        let curve = model.curves.get(edge.curve_id);
        curve.ok_or_else(|| missing("a curve"))
    }

    /// Where the ball of `r` rests on both `walls` with its centre straight across from
    /// the place on the rim, by Newton's method on how far it is off them, begun `from`
    /// near there.
    fn ball(
        &self,
        walls: [&mut dyn Off; 2],
        from: Point3,
        (p, way): (Point3, Vector3),
        r: f64,
    ) -> Option<(Point3, [Point3; 2])> {
        const STEPS: usize = 48;
        let [one, other] = walls;
        let side = if self.raised { -1.0 } else { 1.0 };
        let mut centre = from;
        let mut last = f64::INFINITY;
        let mut best = None;
        for _ in 0..STEPS {
            let (da, na, fa) = one.off(centre)?;
            let (db, nb, fb) = other.off(centre)?;
            let short = [side * r - da, side * r - db, -(centre - p).dot(&way)];
            let gap = short.iter().fold(0.0_f64, |m, s| m.max(s.abs()));
            // On to rounding, where no step helps any more.
            if gap < last {
                best = Some((gap, centre, [fa, fb]));
            } else if gap <= 1e-3 * self.tol.distance() {
                break;
            }
            last = last.min(gap);
            let step = solved([na, nb, way], short)?;
            let far = step.magnitude();
            centre = centre + if far > r { step * (r / far) } else { step };
        }
        let (gap, centre, feet) = best?;
        (gap <= 1e-3 * self.tol.distance()).then_some((centre, feet))
    }

    /// The place on `wall` straight across from `p`, `far` from it: to the left of the
    /// way for `side` 1, to the right for -1.
    fn back(
        &self,
        wall: &mut Wall<'_>,
        p: Point3,
        way: Vector3,
        far: f64,
        side: f64,
    ) -> Option<Point3> {
        const STEPS: usize = 48;
        let out = wall.off(p)?.1;
        let mut x = out.cross(&way).normalize().ok()? * (side * far);
        let mut last = f64::INFINITY;
        let mut best = None;
        for _ in 0..STEPS {
            let (off, normal, _) = wall.off(p + x)?;
            let long = x.magnitude();
            let short = [-off, -x.dot(&way), far - long];
            let gap = short.iter().fold(0.0_f64, |m, s| m.max(s.abs()));
            if gap < last {
                best = Some((gap, p + x));
            } else if gap <= 1e-3 * self.tol.distance() {
                break;
            }
            last = last.min(gap);
            let step = solved([normal, way, x * (1.0 / long)], short)?;
            let size = step.magnitude();
            x = x + if size > far {
                step * (far / size)
            } else {
                step
            };
        }
        let (gap, foot) = best?;
        (gap <= 1e-3 * self.tol.distance()).then_some(foot)
    }

    /// The face the blend's foot on side `k` is on at `place`.
    pub(super) fn face_at(&self, k: usize, place: f64) -> FaceId {
        let place = self.on_it(place);
        let over = self.overs[k].iter().find(|o| o.holds(place));
        over.map_or_else(|| self.rim_face(k, place), |o| o.beyond)
    }

    /// The face beside the rim on side `k` at `place`, or that it goes on as past an edge
    /// that ends there.
    pub(super) fn rim_face(&self, k: usize, place: f64) -> FaceId {
        let place = self.on_it(place);
        // While they are being settled one may have gone back past the start: not in turn.
        let last = |before: f64| {
            let all = self.crossings[k].iter().filter(|c| c.at <= before);
            all.max_by(|a, b| a.at.total_cmp(&b.at))
        };
        let around = || last(f64::INFINITY).filter(|_| self.ends.is_none());
        let before = last(place).or_else(around);
        before.map_or(self.links[0].sides[k], |c| c.faces[1])
    }

    fn find_crossings(&mut self) -> OperationResult<()> {
        let n = self.links.len();
        let rim: HashSet<EdgeId> = self.links.iter().map(|l| l.edge).collect();
        for i in usize::from(self.ends.is_some())..n {
            let (before, link) = (self.links[(i + n - 1) % n], self.links[i]);
            let vertex = ends(self.model, link)?.0;
            for k in [0, 1] {
                let faces = [before.sides[k], link.sides[k]];
                let bounds = |face: FaceId| -> HashSet<EdgeId> {
                    let all = self.ending_at(face, vertex).into_iter();
                    all.filter(|e| !rim.contains(e)).collect()
                };
                let shared: Vec<EdgeId> = bounds(faces[0])
                    .intersection(&bounds(faces[1]))
                    .copied()
                    .collect();
                let over = match shared[..] {
                    [] if faces[0] == faces[1] => continue,
                    [over] => over,
                    _ => return Err(wrong("several edges end at one place of it")),
                };
                self.crossings[k].push(Crossing {
                    at: i as f64,
                    link: i,
                    vertex,
                    over,
                    faces,
                });
            }
        }
        self.settle_crossings()?;
        for k in [0, 1] {
            for c in &self.crossings[k] {
                self.goes_on_smoothly(k, *c)?;
            }
        }
        Ok(())
    }

    /// Works out where the crossings are: where one is moves the ball for the others, by
    /// less each time.
    pub(super) fn settle_crossings(&mut self) -> OperationResult<()> {
        const ROUNDS: usize = 16;
        for round in 0..ROUNDS {
            let mut moved = 0.0_f64;
            for k in [0, 1] {
                for j in 0..self.crossings[k].len() {
                    let was = self.crossings[k][j];
                    let at = self.crossed(k, was)?;
                    let by = (at - was.at).abs();
                    moved = moved.max(by.min((self.round() - by).abs()));
                    self.crossings[k][j].at = at;
                }
            }
            if moved <= 1e-13 * self.round() {
                break;
            }
            if round + 1 == ROUNDS {
                return Err(wrong("where it goes from face to face does not settle"));
            }
        }
        for side in &mut self.crossings {
            side.sort_by(|a, b| a.at.total_cmp(&b.at));
        }
        Ok(())
    }

    /// Where the foot on side `k` comes over the edge of `c`.
    fn crossed(&self, k: usize, c: Crossing) -> OperationResult<f64> {
        let edge = self
            .model
            .edges
            .get(c.over)
            .ok_or_else(|| missing("an edge"))?;
        let curve = self
            .model
            .curves
            .get(edge.curve_id)
            .ok_or_else(|| missing("a curve"))?;
        // An arc's circle all round: the edge may have to go on past its end to the blend.
        let round = curve.as_any().downcast_ref::<Arc>().map(|arc| Arc {
            sweep_angle: std::f64::consts::TAU.copysign(arc.sweep_angle),
            ..arc.clone()
        });
        let curve = round.as_ref().map_or(curve, |arc| arc as &dyn Curve);
        let from = c.link as f64;
        let way = self.at(from)?.1;
        // How far past the edge it is, seen along the rim.
        let seen_on = |face: FaceId, place: f64| -> OperationResult<Option<f64>> {
            let mut faces = [self.face_at(0, place), self.face_at(1, place)];
            faces[k] = face;
            let Ok(section) = self.section_by(faces, place, true) else {
                return Ok(None);
            };
            let foot = section.feet[k];
            let (t, near) = curve.closest_point(&foot, self.tol)?;
            let along = curve.tangent_at(t)?;
            let across = way - along * (way.dot(&along) / along.dot(&along));
            Ok(Some((foot - near).dot(&across)))
        };
        // Past, where the first face does not go so far. One that ends at the edge holds
        // the foot there, and the other face tells how far past it goes.
        let past = |place: f64| -> OperationResult<f64> {
            let Some(first) = seen_on(c.faces[0], place)? else {
                return Ok(f64::INFINITY);
            };
            if first.abs() > self.tol.distance() || c.faces[0] == c.faces[1] {
                return Ok(first);
            }
            let next = seen_on(c.faces[1], place)?;
            Ok(next.filter(|n| n.abs() > first.abs()).unwrap_or(first))
        };
        let here = past(from)?;
        if here == 0.0 {
            return Ok(from);
        }
        let ahead = if here < 0.0 { 1.0 } else { -1.0 };
        let (mut low, mut high) = (0.0_f64, 1e-6_f64);
        loop {
            let beyond =
                self.ends.is_some() && self.on_it(from + ahead * high) != from + ahead * high;
            if high > 0.5 * self.round() || beyond {
                return Err(wrong("an edge that ends at it is too short for it"));
            }
            if (past(from + ahead * high)? < 0.0) != (here < 0.0) {
                break;
            }
            low = high;
            high *= 2.0;
        }
        for _ in 0..80 {
            let middle = 0.5 * (low + high);
            if middle <= low || middle >= high {
                break;
            }
            if (past(from + ahead * middle)? < 0.0) == (here < 0.0) {
                low = middle;
            } else {
                high = middle;
            }
        }
        Ok(self.on_it(from + ahead * 0.5 * (low + high)))
    }

    pub(super) fn goes_on_smoothly(&self, k: usize, c: Crossing) -> OperationResult<()> {
        if c.faces[0] == c.faces[1] {
            return Ok(());
        }
        let mut faces = [self.face_at(0, c.at), self.face_at(1, c.at)];
        faces[k] = c.faces[0];
        let foot = self.section_by(faces, c.at, true)?.feet[k];
        let [mut one, mut other] = self.walls(c.faces)?;
        let (Some((_, a, _)), Some((off, b, _))) = (one.off(foot), other.off(foot)) else {
            return Err(wrong("a face has no normal beside it"));
        };
        tracing::debug!(
            target: "geometry_engine::blend",
            "from face {} to {} at {}: {off:.1e} off, turned by {:.1e}",
            c.faces[0], c.faces[1], c.at, a.cross(&b).magnitude()
        );
        if off.abs() > self.tol.distance() || a.cross(&b).magnitude() > SMOOTH || a.dot(&b) < 0.0 {
            // Past the end of a face they may well part: then it is that which is in the way.
            self.section_by(faces, c.at, false)?;
            return Err(wrong(format!(
                "faces {} and {} beside it do not go on into one another smoothly",
                c.faces[0], c.faces[1]
            )));
        }
        Ok(())
    }
}

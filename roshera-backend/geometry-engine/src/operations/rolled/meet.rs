//! Where a blend's end is not cut square by a flat face: it runs on past the end of its
//! edge and is trimmed there, by the face at the end or by the blend that runs on past the
//! same corner from the other side.
//!
//! At a corner of three edges two of which are blended, the two blends share a face, and
//! meet from where their sides on it cross along a crease. One of them comes less far along
//! the third edge than the other: past where the crease comes to that one's side, the other
//! is trimmed by the wall there, as it would be by a face at its end.
//!
//! Where a corner is is worked out on the sections themselves; the curves the blends are
//! trimmed along lie on their surfaces as they are made.

use super::course::{ends, Course, End};
use super::path::{missing, wrong, Path, Size};
use super::strips::Strip;
use crate::math::spline_fit::interpolate;
use crate::math::{Point3, Tolerance, Vector3};
use crate::operations::OperationResult;
use crate::primitives::curve::{Curve, NurbsCurve};
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::BallSection;
use crate::primitives::surface::Surface;
use crate::primitives::topology_builder::BRepModel;

/// How one end of a blend is trimmed.
#[derive(Clone, Debug)]
pub(super) struct Trim {
    /// Where its sides end, by the place on the rim, and at which of the points.
    pub places: [f64; 2],
    pub points: [usize; 2],
    /// The legs from its first side to its second, and whether each is gone its own way.
    pub legs: Vec<(usize, bool)>,
    /// Whether it cuts off the edges its two sides end at.
    pub cuts: [bool; 2],
}

/// What a leg is on beside the end of one blend.
#[derive(Clone, Copy, Debug)]
enum Other {
    Blend(usize, usize),
    Face(FaceId),
}

/// A piece of the line an end is trimmed along: on the blend of a path at one of its ends,
/// and on what trims it there.
#[derive(Clone, Copy, Debug)]
struct Leg {
    of: (usize, usize),
    by: Other,
    from: usize,
    to: usize,
}

/// A face that gets a leg between two of the points in its boundary.
#[derive(Clone, Copy, Debug)]
pub(super) struct Gap {
    pub face: FaceId,
    pub points: [usize; 2],
    pub leg: usize,
}

/// All the trimmed ends of blends that meet one another.
#[derive(Default)]
pub(super) struct Corners {
    pub points: Vec<Point3>,
    legs: Vec<Leg>,
    pub gaps: Vec<Gap>,
    /// By the path and its end.
    pub trims: Vec<[Option<Trim>; 2]>,
    /// The places each of them has to reach there.
    reach: Vec<[Vec<f64>; 2]>,
}

/// The courses that end at a corner another of them ends at, together.
pub(super) fn grouped(
    model: &BRepModel,
    courses: Vec<Course>,
) -> OperationResult<Vec<Vec<Course>>> {
    let mut out: Vec<(Vec<u32>, Vec<Course>)> = Vec::new();
    for course in courses {
        let mut at = Vec::new();
        if !course.closed {
            let (first, last) = (course.links[0], course.links[course.links.len() - 1]);
            at = vec![ends(model, first)?.0, ends(model, last)?.1];
        }
        let mut all = vec![course];
        let (with, apart): (Vec<_>, Vec<_>) = out
            .into_iter()
            .partition(|(here, _)| here.iter().any(|v| at.contains(v)));
        out = apart;
        for (here, own) in with {
            at.extend(here);
            all.splice(0..0, own);
        }
        out.push((at, all));
    }
    Ok(out.into_iter().map(|g| g.1).collect())
}

/// Two unknowns by Newton's method on two values `off` gives, begun at `from`; each step is
/// halved until it brings them nearer to nothing, which is to be `near`.
fn solved(
    off: impl Fn([f64; 2]) -> OperationResult<[f64; 2]>,
    from: [f64; 2],
    near: f64,
) -> OperationResult<[f64; 2]> {
    const STEPS: usize = 60;
    const H: f64 = 1e-5;
    // Of a link: no corner is farther from its edge's end than the edge is long.
    const FAR: f64 = 0.25;
    let size = |f: [f64; 2]| f[0].abs().max(f[1].abs());
    let mut at = from;
    let mut here = off(at)?;
    for _ in 0..STEPS {
        if size(here) <= near {
            return Ok(at);
        }
        let by = |i: usize| -> OperationResult<[f64; 2]> {
            let mut more = at;
            let mut less = at;
            more[i] += H;
            less[i] -= H;
            let (more, less) = (off(more)?, off(less)?);
            Ok([0, 1].map(|j| (more[j] - less[j]) / (2.0 * H)))
        };
        let (a, b) = (by(0)?, by(1)?);
        let det = a[0] * b[1] - a[1] * b[0];
        if det.abs() <= f64::MIN_POSITIVE {
            break;
        }
        let mut step = [
            (here[1] * b[0] - here[0] * b[1]) / det,
            (here[0] * a[1] - here[1] * a[0]) / det,
        ];
        let long = size(step);
        if long > FAR {
            step = step.map(|s| s * FAR / long);
        }
        let mut nearer = None;
        for _ in 0..30 {
            let next = [at[0] + step[0], at[1] + step[1]];
            if let Ok(there) = off(next) {
                if size(there) < size(here) {
                    nearer = Some((next, there));
                    break;
                }
            }
            step = step.map(|s| 0.5 * s);
        }
        let Some((next, there)) = nearer else {
            break;
        };
        (at, here) = (next, there);
    }
    Err(wrong(
        "the blends that run on past a corner of it do not meet",
    ))
}

impl Corners {
    /// Where the ends of `paths` that are not cut square are trimmed.
    pub(super) fn of(paths: &[Path<'_>]) -> OperationResult<Self> {
        let mut all = Corners {
            trims: vec![[None, None]; paths.len()],
            reach: vec![[Vec::new(), Vec::new()]; paths.len()],
            ..Self::default()
        };
        for (i, path) in paths.iter().enumerate() {
            for e in [0, 1] {
                let Some((vertex, End::Trim { on, over, with })) = path.ends.map(|ends| ends[e])
                else {
                    continue;
                };
                if all.trims[i][e].is_some() {
                    continue;
                }
                let Some(k) = with else {
                    all.by_a_face(paths, (i, e), on)?;
                    continue;
                };
                let mut others = (0..paths.len()).flat_map(|j| [(j, 0), (j, 1)]);
                let other = others.find(|&(j, f)| {
                    let there = paths[j].ends.map(|ends| ends[f].0);
                    let links = &paths[j].links;
                    let link = links[if f == 0 { 0 } else { links.len() - 1 }];
                    (j, f) != (i, e) && there == Some(vertex) && link.edge == over[k]
                });
                let other = other.ok_or_else(|| wrong("a blend that meets it is missing"))?;
                all.by_another(paths, [(i, e), other])?;
            }
        }
        Ok(all)
    }

    /// The points each leg goes between.
    pub(super) fn leg_ends(&self) -> impl Iterator<Item = [usize; 2]> + '_ {
        self.legs.iter().map(|l| [l.from, l.to])
    }

    fn point(&mut self, p: Point3) -> usize {
        self.points.push(p);
        self.points.len() - 1
    }

    fn leg(&mut self, of: (usize, usize), by: Other, from: usize, to: usize) -> usize {
        self.legs.push(Leg { of, by, from, to });
        self.legs.len() - 1
    }

    /// The end of one blend on the face `on`.
    fn by_a_face(
        &mut self,
        paths: &[Path<'_>],
        (i, e): (usize, usize),
        on: FaceId,
    ) -> OperationResult<()> {
        let path = &paths[i];
        let places = [path.lands(0, e)?, path.lands(1, e)?];
        let points = [
            self.point(path.foot(0, places[0])?),
            self.point(path.foot(1, places[1])?),
        ];
        let leg = self.leg((i, e), Other::Face(on), points[0], points[1]);
        self.gaps.push(Gap {
            face: on,
            points,
            leg,
        });
        self.reach[i][e] = places.to_vec();
        self.trims[i][e] = Some(Trim {
            places,
            points,
            legs: vec![(leg, true)],
            cuts: [true; 2],
        });
        Ok(())
    }

    /// Two that run on past one corner.
    fn by_another(&mut self, paths: &[Path<'_>], both: [(usize, usize); 2]) -> OperationResult<()> {
        let end = |(i, e): (usize, usize)| match paths[i].ends.map(|ends| ends[e]) {
            Some((vertex, End::Trim { on, over, with })) => {
                let shared = with.ok_or_else(|| wrong("two of it meet on no face of both"))?;
                Ok((vertex, on, over, shared))
            }
            _ => Err(wrong("one of two that meet at a corner ends otherwise")),
        };
        let ends = [end(both[0])?, end(both[1])?];
        let path = |n: usize| &paths[both[n].0];
        let tol = path(0).tol;
        if [0, 1]
            .iter()
            .any(|&n| matches!(path(n).size, Size::Smooth(..)))
        {
            return Err(wrong(
                "two sections that bend as their faces do are not trimmed against each other",
            ));
        }
        let shared = [ends[0].3, ends[1].3];
        let third = [ends[0].2[1 - shared[0]], ends[1].2[1 - shared[1]]];
        if path(0).raised != path(1).raised || third[0] != third[1] {
            return Err(wrong("a raised and a hollow edge meet at a corner of it"));
        }
        let start = |n: usize| path(n).end_place(both[n].1);

        // Where their sides on the face of both cross.
        let ways = [path(0).at(start(0))?.1, path(1).at(start(1))?.1];
        let near = 1e-3 * tol.distance();
        let apart = |at: [f64; 2]| -> OperationResult<[f64; 2]> {
            let off = path(0).foot(shared[0], at[0])? - path(1).foot(shared[1], at[1])?;
            Ok([off.dot(&ways[0]), off.dot(&ways[1])])
        };
        let crossed = solved(apart, [start(0), start(1)], near)?;
        let [one, other] = [0, 1].map(|n| path(n).foot(shared[n], crossed[n]));
        let (one, other) = (one?, other?);
        if one.distance(&other) > tol.distance() {
            return Err(wrong(
                "the blends that meet at a corner of it do not cross there",
            ));
        }
        let first = self.point(one);

        // How far each comes along the third edge.
        let lands = [0, 1].map(|n| path(n).lands(1 - shared[n], both[n].1));
        let lands = [lands[0].clone()?, lands[1].clone()?];
        let feet = [0, 1].map(|n| path(n).foot(1 - shared[n], lands[n]));
        let feet = [feet[0].clone()?, feet[1].clone()?];
        let corner = path(0).at(start(0))?.0;
        let far = feet.map(|p| p.distance(&corner));
        let high = usize::from(far[1] > far[0]);
        let low = 1 - high;
        let last = self.point(feet[high]);
        let mut chain = Vec::new();
        let mut reach = [0, 1].map(|n| vec![crossed[n], lands[n]]);
        let mut low_ends = (last, lands[low]);
        if feet[0].distance(&feet[1]) <= tol.distance() {
            chain.push(self.leg(
                both[high],
                Other::Blend(both[low].0, both[low].1),
                first,
                last,
            ));
        } else {
            let on = |at: [f64; 2]| -> OperationResult<[f64; 2]> {
                let foot = path(low).foot(1 - shared[low], at[0])?;
                let (_, way) = path(high).at(at[1])?;
                let section = path(high).section_at(at[1])?;
                Ok(path(high).off_section(foot, &section, way))
            };
            let at = solved(on, [lands[low], lands[high]], near)?;
            let middle = self.point(path(low).foot(1 - shared[low], at[0])?);
            chain.push(self.leg(
                both[high],
                Other::Blend(both[low].0, both[low].1),
                first,
                middle,
            ));
            let wall = ends[high].1;
            let leg = self.leg(both[high], Other::Face(wall), middle, last);
            chain.push(leg);
            self.gaps.push(Gap {
                face: wall,
                points: [middle, last],
                leg,
            });
            reach[low].push(at[0]);
            reach[high].push(at[1]);
            low_ends = (middle, at[0]);
        }
        for n in [low, high] {
            let (point, place) = if n == high {
                (last, lands[high])
            } else {
                low_ends
            };
            let legs = if n == high { &chain[..] } else { &chain[..1] };
            let mut legs: Vec<(usize, bool)> = legs.iter().map(|&l| (l, true)).collect();
            let (mut points, mut places) = ([first, point], [crossed[n], place]);
            // The third edge is cut once, where the one that comes farther ends on it.
            let mut cuts = [false, n == high];
            if shared[n] == 1 {
                legs = legs.into_iter().rev().map(|(l, _)| (l, false)).collect();
                points.reverse();
                places.reverse();
                cuts.reverse();
            }
            let (i, e) = both[n];
            self.reach[i][e] = std::mem::take(&mut reach[n]);
            self.trims[i][e] = Some(Trim {
                places,
                points,
                legs,
                cuts,
            });
        }
        Ok(())
    }

    /// From where to where the blend of path `i` is made, to go `more` past its ends.
    pub(super) fn extent(&self, i: usize, path: &Path<'_>, more: f64) -> OperationResult<[f64; 2]> {
        let mut out = [0.0, path.round()];
        for e in [0, 1] {
            if self.trims[i][e].is_none() {
                continue;
            }
            let side = if e == 0 { -1.0 } else { 1.0 };
            let far = self.reach[i][e].iter().map(|p| p * side);
            let far = far.fold(f64::NEG_INFINITY, f64::max);
            let place = far * side;
            let size = path.reaches(place)?;
            out[e] = place + side * more * size / path.speed(e)?;
        }
        Ok(out)
    }

    /// The legs' curves, from the one of their points to the other, on `strips`, those of
    /// each path in turn.
    pub(super) fn curves(
        &self,
        paths: &[Path<'_>],
        strips: &[&[Strip]],
        tol: Tolerance,
    ) -> OperationResult<Vec<NurbsCurve>> {
        let strip = |(i, e): (usize, usize)| {
            let all = strips.get(i);
            let strip = all.and_then(|all| if e == 0 { all.first() } else { all.last() });
            strip.ok_or_else(|| missing("a strip"))
        };
        for (i, trims) in self.trims.iter().enumerate() {
            for (e, trim) in trims.iter().enumerate() {
                let Some(trim) = trim else { continue };
                let span = strip((i, e))?.span;
                if trim.places.iter().any(|p| *p < span[0] || *p > span[1]) {
                    return Err(wrong("it goes from face to face where its end is trimmed"));
                }
            }
        }
        let curve = |leg: &Leg| -> OperationResult<NurbsCurve> {
            let ends = [self.points[leg.from], self.points[leg.to]];
            let on = Sheet::new(strip(leg.of)?.surface.as_ref(), ends)?;
            let by = match leg.by {
                Other::Blend(i, e) => Sheet::new(strip((i, e))?.surface.as_ref(), ends)?,
                Other::Face(f) => {
                    let [wall, _] = paths[leg.of.0].walls([f; 2])?;
                    Sheet::new(wall.surface, ends)?
                }
            };
            along_both(&on, &by, ends, tol)
        };
        self.legs.iter().map(curve).collect()
    }
}

/// A surface a leg lies on, with where its two ends are on it.
struct Sheet<'a> {
    surface: &'a dyn Surface,
    ends: [[f64; 2]; 2],
    /// How far round it goes, by each of its two ways.
    period: [Option<f64>; 2],
    bounds: [(f64, f64); 2],
}

impl<'a> Sheet<'a> {
    fn new(surface: &'a dyn Surface, ends: [Point3; 2]) -> OperationResult<Self> {
        let at = |p: Point3| surface.exact_uv(&p).map(|(u, v)| [u, v]);
        let mut ends = [at(ends[0])?, at(ends[1])?];
        let (u, v) = surface.parameter_bounds();
        let bounds = [u, v];
        let closed = [surface.is_closed_u(), surface.is_closed_v()];
        let period = [0, 1].map(|i| closed[i].then(|| bounds[i].1 - bounds[i].0));
        // The short way round.
        for i in [0, 1] {
            if let Some(whole) = period[i].filter(|w| w.is_finite() && *w > 0.0) {
                ends[1][i] -= ((ends[1][i] - ends[0][i]) / whole).round() * whole;
            }
        }
        Ok(Sheet {
            surface,
            ends,
            period,
            bounds,
        })
    }

    fn between(&self, f: f64) -> [f64; 2] {
        [0, 1].map(|i| self.ends[0][i] + (self.ends[1][i] - self.ends[0][i]) * f)
    }

    fn at(&self, uv: [f64; 2]) -> Option<(Point3, Vector3, Vector3)> {
        let [u, v] = [0, 1].map(|i| {
            let (low, _) = self.bounds[i];
            self.period[i].map_or(uv[i], |whole| low + (uv[i] - low).rem_euclid(whole))
        });
        self.surface.partials_at(u, v).ok()
    }

    /// `uv` where the surface ends at its own bounds.
    fn kept(&self, uv: [f64; 2]) -> [f64; 2] {
        let sheet = matches!(
            self.surface.surface_type(),
            crate::primitives::surface::SurfaceType::NURBS
                | crate::primitives::surface::SurfaceType::Ruled
        );
        [0, 1].map(|i| {
            if sheet && self.period[i].is_none() {
                uv[i].clamp(self.bounds[i].0, self.bounds[i].1)
            } else {
                uv[i]
            }
        })
    }
}

/// `x` with `rows . x = sides`, by elimination; `None` where the rows are not apart.
fn eliminated(mut rows: [[f64; 5]; 4]) -> Option<[f64; 4]> {
    for i in 0..4 {
        let best = (i..4).max_by(|a, b| rows[*a][i].abs().total_cmp(&rows[*b][i].abs()))?;
        rows.swap(i, best);
        let pivot = rows[i][i];
        if pivot.abs() <= f64::MIN_POSITIVE {
            return None;
        }
        let row = rows[i];
        for below in rows.iter_mut().skip(i + 1) {
            let by = below[i] / pivot;
            for (x, y) in below.iter_mut().zip(row) {
                *x -= by * y;
            }
        }
    }
    let mut x = [0.0; 4];
    for i in (0..4).rev() {
        let sum: f64 = (i + 1..4).map(|j| rows[i][j] * x[j]).sum();
        x[i] = (rows[i][4] - sum) / rows[i][i];
    }
    Some(x)
}

/// The curve two surfaces share between `ends`, which are on both, through its points in
/// planes square to the straight way from the one to the other.
fn along_both(
    one: &Sheet<'_>,
    other: &Sheet<'_>,
    ends: [Point3; 2],
    tol: Tolerance,
) -> OperationResult<NurbsCurve> {
    const PIECES: usize = 4;
    const HALVINGS: usize = 8;
    const DEGREE: usize = 3;
    let chord = ends[1] - ends[0];
    let long = chord.magnitude();
    let lost = || wrong("the line a trimmed end of it goes along is not found");
    if long <= tol.distance() {
        return Err(wrong("a trimmed end of it is no longer than the tolerance"));
    }
    let way = chord * (1.0 / long);
    // Where it is in the plane `f` of the way along, begun from beside it.
    let at = |f: f64, from: [[f64; 2]; 2]| -> Option<([[f64; 2]; 2], Point3)> {
        const STEPS: usize = 60;
        let plane = ends[0] + chord * f;
        let mut uv = from;
        let mut best: Option<(f64, [[f64; 2]; 2], Point3)> = None;
        for _ in 0..STEPS {
            let (p, pu, pv) = one.at(uv[0])?;
            let (q, qu, qv) = other.at(uv[1])?;
            let gap = q - p;
            let short = (plane - p).dot(&way);
            let off = gap.magnitude().max(short.abs());
            match &best {
                Some((was, ..)) if off >= *was && *was <= 1e-3 * tol.distance() => break,
                Some((was, ..)) if off >= *was => {}
                _ => best = Some((off, uv, p + gap * 0.5)),
            }
            let step = eliminated([
                [pu.x, pv.x, -qu.x, -qv.x, gap.x],
                [pu.y, pv.y, -qu.y, -qv.y, gap.y],
                [pu.z, pv.z, -qu.z, -qv.z, gap.z],
                [pu.dot(&way), pv.dot(&way), 0.0, 0.0, short],
            ])?;
            let moved = (pu * step[0] + pv * step[1]).magnitude();
            let less = if moved > 0.25 * long {
                0.25 * long / moved
            } else {
                1.0
            };
            uv = [
                one.kept([uv[0][0] + step[0] * less, uv[0][1] + step[1] * less]),
                other.kept([uv[1][0] + step[2] * less, uv[1][1] + step[3] * less]),
            ];
        }
        let (off, uv, p) = best?;
        // Not back the other way, or off along something else they share.
        let near = p.distance(&plane) <= long;
        (off <= 1e-2 * tol.distance() && near).then_some((uv, p))
    };
    type Told = (f64, [[f64; 2]; 2], Point3);
    let start: Told = (0.0, [one.ends[0], other.ends[0]], ends[0]);
    let stop: Told = (1.0, [one.ends[1], other.ends[1]], ends[1]);
    let mut told = vec![start];
    for i in 1..PIECES {
        let f = i as f64 / PIECES as f64;
        let (uv, p) = at(f, [one.between(f), other.between(f)]).ok_or_else(lost)?;
        told.push((f, uv, p));
    }
    told.push(stop);
    let through = |told: &[Told]| -> OperationResult<NurbsCurve> {
        let points: Vec<Point3> = told.iter().map(|t| t.2).collect();
        let places: Vec<f64> = told.iter().map(|t| t.0).collect();
        let (poles, knots) = interpolate(&points, &places, DEGREE)?;
        let ones = vec![1.0; poles.len()];
        Ok(NurbsCurve::new(DEGREE, poles, ones, knots)?)
    };
    let mut off = f64::INFINITY;
    for _ in 0..HALVINGS {
        let curve = through(&told)?;
        off = 0.0;
        let mut all = Vec::with_capacity(2 * told.len());
        for pair in told.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let f = 0.5 * (a.0 + b.0);
            let from = [0, 1].map(|s| [0, 1].map(|i| 0.5 * (a.1[s][i] + b.1[s][i])));
            let (uv, p) = at(f, from).ok_or_else(lost)?;
            off = off.max(curve.point_at(f)?.distance(&p));
            all.extend([a, (f, uv, p)]);
        }
        all.push(stop);
        told = all;
        if off <= tol.distance() {
            return through(&told);
        }
    }
    Err(wrong(format!(
        "the line a trimmed end of it goes along stays {off:.1e} off the one worked out"
    )))
}

/// The curve the surfaces of two `faces` share between `ends`, which are on both.
pub(super) fn shared_by(
    model: &BRepModel,
    faces: [FaceId; 2],
    ends: [Point3; 2],
    tol: Tolerance,
) -> OperationResult<NurbsCurve> {
    let sheet = |face: FaceId| {
        let surface = model.faces.get(face).map(|f| f.surface_id);
        let surface = surface.and_then(|s| model.surfaces.get(s));
        Sheet::new(surface.ok_or_else(|| missing("a surface"))?, ends)
    };
    along_both(&sheet(faces[0])?, &sheet(faces[1])?, ends, tol)
}

impl Path<'_> {
    /// The place of its first end or its last.
    pub(super) fn end_place(&self, e: usize) -> f64 {
        if e == 0 {
            0.0
        } else {
            self.round()
        }
    }

    pub(super) fn section_at(&self, place: f64) -> OperationResult<BallSection> {
        self.section([self.face_at(0, place), self.face_at(1, place)], place)
    }

    /// The foot on side `k` at `place`.
    pub(super) fn foot(&self, k: usize, place: f64) -> OperationResult<Point3> {
        Ok(self.section_at(place)?.feet[k])
    }

    /// How large the section at `place` is.
    fn reaches(&self, place: f64) -> OperationResult<f64> {
        let rim = self.at(place)?.0;
        let feet = self.section_at(place)?.feet;
        Ok(feet[0].distance(&rim).max(feet[1].distance(&rim)))
    }

    /// How far `p` is off the plane of `section`, square to `way`, and off its outline.
    fn off_section(&self, p: Point3, section: &BallSection, way: Vector3) -> [f64; 2] {
        let [a, b] = section.feet;
        let along = (p - a).dot(&way);
        let off = match self.size {
            Size::Ball(_) => p.distance(&section.centre) - a.distance(&section.centre),
            // One that bends as its faces do meets no other: its chord stands for it.
            Size::Back(_) | Size::Smooth(..) => {
                let square = (b - a).cross(&way);
                (p - a).dot(&square) / square.magnitude().max(f64::MIN_POSITIVE)
            }
            Size::Conic(far, w) => {
                // By its shares of the two feet and the pole between, `y^2 = 4 w^2 x z`.
                let (e, f, q) = (a - section.centre, b - section.centre, p - section.centre);
                let square = e.cross(&f);
                let whole = square.dot(&square).max(f64::MIN_POSITIVE);
                let x = q.cross(&f).dot(&square) / whole;
                let z = e.cross(&q).dot(&square) / whole;
                let y = 1.0 - x - z;
                (y * y - 4.0 * w * w * x * z) * far
            }
        };
        [along, off]
    }
}

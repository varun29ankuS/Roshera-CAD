//! The strips of surface through a blend's sections, each off them by less than the
//! tolerance between the places they were worked out at.

use super::path::{wrong, Path, Size};
use super::smooth::{Smooth, ACROSS, DEGREE_ACROSS};
use crate::math::nurbs::NurbsSurface;
use crate::math::spline_fit::interpolate;
use crate::math::Point3;
use crate::operations::OperationResult;
use crate::primitives::curve::{Curve, NurbsCurve};
use crate::primitives::fillet_surfaces::{BallSection, VariableRadiusFillet};
use crate::primitives::surface::{GeneralNurbsSurface, RuledSurface, Surface};

/// A piece of the blend, with one face.
pub(super) struct Strip {
    pub surface: Box<dyn Surface>,
    /// Along the first face and along the second, by the place on the rim.
    pub rails: [Box<dyn Curve>; 2],
    pub span: [f64; 2],
    /// The sections it was worked out at, one after the other.
    pub marks: Vec<Mark>,
}

/// A section, and the place on the rim it is straight across from.
pub(super) struct Mark {
    pub section: BallSection,
    pub rim: Point3,
    /// Whether it is a ball's.
    pub ball: bool,
}

impl Path<'_> {
    /// The blend in strips, one from each place where a side goes from face to face to the
    /// next; where the course is not closed, from the first place of `extent` to the last.
    pub(super) fn strips(&self, extent: [f64; 2]) -> OperationResult<Vec<Strip>> {
        let round = self.round();
        let some = self.crossings.iter().find(|c| !c.is_empty());
        let mut joints: Vec<f64> = match some {
            Some(all) => all.iter().map(|c| c.at).collect(),
            None => (0..self.links.len()).map(|i| i as f64).collect(),
        };
        if self.ends.is_some() {
            joints = self.crossings[0].iter().map(|c| c.at).collect();
            if joints.iter().any(|at| *at <= extent[0] || *at >= extent[1]) {
                return Err(wrong("it goes from face to face past its end"));
            }
            joints.extend(extent);
            joints.sort_by(f64::total_cmp);
        } else {
            if let [one] = joints[..] {
                joints.push((one + 0.5 * round).rem_euclid(round));
            }
            joints.sort_by(f64::total_cmp);
            joints.push(joints[0] + round);
        }
        let ridden = |at: &f64| {
            let place = self.on_it(*at);
            let mut rides = self.rides.iter().flatten();
            rides.any(|r| r.span[0] <= place && place <= r.span[1])
        };
        if joints.iter().any(ridden) {
            return Err(wrong("two of its faces would meet on an edge beside it"));
        }
        joints
            .windows(2)
            .map(|w| self.strip([w[0], w[1]]))
            .collect()
    }

    fn strip(&self, span: [f64; 2]) -> OperationResult<Strip> {
        // It bends otherwise from one face to the next, and is gone along at another rate
        // from one edge to the next.
        let round = self.round();
        let mut breaks: Vec<f64> = Vec::new();
        let changes = self.crossings.iter().flatten();
        let changes = changes.filter(|c| c.faces[0] != c.faces[1]).map(|c| c.at);
        let changes = changes.chain(self.rides.iter().flatten().flat_map(|r| r.span));
        let changes = changes.chain(self.overs.iter().flatten().flat_map(|o| o.span));
        for place in changes.chain((0..=self.links.len()).map(|i| i as f64)) {
            for place in [place, place + round] {
                let apart = |q: &f64| (q - place).abs() > 1e-7;
                if place > span[0]
                    && place < span[1]
                    && span.iter().all(apart)
                    && breaks.iter().all(apart)
                {
                    breaks.push(place);
                }
            }
        }
        if let Some(radii) = &self.radii {
            let inside = radii.turns()?.into_iter();
            breaks.extend(inside.filter(|at| *at > span[0] + 1e-7 && *at < span[1] - 1e-7));
        }
        breaks.extend(span);
        breaks.sort_by(f64::total_cmp);
        let mut stretches = Vec::with_capacity(breaks.len());
        for w in breaks.windows(2) {
            stretches.push(self.stretch([w[0], w[1]])?);
        }
        let all: Vec<BallSection> = stretches.iter().flatten().copied().collect();
        // A side no longer than the tolerance tells apart is a point, not an edge.
        const LEAST: f64 = 20.0;
        for k in [0, 1] {
            let steps = all.windows(2).map(|w| w[1].feet[k].distance(&w[0].feet[k]));
            if steps.sum::<f64>() <= LEAST * self.tol.distance() {
                return Err(wrong(
                    "it is too large: one of its sides shrinks to a point",
                ));
            }
        }
        self.goes_ahead(&stretches)?;
        let mark = |section: BallSection| -> OperationResult<Mark> {
            let rim = self.at(section.at)?.0;
            let ball = matches!(self.size, Size::Ball(_));
            Ok(Mark { section, rim, ball })
        };
        let marks = all.into_iter().map(mark).collect::<OperationResult<_>>()?;
        let (surface, rails) = self.through(&stretches)?;
        Ok(Strip {
            surface,
            rails,
            span,
            marks,
        })
    }

    /// That both sides go ahead where each is slowest, however little they go back: where
    /// a side is as far off as the rim bends it stands still, and past that it folds over.
    fn goes_ahead(&self, stretches: &[Vec<BallSection>]) -> OperationResult<()> {
        const STEP: f64 = 1e-4;
        for told in stretches {
            let [first, .., last] = &told[..] else {
                continue;
            };
            let middle = 0.5 * (first.at + last.at);
            let on = [self.support(0, middle), self.support(1, middle)];
            for k in [0, 1] {
                let rate = |a: &BallSection, b: &BallSection| -> OperationResult<f64> {
                    let (from, way) = self.at(a.at)?;
                    let along = (self.at(b.at)?.0 - from).dot(&way);
                    Ok((b.feet[k] - a.feet[k]).dot(&way) / along)
                };
                let rates = told
                    .windows(2)
                    .map(|w| rate(&w[0], &w[1]))
                    .collect::<OperationResult<Vec<_>>>()?;
                for (i, s) in told.iter().enumerate() {
                    let beside = [i.checked_sub(1), Some(i)];
                    let here = beside.map(|j| j.and_then(|j| rates.get(j)).copied());
                    let least = here.into_iter().flatten().fold(f64::INFINITY, f64::min);
                    let beyond = [i.checked_sub(2), Some(i + 1)];
                    let slowest = beyond
                        .into_iter()
                        .filter_map(|j| j.and_then(|j| rates.get(j)))
                        .all(|r| least <= *r);
                    if !slowest {
                        continue;
                    }
                    // Not on past the next section: the side may be on another face there.
                    let (other, way) = match told.get(i + 1) {
                        Some(next) => (next, 1.0),
                        None => (&told[i - 1], -1.0),
                    };
                    let by = way * STEP.min(0.5 * (other.at - s.at).abs());
                    let next = self.resting(on, s.at + by)?;
                    if rate(s, &next)? <= 0.0 {
                        tracing::debug!(
                            target: "geometry_engine::blend",
                            "side {k} of a blend stands still at {} of {}: {s:?} on to {next:?}",
                            s.at,
                            self.round()
                        );
                        return Err(wrong("it is too large: it would fold over on itself"));
                    }
                }
            }
        }
        Ok(())
    }

    /// The surface through the sections of `stretches`, and its two sides.
    #[allow(clippy::type_complexity)] // Reason: one use, and the two parts are named there.
    fn through(
        &self,
        stretches: &[Vec<BallSection>],
    ) -> OperationResult<(Box<dyn Surface>, [Box<dyn Curve>; 2])> {
        if let Size::Ball(_) = self.size {
            let surface = VariableRadiusFillet::through_balls(stretches)?;
            let rails = [surface.contact1.clone_box(), surface.contact2.clone_box()];
            return Ok((Box::new(surface), rails));
        }
        let rail = |k: usize| -> OperationResult<Box<dyn Curve>> {
            Ok(Box::new(rail_through(stretches, k)?))
        };
        let rails = [rail(0)?, rail(1)?];
        if let Size::Conic(_, w) = self.size {
            let sides = [
                through_all(stretches, |s| s.feet[0])?,
                through_all(stretches, |s| s.feet[1])?,
            ];
            let middle = through_all(stretches, |s| s.centre)?;
            let rows = sides[0].0.iter().zip(&middle.0).zip(&sides[1].0);
            let net: Vec<Vec<Point3>> = rows.map(|((a, m), b)| vec![*a, *m, *b]).collect();
            let weights = vec![vec![1.0, w, 1.0]; net.len()];
            let over = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
            let surface = NurbsSurface::new(net, weights, middle.1, over, DEGREE, 2)
                .map_err(|e| wrong(e.to_string()))?;
            return Ok((Box::new(GeneralNurbsSurface { nurbs: surface }), rails));
        }
        if let Size::Smooth(_, middle) = self.size {
            let rows = self.smooth_rows(stretches, middle)?;
            let mut columns = Vec::with_capacity(ACROSS);
            let mut knots = Vec::new();
            for j in 0..ACROSS {
                let lifted = |of: &dyn Fn(&Smooth) -> Point3| -> Vec<Vec<(f64, Point3)>> {
                    let rows = rows.iter();
                    rows.map(|told| told.iter().map(|(at, s)| (*at, of(s))).collect())
                        .collect()
                };
                let poles = joined(&lifted(&|s| s.poles[j] * s.weights[j]))?;
                let weights = joined(&lifted(&|s| Point3::new(s.weights[j], 0.0, 0.0)))?;
                knots = poles.1;
                columns.push((poles.0, weights.0));
            }
            let long = columns.first().map_or(0, |c| c.0.len());
            let mut net = vec![Vec::with_capacity(ACROSS); long];
            let mut weights = vec![Vec::with_capacity(ACROSS); long];
            for (poles, own) in &columns {
                for (i, (p, w)) in poles.iter().zip(own).enumerate() {
                    if w.x <= 0.0 {
                        return Err(wrong("its section changes too fast along it"));
                    }
                    net[i].push(*p * (1.0 / w.x));
                    weights[i].push(w.x);
                }
            }
            let mut over = vec![0.0; ACROSS];
            over.resize(2 * ACROSS, 1.0);
            let surface = NurbsSurface::new(net, weights, knots, over, DEGREE, DEGREE_ACROSS)
                .map_err(|e| wrong(e.to_string()))?;
            return Ok((Box::new(GeneralNurbsSurface { nurbs: surface }), rails));
        }
        let surface = RuledSurface::new(rails[0].clone_box(), rails[1].clone_box());
        Ok((Box::new(surface), rails))
    }

    /// The sections of `stretches` as curves, each with its place.
    #[allow(clippy::type_complexity)] // Reason: one use, and the parts are named there.
    fn smooth_rows(
        &self,
        stretches: &[Vec<BallSection>],
        middle: Option<f64>,
    ) -> OperationResult<Vec<Vec<(f64, Smooth)>>> {
        let row = |told: &Vec<BallSection>| -> OperationResult<Vec<(f64, Smooth)>> {
            let (Some(first), Some(last)) = (told.first(), told.last()) else {
                return Ok(Vec::new());
            };
            let half = 0.5 * (first.at + last.at);
            let on = [self.support(0, half), self.support(1, half)];
            told.iter()
                .map(|s| Ok((s.at, self.smooth(s, on, middle)?)))
                .collect()
        };
        stretches.iter().map(row).collect()
    }

    /// Sections from `span[0]` to `span[1]`, enough that those half-way between them, which
    /// the surface is not told of at first, are on it: more of them only where it is off, as
    /// where the rim turns sharply.
    fn stretch(&self, span: [f64; 2]) -> OperationResult<Vec<BallSection>> {
        const PIECES: usize = 8;
        const HALVINGS: usize = 24;
        const MOST: usize = 4096;
        // Of the tolerance: nearer than that between two sections it is told no more there.
        const WELL: f64 = 0.05;
        let middle = 0.5 * (span[0] + span[1]);
        let on = [self.support(0, middle), self.support(1, middle)];
        let place = |f: f64| span[0] + (span[1] - span[0]) * f;
        let half_way = |a: &BallSection, b: &BallSection| self.resting(on, 0.5 * (a.at + b.at));
        let mut told = (0..=PIECES)
            .map(|i| self.resting(on, place(i as f64 / PIECES as f64)))
            .collect::<OperationResult<Vec<_>>>()?;
        let mut between = told
            .windows(2)
            .map(|w| half_way(&w[0], &w[1]))
            .collect::<OperationResult<Vec<_>>>()?;
        let mut off = (f64::INFINITY, span[0]);
        for _ in 0..HALVINGS {
            let offs = self.offs(&told, &between)?;
            let worst = offs.iter().zip(&between).map(|(off, s)| (*off, s.at));
            off = worst.fold((0.0, span[0]), |a, b| if b.0 > a.0 { b } else { a });
            let done = off.0 <= self.tol.distance();
            if told.len() > MOST && !done {
                break;
            }
            // Those half-way are told it as well at the end, which leaves it far nearer.
            let more = |i: usize| done || offs[i] > WELL * self.tol.distance();
            let mut all = Vec::with_capacity(told.len() + between.len());
            let mut halves = Vec::with_capacity(2 * between.len());
            for (i, (w, s)) in told.windows(2).zip(&between).enumerate() {
                all.push(w[0]);
                if !more(i) {
                    halves.push(*s);
                    continue;
                }
                all.push(*s);
                if !done {
                    halves.push(half_way(&w[0], s)?);
                    halves.push(half_way(s, &w[1])?);
                }
            }
            all.extend(told.last());
            (told, between) = (all, halves);
            if done {
                return Ok(told);
            }
        }
        let (off, at) = off;
        let p = self.at(at)?.0;
        Err(wrong(format!(
            "it stays {off:.1e} off its own section between the places it was worked out at, \
             by ({:.3}, {:.3}, {:.3}) of the rim",
            p.x, p.y, p.z
        )))
    }

    /// How far the surface through `told` is off each of the sections `between` them.
    fn offs(&self, told: &[BallSection], between: &[BallSection]) -> OperationResult<Vec<f64>> {
        let told = told.to_vec();
        let (surface, rails) = self.through(std::slice::from_ref(&told))?;
        let (from, to) = (told[0].at, told[told.len() - 1].at);
        let mut offs = Vec::with_capacity(between.len());
        for s in between {
            let mut off = 0.0_f64;
            for (rail, foot) in rails.iter().zip(s.feet) {
                off = off.max(rail.point_at(s.at)?.distance(&foot));
            }
            if let Size::Ball(_) = &self.size {
                let r = self.radius(s.at)?;
                for v in [0.25, 0.5, 0.75] {
                    let p = surface.point_at(s.at.clamp(from, to), v)?;
                    off = off.max((p.distance(&s.centre) - r).abs());
                }
            }
            if let Size::Smooth(_, middle) = self.size {
                let half = 0.5 * (from + to);
                let on = [self.support(0, half), self.support(1, half)];
                let own = self.smooth(s, on, middle)?;
                for v in [0.25, 0.5, 0.75] {
                    let p = surface.point_at(s.at.clamp(from, to), v)?;
                    off = off.max(p.distance(&own.at(v)));
                }
            }
            if let Size::Conic(_, w) = self.size {
                for v in [0.25, 0.5, 0.75] {
                    let p = surface.point_at(s.at.clamp(from, to), v)?;
                    let (a, m, b) = ((1.0 - v) * (1.0 - v), 2.0 * w * v * (1.0 - v), v * v);
                    let sum = (s.feet[0] - s.centre) * a + (s.feet[1] - s.centre) * b;
                    off = off.max(p.distance(&(s.centre + sum * (1.0 / (a + m + b)))));
                }
            }
            offs.push(off);
        }
        Ok(offs)
    }
}

/// The degree of what goes through the sections.
const DEGREE: usize = 3;

/// The curve through the feet `k` of the sections, smooth in each stretch.
fn rail_through(stretches: &[Vec<BallSection>], k: usize) -> OperationResult<NurbsCurve> {
    let (poles, knots) = through_all(stretches, |s| s.feet[k])?;
    let ones = vec![1.0; poles.len()];
    Ok(NurbsCurve::new(DEGREE, poles, ones, knots)?)
}

/// The poles and knots of the curve through a point `of` each section, smooth in each
/// stretch.
fn through_all(
    stretches: &[Vec<BallSection>],
    of: impl Fn(&BallSection) -> Point3,
) -> OperationResult<(Vec<Point3>, Vec<f64>)> {
    let rows = stretches.iter();
    let rows: Vec<Vec<(f64, Point3)>> = rows
        .map(|told| told.iter().map(|s| (s.at, of(s))).collect())
        .collect();
    joined(&rows)
}

/// The poles and knots of the curve through points, each at its place, smooth in each
/// stretch of them.
fn joined(stretches: &[Vec<(f64, Point3)>]) -> OperationResult<(Vec<Point3>, Vec<f64>)> {
    let (mut poles, mut knots) = (Vec::<Point3>::new(), Vec::<f64>::new());
    for stretch in stretches {
        let (at, feet): (Vec<f64>, Vec<Point3>) = stretch.iter().copied().unzip();
        let (more, over) = interpolate(&feet, &at, DEGREE)?;
        let joined = !knots.is_empty();
        poles.extend(more.into_iter().skip(usize::from(joined)));
        if joined {
            knots.pop();
        }
        knots.extend(over.into_iter().skip(if joined { DEGREE + 1 } else { 0 }));
    }
    Ok((poles, knots))
}

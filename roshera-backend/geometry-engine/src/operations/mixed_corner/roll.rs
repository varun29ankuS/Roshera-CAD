//! Rolls the ball of the last-made fillets into the corner.
//!
//! Everything here is in the corner's own frame: the vertex at 0 and normals
//! pointing AWAY from the side the ball rolls on being solid, that is, the ball
//! is always in the open side. For `raised` the caller hands in the
//! complement (normals flipped), so there is one case.
//!
//! The ball rests on two supports at a time, one on each side of the edge it
//! came along: a flat, or the fillet cylinder of a first-made edge (which runs
//! on past the vertex). Its centre then moves on a line (two flats), on a conic
//! (a flat and a cylinder, or two equal cylinders whose axes meet), or on a
//! curve with no closed form (any other two cylinders). It changes support where
//! its contact runs off one onto the next, and stops where it touches a third
//! support or runs out along another rolled edge.

use super::Unmade;
use crate::math::Vector3;

/// Points of the corner closer than this times the ball radius are one point.
/// Everything compared is a closed form or a root taken to rounding.
pub(super) const SAME: f64 = 1e-9;

/// Corners of the finished patches closer than this times the ball radius are
/// joined into one vertex, so no patch may be shorter.
pub(super) const JOIN: f64 = 1e-6;

/// The corner as the ball sees it.
pub(super) struct Rig {
    pub dir: Vec<Vector3>,
    pub normal: Vec<Vector3>,
    /// In face `i`, square to and away from edge `i` / from edge `i + 1`.
    pub from_first: Vec<Vector3>,
    pub from_last: Vec<Vector3>,
    /// Face `i` opens more than half a turn.
    pub wide: Vec<bool>,
    /// Edges filleted first: the ball rolls over their cylinders.
    pub first: Vec<bool>,
    /// Radius on each edge; on the rolled edges it is `ball`.
    pub radius: Vec<f64>,
    pub ball: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Support {
    Flat(usize),
    /// The fillet cylinder of a first-made edge.
    Round(usize),
}

/// The fillet cylinder of one edge: axis, and its arc from the face before the
/// edge (angle 0) to the face after it (angle `sweep`).
#[derive(Clone, Copy)]
pub(super) struct Round {
    pub on_axis: Vector3,
    pub axis: Vector3,
    pub radius: f64,
    pub x: Vector3,
    pub y: Vector3,
    pub sweep: f64,
}

impl Round {
    pub fn out(&self, angle: f64) -> Vector3 {
        self.x * angle.cos() + self.y * angle.sin()
    }
    fn off_axis(&self, p: Vector3) -> Vector3 {
        let v = p - self.on_axis;
        v - self.axis * v.dot(&self.axis)
    }
    fn angle_of(&self, p: Vector3) -> f64 {
        let v = self.off_axis(p);
        v.dot(&self.y).atan2(v.dot(&self.x))
    }
}

impl Rig {
    pub fn n(&self) -> usize {
        self.dir.len()
    }
    pub fn before(&self, i: usize) -> usize {
        (i + self.n() - 1) % self.n()
    }
    pub fn after(&self, i: usize) -> usize {
        (i + 1) % self.n()
    }
    /// The fillet cylinder of edge `i`, first-made or rolled.
    pub fn round(&self, i: usize) -> Round {
        let (a, b) = (self.normal[self.before(i)], self.normal[i]);
        let r = self.radius[i];
        let side = if self.first[i] { -r } else { r };
        let cos = a.dot(&b);
        let across = b - a * cos;
        let sin = across.magnitude();
        Round {
            on_axis: (a + b) * (side / (1.0 + cos)),
            axis: self.dir[i],
            radius: r,
            x: a,
            y: across * (1.0 / sin),
            sweep: sin.atan2(cos),
        }
    }
    /// How far inside face `i` a point lies from the boundary the fillet of
    /// one of its two edges leaves (0 on the tangent line).
    fn inside(&self, face: usize, edge: usize, p: Vector3) -> f64 {
        let away = if edge == face {
            self.from_first[face]
        } else {
            self.from_last[face]
        };
        let reach = if self.first[edge] {
            let c = self.round(edge);
            (c.on_axis + self.normal[face] * c.radius).dot(&away)
        } else {
            0.0
        };
        p.dot(&away) - reach
    }
    /// Unit direction from a ball centred at `c` to its contact on a support.
    pub fn toward(&self, s: Support, c: Vector3) -> Vector3 {
        match s {
            Support::Flat(i) => -self.normal[i],
            Support::Round(i) => {
                let round = self.round(i);
                round.off_axis(c) * (-1.0 / (round.radius + self.ball))
            }
        }
    }
    pub fn contact(&self, s: Support, c: Vector3) -> Vector3 {
        c + self.toward(s, c) * self.ball
    }
}

/// Where the ball's centre runs while it keeps its two supports, by the angle
/// of its contact round the cylinder `lead`.
#[derive(Clone, Copy)]
pub(super) enum Centre {
    /// `mid + x cos t + y sin t`.
    Conic {
        mid: Vector3,
        x: Vector3,
        y: Vector3,
    },
    /// Two cylinders whose offsets meet in no conic: the point of `lead`'s
    /// offset at angle `t`, pushed along `lead` until it is the ball's radius
    /// off `other`; `side` picks which of the two such points.
    Quartic {
        lead: Round,
        other: Round,
        ball: f64,
        side: f64,
    },
}

impl Centre {
    pub fn at(&self, t: f64) -> Option<Vector3> {
        self.jet(t).map(|j| j.0)
    }

    /// Position and its first two derivatives.
    pub fn jet(&self, t: f64) -> Option<(Vector3, Vector3, Vector3)> {
        let (s, c) = t.sin_cos();
        match *self {
            Centre::Conic { mid, x, y } => {
                Some((mid + x * c + y * s, y * c - x * s, (x * c + y * s) * -1.0))
            }
            Centre::Quartic {
                lead,
                other,
                ball,
                side,
            } => {
                let reach = lead.radius + ball;
                let round = (lead.x * c + lead.y * s) * reach;
                let turn = (lead.y * c - lead.x * s) * reach;
                let flat = |v: Vector3| v - other.axis * v.dot(&other.axis);
                let base = flat(lead.on_axis + round - other.on_axis);
                let along = flat(lead.axis);
                let (a, b) = (along.dot(&along), base.dot(&along));
                let k = base.dot(&base) - (other.radius + ball).powi(2);
                let disc = b * b - a * k;
                if a <= 0.0 || disc <= 0.0 {
                    return None;
                }
                let push = (-b + side * disc.sqrt()) / a;
                let w = base + along * push;
                let grip = w.dot(&along);
                if grip == 0.0 {
                    return None;
                }
                let push1 = -w.dot(&flat(turn)) / grip;
                let w1 = flat(turn) + along * push1;
                let push2 = (w.dot(&flat(round)) - w1.dot(&w1)) / grip;
                Some((
                    lead.on_axis + round + lead.axis * push,
                    turn + lead.axis * push1,
                    lead.axis * push2 - round,
                ))
            }
        }
    }

    /// The tightest bend (curvature) of the centre curve over `[t0, t1]`. Exact
    /// for a conic, whose curvature is monotone between its axes' ends; on the
    /// other curve it is read at 65 places and given 5% to spare.
    fn tightest(&self, t0: f64, t1: f64) -> Option<f64> {
        let bend = |t: f64| {
            let (_, d, dd) = self.jet(t)?;
            let speed = d.magnitude();
            (speed > 0.0).then(|| d.cross(&dd).magnitude() / speed.powi(3))
        };
        match *self {
            Centre::Conic { x, y, .. } => {
                let mut most = bend(t0)?.max(bend(t1)?);
                let axis = 0.5 * (2.0 * x.dot(&y)).atan2(x.dot(&x) - y.dot(&y));
                let (lo, hi) = (t0.min(t1), t0.max(t1));
                for k in -8..=8 {
                    let t = axis + std::f64::consts::FRAC_PI_2 * k as f64;
                    if t > lo && t < hi {
                        most = most.max(bend(t)?);
                    }
                }
                Some(most)
            }
            Centre::Quartic { .. } => {
                let mut most = 0.0_f64;
                for k in 0..=64 {
                    most = most.max(bend(t0 + (t1 - t0) * k as f64 / 64.0)?);
                }
                Some(most * 1.05)
            }
        }
    }
}

/// One stretch of rolling on the same two supports.
pub(super) struct Stretch {
    pub a: Support,
    pub b: Support,
    pub centre: Centre,
    pub from: f64,
    pub to: f64,
}

/// Where a run of the ball ends.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum End {
    /// Touching three supports at once, centred here.
    Rest(Vector3),
    /// Out along another rolled edge.
    Edge(usize),
}

/// The ball's way from its straight run along `edge` to its end.
pub(super) struct Run {
    pub edge: usize,
    /// Centre where the straight run stops.
    pub start: Vector3,
    pub stretches: Vec<Stretch>,
    pub end: End,
    pub last: (Support, Support),
    /// Where the ball's contact crossed from a flat onto a first-made edge's
    /// cylinder or back: (edge, face, point). There that cylinder's edge on the
    /// flat stops.
    pub crossings: Vec<(usize, usize, Vector3)>,
}

/// What happens to the ball at one place on its way.
enum Event {
    NextA,
    NextB,
    Third(Support),
}

struct State {
    a: Support,
    b: Support,
}

impl Rig {
    /// The support the contact on `s` runs onto, on the side given.
    fn next(&self, s: Support, backward: bool) -> Option<Support> {
        match (s, backward) {
            (Support::Flat(f), true) => self.first[f].then_some(Support::Round(f)),
            (Support::Flat(f), false) => {
                let e = self.after(f);
                self.first[e].then_some(Support::Round(e))
            }
            (Support::Round(e), true) => Some(Support::Flat(self.before(e))),
            (Support::Round(e), false) => Some(Support::Flat(e)),
        }
    }

    /// Positive while the contact on `s` has not yet run off it that way.
    fn left_on(&self, s: Support, backward: bool, c: Vector3) -> f64 {
        match s {
            Support::Flat(f) => {
                let e = if backward { f } else { self.after(f) };
                self.inside(f, e, self.contact(s, c))
            }
            Support::Round(e) => {
                let round = self.round(e);
                let t = round.angle_of(c);
                (if backward { t } else { round.sweep - t }) * round.radius
            }
        }
    }

    /// Clearance between the ball and a support, and whether its nearest point
    /// is on the support at all.
    fn clearance(&self, s: Support, c: Vector3) -> (f64, bool) {
        let slack = -SAME * self.ball;
        match s {
            Support::Flat(f) => {
                let foot = c - self.normal[f] * c.dot(&self.normal[f]);
                let one = self.inside(f, f, foot) >= slack;
                let two = self.inside(f, self.after(f), foot) >= slack;
                let on = if self.wide[f] { one || two } else { one && two };
                (c.dot(&self.normal[f]) - self.ball, on)
            }
            Support::Round(e) => {
                let round = self.round(e);
                let t = round.angle_of(c) * round.radius;
                let on = t >= slack && t <= round.sweep * round.radius - slack;
                (round.off_axis(c).magnitude() - round.radius - self.ball, on)
            }
        }
    }

    fn others(&self, st: &State) -> Vec<Support> {
        let near = [
            Some(st.a),
            Some(st.b),
            self.next(st.a, true),
            self.next(st.a, false),
            self.next(st.b, true),
            self.next(st.b, false),
        ];
        (0..self.n())
            .map(Support::Flat)
            .chain((0..self.n()).filter(|&e| self.first[e]).map(Support::Round))
            .filter(|s| !near.contains(&Some(*s)))
            .collect()
    }

    /// The first thing to happen going from `t0` to `t1`: where, and everything
    /// that happens there.
    fn first_event(
        &self,
        st: &State,
        centre: &dyn Fn(f64) -> Option<Vector3>,
        t0: f64,
        t1: f64,
    ) -> Result<Option<(f64, Vec<Event>)>, Unmade> {
        const STEPS: usize = 96;
        let lost = || Unmade::new("the ball loses its support before the corner closes");
        let others = self.others(st);
        let slack = SAME * self.ball;
        // One reading per thing that can happen: positive until it does.
        let read = |t: f64| -> Result<Vec<f64>, Unmade> {
            let c = centre(t).ok_or_else(lost)?;
            let mut v = vec![
                self.next(st.a, true)
                    .map_or(f64::INFINITY, |_| self.left_on(st.a, true, c)),
                self.next(st.b, false)
                    .map_or(f64::INFINITY, |_| self.left_on(st.b, false, c)),
            ];
            v.extend(others.iter().map(|&s| {
                let (gap, on) = self.clearance(s, c);
                if on {
                    gap
                } else {
                    f64::INFINITY
                }
            }));
            Ok(v)
        };
        // The scan only brackets; the root is then taken to rounding.
        let mut before = t0;
        for k in 1..=STEPS {
            let here = t0 + (t1 - t0) * k as f64 / STEPS as f64;
            if read(here)?.iter().all(|&g| g > slack) {
                before = here;
                continue;
            }
            let (mut lo, mut hi) = (before, here);
            for _ in 0..200 {
                let mid = 0.5 * (lo + hi);
                if mid == lo || mid == hi {
                    break;
                }
                if read(mid)?.iter().all(|&g| g > 0.0) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let what: Vec<Event> = read(hi)?
                .iter()
                .enumerate()
                .filter(|(_, &g)| g <= slack)
                .map(|(i, _)| match i {
                    0 => Event::NextA,
                    1 => Event::NextB,
                    _ => Event::Third(others[i - 2]),
                })
                .collect();
            let c = centre(hi).ok_or_else(lost)?;
            for e in &what {
                if let Event::Third(s) = e {
                    if self.clearance(*s, c).0 < -10.0 * slack {
                        return Err(Unmade::new(
                            "the ball is blocked there by the tip of a face it does not come to rest on",
                        ));
                    }
                }
            }
            return Ok(Some((hi, what)));
        }
        Ok(None)
    }

    fn centre_on(&self, st: &State, c: Vector3) -> Result<(Centre, Round), Unmade> {
        let ball = self.ball;
        let (lead, rest) = match (st.a, st.b) {
            (Support::Round(e), s) | (s, Support::Round(e)) => (self.round(e), s),
            _ => return Err(Unmade::new("the ball does not leave the flats")),
        };
        let reach = lead.radius + ball;
        // Centre = axis point + reach * out(t) + axis * push(t), with the push
        // set by a plane `n . centre = h`: affine in cos t and sin t.
        let on_plane = |n: Vector3, h: f64| -> Option<Centre> {
            let lean = n.dot(&lead.axis);
            if lean.abs() <= super::rig::angle_tol() {
                return None;
            }
            let part = |v: Vector3| v - lead.axis * (n.dot(&v) / lean);
            Some(Centre::Conic {
                mid: part(lead.on_axis) + lead.axis * (h / lean),
                x: part(lead.x * reach),
                y: part(lead.y * reach),
            })
        };
        let centre = match rest {
            Support::Flat(f) => on_plane(self.normal[f], ball)
                .ok_or_else(|| Unmade::new("an edge there runs along a face it does not bound"))?,
            Support::Round(e) => {
                let other = self.round(e);
                let across = lead.axis.cross(&other.axis);
                let size = across.magnitude();
                if size <= super::rig::angle_tol() {
                    return Err(Unmade::new(
                        "the ball rolls on two parallel fillets, which never brings it to the corner",
                    ));
                }
                let between = other.on_axis - lead.on_axis;
                let apart = between.dot(&across).abs() / size;
                if apart <= SAME * ball && (lead.radius - other.radius).abs() <= SAME * ball {
                    // Equal cylinders on crossing axes: the centre stays in one
                    // of the two planes that halve the angle between them.
                    let s = between.cross(&other.axis).dot(&across) / (size * size);
                    let cross = lead.on_axis + lead.axis * s;
                    let (sum, gap) = (lead.axis + other.axis, lead.axis - other.axis);
                    let off = |n: Vector3| (c - cross).dot(&n).abs() / n.magnitude();
                    let n = if off(sum) < off(gap) { sum } else { gap };
                    on_plane(n, n.dot(&cross))
                        .ok_or_else(|| Unmade::new("the ball rolls on two parallel fillets"))?
                } else {
                    let make = |side| Centre::Quartic {
                        lead,
                        other,
                        ball,
                        side,
                    };
                    let t = lead.angle_of(c);
                    let miss = |k: &Centre| k.at(t).map_or(f64::INFINITY, |p| (p - c).magnitude());
                    let (p, m) = (make(1.0), make(-1.0));
                    if miss(&p) <= miss(&m) {
                        p
                    } else {
                        m
                    }
                }
            }
        };
        Ok((centre, lead))
    }

    /// Rolls the ball in along rolled edge `k`.
    pub fn run(&self, k: usize) -> Result<Run, Unmade> {
        let line = self.round(k);
        for (face, edge) in [(k, self.after(k)), (self.before(k), self.before(k))] {
            if self.wide[face] && self.first[edge] {
                return Err(Unmade::new(
                    "a face between a convex and a concave edge opens more than half a turn",
                ));
            }
        }
        let mut st = State {
            a: Support::Flat(self.before(k)),
            b: Support::Flat(k),
        };
        let mut crossings = Vec::new();
        let mut stretches: Vec<Stretch> = Vec::new();

        // Straight in along the edge, from beyond anything at the corner.
        let far = self.far_out(k);
        let along = |s: f64| Some(line.on_axis + line.axis * s);
        let Some((s, mut events)) = self.first_event(&st, &along, far, 0.0)? else {
            return Err(Unmade::new(
                "a ball rolled in along an edge reaches the vertex before anything stops it",
            ));
        };
        let start = line.on_axis + line.axis * s;
        let mut c = start;

        for _ in 0..4 * self.n() {
            if events.iter().any(|e| matches!(e, Event::Third(_))) {
                if events.len() != 1 {
                    return Err(Unmade::new(
                        "the ball meets a third face exactly where it changes supports",
                    ));
                }
                return Ok(Run {
                    edge: k,
                    start,
                    stretches,
                    end: End::Rest(c),
                    last: (st.a, st.b),
                    crossings,
                });
            }
            for e in &events {
                let (s, backward) = match e {
                    Event::NextA => (st.a, true),
                    _ => (st.b, false),
                };
                let Some(to) = self.next(s, backward) else {
                    continue;
                };
                match (s, to) {
                    (Support::Flat(f), Support::Round(e))
                    | (Support::Round(e), Support::Flat(f)) => {
                        crossings.push((e, f, self.contact(s, c)))
                    }
                    _ => {}
                }
                if backward {
                    st.a = to;
                } else {
                    st.b = to;
                }
            }
            if let (Support::Flat(m), Support::Flat(l)) = (st.a, st.b) {
                if !self.first[m] && self.before(m) == l && m != k {
                    return Ok(Run {
                        edge: k,
                        start,
                        stretches,
                        end: End::Edge(m),
                        last: (st.a, st.b),
                        crossings,
                    });
                }
                return Err(Unmade::new(
                    "two of its fillets run out onto the same face and leave a gap",
                ));
            }
            let (centre, lead) = self.centre_on(&st, c)?;
            let t0 = lead.angle_of(c);
            // `lead` is on side a if a is round; a runs backward to angle 0.
            let t1 = if matches!(st.a, Support::Round(_)) {
                0.0
            } else {
                lead.sweep
            };
            if centre
                .at(t0)
                .map_or(true, |p| (p - c).magnitude() > SAME * self.ball * 10.0)
            {
                return Err(Unmade::new("the ball loses its support at the corner"));
            }
            let over = (t1 - t0) * 1e-6;
            let Some((t, next)) = self.first_event(&st, &|t| centre.at(t), t0, t1 + over)? else {
                return Err(Unmade::new("the ball finds no way through the corner"));
            };
            let bend = centre
                .tightest(t0, t)
                .ok_or_else(|| Unmade::new("the ball stops dead at the corner"))?;
            if bend * self.ball >= 1.0 {
                return Err(Unmade::new(format!(
                    "the ball of radius {} has to turn on a bend of radius {:.6}: the fillets \
                     made first are too small there, or this radius too large",
                    self.ball,
                    1.0 / bend
                )));
            }
            let to = centre
                .at(t)
                .ok_or_else(|| Unmade::new("the ball loses its support at the corner"))?;
            let moved = |a: Vector3, b: Vector3| (a - b).magnitude();
            let shortest = moved(c, to)
                .min(moved(self.contact(st.a, c), self.contact(st.a, to)))
                .min(moved(self.contact(st.b, c), self.contact(st.b, to)));
            if shortest <= JOIN * self.ball {
                return Err(Unmade::new(format!(
                    "a patch there would be {shortest:.1e} long, too short to make: edges and \
                     radii are almost, not quite, even"
                )));
            }
            c = to;
            stretches.push(Stretch {
                a: st.a,
                b: st.b,
                centre,
                from: t0,
                to: t,
            });
            events = next;
        }
        Err(Unmade::new("the ball finds no way through the corner"))
    }

    /// A place on edge `k` beyond everything the corner can reach.
    fn far_out(&self, k: usize) -> f64 {
        let line = self.round(k);
        let mut far = self.ball;
        for (face, edge) in [(k, self.after(k)), (self.before(k), self.before(k))] {
            // Where the contact line crosses the tangent line of the fillet on
            // the face's other edge.
            let g = |s: f64| self.inside(face, edge, line.on_axis + line.axis * s);
            let (g0, slope) = (g(0.0), g(1.0) - g(0.0));
            if slope > 0.0 {
                far = far.max(-g0 / slope);
            }
        }
        2.0 * far
    }
}

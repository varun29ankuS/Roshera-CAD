//! A face at a rim that is any curve turned about the axis.
//!
//! The ball has no line or arc for its centre to keep to here, so it is grown
//! from nothing at the rim: the two places it touches are followed as its radius
//! goes up, each step begun along the way the last one was going and settled by
//! Newton's method. What it sweeps is a torus all the same.

use super::{add, cross, dot, length, sub, turned, Side, Track, P};
use crate::math::{Point3, Vector3};
use crate::primitives::curve::Curve;
use crate::primitives::surface::SurfaceOfRevolution;
use std::sync::Arc;

/// Pieces the curve's length is added up over.
const CELLS: usize = 128;
/// Steps the ball is grown in, and how often each is settled at most.
const STEPS: usize = 32;
const SETTLES: usize = 16;

/// Nodes and weights of Gauss's rule of four over `[-1, 1]`.
const GAUSS: [(f64, f64); 4] = [
    (-0.861_136_311_594_052_6, 0.347_854_845_137_453_85),
    (-0.339_981_043_584_856_3, 0.652_145_154_862_546_1),
    (0.339_981_043_584_856_3, 0.652_145_154_862_546_1),
    (0.861_136_311_594_052_6, 0.347_854_845_137_453_85),
];

/// The curve of a turned face in the half-plane of a rim. A place of it is a
/// fraction in `[0, 1]` of the curve's own range.
#[derive(Debug, Clone)]
pub(super) struct Meridian {
    curve: Arc<dyn Curve>,
    /// Where that range starts, and how long it is.
    range: [f64; 2],
    /// The half-plane the curve is drawn in, and its two directions.
    origin: Point3,
    out: Vector3,
    axis: Vector3,
    closed: bool,
    /// Where the rim is on it.
    pub(super) rim: f64,
    /// 1 where the face lies the way the curve runs from the rim, -1 where the
    /// other, and 1 where out of the solid is on the curve's left, -1 on its right.
    pub(super) way: f64,
    pub(super) left: f64,
    /// Its places at the ends of the pieces, and how far along it they are.
    places: Arc<[(P, f64)]>,
}

/// A place of a curve: the direction it runs in, how fast, and how it bends.
struct Place {
    at: P,
    along: P,
    speed: f64,
    bend: f64,
}

impl Meridian {
    /// The curve `surface` turns, whose axis is the line `axis` through `origin`,
    /// and the place of it nearest `rim`. Nothing where the curve is not in one
    /// half-plane or does not go through the rim.
    pub(super) fn of(
        surface: &SurfaceOfRevolution,
        (origin, axis): (Point3, Vector3),
        rim: P,
        tol: f64,
    ) -> Option<(Self, P)> {
        let curve: Arc<dyn Curve> = Arc::from(surface.profile_curve.clone_box());
        let whole = curve.parameter_range();
        let range = [whole.start, whole.end - whole.start];
        let at = |i: usize| {
            let t = range[0] + range[1] * i as f64 / CELLS as f64;
            curve.point_at(t).ok()
        };
        let spokes: Vec<Vector3> = (0..=CELLS)
            .map(|i| {
                let d = at(i)? - origin;
                Some(d - axis * d.dot(&axis))
            })
            .collect::<Option<_>>()?;
        let longest = |a: &&Vector3, b: &&Vector3| a.magnitude().total_cmp(&b.magnitude());
        let out = spokes.iter().max_by(longest)?.normalize().ok()?;
        let beside = axis.cross(&out);
        let flat = |s: &Vector3| s.dot(&beside).abs() <= tol && s.dot(&out) >= -tol;
        if !spokes.iter().all(flat) {
            return None;
        }
        let mut found = Self {
            closed: curve.is_closed(),
            curve,
            range,
            origin,
            out,
            axis,
            rim: 0.0,
            way: 1.0,
            left: 1.0,
            places: Arc::from([]),
        };
        let mut places = vec![(found.place(0.0)?.at, 0.0)];
        let mut far = 0.0;
        for i in 0..CELLS {
            let ends = [i, i + 1].map(|i| i as f64 / CELLS as f64);
            far += found.stretch(ends)?;
            places.push((found.place(ends[1])?.at, far));
        }
        found.places = Arc::from(places);
        found.rim = found.nearest(rim)?;
        let on = found.place(found.rim)?.at;
        (length(sub(on, rim)) <= tol).then_some((found, on))
    }

    /// The fraction `t` stands for, if the curve goes there.
    fn within(&self, t: f64) -> Option<f64> {
        const PAST: f64 = 1e-12;
        if self.closed {
            Some(t.rem_euclid(1.0))
        } else {
            (-PAST..=1.0 + PAST).contains(&t).then(|| t.clamp(0.0, 1.0))
        }
    }

    fn place(&self, t: f64) -> Option<Place> {
        let [start, long] = self.range;
        let own = start + long * self.within(t)?;
        let d = self.curve.evaluate_derivatives(own, 2).ok()?;
        let [p, d1, d2] = d.get(..3)? else {
            return None;
        };
        let flat = |v: Vector3| [v.dot(&self.out), v.dot(&self.axis)];
        let (d1, d2) = (flat(*d1 * long), flat(*d2 * (long * long)));
        let speed = length(d1);
        (speed > 0.0).then(|| Place {
            at: flat(*p - self.origin),
            along: [d1[0] / speed, d1[1] / speed],
            speed,
            bend: cross(d1, d2) / speed.powi(3),
        })
    }

    /// How long the curve is between two parameters of one piece.
    fn stretch(&self, [a, b]: [f64; 2]) -> Option<f64> {
        let (mid, half) = (0.5 * (a + b), 0.5 * (b - a));
        let part = |(x, w): &(f64, f64)| Some(w * half * self.place(mid + half * x)?.speed);
        GAUSS.iter().map(part).sum()
    }

    /// How far along the curve `t` is.
    fn far(&self, t: f64) -> Option<f64> {
        let t = self.within(t)?;
        let i = ((t * CELLS as f64) as usize).min(CELLS - 1);
        let (_, before) = self.places.get(i)?;
        Some(before + self.stretch([i as f64 / CELLS as f64, t])?)
    }

    /// The parameter of the place nearest `q`.
    fn nearest(&self, q: P) -> Option<f64> {
        let off = |p: &P| length(sub(*p, q));
        let near = self.places.iter().enumerate();
        let near = near.min_by(|(_, a), (_, b)| off(&a.0).total_cmp(&off(&b.0)));
        let mut t = near?.0 as f64 / CELLS as f64;
        let mut best = (length(sub(self.place(t)?.at, q)), t);
        for _ in 0..SETTLES {
            let p = self.place(t)?;
            let d = sub(p.at, q);
            let slope = p.speed * (1.0 + p.bend * dot(d, turned(p.along)));
            let step = dot(d, p.along) / if slope > 0.0 { slope } else { p.speed };
            t -= step.clamp(-1.0 / CELLS as f64, 1.0 / CELLS as f64);
            t = if self.closed { t } else { t.clamp(0.0, 1.0) };
            let off = length(sub(self.place(t)?.at, q));
            if off < best.0 {
                best = (off, t);
            } else {
                break;
            }
        }
        self.within(best.1)
    }

    /// `far`, counted from the rim into the face.
    fn from_rim(&self, far: f64) -> f64 {
        let rim = self.far(self.rim).unwrap_or(0.0);
        let along = self.way * (far - rim);
        match self.places.last() {
            Some((_, whole)) if self.closed => along.rem_euclid(*whole),
            _ => along,
        }
    }

    /// How far along the face from the rim the place nearest `q` is.
    pub(super) fn travel(&self, q: P) -> f64 {
        let far = self.nearest(q).and_then(|t| self.far(t));
        far.map_or(f64::INFINITY, |far| self.from_rim(far))
    }

    /// Out of the solid at the place nearest `q`.
    pub(super) fn normal_at(&self, q: P) -> Option<P> {
        let p = self.place(self.nearest(q)?)?;
        Some(add([0.0, 0.0], turned(p.along), self.left))
    }

    /// The direction it runs in at the rim.
    pub(super) fn at_rim(&self) -> Option<P> {
        self.place(self.rim).map(|p| p.along)
    }

    /// The first place from the rim into the face where `past` is no longer below
    /// nothing.
    fn first(&self, past: &dyn Fn(P) -> f64) -> Option<P> {
        let step = self.way / CELLS as f64;
        let mut before = self.rim;
        for i in 1..=CELLS {
            let mut t = self.rim + step * i as f64;
            // The last piece may be cut short by the curve's end.
            if !self.closed {
                t = t.clamp(0.0, 1.0);
            }
            if past(self.place(t)?.at) < 0.0 {
                before = t;
                continue;
            }
            for _ in 0..64 {
                let mid = 0.5 * (before + t);
                if past(self.place(mid)?.at) < 0.0 {
                    before = mid;
                } else {
                    t = mid;
                }
            }
            return self.place(0.5 * (before + t)).map(|p| p.at);
        }
        None
    }

    /// The place `d` straight across from the rim.
    pub(super) fn across(&self, d: f64) -> Option<P> {
        let rim = self.place(self.rim)?.at;
        self.first(&|p| length(sub(p, rim)) - d)
    }

    /// Where the ray from `from` along `ray` meets it first, seen from the rim.
    pub(super) fn meets(&self, from: P, ray: P) -> Option<P> {
        let side = |p: P| cross(ray, sub(p, from));
        let here = side(self.place(self.rim)?.at).signum();
        let p = self.first(&|p| -here * side(p))?;
        (dot(ray, sub(p, from)) > 0.0).then_some(p)
    }

    /// Whether a ball about `centre` keeps clear of the face as far as `room`
    /// along it from the rim, but for touching it.
    pub(super) fn clear_of(&self, centre: P, radius: f64, room: f64, tol: f64) -> bool {
        let mut on_face = self.places.iter().filter(|(_, far)| {
            let along = self.from_rim(*far);
            along > 0.0 && along < room
        });
        on_face.all(|(p, _)| length(sub(*p, centre)) >= radius - tol)
    }
}

/// A place `s` along a side from the rim, with how it and the direction out of
/// the solid change along `s`.
struct Touch {
    at: P,
    to: P,
    normal: P,
    turn: P,
}

impl Side {
    fn touch(&self, s: f64) -> Option<Touch> {
        match &self.track {
            Track::Line => Some(Touch {
                at: add(self.rim, self.into, s),
                to: self.into,
                normal: self.normal,
                turn: [0.0, 0.0],
            }),
            Track::Arc { centre, radius } => {
                let (sin, cos) = (s / radius).sin_cos();
                let spoke = sub(self.rim, *centre);
                let out = add(add([0.0, 0.0], spoke, cos), self.into, radius * sin);
                let to = add(add([0.0, 0.0], self.into, cos), spoke, -sin / radius);
                let away = self.bulge(*centre) / radius;
                Some(Touch {
                    at: add(*centre, out, 1.0),
                    to,
                    normal: add([0.0, 0.0], out, away),
                    turn: add([0.0, 0.0], to, away),
                })
            }
            Track::Curve(m) => {
                let p = m.place(m.rim + m.way * s)?;
                let to = add([0.0, 0.0], p.along, m.way * p.speed);
                Some(Touch {
                    at: p.at,
                    to,
                    normal: add([0.0, 0.0], turned(p.along), m.left),
                    turn: add([0.0, 0.0], to, -m.left * p.bend),
                })
            }
        }
    }
}

/// The ball that touches both sides, its centre `by` along their normals: where
/// that is and where it touches them.
pub(super) fn rolled(sides: [&Side; 2], by: f64, tol: f64) -> Option<(P, [P; 2])> {
    let mut s = [0.0; 2];
    let touches = |s: [f64; 2]| Some([sides[0].touch(s[0])?, sides[1].touch(s[1])?]);
    // How the centre as each side has it moves along that side.
    let moves = |t: &[Touch; 2], by: f64| [0, 1].map(|k| add(t[k].to, t[k].turn, by));
    let solved = |[a, b]: [P; 2], gap: P| {
        let whole = cross(a, b);
        let step = [cross(gap, b) / whole, cross(gap, a) / whole];
        step.iter().all(|s| s.is_finite()).then_some(step)
    };
    let mut done = 0.0;
    for i in 1..=STEPS {
        let next = by * i as f64 / STEPS as f64;
        let t = touches(s)?;
        let gap = sub(t[1].normal, t[0].normal);
        let gap = add([0.0, 0.0], gap, next - done);
        let step = solved(moves(&t, done), gap)?;
        s = [s[0] + step[0], s[1] + step[1]];
        let mut off = f64::INFINITY;
        for _ in 0..SETTLES {
            let t = touches(s)?;
            let [a, b] = [0, 1].map(|k| add(t[k].at, t[k].normal, next));
            let gap = sub(b, a);
            let now = length(gap);
            if now >= off {
                break;
            }
            off = now;
            let step = solved(moves(&t, next), gap)?;
            s = [s[0] + step[0], s[1] + step[1]];
        }
        // Past a side's own bend the ball would touch it from the wrong side.
        let t = touches(s)?;
        let on = moves(&t, next);
        if off > 1e-3 * tol || (0..2).any(|k| dot(on[k], t[k].to) <= 0.0) {
            return None;
        }
        done = next;
    }
    let t = touches(s)?;
    let [a, b] = [0, 1].map(|k| add(t[k].at, t[k].normal, by));
    let ahead = s.iter().all(|s| *s > 0.0);
    ahead.then(|| (add(a, sub(b, a), 0.5), [t[0].at, t[1].at]))
}

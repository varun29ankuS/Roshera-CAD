//! The proof that joins the stations of a solved curve ([`super::solved`]):
//! a span between two of them, and the one point of both surfaces in each
//! plane across it.
//!
//! Between stations `P` and `Q`, `c` apart, with `D` the unit chord, the
//! curve's point at the length `s` along the chord is the point `x` near it
//! with `f(x) = 0`, `g(x) = 0`, `(x − P)·D = s`. Write `F = (f, g)`, `A` for the
//! 2×2 matrix of the gradients square to `D` at the chord's middle, `H` for
//! the root of the squares of the bounds of the two second derivatives over
//! the ball of radius `R = √(c²/4 + ρ²)` about it, which holds the tube of
//! radius `ρ` round the chord.
//!
//! - On the chord `|F| ≤ H·c²/8`: both functions vanish at its ends.
//! - In the tube `F`'s derivative across the chord differs from `A` by at most
//!   `H·R`, so where `q = |A⁻¹|·H·R ≤ ½` the map `y ↦ y − A⁻¹F(y)` of a plane's
//!   disc contracts by `q`,
//! - and where `|A⁻¹|·H·c²/8 ≤ (1 − q)·ρ` it maps the disc into itself.
//!
//! Then every plane across the span holds exactly one point of both
//! surfaces within `ρ` of the chord (Banach), the derivative across is
//! invertible there, so that point moves smoothly with `s`, and the two
//! stations are joined by one branch. No sample decides any of it. A point
//! of both surfaces inside the tube lies on that branch, however close
//! another runs.
//!
//! The brief this was built from blends the stations' tangents into the third
//! equation and tests Kantorovich's condition at the stations and between
//! them. Here a span's planes are parallel: they never cross each other, the
//! third row of the Jacobian is constant, and the whole span is proved at
//! once.

use std::sync::Arc;

use super::carrier::Carrier;
use super::tol;
use crate::math::{Point3, Vector2, Vector3};

/// The two surfaces of a curve.
pub type Pair = [Arc<dyn Carrier>; 2];

/// A point of the curve, with its unit tangent and its images on the two
/// surfaces.
#[derive(Clone, Copy, Debug)]
pub struct Station {
    /// The point.
    pub at: Point3,
    /// The unit tangent, the way the curve runs.
    pub along: Vector3,
    /// Its parameters on each surface.
    pub uv: [Vector2; 2],
}

/// The span from one station to the next, proved.
#[derive(Clone, Copy, Debug)]
pub struct Span {
    /// The unit chord.
    pub dir: Vector3,
    /// The chord's length.
    pub chord: f64,
    /// The radius of the tube round the chord that holds the branch, and no
    /// other point of both surfaces.
    pub tube: f64,
    /// `|A⁻¹|·H`: Newton's step `d` leaves at most this times `d²`. Nothing where the
    /// branch is the chord itself.
    pub stiff: f64,
    /// `|A⁻¹|`: how far a rounding of the surfaces' values moves the point.
    pub lean: f64,
}

/// The least cosine between the branch and its span's chord, so that an arc
/// is at most twice its chord.
const LEAST_COS: f64 = 0.5;

/// Both surfaces' values and gradients at `p`.
pub(crate) fn both(
    pair: &Pair,
    p: Point3,
    uv: [Vector2; 2],
) -> Option<([f64; 2], [Vector3; 2], [Vector2; 2])> {
    let (a, b) = (pair[0].local(p, uv[0])?, pair[1].local(p, uv[1])?);
    let ok = a.value.is_finite() && b.value.is_finite() && a.grad.is_finite() && b.grad.is_finite();
    ok.then_some(([a.value, b.value], [a.grad, b.grad], [a.uv, b.uv]))
}

/// The tangent of the branch through `p`, a point of both surfaces, `∇f × ∇g`:
/// its unit and its length, the sine of the angle they cross at.
pub(crate) fn tangent(pair: &Pair, p: Point3, uv: [Vector2; 2]) -> Option<(Vector3, f64)> {
    let (_, g, _) = both(pair, p, uv)?;
    let t = g[0].cross(&g[1]);
    let sine = t.magnitude();
    (sine > 0.0).then(|| (t * (1.0 / sine), sine))
}

/// The step square to the unit `d` that takes both linearised values to zero.
pub(crate) fn step_across(v: [f64; 2], g: [Vector3; 2], d: Vector3) -> Option<Vector3> {
    let (ad, bd) = (d.cross(&g[0]), g[1].cross(&d));
    let det = g[0].dot(&bd);
    let step = (bd * -v[0] + ad * -v[1]) * (1.0 / det);
    step.is_finite().then_some(step)
}

/// What rounding leaves of a value read at a point as far out as `p` of a
/// surface written with coordinates of `size`.
pub(crate) fn rounding(p: Point3, size: f64) -> f64 {
    4.0 * f64::EPSILON * (1.0 + (p.x.abs() + p.y.abs() + p.z.abs()).max(size))
}

/// The larger of a pair's sizes.
pub(crate) fn size(pair: &Pair) -> f64 {
    pair[0].size().max(pair[1].size())
}

impl Station {
    /// The station at `p`, running the way `along` does where it is given.
    pub(crate) fn at(
        pair: &Pair,
        p: Point3,
        uv: [Vector2; 2],
        along: Option<Vector3>,
    ) -> Option<Station> {
        let (t, _) = tangent(pair, p, uv)?;
        let t = match along {
            Some(d) if t.dot(&d) < 0.0 => -t,
            _ => t,
        };
        Some(Station {
            at: p,
            along: t,
            uv: [pair[0].image(p, uv[0])?, pair[1].image(p, uv[1])?],
        })
    }
}

/// The span from `p` to `q`, both on both surfaces, where the proof in the
/// module's head holds; the widest tube of a few tried.
pub(crate) fn prove(pair: &Pair, p: &Station, q: &Station) -> Option<Span> {
    let d = q.at - p.at;
    let chord = d.magnitude();
    if !(chord > 0.0 && chord.is_finite()) {
        return None;
    }
    let dir = d * (1.0 / chord);
    if p.along.dot(&dir) < LEAST_COS || q.along.dot(&dir) < LEAST_COS {
        return None;
    }
    let mid = p.at + d * 0.5;
    let uv = [0, 1].map(|k| (p.uv[k] + q.uv[k]) * 0.5);
    let (_, g, _) = both(pair, mid, uv)?;
    // The gradients square to the chord, and the smaller singular value of
    // the matrix they are the rows of.
    let across = g.map(|n| n - dir * n.dot(&dir));
    let sum = across[0].magnitude_squared() + across[1].magnitude_squared();
    let det = across[0].cross(&across[1]).magnitude();
    let root = ((sum - 2.0 * det) * (sum + 2.0 * det)).max(0.0).sqrt();
    let largest = (0.5 * (sum + root)).sqrt();
    if !(det > 0.0 && largest > 0.0) {
        return None;
    }
    let lean = largest / det;
    let slope = g[0].dot(&dir).hypot(g[1].dot(&dir));
    [0.5, 0.25, 0.125].into_iter().find_map(|share| {
        let tube = share * chord;
        let ball = (0.25 * chord * chord + tube * tube).sqrt();
        let h = pair[0]
            .bend(mid, ball, uv[0])?
            .hypot(pair[1].bend(mid, ball, uv[1])?);
        let stiff = lean * h;
        let q = stiff * ball;
        let sag = stiff * chord * chord / 8.0 + lean * rounding(mid, size(pair));
        // How far the branch leans off the chord, at most: `|y'| =
        // |A(x)⁻¹ (∇F·D)|`.
        let leans = (lean * slope + q) / (1.0 - q);
        let steep = 1.0 / (1.0 + leans * leans).sqrt() >= LEAST_COS;
        (q <= 0.5 && sag <= (1.0 - q) * tube && steep).then_some(Span {
            dir,
            chord,
            tube,
            stiff,
            lean,
        })
    })
}

/// The span from `p` to `q` where [`prove`] holds or, close by a point where the
/// surfaces are tangent, the straight way between the two.
pub(crate) fn join(pair: &Pair, p: &Station, q: &Station) -> Option<Span> {
    prove(pair, p, q).or_else(|| straight(pair, p, q))
}

/// The straight way from `p` to `q`, where the surfaces cross at so shallow an angle
/// that rounding hides which point across it is theirs, and the branch keeps to it far
/// within [`tol::LINEAR`]: it leaves it by no more than its two tangents turn off it.
fn straight(pair: &Pair, p: &Station, q: &Station) -> Option<Span> {
    /// The sine they cross at, at most.
    const SHALLOW: f64 = 1e-3;
    /// How much of the tolerance the way may be off the branch, and off the surfaces.
    const SHARE: f64 = 1e-1;
    let d = q.at - p.at;
    let chord = d.magnitude();
    if !(chord > 0.0 && chord.is_finite()) {
        return None;
    }
    let dir = d * (1.0 / chord);
    let mut least = f64::INFINITY;
    for end in [p, q] {
        let (_, sine) = tangent(pair, end.at, end.uv)?;
        least = least.min(sine);
        let turned = end.along.cross(&dir).magnitude();
        if sine > SHALLOW || end.along.dot(&dir) <= 0.0 || turned * chord > SHARE * tol::LINEAR {
            return None;
        }
    }
    for i in 0..=4 {
        let x = f64::from(i) / 4.0;
        let uv = [0, 1].map(|k| p.uv[k] + (q.uv[k] - p.uv[k]) * x);
        let (v, _, _) = both(pair, p.at + d * x, uv)?;
        if v.iter().any(|v| v.abs() > SHARE * tol::LINEAR) {
            return None;
        }
    }
    Some(Span {
        dir,
        chord,
        tube: SHARE * tol::LINEAR,
        stiff: 0.0,
        lean: 1.0 / least,
    })
}

impl Span {
    /// How far along the chord `x`, a point of both surfaces, lies on this
    /// span's branch; `None` where it is outside the tube.
    pub(crate) fn holds(&self, pair: &Pair, from: &Station, x: Point3) -> Option<f64> {
        let w = x - from.at;
        let s = w.dot(&self.dir);
        let off = (w - self.dir * s).magnitude();
        let slack = 1e-9 * self.chord + (self.lean * rounding(x, size(pair))).min(self.tube);
        let mut wide = self.tube;
        if self.stiff == 0.0 {
            // By a node rounding puts a point of both surfaces this far off the branch;
            // the node's next arm is some of the way to the node off.
            const ARM: f64 = 0.1;
            let hidden = tangent(pair, x, from.uv).map_or(0.0, |t| rounding(x, size(pair)) / t.1);
            wide = wide.max(hidden.min(ARM * s.min(self.chord - s)));
        }
        (s >= -slack && s <= self.chord + slack && off <= wide).then_some(s)
    }

    /// The curve's point at the length `s` along the chord, and its images'
    /// guesses: Newton's method from the cubic through the stations with
    /// their tangents, kept in the tube; where it leaves the tube, the
    /// contraction the span was proved by, which cannot.
    pub(crate) fn solve(
        &self,
        pair: &Pair,
        p: &Station,
        q: &Station,
        s: f64,
    ) -> Option<(Point3, [Vector2; 2])> {
        let x = s / self.chord;
        let foot = p.at + self.dir * s;
        let lean = |t: Vector3| t * (1.0 / t.dot(&self.dir)) - self.dir;
        let guess =
            lean(p.along) * (x * (1.0 - x) * (1.0 - x)) + lean(q.along) * (x * x * (x - 1.0));
        let uv0 = [0, 1].map(|k| p.uv[k] + (q.uv[k] - p.uv[k]) * x);
        if self.stiff == 0.0 {
            // The branch is the chord.
            return Some((foot, uv0));
        }
        let (mut at, mut uv) = (foot + guess * self.chord, uv0);
        let floor = rounding(foot, size(pair));
        for _ in 0..NEWTON_STEPS {
            let Some((v, g, next)) = both(pair, at, uv) else {
                break;
            };
            let Some(step) = step_across(v, g, self.dir) else {
                break;
            };
            at += step;
            uv = next;
            let far = at - foot;
            if (far - self.dir * far.dot(&self.dir)).magnitude() > self.tube {
                break;
            }
            let len = step.magnitude();
            // What the step leaves is under the rounding, or the step itself
            // is what rounding makes it.
            if 2.0 * self.stiff * len * len <= 0.25 * floor || len <= self.lean * floor {
                return Some((at, uv));
            }
        }
        self.contract(pair, p, foot, uv0)
    }

    /// The contraction of the proof, from the chord.
    fn contract(
        &self,
        pair: &Pair,
        p: &Station,
        foot: Point3,
        uv0: [Vector2; 2],
    ) -> Option<(Point3, [Vector2; 2])> {
        let (_, g, _) = both(pair, p.at + self.dir * (0.5 * self.chord), uv0)?;
        let (mut at, mut uv) = (foot, uv0);
        for _ in 0..CONTRACTIONS {
            let (v, _, next) = both(pair, at, uv)?;
            let step = step_across(v, g, self.dir)?;
            at += step;
            uv = next;
            if step.magnitude() <= self.lean * rounding(foot, size(pair)) {
                return Some((at, uv));
            }
        }
        None
    }
}

/// The most Newton steps to a point: the step's size squares each time.
const NEWTON_STEPS: usize = 12;

/// The most contractions to a point: each at least halves what is left of the
/// tube, so 64 take it under any rounding.
const CONTRACTIONS: usize = 64;

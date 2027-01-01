//! A branch of a swept family's intersection, evaluated exactly.
//!
//! A family of lines or circles sweeps one surface; its member at the angle
//! `θ` meets the other surface on a chord, at `mid(θ) ± dir(θ)·√h2(θ)` (see
//! `ssi/sweep.rs` and `ssi/ruled.rs`). A branch is one sign of that root over
//! a stretch of `θ`, so every point of it is a closed form of `θ` and the
//! sign: [`SweptBranch`] evaluates it there directly, on both surfaces to
//! rounding, with no fit in between.
//!
//! **The charts.** `θ` itself is the parameter only where the chord is long.
//! At a turn, where the member turns tangent to the other surface, `h2` has a
//! simple zero and `√h2` runs like `√(θ − θ_turn)`: the branch is smooth there
//! but `θ` is not a parameter of it. So a branch is read through a chart `s ↦
//! θ` that is quadratic at a turn: `θ − θ_turn = ±w(s)²` with `w` smooth and
//! vanishing simply there, as springrep's sweep already lays its samples
//! (`θ = m − h·cos φ` round a loop between two turns, `θ = t₀ + Δ(1 −
//! cos(πs/2))` from a turn). Then `√h2 = |w|·√Q` with `Q = h2 / |θ − θ_turn|`
//! smooth and positive, and the branch is `mid + dir·w·√Q`, smooth through
//! the turn. Positions are the direct root `√h2`, exact on both surfaces,
//! except within the series window described next. The derivatives differentiate the root itself where `|θ −
//! θ_turn|` is over [`NEAR_TURN`] of the arc, and within it `w·√Q` with `Q` from `h2`'s
//! own fifth-order series about the turn, where `h2'/(2√h2)` would divide two
//! roundings. A node, a double zero of `h2`, is read the same way, `√h2 =
//! |u|·√Q` with `u` the angle from it. At the switch the series' truncation
//! is about 1e-15 relative at a turn and 1e-12 at a node, and the root's
//! rounding about 1e-9 at most. Within the window the position is the series
//! form too, so the branch is continuous through the turn whatever `h2`
//! rounds to there. (Within it
//! a node correction at the arc's far end is not differentiated: it moves the
//! branch by at most its [`SweptBranch::bend`].)
//!
//! **Nodes.** A branch that ends on a node (two branches crossing where the
//! surfaces touch) is bent onto it: the chord there is taken out of the
//! chord along the arc (springrep's `at_closed`), which moves its points off
//! the other surface by up to the node's margin. That margin is the branch's
//! [`SweptBranch::bend`]; the branch is exact only where it is at rounding
//! level ([`EXACT`]).
//!
//! The charts and the node correction follow springrep `src/boolean/ssi/sweep.rs`
//! (`at_closed` and its sample layout) (MIT OR Apache-2.0, Copyright (c) 2026
//! Springcraft, Inc.). See `geometry-engine/NOTICE`.

use std::f64::consts::{FRAC_PI_4, PI, TAU};

use super::curve::IntersectionCurve;
use super::jet::{self, Jet, Jet6, Num};
use super::ssi::sweep::Swept;
use super::surface::{helicoid_form, AnalyticSurface, Frame};
use super::tol;
use crate::math::{MathError, MathResult, Matrix4, Point3, Tolerance, Vector3};
use crate::primitives::curve::{
    Continuity, Curve, CurveIntersection, CurvePoint, NurbsCurve, ParameterRange,
};

/// Within this fraction of an arc's length in the family's angle from a turn
/// or a node, the derivatives take `√Q` from `h2`'s series about it: the
/// series reaches as far as the arc's other end, where `h2` has its next
/// zero.
pub const NEAR_TURN: f64 = 1e-3;

/// A branch whose node bend is at most this, in mm, is exact: what placing an
/// exactly built node by a rotation leaves, a thousandth of
/// [`super::tol::LINEAR`].
pub const EXACT: f64 = 1e-3 * super::tol::LINEAR;

/// How a branch's parameter maps to the family's angle.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Chart {
    /// A whole turn of the family, one sign: `θ = s`, `s` in `[0, 2π)`.
    Whole,
    /// A loop between turns at `m − h` and `m + h`: `θ = m − h·cos s`, the
    /// sign that of `sin s`, `s` in `[0, 2π)`.
    Loop { m: f64, h: f64 },
    /// An open arc from `t0` to `t1`, `s` in `[0, 1]`; an end flagged a turn
    /// is reached quadratically; one flagged a node is where the branch
    /// crosses another (a double zero of `h2`).
    Arc {
        t0: f64,
        t1: f64,
        turn0: bool,
        turn1: bool,
        node0: bool,
        node1: bool,
    },
}

/// The end of a chart a parameter lies near, where the root's derivative is
/// taken from a series about it.
enum Near {
    /// A turn at `at`: `θ − at = σ·w²`, the branch `sgn·w·√Q`; `span` is
    /// the arc's length in `θ`, how far the series about it reaches.
    Turn {
        w: Jet,
        sigma: f64,
        at: f64,
        sgn: f64,
        span: f64,
    },
    /// A node at `at`: `u = θ − at`, the branch `sgn·u·√Q`.
    Node {
        u: Jet,
        at: f64,
        sgn: f64,
        span: f64,
    },
}

/// `Σ cₖ·uᵏ`, by Horner's rule.
fn poly(c: &[f64], u: Jet) -> Jet {
    c.iter()
        .rev()
        .fold(Jet::k(0.0), |acc, &ck| acc * u + Jet::k(ck))
}

/// The root of `q` where it is positive.
fn positive_root(q: Jet) -> Option<Jet> {
    (q.val() > 0.0).then(|| q.root())
}

/// One branch of a swept family's intersection, evaluated exactly.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SweptBranch {
    family: Swept,
    chart: Chart,
    /// The root's sign along an arc or a whole turn (a loop takes it from its
    /// parameter).
    sheet: f64,
    /// The squared half chords of the arc's nodes, taken out near them.
    corrs: [f64; 2],
    /// The parameter range kept, inside the chart's (a loop's may run past
    /// `2π`: it is periodic).
    range: (f64, f64),
    closed: bool,
    /// The largest node margin bent out of the branch, in mm.
    bend: f64,
    /// The two surfaces the branch lies on.
    surfaces: [AnalyticSurface; 2],
    /// Read backwards: the parameter `lo + hi − t`.
    reversed: bool,
}

/// The chart's angle at `s` and the sign of the root there.
fn chart_theta<T: Num>(chart: Chart, sheet: f64, s: T) -> (T, f64) {
    match chart {
        Chart::Whole => (s, sheet),
        Chart::Loop { m, h } => {
            let (sn, cs) = s.sc();
            let sign = if sn.val() >= 0.0 { 1.0 } else { -1.0 };
            (T::k(m) - T::k(h) * cs, sign)
        }
        Chart::Arc {
            t0,
            t1,
            turn0,
            turn1,
            ..
        } => {
            let d = T::k(t1 - t0);
            let th = if turn0 {
                let (_, c) = (T::k(0.5 * PI) * s).sc();
                T::k(t0) + d * (T::k(1.0) - c)
            } else if turn1 {
                let (sn, _) = (T::k(0.5 * PI) * s).sc();
                T::k(t0) + d * sn
            } else {
                T::k(t0) + d * s
            };
            (th, sheet)
        }
    }
}

/// The squared half chord less the nodes' corrections, as springrep's
/// `at_closed` takes them: the whole correction where the chord is as short as
/// the node's, less in proportion as it grows.
fn corrected<T: Num>(h2: T, corrs: [f64; 2]) -> Option<T> {
    let mut best: Option<(f64, T)> = None;
    for c in corrs {
        let corr = if h2.val() > c {
            T::k(c * c) / h2
        } else {
            T::k(c)
        };
        if best.is_none_or(|(v, _)| corr.val() > v) {
            best = Some((corr.val(), corr));
        }
    }
    let eff = match best {
        Some((_, corr)) => h2 - corr,
        None => h2,
    };
    (eff.val() > 0.0).then_some(eff)
}

impl SweptBranch {
    /// The branch of `family` through `chart`, over `range`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        family: Swept,
        chart: Chart,
        sheet: f64,
        corrs: [f64; 2],
        range: (f64, f64),
        closed: bool,
        bend: f64,
        surfaces: [AnalyticSurface; 2],
    ) -> SweptBranch {
        SweptBranch {
            family,
            chart,
            sheet,
            corrs,
            range,
            closed,
            bend,
            surfaces,
            reversed: false,
        }
    }

    /// The same branch over another part of its chart, open.
    pub(crate) fn part(&self, range: (f64, f64)) -> SweptBranch {
        SweptBranch {
            range,
            closed: false,
            ..self.clone()
        }
    }

    /// The same branch over `range` of its parameter as an edge's curve,
    /// open; `None` for a branch read backwards, whose parameter is
    /// mirrored about its own range.
    pub(crate) fn edge_part(&self, range: (f64, f64)) -> Option<SweptBranch> {
        (!self.reversed).then(|| self.part(range))
    }

    /// This piece and `next`, which begins where it ends, as one piece of the branch both
    /// are of; `None` where they are not, or one is read backwards.
    pub(crate) fn joined(&self, next: &SweptBranch) -> Option<SweptBranch> {
        if self.reversed || next.reversed || self.part((0.0, 1.0)) != next.part((0.0, 1.0)) {
            return None;
        }
        let turn = match self.chart {
            Chart::Arc { .. } => None,
            Chart::Whole | Chart::Loop { .. } => Some(2.0 * PI),
        };
        let (range, closed) = super::solved::ranges_joined(self.range, next.range, turn)?;
        Some(SweptBranch {
            closed,
            ..self.part(range)
        })
    }

    /// The parameter range.
    pub fn domain(&self) -> (f64, f64) {
        self.range
    }

    /// Whether the branch is a whole loop.
    pub(crate) fn is_closed_branch(&self) -> bool {
        self.closed
    }

    /// The largest node margin bent out of the branch, in mm: how far its
    /// points may lie off the surfaces past rounding.
    pub fn bend(&self) -> f64 {
        self.bend
    }

    /// Whether the branch is the intersection itself to rounding.
    pub fn is_exact(&self) -> bool {
        self.bend <= EXACT
    }

    /// The branch as it was read from a file, once it is one: its points over
    /// the whole of its range lie on both its surfaces, as near as a branch the
    /// kernel built does. `None` where they do not, so that nothing in a file
    /// is taken at its word.
    pub fn read_back(self) -> Option<SweptBranch> {
        const AT: u32 = 64;
        let (lo, hi) = self.range;
        let turn = 2.0 * PI;
        let bent = (0.0..=super::tol::BAND).contains(&self.bend);
        let within = match self.chart {
            Chart::Arc { .. } => (-1e-9..=1.0 + 1e-9).contains(&lo) && hi <= 1.0 + 1e-9,
            Chart::Whole | Chart::Loop { .. } => hi - lo <= turn * (1.0 + 1e-9),
        };
        if !(bent && within && lo < hi && self.sheet.abs() == 1.0) {
            return None;
        }
        let near = super::tol::LINEAR + self.bend;
        let on = (0..=AT).all(|i| {
            let p = self.position(lo + (hi - lo) * f64::from(i) / f64::from(AT));
            p.is_finite() && self.surfaces.iter().all(|s| s.distance(p).abs() <= near)
        });
        on.then_some(self)
    }

    /// The two surfaces the branch lies on.
    pub fn surfaces(&self) -> &[AnalyticSurface; 2] {
        &self.surfaces
    }

    fn chart_param(&self, t: f64) -> f64 {
        if self.reversed {
            self.range.0 + self.range.1 - t
        } else {
            t
        }
    }

    /// The point at chart parameter `s`, the direct root.
    fn direct_point(&self, s: f64) -> Point3 {
        let (theta, sign) = chart_theta(self.chart, self.sheet, s);
        let (mid, dir, h2) = self.family.chord_t(theta);
        let x = corrected(h2, self.corrs).map_or(0.0, |e| sign * e.sqrt());
        jet::point(jet::add(mid, jet::scale(dir, x)))
    }

    /// The turn or node of the chart nearest `s`, where it has one.
    fn end_near(&self, s: Jet) -> Option<Near> {
        match self.chart {
            Chart::Whole => None,
            Chart::Loop { m, h } => {
                let r = (2.0 * h).sqrt();
                // About s = 0 (wrapped into (−π, π]) and about s = π.
                let s0 = s.val();
                let wrapped = s0 - TAU * ((s0 + PI) / TAU).floor();
                let near0 = Jet::k(wrapped - s0) + s;
                // About s = π, `s` wrapped into [0, 2π): `cos(s/2)` has the
                // period 4π, so read unwrapped past the first turn (a piece
                // of a loop that runs on past 2π) it put the root on the
                // other side of the turn from the direct root's sign.
                let near1 = Jet::k(-TAU * (s0 / TAU).floor()) + s;
                let (sn0, _) = (near0 * Jet::k(0.5)).sc();
                let (_, cs1) = (near1 * Jet::k(0.5)).sc();
                let w0 = Jet::k(r) * sn0;
                let w1 = Jet::k(r) * cs1;
                Some(if w0.val().abs() <= w1.val().abs() {
                    Near::Turn {
                        w: w0,
                        sigma: 1.0,
                        at: m - h,
                        sgn: 1.0,
                        span: 2.0 * h,
                    }
                } else {
                    Near::Turn {
                        w: w1,
                        sigma: -1.0,
                        at: m + h,
                        sgn: 1.0,
                        span: 2.0 * h,
                    }
                })
            }
            Chart::Arc {
                t0,
                t1,
                turn0,
                turn1,
                node0,
                node1,
            } => {
                let r = (2.0 * (t1 - t0)).sqrt();
                let (theta, _) = chart_theta(self.chart, self.sheet, s);
                let first = s.val() <= 0.5;
                if first && turn0 {
                    let (sn, _) = (Jet::k(FRAC_PI_4) * s).sc();
                    Some(Near::Turn {
                        w: Jet::k(r) * sn,
                        sigma: 1.0,
                        at: t0,
                        sgn: self.sheet,
                        span: t1 - t0,
                    })
                } else if !first && turn1 {
                    let (sn, _) = (Jet::k(FRAC_PI_4) * (Jet::k(1.0) - s)).sc();
                    Some(Near::Turn {
                        w: Jet::k(r) * sn,
                        sigma: -1.0,
                        at: t1,
                        sgn: self.sheet,
                        span: t1 - t0,
                    })
                } else if first && node0 {
                    Some(Near::Node {
                        u: theta - Jet::k(t0),
                        at: t0,
                        sgn: self.sheet,
                        span: t1 - t0,
                    })
                } else if !first && node1 {
                    Some(Near::Node {
                        u: theta - Jet::k(t1),
                        at: t1,
                        sgn: -self.sheet,
                        span: t1 - t0,
                    })
                } else {
                    None
                }
            }
        }
    }

    /// The root's offset along the chord as a smooth series, where `s` lies
    /// within [`NEAR_TURN`] of an arc from a turn or a node; `None` elsewhere.
    fn series_x(&self, sj: Jet) -> Option<Jet> {
        let series = |at: f64| self.family.chord_t(Jet6::var(at)).2 .0;
        match self.end_near(sj)? {
            Near::Turn {
                w,
                sigma,
                at,
                sgn,
                span,
            } if w.val() * w.val() <= NEAR_TURN * span => {
                // √Q from h2's series about the turn: h2 = Σ aₖuᵏ, k ≥ 1,
                // with u = θ − θ_turn = σw², so Q = σ·Σ aₖuᵏ⁻¹.
                let u = Jet::k(sigma) * w * w;
                let q = Jet::k(sigma) * poly(series(at).get(1..).unwrap_or(&[]), u);
                Some(positive_root(q).map_or(Jet::k(0.0), |r| Jet::k(sgn) * w * r))
            }
            Near::Node { u, at, sgn, span } if u.val().abs() <= NEAR_TURN * span => {
                // A node is a double zero of h2: h2 = Σ aₖuᵏ, k ≥ 2, about
                // it, so √h2 = |u|·√(Σ aₖuᵏ⁻²), the sign of u fixed along the
                // arc.
                let q = poly(series(at).get(2..).unwrap_or(&[]), u);
                Some(positive_root(q).map_or(Jet::k(0.0), |r| Jet::k(sgn) * u * r))
            }
            _ => None,
        }
    }

    /// Whether `s` lies within the series window of a turn or a node, read in
    /// plain arithmetic (a superset of [`Self::series_x`]'s windows, which
    /// decide exactly).
    fn near_end(&self, s: f64) -> bool {
        match self.chart {
            Chart::Whole => false,
            Chart::Loop { h, .. } => {
                let wrapped = s - TAU * ((s + PI) / TAU).floor();
                let w2 = 2.0 * h * (0.5 * wrapped).sin().powi(2).min((0.5 * s).cos().powi(2));
                w2 <= 1.01 * NEAR_TURN * 2.0 * h
            }
            Chart::Arc {
                t0,
                t1,
                turn0,
                turn1,
                node0,
                node1,
            } => {
                let span = t1 - t0;
                let (theta, _) = chart_theta(self.chart, self.sheet, s);
                let (d0, d1) = ((theta - t0).abs(), (t1 - theta).abs());
                ((turn0 || node0) && d0 <= 1.01 * NEAR_TURN * span)
                    || ((turn1 || node1) && d1 <= 1.01 * NEAR_TURN * span)
            }
        }
    }

    /// The point at chart parameter `s`. Clear of turns and nodes it is the
    /// direct root; within reach of one, on an exact branch, it is the series
    /// form, which the rounding of `h2` there cannot break in two: the direct
    /// root at a turn whose `h2` rounds to `a₀ > 0` jumps by `2√a₀` where the
    /// sign flips.
    pub(crate) fn point_at_chart(&self, s: f64) -> Point3 {
        if self.is_exact() && self.near_end(s) {
            if let Some(x) = self.series_x(Jet::var(s)) {
                let (theta, _) = chart_theta(self.chart, self.sheet, s);
                let (mid, dir, _) = self.family.chord_t(theta);
                return jet::point(jet::add(mid, jet::scale(dir, x.val())));
            }
        }
        self.direct_point(s)
    }

    /// The position and its first three derivatives in the chart parameter.
    fn jets(&self, s: f64) -> [Vector3; 4] {
        let sj = Jet::var(s);
        let (theta, sign) = chart_theta(self.chart, self.sheet, sj);
        let (mid, dir, h2) = self.family.chord_t(theta);
        // Clear of a turn or a node the root itself: its derivative
        // h2'/(2√h2) has h2 well over its rounding there.
        let series = self.series_x(sj);
        let x = series.unwrap_or_else(|| {
            corrected(h2, self.corrs).map_or(Jet::k(0.0), |e| Jet::k(sign) * e.root())
        });
        let p = jet::add(mid, jet::scale(dir, x));
        let at = if series.is_some() && self.is_exact() {
            jet::deriv(p, 0)
        } else {
            self.direct_point(s)
        };
        [at, jet::deriv(p, 1), jet::deriv(p, 2), jet::deriv(p, 3)]
    }

    /// Position and derivatives at the curve parameter `t`.
    fn eval_all(&self, t: f64) -> MathResult<[Vector3; 4]> {
        if !t.is_finite() {
            return Err(MathError::InvalidParameter(
                "SweptBranch: parameter is not finite".to_string(),
            ));
        }
        let mut d = self.jets(self.chart_param(t));
        if self.reversed {
            d[1] = -d[1];
            d[3] = -d[3];
        }
        if d.iter().all(|v| v.is_finite()) {
            Ok(d)
        } else {
            Err(MathError::NumericalInstability)
        }
    }

    fn sample_params(&self, n: usize) -> impl Iterator<Item = f64> + '_ {
        let (lo, hi) = self.range;
        (0..=n).map(move |i| lo + (hi - lo) * i as f64 / n as f64)
    }

    /// The position alone at the curve parameter `t`, without the jets.
    pub(crate) fn position(&self, t: f64) -> Point3 {
        self.point_at_chart(self.chart_param(t))
    }

    /// A dense cubic through the branch, for when the fit contract refuses.
    fn dense_nurbs(&self) -> MathResult<NurbsCurve> {
        let n = 512usize;
        let pts: Vec<Point3> = self.sample_params(n).map(|t| self.position(t)).collect();
        let degree = 3usize;
        let mut knots = vec![0.0; degree + 1];
        let interior = pts.len() - degree - 1;
        for i in 1..=interior {
            knots.push(i as f64 / (interior as f64 + 1.0));
        }
        knots.extend(std::iter::repeat_n(1.0, degree + 1));
        let weights = vec![1.0; pts.len()];
        NurbsCurve::new(degree, pts, weights, knots)
    }

    /// The image under a similarity `m` of scale `k`; `None` where a vector
    /// does not map.
    fn similar(&self, m: &Matrix4, k: f64) -> Option<SweptBranch> {
        let family = self.family.transformed(m, k)?;
        let surfaces = [
            transform_surface(&self.surfaces[0], m, k)?,
            transform_surface(&self.surfaces[1], m, k)?,
        ];
        let corrs = [self.corrs[0] * k * k, self.corrs[1] * k * k];
        Some(SweptBranch {
            family,
            surfaces,
            corrs,
            bend: self.bend * k,
            ..self.clone()
        })
    }
}

/// The scale of `m` where its linear part is a similarity (rotation,
/// reflection and uniform scale), to rounding.
pub(crate) fn similarity_scale(m: &Matrix4) -> Option<f64> {
    let cols = [Vector3::X, Vector3::Y, Vector3::Z].map(|v| m.transform_vector(&v));
    let k = cols[0].magnitude();
    let near = |x: f64, y: f64| (x - y).abs() <= 1e-12 * k.max(1.0);
    (k.is_finite()
        && k > 0.0
        && near(cols[1].magnitude(), k)
        && near(cols[2].magnitude(), k)
        && near(cols[0].dot(&cols[1]) / k, 0.0)
        && near(cols[1].dot(&cols[2]) / k, 0.0)
        && near(cols[0].dot(&cols[2]) / k, 0.0))
    .then_some(k)
}

/// A unit vector's image under a similarity of scale `k`.
pub(crate) fn map_unit(m: &Matrix4, v: Vector3, k: f64) -> Vector3 {
    m.transform_vector(&v) * (1.0 / k)
}

pub(crate) fn map_frame(f: &Frame, m: &Matrix4, k: f64) -> Option<Frame> {
    Frame::new(
        m.transform_point(&f.origin),
        map_unit(m, f.z, k),
        map_unit(m, f.x, k),
    )
}

pub(crate) fn transform_surface(
    s: &AnalyticSurface,
    m: &Matrix4,
    k: f64,
) -> Option<AnalyticSurface> {
    Some(match *s {
        AnalyticSurface::Plane { frame } => AnalyticSurface::Plane {
            frame: map_frame(&frame, m, k)?,
        },
        AnalyticSurface::Cylinder { frame, radius } => AnalyticSurface::Cylinder {
            frame: map_frame(&frame, m, k)?,
            radius: radius * k,
        },
        AnalyticSurface::Cone { frame, half_angle } => AnalyticSurface::Cone {
            frame: map_frame(&frame, m, k)?,
            half_angle,
        },
        AnalyticSurface::Sphere { frame, radius } => AnalyticSurface::Sphere {
            frame: map_frame(&frame, m, k)?,
            radius: radius * k,
        },
        AnalyticSurface::Torus {
            frame,
            major,
            minor,
        } => AnalyticSurface::Torus {
            frame: map_frame(&frame, m, k)?,
            major: major * k,
            minor: minor * k,
        },
        AnalyticSurface::Revolved { frame, meridian } => AnalyticSurface::Revolved {
            frame: map_frame(&frame, m, k)?,
            meridian: meridian.scaled(k),
        },
        AnalyticSurface::Helicoid { frame, slope, rise } => {
            let image = helicoid_form(&frame, slope, rise).similar(m, k, 0.0);
            AnalyticSurface::Helicoid {
                frame: Frame::new(image.origin, image.z, image.x)?,
                slope: image.slope,
                rise: image.rise,
            }
        }
    })
}

impl Curve for SweptBranch {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn evaluate(&self, t: f64) -> MathResult<CurvePoint> {
        let d = self.eval_all(t)?;
        Ok(CurvePoint {
            position: d[0],
            derivative1: d[1],
            derivative2: Some(d[2]),
            derivative3: Some(d[3]),
        })
    }

    fn evaluate_derivatives(&self, t: f64, order: usize) -> MathResult<Vec<Vector3>> {
        let d = self.eval_all(t)?;
        let mut out: Vec<Vector3> = d.iter().take(order.min(3) + 1).copied().collect();
        // Past the third order: central differences of the one below, one
        // level per order, each a step of 1e-4 of the range.
        let h = 1e-4 * (self.range.1 - self.range.0).abs().max(1e-12);
        let mut below: Box<dyn Fn(f64) -> MathResult<Vector3> + '_> =
            Box::new(move |x| Ok(self.eval_all(x)?[3]));
        for _ in 4..=order {
            let prev = below;
            let next: Box<dyn Fn(f64) -> MathResult<Vector3> + '_> =
                Box::new(move |x| Ok((prev(x + h)? - prev(x - h)?) * (0.5 / h)));
            out.push(next(t)?);
            below = next;
        }
        Ok(out)
    }

    fn parameter_range(&self) -> ParameterRange {
        ParameterRange::new(self.range.0, self.range.1)
    }

    fn is_closed(&self) -> bool {
        self.closed
    }

    fn is_periodic(&self) -> bool {
        self.closed
    }

    fn period(&self) -> Option<f64> {
        self.closed.then_some(self.range.1 - self.range.0)
    }

    fn is_linear(&self, _tolerance: Tolerance) -> bool {
        false
    }

    fn is_planar(&self, _tolerance: Tolerance) -> bool {
        self.family.plane().is_some()
    }

    fn get_plane(&self, _tolerance: Tolerance) -> Option<crate::primitives::surface::Plane> {
        let (o, n) = self.family.plane()?;
        crate::primitives::surface::Plane::new(o, n, n.perpendicular()).ok()
    }

    fn reversed(&self) -> Box<dyn Curve> {
        Box::new(SweptBranch {
            reversed: !self.reversed,
            ..self.clone()
        })
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Curve> {
        // A similarity maps both surfaces to surfaces of the same kinds and
        // the branch to their intersection: exact. Any other affine map takes
        // a cylinder to an elliptic one, which no family here sweeps: the
        // image is the certified fit's image.
        match similarity_scale(matrix).and_then(|k| self.similar(matrix, k)) {
            Some(b) => Box::new(b),
            None => self.to_nurbs().transform(matrix),
        }
    }

    fn arc_length_between(&self, t1: f64, t2: f64, _tolerance: Tolerance) -> MathResult<f64> {
        // Composite Simpson on |P'(t)|: the branch is smooth on its range.
        let n = 256usize;
        let h = (t2 - t1) / n as f64;
        if h == 0.0 {
            return Ok(0.0);
        }
        let speed = |t: f64| -> MathResult<f64> { Ok(self.eval_all(t)?[1].magnitude()) };
        let mut acc = speed(t1)? + speed(t2)?;
        for i in 1..n {
            let w = if i % 2 == 1 { 4.0 } else { 2.0 };
            acc += w * speed(t1 + h * i as f64)?;
        }
        Ok((acc * h / 3.0).abs())
    }

    fn parameter_at_length(&self, length: f64, tolerance: Tolerance) -> MathResult<f64> {
        let (lo, hi) = self.range;
        let total = self.arc_length_between(lo, hi, tolerance)?;
        if total <= 0.0 || length <= 0.0 {
            return Ok(lo);
        }
        if length >= total {
            return Ok(hi);
        }
        // Bisection on the arc length from the start.
        let (mut a, mut b) = (lo, hi);
        for _ in 0..60 {
            let m = 0.5 * (a + b);
            if self.arc_length_between(lo, m, tolerance)? < length {
                a = m;
            } else {
                b = m;
            }
        }
        Ok(0.5 * (a + b))
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, Point3)> {
        // A dense sample, then Newton on (P − q)·P' = 0 within the best span.
        let n = 256usize;
        let (lo, hi) = self.range;
        let step = (hi - lo) / n as f64;
        let mut best = (lo, f64::INFINITY);
        for t in self.sample_params(n) {
            let d = self.position(t).distance(point);
            if d < best.1 {
                best = (t, d);
            }
        }
        let (a, b) = (
            (best.0 - step).max(lo),
            if self.closed {
                best.0 + step
            } else {
                (best.0 + step).min(hi)
            },
        );
        let mut t = best.0;
        for _ in 0..32 {
            let d = self.eval_all(t)?;
            let r = d[0] - *point;
            let f1 = r.dot(&d[1]);
            let f2 = d[1].magnitude_squared() + r.dot(&d[2]);
            if f2 <= 0.0 {
                break;
            }
            let next = (t - f1 / f2).clamp(a, b);
            let done = (next - t).abs() <= 1e-15 * (1.0 + t.abs());
            t = next;
            if done {
                break;
            }
        }
        let p = self.position(t);
        if p.distance(point) <= best.1 {
            Ok((t, p))
        } else {
            Ok((best.0, self.position(best.0)))
        }
    }

    fn parameters_at_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<f64> {
        let n = 512usize;
        let tol = tolerance.distance();
        let (lo, hi) = self.range;
        let gap = 2.0 * (hi - lo) / n as f64;
        let mut out: Vec<f64> = Vec::new();
        for t in self.sample_params(n) {
            if self.position(t).distance(point) < tol {
                if out.last().is_some_and(|&last| t - last < gap) {
                    continue;
                }
                out.push(t);
            }
        }
        out
    }

    fn split(&self, t: f64) -> MathResult<(Box<dyn Curve>, Box<dyn Curve>)> {
        let (lo, hi) = self.range;
        Ok((self.subcurve(lo, t)?, self.subcurve(t, hi)?))
    }

    fn subcurve(&self, t1: f64, t2: f64) -> MathResult<Box<dyn Curve>> {
        let (lo, hi) = self.range;
        if !(t1 >= lo && t2 <= hi && t1 < t2) {
            return Err(MathError::InvalidParameter(format!(
                "SweptBranch::subcurve: invalid interval [{t1}, {t2}] in [{lo}, {hi}]"
            )));
        }
        // The same branch over a part of its chart: exact.
        let (a, b) = if self.reversed {
            (lo + hi - t2, lo + hi - t1)
        } else {
            (t1, t2)
        };
        let mut sub = self.part((a, b));
        sub.reversed = self.reversed;
        Ok(Box::new(sub))
    }

    fn check_continuity(
        &self,
        other: &dyn Curve,
        at_end: bool,
        tolerance: Tolerance,
    ) -> Continuity {
        let (lo, hi) = self.range;
        let self_t = if at_end { hi } else { lo };
        let other_t = if at_end {
            other.parameter_range().end
        } else {
            other.parameter_range().start
        };
        match (self.evaluate(self_t), other.evaluate(other_t)) {
            (Ok(sp), Ok(op)) => {
                if (sp.position - op.position).magnitude() > tolerance.distance() {
                    return Continuity::G0;
                }
                match (sp.tangent(), op.tangent()) {
                    (Ok(t1), Ok(t2)) if t1.dot(&t2).clamp(-1.0, 1.0).acos() < tolerance.angle() => {
                        Continuity::G1
                    }
                    _ => Continuity::G0,
                }
            }
            _ => Continuity::G0,
        }
    }

    fn to_nurbs(&self) -> NurbsCurve {
        // The fit contract, against the branch's own exact points: every span
        // within half the tolerance of both surfaces and of the branch. A fit
        // the contract refuses (a bent node's branch can sit past it) falls
        // back to a dense cubic through the exact points.
        let (lo, hi) = self.range;
        let [a, b] = self.surfaces;
        let fit =
            IntersectionCurve::fit_sampled(&|t| self.position(t), (lo, hi), a, b, self.closed, 24);
        match fit {
            Ok(c) => c.approx,
            Err(_) => self.dense_nurbs().unwrap_or_else(|_| {
                exact_point_polyline(self.sample_params(512).map(|t| self.position(t)).collect())
            }),
        }
    }

    fn type_name(&self) -> &'static str {
        "SweptIntersectionBranch"
    }

    /// Clear of a series window, the direct root `√h2`: half the relative
    /// rounding of `h2` where the family reports it (a member nearly
    /// tangent to the other surface subtracts nearly equal lengths), `ε`
    /// elsewhere and inside a window.
    fn evaluation_accuracy(&self, t: f64) -> f64 {
        let s = self.chart_param(t);
        if self.near_end(s) && self.series_x(Jet::var(s)).is_some() {
            return f64::EPSILON;
        }
        let (theta, _) = chart_theta(self.chart, self.sheet, s);
        self.family
            .h2_rounding(theta)
            .map_or(f64::EPSILON, |rel| (0.5 * rel).max(f64::EPSILON))
    }

    fn bounding_box(&self) -> (Point3, Point3) {
        let n = 256usize;
        let mut lo = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut hi = Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        let mut step: f64 = 0.0;
        let mut prev: Option<Point3> = None;
        for t in self.sample_params(n) {
            let p = self.position(t);
            lo = Point3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
            hi = Point3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
            if let Some(q) = prev {
                step = step.max(q.distance(&p));
            }
            prev = Some(p);
        }
        // Between two samples the branch strays at most about half their
        // spacing from them.
        let pad = Vector3::new(1.0, 1.0, 1.0) * (step + tol::LINEAR);
        (lo - pad, hi + pad)
    }

    fn intersect_curve(
        &self,
        other: &dyn Curve,
        tolerance: Tolerance,
    ) -> MathResult<Vec<CurveIntersection>> {
        crate::primitives::curve_meet::intersections(self, other, tolerance)
    }

    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> MathResult<Vec<f64>> {
        crate::primitives::curve_meet::with_plane(self, plane, tolerance)
    }

    fn project_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<(f64, Point3)> {
        match self.closest_point(point, tolerance) {
            Ok(hit) => vec![hit],
            Err(_) => vec![],
        }
    }

    fn clone_box(&self) -> Box<dyn Curve> {
        Box::new(self.clone())
    }
}

/// The last resort of [`Curve::to_nurbs`], where even the dense cubic is
/// refused: the polyline through the branch's own finite exact points, so the
/// shape is still the branch's, never a stand-in. Built field by field, as the
/// kernel's polyline is, so it cannot fail.
pub(crate) fn exact_point_polyline(points: Vec<Point3>) -> NurbsCurve {
    let mut pts: Vec<Point3> = points.into_iter().filter(|p| p.is_finite()).collect();
    if pts.is_empty() {
        // A branch with no finite point is never built (its solver checks
        // every chord); the trait leaves no refusal, so a point curve.
        pts.push(Point3::ZERO);
    }
    if pts.len() == 1 {
        pts.push(pts[0]);
    }
    let n = pts.len().saturating_sub(1).max(1);
    let mut knots = Vec::with_capacity(pts.len() + 2);
    knots.push(0.0);
    for i in 0..pts.len() {
        knots.push(i.min(n) as f64 / n as f64);
    }
    knots.push(1.0);
    NurbsCurve {
        degree: 1,
        weights: vec![1.0; pts.len()],
        control_points: pts,
        knots,
        range: ParameterRange::new(0.0, 1.0),
    }
}

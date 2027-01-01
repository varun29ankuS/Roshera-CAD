//! A ruled surface's rulings against a quadric, and a cylinder's generators
//! against a torus whose axis they run along: every point of the
//! intersection is a closed form of the ruling's angle.
//!
//! **Rulings and a quadric.** A cylinder's or a cone's ruling at the angle
//! `θ` is the line `B(θ) + h·D(θ)`, `D` unit. A sphere, a cylinder or a cone
//! `b` is the quadric `xᵀMx + 2l·x + k = 0` about a point of it, so along the
//! ruling `α h² + 2β h + γ = 0` and the ruling meets `b` at `h = −β/α ±
//! √(β² − αγ)/α`: the chord `mid ± dir·√h2` of the swept families, with `mid
//! = B − D·β/α`, `dir = D` and `h2 = (β² − αγ)/α²`. So the branches are
//! [`SweptBranch`]es, exact, through the same charts. The rulings must all
//! cross the quadric's directions: `α` of one sign, away from zero, or a
//! ruling running along one of `b`'s has a root at infinity and the branches
//! change over there. Where they do not, the other way round is tried (a cone
//! against a cylinder has its rulings cross the cylinder's axis unless one
//! runs along it; the cylinder's generators then cross the cone).
//!
//! **One nappe.** The kernel's cone is one nappe; a quadric holds both, and a
//! cone's rulings run through its apex onto the other. A branch changes
//! nappe only through the apex, so with no apex on the other surface each
//! branch lies on one nappe of each cone, and a branch on the other nappe is
//! dropped. An apex on the other surface is left to the apex closed form or
//! the marcher.
//!
//! **Generators along a torus's axis.** A cylinder whose axis is parallel to
//! a torus's: the generator at `θ`, at the distance `ρ(θ)` from the torus's
//! axis, meets the tube where `(ρ − R)² + z² = r²`, the chord `z = ±√(r² −
//! (ρ − R)²)` about the torus's middle plane.
//!
//! **A bend.** A cylinder as wide as a torus's tube whose axis lies in the plane of
//! its centre circle: see [`Elbow`]. This one is the kernel's own.
//!
//! **Turns.** `h2` is a general trigonometric function of `θ` here, not one
//! with a single peak, so the turns (its zeros) are found from its signs at
//! 128 angles, each crossing bisected; a zero it touches without crossing (a
//! double root: the surfaces touch) or a loop narrower than [`SMALL`] is
//! refused to the marcher. Between two turns the branch is one loop; with no
//! turn and `h2` positive, two whole loops.
//!
//! Ported from cadrs `crates/cadrs_kernel/src/native/ssi_graph.rs` (`ruled`,
//! `sign_roots`, the cone and cylinder quadrics) (MIT OR Apache-2.0,
//! Copyright (c) 2026 Rouan van der Ende), into the swept-family solver
//! ported from springrep `src/boolean/ssi/sweep.rs` (MIT OR Apache-2.0,
//! Copyright (c) 2026 Springcraft, Inc.). See `geometry-engine/NOTICE`. The
//! adaptations: cadrs returns sampled polylines to fit; here each branch is
//! the exact chord through a chart. cadrs's cone is the double quadric about
//! a base circle; here a cone is the kernel's one nappe from its apex, and
//! the other nappe's branches are dropped.

use std::f64::consts::TAU;

use super::sweep::{basis, radial_t, Out, Swept};
use super::Ssi;
use crate::math::{BBox, Matrix4, Point3, Vector3};
use crate::operations::boolean_general::error::GeneralSsiError;
use crate::operations::boolean_general::jet::{self, Num, V};
use crate::operations::boolean_general::surface::AnalyticSurface;
use crate::operations::boolean_general::swept::{map_unit, Chart, SweptBranch};
use crate::operations::boolean_general::tol;
use crate::operations::boolean_general::Frame;

type Result<T> = std::result::Result<T, GeneralSsiError>;

/// Loops narrower than this, in mm, are the marcher's: the surfaces all but
/// touch there (cadrs `ssi_graph::SMALL`).
const SMALL: f64 = 1e-4;

/// How many angles `h2`'s signs are read at.
const SIGNS: usize = 128;

/// The least `|α|` (rulings are unit, the quadrics' matrices of unit norm):
/// below it a ruling runs all but along one of the quadric's directions.
const ALPHA_MIN: f64 = 1e-6;

/// A ruled surface's rulings: a cylinder's generators or a cone's rays.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
enum Rulings {
    /// Through `origin + radius·(e1 cos θ + e2 sin θ)` along `axis`.
    Cylinder {
        origin: Point3,
        axis: Vector3,
        e1: Vector3,
        e2: Vector3,
        radius: f64,
    },
    /// From `apex` along `e(θ)·sin α + axis·cos α`.
    Cone {
        apex: Point3,
        axis: Vector3,
        e1: Vector3,
        e2: Vector3,
        sa: f64,
        ca: f64,
    },
}

impl Rulings {
    fn at<T: Num>(&self, th: T) -> (V<T>, V<T>) {
        match *self {
            Rulings::Cylinder {
                origin,
                axis,
                e1,
                e2,
                radius,
            } => (
                jet::add(
                    jet::pk(origin),
                    jet::scale(radial_t(e1, e2, th.sc()), T::k(radius)),
                ),
                jet::vk(axis),
            ),
            Rulings::Cone {
                apex,
                axis,
                e1,
                e2,
                sa,
                ca,
            } => (
                jet::pk(apex),
                jet::add(
                    jet::scale(radial_t(e1, e2, th.sc()), T::k(sa)),
                    jet::scale(jet::vk(axis), T::k(ca)),
                ),
            ),
        }
    }

    fn transformed(&self, m: &Matrix4, k: f64) -> Rulings {
        match *self {
            Rulings::Cylinder {
                origin,
                axis,
                e1,
                e2,
                radius,
            } => Rulings::Cylinder {
                origin: m.transform_point(&origin),
                axis: map_unit(m, axis, k),
                e1: map_unit(m, e1, k),
                e2: map_unit(m, e2, k),
                radius: radius * k,
            },
            Rulings::Cone {
                apex,
                axis,
                e1,
                e2,
                sa,
                ca,
            } => Rulings::Cone {
                apex: m.transform_point(&apex),
                axis: map_unit(m, axis, k),
                e1: map_unit(m, e1, k),
                e2: map_unit(m, e2, k),
                sa,
                ca,
            },
        }
    }
}

/// A quadric `xᵀMx + k = 0` about `origin` (the linear part is zero for the
/// three kinds here).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Quadric {
    origin: Point3,
    m: [[f64; 3]; 3],
    k: f64,
}

impl Quadric {
    fn of(s: &AnalyticSurface) -> Option<Quadric> {
        let axial = |z: Vector3, d: f64| {
            let z = [z.x, z.y, z.z];
            let mut m = [[0.0; 3]; 3];
            for (i, row) in m.iter_mut().enumerate() {
                for (j, v) in row.iter_mut().enumerate() {
                    *v = if i == j { d } else { 0.0 } - z[i] * z[j];
                }
            }
            m
        };
        match *s {
            AnalyticSurface::Sphere { frame, radius } => Some(Quadric {
                origin: frame.origin,
                m: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                k: -radius * radius,
            }),
            AnalyticSurface::Cylinder { frame, radius } => Some(Quadric {
                origin: frame.origin,
                m: axial(frame.z, 1.0),
                k: -radius * radius,
            }),
            // |x|² cos² α − (x·z)² = 0 about the apex: both nappes.
            AnalyticSurface::Cone { frame, half_angle } => {
                let c = half_angle.cos();
                Some(Quadric {
                    origin: frame.origin,
                    m: axial(frame.z, c * c),
                    k: 0.0,
                })
            }
            // `ρ² − c2 z² = c0`, of unit norm. (A paraboloid has no centre.)
            AnalyticSurface::Revolved { frame, meridian } => {
                let q = meridian.squared().filter(|q| q.c1 == 0.0)?;
                let by = 1.0 / (1.0_f64).max(q.c2.abs());
                let z = [frame.z.x, frame.z.y, frame.z.z];
                let mut m = [[0.0; 3]; 3];
                for (i, row) in m.iter_mut().enumerate() {
                    for (j, v) in row.iter_mut().enumerate() {
                        let one = if i == j { 1.0 } else { 0.0 };
                        *v = by * (one - (1.0 + q.c2) * z[i] * z[j]);
                    }
                }
                Some(Quadric {
                    origin: frame.origin,
                    m,
                    k: -q.c0 * by,
                })
            }
            _ => None,
        }
    }

    fn apply<T: Num>(&self, v: V<T>) -> V<T> {
        let row = |r: [f64; 3]| T::k(r[0]) * v[0] + T::k(r[1]) * v[1] + T::k(r[2]) * v[2];
        [row(self.m[0]), row(self.m[1]), row(self.m[2])]
    }

    fn transformed(&self, mx: &Matrix4, k: f64) -> Quadric {
        // M' = R M Rᵀ for the similarity's rotation R (columns the images of
        // the unit axes over k); the constant scales with the lengths².
        let cols = [Vector3::X, Vector3::Y, Vector3::Z].map(|v| map_unit(mx, v, k));
        let r = |i: usize, j: usize| [cols[j].x, cols[j].y, cols[j].z][i];
        let mut m = [[0.0; 3]; 3];
        for (i, row) in m.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                let mut s = 0.0;
                for p in 0..3 {
                    for q in 0..3 {
                        s += r(i, p) * self.m[p][q] * r(j, q);
                    }
                }
                *v = s;
            }
        }
        Quadric {
            origin: mx.transform_point(&self.origin),
            m,
            k: self.k * k * k,
        }
    }
}

/// A ruled surface's rulings against a quadric.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ruling {
    rulings: Rulings,
    quadric: Quadric,
}

impl Ruling {
    /// `(α, β, γ)` at `θ`, with the ruling's base and direction.
    fn coefs<T: Num>(&self, th: T) -> (V<T>, V<T>, T, T, T) {
        let (base, d) = self.rulings.at(th);
        let rel = jet::sub(base, jet::pk(self.quadric.origin));
        let md = self.quadric.apply(d);
        let alpha = jet::dot(d, md);
        let beta = jet::dot(rel, md);
        let gamma = jet::dot(rel, self.quadric.apply(rel)) + T::k(self.quadric.k);
        (base, d, alpha, beta, gamma)
    }

    pub(crate) fn chord_t<T: Num>(&self, th: T) -> (V<T>, V<T>, T) {
        let (base, d, alpha, beta, gamma) = self.coefs(th);
        let mid = jet::add(base, jet::scale(d, -beta / alpha));
        (mid, d, (beta * beta - alpha * gamma) / (alpha * alpha))
    }

    pub(crate) fn transformed(&self, m: &Matrix4, k: f64) -> Ruling {
        Ruling {
            rulings: self.rulings.transformed(m, k),
            quadric: self.quadric.transformed(m, k),
        }
    }
}

/// A cylinder's generators along a torus's axis.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GeneratorsTorus {
    origin: Point3,
    axis: Vector3,
    e1: Vector3,
    e2: Vector3,
    radius: f64,
    centre: Point3,
    major: f64,
    minor: f64,
}

impl GeneratorsTorus {
    pub(crate) fn chord_t<T: Num>(&self, th: T) -> (V<T>, V<T>, T) {
        let base = jet::add(
            jet::pk(self.origin),
            jet::scale(radial_t(self.e1, self.e2, th.sc()), T::k(self.radius)),
        );
        let z = jet::vk(self.axis);
        let q = jet::sub(base, jet::pk(self.centre));
        let zeta = jet::dot(q, z);
        let radial = jet::sub(q, jet::scale(z, zeta));
        let off = jet::dot(radial, radial).root() - T::k(self.major);
        let r = T::k(self.minor);
        (
            jet::sub(base, jet::scale(z, zeta)),
            z,
            (r - off) * (r + off),
        )
    }

    pub(crate) fn transformed(&self, m: &Matrix4, k: f64) -> GeneratorsTorus {
        GeneratorsTorus {
            origin: m.transform_point(&self.origin),
            axis: map_unit(m, self.axis, k),
            e1: map_unit(m, self.e1, k),
            e2: map_unit(m, self.e2, k),
            radius: self.radius * k,
            centre: m.transform_point(&self.centre),
            major: self.major * k,
            minor: self.minor * k,
        }
    }
}

/// The generators of a cylinder as wide as a torus's tube, its axis in the plane
/// of the torus's centre circle, as a round along a straight edge and one along an
/// arc make.
///
/// With `R` the torus's major radius, `r` both tubes' and `d` from the torus's axis
/// to the cylinder's, the generator at `θ` lies `x = d + r cos θ` across from the
/// torus's axis and `r sin θ` above the plane. There the torus is `r cos θ` outside
/// or inside its centre circle: at `ρ = R ± r cos θ` from its axis. A point `y`
/// along the generator has `x² + y² = ρ²`, so
/// `y² = (R − d)(R + d + 2r cos θ)` on the one branch and
/// `y² = (R + d)(R − d − 2r cos θ)` on the other.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Elbow {
    /// Where the cylinder's axis passes nearest the torus's.
    origin: Point3,
    axis: Vector3,
    /// Away from the torus's axis.
    e1: Vector3,
    e2: Vector3,
    radius: f64,
    /// `y² = mean + swing·cos θ`.
    mean: f64,
    swing: f64,
}

impl Elbow {
    pub(crate) fn chord_t<T: Num>(&self, th: T) -> (V<T>, V<T>, T) {
        let sc = th.sc();
        let h2 = T::k(self.mean) + sc.1 * T::k(self.swing);
        let mid = jet::add(
            jet::pk(self.origin),
            jet::scale(radial_t(self.e1, self.e2, sc), T::k(self.radius)),
        );
        (mid, jet::vk(self.axis), h2)
    }

    pub(crate) fn transformed(&self, m: &Matrix4, k: f64) -> Elbow {
        Elbow {
            origin: m.transform_point(&self.origin),
            axis: map_unit(m, self.axis, k),
            e1: map_unit(m, self.e1, k),
            e2: map_unit(m, self.e2, k),
            radius: self.radius * k,
            mean: self.mean * k * k,
            swing: self.swing * k * k,
        }
    }
}

/// The intersection of a cylinder and a torus lying as [`Elbow`] describes; `None`
/// for any other pair, and where a branch only just opens or closes.
///
/// Where the axis touches the centre circle the first branch is the circle the
/// tubes touch along. The branches cross on the tubes' tops and bottoms, where the
/// axis meets the centre circle.
pub(super) fn elbow(a: &AnalyticSurface, b: &AnalyticSurface, region: &BBox) -> Option<Ssi> {
    let (c, t) = match (a, b) {
        (AnalyticSurface::Cylinder { .. }, AnalyticSurface::Torus { .. }) => (a, b),
        (AnalyticSurface::Torus { .. }, AnalyticSurface::Cylinder { .. }) => (b, a),
        _ => return None,
    };
    let (
        AnalyticSurface::Cylinder { frame, radius },
        AnalyticSurface::Torus {
            frame: tf,
            major,
            minor,
        },
    ) = (*c, *t)
    else {
        return None;
    };
    let (axis, up) = (frame.z, tf.z);
    let to = tf.origin - frame.origin;
    if (radius - minor).abs() > tol::LINEAR
        || major <= minor + tol::LINEAR
        || axis.dot(&up).abs() > tol::ANGULAR
        || to.dot(&up).abs() > tol::LINEAR
    {
        return None;
    }
    let origin = frame.origin + axis * to.dot(&axis);
    let across = origin - tf.origin;
    let d = across.magnitude();
    if d <= tol::LINEAR {
        return None;
    }
    let e1 = across * (1.0 / d);
    let e2 = axis.cross(&e1);
    let keep = |p: Point3| a.distance(p) <= tol::LINEAR && b.distance(p) <= tol::LINEAR;
    let of = |mean: f64, swing: f64| {
        Swept::Elbow(Elbow {
            origin,
            axis,
            e1,
            e2,
            radius,
            mean,
            swing,
        })
    };
    let mut out = Out::new(region, a, b);
    let (inside, beside) = (major - d, major + d);
    if inside.abs() <= tol::LINEAR {
        let frame = Frame::new(origin, axis, e1)?;
        let circle = super::circle_curve(frame, radius, true);
        out.found.curves.push(circle);
    } else {
        let first = of(inside * beside, 2.0 * inside * radius);
        loops(first, &mut out, &keep, radius)?;
    }
    let second = of(beside * inside, -2.0 * beside * radius);
    loops(second, &mut out, &keep, radius)?;
    if inside >= -tol::LINEAR {
        let along = (inside * beside).max(0.0).sqrt();
        for top in [radius, -radius] {
            for side in [along, -along] {
                let p = origin + axis * side + e2 * top;
                if !out
                    .found
                    .nodes
                    .iter()
                    .any(|q| q.distance(&p) <= tol::LINEAR)
                {
                    out.found.nodes.push(p);
                }
            }
        }
    }
    Some(Ssi::Curves(out.found))
}

/// The rulings of `s`, a cylinder or a cone.
fn rulings_of(s: &AnalyticSurface) -> Option<Rulings> {
    match *s {
        AnalyticSurface::Cylinder { frame, radius } => {
            let (e1, e2) = basis(frame.z, frame.x);
            Some(Rulings::Cylinder {
                origin: frame.origin,
                axis: frame.z,
                e1,
                e2,
                radius,
            })
        }
        AnalyticSurface::Cone { frame, half_angle } => {
            let (e1, e2) = basis(frame.z, frame.x);
            let (sa, ca) = half_angle.sin_cos();
            Some(Rulings::Cone {
                apex: frame.origin,
                axis: frame.z,
                e1,
                e2,
                sa,
                ca,
            })
        }
        _ => None,
    }
}

/// The apex of a cone.
fn apex(s: &AnalyticSurface) -> Option<Point3> {
    match s {
        AnalyticSurface::Cone { frame, .. } => Some(frame.origin),
        _ => None,
    }
}

/// The roots in [0, 2π) of `d`, rising, from its signs at [`SIGNS`] angles,
/// each crossing bisected to full precision; `None` where `d` comes within
/// `floor` of zero between three angles without crossing it (a double root,
/// or two too near to tell apart).
///
/// Ported from cadrs `ssi_graph::sign_roots`.
fn sign_roots(d: &dyn Fn(f64) -> f64, floor: f64) -> Option<Vec<f64>> {
    let at = |k: usize| TAU * k as f64 / SIGNS as f64;
    let ds: Vec<f64> = (0..SIGNS).map(|k| d(at(k))).collect();
    let mut out = Vec::new();
    for k in 0..SIGNS {
        let (prev, here, next) = (ds[(k + SIGNS - 1) % SIGNS], ds[k], ds[(k + 1) % SIGNS]);
        if (here > 0.0) != (next > 0.0) {
            let (mut x0, mut x1, mut f0) = (at(k), at(k) + TAU / SIGNS as f64, here);
            for _ in 0..200 {
                let m = 0.5 * (x0 + x1);
                if m <= x0 || m >= x1 {
                    break;
                }
                let f = d(m);
                if (f > 0.0) == (f0 > 0.0) {
                    (x0, f0) = (m, f);
                } else {
                    x1 = m;
                }
            }
            out.push((0.5 * (x0 + x1)).rem_euclid(TAU));
            continue;
        }
        // A local least of |d| here without a crossing: how near zero it
        // comes between the neighbouring readings, by a golden-section search
        // for the least of ±d (cadrs `minimize`), to full precision: a touch
        // is a peak far narrower than the readings' spacing.
        let s = if here > 0.0 { 1.0 } else { -1.0 };
        let same = (prev > 0.0) == (here > 0.0);
        if same && s * here <= s * prev && s * here <= s * next {
            let h = TAU / SIGNS as f64;
            let least = golden_least(&|x| s * d(x), at(k) - h, at(k) + h);
            if least < floor {
                return None;
            }
        }
    }
    out.sort_by(f64::total_cmp);
    Some(out)
}

/// The least of `f` over `[a, b]` near its one local least there, by golden
/// sections to full precision.
fn golden_least(f: &dyn Fn(f64) -> f64, mut a: f64, mut b: f64) -> f64 {
    const R: f64 = 0.618_033_988_749_894_9;
    let (mut x1, mut x2) = (b - R * (b - a), a + R * (b - a));
    let (mut f1, mut f2) = (f(x1), f(x2));
    for _ in 0..120 {
        if b - a <= 4.0 * f64::EPSILON * (1.0 + a.abs()) {
            break;
        }
        if f1 < f2 {
            b = x2;
            (x2, f2) = (x1, f1);
            x1 = b - R * (b - a);
            f1 = f(x1);
        } else {
            a = x1;
            (x1, f1) = (x2, f2);
            x2 = a + R * (b - a);
            f2 = f(x2);
        }
    }
    f1.min(f2).min(f(0.5 * (a + b)))
}

/// The loops of `family`'s chord, between its turns, kept where `keep` holds
/// at a point of them; `None` where the turns are not simple or a loop is
/// narrower than [`SMALL`].
fn loops(family: Swept, out: &mut Out, keep: &dyn Fn(Point3) -> bool, size: f64) -> Option<()> {
    let h2 = |t: f64| family.chord_t(t).2;
    let floor = (0.5 * SMALL) * (0.5 * SMALL);
    let turns = sign_roots(&h2, floor)?;
    // Each turn simple: over one reading's spacing h2 grows past the floor
    // from it. A root where it does not is (all but) double: the surfaces
    // touch there, and rounding alone decides the signs about it.
    let spacing = TAU / SIGNS as f64;
    for &t in &turns {
        let slope = family
            .chord_t(crate::operations::boolean_general::jet::Jet::var(t))
            .2
             .0[1];
        if slope.abs() * spacing < floor {
            return None;
        }
    }
    let surfaces = out.surfaces();
    let mut branches = Vec::new();
    if turns.is_empty() {
        if h2(0.0) > 0.0 {
            for sheet in [1.0, -1.0] {
                branches.push(SweptBranch::new(
                    family,
                    Chart::Whole,
                    sheet,
                    [0.0, 0.0],
                    (0.0, TAU),
                    true,
                    0.0,
                    surfaces,
                ));
            }
        }
    } else {
        let n = turns.len();
        for i in 0..n {
            let (t0, t1) = (
                turns.get(i).copied()?,
                turns.get((i + 1) % n).copied()? + if i + 1 == n { TAU } else { 0.0 },
            );
            if t1 <= t0 || h2(0.5 * (t0 + t1)) <= 0.0 {
                continue;
            }
            // A loop whose chord never opens past SMALL is a touch.
            if size * (t1 - t0) < SMALL || h2(0.5 * (t0 + t1)) < floor {
                return None;
            }
            let (m, h) = (0.5 * (t0 + t1), 0.5 * (t1 - t0));
            branches.push(SweptBranch::new(
                family,
                Chart::Loop { m, h },
                1.0,
                [0.0, 0.0],
                (0.0, TAU),
                true,
                0.0,
                surfaces,
            ));
        }
    }
    for b in branches {
        // A point well inside the loop, away from its turns.
        let (lo, hi) = b.domain();
        if keep(b.point_at_chart(lo + 0.25 * (hi - lo))) {
            out.emit(b);
        }
    }
    Some(())
}

/// The intersection of `a` and `b` where one is a cylinder or a cone whose
/// rulings cross the other, a sphere, a cylinder or a cone, all at one sign
/// of `α`; or a cylinder along a torus's axis. `None` where neither order
/// applies, an apex lies on the other surface, or the surfaces touch.
pub(super) fn intersect(
    a: &AnalyticSurface,
    b: &AnalyticSurface,
    region: &BBox,
) -> Option<Result<Ssi>> {
    for s in [a, b] {
        let other = if std::ptr::eq(s, a) { b } else { a };
        if let Some(p) = apex(s) {
            if other.distance(p) <= SMALL {
                return None;
            }
        }
    }
    let keep = |p: Point3| a.distance(p) <= tol::LINEAR && b.distance(p) <= tol::LINEAR;
    let size = |s: &AnalyticSurface| match *s {
        AnalyticSurface::Cylinder { radius, .. } | AnalyticSurface::Sphere { radius, .. } => radius,
        AnalyticSurface::Torus { major, minor, .. } => major + minor,
        _ => 1.0,
    };
    for (ruled, quad) in [(a, b), (b, a)] {
        if let Some(family) = generators_torus(ruled, quad) {
            let mut out = Out::new(region, a, b);
            loops(Swept::GenTorus(family), &mut out, &keep, size(ruled))?;
            return Some(Ok(Ssi::Curves(out.found)));
        }
        let (Some(rulings), Some(quadric)) = (rulings_of(ruled), Quadric::of(quad)) else {
            continue;
        };
        let family = Ruling { rulings, quadric };
        // α of one sign, away from zero, at every ruling.
        let alphas: Vec<f64> = (0..64)
            .map(|i| family.coefs(TAU * i as f64 / 64.0).2)
            .collect();
        let one_sign =
            alphas.iter().all(|&x| x > ALPHA_MIN) || alphas.iter().all(|&x| x < -ALPHA_MIN);
        if !one_sign {
            continue;
        }
        let mut out = Out::new(region, a, b);
        loops(
            Swept::Ruled(family),
            &mut out,
            &keep,
            size(ruled).max(size(quad)),
        )?;
        return Some(Ok(Ssi::Curves(out.found)));
    }
    None
}

/// A cylinder whose axis is parallel to a torus's, off it.
fn generators_torus(c: &AnalyticSurface, t: &AnalyticSurface) -> Option<GeneratorsTorus> {
    let (
        AnalyticSurface::Cylinder { frame, radius },
        AnalyticSurface::Torus {
            frame: tf,
            major,
            minor,
        },
    ) = (*c, *t)
    else {
        return None;
    };
    if !super::parallel(frame.z, tf.z) || major <= minor {
        return None;
    }
    let (e1, e2) = basis(frame.z, frame.x);
    Some(GeneratorsTorus {
        origin: frame.origin,
        axis: frame.z,
        e1,
        e2,
        radius,
        centre: tf.origin,
        major,
        minor,
    })
}

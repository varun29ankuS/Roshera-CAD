//! Analytic pairs where one surface is swept by a family of lines or circles,
//! each meeting the other surface in at most two points: a cylinder's
//! generators against another cylinder or a sphere, a torus's meridian
//! circles against a plane or a sphere, and its parallels against a plane
//! along its axis.
//!
//! Each family is laid out so that its member at angle `θ` depends on
//! `c = cos θ` alone for how far it crosses the other surface: the member's
//! *margin*, in mm, is the least of two functions of `c` that are each
//! monotone on [-1, 1]. So the margin has one maximum over `c`, and the
//! contact is decided from three numbers, each a true distance: the margin at
//! that maximum and at `c = ±1`. A margin within [`tol::LINEAR`] of zero is
//! zero; the branches are then evaluated in closed form along the family,
//! never traced, so a touching point comes back as a point and two branches
//! through a node meet at it.
//!
//! Ported from springrep `src/boolean/ssi/sweep.rs` (MIT OR Apache-2.0,
//! Copyright (c) 2026 Springcraft, Inc.). See `geometry-engine/NOTICE`. The
//! one adaptation of substance: springrep returns every special point in one
//! list; here each is kept as what the family knows it to be -- an isolated
//! touching point, a node where branches cross, or a cut where one loop is
//! parted into open branches (a turn, or the middle of a long arc).

// Reason: the readings vector holds `READINGS + 1` entries and is read at
// indices below that, wrapped modulo its length for a loop.
#![allow(clippy::indexing_slicing)]

use std::f64::consts::{PI, TAU};

use super::{tangent_at, Curves, RawCurve, Ssi, SsiCurve};
use crate::math::{BBox, Point3, Vector3};
use crate::operations::boolean_general::curve::IntersectionCurve;
use crate::operations::boolean_general::error::GeneralSsiError;
use crate::operations::boolean_general::numeric;
use crate::operations::boolean_general::surface::{
    any_perpendicular, unit, AnalyticSurface, Frame,
};
use crate::operations::boolean_general::tol;

type Result<T> = std::result::Result<T, GeneralSsiError>;

/// A one-parameter family of lines or circles sweeping one surface.
trait Family {
    /// The member's two margins at `c = cos θ`, each monotone in `c`; it meets
    /// the other surface where both are at least zero. An unused margin is
    /// `+∞`.
    fn margins(&self, c: f64) -> [f64; 2];
    /// The member's meetings with the other surface at `θ`: `mid ± dir·√h2`,
    /// `h2` negative where it misses.
    fn chord(&self, theta: f64) -> (Point3, Vector3, f64);
    /// The member at `θ` as a curve, for a member that lies on the other
    /// surface.
    fn member(&self, theta: f64) -> Option<SsiCurve>;
}

fn margin(f: &dyn Family, c: f64) -> f64 {
    let [m1, m2] = f.margins(c);
    m1.min(m2)
}

/// The `c` in [-1, 1] where the margin is largest: where its two monotone
/// parts cross when they run opposite ways, otherwise at an end.
fn peak(f: &dyn Family) -> f64 {
    let ([a0, b0], [a1, b1]) = (f.margins(-1.0), f.margins(1.0));
    let (da, db) = (a1 - a0, b1 - b0);
    let finite = a0.is_finite() && b0.is_finite();
    if finite && (da > 0.0) != (db > 0.0) && ((a0 - b0) > 0.0) != ((a1 - b1) > 0.0) {
        return numeric::bisect(
            &mut |c| {
                let [a, b] = f.margins(c);
                a - b
            },
            -1.0,
            1.0,
        );
    }
    if margin(f, 1.0) >= margin(f, -1.0) {
        1.0
    } else {
        -1.0
    }
}

/// How an arc of the family's angle ends.
#[derive(Clone, Copy, Debug)]
enum End {
    /// The two meetings join smoothly: the member turns tangent to the other
    /// surface there.
    Turn,
    /// The two branches cross where the surfaces touch; `h2` is the chord
    /// there, taken out along the arc so that both branches end exactly on
    /// the touching point.
    Node(f64),
    /// A cut in the middle of an arc whose ends are one node; the chord
    /// correction there is `h2`.
    Split(f64),
}

fn snap(m: f64) -> i8 {
    if m > tol::LINEAR {
        1
    } else if m < -tol::LINEAR {
        -1
    } else {
        0
    }
}

/// [`snap`] for a node at θ = 0 or π, where two branches are bent to end on
/// one point: the bend takes the node's margin out of their chords, which
/// moves their points off the other surface by up to the margin, and their
/// fit holds half the tolerance on top of that. So a node's margin is within
/// half the tolerance; past it the members miss or cross there, by the
/// margin's sign.
fn node_snap(m: f64) -> i8 {
    match snap(m) {
        0 if m > 0.5 * tol::LINEAR => 1,
        0 if m < -0.5 * tol::LINEAR => -1,
        s => s,
    }
}

/// The meeting point of `f` at `θ` on branch `sheet` (±1, or 0 for the
/// middle), with `corr` subtracted from the squared half chord.
fn at(f: &dyn Family, theta: f64, sheet: f64, corr: f64) -> Point3 {
    let (mid, dir, h2) = f.chord(theta);
    if sheet == 0.0 {
        return mid;
    }
    mid + dir * (sheet * (h2 - corr).max(0.0).sqrt())
}

/// The meeting point at `θ` with the squared half chords `corrs` of the arc's
/// nodes taken out where the chord is as short as theirs, and less in
/// proportion as it grows.
fn at_closed(f: &dyn Family, theta: f64, sheet: f64, corrs: [f64; 2]) -> Point3 {
    let h2 = f.chord(theta).2;
    let corr = corrs
        .iter()
        .map(|&c| if h2 > c { c * (c / h2) } else { c })
        .fold(0.0, f64::max);
    at(f, theta, sheet, corr)
}

struct Out {
    found: Curves,
    region: BBox,
}

/// How many points a branch is read at to find where it passes through the
/// region.
const READINGS: usize = 1024;

fn region_is_empty(r: &BBox) -> bool {
    !(r.min.x <= r.max.x && r.min.y <= r.max.y && r.min.z <= r.max.z)
}

impl Out {
    fn fit(
        &mut self,
        sample: &dyn Fn(f64) -> Point3,
        range: (f64, f64),
        closed: bool,
        a: &AnalyticSurface,
        b: &AnalyticSurface,
    ) -> Result<()> {
        // Only what passes through the region can lie on both faces: only
        // that is fitted, each stretch reaching one reading past it at each
        // end. A branch between two readings lies within their spacing of
        // either, so the region is grown by the widest spacing.
        let s_at = |k: usize| range.0 + (range.1 - range.0) * k as f64 / READINGS as f64;
        let pts: Vec<Point3> = (0..=READINGS).map(|k| sample(s_at(k))).collect();
        let step = pts
            .windows(2)
            .map(|w| w[0].distance(&w[1]))
            .fold(0.0, f64::max);
        let pad = Vector3::new(1.0, 1.0, 1.0) * (step + tol::LINEAR);
        let (lo, hi) = (self.region.min - pad, self.region.max + pad);
        // Round a loop the last reading is the first again.
        let n = if closed { READINGS } else { READINGS + 1 };
        let inside: Vec<bool> = pts[..n]
            .iter()
            .map(|p| {
                p.x >= lo.x
                    && p.x <= hi.x
                    && p.y >= lo.y
                    && p.y <= hi.y
                    && p.z >= lo.z
                    && p.z <= hi.z
            })
            .collect();
        if region_is_empty(&self.region) || inside.iter().all(|&x| x) {
            return self.fit_whole(sample, range, closed, a, b);
        }
        // Stretches of readings inside, each fitted from the reading before
        // it to the one after: round a loop they are read from a reading
        // outside, and may run past the range's end.
        let start = if closed {
            inside.iter().position(|&x| !x).unwrap_or(0)
        } else {
            0
        };
        let at = |k: usize| {
            let k = if closed { k } else { k.min(READINGS) };
            range.0 + (range.1 - range.0) * k as f64 / READINGS as f64
        };
        let mut k = start;
        while k < start + n {
            if !inside[k % n] {
                k += 1;
                continue;
            }
            let first = k;
            while k < start + n && inside[k % n] {
                k += 1;
            }
            let from = if first == 0 { range.0 } else { at(first - 1) };
            self.fit_whole(sample, (from, at(k)), false, a, b)?;
        }
        Ok(())
    }

    fn fit_whole(
        &mut self,
        sample: &dyn Fn(f64) -> Point3,
        range: (f64, f64),
        closed: bool,
        a: &AnalyticSurface,
        b: &AnalyticSurface,
    ) -> Result<()> {
        let c =
            IntersectionCurve::fit_sampled_seeded(&|s, _| sample(s), range, *a, *b, closed, 24)?;
        let range = c.domain();
        self.found.curves.push(SsiCurve {
            curve: RawCurve::Fitted(c),
            range,
            closed,
            tangent: false,
        });
        Ok(())
    }

    /// The branches over the arc `θ` in [t0, t1].
    fn arc(
        &mut self,
        f: &dyn Family,
        (t0, t1): (f64, f64),
        (k0, k1): (End, End),
        (a, b): (&AnalyticSurface, &AnalyticSurface),
    ) -> Result<()> {
        if let (End::Turn, End::Turn) = (k0, k1) {
            let (m, h) = (0.5 * (t0 + t1), 0.5 * (t1 - t0));
            let sample = |phi: f64| {
                let sheet = if phi.sin() >= 0.0 { 1.0 } else { -1.0 };
                at(f, m - h * phi.cos(), sheet, 0.0)
            };
            return self.fit(&sample, (0.0, TAU), true, a, b);
        }
        if let (End::Node(h0), End::Node(_)) = (k0, k1) {
            if t1 - t0 > 1.5 * PI {
                let m = 0.5 * (t0 + t1);
                for sheet in [1.0, -1.0] {
                    self.found.cuts.push(at_closed(f, m, sheet, [h0, h0]));
                }
                self.arc(f, (t0, m), (k0, End::Split(h0)), (a, b))?;
                return self.arc(f, (m, t1), (End::Split(h0), k1), (a, b));
            }
        }
        let corr = |k: End| match k {
            End::Node(h2) | End::Split(h2) => h2,
            End::Turn => 0.0,
        };
        let (c0, c1) = (corr(k0), corr(k1));
        let theta = |s: f64| match (k0, k1) {
            (End::Turn, _) => t0 + (t1 - t0) * (1.0 - (0.5 * PI * s).cos()),
            (_, End::Turn) => t0 + (t1 - t0) * (0.5 * PI * s).sin(),
            _ => t0 + (t1 - t0) * s,
        };
        for (k, t) in [(k0, t0), (k1, t1)] {
            if let End::Turn = k {
                self.found.cuts.push(at(f, t, 0.0, 0.0));
            }
        }
        for sheet in [1.0, -1.0] {
            let sample = |s: f64| at_closed(f, theta(s), sheet, [c0, c1]);
            self.fit(&sample, (0.0, 1.0), false, a, b)?;
        }
        Ok(())
    }
}

/// The intersection of `a` and `b` where `f` sweeps one of them and `other`
/// is the other.
fn solve(
    f: &dyn Family,
    other: &AnalyticSurface,
    a: &AnalyticSurface,
    b: &AnalyticSurface,
    region: &BBox,
) -> Result<Ssi> {
    let c_peak = peak(f);
    let m_peak = margin(f, c_peak);
    let mut out = Out {
        found: Curves::default(),
        region: *region,
    };
    let thetas = |c: f64| {
        let t = c.clamp(-1.0, 1.0).acos();
        if t == 0.0 || t == PI {
            vec![t]
        } else {
            vec![t, -t]
        }
    };
    match snap(m_peak) {
        -1 => {}
        0 => {
            let [m1, m2] = f.margins(c_peak);
            for t in thetas(c_peak) {
                // A member within the tolerance of the other surface all along
                // lies on it.
                if m1.abs() <= tol::LINEAR && m2.abs() <= tol::LINEAR {
                    if let Some(mut curve) = f.member(t) {
                        let p = match curve.curve {
                            RawCurve::Circle { frame, radius } => frame.origin + frame.x * radius,
                            _ => at(f, t, 0.0, 0.0),
                        };
                        curve.tangent = tangent_at(a, b, p);
                        out.found.curves.push(curve);
                        continue;
                    }
                }
                let p = at(f, t, 0.0, 0.0);
                out.found.touching.push((p + other.foot(p)) * 0.5);
            }
        }
        _ => {
            // Each end of the arc in `c`: past ±1 the arcs either side of
            // θ = 0 (or π) are one.
            let end = |e: f64| -> Option<(f64, End)> {
                let m = margin(f, e);
                match node_snap(m) {
                    1 => None,
                    0 => Some((e, End::Node(f.chord(if e > 0.0 { 0.0 } else { PI }).2))),
                    _ => {
                        let root =
                            numeric::bisect(&mut |c| margin(f, c), e.min(c_peak), e.max(c_peak));
                        Some((root, End::Turn))
                    }
                }
            };
            match (end(-1.0), end(1.0)) {
                (None, None) => {
                    for sheet in [1.0, -1.0] {
                        let sample = |t: f64| at(f, t, sheet, 0.0);
                        out.fit(&sample, (0.0, TAU), true, a, b)?;
                    }
                }
                (Some((lo, kl)), None) => {
                    let t = lo.acos();
                    out.arc(f, (-t, t), (kl, kl), (a, b))?;
                }
                (None, Some((hi, kh))) => {
                    let t = hi.acos();
                    out.arc(f, (t, TAU - t), (kh, kh), (a, b))?;
                }
                (Some((lo, kl)), Some((hi, kh))) => {
                    let (tl, th) = (lo.acos(), hi.acos());
                    out.arc(f, (th, tl), (kh, kl), (a, b))?;
                    out.arc(f, (-tl, -th), (kl, kh), (a, b))?;
                }
            }
            for (c, t) in [(-1.0, PI), (1.0, 0.0)] {
                if node_snap(margin(f, c)) == 0 {
                    out.found.nodes.push(at(f, t, 0.0, 0.0));
                }
            }
        }
    }
    Ok(Ssi::Curves(out.found))
}

/// Two unit vectors square to each other and to `z`, the first along `x`
/// where it has a part square to `z`.
fn basis(z: Vector3, x: Vector3) -> (Vector3, Vector3) {
    let e1 = unit(x - z * x.dot(&z)).unwrap_or_else(|| any_perpendicular(z));
    (e1, z.cross(&e1))
}

/// A torus's meridian circles, `centre(θ) = origin + major·ρ(θ)`,
/// `ρ(θ) = cos θ·e1 + sin θ·e2`.
#[derive(Clone, Copy, Debug)]
struct Meridians {
    frame: Frame,
    major: f64,
    minor: f64,
    e1: Vector3,
    e2: Vector3,
}

impl Meridians {
    fn new(frame: Frame, major: f64, minor: f64, toward: Vector3) -> Meridians {
        let (e1, e2) = basis(frame.z, toward);
        Meridians {
            frame,
            major,
            minor,
            e1,
            e2,
        }
    }

    fn radial(&self, theta: f64) -> Vector3 {
        self.e1 * theta.cos() + self.e2 * theta.sin()
    }

    /// A point `(s, w)` of the meridian half plane at `θ`.
    fn world(&self, theta: f64, s: f64, w: f64) -> Point3 {
        self.frame.origin + self.radial(theta) * s + self.frame.z * w
    }

    fn circle(&self, theta: f64) -> SsiCurve {
        let rho = self.radial(theta);
        let frame = Frame {
            origin: self.frame.origin + rho * self.major,
            x: rho,
            y: self.frame.z,
            z: rho.cross(&self.frame.z),
        };
        SsiCurve {
            curve: RawCurve::Circle {
                frame,
                radius: self.minor,
            },
            range: (0.0, TAU),
            closed: true,
            tangent: false,
        }
    }
}

/// A cylinder's generators against a cylinder whose axis is not parallel to
/// them.
struct GeneratorsCylinder {
    origin: Point3,
    axis: Vector3,
    radius: f64,
    e1: Vector3,
    e2: Vector3,
    other: Frame,
    other_radius: f64,
    /// The axes' signed distance along `e1`, their common normal.
    delta: f64,
}

impl Family for GeneratorsCylinder {
    fn margins(&self, c: f64) -> [f64; 2] {
        let s = self.delta + self.radius * c;
        [self.other_radius - s, self.other_radius + s]
    }

    fn chord(&self, theta: f64) -> (Point3, Vector3, f64) {
        let a1 = self.other.z;
        let base = self.origin + (self.e1 * theta.cos() + self.e2 * theta.sin()) * self.radius;
        let w = base - self.other.origin;
        let g = w - a1 * w.dot(&a1);
        let h = self.axis - a1 * self.axis.dot(&a1);
        let hh = h.magnitude_squared();
        let t0 = -g.dot(&h) / hh;
        let d = (self.delta + self.radius * theta.cos()).abs();
        let r = self.other_radius;
        (base + self.axis * t0, self.axis, (r - d) * (r + d) / hh)
    }

    fn member(&self, _: f64) -> Option<SsiCurve> {
        None
    }
}

/// A cylinder's generators against a sphere whose centre is off the axis.
struct GeneratorsSphere {
    origin: Point3,
    axis: Vector3,
    radius: f64,
    e1: Vector3,
    e2: Vector3,
    centre: Point3,
    big: f64,
    /// The centre's distance from the axis, along `e1`.
    sigma: f64,
}

impl Family for GeneratorsSphere {
    fn margins(&self, c: f64) -> [f64; 2] {
        let (s, r) = (self.sigma, self.radius);
        let d2 = s * s + r * r + 2.0 * s * r * c;
        [self.big - d2.max(0.0).sqrt(), f64::INFINITY]
    }

    fn chord(&self, theta: f64) -> (Point3, Vector3, f64) {
        let base = self.origin + (self.e1 * theta.cos() + self.e2 * theta.sin()) * self.radius;
        let w = base - self.centre;
        let t0 = -w.dot(&self.axis);
        let foot = base + self.axis * t0;
        let d = foot.distance(&self.centre);
        (foot, self.axis, (self.big - d) * (self.big + d))
    }

    fn member(&self, _: f64) -> Option<SsiCurve> {
        None
    }
}

/// A torus's meridians against a plane neither square to the axis nor
/// holding it.
struct MeridiansPlane {
    m: Meridians,
    /// The normal's parts along `e1` and along the axis.
    na: f64,
    nz: f64,
    /// The plane's offset from the torus's centre along its normal.
    e: f64,
}

impl Family for MeridiansPlane {
    fn margins(&self, c: f64) -> [f64; 2] {
        let (big, r) = (self.m.major, self.m.minor);
        let reach = r * (self.na * self.na * c * c + self.nz * self.nz).sqrt();
        let off = big * self.na * c - self.e;
        [reach - off, reach + off]
    }

    fn chord(&self, theta: f64) -> (Point3, Vector3, f64) {
        let (big, r) = (self.m.major, self.m.minor);
        let (mx, mz) = (self.na * theta.cos(), self.nz);
        let mm = mx * mx + mz * mz;
        let off = big * mx - self.e;
        let (fs, fw) = (big - mx * off / mm, -mz * off / mm);
        let inv = 1.0 / mm.sqrt();
        let foot = self.m.world(theta, fs, fw);
        let dir = self.m.radial(theta) * (-mz * inv) + self.m.frame.z * (mx * inv);
        (foot, dir, r * r - off * off / mm)
    }

    fn member(&self, _: f64) -> Option<SsiCurve> {
        None
    }
}

/// A torus's parallels, the circles about its axis at tube angle `v`, of
/// radius `ρ = major + minor·cos v` at height `minor·sin v`, against a plane
/// along the axis at offset `e`.
struct ParallelsPlane {
    frame: Frame,
    major: f64,
    minor: f64,
    /// The plane's normal, square to the axis, and the axis crossed with it.
    n: Vector3,
    along: Vector3,
    /// The plane's offset from the torus's centre along `n`.
    e: f64,
}

impl Family for ParallelsPlane {
    fn margins(&self, c: f64) -> [f64; 2] {
        let rho = self.major + self.minor * c;
        [rho - self.e.abs(), f64::INFINITY]
    }

    fn chord(&self, theta: f64) -> (Point3, Vector3, f64) {
        let (s, c) = theta.sin_cos();
        let rho = self.major + self.minor * c;
        let centre = self.frame.origin + self.frame.z * (self.minor * s);
        (
            centre + self.n * self.e,
            self.along,
            (rho - self.e) * (rho + self.e),
        )
    }

    fn member(&self, _: f64) -> Option<SsiCurve> {
        None
    }
}

/// A torus's meridians against a sphere whose centre is off the axis.
struct MeridiansSphere {
    m: Meridians,
    /// The centre's distance from the axis (along `e1`) and height along it.
    sigma: f64,
    zeta: f64,
    big: f64,
}

impl MeridiansSphere {
    /// In the meridian plane at `c`: the distance between the meridian's
    /// centre and the foot of the sphere's centre, and the centre's distance
    /// off the plane, squared.
    fn offsets(&self, c: f64) -> (f64, f64) {
        let r = self.m.major;
        let d = (r - self.sigma * c).hypot(self.zeta);
        (d, (self.sigma * self.sigma * (1.0 - c * c)).max(0.0))
    }
}

impl Family for MeridiansSphere {
    fn margins(&self, c: f64) -> [f64; 2] {
        let r = self.m.minor;
        let (d, h2) = self.offsets(c);
        let near = ((d - r) * (d - r) + h2).sqrt();
        let far = ((d + r) * (d + r) + h2).sqrt();
        [self.big - near, far - self.big]
    }

    fn chord(&self, theta: f64) -> (Point3, Vector3, f64) {
        let (big, r) = (self.m.major, self.m.minor);
        let c = theta.cos();
        let (d, h2) = self.offsets(c);
        let rho2 = (self.big - h2.sqrt()) * (self.big + h2.sqrt());
        // From the meridian's centre toward the foot of the sphere's centre.
        let (ux, uz) = if d > 0.0 {
            ((self.sigma * c - big) / d, self.zeta / d)
        } else {
            (1.0, 0.0)
        };
        let x = if d > 0.0 {
            (d * d + r * r - rho2) / (2.0 * d)
        } else {
            0.0
        };
        let foot = self.m.world(theta, big + ux * x, uz * x);
        let dir = self.m.radial(theta) * (-uz) + self.m.frame.z * ux;
        (foot, dir, (r - x) * (r + x))
    }

    fn member(&self, theta: f64) -> Option<SsiCurve> {
        Some(self.m.circle(theta))
    }
}

fn generators_cylinder(
    (b, rb): (&Frame, f64),
    (other, ro): (&Frame, f64),
) -> Option<GeneratorsCylinder> {
    let n = unit(other.z.cross(&b.z))?;
    let mut delta = (b.origin - other.origin).dot(&n);
    let n = if delta < 0.0 {
        delta = -delta;
        -n
    } else {
        n
    };
    let (e1, e2) = basis(b.z, n);
    Some(GeneratorsCylinder {
        origin: b.origin,
        axis: b.z,
        radius: rb,
        e1,
        e2,
        other: *other,
        other_radius: ro,
        delta,
    })
}

/// The intersection of `a` and `b` by a family sweeping one of them, for the
/// pairs that have one: cylinders whose axes are not parallel, a cylinder and
/// a sphere off its axis, and a torus against a plane or a sphere off its
/// axis. `None` for any other pair, or one these do not decide; a fit past
/// its cap is a typed refusal. Only the stretches of the branches through
/// `region` are fitted.
pub(super) fn intersect(
    a: &AnalyticSurface,
    b: &AnalyticSurface,
    region: &BBox,
) -> Option<Result<Ssi>> {
    use AnalyticSurface as A;
    let run = |f: &dyn Family, other: &AnalyticSurface| Some(solve(f, other, a, b, region));
    // A torus whose tube passes its axis is not swept by meridians that each
    // keep to one side; one whose tube reaches the axis still is.
    for s in [a, b] {
        if let A::Torus { major, minor, .. } = s {
            if major < minor {
                return None;
            }
        }
    }
    match (a, b) {
        (
            A::Cylinder {
                frame: x,
                radius: rx,
            },
            A::Cylinder {
                frame: y,
                radius: ry,
            },
        ) => {
            // The smaller one sweeps: its generators cross the other's axis at
            // the steeper angle.
            let (sweep, other, os) = if rx <= ry {
                ((x, *rx), (y, *ry), b)
            } else {
                ((y, *ry), (x, *rx), a)
            };
            run(&generators_cylinder(sweep, other)?, os)
        }
        (
            A::Cylinder { frame: c, radius },
            A::Sphere {
                frame: s,
                radius: big,
            },
        )
        | (
            A::Sphere {
                frame: s,
                radius: big,
            },
            A::Cylinder { frame: c, radius },
        ) => {
            let other = if matches!(a, A::Sphere { .. }) { a } else { b };
            let w = s.origin - c.origin;
            let q = w - c.z * w.dot(&c.z);
            let sigma = q.magnitude();
            if sigma <= tol::LINEAR {
                return None;
            }
            let (e1, e2) = basis(c.z, -q);
            run(
                &GeneratorsSphere {
                    origin: c.origin,
                    axis: c.z,
                    radius: *radius,
                    e1,
                    e2,
                    centre: s.origin,
                    big: *big,
                    sigma,
                },
                other,
            )
        }
        (
            A::Torus {
                frame: t,
                major,
                minor,
            },
            A::Plane { frame: p },
        )
        | (
            A::Plane { frame: p },
            A::Torus {
                frame: t,
                major,
                minor,
            },
        ) => {
            let other = if matches!(a, A::Plane { .. }) { a } else { b };
            if let Some(f) = parallels_plane((t, *major, *minor), p) {
                return run(&f, other);
            }
            let f = meridians_plane((t, *major, *minor), p)?;
            run(&f, other)
        }
        (
            A::Torus {
                frame: t,
                major,
                minor,
            },
            A::Sphere { frame: s, radius },
        )
        | (
            A::Sphere { frame: s, radius },
            A::Torus {
                frame: t,
                major,
                minor,
            },
        ) => {
            let other = if matches!(a, A::Sphere { .. }) { a } else { b };
            let w = s.origin - t.origin;
            let zeta = w.dot(&t.z);
            let q = w - t.z * zeta;
            let sigma = q.magnitude();
            if sigma <= tol::LINEAR {
                return None;
            }
            run(
                &MeridiansSphere {
                    m: Meridians::new(*t, *major, *minor, q),
                    sigma,
                    zeta,
                    big: *radius,
                },
                other,
            )
        }
        _ => None,
    }
}

/// A torus's parallels against a plane along its axis, where it is: within
/// [`tol::ANGULAR`] of square to the plane's normal.
fn parallels_plane((t, major, minor): (&Frame, f64, f64), p: &Frame) -> Option<ParallelsPlane> {
    let n = p.z;
    if n.dot(&t.z).abs() > tol::ANGULAR {
        return None;
    }
    let n = unit(n - t.z * n.dot(&t.z))?;
    Some(ParallelsPlane {
        frame: *t,
        major,
        minor,
        n,
        along: t.z.cross(&n),
        e: n.dot(&(p.origin - t.origin)),
    })
}

fn meridians_plane((t, major, minor): (&Frame, f64, f64), p: &Frame) -> Option<MeridiansPlane> {
    let n = p.z;
    let nz = n.dot(&t.z);
    let perp = n - t.z * nz;
    let na = perp.magnitude();
    if na <= tol::ANGULAR {
        return None;
    }
    Some(MeridiansPlane {
        m: Meridians::new(*t, major, minor, perp),
        na,
        nz,
        e: n.dot(&(p.origin - t.origin)),
    })
}

/// A plane holding a torus's axis cuts it in the two meridian circles in that
/// plane. They lie on the torus and off the plane by its offset from the
/// axis, so the plane holds the axis where that is within half the tolerance.
pub(super) fn plane_through_axis(t: &AnalyticSurface, p: &Frame) -> Option<Ssi> {
    let AnalyticSurface::Torus {
        frame,
        major,
        minor,
    } = *t
    else {
        return None;
    };
    let n = p.z;
    if n.dot(&frame.z).abs() > tol::ANGULAR
        || n.dot(&(p.origin - frame.origin)).abs() > 0.5 * tol::LINEAR
    {
        return None;
    }
    let m = Meridians::new(frame, major, minor, n.cross(&frame.z));
    Some(Ssi::Curves(Curves {
        curves: [0.0, PI].into_iter().map(|theta| m.circle(theta)).collect(),
        ..Curves::default()
    }))
}

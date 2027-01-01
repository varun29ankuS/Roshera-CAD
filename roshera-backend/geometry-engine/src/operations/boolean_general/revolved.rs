//! A [`Meridian`] turned about an axis, as the pipeline asks after a surface:
//! its points, the foot of a point and how fast it moves, where a ray crosses
//! it, how near a plane comes to touching it, how far two of them lie apart.
//! The older five surfaces answer these where they are asked; here they are
//! one subject, and each question's match holds one line.

use super::meridian::{Meridian, Squared};
use super::param::to_local;
use super::surface::{unit, AnalyticSurface, Frame};
use super::tol;
use crate::math::{Point3, Vector3};

/// A point about the frame's axis: its distance from it, its height, and the
/// direction it lies in, the frame's `x` on the axis itself.
fn about(f: &Frame, p: Point3) -> (f64, f64, Vector3) {
    let l = to_local(f, p);
    let rho = l.x.hypot(l.y);
    let e = if rho > 0.0 {
        f.x * (l.x / rho) + f.y * (l.y / rho)
    } else {
        f.x
    };
    (rho, l.z, e)
}

pub(crate) fn kind(m: &Meridian) -> &'static str {
    match m {
        Meridian::Ellipse { .. } => "spheroid",
        Meridian::Parabola { .. } => "paraboloid",
        Meridian::Cup { .. } => "two-sheet hyperboloid",
        Meridian::Waist { .. } => "one-sheet hyperboloid",
        Meridian::Spindle { major, .. } if *major < 0.0 => "lemon",
        Meridian::Spindle { .. } => "apple",
    }
}

/// The point at `v` in the half plane towards the unit `e`.
pub(crate) fn point(f: &Frame, m: &Meridian, e: Vector3, v: f64) -> Point3 {
    let (rho, z) = m.at(v);
    f.origin + e * rho + f.z * z
}

pub(crate) fn signed_distance(f: &Frame, m: &Meridian, p: Point3) -> f64 {
    let (rho, z, _) = about(f, p);
    m.signed_distance(rho, z)
}

pub(crate) fn foot(f: &Frame, m: &Meridian, p: Point3) -> Point3 {
    let (rho, z, e) = about(f, p);
    point(f, m, e, m.nearest(rho, z))
}

/// Whether `v` is a pole.
fn at_pole(m: &Meridian, v: f64) -> bool {
    let (lo, hi) = m.poles();
    lo == Some(v) || hi == Some(v)
}

/// The outward normal at the surface's point nearest `p`; `None` at a
/// spindle's tip.
pub(crate) fn normal_near(f: &Frame, m: &Meridian, p: Point3) -> Option<Vector3> {
    let (rho, z, e) = about(f, p);
    let v = m.nearest(rho, z);
    if m.pointed() && (at_pole(m, v) || m.at(v).0 <= 0.0) {
        return None;
    }
    let (nr, nz) = m.normal(v);
    unit(e * nr + f.z * nz)
}

/// The point of the surface nearest `p`, and how fast it moves where `p`
/// moves with `d`. `None` at a tip, and where `p` has no one nearest point.
pub(crate) fn foot_rate(
    f: &Frame,
    m: &Meridian,
    p: Point3,
    d: Vector3,
) -> Option<(Point3, Vector3)> {
    let (rho, z, e) = about(f, p);
    let v = m.nearest(rho, z);
    if m.pointed() && at_pole(m, v) {
        return None;
    }
    let (r, _) = m.at(v);
    let (nr, nz) = m.normal(v);
    let n = e * nr + f.z * nz;
    // The surface `off` away from this one runs longer by its bend.
    let off = m.signed_distance(rho, z);
    let along = 1.0 + off * m.bend(v);
    if !(along > 0.0) {
        return None;
    }
    let level = d - n * d.dot(&n);
    let round = f.z.cross(&e);
    let turned = round * level.dot(&round);
    // On the axis the surface bends alike every way.
    let across = if rho > 0.0 { r / rho } else { 1.0 / along };
    Some((
        point(f, m, e, v),
        (level - turned) * (1.0 / along) + turned * across,
    ))
}

/// The surface's equation along the line `o + t·d`, `a t² + b t + c`: `ρ²`
/// less what it is on the surface at that height. `None` for a spindle.
pub(crate) fn along_line(f: &Frame, m: &Meridian, o: Point3, d: Vector3) -> Option<[f64; 3]> {
    let Squared { c0, c1, c2 } = m.squared()?;
    let (l, w) = (
        to_local(f, o),
        Vector3::new(d.dot(&f.x), d.dot(&f.y), d.dot(&f.z)),
    );
    Some([
        w.x * w.x + w.y * w.y - c2 * w.z * w.z,
        2.0 * (l.x * w.x + l.y * w.y) - (c1 + 2.0 * c2 * l.z) * w.z,
        l.x * l.x + l.y * l.y - (c0 + l.z * (c1 + c2 * l.z)),
    ])
}

/// Whether a point of the quadric's equation at height `z` over the frame's
/// origin lies on the sheet the surface is: a cup's equation holds its mirror
/// below the origin too.
pub(crate) fn own_sheet(m: &Meridian, z: f64) -> bool {
    !matches!(m, Meridian::Cup { .. }) || z > 0.0
}

/// Where the ray `p + t·d` (unit `d`) crosses the surface, with its outward
/// normal there; `None` where it touches it or crosses it within the tangent
/// angle, which leaves the side it passes on to unread.
pub(crate) fn ray(s: &AnalyticSurface, p: Point3, d: Vector3) -> Option<Vec<(f64, Vector3)>> {
    let AnalyticSurface::Revolved { frame, meridian } = s else {
        return Some(Vec::new());
    };
    let roots = match along_line(frame, meridian, p, d) {
        None => {
            let met = super::csi::ray_torus(p, d, s);
            if !met.touches.is_empty() {
                return None;
            }
            met.crosses
        }
        Some([a, b, c]) => {
            let near = -b / (2.0 * a);
            if near.is_finite()
                && near.abs() <= tol::MODEL_SIZE * tol::MODEL_SIZE
                && signed_distance(frame, meridian, p + d * near).abs() <= tol::LINEAR
            {
                return None;
            }
            let disc = b * b - 4.0 * a * c;
            if disc <= 0.0 {
                Vec::new()
            } else {
                let q = -0.5 * (b + disc.sqrt().copysign(b));
                [q / a, c / q]
                    .into_iter()
                    .filter(|t| t.is_finite())
                    .filter(|&t| own_sheet(meridian, to_local(frame, p + d * t).z))
                    .collect()
            }
        }
    };
    let mut out = Vec::with_capacity(roots.len());
    for t in roots {
        let n = normal_near(frame, meridian, p + d * t)?;
        if n.dot(&d).abs() < tol::TANGENT {
            return None;
        }
        out.push((t, n));
    }
    Some(out)
}

/// Where the surface lies along a plane with the unit normal `n`: the points
/// at which its own normal is `n` or `−n`.
pub(crate) fn facing(f: &Frame, m: &Meridian, n: Vector3) -> Vec<Point3> {
    let nz = n.dot(&f.z);
    let side = n - f.z * nz;
    let nr = side.magnitude();
    let e = unit(side).unwrap_or(f.x);
    // For either sense of `n`, turned to the half plane in which its part
    // across the axis points outward, or straight inward.
    let mut out = Vec::new();
    let mut put = |v: f64, e: Vector3| out.push(point(f, m, e, v));
    for s in [1.0, -1.0] {
        let nz = s * nz;
        match *m {
            Meridian::Ellipse { a, b } => put((b * nz).atan2(a * nr), e * s),
            Meridian::Parabola { k } if nz < 0.0 => put(-nr / (2.0 * k * nz), e * s),
            Meridian::Cup { a, b } if nz < 0.0 && b * -nz > a * nr => {
                // `tanh v = a nr / (b |nz|)`.
                put((a * nr / (b * -nz)).atanh(), e * s);
            }
            Meridian::Waist { a, b } if a * nr > b * nz.abs() => {
                put((-b * nz / (a * nr)).atanh(), e * s);
            }
            Meridian::Spindle { .. } => {
                let (lo, hi) = m.poles();
                for (nr, e) in [(nr, e * s), (-nr, e * -s)] {
                    let v = nz.atan2(nr);
                    if lo.is_some_and(|lo| v >= lo) && hi.is_some_and(|hi| v <= hi) {
                        put(v, e);
                    }
                }
            }
            _ => {}
        }
    }
    if m.pointed() {
        let (lo, hi) = m.poles();
        for v in [lo, hi].into_iter().flatten() {
            put(v, f.x);
        }
    }
    out
}

/// Whether the plane comes within [`tol::BAND`] of touching the turned
/// surface: along it at one of its points, or at a tip.
pub(crate) fn near(turned: &AnalyticSurface, plane: &AnalyticSurface) -> bool {
    match (turned, plane) {
        (AnalyticSurface::Revolved { frame, meridian }, AnalyticSurface::Plane { frame: p }) => {
            facing(frame, meridian, p.z)
                .iter()
                .any(|q| p.z.dot(&(*q - p.origin)).abs() <= tol::BAND)
        }
        _ => false,
    }
}

/// How far two such surfaces of one kind lie apart at most, over `reach`; and
/// `None` for two kinds, and for two of which one opens the other way.
pub(crate) fn offset(
    (fa, ma): (&Frame, &Meridian),
    (fb, mb): (&Frame, &Meridian),
    reach: f64,
) -> Option<f64> {
    let sizes = |(a, b): (f64, f64), (c, d): (f64, f64)| (a - c).abs().max((b - d).abs());
    let (off, far) = match (*ma, *mb) {
        (Meridian::Ellipse { a, b }, Meridian::Ellipse { a: c, b: d }) => {
            (sizes((a, b), (c, d)), a.max(b))
        }
        (Meridian::Spindle { major, minor }, Meridian::Spindle { major: c, minor: d }) => {
            // The tips move by more than the sizes do where the arcs meet the
            // axis at a small angle.
            let tip = |major: f64, minor: f64| ((minor - major) * (minor + major)).sqrt();
            (
                sizes((major, minor), (c, d)).max((tip(major, minor) - tip(c, d)).abs()),
                minor + major.abs(),
            )
        }
        // Of the open ones, over the height the faces reach.
        (Meridian::Parabola { k }, Meridian::Parabola { k: c }) => {
            ((k - c).abs() * reach * reach, reach)
        }
        (Meridian::Cup { a, b }, Meridian::Cup { a: c, b: d })
        | (Meridian::Waist { a, b }, Meridian::Waist { a: c, b: d }) => {
            let slope = (a / b - c / d).abs().max((b / a - d / c).abs());
            (sizes((a, b), (c, d)).max(slope * reach), reach)
        }
        _ => return None,
    };
    let open = matches!(ma, Meridian::Parabola { .. } | Meridian::Cup { .. });
    if open && fa.z.dot(&fb.z) <= 0.0 {
        return None;
    }
    Some(
        off.max(fa.origin.distance(&fb.origin))
            .max(fa.z.cross(&fb.z).magnitude() * far),
    )
}

/// The least and greatest height, and the farthest from the axis, of the part
/// of the surface whose edges lie between the heights `h0` and `h1`: past
/// them where it closes over a pole.
pub(crate) fn extent(m: &Meridian, (h0, h1): (f64, f64)) -> ((f64, f64), f64) {
    let (lo, hi) = m.heights();
    let (h0, h1) = if m.closed() {
        (lo, hi)
    } else if m.poles().0.is_some() {
        (lo, h1)
    } else {
        (h0, h1)
    };
    ((h0, h1), m.widest(h0, h1))
}

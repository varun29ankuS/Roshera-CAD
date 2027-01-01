//! Two round surfaces either side of a plane that both of them touch.
//!
//! A ring's top is a circle in the plane square to its axis, and all else of it is below.
//! A rod across the axis that rests on that plane touches it along a line, and a ring that
//! stands on it along a circle; so what the two share is where the two lines in the plane
//! meet, and nothing else. Where they are tangent there too, the surfaces part by the
//! fourth power of the way off, too slowly for a search to tell a touch from a crossing.
//!
//! So it is with a rod beside a ring, square to its axis: seen along the rod the ring fills
//! what lies between its tube on the one side and on the other, and a rod that touches the
//! tube there from outside touches it nowhere else.

use super::super::surface::AnalyticSurface;
use super::{parallel, touch, Curves, Frame, Ssi};
use crate::math::{Point3, Vector3};

/// The answer for a torus and a cylinder square to its axis, or another torus about a
/// parallel one, that touch one plane from either side; `None` for any others.
pub(super) fn intersect(a: &AnalyticSurface, b: &AnalyticSurface) -> Option<Ssi> {
    let AnalyticSurface::Torus {
        frame,
        major,
        minor,
    } = *a
    else {
        return None;
    };
    let up = frame.z;
    let (from, size) = match *b {
        AnalyticSurface::Cylinder { frame: rod, radius }
            if rod.z.dot(&up).abs() <= touch() && major > minor =>
        {
            (rod.origin, radius)
        }
        AnalyticSurface::Torus {
            frame: other,
            major: wide,
            minor: thick,
        } if parallel(other.z, up) && major > minor && wide > thick => (other.origin, thick),
        _ => return None,
    };
    // On the side of the ring the other is on.
    let high = (from - frame.origin).dot(&up);
    let side = high.signum();
    if (high.abs() - (minor + size)).abs() > touch() {
        let AnalyticSurface::Cylinder { frame: rod, .. } = *b else {
            return None;
        };
        let off = from - frame.origin;
        let out = off - up * high - rod.z * off.dot(&rod.z);
        return beside([major, minor + size], [out, up * high]).map(|way| {
            let tube = frame.origin + out * (major / out.magnitude());
            Ssi::Curves(Curves {
                touching: vec![tube + way * minor],
                ..Curves::default()
            })
        });
    }
    let centre = frame.origin + up * (side * minor);
    let apart = from - centre;
    let apart = apart - up * apart.dot(&up);
    let touching = match *b {
        AnalyticSurface::Cylinder { frame: rod, .. } => {
            // The foot of the ring's centre on the rod's line.
            let foot = apart - rod.z * apart.dot(&rod.z);
            line_and_circle(centre, major, foot, rod.z)
        }
        AnalyticSurface::Torus { major: wide, .. } => {
            circles(centre, [major, wide], apart, &frame)?
        }
        _ => return None,
    };
    Some(Ssi::Curves(Curves {
        touching,
        ..Curves::default()
    }))
}

/// Which way from the middle of a ring's tube a rod `out` and `up` from the ring's centre
/// is, where it touches the tube from outside: `reach` between the two, and the tube `major`
/// from the centre.
fn beside([major, reach]: [f64; 2], [out, up]: [Vector3; 2]) -> Option<Vector3> {
    let far = out.magnitude();
    if far <= major {
        return None;
    }
    let way = out * ((far - major) / far) + up;
    let long = way.magnitude();
    ((long - reach).abs() <= touch()).then(|| way * (1.0 / long))
}

/// Where the line along `way` whose nearest point is `foot` from `centre` meets the circle.
fn line_and_circle(centre: Point3, radius: f64, foot: Vector3, way: Vector3) -> Vec<Point3> {
    let off = foot.magnitude();
    if off > radius + touch() {
        return Vec::new();
    }
    if off >= radius - touch() {
        return vec![centre + foot];
    }
    let half = ((radius - off) * (radius + off)).sqrt();
    vec![centre + foot + way * half, centre + foot - way * half]
}

/// Where two circles of one plane meet, their centres `apart`; `None` for two about one
/// centre.
fn circles(
    centre: Point3,
    [one, other]: [f64; 2],
    apart: Vector3,
    frame: &Frame,
) -> Option<Vec<Point3>> {
    let d = apart.magnitude();
    if d <= touch() {
        return None;
    }
    let e = apart * (1.0 / d);
    let (outer, inner) = (one + other - d, d - (one - other).abs());
    if outer < -touch() || inner < -touch() {
        return Some(Vec::new());
    }
    if outer <= touch() || (inner <= touch() && one >= other) {
        return Some(vec![centre + e * one]);
    }
    if inner <= touch() {
        return Some(vec![centre - e * one]);
    }
    let x = (one * one - other * other + d * d) / (2.0 * d);
    let h = ((one - x) * (one + x)).max(0.0).sqrt();
    let f = frame.z.cross(&e);
    Some(vec![centre + e * x + f * h, centre + e * x - f * h])
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn at(x: f64, y: f64, z: f64) -> Point3 {
        Point3::new(x, y, z)
    }

    fn ring(centre: Point3, major: f64, minor: f64) -> AnalyticSurface {
        AnalyticSurface::Torus {
            frame: Frame::new(centre, Vector3::Z, Vector3::X).unwrap(),
            major,
            minor,
        }
    }

    fn rod(through: Point3, radius: f64) -> AnalyticSurface {
        AnalyticSurface::Cylinder {
            frame: Frame::new(through, Vector3::X, Vector3::Y).unwrap(),
            radius,
        }
    }

    fn touched(a: &AnalyticSurface, b: &AnalyticSurface) -> Option<Vec<Point3>> {
        let Ssi::Curves(c) = intersect(a, b)? else {
            panic!("two surfaces, not one")
        };
        assert!(c.curves.is_empty() && c.nodes.is_empty());
        for p in &c.touching {
            assert!(a.distance(*p) < 1e-12 && b.distance(*p) < 1e-12, "{p:?}");
        }
        Some(c.touching)
    }

    #[test]
    fn a_rod_that_rests_on_a_rings_top() {
        let ring = ring(at(10.8, 1.2, -0.8), 2.0, 0.8);
        // Along the tangent of its top, across it, and past it.
        for (y, points) in [(-0.8, 1), (0.2, 2), (-1.0, 0)] {
            let found = touched(&ring, &rod(at(1.2, y, 0.4), 0.4)).unwrap();
            assert_eq!(found.len(), points, "{y}");
        }
        let below = touched(&ring, &rod(at(1.2, -0.8, -2.0), 0.4)).unwrap();
        assert!(below[0].distance(&at(10.8, -0.8, -1.6)) < 1e-12);
        // A hair into it, or off it, is another case.
        for z in [0.4 - 1e-6, 0.4 + 1e-6] {
            assert!(touched(&ring, &rod(at(1.2, -0.8, z), 0.4)).is_none());
        }
    }

    #[test]
    fn a_rod_beside_a_ring_touches_it_once() {
        let ring = ring(at(1.0, 1.0, 0.5), 1.5, 0.5);
        let reach = 0.5 + 0.7;
        for turn in [0.0_f64, 0.2, 1.2, -1.4] {
            let (sin, cos) = turn.sin_cos();
            // On either side of the ring, and whichever way along the rod it is told by.
            for side in [1.0, -1.0] {
                let far = 1.5 + reach * cos;
                let through = |more: f64| at(7.0, 1.0 + side * (far + more), 0.5 + reach * sin);
                let found = touched(&ring, &rod(through(0.0), 0.7)).unwrap();
                let there = at(1.0, 1.0 + side * (1.5 + 0.5 * cos), 0.5 + 0.5 * sin);
                assert!(
                    found.len() == 1 && found[0].distance(&there) < 1e-12,
                    "{found:?}"
                );
                for more in [1e-5, -1e-5] {
                    assert!(touched(&ring, &rod(through(more), 0.7)).is_none());
                }
            }
        }
        // Inside the ring it goes through it.
        assert!(touched(&ring, &rod(at(7.0, 1.0 + 1.5 - reach, 0.5), 0.7)).is_none());
    }

    #[test]
    fn a_ring_that_stands_on_another() {
        let low = ring(at(0.0, 0.0, -0.8), 2.0, 0.8);
        for (x, wide, points) in [
            (3.0, 1.0, 1),
            (1.0, 1.0, 1),
            (1.0, 3.0, 1),
            (2.5, 1.0, 2),
            (4.0, 1.0, 0),
            (0.5, 1.0, 0),
        ] {
            let high = ring(at(x, 0.0, 0.4), wide, 0.4);
            assert_eq!(touched(&low, &high).unwrap().len(), points, "{x} {wide}");
        }
    }
}

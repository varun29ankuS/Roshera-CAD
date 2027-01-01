//! The section that leaves each face bending as the face does.
//!
//! Between flat faces it is E. Hartmann's curve of the second order, as
//! [`crate::operations::section_round`] makes it: each point of it is a mean of one on the
//! first leg and one on the second, by a share that starts and stops with no slope and no
//! bend. Between faces that bend, a leg here is the cubic that leaves the ball's contact
//! along the face, with the face's own bend there, and comes to the rim: the mean of two
//! such bends against each face as its leg does. On flat faces the legs are straight, and
//! the two curves are one.

use super::path::{missing, wrong, Path, Support};
use crate::math::{Point3, Vector3};
use crate::operations::section_round::{product, weight_where};
use crate::operations::OperationResult;
use crate::primitives::fillet_surfaces::BallSection;
use crate::primitives::surface::SurfacePoint;

/// How many control points it has across.
pub(super) const ACROSS: usize = 10;
/// Its degree across.
pub(super) const DEGREE_ACROSS: usize = ACROSS - 1;

/// The section as a rational curve from the first contact to the second.
#[derive(Clone, Copy)]
pub(super) struct Smooth {
    pub poles: [Point3; ACROSS],
    pub weights: [f64; ACROSS],
}

impl Smooth {
    pub(super) fn at(&self, t: f64) -> Point3 {
        let mut poles = [(Vector3::ZERO, 0.0); ACROSS];
        for (made, (p, w)) in poles.iter_mut().zip(self.poles.iter().zip(self.weights)) {
            *made = (*p * w, w);
        }
        for left in (1..ACROSS).rev() {
            for i in 0..left {
                let ((p, a), (q, b)) = (poles[i], poles[i + 1]);
                poles[i] = (p * (1.0 - t) + q * t, a * (1.0 - t) + b * t);
            }
        }
        let (p, w) = poles[0];
        p * (1.0 / w)
    }
}

/// The legs it is made between: from each contact to the rim.
struct Legs([[Point3; 4]; 2]);

impl Legs {
    /// With the way along each face square to the rim, either way along, and the bend of
    /// the face there.
    fn new(feet: [Point3; 2], rim: Point3, ways: [Vector3; 2], bends: [Vector3; 2]) -> Self {
        Legs([0, 1].map(|k| {
            let step = ways[k] * ((rim - feet[k]).dot(&ways[k]) / 3.0);
            // A cubic bends at its start by two thirds of how far its third pole is off
            // the line of the first two, over the square of how far those are apart.
            let off = bends[k] * (1.5 * step.dot(&step));
            [feet[k], feet[k] + step, feet[k] + step * 2.0 + off, rim]
        }))
    }

    /// The place `u` along leg `k`, from nothing at the rim to one at the contact.
    fn on(&self, k: usize, u: f64) -> Point3 {
        let v = 1.0 - u;
        let shares = [u * u * u, 3.0 * u * u * v, 3.0 * u * v * v];
        let rim = self.0[k][3];
        let parts = self.0[k].iter().zip(shares);
        parts.fold(rim, |p, (q, share)| p + (*q - rim) * share)
    }

    /// The point `t` of the way across, by how `sharp` it is: the thumbweight's
    /// complement, which goes to nothing as the section goes into the rim.
    fn at(&self, sharp: f64, t: f64) -> Point3 {
        let s = 1.0 - t;
        let (first, second) = (s * s * s, t * t * t);
        let share = first / (first + second);
        let one = self.on(0, sharp * s / (sharp * s + t));
        let other = self.on(1, sharp * t / (s + sharp * t));
        one * share + other * (1.0 - share)
    }

    /// The radius it bends with at its middle.
    fn middle_radius(&self, sharp: f64) -> f64 {
        const STEP: f64 = 1e-3;
        let [a, b, c] = [-STEP, 0.0, STEP].map(|by| self.at(sharp, 0.5 + by));
        let (rate, bend) = (
            (c - a) * (0.5 / STEP),
            ((c - b) - (b - a)) * (1.0 / (STEP * STEP)),
        );
        rate.magnitude().powi(3) / rate.cross(&bend).magnitude()
    }

    /// Twice the area between it and the line between the contacts, seen along `square`.
    fn area(&self, sharp: f64, square: Vector3) -> f64 {
        const PANELS: usize = 64;
        const STEP: f64 = 1e-5;
        let from = self.0[0][0];
        let part = |i: usize| {
            let t = i as f64 / PANELS as f64;
            let [a, b] = [(t - STEP).max(0.0), (t + STEP).min(1.0)];
            let rate = (self.at(sharp, b) - self.at(sharp, a)) * (1.0 / (b - a));
            let share = if i == 0 || i == PANELS {
                1.0
            } else if i % 2 == 1 {
                4.0
            } else {
                2.0
            };
            (self.at(sharp, t) - from).cross(&rate).dot(&square) * share
        };
        (0..=PANELS).map(part).sum::<f64>() / (3 * PANELS) as f64
    }

    /// It as a rational curve: with `D = sharp s + t` and `E = s + sharp t` below the legs'
    /// own places, it is `s^3 (D^3 A) E^3 + t^3 D^3 (E^3 B)` over `(s^3 + t^3) D^3 E^3`.
    fn rational(&self, sharp: f64) -> Smooth {
        const FIRST: [f64; 4] = [1.0, 0.0, 0.0, 0.0];
        const SECOND: [f64; 4] = [0.0, 0.0, 0.0, 1.0];
        let d = [sharp.powi(3), sharp * sharp, sharp, 1.0];
        let e = [1.0, sharp, sharp * sharp, sharp.powi(3)];
        // What each of a leg's poles counts for, in the first leg's order and the other's.
        let share = |k: usize, i: usize| -> Vec<f64> {
            let mut own = [0.0; 4];
            if k == 0 {
                own[i] = d[i];
                product(&product(&FIRST, &own), &e)
            } else {
                own[3 - i] = e[3 - i];
                product(&product(&SECOND, &d), &own)
            }
        };
        let mut poles = [Vector3::ZERO; ACROSS];
        let mut weights = [0.0; ACROSS];
        // Such that both ends weigh one.
        let by = 1.0 / sharp.powi(3);
        for (k, leg) in self.0.iter().enumerate() {
            for (i, pole) in leg.iter().enumerate() {
                for (j, w) in share(k, i).into_iter().enumerate() {
                    poles[j] = poles[j] + *pole * (w * by);
                    weights[j] += w * by;
                }
            }
        }
        for (pole, w) in poles.iter_mut().zip(weights) {
            *pole = *pole * (1.0 / w);
        }
        Smooth { poles, weights }
    }
}

/// How the surface at `on` bends in the plane square to `square`, going `way` along it.
fn bend(on: &SurfacePoint, way: Vector3, square: Vector3) -> Option<Vector3> {
    let (e, f, g) = (on.du.dot(&on.du), on.du.dot(&on.dv), on.dv.dot(&on.dv));
    let det = e * g - f * f;
    if det <= 0.0 {
        return None;
    }
    let (p, q) = (way.dot(&on.du), way.dot(&on.dv));
    let (a, b) = ((p * g - q * f) / det, (q * e - p * f) / det);
    let second = on.duu * (a * a) + on.duv * (2.0 * a * b) + on.dvv * (b * b);
    // All the bend a curve on it has that way out of it, and the plane says which way else.
    let aside = way.cross(&square);
    Some(aside * (on.normal.dot(&second) / aside.dot(&on.normal)))
}

impl Path<'_> {
    /// The section with the contacts of `ball`, which rests on `on`, that bends with the
    /// radius `middle` at its middle, or without one takes off as much as the ball does.
    pub(super) fn smooth(
        &self,
        ball: &BallSection,
        on: [Support; 2],
        middle: Option<f64>,
    ) -> OperationResult<Smooth> {
        let rim = self.at(ball.at)?.0;
        let feet = ball.feet;
        let thin = || wrong("its section has no plane somewhere");
        let square = (feet[1] - rim).cross(&(feet[0] - rim));
        let square = square.normalize().map_err(|_| thin())?;
        let mut ways = [Vector3::ZERO; 2];
        let mut bends = [Vector3::ZERO; 2];
        for k in [0, 1] {
            let Support::Face(face) = on[k] else {
                return Err(wrong(
                    "a section that bends as its faces do cannot lie on an edge",
                ));
            };
            let face = self
                .model
                .faces
                .get(face)
                .ok_or_else(|| missing("a face"))?;
            let surface = self.model.surfaces.get(face.surface_id);
            let surface = surface.ok_or_else(|| missing("a surface"))?;
            let (u, v) = surface.exact_uv(&feet[k])?;
            let there = surface.evaluate_full(u, v)?;
            let way = square.cross(&there.normal).normalize();
            ways[k] = way.map_err(|_| thin())?;
            bends[k] = bend(&there, ways[k], square).ok_or_else(thin)?;
        }
        let legs = Legs::new(feet, rim, ways, bends);
        // `weight_where` looks for a value that falls as the thumbweight goes up to one.
        let (value, wanted): (Box<dyn Fn(f64) -> f64 + '_>, f64) = match middle {
            Some(radius) => (Box::new(|w| legs.middle_radius(1.0 - w)), radius),
            None => {
                let [a, b] = feet.map(|p| p - ball.centre);
                let turn = a.cross(&b).magnitude().atan2(a.dot(&b));
                let r = a.magnitude();
                // Seen from the side its area is more than nothing.
                let side = legs.area(0.5, square).signum();
                (
                    Box::new(move |w| -side * legs.area(1.0 - w, square)),
                    -r * r * (turn - turn.sin()),
                )
            }
        };
        let w = weight_where(&value, wanted);
        let made = value(w);
        if !((made - wanted).abs() <= 1e-6 * wanted.abs()) {
            return Err(wrong(match middle {
                Some(radius) => format!(
                    "no section between its contacts bends with a radius of {radius} at its \
                     middle: the nearest is {made:.4}"
                ),
                None => "no section takes off as much as the ball does".to_string(),
            }));
        }
        drop(value);
        Ok(Legs::new(feet, rim, ways, bends).rational(1.0 - w))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)] // Reason: test assertions
mod tests {
    use super::*;
    use crate::operations::section_round::Section;
    use crate::primitives::curve::Curve;

    const FEET: [Point3; 2] = [
        Point3 {
            x: 2.0,
            y: 0.0,
            z: 0.0,
        },
        Point3 {
            x: 0.5,
            y: 1.9,
            z: 0.0,
        },
    ];

    fn ways() -> [Vector3; 2] {
        FEET.map(|p| (-p).normalize().unwrap())
    }

    /// Between flat faces it is the section straight edges have.
    #[test]
    fn on_flat_faces_it_is_the_section_of_a_straight_edge() {
        let rim = Point3::ORIGIN;
        // Legs of one length, as a ball's are there.
        let [a, b] = FEET.map(|p| p.normalize().unwrap() * 1.5);
        let legs = Legs::new([a, b], rim, ways(), [Vector3::ZERO; 2]);
        for radius in [0.4, 1.1] {
            let w = weight_where(|w| legs.middle_radius(1.0 - w), radius);
            let made = legs.rational(1.0 - w);
            let section = Section::CurvatureContinuous {
                center_radius: Some(radius),
            };
            let flat = section.curve(rim, [a, b]).unwrap();
            for i in 0..=20 {
                let t = f64::from(i) / 20.0;
                let (p, q) = (made.at(t), flat.point_at(t).unwrap());
                assert!(p.distance(&q) < 1e-5, "{radius} {t}: {p:?} {q:?}");
                let q = legs.at(1.0 - w, t);
                assert!(p.distance(&q) < 1e-12, "{radius} {t}: {p:?} {q:?}");
            }
        }
    }

    /// It leaves a leg that bends with that bend, and one that does not straight.
    #[test]
    fn it_bends_at_its_ends_as_its_legs_do() {
        let aside = Vector3::Z.cross(&ways()[0]);
        let bends = [aside * 0.3, Vector3::ZERO];
        let legs = Legs::new(FEET, Point3::ORIGIN, ways(), bends);
        let made = legs.rational(0.6);
        assert!(made.at(0.0).distance(&FEET[0]) < 1e-12);
        assert!(made.at(1.0).distance(&FEET[1]) < 1e-12);
        const STEP: f64 = 1e-4;
        for (from, by, want) in [(0.0, STEP, 0.3), (1.0, -STEP, 0.0)] {
            let [a, b, c, d] = [0.0, 1.0, 2.0, 3.0].map(|i| made.at(from + i * by));
            let rate = (b * 4.0 - a * 3.0 - c) * (0.5 / STEP);
            let bend = (a * 2.0 - b * 5.0 + c * 4.0 - d) * (1.0 / (STEP * STEP));
            let got = rate.cross(&bend).magnitude() / rate.magnitude().powi(3);
            assert!((got - want).abs() < 1e-3, "{got} for {want}");
        }
    }
}

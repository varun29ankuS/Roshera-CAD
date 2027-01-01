//! A ball nearly as large as its walls are round. Down the crease of two earlier rounds its
//! centre hardly moves while its feet go all the way, and most planes square to the rim do
//! not come to where it goes at all.
//!
//! The planes that touch its walls at its feet do go along with it: with flat walls they are
//! the walls and cross at the rim itself. The ball at a place is then the one for which they
//! cross, in the plane of its section, straight across from there.

use super::path::{solved, Path, Size};
use super::wall::Off;
use crate::math::{Point3, Vector3};

impl Path<'_> {
    /// Whether at some place of the rim a ball rests nowhere straight across from it, and
    /// everywhere there by where its walls' tangents cross.
    pub(super) fn misses_the_ball(&self) -> bool {
        const LOOKS: usize = 16;
        if !matches!(self.size, Size::Ball(_)) {
            return false;
        }
        let mut missed = false;
        for (i, link) in self.links.iter().enumerate() {
            for j in 0..LOOKS {
                let place = i as f64 + (j as f64 + 0.5) / LOOKS as f64;
                if self.section(link.sides, place).is_ok() {
                    continue;
                }
                let (Ok(r), Ok(across)) = (self.radius(place), self.at(place)) else {
                    return false;
                };
                let Ok([mut one, mut other]) = self.walls(link.sides) else {
                    return false;
                };
                if self
                    .ball_by_apex([&mut one, &mut other], across, r)
                    .is_none()
                {
                    return false;
                }
                missed = true;
            }
        }
        missed
    }

    /// The ball of `r` on both `walls` whose tangents there cross straight across from the
    /// place `p` of the rim, which goes the way `way`: found from a small ball by the rim,
    /// where that is no question, by balls that come to it by half of what is left each time.
    pub(super) fn ball_by_apex(
        &self,
        walls: [&mut dyn Off; 2],
        (p, way): (Point3, Vector3),
        r: f64,
    ) -> Option<(Point3, [Point3; 2])> {
        const HALVINGS: i32 = 40;
        let [one, other] = walls;
        let side = if self.raised { -1.0 } else { 1.0 };
        let ((_, a, _), (_, b, _)) = (one.off(p)?, other.off(p)?);
        let first = 0.5 * r;
        let mut last = (0.0, p);
        let mut now = (first, p + (a + b) * (side * first / (1.0 + a.dot(&b))));
        for k in 1..=HALVINGS {
            let found = self.at_apex([&mut *one, &mut *other], now.1, (p, way), now.0)?;
            if now.0 >= r {
                return Some(found);
            }
            let here = (now.0, found.0);
            let left = r * 0.5_f64.powi(k + 1);
            let next = if left <= 1e-3 * self.tol.distance() {
                r
            } else {
                r - left
            };
            // On the way it went from the ball before to this one.
            let on = (next - here.0) / (here.0 - last.0);
            now = (next, here.1 + (here.1 - last.1) * on);
            last = here;
        }
        None
    }

    /// That ball, by Newton's method from `centre`, near where it is.
    fn at_apex(
        &self,
        walls: [&mut dyn Off; 2],
        mut centre: Point3,
        (p, way): (Point3, Vector3),
        r: f64,
    ) -> Option<(Point3, [Point3; 2])> {
        const STEPS: usize = 64;
        const APART: f64 = 1e-3;
        const ACROSS: f64 = 1e-3;
        let [one, other] = walls;
        let side = if self.raised { -1.0 } else { 1.0 };
        let mut last = f64::INFINITY;
        let mut best = None;
        for _ in 0..STEPS {
            let (da, na, fa) = one.off(centre)?;
            let (db, nb, fb) = other.off(centre)?;
            // Of where the tangents cross, from the centre as it is.
            let apex = |na: Vector3, nb: Vector3| (na + nb) * (-side * r / (1.0 + na.dot(&nb)));
            let ahead = (centre + apex(na, nb) - p).dot(&way);
            let short = [side * r - da, side * r - db, -ahead];
            // It rests on the walls to rounding. Which place it is straight across from is
            // told by its feet, which turn by far more than the centre's own rounding.
            let gap = short[0].abs().max(short[1].abs());
            let gap = gap.max(ACROSS * ahead.abs());
            if gap < last {
                best = Some((gap, centre, [fa, fb]));
            } else if gap <= 1e-3 * self.tol.distance() {
                break;
            }
            last = last.min(gap);
            // It goes along where both walls stay as far off: how fast the crossing goes
            // with it, told by a step small beside how round the ball's way is.
            let along = na.cross(&nb).normalize().ok()?;
            let on_both = solved([na, nb, along], [short[0], short[1], 0.0])?;
            let there = centre + on_both;
            let mut ahead_at = |c: Point3| -> Option<f64> {
                let ((_, na, _), (_, nb, _)) = (one.off(c)?, other.off(c)?);
                Some((c + apex(na, nb) - p).dot(&way))
            };
            let from = ahead_at(there)?;
            let mut step = APART * self.tol.distance().max(short[0].abs().max(short[1].abs()));
            step = step.min(1e-3 * r);
            let rate =
                (ahead_at(there + along * step)? - ahead_at(there - along * step)?) / (2.0 * step);
            if rate == 0.0 || !rate.is_finite() {
                return None;
            }
            let go = (-from / rate).clamp(-0.25 * r, 0.25 * r);
            centre = there + along * go;
        }
        let (gap, centre, feet) = best?;
        (gap <= 1e-3 * self.tol.distance()).then_some((centre, feet))
    }
}

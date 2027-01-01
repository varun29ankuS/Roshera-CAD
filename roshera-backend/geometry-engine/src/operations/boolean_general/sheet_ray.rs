//! Where a line meets a freeform patch: every crossing, proved, or none told.
//!
//! With `e1`, `e2` square to the line, the line meets the patch where
//! `F(u, v) = (e1·(S − p), e2·(S − p))` is nothing. A cell whose control
//! points all lie to one side of a plane through the line holds no crossing.
//! In any other the Newton map `N(x) = x − F'(m)⁻¹ F(x)`, `m` the cell's
//! middle, is compared with its value at `m`: how far it strays over the cell
//! is bounded by the patch's second derivatives there ([`Piece::reach`]). A
//! crossing is a fixed point of `N`, so a cell that `N(m)` lies further from
//! than `N` strays has none, and one twice as large that `N` maps into itself,
//! drawing points together, has exactly one (Krawczyk 1969; Neumaier 1990,
//! §5.1). What is neither is split. A line that touches the patch never comes
//! to an end that way, and is not told.

use super::{Cell, Net, Patch, Sheet, PAST};
use crate::math::{Point3, Vector2, Vector3};

/// How many cells made by splitting a line is followed through before it is
/// given up.
const CELLS: usize = 4096;
/// How often what a patch is carried on by is halved where its weights fail
/// it, before it is not carried on at all.
const SHORTER: usize = 3;
/// The least sine between a straight edge and the patch it passes through.
const SLANT: f64 = 0.1;
/// Newton steps to a crossing in a cell known to hold one.
const STEPS: usize = 60;

/// A crossing: how far along the line, and the patch's parameters.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Met {
    pub t: f64,
    pub uv: Vector2,
}

/// The line through `p` along the unit `d`, and two directions square to it.
struct Line {
    p: Point3,
    d: Vector3,
    across: [Vector3; 2],
    /// What rounding may put a control point off by.
    least: f64,
}

/// What a cell holds.
enum Holds {
    Nothing,
    One(Vector2),
    Unknown,
}

/// A unit direction square to the unit `d`.
fn square_to(d: Vector3) -> Option<Vector3> {
    let least = d.x.abs().min(d.y.abs()).min(d.z.abs());
    let axis = if d.x.abs() == least {
        Vector3::new(1.0, 0.0, 0.0)
    } else if d.y.abs() == least {
        Vector3::new(0.0, 1.0, 0.0)
    } else {
        Vector3::new(0.0, 0.0, 1.0)
    };
    d.cross(&axis).normalize().ok()
}

impl Line {
    /// Whether no part of the net's surface can be on the line ahead of `p`;
    /// `None` where a weight is not positive.
    fn misses(&self, net: &Net) -> Option<bool> {
        if net.at.iter().any(|h| !(h[3] > 0.0)) {
            return None;
        }
        let all = |d: Vector3, side: f64| {
            net.at.iter().all(|h| {
                let w = h[3];
                let off = Vector3::new(
                    h[0] - self.p.x * w,
                    h[1] - self.p.y * w,
                    h[2] - self.p.z * w,
                );
                side * d.dot(&off) > self.least * w
            })
        };
        let [a, b] = self.across;
        Some(
            [a, b, a + b, a - b]
                .into_iter()
                .any(|d| all(d, 1.0) || all(d, -1.0))
                || all(self.d, -1.0),
        )
    }
}

impl Sheet {
    /// Every place the ray from `p` along the unit `d` meets the patch,
    /// carried on a little past its ends; `None` where that is not certain, or
    /// it cannot be carried on for a length of `past`.
    pub(crate) fn met_by(&self, p: Point3, d: Vector3, past: f64) -> Option<Vec<Met>> {
        let square = square_to(d)?;
        let line = Line {
            p,
            d,
            across: [square, d.cross(&square)],
            least: 1e-13 * (1.0 + p.magnitude() + self.size),
        };
        let whole = self.domain();
        let long = (whole.u.1 - whole.u.0, whole.v.1 - whole.v.0);
        let mut found: Vec<Met> = Vec::new();
        let mut seen = 0;
        for piece in &self.pieces {
            // Most pieces of a large patch are nowhere near the line.
            let mut first = true;
            let mut left = vec![piece.carried_on(&whole, past, self.round)?];
            while let Some(cell) = left.pop() {
                seen += usize::from(!std::mem::take(&mut first));
                if seen > CELLS {
                    return None;
                }
                let a = piece.local(Vector2::new(cell.u.0, cell.v.0));
                let b = piece.local(Vector2::new(cell.u.1, cell.v.1));
                if line.misses(&piece.net.part((a.0, b.0), (a.1, b.1)))? {
                    continue;
                }
                match piece.crossed(&cell, &line) {
                    Holds::Nothing => {}
                    Holds::One(mut uv) => {
                        // Where it closes, its two ends are one place.
                        if self.round {
                            uv.y = whole.v.0 + (uv.y - whole.v.0).rem_euclid(long.1);
                        }
                        let same = |m: &Met| {
                            (m.uv.x - uv.x).abs() <= 1e-9 * long.0 && {
                                let off = (m.uv.y - uv.y).abs() / long.1;
                                off <= 1e-9 || self.round && off >= 1.0 - 1e-9
                            }
                        };
                        if !found.iter().any(same) {
                            let t = (self.at(uv).at - p).dot(&d);
                            found.push(Met { t, uv });
                        }
                    }
                    Holds::Unknown => {
                        let m = cell.mid();
                        for u in [(cell.u.0, m.x), (m.x, cell.u.1)] {
                            for v in [(cell.v.0, m.y), (m.y, cell.v.1)] {
                                left.push(Cell { u, v });
                            }
                        }
                    }
                }
            }
        }
        Some(found)
    }
}

impl Sheet {
    /// Where the straight way from `a` to `b` passes through the patch, which
    /// is carried on a little past its ends; `None` where that is not certain,
    /// where it passes at a slant, or where the patch comes within `room` of
    /// either end.
    pub(crate) fn passed(&self, a: Point3, b: Point3, room: f64) -> Option<Vec<Point3>> {
        let d = (b - a).normalize().ok()?;
        // Told from a little before the way starts, as the ray is told only
        // ahead.
        let (before, long) = (2.0 * room / SLANT, a.distance(&b));
        let mut out = Vec::new();
        for met in self.met_by(a - d * before, d, 2.0 * room)? {
            let t = met.t - before;
            let (_, du, dv) = self.jet(met.uv);
            let across = du.cross(&dv).normalize().ok()?.dot(&d).abs();
            let near = room / across.max(SLANT);
            if t < -near || t > long + near {
                continue;
            }
            if across < SLANT || t < near || t > long - near {
                return None;
            }
            out.push(a + d * t);
        }
        Some(out)
    }
}

impl super::Piece {
    /// Its cell, longer where it is at an end of the patch, `whole`: as far as
    /// [`PAST`], or less where its weights would not stay positive. `None`
    /// where that is less than `past` long. A patch that goes `round` goes on in
    /// its other end there, not in this piece's own polynomials.
    fn carried_on(&self, whole: &Cell, past: f64, round: bool) -> Option<Cell> {
        let own = self.cell;
        let by = (
            PAST * (whole.u.1 - whole.u.0),
            if round {
                0.0
            } else {
                PAST * (whole.v.1 - whole.v.0)
            },
        );
        let widen = |r: (f64, f64), all: (f64, f64), by: f64| {
            (
                if r.0 == all.0 { r.0 - by } else { r.0 },
                if r.1 == all.1 { r.1 + by } else { r.1 },
            )
        };
        let cell = (0..=SHORTER).find_map(|k| {
            let less = 0.5_f64.powi(k as i32);
            let cell = Cell {
                u: widen(own.u, whole.u, by.0 * less),
                v: widen(own.v, whole.v, by.1 * less),
            };
            let a = self.local(Vector2::new(cell.u.0, cell.v.0));
            let b = self.local(Vector2::new(cell.u.1, cell.v.1));
            let net = self.net.part((a.0, b.0), (a.1, b.1));
            net.at.iter().all(|h| h[3] > 0.0).then_some(cell)
        })?;
        let mid = own.mid();
        let far = |more: f64, at: Vector2, along: bool| {
            let j = self.jet(at);
            let d = if along { j.du } else { j.dv };
            more == 0.0 || more * d.magnitude() >= past
        };
        (far(own.u.0 - cell.u.0, Vector2::new(own.u.0, mid.y), true)
            && far(cell.u.1 - own.u.1, Vector2::new(own.u.1, mid.y), true)
            && far(own.v.0 - cell.v.0, Vector2::new(mid.x, own.v.0), false)
            && far(cell.v.1 - own.v.1, Vector2::new(mid.x, own.v.1), false))
        .then_some(cell)
    }

    /// What `cell` holds of the line, its edges taken with it.
    fn crossed(&self, cell: &Cell, line: &Line) -> Holds {
        let (m, h) = (cell.mid(), cell.half());
        let twice = Cell {
            u: (m.x - 2.0 * h.0, m.x + 2.0 * h.0),
            v: (m.y - 2.0 * h.1, m.y + 2.0 * h.1),
        };
        let Some((r, _)) = self.reach(&twice) else {
            return Holds::Unknown;
        };
        let flat = |x: Vector3| (line.across[0].dot(&x), line.across[1].dot(&x));
        let mid = self.jet(m);
        let (a, b) = (flat(mid.du), flat(mid.dv));
        let det = a.0 * b.1 - a.1 * b.0;
        // The rows of the inverse, a step being one half-side of the cell.
        let rows = [
            (b.1 / (det * h.0), -b.0 / (det * h.0)),
            (-a.1 / (det * h.1), a.0 / (det * h.1)),
        ];
        let newton = |at: Point3| {
            let f = flat(at - line.p);
            rows.map(|k| -(k.0 * f.0 + k.1 * f.1))
        };
        let first = newton(mid.at);
        // How far the derivatives may be off the middle's over `k` half-sides
        // each way, and what that moves the map by, with what rounding does.
        let strays = |k: f64| {
            let du = k * (r.suu * h.0 + r.suv * h.1);
            let dv = k * (r.suv * h.0 + r.svv * h.1);
            let most = (du * h.0 + dv * h.1) * k + line.least;
            rows.map(|row| row.0.hypot(row.1) * most * super::SAFE)
        };
        let (near, far) = (strays(1.0), strays(2.0));
        if !(first.iter().chain(&far)).all(|x| x.is_finite()) {
            return Holds::Unknown;
        }
        if (0..2).any(|i| first[i].abs() > (1.0 + near[i]) * super::SAFE) {
            return Holds::Nothing;
        }
        if (0..2).any(|i| far[i] > 0.5 || first[i].abs() + far[i] > 2.0) {
            return Holds::Unknown;
        }
        let mut x = [0.0_f64; 2];
        for _ in 0..STEPS {
            let step = newton(
                self.jet(Vector2::new(m.x + x[0] * h.0, m.y + x[1] * h.1))
                    .at,
            );
            x = [x[0] + step[0], x[1] + step[1]];
            if step.iter().all(|s| s.abs() <= 1e-13) {
                break;
            }
        }
        // On an edge it is the next cell's as well, which finds the same.
        if x.iter().all(|x| x.abs() <= 1.0 + 1e-9) {
            Holds::One(Vector2::new(m.x + x[0] * h.0, m.y + x[1] * h.1))
        } else {
            Holds::Nothing
        }
    }
}

#[cfg(test)]
#[path = "sheet_ray_tests.rs"]
mod tests;

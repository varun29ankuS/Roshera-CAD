//! A freeform face as the splitter sees it: its edges and cuts drawn in the
//! patch's own parameters, with the face's material on the left of its loops.
//!
//! Every point drawn is the foot of a point of the piece, and is taken only
//! where the piece's own point stands within its declared tolerance of the
//! patch there: a foot that lands on another part of the patch is found out,
//! not followed. An imported edge may stand off its face, and past its end,
//! by what it declares.

use std::collections::HashMap;

use super::arrange::{direction_angle, Geometry, Half};
use super::carrier::{Carrier, Patch};
use super::piece::{PieceShape, SAMPLES};
use super::sheet::Sheet;
use super::tol;
use crate::math::{Point3, Vector2, Vector3};

/// Guesses along each side of the patch where its cells near a point give no
/// foot.
const GUESSES: usize = 8;

/// A piece in the patch's parameters, from its first vertex to its last.
struct Drawn {
    image: Vec<Vector2>,
    /// [`PieceShape::near`].
    near: [[Vector2; 2]; 2],
}

/// The pieces on a freeform face, drawn.
pub(crate) struct SheetGeo {
    pieces: HashMap<usize, Drawn>,
    /// Whether `u` is drawn backwards: the face looks against the patch's
    /// normal `S_u × S_v`.
    mirrored: bool,
}

/// A piece to draw: its index, its shape, and the points of its first and
/// last vertex.
pub(crate) type ToDraw<'a> = (usize, &'a PieceShape, [Point3; 2]);

/// The nearest foot of `p` on `sheet` within `within` of it that is found,
/// looked for from `near` first. A narrow or folded patch has others. The
/// patch carried on past its ends may come by again: how near a foot is, is
/// read from the patch's own point there.
pub(crate) fn foot(
    sheet: &Sheet,
    p: Point3,
    near: Option<Vector2>,
    within: f64,
) -> Option<Vector2> {
    let d = sheet.domain();
    let on = |guess: Vector2| {
        let uv = sheet.image(p, guess)?;
        let own = Vector2::new(uv.x.clamp(d.u.0, d.u.1), uv.y.clamp(d.v.0, d.v.1));
        (sheet.point(uv).distance(&p) <= within).then(|| (uv, sheet.point(own).distance(&p)))
    };
    let first = near.and_then(on);
    if let Some((uv, _)) = first.filter(|(_, off)| *off <= 2.0 * tol::LINEAR) {
        return Some(uv);
    }
    let pad = Vector3::new(within, within, within);
    let cells = sheet.cells(p - pad, p + pad);
    let nearest = |a: (Vector2, f64), b: (Vector2, f64)| if b.1 < a.1 { b } else { a };
    let found = first
        .into_iter()
        .chain(cells.iter().filter_map(|c| on(c.mid())));
    if let Some((uv, _)) = found.reduce(nearest) {
        return Some(uv);
    }
    let at = |(lo, hi): (f64, f64), k: usize| lo + (hi - lo) * k as f64 / GUESSES as f64;
    (0..=GUESSES)
        .flat_map(|i| (0..=GUESSES).map(move |j| (i, j)))
        .filter_map(|(i, j)| on(Vector2::new(at(d.u, i), at(d.v, j))))
        .reduce(nearest)
        .map(|(uv, _)| uv)
}

fn drawn(sheet: &Sheet, shape: &PieceShape, ends: [Point3; 2]) -> Option<Drawn> {
    let within = 2.0 * tol::LINEAR + shape.tol;
    let mut last = None;
    let mut step = |p: Point3| {
        last = Some(foot(sheet, p, last, within)?);
        last
    };
    let n = shape.samples.len();
    // A straight piece is seldom straight in the parameters.
    let inner: Vec<Point3> = if shape.straight {
        (1..SAMPLES)
            .map(|k| ends[0] + (ends[1] - ends[0]) * (k as f64 / SAMPLES as f64))
            .collect()
    } else {
        shape.samples.get(1..n.checked_sub(1)?)?.to_vec()
    };
    let mut image = vec![step(ends[0])?];
    for p in inner {
        image.push(step(p)?);
    }
    image.push(step(ends[1])?);
    let (first, end) = (*image.first()?, *image.last()?);
    let near = |k: usize, from: Vector2| -> Option<[Vector2; 2]> {
        let a = foot(sheet, shape.near[k][0], Some(from), within)?;
        Some([a, foot(sheet, shape.near[k][1], Some(a), within)?])
    };
    Some(Drawn {
        near: [near(0, first)?, near(1, end)?],
        image,
    })
}

/// How far a piece may stand off its chords at their joint `k`: several times
/// what a curve that bends there as its drawn points do stands off the longer
/// of the two. Points unevenly along a straight stretch say nothing of it.
fn bow(image: &[Vector2], k: usize) -> f64 {
    let beside = (
        k.checked_sub(1).and_then(|i| image.get(i)),
        image.get(k),
        image.get(k + 1),
    );
    let (Some(&a), Some(&b), Some(&c)) = beside else {
        return 0.0;
    };
    let (d, e, whole) = (b - a, c - b, c - a);
    let (short, long) = {
        let (d, e) = (d.magnitude(), e.magnitude());
        (d.min(e), d.max(e))
    };
    let across = (d.x * whole.y - d.y * whole.x).abs() / whole.magnitude();
    let off = across * long / short;
    if off.is_finite() {
        off
    } else {
        (b - (a + c) * 0.5).magnitude()
    }
}

impl SheetGeo {
    /// The pieces drawn on `sheet`, seen from the side its normal points to,
    /// or from the other where `mirrored`; the index of the first that cannot
    /// be.
    pub(crate) fn new<'a>(
        sheet: &Sheet,
        mirrored: bool,
        pieces: impl IntoIterator<Item = ToDraw<'a>>,
    ) -> Result<SheetGeo, usize> {
        let mut all = HashMap::new();
        for (id, shape, ends) in pieces {
            if let std::collections::hash_map::Entry::Vacant(slot) = all.entry(id) {
                slot.insert(drawn(sheet, shape, ends).ok_or(id)?);
            }
        }
        Ok(SheetGeo {
            pieces: all,
            mirrored,
        })
    }

    /// Whether the drawn point `q` is inside `loops`, a step in each parameter
    /// being `size` long there; `None` where the chords do not tell.
    pub(crate) fn holds(&self, loops: &[Vec<Half>], q: Vector2, size: (f64, f64)) -> Option<bool> {
        if !(size.0 > 0.0 && size.1 > 0.0) {
            return None;
        }
        // Drawn as long as they are here, the parameters tell a distance.
        let long = |p: Vector2| Vector2::new(p.x * size.0, p.y * size.1);
        let (floor, q) = (4.0 * tol::LINEAR, long(q));
        let mut turns = 0.0;
        for h in loops.iter().flatten() {
            let image: Vec<Vector2> = self.image(h).into_iter().map(long).collect();
            for (k, w) in image.windows(2).enumerate() {
                let (d, e) = (w[1] - w[0], q - w[0]);
                let len = d.dot(&d);
                let s = if len > 0.0 {
                    (e.dot(&d) / len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if (e - d * s).magnitude() <= floor + bow(&image, k).max(bow(&image, k + 1)) {
                    return None;
                }
                let f = q - w[1];
                // The turn from one end of the chord to the other about `q`.
                turns += (e.x * f.y - e.y * f.x).atan2(e.dot(&f));
            }
        }
        Some(turns.abs() > std::f64::consts::PI)
    }

    /// A drawn point's parameters, and back.
    pub(crate) fn turned(&self, q: Vector2) -> Vector2 {
        if self.mirrored {
            Vector2::new(-q.x, q.y)
        } else {
            q
        }
    }
}

impl Geometry for SheetGeo {
    fn image(&self, h: &Half) -> Vec<Vector2> {
        let Some(d) = self.pieces.get(&h.piece) else {
            return Vec::new();
        };
        let mut out: Vec<Vector2> = d.image.iter().map(|&q| self.turned(q)).collect();
        if !h.fwd {
            out.reverse();
        }
        out
    }

    fn leave(&self, h: &Half) -> (f64, f64) {
        let Some(d) = self.pieces.get(&h.piece) else {
            return (0.0, 0.0);
        };
        let (from, near) = if h.fwd {
            (d.image.first(), d.near[0])
        } else {
            (d.image.last(), d.near[1])
        };
        let Some(o) = from.map(|&q| self.turned(q)) else {
            return (0.0, 0.0);
        };
        let angle = |q: Vector2| {
            let q = self.turned(q);
            direction_angle(Vector2::new(q.x - o.x, q.y - o.y)).unwrap_or(0.0)
        };
        (angle(near[0]), angle(near[1]))
    }
}

#[cfg(test)]
#[path = "sheet_draw_tests.rs"]
pub(crate) mod tests;

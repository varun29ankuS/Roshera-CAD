//! A freeform face as the splitter sees it: its edges and cuts drawn in the
//! patch's own parameters, with the face's material on the left of its loops.
//!
//! Every point drawn is the foot of a point of the piece, and is taken only
//! where the piece's own point stands within its declared tolerance of the
//! patch there: a foot that lands on another part of the patch is found out,
//! not followed. An imported edge may stand off its face, and past its end,
//! by what it declares.

use std::collections::HashMap;
use std::f64::consts::TAU;
use std::sync::Arc;

use super::arrange::{direction_angle, Geometry, Half};
use super::carrier::{Carrier, Cell, Patch};
use super::piece::{PieceShape, SAMPLES};
use super::sheet::Sheet;
use super::surface::unit;
use super::tol;
use super::whole::GAP;
use crate::math::{Point3, Vector2, Vector3};

/// Guesses along each side of the patch where its cells near a point give no
/// foot.
const GUESSES: usize = 8;

/// A piece in the patch's parameters, from its first vertex to its last.
struct Drawn {
    image: Vec<Vector2>,
    /// Where its own ends are, which may stand off its vertices: the way it
    /// leaves is told from there, by points nearer than that.
    ends: [Vector2; 2],
    /// [`PieceShape::near`].
    near: [[Vector2; 2]; 2],
    /// Where it runs to a point the patch narrows to, along the side that is
    /// that point: the one place every such piece is drawn from there.
    tips: [Option<Vector2>; 2],
}

/// The most a way `long` on the surface measures where its steps in the two
/// parameters, of derivatives `du` and `dv`, are drawn square to each other;
/// `None` where these run along one another. With `c` the cosine between them
/// `|a·du + b·dv|² ≥ (1 − |c|)(a²|du|² + b²|dv|²)`.
pub(crate) fn drawn_length(long: f64, du: Vector3, dv: Vector3) -> Option<f64> {
    let lean = 1.0 - du.dot(&dv).abs() / (du.magnitude() * dv.magnitude());
    (lean > tol::TANGENT).then(|| long / lean.sqrt())
}

/// The pieces on a freeform face, drawn.
pub(crate) struct SheetGeo {
    pieces: HashMap<usize, Drawn>,
    /// Whether `u` is drawn backwards: the face looks against the patch's
    /// normal `S_u × S_v`.
    mirrored: bool,
    /// The patch's parameter ranges, where it closes on itself in `v`: it is
    /// then drawn as a ring, `v` the turn, and has no seam.
    ring: Option<Cell>,
}

/// The ring's inner radius; it is two wide.
const INNER: f64 = 1.0;
const WIDE: f64 = 2.0;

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
        let uv = sheet.home(sheet.image(p, guess)?);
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
    let n = shape.samples.len();
    // A straight piece is seldom straight in the parameters.
    let inner: Vec<Point3> = if shape.straight {
        (1..SAMPLES)
            .map(|k| ends[0] + (ends[1] - ends[0]) * (k as f64 / SAMPLES as f64))
            .collect()
    } else {
        shape.samples.get(1..n.checked_sub(1)?)?.to_vec()
    };
    let narrow = ends.map(|p| sheet.narrow(p, GAP));
    // Each looked for from the one before; a point the patch narrows to is
    // any place on a side, told by the way there.
    let mut last = None;
    let start = narrow[0].is_none().then_some(ends[0]);
    let mut image = (start.into_iter().chain(inner))
        .map(|p| {
            last = Some(foot(sheet, p, last, within)?);
            last
        })
        .collect::<Option<Vec<_>>>()?;
    if let Some(n) = &narrow[0] {
        image.insert(0, n.beside(*image.first()?));
    }
    let before = *image.last()?;
    let last = match &narrow[1] {
        Some(n) => n.beside(before),
        None => foot(sheet, ends[1], Some(before), within)?,
    };
    image.push(last);
    let first = *image.first()?;
    let own = |p: Option<&Point3>, near: Option<&Vector2>| foot(sheet, *p?, near.copied(), within);
    let drawn_ends = [first, last];
    let end = |k: usize, p: Option<&Point3>| match &narrow[k] {
        Some(n) => Some(n.tip),
        None => own(p, Some(&drawn_ends[k])),
    };
    let ends = [
        end(0, shape.samples.first())?,
        end(1, shape.samples.last())?,
    ];
    let near = |k: usize, from: Vector2| -> Option<[Vector2; 2]> {
        if let Some(n) = &narrow[k] {
            return Some([n.before(drawn_ends[k]); 2]);
        }
        // A straight piece leaves for its other end.
        let to = |p: Point3, from: Vector2| match sheet.narrow(p, GAP) {
            Some(n) => Some(n.beside(from)),
            None => foot(sheet, p, Some(from), within),
        };
        let a = to(shape.near[k][0], from)?;
        Some([a, to(shape.near[k][1], a)?])
    };
    let tip = |k: usize| {
        let tip = narrow[k].as_ref()?.tip;
        (tip != drawn_ends[k]).then_some(tip)
    };
    Some(Drawn {
        tips: [tip(0), tip(1)],
        near: [near(0, ends[0])?, near(1, ends[1])?],
        ends,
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
            ring: sheet.goes_round().then(|| sheet.domain()),
        })
    }

    /// How long a step along each axis of the drawing is on the surface at
    /// `uv`, where its derivatives are `du` and `dv`; of a ring, whose axes
    /// are neither parameter's, the least a step any way is.
    pub(crate) fn size(&self, uv: Vector2, du: Vector3, dv: Vector3) -> (f64, f64) {
        let Some(d) = &self.ring else {
            return (du.magnitude(), dv.magnitude());
        };
        let out = INNER + WIDE * (uv.x - d.u.0) / (d.u.1 - d.u.0);
        let across = du.magnitude() * (d.u.1 - d.u.0) / WIDE;
        let round = dv.magnitude() * (d.v.1 - d.v.0) / (TAU * out);
        let lean = 1.0 - du.dot(&dv).abs() / (du.magnitude() * dv.magnitude());
        let least = across.min(round) * lean.max(0.0).sqrt();
        (least, least)
    }

    /// Whether the drawn point `q` is inside `loops`, a step along each axis
    /// being `size` long there; `None` where the chords do not tell, or it is
    /// within `room` of them.
    pub(crate) fn holds(
        &self,
        loops: &[Vec<Half>],
        q: Vector2,
        size: (f64, f64),
        room: f64,
    ) -> Option<bool> {
        if !(size.0 > 0.0 && size.1 > 0.0) {
            return None;
        }
        // Drawn as long as they are here, the parameters tell a distance.
        let long = |p: Vector2| Vector2::new(p.x * size.0, p.y * size.1);
        let (floor, q) = (4.0 * tol::LINEAR + room, long(q));
        let mut turns = 0.0;
        for h in loops.iter().flatten() {
            let image: Vec<Vector2> = self.image(h).into_iter().map(long).collect();
            let tips = self.pieces.get(&h.piece).map_or([0, 0], |d| {
                let [a, b] = d.tips.map(|t| usize::from(t.is_some()));
                if h.fwd {
                    [a, b]
                } else {
                    [b, a]
                }
            });
            // A side that is one point is straight, and no part of the piece.
            let own = image.get(tips[0]..image.len() - tips[1]).unwrap_or(&[]);
            let bow = |k: usize| k.checked_sub(tips[0]).map_or(0.0, |k| bow(own, k));
            for (k, w) in image.windows(2).enumerate() {
                let (d, e) = (w[1] - w[0], q - w[0]);
                let len = d.dot(&d);
                let s = if len > 0.0 {
                    (e.dot(&d) / len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if (e - d * s).magnitude() <= floor + bow(k).max(bow(k + 1)) {
                    return None;
                }
                let f = q - w[1];
                // The turn from one end of the chord to the other about `q`.
                turns += (e.x * f.y - e.y * f.x).atan2(e.dot(&f));
            }
        }
        Some(turns.abs() > std::f64::consts::PI)
    }

    /// Where the parameters `uv` are drawn.
    pub(crate) fn place(&self, uv: Vector2) -> Vector2 {
        self.seen(match &self.ring {
            Some(d) => {
                let out = INNER + WIDE * (uv.x - d.u.0) / (d.u.1 - d.u.0);
                let (s, c) = (TAU * (uv.y - d.v.0) / (d.v.1 - d.v.0)).sin_cos();
                Vector2::new(out * c, out * s)
            }
            None => uv,
        })
    }

    /// The parameters of the drawn point `q`.
    pub(crate) fn params(&self, q: Vector2) -> Vector2 {
        let q = self.seen(q);
        match &self.ring {
            Some(d) => {
                let turn = q.y.atan2(q.x).rem_euclid(TAU) / TAU;
                Vector2::new(
                    d.u.0 + (d.u.1 - d.u.0) * (q.magnitude() - INNER) / WIDE,
                    d.v.0 + (d.v.1 - d.v.0) * turn,
                )
            }
            None => q,
        }
    }

    /// `q` seen from the side the face looks to, or back.
    fn seen(&self, q: Vector2) -> Vector2 {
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
        let [from, to] = d.tips;
        let mut out: Vec<Vector2> = from
            .iter()
            .chain(&d.image)
            .chain(&to)
            .map(|&q| self.place(q))
            .collect();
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
            (d.ends[0], d.near[0])
        } else {
            (d.ends[1], d.near[1])
        };
        let o = self.place(from);
        let angle = |q: Vector2| {
            let q = self.place(q);
            direction_angle(Vector2::new(q.x - o.x, q.y - o.y)).unwrap_or(0.0)
        };
        (angle(near[0]), angle(near[1]))
    }
}

/// A part of a freeform face, bounded by pieces drawn on it.
pub(crate) struct Trimmed {
    pub sheet: Arc<Sheet>,
    pub geo: Arc<SheetGeo>,
    pub loops: Vec<Vec<Half>>,
    /// How far any of its edges stands off it.
    pub apart: f64,
}

impl std::fmt::Debug for Trimmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Trimmed({} loops)", self.loops.len())
    }
}

impl Trimmed {
    /// How often the ray from `p` along the unit `d` crosses it; `None` where
    /// it starts on it, grazes it, or passes so near one of its edges that it
    /// may go between the face and its neighbour, which may stand apart by
    /// what the edge stands off either.
    pub(crate) fn crossings(&self, p: Point3, d: Vector3) -> Option<usize> {
        let mut count = 0;
        for met in self.sheet.met_by(p, d, 2.0 * self.apart)? {
            if met.t.abs() <= tol::LINEAR {
                return None;
            }
            if met.t < 0.0 {
                continue;
            }
            let (_, du, dv) = self.sheet.jet(met.uv);
            let across = unit(du.cross(&dv))?.dot(&d).abs();
            if across < tol::TANGENT {
                return None;
            }
            let size = self.geo.size(met.uv, du, dv);
            let q = self.geo.place(met.uv);
            let room = drawn_length(2.0 * self.apart / across, du, dv)?;
            count += usize::from(self.geo.holds(&self.loops, q, size, room)?);
        }
        Some(count)
    }
}

#[cfg(test)]
#[path = "sheet_draw_tests.rs"]
pub(crate) mod tests;

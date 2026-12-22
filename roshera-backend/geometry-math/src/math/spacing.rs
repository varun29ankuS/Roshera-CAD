//! Points kept apart from each other, taken largest spacing first.

use rustc_hash::FxHashMap;

/// A set of points in the plane that takes a point only when it stands at
/// least its own spacing from every point already in it.
///
/// Offered in falling order of spacing, the points held are never closer
/// together than the spacing now asked for, so a disc of that radius holds
/// only a few of them whatever their number, and a grid of that cell finds
/// them. The cells shrink as the spacing falls: a point is moved to finer
/// cells once for each halving. Offered in any other order the answers are
/// the same, only slower.
#[derive(Default)]
pub struct SpacedPoints {
    points: Vec<(f64, f64)>,
    cell: f64,
    cells: FxHashMap<(i64, i64), Vec<u32>>,
}

impl SpacedPoints {
    /// Takes `p` if no point held is nearer to it than `spacing`.
    pub fn offer(&mut self, p: (f64, f64), spacing: f64) -> bool {
        // Cells no finer than this keep every index far from overflowing, and
        // a hundredth to spare keeps rounding from hiding a neighbour.
        let finest = 1e-12 * p.0.abs().max(p.1.abs());
        let reach = 1.01 * spacing.max(finest);
        let gridded = reach > 0.0 && reach.is_finite() && p.0.is_finite() && p.1.is_finite();
        let far = |q: &(f64, f64)| (q.0 - p.0).powi(2) + (q.1 - p.1).powi(2) >= spacing * spacing;
        if !gridded {
            let clear = self.points.iter().all(far);
            if clear {
                self.points.push(p);
                self.cell = 0.0;
            }
            return clear;
        }
        if !(self.cell >= reach && self.cell <= 2.0 * reach) {
            self.cell = reach;
            self.cells.clear();
            for (i, q) in self.points.iter().enumerate() {
                self.cells
                    .entry(cell_of(*q, reach))
                    .or_default()
                    .push(i as u32);
            }
        }
        let (x, y) = cell_of(p, self.cell);
        let clear = (-1..=1).all(|i| {
            (-1..=1).all(|j| {
                let near = (x.saturating_add(i), y.saturating_add(j));
                self.cells
                    .get(&near)
                    .is_none_or(|held| held.iter().all(|&k| far(&self.points[k as usize])))
            })
        });
        if clear {
            self.cells
                .entry((x, y))
                .or_default()
                .push(self.points.len() as u32);
            self.points.push(p);
        }
        clear
    }

    /// The points held, in the order they were taken.
    pub fn into_points(self) -> Vec<(f64, f64)> {
        self.points
    }
}

fn cell_of(p: (f64, f64), cell: f64) -> (i64, i64) {
    ((p.0 / cell).floor() as i64, (p.1 / cell).floor() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_looking_at_all(offers: &[((f64, f64), f64)]) -> Vec<(f64, f64)> {
        let mut held: Vec<(f64, f64)> = Vec::new();
        for &((u, v), s) in offers {
            if held
                .iter()
                .all(|&(a, b)| (a - u).powi(2) + (b - v).powi(2) >= s * s)
            {
                held.push((u, v));
            }
        }
        held
    }

    /// Points over charts of very different size and place, spacings over
    /// nine decades, repeats and zero spacings among them.
    fn offers(seed: u64) -> Vec<((f64, f64), f64)> {
        let mut state = seed;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let (size, at) = (10f64.powf(6.0 * next() - 3.0), 100.0 * (next() - 0.5));
        let mut out: Vec<((f64, f64), f64)> = (0..1500)
            .map(|_| {
                let p = (at + size * next(), size * next() - at);
                (p, size * 10f64.powf(-9.0 * next().powi(3)))
            })
            .collect();
        for i in 0..40 {
            out.push((out[i * 7].0, if i % 2 == 0 { 0.0 } else { size * 1e-4 }));
        }
        out
    }

    #[test]
    fn it_takes_what_comparing_with_every_point_takes() {
        for seed in 1..40 {
            let mut offers = offers(seed);
            for sorted in [false, true] {
                if sorted {
                    offers.sort_by(|a, b| b.1.total_cmp(&a.1));
                }
                let mut set = SpacedPoints::default();
                for &(p, s) in &offers {
                    set.offer(p, s);
                }
                assert_eq!(set.into_points(), by_looking_at_all(&offers), "seed {seed}");
            }
        }
    }

    #[test]
    fn a_disc_of_the_spacing_never_holds_many() {
        let mut offers = offers(3);
        offers.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut set = SpacedPoints::default();
        for &(p, s) in offers.iter().filter(|o| o.1 > 0.0) {
            set.offer(p, s);
            assert!(set.cells.values().all(|held| held.len() <= 9));
        }
    }
}

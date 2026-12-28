//! The exact rank of a growing set of linear rows.
//!
//! Every row is a short list of whole-number coefficients. The rows are kept
//! fully reduced (reduced row echelon form) in whole numbers, so a pivot is
//! zero or it is not: there is no tolerance here. A number that outgrows
//! `i128` is refused ([`TooLarge`]), never rounded.
//!
//! Each reduced row remembers which of the rows given it is made of. The rows
//! kept are independent, so that combination is the only one, and "this row
//! repeats those" has one answer.

use std::collections::{BTreeMap, BTreeSet};

/// A coefficient outgrew the whole numbers the elimination works in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TooLarge;

/// Coefficients by column; a zero is never stored.
type Terms = BTreeMap<usize, i128>;

/// A row in reduced form: `terms` is the sum of `made_of[tag]` times the row
/// given as `tag`, exactly.
#[derive(Debug, Clone, Default)]
struct Reduced {
    terms: Terms,
    made_of: Terms,
}

fn gcd(a: i128, b: i128) -> i128 {
    let (mut a, mut b) = (a, b);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.saturating_abs()
}

/// `into = p * into - q * other`.
fn combine(into: &mut Terms, p: i128, other: &Terms, q: i128) -> Result<(), TooLarge> {
    if p != 1 {
        for c in into.values_mut() {
            *c = c.checked_mul(p).ok_or(TooLarge)?;
        }
    }
    for (&column, &c) in other {
        let less = c.checked_mul(q).ok_or(TooLarge)?;
        let now = into
            .get(&column)
            .copied()
            .unwrap_or(0)
            .checked_sub(less)
            .ok_or(TooLarge)?;
        if now == 0 {
            into.remove(&column);
        } else {
            into.insert(column, now);
        }
    }
    Ok(())
}

impl Reduced {
    /// Take `by` out of this row so that `column` is gone from it.
    fn clear(&mut self, column: usize, by: &Reduced) -> Result<(), TooLarge> {
        let (Some(&q), Some(&p)) = (self.terms.get(&column), by.terms.get(&column)) else {
            return Ok(());
        };
        let g = gcd(p, q);
        combine(&mut self.terms, p / g, &by.terms, q / g)?;
        combine(&mut self.made_of, p / g, &by.made_of, q / g)?;
        // Smallest whole numbers that say the same.
        let g = self
            .terms
            .values()
            .chain(self.made_of.values())
            .fold(0, |g, &c| gcd(g, c));
        if g > 1 {
            for c in self.terms.values_mut().chain(self.made_of.values_mut()) {
                *c /= g;
            }
        }
        Ok(())
    }
}

/// What adding a row did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Added {
    /// It says something the rows before it did not.
    Independent,
    /// It follows from the rows with these tags, and was not kept.
    Dependent(BTreeSet<usize>),
}

/// The rows so far, by the column each one is solved for.
#[derive(Debug, Clone, Default)]
pub(crate) struct Space {
    rows: BTreeMap<usize, Reduced>,
}

/// The tag of a row that is only asked about.
const ASKED: usize = usize::MAX;

impl Space {
    fn reduce(&self, tag: usize, terms: &[(usize, i64)]) -> Result<Reduced, TooLarge> {
        let mut row = Reduced {
            terms: Terms::new(),
            made_of: Terms::from([(tag, 1)]),
        };
        for &(column, c) in terms {
            let now = row.terms.get(&column).copied().unwrap_or(0) + i128::from(c);
            if now == 0 {
                row.terms.remove(&column);
            } else {
                row.terms.insert(column, now);
            }
        }
        // No row kept holds another's pivot column, so one pass is enough.
        let pivots: Vec<usize> = row
            .terms
            .keys()
            .copied()
            .filter(|c| self.rows.contains_key(c))
            .collect();
        for column in pivots {
            if let Some(by) = self.rows.get(&column) {
                row.clear(column, by)?;
            }
        }
        Ok(row)
    }

    /// Add the row `terms` under `tag` (a tag is used once).
    pub(crate) fn add(&mut self, tag: usize, terms: &[(usize, i64)]) -> Result<Added, TooLarge> {
        let row = self.reduce(tag, terms)?;
        let Some(&pivot) = row.terms.keys().next() else {
            return Ok(Added::Dependent(
                row.made_of.into_keys().filter(|&t| t != tag).collect(),
            ));
        };
        for other in self.rows.values_mut() {
            other.clear(pivot, &row)?;
        }
        self.rows.insert(pivot, row);
        Ok(Added::Independent)
    }

    /// The tags of the rows that together give `terms`; `None` when the rows
    /// leave it free.
    pub(crate) fn gives(
        &self,
        terms: &[(usize, i64)],
    ) -> Result<Option<BTreeSet<usize>>, TooLarge> {
        let row = self.reduce(ASKED, terms)?;
        Ok(row
            .terms
            .is_empty()
            .then(|| row.made_of.into_keys().filter(|&t| t != ASKED).collect()))
    }

    /// How many independent rows there are.
    #[cfg(test)]
    pub(crate) fn rank(&self) -> usize {
        self.rows.len()
    }

    /// The null space of the rows over `columns` columns, split as far as it
    /// splits: each group is a set of columns that can move together while
    /// every other column stands still. A column in no group is fixed.
    /// Ascending, and the same whatever order the rows came in.
    pub(crate) fn free_groups(&self, columns: usize) -> Vec<BTreeSet<usize>> {
        let mut group: Vec<usize> = (0..columns).collect();
        fn root(group: &[usize], mut x: usize) -> usize {
            while group[x] != x {
                x = group[x];
            }
            x
        }
        for row in self.rows.values() {
            let mut held = row.terms.keys().copied();
            let Some(first) = held.next() else { continue };
            for other in held {
                let (a, b) = (root(&group, first), root(&group, other));
                group[a.max(b)] = a.min(b);
            }
        }
        let mut out: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        for column in 0..columns {
            if self.rows.get(&column).is_none_or(|r| r.terms.len() > 1) {
                out.entry(root(&group, column)).or_default().insert(column);
            }
        }
        out.into_values().collect()
    }
}

// Reason: test module -- panicking (expect/assert) is the test framework's
// failure mechanism; the workspace production deny stands.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn tags(list: &[usize]) -> BTreeSet<usize> {
        list.iter().copied().collect()
    }

    #[test]
    fn a_closed_chain_names_every_link() {
        let mut s = Space::default();
        assert_eq!(s.add(0, &[(1, 1), (0, -1)]), Ok(Added::Independent));
        assert_eq!(s.add(1, &[(2, 1), (1, -1)]), Ok(Added::Independent));
        assert_eq!(s.add(2, &[(4, 1), (3, -1)]), Ok(Added::Independent));
        assert_eq!(
            s.add(3, &[(2, 1), (0, -1)]),
            Ok(Added::Dependent(tags(&[0, 1]))),
            "the row that has no part in it is not named"
        );
        assert_eq!(s.free_groups(5), vec![tags(&[0, 1, 2]), tags(&[3, 4])]);
    }

    #[test]
    fn a_symmetry_is_one_row_on_three_columns() {
        // a + b = 2c: two ways to move are left, in one group.
        let mut s = Space::default();
        s.add(0, &[(0, 1), (1, 1), (2, -2)]).unwrap();
        assert_eq!(s.free_groups(3), vec![tags(&[0, 1, 2])]);
        s.add(1, &[(2, 1)]).unwrap();
        assert_eq!(s.gives(&[(2, 1)]), Ok(Some(tags(&[1]))));
        assert_eq!(s.gives(&[(0, 1)]), Ok(None));
        s.add(2, &[(1, 1), (0, -1)]).unwrap();
        assert_eq!(s.gives(&[(0, 1)]), Ok(Some(tags(&[0, 1, 2]))));
        assert!(s.free_groups(3).is_empty());
    }

    /// Halves of halves: exact at a depth where `f64` has long lost the last
    /// one, and refused by name where `i128` would.
    #[test]
    fn deep_halving_is_exact_or_refused() {
        let chain = |n: usize| -> Result<Space, TooLarge> {
            // x[i] = 2 x[i+1], so x[0] = 2^n x[n].
            let mut s = Space::default();
            for i in 0..n {
                s.add(i, &[(i, 1), (i + 1, -2)])?;
            }
            Ok(s)
        };
        let mut s = chain(60).expect("2^60 fits");
        assert_eq!(s.gives(&[(0, 1), (60, -1)]), Ok(None));
        s.add(60, &[(60, 1), (0, -1)]).unwrap();
        assert_eq!(s.rank(), 61, "2^60 - 1 is not zero, and f64 says 2^60");
        assert_eq!(chain(200).err(), Some(TooLarge));
    }

    /// A small whole-number generator: the same rows on every run.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, below: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % below
        }
    }

    /// Rank by an independent road: elimination modulo a 31-bit prime.
    fn rank_mod(rows: &[Vec<i64>], p: i64) -> usize {
        let mut m: Vec<Vec<i64>> = rows
            .iter()
            .map(|r| r.iter().map(|c| c.rem_euclid(p)).collect())
            .collect();
        let width = m.first().map_or(0, Vec::len);
        let mut rank = 0;
        for c in 0..width {
            let Some(at) = (rank..m.len()).find(|&r| m[r][c] != 0) else {
                continue;
            };
            m.swap(rank, at);
            // The inverse by Fermat.
            let (mut inv, mut base, mut e) = (1i64, m[rank][c], p - 2);
            while e > 0 {
                if e & 1 == 1 {
                    inv = inv * base % p;
                }
                base = base * base % p;
                e >>= 1;
            }
            for r in rank + 1..m.len() {
                let f = m[r][c] * inv % p;
                for k in c..width {
                    m[r][k] = (m[r][k] - f * m[rank][k]).rem_euclid(p);
                }
            }
            rank += 1;
        }
        rank
    }

    #[test]
    fn the_rank_agrees_with_another_method_and_with_the_order_reversed() {
        let mut g = Lcg(7);
        for round in 0..400 {
            let (rows, cols) = (2 + g.next(9) as usize, 2 + g.next(8) as usize);
            let dense: Vec<Vec<i64>> = (0..rows)
                .map(|_| {
                    (0..cols)
                        .map(|_| [0, 0, 0, 1, -1, -2, 2, 1][g.next(8) as usize])
                        .collect()
                })
                .collect();
            let build = |order: &mut dyn Iterator<Item = usize>| {
                let mut s = Space::default();
                let mut dependent = 0;
                for r in order {
                    let terms: Vec<(usize, i64)> = dense[r]
                        .iter()
                        .copied()
                        .enumerate()
                        .filter(|t| t.1 != 0)
                        .collect();
                    if let Added::Dependent(by) = s.add(r, &terms).unwrap() {
                        assert!(!by.contains(&r));
                        dependent += 1;
                    }
                }
                (s, dependent)
            };
            let (s, dependent) = build(&mut (0..rows));
            let (t, _) = build(&mut (0..rows).rev());
            assert_eq!(s.rank(), rank_mod(&dense, 2_147_483_647), "round {round}");
            assert_eq!(s.rank() + dependent, rows);
            assert_eq!(s.free_groups(cols), t.free_groups(cols), "round {round}");
        }
    }
}

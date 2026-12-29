//! What a set of statements fixes, leaves free and says twice.
//!
//! Plain data in, plain data out: the part is a list of [`Quantity`] (a face's
//! place on an axis, a hole's angle on its circle), each sheet dimension a
//! [`Statement`] of one or more [`Row`]s, and the answer a [`Verdict`]. No
//! model is read here ([`super::part`] does that).

use super::rank::{Added, Space, TooLarge};
use std::collections::BTreeSet;

pub(crate) const AXES: [&str; 3] = ["X", "Y", "Z"];

/// What an unknown of the part is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    /// A flat face square to its axis.
    Plane,
    /// A hole, boss, torus or sphere: where its axis or centre is.
    Axis,
    /// The circle where two turned faces on one axis meet.
    Rim,
    /// The edge a slanted face ends at.
    SlantEnd,
    /// The outline of a round face: its axis and its size, never a feature.
    Outline,
    /// The end of the part where no face is square to the axis.
    PartEnd,
    /// Midway between two faces, or the centre of a circle of holes that has
    /// no face of its own.
    Middle,
    /// The radius of one end of a cone.
    EndRadius,
    /// The angle of a cone, or of a slanted face.
    Lean,
    /// How far a member of a polar pattern is from its centre.
    Radius,
    /// The angle of a member of a polar pattern about its centre (degrees).
    Angle,
}

/// One unknown: a number that has to be fixed for the part to be made.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Quantity {
    pub(crate) kind: Kind,
    /// The axis it is a coordinate on; `None` for a radius or an angle.
    pub(crate) axis: Option<usize>,
    /// Its value on the part, millimetres or degrees. Never in the matrix:
    /// what a claimed symmetry or spacing is checked against.
    pub(crate) at: f64,
    /// What it is, in words.
    pub(crate) name: String,
    /// The faces it places, ascending.
    pub(crate) faces: Vec<u32>,
    /// A feature is lost without it. `false` for a means to an end: an angle
    /// that two lengths give, a part end with no face.
    pub(crate) required: bool,
    /// The coordinates a radius or an angle gives.
    pub(crate) serves: Vec<usize>,
}

impl Quantity {
    fn is_angle(&self) -> bool {
        matches!(self.kind, Kind::Angle | Kind::Lean)
    }
}

/// What one row says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Says {
    /// `a` is this far from `b`.
    Distance,
    /// `a` and `b` lie equally far either side of `c`: `a + b - 2c = 0`.
    Symmetry,
    /// Two neighbouring gaps are equal, or a gap is the full turn over the
    /// count.
    EqualSpacing,
    /// How far from the centre.
    Radius,
    /// How far round.
    Angle,
    /// How large.
    Size,
    /// The point everything is measured from.
    Origin,
}

/// One linear row: the whole-number coefficients of the quantities it ties.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    pub(crate) says: Says,
    pub(crate) terms: Vec<(usize, i64)>,
    /// The sheet shows it. Symmetry and equal spacing are not credited
    /// otherwise: a reader must not have to guess them.
    pub(crate) shown: bool,
    /// What the terms must add up to on the part, where the row claims it.
    pub(crate) comes_to: Option<f64>,
}

impl Row {
    pub(crate) fn distance(to: usize, from: usize) -> Self {
        Self {
            says: Says::Distance,
            terms: vec![(to, 1), (from, -1)],
            shown: true,
            comes_to: None,
        }
    }

    pub(crate) fn fixed(says: Says, quantity: usize) -> Self {
        Self {
            says,
            terms: vec![(quantity, 1)],
            shown: true,
            comes_to: None,
        }
    }

    pub(crate) fn symmetry(a: usize, b: usize, about: usize, shown: bool) -> Self {
        Self {
            says: Says::Symmetry,
            terms: vec![(a, 1), (b, 1), (about, -2)],
            shown,
            comes_to: Some(0.0),
        }
    }
}

/// Where a statement comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Basis {
    /// The sheet states it.
    Stated,
    /// A size the sheet owes in any case (a hole's diameter,
    /// [`crate::drawing::completeness`]): counted, not looked for here.
    Size,
    /// The picture or the scheme: the origin, a round face being round, a
    /// hole drawn on its circle's centre line.
    Picture,
    /// A member of a polar pattern shares the coordinate named with whatever
    /// else is drawn in line with it there.
    InLine(usize),
    /// A round face's outline that happens to end where another feature is: a
    /// Ø9 hole at 44.5 ends at 40, and another hole's axis is there. The
    /// station graph lets it place the one from the other, so it does here;
    /// no one reads it off a sheet, so nothing is said twice through it and no
    /// completed scheme rests on it ([`Verdict::lined_up`]).
    LinesUp,
}

/// One dimension, callout or note.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Statement {
    pub(crate) name: String,
    pub(crate) basis: Basis,
    pub(crate) rows: Vec<Row>,
}

/// A tie that is no straight line -- a cone's angle, a hole's place on its
/// circle: any `needs` of its quantities give the others. The first forms are
/// used first.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Link {
    pub(crate) name: String,
    pub(crate) forms: Vec<Vec<(usize, i64)>>,
    pub(crate) needs: usize,
}

/// A face no coordinate, radius or angle here can place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unplaced {
    pub(crate) face: u32,
    pub(crate) why: String,
}

/// A part to be located.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Problem {
    pub(crate) quantities: Vec<Quantity>,
    pub(crate) links: Vec<Link>,
    /// What holds before the sheet says anything ([`Basis::Size`],
    /// [`Basis::Picture`]).
    pub(crate) given: Vec<Statement>,
    pub(crate) unplaced: Vec<Unplaced>,
    /// How far off a claimed symmetry or spacing may be: mm, degrees.
    pub(crate) length_tol: f64,
    pub(crate) angle_tol: f64,
}

impl Problem {
    /// Why `row` is not to be counted; `None` when it is.
    pub(crate) fn refuses(&self, row: &Row) -> Option<String> {
        let mut sum = 0.0;
        let mut tol = self.length_tol;
        for &(q, c) in &row.terms {
            let Some(quantity) = self.quantities.get(q) else {
                return Some("it names nothing on the part".to_string());
            };
            sum += c as f64 * quantity.at;
            if quantity.is_angle() {
                tol = self.angle_tol;
            }
        }
        if let Some(claim) = row.comes_to {
            let off = (sum - claim).abs();
            if off > tol || off.is_nan() {
                return Some(format!("it is not so on the part: off by {}", number(off)));
            }
        }
        (!row.shown).then(|| "the sheet does not show it".to_string())
    }

    /// The problem without the outlines that merely line up with something.
    pub(crate) fn without_chance(&self) -> Self {
        let mut p = self.clone();
        p.given.retain(|g| g.basis != Basis::LinesUp);
        p
    }

    /// Is it the angle of a cone or of a slanted face?
    pub(crate) fn is_lean(&self, q: usize) -> bool {
        self.quantities.get(q).is_some_and(|q| q.kind == Kind::Lean)
    }

    pub(crate) fn name(&self, q: usize) -> &str {
        self.quantities.get(q).map_or("", |q| q.name.as_str())
    }
}

/// A number as a sentence prints it.
pub(crate) fn number(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0" } else { s }.to_string()
}

/// Something that can still move.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Free {
    /// `None` for a radius or an angle.
    pub(crate) axis: Option<usize>,
    /// The quantities that move together.
    pub(crate) quantities: Vec<usize>,
    /// How many more facts fix them.
    pub(crate) degrees: usize,
    /// Other quantities that are free only because these are.
    pub(crate) carries: Vec<usize>,
    pub(crate) words: String,
}

/// A statement that says what is already known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Repeat {
    /// Index into the statements given.
    pub(crate) statement: usize,
    /// The other statements that say it, by index.
    pub(crate) with: Vec<usize>,
    /// The sizes it takes besides, by name.
    pub(crate) through: Vec<String>,
    /// The sheet's own dimensions close the chain by themselves, with no size
    /// and nothing read off the picture.
    pub(crate) alone: bool,
    /// Every row of it is repeated, not only some.
    pub(crate) wholly: bool,
    pub(crate) words: String,
}

/// A row of a statement that was not counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotCredited {
    pub(crate) statement: usize,
    pub(crate) says: Says,
    pub(crate) why: String,
}

/// The answer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Verdict {
    /// Per quantity: it is fixed.
    pub(crate) fixed: Vec<bool>,
    pub(crate) free: Vec<Free>,
    /// What is fixed only because an outline happens to line up with it
    /// ([`Basis::LinesUp`]): no dimension places it.
    pub(crate) lined_up: Vec<usize>,
    pub(crate) repeats: Vec<Repeat>,
    pub(crate) not_credited: Vec<NotCredited>,
    pub(crate) unplaced: Vec<Unplaced>,
}

impl Verdict {
    /// Every feature is placed.
    pub(crate) fn all_located(&self) -> bool {
        self.free.is_empty() && self.unplaced.is_empty()
    }

    /// Every feature is placed by a statement, and nothing is said twice.
    pub(crate) fn exactly_once(&self) -> bool {
        self.all_located() && self.lined_up.is_empty() && self.repeats.is_empty()
    }
}

/// What adding one row did to a [`Solver`].
pub(crate) enum Outcome {
    /// It fixed something new.
    New,
    /// It follows from these sources.
    Known(BTreeSet<usize>),
}

/// The rows counted so far, with every link followed as far as it goes.
#[derive(Clone)]
pub(crate) struct Solver<'a> {
    problem: &'a Problem,
    space: Space,
    /// Per row of the space, the sources it rests on.
    sources: Vec<BTreeSet<usize>>,
    fired: Vec<bool>,
}

impl<'a> Solver<'a> {
    pub(crate) fn new(problem: &'a Problem) -> Self {
        Self {
            problem,
            space: Space::default(),
            sources: Vec::new(),
            fired: vec![false; problem.links.len()],
        }
    }

    fn behind(&self, tags: &BTreeSet<usize>) -> BTreeSet<usize> {
        tags.iter()
            .filter_map(|&t| self.sources.get(t))
            .flatten()
            .copied()
            .collect()
    }

    /// The sources that give `terms`; `None` while it is free.
    pub(crate) fn gives(
        &self,
        terms: &[(usize, i64)],
    ) -> Result<Option<BTreeSet<usize>>, TooLarge> {
        Ok(self.space.gives(terms)?.map(|tags| self.behind(&tags)))
    }

    /// Do these grounds carry a coordinate from one member of a pattern to
    /// another drawn in line with it? That the holes of one circle line up is
    /// the pattern's own doing: it is no second statement of where they are.
    fn goes_round_the_pattern(&self, by: &BTreeSet<usize>) -> bool {
        let mut lines = BTreeSet::new();
        by.iter()
            .filter_map(|&s| self.problem.given.get(s))
            .any(|g| matches!(g.basis, Basis::InLine(q) if !lines.insert(q)))
    }

    pub(crate) fn fixes(&self, q: usize) -> Result<bool, TooLarge> {
        Ok(self.space.gives(&[(q, 1)])?.is_some())
    }

    fn keep(
        &mut self,
        from: BTreeSet<usize>,
        terms: &[(usize, i64)],
    ) -> Result<Option<BTreeSet<usize>>, TooLarge> {
        let tag = self.sources.len();
        self.sources.push(from);
        Ok(match self.space.add(tag, terms)? {
            Added::Independent => None,
            Added::Dependent(tags) => Some(self.behind(&tags)),
        })
    }

    /// Count a row that comes from `source`, then follow the links.
    pub(crate) fn add(
        &mut self,
        source: usize,
        terms: &[(usize, i64)],
    ) -> Result<Outcome, TooLarge> {
        if let Some(by) = self.keep(BTreeSet::from([source]), terms)? {
            return Ok(Outcome::Known(by));
        }
        let problem = self.problem;
        loop {
            let mut moved = false;
            for (l, link) in problem.links.iter().enumerate() {
                if self.fired[l] {
                    continue;
                }
                let mut known: Vec<BTreeSet<usize>> = Vec::new();
                let mut open: Vec<&Vec<(usize, i64)>> = Vec::new();
                for form in &link.forms {
                    match self.gives(form)? {
                        Some(by) if self.goes_round_the_pattern(&by) => {}
                        Some(by) => known.push(by),
                        None => open.push(form),
                    }
                }
                if known.len() < link.needs {
                    continue;
                }
                self.fired[l] = true;
                let used: BTreeSet<usize> = known.into_iter().take(link.needs).flatten().collect();
                for form in open {
                    self.keep(used.clone(), form)?;
                    moved = true;
                }
            }
            if !moved {
                return Ok(Outcome::New);
            }
        }
    }
}

/// What to count before the sheet's own statements.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Before {
    Everything,
    /// Everything but what merely lines up ([`Basis::LinesUp`]).
    NoChance,
    Nothing,
}

impl Before {
    fn counts(self, basis: Basis) -> bool {
        match self {
            Self::Everything => true,
            Self::NoChance => basis != Basis::LinesUp,
            Self::Nothing => false,
        }
    }
}

/// The repeats among `stated`, counting the `given` that `before` allows.
/// Sources are numbered with the given statements first.
#[allow(clippy::type_complexity)] // Reason: one private pair, named at its two uses.
fn run<'a>(
    problem: &'a Problem,
    stated: &[Statement],
    before: Before,
) -> Result<(Solver<'a>, Vec<Option<(BTreeSet<usize>, bool)>>), TooLarge> {
    let mut solver = Solver::new(problem);
    for (i, s) in problem.given.iter().enumerate() {
        if !before.counts(s.basis) {
            continue;
        }
        for row in s.rows.iter().filter(|r| problem.refuses(r).is_none()) {
            solver.add(i, &row.terms)?;
        }
    }
    let first = problem.given.len();
    let mut repeats = Vec::with_capacity(stated.len());
    for (i, s) in stated.iter().enumerate() {
        let own = first + i;
        let mut by: BTreeSet<usize> = BTreeSet::new();
        let (mut counted, mut known) = (0, 0);
        for row in s.rows.iter().filter(|r| problem.refuses(r).is_none()) {
            counted += 1;
            let Outcome::Known(set) = solver.add(own, &row.terms)? else {
                continue;
            };
            // What the picture alone shows is not said twice by a note that
            // says it once.
            let said = |k: usize| {
                k != own
                    && problem
                        .given
                        .get(k)
                        .is_none_or(|g| matches!(g.basis, Basis::Stated | Basis::Size))
            };
            if set.iter().any(|&k| said(k)) {
                known += 1;
                by.extend(set.into_iter().filter(|&k| said(k)));
            }
        }
        repeats.push((known > 0).then_some((by, known == counted)));
    }
    Ok((solver, repeats))
}

/// Which quantities of `problem` the statements fix, which stay free, and
/// which statements say what others already say.
pub(crate) fn assess(problem: &Problem, stated: &[Statement]) -> Result<Verdict, TooLarge> {
    let mut not_credited = Vec::new();
    for (statement, s) in stated.iter().enumerate() {
        for row in &s.rows {
            if let Some(why) = problem.refuses(row) {
                not_credited.push(NotCredited {
                    statement,
                    says: row.says,
                    why,
                });
            }
        }
    }
    let (solver, _) = run(problem, stated, Before::Everything)?;
    let (by_statement, all) = run(problem, stated, Before::NoChance)?;
    // The sheet's own words first: a chain it closes by itself is named by
    // its own links, not by a way round through a diameter.
    let (_, own) = run(problem, stated, Before::Nothing)?;
    let first = problem.given.len();
    let mut repeats = Vec::new();
    for (statement, (all, own)) in all.into_iter().zip(own).enumerate() {
        let Some((every, wholly)) = all else {
            continue;
        };
        let alone = own.is_some();
        let by = own.map_or(every, |(by, _)| by);
        let with: Vec<usize> = by.iter().filter_map(|&k| k.checked_sub(first)).collect();
        let through: Vec<String> = by
            .iter()
            .filter_map(|&k| problem.given.get(k))
            .map(|g| g.name.clone())
            .collect();
        let others: Vec<&str> = with
            .iter()
            .filter_map(|&k| stated.get(k))
            .map(|s| s.name.as_str())
            .chain(through.iter().map(String::as_str))
            .collect();
        repeats.push(Repeat {
            words: format!(
                "{} {} already given by {}",
                stated[statement].name,
                if wholly { "is" } else { "is in part" },
                others.join(", ")
            ),
            statement,
            with,
            through,
            alone,
            wholly,
        });
    }
    let fixed = (0..problem.quantities.len())
        .map(|q| solver.fixes(q))
        .collect::<Result<Vec<bool>, TooLarge>>()?;
    let mut lined_up = Vec::new();
    for (q, quantity) in problem.quantities.iter().enumerate() {
        if quantity.required && fixed[q] && !by_statement.fixes(q)? {
            lined_up.push(q);
        }
    }
    Ok(Verdict {
        free: free(problem, solver)?,
        fixed,
        lined_up,
        repeats,
        not_credited,
        unplaced: problem.unplaced.clone(),
    })
}

/// What is still free, causes before consequences: fixing a circle's radius
/// may fix every hole on it, so the radius is named and the holes with it.
fn free(problem: &Problem, mut solver: Solver) -> Result<Vec<Free>, TooLarge> {
    let all = &problem.quantities;
    let polar = |q: usize| matches!(all[q].kind, Kind::Radius | Kind::Angle);
    let mut groups: Vec<Vec<usize>> = solver
        .space
        .free_groups(all.len())
        .into_iter()
        .map(|g| g.into_iter().collect())
        .collect();
    // Within a group and among groups: polar, then by axis and coordinate.
    let key = |q: usize| (!polar(q), all[q].axis.unwrap_or(AXES.len()), all[q].at);
    let order = |a: usize, b: usize| {
        let (x, y) = (key(a), key(b));
        (x.0, x.1)
            .cmp(&(y.0, y.1))
            .then(x.2.total_cmp(&y.2))
            .then(a.cmp(&b))
    };
    for g in &mut groups {
        g.sort_by(|&a, &b| order(a, b));
    }
    groups.sort_by(|a, b| match (a.first(), b.first()) {
        (Some(&a), Some(&b)) => order(a, b),
        _ => std::cmp::Ordering::Equal,
    });

    let open = |solver: &Solver| -> Result<BTreeSet<usize>, TooLarge> {
        let mut out = BTreeSet::new();
        for q in 0..all.len() {
            if all[q].required && !solver.fixes(q)? {
                out.insert(q);
            }
        }
        Ok(out)
    };
    let mut before = open(&solver)?;
    let mut out = Vec::new();
    for group in groups {
        let matters = group
            .iter()
            .any(|q| before.contains(q) || all[*q].serves.iter().any(|s| before.contains(s)));
        if !matters {
            continue;
        }
        let mut degrees = 0;
        for &q in &group {
            if !solver.fixes(q)? {
                solver.add(usize::MAX, &[(q, 1)])?;
                degrees += 1;
            }
        }
        if degrees == 0 {
            continue;
        }
        let after = open(&solver)?;
        let carries: Vec<usize> = before
            .difference(&after)
            .copied()
            .filter(|q| !group.contains(q))
            .collect();
        before = after;
        let named = |list: &[usize]| {
            list.iter()
                .map(|&q| problem.name(q))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let shown: Vec<usize> = group
            .iter()
            .copied()
            .filter(|&q| all[q].required || polar(q))
            .collect();
        let mut words = match shown.as_slice() {
            [one] => format!("{} is fixed by nothing", problem.name(*one)),
            many if degrees == 1 => format!(
                "{} are fixed to each other and to nothing else",
                named(many)
            ),
            many => format!("{} need {degrees} more facts", named(many)),
        };
        if !carries.is_empty() {
            words.push_str(&format!("; with it: {}", named(&carries)));
        }
        out.push(Free {
            axis: group.first().and_then(|&q| all[q].axis),
            quantities: group,
            degrees,
            carries,
            words,
        });
    }
    Ok(out)
}

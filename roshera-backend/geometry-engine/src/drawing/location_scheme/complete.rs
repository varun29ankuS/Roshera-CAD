//! The rows a scheme still needs, in the scheme's own way.
//!
//! A row is added only when it fixes something nothing fixed before, so
//! nothing is ever said twice by what is added here. What a group cannot fix
//! its own way is named with the reason, and is never quietly placed some
//! other way: the scheme is the person's choice.

use super::rank::TooLarge;
use super::verdict::{
    assess, number, Basis, Kind, Problem, Row, Says, Solver, Statement, Verdict, AXES,
};
use std::collections::{BTreeMap, BTreeSet};

/// How one group is measured, its features resolved to quantities.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum How {
    /// Each from the origin of its axis.
    FromDatum,
    /// The nearest from the origin, each next one from the last.
    Chain,
    /// The first from the origin, one pitch, and the rest equally spaced.
    EqualChain { shown: bool },
    /// In pairs either side of the quantity named, by the width between them.
    Symmetric { about: usize, shown: bool },
    /// By radius and angle.
    Polar(Polar),
}

/// A polar pattern: the members in order round the centre, each its radius
/// and its angle, both quantities of the problem.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Polar {
    pub(crate) members: Vec<(usize, usize)>,
    /// `Some(shown)`: one callout says they are equally spaced round the full
    /// circle. `None`: every member has its own angle.
    pub(crate) equal_spacing: Option<bool>,
    /// The angle the angles are measured from, when it is a feature's; `None`
    /// for a direction of the part.
    pub(crate) zero: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Group {
    pub(crate) name: String,
    /// What it places.
    pub(crate) targets: Vec<usize>,
    pub(crate) how: How,
}

/// A scheme resolved on a part.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Plan {
    /// What each axis is measured from.
    pub(crate) origin: [usize; 3],
    /// The two faces an axis is centred between, where its origin is midway
    /// between them: they are placed by the width.
    pub(crate) centred: [Option<(usize, usize)>; 3],
    pub(crate) groups: Vec<Group>,
}

/// A feature the scheme cannot place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cannot {
    pub(crate) quantity: usize,
    pub(crate) name: String,
    pub(crate) why: String,
    /// Its own group says something of it that is not so, or is not enough;
    /// otherwise no scheme places it.
    pub(crate) by_its_group: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Completion {
    /// The statements to add, in order.
    pub(crate) added: Vec<Statement>,
    /// What stays unplaced, and why.
    pub(crate) cannot: Vec<Cannot>,
    /// The verdict on the statements given and those added, together.
    pub(crate) verdict: Verdict,
}

/// Rows of one angle round the centre: how many degrees the members are
/// apart when they are equally spaced round the full circle.
pub(crate) fn spacing(count: usize) -> f64 {
    360.0 / count as f64
}

/// The rows that say `angles`, in order round the centre, are equally spaced
/// round the full circle.
pub(crate) fn equal_spacing_rows(angles: &[usize], shown: bool) -> Vec<Row> {
    angles
        .windows(2)
        .map(|w| Row {
            says: Says::EqualSpacing,
            terms: vec![(w[1], 1), (w[0], -1)],
            shown,
            comes_to: Some(spacing(angles.len())),
        })
        .collect()
}

struct Work<'a> {
    problem: &'a Problem,
    solver: Solver<'a>,
    /// Sources taken: the given statements, then the stated, then the added.
    next: usize,
    added: Vec<Statement>,
    cannot: BTreeMap<usize, String>,
}

impl Work<'_> {
    fn at(&self, q: usize) -> f64 {
        self.problem.quantities.get(q).map_or(0.0, |q| q.at)
    }

    fn open(&self, q: usize) -> Result<bool, TooLarge> {
        Ok(!self.solver.fixes(q)?)
    }

    fn give_up(&mut self, targets: &[usize], why: &str) {
        for &q in targets {
            self.cannot.entry(q).or_insert_with(|| why.to_string());
        }
    }

    /// Add those `rows` that fix something, as one statement. `Err` names the
    /// first the part or the sheet does not bear out; nothing is added then.
    fn say(&mut self, name: String, rows: Vec<Row>) -> Result<Result<(), String>, TooLarge> {
        if let Some(why) = rows.iter().find_map(|r| self.problem.refuses(r)) {
            return Ok(Err(why));
        }
        let mut kept = Vec::new();
        for row in rows {
            if self.solver.gives(&row.terms)?.is_none() {
                self.solver.add(self.next, &row.terms)?;
                kept.push(row);
            }
        }
        if !kept.is_empty() {
            self.next += 1;
            self.added.push(Statement {
                name,
                basis: Basis::Stated,
                rows: kept,
            });
        }
        Ok(Ok(()))
    }

    /// The distance between two quantities of one axis, when it fixes
    /// something.
    fn length(&mut self, to: usize, from: usize) -> Result<(), TooLarge> {
        let name = format!(
            "{} from {} to {}",
            number((self.at(to) - self.at(from)).abs()),
            self.problem.name(from),
            self.problem.name(to)
        );
        // A distance claims nothing, so it is never refused.
        self.say(name, vec![Row::distance(to, from)]).map(|_| ())
    }

    fn from_origin(&mut self, plan: &Plan, q: usize) -> Result<(), TooLarge> {
        let axis = self.problem.quantities.get(q).and_then(|q| q.axis);
        match axis.and_then(|k| plan.origin.get(k)) {
            Some(&origin) if self.open(q)? => self.length(q, origin),
            _ => Ok(()),
        }
    }

    /// `targets` of one axis, ascending.
    fn sorted(&self, targets: &[usize], axis: usize) -> Vec<usize> {
        let mut v: Vec<usize> = targets
            .iter()
            .copied()
            .filter(|&q| {
                self.problem
                    .quantities
                    .get(q)
                    .is_some_and(|q| q.axis == Some(axis))
            })
            .collect();
        v.sort_by(|&a, &b| self.at(a).total_cmp(&self.at(b)).then(a.cmp(&b)));
        v.dedup();
        v
    }

    fn chain(&mut self, plan: &Plan, targets: &[usize]) -> Result<(), TooLarge> {
        for (k, &origin) in plan.origin.iter().enumerate() {
            let zero = self.at(origin);
            let (below, above): (Vec<usize>, Vec<usize>) = self
                .sorted(targets, k)
                .into_iter()
                .filter(|&q| q != origin)
                .partition(|&q| self.at(q) < zero);
            for side in [above, below.into_iter().rev().collect()] {
                let mut last = origin;
                for q in side {
                    if self.open(q)? {
                        self.length(q, last)?;
                    }
                    last = q;
                }
            }
        }
        Ok(())
    }

    fn equal_chain(&mut self, plan: &Plan, group: &Group, shown: bool) -> Result<(), TooLarge> {
        for k in 0..plan.origin.len() {
            let run = self.sorted(&group.targets, k);
            let [first, second, ..] = run.as_slice() else {
                for q in run {
                    self.from_origin(plan, q)?;
                }
                continue;
            };
            let equal: Vec<Row> = run
                .windows(3)
                .map(|w| Row {
                    says: Says::EqualSpacing,
                    terms: vec![(w[0], 1), (w[1], -2), (w[2], 1)],
                    shown,
                    comes_to: Some(0.0),
                })
                .collect();
            let name = format!("{} equally spaced", group.name);
            if let Err(why) = self.say(name, equal)? {
                self.give_up(&run, &format!("equal spacing on {}: {why}", AXES[k]));
                continue;
            }
            self.from_origin(plan, *first)?;
            if self.open(*second)? {
                self.length(*second, *first)?;
            }
        }
        Ok(())
    }

    fn symmetric(&mut self, group: &Group, about: usize, shown: bool) -> Result<(), TooLarge> {
        let middle = self.at(about);
        let name = self.problem.name(about).to_string();
        let axis = self.problem.quantities.get(about).and_then(|q| q.axis);
        let mut left: Vec<usize> = Vec::new();
        for (k, letter) in AXES.iter().enumerate() {
            let on_axis = self.sorted(&group.targets, k);
            if axis == Some(k) {
                left = on_axis;
            } else {
                self.give_up(
                    &on_axis,
                    &format!(
                        "{name} says nothing about {letter}: give this group another way there"
                    ),
                );
            }
        }
        left.retain(|&q| q != about);
        while let Some(a) = left.first().copied() {
            left.remove(0);
            let mirrored = 2.0 * middle - self.at(a);
            let Some(n) = left
                .iter()
                .position(|&b| (self.at(b) - mirrored).abs() <= self.problem.length_tol)
            else {
                self.give_up(
                    &[a],
                    &format!(
                        "nothing in its group mirrors it about {name} (at {})",
                        number(mirrored)
                    ),
                );
                continue;
            };
            let b = left.remove(n);
            let row = Row::symmetry(a, b, about, shown);
            let says = format!(
                "{} and {} symmetric about {name}",
                self.problem.name(a),
                self.problem.name(b)
            );
            if let Err(why) = self.say(says, vec![row])? {
                self.give_up(&[a, b], &format!("symmetry about {name}: {why}"));
                continue;
            }
            if self.open(a)? || self.open(b)? {
                self.length(b, a)?;
            }
        }
        Ok(())
    }

    fn polar(&mut self, group: &Group, polar: &Polar) -> Result<(), TooLarge> {
        // The members' radii: one circle for each size.
        let mut open: Vec<usize> = Vec::new();
        for &(r, _) in &polar.members {
            if self.open(r)? {
                open.push(r);
            }
        }
        while let Some(&first) = open.first() {
            let size = self.at(first);
            let (circle, rest): (Vec<usize>, Vec<usize>) = open
                .iter()
                .partition(|&&r| (self.at(r) - size).abs() <= self.problem.length_tol);
            let rows = circle
                .iter()
                .map(|&r| Row {
                    comes_to: Some(size),
                    ..Row::fixed(Says::Radius, r)
                })
                .collect();
            let name = format!(
                "{}: \u{00D8}{} pitch circle",
                group.name,
                number(2.0 * size)
            );
            if let Err(why) = self.say(name, rows)? {
                self.give_up(&group.targets, &why);
                return Ok(());
            }
            open = rest;
        }

        let angles: Vec<usize> = polar.members.iter().map(|m| m.1).collect();
        if let Some(shown) = polar.equal_spacing {
            let name = format!("{}: equally spaced", group.name);
            if let Err(why) = self.say(name, equal_spacing_rows(&angles, shown))? {
                self.give_up(
                    &group.targets,
                    &format!("equal spacing round the circle: {why}"),
                );
                return Ok(());
            }
        }
        for &q in &angles {
            if polar.zero == Some(q) || !self.open(q)? {
                continue;
            }
            let (row, value, from) = match polar.zero {
                None => (Row::fixed(Says::Angle, q), self.at(q), String::new()),
                Some(zero) => (
                    Row {
                        says: Says::Angle,
                        ..Row::distance(q, zero)
                    },
                    (self.at(q) - self.at(zero)).rem_euclid(360.0),
                    format!(" from {}", self.problem.name(zero)),
                ),
            };
            let name = format!(
                "{} at {}\u{00B0}{from}",
                self.problem.name(q),
                number(value)
            );
            // An angle claims nothing, so it is never refused.
            let _ = self.say(name, vec![row])?;
        }
        Ok(())
    }

    /// Every feature no group places: from the origin of its axis, faces
    /// before hole axes before circles before the ends of slants, then the
    /// sizes and angles that are left.
    fn rest(&mut self, plan: &Plan) -> Result<(), TooLarge> {
        for (a, b) in plan.centred.iter().flatten() {
            if self.open(*a)? || self.open(*b)? {
                self.length(*b, *a)?;
            }
        }
        let mut left: Vec<usize> = (0..self.problem.quantities.len())
            .filter(|&q| self.problem.quantities[q].required && !self.cannot.contains_key(&q))
            .collect();
        left.sort_by(|&a, &b| {
            let (x, y) = (&self.problem.quantities[a], &self.problem.quantities[b]);
            (x.axis.is_none(), x.kind, x.axis)
                .cmp(&(y.axis.is_none(), y.kind, y.axis))
                .then(x.at.total_cmp(&y.at))
                .then(a.cmp(&b))
        });
        for &q in &left {
            // An outline is placed by its round face's axis and size.
            if self.problem.quantities[q].kind != Kind::Outline {
                self.from_origin(plan, q)?;
            }
        }
        for q in 0..self.problem.quantities.len() {
            let quantity = &self.problem.quantities[q];
            let (says, name) = match quantity.kind {
                Kind::EndRadius => (
                    Says::Size,
                    format!("\u{00D8}{} at {}", number(2.0 * quantity.at), quantity.name),
                ),
                Kind::Lean if quantity.required => (
                    Says::Angle,
                    format!("{}\u{00B0}, {}", number(quantity.at), quantity.name),
                ),
                _ => continue,
            };
            if self.open(q)? {
                // A size claims nothing, so it is never refused.
                let _ = self.say(name, vec![Row::fixed(says, q)])?;
            }
        }
        Ok(())
    }
}

/// The statements to add to `stated` so that `plan` fixes every feature once.
pub(crate) fn complete(
    problem: &Problem,
    stated: &[Statement],
    plan: &Plan,
) -> Result<Completion, TooLarge> {
    // A dimension left out because an outline happens to end there would be
    // missed by whoever makes the part.
    let problem = &problem.without_chance();
    let mut solver = Solver::new(problem);
    for (source, s) in problem.given.iter().chain(stated).enumerate() {
        for row in s.rows.iter().filter(|r| problem.refuses(r).is_none()) {
            solver.add(source, &row.terms)?;
        }
    }
    let mut work = Work {
        problem,
        solver,
        next: problem.given.len() + stated.len(),
        added: Vec::new(),
        cannot: BTreeMap::new(),
    };
    for group in &plan.groups {
        match &group.how {
            How::FromDatum => {
                for k in 0..plan.origin.len() {
                    for q in work.sorted(&group.targets, k) {
                        work.from_origin(plan, q)?;
                    }
                }
            }
            How::Chain => work.chain(plan, &group.targets)?,
            How::EqualChain { shown } => work.equal_chain(plan, group, *shown)?,
            How::Symmetric { about, shown } => work.symmetric(group, *about, *shown)?,
            How::Polar(polar) => work.polar(group, polar)?,
        }
    }
    work.rest(plan)?;

    let mut together = stated.to_vec();
    together.extend(work.added.iter().cloned());
    let verdict = assess(problem, &together)?;
    let moving: BTreeSet<usize> = (0..problem.quantities.len())
        .filter(|&q| problem.quantities[q].required && !verdict.fixed[q])
        .collect();
    let cannot = moving
        .into_iter()
        .map(|quantity| {
            let why = work.cannot.remove(&quantity);
            Cannot {
                quantity,
                name: problem.name(quantity).to_string(),
                by_its_group: why.is_some(),
                why: why
                    .unwrap_or_else(|| "it hangs on a feature the scheme cannot place".to_string()),
            }
        })
        .collect();
    Ok(Completion {
        added: work.added,
        cannot,
        verdict,
    })
}

//! The one verdict fold every process pack shares.
//!
//! Each rule observes a list of FEATURES (a hole, a corner, a wall pair, a
//! flange), each with the faces that carry it and one measured value, and
//! compares that value against ONE limit in ONE sense. EVERY feature gets
//! its own row on the report ([`FeatureRow`]) and everything that could not
//! be judged its own refusal ([`Refusal`]); the rule's overall verdict is
//! then:
//!
//! 1. any proven violation ⇒ `Violation`, `measured` = the WORST feature,
//!    `witnesses` = every violating feature's faces (ascending, deduped);
//! 2. else any refusal ⇒ `Unverifiable` naming every refused region, with
//!    the lowest-face refusal's reason (deterministic);
//! 3. else `Pass` with the SMALLEST proven margin — the binding feature;
//! 4. else, with no feature at all, `NotApplicable`: a part without holes
//!    does not pass a hole rule by some margin, the rule has nothing to say.
//!
//! ## A value known only within bounds
//!
//! [`RuleFold::observe_value`] takes a measurement as the analyzer gave it.
//! One that carries an enclosure `[lo, hi]` is decided by both ends
//! ([`Verdict::from_bounded_min`] / [`Verdict::from_bounded_max`]) and
//! refused when they lie on both sides of the limit; neither end is ever
//! compared as if it were the measurement. [`RuleFold::observe_lower_bound`]
//! takes a value of which only a floor is known (a bore wall a cross hole
//! split: the hole is at least as long). A floor above a maximum proves a
//! violation, a floor above a minimum proves a pass, anything else refuses.

use std::collections::BTreeSet;

use crate::dfm::analyzers::holes::HoleCensus;
use crate::dfm::analyzers::{pair_thickness_up_to, PairKind, PairThicknessOutcome};
use crate::dfm::provenance::RuleProvenance;
use crate::dfm::report::{
    Derivation, DfmError, DfmValue, FaceRef, FeatureRow, FeatureVerdict, Refusal, RuleVerdict,
    SurfaceKind, UnverifiableReason, Verdict,
};
use crate::math::enclosure::Interval;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;

/// Which side of the limit is allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sense {
    /// `value >= limit` passes (a minimum radius, wall, diameter).
    AtLeast,
    /// `value <= limit` passes (a maximum ratio, deviation, angle).
    AtMost,
}

/// A value this close to the limit is at the limit, in the rule's own unit
/// (mm, degrees or a ratio): a 1 mm wall read back from its faces measures
/// 0.999999999999 mm, and that is no violation of "at least 1 mm".
const AT_LIMIT: f64 = 1e-6;

/// A derivation for a value that is a configured constant or a plain
/// arithmetic combination of analytic quantities (see `fdm.rs`'s
/// `constant_derivation` for the in-tree precedent of tagging it `Plane`
/// with the meaning in `method`).
pub(crate) fn analytic(method: impl Into<String>) -> Derivation {
    Derivation::Analytic {
        surface_type: SurfaceKind::Plane,
        method: method.into(),
    }
}

/// Analytic derivation on a named surface kind.
pub(crate) fn analytic_on(kind: SurfaceKind, method: impl Into<String>) -> Derivation {
    Derivation::Analytic {
        surface_type: kind,
        method: method.into(),
    }
}

/// One observed feature: its value, and for a pass its margin.
struct Observed {
    faces: Vec<FaceRef>,
    value: DfmValue,
    /// `None`: a violation.
    margin: Option<DfmValue>,
    at_least: bool,
}

pub(crate) struct RuleFold {
    rule: &'static str,
    provenance: RuleProvenance,
    sense: Sense,
    limit: DfmValue,
    observed: Vec<Observed>,
    refusals: Vec<Refusal>,
    nothing: &'static str,
}

impl RuleFold {
    /// `nothing` is what the report says when the part has no feature this
    /// rule judges, e.g. "no hole on this part".
    pub(crate) fn new(
        rule: &'static str,
        provenance: RuleProvenance,
        sense: Sense,
        limit: f64,
        limit_method: impl Into<String>,
        nothing: &'static str,
    ) -> Self {
        Self {
            rule,
            provenance,
            sense,
            limit: DfmValue::new(limit, analytic(limit_method)),
            observed: Vec::new(),
            refusals: Vec::new(),
            nothing,
        }
    }

    fn violates(&self, value: f64) -> bool {
        match self.sense {
            Sense::AtLeast => value < self.limit.value - AT_LIMIT,
            Sense::AtMost => value > self.limit.value + AT_LIMIT,
        }
    }

    /// Room left before the limit; a value at the limit has none.
    fn margin(&self, value: f64) -> f64 {
        let room = match self.sense {
            Sense::AtLeast => value - self.limit.value,
            Sense::AtMost => self.limit.value - value,
        };
        room.max(0.0)
    }

    /// Observe one feature with an EXACT measured value.
    pub(crate) fn observe(&mut self, faces: Vec<FaceRef>, value: f64, derivation: Derivation) {
        if !value.is_finite() {
            self.refuse(
                faces,
                UnverifiableReason::UnsoundPrecondition {
                    detail: format!("{}: measured value is not finite", self.rule),
                },
            );
            return;
        }
        let margin =
            (!self.violates(value)).then(|| DfmValue::new(self.margin(value), derivation.clone()));
        self.observed.push(Observed {
            faces,
            value: DfmValue::new(value, derivation),
            margin,
            at_least: false,
        });
    }

    /// Observe one feature as the analyzer measured it: exact, or known only
    /// within an enclosure.
    pub(crate) fn observe_value(&mut self, faces: Vec<FaceRef>, value: &DfmValue) {
        let Some(bound) = value.bound else {
            self.observe(faces, value.value, value.derivation.clone());
            return;
        };
        let (method, depth, converged) = match &value.derivation {
            Derivation::BoundedAnalytic {
                method,
                refinement_depth,
                converged,
            } => (method.clone(), *refinement_depth, *converged),
            Derivation::Analytic { method, .. } => (method.clone(), 0, false),
        };
        match Interval::enclosing(bound.lo, bound.hi) {
            Ok(range) => self.observe_enclosure(faces, range, &method, depth, converged),
            Err(e) => self.refuse(
                faces,
                UnverifiableReason::UnsoundPrecondition {
                    detail: format!("{}: the measured range is unusable ({e})", self.rule),
                },
            ),
        }
    }

    /// Observe one feature whose value is proven to lie in `range`.
    pub(crate) fn observe_enclosure(
        &mut self,
        faces: Vec<FaceRef>,
        range: Interval,
        method: &str,
        refinement_depth: usize,
        converged: bool,
    ) {
        let decide = match self.sense {
            Sense::AtLeast => Verdict::from_bounded_min,
            Sense::AtMost => Verdict::from_bounded_max,
        };
        match decide(
            range,
            self.limit.clone(),
            faces.clone(),
            method,
            refinement_depth,
            converged,
        ) {
            Verdict::Pass { margin } => {
                // The end nearest the limit is the one that decided.
                let value = match self.sense {
                    Sense::AtLeast => {
                        DfmValue::bounded_lower(&range, method, refinement_depth, converged)
                    }
                    Sense::AtMost => {
                        DfmValue::bounded_upper(&range, method, refinement_depth, converged)
                    }
                };
                self.observed.push(Observed {
                    faces,
                    value,
                    margin: Some(margin),
                    at_least: false,
                });
            }
            Verdict::Violation { measured, .. } => self.observed.push(Observed {
                faces,
                value: measured,
                margin: None,
                at_least: false,
            }),
            Verdict::Unverifiable { reason, .. } => self.refuse(faces, reason),
            // The bounded folds never answer this; nothing was decided.
            Verdict::NotApplicable { reason } => self.refuse(
                faces,
                UnverifiableReason::UnsoundPrecondition { detail: reason },
            ),
        }
    }

    /// Observe a feature whose value is only known as a LOWER bound: above a
    /// maximum it proves the violation, on or above a minimum it proves the
    /// pass; anything else is an honest refusal naming why.
    pub(crate) fn observe_lower_bound(
        &mut self,
        faces: Vec<FaceRef>,
        lower_bound: f64,
        derivation: Derivation,
        why_only_a_bound: &str,
    ) {
        let decided = lower_bound.is_finite()
            && match self.sense {
                Sense::AtMost => self.violates(lower_bound),
                Sense::AtLeast => !self.violates(lower_bound),
            };
        if decided {
            let margin = (self.sense == Sense::AtLeast)
                .then(|| DfmValue::new(self.margin(lower_bound), derivation.clone()));
            self.observed.push(Observed {
                faces,
                value: DfmValue::new(lower_bound, derivation),
                margin,
                at_least: true,
            });
        } else {
            self.refuse(
                faces,
                UnverifiableReason::UnsupportedTopology {
                    detail: format!(
                        "{}: only a lower bound {lower_bound:.6} is known ({why_only_a_bound}); \
                         it does not decide the limit {:.6}",
                        self.rule, self.limit.value
                    ),
                },
            );
        }
    }

    pub(crate) fn refuse(&mut self, faces: Vec<FaceRef>, reason: UnverifiableReason) {
        self.refusals.push(Refusal { faces, reason });
    }

    pub(crate) fn finish(self) -> RuleVerdict {
        let RuleFold {
            rule,
            provenance,
            sense,
            limit,
            mut observed,
            mut refusals,
            nothing,
        } = self;

        // Violations first, worst first; then passes, tightest first.
        observed.sort_by(|a, b| {
            let order = match (&a.margin, &b.margin) {
                (None, Some(_)) => std::cmp::Ordering::Less,
                (Some(_), None) => std::cmp::Ordering::Greater,
                (Some(x), Some(y)) => x.value.total_cmp(&y.value),
                (None, None) => match sense {
                    Sense::AtLeast => a.value.value.total_cmp(&b.value.value),
                    Sense::AtMost => b.value.value.total_cmp(&a.value.value),
                },
            };
            order.then_with(|| a.faces.cmp(&b.faces))
        });
        refusals.sort_by_key(|r| r.faces.iter().min().copied().unwrap_or(FaceRef::MAX));

        let faces_of = |lists: &mut dyn Iterator<Item = &Vec<FaceRef>>| -> Vec<FaceRef> {
            let set: BTreeSet<FaceRef> = lists.flatten().copied().collect();
            set.into_iter().collect()
        };
        let verdict = match (observed.first(), refusals.first()) {
            (Some(worst), _) if worst.margin.is_none() => Verdict::Violation {
                witnesses: faces_of(
                    &mut observed
                        .iter()
                        .filter(|o| o.margin.is_none())
                        .map(|o| &o.faces),
                ),
                measured: worst.value.clone(),
                limit: limit.clone(),
            },
            (_, Some(first)) => Verdict::Unverifiable {
                regions: faces_of(&mut refusals.iter().map(|r| &r.faces)),
                reason: first.reason.clone(),
            },
            (
                Some(Observed {
                    margin: Some(margin),
                    ..
                }),
                None,
            ) => Verdict::Pass {
                margin: margin.clone(),
            },
            _ => Verdict::NotApplicable {
                reason: nothing.to_string(),
            },
        };
        RuleVerdict {
            rule: rule.to_string(),
            verdict,
            provenance,
            features: observed
                .into_iter()
                .map(|o| {
                    let mut faces = o.faces;
                    faces.sort_unstable();
                    faces.dedup();
                    FeatureRow {
                        faces,
                        value: o.value.value,
                        limit: limit.value,
                        verdict: if o.margin.is_none() {
                            FeatureVerdict::Violation
                        } else {
                            FeatureVerdict::Pass
                        },
                        method: match o.value.derivation {
                            Derivation::Analytic { method, .. }
                            | Derivation::BoundedAnalytic { method, .. } => method,
                        },
                        bound: o.value.bound,
                        at_least: o.at_least,
                    }
                })
                .collect(),
            refused: refusals,
        }
    }
}

/// The verdict of a rule that counts offending places and allows none: the
/// count over the whole part decides, and each place is listed.
///
/// `offenders` are the places found; `refusals` whatever could not be
/// looked at. With neither, the rule really was checked everywhere and
/// passes with nothing to spare.
pub(crate) fn none_allowed(
    rule: &'static str,
    provenance: RuleProvenance,
    offenders: Vec<(Vec<FaceRef>, String)>,
    refusals: Vec<Refusal>,
    count_method: impl Into<String>,
    limit_method: impl Into<String>,
) -> RuleVerdict {
    let count_method = count_method.into();
    let mut fold = RuleFold::new(
        rule,
        provenance,
        Sense::AtMost,
        0.0,
        limit_method,
        "nothing to check on this part",
    );
    let faces: BTreeSet<FaceRef> = offenders.iter().flat_map(|(f, _)| f.clone()).collect();
    fold.observe(
        faces.into_iter().collect(),
        offenders.len() as f64,
        analytic(count_method),
    );
    fold.refusals = refusals;
    let mut verdict = fold.finish();
    verdict.features = offenders
        .into_iter()
        .map(|(mut faces, method)| {
            faces.sort_unstable();
            faces.dedup();
            FeatureRow {
                faces,
                value: 1.0,
                limit: 0.0,
                verdict: FeatureVerdict::Violation,
                method,
                bound: None,
                at_least: false,
            }
        })
        .collect();
    verdict
}

/// A verdict another pack's evaluator produced, re-issued under this
/// pack's rule id and provenance (the measurement is identical; only WHO
/// asks, and on whose authority, changes).
pub(crate) fn relabel(
    mut verdict: RuleVerdict,
    rule: &'static str,
    provenance: RuleProvenance,
) -> RuleVerdict {
    verdict.rule = rule.to_string();
    verdict.provenance = provenance;
    verdict
}

/// Every face of the solid (outer, inner and peer shells), or
/// [`DfmError::DanglingSolidRef`].
pub(crate) fn solid_face_ids(
    model: &BRepModel,
    solid_id: SolidId,
) -> Result<Vec<FaceId>, DfmError> {
    let solid = model
        .solids
        .get(solid_id)
        .ok_or(DfmError::DanglingSolidRef { solid: solid_id })?;
    let mut faces = Vec::new();
    for shell_id in solid.all_shells() {
        if let Some(shell) = model.shells.get(shell_id) {
            faces.extend(shell.faces.iter().copied());
        }
    }
    Ok(faces)
}

/// What the report says when a part has no wall a rule could measure.
pub(crate) const NO_WALL: &str = "no two faces of this part hold a wall between them";
/// ... and no hole.
pub(crate) const NO_HOLE: &str = "no hole on this part";

/// Fold every wall of [`pair_thickness_up_to`] into `fold`, both faces as
/// witnesses, and every wall or face that could not be settled as a refusal
/// unless its proven bound clears the limit.
///
/// A MINIMUM rule reads every wall. A MAXIMUM rule reads the part's general
/// thickness: sections, and tapers by their widest place; a web beside a
/// hole says nothing about the heaviest section.
pub(crate) fn fold_wall_pairs(fold: &mut RuleFold, outcome: &PairThicknessOutcome) {
    let thickest = fold.sense == Sense::AtMost;
    for pair in &outcome.pairs {
        let faces = vec![pair.face_a, pair.face_b];
        match (thickest, pair.kind) {
            (true, PairKind::Web) => {}
            (true, PairKind::Taper) => fold_widest(fold, faces, pair.widest),
            _ => fold.observe_value(faces, &pair.thickness),
        }
    }
    for p in &outcome.possible {
        let faces = vec![p.face_a, p.face_b];
        match (thickest, p.kind) {
            (true, PairKind::Web) => {}
            (true, _) => fold_widest(fold, faces, p.widest),
            (false, _) => fold.observe_lower_bound(
                faces,
                p.at_least,
                analytic("proven least distance between the two faces"),
                &p.why,
            ),
        }
    }
    for u in &outcome.unverifiable {
        fold.refuse(vec![u.face], u.reason.clone());
    }
}

/// Refuse every round hollow face whose extent could not be read: a hole
/// rule cannot tell whether it is a hole.
pub(crate) fn refuse_unread(fold: &mut RuleFold, census: &HoleCensus) {
    for u in &census.unread {
        fold.refuse(
            u.faces.clone(),
            UnverifiableReason::UnsupportedTopology {
                detail: u.why.clone(),
            },
        );
    }
}

/// Two faces at an angle under a maximum-wall rule: their widest place is
/// known, but not whether the part is solid all the way across there, so
/// being over the limit is not proven either.
fn fold_widest(fold: &mut RuleFold, faces: Vec<FaceRef>, widest: Option<f64>) {
    let method = "widest place between two faces at an angle";
    match widest {
        Some(w) if w.is_finite() && w <= fold.limit.value => {
            fold.observe(faces, w, analytic(method))
        }
        _ => fold.refuse(
            faces,
            UnverifiableReason::UnsupportedTopology {
                detail: format!(
                    "{}: these two faces stand at an angle, up to {:.3} apart; how thick the \
                     part is between them is not settled",
                    fold.rule,
                    widest.unwrap_or(f64::INFINITY)
                ),
            },
        ),
    }
}

/// Wall pairs of the whole solid, listing webs up to twice `limit`.
pub(crate) fn solid_wall_pairs(
    model: &BRepModel,
    faces: &[FaceId],
    limit: f64,
) -> Result<PairThicknessOutcome, DfmError> {
    pair_thickness_up_to(
        faces,
        &model.faces,
        &model.loops,
        &model.edges,
        &model.curves,
        &model.surfaces,
        2.0 * limit,
    )
}

/// Normalize caller-supplied directions; a zero / non-finite one is
/// malformed input.
pub(crate) fn unit_directions(dirs: &[[f64; 3]], what: &str) -> Result<Vec<[f64; 3]>, DfmError> {
    dirs.iter().map(|d| unit_direction(*d, what)).collect()
}

pub(crate) fn unit_direction(d: [f64; 3], what: &str) -> Result<[f64; 3], DfmError> {
    let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if n > 0.0 && n.is_finite() {
        Ok([d[0] / n, d[1] / n, d[2] / n])
    } else {
        Err(DfmError::InvalidParams {
            detail: format!("{what} {d:?} is not a usable direction"),
        })
    }
}

/// Angle between two unit vectors, degrees, accurate near 0 (atan2 of
/// |a×b| and a·b, never acos).
pub(crate) fn angle_deg(a: [f64; 3], b: [f64; 3]) -> f64 {
    let c = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let s = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
    let d = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    s.atan2(d).to_degrees()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prov() -> RuleProvenance {
        RuleProvenance::ShopPractice {
            note: "test".to_string(),
        }
    }

    #[test]
    fn at_least_violation_reports_worst_and_all_witnesses() {
        let mut f = RuleFold::new("t.min", prov(), Sense::AtLeast, 1.5, "limit", "none");
        f.observe(vec![4, 2], 1.0, analytic("a"));
        f.observe(vec![9], 0.5, analytic("b"));
        f.observe(vec![1], 3.0, analytic("c"));
        match f.finish().verdict {
            Verdict::Violation {
                witnesses,
                measured,
                limit,
            } => {
                assert_eq!(witnesses, vec![2, 4, 9]);
                assert_eq!(measured.value, 0.5);
                assert_eq!(limit.value, 1.5);
            }
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn at_most_pass_reports_smallest_margin_and_ties_pass() {
        let mut f = RuleFold::new("t.max", prov(), Sense::AtMost, 10.0, "limit", "none");
        f.observe(vec![1], 4.0, analytic("a"));
        f.observe(vec![2], 10.0, analytic("tie"));
        match f.finish().verdict {
            Verdict::Pass { margin } => assert_eq!(margin.value, 0.0),
            o => panic!("{o:?}"),
        }
    }

    /// The last digits lost when a wall is read back from its faces do not
    /// make a wall of exactly the limit too thin, or too thick. A hundredth
    /// of a micron the wrong side still does.
    #[test]
    fn f2_a_wall_of_exactly_the_limit_is_no_violation() {
        for (sense, wrong) in [(Sense::AtLeast, -1.0), (Sense::AtMost, 1.0)] {
            for (off, violates) in [(1.7e-9, false), (1e-5, true)] {
                let mut f = RuleFold::new("t.wall", prov(), sense, 1.0, "limit", "none");
                f.observe(vec![1], 1.0 + wrong * off, analytic("a"));
                match f.finish().verdict {
                    Verdict::Pass { margin } if !violates => assert_eq!(margin.value, 0.0),
                    Verdict::Violation { .. } if violates => {}
                    o => panic!("{sense:?} {off}: {o:?}"),
                }
            }
        }
    }

    #[test]
    fn a_lower_bound_under_the_max_refuses_never_passes() {
        let mut f = RuleFold::new("t.max", prov(), Sense::AtMost, 10.0, "limit", "none");
        f.observe_lower_bound(vec![3], 4.0, analytic("lb"), "split wall");
        assert!(matches!(f.finish().verdict, Verdict::Unverifiable { .. }));
        let mut g = RuleFold::new("t.max", prov(), Sense::AtMost, 10.0, "limit", "none");
        g.observe_lower_bound(vec![3], 12.0, analytic("lb"), "split wall");
        assert!(matches!(g.finish().verdict, Verdict::Violation { .. }));
    }

    #[test]
    fn violation_dominates_but_keeps_the_refusal_and_empty_is_not_applicable() {
        let mut f = RuleFold::new("t.min", prov(), Sense::AtLeast, 1.0, "limit", "none");
        f.refuse(
            vec![5],
            UnverifiableReason::UnsupportedTopology { detail: "x".into() },
        );
        f.observe(vec![6], 0.1, analytic("a"));
        let v = f.finish();
        assert!(matches!(v.verdict, Verdict::Violation { .. }));
        assert_eq!((v.features.len(), v.refused.len()), (1, 1));
        assert_eq!(v.refused[0].faces, vec![5]);
        let e = RuleFold::new("t.min", prov(), Sense::AtLeast, 1.0, "limit", "none");
        match e.finish().verdict {
            Verdict::NotApplicable { reason } => assert_eq!(reason, "none"),
            o => panic!("{o:?}"),
        }
    }

    fn bounded_pair(lo: f64, hi: f64) -> PairThicknessOutcome {
        let i = Interval::enclosing(lo, hi).unwrap_or_else(|e| panic!("{e:?}"));
        PairThicknessOutcome {
            pairs: vec![crate::dfm::analyzers::FacePair {
                face_a: 51,
                face_b: 55,
                thickness: DfmValue::bounded_lower(&i, "test enclosure", 3, true),
                kind: PairKind::Section,
                widest: None,
            }],
            possible: vec![],
            unverifiable: vec![],
        }
    }

    fn wall_verdict(sense: Sense, limit: f64, lo: f64, hi: f64) -> RuleVerdict {
        let mut f = RuleFold::new("t.wall", prov(), sense, limit, "limit", "none");
        fold_wall_pairs(&mut f, &bounded_pair(lo, hi));
        f.finish()
    }

    /// The enclosure of a real 3 mm wall was [0.4, 3.6]; its floor 0.4 was
    /// reported as a 0.4 mm wall.
    #[test]
    fn f2_a_straddling_wall_is_refused_with_its_interval() {
        for (sense, limit) in [(Sense::AtLeast, 0.8), (Sense::AtMost, 2.0)] {
            let v = wall_verdict(sense, limit, 0.4, 3.6);
            assert_eq!(v.refused.len(), 1);
            match v.verdict {
                Verdict::Unverifiable {
                    reason:
                        UnverifiableReason::BoundNotSeparating {
                            lo, hi, limit: l, ..
                        },
                    ..
                } => assert_eq!((lo, hi, l), (0.4, 3.6, limit)),
                o => panic!("{sense:?}: {o:?}"),
            }
        }
    }

    #[test]
    fn f2_a_bounded_wall_clear_of_the_limit_is_decided() {
        let verdict = |s, l, lo, hi| wall_verdict(s, l, lo, hi).verdict;
        assert!(matches!(
            verdict(Sense::AtLeast, 0.8, 1.0, 3.6),
            Verdict::Pass { .. }
        ));
        assert!(matches!(
            verdict(Sense::AtMost, 6.0, 1.0, 3.6),
            Verdict::Pass { .. }
        ));
        match verdict(Sense::AtLeast, 0.8, 0.4, 0.6) {
            Verdict::Violation { measured, .. } => assert_eq!(measured.value, 0.6, "at most"),
            o => panic!("{o:?}"),
        }
        match verdict(Sense::AtMost, 6.0, 7.0, 9.0) {
            Verdict::Violation { measured, .. } => assert_eq!(measured.value, 7.0, "at least"),
            o => panic!("{o:?}"),
        }
    }

    /// A place that may hold a wall is refused by name unless its proven
    /// floor clears the limit.
    #[test]
    fn f3_a_possible_wall_is_refused_unless_it_is_thick_enough_anyway() {
        for (at_least, refused) in [(0.3, 1), (0.9, 0)] {
            let mut walls = bounded_pair(5.0, 5.0);
            walls.possible.push(crate::dfm::analyzers::PossibleWall {
                face_a: 7,
                face_b: 9,
                at_least,
                kind: PairKind::Web,
                widest: None,
                why: "not settled".to_string(),
            });
            let mut f = RuleFold::new("t.wall", prov(), Sense::AtLeast, 0.8, "limit", "none");
            fold_wall_pairs(&mut f, &walls);
            let v = f.finish();
            assert_eq!(v.refused.len(), refused, "{v:?}");
            assert_eq!(matches!(v.verdict, Verdict::Pass { .. }), refused == 0);
        }
    }

    /// A place that breaks a "none allowed" rule is a row; the count decides,
    /// and what could not be looked at is not lost behind it.
    #[test]
    fn f5_none_allowed_lists_places_and_keeps_refusals() {
        let refusal = Refusal {
            faces: vec![9],
            reason: UnverifiableReason::UnsupportedTopology { detail: "x".into() },
        };
        let two = vec![(vec![3, 1], "a".to_string()), (vec![5], "b".to_string())];
        let v = none_allowed(
            "t.none",
            prov(),
            two,
            vec![refusal.clone()],
            "count",
            "zero",
        );
        match v.verdict {
            Verdict::Violation {
                witnesses,
                measured,
                ..
            } => {
                assert_eq!(witnesses, vec![1, 3, 5]);
                assert_eq!(measured.value, 2.0);
            }
            o => panic!("{o:?}"),
        }
        assert_eq!((v.features.len(), v.refused.len()), (2, 1));
        let open = none_allowed("t.none", prov(), vec![], vec![refusal], "count", "zero");
        assert!(matches!(open.verdict, Verdict::Unverifiable { .. }));
        let clean = none_allowed("t.none", prov(), vec![], vec![], "count", "zero");
        assert!(matches!(clean.verdict, Verdict::Pass { .. }));
        assert!(clean.features.is_empty());
    }
}

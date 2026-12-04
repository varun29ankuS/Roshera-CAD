//! The evaluator: every rule's check over the facts, each finding graded by
//! the rule's table and worded by its template. Deterministic: the same
//! rulebook and facts give the same verdicts, by the same ids, in the same
//! order (rules in rulebook order, each rule's findings in its check's).

use serde::{Deserialize, Serialize};

use super::checks::{check, Finding, SuggestedCall};
use super::facts::{family_of, Facts};
use super::rulebook::{
    placeholders, Family, Grade, GradeRow, Rule, RuleSource, RuleStatus, Rulebook,
};

/// One rule's judgement on one finding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    /// `"{rule}:{FNV-1a 64 hex of the finding's subject}"`: stable while the
    /// finding stands.
    pub id: String,
    pub rule: String,
    pub grade: Grade,
    /// The guidance, its placeholders filled.
    pub text: String,
    pub why: String,
    pub sources: Vec<RuleSource>,
    /// The rule is not yet approved.
    pub draft_rule: bool,
    pub elements: Vec<String>,
    /// The calls that resolve it.
    pub resolve_with: Vec<SuggestedCall>,
}

/// `template` with every `{name}` replaced from `values` (a name without a
/// value is left as written).
fn fill(template: &str, values: &std::collections::BTreeMap<String, String>) -> String {
    let mut out = template.to_string();
    for name in placeholders(template) {
        if let Some(v) = values.get(&name) {
            out = out.replace(&format!("{{{name}}}"), v);
        }
    }
    out
}

/// The verdict `rule` gives `finding` on `facts`.
pub(crate) fn verdict_of(rule: &Rule, facts: &Facts, finding: &Finding) -> Verdict {
    let template = rule
        .guidance
        .get(&finding.kind)
        .or_else(|| rule.guidance.get("default"))
        .cloned()
        .unwrap_or_else(|| rule.title.clone());
    let mut text = fill(&template, &finding.values);
    if let Some(reason) = &finding.reasoned {
        text = format!("{text} — your reason: {reason}");
    }
    let resolve_with = if finding.calls.is_empty() {
        rule.resolve_with
            .iter()
            .map(|t| SuggestedCall {
                tool: t.clone(),
                args: serde_json::json!({}),
            })
            .collect()
    } else {
        finding.calls.clone()
    };
    Verdict {
        id: format!(
            "{}:{}",
            rule.id,
            super::fnv1a64_hex(finding.subject.as_bytes())
        ),
        rule: rule.id.clone(),
        grade: grade_for(rule, facts, finding),
        text,
        why: rule.why.clone(),
        sources: finding
            .source_override
            .clone()
            .unwrap_or_else(|| rule.sources.clone()),
        draft_rule: rule.status == RuleStatus::Draft,
        elements: finding.elements.clone(),
        resolve_with,
    }
}

/// Every verdict of `book` on `facts`: the rules of `only_packs` (every rule
/// when `None`), in rulebook order.
pub fn evaluate(book: &Rulebook, facts: &Facts, only_packs: Option<&[&str]>) -> Vec<Verdict> {
    let mut out = Vec::new();
    for rule in &book.rules {
        if only_packs.is_some_and(|packs| !packs.contains(&rule.pack.as_str())) {
            continue;
        }
        let Some(run) = check(&rule.check) else {
            continue;
        };
        for finding in run(facts, &rule.params) {
            out.push(verdict_of(rule, facts, &finding));
        }
    }
    out
}

/// Does `row` match? Every key that is set must equal a KNOWN fact; an
/// unknown fact (`None`) never matches a set key.
fn row_matches(row: &GradeRow, facts: &Facts, family: Family, finding: &Finding) -> bool {
    let family_ok = row.family == Family::Any || row.family == family;
    let sheet_ok = row.has_sheet.is_none_or(|v| v == facts.sheet.has_sheet);
    let plan_ok = row.plan_confirmed.is_none_or(|v| v == facts.plan_confirmed);
    let finding_ok = row.finding.as_deref().is_none_or(|k| k == finding.kind);
    let lifecycle_ok = row
        .lifecycle
        .is_none_or(|v| facts.lifecycle.is_some_and(|known| known == v));
    let criticality_ok = row
        .criticality
        .is_none_or(|v| finding.criticality.is_some_and(|known| known == v));
    let profile_ok = row
        .profile
        .as_deref()
        .is_none_or(|v| facts.profile.as_deref().is_some_and(|known| known == v));
    family_ok && sheet_ok && plan_ok && finding_ok && lifecycle_ok && criticality_ok && profile_ok
}

/// The grade `rule` gives `finding` on `facts`: the first matching row's. A
/// reasoned finding (a recorded decision answers it) is always `inform`. A
/// validated rule always ends in an `any` row; a table without one (never
/// built by [`super::parse_rulebook`]) grades `inform`, the grade that holds
/// nothing up.
pub fn grade_for(rule: &Rule, facts: &Facts, finding: &Finding) -> Grade {
    if finding.reasoned.is_some() {
        return Grade::Inform;
    }
    let family = family_of(facts);
    rule.grades
        .iter()
        .find(|row| row_matches(row, facts, family, finding))
        .map(|row| row.grade)
        .unwrap_or(Grade::Inform)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guidance::facts::{Evidence, SheetInputs};
    use crate::guidance::rulebook::parse_rulebook;
    use std::collections::BTreeMap;

    fn book(grades: serde_json::Value, guidance: serde_json::Value) -> crate::guidance::Rulebook {
        let rule = serde_json::json!([{
            "id": "t.rule", "discipline": "reading", "pack": "test", "title": "t",
            "check": "reading_missing", "params": {}, "grades": grades,
            "guidance": guidance, "why": "Why.", "resolve_with": ["guidance_decide"],
            "evidence_required": [], "waivable": "no",
            "sources": [ { "provenance": { "kind": "shop_practice", "note": "n" } } ],
            "status": "draft"
        }]);
        parse_rulebook(&[("test", &rule.to_string())]).unwrap_or_else(|e| panic!("{e}"))
    }

    fn facts(has_sheet: bool) -> Facts {
        Facts {
            part: None,
            sheet: SheetInputs {
                has_sheet,
                ..SheetInputs::default()
            },
            evidence: Evidence::default(),
            plan_confirmed: false,
            lifecycle: None,
            profile: None,
        }
    }

    fn finding(subject: &str, reasoned: Option<&str>) -> Finding {
        Finding {
            kind: "default".to_string(),
            subject: subject.to_string(),
            values: BTreeMap::from([("missing".to_string(), "process".to_string())]),
            elements: vec!["e1".to_string()],
            calls: Vec::new(),
            reasoned: reasoned.map(str::to_string),
            source_override: None,
            criticality: None,
        }
    }

    /// The first row whose keys all match gives the grade, even when a later
    /// row would match too.
    #[test]
    fn the_first_matching_grade_row_wins() {
        let b = book(
            serde_json::json!([
                { "has_sheet": true, "grade": "reason" },
                { "has_sheet": true, "grade": "stop" },
                { "grade": "inform" }
            ]),
            serde_json::json!({ "default": "Missing: {missing}." }),
        );
        let r = &b.rules[0];
        assert_eq!(
            grade_for(r, &facts(true), &finding("s", None)),
            Grade::Reason
        );
        assert_eq!(
            grade_for(r, &facts(false), &finding("s", None)),
            Grade::Inform
        );
    }

    /// A finding a recorded decision answers is inform, and its sentence
    /// quotes the reason.
    #[test]
    fn a_reasoned_finding_is_inform_and_quotes_the_reason() {
        let b = book(
            serde_json::json!([{ "grade": "stop" }]),
            serde_json::json!({ "default": "Missing: {missing}." }),
        );
        let v = verdict_of(
            &b.rules[0],
            &facts(true),
            &finding("s", Some("seats on the fixture plate in op 1")),
        );
        assert_eq!(v.grade, Grade::Inform);
        assert_eq!(
            v.text,
            "Missing: process. — your reason: seats on the fixture plate in op 1"
        );
        assert!(v.draft_rule);
        assert_eq!(v.elements, vec!["e1".to_string()]);
        assert_eq!(
            v.resolve_with.len(),
            1,
            "the rule's tools when the finding names none"
        );
    }

    /// One subject gives one id, every time; another subject another id.
    #[test]
    fn verdict_ids_are_stable_for_the_same_subject() {
        let b = book(
            serde_json::json!([{ "grade": "nudge" }]),
            serde_json::json!({ "default": "Missing: {missing}." }),
        );
        let r = &b.rules[0];
        let a1 = verdict_of(r, &facts(true), &finding("unseen", None));
        let a2 = verdict_of(r, &facts(false), &finding("unseen", None));
        let b1 = verdict_of(r, &facts(true), &finding("inside", None));
        assert_eq!(a1.id, a2.id);
        assert_ne!(a1.id, b1.id);
        assert!(a1.id.starts_with("t.rule:") && a1.id.len() == "t.rule:".len() + 16);
    }
}

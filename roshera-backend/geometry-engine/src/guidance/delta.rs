//! What a step did to the verdicts, and what to do next.
//!
//! [`verdict_delta`] tells verdicts opened, closed and regraded apart by id;
//! [`escalations`] names the ones a step opened at, or raised to, `ask` or
//! `stop`; [`next_actions`] ranks the calls the open verdicts and the sheet's
//! issues propose, at most [`MAX_NEXT`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::evaluate::Verdict;
use super::rulebook::Grade;

/// A verdict whose grade a step changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Regrade {
    pub id: String,
    pub from: Grade,
    pub to: Grade,
}

/// What a step did to the verdicts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VerdictDelta {
    /// In the after reading, not the before one.
    pub opened: Vec<Verdict>,
    /// Ids in the before reading, not the after one.
    pub closed: Vec<String>,
    /// In both, with a different grade.
    pub regraded: Vec<Regrade>,
}

impl VerdictDelta {
    /// Nothing opened, closed or regraded.
    pub fn is_empty(&self) -> bool {
        self.opened.is_empty() && self.closed.is_empty() && self.regraded.is_empty()
    }
}

/// The change from `before` to `after`, verdicts told apart by id.
pub fn verdict_delta(before: &[Verdict], after: &[Verdict]) -> VerdictDelta {
    let was: BTreeMap<&str, Grade> = before.iter().map(|v| (v.id.as_str(), v.grade)).collect();
    let now: BTreeSet<&str> = after.iter().map(|v| v.id.as_str()).collect();
    let mut delta = VerdictDelta::default();
    for v in after {
        match was.get(v.id.as_str()) {
            None => delta.opened.push(v.clone()),
            Some(&from) if from != v.grade => delta.regraded.push(Regrade {
                id: v.id.clone(),
                from,
                to: v.grade,
            }),
            Some(_) => {}
        }
    }
    delta.closed = before
        .iter()
        .filter(|v| !now.contains(v.id.as_str()))
        .map(|v| v.id.clone())
        .collect();
    delta
}

/// The ids a step opened at, or raised to, `ask` or `stop`: what the answer's
/// warning names.
pub fn escalations(d: &VerdictDelta) -> Vec<String> {
    let mut out: Vec<String> = d
        .opened
        .iter()
        .filter(|v| v.grade >= Grade::Ask)
        .map(|v| v.id.clone())
        .collect();
    out.extend(
        d.regraded
            .iter()
            .filter(|r| r.to >= Grade::Ask && r.to > r.from)
            .map(|r| r.id.clone()),
    );
    out
}

/// A sheet issue as the next actions read it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueRef {
    pub id: String,
    pub kind: String,
    /// `error`, `warning` or `info`.
    pub severity: String,
    /// The tools that fix its kind.
    pub fix_tools: Vec<String>,
    pub elements: Vec<String>,
    /// The space it is in (`view:FRONT/band:top`).
    #[serde(default)]
    pub space: Option<String>,
    /// The view it is in.
    #[serde(default)]
    pub view: Option<String>,
    /// What it names that is only text on the sheet.
    #[serde(default)]
    pub texts: Vec<String>,
    /// The finding in words, measured value against its tolerance.
    #[serde(default)]
    pub message: String,
}

impl IssueRef {
    /// A composition issue as the rulebook reads it, with the tools that fix
    /// its kind (the drawing ontology's, which the caller holds).
    pub fn of(issue: &crate::drawing::Issue, fix_tools: Vec<String>) -> Self {
        let severity = serde_json::to_value(issue.severity)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "warning".to_string());
        IssueRef {
            id: issue.id.clone(),
            kind: issue.kind.clone(),
            severity,
            fix_tools,
            elements: issue.elements.clone(),
            space: issue.space.clone(),
            view: issue.view.clone(),
            texts: issue.texts.clone(),
            message: issue.message.clone(),
        }
    }
}

/// One proposed next call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NextAction {
    pub tool: String,
    pub args: serde_json::Value,
    /// Why: the verdict's sentence, or the issue's kind.
    pub why: String,
    /// The verdict or issue id that proposes it.
    pub from: String,
}

/// The most next actions an answer lists.
pub const MAX_NEXT: usize = 5;

fn grade_rank(g: Grade) -> u8 {
    match g {
        Grade::Stop => 6,
        Grade::Ask => 5,
        Grade::Reason => 4,
        Grade::Nudge => 3,
        Grade::Inform => 1,
    }
}

fn severity_rank(s: &str) -> u8 {
    match s {
        "error" => 4,
        "warning" => 3,
        _ => 1,
    }
}

/// The next best calls: every open verdict's resolving calls and one call
/// per fix tool of every issue, ranked stop > ask > reason = error >
/// nudge = warning (inform and info are never listed), verdicts before
/// issues on a tie, then by id; each `(tool, args)` once; at most
/// [`MAX_NEXT`]. An issue of a kind a built-in rule wraps (`issue_kind`) is
/// left out: the rule's verdict proposes the same tools with its source and
/// grade, so the issue is never listed beside it.
pub fn next_actions(verdicts: &[Verdict], issues: &[IssueRef]) -> Vec<NextAction> {
    next_actions_superseding(verdicts, issues, wrapped_issue_kinds())
}

/// The issue kinds the built-in rulebook's `issue_kind` rules wrap (none
/// when the rulebook does not validate: then no verdict carries them, and
/// the issues themselves are listed).
pub fn wrapped_issue_kinds() -> &'static BTreeSet<String> {
    static KINDS: std::sync::OnceLock<BTreeSet<String>> = std::sync::OnceLock::new();
    KINDS.get_or_init(|| match super::rulebook::builtin() {
        Ok(book) => super::checks::wrapped::wrapped_kinds(book),
        Err(_) => BTreeSet::new(),
    })
}

/// [`next_actions`], leaving out the issues whose kind is in `superseded`.
pub fn next_actions_superseding(
    verdicts: &[Verdict],
    issues: &[IssueRef],
    superseded: &BTreeSet<String>,
) -> Vec<NextAction> {
    // (rank, source order: 0 verdict / 1 issue, id, action)
    let mut candidates: Vec<(u8, u8, String, NextAction)> = Vec::new();
    for v in verdicts {
        let rank = grade_rank(v.grade);
        if rank < 3 {
            continue;
        }
        for c in &v.resolve_with {
            candidates.push((
                rank,
                0,
                v.id.clone(),
                NextAction {
                    tool: c.tool.clone(),
                    args: c.args.clone(),
                    why: v.text.clone(),
                    from: v.id.clone(),
                },
            ));
        }
    }
    for i in issues {
        if superseded.contains(&i.kind) {
            continue;
        }
        let rank = severity_rank(&i.severity);
        if rank < 3 {
            continue;
        }
        for t in &i.fix_tools {
            candidates.push((
                rank,
                1,
                i.id.clone(),
                NextAction {
                    tool: t.clone(),
                    args: serde_json::json!({}),
                    why: i.kind.clone(),
                    from: i.id.clone(),
                },
            ));
        }
    }
    // Stable: the calls of one verdict keep their order.
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut out = Vec::new();
    for (_, _, _, a) in candidates {
        if !seen.insert((a.tool.clone(), a.args.to_string())) {
            continue;
        }
        out.push(a);
        if out.len() == MAX_NEXT {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guidance::checks::SuggestedCall;

    fn verdict(id: &str, grade: Grade, calls: &[(&str, serde_json::Value)]) -> Verdict {
        Verdict {
            id: id.to_string(),
            rule: id.split(':').next().unwrap_or(id).to_string(),
            grade,
            text: format!("text of {id}"),
            why: String::new(),
            sources: Vec::new(),
            draft_rule: false,
            elements: Vec::new(),
            resolve_with: calls
                .iter()
                .map(|(t, a)| SuggestedCall {
                    tool: t.to_string(),
                    args: a.clone(),
                })
                .collect(),
        }
    }

    fn issue(id: &str, severity: &str, tools: &[&str]) -> IssueRef {
        IssueRef {
            id: id.to_string(),
            kind: format!("kind_{id}"),
            severity: severity.to_string(),
            fix_tools: tools.iter().map(|t| t.to_string()).collect(),
            elements: Vec::new(),
            space: None,
            view: None,
            texts: Vec::new(),
            message: String::new(),
        }
    }

    /// Opened, closed and regraded are told apart by id.
    #[test]
    fn the_delta_tells_opened_closed_and_regraded_apart() {
        let before = vec![
            verdict("r:1", Grade::Nudge, &[]),
            verdict("r:2", Grade::Nudge, &[]),
            verdict("r:3", Grade::Inform, &[]),
        ];
        let after = vec![
            verdict("r:2", Grade::Nudge, &[]),
            verdict("r:3", Grade::Nudge, &[]),
            verdict("r:4", Grade::Inform, &[]),
        ];
        let d = verdict_delta(&before, &after);
        assert_eq!(
            d.opened.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
            vec!["r:4"]
        );
        assert_eq!(d.closed, vec!["r:1".to_string()]);
        assert_eq!(
            d.regraded,
            vec![Regrade {
                id: "r:3".to_string(),
                from: Grade::Inform,
                to: Grade::Nudge
            }]
        );
        assert!(verdict_delta(&after, &after).is_empty());
    }

    /// A verdict opened at ask or stop, or raised to it, is an escalation; one
    /// lowered from stop to ask is not.
    #[test]
    fn an_ask_or_stop_opened_or_raised_is_an_escalation() {
        let before = vec![
            verdict("r:raised", Grade::Nudge, &[]),
            verdict("r:lowered", Grade::Stop, &[]),
        ];
        let after = vec![
            verdict("r:raised", Grade::Ask, &[]),
            verdict("r:lowered", Grade::Ask, &[]),
            verdict("r:new", Grade::Stop, &[]),
            verdict("r:mild", Grade::Nudge, &[]),
        ];
        let mut e = escalations(&verdict_delta(&before, &after));
        e.sort();
        assert_eq!(e, vec!["r:new".to_string(), "r:raised".to_string()]);
    }

    /// Eight sources of calls give five, ranked by grade, verdicts before
    /// issues on a tie, then by id.
    #[test]
    fn next_actions_rank_by_grade_then_verdicts_first_and_stop_at_five() {
        let verdicts = vec![
            verdict("n:b", Grade::Nudge, &[("t_nudge_b", serde_json::json!({}))]),
            verdict("s:a", Grade::Stop, &[("t_stop", serde_json::json!({}))]),
            verdict("r:a", Grade::Reason, &[("t_reason", serde_json::json!({}))]),
            verdict("n:a", Grade::Nudge, &[("t_nudge_a", serde_json::json!({}))]),
            verdict("i:a", Grade::Inform, &[("t_inform", serde_json::json!({}))]),
        ];
        let issues = vec![
            issue("e1", "error", &["t_error"]),
            issue("w1", "warning", &["t_warning"]),
            issue("x1", "info", &["t_info"]),
        ];
        let next = next_actions(&verdicts, &issues);
        let tools: Vec<&str> = next.iter().map(|a| a.tool.as_str()).collect();
        assert_eq!(
            tools,
            vec!["t_stop", "t_reason", "t_error", "t_nudge_a", "t_nudge_b"]
        );
        assert_eq!(next[0].from, "s:a");
        assert_eq!(next[2].why, "kind_e1");
    }

    /// Inform verdicts and info issues are never listed.
    #[test]
    fn inform_and_info_never_become_next_actions() {
        let next = next_actions(
            &[verdict(
                "i:a",
                Grade::Inform,
                &[("t", serde_json::json!({}))],
            )],
            &[issue("x", "info", &["u"])],
        );
        assert!(next.is_empty(), "{next:?}");
    }

    /// One call proposed by two sources is listed once; the same tool with
    /// other arguments is another call.
    #[test]
    fn two_sources_proposing_the_same_call_list_it_once() {
        let next = next_actions(
            &[
                verdict("n:a", Grade::Nudge, &[("t", serde_json::json!({"x": 1}))]),
                verdict("n:b", Grade::Nudge, &[("t", serde_json::json!({"x": 1}))]),
                verdict("n:c", Grade::Nudge, &[("t", serde_json::json!({"x": 2}))]),
            ],
            &[issue("w", "warning", &["t"])],
        );
        let calls: Vec<String> = next
            .iter()
            .map(|a| format!("{} {}", a.tool, a.args))
            .collect();
        assert_eq!(
            calls,
            vec![
                "t {\"x\":1}".to_string(),
                "t {\"x\":2}".to_string(),
                "t {}".to_string()
            ]
        );
    }
}

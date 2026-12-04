//! The kernel's existing checks as rule findings (plan Task 4b; the records
//! are `Roshera-vault/standards/catalogue/existing-checks.md`, batch 1):
//!
//! * `issue_kind { kinds }`: the sheet's composition issues of those kinds,
//!   one finding per distinct element set, its kind the worst severity among
//!   the issues merged into it -- so two checks reporting one defect give
//!   one verdict;
//! * `certificate_flag { flag }`: `sound` (one finding per unsound fact, its
//!   kind the certificate's reason code), `complete`, `waived`,
//!   `unprovenanced`;
//! * `dfm_rule { rule_id }`: the decided process pack's verdicts of that one
//!   rule id (`violation` or `unverifiable`).
//!
//! [`NOT_YET`] lists the issue kinds no rule wraps, each with its reason.

use std::collections::{BTreeMap, BTreeSet};

use super::dfm::{decided_process, verdict_finding};
use super::{Finding, SuggestedCall};
use crate::guidance::delta::IssueRef;
use crate::guidance::facts::{DfmReading, Facts};
use crate::guidance::rulebook::Rulebook;

/// Issue kinds the kernel reports that no rule wraps yet, and why.
pub const NOT_YET: &[(&str, &str)] = &[
    (
        "redundant_dimension",
        "its rule, draft.dim.stated_twice, lands in phase 2 together with the policy's \
         dimension_once, never both at once (spec 12a)",
    ),
    (
        "iso_orientation_mismatch",
        "a renderer defect (two cameras for one isometric), not something the sheet's \
         author can fix: it belongs in the kernel's own test gate",
    ),
];

/// The issue kinds `book`'s `issue_kind` rules wrap.
pub fn wrapped_kinds(book: &Rulebook) -> BTreeSet<String> {
    book.rules
        .iter()
        .filter(|r| r.check == "issue_kind")
        .flat_map(|r| kinds_of(&r.params))
        .collect()
}

fn kinds_of(params: &serde_json::Value) -> Vec<String> {
    params
        .get("kinds")
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|k| k.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn severity_rank(s: &str) -> u8 {
    match s {
        "error" => 2,
        "warning" => 1,
        _ => 0,
    }
}

/// `issue_kind`: one finding per distinct element set among the issues of
/// `params.kinds` (an issue naming no element is grouped by its space).
pub fn issue_kind(facts: &Facts, params: &serde_json::Value) -> Vec<Finding> {
    let kinds = kinds_of(params);
    let mut groups: BTreeMap<String, Vec<&IssueRef>> = BTreeMap::new();
    for i in facts
        .sheet
        .issues
        .iter()
        .filter(|i| kinds.iter().any(|k| k == &i.kind))
    {
        let mut els: Vec<&str> = i.elements.iter().map(String::as_str).collect();
        els.sort_unstable();
        els.dedup();
        let key = if els.is_empty() {
            format!("space:{}", i.space.as_deref().unwrap_or(&i.kind))
        } else {
            els.join(",")
        };
        groups.entry(key).or_default().push(i);
    }
    groups
        .into_iter()
        .map(|(key, members)| {
            let worst = members
                .iter()
                .map(|i| i.severity.as_str())
                .max_by_key(|s| severity_rank(s))
                .unwrap_or("warning")
                .to_string();
            let mut fired: Vec<&str> = Vec::new();
            let mut elements: Vec<String> = Vec::new();
            let mut texts: Vec<String> = Vec::new();
            let mut messages: Vec<&str> = Vec::new();
            let mut calls: Vec<SuggestedCall> = Vec::new();
            for i in &members {
                if !fired.contains(&i.kind.as_str()) {
                    fired.push(i.kind.as_str());
                }
                for e in &i.elements {
                    if !elements.contains(e) {
                        elements.push(e.clone());
                    }
                }
                for t in &i.texts {
                    if !texts.contains(t) {
                        texts.push(t.clone());
                    }
                }
                if !messages.contains(&i.message.as_str()) {
                    messages.push(i.message.as_str());
                }
                for t in &i.fix_tools {
                    if !calls.iter().any(|c| &c.tool == t) {
                        calls.push(SuggestedCall {
                            tool: t.clone(),
                            args: serde_json::json!({}),
                        });
                    }
                }
            }
            let first = members[0];
            Finding {
                kind: worst.clone(),
                subject: key,
                values: BTreeMap::from([
                    ("id".to_string(), first.id.clone()),
                    ("kind".to_string(), fired.join(", ")),
                    ("severity".to_string(), worst),
                    (
                        "space".to_string(),
                        first
                            .space
                            .clone()
                            .unwrap_or_else(|| "the sheet".to_string()),
                    ),
                    (
                        "view".to_string(),
                        first
                            .view
                            .clone()
                            .unwrap_or_else(|| "the sheet".to_string()),
                    ),
                    ("elements".to_string(), elements.join(", ")),
                    ("texts".to_string(), texts.join(", ")),
                    ("message".to_string(), messages.join("; ")),
                ]),
                elements,
                calls,
                reasoned: None,
                source_override: None,
                criticality: None,
            }
        })
        .collect()
}

fn value_text(v: Option<f64>) -> String {
    match v {
        Some(x) => {
            let s = format!("{x:.3}");
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        }
        None => "nothing".to_string(),
    }
}

fn flag_finding(kind: &str, subject: String, values: &[(&str, String)]) -> Finding {
    Finding {
        kind: kind.to_string(),
        subject,
        values: values
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
        elements: Vec::new(),
        calls: Vec::new(),
        reasoned: None,
        source_override: None,
        criticality: None,
    }
}

/// `certificate_flag`: what the sheet's certificate says against `flag`.
/// No certificate, no finding: nothing was read.
pub fn certificate_flag(facts: &Facts, params: &serde_json::Value) -> Vec<Finding> {
    let Some(cert) = &facts.sheet.certificate else {
        return Vec::new();
    };
    match params.get("flag").and_then(serde_json::Value::as_str) {
        Some("sound") => {
            let n = cert.unsound.len().to_string();
            let mut seen: BTreeMap<String, usize> = BTreeMap::new();
            cert.unsound
                .iter()
                .map(|u| {
                    let base = format!(
                        "sound|{}|{}|{}",
                        u.code,
                        u.view.as_deref().unwrap_or(""),
                        u.label
                    );
                    let k = seen.entry(base.clone()).or_insert(0);
                    *k += 1;
                    let subject = if *k == 1 { base } else { format!("{base}#{k}") };
                    let mut f = flag_finding(
                        &u.code,
                        subject,
                        &[
                            ("verdict", u.verdict.clone()),
                            ("code", u.code.clone()),
                            ("label", u.label.clone()),
                            (
                                "view",
                                u.view.clone().unwrap_or_else(|| "the sheet".to_string()),
                            ),
                            ("sheet_value", value_text(u.sheet_value)),
                            ("measured", value_text(u.measured)),
                            ("unit", u.unit.clone()),
                            (
                                "detail",
                                if u.detail.is_empty() {
                                    "the certificate gives no further detail".to_string()
                                } else {
                                    u.detail.clone()
                                },
                            ),
                            ("n", n.clone()),
                        ],
                    );
                    f.elements = vec![u.label.clone()];
                    f
                })
                .collect()
        }
        Some("complete") if !cert.complete && cert.not_dimensioned > 0 => vec![flag_finding(
            "default",
            "complete".to_string(),
            &[
                ("n", cert.not_dimensioned.to_string()),
                ("detail", cert.omission_summary.join("; ")),
            ],
        )],
        Some("waived") if cert.waived > 0 => vec![flag_finding(
            "default",
            "waived".to_string(),
            &[
                ("n", cert.waived.to_string()),
                ("detail", cert.waived_detail.join("; ")),
            ],
        )],
        Some("unprovenanced") if cert.unprovenanced > 0 => vec![flag_finding(
            "default",
            "unprovenanced".to_string(),
            &[("n", cert.unprovenanced.to_string())],
        )],
        _ => Vec::new(),
    }
}

/// The process tag a pack rule id belongs to (`cnc.min_wall` -> `cnc_3_axis`).
fn process_of(rule_id: &str) -> Option<&'static str> {
    match rule_id.split('.').next()? {
        "cnc" => Some("cnc_3_axis"),
        "turn" => Some("cnc_turning"),
        "sheet" => Some("sheet_metal"),
        "cast" => Some("casting"),
        "fdm" => Some("fdm"),
        "mold" => Some("injection_molding"),
        _ => None,
    }
}

/// `dfm_rule`: the decided process pack's verdicts of `params.rule_id` that
/// are not a pass (`violation`, `unverifiable`), each with its rule's own
/// provenance. When the pack could not run at all, one `unverifiable`
/// finding for each rule of that pack. No process decided: nothing.
pub fn dfm_rule(facts: &Facts, params: &serde_json::Value) -> Vec<Finding> {
    let Some(part) = &facts.part else {
        return Vec::new();
    };
    let Some(rule_id) = params.get("rule_id").and_then(serde_json::Value::as_str) else {
        return Vec::new();
    };
    let process = decided_process(facts);
    match &part.dfm {
        None => Vec::new(),
        Some(DfmReading::Unverifiable(why)) => {
            if process_of(rule_id) != Some(process.as_str()) {
                return Vec::new();
            }
            vec![flag_finding(
                "unverifiable",
                format!("{rule_id}|pack"),
                &[
                    ("rule", rule_id.to_string()),
                    ("process", process.clone()),
                    ("faces", "none".to_string()),
                    ("n", "0".to_string()),
                    ("reason", why.clone()),
                    ("message", why.clone()),
                ],
            )]
        }
        Some(DfmReading::Verdicts(verdicts)) => verdicts
            .iter()
            .filter(|v| v.rule == rule_id)
            .filter_map(|v| verdict_finding(v, &process, part.solid))
            .collect(),
    }
}

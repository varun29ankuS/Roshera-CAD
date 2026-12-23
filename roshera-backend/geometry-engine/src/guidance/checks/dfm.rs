//! The process check: what the DFM pack of the decided process found. It
//! reads `PartFacts::dfm` only -- the pack ran when the facts were read for
//! that process (`guidance::part::part_facts_with_process`), and a cache of
//! facts is keyed on the process too, so a sheet edit never runs it.
//!
//! No process decided (`dfm: None`) is no finding: `reading_missing` already
//! asks for the process.

use std::collections::BTreeMap;

use super::{Finding, SuggestedCall};
use crate::dfm::{RuleVerdict, Verdict};
use crate::guidance::facts::{DecisionTopic, DfmReading, Facts};
use crate::guidance::rulebook::RuleSource;

/// The decided process, as the latest Process decision states it.
pub(crate) fn decided_process(facts: &Facts) -> String {
    facts
        .evidence
        .latest(DecisionTopic::Process)
        .and_then(|d| d.value.as_str().map(str::to_string))
        .unwrap_or_else(|| "decided process".to_string())
}

fn round_value(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s == "-0" {
        "0".to_string()
    } else {
        s
    }
}

fn faces_text(faces: &[u32]) -> String {
    let shown: Vec<String> = faces.iter().take(8).map(u32::to_string).collect();
    if faces.len() > 8 {
        format!("{} and {} more", shown.join(", "), faces.len() - 8)
    } else {
        shown.join(", ")
    }
}

/// One finding of a pack verdict that is not a pass: `default` for a proven
/// violation (`measured`, `limit`), `unverifiable` for a rule that could not
/// decide (`reason`). Its source is the rule's own provenance.
pub(crate) fn verdict_finding(v: &RuleVerdict, process: &str, part_id: u32) -> Option<Finding> {
    let (kind, faces, mut values) = match &v.verdict {
        Verdict::Pass { .. } | Verdict::NotApplicable { .. } => return None,
        Verdict::Violation {
            witnesses,
            measured,
            limit,
        } => (
            "violation",
            witnesses.clone(),
            BTreeMap::from([
                ("measured".to_string(), round_value(measured.value)),
                ("limit".to_string(), round_value(limit.value)),
                (
                    "message".to_string(),
                    format!(
                        "measured {} against a limit of {}{}",
                        round_value(measured.value),
                        round_value(limit.value),
                        match v.refused.len() {
                            0 => String::new(),
                            n => format!(", and {n} more could not be judged"),
                        }
                    ),
                ),
            ]),
        ),
        Verdict::Unverifiable { regions, reason } => {
            let why = serde_json::to_value(reason)
                .ok()
                .and_then(|r| r.get("kind").and_then(|k| k.as_str()).map(str::to_string))
                .unwrap_or_else(|| "unverifiable".to_string())
                .replace('_', " ");
            (
                "unverifiable",
                regions.clone(),
                BTreeMap::from([
                    ("reason".to_string(), why.clone()),
                    ("message".to_string(), format!("cannot decide: {why}")),
                ]),
            )
        }
    };
    values.insert("rule".to_string(), v.rule.clone());
    values.insert("process".to_string(), process.to_string());
    values.insert("faces".to_string(), faces_text(&faces));
    values.insert("n".to_string(), faces.len().to_string());
    Some(Finding {
        kind: kind.to_string(),
        subject: format!("{}|{}", v.rule, faces_text(&faces)),
        values,
        elements: faces.iter().map(|f| format!("face {f}")).collect(),
        calls: vec![SuggestedCall {
            tool: "blackboard_add_entry".to_string(),
            args: serde_json::json!({ "part_id": part_id }),
        }],
        reasoned: None,
        source_override: Some(vec![RuleSource {
            provenance: v.provenance.clone(),
            equivalent: None,
            edition_check_pending: false,
        }]),
        criticality: None,
    })
}

/// `dfm_pack`: one finding per pack verdict that is not a pass (`default`
/// for a violation, worded "{rule}: {message}"), or one `unverifiable`
/// finding when the pack could not run at all.
pub fn dfm_pack(facts: &Facts, _params: &serde_json::Value) -> Vec<Finding> {
    let Some(part) = &facts.part else {
        return Vec::new();
    };
    let process = decided_process(facts);
    match &part.dfm {
        None => Vec::new(),
        Some(DfmReading::Unverifiable(why)) => vec![Finding {
            kind: "unverifiable".to_string(),
            subject: format!("pack|{process}"),
            values: BTreeMap::from([
                ("process".to_string(), process.clone()),
                ("message".to_string(), why.clone()),
                ("rule".to_string(), process.clone()),
                ("faces".to_string(), String::new()),
                ("n".to_string(), "0".to_string()),
            ]),
            elements: Vec::new(),
            calls: Vec::new(),
            reasoned: None,
            source_override: None,
            criticality: None,
        }],
        Some(DfmReading::Verdicts(verdicts)) => verdicts
            .iter()
            .filter_map(|v| verdict_finding(v, &process, part.solid))
            .map(|mut f| {
                if f.kind == "violation" {
                    f.kind = "default".to_string();
                }
                f
            })
            .collect(),
    }
}

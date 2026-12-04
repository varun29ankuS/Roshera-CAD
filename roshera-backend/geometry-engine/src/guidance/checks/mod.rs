//! The checks: Rust functions that read [`Facts`] and return findings. A
//! rule names its check; the check computes, the rule grades and words.
//!
//! [`KNOWN`] lists every check with the placeholders its findings fill: the
//! rulebook refuses a template naming any other (`GuidanceError::UnknownPlaceholder`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::rulebook::{Criticality, RuleSource};

/// Every check, by name, with the placeholder names its findings give.
pub const KNOWN: &[(&str, &[&str])] = &[
    ("unseen_faces", &["n", "kinds", "az", "el", "k"]),
    ("internal_unseen", &["n", "kinds", "origin", "normal", "k"]),
    ("reading_missing", &["missing"]),
    (
        "datum_a",
        &[
            "p", "f", "area_f", "c", "area_c", "ld", "d", "c1", "c2", "reason",
        ],
    ),
    ("datum_order", &["label", "other", "missing"]),
    ("unlocated_stations", &["n", "axes", "first"]),
    ("dfm_pack", &["rule", "message", "faces", "n", "process"]),
    (
        "issue_kind",
        &[
            "id", "kind", "severity", "space", "view", "elements", "texts", "message",
        ],
    ),
    (
        "certificate_flag",
        &[
            "verdict",
            "code",
            "label",
            "view",
            "sheet_value",
            "measured",
            "unit",
            "detail",
            "n",
        ],
    ),
    (
        "dfm_rule",
        &[
            "process", "measured", "limit", "faces", "n", "reason", "rule", "message",
        ],
    ),
];

/// A check: the facts and the rule's params in, findings out.
pub type Check = fn(&super::facts::Facts, &serde_json::Value) -> Vec<Finding>;

pub mod dfm;
pub mod drafting;
pub mod reading;
pub mod wrapped;

/// The check named `name`.
pub fn check(name: &str) -> Option<Check> {
    match name {
        "unseen_faces" => Some(reading::unseen_faces),
        "internal_unseen" => Some(reading::internal_unseen),
        "reading_missing" => Some(reading::reading_missing),
        "datum_a" => Some(drafting::datum_a),
        "datum_order" => Some(drafting::datum_order),
        "unlocated_stations" => Some(drafting::unlocated_stations),
        "dfm_pack" => Some(dfm::dfm_pack),
        "issue_kind" => Some(wrapped::issue_kind),
        "certificate_flag" => Some(wrapped::certificate_flag),
        "dfm_rule" => Some(wrapped::dfm_rule),
        _ => None,
    }
}

/// The placeholders check `name` gives, or `None` when there is no such
/// check.
pub fn placeholders_of(name: &str) -> Option<&'static [&'static str]> {
    KNOWN.iter().find(|(n, _)| *n == name).map(|(_, p)| *p)
}

/// A tool call a finding proposes, with its arguments filled from the facts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuggestedCall {
    pub tool: String,
    pub args: serde_json::Value,
}

/// One thing a check found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    /// Which guidance template words it (`"default"` when the rule has one).
    pub kind: String,
    /// What it is about: the verdict id is a digest of the rule and this.
    pub subject: String,
    /// The placeholder values.
    pub values: BTreeMap<String, String>,
    /// What on the part or sheet it names (face PIDs, dimension ids).
    pub elements: Vec<String>,
    /// The calls that would resolve it, with their arguments.
    pub calls: Vec<SuggestedCall>,
    /// The caller's stated reason, when a recorded decision answers it: the
    /// verdict is then `inform` and quotes the reason.
    pub reasoned: Option<String>,
    /// Sources of this finding instead of the rule's (a DFM verdict's own
    /// provenance, the flange exception's standard).
    pub source_override: Option<Vec<RuleSource>>,
    /// The feature's criticality: unknown until criticality marks exist.
    pub criticality: Option<Criticality>,
}

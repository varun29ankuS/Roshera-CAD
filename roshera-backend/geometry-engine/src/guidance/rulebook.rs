//! The rule record, its validation, and the built-in rulebook.
//!
//! A pack is a JSON array of [`Rule`] records. [`parse_rulebook`] reads every
//! pack, then refuses, by name and in this order:
//! a pack that is not valid JSON of rules ([`GuidanceError::PackParse`]);
//! two rules with one id ([`GuidanceError::DuplicateId`]);
//! a rule naming a check the kernel does not have
//! ([`GuidanceError::UnknownCheck`]); an empty grade table
//! ([`GuidanceError::NoGrades`]); a grade table whose last row is not the
//! catch-all `any` row ([`GuidanceError::NotTotal`]); a guidance template
//! naming a placeholder its check does not give
//! ([`GuidanceError::UnknownPlaceholder`]); a standard cited without its
//! edition ([`GuidanceError::MissingEdition`]); and a rule with no source
//! ([`GuidanceError::NoSource`]).
//!
//! A rulebook that does not validate is never served as "no rules": the
//! caller reports guidance unavailable, with the reason.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::dfm::provenance::RuleProvenance;

/// The five grades (spec section 4), weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grade {
    /// Worth knowing: a note with its source.
    Inform,
    /// Better practice exists: the suggestion and the tool that applies it.
    Nudge,
    /// Proceed only with a stated reason.
    Reason,
    /// The engineer decides.
    Ask,
    /// Not allowed.
    Stop,
}

/// The part family a grade row applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    /// Every part.
    #[default]
    Any,
    /// A part whose outer boundary is a surface of revolution.
    Turned,
    /// Every other part.
    Prismatic,
}

/// A sheet's stage (Varun 12-03). Unknown in phase 1: rows keyed on it fall
/// through until the sheet lifecycle exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    Draft,
    InReview,
    Released,
}

/// What a finding's feature is to the part (Varun 12-03). Unknown until
/// criticality marks exist: rows keyed on it fall through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Criticality {
    Key,
    Safety,
    Functional,
    Cosmetic,
}

/// One row of a grade table. Every key that is `Some` must match a KNOWN
/// fact equal to it; an unknown fact never matches, so the row falls
/// through. The first matching row gives the grade.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GradeRow {
    #[serde(default)]
    pub family: Family,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_sheet: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_confirmed: Option<bool>,
    /// Match a finding kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding: Option<String>,
    /// The sheet's stage (Varun 12-03).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<Lifecycle>,
    /// The finding's feature (Varun 12-03).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub criticality: Option<Criticality>,
    /// The customer standard (`"iso"`, `"asme"`, ...; Varun 12-03).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub grade: Grade,
}

impl GradeRow {
    /// The catch-all row: no key set.
    pub fn is_any(&self) -> bool {
        self.family == Family::Any
            && self.has_sheet.is_none()
            && self.plan_confirmed.is_none()
            && self.finding.is_none()
            && self.lifecycle.is_none()
            && self.criticality.is_none()
            && self.profile.is_none()
    }
}

/// One source a rule rests on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleSource {
    pub provenance: RuleProvenance,
    /// The standard the cited one is identical with, as its national
    /// foreword states (`"ISO 129:1985"`).
    #[serde(default)]
    pub equivalent: Option<String>,
    /// The current edition of the standard has not been read yet.
    #[serde(default)]
    pub edition_check_pending: bool,
}

/// Whether Varun has approved a rule (spec 12b): a rule changed in its text,
/// grade or exceptions goes back to `draft`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleStatus {
    Draft,
    Approved { by: String, on: String },
}

/// Who may waive a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Waivable {
    No,
    ByEngineer,
}

/// One rule record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub discipline: String,
    pub pack: String,
    pub title: String,
    /// The check (Rust) that computes its findings, by name.
    pub check: String,
    /// The check's parameters.
    #[serde(default)]
    pub params: serde_json::Value,
    pub grades: Vec<GradeRow>,
    /// Finding kind (`"default"` allowed) -> template with `{placeholders}`.
    pub guidance: BTreeMap<String, String>,
    pub why: String,
    /// The tools that resolve it.
    #[serde(default)]
    pub resolve_with: Vec<String>,
    /// What must be in the reasoning trail.
    #[serde(default)]
    pub evidence_required: Vec<String>,
    pub waivable: Waivable,
    pub sources: Vec<RuleSource>,
    pub status: RuleStatus,
}

/// Every rule of every pack, and the version that produced them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rulebook {
    pub rules: Vec<Rule>,
    /// FNV-1a 64 (hex) of the pack texts, in order.
    pub version: String,
}

/// Why a rulebook does not validate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuidanceError {
    PackParse { pack: String, reason: String },
    DuplicateId(String),
    UnknownCheck { rule: String, check: String },
    NoGrades(String),
    NotTotal(String),
    UnknownPlaceholder { rule: String, name: String },
    MissingEdition(String),
    NoSource(String),
}

impl std::fmt::Display for GuidanceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GuidanceError::PackParse { pack, reason } => {
                write!(f, "pack {pack} does not parse: {reason}")
            }
            GuidanceError::DuplicateId(id) => write!(f, "two rules are named {id}"),
            GuidanceError::UnknownCheck { rule, check } => {
                write!(
                    f,
                    "rule {rule} names the check {check}, which does not exist"
                )
            }
            GuidanceError::NoGrades(id) => write!(f, "rule {id} has no grade table"),
            GuidanceError::NotTotal(id) => write!(
                f,
                "rule {id}'s grade table does not end with a catch-all row"
            ),
            GuidanceError::UnknownPlaceholder { rule, name } => write!(
                f,
                "rule {rule}'s guidance names {{{name}}}, which its check does not give"
            ),
            GuidanceError::MissingEdition(id) => {
                write!(f, "rule {id} cites a standard without its edition")
            }
            GuidanceError::NoSource(id) => write!(f, "rule {id} has no source"),
        }
    }
}

impl std::error::Error for GuidanceError {}

/// The `{name}` placeholders of a template, in order.
pub(crate) fn placeholders(template: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) => {
                let name = &after[..close];
                if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    out.push(name.to_string());
                }
                rest = &after[close + 1..];
            }
            None => break,
        }
    }
    out
}

/// Parse `packs` (`(name, JSON text)`, in order) into a rulebook, refusing
/// the first defect found (see the module documentation for the order).
pub fn parse_rulebook(packs: &[(&str, &str)]) -> Result<Rulebook, GuidanceError> {
    let mut rules: Vec<Rule> = Vec::new();
    let mut all_text: Vec<u8> = Vec::new();
    for (name, text) in packs {
        let pack: Vec<Rule> = serde_json::from_str(text).map_err(|e| GuidanceError::PackParse {
            pack: name.to_string(),
            reason: e.to_string(),
        })?;
        rules.extend(pack);
        all_text.extend_from_slice(text.as_bytes());
        all_text.push(0);
    }

    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for r in &rules {
        if !ids.insert(r.id.as_str()) {
            return Err(GuidanceError::DuplicateId(r.id.clone()));
        }
    }
    for r in &rules {
        let Some(given) = super::checks::placeholders_of(&r.check) else {
            return Err(GuidanceError::UnknownCheck {
                rule: r.id.clone(),
                check: r.check.clone(),
            });
        };
        if r.grades.is_empty() {
            return Err(GuidanceError::NoGrades(r.id.clone()));
        }
        if !r.grades.last().is_some_and(GradeRow::is_any) {
            return Err(GuidanceError::NotTotal(r.id.clone()));
        }
        for template in r.guidance.values() {
            if let Some(name) = placeholders(template)
                .into_iter()
                .find(|p| !given.contains(&p.as_str()))
            {
                return Err(GuidanceError::UnknownPlaceholder {
                    rule: r.id.clone(),
                    name,
                });
            }
        }
        for s in &r.sources {
            if let RuleProvenance::Standard { edition, .. } = &s.provenance {
                if edition.trim().is_empty() {
                    return Err(GuidanceError::MissingEdition(r.id.clone()));
                }
            }
        }
        if r.sources.is_empty() {
            return Err(GuidanceError::NoSource(r.id.clone()));
        }
    }

    Ok(Rulebook {
        rules,
        version: super::fnv1a64_hex(&all_text),
    })
}

/// The built-in packs, compiled in, in evaluation order. `existing` wraps
/// the kernel's existing checks (plan Task 4b), every DFM pack rule among
/// them, so the generic process rule of the first draft is retired: no
/// process finding is ever reported by two rules.
pub const BUILTIN_PACKS: &[(&str, &str)] = &[
    ("reading", include_str!("packs/reading.json")),
    ("drafting", include_str!("packs/drafting.json")),
    ("existing", include_str!("packs/existing.json")),
];

/// The built-in rulebook, parsed once. A defect is returned on every call,
/// never replaced by an empty rulebook.
pub fn builtin() -> Result<&'static Rulebook, &'static GuidanceError> {
    static BOOK: OnceLock<Result<Rulebook, GuidanceError>> = OnceLock::new();
    BOOK.get_or_init(|| parse_rulebook(BUILTIN_PACKS)).as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_read_in_order_and_braces_without_a_name_are_text() {
        assert_eq!(
            placeholders("{n} faces from az {az}° {} el {el}"),
            vec!["n", "az", "el"]
        );
    }

    #[test]
    fn grades_order_weakest_first() {
        assert!(Grade::Inform < Grade::Nudge && Grade::Nudge < Grade::Reason);
        assert!(Grade::Reason < Grade::Ask && Grade::Ask < Grade::Stop);
    }
}

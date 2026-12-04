//! The guidance rulebook: sourced, graded engineering judgement the agent
//! steers by (vault spec `2026-12-03-agent-guidance-policy-design.md`,
//! sections 4-6b; plan `2026-12-03-agent-guidance-phase1.md`).
//!
//! A **rule** is data: a JSON record compiled in from `packs/`, binding one
//! named **check** (Rust, [`checks`]) to a grade table, the guidance an
//! engineer reads, the reason, the sources it rests on and the tools that
//! resolve it. A check reads only [`Facts`]: what the kernel measured of the
//! part ([`PartFacts`]), what the sheet and its certificate state
//! ([`SheetInputs`]), and what was recorded of the reading -- the looks,
//! sections and stated decisions ([`Evidence`]). Nothing a caller claims is
//! a fact; a decision's value and reason are recorded as the caller's
//! statement, never as a property of the part.
//!
//! Grades are the five of spec section 4. Phase 1 grades nothing above
//! `nudge` without a confirmed plan (spec 12a): nothing here blocks.

pub mod checks;
pub mod delta;
pub mod evaluate;
pub mod facts;
pub mod part;
pub mod rulebook;
pub mod sheet;

pub use checks::{check, Check, Finding, SuggestedCall, KNOWN};
pub use delta::{
    escalations, next_actions, next_actions_superseding, verdict_delta, wrapped_issue_kinds,
    IssueRef, NextAction, Regrade, VerdictDelta, MAX_NEXT,
};
pub use evaluate::{evaluate, grade_for, Verdict};
pub use facts::{
    family_of, primary_datum, Actor, CertificateFacts, Decision, DecisionTopic, DfmReading,
    Evidence, FaceFact, Facts, Look, PartFacts, SheetInputs, UnsoundFact,
};
pub use part::{
    best_direction, face_key, faces_cut_by_plane, faces_visible_from, part_datums, part_facts,
    part_facts_with_process, topology_digest, LOOK_PX, OUTSIDE_DIRS,
};
pub use rulebook::{
    builtin, parse_rulebook, Criticality, Family, Grade, GradeRow, GuidanceError, Lifecycle, Rule,
    RuleSource, RuleStatus, Rulebook, Waivable,
};
pub use sheet::{certificate_facts, sheet_inputs, sheet_inputs_with};

/// FNV-1a 64 of `bytes`, as 16 lowercase hex digits: the rulebook's version
/// and every verdict id's digest (the composition issue ids use the same
/// hash, `drawing::composition`).
pub(crate) fn fnv1a64_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

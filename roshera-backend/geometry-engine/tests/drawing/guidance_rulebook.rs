// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The rulebook: the built-in packs parse into the phase-1 rules, and a pack
//! that names an unknown check, an unknown placeholder, a grade table that
//! does not end in `any`, a standard without its edition or a rule without a
//! source is refused by name -- never loaded as "no rules".

use std::collections::BTreeMap;

use geometry_engine::guidance::{
    builtin, grade_for, parse_rulebook, Criticality, Evidence, Facts, Finding, Grade,
    GuidanceError, Lifecycle, RuleStatus, SheetInputs,
};

/// One rule as a pack states it, with `edits` applied to its JSON: the
/// fixture every refusal test bends one field of.
fn rule_json(edits: impl FnOnce(&mut serde_json::Value)) -> String {
    let mut v = serde_json::json!({
        "id": "t.x",
        "discipline": "reading",
        "pack": "test",
        "title": "A test rule",
        "check": "reading_missing",
        "params": {},
        "grades": [ { "grade": "nudge" } ],
        "guidance": { "default": "Missing: {missing}." },
        "why": "Because.",
        "resolve_with": ["guidance_decide"],
        "evidence_required": [],
        "waivable": "no",
        "sources": [ {
            "provenance": { "kind": "shop_practice", "note": "test" },
            "equivalent": null,
            "edition_check_pending": false
        } ],
        "status": "draft"
    });
    edits(&mut v);
    serde_json::to_string(&serde_json::Value::Array(vec![v])).unwrap()
}

fn parse_one(text: &str) -> Result<geometry_engine::guidance::Rulebook, GuidanceError> {
    parse_rulebook(&[("test", text)])
}

/// The built-in rulebook parses, every rule is draft or approved, and the
/// phase-1 rules are all there (the generic DFM rule retired once every pack
/// rule id is wrapped in the `existing` pack, Task 4b).
#[test]
fn the_builtin_rulebook_parses_and_has_the_seven_phase1_rules() {
    let book = builtin().unwrap_or_else(|e| panic!("the built-in rulebook: {e}"));
    let ids: Vec<&str> = book.rules.iter().map(|r| r.id.as_str()).collect();
    for id in [
        "read.look_every_side",
        "read.section_the_inside",
        "read.state_the_reading",
        "draft.primary_datum_is_the_seat",
        "draft.secondary_datum_constrains_rotation",
        "draft.locate_every_station",
    ] {
        assert!(ids.contains(&id), "{id} missing from {ids:?}");
    }
    // Task 4b: the kernel's existing checks ride in the `existing` pack (the
    // 55 catalogue records plus `draft.dim.ext_from_feature`, the draft rule
    // that wraps `extension_line_detached`; `draft.dim.stated_twice` waits
    // for phase 2), and the generic process rule is retired with every pack
    // rule id wrapped, so no process finding is reported twice.
    assert!(
        !ids.contains(&"dfm.process_findings"),
        "the generic process rule is retired: {ids:?}"
    );
    assert!(!ids.contains(&"draft.dim.stated_twice"), "phase 2");
    let existing = book.rules.iter().filter(|r| r.pack == "existing").count();
    assert!(
        ids.contains(&"draft.dim.ext_from_feature"),
        "the extension-line rule wraps extension_line_detached: {ids:?}"
    );
    assert_eq!(existing, 56, "{ids:?}");
    assert_eq!(ids.len(), 6 + 56, "{ids:?}");
    for r in &book.rules {
        assert!(
            matches!(r.status, RuleStatus::Draft | RuleStatus::Approved { .. }),
            "{}",
            r.id
        );
    }
    assert_eq!(book.version.len(), 16, "{}", book.version);
}

#[test]
fn a_rule_naming_an_unknown_check_is_refused() {
    let text = rule_json(|v| v["check"] = serde_json::json!("nope"));
    assert_eq!(
        parse_one(&text).err(),
        Some(GuidanceError::UnknownCheck {
            rule: "t.x".to_string(),
            check: "nope".to_string()
        })
    );
}

#[test]
fn a_template_placeholder_the_check_does_not_give_is_refused() {
    let text = rule_json(|v| v["guidance"]["default"] = serde_json::json!("{missing} {bogus}"));
    assert_eq!(
        parse_one(&text).err(),
        Some(GuidanceError::UnknownPlaceholder {
            rule: "t.x".to_string(),
            name: "bogus".to_string()
        })
    );
}

#[test]
fn a_grade_table_without_a_final_any_row_is_refused() {
    let text =
        rule_json(|v| v["grades"] = serde_json::json!([ { "has_sheet": true, "grade": "nudge" } ]));
    assert_eq!(
        parse_one(&text).err(),
        Some(GuidanceError::NotTotal("t.x".to_string()))
    );
    let empty = rule_json(|v| v["grades"] = serde_json::json!([]));
    assert_eq!(
        parse_one(&empty).err(),
        Some(GuidanceError::NoGrades("t.x".to_string()))
    );
}

#[test]
fn a_standard_source_without_an_edition_is_refused() {
    let text = rule_json(|v| {
        v["sources"] = serde_json::json!([ {
            "provenance": { "kind": "standard", "body": "bis", "designation": "IS 11669",
                            "edition": " ", "clause": "3.2.1" },
            "equivalent": "ISO 129:1985",
            "edition_check_pending": true
        } ])
    });
    assert_eq!(
        parse_one(&text).err(),
        Some(GuidanceError::MissingEdition("t.x".to_string()))
    );
}

#[test]
fn a_rule_without_a_source_is_refused() {
    let text = rule_json(|v| v["sources"] = serde_json::json!([]));
    assert_eq!(
        parse_one(&text).err(),
        Some(GuidanceError::NoSource("t.x".to_string()))
    );
}

#[test]
fn two_rules_with_one_id_are_refused() {
    let one = rule_json(|_| {});
    let mut both: Vec<serde_json::Value> = serde_json::from_str(&one).unwrap();
    both.push(both[0].clone());
    let text = serde_json::to_string(&both).unwrap();
    assert_eq!(
        parse_one(&text).err(),
        Some(GuidanceError::DuplicateId("t.x".to_string()))
    );
}

#[test]
fn the_version_changes_when_a_pack_changes() {
    let a = rule_json(|_| {});
    let b = rule_json(|v| v["why"] = serde_json::json!("Becausf."));
    assert_eq!(a.len(), b.len(), "fixture: one byte apart");
    let va = parse_one(&a).unwrap().version;
    let vb = parse_one(&b).unwrap().version;
    assert_ne!(va, vb);
    assert_eq!(parse_one(&a).unwrap().version, va, "deterministic");
}

fn facts() -> Facts {
    Facts {
        part: None,
        sheet: SheetInputs::default(),
        evidence: Evidence::default(),
        plan_confirmed: false,
        lifecycle: None,
        profile: None,
    }
}

fn finding(criticality: Option<Criticality>) -> Finding {
    Finding {
        kind: "default".to_string(),
        subject: "s".to_string(),
        values: BTreeMap::new(),
        elements: Vec::new(),
        calls: Vec::new(),
        reasoned: None,
        source_override: None,
        criticality,
    }
}

/// A row keyed on the sheet's stage, the finding's criticality or the
/// customer profile matches only a known fact equal to its value; an unknown
/// fact never matches, so the rule falls through to its `any` row.
#[test]
fn a_context_key_row_matches_only_its_value_and_falls_through_when_unknown() {
    let book = parse_one(&rule_json(|v| {
        v["grades"] = serde_json::json!([
            { "lifecycle": "released", "grade": "ask" },
            { "criticality": "key", "grade": "reason" },
            { "profile": "asme", "grade": "stop" },
            { "grade": "nudge" }
        ])
    }))
    .unwrap();
    let rule = &book.rules[0];

    let mut f = facts();
    assert_eq!(
        grade_for(rule, &f, &finding(None)),
        Grade::Nudge,
        "nothing known"
    );
    f.lifecycle = Some(Lifecycle::Released);
    assert_eq!(grade_for(rule, &f, &finding(None)), Grade::Ask);
    f.lifecycle = Some(Lifecycle::Draft);
    assert_eq!(grade_for(rule, &f, &finding(None)), Grade::Nudge);
    f.lifecycle = None;

    assert_eq!(
        grade_for(rule, &f, &finding(Some(Criticality::Key))),
        Grade::Reason
    );
    assert_eq!(
        grade_for(rule, &f, &finding(Some(Criticality::Cosmetic))),
        Grade::Nudge
    );

    f.profile = Some("asme".to_string());
    assert_eq!(grade_for(rule, &f, &finding(None)), Grade::Stop);
    f.profile = Some("iso".to_string());
    assert_eq!(grade_for(rule, &f, &finding(None)), Grade::Nudge);
}

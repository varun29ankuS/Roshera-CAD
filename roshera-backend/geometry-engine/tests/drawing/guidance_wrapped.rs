// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The kernel's existing checks as rules (plan Task 4b): every quality issue
//! kind, the sheet certificate's verdicts and every DFM pack rule reach the
//! engineer as one graded, sourced verdict -- never twice.

use std::collections::{BTreeMap, BTreeSet};

use geometry_engine::dfm::packs::{casting, cnc, fdm, molding, sheet, turning};
use geometry_engine::dfm::provenance::RuleProvenance;
use geometry_engine::drawing::dimensioning::standard_drawing_auto;
use geometry_engine::drawing::issue_kinds;
use geometry_engine::drawing::sheet_certificate::certify_drawing;
use geometry_engine::guidance::checks::wrapped::NOT_YET;
use geometry_engine::guidance::{
    builtin, check, evaluate, next_actions, part_facts_with_process, sheet_inputs, Actor, Decision,
    DecisionTopic, DfmReading, Evidence, Facts, IssueRef, SheetInputs, Verdict,
};
use geometry_engine::math::{Matrix4, Vector3};
use geometry_engine::operations::{
    boolean_operation, transform_solid, BooleanOp, BooleanOptions, TransformOptions,
};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

fn solid(g: Result<GeometryId, impl std::fmt::Debug>) -> SolidId {
    match g {
        Ok(GeometryId::Solid(s)) => s,
        other => panic!("expected a solid: {other:?}"),
    }
}

fn block(height: f64) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let s = solid(TopologyBuilder::new(&mut m).create_box_3d(100.0, 60.0, height));
    (m, s)
}

fn pocketed_block() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let b = solid(TopologyBuilder::new(&mut m).create_box_3d(100.0, 60.0, 20.0));
    let pocket = solid(TopologyBuilder::new(&mut m).create_box_3d(30.0, 20.0, 10.0));
    transform_solid(
        &mut m,
        pocket,
        Matrix4::from_translation(&Vector3::new(0.0, 0.0, -7.0)),
        TransformOptions::default(),
    )
    .expect("translate");
    let s = boolean_operation(
        &mut m,
        b,
        pocket,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("pocket");
    (m, s)
}

fn issue(id: &str, kind: &str, severity: &str, elements: &[&str], fix: &[&str]) -> IssueRef {
    IssueRef {
        id: id.to_string(),
        kind: kind.to_string(),
        severity: severity.to_string(),
        fix_tools: fix.iter().map(|t| t.to_string()).collect(),
        elements: elements.iter().map(|e| e.to_string()).collect(),
        space: Some("view:FRONT".to_string()),
        view: Some("FRONT".to_string()),
        texts: Vec::new(),
        message: format!("{kind} measured"),
    }
}

fn sheet_facts(sheet: SheetInputs) -> Facts {
    Facts {
        part: None,
        sheet,
        evidence: Evidence::default(),
        plan_confirmed: false,
        lifecycle: None,
        profile: None,
    }
}

fn existing(facts: &Facts) -> Vec<Verdict> {
    evaluate(builtin().expect("rulebook"), facts, Some(&["existing"]))
}

/// The issue kinds the rulebook's `issue_kind` rules wrap.
fn wrapped_kinds() -> BTreeSet<String> {
    builtin()
        .expect("rulebook")
        .rules
        .iter()
        .filter(|r| r.check == "issue_kind")
        .flat_map(|r| {
            r.params["kinds"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|k| k.as_str().map(str::to_string))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
        .collect()
}

/// Every issue kind the kernel reports is wrapped by a rule, or listed as
/// not wrapped yet with the reason; no kind is wrapped twice.
///
/// Mutation: remove `crowding` from the pack -> RED.
#[test]
fn every_issue_kind_the_kernel_reports_is_wrapped_or_listed_as_not_yet() {
    let wrapped = wrapped_kinds();
    let not_yet: BTreeSet<&str> = NOT_YET.iter().map(|(k, _)| *k).collect();
    for (k, why) in NOT_YET {
        assert!(!why.trim().is_empty(), "{k} has a reason");
        assert!(!wrapped.contains(*k), "{k} is both wrapped and not yet");
    }
    for k in issue_kinds() {
        assert!(
            wrapped.contains(&k) || not_yet.contains(k.as_str()),
            "{k} is neither wrapped nor listed as not yet"
        );
    }
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for r in builtin()
        .expect("rulebook")
        .rules
        .iter()
        .filter(|r| r.check == "issue_kind")
    {
        for k in r.params["kinds"].as_array().into_iter().flatten() {
            *seen
                .entry(k.as_str().unwrap_or("").to_string())
                .or_insert(0) += 1;
        }
    }
    assert!(seen.values().all(|&n| n == 1), "{seen:?}");
}

/// A wrapped issue reaches the engineer as a verdict with its rule's source
/// and the tools that fix its kind.
#[test]
fn a_wrapped_issue_becomes_a_verdict_with_its_source_and_fix_tools() {
    let f = sheet_facts(SheetInputs {
        has_sheet: true,
        issues: vec![issue(
            "i-1",
            "lane_pitch",
            "warning",
            &["d3"],
            &["drawing_move_dimension"],
        )],
        ..SheetInputs::default()
    });
    let v: Vec<Verdict> = existing(&f)
        .into_iter()
        .filter(|v| v.rule == "draft.layout.lane_pitch")
        .collect();
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].sources.iter().any(|s| matches!(
        &s.provenance,
        RuleProvenance::Standard { designation, clause, .. }
            if designation == "IS 11669" && clause.as_deref() == Some("5.2.1")
    )));
    assert!(v[0]
        .resolve_with
        .iter()
        .any(|c| c.tool == "drawing_move_dimension"));
    assert_eq!(v[0].elements, vec!["d3".to_string()]);
    assert!(v[0].text.contains("lane_pitch measured"), "{}", v[0].text);
}

/// The next actions list a wrapped issue's fix once, from its rule: the
/// issue itself is not proposed beside the verdict.
///
/// Mutation: drop the supersession -> the error issue outranks its nudge
/// verdict and is listed from the issue -> RED.
#[test]
fn a_wrapped_issue_is_not_listed_twice_in_next() {
    let issues = vec![issue(
        "i-9",
        "view_overlap",
        "error",
        &["TOP", "FRONT"],
        &["drawing_move_view"],
    )];
    let f = sheet_facts(SheetInputs {
        has_sheet: true,
        issues: issues.clone(),
        ..SheetInputs::default()
    });
    let verdicts = existing(&f);
    let next = next_actions(&verdicts, &issues);
    assert!(next.iter().all(|a| a.from != "i-9"), "{next:?}");
    assert_eq!(
        next.iter()
            .filter(|a| a.tool == "drawing_move_view")
            .count(),
        1,
        "{next:?}"
    );
}

/// Two issues of merged kinds on one element set are one verdict, naming
/// both kinds.
#[test]
fn merged_kinds_give_one_verdict_per_element_set() {
    let f = sheet_facts(SheetInputs {
        has_sheet: true,
        issues: vec![
            issue(
                "i-1",
                "text_clear",
                "warning",
                &["d1", "d2"],
                &["drawing_move_dimension"],
            ),
            issue(
                "i-2",
                "dimension_label_collision",
                "error",
                &["d2", "d1"],
                &["drawing_move_dimension"],
            ),
            issue(
                "i-3",
                "text_clear",
                "warning",
                &["d7"],
                &["drawing_move_dimension"],
            ),
        ],
        ..SheetInputs::default()
    });
    let v: Vec<Verdict> = existing(&f)
        .into_iter()
        .filter(|v| v.rule == "draft.text.clear")
        .collect();
    assert_eq!(v.len(), 2, "one per element set: {v:?}");
    let both = v
        .iter()
        .find(|v| v.elements.len() == 2)
        .expect("the d1/d2 verdict");
    assert!(
        both.text.contains("text_clear") && both.text.contains("dimension_label_collision"),
        "{}",
        both.text
    );
    let found = check("issue_kind").expect("check")(
        &f,
        &serde_json::json!({ "kinds": ["text_clear", "dimension_label_collision"] }),
    );
    let merged = found
        .iter()
        .find(|x| x.elements.len() == 2)
        .expect("merged");
    assert_eq!(
        merged.kind, "error",
        "the worst severity of the merged issues"
    );
}

/// A sheet built on a 20 mm block, read against the block made 25 mm: the
/// certificate is unsound, and that is a `cert.sound` verdict.
#[test]
fn an_unsound_certificate_is_a_verdict() {
    let (m20, s) = block(20.0);
    let sheet = standard_drawing_auto(&m20, s, uuid::Uuid::nil()).expect("auto sheet");
    let (m25, s25) = block(25.0);
    assert_eq!(s25, s, "fixture: the same solid id");
    let cert = certify_drawing(&m25, &sheet);
    assert!(!cert.sound, "fixture: the sheet no longer matches");
    let f = sheet_facts(sheet_inputs(&sheet, Some(&cert)));
    let v: Vec<Verdict> = existing(&f)
        .into_iter()
        .filter(|v| v.rule == "cert.sound")
        .collect();
    assert!(!v.is_empty());
    let found =
        check("certificate_flag").expect("check")(&f, &serde_json::json!({ "flag": "sound" }));
    assert_eq!(found.len(), cert.unsound_facts().count().max(1));
    assert!(found.iter().all(|x| x.kind == "stale_value"), "{found:?}");
}

/// A label printing a number the dimension does not carry ("76.96" over
/// 77) is exactly one `cert.sound` finding, coded `label_mismatch`.
#[test]
fn a_label_mismatch_is_one_sound_verdict_with_its_reason_code() {
    let (m, s) = block(20.0);
    let mut sheet = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("auto sheet");
    let (vi, di) = sheet
        .views
        .iter()
        .enumerate()
        .find_map(|(vi, v)| {
            v.dimensions
                .iter()
                .position(|d| d.kind == "extent" || d.kind == "length")
                .map(|di| (vi, di))
        })
        .expect("a length on the sheet");
    let d = &mut sheet.views[vi].dimensions[di];
    d.label = format!("{:.2}", d.value - 0.04);
    let cert = certify_drawing(&m, &sheet);
    let f = sheet_facts(sheet_inputs(&sheet, Some(&cert)));
    let found =
        check("certificate_flag").expect("check")(&f, &serde_json::json!({ "flag": "sound" }));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, "label_mismatch");
}

/// The pocketed block made on a 3-axis mill: each wrapped DFM rule reports
/// only the verdicts of its own pack rule id.
#[test]
fn each_wrapped_dfm_rule_reports_only_its_own_rule_id() {
    let (m, s) = pocketed_block();
    let pf = part_facts_with_process(&m, s, Some("cnc_3_axis")).expect("facts");
    let Some(DfmReading::Verdicts(verdicts)) = pf.dfm.clone() else {
        panic!("the pack ran");
    };
    let f = Facts {
        part: Some(pf),
        sheet: SheetInputs::default(),
        evidence: Evidence {
            decisions: vec![Decision {
                topic: DecisionTopic::Process,
                value: serde_json::json!("cnc_3_axis"),
                reason: "milled".to_string(),
                by: Actor::Person("varun".to_string()),
                at: "t".to_string(),
            }],
            ..Evidence::default()
        },
        plan_confirmed: true,
        lifecycle: None,
        profile: None,
    };
    let book = builtin().expect("rulebook");
    let mut any = false;
    for rule in book.rules.iter().filter(|r| r.check == "dfm_rule") {
        let id = rule.params["rule_id"].as_str().expect("rule_id");
        for found in check("dfm_rule").expect("check")(&f, &rule.params) {
            any = true;
            assert_eq!(
                found.values["rule"], id,
                "{} reports {:?}",
                rule.id, found.values
            );
            assert!(verdicts.iter().any(|v| v.rule == id));
        }
    }
    assert!(any, "the sharp pocket corners are found: {verdicts:?}");
}

/// Every pack rule id is wrapped once, the generic process rule is retired,
/// and every DFM verdict that is not a pass is one verdict.
///
/// Mutation: wrap a misspelt pack rule id (`cnc.min_walls`) -> the wrapped
/// set is not the 32 -> RED.
#[test]
fn no_dfm_verdict_is_reported_by_two_rules() {
    let book = builtin().expect("rulebook");
    let ids: Vec<&str> = book
        .rules
        .iter()
        .filter(|r| r.check == "dfm_rule")
        .filter_map(|r| r.params["rule_id"].as_str())
        .collect();
    let all = [
        cnc::INTERNAL_CORNER_RADIUS_RULE_ID,
        cnc::CORNER_REACH_RULE_ID,
        cnc::HOLE_DEPTH_RATIO_RULE_ID,
        cnc::MIN_HOLE_DIAMETER_RULE_ID,
        cnc::STANDARD_DRILL_SIZE_RULE_ID,
        cnc::BLIND_HOLE_FLOOR_RULE_ID,
        cnc::HOLE_ACCESS_RULE_ID,
        cnc::MIN_WALL_RULE_ID,
        turning::AXISYMMETRY_RULE_ID,
        turning::BORE_DEPTH_RATIO_RULE_ID,
        turning::MIN_WALL_RULE_ID,
        sheet::UNIFORM_THICKNESS_RULE_ID,
        sheet::BEND_RADIUS_RULE_ID,
        sheet::HOLE_TO_EDGE_RULE_ID,
        sheet::HOLE_TO_BEND_RULE_ID,
        sheet::FLANGE_LENGTH_RULE_ID,
        sheet::DEVELOPABLE_RULE_ID,
        casting::DRAFT_RULE_ID,
        casting::MIN_WALL_RULE_ID,
        casting::MAX_WALL_RULE_ID,
        casting::INTERNAL_FILLET_RULE_ID,
        casting::CORED_HOLE_RULE_ID,
        casting::SIDE_CORE_RULE_ID,
        casting::TRAPPED_CORE_RULE_ID,
        fdm::OVERHANG_RULE_ID,
        fdm::MIN_WALL_RULE_ID,
        fdm::MIN_BORE_RULE_ID,
        fdm::TRAPPED_VOLUME_RULE_ID,
        molding::DRAFT_RULE_ID,
        molding::SIDE_ACTION_RULE_ID,
        molding::TRAPPED_CORE_RULE_ID,
        molding::SHARP_INTERNAL_CORNER_RULE_ID,
    ];
    assert_eq!(all.len(), 32);
    let wrapped: BTreeSet<&str> = ids.iter().copied().collect();
    assert_eq!(wrapped.len(), ids.len(), "each wrapped once: {ids:?}");
    assert_eq!(wrapped, all.iter().copied().collect::<BTreeSet<_>>());

    let (m, s) = pocketed_block();
    let pf = part_facts_with_process(&m, s, Some("cnc_3_axis")).expect("facts");
    let Some(DfmReading::Verdicts(verdicts)) = pf.dfm.clone() else {
        panic!("the pack ran");
    };
    let findings = verdicts
        .iter()
        .filter(|v| {
            use geometry_engine::dfm::Verdict;
            matches!(
                v.verdict,
                Verdict::Violation { .. } | Verdict::Unverifiable { .. }
            )
        })
        .count();
    let f = Facts {
        part: Some(pf),
        sheet: SheetInputs::default(),
        evidence: Evidence {
            decisions: vec![Decision {
                topic: DecisionTopic::Process,
                value: serde_json::json!("cnc_3_axis"),
                reason: "milled".to_string(),
                by: Actor::Agent("claude".to_string()),
                at: "t".to_string(),
            }],
            ..Evidence::default()
        },
        plan_confirmed: false,
        lifecycle: None,
        profile: None,
    };
    let dfm_verdicts = evaluate(book, &f, None)
        .into_iter()
        .filter(|v| v.rule.starts_with("dfm."))
        .count();
    assert_eq!(dfm_verdicts, findings, "one verdict per pack finding");
}

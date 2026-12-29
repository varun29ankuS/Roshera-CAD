//! The shipped policies, decided on facts: who may make which change.
//!
//! Each test names the rule it pins; deleting or weakening that rule in the
//! `.cedar` file turns it RED (the mutation each was proven with).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use axum::http::HeaderValue;

fn human() -> Principal {
    Principal {
        kind: PrincipalType::Human,
        user_id: "user_varun".to_string(),
        agent: None,
        basis: "credential_human",
        logged_in: true,
        rejected_credential: None,
    }
}

fn agent() -> Principal {
    Principal {
        kind: PrincipalType::Agent,
        user_id: "dev-insecure".to_string(),
        agent: Some("Claude".to_string()),
        basis: "agent_header",
        logged_in: false,
        rejected_credential: None,
    }
}

/// A value change with no approval presented, four-eyes off, at a login.
fn no_approval() -> ValueFacts {
    ValueFacts {
        changes_value: true,
        human_confirmed: false,
        logged_in: true,
        four_eyes: false,
        approver_is_user: false,
    }
}

fn dim() -> Resource {
    Resource::Dimension(Uuid::nil(), "d3".to_string())
}

fn param() -> Resource {
    Resource::Parameter {
        branch: "main".to_string(),
        event: Uuid::nil(),
        parameter: "radius".to_string(),
    }
}

fn sheet() -> Resource {
    Resource::Sheet(Uuid::nil())
}

/// A sheet change that keeps the sheet as sound, complete and free of
/// repeats as it was.
fn quiet() -> SheetFacts {
    SheetFacts {
        sound_before: true,
        sound_after: true,
        complete_before: true,
        complete_after: true,
        redundant_before: 0,
        redundant_after: 0,
        suppresses: false,
        reason_given: false,
        waiver_given: false,
        logged_in: true,
    }
}

fn decide<F: Serialize>(p: &Principal, a: DrawingAction, r: &Resource, f: &F) -> PolicyDecision {
    engine()
        .expect("the shipped policy loads")
        .authorize(p, a, r, f)
        .expect("a well-formed request is decided")
}

/// The shipped schema and policies parse, validate in strict mode, and every
/// rule carries the `@id` a refusal cites.
#[test]
fn the_shipped_policies_load_and_validate_strictly() {
    let e = engine().expect("policy loads");
    for id in [
        "authority.human_may_edit",
        "authority.agent_may_arrange",
        "authority.agent_value_needs_human",
        "authority.agent_suppression_needs_reason",
        "authority.sheet_approval_is_human",
        "authority.sheet_approval_needs_login",
        "authority.person_value_needs_login",
        "authority.person_part_edit_needs_login",
        "authority.approval_is_human",
        "authority.no_unsound_commit",
        "std.iso129_1.dimension_once",
        "authority.approval_needs_interactive_session",
        "authority.four_eyes",
    ] {
        assert!(e.rules.contains_key(id), "rule {id} is shipped");
    }
    let std_rule = &e.rules["std.iso129_1.dimension_once"];
    assert_eq!(std_rule.clause.as_deref(), Some("ISO 129-1 §5.1"));
}

/// authority.agent_value_needs_human: an agent may not change a part's
/// value without a person's confirmation; with one it may; a person may.
#[test]
fn an_agent_changes_a_value_only_with_a_persons_confirmation() {
    let unconfirmed = ValueFacts {
        changes_value: true,
        human_confirmed: false,
        ..no_approval()
    };
    let d = decide(&agent(), DrawingAction::SetDimension, &dim(), &unconfirmed);
    assert!(!d.allowed());
    assert_eq!(d.policies, vec!["authority.agent_value_needs_human"]);
    let err = d.into_result().expect_err("refused");
    assert_eq!(err.code, ErrorCode::PolicyDenied);
    assert!(
        err.error.contains("authority.agent_value_needs_human"),
        "{}",
        err.error
    );

    let confirmed = ValueFacts {
        changes_value: true,
        human_confirmed: true,
        ..no_approval()
    };
    assert!(decide(&agent(), DrawingAction::SetDimension, &dim(), &confirmed).allowed());
    assert!(decide(&human(), DrawingAction::SetDimension, &dim(), &unconfirmed).allowed());
    // A plan that moves nothing changes no value.
    let still = ValueFacts {
        changes_value: false,
        human_confirmed: false,
        ..no_approval()
    };
    assert!(decide(&agent(), DrawingAction::SetDimension, &dim(), &still).allowed());
}

/// authority.no_unsound_commit: nobody makes a sound sheet unsound; an
/// already-unsound sheet stays editable.
#[test]
fn nobody_commits_a_change_that_makes_the_sheet_unsound() {
    let breaks = SheetFacts {
        sound_after: false,
        ..quiet()
    };
    for p in [human(), agent()] {
        for a in [
            DrawingAction::Layout,
            DrawingAction::SetSheet,
            DrawingAction::SetScheme,
            DrawingAction::SetProjection,
            DrawingAction::AnnotateDimension,
        ] {
            let r = if a == DrawingAction::AnnotateDimension {
                dim()
            } else {
                sheet()
            };
            let d = decide(&p, a, &r, &breaks);
            assert!(!d.allowed(), "{:?} {:?}", p.kind, a);
            assert_eq!(d.policies, vec!["authority.no_unsound_commit"]);
        }
    }
    let already = SheetFacts {
        sound_before: false,
        sound_after: false,
        ..quiet()
    };
    assert!(decide(&agent(), DrawingAction::Layout, &sheet(), &already).allowed());
    assert!(decide(&agent(), DrawingAction::Layout, &sheet(), &quiet()).allowed());
}

/// authority.agent_suppression_needs_reason.
#[test]
fn an_agents_suppression_carries_its_reason() {
    let silent = SheetFacts {
        suppresses: true,
        reason_given: false,
        ..quiet()
    };
    let d = decide(&agent(), DrawingAction::AnnotateDimension, &dim(), &silent);
    assert_eq!(d.policies, vec!["authority.agent_suppression_needs_reason"]);
    let d = decide(&agent(), DrawingAction::Layout, &sheet(), &silent);
    assert!(!d.allowed());
    let reasoned = SheetFacts {
        reason_given: true,
        ..silent
    };
    assert!(decide(
        &agent(),
        DrawingAction::AnnotateDimension,
        &dim(),
        &reasoned
    )
    .allowed());
    assert!(decide(&human(), DrawingAction::AnnotateDimension, &dim(), &silent).allowed());
}

/// authority.sheet_approval_is_human, authority.sheet_approval_needs_login
/// and authority.approval_is_human. Mutation: delete either sheet-approval
/// forbid -> the agent's / the script's approval is permitted -> RED.
#[test]
fn approving_and_confirming_are_a_persons_acts() {
    let at_login = SheetApprovalFacts { logged_in: true };
    let d = decide(&agent(), DrawingAction::ApproveSheet, &sheet(), &at_login);
    assert!(!d.allowed());
    assert_eq!(d.policies, vec!["authority.sheet_approval_is_human"]);
    assert!(decide(&human(), DrawingAction::ApproveSheet, &sheet(), &at_login).allowed());
    let scripted = SheetApprovalFacts { logged_in: false };
    let d = decide(&human(), DrawingAction::ApproveSheet, &sheet(), &scripted);
    assert!(!d.allowed());
    assert_eq!(d.policies, vec!["authority.sheet_approval_needs_login"]);
    // Filling the title block's other fields is anyone's.
    assert!(decide(
        &agent(),
        DrawingAction::SetTitleBlock,
        &sheet(),
        &NoFacts {}
    )
    .allowed());

    let d = decide(
        &agent(),
        DrawingAction::CreateApproval,
        &dim(),
        &at_the_app(),
    );
    assert_eq!(d.policies, vec!["authority.approval_is_human"]);
    assert!(decide(
        &human(),
        DrawingAction::CreateApproval,
        &dim(),
        &at_the_app()
    )
    .allowed());
}

/// std.iso129_1.dimension_once: a change may not add a repeat dimension;
/// the refusal cites the clause.
#[test]
fn a_change_that_states_a_dimension_twice_is_refused_citing_iso_129() {
    let repeats = SheetFacts {
        redundant_after: 1,
        ..quiet()
    };
    let d = decide(&human(), DrawingAction::SetSheet, &sheet(), &repeats);
    assert_eq!(d.policies, vec!["std.iso129_1.dimension_once"]);
    assert_eq!(d.clauses[0].clause.as_deref(), Some("ISO 129-1 §5.1"));
    let err = d.into_result().expect_err("refused");
    assert!(err.error.contains("ISO 129-1"), "{}", err.error);
    // Fewer repeats than before is an improvement, not a breach.
    let fewer = SheetFacts {
        redundant_before: 2,
        redundant_after: 1,
        ..quiet()
    };
    assert!(decide(&agent(), DrawingAction::SetSheet, &sheet(), &fewer).allowed());
}

/// A person at the app, deciding a request someone else made, four-eyes off.
fn at_the_app() -> ApprovalActFacts {
    ApprovalActFacts {
        logged_in: true,
        four_eyes: false,
        decider_is_requester: false,
    }
}

/// authority.approval_needs_interactive_session: only a person signed in
/// approves or decides -- not an API key, even one minted for a person, and
/// not the dev bypass credential (decision (a), Varun 2026-12-08: approving
/// is a person's signature). Mutation: delete the forbid -> RED.
#[test]
fn approvals_come_only_from_an_interactive_person_session() {
    let scripted = ApprovalActFacts {
        logged_in: false,
        ..at_the_app()
    };
    for a in [DrawingAction::CreateApproval, DrawingAction::DecideApproval] {
        let d = decide(&human(), a, &dim(), &scripted);
        assert!(!d.allowed(), "{a:?}");
        assert_eq!(
            d.policies,
            vec!["authority.approval_needs_interactive_session"]
        );
        assert!(
            decide(&human(), a, &dim(), &at_the_app()).allowed(),
            "{a:?}"
        );
    }
    // The fact: an API key is not a login, whatever its principal kind; nor
    // is the dev bypass credential; nor no credential.
    let key = AuthInfo {
        is_api_key: true,
        ..auth(PrincipalKind::Human)
    };
    assert!(!logged_in(Some(&key)));
    assert!(logged_in(Some(&auth(PrincipalKind::Human))));
    assert!(!logged_in(None));
    let dev = AuthInfo {
        user_id: crate::auth_middleware::DEV_INSECURE_USER_ID.to_string(),
        session_id: Some("dev-session".to_string()),
        ..auth(PrincipalKind::Human)
    };
    assert!(!logged_in(Some(&dev)));
}

/// authority.four_eyes: with four-eyes on, the requester's own user may not
/// decide; another user may; with it off, anyone may. Mutation: drop
/// `context.four_eyes &&` -> the off case is refused -> RED.
#[test]
fn four_eyes_refuses_the_requesters_own_decision_only_when_on() {
    let own = ApprovalActFacts {
        decider_is_requester: true,
        ..at_the_app()
    };
    assert!(decide(&human(), DrawingAction::DecideApproval, &dim(), &own).allowed());
    let own_on = ApprovalActFacts {
        four_eyes: true,
        ..own
    };
    let d = decide(&human(), DrawingAction::DecideApproval, &dim(), &own_on);
    assert_eq!(d.policies, vec!["authority.four_eyes"]);
    let other_on = ApprovalActFacts {
        four_eyes: true,
        ..at_the_app()
    };
    assert!(decide(&human(), DrawingAction::DecideApproval, &dim(), &other_on).allowed());
    assert!(four_eyes_from(
        |k| (k == "ROSHERA_FOUR_EYES").then(|| "1".to_string())
    ));
    assert!(!four_eyes_from(|_| None));
    assert!(!four_eyes_from(
        |k| (k == "ROSHERA_FOUR_EYES").then(|| "0".to_string())
    ));
}

/// A person's stated reason lifts a drafting standard (std.*), never an
/// authority rule, never for an agent. Mutation: drop the `unless` from
/// dimension_once.cedar -> the waived case is refused -> RED.
#[test]
fn a_persons_waiver_lifts_a_standard_and_nothing_else() {
    let repeats = SheetFacts {
        redundant_after: 1,
        ..quiet()
    };
    let waived = SheetFacts {
        waiver_given: true,
        ..repeats
    };
    assert!(!decide(&human(), DrawingAction::Layout, &sheet(), &repeats).allowed());
    assert!(decide(&human(), DrawingAction::Layout, &sheet(), &waived).allowed());
    let d = decide(&agent(), DrawingAction::Layout, &sheet(), &waived);
    assert_eq!(d.policies, vec!["std.iso129_1.dimension_once"]);
    let breaks = SheetFacts {
        sound_after: false,
        waiver_given: true,
        ..quiet()
    };
    let d = decide(&human(), DrawingAction::Layout, &sheet(), &breaks);
    assert_eq!(d.policies, vec!["authority.no_unsound_commit"]);
}

/// Every decision carries the digest of the rule bundle that made it: the
/// SHA-256 of the schema and the policy files, which changes when any rule's
/// text does. Mutation: hash the schema alone -> the edited-rule digest
/// equals the shipped one -> RED.
#[test]
fn every_decision_carries_the_rule_bundle_digest() {
    let e = engine().expect("policy loads");
    let shipped = bundle_digest(SCHEMA_SRC, POLICY_FILES);
    assert_eq!(e.digest(), shipped);
    assert_eq!(shipped.len(), 64);
    assert!(shipped.chars().all(|c| c.is_ascii_hexdigit()));
    let mut edited: Vec<(&str, String)> = POLICY_FILES
        .iter()
        .map(|(f, t)| (*f, (*t).to_string()))
        .collect();
    edited[0].1 = edited[0]
        .1
        .replace("authority.agent_value_needs_human", "authority.renamed");
    let edited_refs: Vec<(&str, &str)> = edited.iter().map(|(f, t)| (*f, t.as_str())).collect();
    assert_ne!(
        bundle_digest(SCHEMA_SRC, &edited_refs),
        shipped,
        "an edited rule shows"
    );
    let d = decide(&agent(), DrawingAction::Rename, &sheet(), &NoFacts {});
    assert_eq!(d.bundle_digest, shipped);
    assert_eq!(d.facet()["bundle_digest"], shipped);
}

/// A permit names the permits that applied, and stamps the event.
#[test]
fn a_permit_is_recorded_on_the_event() {
    let d = decide(&agent(), DrawingAction::Rename, &sheet(), &NoFacts {});
    assert!(d.allowed());
    assert_eq!(d.policies, vec!["authority.agent_may_arrange"]);
    let op = d.stamp(RecordedOperation::new("drawing.rename"));
    let facet = op.facets.to_json();
    assert_eq!(facet[POLICY_FACET]["decision"], "allow");
    assert_eq!(facet[POLICY_FACET]["principal"]["kind"], "agent");
    assert_eq!(facet[POLICY_FACET]["action"], "rename");
}

fn headers(agent: Option<&str>) -> HeaderMap {
    let mut h = HeaderMap::new();
    if let Some(a) = agent {
        h.insert("x-roshera-agent", HeaderValue::from_str(a).expect("header"));
    }
    h
}

fn auth(principal: PrincipalKind) -> AuthInfo {
    AuthInfo {
        user_id: "user_x".to_string(),
        session_id: None,
        permissions: Vec::new(),
        roles: Vec::new(),
        is_api_key: false,
        principal,
        rejected_credential: None,
    }
}

/// The principal comes from the identity the server already has: a person
/// only with a human credential and no agent header; the header only ever
/// makes a caller an agent; an unknown credential kind is not a person.
#[test]
fn the_principal_is_derived_from_the_credential_and_the_agent_header() {
    let h = Principal::of_request(Some(&auth(PrincipalKind::Human)), &headers(None));
    assert_eq!(
        (h.kind, h.basis),
        (PrincipalType::Human, "credential_human")
    );
    let a = Principal::of_request(Some(&auth(PrincipalKind::Human)), &headers(Some("Claude")));
    assert_eq!((a.kind, a.basis), (PrincipalType::Agent, "agent_header"));
    assert_eq!(a.agent.as_deref(), Some("Claude"));
    let k = Principal::of_request(
        Some(&auth(PrincipalKind::Agent {
            model: "goose:sonnet".to_string(),
        })),
        &headers(None),
    );
    assert_eq!(
        (k.kind, k.basis),
        (PrincipalType::Agent, "credential_agent")
    );
    let u = Principal::of_request(Some(&auth(PrincipalKind::Unspecified)), &headers(None));
    assert_eq!(u.kind, PrincipalType::Agent);
    let blank = Principal::of_request(Some(&auth(PrincipalKind::Human)), &headers(Some("  ")));
    assert_eq!(
        blank.kind,
        PrincipalType::Human,
        "an empty header names no agent"
    );
    let none = Principal::of_request(None, &headers(None));
    assert_eq!(none.kind, PrincipalType::Agent);
}

/// Rules audit B4: a person's value change, part edit and standards waiver
/// are a person's acts at a login session; the same person's API key is a
/// script. Mutation: delete `authority.person_value_needs_login`,
/// `authority.person_part_edit_needs_login` or the `context.logged_in` of
/// the std waiver -> the scripted case is permitted -> RED.
#[test]
fn a_persons_api_key_is_a_script() {
    let script = Principal {
        logged_in: false,
        basis: "credential_human",
        ..human()
    };
    let value = ValueFacts {
        logged_in: false,
        ..no_approval()
    };
    let d = decide(&script, DrawingAction::Mould, &param(), &value);
    assert_eq!(d.policies, vec!["authority.person_value_needs_login"]);
    assert!(decide(&human(), DrawingAction::Mould, &param(), &no_approval()).allowed());
    // A value the plan leaves where it is changes nothing.
    let still = ValueFacts {
        changes_value: false,
        logged_in: false,
        ..no_approval()
    };
    assert!(decide(&script, DrawingAction::SetDimension, &dim(), &still).allowed());

    let feature = Resource::Feature {
        branch: "main".to_string(),
        steps: "3".to_string(),
    };
    for a in [DrawingAction::Resketch, DrawingAction::SuppressFeature] {
        let d = decide(&script, a, &feature, &PartEditFacts { logged_in: false });
        assert_eq!(d.policies, vec!["authority.person_part_edit_needs_login"]);
        assert!(decide(&human(), a, &feature, &PartEditFacts { logged_in: true }).allowed());
    }

    let waived_by_script = SheetFacts {
        redundant_after: 1,
        waiver_given: true,
        logged_in: false,
        ..quiet()
    };
    let d = decide(&script, DrawingAction::Layout, &sheet(), &waived_by_script);
    assert_eq!(d.policies, vec!["std.iso129_1.dimension_once"]);
}

/// Rules audit B7: with four-eyes on, an approval is not used by the user
/// who decided it -- a direct approval included. Mutation: drop the
/// `approver_is_user` disjunct from `authority.four_eyes` -> RED.
#[test]
fn four_eyes_holds_an_approval_at_use() {
    let own = ValueFacts {
        human_confirmed: true,
        four_eyes: true,
        approver_is_user: true,
        ..no_approval()
    };
    for (a, r) in [
        (DrawingAction::SetDimension, dim()),
        (DrawingAction::Mould, param()),
    ] {
        let d = decide(&agent(), a, &r, &own);
        assert_eq!(d.policies, vec!["authority.four_eyes"], "{a:?}");
        let other = ValueFacts {
            approver_is_user: false,
            ..own
        };
        assert!(decide(&agent(), a, &r, &other).allowed(), "{a:?}");
        let off = ValueFacts {
            four_eyes: false,
            ..own
        };
        assert!(decide(&agent(), a, &r, &off).allowed(), "{a:?}");
    }
}

/// Rules audit B8 and B3: shipping a known defect and rewriting a branch
/// other than main are not an agent's in the shipped bundle (Cedar's default
/// deny), and an installation opens them with a permit of its own -- which
/// can never open main, nor drop a target (the forbids still win). RED
/// before: `part_graph.history_rewrite_needs_person` forbade agents on every
/// branch, so no installation permit could open an Explore branch; and the
/// export escape was no decision at all. Mutation: drop
/// `when { context.on_main }` from that forbid -> the tuned off-main rewrite
/// is refused -> RED.
#[test]
fn installation_permits_open_drafts_and_explore_branches_never_main() {
    const INSTALLATION: &str = r#"
@id("installation.agent_may_ship_draft")
permit (principal is Roshera::Agent, action == Roshera::Action::"ship_known_defect", resource);

@id("installation.explore_mode_rewrite")
permit (
    principal is Roshera::Agent,
    action in [Roshera::Action::"truncate_history", Roshera::Action::"clear_history"],
    resource
)
when { !context.on_main };
"#;
    let shipped = engine().expect("policy loads");
    let mut files: Vec<(&'static str, &'static str)> = POLICY_FILES.to_vec();
    files.push(("installation.cedar", INSTALLATION));
    let tuned = load_from(SCHEMA_SRC, &files).expect("the tuned bundle loads");

    let artifact = Resource::Artifact("mesh/STL".to_string());
    let defect = KnownDefectFacts {
        unsound: true,
        layout_failed: false,
        logged_in: true,
    };
    // A person ships a known defect only signed in (tier 1): their API key,
    // or the dev bypass, is refused by the one rule, and `human_may_edit`
    // no longer permits it beside `release.person_may_ship_known_defect`.
    let scripted = Principal {
        logged_in: false,
        ..human()
    };
    let unsigned = KnownDefectFacts {
        logged_in: false,
        ..defect
    };
    let d = ask(
        shipped,
        &scripted,
        DrawingAction::ShipKnownDefect,
        &artifact,
        &unsigned,
    );
    assert_eq!(d.policies, vec!["release.known_defect_needs_login"]);
    let allowed = ask(
        shipped,
        &human(),
        DrawingAction::ShipKnownDefect,
        &artifact,
        &defect,
    );
    assert_eq!(
        allowed.policies,
        vec!["release.person_may_ship_known_defect"],
        "one rule permits it"
    );
    let d = ask(
        shipped,
        &agent(),
        DrawingAction::ShipKnownDefect,
        &artifact,
        &defect,
    );
    assert_eq!(d.policies, vec!["default_deny"]);
    assert!(ask(
        shipped,
        &human(),
        DrawingAction::ShipKnownDefect,
        &artifact,
        &defect
    )
    .allowed());
    assert!(ask(
        &tuned,
        &agent(),
        DrawingAction::ShipKnownDefect,
        &artifact,
        &defect
    )
    .allowed());

    let side = Resource::History("explore-1".to_string());
    let off_main = HistoryFacts {
        drops_target_events: false,
        on_main: false,
    };
    for a in [DrawingAction::TruncateHistory, DrawingAction::ClearHistory] {
        let d = ask(shipped, &agent(), a, &side, &off_main);
        assert_eq!(d.policies, vec!["default_deny"], "{a:?}");
        assert!(
            ask(&tuned, &agent(), a, &side, &off_main).allowed(),
            "{a:?}"
        );
        let main = HistoryFacts {
            on_main: true,
            ..off_main
        };
        let d = ask(
            &tuned,
            &agent(),
            a,
            &Resource::History("main".to_string()),
            &main,
        );
        assert_eq!(
            d.policies,
            vec!["part_graph.history_rewrite_needs_person"],
            "{a:?}"
        );
        let drops = HistoryFacts {
            drops_target_events: true,
            ..off_main
        };
        let d = ask(&tuned, &agent(), a, &side, &drops);
        assert_eq!(d.policies, vec!["part_graph.history_keeps_target"], "{a:?}");
        // A person rewrites main.
        assert!(ask(
            shipped,
            &human(),
            a,
            &Resource::History("main".to_string()),
            &main
        )
        .allowed());
    }
}

/// One decision by `e` (the shipped or a tuned bundle).
fn ask<F: Serialize>(
    e: &PolicyEngine,
    p: &Principal,
    a: DrawingAction,
    r: &Resource,
    f: &F,
) -> PolicyDecision {
    e.authorize(p, a, r, f)
        .expect("a well-formed request is decided")
}

/// Rules audit B10: anyone authors GD&T; confirming it is a person's act at
/// a login session. Mutation: delete `gdt.confirmation_is_human` or
/// `gdt.confirmation_needs_login` -> RED.
#[test]
fn gdt_is_proposed_by_anyone_and_confirmed_by_a_person() {
    let item = Resource::GdtItem("document/0/datum/A".to_string());
    let at_login = GdtFacts { logged_in: true };
    for a in [
        DrawingAction::DesignateDatum,
        DrawingAction::AuthorFcf,
        DrawingAction::SetTolerance,
    ] {
        assert!(decide(&agent(), a, &item, &at_login).allowed(), "{a:?}");
        assert!(decide(&human(), a, &item, &at_login).allowed(), "{a:?}");
    }
    let d = decide(&agent(), DrawingAction::ConfirmGdt, &item, &at_login);
    assert!(!d.allowed());
    assert_eq!(d.policies, vec!["gdt.confirmation_is_human"]);
    let scripted = GdtFacts { logged_in: false };
    let d = decide(&human(), DrawingAction::ConfirmGdt, &item, &scripted);
    assert!(!d.allowed());
    assert_eq!(d.policies, vec!["gdt.confirmation_needs_login"]);
    assert!(decide(&human(), DrawingAction::ConfirmGdt, &item, &at_login).allowed());
}

/// The sheet feedback says loudly when completeness is lost.
#[test]
fn feedback_names_lost_completeness_and_the_dimensions_left_off() {
    use geometry_engine::drawing::{DimensionOmission, OmissionReason};
    let omission = DimensionOmission {
        view: "FRONT".to_string(),
        owner_view: Some(0),
        key: Some("k1".to_string()),
        kind: "length".to_string(),
        label: "42".to_string(),
        value: 42.0,
        unit: "mm".to_string(),
        entities: Vec::new(),
        pid: None,
        reason: OmissionReason::NotPlaced,
        waiver: None,
    };
    let before = sheet::SheetReading {
        sound: true,
        complete: true,
        redundant: 0,
        omitted: Vec::new(),
    };
    let after = sheet::SheetReading {
        sound: true,
        complete: false,
        redundant: 0,
        omitted: vec![omission],
    };
    let fb = sheet::feedback(&before, &after);
    assert_eq!(fb["completeness_lost"], true);
    assert_eq!(fb["newly_unplaced"][0]["label"], "42");
    assert!(fb["note"].as_str().unwrap().contains("NO LONGER COMPLETE"));
    let same = sheet::feedback(&before, &before);
    assert_eq!(same["note"], "the certificate is unchanged");
}

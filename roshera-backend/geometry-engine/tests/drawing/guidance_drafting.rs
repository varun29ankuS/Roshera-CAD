// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The drafting and process checks: where the primary datum is and whether
//! the next datums take away the freedom it leaves, whether every position
//! on the part is located on the sheet, and what the decided process cannot
//! make as drawn.

use geometry_engine::drawing::dimensioning::standard_drawing_auto;
use geometry_engine::drawing::sheet_certificate::certify_drawing;
use geometry_engine::gdt::FeatureTarget;
use geometry_engine::guidance::{
    builtin, check, evaluate, part_facts, part_facts_with_process, sheet_inputs, Actor, Decision,
    DecisionTopic, DfmReading, Evidence, Facts, Finding, Grade, PartFacts, SheetInputs,
};
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::revolve::{revolve_meridian, RevolveOptions};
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

/// A 100 x 60 x 20 block centred on the origin.
fn block() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let s = solid(TopologyBuilder::new(&mut m).create_box_3d(100.0, 60.0, 20.0));
    (m, s)
}

/// A solid of revolution about Z from its `(r, z)` meridian.
fn revolved(meridian: &[(f64, f64)]) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let s = revolve_meridian(
        &mut m,
        meridian,
        RevolveOptions {
            axis_origin: Point3::new(0.0, 0.0, 0.0),
            axis_direction: Vector3::new(0.0, 0.0, 1.0),
            angle: std::f64::consts::TAU,
            segments: 96,
            ..Default::default()
        },
    )
    .expect("revolve");
    (m, s)
}

/// A stepped shaft: Ø30 x 120 then Ø20 x 40, axis Z from z = 0.
fn stepped_shaft() -> (BRepModel, SolidId) {
    revolved(&[
        (15.0, 0.0),
        (15.0, 120.0),
        (10.0, 120.0),
        (10.0, 160.0),
        (0.0, 160.0),
        (0.0, 0.0),
    ])
}

/// A Ø40 x 60 cylinder, axis Z from z = 0.
fn round_bar() -> (BRepModel, SolidId) {
    revolved(&[(20.0, 0.0), (20.0, 60.0), (0.0, 60.0), (0.0, 0.0)])
}

/// EN 1092-1 DN100 PN16 weld neck (the fixture of `drawing_turned_profile`):
/// axis Z, raised face Ø158 x 2 at z = 0, plate Ø220 to z = 22, hub Ø131 to
/// Ø114.3 at z = 48, weld end to z = 54, Ø107.1 bore; 8 x Ø18 on PCD 180.
fn dn100_weld_neck() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let (r_bore, r_rf, r_od) = (107.1 / 2.0, 158.0 / 2.0, 220.0 / 2.0);
    let (r_hub, r_weld) = (131.0 / 2.0, 114.3 / 2.0);
    let meridian = [
        (r_bore, 0.0),
        (r_rf, 0.0),
        (r_rf, 2.0),
        (r_od, 2.0),
        (r_od, 22.0),
        (r_hub, 22.0),
        (r_weld, 48.0),
        (r_weld, 54.0),
        (r_bore, 54.0),
    ];
    let opts = RevolveOptions {
        axis_origin: Point3::new(0.0, 0.0, 0.0),
        axis_direction: Vector3::new(0.0, 0.0, 1.0),
        angle: std::f64::consts::TAU,
        segments: 96,
        ..Default::default()
    };
    let mut s = revolve_meridian(&mut m, &meridian, opts).expect("revolve the weld neck");
    for k in 0..8 {
        let a = (22.5 + 45.0 * k as f64).to_radians();
        let hole = solid(TopologyBuilder::new(&mut m).create_cylinder_3d(
            Point3::new(90.0 * a.cos(), 90.0 * a.sin(), -1.0),
            Vector3::Z,
            9.0,
            30.0,
        ));
        s = boolean_operation(
            &mut m,
            s,
            hole,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("drill a bolt hole");
    }
    (m, s)
}

/// The face of `pf` whose kind is `kind` and whose centroid satisfies `at`.
fn face(pf: &PartFacts, kind: &str, at: impl Fn([f64; 3]) -> bool) -> u32 {
    let hits: Vec<u32> = pf
        .faces
        .iter()
        .filter(|f| f.kind == kind && at(f.centroid))
        .map(|f| f.id)
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "fixture: one {kind} face there, got {hits:?}"
    );
    hits[0]
}

/// Designate datum `label` on face `f` of solid `s`, as the `gdt_datum`
/// route does (the part's datum reference frame); a label already designated
/// is moved to `f`.
fn datum(m: &mut BRepModel, s: SolidId, label: &str, f: u32) {
    let exists = m
        .drf
        .get(&s)
        .is_some_and(|d| d.datum_by_label(label).is_some());
    if exists {
        m.gdt_update_datum(s, label, None, Some(FeatureTarget::Face(f)))
            .expect("move the datum");
    } else {
        m.gdt_designate_datum(s, label, FeatureTarget::Face(f))
            .expect("designate the datum");
    }
}

fn frames(orders: &[&[&str]]) -> SheetInputs {
    SheetInputs {
        has_sheet: true,
        datum_refs: orders
            .iter()
            .flat_map(|o| o.iter().map(|l| l.to_string()))
            .collect(),
        frame_orders: orders
            .iter()
            .map(|o| o.iter().map(|l| l.to_string()).collect())
            .collect(),
        ..SheetInputs::default()
    }
}

fn facts(part: PartFacts, sheet: SheetInputs, evidence: Evidence) -> Facts {
    Facts {
        part: Some(part),
        sheet,
        evidence,
        plan_confirmed: false,
        lifecycle: None,
        profile: None,
    }
}

fn datum_params() -> serde_json::Value {
    serde_json::json!({ "margin": 0.8, "shaft_ld": 2.0, "flange_ld": 1.0 })
}

fn run(name: &str, f: &Facts, params: &serde_json::Value) -> Vec<Finding> {
    check(name).unwrap_or_else(|| panic!("no check {name}"))(f, params)
}

fn decision(topic: DecisionTopic, value: serde_json::Value, reason: &str) -> Decision {
    Decision {
        topic,
        value,
        reason: reason.to_string(),
        by: Actor::Agent("claude".to_string()),
        at: "2026-12-04T00:00:00Z".to_string(),
    }
}

/// Datum A on a 60 x 20 end face of a block whose largest flat is 100 x 60:
/// the check names the largest flat and proposes datum A there.
///
/// Mutation: `margin` 0 -> no face is under it -> no finding -> RED.
#[test]
fn datum_a_on_a_small_face_of_a_block_points_at_the_largest_flat() {
    let (mut m, s) = block();
    let pf0 = part_facts(&m, s).expect("facts");
    let end = face(&pf0, "plane", |c| (c[0] - 50.0).abs() < 1e-6);
    let top = face(&pf0, "plane", |c| (c[2] - 10.0).abs() < 1e-6);
    let bottom = face(&pf0, "plane", |c| (c[2] + 10.0).abs() < 1e-6);
    datum(&mut m, s, "A", end);
    let pf = part_facts(&m, s).expect("facts");
    let found = run(
        "datum_a",
        &facts(pf, SheetInputs::default(), Evidence::default()),
        &datum_params(),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, "not_the_seat");
    assert_eq!(found[0].values["p"], "A");
    assert_eq!(found[0].values["f"], end.to_string());
    let c: u32 = found[0].values["c"].parse().expect("face id");
    assert!(c == top || c == bottom, "{c}");
    // Datum A exists, so the call MOVES it (designating it again is refused
    // as a duplicate label).
    assert!(found[0].calls.iter().any(|k| k.tool == "gdt_datum_update"
        && k.args["face_id"] == serde_json::json!(c)
        && k.args["label"] == "A"));
}

/// A shaft (160 long over Ø30, L/D 5.3) with its primary datum on an end
/// face: the check points at the journal's axis.
#[test]
fn a_shaft_with_a_plane_primary_datum_points_at_the_journal_axis() {
    let (mut m, s) = stepped_shaft();
    let pf0 = part_facts(&m, s).expect("facts");
    assert!(pf0.turned_axis.is_some(), "the shaft is turned");
    let ld = pf0.turned_ld.expect("L/D");
    assert!((ld - 160.0 / 30.0).abs() < 1e-3, "{ld}");
    let end = face(&pf0, "plane", |c| c[2].abs() < 1e-6);
    datum(&mut m, s, "A", end);
    let pf = part_facts(&m, s).expect("facts");
    let found = run(
        "datum_a",
        &facts(pf, SheetInputs::default(), Evidence::default()),
        &datum_params(),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, "turned_on_a_plane");
    assert_eq!(found[0].values["d"], "30");
}

/// A flange seated on its face, frames "B A" as in ISO 5458 Figure 2 a): the
/// face primary, the bore's axis secondary, is the standard system -- no
/// finding.
///
/// Mutation: `shaft_ld` 0 (every turned part a shaft) -> RED.
#[test]
fn a_flange_seated_on_its_face_is_not_nudged() {
    let (mut m, s) = dn100_weld_neck();
    let pf0 = part_facts(&m, s).expect("facts");
    let ld = pf0.turned_ld.expect("the flange is turned");
    assert!(ld <= 1.0, "a flange: L/D {ld}");
    let plate_back = face(&pf0, "plane", |c| (c[2] - 22.0).abs() < 1e-6);
    let bore = pf0
        .faces
        .iter()
        .find(|f| f.kind == "cylinder" && f.radius.is_some_and(|r| (r - 107.1 / 2.0).abs() < 1e-6))
        .map(|f| f.id)
        .expect("the bore");
    datum(&mut m, s, "B", plate_back);
    datum(&mut m, s, "A", bore);
    let pf = part_facts(&m, s).expect("facts");
    let f = facts(pf, frames(&[&["B", "A"]]), Evidence::default());
    assert!(run("datum_a", &f, &datum_params()).is_empty());
    assert!(run("datum_order", &f, &serde_json::json!({})).is_empty());
}

/// A Ø40 x 60 bar (L/D 1.5) with a plane primary datum: neither shaft nor
/// flange, so the rule only asks which it is held by -- inform.
#[test]
fn a_turned_part_between_shaft_and_flange_only_informs() {
    let (mut m, s) = round_bar();
    let pf0 = part_facts(&m, s).expect("facts");
    let ld = pf0.turned_ld.expect("turned");
    assert!((ld - 1.5).abs() < 1e-3, "{ld}");
    let end = face(&pf0, "plane", |c| c[2].abs() < 1e-6);
    datum(&mut m, s, "A", end);
    let pf = part_facts(&m, s).expect("facts");
    let f = facts(pf, SheetInputs::default(), Evidence::default());
    let found = run("datum_a", &f, &datum_params());
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, "turned_which_seat");
    let book = builtin().expect("rulebook");
    let v: Vec<_> = evaluate(book, &f, Some(&["drafting"]))
        .into_iter()
        .filter(|v| v.rule == "draft.primary_datum_is_the_seat")
        .collect();
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].grade, Grade::Inform);
}

/// No datum yet, two flats of one size: ask which the part seats on.
#[test]
fn two_equal_flats_and_no_datum_ask_which_and_why() {
    let (m, s) = block();
    let pf = part_facts(&m, s).expect("facts");
    let found = run(
        "datum_a",
        &facts(pf, SheetInputs::default(), Evidence::default()),
        &datum_params(),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, "two_candidates");
    assert!(found[0].calls.iter().any(|c| c.tool == "guidance_decide"));
}

/// A stated reason for the datum, naming the face it is on, turns the
/// finding into inform and quotes the reason.
///
/// Mutation: drop the reasoned path -> the finding stays not_the_seat -> RED.
#[test]
fn a_stated_reason_turns_the_datum_finding_into_inform() {
    let (mut m, s) = block();
    let pf0 = part_facts(&m, s).expect("facts");
    let end = face(&pf0, "plane", |c| (c[0] - 50.0).abs() < 1e-6);
    datum(&mut m, s, "A", end);
    let pf = part_facts(&m, s).expect("facts");
    let evidence = Evidence {
        decisions: vec![decision(
            DecisionTopic::Datum,
            serde_json::json!({ "label": "A", "face_id": end }),
            "it bolts to the frame on this end",
        )],
        ..Evidence::default()
    };
    let f = facts(pf, SheetInputs::default(), evidence);
    let found = run("datum_a", &f, &datum_params());
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        found[0].reasoned.as_deref(),
        Some("it bolts to the frame on this end")
    );
    let book = builtin().expect("rulebook");
    let v: Vec<_> = evaluate(book, &f, Some(&["drafting"]))
        .into_iter()
        .filter(|v| v.rule == "draft.primary_datum_is_the_seat")
        .collect();
    assert_eq!(v[0].grade, Grade::Inform);
    assert!(
        v[0].text.contains("your reason: it bolts to the frame"),
        "{}",
        v[0].text
    );
}

/// Datum B parallel to datum A takes away nothing A left; square to it, it
/// does.
///
/// Mutation: invert the parallel test -> the perpendicular B is flagged and
/// the parallel one is not -> RED.
#[test]
fn datum_b_parallel_to_a_is_flagged_and_perpendicular_is_not() {
    let (mut m, s) = block();
    let pf0 = part_facts(&m, s).expect("facts");
    let top = face(&pf0, "plane", |c| (c[2] - 10.0).abs() < 1e-6);
    let bottom = face(&pf0, "plane", |c| (c[2] + 10.0).abs() < 1e-6);
    let end = face(&pf0, "plane", |c| (c[0] - 50.0).abs() < 1e-6);
    datum(&mut m, s, "A", top);
    datum(&mut m, s, "B", bottom);
    let pf = part_facts(&m, s).expect("facts");
    let found = run(
        "datum_order",
        &facts(pf, frames(&[&["A", "B"]]), Evidence::default()),
        &serde_json::json!({}),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, "parallel");
    assert_eq!(
        (
            found[0].values["label"].as_str(),
            found[0].values["other"].as_str()
        ),
        ("B", "A")
    );

    datum(&mut m, s, "B", end);
    let pf = part_facts(&m, s).expect("facts");
    let found = run(
        "datum_order",
        &facts(pf, frames(&[&["A", "B"]]), Evidence::default()),
        &serde_json::json!({}),
    );
    assert!(found.is_empty(), "{found:?}");
}

/// Frames "D A B": D is the primary datum, so the seat check runs on D.
#[test]
fn the_primary_datum_is_the_first_letter_in_the_frames_not_the_letter_a() {
    let (mut m, s) = block();
    let pf0 = part_facts(&m, s).expect("facts");
    let top = face(&pf0, "plane", |c| (c[2] - 10.0).abs() < 1e-6);
    let end = face(&pf0, "plane", |c| (c[0] - 50.0).abs() < 1e-6);
    let side = face(&pf0, "plane", |c| (c[1] - 30.0).abs() < 1e-6);
    datum(&mut m, s, "A", top);
    datum(&mut m, s, "B", side);
    datum(&mut m, s, "D", end);
    let pf = part_facts(&m, s).expect("facts");
    let found = run(
        "datum_a",
        &facts(pf, frames(&[&["D", "A", "B"]]), Evidence::default()),
        &datum_params(),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, "not_the_seat");
    assert_eq!(found[0].values["p"], "D");
}

/// Orientation tolerances usually need only one or two datums (IS 10721 §8):
/// two perpendicular planes ask for a third only when a position tolerance
/// references the system.
#[test]
fn orientation_tolerances_alone_never_ask_for_a_third_datum() {
    let (mut m, s) = block();
    let pf0 = part_facts(&m, s).expect("facts");
    let top = face(&pf0, "plane", |c| (c[2] - 10.0).abs() < 1e-6);
    let end = face(&pf0, "plane", |c| (c[0] - 50.0).abs() < 1e-6);
    datum(&mut m, s, "A", top);
    datum(&mut m, s, "B", end);
    let pf = part_facts(&m, s).expect("facts");
    let mut sheet = frames(&[&["A", "B"]]);
    assert!(run(
        "datum_order",
        &facts(pf.clone(), sheet.clone(), Evidence::default()),
        &serde_json::json!({})
    )
    .is_empty());
    sheet.has_position_tolerance = true;
    let found = run(
        "datum_order",
        &facts(pf, sheet, Evidence::default()),
        &serde_json::json!({}),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, "no_tertiary");
}

/// The weld neck's automatic sheet with one length taken off leaves a
/// station located by nothing: the finding names its axis and the summary
/// line of the first group.
#[test]
fn an_unlocated_station_names_its_axis_and_first_group() {
    let (m, s) = dn100_weld_neck();
    let full = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("auto sheet");
    let lengths: Vec<(usize, usize)> = full
        .views
        .iter()
        .enumerate()
        .flat_map(|(vi, v)| {
            v.dimensions
                .iter()
                .enumerate()
                .filter(|(_, d)| d.kind == "length")
                .map(move |(di, _)| (vi, di))
        })
        .collect();
    assert!(!lengths.is_empty(), "fixture: the sheet states lengths");
    let (sheet, cert) = lengths
        .iter()
        .find_map(|&(vi, di)| {
            let mut sheet = full.clone();
            sheet.views[vi].dimensions.remove(di);
            let cert = certify_drawing(&m, &sheet);
            let open = cert
                .station_completeness
                .as_ref()
                .is_some_and(|st| !st.all_located());
            open.then_some((sheet, cert))
        })
        .expect("taking one length off leaves a station unlocated");
    let pf = part_facts(&m, s).expect("facts");
    let inputs = sheet_inputs(&sheet, Some(&cert));
    let stations = inputs
        .stations
        .clone()
        .expect("the certificate read the station graph");
    let found = run(
        "unlocated_stations",
        &facts(pf, inputs, Evidence::default()),
        &serde_json::json!({}),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    let missing_axes: Vec<&str> = stations
        .per_axis
        .iter()
        .filter(|a| !a.missing.is_empty())
        .map(|a| a.axis.as_str())
        .collect();
    for a in &missing_axes {
        assert!(found[0].values["axes"].contains(a), "{:?}", found[0].values);
    }
    let first = &found[0].values["first"];
    assert!(first.contains("located by nothing"), "{first}");
    assert!(stations.summary.contains(first), "{first}");
}

/// A block with a pocket cut into its bottom, made on a 3-axis mill: the
/// CNC pack runs, and each finding carries its rule's own provenance.
#[test]
fn a_cnc_process_decision_runs_the_cnc_pack_and_carries_its_provenance() {
    let mut m = BRepModel::new();
    let block = solid(TopologyBuilder::new(&mut m).create_box_3d(100.0, 60.0, 20.0));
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
        block,
        pocket,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("pocket");
    let pf = part_facts_with_process(&m, s, Some("cnc_3_axis")).expect("facts");
    let Some(DfmReading::Verdicts(verdicts)) = &pf.dfm else {
        panic!("the CNC pack ran: {:?}", pf.dfm);
    };
    assert!(
        verdicts.iter().all(|v| v.rule.starts_with("cnc.")),
        "{verdicts:?}"
    );
    let evidence = Evidence {
        decisions: vec![decision(
            DecisionTopic::Process,
            serde_json::json!("cnc_3_axis"),
            "milled from plate",
        )],
        ..Evidence::default()
    };
    let found = run(
        "dfm_pack",
        &facts(pf.clone(), SheetInputs::default(), evidence),
        &serde_json::json!({}),
    );
    assert!(!found.is_empty(), "sharp pocket corners: {verdicts:?}");
    for f in &found {
        let rule = &f.values["rule"];
        let v = verdicts
            .iter()
            .find(|v| &v.rule == rule)
            .expect("its verdict");
        let src = f.source_override.as_ref().expect("the rule's own source");
        assert_eq!(src[0].provenance, v.provenance);
    }

    let fdm = part_facts_with_process(&m, s, Some("fdm")).expect("facts");
    assert!(
        matches!(fdm.dfm, Some(DfmReading::Unverifiable(_))),
        "the FDM pack has no default parameters: {:?}",
        fdm.dfm
    );
}

/// No process decided: no pack runs and no process finding is made.
#[test]
fn no_process_decision_runs_no_pack() {
    let (m, s) = block();
    let pf = part_facts_with_process(&m, s, None).expect("facts");
    assert_eq!(pf.dfm, None);
    assert!(run(
        "dfm_pack",
        &facts(pf, SheetInputs::default(), Evidence::default()),
        &serde_json::json!({})
    )
    .is_empty());
}

/// The flange exception's standard (IS 13099 §4.4 ≡ ISO 5458) rides only on
/// the flange's own finding -- a flange-shaped part whose plane primary is
/// not square to its axis -- never as a source of the whole rule; and the
/// station rule cites IS 11669 §3.2.1 alone (§3.2.8 is its guidance's
/// nuance, not a source). Review fix 13.
///
/// Mutation: drop the flange `source_override` -> the finding carries the
/// rule's sources only -> RED.
#[test]
fn the_flange_standard_rides_only_on_the_flange_finding() {
    let book = builtin().expect("rulebook");
    let rule = |id: &str| book.rules.iter().find(|r| r.id == id).expect("rule");
    let cites = |sources: &[geometry_engine::guidance::RuleSource], d: &str, c: &str| {
        sources.iter().any(|s| {
            matches!(&s.provenance,
                geometry_engine::dfm::provenance::RuleProvenance::Standard { designation, clause, .. }
                    if designation == d && clause.as_deref() == Some(c))
        })
    };
    assert!(!cites(
        &rule("draft.primary_datum_is_the_seat").sources,
        "IS 13099",
        "4.4"
    ));
    let locate = &rule("draft.locate_every_station").sources;
    assert!(cites(locate, "IS 11669", "3.2.1"));
    assert!(!cites(locate, "IS 11669", "3.2.8"));

    // A Ø100 x 20 disc (a flange shape) with a flat milled along its side.
    let (mut m, disc) = revolved(&[(50.0, 0.0), (50.0, 20.0), (0.0, 20.0), (0.0, 0.0)]);
    let cutter = solid(TopologyBuilder::new(&mut m).create_box_3d(40.0, 40.0, 40.0));
    transform_solid(
        &mut m,
        cutter,
        Matrix4::from_translation(&Vector3::new(65.0, 0.0, 10.0)),
        TransformOptions::default(),
    )
    .expect("place the cutter");
    let s = boolean_operation(
        &mut m,
        disc,
        cutter,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("mill the flat");
    let pf0 = part_facts(&m, s).expect("facts");
    assert!(
        pf0.turned_ld.is_some_and(|ld| ld <= 1.0),
        "{:?}",
        pf0.turned_ld
    );
    let flat = face(&pf0, "plane", |c| (c[0] - 45.0).abs() < 1e-6);
    datum(&mut m, s, "A", flat);
    let pf = part_facts(&m, s).expect("facts");
    let f = facts(pf, SheetInputs::default(), Evidence::default());
    let v: Vec<_> = evaluate(book, &f, Some(&["drafting"]))
        .into_iter()
        .filter(|v| v.rule == "draft.primary_datum_is_the_seat")
        .collect();
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(
        cites(&v[0].sources, "IS 13099", "4.4"),
        "{:?}",
        v[0].sources
    );
    assert!(
        cites(&v[0].sources, "IS 10721", "3.5"),
        "{:?}",
        v[0].sources
    );
}

/// A frame naming a primary letter the part has no datum of says which is
/// set and which is not -- never "Datum A is set but A is not". Review fix 13.
///
/// Mutation: name the missing letter as the one set -> RED.
#[test]
fn a_missing_primary_names_the_datum_that_is_set() {
    let (mut m, s) = block();
    let pf0 = part_facts(&m, s).expect("facts");
    let end = face(&pf0, "plane", |c| (c[0] - 50.0).abs() < 1e-6);
    datum(&mut m, s, "B", end);
    let pf = part_facts(&m, s).expect("facts");
    let found = run(
        "datum_order",
        &facts(pf, frames(&[&["A", "B"]]), Evidence::default()),
        &serde_json::json!({}),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, "missing");
    assert_eq!(
        (
            found[0].values["label"].as_str(),
            found[0].values["missing"].as_str()
        ),
        ("B", "A")
    );
}

// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Every tolerance a sheet prints is checked against the live part (drawings
//! round D-A, D1).
//!
//! * D1a: a toleranced fact re-measures its feature with
//!   `gdt::verify::verify_dimensional` (or the width / radius measures beside
//!   it); a size outside the limits makes the fact unsound with the reason
//!   `out_of_tolerance`, carrying the nominal, the limits and the measured
//!   value. A size the check cannot measure is listed as not verified, never
//!   passed silently.
//! * D1b: the value oracle is per fact -- the smaller of a tenth of the
//!   printed band (or the general tolerance at that size) and half a unit in
//!   the printed last place -- not a flat 0.1 mm. These tests call
//!   `certify_drawing` on the STORED sheet (export rebuilds first, so it
//!   would never see the drift).
//!
//! The certificate's tolerance fields are read through its JSON, the form
//! every client reads.

use geometry_engine::drawing::added_dimension::{plan_add, Along, DimensionRequest, FeaturePick};
use geometry_engine::drawing::dimension_edit::{DimTolerance, DimensionEdit};
use geometry_engine::drawing::dimensioning::standard_drawing_auto;
use geometry_engine::drawing::sheet_certificate::{
    certify_drawing, SheetFact, SheetFactKind, SheetReadbackCertificate, SheetVerdict,
};
use geometry_engine::drawing::types::Drawing;
use geometry_engine::gdt::model::{Annotation, DimensionalTolerance};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::persistent_id::PersistentId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::readable::adjacency::{attributed_adjacency_graph, FaceGeometry};
use geometry_engine::readable::bore_face_ids;
use serde_json::Value;

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        o => panic!("{o:?}"),
    }
}

/// A 40 x 40 x 20 plate with one through bore of `radius` on Z, built under
/// fixed event keys so two plates of different bore radii share their
/// persistent ids (the same part, the bore re-drilled). Returns the model,
/// the part, the bore face and its persistent id.
fn bored_plate(radius: f64) -> (BRepModel, SolidId, u32, PersistentId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("inband-plate".to_string()));
    let plate = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 20.0)
            .unwrap(),
    );
    m.set_event_key(Some("inband-drill".to_string()));
    let bore = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -20.0), Vector3::Z, radius, 80.0)
            .unwrap(),
    );
    m.set_event_key(Some("inband-hole".to_string()));
    let part = boolean_operation(
        &mut m,
        plate,
        bore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap();
    m.set_event_key(None);
    let bore_fid = *bore_face_ids(&m, part).iter().next().expect("a bore face");
    let pid = m.face_pids.get(&bore_fid).copied().unwrap_or_else(|| {
        let p = PersistentId::root(b"inband-bore-face");
        m.face_pids.insert(bore_fid, p);
        m.pid_to_face.insert(p, bore_fid);
        p
    });
    (m, part, bore_fid, pid)
}

fn annotate(m: &mut BRepModel, pid: PersistentId, t: DimensionalTolerance) {
    m.gdt.attach(pid, Annotation::Dimensional(t));
}

fn json(f: &SheetFact) -> Value {
    serde_json::to_value(f).expect("a fact serialises")
}

/// The facts stating the bore's size: its hole-table row and any diameter
/// dimension naming the bore face.
fn bore_facts(cert: &SheetReadbackCertificate, bore: u32) -> Vec<&SheetFact> {
    cert.facts
        .iter()
        .filter(|f| {
            matches!(f.kind, SheetFactKind::Hole | SheetFactKind::Dimension)
                && f.face_ids.contains(&bore)
                && f.tolerance.is_some()
        })
        .collect()
}

fn describe(cert: &SheetReadbackCertificate) -> String {
    cert.facts
        .iter()
        .map(|f| {
            format!(
                "{:?} '{}' faces {:?} tol {:?} live {:?} check {}",
                f.kind,
                f.label,
                f.face_ids,
                f.tolerance.as_ref().map(|t| (&t.kind, t.nominal, t.limits)),
                f.live,
                json(f)
                    .get("tolerance_check")
                    .cloned()
                    .unwrap_or(Value::Null)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// D1a RED: a sheet with Ø10 H7 (10.000..10.015) on a bore that measures
/// 10.05 was certified SOUND -- the certificate compared the sheet's
/// tolerance with the model's annotation, never the part's size with its
/// limits. It must be unsound, the bore's fact naming why, with the nominal,
/// the limits and the measured size.
///
/// Mutation: skip the in-band check in `certify_drawing` -> sound -> RED.
#[test]
fn an_h7_bore_that_measures_10_05_is_not_sound() {
    let (mut m, part, bore, pid) = bored_plate(5.025);
    annotate(&mut m, pid, DimensionalTolerance::fit(10.0, "H7"));
    let d = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("sheet");
    let cert = certify_drawing(&m, &d);
    let facts = bore_facts(&cert, bore);
    assert!(
        !facts.is_empty(),
        "the bore's size is stated with its tolerance:\n{}",
        describe(&cert)
    );
    assert!(
        !cert.sound,
        "a bore outside its printed limits is not a sound sheet:\n{}",
        describe(&cert)
    );
    for f in facts {
        assert_eq!(f.live.verdict, SheetVerdict::Stale, "{}", describe(&cert));
        assert_eq!(
            f.live.code.map(|c| c.as_str()),
            Some("out_of_tolerance"),
            "{}",
            describe(&cert)
        );
        let j = json(f);
        let tc = &j["tolerance_check"];
        assert_eq!(tc["status"], "out_of_tolerance", "{j}");
        assert!((tc["nominal"].as_f64().unwrap() - 10.0).abs() < 1e-9, "{j}");
        let lim = tc["limits"].as_array().expect("limits");
        assert!((lim[0].as_f64().unwrap() - 10.0).abs() < 1e-9, "{j}");
        assert!((lim[1].as_f64().unwrap() - 10.015).abs() < 1e-9, "{j}");
        assert!(
            (tc["measured"].as_f64().unwrap() - 10.05).abs() < 1e-9,
            "{j}"
        );
    }
    let tally = serde_json::to_value(&cert).unwrap()["tolerance_checks"].clone();
    assert!(
        tally["out_of_tolerance"].as_u64().unwrap_or(0) >= 1,
        "{tally}"
    );
}

/// The control: the same H7 on a bore that measures 10.010 is inside its
/// limits -- checked, in spec, and the sheet is sound.
#[test]
fn an_h7_bore_inside_its_limits_is_checked_and_sound() {
    let (mut m, part, bore, pid) = bored_plate(5.005);
    annotate(&mut m, pid, DimensionalTolerance::fit(10.0, "H7"));
    let d = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("sheet");
    let cert = certify_drawing(&m, &d);
    let facts = bore_facts(&cert, bore);
    assert!(!facts.is_empty(), "{}", describe(&cert));
    assert!(cert.sound, "{}", describe(&cert));
    for f in facts {
        let j = json(f);
        assert_eq!(j["tolerance_check"]["status"], "in_spec", "{j}");
        assert!(
            (j["tolerance_check"]["measured"].as_f64().unwrap() - 10.01).abs() < 1e-9,
            "{j}"
        );
    }
}

/// D1b RED: the STORED sheet of an Ø10 H7 bore (band 0.015), certified
/// against the part with the bore moved 0.05 mm, read `consistent`: the flat
/// 0.1 mm oracle was coarser than the band the sheet prints. With the
/// per-fact oracle (0.0015 here) the value itself is stale -- the reason is
/// `stale_value`, not only the in-band check.
///
/// Mutation: restore the flat `CERT_DIM_ORACLE_MM` in the dimension and
/// hole-row value checks -> the code reads `out_of_tolerance` -> RED.
#[test]
fn a_stored_h7_sheet_reads_stale_when_its_bore_moves_0_05() {
    let (mut built, part, bore, pid) = bored_plate(5.0);
    annotate(&mut built, pid, DimensionalTolerance::fit(10.0, "H7"));
    let d = standard_drawing_auto(&built, part, uuid::Uuid::nil()).expect("sheet");
    assert!(
        certify_drawing(&built, &d).sound,
        "the fresh sheet is sound"
    );

    let (mut moved, _, moved_bore, moved_pid) = bored_plate(5.025);
    assert_eq!(moved_bore, bore, "the same bore face");
    assert_eq!(moved_pid, pid, "the same persistent id");
    annotate(&mut moved, pid, DimensionalTolerance::fit(10.0, "H7"));
    let cert = certify_drawing(&moved, &d);
    let facts = bore_facts(&cert, bore);
    assert!(!facts.is_empty(), "{}", describe(&cert));
    assert!(!cert.sound, "{}", describe(&cert));
    for f in facts {
        assert_eq!(f.live.verdict, SheetVerdict::Stale, "{}", describe(&cert));
        assert_eq!(
            f.live.code.map(|c| c.as_str()),
            Some("stale_value"),
            "{}",
            describe(&cert)
        );
    }
}

/// D1b control: the same 0.05 mm move under Ø10 ±0.5 (band 1.0, printed to
/// whole millimetres) stays inside the oracle (min(0.1, 0.5) = 0.1): the
/// stored sheet is still consistent and sound.
#[test]
fn a_stored_pm_0_5_sheet_stays_consistent_when_its_bore_moves_0_05() {
    let (mut built, part, bore, pid) = bored_plate(5.0);
    annotate(&mut built, pid, DimensionalTolerance::symmetric(10.0, 0.5));
    let d = standard_drawing_auto(&built, part, uuid::Uuid::nil()).expect("sheet");
    let (mut moved, _, _, _) = bored_plate(5.025);
    annotate(&mut moved, pid, DimensionalTolerance::symmetric(10.0, 0.5));
    let cert = certify_drawing(&moved, &d);
    let facts = bore_facts(&cert, bore);
    assert!(!facts.is_empty(), "{}", describe(&cert));
    for f in &facts {
        assert_eq!(
            f.live.verdict,
            SheetVerdict::Consistent,
            "{}",
            describe(&cert)
        );
    }
    assert!(cert.sound, "{}", describe(&cert));
}

/// D1b: the half-unit term binds too. A bore printed to two places
/// (Ø10.25, half a unit = 0.005) under ±0.5 reads stale after the same
/// 0.05 mm move: its printed number is no longer the part's.
#[test]
fn a_two_place_size_reads_stale_when_it_moves_past_half_a_unit() {
    let (mut built, part, bore, pid) = bored_plate(5.125);
    annotate(&mut built, pid, DimensionalTolerance::symmetric(10.25, 0.5));
    let d = standard_drawing_auto(&built, part, uuid::Uuid::nil()).expect("sheet");
    assert!(
        certify_drawing(&built, &d).sound,
        "the fresh sheet is sound"
    );
    let (mut moved, _, _, _) = bored_plate(5.15);
    annotate(&mut moved, pid, DimensionalTolerance::symmetric(10.25, 0.5));
    let cert = certify_drawing(&moved, &d);
    let facts = bore_facts(&cert, bore);
    assert!(!facts.is_empty(), "{}", describe(&cert));
    for f in facts {
        assert_eq!(f.live.verdict, SheetVerdict::Stale, "{}", describe(&cert));
        assert_eq!(
            f.live.code.map(|c| c.as_str()),
            Some("stale_value"),
            "{}",
            describe(&cert)
        );
    }
}

// ── Planar widths and sizes the check cannot measure ─────────────────────────

fn block(x: f64, y: f64, z: f64) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("inband-block".to_string()));
    let s = solid(TopologyBuilder::new(&mut m).create_box_3d(x, y, z).unwrap());
    m.set_event_key(None);
    (m, s)
}

/// The face on the plane square to `axis` at `offset`.
fn plane_face(m: &BRepModel, s: SolidId, axis: usize, offset: f64) -> u32 {
    attributed_adjacency_graph(m, s)
        .nodes
        .iter()
        .find(|n| match &n.geometry {
            FaceGeometry::Plane { origin, normal } => {
                normal[axis].abs() > 1.0 - 1e-9 && (origin[axis] - offset).abs() < 1e-6
            }
            _ => false,
        })
        .map(|n| n.face)
        .unwrap_or_else(|| panic!("no plane square to axis {axis} at {offset}"))
}

/// The block's 20 mm height added between its bottom and top faces, with
/// `t` authored on it.
fn toleranced_height(t: DimTolerance) -> (BRepModel, Drawing, String) {
    let (m, s) = block(40.0, 30.0, 20.0);
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let plan = plan_add(
        &m,
        &d,
        "FRONT",
        &DimensionRequest::Linear {
            from: FeaturePick::Plane {
                face: plane_face(&m, s, 2, -10.0),
            },
            to: FeaturePick::Plane {
                face: plane_face(&m, s, 2, 10.0),
            },
            along: Along::Z,
        },
        "agent",
    )
    .expect("the height is a measurement");
    let mut d = plan.drawing;
    let id = plan.dimensions[0].clone();
    d.set_dimension_edit(
        &id,
        DimensionEdit {
            tolerance: Some(t),
            ..DimensionEdit::default()
        },
        false,
    )
    .expect("a length takes a tolerance");
    (m, d, id)
}

fn fact_of<'c>(cert: &'c SheetReadbackCertificate, d: &Drawing, id: &str) -> &'c SheetFact {
    let dim = d
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .find(|x| x.id == id)
        .expect("the added dimension is on the sheet");
    cert.facts
        .iter()
        .find(|f| f.kind == SheetFactKind::Dimension && f.face_ids == dim.entities)
        .unwrap_or_else(|| panic!("no fact for {id}:\n{}", describe(cert)))
}

/// A width between two parallel planes is measured exactly: 20 ±0.1 on a
/// 20 mm height is in spec.
///
/// Mutation: drop the planar-width measure -> `not_verified` -> RED.
#[test]
fn a_toleranced_planar_width_is_measured_in_spec() {
    let (m, d, id) = toleranced_height(DimTolerance::Symmetric { pm: 0.1 });
    let cert = certify_drawing(&m, &d);
    let j = json(fact_of(&cert, &d, &id));
    assert_eq!(j["tolerance_check"]["status"], "in_spec", "{j}");
    assert!((j["tolerance_check"]["measured"].as_f64().unwrap() - 20.0).abs() < 1e-9);
    assert!(cert.sound, "{}", describe(&cert));
}

/// Limits authored on the sheet that exclude the part's own size: 19.8 ..
/// 19.9 on a 20 mm height is out of tolerance, and the sheet is unsound.
#[test]
fn authored_limits_that_exclude_the_part_are_out_of_tolerance() {
    let (m, d, id) = toleranced_height(DimTolerance::Limits {
        upper: 19.9,
        lower: 19.8,
    });
    let cert = certify_drawing(&m, &d);
    let f = fact_of(&cert, &d, &id);
    let j = json(f);
    assert_eq!(j["tolerance_check"]["status"], "out_of_tolerance", "{j}");
    assert_eq!(f.live.code.map(|c| c.as_str()), Some("out_of_tolerance"));
    assert!(!cert.sound);
}

/// A size the check does not measure yet (an overall extent names no
/// faces) is listed as NOT VERIFIED -- on the fact and in the certificate's
/// count -- never passed in silence, and never made unsound by guesswork.
#[test]
fn a_tolerance_the_check_cannot_measure_is_listed_not_verified() {
    let (m, s) = block(40.0, 30.0, 20.0);
    let mut d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let id = d
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .find(|x| x.kind == "extent" && x.label == "40")
        .map(|x| x.id.clone())
        .expect("the 40 extent");
    d.set_dimension_edit(
        &id,
        DimensionEdit {
            tolerance: Some(DimTolerance::Symmetric { pm: 0.2 }),
            ..DimensionEdit::default()
        },
        false,
    )
    .expect("an extent takes a tolerance");
    let cert = certify_drawing(&m, &d);
    let f = cert
        .facts
        .iter()
        .find(|f| f.kind == SheetFactKind::Dimension && f.label.starts_with("40"))
        .unwrap_or_else(|| panic!("{}", describe(&cert)));
    let j = json(f);
    assert_eq!(j["tolerance_check"]["status"], "not_verified", "{j}");
    assert!(
        j["tolerance_check"]["detail"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "{j}"
    );
    assert_eq!(f.live.verdict, SheetVerdict::Consistent);
    let tally = serde_json::to_value(&cert).unwrap()["tolerance_checks"].clone();
    assert!(tally["not_verified"].as_u64().unwrap_or(0) >= 1, "{tally}");
    assert!(cert.sound);
}

// ── A fit class whose zone excludes its basic size ──────────────────────────

/// A Ø`dia` x 40 pin.
fn pin(dia: f64) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("inband-pin".to_string()));
    let s = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 0.5 * dia, 40.0)
            .unwrap(),
    );
    m.set_event_key(None);
    (m, s)
}

fn g6_on(m: &BRepModel, s: SolidId, label: &str) -> (Drawing, String) {
    let mut d = standard_drawing_auto(m, s, uuid::Uuid::nil()).expect("sheet");
    let id = d
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .find(|x| x.label == label)
        .map(|x| x.id.clone())
        .unwrap_or_else(|| panic!("no {label}"));
    d.set_dimension_edit(
        &id,
        DimensionEdit {
            tolerance: Some(DimTolerance::Fit {
                designation: "g6".to_string(),
            }),
            ..DimensionEdit::default()
        },
        false,
    )
    .expect("g6 on a pin");
    (d, id)
}

/// A shaft modelled at its BASIC size under a class whose zone excludes it
/// (Ø25 g6: 24.980 .. 24.993): the model is the design's nominal geometry,
/// not a made part, so the zone cannot be judged on it. Listed NOT VERIFIED
/// with that reason -- neither a pass nor an out-of-tolerance part -- and
/// the sheet stays sound. (Varun to confirm: see STATE_DA.md.)
///
/// Mutation: drop the basic-size rule in `tolerance_in_band` ->
/// `out_of_tolerance`, unsound -> RED.
#[test]
fn a_g6_shaft_modelled_at_its_basic_size_is_listed_not_verified() {
    let (m, s) = pin(25.0);
    let (d, id) = g6_on(&m, s, "\u{00D8}25");
    let cert = certify_drawing(&m, &d);
    let f = fact_of(&cert, &d, &id);
    let j = json(f);
    assert_eq!(j["tolerance_check"]["status"], "not_verified", "{j}");
    assert!(
        j["tolerance_check"]["detail"]
            .as_str()
            .is_some_and(|t| t.contains("basic size")),
        "{j}"
    );
    assert_eq!(f.live.verdict, SheetVerdict::Consistent, "{j}");
    assert!(cert.sound, "{}", describe(&cert));
}

/// The rule is the basic size only: the model's Ø25 g6 (sidecar, nominal
/// 25) on a shaft modelled at Ø25.03 is neither at its basic size nor in
/// the zone -- out of tolerance, and the sheet is unsound.
#[test]
fn a_g6_shaft_off_its_basic_size_and_outside_the_zone_is_out_of_tolerance() {
    let (mut m, s) = pin(25.03);
    let face = attributed_adjacency_graph(&m, s)
        .nodes
        .iter()
        .find(|n| matches!(n.geometry, FaceGeometry::Cylinder { .. }))
        .map(|n| n.face)
        .expect("the pin's face");
    let pid = m.face_pids.get(&face).copied().unwrap_or_else(|| {
        let p = PersistentId::root(b"inband-pin-face");
        m.face_pids.insert(face, p);
        m.pid_to_face.insert(p, face);
        p
    });
    annotate(&mut m, pid, DimensionalTolerance::fit(25.0, "g6"));
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let cert = certify_drawing(&m, &d);
    let f = cert
        .facts
        .iter()
        .find(|f| f.face_ids.contains(&face) && f.tolerance.is_some())
        .unwrap_or_else(|| panic!("{}", describe(&cert)));
    let j = json(f);
    assert_eq!(j["tolerance_check"]["status"], "out_of_tolerance", "{j}");
    assert!(!cert.sound);
}

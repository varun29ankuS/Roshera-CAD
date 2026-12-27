// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A general tolerance is ONE claim, stated once and answered consistently.
//!
//! The sheet printed "GENERAL TOLERANCES: LINEAR ±0.1 MM, ANGULAR ±0.5°,
//! ISO 2768-m." -- two different claims: ISO 2768-1 class m is ±0.1 only up
//! to 6 mm; it is ±0.2 over 6 up to 30, ±0.3 over 30 up to 120, ±0.5 over 120
//! up to 400 (ISO 2768-1:1989 Table 1, the same table `roshera-mcp`'s KB
//! answers from). A readback of an untoleranced Ø30 bore answered ±0.1.

use geometry_engine::drawing::dimensioning::standard_drawing_auto;
use geometry_engine::drawing::dxf::render_drawing_dxf;
use geometry_engine::drawing::query::{
    answer_query, DrawingAnswer, DrawingQuery, TolerancedDiameterAnswer,
};
use geometry_engine::drawing::sheet_certificate::certify_drawing;
use geometry_engine::drawing::svg::render_drawing_svg;
use geometry_engine::drawing::types::{Drawing, GeneralTolerance};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::units::LengthUnit;

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(s) => s,
        o => panic!("{o:?}"),
    }
}

#[test]
fn iso_2768_m_is_a_table_not_a_number() {
    let t = GeneralTolerance::for_unit(LengthUnit::Millimetre);
    // ISO 2768-1:1989 Table 1, class m: "over X up to Y".
    for (nominal, pm) in [
        (0.5, 0.1),
        (6.0, 0.1),
        (6.01, 0.2),
        (30.0, 0.2),
        (30.01, 0.3),
        (120.0, 0.3),
        (400.0, 0.5),
        (1000.0, 0.8),
        (2000.0, 1.2),
        (4000.0, 2.0),
    ] {
        assert_eq!(t.linear_for(nominal), Some(pm), "class m at {nominal} mm");
    }
    // The standard's own gaps: below 0.5 mm and above 4000 mm it assigns none.
    assert_eq!(t.linear_for(0.3), None);
    assert_eq!(t.linear_for(4500.0), None);
    // Imperial carries no ISO class: one flat value for every size.
    let imp = GeneralTolerance::for_unit(LengthUnit::Inch);
    assert_eq!(imp.linear_for(3.0), Some(0.004 * 25.4));
    assert_eq!(imp.linear_for(300.0), Some(0.004 * 25.4));
}

/// An 80 x 60 x 20 plate with an O30 bore, and its automatic sheet.
fn bored_plate() -> (BRepModel, Drawing) {
    let mut m = BRepModel::new();
    let plate = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(80.0, 60.0, 20.0)
            .unwrap(),
    );
    let bore = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -11.0), Vector3::Z, 15.0, 22.0)
            .unwrap(),
    );
    let s = boolean_operation(
        &mut m,
        plate,
        bore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap();
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    (m, d)
}

fn asked_for_the_bore(m: &BRepModel, d: &Drawing) -> TolerancedDiameterAnswer {
    let query = DrawingQuery::TolerancedDiameter {
        tag: Some("A1".to_string()),
        face_id: None,
        pid: None,
    };
    match answer_query(d, &certify_drawing(m, d), &query) {
        DrawingAnswer::TolerancedDiameter(a) => a,
        other => panic!("expected a toleranced diameter, got {other:?}"),
    }
}

/// The part carries no general tolerance, so the sheet may not print one: it
/// used to say ISO 2768-m on every part, and a shop would have worked to it.
#[test]
fn a_general_tolerance_nobody_stated_is_to_be_confirmed() {
    let (m, mut d) = bored_plate();
    for unit in [LengthUnit::Millimetre, LengthUnit::Inch] {
        d.set_unit_notes(unit);
        let (svg, dxf) = (render_drawing_svg(&d), render_drawing_dxf(&d).unwrap());
        let dxf = String::from_utf8_lossy(&dxf).into_owned();
        for ink in [&svg, &dxf] {
            assert!(ink.contains("GENERAL TOLERANCES: TO BE CONFIRMED."));
            assert!(!ink.contains("2768") && !ink.contains("0.004"), "{unit:?}");
        }
    }
    d.set_unit_notes(LengthUnit::Millimetre);
    let a = asked_for_the_bore(&m, &d);
    assert_eq!(a.tolerance_source, "none");
    assert_eq!((a.general_pm_mm, a.general_standard), (None, None));
    let notes: Vec<String> = certify_drawing(&m, &d)
        .facts
        .into_iter()
        .filter(|f| f.label.starts_with("general tolerance"))
        .map(|f| f.label)
        .collect();
    assert_eq!(notes, ["general tolerance to be confirmed"]);
}

#[test]
fn the_sheet_states_a_confirmed_class_once_and_reads_back_by_size() {
    let (m, mut d) = bored_plate();
    d.title_block.general_tolerance = "ISO 2768-m".to_string();
    assert_eq!(d.tolerance_note(), "GENERAL TOLERANCES: ISO 2768-m.");
    let svg = render_drawing_svg(&d);
    assert!(!svg.contains("TO BE CONFIRMED") && !svg.contains("LINEAR \u{00B1}"));
    let a = asked_for_the_bore(&m, &d);
    assert_eq!(a.tolerance_source, "general");
    assert!((a.value - 30.0).abs() < 1e-6, "value {}", a.value);
    assert_eq!(a.general_pm_mm, Some(0.2), "ISO 2768-m over 6 up to 30 mm");
    assert_eq!(a.general_standard.as_deref(), Some("ISO 2768-m"));
}

#[test]
fn a_general_tolerance_is_read_as_a_person_writes_it() {
    let read = |t: &str| GeneralTolerance::parse(t).map(|(_, text)| text);
    for (written, stated) in [
        ("iso 2768 m", "ISO 2768-m"),
        ("ISO 2768-mK", "ISO 2768-mK"),
        ("ISO 2768-1-c", "ISO 2768-c"),
        ("+/-0.1mm", "\u{00B1}0.1 mm"),
        (
            "\u{00B1}0.004 in, \u{00B1}0.5\u{00B0}",
            "\u{00B1}0.004 in, \u{00B1}0.5\u{00B0}",
        ),
    ] {
        assert_eq!(read(written).as_deref(), Ok(stated), "{written}");
    }
    let (inch, _) = GeneralTolerance::parse("\u{00B1}0.004 in").unwrap();
    assert!((inch.linear_mm - 0.1016).abs() < 1e-12);
    assert_eq!(inch.linear_for(300.0), Some(inch.linear_mm));
    // No unit, no such class, no size, a second angle: refused, not guessed.
    for bad in [
        "",
        "0.1",
        "ISO 2768-x",
        "ISO 2768",
        "-0.1 mm",
        "tight",
        "0.1 mm, 1\u{00B0}, 2\u{00B0}",
    ] {
        assert!(read(bad).is_err(), "{bad:?} was read as {:?}", read(bad));
    }
}

/// Saying "to be confirmed" does not loosen the check: a size printed "80"
/// that is 0.1 mm off its part is as stale as it was under ISO 2768-m.
#[test]
fn an_unconfirmed_tolerance_does_not_loosen_the_check() {
    let (m, mut d) = bored_plate();
    assert!(certify_drawing(&m, &d).sound, "the fixture itself");
    let dim = d
        .views
        .iter_mut()
        .flat_map(|v| v.dimensions.iter_mut())
        .find(|x| x.kind == "extent" && (x.value - 80.0).abs() < 1e-9)
        .expect("the plate's length");
    dim.value = 80.1;
    dim.label = "80".to_string();
    assert!(!certify_drawing(&m, &d).sound);
}

// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A slanted wall is placed on the sheet: by its two ends, or by its angle
//! and one end.
//!
//! A flat face that is neither square to the part nor a 45° chamfer was drawn
//! with nothing to say where it goes: all that six of the 50 scorecard sheets
//! lacked to be made from (2026-12-27).

use geometry_engine::drawing::dimensioning::{standard_drawing_auto, Dimension2d};
use geometry_engine::drawing::layout::compute_layout;
use geometry_engine::drawing::sheet_certificate::certify_drawing;
use geometry_engine::drawing::types::Drawing;
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::extrude::{extrude_polygon, ExtrudeOptions};
use geometry_engine::primitives::topology_builder::BRepModel;

fn prism(profile: &[(f64, f64)], tall: f64) -> (BRepModel, u32) {
    let mut m = BRepModel::new();
    let pts: Vec<Point3> = profile
        .iter()
        .map(|&(x, y)| Point3::new(x, y, 0.0))
        .collect();
    let opts = ExtrudeOptions {
        distance: tall,
        ..ExtrudeOptions::default()
    };
    let s = extrude_polygon(&mut m, &pts, opts, Tolerance::default()).expect("prism");
    (m, s)
}

/// The dimensions the sheet prints.
fn printed(d: &Drawing) -> Vec<&Dimension2d> {
    let ids: Vec<String> = compute_layout(d)
        .dimensions
        .iter()
        .map(|p| p.dim_id.clone())
        .collect();
    d.views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .filter(|x| ids.iter().any(|i| i.split('#').next() == Some(&x.id)))
        .collect()
}

fn labels(d: &Drawing, kind: &str) -> Vec<String> {
    let mut v: Vec<String> = printed(d)
        .iter()
        .filter(|x| x.kind == kind)
        .map(|x| x.label.clone())
        .collect();
    v.sort();
    v
}

/// The sheet of the part, certified: every number re-measured and none owed.
fn sheet(m: &BRepModel, s: u32) -> Drawing {
    let d = standard_drawing_auto(m, s, uuid::Uuid::nil()).expect("sheet");
    let c = certify_drawing(m, &d);
    assert!(c.sound, "{:#?}", c.facts);
    assert!(c.complete, "{:?}", c.omissions);
    d
}

/// 280 long and 40 high: 8.13°. Printed 8.1° its far end is 0.15 mm out, so
/// its two ends are stated and no angle.
#[test]
fn a_slant_between_two_corners_is_placed_by_them() {
    let (m, s) = prism(
        &[
            (0.0, 0.0),
            (20.0, 0.0),
            (300.0, 40.0),
            (300.0, 70.0),
            (0.0, 70.0),
        ],
        12.0,
    );
    let d = sheet(&m, s);
    assert!(labels(&d, "angle").is_empty(), "{:?}", labels(&d, "angle"));
    let lengths = labels(&d, "length");
    for end in ["20", "40"] {
        assert_eq!(
            lengths.iter().filter(|l| *l == end).count(),
            1,
            "the end at {end} is stated once: {lengths:?}"
        );
    }
}

/// A wall drafted 8°: the angle it was designed by, and the end it starts at.
/// The far end follows, so it is not stated as well.
#[test]
fn a_round_angle_is_stated_with_one_end() {
    let far = 30.0 + 40.0 * 8f64.to_radians().tan();
    let (m, s) = prism(&[(0.0, 0.0), (30.0, 0.0), (far, 40.0), (0.0, 40.0)], 25.0);
    let d = sheet(&m, s);
    assert_eq!(labels(&d, "angle"), ["8\u{00B0}"]);
    assert_eq!(labels(&d, "length"), ["30"]);
}

/// A wall leaning to all three axes is a line in no principal view: the sheet
/// says it does not place it instead of reading complete.
///
/// Mutation: return no `slants_not_placed` -> the sheet is complete -> RED.
#[test]
fn a_wall_no_view_shows_as_a_line_is_reported() {
    let (mut m, block) = prism(&[(0.0, 0.0), (60.0, 0.0), (60.0, 40.0), (0.0, 40.0)], 25.0);
    // One corner of the block cut off by a plane leaning to X, Y and Z.
    let n = Vector3::new(1.0, 2.0, 3.0).normalize().expect("unit");
    let (u, at) = (
        n.perpendicular().normalize().expect("unit"),
        Point3::new(55.0, 35.0, 20.0),
    );
    let v = n.cross(&u);
    let square = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .map(|(a, b)| at + u * (50.0 * a) + v * (50.0 * b));
    let opts = ExtrudeOptions {
        direction: n,
        distance: 50.0,
        ..ExtrudeOptions::default()
    };
    let cut = extrude_polygon(&mut m, &square, opts, Tolerance::default()).expect("cutter");
    let s = geometry_engine::operations::boolean::boolean_operation(
        &mut m,
        block,
        cut,
        geometry_engine::operations::boolean::BooleanOp::Difference,
        Default::default(),
    )
    .expect("cut");
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    assert!(!certify_drawing(&m, &d).complete);
    let owed = geometry_engine::drawing::completeness::dimension_omissions(&m, &d);
    let slants: Vec<_> = owed
        .iter()
        .filter(|o| {
            o.reason == geometry_engine::drawing::completeness::OmissionReason::SlantNotPlaced
        })
        .collect();
    assert_eq!(slants.len(), 1, "{owed:?}");
    // From the Z plane: acos(3 / sqrt 14).
    assert!((slants[0].value - (3.0 / 14f64.sqrt()).acos().to_degrees()).abs() < 1e-6);
}

/// The same wall turned over: the end stated is still the designed one, not
/// whichever the face's edges happen to list first.
#[test]
fn the_designed_end_is_stated_whichever_way_the_wall_leans() {
    let lean = 40.0 * 8f64.to_radians().tan();
    let (m, s) = prism(
        &[(0.0, 0.0), (30.0 + lean, 0.0), (30.0, 40.0), (0.0, 40.0)],
        25.0,
    );
    let d = sheet(&m, s);
    assert_eq!(labels(&d, "angle"), ["8\u{00B0}"]);
    assert_eq!(labels(&d, "length"), ["30"]);
}

/// A 45° slant between two parallel walls is no chamfer: nothing it meets is
/// square to anything else it meets. One 18 x 18 step, stated.
#[test]
fn a_45_degree_step_between_parallel_walls_is_placed() {
    let (m, s) = prism(
        &[
            (0.0, 0.0),
            (50.0, 0.0),
            (50.0, 20.0),
            (68.0, 38.0),
            (68.0, 90.0),
            (0.0, 90.0),
        ],
        11.0,
    );
    let d = sheet(&m, s);
    assert!(labels(&d, "chamfer").is_empty());
    assert_eq!(labels(&d, "angle"), ["45\u{00B0}"]);
    let lengths = labels(&d, "length");
    assert!(
        lengths.contains(&"50".to_string()) && lengths.contains(&"20".to_string()),
        "{lengths:?}"
    );
}

/// A roof: its ridge is no square side's, and is located both ways.
#[test]
fn two_slants_meeting_in_a_ridge_share_its_place() {
    let (m, s) = prism(
        &[
            (0.0, 0.0),
            (80.0, 0.0),
            (80.0, 20.0),
            (33.0, 37.0),
            (0.0, 26.0),
        ],
        15.0,
    );
    let d = sheet(&m, s);
    assert!(labels(&d, "angle").is_empty());
    let mut lengths = labels(&d, "length");
    lengths.dedup();
    assert_eq!(lengths, ["20", "26", "33"], "37 is the overall height");
}

/// A 45° chamfer states itself: no angle and no lengths beside it.
#[test]
fn a_chamfer_is_not_stated_again_as_a_slant() {
    let (m, s) = prism(
        &[
            (0.0, 0.0),
            (60.0, 0.0),
            (60.0, 35.0),
            (55.0, 40.0),
            (0.0, 40.0),
        ],
        12.0,
    );
    let d = sheet(&m, s);
    assert_eq!(labels(&d, "chamfer").len(), 1);
    assert!(labels(&d, "angle").is_empty() && labels(&d, "length").is_empty());
}

/// Checked against a part whose slant starts somewhere else, or leans
/// otherwise, the sheet is stale.
#[test]
fn a_slant_that_moved_is_caught() {
    let wall = |start: f64, lean: f64| {
        let far = start + 40.0 * lean.to_radians().tan();
        prism(&[(0.0, 0.0), (start, 0.0), (far, 40.0), (0.0, 40.0)], 25.0)
    };
    let (m, s) = wall(30.0, 8.0);
    let d = sheet(&m, s);
    for (start, lean) in [(31.0, 8.0), (30.0, 9.0)] {
        let (other, _) = wall(start, lean);
        assert!(!certify_drawing(&other, &d).sound, "{start} at {lean}");
    }
}

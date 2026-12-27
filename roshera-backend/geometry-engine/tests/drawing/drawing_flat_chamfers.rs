// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A chamfer along a straight edge is stated: "4× 5 × 45°".
//!
//! Only the chamfer round a bore or a boss (a cone) had a size on the sheet. A
//! flat one had none, and it was all that 28 of the 50 scorecard sheets lacked
//! to be made from (2026-12-27).

use geometry_engine::drawing::dimensioning::standard_drawing_auto;
use geometry_engine::drawing::layout::compute_layout;
use geometry_engine::drawing::sheet_certificate::certify_drawing;
use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::{BooleanOp, BooleanOptions};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::extrude::{extrude_polygon, ExtrudeOptions};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::readable::dimensions::extract_dimensions;

fn prism(m: &mut BRepModel, profile: &[(f64, f64)], tall: f64) -> SolidId {
    let pts: Vec<Point3> = profile
        .iter()
        .map(|&(x, y)| Point3::new(x, y, 0.0))
        .collect();
    let opts = ExtrudeOptions {
        distance: tall,
        ..ExtrudeOptions::default()
    };
    extrude_polygon(m, &pts, opts, Tolerance::default()).expect("prism")
}

/// A `w` x `h` rectangle about the origin with its corners cut by `c`, if at all.
fn cut_corners(w: f64, h: f64, c: f64) -> Vec<(f64, f64)> {
    let (x, y) = (0.5 * w, 0.5 * h);
    if c == 0.0 {
        return vec![(-x, -y), (x, -y), (x, y), (-x, y)];
    }
    vec![
        (-x + c, -y),
        (x - c, -y),
        (x, -y + c),
        (x, y - c),
        (x - c, y),
        (-x + c, y),
        (-x, y - c),
        (-x, -y + c),
    ]
}

/// The sizes of the part's chamfers, smallest first.
fn chamfers(m: &BRepModel, s: SolidId) -> Vec<f64> {
    let mut v: Vec<f64> = extract_dimensions(m, s)
        .iter()
        .filter(|d| d.kind == "chamfer")
        .map(|d| (d.value * 1e6).round() / 1e6)
        .collect();
    v.sort_by(f64::total_cmp);
    v
}

/// Every label the sheet of `s` inks, the certificate having found all it
/// states true and nothing missing.
fn sheet(m: &BRepModel, s: SolidId) -> Vec<String> {
    let d = standard_drawing_auto(m, s, uuid::Uuid::nil()).expect("sheet");
    let cert = certify_drawing(m, &d);
    assert!(cert.sound, "{:?}", cert.facts);
    assert!(cert.complete, "{:?}", cert.omissions);
    compute_layout(&d)
        .dimensions
        .into_iter()
        .map(|p| p.label)
        .collect()
}

/// Mutation: state no flat chamfer and the corners have no size anywhere.
#[test]
fn a_plates_cut_corners_are_stated_once_with_their_count() {
    let mut m = BRepModel::new();
    let s = prism(&mut m, &cut_corners(80.0, 50.0, 5.0), 10.0);
    let labels = sheet(&m, s);
    let sized: Vec<_> = labels.iter().filter(|l| l.contains('\u{00B0}')).collect();
    assert_eq!(sized, ["4\u{00D7} 5 \u{00D7} 45\u{00B0}"], "{labels:?}");
}

/// A plate as it is made: corners cut by 2, then every edge of both faces
/// bevelled by 0.5, the cut corners' too. Each cut ends in two bevels that are
/// square to each other and lean equally to it, 14 apart.
///
/// Mutation: take the first pair that fits, not the closest, and three of the
/// four corners are lost (scorecard part L1_D1_C1_000236).
#[test]
fn a_chamfer_between_bevelled_ends_is_the_corners() {
    let mut m = BRepModel::new();
    let mut s = prism(&mut m, &cut_corners(100.0, 60.0, 0.0), 15.0);
    // The plate seen along Y, along X and along both diagonals, the last two
    // cutting its corners.
    let across = 78.0 * std::f64::consts::SQRT_2;
    for (wide, turned) in [
        (100.0, 0.0),
        (60.0, 90.0),
        (across, 45.0),
        (across, 135.0_f64),
    ] {
        let tool = prism(&mut m, &cut_corners(wide, 15.0, 0.5), 200.0);
        let t = Matrix4::rotation_z(turned.to_radians())
            * Matrix4::translation(0.0, 100.0, 7.5)
            * Matrix4::rotation_x(std::f64::consts::FRAC_PI_2);
        transform_solid(&mut m, tool, t, TransformOptions::default()).unwrap();
        let opts = BooleanOptions::default();
        s = boolean_general::boolean(&mut m, s, tool, BooleanOp::Intersection, opts).unwrap();
    }
    let mut want = vec![0.5; 16];
    want.extend([2.0; 4]);
    assert_eq!(chamfers(&m, s), want);
}

/// A slant that a step runs into part way along meets one side twice: on the
/// side itself and on the step. It is as wide as the slant, 6.
///
/// Mutation: take the closest pair of edges and it reads 4 (scorecard part
/// L3_D2_C3_000060 read 5 for 6).
#[test]
fn a_chamfer_with_a_step_cut_into_it_keeps_its_size() {
    let mut m = BRepModel::new();
    let profile = [
        (0.0, 0.0),
        (60.0, 0.0),
        (60.0, 24.0),
        (54.0, 30.0),
        (0.0, 30.0),
    ];
    let s = prism(&mut m, &profile, 20.0);
    // Down to y = 28 at one end: the slant's top edge there is 4 from its
    // other.
    let cutter = [(40.0, 28.0), (70.0, 28.0), (70.0, 40.0), (40.0, 40.0)];
    let tool = prism(&mut m, &cutter, 8.0);
    let opts = BooleanOptions::default();
    let s = boolean_general::boolean(&mut m, s, tool, BooleanOp::Difference, opts).unwrap();
    assert_eq!(chamfers(&m, s), [6.0]);
}

/// A 45° web in an inside corner reads the same.
///
/// Mutation: take only the slant that cuts a corner off and this one has no
/// size.
#[test]
fn a_filled_inside_corner_is_stated() {
    let mut m = BRepModel::new();
    let profile = [
        (0.0, 0.0),
        (60.0, 0.0),
        (60.0, 12.0),
        (20.0, 12.0),
        (12.0, 20.0),
        (12.0, 50.0),
        (0.0, 50.0),
    ];
    let s = prism(&mut m, &profile, 25.0);
    assert_eq!(chamfers(&m, s), [8.0]);
    let labels = sheet(&m, s);
    assert!(
        labels.iter().any(|l| l == "8 \u{00D7} 45\u{00B0}"),
        "{labels:?}"
    );
}

/// Under a lip the slant runs from the wall out to the TOP face, which faces
/// away from it: 45° between two square planes all the same.
///
/// Mutation: ask both sides to face the slant's way and two of the four on
/// scorecard part L3_D3_C3_000031 have no size, the others reading "2×".
#[test]
fn a_slant_under_a_lip_is_stated() {
    let mut m = BRepModel::new();
    let profile = [
        (15.0, 0.0),
        (60.0, 0.0),
        (60.0, 50.0),
        (0.0, 50.0),
        (15.0, 35.0),
    ];
    let s = prism(&mut m, &profile, 10.0);
    assert_eq!(chamfers(&m, s), [15.0]);
}

/// Two plates on one post, the corners of both taken off along the same four
/// lines: eight corners, eight places to cut.
///
/// Mutation: join what lies in one plane and the sheet says 4× where a
/// machinist finds eight.
#[test]
fn chamfers_in_one_plane_that_do_not_meet_are_counted_apart() {
    let mut m = BRepModel::new();
    let s = prism(&mut m, &cut_corners(80.0, 50.0, 5.0), 30.0);
    let slot = [(-50.0, -30.0), (50.0, -30.0), (50.0, 30.0), (-50.0, 30.0)];
    let tool = prism(&mut m, &slot, 10.0);
    let up = Matrix4::translation(0.0, 0.0, 10.0);
    transform_solid(&mut m, tool, up, TransformOptions::default()).unwrap();
    // Leave the middle, so that the two plates stay one part.
    let core = [(-10.0, -10.0), (10.0, -10.0), (10.0, 10.0), (-10.0, 10.0)];
    let post = prism(&mut m, &core, 30.0);
    let opts = BooleanOptions::default;
    let s = boolean_general::boolean(&mut m, s, tool, BooleanOp::Difference, opts()).unwrap();
    let s = boolean_general::boolean(&mut m, s, post, BooleanOp::Union, opts()).unwrap();
    assert_eq!(chamfers(&m, s), [5.0; 8]);
}

/// The 40 wide end between two small slants is the part's end, not a chamfer
/// of theirs, though they are square to each other and lean equally to it.
///
/// Mutation: drop the width rule and the end reads "28.28 × 45°".
#[test]
fn a_wide_face_between_two_slants_is_no_chamfer() {
    let mut m = BRepModel::new();
    let profile = [
        (0.0, 20.0),
        (0.0, -20.0),
        (2.0, -22.0),
        (60.0, -32.0),
        (60.0, 32.0),
        (2.0, 22.0),
    ];
    let s = prism(&mut m, &profile, 10.0);
    assert_eq!(chamfers(&m, s), [0.0; 0]);
}

/// Slants that are not 45°, or whose sides are not square, are no chamfer
/// this can state in one number: no size rather than a wrong one.
#[test]
fn an_uneven_slant_is_not_called_45() {
    let mut m = BRepModel::new();
    let profile = [
        (0.0, 0.0),
        (60.0, 0.0),
        (60.0, 30.0),
        (6.0, 30.0),
        (0.0, 26.0),
    ];
    let s = prism(&mut m, &profile, 10.0);
    assert_eq!(chamfers(&m, s), [0.0; 0]);
}

// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The hole table's X and Y are measured from the 0,0 mark in ONE view, so
//! only the holes that are round in that view are rows of it.
//!
//! A hole drilled into a side was a row too: its height was printed under
//! "Y", beside the holes of the top face, and a drill set by the table went
//! into the wrong place (5 of the 50 scorecard parts, 2026-12-27).

use geometry_engine::drawing::dimensioning::standard_drawing_auto;
use geometry_engine::drawing::layout::{compute_layout, SheetItemKind};
use geometry_engine::drawing::sheet_certificate::{certify_drawing, SheetVerdict};
use geometry_engine::drawing::types::{Drawing, ProjectionType};
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        o => panic!("{o:?}"),
    }
}

fn drill(
    m: &mut BRepModel,
    s: SolidId,
    from: [f64; 3],
    way: Vector3,
    r: f64,
    deep: f64,
) -> SolidId {
    let tool = solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::new(from[0], from[1], from[2]), way, r, deep)
            .unwrap(),
    );
    boolean_operation(m, s, tool, BooleanOp::Difference, BooleanOptions::default()).unwrap()
}

/// 80 x 60 x 20, centred. Three holes through the top, and holes of Ø5 drilled
/// into the front face, each `(x, z, depth)`.
fn block_with(side: &[(f64, f64, f64)]) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let mut s = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(80.0, 60.0, 20.0)
            .unwrap(),
    );
    for (x, y) in [(-25.0, 12.0), (-5.0, 19.0), (28.0, 7.0)] {
        s = drill(&mut m, s, [x, y, -15.0], Vector3::Z, 4.0, 30.0);
    }
    for &(x, z, deep) in side {
        s = drill(&mut m, s, [x, -35.0, z], Vector3::Y, 2.5, 5.0 + deep);
    }
    (m, s)
}

/// One hole in the front face, 55 along, 14 up and 12 deep.
fn block() -> (BRepModel, SolidId) {
    block_with(&[(15.0, 4.0, 12.0)])
}

/// The dimensions inked on the front view.
fn front(d: &Drawing) -> Vec<String> {
    compute_layout(d)
        .dimensions
        .into_iter()
        .filter(|p| d.views[p.owner_view].projection == ProjectionType::Front)
        .map(|p| p.label)
        .collect()
}

/// The table's cells as they are inked, the headers left out.
fn cells(d: &Drawing) -> Vec<String> {
    compute_layout(d)
        .items
        .into_iter()
        .filter(|i| i.kind == SheetItemKind::HoleTableText)
        .filter_map(|i| i.text)
        .skip(5)
        .collect()
}

/// The certificate finds every statement of the sheet true and none missing.
fn vouched_for(m: &BRepModel, d: &Drawing) {
    let cert = certify_drawing(m, d);
    let untrue: Vec<_> = cert
        .facts
        .iter()
        .filter(|f| {
            !matches!(
                f.live.verdict,
                SheetVerdict::Consistent | SheetVerdict::RenderOnly
            )
        })
        .map(|f| (&f.label, &f.live))
        .collect();
    assert!(cert.sound, "{untrue:?}");
    assert!(cert.complete, "{:?}", cert.omissions);
}

/// The table holds the three holes of the top face and starts at A1.
///
/// Mutation: let every hole be a row and the side hole's 55 | 14 is back
/// under the top view's X and Y.
#[test]
fn a_hole_in_the_side_is_no_row_of_the_top_views_table() {
    let (m, s) = block();
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let view = &d.views[d.axial_view_idx.expect("the table has its view")];
    assert_eq!(view.projection, ProjectionType::Top);
    let cells = cells(&d);
    assert_eq!(cells.len(), 15, "three rows of five: {cells:?}");
    for want in ["A1", "A2", "A3"] {
        assert!(cells.iter().any(|c| c == want), "{want}: {cells:?}");
    }
    assert!(!cells.iter().any(|c| c.contains("\u{00D8}5")), "{cells:?}");
}

/// What the table leaves out is dimensioned where the hole is round: its
/// size and depth, and where it is, in the front view -- and the sheet says so
/// of itself.
///
/// Mutation: leave the side hole's face among those the table states and its
/// three dimensions are dropped from the sheet; leave its callout as the bare
/// diameter and nothing says how deep to drill.
#[test]
fn a_hole_in_the_side_is_dimensioned_in_the_view_it_is_round_in() {
    let (m, s) = block();
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let front = front(&d);
    for want in ["\u{00D8}5 \u{21A7} 12", "55", "14"] {
        assert!(front.iter().any(|l| l == want), "{want}: {front:?}");
    }
    vouched_for(&m, &d);
}

/// Equal holes are counted with their depth; a hole of the same size and
/// another depth is another hole.
///
/// Mutation: count by the diameter alone and all three read `3\u{00D7}` at one
/// depth.
#[test]
fn side_holes_are_counted_by_size_and_depth() {
    let (m, s) = block_with(&[(-20.0, -3.0, 12.0), (3.0, 4.0, 12.0), (31.0, 1.0, 8.0)]);
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let front = front(&d);
    for want in ["2\u{00D7} \u{00D8}5 \u{21A7} 12", "\u{00D8}5 \u{21A7} 8"] {
        assert!(front.iter().any(|l| l == want), "{want}: {front:?}");
    }
    vouched_for(&m, &d);
}

/// The same block with holes of Ø5 drilled into the BACK face too.
fn block_with_both(front: &[(f64, f64, f64)], back: &[(f64, f64, f64)]) -> (BRepModel, SolidId) {
    let (mut m, mut s) = block_with(front);
    for &(x, z, deep) in back {
        s = drill(&mut m, s, [x, 35.0, z], -Vector3::Y, 2.5, 5.0 + deep);
    }
    (m, s)
}

/// Two holes drilled towards each other print on one circle. They are two
/// holes, and the sheet says so.
///
/// Mutation: let the dedup take them for one hole stated twice and the far
/// one is called out by nothing.
#[test]
fn holes_facing_each_other_are_both_called_out() {
    let at = [(-20.0, -3.0, 12.0), (15.0, 4.0, 12.0)];
    let (mut m, mut s) = block_with_both(&at, &at);
    // Most holes are the top's, so the table is read beside TOP.
    for (x, y) in [(-33.0, -21.0), (34.0, -14.0), (5.0, -8.0)] {
        s = drill(&mut m, s, [x, y, -15.0], Vector3::Z, 4.0, 30.0);
    }
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let front = front(&d);
    let want = "4\u{00D7} \u{00D8}5 \u{21A7} 12, 2 EACH SIDE";
    assert!(front.iter().any(|l| l == want), "{want}: {front:?}");
    vouched_for(&m, &d);
}

/// Holes in a row are stated as one pattern, and a row drilled towards
/// another from the back is a second pattern.
///
/// Mutation: keep only facing holes that stand alone and the far row is
/// called out by nothing (scorecard part L3_D3_C2_000030's Ø5 pair).
#[test]
fn a_row_of_holes_facing_another_row_is_called_out() {
    let at = [(-20.0, 2.0, 12.0), (15.0, 2.0, 12.0)];
    let (mut m, mut s) = block_with_both(&at, &at);
    for (x, y) in [(-33.0, -21.0), (34.0, -14.0), (5.0, -8.0)] {
        s = drill(&mut m, s, [x, y, -15.0], Vector3::Z, 4.0, 30.0);
    }
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let front = front(&d);
    let both = "4\u{00D7} \u{00D8}5 \u{21A7} 12, 2 EACH SIDE";
    let near = "2\u{00D7} \u{00D8}5 \u{21A7} 12";
    let far = "2\u{00D7} \u{00D8}5 \u{21A7} 12 FAR SIDE";
    let has = |w: &str| front.iter().any(|l| l == w);
    assert!(has(both) || (has(near) && has(far)), "{front:?}");
    vouched_for(&m, &d);
}

/// One drill through both walls of a channel makes two holes on one line. Each
/// is a hole through its own wall, and the callout counts them.
///
/// Mutation: count only blind holes on one line as two and the far wall's is
/// called out by nothing (scorecard part L2_D1_C2_000066).
#[test]
fn a_hole_through_each_of_two_walls_is_counted_twice() {
    let (mut m, block) = block_with(&[]);
    // Leave a wall 10 thick front and back.
    let slot = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(100.0, 40.0, 20.0)
            .unwrap(),
    );
    let up = Matrix4::translation(0.0, 0.0, 6.0);
    transform_solid(&mut m, slot, up, TransformOptions::default()).unwrap();
    let opts = BooleanOptions::default();
    let s = boolean_operation(&mut m, block, slot, BooleanOp::Difference, opts).unwrap();
    let s = drill(&mut m, s, [15.0, -35.0, 4.0], Vector3::Y, 2.5, 70.0);
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let front = front(&d);
    let want = "2\u{00D7} \u{00D8}5 THRU";
    assert!(front.iter().any(|l| l == want), "{want}: {front:?}");
    vouched_for(&m, &d);
}

/// A hole drilled from the back is dashed in FRONT, and its callout there
/// says it is on the far side; a deeper one facing it keeps its own callout.
///
/// Mutation: never say which side and the machinist drills the front.
#[test]
fn a_hole_drilled_from_the_back_says_so() {
    let (m, s) = block_with_both(
        &[(15.0, 4.0, 12.0)],
        &[(15.0, 4.0, 8.0), (-20.0, -3.0, 12.0)],
    );
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let front = front(&d);
    for want in [
        "\u{00D8}5 \u{21A7} 12",
        "\u{00D8}5 \u{21A7} 8 FAR SIDE",
        "\u{00D8}5 \u{21A7} 12 FAR SIDE",
    ] {
        assert!(front.iter().any(|l| l == want), "{want}: {front:?}");
    }
    vouched_for(&m, &d);
}

/// A row of the table says it too: the table is read beside the TOP view, and
/// a blind hole drilled from below is not drilled from there.
///
/// Mutation: leave the side out and both blind holes read alike.
#[test]
fn a_row_for_a_hole_drilled_from_below_says_so() {
    let (mut m, mut s) = block();
    s = drill(&mut m, s, [-15.0, -11.0, 15.0], -Vector3::Z, 3.0, 12.0);
    s = drill(&mut m, s, [21.0, -17.0, -15.0], Vector3::Z, 3.0, 12.0);
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let cells = cells(&d);
    let row = |x: &str| {
        let i = cells.iter().position(|c| c == x).expect("a row");
        (cells[i - 1].clone(), cells[i + 3].clone())
    };
    let (above, below) = (row("25"), row("61"));
    assert_eq!(above.1, "\u{21A7} 7");
    assert_eq!(below.1, "\u{21A7} 7 FAR SIDE");
    assert_ne!(above.0[..1], below.0[..1], "not one group: {cells:?}");
    vouched_for(&m, &d);
}

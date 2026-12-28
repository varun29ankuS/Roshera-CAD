// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Every view shows the side it is named after, the right way round.
//!
//! A view is a camera: with the page's right and up fixed, the viewer stands
//! on the side `right x up` points to. FRONT was laid out as seen from the
//! front but had its hidden lines found from the back; RIGHT and LEFT were
//! laid out left for right; the isometric and every rendered picture were
//! mirror images (found 2026-12-27 on scorecard part L2_D2_C1_000080, whose
//! back hole was drawn solid in FRONT).
//!
//! The expected places below are written from drafting convention, never from
//! the kernel's own view directions. The front of a part faces -Y, its right
//! side +X, its top +Z.

use geometry_engine::drawing::projection::project_point;
use geometry_engine::drawing::types::{ProjectedCircle, ProjectionType};
use geometry_engine::drawing::{is_point_hidden, project_solid_edges_visibility};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::render::{render_solid, CanonicalView, RenderMode, RenderOptions};

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        o => panic!("{o:?}"),
    }
}

/// 80 x 60 x 20, centred, with one blind hole 5 deep in each of its six
/// faces, every one of its own radius and off centre both ways.
fn six_holes() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let mut s = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(80.0, 60.0, 20.0)
            .unwrap(),
    );
    for (from, way, r) in [
        ([15.0, -40.0, 4.0], Vector3::Y, 2.0),   // front
        ([-20.0, 40.0, 3.0], -Vector3::Y, 2.5),  // back
        ([50.0, 10.0, -3.0], -Vector3::X, 3.0),  // right
        ([-50.0, -15.0, 2.0], Vector3::X, 1.5),  // left
        ([25.0, -12.0, 20.0], -Vector3::Z, 4.0), // top
        ([-25.0, 12.0, -20.0], Vector3::Z, 3.5), // bottom
    ] {
        let tool = solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(from[0], from[1], from[2]), way, r, 15.0)
                .unwrap(),
        );
        s = boolean_operation(
            &mut m,
            s,
            tool,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .unwrap();
    }
    (m, s)
}

fn at(circles: &[ProjectedCircle], r: f64) -> Option<[f64; 2]> {
    circles
        .iter()
        .find(|c| (c.r - r).abs() < 1e-6)
        .map(|c| [c.cx, c.cy])
}

#[test]
fn a_hole_is_solid_in_the_view_of_its_own_face_and_dashed_in_the_opposite_one() {
    use ProjectionType::{Bottom, Front, Left, Right, Top};
    let (m, s) = six_holes();
    // (view, radius of the hole drilled into the face it looks at, where it
    //  is on the page, radius of the hole in the face behind, where that is)
    let cases = [
        (Front, 2.0, [15.0, 4.0], 2.5, [-20.0, 3.0]),
        // Seen from the right, the front is at the left hand: page x = y.
        (Right, 3.0, [10.0, -3.0], 1.5, [-15.0, 2.0]),
        // Seen from the left, the front is at the right hand: page x = -y.
        (Left, 1.5, [15.0, 2.0], 3.0, [-10.0, -3.0]),
        (Top, 4.0, [25.0, -12.0], 3.5, [-25.0, 12.0]),
        (Bottom, 3.5, [-25.0, -12.0], 4.0, [25.0, 12.0]),
    ];
    let mut wrong = Vec::new();
    for (view, near, near_at, far, far_at) in cases {
        let e = project_solid_edges_visibility(&m, s, view, 48).unwrap();
        let mut check = |what: &str, got: Option<[f64; 2]>, want: Option<[f64; 2]>| {
            let same = match (got, want) {
                (Some(g), Some(w)) => (g[0] - w[0]).hypot(g[1] - w[1]) < 1e-6,
                (None, None) => true,
                _ => false,
            };
            if !same {
                wrong.push(format!("{view:?} {what}: drawn at {got:?}, not {want:?}"));
            }
        };
        check("near hole, solid", at(&e.circles, near), Some(near_at));
        check("far hole, solid", at(&e.circles, far), None);
        check("far hole, dashed", at(&e.hidden_circles, far), Some(far_at));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Whatever the projection, what is nearest the side `right x up` points to
/// is in plain sight and what is farthest from it is hidden.
#[test]
fn the_viewer_stands_where_right_and_up_say() {
    let mut m = BRepModel::new();
    let b = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(20.0, 20.0, 20.0)
            .unwrap(),
    );
    let h = 0.5_f64.sqrt();
    for view in [
        ProjectionType::Front,
        ProjectionType::Right,
        ProjectionType::Left,
        ProjectionType::Top,
        ProjectionType::Bottom,
        ProjectionType::Isometric,
        // A section's kind of view: right, up, and the side of the viewer.
        ProjectionType::Custom {
            rotation: [h, h, 0.0, 0.0, 0.0, 1.0, h, -h, 0.0],
        },
    ] {
        let axes = [Vector3::X, Vector3::Y, Vector3::Z];
        let page = axes.map(|a| project_point(view, Point3::new(a.x, a.y, a.z)));
        let right = Vector3::new(page[0][0], page[1][0], page[2][0]);
        let up = Vector3::new(page[0][1], page[1][1], page[2][1]);
        let viewer = right.cross(&up);
        for a in axes {
            let side = a.dot(&viewer);
            if side.abs() < 0.3 {
                continue; // seen edge-on
            }
            let near = a * (10.0 * side.signum());
            let near = Point3::new(near.x, near.y, near.z);
            let far = Point3::new(-near.x, -near.y, -near.z);
            assert!(
                !is_point_hidden(&m, b, view, near).unwrap(),
                "{view:?}: the face at {near:?} is towards the viewer"
            );
            assert!(
                is_point_hidden(&m, b, view, far).unwrap(),
                "{view:?}: the face at {far:?} is away from the viewer"
            );
        }
    }
}

/// The isometric shows the three faces the other three views are named after,
/// the front at the left hand and the right side at the right.
#[test]
fn the_isometric_shows_front_right_and_top() {
    let (m, s) = six_holes();
    let iso = ProjectionType::Isometric;
    let front = Point3::new(-30.0, -30.0, -5.0);
    let right = Point3::new(40.0, -20.0, 5.0);
    let top = Point3::new(-20.0, 10.0, 10.0);
    for (name, p) in [("front", front), ("right side", right), ("top", top)] {
        assert!(!is_point_hidden(&m, s, iso, p).unwrap(), "{name} in sight");
    }
    let (f, r) = (
        project_point(iso, Point3::new(0.0, -30.0, 0.0)),
        project_point(iso, Point3::new(40.0, 0.0, 0.0)),
    );
    assert!(f[0] < r[0], "front at {f:?}, right side at {r:?}");
}

/// The pictures an agent is shown are the right way round too: the floor of
/// the hole in the face looked at lies on the side of the picture it is on.
#[test]
fn a_rendered_view_is_not_a_mirror_image() {
    let (m, s) = six_holes();
    for (view, across, up) in [
        (CanonicalView::Front, 15.0, 4.0),
        (CanonicalView::Right, 10.0, -3.0),
        (CanonicalView::Top, 25.0, -12.0),
    ] {
        let f = render_solid(
            &m,
            s,
            &RenderOptions {
                view,
                mode: RenderMode::FaceIds,
                ..Default::default()
            },
        )
        .unwrap();
        // Two faces are square to the view: the big one and the hole's floor.
        let mut seen: std::collections::BTreeMap<[u8; 3], (f64, f64, f64)> = Default::default();
        for (k, p) in f.pixels.chunks_exact(3).enumerate() {
            if p != [255, 255, 255] {
                let q = seen.entry([p[0], p[1], p[2]]).or_default();
                q.0 += 1.0;
                q.1 += (k % f.width) as f64;
                q.2 += (k / f.width) as f64;
            }
        }
        let floor = seen
            .values()
            .filter(|q| q.0 > 20.0)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap();
        let x = floor.1 / floor.0 - 0.5 * f.width as f64;
        let y = 0.5 * f.height as f64 - floor.2 / floor.0;
        assert!(
            x * across > 0.0 && y * up > 0.0,
            "{view:?}: the hole {across} across and {up} up is drawn at {x:.0}, {y:.0} pixels"
        );
    }
}

/// SECTION A-A's line stands on the holes it cuts, and its arrows point the way
/// the section is seen, in the view from the right as in every other.
///
/// The two holes run left to right through the block near its front, so seen
/// from the right they are at the left hand, page x = -17.
///
/// Mutation: place the line at page x = -y and it stands on solid metal, 17 to
/// the right.
#[test]
fn the_cutting_line_stands_on_the_holes_it_cuts() {
    use geometry_engine::drawing::dimensioning::standard_drawing_auto;
    let mut m = BRepModel::new();
    let mut s = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(80.0, 60.0, 40.0)
            .unwrap(),
    );
    for z in [-9.0, 11.0] {
        let tool = solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(-50.0, -17.0, z), Vector3::X, 4.0, 100.0)
                .unwrap(),
        );
        s = boolean_operation(
            &mut m,
            s,
            tool,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .unwrap();
    }
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let line = d.cutting_plane_line.as_ref().expect("a cutting line");
    assert_eq!(
        d.views[line.ax_view_idx].projection,
        ProjectionType::Right,
        "the holes are round in RIGHT"
    );
    assert!((line.p0[0] + 17.0).abs() < 1e-9, "{line:?}");
    assert!((line.p1[0] + 17.0).abs() < 1e-9, "{line:?}");
    // The section is seen from behind, looking to the front: page left.
    let cut = d.section.as_ref().expect("section");
    assert_eq!(cut.normal, [0.0, 1.0, 0.0]);
    assert!((line.arrow_dir[0] + 1.0).abs() < 1e-9, "{line:?}");
}

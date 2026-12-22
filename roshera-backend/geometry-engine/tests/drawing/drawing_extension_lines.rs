// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Extension lines start at the FEATURE (drawings round D-A, F1).
//!
//! ISO 129-1 / ASME Y14.5: an extension line starts a small visible gap from
//! the feature it names and runs past the dimension line. The layout started
//! every one at the view's bounding box, so a dimension to a step inside the
//! outline had extension lines that touched nothing of it (the audit's
//! "extension lines to nothing": the linkage TOP, CADGenBench 114 FRONT).

use geometry_engine::drawing::dimensioning::{standard_drawing_auto, Dimension2d};
use geometry_engine::drawing::layout::{compute_layout, PlacedDimension};
use geometry_engine::drawing::types::{Drawing, ProjectedView};
use geometry_engine::drawing::verify::{verify_drawing, DrawingIssueKind};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::extrude::{
    create_face_from_profile_with_plane, extrude_face, ExtrudeOptions,
};
use geometry_engine::primitives::curve::{Line, ParameterRange};
use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;

fn line(m: &mut BRepModel, a: (f64, f64), b: (f64, f64)) -> u32 {
    let va = m.vertices.add_or_find(a.0, a.1, 0.0, 1e-9);
    let vb = m.vertices.add_or_find(b.0, b.1, 0.0, 1e-9);
    let cid = m.curves.add(Box::new(Line::new(
        Point3::new(a.0, a.1, 0.0),
        Point3::new(b.0, b.1, 0.0),
    )));
    m.edges.add(Edge::new(
        0,
        va,
        vb,
        cid,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ))
}

/// A 60 x 30 block, 40 deep, with a step-sided slot 20 wide and 10 deep in
/// its top: x in [20, 40], y in [20, 30]. In TOP the slot's walls are lines
/// INSIDE the outline, 20 mm in from its lower edge.
fn slotted_block() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let pts = [
        (0.0, 0.0),
        (60.0, 0.0),
        (60.0, 30.0),
        (40.0, 30.0),
        (40.0, 20.0),
        (20.0, 20.0),
        (20.0, 30.0),
        (0.0, 30.0),
    ];
    let edges: Vec<u32> = (0..pts.len())
        .map(|i| line(&mut m, pts[i], pts[(i + 1) % pts.len()]))
        .collect();
    let face = create_face_from_profile_with_plane(&mut m, edges, Point3::ZERO, Vector3::Z)
        .expect("profile face");
    let part = extrude_face(
        &mut m,
        face,
        ExtrudeOptions {
            direction: Vector3::Z,
            distance: 40.0,
            ..ExtrudeOptions::default()
        },
    )
    .expect("extrude");
    assert!(m.certify_solid(part).is_sound(), "fixture: a sound part");
    (m, part)
}

/// A view-space point on the sheet.
fn to_sheet(v: &ProjectedView, sheet_h: f64, p: [f64; 2]) -> [f64; 2] {
    [
        v.position_mm[0] + p[0] * v.scale,
        (sheet_h - v.position_mm[1]) - p[1] * v.scale,
    ]
}

fn seg_dist(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 < 1e-18 {
        0.0
    } else {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
    };
    let (qx, qy) = (a[0] + t * dx, a[1] + t * dy);
    ((p[0] - qx).powi(2) + (p[1] - qy).powi(2)).sqrt()
}

/// Distance on the sheet from `p` to the nearest VISIBLE ink of `faces`
/// (every visible polyline when `faces` is empty): polylines by their
/// source faces, circles by theirs.
fn distance_to_ink(v: &ProjectedView, sheet_h: f64, faces: &[u32], p: [f64; 2]) -> f64 {
    let names = |fs: &[u32]| faces.is_empty() || fs.iter().any(|f| faces.contains(f));
    let mut best = f64::INFINITY;
    for (i, pl) in v.polylines.iter().enumerate() {
        let named = v
            .polyline_sources
            .get(i)
            .is_some_and(|s| names(&s.face_ids));
        if !named {
            continue;
        }
        for w in pl.points.windows(2) {
            let (a, b) = (to_sheet(v, sheet_h, w[0]), to_sheet(v, sheet_h, w[1]));
            best = best.min(seg_dist(p, a, b));
        }
    }
    for c in v.circles.iter().filter(|c| names(&c.face_ids)) {
        let centre = to_sheet(v, sheet_h, [c.cx, c.cy]);
        let r = c.r * v.scale;
        let d = ((p[0] - centre[0]).powi(2) + (p[1] - centre[1]).powi(2)).sqrt();
        best = best.min((d - r).abs());
    }
    best
}

/// A stacked straight dimension: not an ordinate value, an angle's arc or a
/// leader, and its line square to the sheet.
fn stacked_linear(pd: &PlacedDimension) -> bool {
    let leader = (pd.ext[1][0][0] - pd.ext[1][1][0]).abs() < 1e-9
        && (pd.ext[1][0][1] - pd.ext[1][1][1]).abs() < 1e-9;
    let square = (pd.line[0][0] - pd.line[1][0]).abs() < 1e-9
        || (pd.line[0][1] - pd.line[1][1]).abs() < 1e-9;
    !pd.ordinate && pd.arc.is_none() && !leader && square
}

fn dim_of<'d>(d: &'d Drawing, view: usize, id: &str) -> Option<&'d Dimension2d> {
    d.views.get(view)?.dimensions.iter().find(|x| x.id == id)
}

/// Every placed linear dimension's two extension lines start within 2 mm
/// of visible ink of the faces it names (any visible ink for an overall
/// extent, which names none), and the quality check reports no detached
/// extension line.
///
/// The slot's depth from the bottom ("20" along Y) reads in TOP and in
/// RIGHT; in RIGHT the slot's floor is hidden behind the block's end, so
/// its extension line could reach nothing of it there: it must be stated in
/// TOP (F2's visibility rule in `dedup_dimensions_global`).
///
/// Mutations: start extension lines at the view's bounding box again
/// (`edge + out * GAP` in `place_dimensions_led`) -> the slot's lines start
/// 20 mm short of its walls in TOP -> RED; drop the visibility rule -> the
/// depth stays in RIGHT, 20 mm from its hidden floor -> RED.
#[test]
fn extension_lines_start_at_the_features_they_name() {
    let (m, s) = slotted_block();
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let layout = compute_layout(&d);
    let sheet_h = d.sheet().height();
    let mut checked = 0;
    let mut detached: Vec<String> = Vec::new();
    for pd in layout.dimensions.iter().filter(|pd| stacked_linear(pd)) {
        let Some(dim) = dim_of(&d, pd.owner_view, &pd.dim_id) else {
            continue;
        };
        let v = &d.views[pd.owner_view];
        for ext in &pd.ext {
            let gap = distance_to_ink(v, sheet_h, &dim.entities, ext[0]);
            checked += 1;
            if gap > 2.0 {
                detached.push(format!(
                    "{} '{}' in {}: starts {gap:.2} mm from its faces {:?}",
                    pd.dim_id, pd.label, v.name, dim.entities
                ));
            }
        }
    }
    assert!(
        checked >= 8,
        "fixture: linear dimensions placed ({checked})"
    );
    assert!(detached.is_empty(), "detached:\n{}", detached.join("\n"));
    let report = verify_drawing(&d);
    let flagged: Vec<&str> = report
        .issues
        .iter()
        .filter(|i| i.kind == DrawingIssueKind::ExtensionLineDetached)
        .map(|i| i.message.as_str())
        .collect();
    assert!(flagged.is_empty(), "{flagged:?}");
}

/// The check's measure is the test's: zero-ish at a real start, and the
/// full gap at a point well clear of the feature (40 mm past the start,
/// away from the part along the extension line: empty paper).
#[test]
fn the_check_measures_the_gap_to_the_named_faces() {
    let (m, s) = slotted_block();
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let layout = compute_layout(&d);
    let sheet_h = d.sheet().height();
    let pd = layout
        .dimensions
        .iter()
        .filter(|pd| stacked_linear(pd))
        .find(|pd| dim_of(&d, pd.owner_view, &pd.dim_id).is_some_and(|x| !x.entities.is_empty()))
        .expect("a linear dimension naming faces");
    let v = &d.views[pd.owner_view];
    let dim = dim_of(&d, pd.owner_view, &pd.dim_id).expect("dimension");
    let start = pd.ext[0][0];
    let along = [pd.ext[0][1][0] - start[0], pd.ext[0][1][1] - start[1]];
    let n = (along[0].powi(2) + along[1].powi(2)).sqrt();
    assert!(n > 1e-9);
    let away = [
        start[0] + along[0] / n * 40.0,
        start[1] + along[1] / n * 40.0,
    ];
    for p in [start, away] {
        let ours = geometry_engine::drawing::verify::extension_line_detached_mm(
            v,
            sheet_h,
            &dim.entities,
            p,
        );
        let theirs = distance_to_ink(v, sheet_h, &dim.entities, p);
        assert!((ours - theirs).abs() < 1e-6, "{ours} vs {theirs} at {p:?}");
    }
    assert!(
        geometry_engine::drawing::verify::extension_line_detached_mm(
            v,
            sheet_h,
            &dim.entities,
            away
        ) > 30.0
    );
}

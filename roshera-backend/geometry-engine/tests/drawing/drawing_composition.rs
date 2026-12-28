// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A sheet's composition, read for an agent (drawing tools slice 1, H2-H4):
//! the layout summary, the issues and the score of a real automatic sheet,
//! each read off the same layout, space map and quality check the renderer,
//! `drawing_spaces` and the export gate read -- never a second measurement
//! that could disagree with them.

use std::collections::BTreeSet;

use geometry_engine::drawing::composition::{issue_kinds, SCORE_DEFINITIONS};
use geometry_engine::drawing::layout::{compute_layout, view_geometry_rect, SheetItemKind};
use geometry_engine::drawing::{
    added_view, composition, composition_delta, space_map, standard_drawing_auto,
    standard_drawing_on_sheet, verify_drawing, Drawing, IssueSource, ProjectionAngle,
    ProjectionType, Rule, SheetSize, SpaceKind, ViewSource,
};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        o => panic!("{o:?}"),
    }
}

/// A `w` x `d` x 20 plate with `holes` Ø10 through holes along X.
fn plate(w: f64, d: f64, holes: usize) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let mut s = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(w, d, 20.0)
            .unwrap(),
    );
    for k in 0..holes {
        let x = -0.5 * w + (k as f64 + 1.0) * w / (holes as f64 + 1.0);
        let t = solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(x, 0.0, -15.0), Vector3::Z, 5.0, 30.0)
                .unwrap(),
        );
        s = boolean_operation(
            &mut m,
            s,
            t,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .unwrap();
    }
    (m, s)
}

fn auto_sheet() -> (BRepModel, SolidId, Drawing) {
    let (m, s) = plate(120.0, 80.0, 2);
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("the automatic sheet");
    (m, s, d)
}

/// The repo's token estimate: four characters a token (roshera-mcp
/// `estimateTokens`, the kernel registry's `token_estimate`).
fn tokens(json: &str) -> usize {
    json.len().div_ceil(4)
}

/// The summary is read off the sheet as inked: `fill` IS the quality
/// check's `sheet_utilization`, each view's centre is the centre of the
/// geometry box `drawing_move_view` moves, the free regions are the space
/// map's own largest empty rectangles, largest first, and the dimension
/// counts are the layout's.
///
/// Mutations: report the map's `cover` as `fill` -> RED (fill); centre the
/// view CELL instead of its geometry -> RED (centre).
#[test]
fn the_summary_reads_the_sheet_the_renderer_inks() {
    let (_m, _s, d) = auto_sheet();
    let c = composition(&d);
    let s = &c.summary;
    let report = verify_drawing(&d);
    assert_eq!(
        s.fill, report.sheet_utilization,
        "fill is the quality check's own number"
    );
    assert_eq!(s.sheet.size, d.sheet().label());
    assert_eq!(s.views.len(), d.views.len());

    let layout = compute_layout(&d);
    let map = space_map(&d, &layout);
    let sheet_h = d.sheet().height();
    for (vi, v) in s.views.iter().enumerate() {
        assert_eq!(v.name, d.views[vi].name);
        assert_eq!(v.id, d.views[vi].id.0, "the id add_view's like_view takes");
        let geo = view_geometry_rect(&d.views[vi], sheet_h).expect("every view has geometry");
        let want = [0.5 * (geo.x0 + geo.x1), 0.5 * (geo.y0 + geo.y1)];
        let got = v.centre.expect("a centre");
        assert!(
            (got[0] - want[0]).abs() <= 0.05 + 1e-9 && (got[1] - want[1]).abs() <= 0.05 + 1e-9,
            "{}: centre {got:?} is the geometry's {want:?}",
            v.name
        );
        let cell = map.space(&v.space).expect("the view's cell is a space");
        assert_eq!(cell.kind, SpaceKind::ViewCell);
        for b in &v.bands {
            assert!(b.dimensions > 0 && b.depth_mm >= 0.0, "{b:?}");
        }
    }
    assert!(
        s.views.iter().any(|v| !v.bands.is_empty()),
        "a dimensioned sheet has bands"
    );

    let free_in_map: Vec<_> = map
        .spaces
        .iter()
        .filter(|sp| sp.kind == SpaceKind::Free)
        .collect();
    assert!(s.free.len() <= 5 && s.free.len() == free_in_map.len().min(5));
    for (f, sp) in s.free.iter().zip(&free_in_map) {
        assert_eq!(f.id, sp.id, "the map's own free regions, in its order");
        assert!((f.bounds[0] - sp.rect.x0).abs() <= 0.05 + 1e-9);
        assert!((f.bounds[3] - sp.rect.y1).abs() <= 0.05 + 1e-9);
    }
    assert!(
        s.free
            .windows(2)
            .all(|w| w[0].size[0] * w[0].size[1] >= w[1].size[0] * w[1].size[1] - 1.0),
        "largest first: {:?}",
        s.free
    );

    let placed: BTreeSet<(usize, String)> = layout
        .dimensions
        .iter()
        .map(|pd| {
            let base = pd
                .dim_id
                .strip_suffix("-note")
                .or_else(|| pd.dim_id.strip_suffix("-origin"))
                .unwrap_or(&pd.dim_id);
            (pd.owner_view, base.to_string())
        })
        .collect();
    assert_eq!(s.dimensions.placed, placed.len());
    assert!(s.dimensions.placed > 0);
    assert_eq!(s.dimensions.unplaced, c.score.unplaced);
    assert!(s.dimensions.unplaced_first.len() <= 10);
    assert!(
        layout
            .items
            .iter()
            .any(|it| it.kind == SheetItemKind::TitleBlock)
            == s.title_block.is_some()
    );

    let json = serde_json::to_string(s).expect("serializes");
    println!(
        "layout summary: {} chars, ~{} tokens",
        json.len(),
        tokens(&json)
    );
    assert!(tokens(&json) < 2000, "{json}");
}

/// Under the 2,000-token budget on a dense sheet too: four bores, a hole
/// table, SECTION A-A, the isometric, and LEFT and BOTTOM views added.
///
/// Control: the same sheet's full space map (what `drawing_spaces` serves)
/// is over the budget, so the bound tells a summary from the map.
#[test]
fn the_summary_stays_inside_its_token_budget_on_a_dense_sheet() {
    let (m, s) = plate(200.0, 120.0, 4);
    let mut d = standard_drawing_on_sheet(
        &m,
        s,
        uuid::Uuid::nil(),
        ProjectionAngle::Third,
        SheetSize::A1.landscape(),
        1.0,
    )
    .expect("the plate fits A1 at 1:1");
    let front = d
        .views
        .iter()
        .position(|v| matches!(v.projection, ProjectionType::Front))
        .expect("FRONT");
    for (proj, name) in [
        (ProjectionType::Left, "LEFT"),
        (ProjectionType::Bottom, "BOTTOM"),
    ] {
        let mut v = added_view(
            &m,
            ViewSource::Part {
                part_id: uuid::Uuid::nil(),
                solid_id: s,
            },
            proj,
            name,
            [0.0, 0.0],
            1.0,
        )
        .expect("projected");
        let at = geometry_engine::drawing::layout::free_view_position(&d, &v, Some(front))
            .expect("room on A1");
        v.position_mm = at;
        d.add_view(v);
    }
    assert!(d.views.len() >= 6, "{}", d.views.len());
    let summary = composition(&d).summary;
    assert_eq!(summary.views.len(), d.views.len());
    let json = serde_json::to_string(&summary).expect("serializes");
    println!(
        "dense layout summary: {} views, {} chars, ~{} tokens",
        d.views.len(),
        json.len(),
        tokens(&json)
    );
    assert!(tokens(&json) < 2000, "{} tokens: {json}", tokens(&json));
    let map = space_map(&d, &compute_layout(&d));
    let map_json = serde_json::to_string(&map).expect("serializes");
    println!("its space map: ~{} tokens", tokens(&map_json));
    assert!(
        tokens(&map_json) > 2000,
        "control: the full map is over the budget the summary keeps"
    );
}

/// The issues are every finding of the space map and every issue of the
/// quality check -- no kind the code does not compute, no finding dropped --
/// each with an id unique on the sheet and the same on every reading.
///
/// Mutation: drop the quality check's issues from the list -> RED (count).
#[test]
fn the_issues_are_every_finding_and_every_check_issue_with_stable_ids() {
    let (_m, _s, d) = auto_sheet();
    let layout = compute_layout(&d);
    let map = space_map(&d, &layout);
    let report = verify_drawing(&d);
    let c = composition(&d);
    assert_eq!(
        c.issues.len(),
        map.findings.len() + report.issues.len(),
        "every finding and every check issue"
    );
    assert_eq!(
        c.issues
            .iter()
            .filter(|i| i.source == IssueSource::Check)
            .count(),
        report.issues.len()
    );
    let ids: BTreeSet<&str> = c.issues.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids.len(), c.issues.len(), "ids are unique");
    let again = composition(&d);
    assert_eq!(
        c.issues.iter().map(|i| &i.id).collect::<Vec<_>>(),
        again.issues.iter().map(|i| &i.id).collect::<Vec<_>>(),
        "the same sheet, the same ids"
    );
    let kinds: BTreeSet<String> = issue_kinds().into_iter().collect();
    for i in &c.issues {
        assert!(kinds.contains(&i.kind), "{} is not a computed kind", i.kind);
        if i.source == IssueSource::Spaces {
            let space = i.space.as_deref().expect("a finding is in a space");
            assert!(map.space(space).is_some(), "{space}");
            assert!(i.bounds.is_some());
        }
        for e in &i.elements {
            let addressable = d.find_dimension(e).is_some()
                || d.views.iter().any(|v| &v.name == e)
                || e.starts_with("fcf:")
                || e.starts_with("datum ")
                || e.starts_with("table:")
                || layout.dimensions.iter().any(|pd| &pd.dim_id == e);
            assert!(addressable, "{e} is named as an element of {}", i.id);
        }
    }
}

/// What an edit did, told by id: the issues added are exactly those the
/// after reading has and the before one lacks, the removed ones the reverse,
/// and every score number is `[before, after]`. Here the edit is a change of
/// paper: the same part on A3 and on A0.
///
/// Mutation: build `issues_added` from the BEFORE reading -> RED; swap a
/// score pair -> RED.
#[test]
fn an_edit_reports_the_issues_it_added_and_removed_by_id() {
    let (m, s) = plate(120.0, 80.0, 2);
    let on = |size: SheetSize| {
        standard_drawing_on_sheet(
            &m,
            s,
            uuid::Uuid::nil(),
            ProjectionAngle::Third,
            size.landscape(),
            1.0,
        )
        .expect("fits")
    };
    let before = composition(&on(SheetSize::A3));
    let after = composition(&on(SheetSize::A0));
    let delta = composition_delta(&before, &after);
    let was: BTreeSet<&str> = before.issues.iter().map(|i| i.id.as_str()).collect();
    let now: BTreeSet<&str> = after.issues.iter().map(|i| i.id.as_str()).collect();
    let added: BTreeSet<&str> = delta.issues_added.iter().map(|i| i.id.as_str()).collect();
    let removed: BTreeSet<&str> = delta.issues_removed.iter().map(String::as_str).collect();
    assert_eq!(added, now.difference(&was).copied().collect());
    assert_eq!(removed, was.difference(&now).copied().collect());
    assert!(
        !added.is_empty(),
        "A0 for a small plate adds the EMPTY finding: {:?}",
        after.issues
    );
    assert_eq!(
        delta.score.get("fill"),
        Some(&[Some(before.score.fill), Some(after.score.fill)])
    );
    assert_eq!(
        delta.score.get("text_height_required_mm"),
        Some(&[Some(2.5), Some(3.5)]),
        "A3 asks 2.5 mm capitals, A0 3.5 mm"
    );
    assert_eq!(delta.score.len(), SCORE_DEFINITIONS.len());
}

/// The score is the quality check's and the space map's own numbers: fill
/// the check's utilization, cover the very number the EMPTY rule judges,
/// the grade and below-bar the map's, the smallest capital height the one
/// TEXT-HEIGHT measured. Every number is defined, in order.
///
/// Mutations: report the map's grade as `cover` -> RED (cover vs EMPTY);
/// `rule_text_height` returns its LARGEST height -> RED (min text height).
#[test]
fn the_score_reads_the_quality_check_and_the_space_map() {
    let (m, s) = plate(120.0, 80.0, 2);
    let mut d = standard_drawing_on_sheet(
        &m,
        s,
        uuid::Uuid::nil(),
        ProjectionAngle::Third,
        SheetSize::A0.landscape(),
        1.0,
    )
    .expect("fits A0");
    // Too long for its cell: set smaller than the sheet's lettering.
    d.title_block.material = "Stainless steel 316L, cold rolled, 2B finish, EN 10088-2, \
                                certificate 3.1 to EN 10204"
        .into();
    let layout = compute_layout(&d);
    let map = space_map(&d, &layout);
    let report = verify_drawing(&d);
    let score = composition(&d).score;
    assert_eq!(score.fill, report.sheet_utilization);
    assert_eq!(score.grade, map.grade);
    assert_eq!(score.below_bar, map.below_bar);
    assert_eq!(score.spaces, map.spaces.len());
    assert_eq!(score.layout_errors, report.error_count());
    assert_eq!(score.layout_warnings, report.warning_count());
    let empty = map
        .findings
        .iter()
        .find(|f| f.rule == Rule::Empty && f.unit == "fraction" && f.message.contains("cover"))
        .expect("a 120 mm plate on A0 is mostly empty paper");
    assert_eq!(score.cover, empty.measured, "the number EMPTY judges");
    let smallest_flagged = map
        .findings
        .iter()
        .filter(|f| f.rule == Rule::TextHeight)
        .map(|f| f.measured)
        .reduce(f64::min)
        .expect("the material is under 3.5 mm on A0");
    assert_eq!(score.min_text_height_mm, Some(smallest_flagged));
    assert_eq!(score.text_height_required_mm, 3.5);
    let names: Vec<&str> = score.metrics().iter().map(|(n, _)| *n).collect();
    let defined: Vec<&str> = SCORE_DEFINITIONS.iter().map(|(n, _)| *n).collect();
    assert_eq!(names, defined, "every number is defined, in order");
    // The JSON names every field the definitions name.
    let json = serde_json::to_value(&score).expect("serializes");
    for n in defined {
        assert!(json.get(n).is_some(), "{n} in {json}");
    }
}

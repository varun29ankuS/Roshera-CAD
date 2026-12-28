// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Views the agent chooses: a section through a named hole, a detail round a
//! named face, a view square to a slanted wall.
//!
//! The part is a block 80 x 60 x 25 standing in x 0..80, y 0..60, z 0..25,
//! its far right corner cut by a wall from (80, 20) to (50, 60): 50 long,
//! facing (0.8, 0.6). Two holes run down through it: Ø8 at (20, 15) and Ø6 at
//! (45, 40). Every expected place below is worked out from those numbers.

use geometry_engine::drawing::added_dimension::{
    plan_add, Along, DimensionPlan, DimensionRefusal, DimensionRequest, FeaturePick,
};
use geometry_engine::drawing::authored_view::{plan_view, replay, Cut, PageDirection, ViewSpec};
use geometry_engine::drawing::dimensioning::standard_drawing_on_sheet;
use geometry_engine::drawing::dxf::render_drawing_dxf;
use geometry_engine::drawing::sheet_certificate::{certify_drawing, SheetFactKind, SheetVerdict};
use geometry_engine::drawing::svg::render_drawing_svg;
use geometry_engine::drawing::types::{Drawing, ProjectedView, ProjectionAngle, SheetSize};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::extrude::{extrude_polygon, ExtrudeOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::readable::adjacency::{attributed_adjacency_graph, FaceGeometry};

const HOLES: [(f64, f64, f64); 2] = [(20.0, 15.0, 4.0), (45.0, 40.0, 3.0)];

fn block(holes: &[(f64, f64, f64)]) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    m.set_event_key(Some("block".to_string()));
    let outline = [
        (0.0, 0.0),
        (80.0, 0.0),
        (80.0, 20.0),
        (50.0, 60.0),
        (0.0, 60.0),
    ]
    .map(|(x, y)| Point3::new(x, y, 0.0));
    let opts = ExtrudeOptions {
        distance: 25.0,
        ..ExtrudeOptions::default()
    };
    let mut s = extrude_polygon(&mut m, &outline, opts, Tolerance::default()).expect("block");
    for (i, &(x, y, r)) in holes.iter().enumerate() {
        m.set_event_key(Some(format!("tool-{i}")));
        let GeometryId::Solid(tool) = TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(x, y, -5.0), Vector3::Z, r, 35.0)
            .unwrap()
        else {
            panic!("a cylinder is a solid")
        };
        m.set_event_key(Some(format!("hole-{i}")));
        s = boolean_operation(
            &mut m,
            s,
            tool,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .unwrap();
    }
    m.set_event_key(None);
    (m, s)
}

fn sheet(m: &BRepModel, s: SolidId) -> Drawing {
    let mut d = standard_drawing_on_sheet(
        m,
        s,
        uuid::Uuid::nil(),
        ProjectionAngle::default(),
        SheetSize::A2.landscape(),
        1.0,
    )
    .expect("sheet");
    d.id.0 = uuid::Uuid::from_u128(0x5eed);
    d.stabilize_view_ids();
    d
}

fn hole(m: &BRepModel, s: SolidId, r: f64) -> u32 {
    face(
        m,
        s,
        |g| matches!(g, FaceGeometry::Cylinder { radius, .. } if (radius - r).abs() < 1e-6),
    )
}

/// The flat face looking along `n` that holds `(x, y, z)`.
fn wall(m: &BRepModel, s: SolidId, n: [f64; 3], at: [f64; 3]) -> u32 {
    face(m, s, |g| match g {
        FaceGeometry::Plane { origin, normal } => {
            (0..3).all(|i| (normal[i] - n[i]).abs() < 1e-9)
                && (0..3)
                    .map(|i| n[i] * (origin[i] - at[i]))
                    .sum::<f64>()
                    .abs()
                    < 1e-6
        }
        _ => false,
    })
}

fn face(m: &BRepModel, s: SolidId, is: impl Fn(&FaceGeometry) -> bool) -> u32 {
    attributed_adjacency_graph(m, s)
        .nodes
        .iter()
        .find(|n| is(&n.geometry))
        .map(|n| n.face)
        .expect("the face")
}

fn through(faces: &[u32]) -> Cut<u32> {
    Cut {
        through: faces.to_vec(),
        along: None,
        offset_mm: None,
    }
}

fn section(on: &str, cut: Cut<u32>) -> ViewSpec<u32> {
    ViewSpec::Section {
        on: on.to_string(),
        cuts: vec![cut],
        flip: false,
        half: false,
    }
}

/// One section of TOP cut along several level lines.
fn stepped(cuts: Vec<Cut<u32>>) -> ViewSpec<u32> {
    ViewSpec::Section {
        on: "TOP".to_string(),
        cuts,
        flip: false,
        half: false,
    }
}

/// A half section of TOP, cut as far as the middle of a round face.
fn half(cut: Cut<u32>) -> ViewSpec<u32> {
    ViewSpec::Section {
        on: "TOP".to_string(),
        cuts: vec![cut],
        flip: false,
        half: true,
    }
}

fn level(face: u32) -> Cut<u32> {
    Cut {
        along: Some(PageDirection::Horizontal),
        ..through(&[face])
    }
}

fn chosen(
    m: &BRepModel,
    d: &Drawing,
    spec: &ViewSpec<u32>,
) -> Result<DimensionPlan, DimensionRefusal> {
    plan_view(m, d, spec, None, None, None)
}

fn view<'d>(d: &'d Drawing, plan: &DimensionPlan) -> &'d ProjectedView {
    let id = plan.edit.authored_views[0].id;
    d.views.iter().find(|v| v.id.0 == id).expect("on the sheet")
}

/// Page x of every line of the view that runs straight up it for `tall`.
fn uprights(v: &ProjectedView, tall: f64) -> Vec<f64> {
    let mut x: Vec<f64> = v
        .polylines
        .iter()
        .filter_map(|p| {
            let (a, b) = (p.points.first()?, p.points.last()?);
            ((a[0] - b[0]).abs() < 1e-6 && ((a[1] - b[1]).abs() - tall).abs() < 1e-6)
                .then_some(a[0])
        })
        .collect();
    x.sort_by(f64::total_cmp);
    x.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    x
}

fn near(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6)
}

/// A level cut through the Ø8 hole on TOP. The viewer stands above the line,
/// behind the part, so x runs to the left: the hole's walls are at -24 and
/// -16, the block's ends at -80 and 0. The line is at y 15, 5 past the outline
/// at both ends, its arrows down the page.
///
/// Mutation: leave the sight the other way (`side` not turned) -> the walls
/// stand at 16 and 24 -> RED.
#[test]
fn a_section_goes_through_the_hole_it_names() {
    let (m, s) = block(&HOLES);
    let d = sheet(&m, s);
    let plan = chosen(&m, &d, &section("TOP", level(hole(&m, s, 4.0)))).expect("a section");
    let v = view(&plan.drawing, &plan);
    assert!(
        near(&uprights(v, 25.0), &[-80.0, -24.0, -16.0, 0.0]),
        "{:?}",
        uprights(v, 25.0)
    );
    let kept = plan.drawing.sections.last().expect("listed");
    assert_eq!(v.name, kept.name());
    let line = kept.line.as_ref().expect("its cutting line");
    assert_eq!(plan.drawing.views[line.ax_view_idx].name, "TOP");
    let mut ends = [line.p0, line.p1];
    ends.sort_by(|a, b| a[0].total_cmp(&b[0]));
    assert!(near(&ends.concat(), &[-5.0, 15.0, 85.0, 15.0]), "{ends:?}");
    assert!(near(&line.arrow_dir, &[0.0, -1.0]), "{line:?}");

    // Certified: what it cuts is read off the part.
    let cert = certify_drawing(&m, &plan.drawing);
    assert!(cert.sound, "{:#?}", cert.facts);
    let cuts = cert.section_cuts.last().expect("read back");
    assert_eq!(cuts.letter, kept.letter);

    // Every export marks it: the letter at both ends of the line. The border's
    // zone letters are on the sheet already, so count what the section added.
    let svg = render_drawing_svg(&plan.drawing);
    let dxf = String::from_utf8_lossy(&render_drawing_dxf(&plan.drawing).expect("dxf")).to_string();
    let at_line = "class=\"cutting-plane-label\" x=";
    let ends_with = format!(">{}</text>", kept.letter);
    let marked = |svg: &str| {
        svg.lines()
            .filter(|l| l.contains(at_line) && l.ends_with(&ends_with))
            .count()
    };
    assert_eq!((marked(&render_drawing_svg(&d)), marked(&svg)), (0, 2));
    let alone = |dxf: &str| dxf.lines().filter(|l| l.trim() == kept.letter).count();
    let before = String::from_utf8_lossy(&render_drawing_dxf(&d).expect("dxf")).to_string();
    assert_eq!(alone(&dxf), alone(&before) + 2, "the letter in the DXF");
}

/// A distance added on that section lands on its lines: from the block's left
/// end (page 0) to the hole's axis (page -20).
///
/// Mutation: draw the section from the point it is cut at -> its lines are
/// 20 off the dimension -> RED.
#[test]
fn a_dimension_on_a_section_lands_on_its_lines() {
    let (m, s) = block(&HOLES);
    let d = sheet(&m, s);
    let bore = hole(&m, s, 4.0);
    let cut = chosen(&m, &d, &section("TOP", level(bore))).expect("a section");
    let name = view(&cut.drawing, &cut).name.clone();
    let plan = plan_add(
        &m,
        &cut.drawing,
        &name,
        &DimensionRequest::Linear {
            from: FeaturePick::Plane {
                face: wall(&m, s, [-1.0, 0.0, 0.0], [0.0; 3]),
            },
            to: FeaturePick::Axis { face: bore },
            along: Along::X,
        },
        "agent",
    )
    .expect("measured");
    let v = view(&plan.drawing, &cut);
    let added = v
        .dimensions
        .iter()
        .find(|x| x.id == plan.dimensions[0])
        .expect("on the section");
    assert!((added.value - 20.0).abs() < 1e-9);
    let mut x = [added.a[0], added.b[0]];
    x.sort_by(f64::total_cmp);
    assert!(near(&x, &[-20.0, 0.0]), "{added:?}");
    let e = &v.extent;
    assert!(near(&[e.min_x, e.max_x], &[-80.0, 0.0]), "{e:?}");
}

/// The other ways a line is placed: through two holes, into the part from a
/// wall, and midway between two walls.
#[test]
fn a_cut_line_runs_by_what_it_names() {
    let (m, s) = block(&HOLES);
    let d = sheet(&m, s);
    let plane_of = |cut: Cut<u32>| {
        let plan = chosen(&m, &d, &section("TOP", cut)).expect("a section");
        let p = plan.drawing.sections.last().unwrap().plane;
        (p.origin, p.normal)
    };
    // How far a point stands off the plane.
    let off = |(o, n): ([f64; 3], [f64; 3]), p: [f64; 3]| -> f64 {
        (0..3).map(|i| (p[i] - o[i]) * n[i]).sum::<f64>().abs()
    };
    let both = plane_of(through(&[hole(&m, s, 4.0), hole(&m, s, 3.0)]));
    assert!(off(both, [20.0, 15.0, 3.0]) < 1e-9 && off(both, [45.0, 40.0, 9.0]) < 1e-9);

    let left = wall(&m, s, [-1.0, 0.0, 0.0], [0.0; 3]);
    let inside = plane_of(Cut {
        offset_mm: Some(12.0),
        ..through(&[left])
    });
    assert!(off(inside, [12.0, 0.0, 0.0]) < 1e-9 && off(inside, [12.0, 50.0, 20.0]) < 1e-9);

    let right = wall(&m, s, [1.0, 0.0, 0.0], [80.0, 0.0, 0.0]);
    let midway = plane_of(through(&[left, right]));
    assert!(off(midway, [40.0, 0.0, 0.0]) < 1e-9 && off(midway, [40.0, 9.0, 9.0]) < 1e-9);
}

/// The wall from (80, 20) to (50, 60) is 50 long and no principal view shows
/// it so. Seen square its ends are at -32 and 18 across the page; the arrow
/// on TOP points at its middle, (65, 40), into the part.
///
/// Mutation: turn the page's right the other way in `page_axes` -> the ends
/// are at -18 and 32 -> RED.
#[test]
fn a_slanted_wall_is_seen_at_its_true_length() {
    let (m, s) = block(&HOLES);
    let d = sheet(&m, s);
    let slant = wall(&m, s, [0.8, 0.6, 0.0], [80.0, 20.0, 0.0]);
    let plan = chosen(
        &m,
        &d,
        &ViewSpec::SquareTo {
            face: slant,
            on: None,
        },
    )
    .expect("a view");
    let v = view(&plan.drawing, &plan);
    let x = uprights(v, 25.0);
    for end in [-32.0, 18.0] {
        assert!(x.iter().any(|x| (x - end).abs() < 1e-6), "{end}: {x:?}");
    }
    let arrow = &plan.drawing.view_arrows[0];
    assert_eq!(v.name, format!("VIEW {}", arrow.letter));
    assert_eq!(plan.drawing.views[arrow.on_view_idx].name, "TOP");
    assert!(near(&arrow.tip, &[65.0, 40.0]), "{arrow:?}");
    assert!(near(&arrow.dir, &[-0.8, -0.6]), "{arrow:?}");
    assert!(render_drawing_svg(&plan.drawing).contains(&format!(">{}</text>", arrow.letter)));
}

/// A detail round the Ø6 hole: centred on it, larger than the view it is taken
/// from, the hole whole inside.
#[test]
fn a_detail_is_drawn_round_the_face_it_names() {
    let (m, s) = block(&HOLES);
    let d = sheet(&m, s);
    let plan = chosen(
        &m,
        &d,
        &ViewSpec::Detail {
            on: "TOP".to_string(),
            around: vec![hole(&m, s, 3.0)],
        },
    )
    .expect("a detail");
    let v = view(&plan.drawing, &plan);
    let kept = plan.drawing.details.last().unwrap();
    assert!((kept.centre[0] - 45.0).abs() < 0.1 && (kept.centre[1] - 40.0).abs() < 0.1);
    assert!(kept.radius > 3.0 && v.scale > 1.0);
    assert!(v.circles.iter().any(|c| (c.r - 3.0).abs() < 1e-6));
    assert_eq!(v.name, format!("DETAIL {}", kept.letter));
}

/// One section through both holes, 25 apart across the page: the line runs at
/// y 15 through the Ø8, steps over halfway between the holes (x 32.5) and runs
/// on at y 40 through the Ø6. Seen from behind, x runs to the left. Each hole
/// shows its walls; the slanted wall is cut at x 65, and beyond it stands the
/// block's end at x 80. Nothing is drawn at the step.
///
/// Mutation: draw every strip at the first plane -> the Ø6 has no walls -> RED;
/// do not clip the strips -> the first plane's hatch runs over the Ø6 -> RED.
#[test]
fn a_stepped_section_goes_through_both_holes() {
    let (m, s) = block(&HOLES);
    let d = sheet(&m, s);
    // Named in the other order: the kernel puts them in order along the line.
    let spec = stepped(vec![level(hole(&m, s, 3.0)), level(hole(&m, s, 4.0))]);
    let plan = chosen(&m, &d, &spec).expect("a stepped section");
    let v = view(&plan.drawing, &plan);
    let expected = [-80.0, -65.0, -48.0, -42.0, -24.0, -16.0, 0.0];
    assert!(
        near(&uprights(v, 25.0), &expected),
        "{:?}",
        uprights(v, 25.0)
    );
    // Hatched to the step from both sides, between the two holes.
    for x in [-40.0, -34.0, -31.0, -26.0] {
        assert!(hatched_over(v, x), "no hatch over x {x}");
    }
    for x in [-45.0, -20.0, -72.0] {
        assert!(!hatched_over(v, x), "hatch over x {x}");
    }

    let kept = plan.drawing.sections.last().expect("listed");
    let line = kept.line.as_ref().expect("its cutting line");
    let path = line.path().concat();
    let along = [-5.0, 15.0, 32.5, 15.0, 32.5, 40.0, 85.0, 40.0];
    let back = [85.0, 40.0, 32.5, 40.0, 32.5, 15.0, -5.0, 15.0];
    assert!(near(&path, &along) || near(&path, &back), "{path:?}");
    assert!(near(&line.arrow_dir, &[0.0, -1.0]), "{line:?}");

    let cert = certify_drawing(&m, &plan.drawing);
    assert!(cert.sound, "{:#?}", cert.facts);
    let cuts = &cert.section_cuts.last().expect("read back").through;
    for r in [3.0, 4.0] {
        let f = hole(&m, s, r);
        assert!(
            cuts.cuts.iter().any(|c| c.face_ids.contains(&f)),
            "{cuts:?}"
        );
    }

    // The history draws the same view from the record alone.
    let bytes = serde_json::to_string(&plan.drawing).expect("saved");
    let back: Drawing = serde_json::from_str(&bytes).expect("read");
    let again = back.sections.last().expect("listed");
    assert_eq!(again.steps, kept.steps);
    // Every export turns with the line: two turns, so three runs.
    let runs = |svg: &str| svg.matches("<line class=\"cutting-plane\"").count();
    assert_eq!(
        runs(&render_drawing_svg(&plan.drawing)),
        runs(&render_drawing_svg(&d)) + 3
    );
}

/// A third hole, Ø6 at (32.5, 27), stands where the step would go: the step
/// moves aside to the nearest place that clears it, and no further.
///
/// Mutation: put the step halfway whatever is there -> it runs through the
/// hole -> RED.
#[test]
fn a_step_goes_round_a_hole() {
    let (m, s) = block(&[HOLES[0], (32.5, 27.0, 3.0), (45.0, 40.0, 2.0)]);
    let d = sheet(&m, s);
    let spec = stepped(vec![level(hole(&m, s, 4.0)), level(hole(&m, s, 2.0))]);
    let plan = chosen(&m, &d, &spec).expect("a stepped section");
    let line = plan.drawing.sections.last().and_then(|x| x.line.clone());
    let line = line.expect("its cutting line");
    let off = (line.corners[0][0] - 32.5).abs();
    assert!(off > 3.0 && off < 3.5, "{line:?}");
    assert_eq!(line.corners[0][0], line.corners[1][0], "square to the line");
}

/// Whether a hatch line of the view passes over page x inside the block.
fn hatched_over(v: &ProjectedView, x: f64) -> bool {
    v.hatch_polylines.iter().any(|l| {
        let xs = l.points.iter().map(|p| p[0]);
        let (lo, hi) = (
            xs.clone().fold(f64::INFINITY, f64::min),
            xs.fold(f64::NEG_INFINITY, f64::max),
        );
        lo < x && x < hi
    })
}

/// A half section through the Ø8: cut as far as its axis at x 20, the other
/// half seen from behind. The cut half is on the page's right (x 0..20): the
/// end of the block and one wall of the hole. The other half shows the
/// block's outside, its corners at x 50 and 80, and no hole; between them
/// stands the hole's centre line and no edge.
///
/// Mutation: leave the uncut strip out -> no line at x 50 -> RED; cut the
/// other half (`way` turned round) -> the wall at x 24 -> RED.
#[test]
fn a_half_section_shows_one_half_from_outside() {
    let (m, s) = block(&HOLES);
    let d = sheet(&m, s);
    let plan = chosen(&m, &d, &half(level(hole(&m, s, 4.0)))).expect("a half section");
    let v = view(&plan.drawing, &plan);
    let expected = [-80.0, -50.0, -16.0, 0.0];
    assert!(
        near(&uprights(v, 25.0), &expected),
        "{:?}",
        uprights(v, 25.0)
    );
    assert!(hatched_over(v, -8.0) && !hatched_over(v, -30.0));
    assert!(
        v.centerlines
            .iter()
            .flat_map(|c| &c.segments)
            .any(|s| (s[0] + 20.0).abs() < 1e-6 && (s[2] + 20.0).abs() < 1e-6),
        "{:?}",
        v.centerlines
    );
    let kept = plan.drawing.sections.last().expect("listed");
    let path = kept
        .line
        .as_ref()
        .expect("its cutting line")
        .path()
        .concat();
    assert!(
        near(&path, &[-5.0, 15.0, 20.0, 15.0, 20.0, 65.0]),
        "{path:?}"
    );
    let cert = certify_drawing(&m, &plan.drawing);
    assert!(cert.sound, "{:#?}", cert.facts);
}

/// A round boss standing behind the plane has sides: two lines and no edge.
/// The section drew its top and foot and left the sides out until 2026-12-28.
///
/// Mutation: leave `face_outlines` out of the section -> no lines 10 tall -> RED.
#[test]
fn a_boss_behind_the_cut_has_its_sides() {
    let (mut m, s) = block(&HOLES[1..]);
    m.set_event_key(Some("boss".to_string()));
    let GeometryId::Solid(boss) = TopologyBuilder::new(&mut m)
        .create_cylinder_3d(Point3::new(20.0, 15.0, 20.0), Vector3::Z, 6.0, 15.0)
        .unwrap()
    else {
        panic!("a cylinder is a solid")
    };
    m.set_event_key(Some("join".to_string()));
    let s = boolean_operation(&mut m, s, boss, BooleanOp::Union, BooleanOptions::default())
        .expect("the boss joined on");
    m.set_event_key(None);
    let d = sheet(&m, s);
    let plan = chosen(&m, &d, &section("TOP", level(hole(&m, s, 3.0)))).expect("a section");
    let v = view(&plan.drawing, &plan);
    assert!(
        near(&uprights(v, 10.0), &[-26.0, -14.0]),
        "{:?}",
        uprights(v, 10.0)
    );
}

/// What cannot be drawn is refused, saying why; nothing is guessed.
#[test]
fn a_view_that_cannot_be_drawn_says_why() {
    let (m, s) = block(&HOLES);
    let d = sheet(&m, s);
    let (bore, left) = (hole(&m, s, 4.0), wall(&m, s, [-1.0, 0.0, 0.0], [0.0; 3]));
    let slant = wall(&m, s, [0.8, 0.6, 0.0], [80.0, 20.0, 0.0]);
    let auto = d.sections[0].name();
    let upright = Cut {
        along: Some(PageDirection::Vertical),
        ..through(&[hole(&m, s, 3.0)])
    };
    let mut half_of_two = half(level(bore));
    if let ViewSpec::Section { cuts, .. } = &mut half_of_two {
        cuts.push(level(hole(&m, s, 3.0)));
    }
    let square = |face| ViewSpec::SquareTo { face, on: None };
    for (spec, reason) in [
        (section("TOP", through(&[left])), "offset_missing"),
        (section("TOP", through(&[left, slant])), "not_parallel"),
        (section("FRONT", through(&[slant])), "not_edge_on"),
        (section("SIDE", level(bore)), "no_such_view"),
        (section(&auto, level(bore)), "cut_of_a_cut"),
        (
            section(
                "TOP",
                Cut {
                    offset_mm: Some(200.0),
                    ..through(&[left])
                },
            ),
            "misses_the_part",
        ),
        (stepped(vec![level(bore), upright]), "cuts_not_parallel"),
        (stepped(vec![level(bore), level(bore)]), "one_line_already"),
        (stepped(Vec::new()), "no_cut_line"),
        (half_of_two, "half_needs_one_centre"),
        (
            half(Cut {
                offset_mm: Some(10.0),
                ..through(&[left])
            }),
            "half_needs_one_centre",
        ),
        (square(left), "a_principal_view_shows_it"),
        (square(bore), "not_flat"),
    ] {
        let refused = chosen(&m, &d, &spec).expect_err(reason);
        assert_eq!(refused.reason, reason, "{}", refused.message);
    }
}

/// A letter is one view's for good: after B is taken off, the next is C.
///
/// Mutation: do not retire the letter in `remove_view` -> B again -> RED.
#[test]
fn a_letter_is_never_given_twice() {
    let (m, s) = block(&HOLES);
    let d = sheet(&m, s);
    let spec = section("TOP", level(hole(&m, s, 4.0)));
    let first = chosen(&m, &d, &spec).unwrap();
    let mut d = first.drawing.clone();
    let id = view(&d, &first).id;
    assert!(d.remove_view(id));
    assert!(d.authored_views.is_empty());
    let second = chosen(&m, &d, &spec).unwrap();
    let letters: Vec<&str> = [&first, &second]
        .map(|p| p.edit.authored_views[0].view.letter.as_str())
        .to_vec();
    assert_eq!(letters, ["B", "C"], "A is the sheet's own section");
}

/// The sheet's own SECTION A-A drawn again through another hole keeps its
/// letter, its id and its place; with a detail taken from it, it is refused.
#[test]
fn the_automatic_section_is_drawn_again_as_asked() {
    let (m, s) = block(&HOLES);
    let d = sheet(&m, s);
    let was = &d.views[d.sections[0].plane.section_view_idx];
    let spec = section("TOP", level(hole(&m, s, 3.0)));
    let plan = plan_view(&m, &d, &spec, Some(&was.name), None, None).expect("redrawn");
    let now = view(&plan.drawing, &plan);
    assert_eq!((now.id, &now.name), (was.id, &was.name));
    assert_eq!(plan.drawing.sections.len(), 1);
    assert!((plan.drawing.sections[0].plane.origin[1] - 40.0).abs() < 1e-9);

    let detail = ViewSpec::Detail {
        on: was.name.clone(),
        around: vec![hole(&m, s, 3.0)],
    };
    let with_detail = plan_view(&m, &plan.drawing, &detail, None, None, Some(2.0)).expect("detail");
    let refused = plan_view(&m, &with_detail.drawing, &spec, Some(&was.name), None, None)
        .expect_err("a detail hangs on it");
    assert_eq!(refused.reason, "others_taken_from_it");
}

/// The hole a section goes through is taken out of the part: the view is not
/// drawn elsewhere, its record stays, and the certificate says so.
///
/// Mutation: drop the record when it cannot be drawn -> the sheet certifies as
/// if the section had never been asked for -> RED.
#[test]
fn a_section_whose_hole_is_gone_is_reported() {
    let (m, s) = block(&HOLES);
    let plan = chosen(&m, &sheet(&m, s), &section("TOP", level(hole(&m, s, 3.0)))).unwrap();
    let (one_hole, s1) = block(&HOLES[..1]);
    let mut d = sheet(&one_hole, s1);
    let lost = replay(&one_hole, &mut d, &plan.edit.authored_views[0]).expect_err("its hole");
    assert_eq!(lost.reason, "gone");
    let id = plan.edit.authored_views[0].id;
    assert!(d.views.iter().all(|v| v.id.0 != id));
    let cert = certify_drawing(&one_hole, &d);
    let fact = cert
        .facts
        .iter()
        .find(|f| f.kind == SheetFactKind::AuthoredView)
        .expect("the certificate names it");
    assert_eq!(fact.live.verdict, SheetVerdict::Dangling);
    assert!(fact.label.contains("SECTION B-B"), "{}", fact.label);
    assert!(!cert.sound);
}

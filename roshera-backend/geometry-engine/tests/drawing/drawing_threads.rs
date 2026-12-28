// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A tapped hole: the thread a person states reaches the sheet, a proposal does
//! not, and a part changed under its thread fails the sheet's own check.

use geometry_engine::drawing::dimensioning::standard_drawing_auto;
use geometry_engine::drawing::hole_features::{
    hole_stack_live_check, recognize_hole_stacks, HoleStack,
};
use geometry_engine::drawing::section_steps::{stepped_section_view, SectionSteps, SectionStrip};
use geometry_engine::drawing::sheet_certificate::{certify_drawing, SheetVerdict};
use geometry_engine::drawing::tapped_holes::tapped_hole_questions;
use geometry_engine::drawing::thread_marks::{
    thread_marks, Page, ThreadLine, ThreadMark, ThreadPlace, ThreadShape,
};
use geometry_engine::drawing::types::Drawing;
use geometry_engine::drawing::{render_drawing_dxf, render_drawing_svg};
use geometry_engine::gdt::edit::{validate_plain_hole, validate_thread, GdtEditError};
use geometry_engine::gdt::{evaluate, Annotation, Conforms, FeatureTarget, PlainHole, ThreadClaim};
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

/// `target` with a Ø`2 r` hole at (x, y), from z = `floor` up through the top.
fn drill(m: &mut BRepModel, target: SolidId, at: (f64, f64), r: f64, floor: f64) -> SolidId {
    m.set_event_key(Some(format!("drill {at:?} {r}")));
    let tool = solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::new(at.0, at.1, floor), Vector3::Z, r, 40.0)
            .unwrap(),
    );
    let s = boolean_operation(
        m,
        target,
        tool,
        BooleanOp::Difference,
        BooleanOptions::default(),
    );
    m.set_event_key(None);
    s.unwrap()
}

/// An 80 x 60 x 20 plate (z from -10 to 10) with four Ø6.8 through holes on a
/// 40 x 30 grid.
fn plate_of_four(m: &mut BRepModel) -> SolidId {
    m.set_event_key(Some("plate".into()));
    let mut s = solid(
        TopologyBuilder::new(m)
            .create_box_3d(80.0, 60.0, 20.0)
            .unwrap(),
    );
    m.set_event_key(None);
    for at in [(-20.0, -15.0), (20.0, -15.0), (-20.0, 15.0), (20.0, 15.0)] {
        s = drill(m, s, at, 3.4, -20.0);
    }
    s
}

fn m8(depth: Option<f64>) -> ThreadClaim {
    ThreadClaim::new("M8", None, depth).expect("M8")
}

fn walls(m: &BRepModel, s: SolidId) -> Vec<u32> {
    recognize_hole_stacks(m, s)
        .iter()
        .map(|h| h.drill_faces[0])
        .collect()
}

fn tap(m: &mut BRepModel, s: SolidId, wall: u32, claim: ThreadClaim) -> Result<(), GdtEditError> {
    let id = format!("t{wall}");
    m.gdt_create_annotation(s, &id, FeatureTarget::Face(wall), Annotation::Thread(claim))
        .map(|_| ())
}

fn inked(m: &BRepModel, s: SolidId) -> Vec<String> {
    let d = standard_drawing_auto(m, s, uuid::Uuid::nil()).expect("sheet");
    let on_views = d
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter().map(|x| x.label.clone()));
    on_views
        .chain(d.hole_sites.iter().map(|h| h.dia_label.clone()))
        .collect()
}

#[test]
fn a_confirmed_thread_is_on_the_sheet_and_a_proposal_is_not() {
    let mut m = BRepModel::new();
    let s = plate_of_four(&mut m);
    let before = inked(&m, s);
    assert!(before.iter().all(|l| !l.contains("M8")), "{before:?}");

    for w in walls(&m, s) {
        tap(&mut m, s, w, m8(None)).expect("proposed");
    }
    assert_eq!(
        inked(&m, s),
        before,
        "a proposal changes nothing on the sheet"
    );

    for w in walls(&m, s) {
        let confirmed = Annotation::Thread(m8(None).with_confirmed(true));
        m.gdt_update_annotation(s, &format!("t{w}"), None, confirmed)
            .expect("confirmed");
    }
    let after = inked(&m, s);
    let want = "4\u{00D7} \u{00D8}6.8 THRU M8 - 6H";
    assert!(
        after.iter().any(|l| l == want),
        "sheet lacks {want:?}: {after:?}"
    );
}

/// A thread is in its hole's callout and nowhere else. Every tapped hole had a
/// frame beside it as well, with 'M8 - 6H' where a tolerance belongs, and so
/// had a hole whose thread was only proposed.
///
/// Mutation: make a frame of a thread again -> RED.
#[test]
fn a_thread_is_never_a_tolerance_frame() {
    for confirmed in [false, true] {
        let mut m = BRepModel::new();
        let s = plate_of_four(&mut m);
        for w in walls(&m, s) {
            tap(&mut m, s, w, m8(None).with_confirmed(confirmed)).expect("stated");
        }
        let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
        assert!(d.fcf_blocks.is_empty(), "{confirmed}: {:?}", d.fcf_blocks);
        let cert = certify_drawing(&m, &d);
        let left_out: Vec<_> = cert
            .facts
            .iter()
            .filter(|f| f.live.verdict == SheetVerdict::Omitted)
            .map(|f| &f.label)
            .collect();
        assert!(left_out.is_empty(), "{confirmed}: {left_out:?}");
        assert!(cert.sound, "{confirmed}");

        // A sheet that does not know the hole is tapped leaves the thread out.
        let mut silent = d.clone();
        for h in silent.hole_features.iter_mut().flat_map(|h| &mut h.stacks) {
            (h.thread, h.proposed) = (None, None);
        }
        assert!(certify_drawing(&m, &silent)
            .facts
            .iter()
            .any(|f| f.live.verdict == SheetVerdict::Omitted && f.label.contains("M8")));
    }
}

/// A proposed thread is a question in the sheet's notes, asked once for the
/// four holes, on paper and in the DXF; confirming the holes answers it, and
/// a sheet made before that is stale.
///
/// Mutation: ask about confirmed threads too -> the question stays -> RED.
#[test]
fn a_proposed_thread_is_asked_about_in_the_notes_until_it_is_confirmed() {
    let question = "4\u{00D7} \u{00D8}6.80 TAPPED M8 - 6H: PROPOSED, TO BE CONFIRMED.";
    let mut m = BRepModel::new();
    let s = plate_of_four(&mut m);
    for w in walls(&m, s) {
        tap(&mut m, s, w, m8(None)).expect("proposed");
    }
    let sheet = |m: &BRepModel| standard_drawing_auto(m, s, uuid::Uuid::nil()).expect("sheet");
    let asks = sheet(&m);
    // The signs are set in a face of their own, and a note breaks between
    // words on a small sheet: read the letters of the strip, line after line.
    let svg = render_drawing_svg(&asks)
        .replace("<tspan class=\"sym\">", "")
        .replace("</tspan>", "");
    let strip = svg.lines().filter(|l| l.contains("class=\"notes-strip\""));
    let lines: Vec<&str> = strip
        .filter_map(|l| l.split_once('>')?.1.split_once("</text>"))
        .map(|(text, _)| text)
        .collect();
    let read = lines.join(" ");
    assert_eq!(read.matches(question).count(), 1, "{read}");
    // The DXF prints the same lines.
    let dxf = render_drawing_dxf(&asks).expect("dxf");
    let dxf = String::from_utf8_lossy(&dxf);
    let asked = lines.iter().filter(|l| l.contains("PROPOSED")).count();
    assert_eq!(dxf.matches("PROPOSED").count(), asked);
    assert!(dxf.contains("TAPPED"));
    let cert = certify_drawing(&m, &asks);
    assert!(cert.sound);
    assert!(asks.fcf_blocks.is_empty(), "{:?}", asks.fcf_blocks);

    for w in walls(&m, s) {
        let confirmed = Annotation::Thread(m8(None).with_confirmed(true));
        m.gdt_update_annotation(s, &format!("t{w}"), None, confirmed)
            .expect("confirmed");
    }
    assert!(
        !certify_drawing(&m, &asks).sound,
        "the old sheet still asks"
    );
    assert!(!render_drawing_svg(&sheet(&m)).contains("PROPOSED"));
}

/// Two tapped, two plain, all Ø6.8: never one callout of four.
#[test]
fn tapped_and_plain_holes_of_one_size_are_different_holes() {
    let mut m = BRepModel::new();
    let s = plate_of_four(&mut m);
    let mut tapped = walls(&m, s);
    tapped.truncate(2);
    for w in tapped {
        tap(&mut m, s, w, m8(None).with_confirmed(true)).expect("tapped");
    }
    let labels = inked(&m, s);
    assert!(
        labels.iter().all(|l| !l.starts_with("4\u{00D7}")),
        "{labels:?}"
    );
    assert!(labels.iter().any(|l| l.contains("M8 - 6H")), "{labels:?}");
    let stacks = recognize_hole_stacks(&m, s);
    let count = |t: bool| stacks.iter().filter(|h| h.thread.is_some() == t).count();
    assert_eq!((count(true), count(false)), (2, 2));
}

/// Ø6.8, 15 deep, thread 12 deep: both depths are printed; a thread deeper
/// than its hole, or of no stated depth, is refused and nothing changes.
#[test]
fn a_blind_thread_says_how_deep_it_runs() {
    let mut m = BRepModel::new();
    m.set_event_key(Some("block".into()));
    let block = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 20.0)
            .unwrap(),
    );
    m.set_event_key(None);
    let s = drill(&mut m, block, (5.0, 5.0), 3.4, -5.0);
    let wall = walls(&m, s)[0];
    for (claim, why) in [
        (m8(None), "how deep"),
        (m8(Some(16.0)), "only 15.000"),
        (ThreadClaim::new("M10", None, Some(12.0)).unwrap(), "8.376"),
    ] {
        assert!(validate_thread(&m, s, wall, &claim).is_err());
        let said = tap(&mut m, s, wall, claim)
            .expect_err("refused")
            .to_string();
        assert!(said.contains(why), "{said}");
        assert!(m.gdt.is_empty(), "a refusal changes nothing");
    }
    tap(&mut m, s, wall, m8(Some(12.0)).with_confirmed(true)).expect("tapped");
    let hole = &recognize_hole_stacks(&m, s)[0];
    assert_eq!(
        hole.label(),
        "\u{00D8}6.80 \u{21A7} 15.00 M8 - 6H \u{21A7} 12.00"
    );
    let twice = ThreadClaim::new("5/16-24 UNF", None, Some(12.0)).unwrap();
    let said = validate_thread(&m, s, wall, &twice).expect_err("one thread a hole");
    assert!(said.to_string().contains("already"), "{said}");
}

#[test]
fn a_thread_needs_a_drilled_hole() {
    let mut m = BRepModel::new();
    let s = plate_of_four(&mut m);
    let holes = walls(&m, s);
    let shell = m.shells.get(m.solids.get(s).unwrap().outer_shell).unwrap();
    let outside: Vec<u32> = shell
        .faces
        .iter()
        .copied()
        .filter(|f| !holes.contains(f))
        .collect();
    assert_eq!(outside.len(), 6);
    for f in outside {
        assert!(validate_thread(&m, s, f, &m8(None)).is_err(), "face {f}");
    }
}

/// The hole is opened to Ø9 after M8 was stated: the sheet's check says so.
#[test]
fn a_hole_changed_under_its_thread_fails_the_sheet() {
    let mut m = BRepModel::new();
    m.set_event_key(Some("block".into()));
    let block = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 20.0)
            .unwrap(),
    );
    m.set_event_key(None);
    let s = drill(&mut m, block, (5.0, 5.0), 3.4, -20.0);
    let wall = walls(&m, s)[0];
    tap(&mut m, s, wall, m8(None).with_confirmed(true)).expect("tapped");
    let sheet = recognize_hole_stacks(&m, s)[0].clone();
    assert_eq!(hole_stack_live_check(&m, s, &sheet, 1e-3), None);
    let drf = Default::default();
    let verdict = |m: &BRepModel, wall: u32| {
        let claim = Annotation::Thread(m8(None));
        evaluate(m, s, wall, &claim, &drf).conforms
    };
    assert_eq!(verdict(&m, wall), Conforms::InSpec);

    // The thread is replayed onto a hole that is Ø9 now.
    let mut m = BRepModel::new();
    m.set_event_key(Some("block".into()));
    let block = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 20.0)
            .unwrap(),
    );
    m.set_event_key(None);
    let s = drill(&mut m, block, (5.0, 5.0), 4.5, -20.0);
    let wall = walls(&m, s)[0];
    let stated = Annotation::Thread(m8(None).with_confirmed(true));
    m.gdt_create_annotation_as_recorded(s, "t", FeatureTarget::Face(wall), stated)
        .expect("history is kept as recorded");
    let now = recognize_hole_stacks(&m, s)[0].clone();
    let why = hole_stack_live_check(&m, s, &now, 1e-3).expect("the thread no longer fits");
    assert!(why.contains("6.647 to 6.912"), "{why}");
    assert_eq!(verdict(&m, wall), Conforms::OutOfSpec);
}

/// The part itself speaks for M8 where a Ø9 hole continues the Ø6.8 one.
#[test]
fn the_part_shows_what_speaks_for_a_thread() {
    let mut m = BRepModel::new();
    m.set_event_key(Some("block".into()));
    let block = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 20.0)
            .unwrap(),
    );
    m.set_event_key(None);
    let s = drill(&mut m, block, (5.0, 5.0), 3.4, -20.0);
    let s = drill(&mut m, s, (5.0, 5.0), 4.5, 0.0);
    let holes = recognize_hole_stacks(&m, s);
    let q = tapped_hole_questions(&holes, m.tolerance().distance());
    assert_eq!(q.len(), 1, "{holes:?}");
    assert_eq!(q[0].readings[0].thread.designation, "M8");
    assert!(
        q[0].readings[0].evidence[0].contains("clearance hole for M8"),
        "{q:?}"
    );
}

// How a tapped hole is drawn (ISO 6410-1).

/// The block of `blind` with its hole tapped M8, 16 deep, and a view of it.
fn tapped_block(confirmed: bool) -> (BRepModel, SolidId, Vec<HoleStack>) {
    let mut m = BRepModel::new();
    let b = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 30.0)
            .unwrap(),
    );
    // Ø6.8, 20 deep from the top at z = 15.
    let s = drill(&mut m, b, (5.0, 3.0), 3.4, -5.0);
    let wall = walls(&m, s)[0];
    tap(&mut m, s, wall, m8(Some(16.0)).with_confirmed(confirmed)).unwrap();
    let holes = recognize_hole_stacks(&m, s);
    (m, s, holes)
}

fn marks(sheet: &Drawing, name: &str) -> Vec<ThreadMark> {
    let v = sheet
        .views
        .iter()
        .find(|v| v.name.to_uppercase().contains(name));
    v.unwrap_or_else(|| panic!("no {name}"))
        .thread_marks
        .clone()
}

#[test]
fn a_tapped_hole_is_drawn_from_every_side() {
    let (m, s, _) = tapped_block(true);
    let sheet = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");

    let top = marks(&sheet, "TOP");
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].place, ThreadPlace::EndOn { centre: [5.0, 3.0] });
    assert!(!top[0].hidden);
    assert_eq!((top[0].minor, top[0].major), (3.4, 4.0));

    // From the front it runs down from the top face, behind material.
    let front = marks(&sheet, "FRONT");
    assert_eq!(front.len(), 1);
    assert!(front[0].hidden);
    let ThreadPlace::Along { from, to, ends } = front[0].place else {
        panic!("{:?}", front[0]);
    };
    assert!((from[1] - 15.0).abs() < 1e-9 && (to[1] + 1.0).abs() < 1e-9 && ends);
    assert!((from[0] - 5.0).abs() < 1e-9 && (to[0] - 5.0).abs() < 1e-9);

    let svg = render_drawing_svg(&sheet);
    assert!(svg.contains("class=\"thread\""), "the open circle is inked");
    assert!(svg.contains("class=\"thread hidden\""), "dashed in FRONT");
    let dxf = String::from_utf8(render_drawing_dxf(&sheet).expect("dxf")).expect("text");
    assert!(
        dxf.lines().any(|l| l.trim() == "ARC"),
        "the open circle is in the DXF"
    );
}

#[test]
fn a_proposed_thread_is_not_drawn() {
    let (m, s, _) = tapped_block(false);
    let sheet = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    assert!(sheet.views.iter().all(|v| v.thread_marks.is_empty()));
}

#[test]
fn a_cut_shows_the_thread_as_the_plane_meets_it() {
    let (m, _, holes) = tapped_block(true);
    let page = |y: f64| Page {
        origin: Point3::new(0.0, y, 0.0),
        right: Vector3::X,
        up: Vector3::Z,
        cut: true,
    };
    let through_axis = thread_marks(&m, &holes, &page(3.0), &[], &[]);
    assert!(!through_axis[0].hidden);
    assert!((through_axis[0].major - 4.0).abs() < 1e-9);
    // 2 beside the axis both cylinders are cut on a chord.
    let beside = &thread_marks(&m, &holes, &page(5.0), &[], &[])[0];
    assert!((beside.minor - (3.4f64 * 3.4 - 4.0).sqrt()).abs() < 1e-9);
    assert!((beside.major - 12f64.sqrt()).abs() < 1e-9);
    // Clear of the hole it shows none.
    assert!(thread_marks(&m, &holes, &page(6.5), &[], &[]).is_empty());
    // Across the axis: inside the thread, and below its last turn.
    let level = |z: f64| Page {
        origin: Point3::new(0.0, 0.0, z),
        right: Vector3::X,
        up: Vector3::Y,
        cut: true,
    };
    assert_eq!(thread_marks(&m, &holes, &level(5.0), &[], &[]).len(), 1);
    assert!(thread_marks(&m, &holes, &level(-3.0), &[], &[]).is_empty());
}

#[test]
fn the_two_lines_never_run_together_on_paper() {
    let mark = |hidden| ThreadMark {
        place: ThreadPlace::Along {
            from: [0.0, 0.0],
            to: [0.0, -16.0],
            ends: true,
        },
        minor: 3.4,
        major: 4.0,
        hidden,
        faces: Vec::new(),
        within: None,
        band: None,
    };
    let x = |l: &ThreadLine| match &l.shape {
        ThreadShape::Path(p) => p[0][0].abs(),
        ThreadShape::Arc { radius, .. } => *radius,
    };
    // At 2:1 the thread's own 0.6 is wide enough; at 1:5 it is held 0.7 off on paper.
    assert!((x(&mark(false).lines(2.0)[0]) - 4.0).abs() < 1e-9);
    assert!((x(&mark(false).lines(0.2)[0]) - (3.4 + 3.5)).abs() < 1e-9);
    // The last turn is a wide line where it is seen, a dashed narrow one where not.
    let last = |hidden| mark(hidden).lines(1.0).pop().unwrap();
    assert!(last(false).wide && !last(false).dashed);
    assert!(!last(true).wide && last(true).dashed);
}

/// A detail shows its disc of the thread and no more.
#[test]
fn a_detail_ends_the_thread_at_its_circle() {
    let ring = |within| ThreadMark {
        place: ThreadPlace::EndOn { centre: [0.0, 0.0] },
        minor: 3.4,
        major: 4.0,
        hidden: false,
        faces: Vec::new(),
        within,
        band: None,
    };
    let whole = ring(None).lines(1.0);
    assert_eq!(ring(Some([0.0, 0.0, 5.0])).lines(1.0), whole);
    assert!(ring(Some([20.0, 0.0, 5.0])).lines(1.0).is_empty());
    let cut = ring(Some([-4.0, 0.0, 3.0])).lines(1.0);
    assert!(!cut.is_empty());
    for l in &cut {
        let ThreadShape::Path(p) = &l.shape else {
            panic!("{l:?}");
        };
        assert!(p.iter().all(|q| (q[0] + 4.0).hypot(q[1]) <= 3.0 + 1e-9));
    }
}

/// Half cut through the axis of an M8 hole 15 deep, threaded for 12: the half
/// right of the axis shows the thread's line at x 4 from the top down to z -2
/// and the line across at its end, from the axis out; the uncut half shows no
/// thread.
///
/// Mutation: do not give the marks their strip -> a line at x -4 -> RED.
#[test]
fn a_half_section_shows_the_thread_in_its_cut_half_only() {
    let mut m = BRepModel::new();
    m.set_event_key(Some("block".into()));
    let block = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 20.0)
            .unwrap(),
    );
    m.set_event_key(None);
    let s = drill(&mut m, block, (0.0, 0.0), 3.4, -5.0);
    let wall = walls(&m, s)[0];
    tap(&mut m, s, wall, m8(Some(12.0)).with_confirmed(true)).expect("tapped");
    let steps = SectionSteps {
        along: [1.0, 0.0, 0.0],
        strips: vec![
            SectionStrip {
                from: None,
                to: Some(0.0),
                offset: None,
            },
            SectionStrip {
                from: Some(0.0),
                to: None,
                offset: Some(0.0),
            },
        ],
    };
    // Seen from the front: x runs to the right.
    let v = stepped_section_view(
        &m,
        s,
        uuid::Uuid::nil(),
        -Vector3::Y,
        &steps,
        "SECTION B-B",
        [0.0, 0.0],
        1.0,
    )
    .expect("drawn")
    .expect("cuts material");
    let mut seen: Vec<[f64; 4]> = v
        .thread_lines()
        .into_iter()
        .map(|l| match l.shape {
            ThreadShape::Path(p) => {
                let (a, b) = (p[0], p[p.len() - 1]);
                [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[0].max(b[0]),
                    a[1].max(b[1]),
                ]
            }
            arc => panic!("{arc:?}"),
        })
        .collect();
    seen.sort_by(|a, b| a[1].total_cmp(&b[1]).then(a[3].total_cmp(&b[3])));
    // Full size: the thread's line keeps 0.7 mm of paper off the drill's (ISO 6410).
    let want = [[0.0, -2.0, 4.1, -2.0], [4.1, -2.0, 4.1, 10.0]];
    assert_eq!(seen.len(), want.len(), "{seen:?}");
    for (a, b) in seen.iter().zip(&want) {
        assert!(
            a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5),
            "{seen:?}"
        );
    }
}

/// A hole stated as plain prints nothing of its own, has one answer only, and
/// a sheet that gives it a thread is wrong about it.
///
/// Mutation: let a plain hole take a thread as well -> RED.
#[test]
fn a_hole_stated_as_plain_is_drawn_as_it_is() {
    let mut m = BRepModel::new();
    let s = plate_of_four(&mut m);
    let before = inked(&m, s);
    let wall = walls(&m, s)[0];
    let plain = Annotation::PlainHole(PlainHole { confirmed: true });
    let face = FeatureTarget::Face(wall);
    m.gdt_create_annotation(s, "plain", face, plain)
        .expect("plain");
    assert_eq!(inked(&m, s), before);
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    assert!(d.fcf_blocks.is_empty(), "{:?}", d.fcf_blocks);
    let left_out = |d: &Drawing| {
        let cert = certify_drawing(&m, d);
        let mut facts = cert.facts.iter();
        facts.any(|f| f.live.verdict == SheetVerdict::Omitted)
    };
    assert!(!left_out(&d));

    let said = tap(&mut m, s, wall, m8(None))
        .expect_err("one answer a hole")
        .to_string();
    assert!(said.contains("already stated as plain"), "{said}");
    assert!(validate_plain_hole(&m, s, wall).is_err());
    m.gdt_delete_annotation(s, "plain").expect("taken back");
    tap(&mut m, s, wall, m8(None)).expect("free again");
    let said = validate_plain_hole(&m, s, wall)
        .expect_err("it is proposed as tapped")
        .to_string();
    assert!(said.contains("already has a thread"), "{said}");
}

//! Chapters: the timeline's rows, one per ENGINEERING FEATURE, the way a CAD
//! user's feature tree reads -- grouped from the kernel's recorded steps by
//! rules read off the recorded inputs and outputs, never guessed (Varun
//! 2026-11-13). The weld-neck flange demo records 14 kernel steps where an
//! engineer's tree has two features.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use chrono::Utc;
use serde_json::{json, Value};
use timeline_engine::chapters::{chapters, Chapter};
use timeline_engine::{Author, EventId, EventMetadata, Operation, TimelineEvent};
use uuid::Uuid;

fn ev(seq: u64, kind: &str, parameters: Value) -> TimelineEvent {
    TimelineEvent {
        id: EventId(Uuid::new_v4()),
        sequence_number: seq,
        timestamp: Utc::now(),
        author: Author::System,
        operation: Operation::Generic {
            command_type: kind.to_string(),
            parameters,
        },
        inputs: Default::default(),
        outputs: Default::default(),
        metadata: EventMetadata::default(),
    }
}

fn name(seq: u64, solid: u64, text: &str) -> TimelineEvent {
    ev(
        seq,
        "set_name",
        json!({ "inputs": [format!("solid:{solid}")], "params": { "name": text }, "outputs": [] }),
    )
}

fn cylinder(seq: u64, out: u64, base: [f64; 3], radius: f64, height: f64) -> TimelineEvent {
    ev(
        seq,
        "create_cylinder_3d",
        json!({
            "inputs": [],
            "params": { "Create3D": { "timestamp": 0, "primitive_type": "cylinder", "parameters": {
                "axis_x": 0.0, "axis_y": 0.0, "axis_z": 1.0,
                "base_x": base[0], "base_y": base[1], "base_z": base[2],
                "height": height, "radius": radius } } },
            "outputs": [format!("solid:{out}")]
        }),
    )
}

fn boxx(seq: u64, out: u64, w: f64) -> TimelineEvent {
    ev(
        seq,
        "create_box_3d",
        json!({
            "inputs": [],
            "params": { "Create3D": { "timestamp": 0, "primitive_type": "box", "parameters": {
                "width": w, "height": w, "depth": w } } },
            "outputs": [format!("solid:{out}")]
        }),
    )
}

fn difference(seq: u64, a: u64, b: u64, out: u64) -> TimelineEvent {
    ev(
        seq,
        "boolean_difference",
        json!({
            "inputs": [format!("solid:{a}"), format!("solid:{b}")],
            "params": { "solid_a": a, "solid_b": b, "operation": "Difference" },
            "outputs": [format!("solid:{out}")]
        }),
    )
}

fn revolve(seq: u64, out: u64) -> TimelineEvent {
    ev(
        seq,
        "revolve_typed",
        json!({ "inputs": [], "params": { "angle_deg": 360.0 }, "outputs": [format!("solid:{out}")] }),
    )
}

fn transform(seq: u64, solid: u64) -> TimelineEvent {
    ev(
        seq,
        "transform_solid",
        json!({
            "inputs": [format!("solid:{solid}")],
            "params": { "solid_id": solid, "transform": { "m": [1,0,0,0, 0,1,0,0, 0,0,1,0, 10,0,0,1] } },
            "outputs": [format!("solid:{solid}")]
        }),
    )
}

/// The weld-neck flange demo, as recorded: the body revolved and named, four
/// hole names recorded up front (each naming the cutter that comes later),
/// then four times a cutter cylinder and the subtract that consumes it, at
/// 0/90/180/270 degrees on a 125 mm bolt circle.
fn weld_neck_flange() -> Vec<TimelineEvent> {
    let mut h = vec![
        revolve(0, 0),
        name(1, 0, "Weld-neck flange DN50 PN16 EN 1092-1 Type 11"),
        name(2, 1, "Bolt hole 1 of 4 at 0 deg on D125 B.C."),
        name(3, 3, "Bolt hole 2 of 4 at 90 deg on D125 B.C."),
        name(4, 5, "Bolt hole 3 of 4 at 180 deg on D125 B.C."),
        name(5, 7, "Bolt hole 4 of 4 at 270 deg on D125 B.C."),
    ];
    let pts = [[62.5, 0.0], [0.0, 62.5], [-62.5, 0.0], [0.0, -62.5]];
    let mut part = 0;
    for (k, p) in pts.iter().enumerate() {
        let tool = 1 + 2 * k as u64;
        let out = tool + 1;
        h.push(cylinder(
            273 + 2 * k as u64,
            tool,
            [p[0], p[1], 29.0],
            9.0,
            22.0,
        ));
        h.push(difference(274 + 2 * k as u64, part, tool, out));
        part = out;
    }
    h
}

fn all_events(cs: &[Chapter]) -> Vec<u64> {
    let mut v: Vec<u64> = cs.iter().flat_map(|c| c.events.iter().copied()).collect();
    v.sort_unstable();
    v
}

#[test]
fn the_weld_neck_flange_reads_as_its_body_and_one_bolt_hole_pattern() {
    let cs = chapters(&weld_neck_flange());
    let kinds: Vec<&str> = cs.iter().map(|c| c.kind.as_str()).collect();
    assert_eq!(kinds, ["revolve", "pattern"], "{cs:#?}");
    assert_eq!(
        cs[0].name.as_deref(),
        Some("Weld-neck flange DN50 PN16 EN 1092-1 Type 11")
    );
    assert_eq!(cs[0].events, vec![0, 1]);
    let holes = &cs[1].instances;
    assert_eq!(holes.len(), 4);
    assert!(holes.iter().all(|h| h.kind == "hole"), "{holes:#?}");
    assert_eq!(
        holes[0].name.as_deref(),
        Some("Bolt hole 1 of 4 at 0 deg on D125 B.C.")
    );
    assert_eq!(holes[3].events, vec![5, 279, 280]);
}

#[test]
fn every_recorded_step_is_in_exactly_one_chapter() {
    let history = weld_neck_flange();
    let cs = chapters(&history);
    let mut want: Vec<u64> = history.iter().map(|e| e.sequence_number).collect();
    want.sort_unstable();
    assert_eq!(all_events(&cs), want, "nothing hidden, nothing twice");
}

#[test]
fn a_placement_move_folds_into_what_it_places() {
    let cs = chapters(&[boxx(0, 0, 10.0), transform(1, 0)]);
    assert_eq!(cs.len(), 1, "{cs:#?}");
    assert_eq!(cs[0].kind, "box");
    assert_eq!(cs[0].events, vec![0, 1]);
}

#[test]
fn a_name_recorded_before_its_solid_exists_attaches_when_it_appears() {
    let cs = chapters(&[name(0, 4, "Datum block"), boxx(1, 4, 10.0)]);
    assert_eq!(cs.len(), 1, "{cs:#?}");
    assert_eq!(cs[0].name.as_deref(), Some("Datum block"));
    assert_eq!(cs[0].events, vec![0, 1]);
}

#[test]
fn holes_at_irregular_spacing_stay_separate_holes() {
    let mut h = vec![boxx(0, 0, 100.0)];
    let mut part = 0;
    for (k, x) in [0.0, 10.0, 37.0].iter().enumerate() {
        let tool = 1 + 2 * k as u64;
        h.push(cylinder(1 + 2 * k as u64, tool, [*x, 0.0, 0.0], 3.0, 20.0));
        h.push(difference(2 + 2 * k as u64, part, tool, tool + 1));
        part = tool + 1;
    }
    let kinds: Vec<String> = chapters(&h).into_iter().map(|c| c.kind).collect();
    assert_eq!(kinds, ["box", "hole", "hole", "hole"]);
}

#[test]
fn a_subtract_with_no_tool_only_operand_stays_its_own_row() {
    // B is a feature in its own right (named, used twice), not a cutter.
    let h = vec![
        boxx(0, 0, 50.0),
        boxx(1, 1, 10.0),
        name(2, 1, "Key"),
        difference(3, 0, 1, 2),
        transform(4, 1),
    ];
    let cs = chapters(&h);
    let kinds: Vec<&str> = cs.iter().map(|c| c.kind.as_str()).collect();
    assert_eq!(kinds, ["box", "box", "subtract", "transform"], "{cs:#?}");
}

fn sketch_op(seq: u64, kind: &str, sketch: &str) -> TimelineEvent {
    ev(
        seq,
        kind,
        json!({ "params": { "csketch_id": sketch }, "inputs": [], "outputs": [] }),
    )
}

fn sketch_extrude(seq: u64, sketch: &str, out: u64) -> TimelineEvent {
    ev(
        seq,
        "sketch_extrude",
        json!({
            "params": { "csketch_id": sketch, "distance": 5.0, "regions": [] },
            "inputs": [], "outputs": [format!("solid:{out}")]
        }),
    )
}

/// Editing a sketch (trim, fillet, pattern ...) is part of making the
/// feature the sketch becomes, not features of the part (Varun 2026-11-14:
/// the tree listed "Csketch fillet", "Csketch trim" as features).
#[test]
fn sketch_edits_fold_into_the_feature_their_sketch_became() {
    let h = vec![
        boxx(0, 0, 50.0),
        sketch_op(1, "csketch_fillet", "S1"),
        sketch_op(2, "csketch_trim", "S1"),
        sketch_extrude(3, "S1", 1),
    ];
    let cs = chapters(&h);
    let kinds: Vec<&str> = cs.iter().map(|c| c.kind.as_str()).collect();
    assert_eq!(kinds, ["box", "extrude"], "{cs:#?}");
    assert_eq!(cs[1].events, vec![1, 2, 3]);
}

/// A sketch that never became a feature is one "sketch" entry, not a row
/// per edit -- and still nothing is hidden.
#[test]
fn edits_of_a_sketch_never_extruded_are_one_sketch_entry() {
    let h = vec![
        boxx(0, 0, 50.0),
        sketch_op(1, "csketch_fillet", "S2"),
        sketch_op(2, "csketch_pattern_circular", "S2"),
    ];
    let cs = chapters(&h);
    let kinds: Vec<&str> = cs.iter().map(|c| c.kind.as_str()).collect();
    assert_eq!(kinds, ["box", "sketch"], "{cs:#?}");
    assert_eq!(cs[1].events, vec![1, 2]);
}

/// Parts and features in ONE tree (Varun 2026-11-14: "shouldn't features
/// and parts be part of the same tree"): every feature names the part it
/// ended up in -- the body its own result became after everything that
/// consumed it -- so the tree can nest it under that part.
#[test]
fn every_feature_names_the_part_it_ended_up_in() {
    let h = vec![
        boxx(0, 0, 50.0),
        cylinder(1, 1, [0.0, 0.0, -1.0], 3.0, 60.0),
        difference(2, 0, 1, 2),
        boxx(3, 3, 10.0),
    ];
    let cs = chapters(&h);
    let parts: Vec<(String, Option<u64>)> = cs.iter().map(|c| (c.kind.clone(), c.part)).collect();
    assert_eq!(
        parts,
        vec![
            ("box".to_string(), Some(2)),
            ("hole".to_string(), Some(2)),
            ("box".to_string(), Some(3)),
        ],
        "{cs:#?}"
    );
}

/// A feature made from a sketch names the sketch it consumed, so the tree
/// can nest the sketch under it (Extrude1 > Sketch1, as every CAD tree does;
/// Varun 2026-11-15: "a part that is extruded from sketch should show
/// that"). Either sketch tool: the session sketch (`sketch_id`) or the
/// constrained sketch (`csketch_id`).
#[test]
fn a_sketch_feature_names_the_sketch_it_consumed() {
    let session_extrude = ev(
        1,
        "sketch_extrude",
        json!({
            "params": { "sketch_id": "session-7", "distance": 5.0, "regions": [] },
            "inputs": [], "outputs": ["solid:1"]
        }),
    );
    let h = vec![
        boxx(0, 0, 10.0),
        session_extrude,
        sketch_extrude(2, "S9", 2),
    ];
    let cs = chapters(&h);
    assert_eq!(cs.len(), 3, "{cs:#?}");
    assert_eq!(cs[0].sketch, None, "a box is made from no sketch");
    assert_eq!(cs[1].sketch.as_deref(), Some("session-7"));
    assert_eq!(cs[2].sketch.as_deref(), Some("S9"));
}

/// The step a constrained-sketch revolve records, as `csketch_revolve`
/// writes it (`sketch_revolve`: the frame, the regions, the axis, and the
/// sketch it came from).
fn sketch_revolve(seq: u64, sketch: &str, out: u64) -> TimelineEvent {
    ev(
        seq,
        "sketch_revolve",
        json!({
            "params": {
                "csketch_id": sketch,
                "origin": [0.0, 0.0, 0.0],
                "u_axis": [1.0, 0.0, 0.0],
                "v_axis": [0.0, 0.0, 1.0],
                "axis_origin": [0.0, 0.0],
                "axis_direction": [0.0, 1.0],
                "angle": 360.0,
                "regions": []
            },
            "inputs": [], "outputs": [format!("solid:{out}")]
        }),
    )
}

/// A solid revolved from a sketch (what an agent's `psketch_revolve`
/// records: `sketch_revolve`) is a REVOLVE in the tree -- the revolve icon,
/// and the sketch it consumed named on it so "Edit sketch" is offered --
/// exactly as a sketch extrude is an extrude. It showed as the raw step
/// kind `sketch_revolve`: no icon, no sketch to edit.
#[test]
fn a_sketch_revolve_is_a_revolve_that_names_its_sketch() {
    let cs = chapters(&[sketch_revolve(0, "R1", 0)]);
    assert_eq!(cs.len(), 1, "{cs:#?}");
    assert_eq!(cs[0].kind, "revolve", "{cs:#?}");
    assert_eq!(cs[0].sketch.as_deref(), Some("R1"), "{cs:#?}");
}

/// The edits of a sketch fold into the revolve it became, as they fold into
/// an extrude: one feature row, every step in it.
#[test]
fn sketch_edits_fold_into_the_revolve_their_sketch_became() {
    let h = vec![
        boxx(0, 0, 50.0),
        sketch_op(1, "csketch_fillet", "R2"),
        sketch_op(2, "csketch_trim", "R2"),
        sketch_revolve(3, "R2", 1),
    ];
    let cs = chapters(&h);
    let kinds: Vec<&str> = cs.iter().map(|c| c.kind.as_str()).collect();
    assert_eq!(kinds, ["box", "revolve"], "{cs:#?}");
    assert_eq!(cs[1].events, vec![1, 2, 3]);
    assert_eq!(cs[1].sketch.as_deref(), Some("R2"));
}

/// A finished sketch's chapter carries the sketch's own name (sketch audit
/// 2026-12-14: every sketch step read "Sketch" -- its chapter's name was
/// null although the step records "Sketch 2"). A sketch step recorded
/// before sketches were named keeps no name.
#[test]
fn a_finished_sketch_chapter_carries_the_sketchs_name() {
    let sketch = |seq: u64, name: Value| {
        ev(
            seq,
            "sketch_create",
            json!({ "inputs": [], "outputs": [], "params": {
                "origin": [0.0, 0.0, 0.0], "u_axis": [1.0, 0.0, 0.0], "v_axis": [0.0, 1.0, 0.0],
                "regions": [], "name": name, "csketch_id": Uuid::new_v4().to_string()
            } }),
        )
    };
    let cs = chapters(&[sketch(0, json!("Sketch 1")), sketch(1, Value::Null)]);
    let names: Vec<(String, Option<String>)> = cs
        .iter()
        .map(|c: &Chapter| (c.kind.clone(), c.name.clone()))
        .collect();
    assert_eq!(
        names,
        vec![
            ("sketch".to_string(), Some("Sketch 1".to_string())),
            ("sketch".to_string(), None),
        ]
    );
}

/// Three holes cut by ONE boolean of many tools: one chapter, a hole, that
/// owns the three cutters; and the base joined to its bosses is not taken for
/// a tool of its own union.
#[test]
fn a_boolean_of_many_tools_is_one_chapter_with_its_tools() {
    let many = |seq: u64, kind: &str, inputs: &[u64], out: u64| {
        let named: Vec<String> = inputs.iter().map(|s| format!("solid:{s}")).collect();
        ev(
            seq,
            kind,
            json!({ "inputs": named, "params": {}, "outputs": [format!("solid:{out}")] }),
        )
    };
    let h = vec![
        boxx(0, 0, 40.0),
        cylinder(1, 1, [0.0, 0.0, 0.0], 2.0, 50.0),
        cylinder(2, 2, [9.0, 0.0, 0.0], 2.0, 50.0),
        cylinder(3, 3, [0.0, 9.0, 0.0], 2.0, 50.0),
        many(4, "boolean_difference_all", &[0, 1, 2, 3], 4),
        cylinder(5, 5, [5.0, 5.0, 40.0], 2.0, 9.0),
        many(6, "boolean_union_all", &[4, 5], 4),
    ];
    let got: Vec<(String, Vec<u64>)> = chapters(&h)
        .into_iter()
        .map(|c: Chapter| {
            let mut events = c.events;
            events.sort_unstable();
            (c.kind, events)
        })
        .collect();
    assert_eq!(
        got,
        [
            ("box".to_string(), vec![0]),
            ("hole".to_string(), vec![1, 2, 3, 4]),
            ("boss".to_string(), vec![5, 6]),
        ]
    );
}

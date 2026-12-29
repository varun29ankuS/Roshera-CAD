// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A sheet is its history: created from a part, then renamed, its title block
//! filled in, views added and removed. Every one of those edits is recorded;
//! until now only the creation (and a projection switch) was replayed, so a
//! server restart lost every sheet and a dimension edit -- which rebuilds the
//! part and re-derives its sheets -- silently reset the title block (an
//! engineer's approval, the material) and dropped any added view.

use chrono::Utc;
use geometry_engine::drawing::types::{stable_view_id, TitleBlock};
use serde_json::json;
use timeline_engine::drawing_history::rebuild_drawings;
use timeline_engine::frames::FrameCache;
use timeline_engine::mould::mould_operation;
use timeline_engine::types::{Author, EventId, EventMetadata, Operation, TimelineEvent};
use uuid::Uuid;

fn generic(kind: &str, seq: u64, params: serde_json::Value) -> TimelineEvent {
    TimelineEvent {
        id: EventId(Uuid::new_v4()),
        sequence_number: seq,
        timestamp: Utc::now(),
        author: Author::System,
        operation: Operation::Generic {
            command_type: kind.to_string(),
            parameters: params,
        },
        inputs: Default::default(),
        outputs: Default::default(),
        metadata: EventMetadata::default(),
    }
}

fn box20(seq: u64, out: u64) -> TimelineEvent {
    generic(
        "create_box_3d",
        seq,
        json!({
            "params": { "Create3D": {
                "primitive_type": "box",
                "parameters": { "width": 20.0, "height": 20.0, "depth": 20.0 },
                "timestamp": 0
            }},
            "inputs": [], "outputs": [format!("solid:{out}")]
        }),
    )
}

fn drill(seq: u64, out: u64, radius: f64) -> TimelineEvent {
    generic(
        "create_cylinder_3d",
        seq,
        json!({
            "params": { "Create3D": {
                "primitive_type": "cylinder",
                "parameters": {
                    "base_x": 0.0, "base_y": 0.0, "base_z": -20.0,
                    "axis_x": 0.0, "axis_y": 0.0, "axis_z": 1.0,
                    "radius": radius, "height": 40.0
                },
                "timestamp": 0
            }},
            "inputs": [], "outputs": [format!("solid:{out}")]
        }),
    )
}

fn difference(seq: u64, a: u64, b: u64, out: u64) -> TimelineEvent {
    generic(
        "boolean_difference",
        seq,
        json!({
            "params": { "solid_a": a, "solid_b": b },
            "inputs": [format!("solid:{a}"), format!("solid:{b}")],
            "outputs": [format!("solid:{out}")]
        }),
    )
}

fn mould(target_seq: u64, param: &str, value: f64, own_seq: u64) -> TimelineEvent {
    let mut e = generic("param.mould", own_seq, json!(null));
    e.operation = mould_operation(target_seq, None, param, value);
    e
}

/// The live api-server's recorded shapes (drawing_mgr.rs).
fn from_part(seq: u64, solid: u64, did: Uuid) -> TimelineEvent {
    generic(
        "drawing.create_from_part",
        seq,
        json!({
            "params": { "solid_id": solid, "part_uuid": Uuid::nil().to_string(), "sheet_size": "A3" },
            "inputs": [format!("solid:{solid}")],
            "outputs": [format!("drawing:{did}")]
        }),
    )
}

fn title_block(seq: u64, did: Uuid, tb: &TitleBlock) -> TimelineEvent {
    generic(
        "drawing.title_block.update",
        seq,
        json!({
            "params": { "title_block": tb },
            "inputs": [format!("drawing:{did}")],
            "outputs": [format!("drawing:{did}")]
        }),
    )
}

fn rename(seq: u64, did: Uuid, name: &str) -> TimelineEvent {
    generic(
        "drawing.rename",
        seq,
        json!({
            "params": { "old_name": "x", "new_name": name },
            "inputs": [format!("drawing:{did}")],
            "outputs": [format!("drawing:{did}")]
        }),
    )
}

fn add_view(seq: u64, did: Uuid, vid: Uuid, solid: u64, name: &str, kind: &str) -> TimelineEvent {
    generic(
        "drawing.add_view",
        seq,
        json!({
            "params": {
                "name": name,
                "source": { "kind": "part", "part_id": Uuid::nil(), "solid_id": solid },
                "projection": { "kind": kind },
                "position_mm": [60.0, 40.0],
                "scale": 1.0,
                "polyline_count": 0
            },
            "inputs": [format!("drawing:{did}")],
            "outputs": [format!("view:{vid}")]
        }),
    )
}

fn remove_view(seq: u64, did: Uuid, vid: Uuid) -> TimelineEvent {
    generic(
        "drawing.remove_view",
        seq,
        json!({
            "params": { "view_id": vid },
            "inputs": [format!("drawing:{did}")],
            "outputs": []
        }),
    )
}

fn delete(seq: u64, did: Uuid) -> TimelineEvent {
    generic(
        "drawing.delete",
        seq,
        json!({ "params": {}, "inputs": [format!("drawing:{did}")], "outputs": [] }),
    )
}

fn plate() -> Vec<TimelineEvent> {
    vec![box20(0, 1), drill(1, 2, 3.0), difference(2, 1, 2, 3)]
}

#[test]
fn sheet_edits_survive_a_rebuild_and_a_dimension_change() {
    let did = Uuid::new_v4();
    let left = Uuid::new_v4();
    let tb = TitleBlock {
        material: "S275".into(),
        approved_by: "V. Sharma".into(),
        general_tolerance: "ISO 2768-f".into(),
        ..TitleBlock::default()
    };
    let mut events = plate();
    events.extend([
        from_part(3, 3, did),
        title_block(4, did, &tb),
        rename(5, did, "Bored plate"),
        add_view(6, did, left, 3, "LEFT", "left"),
        mould(1, "radius", 4.0, 7),
    ]);
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    let d = built
        .drawings
        .get(&did)
        .expect("the sheet is rebuilt from its history");
    assert_eq!(d.name, "Bored plate");
    assert_eq!(d.title_block.material, "S275");
    assert_eq!(d.title_block.approved_by, "V. Sharma");
    assert_eq!(
        d.tolerance_note(),
        "GENERAL TOLERANCES: ISO 2768-f.",
        "the reopened sheet prints the tolerance the person stated"
    );
    assert!(
        d.views.iter().any(|v| v.id.0 == left && v.name == "LEFT"),
        "the added view keeps its identity"
    );
    // The sheet follows the part: the bore reads the moulded Ø8.
    let reads_8 = d
        .hole_sites
        .iter()
        .any(|h| (h.diameter_mm - 8.0).abs() < 1e-6)
        || d.views
            .iter()
            .flat_map(|v| &v.dimensions)
            .any(|dm| (dm.value - 8.0).abs() < 1e-6);
    assert!(reads_8, "the rebuilt sheet shows the edited bore");
}

/// A sheet created on the paper orientation an engineer or agent asked for
/// is rebuilt on it: a restart or a dimension edit re-derives the sheet from
/// the part, and it must not turn the paper back to whatever the search
/// prefers. A sheet recorded without one is left to the search (landscape for
/// this block, as before the choice existed).
///
/// Mutation: drop the `orientation` read in `replay::rederive_part_drawing`
/// -> the portrait sheet is rebuilt landscape -> RED.
#[test]
fn a_sheet_keeps_the_orientation_it_was_created_on() {
    use geometry_engine::drawing::SheetOrientation;
    let (asked, left) = (Uuid::new_v4(), Uuid::new_v4());
    let mut events = plate();
    let mut portrait = from_part(3, 3, asked);
    if let Operation::Generic { parameters, .. } = &mut portrait.operation {
        parameters["params"]["orientation"] = json!("portrait");
    }
    events.extend([portrait, from_part(4, 3, left), mould(1, "radius", 4.0, 5)]);
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    let d = built.drawings.get(&asked).expect("the portrait sheet");
    assert_eq!(d.orientation, SheetOrientation::Portrait);
    assert!(d.sheet().height() > d.sheet().width());
    let d = built.drawings.get(&left).expect("the searched sheet");
    assert_eq!(d.orientation, SheetOrientation::Landscape);
}

#[test]
fn a_removed_standard_view_stays_removed() {
    let did = Uuid::new_v4();
    let mut events = plate();
    events.extend([
        from_part(3, 3, did),
        remove_view(4, did, stable_view_id(did, "ISOMETRIC")),
    ]);
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    let d = built.drawings.get(&did).expect("rebuilt");
    assert!(
        !d.views.iter().any(|v| v.name == "ISOMETRIC"),
        "views: {:?}",
        d.views.iter().map(|v| &v.name).collect::<Vec<_>>()
    );
    assert!(
        d.views.iter().any(|v| v.name == "FRONT"),
        "the other views remain"
    );
}

#[test]
fn a_deleted_drawing_stays_deleted() {
    let did = Uuid::new_v4();
    let mut events = plate();
    events.extend([from_part(3, 3, did), delete(4, did)]);
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    assert!(built.drawings.get(&did).is_none());
}

/// The name a sheet was created with comes back with it. The creation event
/// did not record it, so every rebuilt sheet came back as "Auto Drawing".
#[test]
fn a_rebuilt_sheet_keeps_the_name_it_was_created_with() {
    let did = Uuid::new_v4();
    let mut created = from_part(3, 3, did);
    if let Operation::Generic { parameters, .. } = &mut created.operation {
        parameters["params"]["name"] = json!("Mounting plate 120 x 80 x 15");
    }
    let mut events = plate();
    events.push(created);
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    assert_eq!(
        built.drawings.get(&did).expect("rebuilt").name,
        "Mounting plate 120 x 80 x 15"
    );
}

fn view_update(seq: u64, did: Uuid, vid: Uuid, change: serde_json::Value) -> TimelineEvent {
    let mut params = change;
    params["view_id"] = json!(vid);
    generic(
        "drawing.view.update",
        seq,
        json!({
            "params": params,
            "inputs": [format!("drawing:{did}")],
            "outputs": []
        }),
    )
}

/// A view's display edits (hidden lines off, renamed, rescaled) are history:
/// a rebuild -- restart, undo, a dimension edit -- keeps them.
#[test]
fn a_view_edit_survives_a_rebuild() {
    let did = Uuid::new_v4();
    let front = stable_view_id(did, "FRONT");
    let top = stable_view_id(did, "TOP");
    let mut events = plate();
    events.extend([
        from_part(3, 3, did),
        view_update(4, did, front, json!({ "show_hidden": false })),
        view_update(5, did, top, json!({ "name": "PLAN", "scale": 0.5 })),
        mould(1, "radius", 4.0, 6),
    ]);
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    assert!(built.issues.is_empty(), "{:?}", built.issues);
    let d = built.drawings.get(&did).expect("rebuilt");
    let f = d.views.iter().find(|v| v.id.0 == front).expect("FRONT");
    assert!(!f.show_hidden, "FRONT keeps hidden lines off");
    let t = d
        .views
        .iter()
        .find(|v| v.id.0 == top)
        .expect("the renamed view");
    assert_eq!(t.name, "PLAN");
    assert!((t.scale - 0.5).abs() < 1e-12);
    assert!(
        d.views
            .iter()
            .filter(|v| v.id.0 != front)
            .all(|v| v.show_hidden),
        "only FRONT changed"
    );
}

/// Undo, redo and every sheet edit rebuild the sheets from history. The
/// derived sheet (hidden-line projection, dimensions) depends only on the
/// geometry it was derived from, so an edit-only change (a view edit, a
/// rename) reuses it and re-applies the cheap edits -- 5.5 s of a 6.5 s undo
/// was re-deriving unchanged sheets. A geometry change (a dimension edit)
/// derives it again. Reused or derived, the sheet is the same.
#[test]
fn an_edit_only_change_reuses_the_derived_sheet() {
    let frames = FrameCache::new(64);
    let did = Uuid::new_v4();
    let left = Uuid::new_v4();
    let mut events = plate();
    events.extend([
        from_part(3, 3, did),
        add_view(4, did, left, 3, "LEFT", "left"),
    ]);
    let first = rebuild_drawings(&events, &frames);
    assert_eq!(
        (first.stats.sheets_derived, first.stats.views_projected),
        (1, 1)
    );

    events.push(view_update(
        5,
        did,
        stable_view_id(did, "FRONT"),
        json!({ "show_hidden": false }),
    ));
    let second = rebuild_drawings(&events, &frames);
    assert_eq!(
        (second.stats.sheets_derived, second.stats.views_projected),
        (0, 0),
        "nothing re-derived for an edit"
    );
    assert_eq!(
        (second.stats.sheets_reused, second.stats.views_reused),
        (1, 1)
    );
    let fresh = rebuild_drawings(&events, &FrameCache::new(64));
    let a = serde_json::to_value(second.drawings.get(&did).expect("sheet")).expect("json");
    let b = serde_json::to_value(fresh.drawings.get(&did).expect("sheet")).expect("json");
    assert_eq!(
        first_difference(&a, &b, String::new()),
        None,
        "a reused sheet is the sheet a fresh rebuild makes"
    );

    // A cached sheet is never edited in place: rebuilding again still
    // starts from the derived sheet, not from the edited one.
    events.pop();
    let back = rebuild_drawings(&events, &frames);
    assert!(
        back.drawings
            .get(&did)
            .expect("sheet")
            .views
            .iter()
            .all(|v| v.show_hidden),
        "undoing the edit shows hidden lines again"
    );

    events.push(mould(1, "radius", 4.0, 5));
    let third = rebuild_drawings(&events, &frames);
    assert_eq!(
        (third.stats.sheets_derived, third.stats.views_projected),
        (1, 1),
        "a geometry change derives the sheet again"
    );
}

/// The JSON path of the first place two values differ, with both sides.
fn first_difference(a: &serde_json::Value, b: &serde_json::Value, path: String) -> Option<String> {
    use serde_json::Value;
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                let (va, vb) = (
                    x.get(k).unwrap_or(&Value::Null),
                    y.get(k).unwrap_or(&Value::Null),
                );
                if let Some(d) = first_difference(va, vb, format!("{path}.{k}")) {
                    return Some(d);
                }
            }
            None
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => x
            .iter()
            .zip(y)
            .enumerate()
            .find_map(|(i, (va, vb))| first_difference(va, vb, format!("{path}[{i}]"))),
        _ if a == b => None,
        _ => {
            let show = |v: &Value| v.to_string().chars().take(120).collect::<String>();
            Some(format!("{path}: {} vs {}", show(a), show(b)))
        }
    }
}

/// One history, rebuilt twice from scratch, gives the same sheet bit for bit
/// -- the sheet digest a certificate states must not change between runs.
/// An added view's line work came out in the model's (run-dependent) edge
/// order.
#[test]
fn two_rebuilds_of_one_history_are_identical() {
    let did = Uuid::new_v4();
    let left = Uuid::new_v4();
    let mut events = plate();
    events.extend([
        from_part(3, 3, did),
        add_view(4, did, left, 3, "LEFT", "left"),
    ]);
    let a = rebuild_drawings(&events, &FrameCache::new(64));
    let b = rebuild_drawings(&events, &FrameCache::new(64));
    let a = serde_json::to_value(a.drawings.get(&did).expect("a")).expect("json");
    let b = serde_json::to_value(b.drawings.get(&did).expect("b")).expect("json");
    assert_eq!(first_difference(&a, &b, String::new()), None);
}

/// A dimension edit first certifies the edited history (which derives its
/// sheets) and then rebuilds the live sheets from that same history. The
/// second must reuse the first's sheets, not derive them all again -- a
/// dimension edit paid for every sheet twice.
#[test]
fn certifying_a_history_leaves_its_sheets_for_the_rebuild() {
    let frames = FrameCache::new(64);
    let did = Uuid::new_v4();
    let mut events = plate();
    events.extend([from_part(3, 3, did), mould(1, "radius", 4.0, 4)]);
    let (_model, cert) = timeline_engine::rebuild_certificate::certify_rebuild_with_frames(
        &events,
        Some(1),
        &frames,
    );
    assert!(cert.is_sound());
    let rebuilt = rebuild_drawings(&events, &frames);
    assert_eq!(
        (rebuilt.stats.sheets_derived, rebuilt.stats.sheets_reused),
        (0, 1),
        "the certified sheet is reused"
    );
    let fresh = rebuild_drawings(&events, &FrameCache::new(64));
    let a = serde_json::to_value(rebuilt.drawings.get(&did).expect("sheet")).expect("json");
    let b = serde_json::to_value(fresh.drawings.get(&did).expect("sheet")).expect("json");
    assert_eq!(
        first_difference(&a, &b, String::new()),
        None,
        "and it is the same sheet"
    );
}

/// Certifying through the frame cache states exactly the certificate the full
/// from-scratch replay states -- every per-feature verdict, the dirty set,
/// soundness -- cold or warm, sound history or broken.
#[test]
fn the_frame_certificate_is_the_full_replay_certificate() {
    use timeline_engine::rebuild_certificate::{certify_rebuild, certify_rebuild_with_frames};
    let did = Uuid::new_v4();
    let mut sound = plate();
    sound.extend([
        from_part(3, 3, did),
        rename(4, did, "Plate"),
        mould(1, "radius", 4.0, 5),
    ]);
    // Broken: the difference names a solid that was never made, and a sheet
    // of the (missing) result follows.
    let broken = vec![
        box20(0, 1),
        drill(1, 2, 3.0),
        difference(2, 1, 99, 3),
        from_part(3, 3, did),
        mould(1, "radius", 2.5, 4),
    ];
    for (name, events) in [("sound", &sound), ("broken", &broken)] {
        let (full_model, full) = certify_rebuild(events, Some(1));
        let frames = FrameCache::new(64);
        for pass in ["cold", "warm"] {
            let (model, cert) = certify_rebuild_with_frames(events, Some(1), &frames);
            assert_eq!(
                serde_json::to_value(&cert).expect("json"),
                serde_json::to_value(&full).expect("json"),
                "{name}/{pass}: same certificate"
            );
            assert_eq!(model.solids.len(), full_model.solids.len(), "{name}/{pass}");
        }
        // The live reconcile replays the same history through the same
        // frames: everything certification shot is reused.
        let (_m, _o, stats) = frames.replay(events);
        assert_eq!(
            stats.events_reused,
            events.len(),
            "{name}: the reconcile re-executes nothing"
        );
    }
}

fn drill_at(seq: u64, out: u64, x: f64, y: f64, radius: f64) -> TimelineEvent {
    generic(
        "create_cylinder_3d",
        seq,
        json!({
            "params": { "Create3D": {
                "primitive_type": "cylinder",
                "parameters": {
                    "base_x": x, "base_y": y, "base_z": -20.0,
                    "axis_x": 0.0, "axis_y": 0.0, "axis_z": 1.0,
                    "radius": radius, "height": 40.0
                },
                "timestamp": 0
            }},
            "inputs": [], "outputs": [format!("solid:{out}")]
        }),
    )
}

/// A drawing follows its part to the part's CURRENT state. Found live
/// 2026-11-12: fillets and chamfers added after a hub's drawing never reached
/// the sheet (it was re-derived from the part as it stood when the sheet was
/// made), so the sheet stayed stale and the export refused it for good. Here
/// a second hole is cut after the drawing: the rebuilt sheet shows both.
#[test]
fn a_drawing_follows_its_part_through_later_features() {
    let did = Uuid::new_v4();
    let mut events = plate();
    events.extend([
        from_part(3, 3, did),
        drill_at(4, 4, 5.0, 5.0, 2.0),
        difference(5, 3, 4, 5),
    ]);
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    assert!(built.issues.is_empty(), "{:?}", built.issues);
    let d = built.drawings.get(&did).expect("the sheet is rebuilt");
    let diameters: Vec<f64> = d.hole_sites.iter().map(|h| h.diameter_mm).collect();
    assert_eq!(
        d.hole_sites.len(),
        2,
        "both holes are on the sheet: {diameters:?}"
    );
    assert!(
        diameters.iter().any(|v| (v - 4.0).abs() < 1e-6),
        "the later Ø4 hole: {diameters:?}"
    );

    // Certification states the same: the sheet is rebuilt, not dangling.
    let (_m, cert) = timeline_engine::rebuild_certificate::certify_rebuild(&events, None);
    let sheet = cert
        .verdicts
        .iter()
        .find(|v| v.sequence == 3)
        .expect("the sheet's verdict");
    assert!(!sheet.status.is_break(), "{:?}", sheet.status);
}

/// Every element of `items`, serialized, in sorted order: view line work
/// compared as a set (the HLR circle de-clutter groups through a hash map, so
/// its order is not part of the claim).
fn bag<T: serde::Serialize>(items: &[T]) -> Vec<String> {
    let mut out: Vec<String> = items
        .iter()
        .map(|i| serde_json::to_string(i).expect("serializes"))
        .collect();
    out.sort();
    out
}

/// A view added to a sheet is drawn the way the sheet's own views are:
/// hidden-line removed, occluded edges dashed, centre lines on its circular
/// features. It was a bare wireframe -- every edge solid, no hidden set, no
/// centre lines -- because the replay (and the live handler) projected it
/// with the plain edge projector instead of the HLR pipeline. Pinned on the
/// rebuilt sheet, where every export now reads it: an added RIGHT view of the
/// bored plate must classify its edges exactly as the sheet's own RIGHT does.
#[test]
fn an_added_view_gets_the_same_hidden_line_treatment_as_the_sheets_own() {
    let did = Uuid::new_v4();
    let side = Uuid::new_v4();
    let left = Uuid::new_v4();
    let mut events = plate();
    events.extend([
        from_part(3, 3, did),
        add_view(4, did, side, 3, "SIDE", "right"),
        add_view(5, did, left, 3, "LEFT", "left"),
    ]);
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    assert!(built.issues.is_empty(), "{:?}", built.issues);
    let d = built.drawings.get(&did).expect("rebuilt");
    let own = d
        .views
        .iter()
        .find(|v| v.name == "RIGHT")
        .expect("the sheet's RIGHT");
    let added = d.views.iter().find(|v| v.id.0 == side).expect("SIDE");
    // The bore is behind the plate's side wall: hidden, dashed.
    assert!(
        !own.hidden_polylines.is_empty() && !own.centerlines.is_empty(),
        "fixture: the sheet's RIGHT shows the bore hidden, with its axis"
    );
    assert_eq!(bag(&added.polylines), bag(&own.polylines), "visible edges");
    assert_eq!(
        bag(&added.polyline_sources),
        bag(&own.polyline_sources),
        "visible edge lineage"
    );
    assert_eq!(
        bag(&added.hidden_polylines),
        bag(&own.hidden_polylines),
        "hidden edges"
    );
    assert_eq!(bag(&added.circles), bag(&own.circles), "circles");
    assert_eq!(
        bag(&added.hidden_circles),
        bag(&own.hidden_circles),
        "hidden circles"
    );
    assert_eq!(bag(&added.ellipses), bag(&own.ellipses), "ellipses");
    assert_eq!(
        bag(&added.hidden_ellipses),
        bag(&own.hidden_ellipses),
        "hidden ellipses"
    );
    assert_eq!(
        bag(&added.centerlines),
        bag(&own.centerlines),
        "centre lines"
    );
    // A projection the sheet does not have gets the same treatment.
    let lv = d.views.iter().find(|v| v.id.0 == left).expect("LEFT");
    assert!(
        !lv.hidden_polylines.is_empty(),
        "LEFT shows the bore hidden"
    );
    assert!(!lv.centerlines.is_empty(), "LEFT draws the bore's axis");
    // An added view states no dimensions of its own: the sheet's are
    // deduplicated across its views when it is made.
    assert!(added.dimensions.is_empty() && lv.dimensions.is_empty());
}

// ── Dragged views (2026-11-13) ───────────────────────────────────────────────

/// Sheet-space (y-down) centre of a view's geometry.
fn centre(
    d: &geometry_engine::drawing::types::Drawing,
    v: &geometry_engine::drawing::types::ProjectedView,
) -> [f64; 2] {
    let r = geometry_engine::drawing::layout::view_geometry_rect(v, d.sheet().height())
        .expect("geometry");
    [0.5 * (r.x0 + r.x1), 0.5 * (r.y0 + r.y1)]
}

fn positions(d: &geometry_engine::drawing::types::Drawing) -> Vec<(String, [f64; 2])> {
    d.views
        .iter()
        .map(|v| (v.name.clone(), v.position_mm))
        .collect()
}

/// A drag of FRONT recorded the way the live server records it: the kernel
/// resolves the drag on the sheet as it stands, and the event carries the
/// resolved place of the dragged view and of every view it carried.
fn recorded_front_drag(
    seq: u64,
    did: Uuid,
    sheet: &geometry_engine::drawing::types::Drawing,
    delta: [f64; 2],
) -> (
    TimelineEvent,
    Vec<geometry_engine::drawing::types::ViewMove>,
) {
    use geometry_engine::drawing::types::ViewEdit;
    let front = sheet
        .views
        .iter()
        .find(|v| v.name == "FRONT")
        .expect("FRONT");
    let mut live = sheet.clone();
    let moves = live
        .edit_view(
            front.id,
            &ViewEdit {
                position_mm: Some([
                    front.position_mm[0] + delta[0],
                    front.position_mm[1] + delta[1],
                ]),
                ..ViewEdit::default()
            },
        )
        .expect("the drag fits on the live sheet");
    let event = view_update(
        seq,
        did,
        front.id.0,
        json!({ "position_mm": moves[0].position_mm, "moves": moves }),
    );
    (event, moves)
}

/// A drag of FRONT moves the views projected from it in ONE recorded event;
/// a rebuild (restart, undo, a later edit) puts every view exactly where the
/// drag did, and two rebuilds agree bit for bit.
#[test]
fn a_front_drag_with_its_views_survives_a_rebuild_identically() {
    let did = Uuid::new_v4();
    let mut events = plate();
    events.push(from_part(3, 3, did));
    let derived = rebuild_drawings(&events, &FrameCache::new(64));
    let sheet = derived.drawings.get(&did).expect("derived sheet").clone();
    let (drag, moves) = recorded_front_drag(4, did, &sheet, [-10.0, -5.0]);
    assert!(
        moves.len() >= 3,
        "FRONT carries TOP and RIGHT: {} moves",
        moves.len()
    );
    events.push(drag);

    let built = rebuild_drawings(&events, &FrameCache::new(64));
    assert!(built.issues.is_empty(), "{:?}", built.issues);
    let d = built.drawings.get(&did).expect("rebuilt");
    for m in &moves {
        let v = d
            .views
            .iter()
            .find(|v| v.id.0 == m.view_id)
            .expect("moved view");
        assert_eq!(
            v.position_mm, m.position_mm,
            "{} is where the drag put it",
            v.name
        );
    }
    for v in &sheet.views {
        if !moves.iter().any(|m| m.view_id == v.id.0) {
            let now = d.views.iter().find(|w| w.id == v.id).expect("view");
            assert_eq!(now.position_mm, v.position_mm, "{} did not move", v.name);
        }
    }
    let again = rebuild_drawings(&events, &FrameCache::new(64));
    let a = serde_json::to_value(d).expect("json");
    let b = serde_json::to_value(again.drawings.get(&did).expect("again")).expect("json");
    assert_eq!(first_difference(&a, &b, String::new()), None);
}

/// Undoing the drag (dropping its event) puts every view back -- FRONT and
/// the views it carried -- in one step.
#[test]
fn undoing_a_front_drag_restores_every_view() {
    let frames = FrameCache::new(64);
    let did = Uuid::new_v4();
    let mut events = plate();
    events.push(from_part(3, 3, did));
    let derived = rebuild_drawings(&events, &frames);
    let sheet = derived.drawings.get(&did).expect("derived sheet").clone();
    let (drag, _moves) = recorded_front_drag(4, did, &sheet, [-10.0, -5.0]);
    events.push(drag);
    let moved = rebuild_drawings(&events, &frames);
    assert_ne!(
        positions(moved.drawings.get(&did).expect("moved")),
        positions(&sheet),
        "the drag moved the sheet"
    );
    events.pop();
    let undone = rebuild_drawings(&events, &frames);
    assert!(undone.issues.is_empty(), "{:?}", undone.issues);
    assert_eq!(
        positions(undone.drawings.get(&did).expect("undone")),
        positions(&sheet),
        "every view is back"
    );
}

/// A move recorded before drags were resolved (only `position_mm`, no
/// `moves`) replays exactly as it always did: the view goes where it was
/// put, nothing is carried, nothing is refused -- even a placement a live
/// drag now refuses.
#[test]
fn a_view_move_recorded_before_drags_were_resolved_replays_unchanged() {
    let did = Uuid::new_v4();
    let mut events = plate();
    events.push(from_part(3, 3, did));
    let derived = rebuild_drawings(&events, &FrameCache::new(64));
    let sheet = derived.drawings.get(&did).expect("derived sheet").clone();
    let iso = sheet
        .views
        .iter()
        .find(|v| v.name == "ISOMETRIC")
        .expect("ISOMETRIC")
        .clone();
    let front = sheet
        .views
        .iter()
        .find(|v| v.name == "FRONT")
        .expect("FRONT")
        .clone();
    let (ci, cf) = (centre(&sheet, &iso), centre(&sheet, &front));
    let onto_front = [
        iso.position_mm[0] + (cf[0] - ci[0]),
        iso.position_mm[1] - (cf[1] - ci[1]),
    ];
    let front_to = [front.position_mm[0] - 10.0, front.position_mm[1]];
    events.extend([
        view_update(4, did, iso.id.0, json!({ "position_mm": onto_front })),
        view_update(5, did, front.id.0, json!({ "position_mm": front_to })),
    ]);
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    assert!(built.issues.is_empty(), "{:?}", built.issues);
    let d = built.drawings.get(&did).expect("rebuilt");
    let at = |name: &str| {
        d.views
            .iter()
            .find(|v| v.name == name)
            .expect("view")
            .position_mm
    };
    assert_eq!(at("ISOMETRIC"), onto_front, "placed exactly as recorded");
    assert_eq!(at("FRONT"), front_to);
    let top_was = sheet
        .views
        .iter()
        .find(|v| v.name == "TOP")
        .expect("TOP")
        .position_mm;
    assert_eq!(at("TOP"), top_was, "an old FRONT move carries nothing");
}

/// A drag, then a dimension edit that re-derives the sheet: the recorded
/// move is applied again to the new sheet, checked as the live drag was.
/// Measured: on this plate (Ø6 -> Ø8 bore) the move still fits and every
/// view the drag placed is where the drag put it.
#[test]
fn a_front_drag_survives_a_later_dimension_edit() {
    let did = Uuid::new_v4();
    let mut events = plate();
    events.push(from_part(3, 3, did));
    let derived = rebuild_drawings(&events, &FrameCache::new(64));
    let sheet = derived.drawings.get(&did).expect("derived sheet").clone();
    let (drag, moves) = recorded_front_drag(4, did, &sheet, [-10.0, -5.0]);
    events.push(drag);
    events.push(mould(1, "radius", 4.0, 5));
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    assert!(built.issues.is_empty(), "{:?}", built.issues);
    let d = built.drawings.get(&did).expect("rebuilt");
    for m in &moves {
        let v = d
            .views
            .iter()
            .find(|v| v.id.0 == m.view_id)
            .expect("moved view");
        assert_eq!(v.position_mm, m.position_mm, "{} keeps its drag", v.name);
    }
}

fn dimension_update(seq: u64, did: Uuid, key: &str, edit: serde_json::Value) -> TimelineEvent {
    generic(
        "drawing.dimension.update",
        seq,
        json!({
            "params": { "key": key, "dimension_id": "d0", "edit": edit },
            "inputs": [format!("drawing:{did}")],
            "outputs": []
        }),
    )
}

/// Notes written on a sheet stay on it when the part changes under it.
///
/// Mutation: leave `sheet_notes` out of `apply_layout_edit` -> RED.
#[test]
fn written_notes_survive_a_rebuild() {
    let did = Uuid::new_v4();
    let mut events = plate();
    events.push(from_part(3, 3, did));
    let first = rebuild_drawings(&events, &FrameCache::new(64));
    let sheet = first.drawings.get(&did).expect("derived");
    let wanted = ["NO PAINT.".to_string(), "DEBURR ALL HOLES.".to_string()];
    let plan = geometry_engine::drawing::sheet_notes::plan_notes(sheet, &wanted, "Claude")
        .expect("two notes");
    events.push(layout_update(4, did, &plan.edit));
    events.push(mould(1, "radius", 4.0, 5));
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    assert!(built.issues.is_empty(), "{:?}", built.issues);
    let d = built.drawings.get(&did).expect("rebuilt");
    assert_eq!(d.sheet_notes, plan.drawing.sheet_notes);
    assert_eq!(d.sheet_notes.len(), 2);
}

/// What is authored on a dimension -- a tolerance, text, a move, a signed
/// suppression -- is history: a rebuild (restart, undo, a dimension edit that
/// re-derives the sheet) re-applies it to THE SAME dimension, found by its
/// durable key, and the sheet inks it. Undo is the same replay without the
/// event. An edit whose dimension the rebuilt sheet no longer carries is kept
/// (the certificate reports it dangling); it is never moved to another.
///
/// Mutation: remove the `drawing.dimension.update` arm from
/// `rebuild_drawings` and every assertion on `dimension_edits` goes red.
#[test]
fn a_dimension_annotation_survives_a_rebuild_and_is_undone_by_dropping_its_event() {
    use geometry_engine::drawing::dimension_edit::{DimTolerance, DimensionEdit, Waiver};
    use geometry_engine::drawing::svg::render_drawing_svg;

    let did = Uuid::new_v4();
    let mut events = plate();
    events.push(from_part(3, 3, did));
    // The sheet as first derived: take two overall sizes by what the sheet
    // says, with their durable keys.
    let first = rebuild_drawings(&events, &FrameCache::new(64));
    let sheet = first.drawings.get(&did).expect("derived");
    let mut keyed: Vec<(String, String)> = sheet
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .filter(|d| d.kind == "extent")
        .filter_map(|d| Some((d.key.clone()?, d.label.clone())))
        .collect();
    keyed.dedup();
    assert!(
        keyed.len() >= 2,
        "a recorded part's overall sizes carry durable keys: {keyed:?}"
    );
    let (tol_key, tol_label) = keyed[0].clone();
    let (gone_key, gone_label) = keyed[1].clone();
    assert_ne!(tol_key, gone_key);

    let tolerance = DimensionEdit {
        tolerance: Some(DimTolerance::Bilateral {
            upper: 0.1,
            lower: -0.05,
        }),
        suffix: "TYP".to_string(),
        text_shift_mm: Some([3.0, 2.0]),
        ..DimensionEdit::default()
    };
    let suppression = DimensionEdit {
        suppressed: Some(Waiver {
            by: "varun".to_string(),
            reason: "see note 2".to_string(),
            awaiting_person: false,
        }),
        ..DimensionEdit::default()
    };
    events.extend([
        dimension_update(4, did, &tol_key, json!(tolerance)),
        dimension_update(5, did, &gone_key, json!(suppression)),
        dimension_update(6, did, "a-key-of-no-dimension", json!({ "prefix": "4X" })),
        // The part is edited AFTER the annotations: the sheet is re-derived.
        mould(1, "radius", 4.0, 7),
    ]);
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    assert!(built.issues.is_empty(), "{:?}", built.issues);
    let d = built.drawings.get(&did).expect("rebuilt");
    assert_eq!(d.dimension_edits.get(&tol_key), Some(&tolerance));
    assert_eq!(d.dimension_edits.get(&gone_key), Some(&suppression));
    assert!(
        d.dimension_edits.contains_key("a-key-of-no-dimension"),
        "an edit whose dimension is gone is kept for the certificate to report"
    );
    let svg = render_drawing_svg(d);
    assert!(
        svg.contains(">+0.10<") && svg.contains(">-0.05<") && svg.contains("TYP"),
        "the rebuilt sheet inks the tolerance on {tol_label}"
    );
    assert_eq!(
        d.find_dimension(&gone_key).map(|x| x.label.clone()),
        Some(gone_label),
        "the suppression is on the dimension it was made on"
    );

    // Undo of the tolerance = the same history without that event.
    let undone: Vec<TimelineEvent> = events
        .iter()
        .filter(|e| e.sequence_number != 4)
        .cloned()
        .collect();
    let after = rebuild_drawings(&undone, &FrameCache::new(64));
    let d = after.drawings.get(&did).expect("rebuilt");
    assert!(!d.dimension_edits.contains_key(&tol_key));
    assert!(!render_drawing_svg(d).contains(">+0.10<"));

    // A later event on the same key replaces the record; an empty one
    // clears it.
    events.push(dimension_update(8, did, &tol_key, json!({})));
    let cleared = rebuild_drawings(&events, &FrameCache::new(64));
    assert!(!cleared.drawings[&did]
        .dimension_edits
        .contains_key(&tol_key));
}

/// A Ø20 × 40 cylinder modelled with its axis turned 20 degrees off Z.
fn turned_cylinder(seq: u64, out: u64) -> TimelineEvent {
    let t = 20f64.to_radians();
    generic(
        "create_cylinder_3d",
        seq,
        json!({
            "params": { "Create3D": {
                "primitive_type": "cylinder",
                "parameters": {
                    "base_x": 0.0, "base_y": 0.0, "base_z": 0.0,
                    "axis_x": t.sin(), "axis_y": 0.0, "axis_z": t.cos(),
                    "radius": 10.0, "height": 40.0
                },
                "timestamp": 0
            }},
            "inputs": [], "outputs": [format!("solid:{out}")]
        }),
    )
}

/// A sheet re-derived on replay is drawn in the part's frame exactly as the
/// live route draws it, records that frame, and a view added to it is
/// projected in the same frame. Before, replay drew the part as it sat (a
/// restart turned a squared sheet back into a skewed one) and an added view
/// came from the unsquared part: one sheet, two frames.
///
/// Mutation: drop `frame_for_drawing` from `rederive_part_drawing` -> no
/// frame recorded; drop the frame from the replayed `drawing.add_view` -> the
/// LEFT view reads the turned cylinder's 44.4 mm projected height.
#[test]
fn a_replayed_sheet_and_its_added_view_share_the_part_frame() {
    let did = Uuid::new_v4();
    let left = Uuid::new_v4();
    let events = vec![
        turned_cylinder(0, 1),
        from_part(1, 1, did),
        add_view(2, did, left, 1, "LEFT", "left"),
    ];
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    let d = built.drawings.get(&did).expect("rebuilt");
    let frame = d
        .drawn_frame
        .as_ref()
        .expect("the replayed sheet records its frame");
    assert!(
        (frame.tilt_deg - 20.0).abs() < 1e-6,
        "tilt {}",
        frame.tilt_deg
    );
    let v = d
        .views
        .iter()
        .find(|v| v.id.0 == left)
        .expect("the added view is on the sheet");
    let h = v.extent.height();
    assert!(
        (h - 40.0).abs() < 0.05,
        "the added LEFT view is projected squared (height 40), read {h:.2}"
    );
}

fn set_sheet(seq: u64, did: Uuid, size: &str, orientation: &str, scale: f64) -> TimelineEvent {
    generic(
        "drawing.set_sheet",
        seq,
        json!({
            "params": { "sheet_size": size, "orientation": orientation, "scale": scale },
            "inputs": [format!("drawing:{did}")],
            "outputs": [format!("drawing:{did}")]
        }),
    )
}

/// A sheet put on other paper after it was made (`drawing.set_sheet`) is
/// rebuilt on that paper at that scale, with what was authored on it: a
/// restart, an undo of a later edit or a dimension edit re-derives the sheet
/// from the part, and must not send it back to the paper the search picks.
/// The latest choice wins; a history cut before it (an undo) gives the
/// searched sheet again.
///
/// Mutation: drop the pinned sheet in `replay::rederive_part_drawing` (always
/// search) -> the sheet is rebuilt on the searched paper -> RED.
#[test]
fn a_sheet_keeps_the_paper_and_scale_it_was_put_on() {
    use geometry_engine::drawing::{SheetOrientation, SheetSize};
    let did = Uuid::new_v4();
    let tb = TitleBlock {
        material: "S275".into(),
        ..TitleBlock::default()
    };
    let mut events = plate();
    events.extend([from_part(3, 3, did), title_block(4, did, &tb)]);
    let searched = rebuild_drawings(&events, &FrameCache::new(64));
    let before = searched.drawings.get(&did).expect("the searched sheet");
    assert_ne!(
        before.sheet_size,
        SheetSize::A1,
        "fixture: the search does not pick A1 for a 20 mm block"
    );
    let (searched_size, searched_orientation) = (before.sheet_size, before.orientation);

    events.extend([
        set_sheet(5, did, "A2", "landscape", 1.0),
        set_sheet(6, did, "A1", "portrait", 2.0),
        mould(1, "radius", 4.0, 7),
    ]);
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    let d = built.drawings.get(&did).expect("the sheet on its paper");
    assert_eq!(d.sheet_size, SheetSize::A1, "the latest choice wins");
    assert_eq!(d.orientation, SheetOrientation::Portrait);
    for v in d
        .views
        .iter()
        .filter(|v| matches!(v.name.as_str(), "FRONT" | "TOP" | "RIGHT"))
    {
        assert!((v.scale - 2.0).abs() < 1e-12, "{} at {}", v.name, v.scale);
    }
    assert_eq!(d.title_block.material, "S275", "authored fields are kept");
    // An undo to before the choice: the searched sheet again.
    let undone = rebuild_drawings(&events[..5], &FrameCache::new(64));
    let u = undone
        .drawings
        .get(&did)
        .expect("the sheet before the choice");
    assert_eq!(u.sheet_size, searched_size);
    assert_eq!(u.orientation, searched_orientation);
}

/// A part that has outgrown the paper it was put on is still drawn: the
/// choice no longer fits, so the sheet is found by the search again rather
/// than lost or drawn off the paper.
#[test]
fn a_part_that_outgrows_its_chosen_paper_is_still_drawn() {
    use geometry_engine::drawing::SheetSize;
    let did = Uuid::new_v4();
    let mut events = plate();
    // 10:1 fits a 20 mm block on A0; after the block grows to 200 mm it
    // cannot.
    events.extend([
        from_part(3, 3, did),
        set_sheet(4, did, "A0", "landscape", 10.0),
    ]);
    let pinned = rebuild_drawings(&events, &FrameCache::new(64));
    let d = pinned.drawings.get(&did).expect("the pinned sheet");
    assert_eq!(d.sheet_size, SheetSize::A0);
    assert!((d.views[0].scale - 10.0).abs() < 1e-12);

    events.extend([
        mould(0, "width", 200.0, 5),
        mould(0, "height", 200.0, 6),
        mould(0, "depth", 200.0, 7),
    ]);
    let grown = rebuild_drawings(&events, &FrameCache::new(64));
    let g = grown
        .drawings
        .get(&did)
        .expect("the grown part still has its sheet");
    assert!(
        g.views[0].scale < 10.0,
        "the grown part cannot be at 10:1: {}",
        g.views[0].scale
    );
}

/// A lane move and a slide recorded on a sheet are kept by their lane number
/// and their offset, not by a sheet position: the rebuilt sheet puts the
/// number in the same lane at the distance its own lettering sets, on an A2
/// (3.5 mm capitals) as on an A4 (2.5 mm).
///
/// Mutation: place a lane at the small lettering's pitch whatever the sheet
/// -> the A2 line is not where the lane is -> RED.
#[test]
fn a_recorded_lane_move_lands_in_its_lane_in_either_lettering() {
    use geometry_engine::drawing::hands::move_dimension;
    use geometry_engine::drawing::layout::{compute_layout, SheetItemKind};
    use geometry_engine::drawing::{Drawing, Lettering, LAYOUT_UPDATE_EVENT};
    // Distance of the dimension's line from its view, and its text's place
    // along the line.
    let place = |d: &Drawing, id: &str| -> (f64, f64) {
        let l = compute_layout(d);
        let p = l
            .dimensions
            .iter()
            .find(|p| p.dim_id == id)
            .expect("the dimension is placed");
        let g = l
            .items
            .iter()
            .find(|i| i.kind == SheetItemKind::ViewGeometry && i.owner_view == Some(p.owner_view))
            .expect("its view")
            .bbox;
        if (p.line[0][1] - p.line[1][1]).abs() < 1e-6 {
            let y = p.line[0][1];
            ((y - g.y1).max(g.y0 - y), p.text_anchor[0])
        } else {
            let x = p.line[0][0];
            ((g.x0 - x).max(x - g.x1), p.text_anchor[1])
        }
    };
    for (size, letters) in [
        ("A2", Lettering::for_capitals(3.5)),
        ("A4", Lettering::for_capitals(2.5)),
    ] {
        let did = Uuid::new_v4();
        let mut events = plate();
        events.extend([
            from_part(3, 3, did),
            set_sheet(4, did, size, "landscape", 2.0),
        ]);
        let live = rebuild_drawings(&events, &FrameCache::new(64));
        let sheet = live.drawings.get(&did).expect("the sheet");
        assert_eq!(sheet.lettering(), letters, "{size}");
        // The first dimension that has room in lane 3, slid 2 mm there.
        let (id, plan) = compute_layout(sheet)
            .dimensions
            .iter()
            .find_map(|p| {
                let plan = move_dimension(sheet, &p.dim_id, None, Some(3), Some(2.0)).ok()?;
                Some((p.dim_id.clone(), plan))
            })
            .expect("a dimension moves to lane 3");
        events.push(generic(
            LAYOUT_UPDATE_EVENT,
            5,
            json!({
                "params": { "edit": plan.edit },
                "inputs": [format!("drawing:{did}")],
                "outputs": [format!("drawing:{did}")]
            }),
        ));
        let rebuilt = rebuild_drawings(&events, &FrameCache::new(64));
        assert!(rebuilt.issues.is_empty(), "{size}: {:?}", rebuilt.issues);
        let d = rebuilt.drawings.get(&did).expect("the rebuilt sheet");
        let (out, along) = place(d, &id);
        assert!(
            (out - (letters.standoff + 2.0 * letters.lane_pitch)).abs() < 1e-6,
            "{size}: lane 3 is {out} mm out"
        );
        assert_eq!((out, along), place(&plan.drawing, &id), "{size}: as moved");
    }
}

/// One layout edit recorded as the live routes record it.
fn layout_update(
    seq: u64,
    did: Uuid,
    edit: &geometry_engine::drawing::hands::LayoutEdit,
) -> TimelineEvent {
    generic(
        "drawing.layout.update",
        seq,
        json!({
            "params": { "verb": "test", "edit": edit },
            "inputs": [format!("drawing:{did}")],
            "outputs": [format!("drawing:{did}")]
        }),
    )
}

/// A section the agent chose, moved, and given a dimension of its own comes
/// back whole after a restart; one undo takes the last step back and leaves
/// the rest; and when the hole it goes through grows, so does its cut.
///
/// Mutation: draw chosen views after the whole history instead of at their own
/// place -> the move finds no view to move -> RED.
#[test]
fn a_chosen_section_with_its_move_and_dimension_survives_a_rebuild() {
    use geometry_engine::drawing::added_dimension::{
        plan_add, Along, DimensionRequest, FeaturePick,
    };
    use geometry_engine::drawing::authored_view::{plan_view, Cut, PageDirection, ViewSpec};
    use geometry_engine::drawing::types::{Drawing, ProjectedView, ViewEdit};
    use geometry_engine::readable::adjacency::{attributed_adjacency_graph, FaceGeometry};

    let did = Uuid::new_v4();
    let frames = FrameCache::new(64);
    let part = plate();
    let mut events = part.clone();
    events.push(from_part(3, 3, did));
    let rebuilt = |events: &[TimelineEvent]| -> Drawing {
        // A fresh cache: a restart, not a reuse.
        let mut built = rebuild_drawings(events, &FrameCache::new(64));
        assert!(built.issues.is_empty(), "{:?}", built.issues);
        built.drawings.remove(&did).expect("the sheet")
    };
    let (model, _, _) = frames.replay(&part);
    let sheet = rebuilt(&events);
    let geometry_engine::drawing::types::ViewSource::Part { solid_id, .. } = sheet.views[0].source;
    let graph = attributed_adjacency_graph(&model, solid_id);
    let face = |is: &dyn Fn(&FaceGeometry) -> bool| {
        graph
            .nodes
            .iter()
            .find(|n| is(&n.geometry))
            .expect("face")
            .face
    };
    let bore = face(&|g| matches!(g, FaceGeometry::Cylinder { .. }));
    let side = face(&|g| matches!(g, FaceGeometry::Plane { normal, .. } if normal[0] > 1.0 - 1e-9));

    // Step 1: the section.
    let request = ViewSpec::Section {
        on: "TOP".to_string(),
        cuts: vec![Cut {
            through: vec![bore],
            along: Some(PageDirection::Horizontal),
            offset_mm: None,
        }],
        flip: false,
        half: false,
    };
    let chosen = plan_view(&model, &sheet, &request, None, None, None).expect("a section");
    let id = chosen.edit.authored_views[0].id;
    events.push(layout_update(4, did, &chosen.edit));

    // Step 2: moved.
    let mut live = chosen.drawing.clone();
    let here = |d: &Drawing| -> ProjectedView {
        d.views
            .iter()
            .find(|v| v.id.0 == id)
            .expect("the section")
            .clone()
    };
    let was = here(&live);
    let to = [was.position_mm[0] + 1.0, was.position_mm[1]];
    let edit = ViewEdit {
        position_mm: Some(to),
        ..ViewEdit::default()
    };
    let moves = live.edit_view(was.id, &edit).expect("there is room");
    events.push(view_update(
        5,
        did,
        id,
        json!({ "position_mm": to, "moves": moves }),
    ));

    // Step 3: a dimension on it, from the hole to the side: 10.
    let plan = plan_add(
        &model,
        &live,
        &was.name,
        &DimensionRequest::Linear {
            from: FeaturePick::Axis { face: bore },
            to: FeaturePick::Plane { face: side },
            along: Along::X,
        },
        "agent",
    )
    .expect("measured");
    events.push(layout_update(6, did, &plan.edit));

    let after = rebuilt(&events);
    let (now, then) = (here(&after), here(&plan.drawing));
    assert_eq!(now.position_mm, to);
    assert_eq!(bag(&now.polylines), bag(&then.polylines));
    assert_eq!(now.dimensions.len(), 1);
    assert!((now.dimensions[0].value - 10.0).abs() < 1e-9);
    assert_eq!(after.sections.len(), plan.drawing.sections.len());

    // One undo: the dimension goes, the moved section stays.
    let undone = here(&rebuilt(&events[..events.len() - 1]));
    assert!(undone.dimensions.is_empty());
    assert_eq!(undone.position_mm, to);

    // The hole grows from R3 to R4: its walls in the section stand 8 apart.
    events.push(mould(1, "radius", 4.0, 7));
    let grown = here(&rebuilt(&events));
    let walls: Vec<f64> = grown
        .polylines
        .iter()
        .filter(|p| p.points.iter().all(|q| (q[0].abs() - 4.0).abs() < 1e-6))
        .map(|p| p.points[0][0])
        .collect();
    assert!(
        walls.iter().any(|x| *x < 0.0) && walls.iter().any(|x| *x > 0.0),
        "{walls:?}"
    );
}

fn set_scheme(
    seq: u64,
    did: Uuid,
    scheme: Option<geometry_engine::drawing::location_scheme::LocationScheme>,
) -> TimelineEvent {
    generic(
        timeline_engine::replay::DRAWING_SET_SCHEME_KIND,
        seq,
        json!({
            "params": timeline_engine::replay::ChosenScheme { scheme },
            "inputs": [format!("drawing:{did}")],
            "outputs": [format!("drawing:{did}")]
        }),
    )
}

/// A sheet measured from the block's far sides, and then from its hole, by a
/// recorded choice: it comes back after a restart, one undo takes it off, a
/// cleared one is off, and it is measured on the part as it is now. When the
/// hole it is measured from goes, the scheme is kept, the sheet is measured
/// from the corner, and both the rebuild and the certificate say so.
///
/// Mutation: leave the scheme out of the sheet's cache key -> the cleared sheet
/// comes from the cache with it still on -> RED.
#[test]
fn a_location_scheme_is_replayed_and_follows_the_part() {
    use geometry_engine::drawing::location_scheme::{plan_scheme, LocationScheme, Place};
    use geometry_engine::drawing::types::Drawing;
    use geometry_engine::drawing::{certify_drawing, standard_drawing_auto_with_scheme};
    use geometry_engine::readable::adjacency::{attributed_adjacency_graph, FaceGeometry};

    let did = Uuid::new_v4();
    let frames = FrameCache::new(64);
    let part = plate();
    let mut events = part.clone();
    events.push(from_part(3, 3, did));
    let rebuilt = |events: &[TimelineEvent]| -> (Drawing, Vec<String>) {
        let mut built = rebuild_drawings(events, &frames);
        (
            built.drawings.remove(&did).expect("the sheet"),
            built.issues,
        )
    };
    let (model, _, _) = frames.replay(&part);
    let (plain, _) = rebuilt(&events);
    let geometry_engine::drawing::types::ViewSource::Part { solid_id, .. } = plain.views[0].source;
    let graph = attributed_adjacency_graph(&model, solid_id);
    let face = |is: &dyn Fn(&FaceGeometry) -> bool| {
        let found = graph.nodes.iter().find(|n| is(&n.geometry));
        found.expect("face").face
    };
    let bore = face(&|g| matches!(g, FaceGeometry::Cylinder { .. }));
    let far = |k: usize| {
        Place::Face(face(
            &|g| matches!(g, FaceGeometry::Plane { normal, .. } if normal[k] > 1.0 - 1e-9),
        ))
    };
    let named = |x: Place<u32>, y: Place<u32>| -> LocationScheme {
        let asked = LocationScheme {
            datums: [x, y, Place::PartEnd],
            groups: Vec::new(),
        };
        plan_scheme(&model, &plain, &asked).expect("a scheme of this part")
    };
    let row = |d: &Drawing| [d.hole_sites[0].x_mm, d.hole_sites[0].y_mm];
    assert_eq!(row(&plain), [10.0, 10.0], "fixture: from the corner");

    let sides = named(far(0), far(1));
    events.push(set_scheme(4, did, Some(sides.clone())));
    let (d, issues) = rebuilt(&events);
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(row(&d), [-10.0, -10.0]);
    let carried = d.location_scheme.as_ref().expect("carried");
    assert_eq!((&carried.scheme, &carried.not_applied), (&sides, &None));

    // One undo, and one that clears it.
    let (undone, _) = rebuilt(&events[..events.len() - 1]);
    assert!(undone.location_scheme.is_none());
    assert_eq!(row(&undone), [10.0, 10.0]);
    let mut cleared = events.clone();
    cleared.push(set_scheme(5, did, None));
    let (cleared, _) = rebuilt(&cleared);
    assert!(cleared.location_scheme.is_none());
    assert_eq!(row(&cleared), [10.0, 10.0]);

    // The block grows to 30 wide: its far side moves away from the hole.
    let mut wider = events.clone();
    wider.push(mould(0, "width", 30.0, 5));
    let (d, issues) = rebuilt(&wider);
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(row(&d), [-15.0, -10.0]);
    // Against the wider part the sheet made before is stale: the hole did not
    // move and its size is the same, but it is further from the side.
    let (grown, _, _) = frames.replay(&{
        let mut p = part.clone();
        p.push(mould(0, "width", 30.0, 5));
        p
    });
    let old = standard_drawing_auto_with_scheme(
        &model,
        solid_id,
        Uuid::nil(),
        Default::default(),
        None,
        Some(&sides),
    )
    .expect("a sheet");
    assert!(certify_drawing(&model, &old).sound);
    assert!(!certify_drawing(&grown, &old).sound);

    // Measured from the hole, and the hole is taken out.
    let from_hole = named(Place::Face(bore), Place::Face(bore));
    let mut without = part.clone();
    without.push(from_part(3, 3, did));
    without.push(set_scheme(4, did, Some(from_hole.clone())));
    let (d, _) = rebuilt(&without);
    assert_eq!(d.location_scheme.as_ref().unwrap().not_applied, None);
    without.push(suppressed(2, 5));
    let (d, issues) = rebuilt(&without);
    let carried = d.location_scheme.as_ref().expect("kept");
    assert_eq!(carried.scheme, from_hole);
    let why = carried.not_applied.as_ref().expect("said");
    assert!(why.contains("no longer on the part"), "{why}");
    assert!(
        issues.iter().any(|i| i.contains(why.as_str())),
        "{issues:?}"
    );
}

/// A scheme event nobody can read is said, not passed over.
#[test]
fn an_unreadable_scheme_is_an_issue() {
    let did = Uuid::new_v4();
    let mut events = plate();
    events.push(from_part(3, 3, did));
    let mut bad = set_scheme(4, did, None);
    if let Operation::Generic { parameters, .. } = &mut bad.operation {
        parameters["params"] = json!({ "scheme": { "datums": "here" } });
    }
    events.push(bad);
    let built = rebuild_drawings(&events, &FrameCache::new(64));
    assert!(built.drawings.contains_key(&did));
    let said = built.issues.iter().any(|i| i.contains("location scheme"));
    assert!(said, "{:?}", built.issues);
}

fn suppressed(target_seq: u64, own_seq: u64) -> TimelineEvent {
    let mut e = generic("param.suppress", own_seq, json!(null));
    e.operation = timeline_engine::mould::suppress_operation(&[target_seq]);
    e
}

//! The history of a design comes back as it stood: every event, every branch,
//! what each branch holds, what was undone, and the named states.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use export_engine::formats::branch_standing::{applied_on_main, merged_steps, UndoneTail};
use export_engine::formats::ros::{
    export_brep_to_ros, import_ros, import_ros_bytes, HistData, RosExportOptions, RosExportPayload,
    RosImport, RosReplayStatus,
};
use export_engine::formats::timeline_chunk::HistChunk;
use geometry_engine::primitives::topology_builder::BRepModel;
use serde_json::json;
use timeline_engine::{
    Author, BranchId, BranchPurpose, MergeStrategy, Operation, Timeline, TimelineConfig,
};

#[path = "support/ros_chunks.rs"]
mod ros_chunks;
use ros_chunks::{put_together, taken_apart};

fn a_box(size: f64) -> Operation {
    Operation::Generic {
        command_type: "create_box_3d".to_string(),
        parameters: json!({
            "params": { "Create3D": {
                "primitive_type": "box",
                "parameters": { "width": size, "height": 2.0, "depth": 1.0 / 3.0 },
                "timestamp": 0
            }},
            "inputs": [], "outputs": []
        }),
    }
}

/// Three boxes on `main`, a branch with one more that is merged into it, a
/// branch left as it is, a named state; the last two steps of `main` undone.
async fn design() -> (Timeline, BranchId) {
    let t = Timeline::new(TimelineConfig::default());
    let main = BranchId::main();
    let who = || Author::User {
        id: "u1".to_string(),
        name: "A".to_string(),
    };
    let why = || BranchPurpose::UserExploration {
        description: "a try".to_string(),
    };
    for size in [1.0, 2.0] {
        t.add_operation(a_box(size), who(), main).await.unwrap();
    }
    let side = t
        .create_branch("side".to_string(), main, None, who(), why())
        .await
        .unwrap();
    t.add_operation(a_box(3.0), who(), side).await.unwrap();
    t.merge_branches(side, main, MergeStrategy::FastForward)
        .await
        .unwrap();
    let open = t
        .create_branch("open".to_string(), main, None, who(), why())
        .await
        .unwrap();
    t.add_operation(a_box(4.0), who(), open).await.unwrap();
    t.create_checkpoint(
        "first cut".to_string(),
        "two boxes".to_string(),
        main,
        who(),
        vec!["tag".to_string()],
        true,
    )
    .await
    .unwrap();
    t.set_applied_head(main, 1).unwrap();
    (t, side)
}

async fn trip(t: &Timeline, include_snapshot: bool) -> RosImport {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("h.ros");
    let payload = RosExportPayload {
        model: &BRepModel::new(),
        history: Some(HistData::of(t).unwrap()),
        aipr: None,
    };
    let options = RosExportOptions {
        include_snapshot,
        ..RosExportOptions::default()
    };
    export_brep_to_ros(payload, &at, options).await.unwrap();
    import_ros(&at, None).await.unwrap()
}

#[tokio::test]
async fn every_event_branch_and_named_state_comes_back() {
    let (t, side) = design().await;
    let was = HistData::of(&t).unwrap();
    let is = trip(&t, true).await;
    assert_eq!(was.events.len(), 4);
    assert_eq!(was.branches.len(), 3);
    assert_eq!(was.checkpoints.len(), 1);
    assert_eq!(json!(is.timeline), json!(was.events));
    assert_eq!(json!(is.branches), json!(was.branches));
    assert_eq!(json!(is.checkpoints), json!(was.checkpoints));
    assert_eq!(is.standing, was.standing);

    let main = is
        .standing
        .iter()
        .find(|s| s.branch == BranchId::main())
        .expect("main");
    assert_eq!(
        main.history.len(),
        3,
        "the merged step is in main's history"
    );
    let undone = Some(UndoneTail {
        last_applied: main.history.first().copied(),
    });
    assert_eq!(main.undone, undone);
    let merged = is.branches.iter().find(|b| b.id == side).expect("side");
    assert_eq!(
        merged_steps(merged, &is.timeline, &is.standing),
        Some(vec![main.history[2]])
    );
}

/// A file without geometry is built from its history: what was undone stays
/// undone, and another branch's steps are not in it.
#[tokio::test]
async fn an_undone_step_does_not_come_back() {
    let (t, _) = design().await;
    let is = trip(&t, false).await;
    assert_eq!(applied_on_main(&is.timeline, &is.standing).len(), 1);
    assert!(
        matches!(
            is.replay_status,
            RosReplayStatus::Verified { events_applied: 1 }
        ),
        "{:?}",
        is.replay_status
    );
    let model = is.into_model().unwrap();
    assert_eq!(model.solids.iter().count(), 1);
}

/// What a file says of its branches is checked, never taken at its word: a
/// history that does not hold together is not written, and a file that has one
/// is not opened.
#[tokio::test]
async fn a_branch_that_holds_a_step_the_file_has_not_is_refused() {
    let (t, _) = design().await;
    type Spoil = fn(&mut HistData);
    let wrongs: [(&str, Spoil); 5] = [
        ("not in the file", |h| h.standing[0].history.push(999)),
        ("out of order", |h| h.standing[0].history.reverse()),
        ("given twice", |h| h.standing.push(h.standing[0].clone())),
        ("which is not in the file", |h| {
            h.standing[0].branch = BranchId::new();
        }),
        ("undone to a step it does not hold", |h| {
            h.standing[0].undone = Some(UndoneTail {
                last_applied: Some(999),
            });
        }),
    ];
    let model = BRepModel::new();
    let good = HistData::of(&t).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("h.ros");
    let save = |history: HistData| {
        let payload = RosExportPayload {
            model: &model,
            history: Some(history),
            aipr: None,
        };
        export_brep_to_ros(payload, &at, RosExportOptions::default())
    };
    for (says, spoil) in wrongs {
        let mut history = good.clone();
        spoil(&mut history);
        let e = save(history.clone()).await.err().map(|e| e.to_string());
        assert!(
            e.as_deref().is_some_and(|e| e.contains(says)),
            "saved, {says}: {e:?}"
        );
        assert!(!at.exists(), "a file was left behind, {says}");

        // The same history in a file that some other writer made.
        save(good.clone()).await.unwrap();
        let (header, mut chunks) = taken_apart(&std::fs::read(&at).unwrap());
        std::fs::remove_file(&at).unwrap();
        let (_, data) = chunks
            .iter_mut()
            .find(|(e, _)| e.chunk_type == *b"HIST")
            .unwrap();
        let mut chunk = HistChunk::deserialize(data).unwrap();
        chunk.standing = history.standing;
        *data = chunk.serialize().unwrap();
        let bytes = put_together(header, chunks);
        let e = import_ros_bytes(bytes, None).err().map(|e| e.to_string());
        assert!(
            e.as_deref().is_some_and(|e| e.contains(says)),
            "opened, {says}: {e:?}"
        );
    }
}

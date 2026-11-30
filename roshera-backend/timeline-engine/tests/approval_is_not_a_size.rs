// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The approval and policy record of a document is not a size of its part.
//!
//! api-server records a person's approval of a value change, and every
//! drawing-policy refusal, as events on the document's timeline
//! (`approval.requested` / `.granted` / `.declined` / `.used`,
//! `policy.denied`). Their parameters carry numbers -- the value approved,
//! the facts a refusal was decided on (`redundant_before`, ...). The sizes an
//! edit can change are read from every numeric parameter of the history, so
//! without this rule an approval's `value` was offered as an editable size
//! and probed as the driver of a sheet dimension.

use chrono::Utc;
use serde_json::{json, Value};
use timeline_engine::dimension_drive::editable_parameters;
use timeline_engine::types::{Author, EventId, EventMetadata, Operation, TimelineEvent};
use uuid::Uuid;

fn event(kind: &str, sequence: u64, params: Value) -> TimelineEvent {
    TimelineEvent {
        id: EventId(Uuid::new_v4()),
        sequence_number: sequence,
        timestamp: Utc::now(),
        author: Author::System,
        operation: Operation::Generic {
            command_type: kind.into(),
            parameters: json!({ "params": params, "inputs": [], "outputs": [] }),
        },
        inputs: Default::default(),
        outputs: Default::default(),
        metadata: EventMetadata::default(),
    }
}

#[test]
fn approval_and_policy_events_offer_no_sizes() {
    let history = [
        event(
            "approval.requested",
            0,
            json!({
                "request_id": Uuid::new_v4(),
                "action": "mould",
                "binding": { "kind": "parameter", "branch": "main",
                             "target_event_id": Uuid::new_v4(), "parameter": "radius" },
                "value": 8.0,
                "change": { "from": "3", "to": "8", "unit": null },
            }),
        ),
        event(
            "approval.used",
            1,
            json!({ "request_id": Uuid::new_v4(), "committed": { "radius": 8.0, "depth": 4.0 } }),
        ),
        event(
            "policy.denied",
            2,
            json!({
                "action": "set_sheet",
                "facts": { "redundant_before": 0, "redundant_after": 1, "width": 594.0 },
            }),
        ),
    ];
    let params = editable_parameters(&history);
    assert!(
        params.is_empty(),
        "an approval or a refusal is not a size of the part: {:?}",
        params
            .iter()
            .map(|p| format!("{}.{}", p.command, p.key))
            .collect::<Vec<_>>()
    );
    for kind in [
        "approval.requested",
        "approval.granted",
        "approval.declined",
        "approval.used",
        "policy.denied",
    ] {
        assert!(
            timeline_engine::dimension_drive::is_audit_kind(kind),
            "{kind} is an audit record"
        );
    }
    assert!(!timeline_engine::dimension_drive::is_audit_kind(
        "create_cylinder_3d"
    ));
}

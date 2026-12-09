//! The facts of a sheet, read from the kernel, for the policy and for the
//! caller.
//!
//! A sheet change is judged on the sheet certificate
//! (`geometry_engine::drawing::certify_drawing`, against the drawing's own
//! owner model) and the layout check embedded in it (`verify_drawing`), of the
//! sheet before and of the candidate after. The same readings answer the
//! caller: certificate before -> after, and the dimensions the change newly
//! leaves off the sheet -- so a change that makes the sheet incomplete says
//! so, loudly, instead of "no new layout issues".

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::RwLock;

use geometry_engine::drawing::{
    DimensionOmission, Drawing, DrawingIssueKind, SheetReadbackCertificate,
};
use geometry_engine::primitives::topology_builder::BRepModel;

use super::SheetFacts;
use crate::drawing_mgr::certify_off_lock;
use crate::error_catalog::ApiError;

/// What the kernel says of one sheet: its certificate's two verdicts, the
/// layout check's redundant-dimension count, and the dimensions it leaves out
/// that nobody signed for.
#[derive(Debug, Clone)]
pub struct SheetReading {
    pub sound: bool,
    pub complete: bool,
    pub redundant: i64,
    /// Un-waived omissions: model dimensions no view states that no person
    /// signed for (a suppression awaiting a person is one).
    pub omitted: Vec<DimensionOmission>,
}

/// An omission's identity across two readings: its durable key, else its
/// view, kind and label (the same identity `drawing::hands` gates on).
fn omission_id(o: &DimensionOmission) -> String {
    o.key
        .clone()
        .unwrap_or_else(|| format!("{}|{}|{}", o.view, o.kind, o.label))
}

impl SheetReading {
    /// Read a certificate.
    pub fn of(cert: &SheetReadbackCertificate) -> Self {
        let redundant = cert
            .quality
            .issues
            .iter()
            .filter(|i| i.kind == DrawingIssueKind::RedundantDimension)
            .count();
        SheetReading {
            sound: cert.sound,
            complete: cert.complete,
            redundant: i64::try_from(redundant).unwrap_or(i64::MAX),
            omitted: cert
                .omissions
                .iter()
                .filter(|o| !o.is_waived())
                .cloned()
                .collect(),
        }
    }

    /// Certify `drawing` against `model` (off the async workers) and read it.
    pub async fn certify(
        model: Arc<RwLock<BRepModel>>,
        drawing: &Drawing,
    ) -> Result<(Self, SheetReadbackCertificate), ApiError> {
        let cert = certify_off_lock(model, drawing.clone()).await?;
        Ok((Self::of(&cert), cert))
    }
}

/// The facts of a change from `before` to `after`.
pub fn change_facts(
    before: &SheetReading,
    after: &SheetReading,
    suppresses: bool,
    reason_given: bool,
) -> SheetFacts {
    SheetFacts {
        sound_before: before.sound,
        sound_after: after.sound,
        complete_before: before.complete,
        complete_after: after.complete,
        redundant_before: before.redundant,
        redundant_after: after.redundant,
        suppresses,
        reason_given,
        waiver_given: false,
        // The principal's, set by `authorize_sheet`.
        logged_in: false,
    }
}

/// The dimensions `after` leaves off the sheet that `before` stated.
pub fn newly_unplaced(before: &SheetReading, after: &SheetReading) -> Vec<Value> {
    let was: BTreeSet<String> = before.omitted.iter().map(omission_id).collect();
    after
        .omitted
        .iter()
        .filter(|o| !was.contains(&omission_id(o)))
        .map(|o| {
            json!({
                "key": o.key,
                "view": o.view,
                "kind": o.kind,
                "label": o.label,
                "reason": o.reason.text(),
            })
        })
        .collect()
}

/// What a change did to the sheet's certificate, for the caller: before ->
/// after, the dimensions newly left off, and a note that never says "no new
/// issues" when the sheet stopped being complete or sound.
pub fn feedback(before: &SheetReading, after: &SheetReading) -> Value {
    let unplaced = newly_unplaced(before, after);
    let completeness_lost = before.complete && !after.complete;
    let soundness_lost = before.sound && !after.sound;
    let note = if soundness_lost {
        "THE SHEET IS NO LONGER SOUND: it states something untrue of the part".to_string()
    } else if completeness_lost {
        format!(
            "THE SHEET IS NO LONGER COMPLETE: {} dimension(s) it stated are now left off ({}); \
             fix them or tell the engineer before going on",
            unplaced.len(),
            unplaced
                .iter()
                .filter_map(|u| u["label"].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    } else if !unplaced.is_empty() {
        format!(
            "{} dimension(s) newly left off the sheet: {}",
            unplaced.len(),
            unplaced
                .iter()
                .filter_map(|u| u["label"].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    } else if before.complete != after.complete || before.sound != after.sound {
        "the certificate improved".to_string()
    } else {
        "the certificate is unchanged".to_string()
    };
    json!({
        "certificate_before": { "sound": before.sound, "complete": before.complete },
        "certificate_after": { "sound": after.sound, "complete": after.complete },
        "completeness_lost": completeness_lost,
        "soundness_lost": soundness_lost,
        "newly_unplaced": unplaced,
        "redundant_dimensions": { "before": before.redundant, "after": after.redundant },
        "note": note,
    })
}

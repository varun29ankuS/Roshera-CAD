//! Where every branch of a design stands: the steps its history holds, and
//! how far back it was undone.
//!
//! The events alone do not say it. A step that was undone is still among
//! them, and a step merged from another branch keeps the branch it was made
//! on. A file without this (an older one) is read as it always was: every
//! event applied.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use timeline_engine::{BranchId, BranchState, EventIndex, Timeline, TimelineEvent, TimelineResult};

use super::timeline_chunk::BranchManifest;

/// One branch's history as the design held it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchStanding {
    /// The branch.
    pub branch: BranchId,
    /// The sequence numbers of its history, ascending: its own steps, those
    /// the fork gave it and those merged into it.
    pub history: Vec<EventIndex>,
    /// Where undo left it; absent where every step is applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undone: Option<UndoneTail>,
}

/// The steps of a history after this one are undone and can be redone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoneTail {
    /// The last step applied; `None` where every one is undone.
    pub last_applied: Option<EventIndex>,
}

impl BranchStanding {
    /// `branch` as `timeline` holds it now.
    pub fn of(timeline: &Timeline, branch: BranchId) -> TimelineResult<Self> {
        let events = timeline.get_branch_events(&branch, None, None)?;
        let undone = timeline.applied_head_state(&branch)?;
        Ok(Self {
            branch,
            history: events.iter().map(|e| e.sequence_number).collect(),
            undone: undone.map(|last_applied| UndoneTail { last_applied }),
        })
    }

    /// Whether the step at `sequence` is in the history and applied.
    fn applies(&self, sequence: EventIndex) -> bool {
        let held = self.history.binary_search(&sequence).is_ok();
        held && self
            .undone
            .is_none_or(|u| u.last_applied.is_some_and(|last| sequence <= last))
    }

    /// The steps of the branch's own that are no longer in its history (an
    /// undone tail a later step dropped, which another branch still holds).
    pub fn dropped(&self, events: &[TimelineEvent]) -> Vec<EventIndex> {
        events
            .iter()
            .filter(|e| e.metadata.branch_id == self.branch)
            .map(|e| e.sequence_number)
            .filter(|s| self.history.binary_search(s).is_err())
            .collect()
    }
}

/// The steps the design's main branch holds applied, which is what its model
/// was built by.
pub fn applied_on_main(
    events: &[TimelineEvent],
    standing: &[BranchStanding],
) -> Vec<TimelineEvent> {
    match standing.iter().find(|s| s.branch == BranchId::main()) {
        Some(main) => events
            .iter()
            .filter(|e| main.applies(e.sequence_number))
            .cloned()
            .collect(),
        None => events.to_vec(),
    }
}

/// What merging `source` put into the branch it was merged into: the steps
/// both hold that were made after `source` left it, on another branch than
/// that one. `None` where `source` is not merged or the file does not say.
pub fn merged_steps(
    source: &BranchManifest,
    events: &[TimelineEvent],
    standing: &[BranchStanding],
) -> Option<Vec<EventIndex>> {
    let BranchState::Merged { into, .. } = &source.state else {
        return None;
    };
    let of = |id: BranchId| standing.iter().find(|s| s.branch == id);
    let (from, to) = (of(source.id)?, of(*into)?);
    let made_on: HashMap<EventIndex, BranchId> = events
        .iter()
        .map(|e| (e.sequence_number, e.metadata.branch_id))
        .collect();
    let merged = from.history.iter().copied().filter(|s| {
        to.history.binary_search(s).is_ok()
            && *s > source.fork_point.event_index
            && made_on.get(s).is_some_and(|b| b != into)
    });
    Some(merged.collect())
}

/// Why what a file says of its branches cannot be so.
pub fn check(
    standing: &[BranchStanding],
    branches: &[BranchManifest],
    events: &[TimelineEvent],
) -> Result<(), String> {
    let steps: HashSet<EventIndex> = events.iter().map(|e| e.sequence_number).collect();
    let known: HashSet<BranchId> = branches
        .iter()
        .map(|b| b.id)
        .chain([BranchId::main()])
        .collect();
    let mut seen = HashSet::new();
    for s in standing {
        let name = s.branch;
        if !known.contains(&name) || !seen.insert(name) {
            return Err(format!(
                "the history names branch {name}, which is not in the file or is given twice"
            ));
        }
        if !s.history.windows(2).all(|w| w[0] < w[1]) {
            return Err(format!("the steps of branch {name} are out of order"));
        }
        if let Some(missing) = s.history.iter().find(|q| !steps.contains(q)) {
            return Err(format!(
                "branch {name} holds step {missing}, which is not in the file"
            ));
        }
        let Some(UndoneTail { last_applied }) = s.undone else {
            continue;
        };
        let inside = match last_applied {
            Some(last) => {
                s.history.binary_search(&last).is_ok()
                    && s.history.last().is_some_and(|e| *e > last)
            }
            None => !s.history.is_empty(),
        };
        if !inside {
            return Err(format!(
                "branch {name} is said to be undone to a step it does not hold, or with nothing \
                 undone"
            ));
        }
    }
    Ok(())
}

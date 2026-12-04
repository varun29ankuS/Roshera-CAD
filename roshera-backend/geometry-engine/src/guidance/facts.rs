//! The facts a rule may read: pure data, built by the api-server from the
//! kernel, the sheet, its certificate and the audit log (and by the bench
//! from the kernel alone). Nothing here is computed from what a caller
//! claims; a [`Decision`] is the caller's statement, recorded as one.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::rulebook::{Family, Lifecycle};
use crate::dfm::RuleVerdict;
use crate::drawing::station_graph::StationCompleteness;

/// Who did something: an agent (by the name it declares) or a person (by
/// user id). A person's look satisfies only rules addressed to people.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Actor {
    Agent(String),
    Person(String),
}

impl Actor {
    pub fn is_agent(&self) -> bool {
        matches!(self, Actor::Agent(_))
    }
}

/// What a decision is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionTopic {
    /// What the part does.
    Function,
    /// How it is made: a DFM pack tag (`"cnc_3_axis"`).
    Process,
    /// What it mates with.
    MatingFaces,
    /// A datum and the face it is on.
    Datum,
}

impl DecisionTopic {
    /// The topic as a reader says it.
    pub fn words(self) -> &'static str {
        match self {
            DecisionTopic::Function => "function",
            DecisionTopic::Process => "process",
            DecisionTopic::MatingFaces => "mating faces",
            DecisionTopic::Datum => "datum",
        }
    }
}

/// A stated decision: its value and reason as the caller gave them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub topic: DecisionTopic,
    pub value: serde_json::Value,
    pub reason: String,
    pub by: Actor,
    pub at: String,
}

/// A recorded look at the part: the camera's direction (camera to scene).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Look {
    pub dir: [f64; 3],
    pub by: Actor,
    pub at: String,
}

/// What was recorded of the reading of one part.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    /// Face PIDs (hex; `f<id>` for a face without one) an AGENT has seen.
    pub seen: BTreeSet<String>,
    /// Face PIDs an AGENT has cut with a section.
    pub cut: BTreeSet<String>,
    /// Every look, by anyone.
    pub looks: Vec<Look>,
    /// Every decision, oldest first.
    pub decisions: Vec<Decision>,
}

impl Evidence {
    /// The latest decision on `topic`.
    pub fn latest(&self, topic: DecisionTopic) -> Option<&Decision> {
        self.decisions.iter().rev().find(|d| d.topic == topic)
    }
}

/// One face of the part, as the kernel measures it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaceFact {
    pub id: u32,
    /// The face's persistent id (hex), when it has one.
    pub pid: Option<String>,
    /// `plane`, `cylinder`, `cone`, `sphere`, `torus` or the surface's type.
    pub kind: String,
    /// Area, mm² (from the tessellation).
    pub area: f64,
    /// A plane's outward normal.
    pub normal: Option<[f64; 3]>,
    /// A cylinder's or cone's axis `(point, unit direction)`.
    pub axis: Option<([f64; 3], [f64; 3])>,
    /// A cylinder's radius.
    pub radius: Option<f64>,
    /// Area-weighted centroid of its tessellation.
    pub centroid: [f64; 3],
    /// Its tessellation's box, `[min, max]`.
    pub bbox: [[f64; 3]; 2],
    /// A blend: located by the faces it joins, never a station.
    pub blend: bool,
}

impl FaceFact {
    /// The key evidence uses: the PID, or `f<id>` when there is none.
    pub fn key(&self) -> String {
        self.pid.clone().unwrap_or_else(|| format!("f{}", self.id))
    }
}

/// The DFM pack's reading of the part for the decided process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DfmReading {
    Verdicts(Vec<RuleVerdict>),
    /// The pack could not run, and why.
    Unverifiable(String),
}

/// What the kernel measured of one part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartFacts {
    /// The solid (part id).
    pub solid: u32,
    pub faces: Vec<FaceFact>,
    /// Keys of the faces visible from outside the part: from any of
    /// [`super::part::OUTSIDE_DIRS`].
    pub outside_visible: BTreeSet<String>,
    /// Per outside direction (camera to scene), the keys of the faces it
    /// shows: what the next best look is chosen from without the model.
    pub visible_from: Vec<([f64; 3], BTreeSet<String>)>,
    /// The turned axis when the part's outer boundary is a surface of
    /// revolution about it.
    pub turned_axis: Option<([f64; 3], [f64; 3])>,
    /// Length along `turned_axis` / largest coaxial diameter; `None` when not
    /// turned.
    pub turned_ld: Option<f64>,
    /// FNV-1a over the sorted face keys: the cache key of these facts.
    pub topology_digest: String,
    /// Datum label -> the key of the face it is on.
    pub datums: Vec<(String, Option<String>)>,
    /// `None` until a process is decided.
    pub dfm: Option<DfmReading>,
}

impl PartFacts {
    /// The face with evidence key `key`.
    pub fn face(&self, key: &str) -> Option<&FaceFact> {
        self.faces.iter().find(|f| f.key() == key)
    }
}

/// What the sheet and its certificate state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SheetInputs {
    pub has_sheet: bool,
    /// Datum letters any frame on the sheet references.
    pub datum_refs: BTreeSet<String>,
    /// Each frame's datum letters, in order.
    pub frame_orders: Vec<Vec<String>>,
    pub has_position_tolerance: bool,
    /// The station graph, when the certificate read one.
    pub stations: Option<StationCompleteness>,
    /// The sheet's composition issues (space map and quality check).
    #[serde(default)]
    pub issues: Vec<super::delta::IssueRef>,
    /// What the sheet's certificate says, when there is one.
    #[serde(default)]
    pub certificate: Option<CertificateFacts>,
}

/// One fact of the certificate that is not true of the part (or cannot be
/// confirmed against it).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnsoundFact {
    /// The certificate's reason code (`label_mismatch`, `stale_value`, ...).
    pub code: String,
    /// The verdict (`stale`, `dangling`, `omitted`, `invalid`).
    pub verdict: String,
    /// The fact's label as the sheet inks it.
    pub label: String,
    /// The view it is on.
    pub view: Option<String>,
    pub sheet_value: Option<f64>,
    pub measured: Option<f64>,
    pub unit: String,
    /// The certificate's words on it.
    pub detail: String,
}

/// What a sheet's certificate says, for the rulebook.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CertificateFacts {
    pub sound: bool,
    pub complete: bool,
    /// Every unsound fact; the missing part, when the part is gone.
    pub unsound: Vec<UnsoundFact>,
    /// Model dimensions no view states, not waived.
    pub not_dimensioned: usize,
    /// Those omissions in words, one line per view and kind.
    pub omission_summary: Vec<String>,
    /// Dimensions a named person took off the sheet.
    pub waived: usize,
    /// Each waiver in words: what, where, by whom and why.
    pub waived_detail: Vec<String>,
    /// Facts without durable provenance.
    pub unprovenanced: usize,
}

/// Everything a rule may read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pub part: Option<PartFacts>,
    pub sheet: SheetInputs,
    pub evidence: Evidence,
    /// Phase 1: true only when a person recorded the Process decision.
    pub plan_confirmed: bool,
    /// `None` in phase 1 (the sheet lifecycle is phase 2).
    pub lifecycle: Option<Lifecycle>,
    /// `None` until the customer standard is set (tools item A6).
    pub profile: Option<String>,
}

/// The primary datum: the letter most often first in the sheet's frames
/// (ties to the earlier letter); `"A"` when no frame references a datum
/// (IS 10721 §6.2.3 / ISO 5459: precedence is the frame order).
pub fn primary_datum(s: &SheetInputs) -> String {
    let mut firsts: BTreeMap<&str, usize> = BTreeMap::new();
    for order in &s.frame_orders {
        if let Some(first) = order.first() {
            *firsts.entry(first.as_str()).or_insert(0) += 1;
        }
    }
    let mut best: Option<(&str, usize)> = None;
    for (letter, n) in firsts {
        if best.is_none_or(|(_, m)| n > m) {
            best = Some((letter, n));
        }
    }
    best.map(|(l, _)| l.to_string())
        .unwrap_or_else(|| "A".to_string())
}

/// The part's family: turned when it has a turned axis, prismatic otherwise,
/// any when there is no part.
pub fn family_of(f: &Facts) -> Family {
    match &f.part {
        None => Family::Any,
        Some(p) if p.turned_axis.is_some() => Family::Turned,
        Some(_) => Family::Prismatic,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_primary_datum_is_the_letter_most_often_first_and_a_when_none() {
        let mut s = SheetInputs::default();
        assert_eq!(primary_datum(&s), "A");
        s.frame_orders = vec![
            vec!["D".into(), "A".into(), "B".into()],
            vec!["D".into()],
            vec!["A".into()],
        ];
        assert_eq!(primary_datum(&s), "D");
        s.frame_orders = vec![vec!["C".into()], vec!["B".into()]];
        assert_eq!(primary_datum(&s), "B", "ties go to the earlier letter");
    }
}

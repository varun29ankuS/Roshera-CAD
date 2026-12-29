//! Sheet readback certificate (campaign #55 Slice 2) — the "can't lie" moat
//! extended from the 3D solid and the 2D sketch to the ENGINEERING SHEET.
//!
//! A Roshera drawing is a *projection of model truth*; comprehension is the
//! inverse map. The design rule (spec §3.1): **restore identity by construction
//! at build time; verify by re-measurement at read time; refuse where neither is
//! possible.** Never infer from coordinates, never from pixels. Concretely, an
//! answer to any sheet question is a triple:
//!
//! ```text
//! (sheet fact) + (provenance: model entity by PID / face id) + (live check: re-measured value, verdict)
//! ```
//!
//! with verdict ∈ `consistent | stale | dangling | render_only | unprovenanced`
//! — the sheet-level analogue of GD&T's tri-state `Conformance`
//! (`gdt/verify.rs`). A drawing is a SNAPSHOT; the live check is what makes
//! readback *certified* rather than merely structured: if the model changed
//! after the sheet was built, the certificate says so instead of parroting stale
//! ink.
//!
//! ## Re-measurement doctrine (analytic, never the mesh)
//!
//! Every live check re-reads the referenced entity NOW from analytic surfaces —
//! `readable::extract_dimensions` (which reads off analytic surfaces / exact
//! curves, never the tessellation) and PID resolution against the live topology
//! store. The display/export tessellation is NEVER consulted, exactly as
//! `gdt::verify`.
//!
//! ## Honesty contract (gate-enforced by the mutation-proof tests)
//!
//! A certificate that stays green when the model is mutated under it is FAKE.
//! The tests re-measure a bore that moved (→ `stale`) and a datum face that was
//! consumed (→ `dangling`); a `consistent` fact's live value must match the
//! built sheet value within its own oracle: a tenth of the band it prints (or
//! of the general tolerance at that size), and never more than half a unit in
//! its printed last place. No numeric answer is ever presented without either a passing live
//! check or an explicit non-`consistent` verdict.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::primitives::persistent_id::PersistentId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::readable::{DatumDescriptor, DimensionRecord};

use super::hole_table::{HoleSite, UNKNOWN_DEPTH_LABEL};
use super::section_comprehension::{
    section_cut_through, SectionCutKind, SectionCutThrough, SheetSectionCuts,
};
use super::types::{Drawing, ViewSource};
use super::verify::{verify_drawing, DrawingQualityReport};

/// The flat consistency oracle, in kernel millimetres: what a re-measurement
/// is held to when its fact prints neither a band nor a number to read one
/// from, and the bound the recognised callouts (bolt circle, hole stack,
/// hole pattern) and the section's bores are still re-measured against.
/// Dimensions and hole-table rows are held to their OWN oracle (D1b,
/// `value_oracle`): a tenth of the printed band -- or of the general
/// tolerance at that size -- and never more than half a unit in the printed
/// last place. A flat 0.1 mm was coarser than an Ø10 H7's whole band.
pub const CERT_DIM_ORACLE_MM: f64 = 0.1;

/// The sheet-level verdict on one readable fact — the analogue of GD&T's
/// tri-state `Conformance` honesty, widened for the snapshot/provenance axes a
/// drawing adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SheetVerdict {
    /// The stored sheet value matches the live re-measurement within the
    /// fact's oracle (its printed band and places; [`CERT_DIM_ORACLE_MM`]
    /// where it prints neither), any tolerance it prints holds the part, and
    /// the provenance resolves. The fact is TRUE of the current model.
    Consistent,
    /// The referenced entity is still live but the sheet's claim about it no
    /// longer holds — the ink is stale relative to the current model. Carries
    /// both numbers so a reader sees the drift, and those numbers always
    /// describe the fact's OWN quantity (the one its `value` / `unit` / `label`
    /// name). A fact can be stale for a claim that quantity does not carry — a
    /// hole row whose diameter still matches but whose depth does not — and
    /// then the verdict alone discloses it, with [`LiveCheck::detail`] naming
    /// which claim in words. The numbers are never repurposed to a different
    /// quantity mid-fact.
    ///
    /// Read `stale` as **"this sheet cannot be confirmed against the model"**,
    /// not "this sheet is wrong". Both reach it: a bore genuinely re-drilled
    /// (the ink IS wrong) and a pre-Task-17 row claiming THRU with no recorded
    /// depth (the bore may well be through — nothing on the sheet can prove
    /// it). The kernel refuses to certify either, and refuses equally to
    /// guess which one it is looking at.
    Stale,
    /// The provenance no longer resolves: the PID does not map to a face
    /// (consumed by a boolean, or the model was cleared). Same semantics as
    /// `DatumResolution::Dangling`.
    Dangling,
    /// The target is INK with no model referent — a shaded raster, a hatch
    /// texture, a free-form title-block cell. Readback refuses to answer a
    /// numeric question here rather than fabricate one.
    RenderOnly,
    /// The fact carries no durable provenance: a pre-#55 sheet, or an entity
    /// whose feature op does not yet mint PID lineage. Rebuild the sheet to
    /// upgrade — never a fabricated identity.
    Unprovenanced,
    /// The MODEL carries this feature and the SHEET does not. The inverse of
    /// every other verdict: those judge ink against the model, this judges the
    /// model against the ink. A drawing that silently drops a bore is not a
    /// faithful snapshot, so an omission makes the sheet unsound.
    Omitted,
    /// The model has this DIMENSION and no view of the sheet states it: the
    /// automatic selection thinned it, the layout did not draw it, or it is
    /// simply not there ([`super::completeness`]). Everything the sheet does
    /// show can still be true, so this does not make the sheet unsound; it
    /// makes it NOT COMPLETE ([`SheetReadbackCertificate::complete`]).
    NotDimensioned,
    /// A dimension the model has, taken off the sheet by a named person
    /// ([`super::dimension_edit::Waiver`]). Listed, with the name; the sheet
    /// stays complete because the gap is signed for.
    Waived,
    /// The sheet inks the model faithfully, but what it states cannot be
    /// inspected: a feature control frame on datum B's own feature that
    /// references B locates the datum feature relative to itself (ASME
    /// Y14.5-2018 7.11, ISO 5459). Live edits refuse such a frame; history
    /// recorded before that rule can still hold one, and the sheet must not
    /// certify it. Makes the sheet unsound; [`LiveCheck::detail`] says why.
    Invalid,
}

impl SheetVerdict {
    /// Human/agent-facing lower-case name (for compact readback lines).
    pub fn label(self) -> &'static str {
        match self {
            SheetVerdict::Consistent => "consistent",
            SheetVerdict::Stale => "stale",
            SheetVerdict::Dangling => "dangling",
            SheetVerdict::RenderOnly => "render_only",
            SheetVerdict::Unprovenanced => "unprovenanced",
            SheetVerdict::Omitted => "omitted",
            SheetVerdict::NotDimensioned => "not_dimensioned",
            SheetVerdict::Waived => "waived",
            SheetVerdict::Invalid => "invalid",
        }
    }
}

/// What kind of sheet element a [`SheetFact`] certifies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SheetFactKind {
    /// A dimension callout (diameter / length / extent / position / angle).
    Dimension,
    /// A hole-table row.
    Hole,
    /// A round-part bolt-circle callout (`4× Ø11 THRU EQ SP` on `Ø60 PCD`):
    /// count, hole size, depth, pitch circle and spacing, re-measured.
    BoltCircle,
    /// A recognised hole stack (`Ø6.60 THRU ⌴ Ø11.00 ↧ 6.80`): THRU / blind,
    /// drill Ø, depth, counterbore / countersink sizes and angles, axis and
    /// entry position, re-recognised and re-measured on the live model.
    HoleStack,
    /// A linear / rectangular hole-pattern callout (`4× Ø6.60 THRU`): every
    /// member still the stated hole, at its first-member + pitch position.
    HolePattern,
    /// A GD&T feature control frame block.
    Fcf,
    /// A GD&T datum feature symbol.
    DatumSymbol,
    /// A section's cutting plane.
    Section,
    /// A view someone chose whose face is no longer on the part.
    AuthoredView,
    /// The location scheme a sheet was given and could not be drawn with.
    LocationScheme,
    /// A sheet note: units and general tolerance, checked; a written one, not.
    Note,
    /// One ordinate of a freeform outline's table (an aerofoil's upper or
    /// lower surface at a station, or its chord), re-measured on the live
    /// solid ([`super::profile_table`]).
    ProfileOrdinate,
    /// Ink with no model referent (raster pictorial, hatch texture).
    RenderOnly,
    /// NOT a sheet element: a live model feature the sheet has no counterpart
    /// for. Emitted by the live-side walk in [`certify_drawing`] so a reader is
    /// told what the drawing leaves out, not only whether what it shows is true.
    Omitted,
}

/// The live re-measurement attached to a [`SheetFact`].
///
/// Not `Copy`: [`Self::detail`] owns a `String`. Every consumer reads the
/// scalar fields, so this costs nothing at the call sites.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveCheck {
    /// The value the kernel measured NOW from the referenced entity, in the
    /// fact's unit. `None` for non-numeric facts (FCF/datum/section) and for
    /// facts whose provenance did not resolve.
    pub measured: Option<f64>,
    /// `|measured − sheet_value|` when both are present; `None` otherwise.
    pub deviation: Option<f64>,
    /// The verdict.
    pub verdict: SheetVerdict,
    /// WHICH claim the verdict is about, named, when `value` / `measured`
    /// cannot say so on their own.
    ///
    /// A sheet element can ink more than one claim — a hole row carries a
    /// diameter AND a depth — while a fact has exactly one numeric slot, which
    /// belongs to the quantity its `value` / `unit` / `label` name. So a row
    /// stale on its DEPTH reports `{value: 10.0, measured: 10.0, deviation:
    /// 0.0, verdict: stale}`, which is correct in every field and still leaves
    /// a reader asking "stale how? the diameter matches." This field answers
    /// that in words — `"depth: sheet THRU, live unmeasured"` — instead of
    /// forcing the numbers to carry a quantity they are not about.
    ///
    /// `None` when the verdict is already fully explained by the numbers (an
    /// ordinary diameter drift) or carries no numbers at all. `serde(default)`
    /// keeps pre-Task-17 certificates deserializing.
    #[serde(default)]
    pub detail: Option<String>,
    /// WHY an unsound verdict was given, as a code a program reads (the
    /// guidance rulebook's `cert.sound` grades by it): written where the
    /// verdict is decided, beside [`Self::detail`], never parsed out of the
    /// prose. `None` on a fact that is not unsound. `serde(default)` keeps
    /// older certificates deserializing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<ReasonCode>,
}

/// Why a fact is unsound (or cannot be confirmed): the reason code of a
/// [`LiveCheck`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    /// The number the sheet prints is not the value the dimension carries.
    LabelMismatch,
    /// The part changed under the ink: the re-measured value differs.
    StaleValue,
    /// The model's tolerance was edited after the sheet was built.
    StaleTolerance,
    /// The ink claims something nothing recorded can confirm (a depth with no
    /// recorded depth behind it).
    StaleUnconfirmed,
    /// A fit class the kernel's tables do not resolve, inked without limits.
    FitUnresolved,
    /// A counted callout's members are no longer all equal to it.
    CountMismatch,
    /// The fact's persistent id no longer resolves.
    Dangling,
    /// A bore on the part with no row or callout.
    Omitted,
    /// A frame locating a datum feature relative to itself.
    Invalid,
    /// The drawn part is not in the model.
    PartMissing,
    /// An added dimension's features no longer define its measurement.
    NoLongerMeasurable,
    /// An owed length's station moved off the face it was owed to.
    StationMoved,
    /// A recognised callout (bolt circle, hole stack, hole pattern) no longer
    /// reads as the sheet inks it.
    FeatureChanged,
    /// The section plane no longer cuts what the sheet shows it cutting.
    SectionChanged,
    /// The section the part's internal features owe the sheet could not be
    /// drawn: the plane cut through the part failed, or what stands in front
    /// of an edge beyond the cut was undecided ([`LiveCheck::detail`] says
    /// which).
    SectionUndecided,
    /// The sheet's unit is not the document's.
    UnitMismatch,
    /// A feature control frame the model no longer carries as inked.
    StaleFrame,
    /// A datum symbol whose datum is gone or designated elsewhere.
    StaleDatum,
    /// The part's size lies outside the limits the sheet prints for it:
    /// the ink states a tolerance the part does not meet
    /// ([`SheetFact::tolerance_check`] carries the nominal, the limits and
    /// the measured size).
    OutOfTolerance,
}

impl ReasonCode {
    /// The code a verdict is its own reason for: dangling (a lost id, or the
    /// whole part gone), omitted and invalid. A STALE verdict has no code of
    /// its own: every site that decides one names why, beside its detail.
    fn of_verdict(verdict: SheetVerdict, part_missing: bool) -> Option<ReasonCode> {
        match verdict {
            SheetVerdict::Dangling if part_missing => Some(ReasonCode::PartMissing),
            SheetVerdict::Dangling => Some(ReasonCode::Dangling),
            SheetVerdict::Omitted => Some(ReasonCode::Omitted),
            SheetVerdict::Invalid => Some(ReasonCode::Invalid),
            SheetVerdict::Stale
            | SheetVerdict::Consistent
            | SheetVerdict::RenderOnly
            | SheetVerdict::Unprovenanced
            | SheetVerdict::NotDimensioned
            | SheetVerdict::Waived => None,
        }
    }

    /// The code as the wire spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            ReasonCode::LabelMismatch => "label_mismatch",
            ReasonCode::StaleValue => "stale_value",
            ReasonCode::StaleTolerance => "stale_tolerance",
            ReasonCode::StaleUnconfirmed => "stale_unconfirmed",
            ReasonCode::FitUnresolved => "fit_unresolved",
            ReasonCode::CountMismatch => "count_mismatch",
            ReasonCode::Dangling => "dangling",
            ReasonCode::Omitted => "omitted",
            ReasonCode::Invalid => "invalid",
            ReasonCode::PartMissing => "part_missing",
            ReasonCode::NoLongerMeasurable => "no_longer_measurable",
            ReasonCode::StationMoved => "station_moved",
            ReasonCode::FeatureChanged => "feature_changed",
            ReasonCode::SectionChanged => "section_changed",
            ReasonCode::SectionUndecided => "section_undecided",
            ReasonCode::UnitMismatch => "unit_mismatch",
            ReasonCode::StaleFrame => "stale_frame",
            ReasonCode::StaleDatum => "stale_datum",
            ReasonCode::OutOfTolerance => "out_of_tolerance",
        }
    }
}

/// One certified readable fact on the sheet: the stored value + its provenance +
/// a live re-measurement with a verdict.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetFact {
    /// Which kind of sheet element this fact is.
    pub kind: SheetFactKind,
    /// Index into `Drawing::views` of the owning view, when the fact belongs to
    /// a specific view. `None` for sheet-scoped facts (notes, section).
    pub owner_view: Option<usize>,
    /// The human label as inked on the sheet.
    pub label: String,
    /// The stored sheet value, in `unit`. `None` for non-numeric facts.
    pub value: Option<f64>,
    /// The unit of `value` / `live.measured` (e.g. `"mm"`, `"deg"`). Empty for
    /// non-numeric facts.
    pub unit: String,
    /// Hex-encoded `PersistentId` provenance, when the fact carries one.
    pub pid: Option<String>,
    /// B-Rep face ids the fact spans, when known.
    pub face_ids: Vec<u32>,
    /// Reference datum, when the fact carries one (position dims, hole rows).
    pub datum: Option<DatumDescriptor>,
    /// Bound GD&T dimensional tolerance (campaign #55 Slice 4), when this fact's
    /// feature carries one — the join that makes "the toleranced diameter" a
    /// certified answer. `None` for an untoleranced fact (readback falls back to
    /// the sheet's general tolerance, explicitly labelled). `#[serde(default)]`
    /// keeps Slice-2 certificates deserializing.
    #[serde(default)]
    pub tolerance: Option<super::types::ToleranceRef>,
    /// The printed tolerance checked against the live part (D1a): the
    /// feature's size measured on its analytic surface and compared with the
    /// limits. `None` when the fact prints no tolerance band (an untoleranced
    /// dimension, a basic or reference one). A size the check cannot measure
    /// yet reads `not_verified`, never a pass. `serde(default)` keeps older
    /// certificates deserializing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance_check: Option<ToleranceCheck>,
    /// The live re-measurement + verdict.
    pub live: LiveCheck,
}

/// How a printed tolerance compares with the live part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToleranceStatus {
    /// Measured, and inside the limits.
    InSpec,
    /// Measured, and outside the limits: the fact is unsound
    /// ([`ReasonCode::OutOfTolerance`]).
    OutOfTolerance,
    /// The check cannot measure this size (yet), or the tolerance resolves
    /// to no limits. Listed and counted, never read as a pass.
    NotVerified,
}

/// One printed tolerance checked against the live part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToleranceCheck {
    /// The verdict.
    pub status: ToleranceStatus,
    /// What was measured: `"diameter"`, `"radius"` or `"width"`; empty when
    /// nothing was.
    pub measure: String,
    /// The nominal the limits are stated about, in `unit`.
    pub nominal: f64,
    /// The `[lower, upper]` limits checked, in `unit`. `None` when the
    /// tolerance resolves to none (an ISO 286 class outside the tables).
    pub limits: Option<[f64; 2]>,
    /// The size measured on the live part, in `unit`. `None` when not
    /// measured.
    pub measured: Option<f64>,
    /// `"mm"` (a size) or `"deg"` (an angle).
    pub unit: String,
    /// Where the limits come from and what was found, in words.
    pub detail: String,
}

/// How many printed tolerances the certificate checked, by outcome.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToleranceTally {
    pub in_spec: usize,
    pub out_of_tolerance: usize,
    pub not_verified: usize,
}

impl ToleranceTally {
    fn tally(facts: &[SheetFact]) -> Self {
        let mut t = Self::default();
        for c in facts.iter().filter_map(|f| f.tolerance_check.as_ref()) {
            match c.status {
                ToleranceStatus::InSpec => t.in_spec += 1,
                ToleranceStatus::OutOfTolerance => t.out_of_tolerance += 1,
                ToleranceStatus::NotVerified => t.not_verified += 1,
            }
        }
        t
    }
}

/// Per-verdict fact tallies over a certificate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerdictCounts {
    pub consistent: usize,
    pub stale: usize,
    pub dangling: usize,
    pub render_only: usize,
    pub unprovenanced: usize,
    /// Live model features the sheet has no counterpart for.
    /// `serde(default)` keeps pre-Task-17 certificates deserializing.
    #[serde(default)]
    pub omitted: usize,
    /// Model dimensions no view states (not waived).
    #[serde(default)]
    pub not_dimensioned: usize,
    /// Model dimensions a named person took off the sheet.
    #[serde(default)]
    pub waived: usize,
    /// Facts the sheet states that cannot be inspected (a frame locating a
    /// datum feature relative to itself). `serde(default)`: older
    /// certificates had none to count.
    #[serde(default)]
    pub invalid: usize,
}

impl VerdictCounts {
    fn tally(facts: &[SheetFact]) -> Self {
        let mut c = Self::default();
        for f in facts {
            match f.live.verdict {
                SheetVerdict::Consistent => c.consistent += 1,
                SheetVerdict::Stale => c.stale += 1,
                SheetVerdict::Dangling => c.dangling += 1,
                SheetVerdict::RenderOnly => c.render_only += 1,
                SheetVerdict::Unprovenanced => c.unprovenanced += 1,
                SheetVerdict::Omitted => c.omitted += 1,
                SheetVerdict::NotDimensioned => c.not_dimensioned += 1,
                SheetVerdict::Waived => c.waived += 1,
                SheetVerdict::Invalid => c.invalid += 1,
            }
        }
        c
    }
}

/// The kernel's self-certified, can't-lie verdict on a drawing SHEET.
///
/// One call answers both "is the sheet READABLE?" (the embedded layout
/// [`DrawingQualityReport`]) and "is the sheet TRUE?" (the per-fact live
/// checks + `sound`).
///
/// (`DrawingQualityReport` is not `PartialEq`, so neither is this — compare the
/// `facts` / `counts` / `sound` fields directly when equality is needed.)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetReadbackCertificate {
    /// Every readable fact on the sheet, with provenance + live check.
    pub facts: Vec<SheetFact>,
    /// Per-verdict tallies.
    pub counts: VerdictCounts,
    /// True when NO fact is `stale`, `dangling` or `omitted` — the sheet is a
    /// faithful snapshot of the current model in BOTH directions.
    ///
    /// Precisely, `sound` asserts all three of:
    /// - every value the sheet inks still re-measures to what it says (no
    ///   `stale`);
    /// - every entity the sheet names still resolves in the live model (no
    ///   `dangling`);
    /// - every bore the live model carries has a counterpart on the sheet (no
    ///   `omitted`);
    /// - nothing the sheet states is uninspectable (no `invalid` -- a frame
    ///   locating a datum feature relative to itself).
    ///
    /// The third clause is what makes this a two-way claim. Until Task 17 the
    /// certificate walked only the sheet's own collections, so it could say
    /// "everything drawn here is true" and mean it, while the part had a hole
    /// the drawing never mentioned — a sound-looking sheet that would be
    /// machined wrong. Auditing only what is already inked cannot detect an
    /// omission; the live-side walk in [`certify_drawing`] is what does.
    ///
    /// `render_only` / `unprovenanced` facts still do not make a sheet unsound:
    /// they are honest absences, not lies.
    pub sound: bool,
    /// True when the sheet leaves nothing out unsigned: no bore without a
    /// row or callout (`omitted`) and no model dimension that no view states
    /// (`not_dimensioned`). A dimension a named person suppressed (`waived`)
    /// does not break it -- it is listed in [`Self::omissions`] with the name.
    ///
    /// `sound` says what the sheet shows is true; `complete` says it shows
    /// everything. A sheet can be sound and not complete: the automatic
    /// sheet may find no room for a dimension, or a person may take one off
    /// the stored sheet, and every dimension so left out is counted here.
    /// `serde(default)` reads an older certificate as not complete.
    #[serde(default)]
    pub complete: bool,
    /// Every model dimension no view of the sheet states, waived or not,
    /// with the view it would read in, the reason and the waiver.
    #[serde(default)]
    pub omissions: Vec<super::completeness::DimensionOmission>,
    /// The un-waived omissions in words, one line per view and kind:
    /// `"3 angles not dimensioned on FRONT"`.
    #[serde(default)]
    pub omission_summary: Vec<String>,
    /// The layout-quality report (the existing 2D perception oracle), embedded
    /// so one certificate covers readability + truth.
    pub quality: DrawingQualityReport,
    /// What each section of the sheet cuts through, derived live against the
    /// model: what its plane passes through (bores with their tags, outer
    /// walls, interior webs) in reading order. Empty when the sheet carries no
    /// section.
    #[serde(default)]
    pub section_cuts: Vec<SheetSectionCuts>,
    /// Set when the solid the sheet was drawn from is not in the model at
    /// all, saying so in words. Every fact then reads `dangling` (honestly),
    /// but the one thing a reader must know is that the PART is gone -- no
    /// dimension can be fixed on the sheet; the part must be rebuilt or its
    /// document reopened. `None` when the part is present (2026-11-19).
    #[serde(default)]
    pub missing_part: Option<String>,
    /// The station graph ([`super::station_graph`], spec step 1): per
    /// principal axis, which of the part's planes and feature axes the sheet
    /// locates from the origin and which it does not, the dimensions that
    /// state something twice, and the faces no axis station can locate --
    /// completeness against the PART, where `complete` is completeness
    /// against our own dimension table. Read-only: `complete` does not
    /// consult it yet. `None` when the drawn solid is not in the model.
    /// `serde(default)` keeps older certificates deserializing.
    #[serde(default)]
    pub station_completeness: Option<super::station_graph::StationCompleteness>,
    /// Every feature placed exactly once, or which are still free and which are
    /// said twice, by name and axis: read back from the finished sheet.
    /// `None` when there is no part to read it on.
    #[serde(default)]
    pub locations: Option<super::location_scheme::SheetPlaces>,
    /// The printed tolerances checked against the live part, by outcome:
    /// `not_verified` counts the ones the check could not measure, so a
    /// reader sees how much of "sound" stands on a measured tolerance.
    /// `serde(default)` keeps older certificates deserializing.
    #[serde(default)]
    pub tolerance_checks: ToleranceTally,
}

impl SheetReadbackCertificate {
    /// Facts whose verdict is `stale`, `dangling`, `omitted` or `invalid` —
    /// the ones a reader must not trust the sheet on. Exactly the set `sound`
    /// is the emptiness of, so the two can never disagree.
    pub fn unsound_facts(&self) -> impl Iterator<Item = &SheetFact> {
        self.facts.iter().filter(|f| {
            matches!(
                f.live.verdict,
                SheetVerdict::Stale
                    | SheetVerdict::Dangling
                    | SheetVerdict::Omitted
                    | SheetVerdict::Invalid
            )
        })
    }
}

/// Parse a hex-encoded `PersistentId` (`{:032x}`) back into a [`PersistentId`].
/// Returns `None` for malformed input — never a fabricated id.
fn parse_pid(hex: &str) -> Option<PersistentId> {
    u128::from_str_radix(hex.trim(), 16).ok().map(PersistentId)
}

/// Live-check a dimension against the freshly re-measured analytic table,
/// keyed by durable PID.
fn dimension_live_check(
    pid: &Option<String>,
    sheet_value: f64,
    live_by_pid: &HashMap<String, f64>,
    oracle: f64,
) -> LiveCheck {
    match pid {
        None => LiveCheck {
            code: None,
            measured: None,
            deviation: None,
            verdict: SheetVerdict::Unprovenanced,
            detail: None,
        },
        Some(p) => match live_by_pid.get(p) {
            None => LiveCheck {
                code: None,
                measured: None,
                deviation: None,
                verdict: SheetVerdict::Dangling,
                detail: None,
            },
            Some(&live) => {
                let dev = (live - sheet_value).abs();
                let verdict = if dev <= oracle {
                    SheetVerdict::Consistent
                } else {
                    SheetVerdict::Stale
                };
                LiveCheck {
                    code: (verdict == SheetVerdict::Stale).then_some(ReasonCode::StaleValue),
                    measured: Some(live),
                    deviation: Some(dev),
                    verdict,
                    detail: None,
                }
            }
        },
    }
}

/// Live-check a dimension the station graph owed the table
/// ([`super::station_graph::owed_dimensions`]): the distance between its
/// faces' stations along its axis, re-measured on the live model. Not by pid
/// against the drafting table -- that table does not state it.
fn owed_live_check(
    model: &BRepModel,
    solid_id: Option<SolidId>,
    dim: &super::dimensioning::Dimension2d,
    oracle: f64,
) -> LiveCheck {
    use super::station_graph::{remeasure_owed, StationRemeasure};
    let refuse = |verdict: SheetVerdict, detail: String| LiveCheck {
        code: (verdict == SheetVerdict::Stale).then_some(ReasonCode::StationMoved),
        measured: None,
        deviation: None,
        verdict,
        detail: Some(detail),
    };
    let Some(solid) = solid_id else {
        return refuse(
            SheetVerdict::Dangling,
            "the sheet draws no part".to_string(),
        );
    };
    match remeasure_owed(model, solid, &dim.entities, dim.dir3) {
        Ok(measured) => {
            let dev = (measured - dim.value).abs();
            LiveCheck {
                code: (dev > oracle).then_some(ReasonCode::StaleValue),
                measured: Some(measured),
                deviation: Some(dev),
                verdict: if dev <= oracle {
                    SheetVerdict::Consistent
                } else {
                    SheetVerdict::Stale
                },
                detail: None,
            }
        }
        Err(StationRemeasure::Dangling(why)) => refuse(SheetVerdict::Dangling, why),
        Err(StationRemeasure::Moved(why)) => refuse(SheetVerdict::Stale, why),
    }
}

/// Live-check a dimension ADDED to the sheet ([`super::added_dimension`]):
/// its record re-measured on the live model -- the faces it names resolved by
/// their persistent ids, the measurement made again. `Dangling` when a face
/// (or the view) is gone, `Stale` when the value moved or the features no
/// longer define the measurement; a callout is also stale when what it reads
/// changed (a hole's depth, a pattern's count).
fn added_live_check(
    model: &BRepModel,
    solid_id: Option<SolidId>,
    drawing: &Drawing,
    added: &super::added_dimension::AddedDimension,
    dim: &super::dimensioning::Dimension2d,
    oracle: f64,
) -> LiveCheck {
    use super::added_dimension::{is_gone, live_measure, LiveMeasure};
    match live_measure(model, solid_id, drawing, added) {
        LiveMeasure::Measured { value, label } => {
            let dev = (value - dim.value).abs();
            let callout = matches!(dim.kind.as_str(), "hole_callout" | "pcd" | "chamfer");
            let reads_otherwise = callout && label != dim.label;
            LiveCheck {
                code: if dev > oracle {
                    Some(ReasonCode::StaleValue)
                } else if reads_otherwise {
                    Some(ReasonCode::LabelMismatch)
                } else {
                    None
                },
                measured: Some(value),
                deviation: Some(dev),
                verdict: if dev <= oracle && !reads_otherwise {
                    SheetVerdict::Consistent
                } else {
                    SheetVerdict::Stale
                },
                detail: reads_otherwise.then(|| {
                    format!(
                        "the callout reads '{label}' on the part now, the sheet '{}'",
                        dim.label
                    )
                }),
            }
        }
        LiveMeasure::Refused(r) => LiveCheck {
            code: (!is_gone(&r)).then_some(ReasonCode::NoLongerMeasurable),
            measured: None,
            deviation: None,
            verdict: if is_gone(&r) {
                SheetVerdict::Dangling
            } else {
                SheetVerdict::Stale
            },
            detail: Some(r.message),
        },
    }
}

/// A head that states equal features with its count, counted on the sheet
/// (`counted` on its edit): every member must still be on the sheet, still
/// re-measure (its own check) and still equal the head. Anything else makes
/// the head's fact stale, naming the member.
fn explicit_count_check(
    drawing: &Drawing,
    head: &super::dimensioning::Dimension2d,
    edit: Option<&super::dimension_edit::DimensionEdit>,
    value_check: &dyn Fn(&super::dimensioning::Dimension2d) -> LiveCheck,
    oracle: f64,
    live: &mut LiveCheck,
) {
    let Some(edit) = edit else {
        return;
    };
    let mut findings: Vec<String> = Vec::new();
    // A suppressed member has left the count (a waived omission of its own).
    for key in edit
        .counted
        .iter()
        .filter(|k| super::added_dimension::not_suppressed(&drawing.dimension_edits, k))
    {
        let member = drawing
            .views
            .iter()
            .flat_map(|v| v.dimensions.iter())
            .find(|d| d.key.as_deref() == Some(key.as_str()));
        match member {
            None => findings.push(format!(
                "count: a counted feature ({}) is no longer on the sheet",
                key.get(..8).unwrap_or(key)
            )),
            Some(m) => {
                let check = value_check(m);
                if check.verdict != SheetVerdict::Consistent {
                    findings.push(format!(
                        "count: counted feature {} is {}",
                        m.id,
                        check.verdict.label()
                    ));
                } else if m.kind != head.kind
                    || (m.value - head.value).abs() > oracle.max(COUNT_GROUPING_MM)
                {
                    findings.push(format!(
                        "count: counted feature {} ({}) is not equal to {}",
                        m.id, m.label, head.label
                    ));
                }
            }
        }
    }
    if findings.is_empty() {
        return;
    }
    if matches!(
        live.verdict,
        SheetVerdict::Consistent | SheetVerdict::Unprovenanced
    ) {
        live.verdict = SheetVerdict::Stale;
        live.code = Some(ReasonCode::CountMismatch);
    }
    let finding = findings.join("; ");
    live.detail = Some(match live.detail.take() {
        Some(d) => format!("{d}; {finding}"),
        None => finding,
    });
}

/// Live-check a CHAIN location ([`super::dimensioning::Dimension2d::chain_from`]):
/// the distance from the `anchor` feature's location to this one's (`pid`),
/// both re-measured on the live model. The two records must locate their
/// features from ONE datum origin along ONE axis -- only then is the
/// difference of their offsets a distance between the features -- and a
/// chain that does not is `Invalid`, never consistent. Each offset is signed
/// by its record's direction along the shared axis.
fn chain_live_check(
    pid: &Option<String>,
    anchor: &str,
    sheet_value: f64,
    live: &HashMap<&str, &DimensionRecord>,
    oracle: f64,
) -> LiveCheck {
    let refuse = |verdict: SheetVerdict, detail: Option<String>| LiveCheck {
        code: None,
        measured: None,
        deviation: None,
        verdict,
        detail,
    };
    let Some(pid) = pid else {
        return refuse(SheetVerdict::Unprovenanced, None);
    };
    let (Some(far), Some(near)) = (live.get(pid.as_str()), live.get(anchor)) else {
        return refuse(SheetVerdict::Dangling, None);
    };
    let unit = |v: [f64; 3]| {
        let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        (n > 1e-12).then(|| [v[0] / n, v[1] / n, v[2] / n])
    };
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let same_datum = match (&far.datum, &near.datum) {
        (Some(a), Some(b)) => (0..3).all(|i| (a.origin[i] - b.origin[i]).abs() <= 1e-6),
        _ => false,
    };
    let axis = unit(far.direction)
        .zip(unit(near.direction))
        .filter(|(a, b)| {
            far.kind == "position" && near.kind == "position" && dot(*a, *b).abs() >= 1.0 - 1e-9
        });
    let Some((axis, near_dir)) = axis.filter(|_| same_datum) else {
        return refuse(
            SheetVerdict::Invalid,
            Some(
                "a chain joins two locations from one datum along one axis; \
                 these two are not"
                    .to_string(),
            ),
        );
    };
    // Both offsets along `axis`, from the shared datum origin.
    let measured = (far.value - near.value * dot(near_dir, axis)).abs();
    let dev = (measured - sheet_value).abs();
    LiveCheck {
        code: (dev > oracle).then_some(ReasonCode::StaleValue),
        measured: Some(measured),
        deviation: Some(dev),
        verdict: if dev <= oracle {
            SheetVerdict::Consistent
        } else {
            SheetVerdict::Stale
        },
        detail: None,
    }
}

/// Live-check a hole-table row by re-measuring its bore faces against the
/// analytic table (holes carry face ids, not a PID).
///
/// A hole row inks TWO claims — a diameter and a depth — and both are
/// re-measured here. Checking only the diameter certified half a row and left
/// the DEPTH column, the one a machinist drills to, unaudited.
///
/// `measured` / `deviation` on the returned check always describe the DIAMETER —
/// the quantity this fact's `value`, `unit` and `label` are about. A row stale
/// on its depth alone says so through the verdict; putting a depth in those
/// slots would read as a re-drilled diameter and would break
/// [`LiveCheck::deviation`]'s own `|measured - sheet_value|` contract.
///
/// A depth-driven `stale` names its finding in [`LiveCheck::detail`]
/// (`"depth: sheet THRU, live unmeasured"`), because the numbers alone would
/// read as a fully consistent row.
///
/// The depth rules, in order:
/// - the row records a depth (`depth_mm`) and the model measures a different
///   one → `stale`;
/// - the row records a depth and the model measures NONE → `stale`: the ink
///   asserts a length the kernel can no longer establish;
/// - the row records no depth but its LABEL claims one → `stale`. This is the
///   pre-Task-17 sheet, whether the label reads `THRU` (the old "fallback for
///   degenerate depth") or `↧ 6.00`: a claim standing on no measurement at
///   all. The predicate is the label rather than `is_through` precisely so the
///   blind case is covered too — keying on the flag certified exactly the row
///   whose ink asserts a number the struct cannot prove. Rebuilding the sheet
///   upgrades it; nothing here fabricates the missing number;
/// - the row records no depth and its label is [`UNKNOWN_DEPTH_LABEL`] →
///   the depth is silent, so there is nothing to contradict. An honest absence
///   is not a defect.
fn hole_live_check(
    site: &HoleSite,
    live_dims: &[DimensionRecord],
    oracle: f64,
    depth_oracle: f64,
) -> LiveCheck {
    let face_entities: &[u32] = &site.face_entities;
    let sheet_dia = site.diameter_mm;
    if face_entities.is_empty() {
        return LiveCheck {
            code: None,
            measured: None,
            deviation: None,
            verdict: SheetVerdict::Unprovenanced,
            detail: None,
        };
    }
    let live = live_dims
        .iter()
        .find(|d| d.kind == "diameter" && d.entities.iter().any(|e| face_entities.contains(e)))
        .map(|d| d.value);
    match live {
        None => LiveCheck {
            code: None,
            measured: None,
            deviation: None,
            verdict: SheetVerdict::Dangling,
            detail: None,
        },
        Some(v) => {
            let dev = (v - sheet_dia).abs();
            if dev > oracle {
                return LiveCheck {
                    code: Some(ReasonCode::StaleValue),
                    measured: Some(v),
                    deviation: Some(dev),
                    verdict: SheetVerdict::Stale,
                    detail: None,
                };
            }
            // The diameter holds; now the depth claim beside it.
            let live_depth = live_dims
                .iter()
                .find(|d| {
                    d.kind == "length" && d.entities.iter().any(|e| face_entities.contains(e))
                })
                .map(|d| d.value);
            // A depth finding is disclosed by the VERDICT. `measured` and
            // `deviation` keep describing the diameter — the quantity this
            // fact's `value`, `unit` and `label` are about — because a reader
            // handed {value: 10.0, measured: 20.0} on a row labelled "Ø10.00"
            // would read a re-drilled diameter that nothing measured, and
            // `deviation`'s contract (`|measured - sheet_value|`) would not
            // even hold across the two quantities.
            //
            // What the row CLAIMS about depth is what its label says, not what
            // `is_through` says: a pre-Task-17 sheet deserialises with
            // `depth_mm: None` while its label still reads "↧ 6.00", and that
            // row asserts six millimetres with nothing behind it just as surely
            // as a bare THRU does. A row is silent only when it renders
            // `UNKNOWN_DEPTH_LABEL`.
            let live_str = match live_depth {
                Some(l) => format!("{l:.2}"),
                None => "unmeasured".to_string(),
            };
            let depth_stale = match (site.depth_mm, live_depth) {
                // Recorded depth vs a live one that moved.
                (Some(sheet_depth), Some(l)) => (l - sheet_depth).abs() > depth_oracle,
                // Ink records a depth the model no longer measures.
                (Some(_), None) => true,
                // No recorded depth: stale iff the label nonetheless claims one.
                (None, _) => site.depth_label != UNKNOWN_DEPTH_LABEL,
            };
            if depth_stale {
                let sheet_str = match site.depth_mm {
                    Some(d) => format!("{d:.2}"),
                    None => site.depth_label.clone(),
                };
                return LiveCheck {
                    // A depth the row claims with none recorded behind it
                    // cannot be confirmed; a recorded one that moved is a
                    // stale value.
                    code: Some(if site.depth_mm.is_none() {
                        ReasonCode::StaleUnconfirmed
                    } else {
                        ReasonCode::StaleValue
                    }),
                    measured: Some(v),
                    deviation: Some(dev),
                    verdict: SheetVerdict::Stale,
                    detail: Some(format!("depth: sheet {sheet_str}, live {live_str}")),
                };
            }
            LiveCheck {
                code: None,
                measured: Some(v),
                deviation: Some(dev),
                verdict: SheetVerdict::Consistent,
                detail: None,
            }
        }
    }
}

/// The two offsets of a hole-table row measured from a location scheme's
/// origin, against the same offsets on the live part. A row says how far a hole
/// is from the datums: a hole that stayed while a datum moved is not where the
/// row says.
fn scheme_row_check(site: &HoleSite, live: &[DimensionRecord], oracle: f64, check: &mut LiveCheck) {
    if !super::station_graph::is_scheme_dimension(site.datum.as_ref()) {
        return;
    }
    // The two are recorded in the order of the axes, as the row prints them.
    let offsets: Vec<f64> = live
        .iter()
        .filter(|d| d.kind == "position")
        .filter(|d| d.entities.iter().any(|f| site.face_entities.contains(f)))
        .map(|d| d.value)
        .collect();
    let [x, y] = offsets[..] else {
        check.verdict = SheetVerdict::Dangling;
        check.detail = Some("its offsets can no longer be measured from the datums".to_string());
        return;
    };
    let moved: Vec<String> = [("X", site.x_mm, x), ("Y", site.y_mm, y)]
        .into_iter()
        .filter(|(_, sheet, live)| (sheet - live).abs() > oracle)
        .map(|(name, sheet, live)| format!("{name}: sheet {sheet:.2}, live {live:.2}"))
        .collect();
    if !moved.is_empty() {
        check.verdict = SheetVerdict::Stale;
        check.code = Some(ReasonCode::StaleValue);
        check.detail = Some(moved.join("; "));
    }
}

/// A stale non-numeric live check (a frame, a datum symbol), with its
/// reason code and words.
fn stale_annotation(code: ReasonCode, detail: Option<String>) -> LiveCheck {
    LiveCheck {
        code: Some(code),
        ..annotation_check(SheetVerdict::Stale, detail)
    }
}

/// A non-numeric live check carrying `verdict` and an optional reason.
fn annotation_check(verdict: SheetVerdict, detail: Option<String>) -> LiveCheck {
    LiveCheck {
        code: None,
        measured: None,
        deviation: None,
        verdict,
        detail,
    }
}

/// The text a sheet inks for an FCF, as one line (`⏥ 0.05 A`).
fn ink_text(ink: &super::dimensioning::FcfInk) -> String {
    let mut s = ink.glyph.clone();
    s.push(' ');
    s.push_str(&ink.tolerance);
    for d in &ink.datums {
        s.push(' ');
        s.push_str(d);
    }
    s
}

/// Live-check an FCF block against the annotation the model carries NOW.
///
/// The provenance link alone is not enough: a frame whose tolerance was edited
/// (or that was deleted) still names a live face, and a sheet still showing
/// the old value would read "consistent". So the block's ink is compared with
/// the ink of the live annotation it names — by its stable `annotation_id`
/// when it carries one, else by its position on the feature — through the
/// same renderer the sheet was built with ([`super::dimensioning::fcf_ink`]):
///
/// * no provenance → `unprovenanced`;
/// * the feature face is gone → `dangling`;
/// * the model no longer carries the frame, or it moved to another feature,
///   or its ink differs (tolerance, characteristic, datums, modifier) →
///   `stale`, naming the difference;
/// * otherwise `consistent`.
fn fcf_live_check(model: &BRepModel, block: &super::types::PlacedFcfBlock) -> LiveCheck {
    let Some(pid) = block.feature_pid.as_deref().and_then(parse_pid) else {
        return annotation_check(SheetVerdict::Unprovenanced, None);
    };
    if model.face_by_pid(pid).is_none() {
        return annotation_check(SheetVerdict::Dangling, None);
    }
    let gone = || {
        stale_annotation(
            ReasonCode::StaleFrame,
            Some(format!(
                "sheet {}: the model no longer carries this frame",
                block.full_text()
            )),
        )
    };
    let annotation = match &block.annotation_id {
        Some(id) => match model.gdt.identified(id) {
            None => return gone(),
            Some((home, _)) if home.feature != pid => {
                return stale_annotation(
                    ReasonCode::StaleFrame,
                    Some(format!(
                        "sheet {}: the frame now controls another feature",
                        block.full_text()
                    )),
                )
            }
            Some((_, a)) => a,
        },
        None => match block.annotation_index {
            None => {
                return annotation_check(
                    SheetVerdict::Unprovenanced,
                    Some(
                        "the sheet does not say which of the feature's annotations it inks".into(),
                    ),
                )
            }
            Some(i) => match model.gdt.annotations(pid).get(i) {
                None => return gone(),
                Some(a) => a,
            },
        },
    };
    let ink = super::dimensioning::fcf_ink(annotation, model.document_unit());
    let same = ink.glyph == block.characteristic_glyph
        && ink.tolerance == block.tolerance_text
        && ink.datums == block.datum_labels;
    if same {
        match crate::gdt::edit::own_datum_ref(model, pid, annotation) {
            Some(label) => annotation_check(
                SheetVerdict::Invalid,
                Some(format!(
                    "{}: this frame is on datum {label}'s own feature and references {label}; \
                     a datum feature cannot be located relative to itself (ASME Y14.5 7.11, \
                     ISO 5459) -- reference only the datums ranked before {label}",
                    block.full_text()
                )),
            ),
            None => annotation_check(SheetVerdict::Consistent, None),
        }
    } else {
        stale_annotation(
            ReasonCode::StaleFrame,
            Some(format!(
                "sheet {}, model {}",
                block.full_text(),
                ink_text(&ink)
            )),
        )
    }
}

/// Live-check a datum feature symbol: its face must still exist (else
/// `dangling`), and the part must still designate that letter on that feature
/// (else `stale` — a deleted or re-targeted datum the sheet still shows).
fn datum_symbol_live_check(
    model: &BRepModel,
    solid: Option<SolidId>,
    symbol: &super::types::PlacedDatumSymbol,
) -> LiveCheck {
    let Some(pid) = symbol.feature_pid.as_deref().and_then(parse_pid) else {
        return annotation_check(SheetVerdict::Unprovenanced, None);
    };
    if model.face_by_pid(pid).is_none() {
        return annotation_check(SheetVerdict::Dangling, None);
    }
    let datum = solid
        .and_then(|s| model.drf.get(&s))
        .and_then(|f| f.datum_by_label(&symbol.label));
    match datum {
        None => stale_annotation(
            ReasonCode::StaleDatum,
            Some(format!(
                "the part no longer designates datum {}",
                symbol.label
            )),
        ),
        Some(d) if d.feature != pid => stale_annotation(
            ReasonCode::StaleDatum,
            Some(format!(
                "datum {} is now designated on another feature",
                symbol.label
            )),
        ),
        Some(_) => annotation_check(SheetVerdict::Consistent, None),
    }
}

/// The live-side walk for GD&T: every datum feature and annotation the drawn
/// part carries that the sheet does not show.
///
/// * A datum or identified annotation whose feature face no longer exists
///   cannot be placed on a sheet, and the part still names it: a typed
///   `dangling` fact (the sheet is not sound while the part refers to a
///   feature it no longer has — delete or re-target it).
/// * One whose feature is live but which the sheet does not ink is `omitted`
///   (e.g. a frame authored after the sheet was built).
///
/// Annotations attached without an id (the legacy sidecar path) are walked on
/// the part's live faces only: a dangling one cannot be attributed to a part.
fn gdt_live_side_facts(
    solid_id: Option<SolidId>,
    model: &BRepModel,
    drawing: &Drawing,
) -> Vec<SheetFact> {
    use crate::gdt::edit::pid_hex;
    let Some(solid) = solid_id else {
        return Vec::new();
    };
    let unit = model.document_unit();
    let fact =
        |kind: SheetFactKind, label: String, pid: String, verdict, detail: String| SheetFact {
            kind,
            owner_view: None,
            label,
            value: None,
            unit: String::new(),
            pid: Some(pid),
            face_ids: Vec::new(),
            datum: None,
            tolerance: None,
            tolerance_check: None,
            live: annotation_check(verdict, Some(detail)),
        };
    let missing = |live: bool| {
        if live {
            (
                SheetVerdict::Omitted,
                "the part carries it; the sheet does not show it",
            )
        } else {
            (
                SheetVerdict::Dangling,
                "its feature no longer exists on the part; delete or re-target it",
            )
        }
    };
    let mut out = Vec::new();

    if let Some(frame) = model.drf.get(&solid) {
        for d in &frame.datums {
            let hex = pid_hex(d.feature);
            let shown = drawing
                .datum_symbols
                .iter()
                .any(|s| s.label == d.label && s.feature_pid.as_deref() == Some(hex.as_str()));
            if shown {
                continue;
            }
            let (verdict, why) = missing(model.face_by_pid(d.feature).is_some());
            out.push(fact(
                SheetFactKind::DatumSymbol,
                format!("datum {}", d.label),
                hex,
                verdict,
                why.to_string(),
            ));
        }
    }

    for (id, home) in model.gdt.identified_of(solid) {
        if drawing
            .fcf_blocks
            .iter()
            .any(|b| b.annotation_id.as_deref() == Some(id.as_str()))
        {
            continue;
        }
        let Some((_, annotation)) = model.gdt.identified(&id) else {
            continue;
        };
        let face = model.face_by_pid(home.feature);
        if face.is_some_and(|f| states_the_thread(drawing, f, annotation)) {
            continue;
        }
        let ink = super::dimensioning::fcf_ink(annotation, unit);
        let (verdict, why) = missing(face.is_some());
        out.push(fact(
            SheetFactKind::Fcf,
            ink_text(&ink),
            pid_hex(home.feature),
            verdict,
            format!("annotation {id}: {why}"),
        ));
    }

    let faces: std::collections::HashSet<u32> = crate::gdt::drf::solid_face_ids(model, solid)
        .into_iter()
        .collect();
    for (feature, list) in model.gdt.iter() {
        let Some(face) = model.face_by_pid(feature).filter(|f| faces.contains(f)) else {
            continue;
        };
        let hex = pid_hex(feature);
        for (i, annotation) in list.iter().enumerate() {
            if model.gdt.annotation_id(feature, i).is_some() {
                continue;
            }
            let shown = drawing.fcf_blocks.iter().any(|b| {
                b.feature_pid.as_deref() == Some(hex.as_str()) && b.annotation_index == Some(i)
            });
            if shown || states_the_thread(drawing, face, annotation) {
                continue;
            }
            let ink = super::dimensioning::fcf_ink(annotation, unit);
            out.push(fact(
                SheetFactKind::Fcf,
                ink_text(&ink),
                hex.clone(),
                SheetVerdict::Omitted,
                "the part carries it; the sheet does not show it".to_string(),
            ));
        }
    }
    out
}

/// Whether `annotation` is a thread the sheet states, or asks about, with the
/// hole whose wall is `face`: in the hole's callout or its row once somebody
/// has confirmed it, as a question in the notes until then. A hole stated as
/// plain has nothing to print: a sheet that gives it no thread says so.
fn states_the_thread(
    drawing: &Drawing,
    face: u32,
    annotation: &crate::gdt::model::Annotation,
) -> bool {
    use crate::gdt::model::Annotation;
    let mut here = drawing
        .hole_features
        .iter()
        .flat_map(|h| &h.stacks)
        .filter(|s| s.drill_faces.contains(&face));
    match annotation {
        Annotation::Dimensional(_) | Annotation::Geometric(_) => false,
        Annotation::PlainHole(_) => here.all(|s| s.thread.is_none() && s.proposed.is_none()),
        Annotation::Thread(claim) => here.any(|s| {
            let said = match &s.thread {
                Some(t) => Some(&t.claim),
                None => s.proposed.as_ref(),
            };
            said == Some(claim)
        }),
    }
}

/// Live diameter of a bore from its (analytic) cylindrical face — `2·radius`,
/// read straight off the surface, never the span or the mesh. `None` when no
/// face id resolves to a cylinder.
fn live_bore_diameter(model: &BRepModel, face_ids: &[u32]) -> Option<f64> {
    use crate::primitives::surface::Cylinder;
    for &fid in face_ids {
        let Some(face) = model.faces.get(fid) else {
            continue;
        };
        let Some(surface) = model.surfaces.get(face.surface_id) else {
            continue;
        };
        if let Some(cyl) = surface.as_any().downcast_ref::<Cylinder>() {
            return Some(cyl.radius * 2.0);
        }
    }
    None
}

/// Live-check the SECTION cutting plane against the derived cut-through list
/// (campaign #55 Slice 3). Three ways a section goes stale:
/// - the solid id no longer resolves (`dangling`);
/// - the plane no longer passes through ANY material — the geometry moved out
///   from under the sheet (`stale`);
/// - a bore the plane crosses re-measures to a diameter that no longer matches
///   the sheet's hole table — the bore was re-drilled after the sheet was built
///   (`stale`).
///
/// Otherwise `consistent`. The `measured` field carries the count of cut faces
/// so a reader sees the section is non-empty.
fn section_live_check(
    model: &BRepModel,
    solid_id: Option<SolidId>,
    cut_through: &SectionCutThrough,
    hole_sites: &[HoleSite],
) -> LiveCheck {
    if solid_id.is_none() {
        return LiveCheck {
            code: None,
            measured: None,
            deviation: None,
            verdict: SheetVerdict::Dangling,
            detail: None,
        };
    }
    if cut_through.is_empty() {
        return LiveCheck {
            code: Some(ReasonCode::SectionChanged),
            measured: Some(0.0),
            deviation: None,
            verdict: SheetVerdict::Stale,
            detail: None,
        };
    }
    // Re-drill detection: every tagged bore the plane crosses must still match
    // the sheet's hole-table diameter within the dimensioning oracle.
    for cut in &cut_through.cuts {
        if cut.kind != SectionCutKind::Bore {
            continue;
        }
        let Some(tag) = &cut.hole_tag else { continue };
        let Some(site) = hole_sites.iter().find(|h| &h.tag == tag) else {
            continue;
        };
        if let Some(live_dia) = live_bore_diameter(model, &cut.face_ids) {
            if (live_dia - site.diameter_mm).abs() > CERT_DIM_ORACLE_MM {
                return LiveCheck {
                    code: Some(ReasonCode::StaleValue),
                    measured: Some(live_dia),
                    deviation: Some((live_dia - site.diameter_mm).abs()),
                    verdict: SheetVerdict::Stale,
                    detail: None,
                };
            }
        }
    }
    LiveCheck {
        code: None,
        measured: Some(cut_through.cuts.len() as f64),
        deviation: None,
        verdict: SheetVerdict::Consistent,
        detail: None,
    }
}

/// Walk the LIVE model for bores the SHEET has no counterpart for, one
/// [`SheetFactKind::Omitted`] fact each.
///
/// # Why this direction exists
///
/// Every other check in this module reads a sheet element and asks the model
/// whether it is still true. That can only ever find WRONG ink; it is
/// structurally blind to MISSING ink. A drawing that never tabled a bore has no
/// row to check, `section_live_check` skips the untagged cut it produces
/// (`let Some(tag) = &cut.hole_tag else { continue }`), and the certificate
/// reports `sound: true` for a part that would be machined with a hole missing.
/// A one-way certificate cannot certify completeness, and completeness is what
/// a shop reader assumes when they are handed a sound sheet.
///
/// # Grouping and the bore qualifier
///
/// Omissions are grouped by the LIVE `"diameter"` dimension record, which is the
/// same unit `attach_hole_table_from_dims` builds a row from: `dedupe_coincident`
/// has already merged a seam-split bore wall's per-face records into one record
/// naming every face, so one physical bore yields one omission rather than one
/// per face. The bore qualifier is likewise the same
/// [`crate::readable::bore_face_ids`] material-side rule the table uses, so a
/// boss or the part's own OD — which also carry diameter records — is never
/// reported as a missing hole.
///
/// This subsumes the section-side case: `section_comprehension::classify_face`
/// draws `SectionCutKind::Bore` from that identical `bore_face_ids` set, and
/// `extract_dimensions` walks the identical shell list, so every bore the
/// section plane cuts has a diameter record here. Walking the records rather
/// than the cuts reports the same bores AND the ones the plane happens to miss.
fn omitted_bore_facts(
    solid_id: Option<SolidId>,
    model: &BRepModel,
    drawing: &Drawing,
    live_dims: &[DimensionRecord],
) -> Vec<SheetFact> {
    let Some(solid) = solid_id else {
        return Vec::new();
    };
    let live_bores = super::arcs::closed_bore_faces(model, solid);
    if live_bores.is_empty() {
        return Vec::new();
    }
    let tabled = stated_bore_faces(drawing);

    let mut out = Vec::new();
    for d in live_dims {
        if d.kind != "diameter" || d.entities.is_empty() {
            continue;
        }
        // Bores only — a boss or the part silhouette is not a missing hole.
        if !d.entities.iter().any(|e| live_bores.contains(e)) {
            continue;
        }
        // The sheet already carries a row naming one of these faces.
        if d.entities.iter().any(|e| tabled.contains(e)) {
            continue;
        }
        out.push(SheetFact {
            kind: SheetFactKind::Omitted,
            owner_view: drawing.axial_view_idx,
            label: format!("bore {} on the model has no hole-table row", d.label),
            value: Some(d.value),
            unit: d.unit.clone(),
            pid: d.pid.clone(),
            face_ids: d.entities.clone(),
            datum: None,
            tolerance: None,
            tolerance_check: None,
            live: LiveCheck {
                code: None,
                measured: Some(d.value),
                deviation: None,
                verdict: SheetVerdict::Omitted,
                detail: None,
            },
        });
    }
    out
}

/// Re-measure a counted callout ("4× R5"): every feature it speaks for must
/// still be on the live model, of the callout's kind and at its value. One
/// that is gone, or no longer equal, makes the count a false statement, and
/// the fact reads `stale` naming how many the model really has. (A feature
/// the model has BEYOND the count is found from the other side: it is a
/// dimension no view states, an omission.)
fn counted_members_check(
    dim: &super::dimensioning::Dimension2d,
    live: &HashMap<String, (String, f64)>,
    oracle: f64,
    check: &mut LiveCheck,
) {
    // Members were counted equal by value in hundredths
    // (`count_equal_features`): within that, they print one label.
    let equal_within = oracle.max(COUNT_GROUPING_MM);
    let stated = dim.members.len();
    if stated < 2 {
        return;
    }
    let still_equal = dim
        .members
        .iter()
        .filter(|m| {
            live.get(*m).is_some_and(|(kind, value)| {
                *kind == dim.kind && (value - dim.value).abs() <= equal_within
            })
        })
        .count();
    if still_equal == stated {
        return;
    }
    if matches!(
        check.verdict,
        SheetVerdict::Consistent | SheetVerdict::Unprovenanced
    ) {
        check.verdict = SheetVerdict::Stale;
        check.code = Some(ReasonCode::CountMismatch);
    }
    let finding =
        format!("count: the sheet states {stated}\u{00D7}, the model has {still_equal} equal");
    check.detail = Some(match check.detail.take() {
        Some(d) => format!("{d}; {finding}"),
        None => finding,
    });
}

/// The bore faces the sheet STATES: by a hole-table row, or by a hole callout
/// that is on a view.
pub(crate) fn stated_bore_faces(drawing: &Drawing) -> std::collections::HashSet<u32> {
    use std::collections::HashSet;
    // "Stated" means INKED. Bores a callout covers (bolt circle, coaxial bore,
    // hole pattern) get no drawn table row -- their `hole_sites` entries stay
    // as data underneath -- so for those faces only a callout DIMENSION that
    // is actually on a view counts. A callout's face list is a claim about the
    // sheet, not ink on it: trusting it certified a sheet that had lost its
    // hole callout as complete.
    let mut callout: HashSet<u32> = HashSet::new();
    if let Some(rp) = &drawing.round_part {
        callout.extend(rp.callout_faces());
    }
    if let Some(hf) = &drawing.hole_features {
        callout.extend(hf.callout_faces());
    }
    let mut tabled = super::layout::tabled_face_ids(drawing);
    // A bore that is not round in the table's view has no row either: only
    // its own dimension states it.
    callout.extend(
        drawing
            .hole_sites
            .iter()
            .flat_map(|h| h.face_entities.iter().copied())
            .filter(|f| !tabled.contains(f)),
    );
    let callouts = || {
        drawing
            .views
            .iter()
            .flat_map(|v| v.dimensions.iter())
            .filter(|d| matches!(d.kind.as_str(), "diameter" | "hole_callout"))
    };
    let mut inked_by_dimension: HashSet<u32> = callouts()
        .flat_map(|d| d.entities.iter().copied())
        .collect();
    // A counted callout states every hole it counts, not only the one it
    // points at.
    let counted: HashSet<&str> = callouts()
        .flat_map(|d| d.members.iter().map(String::as_str))
        .collect();
    inked_by_dimension.extend(
        drawing
            .hole_sites
            .iter()
            .filter(|h| counted.contains(h.diameter_id.as_str()))
            .flat_map(|h| h.face_entities.iter().copied()),
    );
    tabled.extend(
        callout
            .iter()
            .copied()
            .filter(|f| inked_by_dimension.contains(f)),
    );
    if let Some(hf) = &drawing.hole_features {
        // A counterbore wall is stated by its stack's row or callout, not a
        // row of its own — but ONLY when that row or callout exists: a stack
        // whose drilled wall is on no row and in no callout is omitted, all
        // of it.
        let stated: Vec<Vec<u32>> = hf
            .stacks
            .iter()
            .filter(|s| s.drill_faces.iter().any(|f| tabled.contains(f)))
            .map(|s| s.faces())
            .collect();
        tabled.extend(stated.into_iter().flatten());
    }
    tabled
}

/// The share of a printed tolerance band a value may drift by and still be
/// the value the sheet states (D1b): a tenth of the band, the gauge maker's
/// rule of ten.
const ORACLE_BAND_SHARE: f64 = 0.1;

/// The granularity callouts are counted equal at (`count_equal_features`
/// keys members by value in hundredths): two members that close print one
/// label, so their equality is judged no finer than this.
const COUNT_GROUPING_MM: f64 = 0.01;

/// Float noise below any printed place: the floor of every per-fact oracle,
/// so two exact reads of one analytic size never disagree on rounding.
const ORACLE_FLOOR: f64 = 1e-6;

/// The oracle from a band (a tolerance band, or the general tolerance's at
/// that size) and half a unit in the printed last place, both in the fact's
/// unit: the smaller of a tenth of the band and the half unit. With neither,
/// the flat [`CERT_DIM_ORACLE_MM`].
fn oracle_of(band: Option<f64>, half_unit: Option<f64>) -> f64 {
    let o = match (band.map(|b| b * ORACLE_BAND_SHARE), half_unit) {
        (Some(b), Some(h)) => b.min(h),
        (Some(b), None) => b,
        (None, Some(h)) => h,
        (None, None) => CERT_DIM_ORACLE_MM,
    };
    o.max(ORACLE_FLOOR)
}

/// Half a unit in the last place `label` prints its value to, times `scale`
/// (millimetres per printed unit; 1 for degrees). `None` for a label that
/// prints no number.
fn half_unit_of(label: &str, scale: f64) -> Option<f64> {
    super::dimension_edit::label_value(label)
        .map(|(_, places)| 0.5 * 10f64.powi(-i32::try_from(places).unwrap_or(i32::MAX)) * scale)
}

/// The value oracle of one dimension AS INKED (D1b), in its own unit (`mm`,
/// or `deg` for an angle): how far the live re-measurement may lie from the
/// stored value before the fact is stale. The smaller of a tenth of the
/// printed band -- the tolerance inked beside it, else the sheet's general
/// tolerance at that size, or [`Drawing::checking_band`]'s own while nobody
/// has stated one -- and half a unit in the
/// last place the label prints. A basic dimension has no band: only its
/// printed places bound it. Replaces the flat 0.1 mm, which was coarser
/// than an Ø10 H7's whole 0.015 mm band.
fn value_oracle(
    dim: &super::dimensioning::Dimension2d,
    ink: &super::dimension_edit::DimInk,
    drawing: &Drawing,
) -> f64 {
    let angle = dim.unit == "deg";
    // Millimetres per printed unit; an angle prints in degrees.
    let scale = if angle {
        1.0
    } else {
        drawing.document_unit.per_mm()
    };
    let general = || {
        if angle {
            Some(2.0 * drawing.checking_band().angular_deg.abs())
        } else {
            drawing
                .checking_band()
                .linear_for(dim.value)
                .map(|t| 2.0 * t.abs())
        }
    };
    let band = match ink.tolerance.as_ref() {
        Some(t) if t.kind == "basic" => None,
        Some(t) if t.kind == "reference" => general(),
        Some(t) => t.limits.map(|[lo, hi]| (hi - lo).abs() * scale),
        None => general(),
    };
    oracle_of(band, half_unit_of(&ink.label, scale))
}

/// The oracle of a hole row's DEPTH: its general tolerance at that depth and
/// the places its depth cell prints.
fn depth_oracle(site: &HoleSite, drawing: &Drawing) -> f64 {
    let band = site
        .depth_mm
        .and_then(|d| drawing.checking_band().linear_for(d))
        .map(|t| 2.0 * t.abs());
    oracle_of(
        band,
        half_unit_of(&site.depth_label, drawing.document_unit.per_mm()),
    )
}

/// A tolerance the check could not measure, with why.
fn tolerance_not_verified(
    nominal: f64,
    limits: Option<[f64; 2]>,
    unit: &str,
    detail: String,
) -> ToleranceCheck {
    ToleranceCheck {
        status: ToleranceStatus::NotVerified,
        measure: String::new(),
        nominal,
        limits,
        measured: None,
        unit: unit.to_string(),
        detail,
    }
}

/// The IN-BAND check of a dimension's printed tolerance (D1a): the size of
/// its feature measured NOW on the analytic surface
/// ([`crate::gdt::verify::verify_dimensional`] for a diameter, and the
/// radius and planar-width measures beside it) against the limits.
///
/// The limits are the ones that hold the part: a tolerance authored on the
/// sheet dimension is checked as inked; a feature's size tolerance (the
/// GD&T sidecar) is checked as the MODEL carries it now -- its own nominal
/// and limits, not the ink, which states the class about the measured size.
///
/// `None` when the dimension prints no band (untoleranced, basic,
/// reference). A size the measures do not cover -- an overall extent that
/// names no faces, a length on one cylinder, an angle -- reads
/// `not_verified` with why: never a pass.
fn tolerance_in_band(
    model: &BRepModel,
    dim: &super::dimensioning::Dimension2d,
    edit: Option<&super::dimension_edit::DimensionEdit>,
    ink: &super::dimension_edit::DimInk,
    unit: crate::units::LengthUnit,
    oracle: f64,
) -> Option<ToleranceCheck> {
    use crate::gdt::model::{Annotation, DimensionalTolerance, ToleranceBound};
    use crate::gdt::verify::{verify_dimensional, verify_planar_width, verify_radius, Conformance};
    let angle = dim.unit == "deg";
    // `states_basic`: the tolerance is written about a basic size (a fit
    // class, a plus/minus) rather than as two absolute limits.
    let (tol, faces, source, states_basic): (DimensionalTolerance, Vec<u32>, &str, bool) =
        if edit.and_then(|e| e.tolerance.as_ref()).is_some() {
            let t = ink.tolerance.as_ref()?;
            if matches!(t.kind.as_str(), "basic" | "reference") {
                return None;
            }
            let (scale, unit_name) = if angle {
                (1.0, "deg")
            } else {
                (unit.per_mm(), "mm")
            };
            let Some([lo, hi]) = t.limits else {
                return Some(tolerance_not_verified(
                    t.nominal * scale,
                    None,
                    unit_name,
                    format!(
                        "the {} tolerance on the sheet resolves to no limits at this size",
                        t.kind
                    ),
                ));
            };
            (
                DimensionalTolerance::limits(t.nominal * scale, lo * scale, hi * scale),
                dim.entities.clone(),
                "limits authored on the sheet",
                t.kind != "limits",
            )
        } else {
            let t = dim.tolerance.as_ref()?;
            let pid = t.feature_pid.as_deref().and_then(parse_pid);
            let carried = pid
                .and_then(|p| model.gdt.annotations(p).get(t.annotation_index))
                .and_then(|a| match a {
                    Annotation::Dimensional(dt) => Some(dt.clone()),
                    _ => None,
                });
            let Some(dt) = carried else {
                return Some(tolerance_not_verified(
                    t.nominal,
                    t.limits,
                    "mm",
                    "the model no longer carries the size tolerance the sheet prints".to_string(),
                ));
            };
            let faces: Vec<u32> = match pid.and_then(|p| model.pid_to_face.get(&p).copied()) {
                Some(f) => vec![f],
                None => dim.entities.clone(),
            };
            let states_basic = !matches!(dt.bound, ToleranceBound::Limits { .. });
            (dt, faces, "the feature's size tolerance", states_basic)
        };
    let limits = tol.limit_range().map(|(lo, hi)| [lo, hi]);
    if angle {
        return Some(tolerance_not_verified(
            tol.nominal,
            limits,
            "deg",
            "an angle's tolerance is not measured by the check yet".to_string(),
        ));
    }
    let measured = match (dim.kind.as_str(), faces.as_slice()) {
        ("diameter", [f, ..]) => Some(("diameter", verify_dimensional(model, *f, &tol))),
        ("radius", [f, ..]) => Some(("radius", verify_radius(model, *f, &tol))),
        (_, [a, b]) => Some(("width", verify_planar_width(model, *a, *b, &tol))),
        _ => None,
    };
    let Some((what, r)) = measured else {
        return Some(tolerance_not_verified(
            tol.nominal,
            limits,
            "mm",
            format!(
                "a {} naming {} face(s) is not measured by the tolerance check yet",
                dim.kind,
                faces.len()
            ),
        ));
    };
    // A feature modelled at its BASIC size under a class whose zone
    // excludes that size (a g6 shaft, a G7 or N7 bore drawn at nominal): the
    // model is the design's nominal geometry, not a made part, so the zone
    // cannot be judged on it -- not verified, with why. Neither a pass nor
    // an out-of-tolerance part.
    // Absolute limits state no basic size: a part outside them is outside.
    let at_basic_size = states_basic
        && r.actual.is_some_and(|a| (a - tol.nominal).abs() <= oracle)
        && limits.is_some_and(|[lo, hi]| tol.nominal < lo || tol.nominal > hi);
    if r.verdict == Conformance::OutOfSpec && at_basic_size {
        let zone = limits
            .map(|[lo, hi]| format!("{lo:.4}..{hi:.4}"))
            .unwrap_or_default();
        return Some(ToleranceCheck {
            status: ToleranceStatus::NotVerified,
            measure: what.to_string(),
            nominal: tol.nominal,
            limits,
            measured: r.actual,
            unit: "mm".to_string(),
            detail: format!(
                "{source}: the {what} is modelled at its basic size {:.4} mm, which the zone \
                 {zone} excludes; the zone is for the made part, which the model does not \
                 represent",
                tol.nominal
            ),
        });
    }
    let status = match r.verdict {
        Conformance::InSpec => ToleranceStatus::InSpec,
        Conformance::OutOfSpec => ToleranceStatus::OutOfTolerance,
        Conformance::NotYetVerified => ToleranceStatus::NotVerified,
    };
    Some(ToleranceCheck {
        status,
        measure: if status == ToleranceStatus::NotVerified {
            String::new()
        } else {
            what.to_string()
        },
        nominal: tol.nominal,
        limits,
        measured: r.actual,
        unit: "mm".to_string(),
        detail: format!("{source}: {}", r.detail),
    })
}

/// Write a tolerance check's finding into `live`: a size outside its limits
/// makes a fact that re-measured true (or could not be re-measured) stale
/// with [`ReasonCode::OutOfTolerance`]; a tolerance not verified is said in
/// the detail. A verdict already worse keeps its own reason.
fn apply_tolerance_check(check: &ToleranceCheck, label: &str, live: &mut LiveCheck) {
    let note = match check.status {
        ToleranceStatus::InSpec => return,
        ToleranceStatus::OutOfTolerance => {
            if matches!(
                live.verdict,
                SheetVerdict::Consistent | SheetVerdict::Unprovenanced
            ) {
                live.verdict = SheetVerdict::Stale;
                live.code = Some(ReasonCode::OutOfTolerance);
            }
            let limits = check
                .limits
                .map(|[lo, hi]| format!("{lo:.4}..{hi:.4}"))
                .unwrap_or_default();
            format!(
                "tolerance: the part's {} measures {:.4} {}, outside the limits {limits} of '{label}'",
                check.measure,
                check.measured.unwrap_or(f64::NAN),
                check.unit
            )
        }
        ToleranceStatus::NotVerified => format!("tolerance not verified: {}", check.detail),
    };
    live.detail = Some(match live.detail.take() {
        Some(d) => format!("{d}; {note}"),
        None => note,
    });
}

/// Certify a drawing sheet against the LIVE model: build one [`SheetFact`] per
/// readable element, each with provenance + a re-measured live check + a
/// verdict, plus the embedded layout quality report.
///
/// Cost is bounded: the analytic dimension table is re-measured ONCE (analytic
/// surface reads, never tessellation), PID resolution is O(1) hashmap lookups,
/// and the section re-cut is a single analytic plane∩solid pass.
pub fn certify_drawing(model: &BRepModel, drawing: &Drawing) -> SheetReadbackCertificate {
    // A sheet drawn in a part frame (assembly placement undone, or the part
    // squared) states every size, position and cutting plane in THAT frame.
    // Re-measure the live model moved by the same rigid move, never the live
    // model as it sits: an overall extent of a turned part is a different
    // number along the world axes, and reading it there would report a true
    // sheet stale.
    if let Some(frame) = &drawing.drawn_frame {
        let solid_id = drawing.views.first().map(|v| match v.source {
            ViewSource::Part { solid_id, .. } => solid_id,
        });
        if let Some(framed) =
            solid_id.and_then(|s| super::part_frame::model_in_drawn_frame(model, s, frame))
        {
            return certify_drawing_in_frame(&framed, drawing);
        }
        // The solid is gone or could not be moved: certify where it is. Every
        // frame-dependent fact then reads stale -- reported, never hidden.
    }
    certify_drawing_in_frame(model, drawing)
}

/// [`certify_drawing`] against a model already in the sheet's frame.
fn certify_drawing_in_frame(model: &BRepModel, drawing: &Drawing) -> SheetReadbackCertificate {
    // One model snapshot for the whole certificate: its solid's adjacency
    // graph, hidden lines and plane cuts are each made once and shared by
    // every check -- drafting dimensions, bores, the section, completeness.
    // Without the scopes each check rebuilt them (part 109: 333 s).
    let _adjacency = crate::readable::adjacency::AdjacencyCacheScope::enter(model);
    let _visibility = super::visibility::VisibilityCacheScope::enter(model);
    let _sections = super::section_view::SectionCacheScope::enter(model);
    // Each stage timed under the profile: part 109's certificate took 333 s.
    let prof = super::dimensioning::draw_profile_enabled();
    let mut t_stage = std::time::Instant::now();
    let mut stage = |what: &str| {
        if prof {
            eprintln!(
                "[draw-profile]   certificate {what}: {:.1} ms",
                t_stage.elapsed().as_secs_f64() * 1e3
            );
        }
        t_stage = std::time::Instant::now();
    };
    let quality = verify_drawing(drawing);
    stage("verify_drawing");

    // Resolve the drawn solid from the first Part view.
    let solid_id = drawing.views.first().map(|v| match v.source {
        ViewSource::Part { solid_id, .. } => solid_id,
    });

    // Re-measure the analytic dimension table ONCE.
    let live_dims: Vec<DimensionRecord> = solid_id
        .map(|s| super::arcs::drafting_dimensions(model, s))
        .unwrap_or_default();
    // A sheet measured by a location scheme is checked against the same scheme
    // read on the live part.
    let by_scheme = solid_id.and_then(|s| {
        let scheme = super::location_scheme::applied(drawing)?;
        Some(super::dimensioning::PartFeatures::find(
            model,
            s,
            Some(scheme),
        ))
    });
    let mut live_by_pid: HashMap<String, f64> = HashMap::new();
    let mut live_record_by_pid: HashMap<&str, &DimensionRecord> = HashMap::new();
    let scheme_dims = by_scheme
        .iter()
        .flat_map(|f| &f.convention)
        .filter(|d| super::station_graph::is_scheme_dimension(d.datum.as_ref()));
    for d in live_dims.iter().chain(scheme_dims) {
        if let Some(pid) = &d.pid {
            live_by_pid.insert(pid.clone(), d.value);
            live_record_by_pid.insert(pid.as_str(), d);
        }
    }

    // What a counted callout's members are re-measured against: the table
    // the sheet's views are built from, by the identity each member is
    // recorded under. Built only when the sheet counts something.
    let counts_something = drawing
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .any(|d| d.members.len() > 1);
    let counted_table: Option<Vec<DimensionRecord>> = match solid_id {
        Some(s) if counts_something || by_scheme.is_some() => Some(match &by_scheme {
            Some(f) => f.convention.clone(),
            None => super::dimensioning::convention_records(model, s),
        }),
        _ => None,
    };
    let live_members: HashMap<String, (String, f64)> = counted_table
        .iter()
        .flatten()
        .map(|r| {
            (
                super::dimensioning::record_identity(r),
                (r.kind.clone(), r.value),
            )
        })
        .collect();

    stage("drafting_dimensions + members");
    let mut facts: Vec<SheetFact> = Vec::new();

    // The live check of one dimension's value, by what it measures: an
    // ADDED dimension re-measured from its record, a chain link at both
    // ends, a station the graph owed, else the table's record by pid.
    // Each against its own oracle: the one its ink sets (D1b).
    let oracle_of_dim = |dim: &super::dimensioning::Dimension2d| -> f64 {
        let edit = dim
            .key
            .as_ref()
            .and_then(|k| drawing.dimension_edits.get(k));
        let ink = super::dimension_edit::dimension_ink(dim, edit, drawing.document_unit);
        value_oracle(dim, &ink, drawing)
    };
    let value_check = |dim: &super::dimensioning::Dimension2d| -> LiveCheck {
        let oracle = oracle_of_dim(dim);
        let added = dim
            .key
            .as_ref()
            .and_then(|k| drawing.added_dimensions.get(k));
        match (added, &dim.chain_from) {
            (Some(added), _) => added_live_check(model, solid_id, drawing, added, dim, oracle),
            (None, Some(anchor)) => {
                chain_live_check(&dim.pid, anchor, dim.value, &live_record_by_pid, oracle)
            }
            (None, None) if super::station_graph::is_owed_dimension(dim.datum.as_ref()) => {
                owed_live_check(model, solid_id, dim, oracle)
            }
            (None, None) => dimension_live_check(&dim.pid, dim.value, &live_by_pid, oracle),
        }
    };
    // Members a head states with its count ("3× R5", counted on the sheet):
    // not ink of their own -- checked as part of their head's fact.
    let counted_in = super::added_dimension::counted_members(drawing);

    // ── Per-view facts ────────────────────────────────────────────────────────
    for (vi, view) in drawing.views.iter().enumerate() {
        for dim in &view.dimensions {
            let edit = dim
                .key
                .as_ref()
                .and_then(|k| drawing.dimension_edits.get(k));
            // A suppressed dimension is not ink: the live-side walk below
            // reports it as a waived omission.
            if edit.is_some_and(|e| e.suppressed.is_some()) {
                continue;
            }
            if dim.key.as_ref().is_some_and(|k| counted_in.contains_key(k)) {
                continue;
            }
            // The fact states the dimension AS INKED -- measured value plus
            // the tolerance and text authored on it -- from the same function
            // the layout and every renderer ink it with.
            let mut ink = super::dimension_edit::dimension_ink(dim, edit, drawing.document_unit);
            let oracle = value_oracle(dim, &ink, drawing);
            let mut live = value_check(dim);
            dimension_ink_check(model, dim, edit, &ink, oracle, &mut live);
            label_number_check(dim, drawing.document_unit, &mut live);
            counted_members_check(dim, &live_members, oracle, &mut live);
            // The printed tolerance against the part's size (D1a).
            let tolerance_check =
                tolerance_in_band(model, dim, edit, &ink, drawing.document_unit, oracle);
            if let Some(check) = &tolerance_check {
                apply_tolerance_check(check, &ink.label, &mut live);
            }
            if let Some(head_key) = dim.key.as_deref() {
                if let Some(n) = super::added_dimension::explicit_count(drawing, head_key) {
                    ink.label = format!("{}{}", super::dimensioning::count_prefix(n), ink.label);
                    explicit_count_check(drawing, dim, edit, &value_check, oracle, &mut live);
                }
            }
            facts.push(SheetFact {
                kind: SheetFactKind::Dimension,
                owner_view: Some(vi),
                label: ink.label.clone(),
                value: Some(dim.value),
                unit: dim.unit.clone(),
                pid: dim.pid.clone(),
                face_ids: dim.entities.clone(),
                datum: dim.datum.clone(),
                tolerance: ink.tolerance.clone().or_else(|| dim.tolerance.clone()),
                tolerance_check,
                live,
            });
        }
        // Shaded pictorial raster: pixels by design — refuse, never answer.
        if view.shaded_raster.is_some() {
            facts.push(SheetFact {
                kind: SheetFactKind::RenderOnly,
                owner_view: Some(vi),
                label: "shaded pictorial (raster)".to_string(),
                value: None,
                unit: String::new(),
                pid: None,
                face_ids: Vec::new(),
                datum: None,
                tolerance: None,
                tolerance_check: None,
                live: LiveCheck {
                    code: None,
                    measured: None,
                    deviation: None,
                    verdict: SheetVerdict::RenderOnly,
                    detail: None,
                },
            });
        }
        // Section hatch: evidence of material, not geometry — refuse.
        if !view.hatch_polylines.is_empty() {
            facts.push(SheetFact {
                kind: SheetFactKind::RenderOnly,
                owner_view: Some(vi),
                label: "section hatch (material evidence)".to_string(),
                value: None,
                unit: String::new(),
                pid: None,
                face_ids: Vec::new(),
                datum: None,
                tolerance: None,
                tolerance_check: None,
                live: LiveCheck {
                    code: None,
                    measured: None,
                    deviation: None,
                    verdict: SheetVerdict::RenderOnly,
                    detail: None,
                },
            });
        }
    }

    stage("per-view dimensions");
    // ── Hole-table rows ───────────────────────────────────────────────────────
    for hole in &drawing.hole_sites {
        // The row as the dimension it inks: its oracle and its tolerance
        // come from the same ink the sheet prints.
        let (row, row_edit) = super::dimension_edit::hole_row_dimension(drawing, hole);
        let row_ink = super::dimension_edit::dimension_ink(&row, row_edit, drawing.document_unit);
        let row_oracle = value_oracle(&row, &row_ink, drawing);
        let mut live = hole_live_check(hole, &live_dims, row_oracle, depth_oracle(hole, drawing));
        if live.verdict == SheetVerdict::Consistent {
            if let Some(f) = &by_scheme {
                scheme_row_check(hole, &f.drafting, row_oracle, &mut live);
            }
        }
        let tolerance_check = tolerance_in_band(
            model,
            &row,
            row_edit,
            &row_ink,
            drawing.document_unit,
            row_oracle,
        );
        if let Some(check) = &tolerance_check {
            apply_tolerance_check(check, &row_ink.label, &mut live);
        }
        facts.push(SheetFact {
            kind: SheetFactKind::Hole,
            owner_view: drawing.axial_view_idx,
            // As inked: the row's size cell with the bore's tolerance.
            label: format!("{} {}", hole.tag, row_ink.label),
            value: Some(hole.diameter_mm),
            unit: "mm".to_string(),
            pid: None,
            face_ids: hole.face_entities.clone(),
            datum: hole.datum.clone(),
            tolerance: hole.tolerance.clone(),
            tolerance_check,
            live,
        });
    }

    stage("hole-table rows");
    // ── Round-part bolt circles ───────────────────────────────────────────────
    // The callout replaces the hole-table rows of its holes on the sheet, so
    // it carries their claims — size and depth — plus the ones a row never
    // made: every hole on the stated pitch circle, equally spaced, none gone.
    if let (Some(rp), Some(solid)) = (&drawing.round_part, solid_id) {
        for bc in &rp.bolt_circles {
            let finding =
                super::round_part::bolt_circle_live_check(model, solid, rp, bc, CERT_DIM_ORACLE_MM);
            facts.push(SheetFact {
                kind: SheetFactKind::BoltCircle,
                owner_view: drawing.axial_view_idx,
                label: format!("{} ON {}", bc.hole_label, bc.pcd_label),
                value: Some(bc.pcd),
                unit: "mm".to_string(),
                pid: None,
                face_ids: bc.holes.iter().flatten().copied().collect(),
                datum: None,
                tolerance: None,
                tolerance_check: None,
                live: LiveCheck {
                    code: finding.as_ref().map(|_| ReasonCode::FeatureChanged),
                    measured: None,
                    deviation: None,
                    verdict: if finding.is_none() {
                        SheetVerdict::Consistent
                    } else {
                        SheetVerdict::Stale
                    },
                    detail: finding,
                },
            });
        }
    }

    stage("bolt circles");
    // ── Hole stacks and patterns ──────────────────────────────────────────────
    // Every stack is a claim whether a table row or a pattern callout inks it:
    // its counterbore depth, countersink angle, THRU-ness and position are on
    // the sheet, so each is re-recognised and re-measured on the live model.
    if let (Some(hf), Some(solid)) = (&drawing.hole_features, solid_id) {
        for st in &hf.stacks {
            let finding =
                super::hole_features::hole_stack_live_check(model, solid, st, CERT_DIM_ORACLE_MM);
            facts.push(SheetFact {
                kind: SheetFactKind::HoleStack,
                owner_view: drawing.axial_view_idx,
                label: st.label(),
                value: Some(st.diameter),
                unit: "mm".to_string(),
                pid: None,
                face_ids: st.faces(),
                datum: None,
                tolerance: None,
                tolerance_check: None,
                live: LiveCheck {
                    code: finding.as_ref().map(|_| ReasonCode::FeatureChanged),
                    measured: None,
                    deviation: None,
                    verdict: if finding.is_none() {
                        SheetVerdict::Consistent
                    } else {
                        SheetVerdict::Stale
                    },
                    detail: finding,
                },
            });
        }
        for p in &hf.patterns {
            let finding = super::hole_features::hole_pattern_live_check(
                model,
                solid,
                hf,
                p,
                CERT_DIM_ORACLE_MM,
            );
            facts.push(SheetFact {
                kind: SheetFactKind::HolePattern,
                owner_view: drawing.axial_view_idx,
                label: p.label.clone(),
                value: Some(p.members.len() as f64),
                unit: String::new(),
                pid: None,
                face_ids: p
                    .members
                    .iter()
                    .filter_map(|&i| hf.stacks.get(i))
                    .flat_map(|s| s.faces())
                    .collect(),
                datum: None,
                tolerance: None,
                tolerance_check: None,
                live: LiveCheck {
                    code: finding.as_ref().map(|_| ReasonCode::FeatureChanged),
                    measured: None,
                    deviation: None,
                    verdict: if finding.is_none() {
                        SheetVerdict::Consistent
                    } else {
                        SheetVerdict::Stale
                    },
                    detail: finding,
                },
            });
        }
    }

    stage("hole stacks and patterns");
    // ── FCF blocks ────────────────────────────────────────────────────────────
    for fcf in &drawing.fcf_blocks {
        let live = fcf_live_check(model, fcf);
        facts.push(SheetFact {
            kind: SheetFactKind::Fcf,
            owner_view: Some(fcf.owner_view),
            label: fcf.full_text(),
            value: None,
            unit: String::new(),
            pid: fcf.feature_pid.clone(),
            face_ids: Vec::new(),
            datum: None,
            tolerance: None,
            tolerance_check: None,
            live,
        });
    }

    // ── Datum symbols ─────────────────────────────────────────────────────────
    for ds in &drawing.datum_symbols {
        let live = datum_symbol_live_check(model, solid_id, ds);
        facts.push(SheetFact {
            kind: SheetFactKind::DatumSymbol,
            owner_view: Some(ds.owner_view),
            label: format!("datum {}", ds.label),
            value: None,
            unit: String::new(),
            pid: ds.feature_pid.clone(),
            face_ids: Vec::new(),
            datum: None,
            tolerance: None,
            tolerance_check: None,
            live,
        });
    }

    // ── Section plane + cut-through (Slice 3) ─────────────────────────────────
    stage("FCF blocks and datum symbols");
    let mut section_cuts: Vec<SheetSectionCuts> = Vec::new();
    for section in &drawing.sections {
        let sec = &section.plane;
        let ct = solid_id.map(|s| {
            section_cut_through(model, s, sec, section.steps.as_ref(), &drawing.hole_sites)
        });
        let live = match &ct {
            Some(cut_through) => {
                section_live_check(model, solid_id, cut_through, &drawing.hole_sites)
            }
            None => LiveCheck {
                code: None,
                measured: None,
                deviation: None,
                verdict: SheetVerdict::Dangling,
                detail: None,
            },
        };
        facts.push(SheetFact {
            kind: SheetFactKind::Section,
            owner_view: Some(sec.section_view_idx),
            label: section.name(),
            value: None,
            unit: String::new(),
            pid: None,
            face_ids: Vec::new(),
            datum: None,
            tolerance: None,
            tolerance_check: None,
            live,
        });
        if let Some(through) = ct {
            section_cuts.push(SheetSectionCuts {
                letter: section.letter.clone(),
                through,
            });
        }
    }
    if let Some(refusal) = drawing
        .section_refusal
        .as_ref()
        .filter(|_| drawing.sections.is_empty())
    {
        // The section the part owes the sheet, not drawn: the sheet omits a
        // view of the model's internal features, and says why.
        facts.push(SheetFact {
            kind: SheetFactKind::Section,
            owner_view: None,
            label: "SECTION A-A (not drawn)".to_string(),
            value: None,
            unit: String::new(),
            pid: None,
            face_ids: refusal.faces.clone(),
            datum: None,
            tolerance: None,
            tolerance_check: None,
            live: LiveCheck {
                code: Some(ReasonCode::SectionUndecided),
                measured: None,
                deviation: None,
                verdict: SheetVerdict::Omitted,
                detail: Some(refusal.message.clone()),
            },
        });
    }

    // ── Chosen views that are no longer drawn ─────────────────────────────────
    for (id, authored) in &drawing.authored_views {
        if drawing.views.iter().any(|v| v.id.0 == *id) {
            continue;
        }
        facts.push(SheetFact {
            kind: SheetFactKind::AuthoredView,
            owner_view: None,
            label: format!("{} (not drawn)", authored.name()),
            value: None,
            unit: String::new(),
            pid: None,
            face_ids: Vec::new(),
            datum: None,
            tolerance: None,
            tolerance_check: None,
            live: LiveCheck {
                code: None,
                measured: None,
                deviation: None,
                verdict: SheetVerdict::Dangling,
                detail: Some(
                    "the faces it was drawn from are no longer on the part, or no longer make \
                     that view: remove it or draw it again"
                        .to_string(),
                ),
            },
        });
    }

    // ── Written notes: words, which nothing on the part can confirm ───────────
    for note in super::sheet_notes::printed(&drawing.sheet_notes) {
        facts.push(SheetFact {
            kind: SheetFactKind::Note,
            owner_view: None,
            label: note,
            value: None,
            unit: String::new(),
            pid: None,
            face_ids: Vec::new(),
            datum: None,
            tolerance: None,
            tolerance_check: None,
            live: LiveCheck {
                code: None,
                measured: None,
                deviation: None,
                verdict: SheetVerdict::RenderOnly,
                detail: Some("a written note: not checked against the part".to_string()),
            },
        });
    }

    // ── A location scheme the part cannot take ────────────────────────────────
    if let Some(why) = drawing
        .location_scheme
        .as_ref()
        .and_then(|s| s.not_applied.as_ref())
    {
        facts.push(SheetFact {
            kind: SheetFactKind::LocationScheme,
            owner_view: None,
            label: "location scheme (not applied)".to_string(),
            value: None,
            unit: String::new(),
            pid: None,
            face_ids: Vec::new(),
            datum: None,
            tolerance: None,
            tolerance_check: None,
            live: annotation_check(
                SheetVerdict::Dangling,
                Some(format!(
                    "{why}. The sheet is measured from the corner of the part instead: set the \
                     scheme again or clear it"
                )),
            ),
        });
    }

    // ── Edits whose dimension is gone ─────────────────────────────────────────
    // A tolerance, text or move authored on a dimension the sheet no longer
    // carries (its feature was consumed, the part was re-imported) is
    // reported, never moved to another dimension. A bare suppression is the
    // exception: it waives a dimension that is, by definition, not on the
    // sheet, and the omission walk below accounts for it.
    {
        let on_sheet: std::collections::HashSet<&str> = drawing
            .views
            .iter()
            .flat_map(|v| v.dimensions.iter())
            .filter_map(|d| d.key.as_deref())
            .collect();
        for (key, edit) in &drawing.dimension_edits {
            if on_sheet.contains(key.as_str()) {
                continue;
            }
            if edit.only_waiver() {
                continue;
            }
            // An added dimension that is not drawn is reported once, below,
            // with why it does not measure.
            if drawing.added_dimensions.contains_key(key) {
                continue;
            }
            let mut what: Vec<String> = Vec::new();
            if let Some(t) = &edit.tolerance {
                what.push(format!("a {} tolerance", t.kind()));
            }
            if !edit.prefix.is_empty() || !edit.suffix.is_empty() {
                what.push(format!(
                    "the text '{}'",
                    [edit.prefix.as_str(), edit.suffix.as_str()]
                        .iter()
                        .filter(|t| !t.is_empty())
                        .copied()
                        .collect::<Vec<_>>()
                        .join(" ... ")
                ));
            }
            if edit.text_shift_mm.is_some() {
                what.push("a move".to_string());
            }
            if let Some(n) = edit.decimals {
                what.push(format!("a precision of {n} places"));
            }
            if edit.inspection {
                what.push("an inspection oval".to_string());
            }
            if let Some(style) = edit.style {
                what.push(format!("a {style:?} style").to_lowercase());
            }
            if !edit.counted.is_empty() {
                what.push(format!("a count of {}", edit.counted.len() + 1));
            }
            if edit.uncounted {
                what.push("an undone count".to_string());
            }
            if what.is_empty() {
                what.push("a placement".to_string());
            }
            facts.push(SheetFact {
                kind: SheetFactKind::Dimension,
                owner_view: None,
                label: format!(
                    "{} authored on a dimension that is no longer on the sheet",
                    what.join(" and ")
                ),
                value: None,
                unit: String::new(),
                pid: Some(key.clone()),
                face_ids: Vec::new(),
                datum: None,
                tolerance: None,
                tolerance_check: None,
                live: LiveCheck {
                    code: None,
                    measured: None,
                    deviation: None,
                    verdict: SheetVerdict::Dangling,
                    detail: Some(
                        "the dimension this was authored on is gone; it is not moved to \
                         another one. Clear the edit, or author it again on the new dimension"
                            .to_string(),
                    ),
                },
            });
        }
        // An ADDED dimension the sheet does not draw: its face is gone (the
        // rebuild could not measure it), or its view was taken off. It is
        // reported, never dropped, never moved to another face.
        for (key, added) in &drawing.added_dimensions {
            if on_sheet.contains(key.as_str()) {
                continue;
            }
            let why = match super::added_dimension::live_measure(model, solid_id, drawing, added) {
                super::added_dimension::LiveMeasure::Refused(r) => r.message,
                super::added_dimension::LiveMeasure::Measured { label, .. } => format!(
                    "it measures {label} now but is not drawn: rebuild the sheet to draw it"
                ),
            };
            facts.push(SheetFact {
                kind: SheetFactKind::Dimension,
                owner_view: None,
                label: format!(
                    "added dimension {} on {} is not on the sheet",
                    added.id,
                    super::added_dimension::view_label(drawing, &added.view)
                ),
                value: None,
                unit: String::new(),
                pid: Some(key.clone()),
                face_ids: Vec::new(),
                datum: None,
                tolerance: None,
                tolerance_check: None,
                live: LiveCheck {
                    code: None,
                    measured: None,
                    deviation: None,
                    verdict: SheetVerdict::Dangling,
                    detail: Some(format!(
                        "{why}. Reattach it (drawing_reattach_dimension) or delete it \
                         (drawing_delete_added_dimension)"
                    )),
                },
            });
        }
    }

    // ── LIVE-SIDE WALK: what the model has and the sheet does not ─────────────
    facts.extend(omitted_bore_facts(solid_id, model, drawing, &live_dims));
    facts.extend(gdt_live_side_facts(solid_id, model, drawing));
    // Every model dimension no view states: thinned by the automatic
    // selection, not drawn by the layout, or suppressed by a named person.
    stage("section");
    let omissions = super::completeness::dimension_omissions(model, drawing);
    stage("dimension_omissions");
    for o in &omissions {
        let (verdict, label, detail) = match &o.waiver {
            // Suppressed by an agent (or a script): left off the sheet, but
            // not signed -- the sheet still owes it until a person signs.
            Some(w) if !w.is_signed() => (
                SheetVerdict::NotDimensioned,
                format!(
                    "{} not dimensioned on {}: suppressed by {}, awaiting a person",
                    o.label, o.view, w.by
                ),
                Some(if w.reason.trim().is_empty() {
                    format!("suppressed by {}, awaiting a person to sign", w.by)
                } else {
                    format!(
                        "suppressed by {}, awaiting a person to sign: {}",
                        w.by,
                        w.reason.trim()
                    )
                }),
            ),
            Some(w) => (
                SheetVerdict::Waived,
                format!(
                    "{} not dimensioned on {}: suppressed by {}",
                    o.label, o.view, w.by
                ),
                Some(if w.reason.trim().is_empty() {
                    format!("suppressed by {}", w.by)
                } else {
                    format!("suppressed by {}: {}", w.by, w.reason.trim())
                }),
            ),
            None => (
                SheetVerdict::NotDimensioned,
                format!("{} not dimensioned on {}", o.label, o.view),
                Some(o.reason.text().to_string()),
            ),
        };
        facts.push(SheetFact {
            kind: SheetFactKind::Omitted,
            owner_view: o.owner_view,
            label,
            value: Some(o.value),
            unit: o.unit.clone(),
            pid: o.pid.clone(),
            face_ids: o.entities.clone(),
            datum: None,
            tolerance: None,
            tolerance_check: None,
            live: LiveCheck {
                code: None,
                measured: Some(o.value),
                deviation: None,
                verdict,
                detail,
            },
        });
    }

    // ── Structured note: document unit + general tolerance ────────────────────
    {
        let unit_matches = drawing.document_unit == model.document_unit();
        let stated = drawing.stated_tolerance();
        facts.push(SheetFact {
            kind: SheetFactKind::Note,
            owner_view: None,
            // The general tolerance as stated: under a class its values depend
            // on size, so only a flat one is a single number.
            label: match &stated {
                Some((_, text)) => format!("general tolerance {text}"),
                None => "general tolerance to be confirmed".to_string(),
            },
            value: stated
                .as_ref()
                .filter(|(t, _)| t.iso_2768_class().is_none())
                .map(|(t, _)| t.linear_mm),
            unit: "mm".to_string(),
            pid: None,
            face_ids: Vec::new(),
            datum: None,
            tolerance: None,
            tolerance_check: None,
            live: LiveCheck {
                code: (!unit_matches).then_some(ReasonCode::UnitMismatch),
                measured: None,
                deviation: None,
                verdict: if unit_matches {
                    SheetVerdict::Consistent
                } else {
                    SheetVerdict::Stale
                },
                detail: if unit_matches {
                    None
                } else {
                    Some(format!(
                        "document unit: sheet {:?}, model {:?}",
                        drawing.document_unit,
                        model.document_unit()
                    ))
                },
            },
        });
    }

    // The profile ordinate table: every ordinate re-measured on the live
    // solid's own outline. A table the live part no longer has (the outline
    // gone, or no longer freeform) dangles; a value off by more than the
    // oracle is stale.
    if let Some(table) = &drawing.profile_table {
        let live = solid_id.and_then(|s| super::profile_table::measure_profile(model, s));
        let mut push = |label: String, sheet: f64, measured: Option<f64>| {
            let (verdict, deviation) = match measured {
                None => (SheetVerdict::Dangling, None),
                Some(m) => {
                    let dev = (m - sheet).abs();
                    (
                        if dev <= CERT_DIM_ORACLE_MM {
                            SheetVerdict::Consistent
                        } else {
                            SheetVerdict::Stale
                        },
                        Some(dev),
                    )
                }
            };
            facts.push(SheetFact {
                kind: SheetFactKind::ProfileOrdinate,
                owner_view: table.owner_view,
                label,
                value: Some(sheet),
                unit: "mm".to_string(),
                pid: None,
                face_ids: vec![table.face],
                datum: None,
                tolerance: None,
                tolerance_check: None,
                live: LiveCheck {
                    code: (verdict == SheetVerdict::Stale).then_some(ReasonCode::StaleValue),
                    measured,
                    deviation,
                    verdict,
                    detail: None,
                },
            });
        };
        push(
            "profile chord".to_string(),
            table.chord_mm,
            live.as_ref().map(|l| l.chord_mm),
        );
        for st in &table.stations {
            let at = live
                .as_ref()
                .and_then(|l| l.stations.iter().find(|s| s.percent == st.percent));
            push(
                format!("profile upper at {}% chord", st.percent),
                st.upper_mm,
                at.map(|s| s.upper_mm),
            );
            push(
                format!("profile lower at {}% chord", st.percent),
                st.lower_mm,
                at.map(|s| s.lower_mm),
            );
        }
    }

    // The drawn part itself: a sheet of a solid the model does not hold can
    // verify nothing, whatever its facts tally to.
    let missing_part = match solid_id {
        Some(s) if model.solids.get(s).is_none() => Some(format!(
            "the part this sheet was drawn from (solid {s}) is not in the model: \
             rebuild the part or reopen its document; no dimension on the sheet \
             can be checked or fixed until it is back"
        )),
        _ => None,
    };

    // Every unsound fact carries its reason code: the specific one a check
    // wrote where it decided the verdict, else the verdict's own.
    for f in &mut facts {
        if f.live.code.is_none() {
            f.live.code = ReasonCode::of_verdict(f.live.verdict, missing_part.is_some());
        }
    }
    let counts = VerdictCounts::tally(&facts);
    let tolerance_checks = ToleranceTally::tally(&facts);
    let sound = missing_part.is_none()
        && counts.stale == 0
        && counts.dangling == 0
        && counts.omitted == 0
        && counts.invalid == 0;
    let complete = counts.omitted == 0 && counts.not_dimensioned == 0;
    let omission_summary = super::completeness::omission_summary(&omissions);
    let (station_completeness, locations) = match (solid_id, &missing_part) {
        (Some(s), None) => {
            super::station_graph::sheet_reading(model, s, drawing, counted_table.as_deref())
        }
        _ => (None, None),
    };
    stage("station graph");
    SheetReadbackCertificate {
        facts,
        counts,
        sound,
        complete,
        omissions,
        omission_summary,
        quality,
        section_cuts,
        missing_part,
        station_completeness,
        locations,
        tolerance_checks,
    }
}

/// The number a linear or size dimension PRINTS must be the value it
/// carries, to the precision the document unit prints at: the
/// re-measurement checks the value, and a reader reads the label. A label
/// printing another number makes the fact `stale`, naming both. (CADGenBench
/// 125's sheet printed "76.96" over a length of 77; the fact read
/// consistent.) Kinds whose label states something else -- a chamfer's
/// "0.5 × 45°", a hole callout, an angle -- are not read here.
fn label_number_check(
    dim: &super::dimensioning::Dimension2d,
    unit: crate::units::LengthUnit,
    live: &mut LiveCheck,
) {
    if !matches!(
        dim.kind.as_str(),
        "length" | "extent" | "position" | "location" | "pitch" | "diameter" | "radius"
    ) {
        return;
    }
    let Some(shown) = printed_number(&dim.label) else {
        return;
    };
    let carried = dim.value / unit.per_mm();
    let places = i32::try_from(unit.precision()).unwrap_or(i32::MAX);
    let slack = 0.5 * 10f64.powi(-places) + 1e-9 * carried.abs().max(1.0);
    if (shown - carried).abs() <= slack {
        return;
    }
    if live.verdict == SheetVerdict::Consistent {
        live.verdict = SheetVerdict::Stale;
        live.code = Some(ReasonCode::LabelMismatch);
    }
    let note = format!(
        "the sheet prints {}, the dimension carries {}",
        dim.label,
        unit.format_len_bare(dim.value)
    );
    live.detail = Some(match live.detail.take() {
        Some(d) => format!("{d}; {note}"),
        None => note,
    });
}

/// The number a dimension label prints: past a count ("4× ") and any symbol
/// or axis letter in front ("Ø", "R", "X "), the first number.
fn printed_number(label: &str) -> Option<f64> {
    let times = '\u{00D7}';
    let rest = match label.find(times) {
        Some(i)
            if !label[..i].trim().is_empty()
                && label[..i].trim().chars().all(|c| c.is_ascii_digit()) =>
        {
            &label[i + times.len_utf8()..]
        }
        _ => label,
    };
    let start = rest.find(|c: char| c.is_ascii_digit())?;
    let number: String = rest[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    number.trim_end_matches('.').parse().ok()
}

/// The INK check of a dimension's authored content, written into `live`.
///
/// The measured value is checked by [`dimension_live_check`]; this checks
/// what stands beside it:
///
/// * a tolerance joined from the feature's size annotation (the GD&T
///   sidecar) is a SNAPSHOT on the sheet. It is compared with the annotation
///   the model carries now; a tolerance edited or removed on the model after
///   the sheet was built makes the fact `stale`, naming both;
/// * an ISO 286 class that does not resolve at the measured size is inked
///   without limits, and the fact is `stale` saying why (no limits are
///   invented);
/// * authored text is listed as not verified.
///
/// A verdict that is already worse than `consistent` is kept; only the
/// detail is added to.
fn dimension_ink_check(
    model: &BRepModel,
    dim: &super::dimensioning::Dimension2d,
    edit: Option<&super::dimension_edit::DimensionEdit>,
    ink: &super::dimension_edit::DimInk,
    oracle: f64,
    live: &mut LiveCheck,
) {
    use crate::gdt::model::{Annotation, ToleranceBound};
    let mut notes: Vec<String> = Vec::new();
    let mut stale = false;
    // The first reason the ink is stale, as a code.
    let mut cause: Option<ReasonCode> = None;

    // The feature tolerance is what is inked only when no tolerance is
    // authored on the dimension itself.
    let inks_feature_tolerance = edit.and_then(|e| e.tolerance.as_ref()).is_none();
    if let (true, Some(sheet)) = (inks_feature_tolerance, &dim.tolerance) {
        let live_annotation = sheet
            .feature_pid
            .as_deref()
            .and_then(parse_pid)
            .and_then(|pid| model.gdt.annotations(pid).get(sheet.annotation_index))
            .and_then(|a| match a {
                Annotation::Dimensional(dt) => Some(dt),
                _ => None,
            });
        match live_annotation {
            None => {
                stale = true;
                cause.get_or_insert(ReasonCode::StaleTolerance);
                notes.push(format!(
                    "tolerance: the sheet inks '{}', the model no longer carries it",
                    ink.label
                ));
            }
            Some(dt) => {
                let (kind, designation) = match &dt.bound {
                    ToleranceBound::PlusMinus { .. } => ("plus_minus", None),
                    ToleranceBound::Limits { .. } => ("limits", None),
                    ToleranceBound::Fit(fc) => ("fit", Some(fc.designation.clone())),
                };
                let now = dt.limit_range().map(|(lo, hi)| [lo, hi]);
                let same_limits = match (sheet.limits, now) {
                    (Some(a), Some(b)) => (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9,
                    (None, None) => true,
                    _ => false,
                };
                if kind != sheet.kind
                    || designation != sheet.designation
                    || !same_limits
                    || (dt.nominal - sheet.nominal).abs() > 1e-9
                {
                    stale = true;
                    cause.get_or_insert(ReasonCode::StaleTolerance);
                    let show = |l: Option<[f64; 2]>| match l {
                        Some([lo, hi]) => format!("{lo:.4}..{hi:.4}"),
                        None => "no limits".to_string(),
                    };
                    notes.push(format!(
                        "tolerance: the sheet inks '{}' (limits {}), the model now has {}",
                        ink.label,
                        show(sheet.limits),
                        show(now)
                    ));
                }
            }
        }
    }
    if let Some(why) = &ink.unresolved {
        stale = true;
        cause.get_or_insert(ReasonCode::FitUnresolved);
        notes.push(format!("tolerance: {why}"));
    }
    // A precision prints the value rounded: the number a reader reads must
    // still be the part's within the oracle (a length rounded to whole
    // millimetres can print a size the part does not have).
    if let Some(places) = edit.and_then(|e| e.decimals) {
        if let Some((shown, _)) = super::dimension_edit::label_value(&ink.label) {
            let unit = model.document_unit();
            let (carried, to_mm) = if dim.unit == "deg" {
                (dim.value, 1.0)
            } else {
                (dim.value / unit.per_mm(), unit.per_mm())
            };
            if (shown - carried).abs() * to_mm > oracle {
                stale = true;
                cause.get_or_insert(ReasonCode::LabelMismatch);
                notes.push(format!(
                    "precision: the sheet prints {shown} ({places} places), the part measures \
                     {carried:.4}"
                ));
            }
        }
    }
    // An angle's printed number IS its claim, and the number re-measured is
    // its value: a label that no longer states that value (to the places it
    // is written to) prints a number nothing checked.
    if dim.kind == "angle" {
        let states_value =
            super::dimension_edit::label_value(&dim.label).is_some_and(|(v, places)| {
                (v - dim.value).abs() <= 0.5 * 10f64.powi(-(places as i32)) + 1e-9
            });
        if !states_value {
            stale = true;
            cause.get_or_insert(ReasonCode::LabelMismatch);
            notes.push(format!(
                "label: the sheet prints '{}', which does not state its value {:.3}\u{00B0}",
                dim.label, dim.value
            ));
        }
    }
    if !ink.authored.is_empty() {
        notes.push(format!(
            "authored text, not verified: {}",
            ink.authored
                .iter()
                .map(|t| format!("'{t}'"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if stale && live.verdict == SheetVerdict::Consistent {
        live.verdict = SheetVerdict::Stale;
        live.code = cause;
    }
    if !notes.is_empty() {
        let mut all: Vec<String> = live.detail.take().into_iter().collect();
        all.extend(notes);
        live.detail = Some(all.join("; "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::dimensioning::auto_dimensions;
    use crate::drawing::types::{
        Drawing, ProjectedView, ProjectedViewId, ProjectionType, SheetSize, ViewExtent,
    };
    use crate::math::{Point3, Vector3};
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    /// A location record from the part corner `origin`, `value` along
    /// `direction`.
    fn located(pid: &str, value: f64, direction: [f64; 3], origin: [f64; 3]) -> DimensionRecord {
        DimensionRecord {
            id: pid.to_string(),
            kind: "position".to_string(),
            value,
            unit: "mm".to_string(),
            label: format!("X {value}"),
            entities: vec![1],
            anchor: [0.0; 3],
            direction,
            axis: Some([0.0, 0.0, 1.0]),
            pid: Some(pid.to_string()),
            datum: Some(crate::readable::dimensions::DatumDescriptor {
                kind: "part_corner".to_string(),
                name: "part corner".to_string(),
                origin,
            }),
        }
    }

    /// What a dimension PRINTS is what it carries. CADGenBench 125's sheet
    /// printed "76.96" over a length of 77 (a label scaled from a rounded
    /// number), and the fact read consistent: the certificate re-measured
    /// the value and never read the label. A printed number that is not the
    /// value to the unit's printed precision makes the fact stale, naming
    /// both; a count, a symbol or an axis letter in front of the number is
    /// read past, and kinds whose label states something else (a chamfer, a
    /// hole callout) are not read.
    ///
    /// Mutations: never compare -> the 76.96 fact stays consistent -> RED;
    /// read the count instead of the number -> "4× R5" reads 4 -> RED.
    #[test]
    fn a_dimension_prints_the_value_it_carries() {
        use crate::units::LengthUnit;
        let consistent = || LiveCheck {
            code: None,
            measured: Some(77.0),
            deviation: Some(0.0),
            verdict: SheetVerdict::Consistent,
            detail: None,
        };
        let dim = |kind: &str, label: &str, value: f64| {
            let mut d = auto_dimension_stub();
            d.kind = kind.to_string();
            d.label = label.to_string();
            d.value = value;
            d
        };
        let mm = LengthUnit::Millimetre;

        let mut live = consistent();
        label_number_check(&dim("length", "76.96", 77.0), mm, &mut live);
        assert_eq!(live.verdict, SheetVerdict::Stale, "{live:?}");
        let why = live.detail.unwrap_or_default();
        assert!(why.contains("76.96") && why.contains("77"), "{why}");

        for (kind, label, value) in [
            ("length", "77", 76.996),
            ("radius", "4\u{00D7} R5", 5.0),
            ("diameter", "\u{00D8}114", 114.0),
            ("position", "X 75", 75.0),
            ("pitch", "3\u{00D7} 25 (=75)", 25.0),
            ("chamfer", "0.5 \u{00D7} 45\u{00B0}", 0.5),
        ] {
            let mut live = consistent();
            label_number_check(&dim(kind, label, value), mm, &mut live);
            assert_eq!(
                live.verdict,
                SheetVerdict::Consistent,
                "{kind} {label}: {live:?}"
            );
        }
        let mut live = consistent();
        label_number_check(&dim("radius", "4\u{00D7} R5", 4.0), mm, &mut live);
        assert_eq!(live.verdict, SheetVerdict::Stale, "R5 is not 4: {live:?}");
        // In inches the number is the value converted, to the inch's places.
        let mut live = consistent();
        label_number_check(&dim("length", "1.000", 25.4), LengthUnit::Inch, &mut live);
        assert_eq!(live.verdict, SheetVerdict::Consistent, "{live:?}");
    }

    fn auto_dimension_stub() -> crate::drawing::dimensioning::Dimension2d {
        crate::drawing::dimensioning::Dimension2d {
            id: "d0".to_string(),
            kind: "length".to_string(),
            value: 0.0,
            unit: "mm".to_string(),
            label: String::new(),
            a: [0.0, 0.0],
            b: [0.0, 0.0],
            entities: Vec::new(),
            axis3: None,
            dir3: None,
            pid: None,
            datum: None,
            tolerance: None,
            key: None,
            members: Vec::new(),
            member_points: Vec::new(),
            chain_from: None,
        }
    }

    /// A chain is re-measured as the distance between its two features'
    /// live locations -- consistent when the sheet's number is that, stale
    /// when the model moved, each offset signed by its record's direction --
    /// and REFUSED (invalid, never consistent) when its two records do not
    /// share one datum and one axis: their offsets are then not on one line.
    ///
    /// Mutation: drop the same-datum test -> the cross-datum chain certifies
    /// -> RED.
    #[test]
    fn a_chain_is_the_distance_between_two_live_locations_from_one_datum() {
        let o = [0.0, 0.0, 0.0];
        let near = located("near", 35.5, [1.0, 0.0, 0.0], o);
        let far = located("far", 36.49, [1.0, 0.0, 0.0], o);
        let other_datum = located("other", 36.49, [1.0, 0.0, 0.0], [5.0, 0.0, 0.0]);
        let across = located("across", 36.49, [0.0, 1.0, 0.0], o);
        // A feature on the datum's other side: offset 2 along -X is -2.
        let behind = located("behind", 2.0, [-1.0, 0.0, 0.0], o);
        let live: HashMap<&str, &DimensionRecord> = [&near, &far, &other_datum, &across, &behind]
            .into_iter()
            .map(|r| (r.id.as_str(), r))
            .collect();
        let check = |pid: &str, anchor: &str, value: f64| {
            chain_live_check(
                &Some(pid.to_string()),
                anchor,
                value,
                &live,
                CERT_DIM_ORACLE_MM,
            )
        };
        let ok = check("far", "near", 0.99);
        assert_eq!(ok.verdict, SheetVerdict::Consistent, "{ok:?}");
        assert!(
            (ok.measured.unwrap_or(f64::NAN) - 0.99).abs() < 1e-9,
            "{ok:?}"
        );
        assert_eq!(check("far", "near", 1.5).verdict, SheetVerdict::Stale);
        let signed = check("near", "behind", 37.5);
        assert_eq!(signed.verdict, SheetVerdict::Consistent, "{signed:?}");
        assert_eq!(check("other", "near", 0.99).verdict, SheetVerdict::Invalid);
        assert_eq!(check("across", "near", 0.99).verdict, SheetVerdict::Invalid);
        assert_eq!(check("gone", "near", 0.99).verdict, SheetVerdict::Dangling);
        let unprovenanced = chain_live_check(&None, "near", 0.99, &live, CERT_DIM_ORACLE_MM);
        assert_eq!(unprovenanced.verdict, SheetVerdict::Unprovenanced);
    }

    fn sid(g: GeometryId) -> SolidId {
        match g {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        }
    }

    /// Build a bare cylinder with a durable PID lineage (event key set) at
    /// `radius`, returning the model + solid id.
    fn cylinder_model(key: &str, radius: f64) -> (BRepModel, SolidId) {
        let mut m = BRepModel::new();
        m.set_event_key(Some(key.to_string()));
        let s = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, radius, 40.0)
            .expect("cyl"));
        m.set_event_key(None);
        (m, s)
    }

    /// A minimal single-view drawing carrying the analytic dimensions of the
    /// solid (each Dimension2d now carries its `pid`).
    fn drawing_of(model: &BRepModel, solid: SolidId, part: uuid::Uuid) -> Drawing {
        let dims = auto_dimensions(model, solid, ProjectionType::Front);
        let view = ProjectedView {
            id: ProjectedViewId::new(),
            name: "FRONT".to_string(),
            projection: ProjectionType::Front,
            source: ViewSource::Part {
                part_id: part,
                solid_id: solid,
            },
            position_mm: [100.0, 100.0],
            scale: 1.0,
            polylines: Vec::new(),
            extent: ViewExtent::empty(),
            dimensions: dims,
            centerlines: Vec::new(),
            thread_marks: Vec::new(),
            hidden_polylines: Vec::new(),
            circles: Vec::new(),
            hidden_circles: Vec::new(),
            ellipses: Vec::new(),
            hidden_ellipses: Vec::new(),
            show_hidden: true,
            shaded_raster: None,
            hatch_polylines: Vec::new(),
            polyline_sources: Vec::new(),
        };
        let mut d = Drawing::new("cert-fixture", SheetSize::A3);
        d.add_view(view);
        d
    }

    /// Every dimension on a freshly-built sheet has a resolving PID and a
    /// `consistent` live check — the sheet is TRUE of the model it came from.
    #[test]
    fn fresh_sheet_dimensions_are_consistent_and_provenanced() {
        let (m, s) = cylinder_model("cyl-a", 10.0);
        let d = drawing_of(&m, s, uuid::Uuid::nil());
        let cert = certify_drawing(&m, &d);

        let dim_facts: Vec<&SheetFact> = cert
            .facts
            .iter()
            .filter(|f| f.kind == SheetFactKind::Dimension)
            .collect();
        assert!(!dim_facts.is_empty(), "cylinder must produce dimensions");
        // At least the Ø20 diameter fact must be provenanced + consistent.
        let dia = dim_facts
            .iter()
            .find(|f| f.value.map(|v| (v - 20.0).abs() < 1e-6).unwrap_or(false))
            .expect("Ø20 diameter fact present");
        assert!(dia.pid.is_some(), "diameter fact must carry a PID: {dia:?}");
        assert_eq!(
            dia.live.verdict,
            SheetVerdict::Consistent,
            "fresh diameter must be consistent: {dia:?}"
        );
        assert!(cert.sound, "a fresh sheet must be sound: {:?}", cert.counts);
    }

    /// MUTATION GATE (a): the bore MOVED (same lineage, larger radius) → the
    /// diameter fact must flip to `stale`, carrying the new measured value.
    /// Reverting to the original model must restore `consistent` — proving the
    /// verdict tracks the model, not a memorised answer.
    #[test]
    fn moved_feature_reports_stale() {
        let (m_a, s_a) = cylinder_model("cyl-x", 10.0);
        let d = drawing_of(&m_a, s_a, uuid::Uuid::nil());

        // A second model with the SAME event-key lineage (→ same PIDs) but a
        // LARGER radius: the durable dimension PID is radius-independent, so the
        // sheet's Ø20 fact re-measures against Ø24 → stale.
        let (m_b, _s_b) = cylinder_model("cyl-x", 12.0);
        let cert = certify_drawing(&m_b, &d);
        let dia = cert
            .facts
            .iter()
            .find(|f| {
                f.kind == SheetFactKind::Dimension
                    && f.value.map(|v| (v - 20.0).abs() < 1e-6).unwrap_or(false)
            })
            .expect("Ø20 fact");
        assert_eq!(
            dia.live.verdict,
            SheetVerdict::Stale,
            "a moved feature must report stale: {dia:?}"
        );
        assert_eq!(
            dia.live.measured.map(|v| (v - 24.0).abs() < 1e-6),
            Some(true),
            "stale fact must carry the NEW measured value (Ø24): {dia:?}"
        );
        assert!(!cert.sound, "a stale sheet is not sound");

        // Revert (certify against the original model) → consistent again.
        let cert_a = certify_drawing(&m_a, &d);
        let dia_a = cert_a
            .facts
            .iter()
            .find(|f| {
                f.kind == SheetFactKind::Dimension
                    && f.value.map(|v| (v - 20.0).abs() < 1e-6).unwrap_or(false)
            })
            .expect("Ø20 fact");
        assert_eq!(
            dia_a.live.verdict,
            SheetVerdict::Consistent,
            "reverting the mutation restores consistent"
        );
    }

    /// MUTATION GATE (b): the feature's PID is consumed (removed from the
    /// inverse map) → the diameter fact must flip to `dangling` (its durable
    /// identity no longer resolves), never a fabricated pass.
    #[test]
    fn consumed_feature_reports_dangling() {
        let (mut m, s) = cylinder_model("cyl-d", 10.0);
        let d = drawing_of(&m, s, uuid::Uuid::nil());
        // The Ø20 diameter fact (a FEATURE dim naming its face — face_ids
        // non-empty, unlike the whole-part extents) must be provenanced BEFORE
        // the mutation.
        let is_diameter = |f: &&SheetFact| {
            f.kind == SheetFactKind::Dimension
                && !f.face_ids.is_empty()
                && f.value.map(|v| (v - 20.0).abs() < 1e-6).unwrap_or(false)
        };
        let cert0 = certify_drawing(&m, &d);
        let dia0 = cert0.facts.iter().find(is_diameter).expect("Ø20 fact");
        assert!(
            dia0.pid.is_some(),
            "diameter must be provenanced pre-mutation"
        );
        assert_eq!(dia0.live.verdict, SheetVerdict::Consistent);

        // Consume the bore FACE: strip the forward + inverse face-PID maps so
        // the diameter's durable identity no longer resolves in the re-measured
        // table (the sheet-side analogue of `DatumResolution::Dangling`).
        m.face_pids.clear();
        m.pid_to_face.clear();
        let cert = certify_drawing(&m, &d);
        let dia = cert.facts.iter().find(is_diameter).expect("Ø20 fact");
        assert_eq!(
            dia.live.verdict,
            SheetVerdict::Dangling,
            "a consumed feature's dimension must dangle: {dia:?}"
        );
        assert!(!cert.sound, "a dangling sheet is not sound");
    }

    /// A sheet dimension with NO PID (pre-#55 / PID-less feature) reports
    /// `unprovenanced` — an honest absence, never a fabricated identity.
    #[test]
    fn pidless_dimension_reports_unprovenanced() {
        // Strip ALL PID maps (face + solid) BEFORE deriving the sheet, so
        // `auto_dimensions` mints `pid: None` on every callout — modelling a
        // pre-PID solid / an op that does not yet mint PID lineage.
        let (mut m, s) = cylinder_model("cyl-u", 10.0);
        m.face_pids.clear();
        m.pid_to_face.clear();
        m.solid_pids.clear();
        let d = drawing_of(&m, s, uuid::Uuid::nil());
        let cert = certify_drawing(&m, &d);
        let dia = cert
            .facts
            .iter()
            .find(|f| {
                f.kind == SheetFactKind::Dimension
                    && f.value.map(|v| (v - 20.0).abs() < 1e-6).unwrap_or(false)
            })
            .expect("Ø20 fact");
        assert!(dia.pid.is_none(), "PID-less feature has no PID");
        assert_eq!(dia.live.verdict, SheetVerdict::Unprovenanced);
    }

    /// A section the part owes the sheet but that cannot be decided (an
    /// occlusion ray behind the cut meets a face no ray solver reads -- here
    /// the walls parallel to the cut put on a surface of revolution of a
    /// polyline profile)
    /// is not dropped without a word: the sheet records the refusal
    /// (`section_refusal`, naming the face) and its certificate reports the
    /// section OMITTED with code `section_undecided`, unrotated and turned.
    #[test]
    fn an_undecided_section_is_reported_not_dropped() {
        use crate::drawing::dimensioning::standard_drawing_auto;
        use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
        use crate::primitives::surface::{Plane, Surface, SurfaceOfRevolution};
        let turned = crate::math::Matrix4::rotation_axis(
            Point3::new(5.0, 5.0, 5.0),
            Vector3::new(0.3, -0.7, 0.5),
            0.83,
        )
        .expect("turn");
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned),
        ] {
            let mut m = BRepModel::new();
            let plate = sid(TopologyBuilder::new(&mut m)
                .create_box_3d(40.0, 40.0, 20.0)
                .expect("plate"));
            let bore = sid(TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(0.0, 0.0, -20.0), Vector3::Z, 5.0, 80.0)
                .expect("bore"));
            let part = boolean_operation(
                &mut m,
                plate,
                bore,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .expect("difference");
            crate::operations::transform::transform_solid(
                &mut m,
                part,
                pose,
                crate::operations::transform::TransformOptions::default(),
            )
            .expect("pose");
            // Drawn as the drawing route draws: squared to the part's frame.
            let _ = crate::drawing::frame_for_drawing(&mut m, part);
            let mut drawing = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("sheet");
            assert!(
                !drawing.sections.is_empty(),
                "{pose_name}: fixture: the bored plate is sectioned"
            );
            // The plate's side walls parallel to the cut, put on a surface no
            // ray solver reads: each the same plane, as a two-point polyline
            // square to an axis along the wall's normal, revolved about it (a
            // disc covering the wall). The cut does not reach them; the rays
            // from the cut to the edges behind it do.
            let sec = drawing.sections.first().expect("section").plane;
            let cut_n = Vector3::new(sec.normal[0], sec.normal[1], sec.normal[2]);
            let walls: Vec<(u32, crate::primitives::surface::Plane)> = m
                .faces
                .iter()
                .filter_map(|(id, f)| {
                    let p = m
                        .surfaces
                        .get(f.surface_id)?
                        .as_any()
                        .downcast_ref::<Plane>()?;
                    (p.normal.dot(&cut_n).abs() > 0.999).then(|| (id, p.clone()))
                })
                .collect();
            assert_eq!(
                walls.len(),
                2,
                "{pose_name}: fixture: two walls parallel to the cut"
            );
            let mut swapped = Vec::new();
            for (wall, plane) in walls {
                let radial = plane.normal.perpendicular().normalize().expect("unit");
                let rev = SurfaceOfRevolution::new(
                    plane.origin,
                    plane.normal,
                    Box::new(
                        crate::primitives::curve::Polyline::new(vec![
                            plane.origin,
                            plane.origin + radial * 500.0,
                        ])
                        .expect("profile"),
                    ),
                    std::f64::consts::TAU,
                )
                .expect("revolution");
                let probe = plane.origin + radial * 3.0;
                let (u, v) = rev
                    .closest_point(&probe, crate::math::Tolerance::default())
                    .expect("foot");
                let flip = rev.normal_at(u, v).expect("n").dot(&plane.normal) < 0.0;
                let new_surface = m.surfaces.add(Box::new(rev));
                if let Some(f) = m.faces.get_mut(wall) {
                    f.surface_id = new_surface;
                    if flip {
                        f.orientation = match f.orientation {
                            crate::primitives::face::FaceOrientation::Forward => {
                                crate::primitives::face::FaceOrientation::Backward
                            }
                            crate::primitives::face::FaceOrientation::Backward => {
                                crate::primitives::face::FaceOrientation::Forward
                            }
                        };
                    }
                }
                swapped.push(wall);
            }
            // Re-attach the section on the changed model.
            if let Some(sec) = drawing.sections.pop() {
                if sec.plane.section_view_idx < drawing.views.len() {
                    drawing.views.remove(sec.plane.section_view_idx);
                }
            }
            let dims = crate::drawing::arcs::drafting_dimensions(&m, part);
            crate::drawing::dimensioning::attach_section_view(
                &m,
                part,
                &mut drawing,
                &dims,
                None,
                None,
            );
            assert!(
                drawing.sections.is_empty(),
                "{pose_name}: an undecided section is not drawn"
            );
            let refusal = drawing
                .section_refusal
                .clone()
                .expect("the sheet records the refusal");
            assert!(
                refusal.faces.iter().any(|f| swapped.contains(f)),
                "{pose_name}: names a changed wall: {refusal:?}"
            );
            println!("{pose_name}: {}", refusal.message);
            let cert = certify_drawing(&m, &drawing);
            let fact = cert
                .facts
                .iter()
                .find(|f| f.kind == SheetFactKind::Section)
                .expect("the certificate reports the section");
            assert_eq!(fact.live.verdict, SheetVerdict::Omitted, "{pose_name}");
            assert_eq!(
                fact.live.code,
                Some(ReasonCode::SectionUndecided),
                "{pose_name}"
            );
        }
    }

    /// R2.3: the cut itself undecidable. The bore wall the section passes
    /// through put on a surface that stops 8 short of the wall's own edges
    /// (the same cylinder, a short two-point polyline revolved about the
    /// bore's axis): the wall's piece of the cut has no curve to run along,
    /// and the section used to come back with no caps, so the sheet dropped
    /// SECTION A-A without a word. The sheet now
    /// records the refusal naming the wall, and the certificate reports the
    /// section OMITTED, `section_undecided`; unrotated and turned.
    #[test]
    fn a_section_through_a_wall_it_cannot_cut_is_reported_not_dropped() {
        use crate::drawing::dimensioning::standard_drawing_auto;
        use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
        use crate::primitives::surface::{Cylinder, Surface, SurfaceOfRevolution};
        let turned = crate::math::Matrix4::rotation_axis(
            Point3::new(5.0, 5.0, 5.0),
            Vector3::new(0.3, -0.7, 0.5),
            0.83,
        )
        .expect("turn");
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned),
        ] {
            let mut m = BRepModel::new();
            let plate = sid(TopologyBuilder::new(&mut m)
                .create_box_3d(40.0, 40.0, 20.0)
                .expect("plate"));
            let bore = sid(TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(0.0, 0.0, -20.0), Vector3::Z, 5.0, 80.0)
                .expect("bore"));
            let part = boolean_operation(
                &mut m,
                plate,
                bore,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .expect("difference");
            crate::operations::transform::transform_solid(
                &mut m,
                part,
                pose,
                crate::operations::transform::TransformOptions::default(),
            )
            .expect("pose");
            let _ = crate::drawing::frame_for_drawing(&mut m, part);
            let mut drawing = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("sheet");
            assert!(
                !drawing.sections.is_empty(),
                "{pose_name}: fixture: the bored plate is sectioned"
            );
            let walls: Vec<(u32, Cylinder)> = m
                .faces
                .iter()
                .filter_map(|(id, f)| {
                    let c = m
                        .surfaces
                        .get(f.surface_id)?
                        .as_any()
                        .downcast_ref::<Cylinder>()?;
                    Some((id, c.clone()))
                })
                .collect();
            assert_eq!(walls.len(), 1, "{pose_name}: fixture: one bore wall");
            let mut swapped = Vec::new();
            for (wall, cyl) in walls {
                let foot = cyl.origin + cyl.ref_dir * cyl.radius;
                // Half way along the wall, wherever the cylinder's origin is.
                let along: Vec<f64> = m
                    .faces
                    .get(wall)
                    .and_then(|f| m.loops.get(f.outer_loop))
                    .map(|l| l.edges.clone())
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|e| m.edges.get(*e)?.evaluate(0.5, &m.curves).ok())
                    .map(|p| (p - foot).dot(&cyl.axis))
                    .collect();
                let (lo, hi) = along
                    .iter()
                    .fold((f64::MAX, f64::MIN), |(l, h), &x| (l.min(x), h.max(x)));
                let mid = foot + cyl.axis * (0.5 * (lo + hi));
                let rev = SurfaceOfRevolution::new(
                    cyl.origin,
                    cyl.axis,
                    Box::new(
                        crate::primitives::curve::Polyline::new(vec![
                            mid - cyl.axis * 2.0,
                            mid + cyl.axis * 2.0,
                        ])
                        .expect("profile"),
                    ),
                    std::f64::consts::TAU,
                )
                .expect("revolution");
                let (u, v) = rev
                    .closest_point(&foot, crate::math::Tolerance::default())
                    .expect("foot");
                let flip = rev.normal_at(u, v).expect("n").dot(&cyl.ref_dir) < 0.0;
                let new_surface = m.surfaces.add(Box::new(rev));
                if let Some(f) = m.faces.get_mut(wall) {
                    f.surface_id = new_surface;
                    if flip {
                        f.orientation = match f.orientation {
                            crate::primitives::face::FaceOrientation::Forward => {
                                crate::primitives::face::FaceOrientation::Backward
                            }
                            crate::primitives::face::FaceOrientation::Backward => {
                                crate::primitives::face::FaceOrientation::Forward
                            }
                        };
                    }
                }
                swapped.push(wall);
            }
            if let Some(sec) = drawing.sections.pop() {
                if sec.plane.section_view_idx < drawing.views.len() {
                    drawing.views.remove(sec.plane.section_view_idx);
                }
            }
            let dims = crate::drawing::arcs::drafting_dimensions(&m, part);
            crate::drawing::dimensioning::attach_section_view(
                &m,
                part,
                &mut drawing,
                &dims,
                None,
                None,
            );
            assert!(
                drawing.sections.is_empty(),
                "{pose_name}: an undecided cut is not drawn"
            );
            let refusal = drawing
                .section_refusal
                .clone()
                .expect("the sheet records the refusal, not a silent drop");
            println!("{pose_name}: {}", refusal.message);
            assert!(
                refusal.faces.contains(&swapped[0]),
                "{pose_name}: names the bore wall {}: {refusal:?}",
                swapped[0]
            );
            let cert = certify_drawing(&m, &drawing);
            let fact = cert
                .facts
                .iter()
                .find(|f| f.kind == SheetFactKind::Section)
                .expect("the certificate reports the section");
            assert_eq!(fact.live.verdict, SheetVerdict::Omitted, "{pose_name}");
            assert_eq!(
                fact.live.code,
                Some(ReasonCode::SectionUndecided),
                "{pose_name}"
            );
            assert!(
                swapped.iter().all(|w| fact.face_ids.contains(w)),
                "{pose_name}: the fact names the wall: {:?}",
                fact.face_ids
            );
        }
    }

    /// SLICE 3: a sheet's SECTION certifies its cut-through list, and a bore
    /// RE-DRILLED larger after the sheet was built flips the Section fact to
    /// `stale` (the plane still cuts material, but the bore diameter moved).
    #[test]
    fn re_drilled_bore_makes_section_stale() {
        use crate::drawing::dimensioning::standard_drawing_auto;
        use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};

        // Build a plate with a Ø10 THROUGH bore, then its standard sheet — this
        // populates the hole table AND attaches SECTION A-A through the bore.
        fn bored_plate(radius: f64) -> (BRepModel, SolidId) {
            let mut m = BRepModel::new();
            m.set_event_key(Some("plate-bore".to_string()));
            let plate = sid(TopologyBuilder::new(&mut m)
                .create_box_3d(40.0, 40.0, 20.0)
                .expect("plate"));
            let bore = sid(TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(0.0, 0.0, -20.0), Vector3::Z, radius, 80.0)
                .expect("bore"));
            let part = boolean_operation(
                &mut m,
                plate,
                bore,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .expect("difference");
            m.set_event_key(None);
            (m, part)
        }

        let (m_a, s_a) = bored_plate(5.0);
        let drawing = standard_drawing_auto(&m_a, s_a, uuid::Uuid::nil()).expect("sheet");
        assert!(
            !drawing.sections.is_empty(),
            "a bored plate must carry SECTION A-A"
        );

        // Fresh: section consistent, cut-through lists the bore.
        let cert_a = certify_drawing(&m_a, &drawing);
        let sec_a = cert_a
            .facts
            .iter()
            .find(|f| f.kind == SheetFactKind::Section)
            .expect("section fact");
        assert_eq!(
            sec_a.live.verdict,
            SheetVerdict::Consistent,
            "fresh section must be consistent: {sec_a:?}"
        );
        let ct = cert_a
            .section_cuts
            .first()
            .map(|c| &c.through)
            .expect("cut-through present on a sectioned sheet");
        assert!(
            ct.cuts.iter().any(|c| c.kind == SectionCutKind::Bore),
            "cut-through must list the bore: {ct:?}"
        );

        // Re-drill: same construction/lineage, bore now Ø16. Certify the ORIGINAL
        // sheet (still says Ø10) against the widened model.
        let (m_b, _s_b) = bored_plate(8.0);
        let cert_b = certify_drawing(&m_b, &drawing);
        let sec_b = cert_b
            .facts
            .iter()
            .find(|f| f.kind == SheetFactKind::Section)
            .expect("section fact");
        assert_eq!(
            sec_b.live.verdict,
            SheetVerdict::Stale,
            "a re-drilled bore must make the section stale: {sec_b:?}"
        );
        assert!(!cert_b.sound, "a stale section makes the sheet unsound");
    }

    // ── Slice 4: tolerance binding ────────────────────────────────────────────

    /// Build a 40×40×20 plate with a Ø10 THROUGH bore, ensure the bore face
    /// carries a PID, and return `(model, part, bore_face_id, bore_pid)`.
    fn bored_plate_with_bore_pid() -> (BRepModel, SolidId, u32, PersistentId) {
        use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
        use crate::readable::bore_face_ids;
        let mut m = BRepModel::new();
        let plate = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 20.0)
            .expect("plate"));
        let bore = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -20.0), Vector3::Z, 5.0, 80.0)
            .expect("bore"));
        let part = boolean_operation(
            &mut m,
            plate,
            bore,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("difference");
        let bore_fid = *bore_face_ids(&m, part).iter().next().expect("a bore face");
        // Ensure the bore face resolves by PID (seed one if the boolean did not
        // mint lineage) so an annotation can be authored on it.
        let pid = m.face_pids.get(&bore_fid).copied().unwrap_or_else(|| {
            let p = PersistentId::root(b"slice4-bore-face");
            m.face_pids.insert(bore_fid, p);
            m.pid_to_face.insert(p, bore_fid);
            p
        });
        (m, part, bore_fid, pid)
    }

    /// A Ø±0.05 size tolerance authored on the bore face is JOINED to the sheet's
    /// hole row — "the toleranced diameter of the bore" answers with resolved
    /// limits + provenance.
    #[test]
    fn bore_diameter_carries_authored_tolerance_limits() {
        use crate::drawing::dimensioning::standard_drawing_auto;
        use crate::gdt::model::{Annotation, DimensionalTolerance};

        let (mut m, part, _bore_fid, pid) = bored_plate_with_bore_pid();
        m.gdt.attach(
            pid,
            Annotation::Dimensional(DimensionalTolerance::symmetric(10.0, 0.05)),
        );
        let drawing = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("sheet");

        // The hole row must now carry the tolerance with resolved limits.
        let hole = drawing
            .hole_sites
            .iter()
            .find(|h| h.tolerance.is_some())
            .expect("a hole row must carry the authored tolerance");
        let tref = hole.tolerance.as_ref().expect("tolerance");
        assert_eq!(tref.kind, "plus_minus");
        assert!(
            tref.feature_pid.is_some(),
            "tolerance names its feature PID"
        );
        let [lo, hi] = tref.limits.expect("plus_minus resolves numeric limits");
        assert!(
            (lo - 9.95).abs() < 1e-6 && (hi - 10.05).abs() < 1e-6,
            "Ø10 ±0.05 must resolve to [9.95, 10.05]: {tref:?}"
        );

        // And the certificate's Hole fact surfaces it.
        let cert = certify_drawing(&m, &drawing);
        let hole_fact = cert
            .facts
            .iter()
            .find(|f| f.kind == SheetFactKind::Hole && f.tolerance.is_some())
            .expect("hole fact carries tolerance");
        assert!(hole_fact.tolerance.as_ref().unwrap().limits.is_some());
    }

    /// An ISO 286 FIT class outside the tabulated set must answer *designation
    /// without limits* — the numeric envelope is NOT fabricated (the honesty
    /// pass-through of `DimensionalTolerance::limit_range`).
    #[test]
    fn fit_class_tolerance_refuses_fabricated_limits() {
        use crate::drawing::dimensioning::standard_drawing_auto;
        use crate::gdt::model::{Annotation, DimensionalTolerance};

        let (mut m, part, _bore_fid, pid) = bored_plate_with_bore_pid();
        m.gdt.attach(
            pid,
            Annotation::Dimensional(DimensionalTolerance::fit(10.0, "za6")),
        );
        let drawing = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("sheet");

        let hole = drawing
            .hole_sites
            .iter()
            .find(|h| h.tolerance.is_some())
            .expect("hole row carries the fit tolerance");
        let tref = hole.tolerance.as_ref().expect("tolerance");
        assert_eq!(tref.kind, "fit");
        assert_eq!(
            tref.designation.as_deref(),
            Some("za6"),
            "fit designation is disclosed: {tref:?}"
        );
        assert!(
            tref.limits.is_none(),
            "an unresolved fit must NOT fabricate numeric limits: {tref:?}"
        );
    }

    /// The raster pictorial is refused (`render_only`) — the certificate never
    /// answers a numeric question from pixels.
    #[test]
    fn raster_is_render_only() {
        use crate::drawing::types::ShadedRaster;
        let (m, s) = cylinder_model("cyl-r", 10.0);
        let mut d = drawing_of(&m, s, uuid::Uuid::nil());
        d.views[0].shaded_raster = Some(ShadedRaster {
            png_base64: "AA==".to_string(),
            px_width: 1,
            px_height: 1,
        });
        let cert = certify_drawing(&m, &d);
        let raster = cert
            .facts
            .iter()
            .find(|f| f.kind == SheetFactKind::RenderOnly)
            .expect("render-only raster fact");
        assert_eq!(raster.live.verdict, SheetVerdict::RenderOnly);
        assert!(
            raster.value.is_none(),
            "a render-only fact carries no numeric answer"
        );
    }

    // ── Task 17: depth honesty + the one-way certificate ──────────────────────

    /// A hand-built hole row, so the depth live-check can be exercised against a
    /// dimension table under test control.
    fn hole_row(face_entities: Vec<u32>, dia: f64, depth_mm: Option<f64>, thru: bool) -> HoleSite {
        HoleSite {
            tag: "A1".to_string(),
            group: "A".to_string(),
            diameter_mm: dia,
            x_label: "\u{2014}".to_string(),
            y_label: "\u{2014}".to_string(),
            x_mm: 0.0,
            y_mm: 0.0,
            dia_label: format!("\u{00D8}{dia:.2}"),
            depth_label: if thru {
                "THRU".to_string()
            } else {
                "\u{2014}".to_string()
            },
            is_through: thru,
            depth_mm,
            axial_centre: None,
            world_centre: None,
            face_entities,
            datum: None,
            tolerance: None,
            axis: None,
            diameter_id: String::new(),
        }
    }

    fn rec(kind: &str, value: f64, fid: u32) -> DimensionRecord {
        DimensionRecord {
            id: format!("{kind}-{fid}"),
            kind: kind.to_string(),
            value,
            unit: "mm".to_string(),
            label: format!("{kind} {value:.2}"),
            entities: vec![fid],
            anchor: [0.0, 0.0, 0.0],
            direction: [0.0, 0.0, 1.0],
            axis: Some([0.0, 0.0, 1.0]),
            pid: None,
            datum: None,
        }
    }

    /// HONESTY GATE (Task 17a): the live check re-measures DEPTH as well as
    /// diameter. A row claiming THRU on a bore the model measures no depth for
    /// is not `consistent` — the sheet asserts a fact the kernel cannot
    /// corroborate, and the certificate must say so rather than pass the
    /// diameter and stay silent about the claim beside it.
    ///
    /// Mutation: drop the depth arm from `hole_live_check` → every assertion
    /// below that is not `Consistent` goes RED.
    #[test]
    fn hole_row_claiming_thru_on_an_unmeasured_bore_is_not_consistent() {
        // The model measures the bore's DIAMETER but no length for it.
        let live = vec![rec("diameter", 10.0, 7)];

        let claims_thru = hole_row(vec![7], 10.0, None, true);
        let check = hole_live_check(&claims_thru, &live, CERT_DIM_ORACLE_MM, CERT_DIM_ORACLE_MM);
        assert_ne!(
            check.verdict,
            SheetVerdict::Consistent,
            "a THRU claim with no measured depth is not a certified fact: {check:?}"
        );
        assert_eq!(
            check.verdict,
            SheetVerdict::Stale,
            "the sheet's ink outruns the model — that is stale, not an absence: {check:?}"
        );

        // The honest sibling: the same bore rendered "\u{2014}" claims nothing,
        // so nothing about it is stale.
        let claims_nothing = hole_row(vec![7], 10.0, None, false);
        assert_eq!(
            hole_live_check(
                &claims_nothing,
                &live,
                CERT_DIM_ORACLE_MM,
                CERT_DIM_ORACLE_MM
            )
            .verdict,
            SheetVerdict::Consistent,
            "an unmeasured depth honestly rendered as unknown asserts nothing"
        );

        // A row whose recorded depth still matches the model is consistent; one
        // whose bore was re-drilled deeper is stale, carrying the new number.
        let live_deep = vec![rec("diameter", 10.0, 7), rec("length", 20.0, 7)];
        assert_eq!(
            hole_live_check(
                &hole_row(vec![7], 10.0, Some(20.0), true),
                &live_deep,
                CERT_DIM_ORACLE_MM,
                CERT_DIM_ORACLE_MM
            )
            .verdict,
            SheetVerdict::Consistent,
            "a corroborated THRU row is consistent"
        );
        let moved = hole_live_check(
            &hole_row(vec![7], 10.0, Some(6.0), false),
            &live_deep,
            CERT_DIM_ORACLE_MM,
            CERT_DIM_ORACLE_MM,
        );
        assert_eq!(
            moved.verdict,
            SheetVerdict::Stale,
            "a blind row on a bore now 20 mm deep is stale ink: {moved:?}"
        );
        // The finding is the DEPTH, but this fact's numbers are the DIAMETER's:
        // a reader handed measured=20.0 beside a label reading "Ø10.00" would
        // conclude the bore was re-drilled, which nothing measured. The
        // quantity a fact reports must be the quantity it names.
        assert_eq!(
            moved.measured,
            Some(10.0),
            "a stale row still reports its own quantity, the diameter: {moved:?}"
        );
        assert_eq!(
            moved.deviation,
            Some(0.0),
            "and its deviation stays |measured - value| on that quantity: {moved:?}"
        );
    }

    /// HONESTY GATE (Task 17, fix round 1, item 3): a depth-stale row must NAME
    /// the claim that is stale.
    ///
    /// The numeric slots correctly describe the diameter, which still matches —
    /// so on the numbers alone the fact reads `{value: 10.0, measured: 10.0,
    /// deviation: 0.0, verdict: stale}`: every field right, and a reader left
    /// asking "stale how?". `LiveCheck::detail` answers in words.
    ///
    /// Mutation: return `detail: None` from the depth arm → RED.
    #[test]
    fn a_depth_stale_row_names_which_claim_is_stale() {
        let live = vec![rec("diameter", 10.0, 7), rec("length", 20.0, 7)];

        // Recorded depth that moved.
        let moved = hole_live_check(
            &hole_row(vec![7], 10.0, Some(6.0), false),
            &live,
            CERT_DIM_ORACLE_MM,
            CERT_DIM_ORACLE_MM,
        );
        let d = moved
            .detail
            .as_deref()
            .expect("a depth-stale row names the finding");
        assert!(
            d.contains("depth") && d.contains("6.00") && d.contains("20.00"),
            "the detail names the claim and both numbers: {d:?}"
        );
        assert!(!d.contains("  "), "no absorbed indentation: {d:?}");

        // THRU claimed with nothing behind it, and no live depth either.
        let bare = vec![rec("diameter", 10.0, 7)];
        let thru = hole_live_check(
            &hole_row(vec![7], 10.0, None, true),
            &bare,
            CERT_DIM_ORACLE_MM,
            CERT_DIM_ORACLE_MM,
        );
        let t = thru
            .detail
            .as_deref()
            .expect("a THRU claim names its finding");
        assert!(
            t.contains("depth") && t.contains("THRU") && t.contains("unmeasured"),
            "the detail says the THRU claim has no live depth behind it: {t:?}"
        );
        assert!(!t.contains("  "), "no absorbed indentation: {t:?}");

        // A consistent row asserts nothing extra to explain.
        let ok = hole_live_check(
            &hole_row(vec![7], 10.0, Some(20.0), true),
            &live,
            CERT_DIM_ORACLE_MM,
            CERT_DIM_ORACLE_MM,
        );
        assert_eq!(ok.verdict, SheetVerdict::Consistent);
        assert!(
            ok.detail.is_none(),
            "a consistent row has no finding to name: {ok:?}"
        );
    }

    /// HONESTY GATE (Task 17, fix round 1, MINOR): a pre-Task-17 BLIND row is
    /// checked too, not just a THRU one.
    ///
    /// An old sheet deserialises with `depth_mm: None` while its `depth_label`
    /// still reads "↧ 6.00" — it claims a depth of six millimetres and carries
    /// no measurement to back it. Keying the check on `is_through` alone
    /// certified exactly that row `consistent`: the one class of row where the
    /// ink asserts a number the struct cannot prove. The predicate is the
    /// LABEL, not the flag — a row is silent only when it renders the unknown
    /// glyph.
    ///
    /// Mutation: drop the `depth_label != UNKNOWN_DEPTH_LABEL` clause → RED.
    #[test]
    fn a_legacy_blind_row_with_no_recorded_depth_is_not_certified() {
        let live = vec![rec("diameter", 10.0, 7), rec("length", 20.0, 7)];

        // Pre-Task-17 blind row: label claims 6 mm, no `depth_mm` behind it.
        let mut legacy = hole_row(vec![7], 10.0, None, false);
        legacy.depth_label = "\u{21A7} 6.00".to_string();
        let check = hole_live_check(&legacy, &live, CERT_DIM_ORACLE_MM, CERT_DIM_ORACLE_MM);
        assert_eq!(
            check.verdict,
            SheetVerdict::Stale,
            "a blind row claiming 6.00 with nothing behind it is not certified: {check:?}"
        );
        assert!(
            check
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("6.00") && d.contains("depth")),
            "and it names the unbacked claim: {check:?}"
        );

        // The honest sibling is unchanged: the unknown glyph claims nothing.
        let silent = hole_row(vec![7], 10.0, None, false);
        assert_eq!(silent.depth_label, UNKNOWN_DEPTH_LABEL);
        assert_eq!(
            hole_live_check(&silent, &live, CERT_DIM_ORACLE_MM, CERT_DIM_ORACLE_MM).verdict,
            SheetVerdict::Consistent,
            "a row rendering the unknown glyph asserts nothing to contradict"
        );
    }

    /// Build a 40×40×20 plate with TWO Ø10 through bores at (±10, 0), both on
    /// the line the section plane cuts along.
    fn twin_bored_plate() -> (BRepModel, SolidId) {
        use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
        let mut m = BRepModel::new();
        m.set_event_key(Some("twin-bore-plate".to_string()));
        let mut part = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 20.0)
            .expect("plate"));
        // Two DIFFERENT bores (Ø10, Ø8): two identical bores are a 2× pattern,
        // stated by one callout rather than table rows, and this fixture
        // exists to exercise the hole-table omission walk.
        for (i, (x, r)) in [(-10.0_f64, 5.0_f64), (10.0, 4.0)].into_iter().enumerate() {
            // One event key per drilling: two booleans under a SHARED key mint
            // the same PID for two different result faces and the kernel's own
            // `assign_boolean_face_pids` invariant refuses the pass.
            m.set_event_key(Some(format!("twin-bore-{i}")));
            let bore = sid(TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(x, 0.0, -20.0), Vector3::Z, r, 80.0)
                .expect("bore"));
            part = boolean_operation(
                &mut m,
                part,
                bore,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .expect("difference");
        }
        m.set_event_key(None);
        (m, part)
    }

    /// HONESTY GATE (Task 17b): the certificate walks the LIVE side too.
    ///
    /// `certify_drawing` used to iterate only the sheet's own collections, so a
    /// feature the MODEL carries and the SHEET does not was invisible to it: the
    /// section's cut-through would list the bore, `section_live_check` would hit
    /// `let Some(tag) = &cut.hole_tag else { continue }`, and the certificate
    /// returned `sound: true` for a drawing that omits a hole a machinist must
    /// drill. A certificate that only ever audits what is already inked can
    /// never report an omission.
    ///
    /// # Why the omission is made sheet-side, not model-side
    ///
    /// The literal "drill a second bore into the model afterwards" mutation
    /// rebuilds the topology: every face id churns, so the sheet's EXISTING hole
    /// rows dangle and its dimension PIDs go stale, and `sound` is already false
    /// before this fix for reasons that have nothing to do with the omission.
    /// That makes it useless as a gate. Dropping one row from a sheet whose
    /// every other fact still resolves isolates exactly the defect: pre-fix this
    /// certificate is `sound == true` with the bore standing untabled in its own
    /// section cut.
    ///
    /// Mutation: delete the live-side omission walk from `certify_drawing` → the
    /// `Omitted` fact and `!sound` assertions go RED.
    #[test]
    fn a_bore_the_sheet_omits_makes_the_certificate_unsound() {
        use crate::drawing::dimensioning::standard_drawing_auto;

        let (m, part) = twin_bored_plate();
        let mut drawing = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("sheet");
        assert!(
            drawing.hole_sites.len() >= 2,
            "the fixture must table both bores: {:?}",
            drawing.hole_sites
        );

        // Control: with both bores tabled the sheet is sound.
        let cert0 = certify_drawing(&m, &drawing);
        assert!(
            cert0.sound,
            "the complete sheet must certify sound: counts={:?} unsound={:?}",
            cert0.counts,
            cert0.unsound_facts().collect::<Vec<_>>()
        );
        assert_eq!(cert0.counts.omitted, 0, "nothing is omitted yet");

        // Drop one row: the sheet now omits a bore the model carries.
        let dropped = drawing.hole_sites.remove(0);
        let cert = certify_drawing(&m, &drawing);

        // The SECTION path is genuinely exercised: the plane still crosses the
        // untabled bore, and its cut now carries no hole tag — the `continue`
        // site this gate exists for.
        let ct =
            cert.section_cuts.first().map(|c| &c.through).expect(
                "the fixture sheet carries a SECTION, so the certificate must carry its cuts",
            );
        let untagged = ct.cuts.iter().any(|c| {
            c.kind == SectionCutKind::Bore
                && c.hole_tag.is_none()
                && c.face_ids.iter().any(|f| dropped.face_entities.contains(f))
        });
        assert!(
            untagged,
            "the dropped bore must appear in the section cut with no tag: {ct:?}"
        );

        // The BORE omissions (verdict `omitted`). The same kind also carries
        // the dimensions no view states (`not_dimensioned`): with its row
        // gone, the bore's location and depth are among those, and they are
        // counted separately.
        let omitted: Vec<&SheetFact> = cert
            .facts
            .iter()
            .filter(|f| f.kind == SheetFactKind::Omitted && f.live.verdict == SheetVerdict::Omitted)
            .collect();
        assert!(
            omitted.iter().any(|f| {
                f.face_ids
                    .iter()
                    .any(|id| dropped.face_entities.contains(id))
                    && f.value
                        .map(|v| (v - dropped.diameter_mm).abs() <= CERT_DIM_ORACLE_MM)
                        .unwrap_or(false)
            }),
            "an Omitted fact must name the untabled bore by face and diameter; \
             dropped={dropped:?} omitted={omitted:?}"
        );
        for f in &omitted {
            assert_eq!(f.live.verdict, SheetVerdict::Omitted);
            assert!(
                !f.label.contains("  "),
                "no absorbed indentation in a user-facing label: {:?}",
                f.label
            );
        }
        assert!(
            cert.counts.omitted > 0,
            "omissions are counted: {:?}",
            cert.counts
        );
        assert!(
            !cert.sound,
            "a sheet that omits a bore the model carries is NOT sound: {:?}",
            cert.counts
        );
        assert!(
            cert.unsound_facts()
                .any(|f| f.kind == SheetFactKind::Omitted),
            "the omission must reach the facts-a-reader-must-not-trust list"
        );
    }

    /// A sheet showing GD&T the model no longer carries is not sound, and a
    /// frame authored after the sheet is reported omitted. Written with the
    /// content check (the check it guards replaced one that asked only "does
    /// the face still exist", which a tolerance edit leaves true); a mutation
    /// run disabling the ink comparison is still owed.
    #[test]
    fn a_sheet_showing_gdt_the_model_no_longer_has_is_not_sound() {
        use crate::drawing::dimensioning::standard_drawing_auto;
        use crate::gdt::model::{Annotation, FeatureControlFrame, GeometricCharacteristic};
        use crate::gdt::FeatureTarget;
        use crate::primitives::surface::Plane;

        let mut m = BRepModel::new();
        m.set_event_key(Some("gdt-plate".into()));
        let s = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 30.0, 10.0)
            .expect("box"));
        m.set_event_key(None);
        let along = |m: &BRepModel, nz: f64| {
            crate::gdt::drf::solid_face_ids(m, s)
                .into_iter()
                .find(|&f| {
                    let face = m.faces.get(f).expect("face");
                    m.surfaces
                        .get(face.surface_id)
                        .and_then(|x| x.as_any().downcast_ref::<Plane>())
                        .is_some_and(|p| (p.normal * face.orientation.sign()).z * nz > 0.99)
                })
                .expect("a face along Z")
        };
        let (bottom, top) = (along(&m, -1.0), along(&m, 1.0));
        m.gdt_designate_datum(s, "A", FeatureTarget::Face(bottom))
            .expect("datum A");
        let par = |t: f64| {
            Annotation::Geometric(FeatureControlFrame::orientation(
                GeometricCharacteristic::Parallelism,
                t,
                "A",
            ))
        };
        m.gdt_create_annotation(s, "par", FeatureTarget::Face(top), par(0.05))
            .expect("frame");
        let verdicts = |c: &SheetReadbackCertificate, k: SheetFactKind| -> Vec<SheetVerdict> {
            c.facts
                .iter()
                .filter(|f| f.kind == k)
                .map(|f| f.live.verdict)
                .collect()
        };

        let sheet = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
        let fresh = certify_drawing(&m, &sheet);
        assert_eq!(
            verdicts(&fresh, SheetFactKind::Fcf),
            vec![SheetVerdict::Consistent]
        );
        assert_eq!(
            verdicts(&fresh, SheetFactKind::DatumSymbol),
            vec![SheetVerdict::Consistent]
        );
        assert!(fresh.sound, "a fresh sheet is true of its model");

        m.gdt_update_annotation(s, "par", None, par(0.02))
            .expect("tolerance edit");
        let edited = certify_drawing(&m, &sheet);
        assert_eq!(
            verdicts(&edited, SheetFactKind::Fcf),
            vec![SheetVerdict::Stale]
        );
        let detail = edited
            .facts
            .iter()
            .find(|f| f.kind == SheetFactKind::Fcf)
            .and_then(|f| f.live.detail.clone())
            .unwrap_or_default();
        assert!(
            detail.contains("0.05") && detail.contains("0.02"),
            "the stale fact names both values: {detail:?}"
        );
        assert!(!edited.sound);

        let rebuilt = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("rebuilt");
        assert!(
            certify_drawing(&m, &rebuilt).sound,
            "the rebuilt sheet is true again"
        );

        m.gdt_delete_annotation(s, "par").expect("frame delete");
        m.gdt_delete_datum(s, "A").expect("datum delete");
        let gone = certify_drawing(&m, &rebuilt);
        assert_eq!(
            verdicts(&gone, SheetFactKind::Fcf),
            vec![SheetVerdict::Stale]
        );
        assert_eq!(
            verdicts(&gone, SheetFactKind::DatumSymbol),
            vec![SheetVerdict::Stale]
        );

        m.gdt_create_annotation(
            s,
            "flat",
            FeatureTarget::Face(top),
            Annotation::Geometric(FeatureControlFrame::form(
                GeometricCharacteristic::Flatness,
                0.1,
            )),
        )
        .expect("a later frame");
        let later = certify_drawing(&m, &rebuilt);
        assert!(
            later
                .facts
                .iter()
                .any(|f| f.kind == SheetFactKind::Fcf && f.live.verdict == SheetVerdict::Omitted),
            "a frame the part carries and the sheet does not show is omitted"
        );
    }

    /// History recorded before the self-reference rule can hold a frame on
    /// datum B's own feature that references B. Replay keeps it; the sheet
    /// inks it faithfully, and the certificate must still refuse to call the
    /// sheet sound: a datum feature cannot be located relative to itself.
    #[test]
    fn a_frame_referencing_its_own_features_datum_is_invalid_and_unsound() {
        use crate::drawing::dimensioning::standard_drawing_auto;
        use crate::gdt::model::{Annotation, FeatureControlFrame, GeometricCharacteristic};
        use crate::gdt::FeatureTarget;
        use crate::primitives::surface::Plane;

        let mut m = BRepModel::new();
        m.set_event_key(Some("gdt-plate".into()));
        let s = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 30.0, 10.0)
            .expect("box"));
        m.set_event_key(None);
        let along = |m: &BRepModel, nz: f64| {
            crate::gdt::drf::solid_face_ids(m, s)
                .into_iter()
                .find(|&f| {
                    let face = m.faces.get(f).expect("face");
                    m.surfaces
                        .get(face.surface_id)
                        .and_then(|x| x.as_any().downcast_ref::<Plane>())
                        .is_some_and(|p| (p.normal * face.orientation.sign()).z * nz > 0.99)
                })
                .expect("a face along Z")
        };
        let (bottom, top) = (along(&m, -1.0), along(&m, 1.0));
        m.gdt_designate_datum(s, "A", FeatureTarget::Face(bottom))
            .expect("datum A");
        m.gdt_designate_datum(s, "B", FeatureTarget::Face(top))
            .expect("datum B");
        let par = |datum: &str| {
            Annotation::Geometric(FeatureControlFrame::orientation(
                GeometricCharacteristic::Parallelism,
                0.05,
                datum,
            ))
        };
        m.gdt_create_annotation_as_recorded(s, "par", FeatureTarget::Face(top), par("B"))
            .expect("recorded history replays as recorded");
        let sheet = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
        let cert = certify_drawing(&m, &sheet);
        let fcf = cert
            .facts
            .iter()
            .find(|f| f.kind == SheetFactKind::Fcf)
            .expect("the frame is inked");
        assert_eq!(fcf.live.verdict, SheetVerdict::Invalid);
        let detail = fcf.live.detail.clone().unwrap_or_default();
        assert!(
            detail.contains("datum B's own feature") && detail.contains("relative to itself"),
            "the reason is stated: {detail:?}"
        );
        assert_eq!(cert.counts.invalid, 1);
        assert!(!cert.sound, "an uninspectable frame does not certify");
        assert_eq!(cert.unsound_facts().count(), 1);

        // Re-referencing the frame to A (a live, valid edit) makes it sound.
        m.gdt_update_annotation(s, "par", None, par("A"))
            .expect("B's frame to A");
        let rebuilt = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("rebuilt");
        assert!(
            certify_drawing(&m, &rebuilt).sound,
            "fixed, the sheet is true"
        );
    }

    /// Every stale verdict names its reason where it is decided (review fix
    /// 4), never a blanket `stale_value`: a frame the model now states
    /// otherwise is `stale_frame`; a datum symbol whose datum moved is
    /// `stale_datum`; a sheet in another unit than the document is
    /// `unit_mismatch`; a counted head whose member left the sheet is
    /// `count_mismatch`.
    ///
    /// Mutations (one per site): give each site `code: None` -> its fact
    /// carries no code -> RED.
    #[test]
    fn every_stale_site_names_its_reason() {
        use crate::drawing::dimensioning::standard_drawing_auto;
        use crate::gdt::model::{Annotation, FeatureControlFrame, GeometricCharacteristic};
        use crate::gdt::FeatureTarget;
        use crate::primitives::surface::Plane;

        let mut m = BRepModel::new();
        m.set_event_key(Some("codes-plate".into()));
        let s = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 30.0, 10.0)
            .expect("box"));
        m.set_event_key(None);
        let along = |m: &BRepModel, nz: f64| {
            crate::gdt::drf::solid_face_ids(m, s)
                .into_iter()
                .find(|&f| {
                    let face = m.faces.get(f).expect("face");
                    m.surfaces
                        .get(face.surface_id)
                        .and_then(|x| x.as_any().downcast_ref::<Plane>())
                        .is_some_and(|p| (p.normal * face.orientation.sign()).z * nz > 0.99)
                })
                .expect("a face along Z")
        };
        let (bottom, top) = (along(&m, -1.0), along(&m, 1.0));
        m.gdt_designate_datum(s, "A", FeatureTarget::Face(bottom))
            .expect("datum A");
        let par = |tol: f64| {
            Annotation::Geometric(FeatureControlFrame::orientation(
                GeometricCharacteristic::Parallelism,
                tol,
                "A",
            ))
        };
        m.gdt_create_annotation_as_recorded(s, "par", FeatureTarget::Face(top), par(0.05))
            .expect("the frame");
        let sheet = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
        assert!(certify_drawing(&m, &sheet).sound, "fixture: true as built");

        // The frame's tolerance edited and datum A moved to the top face.
        m.gdt_update_annotation(s, "par", None, par(0.1))
            .expect("tolerance edited");
        let side = crate::gdt::drf::solid_face_ids(&m, s)
            .into_iter()
            .find(|&f| {
                let face = m.faces.get(f).expect("face");
                m.surfaces
                    .get(face.surface_id)
                    .and_then(|x| x.as_any().downcast_ref::<Plane>())
                    .is_some_and(|p| (p.normal * face.orientation.sign()).x > 0.99)
            })
            .expect("a face along X");
        m.gdt_update_datum(s, "A", None, Some(FeatureTarget::Face(side)))
            .expect("datum A moved");
        let cert = certify_drawing(&m, &sheet);
        let code_of = |kind: SheetFactKind| {
            cert.facts
                .iter()
                .find(|f| f.kind == kind && f.live.verdict == SheetVerdict::Stale)
                .map(|f| f.live.code)
        };
        // Every site is checked before any is asserted, so one run names
        // every site that lost its code.
        let mut wrong: Vec<String> = Vec::new();
        let mut expect = |site: &str, got: Option<ReasonCode>, want: ReasonCode| {
            if got != Some(want) {
                wrong.push(format!("{site}: {got:?}, not {want:?}"));
            }
        };
        expect(
            "frame",
            code_of(SheetFactKind::Fcf).flatten(),
            ReasonCode::StaleFrame,
        );
        expect(
            "datum symbol",
            code_of(SheetFactKind::DatumSymbol).flatten(),
            ReasonCode::StaleDatum,
        );

        let mut inch = sheet.clone();
        inch.document_unit = crate::units::LengthUnit::Inch;
        let cert = certify_drawing(&m, &inch);
        let note = cert
            .facts
            .iter()
            .find(|f| f.kind == SheetFactKind::Note && f.live.verdict == SheetVerdict::Stale)
            .expect("the unit note is stale");
        expect("unit note", note.live.code, ReasonCode::UnitMismatch);

        let head = sheet
            .views
            .iter()
            .flat_map(|v| v.dimensions.iter())
            .next()
            .expect("a dimension")
            .clone();
        let edit = crate::drawing::dimension_edit::DimensionEdit {
            counted: vec!["no-such-member".to_string()],
            ..Default::default()
        };
        let mut live = LiveCheck {
            code: None,
            measured: Some(head.value),
            deviation: Some(0.0),
            verdict: SheetVerdict::Consistent,
            detail: None,
        };
        let consistent = |_: &crate::drawing::dimensioning::Dimension2d| LiveCheck {
            code: None,
            measured: None,
            deviation: None,
            verdict: SheetVerdict::Consistent,
            detail: None,
        };
        explicit_count_check(
            &sheet,
            &head,
            Some(&edit),
            &consistent,
            CERT_DIM_ORACLE_MM,
            &mut live,
        );
        assert_eq!(live.verdict, SheetVerdict::Stale);
        expect("count", live.code, ReasonCode::CountMismatch);
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}

//! A sheet's composition, read compactly for an agent: where everything is,
//! what is wrong with the arrangement, and the numbers that measure it.
//!
//! The space map (`drawing_spaces`) answers every question about a sheet's
//! layout and runs to tens of thousands of characters; an agent composing a
//! sheet needs a smaller reading it can take before and after every edit
//! (vault spec `2026-12-03-drawing-tools-complete.md`, H2-H4):
//!
//! * the **layout summary** ([`LayoutSummary`]): the paper, the scales, the
//!   fill, each view's box, geometry centre and dimension bands, the largest
//!   free regions, and how many dimensions are placed and not;
//! * the **issues** ([`Issue`]): every finding the space map makes and every
//!   issue the quality check reports, each with a stable id, its kind, where
//!   it is and the elements it names;
//! * the **score** ([`CompositionScore`]): the composition numbers the kernel
//!   measures, each named with its definition ([`SCORE_DEFINITIONS`]).
//!
//! All three come from ONE layout ([`compute_layout`]), ONE space map
//! ([`space_map`]) and ONE quality check ([`verify_drawing`]) -- the readings
//! `drawing_spaces`, `drawing_look`, the layout verbs and the export gate
//! already make -- so the summary, the issues and the score cannot disagree
//! with each other or with them. Nothing here measures the PART: what the
//! sheet states is checked by the certificate
//! ([`super::sheet_certificate`]). Everything here is a pure function of the
//! sheet, cheap enough to compute before and after every edit
//! ([`composition_delta`]).
//!
//! No number is made up here: `fill` is the quality check's
//! `sheet_utilization`, `cover` the `EMPTY` rule's, the grade the space map's;
//! where nothing measures a thing (a single overall score), nothing is
//! reported.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::dimensioning::{placed_dimensions, unplaced_dimensions};
use super::layout::{compute_layout, Rect2, SheetItemKind, SheetLayout};
use super::spaces::{finding_identity, space_map, view_keys, BandSide, SpaceKind, SpaceMap};
use super::svg::format_scale;
use super::types::{Drawing, ProjectionAngle, ProjectionType, SheetOrientation};
use super::verify::{
    find_ink_outside_frame, frame_rect, verify_drawing, DrawingIssue, DrawingIssueKind,
    DrawingQualityReport, Severity,
};

/// How many free regions the summary reports, largest first.
const SUMMARY_FREE_REGIONS: usize = 5;
/// How many unplaced dimensions the summary names (all are counted).
const SUMMARY_UNPLACED_NAMED: usize = 10;

/// A box on the paper: `[x0, y0, x1, y1]` in mm, origin top-left, y down
/// (the space map's frame), rounded to 0.1 mm.
pub type PaperBox = [f64; 4];

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn paper_box(r: &Rect2) -> PaperBox {
    [round1(r.x0), round1(r.y0), round1(r.x1), round1(r.y1)]
}

fn centre_of(r: &Rect2) -> [f64; 2] {
    [round1(0.5 * (r.x0 + r.x1)), round1(0.5 * (r.y0 + r.y1))]
}

// ── Layout summary ─────────────────────────────────────────────────────────

/// The paper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetFacts {
    /// The ISO size (`"A3"`), or a custom size's dimensions.
    pub size: String,
    pub orientation: SheetOrientation,
    pub width_mm: f64,
    pub height_mm: f64,
    /// First- or third-angle arrangement.
    pub projection: ProjectionAngle,
}

/// A named box on the paper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NamedBox {
    /// Its space id (`"table:hole"`, `"free:1"`).
    pub id: String,
    #[serde(rename = "box")]
    pub bounds: PaperBox,
}

/// A free region of paper: one of the space map's largest empty rectangles.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FreeRegion {
    /// Its space id, `free:<n>`, numbered largest first.
    pub id: String,
    #[serde(rename = "box")]
    pub bounds: PaperBox,
    /// Width and height, mm.
    pub size: [f64; 2],
}

/// One annotation band of a view that holds dimensions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BandSummary {
    pub side: BandSide,
    /// How far the band reaches out from the view's geometry, mm.
    pub depth_mm: f64,
    /// Its lanes of straight dimensions, numbered from the outline out.
    pub lanes: usize,
    /// The dimensions it holds, its lanes' included.
    pub dimensions: usize,
}

/// One view on the sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewSummary {
    pub name: String,
    /// What `POST /api/drawings/{id}/views` takes as `like_view`.
    pub id: Uuid,
    /// `front`, `top`, `right`, `left`, `bottom`, `isometric`, `custom`,
    /// `section` or `detail`.
    pub kind: String,
    /// Its scale as the sheet prints it (`"1:2"`).
    pub scale: String,
    /// Its cell's space id (`"view:FRONT"`), what `drawing_look` and the
    /// issues name.
    pub space: String,
    /// The view cell: its geometry, its dimensions, its label. `None` for a
    /// view with no geometry on the sheet.
    pub cell: Option<PaperBox>,
    /// The view's geometry box.
    pub geometry: Option<PaperBox>,
    /// The centre of `geometry`: the point `drawing_move_view`'s `to` moves.
    pub centre: Option<[f64; 2]>,
    /// The bands that hold dimensions.
    pub bands: Vec<BandSummary>,
}

/// A dimension a view carries and the layout does not draw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnplacedDimension {
    pub view: String,
    pub id: String,
}

/// How many dimensions are drawn and how many are not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DimensionCounts {
    /// Dimensions the layout draws, once per view.
    pub placed: usize,
    /// Dimensions a view carries that the layout does not draw: no room clear
    /// of the other ink (a dimension a hole table states, or one a person
    /// suppressed, is not owed a place). The sheet's own shortfall -- not the
    /// certificate's `not_dimensioned`, which counts the PART's dimensions no
    /// view states.
    pub unplaced: usize,
    /// The first [`SUMMARY_UNPLACED_NAMED`] of them.
    pub unplaced_first: Vec<UnplacedDimension>,
}

/// Where everything is on a sheet, compactly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutSummary {
    pub sheet: SheetFacts,
    /// Every scale the views are drawn at, as the sheet prints it; the main
    /// view's (FRONT's, else the first view's) first.
    pub scales: Vec<String>,
    /// The quality check's `sheet_utilization`: the views' geometry area over
    /// the printable area (the frame less the title block).
    pub fill: f64,
    /// The drawing frame: the usable paper.
    pub frame: PaperBox,
    pub title_block: Option<PaperBox>,
    pub notes: Option<PaperBox>,
    pub tables: Vec<NamedBox>,
    pub views: Vec<ViewSummary>,
    /// The largest free regions, largest first (at most
    /// [`SUMMARY_FREE_REGIONS`]).
    pub free: Vec<FreeRegion>,
    pub dimensions: DimensionCounts,
}

// ── Issues ─────────────────────────────────────────────────────────────────

/// Which check reports an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueSource {
    /// A drafting-craft finding of the space map ([`super::spaces`]).
    Spaces,
    /// A layout issue of the quality check ([`verify_drawing`]), the one the
    /// export gate refuses an error of.
    Check,
}

/// One issue with a sheet's arrangement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Issue {
    /// Stable while the issue stands: a digest of its identity (its kind,
    /// where it is and what it names, never its measured value), `-2`, `-3`
    /// on a repeat. The ids an edit's delta lists as added and removed.
    pub id: String,
    /// The space map's rule (`lane_pitch`, `text_clear`, ...) or the quality
    /// check's kind (`view_overlap`, `sheet_underutilized`, ...).
    pub kind: String,
    pub source: IssueSource,
    pub severity: Severity,
    /// The space it is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    /// The view it is in, when it is in one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// The box of its space (or of its view's cell).
    #[serde(rename = "box", default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<PaperBox>,
    /// What it names that a tool can address: dimension ids, view names,
    /// frames (`fcf:<n>`), datums (`datum A`), tables.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub elements: Vec<String>,
    /// What it names that is only text on the sheet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<String>,
    /// The finding in words, measured value against its tolerance.
    pub message: String,
}

/// A space-map rule as an issue kind: `"LANE-PITCH"` -> `"lane_pitch"`.
fn rule_kind(rule: super::spaces::Rule) -> String {
    rule.id().to_ascii_lowercase().replace('-', "_")
}

/// A quality-check issue kind as the wire spells it (`"view_overlap"`).
fn check_kind(kind: DrawingIssueKind) -> &'static str {
    match kind {
        DrawingIssueKind::NoViews => "no_views",
        DrawingIssueKind::EmptyView => "empty_view",
        DrawingIssueKind::ViewOutsideFrame => "view_outside_frame",
        DrawingIssueKind::ViewOverlapsTitleBlock => "view_overlaps_title_block",
        DrawingIssueKind::ViewOverlap => "view_overlap",
        DrawingIssueKind::SheetUnderutilized => "sheet_underutilized",
        DrawingIssueKind::ProjectionMisaligned => "projection_misaligned",
        DrawingIssueKind::DimensionOnGeometry => "dimension_on_geometry",
        DrawingIssueKind::DimensionLabelCollision => "dimension_label_collision",
        DrawingIssueKind::UndimensionedView => "undimensioned_view",
        DrawingIssueKind::ViewLabelCollision => "view_label_collision",
        DrawingIssueKind::GdtSymbolCollision => "gdt_symbol_collision",
        DrawingIssueKind::RedundantDimension => "redundant_dimension",
        DrawingIssueKind::IsoOrientationMismatch => "iso_orientation_mismatch",
        DrawingIssueKind::HoleTableCollision => "hole_table_collision",
        DrawingIssueKind::ExtensionLineDetached => "extension_line_detached",
    }
}

/// Every issue kind this module can report: the space map's rules and the
/// quality check's kinds.
pub fn issue_kinds() -> Vec<String> {
    let mut out: Vec<String> = super::spaces::Rule::ALL
        .iter()
        .map(|r| rule_kind(*r))
        .collect();
    out.extend(
        [
            DrawingIssueKind::NoViews,
            DrawingIssueKind::EmptyView,
            DrawingIssueKind::ViewOutsideFrame,
            DrawingIssueKind::ViewOverlapsTitleBlock,
            DrawingIssueKind::ViewOverlap,
            DrawingIssueKind::SheetUnderutilized,
            DrawingIssueKind::ProjectionMisaligned,
            DrawingIssueKind::DimensionOnGeometry,
            DrawingIssueKind::DimensionLabelCollision,
            DrawingIssueKind::UndimensionedView,
            DrawingIssueKind::ViewLabelCollision,
            DrawingIssueKind::GdtSymbolCollision,
            DrawingIssueKind::RedundantDimension,
            DrawingIssueKind::IsoOrientationMismatch,
            DrawingIssueKind::HoleTableCollision,
            DrawingIssueKind::ExtensionLineDetached,
        ]
        .into_iter()
        .map(|k| check_kind(k).to_string()),
    );
    out
}

/// FNV-1a 64 of `s`, its top 32 bits as `i-<8 hex>`.
fn digest(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("i-{:08x}", h >> 32)
}

/// The ids of issues with these identities, in order: each identity's
/// digest, with `-2`, `-3`, ... on a repeat of an id already given, so every
/// id in one list is unique. Deterministic: the same identities in the same
/// order give the same ids.
pub(crate) fn assign_ids(identities: &[String]) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    identities
        .iter()
        .map(|identity| {
            let base = digest(identity);
            let n = seen.entry(base.clone()).or_insert(0);
            *n += 1;
            if *n == 1 {
                base
            } else {
                format!("{base}-{n}")
            }
        })
        .collect()
}

/// A quality-check message with its measured numbers masked: the same issue
/// re-measured keeps its identity.
fn masked(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut in_number = false;
    for c in message.chars() {
        if c.is_ascii_digit() || (in_number && c == '.') {
            if !in_number {
                out.push('#');
                in_number = true;
            }
        } else {
            in_number = false;
            out.push(c);
        }
    }
    out
}

/// What on a sheet an issue can name by id.
struct Addressable {
    dimensions: BTreeSet<String>,
    views: BTreeSet<String>,
    frames: usize,
    datums: BTreeSet<String>,
    tables: BTreeSet<String>,
}

impl Addressable {
    fn of(drawing: &Drawing, layout: &SheetLayout, map: &SpaceMap) -> Self {
        let mut dimensions: BTreeSet<String> = drawing
            .views
            .iter()
            .flat_map(|v| v.dimensions.iter().map(|d| d.id.clone()))
            .filter(|id| !id.is_empty())
            .collect();
        dimensions.extend(
            layout
                .dimensions
                .iter()
                .filter(|pd| !pd.dim_id.is_empty())
                .map(|pd| pd.dim_id.clone()),
        );
        Addressable {
            dimensions,
            views: drawing.views.iter().map(|v| v.name.clone()).collect(),
            frames: drawing.fcf_blocks.len(),
            datums: drawing
                .datum_symbols
                .iter()
                .map(|s| format!("datum {}", s.label))
                .collect(),
            tables: map
                .spaces
                .iter()
                .filter(|s| s.kind == SpaceKind::Table)
                .map(|s| s.id.clone())
                .collect(),
        }
    }

    fn names(&self, s: &str) -> bool {
        self.dimensions.contains(s)
            || self.views.contains(s)
            || self.datums.contains(s)
            || self.tables.contains(s)
            || s.strip_prefix("fcf:")
                .and_then(|n| n.parse::<usize>().ok())
                .is_some_and(|n| n < self.frames)
    }
}

/// The view a space is in: `view:<key>...` names the view whose key it is.
fn view_of_space<'a>(space: &str, keys: &[String], drawing: &'a Drawing) -> Option<&'a str> {
    let rest = space.strip_prefix("view:")?;
    let key = rest.split('/').next()?;
    keys.iter()
        .position(|k| k == key)
        .map(|i| drawing.views[i].name.as_str())
}

/// The issues of a sheet from its space map and its quality check: every
/// finding (worst first, as the map orders them), then every quality issue
/// (errors first), each with its id.
fn issues_of(
    drawing: &Drawing,
    layout: &SheetLayout,
    map: &SpaceMap,
    report: &DrawingQualityReport,
) -> Vec<Issue> {
    let keys = view_keys(drawing);
    let addressable = Addressable::of(drawing, layout, map);
    let mut identities: Vec<String> = Vec::new();
    let mut issues: Vec<Issue> = Vec::new();

    let split = |subjects: &[String]| -> (Vec<String>, Vec<String>) {
        let mut elements = Vec::new();
        let mut texts = Vec::new();
        for s in subjects {
            let list = if addressable.names(s) {
                &mut elements
            } else {
                &mut texts
            };
            if !list.contains(s) {
                list.push(s.clone());
            }
        }
        (elements, texts)
    };

    for f in &map.findings {
        identities.push(format!("spaces|{}", finding_identity(f)));
        let (elements, texts) = split(&f.subjects);
        issues.push(Issue {
            id: String::new(),
            kind: rule_kind(f.rule),
            source: IssueSource::Spaces,
            severity: f.severity,
            space: Some(f.space.clone()),
            view: view_of_space(&f.space, &keys, drawing).map(str::to_string),
            bounds: map.space(&f.space).map(|s| paper_box(&s.rect)),
            elements,
            texts,
            message: f.message.clone(),
        });
    }

    let check: Vec<&DrawingIssue> = report
        .issues
        .iter()
        .filter(|i| i.severity == Severity::Error)
        .chain(
            report
                .issues
                .iter()
                .filter(|i| i.severity == Severity::Warning),
        )
        .collect();
    for i in check {
        let kind = check_kind(i.kind);
        identities.push(format!(
            "check|{kind}|{}|{}",
            i.view.as_deref().unwrap_or(""),
            masked(&i.message)
        ));
        let vi = i
            .view
            .as_ref()
            .and_then(|name| drawing.views.iter().position(|v| &v.name == name));
        let space = vi.map(|vi| format!("view:{}", keys[vi]));
        let bounds = space
            .as_deref()
            .and_then(|s| map.space(s))
            .map(|s| paper_box(&s.rect));
        issues.push(Issue {
            id: String::new(),
            kind: kind.to_string(),
            source: IssueSource::Check,
            severity: i.severity,
            space,
            view: i.view.clone(),
            bounds,
            elements: i.view.iter().cloned().collect(),
            texts: Vec::new(),
            message: i.message.clone(),
        });
    }

    for (issue, id) in issues.iter_mut().zip(assign_ids(&identities)) {
        issue.id = id;
    }
    issues
}

// ── Score ──────────────────────────────────────────────────────────────────

/// The composition numbers the kernel measures on a sheet. Each is defined in
/// [`SCORE_DEFINITIONS`]; there is no overall score, because nothing measures
/// one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompositionScore {
    pub fill: f64,
    pub cover: f64,
    pub grade: f64,
    pub bar: f64,
    pub below_bar: usize,
    pub spaces: usize,
    pub finding_errors: usize,
    pub finding_warnings: usize,
    pub layout_errors: usize,
    pub layout_warnings: usize,
    pub ink_outside_frame: usize,
    pub placed: usize,
    pub unplaced: usize,
    pub min_text_height_mm: Option<f64>,
    pub text_height_required_mm: f64,
    /// The space map's findings by rule: `[errors, warnings]`.
    pub by_rule: BTreeMap<String, [usize; 2]>,
}

/// Every number of a [`CompositionScore`] with its definition.
pub const SCORE_DEFINITIONS: [(&str, &str); 15] = [
    (
        "fill",
        "the views' geometry area over the printable area (the frame less the title block): the quality check's sheet_utilization; below 0.10 it warns sheet_underutilized",
    ),
    (
        "cover",
        "the share of the frame the view cells (geometry, dimensions, labels), the title block, the notes and the tables cover, on a 2.5 mm grid; the EMPTY rule warns below 0.5",
    ),
    (
        "grade",
        "the lowest score of any space of the sheet (a space scores 0.5 per error times 0.85 per warning of its findings); never a mean",
    ),
    ("bar", "the score a space must reach to need no work (0.8): one error, or two warnings, puts a space below it"),
    ("below_bar", "how many spaces score under the bar"),
    ("spaces", "how many spaces the sheet's space map has"),
    ("finding_errors", "the space map's findings of severity error"),
    ("finding_warnings", "the space map's findings of severity warning"),
    (
        "layout_errors",
        "the quality check's errors: the export gate refuses a sheet with any unless the person acknowledges them",
    ),
    ("layout_warnings", "the quality check's warnings"),
    (
        "ink_outside_frame",
        "how many layout items reach past the drawing frame by more than 0.5 mm (zone marks excepted)",
    ),
    ("placed", "the dimensions the layout draws, once per view"),
    (
        "unplaced",
        "the dimensions a view carries that the layout does not draw for want of room (not the hole table's, not suppressed ones)",
    ),
    (
        "min_text_height_mm",
        "the smallest capital height of any text on the sheet, mm, as the TEXT-HEIGHT rule measures it; null when there is no text",
    ),
    (
        "text_height_required_mm",
        "the capital height the TEXT-HEIGHT rule asks of this sheet: 3.5 mm on A2 and larger, else 2.5 mm",
    ),
];

impl CompositionScore {
    /// Every number in [`SCORE_DEFINITIONS`] order, by name (`by_rule`
    /// aside): what an edit's delta compares.
    pub fn metrics(&self) -> Vec<(&'static str, Option<f64>)> {
        let n = |v: usize| Some(v as f64);
        vec![
            ("fill", Some(self.fill)),
            ("cover", Some(self.cover)),
            ("grade", Some(self.grade)),
            ("bar", Some(self.bar)),
            ("below_bar", n(self.below_bar)),
            ("spaces", n(self.spaces)),
            ("finding_errors", n(self.finding_errors)),
            ("finding_warnings", n(self.finding_warnings)),
            ("layout_errors", n(self.layout_errors)),
            ("layout_warnings", n(self.layout_warnings)),
            ("ink_outside_frame", n(self.ink_outside_frame)),
            ("placed", n(self.placed)),
            ("unplaced", n(self.unplaced)),
            ("min_text_height_mm", self.min_text_height_mm),
            (
                "text_height_required_mm",
                Some(self.text_height_required_mm),
            ),
        ]
    }
}

// ── The composition ────────────────────────────────────────────────────────

/// A sheet's layout summary, issues and score, from one reading.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Composition {
    pub summary: LayoutSummary,
    pub issues: Vec<Issue>,
    pub score: CompositionScore,
}

/// The composition of `drawing`: its layout, space map and quality check,
/// each computed once.
pub fn composition(drawing: &Drawing) -> Composition {
    let layout = compute_layout(drawing);
    let map = space_map(drawing, &layout);
    let report = verify_drawing(drawing);
    composition_of(drawing, &layout, &map, &report)
}

fn view_kind(drawing: &Drawing, vi: usize) -> String {
    if drawing
        .section
        .as_ref()
        .is_some_and(|s| s.section_view_idx == vi)
    {
        return "section".to_string();
    }
    if drawing.details.iter().any(|d| d.detail_view_idx == vi) {
        return "detail".to_string();
    }
    match drawing.views[vi].projection {
        ProjectionType::Front => "front",
        ProjectionType::Top => "top",
        ProjectionType::Right => "right",
        ProjectionType::Bottom => "bottom",
        ProjectionType::Left => "left",
        ProjectionType::Isometric => "isometric",
        ProjectionType::Custom { .. } => "custom",
    }
    .to_string()
}

fn summary_of(
    drawing: &Drawing,
    layout: &SheetLayout,
    map: &SpaceMap,
    report: &DrawingQualityReport,
    placed: usize,
    unplaced: &[(usize, String)],
) -> LayoutSummary {
    let sheet = drawing.sheet();
    let keys = view_keys(drawing);
    let rect_of = |id: &str| map.space(id).map(|s| s.rect);

    // Scales: the main view's first, then each other one once.
    let main = drawing
        .views
        .iter()
        .position(|v| matches!(v.projection, ProjectionType::Front))
        .or(if drawing.views.is_empty() {
            None
        } else {
            Some(0)
        });
    let mut scales: Vec<String> = Vec::new();
    for vi in main.into_iter().chain(0..drawing.views.len()) {
        let s = format_scale(drawing.views[vi].scale);
        if !scales.contains(&s) {
            scales.push(s);
        }
    }

    let views = drawing
        .views
        .iter()
        .enumerate()
        .map(|(vi, v)| {
            let space = format!("view:{}", keys[vi]);
            let geometry = layout
                .items
                .iter()
                .find(|it| it.kind == SheetItemKind::ViewGeometry && it.owner_view == Some(vi))
                .map(|it| it.bbox);
            let bands = map
                .spaces
                .iter()
                .filter(|s| s.kind == SpaceKind::Band && s.parent.as_deref() == Some(&space))
                .filter_map(|band| {
                    let side = band.side?;
                    let lanes: Vec<&super::spaces::Space> = map
                        .spaces
                        .iter()
                        .filter(|s| {
                            s.kind == SpaceKind::Lane && s.parent.as_deref() == Some(&band.id)
                        })
                        .collect();
                    let dimensions = band.contents.dimensions.len()
                        + lanes
                            .iter()
                            .map(|l| l.contents.dimensions.len())
                            .sum::<usize>();
                    if dimensions == 0 {
                        return None;
                    }
                    let depth = match side {
                        BandSide::Top | BandSide::Bottom => band.rect.height(),
                        BandSide::Left | BandSide::Right => band.rect.width(),
                    };
                    Some(BandSummary {
                        side,
                        depth_mm: round1(depth),
                        lanes: lanes.len(),
                        dimensions,
                    })
                })
                .collect();
            ViewSummary {
                name: v.name.clone(),
                id: v.id.0,
                kind: view_kind(drawing, vi),
                scale: format_scale(v.scale),
                cell: rect_of(&space).map(|r| paper_box(&r)),
                geometry: geometry.as_ref().map(paper_box),
                centre: geometry.as_ref().map(centre_of),
                space,
                bands,
            }
        })
        .collect();

    let free = map
        .spaces
        .iter()
        .filter(|s| s.kind == SpaceKind::Free)
        .take(SUMMARY_FREE_REGIONS)
        .map(|s| FreeRegion {
            id: s.id.clone(),
            bounds: paper_box(&s.rect),
            size: [round1(s.rect.width()), round1(s.rect.height())],
        })
        .collect();

    LayoutSummary {
        sheet: SheetFacts {
            size: sheet.label(),
            orientation: sheet.orientation,
            width_mm: sheet.width(),
            height_mm: sheet.height(),
            projection: drawing.projection,
        },
        scales,
        fill: report.sheet_utilization,
        frame: paper_box(&frame_rect(&sheet)),
        title_block: rect_of("title-block").map(|r| paper_box(&r)),
        notes: rect_of("notes").map(|r| paper_box(&r)),
        tables: map
            .spaces
            .iter()
            .filter(|s| s.kind == SpaceKind::Table)
            .map(|s| NamedBox {
                id: s.id.clone(),
                bounds: paper_box(&s.rect),
            })
            .collect(),
        views,
        free,
        dimensions: DimensionCounts {
            placed,
            unplaced: unplaced.len(),
            unplaced_first: unplaced
                .iter()
                .take(SUMMARY_UNPLACED_NAMED)
                .map(|(vi, id)| UnplacedDimension {
                    view: drawing.views[*vi].name.clone(),
                    id: id.clone(),
                })
                .collect(),
        },
    }
}

/// The composition of `drawing` from its own `layout` ([`compute_layout`]),
/// space map ([`space_map`]) and quality check ([`verify_drawing`]).
fn composition_of(
    drawing: &Drawing,
    layout: &SheetLayout,
    map: &SpaceMap,
    report: &DrawingQualityReport,
) -> Composition {
    let placed = placed_dimensions(layout).len();
    let unplaced = unplaced_dimensions(drawing, layout);
    let count = |sev: Severity| map.findings.iter().filter(|f| f.severity == sev).count();
    let score = CompositionScore {
        fill: report.sheet_utilization,
        cover: map.cover,
        grade: map.grade,
        bar: map.bar,
        below_bar: map.below_bar,
        spaces: map.spaces.len(),
        finding_errors: count(Severity::Error),
        finding_warnings: count(Severity::Warning),
        layout_errors: report.error_count(),
        layout_warnings: report.warning_count(),
        ink_outside_frame: find_ink_outside_frame(layout, frame_rect(&drawing.sheet())).len(),
        placed,
        unplaced: unplaced.len(),
        min_text_height_mm: map.min_text_height_mm,
        text_height_required_mm: map.text_height_required_mm,
        by_rule: map.by_rule.clone(),
    };
    Composition {
        summary: summary_of(drawing, layout, map, report, placed, &unplaced),
        issues: issues_of(drawing, layout, map, report),
        score,
    }
}

// ── What an edit did ───────────────────────────────────────────────────────

/// What an edit did to a sheet's composition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompositionDelta {
    /// Issues the edit created: in the after reading, not in the before one.
    pub issues_added: Vec<Issue>,
    /// The ids of the issues it resolved.
    pub issues_removed: Vec<String>,
    /// Every score number, `[before, after]`.
    pub score: BTreeMap<String, [Option<f64>; 2]>,
}

/// The change from `before` to `after`, issues told apart by id.
pub fn composition_delta(before: &Composition, after: &Composition) -> CompositionDelta {
    let was: BTreeSet<&str> = before.issues.iter().map(|i| i.id.as_str()).collect();
    let now: BTreeSet<&str> = after.issues.iter().map(|i| i.id.as_str()).collect();
    let after_metrics: BTreeMap<&str, Option<f64>> = after.score.metrics().into_iter().collect();
    CompositionDelta {
        issues_added: after
            .issues
            .iter()
            .filter(|i| !was.contains(i.id.as_str()))
            .cloned()
            .collect(),
        issues_removed: before
            .issues
            .iter()
            .filter(|i| !now.contains(i.id.as_str()))
            .map(|i| i.id.clone())
            .collect(),
        score: before
            .score
            .metrics()
            .into_iter()
            .map(|(name, b)| {
                (
                    name.to_string(),
                    [b, after_metrics.get(name).copied().flatten()],
                )
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two issues with one identity get two ids; the same identities in the
    /// same order get the same ids again.
    ///
    /// Mutation: give every repeat the base digest (drop the `-<n>` suffix)
    /// -> the two ids are equal -> RED.
    #[test]
    fn a_repeated_identity_gets_its_own_id() {
        let identities = vec![
            "spaces|TEXT-CLEAR|view:FRONT|'8','12'".to_string(),
            "spaces|LANE-PITCH|view:FRONT/band:top|d1".to_string(),
            "spaces|TEXT-CLEAR|view:FRONT|'8','12'".to_string(),
        ];
        let ids = assign_ids(&identities);
        assert_eq!(ids.len(), 3);
        assert_ne!(ids[0], ids[2], "a repeat is its own issue: {ids:?}");
        assert!(ids[2].starts_with(&ids[0]), "{ids:?}");
        let unique: BTreeSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), 3, "{ids:?}");
        assert_eq!(assign_ids(&identities), ids, "deterministic");
        assert!(ids[0].starts_with("i-") && ids[0].len() == 10, "{}", ids[0]);
    }

    /// A quality-check message re-measured keeps its identity: numbers are
    /// masked, words are not.
    ///
    /// Mutation: return the message unmasked -> the two utilizations differ
    /// -> RED.
    #[test]
    fn a_re_measured_message_masks_its_numbers() {
        assert_eq!(
            masked("views fill only 9% of the sheet"),
            masked("views fill only 12.5% of the sheet")
        );
        assert_ne!(
            masked("views 'FRONT' and 'TOP' overlap"),
            masked("views 'FRONT' and 'RIGHT' overlap")
        );
    }

    /// Every quality-check kind is named as the wire spells it (serde's
    /// snake_case), so an issue kind is the same string the quality report
    /// and the ontology use.
    #[test]
    fn check_kinds_are_the_wire_names() {
        for k in issue_kinds()
            .iter()
            .skip(super::super::spaces::Rule::ALL.len())
        {
            let parsed: Result<DrawingIssueKind, _> =
                serde_json::from_value(serde_json::Value::String(k.clone()));
            assert!(parsed.is_ok(), "{k} is not a DrawingIssueKind on the wire");
        }
        assert_eq!(
            rule_kind(super::super::spaces::Rule::LanePitch),
            "lane_pitch"
        );
    }
}

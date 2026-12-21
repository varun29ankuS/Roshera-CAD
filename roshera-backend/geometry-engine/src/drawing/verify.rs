//! Drawing quality verification — the perception/feedback layer for 2D
//! drawings, the sheet-space analogue of the watertight / validity
//! oracles for 3D geometry.
//!
//! A drawing can be *geometrically* correct (every polyline is a true
//! projection) yet read as a bad engineering drawing: views overlapping,
//! falling off the sheet, colliding with the title block, crammed into a
//! corner of an oversized sheet, or dimensions stamped on top of the
//! part with no offset. Those are exactly the defects a human means by
//! "it looks bad". This module makes each of them a *measurable*
//! invariant in sheet millimetres, recoverable to a `(view, kind,
//! message)` triple, so every generated drawing self-reports its quality.
//!
//! All geometry is reasoned about in **SVG sheet coordinates** (origin
//! top-left, +x right, +y DOWN, millimetres) — the same frame
//! [`render_drawing_svg`](super::svg::render_drawing_svg) emits — so a
//! reported collision corresponds 1:1 to what the renderer draws. A view
//! point `(vx, vy)` maps to the sheet as
//! `(pos.x + vx·scale, (sheet_h − pos.y) − vy·scale)`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::layout::{compute_layout, Rect2, SheetItemKind};
use super::svg::frame_margins;
use super::types::{Drawing, ProjectionType};

/// Severity of a single quality finding. `Error` fails the report;
/// `Warning` is advisory (the drawing is usable but sub-standard).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

/// Machine-stable classification of a quality finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawingIssueKind {
    /// The drawing carries no views at all.
    NoViews,
    /// A view projected to zero edges (nothing to see).
    EmptyView,
    /// A view's geometry extends past the inner drawing frame / margins.
    ViewOutsideFrame,
    /// A view's geometry overlaps the title block.
    ViewOverlapsTitleBlock,
    /// Two views' geometry bounding boxes overlap.
    ViewOverlap,
    /// The views together cover too little of the printable area — the
    /// part reads as tiny on an oversized sheet ("no sense of size").
    SheetUnderutilized,
    /// The standard third-angle arrangement is broken: Top is not above
    /// Front, or Right is not beside Front.
    ProjectionMisaligned,
    /// A dimension callout sits on / inside the part silhouette instead
    /// of being offset clear of it (no extension line / standoff).
    DimensionOnGeometry,
    /// Two dimension labels in the same view overlap each other.
    DimensionLabelCollision,
    /// A view shows geometry but carries no dimensions.
    UndimensionedView,
    /// Two view labels (or a view label and another text item) overlap on
    /// the sheet — the viewer cannot read which view is which.
    ViewLabelCollision,
    /// Two GD&T sheet items (DatumSymbol and/or FcfBlock) overlap each other
    /// with no ViewLabel in the pair — the annotation is unreadable.
    ///
    /// Complements `ViewLabelCollision`: that invariant polices pairs where
    /// at least one item is a ViewLabel; this one polices GD&T-only pairs
    /// that would otherwise slip through the `pair_has_label` guard.
    GdtSymbolCollision,
    /// The same dimension (same quantized value, same orientation, same
    /// measured interval) appears more than once on the sheet, making the
    /// drawing redundant and potentially misleading.
    RedundantDimension,
    /// The isometric cell's shaded-solid raster and its HLR vector wireframe
    /// are drawn through DIFFERENT iso cameras, so the two representations of
    /// the same part disagree on orientation (an asymmetric feature — e.g. a
    /// bore — lands in a different screen corner in the wireframe than in the
    /// shaded overlay). Both must derive from the one shared iso camera
    /// (`render::camera_basis(CanonicalView::Isometric)`).
    IsoOrientationMismatch,
    /// The hole table sits on other ink: a view's geometry, a view title, the
    /// general notes or the title block. Found by looking at benchmark
    /// sheets (a table printed across the TOP view, another across the
    /// notes) that this check certified clean, because the table was only
    /// ever tested against dimension text.
    HoleTableCollision,
    /// A linear dimension's extension line starts more than
    /// [`EXT_DETACHED_MM`] from the visible ink of the faces it names (ISO
    /// 129-1: an extension line starts a small gap from its feature). A
    /// feature hidden in its view leaves its line detached too: the warning
    /// says which.
    ExtensionLineDetached,
}

/// A single quality finding.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DrawingIssue {
    pub severity: Severity,
    pub kind: DrawingIssueKind,
    pub message: String,
    /// Name of the view the finding belongs to, when view-scoped.
    pub view: Option<String>,
}

/// Structured quality report for a whole drawing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DrawingQualityReport {
    /// `true` iff there are no `Error`-severity issues.
    pub passed: bool,
    /// Fraction `[0, 1]` of the printable area covered by view geometry.
    pub sheet_utilization: f64,
    pub issues: Vec<DrawingIssue>,
}

impl DrawingQualityReport {
    /// Count of `Error`-severity findings.
    pub fn error_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == Severity::Error)
            .count()
    }

    /// Count of `Warning`-severity findings.
    pub fn warning_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == Severity::Warning)
            .count()
    }

    /// True if any issue of the given kind is present.
    pub fn has(&self, kind: DrawingIssueKind) -> bool {
        self.issues.iter().any(|i| i.kind == kind)
    }
}

// ── Rect2 helpers used only by this module ────────────────────────────

/// True when `inner` is fully inside `outer` (allowing `tol` mm of overhang).
pub(crate) fn rect_contains(outer: &Rect2, inner: &Rect2, tol: f64) -> bool {
    inner.x0 >= outer.x0 - tol
        && inner.x1 <= outer.x1 + tol
        && inner.y0 >= outer.y0 - tol
        && inner.y1 <= outer.y1 + tol
}

/// The sheet area a view occupies: its geometry `geo` (sheet mm) plus, for a
/// dimensioned view, the band its dimensions render in -- they are offset
/// LEFT of and BELOW the view (see `svg::render_dimensions`), so a callout
/// that would run off the sheet or into a neighbour is part of the view.
/// The isometric (no dimensions) is its bare silhouette. The one definition
/// both [`verify_drawing`] and a view drag (`Drawing::edit_view`) police.
pub(crate) fn view_footprint(view: &super::types::ProjectedView, geo: Rect2) -> Rect2 {
    if view.dimensions.is_empty() {
        geo
    } else {
        Rect2 {
            x0: geo.x0 - DIM_MARGIN_MM,
            y0: geo.y0,
            x1: geo.x1,
            y1: geo.y1 + DIM_MARGIN_MM,
        }
    }
}

/// How far a view of `kind` sits off its projection line with FRONT, in sheet
/// mm, measured between geometry centres: TOP and BOTTOM share FRONT's column
/// (the x-centres), LEFT and RIGHT share its row (the y-centres). `None` for
/// a view with no projection line (front, isometric, custom).
pub fn projection_line_offset(kind: &ProjectionType, front: &Rect2, view: &Rect2) -> Option<f64> {
    let cx = |r: &Rect2| 0.5 * (r.x0 + r.x1);
    let cy = |r: &Rect2| 0.5 * (r.y0 + r.y1);
    match kind {
        ProjectionType::Top | ProjectionType::Bottom => Some((cx(front) - cx(view)).abs()),
        ProjectionType::Left | ProjectionType::Right => Some((cy(front) - cy(view)).abs()),
        _ => None,
    }
}

/// True when a view `offset` mm off its projection line reads as on it.
pub fn on_projection_line(offset: f64) -> bool {
    offset <= ALIGN_TOL_MM
}

// ── Tunables (all millimetres) ──────────────────────────────────────

/// Slack allowed before two rects count as overlapping / out of bounds.
pub(crate) const SLACK_MM: f64 = 0.5;
/// Dimension band reserved to the left of and below a dimensioned view —
/// matches the standoff + stacking + text in `svg::render_dimensions`.
/// `pub(crate)`: the pictorial-isometric free-space search
/// (`dimensioning::attach_pictorial_iso`) expands dimensioned views by this
/// same margin so it clears dimension ink exactly where this verifier polices.
pub(crate) const DIM_MARGIN_MM: f64 = 22.0;
/// Centre-alignment tolerance for the third-angle arrangement.
const ALIGN_TOL_MM: f64 = 2.0;
/// Below this fraction of the printable area, the sheet reads as empty.
pub(crate) const MIN_UTILIZATION: f64 = 0.10;

/// The fraction of the printable area (the frame less the title block) that
/// `geometry_area` sheet mm² of view geometry covers, in `[0, 1]`: the one
/// measure behind [`DrawingQualityReport::sheet_utilization`] and the space
/// map's `EMPTY` rule (`super::spaces`).
pub(crate) fn utilization_of(geometry_area: f64, frame: &Rect2, title_block: &Rect2) -> f64 {
    let printable = (frame.area() - title_block.area()).max(1.0);
    (geometry_area / printable).clamp(0.0, 1.0)
}

/// Verify a drawing's layout/annotation quality. Pure function of the
/// `Drawing` — no kernel access — so it is cheap to run on every
/// generated sheet and to gate in tests.
pub fn verify_drawing(drawing: &Drawing) -> DrawingQualityReport {
    let mut issues: Vec<DrawingIssue> = Vec::new();

    if drawing.views.is_empty() {
        issues.push(error(
            DrawingIssueKind::NoViews,
            "drawing has no views".to_string(),
            None,
        ));
        return finalize(issues, 0.0);
    }

    let w = drawing.sheet().width();
    let h = drawing.sheet().height();

    // ── Single layout computation — all geometry reads come from here ────
    // `compute_layout` is the one canonical placement model: it owns
    // ViewGeometry bboxes, the TitleBlock rect, ViewLabel placements, and
    // PlacedDimension anchors. `verify_drawing` reads from it; it does not
    // recompute any geometry independently.
    let layout = compute_layout(drawing);

    // Derive the drawing frame from the sheet margins. The frame is the
    // inset rectangle that encloses all view geometry and labels; it is
    // NOT a layout item (layout items live inside the frame), but it must
    // be consistent with what the renderer draws. `frame_margins` is the
    // single definition shared by svg.rs, layout.rs, and verify.rs.
    let (ml, mr, mt, mb) = frame_margins(&drawing.sheet_size);
    let frame = Rect2 {
        x0: ml,
        y0: mt,
        x1: w - mr,
        y1: h - mb,
    };

    // The title-block rect is read directly from the layout's TitleBlock
    // item — the same rect the renderer draws and the viewer sees.
    let title_block: Rect2 = layout
        .items
        .iter()
        .find(|it| it.kind == SheetItemKind::TitleBlock)
        .map(|it| it.bbox)
        .unwrap_or_else(|| {
            // Degenerate (zero-view) drawing: use an empty rect at the
            // bottom-right corner so overlap checks never fire spuriously.
            Rect2 {
                x0: frame.x1,
                y0: frame.y1,
                x1: frame.x1,
                y1: frame.y1,
            }
        });

    let mut rects: Vec<(String, Rect2)> = Vec::new();
    let mut ink_area = 0.0;

    for (idx, v) in drawing.views.iter().enumerate() {
        let name = v.name.clone();

        // A view whose only content is analytic circles/ellipses (Fix 2 can
        // move a rim's ink out of `polylines` entirely) is not empty — check
        // every shape class the projector can populate, not just polylines.
        if !view_has_geometry(v) {
            issues.push(warning(
                DrawingIssueKind::EmptyView,
                format!("view '{name}' projected to no edges"),
                Some(name.clone()),
            ));
        }

        // Read the view's geometry rect from the layout's ViewGeometry item
        // (keyed by owner_view index) instead of calling view_geometry_rect
        // independently. This is the same rect the renderer uses.
        let geo = layout
            .items
            .iter()
            .find(|it| it.kind == SheetItemKind::ViewGeometry && it.owner_view == Some(idx))
            .map(|it| it.bbox);

        if let Some(r) = geo {
            ink_area += r.area();
            // Dimensions render offset LEFT of and BELOW the view, so the
            // space they occupy is part of the view's footprint.
            let footprint = view_footprint(v, r);
            if !rect_contains(&frame, &footprint, SLACK_MM) {
                issues.push(error(
                    DrawingIssueKind::ViewOutsideFrame,
                    format!("view '{name}' (with its dimensions) extends past the drawing frame"),
                    Some(name.clone()),
                ));
            }
            if footprint.intersects(&title_block, SLACK_MM) {
                issues.push(error(
                    DrawingIssueKind::ViewOverlapsTitleBlock,
                    format!("view '{name}' overlaps the title block"),
                    Some(name.clone()),
                ));
            }
            rects.push((name, footprint));
        }
    }

    // Pairwise view overlap.
    for i in 0..rects.len() {
        for j in (i + 1)..rects.len() {
            if rects[i].1.intersects(&rects[j].1, SLACK_MM) {
                issues.push(error(
                    DrawingIssueKind::ViewOverlap,
                    format!("views '{}' and '{}' overlap", rects[i].0, rects[j].0),
                    None,
                ));
            }
        }
    }

    // Sheet utilization.
    let utilization = utilization_of(ink_area, &frame, &title_block);
    if utilization < MIN_UTILIZATION {
        issues.push(warning(
            DrawingIssueKind::SheetUnderutilized,
            format!(
                "views fill only {:.0}% of the sheet — scale up or use a smaller sheet",
                utilization * 100.0
            ),
            None,
        ));
    }

    check_alignment(drawing, &layout, &mut issues);

    // ── ViewLabelCollision + GdtSymbolCollision detection ────────────────
    // Two sub-checks, both using the layout already computed above:
    //
    // (a) ViewLabel × {ViewLabel | DimensionText | NoteText | GD&T items}:
    //     at least one item must be a ViewLabel → fires ViewLabelCollision.
    //     NoteText items (unit/tolerance/projection note lines) are included:
    //     they are layout items since Task 8 and must not be obscured by view
    //     geometry or labels.
    //     DimText↔DimText collision is handled separately by
    //     check_dimension_label_collisions (DimensionLabelCollision).
    //
    // (b) GD&T × GD&T pairs (DatumSymbol or FcfBlock, NO ViewLabel in pair):
    //     fires GdtSymbolCollision.  These pairs were previously invisible to
    //     the verifier because the `pair_has_label` guard short-circuited
    //     before reaching them — a coverage gap closed here.
    //
    // (c) ViewLabel × ViewGeometry of a DIFFERENT view: a label legitimately
    //     sits near its OWN view's geometry (placement avoids it, but same-view
    //     pairing would false-positive on the fallback slots). Cross-view overlap
    //     IS a placement failure — placement treats all geometry rects as
    //     obstacles, so any such overlap indicates the fallback landed on a
    //     neighbour's geometry.
    let label_items: Vec<&super::layout::SheetItem> = layout
        .items
        .iter()
        .filter(|it| {
            matches!(
                it.kind,
                // ProjectionSymbol is deliberately EXCLUDED from text-collision pairs:
                // it lives inside the title-block zone, which the view-placement checks
                // already treat as an obstacle - pairing it here would double-report
                // every title-block intrusion.
                SheetItemKind::ViewLabel
                    | SheetItemKind::DimensionText
                    | SheetItemKind::NoteText
                    | SheetItemKind::CuttingPlaneLabel
                    | SheetItemKind::DetailLabel
                    | SheetItemKind::DatumSymbol
                    | SheetItemKind::FcfBlock
            )
        })
        .collect();
    for i in 0..label_items.len() {
        for j in (i + 1)..label_items.len() {
            if !label_items[i].bbox.intersects(&label_items[j].bbox, 0.2) {
                continue;
            }
            let pair_has_label = label_items[i].kind == SheetItemKind::ViewLabel
                || label_items[j].kind == SheetItemKind::ViewLabel;
            let pair_is_gdt = matches!(
                label_items[i].kind,
                SheetItemKind::DatumSymbol | SheetItemKind::FcfBlock
            ) && matches!(
                label_items[j].kind,
                SheetItemKind::DatumSymbol | SheetItemKind::FcfBlock
            );
            if pair_has_label {
                issues.push(error(
                    DrawingIssueKind::ViewLabelCollision,
                    format!(
                        "text '{}' collides with '{}'",
                        label_items[i].text.as_deref().unwrap_or("?"),
                        label_items[j].text.as_deref().unwrap_or("?")
                    ),
                    None,
                ));
            } else if pair_is_gdt {
                issues.push(error(
                    DrawingIssueKind::GdtSymbolCollision,
                    format!(
                        "GD&T annotation '{}' overlaps '{}'",
                        label_items[i].text.as_deref().unwrap_or("?"),
                        label_items[j].text.as_deref().unwrap_or("?")
                    ),
                    None,
                ));
            }
        }
    }
    // (b) ViewLabel bbox intersecting a ViewGeometry item of a DIFFERENT view.
    let view_labels: Vec<&super::layout::SheetItem> = layout
        .items
        .iter()
        .filter(|it| it.kind == SheetItemKind::ViewLabel)
        .collect();
    let view_geoms: Vec<&super::layout::SheetItem> = layout
        .items
        .iter()
        .filter(|it| it.kind == SheetItemKind::ViewGeometry)
        .collect();
    for lbl in &view_labels {
        for geo in &view_geoms {
            // Skip same-view pair: a label may legitimately sit near its own
            // geometry (it is anchored to it), so same-view pairing would
            // false-positive on the fallback slots.
            if lbl.owner_view == geo.owner_view {
                continue;
            }
            if lbl.bbox.intersects(&geo.bbox, 0.2) {
                issues.push(error(
                    DrawingIssueKind::ViewLabelCollision,
                    format!(
                        "label '{}' overlaps the geometry of another view",
                        lbl.text.as_deref().unwrap_or("?"),
                    ),
                    None,
                ));
            }
        }
    }

    // ── RedundantDimension detection ─────────────────────────────────────
    check_redundant_dimensions(drawing, &mut issues);
    check_extension_lines_apart(&layout, &mut issues);
    check_extension_lines_attached(drawing, &layout, &mut issues);

    // ── DimensionLabelCollision detection ─────────────────────────────────
    check_dimension_label_collisions(&layout, &mut issues);

    // ── HoleTableCollision detection ────────────────────────────────────
    check_hole_table_clear(&layout, &mut issues);

    // ── DimensionOnGeometry detection ─────────────────────────────────────
    check_dimension_on_geometry(&layout, drawing, &mut issues);

    // ── UndimensionedView detection ───────────────────────────────────────
    check_undimensioned_views(drawing, &mut issues);

    // ── IsoOrientationMismatch detection ──────────────────────────────────
    check_iso_orientation_agreement(drawing, &mut issues);

    finalize(issues, utilization)
}

/// Orthographic alignment (either angle): Top and Bottom in line with Front
/// (shared x-centre), Right and Left directly beside Front (shared y-centre).
///
/// Reads each view's geometry rect from the `layout`'s `ViewGeometry` items
/// (keyed by `owner_view` index into `drawing.views`) — no independent
/// coordinate computation. The drawing reference is needed only to look up
/// each view's `ProjectionType`.
fn check_alignment(
    drawing: &Drawing,
    layout: &super::layout::SheetLayout,
    issues: &mut Vec<DrawingIssue>,
) {
    // For each projection kind, find the ViewGeometry item whose owner_view
    // index points to a view with that projection.
    let rect_of = |want: fn(&ProjectionType) -> bool| -> Option<Rect2> {
        drawing
            .views
            .iter()
            .enumerate()
            .find(|(_, v)| want(&v.projection))
            .and_then(|(idx, _)| {
                layout
                    .items
                    .iter()
                    .find(|it| it.kind == SheetItemKind::ViewGeometry && it.owner_view == Some(idx))
                    .map(|it| it.bbox)
            })
    };

    let Some(front) = rect_of(|p| matches!(p, ProjectionType::Front)) else {
        return;
    };
    // TOP and BOTTOM share FRONT's column; LEFT and RIGHT share its row.
    let checks: [(ProjectionType, fn(&ProjectionType) -> bool, &str); 4] = [
        (
            ProjectionType::Top,
            |p| matches!(p, ProjectionType::Top),
            "Top view is not vertically aligned with the Front view",
        ),
        (
            ProjectionType::Bottom,
            |p| matches!(p, ProjectionType::Bottom),
            "Bottom view is not vertically aligned with the Front view",
        ),
        (
            ProjectionType::Right,
            |p| matches!(p, ProjectionType::Right),
            "Right view is not horizontally aligned with the Front view",
        ),
        (
            ProjectionType::Left,
            |p| matches!(p, ProjectionType::Left),
            "Left view is not horizontally aligned with the Front view",
        ),
    ];
    for (kind, want, message) in checks {
        let Some(r) = rect_of(want) else { continue };
        if projection_line_offset(&kind, &front, &r).is_some_and(|o| !on_projection_line(o)) {
            issues.push(warning(
                DrawingIssueKind::ProjectionMisaligned,
                message.to_string(),
                None,
            ));
        }
    }
}

/// Detect dimensions that are logically redundant.
///
/// Two detection modes:
///
/// 1. **Cross-view entity duplicate**: the same B-Rep face set (`d.entities`,
///    non-empty) and dimension kind appears on more than one view — the same
///    named feature is being called out twice. Whole-part extents
///    (`entities` is empty) are skipped here; they legitimately appear in
///    multiple views to give context.
///
///    **Tabled-position exception**: `kind == "position"` dimensions whose
///    faces are all a tabled bore's `face_entities` are excluded from
///    this check. Position dims for tabled bores are represented in the hole
///    table (X/Y columns) rather than the general dim stack, so their
///    appearance in multiple views is by design — both views carry the dim for
///    view-space completeness, but neither is rendered as a redundant callout.
///
/// 2. **Same-view same-interval**: within one view, two dimensions with the
///    same orientation (H or V) have interval endpoints that coincide within
///    0.5 mm in sheet space. This catches "10.00 plate-thickness + 10.00
///    bore-length both stacked on the same vertical interval in FRONT".
/// Does the sheet STATE this dimension? Not when the edit authored on it
/// marks it a reference dimension (inked in parentheses: given for
/// information, not a second statement of the size) or takes it off the
/// sheet (a suppression). Only stated dimensions can be stated twice.
fn states(drawing: &Drawing, d: &super::dimensioning::Dimension2d) -> bool {
    let edit = d.key.as_ref().and_then(|k| drawing.dimension_edits.get(k));
    !edit.is_some_and(|e| {
        e.suppressed.is_some()
            || matches!(
                e.tolerance,
                Some(super::dimension_edit::DimTolerance::Reference)
            )
    })
}

fn check_redundant_dimensions(drawing: &Drawing, issues: &mut Vec<DrawingIssue>) {
    // Build the tabled-face-id set from the drawing's hole sites (same set
    // that `place_dimensions` uses to suppress rendering). Position dims for
    // tabled bores are excluded from the cross-view duplicate check.
    let tabled_face_ids: std::collections::HashSet<u32> = drawing
        .hole_sites
        .iter()
        .flat_map(|s| s.face_entities.iter().copied())
        .collect();

    // ── Cross-view entity check ──────────────────────────────────────────
    // Key: (sorted entity ids, kind) → Vec<view_name>. Only for non-empty
    // entity lists (named features, not whole-part extents).
    {
        // The measured DIRECTION joins the key: a feature's X and Y location
        // (a hole pattern's first hole, an untabled bore's two offsets) are two
        // dimensions of one feature, not one dimension inked twice.
        // A diameter is one circle: a frustum's face has two (its large and
        // its small end, a weld-neck hub's Ø75 and Ø60.3), and those are two
        // dimensions of one face, so a diameter's key carries its value.
        type Key = (Vec<u32>, String, [i64; 3], Option<i64>);
        let mut entity_key: HashMap<Key, Vec<String>> = HashMap::new();
        for v in &drawing.views {
            for d in &v.dimensions {
                if d.entities.is_empty() || !states(drawing, d) {
                    continue;
                }
                // Tabled-position exception: skip position dims for tabled bores.
                // These are correctly in multiple views for projection purposes but
                // rendered only in the hole table, not as redundant dim callouts.
                if d.kind == "position"
                    && !tabled_face_ids.is_empty()
                    && d.entities.iter().all(|eid| tabled_face_ids.contains(eid))
                {
                    continue;
                }
                let mut sorted = d.entities.clone();
                sorted.sort_unstable();
                let qdir = d.dir3.map_or([0; 3], |v| {
                    [
                        (v[0].abs() * 100.0).round() as i64,
                        (v[1].abs() * 100.0).round() as i64,
                        (v[2].abs() * 100.0).round() as i64,
                    ]
                });
                let circle = (d.kind == "diameter").then(|| (d.value * 1e3).round() as i64);
                entity_key
                    .entry((sorted, d.kind.clone(), qdir, circle))
                    .or_default()
                    .push(v.name.clone());
            }
        }
        for ((_, kind, _, _), views) in &entity_key {
            if views.len() < 2 {
                continue;
            }
            // Report each pair once.
            for i in 0..views.len() {
                for j in (i + 1)..views.len() {
                    issues.push(error(
                        DrawingIssueKind::RedundantDimension,
                        format!(
                            "{} dimension for the same feature appears in both '{}' and '{}'",
                            kind, views[i], views[j]
                        ),
                        None,
                    ));
                }
            }
        }
    }

    // ── Same-view same-interval check ────────────────────────────────────
    // Within each view, look for pairs of dimensions with the same orientation
    // whose intervals (lo..hi in the view's part millimetres) coincide within
    // `SAME_INTERVAL_MM`.
    //
    // Only dimensions that are INKED take part: a bore's size and location
    // the hole table states are rows of the table, not lines on the view
    // (`layout` never draws them), so two of them cannot print on each
    // other's lines. Two tabled holes 0.18 mm apart in Y (an aerofoil rib's
    // lightening hole and spar bore) are two rows, 17.9 and 18.08 -- at 1:2
    // their un-inked location dimensions came 0.09 mm apart on paper and were
    // reported as one interval stated twice.
    let table_faces = super::layout::tabled_face_ids(drawing);
    let stated_by_table = |d: &super::dimensioning::Dimension2d| {
        matches!(d.kind.as_str(), "position" | "diameter")
            && !d.entities.is_empty()
            && d.entities.iter().all(|e| table_faces.contains(e))
    };
    for v in &drawing.views {
        struct Lin {
            lo: f64,
            hi: f64,
            orient: char,
            label: String,
        }
        let mut lins: Vec<Lin> = Vec::new();
        for d in v
            .dimensions
            .iter()
            .filter(|d| !stated_by_table(d) && states(drawing, d))
        {
            let dx = (d.a[0] - d.b[0]).abs();
            let dy = (d.a[1] - d.b[1]).abs();
            // An arc's radius is a leader on that arc, not an interval: two
            // radius callouts in line are two features (as the dimension
            // selector treats them). They were reported as one interval
            // stated twice ('11× R3' and '5× R4.1', CADGenBench 115).
            if d.kind == "angle" || d.kind == "radius" || (dx < 1e-6 && dy < 1e-6) {
                continue;
            }
            let orient = if dx >= dy { 'H' } else { 'V' };
            let (lo, hi) = if orient == 'H' {
                (d.a[0].min(d.b[0]), d.a[0].max(d.b[0]))
            } else {
                (d.a[1].min(d.b[1]), d.a[1].max(d.b[1]))
            };
            lins.push(Lin {
                lo,
                hi,
                orient,
                label: d.label.clone(),
            });
        }
        for i in 0..lins.len() {
            for j in (i + 1)..lins.len() {
                if lins[i].orient != lins[j].orient {
                    continue;
                }
                // The same interval stated twice, on the part (two different
                // intervals the scale puts on top of each other are not one:
                // that is what their drawn lines say, below).
                let same = (lins[i].lo - lins[j].lo).abs() < SAME_INTERVAL_MM
                    && (lins[i].hi - lins[j].hi).abs() < SAME_INTERVAL_MM;
                if !same {
                    continue;
                }
                issues.push(error(
                    DrawingIssueKind::RedundantDimension,
                    format!(
                        "view '{}': '{}' and '{}' bracket the same interval",
                        v.name, lins[i].label, lins[j].label
                    ),
                    Some(v.name.clone()),
                ));
            }
        }
    }
}

/// Two placed dimensions print on each other's lines when an extension line
/// of one runs beside an extension line of the other, closer than
/// [`super::layout::EXT_LINES_APART_MM`] and along more than a millimetre of
/// both, without being the same line (a shared datum line is drawn once):
/// the two read as one thick line, and which feature each number belongs to
/// cannot be told. Read from the DRAWN lines: two near-equal intervals drawn
/// on opposite sides of the view (staggered) are clear. One
/// `RedundantDimension` per pair ([`find_dimensions_on_each_others_lines`]).
fn check_extension_lines_apart(
    layout: &super::layout::SheetLayout,
    issues: &mut Vec<DrawingIssue>,
) {
    for (i, j) in find_dimensions_on_each_others_lines(layout) {
        let (a, b) = (&layout.dimensions[i], &layout.dimensions[j]);
        issues.push(error(
            DrawingIssueKind::RedundantDimension,
            format!(
                "'{}' and '{}' print on each other's lines: their extension lines \
                 run less than {} mm apart",
                a.label,
                b.label,
                super::layout::EXT_LINES_APART_MM
            ),
            None,
        ));
    }
}

/// How far (sheet mm) an extension line may start from the visible ink of
/// its feature: the layout's gap (1.5 mm) and a half millimetre of drawing
/// slack.
pub const EXT_DETACHED_MM: f64 = 2.0;

/// The distance (sheet mm) from `p` to the nearest VISIBLE ink of `faces`
/// in `view`: polylines by their source faces, circles by theirs. With
/// `faces` empty (an overall extent) or no polyline provenance on the view,
/// every visible polyline counts. Infinite when the faces show no visible
/// ink at all.
pub fn extension_line_detached_mm(
    view: &super::types::ProjectedView,
    sheet_h: f64,
    faces: &[u32],
    p: [f64; 2],
) -> f64 {
    let named = |fs: &[u32]| faces.is_empty() || fs.iter().any(|f| faces.contains(f));
    let any_sources = !view.polyline_sources.is_empty();
    let to_sheet = |q: [f64; 2]| -> [f64; 2] {
        [
            view.position_mm[0] + q[0] * view.scale,
            (sheet_h - view.position_mm[1]) - q[1] * view.scale,
        ]
    };
    let seg = |a: [f64; 2], b: [f64; 2]| -> f64 {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l2 = dx * dx + dy * dy;
        let t = if l2 < 1e-18 {
            0.0
        } else {
            (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
        };
        ((p[0] - a[0] - t * dx).powi(2) + (p[1] - a[1] - t * dy).powi(2)).sqrt()
    };
    let mut best = f64::INFINITY;
    for (i, pl) in view.polylines.iter().enumerate() {
        let ok = faces.is_empty()
            || !any_sources
            || view
                .polyline_sources
                .get(i)
                .is_some_and(|src| named(&src.face_ids));
        if !ok {
            continue;
        }
        for w in pl.points.windows(2) {
            best = best.min(seg(to_sheet(w[0]), to_sheet(w[1])));
        }
    }
    for c in view.circles.iter().filter(|c| named(&c.face_ids)) {
        let centre = to_sheet([c.cx, c.cy]);
        let r = c.r * view.scale.abs();
        let d = ((p[0] - centre[0]).powi(2) + (p[1] - centre[1]).powi(2)).sqrt();
        best = best.min((d - r).abs());
    }
    best
}

/// Grid cell (sheet mm) of [`NearInk`].
const NEAR_CELL_MM: f64 = 4.0;

/// A view's visible polylines on the sheet in a grid, so "is there ink of
/// these faces within 2 mm of this point" reads a few cells, not every
/// segment of the view (the check runs on every sheet the search builds).
struct NearInk {
    segs: Vec<([f64; 2], [f64; 2], usize)>,
    grid: HashMap<(i64, i64), Vec<usize>>,
}

impl NearInk {
    fn of(view: &super::types::ProjectedView, sheet_h: f64) -> Self {
        let to_sheet = |q: [f64; 2]| -> [f64; 2] {
            [
                view.position_mm[0] + q[0] * view.scale,
                (sheet_h - view.position_mm[1]) - q[1] * view.scale,
            ]
        };
        let cell = |v: f64| (v / NEAR_CELL_MM).floor() as i64;
        let mut segs = Vec::new();
        let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        for (i, pl) in view.polylines.iter().enumerate() {
            for w in pl.points.windows(2) {
                let (a, b) = (to_sheet(w[0]), to_sheet(w[1]));
                let si = segs.len();
                segs.push((a, b, i));
                // The cells the segment passes, walked along it at half a
                // cell a step (a long diagonal's bounding box would be most
                // of the view).
                let len = (b[0] - a[0]).hypot(b[1] - a[1]);
                let steps = (len / (0.5 * NEAR_CELL_MM)).ceil().max(1.0) as usize;
                let mut last = None;
                for k in 0..=steps {
                    let t = k as f64 / steps as f64;
                    let c = (
                        cell(a[0] + t * (b[0] - a[0])),
                        cell(a[1] + t * (b[1] - a[1])),
                    );
                    if last != Some(c) {
                        grid.entry(c).or_default().push(si);
                        last = Some(c);
                    }
                }
            }
        }
        NearInk { segs, grid }
    }

    /// Is there visible ink of `faces` (any, when empty or the view has no
    /// provenance) within `r` (at most a cell) of `p`?
    fn near(
        &self,
        view: &super::types::ProjectedView,
        sheet_h: f64,
        faces: &[u32],
        p: [f64; 2],
        r: f64,
    ) -> bool {
        let named = |fs: &[u32]| faces.is_empty() || fs.iter().any(|f| faces.contains(f));
        let any_sources = !view.polyline_sources.is_empty();
        let (cx, cy) = (
            (p[0] / NEAR_CELL_MM).floor() as i64,
            (p[1] / NEAR_CELL_MM).floor() as i64,
        );
        let seg = |a: [f64; 2], b: [f64; 2]| -> f64 {
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let l2 = dx * dx + dy * dy;
            let t = if l2 < 1e-18 {
                0.0
            } else {
                (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
            };
            ((p[0] - a[0] - t * dx).powi(2) + (p[1] - a[1] - t * dy).powi(2)).sqrt()
        };
        for gx in cx - 1..=cx + 1 {
            for gy in cy - 1..=cy + 1 {
                for &si in self.grid.get(&(gx, gy)).into_iter().flatten() {
                    let (a, b, pi) = self.segs[si];
                    let ok = faces.is_empty()
                        || !any_sources
                        || view
                            .polyline_sources
                            .get(pi)
                            .is_some_and(|src| named(&src.face_ids));
                    if ok && seg(a, b) <= r {
                        return true;
                    }
                }
            }
        }
        view.circles.iter().filter(|c| named(&c.face_ids)).any(|c| {
            let centre = [
                view.position_mm[0] + c.cx * view.scale,
                (sheet_h - view.position_mm[1]) - c.cy * view.scale,
            ];
            let d = (p[0] - centre[0]).hypot(p[1] - centre[1]);
            (d - c.r * view.scale.abs()).abs() <= r
        })
    }
}

/// Every stacked linear dimension's extension lines start at its feature
/// ([`extension_line_detached_mm`] within [`EXT_DETACHED_MM`]); one
/// `ExtensionLineDetached` warning per dimension that does not. Ordinate
/// values, angles' arcs and leaders are not stacked dimensions.
fn check_extension_lines_attached(
    drawing: &Drawing,
    layout: &super::layout::SheetLayout,
    issues: &mut Vec<DrawingIssue>,
) {
    let sheet_h = drawing.sheet().height();
    let mut grids: HashMap<usize, NearInk> = HashMap::new();
    for pd in &layout.dimensions {
        let leader = (pd.ext[1][0][0] - pd.ext[1][1][0]).abs() < 1e-9
            && (pd.ext[1][0][1] - pd.ext[1][1][1]).abs() < 1e-9;
        let square = (pd.line[0][0] - pd.line[1][0]).abs() < 1e-9
            || (pd.line[0][1] - pd.line[1][1]).abs() < 1e-9;
        if pd.ordinate || pd.arc.is_some() || leader || !square {
            continue;
        }
        let Some(view) = drawing.views.get(pd.owner_view) else {
            continue;
        };
        let Some(dim) = view.dimensions.iter().find(|d| d.id == pd.dim_id) else {
            continue;
        };
        // The fast answer first: every end within reach of its feature (a
        // location's datum end of any part ink) needs no measuring.
        let grid = grids
            .entry(pd.owner_view)
            .or_insert_with(|| NearInk::of(view, sheet_h));
        let named_near: Vec<bool> = pd
            .ext
            .iter()
            .map(|e| grid.near(view, sheet_h, &dim.entities, e[0], EXT_DETACHED_MM))
            .collect();
        let locates = matches!(dim.kind.as_str(), "position" | "location") && dim.datum.is_some();
        let attached = if locates && named_near.iter().any(|&n| n) {
            pd.ext
                .iter()
                .zip(&named_near)
                .all(|(e, &n)| n || grid.near(view, sheet_h, &[], e[0], EXT_DETACHED_MM))
        } else {
            named_near.iter().all(|&n| n)
        };
        if attached {
            continue;
        }
        let named: Vec<f64> = pd
            .ext
            .iter()
            .map(|e| extension_line_detached_mm(view, sheet_h, &dim.entities, e[0]))
            .collect();
        // A location runs from its datum, which names no face: once its
        // feature end is attached, its datum end starts at the part.
        let from_datum = matches!(dim.kind.as_str(), "position" | "location")
            && dim.datum.is_some()
            && named.iter().any(|&n| n <= EXT_DETACHED_MM);
        let worst = pd
            .ext
            .iter()
            .zip(&named)
            .map(|(e, &n)| {
                if from_datum {
                    n.min(extension_line_detached_mm(view, sheet_h, &[], e[0]))
                } else {
                    n
                }
            })
            .fold(0.0_f64, f64::max);
        if worst <= EXT_DETACHED_MM {
            continue;
        }
        let why = if super::layout::diameter_on_circle_view(view, dim) {
            format!(
                "starts {worst:.1} mm from its circle: a diameter on its circle view is \
                 stated across the circle or on the side view"
            )
        } else if worst.is_finite() {
            format!("starts {worst:.1} mm from the faces it names")
        } else {
            "names faces with no visible ink in this view".to_string()
        };
        issues.push(warning(
            DrawingIssueKind::ExtensionLineDetached,
            format!("'{}' ({}): an extension line {why}", pd.label, dim.kind),
            Some(view.name.clone()),
        ));
    }
}

/// Every pair `(i, j)`, `i < j`, of `layout.dimensions` printed on each
/// other's lines ([`check_extension_lines_apart`]): each extension line of
/// one beside one of the other's, and not both the same lines. The one
/// measurement behind that check and the sheet's DETAIL views
/// ([`super::detail_view`]), so the trigger and the report cannot disagree.
pub(crate) fn find_dimensions_on_each_others_lines(
    layout: &super::layout::SheetLayout,
) -> Vec<(usize, usize)> {
    let dims = &layout.dimensions;
    let mut out = Vec::new();
    for i in 0..dims.len() {
        for j in (i + 1)..dims.len() {
            if on_each_others_lines(&dims[i], &dims[j]) {
                out.push((i, j));
            }
        }
    }
    out
}

/// Do two placed dimensions print on each other's lines
/// ([`find_dimensions_on_each_others_lines`])? The one test the check and the
/// layout's aligned placement (`layout::place_aligned`) share.
pub(crate) fn on_each_others_lines(
    a: &super::layout::PlacedDimension,
    b: &super::layout::PlacedDimension,
) -> bool {
    if a.owner_view != b.owner_view || a.arc.is_some() || b.arc.is_some() {
        return false;
    }
    // Two ordinate values have one line each: their lines from the
    // part, beside each other closer than the lines-apart limit at
    // two different features, read as one line. (Their `ext[1]` is a
    // point or a jog, so the two-line test below never fires for
    // them, and a ladder drawn 1:5 -- features 1.3 mm apart, 0.26 mm
    // on paper -- would certify clean.)
    if a.ordinate || b.ordinate {
        return a.ordinate && b.ordinate && ordinate_lines_beside(&a.ext[0], &b.ext[0]);
    }
    // Two PARALLEL extension lines, in any direction (an aligned
    // dimension's run square to its slanted line): their gap is the
    // distance between the lines, their overlap is along them.
    let close = |ea: &[[f64; 2]; 2], eb: &[[f64; 2]; 2]| {
        let dir = |e: &[[f64; 2]; 2]| {
            let (dx, dy) = (e[1][0] - e[0][0], e[1][1] - e[0][1]);
            let len = dx.hypot(dy);
            (len > 1e-9).then(|| [dx / len, dy / len])
        };
        let (Some(u), Some(v)) = (dir(ea), dir(eb)) else {
            return false;
        };
        if (u[0] * v[1] - u[1] * v[0]).abs() > 1e-9 {
            return false;
        }
        let n = [-u[1], u[0]];
        let gap = ((eb[0][0] - ea[0][0]) * n[0] + (eb[0][1] - ea[0][1]) * n[1]).abs();
        let t = |p: [f64; 2]| p[0] * u[0] + p[1] * u[1];
        let (a0, a1) = (t(ea[0]).min(t(ea[1])), t(ea[0]).max(t(ea[1])));
        let (b0, b1) = (t(eb[0]).min(t(eb[1])), t(eb[0]).max(t(eb[1])));
        let overlap = a1.min(b1) - a0.max(b0);
        // Beside each other, or the very same line (a shared datum
        // line, drawn once) -- the pair is then on each other's
        // lines only if their OTHER lines are beside each other.
        gap < super::layout::EXT_LINES_APART_MM && overlap > 1.0
    };
    let apart = |ea: &[[f64; 2]; 2], eb: &[[f64; 2]; 2]| {
        (ea[0][0] - eb[0][0]).abs().max((ea[0][1] - eb[0][1]).abs()) > super::layout::CHAIN_EPS
            || (ea[1][0] - eb[1][0]).abs().max((ea[1][1] - eb[1][1]).abs())
                > super::layout::CHAIN_EPS
    };
    // The WHOLE dimension on the other's lines, as the interval check
    // it replaces had it (both ends): each extension line of one
    // beside one of the other's, and not both the same lines. One
    // pair of close lines alone is not reported here.
    let beside = [(0usize, 1usize), (1, 0)].iter().any(|&(i, j)| {
        close(&a.ext[0], &b.ext[i])
            && close(&a.ext[1], &b.ext[j])
            && (apart(&a.ext[0], &b.ext[i]) || apart(&a.ext[1], &b.ext[j]))
    });
    beside
}

/// Two ordinate values' lines from the part (`ext[0]` of each) run parallel
/// along one direction, beside each other closer than
/// [`super::layout::EXT_LINES_APART_MM`] over more than a millimetre, and
/// not on one coordinate (one feature's line is drawn once).
fn ordinate_lines_beside(ea: &[[f64; 2]; 2], eb: &[[f64; 2]; 2]) -> bool {
    let vertical = |e: &[[f64; 2]; 2]| (e[0][0] - e[1][0]).abs() < 1e-9;
    let horizontal = |e: &[[f64; 2]; 2]| (e[0][1] - e[1][1]).abs() < 1e-9;
    let (along, across) = if vertical(ea) && vertical(eb) {
        (1, 0)
    } else if horizontal(ea) && horizontal(eb) {
        (0, 1)
    } else {
        return false;
    };
    let gap = (ea[0][across] - eb[0][across]).abs();
    let overlap = ea[0][along]
        .max(ea[1][along])
        .min(eb[0][along].max(eb[1][along]))
        - ea[0][along]
            .min(ea[1][along])
            .max(eb[0][along].min(eb[1][along]));
    gap > super::layout::CHAIN_EPS && gap < super::layout::EXT_LINES_APART_MM && overlap > 1.0
}

#[cfg(test)]
mod ordinate_lines_tests {
    use super::*;
    use crate::drawing::layout::{Rect2, SheetLayout};

    fn layout_of(dx: f64) -> SheetLayout {
        let a = crate::drawing::svg::ordinate_ink_tests::jogged_ordinate();
        let mut b = a.clone();
        b.dim_id = "d2".to_string();
        b.label = "12.8".to_string();
        b.ext[0][0][0] += dx;
        b.ext[0][1][0] += dx;
        SheetLayout {
            sheet: Rect2 {
                x0: 0.0,
                y0: 0.0,
                x1: 420.0,
                y1: 297.0,
            },
            items: Vec::new(),
            dimensions: vec![a, b],
            hole_tags: Vec::new(),
            gdt_leaders: Vec::new(),
        }
    }

    /// Two ordinate values whose lines leave the part 0.3 mm apart print on
    /// each other's lines (a ladder drawn too small); 1 mm apart they do not.
    ///
    /// Mutation: drop the ordinate arm of
    /// `find_dimensions_on_each_others_lines` -> the 0.3 mm pair is not
    /// reported -> RED.
    #[test]
    fn ordinate_lines_closer_than_the_limit_are_reported() {
        assert_eq!(
            find_dimensions_on_each_others_lines(&layout_of(0.3)),
            vec![(0, 1)]
        );
        assert!(find_dimensions_on_each_others_lines(&layout_of(1.0)).is_empty());
    }
}

/// Two dimensions in one view state the same interval when both its ends
/// agree to this many PART millimetres: they would print the same value to
/// the hundredth.
const SAME_INTERVAL_MM: f64 = 0.01;

/// Collision tolerance for dimension-text bounding boxes (ISO 129 practice).
const DIM_TEXT_COLLISION_TOL_MM: f64 = 0.2;

/// Detect pairs of text-class bboxes that overlap — `DimensionText` and
/// `HoleTag` items both carry text that must not collide (ISO 129 prohibits
/// callout stacks that merge into one unreadable blob). Tolerates up to
/// 0.2 mm of positive interior overlap (printer registration noise). Any
/// larger overlap is an `Error`.
fn check_dimension_label_collisions(
    layout: &super::layout::SheetLayout,
    issues: &mut Vec<DrawingIssue>,
) {
    // DimensionText, HoleTag, and CuttingPlaneLabel carry callout text that must not overlap.
    let dim_texts: Vec<&super::layout::SheetItem> = layout
        .items
        .iter()
        .filter(|it| {
            matches!(
                it.kind,
                SheetItemKind::DimensionText
                    | SheetItemKind::HoleTag
                    | SheetItemKind::CuttingPlaneLabel
                    | SheetItemKind::DetailLabel
            )
        })
        .collect();

    for i in 0..dim_texts.len() {
        for j in (i + 1)..dim_texts.len() {
            if dim_texts[i]
                .bbox
                .intersects(&dim_texts[j].bbox, DIM_TEXT_COLLISION_TOL_MM)
            {
                issues.push(error(
                    DrawingIssueKind::DimensionLabelCollision,
                    format!(
                        "callout '{}' overlaps callout '{}'",
                        dim_texts[i].text.as_deref().unwrap_or("?"),
                        dim_texts[j].text.as_deref().unwrap_or("?"),
                    ),
                    None,
                ));
            }
        }
    }

    check_callout_lines_clear_of_text(layout, issues);

    // ── Hole-table region × dimension text ────────────────────────────────
    // The table (borders + cells) must not sit on any dimension callout.
    // Coverage gap found on the live ring-plate sheet (2026-07-05): the
    // table was planted across the FRONT view's dim band and only the
    // tag×Ø pair was reported. The table REGION is the union of its
    // HoleTableBorder bboxes (the outer border spans the whole table), so
    // one check per offending dim text — not one per separator line.
    let table_region: Option<super::layout::Rect2> = layout
        .items
        .iter()
        .filter(|it| it.kind == SheetItemKind::HoleTableBorder)
        .map(|it| it.bbox)
        .reduce(|a, b| super::layout::Rect2 {
            x0: a.x0.min(b.x0),
            y0: a.y0.min(b.y0),
            x1: a.x1.max(b.x1),
            y1: a.y1.max(b.y1),
        });
    if let Some(tr) = table_region {
        for dt in layout
            .items
            .iter()
            .filter(|it| it.kind == SheetItemKind::DimensionText)
        {
            if tr.intersects(&dt.bbox, DIM_TEXT_COLLISION_TOL_MM) {
                issues.push(error(
                    DrawingIssueKind::DimensionLabelCollision,
                    format!(
                        "hole table overlaps dimension callout '{}'",
                        dt.text.as_deref().unwrap_or("?"),
                    ),
                    None,
                ));
            }
        }
    }
}

/// A dimension's lines -- its dimension line, a leader's shoulder, its
/// extension lines, a leader's leg -- must not run through another callout's
/// text, a hole tag, a cutting-plane letter or a view title: a line struck
/// through a number makes it unreadable as surely as two numbers printed on
/// top of each other. Found by looking at a benchmark sheet whose quality
/// report was clean: the shoulder of "2× 0.6 × 45°" ran through "2× R2.1"
/// printed directly beneath it, the two text boxes only touching.
/// `DimensionLabelCollision`, one finding per (line owner, text) pair.
fn check_callout_lines_clear_of_text(
    layout: &super::layout::SheetLayout,
    issues: &mut Vec<DrawingIssue>,
) {
    for (gi, ti) in find_tag_leaders_through_text(layout) {
        let (Some(tag), Some(t)) = (layout.hole_tags.get(gi), layout.items.get(ti)) else {
            continue;
        };
        issues.push(error(
            DrawingIssueKind::DimensionLabelCollision,
            format!(
                "the leader of hole tag '{}' runs through '{}'",
                tag.tag,
                t.text.as_deref().unwrap_or("?")
            ),
            None,
        ));
    }
    for (di, ti) in find_lines_through_text(layout) {
        let (Some(pd), Some(t)) = (layout.dimensions.get(di), layout.items.get(ti)) else {
            continue;
        };
        issues.push(error(
            DrawingIssueKind::DimensionLabelCollision,
            format!(
                "a line of callout '{}' runs through '{}'",
                pd.label,
                t.text.as_deref().unwrap_or("?"),
            ),
            None,
        ));
    }
}

/// Every (placed dimension, text item) pair where a line of the dimension
/// (its dimension line or a leader's shoulder, its extension lines or a
/// leader's leg, an angular arc's chords) runs through the text, as indices
/// into `layout.dimensions` and `layout.items`. The one measurement behind
/// [`check_callout_lines_clear_of_text`] and the space map's `TEXT-CLEAR`
/// rule (`super::spaces`), so the quality report and the agent's eyes cannot
/// disagree about a struck-through number.
pub(crate) fn find_lines_through_text(layout: &super::layout::SheetLayout) -> Vec<(usize, usize)> {
    let texts: Vec<(usize, &super::layout::SheetItem)> = layout
        .items
        .iter()
        .enumerate()
        .filter(|(_, it)| {
            matches!(
                it.kind,
                SheetItemKind::DimensionText
                    | SheetItemKind::HoleTag
                    | SheetItemKind::CuttingPlaneLabel
                    | SheetItemKind::DetailLabel
                    | SheetItemKind::ViewLabel
            )
        })
        .collect();
    let mut out = Vec::new();
    for (di, pd) in layout.dimensions.iter().enumerate() {
        let own = super::layout::placed_text_box(pd);
        let lines = super::layout::placed_line_segments(pd);
        if lines.is_empty() {
            continue;
        }
        for (ti, t) in &texts {
            if t.kind == SheetItemKind::DimensionText
                && t.owner_view == Some(pd.owner_view)
                && t.bbox == own
            {
                continue;
            }
            // The tolerance every text check allows: a line grazing a box
            // edge by less than this is registration noise, not a strike.
            let inner = Rect2 {
                x0: t.bbox.x0 + DIM_TEXT_COLLISION_TOL_MM,
                y0: t.bbox.y0 + DIM_TEXT_COLLISION_TOL_MM,
                x1: t.bbox.x1 - DIM_TEXT_COLLISION_TOL_MM,
                y1: t.bbox.y1 - DIM_TEXT_COLLISION_TOL_MM,
            };
            if inner.x1 <= inner.x0 || inner.y1 <= inner.y0 {
                continue;
            }
            if lines
                .iter()
                .any(|s| super::layout::segment_crosses_rect(s, &inner))
            {
                out.push((di, *ti));
            }
        }
    }
    out
}

/// Every (hole tag, text item) pair where the tag's leader -- drawn when the
/// tag sits away from its bore ([`super::layout::place_hole_tags`]) -- runs
/// through the text, as indices into `layout.hole_tags` and `layout.items`:
/// the same texts and the same tolerance as [`find_lines_through_text`]. The
/// tag's own text is not counted (the leader ends on its edge).
pub(crate) fn find_tag_leaders_through_text(
    layout: &super::layout::SheetLayout,
) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (gi, tag) in layout.hole_tags.iter().enumerate() {
        let Some(leader) = tag.leader else {
            continue;
        };
        for (ti, t) in layout.items.iter().enumerate() {
            if !matches!(
                t.kind,
                SheetItemKind::DimensionText
                    | SheetItemKind::HoleTag
                    | SheetItemKind::CuttingPlaneLabel
                    | SheetItemKind::DetailLabel
                    | SheetItemKind::ViewLabel
            ) {
                continue;
            }
            let own = t.kind == SheetItemKind::HoleTag
                && t.text.as_deref() == Some(tag.tag.as_str())
                && t.bbox.x0 <= tag.text_anchor[0]
                && tag.text_anchor[0] <= t.bbox.x1
                && t.bbox.y0 <= tag.text_anchor[1]
                && tag.text_anchor[1] <= t.bbox.y1;
            if own {
                continue;
            }
            let inner = Rect2 {
                x0: t.bbox.x0 + DIM_TEXT_COLLISION_TOL_MM,
                y0: t.bbox.y0 + DIM_TEXT_COLLISION_TOL_MM,
                x1: t.bbox.x1 - DIM_TEXT_COLLISION_TOL_MM,
                y1: t.bbox.y1 - DIM_TEXT_COLLISION_TOL_MM,
            };
            if inner.x1 > inner.x0
                && inner.y1 > inner.y0
                && super::layout::segment_crosses_rect(&leader, &inner)
            {
                out.push((gi, ti));
            }
        }
    }
    out
}

/// The hole table (the union of its borders) must not sit on a view's
/// geometry, a view title, a line of the general notes or the title block:
/// one `HoleTableCollision` error per item it covers. (Dimension text under
/// the table is `DimensionLabelCollision`, above.)
fn check_hole_table_clear(layout: &super::layout::SheetLayout, issues: &mut Vec<DrawingIssue>) {
    let Some(table) = layout
        .items
        .iter()
        .filter(|it| it.kind == SheetItemKind::HoleTableBorder)
        .map(|it| it.bbox)
        .reduce(|a, b| Rect2 {
            x0: a.x0.min(b.x0),
            y0: a.y0.min(b.y0),
            x1: a.x1.max(b.x1),
            y1: a.y1.max(b.y1),
        })
    else {
        return;
    };
    for it in &layout.items {
        let what = match it.kind {
            SheetItemKind::ViewGeometry => "a view",
            SheetItemKind::ViewLabel => "a view title",
            SheetItemKind::NoteText => "the general notes",
            SheetItemKind::TitleBlock => "the title block",
            _ => continue,
        };
        if table.intersects(&it.bbox, DIM_TEXT_COLLISION_TOL_MM) {
            issues.push(error(
                DrawingIssueKind::HoleTableCollision,
                match &it.text {
                    Some(t) => format!("hole table overlaps {what} ('{t}')"),
                    None => format!("hole table overlaps {what}"),
                },
                None,
            ));
        }
    }
}

/// Detect dimension-text bboxes that intersect their OWN view's `ViewGeometry`
/// rect (ISO 129 §10: callout text must be offset clear of the part silhouette
/// via extension lines — text landing on the outline is a genuine annotation
/// defect, not merely an aesthetic preference).
///
/// Only the SAME view pairing is tested: a `DimensionText` item with
/// `owner_view = Some(idx)` is checked against the `ViewGeometry` item with
/// `owner_view = Some(idx)`. Cross-view pairings are ignored because the
/// verifier already catches cross-view overlaps via `ViewOverlap`.
fn check_dimension_on_geometry(
    layout: &super::layout::SheetLayout,
    drawing: &super::types::Drawing,
    issues: &mut Vec<DrawingIssue>,
) {
    for dt in layout
        .items
        .iter()
        .filter(|it| it.kind == SheetItemKind::DimensionText)
    {
        let Some(view_idx) = dt.owner_view else {
            continue;
        };
        // Find the ViewGeometry item for this exact view.
        let Some(geo) = layout
            .items
            .iter()
            .find(|it| it.kind == SheetItemKind::ViewGeometry && it.owner_view == Some(view_idx))
        else {
            continue;
        };
        if dt.bbox.intersects(&geo.bbox, DIM_TEXT_COLLISION_TOL_MM) {
            let view_name = drawing
                .views
                .get(view_idx)
                .map(|v| v.name.as_str())
                .unwrap_or("?");
            issues.push(error(
                DrawingIssueKind::DimensionOnGeometry,
                format!(
                    "view '{}': dimension '{}' text bbox overlaps the part silhouette (ISO 129: extend callouts clear of the outline)",
                    view_name,
                    dt.text.as_deref().unwrap_or("?"),
                ),
                Some(view_name.to_string()),
            ));
        }
    }
}

/// Detect orthographic views that carry visible geometry but no dimension
/// callouts (`Warning`, not `Error`).
///
/// **Rationale for Warning severity:** under the global deduplication
/// strategy, a view can legitimately carry zero dimensions when its
/// features read best from a different view (e.g. the isometric carries
/// no dims by design; a third orthographic may repeat only whole-part
/// extents already called out in `FRONT`). The drawing is usable —
/// `passed` is NOT gated on this finding — but the drafter should
/// confirm the omission is intentional rather than an oversight.
///
/// `Isometric` and `Custom` projections are skipped: isometric views are
/// never dimensioned (ISO 128-30) and custom views are caller-controlled.
fn check_undimensioned_views(drawing: &super::types::Drawing, issues: &mut Vec<DrawingIssue>) {
    for v in &drawing.views {
        // Skip non-standard projections that are never conventionally dimensioned.
        match v.projection {
            super::types::ProjectionType::Isometric
            | super::types::ProjectionType::Custom { .. } => {
                continue;
            }
            _ => {}
        }
        // "Shows geometry" is the same question `EmptyView` asks, so it takes
        // the same six-class answer. Asking only about polylines made this
        // check structurally blind to the one view whose ink is analytic — the
        // axial view of a bored part, whose rims project to true `circles` —
        // which is exactly the view a missing callout matters most on.
        if view_has_geometry(v) && v.dimensions.is_empty() {
            issues.push(warning(
                DrawingIssueKind::UndimensionedView,
                format!(
                    "view '{}' shows geometry but carries no dimension callouts — confirm omission is intentional",
                    v.name,
                ),
                Some(v.name.clone()),
            ));
        }
    }
}

/// True when the view carries ink in ANY of the six shape classes the projector
/// can populate.
///
/// One definition, two callers (`EmptyView` and `UndimensionedView`), because
/// they ask one question — "does this view show anything?" — and two hand-rolled
/// copies of it had already drifted: the emptiness check enumerated all six
/// classes while the undimensioned check tested `polylines` alone, so a
/// circles-only view was simultaneously "not empty" and "shows no geometry".
fn view_has_geometry(v: &super::types::ProjectedView) -> bool {
    !v.polylines.is_empty()
        || !v.hidden_polylines.is_empty()
        || !v.circles.is_empty()
        || !v.hidden_circles.is_empty()
        || !v.ellipses.is_empty()
        || !v.hidden_ellipses.is_empty()
}

/// The isometric cell overlays a shaded-solid raster with an HLR vector
/// wireframe. Those two representations are produced by two independent code
/// paths — the raster by `render::CanonicalView::Isometric` (via
/// `render::camera_basis`), the wireframe by
/// `projection::view_matrix_for_projection(Isometric)`. If those two iso
/// cameras ever drift apart, the SAME part is drawn in two orientations and the
/// reader sees it doubled and rotated. This invariant catches that drift.
///
/// **Why this closes the gap, not just the instance:** the semantic checks
/// above (labels, dimensions, sheet fit) never look at whether the raster and
/// the wireframe of the iso cell agree, which is exactly how a rotated-double
/// iso shipped. Here we PROJECT a set of asymmetric world markers (the three
/// world axes — a bore/boss offset from the part centre projects like these)
/// through BOTH iso cameras and require each marker to land in the same screen
/// QUADRANT (same corner) in both. Screen mapping: for the wireframe the SVG
/// group applies `scale(sx, −sx)`, so a larger page-Y (`v·m`) is HIGHER on the
/// sheet; the raster is rendered with +up as its top row and placed un-flipped,
/// so a larger `up·m` is likewise HIGHER — hence both map "larger vertical dot
/// ⇒ screen-up", and agreement is a per-axis sign match of
/// `(u·m, v·m)` against `(right·m, up·m)`.
///
/// Only runs when the drawing actually carries an isometric view with a shaded
/// raster (the exact configuration where the doubling is visible); a drawing
/// with no shaded iso cell has nothing to disagree.
fn check_iso_orientation_agreement(drawing: &Drawing, issues: &mut Vec<DrawingIssue>) {
    let has_shaded_iso = drawing
        .views
        .iter()
        .any(|v| matches!(v.projection, ProjectionType::Isometric) && v.shaded_raster.is_some());
    if !has_shaded_iso {
        return;
    }

    // Wireframe (HLR) iso page axes: u = page-X, v = page-Y (rows of the
    // world→view matrix; the third row / view depth is dropped).
    let vm = super::projection::view_matrix_for_projection(ProjectionType::Isometric);

    // Shaded raster iso camera SCREEN axes (right, up). Derived from the shared
    // single source. If the render module could not build a basis (it always
    // can for the canonical iso), we cannot compare — skip rather than misfire.
    let Some((right, up)) = crate::render::CanonicalView::Isometric.camera_basis() else {
        return;
    };

    if let Some((m, w, s, axis)) = iso_marker_disagreement(&vm, right, up) {
        let which = if axis == 0 { "horizontal" } else { "vertical" };
        issues.push(error(
            DrawingIssueKind::IsoOrientationMismatch,
            format!(
                "isometric cell: the shaded raster and the HLR wireframe use different iso \
                 cameras — marker ({:.0},{:.0},{:.0}) lands on opposite {which} sides \
                 (wireframe {w:+.3} vs shaded {s:+.3}); both must derive from \
                 render::camera_basis(CanonicalView::Isometric)",
                m.x, m.y, m.z
            ),
            None,
        ));
    }
}

/// First asymmetric-marker screen-QUADRANT disagreement between a wireframe
/// page basis (the rows of `vm`) and a shaded-raster screen basis `(right,
/// up)`, or `None` when every marker lands in the same corner in both. Returns
/// `(marker, wireframe_component, shaded_component, axis)` where `axis` is 0
/// (horizontal) or 1 (vertical).
///
/// Probes the three world axes: an off-centre feature (bore/boss) projects with
/// the same signs as these unit markers, so a per-axis sign mismatch means the
/// feature is in a different screen corner in the two representations.
///
/// Factored out of [`check_iso_orientation_agreement`] so the invariant is
/// directly unit-testable against a deliberately-wrong basis — proving it FIRES
/// on a mismatch without having to revert the production camera unification.
fn iso_marker_disagreement(
    vm: &crate::math::Matrix4,
    right: crate::math::Vector3,
    up: crate::math::Vector3,
) -> Option<(crate::math::Vector3, f64, f64, usize)> {
    use crate::math::{Point3, Vector3};
    // Deadzone: a projection component this close to zero carries no corner
    // information (the marker sits on that screen axis), so it cannot disagree.
    const EPS: f64 = 1e-6;
    let markers = [
        Vector3::new(1.0, 0.0, 0.0),
        Vector3::new(0.0, 1.0, 0.0),
        Vector3::new(0.0, 0.0, 1.0),
    ];
    for m in markers {
        let page = vm.transform_point(&Point3::new(m.x, m.y, m.z));
        let wire = [page.x, page.y]; // (u·m, v·m)
        let shaded = [right.dot(&m), up.dot(&m)]; // (right·m, up·m)
        for (axis, (&w, &s)) in wire.iter().zip(shaded.iter()).enumerate() {
            if w.abs() <= EPS || s.abs() <= EPS {
                continue;
            }
            if w.signum() != s.signum() {
                return Some((m, w, s, axis));
            }
        }
    }
    None
}

// ── Standalone harness invariants (2026-08-16 drawing-quality brief) ─────────
//
// The four checks below (`find_text_collisions`, `find_ink_outside_frame`,
// `find_span_overflows`, `section_shows_only_hatch`) are pure functions over
// `SheetLayout` / `ProjectedView` that the visual harness
// (`tests/drawing_visual_harness.rs`) calls directly. They are deliberately
// NOT wired into `verify_drawing`'s `DrawingIssueKind` report: checked
// empirically against the two most elaborate pre-existing fixtures
// (`six_hole_plate`, `ring_plate` in `tests/drawing_quality_oracle.rs`),
// `find_text_collisions` and `find_span_overflows` are BOTH currently silent
// on both — so this is a deliberately conservative policy choice, not a
// response to an observed conflict. These are four brand-new invariants
// that have not been swept across this crate's 180+ drawing-adjacent test
// binaries within this change's budget; folding them into the mandatory
// `passed` gate is a real widening of what every future drawing must satisfy,
// and that call belongs to whoever owns `verify_drawing`'s broader scope,
// made deliberately rather than as a side effect of a Part-2 annotation fix.
// The checks themselves are real, reusable, unit-tested production code
// either way.

/// One pair of overlapping TEXT-bearing sheet items — the general
/// "no annotation text collides" invariant (brief Part 1, invariant #1).
///
/// Complements the existing `DimensionLabelCollision` / `ViewLabelCollision`
/// / `GdtSymbolCollision` checks wired into `verify_drawing`: those police
/// specific KNOWN pairings (ViewLabel × anything, GD&T × GD&T, dim/tag text
/// × dim/tag text). This checks EVERY pair of text-carrying items with no
/// kind restriction, so a pairing the existing checks don't cover (two
/// `NoteText` lines, a `HoleTableText` cell against a `CuttingPlaneLabel`, a
/// `ZoneRef` against a `DatumSymbol`, …) is not silently missed.
#[derive(Debug, Clone)]
pub struct TextCollision {
    pub a_kind: SheetItemKind,
    pub a_text: String,
    pub a_bbox: Rect2,
    pub b_kind: SheetItemKind,
    pub b_text: String,
    pub b_bbox: Rect2,
}

/// `SheetItemKind`s that carry glyphs — the universe [`find_text_collisions`]
/// pairs. Deliberately excludes `ViewGeometry` / `TitleBlock` /
/// `HoleTableBorder` (ink, not text) and `DatumMarker` / `ProjectionSymbol`
/// (documented, intentional adjacency — see their doc comments on
/// [`SheetItemKind`]).
pub(crate) fn is_text_item(kind: SheetItemKind) -> bool {
    matches!(
        kind,
        SheetItemKind::ViewLabel
            | SheetItemKind::DimensionText
            | SheetItemKind::HoleTag
            | SheetItemKind::HoleTableText
            | SheetItemKind::ZoneRef
            | SheetItemKind::NoteText
            | SheetItemKind::CuttingPlaneLabel
            | SheetItemKind::DetailLabel
            | SheetItemKind::DatumSymbol
            | SheetItemKind::FcfBlock
    )
}

/// Every pair of overlapping text items on the sheet, with full coordinates
/// — a failure this returns names exactly what collided and where, per the
/// brief's "a failure that says 'invariant violated' is worthless at 3am".
pub fn find_text_collisions(layout: &super::layout::SheetLayout) -> Vec<TextCollision> {
    let items: Vec<&super::layout::SheetItem> = layout
        .items
        .iter()
        .filter(|it| is_text_item(it.kind))
        .collect();
    let mut out = Vec::new();
    for i in 0..items.len() {
        for j in (i + 1)..items.len() {
            if items[i]
                .bbox
                .intersects(&items[j].bbox, DIM_TEXT_COLLISION_TOL_MM)
            {
                out.push(TextCollision {
                    a_kind: items[i].kind,
                    a_text: items[i].text.clone().unwrap_or_default(),
                    a_bbox: items[i].bbox,
                    b_kind: items[j].kind,
                    b_text: items[j].text.clone().unwrap_or_default(),
                    b_bbox: items[j].bbox,
                });
            }
        }
    }
    out
}

/// The inner drawing frame rect for a sheet size — the same inset
/// `frame_margins` produces internally to `verify_drawing`, exposed here so
/// callers (the harness) can feed [`find_ink_outside_frame`] the exact rect
/// the renderer draws, without duplicating the margin table.
pub fn frame_rect(sheet: &super::types::Sheet) -> Rect2 {
    let (ml, mr, mt, mb) = frame_margins(&sheet.size);
    Rect2 {
        x0: ml,
        y0: mt,
        x1: sheet.width() - mr,
        y1: sheet.height() - mb,
    }
}

/// One sheet item whose bbox extends past the drawing frame — brief Part 1,
/// invariant #2: "all ink lies inside the frame".
#[derive(Debug, Clone)]
pub struct InkOutsideFrame {
    pub kind: SheetItemKind,
    pub text: String,
    pub bbox: Rect2,
}

/// Every layout item that extends past `frame` by more than `SLACK_MM`.
///
/// Complements `verify_drawing`'s `ViewOutsideFrame`, which only checks a
/// VIEW's own footprint (expanded by `DIM_MARGIN_MM` when dimensioned). This
/// is the superset: it walks every item `compute_layout` produced — the hole
/// table, GD&T callouts, the re-attached pictorial isometric, the
/// cutting-plane labels placed by an independent free-rect search — any of
/// which could in principle drift past the margin without tripping the
/// view-scoped check.
///
/// `SheetItemKind::ZoneRef` is deliberately EXCLUDED: per ISO 5457 the
/// zone-grid letters/numbers are furniture placed in the MARGIN, between the
/// drawn frame border and the trimmed sheet edge — that is their correct,
/// intentional position, not ink that escaped the frame. Confirmed
/// empirically: without this exclusion every zone mark on a real sheet fires
/// (found on the first run against the flange fixture, not assumed).
pub fn find_ink_outside_frame(
    layout: &super::layout::SheetLayout,
    frame: Rect2,
) -> Vec<InkOutsideFrame> {
    layout
        .items
        .iter()
        .filter(|it| it.kind != SheetItemKind::ZoneRef)
        .filter(|it| !rect_contains(&frame, &it.bbox, SLACK_MM))
        .map(|it| InkOutsideFrame {
            kind: it.kind,
            text: it.text.clone().unwrap_or_default(),
            bbox: it.bbox,
        })
        .collect()
}

/// A placed dimension whose label text is wider than the span it measures —
/// brief Part 1, invariant #3: "every dimension's text is legible at its own
/// scale". `place_dimensions` always centres a linear dimension's label ON
/// the span (never moves it outside the extension lines onto a leader), so
/// when the approximate text width exceeds the span the number will overflow
/// past its own arrows.
#[derive(Debug, Clone)]
pub struct DimensionSpanOverflow {
    pub owner_view: usize,
    pub label: String,
    pub text_width_mm: f64,
    pub span_mm: f64,
    pub text_anchor: [f64; 2],
}

/// Sub-mm slack before an overflow counts — mirrors `DIM_TEXT_COLLISION_TOL_MM`.
const SPAN_TEXT_TOL_MM: f64 = 0.5;

/// Scan every placed dimension for a label wider than its own span.
/// Point/angle callouts (`line[0] == line[1]`, zero span) are exempt — they
/// are never centred on a span in the first place, so the "outside the span
/// or on a leader" escape the brief names does not apply to them.
pub fn find_span_overflows(layout: &super::layout::SheetLayout) -> Vec<DimensionSpanOverflow> {
    let mut out = Vec::new();
    for pd in &layout.dimensions {
        let dx = pd.line[0][0] - pd.line[1][0];
        let dy = pd.line[0][1] - pd.line[1][1];
        let span = (dx * dx + dy * dy).sqrt();
        if span < 1e-6 {
            continue;
        }
        let text_w = pd.label.chars().count() as f64
            * super::layout::GLYPH_ADVANCE_EM
            * super::layout::DIM_TEXT_FONT_MM;
        // A label placed OUTSIDE the span (beyond an extension line, the
        // ISO 129-1 answer to a span too short for its number) does not
        // overrun its arrows. It counts as outside only when the WHOLE text
        // run, measured along the dimension line, clears the span -- a label
        // merely nudged off-centre is still an overflow.
        let (ux, uy) = (-dx / span, -dy / span);
        let along =
            (pd.text_anchor[0] - pd.line[0][0]) * ux + (pd.text_anchor[1] - pd.line[0][1]) * uy;
        let clear_of_span = along - 0.5 * text_w >= span - SPAN_TEXT_TOL_MM
            || along + 0.5 * text_w <= SPAN_TEXT_TOL_MM;
        if text_w > span + SPAN_TEXT_TOL_MM && !clear_of_span {
            out.push(DimensionSpanOverflow {
                owner_view: pd.owner_view,
                label: pd.label.clone(),
                text_width_mm: text_w,
                span_mm: span,
                text_anchor: pd.text_anchor,
            });
        }
    }
    out
}

/// True when a view carrying a cutting plane shows ONLY the hatched cut
/// cross-section, with no outline ink beyond it — **finding D1**
/// (2026-08-16 drawing-quality brief).
///
/// **The bbox-growth check this function used before the D1 repair landed is
/// UNSATISFIABLE on the flange fixture the brief names**, and stayed that
/// way even after a correct repair — confirmed empirically, not assumed
/// (`section_a_a_shows_more_than_the_cut_faces`'s fixture cuts a Ø120 disc
/// through its centre, so the hatch's own bbox already reaches the part's
/// full physical extent: x ∈ [−60, 60], y ∈ [0, 14]; nothing behind the
/// plane can ever draw outside the part's own silhouette, so "outline bbox
/// grew past hatch bbox" can never fire here). The check now measures the
/// thing the finding actually names — bands tied into a part — directly:
/// whether the outline carries ink that BRIDGES a gap between hatched
/// bands (the void a bore or bolt hole leaves in the cut). A cut-faces-only
/// outline never reaches into a gap (by definition — the hatch stops
/// exactly where the void starts); a repaired section's clipped rim edges
/// do (see `section_view::back_of_plane_outline`'s doc for why: a rim
/// circle bisected by the cutting plane, viewed edge-on, projects to a
/// segment spanning the ENTIRE visible chord at that rim's height —
/// including the span the void leaves in the hatch).
///
/// Falls back to the OLD bbox-growth check when the hatch has no internal
/// gap at all (a slice with no void to bridge — e.g. a solid disc with no
/// bore in the cut plane) — there, "did the outline reach beyond the cut's
/// own footprint" is still the only meaningful signal, and remains
/// satisfiable (an outer profile need not lie flush with a convex hatch
/// footprint in general).
pub fn section_shows_only_hatch(view: &super::types::ProjectedView) -> bool {
    if view.hatch_polylines.is_empty() {
        return false; // not a section view (or nothing was cut) — no verdict
    }
    let bbox_of = |polys: &[super::types::Polyline2d]| -> Option<Rect2> {
        let mut b: Option<Rect2> = None;
        for p in polys {
            for pt in &p.points {
                b = Some(match b {
                    None => Rect2 {
                        x0: pt[0],
                        y0: pt[1],
                        x1: pt[0],
                        y1: pt[1],
                    },
                    Some(r) => Rect2 {
                        x0: r.x0.min(pt[0]),
                        y0: r.y0.min(pt[1]),
                        x1: r.x1.max(pt[0]),
                        y1: r.y1.max(pt[1]),
                    },
                });
            }
        }
        b
    };
    let Some(hatch_b) = bbox_of(&view.hatch_polylines) else {
        return false;
    };

    // The hatch's own x-coverage: each 45° hatch segment covers the x-span
    // between its two endpoints; merging every segment's span gives the
    // BANDS the cut actually inked, and the complement (within the hatch's
    // overall bbox) gives the GAPS between them.
    let mut spans: Vec<(f64, f64)> = view
        .hatch_polylines
        .iter()
        .filter_map(|p| {
            let xs: Vec<f64> = p.points.iter().map(|q| q[0]).collect();
            let lo = xs.iter().cloned().fold(f64::INFINITY, f64::min);
            let hi = xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            lo.is_finite().then_some((lo, hi))
        })
        .collect();
    spans.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    const EPS: f64 = 1e-6;
    let mut bands: Vec<(f64, f64)> = Vec::new();
    for (s, e) in spans {
        match bands.last_mut() {
            Some((_, be)) if s <= *be + EPS => {
                if e > *be {
                    *be = e;
                }
            }
            _ => bands.push((s, e)),
        }
    }
    let mut gaps: Vec<(f64, f64)> = Vec::new();
    let mut cursor = hatch_b.x0;
    for &(s, e) in &bands {
        if s > cursor + EPS {
            gaps.push((cursor, s));
        }
        cursor = cursor.max(e);
    }
    if cursor < hatch_b.x1 - EPS {
        gaps.push((cursor, hatch_b.x1));
    }

    let spacing = super::section_view::hatch_spacing(view.scale);
    let margin = spacing * 0.25;
    if gaps.iter().all(|&(s, e)| e - s <= 2.0 * margin) {
        // No usable internal gap (a one-band cut, or every gap is too
        // narrow to distinguish "bridges it" from sampling noise) — fall
        // back to the bbox-growth check.
        let Some(outline_b) = bbox_of(&view.polylines) else {
            return true; // hatch present, no outline at all — definitely missing
        };
        let grew = outline_b.x0 < hatch_b.x0 - spacing
            || outline_b.x1 > hatch_b.x1 + spacing
            || outline_b.y0 < hatch_b.y0 - spacing
            || outline_b.y1 > hatch_b.y1 + spacing;
        return !grew;
    }

    // Length of outline ink whose x falls strictly inside a gap window
    // (inset by `margin` from each gap's edges, so a cap-boundary corner
    // sitting exactly AT the gap's own edge doesn't count as "bridging"
    // it).
    let clipped_len_in = |a: [f64; 2], b: [f64; 2], lo: f64, hi: f64| -> f64 {
        if hi <= lo {
            return 0.0;
        }
        let dx = b[0] - a[0];
        let full_len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        if dx.abs() < 1e-12 {
            return if a[0] >= lo && a[0] <= hi {
                full_len
            } else {
                0.0
            };
        }
        let (t_lo, t_hi) = if dx > 0.0 {
            (
                ((lo - a[0]) / dx).clamp(0.0, 1.0),
                ((hi - a[0]) / dx).clamp(0.0, 1.0),
            )
        } else {
            (
                ((hi - a[0]) / dx).clamp(0.0, 1.0),
                ((lo - a[0]) / dx).clamp(0.0, 1.0),
            )
        };
        if t_hi <= t_lo {
            0.0
        } else {
            (t_hi - t_lo) * full_len
        }
    };
    let mut bridged = 0.0;
    for p in &view.polylines {
        for w in p.points.windows(2) {
            for &(gs, ge) in &gaps {
                if ge - gs <= 2.0 * margin {
                    continue;
                }
                bridged += clipped_len_in(w[0], w[1], gs + margin, ge - margin);
            }
        }
    }
    bridged <= spacing
}

fn error(kind: DrawingIssueKind, message: String, view: Option<String>) -> DrawingIssue {
    DrawingIssue {
        severity: Severity::Error,
        kind,
        message,
        view,
    }
}

fn warning(kind: DrawingIssueKind, message: String, view: Option<String>) -> DrawingIssue {
    DrawingIssue {
        severity: Severity::Warning,
        kind,
        message,
        view,
    }
}

fn finalize(issues: Vec<DrawingIssue>, utilization: f64) -> DrawingQualityReport {
    let passed = !issues.iter().any(|i| i.severity == Severity::Error);
    DrawingQualityReport {
        passed,
        sheet_utilization: utilization,
        issues,
    }
}

#[cfg(test)]
mod iso_orientation_tests {
    use super::*;
    use crate::math::Matrix4;

    /// The LEGACY (pre-fix) hand-rolled iso wireframe basis: page-Y = (1,1,2)/√6
    /// and view depth = (1,1,−1)/√3 — a DIFFERENT octant than the shaded raster.
    /// Kept here only to prove the invariant catches exactly this drift.
    fn legacy_wireframe_matrix() -> Matrix4 {
        let s = 1.0_f64 / 2.0_f64.sqrt();
        let t = 1.0_f64 / 6.0_f64.sqrt();
        let r = 1.0_f64 / 3.0_f64.sqrt();
        Matrix4::new(
            s,
            -s,
            0.0,
            0.0, // u (page-X)
            t,
            t,
            2.0 * t,
            0.0, // v (page-Y) — the defect: (1,1,2)/√6
            r,
            r,
            -r,
            0.0, // w (view depth) — the defect: (1,1,−1)/√3
            0.0,
            0.0,
            0.0,
            1.0,
        )
    }

    /// GREEN: the SHIPPED (unified) iso wireframe basis agrees with the shaded
    /// raster camera on every marker's screen corner — no disagreement.
    #[test]
    fn unified_iso_bases_agree() {
        let vm = super::super::projection::view_matrix_for_projection(ProjectionType::Isometric);
        let (right, up) = crate::render::CanonicalView::Isometric
            .camera_basis()
            .expect("canonical iso basis exists");
        assert!(
            iso_marker_disagreement(&vm, right, up).is_none(),
            "the unified iso wireframe and shaded-raster cameras must place every \
             marker in the same screen corner"
        );
    }

    /// RED / mutation proof (self-contained): feed the invariant the LEGACY
    /// wireframe basis and it must fire — the disagreement is on the VERTICAL
    /// axis (a +X marker projects UP in the legacy wireframe but DOWN in the
    /// shaded raster). This is the exact doubled/rotated-iso defect.
    #[test]
    fn legacy_iso_basis_is_caught() {
        let (right, up) = crate::render::CanonicalView::Isometric
            .camera_basis()
            .expect("canonical iso basis exists");
        let disagreement = iso_marker_disagreement(&legacy_wireframe_matrix(), right, up)
            .expect("legacy iso basis MUST be caught as a mismatch");
        let (_marker, wire, shaded, axis) = disagreement;
        assert_eq!(axis, 1, "the legacy defect is a vertical (screen-Y) flip");
        assert!(
            wire.signum() != shaded.signum(),
            "the marker lands on opposite vertical sides ({wire:+.3} vs {shaded:+.3})"
        );
    }

    /// End-to-end: an auto sheet's shaded isometric cell passes the orientation
    /// invariant, and the report carries no IsoOrientationMismatch.
    #[test]
    fn auto_sheet_iso_cell_orientation_agrees() {
        use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

        let mut model = BRepModel::new();
        let sid = match TopologyBuilder::new(&mut model)
            .create_box_3d(40.0, 30.0, 20.0)
            .expect("box")
        {
            GeometryId::Solid(s) => s,
            o => panic!("{o:?}"),
        };
        let drawing =
            super::super::dimensioning::standard_drawing_auto(&model, sid, uuid::Uuid::nil())
                .expect("auto sheet");
        assert!(
            drawing
                .views
                .iter()
                .any(|v| matches!(v.projection, ProjectionType::Isometric)
                    && v.shaded_raster.is_some()),
            "fixture must carry a shaded iso cell (else the invariant is vacuous)"
        );

        let report = verify_drawing(&drawing);
        assert!(
            !report.has(DrawingIssueKind::IsoOrientationMismatch),
            "shipped pipeline must not report an iso-orientation mismatch: {:?}",
            report.issues
        );
    }

    /// The invariant is silent when there is no shaded iso cell to disagree.
    #[test]
    fn no_shaded_iso_no_check() {
        let mut issues = Vec::new();
        let drawing = Drawing::new("t", super::super::types::SheetSize::A3);
        check_iso_orientation_agreement(&drawing, &mut issues);
        assert!(issues.is_empty(), "no iso cell ⇒ nothing to check");
    }
}

// ── Standalone harness invariant tests (2026-08-16 drawing-quality) ──────────
//
// Detector-proof specimens: each test builds a deliberately bad input and
// proves the check fires, plus a clean input and proves it stays silent.
// Mutation proof for each: return `Vec::new()` / `false` unconditionally from
// the function under test → the "must fire" half of the pair goes RED.
#[cfg(test)]
mod harness_invariant_tests {
    use super::*;
    use crate::drawing::layout::{ArrowSpec, PlacedDimension, SheetItem, SheetLayout};
    use crate::drawing::types::{
        Polyline2d, ProjectedView, ProjectedViewId, ProjectionType, ViewExtent, ViewSource,
    };

    fn empty_layout() -> SheetLayout {
        SheetLayout {
            sheet: Rect2 {
                x0: 0.0,
                y0: 0.0,
                x1: 420.0,
                y1: 297.0,
            },
            items: Vec::new(),
            dimensions: Vec::new(),
            hole_tags: Vec::new(),
            gdt_leaders: Vec::new(),
        }
    }

    fn text_item(kind: SheetItemKind, text: &str, bbox: Rect2) -> SheetItem {
        SheetItem {
            kind,
            bbox,
            owner_view: None,
            text: Some(text.to_string()),
        }
    }

    // ── find_text_collisions ──────────────────────────────────────────────

    /// Two `NoteText` lines overlapping — a pairing the EXISTING wired checks
    /// (`check_dimension_label_collisions`'s DimensionText/HoleTag/
    /// CuttingPlaneLabel trio, and the ViewLabel/GD&T pairing in
    /// `verify_drawing`) do not cover, since neither is a ViewLabel and
    /// neither is DatumSymbol/FcfBlock. `find_text_collisions` must still
    /// catch it.
    #[test]
    fn note_text_pair_overlap_detected() {
        let mut layout = empty_layout();
        let a = Rect2 {
            x0: 10.0,
            y0: 10.0,
            x1: 40.0,
            y1: 14.0,
        };
        let b = Rect2 {
            x0: 20.0,
            y0: 10.0,
            x1: 50.0,
            y1: 14.0,
        };
        layout
            .items
            .push(text_item(SheetItemKind::NoteText, "note one", a));
        layout
            .items
            .push(text_item(SheetItemKind::NoteText, "note two", b));
        let hits = find_text_collisions(&layout);
        assert_eq!(hits.len(), 1, "overlapping NoteText pair must be caught");
        assert_eq!(hits[0].a_text, "note one");
        assert_eq!(hits[0].b_text, "note two");
    }

    /// Two non-overlapping text items produce no collision.
    #[test]
    fn non_overlapping_text_items_produce_no_collision() {
        let mut layout = empty_layout();
        layout.items.push(text_item(
            SheetItemKind::NoteText,
            "note one",
            Rect2 {
                x0: 10.0,
                y0: 10.0,
                x1: 20.0,
                y1: 14.0,
            },
        ));
        layout.items.push(text_item(
            SheetItemKind::NoteText,
            "note two",
            Rect2 {
                x0: 100.0,
                y0: 100.0,
                x1: 110.0,
                y1: 104.0,
            },
        ));
        assert!(find_text_collisions(&layout).is_empty());
    }

    /// `DatumMarker` and `ProjectionSymbol` are deliberately excluded from the
    /// text-collision universe (documented, intentional adjacency on
    /// `SheetItemKind`) — an overlap involving either must NOT be reported.
    #[test]
    fn datum_marker_and_projection_symbol_excluded() {
        let mut layout = empty_layout();
        let shared = Rect2 {
            x0: 0.0,
            y0: 0.0,
            x1: 5.0,
            y1: 5.0,
        };
        layout.items.push(SheetItem {
            kind: SheetItemKind::DatumMarker,
            bbox: shared,
            owner_view: None,
            text: Some("0,0".to_string()),
        });
        layout.items.push(SheetItem {
            kind: SheetItemKind::ProjectionSymbol,
            bbox: shared,
            owner_view: None,
            text: None,
        });
        assert!(find_text_collisions(&layout).is_empty());
    }

    // ── find_ink_outside_frame ─────────────────────────────────────────────

    /// An item entirely within the frame produces no finding.
    #[test]
    fn ink_inside_frame_not_flagged() {
        let mut layout = empty_layout();
        layout.items.push(text_item(
            SheetItemKind::ViewLabel,
            "FRONT (1:1)",
            Rect2 {
                x0: 50.0,
                y0: 50.0,
                x1: 90.0,
                y1: 55.0,
            },
        ));
        let frame = Rect2 {
            x0: 10.0,
            y0: 10.0,
            x1: 400.0,
            y1: 280.0,
        };
        assert!(find_ink_outside_frame(&layout, frame).is_empty());
    }

    /// An item that pokes past the frame's right edge must be flagged, with
    /// coordinates.
    #[test]
    fn ink_past_frame_edge_flagged() {
        let mut layout = empty_layout();
        layout.items.push(text_item(
            SheetItemKind::CuttingPlaneLabel,
            "A",
            Rect2 {
                x0: 395.0,
                y0: 50.0,
                x1: 410.0,
                y1: 55.0,
            },
        ));
        let frame = Rect2 {
            x0: 10.0,
            y0: 10.0,
            x1: 400.0,
            y1: 280.0,
        };
        let hits = find_ink_outside_frame(&layout, frame);
        assert_eq!(
            hits.len(),
            1,
            "item crossing the frame edge must be flagged"
        );
        assert_eq!(hits[0].text, "A");
        assert!(
            hits[0].bbox.x1 > frame.x1,
            "reported bbox must carry the overrun coordinate"
        );
    }

    /// `frame_rect` produces a rect strictly inside the sheet bounds for a
    /// real sheet size (non-vacuous: margins are non-zero).
    #[test]
    fn frame_rect_is_inset_from_sheet() {
        use crate::drawing::types::SheetSize;
        let r = frame_rect(&SheetSize::A3.landscape());
        assert!(r.x0 > 0.0 && r.y0 > 0.0);
        assert!(r.x1 < SheetSize::A3.landscape().width());
        assert!(r.y1 < SheetSize::A3.landscape().height());
    }

    // ── find_span_overflows ────────────────────────────────────────────────

    fn placed_dim(label: &str, span: f64) -> PlacedDimension {
        PlacedDimension {
            line: [[0.0, 0.0], [span, 0.0]],
            ext: [[[0.0, 0.0], [0.0, 0.0]], [[0.0, 0.0], [0.0, 0.0]]],
            arrows: [
                ArrowSpec {
                    tip: [0.0, 0.0],
                    dir: [1.0, 0.0],
                },
                ArrowSpec {
                    tip: [span, 0.0],
                    dir: [-1.0, 0.0],
                },
            ],
            text_anchor: [span * 0.5, -1.4],
            text_rot_deg: 0.0,
            label: label.to_string(),
            dim_id: String::new(),
            owner_view: 0,
            stack: None,
            boxed: false,
            ext_breaks: Default::default(),
            ordinate: false,
            inspection: false,
            arc: None,
        }
    }

    /// A long label ("Ø120.00") on a 1 mm span is unreadable — the text is
    /// centred ON a span far narrower than the glyphs themselves.
    #[test]
    fn narrow_span_wide_label_flagged() {
        let mut layout = empty_layout();
        layout.dimensions.push(placed_dim("\u{00d8}120.00", 1.0));
        let overflows = find_span_overflows(&layout);
        assert_eq!(overflows.len(), 1, "narrow-span wide label must be flagged");
        assert!(overflows[0].text_width_mm > overflows[0].span_mm);
    }

    // ── check_callout_lines_clear_of_text ─────────────────────────────────

    /// A leader callout: leg from `tip` to the elbow, shoulder from the elbow
    /// `w` mm to the right, its text TGAP above the shoulder.
    fn leader(label: &str, tip: [f64; 2], elbow: [f64; 2], w: f64) -> PlacedDimension {
        let end = [elbow[0] + w, elbow[1]];
        PlacedDimension {
            line: [elbow, end],
            ext: [[tip, elbow], [elbow, elbow]],
            arrows: [
                ArrowSpec {
                    tip,
                    dir: [1.0, 0.0],
                },
                ArrowSpec {
                    tip: end,
                    dir: [0.0, 0.0],
                },
            ],
            text_anchor: [elbow[0] + 0.5 * w, elbow[1] - super::super::layout::TGAP],
            text_rot_deg: 0.0,
            label: label.to_string(),
            dim_id: label.to_string(),
            owner_view: 0,
            stack: None,
            boxed: false,
            ext_breaks: Default::default(),
            ordinate: false,
            inspection: false,
            arc: None,
        }
    }

    /// Lay out placed dimensions as `compute_layout` does: each with its
    /// `DimensionText` item.
    fn with_texts(dims: Vec<PlacedDimension>) -> SheetLayout {
        let mut layout = empty_layout();
        for pd in &dims {
            layout.items.push(SheetItem {
                kind: SheetItemKind::DimensionText,
                bbox: super::super::layout::placed_text_box(pd),
                owner_view: Some(pd.owner_view),
                text: Some(pd.label.clone()),
            });
        }
        layout.dimensions = dims;
        layout
    }

    /// The benchmark sheet (CADGenBench 119, FRONT's right side): the shoulder
    /// of "2× 0.6 × 45°" ran through "2× R2.1" printed one font height below
    /// it. The two text boxes only touch, so the text-on-text check passed
    /// the sheet; the line through the text is a collision.
    ///
    /// Mutation: skip `check_callout_lines_clear_of_text` in
    /// `check_dimension_label_collisions` -> no finding -> RED.
    #[test]
    fn a_leader_shoulder_through_another_callout_is_a_collision() {
        // Baselines 149.577 and 153.190, as on the sheet.
        let tgap = super::super::layout::TGAP;
        let upper = leader(
            "2\u{00D7} 0.6 \u{00D7} 45\u{00B0}",
            [130.0, 160.0],
            [150.0, 149.577 + tgap],
            26.0,
        );
        let lower = leader(
            "2\u{00D7} R2.1",
            [60.0, 60.0],
            [140.0, 153.190 + tgap],
            17.0,
        );
        // The text boxes do not overlap: the old check is silent.
        assert!(!super::super::layout::placed_text_box(&upper).intersects(
            &super::super::layout::placed_text_box(&lower),
            DIM_TEXT_COLLISION_TOL_MM
        ));
        let layout = with_texts(vec![upper, lower]);
        let mut issues = Vec::new();
        check_dimension_label_collisions(&layout, &mut issues);
        assert!(
            issues
                .iter()
                .any(|i| i.kind == DrawingIssueKind::DimensionLabelCollision
                    && i.message.contains("runs through '2\u{00D7} R2.1'")),
            "{issues:?}"
        );
    }

    /// Clean pair: the same two callouts a full row apart -- nothing runs
    /// through anything, and a callout's own lines never count against its
    /// own text.
    #[test]
    fn leaders_a_row_apart_are_clear() {
        let tgap = super::super::layout::TGAP;
        let upper = leader(
            "2\u{00D7} 0.6 \u{00D7} 45\u{00B0}",
            [170.0, 160.0],
            [150.0, 140.0 + tgap],
            26.0,
        );
        let lower = leader(
            "2\u{00D7} R2.1",
            [100.0, 170.0],
            [140.0, 153.19 + tgap],
            17.0,
        );
        let layout = with_texts(vec![upper, lower]);
        let mut issues = Vec::new();
        check_dimension_label_collisions(&layout, &mut issues);
        assert!(issues.is_empty(), "{issues:?}");
    }

    /// A long leader leg (a 400 mm diagonal) through a 3.6 mm text box is
    /// found wherever it crosses: the segment test is exact. Sampled at 65
    /// points it stepped about 6 mm at a time and passed straight over the
    /// box.
    ///
    /// Mutation: restore the 65-point sampling in `segment_crosses_rect` ->
    /// the crossing between two samples is missed -> RED.
    #[test]
    fn a_long_leg_through_a_small_label_is_found() {
        let long = leader("R160", [0.0, 0.0], [400.0, 300.0], 10.0);
        // A label straddling the leg between two of the old sample points
        // (t = 32/64 -> (200, 150), t = 33/64 -> (206.25, 154.69)).
        let t = text_item(
            SheetItemKind::DimensionText,
            "7",
            Rect2 {
                x0: 202.0,
                y0: 150.0,
                x1: 204.5,
                y1: 153.6,
            },
        );
        let mut layout = with_texts(vec![long]);
        layout.items.push(t);
        let mut issues = Vec::new();
        check_dimension_label_collisions(&layout, &mut issues);
        assert!(
            issues
                .iter()
                .any(|i| i.message.contains("runs through '7'")),
            "{issues:?}"
        );
    }

    /// A comfortably wide span (90 mm) for a short label ("120.00") never
    /// overflows.
    #[test]
    fn comfortable_span_not_flagged() {
        let mut layout = empty_layout();
        layout.dimensions.push(placed_dim("120.00", 90.0));
        assert!(find_span_overflows(&layout).is_empty());
    }

    /// Degenerate (point/angle) callouts — `line[0] == line[1]`, zero span —
    /// are exempt: `place_dimensions` never centres them ON a span.
    #[test]
    fn degenerate_point_callout_exempt() {
        let mut layout = empty_layout();
        let mut pd = placed_dim("45.0\u{00b0}", 0.0);
        pd.line = [[10.0, 10.0], [10.0, 10.0]];
        layout.dimensions.push(pd);
        assert!(find_span_overflows(&layout).is_empty());
    }

    // ── section_shows_only_hatch ───────────────────────────────────────────

    fn view_with(polylines: Vec<Polyline2d>, hatch: Vec<Polyline2d>) -> ProjectedView {
        ProjectedView {
            id: ProjectedViewId::new(),
            name: "SECTION A-A".to_string(),
            projection: ProjectionType::Custom {
                rotation: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            },
            source: ViewSource::Part {
                part_id: uuid::Uuid::nil(),
                solid_id: 0,
            },
            position_mm: [0.0, 0.0],
            scale: 1.0,
            polylines,
            extent: ViewExtent {
                min_x: 0.0,
                min_y: 0.0,
                max_x: 10.0,
                max_y: 10.0,
            },
            dimensions: Vec::new(),
            centerlines: Vec::new(),
            hidden_polylines: Vec::new(),
            circles: Vec::new(),
            hidden_circles: Vec::new(),
            ellipses: Vec::new(),
            hidden_ellipses: Vec::new(),
            show_hidden: true,
            shaded_raster: None,
            hatch_polylines: hatch,
            polyline_sources: Vec::new(),
        }
    }

    /// TODAY's real `section_view.rs` shape: outline == boundary of the SAME
    /// triangles the hatch is clipped against, so outline bbox == hatch bbox.
    /// `section_shows_only_hatch` must return `true` (the D1 defect).
    #[test]
    fn outline_matching_hatch_bbox_is_flagged() {
        let outline = Polyline2d::from_points(vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]]);
        let hatch = Polyline2d::from_points(vec![[1.0, 1.0], [9.0, 9.0]]);
        let view = view_with(vec![outline], vec![hatch]);
        assert!(
            section_shows_only_hatch(&view),
            "outline confined to the hatched footprint must be flagged as cut-faces-only"
        );
    }

    /// Once a repaired section adds silhouette ink for material BEHIND the
    /// plane (extending well past the hatched triangles' own bbox), the
    /// check must go quiet.
    #[test]
    fn outline_extending_past_hatch_bbox_is_not_flagged() {
        let outline = Polyline2d::from_points(vec![[0.0, 0.0], [10.0, 0.0], [10.0, 50.0]]);
        let hatch = Polyline2d::from_points(vec![[1.0, 1.0], [9.0, 9.0]]);
        let view = view_with(vec![outline], vec![hatch]);
        assert!(
            !section_shows_only_hatch(&view),
            "outline ink well beyond the hatched footprint must NOT be flagged"
        );
    }

    /// A non-section view (no hatch at all) is not judged — the check would
    /// otherwise misfire on every ordinary orthographic view.
    #[test]
    fn no_hatch_no_verdict() {
        let outline = Polyline2d::from_points(vec![[0.0, 0.0], [10.0, 0.0]]);
        let view = view_with(vec![outline], Vec::new());
        assert!(!section_shows_only_hatch(&view));
    }

    /// Two hatched bands (mirroring the flange's real multi-band shape) with
    /// NO outline ink reaching into the gap between them — today's D1 shape,
    /// where the cut-boundary outline stops exactly where each band does.
    /// Must stay flagged: this is the branch `outline_matching_hatch_bbox_
    /// is_flagged` above does not exercise (that fixture has a single band,
    /// so it falls back to the bbox-growth path instead).
    #[test]
    fn outline_confined_to_bands_leaves_the_gap_unbridged() {
        let hatch = vec![
            Polyline2d::from_points(vec![[0.0, 0.0], [10.0, 10.0]]),
            Polyline2d::from_points(vec![[50.0, 0.0], [60.0, 10.0]]),
        ];
        let confined = vec![
            Polyline2d::from_points(vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]]),
            Polyline2d::from_points(vec![[50.0, 0.0], [60.0, 0.0], [60.0, 10.0], [50.0, 10.0]]),
        ];
        let view = view_with(confined, hatch);
        assert!(
            section_shows_only_hatch(&view),
            "two hatched bands with no outline crossing the gap between them \
             must still read as cut-faces-only"
        );
    }

    /// The same two bands, but the outline now carries a line spanning the
    /// gap (the repaired shape: a rim edge bisected by the cutting plane,
    /// clipped to the kept half, bridges exactly this span — see
    /// `section_view::back_of_plane_outline`). Must NOT be flagged.
    #[test]
    fn outline_bridging_the_gap_between_bands_is_not_flagged() {
        let hatch = vec![
            Polyline2d::from_points(vec![[0.0, 0.0], [10.0, 10.0]]),
            Polyline2d::from_points(vec![[50.0, 0.0], [60.0, 10.0]]),
        ];
        let mut outline = vec![
            Polyline2d::from_points(vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]]),
            Polyline2d::from_points(vec![[50.0, 0.0], [60.0, 0.0], [60.0, 10.0], [50.0, 10.0]]),
        ];
        outline.push(Polyline2d::from_points(vec![[10.0, 5.0], [50.0, 5.0]]));
        let view = view_with(outline, hatch);
        assert!(
            !section_shows_only_hatch(&view),
            "outline ink bridging the gap between hatch bands must NOT be \
             flagged as cut-faces-only"
        );
    }

    /// LIVE PIPELINE PROOF: the real `standard_drawing_auto` flange fixture's
    /// SECTION A-A view — the exact shape finding D1 describes — is a
    /// MULTI-band cut (the bore plus two on-plane bolt holes each leave a
    /// gap), so it exercises the gap-bridging branch above, not the
    /// bbox-growth fallback. This is the harness's own self-check that the
    /// repaired `section_view.rs` actually produces gap-bridging ink on the
    /// SAME fixture the ignored integration test
    /// (`section_a_a_shows_more_than_the_cut_faces`) targets — the
    /// complementary direction: that test proves the harness invariant
    /// passes; this one proves the invariant is testing real geometry, not
    /// a fixture whose gaps happen to be too narrow to register.
    #[test]
    fn flange_section_view_bridges_the_gaps_after_repair() {
        use crate::math::{Point3, Vector3};
        use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
        use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

        let mut m = BRepModel::new();
        let disc = match TopologyBuilder::new(&mut m)
            .create_cylinder_3d(
                Point3::new(0.0, 0.0, 0.0),
                Vector3::new(0.0, 0.0, 1.0),
                60.0,
                14.0,
            )
            .expect("disc")
        {
            GeometryId::Solid(s) => s,
            o => panic!("{o:?}"),
        };
        let bore = match TopologyBuilder::new(&mut m)
            .create_cylinder_3d(
                Point3::new(0.0, 0.0, -5.0),
                Vector3::new(0.0, 0.0, 1.0),
                25.0,
                24.0,
            )
            .expect("bore")
        {
            GeometryId::Solid(s) => s,
            o => panic!("{o:?}"),
        };
        let mut cur = boolean_operation(
            &mut m,
            disc,
            bore,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("bore cut");
        for (x, y) in [(45.0, 0.0), (-45.0, 0.0), (0.0, 45.0), (0.0, -45.0)] {
            let hole = match TopologyBuilder::new(&mut m)
                .create_cylinder_3d(
                    Point3::new(x, y, -5.0),
                    Vector3::new(0.0, 0.0, 1.0),
                    6.0,
                    24.0,
                )
                .expect("hole")
            {
                GeometryId::Solid(s) => s,
                o => panic!("{o:?}"),
            };
            cur = boolean_operation(
                &mut m,
                cur,
                hole,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .expect("bolt hole cut");
        }
        let drawing =
            crate::drawing::dimensioning::standard_drawing_auto(&m, cur, uuid::Uuid::nil())
                .expect("auto sheet");
        let section = drawing
            .views
            .iter()
            .find(|v| v.name == "SECTION A-A")
            .expect("flange sheet must carry a SECTION A-A view");
        assert!(
            !section.hatch_polylines.is_empty(),
            "specimen must actually be a hatched section, else this proves nothing"
        );
        assert!(
            !section_shows_only_hatch(section),
            "D1 is fixed: the live SECTION A-A must show outline geometry \
             beyond the hatched cut faces, bridging the gaps the bore and \
             the two on-plane bolt holes leave in the hatch"
        );

        // The brief's explicit DoD line item — "a centerline through the
        // bore" — is invisible to `section_shows_only_hatch` (which only
        // looks at `polylines`/`hatch_polylines`), so it needs its OWN
        // assertion: deleting `section_centerlines`'s call site would leave
        // every check above green. The bore sits at the world origin, on
        // the u=0 cutting plane, so its axis line must run through u≈0
        // spanning at least the disc's 14mm thickness.
        let bore_axis = section.centerlines.iter().find(|cl| {
            cl.kind == "axis"
                && cl
                    .segments
                    .iter()
                    .any(|s| s[0].abs() < 1.0 && s[2].abs() < 1.0 && (s[3] - s[1]).abs() >= 14.0)
        });
        assert!(
            bore_axis.is_some(),
            "SECTION A-A must carry a chain-line centerline through the bore \
             (u≈0, spanning the full 14mm thickness); centerlines present: {:#?}",
            section.centerlines
        );
    }
}

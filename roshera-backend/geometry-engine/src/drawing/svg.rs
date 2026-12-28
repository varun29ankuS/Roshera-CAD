//! SVG renderer for [`Drawing`] documents.
//!
//! The renderer is deliberately self-contained: no external SVG/XML
//! crate, no DOM building. The one raster it embeds is the deterministic
//! shaded-solid ISOMETRIC pictorial (a `data:image/png;base64` `<image>`
//! that replaces the wireframe line work in that cell — see
//! [`super::types::ShadedRaster`]); everything else is vector ink. It writes
//! a single deterministic SVG string with an engineering-drawing
//! template inspired by ISO 7200 / ANSI Y14.1 (the conventions Fusion
//! 360, Inventor and SolidWorks all share):
//!
//! * an outer trim line at the sheet edge,
//! * an inner drawing frame inset by the ISO 7200 filing margin
//!   (wider on the left for binder punches),
//! * zone markers along the frame for A3 and larger sheets (letters
//!   A,B,C… on the vertical edges; numbers 1,2,3… on the horizontal
//!   edges, ISO 5457 — letters I and O are skipped to avoid confusion
//!   with 1 and 0),
//! * a notes strip in the bottom-left corner of the frame stating
//!   units and the default linear/angular tolerance,
//! * a three-column title block in the bottom-right of the frame:
//!     1. **Logo column** — Roshera mark + wordmark.
//!     2. **Metadata column** — title (large), signature row (drawn /
//!        checked / approved / date) and a material / finish /
//!        tolerance row.
//!     3. **Numbers column** — drawing number (large), third-angle
//!        projection symbol, scale / size, and sheet / revision.
//! * one `<g class="view">` per [`ProjectedView`] inside the frame.
//!
//! Sheet coordinates run with +Y *down* (SVG default). Polyline Y is
//! flipped at render time so engineering convention (+Y up = visually
//! up on the page) survives.

use std::fmt::Write;

use super::layout::{
    compute_layout, view_geometry_rect, ArrowSpec, SheetItemKind, SheetLayout, AR_L, AR_W,
};
use super::lettering::Lettering;
use super::types::{Drawing, ProjectedView, Sheet, SheetSize};

/// Render a [`Drawing`] to a complete SVG document string.
pub fn render_drawing_svg(drawing: &Drawing) -> String {
    let sheet = drawing.sheet();
    let (w, h) = sheet.dims();
    let (ml, mr, mt, mb) = frame_margins();

    let frame_x = ml;
    let frame_y = mt;
    let frame_w = (w - ml - mr).max(0.0);
    let frame_h = (h - mt - mb).max(0.0);

    // Compute the layout ONCE — both view-label ink and dimension ink read from
    // the same model. This eliminates the previous double call (render_view_labels
    // called compute_layout internally; now both share the one result).
    let layout = compute_layout(drawing);

    let mut out = String::with_capacity(8192);
    let _ = write!(
        out,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <svg xmlns=\"http://www.w3.org/2000/svg\" \
         width=\"{w}mm\" height=\"{h}mm\" viewBox=\"0 0 {w} {h}\">\n"
    );

    let letters = drawing.lettering();
    write_stylesheet(&mut out, letters);

    // Outer sheet trim (faint).
    let _ = write!(
        out,
        "  <rect class=\"sheet\" x=\"0\" y=\"0\" width=\"{w:.3}\" height=\"{h:.3}\" />\n"
    );

    // Drawing frame.
    let _ = write!(
        out,
        "  <rect class=\"frame\" x=\"{frame_x:.3}\" y=\"{frame_y:.3}\" \
         width=\"{frame_w:.3}\" height=\"{frame_h:.3}\" />\n"
    );

    // Zone-grid markers from layout items (Task 8: zone refs are layout items
    // so the verifier covers them). Still uses the same tick-mark rendering;
    // labels come from the ZoneRef items.
    if zone_target_width(&drawing.sheet_size).is_some() {
        render_zone_markers_from_layout(&mut out, frame_x, frame_y, frame_w, frame_h, &layout);
    }

    for view in &drawing.views {
        render_view(&mut out, view, h);
    }

    // Dimensions in a second pass (sheet space) so they sit on top of all
    // geometry and stay a constant size regardless of view scale.
    // Pure ink loop over PlacedDimension — no placement logic here.
    render_dimensions(&mut out, &layout);

    // View labels: inked from the layout model in sheet space at the
    // sheet's text size. This pass runs AFTER all view groups so labels sit on top
    // of geometry, and the items here are exactly what verify_drawing checks —
    // one representation, so a collision the verifier reports is what renders.
    render_view_labels(&mut out, &layout);

    // Hole table + tag callouts (when the drawing has a pre-computed hole table).
    // Rendered after dimensions and view labels so the table sits on top.
    if !drawing.hole_sites.is_empty() {
        render_hole_tags(&mut out, &layout, letters);
        render_hole_table(&mut out, &layout);
        // Datum-origin marker: where the table's X/Y columns measure from.
        render_datum_marker(&mut out, &layout, letters);
    }

    // Cutting-plane indicator (Task 9): ISO 128 style — chain-line body with
    // thick ends, arrows at both ends, its letter from CuttingPlaneLabel items.
    for section in &drawing.sections {
        if let Some(cpl) = &section.line {
            render_cutting_plane(&mut out, drawing, cpl, h);
        }
    }
    render_section_letters(&mut out, &layout);

    // DETAIL views: each one's circle on its parent view and its letter
    // beside it (the enlarged view itself is inked with the other views).
    render_detail_circles(&mut out, drawing, h, &layout);

    // Notes strip — inked from NoteText layout items (campaign-B debt retired).
    // Routed through layout so text-collision invariants cover them.
    render_notes_from_layout(&mut out, &layout);

    // Title block in the bottom-right corner of the frame, from its cell model.
    render_title_block(&mut out, drawing);

    // Third-angle projection symbol — inked from the ProjectionSymbol layout item.
    render_projection_symbol_from_layout(&mut out, &layout, drawing.projection);

    // GD&T datum symbols + FCF blocks (Task 6) — inked from DatumSymbol and
    // FcfBlock layout items.  Rendered last so callouts sit on top of all
    // other ink.  Stored annotations only: dangling targets were filtered at
    // build time and are absent from the layout.
    // The drawing is passed through to access `fcf_blocks[].leader_to` for
    // leader-line rendering (Task 6 fix wave: concern 2).
    render_gdt_annotations(&mut out, &layout, letters);

    // FOR REVIEW across the drawing area until a person approves the sheet.
    // Inked LAST: the views paint opaque backgrounds, so a watermark under
    // them showed as broken fragments. Faint enough that the drawing reads
    // through it.
    render_review_watermark(&mut out, drawing, frame_x, frame_y, frame_w, frame_h);

    out.push_str("</svg>\n");
    out
}

// ---------------------------------------------------------------------
// Stylesheet
// ---------------------------------------------------------------------

fn write_stylesheet(out: &mut String, letters: Lettering) {
    let text = letters.text;
    // Font sizes and letter-spacing are written in **user units**
    // (no `mm` suffix). The `viewBox` is in millimetres, so 1 user
    // unit = 1 mm at the SVG's natural size, AND those units scale
    // when the SVG is rendered into a smaller viewport. Using CSS
    // `mm` here would lock fonts to physical 96 DPI millimetres,
    // which is why earlier revisions looked enormous and overlapping
    // in a fit-to-window viewer.
    //
    // LINE-WEIGHT HIERARCHY (ISO 128):
    //   visible edges       0.50 mm  — heavy, reads as the part silhouette
    //   hidden lines        0.25 mm  — half-weight dashed (occluded edges)
    //   centerlines         0.18 mm  — chain long-short-long (ISO 04.1)
    //   dim / extension     0.18 mm  — same thin tier as centerlines (ISO 129)
    //   hole-table borders  0.25 mm outer / 0.18 mm inner separators
    //   frame / titleblock  0.50 mm outer / 0.25 mm inner
    //
    // ARROWHEAD RATIO (ISO 128): length:width = 3:1
    //   AR_L = 2.6 mm, AR_W = 0.85 mm → ratio ≈ 3.06:1  (within spec)
    //
    // TEXT: one size for everything lettered on the drawing area
    // (`Lettering::text`, by the sheet's size), one for the title block's
    // field labels, one each for its title and drawing number.
    out.push_str("  <style>\n");
    out.push_str("    .sheet { fill: white; stroke: #aaa; stroke-width: 0.2; }\n");
    // Frame outer border — ISO 128 heavy line (0.50 mm).
    out.push_str("    .frame { fill: none; stroke: #111; stroke-width: 0.50; }\n");
    // Title-block outer border — heavy (0.50 mm); inner separators thin (0.25 mm).
    out.push_str("    .titleblock { fill: none; stroke: #111; stroke-width: 0.50; }\n");
    out.push_str("    .titleblock-inner { fill: none; stroke: #111; stroke-width: 0.25; }\n");
    // A view's lines take their widths and dashes from the view itself
    // ([`ViewInk`]): they are drawn inside its scaled group.
    out.push_str(
        "    .view polyline { fill: none; stroke: #111; \
         stroke-linejoin: round; stroke-linecap: round; }\n",
    );
    out.push_str("    .view polyline.hidden { stroke-linecap: butt; }\n");
    out.push_str("    .view circle { fill: none; stroke: #111; }\n");
    out.push_str("    .view ellipse { fill: none; stroke: #111; }\n");
    out.push_str("    .centerline { stroke: #111; fill: none; stroke-linecap: round; }\n");
    // View labels: slightly muted so they don't compete with the part.
    let _ = writeln!(
        out,
        "    .label {{ font: {text}px sans-serif; fill: #444; }}"
    );
    // ISO 129 dimensions — thin tier 0.18 mm + filled arrowheads + text.
    out.push_str("    .dim-line { stroke: #111; stroke-width: 0.18; fill: none; }\n");
    out.push_str("    .dim-arrow { fill: #111; stroke: none; }\n");
    out.push_str(&format!(
        "    .dim-text {{ font: {:.2}px sans-serif; fill: #111; }}\n",
        text
    ));
    out.push_str("    .dim-text-c { text-anchor: middle; dominant-baseline: alphabetic; }\n");
    // A stacked tolerance (upper over lower deviation), in the value's own
    // size so a deviation is as legible as every other number on the sheet
    // (ISO 3098), and the box of a basic dimension.
    out.push_str(&format!("    .dim-tol {{ font-size: {:.2}px; }}\n", text));
    out.push_str("    .dim-box { stroke: #111; stroke-width: 0.18; fill: none; }\n");
    out.push_str("    .dim-inspection { stroke: #111; stroke-width: 0.18; fill: none; }\n");
    // Zone markers: bold, centred in the margin cells.
    let _ = writeln!(
        out,
        "    .zone {{ font: 700 {text}px sans-serif; fill: #111; text-anchor: middle; \
         dominant-baseline: middle; }}"
    );
    // Zone tick marks — 0.18 mm thin (same as dimension tier).
    out.push_str("    .zone-mark { stroke: #111; stroke-width: 0.18; fill: none; }\n");
    // Title-block field labels and values.
    let _ = writeln!(
        out,
        "    .field-label {{ font: 400 {}px sans-serif; fill: #555; \
         letter-spacing: 0.08px; }}",
        letters.field_label
    );
    let _ = writeln!(
        out,
        "    .field-value {{ font: 500 {text}px sans-serif; fill: #111; }}"
    );
    let _ = writeln!(
        out,
        "    .field-value-strong {{ font: 800 {text}px sans-serif; fill: #111; }}"
    );
    out.push_str("    .title-sub { font: 500 3px sans-serif; fill: #333; text-anchor: middle; }\n");
    // Review watermark: faint, so the drawing reads through it.
    out.push_str(
        "    .watermark { font: 800 40px sans-serif; fill: #000; fill-opacity: 0.05; \
         text-anchor: middle; letter-spacing: 2px; }\n",
    );
    let _ = writeln!(
        out,
        "    .field-value-mono {{ font: 700 {text}px 'Consolas', 'Menlo', monospace; \
         fill: #111; }}"
    );
    // Title-value: ISO 7200 §8.4 (large lettering).
    let _ = writeln!(
        out,
        "    .title-value {{ font: 700 {}px sans-serif; fill: #111; \
         text-anchor: middle; }}",
        letters.title
    );
    let _ = writeln!(
        out,
        "    .drwg-number {{ font: 700 {}px 'Consolas', 'Menlo', monospace; fill: #111; \
         text-anchor: middle; }}",
        letters.drawing_number
    );
    out.push_str(
        "    .logo-wordmark { font: 800 4.6px sans-serif; fill: #111; \
         text-anchor: middle; letter-spacing: 0.8px; }\n",
    );
    out.push_str(
        "    .logo-tagline { font: 600 2px sans-serif; fill: #555; \
         text-anchor: middle; letter-spacing: 0.6px; }\n",
    );
    out.push_str(
        "    .logo-mark-r { font: 800 sans-serif; fill: #fff; text-anchor: middle; \
         dominant-baseline: middle; }\n",
    );
    out.push_str("    .logo-mark-fill { fill: #111; stroke: #111; stroke-width: 0.2; }\n");
    // Notes strip.
    out.push_str(&format!(
        "    .notes-strip {{ font: 500 {:.2}px sans-serif; fill: #333; \
         letter-spacing: 0.06px; }}\n",
        text
    ));
    // Projection symbol — pure thin lines (0.18 mm) + filled circles.
    out.push_str("    .proj-sym { fill: none; stroke: #111; stroke-width: 0.18; }\n");
    out.push_str("    .proj-sym-fill { fill: #111; stroke: none; }\n");
    // Hole-table / hole-tag styles (Task 7).
    let _ = writeln!(
        out,
        "    .hole-tag {{ font: 700 {text}px sans-serif; fill: #111; \
         text-anchor: middle; dominant-baseline: alphabetic; }}"
    );
    // A tag drawn away from its bore: a thin leader, as a dimension leader.
    out.push_str("    .hole-tag-leader { fill: none; stroke: #111; stroke-width: 0.18; }\n");
    // Hole-table outer border — 0.25 mm; inner separators handled as thin lines.
    out.push_str("    .hole-table-border { fill: none; stroke: #111; stroke-width: 0.25; }\n");
    out.push_str("    .hole-table-inner { fill: none; stroke: #111; stroke-width: 0.18; }\n");
    let _ = writeln!(
        out,
        "    .hole-table-text {{ font: 500 {text}px sans-serif; fill: #111; }}"
    );
    let _ = writeln!(out, "    {}", symbol_style());
    // Cutting-plane indicator (Task 9, ISO 128):
    //   - Body: chain line 0.18 mm (same as centerline tier).
    //   - Thick ends: 0.50 mm heavy segments at each tip (ISO 128 §7.3).
    //   - Arrows and "A" labels: 0.18 mm stroke, the sheet's text size.
    out.push_str(
        "    .cutting-plane { stroke: #111; stroke-width: 0.18; fill: none; \
         stroke-dasharray: 8 1 1 1; stroke-linecap: round; }\n",
    );
    out.push_str(
        "    .cutting-plane-end { stroke: #111; stroke-width: 0.50; fill: none; \
         stroke-linecap: round; }\n",
    );
    out.push_str("    .cutting-plane-arrow { fill: #111; stroke: none; }\n");
    // A DETAIL's circle on its parent view: a continuous narrow line (ISO 128).
    out.push_str("    .detail-circle { fill: none; stroke: #111; stroke-width: 0.25; }\n");
    let _ = writeln!(
        out,
        "    .cutting-plane-label {{ font: 700 {text}px sans-serif; fill: #111; \
         text-anchor: middle; dominant-baseline: alphabetic; }}"
    );
    // Datum-origin marker (hole-table X/Y reference corner): thin crosshair
    // + open circle + small "0,0" label.
    out.push_str("    .datum-marker { fill: none; stroke: #111; stroke-width: 0.18; }\n");
    let _ = writeln!(
        out,
        "    .datum-marker-label {{ font: 500 {text}px sans-serif; fill: #111; }}"
    );
    // GD&T datum feature symbol (Task 6): boxed letter + filled triangle on
    // the feature edge.  ISO 1101 / ASME Y14.5 style.
    // Box border: 0.25 mm (same tier as hole-table outer border).
    // Triangle: filled black.
    // Label text: bold, the sheet's text size.
    out.push_str("    .gdt-datum-box { fill: white; stroke: #111; stroke-width: 0.25; }\n");
    out.push_str("    .gdt-datum-triangle { fill: #111; stroke: none; }\n");
    let _ = writeln!(
        out,
        "    .gdt-datum-label {{ font: 700 {text}px sans-serif; fill: #111; \
         text-anchor: middle; dominant-baseline: middle; }}"
    );
    // GD&T Feature Control Frame (Task 6): bordered multi-cell rectangle.
    // Outer border: 0.25 mm.  Inner cell separators: 0.18 mm.
    // Leader line: 0.18 mm thin (same as dim-line tier).
    out.push_str("    .gdt-fcf-border { fill: none; stroke: #111; stroke-width: 0.25; }\n");
    out.push_str("    .gdt-fcf-inner { fill: none; stroke: #111; stroke-width: 0.18; }\n");
    let _ = writeln!(
        out,
        "    .gdt-fcf-text {{ font: 500 {text}px sans-serif; fill: #111; \
         dominant-baseline: middle; }}"
    );
    out.push_str("    .gdt-leader { stroke: #111; stroke-width: 0.18; fill: none; }\n");
    out.push_str("  </style>\n");
}

// ---------------------------------------------------------------------
// Sheet geometry
// ---------------------------------------------------------------------

/// Frame margins (left, right, top, bottom) in mm. The same on every size and
/// either way up: the wider filing margin stays on the left edge (ISO 5457).
pub(crate) fn frame_margins() -> (f64, f64, f64, f64) {
    (20.0, 10.0, 10.0, 10.0)
}

/// The drawing frame (the border inside the margins) in sheet millimetres,
/// y down, on the sheet as oriented.
pub fn frame_rect(sheet: &Sheet) -> super::layout::Rect2 {
    let (ml, mr, mt, mb) = frame_margins();
    super::layout::Rect2 {
        x0: ml,
        y0: mt,
        x1: sheet.width() - mr,
        y1: sheet.height() - mb,
    }
}

/// Title-block (width, height) in mm. The block grows with sheet size
/// so it stays legible without dominating the drawing area. Heights are
/// generous (`row_h >= 12 mm` for the TITLE band) so labels and values
/// never crowd each other.
pub(crate) fn title_block_size(sheet: &SheetSize) -> (f64, f64) {
    match sheet {
        SheetSize::A4 => (170.0, 42.0),
        SheetSize::A3 => (185.0, 48.0),
        SheetSize::A2 => (200.0, 54.0),
        SheetSize::A1 => (215.0, 60.0),
        SheetSize::A0 => (230.0, 68.0),
        SheetSize::Custom { width, height } => {
            let w = *width;
            let h = *height;
            let bw = (w * 0.44).clamp(160.0, 240.0).min(w - 30.0).max(130.0);
            let bh = (h * 0.13).clamp(40.0, 70.0).min(h - 30.0).max(38.0);
            (bw, bh)
        }
    }
}

pub(crate) fn zone_target_width(sheet: &SheetSize) -> Option<f64> {
    match sheet {
        SheetSize::A4 => None,
        SheetSize::A3 | SheetSize::A2 => Some(50.0),
        SheetSize::A1 | SheetSize::A0 => Some(60.0),
        SheetSize::Custom { width, height } if *width >= 400.0 && *height >= 280.0 => Some(50.0),
        SheetSize::Custom { .. } => None,
    }
}

// ---------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------

fn render_view(out: &mut String, view: &ProjectedView, sheet_height_mm: f64) {
    // PICTORIAL cell: a shaded-solid raster UNDER the wireframe line work —
    // the standard "shaded with edges" CAD presentation (a shaded blob with no
    // outlines is barely readable). The `<image>` is emitted FIRST (SVG paints
    // in document order) and the view's polylines/circles are then drawn ON
    // TOP by the normal vector pass below, registered as follows:
    //
    // REGISTRATION: the rasterizer auto-frames the solid to fill
    // `RASTER_FILL_FACTOR` (0.9) of the framebuffer, centred, and the PNG's
    // pixel aspect was matched to this view's extent aspect at build time —
    // so the shaded content occupies the central 90% of the image on both
    // axes. Inflating the placement rect by 1/RASTER_FILL_FACTOR about the
    // geometry rect's centre maps that content region exactly onto the rect
    // the polylines occupy (preserveAspectRatio="none": the aspects already
    // agree up to sub-pixel rounding; "none" removes letterbox reflow).
    //
    // PDF rides along (`svg2pdf`/`usvg` embed data-URI rasters natively); DXF
    // is vector-only and keeps the wireframe (never consults `shaded_raster`).
    if let Some(raster) = &view.shaded_raster {
        if let Some(rect) = view_geometry_rect(view, sheet_height_mm) {
            let fill = crate::render::RASTER_FILL_FACTOR;
            let img_w = rect.width() / fill;
            let img_h = rect.height() / fill;
            let img_x = (rect.x0 + rect.x1 - img_w) * 0.5;
            let img_y = (rect.y0 + rect.y1 - img_h) * 0.5;
            let _ = write!(
                out,
                "  <image class=\"view-shaded\" data-view-id=\"{}\" data-projection=\"{}\" \
                 x=\"{img_x:.3}\" y=\"{img_y:.3}\" width=\"{img_w:.3}\" height=\"{img_h:.3}\" \
                 preserveAspectRatio=\"none\" \
                 href=\"data:image/png;base64,{}\" />\n",
                view.id.0,
                view.projection.label(),
                raster.png_base64,
            );
            // Fall through: the vector pass below inks the outlines on top.
        }
    }

    let sx = view.scale;
    let ink = ViewInk::at_scale(sx);
    let tx = view.position_mm[0];
    let ty = sheet_height_mm - view.position_mm[1];
    let _ = write!(
        out,
        "  <g class=\"view\" data-view-id=\"{}\" data-projection=\"{}\" \
         transform=\"translate({tx:.3} {ty:.3}) scale({sx} {neg}) \" {}>\n",
        view.id.0,
        view.projection.label(),
        ink.visible,
        neg = -sx
    );
    // Labels are NOT drawn here. They are placed in sheet space by
    // `render_view_labels` (called after all view groups) so they use a
    // constant font size, are anchored to their own view's geometry rect, and
    // are collision-resolved — the same items that `verify_drawing` checks.

    for pl in &view.polylines {
        if pl.points.len() < 2 {
            continue;
        }
        out.push_str("    <polyline points=\"");
        for (i, p) in pl.points.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let _ = write!(out, "{:.4},{:.4}", p[0], p[1]);
        }
        out.push_str("\" />\n");
    }

    // Section HATCH (campaign #55 Slice 1): the 45° material texture, now kept
    // in a vec separate from the cut outline. Rendered with the same stroke it
    // had when it lived in `polylines`, at the narrow width ISO 128-50 gives
    // hatching: the cut outline round it reads as the heavier line.
    for pl in &view.hatch_polylines {
        if pl.points.len() < 2 {
            continue;
        }
        let _ = write!(
            out,
            "    <polyline class=\"hatch\" {} points=\"",
            ink.narrow
        );
        for (i, p) in pl.points.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let _ = write!(out, "{:.4},{:.4}", p[0], p[1]);
        }
        out.push_str("\" />\n");
    }

    // Analytic circles — true SVG circles (a circular edge facing the camera),
    // not faceted polylines. Drawn in the same scaled/flipped view group as the
    // polylines so the radius and centre scale identically.
    for c in &view.circles {
        let _ = write!(
            out,
            "    <circle cx=\"{:.4}\" cy=\"{:.4}\" r=\"{:.4}\" />\n",
            c.cx, c.cy, c.r
        );
    }
    for c in hidden_if_shown(view, &view.hidden_circles) {
        let _ = write!(
            out,
            "    <circle class=\"hidden\" {} cx=\"{:.4}\" cy=\"{:.4}\" r=\"{:.4}\" />\n",
            ink.hidden, c.cx, c.cy, c.r
        );
    }

    // Analytic ellipses (Fix 2) — a circular edge viewed OBLIQUELY, the
    // general case of the true circle above. `rotation` is in the SAME
    // view-space frame `cx`/`cy` live in (pre-scale, pre-flip), so rotating
    // about `(cx, cy)` INSIDE this group composes correctly with the group's
    // own outer `translate·scale` transform regardless of its Y-flip.
    for e in &view.ellipses {
        let deg = e.rotation.to_degrees();
        let _ = write!(
            out,
            "    <ellipse cx=\"{:.4}\" cy=\"{:.4}\" rx=\"{:.4}\" ry=\"{:.4}\" \
             transform=\"rotate({:.4} {:.4} {:.4})\" />\n",
            e.cx, e.cy, e.rx, e.ry, deg, e.cx, e.cy
        );
    }
    for e in hidden_if_shown(view, &view.hidden_ellipses) {
        let deg = e.rotation.to_degrees();
        let _ = write!(
            out,
            "    <ellipse class=\"hidden\" {} cx=\"{:.4}\" cy=\"{:.4}\" rx=\"{:.4}\" ry=\"{:.4}\" \
             transform=\"rotate({:.4} {:.4} {:.4})\" />\n",
            ink.hidden, e.cx, e.cy, e.rx, e.ry, deg, e.cx, e.cy
        );
    }

    // Occluded edges, dashed (hidden-line removal). Drawn after the visible
    // edges so the solid outline reads on top where they coincide.
    for pl in hidden_if_shown(view, &view.hidden_polylines) {
        if pl.points.len() < 2 {
            continue;
        }
        let _ = write!(
            out,
            "    <polyline class=\"hidden\" {} points=\"",
            ink.hidden
        );
        for (i, p) in pl.points.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let _ = write!(out, "{:.4},{:.4}", p[0], p[1]);
        }
        out.push_str("\" />\n");
    }

    // The threads of tapped holes (ISO 6410-1), narrow beside the outline.
    for line in view.thread_lines() {
        let stroke = match (line.dashed, line.wide) {
            (true, _) => &ink.hidden,
            (false, true) => &ink.visible,
            (false, false) => &ink.narrow,
        };
        let class = if line.dashed {
            "thread hidden"
        } else {
            "thread"
        };
        let _ = write!(
            out,
            "    <path class=\"{class}\" fill=\"none\" stroke=\"#111\" {stroke} d=\"{}\" />\n",
            thread_path(&line.shape)
        );
    }

    // Chain-line centerlines for circular features (view-space, same frame as
    // the polylines). Drawn before dimensions so callouts sit on top.
    for cl in &view.centerlines {
        if cl.kind == "pitch_circle" {
            // `[cx, cy, r, _]`: a chain-line circle through the hole centres.
            for s in &cl.segments {
                let _ = write!(
                    out,
                    "    <circle class=\"centerline\" {} cx=\"{:.4}\" cy=\"{:.4}\" r=\"{:.4}\" />\n",
                    ink.centre, s[0], s[1], s[2]
                );
            }
            continue;
        }
        for s in &cl.segments {
            let _ = write!(
                out,
                "    <line class=\"centerline\" {} x1=\"{:.4}\" y1=\"{:.4}\" \
                 x2=\"{:.4}\" y2=\"{:.4}\" />\n",
                ink.centre, s[0], s[1], s[2], s[3]
            );
        }
    }

    // NB: dimensions are NOT drawn here. They are rendered in a separate
    // sheet-space pass (`render_dimensions`) so the dimension line, its
    // extension lines, arrowheads, and text are offset CLEAR of the
    // silhouette and stay a constant physical size regardless of the
    // view's scale — proper ISO 129 dimensioning, not a label stamped on
    // the geometry.

    out.push_str("  </g>\n");
}

/// The path data of one thread line in the view's frame. The view's group turns
/// the page over, so an arc that runs anticlockwise on paper sweeps with
/// growing angle here.
fn thread_path(shape: &super::thread_marks::ThreadShape) -> String {
    use super::thread_marks::ThreadShape;
    match shape {
        ThreadShape::Path(points) => points
            .iter()
            .enumerate()
            .map(|(i, p)| format!("{}{:.4} {:.4}", if i == 0 { "M" } else { " L" }, p[0], p[1]))
            .collect(),
        ThreadShape::Arc {
            centre,
            radius,
            from_deg,
            sweep_deg,
        } => {
            let at = |deg: f64| {
                let (s, c) = deg.to_radians().sin_cos();
                [centre[0] + radius * c, centre[1] + radius * s]
            };
            let (a, b) = (at(*from_deg), at(from_deg + sweep_deg));
            let large = u8::from(*sweep_deg > 180.0);
            format!(
                "M{:.4} {:.4} A{radius:.4} {radius:.4} 0 {large} 1 {:.4} {:.4}",
                a[0], a[1], b[0], b[1]
            )
        }
    }
}

/// The widths and dashes of a view's lines, as SVG attributes in the view's
/// own units: paper millimetres (ISO 128) over the view's scale, so a 5:1 view
/// prints a 0.5 mm outline and not a 2.5 mm one. Attributes rather than
/// styles: the preview's screen styles must still win, and `svg2pdf` knows no
/// `non-scaling-stroke`.
struct ViewInk {
    /// Outlines, 0.50 mm.
    visible: String,
    /// Hidden edges, 0.25 mm, dashed 4 mm on and 2 mm off (type 02.1).
    hidden: String,
    /// Section hatching and threads, 0.25 mm (ISO 128-50, ISO 6410-1: a
    /// narrow line).
    narrow: String,
    /// Centre and pitch lines, 0.18 mm chain: 8 mm, a gap, a 1 mm dot, a gap.
    centre: String,
}

impl ViewInk {
    fn at_scale(scale: f64) -> Self {
        let k = if scale.is_finite() && scale > 0.0 {
            1.0 / scale
        } else {
            1.0
        };
        let line = |width: f64, dashes: &[f64]| {
            let mut s = format!("stroke-width=\"{:.5}\"", width * k);
            if !dashes.is_empty() {
                let d: Vec<String> = dashes.iter().map(|d| format!("{:.5}", d * k)).collect();
                let _ = write!(s, " stroke-dasharray=\"{}\"", d.join(" "));
            }
            s
        };
        Self {
            visible: line(0.50, &[]),
            hidden: line(0.25, &[4.0, 2.0]),
            narrow: line(0.25, &[]),
            centre: line(0.18, &[8.0, 1.0, 1.0, 1.0]),
        }
    }
}

// ---------------------------------------------------------------------
// Dimensions (sheet-space — constant size, offset clear of the part)
// ---------------------------------------------------------------------

/// Ink all placed dimension callouts from the layout.
///
/// Pure ink loop: no placement logic. The geometry (line, ext, arrows,
/// text_anchor, text_rot_deg) was computed ONCE by `layout::place_dimensions`
/// and stored in `SheetLayout.dimensions`. This function reads those values
/// and emits the SVG elements — nothing more.
///
/// An angular dimension inks its extension lines, its arc and its
/// arrowheads; its `line` is degenerate at the angle's vertex.
///
/// Point callouts have degenerate `line` (start == end), which the
/// `dim_line` helper emits as a zero-length line that is invisible on the
/// page; the text is the meaningful ink for those.
fn render_dimensions(out: &mut String, layout: &SheetLayout) {
    for pd in &layout.dimensions {
        // Extension lines — skip degenerate (angle / point callouts).
        let is_degenerate = {
            let [p0, p1] = pd.line;
            (p0[0] - p1[0]).abs() < 1e-9 && (p0[1] - p1[1]).abs() < 1e-9
        };
        // An ordinate value inks its extension line (straight, or jogged at
        // the band's knee) and nothing else: no dimension line, no arrows.
        if pd.ordinate {
            for i in 0..pd.ext.len() {
                for seg in crate::drawing::layout::extension_line_pieces(pd, i) {
                    if (seg[0][0] - seg[1][0]).hypot(seg[0][1] - seg[1][1]) > 1e-9 {
                        dim_line(out, seg[0][0], seg[0][1], seg[1][0], seg[1][1]);
                    }
                }
            }
        } else if !is_degenerate || pd.arc.is_some() {
            // Each extension line as its pieces: a line broken round another
            // dimension's number is inked in two (the same pieces the
            // quality check tests).
            for i in 0..pd.ext.len() {
                for seg in crate::drawing::layout::extension_line_pieces(pd, i) {
                    dim_line(out, seg[0][0], seg[0][1], seg[1][0], seg[1][1]);
                }
            }
            if !is_degenerate {
                dim_line(
                    out,
                    pd.line[0][0],
                    pd.line[0][1],
                    pd.line[1][0],
                    pd.line[1][1],
                );
            }
            // An angular dimension's line is its arc.
            for seg in crate::drawing::layout::arc_chords(pd) {
                dim_line(out, seg[0][0], seg[0][1], seg[1][0], seg[1][1]);
            }
            for ar in &pd.arrows {
                ink_arrow(out, ar, AR_L, AR_W);
            }
        }
        match &pd.stack {
            Some(stack) => dim_text_stacked(out, pd, stack),
            None => dim_text(
                out,
                pd.text_anchor[0],
                pd.text_anchor[1],
                &pd.label,
                pd.text_rot_deg,
                &pd.dim_id,
            ),
        }
        if pd.boxed {
            dim_box(out, pd);
        }
        if pd.inspection {
            dim_oval(out, pd);
        }
    }
}

/// Ink an inspection dimension's oval (ASME Y14.5): the box of a basic
/// dimension with half-circle ends, round the text, turned with it.
fn dim_oval(out: &mut String, pd: &super::layout::PlacedDimension) {
    let letters = pd.lettering;
    let h = letters.text + 0.9;
    let w = letters.width(&pd.label) + 1.6 + h;
    let [x, y] = pd.text_anchor;
    let transform = if pd.text_rot_deg.abs() < 1e-6 {
        String::new()
    } else {
        format!(
            " transform=\"rotate({:.1} {x:.3} {y:.3})\"",
            pd.text_rot_deg
        )
    };
    let _ = writeln!(
        out,
        "  <rect class=\"dim-inspection\" x=\"{:.3}\" y=\"{:.3}\" width=\"{w:.3}\" height=\"{h:.3}\" rx=\"{:.3}\" ry=\"{:.3}\"{transform} />",
        x - 0.5 * w,
        y - letters.text - 0.35,
        0.5 * h,
        0.5 * h,
    );
}

/// Ink a dimension whose tolerance is two stacked lines: the value, then the
/// upper deviation over the lower one, then any
/// trailing text -- the whole group centred on the dimension's text anchor
/// (and turned with it for a vertical dimension). Every piece carries the
/// dimension's `data-dim-id`, so a click on any of them selects it.
fn dim_text_stacked(
    out: &mut String,
    pd: &super::layout::PlacedDimension,
    stack: &super::dimension_edit::DimStack,
) {
    let letters = pd.lettering;
    let gap = letters.stack_gap;
    let (w_lead, w_tol, _) = stack.run_widths(letters);
    let trail = stack.trail.trim();
    let total = stack.width_mm(letters);
    let [x, y] = pd.text_anchor;
    let x_lead_end = x - 0.5 * total + w_lead;
    let x_tol = x_lead_end + gap;
    let id = escape_xml(&pd.dim_id);
    if pd.text_rot_deg.abs() < 1e-6 {
        out.push_str("  <g class=\"dim-toleranced\">\n");
    } else {
        let _ = writeln!(
            out,
            "  <g class=\"dim-toleranced\" transform=\"rotate({:.1} {x:.3} {y:.3})\">",
            pd.text_rot_deg
        );
    }
    let _ = writeln!(
        out,
        "    <text class=\"dim-text\" data-dim-id=\"{id}\" text-anchor=\"end\" \
         x=\"{x_lead_end:.3}\" y=\"{y:.3}\">{}</text>",
        ink_text(&stack.lead)
    );
    // Deviations: two lines straddling the value's mid-height. Limits
    // of size: two full-height lines, the lower on the value's baseline.
    let (class, y_upper, y_lower) = if stack.full_size {
        ("dim-text", y - letters.limits_pitch, y)
    } else {
        (
            "dim-text dim-tol",
            y - letters.upper_rise,
            y + letters.lower_drop,
        )
    };
    for (line_y, text) in [(y_upper, &stack.upper), (y_lower, &stack.lower)] {
        let _ = writeln!(
            out,
            "    <text class=\"{class}\" data-dim-id=\"{id}\" x=\"{x_tol:.3}\" \
             y=\"{line_y:.3}\">{}</text>",
            ink_text(text)
        );
    }
    if !trail.is_empty() {
        let _ = writeln!(
            out,
            "    <text class=\"dim-text\" data-dim-id=\"{id}\" x=\"{:.3}\" y=\"{y:.3}\">{}</text>",
            x_tol + w_tol + gap,
            ink_text(trail)
        );
    }
    out.push_str("  </g>\n");
}

/// The box of a basic (theoretically exact) dimension, around its text.
fn dim_box(out: &mut String, pd: &super::layout::PlacedDimension) {
    let letters = pd.lettering;
    let w = letters.width(&pd.label) + 1.6;
    let h = letters.text + 0.9;
    let [x, y] = pd.text_anchor;
    let transform = if pd.text_rot_deg.abs() < 1e-6 {
        String::new()
    } else {
        format!(
            " transform=\"rotate({:.1} {x:.3} {y:.3})\"",
            pd.text_rot_deg
        )
    };
    let _ = writeln!(
        out,
        "  <rect class=\"dim-box\" x=\"{:.3}\" y=\"{:.3}\" width=\"{w:.3}\" height=\"{h:.3}\"{transform} />",
        x - 0.5 * w,
        y - letters.text - 0.35,
    );
}

/// Ink one arrowhead from an [`ArrowSpec`].
///
/// `dir` is the unit vector pointing AWAY from the tip (toward the base).
/// `len` is the arrowhead length; `half_w` the half-width.
fn ink_arrow(out: &mut String, ar: &ArrowSpec, len: f64, half_w: f64) {
    let [tx, ty] = ar.tip;
    let [dx, dy] = ar.dir;
    // Base centre: tip + dir * len.
    let bx = tx + dx * len;
    let by = ty + dy * len;
    // Perpendicular: rotate dir by +90°: (−dy, dx).
    let px = -dy * half_w;
    let py = dx * half_w;
    let _ =
        write!(
        out,
        "  <polygon class=\"dim-arrow\" points=\"{tx:.3},{ty:.3} {:.3},{:.3} {:.3},{:.3}\" />\n",
        bx - px, by - py,
        bx + px, by + py,
    );
}

/// Ink the `ViewLabel` items from the pre-computed sheet layout.
///
/// Each label is a `<text class="label">` element at the sheet's
/// text size — never inside a scaled view group, so the font is invariant
/// to view scale and label positions are the same coordinates the verifier
/// checks. Accepts the already-computed layout so `render_drawing_svg` does
/// not call `compute_layout` a second time.
fn render_view_labels(out: &mut String, layout: &SheetLayout) {
    for item in layout
        .items
        .iter()
        .filter(|i| i.kind == SheetItemKind::ViewLabel)
    {
        let text = item.text.as_deref().unwrap_or("");
        let _ = write!(
            out,
            "  <text class=\"label\" x=\"{:.3}\" y=\"{:.3}\">{}</text>\n",
            item.bbox.x0,
            item.bbox.y1,
            escape_xml(text)
        );
    }
}

// ---------------------------------------------------------------------
// Hole table + tag callouts
// ---------------------------------------------------------------------

/// Ink hole-tag callouts from the layout's `HoleTag` items.
///
/// Each tag is a small centred label ("A1", "B3") on its bore in the axial
/// view, or out on a thin leader from the bore's edge
/// ([`super::layout::place_hole_tags`]). Uses the `hole-tag` CSS class so it
/// can be styled independently from dimension text.
fn render_hole_tags(out: &mut String, layout: &SheetLayout, letters: Lettering) {
    for leader in layout.hole_tags.iter().filter_map(|t| t.leader) {
        let [[x1, y1], [x2, y2]] = leader;
        let _ = writeln!(
            out,
            "  <line class=\"hole-tag-leader\" x1=\"{x1:.3}\" y1=\"{y1:.3}\" x2=\"{x2:.3}\" y2=\"{y2:.3}\"/>"
        );
    }
    for item in layout
        .items
        .iter()
        .filter(|i| i.kind == SheetItemKind::HoleTag)
    {
        let text = item.text.as_deref().unwrap_or("");
        // Centre-anchored: x/y is the text centre.
        let cx = 0.5 * (item.bbox.x0 + item.bbox.x1);
        let cy = 0.5 * (item.bbox.y0 + item.bbox.y1) + letters.text * 0.5;
        let _ = write!(
            out,
            "  <text class=\"hole-tag\" x=\"{cx:.3}\" y=\"{cy:.3}\">{}</text>\n",
            escape_xml(text)
        );
    }
}

/// Ink the bordered hole table from the layout's `HoleTableBorder` and
/// `HoleTableText` items.
fn render_hole_table(out: &mut String, layout: &SheetLayout) {
    // Borders: emit as `<rect>` for the outer border, `<line>` for separators.
    // We distinguish the outer border (tallest bbox) from separators (thin bboxes).
    let borders: Vec<_> = layout
        .items
        .iter()
        .filter(|i| i.kind == SheetItemKind::HoleTableBorder)
        .collect();

    // Outer borders are the boxes (both sides wider than a separator's
    // 0.2 mm); a sheet may carry two tables (holes and a profile's
    // ordinates), each with its own outer border.
    let is_box = |b: &crate::drawing::layout::Rect2| b.width() > 0.5 && b.height() > 0.5;
    for outer in borders.iter().filter(|i| is_box(&i.bbox)) {
        let b = &outer.bbox;
        let _ = write!(
            out,
            "  <rect class=\"hole-table-border\" x=\"{:.3}\" y=\"{:.3}\" \
             width=\"{:.3}\" height=\"{:.3}\" />\n",
            b.x0,
            b.y0,
            b.width(),
            b.height()
        );
    }
    // The rest are separator lines (thin bboxes). Inner separators
    // use `.hole-table-inner` (0.18 mm) while the outer border uses
    // `.hole-table-border` (0.25 mm) — ISO 128 heavy/thin distinction.
    for sep in borders.iter().filter(|i| !is_box(&i.bbox)) {
        let b = &sep.bbox;
        // Determine orientation: a horizontal separator has height ≈ 0.2,
        // a vertical separator has width ≈ 0.2.
        if b.height() < b.width() {
            // Horizontal separator.
            let y = 0.5 * (b.y0 + b.y1);
            let _ = write!(
                out,
                "  <line class=\"hole-table-inner\" x1=\"{:.3}\" y1=\"{y:.3}\" \
                 x2=\"{:.3}\" y2=\"{y:.3}\" />\n",
                b.x0, b.x1
            );
        } else {
            // Vertical separator.
            let x = 0.5 * (b.x0 + b.x1);
            let _ = write!(
                out,
                "  <line class=\"hole-table-inner\" x1=\"{x:.3}\" y1=\"{:.3}\" \
                 x2=\"{x:.3}\" y2=\"{:.3}\" />\n",
                b.y0, b.y1
            );
        }
    }

    // Text cells.
    for item in layout
        .items
        .iter()
        .filter(|i| i.kind == SheetItemKind::HoleTableText)
    {
        let text = item.text.as_deref().unwrap_or("");
        let _ = write!(
            out,
            "  <text class=\"hole-table-text\" x=\"{:.3}\" y=\"{:.3}\">{}</text>\n",
            item.bbox.x0,
            item.bbox.y1,
            ink_text(text)
        );
    }
}

/// Ink the datum-origin marker from the `DatumMarker` layout item: a
/// crosshair through the datum corner, a small circle, and the "0,0" label
/// placed diagonally outward (down-left in sheet space — away from the view
/// interior, which extends up-right from the min corner in every axial
/// projection this marker supports).
fn render_datum_marker(out: &mut String, layout: &SheetLayout, letters: Lettering) {
    for item in layout
        .items
        .iter()
        .filter(|i| i.kind == SheetItemKind::DatumMarker)
    {
        let cx = 0.5 * (item.bbox.x0 + item.bbox.x1);
        let cy = 0.5 * (item.bbox.y0 + item.bbox.y1);
        let r = 1.4;
        let arm = 3.0;
        // Crosshair.
        let _ = write!(
            out,
            "  <line class=\"datum-marker\" x1=\"{:.3}\" y1=\"{cy:.3}\" x2=\"{:.3}\" y2=\"{cy:.3}\" />\n",
            cx - arm,
            cx + arm
        );
        let _ = write!(
            out,
            "  <line class=\"datum-marker\" x1=\"{cx:.3}\" y1=\"{:.3}\" x2=\"{cx:.3}\" y2=\"{:.3}\" />\n",
            cy - arm,
            cy + arm
        );
        // Open circle.
        let _ = write!(
            out,
            "  <circle class=\"datum-marker\" cx=\"{cx:.3}\" cy=\"{cy:.3}\" r=\"{r:.3}\" />\n"
        );
        // "0,0" label, down-left of the corner (outside the part).
        let text = item.text.as_deref().unwrap_or("0,0");
        let ([x, y], _) = super::layout::datum_marker_label(item, letters);
        let _ = write!(
            out,
            "  <text class=\"datum-marker-label\" x=\"{x:.3}\" y=\"{y:.3}\">{}</text>\n",
            escape_xml(text)
        );
    }
}

// ---------------------------------------------------------------------
// GD&T symbols (Task 6)
// ---------------------------------------------------------------------

/// Render GD&T datum symbols and FCF blocks from the layout's `DatumSymbol`
/// and `FcfBlock` items.
///
/// **DatumSymbol items** render as an ISO 1101 / ASME Y14.5 datum feature
/// symbol: a square box (`Lettering::gdt_box_half * 2` per side) containing the datum
/// letter, centred at `bbox` centre, with a filled equilateral triangle
/// pointing downward from the box bottom edge.  The triangle base matches the
/// box width; its height is approximately half the box height (ISO 1101 §4.7).
///
/// **FcfBlock items** render as a multi-cell bordered rectangle:
/// `[glyph | tolerance | datum…]`.  The outer border is the full `bbox`;
/// inner vertical separators divide cells equally; the full text string
/// (stored in `item.text`) is rendered centred in the bbox — a single
/// `<text>` element for simplicity (individual cell centring is a cosmetic
/// refinement deferred to the viewport overlay, which has exact font-metric
/// access).
///
/// Both item kinds are collision-policed by `compute_layout` exactly like
/// every other piece of ink on the sheet.
///
/// ## Leader lines
///
/// `PlacedFcfBlock::leader_to` is the sheet-space feature-edge location the
/// callout points at.  When set, a thin (0.18 mm, `.gdt-leader` class) line
/// is drawn from the FCF frame's bottom-centre to the leader target, following
/// the same "house leader" style used by section labels and hole-table tags.
/// The leader target is looked up by `(owner_view, full_text)` from
/// `drawing.fcf_blocks` so the index is O(1).
///
/// ## DXF triangle hatch omission (accepted limitation)
///
/// The filled datum-feature triangle is emitted in SVG only.  The DXF renderer
/// emits the box + label but not the hatched triangle because the `dxf` crate's
/// HATCH entity support for R2000 portable output is incomplete.  The SVG is
/// the authoritative shopfloor output; the DXF is for CAD re-editing.
fn render_gdt_annotations(out: &mut String, layout: &SheetLayout, letters: Lettering) {
    // The frames' leaders as the layout placed them (`SheetLayout::
    // gdt_leaders`, keyed by the frame's index in `drawing.fcf_blocks`): the
    // one source the DXF and the space map's LEADER-ANGLE rule read too.
    // The n-th FcfBlock item is `drawing.fcf_blocks[n]`.
    let mut fcf_item_idx: usize = 0;

    for item in layout
        .items
        .iter()
        .filter(|i| matches!(i.kind, SheetItemKind::DatumSymbol | SheetItemKind::FcfBlock))
    {
        match item.kind {
            SheetItemKind::DatumSymbol => {
                let cx = 0.5 * (item.bbox.x0 + item.bbox.x1);
                let cy = 0.5 * (item.bbox.y0 + item.bbox.y1);
                let half = 0.5 * item.bbox.width();

                // Square box.
                let _ = write!(
                    out,
                    "  <rect class=\"gdt-datum-box\" x=\"{:.3}\" y=\"{:.3}\" \
                     width=\"{:.3}\" height=\"{:.3}\" />\n",
                    cx - half,
                    cy - half,
                    half * 2.0,
                    half * 2.0
                );
                // Datum letter centred in the box.
                let label = item.text.as_deref().unwrap_or("?");
                let _ = write!(
                    out,
                    "  <text class=\"gdt-datum-label\" x=\"{cx:.3}\" y=\"{cy:.3}\">{}</text>\n",
                    escape_xml(label)
                );
                // Filled equilateral triangle below the box (pointing down toward
                // the feature edge).  Base at box bottom, apex at half + tri_h below.
                let tri_h = super::layout::datum_triangle_height(half);
                let tri_bx0 = cx - half;
                let tri_bx1 = cx + half;
                let tri_by = cy + half; // box bottom edge
                let tri_ay = cy + half + tri_h; // apex
                let _ = write!(
                    out,
                    "  <polygon class=\"gdt-datum-triangle\" \
                     points=\"{:.3},{tri_by:.3} {:.3},{tri_by:.3} {cx:.3},{tri_ay:.3}\" />\n",
                    tri_bx0, tri_bx1
                );
            }
            SheetItemKind::FcfBlock => {
                let b = &item.bbox;

                // Outer border rectangle.
                let _ = write!(
                    out,
                    "  <rect class=\"gdt-fcf-border\" x=\"{:.3}\" y=\"{:.3}\" \
                     width=\"{:.3}\" height=\"{:.3}\" />\n",
                    b.x0,
                    b.y0,
                    b.width(),
                    b.height()
                );
                // Full text centred in the block (single-pass layout).
                let text = item.text.as_deref().unwrap_or("");
                let tx = 0.5 * (b.x0 + b.x1);
                let ty = 0.5 * (b.y0 + b.y1);
                let _ = write!(
                    out,
                    "  <text class=\"gdt-fcf-text\" \
                     text-anchor=\"middle\" \
                     x=\"{tx:.3}\" y=\"{ty:.3}\">{}</text>\n",
                    escape_xml(text)
                );
                // First cell separator: after the characteristic glyph.
                // Estimate glyph cell width as 3 characters (covers a single
                // Unicode symbol) between the cell's own padding.
                let glyph_w = letters.width("000") + 2.0 * super::layout::GDT_CELL_PAD_MM;
                let sep1_x = b.x0 + glyph_w;
                if sep1_x < b.x1 {
                    let _ = write!(
                        out,
                        "  <line class=\"gdt-fcf-inner\" \
                         x1=\"{sep1_x:.3}\" y1=\"{:.3}\" \
                         x2=\"{sep1_x:.3}\" y2=\"{:.3}\" />\n",
                        b.y0, b.y1
                    );
                }

                // ── Leader line (Task 6 fix wave, concern 2) ──────────────
                // From the middle of the frame side facing the feature to the
                // feature, as the layout placed it. Keyed by the frame's
                // index (never its text: two identical frames in one view
                // each keep their own target).
                if let Some(l) = layout.gdt_leaders.iter().find(|l| l.fcf == fcf_item_idx) {
                    let ([lx0, ly0], [lx, ly]) = (l.from, l.to);
                    let _ = write!(
                        out,
                        "  <line class=\"gdt-leader\" \
                         x1=\"{lx0:.3}\" y1=\"{ly0:.3}\" \
                         x2=\"{lx:.3}\" y2=\"{ly:.3}\" />\n"
                    );
                }
                fcf_item_idx += 1;
            }
            _ => {}
        }
    }
}

fn dim_line(out: &mut String, x1: f64, y1: f64, x2: f64, y2: f64) {
    let _ = write!(
        out,
        "  <line class=\"dim-line\" x1=\"{x1:.3}\" y1=\"{y1:.3}\" x2=\"{x2:.3}\" y2=\"{y2:.3}\" />\n"
    );
}

/// Centered dimension label. `rot` (degrees) rotates it about its anchor
/// — −90 for the vertical callouts so the text reads bottom-to-top.
/// Drafting symbols the sheet's sans-serif usually lacks: counterbore,
/// countersink, depth.
pub(super) const DRAFTING_SYMBOLS: [char; 3] = ['\u{2334}', '\u{2335}', '\u{21A7}'];

/// Fonts that carry the [`DRAFTING_SYMBOLS`], the first one present is used.
pub(super) const SYMBOL_FONTS: [&str; 4] = [
    "Segoe UI Symbol",
    "Cambria Math",
    "DejaVu Sans",
    "Noto Sans Symbols 2",
];

/// The style of a drafting symbol's span: a font that carries it and a size
/// that reads, so the rest of the label stays in the sheet's sans-serif.
pub(super) fn symbol_style() -> String {
    let stack = SYMBOL_FONTS.map(|f| format!("'{f}'")).join(", ");
    format!(".sym {{ font-family: {stack}, sans-serif; font-size: 1.3em; }}")
}

/// Escape `text` for SVG and wrap each drafting symbol in a `sym` span. The
/// span carries a symbol-font stack and a larger size ([`super::fonts`] keeps
/// the rest of the label in the sheet's letters): the counterbore / countersink marks read at about a millimetre
/// on a 3.1 mm line.
pub(crate) fn ink_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut buf = [0u8; 4];
    for ch in text.chars() {
        if DRAFTING_SYMBOLS.contains(&ch) {
            out.push_str("<tspan class=\"sym\">");
            out.push(ch);
            out.push_str("</tspan>");
        } else {
            out.push_str(&escape_xml(ch.encode_utf8(&mut buf)));
        }
    }
    out
}

fn dim_text(out: &mut String, x: f64, y: f64, label: &str, rot: f64, dim_id: &str) {
    let id = escape_xml(dim_id);
    if rot.abs() < 1e-6 {
        let _ = write!(
            out,
            "  <text class=\"dim-text dim-text-c\" data-dim-id=\"{id}\" x=\"{x:.3}\" y=\"{y:.3}\">{}</text>\n",
            ink_text(label)
        );
    } else {
        let _ = write!(
            out,
            "  <text class=\"dim-text dim-text-c\" data-dim-id=\"{id}\" x=\"{x:.3}\" y=\"{y:.3}\" \
             transform=\"rotate({rot:.1} {x:.3} {y:.3})\">{}</text>\n",
            ink_text(label)
        );
    }
}

// ---------------------------------------------------------------------
// Notes strip (from layout items — campaign-B debt retired)
// ---------------------------------------------------------------------

/// Ink NoteText layout items as `<text class="notes-strip">` elements.
///
/// Placement was computed once in `layout::place_note_items`; this function
/// is a pure ink loop. Using the same items the verifier checks means a notes
/// line that collides with a view label is caught — the old direct-ink path
/// was invisible to the collision detector.
fn render_notes_from_layout(out: &mut String, layout: &SheetLayout) {
    for item in layout
        .items
        .iter()
        .filter(|i| i.kind == SheetItemKind::NoteText)
    {
        let text = item.text.as_deref().unwrap_or("");
        // NoteText bbox: y1 = baseline (same model as text_bbox helper).
        let _ = write!(
            out,
            "  <text class=\"notes-strip\" x=\"{:.3}\" y=\"{:.3}\">{}</text>\n",
            item.bbox.x0,
            item.bbox.y1,
            ink_text(text)
        );
    }
}
// ---------------------------------------------------------------------
// Title block
// ---------------------------------------------------------------------

/// Ink the title block from its cell model ([`super::title_block`]): the
/// same rects the DXF inks and the layout reads, so the three can no longer
/// drift apart.
fn render_title_block(out: &mut String, drawing: &Drawing) {
    let tb = super::title_block::title_block_layout(drawing);
    let o = tb.outer;
    out.push_str("  <g class=\"title-block\">\n");
    for c in &tb.cells {
        let r = c.rect;
        let _ = writeln!(
            out,
            "    <rect class=\"titleblock-inner\" x=\"{:.3}\" y=\"{:.3}\" width=\"{:.3}\" height=\"{:.3}\" />",
            r.x0,
            r.y0,
            r.width(),
            r.height()
        );
    }
    let l = tb.logo;
    let _ = writeln!(
        out,
        "    <rect class=\"titleblock-inner\" x=\"{:.3}\" y=\"{:.3}\" width=\"{:.3}\" height=\"{:.3}\" />",
        l.x0,
        l.y0,
        l.width(),
        l.height()
    );
    // The outer border is heavy, and so is the line under the band: the band
    // is its own block (tolerances, projection, scale), set on the record.
    let _ = writeln!(
        out,
        "    <rect class=\"titleblock\" x=\"{:.3}\" y=\"{:.3}\" width=\"{:.3}\" height=\"{:.3}\" />",
        o.x0,
        o.y0,
        o.width(),
        o.height()
    );
    if let Some(band) = tb.cell("scale") {
        let _ = writeln!(
            out,
            "    <line class=\"titleblock\" x1=\"{:.3}\" y1=\"{:.3}\" x2=\"{:.3}\" y2=\"{:.3}\" />",
            o.x0, band.rect.y1, o.x1, band.rect.y1
        );
    }

    render_roshera_logo(out, l.x0, l.y0, l.width(), l.height());

    for c in &tb.cells {
        let lb = c.label_box();
        let _ = writeln!(
            out,
            "    <text class=\"field-label\" x=\"{:.3}\" y=\"{:.3}\">{}</text>",
            lb.x0,
            lb.y1,
            escape_xml(c.label)
        );
        let class = match c.style {
            super::title_block::CellStyle::Field => "field-value",
            super::title_block::CellStyle::Strong => "field-value-strong",
            super::title_block::CellStyle::Headline => "title-value",
            super::title_block::CellStyle::Mono => "drwg-number",
        };
        let _ = writeln!(
            out,
            "    <text class=\"{class}\" x=\"{:.3}\" y=\"{:.3}\" style=\"font-size:{:.2}px\">{}</text>",
            c.value_x,
            c.value_baseline,
            c.value_font_mm,
            escape_xml(&c.value)
        );
        if let Some(sub) = &c.sub {
            let _ = writeln!(
                out,
                "    <text class=\"title-sub\" x=\"{:.3}\" y=\"{:.3}\" style=\"font-size:{:.2}px\">{}</text>",
                sub.x,
                sub.baseline,
                sub.font_mm,
                escape_xml(&sub.text)
            );
        }
    }
    out.push_str("  </g>\n");
}

/// An unapproved sheet carries its status across the drawing area, the way a
/// released-for-review print is marked (ISO 7200 document status). Faint, and
/// under every other ink.
fn render_review_watermark(
    out: &mut String,
    drawing: &Drawing,
    fx: f64,
    fy: f64,
    fw: f64,
    fh: f64,
) {
    if super::title_block::status(drawing) != "FOR REVIEW" {
        return;
    }
    let cx = fx + 0.5 * fw;
    let cy = fy + 0.5 * fh;
    let font = (fw.min(fh) * 0.16).max(12.0);
    let _ = writeln!(
        out,
        "  <text class=\"watermark\" x=\"{cx:.3}\" y=\"{cy:.3}\" style=\"font-size:{font:.2}px\" \
         transform=\"rotate(-28 {cx:.3} {cy:.3})\">FOR REVIEW</text>"
    );
}

// ---------------------------------------------------------------------
// Roshera logo (pure SVG, no embedded raster)
// ---------------------------------------------------------------------

/// The owner's mark in the logo cell: a solid square with a white "R", and
/// the wordmark under it, both sized to the cell.
fn render_roshera_logo(out: &mut String, x: f64, y: f64, w: f64, h: f64) {
    let cx = x + w * 0.5;
    let mark_side = (h * 0.46).min(w * 0.5).max(4.0);
    let mark_x = cx - mark_side * 0.5;
    let mark_y = y + h * 0.10;
    let _ = writeln!(
        out,
        "    <rect class=\"logo-mark-fill\" x=\"{:.3}\" y=\"{:.3}\" width=\"{:.3}\" height=\"{:.3}\" rx=\"0.8\" />",
        mark_x, mark_y, mark_side, mark_side
    );
    let _ = writeln!(
        out,
        "    <text class=\"logo-mark-r\" x=\"{:.3}\" y=\"{:.3}\" style=\"font-size: {:.3}px\">R</text>",
        cx,
        mark_y + mark_side * 0.54,
        mark_side * 0.72
    );
    // "ROSHERA": 7 glyphs at ~0.72 em plus 0.15 em letter-spacing each.
    let word_font = ((w - 5.0) / (7.0 * 1.0)).min(3.6).max(1.6);
    let word_y = (y + h * 0.10 + mark_side + word_font * 1.25).min(y + h - 0.8);
    let _ = writeln!(
        out,
        "    <text class=\"logo-wordmark\" x=\"{cx:.3}\" y=\"{word_y:.3}\" \
         style=\"font-size:{word_font:.2}px; letter-spacing:{:.2}px\">ROSHERA</text>",
        word_font * 0.15
    );
}

// ---------------------------------------------------------------------
// Zone markers (Task 8: driven from layout items)
// ---------------------------------------------------------------------

/// Ink zone-grid markers from the layout's `ZoneRef` items + tick marks.
///
/// The `ZoneRef` items carry the label text and bbox computed by
/// `layout::place_zone_refs`; this function is a pure ink loop. Tick marks
/// (short lines at zone-cell boundaries inside the frame margin) are still
/// generated here from the frame geometry because they are pure decoration
/// with no collision footprint.
fn render_zone_markers_from_layout(
    out: &mut String,
    fx: f64,
    fy: f64,
    fw: f64,
    fh: f64,
    layout: &SheetLayout,
) {
    out.push_str("  <g class=\"zones\">\n");

    // Ink text labels from ZoneRef items.
    for item in layout
        .items
        .iter()
        .filter(|i| i.kind == SheetItemKind::ZoneRef)
    {
        let text = item.text.as_deref().unwrap_or("");
        let cx = 0.5 * (item.bbox.x0 + item.bbox.x1);
        let cy = 0.5 * (item.bbox.y0 + item.bbox.y1);
        let _ = write!(
            out,
            "    <text class=\"zone\" x=\"{cx:.3}\" y=\"{cy:.3}\">{}</text>\n",
            escape_xml(text)
        );
    }

    // Tick marks at cell boundaries — generated from frame geometry, no items.
    // Horizontal boundaries (top/bottom): tick at each column separator.
    // Determine nx/ny from the first ZoneRef items' bboxes (or fall back to 0).
    // We derive the counts by counting unique cx (horizontal) and cy (vertical)
    // positions in the ZoneRef items placed in the TOP margin.
    let top_refs: Vec<f64> = layout
        .items
        .iter()
        .filter(|i| i.kind == SheetItemKind::ZoneRef && i.bbox.y1 < fy)
        .map(|i| 0.5 * (i.bbox.x0 + i.bbox.x1))
        .collect();
    let nx = top_refs.len();
    if nx > 1 {
        let dx = fw / nx as f64;
        for i in 1..nx {
            let x = fx + dx * i as f64;
            let _ = write!(
                out,
                "    <line class=\"zone-mark\" x1=\"{x:.3}\" y1=\"{:.3}\" \
                 x2=\"{x:.3}\" y2=\"{:.3}\" />\n",
                fy - 2.0,
                fy
            );
            let _ = write!(
                out,
                "    <line class=\"zone-mark\" x1=\"{x:.3}\" y1=\"{:.3}\" \
                 x2=\"{x:.3}\" y2=\"{:.3}\" />\n",
                fy + fh,
                fy + fh + 2.0
            );
        }
    }

    let left_refs: Vec<f64> = layout
        .items
        .iter()
        .filter(|i| i.kind == SheetItemKind::ZoneRef && i.bbox.x1 < fx)
        .map(|i| 0.5 * (i.bbox.y0 + i.bbox.y1))
        .collect();
    let ny = left_refs.len();
    if ny > 1 {
        let dy = fh / ny as f64;
        for j in 1..ny {
            let yy = fy + dy * j as f64;
            let _ = write!(
                out,
                "    <line class=\"zone-mark\" x1=\"{:.3}\" y1=\"{yy:.3}\" \
                 x2=\"{:.3}\" y2=\"{yy:.3}\" />\n",
                fx - 2.0,
                fx
            );
            let _ = write!(
                out,
                "    <line class=\"zone-mark\" x1=\"{:.3}\" y1=\"{yy:.3}\" \
                 x2=\"{:.3}\" y2=\"{yy:.3}\" />\n",
                fx + fw,
                fx + fw + 2.0
            );
        }
    }

    out.push_str("  </g>\n");
}

// ---------------------------------------------------------------------
// Projection symbol (Task 8: third-angle truncated-cone glyph)
// ---------------------------------------------------------------------

/// Ink the third-angle projection symbol from the `ProjectionSymbol` layout item.
///
/// The glyph is the ISO 128-30 truncated-cone two-view symbol: a front view
/// of the cone (an isosceles trapezoid) flanked by the side view (a filled
/// circle + concentric outline). Drawn with thin ISO lines (0.18 mm).
///
/// Placement comes from the `ProjectionSymbol` layout item's bbox centre —
/// no independent coordinate computation.
fn render_projection_symbol_from_layout(
    out: &mut String,
    layout: &SheetLayout,
    angle: super::types::ProjectionAngle,
) {
    let Some(item) = layout
        .items
        .iter()
        .find(|i| i.kind == SheetItemKind::ProjectionSymbol)
    else {
        return;
    };

    let b = &item.bbox;
    let cx = 0.5 * (b.x0 + b.x1);
    let cy = 0.5 * (b.y0 + b.y1);
    let sym_w = b.width();
    let sym_h = b.height();

    // The glyph consists of two parts separated by a gap:
    //   Left half: front view = isosceles trapezoid (large base left, small base right)
    //   Right half: side view = filled small circle inside a larger circle outline
    //
    // Dimensions scaled to sym_w × sym_h to fit the bbox.
    let half_gap = sym_w * 0.05; // gap between the two views
    let trap_w = sym_w * 0.45;
    let circ_area_w = sym_w * 0.45;
    let trap_x1 = cx - half_gap; // right edge of trapezoid
    let trap_x0 = trap_x1 - trap_w; // left edge of trapezoid

    // Trapezoid: large base height = sym_h * 0.8, small base height = sym_h * 0.4
    let large_h = sym_h * 0.8;
    let small_h = sym_h * 0.4;
    let trap_y_top_large = cy - large_h * 0.5;
    let trap_y_bot_large = cy + large_h * 0.5;
    let trap_y_top_small = cy - small_h * 0.5;
    let trap_y_bot_small = cy + small_h * 0.5;

    // The end view (right) shows both circles solid, so it looks at the
    // cone's SMALL end. Third angle draws a view on the side it is seen from,
    // so the small end faces the circles; first angle draws it on the
    // opposite side, so the LARGE end faces them.
    let (left_top, left_bot, right_top, right_bot) = match angle {
        super::types::ProjectionAngle::Third => (
            trap_y_top_large,
            trap_y_bot_large,
            trap_y_top_small,
            trap_y_bot_small,
        ),
        super::types::ProjectionAngle::First => (
            trap_y_top_small,
            trap_y_bot_small,
            trap_y_top_large,
            trap_y_bot_large,
        ),
    };
    let tag = match angle {
        super::types::ProjectionAngle::First => "first",
        super::types::ProjectionAngle::Third => "third",
    };
    let _ = writeln!(
        out,
        "  <g class=\"projection-symbol\" data-projection=\"{tag}\">"
    );

    // Trapezoid: four vertices (top-left, top-right, bottom-right, bottom-left)
    let _ = write!(
        out,
        "  <polygon class=\"proj-sym\" points=\"{:.3},{:.3} {:.3},{:.3} {:.3},{:.3} {:.3},{:.3}\" />\n",
        trap_x0, left_top,
        trap_x1, right_top,
        trap_x1, right_bot,
        trap_x0, left_bot,
    );

    // Circle pair: large circle outline + small filled circle.
    let circ_cx = cx + half_gap + circ_area_w * 0.5;
    let r_outer = sym_h * 0.38;
    let r_inner = sym_h * 0.15;
    let _ = write!(
        out,
        "  <circle class=\"proj-sym\" cx=\"{circ_cx:.3}\" cy=\"{cy:.3}\" r=\"{r_outer:.3}\" />\n"
    );
    let _ = write!(
        out,
        "  <circle class=\"proj-sym-fill\" cx=\"{circ_cx:.3}\" cy=\"{cy:.3}\" r=\"{r_inner:.3}\" />\n"
    );
    out.push_str("  </g>\n");
}

// ---------------------------------------------------------------------
// Misc helpers
// ---------------------------------------------------------------------

/// A view scale as printed on the sheet -- exactly the scale drawn. It was
/// rounded to whole numbers, so 0.75 printed as "1:1".
pub(crate) fn format_scale(scale: f64) -> String {
    fn trimmed(v: f64) -> String {
        let s = format!("{v:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
    if scale >= 1.0 {
        format!("{}:1", trimmed(scale))
    } else if scale > 0.0 {
        format!("1:{}", trimmed(1.0 / scale))
    } else {
        "?".to_string()
    }
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

// ── Cutting-plane indicator (Task 9) ──────────────────────────────────────────

/// Render the ISO 128 cutting-plane indicator in the axial view:
///
/// - Chain-line body (`.cutting-plane` class, 0.18 mm, long-short-long dash).
/// - Thick end segments (`.cutting-plane-end`, 0.50 mm) at each tip.
/// - Filled arrowheads (`.cutting-plane-arrow`) pointing in the section
///   viewing direction.
///
/// The letters at its ends are [`render_section_letters`]'s.
///
/// All geometry is in SHEET space (the axial view has already been
/// coordinate-transformed via `position_mm` + `scale`).
fn render_cutting_plane(
    out: &mut String,
    drawing: &super::types::Drawing,
    cpl: &super::dimensioning::CuttingPlaneLine,
    sheet_h: f64,
) {
    let Some(ax_view) = drawing.views.get(cpl.ax_view_idx) else {
        return;
    };

    // Convert view-space endpoints to sheet space.
    let to_sheet = |p: [f64; 2]| -> [f64; 2] {
        [
            ax_view.position_mm[0] + p[0] * ax_view.scale,
            (sheet_h - ax_view.position_mm[1]) - p[1] * ax_view.scale,
        ]
    };

    let sp0 = to_sheet(cpl.p0);
    let sp1 = to_sheet(cpl.p1);

    // Arrow direction in sheet space. The arrow_dir is in axial view space;
    // the Y axis is flipped in SVG (+y down vs +y up in view space), so
    // we negate the y component when converting to sheet space.
    let (adx, ady) = (cpl.arrow_dir[0], -cpl.arrow_dir[1]);
    let alen = (adx * adx + ady * ady).sqrt().max(1e-9);
    let (adx, ady) = (adx / alen, ady / alen);

    // Chain line along the path, thick for 4 mm at its ends and at every turn.
    const END_LEN: f64 = super::layout::CUTTING_LINE_END_MM;
    let path: Vec<[f64; 2]> = cpl.path().into_iter().map(to_sheet).collect();
    for w in path.windows(2) {
        let (a, b) = (w[0], w[1]);
        let len = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-9);
        let end = END_LEN.min(0.5 * len);
        let (udx, udy) = ((b[0] - a[0]) / len, (b[1] - a[1]) / len);
        let body_s = [a[0] + end * udx, a[1] + end * udy];
        let body_e = [b[0] - end * udx, b[1] - end * udy];
        for (class, p, q) in [
            ("cutting-plane", body_s, body_e),
            ("cutting-plane-end", a, body_s),
            ("cutting-plane-end", b, body_e),
        ] {
            let _ = write!(
                out,
                "  <line class=\"{class}\" \
                 x1=\"{:.3}\" y1=\"{:.3}\" x2=\"{:.3}\" y2=\"{:.3}\" />\n",
                p[0], p[1], q[0], q[1]
            );
        }
    }

    // ── Arrowheads at both ends ────────────────────────────────────────────────
    // Arrowhead at sp0: tip at sp0, pointing in arrow_dir.
    let ar_l = super::layout::AR_L;
    let ar_w = super::layout::AR_W;
    // Perpendicular to arrow direction (for arrowhead base width).
    let (perp_x, perp_y) = (-ady, adx);

    // Arrow at sp0: tip = sp0, base = sp0 - ar_l * arrow_dir ± ar_w * perp.
    let base0_a = [
        sp0[0] - ar_l * adx + ar_w * perp_x,
        sp0[1] - ar_l * ady + ar_w * perp_y,
    ];
    let base0_b = [
        sp0[0] - ar_l * adx - ar_w * perp_x,
        sp0[1] - ar_l * ady - ar_w * perp_y,
    ];
    let _ = write!(
        out,
        "  <polygon class=\"cutting-plane-arrow\" points=\"{:.3},{:.3} {:.3},{:.3} {:.3},{:.3}\" />\n",
        sp0[0], sp0[1], base0_a[0], base0_a[1], base0_b[0], base0_b[1]
    );

    // Arrow at sp1: tip = sp1, pointing in arrow_dir (same direction — both arrows
    // point toward the section viewer, as per ISO 128 §7.3).
    let base1_a = [
        sp1[0] - ar_l * adx + ar_w * perp_x,
        sp1[1] - ar_l * ady + ar_w * perp_y,
    ];
    let base1_b = [
        sp1[0] - ar_l * adx - ar_w * perp_x,
        sp1[1] - ar_l * ady - ar_w * perp_y,
    ];
    let _ = write!(
        out,
        "  <polygon class=\"cutting-plane-arrow\" points=\"{:.3},{:.3} {:.3},{:.3} {:.3},{:.3}\" />\n",
        sp1[0], sp1[1], base1_a[0], base1_a[1], base1_b[0], base1_b[1]
    );
}

/// Every section's letter at the ends of its cutting line, from the
/// `CuttingPlaneLabel` layout items.
fn render_section_letters(out: &mut String, layout: &super::layout::SheetLayout) {
    use super::layout::SheetItemKind;
    for item in layout
        .items
        .iter()
        .filter(|it| it.kind == SheetItemKind::CuttingPlaneLabel)
    {
        // Ink at the horizontal centre / top of the bbox.
        let cx = (item.bbox.x0 + item.bbox.x1) * 0.5;
        let cy = item.bbox.y1; // baseline = bbox bottom (matching text_bbox convention)
        let _ = write!(
            out,
            "  <text class=\"cutting-plane-label\" x=\"{cx:.3}\" y=\"{cy:.3}\">{}</text>\n",
            escape_xml(item.text.as_deref().unwrap_or(""))
        );
    }
}

/// Each DETAIL's circle on its parent view (a continuous narrow line round
/// the region the detail enlarges) and its letter, from the `DetailLabel`
/// layout items (the same `.cutting-plane-label` lettering as SECTION A-A's).
fn render_detail_circles(out: &mut String, drawing: &Drawing, h: f64, layout: &SheetLayout) {
    for a in &drawing.view_arrows {
        let Some(view) = drawing.views.get(a.on_view_idx) else {
            continue;
        };
        let [tail, tip] = super::layout::view_arrow_on_sheet(view, h, a);
        let [b0, b1] = super::layout::arrow_base(tail, tip);
        let _ = write!(
            out,
            "  <line class=\"detail-circle\" x1=\"{:.3}\" y1=\"{:.3}\" x2=\"{:.3}\" y2=\"{:.3}\" />\n  \
             <polygon class=\"cutting-plane-arrow\" points=\"{:.3},{:.3} {:.3},{:.3} {:.3},{:.3}\" />\n",
            tail[0], tail[1], tip[0], tip[1], tip[0], tip[1], b0[0], b0[1], b1[0], b1[1]
        );
    }
    for d in &drawing.details {
        let Some(view) = drawing.views.get(d.parent_view_idx) else {
            continue;
        };
        let cx = view.position_mm[0] + d.centre[0] * view.scale;
        let cy = (h - view.position_mm[1]) - d.centre[1] * view.scale;
        let _ = write!(
            out,
            "  <circle class=\"detail-circle\" cx=\"{cx:.3}\" cy=\"{cy:.3}\" r=\"{:.3}\" />\n",
            d.radius * view.scale
        );
    }
    for item in layout
        .items
        .iter()
        .filter(|it| it.kind == SheetItemKind::DetailLabel)
    {
        let cx = (item.bbox.x0 + item.bbox.x1) * 0.5;
        let cy = item.bbox.y1;
        let text = item.text.as_deref().unwrap_or("");
        let _ = write!(
            out,
            "  <text class=\"cutting-plane-label\" x=\"{cx:.3}\" y=\"{cy:.3}\">{}</text>\n",
            escape_xml(text)
        );
    }
}

/// A view's hidden set, or nothing when the engineer switched hidden lines
/// off on that view.
fn hidden_if_shown<'a, T>(view: &ProjectedView, set: &'a [T]) -> &'a [T] {
    if view.show_hidden {
        set
    } else {
        &[]
    }
}

#[cfg(test)]
pub(crate) mod ordinate_ink_tests {
    use super::*;
    use crate::drawing::layout::{ArrowSpec, PlacedDimension, Rect2, SheetLayout};

    /// A jogged ordinate value: straight from the part (y 100) to the knee
    /// (y 108), slanted to its foot (x 14, y 110), the value beyond.
    pub(crate) fn jogged_ordinate() -> PlacedDimension {
        let foot = [14.0, 110.0];
        let arrow = ArrowSpec {
            tip: foot,
            dir: [1.0, 0.0],
        };
        PlacedDimension {
            line: [foot, foot],
            ext: [[[10.0, 100.0], [10.0, 108.0]], [[10.0, 108.0], foot]],
            arrows: [arrow, arrow],
            text_anchor: [15.25, 113.0],
            text_rot_deg: -90.0,
            label: "12.5".to_string(),
            dim_id: "d1".to_string(),
            owner_view: 0,
            stack: None,
            boxed: false,
            ext_breaks: Default::default(),
            arc: None,
            ordinate: true,
            inspection: false,
            lettering: crate::drawing::lettering::Lettering::for_capitals(2.5),
        }
    }

    /// The SVG inks an ordinate value's extension line -- both pieces of a
    /// jogged one -- and its number, and no arrowhead and no dimension line.
    /// (Its `line` is degenerate, which for every other callout means "text
    /// only": without the flag the extension line was not drawn at all.)
    ///
    /// Mutation: drop the `ordinate` arm of `render_dimensions` -> no line
    /// is inked -> RED.
    #[test]
    fn an_ordinate_value_inks_its_jogged_line_and_no_arrows() {
        let layout = SheetLayout {
            sheet: Rect2 {
                x0: 0.0,
                y0: 0.0,
                x1: 420.0,
                y1: 297.0,
            },
            items: Vec::new(),
            dimensions: vec![jogged_ordinate()],
            hole_tags: Vec::new(),
            gdt_leaders: Vec::new(),
        };
        let mut out = String::new();
        render_dimensions(&mut out, &layout);
        assert_eq!(out.matches("class=\"dim-line\"").count(), 2, "{out}");
        assert!(
            out.contains("x1=\"10.000\" y1=\"100.000\" x2=\"10.000\" y2=\"108.000\""),
            "{out}"
        );
        assert!(
            out.contains("x1=\"10.000\" y1=\"108.000\" x2=\"14.000\" y2=\"110.000\""),
            "{out}"
        );
        assert_eq!(out.matches("dim-arrow").count(), 0, "no arrowheads: {out}");
        assert!(out.contains(">12.5<"), "the value is written: {out}");
    }
}

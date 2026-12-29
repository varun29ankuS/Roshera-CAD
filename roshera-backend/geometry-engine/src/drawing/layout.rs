//! Sheet layout model — every piece of ink on the sheet as a bbox-carrying
//! item, in SVG sheet coordinates (origin top-left, +y DOWN, millimetres).
//!
//! This module produces an explicit, queryable map of what the renderer
//! actually draws. Placement produces it, the renderer inks it, and
//! verification checks it: one representation, so a collision the renderer
//! would draw is visible to the quality certificate BY CONSTRUCTION.
//!
//! # Coordinate system
//! Sheet coordinates follow SVG convention: origin top-left, +x right,
//! +y down. A view-space point `(vx, vy)` maps to the sheet as:
//!   `sheet_x = pos_x + vx * scale`
//!   `sheet_y = (sheet_h - pos_y) - vy * scale`

use serde::{Deserialize, Serialize};

use super::hole_table::HoleSite;
use super::lettering::Lettering;
pub use super::lettering::{CAP_HEIGHT_OF_EM, GLYPH_ADVANCE_EM};
use super::svg::{format_scale, frame_margins, title_block_size};
use super::thread_marks::ThreadShape;
use super::types::{Drawing, ProjectedView};

// ── Constants ─────────────────────────────────────────────────────────────────

/// Baseline of the lowest notes line above the frame bottom, mm.
pub const NOTES_BOTTOM_BASELINE_MM: f64 = 3.0;

/// Height of the band `lines` notes lines occupy above the frame bottom, mm:
/// the lowest baseline, the pitches between them, the top line's font and
/// 1.4 mm of air. Anything placed in the bottom-left corner sits above it.
pub(crate) fn notes_band(lines: usize, letters: Lettering) -> f64 {
    let pitches = lines.saturating_sub(1) as f64;
    NOTES_BOTTOM_BASELINE_MM + pitches * letters.notes_pitch + letters.text + 1.4
}

/// Gap between a view's geometry rect edge and its label baseline (mm).
pub(crate) const LABEL_GAP: f64 = 2.0;

/// Collision tolerance: two label boxes overlap only when they share more
/// than this many mm of positive interior.
const LABEL_TOL: f64 = 0.2;

// ── Rect2 ──────────────────────────────────────────────────────────────────────

/// Axis-aligned bounding box in sheet space (origin top-left, +y down, mm).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect2 {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Rect2 {
    pub fn width(&self) -> f64 {
        (self.x1 - self.x0).max(0.0)
    }
    pub fn height(&self) -> f64 {
        (self.y1 - self.y0).max(0.0)
    }
    pub fn area(&self) -> f64 {
        self.width() * self.height()
    }

    /// True if the two rects overlap with more than `tol` mm of positive
    /// interior intersection.
    pub fn intersects(&self, o: &Rect2, tol: f64) -> bool {
        self.x0 < o.x1 - tol && o.x0 < self.x1 - tol && self.y0 < o.y1 - tol && o.y0 < self.y1 - tol
    }

    /// Total area of intersection with `o` (zero if they don't overlap).
    fn overlap_area(&self, o: &Rect2) -> f64 {
        let ix0 = self.x0.max(o.x0);
        let ix1 = self.x1.min(o.x1);
        let iy0 = self.y0.max(o.y0);
        let iy1 = self.y1.min(o.y1);
        ((ix1 - ix0).max(0.0)) * ((iy1 - iy0).max(0.0))
    }
}

// ── Text bbox helper ───────────────────────────────────────────────────────────

/// The sheet box of a placed dimension's text as it is drawn: the one box its
/// `DimensionText` layout item carries, and the one the quality check reads.
pub(crate) fn placed_text_box(pd: &PlacedDimension) -> Rect2 {
    let letters = pd.lettering;
    let font = letters.text;
    // A stacked tolerance is drawn narrower than its one-line label and
    // taller: its upper line rises above the value, its lower line hangs
    // below the baseline. Two stacked limits of size are two full-height
    // lines.
    let (text_w, rise, drop) = match &pd.stack {
        Some(stack) if stack.full_size => (stack.width_mm(letters), letters.limits_pitch, 0.0),
        Some(stack) => (
            stack.width_mm(letters),
            letters.upper_rise,
            letters.lower_drop,
        ),
        None => (
            pd.label.chars().count() as f64 * GLYPH_ADVANCE_EM * font,
            0.0,
            0.0,
        ),
    };
    let [ax, ay] = pd.text_anchor;
    if pd.text_rot_deg.abs() < 1e-6 {
        // Horizontal: centred text, baseline at text_anchor[1].
        Rect2 {
            x0: ax - text_w * 0.5,
            y0: ay - font - rise,
            x1: ax + text_w * 0.5,
            y1: ay + drop,
        }
    } else if (pd.text_rot_deg + 90.0).abs() < 1e-6 {
        // Vertical: rotated -90° about text_anchor. rotate(-90) maps the
        // centred text span along ±y: x ∈ [ax − font, ax], y ∈ [ay − w/2,
        // ay + w/2].
        Rect2 {
            x0: ax - font - rise,
            y0: ay - text_w * 0.5,
            x1: ax + drop,
            y1: ay + text_w * 0.5,
        }
    } else {
        // Turned to any other angle (an aligned dimension's number): the
        // box round the four corners of the text turned as the SVG turns it,
        // `rotate(deg)` about the anchor, y down.
        let (s, c) = pd.text_rot_deg.to_radians().sin_cos();
        let corners = [
            (-0.5 * text_w, -font - rise),
            (0.5 * text_w, -font - rise),
            (0.5 * text_w, drop),
            (-0.5 * text_w, drop),
        ]
        .map(|(x, y)| [ax + x * c - y * s, ay + x * s + y * c]);
        corners.iter().fold(
            Rect2 {
                x0: f64::INFINITY,
                y0: f64::INFINITY,
                x1: f64::NEG_INFINITY,
                y1: f64::NEG_INFINITY,
            },
            |r, p| Rect2 {
                x0: r.x0.min(p[0]),
                y0: r.y0.min(p[1]),
                x1: r.x1.max(p[0]),
                y1: r.y1.max(p[1]),
            },
        )
    }
}

/// The straight ink of a placed dimension: its dimension line (a leader's
/// shoulder) and its two extension lines (a leader's leg), each segment that
/// has length. Arrowheads and the text are not lines.
pub(crate) fn placed_line_segments(pd: &PlacedDimension) -> Vec<[[f64; 2]; 2]> {
    std::iter::once(pd.line)
        .chain(extension_line_pieces(pd, 0))
        .chain(extension_line_pieces(pd, 1))
        .chain(arc_chords(pd))
        .filter(|s| (s[0][0] - s[1][0]).hypot(s[0][1] - s[1][1]) > 1e-6)
        .collect()
}

/// The chords an angular dimension's arc is inked with; empty for every
/// other dimension.
pub(crate) fn arc_chords(pd: &PlacedDimension) -> Vec<[[f64; 2]; 2]> {
    pd.arc
        .as_ref()
        .map(|arc| arc.points.windows(2).map(|w| [w[0], w[1]]).collect())
        .unwrap_or_default()
}

/// The inked pieces of extension line `i` (0 or 1) of a placed dimension:
/// the whole line, or what is left of it between its breaks
/// ([`PlacedDimension::ext_breaks`]). The one reading of a broken line --
/// the SVG inks these pieces and the quality check tests these pieces.
pub fn extension_line_pieces(pd: &PlacedDimension, i: usize) -> Vec<[[f64; 2]; 2]> {
    let Some(seg) = pd.ext.get(i) else {
        return Vec::new();
    };
    // The ends exactly as placed: a line drawn whole is the line itself.
    let at = |t: f64| -> [f64; 2] {
        if t <= 0.0 {
            seg[0]
        } else if t >= 1.0 {
            seg[1]
        } else {
            [
                seg[0][0] + (seg[1][0] - seg[0][0]) * t,
                seg[0][1] + (seg[1][1] - seg[0][1]) * t,
            ]
        }
    };
    let mut breaks: Vec<[f64; 2]> = pd.ext_breaks.get(i).cloned().unwrap_or_default();
    breaks.sort_by(|a, b| a[0].partial_cmp(&b[0]).unwrap_or(std::cmp::Ordering::Equal));
    let mut pieces = Vec::with_capacity(breaks.len() + 1);
    let mut from = 0.0_f64;
    for [t0, t1] in breaks {
        let (t0, t1) = (t0.clamp(0.0, 1.0), t1.clamp(0.0, 1.0));
        if t0 > from {
            pieces.push([at(from), at(t0)]);
        }
        from = from.max(t1);
    }
    if from < 1.0 {
        pieces.push([at(from), at(1.0)]);
    }
    pieces
}

/// Bounding box of a text string: `anchor_x` is the text start (SVG default
/// text-anchor = start), `baseline_y` the baseline. The box spans one
/// `font_mm` above the baseline (ascender-height model).
pub fn text_bbox(text: &str, font_mm: f64, anchor_x: f64, baseline_y: f64) -> Rect2 {
    let w = text.chars().count() as f64 * GLYPH_ADVANCE_EM * font_mm;
    Rect2 {
        x0: anchor_x,
        y0: baseline_y - font_mm,
        x1: anchor_x + w,
        y1: baseline_y,
    }
}

// ── Sheet item ────────────────────────────────────────────────────────────────

/// Semantic kind of a piece of ink on the sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SheetItemKind {
    /// A view's projected geometry (the silhouette + edges).
    ViewGeometry,
    /// The `<text class="label">` caption for a view (e.g. "FRONT (2:1)").
    ViewLabel,
    /// A dimension text label (the numeric callout such as "40.00").
    DimensionText,
    /// The title block rectangle.
    TitleBlock,
    /// A hole-tag callout in a view ("A1", "B2", …).
    HoleTag,
    /// A cell border in the hole table (LWPOLYLINE / `<rect>`).
    HoleTableBorder,
    /// A text cell in the hole table (header or data).
    HoleTableText,
    /// A zone-grid reference mark in the frame margin (letter or number).
    /// Zone refs are layout items so text-collision invariants cover them.
    ZoneRef,
    /// The third-angle projection symbol near the title block.
    /// Stored as a bbox item so the verifier can confirm its presence.
    ProjectionSymbol,
    /// A line from the general-notes strip (unit note, tolerance note,
    /// projection note). Routed through layout so text-collision checks apply.
    NoteText,
    /// The letter "A" at each end of the cutting-plane line in the axial view
    /// (ISO 128: section indicator label). Collision-policed like all text items.
    CuttingPlaneLabel,
    /// The letter beside a DETAIL view's circle on its parent view (ISO
    /// 128-3), naming the enlarged view. Collision-policed like all text.
    DetailLabel,
    /// The datum-origin marker at the part corner in the axial view: a small
    /// crosshair + circle + "0,0" label showing WHERE the hole table's X/Y
    /// columns measure from. Without it a machinist cannot locate the datum.
    ///
    /// Deliberately EXCLUDED from the text-collision pairs (like
    /// `ProjectionSymbol`): the marker sits at the corner where the
    /// horizontal and vertical dimension stacks' extension lines legitimately
    /// converge, so pairing it would false-positive on every dimensioned
    /// axial view. The bbox is centred on the datum corner.
    DatumMarker,
    /// A GD&T datum feature symbol: a boxed letter (e.g. "A") with a filled
    /// triangle on the feature edge (ISO 1101 / ASME Y14.5 datum triangle).
    ///
    /// Placed through the collision ladders alongside all other sheet text;
    /// policed by the existing `ViewLabelCollision` invariants because the
    /// `text` field carries the label and `bbox` covers the boxed-letter area.
    ///
    /// See [`super::types::PlacedDatumSymbol`] for the sheet-space placement data.
    DatumSymbol,
    /// A GD&T Feature Control Frame block: a multi-cell bordered rectangle
    /// `[glyph | tolerance | datum…]` placed via the collision ladders.
    ///
    /// The `text` field carries the concatenated cell content for collision
    /// detection and label-collision invariants; `bbox` covers the full frame.
    ///
    /// See [`super::types::PlacedFcfBlock`] for the sheet-space placement data.
    FcfBlock,
}

/// One piece of ink on the sheet, with its bounding box in sheet coordinates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetItem {
    pub kind: SheetItemKind,
    /// Bounding box in sheet space (mm, origin top-left, +y down).
    pub bbox: Rect2,
    /// Index into `drawing.views` when this item belongs to a view.
    pub owner_view: Option<usize>,
    /// For text items: the exact string that is inked.
    pub text: Option<String>,
}

// ── Dimension placement ────────────────────────────────────────────────────────

pub(crate) const GAP: f64 = 1.5; // extension-line gap from the part
pub(crate) const EXT: f64 = 1.5; // extension-line overshoot past the dim line
pub(crate) const AR_L: f64 = 2.6; // arrowhead length
pub(crate) const AR_W: f64 = 0.433; // arrowhead HALF-width: full base 0.866mm
                                    // against AR_L 2.6mm length = 3:1 (ISO 128). 0.85 was a half-width mistaken
                                    // for full width (rendered 1.53:1 — squat arrows).
pub(crate) const TGAP: f64 = 1.4; // label sits TGAP above/beside the dim line
/// Gap between an extension line and a label placed OUTSIDE a span too short
/// for it: clears the outside arrowhead (~3 mm) with a little air.
pub(crate) const AR_OUTSIDE_CLEAR: f64 = 4.0;
/// Clearance kept around a label placed outside its span when choosing which
/// side of the span it goes on.
pub(crate) const OUTSIDE_TEXT_AIR: f64 = 2.0;
/// Half the width a dimension or extension line is given when it is tested
/// against a label.
pub(crate) const LINE_HALF: f64 = 0.15;
/// The most a point leader's shoulder row rises above its point.
pub(crate) const POINT_LEADER_MAX_RISE: f64 = 15.0;
/// The least a POINT leader led out through a view's top or bottom edge runs
/// sideways before its shoulder (sheet mm), so a feature right at the edge is
/// not given a near-vertical leg.
pub(crate) const POINT_LEADER_MIN_RUN: f64 = 6.0;
/// Two dimensions share a lane when their spans do not overlap by more than
/// this: the two links of a chain meet at one extension line.
pub(crate) const CHAIN_EPS: f64 = 1e-6;
/// Two extension lines on one side of a view closer than this (paper mm),
/// and not one shared line, read as one line: the quality check reports it
/// and the stack search staggers the second to the other side.
pub(crate) const EXT_LINES_APART_MM: f64 = 0.5;
/// Most lanes one side of a view is searched for room on: far beyond what a
/// sheet holds (the frame ends the search first); it bounds the search when
/// no frame is given.
pub(crate) const MAX_LANES: usize = 64;

/// Arrowhead specification: tip point and direction vector (unit, pointing
/// AWAY from the tip — i.e. the shaft direction, not the stab direction).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ArrowSpec {
    pub tip: [f64; 2],
    /// Unit vector from the tip toward the base of the arrowhead.
    pub dir: [f64; 2],
}

/// The fully-placed geometry of one dimension callout in sheet space.
///
/// Horizontal dimensions are stacked below the part; vertical to the left.
/// Angle / point callouts are leader-free (empty `line`/`ext`/`arrows`
/// encoded as `[[0.0; 2]; 2]` / `[[[0.0; 2]; 2]; 2]` / unit arrows at
/// `text_anchor`) — the renderer skips drawing lines/arrows when they are
/// degenerate (line start == end).
///
/// `text_anchor` matches the `x=` and `y=` attributes emitted by
/// `svg::dim_text` for BOTH horizontal (rot=0) and rotated (rot=-90)
/// variants, so the test needle `format!("x=\"{:.3}\" y=\"{:.3}\"", …)`
/// is always exact.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlacedDimension {
    /// The main dimension line segment: `[[x1,y1],[x2,y2]]`.
    pub line: [[f64; 2]; 2],
    /// Two extension line segments: `[[[x1,y1],[x2,y2]], [[x1,y1],[x2,y2]]]`.
    pub ext: [[[f64; 2]; 2]; 2],
    /// Two arrowhead specs (one per end of the dim line).
    pub arrows: [ArrowSpec; 2],
    /// Sheet-space anchor of the text label (matches `x=` / `y=` in SVG).
    pub text_anchor: [f64; 2],
    /// Rotation in degrees for the text (0 = horizontal, -90 = vertical).
    pub text_rot_deg: f64,
    /// The rendered string.
    pub label: String,
    /// The dimension's id ([`super::dimensioning::Dimension2d::id`]) — what an
    /// edit of this callout addresses (`data-dim-id` in the SVG).
    #[serde(default)]
    pub dim_id: String,
    /// Index into `drawing.views`.
    pub owner_view: usize,
    /// `label` with its two tolerance lines stacked (bilateral deviations,
    /// limits of size, a resolved ISO 286 class), when it has them. The SVG
    /// and PDF ink this form; `label` stays the one-line text the DXF inks
    /// and every collision box is measured from.
    #[serde(default)]
    pub stack: Option<super::dimension_edit::DimStack>,
    /// A basic (theoretically exact) dimension: the text is drawn in a box.
    #[serde(default)]
    pub boxed: bool,
    /// Where each extension line (`ext[0]`, `ext[1]`) is broken round
    /// another dimension's number it would otherwise cross (ISO 129-1: an
    /// extension line may be interrupted where it meets a dimension value).
    /// Each break is `[t0, t1]`, `0 < t0 < t1 < 1`, as fractions of the
    /// line from its start; the ink between is not drawn. Empty for a line
    /// drawn whole. Read through [`extension_line_pieces`] by the renderer
    /// and the quality check alike.
    #[serde(default)]
    pub ext_breaks: [Vec<[f64; 2]>; 2],
    /// The dimension line of an ANGULAR dimension (ISO 129-1): an arc about
    /// the angle's vertex, from one extension line to the other, its
    /// arrowheads (`arrows`) touching them. `None` for a straight dimension,
    /// a leader and a point callout; an angular dimension's `line` is
    /// degenerate at the vertex. `#[serde(default)]` keeps stored layouts
    /// parsing.
    #[serde(default)]
    pub arc: Option<DimArc>,
    /// An ORDINATE value (ISO 129-1): a location in a long ladder from one
    /// datum, written at the end of its extension line in the view's
    /// ordinate band -- no dimension line, no arrowheads. `ext[0]` runs from
    /// the part to the band's knee, `ext[1]` from the knee to the value (a
    /// point when the value was not moved off its feature, a slant -- the
    /// jog -- when it was); `line` is degenerate at the value's foot and the
    /// `arrows` are not inked. The datum's `0` is one more ordinate value,
    /// its id [`ORIGIN_SUFFIX`]-suffixed. `#[serde(default)]` keeps stored
    /// layouts parsing.
    #[serde(default)]
    pub ordinate: bool,
    /// An inspection dimension (ASME Y14.5): the text is drawn in an oval.
    /// `#[serde(default)]` keeps stored layouts parsing.
    #[serde(default)]
    pub inspection: bool,
    /// The lettering its number is drawn in: its sheet's
    /// ([`Lettering::for_sheet`]). Not part of the stored or sent layout: a
    /// layout is computed from its sheet, which says it.
    #[serde(skip)]
    pub lettering: Lettering,
}

/// Is this an ALIGNED dimension (ISO 129-1): a straight dimension whose line
/// runs along the measured direction, on neither of the sheet's axes
/// ([`super::dimensioning::draws_aligned`])? Not an ordinate value, an
/// angle's arc, a point callout or a leader (whose shoulder is level). The
/// one test every reader of a placed dimension uses.
pub(crate) fn is_aligned_placement(pd: &PlacedDimension) -> bool {
    let [[x0, y0], [x1, y1]] = pd.line;
    let (dx, dy) = ((x1 - x0).abs(), (y1 - y0).abs());
    !pd.ordinate && pd.arc.is_none() && dx > 1e-6 && dy > 1e-6
}

/// The id suffix of an ordinate band's `0` at its datum
/// ([`PlacedDimension::ordinate`]): `"{first member's id}-origin"`.
pub(crate) const ORIGIN_SUFFIX: &str = "-origin";
/// The id suffix of a leader callout's second text line.
pub(crate) const NOTE_SUFFIX: &str = "-note";

/// The id of the view dimension a placed callout belongs to: a leader's
/// second text line (`-note`) and an ordinate band's datum `0` (`-origin`)
/// belong to the dimension their id is formed from. Every reader that
/// matches placed callouts to a view's dimensions goes through this one
/// function.
pub(crate) fn base_dim_id(id: &str) -> &str {
    id.strip_suffix(NOTE_SUFFIX)
        .or_else(|| id.strip_suffix(ORIGIN_SUFFIX))
        .unwrap_or(id)
}

/// The arc of an angular dimension, in sheet space.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DimArc {
    /// The angle's vertex: the arc's centre.
    pub centre: [f64; 2],
    /// The arc's radius (sheet mm).
    pub radius: f64,
    /// The arc as inked, from the first extension line to the second:
    /// points on the circle, ends included.
    pub points: Vec<[f64; 2]>,
}

/// Radius of an angular dimension's arc on paper (mm): room for its number
/// and two arrowheads on a bevel only a few millimetres long.
pub(crate) const ANGLE_ARC_RADIUS_MM: f64 = 10.0;
/// Chords an angular dimension's arc is inked with.
const ANGLE_ARC_CHORDS: usize = 24;
/// The arc's radii tried in turn, as multiples of [`ANGLE_ARC_RADIUS_MM`].
const ANGLE_ARC_WIDER: [f64; 3] = [1.0, 1.8, 2.6];
/// How far (degrees) the angle a bevel's lines make on the sheet may differ
/// from the number it states before the arc is refused: the arc must show
/// the angle it is labelled with.
const ANGLE_ARC_AGREEMENT_DEG: f64 = 0.05;

// ── Hole-tag placement ────────────────────────────────────────────────────────

/// A placed hole-tag callout in sheet space.
///
/// The tag ("A1", "B2", …) is on its bore in the axial view, or out on a
/// leader from the bore's edge where the paper on it is taken
/// ([`place_hole_tags`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlacedHoleTag {
    /// Sheet-space centre of the tag label.
    pub text_anchor: [f64; 2],
    /// The tag string, e.g. "A1".
    pub tag: String,
    /// Index into `drawing.views` of the axial view.
    pub owner_view: usize,
    /// The leader from the bore's edge to the tag's edge (sheet mm), when
    /// the tag is drawn away from its bore.
    #[serde(default)]
    pub leader: Option<[[f64; 2]; 2]>,
}

// ── Sheet layout ───────────────────────────────────────────────────────────────

/// Complete layout model for one drawing: the sheet rect and every ink item.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetLayout {
    /// Sheet bounding box (always `0,0,w,h`).
    pub sheet: Rect2,
    pub items: Vec<SheetItem>,
    /// Every placed dimension callout (geometry + text anchor).
    /// The renderer inks these directly; the verifier checks text bboxes
    /// derived from `text_anchor` — one model, no re-computation.
    pub dimensions: Vec<PlacedDimension>,
    /// Placed hole-tag callouts in the axial view (if a hole table exists).
    pub hole_tags: Vec<PlacedHoleTag>,
    /// The leader of each feature control frame that has one: the one place
    /// the SVG, the DXF and the space map's `LEADER-ANGLE` rule read it from.
    #[serde(default)]
    pub gdt_leaders: Vec<GdtLeader>,
}

/// A feature control frame's leader as inked: from the middle of the frame's
/// side that faces its target to the target on the feature.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GdtLeader {
    /// Index into `drawing.fcf_blocks` (and the n-th `FcfBlock` item).
    pub fcf: usize,
    /// Index into `drawing.views`.
    pub owner_view: usize,
    /// The frame end of the leader.
    pub from: [f64; 2],
    /// The feature end.
    pub to: [f64; 2],
}

impl GdtLeader {
    /// The leader as one segment.
    pub fn segment(&self) -> [[f64; 2]; 2] {
        [self.from, self.to]
    }
}

/// Shortest leader inked (mm): a frame sitting on its target needs none.
pub(crate) const GDT_LEADER_MIN_MM: f64 = 1.0;

/// Where a frame's leader leaves it: the middle of the frame side that faces
/// `to` -- the bottom when the target is below the frame, the top when above,
/// else the near end. A leader from the bottom of a frame to a target above
/// it was drawn straight back through the frame.
pub(crate) fn gdt_leader_origin(frame: &Rect2, to: [f64; 2]) -> [f64; 2] {
    let cx = 0.5 * (frame.x0 + frame.x1);
    let cy = 0.5 * (frame.y0 + frame.y1);
    if to[1] >= frame.y1 {
        [cx, frame.y1]
    } else if to[1] <= frame.y0 {
        [cx, frame.y0]
    } else if to[0] < frame.x0 {
        [frame.x0, cy]
    } else {
        [frame.x1, cy]
    }
}

/// Height of a datum feature symbol's filled triangle below its letter box
/// (mm): the apex is where the symbol touches what it stands on. The SVG
/// inks it at exactly this height. `box_half` is half the letter box's side.
pub(crate) fn datum_triangle_height(box_half: f64) -> f64 {
    box_half * 0.85
}

/// Where a datum feature symbol touches what it stands on: the apex of its
/// triangle, below the centre of its letter box.
pub(crate) fn datum_tip(symbol_box: &Rect2) -> [f64; 2] {
    [
        0.5 * (symbol_box.x0 + symbol_box.x1),
        symbol_box.y1 + datum_triangle_height(0.5 * symbol_box.height()),
    ]
}

/// The feature control frame a datum symbol is HOSTED on: the first frame
/// of the same feature in the same view (ISO 5459 lets a datum feature
/// indicator stand on its feature's frame). A datum symbol with a host
/// travels with it; one without stands on the feature itself.
pub(crate) fn datum_host(drawing: &Drawing, datum: usize) -> Option<usize> {
    let sym = drawing.datum_symbols.get(datum)?;
    let pid = sym.feature_pid.as_deref()?;
    drawing
        .fcf_blocks
        .iter()
        .position(|f| f.owner_view == sym.owner_view && f.feature_pid.as_deref() == Some(pid))
}

/// The letter box of a datum symbol standing on a frame at `frame`: above
/// its left end, the triangle's apex on the frame's top edge.
pub(crate) fn hosted_datum_box(frame: &Rect2, letters: Lettering) -> Rect2 {
    let half = letters.gdt_box_half;
    let cx = frame.x0 + half;
    let cy = frame.y0 - datum_triangle_height(half) - half;
    Rect2 {
        x0: cx - half,
        y0: cy - half,
        x1: cx + half,
        y1: cy + half,
    }
}

/// The views' own line work on the sheet, mm: what a frame or a datum
/// symbol stands on or keeps off, and what a leader must not run across.
pub(crate) struct ViewInk {
    /// Edge segments (hidden ones when the view shows them), centre lines and
    /// the cutting-plane line, each with its view's index.
    pub segments: Vec<(usize, [[f64; 2]; 2])>,
    /// True circles: holes, bores, outlines (`centre, radius, view`).
    pub outlines: Vec<([f64; 2], f64, usize)>,
    /// Pitch circles (centre lines).
    pub pitch_circles: Vec<([f64; 2], f64)>,
    /// The boxes of shaded pictorials (their image is ink everywhere).
    pub pictorials: Vec<Rect2>,
}

/// The line work of every view of `drawing`, in sheet mm.
pub(crate) fn view_ink(drawing: &Drawing, layout: &SheetLayout) -> ViewInk {
    let sheet_h = drawing.sheet().height();
    let mut ink = ViewInk {
        segments: Vec::new(),
        outlines: Vec::new(),
        pitch_circles: Vec::new(),
        pictorials: Vec::new(),
    };
    for (vi, v) in drawing.views.iter().enumerate() {
        if v.shaded_raster.is_some() {
            if let Some(g) = layout
                .items
                .iter()
                .find(|it| it.kind == SheetItemKind::ViewGeometry && it.owner_view == Some(vi))
            {
                ink.pictorials.push(g.bbox);
            }
            continue;
        }
        let at = |p: [f64; 2]| dim_to_sheet(v, sheet_h, p);
        let hidden: &[super::types::Polyline2d] = if v.show_hidden {
            &v.hidden_polylines
        } else {
            &[]
        };
        for pl in v.polylines.iter().chain(hidden.iter()) {
            for w in pl.points.windows(2) {
                ink.segments.push((vi, [at(w[0]), at(w[1])]));
            }
        }
        for c in &v.centerlines {
            for s in &c.segments {
                if c.kind == "pitch_circle" {
                    ink.pitch_circles.push((at([s[0], s[1]]), s[2] * v.scale));
                } else {
                    ink.segments
                        .push((vi, [at([s[0], s[1]]), at([s[2], s[3]])]));
                }
            }
        }
        for line in v.thread_lines() {
            match line.shape {
                ThreadShape::Path(points) => {
                    for w in points.windows(2) {
                        ink.segments.push((vi, [at(w[0]), at(w[1])]));
                    }
                }
                ThreadShape::Arc { centre, radius, .. } => {
                    ink.outlines.push((at(centre), radius * v.scale, vi));
                }
            }
        }
        let hidden_circles: &[super::types::ProjectedCircle] = if v.show_hidden {
            &v.hidden_circles
        } else {
            &[]
        };
        for c in v.circles.iter().chain(hidden_circles.iter()) {
            ink.outlines.push((at([c.cx, c.cy]), c.r * v.scale, vi));
        }
        for cpl in drawing
            .sections
            .iter()
            .filter_map(|s| s.line.as_ref())
            .filter(|c| c.ax_view_idx == vi)
        {
            for w in cpl.path().windows(2) {
                ink.segments.push((vi, [at(w[0]), at(w[1])]));
            }
        }
        for a in drawing.view_arrows.iter().filter(|a| a.on_view_idx == vi) {
            let h = drawing.sheet().height();
            ink.segments.push((vi, view_arrow_on_sheet(v, h, a)));
        }
    }
    ink
}

/// Whether segment `s` runs ACROSS the circle `(c, r)`: in through its
/// outline and out again, both crossings inside the segment. A leader that
/// enters a circle to reach a target inside it, or ends on its outline,
/// crosses it once and does not run across it.
pub(crate) fn segment_runs_across_circle(s: &[[f64; 2]; 2], c: [f64; 2], r: f64) -> bool {
    let (dx, dy) = (s[1][0] - s[0][0], s[1][1] - s[0][1]);
    let (fx, fy) = (s[0][0] - c[0], s[0][1] - c[1]);
    let a = dx * dx + dy * dy;
    if a <= 1e-18 {
        return false;
    }
    let b = 2.0 * (fx * dx + fy * dy);
    let k = fx * fx + fy * fy - r * r;
    let disc = b * b - 4.0 * a * k;
    if disc <= 0.0 {
        return false;
    }
    let root = disc.sqrt();
    let (t0, t1) = ((-b - root) / (2.0 * a), (-b + root) / (2.0 * a));
    // A crossing at an end (a leader ending on the outline) is not one; the
    // two must also be apart (a tangent graze is not a crossing).
    let eps = 1e-4;
    t0 > eps && t1 < 1.0 - eps && (t1 - t0) * a.sqrt() > 0.05
}

/// The leaders of the frames `items` places (in `drawing.fcf_blocks` order,
/// the n-th `FcfBlock` item being `fcf_blocks[n]`), each to its placed
/// target ([`super::types::GdtPlacement::leader_to`]) or its own.
pub(crate) fn gdt_leaders_of(drawing: &Drawing, items: &[SheetItem]) -> Vec<GdtLeader> {
    let frames = items.iter().filter(|it| it.kind == SheetItemKind::FcfBlock);
    drawing
        .fcf_blocks
        .iter()
        .zip(frames)
        .enumerate()
        .filter_map(|(n, (fcf, item))| {
            let placed = fcf
                .placement_key()
                .and_then(|k| drawing.gdt_placements.get(&k))
                .and_then(|p| p.leader_to);
            let to = placed.or(fcf.leader_to)?;
            let from = gdt_leader_origin(&item.bbox, to);
            ((to[0] - from[0]).hypot(to[1] - from[1]) > GDT_LEADER_MIN_MM).then_some(GdtLeader {
                fcf: n,
                owner_view: fcf.owner_view,
                from,
                to,
            })
        })
        .collect()
}

// ── view_geometry_rect (canonical, single implementation) ──────────────────────

/// Bounding rectangle (sheet coords) of a view's drawn edges — visible +
/// hidden polylines, falling back to the stored `extent` corners when a
/// view has no polylines yet.
///
/// This is the single canonical implementation used by both `compute_layout`
/// and `place_dimensions`. The earlier `view_sheet_bbox_arr` helper
/// (which duplicated this logic returning `[f64;4]` instead of `Rect2`) has
/// been removed; callers that need the array form destructure `Rect2` directly.
/// Clearance (mm) kept around a placed view: room for its own dimensions
/// and label, which are laid out after it is placed.
const VIEW_PLACEMENT_CLEARANCE_MM: f64 = 14.0;
/// Step (mm) of the candidate grid a free view position is searched on.
const VIEW_PLACEMENT_STEP_MM: f64 = 2.5;

/// Clearance (mm) between a placed view and a line of the sheet's dimensions:
/// its title is printed in this strip.
const VIEW_LINE_CLEARANCE_MM: f64 = 7.0;

/// Paper a new view may not take: all that is laid out on the sheet, with the
/// lines of its dimensions, tags and cutting planes. Only the numbers counted
/// once, and a detail was put on the line of a height: the height then had no
/// place left and was gone from the sheet (part 080).
struct TakenPaper {
    boxes: Vec<Rect2>,
    lines: Vec<[[f64; 2]; 2]>,
}

impl TakenPaper {
    fn of(drawing: &Drawing) -> Self {
        let sheet_h = drawing.sheet().height();
        let layout = compute_layout(drawing);
        let leaders = layout.hole_tags.iter().filter_map(|t| t.leader);
        let frames = layout.gdt_leaders.iter().map(|l| [l.from, l.to]);
        let lines = layout
            .dimensions
            .iter()
            .flat_map(placed_line_segments)
            .chain(leaders)
            .chain(frames)
            .collect();
        let boxes = layout
            .items
            .into_iter()
            .filter(|i| i.kind != SheetItemKind::ZoneRef)
            .map(|i| i.bbox)
            .chain(cutting_line_ends(drawing, None, sheet_h))
            .collect();
        Self { boxes, lines }
    }

    /// Whether a view whose geometry fills `r` fits there.
    fn leaves(&self, r: &Rect2) -> bool {
        let grown = |by: f64| Rect2 {
            x0: r.x0 - by,
            y0: r.y0 - by,
            x1: r.x1 + by,
            y1: r.y1 + by,
        };
        let (padded, strip) = (
            grown(VIEW_PLACEMENT_CLEARANCE_MM),
            grown(VIEW_LINE_CLEARANCE_MM),
        );
        !self.boxes.iter().any(|o| padded.intersects(o, 0.0))
            && !self.lines.iter().any(|l| segment_crosses_rect(l, &strip))
    }
}

/// Where `view` can go on `drawing`'s sheet: the `position_mm` that puts its
/// geometry inside the frame, clear (by [`VIEW_PLACEMENT_CLEARANCE_MM`]) of
/// every view, label, dimension, table, note and the title block already
/// laid out -- the free spot closest to view `near` (an index into
/// `drawing.views`), else to the sheet centre. `None` when no spot on the
/// sheet can hold it: the caller says so; a view is never placed on top of
/// another.
pub fn free_view_position(
    drawing: &Drawing,
    view: &ProjectedView,
    near: Option<usize>,
) -> Option<[f64; 2]> {
    let sheet_h = drawing.sheet().height();
    let frame = super::svg::frame_rect(&drawing.sheet());
    let target = near
        .and_then(|i| drawing.views.get(i))
        .and_then(|v| view_geometry_rect(v, sheet_h))
        .map(|r| [0.5 * (r.x0 + r.x1), 0.5 * (r.y0 + r.y1)])
        .unwrap_or([0.5 * (frame.x0 + frame.x1), 0.5 * (frame.y0 + frame.y1)]);
    free_view_position_near(drawing, view, target)
}

/// [`free_view_position`] aimed at a sheet point (y-down mm) instead of a view.
fn free_view_position_near(
    drawing: &Drawing,
    view: &ProjectedView,
    target: [f64; 2],
) -> Option<[f64; 2]> {
    let sheet_h = drawing.sheet().height();
    let mut probe = view.clone();
    probe.position_mm = [0.0, 0.0];
    let base = view_geometry_rect(&probe, sheet_h)?;
    let frame = super::svg::frame_rect(&drawing.sheet());
    let taken = TakenPaper::of(drawing);

    let (w, h) = (base.width(), base.height());
    let mut best: Option<([f64; 2], f64)> = None;
    let mut x0 = frame.x0 + 2.0;
    while x0 + w <= frame.x1 - 2.0 {
        let mut y0 = frame.y0 + 2.0;
        while y0 + h <= frame.y1 - 2.0 {
            let cand = Rect2 {
                x0,
                y0,
                x1: x0 + w,
                y1: y0 + h,
            };
            if taken.leaves(&cand) {
                let c = [0.5 * (cand.x0 + cand.x1), 0.5 * (cand.y0 + cand.y1)];
                let d = (c[0] - target[0]).hypot(c[1] - target[1]);
                if best.map_or(true, |(_, bd)| d < bd) {
                    // position: shift from the base footprint to `cand`.
                    best = Some(([x0 - base.x0, base.y0 - y0], d));
                }
            }
            y0 += VIEW_PLACEMENT_STEP_MM;
        }
        x0 += VIEW_PLACEMENT_STEP_MM;
    }
    best.map(|(p, _)| p)
}

/// Where a rescaled view goes, and how it got there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RescalePlacement {
    /// The view's new `position_mm`.
    pub position: [f64; 2],
    /// `false` when the view kept its centre; `true` when it had to move.
    pub moved: bool,
    /// When it moved: `true` if it stayed on its projection line with FRONT.
    pub aligned: bool,
}

/// Where view `index` goes when its scale becomes `scale`: at its current
/// centre when the new footprint is clear there (by
/// [`VIEW_PLACEMENT_CLEARANCE_MM`], inside the frame); otherwise on its
/// projection line with FRONT (an orthographic child view), else the free
/// spot nearest its old centre. `None` when nothing on the sheet holds it at
/// that scale: the caller refuses -- a view is never put on top of another.
pub fn rescaled_view_position(
    drawing: &Drawing,
    index: usize,
    scale: f64,
) -> Option<RescalePlacement> {
    let sheet_h = drawing.sheet().height();
    let old = view_geometry_rect(drawing.views.get(index)?, sheet_h)?;
    let mut view = drawing.views[index].clone();
    view.scale = scale;
    view.position_mm = [0.0, 0.0];
    let base = view_geometry_rect(&view, sheet_h)?;
    // Everything else on the sheet: the view's own label and dimensions are
    // laid out with it and so are not obstacles to it.
    let mut rest = drawing.clone();
    rest.views.remove(index);

    // Keep the centre. A position (px, py) moves the footprint by (+px, -py)
    // in sheet (y-down) coordinates.
    let old_c = [0.5 * (old.x0 + old.x1), 0.5 * (old.y0 + old.y1)];
    let base_c = [0.5 * (base.x0 + base.x1), 0.5 * (base.y0 + base.y1)];
    let keep = [old_c[0] - base_c[0], base_c[1] - old_c[1]];
    let kept = Rect2 {
        x0: base.x0 + keep[0],
        y0: base.y0 - keep[1],
        x1: base.x1 + keep[0],
        y1: base.y1 - keep[1],
    };
    if spot_is_clear(&rest, &kept) {
        return Some(RescalePlacement {
            position: keep,
            moved: false,
            aligned: true,
        });
    }
    let front = rest
        .views
        .iter()
        .position(|v| matches!(v.projection, super::types::ProjectionType::Front));
    if let (Some(side), Some(parent)) = (
        ViewSide::for_projection(view.projection, drawing.projection),
        front,
    ) {
        if let Some(p) = aligned_view_position(&rest, &view, parent, side) {
            return Some(RescalePlacement {
                position: p,
                moved: true,
                aligned: true,
            });
        }
    }
    free_view_position_near(&rest, &view, old_c).map(|p| RescalePlacement {
        position: p,
        moved: true,
        aligned: false,
    })
}

/// True when `r` (sheet mm, y-down) sits inside the frame and clear, by
/// [`VIEW_PLACEMENT_CLEARANCE_MM`], of everything laid out on `drawing`.
fn spot_is_clear(drawing: &Drawing, r: &Rect2) -> bool {
    let frame = super::svg::frame_rect(&drawing.sheet());
    if r.x0 < frame.x0 + 2.0
        || r.x1 > frame.x1 - 2.0
        || r.y0 < frame.y0 + 2.0
        || r.y1 > frame.y1 - 2.0
    {
        return false;
    }
    TakenPaper::of(drawing).leaves(r)
}

/// Which side of its parent view a projected view belongs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewSide {
    Left,
    Right,
    Above,
    Below,
}

impl ViewSide {
    /// Where a view of `kind` goes relative to FRONT under `angle`: third
    /// angle draws a view on the side it is seen from (LEFT to the left, TOP
    /// above); first angle on the opposite side. `None` for views with no
    /// orthographic place (front, isometric, custom).
    pub fn for_projection(
        kind: super::types::ProjectionType,
        angle: super::types::ProjectionAngle,
    ) -> Option<Self> {
        use super::types::{ProjectionAngle as A, ProjectionType as P};
        let third = match kind {
            P::Left => ViewSide::Left,
            P::Right => ViewSide::Right,
            P::Top => ViewSide::Above,
            P::Bottom => ViewSide::Below,
            _ => return None,
        };
        Some(match angle {
            A::Third => third,
            A::First => match third {
                ViewSide::Left => ViewSide::Right,
                ViewSide::Right => ViewSide::Left,
                ViewSide::Above => ViewSide::Below,
                ViewSide::Below => ViewSide::Above,
            },
        })
    }
}

/// The `position_mm` that puts `view` on the `side` of view `parent`,
/// ALIGNED with it (same row for left/right, same column for above/below)
/// as orthographic projection requires, in the nearest free spot along that
/// line -- clear of everything laid out, inside the frame. `None` when that
/// line has no room; the caller then falls back to [`free_view_position`]
/// and says so.
pub fn aligned_view_position(
    drawing: &Drawing,
    view: &ProjectedView,
    parent: usize,
    side: ViewSide,
) -> Option<[f64; 2]> {
    let sheet_h = drawing.sheet().height();
    let mut probe = view.clone();
    probe.position_mm = [0.0, 0.0];
    let base = view_geometry_rect(&probe, sheet_h)?;
    let anchor = view_geometry_rect(drawing.views.get(parent)?, sheet_h)?;
    let frame = super::svg::frame_rect(&drawing.sheet());
    let pad = VIEW_PLACEMENT_CLEARANCE_MM;
    let taken = TakenPaper::of(drawing);
    let (w, h) = (base.width(), base.height());
    let (acx, acy) = (0.5 * (anchor.x0 + anchor.x1), 0.5 * (anchor.y0 + anchor.y1));
    let free = |x0: f64, y0: f64| -> bool {
        let r = Rect2 {
            x0,
            y0,
            x1: x0 + w,
            y1: y0 + h,
        };
        r.x0 >= frame.x0 + 2.0
            && r.x1 <= frame.x1 - 2.0
            && r.y0 >= frame.y0 + 2.0
            && r.y1 <= frame.y1 - 2.0
            && taken.leaves(&r)
    };
    // Walk outward from the parent along the alignment line.
    let mut k = 0usize;
    loop {
        let step = k as f64 * VIEW_PLACEMENT_STEP_MM;
        let (x0, y0) = match side {
            ViewSide::Left => (anchor.x0 - pad - w - step, acy - 0.5 * h),
            ViewSide::Right => (anchor.x1 + pad + step, acy - 0.5 * h),
            ViewSide::Above => (acx - 0.5 * w, anchor.y0 - pad - h - step),
            ViewSide::Below => (acx - 0.5 * w, anchor.y1 + pad + step),
        };
        if x0 < frame.x0 || x0 + w > frame.x1 || y0 < frame.y0 || y0 + h > frame.y1 {
            return None;
        }
        if free(x0, y0) {
            return Some([x0 - base.x0, base.y0 - y0]);
        }
        k += 1;
    }
}

/// The title block's rect (sheet mm, y-down): bottom-right of the frame,
/// where `svg::render_title_block` draws it.
fn title_block_rect(sheet: &super::types::Sheet) -> Rect2 {
    let (ml, mr, mt, mb) = frame_margins();
    let (tb_w, tb_h) = title_block_size(&sheet.size);
    let frame_w = (sheet.width() - ml - mr).max(0.0);
    let frame_h = (sheet.height() - mt - mb).max(0.0);
    let x0 = ml + frame_w - tb_w;
    let y0 = mt + frame_h - tb_h;
    Rect2 {
        x0,
        y0,
        x1: x0 + tb_w,
        y1: y0 + tb_h,
    }
}

/// The view every orthographic view is projected from: the first FRONT.
fn parent_front(drawing: &Drawing) -> Option<usize> {
    drawing
        .views
        .iter()
        .position(|v| matches!(v.projection, super::types::ProjectionType::Front))
}

/// Whether view `index` is on its projection line with FRONT, MEASURED on the
/// sheet as `verify_drawing` measures it (geometry centres, within the
/// sheet check's tolerance). For a TOP/BOTTOM/LEFT/RIGHT view: is it on its
/// line. For FRONT: are all the views projected from it on theirs. `None`
/// when there is no line to be on (an isometric or custom view, no FRONT on
/// the sheet, FRONT with no projected views, or a view with no geometry).
pub fn view_alignment(drawing: &Drawing, index: usize) -> Option<bool> {
    let parent = parent_front(drawing)?;
    let sheet_h = drawing.sheet().height();
    let front = view_geometry_rect(drawing.views.get(parent)?, sheet_h)?;
    let offset = |v: &ProjectedView| -> Option<f64> {
        let r = view_geometry_rect(v, sheet_h)?;
        super::verify::projection_line_offset(&v.projection, &front, &r)
    };
    if index == parent {
        let offsets: Vec<Option<f64>> = drawing
            .views
            .iter()
            .filter(|v| ViewSide::for_projection(v.projection, drawing.projection).is_some())
            .map(offset)
            .collect();
        if offsets.is_empty() {
            return None;
        }
        return Some(
            offsets
                .iter()
                .all(|o| o.is_some_and(super::verify::on_projection_line)),
        );
    }
    offset(drawing.views.get(index)?).map(super::verify::on_projection_line)
}

/// Resolve a drag of view `index` to `requested` (`position_mm`) the way
/// established CAD does, returning where every moved view goes (the dragged
/// view first). Nothing is checked for room here --
/// [`check_moved_views`] does that over the whole move.
///
/// - A TOP/BOTTOM/LEFT/RIGHT view on its projection line with FRONT stays on
///   it: TOP and BOTTOM keep FRONT's column and move only up and down, LEFT
///   and RIGHT keep its row and move only sideways -- the off-axis part of
///   the drag is ignored, not refused. It may not cross to FRONT's other
///   side: the projection convention puts it on one side only, and on the
///   other it reads as the opposite view ([`ViewEditError::WrongSide`]).
/// - FRONT carries every view on its projection lines by the same amount, so
///   they stay on them: one move, one undo step.
/// - Any other view -- an isometric, a custom view, a projected view already
///   off its line (a rescale with no room on the line put it there and said
///   so) -- goes where it is dropped.
pub(crate) fn resolve_view_drag(
    drawing: &Drawing,
    index: usize,
    requested: [f64; 2],
) -> Result<Vec<super::types::ViewMove>, super::types::ViewEditError> {
    use super::types::{ProjectionAngle, ViewEditError, ViewMove};
    let view = drawing.views.get(index).ok_or(ViewEditError::BadPosition)?;
    let own = |p: [f64; 2]| ViewMove {
        view_id: view.id.0,
        position_mm: p,
    };
    let Some(parent) = parent_front(drawing) else {
        return Ok(vec![own(requested)]);
    };
    let sheet_h = drawing.sheet().height();

    if index == parent {
        let delta = [
            requested[0] - view.position_mm[0],
            requested[1] - view.position_mm[1],
        ];
        let mut moves = vec![own(requested)];
        for (j, v) in drawing.views.iter().enumerate() {
            if j != parent
                && ViewSide::for_projection(v.projection, drawing.projection).is_some()
                && view_alignment(drawing, j) == Some(true)
            {
                moves.push(ViewMove {
                    view_id: v.id.0,
                    position_mm: [v.position_mm[0] + delta[0], v.position_mm[1] + delta[1]],
                });
            }
        }
        return Ok(moves);
    }

    let Some(side) = ViewSide::for_projection(view.projection, drawing.projection) else {
        return Ok(vec![own(requested)]);
    };
    if view_alignment(drawing, index) != Some(true) {
        return Ok(vec![own(requested)]);
    }
    let front_view = &drawing.views[parent];
    let (Some(front), Some(_)) = (
        view_geometry_rect(front_view, sheet_h),
        view_geometry_rect(view, sheet_h),
    ) else {
        return Ok(vec![own(requested)]);
    };
    let mut probe = view.clone();
    probe.position_mm = requested;
    let Some(at) = view_geometry_rect(&probe, sheet_h) else {
        return Ok(vec![own(requested)]);
    };
    let (fcx, fcy) = (0.5 * (front.x0 + front.x1), 0.5 * (front.y0 + front.y1));
    let (cx, cy) = (0.5 * (at.x0 + at.x1), 0.5 * (at.y0 + at.y1));
    // `position_mm` y runs UP the sheet; the sheet's y runs down.
    let (resolved, centre) = match side {
        ViewSide::Above | ViewSide::Below => ([requested[0] + (fcx - cx), requested[1]], [fcx, cy]),
        ViewSide::Left | ViewSide::Right => ([requested[0], requested[1] - (fcy - cy)], [cx, fcy]),
    };
    let on_its_side = match side {
        ViewSide::Above => centre[1] < fcy,
        ViewSide::Below => centre[1] > fcy,
        ViewSide::Left => centre[0] < fcx,
        ViewSide::Right => centre[0] > fcx,
    };
    if !on_its_side {
        return Err(ViewEditError::WrongSide {
            view: view.name.clone(),
            parent: front_view.name.clone(),
            side: match side {
                ViewSide::Above => "above",
                ViewSide::Below => "below",
                ViewSide::Left => "left of",
                ViewSide::Right => "right of",
            },
            angle: match drawing.projection {
                ProjectionAngle::Third => "third",
                ProjectionAngle::First => "first",
            },
        });
    }
    Ok(vec![own(resolved)])
}

/// Refuse unless every view in `moved` (indices into `drawing.views`, already
/// at their new places) sits, with its dimensions, inside the frame, clear of
/// the title block and clear of every view NOT in `moved` -- the footprint
/// and slack `verify_drawing` certifies the sheet with, so a move is refused
/// exactly when it would make the sheet's own check report an overlap.
/// Views in `moved` are not checked against each other: they moved together
/// by one translation (FRONT and the views it carries) and kept their
/// spacing. A view with no geometry has no footprint and is never in the way.
pub(crate) fn check_moved_views(
    drawing: &Drawing,
    moved: &[usize],
) -> Result<(), super::types::ViewEditError> {
    use super::types::ViewEditError;
    use super::verify::{rect_contains, view_footprint, SLACK_MM};
    let sheet_h = drawing.sheet().height();
    let frame = super::verify::frame_rect(&drawing.sheet());
    let title_block = title_block_rect(&drawing.sheet());
    let footprint = |i: usize| -> Option<Rect2> {
        let v = drawing.views.get(i)?;
        view_geometry_rect(v, sheet_h).map(|g| view_footprint(v, g, drawing.lettering()))
    };
    for &i in moved {
        let Some(fp) = footprint(i) else { continue };
        let name = drawing.views[i].name.clone();
        if !rect_contains(&frame, &fp, SLACK_MM) {
            return Err(ViewEditError::OffSheet { view: name });
        }
        if fp.intersects(&title_block, SLACK_MM) {
            return Err(ViewEditError::OverlapsTitleBlock { view: name });
        }
        for j in (0..drawing.views.len()).filter(|j| !moved.contains(j)) {
            if footprint(j).is_some_and(|o| fp.intersects(&o, SLACK_MM)) {
                return Err(ViewEditError::Overlaps {
                    view: name,
                    other: drawing.views[j].name.clone(),
                });
            }
        }
    }
    Ok(())
}

pub fn view_geometry_rect(view: &ProjectedView, sheet_h: f64) -> Option<Rect2> {
    let mut x0 = f64::INFINITY;
    let mut y0 = f64::INFINITY;
    let mut x1 = f64::NEG_INFINITY;
    let mut y1 = f64::NEG_INFINITY;
    let mut any = false;

    let mut fold = |p: [f64; 2]| {
        let sx = view.position_mm[0] + p[0] * view.scale;
        let sy = (sheet_h - view.position_mm[1]) - p[1] * view.scale;
        x0 = x0.min(sx);
        x1 = x1.max(sx);
        y0 = y0.min(sy);
        y1 = y1.max(sy);
    };

    for pl in view.polylines.iter().chain(view.hidden_polylines.iter()) {
        for &p in &pl.points {
            fold(p);
            any = true;
        }
    }
    // Analytic circles/ellipses (Fix 2,
    // `.superpowers/sdd/2026-08-16-exact-curves/brief.md`) carry geometry
    // that used to live in `polylines` before a rim was recognised as an
    // exact conic — this rect must still cover it. Missing it here starves
    // every consumer of this "canonical" rect: the isometric cell's shaded
    // raster is placed and SCALED from it (`svg::view_geometry_rect` inflated
    // by `1/RASTER_FILL_FACTOR`), so a view whose only large features are
    // circles/ellipses (a bore, a bolt circle, viewed obliquely) rendered a
    // raster far smaller than the true part while the analytic ellipse — laid
    // out independently, correctly, at true size — read as oversized against
    // it. Same principle for `view.circles`, which predates Fix 2: a view
    // with a raster AND a dominant true circle had this exact latent gap
    // already, just never visible because no such view existed before the
    // isometric started carrying analytic conics.
    for c in view.circles.iter().chain(view.hidden_circles.iter()) {
        fold([c.cx - c.r, c.cy - c.r]);
        fold([c.cx + c.r, c.cy + c.r]);
        any = true;
    }
    for e in view.ellipses.iter().chain(view.hidden_ellipses.iter()) {
        // Axis-aligned bounding box of a rotated ellipse: for
        // p(t) = rotate(rx cos t, ry sin t, by rotation), the extremal x/y
        // are the amplitudes of the resulting A cos t + B sin t combinations.
        let (sin_r, cos_r) = e.rotation.sin_cos();
        let half_w = ((e.rx * cos_r).powi(2) + (e.ry * sin_r).powi(2)).sqrt();
        let half_h = ((e.rx * sin_r).powi(2) + (e.ry * cos_r).powi(2)).sqrt();
        fold([e.cx - half_w, e.cy - half_h]);
        fold([e.cx + half_w, e.cy + half_h]);
        any = true;
    }
    if !any && !view.extent.is_empty() {
        fold([view.extent.min_x, view.extent.min_y]);
        fold([view.extent.max_x, view.extent.max_y]);
        any = true;
    }
    if any && x1 > x0 && y1 > y0 {
        Some(Rect2 { x0, y0, x1, y1 })
    } else {
        None
    }
}

/// The straight centre lines of a view on the sheet, each as the rect it
/// covers with 0.3 mm round it.
fn centre_line_rects(v: &ProjectedView, sheet_h: f64) -> impl Iterator<Item = Rect2> + '_ {
    v.centerlines
        .iter()
        .filter(|c| c.kind != "pitch_circle")
        .flat_map(|c| c.segments.iter())
        .map(move |s| {
            let p = dim_to_sheet(v, sheet_h, [s[0], s[1]]);
            let q = dim_to_sheet(v, sheet_h, [s[2], s[3]]);
            Rect2 {
                x0: p[0].min(q[0]) - 0.3,
                y0: p[1].min(q[1]) - 0.3,
                x1: p[0].max(q[0]) + 0.3,
                y1: p[1].max(q[1]) + 0.3,
            }
        })
}

// ── place_view_labels ─────────────────────────────────────────────────────────

/// Place view labels in sheet space with deterministic collision fallback.
///
/// Placement rules (in order):
/// 1. 2 mm ABOVE the view's own geometry rect, left-aligned (top-left slot).
/// 2. The same, but above the ends of the view's centre lines, which stand out
///    past its outline (raised slot).
/// 3. 2 mm above the rect again, just past a centre line that crosses there,
///    the leftmost first (beside-the-line slots): no more paper is taken.
/// 4. 2 mm above the rect, horizontally centred (top-centre slot).
/// 5. 2 mm BELOW the geometry rect, left-aligned (bottom-left slot).
/// 6. 2 mm to the RIGHT of the rect's top-right corner (right-of-top slot).
/// 7. If every slot collides with already-placed items, choose the slot
///    with the least total overlap area (least-overlap fallback). The
///    verifier will flag the residual collision via `ViewLabelCollision`.
///
/// Views are processed in index order so the output is deterministic.
/// Collision is checked against every already-placed label AND every
/// `ViewGeometry` item AND the title block AND every view's centre lines AND
/// the ends of every cutting line, with
/// `LABEL_TOL` tolerance; a slot outside the frame is not taken.
pub fn place_view_labels(drawing: &Drawing, placed: &[SheetItem]) -> Vec<SheetItem> {
    let h = drawing.sheet().height();
    let letters = drawing.lettering();
    let frame = super::svg::frame_rect(&drawing.sheet());
    let mut result: Vec<SheetItem> = Vec::new();
    let centre_lines: Vec<Rect2> = drawing
        .views
        .iter()
        .flat_map(|v| centre_line_rects(v, h))
        .chain(cutting_line_ends(drawing, None, h))
        .collect();

    for (idx, view) in drawing.views.iter().enumerate() {
        let label_text = format!("{} ({})", view.name, format_scale(view.scale));
        let font = letters.text;

        let gr = view_geometry_rect(view, h);

        // Generate the candidate label positions from the view's own rect.
        // When the view has no computable geometry rect (degenerate / empty), fall
        // back to the view's declared position_mm as the anchor.
        let candidates: Vec<(f64, f64)> = match gr {
            Some(r) => {
                let text_w = label_text.chars().count() as f64 * GLYPH_ADVANCE_EM * font;
                let above_y = r.y0 - LABEL_GAP;
                let below_y = r.y1 + LABEL_GAP + font;
                let centre_x = (r.x0 + r.x1) * 0.5 - text_w * 0.5;
                let right_x = r.x1 + LABEL_GAP;
                let ink_top = centre_line_rects(view, h).fold(r.y0, |y, c| y.min(c.y0));
                let row = text_bbox(&label_text, font, r.x0, above_y);
                let mut beside: Vec<f64> = centre_lines
                    .iter()
                    .filter(|c| c.y0 < row.y1 && c.y1 > row.y0 && c.x0 > r.x0 && c.x1 < r.x1)
                    .map(|c| c.x1 + 0.5 * LABEL_GAP)
                    .collect();
                beside.sort_by(f64::total_cmp);
                let mut slots = vec![(r.x0, above_y), (r.x0, ink_top - LABEL_GAP)];
                slots.extend(beside.into_iter().map(|x| (x, above_y)));
                slots.extend([
                    (centre_x, above_y),
                    (r.x0, below_y),
                    (right_x, r.y0 - LABEL_GAP),
                ]);
                slots
            }
            None => {
                // Degenerate view: place relative to position_mm only.
                let sheet_y = h - view.position_mm[1];
                let ax = view.position_mm[0];
                vec![(ax, sheet_y - LABEL_GAP), (ax, sheet_y + font + LABEL_GAP)]
            }
        };

        // Build candidate bboxes.
        let candidate_bboxes: Vec<Rect2> = candidates
            .iter()
            .map(|&(ax, ay)| text_bbox(&label_text, font, ax, ay))
            .collect();

        // Obstacles: geometry items of ALL views + already-placed labels + title block.
        let obstacles: Vec<&Rect2> = placed
            .iter()
            .filter(|it| {
                matches!(
                    it.kind,
                    SheetItemKind::ViewGeometry
                        | SheetItemKind::ViewLabel
                        | SheetItemKind::TitleBlock
                )
            })
            .chain(result.iter())
            .map(|it| &it.bbox)
            .chain(&centre_lines)
            .collect();

        // The first slot in the frame that collides with nothing; when every
        // slot collides, the one with the least total overlap.
        let in_frame = |b: &Rect2| {
            b.x0 >= frame.x0 && b.x1 <= frame.x1 && b.y0 >= frame.y0 && b.y1 <= frame.y1
        };
        let overlap = |b: &Rect2| -> f64 { obstacles.iter().map(|o| b.overlap_area(o)).sum() };
        let Some(bbox) = candidate_bboxes
            .iter()
            .find(|b| in_frame(b) && !obstacles.iter().any(|o| b.intersects(o, LABEL_TOL)))
            .or_else(|| {
                candidate_bboxes
                    .iter()
                    .min_by(|a, b| overlap(a).total_cmp(&overlap(b)))
            })
            .copied()
        else {
            continue;
        };

        result.push(SheetItem {
            kind: SheetItemKind::ViewLabel,
            bbox,
            owner_view: Some(idx),
            text: Some(label_text),
        });
    }

    result
}

// ── compute_layout ─────────────────────────────────────────────────────────────

/// Build the complete layout for a drawing.
///
/// - `ViewGeometry` items: exact sheet bbox of each view's polylines.
/// - `ViewLabel` items: sheet-space placement via `place_view_labels` —
///   constant `Lettering::text` font, anchored to the view's OWN geometry
///   rect, collision-resolved. The renderer inks these same items, so a
///   collision the renderer draws is structurally visible to the verifier.
/// - `DimensionText` items: the Lin-sort stacking logic (Lettering::standoff/Lettering::lane_pitch/TGAP)
///   lives here, in `place_dimensions` — not in `svg.rs`. Each label's anchor
///   is computed once here; both the renderer and the verifier consume it.
/// - `TitleBlock` item from `svg::{frame_margins, title_block_size}`.
pub fn compute_layout(drawing: &Drawing) -> SheetLayout {
    let w = drawing.sheet().width();
    let h = drawing.sheet().height();
    let (ml, mr, mt, mb) = frame_margins();
    let frame_w = (w - ml - mr).max(0.0);
    let frame_h = (h - mt - mb).max(0.0);

    let mut items: Vec<SheetItem> = Vec::new();

    // ── TitleBlock ────────────────────────────────────────────────────────
    items.push(SheetItem {
        kind: SheetItemKind::TitleBlock,
        bbox: title_block_rect(&drawing.sheet()),
        owner_view: None,
        text: None,
    });

    // ── Per-view geometry items ───────────────────────────────────────────
    for (idx, view) in drawing.views.iter().enumerate() {
        if let Some(gr) = view_geometry_rect(view, h) {
            items.push(SheetItem {
                kind: SheetItemKind::ViewGeometry,
                bbox: gr,
                owner_view: Some(idx),
                text: None,
            });
        }
    }

    // ── ViewLabel items — sheet-space placement ───────────────────────────
    // place_view_labels reads the geometry items already in `items` (title
    // block + all ViewGeometry) as obstacles, then adds labels in view-index
    // order so placement is deterministic.
    let label_items = place_view_labels(drawing, &items);
    items.extend(label_items);

    // ── Placed dimensions + DimensionText items ───────────────────────
    // `place_dimensions` is the single source of truth for callout
    // geometry. DimensionText bboxes are derived from `PlacedDimension`
    // anchors so the verifier sees exactly the same model the renderer
    // inks — no independent recomputation.
    //
    // Bores a round-part callout states (bolt circle, coaxial bore) are inked
    // by that callout, not by a table row and tag: on a round part they are
    // located by the pitch circle and the axis, not by corner offsets. Only
    // the bores that really get a table row are "tabled" — suppressing the
    // dimensions of a called-out bore would leave it with no ink at all.
    //
    // A hole PATTERN callout states its members' size and, with its location
    // and pitch dimensions, their position — the same holds for its rows.
    let tabled_sites = hole_table_rows(drawing);
    // Build the tabled-face-id set once so `place_dimensions` can suppress
    // position dims for tabled bores.
    let tabled_face_ids: std::collections::HashSet<u32> = tabled_sites
        .iter()
        .flat_map(|s| s.face_entities.iter().copied())
        .collect();

    // The general notes are laid out after the dimensions but their place is
    // fixed (bottom-left of the frame): a lane must not run through them.
    let note_rects: Vec<Rect2> = place_note_items(drawing, mt + frame_h)
        .into_iter()
        .map(|it| it.bbox)
        .collect();
    let tag_places = hole_tag_reservations(drawing, &tabled_sites, h);
    let mut all_placed: Vec<PlacedDimension> = Vec::new();
    for (idx, view) in drawing.views.iter().enumerate() {
        let (fml, fmr, fmt, fmb) = frame_margins();
        let frame = [fml, fmt, drawing.sheet().width() - fmr, h - fmb];
        // Other views' geometry and titles: a leader's shoulder text must not
        // print over them.
        // Every piece of text already placed (earlier views' dimensions) and
        // the title block are obstacles too: a callout's second line once
        // landed on "SECTION A-A", and a leader on a lower view can reach the
        // title block.
        let obstacles: Vec<Rect2> = items
            .iter()
            .filter(|it| {
                // The view's own title is ink as well: a short dimension's
                // outside label was printed across "TOP (1:1)".
                (it.kind == SheetItemKind::ViewGeometry && it.owner_view != Some(idx))
                    || matches!(
                        it.kind,
                        SheetItemKind::ViewLabel
                            | SheetItemKind::DimensionText
                            | SheetItemKind::TitleBlock
                    )
            })
            .map(|it| it.bbox)
            .chain(note_rects.iter().copied())
            .chain(tag_places.iter().copied())
            .chain(
                // Other views' centre lines are ink too, and they overshoot
                // the outline: a section's hole axes stuck out past its
                // geometry box and a callout was printed across them.
                drawing
                    .views
                    .iter()
                    .enumerate()
                    .filter(|(vi, _)| *vi != idx)
                    .flat_map(|(_, v)| centre_line_rects(v, h)),
            )
            .collect();
        // The lines of every callout already placed (earlier views' leaders
        // and dimension lines): a later callout's text must not sit on one.
        let ink_lines: Vec<[[f64; 2]; 2]> =
            all_placed.iter().flat_map(placed_line_segments).collect();
        // Views laid out after this one that have dimensions of their own
        // to lay out: the gap under such a view is its lanes'. A section or
        // a pictorial carries none and reserves nothing.
        let later_views: Vec<Rect2> = drawing
            .views
            .iter()
            .skip(idx + 1)
            .filter(|v| !v.dimensions.is_empty())
            .filter_map(|v| view_geometry_rect(v, h))
            .collect();
        let pds = place_dimensions_among(
            view,
            h,
            drawing.lettering(),
            idx,
            &tabled_face_ids,
            Some(frame),
            &obstacles,
            &ink_lines,
            &drawing.dimension_edits,
            drawing.document_unit,
            &later_views,
        );
        for pd in &pds {
            items.push(SheetItem {
                kind: SheetItemKind::DimensionText,
                bbox: placed_text_box(pd),
                owner_view: Some(idx),
                text: Some(pd.label.clone()),
            });
        }
        all_placed.extend(pds);
    }

    // ── Hole table + tag callouts ─────────────────────────────────────
    // When the drawing has pre-computed hole sites, generate:
    //   1. HoleTag items at each bore centre in the axial view.
    //   2. HoleTableBorder + HoleTableText items for the bordered table.
    let mut hole_tags: Vec<PlacedHoleTag> = Vec::new();
    if !tabled_sites.is_empty() {
        let (tags, table_items) = place_hole_table(drawing, &tabled_sites, h, &items, &all_placed);
        hole_tags = tags;
        items.extend(table_items);
        // Datum-origin marker: the hole table's X/Y columns measure from the
        // part's AABB min corner — ink that corner in the axial view so the
        // reference is VISIBLE on the sheet (X=0, Y=0 for the table rows).
        if let Some(marker) = place_datum_marker(drawing, h) {
            items.push(marker);
        }
    }

    // ── Profile ordinate table (a freeform outline's definition) ─────
    // Laid out as the same table items the hole table uses, so every
    // renderer inks it and the checker keeps it clear of other ink.
    if let Some(table) = &drawing.profile_table {
        let table_items = place_profile_table(drawing, table, &items, &all_placed);
        items.extend(table_items);
    }

    // ── Zone-grid reference marks ─────────────────────────────────────
    // Zone letters (vertical axis) and numbers (horizontal axis) placed
    // in the frame margin at the standard ~50 mm pitch. Zone marks enter
    // the layout model so the text-collision invariants cover them; the
    // renderer reads these items instead of re-computing positions.
    // frame top-left in sheet coords: (ml, mt).
    if let Some(target) = super::svg::zone_target_width(&drawing.sheet_size) {
        let zone_items = place_zone_refs(ml, mt, frame_w, frame_h, target, drawing.lettering());
        items.extend(zone_items);
    }

    // ── General-notes strip ───────────────────────────────────────────
    // Three-line notes strip anchored to the bottom-left of the frame.
    // Routing through layout items means text-collision checks cover
    // the notes just like all other text — campaign-B debt retired.
    // frame_bottom (SVG y-down) = mt + frame_h.
    let note_items = place_note_items(drawing, mt + frame_h);
    items.extend(note_items);

    // ── Third-angle projection symbol ─────────────────────────────────
    // The truncated-cone two-view glyph placed in the right column of the
    // title block (near the SCALE/SIZE cells). This is a bbox item so the
    // verifier can assert its presence; the renderer inks it from the item.
    // tb_x0 / tb_y0 are already computed above.
    let proj_sym_item = place_projection_symbol(drawing);
    items.push(proj_sym_item);

    // ── Section letters ───────────────────────────────────────────────
    // Each section's letter at both ends of its cutting line, as
    // CuttingPlaneLabel items. These enter the layout so text-collision
    // invariants cover them, and each section's keep clear of the last's.
    for section in &drawing.sections {
        let letters = place_cutting_plane_labels(drawing, section, h, &items, &all_placed);
        items.extend(letters);
    }
    // Each DETAIL's letter beside its circle on the parent view.
    let detail_labels = place_detail_labels(drawing, h, &items, &all_placed);
    items.extend(detail_labels);

    // ── GD&T datum symbols + FCF blocks (Task 6) ──────────────────────
    // Read STORED annotations from `drawing.datum_symbols` and
    // `drawing.fcf_blocks` — no auto-generation from the GDT sidecar.
    // Dangling targets were filtered at build time and are absent from
    // those lists (they have no live geometry to attach to).
    // Placed after everything else so GDT callouts see all other ink as
    // obstacles and get a clean collision-free slot.
    if !drawing.datum_symbols.is_empty() || !drawing.fcf_blocks.is_empty() {
        let gdt_items = place_gdt_annotations(drawing, &items);
        items.extend(gdt_items);
    }
    let gdt_leaders = gdt_leaders_of(drawing, &items);

    SheetLayout {
        sheet: Rect2 {
            x0: 0.0,
            y0: 0.0,
            x1: w,
            y1: h,
        },
        items,
        dimensions: all_placed,
        hole_tags,
        gdt_leaders,
    }
}

/// The world axis the hole table's view looks along; `None` without one.
pub(crate) fn table_line_of_sight(drawing: &Drawing) -> Option<usize> {
    let view = drawing.views.get(drawing.axial_view_idx?)?;
    super::dimensioning::line_of_sight(&view.projection)
}

/// The hole sites that get a hole-table ROW: every site that is round in the
/// table's view, except the ones a round-part or hole-pattern callout states
/// instead.
pub(crate) fn tabled_hole_sites(drawing: &Drawing) -> Vec<&HoleSite> {
    let mut callout_faces = drawing
        .round_part
        .as_ref()
        .map(|rp| rp.callout_faces())
        .unwrap_or_default();
    if let Some(hf) = &drawing.hole_features {
        callout_faces.extend(hf.callout_faces());
    }
    let along = table_line_of_sight(drawing);
    drawing
        .hole_sites
        .iter()
        .filter(|s| !s.face_entities.iter().any(|f| callout_faces.contains(f)))
        .filter(|s| along.is_none_or(|k| may_have_a_row(drawing, s, k)))
        .collect()
}

/// Whether the hole table can state this bore: it is round in the table's view,
/// which looks along world axis `along`, and both its offsets are measured from
/// the table's origin. A location scheme may give a bore another place.
pub(crate) fn may_have_a_row(drawing: &Drawing, site: &HoleSite, along: usize) -> bool {
    let elsewhere = drawing
        .location_scheme
        .as_ref()
        .is_some_and(|s| site.face_entities.iter().any(|f| s.called_out.contains(f)));
    site.is_round_along(along) && !elsewhere
}

/// The hole table's rows: every tabled site, its size cell carrying the
/// bore's tolerance and authored text exactly as its dimension would.
fn hole_table_rows(drawing: &Drawing) -> Vec<HoleSite> {
    tabled_hole_sites(drawing)
        .into_iter()
        .cloned()
        .map(|mut s| {
            s.dia_label = super::dimension_edit::hole_row_ink(drawing, &s);
            s
        })
        .collect()
}

/// The bore faces whose size and position the hole table states: their
/// diameter and corner offsets are not drawn again as dimensions.
pub(crate) fn tabled_face_ids(drawing: &Drawing) -> std::collections::HashSet<u32> {
    tabled_hole_sites(drawing)
        .into_iter()
        .flat_map(|s| s.face_entities.iter().copied())
        .collect()
}

// ── Zone-ref placement ────────────────────────────────────────────────────────

/// Place zone-grid reference marks in the frame margin.
///
/// Letters (A, B, C…, skipping I and O) run along the vertical edges;
/// numbers (1, 2, 3…) along the horizontal edges, at `target` mm pitch.
/// Each mark becomes a `ZoneRef` layout item with a bbox sized to the
/// label text so the collision checker can include them.
///
/// The bboxes are placed OUTSIDE the inner frame (in the margin strip)
/// so they never collide with view geometry or dimension text.
pub(crate) fn place_zone_refs(
    fx: f64,
    fy: f64,
    fw: f64,
    fh: f64,
    target: f64,
    letters: Lettering,
) -> Vec<SheetItem> {
    let nx = (fw / target).round().max(2.0) as usize;
    let ny = (fh / target).round().max(2.0) as usize;
    let dx = fw / nx as f64;
    let dy = fh / ny as f64;

    let mut items: Vec<SheetItem> = Vec::new();
    let font = letters.text;

    // Horizontal zone numbers — top and bottom margins.
    for i in 0..nx {
        let cx = fx + dx * (i as f64 + 0.5);
        let label = (i + 1).to_string();
        let w_est = label.len() as f64 * GLYPH_ADVANCE_EM * font;
        // Top margin: bbox above the frame.
        items.push(SheetItem {
            kind: SheetItemKind::ZoneRef,
            bbox: Rect2 {
                x0: cx - w_est * 0.5,
                y0: fy - font - 2.0,
                x1: cx + w_est * 0.5,
                y1: fy - 2.0,
            },
            owner_view: None,
            text: Some(label.clone()),
        });
        // Bottom margin: bbox below the frame.
        items.push(SheetItem {
            kind: SheetItemKind::ZoneRef,
            bbox: Rect2 {
                x0: cx - w_est * 0.5,
                y0: fy + fh + 2.0,
                x1: cx + w_est * 0.5,
                y1: fy + fh + font + 2.0,
            },
            owner_view: None,
            text: Some(label),
        });
    }

    // Vertical zone letters — left and right margins.
    for j in 0..ny {
        let cy = fy + dy * (j as f64 + 0.5);
        let letter = zone_letter(j);
        let label = letter.to_string();
        let w_est = GLYPH_ADVANCE_EM * font; // single character
                                             // Left margin.
        items.push(SheetItem {
            kind: SheetItemKind::ZoneRef,
            bbox: Rect2 {
                x0: fx - w_est - 3.0,
                y0: cy - font * 0.5,
                x1: fx - 3.0,
                y1: cy + font * 0.5,
            },
            owner_view: None,
            text: Some(label.clone()),
        });
        // Right margin.
        items.push(SheetItem {
            kind: SheetItemKind::ZoneRef,
            bbox: Rect2 {
                x0: fx + fw + 3.0,
                y0: cy - font * 0.5,
                x1: fx + fw + w_est + 3.0,
                y1: cy + font * 0.5,
            },
            owner_view: None,
            text: Some(label),
        });
    }

    items
}

/// Zone letter sequence: A-Z skipping I and O (look like 1 and 0).
fn zone_letter(j: usize) -> char {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
    ALPHABET[j % ALPHABET.len()] as char
}

// ── Notes-strip placement ─────────────────────────────────────────────────────

/// Place the general notes ([`notes_lines`]) as `NoteText` layout items.
///
/// The notes are anchored to the bottom-left of the frame (at `frame_bottom`
/// in SVG y-down coordinates). Routing them through the layout model means
/// `ViewLabelCollision` checks cover them by construction — this retires the
/// campaign-B debt of direct-inked notes that the verifier couldn't see.
pub(crate) fn place_note_items(
    drawing: &super::types::Drawing,
    frame_bottom: f64,
) -> Vec<SheetItem> {
    let (ml, mr, _mt, _mb) = frame_margins();
    let letters = drawing.lettering();
    let x = ml + NOTES_INSET_MM;
    let frame_w = drawing.sheet().width() - ml - mr;
    // Reading upward from the frame bottom, Lettering::notes_pitch apart.
    let lines = notes_lines(&drawing.sheet_size, frame_w, &note_texts(drawing));
    let last = lines.len().saturating_sub(1);
    let bottom = frame_bottom - notes_lift(&drawing.sheet_size, frame_w);
    lines
        .into_iter()
        .enumerate()
        .map(|(i, text)| {
            let up = (last - i) as f64 * letters.notes_pitch;
            let baseline = bottom - NOTES_BOTTOM_BASELINE_MM - up;
            SheetItem {
                kind: SheetItemKind::NoteText,
                bbox: text_bbox(&text, letters.text, x, baseline),
                owner_view: None,
                text: Some(text),
            }
        })
        .collect()
}

// ── Projection-symbol placement ────────────────────────────────────────────────

/// Place the projection symbol (first or third angle) as a `ProjectionSymbol` layout item.
///
/// The rect is the title-block cell model's own: the symbol sits inside the
/// PROJECTION cell, right-aligned, clear of that cell's label and value. It
/// used to be computed here from a second copy of the title-block ratios, and
/// the copies drifted until the glyph covered the SCALE label.
pub(crate) fn place_projection_symbol(drawing: &Drawing) -> SheetItem {
    SheetItem {
        kind: SheetItemKind::ProjectionSymbol,
        bbox: super::title_block::title_block_layout(drawing).symbol,
        owner_view: None,
        text: None,
    }
}

// ── Hole table placement ───────────────────────────────────────────────────────

/// Cell padding (mm) around text inside table cells.
const TABLE_CELL_PAD: f64 = 1.0;
/// Gap between the table right edge and the frame / title-block left edge.
pub(crate) const TABLE_MARGIN: f64 = 3.0;

// ── Table paper: one rule for the placers and the sheet search ───────────────

/// Which of the sheet's tables: each has its own slot rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TableKind {
    /// The hole table ([`place_hole_table`]).
    Hole,
    /// A freeform outline's ordinate table ([`place_profile_table`]).
    Profile,
}

impl TableKind {
    /// How far (mm) the table keeps clear of other ink.
    fn clearance(self) -> f64 {
        match self {
            TableKind::Hole => 1.0,
            TableKind::Profile => 2.0,
        }
    }
}

/// The paper a table takes, mm. A table is lettering, so its size is the
/// same on every sheet and at every scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TablePaper {
    pub(crate) kind: TableKind,
    pub(crate) w: f64,
    pub(crate) h: f64,
}

/// How wide `text` is drawn in the sheet's sans face at `font_mm`: the sum of
/// each character's advance in Helvetica (Adobe AFM; Arial shares its
/// metrics), which is what the PDF inks and the common SVG sans face
/// renders. A character outside the table is taken as a full em, wider than
/// any it could be.
pub(crate) fn sans_text_width_mm(text: &str, font_mm: f64) -> f64 {
    let em = |c: char| -> f64 {
        match c {
            '0'..='9' => 0.556,
            ' ' | '.' | ',' | '/' | 'f' | 't' | '!' | ':' | ';' => 0.278,
            'i' | 'j' | 'l' => 0.222,
            'I' => 0.278,
            '-' | '(' | ')' | 'r' => 0.333,
            '+' | '\u{00B1}' | '\u{00D7}' | '=' | '<' | '>' => 0.584,
            '\u{00B0}' => 0.4,
            'J' => 0.5,
            'c' | 'k' | 's' | 'v' | 'x' | 'y' | 'z' => 0.5,
            'a' | 'b' | 'd' | 'e' | 'g' | 'h' | 'n' | 'o' | 'p' | 'q' | 'u' => 0.556,
            'L' => 0.556,
            'F' | 'T' | 'Z' => 0.611,
            'A' | 'B' | 'E' | 'K' | 'P' | 'S' | 'V' | 'X' | 'Y' => 0.667,
            'C' | 'D' | 'H' | 'N' | 'R' | 'U' | 'w' => 0.722,
            'G' | 'O' | 'Q' | '\u{00D8}' => 0.778,
            'M' | 'm' => 0.833,
            'W' => 0.944,
            _ => 1.0,
        }
    };
    text.chars().map(em).sum::<f64>() * font_mm
}

/// The hole table's column widths: the widest of each column's header and
/// cells, never under 6 mm. Columns: TAG · X · Y · Ø · DEPTH.
fn hole_table_columns(sites: &[HoleSite], letters: Lettering) -> Vec<f64> {
    const HEADERS: [&str; 5] = ["TAG", "X", "Y", "\u{00D8}", "DEPTH"];
    // A cell holds its text as the sans face draws it: capitals are wider
    // than the mean advance (the DEPTH header ran out of its cell).
    let width = |t: &str| {
        (t.chars().count() as f64 * GLYPH_ADVANCE_EM * letters.text)
            .max(sans_text_width_mm(t, letters.text))
    };
    (0..5)
        .map(|col| {
            let data = sites
                .iter()
                .map(|s| {
                    width(match col {
                        0 => s.tag.as_str(),
                        1 => s.x_label.as_str(),
                        2 => s.y_label.as_str(),
                        3 => s.dia_label.as_str(),
                        _ => s.depth_label.as_str(),
                    }) + 2.0 * TABLE_CELL_PAD
                })
                .fold(0.0_f64, f64::max);
            (width(HEADERS[col]) + 2.0 * TABLE_CELL_PAD)
                .max(data)
                .max(6.0)
        })
        .collect()
}

/// The text of an ordinate table and its column widths.
struct ProfileTableText {
    headers: [&'static str; 4],
    rows: Vec<[String; 4]>,
    title: String,
    summary: String,
    col_widths: Vec<f64>,
}

impl ProfileTableText {
    /// Title + summary + header + one row per station.
    fn height(&self, letters: Lettering) -> f64 {
        (3 + self.rows.len()) as f64 * letters.table_row
    }

    fn width(&self) -> f64 {
        self.col_widths.iter().sum()
    }
}

/// A title line, a summary line (chord, maximum thickness and where,
/// trailing-edge thickness), then `% CHORD | X | UPPER | LOWER`, one row per
/// station; the last column widened when the title or summary line is wider
/// than the columns.
fn profile_table_text(
    table: &super::profile_table::ProfileTable,
    letters: Lettering,
) -> ProfileTableText {
    let headers = ["% CHORD", "X", "UPPER", "LOWER"];
    let rows: Vec<[String; 4]> = table
        .stations
        .iter()
        .map(|s| {
            [
                format!("{}", s.percent),
                ordinate_label(s.x_mm),
                ordinate_label(s.upper_mm),
                ordinate_label(s.lower_mm),
            ]
        })
        .collect();
    let title = "PROFILE ORDINATES (mm FROM CHORD LINE)".to_string();
    let summary = format!(
        "CHORD {}  MAX THICKNESS {} AT {}%  TE {}",
        ordinate_label(table.chord_mm),
        ordinate_label(table.max_thickness_mm),
        table.max_thickness_at_percent,
        ordinate_label(table.te_thickness_mm)
    );
    let width_of = |t: &str| letters.width(t);
    let mut col_widths: Vec<f64> = (0..4)
        .map(|c| {
            rows.iter()
                .map(|r| width_of(&r[c]))
                .fold(width_of(headers[c]), f64::max)
                + 2.0 * TABLE_CELL_PAD
        })
        .map(|cw: f64| cw.max(10.0))
        .collect();
    let lines_w = width_of(&title).max(width_of(&summary)) + 2.0 * TABLE_CELL_PAD;
    let cols_w: f64 = col_widths.iter().sum();
    if lines_w > cols_w {
        if let Some(last) = col_widths.last_mut() {
            *last += lines_w - cols_w;
        }
    }
    ProfileTableText {
        headers,
        rows,
        title,
        summary,
        col_widths,
    }
}

/// The tables `drawing` prints, in the order [`compute_layout`] places them
/// (the hole table, then the ordinate table), with the index of the view each
/// one's "under the view" slot hangs from, in `letters` (the sheet's own, or
/// that of a sheet the search is considering).
pub(crate) fn table_papers(
    drawing: &Drawing,
    letters: Lettering,
) -> Vec<(TablePaper, Option<usize>)> {
    let mut out = Vec::new();
    let rows = hole_table_rows(drawing);
    if !rows.is_empty() {
        out.push((
            TablePaper {
                kind: TableKind::Hole,
                w: hole_table_columns(&rows, letters).iter().sum(),
                h: (1 + rows.len()) as f64 * letters.table_row,
            },
            drawing.axial_view_idx,
        ));
    }
    if let Some(table) = &drawing.profile_table {
        let text = profile_table_text(table, letters);
        out.push((
            TablePaper {
                kind: TableKind::Profile,
                w: text.width(),
                h: text.height(letters),
            },
            table.owner_view,
        ));
    }
    out
}

/// From the frame's left line to the notes, mm.
pub(crate) const NOTES_INSET_MM: f64 = 2.5;

/// The general notes, top to bottom: projection, units, tolerance, then what
/// is still to be confirmed about the holes.
pub(crate) fn note_texts(drawing: &Drawing) -> Vec<String> {
    let mut notes = vec![
        drawing.projection.note().to_string(),
        drawing.unit_note.clone(),
        drawing.tolerance_note(),
    ];
    if let Some(h) = &drawing.hole_features {
        notes.extend(super::tapped_holes::open_questions(&h.stacks));
    }
    notes.extend(super::sheet_notes::printed(&drawing.sheet_notes));
    notes
}

/// Paper the notes need left of the title block, mm. An upright A4 has 10 mm
/// there: the notes ran down it one word to a line, into the title block.
const NOTES_BESIDE_BLOCK_MM: f64 = 60.0;

/// Paper left of the title block, mm.
fn beside_title_block(size: &super::types::SheetSize, frame_w: f64) -> f64 {
    frame_w - title_block_size(size).0 - NOTES_INSET_MM - 1.0
}

/// How far above the frame's bottom line the notes strip starts, mm: nothing
/// where it has room beside the title block, else the block's height, and the
/// notes run across the frame above it.
pub(crate) fn notes_lift(size: &super::types::SheetSize, frame_w: f64) -> f64 {
    if beside_title_block(size, frame_w) < NOTES_BESIDE_BLOCK_MM {
        title_block_size(size).1
    } else {
        0.0
    }
}

/// The lines the notes print on, top to bottom: each note on one line where
/// it fits left of the title block (above it, across the frame, when
/// [`notes_lift`] says so), else broken between words. An A4 has
/// 100 mm there and an upright A3 82 mm; the units note is longer, and ran
/// across the title block's STATUS cell.
pub(crate) fn notes_lines(
    size: &super::types::SheetSize,
    frame_w: f64,
    notes: &[String],
) -> Vec<String> {
    let room = if notes_lift(size, frame_w) > 0.0 {
        frame_w - 2.0 * NOTES_INSET_MM
    } else {
        beside_title_block(size, frame_w)
    };
    let letters = Lettering::for_sheet(size);
    let mut lines: Vec<String> = Vec::new();
    for note in notes {
        let mut line = String::new();
        for word in note.split_whitespace() {
            let longer = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if !line.is_empty() && letters.width(&longer) > room {
                lines.push(std::mem::replace(&mut line, word.to_string()));
            } else {
                line = longer;
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines
}

/// Where a table goes on `sheet`: the first of its kind's named slots, then
/// the first free place of a 5 mm scan of the frame, that is inside the
/// frame, clear of the title block and the notes strip (the `notes` as this
/// sheet breaks them), and `clear` of the rest of the sheet's ink.
/// `anchor` is the geometry rect of the view the table may hang under.
/// `Err` carries the slot above the title block, where a table with no free
/// paper is printed (and the layout check reports it).
///
/// The hole table tries the slot left of the title block, the bottom-left
/// corner, under the axial view, then scans left to right; the ordinate
/// table tries the slot above the title block, under the view that shows the
/// outline, the bottom-left corner, then scans right to left. Both scan from
/// the bottom of the frame up.
pub(crate) fn table_spot(
    sheet: &super::types::Sheet,
    notes: &[String],
    paper: TablePaper,
    anchor: Option<Rect2>,
    clear: impl Fn(&Rect2) -> bool,
) -> Result<Rect2, Rect2> {
    let (ml, mr, mt, mb) = frame_margins();
    let (tb_w, tb_h) = title_block_size(&sheet.size);
    let frame_w = sheet.width() - ml - mr;
    let frame_h = sheet.height() - mt - mb;
    let tb_x0 = ml + frame_w - tb_w;
    let tb_y0 = mt + frame_h - tb_h;
    let frame = Rect2 {
        x0: ml,
        y0: mt,
        x1: ml + frame_w,
        y1: mt + frame_h,
    };
    let title = Rect2 {
        x0: tb_x0,
        y0: tb_y0,
        x1: frame.x1,
        y1: frame.y1,
    };
    let lines = notes_lines(&sheet.size, frame_w, notes);
    let letters = sheet.lettering();
    let band = notes_band(lines.len(), letters);
    let lift = notes_lift(&sheet.size, frame_w);
    let notes = Rect2 {
        x0: ml,
        y0: frame.y1 - lift - band,
        x1: match paper.kind {
            TableKind::Hole => {
                ml + NOTES_INSET_MM + lines.iter().map(|l| letters.width(l)).fold(0.0, f64::max)
            }
            TableKind::Profile => ml + frame_w * 0.5,
        },
        y1: frame.y1 - lift,
    };
    // Where a table may end above the title block: above the notes too, when
    // they stand there.
    let above_block = tb_y0 - TABLE_MARGIN - if lift > 0.0 { band } else { 0.0 };
    let (tw, th) = (paper.w, paper.h);
    let at = |x0: f64, y0: f64| Rect2 {
        x0,
        y0,
        x1: x0 + tw,
        y1: y0 + th,
    };
    let bottom_left = at(ml + 2.0, notes.y0 - 1.5 - th);
    let (fallback, named) = match paper.kind {
        TableKind::Hole => {
            // The table's own size, whatever room is left there: squeezed to the
            // strip beside an upright A4's title block it passed for free, and was
            // printed 60 mm wide over the dimensions (part 081).
            let right = at(
                (tb_x0 - TABLE_MARGIN - tw).max(ml + 1.0),
                (above_block - th).max(mt + 1.0),
            );
            let below = anchor.map(|g| at(g.x0, g.y1 + 6.0));
            (right, [Some(right), Some(bottom_left), below])
        }
        TableKind::Profile => {
            let right = at((tb_x0 + tb_w - tw).max(ml + 1.0), above_block - th);
            let below = anchor.map(|g| at(g.x0, g.y1 + 8.0));
            (right, [Some(right), below, Some(bottom_left)])
        }
    };
    // NOTE on the tolerance sign: `Rect2::intersects(o, tol)` SHRINKS the
    // test by `tol`; a negative tol expands it, so -1.0 keeps 1 mm of air.
    let fits = |r: &Rect2| -> bool {
        r.x0 >= frame.x0
            && r.y0 >= frame.y0
            && r.x1 <= frame.x1
            && r.y1 <= frame.y1
            && !r.intersects(&title, -1.0)
            && !r.intersects(&notes, -1.0)
            && clear(r)
    };
    if let Some(r) = named.into_iter().flatten().find(|r| fits(r)) {
        return Ok(r);
    }
    const STEP: f64 = 5.0;
    let mut y1 = frame.y1 - 2.0;
    while y1 - th >= frame.y0 + 2.0 {
        match paper.kind {
            TableKind::Hole => {
                let mut x0 = frame.x0 + 2.0;
                while x0 + tw <= frame.x1 - 2.0 {
                    let r = at(x0, y1 - th);
                    if fits(&r) {
                        return Ok(r);
                    }
                    x0 += STEP;
                }
            }
            TableKind::Profile => {
                let mut x0 = frame.x1 - 2.0 - tw;
                while x0 >= frame.x0 + 2.0 {
                    let r = at(x0, y1 - th);
                    if fits(&r) {
                        return Ok(r);
                    }
                    x0 -= STEP;
                }
            }
        }
        y1 -= STEP;
    }
    Err(fallback)
}

/// Do the `tables` (in placing order, each with the geometry rect of the view
/// it may hang under) all find free paper on `sheet`, clear of the
/// `obstacles` (views and their titles) and of each other, by the slot rule
/// the layout places them by ([`table_spot`])? What the sheet search asks of
/// a (sheet, scale) before building it.
pub(crate) fn tables_find_paper(
    sheet: &super::types::Sheet,
    notes: &[String],
    tables: &[(TablePaper, Option<Rect2>)],
    obstacles: &[Rect2],
) -> bool {
    let mut taken: Vec<Rect2> = Vec::new();
    for (paper, anchor) in tables {
        let gap = -paper.kind.clearance();
        let spot = table_spot(sheet, notes, *paper, *anchor, |r| {
            !obstacles
                .iter()
                .chain(taken.iter())
                .any(|o| r.intersects(o, gap))
        });
        match spot {
            Ok(r) => taken.push(r),
            Err(_) => return false,
        }
    }
    true
}

/// Place hole-tag callouts and the bordered hole table on the sheet.
///
/// Returns `(hole_tags, new_sheet_items)` where:
/// - `hole_tags` are placed `PlacedHoleTag` entries (used by the renderer
///   and collision detector).
/// - `new_sheet_items` are the `HoleTag`, `HoleTableBorder`, and
///   `HoleTableText` items to append to the layout's `items` Vec.
///
/// Table placement: right side of the sheet, just above the title block,
/// Table placement consults the layout: candidate anchor slots are tried
/// in a fixed, documented order and the first slot whose table rect stays
/// inside the frame AND intersects no existing ink (`ViewGeometry`,
/// `DimensionText`, `ViewLabel`, `HoleTag` items — the same obstacle
/// discipline as view-label fallback) wins:
///
/// 1. **RIGHT slot** — right-aligned to the title block's left edge −
///    `TABLE_MARGIN`, bottom at the title-block top − `TABLE_MARGIN`
///    (the legacy spot).
/// 2. **BOTTOM-LEFT slot** — left edge at frame-left + 2 mm, bottom at
///    frame-bottom − 12 mm (clear of the three-line notes strip, which is
///    placed after the table).
/// 3. **BELOW-AXIAL slot** — left-aligned under the axial view's geometry
///    rect, 6 mm below it.
///
/// 4. **ANYWHERE** — the lowest, then leftmost, free position of a 5 mm grid
///    over the frame.
///
/// If no slot is collision-free the RIGHT slot is used and the verifier's
/// collision checks report the residual overlap honestly (same fallback
/// discipline as view labels — placement never silently hides a defect).
/// A number as the ordinate table prints it: two decimals, no "-0.00".
fn ordinate_label(v: f64) -> String {
    let s = format!("{v:.2}");
    if s == "-0.00" {
        "0.00".to_string()
    } else {
        s
    }
}

/// Lay out a freeform outline's ordinate table (Varun 2026-11-19: "the
/// drawing for the aerofoil has no overall dimensions neither spline
/// measurement"): a title line, a summary line (chord, maximum thickness and
/// where, trailing-edge thickness), then `% CHORD | X | UPPER | LOWER`, one
/// row per station. Placed like the hole table -- above the title block, at
/// the bottom left, under the view that shows the outline, or the first free
/// spot -- clear of every view, label, dimension line and table already on
/// the sheet. Emitted as `HoleTableBorder` / `HoleTableText` items, so every
/// renderer inks it and the layout check covers it.
fn place_profile_table(
    drawing: &Drawing,
    table: &super::profile_table::ProfileTable,
    existing: &[SheetItem],
    dimensions: &[PlacedDimension],
) -> Vec<SheetItem> {
    let letters = drawing.lettering();
    let ProfileTableText {
        headers,
        rows,
        title,
        summary,
        col_widths,
    } = profile_table_text(table, letters);
    let paper = TablePaper {
        kind: TableKind::Profile,
        w: col_widths.iter().sum(),
        h: (3 + rows.len()) as f64 * letters.table_row,
    };
    // Clear of every view, label, dimension and table already on the sheet,
    // and of every dimension's lines.
    let clear = |r: &Rect2| -> bool {
        if existing.iter().any(|it| {
            matches!(
                it.kind,
                SheetItemKind::ViewGeometry
                    | SheetItemKind::DimensionText
                    | SheetItemKind::ViewLabel
                    | SheetItemKind::HoleTag
                    | SheetItemKind::HoleTableBorder
                    | SheetItemKind::HoleTableText
            ) && r.intersects(&it.bbox, -TableKind::Profile.clearance())
        }) {
            return false;
        }
        let grown = Rect2 {
            x0: r.x0 - 1.0,
            y0: r.y0 - 1.0,
            x1: r.x1 + 1.0,
            y1: r.y1 + 1.0,
        };
        !dimensions.iter().any(|pd| {
            std::iter::once(pd.line)
                .chain(pd.ext.iter().copied())
                .chain(arc_chords(pd))
                .any(|seg| segment_crosses_rect(&seg, &grown))
        })
    };
    let anchor = table.owner_view.and_then(|vi| {
        existing
            .iter()
            .find(|it| it.kind == SheetItemKind::ViewGeometry && it.owner_view == Some(vi))
            .map(|g| g.bbox)
    });
    // Nowhere free: above the title block; the layout check reports it.
    let chosen = match table_spot(&drawing.sheet(), &note_texts(drawing), paper, anchor, clear) {
        Ok(r) | Err(r) => r,
    };

    let mut out: Vec<SheetItem> = Vec::new();
    let border = |x0: f64, y0: f64, x1: f64, y1: f64| SheetItem {
        kind: SheetItemKind::HoleTableBorder,
        bbox: Rect2 { x0, y0, x1, y1 },
        owner_view: None,
        text: None,
    };
    let text = |s: &str, x: f64, y: f64| SheetItem {
        kind: SheetItemKind::HoleTableText,
        bbox: text_bbox(s, letters.text, x, y),
        owner_view: None,
        text: Some(s.to_string()),
    };
    // Outer border, then the rule under the summary and under the header.
    out.push(border(chosen.x0, chosen.y0, chosen.x1, chosen.y1));
    let header_top = chosen.y0 + 2.0 * letters.table_row;
    let header_bottom = header_top + letters.table_row;
    out.push(border(
        chosen.x0,
        header_top - 0.1,
        chosen.x1,
        header_top + 0.1,
    ));
    out.push(border(
        chosen.x0,
        header_bottom - 0.1,
        chosen.x1,
        header_bottom + 0.1,
    ));
    // Column separators from the header down.
    let mut cx = chosen.x0;
    for cw in col_widths.iter().take(col_widths.len() - 1) {
        cx += cw;
        out.push(border(cx - 0.1, header_top, cx + 0.1, chosen.y1));
    }
    // Title and summary lines.
    let pad = TABLE_CELL_PAD;
    out.push(text(
        &title,
        chosen.x0 + pad,
        chosen.y0 + letters.table_row - pad,
    ));
    out.push(text(
        &summary,
        chosen.x0 + pad,
        chosen.y0 + 2.0 * letters.table_row - pad,
    ));
    // Header and rows.
    let mut x = chosen.x0;
    for (c, h) in headers.iter().enumerate() {
        out.push(text(h, x + pad, header_bottom - pad));
        x += col_widths[c];
    }
    for (r, row) in rows.iter().enumerate() {
        let y = header_bottom + (r + 1) as f64 * letters.table_row - pad;
        let mut x = chosen.x0;
        for (c, cell) in row.iter().enumerate() {
            out.push(text(cell, x + pad, y));
            x += col_widths[c];
        }
    }
    out
}

fn place_hole_table(
    drawing: &Drawing,
    sites: &[HoleSite],
    sheet_h: f64,
    existing: &[SheetItem],
    dimensions: &[PlacedDimension],
) -> (Vec<PlacedHoleTag>, Vec<SheetItem>) {
    let headers = ["TAG", "X", "Y", "\u{00D8}", "DEPTH"];
    let letters = drawing.lettering();
    let col_widths = hole_table_columns(sites, letters);
    let paper = TablePaper {
        kind: TableKind::Hole,
        w: col_widths.iter().sum(),
        // One header row + one row per site.
        h: (1 + sites.len()) as f64 * letters.table_row,
    };
    // Clear of every view, label, dimension text and hole tag (1 mm of air:
    // strictly tighter than the verifier's 0.2 mm collision threshold, so a
    // slot that is clear here never fires the table-collision check), and
    // not across a dimension's lines: its dimension line, extension lines or
    // a leader's leg (the table was laid over a view's lanes, clear of every
    // label and through every line).
    let clear = |r: &Rect2| -> bool {
        if existing.iter().any(|it| {
            matches!(
                it.kind,
                SheetItemKind::ViewGeometry
                    | SheetItemKind::DimensionText
                    | SheetItemKind::ViewLabel
                    | SheetItemKind::HoleTag
            ) && r.intersects(&it.bbox, -TableKind::Hole.clearance())
        }) {
            return false;
        }
        let grown = Rect2 {
            x0: r.x0 - 1.0,
            y0: r.y0 - 1.0,
            x1: r.x1 + 1.0,
            y1: r.y1 + 1.0,
        };
        !dimensions.iter().any(|pd| {
            std::iter::once(pd.line)
                .chain(pd.ext.iter().copied())
                .chain(arc_chords(pd))
                .any(|seg| segment_crosses_rect(&seg, &grown))
        })
    };
    let anchor = drawing.axial_view_idx.and_then(|ax_idx| {
        existing
            .iter()
            .find(|it| it.kind == SheetItemKind::ViewGeometry && it.owner_view == Some(ax_idx))
            .map(|geo| geo.bbox)
    });
    // When no slot is free: the RIGHT slot, and the verifier reports the
    // residual overlap. (The table used to fall straight back to it before
    // the scan, and on a sheet whose views filled the right it was printed
    // across one.)
    let chosen = match table_spot(&drawing.sheet(), &note_texts(drawing), paper, anchor, clear) {
        Ok(r) | Err(r) => r,
    };

    let (table_x0, table_y0, table_x1, table_y1) = (chosen.x0, chosen.y0, chosen.x1, chosen.y1);

    let mut new_items: Vec<SheetItem> = Vec::new();

    // ── Outer border ─────────────────────────────────────────────────────────
    new_items.push(SheetItem {
        kind: SheetItemKind::HoleTableBorder,
        bbox: Rect2 {
            x0: table_x0,
            y0: table_y0,
            x1: table_x1,
            y1: table_y1,
        },
        owner_view: None,
        text: None,
    });

    // ── Column separators (vertical lines inside the table) ─────────────────
    let mut cx = table_x0;
    for &cw in col_widths.iter().take(col_widths.len() - 1) {
        cx += cw;
        // Vertical separator from top to bottom
        new_items.push(SheetItem {
            kind: SheetItemKind::HoleTableBorder,
            bbox: Rect2 {
                x0: cx - 0.1,
                y0: table_y0,
                x1: cx + 0.1,
                y1: table_y1,
            },
            owner_view: None,
            text: None,
        });
    }

    // ── Header row separator (horizontal line after header) ─────────────────
    let header_bottom = table_y0 + letters.table_row;
    new_items.push(SheetItem {
        kind: SheetItemKind::HoleTableBorder,
        bbox: Rect2 {
            x0: table_x0,
            y0: header_bottom - 0.1,
            x1: table_x1,
            y1: header_bottom + 0.1,
        },
        owner_view: None,
        text: None,
    });

    // ── Header text ──────────────────────────────────────────────────────────
    {
        let mut x = table_x0;
        for (ci, &header) in headers.iter().enumerate() {
            let cell_x0 = x;
            let cell_w = col_widths[ci];
            let text_x = cell_x0 + TABLE_CELL_PAD;
            let text_y = table_y0 + letters.table_row - TABLE_CELL_PAD;
            new_items.push(SheetItem {
                kind: SheetItemKind::HoleTableText,
                bbox: text_bbox(header, letters.text, text_x, text_y),
                owner_view: None,
                text: Some(header.to_string()),
            });
            x += cell_w;
        }
    }

    // ── Data rows ────────────────────────────────────────────────────────────
    for (row, site) in sites.iter().enumerate() {
        let row_y0 = header_bottom + row as f64 * letters.table_row;
        let cells: [&str; 5] = [
            site.tag.as_str(),
            site.x_label.as_str(),
            site.y_label.as_str(),
            site.dia_label.as_str(),
            site.depth_label.as_str(),
        ];
        let mut x = table_x0;
        for (ci, &cell_text) in cells.iter().enumerate() {
            let text_x = x + TABLE_CELL_PAD;
            let text_y = row_y0 + letters.table_row - TABLE_CELL_PAD;
            new_items.push(SheetItem {
                kind: SheetItemKind::HoleTableText,
                bbox: text_bbox(cell_text, letters.text, text_x, text_y),
                owner_view: None,
                text: Some(cell_text.to_string()),
            });
            x += col_widths[ci];
        }
        // Row separator (except after the last row — the outer border closes it).
        if row + 1 < sites.len() {
            let row_bottom = row_y0 + letters.table_row;
            new_items.push(SheetItem {
                kind: SheetItemKind::HoleTableBorder,
                bbox: Rect2 {
                    x0: table_x0,
                    y0: row_bottom - 0.1,
                    x1: table_x1,
                    y1: row_bottom + 0.1,
                },
                owner_view: None,
                text: None,
            });
        }
    }

    // ── Hole-tag callouts ─────────────────────────────────────────────────────
    let Some(axial_idx) = drawing.axial_view_idx else {
        return (Vec::new(), new_items);
    };
    let Some(axial_view) = drawing.views.get(axial_idx) else {
        return (Vec::new(), new_items);
    };
    // Every piece of text already on the sheet, and the table just placed.
    let obstacles: Vec<Rect2> = existing
        .iter()
        .chain(new_items.iter())
        .filter(|it| {
            matches!(
                it.kind,
                SheetItemKind::DimensionText
                    | SheetItemKind::HoleTag
                    | SheetItemKind::ViewLabel
                    | SheetItemKind::CuttingPlaneLabel
                    | SheetItemKind::DetailLabel
                    | SheetItemKind::HoleTableBorder
                    | SheetItemKind::HoleTableText
            )
        })
        .map(|it| it.bbox)
        .chain(cutting_line_ends(drawing, Some(axial_idx), sheet_h))
        .collect();
    let callout_lines: Vec<[[f64; 2]; 2]> =
        dimensions.iter().flat_map(placed_line_segments).collect();
    let frame = super::svg::frame_rect(&drawing.sheet());
    let placed = place_hole_tags(
        axial_view,
        axial_idx,
        sites,
        sheet_h,
        letters,
        frame,
        obstacles,
        &callout_lines,
    );
    let mut tags = Vec::with_capacity(placed.len());
    for (tag, item) in placed {
        new_items.push(item);
        tags.push(tag);
    }
    (tags, new_items)
}

/// Paper between a hole's edge and a tag drawn on a leader, and between one
/// ring of candidate places and the next, mm in the small lettering
/// ([`Lettering::run`]).
const HOLE_TAG_LEADER_STEP_MM: f64 = 3.0;

/// Rings of leader places tried round a hole before the tag is left on it.
/// (Five left "A1, C1, D1" of a benchmark bracket on its hole with six
/// dimension lines through it: every place within 15 mm was crossed.)
const HOLE_TAG_LEADER_RINGS: usize = 10;

/// Bores whose axial-view centres agree to this (view mm) are on one axis
/// and share one tag.
const HOLE_TAG_SAME_AXIS_MM: f64 = 1e-3;

/// One tag of [`hole_tag_groups`].
type HoleTagGroup = ([f64; 2], String, Vec<f64>);

/// The hole tags of the axial view, one per axis: `(centre in view mm, text,
/// diameters, smallest first)`. Holes on one axis there (two bores in line, at
/// different depths: one row each in the table) share one centre, and so one
/// tag, "A1, A2" -- two tags on one point can only be printed over each
/// other (part 115: five such pairs). Every diameter is kept: a tag must not
/// cover the bore inside a counterbore either.
fn hole_tag_groups(sites: &[HoleSite]) -> Vec<HoleTagGroup> {
    let mut groups: Vec<HoleTagGroup> = Vec::new();
    for site in sites {
        let Some(centre) = site.axial_centre else {
            continue;
        };
        match groups.iter_mut().find(|(c, _, _)| {
            (c[0] - centre[0]).abs() < HOLE_TAG_SAME_AXIS_MM
                && (c[1] - centre[1]).abs() < HOLE_TAG_SAME_AXIS_MM
        }) {
            Some((_, text, diameters)) => {
                text.push_str(", ");
                text.push_str(&site.tag);
                diameters.push(site.diameter_mm);
            }
            None => groups.push((centre, site.tag.clone(), vec![site.diameter_mm])),
        }
    }
    for (_, _, diameters) in &mut groups {
        diameters.sort_by(f64::total_cmp);
        diameters.dedup();
    }
    groups
}

/// A hole's centre on the sheet (SVG y-down), from its axial-view centre.
fn hole_tag_centre(axial_view: &ProjectedView, centre: [f64; 2], sheet_h: f64) -> [f64; 2] {
    [
        axial_view.position_mm[0] + centre[0] * axial_view.scale,
        (sheet_h - axial_view.position_mm[1]) - centre[1] * axial_view.scale,
    ]
}

/// Half the width and height of a hole tag's text box.
fn hole_tag_half_extent(tag: &str, letters: Lettering) -> [f64; 2] {
    [letters.width(tag) * 0.5, letters.text * 0.5]
}

/// Clear paper between a tag and a hole's rim.
const HOLE_TAG_RIM_GAP_MM: f64 = 0.5;

/// The rims a tag must not be printed across: every tabled hole's, and every
/// circle the view draws in plain sight. `(centre, radius)` on the sheet.
fn hole_tag_rims(
    view: &ProjectedView,
    groups: &[HoleTagGroup],
    sheet_h: f64,
) -> Vec<([f64; 2], f64)> {
    let tabled = groups
        .iter()
        .flat_map(|(c, _, diameters)| diameters.iter().map(|d| (*c, 0.5 * d)));
    let drawn = view.circles.iter().map(|c| ([c.cx, c.cy], c.r));
    tabled
        .chain(drawn)
        .map(|(c, r)| (hole_tag_centre(view, c, sheet_h), r * view.scale))
        .collect()
}

/// Whether `rect` stands clear of every rim: wholly outside it, or wholly
/// inside. A rect over a small hole hides it, and is not clear.
fn clear_of_rims(rect: &Rect2, rims: &[([f64; 2], f64)]) -> bool {
    rims.iter().all(|&([cx, cy], r)| {
        let near = [cx.clamp(rect.x0, rect.x1), cy.clamp(rect.y0, rect.y1)];
        let far = [
            (rect.x0 - cx).abs().max((rect.x1 - cx).abs()),
            (rect.y0 - cy).abs().max((rect.y1 - cy).abs()),
        ];
        let outside = (near[0] - cx).hypot(near[1] - cy) >= r + 0.9 * HOLE_TAG_RIM_GAP_MM;
        let inside = far[0].hypot(far[1]) <= r - 0.9 * HOLE_TAG_RIM_GAP_MM;
        outside || inside
    })
}

/// The places of a tag at its hole, best first: inside it where the letters
/// fit, then beside each of its rims, the smallest first -- off its four
/// corners, where no centre line runs, then right, left, above and below.
/// `rims` are radii on the sheet, smallest first.
fn hole_tag_places(centre: [f64; 2], rims: &[f64], half: [f64; 2]) -> Vec<Rect2> {
    let at = |x: f64, y: f64| Rect2 {
        x0: centre[0] + x - half[0],
        y0: centre[1] + y - half[1],
        x1: centre[0] + x + half[0],
        y1: centre[1] + y + half[1],
    };
    let mut places = Vec::with_capacity(1 + 8 * rims.len());
    if rims
        .first()
        .is_some_and(|rim| half[0].hypot(half[1]) + HOLE_TAG_RIM_GAP_MM <= *rim)
    {
        places.push(at(0.0, 0.0));
    }
    for rim in rims {
        let off = rim + HOLE_TAG_RIM_GAP_MM;
        let corner = off * std::f64::consts::FRAC_1_SQRT_2;
        let (cx, cy) = (corner + half[0], corner + half[1]);
        let (ex, ey) = (off + half[0], off + half[1]);
        // The sheet's y runs down.
        places.extend([
            at(cx, -cy),
            at(cx, cy),
            at(-cx, -cy),
            at(-cx, cy),
            at(ex, 0.0),
            at(-ex, 0.0),
            at(0.0, -ey),
            at(0.0, ey),
        ]);
    }
    places
}

/// Whether `rect` stays within the outline of the view's geometry.
fn inside_outline(view: &ProjectedView, sheet_h: f64, r: &Rect2) -> bool {
    view_geometry_rect(view, sheet_h)
        .is_none_or(|g| r.x0 >= g.x0 && r.x1 <= g.x1 && r.y0 >= g.y0 && r.y1 <= g.y1)
}

/// Length of the thick stroke at each end of a cutting line, sheet mm.
pub(crate) const CUTTING_LINE_END_MM: f64 = 4.0;

/// The thick strokes at the ends and turns of every cutting line, with the
/// arrow at both tips, as boxes on the sheet, those on view `on` or on any view.
fn cutting_line_ends(drawing: &Drawing, on: Option<usize>, sheet_h: f64) -> Vec<Rect2> {
    let mut boxes = Vec::new();
    for line in drawing.sections.iter().filter_map(|s| s.line.as_ref()) {
        if on.is_some_and(|i| i != line.ax_view_idx) {
            continue;
        }
        let Some(view) = drawing.views.get(line.ax_view_idx) else {
            continue;
        };
        // The page's y runs down, the view's up.
        let arrow = [line.arrow_dir[0], -line.arrow_dir[1]];
        let one = arrow[0].hypot(arrow[1]).max(1e-9);
        let path: Vec<[f64; 2]> = line
            .path()
            .into_iter()
            .map(|p| dim_to_sheet(view, sheet_h, p))
            .collect();
        let straight = path.len().saturating_sub(1);
        // Thick at both ends of every straight piece, an arrow at the two tips.
        let strokes = path.windows(2).enumerate().flat_map(|(i, w)| {
            let (a, b) = (w[0], w[1]);
            let long = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-9);
            let part = CUTTING_LINE_END_MM.min(0.5 * long) / long;
            let along = move |t: f64| [0, 1].map(|k| a[k] + t * (b[k] - a[k]));
            [
                (a, along(part), i == 0),
                (b, along(1.0 - part), i + 1 == straight),
            ]
        });
        for (tip, stroke, arrowed) in strokes {
            let reach = if arrowed { AR_L / one } else { 0.0 };
            let tail = [0, 1].map(|k| tip[k] - reach * arrow[k]);
            let span = |k: usize| {
                let on_axis = [tip[k], stroke[k], tail[k]];
                (
                    on_axis.into_iter().fold(f64::INFINITY, f64::min) - AR_W,
                    on_axis.into_iter().fold(f64::NEG_INFINITY, f64::max) + AR_W,
                )
            };
            let ((x0, x1), (y0, y1)) = (span(0), span(1));
            boxes.push(Rect2 { x0, y0, x1, y1 });
        }
    }
    boxes
}

/// The part's own visible lines in a view, as straight pieces on the sheet.
fn outline_ink(view: &ProjectedView, sheet_h: f64) -> Vec<[[f64; 2]; 2]> {
    let at = |p: [f64; 2]| hole_tag_centre(view, p, sheet_h);
    view.polylines
        .iter()
        .flat_map(|l| l.points.windows(2))
        .map(|w| [at(w[0]), at(w[1])])
        .collect()
}

/// Clear paper between a tag and the part's lines, tried in this order: half
/// a wide line and half a millimetre of air, else bare paper. (Tags of part 008
/// that stood on the edge's axis were printed into its width.)
const HOLE_TAG_LINE_GAPS_MM: [f64; 2] = [1.0, 0.0];

/// Whether none of the lines comes within `gap` of `rect`.
fn clear_of_ink(rect: &Rect2, gap: f64, ink: &[[[f64; 2]; 2]]) -> bool {
    let grown = Rect2 {
        x0: rect.x0 - gap,
        y0: rect.y0 - gap,
        x1: rect.x1 + gap,
        y1: rect.y1 + gap,
    };
    !ink.iter().any(|l| segment_crosses_rect(l, &grown))
}

/// Each tag's own place: the first of [`hole_tag_places`] that crosses no
/// hole's rim, takes no earlier tag's own place and stays inside the view's
/// outline. The outline is the extension lines': "A1, B1" on a hole 6 mm from
/// the part's edge stood out past it, no extension line of a dimension there
/// could pass, and sixteen locations of a benchmark block's FRONT found no
/// lane on A2, A1 or A0. A hole with no such place gets its first place.
///
/// The tag used to be centred on its hole whatever the hole's size: a 3.3 mm
/// hole at 1:2 was printed over by its own tag, and the next one by its
/// neighbour's.
fn hole_tag_homes(
    view: &ProjectedView,
    groups: &[HoleTagGroup],
    letters: Lettering,
    sheet_h: f64,
) -> Vec<Rect2> {
    let rims = hole_tag_rims(view, groups, sheet_h);
    let within = |r: &Rect2| inside_outline(view, sheet_h, r);
    let ink = outline_ink(view, sheet_h);
    let mut homes: Vec<Rect2> = Vec::with_capacity(groups.len());
    for (centre, tag, diameters) in groups {
        let rims_here: Vec<f64> = diameters.iter().map(|d| 0.5 * d * view.scale).collect();
        let places = hole_tag_places(
            hole_tag_centre(view, *centre, sheet_h),
            &rims_here,
            hole_tag_half_extent(tag, letters),
        );
        let untaken = |r: &Rect2| !homes.iter().any(|h| r.intersects(h, 0.2));
        let good = |r: &&Rect2| clear_of_rims(r, &rims) && within(r) && untaken(r);
        let home = HOLE_TAG_LINE_GAPS_MM
            .into_iter()
            .find_map(|gap| {
                places
                    .iter()
                    .find(|r| good(r) && clear_of_ink(r, gap, &ink))
            })
            .or_else(|| places.iter().find(good))
            .or(places.first());
        homes.extend(home);
    }
    homes
}

/// Each tag's own place ([`hole_tag_homes`]) reserved before the
/// dimensions are routed, so their leaders go round it: a tag is tied to its
/// hole, a callout's leader can take another row. Placed after the leaders,
/// the tags of part 115 found every place on and round their holes crossed by
/// radius leaders ('5× R4.1' through 'A9, A10') and were printed on the
/// lines.
fn hole_tag_reservations(drawing: &Drawing, sites: &[HoleSite], sheet_h: f64) -> Vec<Rect2> {
    let Some(view) = drawing.axial_view_idx.and_then(|i| drawing.views.get(i)) else {
        return Vec::new();
    };
    hole_tag_homes(view, &hole_tag_groups(sites), drawing.lettering(), sheet_h)
}

/// Place each tabled hole's tag ("A1") in the axial view, clear of the
/// `obstacles` (every text on the sheet and the hole table), of the other
/// tags, and of every callout's line.
///
/// At the hole first -- its own place ([`hole_tag_homes`]), then the others
/// round its rims -- never across any hole's rim, and never off the part: a tag
/// out there without a leader names nothing. A place no visible line of the part
/// runs through comes first, on a leader if need be; one that a line crosses is
/// taken only when there is no other (part 008: 'A1', 'B1' and 'C2' were printed
/// across the edge of the plate). When the paper there is taken (small holes close
/// together, drawn reduced: holes 14 mm apart are 7 mm apart at 1:2), the tag
/// moves out on a LEADER from the hole's edge: rings of places 3 mm apart (in the small lettering),
/// eight directions each, the first whose tag is clear and inside the frame
/// and whose leader crosses no text. The tag fell back onto the hole
/// regardless, over its neighbour's tag or the view's title, and the sheet
/// reported the overlap; that is now only what is left when no place within
/// ten rings is free, and the overlap is still reported.
pub(crate) fn place_hole_tags(
    axial_view: &ProjectedView,
    axial_idx: usize,
    sites: &[HoleSite],
    sheet_h: f64,
    letters: Lettering,
    frame: Rect2,
    mut obstacles: Vec<Rect2>,
    callout_lines: &[[[f64; 2]; 2]],
) -> Vec<(PlacedHoleTag, SheetItem)> {
    let groups = hole_tag_groups(sites);
    // Each tag's own place at its hole: a tag placed earlier and moved off its
    // own must not take a later tag's (part 115: 'A5, A6' went
    // out onto the place of 'A7, A8', which then found none).
    let hole_places = hole_tag_homes(axial_view, &groups, letters, sheet_h);
    let rims = hole_tag_rims(axial_view, &groups, sheet_h);
    let ink = outline_ink(axial_view, sheet_h);
    let mut out = Vec::new();
    // The leaders of the tags placed so far: a later tag must not sit on one
    // (part 107 at 1:5: A4 was put on A1's leader).
    let mut tag_leaders: Vec<[[f64; 2]; 2]> = Vec::new();
    for (gi, (centre, tag, diameters)) in groups.into_iter().enumerate() {
        let later_places = hole_places.get(gi + 1..).unwrap_or_default();
        let [sx, sy] = hole_tag_centre(axial_view, centre, sheet_h);
        let [half_w, half_h] = hole_tag_half_extent(&tag, letters);
        let rect_at = |cx: f64, cy: f64| Rect2 {
            x0: cx - half_w,
            y0: cy - half_h,
            x1: cx + half_w,
            y1: cy + half_h,
        };
        let inside = |r: &Rect2| {
            r.x0 >= frame.x0 && r.y0 >= frame.y0 && r.x1 <= frame.x1 && r.y1 <= frame.y1
        };
        let free = |r: &Rect2, obstacles: &[Rect2], tag_leaders: &[[[f64; 2]; 2]]| {
            inside(r)
                && clear_of_rims(r, &rims)
                && !obstacles.iter().any(|o| r.intersects(o, 0.2))
                && !tag_leaders.iter().any(|l| segment_crosses_rect(l, r))
                // Nor on a callout's line: a leader leg crossing the bore must
                // not strike through its tag.
                && !callout_lines.iter().any(|l| segment_crosses_rect(l, r))
                // Nor on a later tag's place on its hole.
                && !later_places.iter().any(|o| r.intersects(o, 0.2))
        };
        // At the hole: its own place, then every place round its rim.
        let ring_step = letters.run(HOLE_TAG_LEADER_STEP_MM);
        let rims_here: Vec<f64> = diameters
            .iter()
            .map(|d| 0.5 * d * axial_view.scale)
            .collect();
        let r_hole = rims_here.last().copied().unwrap_or(0.0);
        let on_hole: Vec<[f64; 2]> = hole_places
            .get(gi)
            .copied()
            .into_iter()
            .chain(hole_tag_places([sx, sy], &rims_here, [half_w, half_h]))
            .map(|r| [0.5 * (r.x0 + r.x1), 0.5 * (r.y0 + r.y1)])
            .collect();
        type Spot = ([f64; 2], Option<[[f64; 2]; 2]>);
        // `gap`: the paper wanted between the tag and the part's lines, or none
        // for a place that one crosses.
        let clean = |r: &Rect2, gap: Option<f64>| gap.is_none_or(|gap| clear_of_ink(r, gap, &ink));
        let at_hole = |gap: Option<f64>| -> Option<Spot> {
            on_hole
                .iter()
                .find(|&&[cx, cy]| {
                    let r = rect_at(cx, cy);
                    inside_outline(axial_view, sheet_h, &r)
                        && free(&r, &obstacles, &tag_leaders)
                        && clean(&r, gap)
                })
                .map(|&c| (c, None))
        };
        // Out on a leader from the hole's edge.
        let led_out = |gap: Option<f64>| -> Option<Spot> {
            // A tag centred here on a leader ending `reach` from the hole.
            let on_leader = |[ux, uy]: [f64; 2], reach: f64, c: [f64; 2]| {
                let r = rect_at(c[0], c[1]);
                let leader = [
                    [sx + ux * r_hole, sy + uy * r_hole],
                    [sx + ux * reach, sy + uy * reach],
                ];
                let leader_clear = !obstacles.iter().chain(later_places).any(|o| {
                    let inner = Rect2 {
                        x0: o.x0 + 0.2,
                        y0: o.y0 + 0.2,
                        x1: o.x1 - 0.2,
                        y1: o.y1 - 0.2,
                    };
                    inner.x1 > inner.x0
                        && inner.y1 > inner.y0
                        && segment_crosses_rect(&leader, &inner)
                });
                (free(&r, &obstacles, &tag_leaders) && leader_clear && clean(&r, gap))
                    .then_some((c, Some(leader)))
            };
            let rings = || (1..=HOLE_TAG_LEADER_RINGS).map(|ring| r_hole + ring as f64 * ring_step);
            let round = |n: u32| {
                (0..n).map(move |k| {
                    let a = f64::from(k) * std::f64::consts::TAU / f64::from(n);
                    [a.cos(), a.sin()]
                })
            };
            let first = rings().find_map(|reach| {
                round(8).find_map(|[ux, uy]| {
                    // The tag's centre sits beyond `reach` by its own
                    // half-extent along the direction, so the leader ends on
                    // the tag's edge.
                    let out = reach + (half_w * ux.abs()).max(half_h * uy.abs());
                    on_leader([ux, uy], reach, [sx + ux * out, sy + uy * out])
                })
            });
            // Failing those eight ways, every 15 degrees, with the leader
            // ending on the tag's side, or under or over its middle or an
            // end: a tag naming three bores is 31 mm wide in 3.5 mm letters
            // and steps over the paper it would fit.
            first.or_else(|| {
                rings().find_map(|reach| {
                    round(24).find_map(|[ux, uy]| {
                        let end = [sx + ux * reach, sy + uy * reach];
                        let beside =
                            (ux.abs() > 0.1).then(|| [end[0] + half_w.copysign(ux), end[1]]);
                        let over = (uy.abs() > 0.1).then(|| {
                            [0.0, -0.8, 0.8]
                                .map(|t| [end[0] + t * half_w, end[1] + half_h.copysign(uy)])
                        });
                        beside
                            .into_iter()
                            .chain(over.into_iter().flatten())
                            .find_map(|c| on_leader([ux, uy], reach, c))
                    })
                })
            })
        };
        // A place no line of the part runs through, else one that some do.
        let chosen = HOLE_TAG_LINE_GAPS_MM
            .into_iter()
            .map(Some)
            .chain([None])
            .find_map(|gap| at_hole(gap).or_else(|| led_out(gap)));
        // No place is free: its own place, and the sheet reports the overlap.
        if chosen.is_none() && super::dimensioning::draw_profile_enabled() {
            let blocked_by_lines = on_hole.iter().filter(|&&[cx, cy]| {
                callout_lines
                    .iter()
                    .any(|l| segment_crosses_rect(l, &rect_at(cx, cy)))
            });
            // What rejects each place, on the hole and on the rings: off the
            // frame, on text, on a tag's leader, on a callout's line.
            let mut places: Vec<[f64; 2]> = on_hole.clone();
            for ring in 1..=HOLE_TAG_LEADER_RINGS {
                let reach = r_hole + ring as f64 * ring_step;
                for k in 0..8 {
                    let a = k as f64 * std::f64::consts::FRAC_PI_4;
                    let (ux, uy) = (a.cos(), a.sin());
                    let along = (half_w * ux.abs()).max(half_h * uy.abs());
                    places.push([sx + ux * (reach + along), sy + uy * (reach + along)]);
                }
            }
            let mut why = [0usize; 4];
            for &[cx, cy] in &places {
                let r = rect_at(cx, cy);
                why[0] += usize::from(!inside(&r));
                why[1] += usize::from(obstacles.iter().any(|o| r.intersects(o, 0.2)));
                why[2] += usize::from(tag_leaders.iter().any(|l| segment_crosses_rect(l, &r)));
                why[3] += usize::from(callout_lines.iter().any(|l| segment_crosses_rect(l, &r)));
            }
            eprintln!(
                "[draw-profile]   hole tag '{tag}' has no free place within {HOLE_TAG_LEADER_RINGS} rings ({} of {} places on the hole crossed by callout lines; of {} places: {} off the frame, {} on text, {} on a tag leader, {} on a callout line)",
                blocked_by_lines.count(),
                on_hole.len(),
                places.len(),
                why[0],
                why[1],
                why[2],
                why[3]
            );
        }
        let own_place = on_hole.first().copied().unwrap_or([sx, sy]);
        let (anchor, leader) = chosen.unwrap_or((own_place, None));
        let bbox = rect_at(anchor[0], anchor[1]);
        obstacles.push(bbox);
        tag_leaders.extend(leader);
        out.push((
            PlacedHoleTag {
                text_anchor: anchor,
                tag: tag.clone(),
                owner_view: axial_idx,
                leader,
            },
            SheetItem {
                kind: SheetItemKind::HoleTag,
                bbox,
                owner_view: Some(axial_idx),
                text: Some(tag),
            },
        ));
    }
    out
}

/// Does the segment pass through the open interior of `r`? Exact
/// (Liang-Barsky clipping); a zero-length segment is one point. It sampled 65
/// points along the segment, which steps over a 3.6 mm or 5 mm text box on a leader
/// leg longer than about 230 mm.
pub(crate) fn segment_crosses_rect(seg: &[[f64; 2]; 2], r: &Rect2) -> bool {
    if r.x1 <= r.x0 || r.y1 <= r.y0 {
        return false;
    }
    let [p, q] = *seg;
    let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    // Each pair: (-d, p - lo) and (d, hi - p) per axis.
    for (den, num) in [
        (-dx, p[0] - r.x0),
        (dx, r.x1 - p[0]),
        (-dy, p[1] - r.y0),
        (dy, r.y1 - p[1]),
    ] {
        if den == 0.0 {
            // Parallel to this pair of edges: inside the open slab or never.
            if num <= 0.0 {
                return false;
            }
            continue;
        }
        let t = num / den;
        if den < 0.0 {
            // Entering edge.
            if t > t1 {
                return false;
            }
            t0 = t0.max(t);
        } else {
            // Leaving edge.
            if t < t0 {
                return false;
            }
            t1 = t1.min(t);
        }
    }
    // A segment that only touches the boundary has t0 == t1 on an edge.
    t1 - t0 > 1e-12 || (dx == 0.0 && dy == 0.0)
}

// ── Datum-origin marker placement ─────────────────────────────────────────────

/// Bounding-box half-size of the datum marker glyph (crosshair + circle), mm.
pub(crate) const DATUM_MARKER_HALF_MM: f64 = 3.0;

/// Place the datum-origin marker at the hole table's X/Y reference corner in
/// the axial view.
///
/// The hole table's X/Y columns measure from the part's AABB min corner on
/// the two axes perpendicular to the bore axis (`extract_dimensions` datum
/// contract: "part_corner"). This marker inks that corner — crosshair +
/// circle + a small "0,0" label — so a machinist reading the table can see
/// where X=0, Y=0 sits. The datum corner in AXIAL-VIEW space is the view
/// extent corner corresponding to (perp₀ min, perp₁ min); view-x sign flips
/// per projection (Left and Bottom run one axis backwards).
///
/// Returns `None` when the drawing has no axial view.
pub(crate) fn place_datum_marker(drawing: &Drawing, sheet_h: f64) -> Option<SheetItem> {
    let ax_idx = drawing.axial_view_idx?;
    let view = drawing.views.get(ax_idx)?;
    let ext = &view.extent;
    // View-space datum corner: the projection of the world AABB min corner
    // on the two perpendicular axes. Where the projection negates an axis
    // (Left: view_x = −world_y; Bottom: view_y = −world_y), the world MIN
    // maps to the view MAX.
    let (vx, vy) = match view.projection {
        super::types::ProjectionType::Top => (ext.min_x, ext.min_y),
        super::types::ProjectionType::Front => (ext.min_x, ext.min_y),
        super::types::ProjectionType::Right => (ext.min_x, ext.min_y),
        super::types::ProjectionType::Bottom => (ext.min_x, ext.max_y),
        super::types::ProjectionType::Left => (ext.max_x, ext.min_y),
        _ => (ext.min_x, ext.min_y),
    };
    // A location scheme's rows are measured from its own origin.
    let origin = tabled_hole_sites(drawing)
        .into_iter()
        .filter_map(|s| s.datum.as_ref())
        .find(|d| super::station_graph::is_scheme_dimension(Some(d)))
        .map(|d| d.origin);
    let (vx, vy) = match origin {
        Some(o) => {
            let at = crate::math::Point3::new(o[0], o[1], o[2]);
            let p = super::projection::project_point(view.projection, at);
            (p[0], p[1])
        }
        None => (vx, vy),
    };
    let sx = view.position_mm[0] + vx * view.scale;
    let sy = (sheet_h - view.position_mm[1]) - vy * view.scale;
    Some(SheetItem {
        kind: SheetItemKind::DatumMarker,
        bbox: Rect2 {
            x0: sx - DATUM_MARKER_HALF_MM,
            y0: sy - DATUM_MARKER_HALF_MM,
            x1: sx + DATUM_MARKER_HALF_MM,
            y1: sy + DATUM_MARKER_HALF_MM,
        },
        owner_view: Some(ax_idx),
        text: Some("0,0".to_string()),
    })
}

/// Where the "0,0" of a `DatumMarker` item is written (left end of its
/// baseline), and the paper it takes: down and left of the corner, outside
/// the part. The one place the renderers and the letters placed near it ask.
pub(crate) fn datum_marker_label(item: &SheetItem, letters: Lettering) -> ([f64; 2], Rect2) {
    let [left, down] = letters.datum_label;
    let x = 0.5 * (item.bbox.x0 + item.bbox.x1) - left;
    let y = 0.5 * (item.bbox.y0 + item.bbox.y1) + down;
    let text = item.text.as_deref().unwrap_or_default();
    let paper = Rect2 {
        x0: x,
        y0: y - letters.text,
        x1: x + letters.width(text),
        y1: y,
    };
    ([x, y], paper)
}

// ── Cutting-plane label placement (Task 9) ────────────────────────────────────

/// Place the two "A" letters at the ends of the cutting-plane line in the axial
/// view as `CuttingPlaneLabel` layout items.
///
/// Each label prefers the spot 4 mm beyond the line endpoint (clear of the
/// thick end cap and arrowhead); when that bbox would land on existing ink
/// (`existing` items) it falls through the deterministic candidate list
/// documented at `place_end`.  The font is the sheet's text size, as the view label's
/// font (`Lettering::text`) — ISO practice for section letters.
///
/// Both items are collision-policed through the layout like all other text items.
/// The letter of each DETAIL beside its circle on the parent view
/// ([`super::types::DetailSemantics`]), as `DetailLabel` items: the first of
/// eight places just outside the circle, starting above-right and going round,
/// clear of every text, dimension line, line of the part and other view; the last tried when
/// none is (and the sheet check reports the overlap). The circle's own view
/// is not an obstacle -- the letter sits on the part beside its circle, as
/// ISO 128-3 draws it.
pub(crate) fn place_detail_labels(
    drawing: &Drawing,
    sheet_h: f64,
    existing: &[SheetItem],
    dimensions: &[PlacedDimension],
) -> Vec<SheetItem> {
    let font = drawing.lettering().text;
    let lines: Vec<[[f64; 2]; 2]> = dimensions.iter().flat_map(placed_line_segments).collect();
    let mut placed: Vec<SheetItem> = Vec::new();
    // Each letter with its view and the places tried for it, best first.
    let mut wanted: Vec<(&str, usize, Vec<[f64; 2]>)> = Vec::new();
    let half_width = |letter: &str| letter.chars().count() as f64 * GLYPH_ADVANCE_EM * font * 0.5;
    for d in &drawing.details {
        let Some(view) = drawing.views.get(d.parent_view_idx) else {
            continue;
        };
        let centre = dim_to_sheet(view, sheet_h, d.centre);
        let reach = d.radius * view.scale + 1.0;
        let out = reach + half_width(&d.letter).max(0.5 * font) + 0.5;
        // Above-right first (y grows down the sheet), then round.
        let round = (0..8)
            .map(|k| -std::f64::consts::FRAC_PI_4 + k as f64 * std::f64::consts::FRAC_PI_4)
            .map(|a| [centre[0] + out * a.cos(), centre[1] + out * a.sin()])
            .collect();
        wanted.push((&d.letter, d.parent_view_idx, round));
    }
    for a in &drawing.view_arrows {
        let Some(view) = drawing.views.get(a.on_view_idx) else {
            continue;
        };
        let [tail, tip] = view_arrow_on_sheet(view, sheet_h, a);
        let back = [
            (tail[0] - tip[0]) / VIEW_ARROW_MM,
            (tail[1] - tip[1]) / VIEW_ARROW_MM,
        ];
        let out = 0.5 * font + half_width(&a.letter).max(0.5 * font) + 0.5;
        // Behind the arrow, then beside its tail, then further behind.
        let places = [[1.0, 0.0], [0.0, 1.0], [0.0, -1.0], [2.0, 0.0], [3.0, 0.0]]
            .map(|[b, s]| {
                [
                    tail[0] + out * (b * back[0] - s * back[1]),
                    tail[1] + out * (b * back[1] + s * back[0]),
                ]
            })
            .to_vec();
        wanted.push((&a.letter, a.on_view_idx, places));
    }
    for (letter, owner, places) in wanted {
        let half_w = half_width(letter);
        let bbox_at = |c: [f64; 2]| Rect2 {
            x0: c[0] - half_w,
            y0: c[1] - 0.5 * font,
            x1: c[0] + half_w,
            y1: c[1] + 0.5 * font,
        };
        let part = drawing
            .views
            .get(owner)
            .map(|v| outline_ink(v, sheet_h))
            .unwrap_or_default();
        let collides = |r: &Rect2| {
            lines.iter().any(|l| segment_crosses_rect(l, r))
                || !clear_of_ink(r, 0.5, &part)
                || existing.iter().chain(placed.iter()).any(|it| {
                    let other_view =
                        it.kind == SheetItemKind::ViewGeometry && it.owner_view != Some(owner);
                    let text = matches!(
                        it.kind,
                        SheetItemKind::DimensionText
                            | SheetItemKind::ViewLabel
                            | SheetItemKind::HoleTag
                            | SheetItemKind::NoteText
                            | SheetItemKind::HoleTableText
                            | SheetItemKind::HoleTableBorder
                            | SheetItemKind::CuttingPlaneLabel
                            | SheetItemKind::DetailLabel
                    );
                    (other_view || text) && r.intersects(&it.bbox, -0.5)
                })
        };
        // No clear place: the last one tried, and the verifier reports it.
        let chosen = places
            .iter()
            .map(|&c| bbox_at(c))
            .find(|r| !collides(r))
            .or_else(|| places.last().map(|&c| bbox_at(c)));
        if let Some(bbox) = chosen {
            placed.push(SheetItem {
                kind: SheetItemKind::DetailLabel,
                bbox,
                owner_view: Some(owner),
                text: Some(letter.to_string()),
            });
        }
    }
    placed
}

/// Length of the arrow that names a view, on paper (mm).
pub(crate) const VIEW_ARROW_MM: f64 = 8.0;
/// Air between that arrow's tip and the face it points at (mm).
const VIEW_ARROW_AIR_MM: f64 = 2.0;

/// The two back corners of the arrowhead at `tip` of the line `tail -> tip`.
pub(crate) fn arrow_base(tail: [f64; 2], tip: [f64; 2]) -> [[f64; 2]; 2] {
    let (dx, dy) = (tip[0] - tail[0], tip[1] - tail[1]);
    let l = dx.hypot(dy).max(1e-9);
    let (dx, dy) = (dx / l, dy / l);
    [1.0, -1.0].map(|s| {
        [
            tip[0] - AR_L * dx - s * AR_W * dy,
            tip[1] - AR_L * dy + s * AR_W * dx,
        ]
    })
}

/// The arrow of a view square to a slanted face, on the sheet (y down):
/// `[tail, tip]`.
pub(crate) fn view_arrow_on_sheet(
    view: &ProjectedView,
    sheet_h: f64,
    arrow: &super::types::ViewArrow,
) -> [[f64; 2]; 2] {
    let face = dim_to_sheet(view, sheet_h, arrow.tip);
    let back = |mm: f64| [face[0] - mm * arrow.dir[0], face[1] + mm * arrow.dir[1]];
    [
        back(VIEW_ARROW_AIR_MM + VIEW_ARROW_MM),
        back(VIEW_ARROW_AIR_MM),
    ]
}

/// How far a section letter stands from any text (sheet mm): about a
/// letter's width, so "A" beside "92" is not read as "92 A".
pub(crate) const LETTER_TEXT_CLEAR_MM: f64 = 2.0;

pub(crate) fn place_cutting_plane_labels(
    drawing: &Drawing,
    section: &super::types::SheetSection,
    sheet_h: f64,
    existing: &[SheetItem],
    dimensions: &[PlacedDimension],
) -> Vec<SheetItem> {
    let Some(cpl) = section.line.as_ref() else {
        return Vec::new();
    };
    let Some(ax_view) = drawing.views.get(cpl.ax_view_idx) else {
        return Vec::new();
    };

    let letters = drawing.lettering();
    let font = letters.text;
    // Convert view-space endpoints to sheet space.
    let to_sheet = |p: [f64; 2]| -> [f64; 2] {
        [
            ax_view.position_mm[0] + p[0] * ax_view.scale,
            (sheet_h - ax_view.position_mm[1]) - p[1] * ax_view.scale,
        ]
    };

    let path: Vec<[f64; 2]> = cpl.path().into_iter().map(to_sheet).collect();
    // The unit direction from `a` to `b`, sheet space.
    let run_to = |a: [f64; 2], b: [f64; 2]| {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len = (dx * dx + dy * dy).sqrt().max(1e-9);
        (dx / len, dy / len)
    };

    // The letter is bold: its capital A is about 0.72 em wide.
    let half_w = 0.72 * font * 0.5;

    let bbox_at = |cx: f64, cy: f64| -> Rect2 {
        Rect2 {
            x0: cx - half_w,
            y0: cy - font,
            x1: cx + half_w,
            y1: cy,
        }
    };
    // Collision-fallback (same discipline as view labels): a candidate is
    // rejected when its bbox intersects existing text or geometry ink. The
    // live ring-plate sheet planted an "A" on the TOP view's Ø callout —
    // nudged constants can't fix that class; consulting the layout can.
    // Nor on a dimension's line: the letter was placed after every dimension
    // and checked only against their numbers, and a dimension line ran
    // through it (NIST CTC 03: '211.46' through 'A').
    let lines: Vec<[[f64; 2]; 2]> = dimensions.iter().flat_map(placed_line_segments).collect();
    // A letter beside a number reads as part of it ("92 A" on the bearing
    // block's TOP): text is kept a letter's width away
    // ([`LETTER_TEXT_CLEAR_MM`]); geometry and table borders 0.5 mm
    // (negative tol = clearance, tighter than the verifier's 0.2 mm).
    let collides = |r: &Rect2| -> bool {
        lines.iter().any(|l| segment_crosses_rect(l, r))
            || existing.iter().any(|it| match it.kind {
                SheetItemKind::DimensionText
                | SheetItemKind::ViewLabel
                | SheetItemKind::HoleTag
                | SheetItemKind::NoteText
                | SheetItemKind::CuttingPlaneLabel
                | SheetItemKind::HoleTableText => r.intersects(&it.bbox, -LETTER_TEXT_CLEAR_MM),
                SheetItemKind::ViewGeometry | SheetItemKind::HoleTableBorder => {
                    r.intersects(&it.bbox, -0.5)
                }
                // Its item is the crosshair; the "0,0" stands beside it.
                SheetItemKind::DatumMarker => {
                    r.intersects(&it.bbox, -0.5)
                        || r.intersects(&datum_marker_label(it, letters).1, -LETTER_TEXT_CLEAR_MM)
                }
                _ => false,
            })
    };
    // Candidate anchors per end, deterministic order: walk OUTWARD along
    // the line (4 / 8 / 12 / 16 mm beyond the tip — far enough to clear a
    // full dimension-text lane, which is ~10 mm wide), then perpendicular
    // nudges (±4 mm at 4 mm out, ±4 mm at 12 mm out). First non-colliding
    // candidate wins, then the nearest sideways place in half millimetres; if
    // all collide the legacy 4 mm anchor is used and the
    // verifier reports the overlap.
    let place_end = |tip: [f64; 2], next: [f64; 2]| -> SheetItem {
        // Outward: away from the line's next point; and square to that.
        let (in_dx, in_dy) = run_to(tip, next);
        let (out_dx, out_dy) = (-in_dx, -in_dy);
        let (pdx, pdy) = (-in_dy, in_dx);
        let at = |out: f64, perp: f64| -> [f64; 2] {
            [
                tip[0] + out * out_dx + perp * pdx,
                tip[1] + out * out_dy + perp * pdy,
            ]
        };
        // The steps are the small lettering's: a taller lane needs longer ones.
        let candidates = [
            [4.0, 0.0],
            [8.0, 0.0],
            [12.0, 0.0],
            [16.0, 0.0],
            [4.0, 4.0],
            [4.0, -4.0],
            [12.0, 4.0],
            [12.0, -4.0],
            // Wider side-steps: a round part stacks several centred
            // diameter labels right where the line ends (Ø bore, PCD, OD),
            // and a ±4 mm nudge stays inside an 11 mm label.
            [4.0, 8.0],
            [4.0, -8.0],
            [4.0, 12.0],
            [4.0, -12.0],
        ]
        .map(|[out, perp]: [f64; 2]| at(letters.run(out), letters.run(perp)));
        // Failing those, sideways in half millimetres: a ladder of locations
        // beside the line's end leaves gaps between its extension lines
        // that the steps above can all miss.
        let sideways = (0..=24)
            .map(|i| 4.0 + 0.5 * f64::from(i))
            .flat_map(|perp| [perp, -perp])
            .map(|perp| at(letters.run(4.0), letters.run(perp)));
        let chosen = candidates
            .into_iter()
            .chain(sideways)
            .find(|c| !collides(&bbox_at(c[0], c[1])))
            .unwrap_or(candidates[0]);
        SheetItem {
            kind: SheetItemKind::CuttingPlaneLabel,
            bbox: bbox_at(chosen[0], chosen[1]),
            owner_view: Some(cpl.ax_view_idx),
            text: Some(section.letter.clone()),
        }
    };

    match path.as_slice() {
        [p0, next, ..] => {
            let before = path[path.len() - 2];
            vec![
                place_end(*p0, *next),
                place_end(path[path.len() - 1], before),
            ]
        }
        _ => Vec::new(),
    }
}

// ── GD&T annotation placement (Task 6) ────────────────────────────────────────

/// Internal horizontal padding inside each FCF cell, mm.
pub(crate) const GDT_CELL_PAD_MM: f64 = 1.0;

/// A feature control frame's size on the paper `(width, height)`, mm: one
/// cell per token, one row.
pub(crate) fn fcf_frame_size(fcf: &super::types::PlacedFcfBlock, letters: Lettering) -> (f64, f64) {
    let w = letters.width(&fcf.full_text())
        + 2.0 * GDT_CELL_PAD_MM * (1 + fcf.datum_labels.len().max(1)) as f64;
    (w, letters.gdt_frame)
}

/// Place GD&T datum symbols and FCF blocks from `drawing.datum_symbols` and
/// `drawing.fcf_blocks` as [`SheetItem`]s.
///
/// # Placement strategy
///
/// Each datum symbol and each FCF block is placed via a two-phase candidate
/// ladder: Phase 1 tries the stored `anchor` (the sheet-space position
/// computed at drawing-build time by `attach_gdt_annotations`) plus four
/// close-range cardinal offsets; Phase 2 — needed because two annotations
/// whose feature origins coincide (e.g. a coaxial hub flange's bottom-face
/// plane origin and bore-axis origin are the SAME 3D point, so both resolve
/// to the same view and the same anchor) can have every Phase-1 candidate
/// still fall inside the owner view's own ViewGeometry silhouette — tries
/// candidates anchored OUTSIDE that view's geometry rect (above / below /
/// left / right of it). Collision is checked against already-placed items
/// using the same `LABEL_TOL` as view labels. If every candidate in both
/// phases collides, the stored `anchor` is used as-is (the verifier will
/// report the overlap honestly — same discipline as view labels).
///
/// # Stored annotations only
///
/// This function reads `drawing.datum_symbols` and `drawing.fcf_blocks`
/// verbatim.  It does NOT auto-generate annotations from the GDT sidecar.
/// Dangling targets were already filtered out at build time (they are absent
/// from the lists).  A fresh `Drawing::new()` with empty lists produces no
/// GDT items — this is correct and by design.
pub(crate) fn place_gdt_annotations(drawing: &Drawing, existing: &[SheetItem]) -> Vec<SheetItem> {
    let letters = drawing.lettering();
    let mut result: Vec<SheetItem> = Vec::new();

    // Collision check against existing items + newly-placed GDT items.
    let collides = |bbox: &Rect2, extra: &[SheetItem]| -> bool {
        existing
            .iter()
            .chain(extra.iter())
            .filter(|it| {
                matches!(
                    it.kind,
                    SheetItemKind::ViewGeometry
                        | SheetItemKind::ViewLabel
                        | SheetItemKind::DimensionText
                        | SheetItemKind::TitleBlock
                        | SheetItemKind::HoleTag
                        | SheetItemKind::HoleTableText
                        | SheetItemKind::NoteText
                        | SheetItemKind::CuttingPlaneLabel
                        | SheetItemKind::DetailLabel
                        | SheetItemKind::DatumSymbol
                        | SheetItemKind::FcfBlock
                )
            })
            .any(|it| bbox.intersects(&it.bbox, LABEL_TOL))
    };

    // A datum symbol whose feature carries a frame stands ON that frame
    // (ISO 5459) and is placed with it, after the frames; the others stand on
    // their feature, placed first.
    let hosts: Vec<Option<usize>> = (0..drawing.datum_symbols.len())
        .map(|i| datum_host(drawing, i))
        .collect();

    // ── Datum symbols ────────────────────────────────────────────────────
    for (di, sym) in drawing.datum_symbols.iter().enumerate() {
        if hosts[di].is_some() {
            continue;
        }
        // The stored anchor is the sheet-space centre of the boxed letter.
        // Candidate positions: stored anchor (primary), then four cardinal
        // offsets of `Lettering::gdt_box_half * 3` mm for collision fallback.
        let [ax, ay] = sym.anchor;
        let half = letters.gdt_box_half;
        let step = half * 3.0;
        let bbox_at = |cx: f64, cy: f64| -> Rect2 {
            Rect2 {
                x0: cx - half,
                y0: cy - half,
                x1: cx + half,
                y1: cy + half,
            }
        };

        // Phase 1: stored anchor + four cardinal offsets (legacy).
        let phase1: [[f64; 2]; 5] = [
            [ax, ay],
            [ax, ay - step],
            [ax + step, ay],
            [ax, ay + step],
            [ax - step, ay],
        ];

        // Phase 2: candidates anchored OUTSIDE the owner view's geometry rect
        // — mirrors the `FcfBlock` ladder below. Needed because two datums
        // whose feature origins coincide (e.g. a coaxial hub flange: the
        // bottom face's plane origin and the bore's axis origin are the SAME
        // 3D point) resolve to the SAME view and the SAME anchor. Phase 1
        // alone can never separate them: every close-range candidate still
        // sits inside the (typically much larger) ViewGeometry silhouette,
        // so it is rejected regardless of which sibling datum got there
        // first, and both fall back to the identical raw anchor.
        let geo_rect = existing.iter().find(|it| {
            it.kind == SheetItemKind::ViewGeometry && it.owner_view == Some(sym.owner_view)
        });
        let phase2: Vec<[f64; 2]> = match geo_rect {
            Some(gr) => vec![
                // Above the view, left-aligned to its geometry rect.
                [gr.bbox.x0 + half, gr.bbox.y0 - LABEL_GAP - half],
                // Below the view.
                [gr.bbox.x0 + half, gr.bbox.y1 + LABEL_GAP + half],
                // Right of the view.
                [gr.bbox.x1 + LABEL_GAP + half, gr.bbox.y0 + half],
                // Left of the view.
                [gr.bbox.x0 - LABEL_GAP - half, gr.bbox.y0 + half],
            ],
            None => Vec::new(),
        };

        let chosen = phase1
            .iter()
            .chain(phase2.iter())
            .find(|&&[cx, cy]| !collides(&bbox_at(cx, cy), &result))
            .copied()
            .unwrap_or([ax, ay]);
        let [cx, cy] = chosen;
        result.push(SheetItem {
            kind: SheetItemKind::DatumSymbol,
            bbox: bbox_at(cx, cy),
            owner_view: Some(sym.owner_view),
            text: Some(sym.label.clone()),
        });
    }

    // ── FCF blocks ───────────────────────────────────────────────────────
    for (fi, fcf) in drawing.fcf_blocks.iter().enumerate() {
        let full = fcf.full_text();
        let (text_w, block_h) = fcf_frame_size(fcf, letters);
        // A frame that carries a datum symbol needs room for it on top.
        let carries_datum = hosts.contains(&Some(fi));

        // Primary position: stored anchor (top-left of the glyph cell).
        let [ax, ay] = fcf.anchor;

        let frame_at = |x0: f64, y0: f64| -> Rect2 {
            Rect2 {
                x0,
                y0,
                x1: x0 + text_w,
                y1: y0 + block_h,
            }
        };
        // What the ladder keeps clear: the frame, and the datum symbol it
        // carries.
        let bbox_at = |x0: f64, y0: f64| -> Rect2 {
            let f = frame_at(x0, y0);
            if carries_datum {
                let d = hosted_datum_box(&f, letters);
                Rect2 { y0: d.y0, ..f }
            } else {
                f
            }
        };

        // ── Candidate ladder ─────────────────────────────────────────────
        // The primary anchor may be degenerate (e.g. when the face normal
        // projects to zero-length in the chosen view — a Z-normal face in
        // the TOP view — making the standoff in `attach_gdt_annotations`
        // collapse to zero, placing the FCF at the same sheet point as the
        // datum symbol for the same face).  The ladder must escape both the
        // datum symbol (already in `result`) AND any view geometry by
        // including candidates anchored OUTSIDE the owner view's geometry rect.
        //
        // Phase 1: stored anchor + three close-range offsets (legacy).
        let step = block_h + 2.0;
        let phase1: &[[f64; 2]] = &[
            [ax, ay],
            [ax, ay - step],
            [ax, ay + step],
            [ax + text_w + 4.0, ay],
        ];

        // Phase 2: candidates anchored to the OUTSIDE of the owner view's
        // geometry rect — guaranteed clear of view geometry and far enough
        // from a centrally-placed datum symbol that they escape that too.
        // `LABEL_GAP` (2 mm) matches the standard standoff used by view labels.
        let geo_rect = existing.iter().find(|it| {
            it.kind == SheetItemKind::ViewGeometry && it.owner_view == Some(fcf.owner_view)
        });
        let phase2: Vec<[f64; 2]> = match geo_rect {
            Some(gr) => vec![
                // Above the view — FCF bottom at gr.y0 − LABEL_GAP.
                [gr.bbox.x0, gr.bbox.y0 - LABEL_GAP - block_h],
                // Below the view.
                [gr.bbox.x0, gr.bbox.y1 + LABEL_GAP],
                // Right of the view.
                [gr.bbox.x1 + LABEL_GAP, gr.bbox.y0],
                // Left of the view (right-aligned to the view's left edge).
                [gr.bbox.x0 - text_w - LABEL_GAP, gr.bbox.y0],
            ],
            None => Vec::new(),
        };

        // Phase 3: further rows stacked above and below the view and down
        // its right side -- several frames on one view (the wing rib's two
        // "⌖ 0.10 A B" frames, 2026-11-19) used up Phases 1 and 2 and the
        // next fell back onto the raw anchor, on top of the first.
        let phase3: Vec<[f64; 2]> = match geo_rect {
            Some(gr) => (1..=12)
                .flat_map(|k| {
                    let k = k as f64;
                    [
                        [gr.bbox.x0, gr.bbox.y0 - LABEL_GAP - block_h - k * step],
                        [gr.bbox.x0, gr.bbox.y1 + LABEL_GAP + k * step],
                        [gr.bbox.x1 + LABEL_GAP, gr.bbox.y0 + k * step],
                    ]
                })
                .collect(),
            None => Vec::new(),
        };

        // A frame a layout verb put by hand goes exactly there
        // (`Drawing::gdt_placements`); the verb checked it clear when it was
        // put, and the layout check reports it if it no longer is.
        let placed_by_hand = fcf
            .placement_key()
            .and_then(|k| drawing.gdt_placements.get(&k))
            .map(|p| p.anchor);
        // Try Phase 1 candidates first, then Phase 2, then Phase 3.
        let chosen = placed_by_hand
            .or_else(|| {
                phase1
                    .iter()
                    .chain(phase2.iter())
                    .chain(phase3.iter())
                    .find(|&&[x0, y0]| !collides(&bbox_at(x0, y0), &result))
                    .copied()
            })
            // Last resort: the nearest row down from the anchor that is at
            // least clear of every GD&T symbol already placed. It may sit on
            // other ink (the layout check then reports it), but two frames
            // printed on one another are unreadable whatever else is there.
            .unwrap_or_else(|| {
                let mut y = ay;
                for _ in 0..200 {
                    let b = bbox_at(ax, y);
                    if !result.iter().any(|it| b.intersects(&it.bbox, LABEL_TOL)) {
                        break;
                    }
                    y += step;
                }
                [ax, y]
            });

        let [x0, y0] = chosen;
        result.push(SheetItem {
            kind: SheetItemKind::FcfBlock,
            bbox: frame_at(x0, y0),
            owner_view: Some(fcf.owner_view),
            text: Some(full),
        });
    }

    // ── Datum symbols standing on their feature's frame ──────────────────
    // On the frame's top edge at its left end (the right end when the left
    // is taken); wherever the frame went -- by the ladder or by a layout
    // verb -- the symbol goes with it.
    for (di, sym) in drawing.datum_symbols.iter().enumerate() {
        let Some(host) = hosts[di] else {
            continue;
        };
        let Some(frame) = result
            .iter()
            .filter(|it| it.kind == SheetItemKind::FcfBlock)
            .nth(host)
            .map(|it| it.bbox)
        else {
            continue;
        };
        let left = hosted_datum_box(&frame, letters);
        let shift = (frame.x1 - frame.x0) - 2.0 * letters.gdt_box_half;
        let right = Rect2 {
            x0: left.x0 + shift,
            x1: left.x1 + shift,
            ..left
        };
        let bbox = if collides(&left, &result) && !collides(&right, &result) {
            right
        } else {
            left
        };
        result.push(SheetItem {
            kind: SheetItemKind::DatumSymbol,
            bbox,
            owner_view: Some(sym.owner_view),
            text: Some(sym.label.clone()),
        });
    }

    result
}

// ── Dimension placement ────────────────────────────────────────────────────────

/// Map a view-space point to SVG sheet coordinates.
pub(crate) fn dim_to_sheet(view: &ProjectedView, sheet_h: f64, p: [f64; 2]) -> [f64; 2] {
    [
        view.position_mm[0] + p[0] * view.scale,
        (sheet_h - view.position_mm[1]) - p[1] * view.scale,
    ]
}

/// How close (sheet mm) ink must come to an extension line's own line to be
/// ink it starts from: a point on the line, not one beside it.
const FOOT_TOL_MM: f64 = 0.05;

/// Is `d` a diameter or pitch circle stated in the view that looks along its
/// axis -- where its feature is a circle?
pub(crate) fn diameter_on_circle_view(
    view: &ProjectedView,
    d: &crate::drawing::dimensioning::Dimension2d,
) -> bool {
    matches!(d.kind.as_str(), "diameter" | "pcd")
        && match (
            d.axis3,
            crate::drawing::dimensioning::view_dir(&view.projection),
        ) {
            (Some(ax), Some(vd)) => (ax[0] * vd[0] + ax[1] * vd[1] + ax[2] * vd[2]).abs() > 0.99,
            _ => false,
        }
}

/// How many of a linear dimension's two ends lie on VISIBLE ink of the faces
/// it names in `view` ([`InkIndex::across`] at each end's extension
/// line). `None` when the view carries no hidden-line provenance (a view
/// projected without HLR cannot tell visible from hidden), or the dimension
/// names no faces.
pub(crate) fn ends_on_visible_ink(
    view: &ProjectedView,
    sheet_h: f64,
    index: Option<&InkIndex>,
    d: &crate::drawing::dimensioning::Dimension2d,
) -> Option<usize> {
    let ix = index?;
    if d.entities.is_empty() {
        return None;
    }
    let a = dim_to_sheet(view, sheet_h, d.a);
    let b = dim_to_sheet(view, sheet_h, d.b);
    let horizontal = (a[0] - b[0]).abs() >= (a[1] - b[1]).abs();
    let ai = if horizontal { 0 } else { 1 };
    Some(
        [a[ai], b[ai]]
            .iter()
            .filter(|&&along| {
                !ix.across(view, sheet_h, &d.entities, horizontal, along)
                    .is_empty()
            })
            .count(),
    )
}

/// Bucket width (sheet mm) of [`InkIndex`].
const INK_BUCKET_MM: f64 = 2.0;

/// A view's VISIBLE polylines and circles on the sheet, bucketed by x and by
/// y, built once per placement of the view's dimensions: an extension line's
/// feet ([`InkIndex::feet`]) read only the ink near its line, not every
/// segment of the view for every end of every dimension (a 300-face part's
/// sheet went from 9 s to over 3 minutes reading them all).
pub(crate) struct InkIndex {
    /// Sheet-space segments with the index of their polyline.
    segs: Vec<([f64; 2], [f64; 2], usize)>,
    /// `[by x, by y]`: bucket -> segment indices whose range covers it.
    buckets: [std::collections::HashMap<i64, Vec<usize>>; 2],
}

impl InkIndex {
    /// The index of `view`'s visible ink. `None` when the view carries no
    /// hidden-line provenance: a view projected without HLR cannot tell
    /// visible ink from hidden, so no foot is read from it.
    pub(crate) fn of(view: &ProjectedView, sheet_h: f64) -> Option<Self> {
        if view.polyline_sources.is_empty() {
            return None;
        }
        let mut segs = Vec::new();
        let mut buckets: [std::collections::HashMap<i64, Vec<usize>>; 2] = Default::default();
        let key = |v: f64| (v / INK_BUCKET_MM).floor() as i64;
        for (i, pl) in view.polylines.iter().enumerate() {
            for w in pl.points.windows(2) {
                let p = dim_to_sheet(view, sheet_h, w[0]);
                let q = dim_to_sheet(view, sheet_h, w[1]);
                let si = segs.len();
                segs.push((p, q, i));
                for (axis, map) in buckets.iter_mut().enumerate() {
                    let (lo, hi) = (p[axis].min(q[axis]), p[axis].max(q[axis]));
                    for k in key(lo - FOOT_TOL_MM)..=key(hi + FOOT_TOL_MM) {
                        map.entry(k).or_default().push(si);
                    }
                }
            }
        }
        Some(InkIndex { segs, buckets })
    }

    /// Every indexed segment (sheet mm).
    fn segments(&self) -> impl Iterator<Item = [[f64; 2]; 2]> + '_ {
        self.segs.iter().map(|&(p, q, _)| [p, q])
    }

    /// Where the VISIBLE ink of `faces` meets the extension line at `along`
    /// (sheet mm): for a `horizontal` dimension the line `x = along`, else
    /// `y = along`; the result is the across coordinates (y, else x) of every
    /// visible polyline of those faces crossing, touching or lying on that line,
    /// and of every visible circle of them it cuts. With `faces` empty (an
    /// overall extent names none) every visible polyline counts. Only the
    /// segments bucketed at `along` are read.
    pub(crate) fn across(
        &self,
        view: &ProjectedView,
        sheet_h: f64,
        faces: &[u32],
        horizontal: bool,
        along: f64,
    ) -> Vec<f64> {
        let named = |fs: &[u32]| faces.is_empty() || fs.iter().any(|f| faces.contains(f));
        let (ai, ci) = if horizontal { (0, 1) } else { (1, 0) };
        let mut out = Vec::new();
        let k = (along / INK_BUCKET_MM).floor() as i64;
        for &si in self.buckets[ai].get(&k).into_iter().flatten() {
            let (p, q, pi) = self.segs[si];
            let ok = faces.is_empty()
                || view
                    .polyline_sources
                    .get(pi)
                    .is_some_and(|src| named(&src.face_ids));
            if !ok {
                continue;
            }
            let (pa, qa) = (p[ai] - along, q[ai] - along);
            if pa.abs() <= FOOT_TOL_MM {
                out.push(p[ci]);
            }
            if qa.abs() <= FOOT_TOL_MM {
                out.push(q[ci]);
            }
            if (pa < -FOOT_TOL_MM && qa > FOOT_TOL_MM) || (pa > FOOT_TOL_MM && qa < -FOOT_TOL_MM) {
                let t = pa / (pa - qa);
                out.push(p[ci] + t * (q[ci] - p[ci]));
            }
        }
        for c in view.circles.iter().filter(|c| named(&c.face_ids)) {
            let centre = dim_to_sheet(view, sheet_h, [c.cx, c.cy]);
            let r = c.r * view.scale.abs();
            let off = along - centre[ai];
            if off.abs() <= r + FOOT_TOL_MM {
                let half = (r * r - off * off).max(0.0).sqrt();
                out.push(centre[ci] - half);
                out.push(centre[ci] + half);
            }
        }
        out
    }

    /// The feet of an extension line at `along`: the visible ink of the
    /// dimension's own `faces`, else -- its faces show no visible ink on that
    /// line (a hidden feature) -- any visible ink there, so the line starts
    /// at the part, never in empty paper.
    fn feet(
        &self,
        view: &ProjectedView,
        sheet_h: f64,
        faces: &[u32],
        horizontal: bool,
        along: f64,
    ) -> Vec<f64> {
        let own = self.across(view, sheet_h, faces, horizontal, along);
        if own.is_empty() && !faces.is_empty() {
            self.across(view, sheet_h, &[], horizontal, along)
        } else {
            own
        }
    }
}

/// The angular dimension of an angle measured from an end face
/// ([`super::cone_angles::END_FACE_REFERENCE`]): vertex `a`, the corner where
/// the bevel's side line meets the end face, and `b` a point further along
/// that side line (sheet space, [`super::dimensioning::project_records`]).
/// One extension line continues the end face's line past the corner, the
/// other the bevel's side line; the arc about the corner runs between them
/// with its arrowheads on them, and the number stands beyond the end face's
/// line, clear of the part. A slanted face's angle ([`super::slants`]) is
/// drawn the same way, from the principal direction through its end.
///
/// `None` -- the angle takes a leader -- for any other angle, a view that
/// does not show the end face edge-on, or one in which the two lines do not
/// make the stated angle: the arc is never drawn sweeping another angle than
/// its number.
///
/// The arc is drawn at [`ANGLE_ARC_RADIUS_MM`] with its number beyond the
/// first line; where that is `blocked` (a title, a drawn line or the frame in
/// its way) it is drawn wider, then with its number beyond the second line.
/// All blocked: `None`, and it is led out on a leader like any callout.
fn angular_dimension(
    view: &ProjectedView,
    sheet_h: f64,
    letters: Lettering,
    d: &crate::drawing::dimensioning::Dimension2d,
    a: [f64; 2],
    b: [f64; 2],
    owner: usize,
    blocked: &dyn Fn(&PlacedDimension) -> bool,
) -> Option<PlacedDimension> {
    for beyond_second in [false, true] {
        for widen in ANGLE_ARC_WIDER {
            let r = ANGLE_ARC_RADIUS_MM * widen;
            let pd =
                angular_dimension_at(view, sheet_h, letters, d, a, b, owner, r, beyond_second)?;
            if !blocked(&pd) {
                return Some(pd);
            }
        }
    }
    None
}

/// [`angular_dimension`] with its arc at radius `r` and its number beyond the
/// second line instead of the first when `beyond_second`.
#[allow(clippy::too_many_arguments)]
fn angular_dimension_at(
    view: &ProjectedView,
    sheet_h: f64,
    letters: Lettering,
    d: &crate::drawing::dimensioning::Dimension2d,
    a: [f64; 2],
    b: [f64; 2],
    owner: usize,
    r: f64,
    beyond_second: bool,
) -> Option<PlacedDimension> {
    use crate::math::Point3;
    if d.kind != "angle" {
        return None;
    }
    let reference = d.datum.as_ref().filter(|r| {
        r.kind == super::cone_angles::END_FACE_REFERENCE || r.kind == super::slants::SLANT_REFERENCE
    })?;
    let unit = |v: [f64; 2]| -> Option<[f64; 2]> {
        let n = v[0].hypot(v[1]);
        (n > 1e-9).then(|| [v[0] / n, v[1] / n])
    };
    // The end face's line runs through the corner and the end face's centre
    // on the axis; outward is from the axis to the corner.
    let o = reference.origin;
    let centre = dim_to_sheet(
        view,
        sheet_h,
        super::projection::project_point(view.projection, Point3::new(o[0], o[1], o[2])),
    );
    let u = unit([a[0] - centre[0], a[1] - centre[1]])?;
    let side = [b[0] - a[0], b[1] - a[1]];
    let side_len = side[0].hypot(side[1]);
    let g = unit(side)?;
    let sweep = (u[0] * g[0] + u[1] * g[1]).clamp(-1.0, 1.0).acos();
    if (sweep.to_degrees() - d.value).abs() > ANGLE_ARC_AGREEMENT_DEG {
        return None;
    }
    let turn = if u[0] * g[1] - u[1] * g[0] >= 0.0 {
        1.0
    } else {
        -1.0
    };
    let start = u[1].atan2(u[0]);
    let at = |t: f64, rad: f64| [a[0] + rad * t.cos(), a[1] + rad * t.sin()];
    let points: Vec<[f64; 2]> = (0..=ANGLE_ARC_CHORDS)
        .map(|i| at(start + turn * sweep * i as f64 / ANGLE_ARC_CHORDS as f64, r))
        .collect();
    let end = start + turn * sweep;
    // Each arrowhead's tip on its extension line, its body along the arc.
    let tangent = |t: f64| [-t.sin() * turn, t.cos() * turn];
    let t0 = tangent(start);
    let t1 = tangent(end);
    let along = |dir: [f64; 2], from: f64, to: f64| -> [[f64; 2]; 2] {
        [
            [a[0] + dir[0] * from, a[1] + dir[1] * from],
            [a[0] + dir[0] * to, a[1] + dir[1] * to],
        ]
    };
    // The end face's line: from a gap off the corner to past the arc. The
    // bevel's side line is drawn ink up to `b` already; its extension starts
    // a gap beyond it (and is empty when the arc meets the side line
    // itself).
    let ext0 = along(u, GAP, r + EXT);
    let ext1 = if side_len + GAP < r + EXT {
        along(g, side_len + GAP, r + EXT)
    } else {
        along(g, r + EXT, r + EXT)
    };
    // The number stands on the far side of the end face's line, over the
    // arc's first end: the end face is the part's end, so beyond its line
    // there is no part (inside the angle the number would sit over the
    // view, among the flange or hub behind the bevel).
    let (line, away) = if beyond_second {
        (g, [-g[1] * turn, g[0] * turn])
    } else {
        (u, [u[1] * turn, -u[0] * turn])
    };
    let text_w = letters.width(&d.label);
    let half_across = 0.5 * (away[0].abs() * text_w + away[1].abs() * letters.text);
    let off = TGAP + half_across;
    let text_centre = [
        a[0] + line[0] * r + away[0] * off,
        a[1] + line[1] * r + away[1] * off,
    ];
    Some(PlacedDimension {
        line: [a, a],
        ext: [ext0, ext1],
        arrows: [
            ArrowSpec {
                tip: *points.first()?,
                dir: t0,
            },
            ArrowSpec {
                tip: *points.last()?,
                dir: [-t1[0], -t1[1]],
            },
        ],
        text_anchor: [text_centre[0], text_centre[1] + 0.5 * letters.text],
        text_rot_deg: 0.0,
        label: d.label.clone(),
        dim_id: d.id.clone(),
        owner_view: owner,
        stack: None,
        boxed: false,
        ext_breaks: Default::default(),
        ordinate: false,
        inspection: false,
        lettering: letters,
        arc: Some(DimArc {
            centre: a,
            radius: r,
            points,
        }),
    })
}

/// Place all dimension callouts for one view in sheet space.
///
/// This is the **single implementation** of the Lin-sort stacking logic
/// (Lettering::standoff / Lettering::lane_pitch / TGAP). Both the SVG renderer (`svg.rs`) and the
/// quality verifier (`verify.rs`) consume `PlacedDimension` produced here
/// — neither re-computes placement.
///
/// Horizontal extents are stacked below the part (increasing sheet-y).
/// Vertical extents are stacked to the left (decreasing sheet-x).
/// Angle / point callouts become leader-free `PlacedDimension` entries
/// with degenerate (zero-length) `line` / `ext` / arrows positioned at
/// the label anchor — the renderer skips drawing lines/arrows for those.
///
/// # Tabled-position AND tabled-diameter suppression (D2 fix)
///
/// When `tabled_face_ids` is non-empty, every dimension with
/// `kind == "position"` OR `kind == "diameter"` whose faces are all within
/// `tabled_face_ids` is DROPPED from the general dimension stack. Positions
/// are represented in the hole table's X/Y columns and tag callouts;
/// diameters are represented in the hole table's Ø column keyed to the same
/// tag. Rendering either again as a stacked dim line would be redundant and
/// — for diameters specifically — actively harmful: `extract_dimensions`
/// anchors a diameter callout's span across the FEATURE (e.g. a Ø12 hole),
/// so at typical drawing scale the span is a few sheet-mm while its label
/// ("Ø12.00") is wider than that, and the extension lines land nowhere near
/// the circle they describe (2026-08 finding D2: "Ø12.00mm parked below the
/// TOP view, extension lines that do not visually connect to the circle").
/// A leader-with-callout was the other drafting-standard option; table
/// delegation was chosen because the hole table already carries the full
/// Ø + X + Y + depth row per tag, making a floating diameter dim strictly
/// redundant, and because it reuses the exact suppression architecture
/// already proven for positions rather than adding new leader-routing /
/// collision-avoidance machinery.
///
/// # Untabled positions
///
/// A position the hole table does not state (a boss, a notch's centre) is
/// drawn as a dimension from its datum edge like any other; several from one
/// edge stack as an ISO 129-1 baseline (one shared extension line, smallest
/// nearest the part). They used to be drawn only when a view had three or
/// more, which left a lone boss located by nothing.
///
/// # Lanes, and room
///
/// Parallel dimensions share a lane when their spans (and labels) do not
/// overlap -- a chain -- and take the next lane out when they do, smallest
/// span nearest the part. A lane is used only where the dimension's line and
/// label stay inside the frame and off `obstacles`; a dimension with no such
/// lane is NOT placed, and the sheet certificate reports it by name
/// ([`super::completeness`]) rather than the sheet printing it over a view.
pub(crate) fn place_dimensions(
    view: &ProjectedView,
    sheet_h: f64,
    letters: Lettering,
    owner: usize,
    tabled_face_ids: &std::collections::HashSet<u32>,
) -> Vec<PlacedDimension> {
    place_dimensions_in_frame(view, sheet_h, letters, owner, tabled_face_ids, None)
}

/// [`place_dimensions`], knowing the drawing frame `[x0, y0, x1, y1]` (sheet
/// mm), so a hole-callout leader is routed inside it. Both defects this
/// guards were found by looking at a sheet: a `4× Ø6.60 THRU ⌴ Ø11.00 ↧ 6.80`
/// callout on a left-hand hole near the frame's left edge was drawn over the
/// border and off it, and a 45° leg from a hole near the middle of a view ran
/// off the top of the sheet before it cleared the view's side.
pub(crate) fn place_dimensions_in_frame(
    view: &ProjectedView,
    sheet_h: f64,
    letters: Lettering,
    owner: usize,
    tabled_face_ids: &std::collections::HashSet<u32>,
    frame: Option<[f64; 4]>,
) -> Vec<PlacedDimension> {
    place_dimensions_routed(
        view,
        sheet_h,
        letters,
        owner,
        tabled_face_ids,
        frame,
        &[],
        &[],
        &super::dimension_edit::DimensionEdits::new(),
        crate::units::LengthUnit::default(),
    )
}

/// [`place_dimensions_in_frame`], also keeping each hole-callout leader's
/// shoulder and text off `obstacles` (other views' geometry and titles): the
/// shoulder row is moved up, then down, one text row at a time until it is
/// clear. Found by looking: three pattern callouts on TOP printed over
/// SECTION A-A in the next column.
///
/// `ink_lines` are the lines (dimension lines, leader legs and shoulders) of
/// the callouts already placed on the sheet: no text of this view is put on
/// one, the way `verify_drawing` polices it.
///
/// `edits` is what was authored on the sheet's dimensions
/// ([`super::dimension_edit`]), `unit` the sheet's document unit: a
/// suppressed dimension is not placed, every other is placed with its
/// authored tolerance and text in its label, and a dimension that was
/// dragged is moved by its recorded shift AFTER the automatic placement (the
/// rest of the stack is laid out as if it had not moved; an overlap the move
/// causes is kept and reported by `verify_drawing`, never refused).
#[allow(clippy::too_many_arguments)]
pub(crate) fn place_dimensions_routed(
    view: &ProjectedView,
    sheet_h: f64,
    letters: Lettering,
    owner: usize,
    tabled_face_ids: &std::collections::HashSet<u32>,
    frame: Option<[f64; 4]>,
    obstacles: &[Rect2],
    ink_lines: &[[[f64; 2]; 2]],
    edits: &super::dimension_edit::DimensionEdits,
    unit: crate::units::LengthUnit,
) -> Vec<PlacedDimension> {
    place_dimensions_among(
        view,
        sheet_h,
        letters,
        owner,
        tabled_face_ids,
        frame,
        obstacles,
        ink_lines,
        edits,
        unit,
        &[],
    )
}

/// [`place_dimensions_routed`], knowing where the views laid out AFTER this
/// one stand (`later_views`, their geometry in sheet mm). The band under a
/// view holds its level dimensions' lanes; a view standing above this one
/// that has not been laid out yet will put its lanes in the gap between the
/// two, so a leader of this view is led out through its top edge, into that
/// gap, only as a last resort. Found on NIST CTC 03: two radius leaders of
/// FRONT took the gap under TOP, and TOP's "211.46" found no lane.
#[allow(clippy::too_many_arguments)]
pub(crate) fn place_dimensions_among(
    view: &ProjectedView,
    sheet_h: f64,
    letters: Lettering,
    owner: usize,
    tabled_face_ids: &std::collections::HashSet<u32>,
    frame: Option<[f64; 4]>,
    obstacles: &[Rect2],
    ink_lines: &[[[f64; 2]; 2]],
    edits: &super::dimension_edit::DimensionEdits,
    unit: crate::units::LengthUnit,
    later_views: &[Rect2],
) -> Vec<PlacedDimension> {
    let place = |edge_exits: bool| {
        place_dimensions_led(
            view,
            sheet_h,
            letters,
            owner,
            tabled_face_ids,
            frame,
            obstacles,
            ink_lines,
            edits,
            unit,
            later_views,
            edge_exits,
        )
    };
    // A leader never costs a dimension its place. Leaders are laid first and
    // the stacked and aligned dimensions round them, so a leader led out
    // through the view's top or bottom edge can stand where a dimension with
    // nowhere else to go was to be drawn (CADGenBench 112: an aligned
    // "22.76" over TOP, taken by two radius callouts). When that happens the
    // view is laid again with its leaders led out through its sides only,
    // and that layout is kept if it places more dimensions.
    let placed_count = |placed: &[PlacedDimension]| -> usize {
        placed
            .iter()
            .map(|p| base_dim_id(&p.dim_id))
            .collect::<std::collections::HashSet<_>>()
            .len()
    };
    let owed = view
        .dimensions
        .iter()
        .filter(|d| {
            let suppressed = d
                .key
                .as_ref()
                .and_then(|k| edits.get(k))
                .is_some_and(|e| e.suppressed.is_some());
            let tabled = matches!(d.kind.as_str(), "position" | "diameter")
                && !d.entities.is_empty()
                && d.entities.iter().all(|e| tabled_face_ids.contains(e));
            !suppressed && !tabled
        })
        .count();
    let with_edge_exits = place(true);
    if placed_count(&with_edge_exits) >= owed {
        return with_edge_exits;
    }
    let sides_only = place(false);
    if placed_count(&sides_only) > placed_count(&with_edge_exits) {
        sides_only
    } else {
        with_edge_exits
    }
}

/// [`place_dimensions_among`]'s one layout: `edge_exits` allows a leader to
/// be led out through the view's top or bottom edge as well as its sides.
#[allow(clippy::too_many_arguments)]
fn place_dimensions_led(
    view: &ProjectedView,
    sheet_h: f64,
    letters: Lettering,
    owner: usize,
    tabled_face_ids: &std::collections::HashSet<u32>,
    frame: Option<[f64; 4]>,
    obstacles: &[Rect2],
    ink_lines: &[[[f64; 2]; 2]],
    edits: &super::dimension_edit::DimensionEdits,
    unit: crate::units::LengthUnit,
    later_views: &[Rect2],
    edge_exits: bool,
) -> Vec<PlacedDimension> {
    let Some(gr) = view_geometry_rect(view, sheet_h) else {
        return Vec::new();
    };
    let bbox = [gr.x0, gr.y0, gr.x1, gr.y1];
    // A view not laid out yet stands above this one: the gap is its lanes'.
    let lanes_above = later_views
        .iter()
        .any(|r| r.y1 <= gr.y0 && r.x0 < gr.x1 && r.x1 > gr.x0);

    // The dimensions as inked: suppressed ones gone, authored tolerance and
    // text composed into the label (one function for layout, renderers and
    // the certificate: `dimension_ink`).
    let mut inks: std::collections::HashMap<
        String,
        (super::dimension_edit::DimInk, Option<[f64; 2]>),
    > = std::collections::HashMap::new();
    // Where a layout verb put a dimension: its band and lane
    // ([`super::dimension_edit::DimPlacement`]), honoured before the search.
    let mut pins: std::collections::HashMap<String, super::dimension_edit::DimPlacement> =
        std::collections::HashMap::new();
    // Arrowheads and text turned to the other side (`arrows_flipped`,
    // `text_flipped`), and how a location is stated with the others from its
    // datum (`style`), by dimension id.
    let mut flips: std::collections::HashMap<String, (bool, bool)> =
        std::collections::HashMap::new();
    let mut styles: std::collections::HashMap<String, super::dimension_edit::DimStyle> =
        std::collections::HashMap::new();
    // Equal features counted into another's callout ("3× R5", `counted` on
    // the head's edit) are stated by that callout, not drawn on their own.
    // The count a head prints is the members its count states: on the sheet
    // and not suppressed -- the rule the certificate reads the count by.
    let present: std::collections::HashSet<&str> = view
        .dimensions
        .iter()
        .filter_map(|d| d.key.as_deref())
        .filter(|k| super::added_dimension::not_suppressed(edits, k))
        .collect();
    let counted_in: std::collections::HashSet<&str> = edits
        .values()
        .filter(|e| e.suppressed.is_none())
        .flat_map(|e| e.counted.iter().map(String::as_str))
        .collect();
    // The view's visible ink, indexed once for every extension line's feet.
    let ink_index = InkIndex::of(view, sheet_h);
    let shown: Vec<crate::drawing::dimensioning::Dimension2d> = view
        .dimensions
        .iter()
        .filter_map(|d| {
            let edit = d.key.as_ref().and_then(|k| edits.get(k));
            if edit.is_some_and(|e| e.suppressed.is_some()) {
                return None;
            }
            if d.key.as_deref().is_some_and(|k| counted_in.contains(k)) {
                return None;
            }
            let mut ink = super::dimension_edit::dimension_ink(d, edit, unit);
            if let Some(e) = edit.filter(|e| !e.counted.is_empty()) {
                let n = 1 + e
                    .counted
                    .iter()
                    .filter(|k| present.contains(k.as_str()))
                    .count();
                let prefix = crate::drawing::dimensioning::count_prefix(n);
                ink.label = format!("{prefix}{}", ink.label);
                if let Some(stack) = &mut ink.stack {
                    stack.lead = format!("{prefix}{}", stack.lead);
                }
            }
            let mut inked = d.clone();
            inked.label = ink.label.clone();
            inks.insert(d.id.clone(), (ink, edit.and_then(|e| e.text_shift_mm)));
            if let Some(p) = edit.and_then(|e| e.placement).filter(|p| !p.is_empty()) {
                pins.insert(d.id.clone(), p);
            }
            if let Some(e) = edit {
                if e.arrows_flipped || e.text_flipped {
                    flips.insert(d.id.clone(), (e.arrows_flipped, e.text_flipped));
                }
                if let Some(s) = e.style {
                    styles.insert(d.id.clone(), s);
                }
            }
            Some(inked)
        })
        .collect();

    struct Lin {
        lo: f64,
        hi: f64,
        span: f64,
        label: String,
        dim_id: String,
        /// Width of the text as drawn (a stacked tolerance is narrower than
        /// its one-line label).
        text_w: f64,
        /// Where the text is centred along the line when it fits inside the
        /// span ([`clear_text_centre`]); the span's middle until the stack
        /// is known.
        tc: f64,
        /// A location from a datum: a bore's position, or a length the
        /// station graph owed from the part's end
        /// ([`super::station_graph::is_owed_dimension`]) -- a member an
        /// ordinate ladder can take ([`super::ordinate::find_ladder`]).
        position: bool,
        /// Put in a band or lane by a layout verb: kept where it was put,
        /// never taken into an ordinate ladder.
        pinned: bool,
        /// Where the visible ink of the faces the dimension names meets
        /// each end's extension line (`[lo end, hi end]`, sheet mm across
        /// the dimension): the extension line starts a gap off the one
        /// nearest its lane, at the FEATURE ([`InkIndex::across`]).
        feet: [Vec<f64>; 2],
        /// How it is stated with the others from its datum, when that was
        /// chosen: an ORDINATE one is written in the band whatever the
        /// ladder's length, a BASELINE one never is.
        style: Option<super::dimension_edit::DimStyle>,
    }
    let mut horiz: Vec<Lin> = Vec::new();
    let mut vert: Vec<Lin> = Vec::new();
    let mut aligned: Vec<AlignedLin> = Vec::new();
    let mut result: Vec<PlacedDimension> = Vec::new();

    // Tabled predicate: this bore's X/Y and/or Ø live in the hole table
    // (D2 fix — diameter joins position in the suppression). Only a
    // dimension of the bore's OWN faces is the table's: a location measured
    // to a boss AND the bore through it (CADGenBench 124: "27.5" to C1's boss)
    // is not in any row (C1's X and Y read "—"), and suppressing it because
    // one of its faces was tabled left the boss located nowhere -- the
    // certificate, which credits a row only with dimensions of its faces,
    // reported it not dimensioned.
    let is_tabled = |d: &crate::drawing::dimensioning::Dimension2d| -> bool {
        matches!(d.kind.as_str(), "position" | "diameter")
            && !d.entities.is_empty()
            && d.entities.iter().all(|eid| tabled_face_ids.contains(eid))
    };

    // Shoulder heights already taken by a leader on each side of this view.
    let mut leader_rows: Vec<(f64, f64)> = Vec::new();
    // Width of a dimension's text as the sheet draws it.
    let drawn_width = |d: &crate::drawing::dimensioning::Dimension2d| -> f64 {
        inks.get(&d.id)
            .map_or_else(|| letters.width(&d.label), |(ink, _)| ink.width_mm(letters))
    };

    // Which bands this view's stacked dimensions will use: level ones are
    // laid below the part, upright ones to its left. A leader is led out
    // through those edges only as a last resort.
    let (stacks_below, stacks_left) = {
        let (mut below, mut left) = (false, false);
        for d in &shown {
            if is_tabled(d)
                || matches!(
                    d.kind.as_str(),
                    "hole_callout" | "radius" | "angle" | "arc_length"
                )
                || crate::drawing::dimensioning::is_blend_callout(&d.kind)
                || crate::drawing::dimensioning::draws_aligned(d)
            {
                continue;
            }
            let a = dim_to_sheet(view, sheet_h, d.a);
            let b = dim_to_sheet(view, sheet_h, d.b);
            let dx = (a[0] - b[0]).abs();
            let dy = (a[1] - b[1]).abs();
            if dx < 1e-6 && dy < 1e-6 {
                continue;
            }
            // A circle too small to hold its own label is called out on a
            // leader (below), not stacked; any other diameter is stacked.
            let on_a_leader = d.kind == "diameter"
                && drawn_width(d) > dx.max(dy)
                && match (
                    d.axis3,
                    crate::drawing::dimensioning::view_dir(&view.projection),
                ) {
                    (Some(ax), Some(vd)) => {
                        (ax[0] * vd[0] + ax[1] * vd[1] + ax[2] * vd[2]).abs() > 0.99
                    }
                    _ => false,
                };
            if on_a_leader {
                continue;
            }
            if dx >= dy {
                below = true;
            } else {
                left = true;
            }
        }
        (below, left)
    };

    // An angular dimension stands where its geometry puts it (an arc about
    // the bevel's corner, its number beyond the end face): nothing searches
    // for its place. It is laid FIRST, so every leader routed after it sees
    // its arc and its number. Laid in turn, a leader routed before it could
    // not: on the weld-neck flange at 1:2 the hub's "28.5°" leader was led
    // straight through "37.5°", and the sheet was refused A3.
    let fixed_angle = |d: &crate::drawing::dimensioning::Dimension2d| {
        angular_dimension(
            view,
            sheet_h,
            letters,
            d,
            dim_to_sheet(view, sheet_h, d.a),
            dim_to_sheet(view, sheet_h, d.b),
            owner,
            &|_| false,
        )
        .is_some()
    };
    let in_order: Vec<&crate::drawing::dimensioning::Dimension2d> = shown
        .iter()
        .filter(|d| fixed_angle(d))
        .chain(shown.iter().filter(|d| !fixed_angle(d)))
        .collect();
    for d in in_order {
        // Tabled-position / tabled-diameter suppression: skip position or
        // diameter dims whose faces are all tabled bore
        // faces. These X/Y/Ø values are represented in the hole table and
        // must not appear again in the general dimension stack (D2 fix).
        if is_tabled(d) {
            continue;
        }
        let a = dim_to_sheet(view, sheet_h, d.a);
        let b = dim_to_sheet(view, sheet_h, d.b);
        let dx = (a[0] - b[0]).abs();
        let dy = (a[1] - b[1]).abs();

        // A hole-pattern callout ("4× Ø11.00 THRU EQ SP") is far wider than
        // one hole, so it goes on a LEADER (ISO 129-1 §8): an arrow on the
        // hole's edge, a leg out past the view, a horizontal shoulder with
        // the text above it. Encoded in the same shape the renderer and
        // verifier already read: the leg is `ext[0]`, the shoulder is the
        // dimension `line` (so the label sits on a span its own width), the
        // arrow is `arrows[0]`; `ext[1]`/`arrows[1]` are degenerate.
        //
        // Routing: the shoulder goes on the view's RIGHT (the vertical
        // dimension stack owns the left) unless it would leave the frame
        // there; its elbow sits one standoff outside the view, risen at a
        // nominal 45° from the hole but never above the frame's top, and a
        // second leader on the same side takes the next free row so two
        // callouts never overprint.
        //
        // A blend callout ("R3.00", "0.50 × 45°") takes the same leader, its
        // arrow on the blend's profile point `a`: the leader routing below
        // treats it as a hole of radius zero centred there.
        // A diameter seen as a circle that is too small to hold its own
        // label (a pin, a small boss) is called out on a leader like a hole:
        // as a dimension its label hung outside a span a few millimetres
        // long, off the circle it sizes.
        let small_circle = d.kind == "diameter"
            && drawn_width(d) > dx.max(dy)
            && match (
                d.axis3,
                crate::drawing::dimensioning::view_dir(&view.projection),
            ) {
                (Some(ax), Some(vd)) => {
                    (ax[0] * vd[0] + ax[1] * vd[1] + ax[2] * vd[2]).abs() > 0.99
                }
                _ => false,
            };
        // A bevel's angle, measured from its end face: an angular dimension
        // (ISO 129-1), its arc between the end face's line and the bevel's.
        let angle_blocked = |pd: &PlacedDimension| {
            let text = placed_text_box(pd);
            let off_frame = frame.is_some_and(|f| {
                text.x0 < f[0] || text.y0 < f[1] || text.x1 > f[2] || text.y1 > f[3]
            });
            let own = placed_line_segments(pd);
            let texts: Vec<Rect2> = result.iter().map(placed_text_box).collect();
            off_frame
                || obstacles.iter().chain(&texts).any(|o| {
                    o.intersects(&text, 0.0) || own.iter().any(|s| segment_crosses_rect(s, o))
                })
                || ink_lines
                    .iter()
                    .copied()
                    .chain(result.iter().flat_map(placed_line_segments))
                    .chain(ink_index.iter().flat_map(|ix| ix.segments()))
                    .any(|l| segment_crosses_rect(&l, &text))
        };
        if let Some(pd) = angular_dimension(view, sheet_h, letters, d, a, b, owner, &angle_blocked)
        {
            result.push(pd);
            continue;
        }
        let leader = if (d.kind == "hole_callout" || small_circle) && (dx > 1e-6 || dy > 1e-6) {
            Some((
                [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])],
                0.5 * (a[0] - b[0]).hypot(a[1] - b[1]),
            ))
        } else if crate::drawing::dimensioning::is_blend_callout(&d.kind)
            || d.kind == "radius"
            || (d.kind == "angle" && !d.entities.is_empty())
            // An arc length is called out on a leader to the arc's middle.
            || d.kind == "arc_length"
        {
            // An arc's radius: the arrow touches the arc at `a` (its span
            // runs from there to the arc's centre). A cone's angle: the arrow
            // touches the cone's side line at `a`
            // (`dimensioning::cone_generator_point`) and the text stands
            // clear of the outline -- printed at the axis it sat inside the
            // part (a weld-neck hub's "∠ 15.2°").
            Some((a, 0.0))
        } else {
            None
        };
        if let Some((head_centre, r)) = leader {
            // Where the arrow may touch: a counted point callout ("11× R3")
            // states every member, and its leader may end on any of them --
            // the head's first, then the others in order. From its head's
            // fillet alone, four counted radii of part 115 found no clear row
            // and their legs were drawn across the view and its hole tags.
            let tips: Vec<[f64; 2]> = std::iter::once(head_centre)
                .chain(
                    d.member_points
                        .iter()
                        .skip(1)
                        .map(|p| dim_to_sheet(view, sheet_h, *p)),
                )
                .collect();
            // Callouts already placed -- this view's, and (`ink_lines`) the
            // lines of earlier views': this callout's text must not sit on
            // their lines, nor its leg and shoulder run through their text.
            let prior_lines: Vec<[[f64; 2]; 2]> = result
                .iter()
                .flat_map(placed_line_segments)
                .chain(ink_lines.iter().copied())
                .collect();
            let prior_texts: Vec<Rect2> = result.iter().map(placed_text_box).collect();
            // A qualifier in parentheses ("(1ST AT 45.0°)") goes on a second
            // line UNDER the shoulder, the way a drafter writes a two-line
            // callout -- one 70 mm line ran off the sheet.
            // Only a TRAILING parenthesis is a qualifier: an ISO 286 class
            // inks its limits in parentheses mid-label
            // ("4x O6.60 H7 (+0.015/0) THRU"), and those stay on the line.
            let (main, note) = match d.label.rsplit_once(" (") {
                Some((m, n)) if d.label.ends_with(')') => {
                    (m.to_string(), Some(n.trim_end_matches(')').to_string()))
                }
                _ => (d.label.clone(), None),
            };
            let width_of = |t: &str| letters.width(t);
            let text_w = note
                .as_deref()
                .map(width_of)
                .unwrap_or(0.0)
                // The whole label on the shoulder is drawn with its
                // tolerance stacked; a label split over two lines is not.
                .max(if note.is_none() {
                    drawn_width(d)
                } else {
                    width_of(&main)
                });
            // Ink below the shoulder: the second line, when there is one.
            let below = if note.is_some() {
                TGAP + letters.text
            } else {
                0.5
            };
            let need = letters.standoff + text_w + 2.0;
            let fits = |sd: f64| match frame {
                Some([x0, _, x1, _]) => {
                    if sd > 0.0 {
                        bbox[2] + need <= x1
                    } else {
                        bbox[0] - need >= x0
                    }
                }
                None => true,
            };
            // A leader goes to the view's right (the vertical lanes own the
            // left) unless it would leave the frame there.
            let point_leader = r == 0.0;
            // A shoulder put on one side by a layout verb goes there when it
            // fits; else the view's right, unless that leaves the frame.
            let pinned_side = match pins.get(&d.id).and_then(|p| p.band) {
                Some(super::spaces::BandSide::Left) => Some(-1.0),
                Some(super::spaces::BandSide::Right) => Some(1.0),
                _ => None,
            };
            let preferred = match pinned_side {
                Some(s) if fits(s) => s,
                _ if fits(1.0) || !fits(-1.0) => 1.0,
                _ => -1.0,
            };
            // How far the shoulder row rises above the feature: 45 degrees
            // for a hole callout, and no more than a short rise for a POINT
            // leader -- an arc's radius, a fillet, a chamfer. At 45 degrees
            // the leg from a point on the far side of a view climbed to the
            // top of the sheet, and on a busy part a dozen of them crossed
            // it.
            let rise = |centre: [f64; 2], elbow_x: f64| -> f64 {
                let run = (elbow_x - centre[0]).abs();
                if point_leader {
                    run.min(POINT_LEADER_MAX_RISE)
                } else {
                    run
                }
            };
            // Where the shoulder may go, in order: the preferred side one
            // standoff out, then further out on that side, then the other
            // side. A callout whose first side had no clear row used to be
            // printed at the colliding nominal row (a blind-hole callout
            // landed on "SECTION A-A (1:1)").
            let mut shoulders: Vec<(f64, f64)> = Vec::new();
            for sd in [preferred, -preferred] {
                if sd != preferred && !fits(sd) {
                    continue;
                }
                for out in [0.0, 12.0, 24.0] {
                    let x = if sd > 0.0 {
                        bbox[2] + letters.standoff + out
                    } else {
                        bbox[0] - letters.standoff - out
                    };
                    shoulders.push((sd, x));
                }
            }
            let row = 2.0 * letters.text;
            let top = frame
                .map(|f| f[1] + letters.text + TGAP + 1.0)
                .unwrap_or(f64::NEG_INFINITY);
            let bottom = frame.map(|f| f[3] - 1.0).unwrap_or(f64::INFINITY);
            // Every clear way out of the view is tried -- from each member,
            // through the view's side (the shoulders above) and through its
            // top or bottom edge -- and the SHORTEST leg is drawn. The first
            // clear shoulder on the right used to win whatever its length:
            // the NIST heatsink's "2× Ø4.76" and "2× Ø9.52" ran diagonally
            // across the whole TOP view to labels on its far side, from
            // features a few millimetres inside its top and bottom edges.
            // An exit through an edge whose band the stacked dimensions use
            // (level ones below, upright ones to the left) is a last resort:
            // those lanes are laid after the leaders and would cross it.
            let first_clear_wins = pinned_side.is_some();
            // (leg length, tip, side, elbow x, shoulder row)
            let mut best: Option<(f64, [f64; 2], f64, f64, f64)> = None;
            let mut last_resort: Option<(f64, [f64; 2], f64, f64, f64)> = None;
            'tips: for &tip in &tips {
                let centre = tip;
                // (side, elbow x, the one row of an exit through the top or
                // bottom edge, last resort)
                let mut candidates: Vec<(f64, f64, Option<f64>, bool)> = shoulders
                    .iter()
                    .map(|&(sd, x)| (sd, x, None, sd < 0.0 && stacks_left))
                    .collect();
                if edge_exits && !first_clear_wins {
                    for (up, edge_y, resort) in
                        [(true, bbox[1], lanes_above), (false, bbox[3], stacks_below)]
                    {
                        for out in [0.0, 12.0] {
                            let y = if up {
                                edge_y - letters.standoff - out
                            } else {
                                edge_y + letters.standoff + out + letters.text + TGAP
                            };
                            let rise_y = (y - centre[1]).abs();
                            let run = if point_leader {
                                rise_y.max(POINT_LEADER_MIN_RUN)
                            } else {
                                rise_y
                            };
                            for sd in [1.0, -1.0] {
                                candidates.push((sd, centre[0] + sd * run, Some(y), resort));
                            }
                        }
                    }
                }
                for &(side, elbow_x, fixed_row, resort) in &candidates {
                    let nominal = (centre[1] - rise(centre, elbow_x)).max(top);
                    // The shoulder + text box for a row at `y`.
                    let text_box = |y: f64| {
                        let (x0, x1) = if side > 0.0 {
                            (elbow_x, elbow_x + text_w + 2.0)
                        } else {
                            (elbow_x - text_w - 2.0, elbow_x)
                        };
                        Rect2 {
                            x0,
                            y0: y - TGAP - letters.text,
                            x1,
                            y1: y + below,
                        }
                    };
                    // The view's OTHER holes, in sheet space: a leg from this hole to
                    // its shoulder must not run through one (a countersink leader on
                    // a busy plate cut straight through a counterbore). The hole's
                    // own rings -- counterbore, countersink -- are concentric with it
                    // and are not obstacles.
                    let other_holes: Vec<([f64; 2], f64)> = view
                        .circles
                        .iter()
                        .map(|c| (dim_to_sheet(view, sheet_h, [c.cx, c.cy]), c.r * view.scale))
                        .filter(|(c, cr)| {
                            let dist = (c[0] - centre[0]).hypot(c[1] - centre[1]);
                            // Not concentric with this hole, and not a circle that
                            // ENCLOSES it (a round part's own outline, a raised face):
                            // every leg starts inside those and must cross them.
                            dist > r + 0.5 && dist + r > *cr
                        })
                        .collect();
                    let leg_is_clear = |y: f64| {
                        let (vx, vy) = (elbow_x - centre[0], y - centre[1]);
                        let len = vx.hypot(vy).max(1e-9);
                        let tip = [centre[0] + vx / len * r, centre[1] + vy / len * r];
                        let (ux, uy) = (elbow_x - tip[0], y - tip[1]);
                        let len2 = (ux * ux + uy * uy).max(1e-12);
                        let clear_of_holes = other_holes.iter().all(|(c, cr)| {
                            let t = (((c[0] - tip[0]) * ux + (c[1] - tip[1]) * uy) / len2)
                                .clamp(0.0, 1.0);
                            (tip[0] + ux * t - c[0]).hypot(tip[1] + uy * t - c[1]) >= cr + 0.3
                        });
                        // Nor may it run through another view, a view title or text
                        // already placed: the mounting plate's counterbore leader was
                        // drawn straight through "SECTION A-A (1:1)". Tested
                        // exactly: sampled at 63 points, a long leg stepped over a
                        // line of text.
                        let leg = [tip, [elbow_x, y]];
                        let clear_of_ink = obstacles.iter().all(|o| !segment_crosses_rect(&leg, o));
                        clear_of_holes && clear_of_ink
                    };
                    // This callout's own lines and text at a row `y`: the text as
                    // the layout boxes it (`placed_text_box`: one font height
                    // above the shoulder's TGAP), the leg and the shoulder.
                    let own_ink = |y: f64| -> (Rect2, [[[f64; 2]; 2]; 2]) {
                        let (x0, x1) = if side > 0.0 {
                            (elbow_x, elbow_x + text_w + 2.0)
                        } else {
                            (elbow_x - text_w - 2.0, elbow_x)
                        };
                        let cx = 0.5 * (x0 + x1);
                        let text = Rect2 {
                            x0: cx - 0.5 * text_w,
                            y0: y - TGAP - letters.text,
                            x1: cx + 0.5 * text_w,
                            y1: y - TGAP,
                        };
                        let (vx, vy) = (elbow_x - centre[0], y - centre[1]);
                        let len = vx.hypot(vy).max(1e-9);
                        let tip = [centre[0] + vx / len * r, centre[1] + vy / len * r];
                        let elbow = [elbow_x, y];
                        let end = [elbow_x + side * (text_w + 2.0), y];
                        (text, [[tip, elbow], [elbow, end]])
                    };
                    let crosses_placed = |y: f64| {
                        let (text, lines) = own_ink(y);
                        prior_lines.iter().any(|l| segment_crosses_rect(l, &text))
                            || prior_texts
                                .iter()
                                .any(|t| lines.iter().any(|l| segment_crosses_rect(l, t)))
                    };
                    let free = |y: f64| {
                        let b = text_box(y);
                        y >= top
                        && y <= bottom
                        && !leader_rows
                            .iter()
                            .any(|&(s, ly)| s == side && (ly - y).abs() < row)
                        && !obstacles.iter().any(|o| o.intersects(&b, 0.0))
                        // Nor on text already placed: a two-line callout is
                        // taller than the row pitch, and "17× R5" was put on
                        // the "+0.021/0" under "3× Ø20 H7" (Volvo bracket,
                        // 2026-11-19).
                        && !prior_texts.iter().any(|t| t.intersects(&b, 0.0))
                        && leg_is_clear(y)
                        && !crosses_placed(y)
                    };
                    // Nearest free row to the nominal one: up first, then down.
                    // An exit through the top or bottom edge has one row, and
                    // its shoulder must stay inside the frame.
                    let (mut ey, mut found) = match fixed_row {
                        Some(y) => {
                            let inside_frame = frame.map_or(true, |f| {
                                let b = text_box(y);
                                b.x0 >= f[0] && b.x1 <= f[2]
                            });
                            (y, inside_frame && free(y))
                        }
                        None => (nominal, free(nominal)),
                    };
                    if fixed_row.is_none() {
                        for k in 1..=200 {
                            if found {
                                break;
                            }
                            for cand in [
                                nominal - k as f64 * 0.5 * row,
                                nominal + k as f64 * 0.5 * row,
                            ] {
                                if free(cand) {
                                    ey = cand;
                                    found = true;
                                    break;
                                }
                            }
                        }
                    }
                    if !found {
                        continue;
                    }
                    let (_, lines) = own_ink(ey);
                    let leg = lines[0];
                    let cost = (leg[1][0] - leg[0][0]).hypot(leg[1][1] - leg[0][1]);
                    let slot = if resort { &mut last_resort } else { &mut best };
                    if slot.map_or(true, |b| cost < b.0 - 1e-9) {
                        *slot = Some((cost, centre, side, elbow_x, ey));
                    }
                    if first_clear_wins {
                        break 'tips;
                    }
                }
            }
            let placed = best.or(last_resort);
            let centre = placed.map_or(head_centre, |p| p.1);
            let (side, elbow_x, ey) = match placed.map(|p| (p.2, p.3, p.4)) {
                Some(p) => p,
                None => {
                    // No clear row for any shoulder: the preferred one, at the
                    // nominal row kept clear of the other leaders at least.
                    // The layout check then reports the collision.
                    if super::dimensioning::draw_profile_enabled() {
                        eprintln!(
                            "[draw-profile]   leader '{}' in {} has no clear row on {} shoulders",
                            d.label,
                            view.name,
                            shoulders.len()
                        );
                    }
                    let (side, elbow_x) = shoulders
                        .first()
                        .copied()
                        .unwrap_or((preferred, bbox[2] + letters.standoff));
                    let mut ey = (centre[1] - rise(centre, elbow_x)).max(top);
                    while leader_rows
                        .iter()
                        .any(|&(s, y)| s == side && (y - ey).abs() < row)
                    {
                        ey += row;
                    }
                    (side, elbow_x, ey)
                }
            };
            leader_rows.push((side, ey));
            let elbow = [elbow_x, ey];
            let (vx, vy) = (elbow[0] - centre[0], elbow[1] - centre[1]);
            let len = vx.hypot(vy);
            let dir = if len > 1e-9 {
                [vx / len, vy / len]
            } else {
                [side, 0.0]
            };
            let edge = [centre[0] + dir[0] * r, centre[1] + dir[1] * r];
            let shoulder_end = [elbow[0] + side * (text_w + 2.0), elbow[1]];
            struct Leader {
                dir: [f64; 2],
                edge: [f64; 2],
                elbow: [f64; 2],
                shoulder_end: [f64; 2],
            }
            let l = Leader {
                dir,
                edge,
                elbow,
                shoulder_end,
            };
            result.push(PlacedDimension {
                line: [l.elbow, l.shoulder_end],
                ext: [[l.edge, l.elbow], [l.elbow, l.elbow]],
                arrows: [
                    // Tip on the hole edge; `dir` points away from the tip.
                    ArrowSpec {
                        tip: l.edge,
                        dir: l.dir,
                    },
                    ArrowSpec {
                        tip: l.shoulder_end,
                        dir: [0.0, 0.0],
                    },
                ],
                text_anchor: [0.5 * (l.elbow[0] + l.shoulder_end[0]), l.elbow[1] - TGAP],
                text_rot_deg: 0.0,
                label: main,
                dim_id: d.id.clone(),
                owner_view: owner,
                stack: None,
                boxed: false,
                ext_breaks: Default::default(),
                ordinate: false,
                inspection: false,
                lettering: letters,
                arc: None,
            });
            if let Some(note) = note {
                // Second line: text only (degenerate geometry, like a point
                // callout), just below the shoulder.
                let at = [
                    0.5 * (l.elbow[0] + l.shoulder_end[0]),
                    l.elbow[1] + TGAP + letters.text,
                ];
                result.push(PlacedDimension {
                    line: [at, at],
                    ext: [[at, at], [at, at]],
                    arrows: [
                        ArrowSpec {
                            tip: at,
                            dir: [1.0, 0.0],
                        },
                        ArrowSpec {
                            tip: at,
                            dir: [1.0, 0.0],
                        },
                    ],
                    text_anchor: at,
                    text_rot_deg: 0.0,
                    label: note,
                    dim_id: format!("{}{NOTE_SUFFIX}", d.id),
                    owner_view: owner,
                    stack: None,
                    boxed: false,
                    ext_breaks: Default::default(),
                    ordinate: false,
                    inspection: false,
                    lettering: letters,
                    arc: None,
                });
            }
            continue;
        }

        if d.kind == "angle" || (dx < 1e-6 && dy < 1e-6) {
            // Leader-free point/angle callout: text at (a[0]+2, a[1]-2).
            // Inked via dim_text(), which always emits the CENTRED
            // `dim-text-c` class — the bbox below is centred to match.
            let ax = a[0] + 2.0;
            let ay = a[1] - 2.0;
            result.push(PlacedDimension {
                // Degenerate geometry: zero-length line at anchor point.
                line: [[ax, ay], [ax, ay]],
                ext: [[[ax, ay], [ax, ay]], [[ax, ay], [ax, ay]]],
                arrows: [
                    ArrowSpec {
                        tip: [ax, ay],
                        dir: [1.0, 0.0],
                    },
                    ArrowSpec {
                        tip: [ax, ay],
                        dir: [1.0, 0.0],
                    },
                ],
                text_anchor: [ax, ay],
                text_rot_deg: 0.0,
                label: d.label.clone(),
                dim_id: d.id.clone(),
                owner_view: owner,
                stack: None,
                boxed: false,
                ext_breaks: Default::default(),
                ordinate: false,
                inspection: false,
                lettering: letters,
                arc: None,
            });
            continue;
        }

        // A length true only along its own direction in this view's plane:
        // an ALIGNED dimension, placed after the stacks ([`place_aligned`]).
        if crate::drawing::dimensioning::draws_aligned(d) {
            aligned.push(AlignedLin {
                a,
                b,
                label: d.label.clone(),
                dim_id: d.id.clone(),
                text_w: drawn_width(d),
            });
            continue;
        }
        // Owed station lengths all run from the part's end: a ladder from
        // one datum like the bore locations (CADGenBench 103's FRONT stacked
        // 23 of them, one lane each, and the sheet went to A0).
        let location = d.kind == "position" || super::station_graph::is_ladder_member(d);

        // A diameter (or pitch circle) stated on its CIRCLE view keeps the
        // view's edge: from the circle's tangent its extension lines would
        // run across every ring and hole inside it to the lane (a weld-neck
        // flange's five diameters through its bore, hub and bolt circle).
        // It belongs across the circle or on the side view
        // (DIMENSIONING_AUDIT F7); the quality check reports it detached.
        let on_circle_view = diameter_on_circle_view(view, d);
        let feet_at = |horizontal: bool, lo: f64, hi: f64| -> [Vec<f64>; 2] {
            if on_circle_view {
                return [Vec::new(), Vec::new()];
            }
            match &ink_index {
                Some(ix) => {
                    [lo, hi].map(|along| ix.feet(view, sheet_h, &d.entities, horizontal, along))
                }
                None => [Vec::new(), Vec::new()],
            }
        };
        if dx >= dy {
            let (lo, hi) = (a[0].min(b[0]), a[0].max(b[0]));
            horiz.push(Lin {
                lo,
                hi,
                span: dx,
                label: d.label.clone(),
                dim_id: d.id.clone(),
                text_w: drawn_width(d),
                tc: 0.5 * (a[0] + b[0]),
                position: location,
                pinned: pins.contains_key(&d.id),
                style: styles.get(&d.id).copied(),
                feet: feet_at(true, lo, hi),
            });
        } else {
            let (lo, hi) = (a[1].min(b[1]), a[1].max(b[1]));
            vert.push(Lin {
                lo,
                hi,
                span: dy,
                label: d.label.clone(),
                dim_id: d.id.clone(),
                text_w: drawn_width(d),
                tc: 0.5 * (a[1] + b[1]),
                position: location,
                pinned: pins.contains_key(&d.id),
                style: styles.get(&d.id).copied(),
                feet: feet_at(false, lo, hi),
            });
        }
    }

    // Smallest span nearest the part (ascending), so extension lines never
    // cross and the overall dimension sits outermost.
    let by_span = |x: &Lin, y: &Lin| {
        x.span
            .partial_cmp(&y.span)
            .unwrap_or(std::cmp::Ordering::Equal)
    };
    horiz.sort_by(by_span);
    vert.sort_by(by_span);
    // ...except that a dimension whose extension line would cross another's
    // number goes nearer the part than it, so the line stops short of it.
    for stack in [&mut horiz, &mut vert] {
        // A number that fits its span is slid along it off the other
        // dimensions' extension lines.
        let ends: Vec<f64> = stack.iter().flat_map(|d| [d.lo, d.hi]).collect();
        for d in stack.iter_mut() {
            d.tc = clear_text_centre(d.lo, d.hi, d.text_w, &ends);
        }
        let spans: Vec<(f64, f64, f64, f64)> =
            stack.iter().map(|d| (d.lo, d.hi, d.text_w, d.tc)).collect();
        let order = clear_text_order(&spans);
        let mut taken: Vec<Option<Lin>> = std::mem::take(stack).into_iter().map(Some).collect();
        for i in order {
            if let Some(d) = taken.get_mut(i).and_then(Option::take) {
                stack.push(d);
            }
        }
    }

    // Room: ink is placed only inside the frame and off every obstacle --
    // other views, their titles and centre lines, text already placed (this
    // view's leaders and point callouts included), the title block.
    let own_text: Vec<Rect2> = result
        .iter()
        .map(|pd| {
            let w = letters.width(&pd.label);
            Rect2 {
                x0: pd.text_anchor[0] - 0.5 * w,
                y0: pd.text_anchor[1] - letters.text,
                x1: pd.text_anchor[0] + 0.5 * w,
                y1: pd.text_anchor[1],
            }
        })
        .collect();
    let clear = |b: &Rect2| -> bool {
        frame.map_or(true, |f| {
            b.x0 >= f[0] && b.y0 >= f[1] && b.x1 <= f[2] && b.y1 <= f[3]
        }) && !obstacles
            .iter()
            .chain(own_text.iter())
            .any(|o| o.intersects(b, 0.0))
    };
    // Off every OTHER view and its text: the paper between a dimension's
    // extension lines. This view's own text may stand there, between the part
    // and the longer dimension laid outside it, so long as no line meets it
    // (`clear` on each extension line). Refused for it, a 6 mm wide lever's
    // height found no lane on any sheet once one angle was written beside it.
    let clear_of_others = |b: &Rect2| -> bool { !obstacles.iter().any(|o| o.intersects(b, 0.0)) };
    // A lane's occupied intervals along the dimension direction.
    let lane_is_free = |lane: Option<&Vec<(f64, f64)>>, occ: (f64, f64)| -> bool {
        lane.map_or(true, |l| {
            l.iter()
                .all(|&(a, b)| occ.1 <= a + CHAIN_EPS || occ.0 >= b - CHAIN_EPS)
        })
    };

    // Horizontal dimensions go in lanes BELOW the part, vertical ones in
    // lanes to its LEFT (ISO 129 practice, and where the view layout leaves
    // room). When that side has no free lane left -- the frame, another view
    // -- the dimension goes on the opposite side: above, or to the right.
    //
    // `out` is +1 for a side whose lanes run toward increasing sheet
    // coordinate (below, right) and -1 for the other (above, left); `edge`
    // is the part's edge on that side.
    let mut stack_texts: Vec<Rect2> = Vec::new();
    let mut stack_lines: Vec<Rect2> = Vec::new();
    // The lines of this view's ordinate bands: no stacked number is put on
    // one, in any pass (a band's values near its datum spread past the part's
    // corner, and a strict pass that failed elsewhere left CADGenBench 109's
    // "11.04" on three of them).
    let mut band_segments: Vec<[[f64; 2]; 2]> = Vec::new();
    // The lines of the callouts this view has placed already -- its leaders
    // (legs and shoulders) -- with the earlier views': a number in a lane
    // must not sit on one. Only earlier views' lines were read, and the leg
    // of this view's own "16× R1" ran through the '54.01' stacked after it
    // (CADGenBench 107 drawn 1:2).
    let lane_text_blockers: Vec<[[f64; 2]; 2]> = result
        .iter()
        .flat_map(placed_line_segments)
        .chain(ink_lines.iter().copied())
        .collect();
    let sides_of = |horizontal: bool| -> [(f64, f64); 2] {
        if horizontal {
            [(1.0, bbox[3]), (-1.0, bbox[1])]
        } else {
            [(-1.0, bbox[0]), (1.0, bbox[2])]
        }
    };
    // ORDINATE bands first, both directions: a band lies nearest the part,
    // and both stacks are laid in lanes beyond it and round it. Laid after
    // the other direction's stack, a band found that stack's numbers on its
    // lines and was refused, and its ladder of ten or more was stacked and
    // left unplaced (CADGenBench 109 at 1:2: 17 locations).
    let mut bands: Vec<(std::collections::HashSet<String>, Option<(usize, f64)>)> = Vec::new();
    for (stack, horizontal) in [(&horiz, true), (&vert, false)] {
        let sides = sides_of(horizontal);
        let mut band: Option<(usize, f64)> = None; // A long ladder of locations from one datum is drawn as ORDINATE
                                                   // values in one band nearest the part ([`place_ordinate_band`]); the
                                                   // rest of the stack is laid in lanes beyond it.
        let ordinate_ids: std::collections::HashSet<String> = {
            use super::dimension_edit::DimStyle;
            // Locations restyled as ORDINATE form the ladder, however few
            // (all of them must share their datum); else the automatic
            // ladder of ten or more, never taking one restyled BASELINE.
            let forced: Vec<usize> = stack
                .iter()
                .enumerate()
                .filter(|(_, d)| d.style == Some(DimStyle::Ordinate))
                .map(|(i, _)| i)
                .collect();
            let (cands, min): (Vec<usize>, usize) = if forced.is_empty() {
                (
                    stack
                        .iter()
                        .enumerate()
                        .filter(|(_, d)| d.position && !d.pinned && d.style.is_none())
                        .map(|(i, _)| i)
                        .collect(),
                    super::ordinate::ORDINATE_MIN_LADDER,
                )
            } else {
                let n = forced.len();
                (forced, n)
            };
            let spans: Vec<(f64, f64)> =
                cands.iter().map(|&i| (stack[i].lo, stack[i].hi)).collect();
            match super::ordinate::find_ladder(&spans, min, CHAIN_EPS) {
                Some((datum, members)) => {
                    let members: Vec<&Lin> = members.iter().map(|&k| &stack[cands[k]]).collect();
                    let values: Vec<OrdinateValue> = std::iter::once(OrdinateValue {
                        feature: datum,
                        label: "0".to_string(),
                        dim_id: format!("{}{ORIGIN_SUFFIX}", members[0].dim_id),
                        text_w: letters.width("0"),
                    })
                    .chain(members.iter().map(|d| OrdinateValue {
                        feature: if (d.lo - datum).abs() <= CHAIN_EPS {
                            d.hi
                        } else {
                            d.lo
                        },
                        label: d.label.clone(),
                        dim_id: d.dim_id.clone(),
                        text_w: d.text_w,
                    }))
                    .collect();
                    // A value's text: inside the frame, off other views,
                    // titles and text, and off every leader leg. The band's
                    // lines: off other views and text.
                    // The other direction's band, laid first, counts too.
                    let placed_text = |r: &Rect2| stack_texts.iter().any(|t| t.intersects(r, 0.0));
                    let text_blocked = |r: &Rect2| {
                        !clear(r)
                            || placed_text(r)
                            || stack_lines.iter().any(|l| l.intersects(r, 0.0))
                            || lane_text_blockers
                                .iter()
                                .any(|l| segment_crosses_rect(l, r))
                    };
                    let region_blocked = |r: &Rect2| !clear(r) || placed_text(r);
                    match place_ordinate_band(
                        &values,
                        horizontal,
                        &sides,
                        owner,
                        letters,
                        &text_blocked,
                        &region_blocked,
                    ) {
                        Some((si, depth, placed)) => {
                            band = Some((si, depth));
                            // The band's numbers and lines are what the
                            // stack placed after it keeps clear of, as of
                            // its own.
                            for pd in &placed {
                                stack_texts.push(placed_text_box(pd));
                                for s in placed_line_segments(pd) {
                                    band_segments.push(s);
                                    stack_lines.push(Rect2 {
                                        x0: s[0][0].min(s[1][0]) - LINE_HALF,
                                        y0: s[0][1].min(s[1][1]) - LINE_HALF,
                                        x1: s[0][0].max(s[1][0]) + LINE_HALF,
                                        y1: s[0][1].max(s[1][1]) + LINE_HALF,
                                    });
                                }
                            }
                            result.extend(placed);
                            members.iter().map(|d| d.dim_id.clone()).collect()
                        }
                        // No room for the band on either side: the ladder
                        // stays stacked, and what finds no lane is reported
                        // unplaced as before.
                        None => std::collections::HashSet::new(),
                    }
                }
                None => std::collections::HashSet::new(),
            }
        };
        bands.push((ordinate_ids, band));
    }
    for (bi, (stack, horizontal)) in [(&horiz, true), (&vert, false)].into_iter().enumerate() {
        let sides = sides_of(horizontal);
        let mut lanes: [Vec<Vec<(f64, f64)>>; 2] = [Vec::new(), Vec::new()];
        // Where each side's dimensions stand (sheet mm along the stack): a
        // dimension whose two extension lines would run beside one's, a hair
        // apart, goes to the other side -- staggered, the two lines leave the part in
        // opposite directions (NIST CTC 03: 35.5, 35.82 and 36.49 from one
        // datum, their lines 0.16 mm apart at 1:2, read as one). One line
        // shared exactly (a common datum) is one line, drawn once.
        let mut ends: [Vec<(f64, f64)>; 2] = [Vec::new(), Vec::new()];
        let (ordinate_ids, band) = &bands[bi];
        // The band's lanes are taken: the stack's nearest lane on that side
        // starts past its deepest value.
        if let Some((si, depth)) = *band {
            for lane in 0..MAX_LANES {
                let nearest_ink = letters.standoff + lane as f64 * letters.lane_pitch
                    - TGAP
                    - letters.text
                    - OUTSIDE_TEXT_AIR;
                if nearest_ink > depth + GAP {
                    break;
                }
                while lanes[si].len() <= lane {
                    lanes[si].push(Vec::new());
                }
                lanes[si][lane].push((f64::NEG_INFINITY, f64::INFINITY));
            }
        }
        for d in stack.iter() {
            if ordinate_ids.contains(&d.dim_id) {
                continue;
            }
            let text_w = d.text_w;
            // A label wider than its span goes OUTSIDE, past one extension
            // line, with the arrows outside pointing in (ISO 129-1 §6.3) --
            // centred, it would overrun its own arrows. Right of a
            // horizontal span (left when that place is taken), above a
            // vertical one (below when that is taken).
            let outside = text_w > d.span;
            // Past one end of the span: right of a horizontal one (left when
            // that place is taken), above a vertical one (below when taken).
            let mut outside_centres: Vec<f64> = if horizontal {
                vec![
                    d.hi + AR_OUTSIDE_CLEAR + 0.5 * text_w,
                    d.lo - AR_OUTSIDE_CLEAR - 0.5 * text_w,
                ]
            } else {
                vec![
                    d.lo - AR_OUTSIDE_CLEAR - 0.5 * text_w,
                    d.hi + AR_OUTSIDE_CLEAR + 0.5 * text_w,
                ]
            };
            // A chain a layout verb put on one line (`drawing_align`): a
            // label taken outside its span goes past the end AWAY from the
            // links it shares the line with, or it would sit on theirs (the
            // flange's "2" above its "18").
            if let Some(p) = pins.get(&d.dim_id) {
                let mate = |o: &&Lin| o.dim_id != d.dim_id && pins.get(&o.dim_id) == Some(p);
                let below = stack.iter().filter(mate).any(|o| o.hi <= d.lo + CHAIN_EPS);
                let above = stack.iter().filter(mate).any(|o| o.lo >= d.hi - CHAIN_EPS);
                // The first centre is past the high end for a horizontal
                // stack, the low end for a vertical one.
                let first_is_high = horizontal;
                if (below && !above && !first_is_high) || (above && !below && first_is_high) {
                    outside_centres.reverse();
                }
            }
            // A rect from `(along, across)` corners in this stack's axes.
            let rect = |a0: f64, a1: f64, c0: f64, c1: f64| -> Rect2 {
                let (c0, c1) = (c0.min(c1), c0.max(c1));
                if horizontal {
                    Rect2 {
                        x0: a0,
                        y0: c0,
                        x1: a1,
                        y1: c1,
                    }
                } else {
                    Rect2 {
                        x0: c0,
                        y0: a0,
                        x1: c1,
                        y1: a1,
                    }
                }
            };
            // (side index, level of the dimension line, text centre, the
            // label's box, the three line boxes, text outside the span)
            let mut spot: Option<(usize, f64, f64, Rect2, [Rect2; 3], bool)> = None;
            // First a place where no label lies across a line of this view's
            // other dimensions (a label over an extension line reads as
            // struck through); then, for a label that fits its span, the same
            // with the label taken outside the span past one end (ISO 129-1
            // allows it, and in a dense ladder every lane can have another
            // dimension's extension line across the span's middle:
            // CADGenBench 124's TOP); failing both, any free lane.
            let passes: &[(bool, bool)] = if outside {
                &[(true, true), (false, true)]
            } else {
                &[(true, false), (true, true), (false, false)]
            };
            // A dimension a layout verb put in a band and lane
            // ([`super::dimension_edit::DimPlacement`]) is tried there first
            // -- its band only (a band its line cannot run along is not
            // honoured), its lane only -- and goes through the search below
            // when that place has no room.
            let pin = pins.get(&d.dim_id).map(|p| {
                let side = p.band.and_then(|b| {
                    use super::spaces::BandSide;
                    match (horizontal, b) {
                        (true, BandSide::Bottom) | (false, BandSide::Left) => Some(0usize),
                        (true, BandSide::Top) | (false, BandSide::Right) => Some(1usize),
                        _ => None,
                    }
                });
                let lane = p.lane.map(|l| (l as usize).saturating_sub(1));
                (side, lane)
            });
            let mut tries: Vec<(bool, bool, Option<usize>, Option<usize>)> = Vec::new();
            if let Some((side, lane)) = pin.filter(|(s, l)| s.is_some() || l.is_some()) {
                tries.push((false, outside, side, lane));
                if !outside {
                    tries.push((false, true, side, lane));
                }
            }
            tries.extend(passes.iter().map(|&(s, o)| (s, o, None, None)));
            'search: for &(strict, out_of_span, only_side, only_lane) in &tries {
                let centres: Vec<f64> = if out_of_span {
                    outside_centres.clone()
                } else {
                    vec![d.tc]
                };
                // A number in its span may slide along the dimension line,
                // between the arrowheads, past a leader leg that crosses the
                // lane where it would sit -- tried only when the leg is what
                // refused the centre. Pushed out a lane at a time instead, a
                // number blocked by a long leg went past the whole leg: a
                // stack 110 mm deep, and CADGenBench 107 redrawn 1:5.
                let slides: Vec<f64> = if out_of_span {
                    Vec::new()
                } else {
                    let lo = d.lo + AR_L + 0.5 + 0.5 * text_w;
                    let hi = d.hi - AR_L - 0.5 - 0.5 * text_w;
                    if hi > lo {
                        [0.25, 0.75, 0.0, 1.0]
                            .iter()
                            .map(|k| lo + k * (hi - lo))
                            .filter(|c| (c - d.tc).abs() > 0.5)
                            .collect()
                    } else {
                        Vec::new()
                    }
                };
                let air = if out_of_span { OUTSIDE_TEXT_AIR } else { 0.0 };
                for (si, &(out, edge)) in sides.iter().enumerate() {
                    if only_side.is_some_and(|s| s != si) {
                        continue;
                    }
                    // Both ends beside (or on) one placed dimension's ends,
                    // not exactly its interval: the whole dimension would
                    // print on that one's lines.
                    let on_its_lines = ends[si].iter().any(|&(p0, p1)| {
                        let near = |a: f64, b: f64| (a - b).abs() < EXT_LINES_APART_MM;
                        let same = (p0 - d.lo).abs() < CHAIN_EPS && (p1 - d.hi).abs() < CHAIN_EPS;
                        near(p0, d.lo) && near(p1, d.hi) && !same
                    });
                    if strict && on_its_lines {
                        continue;
                    }
                    for lane in 0..MAX_LANES {
                        if only_lane.is_some_and(|l| lane > l) {
                            break;
                        }
                        let level =
                            edge + out * (letters.standoff + lane as f64 * letters.lane_pitch);
                        // The text is always above a horizontal line and to
                        // the left of a vertical one, whichever side the
                        // lane is on.
                        let text_far = level - TGAP - letters.text;
                        let (near, far) = if out > 0.0 {
                            (text_far - air, level + EXT)
                        } else {
                            ((text_far - air).min(level - EXT), level)
                        };
                        if let Some(f) = frame {
                            let (lo_limit, hi_limit) = if horizontal {
                                (f[1], f[3])
                            } else {
                                (f[0], f[2])
                            };
                            if near < lo_limit || far > hi_limit {
                                break;
                            }
                        }
                        if only_lane.is_some_and(|l| lane < l) {
                            continue;
                        }
                        let mut leg_in_the_way = false;
                        let candidates: Vec<(f64, bool)> = centres
                            .iter()
                            .map(|&c| (c, false))
                            .chain(slides.iter().map(|&c| (c, true)))
                            .collect();
                        for &(tc, slid) in &candidates {
                            if slid && !leg_in_the_way {
                                break;
                            }
                            let (a0, a1) = (
                                d.lo.min(tc - 0.5 * text_w - air),
                                d.hi.max(tc + 0.5 * text_w + air),
                            );
                            // The lane's own ink, and the extension lines
                            // running to it from the part's edge: neither
                            // may cross another view or its title.
                            if !lane_is_free(lanes[si].get(lane), (a0, a1))
                                || !clear(&rect(a0, a1, near, far))
                                || !clear_of_others(&rect(d.lo, d.hi, edge + out * GAP, level))
                                || [d.lo, d.hi].iter().any(|&e| {
                                    let half = LINE_HALF;
                                    !clear(&rect(e - half, e + half, edge + out * GAP, level))
                                })
                            {
                                continue;
                            }
                            let text =
                                rect(tc - 0.5 * text_w, tc + 0.5 * text_w, text_far, level - TGAP);
                            // A leader leg crossing this lane -- an earlier
                            // view's, or this view's -- would strike through
                            // the number.
                            if lane_text_blockers
                                .iter()
                                .any(|l| segment_crosses_rect(l, &text))
                            {
                                leg_in_the_way = true;
                                continue;
                            }
                            if band_segments.iter().any(|l| segment_crosses_rect(l, &text)) {
                                continue;
                            }
                            // The dimension line runs out under a label taken
                            // outside the span.
                            let (l0, l1) = (d.lo.min(a0 + air), d.hi.max(a1 - air));
                            let lines = [
                                rect(d.lo - LINE_HALF, d.lo + LINE_HALF, edge, level + out * EXT),
                                rect(d.hi - LINE_HALF, d.hi + LINE_HALF, edge, level + out * EXT),
                                rect(l0, l1, level - LINE_HALF, level + LINE_HALF),
                            ];
                            if strict
                                && (stack_lines.iter().any(|l| l.intersects(&text, 0.0))
                                    || stack_texts
                                        .iter()
                                        .any(|t| lines.iter().any(|l| l.intersects(t, 0.0))))
                            {
                                continue;
                            }
                            while lanes[si].len() <= lane {
                                lanes[si].push(Vec::new());
                            }
                            lanes[si][lane].push((a0, a1));
                            ends[si].push((d.lo, d.hi));
                            spot = Some((si, level, tc, text, lines, out_of_span));
                            break 'search;
                        }
                    }
                }
            }
            let Some((si, level, tc, text, lines, taken_out)) = spot else {
                // No room on either side: not placed, and reported as such
                // by the certificate.
                continue;
            };
            stack_texts.push(text);
            stack_lines.extend(lines);
            let (out, edge) = sides[si];
            // `dir` points from the tip toward the arrow's base: inside
            // arrows have their bases inside the span, outside arrows
            // outside it.
            let s_in = if outside { -1.0 } else { 1.0 };
            // A label that fits its span but was taken outside it sits on the
            // dimension line run out past that end; its arrows stay inside.
            let (line_lo, line_hi) = if taken_out && !outside {
                (d.lo.min(tc - 0.5 * text_w), d.hi.max(tc + 0.5 * text_w))
            } else {
                (d.lo, d.hi)
            };
            // A point at `along` the dimension direction and `across` it.
            let at = |along: f64, across: f64| -> [f64; 2] {
                if horizontal {
                    [along, across]
                } else {
                    [across, along]
                }
            };
            let unit_along = |sign: f64| -> [f64; 2] {
                if horizontal {
                    [sign, 0.0]
                } else {
                    [0.0, sign]
                }
            };
            // Each extension line starts a gap off its FEATURE -- the ink of
            // the faces the dimension names nearest the lane (ISO 129-1) --
            // not off the view's edge, which a feature inside the outline
            // does not reach. No ink on that line: the view's edge.
            let start = |feet: &[f64]| -> f64 {
                let nearest = if out > 0.0 {
                    feet.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                } else {
                    feet.iter().copied().fold(f64::INFINITY, f64::min)
                };
                if nearest.is_finite() {
                    nearest + out * GAP
                } else {
                    edge + out * GAP
                }
            };
            result.push(PlacedDimension {
                line: [at(line_lo, level), at(line_hi, level)],
                // Extension lines from the feature to just past the line.
                ext: [
                    [at(d.lo, start(&d.feet[0])), at(d.lo, level + out * EXT)],
                    [at(d.hi, start(&d.feet[1])), at(d.hi, level + out * EXT)],
                ],
                arrows: [
                    ArrowSpec {
                        tip: at(d.lo, level),
                        dir: unit_along(s_in),
                    },
                    ArrowSpec {
                        tip: at(d.hi, level),
                        dir: unit_along(-s_in),
                    },
                ],
                // TGAP off the line: above it, or (turned -90°) left of it.
                text_anchor: at(tc, level - TGAP),
                text_rot_deg: if horizontal { 0.0 } else { -90.0 },
                label: d.label.clone(),
                dim_id: d.dim_id.clone(),
                owner_view: owner,
                stack: None,
                boxed: false,
                ext_breaks: Default::default(),
                ordinate: false,
                inspection: false,
                lettering: letters,
                arc: None,
            });
        }
    }

    // ALIGNED dimensions, after the stacks, bands and leaders: each takes the
    // nearest lane along its own normal where its number is clear of every
    // text, line and other view and outside this view's geometry (the
    // quality check's `DimensionOnGeometry`), its lines run through no text,
    // and it is not printed on another dimension's lines
    // (`verify::on_each_others_lines`). None clear: not placed, and owed by
    // the certificate.
    if !aligned.is_empty() {
        let centre = [0.5 * (bbox[0] + bbox[2]), 0.5 * (bbox[1] + bbox[3])];
        let reach = (bbox[2] - bbox[0]).hypot(bbox[3] - bbox[1]) + letters.standoff;
        let mut texts: Vec<Rect2> = result.iter().map(placed_text_box).collect();
        let mut lines: Vec<[[f64; 2]; 2]> = result
            .iter()
            .flat_map(placed_line_segments)
            .chain(ink_lines.iter().copied())
            .collect();
        let outside_frame = |p: [f64; 2]| {
            frame.is_some_and(|f| p[0] < f[0] || p[1] < f[1] || p[0] > f[2] || p[1] > f[3])
        };
        for d in &aligned {
            let blocked = |pd: &PlacedDimension| {
                let r = placed_text_box(pd);
                let text_blocked = outside_frame([r.x0, r.y0])
                    || outside_frame([r.x1, r.y1])
                    || r.intersects(&gr, 0.0)
                    || obstacles.iter().any(|o| o.intersects(&r, 0.0))
                    || texts.iter().any(|t| t.intersects(&r, 0.0))
                    || lines.iter().any(|l| segment_crosses_rect(l, &r));
                text_blocked
                    || placed_line_segments(pd).iter().any(|s| {
                        texts.iter().any(|t| segment_crosses_rect(s, t))
                            || obstacles.iter().any(|o| segment_crosses_rect(s, o))
                            || s.iter().any(|&p| outside_frame(p))
                    })
                    || result
                        .iter()
                        .any(|other| super::verify::on_each_others_lines(pd, other))
            };
            // How many lines already drawn its lines cross: the lane
            // crossing none, else the fewest, is taken.
            let crossings = |pd: &PlacedDimension| {
                placed_line_segments(pd)
                    .iter()
                    .map(|s| {
                        lines
                            .iter()
                            .filter(|l| super::spaces::segments_cross(s, l))
                            .count()
                    })
                    .sum::<usize>()
            };
            if let Some(pd) = place_aligned(
                d,
                owner,
                letters,
                centre,
                reach,
                Some(gr),
                &blocked,
                &crossings,
            ) {
                texts.push(placed_text_box(&pd));
                lines.extend(placed_line_segments(&pd));
                result.push(pd);
            }
        }
    }

    // Authored presentation: the stacked tolerance / basic box of the label
    // as placed, then the recorded drag.
    for pd in &mut result {
        let id = base_dim_id(&pd.dim_id);
        let Some((ink, shift)) = inks.get(id) else {
            continue;
        };
        if pd.label == ink.label {
            pd.stack = ink.stack.clone();
            pd.boxed = ink.boxed;
            pd.inspection = ink.inspection;
        }
        if let Some(&(arrows, text)) = flips.get(id) {
            if pd.dim_id == id {
                if arrows {
                    flip_arrows(pd);
                }
                if text {
                    flip_text(pd);
                }
            }
        }
        if let Some(by) = shift {
            shift_placed_dimension(pd, *by);
        }
    }

    // What no lane order keeps clear -- an extension line run out across
    // another dimension's number -- is broken round the number.
    break_extension_lines_round_numbers(&mut result);

    result
}

/// How far a dimension line runs on past an arrowhead turned to the outside
/// of its extension line (sheet mm): the arrow's length and a gap.
const OUTSIDE_ARROW_RUN_MM: f64 = 4.0;

/// A straight dimension: a line between two extension lines, not an
/// ordinate value, an angle's arc, a leader or a point callout.
fn is_straight(pd: &PlacedDimension) -> bool {
    let len = |s: &[[f64; 2]; 2]| (s[0][0] - s[1][0]).hypot(s[0][1] - s[1][1]);
    !pd.ordinate
        && pd.arc.is_none()
        && len(&pd.line) > 1e-6
        && len(&pd.ext[0]) > 1e-6
        && len(&pd.ext[1]) > 1e-6
}

/// Turn a straight dimension's arrowheads to the other side of their
/// extension lines (`arrows_flipped`): inside -> outside, pointing in, with
/// the dimension line run on past each; outside -> inside. The tips stay on
/// the extension lines, so the span it states does not change.
pub(crate) fn flip_arrows(pd: &mut PlacedDimension) {
    if !is_straight(pd) {
        return;
    }
    let [t0, t1] = [pd.arrows[0].tip, pd.arrows[1].tip];
    let (dx, dy) = (t1[0] - t0[0], t1[1] - t0[1]);
    let len = dx.hypot(dy);
    if len < 1e-9 {
        return;
    }
    let u = [dx / len, dy / len];
    for ar in &mut pd.arrows {
        ar.dir = [-ar.dir[0], -ar.dir[1]];
    }
    // Pointing in from outside: the base of arrow 0 lies before t0.
    let outside = pd.arrows[0].dir[0] * u[0] + pd.arrows[0].dir[1] * u[1] < 0.0;
    let along = |p: [f64; 2]| (p[0] - t0[0]) * u[0] + (p[1] - t0[1]) * u[1];
    let (mut lo, mut hi) = (
        along(pd.line[0]).min(along(pd.line[1])),
        along(pd.line[0]).max(along(pd.line[1])),
    );
    if outside {
        lo = lo.min(-OUTSIDE_ARROW_RUN_MM);
        hi = hi.max(len + OUTSIDE_ARROW_RUN_MM);
    } else {
        lo = lo.min(0.0);
        hi = hi.max(len);
    }
    let at = |s: f64| [t0[0] + u[0] * s, t0[1] + u[1] * s];
    pd.line = [at(lo), at(hi)];
}

/// Put a straight dimension's text on the other side of its dimension line
/// (`text_flipped`): mirrored across the line, at the same distance from it.
pub(crate) fn flip_text(pd: &mut PlacedDimension) {
    if !is_straight(pd) {
        return;
    }
    let [p0, p1] = pd.line;
    let (dx, dy) = (p1[0] - p0[0], p1[1] - p0[1]);
    let len = dx.hypot(dy);
    if len < 1e-9 {
        return;
    }
    let n = [-dy / len, dx / len];
    let b = placed_text_box(pd);
    let c = [0.5 * (b.x0 + b.x1), 0.5 * (b.y0 + b.y1)];
    let s = (c[0] - p0[0]) * n[0] + (c[1] - p0[1]) * n[1];
    pd.text_anchor = [
        pd.text_anchor[0] - 2.0 * s * n[0],
        pd.text_anchor[1] - 2.0 * s * n[1],
    ];
}

/// A length a view draws true only ALIGNED
/// ([`super::dimensioning::draws_aligned`]), waiting for its place: the
/// feature's two points on the sheet, its text, id and drawn text width.
struct AlignedLin {
    a: [f64; 2],
    b: [f64; 2],
    label: String,
    dim_id: String,
    text_w: f64,
}

/// Place one ALIGNED dimension (ISO 129-1): its dimension line parallel to
/// the feature's direction, offset from it along the normal by a lane
/// distance (`Lettering::standoff + i * Lettering::lane_pitch`, out to `reach`), the side pointing away
/// from the view's `centre` first; extension lines square to it from `GAP`
/// off the feature to `EXT` past the line; the number turned with the line,
/// read from the bottom or the right (angle in [-90, 90)), `TGAP` off it on
/// its upper side -- centred in the span when it fits between the
/// arrowheads, else beyond the end with the line run on under it and the
/// arrowheads outside. Of the lanes `blocked` does not refuse, the first
/// whose lines cross no line already drawn (`crossings` 0) is taken, else
/// the one crossing the fewest (the nearest of equals): a leader's leg
/// crossed by an extension line reads as a tangle (CADGenBench 112's
/// near-level "37.54" ran its extension lines through seven leaders).
/// `None` when no lane is clear.
///
/// `keep_out` is a rectangle the number may not overlap (the view's
/// geometry, `DimensionOnGeometry`): a lane whose number would be anchored
/// strictly inside it is refused before it is built and scored -- the text
/// box straddles its anchor, so `blocked` would refuse it anyway, and on a
/// feature deep inside a big view (CADGenBench 109) most lanes are such.
fn place_aligned(
    d: &AlignedLin,
    owner: usize,
    letters: Lettering,
    centre: [f64; 2],
    reach: f64,
    keep_out: Option<Rect2>,
    blocked: &dyn Fn(&PlacedDimension) -> bool,
    crossings: &dyn Fn(&PlacedDimension) -> usize,
) -> Option<PlacedDimension> {
    let (mut a, mut b) = (d.a, d.b);
    let len = (b[0] - a[0]).hypot(b[1] - a[1]);
    if len < 1e-9 {
        return None;
    }
    let mut u = [(b[0] - a[0]) / len, (b[1] - a[1]) / len];
    let mut theta = u[1].atan2(u[0]).to_degrees();
    // Read from the bottom or the right: the text runs left to right, or
    // bottom to top.
    if !(-90.0..90.0).contains(&theta) {
        std::mem::swap(&mut a, &mut b);
        u = [-u[0], -u[1]];
        theta = u[1].atan2(u[0]).to_degrees();
    }
    // The number's upper side (SVG y down): (0, -1) turned by theta.
    let up = {
        let t = theta.to_radians();
        [t.sin(), -t.cos()]
    };
    let mid = [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])];
    let outward = (mid[0] - centre[0]) * up[0] + (mid[1] - centre[1]) * up[1] >= 0.0;
    let sides = if outward {
        [up, [-up[0], -up[1]]]
    } else {
        [[-up[0], -up[1]], up]
    };
    let at = |p: [f64; 2], n: [f64; 2], k: f64| [p[0] + n[0] * k, p[1] + n[1] * k];
    let fits = len >= d.text_w + 2.0 * AR_L + 1.0;
    // The clear lane crossing the fewest lines so far, nearest first.
    let mut best: Option<(usize, PlacedDimension)> = None;
    for n in sides {
        let mut k = letters.standoff;
        while k <= reach {
            let (l0, l1) = (at(a, n, k), at(b, n, k));
            let ext = [
                [at(a, n, GAP), at(l0, n, EXT)],
                [at(b, n, GAP), at(l1, n, EXT)],
            ];
            let (line, arrows, text_mid) = if fits {
                (
                    [l0, l1],
                    [
                        ArrowSpec { tip: l0, dir: u },
                        ArrowSpec {
                            tip: l1,
                            dir: [-u[0], -u[1]],
                        },
                    ],
                    [0.5 * (l0[0] + l1[0]), 0.5 * (l1[1] + l0[1])],
                )
            } else {
                // Beyond the far end: the arrowheads point in from outside,
                // the line runs on under the number.
                let run = AR_L + 0.5 + d.text_w;
                (
                    [at(l0, u, -(AR_L + 0.5)), at(l1, u, run)],
                    [
                        ArrowSpec {
                            tip: l0,
                            dir: [-u[0], -u[1]],
                        },
                        ArrowSpec { tip: l1, dir: u },
                    ],
                    at(l1, u, AR_L + 0.5 + 0.5 * d.text_w),
                )
            };
            let anchor = at(text_mid, up, TGAP);
            if keep_out.is_some_and(|r| {
                anchor[0] > r.x0 && anchor[0] < r.x1 && anchor[1] > r.y0 && anchor[1] < r.y1
            }) {
                k += letters.lane_pitch;
                continue;
            }
            let pd = PlacedDimension {
                line,
                ext,
                arrows,
                text_anchor: anchor,
                text_rot_deg: theta,
                label: d.label.clone(),
                dim_id: d.dim_id.clone(),
                owner_view: owner,
                stack: None,
                boxed: false,
                ext_breaks: Default::default(),
                arc: None,
                ordinate: false,
                inspection: false,
                lettering: letters,
            };
            if !blocked(&pd) {
                let n_cross = crossings(&pd);
                if n_cross == 0 {
                    return Some(pd);
                }
                if best.as_ref().map_or(true, |(c, _)| n_cross < *c) {
                    best = Some((n_cross, pd));
                }
            }
            k += letters.lane_pitch;
        }
    }
    best.map(|(_, pd)| pd)
}

/// How far across the band a moved ordinate value's extension line slants
/// from the knee to the value (paper mm).
const ORDINATE_JOG_MM: f64 = 3.0;
/// Air between two ordinate values along the band, beyond one text height
/// (paper mm): a word space (ISO 3098-1: 0.6 x the capital height, the
/// space map's TEXT-CLEAR) and a little more, so neighbouring values never
/// read as one phrase. At 1.0 mm every pair in CADGenBench 118's band of 20
/// was under a word space.
fn ordinate_value_gap(letters: Lettering) -> f64 {
    super::spaces::TEXT_WORD_SPACE_OF_H * CAP_HEIGHT_OF_EM * letters.text + 0.3
}

/// One value of an ordinate band: the feature's coordinate along the band
/// (sheet mm), its text and its id.
struct OrdinateValue {
    feature: f64,
    label: String,
    dim_id: String,
    text_w: f64,
}

/// Lay one ordinate band (ISO 129-1) for `values` -- the datum's `0` first,
/// then the locations -- on the first of `sides` (`(out, edge)`, as the
/// stack's) where every value's text is clear (`text_blocked` false) and
/// its lines' region is clear (`region_blocked` false). Each value is
/// written at the end of its extension line, read along it: turned -90 deg
/// on a horizontal ladder (lines vertical), level on a vertical one; values
/// closer than a text height plus [`ordinate_value_gap`] are spread in
/// order ([`super::ordinate::spread`]) and their lines jogged from the
/// band's knee. Returns the side taken, the band's depth from the part's
/// edge (paper mm) and the placed values; `None` when neither side has room.
fn place_ordinate_band(
    values: &[OrdinateValue],
    horizontal: bool,
    sides: &[(f64, f64); 2],
    owner: usize,
    letters: Lettering,
    text_blocked: &dyn Fn(&Rect2) -> bool,
    region_blocked: &dyn Fn(&Rect2) -> bool,
) -> Option<(usize, f64, Vec<PlacedDimension>)> {
    let font = letters.text;
    let features: Vec<f64> = values.iter().map(|v| v.feature).collect();
    let text_at = super::ordinate::spread(&features, font + ordinate_value_gap(letters));
    let max_w = values.iter().map(|v| v.text_w).fold(0.0_f64, f64::max);
    let depth = letters.standoff + ORDINATE_JOG_MM + TGAP + max_w;
    // A point at `along` the ladder and `across` it.
    let at = |along: f64, across: f64| -> [f64; 2] {
        if horizontal {
            [along, across]
        } else {
            [across, along]
        }
    };
    let (lo, hi) = features
        .iter()
        .chain(&text_at)
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &x| {
            (a.min(x), b.max(x))
        });
    'side: for (si, &(out, edge)) in sides.iter().enumerate() {
        let from = edge + out * GAP;
        let knee = edge + out * letters.standoff;
        let foot = knee + out * ORDINATE_JOG_MM;
        let text_start = foot + out * TGAP;
        let [p, q] = [at(lo, from), at(hi, foot)];
        let region = Rect2 {
            x0: p[0].min(q[0]),
            y0: p[1].min(q[1]),
            x1: p[0].max(q[0]),
            y1: p[1].max(q[1]),
        };
        if region_blocked(&region) {
            continue;
        }
        let mut placed = Vec::with_capacity(values.len());
        for (v, &t) in values.iter().zip(&text_at) {
            let [straight, slant] = super::ordinate::extension_line(v.feature, t, from, knee, foot);
            let seg = |s: [[f64; 2]; 2]| [at(s[0][0], s[0][1]), at(s[1][0], s[1][1])];
            let foot_pt = at(t, foot);
            let arrow = ArrowSpec {
                tip: foot_pt,
                dir: [1.0, 0.0],
            };
            // The value centred on its line's end, read along the line.
            let middle = text_start + out * 0.5 * v.text_w;
            let (text_anchor, text_rot_deg) = if horizontal {
                ([t + 0.5 * font, middle], -90.0)
            } else {
                ([middle, t + 0.5 * font], 0.0)
            };
            let pd = PlacedDimension {
                line: [foot_pt, foot_pt],
                ext: [seg(straight), seg(slant)],
                arrows: [arrow, arrow],
                text_anchor,
                text_rot_deg,
                label: v.label.clone(),
                dim_id: v.dim_id.clone(),
                owner_view: owner,
                stack: None,
                boxed: false,
                ext_breaks: Default::default(),
                arc: None,
                ordinate: true,
                inspection: false,
                lettering: letters,
            };
            if text_blocked(&placed_text_box(&pd)) {
                continue 'side;
            }
            placed.push(pd);
        }
        return Some((si, depth, placed));
    }
    None
}

/// Air left between a broken extension line and the number it is broken
/// round (paper mm).
const EXT_BREAK_CLEAR: f64 = 0.5;
/// Shortest piece a broken extension line may leave (paper mm): a stub
/// shorter than this no longer reads as part of the line.
const EXT_BREAK_MIN_PIECE: f64 = 1.0;

/// Break each extension line of a view's stacked dimensions where it would
/// run through the number of another of them (ISO 129-1: a dimension value
/// is not crossed by any line; an extension line may be interrupted there).
///
/// In a dense ladder every lane can have another dimension's extension line
/// across it, and a number may have no place along its own span that none
/// crosses: CADGenBench 124's FRONT, "12.5" between the ends of "29" and
/// "30" half a millimetre apart, and its TOP, "3x O20" taken outside its span
/// where "64.4" and "74.4" run out. The lane order keeps what it can clear
/// ([`clear_text_order`]); this takes out the rest.
///
/// Only an extension line is broken -- never a dimension line or a leader's
/// leg (`ext[0]` of a callout whose `ext[1]` is a point) -- and only where
/// both pieces stay legible: the piece at the part at least
/// [`EXT_BREAK_MIN_PIECE`] long, and the piece at the dimension line running
/// that much short of the line besides its overshoot. A crossing that cannot
/// be broken so is left whole, and the quality check reports it.
///
/// The break is recorded on the dimension ([`PlacedDimension::ext_breaks`])
/// and read through [`extension_line_pieces`] by the renderer and the check
/// alike, so the sheet certified is the sheet drawn.
fn break_extension_lines_round_numbers(placed: &mut [PlacedDimension]) {
    let has_length = |s: &[[f64; 2]; 2]| (s[1][0] - s[0][0]).hypot(s[1][1] - s[0][1]) > 1e-6;
    // The number each dimension prints, shrunk by the tolerance the check
    // allows a line grazing a box (`verify`'s 0.2 mm).
    let numbers: Vec<Option<Rect2>> = placed
        .iter()
        .map(|pd| {
            if pd.label.is_empty() {
                return None;
            }
            let t = placed_text_box(pd);
            let inner = Rect2 {
                x0: t.x0 + 0.2,
                y0: t.y0 + 0.2,
                x1: t.x1 - 0.2,
                y1: t.y1 - 0.2,
            };
            (inner.x1 > inner.x0 && inner.y1 > inner.y0).then_some(inner)
        })
        .collect();
    for (k, pd) in placed.iter_mut().enumerate() {
        // A stacked linear dimension: a dimension line and two extension
        // lines. A leader (point second line) and a point callout are not.
        if !has_length(&pd.line) || !has_length(&pd.ext[1]) {
            continue;
        }
        for i in 0..2 {
            let seg = pd.ext[i];
            let len = (seg[1][0] - seg[0][0]).hypot(seg[1][1] - seg[0][1]);
            if len < 1e-6 {
                continue;
            }
            // Fractions along the line where the pieces must survive: the
            // part's end, and the dimension line's (its overshoot `EXT` and
            // a stub inside it).
            let t_min = EXT_BREAK_MIN_PIECE / len;
            let t_max = 1.0 - (EXT + EXT_BREAK_MIN_PIECE) / len;
            let mut breaks: Vec<[f64; 2]> = Vec::new();
            for (j, number) in numbers.iter().enumerate() {
                let Some(number) = number else {
                    continue;
                };
                if j == k || !segment_crosses_rect(&seg, number) {
                    continue;
                }
                let around = Rect2 {
                    x0: number.x0 - 0.2 - EXT_BREAK_CLEAR,
                    y0: number.y0 - 0.2 - EXT_BREAK_CLEAR,
                    x1: number.x1 + 0.2 + EXT_BREAK_CLEAR,
                    y1: number.y1 + 0.2 + EXT_BREAK_CLEAR,
                };
                let Some((t0, t1)) = segment_span_in_rect(&seg, &around) else {
                    continue;
                };
                if t0 >= t_min && t1 <= t_max {
                    breaks.push([t0, t1]);
                }
            }
            if breaks.is_empty() {
                continue;
            }
            // Overlapping breaks are one break.
            breaks.sort_by(|a, b| a[0].partial_cmp(&b[0]).unwrap_or(std::cmp::Ordering::Equal));
            let mut merged: Vec<[f64; 2]> = Vec::with_capacity(breaks.len());
            for b in breaks {
                match merged.last_mut() {
                    Some(last) if b[0] <= last[1] => last[1] = last[1].max(b[1]),
                    _ => merged.push(b),
                }
            }
            pd.ext_breaks[i] = merged;
        }
    }
}

/// The part of a segment inside the closed rect `r`, as fractions `(t0, t1)`
/// of the segment from its start (Liang-Barsky), or `None` when it misses.
fn segment_span_in_rect(seg: &[[f64; 2]; 2], r: &Rect2) -> Option<(f64, f64)> {
    let [p, q] = *seg;
    let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (den, num) in [
        (-dx, p[0] - r.x0),
        (dx, r.x1 - p[0]),
        (-dy, p[1] - r.y0),
        (dy, r.y1 - p[1]),
    ] {
        if den == 0.0 {
            if num < 0.0 {
                return None;
            }
            continue;
        }
        let t = num / den;
        if den < 0.0 {
            t0 = t0.max(t);
        } else {
            t1 = t1.min(t);
        }
    }
    (t0 < t1).then_some((t0, t1))
}

/// Where a stacked dimension's number sits along its dimension line when
/// nothing is in the way: centred on a span that holds it, else outside past
/// its upper end (the first place the lane search tries). `(lo, hi, text_w)`
/// in paper mm along the stack's direction; returns the number's extent.
fn nominal_text_window(lo: f64, hi: f64, text_w: f64, tc: f64) -> (f64, f64) {
    let tc = if text_w > hi - lo {
        hi + AR_OUTSIDE_CLEAR + 0.5 * text_w
    } else {
        tc
    };
    (tc - 0.5 * text_w, tc + 0.5 * text_w)
}

/// Clearance between a stacked dimension's number and an extension line
/// (paper mm): the line's width and the quality check's 0.2 mm tolerance.
pub(crate) const TEXT_LINE_CLEAR: f64 = 0.3;

/// Where along its span a number that fits it is centred: the middle, unless
/// an end of another dimension of the stack (whose extension line runs across
/// this lane when that dimension is laid further out) falls under the number
/// there; then the place nearest the middle, still inside the span, that no
/// such end falls under. When there is none, the middle (the lane order then
/// keeps those lines short of it where it can: [`clear_text_order`]). A
/// number wider than its span goes outside it and is not moved here.
///
/// `ends` are the ends of every dimension of the stack, this one's included
/// (its own lines bound the number and never cross it).
fn clear_text_centre(lo: f64, hi: f64, text_w: f64, ends: &[f64]) -> f64 {
    let mid = 0.5 * (lo + hi);
    let half = 0.5 * text_w;
    // The number stays between its own extension lines.
    let (min_c, max_c) = (lo + half + TEXT_LINE_CLEAR, hi - half - TEXT_LINE_CLEAR);
    if min_c > max_c {
        return mid;
    }
    let others: Vec<f64> = ends
        .iter()
        .copied()
        .filter(|&e| e > lo + 1e-6 && e < hi - 1e-6)
        .collect();
    let blocked = |c: f64| {
        others
            .iter()
            .any(|&e| (e - c).abs() < half + TEXT_LINE_CLEAR)
    };
    if !blocked(mid) {
        return mid;
    }
    let mut candidates: Vec<f64> = others
        .iter()
        .flat_map(|&e| [e - half - TEXT_LINE_CLEAR, e + half + TEXT_LINE_CLEAR])
        .filter(|&c| c >= min_c - 1e-9 && c <= max_c + 1e-9)
        .collect();
    candidates.extend([min_c, max_c]);
    candidates.sort_by(|a, b| {
        (a - mid)
            .abs()
            .partial_cmp(&(b - mid).abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    candidates.into_iter().find(|&c| !blocked(c)).unwrap_or(mid)
}

/// The order a stack of parallel dimensions is laid outward from the part.
///
/// Extension lines run from the part out to their own dimension line, across
/// every lane nearer the part; a dimension laid further out than another
/// whose number covers one of its ends draws its extension line through that
/// number (CADGenBench 124: the heights of a stepped boss, lengths from 3.25
/// and 4 above the datum, struck through the "12.5" and "17.5" of the
/// locations laid inside them). So a dimension with an end inside another's
/// number goes nearer the part than that one; otherwise the shorter span goes
/// nearer, so the overall size sits outermost (ISO 129 practice).
///
/// `stack` is `(lo, hi, text_w, tc)` per dimension (`tc` from
/// [`clear_text_centre`]), sorted by span ascending; the
/// result is a permutation of its indices. Repeatedly the first dimension (in
/// span order) none of whose blockers is still waiting is taken; when every
/// waiting one is blocked (each covers another's end, a cycle), the first in
/// span order is taken, and the lane search keeps whichever crossing remains
/// off its strict pass or the quality check reports it.
fn clear_text_order(stack: &[(f64, f64, f64, f64)]) -> Vec<usize> {
    const CLEAR: f64 = TEXT_LINE_CLEAR;
    let n = stack.len();
    // An end of x lies under y's number.
    let covers = |x: usize, y: usize| -> bool {
        let (lo, hi, w, tc) = stack[y];
        let (t0, t1) = nominal_text_window(lo, hi, w, tc);
        let (xlo, xhi, _, _) = stack[x];
        [xlo, xhi].iter().any(|&e| e > t0 - CLEAR && e < t1 + CLEAR)
    };
    let mut waiting: Vec<usize> = (0..n).collect();
    let mut order = Vec::with_capacity(n);
    while !waiting.is_empty() {
        let pick = waiting
            .iter()
            .position(|&y| {
                !waiting
                    .iter()
                    .any(|&x| x != y && covers(x, y) && !covers(y, x))
            })
            .unwrap_or(0);
        order.push(waiting.remove(pick));
    }
    order
}

/// How deep the dimension lanes BELOW a view and to its LEFT run, in sheet
/// mm from the view's edge to the outermost ink, when the view has all the
/// room it wants (no frame, no neighbours): what the sheet layout must leave
/// beside the view for its dimensions. `(below, left)`; `0.0` for a side
/// with no stacked dimension.
pub(crate) fn dimension_band_depths(
    view: &ProjectedView,
    tabled_face_ids: &std::collections::HashSet<u32>,
    letters: Lettering,
) -> (f64, f64) {
    let Some(gr) = view_geometry_rect(view, 0.0) else {
        return (0.0, 0.0);
    };
    // An ordinate value is neither a stacked dimension nor a leader: its
    // band is measured on its own below (an unjogged value's `ext[1]` is a
    // point, the shape of a leader; a jogged one's is not, and is turned
    // -90 deg on a horizontal ladder, the rotation of a LEFT band).
    let stacked = |pd: &PlacedDimension| {
        !pd.ordinate
            && pd.arc.is_none()
            && ((pd.ext[1][0][0] - pd.ext[1][1][0]).abs() > 1e-9
                || (pd.ext[1][0][1] - pd.ext[1][1][1]).abs() > 1e-9)
    };
    // The stacks measured on their own: in this probe -- no frame, no
    // neighbours -- a leader's shoulder lands anywhere, and its leg then
    // pushed the numbers it crossed out lane after lane (a stack measured
    // 110 mm deep where the sheet needs a third of it). On the sheet the
    // leaders route round the lanes and a number slides past a leg.
    let leaders: std::collections::HashSet<String> =
        place_dimensions(view, 0.0, letters, 0, tabled_face_ids)
            .iter()
            .filter(|pd| !stacked(pd) && !pd.ordinate)
            .map(|pd| pd.dim_id.clone())
            .collect();
    let mut stacks_only = view.clone();
    stacks_only.dimensions.retain(|d| !leaders.contains(&d.id));
    let (mut below, mut left) = (0.0_f64, 0.0_f64);
    for pd in place_dimensions(&stacks_only, 0.0, letters, 0, tabled_face_ids) {
        if pd.ordinate {
            // The band reaches as far as its deepest value: below the part
            // for a horizontal ladder (vertical lines), left of it for a
            // vertical one. A band on the other side adds nothing here.
            let tb = placed_text_box(&pd);
            let vertical_lines = (pd.ext[0][0][0] - pd.ext[0][1][0]).abs() < 1e-9;
            if vertical_lines {
                below = below.max(tb.y1 - gr.y1);
            } else {
                left = left.max(gr.x0 - tb.x0);
            }
            continue;
        }
        if !stacked(&pd) || is_aligned_placement(&pd) {
            // A leader or a point callout; an aligned dimension, which
            // stands at its feature, in no band.
            continue;
        }
        if pd.text_rot_deg.abs() < 1e-6 {
            below = below.max(pd.line[0][1] + EXT - gr.y1);
        } else {
            left = left.max(gr.x0 - (pd.line[0][0] - TGAP - letters.text));
        }
    }
    (below, left)
}

/// Move a placed dimension by a recorded drag `[right, down]` (sheet mm), as
/// an engineer drags one in established CAD:
///
/// * a linear dimension: the drag ACROSS its dimension line moves the line
///   (its extension lines follow), the drag ALONG it slides the text;
/// * a leader callout: the shoulder and its text move, the arrow stays on
///   the feature and the leg is redrawn to the moved elbow;
/// * a point callout (an angle): the text moves.
pub(crate) fn shift_placed_dimension(pd: &mut PlacedDimension, by: [f64; 2]) {
    let degenerate = |seg: &[[f64; 2]; 2]| {
        (seg[0][0] - seg[1][0]).abs() < 1e-9 && (seg[0][1] - seg[1][1]).abs() < 1e-9
    };
    let [dx, dy] = by;
    if pd.ordinate {
        // An ordinate value: the number moves and its extension line is
        // jogged to it -- the line stays on its feature up to the knee
        // (`ext[0]`), the slant (`ext[1]`) runs from the knee to the moved
        // foot. Moved wholesale, like a point callout, the line left the
        // feature it locates.
        pd.ext[1][0] = pd.ext[0][1];
        pd.ext[1][1][0] += dx;
        pd.ext[1][1][1] += dy;
        for p in pd.line.iter_mut() {
            p[0] += dx;
            p[1] += dy;
        }
        for a in &mut pd.arrows {
            a.tip[0] += dx;
            a.tip[1] += dy;
        }
        pd.text_anchor[0] += dx;
        pd.text_anchor[1] += dy;
        return;
    }
    if pd.arc.is_some() {
        // An angular dimension: its arc and extension lines stay on the
        // feature; the number moves.
        pd.text_anchor[0] += dx;
        pd.text_anchor[1] += dy;
        return;
    }
    if degenerate(&pd.line) {
        // Point callout / a leader's second text line.
        for p in pd
            .line
            .iter_mut()
            .chain(pd.ext.iter_mut().flat_map(|e| e.iter_mut()))
        {
            p[0] += dx;
            p[1] += dy;
        }
        for a in &mut pd.arrows {
            a.tip[0] += dx;
            a.tip[1] += dy;
        }
        pd.text_anchor[0] += dx;
        pd.text_anchor[1] += dy;
        return;
    }
    if degenerate(&pd.ext[1]) {
        // Leader: `ext[0]` is the leg (feature edge -> elbow), `line` the
        // shoulder.
        for p in pd.line.iter_mut().chain(pd.ext[1].iter_mut()) {
            p[0] += dx;
            p[1] += dy;
        }
        pd.ext[0][1][0] += dx;
        pd.ext[0][1][1] += dy;
        pd.arrows[1].tip[0] += dx;
        pd.arrows[1].tip[1] += dy;
        pd.text_anchor[0] += dx;
        pd.text_anchor[1] += dy;
        let (vx, vy) = (
            pd.ext[0][1][0] - pd.ext[0][0][0],
            pd.ext[0][1][1] - pd.ext[0][0][1],
        );
        let len = vx.hypot(vy);
        if len > 1e-9 {
            pd.arrows[0].dir = [vx / len, vy / len];
        }
        return;
    }
    if is_aligned_placement(pd) {
        // An aligned dimension: the drag across its own line moves the line
        // (its extension lines' far ends and arrowheads follow), the drag
        // along it slides the number.
        let [[x0, y0], [x1, y1]] = pd.line;
        let len = (x1 - x0).hypot(y1 - y0);
        let n = [-(y1 - y0) / len, (x1 - x0) / len];
        let k = dx * n[0] + dy * n[1];
        let across = [k * n[0], k * n[1]];
        for p in &mut pd.line {
            p[0] += across[0];
            p[1] += across[1];
        }
        for e in &mut pd.ext {
            e[1][0] += across[0];
            e[1][1] += across[1];
        }
        for a in &mut pd.arrows {
            a.tip[0] += across[0];
            a.tip[1] += across[1];
        }
        pd.text_anchor[0] += dx;
        pd.text_anchor[1] += dy;
        return;
    }
    let horizontal = (pd.line[0][1] - pd.line[1][1]).abs() < 1e-9;
    if horizontal {
        for p in &mut pd.line {
            p[1] += dy;
        }
        for e in &mut pd.ext {
            e[1][1] += dy;
        }
        for a in &mut pd.arrows {
            a.tip[1] += dy;
        }
        pd.text_anchor[0] += dx;
        pd.text_anchor[1] += dy;
    } else {
        for p in &mut pd.line {
            p[0] += dx;
        }
        for e in &mut pd.ext {
            e[1][0] += dx;
        }
        for a in &mut pd.arrows {
            a.tip[0] += dx;
        }
        pd.text_anchor[0] += dx;
        pd.text_anchor[1] += dy;
    }
}

// ── Unit tests ─────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::dimensioning::{standard_drawing, standard_drawing_auto};
    use crate::drawing::svg::render_drawing_svg;
    use crate::drawing::types::{
        Drawing, Polyline2d, ProjectedView, ProjectedViewId, ProjectionType, SheetSize, ViewExtent,
        ViewSource,
    };
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

    fn simple_view(name: &str, proj: ProjectionType, pos: [f64; 2]) -> ProjectedView {
        let outline = Polyline2d::from_points(vec![
            [-10.0, -10.0],
            [10.0, -10.0],
            [10.0, 10.0],
            [-10.0, 10.0],
            [-10.0, -10.0],
        ]);
        ProjectedView {
            id: ProjectedViewId::new(),
            name: name.to_string(),
            projection: proj,
            source: ViewSource::Part {
                part_id: uuid::Uuid::nil(),
                solid_id: 0,
            },
            position_mm: pos,
            scale: 1.0,
            polylines: vec![outline],
            extent: ViewExtent {
                min_x: -10.0,
                min_y: -10.0,
                max_x: 10.0,
                max_y: 10.0,
            },
            dimensions: Vec::new(),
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
        }
    }

    fn tag_site(tag: &str, centre: [f64; 2]) -> HoleSite {
        HoleSite {
            tag: tag.to_string(),
            group: "A".to_string(),
            diameter_mm: 2.4,
            x_label: "\u{2014}".to_string(),
            y_label: "\u{2014}".to_string(),
            x_mm: 0.0,
            y_mm: 0.0,
            dia_label: "\u{00D8}2.4".to_string(),
            depth_label: "THRU".to_string(),
            is_through: true,
            depth_mm: Some(5.0),
            axial_centre: Some(centre),
            world_centre: None,
            face_entities: Vec::new(),
            datum: None,
            tolerance: None,
            axis: None,
            diameter_id: String::new(),
        }
    }

    /// A place for a table has the table's size on every sheet, and the ink of
    /// the sheet is kept off all of it. On an upright A4 the slot beside the
    /// title block was squeezed to the paper there, and the squeezed strip was
    /// free (part 081).
    ///
    /// Mutation: end the slot at the title block again -> 60 mm of table in a
    /// strip of 6 -> RED.
    #[test]
    fn a_tables_place_has_the_tables_size() {
        use crate::drawing::types::{Sheet, SheetOrientation};
        let paper = TablePaper {
            kind: TableKind::Hole,
            w: 60.0,
            h: 40.0,
        };
        for size in [SheetSize::A4, SheetSize::A3, SheetSize::A2] {
            for orientation in [SheetOrientation::Portrait, SheetOrientation::Landscape] {
                let sheet = Sheet { size, orientation };
                for free in [true, false] {
                    let (Ok(r) | Err(r)) = table_spot(&sheet, &[], paper, None, |_| free);
                    assert!(
                        (r.x1 - r.x0 - paper.w).abs() < 1e-9
                            && (r.y1 - r.y0 - paper.h).abs() < 1e-9,
                        "{sheet:?}: {r:?}"
                    );
                }
            }
        }
    }

    /// A tag wider than the paper beside its hole is set inside the outline,
    /// over the hole, and the extension lines on that side run past it:
    /// "A1, B1" on a hole 6 mm from the part's left edge took the height of
    /// the hole on both sides, and a location ending there had no lane at
    /// any distance.
    ///
    /// Mutation: drop `within` from `hole_tag_homes` -> a reserved place stands
    /// out of the outline -> RED.
    #[test]
    fn a_wide_hole_tag_leaves_the_outline_edge_to_the_extension_lines() {
        let letters = Lettering::for_capitals(3.5);
        let mut d = Drawing::new("tag", SheetSize::A2);
        // 20 x 20 mm, holes 5 mm from the left and the right edge: a tag on
        // each would close both sides.
        let mut view = simple_view("TOP", ProjectionType::Top, [200.0, 200.0]);
        view.scale = 2.0;
        view.dimensions = vec![len_dim("14.5", [-10.0, -10.0], [-10.0, 4.5])];
        d.add_view(view);
        d.axial_view_idx = Some(0);
        let h = d.sheet().height();
        let outline = view_geometry_rect(&d.views[0], h).expect("outline");
        let sites = [
            tag_site("A1, B1", [-7.0, 4.5]),
            tag_site("A2, B2", [7.0, 4.5]),
        ];
        let reserved = hole_tag_reservations(&d, &sites, h);
        assert_eq!(reserved.len(), 2);
        for (r, s) in reserved.iter().zip(&sites) {
            assert!(
                r.x0 >= outline.x0 - 1e-9 && r.x1 <= outline.x1 + 1e-9,
                "{r:?} out of {outline:?}"
            );
            let c = hole_tag_centre(&d.views[0], s.axial_centre.expect("centre"), h);
            let near = [c[0].clamp(r.x0, r.x1), c[1].clamp(r.y0, r.y1)];
            let gap = (near[0] - c[0]).hypot(near[1] - c[1]) - 1.2 * d.views[0].scale;
            assert!(
                (0.0..1.0).contains(&gap),
                "{r:?} is beside its hole at {c:?}"
            );
        }
        let placed = place_dimensions_among(
            &d.views[0],
            h,
            letters,
            0,
            &std::collections::HashSet::new(),
            Some([10.0, 10.0, 584.0, 410.0]),
            &reserved,
            &[],
            &Default::default(),
            crate::units::LengthUnit::default(),
            &[],
        );
        assert_eq!(placed.len(), 1, "the location beside the tags is drawn");

        // A line of the part through every place: no place is clean, and the
        // tags still stay inside.
        d.views[0].polylines.extend((0..=40).map(|i| {
            let y = -10.0 + 0.5 * f64::from(i);
            Polyline2d::from_points(vec![[-10.0, y], [10.0, y]])
        }));
        let ink = outline_ink(&d.views[0], h);
        for r in hole_tag_reservations(&d, &sites, h) {
            assert!(!clear_of_ink(&r, 0.0, &ink), "{r:?} is on a line");
            assert!(
                r.x0 >= outline.x0 - 1e-9 && r.x1 <= outline.x1 + 1e-9,
                "{r:?} out of {outline:?}"
            );
        }
    }

    /// Four small holes in a row, 5 mm apart on the paper: no tag is printed
    /// over a hole, its own or a neighbour's. A hole the letters fit in keeps
    /// its tag inside. On a benchmark sheet A3, A4, A7 and A8 each covered the
    /// mark of the hole before. A small hole beside a wide one, up and to the
    /// right of it, may not have its tag there; nor when its own place is
    /// taken and it has to look for the next.
    ///
    /// Mutation: put the tag on its hole's centre whatever its size, or drop
    /// `clear_of_rims` from the homes or from the free test -> RED.
    #[test]
    fn a_hole_tag_covers_no_hole() {
        let letters = Lettering::for_capitals(3.5);
        let mut d = Drawing::new("tags", SheetSize::A2);
        let mut view = simple_view("TOP", ProjectionType::Top, [300.0, 200.0]);
        view.polylines = vec![Polyline2d::from_points(vec![
            [-80.0, -80.0],
            [80.0, -80.0],
            [80.0, 80.0],
            [-80.0, 80.0],
            [-80.0, -80.0],
        ])];
        view.scale = 0.5;
        d.add_view(view);
        d.axial_view_idx = Some(0);
        let h = d.sheet().height();
        let mut sites: Vec<HoleSite> = [0.0, 10.0, 20.0, 30.0]
            .iter()
            .enumerate()
            .map(|(i, &x)| tag_site(&format!("A{}", i + 1), [x, 0.0]))
            .collect();
        let mut wide = tag_site("B1", [-40.0, 0.0]);
        wide.diameter_mm = 36.0;
        sites.push(wide);
        sites.push(tag_site("C1", [-57.0, -17.0]));
        let rims = hole_tag_rims(&d.views[0], &hole_tag_groups(&sites), h);
        assert_eq!(rims.len(), 6, "fixture: six holes");
        let homes = hole_tag_reservations(&d, &sites, h);
        let placed = place_hole_tags(
            &d.views[0],
            0,
            &sites,
            h,
            letters,
            Rect2 {
                x0: 10.0,
                y0: 10.0,
                x1: 584.0,
                y1: 410.0,
            },
            vec![homes[5]],
            &[],
        );
        assert_eq!((homes.len(), placed.len()), (6, 6));
        let boxes: Vec<Rect2> = placed.iter().map(|(_, item)| item.bbox).collect();
        for (i, b) in homes.iter().chain(&boxes).enumerate() {
            for &([cx, cy], r) in &rims {
                let over = cx > b.x0 - r && cx < b.x1 + r && cy > b.y0 - r && cy < b.y1 + r;
                assert!(
                    !over || r > 5.0,
                    "{i}: {b:?} is over the hole at {cx}, {cy}"
                );
                // The wide hole's rim: all of the tag is on one side of it.
                let nearest = [cx.clamp(b.x0, b.x1), cy.clamp(b.y0, b.y1)];
                let out = (nearest[0] - cx).hypot(nearest[1] - cy) > r;
                let within = [b.x0, b.x1]
                    .iter()
                    .all(|x| [b.y0, b.y1].iter().all(|y| (x - cx).hypot(y - cy) < r));
                assert!(out || within, "{i}: {b:?} is across the rim at {cx}, {cy}");
            }
        }
        for (i, a) in boxes.iter().enumerate() {
            assert!(boxes[i + 1..].iter().all(|b| !a.intersects(b, 0.0)));
        }
        let ([cx, cy], _) = rims[4];
        let b1 = placed[4].0.text_anchor;
        assert!(
            (b1[0] - cx).hypot(b1[1] - cy) < 1e-9,
            "B1 is inside its hole"
        );
    }

    /// A small hole 4 mm from a plate's top edge and 4 mm from an edge that runs
    /// up its left: its tag goes below right, where neither edge runs through it.
    /// Boxed in on every side, it goes out on a leader.
    ///
    /// Mutation: call every place clean -> it stands above right, across the
    /// top edge -> RED.
    #[test]
    fn a_hole_tag_is_not_printed_across_the_parts_edge() {
        let letters = Lettering::for_capitals(3.5);
        let h = 420.0;
        let place = |lines: Vec<Vec<[f64; 2]>>| {
            let mut view = simple_view("FRONT", ProjectionType::Front, [300.0, 200.0]);
            view.polylines = lines.into_iter().map(Polyline2d::from_points).collect();
            let sites = [tag_site("A1", [0.0, 0.0])];
            let frame = Rect2 {
                x0: 10.0,
                y0: 10.0,
                x1: 584.0,
                y1: 410.0,
            };
            let mut placed = place_hole_tags(&view, 0, &sites, h, letters, frame, vec![], &[]);
            let (tag, item) = placed.remove(0);
            assert!(
                clear_of_ink(&item.bbox, 0.9, &outline_ink(&view, h)),
                "{tag:?}"
            );
            tag
        };
        // The step above keeps the paper over the edge within the outline.
        let step = vec![[-4.0, -40.0], [-4.0, 4.0], [40.0, 4.0], [40.0, 40.0]];
        let far = vec![[-60.0, -40.0], [-60.0, 40.0], [60.0, 40.0], [60.0, -40.0]];
        let tag = place(vec![step, far.clone()]);
        assert!(tag.leader.is_none(), "{tag:?}");
        assert!(tag.text_anchor[0] > 300.0 && tag.text_anchor[1] > h - 200.0);
        // A line half a millimetre over the first place: near enough to print into
        // the letters. Mutation: ask for bare paper only -> the tag stays there -> RED.
        let half = hole_tag_half_extent("A1", letters);
        let first = hole_tag_places([300.0, h - 200.0], &[1.2], half)[0];
        let over = h - 200.0 - (first.y0 - 0.5);
        let tag = place(vec![vec![[-60.0, over], [60.0, over]], far.clone()]);
        assert!(tag.leader.is_none(), "{tag:?}");
        assert!(tag.text_anchor[1] > h - 200.0, "{tag:?} is under the line");
        let boxed = [[-3.0, -3.0], [3.0, -3.0], [3.0, 3.0], [-3.0, 3.0]];
        let boxed = boxed.iter().cycle().take(5).copied().collect();
        assert!(place(vec![boxed, far]).leader.is_some());
    }

    /// A bore and its counterbore share one tag. It covers neither circle, and
    /// where only the paper beside the part is free it goes there on a leader. On
    /// a benchmark block "A3, B3" was printed over the bore, and "A2, B2" stood
    /// alone off the part.
    ///
    /// Mutation: keep only the larger diameter of an axis -> the tag is on the
    /// bore; drop `inside_outline` from the places without a leader -> RED.
    #[test]
    fn a_tag_of_a_counterbored_hole_covers_neither_circle() {
        let letters = Lettering::for_capitals(3.5);
        let mut view = simple_view("FRONT", ProjectionType::Front, [300.0, 200.0]);
        view.polylines = vec![Polyline2d::from_points(vec![
            [-20.0, -20.0],
            [20.0, -20.0],
            [20.0, 20.0],
            [-20.0, 20.0],
            [-20.0, -20.0],
        ])];
        view.scale = 2.0;
        let h = 420.0;
        let mut bore = tag_site("A1", [-12.0, 12.0]);
        bore.diameter_mm = 5.1;
        let mut mouth = tag_site("B1", [-12.0, 12.0]);
        mouth.diameter_mm = 18.0;
        let sites = [bore, mouth];
        let rims = hole_tag_rims(&view, &hole_tag_groups(&sites), h);
        assert_eq!(rims.len(), 2, "fixture: two circles, one axis");
        let place = |obstacles: Vec<Rect2>| {
            let frame = Rect2 {
                x0: 10.0,
                y0: 10.0,
                x1: 584.0,
                y1: 410.0,
            };
            let mut placed = place_hole_tags(&view, 0, &sites, h, letters, frame, obstacles, &[]);
            assert_eq!(placed.len(), 1, "one axis, one tag");
            placed.remove(0)
        };
        let (_, item) = place(Vec::new());
        assert!(clear_of_rims(&item.bbox, &rims), "{:?}", item.bbox);
        // All of the part right of the hole's left rim is taken.
        let ([cx, cy], r) = rims[1];
        let taken = Rect2 {
            x0: cx - r + 1.0,
            y0: cy - 60.0,
            x1: cx + 80.0,
            y1: cy + 60.0,
        };
        let (tag, item) = place(vec![taken]);
        assert!(
            !inside_outline(&view, h, &item.bbox),
            "fixture: off the part"
        );
        assert!(clear_of_rims(&item.bbox, &rims), "{:?}", item.bbox);
        assert!(tag.leader.is_some(), "{tag:?}");
    }

    /// A hole tag whose bore is crowded -- small holes close together, drawn
    /// reduced (part 107 on A3 at 1:2: holes 14 mm apart are 7 mm apart, and
    /// "A1" was printed over "A2") -- moves out on a leader from the bore's
    /// edge to free paper, instead of falling back onto the bore over the
    /// text there. Its leader crosses no text, and no tag overlaps another
    /// or any text.
    ///
    /// Mutation: drop the leader rings in `place_hole_tags` -> A1 falls back
    /// onto its bore, over the text there -> RED.
    #[test]
    fn a_crowded_hole_tag_moves_out_on_a_leader() {
        let mut view = simple_view("TOP", ProjectionType::Top, [100.0, 100.0]);
        view.scale = 0.5;
        let sheet_h = 297.0;
        let sites = [tag_site("A1", [0.0, 0.0]), tag_site("A2", [0.0, 14.0])];
        // A1's bore at sheet (100, 197); text beside it takes the tag's place
        // on the bore and all four places 4 mm off it (without covering the
        // bore itself).
        let text = |x0: f64, y0: f64, x1: f64, y1: f64| Rect2 { x0, y0, x1, y1 };
        let (sx, sy) = (100.0, 197.0);
        let obstacles = vec![
            text(94.0, 195.0, 98.5, 199.0),   // west of the bore
            text(98.0, 190.0, 102.0, 193.0),  // north
            text(103.0, 196.0, 107.0, 199.0), // east
            text(98.0, 201.0, 102.0, 204.0),  // south
        ];
        let frame = Rect2 {
            x0: 10.0,
            y0: 10.0,
            x1: 410.0,
            y1: 287.0,
        };
        let placed = place_hole_tags(
            &view,
            0,
            &sites,
            sheet_h,
            Lettering::for_capitals(2.5),
            frame,
            obstacles.clone(),
            &[],
        );
        assert_eq!(placed.len(), 2);
        let (a1, a1_item) = &placed[0];
        let leader = a1
            .leader
            .expect("A1 is drawn away from its bore, on a leader");
        // The leader starts on the bore's edge (r 0.6 mm on paper).
        let start = (leader[0][0] - sx).hypot(leader[0][1] - sy);
        assert!((start - 0.6).abs() < 1e-9, "starts {start} from the centre");
        for o in &obstacles {
            assert!(
                !a1_item.bbox.intersects(o, 0.2),
                "A1 {:?} on text {o:?}",
                a1_item.bbox
            );
        }
        // No tag on another, and A2 clear of the text too.
        assert!(!placed[0].1.bbox.intersects(&placed[1].1.bbox, 0.2));
        for o in &obstacles {
            assert!(!placed[1].1.bbox.intersects(o, 0.2), "A2 on text {o:?}");
        }
    }

    /// A tag whose hole stands in a field of dimension lines goes out past
    /// them, however far a dense stack reaches: here 18 mm on every side.
    /// Its leader may cross the lines; the tag itself is struck by none.
    ///
    /// Mutation: five rings of places again -> the tag is left on its hole
    /// with lines through it -> RED.
    #[test]
    fn a_hole_tag_goes_out_past_a_field_of_dimension_lines() {
        let mut view = simple_view("TOP", ProjectionType::Top, [100.0, 100.0]);
        view.scale = 0.5;
        // The bore at sheet (100, 197).
        let lines: Vec<[[f64; 2]; 2]> = (0..19)
            .map(|i| 82.0 + 2.0 * f64::from(i))
            .map(|x| [[x, 179.0], [x, 215.0]])
            .collect();
        let frame = Rect2 {
            x0: 10.0,
            y0: 10.0,
            x1: 410.0,
            y1: 287.0,
        };
        let placed = place_hole_tags(
            &view,
            0,
            &[tag_site("A1", [0.0, 0.0])],
            297.0,
            Lettering::for_capitals(2.5),
            frame,
            Vec::new(),
            &lines,
        );
        let (tag, item) = &placed[0];
        assert!(tag.leader.is_some(), "drawn on a leader: {tag:?}");
        assert!(
            !lines.iter().any(|s| segment_crosses_rect(s, &item.bbox)),
            "a line runs through the tag at {:?}",
            item.bbox
        );
    }

    /// A wide tag among dimension lines takes a pocket none of the eight ways
    /// out reaches: here one is free up and to the right of the hole, just
    /// wide enough for "A1, C1, D1", between lines and text everywhere else.
    /// A benchmark bracket's tag was left on its hole with six lines through
    /// it beside such a pocket.
    ///
    /// Mutation: drop the second pass (every 15 degrees) from
    /// `place_hole_tags` -> the tag is left on its hole -> RED.
    #[test]
    fn a_wide_hole_tag_finds_a_pocket_off_the_eight_ways() {
        let mut view = simple_view("TOP", ProjectionType::Top, [200.0, 200.0]);
        view.scale = 0.5;
        let letters = Lettering::for_capitals(3.5);
        // The bore at sheet (200, 220) of an A2.
        let pocket = Rect2 {
            x0: 223.0,
            y0: 209.0,
            x1: 256.0,
            y1: 217.0,
        };
        // Lines every 3 mm across the paper round it, open at the pocket.
        let lines: Vec<[[f64; 2]; 2]> = (0..67)
            .map(|i| 121.0 + 3.0 * f64::from(i))
            .flat_map(|y| {
                if y > pocket.y0 && y < pocket.y1 {
                    vec![[[100.0, y], [pocket.x0, y]], [[pocket.x1, y], [320.0, y]]]
                } else {
                    vec![[[100.0, y], [320.0, y]]]
                }
            })
            .collect();
        let frame = Rect2 {
            x0: 10.0,
            y0: 10.0,
            x1: 584.0,
            y1: 410.0,
        };
        let placed = place_hole_tags(
            &view,
            0,
            &[tag_site("A1, C1, D1", [0.0, 0.0])],
            420.0,
            letters,
            frame,
            Vec::new(),
            &lines,
        );
        let (tag, item) = &placed[0];
        let leader = tag.leader.expect("drawn on a leader");
        assert!(
            !lines.iter().any(|s| segment_crosses_rect(s, &item.bbox)),
            "a line runs through the tag at {:?}",
            item.bbox
        );
        let [x, y] = leader[1];
        let b = &item.bbox;
        assert!(
            x >= b.x0 - 1e-6 && x <= b.x1 + 1e-6 && y >= b.y0 - 1e-6 && y <= b.y1 + 1e-6,
            "the leader ends on the tag: {leader:?}, {b:?}"
        );
    }

    /// A tag is not put on another tag's leader: on part 107 drawn 1:5, A4
    /// landed on the leader A1 had just been given. The second bore sits
    /// where the first tag's leader runs.
    ///
    /// Mutation: drop the `tag_leaders` test from `place_hole_tags` -> A2 is
    /// put on A1's leader -> RED.
    #[test]
    fn a_hole_tag_is_not_put_on_another_tags_leader() {
        let mut view = simple_view("TOP", ProjectionType::Top, [100.0, 100.0]);
        view.scale = 0.5;
        // A1's bore at sheet (100, 197). Text takes its place on the bore
        // and the four places 4 mm off it, but not the paper due east of
        // it: A1 goes out east, its leader along y 197 from x 100.6 to
        // 103.6. A2's bore at (101, 198.5): its tag there is clear of
        // every text and of A1's tag, but A1's leader runs through it.
        let text = |x0: f64, y0: f64, x1: f64, y1: f64| Rect2 { x0, y0, x1, y1 };
        let obstacles = vec![
            text(101.0, 195.2, 103.4, 196.5), // on the bore and east of it, above the leader
            text(98.0, 191.0, 102.0, 194.0),  // north
            text(98.0, 201.5, 102.0, 203.0),  // south
            text(93.0, 195.0, 97.0, 199.0),   // west
        ];
        let sites = [tag_site("A1", [0.0, 0.0]), tag_site("A2", [2.0, -3.0])];
        let frame = Rect2 {
            x0: 10.0,
            y0: 10.0,
            x1: 410.0,
            y1: 287.0,
        };
        let placed = place_hole_tags(
            &view,
            0,
            &sites,
            297.0,
            Lettering::for_capitals(2.5),
            frame,
            obstacles,
            &[],
        );
        let leaders: Vec<[[f64; 2]; 2]> = placed.iter().filter_map(|(t, _)| t.leader).collect();
        assert!(!leaders.is_empty(), "fixture: a tag goes out on a leader");
        for (t, item) in &placed {
            for l in placed
                .iter()
                .filter(|(o, _)| o.tag != t.tag)
                .filter_map(|(o, _)| o.leader)
            {
                assert!(
                    !segment_crosses_rect(&l, &item.bbox),
                    "{} {:?} is on another tag's leader {l:?}",
                    t.tag,
                    item.bbox
                );
            }
        }
    }

    /// A hole tag keeps its place on its hole, and a radius leader that
    /// would run through it is routed round it: the tag is tied to the hole,
    /// the leader can take another row. Part 115's tags found every place on
    /// and round their holes crossed by radius leaders and were printed on
    /// the lines ('5× R4.1' through 'A9, A10').
    ///
    /// Self-locating: a fillet at the view's bottom-left corner, its
    /// shoulder to the right of the view, so its leg runs across the view;
    /// the hole is put at the middle of the leg as routed with no hole
    /// there, so it is crossed unless the leader moves.
    ///
    /// Mutation: drop `tag_places` from the routing obstacles in
    /// `compute_layout` -> the leader keeps its line and the tag leaves the
    /// hole -> RED.
    #[test]
    fn a_leader_is_routed_round_a_hole_tags_place() {
        let h = SheetSize::A3.landscape().height();
        let sheet = |sites: Vec<HoleSite>| {
            let mut view = simple_view("TOP", ProjectionType::Top, [200.0, 150.0]);
            // An arc in the middle of the view: whichever edge its leader
            // leaves by, the leg crosses the view.
            let mut radius = pos_dim("4× R2", [0.0, 0.0], [0.0, 2.0]);
            radius.kind = "radius".to_string();
            view.dimensions = vec![radius];
            let mut d = Drawing::new("tag-place", SheetSize::A3);
            d.add_view(view);
            d.axial_view_idx = Some(0);
            d.hole_sites = sites;
            d
        };
        let bare = compute_layout(&sheet(Vec::new()));
        let leader = bare
            .dimensions
            .iter()
            .find(|p| p.label == "4× R2")
            .expect("the radius is placed");
        // The leg: the leader's longest line that is not its horizontal
        // shoulder.
        let longest = placed_line_segments(leader)
            .into_iter()
            .filter(|s| (s[1][1] - s[0][1]).abs() > 1e-6)
            .max_by(|a, b| {
                let len = |s: &[[f64; 2]; 2]| (s[1][0] - s[0][0]).hypot(s[1][1] - s[0][1]);
                len(a)
                    .partial_cmp(&len(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .expect("the leader has a leg");
        // A point on the leg inside the view: a quarter of the way out from
        // the arrow's end (the end nearer the view's origin).
        let origin = [200.0, h - 150.0];
        let from_origin = |p: [f64; 2]| (p[0] - origin[0]).hypot(p[1] - origin[1]);
        let (near, far) = if from_origin(longest[0]) <= from_origin(longest[1]) {
            (longest[0], longest[1])
        } else {
            (longest[1], longest[0])
        };
        let mid = [
            near[0] + 0.25 * (far[0] - near[0]),
            near[1] + 0.25 * (far[1] - near[1]),
        ];
        // Sheet (y down) to the view's coordinates (scale 1). The tag of a
        // small hole stands beside it: put the hole where its tag lands on the
        // leg.
        let on_view = |p: [f64; 2]| [p[0] - 200.0, (h - 150.0) - p[1]];
        let there = compute_layout(&sheet(vec![tag_site("A1", on_view(mid))]));
        let beside = there.hole_tags.first().expect("a tag").text_anchor;
        let centre = on_view([2.0 * mid[0] - beside[0], 2.0 * mid[1] - beside[1]]);
        assert!(
            centre[0].abs() < 10.0 && centre[1].abs() < 10.0,
            "fixture: the leg crosses the view, the hole is in it: {centre:?}"
        );
        let layout = compute_layout(&sheet(vec![tag_site("A1", centre)]));
        let tag = layout.hole_tags.first().expect("the tag is placed");
        assert!(
            (tag.text_anchor[0] - mid[0]).abs() < 1e-9
                && (tag.text_anchor[1] - mid[1]).abs() < 1e-9
                && tag.leader.is_none(),
            "the tag left its hole at {mid:?}: {:?}",
            tag
        );
        let leader = layout
            .dimensions
            .iter()
            .find(|p| p.label == "4× R2")
            .expect("the radius is still placed");
        let tag_box = layout
            .items
            .iter()
            .find(|it| it.kind == SheetItemKind::HoleTag)
            .expect("tag item")
            .bbox;
        assert!(
            !placed_line_segments(leader)
                .iter()
                .any(|l| segment_crosses_rect(l, &tag_box)),
            "the leader runs through the tag {tag_box:?}"
        );
    }

    /// A tag that cannot stay on its hole does not take the place a later
    /// tag has on its own: A1's text is crowded on and round its hole except
    /// to the east, where A2's hole is. A1 goes elsewhere and A2 stays on its
    /// hole. Part 115: 'A5, A6' went out onto 'A7, A8''s place, and A7, A8
    /// found no place left.
    ///
    /// Mutation: drop the later tags' places from `place_hole_tags`' free
    /// test -> A1 sits on A2's place and A2 leaves its hole -> RED.
    #[test]
    fn a_tag_leaving_its_hole_keeps_off_a_later_tags_place() {
        let mut view = simple_view("TOP", ProjectionType::Top, [100.0, 100.0]);
        view.scale = 0.5;
        // A plate both holes are well inside: its edge crosses neither tag.
        view.polylines = vec![Polyline2d::from_points(
            [
                [-40.0, -40.0],
                [40.0, -40.0],
                [40.0, 40.0],
                [-40.0, 40.0],
                [-40.0, -40.0],
            ]
            .to_vec(),
        )];
        // A1's bore at sheet (100, 197); A2's at (105.8, 197), where A1's
        // east place on its hole would be.
        let sites = [tag_site("A1", [0.0, 0.0]), tag_site("A2", [11.6, 0.0])];
        let text = |x0: f64, y0: f64, x1: f64, y1: f64| Rect2 { x0, y0, x1, y1 };
        let obstacles = vec![
            text(97.0, 196.0, 100.5, 198.0), // on A1's bore and west of it
            text(98.0, 191.0, 102.0, 193.5), // north
            text(98.0, 200.5, 102.0, 203.0), // south
        ];
        let frame = Rect2 {
            x0: 10.0,
            y0: 10.0,
            x1: 410.0,
            y1: 287.0,
        };
        let placed = place_hole_tags(
            &view,
            0,
            &sites,
            297.0,
            Lettering::for_capitals(2.5),
            frame,
            obstacles.clone(),
            &[],
        );
        assert_eq!(placed.len(), 2);
        let (a2, a2_item) = &placed[1];
        assert!(
            (a2.text_anchor[0] - 105.8).hypot(a2.text_anchor[1] - 197.0) < 6.0
                && a2.leader.is_none(),
            "A2 left its hole: {a2:?}"
        );
        let (a1, a1_item) = &placed[0];
        assert!(
            !a1_item.bbox.intersects(&a2_item.bbox, 0.2),
            "A1 {:?} on A2 {:?}",
            a1_item.bbox,
            a2_item.bbox
        );
        if let Some(l) = a1.leader {
            assert!(
                !segment_crosses_rect(&l, &a2_item.bbox),
                "A1's leader through A2"
            );
        }
        for o in &obstacles {
            assert!(!a1_item.bbox.intersects(o, 0.2), "A1 on text {o:?}");
        }
    }

    /// A counted radius ("2× R2") whose head fillet has no clear route ends
    /// its leader on another member instead of being drawn through the ink
    /// in the way: here the head's corner is boxed in by text (a hole tag's
    /// reserved place), the other fillet is free. Part 115's '11× R3' was
    /// drawn from its head across the view and through 'A9, A10'.
    ///
    /// Mutation: try only the head's point (drop the members from `tips`)
    /// -> the leader falls back through the text -> RED.
    #[test]
    fn a_counted_radius_ends_its_leader_on_a_free_member() {
        let mut view = simple_view("FRONT", ProjectionType::Front, [100.0, 150.0]);
        let mut radius = pos_dim("2× R2", [-9.0, -9.0], [-9.0, -7.0]);
        radius.kind = "radius".to_string();
        radius.members = vec!["r-a".to_string(), "r-b".to_string()];
        radius.member_points = vec![[-9.0, -9.0], [9.0, 9.0]];
        view.dimensions = vec![radius];
        // The head's corner at sheet (91, 156), boxed in.
        let boxed = Rect2 {
            x0: 87.0,
            y0: 152.0,
            x1: 95.0,
            y1: 160.0,
        };
        let placed = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
            Some([10.0, 10.0, 400.0, 287.0]),
            &[boxed],
            &[],
            &crate::drawing::dimension_edit::DimensionEdits::new(),
            crate::units::LengthUnit::default(),
        );
        let leader = placed.first().expect("the radius is placed");
        assert!(
            !placed_line_segments(leader)
                .iter()
                .any(|l| segment_crosses_rect(l, &boxed)),
            "the leader runs through the text: {:?}",
            leader.ext
        );
        let tip = leader.arrows[0].tip;
        assert!(
            (tip[0] - 109.0).abs() < 1e-6 && (tip[1] - 138.0).abs() < 1e-6,
            "the arrow is on the free fillet at (109, 138): {tip:?}"
        );
    }

    /// A 100 x 70 plate seen in plan, its origin at sheet (200, 150).
    fn plate_view() -> ProjectedView {
        let mut view = simple_view("TOP", ProjectionType::Top, [200.0, 150.0]);
        view.polylines = vec![Polyline2d::from_points(vec![
            [-50.0, -35.0],
            [50.0, -35.0],
            [50.0, 35.0],
            [-50.0, 35.0],
            [-50.0, -35.0],
        ])];
        view.extent = ViewExtent {
            min_x: -50.0,
            min_y: -35.0,
            max_x: 50.0,
            max_y: 35.0,
        };
        view
    }

    fn place_alone(view: &ProjectedView) -> Vec<PlacedDimension> {
        place_dimensions_routed(
            view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
            Some([10.0, 10.0, 410.0, 287.0]),
            &[],
            &[],
            &crate::drawing::dimension_edit::DimensionEdits::new(),
            crate::units::LengthUnit::default(),
        )
    }

    fn leg_length(pd: &PlacedDimension) -> f64 {
        let leg = pd.ext[0];
        (leg[1][0] - leg[0][0]).hypot(leg[1][1] - leg[0][1])
    }

    /// A leader leaves its view by the nearest clear edge. An arc 5 mm inside
    /// the top-left corner of a 100 mm wide view was led to a shoulder on the
    /// view's RIGHT, the leg across the whole view (NIST heatsink: "2× Ø4.76"
    /// and "2× Ø9.52" ran diagonally across TOP). Through the top edge the
    /// leg is a quarter of that.
    ///
    /// Mutation: let the first clear shoulder win (`first_clear_wins = true`)
    /// -> the leg is over 90 mm -> RED.
    #[test]
    fn a_leader_leaves_its_view_by_the_nearest_clear_edge() {
        let mut view = plate_view();
        let mut radius = pos_dim("R3", [-45.0, 30.0], [-45.0, 33.0]);
        radius.kind = "radius".to_string();
        view.dimensions = vec![radius];
        let placed = place_alone(&view);
        let leader = placed.first().expect("the radius is placed");
        let len = leg_length(leader);
        assert!(
            len < 30.0,
            "the leg crosses the view ({len:.1} mm): {:?}",
            leader.ext[0]
        );
        // Out through the top edge: the shoulder is above the view.
        let top_edge = 297.0 - 150.0 - 35.0;
        assert!(
            leader.line[0][1] < top_edge,
            "the shoulder is not above the view: {:?}",
            leader.line
        );
    }

    /// A counted hole callout ("2× Ø4") may end its leader on ANY member, and
    /// ends it on the one with the shortest clear way out. Only point
    /// callouts (radii, chamfers) were offered their members; a counted
    /// diameter was always led from its first, however far inside the view.
    ///
    /// Mutation: offer members to point callouts only (restore
    /// `.filter(|_| r == 0.0)` on the tips) -> the arrow is on the far member
    /// and the leg is over 60 mm -> RED.
    #[test]
    fn a_counted_hole_callout_is_led_from_its_nearest_member() {
        let mut view = plate_view();
        let mut hole = pos_dim("2× Ø4", [-42.0, 0.0], [-38.0, 0.0]);
        hole.kind = "diameter".to_string();
        hole.axis3 = Some([0.0, 0.0, 1.0]);
        hole.members = vec!["a".to_string(), "b".to_string()];
        hole.member_points = vec![[-40.0, 0.0], [45.0, 0.0]];
        view.dimensions = vec![hole];
        let placed = place_alone(&view);
        let leader = placed.first().expect("the callout is placed");
        let tip = leader.arrows[0].tip;
        // The second member's centre is at sheet (245, 147); the arrow ends
        // on its circle (r = 2).
        let off = (tip[0] - 245.0).hypot(tip[1] - 147.0);
        assert!(
            (off - 2.0).abs() < 1e-6,
            "the arrow is not on the member by the edge: {tip:?}"
        );
        let len = leg_length(leader);
        assert!(len < 30.0, "the leg is {len:.1} mm long");
    }

    /// A leader is not led out through the band the stacked dimensions use
    /// while another clear way exists: below the view lie the level
    /// dimensions' lanes, laid after the leaders, and a shoulder there would
    /// be crossed by them. An arc by the middle of the bottom edge of a view that has a
    /// level dimension goes out by the side instead.
    ///
    /// Mutation: never mark the bottom exit a last resort -> the shoulder is
    /// below the view, in the lanes -> RED.
    #[test]
    fn a_leader_keeps_out_of_the_stacked_dimensions_band() {
        let mut view = plate_view();
        let mut radius = pos_dim("R3", [0.0, -30.0], [0.0, -33.0]);
        radius.kind = "radius".to_string();
        let width = len_dim("100", [-50.0, -35.0], [50.0, -35.0]);
        view.dimensions = vec![radius, width];
        let placed = place_alone(&view);
        let leader = placed
            .iter()
            .find(|p| p.label == "R3")
            .expect("the radius is placed");
        let bottom_edge = 297.0 - 150.0 + 35.0;
        assert!(
            leader.line[0][1] < bottom_edge,
            "the shoulder is in the band below the view: {:?}",
            leader.line
        );
    }

    /// The gap under a view that is laid out later belongs to that view's
    /// lanes: a leader of the view below is not led up into it while another
    /// clear way exists. NIST CTC 03: FRONT's "R3.26" and "R0.54" went up
    /// into the gap under TOP and TOP's "211.46" then found no lane.
    ///
    /// Mutation: ignore `later_views` (`lanes_above = false`) -> the shoulder
    /// is above the view, in the gap -> RED.
    #[test]
    fn a_leader_keeps_out_of_the_gap_under_a_view_laid_out_later() {
        let mut view = plate_view();
        let mut radius = pos_dim("R3", [0.0, 30.0], [0.0, 33.0]);
        radius.kind = "radius".to_string();
        view.dimensions = vec![radius];
        let top_edge = 297.0 - 150.0 - 35.0;
        // Alone, the arc by the top edge is led out through it.
        let alone = place_alone(&view);
        assert!(
            alone[0].line[0][1] < top_edge,
            "fixture: the short way out is up: {:?}",
            alone[0].line
        );
        // With a view standing 40 mm above, it is not.
        let above = Rect2 {
            x0: 150.0,
            y0: top_edge - 110.0,
            x1: 250.0,
            y1: top_edge - 40.0,
        };
        let placed = place_dimensions_among(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
            Some([10.0, 10.0, 410.0, 287.0]),
            &[above],
            &[],
            &crate::drawing::dimension_edit::DimensionEdits::new(),
            crate::units::LengthUnit::default(),
            &[above],
        );
        let elbow = placed[0].line[0];
        assert!(
            !(elbow[1] < top_edge && elbow[0] > 150.0 && elbow[0] < 250.0),
            "the shoulder is in the gap under the later view: {:?}",
            placed[0].line
        );
    }

    /// A leader never costs a dimension its place. Leaders are laid before the
    /// stacked dimensions; when a leader led out through the view's top edge
    /// stands where a dimension with nowhere else to go was to be drawn, the
    /// view is laid again with its leaders led out by the sides, and the
    /// dimension is drawn. CADGenBench 112: two radius callouts over TOP took
    /// the place of the aligned "22.76" and the sheet lost it.
    ///
    /// The fixture leaves one free strip of paper, above the view: everything
    /// below and beyond that strip is taken.
    ///
    /// Mutation: keep the first layout whatever it places (drop the
    /// sides-only retry in `place_dimensions_among`) -> "8" is not placed ->
    /// RED.
    #[test]
    fn a_leader_does_not_take_a_dimensions_only_place() {
        let mut view = plate_view();
        // An arc just under the top edge, below the middle of a short width.
        let mut radius = pos_dim("R3", [-16.0, 30.0], [-16.0, 33.0]);
        radius.kind = "radius".to_string();
        let width = len_dim("8", [-4.0, 35.0], [4.0, 35.0]);
        view.dimensions = vec![radius, width];
        let (top_edge, bottom_edge) = (297.0 - 150.0 - 35.0, 297.0 - 150.0 + 35.0);
        // Paper taken under the view and above the first lane over it.
        let below = Rect2 {
            x0: 100.0,
            y0: bottom_edge + 2.0,
            x1: 300.0,
            y1: bottom_edge + 60.0,
        };
        let above = Rect2 {
            x0: 100.0,
            y0: top_edge - 80.0,
            x1: 300.0,
            y1: top_edge
                - Lettering::for_capitals(2.5).standoff
                - Lettering::for_capitals(2.5).text
                - TGAP
                - 1.0,
        };
        let lay = |edge_exits: bool| {
            place_dimensions_led(
                &view,
                297.0,
                Lettering::for_capitals(2.5),
                0,
                &std::collections::HashSet::new(),
                Some([10.0, 10.0, 410.0, 287.0]),
                &[below, above],
                &[],
                &crate::drawing::dimension_edit::DimensionEdits::new(),
                crate::units::LengthUnit::default(),
                &[],
                edge_exits,
            )
        };
        let has = |placed: &[PlacedDimension], label: &str| placed.iter().any(|p| p.label == label);
        assert!(
            !has(&lay(true), "8") && has(&lay(false), "8"),
            "fixture: the leader's way out through the top edge takes the width's only place"
        );
        let placed = place_dimensions_among(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
            Some([10.0, 10.0, 410.0, 287.0]),
            &[below, above],
            &[],
            &crate::drawing::dimension_edit::DimensionEdits::new(),
            crate::units::LengthUnit::default(),
            &[],
        );
        assert!(has(&placed, "8"), "the width is drawn");
        assert!(has(&placed, "R3"), "and so is the radius");
    }

    /// A section letter "A" is placed clear of every dimension's LINE, not
    /// only of their numbers: it is placed after them, and on NIST CTC 03 the
    /// line of '211.46' ran through it.
    ///
    /// A section lettered A with this cutting line.
    fn lettered(
        cpl: &crate::drawing::dimensioning::CuttingPlaneLine,
    ) -> crate::drawing::types::SheetSection {
        crate::drawing::types::SheetSection {
            letter: "A".to_string(),
            plane: crate::drawing::types::SectionSemantics {
                origin: [0.0; 3],
                normal: [1.0, 0.0, 0.0],
                section_view_idx: 0,
            },
            steps: None,
            line: Some(cpl.clone()),
        }
    }

    /// Two sections marked on one view, their lines a letter apart: B's
    /// letters stand clear of A's.
    ///
    /// Mutation: drop the `CuttingPlaneLabel` arm from
    /// `place_cutting_plane_labels` -> "B" lands beside "A" -> RED.
    #[test]
    fn a_second_section_letter_keeps_clear_of_the_first() {
        let mut d = Drawing::new("letters", SheetSize::A3);
        d.add_view(simple_view("TOP", ProjectionType::Top, [100.0, 100.0]));
        for (letter, x) in [("A", 0.0), ("B", 3.0)] {
            let mut s = lettered(&crate::drawing::dimensioning::CuttingPlaneLine {
                ax_view_idx: 0,
                p0: [x, -10.0],
                p1: [x, 10.0],
                corners: Vec::new(),
                arrow_dir: [1.0, 0.0],
            });
            s.letter = letter.to_string();
            d.sections.push(s);
        }
        let layout = compute_layout(&d);
        let ends: Vec<_> = layout
            .items
            .iter()
            .filter(|it| it.kind == SheetItemKind::CuttingPlaneLabel)
            .collect();
        let texts: Vec<_> = ends.iter().filter_map(|it| it.text.as_deref()).collect();
        assert_eq!(texts, ["A", "A", "B", "B"]);
        for a in &ends[..2] {
            for b in &ends[2..] {
                assert!(
                    !a.bbox.intersects(&b.bbox, -LETTER_TEXT_CLEAR_MM),
                    "{:?} reads into {:?}",
                    a.bbox,
                    b.bbox
                );
            }
        }
    }

    /// Written notes that would run up into a view are refused.
    ///
    /// Mutation: skip the `covered` comparison of `plan_notes` -> they lie on
    /// the view -> RED.
    #[test]
    fn notes_that_would_lie_on_a_view_are_refused() {
        use crate::drawing::sheet_notes::{plan_notes, MOST_NOTES};
        let mut d = Drawing::new("notes", SheetSize::A3);
        d.add_view(simple_view("FRONT", ProjectionType::Front, [50.0, 60.0]));
        plan_notes(&d, &["NO PAINT.".to_string()], "Claude").expect("one fits below the view");
        let many: Vec<String> = (0..MOST_NOTES)
            .map(|i| format!("NOTE {i}: SEE THE PROCESS SHEET."))
            .collect();
        let r = plan_notes(&d, &many, "Claude").expect_err("no paper for twelve");
        assert_eq!(r.reason, "no_room");
    }

    /// A new view leaves the lines of the dimensions their paper, not only their
    /// numbers: here four heights stand left of the view, the outer one further
    /// out than the paper the view itself keeps, its number half way up.
    ///
    /// Mutation: count the boxes alone -> the view lies on the line -> RED.
    #[test]
    fn a_new_view_keeps_off_a_dimensions_line() {
        let mut d = Drawing::new("paper", SheetSize::A3);
        let mut v = simple_view("TOP", ProjectionType::Top, [150.0, 150.0]);
        v.scale = 8.0;
        v.dimensions = ["14", "16", "18", "20"]
            .iter()
            .zip([4.0, 6.0, 8.0, 10.0])
            .map(|(label, top)| len_dim(label, [-10.0, -10.0], [-10.0, top]))
            .collect();
        d.add_view(v);
        let h = d.sheet().height();
        let view = view_geometry_rect(&d.views[0], h).expect("the view's rect");
        let lines: Vec<_> = compute_layout(&d)
            .dimensions
            .iter()
            .flat_map(placed_line_segments)
            .collect();
        assert!(
            lines
                .iter()
                .flatten()
                .any(|p| p[0] < view.x0 - VIEW_PLACEMENT_CLEARANCE_MM - 10.0),
            "a height stands beyond the view's own paper"
        );
        // Aimed at each end of the line, far from the number.
        for target in lines.iter().flatten() {
            let mut small = simple_view("DETAIL B", ProjectionType::Top, [0.0, 0.0]);
            small.scale = 0.5;
            small.position_mm = free_view_position_near(&d, &small, *target).expect("paper for it");
            let r = view_geometry_rect(&small, h).expect("its rect");
            assert!(
                !lines.iter().any(|l| segment_crosses_rect(l, &r)),
                "{r:?} lies on {target:?}"
            );
        }
    }

    /// The thick end and the arrow of a cutting line stand on paper a title and
    /// a hole's tag want: part 034's "A2, B2" was printed on the arrow, part 081's
    /// "FRONT" across it.
    ///
    /// Mutation: no boxes for the ends -> both are printed on them -> RED.
    #[test]
    fn titles_and_tags_keep_off_a_cutting_lines_ends() {
        let mut d = Drawing::new("ends", SheetSize::A3);
        d.add_view(simple_view("TOP", ProjectionType::Top, [100.0, 100.0]));
        for (p0, p1, arrow_dir) in [
            ([-5.0, -14.0], [-5.0, 14.0], [1.0, 0.0]),
            ([-14.0, 0.0], [14.0, 0.0], [0.0, 1.0]),
        ] {
            d.sections
                .push(lettered(&crate::drawing::dimensioning::CuttingPlaneLine {
                    ax_view_idx: 0,
                    p0,
                    p1,
                    corners: Vec::new(),
                    arrow_dir,
                }));
        }
        let h = d.sheet().height();
        let ends = cutting_line_ends(&d, Some(0), h);
        assert_eq!(ends.len(), 4);
        assert!(cutting_line_ends(&d, Some(1), h).is_empty());
        // The upper end of the upright line, its arrow pointing right.
        let at = |x: f64, y: f64| Rect2 {
            x0: x,
            y0: y,
            x1: x,
            y1: y,
        };
        assert!(ends
            .iter()
            .any(|e| e.intersects(&at(95.0, h - 114.0), 0.0) && e.x0 < 95.0 - AR_L + 1e-9));
        for title in place_view_labels(&d, &[]) {
            assert!(
                !ends.iter().any(|e| e.intersects(&title.bbox, 0.0)),
                "{title:?}"
            );
        }
        // A hole at the right edge, whose tag has no paper on the part.
        let sites = [tag_site("A2, B2", [8.0, 0.0])];
        d.axial_view_idx = Some(0);
        let (tags, items) = place_hole_table(&d, &sites, h, &[], &[]);
        assert_eq!(tags.len(), 1);
        for tag in items.iter().filter(|i| i.kind == SheetItemKind::HoleTag) {
            assert!(
                !ends.iter().any(|e| e.intersects(&tag.bbox, 0.0)),
                "{tag:?}"
            );
        }
    }

    /// The notes stand inside the frame and off the title block on every paper,
    /// either way up; the units note is never cut into single words.
    ///
    /// Mutation: never lift the notes -> an upright A4 prints them down the block's
    /// side, one word to a line and over it -> RED.
    #[test]
    fn the_notes_keep_off_the_title_block_on_every_paper() {
        use SheetSize::{A0, A1, A2, A3, A4};
        for size in [A0, A1, A2, A3, A4] {
            for sheet in [size.landscape(), size.portrait()] {
                let mut d = Drawing::new("notes", size);
                d.orientation = sheet.orientation;
                let layout = compute_layout(&d);
                let block = title_block_rect(&d.sheet());
                let frame = super::super::svg::frame_rect(&d.sheet());
                let notes: Vec<_> = layout
                    .items
                    .iter()
                    .filter(|i| i.kind == SheetItemKind::NoteText)
                    .collect();
                assert!((3..=6).contains(&notes.len()), "{sheet:?}: {notes:?}");
                for n in notes {
                    let b = n.bbox;
                    assert!(!b.intersects(&block, -0.5), "{sheet:?}: {n:?}");
                    assert!(
                        b.x0 > frame.x0 && b.x1 < frame.x1 && b.y1 < frame.y1,
                        "{sheet:?}: {n:?}"
                    );
                }
            }
        }
    }

    /// Mutation: drop the dimension lines from `place_cutting_plane_labels`'
    /// collision test -> the letter lands on the line -> RED.
    #[test]
    fn a_section_letter_is_clear_of_dimension_lines() {
        let mut d = Drawing::new("letters", SheetSize::A3);
        d.add_view(simple_view("TOP", ProjectionType::Top, [100.0, 100.0]));
        let cpl = crate::drawing::dimensioning::CuttingPlaneLine {
            ax_view_idx: 0,
            p0: [-10.0, 0.0],
            p1: [10.0, 0.0],
            corners: Vec::new(),
            arrow_dir: [0.0, 1.0],
        };
        // The p1 end is at sheet (110, 197); its first place is 4 mm beyond,
        // at x 114. A vertical dimension line runs right through it.
        let line = [[114.0, 180.0], [114.0, 215.0]];
        let pd = PlacedDimension {
            line,
            ext: [[line[0], line[0]], [line[1], line[1]]],
            arrows: [
                ArrowSpec {
                    tip: line[0],
                    dir: [0.0, 1.0],
                },
                ArrowSpec {
                    tip: line[1],
                    dir: [0.0, -1.0],
                },
            ],
            text_anchor: [150.0, 150.0],
            text_rot_deg: 0.0,
            label: "35".to_string(),
            dim_id: "d1".to_string(),
            owner_view: 0,
            stack: None,
            boxed: false,
            ext_breaks: [Vec::new(), Vec::new()],
            ordinate: false,
            inspection: false,
            lettering: Lettering::for_capitals(2.5),
            arc: None,
        };
        let letters =
            place_cutting_plane_labels(&d, &lettered(&cpl), 297.0, &[], std::slice::from_ref(&pd));
        assert_eq!(letters.len(), 2);
        for l in &letters {
            assert!(
                !placed_line_segments(&pd)
                    .iter()
                    .any(|s| segment_crosses_rect(s, &l.bbox)),
                "the letter at {:?} is on the dimension line",
                l.bbox
            );
        }
    }

    /// S-a (the bearing block's sheet, 12-21): the hole table's DEPTH
    /// header ran out of its cell. The columns were sized at 0.62 em a
    /// glyph, and capitals are wider: Helvetica's D and H are 0.722 em
    /// (Adobe AFM), so "DEPTH" is 3.389 em, not 3.1. Every header must fit
    /// its cell, padding included, at the advances the sheet's sans face
    /// draws.
    ///
    /// Mutation: size the columns at `GLYPH_ADVANCE_EM` again -> DEPTH
    /// overflows -> RED.
    #[test]
    fn every_hole_table_header_fits_its_cell() {
        // Helvetica advances (Adobe AFM, em) for the header glyphs.
        let afm = |c: char| match c {
            'T' => 0.611,
            'A' | 'E' | 'P' | 'X' | 'Y' => 0.667,
            'D' | 'H' => 0.722,
            'G' | '\u{00D8}' => 0.778,
            _ => 0.722,
        };
        let cols = hole_table_columns(&[], Lettering::for_capitals(2.5));
        for (c, header) in ["TAG", "X", "Y", "\u{00D8}", "DEPTH"].iter().enumerate() {
            let need = header.chars().map(afm).sum::<f64>() * Lettering::for_capitals(2.5).text
                + 2.0 * TABLE_CELL_PAD;
            assert!(
                cols[c] + 1e-9 >= need,
                "'{header}' needs {need:.2} mm, its column is {:.2}",
                cols[c]
            );
        }
    }

    /// A section letter at the foot of a ladder finds the one gap in it: text
    /// above and below the line's end leaves 7.8 mm free, between the places
    /// 4 and 8 mm aside. With 3.5 mm letters a benchmark block's "A" had two
    /// extension lines through it beside such a gap.
    ///
    /// Mutation: drop the half-millimetre places from
    /// `place_cutting_plane_labels` -> the letter is left at its first place,
    /// on the text -> RED.
    #[test]
    fn a_section_letter_finds_a_gap_between_the_steps() {
        let mut d = Drawing::new("letters", SheetSize::A3);
        d.add_view(simple_view("TOP", ProjectionType::Top, [100.0, 100.0]));
        let cpl = crate::drawing::dimensioning::CuttingPlaneLine {
            ax_view_idx: 0,
            p0: [-10.0, 0.0],
            p1: [10.0, 0.0],
            corners: Vec::new(),
            arrow_dir: [0.0, 1.0],
        };
        // The p1 end is at sheet (110, 197).
        let block = |y0: f64, y1: f64| SheetItem {
            kind: SheetItemKind::DimensionText,
            bbox: Rect2 {
                x0: 111.0,
                y0,
                x1: 140.0,
                y1,
            },
            owner_view: Some(0),
            text: Some("ladder".to_string()),
        };
        let existing = vec![block(150.0, 197.3), block(205.1, 250.0)];
        let letters = place_cutting_plane_labels(&d, &lettered(&cpl), 297.0, &existing, &[]);
        let end = letters
            .iter()
            .find(|l| l.bbox.x0 > 110.0)
            .expect("the letter at the p1 end");
        for b in &existing {
            assert!(
                !end.bbox.intersects(&b.bbox, -LETTER_TEXT_CLEAR_MM + 1e-9),
                "the letter at {:?} beside text at {:?}",
                end.bbox,
                b.bbox
            );
        }
    }

    /// A section letter keeps off the "0,0" of the hole table's origin mark:
    /// the mark's item is its crosshair only, and a benchmark plate's "A" was
    /// printed over the "0,0" beside it.
    ///
    /// Mutation: drop the `DatumMarker` arm from `place_cutting_plane_labels`
    /// -> the letter is on the "0,0" -> RED.
    #[test]
    fn a_section_letter_keeps_off_the_origin_mark() {
        for size in [SheetSize::A3, SheetSize::A2] {
            let mut d = Drawing::new("letters", size);
            d.add_view(simple_view("TOP", ProjectionType::Top, [100.0, 100.0]));
            d.axial_view_idx = Some(0);
            let (h, letters) = (d.sheet().height(), d.lettering());
            let mark = place_datum_marker(&d, h).expect("the origin mark");
            let paper = datum_marker_label(&mark, letters).1;
            // The plane's foot stands so that its letter's first place, 4 mm
            // under it, is on the "0,0".
            let foot = [0.5 * (paper.x0 + paper.x1), paper.y1 - letters.run(4.0)];
            let x = foot[0] - 100.0;
            let y = h - 100.0 - foot[1];
            let cpl = crate::drawing::dimensioning::CuttingPlaneLine {
                ax_view_idx: 0,
                p0: [x, y + 30.0],
                p1: [x, y],
                corners: Vec::new(),
                arrow_dir: [1.0, 0.0],
            };
            let placed = place_cutting_plane_labels(&d, &lettered(&cpl), h, &[mark], &[]);
            for l in &placed {
                assert!(
                    !l.bbox.intersects(&paper, -LETTER_TEXT_CLEAR_MM + 1e-9),
                    "{size:?}: the letter at {:?} on '0,0' at {paper:?}",
                    l.bbox
                );
            }
        }
    }

    /// S-b (the bearing block's sheet, 12-21): the section letter "A" was
    /// placed 0.7 mm after the number "92" on its baseline -- clear by the
    /// collision test's 0.5 mm, and read as "92 A". A letter beside a number
    /// must stand a letter's width clear of it.
    ///
    /// Mutation: the 0.5 mm clearance for dimension text -> RED.
    #[test]
    fn a_section_letter_stands_clear_of_a_number_beside_it() {
        let mut d = Drawing::new("letters", SheetSize::A3);
        d.add_view(simple_view("TOP", ProjectionType::Top, [100.0, 100.0]));
        let cpl = crate::drawing::dimensioning::CuttingPlaneLine {
            ax_view_idx: 0,
            p0: [-10.0, 0.0],
            p1: [10.0, 0.0],
            corners: Vec::new(),
            arrow_dir: [0.0, 1.0],
        };
        // The p1 end is at sheet (110, 197); its first place is 4 mm beyond,
        // the letter's box about x 112.9 .. 115.1. A number "92" ends 0.7 mm
        // before it on the same line, and another just after the second
        // place, so the letter must look further.
        let number = |x0: f64, x1: f64| SheetItem {
            kind: SheetItemKind::DimensionText,
            bbox: Rect2 {
                x0,
                y0: 193.6,
                x1,
                y1: 197.2,
            },
            owner_view: Some(0),
            text: Some("92".to_string()),
        };
        let existing = vec![number(107.7, 112.2)];
        let letters = place_cutting_plane_labels(&d, &lettered(&cpl), 297.0, &existing, &[]);
        let gap = |a: &Rect2, b: &Rect2| -> f64 {
            let dx = (a.x0 - b.x1).max(b.x0 - a.x1).max(0.0);
            let dy = (a.y0 - b.y1).max(b.y0 - a.y1).max(0.0);
            dx.max(dy)
        };
        for l in &letters {
            for n in &existing {
                assert!(
                    gap(&l.bbox, &n.bbox) >= LETTER_TEXT_CLEAR_MM - 1e-9,
                    "the letter at {:?} is {:.2} mm from '92' at {:?}",
                    l.bbox,
                    gap(&l.bbox, &n.bbox),
                    n.bbox
                );
            }
        }
    }

    /// RED for the isometric-ellipse-oversized-vs-raster regression: a view
    /// whose large features are analytic circles/ellipses (not polylines) —
    /// exactly what an obliquely-viewed rim becomes under Fix 2 — must still
    /// produce a geometry rect that covers them. Before this fix,
    /// `view_geometry_rect` folded only `polylines`/`hidden_polylines`, so a
    /// view with a small polyline outline but a much larger circle/ellipse
    /// reported a rect sized to the SMALL polyline only — which is exactly
    /// the rect the isometric cell's shaded raster is placed and scaled
    /// from, so the raster rendered far smaller than the true part while the
    /// analytic conic (laid out independently, at true size) read as
    /// oversized against it.
    #[test]
    fn geometry_rect_covers_circles_and_ellipses_not_just_polylines() {
        use crate::drawing::types::{ProjectedCircle, ProjectedEllipse};

        let mut view = simple_view("ISO", ProjectionType::Isometric, [0.0, 0.0]);
        // A tiny polyline (far smaller than the circle/ellipse below) so the
        // "no polylines at all" extent fallback does NOT mask the bug.
        view.polylines = vec![Polyline2d::from_points(vec![[-1.0, -1.0], [1.0, 1.0]])];
        view.circles = vec![ProjectedCircle {
            cx: 0.0,
            cy: 0.0,
            r: 60.0,
            face_ids: Vec::new(),
        }];
        view.ellipses = vec![ProjectedEllipse {
            cx: 0.0,
            cy: 0.0,
            rx: 60.0,
            ry: 34.641,
            rotation: 0.0,
            face_ids: Vec::new(),
        }];

        let sheet_h = 297.0;
        let rect = view_geometry_rect(&view, sheet_h).expect("rect exists");
        // Sheet-space y is flipped (`sheet_h - view_y`), so compare spans,
        // not raw min/max, to stay independent of that convention.
        let width = rect.x1 - rect.x0;
        let height = rect.y1 - rect.y0;
        assert!(
            width >= 119.9,
            "rect width {width} must cover the r=60 circle/ellipse (120 mm), not just the tiny \
             polyline outline"
        );
        assert!(
            height >= 119.9,
            "rect height {height} must cover the r=60 circle's full diameter"
        );
    }

    /// Same regression, through the rotated-ellipse bbox path specifically:
    /// a 45°-rotated ellipse's axis-aligned extent is LARGER than either of
    /// its own semi-axes (max over its own major/minor lengths only when
    /// rotation is 0/90°) — verifies the closed-form bbox formula, not just
    /// the axis-aligned case above.
    #[test]
    fn geometry_rect_covers_a_rotated_ellipse() {
        use crate::drawing::types::ProjectedEllipse;

        let mut view = simple_view("ISO", ProjectionType::Isometric, [0.0, 0.0]);
        view.polylines = Vec::new();
        view.ellipses = vec![ProjectedEllipse {
            cx: 5.0,
            cy: -3.0,
            rx: 10.0,
            ry: 4.0,
            rotation: std::f64::consts::FRAC_PI_4,
            face_ids: Vec::new(),
        }];

        let sheet_h = 297.0;
        let rect = view_geometry_rect(&view, sheet_h).expect("rect exists");
        let width = rect.x1 - rect.x0;
        let height = rect.y1 - rect.y0;
        // Closed form: half_w = sqrt((rx cosθ)^2 + (ry sinθ)^2), θ = 45°.
        let expected_half =
            ((10.0_f64 * 0.5_f64.sqrt()).powi(2) + (4.0 * 0.5_f64.sqrt()).powi(2)).sqrt();
        assert!(
            (width / 2.0 - expected_half).abs() < 1e-6,
            "width/2={} expected {}",
            width / 2.0,
            expected_half
        );
        assert!(
            (height / 2.0 - expected_half).abs() < 1e-6,
            "height/2={} expected {} (square bbox at 45deg by symmetry here)",
            height / 2.0,
            expected_half
        );
    }

    /// Two views stacked so naive top-left labels would land at the same y.
    /// The second label must take a fallback slot, and neither label must
    /// collide with the other after placement.
    #[test]
    fn labels_anchor_to_their_own_view_and_never_collide() {
        let mut dwg = Drawing::new("t", SheetSize::A4);
        // FRONT at y=150, RIGHT at y=138 — adjacent; their geometry rects are
        // 20 mm tall so their naïve above-left slots sit at identical y.
        dwg.add_view(simple_view("FRONT", ProjectionType::Front, [100.0, 150.0]));
        dwg.add_view(simple_view("RIGHT", ProjectionType::Right, [100.0, 138.0]));

        let layout = compute_layout(&dwg);
        let labels: Vec<&SheetItem> = layout
            .items
            .iter()
            .filter(|i| i.kind == SheetItemKind::ViewLabel)
            .collect();
        assert_eq!(labels.len(), 2, "one label per view");
        assert!(
            !labels[0].bbox.intersects(&labels[1].bbox, 0.0),
            "labels must not collide; got {:?} vs {:?}",
            labels[0].bbox,
            labels[1].bbox
        );

        for l in &labels {
            let g = layout
                .items
                .iter()
                .find(|i| i.kind == SheetItemKind::ViewGeometry && i.owner_view == l.owner_view)
                .expect("own view geometry rect");
            // Label must be within 30 mm of its own view rect on both axes.
            let dx = (l.bbox.x0 - g.bbox.x0)
                .abs()
                .min((l.bbox.x1 - g.bbox.x1).abs());
            let dy = (l.bbox.y1 - g.bbox.y0)
                .abs()
                .min((l.bbox.y0 - g.bbox.y1).abs());
            assert!(
                dx < 30.0 && dy < 30.0,
                "label must stay within 30 mm of its view; dx={dx:.1} dy={dy:.1}"
            );
        }
    }

    /// A section's hole axes stand out past its outline, straight through the
    /// place its title takes: the title goes above their ends, still over the
    /// view's left edge. One that nothing crosses stays where it was.
    ///
    /// Mutation: leave the centre lines out of what a title avoids -> the title
    /// is crossed; take the raised slot away -> it leaves the left edge -> RED.
    ///
    /// Mutation 2: take a slot outside the frame -> at the top of the sheet the
    /// title is printed over the border; take the beside-the-line slots away ->
    /// it leaves its row -> RED.
    #[test]
    fn a_view_title_stands_clear_of_the_centre_lines() {
        let title_at = |y: f64, lines: Vec<[f64; 4]>| {
            let mut dwg = Drawing::new("t", SheetSize::A3);
            let mut v = simple_view("TOP", ProjectionType::Front, [100.0, y]);
            v.centerlines = lines
                .into_iter()
                .map(|s| super::super::centerlines::Centerline {
                    kind: "axis".to_string(),
                    segments: vec![s],
                    entities: Vec::new(),
                })
                .collect();
            dwg.add_view(v);
            let layout = compute_layout(&dwg);
            let of = |kind| {
                let mut items = layout.items.iter().filter(|i| i.kind == kind);
                items.next().expect("item").bbox
            };
            let lines: Vec<Rect2> =
                centre_line_rects(&dwg.views[0], dwg.sheet().height()).collect();
            (
                of(SheetItemKind::ViewLabel),
                of(SheetItemKind::ViewGeometry),
                lines,
            )
        };
        let title = |lines| title_at(150.0, lines);
        let (plain, view, _) = title(Vec::new());
        assert!((plain.x0 - view.x0).abs() < 1e-9 && plain.y1 < view.y0);

        let axis = |x: f64| [x, -13.0, x, 13.0];
        let (raised, _, lines) = title(vec![axis(-6.0), axis(0.0), axis(6.0)]);
        assert!(lines.iter().any(|l| l.intersects(&plain, 0.0)), "fixture");
        assert!(
            !lines.iter().any(|l| l.intersects(&raised, 0.0)),
            "{raised:?} {lines:?}"
        );
        assert!((raised.x0 - view.x0).abs() < 1e-9, "{raised:?}");
        assert!(view.y0 - raised.y1 < 6.0, "close to its view: {raised:?}");

        // At the top of the sheet there is no room above the line's end: the
        // title keeps its row and stands past the line.
        let (h, top) = (
            SheetSize::A3.landscape().height(),
            view.y0 - (297.0 - 150.0),
        );
        let y = h - (10.0 + 6.0 - top);
        let (beside, view, lines) = title_at(y, vec![axis(-8.0)]);
        assert!((view.y0 - 16.0).abs() < 1e-9, "fixture: {view:?}");
        assert!(beside.y0 >= 10.0, "inside the frame: {beside:?}");
        assert!((view.y0 - beside.y1 - (view.y0 - 16.0)).abs() < 6.0 && beside.y1 < view.y0);
        assert!(
            beside.x0 > lines[0].x1 && beside.x0 < lines[0].x1 + LABEL_GAP,
            "{beside:?} {lines:?}"
        );
    }

    /// SVG must ink every dimension at the EXACT anchor the layout computed.
    ///
    /// For horizontal dims the anchor is the text's `x=` / `y=` attrs in
    /// the `dim-text-c` element. For vertical dims the same attrs are used
    /// (the rotation is applied via a `transform` attr, not by moving x/y).
    /// `PlacedDimension.text_anchor` matches both cases — the test is
    /// meaningful for any orientation.
    #[test]
    fn svg_inks_dimensions_exactly_where_layout_placed_them() {
        let mut m = BRepModel::new();
        let b = match TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 30.0, 20.0)
            .expect("box")
        {
            GeometryId::Solid(s) => s,
            o => panic!("{o:?}"),
        };
        let dwg = standard_drawing(&m, b, uuid::Uuid::nil(), SheetSize::A3, 1.0).expect("sheet");
        let layout = compute_layout(&dwg);
        let svg = render_drawing_svg(&dwg);
        for pd in &layout.dimensions {
            let needle = format!(
                "x=\"{:.3}\" y=\"{:.3}\"",
                pd.text_anchor[0], pd.text_anchor[1]
            );
            assert!(
                svg.contains(&needle),
                "dim '{}' anchor {needle} not found in SVG",
                pd.label
            );
        }
        assert!(!layout.dimensions.is_empty());
    }

    fn pos_dim(label: &str, a: [f64; 2], b: [f64; 2]) -> crate::drawing::dimensioning::Dimension2d {
        crate::drawing::dimensioning::Dimension2d {
            id: label.to_string(),
            kind: "position".to_string(),
            value: 0.0,
            unit: "mm".to_string(),
            label: label.to_string(),
            a,
            b,
            entities: vec![9],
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

    fn len_dim(label: &str, a: [f64; 2], b: [f64; 2]) -> crate::drawing::dimensioning::Dimension2d {
        let mut d = pos_dim(label, a, b);
        d.kind = "length".to_string();
        d
    }

    /// The level (sheet y) of each placed horizontal dimension, by label.
    fn level_of(placed: &[PlacedDimension], label: &str) -> f64 {
        placed
            .iter()
            .find(|p| p.label == label)
            .unwrap_or_else(|| panic!("{label} was not placed"))
            .line[0][1]
    }

    /// A position the hole table does not state is drawn as a dimension from
    /// its datum edge, however few there are: a lone boss used to be located
    /// by nothing (positions were drawn only in threes).
    ///
    /// Mutation: restore the three-or-nothing gate in
    /// `place_dimensions_routed` and nothing is placed.
    #[test]
    fn two_untabled_positions_are_both_drawn() {
        let mut view = simple_view("TOP", ProjectionType::Top, [100.0, 150.0]);
        view.dimensions = vec![
            pos_dim("8", [-10.0, -8.0], [-2.0, -8.0]),
            pos_dim("14", [-10.0, -4.0], [4.0, -4.0]),
        ];
        let placed = place_dimensions(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
        );
        let labels: Vec<&str> = placed.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(labels, ["8", "14"], "both offsets are drawn");
    }

    /// `n` horizontal locations from the left datum edge of a 20 mm view
    /// (view x = -10, sheet x = 90), `pitch` mm apart: labels "2", "4", ...
    fn ladder_view(n: usize, pitch: f64) -> ProjectedView {
        let mut view = simple_view("FRONT", ProjectionType::Front, [100.0, 150.0]);
        view.dimensions = (1..=n)
            .map(|k| {
                let x = -10.0 + pitch * k as f64;
                pos_dim(&format!("{}", 2 * k), [-10.0, -9.0], [x, -9.0])
            })
            .collect();
        view
    }

    /// Ten or more locations from one datum are drawn as ORDINATE values
    /// (ISO 129-1; Varun 11-22: "10 or more locations from one datum in a
    /// view"): one band below the part, a `0` at the datum, every value at
    /// the end of its own extension line, no dimension lines, no arrows.
    /// Values closer than one is tall are spread apart and their lines
    /// jogged; no two overlap and no line runs through a value. As a stack
    /// the same ladder needs one lane per location (CADGenBench 109 and 118
    /// left locations unplaced on every sheet the search tried).
    ///
    /// Mutation: skip the ordinate band (leave the ladder stacked) -> no
    /// value is `ordinate` -> RED.
    #[test]
    fn a_ladder_of_ten_locations_is_drawn_as_ordinate() {
        let view = ladder_view(10, 2.0);
        let placed = place_dimensions(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
        );
        let ord: Vec<&PlacedDimension> = placed.iter().filter(|p| p.ordinate).collect();
        assert_eq!(ord.len(), 11, "ten values and the datum's 0: {placed:#?}");
        assert_eq!(placed.len(), 11, "nothing else is drawn for the ladder");
        let zero = ord
            .iter()
            .find(|p| p.dim_id.ends_with(ORIGIN_SUFFIX))
            .expect("the datum's 0");
        assert_eq!(zero.label, "0");
        assert!(
            (zero.ext[0][0][0] - 90.0).abs() < 1e-9,
            "the 0 stands on the datum"
        );
        for k in 1..=10 {
            let label = format!("{}", 2 * k);
            let p = ord
                .iter()
                .find(|p| p.label == label)
                .unwrap_or_else(|| panic!("{label} is drawn as an ordinate value"));
            // Sheet x of the feature: 100 + (-10 + 2k).
            let feature_x = 90.0 + 2.0 * k as f64;
            assert!(
                (p.ext[0][0][0] - feature_x).abs() < 1e-9,
                "{label}'s line starts on its feature: {:?}",
                p.ext
            );
        }
        let gr = view_geometry_rect(&view, 297.0).expect("view rect");
        let boxes: Vec<Rect2> = ord.iter().map(|p| placed_text_box(p)).collect();
        for (i, b) in boxes.iter().enumerate() {
            assert!(
                b.y0 > gr.y1,
                "{} is in the band below the part",
                ord[i].label
            );
            for (j, c) in boxes.iter().enumerate().skip(i + 1) {
                // A word space apart at least (ISO 3098-1: 0.6 x the capital
                // height), or two values read as one (the space map's
                // TEXT-CLEAR; CADGenBench 118's band failed it 19 times).
                let word = crate::drawing::spaces::TEXT_WORD_SPACE_OF_H
                    * CAP_HEIGHT_OF_EM
                    * Lettering::for_capitals(2.5).text;
                let apart = (c.x0 - b.x1)
                    .max(b.x0 - c.x1)
                    .max(c.y0 - b.y1)
                    .max(b.y0 - c.y1);
                assert!(
                    apart >= word,
                    "'{}' and '{}' are {apart:.2} mm apart, under a word space ({word:.2})",
                    ord[i].label,
                    ord[j].label
                );
            }
        }
        for p in &ord {
            for seg in placed_line_segments(p) {
                for (q, b) in ord.iter().zip(&boxes) {
                    assert!(
                        q.dim_id == p.dim_id || !segment_crosses_rect(&seg, b),
                        "'{}''s line runs through '{}'",
                        p.label,
                        q.label
                    );
                }
            }
        }
        assert!(
            ord.iter()
                .any(|p| (p.ext[1][0][0] - p.ext[1][1][0]).abs() > 1e-6),
            "values 2 mm apart are spread, their lines jogged"
        );
    }

    /// No stacked number is put on an ordinate band's line, in any pass. A
    /// ladder crowded at its datum spreads its values past the part's corner,
    /// and the band's jogged lines run under the corner where the vertical
    /// stack takes a short dimension's number outside its span; with the
    /// lanes there closed by the frame, the strict pass finds no place and
    /// the fallback used to print the number on the band's lines
    /// (CADGenBench 109 at 1:2: "11.04" under '0', '1.5' and '3.03').
    ///
    /// Mutation: drop the `band_segments` check in the stack search -> a band
    /// line runs through the vertical number -> RED.
    #[test]
    fn no_stacked_number_is_put_on_an_ordinate_line() {
        let mut view = simple_view("FRONT", ProjectionType::Front, [100.0, 150.0]);
        // Ten locations crowded 0.4 mm apart at the left datum (x = -10).
        view.dimensions = (1..=10)
            .map(|k| {
                let x = -10.0 + 0.4 * k as f64;
                pos_dim(&format!("{:.1}", 0.4 * k as f64), [-10.0, -9.0], [x, -9.0])
            })
            .collect();
        // A short vertical dimension at the bottom-left corner, its number
        // wider than its span: it goes outside, past one end.
        let mut short = len_dim("11.04", [-9.0, -10.0], [-9.0, -9.5]);
        short.id = "short".to_string();
        view.dimensions.push(short);
        let gr = view_geometry_rect(&view, 297.0).expect("view rect");
        // The frame closes the left lanes past the second, and an
        // obstacle takes the room above the short span's top end.
        let frame = [gr.x0 - 28.0, 0.0, 420.0, 297.0];
        let above = Rect2 {
            x0: gr.x0 - 28.0,
            y0: gr.y0,
            x1: gr.x0,
            y1: gr.y1 - 0.6,
        };
        // Another view closes the right-hand lanes down to the band's foot.
        let right = Rect2 {
            x0: gr.x1 + 9.2,
            y0: 0.0,
            x1: 420.0,
            y1: gr.y1 + 14.0,
        };
        let placed = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
            Some(frame),
            &[above, right],
            &[],
            &super::super::dimension_edit::DimensionEdits::new(),
            crate::units::LengthUnit::default(),
        );
        assert!(
            placed.iter().any(|p| p.ordinate),
            "fixture: the ladder is a band"
        );
        let band_lines: Vec<[[f64; 2]; 2]> = placed
            .iter()
            .filter(|p| p.ordinate)
            .flat_map(placed_line_segments)
            .collect();
        for p in placed.iter().filter(|p| !p.ordinate) {
            let b = placed_text_box(p);
            assert!(
                !band_lines.iter().any(|l| segment_crosses_rect(l, &b)),
                "'{}' is printed on an ordinate line",
                p.label
            );
        }
    }

    /// The widest gap the view layout opens holds the same lanes in either
    /// lettering: a thirteen-step stack under TOP has all its lanes between
    /// the rows on an A2 as on an A4. (Held at the small lettering's 120 mm,
    /// a benchmark block's FRONT lost sixteen dimensions on A2, A1 and A0
    /// alike: no larger sheet widened the gap.)
    ///
    /// Mutation: make `Lettering::widest_gap` answer 120.0 -> the large
    /// lettering's stack is deeper than the gap -> RED.
    #[test]
    fn the_widest_gap_holds_as_many_lanes_in_either_lettering() {
        let none = std::collections::HashSet::new();
        let mut top = simple_view("TOP", ProjectionType::Top, [0.0, 0.0]);
        top.extent = ViewExtent {
            min_x: -100.0,
            min_y: -10.0,
            max_x: 100.0,
            max_y: 10.0,
        };
        top.dimensions = (0..13)
            .map(|i| {
                let x = 40.0 + 4.0 * f64::from(i);
                len_dim(&format!("{}", 2.0 * x), [-x, -10.0], [x, -10.0])
            })
            .collect();
        for letters in [2.5, 3.5].map(Lettering::for_capitals) {
            let (below, _) = dimension_band_depths(&top, &none, letters);
            let lanes = letters.standoff + 12.0 * letters.lane_pitch;
            assert!(below >= lanes, "fixture: {below} mm holds thirteen lanes");
            let (vgap, _) = crate::drawing::dimensioning::dimension_band_gaps(
                std::slice::from_ref(&top),
                &none,
                crate::drawing::types::ProjectionAngle::Third,
                letters,
            );
            assert!(
                vgap >= below,
                "{} mm capitals: {below} mm of lanes in a gap of {vgap} mm",
                letters.cap_required
            );
        }
    }

    /// Fewer than ten locations from one datum stay a stacked baseline.
    #[test]
    fn nine_locations_stay_stacked() {
        let view = ladder_view(9, 2.0);
        let placed = place_dimensions(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
        );
        assert!(placed.iter().all(|p| !p.ordinate), "{placed:#?}");
    }

    /// The stack's band depth counts an ordinate band: the standoff, the jog
    /// and the widest value below the part -- what the sheet plan sizes the
    /// gap under FRONT by.
    ///
    /// Mutation: drop the ordinate arm of `dimension_band_depths` (an
    /// unjogged value is then taken for a leader, a jogged one sided by its
    /// rotation as a LEFT band) -> the depth below is short -> RED.
    #[test]
    fn an_ordinate_band_is_as_deep_as_its_widest_value() {
        let view = ladder_view(10, 2.0);
        let placed = place_dimensions(
            &view,
            0.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
        );
        let gr = view_geometry_rect(&view, 0.0).expect("view rect");
        let deepest = placed
            .iter()
            .filter(|p| p.ordinate)
            .map(|p| placed_text_box(p).y1 - gr.y1)
            .fold(0.0_f64, f64::max);
        assert!(
            deepest > Lettering::for_capitals(2.5).standoff,
            "fixture: the band lies below the part"
        );
        let (below, left) = dimension_band_depths(
            &view,
            &std::collections::HashSet::new(),
            Lettering::for_capitals(2.5),
        );
        assert!(
            below >= deepest - 1e-9,
            "band depth below {below} must reach the deepest value {deepest}"
        );
        assert!(
            left < 1e-9,
            "a horizontal ladder takes no left band: {left}"
        );
    }

    /// Positions from one datum edge stack as an ISO 129-1 BASELINE: every
    /// dimension line starts at the shared datum coordinate, the lines are
    /// parallel, and the smallest is nearest the part, so extension lines
    /// never cross.
    #[test]
    fn three_positions_from_one_datum_render_as_baseline_stack() {
        let mut view = simple_view("TOP", ProjectionType::Top, [100.0, 150.0]);
        // Three horizontal positions from the view's left datum edge
        // (view-space x = −10 → sheet x = 100 + (−10) = 90).
        // Labels as the sheet prints them (ISO 129-1, no trailing zeros). With
        // "8.00" the label outgrew its 8 mm span and went outside it, where
        // the 12 mm dimension's extension line would strike it through, so
        // that dimension (rightly) moved to the far side of the part.
        view.dimensions = vec![
            pos_dim("16", [-10.0, 0.0], [6.0, 0.0]),
            pos_dim("8", [-10.0, -8.0], [-2.0, -8.0]),
            pos_dim("12", [-10.0, -4.0], [2.0, -4.0]),
        ];
        let placed = place_dimensions(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
        );
        assert_eq!(placed.len(), 3, "all three positions are drawn");
        for p in &placed {
            assert!(
                (p.line[0][0] - 90.0).abs() < 1e-9,
                "every baseline dim line starts at the shared datum x; got {:?}",
                p.line
            );
        }
        // Ascending: smallest span nearest the part, stack levels increasing.
        let labels: Vec<&str> = placed.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(labels, ["8", "12", "16"], "ascending span order");
        assert!(
            placed[0].line[0][1] < placed[1].line[0][1]
                && placed[1].line[0][1] < placed[2].line[0][1],
            "parallel dim lines stacked ascending below the part: {:?}",
            placed
                .iter()
                .map(|p| (&p.label, p.line))
                .collect::<Vec<_>>()
        );
    }

    /// Dimensions whose spans do not overlap are a CHAIN: they share one
    /// lane. One that overlaps them takes the next lane out. (Each used to
    /// take a lane of its own, eight millimetres apart, so a view with
    /// twenty dimensions needed 160 mm of paper under it.)
    ///
    /// Mutation: make `lane_is_free` always false past the first occupant
    /// (one dimension per lane) and the chain spreads over three lanes.
    #[test]
    fn a_chain_shares_one_lane_and_an_overlapping_dimension_takes_the_next() {
        let mut view = simple_view("FRONT", ProjectionType::Front, [100.0, 150.0]);
        view.dimensions = vec![
            len_dim("AAAA", [-10.0, 0.0], [0.0, 0.0]),
            len_dim("BBBB", [0.0, 0.0], [10.0, 0.0]),
            len_dim("CCCCC", [-10.0, 0.0], [10.0, 0.0]),
        ];
        let placed = place_dimensions(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
        );
        assert_eq!(placed.len(), 3);
        let (a, b, c) = (
            level_of(&placed, "AAAA"),
            level_of(&placed, "BBBB"),
            level_of(&placed, "CCCCC"),
        );
        assert!(
            (a - b).abs() < 1e-9,
            "the two links share a lane: {a} vs {b}"
        );
        assert!(
            (c - a - Lettering::for_capitals(2.5).lane_pitch).abs() < 1e-9,
            "the overall dimension is one lane further out: {c} vs {a}"
        );
    }

    /// A dimension is placed only where there is room. With the frame's
    /// bottom edge just under the view, the lanes below it are off the
    /// sheet, so the dimension goes ABOVE the view; with another view's
    /// geometry there as well, it is not placed at all (and the certificate
    /// then reports it) rather than printed over that view.
    ///
    /// Mutation: drop the `clear(..)` tests from the lane search and the
    /// dimension is drawn below the frame.
    #[test]
    fn a_dimension_with_no_room_below_goes_above_and_with_no_room_at_all_is_not_placed() {
        let mut view = simple_view("FRONT", ProjectionType::Front, [100.0, 150.0]);
        view.dimensions = vec![len_dim("20", [-10.0, 0.0], [10.0, 0.0])];
        // The view's geometry spans sheet y 137..157 (sheet height 297).
        let gr = view_geometry_rect(&view, 297.0).expect("rect");
        let none = std::collections::HashSet::new();
        let edits = crate::drawing::dimension_edit::DimensionEdits::new();
        let unit = crate::units::LengthUnit::default();

        // Roomy frame: below, as always.
        let roomy = [10.0, 10.0, 400.0, 287.0];
        let placed = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &none,
            Some(roomy),
            &[],
            &[],
            &edits,
            unit,
        );
        assert_eq!(placed.len(), 1);
        assert!(placed[0].line[0][1] > gr.y1, "below the view");

        // Frame ends 5 mm under the view: no lane fits below, so above.
        let tight = [10.0, 10.0, 400.0, gr.y1 + 5.0];
        let placed = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &none,
            Some(tight),
            &[],
            &[],
            &edits,
            unit,
        );
        assert_eq!(placed.len(), 1, "placed on the other side");
        assert!(placed[0].line[0][1] < gr.y0, "above the view");

        // And another view's geometry right above it: nowhere.
        let neighbour = Rect2 {
            x0: gr.x0 - 50.0,
            y0: 10.0,
            x1: gr.x1 + 50.0,
            y1: gr.y0 - 3.0,
        };
        let placed = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &none,
            Some(tight),
            &[neighbour],
            &[],
            &edits,
            unit,
        );
        assert!(
            placed.is_empty(),
            "no room on either side: not placed, never printed over the neighbour"
        );
    }

    /// A line through the middle of a placed callout's text: horizontal, 60 mm
    /// either side of it.
    fn strike_through(t: &Rect2) -> [[f64; 2]; 2] {
        let y = 0.5 * (t.y0 + t.y1);
        [[t.x0 - 60.0, y], [t.x1 + 60.0, y]]
    }

    /// A leader callout's text is not put on a line an earlier view already
    /// drew there (CADGenBench 119: the shoulder of FRONT's "2× 0.6 × 45°"
    /// ran through TOP's "2× R2.1" printed under it). The callout is still
    /// placed, on a free row.
    ///
    /// Mutation: drop `crosses_placed` from the leader's `free` row test ->
    /// the text lands on the line again -> RED.
    #[test]
    fn a_leader_text_is_not_put_on_an_earlier_views_line() {
        let mut view = simple_view("FRONT", ProjectionType::Front, [100.0, 150.0]);
        let mut r = len_dim("R5", [10.0, 0.0], [5.0, 0.0]);
        r.kind = "radius".to_string();
        view.dimensions = vec![r];
        let none = std::collections::HashSet::new();
        let edits = crate::drawing::dimension_edit::DimensionEdits::new();
        let unit = crate::units::LengthUnit::default();
        let frame = [10.0, 10.0, 400.0, 287.0];
        let alone = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &none,
            Some(frame),
            &[],
            &[],
            &edits,
            unit,
        );
        assert_eq!(alone.len(), 1);
        let line = strike_through(&placed_text_box(&alone[0]));
        let placed = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &none,
            Some(frame),
            &[],
            &[line],
            &edits,
            unit,
        );
        assert_eq!(placed.len(), 1, "still placed");
        let text = placed_text_box(&placed[0]);
        assert!(
            !segment_crosses_rect(&line, &text),
            "the earlier line runs through the callout: {text:?}"
        );
    }

    /// GD&T frames never land on one another, however many share an anchor.
    /// Found recording the wing-rib video (2026-11-19): two "⌖ 0.10 A B"
    /// frames on the rib's TOP view were printed on top of each other and the
    /// sheet's export was refused. Each frame tried eight spots and, when all
    /// were taken, fell back to its raw anchor -- where the previous frame
    /// already sat.
    ///
    /// Mutation: drop the stacked rows and the last-resort GD&T-only search ->
    /// frames 9 and 10 fall back onto the anchor -> RED.
    #[test]
    fn gdt_frames_never_overlap_however_many_share_an_anchor() {
        let mut drawing = Drawing::new("gdt-stack", SheetSize::A3);
        let view = simple_view("TOP", ProjectionType::Top, [150.0, 150.0]);
        drawing.views.push(view);
        for i in 0..10 {
            drawing
                .fcf_blocks
                .push(crate::drawing::types::PlacedFcfBlock {
                    characteristic_glyph: "⌖".to_string(),
                    tolerance_text: "0.10".to_string(),
                    datum_labels: vec!["A".to_string(), "B".to_string()],
                    anchor: [160.0, 140.0],
                    leader_to: None,
                    owner_view: 0,
                    feature_pid: None,
                    annotation_index: Some(i),
                    annotation_id: None,
                });
        }
        let existing = vec![SheetItem {
            kind: SheetItemKind::ViewGeometry,
            bbox: Rect2 {
                x0: 120.0,
                y0: 120.0,
                x1: 260.0,
                y1: 180.0,
            },
            owner_view: Some(0),
            text: None,
        }];
        let placed: Vec<SheetItem> = place_gdt_annotations(&drawing, &existing)
            .into_iter()
            .filter(|it| it.kind == SheetItemKind::FcfBlock)
            .collect();
        assert_eq!(placed.len(), 10);
        for (i, a) in placed.iter().enumerate() {
            for b in placed.iter().skip(i + 1) {
                assert!(
                    !a.bbox.intersects(&b.bbox, LABEL_TOL),
                    "two frames overlap: {:?} vs {:?}",
                    a.bbox,
                    b.bbox
                );
            }
        }
    }

    /// A two-line leader callout keeps its second line clear of the next
    /// callout on the same side. Found on the Volvo linkage bracket
    /// (2026-11-19): "3× Ø20 H7" on the shoulder with its limits "+0.021/0"
    /// on the line under it, and "17× R5" placed one row (two text heights)
    /// lower -- onto that second line. The row search kept shoulders two text
    /// heights apart but never compared a new callout's text with the text
    /// already placed.
    ///
    /// Mutation: drop the placed-text test from the leader's `free` row ->
    /// the R5 lands on "+0.021/0" again -> RED.
    #[test]
    fn a_two_line_leader_callout_keeps_its_second_line_clear_of_the_next() {
        let edits = crate::drawing::dimension_edit::DimensionEdits::new();
        let none = std::collections::HashSet::new();
        let unit = crate::units::LengthUnit::default();
        let frame = [10.0, 10.0, 400.0, 287.0];
        // The R5 is swept through every nearby position below the H7, in
        // 0.25 mm steps: wherever its row lands, it must clear both lines.
        for step in 0..=60 {
            let dy = -0.25 * step as f64;
            let mut view = simple_view("TOP", ProjectionType::Top, [100.0, 150.0]);
            let mut fit = len_dim("3× Ø20 H7 (+0.021/0)", [10.0, 0.0], [0.0, 0.0]);
            fit.kind = "radius".to_string();
            fit.id = "d_fit".to_string();
            let mut next = len_dim("17× R5", [10.0, dy], [5.0, dy]);
            next.kind = "radius".to_string();
            next.id = "d_next".to_string();
            view.dimensions = vec![fit, next];
            let placed = place_dimensions_routed(
                &view,
                297.0,
                Lettering::for_capitals(2.5),
                0,
                &none,
                Some(frame),
                &[],
                &[],
                &edits,
                unit,
            );
            let next = placed
                .iter()
                .find(|p| p.dim_id == "d_next")
                .expect("R5 placed");
            let b = placed_text_box(next);
            for other in placed.iter().filter(|p| p.dim_id.starts_with("d_fit")) {
                let a = placed_text_box(other);
                assert!(
                    !a.intersects(&b, 0.0),
                    "at dy {dy}: 17× R5 is printed on '{}': {a:?} vs {b:?}",
                    other.label
                );
            }
        }
    }

    /// A stacked dimension's number is not put where an earlier view's
    /// leader leg runs: it takes the next lane. Still placed.
    ///
    /// Mutation: drop the `ink_lines` test from the lane search -> the number
    /// sits on the leg -> RED.
    #[test]
    fn a_stacked_dimension_number_is_not_put_on_an_earlier_views_line() {
        let mut view = simple_view("FRONT", ProjectionType::Front, [100.0, 150.0]);
        view.dimensions = vec![len_dim("20", [-10.0, 0.0], [10.0, 0.0])];
        let none = std::collections::HashSet::new();
        let edits = crate::drawing::dimension_edit::DimensionEdits::new();
        let unit = crate::units::LengthUnit::default();
        let frame = [10.0, 10.0, 400.0, 287.0];
        let alone = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &none,
            Some(frame),
            &[],
            &[],
            &edits,
            unit,
        );
        assert_eq!(alone.len(), 1);
        let line = strike_through(&placed_text_box(&alone[0]));
        let placed = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &none,
            Some(frame),
            &[],
            &[line],
            &edits,
            unit,
        );
        assert_eq!(placed.len(), 1, "still placed");
        let text = placed_text_box(&placed[0]);
        assert!(
            !segment_crosses_rect(&line, &text),
            "the earlier line runs through the number: {text:?}"
        );
    }

    /// A stacked dimension's number is not put where a leader THIS view has
    /// already placed runs (CADGenBench 107 drawn 1:2: the leg of RIGHT's
    /// "16× R1" ran through the '54.01' stacked in the top band after it).
    /// Only earlier views' lines were read.
    ///
    /// Mutation: read only `ink_lines` in the lane search again -> the
    /// number sits on the leg -> RED.
    #[test]
    fn a_stacked_dimension_number_is_not_put_on_this_views_leader() {
        // The view at sheet x 90..110, y 137..157.
        let mut view = simple_view("RIGHT", ProjectionType::Right, [100.0, 150.0]);
        // A fillet's radius at the view's top-left corner, its shoulder to
        // the right of the view. Another view's title beside the view takes
        // every shoulder row near the corner, so the leader climbs to the
        // first free row above it: its leg runs long, across the top band
        // over the view (107's leg rose 33 mm).
        let mut radius = pos_dim("16× R1", [-9.0, 9.0], [-9.0, 8.0]);
        radius.kind = "radius".to_string();
        // A short length at the top edge, its number in the span, where the
        // leg crosses the band.
        view.dimensions = vec![radius, len_dim("4", [0.0, 10.0], [4.0, 10.0])];
        // From the frame's bottom up to y 100: the free rows are above it.
        let title = Rect2 {
            x0: 121.0,
            y0: 100.0,
            x1: 160.0,
            y1: 165.0,
        };
        // The frame ends just below the view: the length goes in the top band.
        let placed = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
            Some([10.0, 10.0, 400.0, 160.0]),
            &[title],
            &[],
            &crate::drawing::dimension_edit::DimensionEdits::new(),
            crate::units::LengthUnit::default(),
        );
        assert_eq!(placed.len(), 2, "both placed");
        let leader = placed.iter().find(|p| p.label == "16× R1").expect("leader");
        let number = placed.iter().find(|p| p.label == "4").expect("number");
        let t = placed_text_box(number);
        assert!(
            !placed_line_segments(leader)
                .iter()
                .any(|l| segment_crosses_rect(l, &t)),
            "the leader runs through the number {t:?}"
        );
    }

    /// A callout beside the part, between a longer dimension's two extension
    /// lines, is not in that dimension's way: the dimension goes outside it.
    /// (STRESS_D2_C3_000003: with an angle written beside its 6 mm wide end,
    /// the part's height was left off every sheet size.)
    ///
    /// Mutation: refuse the paper between the extension lines for the view's
    /// own text again (`clear_of_others` = `clear`) -> the height is not
    /// placed -> RED.
    #[test]
    fn a_dimension_is_laid_outside_a_callout_it_spans() {
        let mut view = simple_view("FRONT", ProjectionType::Front, [150.0, 150.0]);
        // One callout each side of the 20 mm view, at half its height.
        let callout = |label: &str, x: f64| {
            let mut c = pos_dim(label, [x, 0.0], [x, 0.0]);
            c.kind = "note".to_string();
            c
        };
        view.dimensions = vec![
            callout("18.4", -16.0),
            callout("30.0", 16.0),
            len_dim("20", [-10.0, -10.0], [-10.0, 10.0]),
        ];
        let placed = place_alone(&view);
        let height = placed
            .iter()
            .find(|p| p.label == "20")
            .expect("the height is placed");
        for text in placed.iter().filter(|p| p.label != "20") {
            let t = placed_text_box(text);
            assert!(
                !placed_line_segments(height)
                    .iter()
                    .any(|l| segment_crosses_rect(l, &t)),
                "the height runs through '{}'",
                text.label
            );
        }
    }

    /// A number whose place in its span is crossed by a leader leg slides
    /// along its dimension line past the leg and keeps its lane, instead of
    /// being pushed out lane after lane past the whole leg (CADGenBench 107:
    /// a stack measured 110 mm deep, and the sheet redrawn 1:5).
    ///
    /// Mutation: never try the `slides` -> the number goes out a lane -> RED.
    #[test]
    fn a_number_slides_past_a_leader_leg_and_keeps_its_lane() {
        let mut view = simple_view("RIGHT", ProjectionType::Right, [100.0, 150.0]);
        let mut radius = pos_dim("16× R1", [-9.0, 9.0], [-9.0, 8.0]);
        radius.kind = "radius".to_string();
        // The whole top edge: its number's centre (x 100) is where the leg
        // crosses the first lane.
        view.dimensions = vec![radius, len_dim("20", [-10.0, 10.0], [10.0, 10.0])];
        let title = Rect2 {
            x0: 121.0,
            y0: 100.0,
            x1: 160.0,
            y1: 165.0,
        };
        let placed = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
            Some([10.0, 10.0, 400.0, 160.0]),
            &[title],
            &[],
            &crate::drawing::dimension_edit::DimensionEdits::new(),
            crate::units::LengthUnit::default(),
        );
        let leader = placed.iter().find(|p| p.label == "16× R1").expect("leader");
        let number = placed.iter().find(|p| p.label == "20").expect("number");
        let t = placed_text_box(number);
        assert!(
            !placed_line_segments(leader)
                .iter()
                .any(|l| segment_crosses_rect(l, &t)),
            "the leader runs through the number {t:?}"
        );
        // The first lane above the view's top edge (sheet y 137).
        assert!(
            (number.line[0][1] - (137.0 - Lettering::for_capitals(2.5).standoff)).abs() < 1e-9,
            "the number kept the first lane: its line at y {}",
            number.line[0][1]
        );
    }

    /// The room a view's stacks need is measured from its stacks: a probe's
    /// leaders (shoulders anywhere, no frame, no neighbours) must not push
    /// the numbers out and inflate the depth the sheet then reserves
    /// (CADGenBench 107: 110 mm, its sheet redrawn 1:5).
    ///
    /// Mutation: measure with the leader callouts placed -> the depth grows
    /// -> RED.
    #[test]
    fn band_depth_is_the_stacks_room_not_the_leaders() {
        // A view drawn 1:2 (the section re-layout measures the built
        // views), a ladder of four heights on its left, three fillets at
        // its bottom-left corner: at 1:2 their leader legs cross the left
        // lanes, and the probe measured the left band 40 mm deep where its
        // stacks need 24.
        let mut view = simple_view("FRONT", ProjectionType::Front, [100.0, 150.0]);
        view.scale = 0.5;
        let mut dims: Vec<_> = (0..4)
            .map(|k| {
                let top = -5.0 + 5.0 * k as f64;
                len_dim(&format!("{}", 10 + k), [-10.0, -10.0], [-10.0, top])
            })
            .collect();
        for i in 0..3 {
            let mut r = pos_dim(
                &format!("R{i}"),
                [-9.0 + 0.3 * i as f64, -9.0],
                [-9.0, -8.0],
            );
            r.id = format!("r{i}");
            r.kind = "radius".to_string();
            dims.push(r);
        }
        view.dimensions = dims;
        let mut stacks = view.clone();
        stacks.dimensions.retain(|d| d.kind != "radius");
        let none = std::collections::HashSet::new();
        let with = dimension_band_depths(&view, &none, Lettering::for_capitals(2.5));
        let without = dimension_band_depths(&stacks, &none, Lettering::for_capitals(2.5));
        assert!(
            (with.0 - without.0).abs() < 1e-9 && (with.1 - without.1).abs() < 1e-9,
            "depth with leaders {with:?}, stacks alone {without:?}"
        );
    }

    /// No extension line of a stack runs through another dimension's number
    /// (CADGenBench 124, FRONT: a height from 3.25 above the datum was laid
    /// outside the location "12.5", and its extension line struck through
    /// the "12.5"). The dimension whose end falls under the other's number is
    /// laid nearer the part.
    ///
    /// Mutation: make `clear_text_order` return the span order -> the longer
    /// dimension is laid outside and its line crosses "12.5" -> RED.
    #[test]
    fn no_extension_line_runs_through_another_dimensions_number() {
        let mut view = simple_view("FRONT", ProjectionType::Front, [100.0, 150.0]);
        view.dimensions = vec![
            pos_dim("12.5", [-10.0, -10.0], [-10.0, 2.5]),
            len_dim("36.75", [-10.0, -6.75], [-10.0, 30.0]),
        ];
        // The frame ends just right of the view: both go on its left.
        let placed = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
            Some([10.0, 10.0, 112.0, 287.0]),
            &[],
            &[],
            &crate::drawing::dimension_edit::DimensionEdits::new(),
            crate::units::LengthUnit::default(),
        );
        assert_eq!(placed.len(), 2, "both placed");
        for a in &placed {
            for b in &placed {
                if a.label == b.label {
                    continue;
                }
                let t = placed_text_box(b);
                assert!(
                    !placed_line_segments(a)
                        .iter()
                        .any(|l| segment_crosses_rect(l, &t)),
                    "a line of '{}' runs through '{}'",
                    a.label,
                    b.label
                );
            }
        }
    }

    /// Two dimensions each with an end under the other's centred number (no
    /// lane order keeps both clear: CADGenBench 105, "43.5" and "Ø39"): a
    /// number that fits its span slides along it off the other's extension
    /// line, and neither is struck through.
    ///
    /// Mutation: make `clear_text_centre` return the span's middle -> the
    /// outer one's line crosses the inner one's number -> RED.
    #[test]
    fn a_number_slides_along_its_span_off_another_dimensions_line() {
        let mut view = simple_view("FRONT", ProjectionType::Front, [100.0, 150.0]);
        view.dimensions = vec![
            len_dim("AAAA", [-10.0, -10.0], [-10.0, 10.0]),
            len_dim("BBBB", [-10.0, 0.0], [-10.0, 22.0]),
        ];
        let placed = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
            Some([10.0, 10.0, 112.0, 287.0]),
            &[],
            &[],
            &crate::drawing::dimension_edit::DimensionEdits::new(),
            crate::units::LengthUnit::default(),
        );
        assert_eq!(placed.len(), 2, "both placed");
        for a in &placed {
            for b in &placed {
                if a.label != b.label {
                    let t = placed_text_box(b);
                    assert!(
                        !placed_line_segments(a)
                            .iter()
                            .any(|l| segment_crosses_rect(l, &t)),
                        "a line of '{}' runs through '{}'",
                        a.label,
                        b.label
                    );
                }
            }
        }
    }

    /// A location the hole table states (the bore's own faces) is not
    /// stacked again; a location measured to a boss AND the bore through it
    /// is in no row and is drawn (CADGenBench 124: C1's boss located by
    /// nothing, its row reading "—").
    ///
    /// Mutation: suppress a dimension when ANY of its faces is tabled ->
    /// the boss's location is dropped -> RED.
    #[test]
    fn only_a_bores_own_location_is_left_to_the_hole_table() {
        let mut view = simple_view("TOP", ProjectionType::Top, [100.0, 150.0]);
        let mut bore = pos_dim("BORE", [-10.0, -8.0], [-2.0, -8.0]);
        bore.entities = vec![124];
        let mut boss = pos_dim("BOSS", [-10.0, -6.0], [0.0, -6.0]);
        boss.entities = vec![31, 124];
        view.dimensions = vec![bore, boss];
        let tabled: std::collections::HashSet<u32> = [124].into_iter().collect();
        let placed = place_dimensions(&view, 297.0, Lettering::for_capitals(2.5), 0, &tabled);
        let labels: Vec<&str> = placed.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(labels, vec!["BOSS"], "{labels:?}");
    }

    /// With the lanes boxed in by the frame, a number no lane keeps clear of
    /// another dimension's extension line is taken outside its span, past one
    /// end, on the dimension line run out under it -- not printed on the line.
    ///
    /// Mutation: drop the out-of-span pass from the lane search -> "AAAA" is
    /// printed across "CC"'s extension line -> RED.
    #[test]
    fn a_number_with_no_clear_lane_goes_outside_its_span() {
        let mut view = simple_view("FRONT", ProjectionType::Front, [100.0, 150.0]);
        // The view spans sheet y 137..157; three lanes fit below it.
        let below = |x0: f64, x1: f64| ([x0, -10.0], [x1, -10.0]);
        let (p0, p1) = below(-10.0, 0.0);
        let (q0, q1) = below(-10.0, 1.0);
        let (c0, c1) = below(-10.0, 14.0);
        let (a0, a1) = below(5.0, 23.0);
        view.dimensions = vec![
            len_dim("P", p0, p1),
            len_dim("Q", q0, q1),
            len_dim("CC", c0, c1),
            len_dim("AAAA", a0, a1),
        ];
        let bottom = 157.0
            + Lettering::for_capitals(2.5).standoff
            + 2.0 * Lettering::for_capitals(2.5).lane_pitch
            + EXT
            + 0.5;
        let placed = place_dimensions_routed(
            &view,
            297.0,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
            Some([10.0, 136.0, 400.0, bottom]),
            &[],
            &[],
            &crate::drawing::dimension_edit::DimensionEdits::new(),
            crate::units::LengthUnit::default(),
        );
        assert_eq!(placed.len(), 4, "all placed");
        for a in &placed {
            for b in &placed {
                if a.label != b.label {
                    let t = placed_text_box(b);
                    assert!(
                        !placed_line_segments(a)
                            .iter()
                            .any(|l| segment_crosses_rect(l, &t)),
                        "a line of '{}' runs through '{}'",
                        a.label,
                        b.label
                    );
                }
            }
        }
        // "AAAA" sits on its own dimension line.
        let a = placed.iter().find(|p| p.label == "AAAA").expect("AAAA");
        let (lo, hi) = (
            a.line[0][0].min(a.line[1][0]),
            a.line[0][0].max(a.line[1][0]),
        );
        assert!(
            a.text_anchor[0] > lo && a.text_anchor[0] < hi,
            "the line runs out under the number: {a:?}"
        );
    }

    /// `clear_text_centre`: the middle when nothing ends under it; else the
    /// nearest place inside the span that no other end falls under.
    #[test]
    fn clear_text_centre_avoids_other_ends() {
        let w = 8.9;
        assert!((clear_text_centre(0.0, 20.0, w, &[0.0, 20.0]) - 10.0).abs() < 1e-9);
        let c = clear_text_centre(0.0, 20.0, w, &[0.0, 20.0, 10.0]);
        assert!((c - 10.0).abs() >= 0.5 * w + TEXT_LINE_CLEAR - 1e-9, "{c}");
        assert!(
            c - 0.5 * w >= 0.0 && c + 0.5 * w <= 20.0,
            "inside its span: {c}"
        );
    }

    /// `segment_crosses_rect` is exact on the open interior: a segment
    /// through it, one ending inside it and a point inside it cross; one
    /// along an edge, one touching a corner and one passing beside it do not.
    #[test]
    fn segment_crosses_rect_is_exact() {
        let r = Rect2 {
            x0: 0.0,
            y0: 0.0,
            x1: 10.0,
            y1: 4.0,
        };
        assert!(segment_crosses_rect(&[[-5.0, 2.0], [15.0, 2.0]], &r));
        assert!(segment_crosses_rect(&[[-5.0, -5.0], [5.0, 2.0]], &r));
        assert!(segment_crosses_rect(&[[5.0, 2.0], [5.0, 2.0]], &r));
        assert!(!segment_crosses_rect(&[[-5.0, 0.0], [15.0, 0.0]], &r));
        assert!(!segment_crosses_rect(&[[-5.0, -5.0], [0.0, 0.0]], &r));
        assert!(!segment_crosses_rect(&[[-5.0, 5.0], [15.0, 5.0]], &r));
        // A 400 mm diagonal crossing between two of 65 sample points.
        let small = Rect2 {
            x0: 202.0,
            y0: 150.0,
            x1: 204.5,
            y1: 153.6,
        };
        assert!(segment_crosses_rect(&[[0.0, 0.0], [400.0, 300.0]], &small));
    }

    /// `compute_layout` must be a pure function of the drawing — calling it
    /// twice on the same drawing must produce identical JSON.
    #[test]
    fn layout_is_deterministic() {
        let mut model = BRepModel::new();
        let sid = match TopologyBuilder::new(&mut model)
            .create_box_3d(40.0, 30.0, 20.0)
            .expect("box")
        {
            GeometryId::Solid(s) => s,
            o => panic!("{o:?}"),
        };
        let dwg = standard_drawing_auto(&model, sid, uuid::Uuid::nil()).expect("sheet");
        let a = serde_json::to_string(&compute_layout(&dwg)).expect("ser");
        let b = serde_json::to_string(&compute_layout(&dwg)).expect("ser");
        assert_eq!(a, b, "compute_layout must be deterministic");
    }
}

/// Aligned dimensions (ISO 129-1, `docs/research/2026-11-23-aligned-dimensions.md`).
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
pub(crate) mod aligned_tests {
    use super::*;
    use crate::drawing::dimensioning::{candidates_from_records, true_length_tests::record};
    use crate::drawing::types::{
        Polyline2d, ProjectedView, ProjectedViewId, ProjectionType, ViewExtent, ViewSource,
    };
    use crate::primitives::topology_builder::BRepModel;

    /// The sheet height the fixture is laid on.
    pub(crate) const SHEET_H: f64 = 297.0;
    /// The measured length and its direction in TOP (degrees from +X).
    pub(crate) const VALUE: f64 = 12.0;
    pub(crate) const DEG: f64 = 30.0;

    /// TOP of an 80 mm square plate at 1:1, with one length of [`VALUE`]
    /// measured [`DEG`] round from X in the plate's plane: drawn true only
    /// aligned.
    pub(crate) fn aligned_view() -> ProjectedView {
        let c = DEG.to_radians();
        let model = BRepModel::new();
        let dims = candidates_from_records(
            &model,
            vec![record("w", "length", VALUE, [c.cos(), c.sin(), 0.0])],
            ProjectionType::Top,
            0.5,
        );
        ProjectedView {
            id: ProjectedViewId::new(),
            name: "TOP".to_string(),
            projection: ProjectionType::Top,
            source: ViewSource::Part {
                part_id: uuid::Uuid::nil(),
                solid_id: 0,
            },
            position_mm: [150.0, 150.0],
            scale: 1.0,
            polylines: vec![Polyline2d::from_points(vec![
                [-40.0, -40.0],
                [40.0, -40.0],
                [40.0, 40.0],
                [-40.0, 40.0],
                [-40.0, -40.0],
            ])],
            extent: ViewExtent {
                min_x: -40.0,
                min_y: -40.0,
                max_x: 40.0,
                max_y: 40.0,
            },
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
        }
    }

    /// The aligned dimension of [`aligned_view`] as the layout places it.
    pub(crate) fn placed_aligned() -> PlacedDimension {
        let view = aligned_view();
        assert_eq!(view.dimensions.len(), 1, "fixture: TOP offers the length");
        let placed = place_dimensions(
            &view,
            SHEET_H,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
        );
        assert_eq!(placed.len(), 1, "placed: {placed:?}");
        placed.into_iter().next().unwrap()
    }

    fn unit(s: [[f64; 2]; 2]) -> [f64; 2] {
        let (dx, dy) = (s[1][0] - s[0][0], s[1][1] - s[0][1]);
        let l = dx.hypot(dy);
        [dx / l, dy / l]
    }

    /// The length is drawn ALIGNED: its dimension line parallel to the
    /// measured direction (on the sheet, y down: 30 degrees up from the
    /// right), as long as the value at 1:1; its extension lines square to it
    /// and their feet `value` apart along it; its text turned with the line.
    ///
    /// Mutation: place it as a horizontal or vertical stack dimension (the
    /// layout's old classification by the dominant axis) -> its line is 10.4
    /// long and horizontal -> RED.
    #[test]
    fn an_in_plane_oblique_length_is_drawn_aligned() {
        let pd = placed_aligned();
        assert!(is_aligned_placement(&pd), "{pd:?}");
        let c = DEG.to_radians();
        let u = [c.cos(), -c.sin()];
        let along = unit(pd.line);
        assert!(
            (along[0] * u[1] - along[1] * u[0]).abs() < 1e-9,
            "the line runs along the measured direction: {along:?}"
        );
        let drawn = (pd.line[1][0] - pd.line[0][0]).hypot(pd.line[1][1] - pd.line[0][1]);
        assert!((drawn - VALUE).abs() < 1e-9, "drawn {drawn} for {VALUE}");
        for e in &pd.ext {
            let eu = unit(*e);
            assert!(
                (eu[0] * u[0] + eu[1] * u[1]).abs() < 1e-9,
                "extension line square to the line"
            );
        }
        let feet = [pd.ext[0][0], pd.ext[1][0]];
        let apart = (feet[1][0] - feet[0][0]) * u[0] + (feet[1][1] - feet[0][1]) * u[1];
        assert!((apart.abs() - VALUE).abs() < 1e-9, "feet {apart} apart");
        assert!(
            (pd.text_rot_deg - (-DEG)).abs() < 1e-9,
            "text along the line: {}",
            pd.text_rot_deg
        );
        // Arrowheads on the line's ends, pointing along it.
        for a in &pd.arrows {
            assert!((a.dir[0] * u[1] - a.dir[1] * u[0]).abs() < 1e-9);
        }
    }

    /// The number of an aligned dimension whose feature lies inside the
    /// view stands outside the view's geometry (the quality check's
    /// `DimensionOnGeometry`, ISO 129: callouts clear of the outline), its
    /// extension lines carried out to it.
    ///
    /// Mutation: drop the geometry-rectangle test from the aligned
    /// placement -> the number is put on the plate, 11 mm off the feature
    /// -> RED.
    #[test]
    fn an_aligned_number_stands_clear_of_the_view() {
        let view = aligned_view();
        let pd = placed_aligned();
        let geo = view_geometry_rect(&view, SHEET_H).unwrap();
        let t = placed_text_box(&pd);
        assert!(!t.intersects(&geo, 0.0), "text {t:?} on the view {geo:?}");
    }

    /// A line already drawn across the side the aligned dimension prefers
    /// (here an earlier view's leader running level above the plate) is not
    /// crossed while the other side is free: the dimension takes that side.
    ///
    /// Mutation: drop the no-crossing pass -> the dimension stands above the
    /// plate with its extension lines through the line -> RED.
    #[test]
    fn an_aligned_dimension_does_not_cross_a_drawn_line_when_it_need_not() {
        let view = aligned_view();
        let leader = [[0.0, 100.0], [400.0, 100.0]];
        let placed = place_dimensions_routed(
            &view,
            SHEET_H,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
            None,
            &[],
            &[leader],
            &crate::drawing::dimension_edit::DimensionEdits::new(),
            crate::units::LengthUnit::default(),
        );
        assert_eq!(placed.len(), 1, "{placed:?}");
        assert!(
            !placed_line_segments(&placed[0])
                .iter()
                .any(|s| crate::drawing::spaces::segments_cross(s, &leader)),
            "{:?}",
            placed[0]
        );
    }

    /// Two aligned dimensions of near-equal spans whose extension lines
    /// would run 0.2 mm apart are not stacked on the same side: the second
    /// takes the other side, and no pair prints on each other's lines.
    ///
    /// Mutation: drop the `on_each_others_lines` test from the aligned
    /// placement -> the second takes the next lane on the same side -> the
    /// pair is reported -> RED.
    #[test]
    fn near_equal_aligned_spans_are_not_printed_on_each_others_lines() {
        let c = DEG.to_radians();
        let mut view = aligned_view();
        let model = BRepModel::new();
        view.dimensions = candidates_from_records(
            &model,
            vec![
                record("w", "length", VALUE, [c.cos(), c.sin(), 0.0]),
                record("v", "length", VALUE + 0.4, [c.cos(), c.sin(), 0.0]),
            ],
            ProjectionType::Top,
            0.5,
        );
        let placed = place_dimensions(
            &view,
            SHEET_H,
            Lettering::for_capitals(2.5),
            0,
            &std::collections::HashSet::new(),
        );
        assert_eq!(placed.len(), 2, "both placed: {placed:?}");
        assert!(!crate::drawing::verify::on_each_others_lines(
            &placed[0], &placed[1]
        ));
    }

    /// The text box of a number turned to an arbitrary angle holds every
    /// corner of the turned text (SVG `rotate(deg)` about the anchor, y down).
    ///
    /// Mutation: the old box (anything not level is the -90 degree box) ->
    /// corners outside -> RED.
    #[test]
    fn a_turned_number_is_boxed_where_it_is_drawn() {
        let mut pd = placed_aligned();
        pd.label = "123.45".to_string();
        for deg in [-30.0_f64, -60.0, 45.0, -89.0, 10.0] {
            pd.text_rot_deg = deg;
            let b = placed_text_box(&pd);
            let w = pd.label.chars().count() as f64
                * GLYPH_ADVANCE_EM
                * Lettering::for_capitals(2.5).text;
            let (s, c) = deg.to_radians().sin_cos();
            for (x, y) in [
                (-0.5 * w, -Lettering::for_capitals(2.5).text),
                (0.5 * w, -Lettering::for_capitals(2.5).text),
                (0.5 * w, 0.0),
                (-0.5 * w, 0.0),
            ] {
                let p = [
                    pd.text_anchor[0] + x * c - y * s,
                    pd.text_anchor[1] + x * s + y * c,
                ];
                assert!(
                    p[0] >= b.x0 - 1e-9
                        && p[0] <= b.x1 + 1e-9
                        && p[1] >= b.y0 - 1e-9
                        && p[1] <= b.y1 + 1e-9,
                    "{deg} deg: corner {p:?} outside {b:?}"
                );
            }
        }
    }

    /// The sheet's SVG inks the slanted line and the number turned with it.
    #[test]
    fn the_svg_inks_an_aligned_dimension_turned() {
        let mut d =
            crate::drawing::types::Drawing::new("aligned", crate::drawing::types::SheetSize::A4);
        d.add_view(aligned_view());
        let layout = compute_layout(&d);
        let pd = layout
            .dimensions
            .iter()
            .find(|p| p.dim_id == "w")
            .expect("placed on the sheet");
        assert!(is_aligned_placement(pd));
        let svg = crate::drawing::svg::render_drawing_svg(&d);
        assert!(
            svg.contains(&format!("rotate({:.1} ", -DEG)),
            "the number is turned -30 degrees"
        );
        let line = format!("x1=\"{:.3}\" y1=\"{:.3}\"", pd.line[0][0], pd.line[0][1]);
        assert!(svg.contains(&line), "the dimension line is inked: {line}");
    }

    /// Two aligned dimensions printed on each other's lines -- their
    /// extension lines 0.3 mm apart, parallel and overlapping -- are reported
    /// like two horizontal ones (the check the DETAIL views trigger on).
    ///
    /// Mutation: `close` in `find_dimensions_on_each_others_lines` compares
    /// only horizontal or vertical lines -> not reported -> RED.
    #[test]
    fn aligned_dimensions_on_each_others_lines_are_reported() {
        let a = placed_aligned();
        let u = unit(a.line);
        let mut b = a.clone();
        b.dim_id = "w2".to_string();
        for p in b
            .line
            .iter_mut()
            .chain(b.ext.iter_mut().flat_map(|e| e.iter_mut()))
        {
            p[0] += 0.3 * u[0];
            p[1] += 0.3 * u[1];
        }
        let layout = SheetLayout {
            sheet: Rect2 {
                x0: 0.0,
                y0: 0.0,
                x1: 420.0,
                y1: SHEET_H,
            },
            items: Vec::new(),
            dimensions: vec![a, b],
            hole_tags: Vec::new(),
            gdt_leaders: Vec::new(),
        };
        assert_eq!(
            crate::drawing::verify::find_dimensions_on_each_others_lines(&layout),
            vec![(0, 1)]
        );
    }

    /// No lane clear for its number: the aligned dimension is not placed
    /// (never printed over what blocks it), so the certificate owes it.
    /// With one lane blocked, it takes the next one out.
    #[test]
    fn an_aligned_dimension_with_no_room_is_not_placed() {
        let d = AlignedLin {
            a: [100.0, 100.0],
            b: [110.392, 94.0],
            label: "12".to_string(),
            dim_id: "w".to_string(),
            text_w: 2.0 * GLYPH_ADVANCE_EM * Lettering::for_capitals(2.5).text,
        };
        let none = |_: &PlacedDimension| 0_usize;
        assert!(place_aligned(
            &d,
            0,
            Lettering::for_capitals(2.5),
            [0.0, 0.0],
            200.0,
            None,
            &|_: &PlacedDimension| true,
            &none
        )
        .is_none());
        // The first lane blocked: the second lane out is taken.
        let first = place_aligned(
            &d,
            0,
            Lettering::for_capitals(2.5),
            [0.0, 0.0],
            200.0,
            None,
            &|_: &PlacedDimension| false,
            &none,
        )
        .unwrap();
        let first_box = placed_text_box(&first);
        let second = place_aligned(
            &d,
            0,
            Lettering::for_capitals(2.5),
            [0.0, 0.0],
            200.0,
            None,
            &|pd: &PlacedDimension| placed_text_box(pd).intersects(&first_box, 0.0),
            &none,
        )
        .unwrap();
        let off = |pd: &PlacedDimension| {
            let m = [
                0.5 * (pd.line[0][0] + pd.line[1][0]),
                0.5 * (pd.line[0][1] + pd.line[1][1]),
            ];
            (m[0] - 105.196).hypot(m[1] - 97.0)
        };
        assert!(
            (off(&first) - Lettering::for_capitals(2.5).standoff).abs() < 1e-3,
            "{}",
            off(&first)
        );
        // Every lane crosses a drawn line, the first three of them: the
        // nearest lane crossing the fewest (one) is taken, not the first.
        let fewest = place_aligned(
            &d,
            0,
            Lettering::for_capitals(2.5),
            [0.0, 0.0],
            200.0,
            None,
            &|_: &PlacedDimension| false,
            &|pd: &PlacedDimension| {
                if (off(pd) - Lettering::for_capitals(2.5).standoff).abs() < 1e-3 {
                    3
                } else {
                    1
                }
            },
        )
        .unwrap();
        assert!(
            (off(&fewest)
                - (Lettering::for_capitals(2.5).standoff
                    + Lettering::for_capitals(2.5).lane_pitch))
                .abs()
                < 1e-3,
            "{}",
            off(&fewest)
        );
        assert!(
            (off(&second)
                - (Lettering::for_capitals(2.5).standoff
                    + Lettering::for_capitals(2.5).lane_pitch))
                .abs()
                < 1e-3,
            "{}",
            off(&second)
        );
    }

    /// A drag across an aligned dimension moves its line square to itself;
    /// along it, the number slides. The line stays parallel and its length.
    #[test]
    fn a_dragged_aligned_dimension_keeps_its_direction() {
        let pd = placed_aligned();
        let u = unit(pd.line);
        let n = [-u[1], u[0]];
        let mut moved = pd.clone();
        shift_placed_dimension(
            &mut moved,
            [5.0 * n[0] + 2.0 * u[0], 5.0 * n[1] + 2.0 * u[1]],
        );
        let mu = unit(moved.line);
        assert!((mu[0] * u[1] - mu[1] * u[0]).abs() < 1e-9);
        for i in 0..2 {
            let d = [
                moved.line[i][0] - pd.line[i][0],
                moved.line[i][1] - pd.line[i][1],
            ];
            assert!((d[0] - 5.0 * n[0]).abs() < 1e-9 && (d[1] - 5.0 * n[1]).abs() < 1e-9);
            // Extension lines keep their feet on the feature.
            assert_eq!(moved.ext[i][0], pd.ext[i][0]);
        }
        assert!((moved.text_anchor[0] - pd.text_anchor[0] - 5.0 * n[0] - 2.0 * u[0]).abs() < 1e-9);
    }
}

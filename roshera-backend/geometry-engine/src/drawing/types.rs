//! Concrete types describing a drawing and its constituent views.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::primitives::solid::SolidId;
use crate::units::LengthUnit;

/// Identifier for a top-level [`Drawing`] document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DrawingId(pub Uuid);

impl DrawingId {
    /// Generate a fresh random drawing id.
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for DrawingId {
    fn default() -> Self {
        Self::new()
    }
}

/// Identifier for a single [`ProjectedView`] inside a drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProjectedViewId(pub Uuid);

impl ProjectedViewId {
    /// Generate a fresh random view id.
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for ProjectedViewId {
    fn default() -> Self {
        Self::new()
    }
}

/// Standard orthographic + isometric projection presets.
///
/// All view matrices are right-handed with +Z up. The `Custom` variant
/// carries an explicit world-to-view rotation matrix and is provided for
/// caller-defined inspection angles (section cutaways, exploded views,
/// etc.).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ProjectionType {
    /// Standard engineering "front" view: camera at −Y, looking along +Y.
    /// X axis points right on the page, Z axis points up.
    Front,
    /// Top view: camera at +Z, looking down −Z. X right, Y up.
    Top,
    /// Right view: camera at +X, looking along −X. Y right, Z up.
    Right,
    /// Bottom view: camera at −Z, looking up +Z. X right, −Y up.
    Bottom,
    /// Left view: camera at −X, looking along +X. −Y right, Z up.
    Left,
    /// Standard 30°/30° isometric view (camera in the (+1, −1, +1) octant).
    Isometric,
    /// Explicit world-to-view rotation. Row-major 3×3 packed into 9
    /// `f64`s. The renderer drops the third (view-space Z) component.
    Custom { rotation: [f64; 9] },
}

impl ProjectionType {
    /// Human-readable label suitable for SVG titles and tool-tips.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Front => "Front",
            Self::Top => "Top",
            Self::Right => "Right",
            Self::Bottom => "Bottom",
            Self::Left => "Left",
            Self::Isometric => "Isometric",
            Self::Custom { .. } => "Custom",
        }
    }
}

/// A flat, ordered polyline in view-space coordinates. Stored as a flat
/// `Vec<[f64; 2]>` to keep serde wire shape predictable for both REST
/// JSON and the SVG renderer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Polyline2d {
    pub points: Vec<[f64; 2]>,
}

impl Polyline2d {
    /// Build a polyline, dropping consecutive duplicate points to
    /// keep SVG path data clean.
    pub fn from_points(points: Vec<[f64; 2]>) -> Self {
        let mut deduped: Vec<[f64; 2]> = Vec::with_capacity(points.len());
        for p in points {
            if let Some(last) = deduped.last() {
                let dx = last[0] - p[0];
                let dy = last[1] - p[1];
                if dx * dx + dy * dy < 1e-18 {
                    continue;
                }
            }
            deduped.push(p);
        }
        Self { points: deduped }
    }

    /// Number of segments (zero if fewer than two distinct points).
    pub fn segment_count(&self) -> usize {
        self.points.len().saturating_sub(1)
    }
}

/// Axis-aligned bounding box of a projected view in view-space units
/// (mm). Used to lay views out on a sheet without overlap.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ViewExtent {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl ViewExtent {
    pub fn width(&self) -> f64 {
        self.max_x - self.min_x
    }

    pub fn height(&self) -> f64 {
        self.max_y - self.min_y
    }

    /// Fold a 2D point into the bounding box. NaNs are ignored.
    pub fn include(&mut self, p: [f64; 2]) {
        if p[0].is_finite() {
            if p[0] < self.min_x {
                self.min_x = p[0];
            }
            if p[0] > self.max_x {
                self.max_x = p[0];
            }
        }
        if p[1].is_finite() {
            if p[1] < self.min_y {
                self.min_y = p[1];
            }
            if p[1] > self.max_y {
                self.max_y = p[1];
            }
        }
    }

    /// Empty (un-initialised) extent used as a fold seed.
    pub fn empty() -> Self {
        Self {
            min_x: f64::INFINITY,
            min_y: f64::INFINITY,
            max_x: f64::NEG_INFINITY,
            max_y: f64::NEG_INFINITY,
        }
    }

    pub fn is_empty(&self) -> bool {
        !(self.min_x.is_finite()
            && self.max_x.is_finite()
            && self.min_y.is_finite()
            && self.max_y.is_finite())
    }
}

/// Tagged reference to the geometry a [`ProjectedView`] is rendering.
///
/// The kernel stores **explicit, durable** references — UUIDs that
/// survive tab switches, server restarts, and branch swaps. Earlier
/// revisions stored a bare `solid_id: SolidId` that was resolved
/// against whatever `BRepModel` happened to be the "active" one when
/// the view was re-rendered; that was correct only by accident and
/// broke as soon as the user switched parts.
///
/// Today only the `Part` variant is wired end-to-end. The `Assembly`
/// variant is the documented forward-extension point — it will carry
/// an assembly id + the placed-instance id once the assembly →
/// solid-with-transform resolver is wired through the projection
/// pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ViewSource {
    /// Geometry from a standalone part. `part_id` selects the
    /// `BRepModel` stored in `PartManager`; `solid_id` indexes a
    /// solid inside that model.
    Part { part_id: Uuid, solid_id: SolidId },
}

impl ViewSource {
    /// Human-readable label for diagnostics + the SVG/DXF/PDF view
    /// caption. Used by the renderers when no view name was supplied.
    pub fn label(&self) -> String {
        match self {
            Self::Part { part_id, solid_id } => {
                let id = part_id.to_string();
                let prefix: String = id.chars().take(8).collect();
                format!("part:{prefix}#{solid_id}")
            }
        }
    }

    /// Extract the part uuid. Always available for the `Part` variant.
    pub fn part_id(&self) -> Uuid {
        match self {
            Self::Part { part_id, .. } => *part_id,
        }
    }
}

/// A single view placed on a sheet.
///
/// `polylines` are stored in view-space (the local 2D frame established
/// by the projection). Sheet placement is applied at render time by
/// translating each point by `position_mm` and scaling by `scale`.

/// Longest view name an engineer may give (it is printed under the view).
pub const VIEW_NAME_MAX_CHARS: usize = 40;
/// Smallest and largest view scale accepted (1:100 .. 100:1).
pub const VIEW_SCALE_MIN: f64 = 0.01;
pub const VIEW_SCALE_MAX: f64 = 100.0;

/// An engineer's display edit to one view. Absent fields stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ViewEdit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_hidden: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    /// Where the view sits (`position_mm`). Given to [`Drawing::edit_view`]
    /// it is a drag, resolved and checked there. A rescale through the
    /// server fills this in (see `layout::rescaled_view_position`), so the
    /// history replays the exact placement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position_mm: Option<[f64; 2]>,
}

/// Why a view edit was refused.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ViewEditError {
    #[error("the edit changes nothing (give show_hidden, name, scale or position_mm)")]
    Empty,
    #[error("view {0} is not on this sheet")]
    NoSuchView(Uuid),
    #[error("a view name must be 1 to 40 characters (got {0:?})")]
    BadName(String),
    #[error("another view on this sheet is already named {0:?}")]
    NameTaken(String),
    #[error("a view scale must be between 1:100 and 100:1 (got {0})")]
    BadScale(f64),
    #[error("a view position must be finite numbers")]
    BadPosition,
    #[error("no room on the sheet for {view} at {scale}; pick a smaller scale or a larger sheet")]
    NoRoom { view: String, scale: String },
    /// A drop that would put a view (with its dimensions) on another view.
    #[error("{view} would overlap {other} there (dimensions included); drop it in free space")]
    Overlaps { view: String, other: String },
    /// A drop that would put a view (with its dimensions) past the frame.
    #[error("{view} would run past the drawing frame there (dimensions included)")]
    OffSheet { view: String },
    /// A drop that would put a view (with its dimensions) on the title block.
    #[error("{view} would overlap the title block there (dimensions included)")]
    OverlapsTitleBlock { view: String },
    /// A projected view dragged along its line past its parent: the
    /// projection convention puts it on one side only.
    #[error("{view} belongs {side} {parent} in {angle}-angle projection; it moves only along its projection line on that side")]
    WrongSide {
        view: String,
        parent: String,
        side: &'static str,
        angle: &'static str,
    },
    /// One move gives the same view two positions.
    #[error("view {0} is given two positions in one move")]
    RepeatedView(Uuid),
    /// A recorded move that does not place the view it was made on.
    #[error("the recorded move does not place view {0}")]
    MoveMissesView(Uuid),
}

/// Where one view went in a move: the resolved `position_mm` of the dragged
/// view, or of a view it carried (FRONT carries the views projected from it).
/// A recorded drag stores every one, so the history replays the move exactly.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ViewMove {
    pub view_id: Uuid,
    pub position_mm: [f64; 2],
}

impl ProjectedView {
    /// Put the view's line work in a canonical order, independent of the
    /// order the model stores faces and edges in (a boolean does not produce
    /// the same order every run). The same part then always yields the same
    /// sheet, and the same sheet digest. Content is unchanged: only order
    /// (and a polyline's direction) -- `polyline_sources` is reordered with
    /// `polylines`.
    pub fn canonicalize(&mut self) {
        // Compare on a 1 nm grid so float noise in the last bits cannot
        // reorder.
        fn q(v: f64) -> i64 {
            (v * 1e6).round() as i64
        }
        fn orient(pl: &mut Polyline2d) {
            if let (Some(a), Some(b)) = (pl.points.first(), pl.points.last()) {
                if (q(b[0]), q(b[1])) < (q(a[0]), q(a[1])) {
                    pl.points.reverse();
                }
            }
        }
        fn key(pl: &Polyline2d) -> Vec<(i64, i64)> {
            pl.points.iter().map(|p| (q(p[0]), q(p[1]))).collect()
        }
        fn sort_lines(lines: &mut [Polyline2d]) {
            for pl in lines.iter_mut() {
                orient(pl);
            }
            lines.sort_by_cached_key(key);
        }
        fn by_json<T: Serialize>(items: &mut [T]) {
            items.sort_by_cached_key(|i| serde_json::to_string(i).unwrap_or_default());
        }

        if self.polyline_sources.len() == self.polylines.len() && !self.polylines.is_empty() {
            let mut paired: Vec<(Polyline2d, PolylineSource)> = std::mem::take(&mut self.polylines)
                .into_iter()
                .zip(std::mem::take(&mut self.polyline_sources))
                .collect();
            for (pl, _) in paired.iter_mut() {
                orient(pl);
            }
            paired.sort_by_cached_key(|(pl, src)| {
                (key(pl), serde_json::to_string(src).unwrap_or_default())
            });
            let (lines, sources): (Vec<_>, Vec<_>) = paired.into_iter().unzip();
            self.polylines = lines;
            self.polyline_sources = sources;
        } else {
            sort_lines(&mut self.polylines);
        }
        sort_lines(&mut self.hidden_polylines);
        sort_lines(&mut self.hatch_polylines);
        by_json(&mut self.circles);
        by_json(&mut self.hidden_circles);
        by_json(&mut self.ellipses);
        by_json(&mut self.hidden_ellipses);
        by_json(&mut self.centerlines);
        by_json(&mut self.thread_marks);
    }
}

fn show_hidden_default() -> bool {
    true
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectedView {
    pub id: ProjectedViewId,
    pub name: String,
    pub projection: ProjectionType,
    /// Durable reference to the geometry being rendered. See
    /// [`ViewSource`] for the resolver contract.
    pub source: ViewSource,
    /// Sheet-space placement of the view-space origin, in millimetres.
    pub position_mm: [f64; 2],
    /// View-to-sheet scale. `1.0` = 1 model-unit equals 1 mm on the
    /// sheet. Drawings of small parts typically use `< 1.0`
    /// (e.g. 1:2 = 0.5); large parts use `> 1.0`.
    pub scale: f64,
    /// Projected silhouette / edge polylines in view-space mm.
    pub polylines: Vec<Polyline2d>,
    /// View-space extent of the geometry.
    pub extent: ViewExtent,
    /// Auto-derived analytic dimension callouts on this view (view-space mm).
    /// Empty unless populated by `dimensioning::standard_drawing`. `#[serde(default)]`
    /// keeps older serialized drawings (no dimensions) parsing.
    #[serde(default)]
    pub dimensions: Vec<super::dimensioning::Dimension2d>,
    /// Auto-derived chain-line centerlines for circular features (view-space
    /// mm). Empty unless populated by `dimensioning::standard_drawing`.
    #[serde(default)]
    pub centerlines: Vec<super::centerlines::Centerline>,
    /// The threads of the view's tapped holes ([`super::thread_marks`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thread_marks: Vec<super::thread_marks::ThreadMark>,
    /// Occluded edges drawn dashed (view-space mm). Empty unless populated by
    /// `dimensioning::standard_drawing_hlr`; when set, `polylines` holds only
    /// the visible edges. `#[serde(default)]` keeps older drawings parsing.
    #[serde(default)]
    pub hidden_polylines: Vec<Polyline2d>,
    /// Circular edges that project to a TRUE circle (a closed circular edge
    /// whose plane faces the camera) — rendered as an exact SVG circle, not a
    /// faceted polyline. View-space (pre-scale).
    #[serde(default)]
    pub circles: Vec<ProjectedCircle>,
    /// Occluded analytic circles, drawn dashed.
    #[serde(default)]
    pub hidden_circles: Vec<ProjectedCircle>,
    /// Circular edges viewed OBLIQUELY — the general case of [`Self::circles`]
    /// where the circle's plane does not face the camera, so it projects to a
    /// true ellipse rather than a circle. Rendered as an exact SVG/DXF
    /// ellipse, not a faceted polyline. View-space (pre-scale).
    #[serde(default)]
    pub ellipses: Vec<ProjectedEllipse>,
    /// Occluded analytic ellipses, drawn dashed.
    #[serde(default)]
    pub hidden_ellipses: Vec<ProjectedEllipse>,
    /// Whether this view draws its hidden (occluded) edges dashed. `false`
    /// is the "hidden lines removed" display an engineer picks per view; the
    /// hidden set above is kept either way, so switching back is instant.
    /// Older saved drawings (no field) show hidden lines.
    #[serde(default = "show_hidden_default")]
    pub show_hidden: bool,
    /// Deterministic shaded-solid raster for a PICTORIAL (isometric) cell.
    /// When `Some`, the SVG/PDF renderer inks this image over the view's
    /// sheet-space geometry rect INSTEAD of the wireframe polylines/circles
    /// (the polylines are still retained for layout extent + DXF wireframe).
    /// `None` for orthographic views and for wireframe-only drawings.
    /// `#[serde(default)]` keeps older serialized drawings parsing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shaded_raster: Option<ShadedRaster>,
    /// Section HATCH polylines in view-space mm (the 45° ISO 128 material
    /// texture), kept SEPARATE from the cut OUTLINE which stays in
    /// [`Self::polylines`]. Populated only for a SECTION view; empty for every
    /// other view. This split (campaign #55 Slice 1) lets a semantic readback
    /// distinguish "boundary of cut material" from "hatch texture" — a hatch
    /// line answers as *evidence of material*, never as geometry.
    /// `#[serde(default)]` keeps older serialized drawings (hatch merged into
    /// `polylines`) parsing.
    #[serde(default)]
    pub hatch_polylines: Vec<Polyline2d>,
    /// Per-polyline provenance, parallel to [`Self::polylines`] (campaign #55
    /// residual — spec §3.2, view-polyline edge provenance). `polyline_sources[i]`
    /// is the B-Rep lineage of `polylines[i]`: the edge id (when a single edge
    /// produced the segment) plus the adjacent face ids the HLR projector
    /// already resolves. Populated by the HLR sheet path
    /// ([`super::dimensioning`]'s `build_hlr_view`); EMPTY for views built
    /// outside it (a plain projection, a section outline) — an empty vector
    /// means "no lineage available", so readback refuses rather than guessing.
    /// A segment whose 1:1 edge link is genuinely dissolved by HLR
    /// clipping/merging carries `edge_id: None`. `#[serde(default)]` keeps older
    /// serialized drawings parsing.
    #[serde(default)]
    pub polyline_sources: Vec<PolylineSource>,
}

/// The topological role of a projected polyline, surfaced for semantic readback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolylineRole {
    /// A silhouette / outline edge of the solid.
    Silhouette,
    /// A generic projected B-Rep edge (interior or boundary).
    Edge,
    /// Section material hatch texture (ink evidence of material, never geometry).
    Hatch,
    /// The boundary outline of a section cut.
    SectionOutline,
}

/// Provenance for one projected polyline: the B-Rep lineage the HLR projector
/// resolved for it — the ENTITY IDENTITY link from a view-space line back to
/// topology, parallel to [`ProjectedCircle::face_ids`] but for edges.
///
/// `edge_id` is `Some` only when a single B-Rep edge produced the segment; HLR
/// occlusion clipping keeps that link (a clipped run still belongs to its one
/// edge), but a co-circular rim that falls back to arcs can lose it, in which
/// case `edge_id` is `None` while `face_ids` may still be known. A source with
/// no `edge_id` AND empty `face_ids` is genuinely anonymous, and `entity_at`
/// refuses `unprovenanced` on it rather than fabricate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolylineSource {
    /// The B-Rep edge id, when one edge unambiguously produced this segment.
    #[serde(default)]
    pub edge_id: Option<u32>,
    /// B-Rep face ids adjacent to the producing edge (the same identity the
    /// projector threads onto circles).
    #[serde(default)]
    pub face_ids: Vec<u32>,
    /// The polyline's topological role.
    pub role: PolylineRole,
}

/// A deterministic shaded-solid raster that REPLACES the wireframe line work
/// for a PICTORIAL (isometric) cell in the SVG / PDF output.
///
/// A shop reader needs the isometric to be RECOGNISABLE — a shaded solid, not
/// see-through HLR line work. The kernel's GPU-free rasterizer
/// ([`crate::render`]) produces this image at drawing-build time; the SVG/PDF
/// renderer inks it as an `<image>` covering the view's sheet-space geometry
/// rect instead of the view's polylines/circles. The view's `polylines` are
/// RETAINED even when this is `Some` — they still drive the layout extent
/// (collision policing) and the DXF wireframe fallback (DXF is vector-only, so
/// the isometric stays line work there).
///
/// Determinism: the render uses a fixed isometric camera and the default
/// tessellation, with no time-based seeds, so the same solid yields byte-
/// identical pixels — the drawing quality verifier and any downstream cert
/// fingerprint stay stable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShadedRaster {
    /// PNG bytes, standard-alphabet base64 (no line breaks), ready to drop
    /// straight into an SVG `<image href="data:image/png;base64,…">`.
    pub png_base64: String,
    /// Pixel width of the encoded PNG.
    pub px_width: usize,
    /// Pixel height of the encoded PNG.
    pub px_height: usize,
}

/// A circular edge projected to a true circle in view-space (mm, pre-scale).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectedCircle {
    pub cx: f64,
    pub cy: f64,
    pub r: f64,
    /// B-Rep face ids adjacent to the rim edges that produced this circle
    /// (both the cap/planar face and the bore's lateral face for a hole rim).
    ///
    /// This is the ENTITY IDENTITY link from ink back to topology: the
    /// hole-table tag assigner matches a `HoleSite` (which carries the bore's
    /// lateral-face ids from the diameter extraction record) to its own
    /// projected circle by face-id intersection — no coordinate heuristics.
    /// Populated at the projection site (`project_solid_edges_visibility`);
    /// serde-defaulted so pre-existing serialized drawings still load.
    #[serde(default)]
    pub face_ids: Vec<u32>,
}

/// A circular edge projected OBLIQUELY — the circle's plane does not face
/// the camera, so under an orthographic view it projects to a true 2D
/// ellipse rather than a circle (a circle projects to an ellipse in
/// general; [`ProjectedCircle`] is the special case where the view plane
/// is parallel to the circle's plane). Computed exactly from the circle's
/// 3D centre/normal/radius and the view's rotation — never sampled — so a
/// hole rim in an isometric view stays a real conic instead of a faceted
/// polyline. View-space (mm, pre-scale); see
/// `.superpowers/sdd/2026-08-16-exact-curves/brief.md` Fix 2.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectedEllipse {
    /// Centre, view-space.
    pub cx: f64,
    pub cy: f64,
    /// Semi-major axis length.
    pub rx: f64,
    /// Semi-minor axis length.
    pub ry: f64,
    /// Rotation of the major axis from the view-space +X axis, radians,
    /// measured in the SAME (pre-flip) view-space frame `cx`/`cy` live in.
    pub rotation: f64,
    /// B-Rep face ids adjacent to the rim edges that produced this ellipse —
    /// mirrors [`ProjectedCircle::face_ids`], the same entity-identity link.
    #[serde(default)]
    pub face_ids: Vec<u32>,
}

/// Paper sizes, ISO 216 series: the size only. Which way up the paper is
/// drawn is a [`SheetOrientation`]; the two together are a [`Sheet`], which
/// is what carries the sheet's width and height.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum SheetSize {
    A4,
    A3,
    A2,
    A1,
    A0,
    /// User-defined sheet dimensions (width × height in mm), taken as given:
    /// a custom sheet's orientation is read off its dimensions, never applied
    /// to them ([`Sheet::new`]).
    Custom {
        width: f64,
        height: f64,
    },
}

impl SheetSize {
    /// `(width, height)` in millimetres of the sheet laid landscape (the long
    /// edge across); a custom sheet's dimensions as given.
    pub(crate) fn landscape_dims(&self) -> (f64, f64) {
        match self {
            Self::A4 => (297.0, 210.0),
            Self::A3 => (420.0, 297.0),
            Self::A2 => (594.0, 420.0),
            Self::A1 => (841.0, 594.0),
            Self::A0 => (1189.0, 841.0),
            Self::Custom { width, height } => (*width, *height),
        }
    }

    /// This size laid landscape: the long edge across.
    pub fn landscape(self) -> Sheet {
        Sheet::new(self, SheetOrientation::Landscape)
    }

    /// This size laid portrait: the long edge up.
    pub fn portrait(self) -> Sheet {
        Sheet::new(self, SheetOrientation::Portrait)
    }

    /// The ISO name of the size (`"A4"`), the title block's SIZE cell. The
    /// orientation is not part of the name: an A4 sheet is an A4 sheet either
    /// way up (ISO 5457, ISO 7200).
    pub fn label(&self) -> String {
        match self {
            Self::A4 => "A4".to_string(),
            Self::A3 => "A3".to_string(),
            Self::A2 => "A2".to_string(),
            Self::A1 => "A1".to_string(),
            Self::A0 => "A0".to_string(),
            Self::Custom { width, height } => format!("Custom {width:.0}×{height:.0}mm"),
        }
    }
}

/// Which way up a sheet is drawn (ISO 5457): landscape, the long edge across
/// (every sheet before the choice existed, and the default), or portrait, the
/// long edge up. The title block sits bottom-right of the frame either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SheetOrientation {
    #[default]
    Landscape,
    Portrait,
}

impl SheetOrientation {
    /// `"landscape"` / `"portrait"`, as the wire spells it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Landscape => "landscape",
            Self::Portrait => "portrait",
        }
    }
}

/// A sheet as it is drawn: its ISO size and its orientation. Every consumer
/// that needs the paper's width or height reads them from here, so a portrait
/// sheet is portrait everywhere (frame, title block, zones, layout, search,
/// SVG / PDF / DXF / raster, quality check and certificate).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Sheet {
    pub size: SheetSize,
    pub orientation: SheetOrientation,
}

impl Sheet {
    /// `size` laid `orientation`. A custom size keeps the dimensions it was
    /// given, and its orientation is the one those dimensions have (taller
    /// than wide is portrait): a custom sheet is never silently turned.
    pub fn new(size: SheetSize, orientation: SheetOrientation) -> Self {
        let orientation = match size {
            SheetSize::Custom { width, height } => {
                if height > width {
                    SheetOrientation::Portrait
                } else {
                    SheetOrientation::Landscape
                }
            }
            _ => orientation,
        };
        Self { size, orientation }
    }

    /// `(width, height)` in millimetres, oriented.
    pub fn dims(&self) -> (f64, f64) {
        let (w, h) = self.size.landscape_dims();
        match (self.size, self.orientation) {
            (SheetSize::Custom { .. }, _) | (_, SheetOrientation::Landscape) => (w, h),
            (_, SheetOrientation::Portrait) => (h, w),
        }
    }

    /// Sheet width in millimetres, oriented.
    pub fn width(&self) -> f64 {
        self.dims().0
    }

    /// Sheet height in millimetres, oriented.
    pub fn height(&self) -> f64 {
        self.dims().1
    }

    /// Is the long edge up?
    pub fn is_portrait(&self) -> bool {
        self.orientation == SheetOrientation::Portrait
    }

    /// The ISO size name (`"A4"`): [`SheetSize::label`].
    pub fn label(&self) -> String {
        self.size.label()
    }

    /// The size and orientation, for a report (`"A4 portrait"`).
    pub fn describe(&self) -> String {
        format!("{} {}", self.size.label(), self.orientation.label())
    }
}

/// A bare size is the landscape sheet of that size: every sheet before
/// orientation existed was landscape.
impl From<SheetSize> for Sheet {
    fn from(size: SheetSize) -> Self {
        size.landscape()
    }
}

/// User-editable metadata that fills the title-block cells.
///
/// The renderer reads every cell except `TITLE` (which mirrors
/// `Drawing::name`), `SCALE` (derived from the first view), and `SIZE`
/// (derived from `sheet_size`) from this struct. `drawing_number` is
/// optional — when `None`, the renderer falls back to the deterministic
/// `RSH-{first-8-of-uuid}` id.
///
/// All free-form fields are plain strings so the user can type
/// whatever convention they follow (date locales, material codes,
/// internal part numbers). The kernel does not parse or validate them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TitleBlock {
    /// Engineer / draftsman who produced the drawing. Empty string =
    /// renderer shows a dash.
    pub drawn_by: String,
    /// Date the drawing was produced/released. Free-form string.
    pub date: String,
    /// Material specification.
    pub material: String,
    /// Override for the auto-generated drawing number. `None` =
    /// renderer falls back to the deterministic short id.
    pub drawing_number: Option<String>,
    /// Revision letter or string (engineering convention: `A`, `B`, …
    /// or `0`, `1`, …). Empty string treated as `-`.
    pub revision: String,
    /// 1-based index of this sheet within a multi-sheet drawing.
    pub sheet_index: u32,
    /// Total number of sheets. Renders as `SHEET {index} OF {count}`.
    pub sheet_count: u32,
    /// ISO 7200 supplementary title: the detail that does not belong in the
    /// (≤ 30 character) title, inked as a second, smaller line under it.
    #[serde(default)]
    pub supplementary_title: String,
    /// ISO 7200 approval person. Empty = nobody approved the sheet, and its
    /// status reads `FOR REVIEW` (derived, never stored). Set by a person
    /// through the app -- the agent's title-block tool does not expose it.
    #[serde(default)]
    pub approved_by: String,
    /// ISO 7200 document type, e.g. `PART DRAWING`, `ASSEMBLY DRAWING`.
    #[serde(default = "TitleBlock::default_document_type")]
    pub document_type: String,
    /// The general tolerance a person stated, in the words the sheet prints
    /// ([`GeneralTolerance::parse`]). Empty = to be confirmed.
    #[serde(default)]
    pub general_tolerance: String,
}

impl TitleBlock {
    fn default_document_type() -> String {
        "PART DRAWING".to_string()
    }
}

impl Default for TitleBlock {
    fn default() -> Self {
        Self {
            drawn_by: String::new(),
            date: String::new(),
            material: String::new(),
            drawing_number: None,
            revision: "A".to_string(),
            sheet_index: 1,
            sheet_count: 1,
            supplementary_title: String::new(),
            approved_by: String::new(),
            document_type: Self::default_document_type(),
            general_tolerance: String::new(),
        }
    }
}

/// Facts measured against the LIVE model at render time and inked in the
/// title block. Never serialised (`#[serde(skip)]` on [`Drawing`]): a stamp
/// computed yesterday must not vouch for today's model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RenderFacts {
    /// Part mass in kg: kernel volume × the nominal density of the NAMED
    /// material. `None` when the material is not named or not recognised.
    pub mass_kg: Option<f64>,
    /// The sheet certificate's verdict and digest. `None` = not computed
    /// for this render; the VERIFIED cell then reads `UNVERIFIED`.
    pub verification: Option<SheetStamp>,
}

/// The sheet certificate, as stamped in the VERIFIED cell.
#[derive(Debug, Clone, PartialEq)]
pub struct SheetStamp {
    /// The certificate's `sound` verdict.
    pub sound: bool,
    /// First 8 hex digits of the SHA-256 over the certificate's facts in
    /// canonical order.
    pub digest: String,
    /// Model dimensions no view states and nobody waived (the certificate's
    /// `counts.not_dimensioned`). Above zero the stamp reads `INCOMPLETE`.
    pub not_dimensioned: usize,
}

// ── GD&T sheet annotations ────────────────────────────────────────────────────

/// A datum feature symbol placed on a drawing sheet.
///
/// The symbol consists of:
/// - A boxed letter (e.g. "A") anchored to a feature edge in the view.
/// - A small filled triangle pointing from the box toward the feature edge.
///
/// `anchor` is in sheet space (SVG y-down, mm). The datum triangle points
/// from `anchor` toward the feature edge; the box is drawn at `anchor`.
///
/// **Stored annotations only** — the drawing pipeline iterates the GDT
/// sidecar/DRF at build time and writes these items; the renderer reads them.
/// Dangling targets (the feature's PID resolves to nothing) are SKIPPED at
/// build time and never appear here.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlacedDatumSymbol {
    /// Datum label letter, e.g. `"A"`, `"B"`, `"C"`.
    pub label: String,
    /// Sheet-space anchor point (centre of the boxed letter), mm.
    pub anchor: [f64; 2],
    /// Index into `Drawing.views` of the view this annotation belongs to.
    pub owner_view: usize,
    /// Hex-encoded `PersistentId` (`{:032x}`) of the datum FEATURE this symbol
    /// designates — the durable link from the sheet ink back to the model
    /// datum. Resolved at build time from the DRF's `Datum::feature` and kept
    /// (campaign #55 Slice 1) so a semantic readback can re-resolve the datum
    /// live (`consistent` when the PID still maps to a face, `dangling` when
    /// the face was consumed). `None` on pre-#55 sheets. `#[serde(default)]`
    /// keeps older serialized drawings parsing.
    #[serde(default)]
    pub feature_pid: Option<String>,
}

/// A Feature Control Frame (FCF) placed on a drawing sheet.
///
/// The FCF is a multi-cell bordered frame: `[glyph | tolerance | datum…]`.
/// Cells are separated by thin vertical lines; the outer border is the full
/// frame bbox. A leader line runs from `leader_from` to `leader_to`, giving
/// the feature edge the callout points at.
///
/// `anchor` is in sheet space (SVG y-down, mm): the top-left corner of the
/// first (glyph) cell.
///
/// **Stored annotations only** — same build-time-only contract as
/// [`PlacedDatumSymbol`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlacedFcfBlock {
    /// GD&T characteristic glyph, e.g. `"⏥"` (flatness), `"⊥"` (perp),
    /// `"∥"` (parallelism), `"⌖"` (position).
    pub characteristic_glyph: String,
    /// Tolerance value rendered as a string with canonical units formatting.
    pub tolerance_text: String,
    /// Datum reference letters in order, e.g. `["A"]`, `["A", "B"]`. Empty
    /// for datum-free form tolerances (flatness, cylindricity…).
    pub datum_labels: Vec<String>,
    /// Sheet-space anchor: top-left of the glyph cell, mm.
    pub anchor: [f64; 2],
    /// Sheet-space endpoint of the leader that originates from the FCF frame.
    /// When `None` the block has no leader (e.g. the feature is obvious from
    /// context, or the view is too small to route one cleanly).
    pub leader_to: Option<[f64; 2]>,
    /// Index into `Drawing.views` of the view this annotation belongs to.
    pub owner_view: usize,
    /// Hex-encoded `PersistentId` (`{:032x}`) of the toleranced FEATURE this
    /// FCF controls — same encoding as `AnnotationWire.feature_pid`. Resolved
    /// at build time from the GD&T sidecar key and kept (campaign #55 Slice 1)
    /// so a semantic readback can trace the ink back to its sidecar annotation
    /// and the kernel's live GD&T verdict. `None` on pre-#55 sheets.
    #[serde(default)]
    pub feature_pid: Option<String>,
    /// Index of this FCF's annotation within its feature's sidecar annotation
    /// list (`GdtSidecar::annotations(feature)`), so a readback can address the
    /// exact annotation when a feature carries several. `None` on pre-#55
    /// sheets. `#[serde(default)]` keeps older serialized drawings parsing.
    #[serde(default)]
    pub annotation_index: Option<usize>,
    /// Stable id of the inked annotation when it was authored as a recorded
    /// design event (`gdt_annotation_create`). Unlike `annotation_index`, it
    /// does not shift when another annotation on the feature is deleted, so
    /// the sheet certificate compares this ink with exactly the frame the
    /// model now carries under that id. `None` for annotations attached
    /// without an id and on older sheets.
    #[serde(default)]
    pub annotation_id: Option<String>,
}

/// Where a layout verb put a feature control frame
/// (`drawing_reattach_leader`), keyed on the sheet by
/// [`PlacedFcfBlock::placement_key`] so a rebuilt sheet puts the same frame
/// there again. Sheet mm, y down.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GdtPlacement {
    /// Top-left of the frame.
    pub anchor: [f64; 2],
    /// Where its leader ends on the feature; `None` keeps the frame's own
    /// target ([`PlacedFcfBlock::leader_to`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leader_to: Option<[f64; 2]>,
}

impl PlacedFcfBlock {
    /// The durable handle a placement of this frame is recorded under: the
    /// annotation's own id when it was authored as an event, else its
    /// feature's persistent id and its index on that feature. `None` for a
    /// frame with neither (an older sheet): it cannot be placed by hand.
    pub fn placement_key(&self) -> Option<String> {
        if let Some(id) = &self.annotation_id {
            return Some(format!("annotation:{id}"));
        }
        match (&self.feature_pid, self.annotation_index) {
            (Some(pid), Some(i)) => Some(format!("feature:{pid}#{i}")),
            _ => None,
        }
    }

    /// Full text content of the FCF frame, concatenated for bbox estimation.
    pub fn full_text(&self) -> String {
        let mut s = self.characteristic_glyph.clone();
        s.push(' ');
        s.push_str(&self.tolerance_text);
        for d in &self.datum_labels {
            s.push(' ');
            s.push_str(d);
        }
        s
    }
}

/// World-space cutting-plane semantics for a SECTION view (campaign #55
/// Slice 1).
///
/// `attach_section_view` computes the world `(origin, normal)` of the cut and,
/// pre-#55, discarded them — only the view-space `CuttingPlaneLine` ink and the
/// `ProjectionType::Custom { rotation }` (rotation only, no origin) survived, so
/// "what does SECTION A-A cut through?" was unanswerable. Storing the world
/// plane lets a semantic readback re-derive the cut-through list against the
/// LIVE model (analytic plane∩face classification) — and detect staleness when
/// the model changed after the sheet was built.
///
/// Orientation invariant (shared with `section_view`): `normal` points OUT of
/// the drawn section toward its viewer, so SECTION A-A is what you see looking
/// along `−normal`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SectionSemantics {
    /// World-space point ON the cutting plane.
    pub origin: [f64; 3],
    /// World-space cutting-plane normal (unit).
    pub normal: [f64; 3],
    /// Index into [`Drawing::views`] of the SECTION view this plane produced.
    pub section_view_idx: usize,
}

/// One SECTION view of the sheet: SECTION B-B, the plane it was cut on, and
/// the cutting line that marks it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetSection {
    /// The section's letter: "A" in "SECTION A-A" and at its line's ends.
    pub letter: String,
    /// The world plane the view was cut on, and the view.
    pub plane: SectionSemantics,
    /// How it is cut when not in one full plane: stepped, or half. `plane` is
    /// then its first plane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<super::section_steps::SectionSteps>,
    /// The cutting line on the view the section is marked on. `None` when the
    /// sheet has no view that sees the plane edge-on.
    #[serde(default)]
    pub line: Option<super::dimensioning::CuttingPlaneLine>,
}

impl SheetSection {
    /// "SECTION A-A".
    pub fn name(&self) -> String {
        format!("SECTION {0}-{0}", self.letter)
    }
}

/// The arrow that says where a view out of its projected place is seen from:
/// letter and arrow on one view, "VIEW B" over the other (ISO 128-3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewArrow {
    /// "B" of "VIEW B", beside the arrow.
    pub letter: String,
    /// Index into [`Drawing::views`] of the view the arrow stands on.
    pub on_view_idx: usize,
    /// Index into [`Drawing::views`] of the view it announces.
    pub view_idx: usize,
    /// Where it points, in the view's own mm: on the face the view is square to.
    pub tip: [f64; 2],
    /// Unit direction of sight on that view's page.
    pub dir: [f64; 2],
}

/// A DETAIL view (ISO 128-3): a region of a parent view, circled and
/// lettered there, drawn again enlarged where features too close together to
/// read at the sheet's scale are dimensioned ([`super::detail_view`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetailSemantics {
    /// The detail's letter: "B" in "DETAIL B (2:1)" and beside its circle.
    pub letter: String,
    /// Index into [`Drawing::views`] of the view the circle is drawn on.
    pub parent_view_idx: usize,
    /// Index into [`Drawing::views`] of the enlarged view.
    pub detail_view_idx: usize,
    /// The circle's centre in the parent's (and the detail's) view
    /// coordinates, millimetres on the part.
    pub centre: [f64; 2],
    /// The circle's radius, millimetres on the part.
    pub radius: f64,
}

/// A general tolerance: what a dimension with none of its own may vary by.
///
/// What a sheet STATES is [`TitleBlock::general_tolerance`], written by a
/// person and read by [`Drawing::stated_tolerance`]. Until then the sheet says
/// it is to be confirmed: the part does not carry one, and a value nobody
/// chose would be made to (every sheet used to print ISO 2768-m).
/// [`GeneralTolerance::for_unit`] is the band the certificate checks against
/// meanwhile, never printed. Linear values are kernel millimetres.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneralTolerance {
    /// Flat general linear tolerance in millimetres (± this value). Used only
    /// when `standard` names no ISO 2768 class -- under a class the value
    /// depends on size; read it with [`GeneralTolerance::linear_for`].
    pub linear_mm: f64,
    /// General angular tolerance in degrees (± this value).
    pub angular_deg: f64,
    /// The governing standard, e.g. `"ISO 2768-m"`. Empty when no standard
    /// applies (the imperial convention carries no ISO 2768 class).
    pub standard: String,
}

impl Default for GeneralTolerance {
    fn default() -> Self {
        Self {
            linear_mm: 0.1,
            angular_deg: 0.5,
            standard: "ISO 2768-m".to_string(),
        }
    }
}

impl GeneralTolerance {
    /// Read a general tolerance as a person writes it: `ISO 2768-m` (or
    /// `-mK`, with the geometric class), or `±0.1 mm` with an optional
    /// `, ±0.5°`. Answers the tolerance and its text as the sheet prints it.
    /// A size without its unit is refused, not guessed.
    pub fn parse(text: &str) -> Result<(Self, String), String> {
        let refuse = || {
            format!(
                "'{}' is not a general tolerance: write ISO 2768-f, -m, -c or -v \
                 (-mK with a geometric class), or a size with its unit such as \
                 '\u{00B1}0.1 mm, \u{00B1}0.5\u{00B0}'",
                text.trim()
            )
        };
        let compact: String = text
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_uppercase();
        if let Some(rest) = compact.strip_prefix("ISO2768") {
            let rest = rest.strip_prefix("-1").unwrap_or(rest);
            let classes: Vec<char> = rest.trim_start_matches('-').chars().collect();
            let named = match classes[..] {
                [c @ ('F' | 'M' | 'C' | 'V')] => c.to_ascii_lowercase().to_string(),
                [c @ ('F' | 'M' | 'C' | 'V'), g @ ('H' | 'K' | 'L')] => {
                    format!("{}{g}", c.to_ascii_lowercase())
                }
                _ => return Err(refuse()),
            };
            let standard = format!("ISO 2768-{named}");
            let tolerance = Self {
                standard: standard.clone(),
                ..Self::for_unit(LengthUnit::Millimetre)
            };
            return Ok((tolerance, standard));
        }
        let mut parts = compact.split(',');
        let size = |part: Option<&str>, ends: &[&str]| -> Option<f64> {
            let part = part?;
            let digits = ends.iter().find_map(|e| part.strip_suffix(e))?;
            let digits = digits
                .strip_prefix('\u{00B1}')
                .or_else(|| digits.strip_prefix("+/-"))
                .unwrap_or(digits);
            digits
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.0)
        };
        let first = parts.next();
        let (linear, unit) = match (size(first, &["MM"]), size(first, &["IN", "\""])) {
            (Some(v), _) => (v, LengthUnit::Millimetre),
            (None, Some(v)) => (v, LengthUnit::Inch),
            (None, None) => return Err(refuse()),
        };
        let angle = match parts.next() {
            Some(p) => Some(size(Some(p), &["\u{00B0}", "DEG"]).ok_or_else(refuse)?),
            None => None,
        };
        if parts.next().is_some() {
            return Err(refuse());
        }
        let mut stated = format!("\u{00B1}{linear} {}", unit.suffix());
        if let Some(a) = angle {
            stated.push_str(&format!(", \u{00B1}{a}\u{00B0}"));
        }
        Ok((
            Self {
                linear_mm: linear * unit.per_mm(),
                angular_deg: angle.unwrap_or(Self::default().angular_deg),
                standard: String::new(),
            },
            stated,
        ))
    }

    /// The ± linear general tolerance for a feature of `nominal_mm`.
    ///
    /// Under an ISO 2768-1 class (`standard` = `"ISO 2768-f|m|c|v"`) the
    /// value depends on size: ISO 2768-1:1989 Table 1, "over X up to Y" --
    /// the same table `roshera-mcp`'s KB answers from. `None` where the
    /// standard itself assigns no value (below 0.5 mm, above 4000 mm, and the
    /// class-f / class-v gaps): the standard's own refusal, never filled in.
    /// Without a class, `linear_mm` is one flat value for every size.
    pub fn linear_for(&self, nominal_mm: f64) -> Option<f64> {
        let Some(class) = self.iso_2768_class() else {
            return Some(self.linear_mm);
        };
        // (over, up to, f, m, c, v)
        type Row = (f64, f64, Option<f64>, f64, f64, Option<f64>);
        const TABLE: [Row; 8] = [
            (0.5, 3.0, Some(0.05), 0.1, 0.2, None),
            (3.0, 6.0, Some(0.05), 0.1, 0.3, Some(0.5)),
            (6.0, 30.0, Some(0.1), 0.2, 0.5, Some(1.0)),
            (30.0, 120.0, Some(0.15), 0.3, 0.8, Some(1.5)),
            (120.0, 400.0, Some(0.2), 0.5, 1.2, Some(2.5)),
            (400.0, 1000.0, Some(0.3), 0.8, 2.0, Some(4.0)),
            (1000.0, 2000.0, Some(0.5), 1.2, 3.0, Some(6.0)),
            (2000.0, 4000.0, None, 2.0, 4.0, Some(8.0)),
        ];
        if !nominal_mm.is_finite() || nominal_mm < 0.5 {
            return None;
        }
        // The first range is closed at 0.5 ("from 0.5 up to 3").
        let row = TABLE
            .iter()
            .find(|r| nominal_mm > r.0 && nominal_mm <= r.1)
            .or_else(|| (nominal_mm <= 3.0).then_some(&TABLE[0]))?;
        match class {
            'f' => row.2,
            'm' => Some(row.3),
            'c' => Some(row.4),
            'v' => row.5,
            _ => None,
        }
    }

    /// The ISO 2768-1 tolerance class letter named by `standard`, if any.
    pub fn iso_2768_class(&self) -> Option<char> {
        let rest = self.standard.trim().strip_prefix("ISO 2768-")?;
        let c = rest.chars().next()?.to_ascii_lowercase();
        matches!(c, 'f' | 'm' | 'c' | 'v').then_some(c)
    }

    /// The band the certificate checks a sheet against while nobody has stated
    /// a general tolerance: ISO 2768-m for metric units, ±0.004 in for
    /// imperial ones. A measure of how far a printed value may be off, not a
    /// claim about the part: never printed and never answered.
    pub fn for_unit(unit: LengthUnit) -> Self {
        match unit {
            LengthUnit::Millimetre | LengthUnit::Centimetre | LengthUnit::Metre => Self {
                linear_mm: 0.1,
                angular_deg: 0.5,
                standard: "ISO 2768-m".to_string(),
            },
            LengthUnit::Inch | LengthUnit::Foot => Self {
                // 0.004 in expressed in kernel mm.
                linear_mm: 0.004 * 25.4,
                angular_deg: 0.5,
                standard: String::new(),
            },
        }
    }
}

/// A reference from a sheet dimension / hole-table row to the GD&T sidecar
/// dimensional tolerance bound to its feature (campaign #55 Slice 4).
///
/// The join is by PID/face-set intersection at build time (the same face
/// scoping `attach_gdt_annotations` does): a `GdtSidecar`
/// `Annotation::Dimensional` authored on a bore face is attached to the sheet's
/// diameter callout and hole-table row for that bore, so "the toleranced
/// diameter of the bore pattern" is answerable with limits + provenance.
///
/// **Honesty (inherited from `DimensionalTolerance::limit_range`):** an
/// unresolved ISO 286 `Fit` class yields `limits: None` with `designation:
/// Some("H7")` — the numeric envelope is NOT fabricated; readback reports the
/// designation and refuses to invent limits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToleranceRef {
    /// Hex-encoded `PersistentId` of the toleranced feature (same encoding as
    /// `PlacedFcfBlock::feature_pid`), so a readback can re-resolve it live.
    #[serde(default)]
    pub feature_pid: Option<String>,
    /// Index of this tolerance within the feature's sidecar annotation list.
    pub annotation_index: usize,
    /// The authored bound kind. From a feature's size annotation:
    /// `"plus_minus"`, `"limits"` or `"fit"`. From a tolerance authored on
    /// the sheet dimension itself: `"symmetric"`, `"bilateral"`, `"limits"`,
    /// `"fit"`, `"basic"` or `"reference"`.
    pub kind: String,
    /// The nominal (basic) size in millimetres.
    pub nominal: f64,
    /// Resolved absolute `[lower, upper]` size limits in millimetres. `None`
    /// ONLY for an unresolved ISO 286 fit class — never a fabricated envelope.
    #[serde(default)]
    pub limits: Option<[f64; 2]>,
    /// Fit designation (e.g. `"H7"`, `"g6"`) when `kind == "fit"`; else `None`.
    #[serde(default)]
    pub designation: Option<String>,
}

/// Which orthographic projection method arranges a drawing's views.
///
/// * **Third angle** (ASME Y14.3; US): the view from above goes ABOVE the
///   front view, the view from the right to its RIGHT.
/// * **First angle** (ISO 5456-2 method E; India, Europe): the view from
///   above goes BELOW the front view, the view from the right to its LEFT.
///
/// The views themselves are identical; only their placement, the projection
/// symbol and the note differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionAngle {
    First,
    #[default]
    Third,
}

impl ProjectionAngle {
    /// The sheet note, e.g. `"FIRST-ANGLE PROJECTION."`.
    pub fn note(self) -> &'static str {
        match self {
            ProjectionAngle::First => "FIRST-ANGLE PROJECTION.",
            ProjectionAngle::Third => "THIRD-ANGLE PROJECTION.",
        }
    }
}

/// Why an owed SECTION A-A is not on the sheet ([`Drawing::section_refusal`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectionRefusal {
    /// The refusal as the kernel words it.
    pub message: String,
    /// The faces at the refusal: the face an occlusion ray could not be
    /// intersected with, or the faces the plane's cut could not be decided
    /// through. Empty when the refusal names none.
    pub faces: Vec<u32>,
}

/// A drawing document — a collection of [`ProjectedView`]s on a single
/// sheet.
// `remote = "Self"` makes the derived code inherent functions, so that the
// trait impls below can fold a sheet saved with one section into the list.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Drawing {
    pub id: DrawingId,
    pub name: String,
    /// The ISO size of the paper. Its width and height depend on
    /// `orientation` too: read them from [`Drawing::sheet`], never from here.
    pub sheet_size: SheetSize,
    /// Which way up the paper is drawn. `#[serde(default)]` reads every sheet
    /// from before the choice existed as landscape, which they all were.
    #[serde(default)]
    pub orientation: SheetOrientation,
    pub views: Vec<ProjectedView>,
    /// First- or third-angle arrangement of the orthographic views, with the
    /// matching projection symbol and note. `#[serde(default)]` reads older
    /// sheets (all laid out third-angle) as third-angle.
    #[serde(default)]
    pub projection: ProjectionAngle,
    /// User-editable title-block metadata. Defaulted on creation;
    /// patched via `PATCH /api/drawings/{id}/title-block`.
    #[serde(default)]
    pub title_block: TitleBlock,
    /// The full "ALL DIMENSIONS IN … UNLESS OTHERWISE STATED" note rendered in
    /// the notes strip. Set at build time from the model's `document_unit`;
    /// `#[serde(default)]` keeps older serialized drawings (pre-units) parsing
    /// and defaults to the millimetre phrasing.
    #[serde(default = "Drawing::default_unit_note")]
    pub unit_note: String,
    /// Pre-computed hole table for drawings of bored parts.
    ///
    /// Populated by `standard_drawing_auto` when the part has cylindrical bores.
    /// Empty for parts without any bore features. `serde(default)` keeps pre-Task-7
    /// serialised drawings loading cleanly (they simply have no hole table).
    #[serde(default)]
    pub hole_sites: Vec<super::hole_table::HoleSite>,
    /// View index (into `views`) of the TOP (axial) view — the view whose
    /// camera looks along the bore axis, so hole circles project as true circles
    /// and tag callouts land at the bore centres. `None` when there is no bored
    /// part or no suitable axial view.
    #[serde(default)]
    pub axial_view_idx: Option<usize>,
    /// GD&T datum feature symbols placed on this sheet (Task 6).
    ///
    /// Populated at drawing build time by iterating the GDT sidecar/DRF for
    /// the drawn solid and converting each datum designation into a sheet-space
    /// `PlacedDatumSymbol`.  The renderer reads these items directly; it does
    /// not re-consult the sidecar.  Dangling targets (PID resolves to nothing
    /// at build time) are SKIPPED — they never appear in this list.
    /// `serde(default)` keeps older serialised drawings (pre-Task-6) parsing.
    #[serde(default)]
    pub datum_symbols: Vec<PlacedDatumSymbol>,
    /// GD&T Feature Control Frame blocks placed on this sheet (Task 6).
    ///
    /// Same build-time-only contract as `datum_symbols`: the sidecar is read
    /// once at build time, items are placed via the collision ladders, and the
    /// renderer inks exactly what is here.  Dangling annotation targets are
    /// SKIPPED (no live feature → no sheet ink).
    #[serde(default)]
    pub fcf_blocks: Vec<PlacedFcfBlock>,
    /// The sheet's SECTION views, in letter order: each with its letter, the
    /// world plane it was cut on and its cutting line on the view it is
    /// marked on.
    #[serde(default)]
    pub sections: Vec<SheetSection>,
    /// A sheet saved while a drawing held one section, always lettered A, kept
    /// its plane under `section`. Read, never written ([`Drawing::fold_single_section`]).
    #[serde(default, skip_serializing, rename = "section")]
    single_section: Option<SectionSemantics>,
    /// The cutting line of that one section. Read, never written.
    #[serde(default, skip_serializing, rename = "cutting_plane_line")]
    single_cutting_line: Option<super::dimensioning::CuttingPlaneLine>,
    /// The automatic SECTION A-A the sheet should carry (the part has
    /// internal features) but could not draw: the plane cut through the part
    /// failed ([`super::projection::ProjectionError::SectionCut`]) or what
    /// stands in front of an edge beyond the cut could not be decided
    /// ([`super::projection::ProjectionError::OcclusionUndecided`]).
    /// The sheet says so -- and its certificate reports the section omitted --
    /// rather than dropping the view without a word. `None` when the section
    /// drew or was never owed. `#[serde(default)]` keeps older drawings
    /// parsing.
    #[serde(default)]
    pub section_refusal: Option<SectionRefusal>,
    /// The sheet's DETAIL views, each with its circle on its parent view.
    /// `#[serde(default)]` keeps older serialized drawings parsing.
    #[serde(default)]
    pub details: Vec<DetailSemantics>,
    /// Arrows naming the views seen square to a slanted face.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub view_arrows: Vec<ViewArrow>,
    /// The views an agent or a person chose, by view id: what each shows, as
    /// recorded ([`super::authored_view`]). One whose view is not on the sheet
    /// lost its face; the certificate reports it dangling.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub authored_views: std::collections::BTreeMap<Uuid, super::authored_view::AuthoredView>,
    /// Notes written on the sheet, in their order ([`super::sheet_notes`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sheet_notes: Vec<super::sheet_notes::SheetNote>,
    /// What the sheet's locations are measured from, when somebody chose it
    /// ([`super::location_scheme`]); absent on a sheet measured from the corner
    /// of the part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_scheme: Option<super::location_scheme::SheetScheme>,
    /// Letters of views taken off the sheet: never given to another view.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retired_letters: Vec<String>,
    /// The document length unit this sheet was built in (campaign #55 Slice 1).
    /// The prose `unit_note` remains the render source; this enum is the
    /// readback source (the note strings do not parse cleanly). Defaults to
    /// millimetres for pre-#55 sheets.
    #[serde(default)]
    pub document_unit: LengthUnit,
    /// Round-part drafting callouts (outside diameter, coaxial bores, bolt
    /// circles) when the part is round; `None` otherwise. Bores these callouts
    /// state are inked by them instead of hole-table rows and tags, and the
    /// certificate re-measures each bolt circle. `serde(default)` keeps older
    /// sheets parsing.
    #[serde(default)]
    pub round_part: Option<super::round_part::RoundPartCallouts>,
    /// Hole stacks (through / blind / counterbored / countersunk) and the
    /// linear / rectangular patterns among them, recognised from the solid's
    /// geometry; `None` when the part has none. A pattern is inked as one
    /// callout located by pitch instead of hole-table rows; a single stack's
    /// row states the whole stack. The certificate re-measures every stack
    /// and pattern. `serde(default)` keeps older sheets parsing.
    #[serde(default)]
    pub hole_features: Option<super::hole_features::HoleFeatures>,
    /// What was authored on this sheet's dimensions -- tolerance, text before
    /// and after the value, a move, a suppression -- by dimension key
    /// ([`super::dimensioning::Dimension2d::key`]). The dimensions themselves
    /// stay derived from the model; these are applied to them whenever the
    /// sheet is laid out, so they survive every rebuild. Each entry is a
    /// recorded `drawing.dimension.update` event. `serde(default)` keeps
    /// older sheets parsing.
    #[serde(default)]
    pub dimension_edits: super::dimension_edit::DimensionEdits,
    /// Feature control frames a layout verb put by hand, by
    /// [`PlacedFcfBlock::placement_key`]: the layout puts each exactly there
    /// instead of searching. Each is part of a recorded
    /// `drawing.layout.update` event. `serde(default)` keeps older sheets
    /// parsing.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub gdt_placements: std::collections::BTreeMap<String, GdtPlacement>,
    /// Dimensions an agent or a person ADDED to the sheet, by key
    /// ([`super::added_dimension`]): what each measures, by the persistent
    /// ids of its faces -- never a coordinate or a value. Re-measured onto
    /// their views whenever the sheet is rebuilt; one whose face is gone is
    /// reported dangling by the certificate. Each is part of a recorded
    /// `drawing.layout.update` event. `serde(default)` keeps older sheets
    /// parsing.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub added_dimensions: super::added_dimension::AddedDimensions,
    /// The rigid move the part was drawn under, when it was not drawn where
    /// the model holds it: an assembly placement undone and/or the part
    /// squared to its natural frame ([`super::part_frame`]). Every view,
    /// dimension, hole position and cutting plane on the sheet is in this
    /// frame, so the certificate re-measures the live model moved by it.
    /// `None` when the part was drawn as modelled. `serde(default)` keeps
    /// older sheets parsing.
    #[serde(default)]
    pub drawn_frame: Option<super::part_frame::DrawnFrame>,
    /// The ordinates of a freeform outline (an aerofoil section, a cam): the
    /// upper and lower surface measured from the solid at standard stations
    /// along the chord, with the chord, the maximum thickness and the
    /// trailing-edge thickness. `None` for parts without such an outline. The
    /// certificate re-measures every ordinate. `serde(default)` keeps older
    /// sheets parsing.
    #[serde(default)]
    pub profile_table: Option<super::profile_table::ProfileTable>,
    /// Render-time facts (mass, certificate stamp) -- set on a transient copy
    /// right before rendering, never persisted.
    #[serde(skip)]
    pub render_facts: RenderFacts,
}

/// A view's stable identity: derived from its drawing and its name, so the
/// same view of a re-derived sheet gets the same id. A sheet rebuilt from its
/// history (restart, undo, a dimension edit) can then replay "remove view X"
/// -- random ids changed on every derivation and the removal could never be
/// matched.
pub fn stable_view_id(drawing: Uuid, view_name: &str) -> Uuid {
    Uuid::new_v5(&drawing, view_name.as_bytes())
}

impl Serialize for Drawing {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Drawing::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for Drawing {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut drawing = Drawing::deserialize(deserializer)?;
        drawing.fold_single_section();
        Ok(drawing)
    }
}

impl Drawing {
    /// Move the one section of an older saved sheet into [`Self::sections`],
    /// as SECTION A-A.
    fn fold_single_section(&mut self) {
        let line = self.single_cutting_line.take();
        if let Some(plane) = self.single_section.take() {
            self.sections.insert(
                0,
                SheetSection {
                    letter: "A".to_string(),
                    plane,
                    steps: None,
                    line,
                },
            );
        }
    }

    /// The letter of the section, detail or arrow view at `index`.
    fn letter_of_view(&self, index: usize) -> Option<String> {
        self.section_in_view(index)
            .map(|s| &s.letter)
            .or_else(|| {
                let d = self.details.iter().find(|d| d.detail_view_idx == index);
                d.map(|d| &d.letter)
            })
            .or_else(|| {
                let a = self.view_arrows.iter().find(|a| a.view_idx == index);
                a.map(|a| &a.letter)
            })
            .cloned()
    }

    /// The section drawn in view `index`, when that view is one.
    pub fn section_in_view(&self, index: usize) -> Option<&SheetSection> {
        self.sections
            .iter()
            .find(|s| s.plane.section_view_idx == index)
    }

    fn default_unit_note() -> String {
        "ALL DIMENSIONS IN MILLIMETRES UNLESS OTHERWISE STATED.".to_string()
    }

    /// An empty drawing on `sheet`: a [`Sheet`], or a bare [`SheetSize`]
    /// (laid landscape).
    pub fn new(name: impl Into<String>, sheet: impl Into<Sheet>) -> Self {
        let sheet: Sheet = sheet.into();
        Self {
            id: DrawingId::new(),
            name: name.into(),
            sheet_size: sheet.size,
            orientation: sheet.orientation,
            views: Vec::new(),
            projection: ProjectionAngle::default(),
            title_block: TitleBlock::default(),
            unit_note: Self::default_unit_note(),
            hole_sites: Vec::new(),
            axial_view_idx: None,
            datum_symbols: Vec::new(),
            fcf_blocks: Vec::new(),
            sections: Vec::new(),
            single_section: None,
            single_cutting_line: None,
            section_refusal: None,
            details: Vec::new(),
            view_arrows: Vec::new(),
            authored_views: std::collections::BTreeMap::new(),
            sheet_notes: Vec::new(),
            location_scheme: None,
            retired_letters: Vec::new(),
            document_unit: LengthUnit::default(),
            round_part: None,
            hole_features: None,
            dimension_edits: super::dimension_edit::DimensionEdits::new(),
            gdt_placements: std::collections::BTreeMap::new(),
            added_dimensions: super::added_dimension::AddedDimensions::new(),
            drawn_frame: None,
            profile_table: None,
            render_facts: RenderFacts::default(),
        }
    }

    /// The sheet as drawn: its size laid in its orientation. The one source
    /// of the paper's width and height.
    pub fn sheet(&self) -> Sheet {
        Sheet::new(self.sheet_size, self.orientation)
    }

    /// Give every view its [`stable_view_id`] (derived from this drawing's
    /// id and the view's name). Called wherever a sheet is derived from a
    /// part -- live and on replay -- so recorded view ids stay valid.
    pub fn stabilize_view_ids(&mut self) {
        let did = self.id.0;
        for v in &mut self.views {
            v.id = ProjectedViewId(stable_view_id(did, &v.name));
            v.canonicalize();
        }
    }

    /// Push a view into the drawing and return its assigned id.
    pub fn add_view(&mut self, view: ProjectedView) -> ProjectedViewId {
        let id = view.id;
        self.views.push(view);
        id
    }

    /// Look up a view by id.
    pub fn view(&self, id: ProjectedViewId) -> Option<&ProjectedView> {
        self.views.iter().find(|v| v.id == id)
    }

    /// Remove a view by id; returns true if anything was removed.
    ///
    /// Everything the sheet holds BY VIEW INDEX follows: the axial view, the
    /// cutting-plane line, the section, the profile table, and every datum
    /// symbol and feature control frame keep pointing at the view they were
    /// drawn in (indices past the removed view shift down by one). What
    /// belonged to the removed view itself goes with it: its GD&T ink (no
    /// view left to draw it in), the axial / section / profile-table role.
    /// Removing RIGHT from a flange sheet used to leave SECTION A-A's index
    /// pointing past the end of the views.
    pub fn remove_view(&mut self, id: ProjectedViewId) -> bool {
        let Some(gone) = self.views.iter().position(|v| v.id == id) else {
            return false;
        };
        if let Some(letter) = self.letter_of_view(gone) {
            self.retired_letters.push(letter);
        }
        self.authored_views.remove(&id.0);
        self.views.remove(gone);
        // The index a view now has, or `None` for the removed one.
        let follow = |i: usize| -> Option<usize> {
            match i.cmp(&gone) {
                std::cmp::Ordering::Less => Some(i),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some(i - 1),
            }
        };
        self.axial_view_idx = self.axial_view_idx.and_then(follow);
        // A section goes with its view, and its cutting line with it: "A" and
        // two arrows mean nothing without SECTION A-A. A section whose marked
        // view goes stays, unmarked.
        self.sections
            .retain_mut(|s| match follow(s.plane.section_view_idx) {
                Some(i) => {
                    s.plane.section_view_idx = i;
                    s.line = s.line.take().and_then(|mut line| {
                        line.ax_view_idx = follow(line.ax_view_idx)?;
                        Some(line)
                    });
                    true
                }
                None => false,
            });
        if let Some(t) = self.profile_table.as_mut() {
            t.owner_view = t.owner_view.and_then(follow);
        }
        self.view_arrows
            .retain_mut(|a| match (follow(a.on_view_idx), follow(a.view_idx)) {
                (Some(on), Some(v)) => {
                    a.on_view_idx = on;
                    a.view_idx = v;
                    true
                }
                _ => false,
            });
        // A detail goes with either of its views: its circle means nothing
        // without the enlarged view, nor the enlarged view without its circle.
        self.details.retain_mut(
            |d| match (follow(d.parent_view_idx), follow(d.detail_view_idx)) {
                (Some(p), Some(v)) => {
                    d.parent_view_idx = p;
                    d.detail_view_idx = v;
                    true
                }
                _ => false,
            },
        );
        self.datum_symbols
            .retain_mut(|s| match follow(s.owner_view) {
                Some(i) => {
                    s.owner_view = i;
                    true
                }
                None => false,
            });
        self.fcf_blocks.retain_mut(|f| match follow(f.owner_view) {
            Some(i) => {
                f.owner_view = i;
                true
            }
            None => false,
        });
        true
    }

    /// What view `index` holds besides its own geometry and dimensions -- the
    /// roles and ink that make it more than a picture: the axial view the
    /// hole table reads, the cutting plane, the section, the profile table's
    /// view, datum symbols and feature control frames. Empty for a view whose
    /// removal loses only the view itself.
    pub fn view_roles(&self, index: usize) -> Vec<String> {
        let mut roles = Vec::new();
        if self.axial_view_idx == Some(index) {
            roles.push("the axial view the hole table and tags are read in".to_string());
        }
        for s in &self.sections {
            if s.line.as_ref().is_some_and(|l| l.ax_view_idx == index) {
                roles.push(format!("the cutting-plane line of {}", s.name()));
            }
            if s.plane.section_view_idx == index {
                roles.push(s.name());
            }
        }
        for a in &self.view_arrows {
            if a.on_view_idx == index {
                roles.push(format!("the arrow of VIEW {}", a.letter));
            }
            if a.view_idx == index {
                roles.push(format!("VIEW {}", a.letter));
            }
        }
        for d in &self.details {
            if d.parent_view_idx == index {
                roles.push(format!("the circle of DETAIL {}", d.letter));
            }
            if d.detail_view_idx == index {
                roles.push(format!("DETAIL {}", d.letter));
            }
        }
        if self
            .profile_table
            .as_ref()
            .is_some_and(|t| t.owner_view == Some(index))
        {
            roles.push("the view the profile table is read against".to_string());
        }
        let datums: Vec<&str> = self
            .datum_symbols
            .iter()
            .filter(|s| s.owner_view == index)
            .map(|s| s.label.as_str())
            .collect();
        if !datums.is_empty() {
            roles.push(format!("datum symbol(s) {}", datums.join(", ")));
        }
        let frames: Vec<String> = self
            .fcf_blocks
            .iter()
            .filter(|f| f.owner_view == index)
            .map(|f| f.full_text().trim().to_string())
            .collect();
        if !frames.is_empty() {
            roles.push(format!("feature control frame(s) {}", frames.join("; ")));
        }
        roles
    }

    /// Apply an engineer's edit to one view: hidden lines on/off, a new name,
    /// a new scale, a new place on the sheet. All-or-nothing: an invalid
    /// field refuses the whole edit and leaves the sheet as it was.
    ///
    /// A `position_mm` is a DRAG, resolved as established CAD does
    /// (`layout::resolve_view_drag`): a view projected from FRONT that is on
    /// its projection line stays on it (the off-axis part of the drag is
    /// ignored, and it may not cross to FRONT's other side); FRONT carries
    /// the views on its lines by the same amount. Every moved view must then
    /// sit clear of every other view, the title block and the frame, its
    /// dimensions included -- the rule `verify_drawing` certifies -- or the
    /// whole move is refused. Returns where every moved view went (the
    /// dragged view first); empty when nothing moved. Record those: replay
    /// applies them with [`Self::apply_view_edit`].
    ///
    /// Without a `position_mm` the edit is applied as given.
    pub fn edit_view(
        &mut self,
        id: ProjectedViewId,
        edit: &ViewEdit,
    ) -> Result<Vec<ViewMove>, ViewEditError> {
        let Some(requested) = edit.position_mm else {
            self.edit_view_verbatim(id, edit)?;
            return Ok(Vec::new());
        };
        if !requested.iter().all(|c| c.is_finite()) {
            return Err(ViewEditError::BadPosition);
        }
        let mut probe = self.clone();
        probe.apply_display_fields(id, edit)?;
        let index = probe
            .views
            .iter()
            .position(|v| v.id == id)
            .ok_or(ViewEditError::NoSuchView(id.0))?;
        let moves = super::layout::resolve_view_drag(&probe, index, requested)?;
        probe.apply_moves_checked(&moves)?;
        *self = probe;
        Ok(moves)
    }

    /// Apply an edit whose placement is already resolved -- a recorded one,
    /// or a rescale the server placed with `layout::rescaled_view_position`.
    /// With `moves` (a drag recorded from [`Self::edit_view`]) the display
    /// fields apply and every view goes exactly where the move put it,
    /// checked as a live drag is: a move that no longer fits (the part grew)
    /// is refused whole and the sheet stays as it was. Without `moves` the
    /// edit applies as given: that is how every edit recorded before drags
    /// were resolved replays, unchanged.
    pub fn apply_view_edit(
        &mut self,
        id: ProjectedViewId,
        edit: &ViewEdit,
        moves: Option<&[ViewMove]>,
    ) -> Result<(), ViewEditError> {
        let Some(moves) = moves else {
            return self.edit_view_verbatim(id, edit);
        };
        if !moves.iter().any(|m| m.view_id == id.0) {
            return Err(ViewEditError::MoveMissesView(id.0));
        }
        let mut probe = self.clone();
        probe.apply_display_fields(id, edit)?;
        probe.apply_moves_checked(moves)?;
        *self = probe;
        Ok(())
    }

    /// The non-placement fields of `edit` (hidden lines, name, scale), if it
    /// names any.
    fn apply_display_fields(
        &mut self,
        id: ProjectedViewId,
        edit: &ViewEdit,
    ) -> Result<(), ViewEditError> {
        let display = ViewEdit {
            position_mm: None,
            ..edit.clone()
        };
        if display == ViewEdit::default() {
            if self.views.iter().any(|v| v.id == id) {
                return Ok(());
            }
            return Err(ViewEditError::NoSuchView(id.0));
        }
        self.edit_view_verbatim(id, &display)
    }

    /// Put each moved view where `moves` says, then refuse unless every moved
    /// view (with its dimensions) is inside the frame and clear of the title
    /// block and of every view that did not move. Views moved together keep
    /// their spacing (FRONT carries its views rigidly), so they are not
    /// checked against each other. Leaves `self` partly moved on refusal:
    /// callers apply it to a probe.
    fn apply_moves_checked(&mut self, moves: &[ViewMove]) -> Result<(), ViewEditError> {
        let mut moved: Vec<usize> = Vec::with_capacity(moves.len());
        for m in moves {
            if !m.position_mm.iter().all(|c| c.is_finite()) {
                return Err(ViewEditError::BadPosition);
            }
            let i = self
                .views
                .iter()
                .position(|v| v.id.0 == m.view_id)
                .ok_or(ViewEditError::NoSuchView(m.view_id))?;
            if moved.contains(&i) {
                return Err(ViewEditError::RepeatedView(m.view_id));
            }
            moved.push(i);
            self.views[i].position_mm = m.position_mm;
        }
        super::layout::check_moved_views(self, &moved)
    }

    /// The edit applied exactly as given, placement included (only finite
    /// numbers are checked) -- the behaviour of every edit recorded before
    /// drags were resolved.
    fn edit_view_verbatim(
        &mut self,
        id: ProjectedViewId,
        edit: &ViewEdit,
    ) -> Result<(), ViewEditError> {
        if edit.show_hidden.is_none()
            && edit.name.is_none()
            && edit.scale.is_none()
            && edit.position_mm.is_none()
        {
            return Err(ViewEditError::Empty);
        }
        let name = match &edit.name {
            Some(n) => {
                let n = n.trim();
                if n.is_empty() || n.chars().count() > VIEW_NAME_MAX_CHARS {
                    return Err(ViewEditError::BadName(n.to_string()));
                }
                if self
                    .views
                    .iter()
                    .any(|v| v.id != id && v.name.eq_ignore_ascii_case(n))
                {
                    return Err(ViewEditError::NameTaken(n.to_string()));
                }
                Some(n.to_string())
            }
            None => None,
        };
        if let Some(s) = edit.scale {
            if !s.is_finite() || !(VIEW_SCALE_MIN..=VIEW_SCALE_MAX).contains(&s) {
                return Err(ViewEditError::BadScale(s));
            }
        }
        if let Some(p) = edit.position_mm {
            if !p.iter().all(|c| c.is_finite()) {
                return Err(ViewEditError::BadPosition);
            }
        }
        let view = self
            .views
            .iter_mut()
            .find(|v| v.id == id)
            .ok_or(ViewEditError::NoSuchView(id.0))?;
        if let Some(h) = edit.show_hidden {
            view.show_hidden = h;
        }
        if let Some(n) = name {
            view.name = n;
        }
        if let Some(s) = edit.scale {
            view.scale = s;
        }
        if let Some(p) = edit.position_mm {
            view.position_mm = p;
        }
        Ok(())
    }

    /// The general tolerance stated on this sheet, with its text. `None`
    /// while nobody has stated one.
    pub fn stated_tolerance(&self) -> Option<(GeneralTolerance, String)> {
        GeneralTolerance::parse(&self.title_block.general_tolerance).ok()
    }

    /// The band an untoleranced value is CHECKED against: the stated general
    /// tolerance, else [`GeneralTolerance::for_unit`]. Never printed: what the
    /// sheet claims is [`Self::stated_tolerance`].
    pub(crate) fn checking_band(&self) -> GeneralTolerance {
        self.stated_tolerance()
            .map(|(t, _)| t)
            .unwrap_or_else(|| GeneralTolerance::for_unit(self.document_unit))
    }

    /// The general-tolerance line of the notes strip.
    pub fn tolerance_note(&self) -> String {
        match self.stated_tolerance() {
            Some((_, text)) => format!("GENERAL TOLERANCES: {text}."),
            None => "GENERAL TOLERANCES: TO BE CONFIRMED.".to_string(),
        }
    }

    /// Populate [`Self::unit_note`] from a
    /// [`crate::units::LengthUnit`]. Called at drawing-build time so the notes
    /// are stored on the [`Drawing`] and `render_drawing_svg` stays a pure
    /// `&Drawing → String` function (no extra parameters).
    ///
    /// Unit-name spelling follows engineering convention:
    /// MILLIMETRES / CENTIMETRES / METRES / INCHES / FEET.
    pub fn set_unit_notes(&mut self, unit: crate::units::LengthUnit) {
        // Structured readback sources (campaign #55 Slice 1) kept in lock-step
        // with the prose notes below.
        self.document_unit = unit;
        let unit_name = match unit {
            LengthUnit::Millimetre => "MILLIMETRES",
            LengthUnit::Centimetre => "CENTIMETRES",
            LengthUnit::Metre => "METRES",
            LengthUnit::Inch => "INCHES",
            LengthUnit::Foot => "FEET",
        };
        self.unit_note = format!("ALL DIMENSIONS IN {unit_name} UNLESS OTHERWISE STATED.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh drawing carries the campaign #55 structured readback sources with
    /// sensible defaults.
    #[test]
    fn new_drawing_has_slice1_defaults() {
        let d = Drawing::new("t", SheetSize::A3);
        assert!(d.sections.is_empty());
        assert_eq!(d.document_unit, LengthUnit::Millimetre);
        assert!(d.stated_tolerance().is_none(), "nobody has stated one");
    }

    /// A sheet serialized before orientation existed has no `orientation`
    /// key and reads as the landscape sheet it was drawn on; a portrait sheet
    /// round-trips as portrait, and its paper is the size turned.
    ///
    /// Mutation: default the field to portrait -> the legacy sheet reads
    /// 297 x 420 -> RED; ignore the orientation in `Sheet::dims` -> the
    /// portrait A4 reads 297 x 210 -> RED.
    #[test]
    fn a_sheet_from_before_orientation_reads_landscape() {
        let legacy = r#"{
            "id": "00000000-0000-0000-0000-000000000000",
            "name": "legacy",
            "sheet_size": "A3",
            "views": []
        }"#;
        let d: Drawing = serde_json::from_str(legacy).expect("legacy sheet parses");
        assert_eq!(d.orientation, SheetOrientation::Landscape);
        assert_eq!(d.sheet().dims(), (420.0, 297.0));

        let mut p = Drawing::new("tall", SheetSize::A4.portrait());
        assert_eq!(p.sheet().dims(), (210.0, 297.0));
        assert_eq!(p.sheet().label(), "A4", "the SIZE cell keeps the ISO name");
        let json = serde_json::to_value(&p).expect("serialize");
        assert_eq!(json["orientation"], "portrait");
        assert_eq!(json["sheet_size"], "A4");
        let back: Drawing = serde_json::from_value(json).expect("round trip");
        assert_eq!(back.sheet(), SheetSize::A4.portrait());

        // A custom sheet keeps its dimensions; its orientation is theirs.
        p.sheet_size = SheetSize::Custom {
            width: 300.0,
            height: 500.0,
        };
        p.orientation = SheetOrientation::Landscape;
        assert_eq!(p.sheet().dims(), (300.0, 500.0));
        assert!(p.sheet().is_portrait());
    }

    /// A sheet saved while a drawing held one section reads as a list of one,
    /// lettered A, with its cutting line; saving it again writes the list alone,
    /// and reading that back does not double it.
    ///
    /// Mutation: skip `fold_single_section` on load -> the section is lost -> RED.
    #[test]
    fn a_sheet_saved_with_one_section_reads_as_a_list_of_one() {
        let saved = r#"{
            "id": "00000000-0000-0000-0000-000000000000",
            "name": "saved",
            "sheet_size": "A3",
            "views": [],
            "cutting_plane_line": {
                "ax_view_idx": 1, "p0": [0.0, -5.0], "p1": [0.0, 45.0], "arrow_dir": [-1.0, 0.0]
            },
            "section": { "origin": [1.0, 2.0, 3.0], "normal": [1.0, 0.0, 0.0], "section_view_idx": 4 }
        }"#;
        let read: Drawing = serde_json::from_str(saved).expect("a saved sheet parses");
        let json = serde_json::to_value(&read).expect("serialize");
        assert!(json.get("section").is_none() && json.get("cutting_plane_line").is_none());
        let again: Drawing = serde_json::from_value(json).expect("round trip");
        for d in [&read, &again] {
            assert_eq!(d.sections.len(), 1);
            let s = &d.sections[0];
            assert_eq!(s.name(), "SECTION A-A");
            assert_eq!(s.plane.origin, [1.0, 2.0, 3.0]);
            assert_eq!(s.plane.section_view_idx, 4);
            let line = s.line.as_ref().expect("its cutting line");
            assert_eq!((line.ax_view_idx, line.p1), (1, [0.0, 45.0]));
        }
    }

    /// Two sections: removing a view before both moves both, and removing one
    /// section's view takes that section and its line, not the other.
    ///
    /// Mutation: follow only the first section -> B points past the views -> RED.
    #[test]
    fn removing_a_view_keeps_every_section_on_its_own_view() {
        let view = |name: &str| -> ProjectedView {
            serde_json::from_value(serde_json::json!({
                "id": Uuid::new_v4(),
                "name": name,
                "projection": { "kind": "top" },
                "source": { "kind": "part", "part_id": Uuid::nil(), "solid_id": 0 },
                "position_mm": [0.0, 0.0],
                "scale": 1.0,
                "polylines": [],
                "extent": { "min_x": 0.0, "min_y": 0.0, "max_x": 1.0, "max_y": 1.0 },
                "dimensions": []
            }))
            .expect("view")
        };
        let mut d = Drawing::new("two", SheetSize::A2);
        let ids: Vec<_> = ["RIGHT", "TOP", "SECTION A-A", "SECTION B-B"]
            .into_iter()
            .map(|n| d.add_view(view(n)))
            .collect();
        for (letter, vi) in [("A", 2), ("B", 3)] {
            d.sections.push(SheetSection {
                letter: letter.to_string(),
                plane: SectionSemantics {
                    origin: [0.0; 3],
                    normal: [1.0, 0.0, 0.0],
                    section_view_idx: vi,
                },
                steps: None,
                line: Some(super::super::dimensioning::CuttingPlaneLine {
                    ax_view_idx: 1,
                    p0: [0.0, 0.0],
                    p1: [0.0, 9.0],
                    corners: Vec::new(),
                    arrow_dir: [1.0, 0.0],
                }),
            });
        }
        assert!(d.remove_view(ids[0]));
        for s in &d.sections {
            assert_eq!(d.views[s.plane.section_view_idx].name, s.name());
            assert_eq!(s.line.as_ref().map(|l| l.ax_view_idx), Some(0));
        }
        assert_eq!(
            d.view_roles(0),
            [
                "the cutting-plane line of SECTION A-A",
                "the cutting-plane line of SECTION B-B"
            ]
        );
        assert!(d.remove_view(ids[2]));
        assert_eq!(d.sections.len(), 1);
        assert_eq!(d.sections[0].letter, "B");
        assert_eq!(
            d.views[d.sections[0].plane.section_view_idx].name,
            "SECTION B-B"
        );
    }

    /// ADDITIVE SERDE GATE (campaign #55 Slice 1): a pre-#55 serialized drawing
    /// — a wire payload with NONE of the new keys (`section`, `document_unit`,
    /// `general_tolerance` on the title block; `hatch_polylines` on the view; `pid`
    /// / `datum` on the dimension) — must still deserialize, with every new
    /// field defaulted. Old sheets must keep loading. The payload is hand-written
    /// to exactly the pre-#55 shape rather than round-tripped, so it genuinely
    /// exercises the missing-key path.
    #[test]
    fn pre_55_drawing_deserializes_with_defaults() {
        let legacy_json = r#"{
            "id": "00000000-0000-0000-0000-000000000000",
            "name": "legacy",
            "sheet_size": "A3",
            "views": [{
                "id": "00000000-0000-0000-0000-000000000001",
                "name": "FRONT",
                "projection": { "kind": "front" },
                "source": { "kind": "part", "part_id": "00000000-0000-0000-0000-000000000002", "solid_id": 0 },
                "position_mm": [10.0, 10.0],
                "scale": 1.0,
                "polylines": [{ "points": [[0.0, 0.0], [1.0, 1.0]] }],
                "extent": { "min_x": 0.0, "min_y": 0.0, "max_x": 1.0, "max_y": 1.0 },
                "dimensions": [{
                    "id": "d0", "kind": "length", "value": 40.0, "unit": "mm",
                    "label": "40.00", "a": [0.0, 0.0], "b": [40.0, 0.0], "entities": [3]
                }]
            }]
        }"#;

        let back: Drawing =
            serde_json::from_str(legacy_json).expect("pre-#55 drawing must deserialize");
        assert!(back.sections.is_empty(), "no section by default");
        assert_eq!(
            back.document_unit,
            LengthUnit::Millimetre,
            "document_unit defaults to mm"
        );
        assert!(
            back.stated_tolerance().is_none(),
            "an older sheet's ISO 2768-m was printed by the program, stated by nobody"
        );
        assert_eq!(back.views.len(), 1);
        assert!(
            back.views[0].hatch_polylines.is_empty(),
            "hatch_polylines defaults to empty"
        );
        assert!(
            back.views[0].polyline_sources.is_empty(),
            "polyline_sources defaults to empty"
        );
        assert_eq!(back.views[0].dimensions.len(), 1);
        assert!(
            back.views[0].dimensions[0].pid.is_none(),
            "dimension pid defaults to None"
        );
        assert!(
            back.views[0].dimensions[0].datum.is_none(),
            "dimension datum defaults to None"
        );
    }
}

//! Drawing module — 2D orthographic / isometric projections of solids.
//!
//! The drawing subsystem is the kernel-side foundation for 2D engineering
//! drawings: orthographic views (Front / Top / Right / Bottom / Left),
//! isometric views, and the sheet+layout types that group several
//! [`ProjectedView`]s onto a single [`Drawing`].
//!
//! Pipeline:
//! 1. Caller asks for a [`ProjectedView`] of a [`Solid`](crate::primitives::solid::Solid)
//!    using one of the [`ProjectionType`] variants.
//! 2. [`project_solid_edges`] walks every face → loop → edge of the
//!    solid's outer shell, samples each underlying 3D curve, and feeds
//!    the points through the projection matrix to produce a
//!    [`Polyline2d`] per edge.
//! 3. The resulting [`ProjectedView`] is positioned on a [`Drawing`]
//!    sheet at a 2D sheet-coordinate origin (millimetres).
//!
//! Sample density is driven by the existing
//! [`tessellation::TessellationParams`](crate::tessellation::TessellationParams)
//! so the visual fidelity of a drawing matches the viewport tessellation
//! quality the caller already configured.
//!
//! SVG rendering lives in [`svg`]; REST and frontend integration lives
//! in `api-server` and `roshera-app` respectively.

pub mod added_dimension;
pub mod arcs;
pub mod authored_view;
pub mod centerlines;
pub mod completeness;
pub mod composition;
pub mod cone_angles;
pub mod detail_view;
pub mod dimension_edit;
pub mod dimensioning;
pub mod dxf;
mod fonts;
pub mod hands;
pub mod hole_features;
pub mod hole_table;
pub mod layout;
pub mod lettering;
// Reason: connected to the sheet and the tools in the next step (the recorded
// scheme); until then only its tests call it.
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
pub(crate) mod location_scheme;
pub mod natural_frame;
pub mod ordinate;
pub mod part_frame;
pub mod pdf;
pub mod profile_table;
pub mod projection;
pub mod query;
pub mod raster;
pub mod round_part;
pub mod section_comprehension;
pub mod section_steps;
pub mod section_view;
pub mod sheet_certificate;
pub mod sheet_notes;
pub mod slants;
pub mod spaces;
pub mod station_graph;
pub mod svg;
pub mod tapped_holes;
pub mod thread_marks;
pub mod title_block;
pub mod types;
pub mod verify;
pub mod visibility;

pub use added_dimension::{
    materialize_added_dimensions, plan_add, plan_add_group, plan_count, plan_delete, plan_reattach,
    plan_restore, plan_restyle, suppressed_dimensions, AddedDimension, AddedSpec, Along,
    CalloutKind, CountMode, DimensionPlan, DimensionRefusal, DimensionRequest, Feature,
    FeaturePick, GroupStyle, ReattachRequest, RestyleRequest, Side, SuppressedDimension,
};
pub use centerlines::{centerlines, Centerline};
pub use completeness::{dimension_omissions, DimensionOmission, OmissionReason};
pub use composition::{
    composition, composition_delta, issue_kinds, Composition, CompositionDelta, CompositionScore,
    Issue, IssueSource, LayoutSummary, SCORE_DEFINITIONS,
};
pub use dimension_edit::{
    dimension_ink, DimInk, DimStack, DimStyle, DimTolerance, DimensionEdit, DimensionEditError,
    DimensionEdits, Waiver,
};
pub use dimensioning::{
    added_view, auto_dimensions, candidate_dimensions, largest_scale_on_sheet, section_slot_rule,
    set_projection, standard_drawing, standard_drawing_auto, standard_drawing_auto_with_options,
    standard_drawing_auto_with_projection, standard_drawing_hlr,
    standard_drawing_hlr_with_projection, standard_drawing_on_sheet, visible_dimensions,
    CuttingPlaneLine, Dimension2d, SectionSlotRule,
};
pub use dxf::{render_drawing_dxf, DxfRenderError};
pub use hands::{
    assess, certificate_gate, judge_caption, sheet_delta, Act, ActMove, Assessed, HandsRefusal,
    LayoutEdit, LeaderSide, LeaderTarget, Plan, SheetDelta, SpaceChange, Subject,
    LAYOUT_UPDATE_EVENT,
};
pub use hole_table::{build_hole_table, tag_letter, HoleSite};
pub use lettering::Lettering;
pub use natural_frame::{analyse_natural_frame, FrameAnalysis, NoNaturalFrame};
pub use part_frame::{
    draw_in_part_frame, frame_for_drawing, model_in_drawn_frame, DrawnFrame, PartFrame,
};
pub use pdf::{render_drawing_pdf, PdfRenderError};
pub use projection::{
    project_solid_edges, project_solid_view, view_matrix_for_projection, ProjectionError,
};
pub use query::{
    answer_query, DatumStatus, DrawingAnswer, DrawingQuery, EntityAtAnswer, FcfAnswer,
    TolerancedDiameterAnswer,
};
pub use raster::{
    render_drawing_png, RasterError, SheetCrop, SheetPng, SHEET_PNG_DEFAULT_PX, SHEET_PNG_MAX_PX,
};
pub use section_comprehension::{
    section_cut_through, SectionCut, SectionCutKind, SectionCutThrough, SheetSectionCuts,
};
pub use section_view::section_view;
pub use sheet_certificate::{
    certify_drawing, LiveCheck, ReasonCode, SheetFact, SheetFactKind, SheetReadbackCertificate,
    SheetVerdict, VerdictCounts,
};
pub use spaces::{space_map, Finding, Rule, Space, SpaceKind, SpaceMap, SPACE_BAR};
pub use svg::render_drawing_svg;
pub use types::{
    Drawing, DrawingId, GeneralTolerance, PlacedDatumSymbol, PlacedFcfBlock, Polyline2d,
    PolylineRole, PolylineSource, ProjectedView, ProjectedViewId, ProjectionAngle, ProjectionType,
    SectionSemantics, ShadedRaster, Sheet, SheetOrientation, SheetSection, SheetSize, TitleBlock,
    ToleranceRef, ViewArrow, ViewExtent, ViewSource,
};
pub use verify::{verify_drawing, DrawingIssue, DrawingIssueKind, DrawingQualityReport, Severity};
pub use visibility::{is_point_hidden, project_solid_edges_visibility, ViewEdges};

#[cfg(test)]
mod tests;

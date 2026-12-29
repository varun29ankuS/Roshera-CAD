//! Automatic drawing dimensions (#20, slice 1).
//!
//! An engineering drawing is geometry + DIMENSIONS. The projection pipeline
//! draws the edges; this derives the dimension callouts AUTOMATICALLY from the
//! analytic dimension table (`readable::extract_dimensions`) and projects them
//! through the SAME view matrix the edges use, so each callout lands on the
//! feature it measures. Sound by construction: every value is the exact
//! analytic dimension read off a surface/curve — never measured from the
//! rasterised drawing — and each callout names the B-Rep face(s) it spans, so
//! it is recoverable, not decorative.

use super::lettering::PerLettering;
use super::projection::project_point;
use super::types::ProjectionType;
use crate::math::{Point3, Vector3};
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::readable::DatumDescriptor;
use serde::{Deserialize, Serialize};

/// Per-phase drawing-build profiling, opt-in via the `ROSHERA_DRAW_PROFILE`
/// environment variable (any non-empty value). When set, [`standard_drawing_auto`]
/// prints milliseconds spent in each phase to stderr — the instrumentation the
/// HLR perf work (#22) is measured against. Zero cost when unset (one env read).
pub(crate) fn draw_profile_enabled() -> bool {
    std::env::var_os("ROSHERA_DRAW_PROFILE").is_some_and(|v| !v.is_empty())
}

/// A 2D dimension annotation in view-space (mm, pre-scale) — the same space the
/// projected polylines live in, so the SVG/DXF renderer maps both uniformly.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dimension2d {
    /// Stable id carried from the analytic record (the mould handle).
    pub id: String,
    /// "diameter" | "radius" | "length" | "angle" | "extent" | "position",
    /// the feature callouts ("hole_callout" | "pcd" | "location" | "pitch"),
    /// or a blend callout ("fillet" |
    /// "chamfer", see `is_blend_callout`).
    pub kind: String,
    pub value: f64,
    pub unit: String,
    /// Drawing label, e.g. "Ø20.00", "40.00", "30°", "R3.00", "0.50 × 45°".
    pub label: String,
    /// View-space endpoints of the measured span. For an angle (no linear
    /// span) `a == b` at the feature anchor.
    pub a: [f64; 2],
    pub b: [f64; 2],
    /// B-Rep face ids the dimension spans (empty for whole-part extents).
    pub entities: Vec<u32>,
    /// Feature axis (world-space unit vector): the 3D direction a view must
    /// look along to see this feature as a true circle. Propagated from
    /// `DimensionRecord::axis`; `None` for extents and spheres.
    #[serde(default)]
    pub axis3: Option<[f64; 3]>,
    /// World-space direction the dimension is measured along (unit-ish).
    /// Used by the extent dedup to distinguish same-value different-axis extents
    /// (e.g. X 40.00 vs Y 40.00 on a cube).
    #[serde(default)]
    pub dir3: Option<[f64; 3]>,
    /// Durable cross-session identity carried from `DimensionRecord::pid`
    /// (campaign #55 Slice 1). `None` when the spanned entities have no
    /// PersistentId (pre-PID solids, or ops that do not yet mint PID lineage) —
    /// a semantic readback reports those as `unprovenanced`, never a fabricated
    /// identity. `#[serde(default)]` keeps older serialized drawings parsing.
    #[serde(default)]
    pub pid: Option<String>,
    /// Reference datum carried from `DimensionRecord::datum` (campaign #55
    /// Slice 1). `Some` for `"position"` callouts, whose number is
    /// meaningless without knowing what it is measured from, and for a
    /// bevel's angle, measured from its end face (kind
    /// [`super::cone_angles::END_FACE_REFERENCE`]). `None` for every other
    /// dimension. A consumer after a position's reference filters on
    /// `kind == "position"`. `#[serde(default)]` keeps older serialized
    /// drawings parsing.
    #[serde(default)]
    pub datum: Option<DatumDescriptor>,
    /// Bound GD&T dimensional tolerance (campaign #55 Slice 4), joined from the
    /// `GdtSidecar` by feature PID / face-set at build time. `Some` when a size
    /// tolerance was authored on this dimension's feature; `None` for an
    /// untoleranced dimension (readback then answers with the *general*
    /// tolerance, explicitly labelled). `#[serde(default)]` keeps older
    /// serialized drawings parsing.
    #[serde(default)]
    pub tolerance: Option<super::types::ToleranceRef>,
    /// The durable handle a sheet edit of THIS dimension is recorded under
    /// (its tolerance, text, placement, suppression: see
    /// [`super::dimension_edit`]). The `pid` when the dimension has one; for
    /// a callout that has none (a hole callout, a pitch circle, a pattern's
    /// pitch) an id derived from the persistent ids of the faces it names.
    /// `None` when those faces carry no persistent id: such a dimension
    /// cannot be edited, and the edit is refused rather than bound to a face
    /// number that the next rebuild may hand to another face.
    /// `#[serde(default)]` keeps older serialized drawings parsing.
    #[serde(default)]
    pub key: Option<String>,
    /// A counted callout ("4× R5"): the identity
    /// ([`dimension_identity`]) of every equal feature this one dimension
    /// states, itself included. Empty for an ordinary dimension. The count in
    /// the label is `members.len()`; the certificate re-measures every member
    /// on the live model, and a member is a dimension the sheet states.
    /// `#[serde(default)]` keeps older serialized drawings parsing.
    #[serde(default)]
    pub members: Vec<String>,
    /// Where each member of a counted POINT callout -- a radius or a blend,
    /// "11× R3" -- touches its feature in this view (each one's `a`), the
    /// head's first: its leader may end on any of them, and the layout takes
    /// the first with a clear route. Empty for every other dimension.
    /// `#[serde(default)]` keeps older serialized drawings parsing.
    #[serde(default)]
    pub member_points: Vec<[f64; 2]>,
    /// A location stated from ANOTHER feature instead of from the datum (a
    /// chain, ISO 129-1): the pid of that feature's location record, from
    /// the same datum along the same axis. `pid` is still this feature's own
    /// location record and `value` the distance between the two; the
    /// certificate re-measures both live and checks the difference, and the
    /// feature counts as located only while the anchor is located from the
    /// datum. Drawn in a DETAIL view, where features too close together to
    /// read from the datum at the sheet's scale are dimensioned. `None` for
    /// every other dimension. `#[serde(default)]` keeps older serialized
    /// drawings parsing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain_from: Option<String>,
}

impl Dimension2d {
    /// Projected span length in view-space (mm). ~0 for angle/point callouts,
    /// and for spans that project edge-on in this view (a Z extent in Top).
    pub fn projected_span(&self) -> f64 {
        let dx = self.a[0] - self.b[0];
        let dy = self.a[1] - self.b[1];
        (dx * dx + dy * dy).sqrt()
    }
}

/// Derive the 2D dimension callouts for `solid_id` in the given view.
///
/// Each analytic record carries `(anchor, direction, value, kind)`; the 3D span
/// endpoints follow from the kind:
///   * diameter — across the feature: `anchor → anchor − direction·value`
///   * length / extent — along the axis, centred on the anchor:
///     `anchor ∓ direction·(value/2)`
///   * position — from the part-corner datum to the bore axis. The
///     extraction anchors position records at the MIDPOINT between the
///     datum corner and the axis with `direction` pointing corner→axis,
///     so the same centred-span formula recovers the true span:
///     `p0` = the datum-corner end, `p1` = the bore axis.
///   * angle — a point callout at the anchor.
/// Both endpoints are projected through `projection`, so a callout that
/// measures a direction perpendicular to the view collapses to a near-zero
/// span (the caller drops or re-routes those to a view that shows them).
pub fn auto_dimensions(
    model: &BRepModel,
    solid_id: SolidId,
    projection: ProjectionType,
) -> Vec<Dimension2d> {
    project_records(model, convention_records(model, solid_id), projection)
}

/// The analytic dimension table of `solid_id` as a drawing states it: round
/// parts, hole stacks / patterns and chamfers rewritten into their drafting
/// conventions. The same table for every view; [`project_records`] puts it
/// into one.
pub(crate) fn convention_records(
    model: &BRepModel,
    solid_id: SolidId,
) -> Vec<crate::readable::DimensionRecord> {
    let drafting = super::arcs::drafting_dimensions(model, solid_id);
    let round = super::round_part::detect_round_part(model, solid_id, &drafting);
    let holes = super::hole_features::detect_hole_features(model, solid_id, round.as_ref());
    convention_table(model, solid_id, drafting, round.as_ref(), holes.as_ref())
}

/// [`convention_records`] of a drafting table and features already found.
pub(crate) fn convention_table(
    model: &BRepModel,
    solid_id: SolidId,
    drafting: Vec<crate::readable::DimensionRecord>,
    round: Option<&super::round_part::RoundPartCallouts>,
    holes: Option<&super::hole_features::HoleFeatures>,
) -> Vec<crate::readable::DimensionRecord> {
    let table = convention_from(model, drafting, round, holes);
    with_owed_stations(model, solid_id, table, holes)
}

/// The table with the dimensions its station graph owes added
/// ([`super::station_graph::owed_dimensions`]): a step, wall or bore the
/// table locates by nothing is dimensioned from the part's end. A hole's
/// callout states its own depths, so its floors are not owed again.
fn with_owed_stations(
    model: &BRepModel,
    solid_id: SolidId,
    mut table: Vec<crate::readable::DimensionRecord>,
    holes: Option<&super::hole_features::HoleFeatures>,
) -> Vec<crate::readable::DimensionRecord> {
    let owed = super::station_graph::owed_dimensions(model, solid_id, &table, holes);
    table.extend(owed);
    table
}

/// What one sheet search reads about the part, found ONCE: the drafting
/// dimension table, the round-part and hole-feature callouts, the closed
/// bores, and the table in its drawing conventions. Each of these is seconds
/// on a large part (part 109: ~2 s for the table alone), and a sheet search
/// used to find them for every view and again in every sheet's tail.
pub(crate) struct PartFeatures {
    pub(crate) drafting: Vec<crate::readable::DimensionRecord>,
    /// [`Self::drafting`] measured from the corner of the part, when a scheme
    /// has restated it: where a section goes is not the scheme's to say.
    pub(crate) from_the_corner: Option<Vec<crate::readable::DimensionRecord>>,
    pub(crate) round: Option<super::round_part::RoundPartCallouts>,
    pub(crate) holes: Option<super::hole_features::HoleFeatures>,
    pub(crate) bore_faces: std::collections::HashSet<u32>,
    /// [`convention_records`] of the part.
    pub(crate) convention: Vec<crate::readable::DimensionRecord>,
    /// The location scheme the tables above are stated by, or why they are
    /// not ([`super::location_scheme`]).
    pub(crate) scheme: Option<super::location_scheme::SheetScheme>,
    /// The centre lines that scheme needs.
    pub(crate) centre_planes: Vec<super::location_scheme::CentrePlane>,
}

impl PartFeatures {
    /// The part's features, its locations stated the way `scheme` says. A
    /// scheme the part cannot take leaves the tables as they are without one,
    /// and [`Self::scheme`] says why.
    pub(crate) fn find(
        model: &BRepModel,
        solid_id: SolidId,
        scheme: Option<&super::location_scheme::LocationScheme>,
    ) -> Self {
        let mut found = Self::of_part(model, solid_id);
        let Some(scheme) = scheme else {
            return found;
        };
        match super::location_scheme::restate(model, solid_id, &found, scheme) {
            Ok(r) => {
                let restated = std::mem::replace(&mut found.drafting, r.drafting);
                found.from_the_corner = Some(restated);
                found.convention = r.convention;
                found.round = r.round;
                found.holes = r.holes;
                found.centre_planes = r.centre_planes;
                found.scheme = Some(super::location_scheme::SheetScheme {
                    scheme: scheme.clone(),
                    not_applied: None,
                    called_out: r.called_out,
                });
            }
            Err(why) => {
                found.scheme = Some(super::location_scheme::SheetScheme {
                    scheme: scheme.clone(),
                    not_applied: Some(why.to_string()),
                    called_out: Vec::new(),
                });
            }
        }
        found
    }

    pub(crate) fn of_part(model: &BRepModel, solid_id: SolidId) -> Self {
        let drafting = super::arcs::drafting_dimensions(model, solid_id);
        let round = super::round_part::detect_round_part(model, solid_id, &drafting);
        let holes = super::hole_features::detect_hole_features(model, solid_id, round.as_ref());
        let bore_faces = super::arcs::closed_bore_faces(model, solid_id);
        let convention = convention_table(
            model,
            solid_id,
            drafting.clone(),
            round.as_ref(),
            holes.as_ref(),
        );
        Self {
            drafting,
            round,
            holes,
            bore_faces,
            convention,
            from_the_corner: None,
            scheme: None,
            centre_planes: Vec::new(),
        }
    }
}

/// [`convention_records`] from features already found.
fn convention_from(
    model: &BRepModel,
    mut records: Vec<crate::readable::DimensionRecord>,
    round: Option<&super::round_part::RoundPartCallouts>,
    holes: Option<&super::hole_features::HoleFeatures>,
) -> Vec<crate::readable::DimensionRecord> {
    // A round part is dimensioned the way a drawing states it (Ø outside,
    // bolt circle as one callout), not by the plate convention.
    if let Some(rp) = round {
        records = super::round_part::apply_round_conventions(records, rp);
    }
    // A drilled hole is stated as its coaxial stack (counterbore,
    // countersink, THRU / blind), and a pattern of identical stacks as one
    // callout located by its first member and pitch.
    if let Some(hf) = holes {
        records = super::hole_features::apply_hole_conventions(records, hf, model.document_unit());
    }
    // A chamfer's cone is stated by its chamfer callout ("0.50 × 45°"), not
    // also as a 45° angle and a diameter of the cone.
    let chamfered: std::collections::HashSet<u32> = records
        .iter()
        .filter(|d| d.kind == "chamfer")
        .flat_map(|d| d.entities.iter().copied())
        .collect();
    records.retain(|d| {
        !(matches!(d.kind.as_str(), "angle" | "diameter")
            && !d.entities.is_empty()
            && d.entities.iter().all(|e| chamfered.contains(e)))
    });
    records
}

/// A dimension label as a metric drawing prints it (ISO 129-1): no trailing
/// zeros and no bare decimal point -- `45`, not `45.00`; `R2.5`, not
/// `R2.50`; `0.5 × 45°`. Every number in the label is rewritten; everything
/// else is kept. A label in inches or feet is returned unchanged: there the
/// number of decimal places is part of the statement (ASME Y14.5).
///
/// The label only: the value a dimension carries, and the certificate's
/// re-measurement of it, are untouched. A tolerance is composed onto the
/// label afterwards ([`super::dimension_edit::dimension_ink`]) and keeps the
/// places it was stated to.
pub(crate) fn drafting_number_text(label: &str, unit: crate::units::LengthUnit) -> String {
    use crate::units::LengthUnit;
    if !matches!(
        unit,
        LengthUnit::Millimetre | LengthUnit::Centimetre | LengthUnit::Metre
    ) {
        return label.to_string();
    }
    let chars: Vec<char> = label.chars().collect();
    let mut out = String::with_capacity(label.len());
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // Integer part.
        let start = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        out.extend(&chars[start..i]);
        // Fraction: a point followed by at least one digit.
        if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
            let frac_start = i + 1;
            let mut j = frac_start;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            let mut end = j;
            while end > frac_start && chars[end - 1] == '0' {
                end -= 1;
            }
            if end > frac_start {
                out.push('.');
                out.extend(&chars[frac_start..end]);
            }
            i = j;
        }
    }
    out
}

/// Project a dimension table ([`convention_records`]) into one view.
pub(crate) fn project_records(
    model: &BRepModel,
    records: Vec<crate::readable::DimensionRecord>,
    projection: ProjectionType,
) -> Vec<Dimension2d> {
    let mut out = Vec::new();
    let unit = model.document_unit();
    for d in records {
        let anchor = Point3::new(d.anchor[0], d.anchor[1], d.anchor[2]);
        let dir = Vector3::new(d.direction[0], d.direction[1], d.direction[2]);
        let (p0, p1) = match d.kind.as_str() {
            "diameter" | "radius" | "hole_callout" | "pcd" => (anchor, anchor - dir * d.value),
            "length" | "extent" | "position" | "location" | "pitch" => (
                anchor - dir * (d.value * 0.5),
                anchor + dir * (d.value * 0.5),
            ),
            // A slant's: from its end along it, as far as it goes.
            "angle" if is_slant_angle(d.datum.as_ref()) => {
                let reach = d.datum.as_ref().map_or(0.0, |r| {
                    (anchor - Point3::new(r.origin[0], r.origin[1], r.origin[2])).magnitude()
                });
                (anchor, anchor + dir * reach)
            }
            "angle" => {
                let p = cone_generator_point(model, &d, anchor, projection).unwrap_or(anchor);
                // A bevel's angle is measured from its end face: `a` is the
                // corner where the bevel's side line meets the end face, `b`
                // a point further along that side line, so the layout draws
                // the angle between the two lines ([`super::cone_angles`]).
                match bevel_corner(model, &d, projection) {
                    Some(corner) if (corner - p).magnitude() > 1e-9 => (corner, p),
                    _ => (p, p),
                }
            }
            _ => (anchor, anchor),
        };
        let a = project_point(projection, p0);
        let b = project_point(projection, p1);
        let key = super::dimension_edit::dimension_key(
            model,
            &d.kind,
            &d.entities,
            d.direction,
            d.pid.as_deref(),
        );
        out.push(Dimension2d {
            id: d.id,
            kind: d.kind,
            value: d.value,
            unit: d.unit,
            label: drafting_number_text(&d.label, unit),
            a,
            b,
            entities: d.entities,
            axis3: d.axis,
            // Defensively normalised: the extraction emits unit directions, but
            // the cross-view dedup quantises components (×100), so a non-unit
            // vector would silently change hash keys.
            dir3: Some(unit3_or_zero(d.direction)),
            // Provenance carried straight from the analytic record (campaign #55
            // Slice 1) — previously discarded at this view boundary.
            pid: d.pid,
            datum: d.datum,
            // Tolerance is joined later by `attach_tolerances` (Slice 4).
            tolerance: None,
            key,
            members: Vec::new(),
            member_points: Vec::new(),
            chain_from: None,
        });
    }
    out
}

/// Is this the reference of a slanted face's angle ([`super::slants`])?
fn is_slant_angle(datum: Option<&DatumDescriptor>) -> bool {
    datum.is_some_and(|d| d.kind == super::slants::SLANT_REFERENCE)
}

/// Where a cone's angle is pointed at in a view: the generator the view sees
/// on its right-hand side, at the station of the record's anchor (on the
/// axis, half way along a frustum). The angle used to be printed at the axis,
/// inside the part's outline; it now takes a leader whose arrow touches the
/// cone's side line. `None` -- the anchor is kept -- for an angle that names
/// no cone, a view with no principal direction (the isometric), or a view
/// that sees the cone end-on.
fn cone_generator_point(
    model: &BRepModel,
    d: &crate::readable::DimensionRecord,
    anchor: Point3,
    projection: ProjectionType,
) -> Option<Point3> {
    let face = model.faces.get(*d.entities.first()?)?;
    let surface = model.surfaces.get(face.surface_id)?;
    let cone = surface
        .as_any()
        .downcast_ref::<crate::primitives::surface::Cone>()?;
    let axis = cone.axis.normalize().ok()?;
    let vd = view_dir(&projection)?;
    let side = axis
        .cross(&Vector3::new(vd[0], vd[1], vd[2]))
        .normalize()
        .ok()?;
    let station = (anchor - cone.apex).dot(&axis);
    let r = station.abs() * cone.half_angle.tan();
    if !(r.is_finite() && r > 1e-9) {
        return None;
    }
    let (p, q) = (anchor + side * r, anchor - side * r);
    Some(
        if project_point(projection, p)[0] >= project_point(projection, q)[0] {
            p
        } else {
            q
        },
    )
}

/// Where a bevel's side line meets its end face in this view: on the
/// generator [`cone_generator_point`] picks, at the station of the end face
/// (the record's reference, [`super::cone_angles::END_FACE_REFERENCE`]).
/// `None` for an angle not measured from an end face.
fn bevel_corner(
    model: &BRepModel,
    d: &crate::readable::DimensionRecord,
    projection: ProjectionType,
) -> Option<Point3> {
    let datum = d.datum.as_ref()?;
    if datum.kind != super::cone_angles::END_FACE_REFERENCE {
        return None;
    }
    let end = Point3::new(datum.origin[0], datum.origin[1], datum.origin[2]);
    cone_generator_point(model, d, end, projection)
}

/// Callouts that actually READ in this view: drop the ones whose measured span
/// projects edge-on (e.g. a Z height in Top view), since their line collapses
/// to a point and would clutter without informing. Angles are kept (point
/// callouts). `min_span` is in view-space mm.
///
/// Nothing is thinned for legibility here. The view used to keep at most
/// eight dimensions, five diameters and no angles past two, which made a
/// busy part's sheet state under half of what the model has; every callout
/// that reads is now carried, equal features are counted once
/// ([`count_equal_features`]), and room is the layout's business: a
/// dimension it cannot place is reported by the certificate, by name.
pub fn visible_dimensions(
    model: &BRepModel,
    solid_id: SolidId,
    projection: ProjectionType,
    min_span: f64,
) -> Vec<Dimension2d> {
    visible_dimensions_from(
        model,
        convention_records(model, solid_id),
        projection,
        min_span,
    )
}

/// [`visible_dimensions`] from the part's convention table already found
/// ([`PartFeatures::convention`]), so a sheet's views share one extraction.
pub(crate) fn visible_dimensions_from(
    model: &BRepModel,
    records: Vec<crate::readable::DimensionRecord>,
    projection: ProjectionType,
    min_span: f64,
) -> Vec<Dimension2d> {
    #[cfg(test)]
    dimension_find_counter::FINDS.with(|c| c.set(c.get() + 1));
    candidates_from_records(model, records, projection, min_span)
}

/// Every callout that READS in this view: what the view owes. The sheet
/// certificate compares this against what the sheet inks, so a dimension
/// that is on no view is reported, never silently absent
/// ([`super::completeness`]).
pub fn candidate_dimensions(
    model: &BRepModel,
    solid_id: SolidId,
    projection: ProjectionType,
    min_span: f64,
) -> Vec<Dimension2d> {
    candidates_from_records(
        model,
        convention_records(model, solid_id),
        projection,
        min_span,
    )
}

/// [`candidate_dimensions`] from a dimension table already extracted
/// ([`convention_records`]), so several views share one extraction.
pub(crate) fn candidates_from_records(
    model: &BRepModel,
    records: Vec<crate::readable::DimensionRecord>,
    projection: ProjectionType,
    min_span: f64,
) -> Vec<Dimension2d> {
    let mut dims: Vec<Dimension2d> = project_records(model, records, projection)
        .into_iter()
        .filter(|d| {
            if is_blend_callout(&d.kind) {
                return shows_blend_profile(d, &projection);
            }
            if d.kind == "radius" {
                return shows_arc_best(d, &projection);
            }
            if d.kind == "angle" {
                return shows_cone_angle(d, &projection);
            }
            d.projected_span() >= min_span && shows_true_length_in_plane(d)
        })
        .collect();
    // Drawing convention: a linear dimension shows just its value — strip the
    // analytic axis tag ("X 80.00" → "80.00"). Ø (diameter) and R (radius)
    // prefixes are kept; they are not axis tags. An angle has no prefix: it
    // is a bare number and its degree sign (ISO 129-1, `cone_angles`).
    for d in &mut dims {
        let first = d.label.chars().next();
        if matches!(first, Some(c) if c.is_ascii_uppercase() && c != 'R' && c != 'S') {
            if let Some(rest) = d.label.strip_prefix(|c: char| c.is_ascii_uppercase()) {
                if let Some(num) = rest.strip_prefix(' ') {
                    d.label = num.to_string();
                }
            }
        }
    }
    dims
}

/// What makes two dimension records the same statement: the durable `pid`,
/// or (a callout, or faces without persistent ids) kind + faces + value +
/// direction. Not the edit key: sheets stored before dimensions carried one
/// must compare equal to the live table too.
pub(crate) fn dimension_identity(d: &Dimension2d) -> String {
    identity_of(
        &d.kind,
        d.pid.as_deref(),
        &d.entities,
        d.value,
        d.dir3.unwrap_or([0.0; 3]),
    )
}

/// [`dimension_identity`] of a dimension record of the model's table.
pub(crate) fn record_identity(d: &crate::readable::DimensionRecord) -> String {
    identity_of(
        &d.kind,
        d.pid.as_deref(),
        &d.entities,
        d.value,
        unit3_or_zero(d.direction),
    )
}

fn identity_of(
    kind: &str,
    pid: Option<&str>,
    entities: &[u32],
    value: f64,
    dir: [f64; 3],
) -> String {
    if let Some(p) = pid {
        return p.to_string();
    }
    let mut faces = entities.to_vec();
    faces.sort_unstable();
    let mut q = [
        (dir[0] * 100.0).round() as i64,
        (dir[1] * 100.0).round() as i64,
        (dir[2] * 100.0).round() as i64,
    ];
    if q.iter().find(|v| **v != 0).is_some_and(|v| *v < 0) {
        q = [-q[0], -q[1], -q[2]];
    }
    format!("{kind}|{faces:?}|{}|{q:?}", (value * 100.0).round() as i64)
}

/// A feature size that is stated once for every equal feature, with their
/// count: an arc's radius, a diameter, a cone angle, a fillet, a chamfer.
/// Lengths, locations and overall sizes are never counted: two equal lengths
/// are two different places on the part.
fn is_counted_kind(kind: &str) -> bool {
    matches!(kind, "radius" | "diameter" | "angle") || is_blend_callout(kind)
}

/// The count prefix of a counted callout: `"4× "`.
pub(crate) fn count_prefix(n: usize) -> String {
    format!("{n}\u{00D7} ")
}

/// State equal features ONCE, with their count (ISO 129-1: "4× R5").
///
/// In each view, the dimensions of one counted kind ([`is_counted_kind`])
/// whose values and labels are the same (equal to 0.005) become one callout on the
/// first of them: its label takes the count and its
/// [`Dimension2d::members`] names every feature it speaks for. The others
/// leave the view; they are not omitted -- the certificate reads the members
/// and re-measures each one ([`super::completeness`],
/// [`super::sheet_certificate`]).
///
/// Left alone: a dimension the hole table states instead (it is not inked,
/// so it can head no count), one with a bound tolerance (its limits are a
/// statement about that feature only), and one already counted. Runs after
/// the cross-view dedup, the hole table and the tolerance binding, so each
/// feature is in the one view that states it.
pub(crate) fn count_equal_features(drawing: &mut super::types::Drawing) {
    use std::collections::HashMap;
    let tabled = super::layout::tabled_face_ids(drawing);
    for view in &mut drawing.views {
        // (kind, value in hundredths, label) -> index of the callout that
        // counts it. Two holes of one size and two depths read differently.
        let mut head: HashMap<(String, i64, String), usize> = HashMap::new();
        let mut kept: Vec<Dimension2d> = Vec::with_capacity(view.dimensions.len());
        for d in std::mem::take(&mut view.dimensions) {
            let countable = is_counted_kind(&d.kind)
                && d.tolerance.is_none()
                && d.members.is_empty()
                && !(d.kind == "diameter" && d.entities.iter().any(|e| tabled.contains(e)));
            if !countable {
                kept.push(d);
                continue;
            }
            let key = (
                d.kind.clone(),
                (d.value * 100.0).round() as i64,
                d.label.clone(),
            );
            match head.get(&key) {
                Some(&i) => {
                    // Where a leader's arrow may reach each member: a point
                    // callout's own point, a diameter's centre.
                    let point = d.kind == "radius" || is_blend_callout(&d.kind);
                    let reach = |m: &Dimension2d| -> Option<[f64; 2]> {
                        if point {
                            Some(m.a)
                        } else if m.kind == "diameter" {
                            Some([0.5 * (m.a[0] + m.b[0]), 0.5 * (m.a[1] + m.b[1])])
                        } else {
                            None
                        }
                    };
                    if kept[i].members.is_empty() {
                        let own = dimension_identity(&kept[i]);
                        kept[i].members.push(own);
                        if let Some(p) = reach(&kept[i]) {
                            kept[i].member_points.push(p);
                        }
                    }
                    kept[i].members.push(dimension_identity(&d));
                    if let Some(p) = reach(&d) {
                        kept[i].member_points.push(p);
                    }
                }
                None => {
                    head.insert(key, kept.len());
                    kept.push(d);
                }
            }
        }
        pair_both_sides(&mut kept);
        for d in &mut kept {
            if d.members.len() > 1 {
                d.label = format!("{}{}", count_prefix(d.members.len()), d.label);
            }
        }
        view.dimensions = kept;
    }
}

/// Most two instances of one polar pattern may differ, in radius and axial
/// station (mm) and in the components of their measured direction.
const PATTERN_TOL: f64 = 1e-3;

/// Lengths of one POLAR PATTERN stated once, with their count (ISO 129-1:
/// "12× 6").
///
/// Equal lengths are otherwise never counted -- two equal lengths are two
/// places on the part ([`is_counted_kind`]). The instances of a pattern
/// round the part axis are one feature repeated: CADGenBench 109's twelve
/// slots, of which the four on a world axis are drawn true and the eight
/// between are drawn in no principal view
/// ([`shows_true_length`]). Equal-valued `"length"` records of the part's
/// table are instances of one pattern when each sits at the same radius
/// from the axis and the same station along it, and measures along the same
/// direction relative to its own radial and tangential directions (up to
/// sign); three or more such instances make a row, and rows of one value,
/// radius and direction at other stations along the axis are one pattern.
/// A pattern with at least one instance stated on the sheet is stated by
/// that one, which names them all
/// ([`Dimension2d::members`]) and leaves the other views. The certificate
/// re-measures every member. A pattern instance with a bound tolerance keeps
/// its own statement, and so does its pattern (nothing is counted); a part
/// with no round axis has no polar pattern.
pub(crate) fn count_pattern_lengths(
    records: &[crate::readable::DimensionRecord],
    round: Option<&super::round_part::RoundPartCallouts>,
    drawing: &mut super::types::Drawing,
) {
    let Some(round) = round else {
        return;
    };
    let axis = unit3_or_zero(round.axis);
    // (radius, station, direction in the instance's radial/tangential/axial
    // frame), or `None` for a length on the axis.
    let signature = |r: &crate::readable::DimensionRecord| -> Option<(f64, f64, [f64; 3])> {
        let p = [
            r.anchor[0] - round.centre[0],
            r.anchor[1] - round.centre[1],
            r.anchor[2] - round.centre[2],
        ];
        let station = dot3(p, axis);
        let radial = [
            p[0] - axis[0] * station,
            p[1] - axis[1] * station,
            p[2] - axis[2] * station,
        ];
        let radius = dot3(radial, radial).sqrt();
        if radius < PATTERN_TOL {
            return None;
        }
        let u = [radial[0] / radius, radial[1] / radius, radial[2] / radius];
        let t = [
            axis[1] * u[2] - axis[2] * u[1],
            axis[2] * u[0] - axis[0] * u[2],
            axis[0] * u[1] - axis[1] * u[0],
        ];
        let d = unit3_or_zero(r.direction);
        Some((radius, station, [dot3(d, u), dot3(d, t), dot3(d, axis)]))
    };
    let same_instance = |a: &(f64, f64, [f64; 3]), b: &(f64, f64, [f64; 3])| {
        let dir_eq = |s: f64| (0..3).all(|i| (a.2[i] - s * b.2[i]).abs() <= PATTERN_TOL);
        (a.0 - b.0).abs() <= PATTERN_TOL
            && (a.1 - b.1).abs() <= PATTERN_TOL
            && (dir_eq(1.0) || dir_eq(-1.0))
    };
    // Patterns: equal values, then equal signatures, three or more.
    let mut patterns: Vec<Vec<&crate::readable::DimensionRecord>> = Vec::new();
    let mut taken = vec![false; records.len()];
    for i in 0..records.len() {
        // A length the station graph owes locates a station; it is no
        // instance of a pattern.
        if taken[i]
            || records[i].kind != "length"
            || super::station_graph::is_made_location(records[i].datum.as_ref())
        {
            continue;
        }
        let Some(si) = signature(&records[i]) else {
            continue;
        };
        let mut group = vec![&records[i]];
        taken[i] = true;
        for j in (i + 1)..records.len() {
            let r = &records[j];
            if taken[j]
                || r.kind != "length"
                || super::station_graph::is_made_location(r.datum.as_ref())
                || (r.value - records[i].value).abs() > 0.005
            {
                continue;
            }
            if signature(r).is_some_and(|sj| same_instance(&si, &sj)) {
                group.push(r);
                taken[j] = true;
            }
        }
        if group.len() >= 3 {
            patterns.push(group);
        }
    }
    // Rows of one pattern along the axis -- equal value, radius and direction
    // in their own frame, at other stations -- are one pattern: in a view
    // square to the axis the rows' on-axis instances cover one interval, and
    // the sheet states that interval once (`dedup_dimensions_global`), so a
    // row counted alone has no statement of its own and its oblique copies
    // would be named by nothing (CADGenBench 109: five rows of pockets, four
    // of them owed).
    let row_key = |p: &[&crate::readable::DimensionRecord]| p.first().and_then(|r| signature(r));
    let mut rows: Vec<Vec<&crate::readable::DimensionRecord>> = Vec::new();
    for pattern in patterns {
        let Some(key) = row_key(&pattern) else {
            continue;
        };
        let same_row_family = |other: &Vec<&crate::readable::DimensionRecord>| {
            other
                .first()
                .is_some_and(|o| (o.value - pattern[0].value).abs() <= 0.005)
                && row_key(other).is_some_and(|k| same_instance(&(key.0, k.1, key.2), &k))
        };
        match rows.iter_mut().find(|o| same_row_family(o)) {
            Some(family) => family.extend(pattern),
            None => rows.push(pattern),
        }
    }
    for pattern in rows {
        let ids: Vec<String> = pattern.iter().map(|r| record_identity(r)).collect();
        // Where the sheet states instances: (view, index), in view order.
        let stated: Vec<(usize, usize)> = drawing
            .views
            .iter()
            .enumerate()
            .flat_map(|(vi, v)| {
                v.dimensions
                    .iter()
                    .enumerate()
                    .filter(|(_, d)| ids.contains(&dimension_identity(d)))
                    .map(move |(di, _)| (vi, di))
            })
            .collect();
        let Some(&(hv, hd)) = stated.first() else {
            continue;
        };
        if stated
            .iter()
            .any(|&(v, i)| drawing.views[v].dimensions[i].tolerance.is_some())
        {
            continue;
        }
        let head_id = dimension_identity(&drawing.views[hv].dimensions[hd]);
        for &(v, i) in stated.iter().skip(1).rev() {
            drawing.views[v].dimensions.remove(i);
        }
        if let Some(head) = drawing.views[hv]
            .dimensions
            .iter_mut()
            .find(|d| dimension_identity(d) == head_id)
        {
            head.members = ids;
            head.label = format!("{}{}", count_prefix(head.members.len()), head.label);
        }
    }
}

/// Whether `d` prints its hole whole, the depths with the size: a callout, or
/// a diameter that carries them (`\u{00D8}5 \u{21A7} 12`).
pub(crate) fn states_whole_hole(d: &Dimension2d) -> bool {
    d.kind == "hole_callout"
        || (d.kind == "diameter" && d.label.contains(['\u{21A7}', '\u{2334}', '\u{2335}']))
}

/// A blend callout -- a fillet's "R3.00" or a chamfer's "0.50 × 45°" -- is a
/// point callout on a leader: its `a` (== `b`) is a point on the blend's
/// profile where the arrow touches it. It brackets no interval, so it is
/// never stacked, never counted in a dimension band, and never merged with a
/// same-valued blend elsewhere on the part.
pub(crate) fn is_blend_callout(kind: &str) -> bool {
    matches!(kind, "fillet" | "chamfer")
}

/// Does this view show the blend in PROFILE -- the fillet as an arc, the
/// chamfer as a line -- at the callout's own point? Only a standard view
/// looking square to both the blend's axis and its profile plane does (the
/// record puts that plane on a world axis); there the point lies on the
/// view's outline. Anywhere else (along the axis the blend is a ring of
/// circles; a pictorial is not dimensioned) the callout is not drawn.
fn shows_blend_profile(d: &Dimension2d, projection: &ProjectionType) -> bool {
    let (Some(vd), Some(axis), Some(dir)) = (view_dir(projection), d.axis3, d.dir3) else {
        return false;
    };
    dot3(axis, vd).abs() < 1e-6 && dot3(dir, vd).abs() < 1e-6
}

/// Is this the view an arc's radius is stated in: the standard view looking
/// most nearly along the arc's axis, where the arc is drawn as an arc? An
/// axis on a world axis has exactly one such view direction; an oblique axis
/// takes the nearest (never none, so the radius is always owed somewhere).
fn shows_arc_best(d: &Dimension2d, projection: &ProjectionType) -> bool {
    let (Some(vd), Some(axis)) = (view_dir(projection), d.axis3) else {
        return false;
    };
    let best = axis[0].abs().max(axis[1].abs()).max(axis[2].abs());
    dot3(axis, vd).abs() >= best - 1e-9
}

/// A cone's angle reads in a view that sees the cone from the side. Seen
/// along its axis a cone is two concentric circles and its angle is nowhere
/// on the paper: the callout was printed at the axis, the middle of the view,
/// on top of the bore tags there, owed to nothing a reader could see. A view
/// with no principal direction (the isometric) keeps it, as before.
///
/// A slant's angle ([`super::slants`]) reads only where the slant is a line:
/// in the views along it.
fn shows_cone_angle(d: &Dimension2d, projection: &ProjectionType) -> bool {
    if is_slant_angle(d.datum.as_ref()) {
        return match (view_dir(projection), d.axis3) {
            (Some(vd), Some(along)) => dot3(along, vd).abs() >= 1.0 - 1e-6,
            _ => false,
        };
    }
    let (Some(vd), Some(axis)) = (view_dir(projection), d.dir3) else {
        return true;
    };
    let len = dot3(axis, axis).sqrt();
    len < 1e-12 || (dot3(axis, vd) / len).abs() < END_ON_COS
}

/// Most a length's line may differ from the value it states and still be
/// its true length in the view (view mm, unit scale): float noise only.
const TRUE_LENGTH_TOL_MM: f64 = 1e-3;

/// Does this view draw a length, a location or an extent at the value it
/// states? Its line runs `value` long only when the direction it measures
/// along lies in the view's plane; obliquely, the line is shorter than its
/// number (CADGenBench 109's FRONT drew a "5.5" 2.75 long and a "6" 3.0
/// long: walls of a 12-fold pattern 60 degrees round from the view). A
/// reader measuring the sheet would read the wrong size, so such a view does
/// not offer it; a view square to it does, and when none of the principal
/// views is, the certificate owes it
/// ([`super::completeness::OmissionReason::NotTrueLengthInAnyView`]).
/// Every other kind is judged by its own rule.
pub(crate) fn shows_true_length(d: &Dimension2d) -> bool {
    if !matches!(d.kind.as_str(), "length" | "position" | "extent") {
        return true;
    }
    let along = (d.a[0] - d.b[0]).abs().max((d.a[1] - d.b[1]).abs());
    (along - d.value.abs()).abs() <= TRUE_LENGTH_TOL_MM.max(1e-6 * d.value.abs())
}

/// Does this view draw a length, a location or an extent true only as an
/// ALIGNED dimension (ISO 129-1): its measured direction lies in the view's
/// plane -- the line from `a` to `b` is `value` long -- but on neither of the
/// view's axes, so the horizontal or vertical line [`shows_true_length`]
/// asks for is shorter than its number. The layout draws it with its line
/// parallel to `b - a` (`layout::is_aligned_placement`). CADGenBench 103's
/// "12.49" at 45 degrees and NIST CTC 04's "20"s at about 22 degrees read
/// true only so.
pub(crate) fn draws_aligned(d: &Dimension2d) -> bool {
    if !matches!(d.kind.as_str(), "length" | "position" | "extent") || shows_true_length(d) {
        return false;
    }
    let span = (d.a[0] - d.b[0]).hypot(d.a[1] - d.b[1]);
    (span - d.value.abs()).abs() <= TRUE_LENGTH_TOL_MM.max(1e-6 * d.value.abs())
}

/// Do two aligned dimensions of one view state the same number over the same
/// span -- both drawn aligned ([`draws_aligned`]), equal values to the
/// hundredth, the same two ends (either way round) within half a view
/// millimetre? One statement is the other's (CADGenBench 103: two records of
/// one 45-degree "12.49" printed twice over the same extension lines).
pub(crate) fn same_aligned_span(x: &Dimension2d, y: &Dimension2d) -> bool {
    let near = |p: [f64; 2], q: [f64; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) < 0.5;
    draws_aligned(x)
        && draws_aligned(y)
        && (x.value - y.value).abs() <= 0.01
        && ((near(x.a, y.a) && near(x.b, y.b)) || (near(x.a, y.b) && near(x.b, y.a)))
}

/// Is this length drawn at its true length in this view, along an axis or
/// aligned ([`shows_true_length`], [`draws_aligned`])? The one rule the
/// candidates and the certificate's owed lengths share.
pub(crate) fn shows_true_length_in_plane(d: &Dimension2d) -> bool {
    shows_true_length(d) || draws_aligned(d)
}

/// `|cos|` between a cone's axis and the view direction above which the cone
/// is seen end-on (within about 8 degrees of its axis).
const END_ON_COS: f64 = 0.99;

/// World-space view direction (unit vector, pointing INTO the scene) that a
/// standard projection camera looks along. Used by `dedup_dimensions_global`
/// to decide which view is "axial" for a diameter callout.
pub(crate) fn view_dir(p: &ProjectionType) -> Option<[f64; 3]> {
    match p {
        ProjectionType::Isometric | ProjectionType::Custom { .. } => None,
        _ => {
            let w = super::projection::looking_along(*p);
            Some([w.x, w.y, w.z])
        }
    }
}

/// Dot product of two `[f64; 3]` arrays.
/// Unit-normalise, or return the zero vector for degenerate input (a zero
/// direction hashes to the "directionless" key and never falsely groups).
fn unit3_or_zero(v: [f64; 3]) -> [f64; 3] {
    let m = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if m > 1e-12 {
        [v[0] / m, v[1] / m, v[2] / m]
    } else {
        [0.0, 0.0, 0.0]
    }
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Each feature dimensioned exactly once, where it reads best (ISO 129-1
/// §5.1). Two passes:
///
/// **Pass A — same-view dedup**: within each view, equal value (within 0.01 mm)
/// + same orientation (H or V, as `svg.rs` classifies by dx≥dy) + same
/// projected interval endpoints (within 0.5 mm sheet-space) → keep the
/// highest-priority one. Priority rank: extent (0) > diameter/radius (1) >
/// length (2); equal rank → first occurrence.
///
/// **Pass B — cross-view dedup**: the same (sorted entity ids, kind, quantized
/// value) in multiple views → keep one. Diameters/radii keep the AXIAL view
/// (`|axis3 · view_dir| > 0.99`), else keep the view with the largest
/// projected span, tie → the view where the feature sits nearest the outline
/// ([`outline_reach`]), then the lowest view index. Whole-part extents (empty
/// `entities`) are deduplicated by (kind, quantized value, quantized 3D
/// direction) — identical direction+value = duplicate; different direction at
/// same value = not a duplicate and must survive.
///
/// Angle dimensions are exempt from Pass A; in Pass B an angle that names its
/// faces (a cone's) is kept in one view like any feature dimension (all
/// spans are zero, so the lowest view index keeps it), and one with no faces
/// is exempt.
pub fn dedup_dimensions_global(drawing: &mut super::types::Drawing) {
    // Two holes on one line -- blind ones drilled towards each other from
    // opposite faces, or one through each of two walls -- print on one circle
    // and are two holes: dropped as one stated twice, the far one was called
    // out by nothing (scorecard parts L3_D3_C2_000030 and L2_D1_C2_000066).
    let holes = drawing.hole_features.as_ref();
    let two_holes = |a: &Dimension2d, b: &Dimension2d| {
        let stack = |d: &Dimension2d| {
            let hf = holes?;
            d.entities.iter().find_map(|&f| hf.stack_of_drill_face(f))
        };
        match (stack(a), stack(b)) {
            (Some(p), Some(q)) => p.drill_faces.iter().all(|f| !q.drill_faces.contains(f)),
            _ => false,
        }
    };
    // ── Pass A: same-view same-interval dedup ────────────────────────────────
    for view in &mut drawing.views {
        let vdir = view_dir(&view.projection);
        // Classification helper: orientation 'H' or 'V', and projected
        // interval [lo, hi] in view-space (pre-scale; scale cancels within
        // one view because we're comparing within the same view). We use
        // view-space coordinates (d.a, d.b) directly — they are in view-space
        // mm already, and scale is uniform across the view.
        struct Lin {
            idx: usize,
            orient: char,
            lo: f64,
            hi: f64,
            /// Where the span sits across its direction (view mm).
            across: f64,
            rank: u8,
        }
        let mut lins: Vec<Lin> = Vec::new();
        for (idx, d) in view.dimensions.iter().enumerate() {
            // An arc's radius is a leader on that arc: its span runs from the
            // arc to its centre, and two equal arcs in line with each other
            // are two features, not one dimension stated twice.
            if d.kind == "angle" || d.kind == "radius" {
                continue;
            }
            // An aligned span runs along neither axis: it has no H or V
            // interval to share with another dimension (one aligned
            // statement per feature is kept by the cross-view pass).
            if draws_aligned(d) {
                continue;
            }
            let dx = (d.a[0] - d.b[0]).abs();
            let dy = (d.a[1] - d.b[1]).abs();
            if dx < 1e-6 && dy < 1e-6 {
                continue;
            }
            let orient = if dx >= dy { 'H' } else { 'V' };
            let (lo, hi, across) = if orient == 'H' {
                (
                    d.a[0].min(d.b[0]),
                    d.a[0].max(d.b[0]),
                    0.5 * (d.a[1] + d.b[1]),
                )
            } else {
                (
                    d.a[1].min(d.b[1]),
                    d.a[1].max(d.b[1]),
                    0.5 * (d.a[0] + d.b[0]),
                )
            };
            let rank: u8 = match d.kind.as_str() {
                "extent" => 0,
                "diameter" | "radius" => 1,
                _ => 2,
            };
            lins.push(Lin {
                idx,
                orient,
                lo,
                hi,
                across,
                rank,
            });
        }

        // Mark duplicates: for each group with same orient+interval, keep
        // the minimum-rank (highest-priority) one, then first by index.
        let mut keep = vec![true; view.dimensions.len()];
        let tol_val = 0.01_f64;
        let tol_int = 0.5_f64;
        for i in 0..lins.len() {
            if !keep[lins[i].idx] {
                continue;
            }
            let vi = &view.dimensions[lins[i].idx];
            for j in (i + 1)..lins.len() {
                if !keep[lins[j].idx] {
                    continue;
                }
                let vj = &view.dimensions[lins[j].idx];
                if lins[i].orient != lins[j].orient {
                    continue;
                }
                if (vi.value - vj.value).abs() > tol_val {
                    continue;
                }
                if super::station_graph::is_place_beside_size(vi, vj) {
                    continue;
                }
                // Two equal balls side by side -- spans that project onto one
                // interval but sit at different places across it -- are two
                // features, not one dimension stated twice: both stay, and
                // the count states them on one callout
                // (`count_equal_features`). Dropping one as a duplicate left
                // its twin, when it was laid 0.6 mm along, stated by nothing
                // (CADGenBench 124's fourth SØ5). Only a feature with no
                // axis (a sphere) is kept so: a bore or boss is stated where
                // it reads as a circle, by its hole-table row or the cross-view
                // pass below, and two of its diameters kept here would be
                // inked over one interval.
                //
                // Two equal bosses or pins seen END-ON, side by side, are two
                // circles in this view and two features likewise: the count
                // states them on one callout. Dropped as duplicates, four
                // Ø4.76 pins in two rows were stated "2× Ø4.76" -- a count
                // of the rows, not of the pins (NIST heatsink 827-9999-904).
                let end_on = |d: &Dimension2d| match (d.axis3, vdir) {
                    (Some(ax), Some(vd)) => dot3(ax, vd).abs() > 0.99,
                    _ => false,
                };
                let both_round_here = (vi.axis3.is_none() && vj.axis3.is_none())
                    || (matches!(vi.kind.as_str(), "diameter" | "hole_callout")
                        && end_on(vi)
                        && end_on(vj));
                let in_line = two_holes(vi, vj);
                let distinct_features = vi.kind == vj.kind
                    && (is_counted_kind(&vi.kind) || (in_line && vi.kind == "hole_callout"))
                    && both_round_here
                    && !vi.entities.is_empty()
                    && !vj.entities.is_empty()
                    && vi.entities.iter().all(|e| !vj.entities.contains(e))
                    && ((lins[i].across - lins[j].across).abs() >= tol_int || in_line);
                if distinct_features {
                    continue;
                }
                let lo_match = (lins[i].lo - lins[j].lo).abs() < tol_int;
                let hi_match = (lins[i].hi - lins[j].hi).abs() < tol_int;
                if lo_match && hi_match {
                    // Drop the lower-priority one; if equal rank, drop j (keep i
                    // = first occurrence).
                    if lins[j].rank < lins[i].rank {
                        keep[lins[i].idx] = false;
                        // i is dead: stop comparing it against later dims — a
                        // dead entry must not kill survivors it happens to
                        // match (the survivor j runs its own outer pass).
                        break;
                    } else {
                        keep[lins[j].idx] = false;
                    }
                }
            }
        }
        // Aligned spans (not in `lins`): one statement per number over one
        // span, the first kept.
        let aligned: Vec<usize> = (0..view.dimensions.len())
            .filter(|&k| draws_aligned(&view.dimensions[k]))
            .collect();
        for (n, &i) in aligned.iter().enumerate() {
            if !keep[i] {
                continue;
            }
            for &j in &aligned[n + 1..] {
                if keep[j] && same_aligned_span(&view.dimensions[i], &view.dimensions[j]) {
                    keep[j] = false;
                }
            }
        }
        let mut ki = 0_usize;
        view.dimensions.retain(|_| {
            let r = keep[ki];
            ki += 1;
            r
        });
    }

    // ── Pass B: cross-view dedup ─────────────────────────────────────────────

    // We need the view projection types to decide axial preference. Collect
    // them up front so we can borrow immutably later.
    let projs: Vec<ProjectionType> = drawing.views.iter().map(|v| v.projection).collect();
    let n_views = drawing.views.len();

    // Two separate group maps: one for entity-bearing dims (non-empty entities),
    // one for whole-part extents (empty entities, keyed by dir3 too).
    //
    // For entity dims key = (sorted entities, kind, quantized value ×100).
    // For extents key = (kind, quantized value ×100, quantized dir3 ×100).

    // Collect all dims into a flat list: (view_idx, dim_idx, …fields…)
    // We will decide which view keeps each group, then mark the rest for removal.

    // entity key → Vec<(view_idx, dim_idx, projected_span, is_axial)>
    let mut entity_groups: std::collections::HashMap<
        (Vec<u32>, String, i64),
        Vec<(usize, usize, f64, bool)>,
    > = std::collections::HashMap::new();

    // extent key → Vec<(view_idx, dim_idx, projected_span)>
    let mut extent_groups: std::collections::HashMap<
        (String, i64, [i64; 3]),
        Vec<(usize, usize, f64)>,
    > = std::collections::HashMap::new();

    for vi in 0..n_views {
        let vdir = view_dir(&projs[vi]);
        for di in 0..drawing.views[vi].dimensions.len() {
            let d = &drawing.views[vi].dimensions[di];
            // An angle with no faces names no feature to match on, so it stays
            // where it is. A cone's angle names its cone: a cone standing on
            // a plate is seen from the side by FRONT and RIGHT alike, and its
            // angle was stated in both (found on a benchmark sheet).
            if d.kind == "angle" && d.entities.is_empty() {
                continue;
            }
            let qval = (d.value * 100.0).round() as i64;
            if d.entities.is_empty() {
                // Whole-part extent — key includes quantized direction.
                let dir = d.dir3.unwrap_or([0.0, 0.0, 0.0]);
                let qdir = [
                    (dir[0] * 100.0).round() as i64,
                    (dir[1] * 100.0).round() as i64,
                    (dir[2] * 100.0).round() as i64,
                ];
                // Normalise sign: the direction (100,0,0) and (-100,0,0) are the
                // same axis — pick the form whose first non-zero component is
                // positive so X 40.00 from the +X direction and -X direction hash
                // together.
                let qdir = {
                    let first_nonzero = qdir.iter().find(|&&v| v != 0).copied().unwrap_or(0);
                    if first_nonzero < 0 {
                        [-qdir[0], -qdir[1], -qdir[2]]
                    } else {
                        qdir
                    }
                };
                let span = d.projected_span();
                extent_groups
                    .entry((d.kind.clone(), qval, qdir))
                    .or_default()
                    .push((vi, di, span));
            } else {
                // Feature dim — key is sorted entity ids + kind + value.
                let mut sorted_ents = d.entities.clone();
                sorted_ents.sort_unstable();
                // Axial-view preference applies ONLY to diameters/radii (the
                // "dimension the hole where it shows as a circle" convention).
                // A length dim must never prefer its axial view — there its
                // span projects to zero and the callout is unreadable.
                // A hole pattern's location and pitch are dimensioned where the
                // holes read as circles too: the view along their axis.
                // A bore's POSITION too: it locates the hole's axis, which
                // only the view along the axis shows as a point (the circle's
                // centre); every other view shows the bore as two lines,
                // hidden ones inside the part (the linkage's FRONT ladder of
                // locations to dashed holes).
                let is_axial = matches!(
                    d.kind.as_str(),
                    "diameter"
                        | "radius"
                        | "hole_callout"
                        | "pcd"
                        | "location"
                        | "pitch"
                        | "position"
                ) && match (d.axis3, vdir) {
                    (Some(ax), Some(vd)) => dot3(ax, vd).abs() > 0.99,
                    _ => false,
                };
                let span = d.projected_span();
                entity_groups
                    .entry((sorted_ents, d.kind.clone(), qval))
                    .or_default()
                    .push((vi, di, span, is_axial));
            }
        }
    }

    // Build a removal set: (view_idx, dim_idx).
    let mut remove: std::collections::HashSet<(usize, usize)> = std::collections::HashSet::new();

    // Groups whose keeper may be moved to another view that reads it (Pass C):
    // a linear dimension kept by span alone, with its entries.
    let mut movable: Vec<(Vec<u32>, String, i64, Vec<(usize, usize, f64)>)> = Vec::new();

    // Entity groups: keep one per group.
    // How many dimensions each view states that no other view offers: a view
    // with none would otherwise be left with nothing of its own.
    let mut uncontested = vec![0usize; n_views];
    for entries in entity_groups.values() {
        if let [only] = entries.as_slice() {
            uncontested[only.0] += 1;
        }
    }
    for entries in extent_groups.values() {
        if let [only] = entries.as_slice() {
            uncontested[only.0] += 1;
        }
    }

    // Sheet height, for reading where the views' ink lies on the sheet, and
    // each view's visible ink indexed once (none without HLR provenance).
    let sheet_h = drawing.sheet().height();
    let ink_index: Vec<Option<super::layout::InkIndex>> = drawing
        .views
        .iter()
        .map(|v| super::layout::InkIndex::of(v, sheet_h))
        .collect();
    // Every feature group's entries (view, dimension), in a fixed order: the
    // ladder pass below reads where each was kept.
    let mut all_groups: Vec<((Vec<u32>, String, i64), Vec<(usize, usize)>)> = entity_groups
        .iter()
        .map(|(k, e)| (k.clone(), e.iter().map(|x| (x.0, x.1)).collect()))
        .collect();
    all_groups.sort_by(|a, b| a.0.cmp(&b.0));

    for ((ents, kind, qval), mut entries) in entity_groups {
        if entries.len() < 2 {
            continue;
        }
        let sized_here = kind == "length";
        let locates_or_sizes = matches!(kind.as_str(), "position" | "length");
        if entries.iter().all(|e| !e.3) && matches!(kind.as_str(), "position" | "length") {
            movable.push((
                ents,
                kind,
                qval,
                entries.iter().map(|e| (e.0, e.1, e.2)).collect(),
            ));
        }
        // Prefer the axial view for diameters/radii; among those, or if none
        // are axial, keep the view with the largest projected span. Tie → lowest
        // view index.
        let axial_idx = entries.iter().position(|e| e.3); // is_axial
        let keeper_view_idx = if let Some(ai) = axial_idx {
            entries[ai].0
        } else {
            // Largest span wins; tie -> smallest view index.
            entries.sort_by(|a, b| {
                b.2.partial_cmp(&a.2)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.0.cmp(&b.0))
            });
            let first = entries[0];
            // ...except that a feature's own SIZE (a height, a depth, a
            // width) goes to a view that would otherwise state NOTHING, when
            // that view shows it at the same length and nearer its outline.
            // Extension lines start at the view's outline, so a feature deep
            // inside a view is dimensioned by lines that touch nothing: the
            // NIST heatsink's boss height hung in the gap between FRONT and
            // RIGHT, while RIGHT -- where the boss stands at the edge --
            // carried no dimension at all.
            //
            // Only into a view with nothing else to state: its bands are
            // free. Moved into a view that has its own dimensions, sizes took
            // lanes those needed (CADGenBench 139: two 1.88 widths moved into
            // TOP and its overall 314 found no lane). And never a LOCATION:
            // locations of one datum belong together in one ladder
            // (CADGenBench 103: moved one by one, they piled twelve lanes deep
            // under RIGHT).
            let reach = |e: &(usize, usize, f64, bool)| -> f64 {
                drawing
                    .views
                    .get(e.0)
                    .and_then(|v| v.dimensions.get(e.1).map(|d| outline_reach(v, d)))
                    .unwrap_or(f64::INFINITY)
            };
            let nearer = sized_here
                .then(|| {
                    let first_reach = reach(&first);
                    entries
                        .iter()
                        .filter(|e| {
                            e.0 != first.0
                                && (e.2 - first.2).abs() <= SAME_SPAN_MM
                                && uncontested.get(e.0).copied() == Some(0)
                        })
                        .map(|e| (reach(e), e.0))
                        .filter(|(r, _)| *r < first_reach - SAME_SPAN_MM)
                        .min_by(|a, b| {
                            a.0.partial_cmp(&b.0)
                                .unwrap_or(std::cmp::Ordering::Equal)
                                .then(a.1.cmp(&b.1))
                        })
                })
                .flatten();
            let keeper = nearer.map_or(first.0, |(_, view)| view);
            // A location or a length is stated where its feature is
            // VISIBLE: when the view chosen above shows fewer of its ends on
            // visible ink of the faces it names than another view that reads
            // it at the same length, it goes there (ISO 129-1: dimension to
            // visible lines). Views without hidden-line provenance cannot
            // tell, and change nothing.
            let ink = |e: &(usize, usize, f64, bool)| -> Option<usize> {
                let v = drawing.views.get(e.0)?;
                super::layout::ends_on_visible_ink(
                    v,
                    sheet_h,
                    ink_index.get(e.0).and_then(Option::as_ref),
                    v.dimensions.get(e.1)?,
                )
            };
            let kept_ink = entries.iter().find(|e| e.0 == keeper).and_then(|e| ink(e));
            let seen_better = locates_or_sizes
                .then(|| {
                    let kept_span = entries.iter().find(|e| e.0 == keeper).map_or(0.0, |e| e.2);
                    entries
                        .iter()
                        .filter(|e| (e.2 - kept_span).abs() <= SAME_SPAN_MM)
                        .filter_map(|e| ink(e).map(|n| (n, e.0)))
                        .filter(|(n, _)| kept_ink.is_some_and(|k| *n > k))
                        .max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)))
                        .map(|(_, view)| view)
                })
                .flatten();
            seen_better.unwrap_or(keeper)
        };
        for (vi, di, _, _) in &entries {
            if *vi != keeper_view_idx {
                remove.insert((*vi, *di));
            }
        }
    }

    // Extent groups: keep the view with the largest projected span, tie → lowest
    // view index.
    for (_, mut entries) in extent_groups {
        if entries.len() < 2 {
            continue;
        }
        entries.sort_by(|a, b| {
            b.2.partial_cmp(&a.2)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.cmp(&b.0))
        });
        let keeper_view_idx = entries[0].0;
        for (vi, di, _) in &entries {
            if *vi != keeper_view_idx {
                remove.insert((*vi, *di));
            }
        }
    }

    // ── Pass C: a dimension that would print on another's lines ──────────────
    // Two different dimensions of one view whose intervals end within half a
    // millimetre of each other on paper (a boss located 48.9 from the datum and
    // a slot 49.18) are drawn with their extension lines on top of each other:
    // nobody can tell which number belongs to which line, and the sheet's
    // quality check reports them as bracketing the same interval. When another
    // view also reads one of them and has no such neighbour for it, it is
    // stated there instead -- moved, never dropped. Groups in a fixed order,
    // so the sheet is the same on every build.
    movable.sort_by(|a, b| (&a.0, &a.1, a.2).cmp(&(&b.0, &b.1, b.2)));
    for (_, _, _, entries) in &movable {
        let Some(&(kv, kd, _)) = entries.iter().find(|e| !remove.contains(&(e.0, e.1))) else {
            continue;
        };
        if !crowds_a_kept_interval(drawing, &remove, kv, kd) {
            continue;
        }
        let alternative = entries
            .iter()
            .filter(|e| e.0 != kv && !crowds_a_kept_interval(drawing, &remove, e.0, e.1))
            .max_by(|a, b| {
                a.2.partial_cmp(&b.2)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(b.0.cmp(&a.0))
            })
            .copied();
        if let Some((av, ad, _)) = alternative {
            remove.insert((kv, kd));
            remove.remove(&(av, ad));
        }
    }

    // ── Pass D: one ladder, one view ─────────────────────────────────────────
    keep_ladders_together(drawing, &all_groups, &ink_index, &mut remove);

    // Apply removals.
    for vi in 0..n_views {
        let mut di = 0_usize;
        drawing.views[vi].dimensions.retain(|_| {
            let r = !remove.contains(&(vi, di));
            di += 1;
            r
        });
    }
}

/// Pass D of [`dedup_dimensions_global`]: the lengths the station graph owes
/// from one datum along one axis are ONE ladder, stated in one view. Kept
/// group by group, a staircase's twelve risers were split seven in FRONT and
/// five in TOP -- two short stacks, neither an ordinate ladder (ten or more),
/// and the reader must look in two places for one baseline. Each ladder goes
/// to the view that can state the most of its members (ties: the view
/// already stating the most, then the lowest index); a member that view
/// cannot state stays where it was.
fn keep_ladders_together(
    drawing: &super::types::Drawing,
    groups: &[((Vec<u32>, String, i64), Vec<(usize, usize)>)],
    ink_index: &[Option<super::layout::InkIndex>],
    remove: &mut std::collections::HashSet<(usize, usize)>,
) {
    use std::collections::BTreeMap;
    let sheet_h = drawing.sheet().height();
    // (the datum plane's station along the axis, the axis) in hundredths of
    // a millimetre -> group indices. Only the station: the datum is a plane
    // square to the axis, and its recorded origin point lies wherever on it
    // the member's own face is.
    let mut ladders: BTreeMap<(i64, [i64; 3]), Vec<usize>> = BTreeMap::new();
    for (gi, (_, entries)) in groups.iter().enumerate() {
        let Some(d) = entries
            .first()
            .and_then(|&(vi, di)| drawing.views.get(vi)?.dimensions.get(di))
        else {
            continue;
        };
        let (Some(datum), Some(dir)) = (d.datum.as_ref(), d.dir3) else {
            continue;
        };
        if !super::station_graph::is_ladder_member(d) {
            continue;
        }
        let q = |v: f64| (v * 100.0).round() as i64;
        // The axis, either sense.
        let s = if dir.iter().find(|c| c.abs() > 1e-9).copied().unwrap_or(0.0) < 0.0 {
            -1.0
        } else {
            1.0
        };
        let axis = unit3_or_zero([s * dir[0], s * dir[1], s * dir[2]]);
        let key = (
            q(dot3(datum.origin, axis)),
            [q(axis[0]), q(axis[1]), q(axis[2])],
        );
        ladders.entry(key).or_default().push(gi);
    }
    // Which entries a view can state: they read there, with their feature
    // on visible ink when the view can tell -- measured once per entry.
    let seen: std::collections::HashMap<(usize, usize), bool> = ladders
        .values()
        .flatten()
        .flat_map(|&gi| groups[gi].1.iter().copied())
        .map(|e| {
            let ok = drawing.views.get(e.0).is_some_and(|view| {
                view.dimensions.get(e.1).is_some_and(|d| {
                    super::layout::ends_on_visible_ink(
                        view,
                        sheet_h,
                        ink_index.get(e.0).and_then(Option::as_ref),
                        d,
                    )
                    .map_or(true, |n| n > 0)
                })
            });
            (e, ok)
        })
        .collect();
    for members in ladders.values() {
        let kept_in = |gi: usize| -> Option<usize> {
            groups[gi]
                .1
                .iter()
                .find(|e| !remove.contains(e))
                .map(|e| e.0)
        };
        let kept: Vec<Option<usize>> = members.iter().map(|&gi| kept_in(gi)).collect();
        let mut views: Vec<usize> = kept.iter().flatten().copied().collect();
        views.sort_unstable();
        views.dedup();
        if views.len() < 2 {
            continue;
        }
        let n_views = drawing.views.len();
        let best = (0..n_views).max_by(|&a, &b| {
            // A member a view can state: it reads there, with its feature on
            // visible ink when the view can tell.
            let can = |v: usize| {
                members
                    .iter()
                    .filter(|&&gi| {
                        groups[gi]
                            .1
                            .iter()
                            .any(|e| e.0 == v && seen.get(e).copied().unwrap_or(false))
                    })
                    .count()
            };
            let has = |v: usize| kept.iter().filter(|k| **k == Some(v)).count();
            can(a)
                .cmp(&can(b))
                .then(has(a).cmp(&has(b)))
                .then(b.cmp(&a))
        });
        let Some(best) = best else {
            continue;
        };
        for (&gi, k) in members.iter().zip(&kept) {
            let Some(from) = *k else {
                continue;
            };
            if from == best {
                continue;
            }
            let Some(&to) = groups[gi].1.iter().find(|e| e.0 == best) else {
                continue;
            };
            for e in &groups[gi].1 {
                if e.0 == from {
                    remove.insert(*e);
                }
            }
            remove.remove(&to);
        }
    }
}

/// Two views show a dimension "at the same length" when its projected spans
/// differ by no more than this (view mm): numerical noise of the projection,
/// not a drafting tolerance.
const SAME_SPAN_MM: f64 = 1e-6;

/// How far inside its view a linear dimension's feature sits (paper mm): the
/// distance from the dimension's span, across its own direction, to the
/// nearer edge of the view's outline on the sides its lane can lie -- left or
/// right for an upright span, above or below for a level one. Zero for a
/// feature on the outline; the length of the gap its extension lines leave
/// untouched otherwise. A point callout or an oblique span has no lane side
/// and reaches nothing (`0.0`).
fn outline_reach(view: &super::types::ProjectedView, d: &Dimension2d) -> f64 {
    let dx = (d.a[0] - d.b[0]).abs();
    let dy = (d.a[1] - d.b[1]).abs();
    if (dx < 1e-6 && dy < 1e-6) || draws_aligned(d) {
        return 0.0;
    }
    let e = &view.extent;
    let inside = if dx >= dy {
        let y = 0.5 * (d.a[1] + d.b[1]);
        (y - e.min_y).min(e.max_y - y)
    } else {
        let x = 0.5 * (d.a[0] + d.b[0]);
        (x - e.min_x).min(e.max_x - x)
    };
    inside.max(0.0) * view.scale.abs()
}

/// How close (paper mm) the ends of two same-direction intervals of one view
/// may come before their extension lines read as one: the tolerance
/// `verify::check_redundant_dimensions` reports at.
const CROWDED_INTERVAL_MM: f64 = 0.5;

/// The paper interval of a linear dimension in its view: orientation
/// (`true` = horizontal) and its two ends. `None` for an angle, a radius and
/// a point callout.
fn paper_interval(view: &super::types::ProjectedView, d: &Dimension2d) -> Option<(bool, f64, f64)> {
    if d.kind == "angle" || d.kind == "radius" {
        return None;
    }
    let dx = (d.a[0] - d.b[0]).abs();
    let dy = (d.a[1] - d.b[1]).abs();
    if dx < 1e-6 && dy < 1e-6 {
        return None;
    }
    let s = view.scale.abs();
    Some(if dx >= dy {
        (true, d.a[0].min(d.b[0]) * s, d.a[0].max(d.b[0]) * s)
    } else {
        (false, d.a[1].min(d.b[1]) * s, d.a[1].max(d.b[1]) * s)
    })
}

/// Does dimension `di` of view `vi` end, at both ends, within
/// [`CROWDED_INTERVAL_MM`] of another dimension the view keeps (one not in
/// `removed`)?
fn crowds_a_kept_interval(
    drawing: &super::types::Drawing,
    removed: &std::collections::HashSet<(usize, usize)>,
    vi: usize,
    di: usize,
) -> bool {
    let Some(view) = drawing.views.get(vi) else {
        return false;
    };
    let Some((h, lo, hi)) = view
        .dimensions
        .get(di)
        .and_then(|d| paper_interval(view, d))
    else {
        return false;
    };
    view.dimensions.iter().enumerate().any(|(j, o)| {
        j != di
            && !removed.contains(&(vi, j))
            && paper_interval(view, o).is_some_and(|(oh, olo, ohi)| {
                oh == h
                    && (olo - lo).abs() < CROWDED_INTERVAL_MM
                    && (ohi - hi).abs() < CROWDED_INTERVAL_MM
            })
    })
}

/// Assemble a standard third-angle engineering drawing — Front, Top, Right —
/// of a solid, with the analytic dimensions auto-placed on each view (each view
/// carries only the callouts that READ in it; edge-on ones are dropped). The
/// result renders directly via `render_drawing_svg` / `render_drawing_dxf`.
/// This is the "automatic drawing" verb: solid in, dimensioned drawing out, no
/// human placement.
///
/// **Known defect, not fixed (Task 40).** The three view positions below are
/// HARDCODED for a 1:1 sheet and there is no fit check, so this function has
/// exactly the defect Task 40 closed in [`standard_drawing_hlr`]: at scale >= 2
/// it lays the views out as if the part were drawn 1:1 and runs them off the
/// drawing frame, and it accepts a `scale` that is NaN, zero or negative. It
/// was left alone because it has NO production caller — only
/// `drawing/layout.rs`'s test module, `tests/drawing_centerlines.rs` and
/// `tests/drawing_hlr.rs`, all at 1.0 — so moving its geometry would churn
/// three test fixtures for no product gain. Anything that wires this to a
/// caller-supplied scale must port `standard_drawing_hlr`'s guard and
/// `place_four_view` call first.
pub fn standard_drawing(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
    sheet: impl Into<super::types::Sheet>,
    scale: f64,
) -> Result<super::types::Drawing, super::projection::ProjectionError> {
    use super::projection::project_solid_view;
    use super::types::{Drawing, ViewSource};

    let mut drawing = Drawing::new("Auto Drawing", sheet);
    drawing.set_unit_notes(model.document_unit());
    let source = ViewSource::Part {
        part_id: part_uuid,
        solid_id,
    };
    // Third-angle layout: Top ABOVE Front, Right to the RIGHT of Front.
    let layout = [
        (ProjectionType::Front, "FRONT", [80.0, 110.0]),
        (ProjectionType::Top, "TOP", [80.0, 210.0]),
        (ProjectionType::Right, "RIGHT", [210.0, 110.0]),
    ];
    // A span shorter than ~0.5 model-units in a view is edge-on → drop it.
    let min_span = 0.5_f64;
    for (proj, name, pos) in layout {
        let mut view = project_solid_view(model, source.clone(), proj, name, pos, scale)?;
        view.dimensions = visible_dimensions(model, solid_id, proj, min_span);
        view.centerlines = super::centerlines::centerlines(model, solid_id, proj);
        view.thread_marks = super::thread_marks::view_thread_marks(model, solid_id, &view);
        drawing.add_view(view);
    }
    dedup_dimensions_global(&mut drawing);
    // `visible_dimensions` rewrote the records into the round-part and hole
    // conventions; record the callouts so the certificate re-measures them.
    let dims = super::arcs::drafting_dimensions(model, solid_id);
    drawing.round_part = super::round_part::detect_round_part(model, solid_id, &dims);
    drawing.hole_features =
        super::hole_features::detect_hole_features(model, solid_id, drawing.round_part.as_ref());
    count_equal_features(&mut drawing);
    Ok(drawing)
}

/// As [`standard_drawing`], but with HIDDEN-LINE REMOVAL: each view's edges are
/// split by the analytic raytrace eye into visible (solid `polylines`) and
/// occluded (dashed `hidden_polylines`). This is the mechanically-correct
/// drawing — an opaque part, not a see-through wireframe. The extent is kept
/// from the full wireframe so layout is unchanged. Sound: every visible/hidden
/// verdict is an exact ray↔surface test, never a rasterised z-buffer.
///
/// # Placement is computed, not assumed (Task 40)
///
/// This is the route `api-server/src/drawing_mgr.rs:1046` takes whenever a
/// caller supplies a `scale`. It used to stamp three HARDCODED sheet positions
/// (`[80,110] / [80,210] / [210,110]`) chosen for a 1:1 sheet and never look at
/// what the requested scale did to the views' footprints, so a 40 mm plate
/// asked for at 2:1 on A3 was laid out as if it were drawn 1:1 and ran off the
/// drawing frame — `verify_drawing` reported `ViewOutsideFrame`, and unless the
/// caller happened to run the quality gate the sheet shipped anyway.
///
/// Placement now comes from [`place_four_view`] at the REQUESTED scale — the
/// same function [`standard_drawing_auto`] reaches through
/// [`layout_four_view`], so there is exactly one placement algorithm on this
/// sheet, not two that can drift apart. There is no isometric on this route, so
/// the top-right quadrant is fed a zero extent and simply stays empty.
///
/// When the group does not fit, the sheet is REFUSED with
/// [`ProjectionError::ScaleDoesNotFitSheet`] naming the scale, the sheet and
/// the overflow in mm. Refusal — not a quietly reduced scale, which the title
/// block would then misreport as the scale that was asked for, and not an
/// off-sheet view left for the export gate to catch.
pub fn standard_drawing_hlr(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
    sheet: impl Into<super::types::Sheet>,
    scale: f64,
) -> Result<super::types::Drawing, super::projection::ProjectionError> {
    standard_drawing_hlr_with_projection(
        model,
        solid_id,
        part_uuid,
        sheet,
        scale,
        super::types::ProjectionAngle::Third,
    )
}

/// [`standard_drawing_hlr`] laid out first- or third-angle.
pub fn standard_drawing_hlr_with_projection(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
    sheet: impl Into<super::types::Sheet>,
    scale: f64,
    angle: super::types::ProjectionAngle,
) -> Result<super::types::Drawing, super::projection::ProjectionError> {
    // Hole recognition and round-part detection ask for this solid's
    // adjacency graph in every view and pass; build it once for the sheet.
    let _adjacency = crate::readable::adjacency::AdjacencyCacheScope::enter(model);
    use super::types::{Drawing, ViewSource};
    let sheet: super::types::Sheet = sheet.into();

    let mut drawing = Drawing::new("Auto Drawing (HLR)", sheet);
    drawing.projection = angle;
    drawing.set_unit_notes(model.document_unit());
    let source = ViewSource::Part {
        part_id: part_uuid,
        solid_id,
    };
    // A scale that is not a RATIO is refused before anything is projected.
    // This guard is not defensive padding — every degenerate value was measured
    // producing a sheet the quality gate certified CLEAN: NaN and -inf place
    // every view at `[NaN, NaN]` (every comparison against NaN is false, so no
    // rect is ever "outside" anything), and 0.0 collapses each view to a point
    // (a zero-area footprint is inside every frame). `verify_drawing` cannot
    // see any of them, so this is the only place they can be caught. See
    // [`ProjectionError::InvalidScale`] for the measurements.
    if !scale.is_finite() || scale <= 0.0 {
        return Err(super::projection::ProjectionError::InvalidScale {
            scale,
            reason: "it must be a finite number greater than zero",
        });
    }

    let specs = [
        (ProjectionType::Front, "FRONT"),
        (ProjectionType::Top, "TOP"),
        (ProjectionType::Right, "RIGHT"),
    ];
    let min_span = 0.5_f64;

    // Pass 1 — unit-scale extents, exactly as `standard_drawing_auto` does it.
    // `ProjectedView::extent` is model-space (`project_solid_view` folds the
    // UNSCALED projected points), so one cheap projection per view yields the
    // footprint at any scale; the placement multiplies by `scale`. Projection
    // only — the HLR raytrace is the expensive half and it runs once, in pass 2.
    let mut extents = [super::types::ViewExtent::default(); 3];
    for (slot, (proj, name)) in extents.iter_mut().zip(specs) {
        let v = super::projection::project_solid_view(model, source, proj, name, [0.0, 0.0], 1.0)?;
        *slot = v.extent;
    }
    let [fe, te, re] = extents;
    // No isometric cell on this route: a zero extent (`ViewExtent::default`)
    // leaves the right column and top row sized by the real views and the
    // top-right quadrant empty.
    let no_iso = super::types::ViewExtent::default();
    // The gaps between the views must hold their dimension lanes, as on the
    // automatic route (`dimension_band_gaps`). With the fixed gap, a plate's
    // five hole locations under TOP ran down into FRONT -- "40.00" and
    // "60.00" printed inside its geometry. The views are not built yet, so
    // the lanes are measured on probes carrying the same analytic dimension
    // table each view is about to draw; bore diameters are left out (a table
    // row or a callout states them, never a stacked dimension).
    let bores = super::arcs::closed_bore_faces(model, solid_id);
    let (vgap, hgap) = {
        let mut probe = Drawing::new("band probe", sheet);
        for (proj, name) in specs {
            let mut v = super::projection::project_solid_view(
                model,
                source,
                proj,
                name,
                [0.0, 0.0],
                scale,
            )?;
            v.dimensions = visible_dimensions(model, solid_id, proj, min_span);
            probe.add_view(v);
        }
        dedup_dimensions_global(&mut probe);
        count_equal_features(&mut probe);
        dimension_band_gaps(&probe.views, &bores, angle, sheet.lettering())
    };
    let placement = place_four_view(&sheet, fe, te, re, no_iso, scale, angle, vgap, hgap);
    // A finite, positive scale can still be too large to MEASURE against: at
    // `1e308` the guard above passes and `1e308 * 80` is `inf`, so the overrun
    // is not a number. Reporting that as a fit failure would print "by inf mm"
    // and — over JSON, where `serde_json` renders a non-finite `f64` as `null`
    // — hand a client a refusal whose measurement field is empty. An
    // unmeasurable overrun is not a measurement, so it joins the other unusable
    // scales rather than pretending to be a fit verdict.
    if !placement.overflow_is_measurable() {
        return Err(super::projection::ProjectionError::InvalidScale {
            scale,
            reason: "the view arrangement it produces has no finite size on this sheet",
        });
    }
    if !placement.fits() {
        return Err(super::projection::ProjectionError::ScaleDoesNotFitSheet {
            scale,
            sheet: sheet.label(),
            overflow_x_mm: placement.overflow_x_mm,
            overflow_y_mm: placement.overflow_y_mm,
        });
    }

    // Pass 2 — build the placed, scaled views. `positions` is `[front, top,
    // right, iso]`; zipping against the three specs drops the unused iso slot.
    for ((proj, name), pos) in specs.into_iter().zip(placement.positions) {
        drawing.add_view(build_hlr_view(
            model, solid_id, source, proj, name, pos, scale, min_span, None, None,
        )?);
    }
    // The part's holes first: the dedup asks them whether two diameters that
    // print on one circle are two holes.
    let dims = super::arcs::drafting_dimensions(model, solid_id);
    let bore_faces = super::arcs::closed_bore_faces(model, solid_id);
    drawing.round_part = super::round_part::detect_round_part(model, solid_id, &dims);
    drawing.hole_features =
        super::hole_features::detect_hole_features(model, solid_id, drawing.round_part.as_ref());
    dedup_dimensions_global(&mut drawing);

    // ── Hole table (Task 17, fix round 1) ─────────────────────────────────────
    // Same three lines `standard_drawing_auto` runs, for the same reason and in
    // the same order (after the global dedup, so entity merging is stable, with
    // the `bore_face_ids` material-side qualifier keeping the part's own OD out
    // of the table).
    //
    // This route is not a lesser drawing: `drawing_mgr::part_drawing` sends
    // every explicit-`scale` request here. Omitting the table made its sheets of
    // bored parts silently incomplete — a shop reader is handed three views of a
    // part with a hole and no schedule saying what to drill. That was invisible
    // while the sheet certificate only audited the ink that IS present; once it
    // also audits the model against the sheet (`certify_drawing`'s live-side
    // walk) those bores read `omitted` and the sheet refuses at export, which is
    // the certificate telling the truth about a sheet that was always
    // incomplete. The fix is to table the bores, not to lower the bar.
    attach_hole_table_from_dims(&dims, &bore_faces, &mut drawing);
    // A freeform outline (an aerofoil) is stated by its ordinate table.
    super::profile_table::attach_profile_table(model, solid_id, &mut drawing);
    super::round_part::add_pitch_circles(&mut drawing);
    count_equal_features(&mut drawing);

    Ok(drawing)
}

/// De-clutter projected circles: a revolved part draws a ring per band, so the
/// TOP view stacks dozens of concentric circles. Dedupe exact coincidents, then
/// for each CONCENTRIC group (same centre) cap the rings to the largest 3 +
/// smallest 2 (envelope + throat/bore). Circles at DIFFERENT centres (a bolt
/// pattern — same radius, scattered) are all kept.
fn select_circles(
    mut circles: Vec<super::types::ProjectedCircle>,
) -> Vec<super::types::ProjectedCircle> {
    use std::collections::{BTreeMap, HashSet};
    let q = |v: f64| (v * 10.0).round() as i64;
    let mut seen: HashSet<(i64, i64, i64)> = HashSet::new();
    let mut groups: BTreeMap<(i64, i64), Vec<super::types::ProjectedCircle>> = BTreeMap::new();
    // Of two rings too close to part, the smaller is drawn, whichever came first.
    circles.sort_by(|a, b| a.r.total_cmp(&b.r));
    for c in circles {
        let key = (q(c.cx), q(c.cy), q(c.r));
        if seen.insert(key) {
            groups.entry((key.0, key.1)).or_default().push(c);
        } else if let Some(g) = groups.get_mut(&(key.0, key.1)) {
            // Coincident duplicate: keep ONE drawn circle but MERGE the entity
            // identity — dropping the duplicate's face_ids would sever the
            // link from a coaxial feature's rim back to its face.
            if let Some(kept) = g.iter_mut().find(|k| q(k.r) == key.2) {
                for f in &c.face_ids {
                    if !kept.face_ids.contains(f) {
                        kept.face_ids.push(*f);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    for (_, mut g) in groups {
        if g.len() > 5 {
            g.sort_by(|a, b| b.r.partial_cmp(&a.r).unwrap_or(std::cmp::Ordering::Equal));
            out.extend(g.iter().take(3).cloned());
            out.extend(g.iter().rev().take(2).cloned());
        } else {
            out.extend(g);
        }
    }
    out
}

/// As [`select_circles`], for [`super::types::ProjectedEllipse`] (Fix 2): a
/// revolved part's ISO view stacks concentric ellipses the same way its TOP
/// view stacks concentric circles, so the same de-clutter applies — grouped
/// by projected centre, capped to the 3 largest + 2 smallest by semi-major
/// axis (the ellipse's analogue of radius).
fn select_ellipses(
    mut ellipses: Vec<super::types::ProjectedEllipse>,
) -> Vec<super::types::ProjectedEllipse> {
    use std::collections::{BTreeMap, HashSet};
    let q = |v: f64| (v * 10.0).round() as i64;
    let mut seen: HashSet<(i64, i64, i64, i64)> = HashSet::new();
    let mut groups: BTreeMap<(i64, i64), Vec<super::types::ProjectedEllipse>> = BTreeMap::new();
    ellipses.sort_by(|a, b| a.rx.total_cmp(&b.rx).then(a.ry.total_cmp(&b.ry)));
    for e in ellipses {
        let key = (q(e.cx), q(e.cy), q(e.rx), q(e.ry));
        if seen.insert(key) {
            groups.entry((key.0, key.1)).or_default().push(e);
        } else if let Some(g) = groups.get_mut(&(key.0, key.1)) {
            if let Some(kept) = g.iter_mut().find(|k| q(k.rx) == key.2 && q(k.ry) == key.3) {
                for f in &e.face_ids {
                    if !kept.face_ids.contains(f) {
                        kept.face_ids.push(*f);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    for (_, mut g) in groups {
        if g.len() > 5 {
            g.sort_by(|a, b| b.rx.partial_cmp(&a.rx).unwrap_or(std::cmp::Ordering::Equal));
            out.extend(g.iter().take(3).cloned());
            out.extend(g.iter().rev().take(2).cloned());
        } else {
            out.extend(g);
        }
    }
    out
}

/// Build one HLR view: wireframe (for extent + placement), edges split
/// into visible / hidden by the raytrace eye, plus auto dimensions and
/// centerlines. Shared by [`standard_drawing_hlr`] and
/// [`standard_drawing_auto`].
fn build_hlr_view(
    model: &BRepModel,
    solid_id: SolidId,
    source: super::types::ViewSource,
    proj: ProjectionType,
    name: &str,
    pos: [f64; 2],
    scale: f64,
    min_span: f64,
    dimensions: Option<Vec<Dimension2d>>,
    extent: Option<super::types::ViewExtent>,
) -> Result<super::types::ProjectedView, super::projection::ProjectionError> {
    let mut view = hlr_view_geometry(model, solid_id, source, proj, name, pos, scale, extent)?;
    // Dimensions are in VIEW space, so a caller that already found them for
    // this view (the sheet plan, at unit scale) hands them over instead of
    // finding them again; an undimensioned view (the pictorial) passes none.
    view.dimensions =
        dimensions.unwrap_or_else(|| visible_dimensions(model, solid_id, proj, min_span));
    Ok(view)
}

/// A view ADDED to an existing sheet (`POST /api/drawings/{id}/views`, and
/// the timeline replay of that event): drawn exactly as the sheet's own views
/// are -- hidden-line removed with occluded edges dashed, true circles and
/// ellipses, per-edge lineage, centre lines -- not as the bare wireframe
/// [`super::projection::project_solid_view`] gives. An isometric is the
/// sheet's pictorial: its visible edges, with the shaded raster the sheet's
/// own isometric carries.
///
/// It carries NO dimensions. A sheet's dimensions are deduplicated across its
/// views when it is made ([`dedup_dimensions_global`]), so each feature is
/// stated once, where it reads best; an added view re-deriving them would
/// state every feature a second time.
pub fn added_view(
    model: &BRepModel,
    source: super::types::ViewSource,
    proj: ProjectionType,
    name: impl Into<String>,
    pos: [f64; 2],
    scale: f64,
) -> Result<super::types::ProjectedView, super::projection::ProjectionError> {
    let solid_id = match source {
        super::types::ViewSource::Part { solid_id, .. } => solid_id,
    };
    let name: String = name.into();
    let mut view = hlr_view_geometry(model, solid_id, source, proj, &name, pos, scale, None)?;
    if matches!(proj, ProjectionType::Isometric) {
        view.shaded_raster = shaded_iso_raster(model, solid_id, view.extent, scale);
    }
    view.canonicalize();
    Ok(view)
}

/// The line work of one HLR view (everything [`build_hlr_view`] draws except
/// the dimensions).
#[allow(clippy::too_many_arguments)]
fn hlr_view_geometry(
    model: &BRepModel,
    solid_id: SolidId,
    source: super::types::ViewSource,
    proj: ProjectionType,
    name: &str,
    pos: [f64; 2],
    scale: f64,
    extent: Option<super::types::ViewExtent>,
) -> Result<super::types::ProjectedView, super::projection::ProjectionError> {
    use super::projection::{project_solid_view, project_solid_view_shell, DEFAULT_CURVE_SAMPLES};
    use super::visibility::project_solid_edges_visibility_occ;

    // The plain projection's line work is replaced below by the hidden-line
    // result; only its extent (of every edge, visible or not) is kept. A
    // caller that already projected this view (the sheet plan, at unit
    // scale -- the extent is in view space) hands the extent over instead.
    let mut view = match extent {
        Some(extent) => {
            let mut view = project_solid_view_shell(source, proj, name, pos, scale);
            view.extent = extent;
            view
        }
        None => project_solid_view(model, source, proj, name, pos, scale)?,
    };
    let edges =
        project_solid_edges_visibility_occ(model, solid_id, proj, DEFAULT_CURVE_SAMPLES, true)?;
    if matches!(proj, ProjectionType::Isometric) {
        // The isometric is a PICTORIAL reference: the shaded solid with its
        // VISIBLE edges inked on it, and no hidden lines (the isometric
        // convention). It used to ink every edge, hidden ones as solid lines
        // too -- to dodge an all-dashed rim that chord-midpoint occlusion
        // probes once gave curved edges -- so the far side of every bore and
        // pocket was drawn through the shading: an X-ray, not a solid (found
        // looking at a benchmark sheet). Curved edges are probed on the curve
        // now ([`super::visibility`]), so the iso takes the true HLR split
        // and drops the hidden set.
        view.polylines = edges.visible;
        view.polyline_sources = edges.visible_sources;
        view.hidden_polylines = Vec::new();
        view.circles = select_circles(edges.circles);
        view.hidden_circles = Vec::new();
        view.ellipses = select_ellipses(edges.ellipses);
        view.hidden_ellipses = Vec::new();
    } else {
        view.polylines = edges.visible;
        view.polyline_sources = edges.visible_sources;
        view.hidden_polylines = edges.hidden;
        view.circles = select_circles(edges.circles);
        view.hidden_circles = select_circles(edges.hidden_circles);
        view.ellipses = select_ellipses(edges.ellipses);
        view.hidden_ellipses = select_ellipses(edges.hidden_ellipses);
    }
    view.centerlines = super::centerlines::centerlines(model, solid_id, proj);
    view.thread_marks = super::thread_marks::view_thread_marks(model, solid_id, &view);
    Ok(view)
}

/// The pixel size `(width, height)` of the shaded pictorial of a view of
/// unit-scale extent `iso_extent` drawn at `scale`.
fn iso_raster_px(iso_extent: super::types::ViewExtent, scale: f64) -> (usize, usize) {
    // Sheet-space cell size (mm). Guard against a degenerate/edge-on extent.
    let w_mm = (iso_extent.width() * scale).max(1.0);
    let h_mm = (iso_extent.height() * scale).max(1.0);

    // ~8 px/mm gives a crisp cell (≈200 DPI) without a bloated payload; clamp
    // the long side so a large sheet's iso cell can't emit a multi-MB PNG.
    const PX_PER_MM: f64 = 8.0;
    const MAX_SIDE: usize = 640;
    const MIN_SIDE: usize = 32;
    let mut px_w = (w_mm * PX_PER_MM).round() as usize;
    let mut px_h = (h_mm * PX_PER_MM).round() as usize;
    let longest = px_w.max(px_h);
    if longest > MAX_SIDE {
        let s = MAX_SIDE as f64 / longest as f64;
        px_w = ((px_w as f64) * s).round() as usize;
        px_h = ((px_h as f64) * s).round() as usize;
    }
    (px_w.max(MIN_SIDE), px_h.max(MIN_SIDE))
}

/// How finely to mesh the solid for a shaded picture `px_w` x `px_h` pixels
/// of `iso_extent` (view units): no finer than the picture can show. The
/// chord is half of what one pixel covers on the part and an edge may run
/// eight pixels -- below a pixel nothing is visible. Meshing the picture at
/// the kernel's default (0.1 mm edges) took 20 s on a 130 mm turned part
/// (CADGenBench 109) for a 204 x 640 pixel cell.
fn raster_tessellation(
    iso_extent: super::types::ViewExtent,
    px_w: usize,
    px_h: usize,
) -> crate::tessellation::TessellationParams {
    let per_px =
        (iso_extent.width() / px_w.max(1) as f64).max(iso_extent.height() / px_h.max(1) as f64);
    let fine = crate::tessellation::TessellationParams::default();
    if !(per_px.is_finite() && per_px > 0.0) {
        return fine;
    }
    crate::tessellation::TessellationParams {
        chord_tolerance: fine.chord_tolerance.max(0.5 * per_px),
        max_edge_length: fine.max_edge_length.max(8.0 * per_px),
        ..fine
    }
}

/// Render the deterministic SHADED-SOLID isometric raster for the pictorial
/// cell. The image REPLACES the wireframe line work in the SVG/PDF output so a
/// shop reader sees a recognizable solid, not see-through HLR edges.
///
/// The camera is the render module's canonical isometric — the SAME
/// (−1,1,−1)/√3 direction and right/up basis the wireframe [`ProjectionType::
/// Isometric`] projection uses. Both are now derived from the one shared
/// definition `render::camera_basis(CanonicalView::Isometric)`, so they share
/// the octant camera and the page axes `right = (1,1,0)/√2`,
/// `up = (−1,1,2)/√6` exactly — the shaded solid lands in the same pose the
/// wireframe occupies (drawing-iso-mismatch fix: the arms previously used
/// independent iso bases and disagreed by an octant).
///
/// The PNG's pixel aspect ratio is matched to the cell's sheet-space geometry
/// rect (`iso_extent × scale`) so the placed `<image>` is not stretched; the
/// rasterizer preserves the part's own aspect and letterboxes onto the white
/// (sheet-coloured) background, which is invisible on the page.
///
/// Deterministic: fixed camera + default tessellation + PNG/base64 encode, no
/// time-based seeds — the same solid yields byte-identical output.
fn shaded_iso_raster(
    model: &BRepModel,
    solid_id: SolidId,
    iso_extent: super::types::ViewExtent,
    scale: f64,
) -> Option<super::types::ShadedRaster> {
    use crate::render::{render_solid_lit, CanonicalView, RenderMode, RenderOptions};
    use crate::tessellation::TessellationParams;
    use base64::{engine::general_purpose::STANDARD, Engine as _};

    let (px_w, px_h) = iso_raster_px(iso_extent, scale);

    let opts = RenderOptions {
        width: px_w,
        height: px_h,
        view: CanonicalView::Isometric,
        mode: RenderMode::Shaded,
        tessellation: raster_tessellation(iso_extent, px_w, px_h),
    };
    // Key light for the pictorial (Varun: "lights have to be used properly").
    // The default HEADLIGHT lambert collapses an iso cube to one uniform gray
    // (|n·view| = 1/√3 on all three visible faces). This fixed oblique key —
    // high and behind-left, unit ≈ (−0.37, −0.56, 0.74) — steps the three
    // face families to clearly distinct values (top brightest), with the
    // 0.25 ambient floor keeping every face readable. Deterministic constant;
    // only this presentation path uses it (render_solid stays headlight).
    let key_light = Vector3::new(-0.4, -0.6, 0.8).normalize().ok()?;
    let t_render = std::time::Instant::now();
    let frame = render_solid_lit(model, solid_id, key_light, &opts)?;
    if draw_profile_enabled() {
        eprintln!(
            "[draw-profile]   shaded iso raster {px_w}x{px_h}: {:.1} ms",
            t_render.elapsed().as_secs_f64() * 1e3
        );
    }
    let png = frame.to_png().ok()?;
    Some(super::types::ShadedRaster {
        png_base64: STANDARD.encode(&png),
        px_width: frame.width,
        px_height: frame.height,
    })
}

/// Snap a fill scale down to the nearest ISO 5455 recommended scale (the
/// 1-2-5 series: 50:1 ... 2:1, 1:1, 1:2 ... 1:200), so a sheet is drawn at a
/// scale a shop reads with a scale rule -- never 1:1.33 or 2.5:1.
fn snap_scale(s: f64) -> f64 {
    for &v in ISO_SCALES.iter() {
        if s >= v - 1e-9 {
            return v;
        }
    }
    s.max(0.005)
}

/// The next ISO A-series size up (A4 -> A3 -> ... -> A0); none past A0 or
/// for a custom sheet.
fn larger_size(size: &super::types::SheetSize) -> Option<super::types::SheetSize> {
    use super::types::SheetSize::*;
    match size {
        A4 => Some(A3),
        A3 => Some(A2),
        A2 => Some(A1),
        A1 => Some(A0),
        A0 | Custom { .. } => None,
    }
}

/// The next ISO A-series sheet up, laid the same way up as `sheet`.
fn larger_sheet(sheet: &super::types::Sheet) -> Option<super::types::Sheet> {
    larger_size(&sheet.size).map(|size| super::types::Sheet::new(size, sheet.orientation))
}

/// Pick the smallest ISO sheet whose drawing area comfortably suits a
/// part of the given largest dimension (mm), matching common drafting
/// practice (small parts on A4, growing to A0). The fill scale then sizes
/// the part within the chosen sheet.
fn pick_sheet(max_dim: f64) -> super::types::SheetSize {
    use super::types::SheetSize::*;
    if max_dim <= 90.0 {
        A4
    } else if max_dim <= 180.0 {
        A3
    } else if max_dim <= 360.0 {
        A2
    } else if max_dim <= 700.0 {
        A1
    } else {
        A0
    }
}

/// Compute the fill scale and a CENTERED 2×2 placement for the standard
/// four-view sheet:
///
/// ```text
///   TOP    ISO
///   FRONT  RIGHT
/// ```
///
/// Top is directly above Front (shared centre-x), Right is level with
/// Front (shared centre-y) — proper third angle — and the isometric
/// pictorial fills the otherwise-empty top-right quadrant. Each view is
/// centred in its grid cell; the group is centred in the drawing area
/// with room reserved for dimensions. Returns `(scale, [front, top,
/// right, iso] position_mm)`.
fn layout_four_view(
    sheet: &super::types::Sheet,
    fe: super::types::ViewExtent,
    te: super::types::ViewExtent,
    re: super::types::ViewExtent,
    ie: super::types::ViewExtent,
    angle: super::types::ProjectionAngle,
) -> (f64, [[f64; 2]; 4]) {
    let letters = sheet.lettering();
    let (vgap, hgap) = (letters.row_gap(), letters.column_gap());
    layout_four_view_gap(sheet, fe, te, re, ie, angle, vgap, hgap)
}

/// [`layout_four_view`] with the gap between the two view rows given: the
/// automatic route widens it past the standard one when the upper view's stacked
/// dimension band needs more ([`dimension_band_vgap`]).
fn layout_four_view_gap(
    sheet: &super::types::Sheet,
    fe: super::types::ViewExtent,
    te: super::types::ViewExtent,
    re: super::types::ViewExtent,
    ie: super::types::ViewExtent,
    angle: super::types::ProjectionAngle,
    vgap: f64,
    hgap: f64,
) -> (f64, [[f64; 2]; 4]) {
    let scale = fill_scale_four_view(sheet, fe, te, re, ie, vgap, hgap);
    (
        scale,
        place_four_view(sheet, fe, te, re, ie, scale, angle, vgap, hgap).positions,
    )
}

/// The gap the two view rows need so the upper view's BELOW dimension band
/// (its horizontal dimensions, stacked a lane pitch apart from the
/// stand-off) and the lower view's title both fit — never
/// less than the lettering's row gap — and the gap between the view columns, which must hold
/// a hole callout's leader; returns `(vgap, hgap)`.
///
/// The least gap was sized for two stacked dimensions. A hole pattern adds a location and
/// a pitch per direction, a round part an OD, a bore and a PCD; with more than
/// two the fixed gap put the third dimension on the FRONT view's title and
/// the fourth inside FRONT's geometry (found by looking at a three-pattern
/// plate). `views` are the orthographic views with their deduplicated
/// dimensions; `tabled` the bore faces whose diameter the hole table states
/// (those are not inked in the stack).
///
/// Which views own the gaps depends on the projection `angle`
/// ([`core_cell`]). A view's lanes run left of it and below it under either
/// angle. Third angle puts TOP over FRONT and RIGHT right of FRONT: TOP's
/// lower lanes are between the rows, RIGHT's left lanes between the columns,
/// and FRONT's and TOP's left lanes have the sheet's left margin. First angle
/// reflects the block: FRONT and RIGHT are the upper row, so THEIR lower lanes
/// are between the rows, and FRONT and TOP are the right-hand column, so
/// THEIR left lanes are between the columns, beside RIGHT and the isometric.
/// Sized the third-angle way, a first-angle weld-neck flange's face view had
/// its Ø102, Ø74 and PCD Ø125 unplaced on every sheet the search tried, and
/// the sheet came out on A2 at 1:2 filling 8% of the paper (a demo sheet,
/// 2026-11-19).
pub(crate) fn dimension_band_gaps(
    views: &[super::types::ProjectedView],
    tabled: &std::collections::HashSet<u32>,
    angle: super::types::ProjectionAngle,
    letters: super::lettering::Lettering,
) -> (f64, f64) {
    // How deep each view's lanes run when it has the room it wants, measured
    // by the layout's own placement (so a chain that shares one lane counts
    // once). The views are probes at 1:1; lane depth is paper millimetres and
    // changes with the final scale only where labels start or stop fitting
    // their spans.
    let depth = |proj: ProjectionType| -> (f64, f64) {
        views
            .iter()
            .find(|v| v.projection == proj)
            .map_or((0.0, 0.0), |v| {
                super::layout::dimension_band_depths(v, tabled, letters)
            })
    };
    let (front, top, right) = (
        depth(ProjectionType::Front),
        depth(ProjectionType::Top),
        depth(ProjectionType::Right),
    );
    // Between the rows: the upper view's lanes, the lower view's title, and
    // whatever of the lower row's own lanes will not fit under it (those go
    // above their view: `layout::place_dimensions_routed`). The row gap
    // holds three lanes: the third line sits a stand-off and two pitches
    // below the upper view, clear of the lower view's title glyphs.
    // (upper row, lower row) lower-lane depths and (right column, left
    // column) left-lane depths, as the angle arranges the views.
    let ((upper, lower), (right_column, left_column)) = match angle {
        super::types::ProjectionAngle::Third => {
            ((top.0, front.0.max(right.0)), (right.1, front.1.max(top.1)))
        }
        super::types::ProjectionAngle::First => {
            ((front.0.max(right.0), top.0), (front.1.max(top.1), right.1))
        }
    };
    let spill_below = (lower - letters.dimension_margin()).max(0.0);
    let vgap = (upper + letters.band_to_title() + spill_below)
        .clamp(letters.row_gap(), letters.widest_gap());
    // Between the columns: the right-hand view's lanes on its left, and
    // whatever of the left column's lanes will not fit beside it (those go to
    // the right of their view). The gap is not widened for a hole callout's
    // leader: widening it shrank a flange sheet's scale to 0.75; the leader's
    // shoulder row is routed around the neighbouring views instead.
    let spill_left = (left_column - letters.dimension_margin()).max(0.0);
    let hgap = (right_column + BAND_TO_VIEW_MM + spill_left)
        .clamp(letters.column_gap(), letters.widest_gap());
    (vgap, hgap)
}

/// Paper kept free right of the right-hand column when the views are moved
/// right ([`room_for_left_lanes`]): a leader's shoulder and its callout, in
/// the small lettering.
const RIGHT_LEADER_ROOM_MM: f64 = 40.0;

/// Move the four views right, all together (so every projection line is
/// kept), when the lanes left of the leftmost views need more paper than the
/// centred arrangement leaves them and the sheet has paper to spare on the
/// right. The arrangement is centred for its views, not for their
/// dimensions: on a part with a tall location ladder the outer lanes hit the
/// frame, and the dimensions there went unplaced (CADGenBench 124: the
/// locations 27.5, 28.5 and 10 "not dimensioned") while 150 mm of the sheet
/// stood empty right of the isometric.
///
/// `extents` are the views' unit-scale extents `[front, top, right, iso]`,
/// `positions` their placed origins, `left_bands` the depth of the left lanes
/// of FRONT, TOP and RIGHT.
fn room_for_left_lanes(
    sheet: &super::types::Sheet,
    extents: &[super::types::ViewExtent],
    scale: f64,
    mut positions: [[f64; 2]; 4],
    left_bands: &[f64],
) -> [[f64; 2]; 4] {
    let (ml, mr, _, _) = super::svg::frame_margins();
    let (frame_x0, frame_x1) = (ml, sheet.width() - mr);
    // Sheet x-extent of view `i`.
    let span = |i: usize| -> Option<(f64, f64)> {
        let e = extents.get(i)?;
        let p = positions.get(i)?;
        Some((p[0] + e.min_x * scale, p[0] + e.max_x * scale))
    };
    let spans: Vec<(f64, f64)> = (0..positions.len()).filter_map(span).collect();
    let Some(left_edge) = spans.iter().map(|s| s.0).reduce(f64::min) else {
        return positions;
    };
    let Some(right_edge) = spans.iter().map(|s| s.1).reduce(f64::max) else {
        return positions;
    };
    // The lanes that matter are those of the views in the leftmost column.
    let need = (0..3)
        .filter(|&i| span(i).is_some_and(|s| s.0 - left_edge < 1.0))
        .filter_map(|i| left_bands.get(i).copied())
        .fold(0.0_f64, f64::max);
    // A little air between the outermost lane's text and the frame.
    let short = need + 1.0 - (left_edge - frame_x0);
    let spare = frame_x1 - sheet.lettering().run(RIGHT_LEADER_ROOM_MM) - right_edge;
    let shift = short.min(spare);
    if shift > 0.0 && shift.is_finite() {
        for p in &mut positions {
            p[0] += shift;
        }
    }
    positions
}

/// From the outermost ink of a view's left-hand lanes to the view beside it.
const BAND_TO_VIEW_MM: f64 = 4.0;
/// A part whose dimensions need more than the standard gaps is drawn so its
/// largest view is at least this long on paper, when a sheet up to two sizes
/// larger allows it.
const MIN_BUSY_VIEW_PAPER_MM: f64 = 60.0;

/// How much SHORTER than [`four_view_area`]'s height the view group must be
/// for the bottom row's dimension band to stay clear of the title block.
///
/// `verify_drawing` expands a dimensioned view's footprint by
/// [`Lettering::dimension_margin`](super::lettering::Lettering) BELOW its geometry (the standoff +
/// stacking + text that `svg::render_dimensions` actually draws there), but
/// the layout's bottom pad only reserves `pad_bottom` above the title-block
/// band — a 4 mm shortfall. The group is CENTRED in the area, so exactly HALF
/// of whatever vertical slack is left lands below it; the group must therefore
/// clear the area by TWICE the shortfall.
///
/// This is why the automatic route never tripped over it: its `0.9` fill
/// factor leaves it 10% of slack, which swallows 8 mm on every sheet size. A
/// route whose scale is DICTATED has no such slack, and a 10 mm box at 8.75:1
/// on A3 was measured landing its FRONT/RIGHT dimension band on the title
/// block while the raw group still "fitted" — `ViewOverlapsTitleBlock`, which
/// is exactly the class of lie this task exists to stop.
///
/// Left/right need no equivalent because the left pad already EQUALS the
/// dimension margin, so `g_w <= avail_w` is sufficient there.
fn bottom_dim_shortfall(letters: super::lettering::Lettering) -> f64 {
    2.0 * (letters.dimension_margin() - letters.pad_bottom())
}

/// The usable drawing area for the 2×2 arrangement — `(x0, y0, width,
/// height)` in sheet mm — with the frame margins, the left/bottom dimension
/// pads, the title-block band and any notes standing above it already deducted.
///
/// Single source of truth for both the fill-scale computation
/// ([`fill_scale_four_view`]) and the explicit-scale fit check
/// ([`place_four_view`]), so a scale that is REPORTED as fitting and a group
/// that is PLACED as fitting can never be measured against different areas.
fn four_view_area(sheet: &super::types::Sheet) -> (f64, f64, f64, f64) {
    let w = sheet.width();
    let h = sheet.height();
    let (ml, mr, mt, mb) = super::svg::frame_margins();
    let (_tb_w, tb_h) = super::svg::title_block_size(&sheet.size);

    let letters = sheet.lettering();

    let avail_x0 = ml + letters.dimension_margin();
    let avail_x1 = w - mr;
    let avail_y0 = mt;
    // The three general notes stand above the title block of a narrow sheet.
    let notes = if super::layout::notes_lift(&sheet.size, w - ml - mr) > 0.0 {
        super::layout::notes_band(3, letters)
    } else {
        0.0
    };
    let avail_y1 = h - mb - tb_h - notes - letters.pad_bottom();
    (
        avail_x0,
        avail_y0,
        (avail_x1 - avail_x0).max(10.0),
        (avail_y1 - avail_y0).max(10.0),
    )
}

/// Unit-scale column and row spans of the 2×2 arrangement:
/// `(left_w, right_w, top_h, bot_h)`.
///
/// Left column = max(Front, Top) width; right column = max(Right, Iso).
/// Top row height = max(Top, Iso); bottom row = max(Front, Right).
fn four_view_spans(
    fe: super::types::ViewExtent,
    te: super::types::ViewExtent,
    re: super::types::ViewExtent,
    ie: super::types::ViewExtent,
) -> (f64, f64, f64, f64) {
    let (fw, fh) = (fe.width(), fe.height());
    let (tw, th) = (te.width(), te.height());
    let (rw, rh) = (re.width(), re.height());
    let (iw, ih) = (ie.width(), ie.height());
    (fw.max(tw), rw.max(iw), th.max(ih), fh.max(rh))
}

/// The FILL scale: the largest ladder scale at which the 2×2 arrangement
/// still leaves a 10% breathing margin inside [`four_view_area`]. Used by the
/// automatic route, which is free to choose the scale.
fn fill_scale_four_view(
    sheet: &super::types::Sheet,
    fe: super::types::ViewExtent,
    te: super::types::ViewExtent,
    re: super::types::ViewExtent,
    ie: super::types::ViewExtent,
    vgap: f64,
    hgap: f64,
) -> f64 {
    let (_avail_x0, _avail_y0, avail_w, avail_h) = four_view_area(sheet);
    let (left_w, right_w, top_h, bot_h) = four_view_spans(fe, te, re, ie);

    let unit_w = (left_w + right_w).max(1e-6);
    let unit_h = (top_h + bot_h).max(1e-6);
    let s_w = (avail_w - hgap) / unit_w;
    let s_h = (avail_h - vgap) / unit_h;
    let mut scale = 0.9 * s_w.min(s_h);
    if !scale.is_finite() {
        scale = 1.0;
    }
    // Gaps wider than the sheet leave no room for the views at all: that is
    // the smallest scale, never 1:1 (which laid a busy small part's views
    // out over the title block and off the top of an A4).
    snap_scale(scale.max(0.0))
}

/// Where the four views sit at a GIVEN scale, and by how much the group
/// overruns the usable drawing area.
struct FourViewPlacement {
    /// `[front, top, right, iso]` sheet positions in mm.
    positions: [[f64; 2]; 4],
    /// Millimetres by which the group is wider than [`four_view_area`]'s
    /// width; `0.0` when it fits.
    overflow_x_mm: f64,
    /// Millimetres by which the group is taller than [`four_view_area`]'s
    /// height; `0.0` when it fits.
    overflow_y_mm: f64,
}

impl FourViewPlacement {
    /// True when the arrangement is entirely inside the usable drawing area.
    ///
    /// Deliberately `<= 0.0` rather than `!(> 0.0)`: a NaN overrun is not a
    /// fit. See [`overrun`] for why a NaN can reach here at all.
    fn fits(&self) -> bool {
        self.overflow_x_mm <= 0.0 && self.overflow_y_mm <= 0.0
    }

    /// True when both overruns are real numbers a caller could act on.
    ///
    /// `fits()` already answers "no" for a NaN or infinite overrun, but "no"
    /// is not the whole answer: the caller must not then REPORT that overrun
    /// as a measured overflow. This separates "it overruns by 462 mm" from
    /// "the overrun is not a number", which are different things to tell a
    /// client and are refused with different typed errors.
    fn overflow_is_measurable(&self) -> bool {
        self.overflow_x_mm.is_finite() && self.overflow_y_mm.is_finite()
    }
}

/// A core view's cell centre under `angle`. `xy` is its THIRD-angle cell
/// centre in the 2×2 core block `core = (x0, y0, x1, y1)` (sheet mm, y down).
/// First angle reflects the block through its centre: FRONT and TOP trade
/// rows, and the FRONT/TOP column trades sides with RIGHT/ISO — the view from
/// above lands below FRONT, the view from the right to its left. Every view
/// is centred in its cell and the reflection maps cells onto cells, so cell
/// sizes, gaps and the fit are unchanged.
fn core_cell(
    angle: super::types::ProjectionAngle,
    xy: (f64, f64),
    core: (f64, f64, f64, f64),
) -> (f64, f64) {
    match angle {
        super::types::ProjectionAngle::Third => xy,
        super::types::ProjectionAngle::First => (core.0 + core.2 - xy.0, core.1 + core.3 - xy.1),
    }
}

/// Place the four views CENTERED in the drawing area at the supplied scale:
///
/// ```text
///   TOP    ISO
///   FRONT  RIGHT
/// ```
///
/// Top is directly above Front (shared centre-x), Right is level with
/// Front (shared centre-y) — proper third angle — and the isometric
/// pictorial fills the otherwise-empty top-right quadrant. Each view is
/// centred in its grid cell; the group is centred in the drawing area
/// with room reserved for dimensions.
///
/// A route that OWNS its scale ([`standard_drawing_auto`]) reaches this
/// through [`layout_four_view`], which picks the fill scale first. A route
/// whose scale is DICTATED by the caller ([`standard_drawing_hlr`]) calls it
/// directly and reads [`FourViewPlacement::fits`] — the overflow is the
/// measured refusal reason, not a guess.
///
/// A three-view route passes a ZERO extent for `ie`: `max` then leaves the
/// right column and top row sized by the real views, and the top-right
/// quadrant simply stays empty.
fn place_four_view(
    sheet: &super::types::Sheet,
    fe: super::types::ViewExtent,
    te: super::types::ViewExtent,
    re: super::types::ViewExtent,
    ie: super::types::ViewExtent,
    scale: f64,
    angle: super::types::ProjectionAngle,
    vgap: f64,
    hgap: f64,
) -> FourViewPlacement {
    let h = sheet.height();
    let (avail_x0, avail_y0, avail_w, avail_h) = four_view_area(sheet);
    let (left_w, right_w, top_h, bot_h) = four_view_spans(fe, te, re, ie);

    let lw = left_w * scale;
    let rwc = right_w * scale;
    let trh = top_h * scale;
    let brh = bot_h * scale;
    let g_w = lw + hgap + rwc;
    let g_h = trh + vgap + brh;
    let gx = avail_x0 + 0.5 * (avail_w - g_w);
    let gy = avail_y0 + 0.5 * (avail_h - g_h);

    // Cell origins (top-left, sheet coords y down).
    let left_cx = gx + 0.5 * lw;
    let right_cx = gx + lw + hgap + 0.5 * rwc;
    let top_cy = gy + 0.5 * trh;
    let bot_cy = gy + trh + vgap + 0.5 * brh;

    // A view of extent `e` centred on (cx, cy): top-left at
    // (cx − e.w·s/2, cy − e.h·s/2).
    let place = |cx: f64, cy: f64, e: super::types::ViewExtent| -> [f64; 2] {
        let xtl = cx - 0.5 * e.width() * scale;
        let ytl = cy - 0.5 * e.height() * scale;
        // Invert the render transform: sheet_x = pos.x + min_x·s,
        // sheet_y_top = (h − pos.y) − max_y·s.
        [xtl - e.min_x * scale, h - ytl - e.max_y * scale]
    };
    FourViewPlacement {
        // Third angle: FRONT bottom-left, TOP top-left, RIGHT bottom-right,
        // ISO top-right. First angle reflects the block through its centre.
        positions: {
            let c = |x: f64, y: f64| core_cell(angle, (x, y), (gx, gy, gx + g_w, gy + g_h));
            let ((fx, fy), (tx, ty)) = (c(left_cx, bot_cy), c(left_cx, top_cy));
            let ((rx, ry), (ix, iy)) = (c(right_cx, bot_cy), c(right_cx, top_cy));
            [
                place(fx, fy, fe),
                place(tx, ty, te),
                place(rx, ry, re),
                place(ix, iy, ie),
            ]
        },
        overflow_x_mm: overrun(g_w, avail_w),
        overflow_y_mm: overrun(g_h, avail_h - bottom_dim_shortfall(sheet.lettering())),
    }
}

/// By how much `need` exceeds `have`, in mm; `0.0` when it fits.
///
/// NOT `(need - have).max(0.0)`: `f64::max` returns the OTHER operand when one
/// is NaN, so a NaN difference would be laundered into `0.0` — "it fits" — and
/// [`FourViewPlacement::fits`] would wave a NaN sheet through. A NaN difference
/// is not a fit, it is an unanswerable question, so it propagates and `fits()`
/// (whose `<= 0.0` is false for NaN) refuses. `standard_drawing_hlr` rejects
/// non-finite scales before it ever gets here; this keeps the arithmetic itself
/// from being the weak link if a future caller does not.
fn overrun(need: f64, have: f64) -> f64 {
    let d = need - have;
    if d > 0.0 || d.is_nan() {
        d
    } else {
        0.0
    }
}

/// Fully automatic standard drawing: picks the sheet size and fill scale
/// from the part's size, lays the three third-angle views out CENTERED in
/// the drawing area with room for dimensions, and renders them with HLR +
/// auto dimensions + centerlines. This is what "right-click → drawing"
/// uses so a small part fills a small sheet instead of floating in a
/// corner of an oversized one.
pub fn standard_drawing_auto(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
) -> Result<super::types::Drawing, super::projection::ProjectionError> {
    standard_drawing_auto_with_projection(
        model,
        solid_id,
        part_uuid,
        super::types::ProjectionAngle::Third,
    )
}

/// [`standard_drawing_auto`] laid out first- or third-angle.
///
/// The sheet and its scale are chosen by SEARCH over (sheet, ISO 5455 scale)
/// pairs, starting from the size ladder's sheet. The ladder's sheet is built
/// as the smallest ISO sheet for the part's size at the fill scale (larger
/// only when a busy part's views would be too small to read:
/// [`SheetChoice::Auto`]); when that sheet is short of PAPER (a dimension
/// found no room, or the hole table no free paper: [`short_of_paper`]) it is
/// redrawn up to two sizes larger at no larger scale
/// ([`SheetChoice::Capped`]). Then every pair the views -- SECTION A-A
/// included -- fit at EXACTLY that scale with free paper beside them for the
/// sheet's hole and ordinate tables ([`SheetShape::fits`]) is considered
/// (with the pictorial one ISO step smaller where its full-scale cell is
/// what keeps the views off a sheet: [`SheetShape::candidate`]), and the
/// most preferred one ([`SheetShape::preference`]: a legible
/// sheet that is not mostly empty paper, then the smaller sheet, then the
/// larger scale; full size only breaks a tie) is drawn at its exact
/// scale ([`SheetChoice::Exact`]) when it is preferred over the ladder's
/// sheet or that sheet is still short of paper. It replaces the ladder's
/// sheet only when it is no worse in any count of [`SheetScore`] and better
/// by those counts or, on equal counts, by preference ([`takes_over`]): the
/// result is never worse than the ladder's. When the best sheet then still
/// has layout errors or is short of paper, the next sheet up is drawn too
/// ([`escape_candidate`]); when it is still mostly empty paper, the same
/// sheet at a larger scale ([`SheetShape::fuller`]) -- each taken only by
/// [`takes_over`].
///
/// So the search draws three sheets more than the ladder did, at most -- the
/// second only for a sheet with errors or short of paper, the third only for
/// one left mostly empty. A view's
/// line work, dimensions and pictorial depend on the part and direction
/// only, so every sheet after the first places copies of the first one's
/// views ([`build_sheet`]).
///
/// Found by looking at sheets: a DN50 weld-neck flange came out at 1:2 on A2
/// with its views filling 8% of the paper (the fill scale keeps a 10% margin
/// and snaps DOWN, so a part that fits at 0.98 is drawn at 0.5, and SECTION
/// A-A re-fitted every view the same way), and earlier an A3 gear-pump body
/// whose hole table was printed over its FRONT view and an A2 crank whose
/// location ladders ran into the frame.
pub fn standard_drawing_auto_with_projection(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
    angle: super::types::ProjectionAngle,
) -> Result<super::types::Drawing, super::projection::ProjectionError> {
    standard_drawing_auto_with_options(model, solid_id, part_uuid, angle, None)
}

/// [`standard_drawing_auto_with_options`] with its locations measured the way
/// `scheme` says ([`super::location_scheme`]). When the part cannot take the
/// scheme the sheet is the one drawn without it, and
/// [`Drawing::location_scheme`](super::types::Drawing::location_scheme) keeps
/// the scheme and says why.
pub fn standard_drawing_auto_with_scheme(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
    angle: super::types::ProjectionAngle,
    orientation: Option<super::types::SheetOrientation>,
    scheme: Option<&super::location_scheme::LocationScheme>,
) -> Result<super::types::Drawing, super::projection::ProjectionError> {
    searched_sheet(model, solid_id, part_uuid, angle, orientation, scheme)
}

/// [`standard_drawing_auto_with_projection`] with the paper's orientation
/// chosen or left to the search.
///
/// `None`: the search tries every size both ways up (landscape first) and
/// keeps the better by its ranking ([`SheetShape::preference`]): the other
/// way up is taken for a smaller sheet, for a sheet it fills where the first
/// leaves it mostly empty, or for a larger ISO scale on the same size -- never
/// for the same size at the same scale (its printable area differs by about a
/// percent, which is no reason to turn the paper). A tall part, a shaft
/// standing on end, so goes on a portrait sheet. `Some(o)`: an engineer's or
/// agent's choice, kept like an explicit size is -- every sheet the search
/// draws is laid `o`.
pub fn standard_drawing_auto_with_options(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
    angle: super::types::ProjectionAngle,
    orientation: Option<super::types::SheetOrientation>,
) -> Result<super::types::Drawing, super::projection::ProjectionError> {
    searched_sheet(model, solid_id, part_uuid, angle, orientation, None)
}

fn searched_sheet(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
    angle: super::types::ProjectionAngle,
    orientation: Option<super::types::SheetOrientation>,
    scheme: Option<&super::location_scheme::LocationScheme>,
) -> Result<super::types::Drawing, super::projection::ProjectionError> {
    use super::types::SheetOrientation;
    let home = orientation.unwrap_or(SheetOrientation::Landscape);
    let orientations: Vec<SheetOrientation> = match orientation {
        Some(o) => vec![o],
        None => vec![SheetOrientation::Landscape, SheetOrientation::Portrait],
    };
    // A view's hidden lines depend on the part and the direction only, so a
    // sheet rebuilt at another scale or on other paper reuses them instead of
    // redrawing all four views (a gear-class sheet went from 4.5 s to 30 s
    // without this); the part's adjacency graph is built once for all.
    let _visibility = super::visibility::VisibilityCacheScope::enter(model);
    // The section's plane cut likewise (part 109: 15 s a cut, twice a sheet).
    let _sections = super::section_view::SectionCacheScope::enter(model);
    let _adjacency = crate::readable::adjacency::AdjacencyCacheScope::enter(model);
    let prof = draw_profile_enabled();
    let report = |d: &super::types::Drawing, s: &SheetScore, t: std::time::Instant| {
        if prof {
            let scale = d.views.first().map_or(0.0, |v| v.scale);
            // A pictorial drawn at its own scale in the views' arrangement.
            let pictorial = d
                .views
                .iter()
                .filter(|v| v.projection == ProjectionType::Isometric)
                .map(|v| v.scale)
                .find(|&p| {
                    p < scale - 1e-12
                        && (d.sections.is_empty()
                            || matches!(
                                section_slot_rule(&d.sheet_size),
                                SectionSlotRule::FifthSlot
                            ))
                })
                .map_or(String::new(), |p| format!(" (pictorial {p})"));
            eprintln!(
                "[draw-profile] sheet {} at {scale}{pictorial}: {} unplaced, {} table collisions, {} layout errors, utilization {:.3} ({:.1} ms)",
                d.sheet().describe(),
                s.unplaced,
                s.table,
                s.errors,
                s.utilization,
                t.elapsed().as_secs_f64() * 1e3
            );
            // What each built sheet falls short by, per kind: which layout
            // errors and which dimensions found no room.
            let quality = super::verify::verify_drawing(d);
            for issue in quality
                .issues
                .iter()
                .filter(|i| i.severity == super::verify::Severity::Error)
            {
                eprintln!("[draw-profile]   error {:?}: {}", issue.kind, issue.message);
            }
            let placed: std::collections::HashSet<(usize, String)> =
                super::layout::compute_layout(d)
                    .dimensions
                    .iter()
                    .map(|pd| {
                        let id = super::layout::base_dim_id(&pd.dim_id);
                        (pd.owner_view, id.to_string())
                    })
                    .collect();
            // A location or size the hole table states is not owed a place
            // (as `sheet_shortfall_and_utilization` counts).
            let tabled = super::layout::tabled_face_ids(d);
            for (vi, v) in d.views.iter().enumerate() {
                for dim in &v.dimensions {
                    let by_table = matches!(dim.kind.as_str(), "position" | "diameter")
                        && !dim.entities.is_empty()
                        && dim.entities.iter().all(|e| tabled.contains(e));
                    if !by_table && !placed.contains(&(vi, dim.id.clone())) {
                        eprintln!(
                            "[draw-profile]   not placed {} {} {} '{}'",
                            v.name, dim.id, dim.kind, dim.label
                        );
                    }
                }
            }
        }
    };
    let plan = plan_sheet(model, solid_id, part_uuid, angle, scheme)?;
    let t = std::time::Instant::now();
    let mut views = Vec::new();
    let seed = build_sheet(
        model,
        solid_id,
        part_uuid,
        angle,
        &plan,
        SheetChoice::Auto(home),
        &mut views,
    )?;
    let seed_score = SheetScore::of(&seed);
    report(&seed, &seed_score, t);
    let shape = SheetShape::of(&seed, &plan, angle, orientations);
    let seed_scale = seed.views.first().map_or(1.0, |v| v.scale);

    // The size ladder's sheet, exactly as it was chosen before the search:
    // a seed short of paper is redrawn up to two ISO sizes larger at no
    // larger scale; the first redraw that is not short of paper is taken,
    // else the one with the fewest (unplaced, table collisions, errors).
    // Every (sheet, scale, pictorial scale) drawn so far: the search does not
    // draw one twice.
    let mut built = vec![(seed.sheet(), seed_scale, seed_scale)];
    let mut ladder = (seed, seed_score);
    if short_of_paper(seed_score.shortfall()) {
        let mut sheet = ladder.0.sheet();
        for _ in 0..2 {
            let Some(next) = larger_sheet(&sheet) else {
                break;
            };
            sheet = next;
            let t = std::time::Instant::now();
            let roomier = build_sheet(
                model,
                solid_id,
                part_uuid,
                angle,
                &plan,
                SheetChoice::Capped(next, seed_scale),
                &mut views,
            )?;
            let s = SheetScore::of(&roomier);
            report(&roomier, &s, t);
            let roomier_scale = roomier.views.first().map_or(seed_scale, |v| v.scale);
            built.push((roomier.sheet(), roomier_scale, roomier_scale));
            let enough = !short_of_paper(s.shortfall());
            if enough || s.shortfall() < ladder.1.shortfall() {
                ladder = (roomier, s);
            }
            if enough {
                break;
            }
        }
    }

    // The search: the most preferred (sheet, scale) the views fit, drawn
    // at exactly that scale, replaces the ladder's sheet when it is no worse
    // in any count and better by its counts or its preference.
    let ladder_scale = ladder.0.views.first().map_or(1.0, |v| v.scale);
    // Preferences of built sheets are read off their measured utilization;
    // a candidate's estimate only chooses which one to build.
    // The ladder draws its pictorial at the views' scale.
    let ladder_pref =
        shape.preference(&ladder.0.sheet(), ladder_scale, false, ladder.1.utilization);
    let ladder_sheet = ladder.0.sheet();
    search_sheets(
        &shape,
        (ladder.0, ladder.1, ladder_pref, ladder_sheet, ladder_scale),
        &mut built,
        |c| {
            let t = std::time::Instant::now();
            let d = build_sheet(
                model,
                solid_id,
                part_uuid,
                angle,
                &plan,
                SheetChoice::Exact(c.sheet, c.scale, c.pictorial),
                &mut views,
            )?;
            let s = SheetScore::of(&d);
            report(&d, &s, t);
            Ok((d, s))
        },
    )
}

/// The automatic sheet on paper and at a scale the caller CHOSE: the same
/// views, dimensions, tables, section and certificate claims
/// [`standard_drawing_auto`] draws, laid out on `sheet` at exactly `scale`
/// ("put this drawing on A2", "A1 at 1:2").
///
/// Nothing is searched and nothing is silently shrunk: when the four views at
/// `scale`, with the room their dimension lanes need between them, do not fit
/// the sheet's drawing area, the call is refused with
/// [`ProjectionError::ScaleDoesNotFitSheet`](super::projection::ProjectionError::ScaleDoesNotFitSheet),
/// naming the overflow in millimetres; a `scale` that is not a ratio is
/// refused with `InvalidScale`. [`largest_scale_on_sheet`] names the scale
/// that would fit. Dimensions that then find no room among the placed views
/// are reported by the sheet's own checks (`verify_drawing`, the certificate's
/// `not_dimensioned`), as on any sheet.
pub fn standard_drawing_on_sheet(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
    angle: super::types::ProjectionAngle,
    sheet: super::types::Sheet,
    scale: f64,
) -> Result<super::types::Drawing, super::projection::ProjectionError> {
    standard_drawing_on_sheet_with_scheme(model, solid_id, part_uuid, angle, sheet, scale, None)
}

/// [`standard_drawing_on_sheet`] with its locations measured the way `scheme`
/// says, as [`standard_drawing_auto_with_scheme`] does.
pub fn standard_drawing_on_sheet_with_scheme(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
    angle: super::types::ProjectionAngle,
    sheet: super::types::Sheet,
    scale: f64,
    scheme: Option<&super::location_scheme::LocationScheme>,
) -> Result<super::types::Drawing, super::projection::ProjectionError> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err(super::projection::ProjectionError::InvalidScale {
            scale,
            reason: "it must be a finite number greater than zero",
        });
    }
    let _visibility = super::visibility::VisibilityCacheScope::enter(model);
    let _sections = super::section_view::SectionCacheScope::enter(model);
    let _adjacency = crate::readable::adjacency::AdjacencyCacheScope::enter(model);
    let plan = plan_sheet(model, solid_id, part_uuid, angle, scheme)?;
    let placement = plan.placement_on(&sheet, scale, angle);
    if !placement.overflow_is_measurable() {
        return Err(super::projection::ProjectionError::InvalidScale {
            scale,
            reason: "the view arrangement it produces has no finite size on this sheet",
        });
    }
    if !placement.fits() {
        return Err(super::projection::ProjectionError::ScaleDoesNotFitSheet {
            scale,
            sheet: sheet.describe(),
            overflow_x_mm: placement.overflow_x_mm,
            overflow_y_mm: placement.overflow_y_mm,
        });
    }
    let mut views = Vec::new();
    build_sheet(
        model,
        solid_id,
        part_uuid,
        angle,
        &plan,
        SheetChoice::Exact(sheet, scale, scale),
        &mut views,
    )
}

/// The largest ISO 5455 scale at which the automatic sheet's four views fit
/// `sheet` ([`standard_drawing_on_sheet`] accepts it); `None` when not even
/// the smallest does.
pub fn largest_scale_on_sheet(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
    angle: super::types::ProjectionAngle,
    sheet: super::types::Sheet,
    scheme: Option<&super::location_scheme::LocationScheme>,
) -> Result<Option<f64>, super::projection::ProjectionError> {
    let _adjacency = crate::readable::adjacency::AdjacencyCacheScope::enter(model);
    let plan = plan_sheet(model, solid_id, part_uuid, angle, scheme)?;
    Ok(ISO_SCALES
        .iter()
        .copied()
        .find(|&s| plan.placement_on(&sheet, s, angle).fits()))
}

/// The search after the size ladder: which sheets to `build` and which to
/// keep. First the most preferred pair -- the smallest sheet, at the largest
/// scale the views fit it ([`SheetShape::candidate`]); then, when the best
/// sheet so far still has layout errors or is short of paper, more room
/// ([`escape_candidate`]); then, when it is still mostly empty paper, the
/// same sheet at a larger scale ([`SheetShape::fuller`]). A built sheet replaces the best only by
/// [`takes_over`], never worse than the ladder's sheet in any count.
/// `ladder` is `(sheet, score, preference, sheet size, scale)`.
fn search_sheets<D, E>(
    shape: &SheetShape,
    ladder: (D, SheetScore, Preference, super::types::Sheet, f64),
    built: &mut Vec<(super::types::Sheet, f64, f64)>,
    mut build: impl FnMut(SheetCandidate) -> Result<(D, SheetScore), E>,
) -> Result<D, E> {
    let (ladder_sheet, ladder_score, ladder_pref, ladder_size, ladder_scale) = ladder;
    let mut best = (
        ladder_sheet,
        ladder_score,
        ladder_pref,
        ladder_size,
        ladder_scale,
    );
    let mut try_one = |c: SheetCandidate,
                       built: &mut Vec<(super::types::Sheet, f64, f64)>,
                       best: &mut (D, SheetScore, Preference, super::types::Sheet, f64)|
     -> Result<(), E> {
        let (d, s) = build(c)?;
        built.push((c.sheet, c.scale, c.pictorial));
        let pref = shape.preference(
            &c.sheet,
            c.scale,
            c.pictorial < c.scale - 1e-12,
            s.utilization,
        );
        if takes_over(&ladder_score, (&best.1, best.2), (&s, pref)) {
            *best = (d, s, pref, c.sheet, c.scale);
        }
        Ok(())
    };
    if let Some(c) = shape.candidate(
        ladder_scale,
        ladder_pref,
        short_of_paper(ladder_score.shortfall()),
        built,
    ) {
        try_one(c, built, &mut best)?;
    }
    // Mostly empty paper: the same sheet at a larger scale, BEFORE any larger
    // sheet is tried. A sheet's layout errors are often two dimensions whose
    // lines fall within half a millimetre of each other at a small scale, and
    // a larger scale parts them on the paper already chosen. Trying more
    // paper first drew NIST FTC 09 (a 190 x 279 mm plate) on A0 at 1:1: its
    // seed, A1 at 1:2, filled 5 % of the sheet with two such errors; the next
    // size up at the largest scale it holds cleared them, and A1 at 1:1 --
    // the same cure on half the paper -- was never drawn.
    if best.2 .0 == EMPTY_TIER {
        if let Some(c) = shape.fuller(&best.3, best.4, built) {
            try_one(c, built, &mut best)?;
        }
    }
    // The largest scale the next size holds, and when that is no better the one
    // under it: a part drawn 1:2 on A2 was 2:1 on A1 with five errors, and 1:1
    // on A1, which had none, was never drawn (part 000012, 2026-12-28).
    for _ in 0..2 {
        let before = best.3;
        let Some(c) = escape_candidate(shape, &best.3, best.4, &best.1, built) else {
            break;
        };
        try_one(c, built, &mut best)?;
        if best.3 != before || best.2 .0 != EMPTY_TIER {
            break;
        }
    }
    // Still mostly empty paper: the same sheet at a larger scale.
    if best.2 .0 == EMPTY_TIER {
        if let Some(c) = shape.fuller(&best.3, best.4, built) {
            try_one(c, built, &mut best)?;
        }
    }
    Ok(best.0)
}

/// More room for a sheet with layout errors -- its text does not fit the
/// views -- or short of paper ([`short_of_paper`]: a dimension found no
/// room, Varun 11-21's "shortage of paper"): the next larger sheet, at the largest scale it holds the views at
/// ([`SheetShape::roomier`]), taken only with fewer errors ([`takes_over`]).
/// "Smallest sheet" (Varun 11-21) puts parts on smaller paper, and a part
/// drawn 1:2 on A3 had nine dimension texts over its views where 1:1 on A1
/// had none. Tried AFTER the most preferred pair: built in its place, it
/// drew NIST CTC 03 on A0 at 1:2 where A1 at 1:2 (never built) was the
/// smaller sheet. `None` for a sheet without errors that is not short.
fn escape_candidate(
    shape: &SheetShape,
    sheet: &super::types::Sheet,
    scale: f64,
    score: &SheetScore,
    built: &[(super::types::Sheet, f64, f64)],
) -> Option<SheetCandidate> {
    (score.errors > 0 || short_of_paper(score.shortfall()))
        .then(|| shape.roomier(sheet, scale, built))
        .flatten()
}

/// Does a built `candidate` replace the `best` sheet so far? Only when it is
/// no worse than the `seed` in any count (a sheet that trades one shortfall
/// for another is not taken: the result is never worse than the size
/// ladder's sheet), and better than `best` by its counts or, on equal
/// counts, by drafting preference.
fn takes_over(
    seed: &SheetScore,
    best: (&SheetScore, Preference),
    candidate: (&SheetScore, Preference),
) -> bool {
    candidate.0.no_worse_than(seed)
        && (candidate.0.counts(), candidate.1) < (best.0.counts(), best.1)
}

/// A sheet is short of paper when a dimension found no room or its hole
/// table has no free paper ([`sheet_shortfall`]'s first two counts).
fn short_of_paper(short: (usize, usize, usize)) -> bool {
    short.0 > 0 || short.1 > 0
}

/// How good a built sheet is: what it falls short by ([`sheet_shortfall`])
/// and how much of the paper its views fill.
#[derive(Debug, Clone, Copy)]
struct SheetScore {
    errors: usize,
    unplaced: usize,
    table: usize,
    utilization: f64,
}

impl SheetScore {
    fn of(drawing: &super::types::Drawing) -> Self {
        let ((unplaced, table, errors), utilization) = sheet_shortfall_and_utilization(drawing);
        Self {
            errors,
            unplaced,
            table,
            utilization,
        }
    }

    /// `(unplaced, table collisions, errors)`, as [`sheet_shortfall`].
    fn shortfall(&self) -> (usize, usize, usize) {
        (self.unplaced, self.table, self.errors)
    }

    /// Lexicographic badness: layout errors, then unplaced dimensions, then
    /// hole-table collisions.
    fn counts(&self) -> (usize, usize, usize) {
        (self.errors, self.unplaced, self.table)
    }

    /// No count is higher than `other`'s, and the views do not go from
    /// filling the sheet to leaving it mostly empty (the quality check's
    /// `SheetUnderutilized`): a sheet that trades one shortfall for another
    /// is not taken over the seed.
    fn no_worse_than(&self, other: &Self) -> bool {
        let min = super::verify::MIN_UTILIZATION;
        self.errors <= other.errors
            && self.unplaced <= other.unplaced
            && self.table <= other.table
            && !(self.utilization < min && other.utilization >= min)
    }
}

/// Drafting preference of a (sheet, scale), lower is better: `(tier, sheet
/// rank, -scale, turned, -utilization, not full size)` -- "smallest sheet, well filled"
/// (Varun 11-21). Tier 0: the views fill at least the under-utilization
/// threshold, legibly; tier 1: the same with the pictorial drawn a scale
/// smaller than the views ([`SheetShape::candidate`]); tier 2
/// ([`EMPTY_TIER`]): mostly empty paper, or too small to read. A part is
/// never moved up a sheet only to fill paper (Varun 11-21, on a Ø80 hub
/// that a fill target would have drawn 2:1 on A2 rather than 1:1 on A3):
/// only a sheet left mostly empty, or one short of paper, loses. Within a tier
/// the smaller sheet, then the fuller one (on one sheet: the larger ISO
/// scale), and full size only breaks an exact tie. Paper is not spent to
/// draw a part full size (the bench drew 8 of 18 parts 1:1 on A0, filling
/// 5-34 %), nor only to fill it: a 30 mm part drawn 2:1 on A4 is not redrawn
/// 5:1 on A3.
///
/// The rank is the SIZE's (A4 both ways up ranks before A3 both ways up), and
/// on one size the larger ISO scale comes first; only then does the
/// orientation count -- `turned`, laid the other way up from the search's own
/// (landscape, or the one asked for) -- and only then utilization: at one
/// scale the two ways up differ in printable area by about a percent, and the
/// fuller-looking one would otherwise turn every sheet that fits both ways.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
struct Preference(u8, u8, f64, u8, f64, u8);

/// The tier of a sheet left mostly empty, or drawn too small to read.
const EMPTY_TIER: u8 = 2;

/// A (sheet, exact scale) worth building, with the scale its pictorial is
/// drawn at (the views' scale, or one ISO step smaller).
#[derive(Debug, Clone, Copy)]
struct SheetCandidate {
    sheet: super::types::Sheet,
    scale: f64,
    pictorial: f64,
    preference: Preference,
}

/// `e` scaled by `k` about the view's origin: the extent a view drawn at `k`
/// times the sheet's scale takes, in the sheet's unit-scale terms.
fn scaled_extent(e: super::types::ViewExtent, k: f64) -> super::types::ViewExtent {
    super::types::ViewExtent {
        min_x: e.min_x * k,
        min_y: e.min_y * k,
        max_x: e.max_x * k,
        max_y: e.max_y * k,
    }
}

/// The ISO 5455 scale one step below `scale`; `None` below the smallest.
fn next_smaller_scale(scale: f64) -> Option<f64> {
    ISO_SCALES.iter().copied().find(|&s| s < scale - 1e-12)
}

/// One view of a (sheet, scale) arrangement, as [`SheetShape::arrangement`]
/// places it: its name, its extent in the sheet's unit-scale terms, its
/// position, and the scale its title states.
struct PlacedShapeView {
    name: &'static str,
    extent: super::types::ViewExtent,
    position: [f64; 2],
    own_scale: f64,
}

/// The views of a sheet at unit scale, the gaps between them and the tables
/// it prints, as the seed sheet laid them out: what decides whether they fit
/// a sheet at a scale, with free paper for the tables, and how much of it
/// they fill, without building it.
struct SheetShape {
    angle: super::types::ProjectionAngle,
    /// FRONT, TOP, RIGHT, ISOMETRIC.
    core: [super::types::ViewExtent; 4],
    /// The room the probe views' lanes need, in either lettering.
    lanes: PerLettering<LaneRoom>,
    /// SECTION A-A's extent and the gaps the section re-layout uses, when
    /// the part is sectioned.
    section: Option<(super::types::ViewExtent, PerLettering<(f64, f64)>)>,
    max_dim: f64,
    /// The hole table and the ordinate table, in the order the layout places
    /// them, each with the name of the view its "under the view" slot hangs
    /// from ([`super::layout::table_papers`]). Tables are lettering: the same
    /// paper at every scale, and on every sheet of one lettering.
    tables: PerLettering<Vec<(super::layout::TablePaper, Option<String>)>>,
    /// The general notes ([`super::layout::note_texts`]).
    notes: Vec<String>,
    /// The ways up the search lays each size, its own first: landscape then
    /// portrait, or only the orientation an engineer or agent asked for.
    orientations: Vec<super::types::SheetOrientation>,
}

/// Every view placed at `positions` (sheet mm, the renderers' convention: y
/// up from the sheet's bottom) leaves its title room above it inside the
/// frame. The fill layouts keep 10% of the paper spare, which always held a
/// title; a sheet drawn at an exact scale can fill the area to the
/// millimetre, and a 1:1 box on A4 put "ISOMETRIC (1:1)" over the frame line.
fn views_leave_title_room(
    sheet: &super::types::Sheet,
    extents: &[super::types::ViewExtent],
    positions: &[[f64; 2]],
    scale: f64,
) -> bool {
    let (_, _, mt, _) = super::svg::frame_margins();
    let title = sheet.lettering().title_room();
    extents.iter().zip(positions).all(|(e, p)| {
        // Sheet y (down) of the view's top edge.
        let top = sheet.height() - p[1] - e.max_y * scale;
        top - title >= mt
    })
}

/// The candidate sheet sizes, smallest first, each tried in every orientation
/// the search allows ([`SheetShape::orientations`]). A0 only when no smaller
/// sheet holds the views at any scale.
const SEARCH_SHEETS: [super::types::SheetSize; 4] = [
    super::types::SheetSize::A4,
    super::types::SheetSize::A3,
    super::types::SheetSize::A2,
    super::types::SheetSize::A1,
];

/// ISO 5455 recommended scales, largest first (the 1-2-5 series).
pub(crate) const ISO_SCALES: [f64; 14] = [
    50.0, 20.0, 10.0, 5.0, 2.0, 1.0, 0.5, 0.2, 0.1, 0.05, 0.02, 0.01, 0.005, 0.002,
];

impl SheetShape {
    fn of(
        seed: &super::types::Drawing,
        plan: &SheetPlan,
        angle: super::types::ProjectionAngle,
        orientations: Vec<super::types::SheetOrientation>,
    ) -> Self {
        let e = |i: usize| plan.extents.get(i).copied().unwrap_or_default();
        let section = seed.sections.first().and_then(|s| {
            seed.views.get(s.plane.section_view_idx).map(|v| {
                let gaps = PerLettering::measure(|l| section_layout_gaps(seed, l));
                (v.extent, gaps)
            })
        });
        let tables = PerLettering::measure(|letters| {
            super::layout::table_papers(seed, letters)
                .into_iter()
                .map(|(paper, anchor)| {
                    (
                        paper,
                        anchor
                            .and_then(|i| seed.views.get(i))
                            .map(|v| v.name.clone()),
                    )
                })
                .collect()
        });
        Self {
            angle,
            core: [e(0), e(1), e(2), e(3)],
            lanes: plan.lanes.clone(),
            section,
            max_dim: plan.max_dim,
            tables,
            notes: super::layout::note_texts(seed),
            orientations,
        }
    }

    /// The search's own orientation: the first it tries.
    fn home(&self) -> super::types::SheetOrientation {
        self.orientations.first().copied().unwrap_or_default()
    }

    /// `sizes`, each laid every way up the search allows.
    fn sheets_of(&self, sizes: &[super::types::SheetSize]) -> Vec<super::types::Sheet> {
        let mut out: Vec<super::types::Sheet> = Vec::new();
        for size in sizes {
            for &o in &self.orientations {
                let sheet = super::types::Sheet::new(*size, o);
                if !out.contains(&sheet) {
                    out.push(sheet);
                }
            }
        }
        out
    }

    /// Is the isometric one of the arranged views on `sheet`? Not where
    /// SECTION A-A takes its cell (A4); there the pictorial is placed
    /// afterwards in whatever paper is left ([`attach_pictorial_iso`]).
    fn pictorial_in_grid(&self, sheet: &super::types::Sheet) -> bool {
        self.section.is_none()
            || matches!(section_slot_rule(&sheet.size), SectionSlotRule::FifthSlot)
    }

    /// The views placed on `sheet` at exactly `scale`, the pictorial at
    /// `pictorial`, with their gaps -- the same placement the build uses
    /// ([`place_four_view`], and for SECTION A-A the slot of
    /// [`section_slot_rule`]) -- when they fit and every view keeps room
    /// above it for its title inside the frame ([`views_leave_title_room`]).
    fn arrangement(
        &self,
        sheet: &super::types::Sheet,
        scale: f64,
        pictorial: f64,
    ) -> Option<Vec<PlacedShapeView>> {
        let [f, t, r, i0] = self.core;
        let i = scaled_extent(i0, pictorial / scale);
        let letters = sheet.lettering();
        let LaneRoom {
            vgap,
            hgap,
            left_bands,
        } = self.lanes.on(sheet);
        let (vgap, hgap) = (*vgap, *hgap);
        let four = place_four_view(sheet, f, t, r, i, scale, self.angle, vgap, hgap);
        if !four.fits() || !views_leave_title_room(sheet, &[f, t, r, i], &four.positions, scale) {
            return None;
        }
        let view = |name, extent, position, own_scale| PlacedShapeView {
            name,
            extent,
            position,
            own_scale,
        };
        let core = |p: &[[f64; 2]]| {
            vec![
                view("FRONT", f, p[0], scale),
                view("TOP", t, p[1], scale),
                view("RIGHT", r, p[2], scale),
            ]
        };
        let Some((s, section_gaps)) = &self.section else {
            // Moved right for the left lanes as the build moves them (a
            // section re-layout places the views afresh, without the move).
            let p = room_for_left_lanes(sheet, &[f, t, r, i], scale, four.positions, left_bands);
            let mut out = core(&p);
            out.push(view("ISOMETRIC", i, p[3], pictorial));
            return Some(out);
        };
        let (s, (svgap, shgap)) = (*s, *section_gaps.on(sheet));
        match section_slot_rule(&sheet.size) {
            SectionSlotRule::ReplaceIso => {
                let p = place_four_view(sheet, f, t, r, s, scale, self.angle, svgap, shgap);
                if !p.fits() || !views_leave_title_room(sheet, &[f, t, r, s], &p.positions, scale) {
                    return None;
                }
                let mut out = core(&p.positions);
                out.push(view("SECTION A-A", s, p.positions[3], scale));
                Some(out)
            }
            SectionSlotRule::FifthSlot => {
                let (_, p, fits) =
                    layout_five_view(sheet, f, t, r, i, s, self.angle, svgap, shgap, Some(scale));
                if !fits || !views_leave_title_room(sheet, &[f, t, r, i, s], &p, scale) {
                    return None;
                }
                let mut out = core(&p);
                out.push(view("ISOMETRIC", i, p[3], pictorial));
                out.push(view("SECTION A-A", s, p[4], scale));
                Some(out)
            }
        }
    }

    /// Do the sheet's tables find free paper among `views` on `sheet`, by
    /// the slot rule the layout places them by? The views' geometry and
    /// their titles are the obstacles; their dimensions are not, so this
    /// never refuses paper the layout would find (a sheet it passes can still
    /// lose a slot to a dimension, and is then scored as built).
    fn tables_have_paper(
        &self,
        sheet: &super::types::Sheet,
        scale: f64,
        views: &[PlacedShapeView],
    ) -> bool {
        let papers = self.tables.on(sheet);
        if papers.is_empty() {
            return true;
        }
        use super::layout::Rect2;
        let h = sheet.height();
        let rect = |v: &PlacedShapeView| Rect2 {
            x0: v.position[0] + v.extent.min_x * scale,
            y0: (h - v.position[1]) - v.extent.max_y * scale,
            x1: v.position[0] + v.extent.max_x * scale,
            y1: (h - v.position[1]) - v.extent.min_y * scale,
        };
        let mut obstacles = Vec::with_capacity(2 * views.len());
        for v in views {
            let r = rect(v);
            let title = format!("{} ({})", v.name, super::svg::format_scale(v.own_scale));
            obstacles.push(super::layout::text_bbox(
                &title,
                sheet.lettering().text,
                r.x0,
                r.y0 - super::layout::LABEL_GAP,
            ));
            obstacles.push(r);
        }
        let tables: Vec<(super::layout::TablePaper, Option<Rect2>)> = papers
            .iter()
            .map(|(paper, anchor)| {
                let under = anchor
                    .as_deref()
                    .and_then(|name| views.iter().find(|v| v.name == name))
                    .map(rect);
                (*paper, under)
            })
            .collect();
        super::layout::tables_find_paper(sheet, &self.notes, &tables, &obstacles)
    }

    /// The views fit `sheet` at exactly `scale`, the pictorial at
    /// `pictorial` ([`Self::arrangement`]), and the sheet's tables find free
    /// paper beside them ([`Self::tables_have_paper`]).
    fn fits(&self, sheet: &super::types::Sheet, scale: f64, pictorial: f64) -> bool {
        self.arrangement(sheet, scale, pictorial)
            .is_some_and(|views| self.tables_have_paper(sheet, scale, &views))
    }

    /// The share of the printable paper the views cover at `scale`, the
    /// pictorial at `pictorial` -- the quantity
    /// [`super::verify::verify_drawing`] reports as utilization, estimated
    /// from the views' extents (an A4 sheet's floating pictorial is left out:
    /// its scale is chosen afterwards).
    fn utilization(&self, sheet: &super::types::Sheet, scale: f64, pictorial: f64) -> f64 {
        let area = |e: &super::types::ViewExtent, s: f64| e.width() * e.height() * s * s;
        let [f, t, r, i] = &self.core;
        let mut ink = area(f, scale) + area(t, scale) + area(r, scale);
        match (&self.section, section_slot_rule(&sheet.size)) {
            (Some((s, _)), SectionSlotRule::ReplaceIso) => ink += area(s, scale),
            (Some((s, _)), SectionSlotRule::FifthSlot) => {
                ink += area(i, pictorial) + area(s, scale)
            }
            (None, _) => ink += area(i, pictorial),
        }
        let frame = super::svg::frame_rect(sheet);
        let (tb_w, tb_h) = super::svg::title_block_size(&sheet.size);
        let printable = ((frame.x1 - frame.x0) * (frame.y1 - frame.y0) - tb_w * tb_h).max(1.0);
        (ink / printable).clamp(0.0, 1.0)
    }

    /// The preference of `(sheet, scale)` with the views filling `util` of
    /// the paper and the pictorial `reduced` (drawn smaller than the views)
    /// or not: measured on a built sheet, else [`Self::utilization`]'s
    /// estimate ([`Self::estimated`]).
    fn preference(
        &self,
        sheet: &super::types::Sheet,
        scale: f64,
        reduced: bool,
        util: f64,
    ) -> Preference {
        let filled = util >= super::verify::MIN_UTILIZATION;
        let full_size = (scale - 1.0).abs() < 1e-9;
        // A busy part's views must be a legible size on paper, or its
        // extension lines crowd (see [`MIN_BUSY_VIEW_PAPER_MM`]).
        let legible = !self.lanes.on(sheet).busy(sheet.lettering())
            || self.max_dim * scale >= MIN_BUSY_VIEW_PAPER_MM;
        let tier = match (filled && legible, reduced) {
            (false, _) => EMPTY_TIER,
            (true, false) => 0,
            (true, true) => 1,
        };
        // Ranked by SIZE: both ways up of one size share its rank.
        let rank = SEARCH_SHEETS
            .iter()
            .position(|s| *s == sheet.size)
            .unwrap_or(SEARCH_SHEETS.len()) as u8;
        let turned = u8::from(sheet.orientation != self.home());
        Preference(tier, rank, -scale, turned, -util, u8::from(!full_size))
    }

    /// [`Self::preference`] of a sheet not built yet.
    fn estimated(&self, sheet: &super::types::Sheet, scale: f64, pictorial: f64) -> Preference {
        self.preference(
            sheet,
            scale,
            pictorial < scale - 1e-12,
            self.utilization(sheet, scale, pictorial),
        )
    }

    /// More room than `sheet` at `scale`: the NEXT larger ISO sheet only, at
    /// the largest ISO scale no smaller than `scale` that the views fit
    /// there, the pictorial at the views' scale -- none of the `built`
    /// triples. One sheet up, never more: a 30 mm block with one layout
    /// error on A4 at 2:1 was otherwise redrawn 5:1 on A2. `None` past A0 or
    /// when the next sheet holds the views at no such scale.
    fn roomier(
        &self,
        sheet: &super::types::Sheet,
        scale: f64,
        built: &[(super::types::Sheet, f64, f64)],
    ) -> Option<SheetCandidate> {
        // The next size up, every way up the search allows; the more
        // preferred of them.
        let size = larger_size(&sheet.size)?;
        self.sheets_of(&[size])
            .into_iter()
            .filter_map(|s| {
                let k = ISO_SCALES.iter().copied().find(|&k| {
                    k > scale - 1e-12
                        && self.fits(&s, k, k)
                        && !built.iter().any(|(bs, bk, bp)| {
                            *bs == s && (bk - k).abs() < 1e-9 && (bp - k).abs() < 1e-9
                        })
                })?;
                Some(SheetCandidate {
                    sheet: s,
                    scale: k,
                    pictorial: k,
                    preference: self.estimated(&s, k, k),
                })
            })
            .min_by(|a, b| {
                a.preference
                    .partial_cmp(&b.preference)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    }

    /// More of `sheet` filled than at `scale`: the SAME sheet at the largest
    /// ISO scale above `scale` that the views fit, the pictorial at the
    /// views' scale -- none of the `built` triples. For a sheet left mostly
    /// empty: "smallest sheet wins" (Varun 11-21) moves a part to more paper
    /// only for room, and the size ladder's redraw for room keeps the scale,
    /// so part 115 was left on A1 at 1:2 filling 3 % of it. `None` when no
    /// larger scale fits.
    fn fuller(
        &self,
        sheet: &super::types::Sheet,
        scale: f64,
        built: &[(super::types::Sheet, f64, f64)],
    ) -> Option<SheetCandidate> {
        let k = ISO_SCALES.iter().copied().find(|&k| {
            k > scale + 1e-12
                && self.fits(sheet, k, k)
                && !built.iter().any(|(bs, bk, bp)| {
                    bs == sheet && (bk - k).abs() < 1e-9 && (bp - k).abs() < 1e-9
                })
        })?;
        Some(SheetCandidate {
            sheet: *sheet,
            scale: k,
            pictorial: k,
            preference: self.estimated(sheet, k, k),
        })
    }

    /// The one sheet worth building after the size ladder's sheet, drawn at
    /// `seed_scale` with preference `seed_pref`, and none of the `built`
    /// (sheet, scale, pictorial scale) triples drawn already: the most
    /// preferred of the pairs considered -- per sheet, its largest ISO scale
    /// that fits, 1:1 when it fits, and the ladder's scale when it fits. A
    /// pair fits when the views do and the sheet's tables find free paper
    /// beside them ([`Self::fits`]).
    ///
    /// Where the full-scale pictorial is what keeps the views from being drawn
    /// FULL SIZE on a sheet, the pair at 1:1 with the pictorial one ISO step
    /// smaller (1:2) is considered too (ISO 128 allows a pictorial at its own
    /// scale, stated with its title) -- but only when it fills the sheet
    /// legibly, and it ranks below every pair that does so with its pictorial
    /// at the views' scale ([`Preference`]): a 300 mm aerofoil rib whose
    /// isometric sits beside its views is drawn full size on A2 with a 1:2
    /// pictorial rather than on A1 filling 9 % of the paper. Only to keep the
    /// views full size: offered at any scale, it drew a 100 mm rib 5:1 on A1.
    ///
    /// A pair that would leave the sheet mostly empty is dropped when some
    /// pair fills a sheet (unless it is at the ladder's scale), and unless
    /// `need_paper` only a pair preferred over the ladder's sheet is worth
    /// the build.
    fn candidate(
        &self,
        seed_scale: f64,
        seed_pref: Preference,
        need_paper: bool,
        built: &[(super::types::Sheet, f64, f64)],
    ) -> Option<SheetCandidate> {
        let sheet_pairs = |sheets: &[super::types::Sheet]| -> Vec<SheetCandidate> {
            let mut out = Vec::new();
            for sheet in sheets {
                let fitting: Vec<f64> = ISO_SCALES
                    .iter()
                    .copied()
                    .filter(|&s| self.fits(sheet, s, s))
                    .collect();
                let mut scales: Vec<f64> = fitting.first().copied().into_iter().collect();
                for want in [1.0, seed_scale] {
                    if fitting.iter().any(|&s| (s - want).abs() < 1e-9)
                        && !scales.iter().any(|&s| (s - want).abs() < 1e-9)
                    {
                        scales.push(want);
                    }
                }
                for scale in scales {
                    out.push(SheetCandidate {
                        sheet: *sheet,
                        scale,
                        pictorial: scale,
                        preference: self.estimated(sheet, scale, scale),
                    });
                }
                if !self.pictorial_in_grid(sheet) {
                    continue;
                }
                // Full size with the pictorial a step smaller, where the
                // views fit full size only so.
                let full_size_fits = fitting.iter().any(|&s| (s - 1.0).abs() < 1e-9);
                let picks: Vec<(f64, f64)> = next_smaller_scale(1.0)
                    .filter(|&p| !full_size_fits && self.fits(sheet, 1.0, p))
                    .map(|p| (1.0, p))
                    .into_iter()
                    .collect();
                for (scale, pictorial) in picks {
                    let preference = self.estimated(sheet, scale, pictorial);
                    if preference.0 < EMPTY_TIER {
                        out.push(SheetCandidate {
                            sheet: *sheet,
                            scale,
                            pictorial,
                            preference,
                        });
                    }
                }
            }
            out
        };
        let mut all = sheet_pairs(&self.sheets_of(&SEARCH_SHEETS));
        if all.is_empty() {
            all = sheet_pairs(&self.sheets_of(&[super::types::SheetSize::A0]));
        }
        let some_filled = all.iter().any(|c| c.preference.0 < EMPTY_TIER);
        let out: Vec<SheetCandidate> = all
            .into_iter()
            .filter(|c| {
                !built.iter().any(|(sheet, scale, pictorial)| {
                    c.sheet == *sheet
                        && (c.scale - scale).abs() < 1e-9
                        && (c.pictorial - pictorial).abs() < 1e-9
                })
            })
            .filter(|c| {
                !some_filled || c.preference.0 < EMPTY_TIER || (c.scale - seed_scale).abs() < 1e-9
            })
            .filter(|c| need_paper || c.preference < seed_pref)
            .collect();
        out.into_iter().min_by(|a, b| {
            a.preference
                .partial_cmp(&b.preference)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    }
}

/// What a sheet falls short by, `(unplaced, table collisions, errors)`: the
/// dimensions its views carry that the layout did not place (no room clear
/// of the other ink), the `HoleTableCollision` findings, and all its layout
/// errors (`verify_drawing`) and ink outside the frame
/// ([`super::verify::find_ink_outside_frame`]). A dimension the hole table states instead, or
/// one a person suppressed, is not owed a place.
#[cfg(test)]
fn sheet_shortfall(drawing: &super::types::Drawing) -> (usize, usize, usize) {
    sheet_shortfall_and_utilization(drawing).0
}

/// [`sheet_shortfall`] and the sheet's utilization, from one quality check.
fn sheet_shortfall_and_utilization(
    drawing: &super::types::Drawing,
) -> ((usize, usize, usize), f64) {
    let report = super::verify::verify_drawing(drawing);
    let errors = report.error_count();
    let table = report
        .issues
        .iter()
        .filter(|i| i.kind == super::verify::DrawingIssueKind::HoleTableCollision)
        .count();
    let layout = super::layout::compute_layout(drawing);
    // Ink over the frame line -- a view title pushed off the top of the
    // paper -- counts with the layout errors: the quality check does not
    // report it, and a sheet drawn at an exact scale can do it.
    let errors = errors
        + super::verify::find_ink_outside_frame(&layout, super::svg::frame_rect(&drawing.sheet()))
            .len();
    let unplaced = unplaced_dimensions(drawing, &layout).len();
    ((unplaced, table, errors), report.sheet_utilization)
}

/// Every (view index, dimension id) the layout of `drawing` inks: a leader's
/// second line and an ordinate band's datum `0` count as the dimension they
/// belong to ([`super::layout::base_dim_id`]).
pub(crate) fn placed_dimensions(
    layout: &super::layout::SheetLayout,
) -> std::collections::BTreeSet<(usize, String)> {
    layout
        .dimensions
        .iter()
        .map(|pd| {
            (
                pd.owner_view,
                super::layout::base_dim_id(&pd.dim_id).to_string(),
            )
        })
        .collect()
}

/// The dimensions `drawing`'s views carry that `layout` (its
/// [`compute_layout`](super::layout::compute_layout)) does not place -- no
/// room clear of the other ink -- as (view index, dimension id), in view
/// order. A dimension the hole table states instead, or one a person
/// suppressed, is not owed a place. The one reading behind the automatic
/// sheet's shortfall and the agent's layout summary.
pub(crate) fn unplaced_dimensions(
    drawing: &super::types::Drawing,
    layout: &super::layout::SheetLayout,
) -> Vec<(usize, String)> {
    let tabled = super::layout::tabled_face_ids(drawing);
    let placed = placed_dimensions(layout);
    drawing
        .views
        .iter()
        .enumerate()
        .flat_map(|(vi, v)| v.dimensions.iter().map(move |d| (vi, d)))
        .filter(|(vi, d)| {
            let by_table = matches!(d.kind.as_str(), "position" | "diameter")
                && !d.entities.is_empty()
                && d.entities.iter().all(|e| tabled.contains(e));
            let suppressed = d
                .key
                .as_ref()
                .and_then(|k| drawing.dimension_edits.get(k))
                .is_some_and(|e| e.suppressed.is_some());
            !by_table && !suppressed && !placed.contains(&(*vi, d.id.clone()))
        })
        .map(|(vi, d)| (vi, d.id.clone()))
        .collect()
}

/// How an automatic sheet gets its paper and scale.
#[derive(Debug, Clone, Copy)]
enum SheetChoice {
    /// Chosen from the part and its dimensions: the size ladder and the fill
    /// scale (the search's seed), on paper laid this way up.
    Auto(super::types::SheetOrientation),
    /// The sheet given, the scale capped: the views are drawn no larger than
    /// it, and SECTION A-A re-fits them as on any automatic sheet (the size
    /// ladder's redraw of a sheet short of paper).
    Capped(super::types::Sheet, f64),
    /// The sheet given and EXACTLY this scale, for every view SECTION A-A
    /// included, and the isometric at EXACTLY the second scale (the first,
    /// or one ISO step smaller): a search candidate.
    Exact(super::types::Sheet, f64, f64),
}

/// The paper the views' dimension lanes need, in one lettering.
#[derive(Debug, Clone, Default)]
struct LaneRoom {
    /// Between the rows and between the columns ([`dimension_band_gaps`]).
    vgap: f64,
    hgap: f64,
    /// Depth of the left lanes of FRONT, TOP and RIGHT: how far the build
    /// moves the views right ([`room_for_left_lanes`]).
    left_bands: Vec<f64>,
}

impl LaneRoom {
    fn of(
        views: &[super::types::ProjectedView],
        tabled: &std::collections::HashSet<u32>,
        angle: super::types::ProjectionAngle,
        letters: super::lettering::Lettering,
    ) -> Self {
        let (vgap, hgap) = dimension_band_gaps(views, tabled, angle, letters);
        Self {
            vgap,
            hgap,
            left_bands: views
                .iter()
                .map(|v| super::layout::dimension_band_depths(v, tabled, letters).1)
                .collect(),
        }
    }

    /// The dimensions need more than the standard gaps.
    fn busy(&self, letters: super::lettering::Lettering) -> bool {
        self.vgap > letters.row_gap() || self.hgap > letters.column_gap()
    }
}

/// Pass 1 of an automatic sheet, which does not depend on the paper: every
/// view's unit-scale extent and the paper the views' dimension lanes need in
/// each lettering a sheet can take.
struct SheetPlan {
    /// `[front, top, right, iso]` at unit scale.
    extents: Vec<super::types::ViewExtent>,
    /// The room the dimension lanes need, in either lettering.
    lanes: PerLettering<LaneRoom>,
    /// The part's largest orthographic size, mm.
    max_dim: f64,
    /// Each of [`AUTO_VIEWS`]' dimensions as `visible_dimensions` found them
    /// (view space, before the sheet-wide de-duplication); `None` for an
    /// undimensioned view. The sheet's views take these rather than finding
    /// them a second time.
    dimensions: Vec<Option<Vec<Dimension2d>>>,
    /// The part's features, found once for the whole search.
    features: PartFeatures,
}

impl SheetPlan {
    /// Where the four views go on `sheet` at `scale` under `angle`, with the
    /// gaps their dimension lanes need, and by how much they overrun the
    /// drawing area ([`FourViewPlacement::fits`]).
    fn placement_on(
        &self,
        sheet: &super::types::Sheet,
        scale: f64,
        angle: super::types::ProjectionAngle,
    ) -> FourViewPlacement {
        let lanes = self.lanes.on(sheet);
        place_four_view(
            sheet,
            self.extents[0],
            self.extents[1],
            self.extents[2],
            self.extents[3],
            scale,
            angle,
            lanes.vgap,
            lanes.hgap,
        )
    }
}

/// Order matches `layout_four_view`'s returned positions: [Front, Top, Right,
/// Iso]. Only the orthographic views are dimensioned; the isometric is a
/// clean pictorial reference.
const AUTO_VIEWS: [(ProjectionType, &str, bool); 4] = [
    (ProjectionType::Front, "FRONT", true),
    (ProjectionType::Top, "TOP", true),
    (ProjectionType::Right, "RIGHT", true),
    (ProjectionType::Isometric, "ISOMETRIC", false),
];

/// The search's seed alone: the sheet the size ladder picks.
#[cfg(test)]
fn auto_sheet(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
    angle: super::types::ProjectionAngle,
) -> Result<super::types::Drawing, super::projection::ProjectionError> {
    let _adjacency = crate::readable::adjacency::AdjacencyCacheScope::enter(model);
    let plan = plan_sheet(model, solid_id, part_uuid, angle, None)?;
    build_sheet(
        model,
        solid_id,
        part_uuid,
        angle,
        &plan,
        SheetChoice::Auto(super::types::SheetOrientation::Landscape),
        &mut Vec::new(),
    )
}

/// Pass 1: unit-scale extents to drive sheet + scale + placement. The sheet
/// size keys off the ORTHOGRAPHIC max dimension (true part size), not the
/// larger isometric silhouette.
///
/// Extent-ONLY: the sheet/scale/placement key off the projected WIREFRAME
/// extent, which `project_solid_view` computes directly. `build_hlr_view`
/// never augments the extent past that wireframe, so running the full HLR +
/// dimension + centerline build here would compute every view TWICE -- and
/// the visibility raytrace is the pipeline's dominant cost.
fn plan_sheet(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
    angle: super::types::ProjectionAngle,
    scheme: Option<&super::location_scheme::LocationScheme>,
) -> Result<SheetPlan, super::projection::ProjectionError> {
    use super::types::{Drawing, ViewSource};
    let source = ViewSource::Part {
        part_id: part_uuid,
        solid_id,
    };
    let min_span = 0.5_f64;
    let prof = draw_profile_enabled();
    let t_p1 = std::time::Instant::now();
    let mut extents = Vec::with_capacity(4);
    let mut found: Vec<Option<Vec<Dimension2d>>> = Vec::with_capacity(4);
    let mut band_probe = Drawing::new("band probe", super::types::SheetSize::A4);
    let lap = |label: &str, t: std::time::Instant| {
        if prof {
            eprintln!(
                "[draw-profile]   pass1 {label}: {:.1} ms",
                t.elapsed().as_secs_f64() * 1e3
            );
        }
    };
    let t = std::time::Instant::now();
    let features = PartFeatures::find(model, solid_id, scheme);
    lap("part features", t);
    for (proj, name, dimensioned) in AUTO_VIEWS {
        let t = std::time::Instant::now();
        let mut v =
            super::projection::project_solid_view(model, source, proj, name, [0.0, 0.0], 1.0)?;
        lap(&format!("project {name}"), t);
        extents.push(v.extent);
        if dimensioned {
            // The dimensions each view will carry (no HLR: placement needs
            // only how many stack, not what is visible).
            let t = std::time::Instant::now();
            v.dimensions =
                visible_dimensions_from(model, features.convention.clone(), proj, min_span);
            lap(&format!("visible_dimensions {name}"), t);
            found.push(Some(v.dimensions.clone()));
            band_probe.add_view(v);
        } else {
            found.push(None);
        }
    }
    dedup_dimensions_global(&mut band_probe);
    // Equal features take one callout on the sheet, so they take one here.
    count_equal_features(&mut band_probe);
    count_pattern_lengths(
        &features.convention,
        features.round.as_ref(),
        &mut band_probe,
    );
    let lanes = {
        let mut called_out = features
            .round
            .as_ref()
            .map(|r| r.callout_faces())
            .unwrap_or_default();
        if let Some(h) = &features.holes {
            called_out.extend(h.callout_faces());
        }
        if let Some(s) = &features.scheme {
            called_out.extend(s.called_out.iter().copied());
        }
        let tabled: std::collections::HashSet<u32> = features
            .bore_faces
            .iter()
            .copied()
            .filter(|f| !called_out.contains(f))
            .collect();
        PerLettering::measure(|l| LaneRoom::of(&band_probe.views, &tabled, angle, l))
    };
    if prof {
        eprintln!(
            "[draw-profile] pass1_extents (project-only): {:.1} ms",
            t_p1.elapsed().as_secs_f64() * 1e3
        );
        eprintln!("[draw-profile] lanes {lanes:?}");
    }
    let max_dim = extents
        .iter()
        .take(3)
        .map(|e| e.width().max(e.height()))
        .fold(0.0_f64, f64::max)
        .max(1.0);
    Ok(SheetPlan {
        extents,
        lanes,
        max_dim,
        dimensions: found,
        features,
    })
}

/// Pass 2 and the sheet's tail: the views placed and drawn on the paper and
/// at the scale `choice` gives, then the hole table, SECTION A-A, GD&T and
/// tolerances. The caller holds an adjacency cache scope over `model`.
///
/// `views` carries the four views as drawn for the first sheet of a search
/// (empty before it): later sheets place copies of them instead of drawing
/// them again -- the dimensions, centre lines and the shaded pictorial (the
/// pictorial is rendered again only when its cell now needs more pixels than
/// it was drawn with; a larger raster in a smaller cell is only scaled down).
fn build_sheet(
    model: &BRepModel,
    solid_id: SolidId,
    part_uuid: uuid::Uuid,
    angle: super::types::ProjectionAngle,
    plan: &SheetPlan,
    choice: SheetChoice,
    views: &mut Vec<super::types::ProjectedView>,
) -> Result<super::types::Drawing, super::projection::ProjectionError> {
    use super::types::{Drawing, ViewSource};

    let source = ViewSource::Part {
        part_id: part_uuid,
        solid_id,
    };
    let min_span = 0.5_f64;
    let specs = AUTO_VIEWS;
    let prof = draw_profile_enabled();
    let t_all = std::time::Instant::now();
    let extents = &plan.extents;
    let max_dim = plan.max_dim;
    // The gaps a sheet's own lettering needs between the views.
    let gaps_on = |sheet: &super::types::Sheet| {
        let lanes = plan.lanes.on(sheet);
        (lanes.vgap, lanes.hgap)
    };
    let mut exact_scale = None;
    let (mut sheet, mut scale, mut positions) = match choice {
        SheetChoice::Exact(sheet, s, pictorial) => {
            exact_scale = Some((s, pictorial));
            let iso = scaled_extent(extents[3], pictorial / s);
            let (vgap, hgap) = gaps_on(&sheet);
            let p = place_four_view(
                &sheet, extents[0], extents[1], extents[2], iso, s, angle, vgap, hgap,
            )
            .positions;
            (sheet, s, p)
        }
        SheetChoice::Auto(orientation)
        | SheetChoice::Capped(super::types::Sheet { orientation, .. }, _) => {
            let sheet = match choice {
                SheetChoice::Capped(s, _) => s,
                _ => super::types::Sheet::new(pick_sheet(max_dim), orientation),
            };
            let (vgap, hgap) = gaps_on(&sheet);
            let (s, p) = layout_four_view_gap(
                &sheet, extents[0], extents[1], extents[2], extents[3], angle, vgap, hgap,
            );
            (sheet, s, p)
        }
    };
    if let SheetChoice::Capped(_, cap) = choice {
        if scale > cap {
            scale = cap;
            let (vgap, hgap) = gaps_on(&sheet);
            positions = place_four_view(
                &sheet, extents[0], extents[1], extents[2], extents[3], scale, angle, vgap, hgap,
            )
            .positions;
        }
    }
    let free = matches!(choice, SheetChoice::Auto(_));
    // A part that would be reduced is NOT moved to a larger sheet to draw it
    // full size ("smallest sheet, well filled", Varun 11-21: that put parts
    // 1:1 on A0 with 5-34 % of the paper used). A larger sheet is taken only
    // when this one is short of paper (the ladder in
    // `standard_drawing_auto_with_projection`) or the views would be too
    // small to read (below); the search then draws the smallest sheet at the
    // largest ISO scale the views fit ([`SheetShape::candidate`]).

    // A small part whose dimensions need room is drawn ENLARGED: at 1:1 a
    // 30 mm part with forty dimensions has its extension lines a millimetre
    // apart. Up to two sheet sizes up, while the scale grows, until the main
    // views are a legible size on paper.
    let letters = sheet.lettering();
    let busy = plan.lanes.on(&sheet).busy(letters);
    if free && busy && max_dim * scale < MIN_BUSY_VIEW_PAPER_MM {
        let mut candidate = sheet;
        for _ in 0..2 {
            let Some(next) = larger_sheet(&candidate) else {
                break;
            };
            let (vgap, hgap) = gaps_on(&next);
            let (s, p) = layout_four_view_gap(
                &next, extents[0], extents[1], extents[2], extents[3], angle, vgap, hgap,
            );
            candidate = next;
            if s > scale {
                sheet = candidate;
                scale = s;
                positions = p;
            }
            if max_dim * scale >= MIN_BUSY_VIEW_PAPER_MM {
                break;
            }
        }
    }

    // The isometric is drawn at the views' scale, or at the one a search
    // candidate states for it.
    let pictorial = match choice {
        SheetChoice::Exact(_, _, p) => p,
        SheetChoice::Auto(_) | SheetChoice::Capped(..) => scale,
    };
    let placed_extents = [
        extents[0],
        extents[1],
        extents[2],
        scaled_extent(extents[3], pictorial / scale),
    ];
    let positions = room_for_left_lanes(
        &sheet,
        &placed_extents,
        scale,
        positions,
        &plan.lanes.on(&sheet).left_bands,
    );

    // Pass 2 — build the placed, scaled views.
    let t_p2 = std::time::Instant::now();
    let mut drawing = Drawing::new("Auto Drawing", sheet);
    drawing.projection = angle;
    drawing.set_unit_notes(model.document_unit());
    for (i, (proj, name, dimensioned)) in specs.iter().enumerate() {
        let view_scale = if matches!(proj, ProjectionType::Isometric) {
            pictorial
        } else {
            scale
        };
        // A view drawn for an earlier sheet of this search is the same view:
        // its line work, dimensions and centre lines are in VIEW space, and
        // the paper and scale only place it. Its shaded pictorial is kept
        // unless the cell now needs more pixels than it has.
        if let Some(built) = views.get(i) {
            let mut view = built.clone();
            view.position_mm = positions[i];
            view.scale = view_scale;
            // The raster keeps the cell's aspect, so its long side says how
            // many pixels it has (the short side differs by rounding alone).
            let (need_w, need_h) = iso_raster_px(view.extent, view_scale);
            if matches!(proj, ProjectionType::Isometric)
                && built
                    .shaded_raster
                    .as_ref()
                    .is_some_and(|r| need_w.max(need_h) > r.px_width.max(r.px_height))
            {
                view.shaded_raster = shaded_iso_raster(model, solid_id, view.extent, view_scale);
            }
            drawing.add_view(view);
            continue;
        }
        let t_v = std::time::Instant::now();
        let mut view = build_hlr_view(
            model,
            solid_id,
            source,
            *proj,
            name,
            positions[i],
            view_scale,
            min_span,
            Some(
                plan.dimensions
                    .get(i)
                    .cloned()
                    .flatten()
                    .unwrap_or_default(),
            ),
            plan.extents.get(i).copied(),
        )?;
        if prof {
            eprintln!(
                "[draw-profile]   view[{name}] hlr+dims+centerlines: {:.1} ms",
                t_v.elapsed().as_secs_f64() * 1e3
            );
        }
        if !dimensioned {
            view.dimensions.clear();
        }
        // The isometric cell is a PICTORIAL reference: replace its wireframe
        // line work with a deterministic shaded-solid render so a shop reader
        // sees a recognizable solid. The polylines stay on the view (they drive
        // the layout extent + the DXF wireframe fallback); only the SVG/PDF
        // renderers swap in the raster. If the render fails (empty mesh), the
        // view silently keeps its wireframe — never a broken cell.
        if matches!(proj, ProjectionType::Isometric) {
            view.shaded_raster = shaded_iso_raster(model, solid_id, view.extent, view_scale);
        }
        views.push(view.clone());
        drawing.add_view(view);
    }
    if prof {
        eprintln!(
            "[draw-profile] pass2_views (4 views): {:.1} ms",
            t_p2.elapsed().as_secs_f64() * 1e3
        );
    }
    // Each step of the tail, timed under the profile: part 109 spent over
    // twelve minutes somewhere after its views with no line printed.
    let mut t_step = std::time::Instant::now();
    let mut step = |name: &str| {
        if prof {
            eprintln!(
                "[draw-profile]   tail {name}: {:.1} ms",
                t_step.elapsed().as_secs_f64() * 1e3
            );
        }
        t_step = std::time::Instant::now();
    };
    // The part's features, found once by the plan for every sheet of the
    // search. Its holes are set first: the dedup asks them whether two
    // diameters that print on one circle are two holes.
    drawing.location_scheme = plan.features.scheme.clone();
    super::location_scheme::ink_centre_planes(&mut drawing, &plan.features.centre_planes);
    drawing.round_part = plan.features.round.clone();
    drawing.hole_features = plan.features.holes.clone();
    dedup_dimensions_global(&mut drawing);
    step("dedup_dimensions_global");

    // ── Hole table population ──────────────────────────────────────────────────
    // Extract all dimension records for the solid and derive the hole table.
    // This must happen AFTER dedup so entity merging is stable. The
    // material-side qualifier (bore = concave cylindrical face) keeps the
    // part's own OD / boss faces out of the table.
    let t_tail = std::time::Instant::now();
    let dims = &plan.features.drafting;
    let bore_faces = &plan.features.bore_faces;
    attach_hole_table_from_dims(dims, bore_faces, &mut drawing);
    step("attach_hole_table_from_dims");
    // A freeform outline (an aerofoil) is stated by its ordinate table.
    super::profile_table::attach_profile_table(model, solid_id, &mut drawing);
    step("attach_profile_table");
    super::round_part::add_pitch_circles(&mut drawing);
    step("add_pitch_circles");

    // ── Section view (Task 9) ─────────────────────────────────────────────────
    // When the part has internal features (bore sites populated above), add
    // SECTION A-A placed by the deterministic section_slot_rule.
    let cap = match choice {
        SheetChoice::Capped(_, cap) => Some(cap),
        SheetChoice::Auto(_) | SheetChoice::Exact(..) => None,
    };
    let section_dims = plan.features.from_the_corner.as_ref().unwrap_or(dims);
    attach_section_view(
        model,
        solid_id,
        &mut drawing,
        section_dims,
        exact_scale,
        cap,
    );
    step("attach_section_view");

    // ── GD&T sidecar bridge (Task 6 fix wave) ────────────────────────────────
    // Iterate the model's DRF (datum designations) and GDT sidecar
    // (annotations) for this solid and auto-populate datum_symbols +
    // fcf_blocks.  Dangling PIDs (face consumed by a later operation) are not
    // placed; the sheet certificate reports them as typed `dangling` facts.
    attach_gdt_annotations(model, solid_id, &mut drawing);
    step("attach_gdt_annotations");

    // ── Tolerance binding (campaign #55 Slice 4) ──────────────────────────────
    // Join GD&T sidecar dimensional tolerances to the diameter callouts + hole
    // rows by face-set, so a readback can answer "the toleranced diameter of the
    // bore pattern" with limits + provenance (and honestly refuse fabricated
    // limits for an unresolved ISO 286 fit class).
    attach_tolerances(model, solid_id, &mut drawing);

    // Equal features are stated once with their count ("4× R5"): after the
    // table and the tolerances, so a tabled or toleranced size heads no count.
    step("attach_tolerances");
    count_equal_features(&mut drawing);
    // A polar pattern's equal lengths are stated once, with their count.
    count_pattern_lengths(
        &plan.features.convention,
        plan.features.round.as_ref(),
        &mut drawing,
    );
    step("count_equal_features");
    // What the sheet now prints twice over -- a chain under its overall
    // length -- prints one dimension as a reference, "(54)".
    super::station_graph::mark_references(
        model,
        solid_id,
        &mut drawing,
        Some(&plan.features.convention),
    );
    step("mark_references");

    // ── Pictorial isometric coexistence (A4 ReplaceIso) ───────────────────────
    // On A4, SECTION A-A replaced the ISO cell entirely — but the sheet must
    // still carry the shaded isometric (Varun 2026-07-14: "I would add a
    // shaded solid isometric to the drawing as well ... its important"). Re-
    // attach it as a compact pictorial in genuinely free sheet space. Runs
    // LAST so its free-space search sees every placed item as an obstacle.
    attach_pictorial_iso(model, solid_id, source, &mut drawing, extents[3], min_span);

    // Features too close together to read from the datum at this scale:
    // circled and drawn again enlarged, located by chains there. Last, so
    // its free-paper search sees every placed item.
    super::detail_view::attach_detail_views(&mut drawing);

    if prof {
        eprintln!(
            "[draw-profile] tail (hole-table+section+gdt+pictorial): {:.1} ms",
            t_tail.elapsed().as_secs_f64() * 1e3
        );
        eprintln!(
            "[draw-profile] TOTAL standard_drawing_auto: {:.1} ms",
            t_all.elapsed().as_secs_f64() * 1e3
        );
    }

    Ok(drawing)
}

/// Re-attach a compact SHADED isometric pictorial after the A4 ReplaceIso rule
/// displaced the ISO cell with SECTION A-A.
///
/// Placement is a deterministic free-rect search: every layout item bbox on
/// the finished sheet is an obstacle (ViewGeometry of dimensioned views is
/// expanded by the lettering's dimension margin left+below — the exact
/// footprint `verify_drawing` polices), and candidate positions are scanned on
/// a fixed 4 mm grid, RIGHTMOST column first, top-to-bottom (the freed band
/// under the section / right of the orthographic grid). The pictorial rect
/// reserves a label band on top so the "ISOMETRIC (scale)" label's preferred
/// above-left slot is free by construction. Once placed, the view is ordinary
/// view geometry — `compute_layout` registers its rect, so labels, GD&T
/// callouts and hole-table placement treat it as inked content and the quality
/// verifier polices collisions against it like any other view.
///
/// The thumbnail is capped at ~30% of the sheet's width (28% height); if no
/// free rect exists even after shrinking to half that, the sheet is left
/// section-only rather than forcing a collision (documented degradation —
/// `verify_drawing` stays the arbiter of what shipped).
fn attach_pictorial_iso(
    model: &BRepModel,
    solid_id: SolidId,
    source: super::types::ViewSource,
    drawing: &mut super::types::Drawing,
    iso_unit_extent: super::types::ViewExtent,
    min_span: f64,
) {
    // Only when the section displaced the ISO cell; sheets that kept their
    // isometric (no section, or A3+ FifthSlot) need nothing.
    if drawing
        .views
        .iter()
        .any(|v| matches!(v.projection, ProjectionType::Isometric))
    {
        return;
    }
    if iso_unit_extent.is_empty() {
        return;
    }

    let Some((pos, s)) = pictorial_slot(drawing, iso_unit_extent) else {
        // No free rect even at the smallest thumbnail: leave the sheet section-
        // only rather than force a collision (the verifier stays green either way).
        return;
    };
    let Ok(mut view) = build_hlr_view(
        model,
        solid_id,
        source,
        ProjectionType::Isometric,
        "ISOMETRIC",
        pos,
        s,
        min_span,
        Some(Vec::new()),
        None,
    ) else {
        return;
    };
    // Pictorial: no dimensions (the orthographic views carry all
    // measurement); shaded raster replaces the wireframe fill and
    // the polylines ride on top as outlines.
    view.dimensions.clear();
    view.shaded_raster = shaded_iso_raster(model, solid_id, view.extent, s);
    drawing.views.push(view);
}

/// Where the pictorial isometric of unit extent `iso_unit_extent` goes on the
/// finished `drawing`: `(position, scale)` of the first free rect a
/// deterministic scan finds, or `None` when none is free even at the smallest
/// thumbnail. See [`attach_pictorial_iso`].
fn pictorial_slot(
    drawing: &super::types::Drawing,
    iso_unit_extent: super::types::ViewExtent,
) -> Option<([f64; 2], f64)> {
    let w = drawing.sheet().width();
    let h = drawing.sheet().height();
    let (ml, mr, mt, mb) = super::svg::frame_margins();
    let letters = drawing.lettering();

    let ew = iso_unit_extent.width().max(1e-9);
    let eh = iso_unit_extent.height().max(1e-9);

    // Obstacles: every inked bbox on the finished sheet, with dimensioned
    // views expanded by the verifier's dimension-footprint margin.
    let layout = super::layout::compute_layout(drawing);
    let mut obstacles: Vec<super::layout::Rect2> = Vec::with_capacity(layout.items.len());
    for it in &layout.items {
        let mut b = it.bbox;
        if it.kind == super::layout::SheetItemKind::ViewGeometry {
            let dimensioned = it
                .owner_view
                .and_then(|i| drawing.views.get(i))
                .map(|v| !v.dimensions.is_empty())
                .unwrap_or(false);
            if dimensioned {
                b.x0 -= letters.dimension_margin();
                b.y1 += letters.dimension_margin();
            }
        }
        obstacles.push(b);
    }

    // Clearance around the pictorial (comfortably above the verifier's 0.5 mm
    // slack) and a reserved band above for the view label.
    const PAD: f64 = 3.0;
    let label_band = letters.title_room() + 1.4;
    // Deterministic scan pitch.
    const STEP: f64 = 4.0;
    // Thumbnail caps: compact pictorial, never a competing fifth "view cell".
    let cap_w = 0.30 * w;
    let cap_h = 0.28 * h;

    for shrink in [1.0, 0.8, 0.65, 0.5] {
        let s = snap_scale(((cap_w * shrink) / ew).min((cap_h * shrink) / eh));
        if !s.is_finite() || s <= 0.0 {
            continue;
        }
        let pw = ew * s;
        let ph = eh * s;
        // Reserved rect: pictorial + side pads + label band on top. Width also
        // reserves the label's own run ("ISOMETRIC (1:2)" ≈ 36 mm in the small
        // lettering)
        // so the label's preferred above-left slot never pokes into a
        // neighbour.
        let bw = (pw + 2.0 * PAD).max(letters.run(40.0));
        let bh = ph + PAD + label_band;

        let x_lo = ml + 2.0;
        let x_hi = w - mr - 2.0 - bw;
        let y_lo = mt + 2.0;
        let y_hi = h - mb - 2.0 - bh;
        if x_hi <= x_lo || y_hi <= y_lo {
            continue;
        }

        let nx = ((x_hi - x_lo) / STEP).floor() as usize;
        let ny = ((y_hi - y_lo) / STEP).floor() as usize;
        for ix in (0..=nx).rev() {
            let x0 = x_lo + ix as f64 * STEP;
            for iy in 0..=ny {
                let y0 = y_lo + iy as f64 * STEP;
                let cand = super::layout::Rect2 {
                    x0,
                    y0,
                    x1: x0 + bw,
                    y1: y0 + bh,
                };
                if obstacles.iter().any(|o| cand.intersects(o, 0.0)) {
                    continue;
                }
                // Free rect found: centre the pictorial inside it, label band
                // on top. Invert the render transform (same algebra as
                // `layout_four_view`'s `place`): sheet_x = pos.x + min_x·s,
                // sheet_y_top = (h − pos.y) − max_y·s.
                let geo_x0 = x0 + (bw - pw) * 0.5;
                let geo_y_top = y0 + label_band;
                let pos = [
                    geo_x0 - iso_unit_extent.min_x * s,
                    h - geo_y_top - iso_unit_extent.max_y * s,
                ];
                return Some((pos, s));
            }
        }
    }
    None
}

// ── GD&T sidecar → drawing builder bridge (Task 6 fix wave) ──────────────────

/// Project a world-space 3D point to 2-D view-space coordinates for the given
/// [`ProjectionType`], delegating to the canonical `project_point` in the
/// projection module so the drawing-bridge and the edge-projection pipeline
/// share a single transform implementation.
fn project_to_view(proj: ProjectionType, p: [f64; 3]) -> [f64; 2] {
    use crate::math::Point3;
    super::projection::project_point(proj, Point3::new(p[0], p[1], p[2]))
}

/// Convert a view-space point `(vx, vy)` to sheet space.
///
/// Sheet coordinates follow SVG convention (y-down, origin top-left).
/// `sheet_h` is the sheet height in mm; `pos` is the view's `position_mm`.
fn view_to_sheet(vx: f64, vy: f64, pos: [f64; 2], scale: f64, sheet_h: f64) -> [f64; 2] {
    [pos[0] + vx * scale, (sheet_h - pos[1]) - vy * scale]
}

/// Choose the best view index for a GD&T annotation whose feature surface
/// is a plane with the given outward normal `normal_w` (world-space, unit).
///
/// Rule: prefer the view whose camera looks MOST NEARLY along the normal so
/// the feature silhouette is a clear edge — the standard engineering
/// convention for dimension and annotation placement.
///
/// Returns `None` when no orthographic view is present in the drawing.
/// Callers **must** skip placement in that case: placing a GD&T symbol in a
/// non-orthographic (isometric / custom) view produces a geometrically wrong
/// position, never a graceful degradation.  A drawing without orthographic
/// views is uncommon but not forbidden (e.g. an isometric-only pictorial
/// reference); it is documented: no orthographic view → no sheet symbology
/// for that item.
///
/// `outward` says `normal_w` is a planar face's OUTWARD normal (its sign
/// means something). Such a face is only pointed at where it is seen: a view
/// it faces (outward normal against the camera). A face no view faces -- a
/// flange's raised face on the underside, with no BOTTOM view -- is hidden
/// face-on from above, so a leader there would point through the part; it
/// goes to the view that sees it EDGE-ON (FRONT first), where it is a drawn
/// line. An axis (`outward == false`) has no side: the most nearly axial
/// view, as before.
fn best_view_for_plane_normal(
    normal_w: [f64; 3],
    outward: bool,
    views: &[super::types::ProjectedView],
) -> Option<usize> {
    // Camera look-at direction (pointing INTO the scene), per orthographic
    // view; Isometric / Custom are skipped for annotation views.
    let cams: Vec<(usize, f64, u8)> = views
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            let rank: u8 = match v.projection {
                ProjectionType::Front => 0,
                ProjectionType::Right => 1,
                ProjectionType::Left => 2,
                ProjectionType::Top => 3,
                ProjectionType::Bottom => 4,
                _ => return None,
            };
            Some((i, dot3(view_dir(&v.projection)?, normal_w), rank))
        })
        .collect();
    if !outward {
        let mut best: Option<(usize, f64)> = None;
        for &(i, dot, _) in &cams {
            if best.is_none_or(|(_, b)| dot.abs() > b) {
                best = Some((i, dot.abs()));
            }
        }
        return best.map(|(i, _)| i);
    }
    // Seen face-on: the view the face turns most toward (dot most negative).
    let mut facing: Option<(usize, f64)> = None;
    for &(i, dot, _) in &cams {
        if dot < -FACE_SEEN_COS && facing.is_none_or(|(_, b)| dot < b) {
            facing = Some((i, dot));
        }
    }
    if let Some((i, _)) = facing {
        return Some(i);
    }
    // Seen edge-on: the view most nearly along the face (|dot| least),
    // FRONT before the side views before TOP / BOTTOM on a tie.
    let mut edge: Option<(usize, f64, u8)> = None;
    for &(i, dot, rank) in &cams {
        let better = edge.is_none_or(|(_, b, r)| {
            dot.abs() < b - 1e-9 || ((dot.abs() - b).abs() <= 1e-9 && rank < r)
        });
        if better {
            edge = Some((i, dot.abs(), rank));
        }
    }
    edge.map(|(i, _, _)| i)
}

/// A planar face is seen face-on in a view when its outward normal turns
/// toward the camera by more than this cosine (60 degrees off the axis).
const FACE_SEEN_COS: f64 = 0.5;

/// Auto-populate `drawing.datum_symbols` and `drawing.fcf_blocks` from the
/// model's GDT sidecar and DRF for `solid_id`.
///
/// # Contract (spec §4 "stored annotations only")
///
/// * **Dangling targets** (a PID that no longer maps to a live face) are not
///   placed: there is no geometry to put the symbol or leader on.  A dangling
///   datum produces no `PlacedDatumSymbol`; a dangling annotation produces no
///   `PlacedFcfBlock`.  They are NOT dropped from the record: the sheet
///   certificate's live-side walk (`certify_drawing`) reports each one the
///   part still carries as a typed `dangling` fact, so the sheet is not sound
///   while the part names a feature it no longer has.
/// * **Leader targets** (`PlacedFcfBlock::leader_to`) are set to the
///   feature face's surface origin projected into the chosen view's sheet
///   space.  This gives the SVG renderer a concrete target to draw the
///   leader toward — the face-edge position in sheet coordinates.
/// * **View choice** follows the plane-normal alignment heuristic
///   (`best_view_for_plane_normal`): annotations land in the view where
///   the feature reads as a clear silhouette edge.
///
/// # Called from
///
/// `standard_drawing_auto` — after hole-table and section-view attachment,
/// so all views are placed and the sheet/scale layout is final.
pub(crate) fn attach_gdt_annotations(
    model: &crate::primitives::topology_builder::BRepModel,
    solid_id: crate::primitives::solid::SolidId,
    drawing: &mut super::types::Drawing,
) {
    use super::types::{PlacedDatumSymbol, PlacedFcfBlock};
    use crate::gdt::drf::{resolve_datum, DatumResolution};
    use crate::primitives::surface::{Cylinder, Plane};

    // ISO 1101 §7.2: tolerances inside FCF cells are bare numbers — no unit
    // suffix (see `fcf_ink`).  The sheet's title-block unit note governs the
    // unit.
    let doc_unit = model.document_unit();

    let sheet_h = drawing.sheet().height();

    // ── Step 1: DRF → datum symbols ──────────────────────────────────────────
    //
    // Each Datum in the DRF for this solid becomes one PlacedDatumSymbol in
    // the view that best shows the datum's feature face edge.
    if let Some(drf) = model.drf.get(&solid_id) {
        for datum in &drf.datums {
            // Resolve the PID to live geometry.  Dangling → skip.
            let res = resolve_datum(model, solid_id, datum);
            let (origin_w, normal_w) = match res {
                DatumResolution::Live { origin, direction } => (
                    [origin.x, origin.y, origin.z],
                    [direction.x, direction.y, direction.z],
                ),
                DatumResolution::Dangling => continue,
            };

            // Choose the best orthographic view.  Skip when none exists —
            // placing a datum symbol in a non-orthographic view would produce
            // a geometrically wrong position (m4: no-orthographic-view guard).
            let outward = matches!(datum.kind, crate::gdt::model::DatumKind::Plane);
            let Some(view_idx) = best_view_for_plane_normal(normal_w, outward, &drawing.views)
            else {
                continue;
            };
            let Some(view) = drawing.views.get(view_idx) else {
                continue;
            };

            // Project the datum feature to sheet space (the symbol anchor
            // point): a plane's on the face itself, where it is drawn (its
            // surface origin can sit on the axis, off the face); an axis's
            // origin.
            let vp = outward
                .then(|| model.face_by_pid(datum.feature))
                .flatten()
                .and_then(|face_id| planar_face_target(model, face_id, view))
                .unwrap_or_else(|| project_to_view(view.projection, origin_w));
            let anchor = view_to_sheet(vp[0], vp[1], view.position_mm, view.scale, sheet_h);

            drawing.datum_symbols.push(PlacedDatumSymbol {
                label: datum.label.clone(),
                anchor,
                owner_view: view_idx,
                // Durable link back to the datum feature (campaign #55 Slice 1):
                // the same hex encoding as `AnnotationWire.feature_pid`. Lets a
                // readback re-resolve the datum live instead of trusting the ink.
                feature_pid: Some(format!("{:032x}", datum.feature.as_u128())),
            });
        }
    }

    // ── Step 2: GDT sidecar annotations → FCF blocks ─────────────────────────
    //
    // Each (feature, annotation) pair in the sidecar produces one
    // PlacedFcfBlock.  The feature face is resolved to get:
    //   - its surface origin (→ leader_to)
    //   - its surface normal (→ view choice)
    //
    // Solid scoping (C-1 fix): the GDT sidecar is model-wide (keyed by PID),
    // so we must filter to the drawn solid's face set — mirroring the
    // solid_face_ids pattern in api-server/src/handlers/gdt.rs.  Build the
    // drawn solid's face-id set once, then skip any annotation whose resolved
    // face-id is not in it.  Dangling PIDs (face gone) are skipped in the
    // existing check below; we do not attempt to attribute them to any solid.
    let drawn_solid_faces: std::collections::HashSet<crate::primitives::face::FaceId> = {
        let mut set = std::collections::HashSet::new();
        if let Some(solid_data) = model.solids.get(solid_id) {
            let mut shell_ids = vec![solid_data.outer_shell];
            shell_ids.extend(solid_data.inner_shells.iter().copied());
            shell_ids.extend(solid_data.peer_shells.iter().copied());
            for sid in shell_ids {
                if let Some(shell) = model.shells.get(sid) {
                    set.extend(shell.faces.iter().copied());
                }
            }
        }
        set
    };

    for (feature_pid, annotations) in model.gdt.iter() {
        // Resolve the PID to a live face.  Dangling → skip the whole feature.
        let Some(face_id) = model.face_by_pid(feature_pid) else {
            continue;
        };
        // Foreign-solid annotation: skip faces that belong to a different solid.
        if !drawn_solid_faces.contains(&face_id) {
            continue;
        }
        let Some(face_data) = model.faces.get(face_id) else {
            continue;
        };
        let Some(surface) = model.surfaces.get(face_data.surface_id) else {
            continue;
        };

        // Extract world-space position and normal for this face's surface.
        // We support Plane and Cylinder (the two kinds `designate_datum`
        // accepts); other surfaces produce a fallback position at the origin.
        let (origin_w, normal_w): ([f64; 3], [f64; 3]) =
            if let Some(plane) = surface.as_any().downcast_ref::<Plane>() {
                let n = plane.normal * face_data.orientation.sign();
                (
                    [plane.origin.x, plane.origin.y, plane.origin.z],
                    [n.x, n.y, n.z],
                )
            } else if let Some(cyl) = surface.as_any().downcast_ref::<Cylinder>() {
                (
                    [cyl.origin.x, cyl.origin.y, cyl.origin.z],
                    [cyl.axis.x, cyl.axis.y, cyl.axis.z],
                )
            } else {
                // Unknown surface kind: fall back to world origin with Z normal.
                // A dangling-equivalent situation — the FCF still renders but
                // its leader will point at (0,0,0) in the first view, which is
                // visually wrong. Accept this honestly; the honesty contract
                // only guarantees no fabrication, not perfect aesthetics.
                ([0.0, 0.0, 0.0], [0.0, 0.0, 1.0])
            };

        // Choose the view for this annotation.  Skip when no orthographic
        // view exists — placing an FCF in a non-orthographic view produces
        // a wrong position (m4: no-orthographic-view guard).
        let is_plane = surface.as_any().downcast_ref::<Plane>().is_some();
        let Some(view_idx) = best_view_for_plane_normal(normal_w, is_plane, &drawing.views) else {
            continue;
        };
        let Some(view) = drawing.views.get(view_idx) else {
            continue;
        };

        // The leader's target, in the view: for a plane, a point ON the face
        // (its surface origin can lie anywhere on the plane: a revolved
        // flange's raised face has it on the axis, inside the bore, so the
        // flatness leader pointed into the hole), in a view that sees it; for
        // a cylinder, its axis point (a hole's centre;
        // `drawing_reattach_leader` can end it on the hole's edge).
        let vp = if is_plane {
            planar_face_target(model, face_id, view)
                .unwrap_or_else(|| project_to_view(view.projection, origin_w))
        } else {
            project_to_view(view.projection, origin_w)
        };
        let leader_to = view_to_sheet(vp[0], vp[1], view.position_mm, view.scale, sheet_h);

        // Build one PlacedFcfBlock per annotation on this feature.
        for (annotation_index, ann) in annotations.iter().enumerate() {
            // A thread is part of the hole's callout, and one nobody has
            // confirmed is a question in the notes. Neither is a frame, and a
            // hole stated as plain is drawn as it is.
            use crate::gdt::model::Annotation;
            if matches!(ann, Annotation::Thread(_) | Annotation::PlainHole(_)) {
                continue;
            }
            let FcfInk {
                glyph,
                tolerance: tol_text,
                datums: datum_labels,
            } = fcf_ink(ann, doc_unit);

            // The anchor (top-left of the FCF frame) is placed 8 mm outside the
            // leader target, in the direction of the datum feature's normal
            // projected into the view.  This gives a clean standoff from the
            // feature edge so the frame doesn't overlap the geometry.
            // NOTE: layout.rs place_gdt_annotations will reposition via the
            // collision ladder; the anchor here is the initial preferred position
            // that the ladder starts from.
            let nv = project_to_view(view.projection, normal_w);
            let len = (nv[0] * nv[0] + nv[1] * nv[1]).sqrt().max(1e-9);
            let (unx, uny) = (nv[0] / len, nv[1] / len);
            // Initial FCF anchor offset along the projected feature normal —
            // the preferred starting position that the layout collision ladder
            // in `layout.rs::place_gdt_annotations` starts from.
            const GDT_ANCHOR_STANDOFF: f64 = 12.0;
            let anchor_v = [
                vp[0] + unx * GDT_ANCHOR_STANDOFF,
                vp[1] + uny * GDT_ANCHOR_STANDOFF,
            ];
            let anchor = view_to_sheet(
                anchor_v[0],
                anchor_v[1],
                view.position_mm,
                view.scale,
                sheet_h,
            );

            drawing.fcf_blocks.push(PlacedFcfBlock {
                characteristic_glyph: glyph,
                tolerance_text: tol_text,
                datum_labels,
                anchor,
                leader_to: Some(leader_to),
                owner_view: view_idx,
                // Durable link back to the toleranced feature + the exact
                // sidecar annotation (campaign #55 Slice 1): the resolved
                // identity `attach_gdt_annotations` previously discarded, so a
                // readback can trace the ink to the kernel's live GD&T verdict.
                feature_pid: Some(format!("{:032x}", feature_pid.as_u128())),
                annotation_index: Some(annotation_index),
                annotation_id: model
                    .gdt
                    .annotation_id(feature_pid, annotation_index)
                    .map(str::to_string),
            });
        }
    }
}

/// Grid a planar face's target is searched on, per side.
const FACE_TARGET_GRID: usize = 48;

/// Where a leader to the planar face `face_id` ends in `view` (view space,
/// pre-scale): the point inside the face's outline -- inside its outer loop,
/// outside its holes -- farthest from every line the view draws, so the
/// leader lands on the face itself where no other feature is drawn (a
/// flange's raised face: the clear band of its annulus, never the bore). A
/// face seen edge-on is a line: the middle of its first edge. `None` when the
/// face has no loops to sample.
fn planar_face_target(
    model: &crate::primitives::topology_builder::BRepModel,
    face_id: crate::primitives::face::FaceId,
    view: &super::types::ProjectedView,
) -> Option<[f64; 2]> {
    let face = model.faces.get(face_id)?;
    let mut segs: Vec<[[f64; 2]; 2]> = Vec::new();
    // Where each loop's segments start in `segs` (the outer loop first).
    let mut loop_starts: Vec<usize> = Vec::new();
    for loop_id in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
        loop_starts.push(segs.len());
        let Some(lp) = model.loops.get(loop_id) else {
            continue;
        };
        for edge_id in &lp.edges {
            let Some(edge) = model.edges.get(*edge_id) else {
                continue;
            };
            let Some(curve) = model.curves.get(edge.curve_id) else {
                continue;
            };
            let n = if curve.is_linear(crate::math::Tolerance::default()) {
                2
            } else {
                32
            };
            let (t0, t1) = (edge.param_range.start, edge.param_range.end);
            let mut prev: Option<[f64; 2]> = None;
            for i in 0..n {
                let t = t0 + (t1 - t0) * i as f64 / (n - 1) as f64;
                let Ok(p) = curve.point_at(t) else {
                    prev = None;
                    continue;
                };
                let q = project_to_view(view.projection, [p.x, p.y, p.z]);
                if let Some(a) = prev {
                    segs.push([a, q]);
                }
                prev = Some(q);
            }
        }
    }
    let first = *segs.first()?;
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for s in &segs {
        for p in s {
            x0 = x0.min(p[0]);
            y0 = y0.min(p[1]);
            x1 = x1.max(p[0]);
            y1 = y1.max(p[1]);
        }
    }
    let mid = [
        0.5 * (first[0][0] + first[1][0]),
        0.5 * (first[0][1] + first[1][1]),
    ];
    if x1 - x0 < 1e-6 || y1 - y0 < 1e-6 {
        return Some(edge_on_target(&segs, &loop_starts, view).unwrap_or(mid));
    }
    let seg_dist = |p: [f64; 2], s: &[[f64; 2]; 2]| -> f64 {
        let (dx, dy) = (s[1][0] - s[0][0], s[1][1] - s[0][1]);
        let l2 = dx * dx + dy * dy;
        let t = if l2 <= 1e-18 {
            0.0
        } else {
            (((p[0] - s[0][0]) * dx + (p[1] - s[0][1]) * dy) / l2).clamp(0.0, 1.0)
        };
        (p[0] - s[0][0] - t * dx).hypot(p[1] - s[0][1] - t * dy)
    };
    // Inside the face: an odd number of its loop segments crosses the ray
    // from the point toward +x (outer loop and holes alike).
    let inside = |p: [f64; 2]| -> bool {
        let mut odd = false;
        for s in &segs {
            let (a, b) = (s[0], s[1]);
            if (a[1] > p[1]) != (b[1] > p[1]) {
                let x = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
                if x > p[0] {
                    odd = !odd;
                }
            }
        }
        odd
    };
    let view_lines: Vec<[[f64; 2]; 2]> = view
        .polylines
        .iter()
        .chain(view.hidden_polylines.iter())
        .flat_map(|pl| {
            pl.points
                .windows(2)
                .map(|w| [w[0], w[1]])
                .collect::<Vec<_>>()
        })
        .collect();
    let mut best: Option<([f64; 2], f64)> = None;
    for i in 0..FACE_TARGET_GRID {
        for j in 0..FACE_TARGET_GRID {
            let p = [
                x0 + (x1 - x0) * (i as f64 + 0.5) / FACE_TARGET_GRID as f64,
                y0 + (y1 - y0) * (j as f64 + 0.5) / FACE_TARGET_GRID as f64,
            ];
            if !inside(p) {
                continue;
            }
            let mut clear = segs.iter().map(|s| seg_dist(p, s)).fold(f64::MAX, f64::min);
            for s in &view_lines {
                clear = clear.min(seg_dist(p, s));
            }
            for c in view.circles.iter().chain(view.hidden_circles.iter()) {
                clear = clear.min(((p[0] - c.cx).hypot(p[1] - c.cy) - c.r).abs());
            }
            if best.is_none_or(|(_, b)| clear > b + 1e-9) {
                best = Some((p, clear));
            }
        }
    }
    Some(best.map_or(mid, |(p, _)| p))
}

/// Where a leader ends on a planar face seen EDGE-ON (its outline projects to
/// one line): a point of that line on material -- inside the outer loop's
/// span, outside every hole's span (a flange's raised face from the side:
/// the ring beside the bore, never across it) -- farthest from the view's
/// lines that cross or end near it (hidden bores, bolt holes, steps); lines
/// lying along the face's own line are the face itself and do not count.
/// `None` when no such point exists.
fn edge_on_target(
    segs: &[[[f64; 2]; 2]],
    loop_starts: &[usize],
    view: &super::types::ProjectedView,
) -> Option<[f64; 2]> {
    let outer_end = loop_starts.get(1).copied().unwrap_or(segs.len());
    let span = |ss: &[[[f64; 2]; 2]]| -> Option<([f64; 2], [f64; 2])> {
        let mut pts = ss.iter().flat_map(|s| s.iter().copied());
        let first = pts.next()?;
        Some(pts.fold((first, first), |(lo, hi), p| {
            (
                [lo[0].min(p[0]), lo[1].min(p[1])],
                [hi[0].max(p[0]), hi[1].max(p[1])],
            )
        }))
    };
    let (lo, hi) = span(segs.get(..outer_end)?)?;
    // The face's line runs along x (seen from the side) or along y.
    let along_x = hi[0] - lo[0] >= hi[1] - lo[1];
    let (a, b) = if along_x {
        (lo[0], hi[0])
    } else {
        (lo[1], hi[1])
    };
    let fixed = if along_x {
        0.5 * (lo[1] + hi[1])
    } else {
        0.5 * (lo[0] + hi[0])
    };
    if b - a < 1e-6 {
        return None;
    }
    let holes: Vec<(f64, f64)> = loop_starts
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(k, &s)| {
            let e = loop_starts.get(k + 1).copied().unwrap_or(segs.len());
            let (l, h) = span(segs.get(s..e)?)?;
            Some(if along_x { (l[0], h[0]) } else { (l[1], h[1]) })
        })
        .collect();
    let on_line = |p: [f64; 2]| -> bool {
        let off = if along_x { p[1] } else { p[0] };
        (off - fixed).abs() < 1e-6
    };
    let cross: Vec<[[f64; 2]; 2]> = view
        .polylines
        .iter()
        .chain(view.hidden_polylines.iter())
        .flat_map(|pl| {
            pl.points
                .windows(2)
                .map(|w| [w[0], w[1]])
                .collect::<Vec<_>>()
        })
        .filter(|s| !(on_line(s[0]) && on_line(s[1])))
        .collect();
    let point = |u: f64| if along_x { [u, fixed] } else { [fixed, u] };
    let seg_dist = |p: [f64; 2], s: &[[f64; 2]; 2]| -> f64 {
        let (dx, dy) = (s[1][0] - s[0][0], s[1][1] - s[0][1]);
        let l2 = dx * dx + dy * dy;
        let t = if l2 <= 1e-18 {
            0.0
        } else {
            (((p[0] - s[0][0]) * dx + (p[1] - s[0][1]) * dy) / l2).clamp(0.0, 1.0)
        };
        (p[0] - s[0][0] - t * dx).hypot(p[1] - s[0][1] - t * dy)
    };
    let mut best: Option<([f64; 2], f64)> = None;
    for i in 0..FACE_TARGET_GRID {
        let u = a + (b - a) * (i as f64 + 0.5) / FACE_TARGET_GRID as f64;
        if holes.iter().any(|&(l, h)| u > l - 1e-9 && u < h + 1e-9) {
            continue;
        }
        let p = point(u);
        // The span's own ends count as lines too: keep off the corners.
        let mut clear = (u - a).min(b - u);
        for s in &cross {
            clear = clear.min(seg_dist(p, s));
        }
        if best.is_none_or(|(_, c)| clear > c + 1e-9) {
            best = Some((p, clear));
        }
    }
    best.map(|(p, _)| p)
}

/// What a sheet inks for one GD&T annotation: the characteristic glyph, the
/// tolerance compartment, the datum compartments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FcfInk {
    pub glyph: String,
    pub tolerance: String,
    pub datums: Vec<String>,
}

/// The ink for `annotation` in `unit` — the ONE rendering both
/// [`attach_gdt_annotations`] (building the sheet) and the sheet certificate
/// (checking an existing sheet against the model) use, so "the sheet shows
/// what the model carries" is a string comparison, not two renderers agreeing
/// by luck.
///
/// ISO 1101 §7.2: tolerances inside FCF cells are bare numbers (no unit
/// suffix; the title-block unit note governs). A material-condition modifier
/// follows its value as the circled letter (Ⓜ / Ⓛ); RFS carries no symbol.
pub(crate) fn fcf_ink(
    annotation: &crate::gdt::model::Annotation,
    unit: crate::units::LengthUnit,
) -> FcfInk {
    use crate::gdt::model::{Annotation, MaterialModifier, ToleranceBound};
    let fmt_tol = |v: f64| unit.format_gdt_tolerance(v);
    let modifier = |m: MaterialModifier| match m {
        MaterialModifier::Rfs => "",
        MaterialModifier::Mmc => " \u{24C2}",
        MaterialModifier::Lmc => " \u{24C1}",
    };
    match annotation {
        Annotation::Geometric(fcf) => FcfInk {
            glyph: fcf.characteristic.iso_glyph().to_string(),
            tolerance: format!("{}{}", fmt_tol(fcf.tolerance_value), modifier(fcf.modifier)),
            datums: fcf
                .datum_refs
                .iter()
                .map(|d| format!("{}{}", d.label, modifier(d.modifier)))
                .collect(),
        },
        Annotation::Dimensional(dim_tol) => {
            // Dimensional tolerances: render as ±-value or limits. No glyph
            // for size tolerances.
            let tolerance = match &dim_tol.bound {
                ToleranceBound::PlusMinus { plus, minus } => {
                    if (plus - minus).abs() < 1e-9 {
                        format!("\u{00B1}{}", fmt_tol(*plus))
                    } else {
                        format!("+{}/\u{2212}{}", fmt_tol(*plus), fmt_tol(*minus))
                    }
                }
                ToleranceBound::Limits { upper, lower } => {
                    format!("{}/{}", fmt_tol(*upper), fmt_tol(*lower))
                }
                ToleranceBound::Fit(fc) => fc.designation.clone(),
            };
            FcfInk {
                glyph: String::new(),
                tolerance,
                datums: Vec::new(),
            }
        }
        // Stated by the hole's own callout, never by a frame.
        Annotation::Thread(claim) => FcfInk {
            glyph: String::new(),
            tolerance: claim.label(unit),
            datums: Vec::new(),
        },
        // An answer about the hole, with nothing to print.
        Annotation::PlainHole(_) => FcfInk {
            glyph: String::new(),
            tolerance: "PLAIN HOLE".to_string(),
            datums: Vec::new(),
        },
    }
}

/// Join GD&T sidecar DIMENSIONAL tolerances to the sheet's diameter callouts and
/// hole-table rows by PID / face-set (campaign #55 Slice 4).
///
/// A `GdtSidecar` `Annotation::Dimensional` is authored on a FEATURE persistent
/// id; this resolves that PID to a live face and attaches the tolerance to every
/// diameter dimension and hole row that names that face — the same face-set
/// scoping [`attach_gdt_annotations`] uses. So "the toleranced diameter of the
/// bore pattern" is answerable with limits + provenance.
///
/// Honesty: the limits come from
/// [`DimensionalTolerance::limit_range`](crate::gdt::model::DimensionalTolerance::limit_range)
/// — an unresolved ISO 286 `Fit` yields `limits: None` + `designation:
/// Some("H7")`, never a fabricated numeric envelope.
pub(crate) fn attach_tolerances(
    model: &crate::primitives::topology_builder::BRepModel,
    solid_id: crate::primitives::solid::SolidId,
    drawing: &mut super::types::Drawing,
) {
    use super::types::ToleranceRef;
    use crate::gdt::model::{Annotation, ToleranceBound};

    // The drawn solid's face set (skip foreign-solid annotations, same as the
    // GD&T bridge).
    let drawn_faces: std::collections::HashSet<crate::primitives::face::FaceId> = {
        let mut set = std::collections::HashSet::new();
        if let Some(solid_data) = model.solids.get(solid_id) {
            let mut shell_ids = vec![solid_data.outer_shell];
            shell_ids.extend(solid_data.inner_shells.iter().copied());
            shell_ids.extend(solid_data.peer_shells.iter().copied());
            for sid in shell_ids {
                if let Some(shell) = model.shells.get(sid) {
                    set.extend(shell.faces.iter().copied());
                }
            }
        }
        set
    };

    for (feature_pid, annotations) in model.gdt.iter() {
        // Resolve the feature PID to a live face; dangling → nothing to join.
        let Some(face_id) = model.face_by_pid(feature_pid) else {
            continue;
        };
        if !drawn_faces.contains(&face_id) {
            continue;
        }
        for (annotation_index, ann) in annotations.iter().enumerate() {
            let Annotation::Dimensional(dt) = ann else {
                continue;
            };
            let (kind, designation) = match &dt.bound {
                ToleranceBound::PlusMinus { .. } => ("plus_minus", None),
                ToleranceBound::Limits { .. } => ("limits", None),
                ToleranceBound::Fit(fc) => ("fit", Some(fc.designation.clone())),
            };
            let tref = ToleranceRef {
                feature_pid: Some(format!("{:032x}", feature_pid.as_u128())),
                annotation_index,
                kind: kind.to_string(),
                nominal: dt.nominal,
                limits: dt.limit_range().map(|(lo, hi)| [lo, hi]),
                designation,
            };
            // Diameter callouts naming this face.
            for view in &mut drawing.views {
                for dim in &mut view.dimensions {
                    if dim.kind == "diameter" && dim.entities.contains(&face_id) {
                        dim.tolerance = Some(tref.clone());
                    }
                }
            }
            // Hole-table rows naming this face.
            for hole in &mut drawing.hole_sites {
                if hole.face_entities.contains(&face_id) {
                    hole.tolerance = Some(tref.clone());
                }
            }
        }
    }
}

/// Whole-part AABB extents `[x, y, z]` from the extraction's extent records.
///
/// CONTRACT (with `extract_dimensions` in readable/dimensions.rs): the
/// whole-part AABB extents are emitted with `kind == "extent"` AND an
/// EMPTY `entities` list — that emptiness is the discriminator between
/// "whole-part extent" and any future face-scoped extent record. `kind`
/// is the primary key here; `entities.is_empty()` is the whole-part
/// qualifier. If extraction ever starts emitting extent records WITH
/// entity ids, those are face-scoped and must NOT feed part_extents —
/// this filter is load-bearing for THRU detection AND the section-plane
/// interior-bore rule: dropping it would shrink an extent to a face
/// extent and misclassify THRU bores as blind / interior bores as
/// breakout. Axes with no extent record fall back to `f64::MAX`
/// (conservative: everything reads as blind / interior on that axis).
fn whole_part_extents(dims: &[crate::readable::DimensionRecord]) -> [f64; 3] {
    let mut ext = [f64::INFINITY; 3];
    for d in dims {
        if d.kind == "extent" && d.entities.is_empty() {
            let ax = d.direction;
            let idx = if ax[0].abs() >= ax[1].abs() && ax[0].abs() >= ax[2].abs() {
                0
            } else if ax[1].abs() >= ax[2].abs() {
                1
            } else {
                2
            };
            // Take the minimum of what we see (extent records are one per axis).
            if d.value < ext[idx] {
                ext[idx] = d.value;
            }
        }
    }
    [
        if ext[0].is_finite() { ext[0] } else { f64::MAX },
        if ext[1].is_finite() { ext[1] } else { f64::MAX },
        if ext[2].is_finite() { ext[2] } else { f64::MAX },
    ]
}

/// The world axis a principal view looks along; `None` for any other view.
pub(crate) fn line_of_sight(projection: &ProjectionType) -> Option<usize> {
    match projection {
        ProjectionType::Front => Some(1),
        ProjectionType::Top | ProjectionType::Bottom => Some(2),
        ProjectionType::Right | ProjectionType::Left => Some(0),
        _ => None,
    }
}

/// The records a hole table is built from: those of the part's bores, with
/// the walls and floors of a recognised hole's entry left out (a counterbore
/// is not a hole of its own), and everything that is no diameter.
pub(crate) fn bore_records(
    all_dims: &[crate::readable::DimensionRecord],
    bore_faces: &std::collections::HashSet<u32>,
    holes: Option<&super::hole_features::HoleFeatures>,
) -> Vec<crate::readable::DimensionRecord> {
    let secondary: std::collections::HashSet<u32> = holes
        .map(|hf| {
            hf.stacks
                .iter()
                .flat_map(|s| s.entry_faces.iter().chain(&s.floor_faces).copied())
                .collect()
        })
        .unwrap_or_default();
    all_dims
        .iter()
        .filter(|d| d.kind != "diameter" || d.entities.iter().any(|e| bore_faces.contains(e)))
        .filter(|d| d.kind != "diameter" || !d.entities.iter().any(|e| secondary.contains(e)))
        .cloned()
        .collect()
}

/// The world axis most bores of `dims` ([`bore_records`]) run along: the one
/// the hole table's view looks along.
pub(crate) fn most_common_bore_axis(dims: &[crate::readable::DimensionRecord]) -> usize {
    let mut axis_votes = [0usize; 3];
    for d in dims {
        if d.kind != "diameter" || d.entities.is_empty() {
            continue;
        }
        if let Some(ax) = d.axis {
            let abs = [ax[0].abs(), ax[1].abs(), ax[2].abs()];
            let dom = if abs[0] >= abs[1] && abs[0] >= abs[2] {
                0
            } else if abs[1] >= abs[2] {
                1
            } else {
                2
            };
            axis_votes[dom] += 1;
        }
    }
    axis_votes
        .iter()
        .enumerate()
        .max_by_key(|&(_, &v)| v)
        .map(|(i, _)| i)
        .unwrap_or(2) // default Z
}

/// Populate `drawing.hole_sites` and `drawing.axial_view_idx` from
/// pre-computed dimension records.  Called from `standard_drawing_auto`
/// which extracts `dims` once and shares them with the section builder.
///
/// `bore_faces` is the material-side qualifier from
/// [`crate::readable::bore_face_ids`]: face ids of CONCAVE cylindrical faces
/// (outward normal toward the axis). Only diameter records whose entity set
/// intersects it feed the hole table — a boss or the part's own OD face also
/// gets diameter/length/position records from extraction, but those are the
/// part's silhouette, not holes, and tabling them would both put a lying
/// "THRU" row on the sheet and wrongly suppress their position dims.
fn attach_hole_table_from_dims(
    all_dims: &[crate::readable::DimensionRecord],
    bore_faces: &std::collections::HashSet<u32>,
    drawing: &mut super::types::Drawing,
) {
    use super::hole_table::build_hole_table;

    // Bore-only qualification (final-review I-1): drop diameter records whose
    // faces are not cavities. Length/position records keyed to those faces
    // become inert (build_hole_table only creates sites from diameter
    // records), and the axis-vote / bore-centre passes below then see bores
    // only. Non-feature records (empty entities: whole-part extents) pass.
    //
    // A recognised hole stack is ONE row: its counterbore wall is not a
    // separate hole, so its diameter record does not seed a site.
    let dims = bore_records(all_dims, bore_faces, drawing.hole_features.as_ref());

    // Part extents for THRU detection (see `whole_part_extents` for the
    // extraction contract this depends on).
    let part_extents = whole_part_extents(&dims);

    let mut sites = build_hole_table(&dims, part_extents);
    if sites.is_empty() {
        // No cylindrical bores — no hole table.
        return;
    }

    // Find the axial view. The bore axes are stored in the diameter records.
    // Collect the dominant bore axis (most common dominant axis among bore records).
    let dominant_bore_axis = most_common_bore_axis(&dims);

    // The table's view: the first that looks along the most common bore axis.
    let axial_view_idx = drawing
        .views
        .iter()
        .position(|v| line_of_sight(&v.projection) == Some(dominant_bore_axis));
    drawing.axial_view_idx = axial_view_idx;

    if let Some(hf) = &drawing.hole_features {
        // The row states the whole stack, THRU/blind read from topology.
        let mut called_out = hf.callout_faces();
        if let Some(rp) = &drawing.round_part {
            called_out.extend(rp.callout_faces());
        }
        if let Some(along) = super::layout::table_line_of_sight(drawing) {
            called_out.extend(
                sites
                    .iter()
                    .filter(|s| !super::layout::may_have_a_row(drawing, s, along))
                    .flat_map(|s| s.face_entities.iter().copied()),
            );
        }
        let looking = axial_view_idx
            .and_then(|i| drawing.views.get(i))
            .and_then(|v| view_dir(&v.projection));
        super::hole_features::restate_hole_sites(&mut sites, hf, &called_out, looking);
    }

    // Attach axial-view 2D centres to each site.
    //
    // Strategy: for each HoleSite, we know its (x_mm, y_mm) position offsets
    // from the part corner datum. The position records carry the datum origin
    // in `datum.origin`. So the bore world-centre along the two perpendicular
    // axes is: datum.origin[perp_i] + site.x_mm (or y_mm).
    //
    // We then project that 3D centre into the axial view (2D) and match it
    // to the nearest unassigned circle in that view (by distance to circle
    // centre, within 1 mm tolerance). Each circle is consumed exactly once so
    // no two sites share a circle.
    if let Some(ax_idx) = axial_view_idx {
        // Collect bore world centres keyed by (x_mm, y_mm) from position records.
        // For a Z-axis bore the datum.origin gives the part corner in world space.
        // bore_world[perp0] = datum.origin[perp0] + position_value[perp0]
        // bore_world[perp1] = datum.origin[perp1] + position_value[perp1]
        // bore_world[dominant] = datum.origin[dominant] (at the drilled-face plane)
        //
        // Build per-entity-set → bore_world_centre.
        let mut bore_centres: std::collections::HashMap<Vec<u32>, [f64; 3]> =
            std::collections::HashMap::new();

        for d in &dims {
            if d.kind == "diameter" && !d.entities.is_empty() {
                let mut key = d.entities.clone();
                key.sort_unstable();
                if bore_centres.contains_key(&key) {
                    continue; // already computed
                }
                let axis = match d.axis {
                    Some(a) => a,
                    None => continue,
                };
                let abs = [axis[0].abs(), axis[1].abs(), axis[2].abs()];
                let dominant = if abs[0] >= abs[1] && abs[0] >= abs[2] {
                    0
                } else if abs[1] >= abs[2] {
                    1
                } else {
                    2
                };
                let perps = match dominant {
                    0 => [1usize, 2],
                    1 => [0, 2],
                    _ => [0, 1],
                };

                let pos_recs = super::hole_table::measured_by(&key, &dims, "position");
                if !pos_recs.is_empty() {
                    // Use the datum origin from the first position record.
                    let datum_origin = pos_recs
                        .iter()
                        .find_map(|r| r.datum.as_ref().map(|dt| dt.origin))
                        .unwrap_or([0.0; 3]);
                    let mut centre = datum_origin;
                    for pr in &pos_recs {
                        // Direction tells us which perpendicular axis this is.
                        let dir = pr.direction;
                        let perp_idx = if dir[perps[0]].abs() > dir[perps[1]].abs() {
                            perps[0]
                        } else {
                            perps[1]
                        };
                        let sign = if dir[perp_idx] >= 0.0 { 1.0 } else { -1.0 };
                        centre[perp_idx] = datum_origin[perp_idx] + pr.value * sign;
                    }
                    bore_centres.insert(key, centre);
                } else {
                    // No position records: fall back to the diameter record anchor
                    // minus the bore radius in the seam direction (anchor is on the
                    // lateral face rim, so subtract radius to get the axis).
                    let rd = d.direction; // seam direction (from axis toward rim)
                    let radius = d.value * 0.5;
                    let centre = [
                        d.anchor[0] - rd[0] * radius,
                        d.anchor[1] - rd[1] * radius,
                        d.anchor[2] - rd[2] * radius,
                    ];
                    bore_centres.insert(key, centre);
                }
            }
        }

        let view = &drawing.views[ax_idx];

        // ── Entity-keyed site → circle assignment ──────────────────────────
        //
        // The projected circle carries `face_ids` — every B-Rep face adjacent
        // to the rim edges that produced it (populated at the projection site
        // in `project_solid_edges_visibility`). The site carries the bore's
        // lateral-face ids (`HoleSite::face_entities`, from the diameter
        // extraction record). A non-empty intersection IS this bore's rim:
        // no coordinate heuristics, no greedy consumption, correct for
        // off-origin and transformed parts by construction. A through-bore
        // has two coaxial rims (top + bottom) sharing the lateral face; in
        // the axial view they project to the same centre, so matching either
        // anchors the tag identically. The radius gate keeps a same-face but
        // different-radius rim (e.g. a chamfer ring) from matching.
        for site in &mut sites {
            // The bore's exact world axis, independent of whether it was ever
            // DIMENSIONED. `bore_centres` derives it from position records
            // when they exist and from the diameter record's rim anchor when
            // they do not — both exact, neither defaulted. Recorded before
            // the tag-callout match below so it is set even when the rim does
            // not survive projection as an analytic circle.
            {
                let mut key = site.face_entities.clone();
                key.sort_unstable();
                site.world_centre = bore_centres.get(&key).copied();
            }
            let r_target = site.diameter_mm * 0.5;
            let r_ok = |r: f64| (r - r_target).abs() < r_target * 0.05 + 0.1;
            let matched = view
                .circles
                .iter()
                .chain(view.hidden_circles.iter())
                .find(|c| r_ok(c.r) && c.face_ids.iter().any(|f| site.face_entities.contains(f)));
            if let Some(c) = matched {
                site.axial_centre = Some([c.cx, c.cy]);
                continue;
            }
            // Fallback: the rim did not survive projection as an analytic
            // circle (e.g. a mixed-visibility rim rendered as arc polylines).
            // Project the bore's analytic world centre from the extraction
            // records — still exact data, just not snapped to drawn ink.
            let mut key = site.face_entities.clone();
            key.sort_unstable();
            if let Some(&wc) = bore_centres.get(&key) {
                site.axial_centre = Some(project_point(view.projection, Point3::from(wc)));
            }
        }
    }

    // The table prints its numbers the way the dimensions do.
    let unit = drawing.document_unit;
    for site in &mut sites {
        for label in [
            &mut site.x_label,
            &mut site.y_label,
            &mut site.dia_label,
            &mut site.depth_label,
        ] {
            *label = drafting_number_text(label, unit);
        }
    }
    drawing.hole_sites = sites;
    call_out_untabled_holes(drawing);
    say_far_side(drawing);
}

/// A hole with no row in the table is stated by its diameter's callout, where
/// it is round, so that callout says what the row would have: size, depth and
/// entry (`Ø5 ↧ 12`). A bare `Ø5` leaves how deep to drill to be guessed.
fn call_out_untabled_holes(drawing: &mut super::types::Drawing) {
    let Some(along) = super::layout::table_line_of_sight(drawing) else {
        return;
    };
    let unit = drawing.document_unit;
    let stated: Vec<(Vec<u32>, String)> = drawing
        .hole_sites
        .iter()
        .filter(|s| !super::layout::may_have_a_row(drawing, s, along))
        .filter_map(|s| {
            let stack = drawing.hole_features.as_ref().and_then(|hf| {
                s.face_entities
                    .iter()
                    .find_map(|&f| hf.stack_of_drill_face(f))
            });
            let label = match stack {
                Some(stack) => stack.label(),
                None if s.depth_mm.is_some() => format!("{} {}", s.dia_label, s.depth_label),
                None => return None,
            };
            Some((s.face_entities.clone(), drafting_number_text(&label, unit)))
        })
        .collect();
    for d in drawing.views.iter_mut().flat_map(|v| &mut v.dimensions) {
        if d.kind != "diameter" {
            continue;
        }
        let hole = stated
            .iter()
            .find(|(faces, _)| d.entities.iter().any(|e| faces.contains(e)));
        if let Some((_, label)) = hole {
            d.label.clone_from(label);
        }
    }
}

/// What a callout ends with when its hole is drilled, or counterbored, from
/// the side the view does not show.
const FAR_SIDE: &str = " FAR SIDE";

/// A callout stands in the view its hole is round in, which shows one side of
/// the part. A hole that is worked from the other side says so: without it a
/// machinist drills the face they are looking at.
fn say_far_side(drawing: &mut super::types::Drawing) {
    let Some(hf) = &drawing.hole_features else {
        return;
    };
    for view in &mut drawing.views {
        let Some(looking) = view_dir(&view.projection) else {
            continue;
        };
        for d in &mut view.dimensions {
            let far = states_whole_hole(d)
                && d.entities
                    .iter()
                    .find_map(|&f| hf.stack_of_drill_face(f))
                    .is_some_and(|s| s.is_worked_from_behind(looking));
            if far {
                d.label.push_str(FAR_SIDE);
            }
        }
    }
}

/// Equal holes drilled from both faces at the same places: one callout, "8×
/// Ø3.3 ↧ 10.1, 4 EACH SIDE", in place of two whose leaders end on the same
/// circles. `kept` holds a view's callouts with their members counted and
/// their counts not yet written. Any far hole without its near one leaves
/// both callouts as they are.
fn pair_both_sides(kept: &mut Vec<Dimension2d>) {
    let centre = |d: &Dimension2d| [0.5 * (d.a[0] + d.b[0]), 0.5 * (d.a[1] + d.b[1])];
    let places = |d: &Dimension2d| {
        if d.member_points.is_empty() {
            vec![centre(d)]
        } else {
            d.member_points.clone()
        }
    };
    let mut far = 0;
    while far < kept.len() {
        let near = kept[far].label.strip_suffix(FAR_SIDE).and_then(|base| {
            kept.iter().position(|n| {
                n.kind == "diameter" && n.kind == kept[far].kind && n.label == base && {
                    let (p, q) = (places(n), places(&kept[far]));
                    let on =
                        |a: &[f64; 2], b: &[f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]) < PATTERN_TOL;
                    p.len() == q.len() && q.iter().all(|a| p.iter().any(|b| on(a, b)))
                }
            })
        });
        let Some(near) = near else {
            far += 1;
            continue;
        };
        let other = kept.remove(far);
        let n = &mut kept[if near > far { near - 1 } else { near }];
        let mut members = |d: &Dimension2d| {
            if d.members.is_empty() {
                vec![dimension_identity(d)]
            } else {
                d.members.clone()
            }
        };
        let (own, theirs) = (members(n), members(&other));
        n.label = format!("{}, {} EACH SIDE", n.label, own.len());
        n.member_points = places(n);
        n.members = own.into_iter().chain(theirs).collect();
    }
}

// ── Section view (Task 9) ──────────────────────────────────────────────────────

/// Deterministic rule: which slot does SECTION A-A occupy?
///
/// - **A4 sheets**: SECTION A-A replaces the ISOMETRIC (the top-right slot).
///   A4 is too narrow to add a true fifth column without making everything
///   unreadably small; replacing ISO with the section keeps the part viewable.
/// - **A3 and larger**: add a genuine fifth slot for SECTION A-A, packed by
///   `layout_five_view` into whichever of a side column or a bottom band
///   fits its actual extent at a larger scale (see that function's doc for
///   the two candidate shapes). TOP/FRONT/RIGHT keep the same third-angle
///   relative placement as the four-view layout either way.
///
/// The rule is deterministic (no random, no per-sheet tuning) and
/// encoded entirely here so unit tests can verify both branches without
/// building a full model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionSlotRule {
    /// SECTION A-A replaces the ISOMETRIC on space-constrained sheets (A4).
    ReplaceIso,
    /// SECTION A-A occupies a genuine fifth slot (A3 and larger).
    FifthSlot,
}

/// Re-place an existing sheet's orthographic group for `angle` without
/// regenerating it: name, title block, scale, dimensions and every view's
/// content are kept; only the placement of the 2×2 core (FRONT, TOP, RIGHT
/// and the view in the fourth cell — the isometric, or SECTION A-A where it
/// replaces it) changes, together with the symbol and note.
///
/// Every layout centres each view in its cell, with a column as wide as its
/// widest member and a row as tall as its tallest, so the cell grid is
/// recovered from the placed views. Switching angle reflects that grid
/// through its centre — exactly what [`core_cell`] does when a sheet is built
/// in the other angle, which the tests pin.
///
/// Refused (the sheet is left untouched) when FRONT, TOP or RIGHT is
/// missing: there is no standard arrangement to switch.
pub fn set_projection(
    drawing: &mut super::types::Drawing,
    angle: super::types::ProjectionAngle,
) -> Result<(), String> {
    if drawing.projection == angle {
        return Ok(());
    }
    let find = |want: &dyn Fn(&super::types::ProjectedView) -> bool| -> Option<usize> {
        drawing.views.iter().position(|v| want(v))
    };
    let (Some(front), Some(top), Some(right)) = (
        find(&|v| matches!(v.projection, ProjectionType::Front)),
        find(&|v| matches!(v.projection, ProjectionType::Top)),
        find(&|v| matches!(v.projection, ProjectionType::Right)),
    ) else {
        return Err("the sheet has no FRONT/TOP/RIGHT group to arrange".to_string());
    };
    let iso = find(&|v| matches!(v.projection, ProjectionType::Isometric));
    let section = find(&|v| v.name.starts_with("SECTION"));
    // On a ReplaceIso sheet the SECTION holds the fourth cell and any
    // isometric is a free-floating pictorial placed afterwards by a free-rect
    // search ([`attach_pictorial_iso`]), which is re-run below.
    let (fourth, floating_iso) = match (section_slot_rule(&drawing.sheet_size), section) {
        (SectionSlotRule::ReplaceIso, Some(sec)) => (Some(sec), iso),
        _ => (iso, None),
    };
    // Sheet-space centre (y up) and scaled size of a placed view.
    let geom = |i: usize| -> ([f64; 2], f64, f64) {
        let v = &drawing.views[i];
        let e = v.extent;
        (
            [
                v.position_mm[0] + v.scale * 0.5 * (e.min_x + e.max_x),
                v.position_mm[1] + v.scale * 0.5 * (e.min_y + e.max_y),
            ],
            v.scale * e.width(),
            v.scale * e.height(),
        )
    };
    let (fc, fw, fh) = geom(front);
    let (tc, tw, th) = geom(top);
    let (rc, rw, rh) = geom(right);
    let (iw, ih) = fourth.map(|i| (geom(i).1, geom(i).2)).unwrap_or((0.0, 0.0));
    // Column of FRONT/TOP, column of RIGHT/fourth; row of FRONT/RIGHT, row of
    // TOP/fourth.
    let (wa, wb) = (fw.max(tw), rw.max(iw));
    let (hq, hp) = (fh.max(rh), th.max(ih));
    let (cxa, cxb, cyq, cyp) = (fc[0], rc[0], fc[1], tc[1]);
    let x0 = (cxa - 0.5 * wa).min(cxb - 0.5 * wb);
    let x1 = (cxa + 0.5 * wa).max(cxb + 0.5 * wb);
    let y0 = (cyq - 0.5 * hq).min(cyp - 0.5 * hp);
    let y1 = (cyq + 0.5 * hq).max(cyp + 0.5 * hp);
    let moves: Vec<(usize, [f64; 2])> = [Some(front), Some(top), Some(right), fourth]
        .into_iter()
        .flatten()
        .map(|i| {
            let (c, _, _) = geom(i);
            (i, [(x0 + x1 - c[0]) - c[0], (y0 + y1 - c[1]) - c[1]])
        })
        .collect();
    // The arrangement the sheet's builder would give these views under the
    // new angle, on this paper at this scale: the gaps between the views are
    // sized by the lanes that lie in them, and which lanes those are changes
    // with the angle (third angle: TOP's lanes lie between TOP and FRONT;
    // first angle: FRONT's do). The reflection alone keeps the old gaps, so
    // lanes found no room and their dimensions left the sheet -- the NIST
    // heatsink went from every dimension placed to one missing, CADGenBench
    // 105 to nine. Taken when the arrangement fits the paper and leaves the
    // sheet no worse than the reflection does; else the reflection stands.
    let relaid = {
        let scale = drawing.views[front].scale;
        let unit = |i: usize| {
            let v = &drawing.views[i];
            scaled_extent(v.extent, v.scale / scale)
        };
        let tabled = super::layout::tabled_face_ids(drawing);
        let letters = drawing.lettering();
        let (vgap, hgap) = dimension_band_gaps(&drawing.views, &tabled, angle, letters);
        let fourth_extent = fourth.map(unit).unwrap_or_default();
        let sheet = drawing.sheet();
        let placement = place_four_view(
            &sheet,
            unit(front),
            unit(top),
            unit(right),
            fourth_extent,
            scale,
            angle,
            vgap,
            hgap,
        );
        (scale.is_finite() && scale > 0.0 && placement.fits()).then(|| {
            let left_bands: Vec<f64> = [front, top, right]
                .iter()
                .map(|&i| {
                    super::layout::dimension_band_depths(&drawing.views[i], &tabled, letters).1
                })
                .collect();
            let extents = [unit(front), unit(top), unit(right), fourth_extent];
            room_for_left_lanes(&sheet, &extents, scale, placement.positions, &left_bands)
        })
    };
    let reflected = {
        let mut d = drawing.clone();
        for (i, by) in &moves {
            let v = &mut d.views[*i];
            v.position_mm[0] += by[0];
            v.position_mm[1] += by[1];
        }
        d.projection = angle;
        d
    };
    let rearranged = relaid.map(|positions| {
        let mut d = drawing.clone();
        for (slot, i) in [Some(front), Some(top), Some(right), fourth]
            .into_iter()
            .enumerate()
        {
            if let Some(i) = i {
                d.views[i].position_mm = positions[slot];
            }
        }
        d.projection = angle;
        d
    });
    // What the sheet states comes first: a dimension without a place, then
    // a table without paper, then layout errors.
    let badness = |d: &super::types::Drawing| sheet_shortfall_and_utilization(d).0;
    *drawing = match rearranged {
        Some(r) if badness(&r) <= badness(&reflected) => r,
        _ => reflected,
    };
    if let Some(i) = floating_iso {
        // Re-place the pictorial exactly as a sheet built in this angle
        // would: the same search over the re-placed sheet. Its shaded image is
        // resampled, not re-rendered, when the slot's scale differs; when no
        // slot is free it is dropped, as the builder leaves such a sheet.
        let mut pictorial = drawing.views.remove(i);
        if let Some((pos, scale)) = pictorial_slot(drawing, pictorial.extent) {
            pictorial.position_mm = pos;
            pictorial.scale = scale;
            drawing.views.insert(i, pictorial);
        }
    }
    Ok(())
}

/// Apply the deterministic sheet-size rule to decide the section slot.
///
/// Mutation-proof: this function is the single decision gate; tests for
/// both branches assert on `SectionSlotRule` directly.
pub fn section_slot_rule(sheet: &super::types::SheetSize) -> SectionSlotRule {
    match sheet {
        super::types::SheetSize::A4 => SectionSlotRule::ReplaceIso,
        _ => SectionSlotRule::FifthSlot,
    }
}

/// Extend the four-view layout to accommodate a fifth view (SECTION A-A).
///
/// The three orthographics and the isometric keep the SAME 2×2 relative
/// arrangement `layout_four_view` uses — TOP directly above FRONT, RIGHT
/// directly beside FRONT (third-angle; not negotiable, see
/// `tests/drawing_visual_harness.rs::third_angle_relative_placement_holds_*`).
/// SECTION A-A — the flexible fifth view — is packed into whichever of two
/// candidate slots yields the LARGER resulting fill scale for its actual
/// extent:
///
/// ```text
///   column (tall-narrow section, e.g. a deep bore's axial cut):
///     TOP    ISO    SECTION
///     FRONT  RIGHT  A-A
///
///   band (short-wide section, e.g. a flange's SECTION A-A):
///     TOP     ISO
///     FRONT   RIGHT
///     SECTION A-A  (full-width band)
/// ```
///
/// This is the fix for D6 (sheet-layout defect): the old grid always used
/// the column form with a row height SHARED across all three columns, so a
/// short-wide section (a flange's ≈120×14 cut) claimed a full-height third
/// column while its own row's other half — the bottom-right cell — sat
/// completely empty; the grid's own shape, not the paper, capped the scale.
/// Comparing both candidates and keeping the winner packs the section where
/// its own extent actually leaves a gap, instead of a fixed slot.
///
/// With `fixed`, every view is drawn at exactly that scale (a sheet the
/// automatic search chose) and the band is used when it fits, else the
/// column when it fits, else the band.
///
/// Returns `(scale, [front, top, right, iso, section] position_mm, fits)`,
/// `fits` true when the arrangement is inside the usable drawing area.
fn layout_five_view(
    sheet: &super::types::Sheet,
    fe: super::types::ViewExtent,
    te: super::types::ViewExtent,
    re: super::types::ViewExtent,
    ie: super::types::ViewExtent,
    se: super::types::ViewExtent,
    angle: super::types::ProjectionAngle,
    vgap: f64,
    hgap: f64,
    fixed: Option<f64>,
) -> (f64, [[f64; 2]; 5], bool) {
    let column = five_view_column(sheet, fe, te, re, ie, se, angle, vgap, hgap, fixed);
    let band = five_view_band(sheet, fe, te, re, ie, se, angle, vgap, hgap, fixed);
    if fixed.is_some() {
        if band.2 || !column.2 {
            band
        } else {
            column
        }
    } else if band.0 >= column.0 {
        band
    } else {
        column
    }
}

/// Is a group `g_w` x `g_h` (paper mm) inside the usable area `avail_w` x
/// `avail_h`, with the bottom dimension band's shortfall kept clear as
/// [`place_four_view`] keeps it?
fn group_fits(
    letters: super::lettering::Lettering,
    g_w: f64,
    g_h: f64,
    avail_w: f64,
    avail_h: f64,
) -> bool {
    overrun(g_w, avail_w) <= 0.0 && overrun(g_h, avail_h - bottom_dim_shortfall(letters)) <= 0.0
}

/// Candidate A: SECTION A-A as a dedicated third column beside the TOP/ISO
/// over FRONT/RIGHT core, spanning the core's full height. This is the
/// natural placement for a tall-narrow section; it is the pre-D6 layout's
/// shape (kept as a fallback candidate, not a special case — `layout_five_view`
/// picks it only when it out-scales the band).
fn five_view_column(
    sheet: &super::types::Sheet,
    fe: super::types::ViewExtent,
    te: super::types::ViewExtent,
    re: super::types::ViewExtent,
    ie: super::types::ViewExtent,
    se: super::types::ViewExtent,
    angle: super::types::ProjectionAngle,
    vgap: f64,
    hgap: f64,
    fixed: Option<f64>,
) -> (f64, [[f64; 2]; 5], bool) {
    let h = sheet.height();
    let (avail_x0, avail_y0, avail_w, avail_h) = four_view_area(sheet);

    let (fw, fh) = (fe.width(), fe.height());
    let (tw, th) = (te.width(), te.height());
    let (rw, rh) = (re.width(), re.height());
    let (iw, ih) = (ie.width(), ie.height());
    let (sw, sh) = (se.width(), se.height());

    // Two core columns (left = max(Front, Top), centre = max(Right, Iso)),
    // plus a dedicated right column for Section spanning the FULL core
    // height (not a row height shared with the other two columns — a short
    // section just sits centred in a tall column instead of forcing every
    // column's row to its own height).
    let left_w = fw.max(tw);
    let mid_w = rw.max(iw);
    let right_w = sw;

    let core_top_h = th.max(ih);
    let core_bot_h = fh.max(rh);
    let core_h = core_top_h + core_bot_h;

    let unit_w = (left_w + mid_w + right_w).max(1e-6);
    let unit_h = core_h.max(sh).max(1e-6);
    let s_w = (avail_w - 2.0 * hgap) / unit_w;
    let s_h = (avail_h - vgap) / unit_h;
    let mut scale = 0.9 * s_w.min(s_h);
    if !scale.is_finite() || scale <= 0.0 {
        scale = 1.0;
    }
    scale = fixed.unwrap_or_else(|| snap_scale(scale));

    let lw = left_w * scale;
    let mwc = mid_w * scale;
    let rwc = right_w * scale;
    let trh = core_top_h * scale;
    let brh = core_bot_h * scale;
    let shc = sh * scale;
    let core_block_h = trh + vgap + brh;
    let g_w = lw + hgap + mwc + hgap + rwc;
    let g_h = core_block_h.max(shc);
    let gx = avail_x0 + 0.5 * (avail_w - g_w);
    let gy = avail_y0 + 0.5 * (avail_h - g_h);

    let left_cx = gx + 0.5 * lw;
    let mid_cx = gx + lw + hgap + 0.5 * mwc;
    let right_cx = gx + lw + hgap + mwc + hgap + 0.5 * rwc;
    // The core block (Top/Iso over Front/Right) is centred vertically within
    // g_h; when Section is shorter than the core (the common case) g_h ==
    // core_block_h and this is a no-op offset.
    let core_y0 = gy + 0.5 * (g_h - core_block_h);
    let top_cy = core_y0 + 0.5 * trh;
    let bot_cy = core_y0 + trh + vgap + 0.5 * brh;
    let sec_cy = gy + 0.5 * g_h;

    let place = |cx: f64, cy: f64, e: super::types::ViewExtent| -> [f64; 2] {
        let xtl = cx - 0.5 * e.width() * scale;
        let ytl = cy - 0.5 * e.height() * scale;
        [xtl - e.min_x * scale, h - ytl - e.max_y * scale]
    };

    let fits = group_fits(sheet.lettering(), g_w, g_h, avail_w, avail_h);
    (
        scale,
        {
            // The 2×2 core (third angle: FRONT bottom-left, TOP top-left,
            // RIGHT bottom-centre, ISO top-centre), reflected through its own
            // centre for first angle; SECTION keeps its right column.
            let core = (gx, core_y0, gx + lw + hgap + mwc, core_y0 + core_block_h);
            let c = |x: f64, y: f64| core_cell(angle, (x, y), core);
            let ((fx, fy), (tx, ty)) = (c(left_cx, bot_cy), c(left_cx, top_cy));
            let ((rx, ry), (ix, iy)) = (c(mid_cx, bot_cy), c(mid_cx, top_cy));
            [
                place(fx, fy, fe),
                place(tx, ty, te),
                place(rx, ry, re),
                place(ix, iy, ie),
                place(right_cx, sec_cy, se),
            ]
        },
        fits,
    )
}

/// Candidate B: SECTION A-A as a full-width band ABOVE the TOP/ISO over
/// FRONT/RIGHT core. This is the natural placement for a short-wide
/// section (a flange's ≈120×14 cut): the band's own height is only the
/// section's own extent, never a row height shared with — and therefore
/// forced up to the height of — the other two columns.
///
/// The band sits ABOVE the core (not below), and that side is a deliberate
/// choice, not an arbitrary one: FRONT and RIGHT carry auto-dimensions that
/// render BELOW them (`svg::render_dimensions`), so the gap under the core
/// must clear a genuine dimension band (~22 mm in the small lettering). TOP's
/// dimensions render below TOP too — INTO the existing core-internal row gap,
/// not upward — so the gap ABOVE the core only ever needs to clear a view
/// LABEL, not a dimension band; Section itself carries no dimensions
/// (`section_view` always emits `dimensions: Vec::new()`). `sgap` is sized
/// for exactly that: two view-label heights (Section's own label below the
/// band, Top's above the core) plus a small margin — see its definition.
fn five_view_band(
    sheet: &super::types::Sheet,
    fe: super::types::ViewExtent,
    te: super::types::ViewExtent,
    re: super::types::ViewExtent,
    ie: super::types::ViewExtent,
    se: super::types::ViewExtent,
    angle: super::types::ProjectionAngle,
    vgap: f64,
    hgap: f64,
    fixed: Option<f64>,
) -> (f64, [[f64; 2]; 5], bool) {
    let h = sheet.height();
    let (avail_x0, avail_y0, avail_w, avail_h) = four_view_area(sheet);
    // Section-to-core gap: two view-label heights (LABEL_GAP standoff + the
    // label font, doubled for the label above the core and the label below
    // the band) plus a 2 mm margin — NOT the full row gap's dimension-band
    // clearance, because neither side of this specific gap carries a
    // dimension band (see the function doc above).
    let sgap = 2.0 * sheet.lettering().title_room() + 2.0;

    let (fw, fh) = (fe.width(), fe.height());
    let (tw, th) = (te.width(), te.height());
    let (rw, rh) = (re.width(), re.height());
    let (iw, ih) = (ie.width(), ie.height());
    let (sw, sh) = (se.width(), se.height());

    // Two core columns, exactly `layout_four_view`'s shape, plus Section as
    // a full-width band above. The band's width does not force the core's
    // width unless Section is itself wider than the core (rare); the core's
    // height does not force the band's height at all — the two are
    // independent axes, which is the whole point.
    let left_w = fw.max(tw);
    let right_w = rw.max(iw);
    let core_w = left_w + right_w;
    let top_h = th.max(ih);
    let bot_h = fh.max(rh);
    let core_h = top_h + bot_h;

    let unit_w = core_w.max(sw).max(1e-6);
    let unit_h = (core_h + sh).max(1e-6);
    // One column gap between the two core columns; the section band, alone in its
    // own row, needs no horizontal gap partner. One row gap (core-internal, top
    // row / bottom row) and one sgap (core-to-band, see above).
    let s_w = (avail_w - hgap) / unit_w;
    let s_h = (avail_h - vgap - sgap) / unit_h;
    let mut scale = 0.9 * s_w.min(s_h);
    if !scale.is_finite() || scale <= 0.0 {
        scale = 1.0;
    }
    scale = fixed.unwrap_or_else(|| snap_scale(scale));

    let lw = left_w * scale;
    let rwc = right_w * scale;
    let trh = top_h * scale;
    let brh = bot_h * scale;
    let swc = sw * scale;
    let shc = sh * scale;
    let core_block_w = lw + hgap + rwc;
    let g_w = core_block_w.max(swc);
    let g_h = shc + sgap + trh + vgap + brh;
    let gx = avail_x0 + 0.5 * (avail_w - g_w);
    let gy = avail_y0 + 0.5 * (avail_h - g_h);

    // The core block is centred horizontally within g_w; when Section is
    // narrower than the core (the common case) g_w == core_block_w and this
    // is a no-op offset.
    let core_x0 = gx + 0.5 * (g_w - core_block_w);
    let left_cx = core_x0 + 0.5 * lw;
    let right_cx = core_x0 + lw + hgap + 0.5 * rwc;
    let band_cx = gx + 0.5 * g_w;
    let band_cy = gy + 0.5 * shc;
    let top_cy = gy + shc + sgap + 0.5 * trh;
    let bot_cy = gy + shc + sgap + trh + vgap + 0.5 * brh;

    let place = |cx: f64, cy: f64, e: super::types::ViewExtent| -> [f64; 2] {
        let xtl = cx - 0.5 * e.width() * scale;
        let ytl = cy - 0.5 * e.height() * scale;
        [xtl - e.min_x * scale, h - ytl - e.max_y * scale]
    };

    let fits = group_fits(sheet.lettering(), g_w, g_h, avail_w, avail_h);
    (
        scale,
        {
            // The 2×2 core under the band, reflected through its own centre
            // for first angle; SECTION keeps its band above the core.
            let core_y0 = gy + shc + sgap;
            let core = (
                core_x0,
                core_y0,
                core_x0 + core_block_w,
                core_y0 + trh + vgap + brh,
            );
            let c = |x: f64, y: f64| core_cell(angle, (x, y), core);
            let ((fx, fy), (tx, ty)) = (c(left_cx, bot_cy), c(left_cx, top_cy));
            let ((rx, ry), (ix, iy)) = (c(right_cx, bot_cy), c(right_cx, top_cy));
            [
                place(fx, fy, fe),
                place(tx, ty, te),
                place(rx, ry, re),
                place(ix, iy, ie),
                place(band_cx, band_cy, se),
            ]
        },
        fits,
    )
}

/// Choose the cutting-plane normal and origin for the section cut.
///
/// # Rule (deterministic, documented)
///
/// When the drawing has hole sites (bore centres in the axial view), the
/// cutting plane passes through the **first hole-group row's centroid** along
/// the dominant bore axis direction.  Specifically:
///
/// 1. Collect the first group's hole-site entries (those sharing `group == sites[0].group`).
/// 2. Average their X/Y positions to get the group centroid.
/// 3. Reconstruct the 3D centroid using the part's bounding-box datum origin
///    (read from the first position record in `dims`).
/// 4. The cutting plane's **origin** is the 3D centroid; its **normal** is the
///    dominant bore axis (the Z axis for Z-axis bores, etc.).
///
/// Fallback: when no hole sites are present (non-bored part, or the caller
/// requests a section anyway), the plane passes through the part's 3D centroid
/// (AABB midpoint from extent records) with a normal equal to the axial view's
/// camera direction.
///
/// Returns `(plane_origin, plane_normal)` in kernel world space (mm).
fn choose_section_plane(
    drawing: &super::types::Drawing,
    dims: &[crate::readable::DimensionRecord],
) -> (crate::math::Point3, crate::math::Vector3) {
    use crate::math::{Point3, Vector3};

    // Determine the dominant bore axis from the drawing's axial view index.
    let bore_axis: Vector3 = if let Some(ax_idx) = drawing.axial_view_idx {
        match drawing.views.get(ax_idx).map(|v| v.projection) {
            Some(super::types::ProjectionType::Top) => Vector3::new(0.0, 0.0, 1.0),
            Some(super::types::ProjectionType::Front) => Vector3::new(0.0, 1.0, 0.0),
            Some(super::types::ProjectionType::Right) => Vector3::new(1.0, 0.0, 0.0),
            _ => Vector3::new(0.0, 0.0, 1.0),
        }
    } else {
        Vector3::new(0.0, 0.0, 1.0)
    };

    // The cutting-plane normal is perpendicular to the bore axis, chosen among
    // the two perpendicular WORLD axes. Legacy default order (first candidate):
    // Z-bore → X normal (the cut reads FRONT-style), Y-bore → Z, X-bore → Y.
    // When hole sites exist, the choice below prefers the candidate whose cut
    // line passes through more INTERIOR bores (see the rule at the use site).
    let bore_n = bore_axis.normalize().unwrap_or(Vector3::new(0.0, 0.0, 1.0));
    let dom_ax = {
        let a = [bore_n.x.abs(), bore_n.y.abs(), bore_n.z.abs()];
        if a[0] >= a[1] && a[0] >= a[2] {
            0
        } else if a[1] >= a[2] {
            1
        } else {
            2
        }
    };
    let perps = match dom_ax {
        0 => [1usize, 2],
        1 => [0, 2],
        _ => [0, 1],
    };
    let world_axis = |i: usize| -> Vector3 {
        match i {
            0 => Vector3::new(1.0, 0.0, 0.0),
            1 => Vector3::new(0.0, 1.0, 0.0),
            _ => Vector3::new(0.0, 0.0, 1.0),
        }
    };
    let candidates: [usize; 2] = match dom_ax {
        2 => [0, 1], // Z-bore: X first, then Y
        1 => [2, 0], // Y-bore: Z first, then X
        _ => [1, 2], // X-bore: Y first, then Z
    };

    // Attempt to find a meaningful plane origin from hole sites.
    // Only the bores that run along the view's axis have the two offsets read
    // here: a side hole's are measured in another view.
    let round_sites: Vec<&super::hole_table::HoleSite> = drawing
        .hole_sites
        .iter()
        .filter(|s| s.is_round_along(dom_ax))
        .collect();
    if let Some(first) = round_sites.first() {
        let group_sites: Vec<&super::hole_table::HoleSite> = round_sites
            .iter()
            .copied()
            .filter(|s| s.group == first.group)
            .collect();

        // Average the group's X/Y position offsets to get a centroid.
        let n = group_sites.len() as f64;
        let cx_offset = group_sites.iter().map(|s| s.x_mm).sum::<f64>() / n;
        let cy_offset = group_sites.iter().map(|s| s.y_mm).sum::<f64>() / n;

        // Recover the datum origin from the first position record in `dims`.
        let datum_origin: [f64; 3] = dims
            .iter()
            .find(|d| d.kind == "position" && !d.entities.is_empty())
            .and_then(|d| d.datum.as_ref().map(|dt| dt.origin))
            .unwrap_or([0.0; 3]);

        // ── Plane origin: prefer the MEASURED axis over display offsets ───
        //
        // `x_mm`/`y_mm` are label-paired: a bore with no position records
        // carries `0.0` beside an "—" label. Adding those zeros to the datum
        // origin claims "the bore sits ON the datum corner", and the corner
        // is precisely where a cutting plane misses the part. Measured
        // 2026-08-17 on a revolved hub flange whose only internal feature is
        // its own Ø12 bore: chosen origin [-30, -30, 0] (the part's corner),
        // `section_view` returned None, and the sheet shipped four views with
        // the miss attributed to "plane missed the solid". The same flange
        // with six drilled bolt holes sectioned correctly only because that
        // ring's offsets average onto the axis — an accident of symmetry, not
        // a working code path.
        //
        // `world_centre` is the bore axis itself, absent rather than zero
        // when it could not be established, so the fallback below stays
        // reachable and honest.
        let mut origin = datum_origin;
        let measured: Vec<[f64; 3]> = group_sites.iter().filter_map(|s| s.world_centre).collect();
        if measured.len() == group_sites.len() && !measured.is_empty() {
            let n = measured.len() as f64;
            for axis in [perps[0], perps[1]] {
                origin[axis] = measured.iter().map(|c| c[axis]).sum::<f64>() / n;
            }
        } else {
            origin[perps[0]] += cx_offset;
            origin[perps[1]] += cy_offset;
        }

        // ── Cut-normal choice: pass through INTERIOR bores ────────────────
        // A section is informative when the plane passes through bore
        // centerlines whose voids actually appear as gaps in the cut. A bore
        // that BREAKS OUT of the part's side (centre ± radius outside the
        // part extent on a perpendicular axis) leaves no closed void — the
        // cut legitimately draws a shorter solid band, which reads as a lie
        // next to the axial view (live ring-plate defect: ring 18 + Ø6 on a
        // 40-deep plate → the X-cut bores break out the Y sides and
        // SECTION A-A showed one unbroken hatched band).
        //
        // Deterministic rule: for each candidate normal (legacy order
        // first), count hole sites whose centre lies ON the plane through
        // the chosen origin AND whose bore is fully interior on both
        // perpendicular axes. Pick the candidate with MORE qualifying
        // bores; ties keep the legacy default.
        let part_extents = whole_part_extents(dims);
        // Both offsets from the corner of the part: the row's own, unless a
        // location scheme measures the rows from somewhere else.
        let by_scheme = super::location_scheme::applied(drawing).is_some();
        let from_corner = |s: &super::hole_table::HoleSite| -> [f64; 2] {
            match s.world_centre {
                Some(c) if by_scheme => perps.map(|k| c[k] - datum_origin[k]),
                _ => [s.x_mm, s.y_mm],
            }
        };
        let interior = |s: &super::hole_table::HoleSite| -> bool {
            let r = s.diameter_mm * 0.5;
            let [x, y] = from_corner(s);
            x - r >= -1e-6
                && x + r <= part_extents[perps[0]] + 1e-6
                && y - r >= -1e-6
                && y + r <= part_extents[perps[1]] + 1e-6
        };
        // Site offset along a world axis: x_mm is measured along perps[0],
        // y_mm along perps[1].
        let site_offset = |s: &super::hole_table::HoleSite, axis: usize| -> Option<f64> {
            let [x, y] = from_corner(s);
            if axis == perps[0] {
                Some(x)
            } else if axis == perps[1] {
                Some(y)
            } else {
                None
            }
        };
        let plane_hits = |axis: usize| -> usize {
            let plane_coord = origin[axis] - datum_origin[axis];
            round_sites
                .iter()
                .filter(|s| {
                    site_offset(s, axis)
                        .map(|off| (off - plane_coord).abs() < 0.5)
                        .unwrap_or(false)
                        && interior(s)
                })
                .count()
        };
        let hits = [plane_hits(candidates[0]), plane_hits(candidates[1])];
        let mut chosen_axis = if hits[1] > hits[0] {
            candidates[1]
        } else {
            candidates[0]
        };

        // Pass THROUGH a row of holes. The centroid of a group lands between
        // its members whenever they are not symmetric about one of them -- a
        // 2×2 grid's centroid is the gap in the middle, and SECTION A-A then
        // showed solid plate and no hole at all. For each candidate normal,
        // find the hole-centre coordinate that the most measured centres
        // share (ties: the one nearest the centroid), and move the plane there
        // only when it cuts more holes than the plane already chosen.
        // Each hole centre with its diameter: a line is scored by the SIZE of
        // what it cuts, not by how many holes it crosses -- two Ø6.6 bolt
        // holes outnumber a Ø30 bore with a boss under it, but the section a
        // drafter draws goes through the bore.
        //
        // A bore has no coordinate along its own axis, only the face it was
        // drilled from: counted there, two side holes drew the section onto
        // the end of the part, where it cut nothing.
        let centres_across = |axis: usize| -> Vec<([f64; 3], f64)> {
            drawing
                .hole_sites
                .iter()
                .filter(|s| !s.runs_along(axis))
                .filter_map(|s| s.world_centre.map(|c| (c, s.diameter_mm)))
                .collect()
        };
        // A ROUND part keeps the section through its axis -- the one that
        // shows the bore and the raised face / hub profile. On a rotated
        // bolt circle the row search moved it onto two bolt holes instead.
        if let Some(rp) = &drawing.round_part {
            origin[chosen_axis] = rp.centre[chosen_axis];
        } else {
            // Pass THROUGH holes: the centroid of a group lands between its
            // members whenever they are not symmetric about one of them (a
            // 2×2 grid's centroid is the gap in the middle, and SECTION A-A
            // then showed solid plate). For each candidate normal pick the
            // hole-centre line that cuts the most hole diameter (ties: nearest
            // the centroid), and move the plane there only when it cuts more
            // than the plane already chosen.
            let score_at = |axis: usize, coord: f64| -> f64 {
                centres_across(axis)
                    .iter()
                    .filter(|(o, _)| (o[axis] - coord).abs() < 0.5)
                    .map(|(_, d)| *d)
                    .sum()
            };
            let best_row = |axis: usize| -> (f64, f64) {
                let centres = centres_across(axis);
                let n_c = centres.len().max(1) as f64;
                let centroid = centres.iter().map(|(c, _)| c[axis]).sum::<f64>() / n_c;
                let mut best = (0.0_f64, origin[axis]);
                let mut best_dist = f64::INFINITY;
                for (c, _) in &centres {
                    let coord = c[axis];
                    let score = score_at(axis, coord);
                    let dist = (coord - centroid).abs();
                    if score > best.0 + 1e-9
                        || ((score - best.0).abs() <= 1e-9 && dist < best_dist - 1e-9)
                    {
                        best = (score, coord);
                        best_dist = dist;
                    }
                }
                best
            };
            let current = score_at(chosen_axis, origin[chosen_axis]);
            let r0 = best_row(candidates[0]);
            let r1 = best_row(candidates[1]);
            let (axis, (score, coord)) = if r1.0 > r0.0 + 1e-9 {
                (candidates[1], r1)
            } else {
                (candidates[0], r0)
            };
            if score > current + 1e-9 {
                origin[axis] = coord;
                chosen_axis = axis;
            }
        }

        return (
            Point3::new(origin[0], origin[1], origin[2]),
            world_axis(chosen_axis),
        );
    }

    // No hole sites: the legacy default normal (first candidate).
    let cut_normal = world_axis(candidates[0]);

    // Fallback: use the part's AABB centroid (from extent records).
    let mut centroid = [0.0_f64; 3];
    let mut extent_sums = [0.0_f64; 3];
    let mut extent_counts = [0usize; 3];
    for d in dims {
        if d.kind == "extent" && d.entities.is_empty() {
            let ax = d.direction;
            let idx = if ax[0].abs() >= ax[1].abs() && ax[0].abs() >= ax[2].abs() {
                0
            } else if ax[1].abs() >= ax[2].abs() {
                1
            } else {
                2
            };
            // Anchor is at the centroid of the extent's span (midpoint of direction * value/2).
            extent_sums[idx] += d.anchor[idx];
            extent_counts[idx] += 1;
        }
    }
    for i in 0..3 {
        if extent_counts[i] > 0 {
            centroid[i] = extent_sums[i] / extent_counts[i] as f64;
        }
    }

    (
        Point3::new(centroid[0], centroid[1], centroid[2]),
        cut_normal,
    )
}

/// Build and attach the SECTION A-A view to the drawing.
///
/// This function is called after `attach_hole_table` in `standard_drawing_auto`.
/// It only runs when internal features are detected (bore sites or cavity heuristic).
///
/// # Cutting-plane indication
///
/// The cutting-plane line is added to the AXIAL view (the one whose camera looks
/// along the bore axis). The line spans the full width of the view's geometry at
/// the section-plane's intersection coordinate, with thick ends per ISO 128.
///
/// Two "A" letters (one at each end) are added as `CuttingPlaneLabel` layout items
/// so the collision checker can police them.
///
/// # Section view placement
///
/// The section view is placed in the slot determined by `section_slot_rule`:
/// - A4: replaces the ISOMETRIC view (index 3).
/// - A3+: added as a fifth view.
///
/// # Name
///
/// The section view name is `"SECTION A-A"`.
/// The gaps the SECTION A-A re-layout keeps between a sheet's views: the
/// room their own dimension stacks need ([`dimension_band_gaps`] of FRONT,
/// TOP and RIGHT, with the bores the hole table states left out).
fn section_layout_gaps(
    drawing: &super::types::Drawing,
    letters: super::lettering::Lettering,
) -> (f64, f64) {
    let mut called_out = drawing
        .round_part
        .as_ref()
        .map(|r| r.callout_faces())
        .unwrap_or_default();
    if let Some(h) = &drawing.hole_features {
        called_out.extend(h.callout_faces());
    }
    let tabled: std::collections::HashSet<u32> = drawing
        .hole_sites
        .iter()
        .flat_map(|h| h.face_entities.iter().copied())
        .filter(|f| !called_out.contains(f))
        .collect();
    let n = drawing.views.len().min(3);
    dimension_band_gaps(&drawing.views[..n], &tabled, drawing.projection, letters)
}

///
/// `exact`: `(scale, pictorial)` -- every view is drawn at exactly `scale`
/// and the isometric at exactly `pictorial` (a sheet the automatic search
/// chose) instead of at the slot layout's own fill scale.
///
/// `cap`: without `exact`, the re-fit draws the views no larger than this
/// (the size ladder's redraw of a sheet short of paper,
/// [`SheetChoice::Capped`]): re-fitted freely, part 103's redraw on A0 "at
/// no larger scale" than 1:2 came out 1:1, its views filled the larger
/// sheet, and 27 dimensions found no room.
/// The sheet's record of a section it owed and could not draw.
fn section_refusal_of(e: &super::projection::ProjectionError) -> super::types::SectionRefusal {
    let faces = match e {
        super::projection::ProjectionError::OcclusionUndecided(u) => vec![u.face],
        super::projection::ProjectionError::SectionCut(
            crate::operations::OperationError::SectionUndecided { faces, .. },
        ) => faces.clone(),
        _ => Vec::new(),
    };
    super::types::SectionRefusal {
        message: e.to_string(),
        faces,
    }
}

pub(crate) fn attach_section_view(
    model: &BRepModel,
    solid_id: SolidId,
    drawing: &mut super::types::Drawing,
    dims: &[crate::readable::DimensionRecord],
    exact: Option<(f64, f64)>,
    cap: Option<f64>,
) {
    use super::section_view::section_view;
    use super::types::ViewSource;

    // Only section when there are internal features.
    if drawing.hole_sites.is_empty() {
        return;
    }

    let (plane_origin, cut_normal) = choose_section_plane(drawing, dims);

    let source = ViewSource::Part {
        part_id: match drawing.views.first() {
            Some(v) => match v.source {
                ViewSource::Part { part_id, .. } => part_id,
            },
            None => return,
        },
        solid_id,
    };

    // Build the section view at unit scale first to get its extent.
    let section_unit = section_view(
        model,
        solid_id,
        source.part_id(),
        plane_origin,
        cut_normal,
        "SECTION A-A",
        [0.0, 0.0],
        1.0,
    );
    // An undecided section (an occlusion ray met a face the ray solver
    // cannot intersect exactly) is not drawn, and the sheet says so: its
    // certificate reports the owed section omitted.
    let section_unit = match section_unit {
        Ok(s) => s,
        Err(e) => {
            drawing.section_refusal = Some(section_refusal_of(&e));
            return;
        }
    };
    let Some(section_unit) = section_unit else {
        // The plane produced no caps. That reads as "the plane missed the
        // solid", and this comment used to say exactly that — but a plane can
        // also miss because its ORIGIN was wrong, which is what happened for
        // every bored part until `world_centre` landed (see
        // `choose_section_plane`). A silently dropped view looks identical
        // either way, so do not read this branch as a statement about the
        // part's geometry.
        return;
    };

    let rule = section_slot_rule(&drawing.sheet_size);
    // The re-placement keeps the room the views' own dimension stacks need.
    let (vgap, hgap) = section_layout_gaps(drawing, drawing.lettering());
    if draw_profile_enabled() {
        let scale = drawing.views.first().map_or(0.0, |v| v.scale);
        eprintln!(
            "[draw-profile] section re-layout on {} at {scale}: vgap {vgap:.1} hgap {hgap:.1}",
            drawing.sheet().describe()
        );
    }

    // Compute the section view's position by running the layout solver with the
    // section extent in place of (or appended to) the ISO slot.  This guarantees
    // the section view fits within the frame at the scale chosen by the solver.
    //
    // The solve is applied to EVERY view, not just the section slot. The
    // original four-view solve sized the sheet around the ISOMETRIC extent;
    // on the ReplaceIso path that extent leaves with the ISO, and keeping
    // the old (usually much smaller) scale for the remaining views
    // under-fills the sheet — the live ring-plate sheet rendered at 10%
    // utilization because the big discarded ISO silhouette had pinned the
    // orthographic views at 1:1. Re-placing all views is safe: view content
    // (polylines / circles / dims / cutting-plane line) is stored in VIEW
    // SPACE; `scale` and `position_mm` are pure placement consumed
    // downstream by `compute_layout` and the renderers.
    let (section_scale, section_pos): (f64, [f64; 2]) = match rule {
        SectionSlotRule::ReplaceIso => {
            // Substitute the SECTION extent into the ISO slot and recompute the
            // layout: one solve, one scale, full fill for all four slots.
            let front_ext = drawing.views.first().map(|v| v.extent).unwrap_or_default();
            let top_ext = drawing.views.get(1).map(|v| v.extent).unwrap_or_default();
            let right_ext = drawing.views.get(2).map(|v| v.extent).unwrap_or_default();
            let free = || {
                layout_four_view_gap(
                    &drawing.sheet(),
                    front_ext,
                    top_ext,
                    right_ext,
                    section_unit.extent, // ISO slot carries section extent
                    drawing.projection,
                    vgap,
                    hgap,
                )
            };
            let fixed = match exact {
                Some((s, _)) => Some(s),
                None => cap.filter(|&c| free().0 > c),
            };
            let (s, pos) = match fixed {
                Some(s) => (
                    s,
                    place_four_view(
                        &drawing.sheet(),
                        front_ext,
                        top_ext,
                        right_ext,
                        section_unit.extent,
                        s,
                        drawing.projection,
                        vgap,
                        hgap,
                    )
                    .positions,
                ),
                None => free(),
            };
            for (i, v) in drawing.views.iter_mut().take(3).enumerate() {
                v.scale = s;
                v.position_mm = pos[i];
            }
            (s, pos[3])
        }
        SectionSlotRule::FifthSlot => {
            // Place the SECTION view to the right of the ISO column.
            // Compute it via layout_five_view so the solver finds a scale that
            // fits all five views within the frame, applied to all of them.
            let front_ext = drawing.views.first().map(|v| v.extent).unwrap_or_default();
            let top_ext = drawing.views.get(1).map(|v| v.extent).unwrap_or_default();
            let right_ext = drawing.views.get(2).map(|v| v.extent).unwrap_or_default();
            // The isometric keeps the ratio of its scale to the views' that
            // the search chose for it (1 on every other sheet).
            let k = exact.map_or(1.0, |(s, pictorial)| pictorial / s);
            let iso_ext = drawing
                .views
                .get(3)
                .map(|v| scaled_extent(v.extent, k))
                .unwrap_or_default();
            let five = |scale: Option<f64>| {
                layout_five_view(
                    &drawing.sheet(),
                    front_ext,
                    top_ext,
                    right_ext,
                    iso_ext,
                    section_unit.extent,
                    drawing.projection,
                    vgap,
                    hgap,
                    scale,
                )
            };
            let mut fitted = five(exact.map(|(s, _)| s));
            if exact.is_none() {
                if let Some(c) = cap.filter(|&c| fitted.0 > c) {
                    fitted = five(Some(c));
                }
            }
            let (s, pos, _) = fitted;
            for (i, v) in drawing.views.iter_mut().take(4).enumerate() {
                v.scale = if i == 3 { s * k } else { s };
                v.position_mm = pos[i];
            }
            (s, pos[4])
        }
    };

    // Build the final placed section view at the layout-solver's scale.
    // `section_scale` was computed by the slot-rule layout solver to guarantee
    // the section view fits within the frame; it may differ from `scale` (the
    // four-view scale) when the section's extent is significantly larger or
    // smaller than the ISO slot it occupies.
    let section_placed = section_view(
        model,
        solid_id,
        source.part_id(),
        plane_origin,
        cut_normal,
        "SECTION A-A",
        section_pos,
        section_scale,
    );
    let section_placed = match section_placed {
        Ok(Some(s)) => s,
        Ok(None) => return,
        Err(e) => {
            drawing.section_refusal = Some(section_refusal_of(&e));
            return;
        }
    };

    // ── Cutting-plane indication in the axial view ────────────────────────────
    // Add a cutting-plane line across the axial view at the section coordinate.
    // The line is a Polyline2d with the `.cutting-plane` class emitted by the
    // renderer. We encode it as a regular polyline that the renderer styles
    // with cutting-plane CSS (thick ends, chain-line middle).
    //
    // For a Z-bore / TOP axial view:
    //   - The cut_normal = (1,0,0) means the section passes through x = cx.
    //   - In the TOP view (world X → view X, world Y → view Y), the
    //     cutting-plane line runs vertically (constant view X = cx).
    //   - Arrows point in the +Y direction (the viewing direction of the section).
    //
    // General rule: project the plane's intersection with the view's extents.
    let mut line = None;
    if let Some(ax_idx) = drawing.axial_view_idx {
        if let Some(ax_view) = drawing.views.get(ax_idx) {
            let ext = &ax_view.extent;
            // The cut position on the axial view's page, through the one
            // projection every line of the view is drawn with. A second copy
            // written out here kept RIGHT, LEFT and BOTTOM mirrored after the
            // views themselves were put right (2026-12-27).
            let proj = ax_view.projection;
            let [cut_view_x, cut_view_y] = project_point(proj, plane_origin);

            // The cutting-plane line is the section plane's TRACE in the
            // axial view: the plane contains the (projected-to-a-point) bore
            // axis, so it appears as a straight line perpendicular to the
            // projected cut normal. A projection is a rotation, so the
            // normal goes through it as the point at its tip.
            let [cn_view_x, cn_view_y] =
                project_point(proj, Point3::new(cut_normal.x, cut_normal.y, cut_normal.z));
            // Line orientation: perpendicular to the projected normal. When
            // the normal projects mostly onto view X (e.g. Z-bore/TOP with
            // cut_normal = +X → projected (1,0)), the trace is VERTICAL
            // (constant view_x); otherwise horizontal.
            let line_vertical = cn_view_x.abs() > 0.5;

            // The cutting-plane line endpoints span the axial view geometry plus
            // a 5 mm overhang at each end (for the thick-end cap and arrow).
            let (p0, p1) = if line_vertical {
                // Vertical line at view_x = cut_view_x, spanning the view Y extent.
                ([cut_view_x, ext.min_y - 5.0], [cut_view_x, ext.max_y + 5.0])
            } else {
                // Horizontal line at view_y = cut_view_y, spanning the view X extent.
                ([ext.min_x - 5.0, cut_view_y], [ext.max_x + 5.0, cut_view_y])
            };

            // ── Arrow direction (ISO 128-44): the DIRECTION OF SIGHT ─────────
            // The arrows sit at the line's ends and point perpendicular to it,
            // showing which way the section is viewed.
            //
            // Derivation of the sign: `section_view` draws the cut in the
            // plane's own frame (u = n.perpendicular(), v = n × u). Since
            // u × v = n, the plane normal points OUT of the drawn section
            // toward its viewer — i.e. SECTION A-A is what you see looking
            // along −cut_normal. The direction of sight in the axial view is
            // therefore the projection of −cut_normal, which is automatically
            // perpendicular to the trace line (the line is the plane seen
            // edge-on). For the Z-bore default (cut_normal = +X, TOP axial
            // view): sight = −X → view-space (−1, 0), perpendicular to the
            // vertical trace. cut_normal ⊥ bore axis and the axial camera
            // looks along the bore axis, so the projection never degenerates;
            // normalise defensively anyway.
            let alen = (cn_view_x * cn_view_x + cn_view_y * cn_view_y)
                .sqrt()
                .max(1e-12);
            let arrow_dir = [-cn_view_x / alen, -cn_view_y / alen];

            line = Some(CuttingPlaneLine {
                ax_view_idx: ax_idx,
                p0,
                p1,
                corners: Vec::new(),
                arrow_dir,
            });
        }
    }

    // Add the section view (replace ISO on A4, append on A3+).
    let section_view_idx = match rule {
        SectionSlotRule::ReplaceIso => {
            // Replace index 3 (ISO) with the section.
            if drawing.views.len() > 3 {
                drawing.views[3] = section_placed;
                3
            } else {
                drawing.views.push(section_placed);
                drawing.views.len() - 1
            }
        }
        SectionSlotRule::FifthSlot => {
            drawing.views.push(section_placed);
            drawing.views.len() - 1
        }
    };

    // Store the WORLD cutting plane (campaign #55 Slice 1). Pre-#55 the plane
    // origin was computed here and thrown away — only the view-space
    // `CuttingPlaneLine` ink and the `Custom { rotation }` (rotation only)
    // survived, so "what does SECTION A-A cut through?" was unanswerable. With
    // the plane stored, a readback derives the cut-through list against the LIVE
    // model and detects staleness.
    drawing.sections.push(super::types::SheetSection {
        letter: "A".to_string(),
        plane: super::types::SectionSemantics {
            origin: [plane_origin.x, plane_origin.y, plane_origin.z],
            normal: [cut_normal.x, cut_normal.y, cut_normal.z],
            section_view_idx,
        },
        steps: None,
        line,
    });
}

/// A cutting-plane line stored on the Drawing for the axial view.
///
/// The renderer reads this to ink the ISO 128-style cutting-plane indicator:
/// thick endpoints, chain-line body, "A" letters at each end with arrows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CuttingPlaneLine {
    /// Index into `Drawing::views` of the axial view.
    pub ax_view_idx: usize,
    /// First endpoint in axial-view space (view-space mm, pre-scale).
    pub p0: [f64; 2],
    /// Second endpoint in axial-view space (view-space mm, pre-scale).
    pub p1: [f64; 2],
    /// Where a stepped or half section's line turns, from `p0` to `p1`.
    /// Empty: one straight line.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corners: Vec<[f64; 2]>,
    /// Arrow direction in axial-view space (unit vector, pointing in the
    /// direction the section eye looks — i.e. toward the viewer of SECTION A-A).
    pub arrow_dir: [f64; 2],
}

impl CuttingPlaneLine {
    /// The whole line in order: its first end, its turns, its other end.
    pub fn path(&self) -> Vec<[f64; 2]> {
        let mut path = Vec::with_capacity(self.corners.len() + 2);
        path.push(self.p0);
        path.extend_from_slice(&self.corners);
        path.push(self.p1);
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    /// A bore of 2.5 with a mouth of 2.525 prints as one circle, and always the
    /// same one with both faces, whichever edge the view met first.
    #[test]
    fn of_two_rings_too_close_to_part_the_same_one_is_kept() {
        use crate::drawing::types::{ProjectedCircle, ProjectedEllipse};
        let ring = |r: f64, f: u32| ProjectedCircle {
            cx: 50.0,
            cy: -29.0,
            r,
            face_ids: vec![f],
        };
        let oval = |rx: f64, f: u32| ProjectedEllipse {
            cx: 50.0,
            cy: -29.0,
            rx,
            ry: 0.5 * rx,
            rotation: 0.0,
            face_ids: vec![f],
        };
        for flip in [false, true] {
            let mut rings = vec![ring(2.52, 7), ring(2.5, 3)];
            let mut ovals = vec![oval(2.52, 7), oval(2.5, 3)];
            if flip {
                rings.reverse();
                ovals.reverse();
            }
            let c = select_circles(rings);
            assert_eq!(c.len(), 1);
            assert_eq!((c[0].r, c[0].face_ids.clone()), (2.5, vec![3, 7]));
            let e = select_ellipses(ovals);
            assert_eq!(e.len(), 1);
            assert_eq!((e[0].rx, e[0].face_ids.clone()), (2.5, vec![3, 7]));
        }
    }

    /// A bore whose rim no view draws whole is tagged where its axis is, and
    /// its row says where that is, though the tube round it shares its position
    /// records (scorecard part L3_D3_C3_000031: B1, a \u{d8}36 tube 40 behind the
    /// middle, pointed at a \u{d8}3.3 hole 40 before it, with no X or Y).
    ///
    /// Mutation: page x = -y in RIGHT -> the tag is at -40 -> RED. Match the
    /// position records' faces exactly -> the X and Y cells are dashes -> RED.
    #[test]
    fn a_tag_without_a_drawn_rim_is_on_its_own_bore() {
        use crate::drawing::types::{Drawing, SheetSize, ViewSource};
        use crate::readable::DimensionRecord;
        let rec = |kind: &str, value: f64, faces: &[u32], direction: [f64; 3], label: &str| {
            DimensionRecord {
                id: format!("{kind}{value}"),
                kind: kind.to_string(),
                value,
                unit: "mm".to_string(),
                label: label.to_string(),
                entities: faces.to_vec(),
                anchor: [0.0, 40.0, 18.0],
                direction,
                axis: Some([1.0, 0.0, 0.0]),
                pid: None,
                datum: Some(crate::readable::DatumDescriptor {
                    kind: "part_corner".to_string(),
                    name: "part corner".to_string(),
                    origin: [-60.0, -80.0, -56.0],
                }),
            }
        };
        let dims = [
            rec("diameter", 36.0, &[1], [0.0, 0.0, 1.0], "\u{d8}36"),
            rec("position", 120.0, &[1, 2], [0.0, 1.0, 0.0], "Y 120"),
            rec("position", 56.0, &[1, 2], [0.0, 0.0, 1.0], "Z 56"),
        ];
        for (projection, want) in [
            (ProjectionType::Right, [40.0, 0.0]),
            (ProjectionType::Left, [-40.0, 0.0]),
        ] {
            let mut d = Drawing::new("tube", SheetSize::A3);
            d.add_view(super::super::projection::project_solid_view_shell(
                ViewSource::Part {
                    part_id: uuid::Uuid::nil(),
                    solid_id: 0,
                },
                projection,
                "SIDE",
                [0.0, 0.0],
                1.0,
            ));
            attach_hole_table_from_dims(&dims, &std::iter::once(1).collect(), &mut d);
            let site = &d.hole_sites[0];
            let at = site.axial_centre.expect("a place for the tag");
            assert!(
                (at[0] - want[0]).hypot(at[1] - want[1]) < 1e-9,
                "{projection:?}: {at:?}"
            );
            assert_eq!(
                (site.x_label.as_str(), site.y_label.as_str()),
                ("120", "56")
            );
        }
    }

    /// A toleranced face is pointed at in the view that shows it: the front of a
    /// part faces -Y.
    ///
    /// Mutation: look along -Y in FRONT -> the front face is taken for a hidden
    /// one, the back face for a visible one -> RED.
    #[test]
    fn a_face_is_pointed_at_in_the_view_that_shows_it() {
        use crate::drawing::types::ViewSource;
        let view = |p, name: &str| {
            super::super::projection::project_solid_view_shell(
                ViewSource::Part {
                    part_id: uuid::Uuid::nil(),
                    solid_id: 0,
                },
                p,
                name,
                [0.0, 0.0],
                1.0,
            )
        };
        let views = [
            view(ProjectionType::Top, "TOP"),
            view(ProjectionType::Right, "RIGHT"),
            view(ProjectionType::Front, "FRONT"),
        ];
        let best =
            |n: [f64; 3]| best_view_for_plane_normal(n, true, &views).map(|i| views[i].projection);
        assert_eq!(best([0.0, -1.0, 0.0]), Some(ProjectionType::Front));
        assert_eq!(best([1.0, 0.0, 0.0]), Some(ProjectionType::Right));
        assert_eq!(best([0.0, 0.0, 1.0]), Some(ProjectionType::Top));
        // No view faces the back: it is a line in RIGHT.
        assert_eq!(best([0.0, 1.0, 0.0]), Some(ProjectionType::Right));
    }

    fn sid(g: GeometryId) -> SolidId {
        match g {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        }
    }

    /// The hole table sits on other ink.
    fn hole_table_collides(drawing: &super::super::types::Drawing) -> bool {
        !drawing.hole_sites.is_empty()
            && super::super::verify::verify_drawing(drawing)
                .issues
                .iter()
                .any(|i| i.kind == super::super::verify::DrawingIssueKind::HoleTableCollision)
    }

    /// A hole table with no free paper on the sheet chosen for the views is
    /// not printed across a view: the sheet goes up an ISO size at the SAME
    /// scale and the table is placed clear. (A twelve-row table was printed
    /// over a gear-pump body's FRONT view on its A3 sheet.)
    ///
    /// Mutation: return the first sheet from
    /// `standard_drawing_auto_with_projection` without the retry -> the
    /// table collides -> RED.
    #[test]
    fn a_hole_table_with_no_room_moves_the_sheet_up_not_onto_a_view() {
        let mut m = BRepModel::new();
        let cur = scattered_hole_plate(&mut m);
        let angle = super::super::types::ProjectionAngle::Third;
        let first = auto_sheet(&m, cur, uuid::Uuid::nil(), angle).expect("first sheet");
        assert!(
            first.hole_sites.len() >= 12,
            "fixture: the holes are tabled, got {} rows",
            first.hole_sites.len()
        );
        assert!(
            hole_table_collides(&first),
            "fixture: on {:?} the table has no free paper",
            first.sheet_size
        );
        let d = standard_drawing_auto(&m, cur, uuid::Uuid::nil()).expect("sheet");
        assert!(
            !hole_table_collides(&d),
            "the table is printed on other ink on {:?}",
            d.sheet_size
        );
        assert_ne!(d.sheet_size, first.sheet_size, "a larger sheet");
        assert!(
            (d.views[0].scale - first.views[0].scale).abs() < 1e-12,
            "the views keep their scale: {} vs {}",
            d.views[0].scale,
            first.views[0].scale
        );
    }

    /// A sheet rebuilt on larger paper at the same scale does not redo the
    /// hidden-line work: the edges a view sees depend on the part and the
    /// direction only, not on the paper or where the view sits on it. Each
    /// (view, occlusion) pair is computed once per drawing. (A gear-class part
    /// went from 4.5 s to 30 s when every rebuild redrew all four views.)
    ///
    /// Mutation: drop the cache lookup in
    /// `visibility::project_solid_edges_visibility_occ` -> a view computed twice
    /// -> RED.
    #[test]
    fn a_sheet_rebuilt_larger_reuses_each_views_hidden_line_work() {
        let mut m = BRepModel::new();
        let cur = scattered_hole_plate(&mut m);
        let first = auto_sheet(
            &m,
            cur,
            uuid::Uuid::nil(),
            super::super::types::ProjectionAngle::Third,
        )
        .expect("first sheet");
        super::super::visibility::reset_visibility_computations();
        let d = standard_drawing_auto(&m, cur, uuid::Uuid::nil()).expect("sheet");
        assert_ne!(
            d.sheet_size, first.sheet_size,
            "fixture: the sheet is rebuilt larger"
        );
        let computed = super::super::visibility::visibility_computations();
        assert!(!computed.is_empty(), "the views were computed");
        let mut seen = std::collections::HashSet::new();
        for key in &computed {
            assert!(
                seen.insert(key.clone()),
                "view {key:?} computed twice in one drawing: {computed:?}"
            );
        }
    }

    /// An 80 x 60 x 8 plate with 18 holes at irregular positions and sizes: no
    /// two make a pattern, so every hole is its own hole-table row and the
    /// table needs more paper than the views alone pick.
    fn scattered_hole_plate(m: &mut BRepModel) -> SolidId {
        let mut cur = sid(TopologyBuilder::new(m)
            .create_box_3d(80.0, 60.0, 8.0)
            .expect("plate"));
        // Irregular positions and sizes: no two holes make a pattern, so every
        // hole is a row of its own.
        let holes: [(f64, f64, f64); 18] = [
            (-34.0, -24.0, 1.5),
            (-27.0, -9.0, 1.6),
            (-31.0, 7.0, 1.7),
            (-25.0, 22.0, 1.8),
            (-16.0, -21.0, 1.9),
            (-11.0, -3.0, 2.0),
            (-14.0, 13.0, 2.1),
            (-4.0, 24.0, 2.2),
            (2.0, -17.0, 2.3),
            (5.0, 4.0, 2.4),
            (9.0, 15.0, 2.5),
            (15.0, -25.0, 2.6),
            (19.0, -8.0, 1.55),
            (23.0, 9.0, 1.65),
            (27.0, 23.0, 1.75),
            (33.0, -15.0, 1.85),
            (35.0, 1.0, 1.95),
            (-21.0, 0.5, 2.05),
        ];
        for (x, y, r) in holes {
            let hole = sid(TopologyBuilder::new(m)
                .create_cylinder_3d(Point3::new(x, y, -10.0), Vector3::Z, r, 20.0)
                .expect("hole"));
            cur = crate::operations::boolean::boolean_operation(
                m,
                cur,
                hole,
                crate::operations::boolean::BooleanOp::Difference,
                crate::operations::boolean::BooleanOptions::default(),
            )
            .expect("drill");
        }
        cur
    }

    /// The views move right together when the left column's lanes need
    /// more paper than the centred arrangement leaves them, never further
    /// than the paper the right side can spare, and not at all when they fit.
    ///
    /// Mutation: return `positions` unchanged from `room_for_left_lanes` ->
    /// the lanes stay short of paper -> RED.
    #[test]
    fn the_views_move_right_to_make_room_for_the_left_lanes() {
        use super::super::types::{SheetSize, ViewExtent};
        let e = ViewExtent {
            min_x: 0.0,
            min_y: 0.0,
            max_x: 50.0,
            max_y: 40.0,
        };
        let extents = [e, e, e, e];
        // A3 (420 wide, frame from x = 20 to 410). Left column at x 40..90,
        // right column at 200..250: 20 mm left of the views, 120 spare on
        // the right after the leader room.
        let at = [[40.0, 100.0], [40.0, 200.0], [200.0, 100.0], [200.0, 200.0]];
        let moved = room_for_left_lanes(
            &SheetSize::A3.landscape(),
            &extents,
            1.0,
            at,
            &[60.0, 30.0, 0.0],
        );
        let shift = moved[0][0] - at[0][0];
        assert!(
            (shift - 41.0).abs() < 1e-9,
            "60 mm of lanes + 1 of air: {shift}"
        );
        assert!(
            moved
                .iter()
                .zip(at.iter())
                .all(|(m, a)| (m[0] - a[0] - shift).abs() < 1e-12 && (m[1] - a[1]).abs() < 1e-12),
            "all four move together, sideways only"
        );
        // Lanes that fit: nothing moves.
        assert_eq!(
            room_for_left_lanes(
                &SheetSize::A3.landscape(),
                &extents,
                1.0,
                at,
                &[10.0, 10.0, 0.0]
            ),
            at
        );
        // More than the right side can spare: only what it spares.
        let wide = room_for_left_lanes(
            &SheetSize::A3.landscape(),
            &extents,
            1.0,
            at,
            &[400.0, 0.0, 0.0],
        );
        assert!(
            (wide[0][0] - at[0][0] - (410.0 - RIGHT_LEADER_ROOM_MM - 250.0)).abs() < 1e-9,
            "{wide:?}"
        );
    }

    /// A candidate sheet replaces the best so far only when it is no worse
    /// than the ladder's sheet (the seed) in ANY count, and better by its
    /// counts or, on equal counts, by preference: a cleaner layout is never
    /// bought with an unplaced dimension, nor a fuller sheet with an error.
    ///
    /// Mutation: make `takes_over` accept every candidate (or drop its
    /// `no_worse_than` test) -> RED.
    #[test]
    fn a_candidate_takes_over_only_when_no_worse_in_any_count() {
        let score = |errors, unplaced, table| SheetScore {
            errors,
            unplaced,
            table,
            utilization: 0.2,
        };
        let full = Preference(0, 2, -1.0, 0, -0.3, 0);
        let reduced = Preference(1, 1, -1.0, 0, -0.2, 1);
        let seed = score(2, 1, 0);
        // Equal counts: preference decides.
        assert!(takes_over(&seed, (&seed, reduced), (&score(2, 1, 0), full)));
        assert!(!takes_over(
            &seed,
            (&seed, full),
            (&score(2, 1, 0), reduced)
        ));
        // Fewer errors on a less preferred sheet: taken.
        assert!(takes_over(&seed, (&seed, full), (&score(1, 1, 0), reduced)));
        // A trade -- no error left, one more dimension unplaced: never.
        assert!(!takes_over(
            &seed,
            (&seed, reduced),
            (&score(0, 2, 0), full)
        ));
        // A new hole-table collision for a fuller sheet: never.
        assert!(!takes_over(
            &seed,
            (&seed, reduced),
            (&score(2, 1, 1), full)
        ));
        // Better than the seed but not than the best so far: not taken.
        let best = score(0, 0, 0);
        assert!(!takes_over(
            &seed,
            (&best, reduced),
            (&score(1, 0, 0), full)
        ));
        // Fewer unplaced dimensions on a sheet left mostly empty, where the
        // seed filled its own: a trade, never taken.
        let empty = SheetScore {
            utilization: 0.05,
            ..score(2, 0, 0)
        };
        assert!(!takes_over(&seed, (&seed, reduced), (&empty, reduced)));
    }

    /// The shape of a 300 mm NACA 2412 rib's first-angle sheet (its views,
    /// SECTION A-A, the standard gaps), with or without its tables: a
    /// three-row hole table and the 18-station ordinate table, hung under TOP.
    fn rib_shape(with_tables: bool) -> SheetShape {
        use super::super::layout::{TableKind, TablePaper};
        use super::super::types::ViewExtent;
        let e = |min_x, min_y, max_x, max_y| ViewExtent {
            min_x,
            min_y,
            max_x,
            max_y,
        };
        SheetShape {
            angle: super::super::types::ProjectionAngle::First,
            core: [
                e(0.0, 0.0, 300.0, 6.0),
                e(0.0, -12.7, 300.0, 23.8),
                e(-23.8, 0.0, 12.7, 6.0),
                e(-2.0, -122.6, 212.3, 5.6),
            ],
            lanes: PerLettering::measure(|l| LaneRoom {
                vgap: l.row_gap(),
                hgap: l.column_gap(),
                left_bands: Vec::new(),
            }),
            section: Some((
                e(-120.0, 0.0, 180.0, 6.0),
                PerLettering::measure(|l| (l.row_gap(), l.column_gap())),
            )),
            max_dim: 300.0,
            tables: PerLettering::measure(|_| {
                if with_tables {
                    vec![
                        (
                            TablePaper {
                                kind: TableKind::Hole,
                                w: 52.0,
                                h: 26.0,
                            },
                            Some("TOP".to_string()),
                        ),
                        (
                            TablePaper {
                                kind: TableKind::Profile,
                                w: 116.0,
                                h: 136.5,
                            },
                            Some("TOP".to_string()),
                        ),
                    ]
                } else {
                    Vec::new()
                }
            }),
            notes: vec!["N".repeat(45)],
            orientations: vec![super::super::types::SheetOrientation::Landscape],
        }
    }

    /// A sheet is fitted with its OWN lettering: the views of a part that
    /// leave exactly the small lettering's gaps free fit an A4, and an A2 is
    /// arranged with the wider gaps its larger letters need. The seed's paper
    /// does not decide it: one shape answers for both.
    ///
    /// Mutation: make `PerLettering::on` answer `small` for every sheet -> the
    /// A2 arrangement keeps the small lettering's gaps -> RED.
    #[test]
    fn a_candidate_sheet_is_fitted_with_its_own_lettering() {
        use super::super::lettering::Lettering;
        use super::super::types::SheetSize;
        for (size, letters) in [
            (SheetSize::A4, Lettering::for_capitals(2.5)),
            (SheetSize::A2, Lettering::for_capitals(3.5)),
        ] {
            let sheet = size.landscape();
            let (_, _, avail_w, avail_h) = four_view_area(&sheet);
            let (row, column) = (letters.row_gap(), letters.column_gap());
            // Two columns that fill the area to 0.2 mm, and two rows that
            // leave the upper one's title its room.
            let (w, h) = (
                0.5 * (avail_w - column) - 0.1,
                0.5 * (avail_h - bottom_dim_shortfall(letters) - row) - 5.0,
            );
            let e = |w: f64, h: f64| super::super::types::ViewExtent {
                min_x: 0.0,
                min_y: 0.0,
                max_x: w,
                max_y: h,
            };
            let mut shape = rib_shape(false);
            shape.section = None;
            shape.core = [e(w, h); 4];
            let placed = shape
                .arrangement(&sheet, 1.0, 1.0)
                .unwrap_or_else(|| panic!("{size:?}: the views and their own gaps fit"));
            let (front, top) = (&placed[0], &placed[1]);
            let gap = (front.position[1] - top.position[1]).abs() - h;
            assert!(
                (gap - row).abs() < 1e-9,
                "{size:?}: {gap} mm between the rows, its lettering needs {row}"
            );
        }
    }

    /// The sheet search sees the paper a sheet's tables take. The rib's
    /// views fit A3 at 1:2, but a 116 x 136.5 mm ordinate table has no free
    /// paper beside them there (it was printed over TOP): that pair does not
    /// fit, and the search goes to A2 at 1:1 with the pictorial at 1:2
    /// instead of to the table-less A3 that is then built dirty and refused.
    ///
    /// Mutation: make `SheetShape::tables_have_paper` return `true` (the
    /// search blind to tables, as before) -> A3 at 1:2 fits and is the
    /// candidate -> RED.
    #[test]
    fn the_sheet_search_keeps_free_paper_for_the_tables() {
        use super::super::types::SheetSize;
        let bare = rib_shape(false);
        let tabled = rib_shape(true);
        assert!(
            bare.fits(&SheetSize::A3.landscape(), 0.5, 0.5),
            "fixture: the views alone fit A3 at 1:2"
        );
        assert!(
            !tabled.fits(&SheetSize::A3.landscape(), 0.5, 0.5),
            "the ordinate table has no free paper on A3 at 1:2"
        );
        assert!(
            tabled.fits(&SheetSize::A1.landscape(), 1.0, 1.0),
            "A1 at 1:1 has paper for both tables"
        );
        // The ladder put the rib on A1 at 1:1, filling 9 %.
        let seed_pref = tabled.preference(&SheetSize::A1.landscape(), 1.0, false, 0.093);
        let built = [(SheetSize::A1.landscape(), 1.0, 1.0)];
        let blind = bare
            .candidate(1.0, seed_pref, false, &built)
            .expect("a candidate");
        assert_eq!(
            (blind.sheet, blind.scale),
            (SheetSize::A3.landscape(), 0.5),
            "fixture: blind to the tables, the search builds A3 at 1:2"
        );
        let c = tabled
            .candidate(1.0, seed_pref, false, &built)
            .expect("a candidate");
        assert_eq!(
            (c.sheet, c.scale, c.pictorial),
            (SheetSize::A2.landscape(), 1.0, 0.5),
            "{c:?}"
        );
    }

    /// A pictorial is drawn one ISO step smaller than the views only where
    /// its full-scale cell is what keeps the views off a sheet that they
    /// would fill legibly, and such a pair ranks below every pair that fills
    /// a sheet with the pictorial at the views' scale.
    ///
    /// Mutation: rank a reduced pictorial with the full-scale one (tier 1
    /// back to 0) -> full size on A2 with a 1:2 pictorial
    /// outranks A3 drawn 1:2 throughout -> RED.
    #[test]
    fn a_reduced_pictorial_ranks_below_a_full_scale_one() {
        use super::super::types::SheetSize;
        let shape = rib_shape(false);
        // Full size on A2 with a 1:2 pictorial vs A3 at 1:2 throughout.
        let reduced = shape.preference(&SheetSize::A2.landscape(), 1.0, true, 0.101);
        let whole = shape.preference(&SheetSize::A3.landscape(), 0.5, false, 0.107);
        assert!(whole < reduced, "{whole:?} vs {reduced:?}");
        // But above a sheet left mostly empty.
        let empty = shape.preference(&SheetSize::A1.landscape(), 1.0, false, 0.093);
        assert!(reduced < empty, "{reduced:?} vs {empty:?}");
        // And a reduced pictorial that leaves the sheet empty is not offered.
        assert_eq!(
            shape
                .preference(&SheetSize::A2.landscape(), 1.0, true, 0.05)
                .0,
            EMPTY_TIER
        );
        // A2 at 1:1 holds the views only with the pictorial at 1:2.
        assert!(!shape.fits(&SheetSize::A2.landscape(), 1.0, 1.0));
        assert!(shape.fits(&SheetSize::A2.landscape(), 1.0, 0.5));
    }

    fn both_ways_up() -> Vec<super::super::types::SheetOrientation> {
        use super::super::types::SheetOrientation;
        vec![SheetOrientation::Landscape, SheetOrientation::Portrait]
    }

    /// Both ways up of one size rank as that size, and on one size the larger
    /// ISO scale wins whichever way up it is drawn; at one scale the paper is
    /// not turned only because the other way up looks a percent fuller.
    ///
    /// Mutation: rank by the position in the list of oriented sheets
    /// (landscape A4 before portrait A4) -> portrait A4 at 1:1 loses to
    /// landscape A4 at 1:2 -> RED; drop the `turned` term -> portrait A3 at
    /// 1:2, a percent fuller, beats landscape A3 at 1:2 -> RED.
    #[test]
    fn the_other_way_up_wins_only_by_size_tier_or_scale() {
        use super::super::types::SheetSize;
        let mut shape = rib_shape(false);
        shape.orientations = both_ways_up();
        let a4_portrait_full = shape.preference(&SheetSize::A4.portrait(), 1.0, false, 0.30);
        let a4_landscape_half = shape.preference(&SheetSize::A4.landscape(), 0.5, false, 0.12);
        assert!(
            a4_portrait_full < a4_landscape_half,
            "{a4_portrait_full:?} vs {a4_landscape_half:?}"
        );
        // A smaller sheet portrait beats a larger one landscape.
        let a3_landscape_full = shape.preference(&SheetSize::A3.landscape(), 1.0, false, 0.20);
        assert!(a4_portrait_full < a3_landscape_full);
        // A tie in size and scale keeps the search's own way up.
        let a3_landscape = shape.preference(&SheetSize::A3.landscape(), 0.5, false, 0.200);
        let a3_portrait = shape.preference(&SheetSize::A3.portrait(), 0.5, false, 0.202);
        assert!(
            a3_landscape < a3_portrait,
            "{a3_landscape:?} vs {a3_portrait:?}"
        );
        // Asked for portrait, the search's own way up is portrait.
        shape.orientations = vec![super::super::types::SheetOrientation::Portrait];
        let asked = shape.preference(&SheetSize::A3.portrait(), 0.5, false, 0.200);
        assert_eq!(asked.3, 0, "the asked-for orientation is not 'turned'");
    }

    /// What the search has drawn is keyed by the sheet AS LAID: a landscape
    /// sheet built at a scale does not hide the same size portrait at that
    /// scale. A 100 x 80 x 250 column's most preferred pair is A3 portrait
    /// at 1:2, and it still is with A3 landscape at 1:2 already drawn.
    ///
    /// Mutation: compare only the size in the `built` filter of
    /// `SheetShape::candidate` -> A3 portrait at 1:2 counts as drawn -> RED.
    #[test]
    fn a_built_sheet_does_not_hide_its_other_way_up() {
        use super::super::types::{ProjectionAngle, SheetOrientation, SheetSize};
        let mut m = BRepModel::new();
        let s = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(100.0, 80.0, 250.0)
            .expect("box"));
        let angle = ProjectionAngle::Third;
        let _scope = crate::readable::adjacency::AdjacencyCacheScope::enter(&m);
        let plan = plan_sheet(&m, s, uuid::Uuid::nil(), angle, None).expect("plan");
        let seed = build_sheet(
            &m,
            s,
            uuid::Uuid::nil(),
            angle,
            &plan,
            SheetChoice::Auto(SheetOrientation::Landscape),
            &mut Vec::new(),
        )
        .expect("seed");
        let shape = SheetShape::of(&seed, &plan, angle, both_ways_up());
        let scale = seed.views[0].scale;
        let pref = shape.preference(&seed.sheet(), scale, false, 0.0);
        let best = shape
            .candidate(scale, pref, true, &[])
            .expect("a candidate");
        assert_eq!(best.sheet, SheetSize::A3.portrait(), "{best:?}");
        let built = [(SheetSize::A3.landscape(), best.scale, best.pictorial)];
        let again = shape
            .candidate(scale, pref, true, &built)
            .expect("a candidate");
        assert_eq!((again.sheet, again.scale), (best.sheet, best.scale));
    }

    /// Sheet choice is "smallest sheet, well filled" (Varun 11-21): a part
    /// that fits a smaller sheet legibly at a reduced ISO scale is drawn
    /// there, not full size on a larger sheet it leaves mostly empty (the
    /// bench put 8 of 18 parts on A0 at 1:1 filling 5-34 %). On one sheet the
    /// larger scale wins; 1:1 only breaks an exact tie.
    ///
    /// Mutation: rank full size ahead of the sheet (the old tier 0) -> A1 at
    /// 1:1 outranks A3 at 1:2 -> RED; rank the fuller sheet first
    /// (utilization before sheet rank) -> A2 filled well outranks the thin A3
    /// -> RED.
    #[test]
    fn the_smaller_sheet_wins_over_full_size() {
        use super::super::types::SheetSize;
        let shape = rib_shape(false);
        let a3_half = shape.preference(&SheetSize::A3.landscape(), 0.5, false, 0.20);
        let a1_full = shape.preference(&SheetSize::A1.landscape(), 1.0, false, 0.12);
        assert!(a3_half < a1_full, "{a3_half:?} vs {a1_full:?}");
        // On one sheet, the fuller (larger-scale) pair.
        let a3_fuller = shape.preference(&SheetSize::A3.landscape(), 2.0, false, 0.45);
        assert!(a3_fuller < a3_half, "{a3_fuller:?} vs {a3_half:?}");
        // 1:1 breaks an exact tie.
        let tie_full = shape.preference(&SheetSize::A3.landscape(), 1.0, false, 0.20);
        assert!(tie_full < a3_half, "{tie_full:?} vs {a3_half:?}");
        // Never up a sheet only to fill paper (Varun 11-21): a thinly filled
        // A3 at 1:2 beats A2 filled well at 1:1.
        let a3_thin = shape.preference(&SheetSize::A3.landscape(), 0.5, false, 0.133);
        let a2_well = shape.preference(&SheetSize::A2.landscape(), 1.0, false, 0.27);
        assert!(a3_thin < a2_well, "{a3_thin:?} vs {a2_well:?}");
        // A sheet left mostly empty still ranks below one that is filled.
        let a4_empty = shape.preference(&SheetSize::A4.landscape(), 0.2, false, 0.05);
        assert!(a1_full < a4_empty, "{a1_full:?} vs {a4_empty:?}");
    }

    /// A ladder sheet whose text does not fit (layout errors) is answered
    /// with more room: the next larger sheet, one size up and never more.
    /// The rib on A3 at 1:2 with errors is tried on A2 at 1:2 (A2 holds it at
    /// 1:1 only with a reduced pictorial; A1 at 1:1 is two sizes up); clean,
    /// it is not moved.
    ///
    /// Mutation: drop the `score.errors > 0` test in `escape_candidate`, or
    /// let `roomier` climb past the next sheet -> RED.
    #[test]
    fn a_sheet_whose_text_does_not_fit_tries_more_room() {
        use super::super::types::SheetSize;
        let shape = rib_shape(false);
        let built = [(SheetSize::A3.landscape(), 0.5, 0.5)];
        let score = |errors| SheetScore {
            errors,
            unplaced: 0,
            table: 0,
            utilization: 0.107,
        };
        let roomy = escape_candidate(&shape, &SheetSize::A3.landscape(), 0.5, &score(9), &built)
            .expect("more room");
        assert_eq!(
            (roomy.sheet, roomy.scale),
            (SheetSize::A2.landscape(), 0.5),
            "{roomy:?}"
        );
        let clean = escape_candidate(&shape, &SheetSize::A3.landscape(), 0.5, &score(0), &built);
        assert!(clean.is_none(), "a clean sheet is not moved up: {clean:?}");
        // Already drawn there: nothing more one size up.
        let tried = [
            (SheetSize::A3.landscape(), 0.5, 0.5),
            (SheetSize::A2.landscape(), 0.5, 0.5),
        ];
        assert!(shape
            .roomier(&SheetSize::A3.landscape(), 0.5, &tried)
            .is_none());
        assert!(shape
            .roomier(&SheetSize::A0.landscape(), 0.002, &[])
            .is_none());
    }

    /// A best sheet with dimensions that found no room is short of paper,
    /// and gets more room too, even with no layout errors: part 103 was drawn
    /// on A1 at 0 errors with 47 dimensions left off, where A0 held them all
    /// (Varun 11-21: up a sheet for "a shortage of paper").
    ///
    /// Mutation: escape only on `score.errors > 0` -> RED.
    #[test]
    fn a_sheet_short_of_paper_tries_more_room() {
        use super::super::types::SheetSize;
        let shape = rib_shape(false);
        let built = [(SheetSize::A3.landscape(), 0.5, 0.5)];
        let short = SheetScore {
            errors: 0,
            unplaced: 47,
            table: 0,
            utilization: 0.107,
        };
        let roomy = escape_candidate(&shape, &SheetSize::A3.landscape(), 0.5, &short, &built)
            .expect("more room");
        assert_eq!(
            (roomy.sheet, roomy.scale),
            (SheetSize::A2.landscape(), 0.5),
            "{roomy:?}"
        );
        let table_short = SheetScore {
            unplaced: 0,
            table: 1,
            ..short
        };
        assert!(
            escape_candidate(
                &shape,
                &SheetSize::A3.landscape(),
                0.5,
                &table_short,
                &built
            )
            .is_some(),
            "a hole table with no free paper"
        );
    }

    /// A best sheet left mostly empty -- clean, but its views filling under
    /// a tenth of it -- is drawn again on the SAME sheet at the largest
    /// scale the views fit, not on a larger one: part 115's ladder climbed to
    /// A1 at 1:2 for room (3 % filled) and the preferred pair, A2 at 1:1, was
    /// short of paper; A1 at 1:1 was never drawn. Scores scripted: every
    /// sheet but the fuller one short, the fuller one clean and filled.
    ///
    /// Mutation: skip the `fuller` try in `search_sheets` -> the empty A1
    /// at 1:2 is kept -> RED.
    #[test]
    fn a_mostly_empty_sheet_is_drawn_larger_on_the_same_paper() {
        use super::super::types::SheetSize;
        let shape = rib_shape(false);
        let score = |unplaced, utilization| SheetScore {
            errors: 0,
            unplaced,
            table: 0,
            utilization,
        };
        let ladder_pref = shape.preference(&SheetSize::A1.landscape(), 0.5, false, 0.03);
        assert_eq!(
            ladder_pref.0, EMPTY_TIER,
            "fixture: the ladder's sheet is empty"
        );
        let fuller = shape
            .fuller(
                &SheetSize::A1.landscape(),
                0.5,
                &[(SheetSize::A1.landscape(), 0.5, 0.5)],
            )
            .expect("a larger scale fits A1");
        assert_eq!(fuller.sheet, SheetSize::A1.landscape());
        assert!(fuller.scale > 0.5, "{fuller:?}");
        let mut built = vec![(SheetSize::A1.landscape(), 0.5, 0.5)];
        let mut tried: Vec<(super::super::types::Sheet, f64)> = Vec::new();
        let got = search_sheets(
            &shape,
            (
                (SheetSize::A1.landscape(), 0.5),
                score(0, 0.03),
                ladder_pref,
                SheetSize::A1.landscape(),
                0.5,
            ),
            &mut built,
            |c| {
                tried.push((c.sheet, c.scale));
                let s = if c.sheet == fuller.sheet && (c.scale - fuller.scale).abs() < 1e-9 {
                    score(0, 0.2)
                } else {
                    score(8, 0.2)
                };
                Ok::<_, ()>(((c.sheet, c.scale), s))
            },
        )
        .expect("search");
        assert_eq!(
            got,
            (SheetSize::A1.landscape(), fuller.scale),
            "tried {tried:?}"
        );
    }

    /// A mostly empty sheet with layout errors is drawn larger on the SAME
    /// paper before any larger sheet is tried. Scores scripted as measured on
    /// NIST FTC 09 (a 190 x 279 mm plate): A1 at 1:2 fills 5 % of the paper
    /// and has two errors (pairs of dimension lines under half a millimetre
    /// apart at that scale); a larger scale clears them on A1 and on A0
    /// alike. The search tried more paper first and kept A0 at 1:1.
    ///
    /// Mutation: try `escape_candidate` before the first `fuller` in
    /// `search_sheets` -> the larger sheet is kept -> RED.
    #[test]
    fn a_mostly_empty_sheet_is_drawn_larger_before_more_paper_is_tried() {
        use super::super::types::SheetSize;
        let shape = rib_shape(false);
        let score = |errors, unplaced, utilization| SheetScore {
            errors,
            unplaced,
            table: 0,
            utilization,
        };
        let a1 = SheetSize::A1.landscape();
        let ladder_pref = shape.preference(&a1, 0.5, false, 0.052);
        assert_eq!(ladder_pref.0, EMPTY_TIER, "fixture: the seed is empty");
        let fuller = shape
            .fuller(&a1, 0.5, &[(a1, 0.5, 0.5)])
            .expect("a larger scale fits A1");
        let mut built = vec![(a1, 0.5, 0.5)];
        let mut tried: Vec<(super::super::types::Sheet, f64)> = Vec::new();
        let got = search_sheets(
            &shape,
            ((a1, 0.5), score(2, 0, 0.052), ladder_pref, a1, 0.5),
            &mut built,
            |c| {
                tried.push((c.sheet, c.scale));
                // Clean wherever the scale is larger than the seed's; short
                // of paper on anything smaller than the seed's sheet.
                let s = if c.scale > 0.5 + 1e-9 {
                    score(0, 0, 0.2)
                } else {
                    score(2, 2, 0.11)
                };
                Ok::<_, ()>(((c.sheet, c.scale), s))
            },
        )
        .expect("search");
        assert_eq!(
            got,
            (a1, fuller.scale),
            "the same paper at a larger scale is kept: tried {tried:?}"
        );
    }

    /// The search builds the most preferred pair FIRST and escapes to more
    /// room only from the best sheet after it: escaping from the ladder's
    /// sheet in its place drew NIST CTC 03 (A1 at 1:5, 11 errors) on A0 at
    /// 1:2, and A1 at 1:2 -- the smaller sheet, as clean -- was never built.
    /// Scores scripted as measured there: every built sheet has 6 errors.
    ///
    /// Mutation: try `escape_candidate` from the ladder's sheet before the
    /// preferred pair -> the result is the escape's larger sheet -> RED.
    #[test]
    fn the_search_tries_the_smallest_sheet_before_escaping() {
        use super::super::types::SheetSize;
        let shape = rib_shape(false);
        let score = |errors, utilization| SheetScore {
            errors,
            unplaced: 0,
            table: 0,
            utilization,
        };
        let ladder_pref = shape.preference(&SheetSize::A1.landscape(), 0.2, false, 0.046);
        let mut built = vec![(SheetSize::A1.landscape(), 0.2, 0.2)];
        let mut tried: Vec<(super::super::types::Sheet, f64)> = Vec::new();
        let got = search_sheets(
            &shape,
            (
                (SheetSize::A1.landscape(), 0.2),
                score(11, 0.046),
                ladder_pref,
                SheetSize::A1.landscape(),
                0.2,
            ),
            &mut built,
            |c| {
                tried.push((c.sheet, c.scale));
                Ok::<_, ()>(((c.sheet, c.scale), score(6, 0.15)))
            },
        )
        .expect("search");
        let first = *tried.first().expect("a sheet was built");
        let preferred = shape
            .candidate(
                0.2,
                ladder_pref,
                false,
                &[(SheetSize::A1.landscape(), 0.2, 0.2)],
            )
            .expect("a preferred pair");
        assert_eq!(
            first,
            (preferred.sheet, preferred.scale),
            "built first: {tried:?}"
        );
        assert_eq!(got, first, "the smaller sheet is kept: {tried:?}");
    }

    /// More paper is tried at the scale under the largest too. Scores as measured
    /// on part 000012 (2026-12-28): A2 at 1:2, 4 % filled with two dimensions
    /// left off; the next size at its largest scale, five errors; under that,
    /// clean.
    ///
    /// Mutation: one escape only -> the empty sheet is kept -> RED.
    #[test]
    fn more_paper_is_tried_at_the_scale_between() {
        use super::super::types::SheetSize;
        let shape = rib_shape(false);
        let score = |errors, unplaced, utilization| SheetScore {
            errors,
            unplaced,
            table: 0,
            utilization,
        };
        let seed = (SheetSize::A2.landscape(), 0.2);
        let mut built = vec![(seed.0, seed.1, seed.1)];
        let largest = shape.roomier(&seed.0, seed.1, &built).expect("more paper");
        let known = [built[0], (largest.sheet, largest.scale, largest.pictorial)];
        let under = shape
            .roomier(&seed.0, seed.1, &known)
            .expect("a scale between");
        assert!(
            under.sheet == largest.sheet && under.scale < largest.scale && under.scale > seed.1,
            "fixture: {largest:?} then {under:?}"
        );
        let pref = shape.preference(&seed.0, seed.1, false, 0.043);
        let got = search_sheets(
            &shape,
            (seed, score(0, 2, 0.043), pref, seed.0, seed.1),
            &mut built,
            |c| {
                let clean = c.sheet == under.sheet && (c.scale - under.scale).abs() < 1e-9;
                let s = if clean {
                    score(0, 0, 0.12)
                } else {
                    score(5, 3, 0.3)
                };
                Ok::<_, ()>(((c.sheet, c.scale), s))
            },
        )
        .expect("search");
        assert_eq!(got, (under.sheet, under.scale));
    }

    /// The harness's flange: a Ø120 x 14 disc with a Ø50 bore (sectioned).
    fn bored_flange() -> (BRepModel, SolidId) {
        let mut m = BRepModel::new();
        let disc = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 60.0, 14.0)
            .expect("disc"));
        let bore = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -5.0), Vector3::Z, 25.0, 24.0)
            .expect("bore"));
        let s = crate::operations::boolean::boolean_operation(
            &mut m,
            disc,
            bore,
            crate::operations::boolean::BooleanOp::Difference,
            crate::operations::boolean::BooleanOptions::default(),
        )
        .expect("bore cut");
        (m, s)
    }

    /// The size ladder's redraw of a sheet short of paper is drawn no larger
    /// than its cap, SECTION A-A's re-fit included: part 103 short on A1 at
    /// 1:2 was redrawn on A0 "at no larger scale", and the section re-layout
    /// then re-fitted every view to 1:1 -- the views filled the larger sheet
    /// and 27 dimensions found no room, so A1 was kept with 47 left off.
    ///
    /// Mutation: drop the cap from `attach_section_view`'s free re-fit -> the
    /// flange on A0 is drawn far above 1:2 -> RED.
    #[test]
    fn a_capped_sheet_stays_capped_through_the_section_refit() {
        use super::super::types::{ProjectionAngle, SheetSize};
        let (m, s) = bored_flange();
        let angle = ProjectionAngle::Third;
        let _scope = crate::readable::adjacency::AdjacencyCacheScope::enter(&m);
        let plan = plan_sheet(&m, s, uuid::Uuid::nil(), angle, None).expect("plan");
        for sheet_size in [SheetSize::A0.landscape(), SheetSize::A3.landscape()] {
            let sheet = build_sheet(
                &m,
                s,
                uuid::Uuid::nil(),
                angle,
                &plan,
                SheetChoice::Capped(sheet_size, 0.5),
                &mut Vec::new(),
            )
            .expect("capped sheet");
            assert!(!sheet.sections.is_empty(), "the flange is sectioned");
            for v in &sheet.views {
                assert!(
                    v.scale <= 0.5 + 1e-9,
                    "{:?}: {:?} drawn at {}",
                    sheet_size,
                    v.name,
                    v.scale
                );
            }
        }
    }

    /// D6, held at the layout itself (the integration fixture's automatic
    /// sheet moved to A4, where SECTION A-A takes the isometric's cell and
    /// the five-view packing is not used): a Ø120 x 14 flange's short, wide
    /// section packed as a band above the TOP/ISO row draws every view larger
    /// on A3 than the old full-height third column, which pinned it at 0.75.
    ///
    /// Mutation: make `layout_five_view` always take `five_view_column` ->
    /// the five views fit A3 no larger than the column does -> RED.
    #[test]
    fn a_short_wide_section_packs_as_a_band_not_a_column() {
        use super::super::types::{ProjectionAngle, SheetSize};
        let (m, s) = bored_flange();
        let angle = ProjectionAngle::Third;
        let _scope = crate::readable::adjacency::AdjacencyCacheScope::enter(&m);
        let plan = plan_sheet(&m, s, uuid::Uuid::nil(), angle, None).expect("plan");
        let sheet = build_sheet(
            &m,
            s,
            uuid::Uuid::nil(),
            angle,
            &plan,
            SheetChoice::Exact(SheetSize::A3.landscape(), 0.5, 0.5),
            &mut Vec::new(),
        )
        .expect("A3 sheet");
        let shape = SheetShape::of(&sheet, &plan, angle, vec![Default::default()]);
        let [front, top, right, iso] = shape.core;
        let (section, gaps) = shape.section.expect("the flange is sectioned");
        let (vgap, hgap) = *gaps.on(&SheetSize::A3.landscape());
        let five = layout_five_view(
            &SheetSize::A3.landscape(),
            front,
            top,
            right,
            iso,
            section,
            angle,
            vgap,
            hgap,
            None,
        );
        let column = five_view_column(
            &SheetSize::A3.landscape(),
            front,
            top,
            right,
            iso,
            section,
            angle,
            vgap,
            hgap,
            None,
        );
        assert!(five.2, "the five views fit A3");
        assert!(
            five.0 > column.0 + 1e-9,
            "band {} vs column {}",
            five.0,
            column.0
        );
    }

    /// The size ladder's seed stays on the sheet the part's size picks, at
    /// the fill scale: it no longer climbs sheets to reach 1:1 (that is the
    /// search's choice, and the search prefers the smaller sheet). A 170 mm
    /// cube-ish block picks A3; it used to be redrawn full size on A2.
    ///
    /// Mutation: restore the seed's full-size upsizing in `build_sheet` ->
    /// the seed is A2 at 1:1 -> RED.
    #[test]
    fn the_seed_does_not_climb_sheets_to_reach_full_size() {
        let mut m = BRepModel::new();
        let s = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(170.0, 150.0, 150.0)
            .expect("box"));
        let angle = super::super::types::ProjectionAngle::Third;
        let seed = auto_sheet(&m, s, uuid::Uuid::nil(), angle).expect("seed");
        assert_eq!(
            (seed.sheet_size, seed.views[0].scale < 1.0),
            (super::super::types::SheetSize::A3, true),
            "seed on {:?} at {}",
            seed.sheet_size,
            seed.views[0].scale
        );
    }

    /// The searched sheet is never worse than the size ladder's (the search's
    /// seed, [`auto_sheet`]): no more layout errors, unplaced dimensions or
    /// hole-table collisions, and never a less preferred paper and scale --
    /// on plates and boxes small and large and on a plate whose hole table
    /// needs more paper.
    ///
    /// Mutation: take every built candidate in
    /// `standard_drawing_auto_with_projection` (drop the `no_worse_than` and
    /// preference test) -> a less preferred sheet replaces the seed -> RED.
    #[test]
    fn the_searched_sheet_is_never_worse_than_the_ladders() {
        let angle = super::super::types::ProjectionAngle::Third;
        let mut parts: Vec<(BRepModel, SolidId)> = Vec::new();
        for (x, y, z) in [
            (80.0, 60.0, 10.0),
            (199.0, 74.0, 40.0),
            (30.0, 20.0, 5.0),
            (400.0, 40.0, 40.0),
        ] {
            let mut m = BRepModel::new();
            let s = sid(TopologyBuilder::new(&mut m)
                .create_box_3d(x, y, z)
                .expect("box"));
            parts.push((m, s));
        }
        let mut m = BRepModel::new();
        let s = scattered_hole_plate(&mut m);
        parts.push((m, s));
        for (m, s) in &parts {
            let seed = auto_sheet(m, *s, uuid::Uuid::nil(), angle).expect("seed");
            let d = standard_drawing_auto(m, *s, uuid::Uuid::nil()).expect("sheet");
            let (a, b) = (SheetScore::of(&seed), SheetScore::of(&d));
            assert!(
                b.no_worse_than(&a),
                "{:?} at {}: {b:?} is worse than the ladder's {:?} at {}: {a:?}",
                d.sheet_size,
                d.views[0].scale,
                seed.sheet_size,
                seed.views[0].scale
            );
            let _scope = crate::readable::adjacency::AdjacencyCacheScope::enter(m);
            let plan = plan_sheet(m, *s, uuid::Uuid::nil(), angle, None).expect("plan");
            let shape = SheetShape::of(&seed, &plan, angle, both_ways_up());
            let pref = |dr: &super::super::types::Drawing| {
                // A pictorial drawn smaller than the views in the views'
                // arrangement (not A4's floating one, placed afterwards).
                let reduced = shape.pictorial_in_grid(&dr.sheet())
                    && dr.views.iter().any(|v| {
                        v.projection == ProjectionType::Isometric
                            && v.scale < dr.views[0].scale - 1e-12
                    });
                shape.preference(
                    &dr.sheet(),
                    dr.views[0].scale,
                    reduced,
                    super::super::verify::verify_drawing(dr).sheet_utilization,
                )
            };
            assert!(
                b.counts() < a.counts() || pref(&d) <= pref(&seed),
                "{:?} at {} is less preferred than the ladder's {:?} at {}",
                d.sheet_size,
                d.views[0].scale,
                seed.sheet_size,
                seed.views[0].scale
            );
        }
    }

    /// Only a shortage of PAPER rebuilds the sheet larger: an unplaced
    /// dimension or a hole table on other ink. Layout errors alone do not
    /// (more paper does not move a view's own lanes, and every rebuild redraws
    /// all four views: a gear-class part went past its 30 s budget).
    ///
    /// Mutation: count layout errors as a shortage of paper -> RED.
    #[test]
    fn only_a_shortage_of_paper_rebuilds_the_sheet_larger() {
        assert!(short_of_paper((1, 0, 0)), "an unplaced dimension");
        assert!(short_of_paper((0, 1, 1)), "a hole table on other ink");
        assert!(!short_of_paper((0, 0, 4)), "line crossings alone");
        assert!(!short_of_paper((0, 0, 0)), "a clean sheet");
    }

    /// `sheet_shortfall` counts a dimension the layout found no room for: the
    /// automatic sheet steps up a size when a view's dimensions go unplaced
    /// (CADGenBench 124: three locations not dimensioned at 1:1 on A2).
    ///
    /// Mutation: count no unplaced dimensions -> RED.
    #[test]
    fn a_dimension_with_no_room_is_a_shortfall_of_the_sheet() {
        let mut m = BRepModel::new();
        let part = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 30.0, 20.0)
            .expect("box"));
        let mut d = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("sheet");
        assert_eq!(sheet_shortfall(&d).0, 0, "a box's sheet places everything");
        // FRONT blown up to fill the whole frame: no lane is left for it.
        let front = d
            .views
            .iter_mut()
            .find(|v| v.projection == ProjectionType::Front)
            .expect("front");
        assert!(
            !front.dimensions.is_empty(),
            "fixture: FRONT is dimensioned"
        );
        front.scale *= 40.0;
        assert!(sheet_shortfall(&d).0 > 0, "FRONT's dimensions have no room");
    }

    /// A cone's angle is owed and drawn only where the cone is seen from the
    /// side. Seen along its axis (TOP, for a Z-axis cone) the angle is
    /// nowhere on the paper; it used to be printed at the view's centre.
    ///
    /// Mutation: make `shows_cone_angle` return true -> TOP carries the
    /// angle -> RED.
    #[test]
    fn a_cone_angle_reads_only_where_the_cone_is_seen_from_the_side() {
        let mut m = BRepModel::new();
        let cone = sid(TopologyBuilder::new(&mut m)
            .create_cone_3d(Point3::ORIGIN, Vector3::Z, 10.0, 5.0, 5.0)
            .expect("cone"));
        let angles = |p: ProjectionType| {
            candidate_dimensions(&m, cone, p, 1.0)
                .into_iter()
                .filter(|d| d.kind == "angle")
                .count()
        };
        assert_eq!(angles(ProjectionType::Top), 0, "end-on: no angle");
        assert!(
            angles(ProjectionType::Front) >= 1,
            "side-on: the angle reads"
        );
        assert!(
            angles(ProjectionType::Right) >= 1,
            "side-on: the angle reads"
        );
    }

    /// Two different locations of one view whose extension lines would land
    /// within half a millimetre of each other on paper (CADGenBench 124: a
    /// boss at Y 48.9 and a slot at Y 49.18, both in TOP at 1:1) are not
    /// drawn on top of each other: one is stated in the other view that
    /// reads it (RIGHT shows Y too). Neither is dropped.
    ///
    /// Mutation: make `crowds_a_kept_interval` return false -> both stay in
    /// TOP -> RED.
    #[test]
    fn two_locations_whose_lines_coincide_are_stated_in_two_views() {
        use super::super::types::{Drawing, SheetSize, ViewSource};
        let mut m = BRepModel::new();
        let part = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(60.0, 60.0, 20.0)
            .expect("box"));
        let src = ViewSource::Part {
            part_id: uuid::Uuid::nil(),
            solid_id: part,
        };
        let loc = |id: &str, face: u32, value: f64, a: [f64; 2], b: [f64; 2]| Dimension2d {
            id: id.to_string(),
            kind: "position".to_string(),
            value,
            unit: "mm".to_string(),
            label: format!("{value}"),
            a,
            b,
            entities: vec![face],
            axis3: None,
            dir3: Some([0.0, 1.0, 0.0]),
            pid: None,
            datum: None,
            tolerance: None,
            key: None,
            members: Vec::new(),
            member_points: Vec::new(),
            chain_from: None,
        };
        let mut d = Drawing::new("t", SheetSize::A3);
        let mut top = super::super::projection::project_solid_view(
            &m,
            src,
            ProjectionType::Top,
            "TOP",
            [100.0, 200.0],
            1.0,
        )
        .expect("top");
        top.dimensions = vec![
            loc("boss", 2, 48.9, [-30.0, -30.0], [-30.0, 18.9]),
            loc("slot", 81, 49.18, [-30.0, -30.0], [-30.0, 19.18]),
        ];
        let mut right = super::super::projection::project_solid_view(
            &m,
            src,
            ProjectionType::Right,
            "RIGHT",
            [300.0, 100.0],
            1.0,
        )
        .expect("right");
        right.dimensions = vec![
            loc("boss", 2, 48.9, [-30.0, -10.0], [18.9, -10.0]),
            loc("slot", 81, 49.18, [-30.0, -10.0], [19.18, -10.0]),
        ];
        d.add_view(top);
        d.add_view(right);
        dedup_dimensions_global(&mut d);
        let ids = |i: usize| -> Vec<&str> {
            d.views[i]
                .dimensions
                .iter()
                .map(|x| x.id.as_str())
                .collect()
        };
        assert_eq!(ids(0).len(), 1, "TOP keeps one: {:?}", ids(0));
        assert_eq!(ids(1).len(), 1, "RIGHT states the other: {:?}", ids(1));
        assert_ne!(ids(0), ids(1), "each stated once");
    }

    /// A view that would otherwise state nothing is given the height it shows
    /// nearer its outline than the first view does: a boss in the middle of
    /// FRONT but at the edge of RIGHT is dimensioned in RIGHT. Extension
    /// lines start at the view's outline, so in FRONT the dimension hung
    /// beside the view touching nothing, and RIGHT carried no dimension at
    /// all (NIST heatsink 827-9999-904). A feature equally deep in both views
    /// stays in the first -- and so does everything once RIGHT has a
    /// dimension of its own: sizes moved into a view that had its own took
    /// the lanes those needed (CADGenBench 139).
    ///
    /// Mutations: keep the first view always (drop `nearer`) -> FRONT keeps
    /// the boss height -> RED; move into any view (drop the `uncontested`
    /// test) -> the boss leaves FRONT although RIGHT has its own -> RED.
    #[test]
    fn a_height_is_stated_where_its_feature_stands_at_the_outline() {
        use super::super::types::{Drawing, SheetSize, ViewSource};
        let mut m = BRepModel::new();
        let part = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(100.0, 60.0, 20.0)
            .expect("box"));
        let src = ViewSource::Part {
            part_id: uuid::Uuid::nil(),
            solid_id: part,
        };
        // Three features of different heights, each from z = 0.
        let height = |id: &str, face: u32, x: f64| Dimension2d {
            id: id.to_string(),
            kind: "length".to_string(),
            value: f64::from(face),
            unit: "mm".to_string(),
            label: face.to_string(),
            a: [x, 0.0],
            b: [x, f64::from(face)],
            entities: vec![face],
            axis3: None,
            dir3: Some([0.0, 0.0, 1.0]),
            pid: None,
            datum: None,
            tolerance: None,
            key: None,
            members: Vec::new(),
            member_points: Vec::new(),
            chain_from: None,
        };
        let view = |p: ProjectionType, name: &str| {
            super::super::projection::project_solid_view(&m, src, p, name, [100.0, 100.0], 1.0)
                .expect("view")
        };
        let mut d = Drawing::new("t", SheetSize::A3);
        // FRONT spans x in [-50, 50], RIGHT spans [-30, 30].
        let mut front = view(ProjectionType::Front, "FRONT");
        front.dimensions = vec![
            height("boss", 7, 5.0),  // 45 mm inside FRONT
            height("lug", 8, -48.0), // 2 mm inside FRONT
            height("post", 9, 28.0), // 22 mm inside FRONT
        ];
        let mut right = view(ProjectionType::Right, "RIGHT");
        right.dimensions = vec![
            height("boss", 7, 27.0), // 3 mm inside RIGHT
            height("lug", 8, 0.0),   // 30 mm inside RIGHT
            height("post", 9, 8.0),  // 22 mm inside RIGHT: a tie
        ];
        d.add_view(front);
        d.add_view(right);
        dedup_dimensions_global(&mut d);
        let ids = |i: usize| -> Vec<&str> {
            d.views[i]
                .dimensions
                .iter()
                .map(|x| x.id.as_str())
                .collect()
        };
        assert_eq!(
            ids(0),
            ["lug", "post"],
            "FRONT keeps what stands at its outline, and a tie"
        );
        assert_eq!(ids(1), ["boss"], "RIGHT states the boss at its edge");

        // RIGHT with a dimension only it shows: nothing is moved into it.
        let mut d = Drawing::new("t", SheetSize::A3);
        let mut front = view(ProjectionType::Front, "FRONT");
        front.dimensions = vec![height("boss", 7, 5.0), height("lug", 8, -48.0)];
        let mut right = view(ProjectionType::Right, "RIGHT");
        right.dimensions = vec![
            height("boss", 7, 27.0),
            height("lug", 8, 0.0),
            height("own", 11, 12.0),
        ];
        d.add_view(front);
        d.add_view(right);
        dedup_dimensions_global(&mut d);
        let ids = |i: usize| -> Vec<&str> {
            d.views[i]
                .dimensions
                .iter()
                .map(|x| x.id.as_str())
                .collect()
        };
        assert_eq!(ids(0), ["boss", "lug"], "FRONT keeps both");
        assert_eq!(ids(1), ["own"], "RIGHT states what only it shows");
    }

    /// Four equal pins in two rows, seen end-on, are counted as FOUR. Two pins
    /// in one row project onto one interval, and the same-view pass dropped
    /// one of each row as a duplicate dimension before the count, so the
    /// sheet stated "2× Ø4.76" for four pins and the certificate found a pin
    /// with no size (NIST heatsink 827-9999-904).
    ///
    /// Mutation: keep only axis-less features (spheres) distinct in Pass A
    /// (drop the `end_on` clause) -> "2× Ø4.76" -> RED.
    #[test]
    fn equal_pins_in_a_row_are_each_counted() {
        use super::super::types::{Drawing, SheetSize, ViewSource};
        let mut m = BRepModel::new();
        let part = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(100.0, 60.0, 20.0)
            .expect("box"));
        let src = ViewSource::Part {
            part_id: uuid::Uuid::nil(),
            solid_id: part,
        };
        let pin = |id: &str, face: u32, x: f64, y: f64| Dimension2d {
            id: id.to_string(),
            kind: "diameter".to_string(),
            value: 4.76,
            unit: "mm".to_string(),
            label: "\u{00D8}4.76".to_string(),
            a: [x, y - 2.38],
            b: [x, y + 2.38],
            entities: vec![face, face + 1],
            axis3: Some([0.0, 0.0, 1.0]),
            dir3: None,
            pid: None,
            datum: None,
            tolerance: None,
            key: None,
            members: Vec::new(),
            member_points: Vec::new(),
            chain_from: None,
        };
        let mut d = Drawing::new("t", SheetSize::A3);
        let mut top = super::super::projection::project_solid_view(
            &m,
            src,
            ProjectionType::Top,
            "TOP",
            [100.0, 200.0],
            1.0,
        )
        .expect("top");
        top.dimensions = vec![
            pin("p1", 33, -30.0, 10.0),
            pin("p2", 35, -44.0, 10.0),
            pin("p3", 37, -30.0, -9.0),
            pin("p4", 39, -44.0, -9.0),
        ];
        d.add_view(top);
        dedup_dimensions_global(&mut d);
        count_equal_features(&mut d);
        let dims = &d.views[0].dimensions;
        assert_eq!(dims.len(), 1, "one callout for the four pins");
        assert_eq!(dims[0].label, "4\u{00D7} \u{00D8}4.76");
        assert_eq!(dims[0].members.len(), 4);
        assert_eq!(
            dims[0].member_points.len(),
            4,
            "the leader may reach any of the four"
        );
    }

    /// The isometric inks only the edges the viewer can see: on a box, nine
    /// of its twelve -- the three meeting at the far corner are behind the
    /// solid. It inked all twelve, hidden ones as solid lines through the
    /// shading (an X-ray; found on the CADGenBench 124 sheet).
    ///
    /// Mutation: ink the hidden set in the isometric again -> 12 -> RED.
    #[test]
    fn the_isometric_inks_only_the_edges_that_can_be_seen() {
        use super::super::types::ViewSource;
        let mut m = BRepModel::new();
        let part = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 30.0, 20.0)
            .expect("box"));
        let src = ViewSource::Part {
            part_id: uuid::Uuid::nil(),
            solid_id: part,
        };
        let iso = hlr_view_geometry(
            &m,
            part,
            src,
            ProjectionType::Isometric,
            "ISO",
            [0.0, 0.0],
            1.0,
            None,
        )
        .expect("iso");
        assert_eq!(iso.polylines.len(), 9, "visible edges of a box in iso");
        assert!(
            iso.hidden_polylines.is_empty(),
            "no hidden lines in the iso"
        );
    }

    /// A cone standing on its axis is seen from the side by FRONT and RIGHT
    /// alike; its angle is stated in ONE of them, and the sheet's quality
    /// check finds no angle stated twice. Found on a benchmark sheet (a plate
    /// whose two countersink cones read "2× ∠45°" above FRONT and again above
    /// RIGHT: a RedundantDimension error, and the sheet refused for export).
    ///
    /// Mutation: exempt every angle from the cross-view pass again ->
    /// FRONT and RIGHT both carry it -> RED.
    #[test]
    fn a_cone_angle_is_stated_in_one_view_not_every_view_that_sees_it() {
        let mut m = BRepModel::new();
        let cone = sid(TopologyBuilder::new(&mut m)
            .create_cone_3d(Point3::ORIGIN, Vector3::Z, 10.0, 5.0, 5.0)
            .expect("cone"));
        let d = standard_drawing_auto(&m, cone, uuid::Uuid::new_v4()).expect("sheet");
        let carrying: Vec<&str> = d
            .views
            .iter()
            .filter(|v| v.dimensions.iter().any(|x| x.kind == "angle"))
            .map(|v| v.name.as_str())
            .collect();
        assert_eq!(carrying.len(), 1, "angle stated in {carrying:?}");
        let q = super::super::verify::verify_drawing(&d);
        assert!(
            !q.has(super::super::verify::DrawingIssueKind::RedundantDimension),
            "{:?}",
            q.issues
        );
    }

    /// [`drafting_number_text`] strips only FRACTIONAL trailing zeros (ISO
    /// 129-1): an integer's zeros are its value (`100` stays `100`, `R20`
    /// stays `R20`), a significant last place stays (`10.05`), a bare point
    /// goes (`10.0` -> `10`), and an inch label keeps every place it states
    /// (ASME Y14.5: the places are the tolerance).
    ///
    /// Mutation: trim trailing zeros from the whole number run instead of
    /// from its fraction only -> `100` prints `1` -> RED.
    #[test]
    fn drafting_numbers_lose_only_fractional_trailing_zeros() {
        use crate::units::LengthUnit;
        let mm = LengthUnit::Millimetre;
        for (given, want) in [
            ("100", "100"),
            ("100.00", "100"),
            ("10.0", "10"),
            ("0.50", "0.5"),
            ("10.05", "10.05"),
            ("0.00", "0"),
            ("R20", "R20"),
            ("R2.50", "R2.5"),
            ("4\u{00D7} \u{00D8}6.60 THRU", "4\u{00D7} \u{00D8}6.6 THRU"),
            ("0.50 \u{00D7} 45.00\u{00B0}", "0.5 \u{00D7} 45\u{00B0}"),
            ("M10\u{00D7}1.25", "M10\u{00D7}1.25"),
            ("THRU", "THRU"),
        ] {
            assert_eq!(drafting_number_text(given, mm), want, "{given:?}");
        }
        assert_eq!(drafting_number_text("2.500", LengthUnit::Inch), "2.500");
    }

    /// [`overrun`] must NOT be `(need - have).max(0.0)`.
    ///
    /// `f64::max` returns the OTHER operand when one is NaN, so `.max(0.0)`
    /// turns a NaN difference into `0.0` — "it fits" — and
    /// [`FourViewPlacement::fits`] then waves through a sheet whose every view
    /// sits at `[NaN, NaN]`. That sheet renders nothing and `verify_drawing`
    /// certifies it CLEAN (every comparison against NaN is false), so this
    /// arithmetic is the last place the lie can be caught.
    ///
    /// Pinned HERE, in the private module, rather than through the public
    /// route: `standard_drawing_hlr` rejects non-finite scales before
    /// `place_four_view` is reached, so no integration test can drive a NaN
    /// into this function. Without this unit test, reverting `overrun` to
    /// `.max(0.0)` broke nothing.
    #[test]
    fn overrun_does_not_launder_a_nan_into_a_fit() {
        assert!(
            overrun(f64::NAN, 100.0).is_nan(),
            "a NaN difference must propagate, not become 0.0"
        );
        assert!(
            overrun(100.0, f64::NAN).is_nan(),
            "a NaN available-area must propagate too"
        );
        // The ordinary arithmetic is unchanged.
        assert_eq!(overrun(830.0, 368.0), 462.0, "a real overrun is reported");
        assert_eq!(overrun(100.0, 368.0), 0.0, "fitting reports zero, not -268");
        assert_eq!(
            overrun(368.0, 368.0),
            0.0,
            "exactly filling is not an overrun"
        );
        assert_eq!(
            overrun(f64::INFINITY, 368.0),
            f64::INFINITY,
            "an infinite overrun stays infinite, to be classified by the caller"
        );
    }

    /// `fits()` is one-sided on purpose, and `overflow_is_measurable` is the
    /// other half of the answer.
    ///
    /// A NaN overrun is NOT a fit (`NaN <= 0.0` is false), and it is not a
    /// measurement either — the caller must refuse it as an unusable scale
    /// rather than report it as an overflow of NaN mm.
    #[test]
    fn a_placement_with_a_non_finite_overrun_neither_fits_nor_measures() {
        let p = |x: f64, y: f64| FourViewPlacement {
            positions: [[0.0, 0.0]; 4],
            overflow_x_mm: x,
            overflow_y_mm: y,
        };
        for (x, y) in [
            (f64::NAN, 0.0),
            (0.0, f64::NAN),
            (f64::INFINITY, 0.0),
            (0.0, f64::INFINITY),
        ] {
            let placement = p(x, y);
            assert!(
                !placement.fits(),
                "overflow ({x}, {y}) must never read as a fit"
            );
            assert!(
                !placement.overflow_is_measurable(),
                "overflow ({x}, {y}) must never read as a measurement"
            );
        }
        assert!(p(0.0, 0.0).fits(), "a zero overrun fits");
        assert!(p(0.0, 0.0).overflow_is_measurable());
        assert!(!p(1.0, 0.0).fits(), "a real overrun does not fit");
        assert!(
            p(1.0, 0.0).overflow_is_measurable(),
            "a real overrun IS a measurement, and must be reported as one"
        );
    }

    fn has(dims: &[Dimension2d], kind: &str, value: f64) -> bool {
        dims.iter()
            .any(|d| d.kind == kind && (d.value - value).abs() < 1e-3)
    }

    /// The cutting plane is placed on the bore's MEASURED axis, not on the
    /// datum corner a fabricated zero points at.
    ///
    /// Measured 2026-08-17, before the fix:
    ///
    /// ```text
    ///   revolve only     : x_mm=0 (—) y_mm=0 (—) → origin [-30, -30, 0] → section NONE (4 views)
    ///   + 6 drilled holes: bolt offsets average (30,30) → origin [0, 0, 0]  → section SOME (5 views)
    /// ```
    ///
    /// Both parts have the SAME Ø12 bore on the SAME axis, and in both the
    /// bore's own `x_mm`/`y_mm` are the fabricated `0.0` that pairs with an
    /// "—" label. The drilled part sectioned only because its bolt ring's
    /// offsets happen to average onto the axis. Strip the bolt holes — a
    /// plain bored flange, the most ordinary sectioned part there is — and
    /// the plane fell on the part's corner and missed.
    ///
    /// This test pins BOTH halves: the bore-only part must now section, and
    /// the drilled part must not regress.
    #[test]
    fn section_plane_lands_on_the_measured_bore_axis_not_the_datum_corner() {
        use crate::operations::revolve::{revolve_meridian, RevolveOptions};

        let meridian = [
            (6.0, 0.0),
            (30.0, 0.0),
            (30.0, 6.0),
            (12.0, 6.0),
            (12.0, 20.0),
            (6.0, 20.0),
        ];
        let mut m = BRepModel::new();
        let opts = RevolveOptions {
            axis_origin: Point3::new(0.0, 0.0, 0.0),
            axis_direction: Vector3::new(0.0, 0.0, 1.0),
            angle: std::f64::consts::TAU,
            segments: 96,
            ..Default::default()
        };
        let solid = revolve_meridian(&mut m, &meridian, opts).expect("revolve");

        let dims = crate::readable::extract_dimensions(&m, solid);
        let drawing = standard_drawing_auto(&m, solid, uuid::Uuid::nil()).expect("sheet");
        let (origin, normal) = choose_section_plane(&drawing, &dims);
        println!("REVOLVE-ONLY:");
        println!("  hole_sites      = {}", drawing.hole_sites.len());
        for s in &drawing.hole_sites {
            println!(
                "    tag={} group={} dia={} x_mm={} ({}) y_mm={} ({}) axial_centre={:?}",
                s.tag, s.group, s.diameter_mm, s.x_mm, s.x_label, s.y_mm, s.y_label, s.axial_centre
            );
        }
        println!(
            "  chosen origin   = [{:.3}, {:.3}, {:.3}]",
            origin.x, origin.y, origin.z
        );
        println!(
            "  chosen normal   = [{:.3}, {:.3}, {:.3}]",
            normal.x, normal.y, normal.z
        );
        println!(
            "  views           = {:?}",
            drawing
                .views
                .iter()
                .map(|v| v.name.as_str())
                .collect::<Vec<_>>()
        );
        println!(
            "  section         = {}",
            if !drawing.sections.is_empty() {
                "SOME"
            } else {
                "NONE"
            }
        );

        // The bore sits on the world Z axis, so the cut plane's origin must
        // lie on it in both perpendicular axes. Pre-fix this was (-30, -30).
        assert!(
            origin.x.abs() < 1e-6 && origin.y.abs() < 1e-6,
            "the cutting plane must pass through the bore's measured axis, got \
             [{:.3}, {:.3}, {:.3}] — the part's corner is [-30, -30, 0] and a \
             plane there misses the solid entirely",
            origin.x,
            origin.y,
            origin.z
        );
        assert!(
            !drawing.sections.is_empty(),
            "a bored flange with no other internal feature must still be sectioned"
        );
        assert!(
            drawing.views.iter().any(|v| v.name.contains("SECTION")),
            "views were {:?}",
            drawing
                .views
                .iter()
                .map(|v| v.name.as_str())
                .collect::<Vec<_>>()
        );

        // Same flange, now with six boolean-drilled bolt holes — scenario 15's
        // shape, which DOES get a section live. Reproduces the asymmetry here.
        let mut cur = solid;
        for k in 0..6 {
            let th = std::f64::consts::TAU * (k as f64) / 6.0;
            let hole = sid(TopologyBuilder::new(&mut m)
                .create_cylinder_3d(
                    Point3::new(21.0 * th.cos(), 21.0 * th.sin(), -1.0),
                    Vector3::new(0.0, 0.0, 1.0),
                    2.0,
                    8.0,
                )
                .expect("bolt hole"));
            cur = crate::operations::boolean::boolean_operation(
                &mut m,
                cur,
                hole,
                crate::operations::boolean::BooleanOp::Difference,
                crate::operations::boolean::BooleanOptions::default(),
            )
            .expect("drill");
        }
        let dims2 = crate::readable::extract_dimensions(&m, cur);
        let drawing2 = standard_drawing_auto(&m, cur, uuid::Uuid::nil()).expect("sheet2");
        let (origin2, normal2) = choose_section_plane(&drawing2, &dims2);
        println!("REVOLVE + 6 DRILLED BOLT HOLES:");
        println!("  hole_sites      = {}", drawing2.hole_sites.len());
        for s in &drawing2.hole_sites {
            println!(
                "    tag={} group={} dia={} x_mm={:.3} ({}) y_mm={:.3} ({})",
                s.tag, s.group, s.diameter_mm, s.x_mm, s.x_label, s.y_mm, s.y_label
            );
        }
        println!(
            "  chosen origin   = [{:.3}, {:.3}, {:.3}]",
            origin2.x, origin2.y, origin2.z
        );
        println!(
            "  chosen normal   = [{:.3}, {:.3}, {:.3}]",
            normal2.x, normal2.y, normal2.z
        );
        println!(
            "  views           = {:?}",
            drawing2
                .views
                .iter()
                .map(|v| v.name.as_str())
                .collect::<Vec<_>>()
        );
        println!(
            "  section         = {}",
            if !drawing2.sections.is_empty() {
                "SOME"
            } else {
                "NONE"
            }
        );

        // No regression on the path that already worked: same origin, and the
        // section still lands.
        assert!(
            origin2.x.abs() < 1e-6 && origin2.y.abs() < 1e-6,
            "drilled flange plane origin moved off the axis: [{:.3}, {:.3}, {:.3}]",
            origin2.x,
            origin2.y,
            origin2.z
        );
        assert!(
            !drawing2.sections.is_empty()
                && drawing2.views.iter().any(|v| v.name.contains("SECTION")),
            "the drilled flange sectioned before this change and must still do so; \
             views were {:?}",
            drawing2
                .views
                .iter()
                .map(|v| v.name.as_str())
                .collect::<Vec<_>>()
        );
        let _ = normal2;
    }

    #[test]
    fn box_front_view_dimensions_match_built_and_project_true_length() {
        // Box 40(X) × 30(Y) × 20(Z). Front view (camera +Y) shows X→right,
        // Z→up. So the X(40) and Z(20) extents read at TRUE projected length;
        // the Y(30) extent projects edge-on (depth) → near-zero span.
        let mut m = BRepModel::new();
        let b = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 30.0, 20.0)
            .expect("box"));
        let dims = auto_dimensions(&m, b, ProjectionType::Front);
        assert!(has(&dims, "extent", 40.0), "X extent present: {dims:?}");
        assert!(has(&dims, "extent", 30.0), "Y extent present");
        assert!(has(&dims, "extent", 20.0), "Z extent present");

        // Built == drawn: the X extent projects to a ~40mm span in Front.
        let x = dims
            .iter()
            .find(|d| d.kind == "extent" && (d.value - 40.0).abs() < 1e-3)
            .expect("X extent");
        assert!(
            (x.projected_span() - 40.0).abs() < 1e-6,
            "X span {} != 40",
            x.projected_span()
        );
        // The Y (depth) extent projects edge-on in Front → ~0 span.
        let y = dims
            .iter()
            .find(|d| d.kind == "extent" && (d.value - 30.0).abs() < 1e-3)
            .expect("Y extent");
        assert!(
            y.projected_span() < 1e-6,
            "Y depth should project edge-on, got {}",
            y.projected_span()
        );

        // visible_dimensions drops the edge-on Y extent.
        let vis = visible_dimensions(&m, b, ProjectionType::Front, 1.0);
        assert!(has(&vis, "extent", 40.0) && has(&vis, "extent", 20.0));
        assert!(
            !has(&vis, "extent", 30.0),
            "edge-on Y extent dropped from Front"
        );
    }

    #[test]
    fn standard_drawing_renders_a_dimensioned_svg() {
        let mut m = BRepModel::new();
        let b = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 30.0, 20.0)
            .expect("box"));
        let dwg = standard_drawing(
            &m,
            b,
            uuid::Uuid::nil(),
            super::super::types::SheetSize::A3,
            1.0,
        )
        .expect("standard drawing");
        assert_eq!(dwg.views.len(), 3, "front/top/right");

        // After dedup, each extent value appears EXACTLY once sheet-wide.
        // A plain box (no cylinders) has three extents: X=40, Y=30, Z=20.
        // Each shows in the view where it has its best (largest) projected span,
        // which for a box at the standard layout is: FRONT (X+Z), TOP (Y).
        // Some views may have zero callouts after dedup — that is correct.
        let sheet_dims: Vec<&Dimension2d> = dwg.views.iter().flat_map(|v| &v.dimensions).collect();
        let count = |kind: &str, val: f64| {
            sheet_dims
                .iter()
                .filter(|d| d.kind == kind && (d.value - val).abs() < 1e-3)
                .count()
        };
        assert_eq!(count("extent", 40.0), 1, "X=40 once sheet-wide");
        assert_eq!(count("extent", 30.0), 1, "Y=30 once sheet-wide");
        assert_eq!(count("extent", 20.0), 1, "Z=20 once sheet-wide");

        let svg = crate::drawing::render_drawing_svg(&dwg);
        // The drawing carries ISO dimension lines (offset, with arrowheads)
        // and the EXACT values — 40 / 30 / 20 each appear in the SVG ink,
        // printed without trailing zeros (ISO 129-1).
        assert!(svg.contains("dim-line"), "dimension lines rendered");
        assert!(svg.contains("dim-arrow"), "dimension arrowheads rendered");
        assert!(svg.contains(">40<"), "40mm extent value drawn");
        assert!(svg.contains(">30<"), "30mm extent value drawn");
        assert!(svg.contains(">20<"), "20mm extent value drawn");
    }

    #[test]
    fn bored_plate_diameter_callout_is_built_and_recoverable() {
        let mut m = BRepModel::new();
        let plate = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(50.0, 50.0, 16.0)
            .expect("plate"));
        let bore = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -20.0), Vector3::Z, 10.0, 80.0)
            .expect("bore"));
        let part = crate::operations::boolean::boolean_operation(
            &mut m,
            plate,
            bore,
            crate::operations::boolean::BooleanOp::Difference,
            crate::operations::boolean::BooleanOptions::default(),
        )
        .expect("bore");
        // Top view (camera +Z) shows the Ø20 bore across its full diameter.
        let dims = auto_dimensions(&m, part, ProjectionType::Top);
        let dia = dims
            .iter()
            .find(|d| d.kind == "diameter" && (d.value - 20.0).abs() < 1e-3)
            .expect("Ø20 bore callout");
        assert!(
            (dia.projected_span() - 20.0).abs() < 1e-6,
            "Ø20 spans 20mm in Top"
        );
        assert!(
            !dia.entities.is_empty(),
            "diameter callout names its face (recoverable)"
        );
        assert!(
            dia.label.contains("20"),
            "label carries the value: {}",
            dia.label
        );
    }

    /// Build the shared 40×40×10 plate-with-Ø5-bore fixture used by the dedup
    /// tests. A 2.5-radius (Ø5) cylinder drilled Z-axis through a 40×40×10
    /// plate.
    fn bored_plate_5mm() -> (crate::primitives::topology_builder::BRepModel, SolidId) {
        let mut m = BRepModel::new();
        let plate = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 10.0)
            .expect("plate"));
        let bore = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -6.0), Vector3::Z, 2.5, 12.0)
            .expect("bore"));
        let part = crate::operations::boolean::boolean_operation(
            &mut m,
            plate,
            bore,
            crate::operations::boolean::BooleanOp::Difference,
            crate::operations::boolean::BooleanOptions::default(),
        )
        .expect("drill");
        (m, part)
    }

    /// SLICE 1 GATE (campaign #55): a fully-built standard sheet of a bored
    /// plate must carry the restored provenance — the world SECTION plane, a
    /// hatch/outline SPLIT on the section view, and the reference datum on
    /// position callouts. Pre-#55 all three were computed then discarded.
    ///
    /// Mutation proof: reverting `attach_section_view`'s `drawing.sections.push(…)`
    /// write drops the plane (→ RED on `section.is_some()`); reverting the
    /// section_view outline/hatch split leaves `hatch_polylines` empty (→ RED).
    #[test]
    fn built_sheet_carries_section_hatch_and_datum_provenance() {
        let (m, part) = bored_plate_5mm();
        let drawing = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("auto sheet");

        // Section semantics: the world cutting plane is stored (not just the
        // view-space ink), with a valid section-view index.
        let sec = drawing
            .sections
            .first()
            .map(|s| s.plane)
            .expect("SECTION A-A world plane must be stored");
        assert!(
            sec.section_view_idx < drawing.views.len(),
            "section_view_idx must index a real view"
        );
        assert!(
            sec.normal.iter().any(|c| c.abs() > 0.5),
            "cutting-plane normal must be a real direction: {:?}",
            sec.normal
        );

        // Outline / hatch split: the section view carries hatch polylines in the
        // dedicated vec, separate from the cut outline in `polylines`.
        let sec_view = &drawing.views[sec.section_view_idx];
        assert!(
            !sec_view.hatch_polylines.is_empty(),
            "section view must carry a separated hatch"
        );
        assert!(
            !sec_view.polylines.is_empty(),
            "section view must still carry the cut outline in polylines"
        );

        // Datum provenance: the bore's position callouts carry their reference
        // datum (the part-corner), no longer only a layout marker.
        let has_datum_position = drawing.views.iter().any(|v| {
            v.dimensions
                .iter()
                .any(|d| d.kind == "position" && d.datum.is_some())
        });
        assert!(
            has_datum_position,
            "a position callout must carry its reference datum"
        );

        // Structured readback sources exist on the sheet.
        assert_eq!(
            drawing.document_unit,
            m.document_unit(),
            "sheet document_unit mirrors the model"
        );
        assert!(
            drawing.stated_tolerance().is_none(),
            "no general tolerance until a person states one"
        );
    }

    #[test]
    fn same_view_equal_value_parallel_same_interval_collapses_to_one() {
        // Plate 40×40×10 with one Ø5 through-bore: FRONT shows the Z extent
        // (10.00) AND the bore length (10.00) — same value, both vertical,
        // same z-interval. Exactly one must survive, and it is the extent.
        let (m, part) = bored_plate_5mm();
        let mut dwg = standard_drawing(
            &m,
            part,
            uuid::Uuid::nil(),
            super::super::types::SheetSize::A3,
            1.0,
        )
        .expect("sheet");
        dedup_dimensions_global(&mut dwg);
        let front = dwg.views.iter().find(|v| v.name == "FRONT").expect("front");
        let tens: Vec<_> = front
            .dimensions
            .iter()
            .filter(|d| (d.value - 10.0).abs() < 1e-6)
            .collect();
        assert_eq!(tens.len(), 1, "one 10.00 in FRONT, got {tens:?}");
        assert_eq!(tens[0].kind, "extent", "the envelope extent wins the tie");
    }

    #[test]
    fn cross_view_diameter_survives_only_in_axial_view() {
        // The bore's Ø5 reads in TOP (axial view: camera −Z ∥ bore axis Z,
        // hole shows as a true circle) and in FRONT (rectangle). It must
        // survive ONLY in TOP.
        let (m, part) = bored_plate_5mm();
        let mut dwg = standard_drawing(
            &m,
            part,
            uuid::Uuid::nil(),
            super::super::types::SheetSize::A3,
            1.0,
        )
        .expect("sheet");
        dedup_dimensions_global(&mut dwg);
        let in_view = |name: &str| {
            dwg.views
                .iter()
                .find(|v| v.name == name)
                .map(|v| {
                    v.dimensions
                        .iter()
                        .any(|d| d.kind == "diameter" && (d.value - 5.0).abs() < 1e-6)
                })
                .unwrap_or(false)
        };
        assert!(in_view("TOP"), "Ø5 dimensioned in its circle view");
        assert!(!in_view("FRONT"), "Ø5 not repeated in FRONT");
        assert!(!in_view("RIGHT"), "Ø5 not repeated in RIGHT");
    }
}

#[cfg(test)]
mod raster_tessellation_tests {
    use super::*;

    /// The shaded pictorial is meshed at the picture's own resolution: on a
    /// 130 mm part drawn into a 204 x 640 pixel cell one pixel covers about
    /// 0.2 mm, so the chord is half that and an edge may run 8 pixels -- not
    /// the kernel's 0.1 mm edge cap, which cut every fillet into strips. A
    /// tiny part drawn large keeps the finer default.
    #[test]
    fn the_pictorial_is_meshed_no_finer_than_its_pixels() {
        let big = super::super::types::ViewExtent {
            min_x: 0.0,
            min_y: 0.0,
            max_x: 40.0,
            max_y: 130.0,
        };
        let (w, h) = (204, 640);
        let per_px = (40.0 / w as f64).max(130.0 / h as f64);
        let p = raster_tessellation(big, w, h);
        assert!(
            (p.chord_tolerance - 0.5 * per_px).abs() < 1e-12,
            "chord {}",
            p.chord_tolerance
        );
        assert!(
            (p.max_edge_length - 8.0 * per_px).abs() < 1e-12,
            "edge {}",
            p.max_edge_length
        );

        let tiny = super::super::types::ViewExtent {
            min_x: 0.0,
            min_y: 0.0,
            max_x: 0.5,
            max_y: 0.5,
        };
        let fine = crate::tessellation::TessellationParams::default();
        let q = raster_tessellation(tiny, 640, 640);
        assert_eq!(
            q.chord_tolerance, fine.chord_tolerance,
            "a tiny part keeps the fine chord"
        );
        assert_eq!(
            q.max_edge_length, fine.max_edge_length,
            "and the fine edge cap"
        );
    }

    /// The shaded pictorial the sheet draws is the one meshed this way: the
    /// production render reads its tessellation from `raster_tessellation`.
    #[test]
    fn the_sheet_pictorial_render_uses_the_pixel_tessellation() {
        // A Windows checkout (core.autocrlf) has CRLF line ends: read the
        // source with LF ends, or the splits below find nothing.
        let src = include_str!("dimensioning.rs").replace("\r\n", "\n");
        let production = src
            .split("\n#[cfg(test)]\nmod ")
            .next()
            .expect("split always yields a first element");
        let start = production
            .find("fn shaded_iso_raster(")
            .expect("shaded_iso_raster is defined");
        let body = &production[start..];
        let body = &body[..body.find("\n}\n").expect("its body ends")];
        assert!(
            body.contains("tessellation: raster_tessellation(iso_extent, px_w, px_h)"),
            "the pictorial render must mesh at its own pixel size"
        );
    }
}

#[cfg(test)]
pub(crate) mod dimension_find_counter {
    use super::*;

    thread_local! {
        /// Calls of [`visible_dimensions`] on this thread.
        pub(super) static FINDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// Extractions of the drafting dimension table on this thread.
        pub(crate) static TABLES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// Plain (no hidden-line) projections of a solid's edges on this thread.
        pub(crate) static PROJECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// A sheet projects each view's edges once, in the plan (to size the
    /// paper); the drawn views keep that extent and draw their line work by
    /// hidden-line removal alone. (Pass 2 used to project every edge of every
    /// view again, only to replace the result: ~0.7 s a view on part 109.)
    #[test]
    fn a_sheet_projects_each_view_once() {
        use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};
        let mut model = BRepModel::new();
        let solid = match TopologyBuilder::new(&mut model)
            .create_box_3d(60.0, 40.0, 20.0)
            .expect("box")
        {
            GeometryId::Solid(s) => s,
            other => panic!("a box is a solid: {other:?}"),
        };
        PROJECTIONS.with(|c| c.set(0));
        let plan = plan_sheet(
            &model,
            solid,
            uuid::Uuid::nil(),
            super::super::types::ProjectionAngle::default(),
            None,
        )
        .expect("plan");
        assert_eq!(
            PROJECTIONS.with(|c| c.get()),
            4,
            "the plan projects the four views"
        );
        let mut built = Vec::new();
        let sheet = build_sheet(
            &model,
            solid,
            uuid::Uuid::nil(),
            super::super::types::ProjectionAngle::default(),
            &plan,
            SheetChoice::Auto(super::super::types::SheetOrientation::Landscape),
            &mut built,
        )
        .expect("sheet");
        assert_eq!(
            PROJECTIONS.with(|c| c.get()),
            4,
            "drawing the views projects none again"
        );
        for (view, extent) in sheet.views.iter().zip(&plan.extents) {
            let e = &view.extent;
            assert_eq!(
                (e.min_x, e.min_y, e.max_x, e.max_y),
                (extent.min_x, extent.min_y, extent.max_x, extent.max_y),
                "{} keeps the plan's extent",
                view.name
            );
        }
    }

    /// A sheet search extracts the part's dimension table ONCE: the plan
    /// finds the part's features and every view, and every sheet's tail,
    /// reads them. (It used to extract it for each of the three views, again
    /// for the plan's lanes and again in each sheet's tail: about 2 s each on
    /// part 109.)
    #[test]
    fn a_sheet_search_extracts_the_dimension_table_once() {
        use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};
        let mut model = BRepModel::new();
        let solid = match TopologyBuilder::new(&mut model)
            .create_box_3d(60.0, 40.0, 20.0)
            .expect("box")
        {
            GeometryId::Solid(s) => s,
            other => panic!("a box is a solid: {other:?}"),
        };
        TABLES.with(|c| c.set(0));
        let plan = plan_sheet(
            &model,
            solid,
            uuid::Uuid::nil(),
            super::super::types::ProjectionAngle::default(),
            None,
        )
        .expect("plan");
        let mut built = Vec::new();
        for orientation in [
            super::super::types::SheetOrientation::Landscape,
            super::super::types::SheetOrientation::Portrait,
        ] {
            build_sheet(
                &model,
                solid,
                uuid::Uuid::nil(),
                super::super::types::ProjectionAngle::default(),
                &plan,
                SheetChoice::Auto(orientation),
                &mut built,
            )
            .expect("sheet");
        }
        assert_eq!(TABLES.with(|c| c.get()), 1, "one extraction for the search");
    }

    /// A sheet finds each dimensioned view's dimensions once: the plan finds
    /// them to size the sheet and the drawn views reuse them; the pictorial
    /// finds none. (Pass 2 used to find all four views' again, the
    /// pictorial's only to throw them away: about 12 s of part 109's sheet.)
    #[test]
    fn a_sheet_finds_each_views_dimensions_once() {
        use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};
        let mut model = BRepModel::new();
        let solid = match TopologyBuilder::new(&mut model)
            .create_box_3d(60.0, 40.0, 20.0)
            .expect("box")
        {
            GeometryId::Solid(s) => s,
            other => panic!("a box is a solid: {other:?}"),
        };
        FINDS.with(|c| c.set(0));
        let plan = plan_sheet(
            &model,
            solid,
            uuid::Uuid::nil(),
            super::super::types::ProjectionAngle::default(),
            None,
        )
        .expect("plan");
        assert_eq!(
            FINDS.with(|c| c.get()),
            3,
            "the plan finds the three views'"
        );
        let mut built = Vec::new();
        let sheet = build_sheet(
            &model,
            solid,
            uuid::Uuid::nil(),
            super::super::types::ProjectionAngle::default(),
            &plan,
            SheetChoice::Auto(super::super::types::SheetOrientation::Landscape),
            &mut built,
        )
        .expect("sheet");
        assert!(
            sheet.views.iter().any(|v| !v.dimensions.is_empty()),
            "the drawn views carry the plan's dimensions"
        );
        assert_eq!(
            FINDS.with(|c| c.get()),
            3,
            "drawing the views finds none again"
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
pub(crate) mod true_length_tests {
    use super::*;
    use crate::readable::DimensionRecord;

    /// A length of `value` measured along `dir` (world), centred at the
    /// origin: what a feature of a polar pattern yields at its own angle.
    pub(crate) fn record(id: &str, kind: &str, value: f64, dir: [f64; 3]) -> DimensionRecord {
        DimensionRecord {
            id: id.to_string(),
            kind: kind.to_string(),
            value,
            unit: "mm".to_string(),
            label: format!("{value}"),
            entities: vec![1, 2],
            anchor: [0.0, 0.0, 5.0],
            direction: dir,
            axis: None,
            pid: Some(format!("pid-{id}")),
            datum: None,
        }
    }

    /// A slot wall pair 60 degrees round from X (a 12-fold pattern's
    /// instance, CADGenBench 109's "5.5" and "6"): FRONT (looking along Y)
    /// would draw its 6 three millimetres long. It is offered in no principal
    /// view (RIGHT: 5.2 long; TOP: drawn along its horizontal, 3 long).
    ///
    /// TOP, square to the pair's direction, offers it as an ALIGNED
    /// dimension.
    ///
    /// Mutation: drop the true-length rule from `candidates_from_records` ->
    /// FRONT offers the 6 drawn 3.0 long -> RED. Drop `draws_aligned` from
    /// it -> TOP offers nothing -> RED.
    #[test]
    fn a_view_offers_a_length_only_at_its_true_length() {
        let model = BRepModel::new();
        let c = 60f64.to_radians();
        let oblique = || vec![record("w", "length", 6.0, [c.cos(), c.sin(), 0.0])];
        let front = candidates_from_records(&model, oblique(), ProjectionType::Front, 0.5);
        assert!(front.is_empty(), "FRONT offers {front:?}");
        let right = candidates_from_records(&model, oblique(), ProjectionType::Right, 0.5);
        assert!(right.is_empty(), "RIGHT offers {right:?}");
        // In TOP the wall pair lies in the plane: drawn along the view's
        // horizontal it would be 3 long, so TOP offers it ALIGNED (ISO
        // 129-1), its line 6 long along its own direction.
        let top = candidates_from_records(&model, oblique(), ProjectionType::Top, 0.5);
        assert_eq!(top.len(), 1, "TOP offers it aligned: {top:?}");
        assert!(draws_aligned(&top[0]) && !shows_true_length(&top[0]));
        // An along-X length reads true in FRONT, as before.
        let square = candidates_from_records(
            &model,
            vec![record("x", "length", 6.0, [1.0, 0.0, 0.0])],
            ProjectionType::Front,
            0.5,
        );
        assert_eq!(square.len(), 1);
    }

    /// Two records of one aligned span (CADGenBench 103: two "12.49" at 45
    /// degrees over the same extension lines) are stated once in a view;
    /// the same number over another span is a second statement.
    ///
    /// Mutation: skip aligned spans in the same-view dedup -> both "12.49"
    /// stay -> RED.
    #[test]
    fn one_aligned_span_is_stated_once() {
        let model = BRepModel::new();
        let c = 45f64.to_radians();
        let dir = [c.cos(), c.sin(), 0.0];
        let mut twin = record("w2", "length", 12.49, dir);
        twin.entities = vec![3, 4];
        let mut elsewhere = record("w3", "length", 12.49, dir);
        elsewhere.entities = vec![5, 6];
        elsewhere.anchor = [30.0, 0.0, 5.0];
        let records = vec![record("w1", "length", 12.49, dir), twin, elsewhere];
        let mut v = super::super::projection::project_solid_view_shell(
            super::super::types::ViewSource::Part {
                part_id: uuid::Uuid::nil(),
                solid_id: 0,
            },
            ProjectionType::Top,
            "TOP".to_string(),
            [100.0, 100.0],
            1.0,
        );
        v.dimensions = candidates_from_records(&model, records, ProjectionType::Top, 0.5);
        assert_eq!(v.dimensions.len(), 3, "fixture: all three drawn aligned");
        let mut d = super::super::types::Drawing::new("twins", super::super::types::SheetSize::A3);
        d.add_view(v);
        dedup_dimensions_global(&mut d);
        let mut ids: Vec<&str> = d.views[0]
            .dimensions
            .iter()
            .map(|x| x.id.as_str())
            .collect();
        ids.sort();
        assert_eq!(ids, ["w1", "w3"]);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod pattern_length_tests {
    use super::*;
    use crate::readable::DimensionRecord;

    /// A slot width of 6 at angle `deg` round the Z axis: its anchor on a
    /// 40 mm radius at z = 5, measured across the slot (tangentially).
    fn slot(i: usize, deg: f64) -> DimensionRecord {
        let a = deg.to_radians();
        DimensionRecord {
            id: format!("s{i}"),
            kind: "length".to_string(),
            value: 6.0,
            unit: "mm".to_string(),
            label: "L 6".to_string(),
            entities: vec![100 + 2 * i as u32, 101 + 2 * i as u32],
            anchor: [40.0 * a.cos(), 40.0 * a.sin(), 5.0],
            direction: [-a.sin(), a.cos(), 0.0],
            axis: None,
            pid: Some(format!("pid-s{i}")),
            datum: None,
        }
    }

    fn round_about_z() -> super::super::round_part::RoundPartCallouts {
        super::super::round_part::RoundPartCallouts {
            axis: [0.0, 0.0, 1.0],
            centre: [0.0, 0.0, 0.0],
            ref_dir: [1.0, 0.0, 0.0],
            outer_diameter: 100.0,
            coaxial_bore_faces: Vec::new(),
            coaxial_faces: Vec::new(),
            coaxial_cone_faces: Vec::new(),
            bolt_circles: Vec::new(),
        }
    }

    /// A sheet whose views carry the instances each one draws true (the
    /// candidates of FRONT, TOP and RIGHT): the on-axis ones.
    fn sheet_of(records: &[DimensionRecord]) -> super::super::types::Drawing {
        let model = BRepModel::new();
        let mut d =
            super::super::types::Drawing::new("pattern", super::super::types::SheetSize::A3);
        for p in [
            ProjectionType::Front,
            ProjectionType::Top,
            ProjectionType::Right,
        ] {
            let mut v = super::super::projection::project_solid_view_shell(
                super::super::types::ViewSource::Part {
                    part_id: uuid::Uuid::nil(),
                    solid_id: 0,
                },
                p,
                format!("{p:?}"),
                [100.0, 100.0],
                1.0,
            );
            v.dimensions = candidates_from_records(&model, records.to_vec(), p, 0.5);
            d.add_view(v);
        }
        d
    }

    /// Twelve slots of one width round the part axis, 30 degrees apart: the
    /// four on a world axis are drawn true, the eight between are not
    /// (CADGenBench 109's 12-fold pattern). Their width is stated ONCE, as
    /// "12x 6", naming all twelve; no other view repeats it.
    ///
    /// Mutation: skip `count_pattern_lengths` -> four separate "6"s and
    /// eight stated nowhere -> RED.
    #[test]
    fn a_polar_pattern_states_its_width_once_with_its_count() {
        let records: Vec<DimensionRecord> = (0..12).map(|i| slot(i, 30.0 * i as f64)).collect();
        let mut d = sheet_of(&records);
        let drawn: usize = d.views.iter().map(|v| v.dimensions.len()).sum();
        assert!(
            drawn >= 2,
            "fixture: the on-axis instances are drawn true ({drawn})"
        );
        count_pattern_lengths(&records, Some(&round_about_z()), &mut d);
        let sixes: Vec<&Dimension2d> = d
            .views
            .iter()
            .flat_map(|v| &v.dimensions)
            .filter(|x| x.kind == "length")
            .collect();
        assert_eq!(sixes.len(), 1, "stated once: {sixes:?}");
        assert_eq!(sixes[0].members.len(), 12, "naming all twelve");
        assert!(
            sixes[0].label.starts_with(&count_prefix(12)),
            "{}",
            sixes[0].label
        );
        let named: std::collections::HashSet<&String> = sixes[0].members.iter().collect();
        for r in &records {
            assert!(named.contains(&record_identity(r)), "{} is a member", r.id);
        }
    }

    /// The pattern repeated in rows along the axis (CADGenBench 109: twelve
    /// pockets at each of five stations). In FRONT and RIGHT the rows' on-axis
    /// widths cover one interval, so the sheet's dedup keeps one of them, and
    /// only one row had an instance stated: the other rows' oblique copies
    /// were named by nothing and owed (32 on 109). Every row is named by the
    /// one statement.
    ///
    /// Mutation: group by station again -> the second row is named by
    /// nothing -> RED.
    #[test]
    fn a_polar_pattern_in_rows_along_the_axis_is_stated_once() {
        let records: Vec<DimensionRecord> = (0..24)
            .map(|i| {
                let mut r = slot(i, 30.0 * (i % 12) as f64);
                r.id = format!("s{i}");
                if i >= 12 {
                    r.anchor[2] = 13.0;
                }
                r
            })
            .collect();
        let mut d = sheet_of(&records);
        // As the sheet does: one statement per interval in each view.
        dedup_dimensions_global(&mut d);
        count_pattern_lengths(&records, Some(&round_about_z()), &mut d);
        let named: std::collections::HashSet<String> = d
            .views
            .iter()
            .flat_map(|v| &v.dimensions)
            .filter(|x| x.kind == "length")
            .flat_map(|x| {
                if x.members.is_empty() {
                    vec![dimension_identity(x)]
                } else {
                    x.members.clone()
                }
            })
            .collect();
        for r in &records {
            assert!(
                named.contains(&record_identity(r)),
                "{} (z = {}) is stated",
                r.id,
                r.anchor[2]
            );
        }
        let statements = d
            .views
            .iter()
            .flat_map(|v| &v.dimensions)
            .filter(|x| x.kind == "length")
            .count();
        assert_eq!(statements, 1, "stated once");
    }

    /// Twelve equal widths that are NOT one pattern -- at different radii --
    /// are twelve places on the part: nothing is counted.
    #[test]
    fn equal_lengths_off_one_pattern_are_not_counted() {
        let records: Vec<DimensionRecord> = (0..12)
            .map(|i| {
                let mut r = slot(i, 30.0 * i as f64);
                let k = 1.0 + 0.05 * i as f64;
                r.anchor = [r.anchor[0] * k, r.anchor[1] * k, r.anchor[2]];
                r
            })
            .collect();
        let mut d = sheet_of(&records);
        let before: usize = d.views.iter().map(|v| v.dimensions.len()).sum();
        count_pattern_lengths(&records, Some(&round_about_z()), &mut d);
        let after: usize = d.views.iter().map(|v| v.dimensions.len()).sum();
        assert_eq!(before, after);
        assert!(d
            .views
            .iter()
            .flat_map(|v| &v.dimensions)
            .all(|x| x.members.is_empty()));
    }
}

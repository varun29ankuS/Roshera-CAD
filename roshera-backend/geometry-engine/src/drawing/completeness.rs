//! What the model has that the sheet does not dimension.
//!
//! The layout does not place every dimension a view carries (a dimension
//! with no room is left off rather than printed over a view), equal features
//! are stated once with their count, and a person can take a dimension off
//! the sheet. None of those may make the sheet LOOK complete.
//!
//! [`dimension_omissions`] walks the LIVE model -- the same dimension table
//! every view is built from, before any thinning -- and reports every
//! dimension that no view of the sheet states. It does not trust anything the
//! sheet says about itself: a sheet built before this accounting existed, or
//! one whose dimension was deleted from the stored record, is caught the same
//! way as one the selection thinned a minute ago.
//!
//! An omission is one of two things in the certificate
//! ([`super::sheet_certificate`]):
//!
//! * **not dimensioned** -- nobody decided it; the sheet is not complete;
//! * **waived** -- a named person suppressed that dimension
//!   ([`super::dimension_edit::Waiver`]); listed, with the name, and the
//!   sheet is complete only in the sense that every gap is signed for.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::dimension_edit::Waiver;
use super::dimensioning::{
    candidates_from_records, convention_records, dimension_identity as identity, Dimension2d,
};
use super::layout::compute_layout;
use super::types::{Drawing, ProjectionType, ViewSource};
use crate::primitives::topology_builder::BRepModel;

/// Why a dimension the model has is not on the sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OmissionReason {
    /// No longer produced: the automatic sheet used to drop every angle of a
    /// view that had more than two. Kept so stored certificates still parse.
    AngleClutter,
    /// No longer produced: equal values used to be collapsed with no count.
    /// Equal features are now counted on one callout and are stated, not
    /// omitted. Kept so stored certificates still parse.
    MergedWithEqualValue,
    /// No longer produced: a view used to keep five diameters. Kept so
    /// stored certificates still parse.
    DiameterLimit,
    /// No longer produced: a view used to keep eight dimensions. Kept so
    /// stored certificates still parse.
    ViewLimit,
    /// The view carries the dimension (itself, or inside a counted callout)
    /// but the layout does not draw it: there was no room for it clear of
    /// the other views, or it was moved off the sheet.
    NotPlaced,
    /// A person took it off the sheet.
    Suppressed,
    /// It is on no view, and no rule above explains why (the sheet's stored
    /// record was changed, or the view that showed it was removed).
    NotOnSheet,
    /// A length, location or extent that no principal view draws at its true
    /// length: it is measured along no world axis, and in every view its line
    /// (drawn along the view's horizontal or vertical) would be shorter than
    /// the value it states. It is not drawn foreshortened (CADGenBench 109's
    /// "5.5" spanned 2.75 mm); an aligned dimension or an auxiliary view
    /// would state it.
    NotTrueLengthInAnyView,
    /// A slanted flat face with no sharp corner to dimension to, or leaning to
    /// all three axes ([`super::slants::unstated_slants`]): no rule places it,
    /// so a person or an agent has to say how.
    SlantNotPlaced,
}

impl OmissionReason {
    /// The reason in words, for the certificate line.
    pub fn text(self) -> &'static str {
        match self {
            OmissionReason::AngleClutter => "more than two angles in the view",
            OmissionReason::MergedWithEqualValue => "another dimension of the same value was kept",
            OmissionReason::DiameterLimit => "more diameters than the view keeps",
            OmissionReason::ViewLimit => "more dimensions than the view keeps",
            OmissionReason::NotPlaced => "no room on the sheet to draw it",
            OmissionReason::Suppressed => "suppressed",
            OmissionReason::NotOnSheet => "on no view of the sheet",
            OmissionReason::NotTrueLengthInAnyView => {
                "no principal view draws it at true length (needs an aligned dimension or an auxiliary view)"
            }
            OmissionReason::SlantNotPlaced => {
                "a slanted face with no sharp corner to measure it from (add the dimension that places it)"
            }
        }
    }
}

/// One dimension of the model that no view of the sheet states.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DimensionOmission {
    /// The view it would be read in (`"FRONT"`).
    pub view: String,
    /// Index into `Drawing::views` of that view, when the sheet has it.
    pub owner_view: Option<usize>,
    /// The dimension's durable key: what a suppression of it is recorded
    /// under. `None` when its faces carry no persistent id.
    pub key: Option<String>,
    /// `"diameter"`, `"angle"`, `"length"`, ...
    pub kind: String,
    /// The label it would be inked with.
    pub label: String,
    pub value: f64,
    pub unit: String,
    /// B-Rep face ids it spans.
    pub entities: Vec<u32>,
    /// Durable dimension id, when it has one.
    pub pid: Option<String>,
    pub reason: OmissionReason,
    /// Who suppressed it, when someone did: a person's signed waiver, or a
    /// suppression awaiting a person ([`Waiver::awaiting_person`]).
    pub waiver: Option<Waiver>,
}

impl DimensionOmission {
    /// A person signed for leaving it off: the sheet owes it no longer. A
    /// suppression awaiting a person is still owed.
    pub fn is_waived(&self) -> bool {
        self.waiver.as_ref().is_some_and(Waiver::is_signed)
    }
}

/// The three principal directions a part is dimensioned from. A dimension is
/// owed when it reads in one of them, whichever views the sheet happens to
/// carry: removing the TOP view does not remove the obligation to state what
/// only TOP showed.
const PRINCIPAL: [(ProjectionType, &str); 3] = [
    (ProjectionType::Front, "FRONT"),
    (ProjectionType::Top, "TOP"),
    (ProjectionType::Right, "RIGHT"),
];

/// A span shorter than this in a view is edge-on there (same threshold the
/// sheet builders use).
const MIN_SPAN: f64 = 0.5;

/// `(orientation, lo, hi)` of a dimension's span in its view: the interval
/// the same-view dedup compares.
fn interval(d: &Dimension2d) -> Option<(char, f64, f64)> {
    let dx = (d.a[0] - d.b[0]).abs();
    let dy = (d.a[1] - d.b[1]).abs();
    if dx < 1e-6 && dy < 1e-6 {
        return None;
    }
    Some(if dx >= dy {
        ('H', d.a[0].min(d.b[0]), d.a[0].max(d.b[0]))
    } else {
        ('V', d.a[1].min(d.b[1]), d.a[1].max(d.b[1]))
    })
}

/// Does a dimension inked in the same view state the same number over the
/// same interval? (The same-view dedup keeps one of two such dimensions --
/// a boss's length and the part's extent over the same span.)
fn same_statement(c: &Dimension2d, inked: &[&Dimension2d]) -> bool {
    // A leader callout brackets no interval (see the same-view dedup).
    if c.kind == "radius" {
        return false;
    }
    // An aligned span is stated only by an aligned dimension over the same
    // two ends (the same-view dedup keeps one of them), never by a level or
    // upright one that happens to share its dominant interval.
    if super::dimensioning::draws_aligned(c) {
        return inked
            .iter()
            .any(|d| super::dimensioning::same_aligned_span(c, d));
    }
    let Some((oc, lo, hi)) = interval(c) else {
        return false;
    };
    inked.iter().any(|d| {
        (d.value - c.value).abs() <= 0.01
            && !super::dimensioning::draws_aligned(d)
            && interval(d)
                .is_some_and(|(od, l, h)| od == oc && (l - lo).abs() < 0.5 && (h - hi).abs() < 0.5)
    })
}

/// Every dimension of the drawn solid that no view of `drawing` states, each
/// once, attributed to the first principal view it reads in.
///
/// "Stated" means INKED: placed by the layout -- itself, or as one of the
/// equal features a counted callout ("4× R5") speaks for -- or (a bore's
/// size, depth and corner offsets) carried by a hole-table row or a hole
/// callout.
pub fn dimension_omissions(model: &BRepModel, drawing: &Drawing) -> Vec<DimensionOmission> {
    let Some(solid_id) = drawing.views.first().map(|v| {
        let ViewSource::Part { solid_id, .. } = v.source;
        solid_id
    }) else {
        return Vec::new();
    };
    if model.solids.get(solid_id).is_none() {
        // The part is gone: every fact on the sheet is already dangling, and
        // there is no model to owe a dimension to.
        return Vec::new();
    }
    let _adjacency = crate::readable::adjacency::AdjacencyCacheScope::enter(model);

    // What the sheet inks, per view.
    let layout = compute_layout(drawing);
    let mut inked_ids: Vec<HashSet<&str>> = vec![HashSet::new(); drawing.views.len()];
    for pd in &layout.dimensions {
        if let Some(set) = inked_ids.get_mut(pd.owner_view) {
            set.insert(super::layout::base_dim_id(&pd.dim_id));
        }
    }
    let inked: Vec<Vec<&Dimension2d>> = drawing
        .views
        .iter()
        .enumerate()
        .map(|(vi, v)| {
            v.dimensions
                .iter()
                .filter(|d| inked_ids[vi].contains(d.id.as_str()))
                .collect()
        })
        .collect();
    // A counted callout states every feature it names.
    let statements = |d: &Dimension2d| -> Vec<String> {
        let mut ids = d.members.clone();
        ids.push(identity(d));
        ids
    };
    // A chained location's number is its distance from the location it is
    // chained from: it states its place only while that one is stated (from
    // the datum, or by a chain that is). Take the anchor off the sheet and
    // the locations after it are owed again.
    let chain_located = chain_located(inked.iter().flatten().copied());
    let states_place = |d: &&&Dimension2d| {
        d.chain_from.is_none() || d.pid.as_deref().is_some_and(|p| chain_located.contains(p))
    };
    let mut inked_identities: HashSet<String> = inked
        .iter()
        .flatten()
        .filter(states_place)
        .flat_map(|d| statements(d))
        .collect();
    // A feature counted on the sheet into another's callout ("3× R5",
    // `counted` on the head's edit) is stated by that callout when it is
    // inked.
    {
        let counted_in = super::added_dimension::counted_members(drawing);
        let inked_keys: HashSet<&str> = inked
            .iter()
            .flatten()
            .filter_map(|d| d.key.as_deref())
            .collect();
        let by_count: Vec<String> = drawing
            .views
            .iter()
            .flat_map(|v| v.dimensions.iter())
            .filter(|d| {
                d.key
                    .as_ref()
                    .and_then(|k| counted_in.get(k))
                    .is_some_and(|head| inked_keys.contains(head.as_str()))
            })
            .flat_map(statements)
            .collect();
        inked_identities.extend(by_count);
    }
    let carried: HashSet<String> = drawing
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .flat_map(statements)
        .collect();
    let stated_bores = super::sheet_certificate::stated_bore_faces(drawing);
    // The bore locations a hole-table row or callout states, per view: they
    // are not inked as dimensions, but the sheet prints their numbers. A
    // feature coaxial with the bore (the boss it is drilled through, a
    // counterbore) has the same number over the same interval -- the
    // same-view dedup kept only one of the two -- and is located by it.
    let hole_stated: Vec<Vec<&Dimension2d>> = drawing
        .views
        .iter()
        .map(|v| {
            v.dimensions
                .iter()
                .filter(|d| {
                    d.kind == "position"
                        && !d.entities.is_empty()
                        && d.entities.iter().all(|f| stated_bores.contains(f))
                })
                .collect()
        })
        .collect();
    let section_view = drawing.section.as_ref().map(|s| s.section_view_idx);

    let records = convention_records(model, solid_id);
    let mut covered: HashSet<String> = HashSet::new();
    // (identity, candidate, view name, view index)
    let mut missing: Vec<(String, Dimension2d, &str, Option<usize>)> = Vec::new();
    for (projection, name) in PRINCIPAL {
        let owner = drawing.views.iter().enumerate().position(|(i, v)| {
            v.projection == projection && v.shaded_raster.is_none() && Some(i) != section_view
        });
        let candidates = candidates_from_records(model, records.clone(), projection, MIN_SPAN);
        // The locations this view owes that a chain states, as they read
        // from the datum: a location that states the same place is stated
        // by the chain too (`chain_covers`).
        let chained: Vec<Dimension2d> = candidates
            .iter()
            .filter(|c| c.pid.as_deref().is_some_and(|p| chain_located.contains(p)))
            .cloned()
            .collect();
        let inked_here: &[&Dimension2d] = owner
            .and_then(|i| inked.get(i))
            .map_or(&[][..], |v| v.as_slice());
        for c in candidates {
            let id = identity(&c);
            // A bore's size, depth and corner offsets are stated by its
            // hole-table row or callout.
            let by_hole_statement = !c.entities.is_empty()
                && matches!(
                    c.kind.as_str(),
                    "diameter" | "radius" | "length" | "position"
                )
                && c.entities.iter().all(|f| stated_bores.contains(f));
            let hole_stated_here: &[&Dimension2d] = owner
                .and_then(|i| hole_stated.get(i))
                .map_or(&[][..], |v| v.as_slice());
            let by_chain = chain_covers(&c, &chained);
            if inked_identities.contains(&id)
                || by_chain
                || by_hole_statement
                || same_statement(&c, inked_here)
                || same_statement(&c, hole_stated_here)
            {
                covered.insert(id);
            } else {
                missing.push((id, c, name, owner));
            }
        }
    }

    // A length no principal view draws true is a candidate of none, so the
    // loop above never sees it: owe it here, with its reason, rather than
    // read the sheet complete without it.
    // A pattern instance a counted callout names ("12× 6",
    // `count_pattern_lengths`) is stated by it.
    let mut oblique: Vec<(String, Dimension2d)> = true_length_in_no_view(model, &records)
        .into_iter()
        .filter(|(id, _)| !covered.contains(id) && !inked_identities.contains(id))
        .collect();
    oblique.sort_by(|a, b| a.0.cmp(&b.0));

    let mut reported: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for (id, c) in oblique {
        if !reported.insert(id.clone()) {
            continue;
        }
        let waiver = c
            .key
            .as_ref()
            .and_then(|k| drawing.dimension_edits.get(k))
            .and_then(|e| e.suppressed.clone());
        out.push(DimensionOmission {
            view: "no principal view".to_string(),
            owner_view: None,
            key: c.key,
            kind: c.kind,
            label: c.label,
            value: c.value,
            unit: c.unit,
            entities: c.entities,
            pid: c.pid,
            reason: if waiver.is_some() {
                OmissionReason::Suppressed
            } else if carried.contains(&id) {
                // Named by a counted callout the layout found no room for.
                OmissionReason::NotPlaced
            } else {
                OmissionReason::NotTrueLengthInAnyView
            },
            waiver,
        });
    }
    for (id, c, name, owner) in missing {
        if covered.contains(&id) || !reported.insert(id.clone()) {
            continue;
        }
        let waiver = c
            .key
            .as_ref()
            .and_then(|k| drawing.dimension_edits.get(k))
            .and_then(|e| e.suppressed.clone());
        let reason = if waiver.is_some() {
            OmissionReason::Suppressed
        } else {
            if carried.contains(&id) {
                OmissionReason::NotPlaced
            } else {
                OmissionReason::NotOnSheet
            }
        };
        out.push(DimensionOmission {
            view: name.to_string(),
            owner_view: owner,
            key: c.key,
            kind: c.kind,
            label: c.label,
            value: c.value,
            unit: c.unit,
            entities: c.entities,
            pid: c.pid,
            reason,
            waiver,
        });
    }
    out.extend(slants_not_placed(
        model, solid_id, drawing, &records, &inked,
    ));
    out
}

/// The slanted faces nothing on the sheet places: owed by name, or the sheet
/// would read complete while a wall of the part has no angle and no place. An
/// angle added by hand that names the face states it.
fn slants_not_placed(
    model: &BRepModel,
    solid_id: crate::primitives::solid::SolidId,
    drawing: &Drawing,
    records: &[crate::readable::DimensionRecord],
    inked: &[Vec<&Dimension2d>],
) -> Vec<DimensionOmission> {
    let chamfered: HashSet<u32> = records
        .iter()
        .filter(|d| d.kind == "chamfer")
        .flat_map(|d| d.entities.iter().copied())
        .collect();
    let angled: HashSet<u32> = inked
        .iter()
        .flatten()
        .filter(|d| d.kind == "angle")
        .flat_map(|d| d.entities.iter().copied())
        .collect();
    let aag = crate::readable::adjacency::attributed_adjacency_graph(model, solid_id);
    super::slants::unstated_slants(model, &aag, &|f| {
        chamfered.contains(&f) || angled.contains(&f)
    })
    .into_iter()
    .map(|s| {
        // The view along the slant shows it as a line.
        let view = match s.along {
            Some(0) => "RIGHT",
            Some(1) => "FRONT",
            Some(_) => "TOP",
            None => "no principal view",
        };
        let waiver = s
            .pid
            .as_ref()
            .and_then(|k| drawing.dimension_edits.get(k))
            .and_then(|e| e.suppressed.clone());
        DimensionOmission {
            view: view.to_string(),
            owner_view: drawing.views.iter().position(|v| v.name == view),
            key: s.pid.clone(),
            kind: "angle".to_string(),
            label: format!("{:.2}\u{00B0}", s.degrees),
            value: s.degrees,
            unit: "deg".to_string(),
            entities: vec![s.face],
            pid: s.pid,
            reason: if waiver.is_some() {
                OmissionReason::Suppressed
            } else {
                OmissionReason::SlantNotPlaced
            },
            waiver,
        }
    })
    .collect()
}

/// The lengths, locations and extents of `records` that read in some
/// principal view (their line at least [`MIN_SPAN`] long) but at true length
/// in none -- neither along a view's axis nor ALIGNED in its plane
/// ([`super::dimensioning::shows_true_length_in_plane`]): each with its
/// identity, once. No principal view offers them, so the sheet can only owe
/// them -- an auxiliary view would state them.
///
/// Every principal view is read before a length is owed: a direction in one
/// view's plane is oblique in the other two and drawn aligned in that one
/// (a slot 60 degrees round is foreshortened in FRONT and RIGHT and true in
/// TOP). A length a view draws true is that view's candidate, and owed
/// through the per-view accounting when the layout finds it no room.
pub(crate) fn true_length_in_no_view(
    model: &BRepModel,
    records: &[crate::readable::DimensionRecord],
) -> Vec<(String, Dimension2d)> {
    let mut oblique: Vec<(String, Dimension2d)> = Vec::new();
    let mut drawn_true: HashSet<String> = HashSet::new();
    for (projection, _) in PRINCIPAL {
        for d in super::dimensioning::project_records(model, records.to_vec(), projection) {
            if !matches!(d.kind.as_str(), "length" | "position" | "extent")
                || d.projected_span() < MIN_SPAN
            {
                continue;
            }
            if super::dimensioning::shows_true_length_in_plane(&d) {
                drawn_true.insert(identity(&d));
                continue;
            }
            let id = identity(&d);
            if !oblique.iter().any(|(o, _)| *o == id) {
                oblique.push((id, d));
            }
        }
    }
    oblique.retain(|(id, _)| !drawn_true.contains(id));
    if super::dimensioning::draw_profile_enabled() {
        for (_, d) in &oblique {
            let along = (d.a[0] - d.b[0]).abs().max((d.a[1] - d.b[1]).abs());
            eprintln!(
                "[draw-profile]   owed, true length in no principal view: {} '{}' drawn {along:.4} for {:.4}, along {:?}, faces {:?}",
                d.kind, d.label, d.value, d.dir3, d.entities
            );
        }
    }
    oblique
}

/// The location records (by pid) a CHAIN states
/// ([`Dimension2d::chain_from`]), from the inked dimensions: a feature counts
/// as located only while its chain is inked AND the chain's anchor is itself
/// located -- from the datum, or by a chain that is (to any depth). Remove
/// the anchor and the whole chain is owed again.
pub(crate) fn chain_located<'d>(inked: impl Iterator<Item = &'d Dimension2d>) -> HashSet<&'d str> {
    let inked: Vec<&Dimension2d> = inked.collect();
    let from_datum: HashSet<&str> = inked
        .iter()
        .filter(|d| d.chain_from.is_none())
        .filter_map(|d| d.pid.as_deref())
        .collect();
    let chains: Vec<(&str, &str)> = inked
        .iter()
        .filter_map(|d| Some((d.pid.as_deref()?, d.chain_from.as_deref()?)))
        .collect();
    let mut located: HashSet<&str> = HashSet::new();
    loop {
        let before = located.len();
        for &(far, anchor) in &chains {
            if from_datum.contains(anchor) || located.contains(anchor) {
                located.insert(far);
            }
        }
        if located.len() == before {
            return located;
        }
    }
}

/// Does a CHAIN state the location `c` owes? When `c` is itself one of the
/// `chained` locations (by its record), or states the same place as one of
/// them ([`same_statement`]): two features at one location from the datum
/// are both stated by one number, and when that number becomes a chain in
/// a DETAIL view the chain states both (NIST FTC 08: faces 255 and 267 at
/// 29.91, the second reported not dimensioned once 255's moved).
fn chain_covers(c: &Dimension2d, chained: &[Dimension2d]) -> bool {
    if c.kind != "position" {
        return false;
    }
    let by_record = c
        .pid
        .as_deref()
        .is_some_and(|p| chained.iter().any(|x| x.pid.as_deref() == Some(p)));
    let refs: Vec<&Dimension2d> = chained.iter().collect();
    by_record || same_statement(c, &refs)
}

/// One line per (view, kind) for a person: `"3 angles not dimensioned on
/// FRONT"`. Waived omissions are not counted here; a suppression awaiting a
/// person is not waived, and is.
pub fn omission_summary(omissions: &[DimensionOmission]) -> Vec<String> {
    let mut groups: Vec<((&str, &str), usize)> = Vec::new();
    for o in omissions.iter().filter(|o| !o.is_waived()) {
        let key = (o.view.as_str(), o.kind.as_str());
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, n)) => *n += 1,
            None => groups.push((key, 1)),
        }
    }
    groups
        .into_iter()
        .map(|((view, kind), n)| {
            let noun = match kind {
                "diameter" => "diameter",
                "radius" => "radius",
                "angle" => "angle",
                "length" => "length",
                "extent" => "overall size",
                "position" | "location" => "location",
                "pitch" => "pitch",
                "fillet" => "fillet radius",
                "chamfer" => "chamfer",
                "hole_callout" => "hole callout",
                "pcd" => "pitch circle",
                _ => "dimension",
            };
            let plural = if n == 1 {
                noun.to_string()
            } else if noun == "radius" {
                "radii".to_string()
            } else if noun == "fillet radius" {
                "fillet radii".to_string()
            } else if noun == "pitch" {
                "pitches".to_string()
            } else {
                format!("{noun}s")
            };
            format!("{n} {plural} not dimensioned on {view}")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn location(pid: &str, chain_from: Option<&str>) -> Dimension2d {
        Dimension2d {
            id: pid.to_string(),
            kind: "position".to_string(),
            value: 1.0,
            unit: "mm".to_string(),
            label: "1".to_string(),
            a: [0.0, 0.0],
            b: [1.0, 0.0],
            entities: Vec::new(),
            axis3: None,
            dir3: None,
            pid: Some(pid.to_string()),
            datum: None,
            tolerance: None,
            key: None,
            members: Vec::new(),
            member_points: Vec::new(),
            chain_from: chain_from.map(str::to_string),
        }
    }

    /// A location stated by the same number as a chain-located one is
    /// covered by that chain too; a location elsewhere is not.
    ///
    /// Mutation: cover by record only (drop the `same_statement` arm) ->
    /// the coincident feature is owed -> RED.
    #[test]
    fn a_chain_states_a_coincident_location_too() {
        let mut chained = location("p255", None);
        chained.a = [0.0, 0.0];
        chained.b = [29.91, 0.0];
        chained.value = 29.91;
        let mut coincident = location("p267", None);
        coincident.a = [0.0, 3.0];
        coincident.b = [29.91, 3.0];
        coincident.value = 29.91;
        let mut elsewhere = location("p300", None);
        elsewhere.a = [0.0, 0.0];
        elsewhere.b = [40.0, 0.0];
        elsewhere.value = 40.0;
        let chained = vec![chained];
        assert!(chain_covers(&chained[0], &chained), "its own record");
        assert!(chain_covers(&coincident, &chained), "the same place");
        assert!(!chain_covers(&elsewhere, &chained), "another place");
    }

    /// A chain locates its feature only while its anchor is located from
    /// the datum (to any depth: A from the datum, B from A, C from B). Take
    /// the anchor off the sheet and the whole chain is owed again.
    ///
    /// Mutation: credit every inked chain regardless of its anchor -> B and
    /// C stay located without A -> RED.
    #[test]
    fn a_chain_locates_its_feature_only_while_its_anchor_is_located() {
        let a = location("A", None);
        let b = location("B", Some("A"));
        let c = location("C", Some("B"));
        let all = chain_located([&a, &b, &c].into_iter());
        assert!(all.contains("B") && all.contains("C"), "{all:?}");
        assert!(
            !all.contains("A"),
            "A is located from the datum, not by a chain"
        );
        let without_anchor = chain_located([&b, &c].into_iter());
        assert!(without_anchor.is_empty(), "{without_anchor:?}");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod true_length_owed_tests {
    use super::*;
    use crate::drawing::dimensioning::true_length_tests::record;

    /// A length skew to all three principal views is owed. One lying in
    /// TOP's plane at 60 degrees is drawn true there as an ALIGNED dimension
    /// (it is oblique in FRONT and RIGHT): not owed here -- TOP offers it,
    /// and the ordinary per-view accounting owes it if the layout finds no
    /// room. One along a world axis is drawn true and is not owed.
    ///
    /// Mutation: drop the `shows_true_length` skip -> the along-X length
    /// is owed too -> RED. Stop at the first oblique reading (FRONT) -> the
    /// in-plane length is owed -> RED.
    #[test]
    fn a_length_true_in_no_principal_view_is_owed() {
        let model = BRepModel::new();
        let k = 1.0 / 3f64.sqrt();
        let c = 60f64.to_radians();
        let records = vec![
            record("skew", "length", 6.0, [k, k, k]),
            record("polar", "length", 5.5, [c.cos(), c.sin(), 0.0]),
            record("square", "length", 6.0, [1.0, 0.0, 0.0]),
        ];
        let mut owed: Vec<String> = true_length_in_no_view(&model, &records)
            .into_iter()
            .map(|(_, d)| d.id)
            .collect();
        owed.sort();
        assert_eq!(owed, ["skew"]);
    }
    /// An aligned span is stated by the aligned dimension over its two ends
    /// (its twin record, which the same-view dedup dropped), not by one over
    /// another span: there it is owed.
    ///
    /// Mutation: drop the aligned arm of `same_statement` -> its twin no
    /// longer states it (aligned dimensions are no interval statement) -> RED.
    #[test]
    fn an_aligned_span_is_stated_only_by_its_own_ends() {
        let model = BRepModel::new();
        let c = 45f64.to_radians();
        let dir = [c.cos(), c.sin(), 0.0];
        let top = |r: Vec<crate::readable::DimensionRecord>| {
            crate::drawing::dimensioning::candidates_from_records(
                &model,
                r,
                crate::drawing::types::ProjectionType::Top,
                0.5,
            )
        };
        let mut twin = record("w2", "length", 12.49, dir);
        twin.entities = vec![3, 4];
        let mut elsewhere = record("w3", "length", 12.49, dir);
        elsewhere.anchor = [0.0, 30.0, 5.0];
        let c1 = top(vec![record("w1", "length", 12.49, dir)]).remove(0);
        let c2 = top(vec![twin]).remove(0);
        let c3 = top(vec![elsewhere]).remove(0);
        assert!(same_statement(&c1, &[&c2]), "its twin states it");
        assert!(!same_statement(&c1, &[&c3]), "another span does not");
    }

    /// The pass is reached in production: `dimension_omissions` owes what it
    /// finds, with its reason (the disconnection gate: a capability ships
    /// with its call site).
    #[test]
    fn dimension_omissions_owes_lengths_true_in_no_view() {
        let source = include_str!("completeness.rs").replace("\r\n", "\n");
        let production = source
            .split("\n#[cfg(test)]\n")
            .next()
            .expect("split always yields a first element");
        assert!(production.contains("true_length_in_no_view(model, &records)"));
        assert!(production.contains("OmissionReason::NotTrueLengthInAnyView\n"));
    }
}

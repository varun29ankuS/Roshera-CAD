//! Typed query surface (campaign #55 Slice 5) — the agent's certified readback
//! verb over a Roshera sheet.
//!
//! [`answer_query`] answers a typed, scoped [`DrawingQuery`] against a sheet +
//! its live [`SheetReadbackCertificate`]. Every answer carries provenance (PIDs
//! / face ids / datums that feed straight back into `measure_faces` / `gdt_fcf`
//! / `label_resolve`) and a live-check verdict, and honest-refuses
//! (`render_only` / `unprovenanced`) rather than fabricate.
//!
//! Queries are TYPED — NL→query mapping is the agent's job (API-only AI policy).
//! The kernel owns this logic; the api-server handler is a thin wrapper (the
//! backend-driven doctrine: "the api-server orchestrates but contains no
//! geometric logic").

use serde::{Deserialize, Serialize};

use super::section_comprehension::SheetSectionCuts;
use super::sheet_certificate::{SheetFact, SheetFactKind, SheetReadbackCertificate, SheetVerdict};
use super::types::{Drawing, ToleranceRef};

/// A typed, scoped question against a certified sheet. Every kind honest-refuses
/// (a typed [`DrawingAnswer::Refused`]) rather than fabricate.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DrawingQuery {
    /// The toleranced diameter of a bore — by hole tag, face id, or dimension
    /// PID. Answers with resolved limits + provenance + live check, or the
    /// general tolerance explicitly labelled when no feature tolerance is bound.
    TolerancedDiameter {
        #[serde(default)]
        tag: Option<String>,
        #[serde(default)]
        face_id: Option<u32>,
        #[serde(default)]
        pid: Option<String>,
    },
    /// A feature control frame — by index, feature PID, or a datum letter it
    /// references. Answers which datums it references and whether each is live.
    Fcf {
        #[serde(default)]
        index: Option<usize>,
        #[serde(default)]
        feature_pid: Option<String>,
        #[serde(default)]
        datum: Option<String>,
    },
    /// What a section cuts through (the ordered cut-through list). `section`
    /// names it by letter; a sheet with one section needs none.
    SectionCuts {
        #[serde(default)]
        section: Option<String>,
    },
    /// The dimension(s) spanning an entity — by face id, PID, or label.
    DimensionOf {
        #[serde(default)]
        face_id: Option<u32>,
        #[serde(default)]
        pid: Option<String>,
        #[serde(default)]
        label: Option<String>,
    },
    /// A hole-table row by tag.
    Hole { tag: String },
    /// What ink is at a view-space coordinate — refuses (`render_only`) on the
    /// shaded raster and section hatch (pure ink with no model referent).
    EntityAt { view: usize, xy_mm: [f64; 2] },
}

/// One datum reference's live status, resolved from the sheet's restored datum
/// provenance (never from the ink letters).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DatumStatus {
    pub label: String,
    pub feature_pid: Option<String>,
    /// `live` | `dangling` | `unprovenanced`.
    pub status: String,
}

/// The FCF answer: characteristic + tolerance + ordered datum references with
/// live status + the block's provenance verdict.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FcfAnswer {
    pub index: usize,
    pub characteristic_glyph: String,
    pub tolerance_text: String,
    pub feature_pid: Option<String>,
    pub datums: Vec<DatumStatus>,
    pub verdict: SheetVerdict,
}

/// The toleranced-diameter answer.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TolerancedDiameterAnswer {
    pub label: String,
    pub value: f64,
    pub unit: String,
    /// `feature` (a bound GD&T tolerance) | `general` (the general tolerance
    /// stated on the sheet, applied explicitly) | `none` (nobody has stated
    /// one yet).
    pub tolerance_source: String,
    /// Resolved absolute `[lower, upper]` limits, when available. `None` for an
    /// unresolved ISO 286 fit class — never fabricated.
    pub limits: Option<[f64; 2]>,
    /// Fit designation (e.g. `"H7"`) when the bound tolerance is a fit class.
    pub designation: Option<String>,
    /// The general linear tolerance (± mm) when `tolerance_source == general`.
    pub general_pm_mm: Option<f64>,
    /// The general tolerance as stated (e.g. `"ISO 2768-m"`).
    pub general_standard: Option<String>,
    pub feature_pid: Option<String>,
    pub face_ids: Vec<u32>,
    /// The sheet fact's live-check verdict + re-measured value.
    pub verdict: SheetVerdict,
    pub measured: Option<f64>,
}

/// The entity-at answer.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntityAtAnswer {
    /// `dimension` | `circle` | `edge`.
    pub role: String,
    pub label: Option<String>,
    pub face_ids: Vec<u32>,
    pub pid: Option<String>,
}

/// The answer to a [`DrawingQuery`]. `Refused` carries a typed reason + the
/// verdict that classifies the refusal (`render_only` / `unprovenanced`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum DrawingAnswer {
    TolerancedDiameter(TolerancedDiameterAnswer),
    Fcf(FcfAnswer),
    SectionCuts(SheetSectionCuts),
    Dimensions {
        facts: Vec<SheetFact>,
    },
    Hole {
        fact: SheetFact,
        tolerance: Option<ToleranceRef>,
    },
    EntityAt(EntityAtAnswer),
    Refused {
        reason: String,
        refusal: SheetVerdict,
    },
}

fn refused(reason: impl Into<String>, refusal: SheetVerdict) -> DrawingAnswer {
    DrawingAnswer::Refused {
        reason: reason.into(),
        refusal,
    }
}

/// Distance from `p` to the segment `[a, b]` in view space.
fn point_seg_dist(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    if len2 < 1e-18 {
        return ((p[0] - a[0]).powi(2) + (p[1] - a[1]).powi(2)).sqrt();
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0);
    let (cx, cy) = (a[0] + t * dx, a[1] + t * dy);
    ((p[0] - cx).powi(2) + (p[1] - cy).powi(2)).sqrt()
}

/// `true` when `p` lies within `hit_tol` of `e`'s boundary. `p` is rotated
/// into the ellipse's own unrotated local frame (centred at the origin,
/// major axis along local +X), then its local radius is compared against
/// the ellipse's boundary radius AT THAT ANGLE — exact for a circle
/// (`rx == ry`) and a close approximation for a genuine ellipse, which is
/// all a click-tolerance hit-test needs.
fn ellipse_hit(p: [f64; 2], e: &super::types::ProjectedEllipse, hit_tol: f64) -> bool {
    let dx = p[0] - e.cx;
    let dy = p[1] - e.cy;
    let (sin_r, cos_r) = e.rotation.sin_cos();
    let lx = dx * cos_r + dy * sin_r;
    let ly = -dx * sin_r + dy * cos_r;
    if e.rx <= 0.0 || e.ry <= 0.0 {
        return false;
    }
    let local_r = (lx * lx + ly * ly).sqrt();
    let theta = ly.atan2(lx);
    let a = theta.cos() / e.rx;
    let b = theta.sin() / e.ry;
    let denom = (a * a + b * b).sqrt();
    if denom <= 0.0 {
        return false;
    }
    let boundary_r = 1.0 / denom;
    (local_r - boundary_r).abs() <= hit_tol
}

/// Answer a [`DrawingQuery`] against the sheet + its live certificate.
pub fn answer_query(
    drawing: &Drawing,
    cert: &SheetReadbackCertificate,
    q: &DrawingQuery,
) -> DrawingAnswer {
    match q {
        DrawingQuery::SectionCuts { section } => {
            let letters = || {
                let all: Vec<&str> = cert
                    .section_cuts
                    .iter()
                    .map(|c| c.letter.as_str())
                    .collect();
                all.join(", ")
            };
            match (section, cert.section_cuts.as_slice()) {
                (_, []) => refused(
                    "this sheet carries no SECTION view — nothing to cut through",
                    SheetVerdict::Unprovenanced,
                ),
                (None, [only]) => DrawingAnswer::SectionCuts(only.clone()),
                (None, _) => refused(
                    format!("this sheet has sections {}: name one", letters()),
                    SheetVerdict::Unprovenanced,
                ),
                (Some(letter), all) => match all.iter().find(|c| c.letter == *letter) {
                    Some(c) => DrawingAnswer::SectionCuts(c.clone()),
                    None => refused(
                        format!("no section {letter} on this sheet; it has {}", letters()),
                        SheetVerdict::Unprovenanced,
                    ),
                },
            }
        }

        DrawingQuery::TolerancedDiameter { tag, face_id, pid } => {
            // Find the matching diameter-bearing fact (a hole row, or a diameter
            // dimension) from the live certificate.
            let fact = cert.facts.iter().find(|f| match f.kind {
                SheetFactKind::Hole => {
                    tag.as_ref()
                        .map(|t| f.label.split_whitespace().next() == Some(t.as_str()))
                        .unwrap_or(false)
                        || face_id
                            .map(|fid| f.face_ids.contains(&fid))
                            .unwrap_or(false)
                }
                SheetFactKind::Dimension => {
                    face_id
                        .map(|fid| f.face_ids.contains(&fid))
                        .unwrap_or(false)
                        || (pid.is_some() && f.pid.as_deref() == pid.as_deref())
                }
                _ => false,
            });
            let Some(fact) = fact else {
                return refused(
                    "no toleranced diameter matches this selector",
                    SheetVerdict::Unprovenanced,
                );
            };
            let value = fact.value.unwrap_or(0.0);
            let (source, limits, designation, gpm, gstd) = match &fact.tolerance {
                Some(t) => (
                    "feature".to_string(),
                    t.limits,
                    t.designation.clone(),
                    None,
                    None,
                ),
                None => match drawing.stated_tolerance() {
                    // Under an ISO 2768 class the value depends on the
                    // feature's size; `None` where the standard assigns none.
                    Some((t, text)) => (
                        "general".to_string(),
                        None,
                        None,
                        t.linear_for(value),
                        Some(text),
                    ),
                    None => ("none".to_string(), None, None, None, None),
                },
            };
            DrawingAnswer::TolerancedDiameter(TolerancedDiameterAnswer {
                label: fact.label.clone(),
                value,
                unit: fact.unit.clone(),
                tolerance_source: source,
                limits,
                designation,
                general_pm_mm: gpm,
                general_standard: gstd,
                feature_pid: fact.tolerance.as_ref().and_then(|t| t.feature_pid.clone()),
                face_ids: fact.face_ids.clone(),
                verdict: fact.live.verdict,
                measured: fact.live.measured,
            })
        }

        DrawingQuery::Fcf {
            index,
            feature_pid,
            datum,
        } => {
            let picked = drawing.fcf_blocks.iter().enumerate().find(|(i, b)| {
                index.map(|ix| ix == *i).unwrap_or(false)
                    || (feature_pid.is_some() && b.feature_pid.as_deref() == feature_pid.as_deref())
                    || datum
                        .as_ref()
                        .map(|d| b.datum_labels.iter().any(|l| l == d))
                        .unwrap_or(false)
            });
            let Some((idx, block)) = picked else {
                return refused("no FCF matches this selector", SheetVerdict::Unprovenanced);
            };
            // Resolve each referenced datum's live status from the sheet's datum
            // symbols (restored feature PIDs) + the certificate verdicts — never
            // from the ink letters.
            let datums: Vec<DatumStatus> = block
                .datum_labels
                .iter()
                .map(|label| {
                    let sym = drawing.datum_symbols.iter().find(|s| &s.label == label);
                    let fact = cert.facts.iter().find(|f| {
                        f.kind == SheetFactKind::DatumSymbol && f.label == format!("datum {label}")
                    });
                    let status = match fact.map(|f| f.live.verdict) {
                        Some(SheetVerdict::Consistent) => "live",
                        Some(SheetVerdict::Dangling) => "dangling",
                        _ => "unprovenanced",
                    };
                    DatumStatus {
                        label: label.clone(),
                        feature_pid: sym.and_then(|s| s.feature_pid.clone()),
                        status: status.to_string(),
                    }
                })
                .collect();
            let verdict = cert
                .facts
                .iter()
                .find(|f| {
                    f.kind == SheetFactKind::Fcf && f.pid.as_deref() == block.feature_pid.as_deref()
                })
                .map(|f| f.live.verdict)
                .unwrap_or(SheetVerdict::Unprovenanced);
            DrawingAnswer::Fcf(FcfAnswer {
                index: idx,
                characteristic_glyph: block.characteristic_glyph.clone(),
                tolerance_text: block.tolerance_text.clone(),
                feature_pid: block.feature_pid.clone(),
                datums,
                verdict,
            })
        }

        DrawingQuery::DimensionOf {
            face_id,
            pid,
            label,
        } => {
            let facts: Vec<SheetFact> = cert
                .facts
                .iter()
                .filter(|f| f.kind == SheetFactKind::Dimension)
                .filter(|f| {
                    face_id
                        .map(|fid| f.face_ids.contains(&fid))
                        .unwrap_or(false)
                        || (pid.is_some() && f.pid.as_deref() == pid.as_deref())
                        || label
                            .as_ref()
                            .map(|l| f.label.contains(l.as_str()))
                            .unwrap_or(false)
                })
                .cloned()
                .collect();
            if facts.is_empty() {
                return refused(
                    "no dimension matches this selector",
                    SheetVerdict::Unprovenanced,
                );
            }
            DrawingAnswer::Dimensions { facts }
        }

        DrawingQuery::Hole { tag } => {
            let fact = cert.facts.iter().find(|f| {
                f.kind == SheetFactKind::Hole
                    && f.label.split_whitespace().next() == Some(tag.as_str())
            });
            match fact {
                Some(f) => DrawingAnswer::Hole {
                    fact: f.clone(),
                    tolerance: f.tolerance.clone(),
                },
                None => refused(
                    format!("no hole row tagged {tag}"),
                    SheetVerdict::Unprovenanced,
                ),
            }
        }

        DrawingQuery::EntityAt { view, xy_mm } => {
            let Some(v) = drawing.views.get(*view) else {
                return refused("no such view index", SheetVerdict::Unprovenanced);
            };
            let p = *xy_mm;
            const HIT_TOL: f64 = 1.0;
            // Hatch = material texture, pure ink → render_only.
            if v.hatch_polylines.iter().any(|poly| {
                poly.points
                    .windows(2)
                    .any(|w| point_seg_dist(p, w[0], w[1]) <= HIT_TOL)
            }) {
                return refused(
                    "section hatch is material texture (ink), not geometry",
                    SheetVerdict::RenderOnly,
                );
            }
            // Shaded raster pictorial cell → render_only.
            if v.shaded_raster.is_some()
                && p[0] >= v.extent.min_x - HIT_TOL
                && p[0] <= v.extent.max_x + HIT_TOL
                && p[1] >= v.extent.min_y - HIT_TOL
                && p[1] <= v.extent.max_y + HIT_TOL
            {
                return refused(
                    "shaded pictorial is a raster image (pixels), not geometry",
                    SheetVerdict::RenderOnly,
                );
            }
            // Provenanced circle (carries face ids).
            if let Some(c) = v.circles.iter().find(|c| {
                let d = ((p[0] - c.cx).powi(2) + (p[1] - c.cy).powi(2)).sqrt();
                (d - c.r).abs() <= HIT_TOL
            }) {
                return DrawingAnswer::EntityAt(EntityAtAnswer {
                    role: "circle".to_string(),
                    label: None,
                    face_ids: c.face_ids.clone(),
                    pid: None,
                });
            }
            // Provenanced ellipse (Fix 2's general oblique circle, same
            // entity-identity contract as the circle above). Hit-tested by
            // rotating the query point into the ellipse's own unrotated
            // frame, then comparing its radius at that angle against the
            // boundary radius `R(θ) = 1 / sqrt((cosθ/rx)² + (sinθ/ry)²)`.
            if let Some(e) = v.ellipses.iter().find(|e| ellipse_hit(p, e, HIT_TOL)) {
                return DrawingAnswer::EntityAt(EntityAtAnswer {
                    role: "ellipse".to_string(),
                    label: None,
                    face_ids: e.face_ids.clone(),
                    pid: None,
                });
            }
            // Provenanced dimension (span endpoints).
            if let Some(d) = v
                .dimensions
                .iter()
                .find(|d| point_seg_dist(p, d.a, d.b) <= HIT_TOL)
            {
                return DrawingAnswer::EntityAt(EntityAtAnswer {
                    role: "dimension".to_string(),
                    label: Some(d.label.clone()),
                    face_ids: d.entities.clone(),
                    pid: d.pid.clone(),
                });
            }
            // Provenanced silhouette / edge polyline: the HLR projector threaded
            // this segment's B-Rep lineage (edge id + adjacent faces) parallel to
            // `polylines`. A source with neither an edge id nor any face id is
            // genuinely anonymous and is skipped so the fall-through refuses.
            for (poly, src) in v.polylines.iter().zip(v.polyline_sources.iter()) {
                let hit = poly
                    .points
                    .windows(2)
                    .any(|w| point_seg_dist(p, w[0], w[1]) <= HIT_TOL);
                if !hit {
                    continue;
                }
                if src.edge_id.is_none() && src.face_ids.is_empty() {
                    continue;
                }
                return DrawingAnswer::EntityAt(EntityAtAnswer {
                    role: "edge".to_string(),
                    label: None,
                    face_ids: src.face_ids.clone(),
                    pid: None,
                });
            }
            // Anonymous polyline / empty space: lineage genuinely lost → refuse.
            refused(
                "no provenanced entity at this coordinate (anonymous ink or empty space)",
                SheetVerdict::Unprovenanced,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::dimensioning::standard_drawing_auto;
    use crate::drawing::sheet_certificate::certify_drawing;
    use crate::gdt::drf::designate_datum;
    use crate::gdt::model::{
        Annotation, DimensionalTolerance, FeatureControlFrame, GeometricCharacteristic,
    };
    use crate::math::{Point3, Vector3};
    use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
    use crate::primitives::persistent_id::PersistentId;
    use crate::primitives::solid::SolidId;
    use crate::primitives::surface::Plane;
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
    use crate::readable::bore_face_ids;

    fn sid(g: GeometryId) -> SolidId {
        match g {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        }
    }

    /// The founder-question fixture: a 40×40×20 plate with a Ø10 THROUGH bore,
    /// a datum A on the top face, an FCF (perpendicularity to A) on the bore,
    /// and a Ø10 ±0.05 size tolerance on the bore. Returns the built sheet + a
    /// certificate against the live model.
    fn founder_fixture() -> (BRepModel, Drawing) {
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

        // Datum A: the top planar face (normal +Z).
        let top_face = {
            let solid = m.solids.get(part).expect("solid");
            let mut chosen = None;
            let mut shells = vec![solid.outer_shell];
            shells.extend_from_slice(&solid.inner_shells);
            shells.extend_from_slice(&solid.peer_shells);
            for sh in shells {
                if let Some(shell) = m.shells.get(sh) {
                    for &fid in &shell.faces {
                        if let Some(face) = m.faces.get(fid) {
                            if let Some(surf) = m.surfaces.get(face.surface_id) {
                                if let Some(pl) = surf.as_any().downcast_ref::<Plane>() {
                                    let n = pl.normal * face.orientation.sign();
                                    if n.z > 0.9 {
                                        chosen = Some(fid);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            chosen.expect("a top planar face")
        };
        // Ensure the datum face resolves by PID (seed if the boolean did not mint
        // lineage), then designate it as datum A.
        if m.face_pids.get(&top_face).is_none() {
            let p = PersistentId::root(b"founder-datum-A");
            m.face_pids.insert(top_face, p);
            m.pid_to_face.insert(p, top_face);
        }
        designate_datum(&mut m, part, "A", top_face).expect("datum A");

        // Bore face: ensure a PID, then author the FCF + size tolerance on it.
        let bore_fid = *bore_face_ids(&m, part).iter().next().expect("bore face");
        let pid = m.face_pids.get(&bore_fid).copied().unwrap_or_else(|| {
            let p = PersistentId::root(b"founder-bore");
            m.face_pids.insert(bore_fid, p);
            m.pid_to_face.insert(p, bore_fid);
            p
        });
        m.gdt.attach(
            pid,
            Annotation::Geometric(FeatureControlFrame::orientation(
                GeometricCharacteristic::Perpendicularity,
                0.05,
                "A",
            )),
        );
        m.gdt.attach(
            pid,
            Annotation::Dimensional(DimensionalTolerance::symmetric(10.0, 0.05)),
        );

        let drawing = standard_drawing_auto(&m, part, uuid::Uuid::nil()).expect("sheet");
        (m, drawing)
    }

    /// FOUNDER Q1: "the toleranced diameter of the bore" → limits + provenance +
    /// a live-check verdict.
    #[test]
    fn founder_toleranced_diameter() {
        let (m, drawing) = founder_fixture();
        let cert = certify_drawing(&m, &drawing);
        let tag = drawing.hole_sites.first().map(|h| h.tag.clone()).unwrap();
        let ans = answer_query(
            &drawing,
            &cert,
            &DrawingQuery::TolerancedDiameter {
                tag: Some(tag),
                face_id: None,
                pid: None,
            },
        );
        match ans {
            DrawingAnswer::TolerancedDiameter(a) => {
                assert_eq!(a.tolerance_source, "feature", "{a:?}");
                let [lo, hi] = a.limits.expect("resolved limits");
                assert!(
                    (lo - 9.95).abs() < 1e-6 && (hi - 10.05).abs() < 1e-6,
                    "{a:?}"
                );
                assert!(a.feature_pid.is_some(), "provenance present: {a:?}");
                assert_eq!(a.verdict, SheetVerdict::Consistent, "{a:?}");
            }
            other => panic!("expected a toleranced diameter, got {other:?}"),
        }
    }

    /// FOUNDER Q2: "which datum does this FCF reference, and is it live?" →
    /// datum A, live, resolved from restored provenance (not the ink letter).
    #[test]
    fn founder_fcf_datum_reference() {
        let (m, drawing) = founder_fixture();
        let cert = certify_drawing(&m, &drawing);
        assert!(
            !drawing.fcf_blocks.is_empty(),
            "the sheet must carry the FCF"
        );
        let ans = answer_query(
            &drawing,
            &cert,
            &DrawingQuery::Fcf {
                index: Some(0),
                feature_pid: None,
                datum: None,
            },
        );
        match ans {
            DrawingAnswer::Fcf(a) => {
                let d = a.datums.iter().find(|d| d.label == "A").expect("datum A");
                assert_eq!(d.status, "live", "datum A must resolve live: {a:?}");
                assert!(
                    d.feature_pid.is_some(),
                    "datum names its feature PID: {a:?}"
                );
            }
            other => panic!("expected an FCF answer, got {other:?}"),
        }
    }

    /// FOUNDER Q3: "what does SECTION A-A cut through?" → the bore is listed.
    #[test]
    fn founder_section_cuts() {
        let (m, drawing) = founder_fixture();
        let cert = certify_drawing(&m, &drawing);
        let ans = answer_query(
            &drawing,
            &cert,
            &DrawingQuery::SectionCuts { section: None },
        );
        match ans {
            DrawingAnswer::SectionCuts(ct) => {
                assert!(
                    ct.through
                        .cuts
                        .iter()
                        .any(|c| c.kind == crate::drawing::SectionCutKind::Bore),
                    "SECTION A-A must cut the bore: {ct:?}"
                );
            }
            other => panic!("expected section cuts, got {other:?}"),
        }
    }

    /// A sheet with two sections answers for the one named, and asks which when
    /// none is.
    ///
    /// Mutation: answer the first whatever the letter -> "B" reads as A -> RED.
    #[test]
    fn a_sheet_with_two_sections_is_asked_by_letter() {
        let (m, mut drawing) = founder_fixture();
        let mut b = drawing.sections[0].clone();
        b.letter = "B".to_string();
        drawing.sections.push(b);
        let cert = certify_drawing(&m, &drawing);
        let ask = |section: Option<&str>| {
            let q = DrawingQuery::SectionCuts {
                section: section.map(String::from),
            };
            answer_query(&drawing, &cert, &q)
        };
        for letter in ["A", "B"] {
            match ask(Some(letter)) {
                DrawingAnswer::SectionCuts(ct) => assert_eq!(ct.letter, letter),
                other => panic!("{letter}: {other:?}"),
            }
        }
        for unclear in [None, Some("C")] {
            match ask(unclear) {
                DrawingAnswer::Refused { reason, .. } => {
                    assert!(reason.contains("A, B"), "{reason}")
                }
                other => panic!("{unclear:?}: {other:?}"),
            }
        }
    }

    /// A sheet with NO section refuses `section_cuts` (unprovenanced), never a
    /// fabricated empty answer.
    #[test]
    fn section_cuts_refuses_when_no_section() {
        let mut m = BRepModel::new();
        let cube = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(20.0, 20.0, 20.0)
            .expect("cube"));
        let drawing = standard_drawing_auto(&m, cube, uuid::Uuid::nil()).expect("sheet");
        assert!(drawing.sections.is_empty(), "a plain cube has no section");
        let cert = certify_drawing(&m, &drawing);
        let ans = answer_query(
            &drawing,
            &cert,
            &DrawingQuery::SectionCuts { section: None },
        );
        assert!(
            matches!(
                ans,
                DrawingAnswer::Refused {
                    refusal: SheetVerdict::Unprovenanced,
                    ..
                }
            ),
            "no section → unprovenanced refusal: {ans:?}"
        );
    }

    /// `entity_at` on the section HATCH returns a typed `render_only` refusal —
    /// hatch is material evidence (ink), never answered as geometry.
    #[test]
    fn entity_at_hatch_is_render_only() {
        let (m, drawing) = founder_fixture();
        let cert = certify_drawing(&m, &drawing);
        // Find the section view + a point on one of its hatch segments.
        let (vi, p) = drawing
            .views
            .iter()
            .enumerate()
            .find_map(|(i, v)| {
                v.hatch_polylines
                    .iter()
                    .find(|poly| poly.points.len() >= 2)
                    .map(|poly| {
                        let a = poly.points[0];
                        let b = poly.points[1];
                        (i, [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])])
                    })
            })
            .expect("a hatch segment to probe");
        let ans = answer_query(
            &drawing,
            &cert,
            &DrawingQuery::EntityAt { view: vi, xy_mm: p },
        );
        assert!(
            matches!(
                ans,
                DrawingAnswer::Refused {
                    refusal: SheetVerdict::RenderOnly,
                    ..
                }
            ),
            "a hatch coordinate must refuse render_only: {ans:?}"
        );
    }

    /// `entity_at` on the shaded raster (isometric pictorial cell) refuses
    /// `render_only` — pixels are never answered as geometry.
    #[test]
    fn entity_at_raster_is_render_only() {
        let (m, drawing) = founder_fixture();
        let cert = certify_drawing(&m, &drawing);
        // The isometric view carries the shaded raster; probe its centre.
        let probe = drawing.views.iter().enumerate().find_map(|(i, v)| {
            v.shaded_raster.as_ref().map(|_| {
                (
                    i,
                    [
                        0.5 * (v.extent.min_x + v.extent.max_x),
                        0.5 * (v.extent.min_y + v.extent.max_y),
                    ],
                )
            })
        });
        let Some((vi, p)) = probe else {
            // No raster on this fixture's layout → nothing to assert (the hatch
            // test already covers the render_only path). Skip cleanly.
            return;
        };
        let ans = answer_query(
            &drawing,
            &cert,
            &DrawingQuery::EntityAt { view: vi, xy_mm: p },
        );
        assert!(
            matches!(
                ans,
                DrawingAnswer::Refused {
                    refusal: SheetVerdict::RenderOnly,
                    ..
                }
            ),
            "a raster coordinate must refuse render_only: {ans:?}"
        );
    }

    /// `entity_at` on a plain SILHOUETTE edge (an HLR-projected B-Rep edge that
    /// is neither a true circle nor a dimension line) answers with provenance —
    /// the edge's adjacent B-Rep face ids — rather than refusing `unprovenanced`.
    /// Campaign #55 residual: view-polyline edge provenance (spec §3.2). Before
    /// the projector threads per-polyline lineage, this coordinate is anonymous
    /// ink and answers a refusal → RED.
    #[test]
    fn entity_at_on_silhouette_edge_is_provenanced() {
        // A plain 30×20×10 box: every orthographic outline edge is a clean
        // silhouette with known adjacent faces and NO circular/dimensional
        // ambiguity once the auto-dimensions are set aside.
        let mut m = BRepModel::new();
        let b = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(30.0, 20.0, 10.0)
            .expect("box"));
        let mut drawing = standard_drawing_auto(&m, b, uuid::Uuid::nil()).expect("sheet");

        // Pick the first ORTHOGRAPHIC view (no shaded raster) that carries
        // outline polylines, and isolate the polyline path by clearing the
        // auto-dimensions and circles on it (they take precedence in
        // `entity_at` and are not the subject under test).
        let vi = drawing
            .views
            .iter()
            .position(|v| v.shaded_raster.is_none() && !v.polylines.is_empty())
            .expect("an orthographic view with outline polylines");
        {
            let v = &mut drawing.views[vi];
            v.dimensions.clear();
            v.circles.clear();
            v.hatch_polylines.clear();
        }

        // A point on the interior of the first outline segment.
        let seg = {
            let v = &drawing.views[vi];
            let poly = v
                .polylines
                .iter()
                .find(|p| p.points.len() >= 2)
                .expect("a polyline segment");
            let a = poly.points[0];
            let bpt = poly.points[1];
            [0.5 * (a[0] + bpt[0]), 0.5 * (a[1] + bpt[1])]
        };

        let cert = certify_drawing(&m, &drawing);
        let ans = answer_query(
            &drawing,
            &cert,
            &DrawingQuery::EntityAt {
                view: vi,
                xy_mm: seg,
            },
        );
        match ans {
            DrawingAnswer::EntityAt(a) => {
                assert_eq!(a.role, "edge", "a silhouette edge answers role=edge");
                assert!(
                    !a.face_ids.is_empty(),
                    "a silhouette edge answer carries its adjacent B-Rep face ids: {a:?}"
                );
            }
            other => panic!("silhouette edge must answer provenanced, got {other:?}"),
        }
    }
}

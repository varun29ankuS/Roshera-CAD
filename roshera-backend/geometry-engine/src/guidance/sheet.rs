//! What a sheet states, for the rulebook ([`SheetInputs`]): read from the
//! drawing itself, its composition and its certificate, never recomputed
//! from the part.

use super::delta::IssueRef;
use super::facts::{CertificateFacts, SheetInputs, UnsoundFact};
use crate::drawing::sheet_certificate::SheetReadbackCertificate;
use crate::drawing::types::Drawing;

/// The position characteristic as a frame on the sheet inks it.
const POSITION_GLYPH: &str = "\u{2316}";

/// What the certificate says: soundness, completeness, every unsound fact
/// with its reason code (and the missing part, when the part is gone), the
/// waivers and the facts without provenance.
pub fn certificate_facts(drawing: &Drawing, cert: &SheetReadbackCertificate) -> CertificateFacts {
    let view_name = |vi: Option<usize>| -> Option<String> {
        vi.and_then(|i| drawing.views.get(i))
            .map(|v| v.name.clone())
    };
    let mut unsound: Vec<UnsoundFact> = cert
        .unsound_facts()
        .map(|f| UnsoundFact {
            code: f
                .live
                .code
                .map(|c| c.as_str().to_string())
                .unwrap_or_else(|| f.live.verdict.label().to_string()),
            verdict: f.live.verdict.label().to_string(),
            label: f.label.clone(),
            view: view_name(f.owner_view),
            sheet_value: f.value,
            measured: f.live.measured,
            unit: f.unit.clone(),
            detail: f.live.detail.clone().unwrap_or_default(),
        })
        .collect();
    if let (Some(why), true) = (&cert.missing_part, unsound.is_empty()) {
        unsound.push(UnsoundFact {
            code: "part_missing".to_string(),
            verdict: "dangling".to_string(),
            label: "the part".to_string(),
            view: None,
            sheet_value: None,
            measured: None,
            unit: String::new(),
            detail: why.clone(),
        });
    }
    let waived_detail = cert
        .omissions
        .iter()
        .filter_map(|o| {
            let w = o.waiver.as_ref().filter(|w| w.is_signed())?;
            let reason = if w.reason.trim().is_empty() {
                "no reason given".to_string()
            } else {
                w.reason.clone()
            };
            Some(format!("{} on {} by {} ({reason})", o.label, o.view, w.by))
        })
        .collect();
    CertificateFacts {
        sound: cert.sound,
        complete: cert.complete,
        unsound,
        not_dimensioned: cert.counts.not_dimensioned,
        omission_summary: cert.omission_summary.clone(),
        waived: cert.counts.waived,
        waived_detail,
        unprovenanced: cert.counts.unprovenanced,
    }
}

/// The sheet's facts with its composition issues given (`issues`: a caller
/// that already read the composition, with the tools that fix each kind).
pub fn sheet_inputs_with(
    drawing: &Drawing,
    cert: Option<&SheetReadbackCertificate>,
    issues: Vec<IssueRef>,
) -> SheetInputs {
    let frame_orders: Vec<Vec<String>> = drawing
        .fcf_blocks
        .iter()
        .filter(|b| !b.datum_labels.is_empty())
        .map(|b| b.datum_labels.clone())
        .collect();
    SheetInputs {
        has_sheet: true,
        datum_refs: frame_orders.iter().flatten().cloned().collect(),
        has_position_tolerance: drawing
            .fcf_blocks
            .iter()
            .any(|b| b.characteristic_glyph == POSITION_GLYPH && !b.datum_labels.is_empty()),
        frame_orders,
        stations: cert.and_then(|c| c.station_completeness.clone()),
        issues,
        certificate: cert.map(|c| certificate_facts(drawing, c)),
    }
}

/// The sheet's facts: the datum letters its frames reference and in what
/// order, whether a position tolerance references a datum system, the
/// station graph its certificate read (`None` when the certificate did not
/// read one, or there is none), its composition issues (read here; no fix
/// tools, which the drawing ontology names) and what its certificate says.
pub fn sheet_inputs(drawing: &Drawing, cert: Option<&SheetReadbackCertificate>) -> SheetInputs {
    let issues = crate::drawing::composition(drawing)
        .issues
        .iter()
        .map(|i| IssueRef::of(i, Vec::new()))
        .collect();
    sheet_inputs_with(drawing, cert, issues)
}

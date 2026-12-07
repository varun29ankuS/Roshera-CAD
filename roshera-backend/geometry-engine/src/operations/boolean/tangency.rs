use super::*;

/// Pair-level void-intersection filter (D-2 overlapping-boss coaxial bore;
/// the #27 void-cut family applied at its SOURCE).
///
/// `intersect_faces` computes SURFACE-level meet curves; a curve lying
/// entirely inside a PRE-EXISTING hole of either trimmed face is not a model
/// intersection at all — the hole is not material. Such phantom curves arise
/// whenever a prior boolean fragmented a region into ring + disk (the
/// coplanar-merge output): a coaxial cutter then meets the ring face's PLANE
/// inside the ring's hole, and every z-plane of the target stack repeats the
/// phantom.
///
/// Crucially, `split_faces_along_curves` routes a pair's `curves` to BOTH
/// faces, so the one-sided cut-level drop (#27, inside
/// `split_face_by_curves`) is not enough: the planar face correctly skips
/// the void cut, but the OTHER operand — e.g. the cutter's lateral — is
/// still split along the phantom plane event. That mis-selects the cutter's
/// split planes: the out-of-solid skirt below the target is kept (its cap
/// rim left unpaired), the wall splits at a z-plane the bore never crosses,
/// and a coplanar-fragmented bottom feeds the SAME rim circle twice
/// (ring-pair + disk-pair), duplicating coincident cut edges that corrupt
/// the cylinder arrangement (3-face fans, χ = −34). Dropping the curve at
/// the PAIR level keeps both operands consistent.
///
/// Only the transverse `curves` are filtered. The coplanar per-face imprint
/// cuts (`coplanar_curves_a/b`) are boundary segments of the OTHER face with
/// their own containment handling downstream, and a curve merely CROSSING a
/// hole keeps samples outside it, so it is retained and left to the DCEL
/// arrangement — same conservative criterion as the cut-level filter.
// RESOLVED (#32 same-domain-unify, 2026-07-15): the z=0 ring/disk seam this
// pair-level filter could not reach is now removed AT THE SOURCE by the union
// coincident-coplanar cap MERGE (`coincident_coplanar_cap_merge`, in
// `merge_same_origin_fragments`): the overlapping-boss union no longer fragments
// the coincident-coplanar z=0 bottom into ring + coincident r15 disk — it emits
// ONE seamless 60×60 bottom, so there is no z=0 seam for a later cutter rim to
// straddle (pinned by `tests/boolean_straddling_rim.rs::
// f7_union_bottom_is_one_seamless_face`).
//
// LIMITATION (still open, but DIFFERENT ROOT than previously recorded): the
// `f7_straddling_offset_{10,12}_is_sound` pins stay `#[ignore]`d. Their residual
// was mis-attributed to this z=0 seam; live evidence refutes that — the
// difference residual is BYTE-IDENTICAL before and after the cap merge (offset
// 10: bnd=302 nm=248 euler=0; offset 12: bnd=302 nm=198), and a z-histogram of
// the 302 boundary segments (`f7_leak_zhistogram_offset_10`) places ALL of them
// at z≈20 (the boss TOP) + z≈15, NONE at z=0. The true residual is the bore rim
// straddling the boss's OWN REAL boundaries — its r15 top-cap exit at z=20 (the
// +x arc past r15 is above void, no material to close) and the plate-top annulus
// (r15 boss-emergence hole) at z=10 (self-overlapping inner loops = the nm
// class). Those are genuine feature boundaries, not spurious coplanar fragments,
// so the remedy is a DIFFERENCE-side z-dependent cutter-wall material-extent
// arc-clip (32c report §"Precise gap"), NOT a further union merge or this
// pair-level hole filter.
/// Geometric-coincidence test for two intersection curves (#32 Phase B
/// straddling-rim dedup).
///
/// Two curves are duplicates when their sampled points coincide along the full
/// parametric extent within `tol` — the same 5-sample interior scheme
/// (`0.1..0.9`) the D-2 pair-void filter uses. The interior samples avoid the
/// closed-curve seam at `t = 0 ≡ 1`, so a full closed circle is matched without
/// a period artefact. Both same-direction (`a[i] ≈ b[i]`) and reversed
/// (`a[i] ≈ b[n−1−i]`) parameterisations count as coincident, so an oppositely
/// wound duplicate of the same locus is still caught; a reversed match of five
/// distinct points cannot arise between two genuinely different curves.
///
/// `tol` is the boolean's own distance tolerance (threaded from
/// `options.common.tolerance`), NOT a looser value: two concentric circles
/// whose radii differ by `≥ tol` keep every sample at least `tol` apart and are
/// never merged. The comparison is strictly-less-than, so a radius gap of
/// exactly `tol` is preserved as distinct.
pub(super) fn curves_geometrically_coincident(
    model: &BRepModel,
    a: CurveId,
    b: CurveId,
    tol: f64,
) -> bool {
    let (Some(ca), Some(cb)) = (model.curves.get(a), model.curves.get(b)) else {
        return false;
    };
    const SAMPLES: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 0.9];
    let mut pa: Vec<Point3> = Vec::with_capacity(SAMPLES.len());
    let mut pb: Vec<Point3> = Vec::with_capacity(SAMPLES.len());
    for &t in &SAMPLES {
        match (ca.evaluate(t), cb.evaluate(t)) {
            (Ok(x), Ok(y)) => {
                pa.push(x.position);
                pb.push(y.position);
            }
            // A curve that cannot be evaluated cannot be proven coincident;
            // keep both (the safe, non-collapsing outcome).
            _ => return false,
        }
    }
    let tol2 = tol * tol;
    let dist2 = |p: &Point3, q: &Point3| {
        let dx = p.x - q.x;
        let dy = p.y - q.y;
        let dz = p.z - q.z;
        dx * dx + dy * dy + dz * dz
    };
    let n = pa.len();
    let forward = (0..n).all(|i| dist2(&pa[i], &pb[i]) < tol2);
    let reversed = (0..n).all(|i| dist2(&pa[i], &pb[n - 1 - i]) < tol2);
    forward || reversed
}

/// The `is_sound()` conjuncts this certificate FAILS, each named as it is
/// written on the certificate (Task 47).
///
/// `ValidityCertificate::is_sound` is a conjunction of ELEVEN terms; every one of
/// them is reachable, so a refusal that quotes a hardcoded subset can print
/// `true`s beside the word UNSOUND and leave the real failure unnamed (it
/// walked nine and missed `shells_outward` and `topology.consistent`, so a
/// tangent post refused on its Betti numbers read "no is_sound conjunct
/// failed"). This walks all eleven and reports only what actually failed. `euler_characteristic`
/// is deliberately absent: it is a readout, not a conjunct, and a caller reading
/// it in a failure list would take it for one. Never empty at a call site
/// guarded by `!is_sound()`, but a defensive marker covers the impossible case
/// rather than emitting an empty parenthesis.
fn unsound_dimensions(
    certificate: &crate::primitives::provenance::ValidityCertificate,
) -> Vec<String> {
    let mut failed: Vec<String> = Vec::new();
    if !certificate.brep_valid {
        failed.push("brep_valid=false".to_string());
    }
    if !certificate.watertight {
        failed.push("watertight=false".to_string());
    }
    if !certificate.manifold {
        failed.push("manifold=false".to_string());
    }
    if !certificate.oriented {
        failed.push("oriented=false".to_string());
    }
    if !certificate.shells_outward {
        failed.push("shells_outward=false".to_string());
    }
    if !certificate.self_intersection_free {
        failed.push("self_intersection_free=false".to_string());
    }
    if !certificate.construction_consistent.is_sound() {
        failed.push(format!(
            "construction_consistent={}",
            certificate.construction_consistent.label(),
        ));
    }
    if !certificate.eyes_consistent.is_sound() {
        failed.push(format!(
            "eyes_consistent={}",
            certificate.eyes_consistent.label(),
        ));
    }
    if !certificate.tessellation.clean {
        failed.push("tessellation.clean=false".to_string());
    }
    if !certificate.mesh_quality.clean {
        failed.push("mesh_quality.clean=false".to_string());
    }
    if !certificate.topology.consistent.is_sound() {
        failed.push(format!(
            "topology.consistent={}",
            certificate.topology.consistent.label()
        ));
    }
    if failed.is_empty() {
        failed.push("no is_sound conjunct failed".to_string());
    }
    failed
}

/// The refusal text for a tangential contact whose result certified unsound
/// (Task 47). Extracted from the call site so the SHAPE of the message can be
/// unit-tested against synthetic certificates: the message asserts things about
/// the geometry, and an assertion its own evidence contradicts is the class of
/// lie this kernel exists to not tell.
pub(super) fn tangential_contact_refusal(
    contacts: &[TangentialContact],
    certificate: &crate::primitives::provenance::ValidityCertificate,
) -> String {
    let witnesses: Vec<String> = contacts
        .iter()
        .map(|c| {
            format!(
                "faces {} and {} (curves {} and {})",
                c.face_a, c.face_b, c.first, c.second
            )
        })
        .collect();
    let tolerance = contacts.first().map(|c| c.tolerance).unwrap_or(0.0);
    let mut sentences: Vec<String> = Vec::new();
    sentences.push(format!(
        concat!(
            "boolean_operation: {} operand face pair(s) meet TANGENTIALLY, not ",
            "transversally: each one's own surface-surface intersection came back as a ",
            "doubled curve, the signature of a double root. Witnesses, coincident to ",
            "within {:.3e}: {}."
        ),
        contacts.len(),
        tolerance,
        witnesses.join("; "),
    ));
    sentences.push(format!(
        "The solid built from that contact certifies UNSOUND ({}).",
        unsound_dimensions(certificate).join(" "),
    ));
    // The manifold-boundary reading is a CAUSAL claim, so it is stated only when
    // the evidence carries it: a tangency that closes a manifold, watertight
    // shell and fails on, say, mesh quality is a different defect, and asserting
    // a pinch there would be a claim the certificate beside it contradicts.
    if !certificate.manifold || !certificate.watertight {
        sentences.push(
            concat!(
                "The operands touch along a locus the result cannot represent as a ",
                "manifold boundary."
            )
            .to_string(),
        );
    }
    sentences.push(
        concat!(
            "Refused rather than returned (set allow_non_manifold=true to accept the ",
            "shell as built)"
        )
        .to_string(),
    );
    sentences.join(" ")
}

/// Tangency witness for ONE face pair (Task 47): the first two of the pair's
/// own meet curves that are geometrically coincident, if any.
///
/// A surface-surface system whose solution set carries a curve with
/// MULTIPLICITY TWO is a tangential (non-transversal) contact — the operands
/// touch along the locus instead of crossing it. The kernel's analytic
/// producers emit that multiplicity literally as two coincident curves: the
/// plane-cylinder parallel branch computes `chord_half_angle = acos(d/r)`,
/// which is `0` at exact tangency, so both chord generators land on the same
/// line (`create_cylinder_parallel_intersection_lines`).
///
/// The scan is deliberately PER PAIR. Two coincident curves reaching the same
/// TARGET FACE from two DIFFERENT pairs is the ordinary #32 straddling-rim
/// routing duplicate, which `split_faces_along_curves`'s Phase B dedup
/// correctly collapses; only a repeat inside one pair's own solution set means
/// tangency. Coplanar imprint cuts are excluded for the same reason — they are
/// boundary segments of the opposite face, not roots of a surface system.
///
/// `tol` is the boolean's own distance tolerance, threaded from
/// `options.common.tolerance`, and the coincidence test is the shared
/// [`curves_geometrically_coincident`] 5-sample scheme, so two genuinely
/// distinct chord generators separated by at least `tol` are never read as a
/// tangency.
pub(super) fn tangential_double_curve(
    model: &BRepModel,
    fi: &FaceIntersection,
    tol: f64,
) -> Option<(CurveId, CurveId)> {
    for (i, first) in fi.curves.iter().enumerate() {
        for second in fi.curves.iter().skip(i + 1) {
            if curves_geometrically_coincident(model, first.curve_id, second.curve_id, tol) {
                return Some((first.curve_id, second.curve_id));
            }
        }
    }
    None
}

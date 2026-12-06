use super::*;

/// Reconstruct topology from selected faces.
///
/// `operation` and `solid_b` are threaded through so
/// `build_shells_from_faces` can flip the orientation of B-origin
/// faces in `BooleanOp::Difference`. Without this flip, the cutter's
/// side walls retain their cutter-outward normal (pointing radially
/// away from the cutter centre) — which, after Difference, points
/// INTO the surrounding material rather than into the hole. Mass
/// properties then integrate +V_hole instead of -V_hole and report
/// V(box - hole) ≈ V_box + V_hole.
pub(super) fn reconstruct_topology(
    model: &mut BRepModel,
    faces: Vec<SplitFace>,
    options: &BooleanOptions,
    operation: BooleanOp,
    solid_b: SolidId,
) -> OperationResult<SolidId> {
    // Build shells from faces
    let shells = build_shells_from_faces(model, faces, options, operation, solid_b)?;

    // Create solid from shells
    if shells.is_empty() {
        return Err(OperationError::InvalidBRep(
            "No valid shells created".to_string(),
        ));
    }

    // Which shell is the OUTER boundary, and are the rest genuinely VOIDS?
    //
    // A `Solid` is a single lump: one `outer_shell` plus `inner_shells`, which
    // are voids BY DEFINITION. The previous code declared `shells[0]` the outer
    // boundary and every other shell a void, testing neither claim — and
    // `shells[0]` is merely whichever component `group_faces_by_adjacency`
    // happened to emit first. For a genuine enclosed void (B strictly inside A
    // under Difference) nothing guaranteed that first component was the
    // ENCLOSING shell rather than the CAVITY, and reporting a cavity as the body
    // inverts the part.
    //
    // So the outer shell is now picked by measured extent and each remaining
    // shell's status is PROVED from points ON that shell and the sign of the
    // volume it encloses (see `classify_non_outer_shell`; generalized winding
    // number over the outer shell's own tessellation — the same classifier
    // `classify_point_gwn` uses for face selection).
    //
    // A shell that is NOT enclosed is a disjoint PEER BODY, not a void, and it
    // is filed as one: `Solid::peer_shells`, the same-orientation sibling slot.
    // That closed the last certified lie in this pipeline. While peers were
    // filed as `inner_shells`, the consumers disagreed about the same result —
    // `Solid::compute_mass_properties` SUBTRACTED the peer,
    // `solid_outer_face_count` could not see its faces, and the
    // mesh/tessellation path summed it POSITIVELY — so a union of two disjoint
    // 10³ boxes reported volume 1000 or 2000 depending on who asked, with 6 of
    // its 12 faces invisible to the O(1) count, under a SOUND certificate.
    //
    // Refusal was NOT the fix, and deliberately so: multi-lump results are
    // legitimate geometry the oracles verify. `box_sphere_conquered_band_gate`
    // (#91) pins two explicitly DISJOINT box∘sphere union cells against a 96³
    // grid truth, and `rotated_box_booleans_match_mc_truth` /
    // `tilted_box_booleans_match_mc_truth` pin a four-body Difference against
    // Monte-Carlo truth. Refusing would destroy working, oracle-verified
    // geometry to hide a bookkeeping defect. Instead the bookkeeping was fixed
    // and the multi-body count is DISCLOSED — on the pipeline trace below AND
    // on the solid's certificate (`ValidityCertificate::peer_count`).
    let (outer_shell, void_shells, peer_shells) = if shells.len() == 1 {
        (shells[0], Vec::new(), Vec::new())
    } else {
        // One coarse mesh per shell; every measure below reads it. Measuring
        // through the MESH rather than the loop vertices is load-bearing: a
        // sphere void is ONE closed-seam face whose loop carries no usable
        // corner geometry at all, so a vertex-only probe cannot even locate
        // it — and "cannot locate" must never become "not enclosed", which
        // would refuse the box-minus-contained-sphere void the pipeline has
        // always supported.
        let probes: Vec<(ShellId, Option<ShellProbe>)> = shells
            .iter()
            .map(|&s| {
                (
                    s,
                    ShellProbe::of(model, s, &crate::tessellation::TessellationParams::coarse()),
                )
            })
            .collect();

        // Largest mesh-bbox volume wins; a tie (or an unmeasurable shell)
        // falls back to the lower ShellId so the choice is deterministic.
        let outer_shell = probes
            .iter()
            .max_by(|(sx, px), (sy, py)| {
                let vx = px.as_ref().map(|p| p.bbox_volume).unwrap_or(0.0);
                let vy = py.as_ref().map(|p| p.bbox_volume).unwrap_or(0.0);
                vx.partial_cmp(&vy)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(sy.cmp(sx))
            })
            .map(|(s, _)| *s)
            .unwrap_or(shells[0]);

        let outer_tris: &[[Point3; 3]] = probes
            .iter()
            .find(|(s, _)| *s == outer_shell)
            .and_then(|(_, p)| p.as_ref())
            .map(|p| p.triangles.as_slice())
            .unwrap_or(&[]);

        // Every non-outer shell is SORTED by its proved status (see
        // `classify_non_outer_shell`): a cavity is a VOID, a separate lump of
        // material is a PEER BODY. Both are retained — dropping a peer would
        // delete real material (a severed plate would come back as one half) —
        // and they go to different slots on `Solid`, so mass-props, the
        // boundary-face count and the mesh path agree about the same result.
        let mut voids: Vec<ShellId> = Vec::new();
        let mut peers: Vec<ShellId> = Vec::new();
        for (shell_id, probe) in probes.iter() {
            if *shell_id == outer_shell {
                continue;
            }
            match classify_non_outer_shell(
                model,
                *shell_id,
                probe.as_ref(),
                outer_shell,
                outer_tris,
            )? {
                ShellStatus::Void => voids.push(*shell_id),
                ShellStatus::Peer => peers.push(*shell_id),
            }
        }
        (outer_shell, voids, peers)
    };

    if !peer_shells.is_empty() {
        // Disclosure, not a refusal: a union of operands that never touched, or
        // a difference that severs a body, is a legitimate multi-lump result
        // whose geometry the MC/grid oracles measure as correct. The count also
        // reaches the agent on the solid's certificate (`peer_count`) — this
        // trace is the pipeline-local echo of the same fact.
        pipeline_trace(format_args!(
            "stage=reconstruct_topology MULTI_BODY: result is {} disjoint bodies \
             (outer={outer_shell}, peers={peer_shells:?}, voids={void_shells:?}); \
             peers ADD to mass and are visible to boundary-face queries",
            1 + peer_shells.len(),
        ));
    }

    let mut solid = crate::primitives::solid::Solid::new(0, outer_shell);
    // This solid exists because operands were consumed to build it. Stamped
    // here, at the one place a boolean result is constructed, so the kind is a
    // consequence of what happened rather than something a caller declared and
    // could have got wrong. See `SolidRole`.
    solid.attributes.role = crate::primitives::solid::SolidRole::Derived;
    let solid_id = model.solids.add(solid);

    // Attach the remaining shells to the slot their PROVED status earned.
    for shell_id in void_shells {
        if let Some(solid_mut) = model.solids.get_mut(solid_id) {
            solid_mut.add_inner_shell(shell_id);
        }
    }
    for shell_id in peer_shells {
        if let Some(solid_mut) = model.solids.get_mut(solid_id) {
            solid_mut.add_peer_shell(shell_id);
        }
    }

    Ok(solid_id)
}

/// A shell measured through its own COARSE tessellation: the triangles used to
/// answer "does this shell enclose that point?" (and to supply probe points ON
/// the shell), the signed volume they enclose, and the bbox volume used to rank
/// candidate outer shells.
///
/// Measuring through the MESH, not the loop vertices, is deliberate. A sphere
/// void is a SINGLE closed-seam face whose loop carries no corner geometry, so
/// a vertex-only measure returns nothing for it — and "unmeasurable" would then
/// read as "not enclosed" and refuse the box-minus-contained-sphere void this
/// pipeline has always produced correctly.
struct ShellProbe {
    triangles: Vec<[Point3; 3]>,
    /// Signed volume the shell's facets enclose (divergence theorem about one
    /// of its own vertices): positive when its faces point outward, negative
    /// for a cavity whose faces point into it.
    signed_volume: f64,
    bbox_volume: f64,
}

impl ShellProbe {
    /// `None` when the shell is missing or tessellates to nothing — a state
    /// from which no enclosure claim can be made, so the caller files the
    /// shell as a peer body (not proven enclosed) rather than asserting a void
    /// it cannot back.
    fn of(
        model: &BRepModel,
        shell_id: ShellId,
        params: &crate::tessellation::TessellationParams,
    ) -> Option<Self> {
        use crate::tessellation::edge_cache::EdgeSampleCache;
        use crate::tessellation::{tessellate_shell, TriangleMesh};

        let shell = model.shells.get(shell_id)?;
        // The first probe of every shell is COARSE, for the same reason
        // `solid_gwn_triangles` is coarse: the only consumers are a winding-
        // number SIGN and an extent ranking, neither of which is sensitive to
        // facet density for points that are not within faceting error of the
        // surface. Points that ARE within that error (a void close to a
        // curved wall) are re-judged by `classify_non_outer_shell` against a
        // finer probe of the outer shell.
        let cache = EdgeSampleCache::new(params);
        let mut mesh = TriangleMesh::new();
        tessellate_shell(shell, model, params, &cache, &mut mesh);

        let triangles: Vec<[Point3; 3]> = mesh
            .triangles
            .iter()
            .filter_map(|t| {
                Some([
                    mesh.vertices.get(t[0] as usize)?.position,
                    mesh.vertices.get(t[1] as usize)?.position,
                    mesh.vertices.get(t[2] as usize)?.position,
                ])
            })
            .collect();
        if triangles.is_empty() {
            return None;
        }

        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        let mut n = 0.0_f64;
        for tri in &triangles {
            for p in tri {
                n += 1.0;
                for (k, c) in [p.x, p.y, p.z].into_iter().enumerate() {
                    lo[k] = lo[k].min(c);
                    hi[k] = hi[k].max(c);
                }
            }
        }
        if n == 0.0 || !(lo[0].is_finite() && hi[0].is_finite()) {
            return None;
        }
        // Each span is floored at a positive epsilon so a shell that is planar
        // on one axis still ranks by its other two rather than collapsing to 0.
        let bbox_volume = (0..3)
            .map(|k| (hi[k] - lo[k]).max(f64::MIN_POSITIVE))
            .product();
        let reference = triangles[0][0].to_vec();
        let six_volume: f64 = triangles
            .iter()
            .map(|t| {
                let (a, b, c) = (
                    t[0].to_vec() - reference,
                    t[1].to_vec() - reference,
                    t[2].to_vec() - reference,
                );
                a.dot(&b.cross(&c))
            })
            .sum();
        Some(ShellProbe {
            triangles,
            signed_volume: six_volume / 6.0,
            bbox_volume,
        })
    }
}

/// What a non-outer shell of a boolean result is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellStatus {
    /// A cavity inside the material (`Solid::inner_shells`).
    Void,
    /// A separate lump of material (`Solid::peer_shells`).
    Peer,
}

/// Most probe points taken from one candidate shell.
const SHELL_PROBE_SAMPLES: usize = 16;

/// Classify a non-outer shell of a boolean result as a void or a peer body.
///
/// Two measured facts decide it, and neither is the shell's centroid:
///
/// * **Is the shell enclosed by the outer shell?** Tested at points ON the
///   candidate shell (centroids of its own coarse facets), each classified by
///   the generalized winding number over a mesh of the outer shell. The
///   shells of a boolean result are disjoint closed surfaces, so every point
///   of the candidate is on the same side of the outer boundary. The centroid
///   is not a point of the shell: a toroidal cavity inside a ring has its
///   centroid on the ring's axis, in the hole, OUTSIDE the material, and the
///   old centroid test filed that cavity as a second body.
/// * **Which way does the shell face?** The signed volume it encloses. A
///   void's faces point into the cavity, away from the material, so it
///   encloses negative volume; a body encloses positive volume.
///
/// Enclosed and negative is a void. Positive is a peer body, enclosed or not:
/// a lump of material floating inside a cavity is inside the outer shell yet is
/// material, which the old test filed as a void.
///
/// **A mesh is only as good as its chord error.** A coarse outer mesh sits
/// inside a convex wall by its sagitta (about 0.6 for an R = 50 wall at 20
/// segments), so a void closer to that wall than the sagitta has sample
/// points the coarse mesh reads as OUTSIDE. Every verdict that could be such
/// a misreading — samples that disagree, no confident sample, or an inward-
/// facing shell read as outside all material — is therefore re-judged against
/// progressively finer meshes of the outer shell (`coarse`, then `default`,
/// then `fine`). Only a verdict that survives the finest mesh is refused.
///
/// A shell with no probe (missing, or tessellating to nothing) keeps the
/// long-standing reading: not proven enclosed, so a peer body.
fn classify_non_outer_shell(
    model: &BRepModel,
    shell_id: ShellId,
    probe: Option<&ShellProbe>,
    outer_shell: ShellId,
    coarse_outer_tris: &[[Point3; 3]],
) -> OperationResult<ShellStatus> {
    use crate::tessellation::TessellationParams;

    let Some(probe) = probe else {
        return Ok(ShellStatus::Peer);
    };
    if coarse_outer_tris.is_empty() {
        return Ok(ShellStatus::Peer);
    }

    let volume = probe.signed_volume;
    if !volume.is_finite() || volume.abs() <= 1e-9 * probe.bbox_volume {
        return Err(OperationError::InvalidBRep(format!(
            concat!(
                "boolean result shell {} encloses no measurable volume ",
                "(signed {:e}); whether it is a void or a separate body cannot ",
                "be decided"
            ),
            shell_id, volume
        )));
    }

    let stride = (probe.triangles.len() / SHELL_PROBE_SAMPLES).max(1);
    let samples: Vec<Point3> = probe
        .triangles
        .iter()
        .step_by(stride)
        .map(|tri| {
            Point3::new(
                (tri[0].x + tri[1].x + tri[2].x) / 3.0,
                (tri[0].y + tri[1].y + tri[2].y) / 3.0,
                (tri[0].z + tri[1].z + tri[2].z) / 3.0,
            )
        })
        .collect();

    // The coarse mesh is already in hand; the finer ones are built only when
    // the coarse verdict is one a chord error could have produced.
    let mut last_undecided = String::new();
    for tier in 0..3 {
        let finer;
        let outer_tris: &[[Point3; 3]] = match tier {
            0 => coarse_outer_tris,
            _ => {
                let params = if tier == 1 {
                    TessellationParams::default()
                } else {
                    TessellationParams::fine()
                };
                finer = ShellProbe::of(model, outer_shell, &params);
                match finer.as_ref() {
                    Some(p) => p.triangles.as_slice(),
                    None => continue,
                }
            }
        };
        match judge_shell_against(shell_id, &samples, volume, outer_tris) {
            ShellVerdict::Decided(status) => return Ok(status),
            ShellVerdict::Undecided(reason) => last_undecided = reason,
        }
    }
    Err(OperationError::InvalidBRep(format!(
        concat!(
            "boolean result shell {}: {}, even against the finest mesh of the ",
            "outer shell; it is neither provably a void nor a separate body"
        ),
        shell_id, last_undecided
    )))
}

/// One mesh's verdict on a candidate shell.
enum ShellVerdict {
    Decided(ShellStatus),
    /// A verdict a chord error of `outer_tris` could have produced; the
    /// reason, for the refusal if no finer mesh settles it.
    Undecided(String),
}

fn judge_shell_against(
    shell_id: ShellId,
    samples: &[Point3],
    volume: f64,
    outer_tris: &[[Point3; 3]],
) -> ShellVerdict {
    use crate::math::winding_number::{classify_by_winding, WindingClassification};

    let (mut inside, mut outside) = (0usize, 0usize);
    for point in samples {
        match classify_by_winding(point, outer_tris) {
            WindingClassification::Inside => inside += 1,
            WindingClassification::Outside => outside += 1,
            WindingClassification::LowConfidence { .. } => {}
        }
    }
    if inside > 0 && outside > 0 {
        return ShellVerdict::Undecided(format!(
            "{inside} sample point(s) read inside the outer shell and {outside} outside it"
        ));
    }
    if inside == 0 && outside == 0 {
        return ShellVerdict::Undecided(
            "every sample point lies within the winding-number confidence band".to_string(),
        );
    }
    let enclosed = inside > 0;
    match (enclosed, volume < 0.0) {
        (true, true) => ShellVerdict::Decided(ShellStatus::Void),
        (_, false) => ShellVerdict::Decided(ShellStatus::Peer),
        (false, true) => ShellVerdict::Undecided(format!(
            "shell {shell_id} faces inward (encloses {volume:.6}) but reads outside the outer shell"
        )),
    }
}

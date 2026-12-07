use super::*;

/// Perform Boolean operation on two solids
/// Format a "by surface-type" histogram for a slice of split faces.
///
/// Returns a string like `"Plane=12 Sphere=4 Cylinder=2"`. Used by the
/// `debug!` traces in [`boolean_operation`] and friends so the test
/// `tests::test_box_minus_sphere_diff_curved_face_survives` can pinpoint
/// which pipeline stage drops the curved (non-planar) faces.
fn surface_type_histogram(model: &BRepModel, faces: &[SplitFace]) -> String {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for f in faces {
        let key = match model.surfaces.get(f.surface).map(|s| s.surface_type()) {
            Some(t) => format!("{:?}", t),
            None => "Missing".to_string(),
        };
        *counts.entry(key).or_insert(0) += 1;
    }
    let mut parts: Vec<(String, usize)> = counts.into_iter().collect();
    parts.sort_by(|a, b| a.0.cmp(&b.0));
    parts
        .into_iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Build the shared-corner registry for task #17 watertight corefinement.
///
/// Each shareable cut curve (a plane × non-analytic meet arc) contributes its
/// two endpoints. Endpoints that lie at the SAME pocket corner — but disagree
/// by the marching-SSI fit residual because they came from two independent
/// curve fits — are clustered and replaced by a SINGLE shared corner
/// `VertexId` (placed at the cluster centroid). The returned map gives, per
/// shareable `CurveId`, the `(start, end)` corner vertices both operands must
/// use, so the arcs close into a loop on the freeform face and every cut edge
/// is shared by exactly two faces.
///
/// The clustering radius is derived from the natural GAP in the sorted
/// endpoint-pair distance spectrum: intra-corner pairs (fit residual, ~1e-2)
/// are separated from inter-corner pairs (feature spacing, ~1e0) by a wide
/// gap, so a cut placed in that gap merges only true corner-mates. This is
/// fully independent of the global weld tolerance used downstream by
/// `canonicalise_face_edges_by_position` (which stays tight for #35).
fn build_shared_corner_endpoints(
    model: &mut BRepModel,
    shareable_curves: &HashSet<CurveId>,
    tolerance: &Tolerance,
) -> HashMap<CurveId, (VertexId, VertexId)> {
    let mut result: HashMap<CurveId, (VertexId, VertexId)> = HashMap::new();
    if shareable_curves.len() < 2 {
        return result;
    }

    // (curve_id, end_index 0|1, position) for every shareable-curve endpoint.
    let mut endpoints: Vec<(CurveId, usize, Point3)> = Vec::new();
    let mut ordered_curves: Vec<CurveId> = shareable_curves.iter().copied().collect();
    ordered_curves.sort_unstable();
    for cid in &ordered_curves {
        let Some(curve) = model.curves.get(*cid) else {
            continue;
        };
        // The curve's own ends (an Ellipse runs over [0, 2pi], not [0, 1]).
        let range = curve.parameter_range();
        let (Ok(sp), Ok(ep)) = (curve.evaluate(range.start), curve.evaluate(range.end)) else {
            continue;
        };
        endpoints.push((*cid, 0, sp.position));
        endpoints.push((*cid, 1, ep.position));
    }
    let n = endpoints.len();
    if n < 2 {
        return result;
    }

    // All cross-curve endpoint-pair distances, ascending. Intra-corner pairs
    // (two arcs that meet at one pocket corner, separated only by the SSI fit
    // residual) form a tight low band; everything else (distinct corners, the
    // far side of the feature) sits in a high band. The two bands are
    // separated by a wide multiplicative gap because a fit residual (~1e-2) is
    // orders below any real feature dimension. The corner-cluster radius is
    // placed in that gap.
    let global_tol = tolerance.distance();
    let mut pair_dists: Vec<f64> = Vec::new();
    for i in 0..n {
        for j in (i + 1)..n {
            if endpoints[i].0 == endpoints[j].0 {
                continue;
            }
            let dx = endpoints[i].2.x - endpoints[j].2.x;
            let dy = endpoints[i].2.y - endpoints[j].2.y;
            let dz = endpoints[i].2.z - endpoints[j].2.z;
            pair_dists.push((dx * dx + dy * dy + dz * dz).sqrt());
        }
    }
    pair_dists.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    // The smallest pair must be a genuine near-coincidence (above the weld
    // tolerance — otherwise the existing weld already unifies it — but still a
    // small residual, not a feature). Locate the widest multiplicative jump
    // and place the radius there; require a ≥4× jump so two distinct corners
    // can never be merged (feature/residual ratios are far larger in
    // practice). The radius is capped below the high band so it can only ever
    // link true corner-mates.
    let radius = {
        let mut radius = global_tol;
        let mut best_ratio = 4.0;
        for w in pair_dists.windows(2) {
            let (lo, hi) = (w[0], w[1]);
            if lo <= global_tol {
                continue;
            }
            let ratio = hi / lo;
            if ratio > best_ratio {
                best_ratio = ratio;
                radius = 0.5 * (lo + hi);
            }
        }
        radius
    };
    // No corner band above the weld tolerance → nothing to merge here.
    if radius <= global_tol {
        return result;
    }
    let radius_sq = radius * radius;

    // Single-linkage union-find over endpoints within `radius`. Endpoints of
    // the SAME curve are never linked (an arc never collapses to a point).
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut Vec<usize>, mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    for i in 0..n {
        for j in (i + 1)..n {
            if endpoints[i].0 == endpoints[j].0 {
                continue;
            }
            let dx = endpoints[i].2.x - endpoints[j].2.x;
            let dy = endpoints[i].2.y - endpoints[j].2.y;
            let dz = endpoints[i].2.z - endpoints[j].2.z;
            if dx * dx + dy * dy + dz * dz <= radius_sq {
                let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
                if ri != rj {
                    parent[ri] = rj;
                }
            }
        }
    }

    // Cluster → centroid → single minted corner vertex. A singleton cluster
    // (an arc endpoint with no corner mate) keeps its own minted vertex; this
    // is the verbatim position the per-face split would have produced, so it
    // never regresses a curve that already welded cleanly.
    let mut clusters: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        clusters.entry(r).or_default().push(i);
    }
    let mut corner_vertex: HashMap<usize, VertexId> = HashMap::new();
    for (root, members) in &clusters {
        let mut cx = 0.0;
        let mut cy = 0.0;
        let mut cz = 0.0;
        for &m in members {
            cx += endpoints[m].2.x;
            cy += endpoints[m].2.y;
            cz += endpoints[m].2.z;
        }
        let k = members.len() as f64;
        let (cx, cy, cz) = (cx / k, cy / k, cz / k);
        // Mint a fresh vertex AT the centroid. `add_or_find` would coincide
        // with an existing model vertex only if one already sits within the
        // tight global tolerance — exactly the welded case, where reusing it
        // is correct. Then pin the position to the centroid so both members
        // resolve to an identical point.
        let vid = model.vertices.add_or_find(cx, cy, cz, global_tol);
        model.vertices.set_position(vid, cx, cy, cz);
        corner_vertex.insert(*root, vid);
    }

    for (idx, &(cid, end_idx, _)) in endpoints.iter().enumerate() {
        let root = find(&mut parent, idx);
        let Some(&vid) = corner_vertex.get(&root) else {
            continue;
        };
        let entry = result.entry(cid).or_insert((
            crate::primitives::vertex::INVALID_VERTEX_ID,
            crate::primitives::vertex::INVALID_VERTEX_ID,
        ));
        if end_idx == 0 {
            entry.0 = vid;
        } else {
            entry.1 = vid;
        }
    }

    if pipeline_trace_enabled() {
        eprintln!(
            "[bool] stage=build_shared_corner_endpoints curves={} endpoints={} clusters={} radius={:.4}",
            shareable_curves.len(),
            n,
            clusters.len(),
            radius,
        );
    }

    result
}

/// Split faces along intersection curves.
///
/// Each entry in the intersection list contributes curves to exactly one face
/// on `solid_a` (`face_a_id`) and one face on `solid_b` (`face_b_id`). We
/// preserve that parent-solid mapping into the per-face curve table so that
/// the downstream `SplitFace`s inherit their true origin rather than having
/// to re-derive it post-hoc (which mis-fires for newly created face IDs that
/// aren't yet in either solid's shell — see task #48).
pub(super) fn split_faces_along_curves(
    model: &mut BRepModel,
    intersections: &[FaceIntersection],
    solid_a: SolidId,
    solid_b: SolidId,
    options: &BooleanOptions,
) -> OperationResult<(Vec<SplitFace>, Vec<TangentialContact>)> {
    // TANGENTIAL-CONTACT WITNESS (Task 47). The scan reads `intersections`, the
    // IMMUTABLE input slice, which the routing loop and the #32 Phase B dedup
    // below only ever COPY curve ids out of — neither mutates it. So the witness
    // sees each pair's own solution set as the SSI produced it, whatever the
    // dedup later does to the per-target-face cut lists. Its position ahead of
    // the loop is for reading order, not for correctness.
    //
    // A doubled intersection curve WITHIN ONE face pair is the algebraic
    // signature of a DOUBLE ROOT: the two surfaces touch along that locus
    // without crossing it. `create_cylinder_parallel_intersection_lines` makes
    // this literal — at exact tangency `chord_half_angle = acos(d/r) = acos(1)
    // = 0`, so `offset1 == offset2` and the two chord generators collapse onto
    // the same line.
    //
    // The discriminator against the #32 Phase B duplicate below is the SOURCE
    // PAIR, and it is exact: #32's duplicate circle is routed onto the shared
    // cutter face by TWO DIFFERENT face pairs (each coplanar source fragment
    // meets the same cutter rim, curves 36 ≡ 37 from pairs (frag1, cutter) and
    // (frag2, cutter)); a tangency is TWO COINCIDENT CURVES FROM A SINGLE PAIR.
    // Phase B's per-target-face dedup cannot tell them apart, so it collapses
    // the doubled tangent generator to a single cut — and the arrangement then
    // produces one oversized component that the polyhedral `< 4 faces` guard in
    // `build_shells_from_faces` never inspects. That is how a typed refusal
    // became `Ok` carrying an open, non-manifold shell.
    //
    // This is a WITNESS, NOT a refusal, because the collapse is not always
    // wrong. Measured on the same box and post: a CONTAINED tangent post (the
    // post wholly inside the box's z-extent) unions and intersects SOUND
    // (euler=2) — the tangency is interior contact and the single cut is the
    // right answer — while the PROTRUDING post of the Task 45 fixture goes
    // unsound under both union and intersection, because there the tangent
    // locus reaches a free boundary and the solid pinches. Whether a tangency
    // is benign is a fact about the built result, so the witness only SCOPES
    // where `boolean_operation` is allowed to consult the certificate; the
    // certificate makes the call. Refusing here on the witness alone would
    // regress those two sound configurations.
    //
    // Only the proper-crossing meet curves are scanned. The per-face coplanar
    // imprint cuts (`coplanar_curves_a` / `_b`) are boundary segments of the
    // OPPOSITE face, not roots of a surface-surface system, so a repeat there
    // carries no tangency meaning.
    //
    // Pairs whose tangent locus falls outside either trimmed face never reach
    // here: the doubled generator is clipped away by `trim_line_to_planar_face`
    // upstream and the pair arrives with zero or one curve, so a cylinder
    // merely tangent to a wall's INFINITE plane, away from the face, produces
    // no witness. Skipped entirely under `allow_non_manifold`, exactly as the
    // sibling shell guard in `build_shells_from_faces` is: a caller who has
    // opted into non-manifold output gets the open shell it asked for.
    //
    // EVERY tangent pair is collected, not just the first. The Task 45 fixture is
    // tangent at TWO loci (the -x wall and the -y wall), and a refusal that named
    // one of them would under-report the geometry the caller has to fix.
    let mut tangential_contacts: Vec<TangentialContact> = Vec::new();
    if !options.allow_non_manifold {
        let tangency_tol = options.common.tolerance.distance();
        for intersection in intersections {
            if let Some((first, second)) =
                tangential_double_curve(model, intersection, tangency_tol)
            {
                tangential_contacts.push(TangentialContact {
                    face_a: intersection.face_a_id,
                    face_b: intersection.face_b_id,
                    first,
                    second,
                    tolerance: tangency_tol,
                });
            }
        }
    }

    let mut split_faces = Vec::new();
    let mut face_curves: HashMap<FaceId, (SolidId, Vec<CurveId>)> = HashMap::new();

    // Collect curves for each face, tagged with the solid the face came from.
    //
    // Two sources of cuts per intersection record:
    //   * `curves` — meet curves shared by both faces (proper-crossing
    //     case). Routed to both face_a and face_b's cut lists.
    //   * `coplanar_curves_a` / `coplanar_curves_b` — per-face cuts
    //     produced by Slice E's imprint-merge for coplanar overlapping
    //     faces. Each side's cuts are segments of the OPPOSITE face's
    //     boundary lying inside this face, and apply ONLY to this face.
    for intersection in intersections {
        let a_entry = face_curves
            .entry(intersection.face_a_id)
            .or_insert_with(|| (solid_a, Vec::new()));
        a_entry
            .1
            .extend(intersection.curves.iter().map(|c| c.curve_id));
        a_entry
            .1
            .extend(intersection.coplanar_curves_a.iter().map(|c| c.curve_id));

        let b_entry = face_curves
            .entry(intersection.face_b_id)
            .or_insert_with(|| (solid_b, Vec::new()));
        b_entry
            .1
            .extend(intersection.curves.iter().map(|c| c.curve_id));
        b_entry
            .1
            .extend(intersection.coplanar_curves_b.iter().map(|c| c.curve_id));
    }

    // #32 Phase B — straddling-rim coincident-curve dedup.
    //
    // When a prior boolean fragments a coplanar region into ring + disk faces
    // (the 2C coplanar-merge output), a straddling cutter rim meets BOTH
    // fragments' shared plane and each pair routes the SAME transverse circle
    // onto the shared cutter face — curves 36 ≡ 37, two geometrically
    // coincident cut rings. Their duplicate coincident cut edges corrupt the
    // cutter's arrangement into 3-face fans (χ<0), silently. The D-2 pair-void
    // filter (`drop_pair_curves_in_preexisting_holes`) has no purchase: the
    // circle STRADDLES the ring's hole, so it is not wholly inside either
    // trimmed face and both pairs legitimately emit it.
    //
    // Fix at the routing altitude: per TARGET face, drop any curve that is
    // geometrically coincident with a curve already kept for that same face,
    // keeping the FIRST (lowest-id) representative. Two coincident curves on
    // one face always split it identically, so a single edge along the shared
    // locus is all the DCEL needs — dropping the duplicate is geometrically
    // neutral, never removing a distinct cut. This is PER-TARGET-FACE: each
    // coplanar source fragment keeps its own single copy (its list has one
    // curve, so the loop is a no-op there); only the shared cutter list
    // `[36, 37, …]` collapses to `[36, …]`. It reuses the D-2 5-sample
    // coincidence scheme at the boolean's OWN distance tolerance (no looser
    // value), so concentric near-miss rims (radius gap ≥ tol) never merge.
    //
    // Determinism: the representative is the first occurrence in the per-face
    // `Vec`, whose order is the deterministic `intersections`-slice iteration
    // order (curve ids minted ascending within a batch → first == lowest id);
    // the coincidence test is symmetric point sampling. Cross-face HashMap
    // iteration order is immaterial — each face's kept list depends only on its
    // own `Vec`. Determinism-sweep operands are hole-free primitives with no
    // coincident coplanar fragments, so this loop provably no-ops there.
    let dedup_tol = options.common.tolerance.distance();
    for (fid, entry) in face_curves.iter_mut() {
        let curves = &mut entry.1;
        if curves.len() < 2 {
            continue;
        }
        let mut kept: Vec<CurveId> = Vec::with_capacity(curves.len());
        for &cid in curves.iter() {
            if kept
                .iter()
                .any(|&k| curves_geometrically_coincident(model, k, cid, dedup_tol))
            {
                if pipeline_trace_enabled() {
                    eprintln!(
                        "[bool]   phase-B dedup: face={fid:?} curve={cid:?} coincident with a kept cut — dropped",
                    );
                }
                continue;
            }
            kept.push(cid);
        }
        *curves = kept;
    }

    // Split each face, carrying its origin solid through to the SplitFace.
    // Iterate in SORTED face-id order: `face_curves` is a HashMap whose order is
    // seeded per process, and that order becomes the order of the `split_faces`
    // Vec — which every downstream order-sensitive pass (T-junction healing,
    // edge canonicalisation, adjacency grouping) consumes. A non-deterministic
    // face order makes a fragile weld resolve differently run-to-run (the sphere
    // corner-poke ∪ occasionally detaching a box corner, comp=2). Sorting makes
    // the whole Boolean reproducible.
    let intersected_faces: HashSet<FaceId> = face_curves.keys().copied().collect();
    let intersected_count = intersected_faces.len();

    // SHARED-IMPRINT corefinement (task #17): the set of intersection curves
    // that must produce a SINGLE shared cut edge across both operand faces,
    // rather than an independent per-face edge that later fails to weld.
    //
    // This is gated to intersections where at least one operand face is a
    // NON-ANALYTIC surface (NURBS / B-spline / ruled / revolution / offset).
    // For two analytic surfaces the existing position-weld
    // (`canonicalise_face_edges_by_position`) succeeds — both sides evaluate
    // the same closed-form curve to within 1e-12 — so the analytic boolean
    // core (poke matrix, box/cyl/sphere) is left completely untouched. For a
    // plane × NURBS cut the two operands produce GEOMETRICALLY DIVERGENT cut
    // arcs (a marching-squares fit on the freeform side vs. the planar edge on
    // the box side land ~1e-2 apart), so position-weld can never unify them.
    // Sharing the edge at creation makes them the SAME `EdgeId`, which both
    // makes the B-Rep manifold (each cut edge used by exactly 2 faces) AND
    // drives the tessellator's per-`EdgeId` `EdgeSampleCache` to emit
    // bit-identical boundary samples on both faces → watertight mesh.
    let shareable_curves: HashSet<CurveId> = {
        let mut set: HashSet<CurveId> = HashSet::new();
        for intersection in intersections {
            let a_analytic = face_surface_is_analytic(model, intersection.face_a_id);
            let b_analytic = face_surface_is_analytic(model, intersection.face_b_id);
            if a_analytic && b_analytic {
                // #35 Slice-1 Defect D — TARGETED analytic-saddle exception
                // (spec §5, "extend the machinery ONLY for curves that carry
                // crossing split-points"). Two analytic cylinders normally
                // rely on the position-weld, but the saddle ellipses must be
                // shared at ARC granularity across both walls. A curve that
                // carries `crossings` is the saddle signature — widen sharing
                // for THOSE curve_ids only, then fall through. The gate stays
                // intact for every non-saddle analytic pair (box/cyl/sphere/
                // cone carry no crossings → still short-circuited here), so
                // the analytic poke-matrix floor is untouched.
                for c in &intersection.curves {
                    if !c.crossings.is_empty() {
                        set.insert(c.curve_id);
                    }
                }
                continue;
            }
            // Only the proper-crossing meet curves are genuinely shared by
            // both faces; the coplanar per-face cuts apply to one side only.
            for c in &intersection.curves {
                set.insert(c.curve_id);
            }
        }
        set
    };
    // Registry: the canonical cut edge minted once per shareable curve_id and
    // reused by the opposite operand's face split.
    let mut shared_edges: HashMap<CurveId, EdgeId> = HashMap::new();

    // #35 Slice-1 Defect C/D — per-curve saddle crossing points and the
    // arc-edge registry. `curve_crossings` maps each saddle ellipse's
    // `curve_id` to its two mutual-crossing points (`center ± r·n̂`);
    // `presplit_saddle_ellipse_crossings` splits each ellipse there into four
    // shared-vertex arcs. `saddle_arc_edges` keys `(curve_id, arc_index)` to
    // the canonical arc `EdgeId` so the SECOND wall reuses the FIRST wall's
    // arcs verbatim (manifold by construction). Both are empty for every
    // non-saddle boolean → the saddle pre-split is inert.
    let curve_crossings: HashMap<CurveId, Vec<Point3>> = {
        let mut map: HashMap<CurveId, Vec<Point3>> = HashMap::new();
        for intersection in intersections {
            for c in &intersection.curves {
                if !c.crossings.is_empty() {
                    map.entry(c.curve_id).or_insert_with(|| c.crossings.clone());
                }
            }
        }
        map
    };
    let mut saddle_arc_edges: HashMap<(CurveId, u8), EdgeId> = HashMap::new();

    // GLOBAL SHARED-CORNER pre-pass (task #17 watertight). The plane × non-
    // analytic cut arcs that bound a pocket opening on the freeform face are
    // each an INDEPENDENT marching-squares fit, trimmed to its own bounding
    // planar wall (`clip_general_curve_by_face_membership`). Two adjacent arcs
    // that geometrically meet at a pocket CORNER (the box vertical edge ∩ the
    // freeform surface) therefore terminate at points that disagree on the
    // freeform-radial coordinate by the fit residual (~1e-2) — far above the
    // weld tolerance. On the freeform face the four arcs then fail to close
    // into a loop (the DCEL drops the open chain) so the pocket is never
    // imprinted, and the result splits into two shells (the unsplit freeform
    // body + the detached cutter walls).
    //
    // Fix: cluster the endpoints of all shareable cut curves into shared
    // CORNER vertices and force every arc that meets at a corner to terminate
    // at the SAME vertex on BOTH operands. The four arcs then close on the
    // freeform face, and every cut edge is shared by exactly two faces (one
    // per operand) → one watertight shell. The clustering tolerance is derived
    // from the natural gap in the endpoint-pair distance spectrum (intra-corner
    // fit-residual vs. inter-corner feature spacing), so it never merges
    // distinct corners and is independent of the (load-bearing, untouched)
    // global weld tolerance in `canonicalise_face_edges_by_position`.
    let shared_corner_endpoints =
        build_shared_corner_endpoints(model, &shareable_curves, &options.common.tolerance);

    let mut ordered_face_curves: Vec<(FaceId, (SolidId, Vec<CurveId>))> =
        face_curves.into_iter().collect();
    ordered_face_curves.sort_by_key(|(fid, _)| *fid);
    for (face_id, (origin_solid, curves)) in ordered_face_curves {
        let before = split_faces.len();
        let faces = split_face_by_curves(
            model,
            face_id,
            origin_solid,
            &curves,
            options,
            &shareable_curves,
            &mut shared_edges,
            &shared_corner_endpoints,
            &curve_crossings,
            &mut saddle_arc_edges,
        )?;
        let produced = faces.len();
        // Per-face diagnostic: input face's surface type → number of split
        // regions emitted. A `Sphere → 0` line is the smoking gun for
        // task #99 (curved face arrangement walker drops every region).
        let surf_kind = model
            .faces
            .get(face_id)
            .and_then(|f| model.surfaces.get(f.surface_id))
            .map(|s| format!("{:?}", s.surface_type()))
            .unwrap_or_else(|| "?".into());
        debug!(
            target: "geometry_engine::boolean",
            "  split_face_by_curves: face={} ({}) curves={} → {} split-region(s)",
            face_id,
            surf_kind,
            curves.len(),
            produced,
        );
        split_faces.extend(faces);
        let _ = before;
    }

    debug!(
        target: "geometry_engine::boolean",
        "split_faces_along_curves: intersected_faces={} → split_faces={} ({})",
        intersected_count,
        split_faces.len(),
        surface_type_histogram(model, &split_faces),
    );

    // A face that does NOT intersect any face on the other solid must still
    // flow into classification, otherwise it vanishes from the result. Two
    // common cases in boolean operands:
    //
    //   * A's cap sits entirely inside B (no face-pair intersection): still
    //     needs to be classified Inside B and kept for A ∩ B / dropped for
    //     A ∪ B.
    //   * B's cap sits entirely outside A: classified Outside A and dropped
    //     for A ∩ B.
    //
    // Before this step only intersected faces reached classify_split_faces,
    // which caused results to be bounded by the union of intersecting faces
    // instead of by the true inside/outside partitioning (task #48 tier-3
    // bbox tests).
    let before_a = split_faces.len();
    add_non_intersecting_faces(model, solid_a, &intersected_faces, &mut split_faces)?;
    let added_a = split_faces.len() - before_a;
    let before_b = split_faces.len();
    add_non_intersecting_faces(model, solid_b, &intersected_faces, &mut split_faces)?;
    let added_b = split_faces.len() - before_b;

    debug!(
        target: "geometry_engine::boolean",
        "split_faces_along_curves: AFTER add_non_intersecting → +{} from A, +{} from B; total={} ({})",
        added_a,
        added_b,
        split_faces.len(),
        surface_type_histogram(model, &split_faces),
    );

    Ok((split_faces, tangential_contacts))
}

/// Push every face of `solid` that is not in `intersected` into `out` as a
/// whole (unsplit) `SplitFace`. The origin solid is stamped directly.
pub(super) fn add_non_intersecting_faces(
    model: &BRepModel,
    solid: SolidId,
    intersected: &HashSet<FaceId>,
    out: &mut Vec<SplitFace>,
) -> OperationResult<()> {
    for face_id in get_solid_faces(model, solid)? {
        if intersected.contains(&face_id) {
            continue;
        }
        let face = model
            .faces
            .get(face_id)
            .ok_or_else(|| OperationError::InvalidInput {
                parameter: "face_id".to_string(),
                expected: "valid face ID".to_string(),
                received: format!("{face_id:?}"),
            })?;
        let surface_id = face.surface_id;
        // Task #36 Slice 3 completeness fix: preserve face-with-hole
        // topology when the active boolean doesn't intersect a
        // pre-existing holed face. The previous implementation flat-
        // tened outer + inner loops into a single `boundary_edges` bag
        // via `get_face_boundary_edges` and set `inner_loops: Vec::new()`,
        // which destroyed hole topology for any chained boolean
        // operation (e.g. cut A then cut B where B doesn't touch A's
        // holed face — A's hole vanished).
        let (boundary_edges, inner_loops) = get_face_outer_and_inner_loops(model, face_id)?;
        out.push(SplitFace {
            // True passthrough: copied whole, geometry untouched by the
            // boolean — the ONLY origin allowed to inherit its parent PID.
            was_split: false,
            original_face: face_id,
            surface: surface_id,
            boundary_edges,
            classification: FaceClassification::OnBoundary,
            from_solid: solid,
            interior_point: None,
            inner_loops,
        });
    }
    Ok(())
}

/// Whether a face's surface is an ANALYTIC primitive (plane / cylinder /
/// sphere / cone / torus). Non-analytic surfaces (NURBS, B-spline, ruled,
/// surface-of-revolution, offset) intersect via approximate marching, so two
/// operand faces produce divergent cut geometry that position-weld cannot
/// unify — those intersections route through the shared-imprint path. Missing
/// surfaces conservatively report `true` (treat as analytic) so an unexpected
/// store miss never silently widens the gated path.
fn face_surface_is_analytic(model: &BRepModel, face_id: FaceId) -> bool {
    model
        .faces
        .get(face_id)
        .and_then(|f| model.surfaces.get(f.surface_id))
        .map(|s| {
            matches!(
                s.surface_type(),
                SurfaceType::Plane
                    | SurfaceType::Cylinder
                    | SurfaceType::Sphere
                    | SurfaceType::Cone
                    | SurfaceType::Torus
            )
        })
        .unwrap_or(true)
}

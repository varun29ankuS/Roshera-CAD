use super::*;

/// Merge sibling [`SplitFace`]s that share a source face into a
/// face-with-hole topology hint (Task #36 Slice 2).
///
/// When [`split_face_by_curves`] cuts one source face into multiple
/// disjoint DCEL cycles — e.g. a target box's top face cut by a
/// hexagonal-prism cutter emits an outer rectangular fragment plus a
/// separate hexagonal-disc fragment — the resulting [`SplitFace`]s are
/// siblings with no structural link. Downstream
/// [`build_shells_from_faces`] would then place the two fragments into
/// disconnected shell components and reject the result as "<4 faces",
/// or for closed-manifold solids emit two disjoint solids in place of
/// one face-with-hole.
///
/// This pass restores the parent–child relationship:
///
///   1. Group [`SplitFace`]s by `(original_face, from_solid)`.
///   2. Within each group of ≥2 fragments, project every fragment's
///      boundary cycle to the shared surface's UV space and compute a
///      representative interior UV point (centroid of the projected
///      polygon).
///   3. For each pair `(outer, inner)`, if `outer`'s UV polygon
///      contains `inner`'s interior UV **and** the active boolean
///      operation's selection rule would keep `outer` while dropping
///      `inner`, attach `inner`'s reversed boundary to
///      `outer.inner_loops` and mark `inner` for removal. Reversing
///      flips both the edge order and each edge's `forward` bit so
///      the hole walks against the outer's winding (the B-Rep
///      convention).
///   4. Drop the marked fragments; survivors carry the nesting
///      through to selection and topology reconstruction.
///
/// **Slice 2 scope** (deliberate limitations):
///
/// * Direct (2-level) containment only. Deep hierarchies — an inner
///   ring that itself contains another inner ring — take the first
///   matching outer non-deterministically and may mis-route nesting.
///   Not exercised by Task #36's hex-cut repro; the full containment
///   DAG is a follow-up.
/// * Operation-aware: nesting only happens when the active operation
///   would select `outer` and drop `inner`. For `Intersection`, where
///   the outer rectangular fragment is dropped and the inner hex disc
///   is kept, no nesting fires — the two fragments stay as siblings
///   and downstream topology reconstruction handles them via the
///   pre-Slice-2 path.
/// * Classification correctness is a prerequisite: if
///   [`classify_face_relative_to_solid`] returns the wrong verdict
///   for either fragment, this pass cannot recover (no merge fires).
///   That bug is tracked separately in Task #36 follow-up work.
///
/// **Failure handling**: UV projection of a boundary cycle can fail
/// when the projected polygon crosses a parametric seam (e.g. a
/// closed cycle on a cylinder). Such fragments are left unmerged and
/// the pass proceeds. The merge pass is purely a hint to downstream
/// topology; a missing hint preserves the pre-Slice-2 behaviour for
/// that fragment, so the failure mode is "no improvement", not
/// "regression".
pub(super) fn merge_same_origin_fragments(
    model: &BRepModel,
    faces: Vec<SplitFace>,
    operation: BooleanOp,
    solid_a: SolidId,
    solid_b: SolidId,
    tolerance: &Tolerance,
) -> Vec<SplitFace> {
    // 1. Group fragments by (original_face, from_solid).
    let mut groups: HashMap<(FaceId, SolidId), Vec<usize>> = HashMap::new();
    for (i, f) in faces.iter().enumerate() {
        groups
            .entry((f.original_face, f.from_solid))
            .or_default()
            .push(i);
    }

    let mut absorbed: HashSet<usize> = HashSet::new();
    let mut nesting: HashMap<usize, Vec<Vec<(EdgeId, bool)>>> = HashMap::new();
    // Kept islands whose rim has already been attached as a hole to some
    // kept outer (see the both-kept branch below). Ensures a single
    // attachment when several nested outers could contain the island —
    // first containing outer wins, mirroring the `absorbed` semantics.
    let mut attached_kept: HashSet<usize> = HashSet::new();

    for indices in groups.values() {
        if indices.len() < 2 {
            continue;
        }

        // A planar face with a readable boundary was nested exactly when it
        // was split (`nest_planar_regions`): each fragment already carries
        // its holes, and an inner fragment sits in its outer's hole, not on
        // its material. Attaching it again would give the outer a second,
        // overlapping hole.
        let original_face = faces[indices[0]].original_face;
        if PlanarBoundary::of_face(model, original_face, tolerance).is_some() {
            continue;
        }

        // All fragments in a group share the source face's surface (the
        // split pipeline never reassigns surface ids).
        let surface_id = faces[indices[0]].surface;
        let surface = match model.surfaces.get(surface_id) {
            Some(s) => s,
            None => continue,
        };

        // Skip closed-surface (sphere) splits. `split_sphere_face_by_circles`
        // already emits a COMPLETE partition — either disjoint caps + a central
        // region, or, for mutually-intersecting cut circles (corner poke), the
        // full spherical arrangement. Those faces tile the sphere; none is a
        // hole of another. The UV-polygon containment test below is meant for
        // planar face-with-hole nesting (e.g. a hex cut in a box cap) and
        // misfires on sphere faces (their (u, v) projections wrap and overlap),
        // wrongly nesting several arrangement faces as inner loops of one —
        // which then falls to the non-conforming fallback mesher and leaves an
        // open seam (sphere corner-poke ∪).
        if surface
            .as_any()
            .downcast_ref::<crate::primitives::surface::Sphere>()
            .is_some()
        {
            continue;
        }

        // Densified UV polygon of a boundary cycle. CRITICAL for #35: sample
        // each boundary EDGE's curve (not just its endpoints) so the polygon
        // FOLLOWS arcs. Using only cycle vertices builds the inscribed CHORD
        // polygon — for a curved cap boundary split into a few arcs (e.g. an
        // r40 cap rim as 3 arcs), that polygon's incircle is ~r/2, so a hole
        // near the rim (a bolt hole at radius 30 inside an r40 cap) tests
        // OUTSIDE the chord triangle and the containment check below wrongly
        // rejects it — the new hole is never absorbed into the cap, its rim is
        // left only on the cutter wall, and the wall strands as its own shell
        // (#35: 2nd+ hole into a multi-inner-loop cap). Sampling each arc at
        // SAMPLES points (mirrors `is_point_in_face`) makes containment exact.
        let densify_uv = |edges: &[(EdgeId, bool)]| -> Option<Vec<(f64, f64)>> {
            const SAMPLES: usize = 8;
            let mut poly: Vec<(f64, f64)> = Vec::with_capacity(edges.len() * SAMPLES);
            for &(eid, fwd) in edges {
                let edge = model.edges.get(eid)?;
                let curve = model.curves.get(edge.curve_id)?;
                let (a, b) = (edge.param_range.start, edge.param_range.end);
                // Emit SAMPLES points in loop-traversal order, excluding the end
                // endpoint (supplied by the next edge's start) to avoid dupes.
                for k in 0..SAMPLES {
                    let f = k as f64 / SAMPLES as f64;
                    let t = if fwd {
                        a + (b - a) * f
                    } else {
                        b - (b - a) * f
                    };
                    let p = curve.point_at(t).ok()?;
                    let (u, v) = surface.closest_point(&p, *tolerance).ok()?;
                    poly.push((u, v));
                }
            }
            if poly.len() < 3 {
                None
            } else {
                Some(poly)
            }
        };

        // 2. Project each fragment's boundary cycle to a densified UV polygon.
        let mut polygons: HashMap<usize, Vec<(f64, f64)>> = HashMap::new();
        for &idx in indices {
            if let Some(poly) = densify_uv(&faces[idx].boundary_edges) {
                polygons.insert(idx, poly);
            }
        }

        // A candidate `inner` may only be nested into `outer` if it lies
        // in `outer`'s MATERIAL — inside its boundary AND outside every
        // EXISTING hole it already carries (inner_loops). Without this,
        // a fragment lying in `outer`'s pre-existing hole (the void)
        // passes the boundary-only containment test and gets attached as
        // a hole-within-a-hole → inner_loops=2 → invalid face-with-hole
        // → non-manifold solid. This only bites when `outer` already has
        // holes, i.e. when the operand is a COMPOSITE (prior boolean
        // result whose faces are annular); fresh primitive operands have
        // hole-free faces so the guard never changes their behaviour.
        // This is the #27 chained-union root cause.
        let inner_in_outer_hole = |outer_idx: usize, inner_poly: &[(f64, f64)]| -> bool {
            for hole in &faces[outer_idx].inner_loops {
                // Densified (arc-following) hole polygon — same reason as the
                // fragment polygons above: a chord polygon of a curved hole rim
                // is too small and would miss that `inner` lies in the hole.
                if let Some(hpoly) = densify_uv(hole) {
                    if uv_polygon_strictly_contains(&hpoly, inner_poly) {
                        return true;
                    }
                }
            }
            false
        };

        // 3. For every ordered pair (outer, inner) in this group, test
        // containment + the operation's keep/drop rule. The first
        // outer that contains an inner wins; subsequent containment
        // tests against the absorbed inner are skipped.
        //
        // Containment is "strict polygon-in-polygon": every vertex of
        // the inner's UV polygon must lie inside the outer's UV
        // polygon. A single-point centroid test would fire spuriously
        // for concentric polygons (e.g. a square inside a square
        // sharing a centroid — both centroids satisfy "lies inside the
        // other's polygon", giving an ambiguous direction). The
        // strict test is directional and correctly rejects siblings
        // whose UV bboxes overlap without one fully enclosing the
        // other.
        //
        // CANONICAL ORDERING (fix for #17 shared-cut-edge regression):
        // `7a7dbab` introduced a shared cut-edge registry keyed by
        // curve_id. The registry processes faces in FaceId order, which
        // depends on which operand is A and which is B — so A∪B and B∪A
        // assign different FaceIds to geometrically-identical fragments
        // of the coplanar cap. The `indices` vector inherits that
        // operand-order-dependent FaceId ordering; the greedy first-
        // outer-wins loop below then merges differently in each ordering
        // (one order's "first" is a small inner fragment; the other's
        // "first" is the large outer fragment), yielding 14 vs 15 faces.
        //
        // Fix: sort `indices` by DESCENDING absolute UV polygon area
        // before the outer/inner loops so the geometrically-largest
        // fragment is always visited first as the outer candidate.
        // Polygon area is a purely geometric property, invariant to
        // FaceId assignment and operand order. Fragments with no polygon
        // entry (area = 0.0) sort to the end — they are never valid
        // outer candidates and would have been skipped by the `None`
        // guard anyway. This is the minimal change: only the visitation
        // order is canonicalised; the containment algorithm is unchanged.
        let uv_poly_area = |idx: usize| -> f64 {
            // Shoelace formula for UV polygon area (unsigned).
            polygons.get(&idx).map_or(0.0_f64, |poly| {
                let n = poly.len();
                if n < 3 {
                    return 0.0;
                }
                let mut acc = 0.0_f64;
                for k in 0..n {
                    let (u1, v1) = poly[k];
                    let (u2, v2) = poly[(k + 1) % n];
                    acc += u1 * v2 - u2 * v1;
                }
                acc.abs() * 0.5
            })
        };
        // Build a sorted copy of `indices` (largest area first). The
        // source `indices` slice is owned by `groups` and is not
        // mutated here; the sort is local to this group's iteration.
        let mut sorted_indices: Vec<usize> = indices.clone();
        sorted_indices.sort_by(|&a, &b| {
            uv_poly_area(b)
                .partial_cmp(&uv_poly_area(a))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for &outer_idx in &sorted_indices {
            let outer_poly = match polygons.get(&outer_idx) {
                Some(p) => p,
                None => continue,
            };
            if !keep_under_operation(operation, &faces[outer_idx], solid_a, solid_b) {
                continue;
            }

            for &inner_idx in &sorted_indices {
                if outer_idx == inner_idx {
                    continue;
                }
                if absorbed.contains(&inner_idx) {
                    continue;
                }
                if keep_under_operation(operation, &faces[inner_idx], solid_a, solid_b) {
                    // Both fragments survive selection. Geometrically they
                    // are STILL an outer-with-hole + island pair: the outer
                    // must carry the island's rim as an inner loop (same
                    // EdgeIds, reversed winding) or the island shares no
                    // edges with the rest of the shell and strands in its
                    // own disconnected component — box∪cylinder with the
                    // cap flush on a box face (axial-poke ∪) failed exactly
                    // this way (`component 1 has only 1 planar face`).
                    // Attach the hole but do NOT absorb the island: both
                    // faces are kept and each rim edge ends up used twice
                    // (outer's hole + island's boundary) = manifold.
                    if !attached_kept.contains(&inner_idx) {
                        if let Some(inner_poly) = polygons.get(&inner_idx) {
                            if uv_polygon_strictly_contains(outer_poly, inner_poly)
                                && !inner_in_outer_hole(outer_idx, inner_poly)
                            {
                                // #32 same-domain-unify: coincident-coplanar cap
                                // MERGE. When the contained inner fragment tiles
                                // the outer's cut region and BOTH present the
                                // SAME union boundary (void on one side of their
                                // shared plane, union material on the other),
                                // they are ONE face and the seam between them is
                                // spurious (the overlapping-boss union's z=0
                                // bottom = ring `square−r` + coincident r-disk).
                                // Absorb the inner and add NO hole loop so the
                                // seam edges vanish from the result shell,
                                // instead of retaining a hole+island pair whose
                                // seam arcs a later straddling cut cannot resolve
                                // (edge multiplicity ≥3). The both-kept hole+
                                // island path below stays for the genuine-island
                                // case (inner internal / opposite facing), which
                                // fails the same-domain signature and is left for
                                // `cull_internal_coincident_faces`.
                                if coincident_coplanar_cap_merge(
                                    model,
                                    operation,
                                    &faces[outer_idx],
                                    &faces[inner_idx],
                                    solid_a,
                                    solid_b,
                                    tolerance,
                                ) {
                                    absorbed.insert(inner_idx);
                                    continue;
                                }
                                let reversed: Vec<(EdgeId, bool)> = faces[inner_idx]
                                    .boundary_edges
                                    .iter()
                                    .rev()
                                    .map(|(e, fwd)| (*e, !*fwd))
                                    .collect();
                                nesting.entry(outer_idx).or_default().push(reversed);
                                attached_kept.insert(inner_idx);
                            }
                        }
                    }
                    continue;
                }
                let inner_poly = match polygons.get(&inner_idx) {
                    Some(p) => p,
                    None => continue,
                };
                if !uv_polygon_strictly_contains(outer_poly, inner_poly)
                    || inner_in_outer_hole(outer_idx, inner_poly)
                {
                    continue;
                }

                // Reverse `inner.boundary_edges` for the hole loop: walk
                // edges in opposite order and flip each forward bit so
                // the hole winding is opposite the outer's, per the
                // B-Rep `LoopType::Inner` convention.
                let reversed: Vec<(EdgeId, bool)> = faces[inner_idx]
                    .boundary_edges
                    .iter()
                    .rev()
                    .map(|(e, fwd)| (*e, !*fwd))
                    .collect();
                nesting.entry(outer_idx).or_default().push(reversed);
                absorbed.insert(inner_idx);
            }
        }
    }

    // 4. Drop absorbed fragments; attach nesting to survivors.
    let mut result: Vec<SplitFace> = Vec::with_capacity(faces.len() - absorbed.len());
    for (i, mut f) in faces.into_iter().enumerate() {
        if absorbed.contains(&i) {
            continue;
        }
        if let Some(loops) = nesting.remove(&i) {
            f.inner_loops.extend(loops);
        }
        result.push(f);
    }
    result
}

/// Per-face keep rule under a boolean operation. Mirror of the rule
/// embedded in [`select_faces_for_operation`] (`Union`/`Intersection`/
/// `Difference` arms). Kept as a standalone helper so
/// [`merge_same_origin_fragments`] can pre-decide whether a candidate
/// outer/inner pair will land on opposite sides of selection. Must
/// stay in lockstep with the source-of-truth at the `select` site.
fn keep_under_operation(
    operation: BooleanOp,
    face: &SplitFace,
    solid_a: SolidId,
    solid_b: SolidId,
) -> bool {
    let from_a = face.from_solid == solid_a;
    let from_b = face.from_solid == solid_b;
    match operation {
        BooleanOp::Union => match face.classification {
            FaceClassification::Outside => true,
            FaceClassification::OnBoundary => from_a,
            FaceClassification::Inside => false,
        },
        BooleanOp::Intersection => match face.classification {
            FaceClassification::Inside => true,
            FaceClassification::OnBoundary => from_a,
            FaceClassification::Outside => false,
        },
        BooleanOp::Difference => match face.classification {
            FaceClassification::Outside => from_a,
            FaceClassification::Inside => from_b,
            FaceClassification::OnBoundary => false,
        },
    }
}

/// #32 same-domain-unify: decide whether a contained inner fragment and its
/// containing outer fragment (both KEPT under `Union`, both fragments of the
/// SAME planar source face) are in fact ONE face of the union whose shared
/// seam is spurious — so the caller ABSORBS the inner and adds NO hole loop,
/// dropping the seam edges from the result shell.
///
/// The canonical input is the overlapping-boss union's z=0 bottom: the plate's
/// bottom square is imprinted by the coincident r15 boss-base circle and split
/// into a ring (`square − r15`, kept `Outside`) plus a coincident r15 disk
/// (kept `OnBoundary` from A). The true union bottom is ONE 60×60 face; the
/// r15 seam is interior to it. Keeping the ring's hole + the disk island (the
/// both-kept default) leaves the seam arcs shared by the ring inner loop, the
/// disk boundary AND — after a straddling through-bore — an in-hole phantom,
/// i.e. edge multiplicity ≥3 → non-manifold (`f7_straddling_offset_*`).
///
/// Gate (all geometry-derived, orientation-agnostic; no winding read):
///  * `operation == Union` — scoped to the union path; intersection/difference
///    coincident handling is unchanged.
///  * both fragments carry the SAME **planar** surface (guaranteed by the
///    `(original_face, from_solid)` grouping) — the plane normal is constant,
///    so each fragment's ±ε probes step along the same direction and the two
///    signatures are directly comparable.
///  * each fragment is a CLEAN union boundary: exactly ONE of the two ε-probe
///    sides (`interior_point ± ε·n`) is union material (inside A **or** inside
///    B) and the other is void. A fragment with material on both sides is
///    internal (the flush-cap-on-top island) and is NOT merged — it fails this
///    test and falls to the hole+island path / `cull_internal_coincident_faces`.
///  * the two `(plus, minus)` material signatures are EQUAL — both boundaries
///    face the same way, so their common seam is interior to a single face.
///
/// FULLY-TILED ONLY. Containment (`uv_polygon_strictly_contains`, caller) plus
/// the equal clean-boundary signature restrict this to the coincident-EQUAL
/// concentric tile (ring + coincident disk). A partial coplanar overlap either
/// fails containment or yields a mismatched/unclean signature and is left
/// un-merged. LIMITATION (#32): partial coplanar overlaps and curved coincident
/// caps are not welded here — only the planar fully-tiled same-domain case.
fn coincident_coplanar_cap_merge(
    model: &BRepModel,
    operation: BooleanOp,
    outer: &SplitFace,
    inner: &SplitFace,
    solid_a: SolidId,
    solid_b: SolidId,
    tolerance: &Tolerance,
) -> bool {
    if operation != BooleanOp::Union {
        return false;
    }
    // Planar only: the cap-merge is defined for coplanar fragments. Both
    // fragments share the source face's surface, so testing the outer's
    // surface suffices.
    let Some(surface) = model.surfaces.get(outer.surface) else {
        return false;
    };
    if surface
        .as_any()
        .downcast_ref::<crate::primitives::surface::Plane>()
        .is_none()
    {
        return false;
    }

    // (plus-side material, minus-side material) along the fragment's surface
    // normal at its interior point. `None` when any geometric query fails —
    // the conservative outcome (no merge, keep the seam).
    //
    // Slice 5 (tolerance authority): ε derives from the authority
    // (ε_probe = 1000·τ_weld), and the per-side verdict is TRI-STATE. A
    // probe that classifies `OnBoundary` against either operand means the
    // geometry next to the probe is within the classifier's coincidence
    // band — i.e. there may be a feature THINNER than the band (a 1e-5
    // sliver wall standing on the seam) that the probe physically cannot
    // resolve. Treating that blindness as "void" is how the sliver-wall
    // union got silently flattened (the wall's footprint seam read as a
    // spurious same-domain seam and was merged away, stranding the wall as
    // an open component — the census thin-band RED). Undecidable evidence
    // refuses the merge; the hole+island path + the facing-based cull
    // handle the fragment correctly downstream.
    const EPS: f64 = crate::math::tolerance::authority::EPS_PROBE;
    let signature = |frag: &SplitFace| -> Option<(bool, bool)> {
        let p = get_face_interior_point(model, frag).ok()?;
        let s = model.surfaces.get(frag.surface)?;
        let (u, v) = s.closest_point(&p, *tolerance).ok()?;
        let sp = s.evaluate_full(u, v).ok()?;
        let n = sp.normal.normalize().ok()?;
        let material = |signed: f64| -> Option<bool> {
            let q = Point3::new(p.x + n.x * signed, p.y + n.y * signed, p.z + n.z * signed);
            let in_a = classify_point_relative_to_solid(model, q, solid_a, tolerance).ok()?;
            let in_b = classify_point_relative_to_solid(model, q, solid_b, tolerance).ok()?;
            // Either operand decisively Inside ⇒ material, regardless of the
            // other verdict (an OnBoundary elsewhere cannot un-make material).
            if matches!(in_a, FaceClassification::Inside)
                || matches!(in_b, FaceClassification::Inside)
            {
                return Some(true);
            }
            // "Void" needs BOTH to be decisively Outside; an OnBoundary means
            // the probe is inside the classifier's coincidence band of some
            // face — a feature THINNER than the band (the 1e-5 sliver wall)
            // is invisible to it, so blindness must not read as void.
            if matches!(in_a, FaceClassification::Outside)
                && matches!(in_b, FaceClassification::Outside)
            {
                return Some(false);
            }
            None // undecidable — refuse the merge (honest, conservative)
        };
        Some((material(EPS)?, material(-EPS)?))
    };

    let (Some(sig_outer), Some(sig_inner)) = (signature(outer), signature(inner)) else {
        return false;
    };
    // Clean boundary (exactly one side material) AND same facing.
    sig_outer.0 != sig_outer.1 && sig_outer == sig_inner
}

/// Same-Domain cull (#32 / #27 family): drop ANTI-coincident internal faces.
///
/// When a face is coincident (`OnBoundary`) with a face of the other solid, the
/// two operands either share material on the SAME side of the plane (same-
/// domain — a real boundary of the result; `select_faces_for_operation`'s
/// `OnBoundary → from_a` rule keeps one copy and dedups the other) OR they sit on
/// OPPOSITE sides (anti-domain — the face is sandwiched between A's interior and
/// B's interior, i.e. INTERNAL to the union, and must be removed). The selection
/// rule alone keeps the `from_a` copy unconditionally, so an anti-coincident
/// internal face survives and its rim ends up shared by THREE faces → odd Euler /
/// non-manifold. The canonical case: a cylinder boss whose base plane is
/// coincident with the box top it sits on (#32) — the box-top disc under the boss
/// is internal but was kept.
///
/// Discriminator (orientation-independent): probe one side of the face,
/// `p + ε·n`, and classify it against BOTH solids. If `inside(A) XOR inside(B)`
/// the solids are on opposite sides → internal → drop. If they agree, the side
/// is either shared material or shared void → same-domain boundary → keep.
/// Only `OnBoundary` faces are examined; Inside/Outside faces pass through.
pub(super) fn cull_internal_coincident_faces(
    model: &BRepModel,
    faces: Vec<SplitFace>,
    solid_a: SolidId,
    solid_b: SolidId,
    tolerance: &Tolerance,
) -> Vec<SplitFace> {
    faces
        .into_iter()
        .filter(|face| {
            if !matches!(face.classification, FaceClassification::OnBoundary) {
                return true;
            }
            // Anti-domain ⇒ internal ⇒ drop. Same-domain, or no evidence
            // (a geometric query failed) ⇒ keep.
            coincident_is_same_domain(model, face, solid_a, solid_b, tolerance).unwrap_or(true)
        })
        .collect()
}

/// Difference contact (module review finding #3): an A fragment that is
/// coincident with a B face whose material lies on the FAR side (B only rests
/// on A: anti-domain contact) bounds material that survives `A − B` -- A's
/// material on one side, B's (removed, so void) on the other. It is a boundary
/// of the result exactly as an `Outside` face is, and is reclassified
/// `Outside` so selection, the same-origin merge and the cull all keep it. Its
/// B partner is reclassified `Outside` too, which Difference drops (an `Outside`
/// face of B is not part of `A − B`).
///
/// Same-domain coincident fragments (both solids on the same side: the
/// material behind A's face is inside B and is removed) and fragments with no
/// evidence keep `OnBoundary`, which Difference drops, as before.
///
/// Before this, Difference dropped every `OnBoundary` fragment and the cull
/// dropped anti-domain ones for every operation, so a box resting on A cut a
/// hole the shape of its footprint into A's face.
pub(super) fn resolve_difference_contacts(
    model: &BRepModel,
    faces: Vec<SplitFace>,
    solid_a: SolidId,
    solid_b: SolidId,
    tolerance: &Tolerance,
) -> Vec<SplitFace> {
    faces
        .into_iter()
        .map(|mut face| {
            if matches!(face.classification, FaceClassification::OnBoundary)
                && coincident_is_same_domain(model, &face, solid_a, solid_b, tolerance)
                    == Some(false)
            {
                face.classification = FaceClassification::Outside;
            }
            face
        })
        .collect()
}

/// Whether a coincident (`OnBoundary`) fragment sits on a SAME-domain seam
/// (both solids' material on the same side of it, or both void there) rather
/// than an ANTI-domain interface (the solids on opposite sides).
///
/// Discriminator (orientation-independent): probe one side of the fragment,
/// `p + ε·n`, and classify it against BOTH solids; same-domain iff
/// `inside(A) == inside(B)`. `None` when a geometric query needed for the
/// probe fails.
fn coincident_is_same_domain(
    model: &BRepModel,
    face: &SplitFace,
    solid_a: SolidId,
    solid_b: SolidId,
    tolerance: &Tolerance,
) -> Option<bool> {
    // Slice 5 (tolerance authority): ε derives from the authority.
    const EPS: f64 = crate::math::tolerance::authority::EPS_PROBE;
    let p = get_face_interior_point(model, face).ok()?;
    let surface = model.surfaces.get(face.surface)?;
    let (u, v) = surface.closest_point(&p, *tolerance).ok()?;
    let n = surface.evaluate_full(u, v).ok()?.normal.normalize().ok()?;
    let probe = Point3::new(p.x + n.x * EPS, p.y + n.y * EPS, p.z + n.z * EPS);
    let cls_a = classify_point_relative_to_solid(model, probe, solid_a, tolerance);
    let cls_b = classify_point_relative_to_solid(model, probe, solid_b, tolerance);
    // Slice 5 probe honesty: an `OnBoundary` (or failed) probe verdict means
    // the probe sits within the classifier's coincidence band of some face — a
    // feature THINNER than the band (a 1e-5 sliver wall standing on this very
    // seam) is invisible to it, so the in_a == in_b compare would read
    // blindness as "void". Fall back to SYMBOLIC evidence: the coincident
    // partner face's own outward facing (no probe at all — spec §3.4's
    // same-domain pairing direction).
    Some(match (cls_a, cls_b) {
        (Ok(a_cls), Ok(b_cls))
            if !matches!(a_cls, FaceClassification::OnBoundary)
                && !matches!(b_cls, FaceClassification::OnBoundary) =>
        {
            matches!(a_cls, FaceClassification::Inside)
                == matches!(b_cls, FaceClassification::Inside)
        }
        (cls_a, cls_b) => {
            match coincident_partner_same_facing(model, face, solid_a, solid_b, &p, tolerance) {
                // A PARALLEL coincident partner face on the other operand:
                // same facing ⇒ same-domain seam; anti ⇒ mating interface.
                Some(same_facing) => same_facing,
                // No coincident parallel partner: the OnBoundary came from
                // unrelated nearby geometry — the legacy compare (OnBoundary
                // counts as not-inside), pre-Slice-5 behaviour.
                None => {
                    matches!(cls_a, Ok(FaceClassification::Inside))
                        == matches!(cls_b, Ok(FaceClassification::Inside))
                }
            }
        }
    })
}

/// Symbolic same-domain evidence for a coincident (`OnBoundary`) fragment when
/// the ±ε material probe is undecidable (Slice 5): find the OTHER operand's
/// face that geometrically contains the fragment's interior point (the
/// coincident partner that made the fragment `OnBoundary` in the first place)
/// and compare OUTWARD FACINGS read from the faces' own stored orientations —
/// no classifier sampling involved.
///
/// * `Some(true)`  — partner faces the SAME way ⇒ the two solids' boundaries
///   coincide facing one direction (same-domain seam) ⇒ KEEP one copy.
/// * `Some(false)` — partner faces the OPPOSITE way ⇒ the solids mate across
///   this interface (material on both sides) ⇒ internal ⇒ DROP.
/// * `None` — no coincident partner found (the probe's uncertainty came from
///   unrelated nearby geometry); the caller keeps the fragment (conservative,
///   pre-Slice-5 behaviour).
fn coincident_partner_same_facing(
    model: &BRepModel,
    frag: &SplitFace,
    solid_a: SolidId,
    solid_b: SolidId,
    p: &Point3,
    tolerance: &Tolerance,
) -> Option<bool> {
    let other = if frag.from_solid == solid_a {
        solid_b
    } else {
        solid_a
    };
    let own_normal = face_outward_normal_at(model, frag.original_face, p, tolerance)?;
    let other_faces = get_solid_faces(model, other).ok()?;
    for fid in other_faces {
        if !is_point_in_face(model, fid, p, tolerance).unwrap_or(false) {
            continue;
        }
        let Some(partner_normal) = face_outward_normal_at(model, fid, p, tolerance) else {
            continue;
        };
        // A genuine coincident partner is PARALLEL (or anti-parallel) to the
        // fragment. A perpendicular face through the interior point (e.g. a
        // top plane crossing a wall fragment mid-height) is an incidence, not
        // a partner — matching it produced a spurious "anti-facing ⇒ drop"
        // (offset-prism chained-union regression, found by the lib fleet).
        let d = own_normal.dot(&partner_normal);
        if d.abs() < 1.0 - tolerance.aligned_threshold() {
            continue;
        }
        return Some(d > 0.0);
    }
    None
}

/// The outward (orientation-signed) normal of `face_id` at the surface point
/// closest to `p`. `None` on any lookup/evaluation failure.
fn face_outward_normal_at(
    model: &BRepModel,
    face_id: FaceId,
    p: &Point3,
    tolerance: &Tolerance,
) -> Option<Vector3> {
    let face = model.faces.get(face_id)?;
    let surface = model.surfaces.get(face.surface_id)?;
    let (u, v) = surface.closest_point(p, *tolerance).ok()?;
    face.normal_at(u, v, &model.surfaces).ok()?.normalize().ok()
}

/// Select faces based on boolean operation type
pub(super) fn select_faces_for_operation(
    classified_faces: &[SplitFace],
    operation: BooleanOp,
    solid_a: SolidId,
    solid_b: SolidId,
) -> Vec<SplitFace> {
    let mut kept = Vec::new();
    for face in classified_faces {
        let from_a = face.from_solid == solid_a;
        let from_b = face.from_solid == solid_b;

        let keep = match operation {
            // Union (A ∪ B): keep faces outside the other solid + shared boundary
            BooleanOp::Union => match face.classification {
                FaceClassification::Outside => true,
                FaceClassification::OnBoundary => from_a, // avoid duplicates
                FaceClassification::Inside => false,
            },

            // Intersection (A ∩ B): keep faces inside the other solid + shared boundary
            BooleanOp::Intersection => match face.classification {
                FaceClassification::Inside => true,
                FaceClassification::OnBoundary => from_a, // avoid duplicates
                FaceClassification::Outside => false,
            },

            // Difference (A - B): keep A faces outside B, B faces inside A (flipped)
            BooleanOp::Difference => match face.classification {
                FaceClassification::Outside => from_a,
                FaceClassification::Inside => from_b,
                FaceClassification::OnBoundary => false, // boundary faces cancel out
            },
        };

        tracing::debug!(
            target: "geometry_engine::boolean",
            "select({:?}): orig={} from_solid={} class={:?} → {}",
            operation,
            face.original_face,
            face.from_solid,
            face.classification,
            if keep { "KEEP" } else { "drop" },
        );

        if keep {
            kept.push(face.clone());
        }
    }
    kept
}

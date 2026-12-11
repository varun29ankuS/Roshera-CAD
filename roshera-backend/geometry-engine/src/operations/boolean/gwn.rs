use super::*;

thread_local! {
    /// Per-operand GWN triangle cache, keyed by SolidId. Classification
    /// calls `classify_point_gwn` many times against the SAME two operand
    /// solids within one boolean op; without this each call re-tessellates
    /// the operand (O(faces) per point), which makes boolean-heavy suites
    /// minutes slow. The operands are read-only for the op's duration, so
    /// caching their triangles is safe. This model's entries are cleared at
    /// every `boolean_operation` entry to avoid staleness from SolidId reuse
    /// after the model mutates.
    ///
    /// Keyed by the MODEL as well as the solid, and never borrowed while a
    /// mesh is built: tessellation runs on rayon, and a rayon worker waiting
    /// on its own tasks runs other queued tasks on the same thread -- another
    /// boolean, on another model (the drawing edit planner tries candidate
    /// edits in parallel, each on its own copy of the part). That nested op
    /// found the cell still mutably borrowed ("RefCell already borrowed",
    /// a 500 from the dimension-edit route under load), and, keyed by
    /// SolidId alone, it could serve one model's triangles to another or
    /// clear the outer op's pinned operand snapshot.
    pub(super) static GWN_TRI_CACHE: std::cell::RefCell<
        std::collections::HashMap<(usize, SolidId), std::rc::Rc<Vec<[Point3; 3]>>>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// The cache key of `model`: its address, stable while it is borrowed.
pub(super) fn gwn_model_key(model: &BRepModel) -> usize {
    model as *const BRepModel as usize
}

/// Drop `model`'s cached operand triangles. Called at each
/// `boolean_operation` entry so a later op never reads triangles for a
/// since-mutated solid; other models' entries (a nested op's) are kept.
pub(super) fn clear_gwn_triangle_cache(model: &BRepModel) {
    let key = gwn_model_key(model);
    GWN_TRI_CACHE.with(|c| c.borrow_mut().retain(|(m, _), _| *m != key));
    super::membership::clear_parameter_boundary_cache(key);
}

/// Removes one model's GWN cache entries when dropped: held by
/// `boolean_operation` for its whole run, so no entry outlives the op on
/// any path out of it (the `?` returns included).
pub(super) struct GwnCacheScope(pub(super) usize);

impl Drop for GwnCacheScope {
    fn drop(&mut self) {
        let key = self.0;
        GWN_TRI_CACHE.with(|c| c.borrow_mut().retain(|(m, _), _| *m != key));
        super::membership::clear_parameter_boundary_cache(key);
    }
}

/// Cached accessor for [`solid_gwn_triangles`]. The mesh is built with the
/// cache released (see [`GWN_TRI_CACHE`]); when a nested op filled the same
/// entry meanwhile, the first stored mesh wins.
pub(super) fn solid_gwn_triangles_cached(
    model: &BRepModel,
    solid: SolidId,
) -> std::rc::Rc<Vec<[Point3; 3]>> {
    let key = (gwn_model_key(model), solid);
    if let Some(hit) = GWN_TRI_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let built = std::rc::Rc::new(solid_gwn_triangles(model, solid));
    GWN_TRI_CACHE.with(|c| c.borrow_mut().entry(key).or_insert(built).clone())
}

/// Outward-oriented boundary triangles of `solid`, for generalized
/// winding number classification. Tessellates the solid's faces; returns
/// empty when the solid is missing or tessellates to nothing (caller
/// falls back to the ray-cast). The GWN inside-test (`|w| > 0.5`) is
/// sign-agnostic, so the tessellator's global orientation convention does
/// not matter — only that the surface is closed (no gaps), which a valid
/// operand satisfies.
///
/// COARSE tessellation, deliberately (BOOL #86). This mesh is consumed only
/// by the winding-number sign — never displayed or exported — and the sign is
/// robust to facet density for any point not within the faceting error of the
/// surface. Points that ARE that close (coincident / near-tangent boundary
/// contacts — the cases that actually need fidelity) are resolved upstream by
/// the analytic `is_point_in_face` coincident-loop BEFORE GWN runs, so GWN only
/// ever classifies points comfortably inside or outside. Using the production-
/// FINE params here was the real BOOL #86 defect: every boolean operand was
/// re-tessellated at display quality (a single boss cylinder → ~20k triangles
/// over ~4 s via the curved-CDT refinement), so a chained multi-boss build's
/// per-classification operand tessellation ran for minutes and the kernel
/// appeared to hang. `coarse()` caps `max_segments`, which also bounds the
/// Ruppert refinement budget, making operand tessellation cheap and bounded.
fn solid_gwn_triangles(model: &BRepModel, solid: SolidId) -> Vec<[Point3; 3]> {
    let Some(solid_ref) = model.solids.get(solid) else {
        return Vec::new();
    };
    let params = crate::tessellation::TessellationParams::coarse();
    if pipeline_trace_enabled() {
        eprintln!("[bool]       gwn: tessellate_solid START solid={solid:?}");
    }
    let mesh = crate::tessellation::tessellate_solid(solid_ref, model, &params);
    if pipeline_trace_enabled() {
        eprintln!(
            "[bool]       gwn: tessellate_solid DONE solid={solid:?} tris={}",
            mesh.triangles.len()
        );
    }
    let mut tris = Vec::with_capacity(mesh.triangles.len());
    for t in &mesh.triangles {
        if let (Some(v0), Some(v1), Some(v2)) = (
            mesh.vertices.get(t[0] as usize),
            mesh.vertices.get(t[1] as usize),
            mesh.vertices.get(t[2] as usize),
        ) {
            tris.push([v0.position, v1.position, v2.position]);
        }
    }
    tris
}

/// Classify `test_point` as Inside/Outside `solid` via the generalized
/// winding number. Returns `None` when the solid yields no triangles OR
/// when the winding sits in the §3.5 LOW-CONFIDENCE band (|w| within
/// `GWN_CONFIDENCE_BAND` of the 0.5 threshold) — in both cases the caller
/// escalates to the 3-ray vote, whose own tie arm escalates to a typed
/// `NumericalError`. Slice 6 honesty: a near-0.5 winding means the coarse
/// classification mesh leaks at this query (gap/flip) or the point is
/// numerically on the surface; silently rounding it was the last silent
/// verdict in the classification chain. Never returns `OnBoundary` —
/// boundary coincidence is detected upstream by the per-face test.
pub(super) fn classify_point_gwn(
    model: &BRepModel,
    solid: SolidId,
    test_point: &Point3,
) -> Option<FaceClassification> {
    use crate::math::winding_number::{classify_by_winding, WindingClassification};
    let tris = solid_gwn_triangles_cached(model, solid);
    if tris.is_empty() {
        return None;
    }
    match classify_by_winding(test_point, &tris) {
        WindingClassification::Inside => Some(FaceClassification::Inside),
        WindingClassification::Outside => Some(FaceClassification::Outside),
        WindingClassification::LowConfidence { winding } => {
            if pipeline_trace_enabled() {
                eprintln!(
                    "[bool]       gwn: LOW CONFIDENCE |w|={:.4} at ({:.4},{:.4},{:.4}) — \
                     escalating to ray vote",
                    winding, test_point.x, test_point.y, test_point.z
                );
            }
            None
        }
    }
}

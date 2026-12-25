//! Universal watertightness oracle — the one correctness check every geometry
//! operation's output must pass.
//!
//! A solid is *watertight* when its boundary is a closed, consistently-oriented
//! surface enclosing a well-defined volume. The kernel can assert this cheaply
//! and universally: tessellate the solid and compare the mesh's enclosed volume
//! (the divergence-theorem sum over the triangles) against the analytic
//! mass-properties volume. A leak (open seam) or a flipped triangle makes the
//! divergence sum diverge wildly from the true volume, so agreement within the
//! faceting tolerance certifies the boundary is closed.
//!
//! Every op harness in this module — boolean, fillet, extrude, revolve, … — can
//! call [`is_watertight`] on its result; it is the shared, operation-agnostic
//! correctness primitive the whole geometry module is held to.

use crate::primitives::boundary_mass_properties::measure_face;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Surface, SurfaceType};
use crate::primitives::topology_builder::BRepModel;
use crate::tessellation::mesh::TriangleMesh;
use crate::tessellation::{tessellate_solid, TessellationParams};
use rustc_hash::{FxHashMap, FxHashSet};

/// The analytic (mass-properties) volume of a solid, or `None` if it can't be
/// computed.
///
/// Uses the AUDIT-quality, non-caching volume — the coarse divergence-theorem
/// integration the verification path needs (a few-percent band), NOT the
/// export-grade `fine()` mass-properties the agent-facing `mass_properties_for`
/// returns. This is the change that makes the audit fast: the `fine()` volume on
/// a curved-Boolean fragment is the audit's dominant cost. It does not poison the
/// `fine()` mass-props cache (a later agent query still gets precise numbers),
/// and reuses that cache when a prior agent query already warmed it.
pub fn analytic_volume(model: &mut BRepModel, solid: SolidId) -> Option<f64> {
    model.audit_volume(solid)
}

/// The volume enclosed by the solid's tessellated mesh at chord tolerance
/// `chord`, via the divergence theorem `V = (1/6) Σ p0·(p1×p2)`. `None` if the
/// solid is missing or tessellates to nothing.
pub fn mesh_volume(model: &BRepModel, solid: SolidId, chord: f64) -> Option<f64> {
    let solid_ref = model.solids.get(solid)?;
    // The caller's `chord` is the deliberate quality knob here (fillet/chamfer
    // harnesses compare this against an EXTERNAL analytic truth at a tight chord,
    // so the segment ceiling stays at `default()`'s 100 — coarsening it would
    // shift a curved fillet's meshed volume relative to its closed-form truth).
    // The fan-budget non-termination guard scales with `max_segments`, so this
    // path is still bounded; the audit's heavy cost was the `fine()` ANALYTIC
    // volume, addressed by `analytic_volume`/`audit_volume`, not this mesh side.
    let params = TessellationParams {
        chord_tolerance: chord,
        ..TessellationParams::default()
    };
    let mesh = tessellate_solid(solid_ref, model, &params);
    if mesh.triangles.is_empty() {
        return None;
    }
    let mut six_v = 0.0;
    for tri in &mesh.triangles {
        let p0 = mesh.vertices[tri[0] as usize].position;
        let p1 = mesh.vertices[tri[1] as usize].position;
        let p2 = mesh.vertices[tri[2] as usize].position;
        six_v += p0.dot(&p1.cross(&p2));
    }
    Some((six_v / 6.0).abs())
}

/// Is `solid` watertight? Its tessellated mesh must enclose the analytic volume
/// within the relative tolerance `rel_tol` (a few percent absorbs faceting; a
/// leak or flip produces a far larger discrepancy). `false` if either volume is
/// uncomputable (which is itself a failure).
pub fn is_watertight(model: &mut BRepModel, solid: SolidId, chord: f64, rel_tol: f64) -> bool {
    // AUDIT-quality analytic volume (coarse, non-caching) — both sides of the
    // comparison are now coarse, so they agree on the SHAPE'S volume and only a
    // real leak/flip (a topological defect coarse tessellation still exposes)
    // produces a discrepancy beyond `rel_tol`. See `analytic_volume`.
    let Some(analytic) = model.audit_volume(solid) else {
        return false;
    };
    let Some(mesh) = mesh_volume(model, solid, chord) else {
        return false;
    };
    let scale = analytic.abs().max(mesh.abs()).max(1.0);
    (analytic - mesh).abs() / scale <= rel_tol
}

/// Topological verdict for a tessellated solid — far stricter than the
/// volume-agreement [`is_watertight`] check.
///
/// `is_watertight` only asserts the divergence-theorem volume of the mesh
/// matches the analytic volume; a solid can pass that while being
/// topologically broken in ways the signed volume happens to cancel out
/// (the sphere-winding `.abs()` class: two inverted patches whose flipped
/// contributions net to the right number). This report inspects the mesh's
/// *connectivity* instead:
///
/// * **closed** — no boundary edge (every undirected edge borders exactly two
///   triangles). A leak/open seam shows up as `boundary_edges > 0`.
/// * **manifold** — no edge shared by three or more triangles
///   (`nonmanifold_edges == 0`).
/// * **oriented** — every *directed* edge appears at most once. A consistently
///   wound closed surface traverses each edge once per direction, so a repeated
///   directed edge means two triangles wind the same way across it — a flipped
///   normal or a duplicated facet. This is the check `is_watertight` cannot make.
///
/// The mesh is welded by quantised position first: per-face tessellation emits
/// independent vertex indices even where faces share a boundary edge, so raw
/// triangle indices never share vertices across faces. Welding restores the
/// shared topology (shared-edge samples are bit-exact by the `EdgeSampleCache`
/// contract, so a tight epsilon suffices).
#[derive(Debug, Clone)]
pub struct ManifoldReport {
    pub triangles: usize,
    pub degenerate_triangles: usize,
    pub welded_vertices: usize,
    pub undirected_edges: usize,
    /// Undirected edges bordering exactly one triangle — a leak.
    pub boundary_edges: usize,
    /// Undirected edges bordering three or more triangles — non-manifold.
    pub nonmanifold_edges: usize,
    /// Directed edges traversed by more than one triangle — orientation flip
    /// or duplicated facet.
    pub inconsistent_directed_edges: usize,
    /// Connected components of the welded mesh (disjoint solids/shells).
    pub components: usize,
    /// V − E + F over the welded mesh. For `c` disjoint genus-0 shells this is
    /// `2c`; a single closed genus-0 solid is `2`.
    pub euler_characteristic: i64,
    /// Per B-Rep face (from the mesh's `face_map`): its open (boundary) mesh
    /// edges, sorted by face id. Empty when the mesh carries no face map.
    pub boundary_edges_by_face: Vec<(u32, usize)>,
    /// Per face: its mesh edges shared by three or more triangles.
    pub nonmanifold_edges_by_face: Vec<(u32, usize)>,
    /// Per face: its directed mesh edges walked the same way by a neighbour.
    pub inconsistent_edges_by_face: Vec<(u32, usize)>,
    /// Vertices the TESSELLATOR's weld could not address
    /// (`TriangleMesh::weld_refusals`), so it left them un-welded.
    ///
    /// This analysis re-welds by quantised position and would therefore read
    /// such a split pair as merged — the certificate would report a closed
    /// surface over a mesh whose own weld never ran on those vertices. The
    /// count is carried here so `closed` can refuse instead. It is CONSERVATIVE
    /// on purpose: a refused vertex no triangle references cannot open a seam,
    /// and this still declines to certify closure. Refusing a mesh the weld
    /// could not fully address is the honest verdict; claiming closure from a
    /// re-weld the exported mesh does not have is not.
    pub refused_weld_vertices: usize,
    /// No boundary edge AND no vertex the tessellator's weld had to refuse.
    pub closed: bool,
    pub manifold: bool,
    pub oriented: bool,
    /// Per connected component of the welded mesh (index = component), its
    /// own V, E, F and open / fan edges: what the topology certificate reads
    /// each surface's genus from. Sums to the mesh-wide counts.
    pub component_tallies: Vec<MeshComponentTally>,
    /// Per mesh triangle, the index of its component in
    /// [`Self::component_tallies`]; `u32::MAX` for a triangle that welds to
    /// a degenerate one (two corners on one welded vertex).
    pub triangle_component: Vec<u32>,
}

/// One connected component of a welded mesh: the counts its Euler
/// characteristic `V - E + F` is taken from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MeshComponentTally {
    pub vertices: usize,
    pub edges: usize,
    pub triangles: usize,
    /// Edges of this component bordering one triangle.
    pub boundary_edges: usize,
    /// Edges of this component bordering three or more triangles.
    pub nonmanifold_edges: usize,
}

impl MeshComponentTally {
    /// `V - E + F`: `2 - 2g` for a closed orientable surface of genus `g`.
    pub fn euler_characteristic(&self) -> i64 {
        self.vertices as i64 - self.edges as i64 + self.triangles as i64
    }
}

impl ManifoldReport {
    /// The result is a valid closed, oriented 2-manifold solid boundary.
    pub fn is_valid_solid(&self) -> bool {
        self.closed && self.manifold && self.oriented && self.triangles > 0
    }
}

/// Quantise a position to an integer lattice at spacing `eps` for welding.
fn weld_key(p: &crate::math::vector3::Point3, eps: f64) -> (i64, i64, i64) {
    (
        (p.x / eps).round() as i64,
        (p.y / eps).round() as i64,
        (p.z / eps).round() as i64,
    )
}

/// Analyse the topological connectivity of a pre-built triangle mesh — the
/// shared core of [`manifold_report`] (which tessellates first) and any caller
/// that already holds a [`TriangleMesh`] (e.g. the injected-defect benchmark
/// that mutates a tessellated mesh and re-certifies it without touching the
/// B-Rep).
///
/// `weld_eps` is the absolute distance below which two mesh vertices are treated
/// as the same point. Returns `None` if the mesh has no triangles.
///
/// This fn contains the entire connectivity analysis that was previously inlined
/// in [`manifold_report`]; the wrapper now delegates here after tessellating.
pub fn manifold_report_mesh(mesh: &TriangleMesh, weld_eps: f64) -> Option<ManifoldReport> {
    manifold_report_mesh_by_body(mesh, weld_eps, None, &Sheets::default())
}

/// [`manifold_report_mesh`], each mesh vertex welded only to vertices of its
/// own body: `body[v]` names the body (shell) vertex `v` belongs to. Bodies of
/// one solid that touch along an edge or at a point each keep their own copy
/// of the contact (the peer-body contract,
/// `Roshera-vault/specs/2026-12-16-general-boolean-port.md`), so their meshes
/// are judged each on its own: closed, manifold and oriented per body. Bodies
/// whose interiors overlap are the self-intersection check's to flag. With
/// `None`, or one body, this is [`manifold_report_mesh`] exactly.
///
/// `sheets` says where one body's surface passes through a point or along a
/// line more than once, each time as a sheet of its own ([`sheets_of`]): a
/// ring cut by a plane that touches it from inside narrows to a point, and
/// two blocks of one body that touch along an edge narrow to a line. Welded
/// by position the sheets are one there; they are taken apart again
/// ([`Sheets::apart`]), or `V - E + F` is that of no surface and the line of
/// contact reads as an edge of four faces.
pub(crate) fn manifold_report_mesh_by_body(
    mesh: &TriangleMesh,
    weld_eps: f64,
    body: Option<&[u32]>,
    sheets: &Sheets,
) -> Option<ManifoldReport> {
    use rayon::prelude::*;
    if mesh.triangles.is_empty() {
        return None;
    }

    // Weld by sorting the lattice keys: one id per distinct key. (Pairing by
    // sort, not hashing: four hash maps over ~10 M directed edges took 4.1 s
    // on CADGenBench part 208's 3.4 M triangles; sort-based half-edge pairing
    // -- as the Manifold library does it -- is near-linear and parallel.)
    let keys: Vec<(u32, i64, i64, i64)> = mesh
        .vertices
        .par_iter()
        .enumerate()
        .map(|(i, v)| {
            let (x, y, z) = weld_key(&v.position, weld_eps);
            let b = body.and_then(|b| b.get(i)).copied().unwrap_or(0);
            (b, x, y, z)
        })
        .collect();
    let mut by_key: Vec<u32> = (0..keys.len() as u32).collect();
    by_key.par_sort_unstable_by_key(|&i| keys[i as usize]);
    let mut welded_index = vec![0u32; keys.len()];
    let mut welded_vertices = 0usize;
    for (k, &i) in by_key.iter().enumerate() {
        let repeat = k > 0 && keys[by_key[k - 1] as usize] == keys[i as usize];
        if !repeat {
            welded_vertices += 1;
        }
        welded_index[i as usize] = (welded_vertices - 1) as u32;
    }
    let mut corners: Vec<[u32; 3]> = mesh
        .triangles
        .iter()
        .map(|tri| tri.map(|v| welded_index[v as usize]))
        .collect();
    let mut face_of = std::borrow::Cow::Borrowed(&mesh.face_map);
    let mut pinched: FxHashSet<u32> = sheets
        .points
        .iter()
        .filter_map(|(b, p)| {
            let (x, y, z) = weld_key(p, weld_eps);
            let at = (*b, x, y, z);
            let k = by_key
                .binary_search_by_key(&at, |&i| keys[i as usize])
                .ok()?;
            Some(welded_index[by_key[k] as usize])
        })
        .collect();
    if sheets.inside {
        let to = face_of.to_mut();
        pinched.extend(part_insides(to, &mut corners, &mut welded_vertices));
    }
    sheets.apart(&face_of, &mut corners, pinched, &mut welded_vertices);

    // Directed half-edges (packed `from << 32 | to`) with their face, in
    // triangle order.
    let has_faces = face_of.len() == corners.len();
    let mut half_edges: Vec<(u64, u32)> = Vec::with_capacity(3 * mesh.triangles.len());
    let mut degenerate_triangles = 0usize;
    let mut live_triangles = 0usize;
    for (ti, tri) in corners.iter().enumerate() {
        let [a, b, c] = *tri;
        if a == b || b == c || c == a {
            degenerate_triangles += 1;
            continue;
        }
        live_triangles += 1;
        let f = if has_faces { face_of[ti] } else { 0 };
        for (u, v) in [(a, b), (b, c), (c, a)] {
            half_edges.push(((u64::from(u) << 32) | u64::from(v), f));
        }
    }
    // Stable: a directed edge's faces stay in triangle order, so its first
    // and last face are the ones a walk over the triangles meets first/last.
    half_edges.par_sort_by_key(|e| e.0);

    // One entry per distinct directed edge: (from, to, uses, first face, last face).
    let mut directed: Vec<(u32, u32, u32, u32, u32)> = Vec::new();
    for &(key, f) in &half_edges {
        let (u, v) = ((key >> 32) as u32, key as u32);
        match directed.last_mut() {
            Some(d) if d.0 == u && d.1 == v => {
                d.2 += 1;
                d.4 = f;
            }
            _ => directed.push((u, v, 1, f, f)),
        }
    }
    drop(half_edges);

    let mut parent: Vec<u32> = (0..welded_vertices as u32).collect();
    fn find(parent: &mut [u32], mut x: u32) -> u32 {
        while parent[x as usize] != x {
            parent[x as usize] = parent[parent[x as usize] as usize];
            x = parent[x as usize];
        }
        x
    }
    let mut used = vec![false; welded_vertices];
    let mut inconsistent_directed_edges = 0usize;
    let mut flip_by_face: FxHashMap<u32, usize> = FxHashMap::default();
    for &(u, v, uses, f0, f1) in &directed {
        let (ru, rv) = (find(&mut parent, u), find(&mut parent, v));
        if ru != rv {
            parent[ru as usize] = rv;
        }
        used[u as usize] = true;
        used[v as usize] = true;
        if uses > 1 {
            inconsistent_directed_edges += 1;
            if has_faces {
                *flip_by_face.entry(f0).or_insert(0) += 1;
                if f1 != f0 {
                    *flip_by_face.entry(f1).or_insert(0) += 1;
                }
            }
        }
    }

    // Connected components over vertices actually referenced by a live
    // triangle (the union-find above is complete): each vertex's component
    // index, components numbered in vertex order.
    let mut vertex_component = vec![u32::MAX; welded_vertices];
    let mut component_of_root = vec![u32::MAX; welded_vertices];
    let mut component_tallies: Vec<MeshComponentTally> = Vec::new();
    for (x, _) in used.iter().enumerate().filter(|(_, &u)| u) {
        let r = find(&mut parent, x as u32) as usize;
        if component_of_root[r] == u32::MAX {
            component_of_root[r] = component_tallies.len() as u32;
            component_tallies.push(MeshComponentTally::default());
        }
        let c = component_of_root[r];
        vertex_component[x] = c;
        component_tallies[c as usize].vertices += 1;
    }
    drop(component_of_root);
    let mut triangle_component = vec![u32::MAX; corners.len()];
    for (ti, tri) in corners.iter().enumerate() {
        let [a, b, c] = *tri;
        if a == b || b == c || c == a {
            continue;
        }
        let k = vertex_component[a as usize];
        triangle_component[ti] = k;
        component_tallies[k as usize].triangles += 1;
    }

    // Undirected edges: both directions of a pair, grouped by sorting.
    let mut undirected: Vec<(u64, u32)> = directed
        .iter()
        .enumerate()
        .map(|(k, &(u, v, ..))| {
            let (lo, hi) = if u < v { (u, v) } else { (v, u) };
            ((u64::from(lo) << 32) | u64::from(hi), k as u32)
        })
        .collect();
    undirected.par_sort_unstable();
    let mut boundary_edges = 0usize;
    let mut nonmanifold_edges = 0usize;
    let mut undirected_edges = 0usize;
    let mut open_by_face: FxHashMap<u32, usize> = FxHashMap::default();
    let mut fan_by_face: FxHashMap<u32, usize> = FxHashMap::default();
    let mut start = 0usize;
    while start < undirected.len() {
        let mut end = start + 1;
        while end < undirected.len() && undirected[end].0 == undirected[start].0 {
            end += 1;
        }
        undirected_edges += 1;
        let group = &undirected[start..end];
        let incident: u32 = group.iter().map(|&(_, k)| directed[k as usize].2).sum();
        // Both ends of an edge are in one component; `lo` is the packed high word.
        let lo = (undirected[start].0 >> 32) as usize;
        if let Some(t) = vertex_component
            .get(lo)
            .and_then(|&c| component_tallies.get_mut(c as usize))
        {
            t.edges += 1;
            if incident == 1 {
                t.boundary_edges += 1;
            } else if incident > 2 {
                t.nonmanifold_edges += 1;
            }
        }
        if incident == 1 || incident > 2 {
            let mut faces: Vec<u32> = Vec::new();
            if has_faces {
                for &(_, k) in group {
                    let d = directed[k as usize];
                    faces.push(d.3);
                    if d.4 != d.3 {
                        faces.push(d.4);
                    }
                }
                faces.sort_unstable();
                faces.dedup();
            }
            let tally = if incident == 1 {
                boundary_edges += 1;
                &mut open_by_face
            } else {
                nonmanifold_edges += 1;
                &mut fan_by_face
            };
            for f in faces {
                *tally.entry(f).or_insert(0) += 1;
            }
        }
        start = end;
    }
    let sorted = |m: FxHashMap<u32, usize>| {
        let mut v: Vec<(u32, usize)> = m.into_iter().collect();
        v.sort_unstable();
        v
    };

    // Components over vertices actually referenced by a live triangle.
    let v_count: i64 = component_tallies.iter().map(|t| t.vertices as i64).sum();
    let components = component_tallies.len().max(1);
    let euler_characteristic = v_count - undirected_edges as i64 + live_triangles as i64;

    // The tessellator's own weld reports what it could not address. This
    // analysis cannot rediscover that from the arrays - its `weld_key` lattice
    // re-merges exactly the pairs the weld declined to - so the count is read
    // from the mesh and gates the closure verdict.
    let refused_weld_vertices = mesh.weld_refusals.total();

    Some(ManifoldReport {
        triangles: mesh.triangles.len(),
        degenerate_triangles,
        welded_vertices,
        undirected_edges,
        boundary_edges,
        nonmanifold_edges,
        inconsistent_directed_edges,
        components,
        euler_characteristic,
        boundary_edges_by_face: sorted(open_by_face),
        nonmanifold_edges_by_face: sorted(fan_by_face),
        inconsistent_edges_by_face: sorted(flip_by_face),
        refused_weld_vertices,
        closed: boundary_edges == 0 && refused_weld_vertices == 0,
        manifold: nonmanifold_edges == 0,
        oriented: inconsistent_directed_edges == 0,
        component_tallies,
        triangle_component: {
            triangle_component.truncate(mesh.triangles.len());
            triangle_component
        },
    })
}

/// Tessellate `solid` and analyse the mesh's topological connectivity. `None`
/// if the solid is missing or tessellates to nothing.
///
/// `weld_eps` is the absolute distance below which two mesh vertices are treated
/// as the same point. Choose well under the chord length but comfortably above
/// f64 noise — `1e-6` works for the unit-to-ten-unit solids the harness builds.
///
/// The analysis logic lives in [`manifold_report_mesh`]; this wrapper tessellates
/// then delegates, keeping both the wrapper's behaviour and the mesh-core's
/// public reachability.
pub fn manifold_report(
    model: &BRepModel,
    solid: SolidId,
    chord: f64,
    weld_eps: f64,
) -> Option<ManifoldReport> {
    let solid_ref = model.solids.get(solid)?;
    // Caller-driven `chord` with `default()`'s segment ceiling (see `mesh_volume`
    // for why this side is not coarsened to `audit()`). Connectivity is a
    // topological verdict the `max_segments`-scaled fan-budget guard keeps
    // bounded; the audit's cost was the `fine()` analytic volume, not this.
    let params = TessellationParams {
        chord_tolerance: chord,
        ..TessellationParams::default()
    };
    let mesh = tessellate_solid(solid_ref, model, &params);
    manifold_report_mesh(&mesh, weld_eps)
}

/// [`manifold_report`] plus the per-shell orientation witnesses, from ONE
/// tessellation at the same parameters (`chord` with `default()`'s segment
/// ceiling). The certificate uses this so the new global-orientation conjunct
/// costs no second tessellation. `None` when the solid is missing or
/// tessellates to nothing — exactly when `manifold_report` is `None`.
pub fn manifold_and_shell_orientation_report(
    model: &BRepModel,
    solid: SolidId,
    chord: f64,
    weld_eps: f64,
) -> Option<(
    ManifoldReport,
    Vec<crate::primitives::provenance::MisorientedShell>,
)> {
    let solid_ref = model.solids.get(solid)?;
    let params = TessellationParams {
        chord_tolerance: chord,
        ..TessellationParams::default()
    };
    let mesh = tessellate_solid(solid_ref, model, &params);
    let off = crate::tessellation::effective_params(solid_ref, model, &params).chord_tolerance;
    manifold_and_shell_orientation_report_of_mesh(model, solid, &mesh, off, weld_eps)
}

/// The finer weld a mesh is read at where the certificate's own finds it no
/// solid, as a share of that one: 1e-8 mm for its 1e-6, well over the
/// rounding between two samples of one edge point and under the 1e-7 mm the
/// kernel tells two points apart by.
const FINER_WELD: f64 = 1e-2;

/// [`manifold_and_shell_orientation_report`] of a mesh the caller already
/// has: `mesh` must be `solid`'s own tessellation (the certificate passes its
/// display mesh when both checks would mesh the solid at the same effective
/// parameters), and `chord` how far it may stand off the faces.
pub fn manifold_and_shell_orientation_report_of_mesh(
    model: &BRepModel,
    solid: SolidId,
    mesh: &TriangleMesh,
    chord: f64,
    weld_eps: f64,
) -> Option<(
    ManifoldReport,
    Vec<crate::primitives::provenance::MisorientedShell>,
)> {
    let body = vertex_bodies(model, solid, mesh);
    let mut sheets = sheets_of(model, solid, weld_eps);
    let mut report = manifold_report_mesh_by_body(mesh, weld_eps, body.as_deref(), &sheets)?;
    if report.nonmanifold_edges > 0 {
        sheets.inside = true;
        report = manifold_report_mesh_by_body(mesh, weld_eps, body.as_deref(), &sheets)
            .filter(ManifoldReport::is_valid_solid)
            .unwrap_or(report);
    }
    if !report.is_valid_solid() {
        // Two sheets nearer than `weld_eps` (a neck a millionth of a
        // millimetre wide, a wall that much past a rod) are one sheet at
        // that distance and two at a finer one. A finer weld joins less, so
        // it can only open a mesh: one that is still closed, manifold and
        // oriented there bounds a solid. Sheets that truly meet meet at any
        // distance.
        report = finer_report(model, solid, mesh, weld_eps).unwrap_or(report);
    }
    let witnesses = misoriented_shells(model, solid, mesh, chord);
    Some((report, witnesses))
}

/// The report of `mesh`, `solid`'s own, welded [`FINER_WELD`] times nearer
/// than `weld_eps`; `None` where it bounds no solid at that weld.
pub(crate) fn finer_report(
    model: &BRepModel,
    solid: SolidId,
    mesh: &TriangleMesh,
    weld_eps: f64,
) -> Option<ManifoldReport> {
    let fine = FINER_WELD * weld_eps;
    let body = vertex_bodies(model, solid, mesh);
    let sheets = sheets_of(model, solid, fine);
    manifold_report_mesh_by_body(mesh, fine, body.as_deref(), &sheets)
        .filter(ManifoldReport::is_valid_solid)
}

/// Where the surface of one body passes through a point or along an edge more
/// than once ([`sheets_of`]).
#[derive(Debug, Default)]
pub(crate) struct Sheets {
    /// Points where one shell holds several vertices: the shell's index, as
    /// [`vertex_bodies`] numbers them, and the point.
    points: Vec<(u32, crate::math::Point3)>,
    /// Pairs of edges of one shell that lie on each other, by the faces that
    /// meet along either (sorted): which of the two edges each face is on.
    contacts: FxHashMap<Vec<u32>, FxHashMap<u32, bool>>,
    /// Whether two faces may also touch in the inside of both
    /// ([`part_insides`]).
    inside: bool,
}

/// Parts two faces that touch along a line inside both, where no edge of the
/// model runs: the walls of two holes that touch, meshed with vertices at the
/// same places on that line. A mesh edge there has four triangles, two of each
/// face, and each face runs through it as one sheet; each face's two are given
/// a middle vertex of their own on it. Returns the ends of those edges, where
/// the two sheets may still share a vertex.
fn part_insides(
    face_of: &mut Vec<u32>,
    corners: &mut Vec<[u32; 3]>,
    vertices: &mut usize,
) -> FxHashSet<u32> {
    // A triangle may lie on two such edges; each round parts edges that share
    // none.
    const ROUNDS: usize = 8;
    let mut pinched: FxHashSet<u32> = FxHashSet::default();
    if face_of.len() != corners.len() {
        return pinched;
    }
    for _ in 0..ROUNDS {
        let mut round: FxHashMap<(u32, u32), Vec<(usize, bool)>> = FxHashMap::default();
        for (t, tri) in corners.iter().enumerate() {
            if tri[0] == tri[1] || tri[1] == tri[2] || tri[2] == tri[0] {
                continue;
            }
            for k in 0..3 {
                let (u, v) = (tri[k], tri[(k + 1) % 3]);
                let walk = round.entry((u.min(v), u.max(v))).or_default();
                walk.push((t, u < v));
            }
        }
        let mut crowded: Vec<_> = round.into_iter().filter(|(_, w)| w.len() == 4).collect();
        crowded.sort_unstable_by_key(|(e, _)| *e);
        let mut taken: FxHashSet<usize> = FxHashSet::default();
        let mut again = false;
        for ((u, v), walk) in crowded {
            let first = face_of[walk[0].0];
            let (one, two): (Vec<_>, Vec<_>) =
                walk.iter().copied().partition(|w| face_of[w.0] == first);
            let through = |ws: &[(usize, bool)]| matches!(ws, [a, b] if a.1 != b.1 && face_of[a.0] == face_of[b.0]);
            if !through(&one) || !through(&two) {
                continue;
            }
            if walk.iter().any(|w| taken.contains(&w.0)) {
                again = true;
                continue;
            }
            pinched.extend([u, v]);
            for sheet in [one, two] {
                let middle = *vertices as u32;
                *vertices += 1;
                for (t, _) in sheet {
                    let tri = corners[t];
                    corners[t] = tri.map(|x| if x == u { middle } else { x });
                    corners.push(tri.map(|x| if x == v { middle } else { x }));
                    face_of.push(face_of[t]);
                    taken.insert(t);
                }
            }
        }
        if !again {
            break;
        }
    }
    pinched
}

impl Sheets {
    /// Whether the faces of the triangles along one mesh edge are those of a
    /// pair of edges that lie on each other: each face's own edge of the two.
    fn contact(&self, faces: impl Iterator<Item = u32>) -> Option<&FxHashMap<u32, bool>> {
        if self.contacts.is_empty() {
            return None;
        }
        let mut faces: Vec<u32> = faces.collect();
        faces.sort_unstable();
        faces.dedup();
        self.contacts.get(&faces)
    }

    /// Gives every sheet its own copy of the welded vertices it shares with
    /// another: at the `pinched` ones and along the contacts, the triangles
    /// round a vertex that follow each other edge by edge keep one vertex,
    /// and each further fan of them takes a new one. Triangles follow each
    /// other over an edge only two share, and over an edge of a contact where
    /// their faces are on the same one of its two edges.
    fn apart(
        &self,
        face_of: &[u32],
        corners: &mut [[u32; 3]],
        mut pinched: FxHashSet<u32>,
        vertices: &mut usize,
    ) {
        if pinched.is_empty() && self.contacts.is_empty() {
            return;
        }
        let face = |t: usize| face_of.get(t).copied().unwrap_or(0);
        let live = |t: &[u32; 3]| t[0] != t[1] && t[1] != t[2] && t[2] != t[0];
        if !self.contacts.is_empty() {
            let on: FxHashSet<u32> = self.contacts.keys().flatten().copied().collect();
            let mut round: FxHashMap<(u32, u32), Vec<u32>> = FxHashMap::default();
            for (t, tri) in corners.iter().enumerate() {
                if !live(tri) || !on.contains(&face(t)) {
                    continue;
                }
                for k in 0..3 {
                    let (u, v) = (tri[k], tri[(k + 1) % 3]);
                    round.entry((u.min(v), u.max(v))).or_default().push(face(t));
                }
            }
            for ((u, v), faces) in &round {
                if faces.len() == 4 && self.contact(faces.iter().copied()).is_some() {
                    pinched.extend([*u, *v]);
                }
            }
        }
        let mut at: std::collections::BTreeMap<u32, Vec<usize>> = Default::default();
        for (t, tri) in corners.iter().enumerate() {
            if live(tri) {
                for v in tri.iter().filter(|v| pinched.contains(*v)) {
                    at.entry(*v).or_default().push(t);
                }
            }
        }
        // Read before any vertex is renamed: the fans at one end of an edge
        // do not depend on the copies made at the other.
        let welded = corners.to_vec();
        for (id, round) in at {
            let mut across: std::collections::BTreeMap<u32, Vec<usize>> = Default::default();
            for (i, &t) in round.iter().enumerate() {
                for &v in welded[t].iter().filter(|&&v| v != id) {
                    across.entry(v).or_default().push(i);
                }
            }
            let mut fan: Vec<usize> = (0..round.len()).collect();
            fn root(fan: &mut [usize], mut i: usize) -> usize {
                while fan[i] != i {
                    fan[i] = fan[fan[i]];
                    i = fan[i];
                }
                i
            }
            for along in across.values() {
                let contact = (along.len() == 4)
                    .then(|| self.contact(along.iter().map(|&i| face(round[i]))))
                    .flatten();
                for (k, &i) in along.iter().enumerate() {
                    for &j in &along[k + 1..] {
                        let (f, g) = (face(round[i]), face(round[j]));
                        if contact.is_none_or(|side| side.get(&f) == side.get(&g)) {
                            let (x, y) = (root(&mut fan, i), root(&mut fan, j));
                            fan[x.max(y)] = x.min(y);
                        }
                    }
                }
            }
            let mut copy: std::collections::BTreeMap<usize, u32> = Default::default();
            for i in 0..round.len() {
                let of = root(&mut fan, i);
                let name = if copy.is_empty() {
                    *copy.entry(of).or_insert(id)
                } else {
                    *copy.entry(of).or_insert_with(|| {
                        *vertices += 1;
                        (*vertices - 1) as u32
                    })
                };
                for v in corners[round[i]].iter_mut().filter(|v| **v == id) {
                    *v = name;
                }
            }
        }
    }
}

/// Where the surface of one shell of `solid` passes through a point or along
/// an edge more than once, to `weld_eps`: the points where two of its
/// vertices stand, and the pairs of its edges that lie on each other with
/// other faces on each.
fn sheets_of(model: &BRepModel, solid: SolidId, weld_eps: f64) -> Sheets {
    let mut out = Sheets::default();
    let Some(shells) = model.solids.get(solid).map(|s| s.all_shells()) else {
        return out;
    };
    for (index, shell_id) in shells.iter().enumerate() {
        let Some(shell) = model.shells.get(*shell_id) else {
            continue;
        };
        let mut faces_on: std::collections::BTreeMap<u32, Vec<u32>> = Default::default();
        for &f in &shell.faces {
            let Some(face) = model.faces.get(f) else {
                continue;
            };
            for l in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
                for &e in model.loops.get(l).iter().flat_map(|l| l.edges.iter()) {
                    let on = faces_on.entry(e).or_default();
                    if !on.contains(&f) {
                        on.push(f);
                    }
                }
            }
        }
        let mut vertices: Vec<u32> = faces_on
            .keys()
            .filter_map(|&e| model.edges.get(e))
            .flat_map(|e| [e.start_vertex, e.end_vertex])
            .collect();
        vertices.sort_unstable();
        vertices.dedup();
        let mut at: Vec<((i64, i64, i64), u32)> = vertices
            .iter()
            .filter_map(|&v| Some((weld_key(&model.vertices.get(v)?.point(), weld_eps), v)))
            .collect();
        at.sort_unstable();
        let mut doubled: FxHashSet<u32> = FxHashSet::default();
        for same in at.chunk_by(|a, b| a.0 == b.0).filter(|c| c.len() > 1) {
            doubled.extend(same.iter().map(|(_, v)| *v));
            let point = model.vertices.get(same[0].1).map(|v| v.point());
            out.points.extend(point.map(|p| (index as u32, p)));
        }
        if doubled.is_empty() {
            continue;
        }
        // Edges between the same two points, at least one of them doubled.
        let mut between: std::collections::BTreeMap<[(i64, i64, i64); 2], Vec<u32>> =
            Default::default();
        for &e in faces_on.keys() {
            let Some(edge) = model.edges.get(e) else {
                continue;
            };
            let ends = [edge.start_vertex, edge.end_vertex];
            if !ends.iter().any(|v| doubled.contains(v)) {
                continue;
            }
            let key = |v: u32| {
                model
                    .vertices
                    .get(v)
                    .map(|v| weld_key(&v.point(), weld_eps))
            };
            if let (Some(a), Some(b)) = (key(ends[0]), key(ends[1])) {
                between.entry([a.min(b), a.max(b)]).or_default().push(e);
            }
        }
        for edges in between.values().filter(|e| e.len() > 1) {
            for (k, &e) in edges.iter().enumerate() {
                for &g in &edges[k + 1..] {
                    let (on_e, on_g) = (&faces_on[&e], &faces_on[&g]);
                    if on_e.iter().any(|f| on_g.contains(f)) || !lies_on(model, e, g, weld_eps) {
                        continue;
                    }
                    let side: FxHashMap<u32, bool> = on_e
                        .iter()
                        .map(|&f| (f, true))
                        .chain(on_g.iter().map(|&f| (f, false)))
                        .collect();
                    let mut faces: Vec<u32> = side.keys().copied().collect();
                    faces.sort_unstable();
                    out.contacts.insert(faces, side);
                }
            }
        }
    }
    out
}

/// Whether edge `e`, whose ends are edge `g`'s, runs along it: its middle and
/// quarter points within `eps` of it.
fn lies_on(model: &BRepModel, e: u32, g: u32, eps: f64) -> bool {
    let curve = |e: u32| {
        let edge = model.edges.get(e)?;
        Some((edge, model.curves.get(edge.curve_id)?))
    };
    let (Some((e, along)), Some((g, onto))) = (curve(e), curve(g)) else {
        return false;
    };
    let (lo, hi) = (g.param_range.start, g.param_range.end);
    [0.25, 0.5, 0.75].iter().all(|f| {
        let t = e.param_range.start + (e.param_range.end - e.param_range.start) * f;
        let Ok(p) = along.point_at(t) else {
            return false;
        };
        let (at, n) = crate::queries::point::edge_candidates(onto, p, lo, hi, model.tolerance());
        at[..n]
            .iter()
            .filter_map(|&s| onto.point_at(s).ok())
            .any(|q| (q - p).magnitude() <= eps)
    })
}

/// Each mesh vertex's body: the index, in `Solid::all_shells` order, of the
/// shell whose face's triangle uses it, for a solid of more than one shell;
/// `None` for a solid of one shell, whose mesh welds as one.
fn vertex_bodies(model: &BRepModel, solid: SolidId, mesh: &TriangleMesh) -> Option<Vec<u32>> {
    let shells = model.solids.get(solid)?.all_shells();
    if shells.len() < 2 {
        return None;
    }
    let mut shell_of_face: FxHashMap<u32, u32> = FxHashMap::default();
    for (index, &shell_id) in shells.iter().enumerate() {
        if let Some(shell) = model.shells.get(shell_id) {
            for &face_id in &shell.faces {
                shell_of_face.entry(face_id).or_insert(index as u32);
            }
        }
    }
    let mut body = vec![0u32; mesh.vertices.len()];
    for (t, tri) in mesh.triangles.iter().enumerate() {
        let Some(&index) = mesh.face_map.get(t).and_then(|f| shell_of_face.get(f)) else {
            continue;
        };
        for &v in tri {
            if let Some(slot) = body.get_mut(v as usize) {
                *slot = index;
            }
        }
    }
    Some(body)
}

/// The shells of `solid` whose tessellation encloses signed volume of the wrong
/// sign for their role: an outer shell or peer body must enclose POSITIVE
/// volume, a void NEGATIVE (its faces point into the cavity, away from the
/// material).
///
/// `mesh` must be `solid`'s own tessellation; its `face_map` attributes each
/// triangle to the face it came from, and each face to the first shell of
/// [`crate::primitives::solid::Solid::all_shells`] (outer, voids, peers) that
/// lists it — a face listed by two shells counts once, for the first.
///
/// Each shell's divergence sum is taken about one of its own vertices, so a
/// shell far from the origin does not drown its volume in cancellation, and a
/// shell is witnessed only when its signed volume opposes the expected sign by
/// more than `1e-6` of the shell's total unsigned tetrahedron volume — a sign
/// no rounding can produce. A shell enclosing (numerically) nothing is left to
/// the closure/degeneracy conjuncts rather than guessed at here.
///
/// The mesh stands off the curved faces by up to `chord`, so its volume may be
/// wrong by that much over their area. A shell that encloses less than that --
/// the ring a ball leaves round a rod a hair thinner -- is measured from its
/// exact faces instead ([`exact_shell_volume`]); its mesh volume has the sign
/// the facets happen to give it. Where the exact measure cannot tell either, a
/// finer mesh is asked; where that stands off by as much as the shell holds
/// too, the shell is returned as not verified.
pub fn misoriented_shells(
    model: &BRepModel,
    solid: SolidId,
    mesh: &TriangleMesh,
    chord: f64,
) -> Vec<crate::primitives::provenance::MisorientedShell> {
    use crate::primitives::provenance::{MisorientedShell, ShellRole};

    let Some(solid_ref) = model.solids.get(solid) else {
        return Vec::new();
    };
    let mut finer: Option<(Vec<Option<ShellSum>>, f64)> = None;
    let mut shells: Vec<(u32, ShellRole)> = vec![(solid_ref.outer_shell, ShellRole::Outer)];
    shells.extend(solid_ref.inner_shells.iter().map(|&s| (s, ShellRole::Void)));
    shells.extend(solid_ref.peer_shells.iter().map(|&s| (s, ShellRole::Peer)));

    let mut shell_of_face: FxHashMap<u32, usize> = FxHashMap::default();
    for (index, &(shell_id, _)) in shells.iter().enumerate() {
        if let Some(shell) = model.shells.get(shell_id) {
            for &face_id in &shell.faces {
                shell_of_face.entry(face_id).or_insert(index);
            }
        }
    }

    let sums = shell_sums(model, mesh, &shell_of_face, shells.len());
    let mut wrong = Vec::new();
    for (index, (&(shell_id, role), sum)) in shells.iter().zip(sums).enumerate() {
        let Some(sum) = sum else { continue };
        let mut volume = sum.six_signed / 6.0;
        let mut told = !sum.within(chord);
        if !told {
            if let Some(v) = exact_shell_volume(model, shell_id, sum.about, 2.0 * sum.reach) {
                (volume, told) = (v, true);
            }
        }
        if !told {
            let (sums, off) = finer.get_or_insert_with(|| {
                let params = TessellationParams::default();
                let off = crate::tessellation::effective_params(solid_ref, model, &params)
                    .chord_tolerance;
                let mesh = tessellate_solid(solid_ref, model, &params);
                (shell_sums(model, &mesh, &shell_of_face, shells.len()), off)
            });
            if let Some(fine) = sums.get(index).copied().flatten() {
                if !fine.within(*off) {
                    (volume, told) = (fine.six_signed / 6.0, true);
                }
            }
        }
        // A sign rounding could give is no witness.
        let wrong_way = volume * role.expected_volume_sign() < 0.0
            && (sum.within(chord) || volume.abs() * 6.0 > 1e-6 * sum.six_unsigned);
        if wrong_way || !told {
            wrong.push(MisorientedShell {
                shell_id,
                role,
                signed_volume: volume,
                verified: told,
            });
        }
    }
    wrong
}

/// What a mesh says of one shell.
#[derive(Clone, Copy)]
struct ShellSum {
    /// One of its own vertices: the point its volume is summed about.
    about: crate::math::Point3,
    /// Six times the signed volume, and the same with every tetrahedron
    /// counted as positive.
    six_signed: f64,
    six_unsigned: f64,
    /// Twice the area of its curved faces.
    twice_curved: f64,
    /// How far it reaches from `about`.
    reach: f64,
}

impl ShellSum {
    /// Whether the shell holds no more than a mesh standing `chord` off its
    /// curved faces may be wrong by.
    fn within(&self, chord: f64) -> bool {
        self.twice_curved > 0.0 && self.six_signed.abs() / 6.0 <= chord * 0.5 * self.twice_curved
    }
}

/// `mesh`'s sum for each of `count` shells; none for one it has no facet of.
fn shell_sums(
    model: &BRepModel,
    mesh: &TriangleMesh,
    shell_of_face: &FxHashMap<u32, usize>,
    count: usize,
) -> Vec<Option<ShellSum>> {
    let mut sums: Vec<Option<ShellSum>> = vec![None; count];
    let mut curved: FxHashMap<u32, bool> = FxHashMap::default();
    for (t, tri) in mesh.triangles.iter().enumerate() {
        let Some((face_id, &index)) = mesh
            .face_map
            .get(t)
            .and_then(|f| Some((*f, shell_of_face.get(f)?)))
        else {
            continue;
        };
        let (Some(a), Some(b), Some(c)) = (
            mesh.vertices.get(tri[0] as usize),
            mesh.vertices.get(tri[1] as usize),
            mesh.vertices.get(tri[2] as usize),
        ) else {
            continue;
        };
        let (p0, p1, p2) = (
            a.position.to_vec(),
            b.position.to_vec(),
            c.position.to_vec(),
        );
        let Some(slot) = sums.get_mut(index) else {
            continue;
        };
        let entry = slot.get_or_insert(ShellSum {
            about: p0,
            six_signed: 0.0,
            six_unsigned: 0.0,
            twice_curved: 0.0,
            reach: 0.0,
        });
        let r = entry.about;
        let six = (p0 - r).dot(&(p1 - r).cross(&(p2 - r)));
        entry.six_signed += six;
        entry.six_unsigned += six.abs();
        for p in [p0, p1, p2] {
            entry.reach = entry.reach.max((p - r).magnitude());
        }
        let is_curved = *curved.entry(face_id).or_insert_with(|| {
            model
                .faces
                .get(face_id)
                .and_then(|f| model.surfaces.get(f.surface_id))
                .is_none_or(|s| s.surface_type() != SurfaceType::Plane)
        });
        if is_curved {
            entry.twice_curved += (p1 - p0).cross(&(p2 - p0)).magnitude();
        }
    }

    sums
}

/// The signed volume `shell`, `size` across, encloses, from its exact faces
/// measured about `about`, where that is farther from zero than the measure's
/// own error; `None` where it is not, or a face has no exact measure.
fn exact_shell_volume(
    model: &BRepModel,
    shell: u32,
    about: crate::math::Point3,
    size: f64,
) -> Option<f64> {
    let faces = &model.shells.get(shell)?.faces;
    let (mut volume, mut error) = (0.0, 0.0);
    for &f in faces {
        let share = measure_face(f, model, about, size).ok()?;
        volume += share.about(about).1;
        error += share.bounds.1;
    }
    (volume.abs() > error).then_some(volume)
}

/// Diagnostic: the 3D segments of every BOUNDARY edge (an undirected mesh edge
/// incident to exactly one live triangle) in `solid`'s tessellation. Localizes
/// WHERE a non-watertight result leaks — clustered segments reveal a specific
/// seam (e.g. a cyl-cyl saddle ellipse), spread-out segments a classification
/// failure. Diagnostic-only; mirrors `manifold_report`'s welding.
pub fn boundary_edge_positions(
    model: &BRepModel,
    solid: SolidId,
    chord: f64,
    weld_eps: f64,
) -> Vec<[crate::math::vector3::Point3; 2]> {
    let Some(solid_ref) = model.solids.get(solid) else {
        return Vec::new();
    };
    let params = TessellationParams {
        chord_tolerance: chord,
        ..TessellationParams::default()
    };
    let mesh = tessellate_solid(solid_ref, model, &params);
    let mut weld_map: FxHashMap<(i64, i64, i64), u32> = FxHashMap::default();
    let mut welded_index: Vec<u32> = Vec::with_capacity(mesh.vertices.len());
    let mut pos_of: Vec<crate::math::vector3::Point3> = Vec::new();
    for v in &mesh.vertices {
        let key = weld_key(&v.position, weld_eps);
        let next = weld_map.len() as u32;
        let id = *weld_map.entry(key).or_insert(next);
        if id as usize == pos_of.len() {
            pos_of.push(v.position);
        }
        welded_index.push(id);
    }
    let mut directed: FxHashMap<(u32, u32), u32> = FxHashMap::default();
    for tri in &mesh.triangles {
        let a = welded_index[tri[0] as usize];
        let b = welded_index[tri[1] as usize];
        let c = welded_index[tri[2] as usize];
        if a == b || b == c || c == a {
            continue;
        }
        for &(u, v) in &[(a, b), (b, c), (c, a)] {
            *directed.entry((u, v)).or_insert(0) += 1;
        }
    }
    let mut undirected: FxHashMap<(u32, u32), u32> = FxHashMap::default();
    for (&(u, v), &count) in &directed {
        let key = if u < v { (u, v) } else { (v, u) };
        *undirected.entry(key).or_insert(0) += count;
    }
    let mut segs = Vec::new();
    for (&(u, v), &incident) in &undirected {
        if incident == 1 {
            segs.push([pos_of[u as usize], pos_of[v as usize]]);
        }
    }
    segs
}

/// Display-tessellation quality verdict for `solid` — the render-mesh analogue of
/// [`manifold_report`]'s topological check, measured at the **display density**
/// the viewport/exporter actually ships (`TessellationParams::default()`), not a
/// coarse audit chord, because a scribble can be density-dependent.
///
/// Per face (via the mesh `face_map`) it computes three things:
/// 1. **degenerate** zero-area facets;
/// 2. **stored-normal agreement** — winding `(p1−p0)×(p2−p0)` vs the stored vertex
///    normals (catches a facet shaded against its own geometry);
/// 3. **analytic-normal agreement** — winding vs the TRUE surface normal at the
///    facet centroid (`surface.closest_point` → `normal_at`, oriented by face
///    sense). This is the ground-truth check: an inner-bore scribble whose stored
///    normals are wrong-but-self-consistent passes (2) but fails (3), because the
///    off-radial facets disagree with the actual analytic surface.
///
/// Returns the aggregate plus the single **worst face** — a deterministic pointer
/// (lowest analytic agreement, then stored, then most-degenerate, then lowest id)
/// the agent can act on without rendering. `None` if the solid is missing or
/// tessellates to nothing.
pub fn tessellation_quality(
    model: &BRepModel,
    solid: SolidId,
) -> Option<crate::primitives::provenance::TessellationQuality> {
    let solid_ref = model.solids.get(solid)?;
    let mesh = tessellate_solid(solid_ref, model, &TessellationParams::default());
    tessellation_quality_of_mesh(model, &mesh)
}

/// [`tessellation_quality`] of a mesh the caller already has: `mesh` must be
/// the solid's tessellation at [`TessellationParams::default`]. Lets the
/// certificate mesh a solid once for this check and [`mesh_quality_of_mesh`]
/// (meshing an imported part can take tens of seconds).
pub fn tessellation_quality_of_mesh(
    model: &BRepModel,
    mesh: &crate::tessellation::TriangleMesh,
) -> Option<crate::primitives::provenance::TessellationQuality> {
    tessellation_quality_with_normals(model, mesh, &facet_true_normals(model, mesh))
}

/// [`tessellation_quality_of_mesh`] given each facet's true surface normal
/// ([`facet_true_normals`]), so a caller running both quality checks on one
/// mesh finds every facet's footpoint once.
pub fn tessellation_quality_with_normals(
    model: &BRepModel,
    mesh: &crate::tessellation::TriangleMesh,
    true_normals: &[Option<crate::math::Vector3>],
) -> Option<crate::primitives::provenance::TessellationQuality> {
    use crate::primitives::provenance::{TessFaceDefect, TessellationQuality};
    use std::cmp::Ordering::Equal;
    if mesh.triangles.is_empty() {
        return None;
    }
    let has_faces = mesh.face_map.len() == mesh.triangles.len();

    // Per-face: (triangles, degenerate, stored_agree, analytic_agree, comparable).
    let mut per_face: FxHashMap<u32, (usize, usize, usize, usize, usize)> = FxHashMap::default();
    let mut degenerate_triangles = 0usize;
    let mut stored_agree = 0usize;
    let mut analytic_agree = 0usize;
    let mut comparable = 0usize;
    let mut sub_tolerance_facets = 0usize;
    // A facet narrower than this has no direction to judge (see
    // `TessellationQuality::sub_tolerance_facets`).
    let sliver = {
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for v in &mesh.vertices {
            let p = [v.position.x, v.position.y, v.position.z];
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let diag = (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>().sqrt();
        if diag.is_finite() {
            diag * 1e-6
        } else {
            0.0
        }
    };

    for (i, tri) in mesh.triangles.iter().enumerate() {
        let v0 = mesh.vertices[tri[0] as usize];
        let v1 = mesh.vertices[tri[1] as usize];
        let v2 = mesh.vertices[tri[2] as usize];
        let geo = (v1.position - v0.position).cross(&(v2.position - v0.position));
        let fid = if has_faces { mesh.face_map[i] } else { 0 };
        let entry = per_face.entry(fid).or_insert((0, 0, 0, 0, 0));
        entry.0 += 1;
        if geo.magnitude() <= 1e-12 {
            degenerate_triangles += 1;
            entry.1 += 1;
            continue;
        }
        // Its smallest altitude: twice the area over the longest edge.
        let longest = (v1.position - v0.position)
            .magnitude()
            .max((v2.position - v1.position).magnitude())
            .max((v0.position - v2.position).magnitude());
        if longest > 0.0 && geo.magnitude() / longest < sliver {
            sub_tolerance_facets += 1;
            continue;
        }
        comparable += 1;
        entry.4 += 1;
        // (1) stored-normal agreement.
        let stored = v0.normal + v1.normal + v2.normal;
        if stored.dot(&geo) > 0.0 {
            stored_agree += 1;
            entry.2 += 1;
        }
        // (2) analytic-normal agreement (ground truth). Unresolvable normal ⇒
        // treat as agreeing rather than manufacture a false defect.
        // Unresolvable normal => agreeing (never manufacture a defect).
        if true_normals
            .get(i)
            .copied()
            .flatten()
            .is_none_or(|n| n.dot(&geo) > 0.0)
        {
            analytic_agree += 1;
            entry.3 += 1;
        }
    }

    let normal_agreement = if comparable == 0 {
        1.0
    } else {
        stored_agree as f64 / comparable as f64
    };
    let analytic_normal_agreement = if comparable == 0 {
        1.0
    } else {
        analytic_agree as f64 / comparable as f64
    };
    let inconsistent_facets = comparable.saturating_sub(stored_agree);
    let off_surface_facets = comparable.saturating_sub(analytic_agree);

    // Worst defective face, chosen deterministically.
    let mut defects: Vec<TessFaceDefect> = per_face
        .into_iter()
        .filter_map(|(fid, (tris, degen, st_a, an_a, cmp))| {
            let na = if cmp == 0 {
                1.0
            } else {
                st_a as f64 / cmp as f64
            };
            let aa = if cmp == 0 {
                1.0
            } else {
                an_a as f64 / cmp as f64
            };
            // A face with ANY off-surface facet is a defect: the verdict
            // fails on one such facet, so the face it is on is named, however
            // many good facets dilute its agreement ratio.
            let off = cmp.saturating_sub(an_a);
            let clean_face = degen == 0
                && na >= TessellationQuality::MIN_NORMAL_AGREEMENT
                && aa >= TessellationQuality::MIN_ANALYTIC_AGREEMENT
                && off == 0;
            if clean_face {
                return None;
            }
            Some(TessFaceDefect {
                face_id: fid as u64,
                triangles: tris,
                degenerate_triangles: degen,
                normal_agreement: na,
                analytic_normal_agreement: aa,
                off_surface_facets: off,
            })
        })
        .collect();
    defects.sort_by(|a, b| {
        a.analytic_normal_agreement
            .partial_cmp(&b.analytic_normal_agreement)
            .unwrap_or(Equal)
            .then(
                a.normal_agreement
                    .partial_cmp(&b.normal_agreement)
                    .unwrap_or(Equal),
            )
            .then(b.degenerate_triangles.cmp(&a.degenerate_triangles))
            .then(a.face_id.cmp(&b.face_id))
    });
    let worst_face = defects.first().cloned();

    let mut quality = TessellationQuality::evaluate(
        mesh.triangles.len(),
        degenerate_triangles,
        normal_agreement,
        analytic_normal_agreement,
        inconsistent_facets,
        off_surface_facets,
        worst_face,
    );
    quality.defects = defects;
    quality.sub_tolerance_facets = sub_tolerance_facets;
    Some(quality)
}

/// Each facet's TRUE surface normal at its centroid, oriented by face sense
/// and normalised, parallel to `mesh.triangles`; `None` where it cannot be
/// resolved (no face, a degenerate facet, no footpoint).
///
/// The footpoint is searched locally: from the facet's own vertices' (u, v)
/// where the tessellator recorded them, otherwise from the previous facet's
/// footpoint on the same face (facets are emitted neighbour by neighbour).
/// The global search runs only without a seed, or when the local answer
/// lands farther from the centroid than half the facet's longest edge (a
/// wrong branch; the true footpoint is a sagitta away).
/// A global search per facet, twice (once per quality check), was 70 s of
/// the bench vice's 100 s of certification.
pub fn facet_true_normals(
    model: &BRepModel,
    mesh: &crate::tessellation::TriangleMesh,
) -> Vec<Option<crate::math::Vector3>> {
    use rayon::prelude::*;
    let has_faces = mesh.face_map.len() == mesh.triangles.len();
    let tol = model.tolerance;
    let face_of = |i: usize| if has_faces { mesh.face_map[i] } else { 0 };
    // Runs of consecutive facets on one face. Within a run each facet seeds
    // the next (so a run is walked in order); runs are independent, so they
    // go in parallel. The result is the same as one sequential walk: a seed
    // never crosses a face change either way.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for i in 0..mesh.triangles.len() {
        match runs.last_mut() {
            Some((start, end)) if face_of(*start) == face_of(i) && *end == i => *end = i + 1,
            _ => runs.push((i, i + 1)),
        }
    }
    let per_run: Vec<Vec<Option<crate::math::Vector3>>> = runs
        .par_iter()
        .map(|&(start, end)| {
            let mut previous: Option<(f64, f64)> = None;
            (start..end)
                .map(|i| {
                    let normal = facet_true_normal(model, mesh, i, face_of(i), previous, tol);
                    previous = normal.map(|(uv, _)| uv).or(previous);
                    normal.map(|(_, n)| n)
                })
                .collect()
        })
        .collect();
    per_run.into_iter().flatten().collect()
}

/// One facet's true normal and the footpoint it was found at.
fn facet_true_normal(
    model: &BRepModel,
    mesh: &crate::tessellation::TriangleMesh,
    i: usize,
    fid: u32,
    previous: Option<(f64, f64)>,
    tol: crate::math::Tolerance,
) -> Option<((f64, f64), crate::math::Vector3)> {
    let tri = mesh.triangles.get(i)?;
    let face = model.faces.get(fid)?;
    let surface = model.surfaces.get(face.surface_id)?;
    let v = |k: usize| mesh.vertices.get(tri[k] as usize).copied();
    let (v0, v1, v2) = (v(0)?, v(1)?, v(2)?);
    let (p0, p1, p2) = (v0.position, v1.position, v2.position);
    let centroid = crate::math::Point3::new(
        (p0.x + p1.x + p2.x) / 3.0,
        (p0.y + p1.y + p2.y) / 3.0,
        (p0.z + p1.z + p2.z) / 3.0,
    );
    let reach = 0.5
        * (p1 - p0)
            .magnitude()
            .max((p2 - p1).magnitude())
            .max((p0 - p2).magnitude());
    let (u, w) = facet_footpoint(
        surface,
        &centroid,
        [v0.uv, v1.uv, v2.uv],
        previous,
        reach,
        tol,
    )?;
    let n = (surface.normal_at(u, w).ok()? * face.orientation.sign())
        .normalize()
        .ok()?;
    Some(((u, w), n))
}

/// The (u, v) of the surface point nearest `centroid`, started from the mean
/// of the facet's vertex parameters (unwrapped across a periodic seam), with
/// the global search as the fallback.
fn facet_footpoint(
    surface: &dyn crate::primitives::surface::Surface,
    centroid: &crate::math::Point3,
    uvs: [Option<(f64, f64)>; 3],
    previous: Option<(f64, f64)>,
    reach: f64,
    tol: crate::math::Tolerance,
) -> Option<(f64, f64)> {
    let seed = match uvs {
        [Some(a), Some(b), Some(c)] => {
            let near = |x0: f64, x: f64, period: Option<f64>| match period {
                Some(t) if t > 0.0 => x - t * ((x - x0) / t).round(),
                _ => x,
            };
            let (pu, pv) = (surface.period_u(), surface.period_v());
            Some((
                (a.0 + near(a.0, b.0, pu) + near(a.0, c.0, pu)) / 3.0,
                (a.1 + near(a.1, b.1, pv) + near(a.1, c.1, pv)) / 3.0,
            ))
        }
        _ => previous,
    };
    let local = seed.and_then(|seed| surface.closest_point_near(centroid, seed, tol).ok());
    if let Some(uv) = local {
        if is_footpoint(surface, centroid, uv, reach) {
            return Some(uv);
        }
    }
    let global = surface.closest_point(centroid, tol).ok()?;
    // The footpoint is the NEAREST surface point, and the global search finds
    // it from a grid of seeds, so it can settle farther away than the local
    // answer it was asked to check. Beside a patch edge where the
    // parametrisation folds back on itself it settled on the edge row, a
    // hundred times farther than the local answer, and the normal there is
    // the fold's, turned over (CADGenBench part 241: 42 facets lying on
    // their surface judged off it, and an inverted one would have passed).
    // A local answer within reach that lands nearer than the global one is
    // the better footpoint; one beyond reach is a wrong branch, as before.
    let miss = |uv: (f64, f64)| {
        surface
            .point_at(uv.0, uv.1)
            .map_or(f64::INFINITY, |q| q.distance(centroid))
    };
    Some(match local {
        Some(near) if miss(near) <= reach && miss(near) < miss(global) => near,
        _ => global,
    })
}

/// Is `uv` a footpoint of `p` within `reach`: the surface point there is
/// near, and the miss is normal to the surface (orthogonal to both tangents
/// to 1e-6 relative)? A local solve that stopped short, or settled on a
/// shoulder, fails this and the caller searches globally.
fn is_footpoint(
    surface: &dyn crate::primitives::surface::Surface,
    p: &crate::math::Point3,
    uv: (f64, f64),
    reach: f64,
) -> bool {
    let Ok(sp) = surface.evaluate_full(uv.0, uv.1) else {
        return false;
    };
    let r = sp.position - *p;
    let miss = r.magnitude();
    if miss > reach {
        return false;
    }
    if miss <= 1e-12 {
        return true;
    }
    let along = |t: crate::math::Vector3| {
        let len = t.magnitude();
        len <= 0.0 || (r.dot(&t) / (len * miss)).abs() <= 1e-6
    };
    along(sp.du) && along(sp.dv)
}

/// Angle (degrees) between a facet's winding normal `geo` and the unit true
/// surface normal `n`. `None` for a degenerate facet.
fn facet_deviation_deg(geo: &crate::math::Vector3, n: &crate::math::Vector3) -> Option<f64> {
    let g = geo.normalize().ok()?;
    Some(g.dot(n).clamp(-1.0, 1.0).acos().to_degrees())
}

/// Angular extent a triangle covers on a periodic direction of period `p` — the
/// circle minus the largest gap between its three (wrapped) parameter values. A
/// thin seam triangle covers ~0; a facet bridging across the interior (the bore
/// "wing") covers ~p/2 or more.
pub fn periodic_coverage(u0: f64, u1: f64, u2: f64, p: f64) -> f64 {
    if p <= 0.0 {
        return 0.0;
    }
    let mut us = [u0.rem_euclid(p), u1.rem_euclid(p), u2.rem_euclid(p)];
    us.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let g0 = us[1] - us[0];
    let g1 = us[2] - us[1];
    let g2 = p - us[2] + us[0]; // wrap gap
    let max_gap = g0.max(g1).max(g2);
    p - max_gap
}

/// Relative width of the "exactly half the period" band.
///
/// `rem_euclid` and the sort leave a few ulps of error, so a facet whose
/// extreme vertices are exactly antipodal lands at `p/2 ± 1e-16` and never
/// exactly on it. `p * 1e-9` sits millions of ulps above that noise floor
/// while still being ~1e-9 rad — nine orders below any span that means
/// anything geometrically.
const HALF_PERIOD_BAND_REL: f64 = 1e-9;

/// True when a facet bridges across a periodic face — an edge cutting through
/// the interior instead of lying inside the trim.
///
/// **Why this is not simply `coverage > p/2`.** It was, and the strict
/// inequality had a blind spot exactly where it mattered most. A bore drilled
/// through a cylinder ON ITS AXIS breaks out at two exactly antipodal `u`, so
/// the facet spanning between them has coverage of precisely `p/2` — and
/// `p/2 > p/2` is false. Measured on a hollow skirt with one cross bore: the
/// worst facet ran as a single straight 86mm chord from `y=+43` to `y=-43`
/// through the solid's interior, the certificate reported
/// `max_normal_deviation_deg = 90.0` for it, and this gate reported ZERO
/// bridging facets. The maximally-bridging facet was the one case the test let
/// through, and it is not a rare tie — every axis-centred bore produces it.
///
/// **Why not just relax to `>=`.** Coverage of exactly `p/2` means "some
/// vertex pair is antipodal", and antipodal pairs are not exclusively
/// bridging. Split a cylinder lengthwise into two π-wide faces: a facet with
/// vertices on both seam trim edges has coverage `p/2` and crosses nothing.
/// In UV that facet and the bore bridge are structurally identical, so the
/// discriminator cannot come from the facet — it comes from the FACE. A face
/// that only spans half a period legitimately owns `p/2` boundary facets; a
/// face wider than that does not.
///
/// `face_u_span` is the face's own measured u-extent. Pass `p` when it is
/// unknown, which degrades this to the plain half-period test.
pub fn is_bridging_facet(u0: f64, u1: f64, u2: f64, p: f64, face_u_span: f64) -> bool {
    if p <= 0.0 {
        return false;
    }
    let coverage = periodic_coverage(u0, u1, u2, p);
    let half = 0.5 * p;
    let band = p * HALF_PERIOD_BAND_REL;

    if coverage > half + band {
        // Unambiguously wider than half the period. No facet of any face
        // reaches this without an edge leaving the surface.
        true
    } else if coverage >= half - band {
        // Antipodal within tolerance — the ambiguous case, decided by the
        // face rather than the facet.
        face_u_span > half + band
    } else {
        false
    }
}

/// True when the surface does not actually move as `u` varies at this `v` —
/// a parametric singularity, i.e. a pole.
///
/// **Why this exists.** A sphere's pole is one 3D point that every `u` maps to,
/// so the pole vertex's `u` is whatever the tessellator happened to write. On a
/// radius-10 sphere the four pole facets record `u = (π, 0, 0.063)`, which
/// reads as spanning exactly half the period while the facet's real 3D edges
/// are 0.3mm. Judged on `u` alone they are indistinguishable from a bore bridge
/// whose edge is an 86mm chord through the middle of the part; judged on
/// whether the surface moves with `u`, they are trivially separable.
///
/// Measures rather than special-cases the sphere: step half a period in `u` and
/// ask whether the surface went anywhere. Any surface with a degenerate `u` row
/// is handled, including ones not yet written.
pub(crate) fn u_is_degenerate_at(surface: &dyn Surface, v: f64, p: f64) -> bool {
    let (Ok(a), Ok(b)) = (surface.point_at(0.0, v), surface.point_at(0.5 * p, v)) else {
        // A surface that cannot be evaluated here tells us nothing; treat the
        // parameterisation as sound rather than silently excusing the facet.
        return false;
    };
    // Scaled to the surface's own size so this is not a millimetre threshold
    // pretending to be general: a pole is where the half-period step collapses
    // to nothing next to the extent the same step covers elsewhere.
    let reference = surface
        .point_at(0.0, v)
        .ok()
        .zip(surface.point_at(0.25 * p, v).ok())
        .map(|(x, y)| (y - x).magnitude())
        .unwrap_or(0.0);
    let step = (b - a).magnitude();
    step <= 1e-9 || step <= reference * 1e-6
}

/// A facet corner is on a pole when sweeping `u` half a period from it moves
/// the point by less than this fraction of the facet's longest edge.
const POLE_CORNER_RATIO: f64 = 1e-6;

/// True when stepping half a period in `u` from `uv` moves the surface point
/// by less than `bound`: at the scale `bound` stands for, `u` means nothing
/// there.
///
/// [`u_is_degenerate_at`] asks the same of a `v` in absolute terms (a
/// nanometre) and [`at_pole_point`] of a pole at an END of the surface's
/// domain. Neither sees a cone's apex when the cone is unbounded and the
/// corner's projection lands a few nanometres up the cone: the half-period
/// step there is twice that, not zero. Such a corner's `u` is as arbitrary as
/// a pole's -- the apex facets of a drill point read as spanning half the
/// period (CADGenBench part 244: nine of them, each 0.7 degrees off the true
/// normal). A facet whose corner is merely NEAR the axis is not excused: a
/// corner one hundredth of the facet's size from it moves by twice that.
fn u_moves_less_than(surface: &dyn Surface, uv: (f64, f64), p: f64, bound: f64) -> bool {
    match (
        surface.point_at(uv.0, uv.1),
        surface.point_at(uv.0 + 0.5 * p, uv.1),
    ) {
        (Ok(a), Ok(b)) => (b - a).magnitude() <= bound,
        // A surface that cannot be evaluated here excuses nothing.
        _ => false,
    }
}

/// True when `q` sits ON a pole of `surface`: a domain end in v where every
/// u maps to one point (a sphere's poles). Judged by position, not by the v a
/// projection returns -- projecting the pole point lands a hair off the pole
/// in v, where [`u_is_degenerate_at`] no longer reads it as one, while its u
/// is still arbitrary.
fn at_pole_point(surface: &dyn Surface, q: crate::math::Point3, p: f64) -> bool {
    let (_, (v_lo, v_hi)) = surface.parameter_bounds();
    let v_mid = 0.5 * (v_lo + v_hi);
    // The surface's own size: how far a quarter period carries a point at mid v.
    let size = match (
        surface.point_at(0.0, v_mid),
        surface.point_at(0.25 * p, v_mid),
    ) {
        (Ok(a), Ok(b)) if v_mid.is_finite() => (b - a).magnitude(),
        _ => return false,
    };
    [v_lo, v_hi].iter().filter(|v| v.is_finite()).any(|&v| {
        u_is_degenerate_at(surface, v, p)
            && surface
                .point_at(0.0, v)
                .map(|pole| pole.distance(&q) <= size * 1e-6)
                .unwrap_or(false)
    })
}

/// True when the facet `corners` lies ON a pole of `surface` with the pole
/// strictly inside it: the three corners stand round the pole.
///
/// **Why this exists.** [`at_pole_point`] excuses a facet with a corner AT
/// the pole, whose `u` is arbitrary. A face that contains a pole in its
/// interior -- a spherical pocket floor bounded by four arcs -- is as often
/// meshed with no vertex on the pole at all, and the facet covering it has
/// its corners on three sides of it: their `u` are well defined and
/// necessarily spread over more than half the period, because going round
/// the pole IS going round in `u`. Read on `u` alone that facet is a bridge;
/// it is 0.2 mm across and lies on the sphere (CADGenBench part 203: five
/// such floors, one such facet each, 1.5 degrees off the true normal).
///
/// A facet that really bridges cannot pass this. The pole must lie within
/// `on_surface_tol` -- the mesh's own chord -- of the facet's plane, so the
/// facet is on the surface there, and its foot on that plane must be
/// strictly inside the facet. A facet cutting through the solid has its
/// corners on the surface and its plane through the interior: either the
/// pole is far from that plane, or the plane passes through the pole and
/// cuts the surface in a curve through all three corners and the pole, and
/// a point of that curve is not inside a triangle of three others on it.
///
/// The pole may also stand over an edge two facets share. They meet there in
/// a ridge, so its foot along either one's normal lies just past the edge, and
/// each would leave the pole to the other (CADGenBench part 240: a pocket
/// floor whose mesh has an edge 1.4 micrometres under the pole). So it is also
/// asked along the surface's own axis at the pole, which passes through one
/// facet or the edge of two: no farther below the pole than `on_surface_tol`.
fn facet_encloses_pole(
    surface: &dyn Surface,
    corners: [crate::math::Point3; 3],
    p: f64,
    on_surface_tol: f64,
) -> bool {
    let (_, (v_lo, v_hi)) = surface.parameter_bounds();
    let [a, b, c] = corners;
    let normal = (b - a).cross(&(c - a));
    let area2 = normal.magnitude();
    if area2 <= 0.0 {
        return false;
    }
    let unit = normal * (1.0 / area2);
    // The smallest of the barycentric coordinates of a point of the facet's
    // plane: each a sub-triangle's share of the facet's area, signed.
    let least_share = |q: crate::math::Point3| {
        [(b, c), (c, a), (a, b)]
            .iter()
            .map(|(x, y)| (*x - q).cross(&(*y - q)).dot(&unit) / area2)
            .fold(f64::INFINITY, f64::min)
    };
    const INSIDE: f64 = 1e-6;
    // The middle of the surface's middle row, on its axis.
    let v_mid = 0.5 * (v_lo + v_hi);
    let middle = match (
        surface.point_at(0.0, v_mid),
        surface.point_at(0.5 * p, v_mid),
    ) {
        (Ok(x), Ok(y)) if v_mid.is_finite() => Some(x + (y - x) * 0.5),
        _ => None,
    };
    [v_lo, v_hi].iter().filter(|v| v.is_finite()).any(|&v| {
        if !u_is_degenerate_at(surface, v, p) {
            return false;
        }
        let Ok(pole) = surface.point_at(0.0, v) else {
            return false;
        };
        let height = (pole - a).dot(&unit);
        if height.abs() > on_surface_tol {
            return false;
        }
        if least_share(pole - unit * height) > INSIDE {
            return true;
        }
        let Some(axis) = middle.and_then(|m| (pole - m).normalize().ok()) else {
            return false;
        };
        let depth = height / axis.dot(&unit);
        depth.abs() <= on_surface_tol && least_share(pole - axis * depth) >= -INSIDE
    })
}

/// Each periodic face's u-extent, measured from the tessellated vertices.
///
/// Deliberately NOT read from `Face::uv_bounds`: on the boolean-produced faces
/// this gate exists to judge, that field reads its `[0, 1, 0, 1]` default while
/// the same face's vertices span `u` over `[0, 2π]`. Trusting it would silently
/// hand `is_bridging_facet` a span of 1.0 radian for a full cylinder and
/// classify every antipodal facet as legitimate.
///
/// The extent is `p - largest_gap` rather than `max - min`, for the same reason
/// `periodic_coverage` is: a face straddling the seam has vertices at both ends
/// of the domain, and `max - min` would read the full period for a face that
/// occupies a sliver of it.
/// A point's (u, v) on `surface`: its projection, so it is in THAT surface's
/// own chart whatever a welded mesh vertex happens to have stored.
///
/// The vertex's stored (u, v) -- or the face's previous projection -- seeds
/// a local solve first, kept only when it lands within a hair of the point:
/// a vertex
/// meshed on this face carries this face's parameters, and a global search for
/// every corner of every facet made the certificate's per-facet checks six
/// global searches per facet (120 200 for a 20 000-facet NURBS wall). A
/// stored value from a neighbour's chart (a welded rim vertex) does not land
/// on the point, and the global search runs as before.
fn project_uv(
    surface: &dyn crate::primitives::surface::Surface,
    p: crate::math::Point3,
    stored: Option<(f64, f64)>,
) -> Option<(f64, f64)> {
    let tol = crate::math::Tolerance::default();
    if let Some(seed) = stored {
        let hair = 1e-6 * (1.0 + (p - crate::math::Point3::new(0.0, 0.0, 0.0)).magnitude());
        // A mesh vertex lies ON the surface, so a solve that lands back on
        // it is its parameter: no normality test, which a sub-micron miss
        // (pure solver noise) would fail at random.
        if let Ok(uv) = surface.closest_point_near(&p, seed, tol) {
            if surface
                .point_at(uv.0, uv.1)
                .is_ok_and(|q| q.distance(&p) <= hair)
            {
                return Some(uv);
            }
        }
    }
    surface.closest_point(&p, tol).ok()
}

/// Where a face's mesh vertices land on its surface, each found once.
///
/// A vertex belongs to about six facets and both checks ask for every corner
/// of every facet: some twelve projections of one point. Only a vertex that
/// carries its own (u, v) is kept: its projection starts there, so it is the
/// same whoever asks. One without starts from the last answer and is projected
/// each time, as before.
#[derive(Default, Clone)]
struct CornerProjections(FxHashMap<u32, Option<(f64, f64)>>);

impl CornerProjections {
    fn project(
        &mut self,
        surface: &dyn crate::primitives::surface::Surface,
        index: u32,
        vertex: &crate::tessellation::MeshVertex,
        last: Option<(f64, f64)>,
    ) -> Option<(f64, f64)> {
        let Some(own) = vertex.uv else {
            return project_uv(surface, vertex.position, last);
        };
        *self
            .0
            .entry(index)
            .or_insert_with(|| project_uv(surface, vertex.position, Some(own)))
    }
}

fn measure_face_u_spans(
    mesh: &TriangleMesh,
    model: &BRepModel,
    has_faces: bool,
) -> (FxHashMap<u32, f64>, FxHashMap<u32, CornerProjections>) {
    // Each periodic face's vertices are projected in that face's mesh order
    // (the last projection seeds the next -- see `project_uv`), so faces run
    // in parallel with every projection unchanged.
    let mut face_order: FxHashMap<u32, usize> = FxHashMap::default();
    let mut groups: Vec<(u32, Vec<usize>)> = Vec::new();
    for i in 0..mesh.triangles.len() {
        let fid = if has_faces { mesh.face_map[i] } else { 0 };
        let slot = *face_order.entry(fid).or_insert_with(|| {
            groups.push((fid, Vec::new()));
            groups.len() - 1
        });
        groups[slot].1.push(i);
    }
    let by_face: Vec<(u32, Vec<f64>, CornerProjections)> = {
        use rayon::prelude::*;
        groups
            .par_iter()
            .filter_map(|(fid, tris)| {
                let surface = model
                    .faces
                    .get(*fid)
                    .and_then(|f| model.surfaces.get(f.surface_id))?;
                let p = surface.period_u()?;
                let mut last_seed: Option<(f64, f64)> = None;
                let mut us = Vec::with_capacity(3 * tris.len());
                let mut corners = CornerProjections::default();
                for &i in tris {
                    for &vi in mesh.triangles[i].iter() {
                        let v = mesh.vertices[vi as usize];
                        if let Some(uv) = corners.project(surface, vi, &v, last_seed) {
                            last_seed = Some(uv);
                            us.push(uv.0.rem_euclid(p));
                        }
                    }
                }
                Some((*fid, us, corners))
            })
            .collect()
    };
    let mut corners_by_face = FxHashMap::default();
    let mut us_by_face = Vec::with_capacity(by_face.len());
    for (fid, us, corners) in by_face {
        corners_by_face.insert(fid, corners);
        us_by_face.push((fid, us));
    }

    let mut spans = FxHashMap::default();
    for (fid, mut us) in us_by_face {
        let Some(p) = model
            .faces
            .get(fid)
            .and_then(|f| model.surfaces.get(f.surface_id))
            .and_then(|s| s.period_u())
        else {
            continue;
        };
        if us.is_empty() {
            continue;
        }
        us.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mut max_gap = p - us[us.len() - 1] + us[0]; // wrap gap
        for w in us.windows(2) {
            let g = w[1] - w[0];
            if g > max_gap {
                max_gap = g;
            }
        }
        spans.insert(fid, p - max_gap);
    }
    (spans, corners_by_face)
}

/// **Mesh-quality** verdict — the render mesh against the CAD tessellation rules:
/// boundary conformance (no facet bridges across a periodic/closed lateral),
/// normal deviation from the true surface (smoothness / off-surface bridges), and
/// the agent-facing aspect-ratio / min-angle readout. A facet can be watertight,
/// non-degenerate and correctly oriented yet still bridge the bore (the "wing") —
/// this catches that. `None` if the solid is missing or tessellates to nothing.
pub fn mesh_quality(
    model: &BRepModel,
    solid: SolidId,
) -> Option<crate::primitives::provenance::MeshQuality> {
    let solid_ref = model.solids.get(solid)?;
    let mesh = tessellate_solid(solid_ref, model, &TessellationParams::default());
    mesh_quality_of_mesh(model, &mesh)
}

/// [`mesh_quality`] of a mesh the caller already has: `mesh` must be the
/// solid's tessellation at [`TessellationParams::default`].
pub fn mesh_quality_of_mesh(
    model: &BRepModel,
    mesh: &crate::tessellation::TriangleMesh,
) -> Option<crate::primitives::provenance::MeshQuality> {
    mesh_quality_with_normals(model, mesh, &facet_true_normals(model, mesh))
}

/// [`mesh_quality_of_mesh`] given each facet's true surface normal
/// ([`facet_true_normals`]).
pub fn mesh_quality_with_normals(
    model: &BRepModel,
    mesh: &crate::tessellation::TriangleMesh,
    true_normals: &[Option<crate::math::Vector3>],
) -> Option<crate::primitives::provenance::MeshQuality> {
    use crate::primitives::provenance::{MeshFaceQualityDefect, MeshQuality};
    use std::cmp::Ordering::Equal;
    if mesh.triangles.is_empty() {
        return None;
    }
    let has_faces = mesh.face_map.len() == mesh.triangles.len();

    // Every periodic face's own u-extent, measured before any facet is judged.
    // `is_bridging_facet` cannot decide the exactly-half-period case from the
    // facet alone, and this is the only thing that separates the two readings.
    let (face_spans, spans_corners) = measure_face_u_spans(&mesh, model, has_faces);

    // How far a facet's centroid may sit off the true surface and still be
    // ON it: the mesh's own chord -- the default chord, floored to the part's
    // size exactly as `tessellate_solid` floors it.
    let on_surface_tol = {
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for v in &mesh.vertices {
            for (k, c) in [v.position.x, v.position.y, v.position.z]
                .into_iter()
                .enumerate()
            {
                lo[k] = lo[k].min(c);
                hi[k] = hi[k].max(c);
            }
        }
        let diag = (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>().sqrt();
        TessellationParams::default()
            .chord_tolerance
            .max(if diag.is_finite() { diag * 5.0e-4 } else { 0.0 })
    };
    // A facet off the surface normal is a FOLD only if it also LEAVES the
    // surface -- its centroid farther off than the chord, as a facet bridging
    // a bore does. A near-degenerate sliver lying on the surface has a
    // meaningless plane, not a fold; its shape is reported by the aspect
    // ratio and minimum angle, which are readouts, not gates.
    let leaves_surface = |fid: u32, c: crate::math::Point3| -> bool {
        let Some(face) = model.faces.get(fid) else {
            return true;
        };
        let Some(surface) = model.surfaces.get(face.surface_id) else {
            return true;
        };
        match surface
            .closest_point(&c, crate::math::Tolerance::default())
            .and_then(|(u, v)| surface.point_at(u, v))
        {
            Ok(q) => q.distance(&c) > on_surface_tol,
            Err(_) => true,
        }
    };

    // Each face is judged on its own facets, in their mesh order: a face's
    // projections seed only from that face's previous one, so faces run in
    // parallel with every projection -- and so the verdict -- unchanged.
    let mut face_order: FxHashMap<u32, usize> = FxHashMap::default();
    let mut groups: Vec<(u32, Vec<usize>)> = Vec::new();
    for i in 0..mesh.triangles.len() {
        let fid = if has_faces { mesh.face_map[i] } else { 0 };
        let slot = *face_order.entry(fid).or_insert_with(|| {
            groups.push((fid, Vec::new()));
            groups.len() - 1
        });
        groups[slot].1.push(i);
    }
    let judge_face = |fid: u32, tris: &[usize]| -> Option<(f64, f64, f64, usize)> {
        // (worst_aspect, min_angle_deg, max_normal_dev_deg, boundary_cross)
        let mut entry: Option<(f64, f64, f64, usize)> = None;
        // The last projection on this face seeds the next (see `project_uv`).
        let mut crossing_seed: Option<(f64, f64)> = None;
        // The span measure has projected this face's corners already.
        let mut corners = spans_corners.get(&fid).cloned().unwrap_or_default();
        // Only a face that closes on itself (periodic in u) can be bridged;
        // on any other the corner projections would be read by nothing.
        let face_surface = model
            .faces
            .get(fid)
            .and_then(|f| model.surfaces.get(f.surface_id))
            .and_then(|s| s.period_u().map(|p| (s, p)));
        for &i in tris {
            let tri = mesh.triangles[i];
            let v0 = mesh.vertices[tri[0] as usize];
            let v1 = mesh.vertices[tri[1] as usize];
            let v2 = mesh.vertices[tri[2] as usize];
            let (p0, p1, p2) = (v0.position, v1.position, v2.position);
            let geo = (p1 - p0).cross(&(p2 - p0));
            if geo.magnitude() <= 1e-12 {
                continue; // zero-area handled by TessellationQuality
            }
            let e = entry.get_or_insert((1.0, 180.0, 0.0, 0));

            // Aspect ratio = longest edge / shortest edge.
            let e0 = (p1 - p0).magnitude();
            let e1 = (p2 - p1).magnitude();
            let e2 = (p0 - p2).magnitude();
            let lo = e0.min(e1).min(e2).max(1e-12);
            let hi = e0.max(e1).max(e2);
            e.0 = e.0.max(hi / lo);

            // Smallest interior angle (law of cosines).
            let ang = |a: f64, b: f64, c: f64| -> f64 {
                (((a * a + b * b - c * c) / (2.0 * a * b)).clamp(-1.0, 1.0))
                    .acos()
                    .to_degrees()
            };
            let tmin = ang(e0, e2, e1).min(ang(e0, e1, e2)).min(ang(e1, e2, e0));
            e.1 = e.1.min(tmin);

            // Normal deviation from the true surface.
            if let Some(dev) = true_normals
                .get(i)
                .copied()
                .flatten()
                .and_then(|n| facet_deviation_deg(&geo, &n))
            {
                let centroid = crate::math::Point3::new(
                    (p0.x + p1.x + p2.x) / 3.0,
                    (p0.y + p1.y + p2.y) / 3.0,
                    (p0.z + p1.z + p2.z) / 3.0,
                );
                let counts = dev <= MeshQuality::MAX_NORMAL_DEVIATION_DEG
                    || !has_faces
                    || leaves_surface(fid, centroid);
                if counts {
                    e.2 = e.2.max(dev);
                }
            }

            // Boundary conformance: a facet bridging across a periodic/closed
            // lateral. Where the corners ARE on this face's own surface: a
            // vertex shared with a neighbour carries ONE face's stored (u, v)
            // after the shell weld (a torus rim vertex kept its cylinder's
            // v = -45), so the stored value is not this face's chart. Project
            // instead.
            let Some((surface, p)) = face_surface else {
                continue;
            };
            let mut corner = |k: usize, v: crate::tessellation::MeshVertex| {
                let uv = corners.project(surface, tri[k], &v, crossing_seed)?;
                crossing_seed = Some(uv);
                Some(uv)
            };
            let Some((uv0, uv1, uv2)) =
                (|| Some((corner(0, v0)?, corner(1, v1)?, corner(2, v2)?)))()
            else {
                continue;
            };
            // The face's own u-extent is the discriminator -- see
            // `is_bridging_facet`. Absent a measurement, `p` reduces this to
            // the plain half-period test.
            let span = face_spans.get(&fid).copied().unwrap_or(p);
            // A vertex at a u-singularity (a sphere's pole) has an ARBITRARY u,
            // so the facet's apparent span is nominal and the test below would
            // be reading noise. Checked only for facets that already passed the
            // span screen -- 4 of 19800 on a sphere -- so the two extra surface
            // evaluations cost nothing on the common path.
            let at_singularity = || {
                [uv0, uv1, uv2]
                    .iter()
                    .any(|uv| u_is_degenerate_at(surface, uv.1, p))
                    || [p0, p1, p2].iter().any(|&q| at_pole_point(surface, q, p))
                    || facet_encloses_pole(surface, [p0, p1, p2], p, on_surface_tol)
            };
            if is_bridging_facet(uv0.0, uv1.0, uv2.0, p, span) && !at_singularity() {
                // A corner ON a pole that is not an end of the surface's
                // domain (a cone's apex, with the cone unbounded either
                // way), and whose projection lands a hair off it: judged at
                // the facet's own scale. Asked only of the few facets that
                // reach here.
                let longest = e0.max(e1).max(e2);
                let corner_on_a_pole = [uv0, uv1, uv2]
                    .iter()
                    .any(|uv| u_moves_less_than(surface, *uv, p, longest * POLE_CORNER_RATIO));
                if !corner_on_a_pole {
                    e.3 += 1;
                }
            }
        }
        entry
    };
    let judged: Vec<(u32, (f64, f64, f64, usize))> = {
        use rayon::prelude::*;
        groups
            .par_iter()
            .filter_map(|(fid, tris)| judge_face(*fid, tris).map(|e| (*fid, e)))
            .collect()
    };
    let mut worst_aspect = 1.0_f64;
    let mut min_angle = 180.0_f64;
    let mut max_dev = 0.0_f64;
    let mut boundary_crossing = 0usize;
    let mut per_face: FxHashMap<u32, (f64, f64, f64, usize)> = FxHashMap::default();
    for (fid, e) in judged {
        worst_aspect = worst_aspect.max(e.0);
        min_angle = min_angle.min(e.1);
        max_dev = max_dev.max(e.2);
        boundary_crossing += e.3;
        per_face.insert(fid, e);
    }

    let mut defects: Vec<MeshFaceQualityDefect> = per_face
        .into_iter()
        .filter_map(|(fid, (asp, ang, dev, bx))| {
            let clean = bx == 0
                && dev <= MeshQuality::MAX_NORMAL_DEVIATION_DEG
                && asp <= MeshQuality::MAX_ASPECT_RATIO
                && ang >= MeshQuality::MIN_ANGLE_DEG;
            if clean {
                return None;
            }
            Some(MeshFaceQualityDefect {
                face_id: fid as u64,
                worst_aspect_ratio: asp,
                min_angle_deg: ang,
                max_normal_deviation_deg: dev,
                boundary_crossing_facets: bx,
            })
        })
        .collect();
    defects.sort_by(|a, b| {
        b.boundary_crossing_facets
            .cmp(&a.boundary_crossing_facets)
            .then(
                a.min_angle_deg
                    .partial_cmp(&b.min_angle_deg)
                    .unwrap_or(Equal),
            )
            .then(
                b.worst_aspect_ratio
                    .partial_cmp(&a.worst_aspect_ratio)
                    .unwrap_or(Equal),
            )
            .then(
                b.max_normal_deviation_deg
                    .partial_cmp(&a.max_normal_deviation_deg)
                    .unwrap_or(Equal),
            )
            .then(a.face_id.cmp(&b.face_id))
    });
    let worst_face = defects.first().cloned();

    let mut quality = MeshQuality::evaluate(
        mesh.triangles.len(),
        worst_aspect,
        min_angle,
        max_dev,
        boundary_crossing,
        worst_face,
    );
    quality.defects = defects;
    Some(quality)
}

/// Pure per-mesh tessellation-quality scoring — the heart of
/// [`tessellation_quality`], split out so it can be unit-tested against
/// hand-built meshes (a deliberately inverted-normal facet, a zero-area sliver)
/// without driving a tessellator. Reads the mesh `face_map` for per-face
/// localisation; falls back to a single face id `0` when the map is absent.
pub fn score_mesh_tessellation(
    mesh: &crate::tessellation::mesh::TriangleMesh,
) -> crate::primitives::provenance::TessellationQuality {
    use crate::primitives::provenance::{TessFaceDefect, TessellationQuality};
    let has_faces = mesh.face_map.len() == mesh.triangles.len();

    // Per-face accumulators: (triangles, degenerate, agree, comparable).
    let mut per_face: FxHashMap<u32, (usize, usize, usize, usize)> = FxHashMap::default();
    let mut degenerate_triangles = 0usize;
    let mut agree = 0usize;
    let mut comparable = 0usize;

    for (i, tri) in mesh.triangles.iter().enumerate() {
        let v0 = mesh.vertices[tri[0] as usize];
        let v1 = mesh.vertices[tri[1] as usize];
        let v2 = mesh.vertices[tri[2] as usize];
        let geo = (v1.position - v0.position).cross(&(v2.position - v0.position));
        let fid = if has_faces { mesh.face_map[i] } else { 0 };
        let entry = per_face.entry(fid).or_insert((0, 0, 0, 0));
        entry.0 += 1;
        if geo.magnitude() <= 1e-12 {
            degenerate_triangles += 1;
            entry.1 += 1;
            continue;
        }
        comparable += 1;
        entry.3 += 1;
        // Stored vertex normals = the analytic intent; winding = the geometry.
        let stored = v0.normal + v1.normal + v2.normal;
        if stored.dot(&geo) > 0.0 {
            agree += 1;
            entry.2 += 1;
        }
    }

    let normal_agreement = if comparable == 0 {
        1.0
    } else {
        agree as f64 / comparable as f64
    };
    let inconsistent_facets = comparable.saturating_sub(agree);

    // Worst defective face, chosen deterministically (HashMap order is arbitrary):
    // lowest per-face agreement, then most degenerate, then lowest face id.
    let mut defects: Vec<TessFaceDefect> = per_face
        .into_iter()
        .filter_map(|(fid, (tris, degen, fa_agree, fa_cmp))| {
            let fa = if fa_cmp == 0 {
                1.0
            } else {
                fa_agree as f64 / fa_cmp as f64
            };
            if degen == 0 && fa >= TessellationQuality::MIN_NORMAL_AGREEMENT {
                return None; // this face is clean
            }
            Some(TessFaceDefect {
                face_id: fid as u64,
                triangles: tris,
                degenerate_triangles: degen,
                normal_agreement: fa,
                // Mesh-only scorer has no surface access; analytic agreement is
                // the full `tessellation_quality` path's job.
                analytic_normal_agreement: 1.0,
                off_surface_facets: 0,
            })
        })
        .collect();
    defects.sort_by(|a, b| {
        a.normal_agreement
            .partial_cmp(&b.normal_agreement)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.degenerate_triangles.cmp(&a.degenerate_triangles))
            .then(a.face_id.cmp(&b.face_id))
    });
    let worst_face = defects.first().cloned();

    // Mesh-only verdict: analytic agreement defaults to perfect (no surface
    // access here); off-surface facets = 0.
    let mut quality = TessellationQuality::evaluate(
        mesh.triangles.len(),
        degenerate_triangles,
        normal_agreement,
        1.0,
        inconsistent_facets,
        0,
        worst_face,
    );
    quality.defects = defects;
    quality
}

/// Convenience: is `solid` a valid closed, oriented 2-manifold at the given
/// chord tolerance? Uses a `1e-6` weld epsilon.
pub fn is_manifold(model: &BRepModel, solid: SolidId, chord: f64) -> bool {
    manifold_report(model, solid, chord, 1e-6)
        .map(|r| r.is_valid_solid())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::vector3::Vector3;
    use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
    use crate::operations::transform::translate;
    use crate::primitives::topology_builder::TopologyBuilder;

    fn last_solid(model: &BRepModel) -> SolidId {
        model.solids.iter().last().map(|(id, _)| id).expect("solid")
    }

    /// A mesh whose weld could not address every vertex must NOT be certified
    /// closed, even when this analysis's own re-weld finds no boundary edge.
    ///
    /// The two halves of the test are the same tetrahedron. Without the
    /// refused vertex it certifies closed; with it, `boundary_edges` is STILL
    /// zero - the refused vertex is orphaned, it cannot open a seam - and the
    /// verdict must flip anyway, because the mesh carries vertices the weld's
    /// contract never covered and this analysis re-welds by position, which is
    /// not the weld the exported mesh has.
    #[test]
    fn a_mesh_with_refused_weld_vertices_is_not_certified_closed() {
        use crate::math::vector3::Point3;
        use crate::tessellation::{surface, MeshVertex, TriangleMesh};

        fn tetrahedron() -> TriangleMesh {
            let mut mesh = TriangleMesh::new();
            for p in [
                Point3::new(0.0, 0.0, 0.0),
                Point3::new(1.0, 0.0, 0.0),
                Point3::new(0.0, 1.0, 0.0),
                Point3::new(0.0, 0.0, 1.0),
            ] {
                mesh.add_vertex(MeshVertex {
                    position: p,
                    normal: Vector3::Z,
                    uv: None,
                });
            }
            for [i, j, k] in [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]] {
                mesh.add_triangle(i, j, k);
            }
            mesh
        }

        let mut clean = tetrahedron();
        surface::weld_mesh_watertight(&mut clean, 1e-6);
        let clean_report = manifold_report_mesh(&clean, 1e-6).expect("tetra report");
        assert_eq!(clean_report.boundary_edges, 0, "a tetrahedron is closed");
        assert_eq!(clean_report.refused_weld_vertices, 0);
        assert!(
            clean_report.closed,
            "the control must certify closed: {clean_report:?}"
        );

        let mut refused = tetrahedron();
        refused.add_vertex(MeshVertex {
            position: Point3::new(f64::NAN, 0.0, 0.0),
            normal: Vector3::Z,
            uv: None,
        });
        surface::weld_mesh_watertight(&mut refused, 1e-6);
        let report = manifold_report_mesh(&refused, 1e-6).expect("refused report");
        assert_eq!(
            report.refused_weld_vertices, 1,
            "the report must carry the tessellator's refusal count"
        );
        assert_eq!(
            report.boundary_edges, 0,
            "the connectivity itself is unchanged - the flip must come from the count"
        );
        assert!(
            !report.closed,
            "a mesh the weld could not fully address must not be certified closed: {report:?}"
        );
        assert!(
            !report.is_valid_solid(),
            "and it must not pass as a valid solid boundary"
        );
    }

    #[test]
    fn primitives_are_watertight() {
        // Box (exact), sphere and cylinder (curved, faceted) must all enclose
        // their analytic volume within the faceting tolerance.
        let mut model = BRepModel::new();
        TopologyBuilder::new(&mut model)
            .create_box_3d(2.0, 2.0, 2.0)
            .expect("box");
        let box_solid = last_solid(&model);
        assert!(
            is_watertight(&mut model, box_solid, 0.01, 1e-6),
            "box leaks"
        );

        let mut m2 = BRepModel::new();
        TopologyBuilder::new(&mut m2)
            .create_sphere_3d(Vector3::new(0.0, 0.0, 0.0), 3.0)
            .expect("sphere");
        let sphere = last_solid(&m2);
        assert!(is_watertight(&mut m2, sphere, 0.01, 0.03), "sphere leaks");

        let mut m3 = BRepModel::new();
        TopologyBuilder::new(&mut m3)
            .create_cylinder_3d(Vector3::new(0.0, 0.0, 0.0), Vector3::Z, 2.0, 5.0)
            .expect("cylinder");
        let cyl = last_solid(&m3);
        assert!(is_watertight(&mut m3, cyl, 0.01, 0.03), "cylinder leaks");
    }

    #[test]
    fn boolean_result_is_watertight() {
        // A union of two overlapping boxes must itself be a closed solid.
        let mut model = BRepModel::new();
        TopologyBuilder::new(&mut model)
            .create_box_3d(4.0, 4.0, 4.0)
            .expect("a");
        let a = last_solid(&model);
        TopologyBuilder::new(&mut model)
            .create_box_3d(4.0, 4.0, 4.0)
            .expect("b");
        let b = last_solid(&model);
        translate(&mut model, vec![b], Vector3::X, 2.0, Default::default()).expect("translate");

        let result = boolean_operation(
            &mut model,
            a,
            b,
            BooleanOp::Union,
            BooleanOptions::default(),
        )
        .expect("union");
        assert!(
            is_watertight(&mut model, result, 0.01, 1e-3),
            "boolean union result is not watertight"
        );
    }

    #[test]
    fn mesh_volume_matches_analytic_for_a_box() {
        let mut model = BRepModel::new();
        TopologyBuilder::new(&mut model)
            .create_box_3d(2.0, 3.0, 4.0)
            .expect("box");
        let solid = last_solid(&model);
        let analytic = analytic_volume(&mut model, solid).expect("analytic");
        let mesh = mesh_volume(&model, solid, 0.01).expect("mesh");
        assert!((analytic - 24.0).abs() < 1e-6, "analytic {analytic}");
        assert!((mesh - 24.0).abs() < 1e-6, "mesh {mesh}");
    }

    // ── Manifold oracle ─────────────────────────────────────────────────

    #[test]
    #[ignore = "diagnostic: print manifold reports for all primitives"]
    fn diag_primitive_manifold_reports() {
        let cases: Vec<(&str, Box<dyn Fn(&mut BRepModel)>)> = vec![
            (
                "box",
                Box::new(|m: &mut BRepModel| {
                    TopologyBuilder::new(m)
                        .create_box_3d(2.0, 2.0, 2.0)
                        .unwrap();
                }),
            ),
            (
                "sphere",
                Box::new(|m: &mut BRepModel| {
                    TopologyBuilder::new(m)
                        .create_sphere_3d(Vector3::ZERO, 3.0)
                        .unwrap();
                }),
            ),
            (
                "cylinder",
                Box::new(|m: &mut BRepModel| {
                    TopologyBuilder::new(m)
                        .create_cylinder_3d(Vector3::ZERO, Vector3::Z, 2.0, 5.0)
                        .unwrap();
                }),
            ),
            (
                "cone",
                Box::new(|m: &mut BRepModel| {
                    TopologyBuilder::new(m)
                        .create_cone_3d(Vector3::ZERO, Vector3::Z, 2.0, 0.0, 5.0)
                        .unwrap();
                }),
            ),
            (
                "cone-frustum",
                Box::new(|m: &mut BRepModel| {
                    TopologyBuilder::new(m)
                        .create_cone_3d(Vector3::ZERO, Vector3::Z, 2.0, 1.0, 5.0)
                        .unwrap();
                }),
            ),
            (
                "torus",
                Box::new(|m: &mut BRepModel| {
                    TopologyBuilder::new(m)
                        .create_torus_3d(Vector3::ZERO, Vector3::Z, 3.0, 1.0)
                        .unwrap();
                }),
            ),
        ];
        for (name, build) in cases {
            let mut m = BRepModel::new();
            build(&mut m);
            let s = last_solid(&m);
            match manifold_report(&m, s, 0.05, 1e-6) {
                Some(r) => eprintln!(
                    "{name:>14}: valid={} closed={} manifold={} oriented={} \
                     bnd={} nonman={} inconsistent={} euler={} comp={} tris={}",
                    r.is_valid_solid(),
                    r.closed,
                    r.manifold,
                    r.oriented,
                    r.boundary_edges,
                    r.nonmanifold_edges,
                    r.inconsistent_directed_edges,
                    r.euler_characteristic,
                    r.components,
                    r.triangles,
                ),
                None => eprintln!("{name:>14}: NO MESH"),
            }
        }
    }

    #[test]
    fn primitives_are_valid_manifolds() {
        // Each primitive's tessellation must be a closed, oriented 2-manifold
        // with the genus-0 Euler characteristic 2.
        let mut m = BRepModel::new();
        TopologyBuilder::new(&mut m)
            .create_box_3d(2.0, 2.0, 2.0)
            .expect("box");
        let b = last_solid(&m);
        let r = manifold_report(&m, b, 0.05, 1e-6).expect("box mesh");
        assert!(r.is_valid_solid(), "box not a valid manifold: {r:?}");
        assert_eq!(r.euler_characteristic, 2, "box euler: {r:?}");
        assert_eq!(r.components, 1, "box components: {r:?}");

        let mut m2 = BRepModel::new();
        TopologyBuilder::new(&mut m2)
            .create_sphere_3d(Vector3::ZERO, 3.0)
            .expect("sphere");
        let s = last_solid(&m2);
        let r = manifold_report(&m2, s, 0.05, 1e-6).expect("sphere mesh");
        assert!(r.is_valid_solid(), "sphere not a valid manifold: {r:?}");
        assert_eq!(r.euler_characteristic, 2, "sphere euler: {r:?}");

        let mut m3 = BRepModel::new();
        TopologyBuilder::new(&mut m3)
            .create_cylinder_3d(Vector3::ZERO, Vector3::Z, 2.0, 5.0)
            .expect("cylinder");
        let c = last_solid(&m3);
        let r = manifold_report(&m3, c, 0.05, 1e-6).expect("cyl mesh");
        assert!(r.is_valid_solid(), "cylinder not a valid manifold: {r:?}");
        assert_eq!(r.euler_characteristic, 2, "cylinder euler: {r:?}");
    }

    #[test]
    fn box_union_is_a_valid_manifold() {
        // Overlapping-box union must close into a single valid genus-0 manifold.
        let mut model = BRepModel::new();
        TopologyBuilder::new(&mut model)
            .create_box_3d(4.0, 4.0, 4.0)
            .expect("a");
        let a = last_solid(&model);
        TopologyBuilder::new(&mut model)
            .create_box_3d(4.0, 4.0, 4.0)
            .expect("b");
        let b = last_solid(&model);
        translate(&mut model, vec![b], Vector3::X, 2.0, Default::default()).expect("translate");
        let result = boolean_operation(
            &mut model,
            a,
            b,
            BooleanOp::Union,
            BooleanOptions::default(),
        )
        .expect("union");
        let r = manifold_report(&model, result, 0.05, 1e-6).expect("union mesh");
        assert!(r.is_valid_solid(), "box union not a valid manifold: {r:?}");
        assert_eq!(r.euler_characteristic, 2, "union euler: {r:?}");
    }

    /// NON-VACUOUS AFTER THE AUDIT-PERF CHANGE: coarsening the audit's ANALYTIC
    /// volume to `audit_volume` (and scaling the spherical-fan budget with
    /// `max_segments`) must NOT make the leak detector blind. A box with one face
    /// removed is a genuine open shell — a hole the size of a whole face — and the
    /// connectivity oracle (`manifold_report`, the audit's topological leak check)
    /// must still flag it: `boundary_edges > 0`, not a valid solid. This is the
    /// regression gate proving the faster audit still SEES leaks.
    ///
    /// (Note: `is_watertight` — the volume-AGREEMENT check — is by construction
    /// blind to a removed face, as its own docstring states: both the analytic and
    /// mesh sides integrate the SAME open mesh, so they agree. That is exactly why
    /// `manifold_report` exists and why the audit runs BOTH. This test pins the
    /// detector that actually catches a torn-face leak.)
    #[test]
    fn open_box_leak_is_still_detected_after_audit_coarsening() {
        let mut model = BRepModel::new();
        TopologyBuilder::new(&mut model)
            .create_box_3d(10.0, 8.0, 6.0)
            .expect("box");
        let solid = last_solid(&model);

        // Precondition: the intact box is watertight AND a valid manifold.
        assert!(
            is_watertight(&mut model, solid, 0.3, 0.06),
            "precondition: intact box must be watertight"
        );
        let intact = manifold_report(&model, solid, 0.3, 1e-6).expect("intact mesh");
        assert!(
            intact.is_valid_solid() && intact.boundary_edges == 0,
            "precondition: intact box must be a closed valid manifold: {intact:?}"
        );

        // Tear a face out → an open boundary the size of a whole face.
        let shell_id = model.solids.get(solid).expect("solid").outer_shell;
        let face_to_remove = *model
            .shells
            .get(shell_id)
            .expect("shell")
            .faces
            .first()
            .expect("box has faces");
        let removed = model
            .shells
            .get_mut(shell_id)
            .expect("shell")
            .remove_face(face_to_remove);
        assert!(removed, "face removal must succeed");

        // The connectivity oracle MUST still catch it after the perf change.
        let leaky = manifold_report(&model, solid, 0.3, 1e-6).expect("leaky mesh");
        assert!(
            leaky.boundary_edges > 0,
            "manifold_report must report boundary (open) edges for the torn box: {leaky:?}"
        );
        assert!(
            !leaky.is_valid_solid(),
            "manifold_report must reject the open box: {leaky:?}"
        );
    }

    /// `audit_volume` (the new coarse, non-caching analytic volume the audit uses)
    /// must agree with the exact analytic volume on the primitives — coarse is
    /// fine for a sanity band, but it must not be WRONG. A 2×3×4 box is exactly 24
    /// at any density; a sphere/cylinder must land within the coarse faceting
    /// band. This proves the audit's volume source is sound, not merely cheap.
    #[test]
    fn audit_volume_is_accurate_on_primitives() {
        let mut mb = BRepModel::new();
        TopologyBuilder::new(&mut mb)
            .create_box_3d(2.0, 3.0, 4.0)
            .expect("box");
        let b = last_solid(&mb);
        let vb = mb.audit_volume(b).expect("box audit volume");
        assert!((vb - 24.0).abs() < 1e-6, "box audit volume {vb} ≠ 24");

        let mut ms = BRepModel::new();
        TopologyBuilder::new(&mut ms)
            .create_sphere_3d(Vector3::ZERO, 3.0)
            .expect("sphere");
        let s = last_solid(&ms);
        let vs = ms.audit_volume(s).expect("sphere audit volume");
        let true_sphere = 4.0 / 3.0 * std::f64::consts::PI * 27.0;
        assert!(
            (vs - true_sphere).abs() / true_sphere < 0.05,
            "sphere audit volume {vs} vs {true_sphere} (>5% off — coarse audit too inaccurate)"
        );

        let mut mc = BRepModel::new();
        TopologyBuilder::new(&mut mc)
            .create_cylinder_3d(Vector3::ZERO, Vector3::Z, 2.0, 5.0)
            .expect("cyl");
        let c = last_solid(&mc);
        let vc = mc.audit_volume(c).expect("cyl audit volume");
        let true_cyl = std::f64::consts::PI * 4.0 * 5.0;
        assert!(
            (vc - true_cyl).abs() / true_cyl < 0.05,
            "cylinder audit volume {vc} vs {true_cyl} (>5% off)"
        );
    }

    /// The oracle is strict enough to FAIL on a known-broken result: the
    /// sphere-poke-through (sphere r=2.5 through a 4-box). Once mis-stitched the
    /// spherical face (tracked #53/#54); the curved-Boolean poke-matrix work
    /// (#53/#59/#60, 33/33) fixed the partition. This now asserts the intersection
    /// is a valid closed/manifold/oriented solid, so any regression of that work
    /// is caught by the fast lib-test gate (not only the heavy poke-matrix run).
    #[test]
    fn sphere_poke_through_is_manifold() {
        let mut model = BRepModel::new();
        TopologyBuilder::new(&mut model)
            .create_box_3d(4.0, 4.0, 4.0)
            .expect("box");
        let a = last_solid(&model);
        TopologyBuilder::new(&mut model)
            .create_sphere_3d(Vector3::ZERO, 2.5)
            .expect("sphere");
        let b = last_solid(&model);
        let result = boolean_operation(
            &mut model,
            a,
            b,
            BooleanOp::Intersection,
            BooleanOptions::default(),
        )
        .expect("intersection");
        let r = manifold_report(&model, result, 0.05, 1e-6).expect("mesh");
        assert!(
            r.is_valid_solid(),
            "sphere poke-through ∩ must be a valid closed/manifold/oriented solid: {r:?}"
        );
    }
}

/// The certificate's two mesh-quality checks judge every facet against the
/// TRUE surface normal at its centroid. Found by a global footpoint search per
/// facet, twice (once per check), that was 70 s of the bench vice's 100 s of
/// certification. A facet's vertices carry their (u, v): the search starts
/// there. The verdicts must not change.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod facet_footpoint_tests {
    use super::*;
    use crate::math::Point3;
    use crate::operations::nurbs_loft::{nurbs_loft, NurbsLoftOptions};
    use crate::primitives::surface::GLOBAL_FOOTPOINT_SEARCHES;
    use crate::tessellation::{tessellate_solid, TessellationParams};

    fn ring(n: usize, r: f64, z: f64) -> Vec<Point3> {
        (0..n)
            .map(|i| {
                let a = i as f64 * std::f64::consts::TAU / n as f64;
                Point3::new(r * a.cos(), r * a.sin(), z)
            })
            .collect()
    }

    fn barrel() -> (BRepModel, SolidId, crate::tessellation::TriangleMesh) {
        let mut m = BRepModel::new();
        let sections = vec![
            ring(20, 20.0, 0.0),
            ring(20, 30.0, 15.0),
            ring(20, 35.0, 30.0),
            ring(20, 30.0, 45.0),
            ring(20, 20.0, 60.0),
        ];
        let s = nurbs_loft(&mut m, sections, NurbsLoftOptions::default()).expect("barrel");
        let mesh = {
            let solid = m.solids.get(s).expect("solid");
            tessellate_solid(solid, &m, &TessellationParams::default())
        };
        (m, s, mesh)
    }

    /// The deviation every facet would get from a global search: the oracle.
    fn brute_max_deviation(model: &BRepModel, mesh: &crate::tessellation::TriangleMesh) -> f64 {
        let mut worst = 0.0_f64;
        for (i, t) in mesh.triangles.iter().enumerate() {
            let (p0, p1, p2) = (
                mesh.vertices[t[0] as usize].position,
                mesh.vertices[t[1] as usize].position,
                mesh.vertices[t[2] as usize].position,
            );
            let geo = (p1 - p0).cross(&(p2 - p0));
            if geo.magnitude() <= 1e-12 {
                continue;
            }
            let face = model.faces.get(mesh.face_map[i]).expect("face");
            let surface = model.surfaces.get(face.surface_id).expect("surface");
            let c = Point3::new(
                (p0.x + p1.x + p2.x) / 3.0,
                (p0.y + p1.y + p2.y) / 3.0,
                (p0.z + p1.z + p2.z) / 3.0,
            );
            let (u, v) = surface
                .closest_point(&c, model.tolerance)
                .expect("footpoint");
            let n = (surface.normal_at(u, v).expect("normal") * face.orientation.sign())
                .normalize()
                .expect("unit");
            let d = geo.normalize().expect("unit").dot(&n).clamp(-1.0, 1.0);
            worst = worst.max(d.acos().to_degrees());
        }
        worst
    }

    #[test]
    fn facet_checks_start_from_the_facets_own_uv() {
        let (model, _, mesh) = barrel();
        let nurbs_facets = mesh
            .face_map
            .iter()
            .filter(|&&f| {
                let face = model.faces.get(f).expect("face");
                model
                    .surfaces
                    .get(face.surface_id)
                    .expect("surface")
                    .type_name()
                    == "NurbsSurface"
            })
            .count();
        assert!(
            nurbs_facets > 1000,
            "fixture must have a real NURBS wall ({nurbs_facets})"
        );
        // One worker thread, so the thread-local counter sees every search.
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .expect("pool");
        let (tq, mq, searches) = pool.install(|| {
            GLOBAL_FOOTPOINT_SEARCHES.with(|n| n.set(0));
            let tq = tessellation_quality_of_mesh(&model, &mesh).expect("tess quality");
            let mq = mesh_quality_of_mesh(&model, &mesh).expect("mesh quality");
            (tq, mq, GLOBAL_FOOTPOINT_SEARCHES.with(|n| n.get()))
        });
        assert!(
            searches * 20 <= nurbs_facets,
            "{searches} global footpoint searches for {nurbs_facets} NURBS facets: each facet \
             must start from its own vertices' (u, v)"
        );
        // Same verdicts as the global search gives.
        let brute = brute_max_deviation(&model, &mesh);
        assert!(
            (mq.max_normal_deviation_deg - brute).abs() < 1e-6,
            "max normal deviation {} vs the global search's {brute}",
            mq.max_normal_deviation_deg
        );
        assert_eq!(
            tq.off_surface_facets, 0,
            "a clean barrel has no off-surface facets"
        );
    }
}

#[cfg(test)]
mod sub_tolerance_facet_tests {
    use super::tessellation_quality_with_normals;
    use crate::math::{Point3, Vector3};
    use crate::primitives::topology_builder::BRepModel;
    use crate::tessellation::{MeshVertex, TriangleMesh};

    fn vertex(x: f64, y: f64) -> MeshVertex {
        MeshVertex {
            position: Point3::new(x, y, 0.0),
            normal: Vector3::Z,
            uv: None,
        }
    }

    /// A 10 mm square of the plane z = 0 (normal +Z), meshed as two
    /// triangles, plus one extra triangle wound against +Z: either a sliver
    /// whose width is far below the part's tolerance or an ordinary one.
    fn mesh_with_inverted(width: f64) -> (TriangleMesh, Vec<Option<Vector3>>) {
        let mut m = TriangleMesh::new();
        let a = m.add_vertex(vertex(0.0, 0.0));
        let b = m.add_vertex(vertex(10.0, 0.0));
        let c = m.add_vertex(vertex(10.0, 10.0));
        let d = m.add_vertex(vertex(0.0, 10.0));
        m.add_triangle(a, b, c);
        m.add_triangle(a, c, d);
        // Along the bottom edge, wound clockwise seen from +Z.
        let p = m.add_vertex(vertex(2.0, 0.0));
        let q = m.add_vertex(vertex(5.0, width));
        let r = m.add_vertex(vertex(8.0, 0.0));
        m.add_triangle(p, q, r);
        let normals = vec![Some(Vector3::Z); 3];
        (m, normals)
    }

    /// A facet thinner than the part's tolerance has no meaningful
    /// direction: its winding is decided by noise in its vertices (two edges
    /// meeting a few hundredths of a micron apart, CADGenBench part 146's
    /// tori). It is reported, not judged as turned against the surface.
    #[test]
    fn a_sub_tolerance_sliver_is_reported_not_judged() {
        let (mesh, normals) = mesh_with_inverted(1e-9);
        let q =
            tessellation_quality_with_normals(&BRepModel::new(), &mesh, &normals).expect("quality");
        assert_eq!(q.off_surface_facets, 0, "the sliver is not judged: {q:?}");
        assert_eq!(q.sub_tolerance_facets, 1, "but it is reported: {q:?}");
        assert!(q.clean, "{q:?}");
    }

    /// An ordinary facet wound against the surface is still a defect.
    #[test]
    fn an_inverted_facet_of_real_width_still_fails() {
        let (mesh, normals) = mesh_with_inverted(1.0);
        let q =
            tessellation_quality_with_normals(&BRepModel::new(), &mesh, &normals).expect("quality");
        assert_eq!(q.off_surface_facets, 1, "{q:?}");
        assert!(!q.clean, "{q:?}");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod footpoint_choice_tests {
    //! A facet is judged against the surface normal at the FOOTPOINT of its
    //! centroid: the surface point nearest it. CADGenBench part 241's NURBS
    //! blends fold back on themselves in a strip 0.01 mm wide along one edge
    //! (`du x dv` changes sign 0.0002 in from `v = 0`), so the normal in that
    //! strip is turned over. The local footpoint search from a facet's own
    //! parameters landed 1e-5 mm from the centroid of a facet lying on the
    //! surface, but a hair short of the 1e-6 orthogonality test, so the
    //! global search ran -- and settled on the folded edge row, 0.002 mm
    //! away, 100 times farther. Its turned-over normal was taken, and 42
    //! facets lying on their surface were counted as off it.
    use super::{facet_true_normals, tessellation_quality_with_normals};
    use crate::math::{MathResult, Matrix4, Point3, Tolerance, Vector3};
    use crate::primitives::face::{Face, FaceOrientation};
    use crate::primitives::surface::{
        OffsetSurface, Plane, Surface, SurfaceIntersectionResult, SurfacePoint, SurfaceType,
    };
    use crate::primitives::topology_builder::BRepModel;
    use crate::tessellation::{MeshVertex, TriangleMesh};

    /// Width of the folded strip along `v = 0`.
    const HEM: f64 = 1e-3;

    /// How far short of the footpoint the local search stops (mm): near, but
    /// the miss lies along the surface, not normal to it.
    const SHORT: f64 = 1e-5;

    /// The plane z = 0, `(u, v) -> (u, v, 0)`, folded back along its `v = 0`
    /// edge: below `v = HEM` its normal is turned over. Its footpoint
    /// searches behave as part 241's did: the local one stops `SHORT` past
    /// the footpoint along `v`, the global one lands on the edge row `v = 0`.
    #[derive(Debug)]
    struct Hemmed {
        plane: Plane,
    }

    impl Surface for Hemmed {
        fn surface_type(&self) -> SurfaceType {
            self.plane.surface_type()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn clone_box(&self) -> Box<dyn Surface> {
            Box::new(Hemmed {
                plane: self.plane.clone(),
            })
        }
        fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
            let mut sp = self.plane.evaluate_full(u, v)?;
            sp.normal = self.normal_at(u, v)?;
            Ok(sp)
        }
        fn point_at(&self, u: f64, v: f64) -> MathResult<Point3> {
            self.plane.point_at(u, v)
        }
        fn normal_at(&self, _u: f64, v: f64) -> MathResult<Vector3> {
            Ok(if v < HEM { -Vector3::Z } else { Vector3::Z })
        }
        fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
            ((0.0, 10.0), (0.0, 10.0))
        }
        fn is_closed_u(&self) -> bool {
            false
        }
        fn is_closed_v(&self) -> bool {
            false
        }
        fn transform(&self, matrix: &Matrix4) -> Box<dyn Surface> {
            self.plane.transform(matrix)
        }
        fn type_name(&self) -> &'static str {
            "NurbsSurface"
        }
        fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, f64)> {
            Ok((point.x, 0.0))
        }
        fn closest_point_near(
            &self,
            point: &Point3,
            _seed: (f64, f64),
            _tolerance: Tolerance,
        ) -> MathResult<(f64, f64)> {
            Ok((point.x, point.y + SHORT))
        }
        fn offset_exact(&self, distance: f64, tolerance: Tolerance) -> MathResult<OffsetSurface> {
            self.plane.offset_exact(distance, tolerance)
        }
        fn intersect(
            &self,
            other: &dyn Surface,
            tolerance: Tolerance,
        ) -> Vec<SurfaceIntersectionResult> {
            self.plane.intersect(other, tolerance)
        }
    }

    /// One facet on the hemmed plane, clear of the hem, with these corners
    /// (in the plane, so `(x, y)` is also its `(u, v)`), as a mesher emits it:
    /// each vertex carries its parameters.
    fn one_facet(corners: [(f64, f64); 3]) -> (BRepModel, TriangleMesh) {
        let mut model = BRepModel::new();
        let surface = model.surfaces.add(Box::new(Hemmed {
            plane: Plane::xy(0.0),
        }));
        let face = model
            .faces
            .add(Face::new(0, surface, 0, FaceOrientation::Forward));
        let mut mesh = TriangleMesh::new();
        let ids: Vec<u32> = corners
            .iter()
            .map(|&(x, y)| {
                mesh.add_vertex(MeshVertex {
                    position: Point3::new(x, y, 0.0),
                    normal: Vector3::Z,
                    uv: Some((x, y)),
                })
            })
            .collect();
        mesh.add_triangle(ids[0], ids[1], ids[2]);
        mesh.face_map.push(face);
        (model, mesh)
    }

    /// A facet lying on the surface, wound with its normal, 0.3 mm and more
    /// from the hem: the local footpoint is 1e-5 mm off, the global one
    /// 0.6 mm off on the hem. It is judged at the nearer, and agrees.
    #[test]
    fn a_facet_is_judged_at_the_nearer_footpoint() {
        let (model, mesh) = one_facet([(0.0, 0.3), (1.0, 0.3), (0.5, 1.2)]);
        let q =
            tessellation_quality_with_normals(&model, &mesh, &facet_true_normals(&model, &mesh))
                .expect("quality");
        assert_eq!(q.off_surface_facets, 0, "{q:?}");
        assert!(q.clean, "{q:?}");
    }

    /// The same facet wound against the surface is turned over at its
    /// nearest footpoint too: still a defect.
    #[test]
    fn a_facet_turned_against_its_nearest_footpoint_still_fails() {
        let (model, mesh) = one_facet([(0.0, 0.3), (0.5, 1.2), (1.0, 0.3)]);
        let q =
            tessellation_quality_with_normals(&model, &mesh, &facet_true_normals(&model, &mesh))
                .expect("quality");
        assert_eq!(q.off_surface_facets, 1, "{q:?}");
        assert!(!q.clean, "{q:?}");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod mesh_quality_cost_tests {
    use super::*;
    use crate::math::{MathResult, Matrix4, Point3, Tolerance, Vector3};
    use crate::primitives::surface::{
        OffsetSurface, Surface, SurfaceIntersectionResult, SurfacePoint, SurfaceType,
    };
    use crate::primitives::topology_builder::TopologyBuilder;
    use crate::tessellation::{tessellate_solid, TessellationParams};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// A surface that counts its footpoint projections and otherwise is the
    /// surface it wraps.
    #[derive(Debug)]
    struct Counting {
        inner: Box<dyn Surface>,
        projections: Arc<AtomicUsize>,
    }

    impl Surface for Counting {
        fn surface_type(&self) -> SurfaceType {
            self.inner.surface_type()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn clone_box(&self) -> Box<dyn Surface> {
            Box::new(Counting {
                inner: self.inner.clone_box(),
                projections: Arc::clone(&self.projections),
            })
        }
        fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
            self.inner.evaluate_full(u, v)
        }
        fn point_at(&self, u: f64, v: f64) -> MathResult<Point3> {
            self.inner.point_at(u, v)
        }
        fn normal_at(&self, u: f64, v: f64) -> MathResult<Vector3> {
            self.inner.normal_at(u, v)
        }
        fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
            self.inner.parameter_bounds()
        }
        fn is_closed_u(&self) -> bool {
            self.inner.is_closed_u()
        }
        fn is_closed_v(&self) -> bool {
            self.inner.is_closed_v()
        }
        fn is_periodic_u(&self) -> bool {
            self.inner.is_periodic_u()
        }
        fn is_periodic_v(&self) -> bool {
            self.inner.is_periodic_v()
        }
        fn period_u(&self) -> Option<f64> {
            self.inner.period_u()
        }
        fn period_v(&self) -> Option<f64> {
            self.inner.period_v()
        }
        fn transform(&self, matrix: &Matrix4) -> Box<dyn Surface> {
            self.inner.transform(matrix)
        }
        fn type_name(&self) -> &'static str {
            self.inner.type_name()
        }
        fn closest_point(&self, point: &Point3, tolerance: Tolerance) -> MathResult<(f64, f64)> {
            self.projections.fetch_add(1, Ordering::Relaxed);
            self.inner.closest_point(point, tolerance)
        }
        fn closest_point_near(
            &self,
            point: &Point3,
            seed: (f64, f64),
            tolerance: Tolerance,
        ) -> MathResult<(f64, f64)> {
            self.projections.fetch_add(1, Ordering::Relaxed);
            self.inner.closest_point_near(point, seed, tolerance)
        }
        fn offset_exact(&self, distance: f64, tolerance: Tolerance) -> MathResult<OffsetSurface> {
            self.inner.offset_exact(distance, tolerance)
        }
        fn intersect(
            &self,
            other: &dyn Surface,
            tolerance: Tolerance,
        ) -> Vec<SurfaceIntersectionResult> {
            self.inner.intersect(other, tolerance)
        }
    }

    /// The mesh-quality pass projects facet corners onto the surface only to
    /// test whether a facet bridges a CLOSED (periodic) face; on a face that
    /// does not close on itself there is nothing to bridge. It projected all
    /// three corners of every facet anyway -- most of its 9.2 s on
    /// CADGenBench part 208. A box has no periodic face: no projections.
    #[test]
    fn mesh_quality_projects_nothing_on_faces_that_do_not_close() {
        let mut model = BRepModel::new();
        let solid = TopologyBuilder::new(&mut model)
            .create_box_3d(20.0, 30.0, 10.0)
            .expect("box");
        let solid = match solid {
            crate::primitives::topology_builder::GeometryId::Solid(s) => s,
            other => panic!("a box is a solid: {other:?}"),
        };
        let projections = Arc::new(AtomicUsize::new(0));
        let ids: Vec<_> = model.surfaces.iter().map(|(id, _)| id).collect();
        for id in ids {
            let inner = model.surfaces.get(id).expect("surface").clone_box();
            model.surfaces.replace(
                id,
                Box::new(Counting {
                    inner,
                    projections: Arc::clone(&projections),
                }),
            );
        }
        let mesh = {
            let s = model.solids.get(solid).expect("solid");
            tessellate_solid(s, &model, &TessellationParams::default())
        };
        assert!(mesh.triangles.len() >= 12, "the box meshes");
        let normals = facet_true_normals(&model, &mesh);
        projections.store(0, Ordering::Relaxed);
        let quality = mesh_quality_with_normals(&model, &mesh, &normals).expect("quality");
        assert!(quality.clean, "a box's mesh is clean: {quality:?}");
        let used = projections.load(Ordering::Relaxed);
        assert_eq!(
            used,
            0,
            "{used} projections for {} facets on faces that do not close",
            mesh.triangles.len()
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod manifold_report_sort_tests {
    use super::*;
    use crate::math::{Point3, Vector3};
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    // The hash-map implementation `manifold_report_mesh` replaced, kept
    // verbatim as the oracle: the sort-based pairing must report exactly
    // what it did.
    fn reference(mesh: &TriangleMesh, weld_eps: f64) -> Option<ManifoldReport> {
        if mesh.triangles.is_empty() {
            return None;
        }

        // Weld vertices by quantised position.
        let mut weld_map: FxHashMap<(i64, i64, i64), u32> = FxHashMap::default();
        let mut welded_index: Vec<u32> = Vec::with_capacity(mesh.vertices.len());
        for v in &mesh.vertices {
            let key = weld_key(&v.position, weld_eps);
            let next = weld_map.len() as u32;
            let id = *weld_map.entry(key).or_insert(next);
            welded_index.push(id);
        }
        let welded_vertices = weld_map.len();

        // Directed-edge multiset over welded indices; skip degenerate triangles.
        let mut directed: FxHashMap<(u32, u32), u32> = FxHashMap::default();
        let mut degenerate_triangles = 0usize;
        let mut live_triangles = 0usize;
        // Union-find over welded vertices for component counting.
        let mut parent: Vec<u32> = (0..welded_vertices as u32).collect();
        fn find(parent: &mut Vec<u32>, mut x: u32) -> u32 {
            while parent[x as usize] != x {
                parent[x as usize] = parent[parent[x as usize] as usize];
                x = parent[x as usize];
            }
            x
        }
        let union = |parent: &mut Vec<u32>, a: u32, b: u32| {
            let ra = find(parent, a);
            let rb = find(parent, b);
            if ra != rb {
                parent[ra as usize] = rb;
            }
        };

        // The face of each directed edge's triangles (first and last seen), so a
        // defect can be put on the face it is on without a second pass.
        let mut edge_face: FxHashMap<(u32, u32), (u32, u32)> = FxHashMap::default();
        let has_faces = mesh.face_map.len() == mesh.triangles.len();
        for (ti, tri) in mesh.triangles.iter().enumerate() {
            let a = welded_index[tri[0] as usize];
            let b = welded_index[tri[1] as usize];
            let c = welded_index[tri[2] as usize];
            if a == b || b == c || c == a {
                degenerate_triangles += 1;
                continue;
            }
            live_triangles += 1;
            for &(u, v) in &[(a, b), (b, c), (c, a)] {
                *directed.entry((u, v)).or_insert(0) += 1;
                union(&mut parent, u, v);
                if has_faces {
                    let f = mesh.face_map[ti];
                    edge_face
                        .entry((u, v))
                        .and_modify(|e| e.1 = f)
                        .or_insert((f, f));
                }
            }
        }

        // Aggregate undirected edges from the directed multiset.
        let mut undirected: FxHashMap<(u32, u32), u32> = FxHashMap::default();
        let mut inconsistent_directed_edges = 0usize;
        for (&(u, v), &count) in &directed {
            if count > 1 {
                inconsistent_directed_edges += 1;
            }
            let key = if u < v { (u, v) } else { (v, u) };
            *undirected.entry(key).or_insert(0) += count;
        }

        let mut boundary_edges = 0usize;
        let mut nonmanifold_edges = 0usize;
        let mut open_by_face: FxHashMap<u32, usize> = FxHashMap::default();
        let mut fan_by_face: FxHashMap<u32, usize> = FxHashMap::default();
        let mut flip_by_face: FxHashMap<u32, usize> = FxHashMap::default();
        // The faces on either directed side of the undirected edge (u, v).
        let faces_of = |u: u32, v: u32| -> Vec<u32> {
            let mut out = Vec::new();
            for k in [(u, v), (v, u)] {
                if let Some(&(f0, f1)) = edge_face.get(&k) {
                    out.push(f0);
                    if f1 != f0 {
                        out.push(f1);
                    }
                }
            }
            out.sort_unstable();
            out.dedup();
            out
        };
        for (&(u, v), &incident) in &undirected {
            if incident == 1 {
                boundary_edges += 1;
                for f in faces_of(u, v) {
                    *open_by_face.entry(f).or_insert(0) += 1;
                }
            } else if incident > 2 {
                nonmanifold_edges += 1;
                for f in faces_of(u, v) {
                    *fan_by_face.entry(f).or_insert(0) += 1;
                }
            }
        }
        for (&(u, v), &count) in &directed {
            if count > 1 {
                if let Some(&(f0, f1)) = edge_face.get(&(u, v)) {
                    *flip_by_face.entry(f0).or_insert(0) += 1;
                    if f1 != f0 {
                        *flip_by_face.entry(f1).or_insert(0) += 1;
                    }
                }
            }
        }
        let sorted = |m: FxHashMap<u32, usize>| {
            let mut v: Vec<(u32, usize)> = m.into_iter().collect();
            v.sort_unstable();
            v
        };

        // Components over vertices actually referenced by a live triangle.
        let mut roots = FxHashSet::default();
        for (&(u, v), _) in &directed {
            roots.insert(find(&mut parent, u));
            roots.insert(find(&mut parent, v));
        }
        let components = roots.len().max(1);

        let v_count = {
            let mut used = FxHashSet::default();
            for (&(u, v), _) in &directed {
                used.insert(u);
                used.insert(v);
            }
            used.len() as i64
        };
        let e_count = undirected.len() as i64;
        let f_count = live_triangles as i64;
        let euler_characteristic = v_count - e_count + f_count;

        // The tessellator's own weld reports what it could not address. This
        // analysis cannot rediscover that from the arrays - its `weld_key` lattice
        // re-merges exactly the pairs the weld declined to - so the count is read
        // from the mesh and gates the closure verdict.
        let refused_weld_vertices = mesh.weld_refusals.total();

        Some(ManifoldReport {
            triangles: mesh.triangles.len(),
            degenerate_triangles,
            welded_vertices,
            undirected_edges: undirected.len(),
            boundary_edges,
            nonmanifold_edges,
            inconsistent_directed_edges,
            components,
            euler_characteristic,
            boundary_edges_by_face: sorted(open_by_face),
            nonmanifold_edges_by_face: sorted(fan_by_face),
            inconsistent_edges_by_face: sorted(flip_by_face),
            refused_weld_vertices,
            closed: boundary_edges == 0 && refused_weld_vertices == 0,
            manifold: nonmanifold_edges == 0,
            oriented: inconsistent_directed_edges == 0,
            // Per-component tallies post-date the hash-map implementation;
            // `same` compares everything else, and
            // `component_tallies_sum_to_the_mesh_counts` pins these.
            component_tallies: Vec::new(),
            triangle_component: Vec::new(),
        })
    }

    fn same(mesh: &TriangleMesh, label: &str) {
        let got = format!(
            "{:?}",
            manifold_report_mesh(mesh, 1e-6).map(|mut r| {
                r.component_tallies.clear();
                r.triangle_component.clear();
                r
            })
        );
        let want = format!("{:?}", reference(mesh, 1e-6));
        assert_eq!(
            got, want,
            "{label}: sort-based report differs from the reference"
        );
    }

    fn solid_mesh(build: impl FnOnce(&mut TopologyBuilder) -> GeometryId) -> TriangleMesh {
        let mut model = BRepModel::new();
        let solid = match build(&mut TopologyBuilder::new(&mut model)) {
            GeometryId::Solid(s) => s,
            other => panic!("a solid: {other:?}"),
        };
        let s = model.solids.get(solid).expect("solid");
        tessellate_solid(s, &model, &TessellationParams::default())
    }

    /// The sort-based pairing reports exactly what the hash-map pairing did:
    /// on closed solids, and on meshes broken open, fanned, flipped and
    /// stripped of their face map.
    #[test]
    fn sort_based_pairing_reports_what_the_hash_maps_did() {
        let boxed = solid_mesh(|b| b.create_box_3d(20.0, 30.0, 10.0).expect("box"));
        let cylinder = solid_mesh(|b| {
            b.create_cylinder_3d(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 7.0, 12.0)
                .expect("cylinder")
        });
        for (label, mesh) in [("box", &boxed), ("cylinder", &cylinder)] {
            same(mesh, label);

            let mut open = mesh.clone();
            open.triangles.remove(3);
            open.face_map.remove(3);
            same(&open, &format!("{label} with a facet removed"));

            let mut fanned = mesh.clone();
            let (t, f) = (fanned.triangles[2], fanned.face_map[2]);
            fanned.triangles.push(t);
            fanned.face_map.push(f);
            same(&fanned, &format!("{label} with a facet doubled"));

            let mut flipped = mesh.clone();
            flipped.triangles[5].swap(1, 2);
            same(&flipped, &format!("{label} with a facet flipped"));

            let mut faceless = flipped.clone();
            faceless.face_map.clear();
            same(&faceless, &format!("{label} without a face map"));

            let mut collapsed = mesh.clone();
            let t = collapsed.triangles[0];
            collapsed.triangles[1] = [t[0], t[0], t[1]];
            same(&collapsed, &format!("{label} with a degenerate facet"));
        }
        // Two disjoint solids in one mesh: two components.
        let mut two = boxed.clone();
        let offset = two.vertices.len() as u32;
        for v in &boxed.vertices {
            let mut w = *v;
            w.position = w.position + Vector3::new(100.0, 0.0, 0.0);
            two.vertices.push(w);
        }
        for (t, f) in boxed.triangles.iter().zip(&boxed.face_map) {
            two.triangles
                .push([t[0] + offset, t[1] + offset, t[2] + offset]);
            two.face_map.push(*f + 1000);
        }
        same(&two, "two boxes");
    }

    /// Each component's own V, E, F: two disjoint boxes are two genus-0
    /// surfaces (χ = 2 each), the per-component counts sum to the mesh-wide
    /// ones, and every live triangle names its component.
    #[test]
    fn component_tallies_sum_to_the_mesh_counts() {
        let boxed = solid_mesh(|b| b.create_box_3d(20.0, 30.0, 10.0).expect("box"));
        let mut two = boxed.clone();
        let offset = two.vertices.len() as u32;
        for v in &boxed.vertices {
            let mut w = *v;
            w.position = w.position + Vector3::new(100.0, 0.0, 0.0);
            two.vertices.push(w);
        }
        for (t, f) in boxed.triangles.iter().zip(&boxed.face_map) {
            two.triangles
                .push([t[0] + offset, t[1] + offset, t[2] + offset]);
            two.face_map.push(*f + 1000);
        }
        let r = manifold_report_mesh(&two, 1e-6).expect("report");
        assert_eq!(r.component_tallies.len(), 2);
        for t in &r.component_tallies {
            assert_eq!(t.euler_characteristic(), 2, "{t:?}");
            assert_eq!((t.boundary_edges, t.nonmanifold_edges), (0, 0));
        }
        let sum = |f: fn(&MeshComponentTally) -> usize| -> usize {
            r.component_tallies.iter().map(f).sum()
        };
        assert_eq!(sum(|t| t.edges), r.undirected_edges);
        assert_eq!(sum(|t| t.triangles), r.triangles - r.degenerate_triangles);
        assert_eq!(r.triangle_component.len(), two.triangles.len());
        let half = boxed.triangles.len();
        assert!(r.triangle_component[..half]
            .iter()
            .all(|&c| c == r.triangle_component[0]));
        assert!(r.triangle_component[half..]
            .iter()
            .all(|&c| c == r.triangle_component[half] && c != r.triangle_component[0]));
    }
}

#[cfg(test)]
mod pole_enclosing_facet_tests {
    //! A face that contains a sphere's pole in its interior is meshed with
    //! a facet covering the pole, its corners on three sides of it. Their
    //! `u` necessarily spread over more than half the period.
    use super::mesh_quality_of_mesh;
    use crate::math::{Point3, Vector3};
    use crate::primitives::face::{Face, FaceOrientation};
    use crate::primitives::surface::{Sphere, Surface};
    use crate::primitives::topology_builder::BRepModel;
    use crate::tessellation::{MeshVertex, TriangleMesh};

    const RADIUS: f64 = 2.0;

    /// A radius-2 sphere face and one facet on it whose corners are the
    /// surface points at the three `(u, v)` given. The face is given no
    /// loop (loop id 0 names nothing in this model): the check under test,
    /// `mesh_quality_of_mesh`, reads a face's surface and the mesh's facets
    /// and never its loops, and a sphere face round a pole has no natural
    /// single outline to give it.
    fn one_facet(corners: [(f64, f64); 3]) -> (BRepModel, TriangleMesh) {
        let mut model = BRepModel::new();
        let sphere = Sphere::new(Point3::new(0.0, 0.0, 0.0), RADIUS).expect("sphere");
        let positions: Vec<Point3> = corners
            .iter()
            .map(|&(u, v)| sphere.point_at(u, v).expect("point"))
            .collect();
        let surface = model.surfaces.add(Box::new(sphere));
        let face = model
            .faces
            .add(Face::new(0, surface, 0, FaceOrientation::Forward));
        let mut mesh = TriangleMesh::new();
        let ids: Vec<u32> = positions
            .iter()
            .map(|&position| {
                mesh.add_vertex(MeshVertex {
                    position,
                    normal: Vector3::Z,
                    uv: None,
                })
            })
            .collect();
        mesh.add_triangle(ids[0], ids[1], ids[2]);
        mesh.face_map.push(face);
        (model, mesh)
    }

    /// The v of the sphere's pole at the end of its domain, and a v a
    /// little way (0.02 rad, 0.04 mm) from it.
    fn pole_and_near() -> (f64, f64) {
        let sphere = Sphere::new(Point3::new(0.0, 0.0, 0.0), RADIUS).expect("sphere");
        let (_, (v_lo, v_hi)) = sphere.parameter_bounds();
        (v_hi, v_hi - 0.02 * (v_hi - v_lo).signum())
    }

    /// Three corners round the pole, 0.04 mm from it: a facet 0.07 mm across
    /// lying on the sphere. It bridges nothing.
    #[test]
    fn a_facet_round_a_pole_is_not_a_bridge() {
        let (_, near) = pole_and_near();
        let third = std::f64::consts::TAU / 3.0;
        let (model, mesh) =
            one_facet([(0.3, near), (0.3 + third, near), (0.3 + 2.0 * third, near)]);
        let q = mesh_quality_of_mesh(&model, &mesh).expect("quality");
        assert_eq!(q.boundary_crossing_facets, 0, "{q:?}");
    }

    /// Two facets that share an edge running over the pole, each corner of it
    /// 0.04 mm away, their far corners twice that: a roof whose ridge the pole
    /// stands over. Neither bridges anything; wide, both do.
    #[test]
    fn facets_that_meet_under_a_pole_are_not_bridges() {
        let (pole, near) = pole_and_near();
        let quarter = 0.25 * std::f64::consts::TAU;
        for (reach, bridges) in [(1.0, 0), (30.0, 2)] {
            let (at, far) = (
                pole + (near - pole) * reach,
                pole + (near - pole) * 2.0 * reach,
            );
            let ridge = [(0.3, at), (0.3 + 2.0 * quarter, at)];
            let (model, mut mesh) = one_facet([ridge[0], ridge[1], (0.3 + 3.0 * quarter, far)]);
            let (_, other) = one_facet([ridge[1], ridge[0], (0.3 + quarter, far)]);
            mesh.vertices.extend(other.vertices);
            mesh.triangles.push([3, 4, 5]);
            mesh.face_map.push(mesh.face_map[0]);
            let q = mesh_quality_of_mesh(&model, &mesh).expect("quality");
            assert_eq!(q.boundary_crossing_facets, bridges, "{reach}: {q:?}");
        }
    }

    /// The same three directions at the equator: a facet through the middle
    /// of the ball, two radii from either pole. Still a bridge.
    #[test]
    fn a_facet_through_the_ball_is_still_a_bridge() {
        let (pole, near) = pole_and_near();
        let equator = pole - (pole - near) * 25.0 * std::f64::consts::PI;
        let third = std::f64::consts::TAU / 3.0;
        let (model, mesh) = one_facet([
            (0.3, equator),
            (0.3 + third, equator),
            (0.3 + 2.0 * third, equator),
        ]);
        let q = mesh_quality_of_mesh(&model, &mesh).expect("quality");
        assert_eq!(q.boundary_crossing_facets, 1, "{q:?}");
    }

    /// Round the pole but far from it (1 rad down the sphere): the facet's
    /// plane passes 0.9 mm under the pole, through the ball. Still a bridge.
    #[test]
    fn a_wide_facet_under_a_pole_is_still_a_bridge() {
        let (pole, near) = pole_and_near();
        let far = pole - (pole - near) * 50.0;
        let third = std::f64::consts::TAU / 3.0;
        let (model, mesh) = one_facet([(0.3, far), (0.3 + third, far), (0.3 + 2.0 * third, far)]);
        let q = mesh_quality_of_mesh(&model, &mesh).expect("quality");
        assert_eq!(q.boundary_crossing_facets, 1, "{q:?}");
    }
}

#[cfg(test)]
mod apex_corner_facet_tests {
    //! A facet with a corner at a cone's apex has an arbitrary `u` there, so
    //! it can read as spanning half the period without bridging anything.
    //! The rule ([`super::POLE_CORNER_RATIO`]): the corner is on the pole
    //! when half a period of `u` moves it by less than 1e-6 of the facet's
    //! longest edge. The tests bracket that bound from both sides, in
    //! literal numbers rather than through the constant, so that changing
    //! the constant fails them.
    use super::mesh_quality_of_mesh;
    use crate::math::{Point3, Vector3};
    use crate::primitives::curve::{Circle, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation};
    use crate::primitives::face::{Face, FaceOrientation};
    use crate::primitives::r#loop::{Loop, LoopType};
    use crate::primitives::surface::{Cone, Surface};
    use crate::primitives::topology_builder::BRepModel;
    use crate::tessellation::{MeshVertex, TriangleMesh};

    /// The v of the fan's rim: where the two corners off the apex sit.
    const RIM_V: f64 = 1.0;

    fn cone() -> Cone {
        Cone::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 1.03).expect("cone")
    }

    /// A 59-degree cone face from its apex (at the origin) up to the rim
    /// circle at `RIM_V`, which is the face's outer loop -- one closed edge
    /// -- and the facets whose corners are its surface points at the
    /// `(u, v)` given.
    fn facets(all: &[[(f64, f64); 3]]) -> (BRepModel, TriangleMesh) {
        let mut model = BRepModel::new();
        let cone = cone();
        let mut mesh = TriangleMesh::new();
        let mut triangles = Vec::new();
        for corners in all {
            let ids: Vec<u32> = corners
                .iter()
                .map(|&(u, v)| {
                    mesh.add_vertex(MeshVertex {
                        position: cone.point_at(u, v).expect("point"),
                        normal: Vector3::Z,
                        uv: None,
                    })
                })
                .collect();
            triangles.push([ids[0], ids[1], ids[2]]);
        }
        // The outer loop: the rim circle, closed on one vertex.
        let on_rim = cone.point_at(0.0, RIM_V).expect("rim point");
        let rim_radius = on_rim.x.hypot(on_rim.y);
        let rim = Circle::new_starting_at(
            Point3::new(0.0, 0.0, on_rim.z),
            Vector3::Z,
            rim_radius,
            on_rim,
        )
        .expect("rim circle");
        let rim_curve = model.curves.add(Box::new(rim));
        let rim_vertex = model.vertices.add(on_rim.x, on_rim.y, on_rim.z);
        let rim_edge = model.edges.add(Edge::new(
            0,
            rim_vertex,
            rim_vertex,
            rim_curve,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        ));
        let mut outer = Loop::new(0, LoopType::Outer);
        outer.add_edge(rim_edge, true);
        let outer = model.loops.add(outer);
        let surface = model.surfaces.add(Box::new(cone));
        let face = model
            .faces
            .add(Face::new(0, surface, outer, FaceOrientation::Forward));
        for t in triangles {
            mesh.add_triangle(t[0], t[1], t[2]);
            mesh.face_map.push(face);
        }
        (model, mesh)
    }

    /// The fan round a drill point's apex: each facet has one corner at
    /// `apex_v` up the cone (on the apex, or as near as a projection leaves
    /// it) and two on the rim circle. The face goes all the way round, and
    /// the corner on the apex is given an angle far from the other two, so
    /// each facet reads as spanning half the period.
    fn apex_fan(apex_v: f64) -> Vec<[(f64, f64); 3]> {
        let quarter = std::f64::consts::FRAC_PI_2;
        (0..4)
            .map(|k| {
                let a = quarter * k as f64 + 0.2;
                [
                    (a + 2.0 * quarter, apex_v),
                    (a, RIM_V),
                    (a + quarter, RIM_V),
                ]
            })
            .collect()
    }

    /// The `apex_v` at which half a period of `u` moves the apex corner by
    /// `ratio` times the fan facets' longest edge -- both measured on the
    /// fixture itself, not assumed.
    fn apex_v_moving_by(ratio: f64) -> f64 {
        let cone = cone();
        let at = |(u, v): (f64, f64)| cone.point_at(u, v).expect("point");
        // The fan's facets are one facet turned by quarter turns: one size.
        let [a, b, c] = apex_fan(0.0)[0].map(at);
        let longest = (b - a)
            .magnitude()
            .max((c - b).magnitude())
            .max((a - c).magnitude());
        // Half a period of u at height v moves a point by a distance
        // proportional to v (twice the cone's radius there).
        let half_period_step_per_v = (at((std::f64::consts::PI, 1.0)) - at((0.0, 1.0))).magnitude();
        ratio * longest / half_period_step_per_v
    }

    fn bridges(apex_v: f64) -> usize {
        let (model, mesh) = facets(&apex_fan(apex_v));
        mesh_quality_of_mesh(&model, &mesh)
            .expect("quality")
            .boundary_crossing_facets
    }

    /// A corner a few nanometres up the cone, as a projection leaves it.
    #[test]
    fn a_facet_with_a_corner_on_the_apex_is_not_a_bridge() {
        assert_eq!(bridges(1e-8), 0);
    }

    /// The same corners a hundredth of the rim's height up the cone: those
    /// facets cut across the cone below the apex. Still bridges.
    #[test]
    fn a_facet_with_a_corner_near_the_axis_is_still_a_bridge() {
        assert!(bridges(1e-2) > 0);
    }

    /// Just inside the bound: the corner moves by 0.5e-6 of the facet's
    /// longest edge. On the pole. (Fails if the bound is tightened, e.g. to
    /// 1e-8.)
    #[test]
    fn a_corner_moving_half_the_bound_is_on_the_pole() {
        assert_eq!(bridges(apex_v_moving_by(0.5e-6)), 0);
    }

    /// Just outside it: the corner moves by 2e-6 of the facet's longest
    /// edge. Not on the pole: every facet of the fan is a bridge. (Fails if
    /// the bound is loosened, e.g. to 1e-3.)
    #[test]
    fn a_corner_moving_twice_the_bound_is_not_on_the_pole() {
        assert_eq!(bridges(apex_v_moving_by(2e-6)), 4);
    }
}

#[cfg(test)]
mod corner_projection_tests {
    use super::*;
    use crate::math::{Point3, Vector3};
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

    /// Every corner of every facet, asked for in mesh order as the two checks
    /// ask: the kept answer is the one a projection made there and then gives,
    /// to the bit.
    #[test]
    fn a_kept_projection_is_the_projection() {
        let mut model = BRepModel::new();
        let mut b = TopologyBuilder::new(&mut model);
        let solids: Vec<_> = [
            b.create_sphere_3d(Point3::new(3.0, -2.0, 1.0), 6.0),
            b.create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 4.0, 12.0),
            b.create_torus_3d(Point3::ORIGIN, Vector3::Z, 10.0, 3.0),
        ]
        .into_iter()
        .map(|g| match g {
            Ok(GeometryId::Solid(id)) => id,
            other => panic!("no solid: {other:?}"),
        })
        .collect();
        let mut asked = 0usize;
        for id in solids {
            let solid = model.solids.get(id).expect("solid");
            let mesh = crate::tessellation::tessellate_solid(
                &solid,
                &model,
                &TessellationParams::default(),
            );
            let mut kept: FxHashMap<u32, CornerProjections> = FxHashMap::default();
            let mut last: FxHashMap<u32, Option<(f64, f64)>> = FxHashMap::default();
            for (tri, &fid) in mesh.triangles.iter().zip(&mesh.face_map) {
                let face = model.faces.get(fid).expect("face");
                let surface = model.surfaces.get(face.surface_id).expect("surface");
                let last = last.entry(fid).or_default();
                for &vi in tri {
                    let v = mesh.vertices[vi as usize];
                    let direct = project_uv(surface, v.position, v.uv.or(*last));
                    let got = kept.entry(fid).or_default().project(surface, vi, &v, *last);
                    assert_eq!(
                        got.map(|(a, b)| (a.to_bits(), b.to_bits())),
                        direct.map(|(a, b)| (a.to_bits(), b.to_bits())),
                        "solid {id} face {fid} vertex {vi}"
                    );
                    *last = direct.or(*last);
                    asked += 1;
                }
            }
        }
        assert!(asked > 10_000, "only {asked} corners");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod thin_shell_direction_tests {
    //! A shell that holds less than its mesh stands off its faces, on a
    //! surface with no exact measure.
    use super::*;
    use crate::math::{MathResult, Matrix4, Point3, Tolerance, Vector3};
    use crate::primitives::surface::{
        OffsetSurface, Surface, SurfaceIntersectionResult, SurfacePoint, SurfaceType,
    };
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    /// The surface it wraps, of a kind the exact measure does not know.
    #[derive(Debug)]
    struct Unmeasured {
        inner: Box<dyn Surface>,
    }

    impl Surface for Unmeasured {
        fn surface_type(&self) -> SurfaceType {
            self.inner.surface_type()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn clone_box(&self) -> Box<dyn Surface> {
            Box::new(Unmeasured {
                inner: self.inner.clone_box(),
            })
        }
        fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
            self.inner.evaluate_full(u, v)
        }
        fn point_at(&self, u: f64, v: f64) -> MathResult<Point3> {
            self.inner.point_at(u, v)
        }
        fn normal_at(&self, u: f64, v: f64) -> MathResult<Vector3> {
            self.inner.normal_at(u, v)
        }
        fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
            self.inner.parameter_bounds()
        }
        fn is_closed_u(&self) -> bool {
            self.inner.is_closed_u()
        }
        fn is_closed_v(&self) -> bool {
            self.inner.is_closed_v()
        }
        fn is_periodic_u(&self) -> bool {
            self.inner.is_periodic_u()
        }
        fn is_periodic_v(&self) -> bool {
            self.inner.is_periodic_v()
        }
        fn period_u(&self) -> Option<f64> {
            self.inner.period_u()
        }
        fn period_v(&self) -> Option<f64> {
            self.inner.period_v()
        }
        fn transform(&self, matrix: &Matrix4) -> Box<dyn Surface> {
            self.inner.transform(matrix)
        }
        fn type_name(&self) -> &'static str {
            self.inner.type_name()
        }
        fn closest_point(&self, point: &Point3, tolerance: Tolerance) -> MathResult<(f64, f64)> {
            self.inner.closest_point(point, tolerance)
        }
        fn closest_point_near(
            &self,
            point: &Point3,
            seed: (f64, f64),
            tolerance: Tolerance,
        ) -> MathResult<(f64, f64)> {
            self.inner.closest_point_near(point, seed, tolerance)
        }
        fn offset_exact(&self, distance: f64, tolerance: Tolerance) -> MathResult<OffsetSurface> {
            self.inner.offset_exact(distance, tolerance)
        }
        fn intersect(
            &self,
            other: &dyn Surface,
            tolerance: Tolerance,
        ) -> Vec<SurfaceIntersectionResult> {
            self.inner.intersect(other, tolerance)
        }
    }

    /// A ball of radius `r`, on its own surface or on one not measured.
    fn ball(r: f64, measured: bool) -> (BRepModel, SolidId) {
        let mut m = BRepModel::new();
        let id = match TopologyBuilder::new(&mut m).create_sphere_3d(Point3::ORIGIN, r) {
            Ok(GeometryId::Solid(s)) => s,
            other => panic!("a ball: {other:?}"),
        };
        if !measured {
            let ids: Vec<_> = m.surfaces.iter().map(|(i, _)| i).collect();
            for i in ids {
                let inner = m.surfaces.get(i).expect("surface").clone_box();
                m.surfaces.replace(i, Box::new(Unmeasured { inner }));
            }
        }
        (m, id)
    }

    /// The ball's mesh with every facet turned over: the sign a mesh coarser
    /// than its shell may give.
    fn turned_mesh(m: &BRepModel, id: SolidId) -> TriangleMesh {
        let solid = m.solids.get(id).expect("solid");
        let mut mesh = tessellate_solid(solid, m, &TessellationParams::default());
        assert!(mesh.triangles.len() > 3);
        for t in &mut mesh.triangles {
            t.swap(1, 2);
        }
        mesh
    }

    /// Within the first mesh's error and with no exact measure, the finer
    /// mesh tells; beyond it, the first mesh's own sign stands.
    #[test]
    fn a_finer_mesh_tells_what_the_first_cannot() {
        let (m, id) = ball(0.2, false);
        let mesh = turned_mesh(&m, id);
        assert_eq!(misoriented_shells(&m, id, &mesh, 0.1), vec![]);
        let wrong = misoriented_shells(&m, id, &mesh, 0.001);
        assert_eq!(wrong.len(), 1, "{wrong:?}");
        assert!(
            wrong[0].verified && wrong[0].signed_volume < 0.0,
            "{wrong:?}"
        );
    }

    /// Where no measure tells the shell's volume from nothing it is not
    /// passed, and is said not to be verified; the same ball on a surface
    /// with an exact measure is.
    #[test]
    fn a_shell_no_measure_can_tell_is_not_verified() {
        let r = 2e-3;
        let (mut m, id) = ball(r, false);
        let solid = m.solids.get(id).expect("solid");
        let mesh = tessellate_solid(solid, &m, &TessellationParams::default());
        let wrong = misoriented_shells(&m, id, &mesh, 0.1);
        assert_eq!(wrong.len(), 1, "{wrong:?}");
        assert!(!wrong[0].verified, "{wrong:?}");
        let cert = m.certify_solid(id);
        assert!(!cert.shells_outward && !cert.is_sound());
        let said = cert.errors.iter().any(|e| e.contains("not verified"));
        assert!(said, "{:?}", cert.errors);

        let (m, id) = ball(r, true);
        assert_eq!(
            misoriented_shells(&m, id, &turned_mesh(&m, id), 0.1),
            vec![]
        );
    }
}

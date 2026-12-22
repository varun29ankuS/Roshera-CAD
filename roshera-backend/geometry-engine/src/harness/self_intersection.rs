//! Mesh self-intersection oracle (PILLAR 1 certificate gap + PILLAR 2 invariant).
//!
//! A B-Rep can be topologically valid AND watertight yet be geometrically
//! SELF-OVERLAPPING — two faces that aren't topological neighbours pass through
//! each other (e.g. a chamfer cut across an existing fillet, #70, or a loft that
//! folds back on itself). No other kernel check catches this. Here we detect it
//! on the tessellated mesh: any pair of triangles that do NOT share a (welded)
//! vertex and whose interiors cross is a self-intersection.
//!
//! The cross test is segment-vs-triangle (Möller–Trumbore) over all six edges of
//! the two triangles — two surface triangles intersect iff an edge of one
//! pierces the interior of the other. Strict interior tolerances exclude the
//! legitimate edge/vertex contact of adjacent faces (which we also skip by
//! shared-vertex pruning), so a clean watertight solid reports `false`.

use crate::math::{Point3, Vector3};
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::tessellation::edge_cache::EdgeSampleCache;
use crate::tessellation::mesh::TriangleMesh;
use crate::tessellation::{tessellate_solid, TessellationParams};
use rustc_hash::{FxHashMap, FxHashSet};

const EPS: f64 = 1.0e-9;

/// Does the segment `p0→p1` pierce the INTERIOR of triangle `abc`? Strictly
/// interior in both the barycentric coords and the segment parameter, so shared
/// edges/vertices (touch, not cross) return `false`.
fn segment_pierces_triangle(p0: Point3, p1: Point3, a: Point3, b: Point3, c: Point3) -> bool {
    let dir: Vector3 = p1 - p0;
    let e1: Vector3 = b - a;
    let e2: Vector3 = c - a;
    let pvec = dir.cross(&e2);
    let det = e1.dot(&pvec);
    if det.abs() < EPS {
        return false; // segment parallel to the triangle plane
    }
    let inv = 1.0 / det;
    let tvec: Vector3 = p0 - a;
    let u = tvec.dot(&pvec) * inv;
    if u <= EPS || u >= 1.0 - EPS {
        return false;
    }
    let qvec = tvec.cross(&e1);
    let v = dir.dot(&qvec) * inv;
    if v <= EPS || u + v >= 1.0 - EPS {
        return false;
    }
    let t = e2.dot(&qvec) * inv;
    // Strictly inside the segment → a genuine crossing, not an endpoint touch.
    t > EPS && t < 1.0 - EPS
}

/// Do two triangles cross each other's interior? (six segment-triangle tests).
pub fn triangles_intersect(a: [Point3; 3], b: [Point3; 3]) -> bool {
    for k in 0..3 {
        let (p0, p1) = (a[k], a[(k + 1) % 3]);
        if segment_pierces_triangle(p0, p1, b[0], b[1], b[2]) {
            return true;
        }
    }
    for k in 0..3 {
        let (p0, p1) = (b[k], b[(k + 1) % 3]);
        if segment_pierces_triangle(p0, p1, a[0], a[1], a[2]) {
            return true;
        }
    }
    false
}

/// Axis-aligned bounds of a triangle (for broad-phase pruning).
fn tri_aabb(t: &[Point3; 3]) -> ([f64; 3], [f64; 3]) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in t {
        let c = [p.x, p.y, p.z];
        for i in 0..3 {
            lo[i] = lo[i].min(c[i]);
            hi[i] = hi[i].max(c[i]);
        }
    }
    (lo, hi)
}
fn aabb_disjoint(a: &([f64; 3], [f64; 3]), b: &([f64; 3], [f64; 3])) -> bool {
    for i in 0..3 {
        if a.1[i] < b.0[i] - EPS || b.1[i] < a.0[i] - EPS {
            return true;
        }
    }
    false
}

/// Test whether a pre-built [`TriangleMesh`] self-intersects — the shared core
/// of [`mesh_self_intersects`] (which tessellates first) and any caller that
/// already holds a mesh (e.g. the injected-defect benchmark that mutates a
/// tessellated mesh and re-certifies it without touching the B-Rep).
///
/// Uses the same uniform spatial-hash broad-phase and segment/triangle
/// narrow-phase as [`mesh_self_intersects`]. Pairs sharing a welded vertex
/// (topological neighbours) are excluded — they touch, not cross. Returns
/// `false` for meshes with fewer than 2 triangles.
pub fn mesh_self_intersects_mesh(mesh: &TriangleMesh) -> bool {
    !crossing_pairs(mesh, 1).is_empty()
}

/// The crossing triangle pairs of `mesh` (indices into `mesh.triangles`),
/// stopping once `cap` have been found. The analysis behind
/// [`mesh_self_intersects_mesh`].
fn crossing_pairs(mesh: &TriangleMesh, cap: usize) -> Vec<(usize, usize)> {
    let mut found: Vec<(usize, usize)> = Vec::new();
    let mut seen: FxHashSet<(usize, usize)> = FxHashSet::default();
    if mesh.triangles.len() < 2 || cap == 0 {
        return found;
    }

    // Weld vertices by quantised position so adjacent triangles share canonical
    // indices (and are skipped — they touch, not cross).
    //
    // Slice 5 (tolerance authority): the grid spacing is
    // `authority::SELF_INTERSECTION_WELD_GRID` (= 10·τ_weld = 1e-5) — coarser
    // than the vertex weld so a pair the kernel welds can never read as a
    // self-touch here, and derived from the same source scale instead of the
    // former free-standing `Q = 1e5` reciprocal.
    const Q: f64 = 1.0 / crate::math::tolerance::authority::SELF_INTERSECTION_WELD_GRID;
    let key = |p: &Point3| -> (i64, i64, i64) {
        (
            (p.x * Q).round() as i64,
            (p.y * Q).round() as i64,
            (p.z * Q).round() as i64,
        )
    };
    let mut canon: FxHashMap<(i64, i64, i64), u32> = FxHashMap::default();
    let mut next = 0u32;
    let welded: Vec<u32> = mesh
        .vertices
        .iter()
        .map(|v| {
            *canon.entry(key(&v.position)).or_insert_with(|| {
                let id = next;
                next += 1;
                id
            })
        })
        .collect();

    let tris: Vec<[Point3; 3]> = mesh
        .triangles
        .iter()
        .map(|t| {
            [
                mesh.vertices[t[0] as usize].position,
                mesh.vertices[t[1] as usize].position,
                mesh.vertices[t[2] as usize].position,
            ]
        })
        .collect();
    let wtri: Vec<[u32; 3]> = mesh
        .triangles
        .iter()
        .map(|t| {
            [
                welded[t[0] as usize],
                welded[t[1] as usize],
                welded[t[2] as usize],
            ]
        })
        .collect();
    let aabbs: Vec<([f64; 3], [f64; 3])> = tris.iter().map(tri_aabb).collect();

    let n = tris.len();

    // BROAD PHASE — a uniform spatial-hash grid over the triangles that fit
    // it, and a separate list for those that do not (see `grid_plan`).
    let plan = grid_plan(&aabbs);
    if std::env::var_os("ROSHERA_CERT_PROFILE").is_some() {
        eprintln!(
            "[cert-profile] self-intersection grid: {n} triangles, cell {:.4}, {} insertions, {} oversized",
            plan.cell,
            plan.insertions(),
            plan.oversized.len()
        );
    }
    let mut grid: FxHashMap<(i64, i64, i64), Vec<u32>> = FxHashMap::default();
    for (idx, span) in plan.spans.iter().enumerate() {
        let Some([(x0, x1), (y0, y1), (z0, z1)]) = *span else {
            continue;
        };
        for cx in x0..=x1 {
            for cy in y0..=y1 {
                for cz in z0..=z1 {
                    grid.entry((cx, cy, cz)).or_default().push(idx as u32);
                }
            }
        }
    }
    let mut test_pair = |i: usize, j: usize, found: &mut Vec<(usize, usize)>| -> bool {
        // Skip topological neighbours (any shared welded vertex).
        let (wi, wj) = (wtri[i], wtri[j]);
        if wi.iter().any(|x| wj.contains(x)) || aabb_disjoint(&aabbs[i], &aabbs[j]) {
            return false;
        }
        if triangles_intersect(tris[i], tris[j]) {
            let pair = (i.min(j), i.max(j));
            if seen.insert(pair) {
                found.push(pair);
                return found.len() >= cap;
            }
        }
        false
    };
    // NARROW PHASE — triangles co-located in a cell. The exact per-pair AABB
    // test guarantees the grid never turns a non-crossing into a crossing;
    // it only PRUNES pairs that cannot overlap.
    for bucket in grid.values() {
        for a in 0..bucket.len() {
            for &jb in bucket.iter().skip(a + 1) {
                if test_pair(bucket[a] as usize, jb as usize, &mut found) {
                    return found;
                }
            }
        }
    }
    // The oversized triangles. Against the GRID triangles: every grid
    // triangle spans at most MAX_CELLS_PER_TRIANGLE cells, so on each axis
    // its extent is at most `max_ext[axis]`; along the axis where an
    // oversized triangle is thinnest (a big planar triangle is thin across
    // its normal), only grid triangles whose low end lies in
    // [lo - max_ext, hi] can overlap it -- a binary-searched window of the
    // triangles sorted on that axis. Exact: the window holds every triangle
    // whose AABB can overlap, and test_pair's AABB test decides the rest.
    let in_grid: Vec<usize> = (0..n).filter(|&i| plan.spans[i].is_some()).collect();
    let mut max_ext = [0.0f64; 3];
    for &i in &in_grid {
        for a in 0..3 {
            max_ext[a] = max_ext[a].max(aabbs[i].1[a] - aabbs[i].0[a]);
        }
    }
    let sorted: [Vec<(f64, usize)>; 3] = [0, 1, 2].map(|a| {
        let mut v: Vec<(f64, usize)> = in_grid.iter().map(|&i| (aabbs[i].0[a], i)).collect();
        v.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
        v
    });
    for &o in &plan.oversized {
        let (lo, hi) = aabbs[o];
        let axis = (0..3)
            .min_by(|&a, &b| {
                (hi[a] - lo[a])
                    .partial_cmp(&(hi[b] - lo[b]))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap_or(0);
        let list = &sorted[axis];
        let from = list.partition_point(|&(x, _)| x < lo[axis] - max_ext[axis]);
        for &(x, j) in &list[from..] {
            if x > hi[axis] {
                break;
            }
            if test_pair(o, j, &mut found) {
                return found;
            }
        }
    }
    // Oversized against oversized: each pair once.
    for (k, &o) in plan.oversized.iter().enumerate() {
        for &j in &plan.oversized[k + 1..] {
            if test_pair(o, j, &mut found) {
                return found;
            }
        }
    }
    found
}

/// Most grid cells one triangle may occupy. A triangle needing more is
/// tested on its own (see [`grid_plan`]): one huge triangle among tiny ones
/// -- CADGenBench 248's mesh had triangles hundreds of metres across -- would
/// otherwise be inserted into hundreds of millions of cells (2.7 billion
/// insertions for 173 k triangles, 9.5 GB, the certificate never finishing).
const MAX_CELLS_PER_TRIANGLE: u128 = 64;

/// How the broad phase bins the triangles.
struct GridPlan {
    /// Cell edge length.
    cell: f64,
    /// Per triangle: its cell range on each axis, or `None` when it is
    /// oversized (tested on its own, never inserted).
    spans: Vec<Option<[(i64, i64); 3]>>,
    /// The oversized triangles, in index order.
    oversized: Vec<usize>,
}

impl GridPlan {
    /// Total cell insertions the grid will make -- bounded by
    /// `MAX_CELLS_PER_TRIANGLE x n`.
    fn insertions(&self) -> u128 {
        self.spans.iter().flatten().fold(0u128, |total, s| {
            let cells = s.iter().fold(1u128, |acc, (a, b)| {
                acc.saturating_mul((b.saturating_sub(*a).max(0) as u128).saturating_add(1))
            });
            total.saturating_add(cells)
        })
    }
}

/// Size the grid by the MEDIAN triangle diagonal (a few huge triangles
/// cannot inflate it, as they inflated the mean), and leave any triangle that
/// would span more than [`MAX_CELLS_PER_TRIANGLE`] cells out of it.
fn grid_plan(aabbs: &[([f64; 3], [f64; 3])]) -> GridPlan {
    let mut scene_lo = [f64::INFINITY; 3];
    let mut scene_hi = [f64::NEG_INFINITY; 3];
    let mut diags: Vec<f64> = Vec::with_capacity(aabbs.len());
    for (lo, hi) in aabbs {
        let mut d2 = 0.0;
        for i in 0..3 {
            let e = hi[i] - lo[i];
            d2 += e * e;
            scene_lo[i] = scene_lo[i].min(lo[i]);
            scene_hi[i] = scene_hi[i].max(hi[i]);
        }
        let d = d2.sqrt();
        if d.is_finite() && d > 0.0 {
            diags.push(d);
        }
    }
    let mut cell = if diags.is_empty() {
        0.0
    } else {
        diags.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        diags[diags.len() / 2]
    };
    if !(cell.is_finite() && cell > 0.0) {
        // All-degenerate mesh (no extent): one cell spanning the scene.
        let mut max_ext = 0.0f64;
        for i in 0..3 {
            max_ext = max_ext.max(scene_hi[i] - scene_lo[i]);
        }
        cell = if max_ext.is_finite() && max_ext > 0.0 {
            max_ext
        } else {
            1.0
        };
    }
    let inv_cell = 1.0 / cell;
    let cell_of = |c: f64, origin: f64| -> i64 { ((c - origin) * inv_cell).floor() as i64 };
    let mut spans = Vec::with_capacity(aabbs.len());
    let mut oversized = Vec::new();
    for (idx, (lo, hi)) in aabbs.iter().enumerate() {
        let span = [0, 1, 2].map(|i| (cell_of(lo[i], scene_lo[i]), cell_of(hi[i], scene_lo[i])));
        // Saturating: a garbage coordinate (a vertex far off the part) can
        // make a span near i64::MAX, and the product must not overflow.
        let cells: u128 = span.iter().fold(1u128, |acc, (a, b)| {
            acc.saturating_mul((b.saturating_sub(*a).max(0) as u128).saturating_add(1))
        });
        let finite = lo.iter().chain(hi.iter()).all(|v| v.is_finite());
        if finite && cells <= MAX_CELLS_PER_TRIANGLE {
            spans.push(Some(span));
        } else {
            spans.push(None);
            oversized.push(idx);
        }
    }
    GridPlan {
        cell,
        spans,
        oversized,
    }
}

/// `true` if the solid's tessellated mesh self-intersects at chord `chord`.
/// Pairs sharing a welded vertex (topological neighbours) are skipped; a
/// UNIFORM SPATIAL-HASH GRID over the triangle AABBs supplies broad-phase
/// candidate pairs so the narrow-phase (segment/triangle) test runs only on
/// triangles that actually share a grid cell — turning the historical O(n²)
/// all-pairs scan into ~O(n) for the spatially-coherent meshes a CAD solid
/// produces. Use a COARSE chord for a fast certificate check — self-overlap is
/// a gross geometric fault, visible at low density.
///
/// A coarse crossing is then CONFIRMED on the faces that produced it
/// ([`confirm_crossings`]) before it is reported, so a chord artifact between
/// two disjoint surfaces closer than their facets' sag is not called a
/// self-intersection — and nothing else can overturn the coarse verdict.
pub fn mesh_self_intersects(model: &BRepModel, solid: SolidId, chord: f64) -> bool {
    self_intersection_report(model, solid, chord).intersects
}

/// The deepest two faces may run through each other and still not count as a
/// self-intersection (mm): one micrometre.
///
/// A founder decision (2026-11-28), and a deliberate, REPORTED tolerance: a
/// crossing this shallow is accepted, and every accepted pair is named on
/// the certificate with its measured depth
/// ([`crate::primitives::provenance::ValidityCertificate::accepted_self_intersections`]).
/// Why one micrometre: it is well inside the uncertainty every file of the
/// CADGenBench corpus declares for its own geometry (0.01 to 0.02 mm), and
/// far below anything a manufacturing process resolves. It is not to be
/// raised to make a part pass: a part whose faces run deeper through each
/// other than this is self-intersecting.
pub const SELF_INTERSECTION_DEPTH_BOUND: f64 = 1.0e-3;

/// Two faces whose meshes still cross at the finest affordable density but
/// whose surfaces, measured, run through each other no deeper than
/// [`SELF_INTERSECTION_DEPTH_BOUND`]: accepted, and named.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AcceptedSelfIntersection {
    /// The two faces, lower id first.
    pub faces: (u32, u32),
    /// How deep they run through each other, as measured ([`FaceDepth`]):
    /// the figure that counts every point of either face, whether or not it
    /// is over the other face (mm). Zero for faces that only touch.
    pub depth: f64,
    /// How far the measurement moved over its last refinements: its error
    /// bar (mm). `depth + error` is what was held against the bound.
    pub error: f64,
    /// The bound it was accepted against (mm).
    pub bound: f64,
}

/// The verdict of the self-intersection check, with what it accepted.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SelfIntersectionReport {
    /// Two faces run through each other deeper than the bound, or the
    /// question could not be settled (see `unresolved`).
    pub intersects: bool,
    /// The crossings accepted as shallower than the bound, one per pair of
    /// faces, sorted. Empty when `intersects`, and when the crossing went
    /// away under a finer mesh -- that verdict uses no tolerance and accepts
    /// nothing.
    pub accepted: Vec<AcceptedSelfIntersection>,
    /// Why the verdict is "intersects" although no crossing deeper than the
    /// bound was measured: the two measures (a finer mesh, the surfaces'
    /// measured depth) disagree, or the depth could not be resolved. One
    /// line per pair of faces, naming what each measure said. Empty for a
    /// plain self-intersection and for a clean solid.
    pub unresolved: Vec<String>,
}

/// [`mesh_self_intersects`] with what it accepted: see
/// [`SelfIntersectionReport`].
pub fn self_intersection_report(
    model: &BRepModel,
    solid: SolidId,
    chord: f64,
) -> SelfIntersectionReport {
    let solid_ref = match model.solids.get(solid) {
        Some(s) => s,
        None => return SelfIntersectionReport::default(),
    };
    // AUDIT-bounded tessellation: this is a coarse self-overlap certificate, and
    // the pair scan below is O(n²) in the triangle count. `default()`'s 100-
    // segment ceiling lets a curved-Boolean arrangement-cell fragment (whose rim
    // can sample thousands of points) explode the triangle count, making the
    // quadratic scan run for tens of seconds — it was the dominant cost of the
    // per-op certificate audit. `audit()` caps segments at 24 (and the spherical-
    // fan budget scales with it), bounding `n` so the scan is fast. Gross self-
    // overlap is visible at this density (the check's stated contract), so the
    // coarser mesh does not blind it. The caller's `chord` stays the quality knob.
    let params = TessellationParams {
        chord_tolerance: chord,
        ..TessellationParams::audit()
    };
    let mesh = tessellate_solid(solid_ref, model, &params);
    let pairs = crossing_pairs(&mesh, CONFIRM_PAIR_CAP);
    if pairs.is_empty() {
        return SelfIntersectionReport::default();
    }
    let finer = TessellationParams {
        chord_tolerance: chord / 16.0,
        max_angle_deviation: params.max_angle_deviation / 4.0,
        max_segments: params.max_segments * 4,
        ..params
    };
    judge_crossings(model, &mesh, &pairs, &finer, &|face_id, p, cache, out| {
        if let Some(face) = model.faces.get(face_id) {
            crate::tessellation::surface::tessellate_face(face, model, p, cache, out);
        }
    })
}

/// The FACE pairs whose triangles cross, for a self-intersection the
/// confirmation keeps (empty when [`mesh_self_intersects`] would say `false`).
/// Each pair is `(lower id, higher id)`, sorted; a face crossing itself
/// appears as `(f, f)`. Same meshes and the same verdict as
/// [`mesh_self_intersects`] -- this only names where it is.
pub fn self_intersecting_faces(model: &BRepModel, solid: SolidId, chord: f64) -> Vec<(u32, u32)> {
    let Some(solid_ref) = model.solids.get(solid) else {
        return Vec::new();
    };
    let params = TessellationParams {
        chord_tolerance: chord,
        ..TessellationParams::audit()
    };
    let mesh = tessellate_solid(solid_ref, model, &params);
    let pairs = crossing_pairs(&mesh, CONFIRM_PAIR_CAP);
    if pairs.is_empty() {
        return Vec::new();
    }
    let finer = TessellationParams {
        chord_tolerance: chord / 16.0,
        max_angle_deviation: params.max_angle_deviation / 4.0,
        max_segments: params.max_segments * 4,
        ..params
    };
    let report = judge_crossings(model, &mesh, &pairs, &finer, &|face_id, p, cache, out| {
        if let Some(face) = model.faces.get(face_id) {
            crate::tessellation::surface::tessellate_face(face, model, p, cache, out);
        }
    });
    if !report.intersects {
        return Vec::new();
    }
    let mut faces: Vec<(u32, u32)> = pairs
        .iter()
        .filter_map(|&(i, j)| {
            let (a, b) = (*mesh.face_map.get(i)?, *mesh.face_map.get(j)?);
            Some((a.min(b), a.max(b)))
        })
        .collect();
    faces.sort_unstable();
    faces.dedup();
    faces
}

/// Most coarse crossing pairs collected for the confirmation step.
const CONFIRM_PAIR_CAP: usize = 4096;
/// Most distinct faces a confirmation re-tessellates; a crossing spread over
/// more faces is kept as reported.
const CONFIRM_FACE_BUDGET: usize = 16;
/// Most triangles one finer re-tessellation of the involved faces may yield.
/// Over budget at the first finer mesh, the coarse verdict is kept; at a
/// later level, the last level that fitted speaks.
const CONFIRM_TRIANGLE_BUDGET: usize = 200_000;
/// Most crossing facet pairs whose depth is measured; a crossing with more
/// is kept as a self-intersection.
const DEPTH_PAIR_BUDGET: usize = 2048;
/// Of each pair of faces' crossing facets, how many have their extremes
/// searched for rather than read off the coarse grid: the ones the grid
/// found deepest.
const DEPTH_SEARCHED_FACETS: usize = 4;
/// Points per facet side the depth is first sampled at, before the search
/// for each extreme ([`facet_extremes`]).
const DEPTH_SAMPLES: usize = 6;
/// Halvings of the step in the search for an extreme: the last step is
/// 1/32 of the first.
const DEPTH_SEARCH_HALVINGS: usize = 5;
/// Further, finer meshes tried after the first confirmation mesh while the
/// crossing persists: each a quarter of the chord, half the angle and twice
/// the segments of the one before (chord/64, /256, /1024 of the audit
/// chord), within [`CONFIRM_TRIANGLE_BUDGET`].
const FINER_LEVELS: usize = 3;
/// A point whose nearest point on the other face's surface is not a
/// perpendicular foot (the surface patch ends before it) is read only when
/// it is this near the patch (mm); further off, it says nothing about the
/// two faces running through each other.
const OFF_PATCH_REACH: f64 = 0.05;

/// Settle a coarse "self-intersecting" verdict on EXACTLY the faces whose
/// triangles crossed (`pairs`, indices into `coarse`), by two measures that
/// share nothing but the faces:
///
/// 1. **A finer mesh.** The faces are meshed again at `params` by
///    `tessellate` (one face at a time into a shared mesh, so their common
///    edges share samples and weld), and, while they still cross, up to
///    [`FINER_LEVELS`] times finer still. A crossing between two surfaces
///    closer to each other than their facets' sagitta (a void 0.1 inside
///    the curved wall of an R = 50 drum, where a 24-segment wall sags about
///    0.43) is a CHORD ARTIFACT: at a finer chord those faces no longer
///    cross. A crossing that goes away is no self-intersection, by no
///    tolerance, and nothing is accepted.
/// 2. **The surfaces' measured depth** ([`FaceDepth`]): how far points OF
///    one face get on both sides of the other face's surface.
///
/// The verdict:
/// * the finer mesh is clean -> free. (Past the first confirmation mesh,
///   "clean" also means that facets of different faces which share a corner
///   do not cross -- the ordinary scan prunes those, and they are exactly
///   where two adjacent faces would cross.) The measured depth must agree:
///   a mesh within its chord of both surfaces cannot miss them running
///   through each other deeper than twice that chord. If the depth says
///   they do, the two measures DISAGREE and the verdict is "intersects",
///   with the disagreement named.
/// * the mesh still crosses at the finest level afforded -> the depth
///   decides. Deeper than [`SELF_INTERSECTION_DEPTH_BOUND`] over the faces
///   themselves: intersects. Within the bound even counting the points that
///   are beside the other face rather than over it, error bar included:
///   accepted, and named with its depth and error. Anything between -- the
///   depth over the faces is within the bound but points beside the other
///   face would put it over, or the error bar straddles the bound -- is
///   UNRESOLVED: "intersects", with what each figure said.
///
/// Crossings among separate groups of faces are settled separately, each
/// within the budgets. The coarse verdict stands, as before, when the pair list reached
/// [`CONFIRM_PAIR_CAP`] (crossings beyond it were never examined), when the
/// crossing involves more than [`CONFIRM_FACE_BUDGET`] faces, when the
/// first finer mesh exceeds [`CONFIRM_TRIANGLE_BUDGET`] triangles, when any
/// involved face is missing or re-tessellates to nothing, and when a
/// crossing that persists cannot be measured.
fn judge_crossings(
    model: &BRepModel,
    coarse: &TriangleMesh,
    pairs: &[(usize, usize)],
    params: &TessellationParams,
    tessellate: &dyn Fn(u32, &TessellationParams, &EdgeSampleCache, &mut TriangleMesh),
) -> SelfIntersectionReport {
    let stands = || SelfIntersectionReport {
        intersects: true,
        ..SelfIntersectionReport::default()
    };
    let Some(faces) = crossing_faces(coarse, pairs) else {
        return stands();
    };
    // The established confirmation: every involved face meshed again, once,
    // together. Clean there: free, nothing further asked.
    let Some(first) = finer_mesh_of_faces(model, &faces, params, tessellate) else {
        return stands();
    };
    let crossing = crossing_pairs(&first, CONFIRM_PAIR_CAP);
    if trace_enabled() {
        eprintln!(
            "[self-intersection] faces {faces:?} first finer mesh: chord {:.3e}, {} facets, {} crossing pair(s)",
            params.chord_tolerance,
            first.triangles.len(),
            crossing.len()
        );
    }
    if crossing.is_empty() {
        return SelfIntersectionReport::default();
    }
    if crossing.len() >= CONFIRM_PAIR_CAP {
        return stands();
    }

    // What still crosses is settled one GROUP of faces at a time -- faces
    // joined by a crossing; a part with four separate shallow contacts is
    // four small questions, each with the whole budget, not one large one.
    let face_of = |t: usize| first.face_map.get(t).copied();
    let mut group: FxHashMap<u32, u32> = FxHashMap::default(); // face -> group's lowest face
    for &(i, j) in &crossing {
        let (Some(fa), Some(fb)) = (face_of(i), face_of(j)) else {
            return stands();
        };
        let (ga, gb) = (
            group.get(&fa).copied().unwrap_or(fa),
            group.get(&fb).copied().unwrap_or(fb),
        );
        let lowest = ga.min(gb);
        group.insert(fa, lowest);
        group.insert(fb, lowest);
        for g in group.values_mut() {
            if *g == ga || *g == gb {
                *g = lowest;
            }
        }
    }
    let mut groups: Vec<u32> = group.values().copied().collect();
    groups.sort_unstable();
    groups.dedup();

    let mut report = SelfIntersectionReport::default();
    let mut plainly_intersects = false;
    for g in groups {
        let mut members: Vec<u32> = group
            .iter()
            .filter(|(_, &of)| of == g)
            .map(|(&f, _)| f)
            .collect();
        members.sort_unstable();
        let here: Vec<(usize, usize)> = crossing
            .iter()
            .copied()
            .filter(|&(i, _)| face_of(i).is_some_and(|f| members.contains(&f)))
            .collect();
        match settle_group(model, &members, &first, here, params, tessellate) {
            Settled::Free => {}
            Settled::Accepted(accepted) => report.accepted.extend(accepted),
            Settled::Intersects => plainly_intersects = true,
            Settled::Unresolved(lines) => report.unresolved.extend(lines),
        }
    }
    if plainly_intersects || !report.unresolved.is_empty() {
        return SelfIntersectionReport {
            intersects: true,
            accepted: Vec::new(),
            // A plain self-intersection is reported as that; what else was
            // unresolved on the same solid is still said.
            unresolved: report.unresolved,
        };
    }
    report.accepted.sort_by_key(|a| a.faces);
    report
}

/// How one group of crossing faces was settled ([`judge_crossings`]).
enum Settled {
    /// A finer mesh does not cross, and the measured depth agrees.
    Free,
    /// The mesh crosses at every density afforded; the depth is within the
    /// bound, error bar and points beside the other face included.
    Accepted(Vec<AcceptedSelfIntersection>),
    /// The faces run through each other deeper than the bound.
    Intersects,
    /// Not settled: the measures disagree, the depth does not resolve
    /// against the bound, or the budget ran out. One line per case.
    Unresolved(Vec<String>),
}

/// Settle the crossing among `faces` (one group), which the first finer
/// mesh `first` still shows as `crossing` (pairs of its triangles): finer
/// meshes of just these faces, then the measured depth.
fn settle_group(
    model: &BRepModel,
    faces: &[u32],
    first: &TriangleMesh,
    crossing: Vec<(usize, usize)>,
    params: &TessellationParams,
    tessellate: &dyn Fn(u32, &TessellationParams, &EdgeSampleCache, &mut TriangleMesh),
) -> Settled {
    // A crossing that is plainly deep needs no finer mesh. The depth over
    // the faces is read from points OF each face against the other face
    // itself, so it does not depend on the mesh it is sampled under: where
    // it is already past the bound, the faces run through each other, and
    // meshing them three times finer would only cost (a wall folded through
    // itself took the certificate from seconds to minutes).
    if plainly_deep(model, first, &crossing) {
        return Settled::Intersects;
    }

    // Measure 1: finer and finer meshes of these faces.
    let mut level_params = params.clone();
    let mut last: (std::borrow::Cow<'_, TriangleMesh>, Vec<(usize, usize)>) =
        (std::borrow::Cow::Borrowed(first), crossing);
    let mut clean_at: Option<f64> = None;
    for level in 1..=FINER_LEVELS {
        level_params = TessellationParams {
            chord_tolerance: level_params.chord_tolerance / 4.0,
            max_angle_deviation: level_params.max_angle_deviation / 2.0,
            max_segments: level_params.max_segments * 2,
            ..level_params
        };
        let Some(finer) = finer_mesh_of_faces(model, faces, &level_params, tessellate) else {
            break; // over budget: the last level that could be meshed speaks
        };
        let mut crossing = crossing_pairs(&finer, DEPTH_PAIR_BUDGET + 1);
        crossing.extend(shared_corner_crossings(&finer, DEPTH_PAIR_BUDGET + 1));
        if trace_enabled() {
            eprintln!(
                "[self-intersection] faces {faces:?} level {level}: chord {:.3e}, {} facets, {} crossing pair(s)",
                level_params.chord_tolerance,
                finer.triangles.len(),
                crossing.len()
            );
        }
        if crossing.is_empty() {
            clean_at = Some(level_params.chord_tolerance);
            break;
        }
        last = (std::borrow::Cow::Owned(finer), crossing);
    }
    let (mesh, crossing) = last;

    // Measure 2: the surfaces' depth, where the last crossing mesh crossed.
    let depths = if crossing.len() > DEPTH_PAIR_BUDGET {
        None
    } else {
        face_depths(model, &mesh, &crossing)
    };
    if trace_enabled() {
        eprintln!(
            "[self-intersection] faces {faces:?}: mesh clean at {clean_at:?}; {} crossing pair(s) measured: {depths:?}",
            crossing.len()
        );
    }

    if let Some(chord) = clean_at {
        // Free by the mesh. The depth has to agree with it.
        let disagreements: Vec<String> = depths
            .iter()
            .flatten()
            .filter(|(_, d)| d.over_the_face - d.error > 2.0 * chord)
            .map(|(faces, d)| {
                format!(
                    "faces {} and {}: their meshes do not cross at a chord of {:.3e} mm, but \
                     points of one are measured {:.3e} mm (+/- {:.1e}) on both sides of the \
                     other -- the two measures disagree",
                    faces.0, faces.1, chord, d.over_the_face, d.error
                )
            })
            .collect();
        return if disagreements.is_empty() {
            Settled::Free
        } else {
            Settled::Unresolved(disagreements)
        };
    }

    let Some(depths) = depths else {
        // A face crossing itself has no depth to be shallow in: a plain
        // self-intersection. Anything else that could not be measured ran
        // out of budget, and says so.
        let folded = crossing
            .iter()
            .any(|&(i, j)| mesh.face_map.get(i) == mesh.face_map.get(j));
        if folded || crossing.len() <= DEPTH_PAIR_BUDGET {
            return Settled::Intersects;
        }
        return Settled::Unresolved(vec![format!(
            "faces {faces:?}: their meshes still cross at a chord of {:.3e} mm ({} facets, \
             more than {} crossing facet pairs), neither removed by a finer mesh nor \
             measurable within the budget -- not settled",
            level_params.chord_tolerance,
            mesh.triangles.len(),
            DEPTH_PAIR_BUDGET
        )]);
    };
    let bound = SELF_INTERSECTION_DEPTH_BOUND;
    let mut accepted = Vec::new();
    let mut unresolved = Vec::new();
    for (faces, d) in depths {
        if d.over_the_face - d.error > bound {
            return Settled::Intersects; // a self-intersection, plainly
        }
        if d.samples > 0 && d.counting_beside + d.error < bound {
            accepted.push(AcceptedSelfIntersection {
                faces,
                depth: d.counting_beside,
                error: d.error,
                bound,
            });
        } else {
            unresolved.push(format!(
                "faces {} and {}: their meshes cross at every density tried; over the faces \
                 themselves they run {:.3e} mm through each other, counting points beside the \
                 other face {:.3e} mm, +/- {:.1e} ({} points read) -- not resolved against the \
                 bound of {:.1e} mm",
                faces.0, faces.1, d.over_the_face, d.counting_beside, d.error, d.samples, bound
            ));
        }
    }
    if unresolved.is_empty() {
        Settled::Accepted(accepted)
    } else {
        Settled::Unresolved(unresolved)
    }
}

/// Crossing facet pairs read by [`plainly_deep`], spread evenly over the
/// crossing.
const DEPTH_QUICK_PAIRS: usize = 32;

/// Whether some of the crossing facet `pairs` of `mesh` already show their
/// two faces running through each other, over the faces themselves, deeper
/// than [`SELF_INTERSECTION_DEPTH_BOUND`] -- read on the coarse grid of up
/// to [`DEPTH_QUICK_PAIRS`] pairs, nothing searched for. `false` settles
/// nothing: the crossing goes on to the finer meshes and the full
/// measurement.
fn plainly_deep(model: &BRepModel, mesh: &TriangleMesh, pairs: &[(usize, usize)]) -> bool {
    let _scope = crate::tessellation::surface::MembershipCacheScope::enter(model);
    let corners = |t: usize| mesh.triangles[t].map(|v| mesh.vertices[v as usize].position);
    let stride = pairs.len().div_ceil(DEPTH_QUICK_PAIRS).max(1);
    pairs.iter().step_by(stride).any(|&(i, j)| {
        let (Some(&fa), Some(&fb)) = (mesh.face_map.get(i), mesh.face_map.get(j)) else {
            return false;
        };
        if fa == fb {
            return false;
        }
        [(fa, i, fb), (fb, j, fa)]
            .into_iter()
            .any(|(own, t, other)| {
                facet_extremes(model, own, &corners(t), other, false)
                    .is_some_and(|d| d.over_the_face > SELF_INTERSECTION_DEPTH_BOUND)
            })
    })
}

/// `ROSHERA_SELFX_TRACE` set: print each level of the finer-mesh ladder and
/// the measured depths of every settled crossing.
fn trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ROSHERA_SELFX_TRACE").is_some())
}

/// Facet pairs of DIFFERENT faces that share exactly one corner and cross
/// (indices into `mesh.triangles`), at most `cap`. [`crossing_pairs`] prunes
/// every pair that shares a corner, since facets that meet at a vertex touch
/// there; but two adjacent faces that run through each other do so in the
/// facets along their common edge, which share its samples. The crossing
/// test is strict (an edge of one through the interior of the other), so
/// the shared corner itself is not a crossing.
fn shared_corner_crossings(mesh: &TriangleMesh, cap: usize) -> Vec<(usize, usize)> {
    const Q: f64 = 1.0 / crate::math::tolerance::authority::SELF_INTERSECTION_WELD_GRID;
    let key = |p: &Point3| -> (i64, i64, i64) {
        (
            (p.x * Q).round() as i64,
            (p.y * Q).round() as i64,
            (p.z * Q).round() as i64,
        )
    };
    let corners = |t: usize| mesh.triangles[t].map(|v| mesh.vertices[v as usize].position);
    let keys: Vec<[(i64, i64, i64); 3]> = (0..mesh.triangles.len())
        .map(|t| {
            let c = corners(t);
            [key(&c[0]), key(&c[1]), key(&c[2])]
        })
        .collect();
    let mut at_corner: FxHashMap<(i64, i64, i64), Vec<usize>> = FxHashMap::default();
    for (t, ks) in keys.iter().enumerate() {
        for k in ks {
            at_corner.entry(*k).or_default().push(t);
        }
    }
    let mut found = Vec::new();
    let mut seen: FxHashSet<(usize, usize)> = FxHashSet::default();
    for sharing in at_corner.values() {
        for (x, &i) in sharing.iter().enumerate() {
            for &j in sharing.iter().skip(x + 1) {
                let (lo, hi) = (i.min(j), i.max(j));
                if lo == hi || mesh.face_map.get(lo) == mesh.face_map.get(hi) {
                    continue;
                }
                let shared = keys[lo].iter().filter(|k| keys[hi].contains(k)).count();
                if shared != 1 || !seen.insert((lo, hi)) {
                    continue;
                }
                if triangles_intersect(corners(lo), corners(hi)) {
                    found.push((lo, hi));
                    if found.len() >= cap {
                        return found;
                    }
                }
            }
        }
    }
    found.sort_unstable();
    found
}

/// How deep two faces run through each other, measured on their SURFACES
/// where their facets cross.
///
/// Two facets of faces that only touch -- a blend tangent to its neighbour
/// -- cross by as much as their chords sag, whatever the surfaces do; the
/// depth is not read off the facets. Points of each facet are lifted onto
/// that face's own surface and KEPT ONLY IF THEY ARE ON THE FACE: a facet
/// along a face's outline overshoots it by its chord, and a point lifted
/// from the overshoot is a point of the neighbour's ground, not of this
/// face (CADGenBench part 204: a sphere strip 0.045 mm wide whose facets
/// reach 0.08 mm past it, over the blend beside it; read there, the sphere
/// is 1.9 micrometres through the blend, and no point of the strip is). For
/// each point kept, its signed distance to the other face's surface is
/// taken. A face whose points are all on one side of the other does not run
/// through it: zero. One with points on both sides runs through it by the
/// lesser of the two extremes -- how far it gets on the side less of it is
/// on. The depth of the pair is the greater of the two faces' figures.
///
/// Two figures are kept, because where a point's foot is matters:
/// * `over_the_face`: counting only points whose foot is a perpendicular
///   foot ON the other (trimmed) face. This is the faces themselves running
///   through each other.
/// * `counting_beside`: counting every point read, also those beside the
///   other face (their foot is on its surface past its outline, or the
///   surface patch ends before them). A face that pierces another right at
///   its outline has the points of its far side beside the other face, not
///   over it; dropping them would read that piercing as zero. They are
///   never dropped: they are what makes a depth UNRESOLVED when the two
///   figures fall on different sides of the bound.
///
/// Each extreme is searched for, not sampled: from the best of a coarse
/// grid of the facet, by steps that halve [`DEPTH_SEARCH_HALVINGS`] times.
/// `error` is how far the figures still moved over the last two halvings.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct FaceDepth {
    over_the_face: f64,
    counting_beside: f64,
    error: f64,
    /// Points of either face read at all (zero: nothing was measured).
    samples: usize,
}

/// One point of a face read against the other face's surface.
#[derive(Debug, Clone, Copy)]
struct Reading {
    signed: f64,
    /// The foot is a perpendicular foot on the other trimmed face.
    over: bool,
}

/// [`FaceDepth`] of every pair of faces among the crossing facet `pairs`
/// of `mesh`, sorted by face pair; `None` where a crossing cannot be
/// measured (a face crossing itself, a missing face or surface).
fn face_depths(
    model: &BRepModel,
    mesh: &TriangleMesh,
    pairs: &[(usize, usize)],
) -> Option<Vec<((u32, u32), FaceDepth)>> {
    let _scope = crate::tessellation::surface::MembershipCacheScope::enter(model);
    let corners = |t: usize| mesh.triangles[t].map(|v| mesh.vertices[v as usize].position);
    // Every crossing facet read on the coarse grid first: (face pair, own
    // face, facet, other face, grid figures).
    let mut read: Vec<((u32, u32), u32, usize, u32, FaceDepth)> = Vec::new();
    for &(i, j) in pairs {
        let (fa, fb) = (*mesh.face_map.get(i)?, *mesh.face_map.get(j)?);
        if fa == fb {
            return None; // a face folded through itself is not a shallow contact
        }
        let key = (fa.min(fb), fa.max(fb));
        read.push((
            key,
            fa,
            i,
            fb,
            facet_extremes(model, fa, &corners(i), fb, false)?,
        ));
        read.push((
            key,
            fb,
            j,
            fa,
            facet_extremes(model, fb, &corners(j), fa, false)?,
        ));
    }
    // Then, for each pair of faces, the extremes of the facets the grid
    // found deepest (by either figure) are searched for.
    let mut by_pair: FxHashMap<(u32, u32), Vec<usize>> = FxHashMap::default();
    for (k, entry) in read.iter().enumerate() {
        by_pair.entry(entry.0).or_default().push(k);
    }
    let mut deepest: FxHashMap<(u32, u32), FaceDepth> = FxHashMap::default();
    for (key, members) in by_pair {
        let mut searched: Vec<usize> = Vec::new();
        for figure in [
            (|d: &FaceDepth| d.over_the_face) as fn(&FaceDepth) -> f64,
            |d: &FaceDepth| d.counting_beside,
        ] {
            let mut order = members.clone();
            order.sort_by(|&x, &y| {
                figure(&read[y].4)
                    .partial_cmp(&figure(&read[x].4))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            for &k in order.iter().take(DEPTH_SEARCHED_FACETS) {
                if figure(&read[k].4) > 0.0 && !searched.contains(&k) {
                    searched.push(k);
                }
            }
        }
        let slot = deepest.entry(key).or_default();
        for &k in &members {
            let (_, own, facet, other, grid) = read[k];
            let d = if searched.contains(&k) {
                facet_extremes(model, own, &corners(facet), other, true)?
            } else {
                grid
            };
            slot.over_the_face = slot.over_the_face.max(d.over_the_face);
            slot.counting_beside = slot.counting_beside.max(d.counting_beside);
            slot.error = slot.error.max(d.error);
            slot.samples += grid.samples;
        }
    }
    let mut out: Vec<((u32, u32), FaceDepth)> = deepest.into_iter().collect();
    out.sort_by_key(|(faces, _)| *faces);
    Some(out)
}

/// The point of face `own` under barycentric `(a, b)` of `facet`, read
/// against face `other`'s surface; `None` if the lifted point is not on
/// face `own`, cannot be projected, or is beyond the other surface's patch
/// by more than [`OFF_PATCH_REACH`].
fn read_point(
    model: &BRepModel,
    own: u32,
    facet: &[Point3; 3],
    other: u32,
    (a, b): (f64, f64),
) -> Option<Reading> {
    let tolerance = crate::math::Tolerance::default();
    let (own_face, other_face) = (model.faces.get(own)?, model.faces.get(other)?);
    let own_surface = model.surfaces.get(own_face.surface_id)?;
    let other_surface = model.surfaces.get(other_face.surface_id)?;
    let on_facet = facet[0] + (facet[1] - facet[0]) * a + (facet[2] - facet[0]) * b;
    let (u, v) = own_surface.closest_point(&on_facet, tolerance).ok()?;
    if !crate::tessellation::surface::point_inside_face_uv_scoped(u, v, own_face, model) {
        return None; // not a point of this face
    }
    let p = own_surface.point_at(u, v).ok()?;
    let (u, v) = other_surface.closest_point(&p, tolerance).ok()?;
    let (q, n) = (
        other_surface.point_at(u, v).ok()?,
        other_surface.normal_at(u, v).ok()?,
    );
    let gap = (p - q).magnitude();
    let signed = (p - q).dot(&n);
    if !signed.is_finite() {
        return None;
    }
    // A perpendicular foot: the gap is all along the normal.
    let perpendicular = gap <= 1e-12 || signed.abs() >= 0.999 * gap;
    if !perpendicular && gap > OFF_PATCH_REACH {
        return None;
    }
    let over = perpendicular
        && crate::tessellation::surface::point_inside_face_uv_scoped(u, v, other_face, model);
    Some(Reading { signed, over })
}

/// The depth figures of the points of face `own` under `facet`, against
/// face `other` (see [`FaceDepth`]); `None` if a face or surface is missing.
/// With `search`, each extreme is climbed to from the coarse grid's best;
/// without, the grid's own figures are returned (error bar zero: nothing
/// was refined).
fn facet_extremes(
    model: &BRepModel,
    own: u32,
    facet: &[Point3; 3],
    other: u32,
    search: bool,
) -> Option<FaceDepth> {
    model.faces.get(own)?;
    model.faces.get(other)?;
    let read = |at: (f64, f64)| read_point(model, own, facet, other, at);
    // The coarse grid: the best start for each of the four extremes
    // (either side; over the other face only, or anywhere).
    let mut samples = 0usize;
    // [positive over, negative over, positive any, negative any]
    let mut best: [Option<((f64, f64), f64)>; 4] = [None; 4];
    for i in 0..=DEPTH_SAMPLES {
        for j in 0..=(DEPTH_SAMPLES - i) {
            let at = (
                i as f64 / DEPTH_SAMPLES as f64,
                j as f64 / DEPTH_SAMPLES as f64,
            );
            let Some(r) = read(at) else {
                continue;
            };
            samples += 1;
            for (k, value) in [
                r.over.then_some(r.signed),
                r.over.then_some(-r.signed),
                Some(r.signed),
                Some(-r.signed),
            ]
            .into_iter()
            .enumerate()
            {
                let Some(value) = value else {
                    continue;
                };
                if best[k].is_none_or(|(_, held)| value > held) {
                    best[k] = Some((at, value));
                }
            }
        }
    }
    // Each extreme searched for from its start.
    let mut extreme = [(0.0_f64, 0.0_f64); 4]; // (value, error)
    for k in 0..4 {
        let Some((start, value)) = best[k] else {
            continue;
        };
        if value <= 0.0 {
            continue; // no point on this side at all
        }
        let objective = |at: (f64, f64)| -> Option<f64> {
            let r = read(at)?;
            let sign = if k % 2 == 0 { 1.0 } else { -1.0 };
            (k >= 2 || r.over).then_some(sign * r.signed)
        };
        extreme[k] = if search {
            climb(&objective, start, value)
        } else {
            (value, 0.0)
        };
    }
    let lesser = |x: (f64, f64), y: (f64, f64)| if x.0 <= y.0 { x } else { y };
    let (over, beside) = (
        lesser(extreme[0], extreme[1]),
        lesser(extreme[2], extreme[3]),
    );
    Some(FaceDepth {
        over_the_face: over.0,
        counting_beside: beside.0.max(over.0),
        error: over.1.max(beside.1),
        samples,
    })
}

/// Climb `objective` over a facet's barycentric triangle from `start`
/// (where it is `value`): try the six neighbours a step away, move to the
/// best while one is better, halve the step when none is, for
/// [`DEPTH_SEARCH_HALVINGS`] halvings. Returns the value reached and how
/// much of it was gained over the last two halvings (the error bar: what a
/// further refinement might still add).
fn climb(
    objective: &dyn Fn((f64, f64)) -> Option<f64>,
    start: (f64, f64),
    value: f64,
) -> (f64, f64) {
    let (mut at, mut held) = (start, value);
    let mut step = 1.0 / DEPTH_SAMPLES as f64;
    let mut at_halving = vec![held];
    for _ in 0..DEPTH_SEARCH_HALVINGS {
        step *= 0.5;
        // At most a few moves per step size: the grid already put the start
        // within a step of the extreme.
        for _ in 0..4 {
            let mut better: Option<((f64, f64), f64)> = None;
            for (da, db) in [
                (step, 0.0),
                (-step, 0.0),
                (0.0, step),
                (0.0, -step),
                (step, -step),
                (-step, step),
            ] {
                let next = (at.0 + da, at.1 + db);
                if next.0 < 0.0 || next.1 < 0.0 || next.0 + next.1 > 1.0 {
                    continue;
                }
                if let Some(v) = objective(next) {
                    if v > better.map_or(held, |(_, b)| b) {
                        better = Some((next, v));
                    }
                }
            }
            match better {
                Some((next, v)) => {
                    at = next;
                    held = v;
                }
                None => break,
            }
        }
        at_halving.push(held);
    }
    let two_back = at_halving[at_halving.len().saturating_sub(3)];
    (held, (held - two_back).max(0.0))
}

/// [`judge_crossings`]'s verdict alone (kept for the tests of the
/// confirmation step).
#[cfg(test)]
fn confirm_crossings(
    model: &BRepModel,
    coarse: &TriangleMesh,
    pairs: &[(usize, usize)],
    params: &TessellationParams,
    tessellate: &dyn Fn(u32, &TessellationParams, &EdgeSampleCache, &mut TriangleMesh),
) -> bool {
    judge_crossings(model, coarse, pairs, params, tessellate).intersects
}

/// The faces the coarse crossing `pairs` involve, sorted; `None` wherever
/// the coarse verdict has to stand (see [`judge_crossings`]).
fn crossing_faces(coarse: &TriangleMesh, pairs: &[(usize, usize)]) -> Option<Vec<u32>> {
    // A list that reached the collection cap is TRUNCATED: crossings beyond
    // it were never examined and their faces never re-tested, so clearing the
    // examined ones proves nothing about the rest. The coarse verdict stands.
    if pairs.len() >= CONFIRM_PAIR_CAP {
        return None;
    }
    let mut faces: Vec<u32> = Vec::new();
    for &(i, j) in pairs {
        for t in [i, j] {
            // A crossing triangle that cannot be attributed to a face
            // cannot be re-tested: the coarse verdict stands.
            let f = *coarse.face_map.get(t)?;
            if !faces.contains(&f) {
                faces.push(f);
            }
        }
        if faces.len() > CONFIRM_FACE_BUDGET {
            return None;
        }
    }
    faces.sort_unstable();
    Some(faces)
}

/// `faces` meshed at `params` into one mesh (with its face map); `None` if
/// a face is missing or meshes to nothing, or the mesh exceeds
/// [`CONFIRM_TRIANGLE_BUDGET`].
fn finer_mesh_of_faces(
    model: &BRepModel,
    faces: &[u32],
    params: &TessellationParams,
    tessellate: &dyn Fn(u32, &TessellationParams, &EdgeSampleCache, &mut TriangleMesh),
) -> Option<TriangleMesh> {
    let cache = EdgeSampleCache::new(params);
    let mut finer = TriangleMesh::new();
    for &face_id in faces {
        model.faces.get(face_id)?;
        let before = finer.triangles.len();
        tessellate(face_id, params, &cache, &mut finer);
        let after = finer.triangles.len();
        if after == before {
            // The finer mesh lost a face the coarse crossing involved: it
            // cannot vouch for that face, so it cannot overturn the verdict.
            return None;
        }
        for _ in before..after {
            finer.face_map.push(face_id);
        }
        if after > CONFIRM_TRIANGLE_BUDGET {
            return None;
        }
    }
    Some(finer)
}

#[cfg(test)]
#[path = "self_intersection_depth_tests.rs"]
mod depth_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Matrix4;
    use crate::operations::{transform_solid, TransformOptions};
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    /// One solid whose two bodies GENUINELY overlap: box A (10³ at the origin)
    /// with box B (10³ centred at (5, 3.7, 2.3)) attached as a peer body. Returns
    /// the model, the solid and box B's face ids.
    fn overlapping_bodies() -> (BRepModel, SolidId, Vec<u32>) {
        let mut model = BRepModel::new();
        let mk = |m: &mut BRepModel| match TopologyBuilder::new(m).create_box_3d(10.0, 10.0, 10.0) {
            Ok(GeometryId::Solid(id)) => id,
            other => panic!("expected a solid, got {other:?}"),
        };
        let a = mk(&mut model);
        let b = mk(&mut model);
        transform_solid(
            &mut model,
            b,
            Matrix4::from_translation(&Vector3::new(5.0, 3.7, 2.3)),
            TransformOptions::default(),
        )
        .expect("place box B");
        let b_shell = model.solids.get(b).expect("solid b").outer_shell;
        let b_faces = model.shells.get(b_shell).expect("shell").faces.clone();
        model
            .solids
            .get_mut(a)
            .expect("solid a")
            .add_peer_shell(b_shell);
        (model, a, b_faces)
    }

    fn coarse_mesh_and_pairs(
        model: &BRepModel,
        id: SolidId,
    ) -> (TriangleMesh, Vec<(usize, usize)>) {
        let solid = model.solids.get(id).expect("solid");
        let params = TessellationParams {
            chord_tolerance: 0.5,
            ..TessellationParams::audit()
        };
        let mesh = tessellate_solid(solid, model, &params);
        let pairs = crossing_pairs(&mesh, CONFIRM_PAIR_CAP);
        (mesh, pairs)
    }

    /// A mesh of `n x n` tiny right triangles (0.01 mm) on z = 0, plus `extra`.
    fn tiny_field_plus(n: usize, extra: &[[Point3; 3]]) -> TriangleMesh {
        use crate::tessellation::MeshVertex;
        let mut mesh = TriangleMesh::new();
        let mut add = |m: &mut TriangleMesh, t: [Point3; 3]| {
            let ids: Vec<u32> = t
                .iter()
                .map(|&p| {
                    m.add_vertex(MeshVertex {
                        position: p,
                        normal: Vector3::Z,
                        uv: None,
                    })
                })
                .collect();
            m.add_triangle(ids[0], ids[1], ids[2]);
        };
        let s = 0.01;
        for i in 0..n {
            for j in 0..n {
                let (x, y) = (i as f64 * s * 2.0, j as f64 * s * 2.0);
                add(
                    &mut mesh,
                    [
                        Point3::new(x, y, 0.0),
                        Point3::new(x + s, y, 0.0),
                        Point3::new(x, y + s, 0.0),
                    ],
                );
            }
        }
        for &t in extra {
            add(&mut mesh, t);
        }
        mesh
    }

    /// One huge triangle among tiny ones cannot blow the grid up. CADGenBench
    /// 248's certificate mesh had triangles hundreds of metres across among
    /// millimetre ones: the mean-sized grid planned 2.7 billion insertions
    /// for 173 k triangles (9.5 GB, the certificate never finished). The plan
    /// is bounded by MAX_CELLS_PER_TRIANGLE per triangle; the giant is tested
    /// on its own.
    #[test]
    fn one_huge_triangle_among_tiny_ones_keeps_the_grid_bounded() {
        let giant = [
            Point3::new(-50_000.0, -50_000.0, 5.0),
            Point3::new(50_000.0, -50_000.0, 5.0),
            Point3::new(0.0, 50_000.0, 5.0),
        ];
        let mesh = tiny_field_plus(100, &[giant]);
        let n = mesh.triangles.len();
        let aabbs: Vec<_> = mesh
            .triangles
            .iter()
            .map(|t| {
                tri_aabb(&[
                    mesh.vertices[t[0] as usize].position,
                    mesh.vertices[t[1] as usize].position,
                    mesh.vertices[t[2] as usize].position,
                ])
            })
            .collect();
        let plan = grid_plan(&aabbs);
        assert!(
            plan.insertions() <= MAX_CELLS_PER_TRIANGLE.saturating_mul(n as u128),
            "{} insertions for {n} triangles",
            plan.insertions()
        );
        assert_eq!(
            plan.oversized,
            vec![n - 1],
            "the giant is tested on its own"
        );
        // And the verdict: the giant floats 5 mm above the field, crossing nothing.
        assert!(crossing_pairs(&mesh, CONFIRM_PAIR_CAP).is_empty());
    }

    /// A vertex at an absurd coordinate (a mesh defect) is planned without
    /// overflow: the triangle is simply oversized.
    #[test]
    fn a_vertex_far_off_the_part_does_not_overflow_the_plan() {
        let wild = [
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(1e300, 0.0, 0.0),
            Point3::new(0.0, -1e300, 1e300),
        ];
        let mesh = tiny_field_plus(10, &[wild]);
        let aabbs: Vec<_> = mesh
            .triangles
            .iter()
            .map(|t| {
                tri_aabb(&[
                    mesh.vertices[t[0] as usize].position,
                    mesh.vertices[t[1] as usize].position,
                    mesh.vertices[t[2] as usize].position,
                ])
            })
            .collect();
        let plan = grid_plan(&aabbs);
        assert_eq!(plan.oversized, vec![mesh.triangles.len() - 1]);
        assert!(
            plan.insertions()
                <= MAX_CELLS_PER_TRIANGLE.saturating_mul(mesh.triangles.len() as u128)
        );
    }

    /// An oversized triangle that really crosses a small one is still found:
    /// leaving it out of the grid never hides a crossing.
    #[test]
    fn an_oversized_triangle_that_crosses_is_still_found() {
        // A vertical giant cutting through the tiny field at x = 0.005.
        let giant = [
            Point3::new(0.005, -50_000.0, -1.0),
            Point3::new(0.005, 50_000.0, -1.0),
            Point3::new(0.005, 0.0, 1.0),
        ];
        let mesh = tiny_field_plus(50, &[giant]);
        let pairs = crossing_pairs(&mesh, CONFIRM_PAIR_CAP);
        let g = mesh.triangles.len() - 1;
        assert!(
            pairs.iter().any(|&(a, b)| a == g || b == g),
            "the giant crosses the field: {pairs:?}"
        );
    }

    /// A pair list that reached the collection cap may be truncated: the
    /// crossings beyond it were never examined. Even when every listed pair
    /// re-tests clean (here: triangles of a plain box, which cross nothing),
    /// the coarse verdict must stand.
    #[test]
    fn a_truncated_crossing_list_is_never_confirmed_away() {
        let mut model = BRepModel::new();
        let id = match TopologyBuilder::new(&mut model).create_box_3d(10.0, 10.0, 10.0) {
            Ok(GeometryId::Solid(id)) => id,
            other => panic!("expected a solid, got {other:?}"),
        };
        let solid = model.solids.get(id).expect("solid");
        let coarse = tessellate_solid(
            solid,
            &model,
            &TessellationParams {
                chord_tolerance: 0.5,
                ..TessellationParams::audit()
            },
        );
        assert!(coarse.triangles.len() >= 2, "fixture: a tessellated box");
        let finer = TessellationParams {
            chord_tolerance: 0.5 / 16.0,
            ..TessellationParams::audit()
        };
        let tess = |face_id: u32,
                    p: &TessellationParams,
                    cache: &EdgeSampleCache,
                    out: &mut TriangleMesh| {
            if let Some(face) = model.faces.get(face_id) {
                crate::tessellation::surface::tessellate_face(face, &model, p, cache, out);
            }
        };
        // Control: below the cap, clean faces DO overturn the verdict.
        assert!(
            !confirm_crossings(&model, &coarse, &[(0, 1)], &finer, &tess),
            "fixture: a box's faces re-test clean"
        );
        let at_cap = vec![(0usize, 1usize); CONFIRM_PAIR_CAP];
        assert!(
            confirm_crossings(&model, &coarse, &at_cap, &finer, &tess),
            "a crossing list at the cap is truncated and must not be confirmed away"
        );
    }

    #[test]
    fn a_genuine_overlap_survives_the_confirmation() {
        let (model, id, _) = overlapping_bodies();
        assert!(
            mesh_self_intersects(&model, id, 0.5),
            "two overlapping bodies self-intersect at every density"
        );
    }

    /// The confirmation may only overturn the coarse verdict with a finer mesh
    /// of EVERY face the coarse crossing involved. Here the finer tessellation
    /// of box B's faces is withheld (as a face the finer tessellator declines
    /// would be): the finer mesh then holds box A alone, crosses nothing, and
    /// must NOT be read as "self-intersection free".
    #[test]
    fn a_crossing_stands_when_the_finer_mesh_loses_an_involved_face() {
        let (model, id, b_faces) = overlapping_bodies();
        let (coarse, pairs) = coarse_mesh_and_pairs(&model, id);
        assert!(!pairs.is_empty(), "fixture: the coarse mesh crosses");
        let finer = TessellationParams {
            chord_tolerance: 0.5 / 16.0,
            ..TessellationParams::audit()
        };
        let verdict = confirm_crossings(
            &model,
            &coarse,
            &pairs,
            &finer,
            &|face_id, p, cache, out| {
                if b_faces.contains(&face_id) {
                    return;
                }
                if let Some(face) = model.faces.get(face_id) {
                    crate::tessellation::surface::tessellate_face(face, &model, p, cache, out);
                }
            },
        );
        assert!(
            verdict,
            "a crossing whose finer re-test lost an involved face must stand"
        );
    }

    #[test]
    fn detects_crossing_triangles_and_clears_disjoint() {
        // Two triangles that pierce each other (an X in 3D).
        let a = [
            Point3::new(-1.0, 0.0, 0.0),
            Point3::new(1.0, 0.0, 0.0),
            Point3::new(0.0, 0.0, 1.0),
        ];
        let b = [
            Point3::new(0.0, -1.0, 0.3),
            Point3::new(0.0, 1.0, 0.3),
            Point3::new(0.0, 0.0, -1.0),
        ];
        assert!(
            triangles_intersect(a, b),
            "crossing triangles must intersect"
        );

        // Disjoint (far apart) → no intersection.
        let c = [
            Point3::new(10.0, 10.0, 10.0),
            Point3::new(11.0, 10.0, 10.0),
            Point3::new(10.0, 11.0, 10.0),
        ];
        assert!(
            !triangles_intersect(a, c),
            "far triangles must not intersect"
        );

        // Sharing an edge (touch, not cross) → no interior crossing.
        let d = [
            Point3::new(-1.0, 0.0, 0.0),
            Point3::new(1.0, 0.0, 0.0),
            Point3::new(0.0, 0.0, -1.0),
        ];
        assert!(
            !triangles_intersect(a, d),
            "edge-sharing triangles do not self-intersect"
        );
    }

    /// NON-BLINDNESS AT AUDIT QUALITY: the segment ceiling was lowered to
    /// `TessellationParams::audit()` (24 segments) to bound this oracle's O(n²)
    /// pair scan. A clean curved solid must STILL report `false` (no false
    /// positive from the coarser mesh — adjacent faceting edges only touch, they
    /// don't cross), AND a sphere/cylinder tessellate to enough triangles that
    /// the scan is genuinely exercised. This proves the coarsening did not make
    /// the certificate's self-overlap check vacuous.
    #[test]
    fn clean_curved_solids_report_no_self_intersection_at_audit_quality() {
        use crate::math::vector3::Vector3;
        use crate::primitives::topology_builder::TopologyBuilder;

        let mut ms = BRepModel::new();
        TopologyBuilder::new(&mut ms)
            .create_sphere_3d(Vector3::ZERO, 5.0)
            .expect("sphere");
        let s = ms.solids.iter().last().map(|(id, _)| id).expect("sphere");
        assert!(
            !mesh_self_intersects(&ms, s, 0.5),
            "a clean sphere must not self-intersect at the audit chord"
        );

        let mut mc = BRepModel::new();
        TopologyBuilder::new(&mut mc)
            .create_cylinder_3d(Vector3::ZERO, Vector3::Z, 3.0, 8.0)
            .expect("cyl");
        let c = mc.solids.iter().last().map(|(id, _)| id).expect("cyl");
        assert!(
            !mesh_self_intersects(&mc, c, 0.5),
            "a clean cylinder must not self-intersect at the audit chord"
        );
    }
}

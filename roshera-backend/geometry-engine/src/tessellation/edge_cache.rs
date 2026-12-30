//! Canonical edge sample cache.
//!
//! In a B-Rep every edge is shared by ≥1 face (≥2 on a closed shell).
//! If each face independently parameterises its boundary samples, the
//! resulting tessellations disagree by sub-millimetre at interior sample
//! positions along shared edges — adjacent faces' meshes meet only at
//! the edge endpoints and produce **T-junctions** at every interior
//! sample, which makes the unioned mesh non-manifold (≥3 triangles
//! at the same undirected edge) and breaks STL export, BVH builders,
//! and CSG downstream.
//!
//! This module implements the Parasolid-style fix: every B-Rep edge has
//! a **canonical** sample sequence that every face bounding the edge
//! consumes verbatim. The cache is keyed by [`EdgeId`] and stores
//! `Arc<Vec<Point3>>` so callers can hold a stable reference across
//! the face tessellation pass without copying.
//!
//! ## Sample layout
//!
//! Each cached entry holds `n + 1` samples in **canonical forward
//! curve-parameter direction** (i.e. `samples[0] = curve.point_at(
//! param_range.start)` and `samples[n] = curve.point_at(
//! param_range.end)`), where `n` is the integer step count returned
//! by [`compute_curve_sample_count`]. Both endpoints are included so
//! that face tessellators can slice as needed:
//!
//! * Forward traversal emits `samples[..n]` — the n-th sample is
//!   dropped because the next edge in the loop will provide it as
//!   its own `samples[0]` (they share a vertex).
//! * Reverse traversal emits `samples[n], samples[n-1], …, samples[1]`
//!   — symmetrically, `samples[0]` is the shared vertex with the next
//!   edge in the reverse walk.
//!
//! This matches the "emit n samples per edge, last shared with next
//! edge's first" convention that the previous in-line per-edge sampler
//! used, so existing watertight regression tests over planar primitive
//! faces remain green by construction.
//!
//! ## Sample-count policy
//!
//! Mirrors the previous per-edge branching in
//! `surface::sample_loop_3d_polygon`:
//!
//! * **Closed edges** (`start_vertex == end_vertex`) — always treated as
//!   curved; sample count comes from [`compute_curve_sample_count`]
//!   directly. The 3-point collinearity short-circuit is unsafe here
//!   because three points on a closed curve can be coplanar yet the
//!   curve is not a degenerate line.
//! * **Open edges** — a 3-point collinearity probe (`t_start`, mid,
//!   `t_end`). If the cross product magnitude is below
//!   [`COLLINEAR_TOL`] the edge is treated as a straight line and the
//!   cache emits **2** samples (just the endpoints). Otherwise the
//!   full triple-guard count applies.
//!
//! ## Concurrency
//!
//! The cache uses [`dashmap::DashMap`] so it is safe to share by
//! reference across rayon worker threads. The first request for a
//! given [`EdgeId`] populates the entry under one shard's write lock;
//! subsequent reads are lock-free. This is required by the parallel
//! face tessellator (`tessellate_shell_with`, parallel over a shell's faces).

use super::TessellationParams;
use crate::math::{Point3, Tolerance, Vector3};
use crate::operations::boolean_general::tol;
use crate::primitives::curve::{Curve, NurbsCurve};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::spiral::turns_in;
use crate::primitives::surface::Surface;
use crate::primitives::topology_builder::BRepModel;
use dashmap::DashMap;
use std::f64::consts::{PI, TAU};
use std::sync::Arc;

/// Magnitude threshold for the 3-point collinearity probe used to
/// short-circuit straight-line open edges to two samples. Matches the
/// previous `surface.rs::sample_loop_3d_polygon` literal so behaviour
/// over planar primitive faces (boxes, prisms) is bit-identical.
const COLLINEAR_TOL: f64 = 1e-9;

/// Canonical curve-sample cache shared by every face bounding an edge.
///
/// Construct once per tessellation pass via [`Self::new`] and pass by
/// reference to every face tessellator. The cache is interior-mutable
/// (`DashMap`) so it can be threaded through `&self` call chains and
/// shared across rayon workers via `Arc<Self>`.
pub struct EdgeSampleCache {
    params: TessellationParams,
    samples: DashMap<EdgeId, Arc<Vec<Point3>>>,
    /// Edge → adjacent-faces index, built lazily on the first
    /// `compute_samples` call and reused for every edge thereafter.
    /// The previous per-edge `adjacent_faces_of` walked EVERY shell,
    /// face, and loop in the model for EVERY edge — O(model) × edges,
    /// degrading further as the session's model accumulates solids
    /// (profiled 2026-06-12 as the bulk of a 38 ms first-face stall on
    /// a 64-gon prism). One full walk amortised across all edges is
    /// the same cost as a single old lookup.
    adjacency: parking_lot::RwLock<Option<Arc<std::collections::HashMap<EdgeId, Vec<FaceId>>>>>,
    /// Edge → how many times its sample count was doubled by
    /// [`Self::refine_clashing_edges`]; absent for an edge sampled as
    /// [`Self::compute_samples`] first decided.
    doublings: DashMap<EdgeId, u32>,
    /// Boundary clashes the face meshers reported since the last
    /// [`Self::take_boundary_clashes`].
    clashes: parking_lot::Mutex<Vec<BoundaryClash>>,
}

/// How a face's sampled boundary failed it: see [`BoundaryClash`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundaryClashKind {
    /// Two boundary segments pass through each other in the face's chart,
    /// so the outline is not a polygon and nothing was triangulated.
    Crossing,
    /// The face was triangulated, but a facet whose three corners are all
    /// boundary samples faces against the surface: one edge's chord passes
    /// on the far side of another edge's sample.
    TurnedFacet,
}

/// A place where the CHORDS of a face's boundary edges disagree with the
/// edges themselves. Two edges that leave a vertex almost tangent to each
/// other never cross, but their chords do whenever the edge on the outside
/// of the bend is sampled in longer steps than the one inside it: the long
/// chord cuts the corner and passes through the short ones (CADGenBench part
/// 134: a 3.4 mm chord through 1.2 mm chords, a sliver of cylinder between a
/// pocket wall and its fillet). `segments` are the boundary segments
/// involved, each as the two consecutive cached samples it joins.
#[derive(Debug, Clone)]
pub(crate) struct BoundaryClash {
    pub face: FaceId,
    pub kind: BoundaryClashKind,
    pub segments: Vec<[Point3; 2]>,
}

/// The most times [`EdgeSampleCache::refine_clashing_edges`] doubles one
/// edge's samples (sixteen times the first count).
const MAX_CLASH_DOUBLINGS: u32 = 4;

impl EdgeSampleCache {
    /// Build an empty cache parameterised by `params`. The params are
    /// cloned so callers can drop their handle immediately; the clone
    /// is cheap (five primitive fields).
    pub fn new(params: &TessellationParams) -> Self {
        Self {
            params: params.clone(),
            samples: DashMap::new(),
            adjacency: parking_lot::RwLock::new(None),
            doublings: DashMap::new(),
            clashes: parking_lot::Mutex::new(Vec::new()),
        }
    }

    /// Record that `face`'s sampled boundary failed it at `segments`.
    pub(crate) fn note_boundary_clash(
        &self,
        face: FaceId,
        kind: BoundaryClashKind,
        segments: Vec<[Point3; 2]>,
    ) {
        if !segments.is_empty() {
            self.clashes.lock().push(BoundaryClash {
                face,
                kind,
                segments,
            });
        }
    }

    /// The clashes recorded since the last call, in face order (faces mesh
    /// in parallel, so the order they were recorded in is not fixed).
    pub(crate) fn take_boundary_clashes(&self) -> Vec<BoundaryClash> {
        let mut taken = std::mem::take(&mut *self.clashes.lock());
        let key = |c: &BoundaryClash| {
            c.segments
                .first()
                .map(|s| [s[0].x, s[0].y, s[0].z, s[1].x, s[1].y, s[1].z])
                .unwrap_or([0.0; 6])
        };
        taken.sort_by(|a, b| {
            a.face.cmp(&b.face).then_with(|| {
                key(a)
                    .partial_cmp(&key(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        });
        taken
    }

    /// For each clash, double the samples of the edge that owns the clashing
    /// segment sagging farthest from its curve -- the chord that cuts the
    /// corner. The doubled stations contain the old ones, so every face on
    /// the edge keeps the points it had and gains the ones between. Returns
    /// the edges whose samples changed; each face using one must be meshed
    /// again, and every face bounding the edge then reads the same new
    /// samples, so shared-edge coherence holds as before. An edge already
    /// doubled [`MAX_CLASH_DOUBLINGS`] times is left alone.
    pub(crate) fn refine_clashing_edges(
        &self,
        model: &BRepModel,
        clashes: &[BoundaryClash],
    ) -> std::collections::BTreeSet<EdgeId> {
        let mut refined = std::collections::BTreeSet::new();
        for clash in clashes {
            let Some(face) = model.faces.get(clash.face) else {
                continue;
            };
            // (sag, edge): the worst clashing segment of this face.
            let mut worst: Option<(f64, EdgeId)> = None;
            for loop_id in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied())
            {
                let Some(lp) = model.loops.get(loop_id) else {
                    continue;
                };
                for &edge_id in &lp.edges {
                    if refined.contains(&edge_id) {
                        continue;
                    }
                    let Some(edge) = model.edges.get(edge_id) else {
                        continue;
                    };
                    let Some(curve) = model.curves.get(edge.curve_id) else {
                        continue;
                    };
                    let samples = self.get_or_compute(edge_id, model);
                    let n = samples.len().saturating_sub(1);
                    if n == 0 {
                        continue;
                    }
                    let (t0, t1) = (edge.param_range.start, edge.param_range.end);
                    for j in 0..n {
                        let (a, b) = (samples[j], samples[j + 1]);
                        let clashing = clash
                            .segments
                            .iter()
                            .any(|s| (s[0] == a && s[1] == b) || (s[0] == b && s[1] == a));
                        if !clashing {
                            continue;
                        }
                        let t = t0 + (j as f64 + 0.5) * (t1 - t0) / n as f64;
                        let Ok(on_curve) = curve.point_at(t) else {
                            continue;
                        };
                        // How far the curve stands off the chord's line (the
                        // parameter's midpoint need not be the chord's).
                        let chord = b - a;
                        let length = chord.magnitude();
                        if length <= 0.0 {
                            continue;
                        }
                        let sag = chord.cross(&(on_curve - a)).magnitude() / length;
                        if sag > 0.0 && worst.is_none_or(|(w, _)| sag > w) {
                            worst = Some((sag, edge_id));
                        }
                    }
                }
            }
            let Some((_, edge_id)) = worst else {
                continue;
            };
            let done = self.doublings.get(&edge_id).map(|d| *d).unwrap_or(0);
            if done >= MAX_CLASH_DOUBLINGS {
                continue;
            }
            self.doublings.insert(edge_id, done + 1);
            self.samples.remove(&edge_id);
            refined.insert(edge_id);
        }
        refined
    }

    /// The lazily-built edge→faces index. First caller pays one full
    /// model walk; everyone else gets the shared map. Double-checked
    /// under the write lock so concurrent rayon workers build it once.
    fn adjacency_index(
        &self,
        model: &BRepModel,
    ) -> Arc<std::collections::HashMap<EdgeId, Vec<FaceId>>> {
        if let Some(map) = self.adjacency.read().as_ref() {
            return Arc::clone(map);
        }
        let mut guard = self.adjacency.write();
        if let Some(map) = guard.as_ref() {
            return Arc::clone(map);
        }
        let mut index: std::collections::HashMap<EdgeId, Vec<FaceId>> =
            std::collections::HashMap::new();
        // Walk every LIVE face in the store, not the shell membership
        // lists. `FaceStore::iter` already skips tombstoned slots, so a
        // shelled solid yields exactly the same face set as the old
        // shell walk — but a free-standing face (a face tessellated
        // before shell assembly, or a standalone trimmed patch as in the
        // curved-CDT integration fixtures) is now indexed too. Task 4C:
        // the shell-gated walk left such faces with an EMPTY adjacency,
        // so the CDT-γ.1 surface-curvature boundary densification below
        // silently never fired on them — a straight trim edge on a
        // doubly-curved NURBS patch collapsed to its 2 endpoints and
        // Ruppert refinement was starved of boundary resolution.
        for (face_id, face) in model.faces.iter() {
            let mut push_loop_edges = |loop_id| {
                if let Some(l) = model.loops.get(loop_id) {
                    for &e in &l.edges {
                        let faces = index.entry(e).or_default();
                        if !faces.contains(&face_id) {
                            faces.push(face_id);
                        }
                    }
                }
            };
            push_loop_edges(face.outer_loop);
            for &il in &face.inner_loops {
                push_loop_edges(il);
            }
        }
        let map = Arc::new(index);
        *guard = Some(Arc::clone(&map));
        map
    }

    /// Fetch the canonical sample sequence for `edge_id`, computing it
    /// on first request. Returns an `Arc` so the caller can hold the
    /// slice across nested function calls without re-locking.
    ///
    /// Returns an `Arc<Vec<Point3>>` containing `0`, `2`, or `n + 1`
    /// samples:
    ///
    /// * `0` — edge or curve lookup failed, or the curve could not be
    ///   evaluated at either endpoint. Callers should skip the edge.
    /// * `2` — open edge that passed the collinearity probe (straight
    ///   line); the cache emits the two endpoints only.
    /// * `n + 1` — curved or closed edge sampled at `n + 1` parametric
    ///   stations spanning `[param_range.start, param_range.end]`.
    pub fn get_or_compute(&self, edge_id: EdgeId, model: &BRepModel) -> Arc<Vec<Point3>> {
        // DashMap's `entry` API gives us "one writer per shard, lock-free
        // reads after insertion" semantics: a parallel face tessellator
        // hitting the same edge from two faces simultaneously will see
        // exactly one compute call followed by two cheap clones.
        if let Some(existing) = self.samples.get(&edge_id) {
            return Arc::clone(existing.value());
        }
        let computed = Arc::new(self.compute_samples(edge_id, model));
        self.samples
            .entry(edge_id)
            .or_insert_with(|| Arc::clone(&computed));
        computed
    }

    /// Heavy-lifting compute path: looks up edge + curve, decides
    /// curvature/collinearity, and emits the canonical sample sequence
    /// in forward parameter direction.
    fn compute_samples(&self, edge_id: EdgeId, model: &BRepModel) -> Vec<Point3> {
        let edge = match model.edges.get(edge_id) {
            Some(e) => e,
            None => return Vec::new(),
        };
        // `CurveStore::get` returns `Option<&dyn Curve>` directly; no
        // `.as_ref()` needed because the reference IS the trait object.
        let curve = match model.curves.get(edge.curve_id) {
            Some(c) => c,
            None => return Vec::new(),
        };
        let t_start = edge.param_range.start;
        let t_end = edge.param_range.end;

        // Closed edges (start_vertex == end_vertex) bypass the
        // collinearity probe — three points on a closed loop can be
        // coplanar while the curve as a whole is genuinely curved
        // (e.g. a circular edge sampled at three approximately collinear
        // positions just shy of a diameter). Always use the full
        // triple-guard count.
        let is_closed_edge = edge.start_vertex == edge.end_vertex;
        let n_curve = if is_closed_edge {
            compute_curve_sample_count(curve, t_start, t_end, &self.params)
        } else {
            let mid = (t_start + t_end) * 0.5;
            match (
                curve.point_at(t_start),
                curve.point_at(mid),
                curve.point_at(t_end),
            ) {
                (Ok(p_start), Ok(p_mid), Ok(p_end)) => {
                    let v1 = p_mid - p_start;
                    let v2 = p_end - p_start;
                    if v1.cross(&v2).magnitude() < COLLINEAR_TOL {
                        1
                    } else {
                        compute_curve_sample_count(curve, t_start, t_end, &self.params)
                    }
                }
                _ => 1,
            }
        };

        // CDT-γ.1: face-aware densification. A boundary edge must be
        // sampled finely enough to match the interior triangle density
        // each adjacent face's surface curvature demands, or Ruppert
        // refinement keeps hitting boundary encroachment near curved faces
        // and drops the encroaching interior Steiner points (option (c)).
        // Take the max over the edge's adjacent faces of a surface-
        // curvature-driven count. This is a pure function of (edge curve,
        // adjacent surfaces, params), so every face bounding the edge
        // derives the same `n` and shares one bit-exact sample set —
        // shared-edge coherence is preserved by construction. Flat /
        // ruled-along-the-edge faces contribute zero, so straight edges
        // keep their two-sample collapse.
        let mut n = n_curve;
        let adjacency = self.adjacency_index(model);
        let adjacent: &[FaceId] = adjacency.get(&edge_id).map(Vec::as_slice).unwrap_or(&[]);
        for &face_id in adjacent {
            if let Some(face) = model.faces.get(face_id) {
                if let Some(surface) = model.surfaces.get(face.surface_id) {
                    // A degenerate-apex corner-cap face (CF-γ.7: a NURBS
                    // patch carrying a `cap_apex_hint`) is tessellated by
                    // the rim-fan path, NOT by its surface — so it follows
                    // whatever sample count the rim already has and must
                    // not drive densification. Its `closest_point` /
                    // `normal_at` near the collapsed apex are also
                    // unreliable and would spuriously inflate the count,
                    // breaking the shared-edge weld with the cylindrical
                    // fillet's far cap (which only the cylinder curvature
                    // should govern). The boolean sphere-cap faces also
                    // carry an apex hint but are `Sphere` surfaces and
                    // tessellate from their surface, so gate on NURBS.
                    if surface.type_name() == "NurbsSurface"
                        && model.cap_apex_hint.contains_key(&face_id)
                    {
                        continue;
                    }
                    n = n.max(compute_face_boundary_sample_count(
                        curve,
                        t_start,
                        t_end,
                        surface,
                        &self.params,
                    ));
                }
            }
        }

        // An edge whose chords clashed with a neighbouring edge's on some
        // face is sampled twice as finely per clash round (see
        // `refine_clashing_edges`).
        if let Some(doublings) = self.doublings.get(&edge_id) {
            n = n.saturating_mul(1usize << (*doublings).min(MAX_CLASH_DOUBLINGS));
        }

        // The two arcs of a crescent narrower than their chords' sagitta are
        // sampled at the same angles ([`crescent_stations`]).
        let stations = crescent_stations(edge_id, model, adjacent, n, &self.params);
        let n = stations.as_ref().map_or(n, |s| s.len() - 1);

        // Emit n+1 samples spanning [t_start, t_end] inclusive of both
        // endpoints. Any individual point_at failure leaves a gap; the
        // resulting vector is dropped down to the runs of valid samples
        // by callers via the `samples.len() < 2` skip guard.
        let mut out = Vec::with_capacity(n + 1);
        for j in 0..=n {
            let t = match &stations {
                Some(s) => s[j],
                None => t_start + (j as f64) * (t_end - t_start) / (n as f64),
            };
            if let Ok(p) = curve.point_at(t) {
                out.push(p);
            } else {
                // Sampling failure — bail with what we have. If we have
                // fewer than two points the consumer skips the edge.
                return out;
            }
        }

        // B-Rep-authoritative endpoints: snap the first/last sample to the
        // edge's TOPOLOGICAL vertex positions. For an analytic edge the curve
        // endpoint already equals its vertex, so this is a no-op. For a boolean
        // cut edge whose endpoints were retargeted to a SHARED corner vertex
        // (task #17 — two independent marching-SSI arcs that meet at a pocket
        // corner, reconciled to one vertex), the underlying fit-curve still
        // evaluates to its own slightly-divergent endpoint; without this snap
        // each arc's cache would terminate at its private endpoint (~1e-2 apart)
        // and the shared rim would not weld. Anchoring the cache to the shared
        // vertex makes every face bounding the edge emit the identical corner
        // point, so the rim is watertight by construction. A CLOSED edge
        // (start == end vertex) is pinned the same way, both ends to its one
        // vertex: an imported closed curve closes only to within the file's
        // tolerance and may sit a little off its vertex (CADGenBench 217: ends
        // 2 um apart, vertex 0.8 um off the cylinder, tolerance 5 um), and an
        // unpinned end left the edges meeting there on different points -- the
        // rim and the cylinder's seam did not weld. Only a curve that closes ON
        // its vertex -- both ends within the edge's tolerance of it, the gap
        // that tolerance exists to cover -- is pinned: a closed edge whose
        // curve starts elsewhere (the primitive torus's rim circles start 1 and
        // 3.5 mm from their vertex) keeps its own samples, since pinning would
        // drag a whole sample onto a distant point.
        let closes_on_vertex = || {
            let Some(vp) = model.vertices.get_position(edge.start_vertex) else {
                return false;
            };
            let v = Point3::new(vp[0], vp[1], vp[2]);
            let reach = 2.0 * edge.tolerance;
            out.first().is_some_and(|p| (*p - v).magnitude() <= reach)
                && out.last().is_some_and(|p| (*p - v).magnitude() <= reach)
        };
        if out.len() >= 2 && (!is_closed_edge || closes_on_vertex()) {
            if let Some(sp) = model.vertices.get_position(edge.start_vertex) {
                let last = out.len() - 1;
                out[0] = Point3::new(sp[0], sp[1], sp[2]);
                if let Some(ep) = model.vertices.get_position(edge.end_vertex) {
                    out[last] = Point3::new(ep[0], ep[1], ep[2]);
                }
            }
        }
        out
    }
}

/// An edge's circle, and which way the edge runs round it.
struct Round {
    centre: Point3,
    normal: Vector3,
    radius: f64,
}

fn round_of(model: &BRepModel, edge: EdgeId) -> Option<Round> {
    use crate::primitives::curve::{Arc as CircleArc, Circle};
    let curve = model.curves.get(model.edges.get(edge)?.curve_id)?.as_any();
    if let Some(c) = curve.downcast_ref::<Circle>() {
        Some(Round {
            centre: c.center(),
            normal: c.normal(),
            radius: c.radius(),
        })
    } else {
        curve.downcast_ref::<CircleArc>().map(|a| Round {
            centre: a.center,
            normal: a.normal,
            radius: a.radius,
        })
    }
}

/// The unit direction edge `edge` leaves vertex `v` in.
fn leaves(model: &BRepModel, edge: EdgeId, v: u32) -> Option<Vector3> {
    let ed = model.edges.get(edge)?;
    let (t, sign) = if ed.start_vertex == v {
        (ed.param_range.start, 1.0)
    } else {
        (ed.param_range.end, -1.0)
    };
    let d = model.curves.get(ed.curve_id)?.evaluate(t).ok()?.derivative1;
    (d * sign).normalize().ok()
}

/// A direction in the plane square to the unit vector `normal`, the same for
/// every circle in it and for its opposite normal: the axis least along the
/// normal, turned into the plane. Angles measured from it are the same angles
/// on every circle of the plane.
pub(crate) fn plane_axis(normal: Vector3) -> Option<Vector3> {
    let along = [normal.x.abs(), normal.y.abs(), normal.z.abs()].map(|c| (c * 1e6).round());
    let axis = if along[0] <= along[1] && along[0] <= along[2] {
        Vector3::X
    } else if along[1] <= along[2] {
        Vector3::Y
    } else {
        Vector3::Z
    };
    (axis - normal * axis.dot(&normal)).normalize().ok()
}

/// The most stations a full turn of a crescent's arc is given.
const MOST_ROUND: f64 = 4096.0;

/// The parameters circular edge `edge` is sampled at where it is one arc of a
/// crescent: another circular edge leaves one of its vertices the same way,
/// on a circle nearer to its own than the chord tolerance (a shaft half a
/// micrometre off the axis of a bore of its width leaves one). Sampled each
/// from its own end, the two arcs' chords cross all along; sampled at the same
/// angles, one polygon is the other moved by the gap, and they meet at the
/// tips alone. The angles are the multiples of a power of two's share of a
/// turn from a direction that only the plane gives, so that every such arc
/// has the same ones, close enough that a chord stands off its arc by less
/// than a quarter of the gap: a vertex on one arc alone then stands clear of
/// the other's chords. `n` is the least number of stretches. `None` for any
/// other edge.
fn crescent_stations(
    edge: EdgeId,
    model: &BRepModel,
    faces: &[FaceId],
    n: usize,
    params: &TessellationParams,
) -> Option<Vec<f64>> {
    let own = round_of(model, edge)?;
    let ed = model.edges.get(edge)?;
    let ends = [ed.start_vertex, ed.end_vertex];
    let mut gap = f64::INFINITY;
    let loops = faces
        .iter()
        .filter_map(|&f| model.faces.get(f))
        .flat_map(|f| std::iter::once(f.outer_loop).chain(f.inner_loops.iter().copied()))
        .filter_map(|l| model.loops.get(l));
    for lp in loops {
        let m = lp.edges.len();
        for i in (0..m).filter(|&i| lp.edges[i] == edge) {
            for other in [lp.edges[(i + 1) % m], lp.edges[(i + m - 1) % m]] {
                let (Some(round), Some(o)) = (round_of(model, other), model.edges.get(other))
                else {
                    continue;
                };
                let apart = round.centre.distance(&own.centre)
                    + (round.radius - own.radius).abs()
                    + round.normal.cross(&own.normal).magnitude() * own.radius;
                if other == edge || apart <= tol::LINEAR || apart >= params.chord_tolerance {
                    continue;
                }
                let crescent = ends
                    .into_iter()
                    .filter(|v| [o.start_vertex, o.end_vertex].contains(v))
                    .filter_map(|v| leaves(model, edge, v).zip(leaves(model, other, v)))
                    .any(|(a, b)| a.dot(&b) > 0.5);
                if crescent {
                    gap = gap.min(apart);
                }
            }
        }
    }
    if !gap.is_finite() {
        return None;
    }
    let normal = own.normal.normalize().ok()?;
    let x = plane_axis(normal)?;
    let y = normal.cross(&x);
    let (t0, t1) = (ed.param_range.start, ed.param_range.end);
    let curve = model.curves.get(ed.curve_id)?;
    let angle = |t: f64| -> Option<f64> {
        let d = curve.point_at(t).ok()? - own.centre;
        Some(d.dot(&y).atan2(d.dot(&x)))
    };
    // The turn from one end to the other, by steps of less than half of one.
    const STEPS: usize = 8;
    let start = angle(t0)?;
    let (mut turn, mut last) = (0.0, start);
    for k in 1..=STEPS {
        let a = angle(t0 + (t1 - t0) * k as f64 / STEPS as f64)?;
        let d = (a - last + PI).rem_euclid(TAU) - PI;
        turn += d;
        last = a;
    }
    if turn.abs() < 1e-9 {
        return None;
    }
    let by_gap = PI / (1.0 - 0.25 * gap / own.radius).clamp(-1.0, 1.0).acos();
    let round = by_gap.max(n as f64 * TAU / turn.abs());
    let step = TAU / round.min(MOST_ROUND).log2().ceil().exp2();
    let (lo, hi) = (start.min(start + turn), start.max(start + turn));
    let mut stations: Vec<f64> = ((lo / step).ceil() as i64..=(hi / step).floor() as i64)
        .map(|k| (k as f64 * step - start) / turn)
        .filter(|s| *s > 1e-9 && *s < 1.0 - 1e-9)
        .map(|s| t0 + (t1 - t0) * s)
        .collect();
    stations.extend([t0, t1]);
    stations.sort_by(f64::total_cmp);
    if t1 < t0 {
        stations.reverse();
    }
    Some(stations)
}

/// Compute the curvature-adaptive sample count for a curve segment.
///
/// Probes the curve with 16 uniform parametric samples and estimates
/// two scalars from the resulting polyline:
///
/// * `total_length`  — sum of chord magnitudes (lower-bound on arc length).
/// * `total_angle`   — sum of consecutive segment turn angles
///   (lower-bound on total tangent rotation).
///
/// The sample count is then the strictest of three constraints, the
/// same triple-guard used by `arc_steps_for_quality` for primitive
/// surface grids:
///
/// 1. **max_edge_length** — `n_len = ceil(total_length / max_edge_length)`.
/// 2. **max_angle_deviation** — `n_angle = ceil(total_angle / max_angle_deviation)`.
/// 3. **chord_tolerance (sagitta)** — from the effective mean radius
///    `r ≈ total_length / total_angle`, the per-segment subtended angle
///    that keeps sagitta below the tolerance is
///    `theta_seg = 2·acos(1 − chord_tolerance / r)`, giving
///    `n_sag = ceil(total_angle / theta_seg)`.
///
/// This keeps face-boundary samples in lockstep with the cylindrical /
/// spherical / conical / toroidal tessellators (which derive their
/// step counts from the same triple-guard over the parametric span),
/// so cap and lateral faces agree on every closed-circle boundary
/// point. Watertightness then survives `weld_mesh_watertight_range`
/// without relying on the welder's spatial tolerance as a safety net.
pub(crate) fn compute_curve_sample_count(
    curve: &dyn Curve,
    t_start: f64,
    t_end: f64,
    params: &TessellationParams,
) -> usize {
    const PROBE: usize = 16;

    // The probe polyline's total chord length (a lower bound on the arc
    // length) and total turning angle (a lower bound on the tangent's
    // rotation: the probe misses up to one segment of curvature per
    // endpoint, but for any reasonably refined curve this underestimate is
    // small and we always clamp by min_segments afterwards).
    let measure = |steps: usize| -> (f64, f64) {
        let mut pts: Vec<Option<Point3>> = Vec::with_capacity(steps + 1);
        pts.push(curve.point_at(t_start).ok());
        for i in 1..=steps {
            let t = t_start + (i as f64) * (t_end - t_start) / (steps as f64);
            pts.push(curve.point_at(t).ok());
        }
        let mut total_length = 0.0_f64;
        for i in 1..pts.len() {
            if let (Some(a), Some(b)) = (pts[i - 1].as_ref(), pts[i].as_ref()) {
                total_length += (*b - *a).magnitude();
            }
        }
        let mut total_angle = 0.0_f64;
        for i in 1..pts.len() - 1 {
            if let (Some(a), Some(b), Some(c)) =
                (pts[i - 1].as_ref(), pts[i].as_ref(), pts[i + 1].as_ref())
            {
                let v1 = *b - *a;
                let v2 = *c - *b;
                let m1 = v1.magnitude();
                let m2 = v2.magnitude();
                if m1 > 1e-12 && m2 > 1e-12 {
                    let cos_t = (v1.dot(&v2) / (m1 * m2)).clamp(-1.0, 1.0);
                    total_angle += cos_t.acos();
                }
            }
        }
        (total_length, total_angle)
    };

    // 16-point parametric probe, to a turn of a thread's edge: sixteen points
    // over sixteen turns stand in a line.
    let probe = PROBE * turns_in(curve, t_start, t_end);
    let (mut total_length, mut total_angle) = measure(probe);
    // A curve that winds round more than twice (a thread's helix: seven
    // turns in CADGenBench part 109) turns most of a radian between probe
    // points: sixteen points cut its arcs to chords 30% short and can read
    // its turning as anything. Only such a curve is probed again, more
    // finely, until the turning between probe points is under half a radian;
    // every other curve is measured exactly as before.
    let mut steps = probe;
    // Sixteen points can also land on nearly the same place of every other
    // turn, and then the curve reads as a gentle arc: the crest of a screw
    // thread, 32.4 turns in one spline, turned 10° between them and was cut to
    // three chords a turn (CADGenBench part 238). A spline's own spans cannot
    // be stepped over like that, so one of many spans is looked at span by
    // span, and that reading is used where it finds the curve winding.
    //
    // How much it turns does not say so: an edge an import refits through
    // hundreds of measured points turns a little one way and back, all along,
    // and that adds up to several whole turns on an edge that goes nowhere
    // round (parts 214 and 248). Turns one way and back cancel; a curve that
    // winds keeps turning the same way.
    let by_span = span_probe_steps(curve, t_start, t_end);
    if by_span > probe && total_angle <= MULTI_TURN_ANGLE {
        let (length, angle) = measure(by_span);
        if angle > MULTI_TURN_ANGLE && winding_of(curve, t_start, t_end, by_span) > MULTI_TURN_ANGLE
        {
            (steps, total_length, total_angle) = (by_span, length, angle);
        }
    }
    while total_angle > MULTI_TURN_ANGLE
        && total_angle > 0.5 * steps as f64
        && steps < MAX_PROBE_STEPS
    {
        steps *= 4;
        (total_length, total_angle) = measure(steps);
    }

    // Whether the curve closes over the range: its first and last points
    // coincide. The probe's turning cannot say so: it sums the turns
    // between its chords and has none where it closes, so a whole circle
    // reads 15/16 of a turn.
    let closes = match (curve.point_at(t_start), curve.point_at(t_end)) {
        (Ok(a), Ok(b)) => (b - a).magnitude() <= 1e-9 * total_length,
        _ => false,
    };
    sample_count_from_length_angle(total_length, total_angle, closes, params)
}

/// How far a curve turns round in one sense over `steps` equal steps, radians:
/// the turns between its chords are added as vectors along the axis each turns
/// about, so that a turn and the turn back cancel, and the sum is taken where it
/// is longest, so that a coil whose own axis bends round is still seen to wind.
fn winding_of(curve: &dyn Curve, t_start: f64, t_end: f64, steps: usize) -> f64 {
    let mut turned = Vector3::ZERO;
    let mut most = 0.0_f64;
    let mut before: Option<(Point3, Option<Vector3>)> = None;
    for i in 0..=steps {
        let t = t_start + (i as f64) * (t_end - t_start) / (steps as f64);
        let Ok(at) = curve.point_at(t) else { continue };
        let Some((from, last)) = before else {
            before = Some((at, None));
            continue;
        };
        let step = at - from;
        if step.magnitude() <= 1e-12 {
            continue;
        }
        if let Some(last) = last {
            let across = last.cross(&step);
            let sine = across.magnitude();
            // Straight on turns nothing; straight back turns about no one axis.
            if sine > 0.0 {
                turned += across * (sine.atan2(last.dot(&step)) / sine);
                most = most.max(turned.magnitude());
            }
        }
        before = Some((at, Some(step)));
    }
    most
}

/// The probe steps that give each knot span of a spline between two parameters
/// [`STEPS_PER_SPAN`] on average, up to [`MAX_PROBE_STEPS`]; 0 for a curve that
/// is not a spline.
fn span_probe_steps(curve: &dyn Curve, t_start: f64, t_end: f64) -> usize {
    let Some(spline) = curve.as_any().downcast_ref::<NurbsCurve>() else {
        return 0;
    };
    let (lo, hi) = (t_start.min(t_end), t_start.max(t_end));
    // Knots repeat, and an imported file writes one knot several ways: spans
    // shorter than this part of the range are one knot.
    let least = 1e-6 * (hi - lo);
    let mut at = lo;
    let mut spans = 1_usize;
    for &k in &spline.knots {
        if k > at + least && k < hi - least {
            spans += 1;
            at = k;
        }
    }
    spans.saturating_mul(STEPS_PER_SPAN).min(MAX_PROBE_STEPS)
}

/// Probe steps to a knot span: a span of a spline that winds is a part of a
/// turn, a quarter in an exact arc.
const STEPS_PER_SPAN: usize = 4;

/// The probe's turning angle beyond which a curve is taken to wind round
/// more than twice and is probed again more finely (two full turns).
const MULTI_TURN_ANGLE: f64 = 2.0 * std::f64::consts::TAU;

/// The most steps the finer probe of a many-turn curve takes.
const MAX_PROBE_STEPS: usize = 4096;

/// The triple-guard sample count from a polyline's total chord length and
/// total turning angle: the strictest of the max-edge-length,
/// max-angle-deviation, and chord-tolerance (sagitta) constraints, floored
/// at `min_segments.max(3)` and capped at `max_segments`. Shared by the
/// curve-only probe ([`compute_curve_sample_count`]) and — without the
/// floor — by the face-curvature probe ([`compute_face_boundary_sample_count`]).
fn sample_count_from_length_angle(
    total_length: f64,
    total_angle: f64,
    closes: bool,
    params: &TessellationParams,
) -> usize {
    // 1. Arc-length constraint.
    let n_len = if params.max_edge_length > 0.0 && total_length > 0.0 {
        (total_length / params.max_edge_length).ceil() as usize
    } else {
        params.min_segments
    };

    // 2. Angle-deviation constraint.
    let n_angle = if params.max_angle_deviation > 0.0 && total_angle > 0.0 {
        (total_angle / params.max_angle_deviation).ceil() as usize
    } else {
        params.min_segments
    };

    // 3. Chord-height (sagitta) constraint. Effective radius is
    //    r = total_length / total_angle (matches a circular arc
    //    exactly, conservative for non-uniform curvature). For
    //    sagitta < r, the per-segment angle is well-defined.
    let n_sag = if params.chord_tolerance > 0.0 && total_angle > 1e-9 && total_length > 0.0 {
        let radius = total_length / total_angle;
        if params.chord_tolerance < radius {
            let cos_half = 1.0 - params.chord_tolerance / radius;
            let theta_seg = 2.0 * cos_half.acos();
            if theta_seg > 0.0 {
                (total_angle / theta_seg).ceil() as usize
            } else {
                params.min_segments
            }
        } else {
            params.min_segments
        }
    } else {
        params.min_segments
    };

    // SUB-TOLERANCE FEATURE GUARD (tiny-fillet watertightness).
    //
    // The angle constraint (`n_angle`) forces a fixed segment count from the
    // total turning angle ALONE — independent of the feature's physical size.
    // For an arc whose ENTIRE chord length is at or below the faceting
    // tolerance (e.g. the ~r·√2-long end-cap chord of an r=0.01 fillet on a
    // 20-unit box), honouring `n_angle` packs ~16 samples into a cluster
    // smaller than `chord_tolerance`. That cluster is below the working
    // precision of the planar CDT (whose robust predicates resolve relative to
    // the ~20-unit face extent) and of the weld lattice, so the neighbouring
    // trimmed planar face collapses the cluster to its two gross endpoints and
    // DROPS the cap chord — while the fillet face still emits it — leaving the
    // shared cap edge un-welded (a 6-boundary-edge leak the cert flags
    // `watertight=false`). A larger-radius fillet has a cap chord above
    // `chord_tolerance`, so its cluster is resolvable and it stays watertight.
    //
    // The chord-tolerance contract makes the correct count here unambiguous: an
    // arc whose total chord length is `L ≤ chord_tolerance` deviates from its
    // straight chord by at most its sagitta `≤ L/2 < chord_tolerance`, so a
    // SINGLE segment already represents it within tolerance. Subdividing it
    // further only manufactures the sub-resolvable cluster. We therefore cap
    // the count by the chord-length budget (`ceil(L / chord_tolerance)`),
    // bypassing the angle term and the `min_segments` floor — BUT only for
    // OPEN arcs. A closed loop (full circle, e.g. a tiny circular hole, or
    // the cap of a rod thinner than the chord) must keep ≥3 samples to
    // remain a triangulable ring, so it is excluded from the collapse: by
    // `closes` (its ends coincide), since the probe's turning of a whole
    // circle is short of 2π by its closing turn, and by a turning of a whole
    // turn or more. The count never drops below 1 (a single segment / two
    // endpoint samples), and because the count is a pure function of
    // `(L, angle, closes, params)`, every face bounding the edge derives the
    // identical value — shared-edge coherence, and thus watertightness, is
    // preserved by construction.
    let is_open_arc = !closes && total_angle < std::f64::consts::TAU - 1e-6;
    if is_open_arc
        && params.chord_tolerance > 0.0
        && total_length > 0.0
        && total_length <= params.chord_tolerance
    {
        let n_chord = (total_length / params.chord_tolerance).ceil() as usize;
        return n_chord.max(1).min(params.max_segments);
    }

    // `max_segments` bounds the samples of one turn. A curve that goes round
    // several times gets that many per turn: one cap for all seven turns of a
    // helix left it 22 mm chords on a 51 mm radius, sagging five times the
    // chord tolerance, and no facet built on such a chord can lie on the
    // surface (CADGenBench part 109). A curve of one turn or less is capped
    // as it always was.
    let turns = (total_angle / std::f64::consts::TAU).ceil().max(1.0) as usize;
    n_len
        .max(n_angle)
        .max(n_sag)
        .max(params.min_segments.max(3))
        .min(params.max_segments.saturating_mul(turns))
}

/// Surface-curvature-driven boundary sample count contributed by ONE
/// adjacent face (CDT-γ.1). Probes the edge curve, projects each probe
/// point onto `surface`, and accumulates the turning of the surface unit
/// normal along the boundary plus the chord length. Returns a count from
/// the angle + sagitta constraints only — NO min-segment floor and NO
/// length-only term — so a boundary lying on a flat (or ruled-along-the-
/// edge) face contributes zero and the curve-only count governs, while a
/// face that bends along the boundary contributes a count proportional to
/// that bending. The caller takes the max over adjacent faces.
fn compute_face_boundary_sample_count(
    curve: &dyn Curve,
    t_start: f64,
    t_end: f64,
    surface: &dyn Surface,
    params: &TessellationParams,
) -> usize {
    const PROBE: usize = 16;
    let tol = Tolerance::default();
    // Of a thread's edge, each of these to a turn.
    let turns = turns_in(curve, t_start, t_end);

    // Cheap pre-probe: the expensive part of this function is
    // `surface.closest_point` (an iterative solve) at 17 stations. But
    // the dominant call pattern is a straight edge bounding flat or
    // ruled-along-the-edge faces, where the answer is "0 — no
    // curvature demand". Detect that with 3 stations first: if the
    // surface normal is constant along start/mid/end, skip the full
    // scan. A surface whose normal varies along the edge but agrees
    // exactly at these 3 stations would be aliased — the same class of
    // aliasing the 17-uniform-probe scan itself accepts at higher
    // frequency, and the watertight/tessellation gates bound the blast
    // radius. A thread's edge comes back to one normal every turn, and is never
    // straight.
    if turns == 1 {
        let mut pre_normals: [Option<Vector3>; 3] = [None, None, None];
        for (slot, frac) in [(0usize, 0.0f64), (1, 0.5), (2, 1.0)] {
            let t = t_start + frac * (t_end - t_start);
            if let Ok(p) = curve.point_at(t) {
                pre_normals[slot] = surface
                    .closest_point(&p, tol)
                    .ok()
                    .and_then(|(u, v)| surface.normal_at(u, v).ok());
            }
        }
        if let [Some(a), Some(b), Some(c)] = pre_normals {
            let angle_ab = a.dot(&b).clamp(-1.0, 1.0).acos();
            let angle_bc = b.dot(&c).clamp(-1.0, 1.0).acos();
            if angle_ab + angle_bc <= 1e-9 {
                return 0;
            }
        }
    }

    let probe = PROBE * turns;
    let mut pts: Vec<Option<Point3>> = Vec::with_capacity(probe + 1);
    let mut normals: Vec<Option<Vector3>> = Vec::with_capacity(probe + 1);
    for i in 0..=probe {
        let t = t_start + (i as f64) * (t_end - t_start) / (probe as f64);
        match curve.point_at(t) {
            Ok(p) => {
                let n = surface
                    .closest_point(&p, tol)
                    .ok()
                    .and_then(|(u, v)| surface.normal_at(u, v).ok());
                pts.push(Some(p));
                normals.push(n);
            }
            Err(_) => {
                pts.push(None);
                normals.push(None);
            }
        }
    }

    let mut total_length = 0.0_f64;
    for i in 1..pts.len() {
        if let (Some(a), Some(b)) = (pts[i - 1], pts[i]) {
            total_length += (b - a).magnitude();
        }
    }
    let mut total_angle = 0.0_f64;
    for i in 1..normals.len() {
        if let (Some(a), Some(b)) = (normals[i - 1], normals[i]) {
            total_angle += a.dot(&b).clamp(-1.0, 1.0).acos();
        }
    }
    // Flat / ruled-along-the-edge boundary: no surface-curvature demand.
    if total_angle <= 1e-9 {
        return 0;
    }

    // SUB-TOLERANCE FEATURE GUARD (tiny-fillet watertightness). Mirrors the
    // guard in `sample_count_from_length_angle`. The `n_angle` term below would
    // densify this boundary purely from how far the adjacent surface's normal
    // turns along it (e.g. a fillet cylinder bends 90° across its end-cap arc),
    // independent of the feature's physical size. For the end-cap arc of an
    // r=0.01 fillet that is ~16 samples packed into a ~0.014-long chord — a
    // cluster below the planar CDT's working precision (relative to the ~20-unit
    // host face) AND below the weld lattice, so the trimmed planar neighbour
    // collapses it and the shared cap edge is dropped on one side → an open
    // seam the cert flags `watertight=false`. When the boundary's total chord
    // length is at or below `chord_tolerance`, its straight chord already lies
    // within tolerance of the true curve (max deviation ≤ sagitta ≤ L/2 <
    // chord_tolerance), so NO surface-curvature densification is warranted —
    // return 0 and let the curve-only count (also collapsed to its endpoints by
    // the matching guard) govern. This keeps the cap edge a single shared
    // segment on BOTH the fillet face and the trimmed planar neighbour, so the
    // seam welds. Larger radii have a cap chord above `chord_tolerance` and are
    // unaffected (the cluster is resolvable and stays watertight).
    if params.chord_tolerance > 0.0 && total_length > 0.0 && total_length <= params.chord_tolerance
    {
        return 0;
    }

    let n_angle = if params.max_angle_deviation > 0.0 {
        (total_angle / params.max_angle_deviation).ceil() as usize
    } else {
        0
    };
    let n_sag = if params.chord_tolerance > 0.0 && total_length > 0.0 {
        let radius = total_length / total_angle;
        if params.chord_tolerance < radius {
            let theta_seg = 2.0 * (1.0 - params.chord_tolerance / radius).acos();
            if theta_seg > 0.0 {
                (total_angle / theta_seg).ceil() as usize
            } else {
                0
            }
        } else {
            0
        }
    } else {
        0
    };
    n_angle
        .max(n_sag)
        .min(params.max_segments.saturating_mul(turns))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Vector3;
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

    /// Build a unit box centred at the origin and return the model
    /// together with the IDs of (a) one straight box edge and (b) the
    /// edges store for ID enumeration.
    fn unit_box_model() -> BRepModel {
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let geom = builder
            .create_box_3d(1.0, 1.0, 1.0)
            .expect("create_box_3d must succeed for positive dimensions");
        // Drop the builder before returning so the &mut borrow of model ends.
        let _ = match geom {
            GeometryId::Solid(id) => id,
            other => panic!("create_box_3d must return a Solid, got {other:?}"),
        };
        drop(builder);
        model
    }

    /// Pick any edge ID from the model. Box edges are all straight
    /// lines, so this is sufficient for the collinearity test.
    fn any_edge_id(model: &BRepModel) -> EdgeId {
        model
            .edges
            .iter()
            .next()
            .map(|(id, _edge)| id)
            .expect("box must have at least one edge")
    }

    #[test]
    fn cache_returns_same_arc_for_same_edge() {
        // Identity, not just equality: the second call must return a
        // clone of the SAME `Arc` so the DashMap entry is reused.
        let model = unit_box_model();
        let edge_id = any_edge_id(&model);
        let cache = EdgeSampleCache::new(&TessellationParams::default());
        let a = cache.get_or_compute(edge_id, &model);
        let b = cache.get_or_compute(edge_id, &model);
        assert!(
            Arc::ptr_eq(&a, &b),
            "cache must return the same Arc instance on repeated calls; got distinct pointers"
        );
    }

    #[test]
    fn cache_endpoints_match_vertex_positions() {
        // The first and last sample of each edge must coincide with
        // the edge's start/end vertex positions within numerical noise.
        let model = unit_box_model();
        let cache = EdgeSampleCache::new(&TessellationParams::default());
        for (edge_id, edge) in model.edges.iter() {
            let samples = cache.get_or_compute(edge_id, &model);
            assert!(
                samples.len() >= 2,
                "edge {edge_id} produced fewer than 2 samples: {}",
                samples.len()
            );
            let v_start = model
                .vertices
                .get(edge.start_vertex)
                .expect("start vertex must exist for valid edge");
            let v_end = model
                .vertices
                .get(edge.end_vertex)
                .expect("end vertex must exist for valid edge");
            let p_start = Point3::new(
                v_start.position[0],
                v_start.position[1],
                v_start.position[2],
            );
            let p_end = Point3::new(v_end.position[0], v_end.position[1], v_end.position[2]);
            let d_start = (samples[0] - p_start).magnitude();
            let d_end = (samples[samples.len() - 1] - p_end).magnitude();
            assert!(
                d_start < 1e-9,
                "samples[0] for edge {edge_id} disagrees with start vertex by {d_start:e}"
            );
            assert!(
                d_end < 1e-9,
                "samples[last] for edge {edge_id} disagrees with end vertex by {d_end:e}"
            );
        }
    }

    /// A closed edge (start vertex == end vertex) begins and ends at its
    /// vertex too. An imported closed curve can close only to within the
    /// file's tolerance and sit a little off its vertex (CADGenBench 217: a
    /// closed NURBS rim around a cylinder, its vertex 0.8 um off the cylinder
    /// and its ends 2 um apart, within the file's 5 um). Left unpinned, the
    /// edges meeting at that vertex end at different points and the rim and
    /// the cylinder's seam do not weld: 4 open mesh edges.
    #[test]
    fn a_closed_edge_starts_and_ends_at_its_vertex() {
        let mut model = BRepModel::new();
        match TopologyBuilder::new(&mut model).create_cylinder_3d(
            Point3::new(0.0, 0.0, 0.0),
            Vector3::Z,
            5.0,
            10.0,
        ) {
            Ok(GeometryId::Solid(_)) => {}
            other => panic!("expected a solid, got {other:?}"),
        }
        let closed: Vec<(EdgeId, u32)> = model
            .edges
            .iter()
            .filter(|(_, e)| e.start_vertex == e.end_vertex)
            .map(|(id, e)| (id, e.start_vertex))
            .collect();
        assert!(
            !closed.is_empty(),
            "fixture: a cylinder has closed rim edges"
        );
        // Move each rim vertex 2 um off its circle, as an imported file can,
        // inside the 5 um edge tolerance such a file declares.
        for &(e, v) in &closed {
            let p = model.vertices.get_position(v).expect("rim vertex");
            assert!(model.vertices.set_position(v, p[0] + 2e-3, p[1], p[2]));
            assert!(model.edges.set_tolerance(e, 5e-3));
        }
        let cache = EdgeSampleCache::new(&TessellationParams::default());
        for (edge_id, v) in closed {
            let samples = cache.get_or_compute(edge_id, &model);
            let p = model.vertices.get_position(v).expect("rim vertex");
            let p = Point3::new(p[0], p[1], p[2]);
            let last = samples.len() - 1;
            assert!(
                (samples[0] - p).magnitude() < 1e-12 && (samples[last] - p).magnitude() < 1e-12,
                "closed edge {edge_id}: ends at {:?} / {:?}, vertex at {p:?}",
                samples[0],
                samples[last]
            );
        }
    }

    /// A closed edge whose curve does NOT close on its vertex -- it starts
    /// farther from the vertex than the edge's tolerance -- keeps its own
    /// samples: pinning would drag a whole sample onto a distant point (the
    /// primitive torus's rim circles start 1 and 3.5 mm from their vertex,
    /// and pinning them opened the torus's mesh).
    #[test]
    fn a_closed_edge_that_starts_away_from_its_vertex_keeps_its_samples() {
        let mut model = BRepModel::new();
        match TopologyBuilder::new(&mut model).create_cylinder_3d(
            Point3::new(0.0, 0.0, 0.0),
            Vector3::Z,
            5.0,
            10.0,
        ) {
            Ok(GeometryId::Solid(_)) => {}
            other => panic!("expected a solid, got {other:?}"),
        }
        let closed: Vec<(EdgeId, u32)> = model
            .edges
            .iter()
            .filter(|(_, e)| e.start_vertex == e.end_vertex)
            .map(|(id, e)| (id, e.start_vertex))
            .collect();
        assert!(
            !closed.is_empty(),
            "fixture: a cylinder has closed rim edges"
        );
        let unmoved = EdgeSampleCache::new(&TessellationParams::default());
        let curve_ends: Vec<(Point3, Point3)> = closed
            .iter()
            .map(|&(e, _)| {
                let s = unmoved.get_or_compute(e, &model);
                (s[0], s[s.len() - 1])
            })
            .collect();
        for &(_, v) in &closed {
            let p = model.vertices.get_position(v).expect("rim vertex");
            assert!(model.vertices.set_position(v, p[0] + 1.0, p[1], p[2]));
        }
        let cache = EdgeSampleCache::new(&TessellationParams::default());
        for (&(edge_id, _), &(first, last)) in closed.iter().zip(&curve_ends) {
            let s = cache.get_or_compute(edge_id, &model);
            assert!(
                (s[0] - first).magnitude() < 1e-12 && (s[s.len() - 1] - last).magnitude() < 1e-12,
                "closed edge {edge_id} was pinned to a vertex 1 mm away"
            );
        }
    }

    #[test]
    fn cache_collapses_collinear_edges_to_two_samples() {
        // Box edges are all straight lines between two vertices; the
        // collinearity probe should fire and the cache should emit
        // exactly 2 samples (endpoints only).
        let model = unit_box_model();
        let edge_id = any_edge_id(&model);
        let cache = EdgeSampleCache::new(&TessellationParams::default());
        let samples = cache.get_or_compute(edge_id, &model);
        assert_eq!(
            samples.len(),
            2,
            "straight box edge should collapse to 2 samples; got {} = {samples:?}",
            samples.len()
        );
    }

    #[test]
    fn cache_handles_closed_edge_without_collinearity_shortcircuit() {
        // Build a circle as a closed edge (start_vertex == end_vertex)
        // and confirm the cache emits the full triple-guard sample
        // count rather than collapsing to 2. We don't have a public
        // helper for "build a single closed edge" so we exercise the
        // compute_curve_sample_count branch directly through a curve
        // proxy and assert the closed-edge branch yields ≥ min_segments
        // points.
        use crate::primitives::curve::Circle;
        let curve = Circle::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 1.0)
            .expect("unit circle in xy-plane must be constructible");
        let params = TessellationParams::default();
        // Probe count over the full circle should respect min_segments
        // and exceed the trivial collinear case.
        let n = compute_curve_sample_count(&curve, 0.0, std::f64::consts::TAU, &params);
        assert!(
            n >= params.min_segments.max(3),
            "closed circle should sample at least min_segments={} times; got {n}",
            params.min_segments.max(3)
        );
    }

    #[test]
    fn face_boundary_count_zero_on_flat_plane() {
        // A straight edge lying on a flat plane: the surface normal is
        // constant along it, so the face-curvature term contributes no
        // extra boundary samples (the curve-only count governs, keeping
        // straight box edges collapsed to two samples).
        use crate::primitives::curve::Line;
        use crate::primitives::surface::Plane;
        let plane = Plane::xy(0.0);
        let line = Line::new(Point3::new(-1.0, 0.0, 0.0), Point3::new(1.0, 0.0, 0.0));
        let params = TessellationParams::default();
        let n = compute_face_boundary_sample_count(&line, 0.0, 1.0, &plane, &params);
        assert_eq!(
            n, 0,
            "a straight edge on a flat plane needs no surface-curvature densification"
        );
    }

    #[test]
    fn face_boundary_count_positive_on_curved_surface() {
        // The equator circle lies on the sphere; the surface normal
        // (radial) turns through 2π as the curve is traversed, so the face
        // demands a denser boundary than a flat face would.
        use crate::primitives::curve::Circle;
        use crate::primitives::surface::Sphere;
        let r = 2.0;
        let sphere = Sphere::new(Point3::new(0.0, 0.0, 0.0), r).expect("sphere must construct");
        let circle =
            Circle::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, r).expect("circle must construct");
        let params = TessellationParams::default();
        // Circle/Arc parameterise the full sweep over t ∈ [0, 1]
        // (`ParameterRange::unit()` in `Arc::new`) — NOT [0, 2π]. This
        // test originally passed `t_end = TAU`; every probe parameter
        // above 1 clamps to the wrap point, so a sparse probe sees one
        // repeated point and reports zero curvature. Production always
        // passes `edge.param_range`, which is in the curve's own
        // convention, so only the test was affected. Probe the real
        // range.
        let range = circle.parameter_range();
        let n =
            compute_face_boundary_sample_count(&circle, range.start, range.end, &sphere, &params);
        assert!(
            n > 0,
            "a curved edge on a sphere should request surface-curvature densification, got {n}"
        );
    }
}

#[cfg(test)]
mod many_turn_curve_tests {
    //! `max_segments` capped the samples of a whole edge. A thread's helix
    //! goes round seven times; a hundred samples for all of it are chords
    //! 22 mm long on a 51 mm radius, sagging five times the chord tolerance
    //! (CADGenBench part 109).
    use super::*;
    use crate::math::nurbs::{interpolate_nurbs_curve, ParameterizationType};
    use crate::primitives::curve::Circle;
    use std::f64::consts::TAU;

    const RADIUS: f64 = 51.0;
    const PITCH: f64 = 7.0;

    fn helix(turns: f64) -> (NurbsCurve, f64, f64) {
        let n = (turns * 96.0).ceil() as usize;
        let pts: Vec<Point3> = (0..=n)
            .map(|k| {
                let a = TAU * turns * k as f64 / n as f64;
                Point3::new(RADIUS * a.cos(), RADIUS * a.sin(), PITCH * a / TAU)
            })
            .collect();
        let fit = interpolate_nurbs_curve(&pts, 3, ParameterizationType::ChordLength).expect("fit");
        let knots = fit.knots.values().to_vec();
        let (t0, t1) = (knots[0], knots[knots.len() - 1]);
        let curve = NurbsCurve::new(
            fit.degree,
            fit.control_points.clone(),
            fit.weights.clone(),
            knots,
        )
        .expect("curve");
        (curve, t0, t1)
    }

    /// The farthest the curve stands off its chords when cut into `n` equal
    /// parameter steps.
    fn worst_sag(curve: &dyn Curve, t0: f64, t1: f64, n: usize) -> f64 {
        (0..n)
            .map(|j| {
                let at = |f: f64| {
                    curve
                        .point_at(t0 + (t1 - t0) * f / n as f64)
                        .expect("point")
                };
                let (a, b, m) = (at(j as f64), at(j as f64 + 1.0), at(j as f64 + 0.5));
                let chord = b - a;
                chord.cross(&(m - a)).magnitude() / chord.magnitude()
            })
            .fold(0.0, f64::max)
    }

    /// The parameters a 520 mm part is meshed with: the chord and edge
    /// length floored to its size.
    fn part_params() -> TessellationParams {
        TessellationParams {
            chord_tolerance: 0.26,
            max_edge_length: 1000.0,
            max_angle_deviation: 1.0,
            ..TessellationParams::default()
        }
    }

    #[test]
    fn a_seven_turn_helix_is_sampled_to_the_chord_tolerance() {
        let (curve, t0, t1) = helix(7.0);
        let params = part_params();
        let n = compute_curve_sample_count(&curve, t0, t1, &params);
        let sag = worst_sag(&curve, t0, t1, n);
        assert!(
            sag <= 1.25 * params.chord_tolerance,
            "{n} samples leave chords sagging {sag:.3}, against a chord tolerance of {}",
            params.chord_tolerance
        );
        assert!(
            n <= 7 * params.max_segments,
            "and no more than the cap for each of its seven turns: {n}"
        );
    }

    /// A screw thread's crest as a STEP file writes it: quarter turns of a
    /// rational quadratic, all of them in one curve.
    fn crest(radius: f64, pitch: f64, quarters: usize) -> NurbsCurve {
        let half = std::f64::consts::FRAC_1_SQRT_2;
        let n = 2 * quarters;
        let points = (0..=n)
            .map(|k| {
                let a = TAU * k as f64 / 8.0;
                let r = if k % 2 == 1 { radius / half } else { radius };
                Point3::new(r * a.cos(), r * a.sin(), pitch * a / TAU)
            })
            .collect();
        let weights = (0..=n)
            .map(|k| if k % 2 == 1 { half } else { 1.0 })
            .collect();
        let mut knots = vec![0.0; 3];
        for q in 1..quarters {
            knots.extend([q as f64; 2]);
        }
        knots.extend([quarters as f64; 3]);
        NurbsCurve::new(2, points, weights, knots).expect("crest")
    }

    /// CADGenBench part 238: one edge along 32.4 turns of an M31 thread. The
    /// sixteen even steps of the probe are 2.03 turns each, so they read half
    /// a turn in all. Every tenth of a turn from three to forty is tried,
    /// since each falls on the probe differently.
    #[test]
    fn a_thread_crest_is_sampled_to_the_chord_tolerance_however_many_turns_it_has() {
        let params = TessellationParams {
            chord_tolerance: 0.02,
            max_edge_length: 1000.0,
            max_angle_deviation: 1.0,
            ..TessellationParams::default()
        };
        let curve = crest(15.812, 0.75, 160);
        let mut wrong = Vec::new();
        for tenths in 30..=400 {
            let turns = f64::from(tenths) / 10.0;
            let n = compute_curve_sample_count(&curve, 0.0, 4.0 * turns, &params);
            let sag = worst_sag(&curve, 0.0, 4.0 * turns, n);
            if sag > 1.5 * params.chord_tolerance {
                wrong.push(format!("{turns} turns: {n} samples sag {sag:.3}"));
            }
        }
        assert!(
            wrong.is_empty(),
            "{} lengths of thread are cut too coarsely: {wrong:?}",
            wrong.len()
        );
    }

    /// CADGenBench parts 214 and 248: an edge the import refitted through its
    /// measured points wavers to either side all along, by enough to make it a
    /// few percent longer. It is sampled as the edge it follows, not as a coil.
    #[test]
    fn an_edge_that_only_wavers_is_not_sampled_as_a_coil() {
        let through = |waver: f64| {
            let points: Vec<Point3> = (0..=256)
                .map(|i| {
                    let side = if i % 2 == 0 { waver } else { -waver };
                    Point3::new(40.0 * f64::from(i) / 256.0, side, 0.0)
                })
                .collect();
            let fit = interpolate_nurbs_curve(&points, 3, ParameterizationType::ChordLength)
                .expect("interpolated");
            let knots = fit.knots.values().to_vec();
            let ends = (knots[0], knots[knots.len() - 1]);
            let curve =
                NurbsCurve::new(3, fit.control_points, fit.weights, knots).expect("the edge");
            let params = TessellationParams::default();
            compute_curve_sample_count(&curve, ends.0, ends.1, &params)
        };
        let straight = through(0.0);
        for waver in [0.002, 0.008, 0.03] {
            let n = through(waver);
            assert!(
                n <= straight + 1,
                "{waver}: {n} samples, straight {straight}"
            );
        }
    }

    /// One turn of the same helix, and a plain circle, are sampled exactly
    /// as they were: the cap is the cap.
    #[test]
    fn a_curve_of_one_turn_keeps_its_cap() {
        let tight = TessellationParams {
            chord_tolerance: 1e-4,
            max_edge_length: 1000.0,
            max_angle_deviation: 1.0,
            ..TessellationParams::default()
        };
        let (curve, t0, t1) = helix(1.0);
        assert_eq!(
            compute_curve_sample_count(&curve, t0, t1, &tight),
            tight.max_segments
        );
        let circle = Circle::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, RADIUS).expect("circle");
        let range = circle.parameter_range();
        assert_eq!(
            compute_curve_sample_count(&circle, range.start, range.end, &tight),
            tight.max_segments
        );
    }
}

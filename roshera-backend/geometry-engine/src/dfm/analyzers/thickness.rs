//! `pair_thickness` — wall thickness between two OPPOSING B-Rep faces that
//! provably bound the same slab of material (spec §3.1 / §3.2 `fdm.min_wall`).
//!
//! ## The hard part is pairing, not distance
//!
//! Measuring a distance between two faces is trivial; measuring the
//! distance between two faces that do NOT actually bound a wall is the
//! exact "kernel can lie" defect this analyzer exists to prevent — the
//! same silent-wrong-answer class S2's draft-angle V-shape bug belongs to.
//! A "wall pair" is defined precisely below for the two surface-kind
//! combinations this slice supports; every other combination is an honest
//! refusal, never a nearest-face guess.
//!
//! ### Parallel plane pair
//!
//! Two PLANE faces `(A, B)` form a wall pair iff:
//!
//! 1. **Opposing outward normals through material**: `n_A · n_B ≈ -1`,
//!    where `n = face.orientation.sign() * plane.normal` is the face's
//!    OUTWARD normal (the same convention `orientation.rs` derives from
//!    `FaceOrientation::sign()` — see that module's docs). Two faces
//!    facing the SAME way (e.g. two top faces at different heights, both
//!    `n = +Z`) are never a pair: their material does not sit between
//!    them, it sits on the SAME side of both.
//! 2. **Positive separation**: `d = (originB − originA) · n_A > 0` (up to
//!    a tight epsilon) — coincident planes are not a wall.
//! 3. **Overlapping trimmed regions, projected along the shared normal**
//!    — see "The conservative-refusal line" below for exactly how much of
//!    this is proven exactly versus refused.
//!
//! `thickness = d` (exact, since it is a plain linear separation between
//! two planes with a shared normal direction — no approximation needed
//! once (1)-(3) hold).
//!
//! ### Coaxial cylinder pair (bore wall)
//!
//! Two CYLINDER faces `(A, B)` form a wall pair iff:
//!
//! 1. **Same axis LINE**: their axis directions are parallel
//!    (`|axis_A · axis_B| ≈ 1`) AND colinear — the perpendicular offset
//!    between the two axis lines (`(originB − originA)` minus its
//!    component along `axis_A`) is ≈ 0. This is a floating-point
//!    ROUND-OFF tolerance (`CYLINDER_AXIS_COLINEAR_TOL`), not a physical
//!    fit tolerance: two cylinders sharing a nominal axis by construction
//!    are expected to be numerically identical up to a few ULPs, and this
//!    analyzer does not attempt to reason about a deliberately-eccentric
//!    bore (that is a different, harder question this slice does not
//!    answer).
//! 2. **Opposing radial orientation**: `face.orientation.sign()` differs
//!    in sign between the two faces. A cylinder's carrier `normal` (from
//!    `Cylinder::evaluate_full`) is always the geometric radial direction
//!    pointing AWAY from the axis; `face.orientation.sign() == +1`
//!    (`Forward`) therefore means the face's OUTWARD normal points away
//!    from the axis — material is INSIDE (a shaft/boss's outer surface).
//!    `sign == -1` (`Backward`) means the outward normal points TOWARD the
//!    axis — material is OUTSIDE (a bore/hole's wall, void toward the
//!    axis). A wall pair needs one of each: `sign_A * sign_B < 0`. Two
//!    faces with the SAME sign (both outer, or both inner) never bound a
//!    single annulus of material between them.
//! 3. **Distinct radii** (`|r_A − r_B| > 0`, an equal-radius pair is
//!    degenerate — the same surface, not a wall) and **overlapping
//!    TRIMMED axial extents** — see below.
//!
//! `thickness = |r_A − r_B|` exactly.
//!
//! ## The conservative-refusal line (read this before touching the overlap
//! logic)
//!
//! Exact overlap of two arbitrary trimmed loops is hard; this analyzer
//! computes it EXACTLY only for the shapes it can, and REFUSES — never
//! guesses — everywhere else. The line sits at exactly these points:
//!
//! - **Planar loops**: [`rectangle_from_outer_loop`] classifies a face's
//!   outer loop as an exact axis-aligned-in-its-own-plane RECTANGLE only
//!   when it has exactly 4 straight (`Line`) edges, no inner loops, and
//!   consecutive edges meet at a right angle (which — combined with
//!   closure — forces a true rectangle, not just any quadrilateral).
//!   When BOTH faces of a candidate pair classify this way AND their
//!   in-plane axes align (parallel edge directions, checked by
//!   [`rectangles_axis_aligned`]), the overlap of the two projected
//!   rectangles is computed EXACTLY (`try_plane_pair`'s first branch) —
//!   this is the only path that can produce a plane [`FacePair`].
//!   Otherwise (non-rectangular loop, an inner loop, a curved boundary
//!   edge, or two rectangles whose edges are NOT parallel to a shared
//!   frame), this analyzer falls back to a NECESSARY-ONLY bound: the raw
//!   axis-aligned bounding box of every straight-edge vertex, projected
//!   into a canonical frame perpendicular to the shared normal
//!   ([`canonical_planar_extent`]). This bound can PROVE absence (if the
//!   loose boxes don't even overlap, the exact regions provably don't
//!   either — a `Pair` is never in question, so this is safe to skip
//!   silently), but it can never prove PRESENCE (an overlapping loose box
//!   says nothing about whether the exact shapes actually overlap) — when
//!   it overlaps, or when even this loose bound cannot be computed (a
//!   curved boundary edge), the analyzer reports `Unverifiable` for BOTH
//!   candidate faces rather than fabricate a pair. This is exactly the
//!   spec's instruction: axis-aligned bounds as a NECESSARY condition,
//!   exact computation for the shapes this slice supports, honest refusal
//!   everywhere the necessary condition is met but the exact answer is not
//!   provable.
//! - **Cylindrical (axial) extents**: [`axial_extent`] derives a face's
//!   occupied axial range the same way `orientation.rs` derives an
//!   angular range — from the OUTER LOOP's boundary, never the carrier
//!   surface's own (possibly stale, post-boolean) `height_limits` — by
//!   reading every boundary edge: a `Line` contributes its two endpoints'
//!   projections onto the axis; an `Arc` contributes a single projected
//!   value (its center's axial position) ONLY when the arc's own plane is
//!   perpendicular to the axis (an actual rim, checked via the same
//!   `RIM_PERPENDICULAR_TOL` `orientation.rs` uses for the analogous
//!   angular case) — any other boundary curve (a non-rim arc, a NURBS
//!   intersection curve, an inner loop) makes the axial extent
//!   unreconstructable in closed form, and the pair refuses (both faces)
//!   rather than trust the carrier's own limits.
//!
//! ## Multiplicity
//!
//! One face may participate in MULTIPLE pairs (e.g. a U-channel's outer
//! face pairs with two separate inner faces). [`pair_thickness`] performs
//! an exhaustive pairwise check over every candidate face and returns every
//! proven pair — a face is never excluded from a second pair because it
//! already matched a first one.
//!
//! ## Named v1 non-goals (absence ≠ oversight)
//!
//! - Circular/annular PLANAR loops (a full-disk face) are not classified
//!   exactly — only straight-edged rectangles are. A circular planar loop
//!   falls through to the necessary-only bound above (or an immediate
//!   refusal if it has a curved boundary edge and the rectangle
//!   classification already failed).
//! - Rotated (non-axis-aligned-to-each-other) rectangle pairs are not
//!   resolved exactly — `rectangles_axis_aligned` refuses them to the
//!   necessary-only fallback.
//! - Cone/Sphere/Torus/BSpline/Offset/Ruled/SurfaceOfRevolution faces
//!   are unconditionally `Unverifiable{UnsupportedSurface}` — this
//!   analyzer never attempts to pair them.
//!
//! ## Freeform pairs (freeform spec F4) — the refusal line, stated as
//! exactly as S3's
//!
//! Non-rational NURBS faces are no longer blanket-refused. A freeform
//! face CLASSIFIES as a pairing candidate iff (a) its trim is PROVEN to
//! cover the full carrier domain
//! ([`crate::dfm::analyzers::orientation::freeform_trim_covers_full_patch`] —
//! exact isoline matching, never a tolerance), and (b) its whole-face
//! OUTWARD normals fit a proper proven cone
//! ([`crate::math::enclosure::refine`]); each failure refuses BY NAME at
//! classification time, so a freeform wall can never be silently
//! invisible to `fdm.min_wall`.
//!
//! A candidate PAIR of freeform faces then has exactly three outcomes
//! (`try_freeform_pair`, each proven): a **proven pair** — opposing
//! cone-halfspaces, a sign-definite projection-hull separation interval
//! (the bounded thickness), and winding-proven footprint overlap (the
//! `math::enclosure` T7 theorem); **proven absence** — outer projection
//! hulls disjoint; or an **ambiguous refusal of BOTH faces**, named.
//! Freeform-vs-plane candidates can only be proven ABSENT (never-opposing
//! cone, or disjoint projections) — a surviving candidate refuses both
//! faces; freeform-vs-cylinder always refuses both. Known honest
//! limitations, stated not hidden: (1) freeform faces are never measured
//! against flat or round ones; (2) proven pairs
//! require T7's band-separation construction, so patches whose projected
//! boundary bands overlap (heavily curled walls) refuse rather than
//! pair; (3) the thickness enclosure is the hull-separation interval,
//! which brackets every point-to-point wall separation but is wider than
//! the true minimum's tight enclosure. That interval is NOT a thickness: a
//! rule must decide with both ends (`packs::common::fold_wall_pairs`).
//!
//! ## Everything else between flat and round faces
//!
//! A flat face beside a hole, two holes side by side or crossing, a hole
//! near a round rim, two flat faces at an angle: [`super::webs`]. No pair of
//! flat or round faces is skipped without a proof there or here.

use std::collections::BTreeMap;

use crate::dfm::analyzers::face_region::FaceRegion;
use crate::dfm::analyzers::orientation::{
    freeform_trim_covers_full_patch, to_surface_kind, RIM_PERPENDICULAR_TOL,
};
use crate::dfm::analyzers::webs::{coaxial_walls_overlap, webs, WebFace};
use crate::dfm::report::{
    Derivation, DfmError, DfmValue, FaceRef, SurfaceKind, UnverifiableReason,
};
use crate::math::enclosure::{
    footprint_inner_rectangle, footprint_outer_rectangle, patch_projection_interval, refine,
    RefineBudget,
};
use crate::math::nurbs::NurbsSurface;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::CurveStore;
use crate::primitives::curve::{Arc, Line};
use crate::primitives::edge::EdgeStore;
use crate::primitives::face::{Face, FaceId, FaceStore};
use crate::primitives::r#loop::LoopStore;
use crate::primitives::surface::{Cylinder, GeneralNurbsSurface, Plane, SurfaceStore, SurfaceType};

/// One proven wall pair (spec §3.1): two faces whose separation is exact
/// (see module docs for the pairing definitions). `face_a < face_b`
/// always (ascending, analyzer-defined order — mirrors
/// `orientation.rs`/`fdm.rs`'s witness-ordering convention).
#[derive(Debug, Clone, PartialEq)]
pub struct FacePair {
    pub face_a: FaceId,
    pub face_b: FaceId,
    pub thickness: DfmValue,
    pub kind: PairKind,
    /// [`PairKind::Taper`] only: nothing between the two faces is thicker.
    pub widest: Option<f64>,
}

/// What sort of wall a pair of faces holds. Rules about a part's general
/// thickness (a sheet's gauge, a casting's heaviest section) read sections
/// and tapers; a web beside a hole says nothing about either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairKind {
    /// Parallel planes or coaxial walls (or two freeform skins): one
    /// thickness all over.
    Section,
    /// Two flat faces at an angle: `thickness` is the thinnest place.
    Taper,
    /// Material between a hole and a face, or two holes
    /// ([`super::webs`]): `thickness` is the thinnest place.
    Web,
}

/// Two faces that may hold a wall between them. It is proven to be no
/// thinner than `at_least`; whether it exists, or how thick it is, is not.
#[derive(Debug, Clone, PartialEq)]
pub struct PossibleWall {
    pub face_a: FaceId,
    pub face_b: FaceId,
    pub at_least: f64,
    pub kind: PairKind,
    /// As [`FacePair::widest`].
    pub widest: Option<f64>,
    pub why: String,
}

/// A candidate wall face whose participation in ANY wall pair could not
/// be established exactly (module docs: "the conservative-refusal line").
/// Not itself a Pass/Violation decision — a rule (e.g. `fdm.min_wall`)
/// folds this into the pack-level honesty theorem.
#[derive(Debug, Clone, PartialEq)]
pub struct UnpairedRegion {
    pub face: FaceRef,
    pub reason: UnverifiableReason,
}

/// The full result of one `pair_thickness` call: every proven pair, plus
/// every face that could not be resolved into a definite yes/no (spec §4:
/// a refusal is a value, never an error — [`DfmError`] is reserved for
/// malformed input such as a dangling face reference).
#[derive(Debug, Clone, PartialEq)]
pub struct PairThicknessOutcome {
    pub pairs: Vec<FacePair>,
    pub possible: Vec<PossibleWall>,
    pub unverifiable: Vec<UnpairedRegion>,
}

/// A candidate face's pairing-relevant geometry, classified once up front
/// so the O(n²) pairwise scan below never re-touches the B-Rep stores for
/// data that does not depend on the OTHER face in a candidate pair.
enum Classified {
    Plane {
        /// The face's OUTWARD normal (`face.orientation.sign() *
        /// plane.normal`), unit length.
        normal: Vector3,
        /// Any point on the plane (its stored origin) — enough to derive
        /// the signed separation between two parallel planes.
        offset_point: Point3,
    },
    Cylinder {
        axis_point: Point3,
        axis_dir: Vector3,
        radius: f64,
        /// `face.orientation.sign()` — see module docs' "opposing radial
        /// orientation" for what `+1`/`-1` mean physically.
        sign: f64,
    },
    /// Freeform F4: a non-rational NURBS face whose trim is PROVEN to
    /// cover its full carrier domain and whose OUTWARD normals are
    /// enclosed in a proper cone (`axis_out`, `half_angle`). The
    /// pairwise phase proves pairs from cone-halfspace opposition, a
    /// projection-hull separation interval, and winding-proven footprint
    /// overlap — see `try_freeform_pair` for the exact conditions and the
    /// documented refusal line.
    Freeform {
        axis_out: Vector3,
        half_angle: f64,
        refinement_depth: usize,
        converged: bool,
    },
    /// Cone/Sphere/Torus/BSpline/Offset/Ruled/SurfaceOfRevolution — and
    /// NURBS faces the freeform arm refused (rational, unprovable trim,
    /// unboundable normals) — this analyzer never attempts to pair these.
    /// Already recorded in the caller's `unverifiable` map at
    /// classification time.
    Unsupported,
}

/// An exact axis-aligned (in its OWN plane, relative to its own edges — not
/// necessarily aligned to global axes) rectangle, derived from a face's
/// outer loop by [`rectangle_from_outer_loop`]. `origin` is one corner;
/// `u_dir`/`v_dir` are the two (unit, perpendicular) edge directions out of
/// that corner; the rectangle occupies `[0, s_len] × [0, t_len]` in that
/// local frame.
#[derive(Debug, Clone, Copy)]
pub(super) struct RectangleShape {
    pub(super) origin: Point3,
    pub(super) u_dir: Vector3,
    pub(super) v_dir: Vector3,
    pub(super) s_len: f64,
    pub(super) t_len: f64,
}

// ---- Tolerances (each documented at its use site in the module docs
// above; restated here as the single source of the literal value) ----

/// Two candidate wall faces' outward normals dot to `-1` within this to
/// count as "opposing" (module docs, parallel-plane pair condition 1).
const NORMAL_OPPOSING_TOL: f64 = 1e-9;
/// Minimum separation between two parallel candidate planes to count as a
/// real (non-coincident) wall.
const SEPARATION_EPS: f64 = 1e-9;
/// Minimum positive 1D overlap length (in either projected axis, or along
/// a cylinder pair's shared axis) to count as "material shared" rather
/// than floating-point noise at a touching boundary.
const OVERLAP_EPS: f64 = 1e-9;
/// Two rectangles' in-plane edge directions must dot to `±1` within this
/// tolerance to be treated as sharing a common frame (module docs: the
/// EXACT rectangle-overlap path only fires when this holds).
const AXES_ALIGN_TOL: f64 = 1e-6;
/// Vertices closer than this count as the same point when walking a
/// candidate rectangle's edge cycle.
const VERTEX_COINCIDENT_TOL: f64 = 1e-9;
/// Consecutive rectangle-candidate edges must dot to (near) zero, scaled
/// by their lengths, to count as a right angle.
const RIGHT_ANGLE_REL_TOL: f64 = 1e-9;
/// Opposite sides of a rectangle candidate must match in length within
/// this relative tolerance.
const SIDE_LENGTH_REL_TOL: f64 = 1e-6;
/// Two cylinder axis directions must dot to `±1` within this to count as
/// parallel.
const CYLINDER_AXIS_PARALLEL_TOL: f64 = 1e-9;
/// The perpendicular offset between two (parallel) cylinder axis LINES
/// must be below this to count as colinear — a floating-point round-off
/// tolerance, not a physical fit tolerance (module docs).
const CYLINDER_AXIS_COLINEAR_TOL: f64 = 1e-6;
/// Two cylinder radii must differ by more than this to count as a real
/// (non-degenerate) bore/shaft pair.
const RADIUS_DISTINCT_EPS: f64 = 1e-9;
/// Freeform F4: the cone-tightening target the classification-time
/// `refine` aims for (a proper cone of any width still classifies; a
/// tighter cone makes the pair conditions decidable more often).
const FREEFORM_CONE_TARGET_RAD: f64 = 0.35;
/// Freeform F4: fp guard margin on the cone-halfspace comparisons (the
/// cone half-angles already carry their own proven slack; this only
/// guards the final comparison's rounding).
const FREEFORM_HALFSPACE_MARGIN_RAD: f64 = 1e-9;

/// Derive a canonical, deterministic in-plane `(u, v)` orthonormal basis
/// perpendicular to `normal` — used ONLY by the necessary-only fallback
/// bound (module docs), never by the exact rectangle path (which derives
/// its own basis from the rectangle's real edges).
fn canonical_in_plane_basis(normal: Vector3) -> (Vector3, Vector3) {
    let u = normal.perpendicular();
    let v = normal.cross(&u);
    (u, v)
}

/// Classify a face's outer loop as an exact rectangle (module docs: "the
/// conservative-refusal line"). Returns `None` (never a fabricated shape)
/// when the loop is not exactly 4 straight edges forming a closed
/// rectangle, when it has an inner loop, or when any referenced
/// edge/curve/vertex fails to resolve.
///
/// `pub(super)` (not private) since S5:
/// [`crate::dfm::analyzers::internal_voids`] reuses this EXACT
/// classification for its own all-planar-rectangular-faces exact-volume
/// path, rather than re-deriving the same 4-edge/right-angle walk a
/// second time (the no-copies discipline — same promotion precedent as
/// [`axial_extent`]'s S4 reuse by `bore.rs`).
pub(super) fn rectangle_from_outer_loop(
    face: &Face,
    loop_store: &LoopStore,
    edge_store: &EdgeStore,
    curve_store: &CurveStore,
) -> Option<RectangleShape> {
    if !face.inner_loops.is_empty() {
        return None;
    }
    let outer = loop_store.get(face.outer_loop)?;
    if outer.edges.len() != 4 {
        return None;
    }

    let mut segments: Vec<(Point3, Point3)> = Vec::with_capacity(4);
    for &edge_id in &outer.edges {
        let edge = edge_store.get(edge_id)?;
        let curve = curve_store.get(edge.curve_id)?;
        let line = curve.as_any().downcast_ref::<Line>()?;
        segments.push((line.start, line.end));
    }

    let close = |a: Point3, b: Point3| (a - b).magnitude() < VERTEX_COINCIDENT_TOL;

    // Walk the cycle starting from segments[0] — the stored edge ORDER is
    // not assumed to already be a traversal-consistent cycle (this
    // module builds its own fixtures the same way `orientation.rs`'s test
    // module does, from a bare `Vec` of curves; the walk below is robust
    // to whatever order the caller's edges happen to be stored in).
    let mut used = [true, false, false, false];
    let (start, mut current) = segments[0];
    let mut verts = vec![start, current];
    for _ in 0..2 {
        let mut advanced = false;
        for (idx, &(p, q)) in segments.iter().enumerate() {
            if used[idx] {
                continue;
            }
            if close(p, current) {
                current = q;
                used[idx] = true;
                verts.push(current);
                advanced = true;
                break;
            } else if close(q, current) {
                current = p;
                used[idx] = true;
                verts.push(current);
                advanced = true;
                break;
            }
        }
        if !advanced {
            return None;
        }
    }
    let last_idx = (0..4).find(|&i| !used[i])?;
    let (p, q) = segments[last_idx];
    let closes = (close(p, current) && close(q, start)) || (close(q, current) && close(p, start));
    if !closes {
        return None;
    }
    if verts.len() != 4 {
        return None;
    }

    let v0 = verts[0];
    let v1 = verts[1];
    let v2 = verts[2];
    let v3 = verts[3];

    let e0 = v1 - v0;
    let e1 = v2 - v1;
    let e2 = v3 - v2;
    let e3 = v0 - v3;

    let len0 = e0.magnitude();
    let len1 = e1.magnitude();
    if len0 < VERTEX_COINCIDENT_TOL || len1 < VERTEX_COINCIDENT_TOL {
        return None;
    }

    let right_angle = |a: Vector3, b: Vector3| {
        let scale = (a.magnitude() * b.magnitude()).max(1.0);
        a.dot(&b).abs() < RIGHT_ANGLE_REL_TOL * scale
    };
    if !right_angle(e0, e1) || !right_angle(e1, e2) || !right_angle(e2, e3) {
        return None;
    }
    if (e2.magnitude() - len0).abs() > SIDE_LENGTH_REL_TOL * len0.max(1.0) {
        return None;
    }
    if (e3.magnitude() - len1).abs() > SIDE_LENGTH_REL_TOL * len1.max(1.0) {
        return None;
    }

    let u_dir = e0.normalize().ok()?;
    let v_dir = e1.normalize().ok()?;

    Some(RectangleShape {
        origin: v0,
        u_dir,
        v_dir,
        s_len: len0,
        t_len: len1,
    })
}

/// Whether two rectangle candidates share a common in-plane frame (module
/// docs: only then is the EXACT overlap path taken).
fn rectangles_axis_aligned(a: &RectangleShape, b: &RectangleShape) -> bool {
    let uu = a.u_dir.dot(&b.u_dir).abs();
    let uv = a.u_dir.dot(&b.v_dir).abs();
    (uu - 1.0).abs() < AXES_ALIGN_TOL || (uv - 1.0).abs() < AXES_ALIGN_TOL
}

/// The NECESSARY-ONLY fallback bound (module docs): the raw axis-aligned
/// bounding box, in the caller-supplied canonical `(u_dir, v_dir)` frame,
/// of every straight-edge vertex on `face`'s outer loop. Returns `None`
/// (never a fabricated bound) if the face has an inner loop, an empty
/// outer loop, or any boundary edge that is not a `Line` — a curved
/// boundary's true extent is not conservatively bounded in v1 (module
/// docs' named non-goal).
fn canonical_planar_extent(
    face: &Face,
    loop_store: &LoopStore,
    edge_store: &EdgeStore,
    curve_store: &CurveStore,
    origin: Point3,
    u_dir: Vector3,
    v_dir: Vector3,
) -> Option<(f64, f64, f64, f64)> {
    if !face.inner_loops.is_empty() {
        return None;
    }
    let outer = loop_store.get(face.outer_loop)?;
    if outer.edges.is_empty() {
        return None;
    }

    let mut s_min = f64::INFINITY;
    let mut s_max = f64::NEG_INFINITY;
    let mut t_min = f64::INFINITY;
    let mut t_max = f64::NEG_INFINITY;
    for &edge_id in &outer.edges {
        let edge = edge_store.get(edge_id)?;
        let curve = curve_store.get(edge.curve_id)?;
        let line = curve.as_any().downcast_ref::<Line>()?;
        for p in [line.start, line.end] {
            let rel = p - origin;
            let s = rel.dot(&u_dir);
            let t = rel.dot(&v_dir);
            s_min = s_min.min(s);
            s_max = s_max.max(s);
            t_min = t_min.min(t);
            t_max = t_max.max(t);
        }
    }
    Some((s_min, s_max, t_min, t_max))
}

/// Record BOTH faces of a candidate pair whose exact overlap could not be
/// established (module docs' conservative-refusal line) — never just one,
/// since neither face alone is "the" problem.
fn mark_ambiguous_pair(
    face_i: FaceId,
    face_j: FaceId,
    unverifiable: &mut BTreeMap<FaceId, UnverifiableReason>,
) {
    let detail = format!(
        "candidate wall pair (faces {face_i}, {face_j}): projected bounds overlap (or cannot \
         be bounded conservatively) but the loop shape/alignment does not admit an exact \
         overlap determination in v1 (only axis-aligned rectangle pairs are computed exactly)"
    );
    unverifiable
        .entry(face_i)
        .or_insert_with(|| UnverifiableReason::UnsupportedTopology {
            detail: detail.clone(),
        });
    unverifiable
        .entry(face_j)
        .or_insert_with(|| UnverifiableReason::UnsupportedTopology { detail });
}

/// Attempt to pair two PLANE-kind candidate faces (module docs: "Parallel
/// plane pair"). Pushes a [`FacePair`] on success, marks both faces
/// ambiguous via [`mark_ambiguous_pair`] when the pairing predicate holds
/// but exact overlap cannot be proven, and does nothing (no pair, no
/// refusal) when the coarse predicate itself proves the faces are NOT a
/// pair (non-opposing normals, coincident planes, or a proven non-
/// overlap).
#[allow(clippy::too_many_arguments)]
/// Every edge of `face` (outer + inner loops) as five points sampled at
/// `t ∈ {0, ¼, ½, ¾, 1}`, projected onto the plane `(o, n)` — or `None`
/// when a loop is missing or an edge is not a `Line`/`Arc`/`Circle`. Five
/// points pin a line segment or a circular arc in the plane exactly (three
/// already determine the circle, the rest its extent and direction).
fn projected_edge_samples(
    face: &Face,
    n: Vector3,
    o: Point3,
    loop_store: &LoopStore,
    edge_store: &EdgeStore,
    curve_store: &CurveStore,
) -> Option<(usize, Vec<[Point3; 5]>)> {
    let mut loops = vec![face.outer_loop];
    loops.extend_from_slice(&face.inner_loops);
    let mut out = Vec::new();
    for lid in &loops {
        let lp = loop_store.get(*lid)?;
        for &eid in &lp.edges {
            let edge = edge_store.get(eid)?;
            let curve = curve_store.get(edge.curve_id)?;
            let any = curve.as_any();
            if any.downcast_ref::<Line>().is_none()
                && any.downcast_ref::<Arc>().is_none()
                && any
                    .downcast_ref::<crate::primitives::curve::Circle>()
                    .is_none()
            {
                return None;
            }
            let mut pts = [Point3::new(0.0, 0.0, 0.0); 5];
            for (k, slot) in pts.iter_mut().enumerate() {
                let p = edge.evaluate(k as f64 / 4.0, curve_store).ok()?;
                *slot = p - n * (p - o).dot(&n);
            }
            out.push(pts);
        }
    }
    Some((loops.len(), out))
}

/// The two faces' trimmed boundaries project onto the same curves (see
/// `try_plane_pair`'s congruent arm). Each edge must match exactly one
/// edge of the other face, in either direction, every sample within a
/// round-off tolerance scaled by the part size.
fn congruent_projected_loops(
    face_i: &Face,
    face_j: &Face,
    n: Vector3,
    o: Point3,
    loop_store: &LoopStore,
    edge_store: &EdgeStore,
    curve_store: &CurveStore,
) -> bool {
    let (Some((li, ei)), Some((lj, ej))) = (
        projected_edge_samples(face_i, n, o, loop_store, edge_store, curve_store),
        projected_edge_samples(face_j, n, o, loop_store, edge_store, curve_store),
    ) else {
        return false;
    };
    if li != lj || ei.len() != ej.len() || ei.is_empty() {
        return false;
    }
    let scale = ei.iter().flat_map(|s| s.iter()).fold(1.0f64, |m, p| {
        m.max(p.x.abs()).max(p.y.abs()).max(p.z.abs())
    });
    let tol = 1e-9 * scale;
    let same = |a: &[Point3; 5], b: &[Point3; 5]| {
        let fwd = a
            .iter()
            .zip(b.iter())
            .all(|(p, q)| (*p - *q).magnitude() <= tol);
        fwd || a
            .iter()
            .zip(b.iter().rev())
            .all(|(p, q)| (*p - *q).magnitude() <= tol)
    };
    let mut used = vec![false; ej.len()];
    for a in &ei {
        let Some(k) = (0..ej.len()).find(|&k| !used[k] && same(a, &ej[k])) else {
            return false;
        };
        used[k] = true;
    }
    true
}

/// The convex hull (counter-clockwise, collinear points dropped) of a
/// planar face's boundary vertices in the basis `(u, v)`, or `None` when
/// the face has an inner loop, a non-`Line` edge, or a vertex strictly
/// inside the hull (a non-convex outline: its region is not its hull).
fn convex_outline(
    face: &Face,
    u: Vector3,
    v: Vector3,
    loop_store: &LoopStore,
    edge_store: &EdgeStore,
    curve_store: &CurveStore,
) -> Option<Vec<(f64, f64)>> {
    if !face.inner_loops.is_empty() {
        return None;
    }
    let lp = loop_store.get(face.outer_loop)?;
    let mut pts: Vec<(f64, f64)> = Vec::new();
    for &eid in &lp.edges {
        let edge = edge_store.get(eid)?;
        let line = curve_store
            .get(edge.curve_id)?
            .as_any()
            .downcast_ref::<Line>()?;
        for p in [line.start, line.end] {
            pts.push((p.dot(&u), p.dot(&v)));
        }
    }
    let scale = pts
        .iter()
        .fold(1.0f64, |m, p| m.max(p.0.abs()).max(p.1.abs()));
    let eps = 1e-9 * scale;
    pts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    pts.dedup_by(|a, b| (a.0 - b.0).abs() <= eps && (a.1 - b.1).abs() <= eps);
    if pts.len() < 3 {
        return None;
    }
    let cross = |o: (f64, f64), a: (f64, f64), b: (f64, f64)| {
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    };
    // Andrew's monotone chain; drop collinear points.
    let mut hull: Vec<(f64, f64)> = Vec::new();
    for pass in 0..2 {
        let start = hull.len();
        let iter: Box<dyn Iterator<Item = &(f64, f64)>> = if pass == 0 {
            Box::new(pts.iter())
        } else {
            Box::new(pts.iter().rev())
        };
        for &p in iter {
            while hull.len() >= start + 2
                && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= eps * scale
            {
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
    }
    if hull.len() < 3 {
        return None;
    }
    // Convexity of the FACE: no vertex strictly inside the hull.
    for &p in &pts {
        let inside =
            (0..hull.len()).all(|k| cross(hull[k], hull[(k + 1) % hull.len()], p) > eps * scale);
        if inside {
            return None;
        }
    }
    Some(hull)
}

/// Exact interior-overlap of two convex planar faces projected along `n`
/// (`Some(true)` overlap of positive area, `Some(false)` proven disjoint or
/// touching only), or `None` when either face is not a convex polygon.
fn convex_overlap(
    face_i: &Face,
    face_j: &Face,
    n: Vector3,
    loop_store: &LoopStore,
    edge_store: &EdgeStore,
    curve_store: &CurveStore,
) -> Option<bool> {
    let (u, v) = canonical_in_plane_basis(n);
    let a = convex_outline(face_i, u, v, loop_store, edge_store, curve_store)?;
    let b = convex_outline(face_j, u, v, loop_store, edge_store, curve_store)?;
    for poly in [&a, &b] {
        for k in 0..poly.len() {
            let (p, q) = (poly[k], poly[(k + 1) % poly.len()]);
            let axis = (-(q.1 - p.1), q.0 - p.0);
            let proj = |s: &[(f64, f64)]| {
                s.iter()
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| {
                        let d = x.0 * axis.0 + x.1 * axis.1;
                        (lo.min(d), hi.max(d))
                    })
            };
            let (alo, ahi) = proj(&a);
            let (blo, bhi) = proj(&b);
            let len = (axis.0 * axis.0 + axis.1 * axis.1).sqrt();
            // Overlap along a unit axis, compared with the rectangle arm's
            // own OVERLAP_EPS.
            if (ahi.min(bhi) - alo.max(blo)) / len.max(1e-300) <= OVERLAP_EPS {
                return Some(false);
            }
        }
    }
    Some(true)
}

fn try_plane_pair(
    face_i: FaceId,
    n_i: Vector3,
    o_i: Point3,
    face_j: FaceId,
    n_j: Vector3,
    o_j: Point3,
    face_store: &FaceStore,
    loop_store: &LoopStore,
    edge_store: &EdgeStore,
    curve_store: &CurveStore,
    pairs: &mut Vec<FacePair>,
    unverifiable: &mut BTreeMap<FaceId, UnverifiableReason>,
) -> Result<(), DfmError> {
    if (n_i.dot(&n_j) + 1.0).abs() > NORMAL_OPPOSING_TOL {
        return Ok(()); // not opposing -- proven non-candidate, no ambiguity
    }
    let separation = (o_j - o_i).dot(&n_i);
    // MATERIAL SIDE (DFM audit 2026-11-22). With OUTWARD normals the
    // material lies BEHIND each face, so a wall has face j behind face i:
    // `(o_j − o_i)·n_i < 0` (a box: top n=+Z at z=10, bottom at z=−10 →
    // −20). A POSITIVE separation is two faces looking at each other ACROSS
    // A VOID — a slot's or window's two walls — which is a gap, never a
    // wall. Taking `|separation|` (the S3 code) paired every such gap as a
    // wall: a 0.5 mm slot read as a fabricated 0.5 mm thin wall.
    if separation >= -SEPARATION_EPS {
        return Ok(()); // a gap across void, or coincident planes -- not a wall
    }
    let thickness_value = -separation;

    let face_i_ref = face_store
        .get(face_i)
        .ok_or(DfmError::DanglingFaceRef { face: face_i })?;
    let face_j_ref = face_store
        .get(face_j)
        .ok_or(DfmError::DanglingFaceRef { face: face_j })?;

    let rect_i = rectangle_from_outer_loop(face_i_ref, loop_store, edge_store, curve_store);
    let rect_j = rectangle_from_outer_loop(face_j_ref, loop_store, edge_store, curve_store);

    if let (Some(ri), Some(rj)) = (rect_i, rect_j) {
        if rectangles_axis_aligned(&ri, &rj) {
            let corners_b = [
                rj.origin,
                rj.origin + rj.u_dir * rj.s_len,
                rj.origin + rj.u_dir * rj.s_len + rj.v_dir * rj.t_len,
                rj.origin + rj.v_dir * rj.t_len,
            ];
            let mut s_min = f64::INFINITY;
            let mut s_max = f64::NEG_INFINITY;
            let mut t_min = f64::INFINITY;
            let mut t_max = f64::NEG_INFINITY;
            for c in corners_b {
                let rel = c - ri.origin;
                let s = rel.dot(&ri.u_dir);
                let t = rel.dot(&ri.v_dir);
                s_min = s_min.min(s);
                s_max = s_max.max(s);
                t_min = t_min.min(t);
                t_max = t_max.max(t);
            }
            let overlap_s = ri.s_len.min(s_max) - 0f64.max(s_min);
            let overlap_t = ri.t_len.min(t_max) - 0f64.max(t_min);
            if overlap_s > OVERLAP_EPS && overlap_t > OVERLAP_EPS {
                pairs.push(FacePair {
                    face_a: face_i.min(face_j),
                    face_b: face_i.max(face_j),
                    thickness: DfmValue::new(
                        thickness_value,
                        Derivation::Analytic {
                            surface_type: SurfaceKind::Plane,
                            method: "parallel plane pair: separation along shared outward \
                                     normal, exact overlap of trimmed rectangular loops"
                                .to_string(),
                        },
                    ),
                    kind: PairKind::Section,
                    widest: None,
                });
            }
            // else: exact rectangles, exact overlap test says no overlap
            // -- proven absent, not a refusal.
            return Ok(());
        }
    }

    // CONGRUENT faces (DFM audit 2026-11-22): when the two faces' trimmed
    // boundaries project onto the same curves — every loop, outer and
    // inner, edge for edge — the two trimmed regions are IDENTICAL, so they
    // overlap in their whole (non-empty) area: the pair is proven exactly.
    // This is every extrusion's top/bottom and every sheet's two skins
    // with holes in them, which the rectangle arm refused.
    if congruent_projected_loops(
        face_i_ref,
        face_j_ref,
        n_i,
        o_i,
        loop_store,
        edge_store,
        curve_store,
    ) {
        pairs.push(FacePair {
            face_a: face_i.min(face_j),
            face_b: face_i.max(face_j),
            thickness: DfmValue::new(
                thickness_value,
                Derivation::Analytic {
                    surface_type: SurfaceKind::Plane,
                    method: "parallel plane pair: separation along shared outward normal, \
                             congruent trimmed loops (identical projected boundary)"
                        .to_string(),
                },
            ),
            kind: PairKind::Section,
            widest: None,
        });
        return Ok(());
    }

    // CONVEX straight-edged faces (DFM audit 2026-11-22): when both faces
    // are convex polygons (every boundary edge a Line, no inner loop, no
    // vertex strictly inside the hull of the others), their projected
    // interiors overlap iff no separating axis exists among the two hulls'
    // edge normals (separating-axis theorem) — exact, and a strict
    // generalisation of the rectangle arm, which refused rectangles whose
    // boolean-rebuilt loops it could not classify.
    match convex_overlap(
        face_i_ref,
        face_j_ref,
        n_i,
        loop_store,
        edge_store,
        curve_store,
    ) {
        Some(true) => {
            pairs.push(FacePair {
                face_a: face_i.min(face_j),
                face_b: face_i.max(face_j),
                thickness: DfmValue::new(
                    thickness_value,
                    Derivation::Analytic {
                        surface_type: SurfaceKind::Plane,
                        method: "parallel plane pair: separation along shared outward normal, \
                                 exact convex-polygon overlap (separating-axis test)"
                            .to_string(),
                    },
                ),
                kind: PairKind::Section,
                widest: None,
            });
            return Ok(());
        }
        Some(false) => return Ok(()), // proven disjoint
        None => {}
    }

    // Fallback: necessary-only bound (module docs' conservative-refusal
    // line).
    let (canon_u, canon_v) = canonical_in_plane_basis(n_i);
    let extent_i = canonical_planar_extent(
        face_i_ref,
        loop_store,
        edge_store,
        curve_store,
        o_i,
        canon_u,
        canon_v,
    );
    let extent_j = canonical_planar_extent(
        face_j_ref,
        loop_store,
        edge_store,
        curve_store,
        o_i,
        canon_u,
        canon_v,
    );

    match (extent_i, extent_j) {
        (Some((s0i, s1i, t0i, t1i)), Some((s0j, s1j, t0j, t1j))) => {
            let overlap_s = s1i.min(s1j) - s0i.max(s0j);
            let overlap_t = t1i.min(t1j) - t0i.max(t0j);
            if overlap_s > OVERLAP_EPS && overlap_t > OVERLAP_EPS {
                mark_ambiguous_pair(face_i, face_j, unverifiable);
            }
            // else: even the loose necessary bound proves no overlap --
            // definitively not a wall, not a refusal.
        }
        _ => {
            // Cannot even bound one side conservatively (a curved or
            // otherwise-unclassified boundary on a face that also failed
            // exact rectangle classification).
            mark_ambiguous_pair(face_i, face_j, unverifiable);
        }
    }
    Ok(())
}

/// Derive a CYLINDER face's exact occupied axial range from its OUTER
/// LOOP's boundary (module docs: mirrors `orientation.rs`'s angular-domain
/// derivation, applied to the axial direction instead). `axis_point`/
/// `axis_dir` are the SHARED reference axis (the caller passes the same
/// one for both faces of a candidate pair, since they have already been
/// proven colinear) so the two faces' `v` values are directly comparable.
/// Returns `None` when the boundary is not a straight generatrix / axis-
/// perpendicular rim, has an inner loop, or is empty.
///
/// `pub(super)` (not private): [`crate::dfm::analyzers::bore::bore_metrics`]
/// (spec S4) reuses this EXACT function for a bore wall face's own trimmed
/// axial extent, rather than re-deriving the same Line/rim-Arc walk a
/// second time — the no-copies discipline applies to this helper as much
/// as to any production entry point. `bore_metrics` needs a SEPARATE,
/// laxer helper for the SOLID's own extent along the same axis (which must
/// walk every face's inner loops too, since a plate's flat faces carry the
/// bore's rim as an inner loop) — that is a different question (the
/// solid's envelope, not one face's trim) and lives in `bore.rs` itself,
/// not here.
pub(super) fn axial_extent(
    face: &Face,
    axis_point: Point3,
    axis_dir: Vector3,
    loop_store: &LoopStore,
    edge_store: &EdgeStore,
    curve_store: &CurveStore,
) -> Option<(f64, f64)> {
    if !face.inner_loops.is_empty() {
        return None;
    }
    let outer = loop_store.get(face.outer_loop)?;
    if outer.edges.is_empty() {
        return None;
    }

    let mut v_min = f64::INFINITY;
    let mut v_max = f64::NEG_INFINITY;
    for &edge_id in &outer.edges {
        let edge = edge_store.get(edge_id)?;
        let curve = curve_store.get(edge.curve_id)?;
        if let Some(line) = curve.as_any().downcast_ref::<Line>() {
            for p in [line.start, line.end] {
                let v = (p - axis_point).dot(&axis_dir);
                v_min = v_min.min(v);
                v_max = v_max.max(v);
            }
        } else if let Some(arc) = curve.as_any().downcast_ref::<Arc>() {
            let alignment = arc.normal.dot(&axis_dir);
            if (alignment.abs() - 1.0).abs() > RIM_PERPENDICULAR_TOL {
                return None; // not a rim -- cannot trust the single-v assumption
            }
            let v = (arc.center - axis_point).dot(&axis_dir);
            v_min = v_min.min(v);
            v_max = v_max.max(v);
        } else if let Some(circle) = curve
            .as_any()
            .downcast_ref::<crate::primitives::curve::Circle>()
        {
            // DFM audit 2026-11-22: a full-circle rim is a `Circle`, not an
            // `Arc`; it was refused as an "unsupported boundary curve", so
            // every bore whose rim the boolean closed as a Circle read
            // unverifiable. Same rim test as the Arc arm.
            let alignment = circle.normal().dot(&axis_dir);
            if (alignment.abs() - 1.0).abs() > RIM_PERPENDICULAR_TOL {
                return None;
            }
            let v = (circle.center() - axis_point).dot(&axis_dir);
            v_min = v_min.min(v);
            v_max = v_max.max(v);
        } else {
            return None; // unsupported boundary curve kind
        }
    }
    if v_min.is_finite() && v_max.is_finite() {
        Some((v_min, v_max))
    } else {
        None
    }
}

/// Attempt to pair two CYLINDER-kind candidate faces (module docs:
/// "Coaxial cylinder pair"). Same success/ambiguous/proven-absent
/// trichotomy as [`try_plane_pair`].
#[allow(clippy::too_many_arguments)]
fn try_cylinder_pair(
    face_i: FaceId,
    axis_point_i: Point3,
    axis_dir_i: Vector3,
    radius_i: f64,
    sign_i: f64,
    face_j: FaceId,
    axis_point_j: Point3,
    axis_dir_j: Vector3,
    radius_j: f64,
    sign_j: f64,
    face_store: &FaceStore,
    loop_store: &LoopStore,
    edge_store: &EdgeStore,
    curve_store: &CurveStore,
    surface_store: &SurfaceStore,
    pairs: &mut Vec<FacePair>,
    unverifiable: &mut BTreeMap<FaceId, UnverifiableReason>,
) -> Result<(), DfmError> {
    let axis_dot = axis_dir_i.dot(&axis_dir_j);
    if (axis_dot.abs() - 1.0).abs() > CYLINDER_AXIS_PARALLEL_TOL {
        return Ok(()); // not even parallel -- proven non-candidate
    }
    let delta = axis_point_j - axis_point_i;
    let perp = delta - axis_dir_i * delta.dot(&axis_dir_i);
    if perp.magnitude() > CYLINDER_AXIS_COLINEAR_TOL {
        return Ok(()); // parallel but offset axes -- not coaxial
    }
    if sign_i * sign_j > 0.0 {
        return Ok(()); // same radial sense -- not a bore/shaft pair
    }
    // MATERIAL SIDE (DFM audit 2026-11-22): the annulus between the two
    // cylinders holds material only when the CONCAVE (Backward, bore-like)
    // face is the INNER one: a bore of r 3 in a boss of r 5. A convex face
    // INSIDE a concave one — a boss standing in a pocket, a pin in a
    // counterbore — has VOID between them: a gap, never a wall.
    let (r_concave, r_convex) = if sign_i < 0.0 {
        (radius_i, radius_j)
    } else {
        (radius_j, radius_i)
    };
    if r_concave >= r_convex {
        return Ok(()); // void annulus -- proven non-wall
    }
    if (radius_i - radius_j).abs() <= RADIUS_DISTINCT_EPS {
        return Ok(()); // degenerate (same radius)
    }
    let thickness_value = (radius_i - radius_j).abs();

    let face_i_ref = face_store
        .get(face_i)
        .ok_or(DfmError::DanglingFaceRef { face: face_i })?;
    let face_j_ref = face_store
        .get(face_j)
        .ok_or(DfmError::DanglingFaceRef { face: face_j })?;

    let region = |face| FaceRegion::of(face, loop_store, edge_store, curve_store, surface_store);
    let overlap = match (region(face_i_ref), region(face_j_ref)) {
        (Ok(a), Ok(b)) => coaxial_walls_overlap(&a, &b),
        _ => None,
    };

    match overlap {
        Some(opposite) => {
            if opposite {
                pairs.push(FacePair {
                    face_a: face_i.min(face_j),
                    face_b: face_i.max(face_j),
                    thickness: DfmValue::new(
                        thickness_value,
                        Derivation::Analytic {
                            surface_type: SurfaceKind::Cylinder,
                            method: "coaxial cylinder pair: radius difference, trimmed walls \
                                     opposite each other in angle and height"
                                .to_string(),
                        },
                    ),
                    kind: PairKind::Section,
                    widest: None,
                });
            }
            // else: never opposite each other -- not a wall.
        }
        None => mark_ambiguous_pair(face_i, face_j, unverifiable),
    }
    Ok(())
}

/// Record BOTH faces of a candidate pair with a caller-supplied detail
/// (the freeform arm's analogue of [`mark_ambiguous_pair`]).
fn mark_ambiguous_with(
    face_i: FaceId,
    face_j: FaceId,
    detail: String,
    unverifiable: &mut BTreeMap<FaceId, UnverifiableReason>,
) {
    unverifiable
        .entry(face_i)
        .or_insert_with(|| UnverifiableReason::UnsupportedTopology {
            detail: detail.clone(),
        });
    unverifiable
        .entry(face_j)
        .or_insert_with(|| UnverifiableReason::UnsupportedTopology { detail });
}

/// The carrier [`NurbsSurface`] behind a classified freeform face.
fn freeform_carrier<'a>(
    face_id: FaceId,
    face_store: &FaceStore,
    surface_store: &'a SurfaceStore,
) -> Option<&'a NurbsSurface> {
    let face = face_store.get(face_id)?;
    let surface = surface_store.get(face.surface_id)?;
    surface
        .as_any()
        .downcast_ref::<GeneralNurbsSurface>()
        .map(|g| &g.nurbs)
}

/// One base-frame attempt's outcome inside [`try_freeform_pair`].
enum FreeformPairCheck {
    /// All three pair conditions proven; the absolute separation interval
    /// along the base normal is the wall-thickness enclosure.
    Proven {
        gap_abs: crate::math::enclosure::Interval,
    },
    /// Provably not a pair: the outer hull footprints are disjoint, or
    /// there is air between the faces.
    NotAWall,
    /// Neither provable nor refutable in this base frame.
    Ambiguous(String),
}

/// Check the freeform pair conditions with `n` (one face's outward cone
/// axis) as the base frame normal — see [`try_freeform_pair`] for the
/// theorem statement of each condition.
fn check_freeform_base(
    n: Vector3,
    t_base: f64,
    axis_other: Vector3,
    t_other: f64,
    nurbs_base: &NurbsSurface,
    nurbs_other: &NurbsSurface,
) -> FreeformPairCheck {
    use std::f64::consts::FRAC_PI_2;

    // Cone-halfspace opposition (conditions C1/C2).
    if t_base + FREEFORM_HALFSPACE_MARGIN_RAD >= FRAC_PI_2 {
        return FreeformPairCheck::Ambiguous(
            "base outward-normal cone too wide to prove halfspace opposition".to_string(),
        );
    }
    let ang_opp = axis_other.dot(&(n * -1.0)).clamp(-1.0, 1.0).acos();
    if ang_opp + t_other + FREEFORM_HALFSPACE_MARGIN_RAD >= FRAC_PI_2 {
        return FreeformPairCheck::Ambiguous(format!(
            "opposing-cone condition unproven (∠(axis_other, −n) + t_other = {} rad, needs \
             < π/2)",
            ang_opp + t_other
        ));
    }

    // Shared frame from the base normal.
    let origin = nurbs_base.control_points[0][0];
    let e1 = n.perpendicular();
    let e2 = n.cross(&e1);

    // Separation along the base's OUTWARD normal. Material lies behind a
    // face, so a wall has the other face behind the base: a negative gap. A
    // positive one is two faces looking at each other across air.
    let (Ok(proj_base), Ok(proj_other)) = (
        patch_projection_interval(nurbs_base, &origin, &n),
        patch_projection_interval(nurbs_other, &origin, &n),
    ) else {
        return FreeformPairCheck::Ambiguous("projection interval refused".to_string());
    };
    let gap = proj_other.sub(&proj_base);
    let gap_abs = if gap.lo() > OVERLAP_EPS {
        return FreeformPairCheck::NotAWall;
    } else if gap.hi() < -OVERLAP_EPS {
        gap.neg()
    } else {
        return FreeformPairCheck::Ambiguous(format!(
            "separation along the shared normal not provably nonzero: [{}, {}]",
            gap.lo(),
            gap.hi()
        ));
    };

    // Proven absence: outer hull rectangles (NECESSARY bounds) disjoint.
    let (Ok((os_b, ot_b)), Ok((os_o, ot_o))) = (
        footprint_outer_rectangle(nurbs_base, &origin, &e1, &e2),
        footprint_outer_rectangle(nurbs_other, &origin, &e1, &e2),
    ) else {
        return FreeformPairCheck::Ambiguous("outer footprint bound refused".to_string());
    };
    let s_overlap = os_b.hi().min(os_o.hi()) - os_b.lo().max(os_o.lo());
    let t_overlap = ot_b.hi().min(ot_o.hi()) - ot_b.lo().max(ot_o.lo());
    if s_overlap <= OVERLAP_EPS || t_overlap <= OVERLAP_EPS {
        return FreeformPairCheck::NotAWall;
    }

    // Proven presence: T7 winding-proven inner rectangles overlap with
    // positive area.
    match (
        footprint_inner_rectangle(nurbs_base, &origin, &e1, &e2),
        footprint_inner_rectangle(nurbs_other, &origin, &e1, &e2),
    ) {
        (Ok(Some(a)), Ok(Some(b))) => {
            let si = a[1].min(b[1]) - a[0].max(b[0]);
            let ti = a[3].min(b[3]) - a[2].max(b[2]);
            if si > OVERLAP_EPS && ti > OVERLAP_EPS {
                FreeformPairCheck::Proven { gap_abs }
            } else {
                FreeformPairCheck::Ambiguous(
                    "inner footprint rectangles do not provably overlap while the outer \
                     hulls do"
                        .to_string(),
                )
            }
        }
        _ => FreeformPairCheck::Ambiguous(
            "inner footprint rectangle not provable (T7 boundary bands do not separate)"
                .to_string(),
        ),
    }
}

/// Attempt to pair two FREEFORM candidate faces (freeform F4). Outcomes,
/// each PROVEN (the same trichotomy as [`try_plane_pair`]):
///
/// **Proven pair** — with `n` = one face's outward cone axis (both roles
/// tried):
/// 1. *cone-halfspace opposition*: every outward normal of the base face
///    has positive dot with `n` (its cone half-angle `t_base < π/2`), and
///    every outward normal of the other face has positive dot with `−n`
///    (`∠(axis_other, −n) + t_other < π/2`);
/// 2. *proven separation through material*: the projection-hull interval
///    `proj_other ⊖ proj_base` along `n` is wholly negative (the other face
///    is behind the base) — its absolute value is a proven enclosure of
///    every wall separation;
/// 3. *winding-proven footprint overlap* (T7): both faces' inner
///    footprint rectangles exist in the shared `(e1, e2)` frame and
///    overlap with positive area. Every interior point of the overlap is
///    the projection of a point of EACH face, and two points sharing a
///    frame projection differ exactly along `n` — so a real wall
///    separation exists and lies inside the interval from (2).
///
/// **Proven absence** — the outer hull rectangles (necessary bounds) are
/// disjoint: no two points project together — or the other face lies wholly
/// in FRONT of the base, so what is between them is air. Silent, like the
/// plane arm's proven non-overlap.
///
/// **Ambiguous** — everything else refuses BOTH faces with a named
/// reason (the freeform arm's documented conservative-refusal line):
/// opposition neither proven nor refuted, separation straddling zero, or
/// inner rectangles unprovable/non-overlapping while outer hulls overlap.
///
/// Self-pairing needs no check: a single classified face's outward
/// normals live in ONE proper cone (half-angle < [`crate::math::enclosure::MAX_HALF_ANGLE_RAD`]
/// < π/2), so two of its normals can never oppose across a halfspace —
/// a folded-back S-wall never classifies in the first place (its
/// whole-face cone refuses).
#[allow(clippy::too_many_arguments)]
fn try_freeform_pair(
    face_i: FaceId,
    axis_i: Vector3,
    t_i: f64,
    depth_i: usize,
    conv_i: bool,
    face_j: FaceId,
    axis_j: Vector3,
    t_j: f64,
    depth_j: usize,
    conv_j: bool,
    face_store: &FaceStore,
    surface_store: &SurfaceStore,
    pairs: &mut Vec<FacePair>,
    unverifiable: &mut BTreeMap<FaceId, UnverifiableReason>,
) -> Result<(), DfmError> {
    let Some(nurbs_i) = freeform_carrier(face_i, face_store, surface_store) else {
        return Err(DfmError::DanglingFaceRef { face: face_i });
    };
    let Some(nurbs_j) = freeform_carrier(face_j, face_store, surface_store) else {
        return Err(DfmError::DanglingFaceRef { face: face_j });
    };

    // PROVEN never-opposing: every normal of i differs from anti-parallel
    // to every normal of j by more than π/2 — by this analyzer's pairing
    // definition (opposing halfspace cones), provably not a wall pair.
    let gamma_anti = axis_i.dot(&(axis_j * -1.0)).clamp(-1.0, 1.0).acos();
    if gamma_anti - t_i - t_j > std::f64::consts::FRAC_PI_2 {
        return Ok(());
    }

    let mut last_detail = "freeform pair conditions unproven".to_string();
    for (n, tb, ao, to_, nb, no) in [
        (axis_i, t_i, axis_j, t_j, nurbs_i, nurbs_j),
        (axis_j, t_j, axis_i, t_i, nurbs_j, nurbs_i),
    ] {
        match check_freeform_base(n, tb, ao, to_, nb, no) {
            FreeformPairCheck::Proven { gap_abs } => {
                pairs.push(FacePair {
                    face_a: face_i.min(face_j),
                    face_b: face_i.max(face_j),
                    thickness: DfmValue::bounded_lower(
                        &gap_abs,
                        "freeform opposing-cone pair: projection-hull separation along \
                         shared normal, winding-proven footprint overlap",
                        depth_i.max(depth_j),
                        conv_i && conv_j,
                    ),
                    kind: PairKind::Section,
                    widest: None,
                });
                return Ok(());
            }
            FreeformPairCheck::NotAWall => return Ok(()),
            FreeformPairCheck::Ambiguous(detail) => last_detail = detail,
        }
    }
    mark_ambiguous_with(
        face_i,
        face_j,
        format!("candidate freeform wall pair (faces {face_i}, {face_j}): {last_detail}"),
        unverifiable,
    );
    Ok(())
}

/// Freeform×Plane candidate screen (freeform F4's mixed-kind arm): the
/// PROVEN outcomes are absence only — proven never-opposing (the patch's
/// outward cone sits entirely more than π/2 from anti-parallel to the
/// plane's outward normal), or provably disjoint projected footprints in
/// the plane's frame. A candidate that survives both screens refuses BOTH
/// faces by name: proving a mixed freeform/analytic pair is future work,
/// and silently skipping it would let `fdm.min_wall` read Pass past a
/// real freeform-against-plane wall.
#[allow(clippy::too_many_arguments)]
fn try_freeform_plane_screen(
    freeform_face: FaceId,
    axis_out: Vector3,
    t: f64,
    plane_face: FaceId,
    n_plane: Vector3,
    o_plane: Point3,
    face_store: &FaceStore,
    loop_store: &LoopStore,
    edge_store: &EdgeStore,
    curve_store: &CurveStore,
    surface_store: &SurfaceStore,
    unverifiable: &mut BTreeMap<FaceId, UnverifiableReason>,
) -> Result<(), DfmError> {
    // Proven never-opposing — silent non-candidate.
    let ang = axis_out.dot(&(n_plane * -1.0)).clamp(-1.0, 1.0).acos();
    if ang - t > std::f64::consts::FRAC_PI_2 {
        return Ok(());
    }
    let plane_face_ref = face_store
        .get(plane_face)
        .ok_or(DfmError::DanglingFaceRef { face: plane_face })?;
    if let Some(nurbs) = freeform_carrier(freeform_face, face_store, surface_store) {
        let (u, v) = canonical_in_plane_basis(n_plane);
        let plane_extent = canonical_planar_extent(
            plane_face_ref,
            loop_store,
            edge_store,
            curve_store,
            o_plane,
            u,
            v,
        );
        let patch_rect = footprint_outer_rectangle(nurbs, &o_plane, &u, &v);
        if let (Some((s0, s1, t0, t1)), Ok((ps, pt))) = (plane_extent, patch_rect) {
            let s_overlap = s1.min(ps.hi()) - s0.max(ps.lo());
            let t_overlap = t1.min(pt.hi()) - t0.max(pt.lo());
            if s_overlap <= OVERLAP_EPS || t_overlap <= OVERLAP_EPS {
                return Ok(()); // proven no shared projection — not a wall
            }
        }
    }
    mark_ambiguous_with(
        freeform_face,
        plane_face,
        format!(
            "candidate freeform–plane wall pair (faces {freeform_face}, {plane_face}): \
             mixed freeform/analytic pairing is not proven in this slice, and the \
             necessary opposition/overlap screens could not rule the pair out"
        ),
        unverifiable,
    );
    Ok(())
}

/// Per-face wall-thickness pairing over `faces` (spec §3.1 `pair_thickness`,
/// spec §3.2 `fdm.min_wall`'s analyzer). See the module docs for the exact
/// pairing definitions and the conservative-refusal line.
///
/// Webs of [`DEFAULT_REACH`] mm or more are not listed one by one; use
/// [`pair_thickness_up_to`] when a rule's limit is larger.
///
/// Returns `Err` only for malformed input (a dangling face reference).
/// Every OTHER outcome — a proven pair, a proven absence, or an honest
/// "cannot decide" — is a VALUE inside the returned
/// [`PairThicknessOutcome`] (spec §4).
pub fn pair_thickness(
    faces: &[FaceId],
    face_store: &FaceStore,
    loop_store: &LoopStore,
    edge_store: &EdgeStore,
    curve_store: &CurveStore,
    surface_store: &SurfaceStore,
) -> Result<PairThicknessOutcome, DfmError> {
    pair_thickness_up_to(
        faces,
        face_store,
        loop_store,
        edge_store,
        curve_store,
        surface_store,
        DEFAULT_REACH,
    )
}

/// Webs this thick or thicker are left out by [`pair_thickness`], mm.
pub const DEFAULT_REACH: f64 = 5.0;

/// [`pair_thickness`], listing every web thinner than `reach` (and always
/// the thinnest one). A web left out is proven to be `reach` or more, and
/// no thinner than the thinnest wall listed.
pub fn pair_thickness_up_to(
    faces: &[FaceId],
    face_store: &FaceStore,
    loop_store: &LoopStore,
    edge_store: &EdgeStore,
    curve_store: &CurveStore,
    surface_store: &SurfaceStore,
    reach: f64,
) -> Result<PairThicknessOutcome, DfmError> {
    let mut classified: Vec<(FaceId, Classified)> = Vec::with_capacity(faces.len());
    let mut unverifiable: BTreeMap<FaceId, UnverifiableReason> = BTreeMap::new();

    for &face_id in faces {
        let face = face_store
            .get(face_id)
            .ok_or(DfmError::DanglingFaceRef { face: face_id })?;
        let surface = surface_store
            .get(face.surface_id)
            .ok_or(DfmError::DanglingFaceRef { face: face_id })?;

        match surface.surface_type() {
            SurfaceType::Plane => {
                // surface_type() == Plane guarantees this downcast
                // succeeds (every `Surface` impl's `surface_type()`
                // returns the constant matching its own concrete type --
                // verified by reading each impl in primitives/surface.rs,
                // same invariant `orientation.rs` relies on).
                let Some(plane) = surface.as_any().downcast_ref::<Plane>() else {
                    unverifiable.entry(face_id).or_insert_with(|| {
                        UnverifiableReason::UnsupportedSurface {
                            surface_type: SurfaceKind::Plane,
                            analyzer: format!(
                                "pair_thickness ({} is not a plain plane)",
                                surface.type_name()
                            ),
                        }
                    });
                    continue;
                };
                let normal = plane.normal * face.orientation.sign();
                classified.push((
                    face_id,
                    Classified::Plane {
                        normal,
                        offset_point: plane.origin,
                    },
                ));
            }
            SurfaceType::Cylinder => {
                // DFM audit 2026-11-22: `surface_type() == Cylinder` does
                // NOT guarantee a `Cylinder` — `CylindricalFillet` reports
                // `SurfaceType::Cylinder` too, and the old `.expect` here
                // PANICKED on every filleted part. Anything that is not a
                // plain `Cylinder` is refused by name.
                let Some(cyl) = surface.as_any().downcast_ref::<Cylinder>() else {
                    unverifiable.entry(face_id).or_insert_with(|| {
                        UnverifiableReason::UnsupportedSurface {
                            surface_type: SurfaceKind::Cylinder,
                            analyzer: format!(
                                "pair_thickness ({} is not a plain cylinder)",
                                surface.type_name()
                            ),
                        }
                    });
                    continue;
                };
                classified.push((
                    face_id,
                    Classified::Cylinder {
                        axis_point: cyl.origin,
                        axis_dir: cyl.axis,
                        radius: cyl.radius,
                        sign: face.orientation.sign(),
                    },
                ));
            }
            // Freeform F4: a non-rational NURBS face with a proven-full
            // trim and a proper whole-face outward-normal cone becomes a
            // pairing CANDIDATE; every failure refuses by name at
            // classification (so a freeform wall can never be silently
            // invisible to `fdm.min_wall`).
            SurfaceType::NURBS => match surface.as_any().downcast_ref::<GeneralNurbsSurface>() {
                Some(general) => {
                    match freeform_trim_covers_full_patch(
                        face,
                        &general.nurbs,
                        loop_store,
                        edge_store,
                        curve_store,
                    ) {
                        Ok(()) => {
                            match refine(&general.nurbs, RefineBudget::STANDARD, |b| {
                                b.normal.half_angle() <= FREEFORM_CONE_TARGET_RAD
                            }) {
                                Ok(refined) => {
                                    let sign = face.orientation.sign();
                                    classified.push((
                                        face_id,
                                        Classified::Freeform {
                                            axis_out: refined.bounds.normal.axis() * sign,
                                            half_angle: refined.bounds.normal.half_angle(),
                                            refinement_depth: refined.refinement_depth,
                                            converged: refined.converged,
                                        },
                                    ));
                                }
                                Err(e) => {
                                    classified.push((face_id, Classified::Unsupported));
                                    unverifiable.entry(face_id).or_insert_with(|| {
                                        UnverifiableReason::UnsupportedSurface {
                                            surface_type: SurfaceKind::Nurbs,
                                            analyzer: format!(
                                                "pair_thickness (freeform normal cone \
                                                     refused: {e})"
                                            ),
                                        }
                                    });
                                }
                            }
                        }
                        Err(detail) => {
                            classified.push((face_id, Classified::Unsupported));
                            unverifiable.entry(face_id).or_insert_with(|| {
                                UnverifiableReason::UnsupportedTopology {
                                    detail: format!("pair_thickness freeform arm: {detail}"),
                                }
                            });
                        }
                    }
                }
                None => {
                    classified.push((face_id, Classified::Unsupported));
                    unverifiable.entry(face_id).or_insert_with(|| {
                        UnverifiableReason::UnsupportedSurface {
                            surface_type: SurfaceKind::Nurbs,
                            analyzer: "pair_thickness (NURBS carrier is not a \
                                           GeneralNurbsSurface)"
                                .to_string(),
                        }
                    });
                }
            },
            other => {
                classified.push((face_id, Classified::Unsupported));
                unverifiable.entry(face_id).or_insert_with(|| {
                    UnverifiableReason::UnsupportedSurface {
                        surface_type: to_surface_kind(other),
                        analyzer: "pair_thickness".to_string(),
                    }
                });
            }
        }
    }

    let mut pairs: Vec<FacePair> = Vec::new();

    for i in 0..classified.len() {
        for j in (i + 1)..classified.len() {
            let (face_i, class_i) = &classified[i];
            let (face_j, class_j) = &classified[j];
            match (class_i, class_j) {
                (
                    Classified::Plane {
                        normal: n_i,
                        offset_point: o_i,
                    },
                    Classified::Plane {
                        normal: n_j,
                        offset_point: o_j,
                    },
                ) => {
                    try_plane_pair(
                        *face_i,
                        *n_i,
                        *o_i,
                        *face_j,
                        *n_j,
                        *o_j,
                        face_store,
                        loop_store,
                        edge_store,
                        curve_store,
                        &mut pairs,
                        &mut unverifiable,
                    )?;
                }
                (
                    Classified::Cylinder {
                        axis_point: ap_i,
                        axis_dir: ad_i,
                        radius: r_i,
                        sign: s_i,
                    },
                    Classified::Cylinder {
                        axis_point: ap_j,
                        axis_dir: ad_j,
                        radius: r_j,
                        sign: s_j,
                    },
                ) => {
                    try_cylinder_pair(
                        *face_i,
                        *ap_i,
                        *ad_i,
                        *r_i,
                        *s_i,
                        *face_j,
                        *ap_j,
                        *ad_j,
                        *r_j,
                        *s_j,
                        face_store,
                        loop_store,
                        edge_store,
                        curve_store,
                        surface_store,
                        &mut pairs,
                        &mut unverifiable,
                    )?;
                }
                (
                    Classified::Freeform {
                        axis_out: a_i,
                        half_angle: t_i,
                        refinement_depth: d_i,
                        converged: c_i,
                    },
                    Classified::Freeform {
                        axis_out: a_j,
                        half_angle: t_j,
                        refinement_depth: d_j,
                        converged: c_j,
                    },
                ) => {
                    try_freeform_pair(
                        *face_i,
                        *a_i,
                        *t_i,
                        *d_i,
                        *c_i,
                        *face_j,
                        *a_j,
                        *t_j,
                        *d_j,
                        *c_j,
                        face_store,
                        surface_store,
                        &mut pairs,
                        &mut unverifiable,
                    )?;
                }
                (
                    Classified::Freeform {
                        axis_out,
                        half_angle,
                        ..
                    },
                    Classified::Plane {
                        normal,
                        offset_point,
                    },
                ) => {
                    try_freeform_plane_screen(
                        *face_i,
                        *axis_out,
                        *half_angle,
                        *face_j,
                        *normal,
                        *offset_point,
                        face_store,
                        loop_store,
                        edge_store,
                        curve_store,
                        surface_store,
                        &mut unverifiable,
                    )?;
                }
                (
                    Classified::Plane {
                        normal,
                        offset_point,
                    },
                    Classified::Freeform {
                        axis_out,
                        half_angle,
                        ..
                    },
                ) => {
                    try_freeform_plane_screen(
                        *face_j,
                        *axis_out,
                        *half_angle,
                        *face_i,
                        *normal,
                        *offset_point,
                        face_store,
                        loop_store,
                        edge_store,
                        curve_store,
                        surface_store,
                        &mut unverifiable,
                    )?;
                }
                // Freeform vs cylinder: no prover and no conservative
                // disproof exists in this slice — refusing BOTH faces is
                // the only outcome that cannot let `fdm.min_wall` read
                // Pass past a real freeform-against-cylinder wall.
                (Classified::Freeform { .. }, Classified::Cylinder { .. })
                | (Classified::Cylinder { .. }, Classified::Freeform { .. }) => {
                    mark_ambiguous_with(
                        *face_i,
                        *face_j,
                        format!(
                            "candidate freeform–cylinder wall pair (faces {face_i}, \
                             {face_j}): freeform-vs-cylinder pairing is not proven in this \
                             slice and cannot be conservatively ruled out"
                        ),
                        &mut unverifiable,
                    );
                }
                // Flat against round is `webs`'s, below. An `Unsupported`
                // face is already refused by name above, so no pair with
                // one is dropped in silence.
                (Classified::Plane { .. }, Classified::Cylinder { .. })
                | (Classified::Cylinder { .. }, Classified::Plane { .. })
                | (Classified::Unsupported, _)
                | (_, Classified::Unsupported) => {}
            }
        }
    }

    let mut web_faces = Vec::new();
    for (face_id, class) in &classified {
        if !matches!(
            class,
            Classified::Plane { .. } | Classified::Cylinder { .. }
        ) {
            continue;
        }
        let Some(face) = face_store.get(*face_id) else {
            continue; // resolved above
        };
        match FaceRegion::of(face, loop_store, edge_store, curve_store, surface_store) {
            Ok(region) => {
                let edges = face
                    .all_loops()
                    .into_iter()
                    .filter_map(|l| loop_store.get(l))
                    .flat_map(|l| l.edges.iter().copied())
                    .collect();
                web_faces.push(WebFace::new(*face_id, region, edges));
            }
            Err(why) => {
                unverifiable.entry(*face_id).or_insert_with(|| {
                    UnverifiableReason::UnsupportedTopology {
                        detail: format!(
                            "face {face_id}: its boundary could not be read ({why}), so walls \
                             beside it are not measured"
                        ),
                    }
                });
            }
        }
    }
    let thinnest = pairs
        .iter()
        .map(|p| p.thickness.value)
        .fold(f64::INFINITY, f64::min);
    let (found, possible) = webs(&web_faces, thinnest, reach);
    pairs.extend(found);

    let unverifiable_regions: Vec<UnpairedRegion> = unverifiable
        .into_iter()
        .map(|(face, reason)| UnpairedRegion { face, reason })
        .collect();

    Ok(PairThicknessOutcome {
        pairs,
        possible,
        unverifiable: unverifiable_regions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::curve::ParameterRange;
    use crate::primitives::edge::{Edge, EdgeOrientation};
    use crate::primitives::face::FaceOrientation;
    use crate::primitives::r#loop::{Loop, LoopType};

    /// Shared store bundle every fixture below builds into — mirrors the
    /// bare-store convention `orientation.rs`'s and `packs::fixtures`'s own
    /// test modules use (booleans/extrude are a `KNOWN_REDS` hazard area
    /// these tests deliberately avoid).
    struct Stores {
        surfaces: SurfaceStore,
        faces: FaceStore,
        loops: LoopStore,
        edges: EdgeStore,
        curves: CurveStore,
    }

    impl Stores {
        fn new() -> Self {
            Self {
                surfaces: SurfaceStore::new(),
                faces: FaceStore::new(),
                loops: LoopStore::new(),
                edges: EdgeStore::new(),
                curves: CurveStore::new(),
            }
        }

        /// Add a rectangular PLANE face with outward normal `normal`
        /// (unit) and corners `v0, v1, v2, v3` (in cycle order, right
        /// angles at each corner) to the shared stores.
        fn add_rectangle_face(
            &mut self,
            normal: Vector3,
            plane_point: Point3,
            v0: Point3,
            v1: Point3,
            v2: Point3,
            v3: Point3,
        ) -> FaceId {
            let plane = Plane::from_point_normal(plane_point, normal)
                .unwrap_or_else(|e| panic!("valid plane fixture: {e}"));
            let surface_id = self.surfaces.add(Box::new(plane));

            let mut loop_ = Loop::new(0, LoopType::Outer);
            for (start, end) in [(v0, v1), (v1, v2), (v2, v3), (v3, v0)] {
                let curve_id = self.curves.add(Box::new(Line::new(start, end)));
                let edge = Edge::new(
                    0,
                    0,
                    1,
                    curve_id,
                    EdgeOrientation::Forward,
                    ParameterRange::unit(),
                );
                let edge_id = self.edges.add(edge);
                loop_.add_edge(edge_id, true);
            }
            let outer_loop = self.loops.add(loop_);

            let face = Face::new(0, surface_id, outer_loop, FaceOrientation::Forward);
            self.faces.add(face)
        }

        /// Add a CYLINDER face (full circle rims at `v = v_bottom` and
        /// `v = v_top`, no generatrix lines needed since it is a full
        /// circle) with the given `orientation` (`Forward` = outward
        /// normal points away from axis, i.e. material-inside/shaft-like;
        /// `Backward` = outward normal points toward axis, i.e. material-
        /// outside/bore-wall-like — module docs' sign convention).
        #[allow(clippy::too_many_arguments)]
        fn add_full_cylinder_face(
            &mut self,
            origin: Point3,
            axis: Vector3,
            radius: f64,
            v_bottom: f64,
            v_top: f64,
            orientation: FaceOrientation,
        ) -> FaceId {
            let cylinder = Cylinder::new(origin, axis, radius).unwrap_or_else(|e| panic!("{e}"));
            let surface_id = self.surfaces.add(Box::new(cylinder));

            let bottom = Arc::circle(origin + axis * v_bottom, axis, radius)
                .unwrap_or_else(|e| panic!("valid arc fixture: {e}"));
            let top = Arc::circle(origin + axis * v_top, axis, radius)
                .unwrap_or_else(|e| panic!("valid arc fixture: {e}"));

            let mut loop_ = Loop::new(0, LoopType::Outer);
            for curve in [
                Box::new(bottom) as Box<dyn crate::primitives::curve::Curve>,
                Box::new(top),
            ] {
                let curve_id = self.curves.add(curve);
                let edge = Edge::new(
                    0,
                    0,
                    1,
                    curve_id,
                    EdgeOrientation::Forward,
                    ParameterRange::unit(),
                );
                let edge_id = self.edges.add(edge);
                loop_.add_edge(edge_id, true);
            }
            let outer_loop = self.loops.add(loop_);

            let face = Face::new(0, surface_id, outer_loop, orientation);
            self.faces.add(face)
        }
    }

    // ----- Headline hand-computed case: a box has exactly 3 wall pairs -----

    /// A box `[0, Lx] × [0, Ly] × [0, Lz]` built as 6 independent plane
    /// faces, each with its outward normal set DIRECTLY to the box's true
    /// outward direction (the simplest, most standard box construction --
    /// no orientation-flip subtlety needed for planes, unlike the
    /// cylinder case). Exactly 3 pairs of these 6 are parallel+opposing:
    /// `{x=0, x=Lx}`, `{y=0, y=Ly}`, `{z=0, z=Lz}` — every other
    /// combination is perpendicular, never a candidate.
    #[test]
    fn box_has_exactly_three_wall_pairs_with_exact_thicknesses() {
        let (lx, ly, lz) = (3.0, 4.0, 5.0);
        let mut s = Stores::new();

        let x0 = s.add_rectangle_face(
            Vector3::new(-1.0, 0.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(0.0, ly, 0.0),
            Point3::new(0.0, ly, lz),
            Point3::new(0.0, 0.0, lz),
        );
        let x1 = s.add_rectangle_face(
            Vector3::new(1.0, 0.0, 0.0),
            Point3::new(lx, 0.0, 0.0),
            Point3::new(lx, 0.0, 0.0),
            Point3::new(lx, ly, 0.0),
            Point3::new(lx, ly, lz),
            Point3::new(lx, 0.0, lz),
        );
        let y0 = s.add_rectangle_face(
            Vector3::new(0.0, -1.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(lx, 0.0, 0.0),
            Point3::new(lx, 0.0, lz),
            Point3::new(0.0, 0.0, lz),
        );
        let y1 = s.add_rectangle_face(
            Vector3::new(0.0, 1.0, 0.0),
            Point3::new(0.0, ly, 0.0),
            Point3::new(0.0, ly, 0.0),
            Point3::new(lx, ly, 0.0),
            Point3::new(lx, ly, lz),
            Point3::new(0.0, ly, lz),
        );
        let z0 = s.add_rectangle_face(
            Vector3::new(0.0, 0.0, -1.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(lx, 0.0, 0.0),
            Point3::new(lx, ly, 0.0),
            Point3::new(0.0, ly, 0.0),
        );
        let z1 = s.add_rectangle_face(
            Vector3::new(0.0, 0.0, 1.0),
            Point3::new(0.0, 0.0, lz),
            Point3::new(0.0, 0.0, lz),
            Point3::new(lx, 0.0, lz),
            Point3::new(lx, ly, lz),
            Point3::new(0.0, ly, lz),
        );

        let outcome = pair_thickness(
            &[x0, x1, y0, y1, z0, z1],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));

        assert!(
            outcome.unverifiable.is_empty(),
            "a plain box must not refuse any face: {:?}",
            outcome.unverifiable
        );
        assert_eq!(
            outcome.pairs.len(),
            3,
            "expected exactly 3 wall pairs, got {:?}",
            outcome.pairs
        );

        let mut thicknesses: Vec<f64> = outcome.pairs.iter().map(|p| p.thickness.value).collect();
        thicknesses.sort_by(|a, b| a.total_cmp(b));
        let mut expected = vec![lx, ly, lz];
        expected.sort_by(|a, b| a.total_cmp(b));
        for (got, want) in thicknesses.iter().zip(expected.iter()) {
            assert!((got - want).abs() < 1e-9, "got {got}, want {want}");
        }
    }

    // ----- Bore wall: coaxial cylinders -----

    #[test]
    fn coaxial_cylinders_report_exact_radius_difference() {
        let mut s = Stores::new();
        let origin = Point3::new(0.0, 0.0, 0.0);
        let axis = Vector3::Z;
        let (r_outer, r_inner, height) = (5.0, 3.0, 10.0);

        // Outer (shaft-like) surface: Forward -> outward normal points
        // away from the axis (material inside).
        let outer =
            s.add_full_cylinder_face(origin, axis, r_outer, 0.0, height, FaceOrientation::Forward);
        // Inner (bore) surface: Backward -> outward normal points toward
        // the axis (material outside, void toward axis).
        let inner = s.add_full_cylinder_face(
            origin,
            axis,
            r_inner,
            0.0,
            height,
            FaceOrientation::Backward,
        );

        let outcome = pair_thickness(
            &[outer, inner],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));

        assert!(outcome.unverifiable.is_empty());
        assert_eq!(outcome.pairs.len(), 1, "expected exactly 1 bore pair");
        let pair = &outcome.pairs[0];
        assert!((pair.thickness.value - (r_outer - r_inner)).abs() < 1e-9);
        assert_eq!(pair.face_a.min(pair.face_b), outer.min(inner));
        assert_eq!(pair.face_a.max(pair.face_b), outer.max(inner));
    }

    /// Same radial sense (both `Forward`, i.e. both "outer" surfaces) must
    /// NEVER pair even though they are coaxial with distinct radii — this
    /// is the cylinder analogue of the opposing-normals requirement.
    #[test]
    fn coaxial_cylinders_with_same_radial_sense_do_not_pair() {
        let mut s = Stores::new();
        let origin = Point3::new(0.0, 0.0, 0.0);
        let axis = Vector3::Z;

        let a = s.add_full_cylinder_face(origin, axis, 5.0, 0.0, 10.0, FaceOrientation::Forward);
        let b = s.add_full_cylinder_face(origin, axis, 3.0, 0.0, 10.0, FaceOrientation::Forward);

        let outcome = pair_thickness(
            &[a, b],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));

        assert!(outcome.pairs.is_empty());
        assert!(outcome.unverifiable.is_empty());
    }

    // ----- THE ANTI-FABRICATION HEADLINE -----

    /// Two parallel, opposing-normal rectangle faces whose projections do
    /// NOT overlap (offset along the in-plane X axis by a gap) must
    /// produce NO pair — the exact "a gap between parts reads as a wall"
    /// failure mode this analyzer exists to prevent.
    #[test]
    fn non_overlapping_parallel_faces_produce_no_pair() {
        let mut s = Stores::new();

        // Face A: z = 0 plane, outward normal -Z (facing down), footprint
        // x in [0, 1], y in [0, 1].
        let face_a = s.add_rectangle_face(
            Vector3::new(0.0, 0.0, -1.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(1.0, 0.0, 0.0),
            Point3::new(1.0, 1.0, 0.0),
            Point3::new(0.0, 1.0, 0.0),
        );
        // Face B: z = -1 plane, outward normal +Z (facing up, i.e.
        // opposing A) -- but footprint x in [2, 3], y in [0, 1]: NO
        // overlap with A's footprint.
        let face_b = s.add_rectangle_face(
            Vector3::new(0.0, 0.0, 1.0),
            Point3::new(0.0, 0.0, -1.0),
            Point3::new(2.0, 0.0, -1.0),
            Point3::new(3.0, 0.0, -1.0),
            Point3::new(3.0, 1.0, -1.0),
            Point3::new(2.0, 1.0, -1.0),
        );

        let outcome = pair_thickness(
            &[face_a, face_b],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));

        assert!(
            outcome.pairs.is_empty(),
            "non-overlapping projections must never fabricate a wall pair: {:?}",
            outcome.pairs
        );
        assert!(
            outcome.unverifiable.is_empty(),
            "a proven non-overlap is not a refusal either: {:?}",
            outcome.unverifiable
        );
    }

    /// Mutation proof, raw before/after: a deliberately-wrong stand-in for
    /// `try_plane_pair` that OMITS the overlap check entirely (pairs any
    /// two opposing, separated planes regardless of projected overlap) —
    /// exactly the bug class the previous test exists to catch. Shown
    /// directly (not by toggling production code) per this module's own
    /// `orientation.rs` precedent for mutation-proof tests.
    #[test]
    fn mutation_proof_omitting_overlap_check_would_fabricate_a_pair() {
        let mut s = Stores::new();
        let face_a = s.add_rectangle_face(
            Vector3::new(0.0, 0.0, -1.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(1.0, 0.0, 0.0),
            Point3::new(1.0, 1.0, 0.0),
            Point3::new(0.0, 1.0, 0.0),
        );
        let face_b = s.add_rectangle_face(
            Vector3::new(0.0, 0.0, 1.0),
            Point3::new(0.0, 0.0, -1.0),
            Point3::new(2.0, 0.0, -1.0),
            Point3::new(3.0, 0.0, -1.0),
            Point3::new(3.0, 1.0, -1.0),
            Point3::new(2.0, 1.0, -1.0),
        );

        // BEFORE (mutant): only checks opposing normals + positive
        // separation, never overlap -- exactly what a "nearest opposing
        // face" heuristic would do.
        let n_a = Vector3::new(0.0, 0.0, -1.0);
        let n_b = Vector3::new(0.0, 0.0, 1.0);
        let o_a = Point3::new(0.0, 0.0, 0.0);
        let o_b = Point3::new(0.0, 0.0, -1.0);
        let mutant_would_pair = (n_a.dot(&n_b) + 1.0).abs() < NORMAL_OPPOSING_TOL
            && (o_b - o_a).dot(&n_a).abs() > SEPARATION_EPS;
        assert!(
            mutant_would_pair,
            "the mutant's coarse (overlap-free) predicate must actually fire here, or this \
             test proves nothing about the overlap check specifically"
        );

        // AFTER (real production path): the actual analyzer, which DOES
        // check overlap.
        let outcome = pair_thickness(
            &[face_a, face_b],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));
        assert!(
            outcome.pairs.is_empty(),
            "production path must refuse to pair non-overlapping faces even though the \
             overlap-free mutant predicate says they qualify"
        );
    }

    /// Two parallel faces facing the SAME way (both normals +Z, e.g. two
    /// "top" faces at different heights) must never pair, even though
    /// their footprints fully overlap and they are perfectly parallel —
    /// the opposing-normals requirement is independent of overlap.
    #[test]
    fn same_direction_normals_do_not_pair_even_with_full_overlap() {
        let mut s = Stores::new();
        let face_a = s.add_rectangle_face(
            Vector3::new(0.0, 0.0, 1.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(1.0, 0.0, 0.0),
            Point3::new(1.0, 1.0, 0.0),
            Point3::new(0.0, 1.0, 0.0),
        );
        let face_b = s.add_rectangle_face(
            Vector3::new(0.0, 0.0, 1.0),
            Point3::new(0.0, 0.0, 2.0),
            Point3::new(0.0, 0.0, 2.0),
            Point3::new(1.0, 0.0, 2.0),
            Point3::new(1.0, 1.0, 2.0),
            Point3::new(0.0, 1.0, 2.0),
        );

        let outcome = pair_thickness(
            &[face_a, face_b],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));

        assert!(outcome.pairs.is_empty());
        assert!(outcome.unverifiable.is_empty());
    }

    // ----- Conservative-refusal boundary: ambiguous (non-rectangular)
    // candidate pair -----

    /// A NON-CONVEX (L-shaped) planar face candidate-paired against a
    /// rectangle whose necessary bounding box DOES overlap it: neither the
    /// rectangle, congruent nor convex arm decides it, so it must refuse
    /// BOTH faces rather than guess — the "conservative-refusal line" the
    /// module docs describe, exercised directly. (Until the DFM audit this
    /// fixture was a TRIANGLE whose outward normals faced each other across
    /// void — a gap the material-side check now proves is no wall, and a
    /// convex outline the separating-axis arm now decides exactly; see
    /// `convex_triangle_against_rectangle_pairs_exactly`.)
    #[test]
    fn ambiguous_non_rectangular_candidate_pair_is_unverifiable_not_guessed() {
        let mut s = Stores::new();

        // Rectangle at z = 0, outward normal +Z (material below it),
        // footprint x in [0,2], y in [0,2].
        let rect = s.add_rectangle_face(
            Vector3::new(0.0, 0.0, 1.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(2.0, 0.0, 0.0),
            Point3::new(2.0, 2.0, 0.0),
            Point3::new(0.0, 2.0, 0.0),
        );

        // L-shape at z = -1, outward normal -Z (material above it, between
        // the two faces), footprint inside the rectangle's bounding box.
        let plane =
            Plane::from_point_normal(Point3::new(0.0, 0.0, -1.0), Vector3::new(0.0, 0.0, -1.0))
                .unwrap_or_else(|e| panic!("valid plane fixture: {e}"));
        let surface_id = s.surfaces.add(Box::new(plane));
        let tri_verts = [
            Point3::new(0.5, 0.5, -1.0),
            Point3::new(1.5, 0.5, -1.0),
            Point3::new(1.5, 1.0, -1.0),
            Point3::new(1.0, 1.0, -1.0),
            Point3::new(1.0, 1.5, -1.0),
            Point3::new(0.5, 1.5, -1.0),
        ];
        let mut loop_ = Loop::new(0, LoopType::Outer);
        for i in 0..6 {
            let (start, end) = (tri_verts[i], tri_verts[(i + 1) % 6]);
            let curve_id = s.curves.add(Box::new(Line::new(start, end)));
            let edge = Edge::new(
                0,
                0,
                1,
                curve_id,
                EdgeOrientation::Forward,
                ParameterRange::unit(),
            );
            let edge_id = s.edges.add(edge);
            loop_.add_edge(edge_id, true);
        }
        let outer_loop = s.loops.add(loop_);
        let tri_face = Face::new(0, surface_id, outer_loop, FaceOrientation::Forward);
        let tri = s.faces.add(tri_face);

        let outcome = pair_thickness(
            &[rect, tri],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));

        assert!(
            outcome.pairs.is_empty(),
            "an L-vs-rectangle overlap must never be fabricated into an exact pair: {:?}",
            outcome.pairs
        );
        assert_eq!(
            outcome.unverifiable.len(),
            2,
            "both faces of the ambiguous candidate pair \
                    must be reported, not silently dropped: {:?}",
            outcome.unverifiable
        );
        let flagged: Vec<FaceId> = outcome.unverifiable.iter().map(|u| u.face).collect();
        assert!(flagged.contains(&rect));
        assert!(flagged.contains(&tri));
        for region in &outcome.unverifiable {
            assert!(matches!(
                region.reason,
                UnverifiableReason::UnsupportedTopology { .. }
            ));
        }
    }

    /// DFM audit: a convex triangle against a rectangle, material between
    /// them (rectangle n = +Z at z = 0, triangle n = −Z at z = −1), is a
    /// PROVEN pair of thickness exactly 1 via the separating-axis arm —
    /// and the same triangle facing the rectangle ACROSS VOID (n = +Z) is
    /// proven no wall at all.
    #[test]
    fn convex_triangle_against_rectangle_pairs_exactly() {
        for (tri_normal_z, expect_pair) in [(-1.0, true), (1.0, false)] {
            let mut s = Stores::new();
            let rect = s.add_rectangle_face(
                Vector3::new(0.0, 0.0, 1.0),
                Point3::new(0.0, 0.0, 0.0),
                Point3::new(0.0, 0.0, 0.0),
                Point3::new(2.0, 0.0, 0.0),
                Point3::new(2.0, 2.0, 0.0),
                Point3::new(0.0, 2.0, 0.0),
            );
            let plane = Plane::from_point_normal(
                Point3::new(0.0, 0.0, -1.0),
                Vector3::new(0.0, 0.0, tri_normal_z),
            )
            .unwrap_or_else(|e| panic!("valid plane fixture: {e}"));
            let surface_id = s.surfaces.add(Box::new(plane));
            let v = [
                Point3::new(0.5, 0.5, -1.0),
                Point3::new(1.5, 0.5, -1.0),
                Point3::new(1.0, 1.5, -1.0),
            ];
            let mut loop_ = Loop::new(0, LoopType::Outer);
            for i in 0..3 {
                let curve_id = s.curves.add(Box::new(Line::new(v[i], v[(i + 1) % 3])));
                let edge_id = s.edges.add(Edge::new(
                    0,
                    0,
                    1,
                    curve_id,
                    EdgeOrientation::Forward,
                    ParameterRange::unit(),
                ));
                loop_.add_edge(edge_id, true);
            }
            let outer_loop = s.loops.add(loop_);
            let tri = s.faces.add(Face::new(
                0,
                surface_id,
                outer_loop,
                FaceOrientation::Forward,
            ));
            let outcome = pair_thickness(
                &[rect, tri],
                &s.faces,
                &s.loops,
                &s.edges,
                &s.curves,
                &s.surfaces,
            )
            .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));
            assert!(
                outcome.unverifiable.is_empty(),
                "{:?}",
                outcome.unverifiable
            );
            if expect_pair {
                assert_eq!(outcome.pairs.len(), 1);
                assert!((outcome.pairs[0].thickness.value - 1.0).abs() < 1e-12);
            } else {
                assert!(
                    outcome.pairs.is_empty(),
                    "a gap is not a wall: {:?}",
                    outcome.pairs
                );
            }
        }
    }

    // ----- Refusal flow-through: unsupported surface kind -----

    /// A genuinely RATIONAL patch (weights not all equal) still refuses by
    /// name — the freeform F4 arm proves pairs only for the non-rational
    /// case. (Before F4 this fixture had unit weights and was refused by
    /// the blanket arm; the blanket arm no longer exists.)
    #[test]
    fn rational_nurbs_face_is_unverifiable_regardless_of_partners() {
        let mut s = Stores::new();
        let nurbs = crate::math::nurbs::NurbsSurface::new(
            vec![
                vec![Point3::new(0.0, 0.0, 0.0), Point3::new(0.0, 1.0, 0.0)],
                vec![Point3::new(1.0, 0.0, 0.0), Point3::new(1.0, 1.0, 0.0)],
            ],
            vec![vec![1.0, 1.0], vec![1.0, 2.0]],
            vec![0.0, 0.0, 1.0, 1.0],
            vec![0.0, 0.0, 1.0, 1.0],
            1,
            1,
        )
        .unwrap_or_else(|e| panic!("rational flat NURBS patch fixture: {e}"));
        let surface = crate::primitives::surface::GeneralNurbsSurface { nurbs };
        let surface_id = s.surfaces.add(Box::new(surface));
        let outer_loop = s.loops.add(Loop::new(0, LoopType::Outer));
        let face = Face::new(0, surface_id, outer_loop, FaceOrientation::Forward);
        let face_id = s.faces.add(face);

        let outcome = pair_thickness(
            &[face_id],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));

        assert!(outcome.pairs.is_empty());
        assert_eq!(outcome.unverifiable.len(), 1);
        assert_eq!(outcome.unverifiable[0].face, face_id);
        match &outcome.unverifiable[0].reason {
            UnverifiableReason::UnsupportedSurface { surface_type, .. } => {
                assert_eq!(*surface_type, SurfaceKind::Nurbs)
            }
            other => panic!("expected UnsupportedSurface, got {other:?}"),
        }
    }

    /// A single CLASSIFIABLE freeform face with no partner produces no
    /// pair and no refusal: self-pairing is provably impossible for any
    /// face whose outward normals fit one proper cone (two directions in
    /// a cone of half-angle < π/2 can never oppose across a halfspace) —
    /// see `try_freeform_pair`'s doc.
    #[test]
    fn single_classifiable_freeform_face_is_silently_unpaired() {
        let mut s = Stores::new();
        let face_id = wavy_wall(&mut s, 0.0, 0.1, 0.0, FaceOrientation::Forward);
        let outcome = pair_thickness(
            &[face_id],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));
        assert!(outcome.pairs.is_empty());
        assert!(
            outcome.unverifiable.is_empty(),
            "a classifiable lone freeform face is provably not self-pairing: {:?}",
            outcome.unverifiable
        );
    }

    // ----- Freeform anti-fabrication + refusal-line tests -----

    /// Opposing freeform walls whose footprints provably DON'T overlap
    /// must produce no pair and no refusal — the freeform edition of the
    /// anti-fabrication headline.
    #[test]
    fn non_overlapping_freeform_walls_produce_no_pair() {
        let mut s = Stores::new();
        let a = wavy_wall(&mut s, 1.0, 0.1, 0.0, FaceOrientation::Forward);
        // Shifted +X by 5: footprints [0,3] vs [5,8] — provably disjoint.
        let b = wavy_wall(&mut s, 0.0, 0.0, 5.0, FaceOrientation::Backward);

        let outcome = pair_thickness(
            &[a, b],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));

        assert!(
            outcome.pairs.is_empty(),
            "disjoint footprints must never fabricate a freeform wall pair: {:?}",
            outcome.pairs
        );
        assert!(
            outcome.unverifiable.is_empty(),
            "a proven non-overlap is not a refusal either: {:?}",
            outcome.unverifiable
        );
    }

    /// Mutation proof, raw before/after (mirrors
    /// `mutation_proof_omitting_overlap_check_would_fabricate_a_pair`): a
    /// deliberately-wrong freeform pairing predicate that checks ONLY
    /// cone opposition + nonzero separation — omitting the footprint
    /// conditions — would pair the disjoint walls above.
    #[test]
    fn mutation_proof_freeform_pair_without_footprint_check_would_fabricate() {
        // BEFORE (mutant): opposing cones (+Z vs −Z) and separation 1.0
        // along Z hold regardless of the +5 X-shift — the mutant pairs.
        let axis_a = Vector3::new(0.0, 0.0, 1.0);
        let axis_b = Vector3::new(0.0, 0.0, -1.0);
        let t = 0.1f64; // representative narrow cones
        let mutant_would_pair = axis_b.dot(&(axis_a * -1.0)).clamp(-1.0, 1.0).acos() + t
            < std::f64::consts::FRAC_PI_2
            && 1.0 > OVERLAP_EPS;
        assert!(
            mutant_would_pair,
            "the footprint-free mutant predicate must actually fire, or this test proves \
             nothing about the footprint conditions"
        );

        // AFTER (production): the real analyzer refuses to pair them.
        let mut s = Stores::new();
        let a = wavy_wall(&mut s, 1.0, 0.1, 0.0, FaceOrientation::Forward);
        let b = wavy_wall(&mut s, 0.0, 0.0, 5.0, FaceOrientation::Backward);
        let outcome = pair_thickness(
            &[a, b],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));
        assert!(
            outcome.pairs.is_empty(),
            "production must not pair disjoint-footprint walls the mutant would"
        );
    }

    /// A freeform face whose whole-face normal cone cannot be bounded (a
    /// steep ridge sweeping ~177° of normal directions) refuses BY NAME
    /// at classification — never silently skipped, never guessed.
    #[test]
    fn unboundable_freeform_face_refuses_by_name() {
        let mut s = Stores::new();
        let steep = add_freeform_face(
            &mut s,
            vec![
                vec![Point3::new(0.0, 0.0, 0.0), Point3::new(0.0, 3.0, 0.0)],
                vec![Point3::new(1.5, 0.0, 60.0), Point3::new(1.5, 3.0, 60.0)],
                vec![Point3::new(3.0, 0.0, 0.0), Point3::new(3.0, 3.0, 0.0)],
            ],
            vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            vec![0.0, 0.0, 1.0, 1.0],
            2,
            1,
            FaceOrientation::Forward,
        );
        let outcome = pair_thickness(
            &[steep],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));
        assert!(outcome.pairs.is_empty());
        assert_eq!(outcome.unverifiable.len(), 1);
        match &outcome.unverifiable[0].reason {
            UnverifiableReason::UnsupportedSurface {
                surface_type,
                analyzer,
            } => {
                assert_eq!(*surface_type, SurfaceKind::Nurbs);
                assert!(
                    analyzer.contains("freeform normal cone refused"),
                    "refusal must name the cone failure: {analyzer}"
                );
            }
            other => panic!("expected a named cone refusal, got {other:?}"),
        }
    }

    /// Freeform-vs-cylinder candidates refuse BOTH faces — there is no
    /// prover and no conservative disproof in this slice, and silence
    /// would let `fdm.min_wall` read Pass past a real wall.
    #[test]
    fn freeform_cylinder_candidate_refuses_both_faces() {
        let mut s = Stores::new();
        let wall = wavy_wall(&mut s, 0.0, 0.1, 0.0, FaceOrientation::Forward);
        let cyl = s.add_full_cylinder_face(
            Point3::new(1.5, 1.5, 3.0),
            Vector3::Z,
            1.0,
            0.0,
            2.0,
            FaceOrientation::Backward,
        );
        let outcome = pair_thickness(
            &[wall, cyl],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));
        assert!(outcome.pairs.is_empty());
        let flagged: Vec<FaceId> = outcome.unverifiable.iter().map(|u| u.face).collect();
        assert!(
            flagged.contains(&wall) && flagged.contains(&cyl),
            "both faces of the undecidable cross-kind candidate must refuse: {flagged:?}"
        );
    }

    #[test]
    fn dangling_face_ref_is_an_error_not_a_refusal() {
        let s = Stores::new();
        let result = pair_thickness(&[999], &s.faces, &s.loops, &s.edges, &s.curves, &s.surfaces);
        assert!(matches!(
            result,
            Err(DfmError::DanglingFaceRef { face: 999 })
        ));
    }

    // ----- Freeform F4 fixtures -----

    /// Untrimmed (empty outer loop — the full-patch convention) freeform
    /// face over the given control grid.
    fn add_freeform_face(
        s: &mut Stores,
        control_points: Vec<Vec<Point3>>,
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        degree_u: usize,
        degree_v: usize,
        orientation: FaceOrientation,
    ) -> FaceId {
        let n_u = control_points.len();
        let n_v = control_points[0].len();
        let nurbs = crate::math::nurbs::NurbsSurface::new(
            control_points,
            vec![vec![1.0; n_v]; n_u],
            knots_u,
            knots_v,
            degree_u,
            degree_v,
        )
        .unwrap_or_else(|e| panic!("valid freeform fixture patch: {e}"));
        let surface = crate::primitives::surface::GeneralNurbsSurface { nurbs };
        let surface_id = s.surfaces.add(Box::new(surface));
        let outer_loop = s.loops.add(Loop::new(0, LoopType::Outer));
        let face = Face::new(0, surface_id, outer_loop, orientation);
        s.faces.add(face)
    }

    /// Gently wavy degree (2,1) patch over x ∈ [0,3], y ∈ [0,3]:
    /// z = z0 + 0.2·amp·u(1−u)... precisely z = z0 + amp·B1(u)·0.5·2 —
    /// z-control (z0, z0 + amp, z0), so z sweeps [z0, z0 + amp/2] on the
    /// true surface while the control hull reaches z0 + amp.
    fn wavy_wall(s: &mut Stores, z0: f64, amp: f64, x_shift: f64, o: FaceOrientation) -> FaceId {
        add_freeform_face(
            s,
            vec![
                vec![Point3::new(x_shift, 0.0, z0), Point3::new(x_shift, 3.0, z0)],
                vec![
                    Point3::new(x_shift + 1.5, 0.0, z0 + amp),
                    Point3::new(x_shift + 1.5, 3.0, z0 + amp),
                ],
                vec![
                    Point3::new(x_shift + 3.0, 0.0, z0),
                    Point3::new(x_shift + 3.0, 3.0, z0),
                ],
            ],
            vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            vec![0.0, 0.0, 1.0, 1.0],
            2,
            1,
            o,
        )
    }

    /// RED-FIRST HEADLINE for freeform F4 (freeform-coverage spec §5): two
    /// provably opposing freeform walls with provably overlapping
    /// footprints and a provably positive gap must report a PROVEN pair
    /// with a bounded thickness — not the blanket freeform refusal. This
    /// test failed (no pairs, blanket `UnsupportedSurface` refusals)
    /// before the freeform arm existed — the RED evidence for this slice.
    #[test]
    fn opposing_freeform_walls_report_a_proven_bounded_pair() {
        let mut s = Stores::new();
        // A: the wavy top near z = 1, outward normal ≈ +Z. B: the flat
        // underside at z = 0, outward ≈ −Z. The material is between them.
        // (Until 2026-12-23 this fixture had both the other way round, so
        // the "wall" it proved was the air between two separate bodies.)
        let a = wavy_wall(&mut s, 1.0, 0.1, 0.0, FaceOrientation::Forward);
        let b = wavy_wall(&mut s, 0.0, 0.0, 0.0, FaceOrientation::Backward);

        let outcome = pair_thickness(
            &[a, b],
            &s.faces,
            &s.loops,
            &s.edges,
            &s.curves,
            &s.surfaces,
        )
        .unwrap_or_else(|e| panic!("malformed-input free fixture: {e}"));

        assert_eq!(
            outcome.pairs.len(),
            1,
            "provably opposing freeform walls must produce a proven bounded pair \
             (freeform F4), got pairs {:?} / unverifiable {:?}",
            outcome.pairs,
            outcome.unverifiable
        );
        let pair = &outcome.pairs[0];
        // True separations sweep [1.0, 1.05] (the bump curves away from
        // B); the reported value is a proven FLOOR of the separation, so
        // it must sit at/just under 1.0 — never above the true minimum.
        assert!(
            pair.thickness.value >= 0.85 && pair.thickness.value <= 1.0 + 1e-9,
            "thickness floor should be at or just under 1.0: {:?}",
            pair.thickness
        );
        // The pair carries its PROVEN enclosure and bounded provenance,
        // and the enclosure must contain the true separation range.
        let bound = pair
            .thickness
            .bound
            .unwrap_or_else(|| panic!("bounded thickness must carry its enclosure"));
        assert!(
            bound.lo <= 1.0 + 1e-9 && bound.hi >= 1.05 - 1e-9,
            "thickness enclosure [{}, {}] must contain the true [1.0, 1.05]",
            bound.lo,
            bound.hi
        );
        assert!(
            matches!(
                pair.thickness.derivation,
                Derivation::BoundedAnalytic { .. }
            ),
            "freeform pair thickness must carry BoundedAnalytic provenance: {:?}",
            pair.thickness.derivation
        );
        assert!(
            outcome.unverifiable.is_empty(),
            "a fully proven pair leaves nothing to refuse: {:?}",
            outcome.unverifiable
        );
    }

    /// The same two patches with their outward sides turned towards each
    /// other look at one another across AIR: a gap, not a wall.
    #[test]
    fn f2_freeform_faces_across_air_are_not_a_wall() {
        let run = |low: FaceOrientation, high: FaceOrientation| {
            let mut s = Stores::new();
            let a = wavy_wall(&mut s, 0.0, 0.0, 0.0, low);
            let b = wavy_wall(&mut s, 1.0, 0.1, 0.0, high);
            pair_thickness(
                &[a, b],
                &s.faces,
                &s.loops,
                &s.edges,
                &s.curves,
                &s.surfaces,
            )
            .unwrap_or_else(|e| panic!("{e}"))
        };
        let wall = run(FaceOrientation::Backward, FaceOrientation::Forward);
        assert_eq!(wall.pairs.len(), 1, "material between: {wall:?}");
        let air = run(FaceOrientation::Forward, FaceOrientation::Backward);
        assert!(air.pairs.is_empty(), "air between: {:?}", air.pairs);
        assert!(air.unverifiable.is_empty(), "{:?}", air.unverifiable);
    }
}

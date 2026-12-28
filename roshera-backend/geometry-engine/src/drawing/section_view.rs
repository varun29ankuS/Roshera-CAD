//! Section (cross-section) views for engineering drawings.
//!
//! A section view cuts the solid on a plane and draws the resulting filled
//! cross-section: the cut OUTLINE (boundary of the sectioned material) plus
//! 45° HATCHING over the solid region — the ISO 128 convention that
//! distinguishes "cut solid material" from voids/holes. Unlike the projected
//! orthographic views, a section reveals INTERNAL features (bores, counterbores,
//! webs) that hidden lines only hint at.
//!
//! The cut itself reuses the kernel's [`section_solid_by_plane`], which returns
//! the cross-section as triangulated [`SectionCap`]s lying on the plane. We
//! project those into the plane's own 2D frame, trace the boundary for the
//! outline, and scan-fill the triangles for the hatch.

use std::collections::{HashMap, HashSet};

use crate::math::{Point3, Tolerance, Vector3};
use crate::operations::section::{section_solid_by_plane, SectionCap};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Cylinder;
use crate::primitives::topology_builder::BRepModel;
use crate::queries::raycast::ray_hit_face_t;
use crate::queries::raycast::{FaceTrimCache, RayUndecided};

use super::centerlines::{dedup_centerlines, extend_segment, face_axial_extent, Centerline};
use super::projection::DEFAULT_CURVE_SAMPLES;
use super::types::{
    Polyline2d, ProjectedView, ProjectedViewId, ProjectionType, ViewExtent, ViewSource,
};

// The caps of one plane cut depend on the part and the plane only, never on
// the paper or the scale; a sheet search draws its section on several sheets,
// twice each (measured at unit scale, then placed), and on part 109 one cut is
// 15 s. While a [`SectionCacheScope`] is held, a cut is made once and reused --
// for the model the scope was opened on only, the same discipline as the
// hidden-line cache (`super::visibility::VisibilityCacheScope`).
thread_local! {
    static SECTION_CACHE: std::cell::RefCell<Option<SectionCache>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Plane cuts made on this thread (a cache hit makes none).
    static SECTION_CUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One plane cut: the solid and the plane's exact bits.
type SectionKey = (SolidId, [u64; 3], [u64; 3]);

struct SectionCache {
    /// Address of the model the scope was opened on.
    model: usize,
    entries: HashMap<SectionKey, Result<Vec<SectionCap>, crate::operations::OperationError>>,
    /// What each cut shows beyond the plane ([`back_of_plane_outline`]), in
    /// the plane's own frame: like the cut, it depends on the part and the
    /// plane only, and seeing it is a ray test per edge sample.
    beyond: HashMap<SectionKey, Vec<Polyline2d>>,
}

/// Holds the section cache open for one drawing build over `model`.
pub(crate) struct SectionCacheScope<'m> {
    previous: Option<SectionCache>,
    /// This scope opened the cache (and so closes it).
    owns: bool,
    _model: std::marker::PhantomData<&'m BRepModel>,
}

impl<'m> SectionCacheScope<'m> {
    /// Open a cache scope over `model`. Inside a scope already open over the
    /// SAME model this one keeps that scope's cache (it is the same snapshot:
    /// the outer scope holds the model for its whole life) and closing it
    /// leaves the cache to the outer scope; over another model it opens a
    /// fresh one. Opened fresh every time, a check nested in a drawing build
    /// or a certificate threw the cache away and built it all again.
    pub(crate) fn enter(model: &'m BRepModel) -> Self {
        let here = model as *const BRepModel as usize;
        let joined =
            SECTION_CACHE.with(|c| c.borrow().as_ref().is_some_and(|cache| cache.model == here));
        if joined {
            return Self {
                previous: None,
                owns: false,
                _model: std::marker::PhantomData,
            };
        }
        let fresh = SectionCache {
            model: here,
            entries: HashMap::new(),
            beyond: HashMap::new(),
        };
        let previous = SECTION_CACHE.with(|c| c.borrow_mut().replace(fresh));
        Self {
            previous,
            owns: true,
            _model: std::marker::PhantomData,
        }
    }
}

impl Drop for SectionCacheScope<'_> {
    fn drop(&mut self) {
        if !self.owns {
            return;
        }
        let previous = self.previous.take();
        SECTION_CACHE.with(|c| *c.borrow_mut() = previous);
    }
}

/// The caps of `solid_id` cut by the plane, from the open scope's cache
/// when it holds them (`None`: the cut failed).
fn section_key(solid_id: SolidId, plane_origin: Point3, plane_normal: Vector3) -> SectionKey {
    (
        solid_id,
        [
            plane_origin.x.to_bits(),
            plane_origin.y.to_bits(),
            plane_origin.z.to_bits(),
        ],
        [
            plane_normal.x.to_bits(),
            plane_normal.y.to_bits(),
            plane_normal.z.to_bits(),
        ],
    )
}

pub(super) fn cut_caps(
    model: &BRepModel,
    solid_id: SolidId,
    plane_origin: Point3,
    plane_normal: Vector3,
) -> Result<Vec<SectionCap>, crate::operations::OperationError> {
    let key = section_key(solid_id, plane_origin, plane_normal);
    let here = model as *const BRepModel as usize;
    let hit = SECTION_CACHE.with(|c| {
        c.borrow()
            .as_ref()
            .filter(|cache| cache.model == here)
            .and_then(|cache| cache.entries.get(&key).cloned())
    });
    if let Some(caps) = hit {
        return caps;
    }
    #[cfg(test)]
    SECTION_CUTS.with(|c| c.set(c.get() + 1));
    let caps = section_solid_by_plane(
        model,
        solid_id,
        plane_origin,
        plane_normal,
        Tolerance::default(),
    );
    SECTION_CACHE.with(|c| {
        if let Some(cache) = c.borrow_mut().as_mut().filter(|cache| cache.model == here) {
            cache.entries.insert(key, caps.clone());
        }
    });
    caps
}

/// Hatch pitch ON PAPER, millimetres, measured square to the hatch lines.
///
/// ISO 128-50 hatching is a paper convention: the same 45° lines at the same
/// spacing whatever the view's scale. The first version fixed the spacing in
/// MODEL units (a step of 4.0, 2.83 square to the lines), so it printed at
/// 0.57 mm on a 1:5 sheet (a grey smear) and 5.7 mm at 2:1. 3 mm sits in the
/// 2-4 mm band drafters use for sections of ordinary size.
pub const HATCH_PITCH_PAPER_MM: f64 = 3.0;

/// Hatch line spacing in VIEW (model) units for a view drawn at `scale`, as
/// the step of `c` in the lines `y = x + c`: the square pitch times sqrt(2),
/// divided by the scale, so the printed pitch is [`HATCH_PITCH_PAPER_MM`] at
/// every scale. A non-finite or non-positive scale is treated as 1:1.
///
/// `pub(crate)`: the D1 harness invariant in `drawing/verify.rs`
/// (`section_shows_only_hatch`) uses the same spacing as its tolerance margin
/// so the check stays honest about what "beyond the hatched footprint" means
/// in THIS renderer, rather than duplicating the number.
pub(crate) fn hatch_spacing(scale: f64) -> f64 {
    let s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    HATCH_PITCH_PAPER_MM * std::f64::consts::SQRT_2 / s
}

/// Build a SECTION view: cut `solid_id` on the plane `(origin, normal)` and
/// return a [`ProjectedView`] whose polylines are the cut outline plus 45°
/// hatching, placed at `pos` (sheet mm) with the given `scale`.
///
/// The view's 2D frame is the plane's in-plane basis `(u, v)` with `u =
/// normal.perpendicular()`; world point `p` maps to `(p−origin)·u, (p−origin)·v`.
/// Returns `Ok(None)` when the plane misses the solid (no material to section),
/// and [`ProjectionError::OcclusionUndecided`] when what stands in front of an
/// edge beyond the cut cannot be decided (a face on a surface the ray solver
/// cannot intersect exactly): the view is refused, not drawn with that face
/// transparent.
#[allow(clippy::too_many_arguments)]
pub fn section_view(
    model: &BRepModel,
    solid_id: SolidId,
    part_id: uuid::Uuid,
    plane_origin: Point3,
    plane_normal: Vector3,
    name: &str,
    pos: [f64; 2],
    scale: f64,
) -> Result<Option<ProjectedView>, super::projection::ProjectionError> {
    let undecided = std::sync::OnceLock::new();
    let cut_failed = std::sync::OnceLock::new();
    let view = section_view_inner(
        model,
        solid_id,
        part_id,
        plane_origin,
        plane_normal,
        name,
        pos,
        scale,
        &undecided,
        &cut_failed,
    );
    if let Some(e) = cut_failed.into_inner() {
        return Err(super::projection::ProjectionError::SectionCut(e));
    }
    match undecided.into_inner() {
        Some(u) => Err(super::projection::ProjectionError::OcclusionUndecided(u)),
        None => Ok(view),
    }
}

/// The page of a view square to the unit direction `n`, which points at its
/// viewer: the view's right and up in the world. The world's vertical stays
/// vertical on the paper -- an arbitrary frame could stand a long part on its
/// end, a tall sliver that starves the layout of scale. For `n` along Z, world
/// Y is up.
///
/// `right x up = n` (load-bearing for the cutting line's arrows): with v
/// square to n, u = v × n gives u × v = (v×n)×v = n(v·v) − v(v·n) = n.
pub(super) fn page_axes(n: Vector3) -> Option<(Vector3, Vector3)> {
    let square_to_n = |d: Vector3| (d - n * n.dot(&d)).normalize().ok();
    let up = square_to_n(Vector3::Z).or_else(|| square_to_n(Vector3::Y))?;
    Some((up.cross(&n), up))
}

#[allow(clippy::too_many_arguments)]
fn section_view_inner(
    model: &BRepModel,
    solid_id: SolidId,
    part_id: uuid::Uuid,
    plane_origin: Point3,
    plane_normal: Vector3,
    name: &str,
    pos: [f64; 2],
    scale: f64,
    undecided: &std::sync::OnceLock<RayUndecided>,
    cut_failed: &std::sync::OnceLock<crate::operations::OperationError>,
) -> Option<ProjectedView> {
    // Each stage timed under the profile: part 109's sheet spent over twelve
    // minutes in here with no line printed.
    let prof = super::dimensioning::draw_profile_enabled();
    let mut t_stage = std::time::Instant::now();
    let mut stage = |what: &str| {
        if prof {
            eprintln!(
                "[draw-profile]     section {what}: {:.1} ms",
                t_stage.elapsed().as_secs_f64() * 1e3
            );
        }
        t_stage = std::time::Instant::now();
    };
    let caps = match cut_caps(model, solid_id, plane_origin, plane_normal) {
        Ok(caps) => caps,
        Err(e) => {
            let _ = cut_failed.set(e);
            return None;
        }
    };
    stage("section_solid_by_plane");
    if caps.is_empty() {
        return None;
    }

    let n = plane_normal.normalize().ok()?;
    let (u, v) = page_axes(n)?;
    // The plane's own point nearest the world origin: the page is then the
    // projection `project_point` gives for this view's rotation, and what is
    // measured on the part lands on the section's own lines. Drawn from the
    // point the caller cut at, a dimension stood off by that point.
    let along = n.dot(&(plane_origin - Point3::ORIGIN));
    let plane_origin = Point3::ORIGIN + n * along;
    let to2d = |p: Point3| -> [f64; 2] {
        let d = p - plane_origin;
        [d.dot(&u), d.dot(&v)]
    };

    // Project every cap's triangles into the plane frame (2D), keeping triangle
    // connectivity for the hatch scan-fill and counting undirected edges for the
    // boundary outline.
    let mut tris2d: Vec<[[f64; 2]; 3]> = Vec::new();
    let mut edge_count: std::collections::HashMap<(i64, i64, i64, i64), ([f64; 2], [f64; 2], u32)> =
        std::collections::HashMap::new();
    let q = |a: f64| (a * 1e4).round() as i64;
    for cap in &caps {
        push_cap(cap, &to2d, &mut tris2d, &mut edge_count, &q);
    }
    stage("caps to 2d");
    if tris2d.is_empty() {
        return None;
    }

    // The cut OUTLINE (boundary of sectioned material) and the 45° HATCH
    // (material texture) are kept in SEPARATE vecs (campaign #55 Slice 1): the
    // outline is geometry a readback can answer about; the hatch is *evidence
    // of material*, answered as such, never as geometry.
    let mut polylines: Vec<Polyline2d> = Vec::new();
    let mut hatch: Vec<Polyline2d> = Vec::new();
    // Outline = edges used by exactly one triangle (the section boundary).
    let mut outline: Vec<([f64; 2], [f64; 2])> = Vec::new();
    for (a, b, c) in edge_count.values() {
        if *c == 1 {
            polylines.push(Polyline2d::from_points(vec![*a, *b]));
            outline.push((*a, *b));
        }
    }

    // 2D extent of the CUT ITSELF (the sectioned triangles only) — this
    // deliberately stays scoped to the material actually cut, because it
    // also bounds the 45° hatch sweep below; widening it to the back-of-
    // plane outline would waste sweep lines outside any triangle (harmless,
    // since `tri_hatch_span` still filters against `tris2d`, but pointless).
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for t in &tris2d {
        for p in t {
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
        }
    }

    // D1 (2026-08-16 finding): the cut cross-section alone reads as
    // disconnected hatched confetti — nothing ties the bands together into a
    // part. Add the REAL geometry a section reveals beyond the cut: every
    // solid edge behind the plane (the far bore wall, the far side of a
    // bolt hole, the outer profile), clipped at the plane, and only where
    // nothing stands in front of it: the cut face itself, or the kept
    // material between the plane and the edge (see `back_of_plane_outline`).
    let key = section_key(solid_id, plane_origin, plane_normal);
    let here = model as *const BRepModel as usize;
    let cached = SECTION_CACHE.with(|c| {
        c.borrow()
            .as_ref()
            .filter(|cache| cache.model == here)
            .and_then(|cache| cache.beyond.get(&key).cloned())
    });
    let beyond = match cached {
        Some(lines) => lines,
        None => {
            let cut = CutIndex::new(&tris2d, &outline);
            let lines =
                back_of_plane_outline(model, solid_id, plane_origin, n, u, v, &cut, undecided);
            // Lines classified while an occlusion ray went unanswered are
            // never kept: the view is refused.
            if undecided.get().is_none() {
                SECTION_CACHE.with(|c| {
                    if let Some(cache) = c.borrow_mut().as_mut().filter(|cache| cache.model == here)
                    {
                        cache.beyond.insert(key, lines.clone());
                    }
                });
            }
            lines
        }
    };
    polylines.extend(beyond);
    stage("back_of_plane_outline");
    let centerlines = section_centerlines(model, solid_id, plane_origin, n, u, v);
    stage("section_centerlines");
    let page = super::thread_marks::Page {
        origin: plane_origin,
        right: u,
        up: v,
        cut: true,
    };
    let holes = super::thread_marks::threaded_holes(model, solid_id);
    let thread_marks = super::thread_marks::thread_marks(model, &holes, &page, &[], &[]);

    // The view's DECLARED extent additionally folds in the back-of-plane
    // OUTLINE just added, so nothing the caller places on the sheet is
    // silently clipped out of the view's own reported bounds (the hatch
    // sweep above already ran against the tighter tris2d-only range).
    //
    // Deliberately NOT folding in `centerlines`: a chain-line's endpoints
    // are `extend_segment`'s ISO-128 OVERSHOOT past the feature it marks —
    // annotation, not physical cross-section geometry. This view's extent
    // is a measurement of the cut ("the section spans 60×12"), read by
    // `ring_plate_section_shows_bore_voids` and by the layout solver; a
    // section through a feature whose axis runs parallel to `v` (as every
    // bore here does) would otherwise report itself several mm taller than
    // the material actually is, purely because of a drafting-convention
    // annotation extending past it. Confirmed empirically on the ring-plate
    // fixture: folding centerlines in reported 12mm of true thickness as
    // 17.4mm (0 − 2.7 to 12 + 2.7, exactly `extend_segment`'s
    // `len·0.1 + 1.5` overshoot at each end of a 12mm span).
    let (mut ext_min_x, mut ext_min_y, mut ext_max_x, mut ext_max_y) = (min_x, min_y, max_x, max_y);
    for pl in &polylines {
        for p in &pl.points {
            ext_min_x = ext_min_x.min(p[0]);
            ext_min_y = ext_min_y.min(p[1]);
            ext_max_x = ext_max_x.max(p[0]);
            ext_max_y = ext_max_y.max(p[1]);
        }
    }

    // 45° hatch (direction (1,1)): lines of constant c = y − x. For each line,
    // clip against every triangle and draw the covered intervals — using the
    // triangles (not even-odd) so holes/bores stay correctly UN-hatched.
    let c_lo = min_y - max_x;
    let c_hi = max_y - min_x;
    let spacing = hatch_spacing(scale);
    let mut c = (c_lo / spacing).ceil() * spacing;
    while c < c_hi {
        let mut spans: Vec<(f64, f64)> = Vec::new();
        for t in &tris2d {
            if let Some((s0, s1)) = tri_hatch_span(t, c) {
                spans.push((s0.min(s1), s0.max(s1)));
            }
        }
        // Merge overlapping spans (parametrised by x along the line y = x + c).
        spans.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut cur: Option<(f64, f64)> = None;
        for (s0, s1) in spans {
            match cur {
                Some((b0, e1)) if s0 <= e1 + 1e-9 => {
                    cur = Some((b0, e1.max(s1)));
                }
                Some((b0, b1)) => {
                    hatch.push(Polyline2d::from_points(vec![[b0, b0 + c], [b1, b1 + c]]));
                    cur = Some((s0, s1));
                }
                None => cur = Some((s0, s1)),
            }
        }
        if let Some((b0, b1)) = cur {
            hatch.push(Polyline2d::from_points(vec![[b0, b0 + c], [b1, b1 + c]]));
        }
        c += spacing;
    }
    stage(&format!("hatch ({} triangles)", tris2d.len()));

    Some(ProjectedView {
        id: ProjectedViewId::new(),
        name: name.to_string(),
        projection: ProjectionType::Custom {
            rotation: [u.x, u.y, u.z, v.x, v.y, v.z, n.x, n.y, n.z],
        },
        source: ViewSource::Part { part_id, solid_id },
        position_mm: pos,
        scale,
        polylines,
        extent: ViewExtent {
            min_x: ext_min_x,
            min_y: ext_min_y,
            max_x: ext_max_x,
            max_y: ext_max_y,
        },
        dimensions: Vec::new(),
        centerlines,
        thread_marks,
        hidden_polylines: Vec::new(),
        circles: Vec::new(),
        hidden_circles: Vec::new(),
        ellipses: Vec::new(),
        hidden_ellipses: Vec::new(),
        show_hidden: true,
        shaded_raster: None,
        hatch_polylines: hatch,
        // The section outline carries no per-edge provenance (`SectionCap` has
        // no per-face lineage — Slice 1-2 finding); empty → readback refuses.
        polyline_sources: Vec::new(),
    })
}

#[allow(clippy::type_complexity)]
fn push_cap(
    cap: &SectionCap,
    to2d: &impl Fn(Point3) -> [f64; 2],
    tris2d: &mut Vec<[[f64; 2]; 3]>,
    edge_count: &mut std::collections::HashMap<(i64, i64, i64, i64), ([f64; 2], [f64; 2], u32)>,
    q: &impl Fn(f64) -> i64,
) {
    for idx in &cap.indices {
        let p: [[f64; 2]; 3] = [
            to2d(cap.vertices[idx[0] as usize]),
            to2d(cap.vertices[idx[1] as usize]),
            to2d(cap.vertices[idx[2] as usize]),
        ];
        tris2d.push(p);
        for k in 0..3 {
            let a = p[k];
            let b = p[(k + 1) % 3];
            let (ka, kb) = ((q(a[0]), q(a[1])), (q(b[0]), q(b[1])));
            let key = if ka <= kb {
                (ka.0, ka.1, kb.0, kb.1)
            } else {
                (kb.0, kb.1, ka.0, ka.1)
            };
            edge_count
                .entry(key)
                .and_modify(|e| e.2 += 1)
                .or_insert((a, b, 1));
        }
    }
}

/// Intersect the line `y = x + c` with triangle `t`; return the x-span
/// `[x0, x1]` of the covered segment, or `None` if the line misses.
fn tri_hatch_span(t: &[[f64; 2]; 3], c: f64) -> Option<(f64, f64)> {
    // f(p) = p.y − p.x − c; the line is f = 0. Collect crossings on the edges.
    let f = |p: &[f64; 2]| p[1] - p[0] - c;
    let fv = [f(&t[0]), f(&t[1]), f(&t[2])];
    let mut xs: Vec<f64> = Vec::with_capacity(2);
    for k in 0..3 {
        let (a, b) = (t[k], t[(k + 1) % 3]);
        let (fa, fb) = (fv[k], fv[(k + 1) % 3]);
        if (fa <= 0.0 && fb > 0.0) || (fa > 0.0 && fb <= 0.0) {
            let s = fa / (fa - fb);
            xs.push(a[0] + s * (b[0] - a[0]));
        }
    }
    if xs.len() == 2 {
        Some((xs[0], xs[1]))
    } else {
        None
    }
}

/// Samples along a straight edge behind the plane: enough that a stretch of
/// it seen through a bore between two hidden ends is found.
const LINE_SAMPLES: usize = 9;

/// Samples along the line in which a round face turns away from the viewer.
const OUTLINE_SAMPLES: usize = 33;

/// Halvings of a chord to find where an edge passes behind something: 2^-10
/// of the chord.
const VISIBILITY_BISECTIONS: usize = 10;

/// The cut faces of a section in the plane's 2D frame, indexed for point
/// queries: does the cut cover a point (so whatever lies behind the plane
/// there is hidden by the cut face), away from the cut's own outline?
struct CutIndex<'a> {
    tris: &'a [[[f64; 2]; 3]],
    outline: &'a [([f64; 2], [f64; 2])],
    lo: [f64; 2],
    cell: f64,
    n: usize,
    tri_cells: Vec<Vec<usize>>,
    seg_cells: Vec<Vec<usize>>,
    /// A length small against the cut: how near its outline a point is ON
    /// it, and how near the plane a point is AT it.
    eps: f64,
}

impl<'a> CutIndex<'a> {
    fn new(tris: &'a [[[f64; 2]; 3]], outline: &'a [([f64; 2], [f64; 2])]) -> Self {
        let mut lo = [f64::INFINITY; 2];
        let mut hi = [f64::NEG_INFINITY; 2];
        for p in tris.iter().flatten() {
            for k in 0..2 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        if tris.is_empty() {
            lo = [0.0; 2];
            hi = [0.0; 2];
        }
        let (w, h) = (hi[0] - lo[0], hi[1] - lo[1]);
        let eps = 1e-5 * w.hypot(h) + 1e-3;
        let n = ((tris.len() as f64).sqrt().ceil() as usize).clamp(1, 256);
        let cell = (w.max(h) / n as f64).max(1e-9);
        let mut index = Self {
            tris,
            outline,
            lo,
            cell,
            n,
            tri_cells: vec![Vec::new(); n * n],
            seg_cells: vec![Vec::new(); n * n],
            eps,
        };
        for (i, t) in tris.iter().enumerate() {
            let a = [
                t[0][0].min(t[1][0]).min(t[2][0]),
                t[0][1].min(t[1][1]).min(t[2][1]),
            ];
            let b = [
                t[0][0].max(t[1][0]).max(t[2][0]),
                t[0][1].max(t[1][1]).max(t[2][1]),
            ];
            for c in index.cells(a, b) {
                index.tri_cells[c].push(i);
            }
        }
        for (i, (p, q)) in outline.iter().enumerate() {
            let a = [p[0].min(q[0]) - eps, p[1].min(q[1]) - eps];
            let b = [p[0].max(q[0]) + eps, p[1].max(q[1]) + eps];
            for c in index.cells(a, b) {
                index.seg_cells[c].push(i);
            }
        }
        index
    }

    /// The grid column (k = 0) or row (k = 1) of `x`, clamped to the grid.
    fn at(&self, x: f64, k: usize) -> usize {
        let i = ((x - self.lo[k]) / self.cell).floor();
        if i <= 0.0 {
            0
        } else {
            (i as usize).min(self.n - 1)
        }
    }

    /// The cells a box `[a, b]` touches.
    fn cells(&self, a: [f64; 2], b: [f64; 2]) -> Vec<usize> {
        let (c0, c1, r0, r1) = (
            self.at(a[0], 0),
            self.at(b[0], 0),
            self.at(a[1], 1),
            self.at(b[1], 1),
        );
        let mut out = Vec::with_capacity((c1 - c0 + 1) * (r1 - r0 + 1));
        for r in r0..=r1 {
            for c in c0..=c1 {
                out.push(r * self.n + c);
            }
        }
        out
    }

    /// The cut covers `p`: it lies in a cut triangle, and not on the cut's
    /// outline (an edge behind the plane that projects onto the outline
    /// draws over it, never hidden by it).
    fn covers(&self, p: [f64; 2]) -> bool {
        if self.tris.is_empty() {
            return false;
        }
        let c = self.at(p[1], 1) * self.n + self.at(p[0], 0);
        self.tri_cells[c]
            .iter()
            .any(|&i| in_triangle(&self.tris[i], p))
            && !self.seg_cells[c]
                .iter()
                .any(|&i| segment_distance(self.outline[i], p) <= self.eps)
    }
}

/// The faces of a solid as occluders of the points behind a cutting plane:
/// each with its world box, padded, so a ray segment from the plane to a
/// point tests only the faces whose box it passes through (most faces of a
/// part are nowhere near any one segment), and those with the exact
/// trimmed-face ray test HLR uses ([`ray_hit_face_t`]), sharing one trim
/// cache. Testing every face of the solid per sample made a section of a
/// 125-face part take 12 s.
struct Occluders<'m> {
    faces: Vec<(FaceId, [f64; 3], [f64; 3])>,
    cache: FaceTrimCache<'m>,
}

impl<'m> Occluders<'m> {
    fn new(model: &'m BRepModel, solid_id: SolidId) -> Self {
        let mut faces = Vec::new();
        if let Some(solid) = model.solids.get(solid_id) {
            let mut shells = vec![solid.outer_shell];
            shells.extend_from_slice(&solid.inner_shells);
            shells.extend_from_slice(&solid.peer_shells);
            for sh in shells {
                let Some(shell) = model.shells.get(sh) else {
                    continue;
                };
                for &f in &shell.faces {
                    // A face with no box is always tested.
                    let (lo, hi) = match crate::queries::region::face_world_box(model, f) {
                        Some(b) => {
                            let pad = |a: f64, b: f64| 0.01 * (b - a).abs() + 1e-3;
                            let p = [
                                pad(b.min.x, b.max.x),
                                pad(b.min.y, b.max.y),
                                pad(b.min.z, b.max.z),
                            ];
                            (
                                [b.min.x - p[0], b.min.y - p[1], b.min.z - p[2]],
                                [b.max.x + p[0], b.max.y + p[1], b.max.z + p[2]],
                            )
                        }
                        None => ([f64::NEG_INFINITY; 3], [f64::INFINITY; 3]),
                    };
                    faces.push((f, lo, hi));
                }
            }
        }
        Self {
            faces,
            cache: FaceTrimCache::new(model),
        }
    }

    /// Does a face of the solid cross the segment from `from`, along the unit
    /// `dir`, before `len - eps`?
    fn hide(&self, from: Point3, dir: Vector3, len: f64, eps: f64) -> Result<bool, RayUndecided> {
        let to = from + dir * len;
        let lo = [from.x.min(to.x), from.y.min(to.y), from.z.min(to.z)];
        let hi = [from.x.max(to.x), from.y.max(to.y), from.z.max(to.z)];
        for (f, flo, fhi) in &self.faces {
            if (0..3).all(|k| flo[k] <= hi[k] && fhi[k] >= lo[k])
                && ray_hit_face_t(&self.cache, *f, from, dir, len - eps)?.is_some()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// `p` lies in triangle `t` or on its border. A triangle of no area covers
/// nothing.
fn in_triangle(t: &[[f64; 2]; 3], p: [f64; 2]) -> bool {
    let area =
        (t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[1][1] - t[0][1]) * (t[2][0] - t[0][0]);
    if area.abs() <= 1e-18 {
        return false;
    }
    let side =
        |a: [f64; 2], b: [f64; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let d = [side(t[0], t[1]), side(t[1], t[2]), side(t[2], t[0])];
    let neg = d.iter().any(|x| *x < 0.0);
    let pos = d.iter().any(|x| *x > 0.0);
    !(neg && pos)
}

/// Distance from `p` to the segment `(a, b)`.
fn segment_distance((a, b): ([f64; 2], [f64; 2]), p: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    let t = if len2 <= 0.0 {
        0.0
    } else {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0)
    };
    (p[0] - (a[0] + t * dx)).hypot(p[1] - (a[1] + t * dy))
}

/// The wireframe of `solid_id`'s edges that lie BEHIND the cutting plane —
/// the geometry a real section shows beyond the hatch (D1, 2026-08-16
/// finding): the far bore wall, the far side of a bolt hole, the outer
/// profile. Sampled through the SAME `(plane_origin, u, v, n)` frame the cut
/// itself uses (never `view_matrix_for_projection`'s `ProjectionType::
/// Custom`, which carries no translation and would misplace everything
/// whenever `plane_origin` is off the world origin).
///
/// **Only what is seen.** Drafting convention omits hidden lines from a
/// section, so an edge behind the plane is inked only where nothing stands
/// in front of it: not behind the cut face (`cut` covers its point in the
/// plane), and not behind the kept material between the plane and it (a ray
/// from the plane toward it meets the solid first). Every edge used to be
/// inked: the section of a weld-neck flange through its axis drew the far
/// halves of its outer circles -- the raised face, the plate, the hub's
/// taper -- as lines straight across the open bore, where the bore's far
/// wall hides them (found 2026-12-02 beside Bas Automation's sheet of the
/// same flange). Where visibility changes along an edge, the change is
/// found by bisecting the chord between the two samples.
///
/// **Approximation**: a curve is sampled at [`DEFAULT_CURVE_SAMPLES`] points
/// and a line at [`LINE_SAMPLES`] (a line needs more than its two ends here:
/// what hides it can hide its middle only); a plane crossing between two
/// samples is a single linear interpolation, not a re-intersection of the
/// underlying curve with the plane, and a change of visibility between two
/// samples is bisected on their chord. A stretch shown or hidden between two
/// samples is missed. Never claimed exact.
///
/// **Seam edges are excluded.** A cylinder's lateral face closes its (u, v)
/// parameter rectangle with one seam edge referenced by that face alone
/// (`create_cylinder_topology`'s doc); it sits at the surface's arbitrary
/// `t=0` reference angle, nowhere near the true occluding contour, and
/// would otherwise draw a stray straight line with no drafting meaning. An
/// edge shared by only one distinct face is a seam and is skipped.
fn back_of_plane_outline(
    model: &BRepModel,
    solid_id: SolidId,
    plane_origin: Point3,
    n: Vector3,
    u: Vector3,
    v: Vector3,
    cut: &CutIndex,
    undecided: &std::sync::OnceLock<RayUndecided>,
) -> Vec<Polyline2d> {
    let Some(solid) = model.solids.get(solid_id) else {
        return Vec::new();
    };
    let mut shell_ids = vec![solid.outer_shell];
    shell_ids.extend_from_slice(&solid.inner_shells);
    shell_ids.extend_from_slice(&solid.peer_shells);

    // Pass 1: which DISTINCT faces reference each edge — an edge referenced
    // by exactly one face is a seam (see doc above).
    let mut edge_faces: HashMap<EdgeId, HashSet<FaceId>> = HashMap::new();
    for sh in &shell_ids {
        let Some(shell) = model.shells.get(*sh) else {
            continue;
        };
        for face_id in &shell.faces {
            let Some(face) = model.faces.get(*face_id) else {
                continue;
            };
            let loop_ids = std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied());
            for loop_id in loop_ids {
                let Some(topo_loop) = model.loops.get(loop_id) else {
                    continue;
                };
                for edge_id in &topo_loop.edges {
                    edge_faces.entry(*edge_id).or_default().insert(*face_id);
                }
            }
        }
    }

    let tol = Tolerance::default().distance();
    let depth = |p: Point3| (p - plane_origin).dot(&n);
    let coord2d = |p: Point3| -> [f64; 2] {
        let d = p - plane_origin;
        [d.dot(&u), d.dot(&v)]
    };
    let keep = |d: f64| d <= tol;
    // Is a point behind the plane seen? Not where the cut face covers it,
    // and not where the kept material stands between the plane and it. A
    // point at the plane is the cut's own outline, and seen.
    let eps = cut.eps;
    let occluders = Occluders::new(model, solid_id);
    let seen = |p: Point3| -> bool {
        let d = depth(p);
        if d > -eps {
            return true;
        }
        if cut.covers(coord2d(p)) {
            return false;
        }
        // From the plane in front of `p`, toward it: kept material between.
        // An unanswerable ray is recorded (the view is then refused).
        match occluders.hide(p - n * d, -n, -d, eps) {
            Ok(hidden) => !hidden,
            Err(e) => {
                let _ = undecided.set(e);
                true
            }
        }
    };

    // Draw what is shown of one line, given as points along it.
    let trace = |pts3: &[Point3], out: &mut Vec<Polyline2d>| {
        // Walk consecutive samples, splitting the run wherever a
        // sample stops or starts being shown: behind the plane
        // (the material a section leaves standing once the front
        // half is cut away) and seen.
        let depths: Vec<f64> = pts3.iter().map(|&p| depth(p)).collect();
        let coords: Vec<[f64; 2]> = pts3.iter().map(|&p| coord2d(p)).collect();
        let shown: Vec<bool> = pts3
            .iter()
            .zip(&depths)
            .map(|(&p, &d)| keep(d) && seen(p))
            .collect();
        let mut cur: Vec<[f64; 2]> = Vec::new();
        for i in 0..pts3.len() {
            if shown[i] {
                cur.push(coords[i]);
            } else if cur.len() >= 2 {
                out.push(Polyline2d::from_points(std::mem::take(&mut cur)));
            } else {
                cur.clear();
            }
            if i + 1 < pts3.len() && shown[i] != shown[i + 1] {
                let (d0, d1) = (depths[i], depths[i + 1]);
                let cross = if keep(d0) != keep(d1) {
                    // It crosses the plane: the run ends (or
                    // starts) exactly there.
                    let t = d0 / (d0 - d1);
                    [
                        coords[i][0] + t * (coords[i + 1][0] - coords[i][0]),
                        coords[i][1] + t * (coords[i + 1][1] - coords[i][1]),
                    ]
                } else {
                    // Something comes in front of it: bisect the
                    // chord for where.
                    let (mut a, mut b) = (pts3[i], pts3[i + 1]);
                    for _ in 0..VISIBILITY_BISECTIONS {
                        let mid = a + (b - a) * 0.5;
                        if seen(mid) == shown[i] {
                            a = mid;
                        } else {
                            b = mid;
                        }
                    }
                    coord2d(a + (b - a) * 0.5)
                };
                cur.push(cross);
                if shown[i] {
                    out.push(Polyline2d::from_points(std::mem::take(&mut cur)));
                }
                // else: the cross point starts a new run.
            }
        }
        if cur.len() >= 2 {
            out.push(Polyline2d::from_points(cur));
        }
    };

    let mut visited: HashSet<EdgeId> = HashSet::new();
    let mut out: Vec<Polyline2d> = Vec::new();

    for sh in &shell_ids {
        let Some(shell) = model.shells.get(*sh) else {
            continue;
        };
        for face_id in &shell.faces {
            let Some(face) = model.faces.get(*face_id) else {
                continue;
            };
            let loop_ids = std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied());
            for loop_id in loop_ids {
                let Some(topo_loop) = model.loops.get(loop_id) else {
                    continue;
                };
                for edge_id in &topo_loop.edges {
                    if !visited.insert(*edge_id) {
                        continue;
                    }
                    let faces: Vec<FaceId> = edge_faces
                        .get(edge_id)
                        .into_iter()
                        .flatten()
                        .copied()
                        .collect();
                    match faces[..] {
                        [] | [_] => continue, // seam edge — see doc.
                        [a, b]
                            if super::visibility::is_joint_inside_a_surface(
                                model,
                                *edge_id,
                                [a, b],
                                -n,
                            ) =>
                        {
                            continue
                        }
                        _ => {}
                    }
                    let Some(edge) = model.edges.get(*edge_id) else {
                        continue;
                    };
                    let Some(curve) = model.curves.get(edge.curve_id) else {
                        continue;
                    };
                    // A line is sampled too: what hides it can hide its
                    // middle and not its ends (a far edge seen through a bore).
                    let is_linear = curve.is_linear(Tolerance::default());
                    let n_samples = if is_linear {
                        LINE_SAMPLES
                    } else {
                        DEFAULT_CURVE_SAMPLES.max(2)
                    };
                    let t0 = edge.param_range.start;
                    let t1 = edge.param_range.end;
                    let mut pts3: Vec<Point3> = Vec::with_capacity(n_samples);
                    let mut ok = true;
                    for i in 0..n_samples {
                        let frac = i as f64 / (n_samples - 1) as f64;
                        let t = t0 + (t1 - t0) * frac;
                        match curve.point_at(t) {
                            Ok(p) => pts3.push(p),
                            Err(_) => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if !ok || pts3.len() < 2 {
                        continue;
                    }

                    trace(&pts3, &mut out);
                }
            }
        }
    }
    // Where a round face turns away from the viewer there is a line and no
    // edge: the sides of a boss behind the plane. One IN the plane is the
    // cut's own outline, drawn already.
    for sh in &shell_ids {
        let Some(shell) = model.shells.get(*sh) else {
            continue;
        };
        for &face in &shell.faces {
            for line in super::visibility::face_outlines(model, face, -n, OUTLINE_SAMPLES) {
                if line.iter().any(|&p| depth(p) < -eps) {
                    trace(&line, &mut out);
                }
            }
        }
    }
    out
}

/// Centerlines for `solid_id` through the section's own `(plane_origin, u,
/// v, n)` frame — the same feature `super::centerlines::centerlines`
/// derives for an orthographic view (a chain axis line for a side-on
/// cylindrical feature, a center-mark cross for an end-on one), but mapped
/// through THIS function's own translation-aware projection rather than
/// [`super::projection::view_matrix_for_projection`] (see
/// `back_of_plane_outline`'s doc for why `Custom`'s missing translation
/// disqualifies it here).
///
/// A section's cutting plane is always perpendicular to the dominant bore
/// axis by construction (`choose_section_plane`), so every bore/hole in the
/// part reads side-on here — this is what puts the brief's required
/// "centerline through the bore" on the sheet. Off-plane holes sharing the
/// bore axis direction (e.g. a bolt hole the cut plane does not pass
/// through) also qualify and project to their own axis line; coincident
/// lines collapse via the SAME dedup rule an orthographic view uses.
fn section_centerlines(
    model: &BRepModel,
    solid_id: SolidId,
    plane_origin: Point3,
    n: Vector3,
    u: Vector3,
    v: Vector3,
) -> Vec<Centerline> {
    let Some(solid) = model.solids.get(solid_id) else {
        return Vec::new();
    };
    let mut shells = vec![solid.outer_shell];
    shells.extend_from_slice(&solid.inner_shells);
    shells.extend_from_slice(&solid.peer_shells);

    let to2d = |p: Point3| -> [f64; 2] {
        let d = p - plane_origin;
        [d.dot(&u), d.dot(&v)]
    };

    let mut cands: Vec<Centerline> = Vec::new();
    for sh in shells {
        let Some(shell) = model.shells.get(sh) else {
            continue;
        };
        for &fid in &shell.faces {
            let Some(face) = model.faces.get(fid) else {
                continue;
            };
            let Some(surf) = model.surfaces.get(face.surface_id) else {
                continue;
            };
            let Some(cyl) = surf.as_any().downcast_ref::<Cylinder>() else {
                continue;
            };
            let Ok(axis) = cyl.axis.normalize() else {
                continue;
            };
            let (lo, hi) = face_axial_extent(model, face, cyl.origin, axis)
                .or_else(|| cyl.height_limits.map(|h| (h[0], h[1])))
                .unwrap_or((0.0, 0.0));
            if (hi - lo).abs() < 1e-9 {
                continue;
            }

            // How far the axis tilts out of the section's own image plane
            // (perpendicular to `n`, the view depth): 1 → end-on, 0 →
            // side-on, mirroring `centerlines()`'s `out_of_plane` test.
            let out_of_plane = axis.dot(&n).abs();

            let cl = if out_of_plane > 0.966 {
                let mid = cyl.origin + axis * (0.5 * (lo + hi));
                let c = to2d(mid);
                let r = cyl.radius * 1.18;
                Centerline {
                    kind: "center_mark".to_string(),
                    segments: vec![
                        [c[0] - r, c[1], c[0] + r, c[1]],
                        [c[0], c[1] - r, c[0], c[1] + r],
                    ],
                    entities: vec![fid],
                }
            } else {
                let p_lo = to2d(cyl.origin + axis * lo);
                let p_hi = to2d(cyl.origin + axis * hi);
                let seg = extend_segment(p_lo, p_hi, 0.10, 1.5);
                let dx = seg[2] - seg[0];
                let dy = seg[3] - seg[1];
                if (dx * dx + dy * dy).sqrt() < 2.0 {
                    continue;
                }
                Centerline {
                    kind: "axis".to_string(),
                    segments: vec![seg],
                    entities: vec![fid],
                }
            };
            cands.push(cl);
        }
    }
    dedup_centerlines(cands)
}

#[cfg(test)]
mod back_of_plane_outline_tests {
    use super::*;
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

    fn box_sid(m: &mut BRepModel) -> SolidId {
        match TopologyBuilder::new(m)
            .create_box_3d(8.0, 8.0, 8.0)
            .expect("box")
        {
            GeometryId::Solid(s) => s,
            o => panic!("{o:?}"),
        }
    }

    /// Within one drawing build the same plane cut is made once: the sheet
    /// search draws SECTION A-A on several sheets, twice each, and part
    /// 109's cut takes 15 s. Outside a scope every call cuts again, and a
    /// cut for another model is never served.
    ///
    /// Mutation: skip the cache lookup in `cut_caps` -> two cuts -> RED.
    #[test]
    fn a_plane_cut_is_made_once_per_drawing_build() {
        let mut m = BRepModel::new();
        let sid = box_sid(&mut m);
        let (o, n) = (Point3::new(0.0, 0.0, 0.0), Vector3::new(1.0, 0.0, 0.0));
        let draw = |m: &BRepModel, scale: f64| {
            section_view(
                m,
                sid,
                uuid::Uuid::nil(),
                o,
                n,
                "SECTION A-A",
                [0.0, 0.0],
                scale,
            )
            .expect("hidden lines decided")
        };
        SECTION_CUTS.with(|c| c.set(0));
        {
            let _scope = SectionCacheScope::enter(&m);
            let unit = draw(&m, 1.0).expect("a section");
            let placed = draw(&m, 0.5).expect("a section");
            assert_eq!(unit.polylines.len(), placed.polylines.len());
            assert_eq!(SECTION_CUTS.with(|c| c.get()), 1, "one cut in a scope");
            // Another model is never served the cached cut.
            let mut other = BRepModel::new();
            let other_sid = box_sid(&mut other);
            assert_eq!(other_sid, sid, "fixture: the same solid id in both");
            let _ = section_view(
                &other,
                other_sid,
                uuid::Uuid::nil(),
                o,
                n,
                "S",
                [0.0, 0.0],
                1.0,
            );
            assert_eq!(SECTION_CUTS.with(|c| c.get()), 2, "another model cuts");
        }
        let _ = draw(&m, 1.0);
        assert_eq!(SECTION_CUTS.with(|c| c.get()), 3, "no scope: cut again");
    }

    /// **The keep-side sign, pinned directly.** The rendered flange fixture
    /// cannot discriminate this: its bisected features are mirror-symmetric
    /// about the cutting plane (a bore/hole rim clipped from EITHER side
    /// projects to the same span), so flipping `depth <= tol` to
    /// `depth >= tol` in `back_of_plane_outline` would render pixel-
    /// identical output on that fixture. This test uses an asymmetric setup
    /// instead: an 8×8×8 box centred at the world origin (x ∈ [−4, 4]) cut
    /// by a plane at x = 6, normal +X. Every point of the box has
    /// depth = x − 6 ∈ [−10, −2] — strictly negative, i.e. the WHOLE box is
    /// behind the plane (the material a section keeps) — so the function
    /// must return real edges, not silently drop everything.
    #[test]
    fn box_entirely_behind_the_plane_is_kept() {
        let mut m = BRepModel::new();
        let sid = box_sid(&mut m);
        let n = Vector3::new(1.0, 0.0, 0.0);
        let v = Vector3::new(0.0, 0.0, 1.0);
        let u = v.cross(&n);
        // The plane misses the box: nothing is cut.
        let no_cut = CutIndex::new(&[], &[]);
        let undecided = std::sync::OnceLock::new();
        let out = back_of_plane_outline(
            &m,
            sid,
            Point3::new(6.0, 0.0, 0.0),
            n,
            u,
            v,
            &no_cut,
            &undecided,
        );
        assert!(undecided.get().is_none(), "planes are solved");
        assert!(
            !out.is_empty(),
            "a box entirely BEHIND the cutting plane must produce outline edges"
        );
    }

    /// The mirror of the test above: the SAME box, cut by a plane at
    /// x = −6. Every point now has depth = x − (−6) ∈ [2, 10] — strictly
    /// positive, i.e. the whole box is IN FRONT of the plane, the material
    /// a real section cuts away. `back_of_plane_outline` must return
    /// nothing; a flipped keep-side sign would make this test (and only
    /// this one, among everything else in the crate) go red.
    #[test]
    fn box_entirely_in_front_of_the_plane_is_removed() {
        let mut m = BRepModel::new();
        let sid = box_sid(&mut m);
        let n = Vector3::new(1.0, 0.0, 0.0);
        let v = Vector3::new(0.0, 0.0, 1.0);
        let u = v.cross(&n);
        let no_cut = CutIndex::new(&[], &[]);
        let undecided = std::sync::OnceLock::new();
        let out = back_of_plane_outline(
            &m,
            sid,
            Point3::new(-6.0, 0.0, 0.0),
            n,
            u,
            v,
            &no_cut,
            &undecided,
        );
        assert!(undecided.get().is_none(), "planes are solved");
        assert!(
            out.is_empty(),
            "a box entirely IN FRONT of the cutting plane must produce no \
             outline edges (that material is what a section cuts away); got {out:?}"
        );
    }
}

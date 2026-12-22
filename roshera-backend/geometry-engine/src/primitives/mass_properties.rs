//! Exact analytic mass properties by per-face Gaussian quadrature over the
//! trimmed B-rep surfaces (divergence theorem). Replaces the mesh-tetrahedra
//! path and the one-point/box-approximation analytic path.
//!
//! For an outward-oriented boundary `∂V`, every volume/moment integral reduces
//! to a surface integral, with `n dA = sign·(r_u×r_v) du dv` and
//! `sign = face.orientation.sign()`. One quadrature pass accumulates volume,
//! area, first moments (→ centre of mass) and all six second moments (→ full
//! inertia tensor). See
//! `docs/superpowers/specs/2026-07-09-exact-analytic-mass-properties-design.md`.

use crate::math::{MathResult, Point3, Vector3};
use crate::primitives::face::Face;
use crate::primitives::solid::{
    compute_principal_inertia, Exactness, MassPropMethod, MassPropertiesMethod,
    MassPropertiesProvenance, SolidMassProperties,
};
use crate::primitives::surface::{Surface, SurfaceType};
use crate::primitives::topology_builder::BRepModel;
use crate::tessellation::surface::{get_face_parameter_bounds, is_point_inside_face};

const EPS: f64 = 1e-12;

// 8-point Gauss-Legendre on [-1, 1] (exact for polynomials up to degree 15).
const GL_N: usize = 8;
const GL_X: [f64; GL_N] = [
    -0.9602898564975363,
    -0.7966664774136267,
    -0.5255324099163290,
    -0.1834346424956498,
    0.1834346424956498,
    0.5255324099163290,
    0.7966664774136267,
    0.9602898564975363,
];
const GL_W: [f64; GL_N] = [
    0.1012285362903763,
    0.2223810344533745,
    0.3137066458778873,
    0.3626837833783620,
    0.3626837833783620,
    0.3137066458778873,
    0.2223810344533745,
    0.1012285362903763,
];

/// Raw divergence-theorem moment accumulators (about the world origin) for one
/// face or a whole solid. Composable via `+=`; inner shells contribute via
/// `scaled(-1.0)`.
#[derive(Clone, Copy, Debug, Default)]
pub struct FaceMoments {
    pub area: f64,
    pub volume: f64,
    /// ∫x dV, ∫y dV, ∫z dV
    pub m1: [f64; 3],
    /// ∫x² dV, ∫y² dV, ∫z² dV
    pub m2_diag: [f64; 3],
    /// ∫xy dV, ∫yz dV, ∫zx dV
    pub m2_prod: [f64; 3],
    /// ∫n dA: zero over a closed boundary, whatever its shape.
    pub flux: [f64; 3],
    /// Accumulated absolute error estimate from bounded trim cells.
    pub achieved_err: f64,
}

impl std::ops::AddAssign for FaceMoments {
    fn add_assign(&mut self, o: Self) {
        self.area += o.area;
        self.volume += o.volume;
        self.achieved_err += o.achieved_err;
        for i in 0..3 {
            self.m1[i] += o.m1[i];
            self.m2_diag[i] += o.m2_diag[i];
            self.m2_prod[i] += o.m2_prod[i];
            self.flux[i] += o.flux[i];
        }
    }
}

impl FaceMoments {
    /// Scale the volume/moment terms (area is unsigned and left unchanged).
    pub(crate) fn scaled(mut self, s: f64) -> Self {
        self.volume *= s;
        for i in 0..3 {
            self.m1[i] *= s;
            self.m2_diag[i] *= s;
            self.m2_prod[i] *= s;
            self.flux[i] *= s;
        }
        self
    }
}

/// Accumulate the divergence-theorem contribution of ONE quadrature node.
/// `cross = r_u × r_v` carries the area element; `sign` orients it outward.
pub(crate) fn accumulate_node(
    r: Point3,
    ru: Vector3,
    rv: Vector3,
    sign: f64,
    w: f64,
    out: &mut FaceMoments,
) {
    let cross = ru.cross(&rv);
    out.area += w * cross.magnitude(); // area uses the magnitude, no sign
    let (x, y, z) = (r.x, r.y, r.z);
    let (nx, ny, nz) = (sign * cross.x, sign * cross.y, sign * cross.z);
    for (f, n) in out.flux.iter_mut().zip([nx, ny, nz]) {
        *f += w * n;
    }
    // Volume (symmetric form): ⅓(x·nx + y·ny + z·nz)
    out.volume += w * (x * nx + y * ny + z * nz) / 3.0;
    // First moments: ∫x dV = ½ x² nx, etc.
    out.m1[0] += w * 0.5 * x * x * nx;
    out.m1[1] += w * 0.5 * y * y * ny;
    out.m1[2] += w * 0.5 * z * z * nz;
    // Second moments (diagonal): ∫x² dV = ⅓ x³ nx, etc.
    out.m2_diag[0] += w * x * x * x * nx / 3.0;
    out.m2_diag[1] += w * y * y * y * ny / 3.0;
    out.m2_diag[2] += w * z * z * z * nz / 3.0;
    // Products: ∫xy dV = ½ x² y nx ; ∫yz dV = ½ y² z ny ; ∫zx dV = ½ z² x nz
    out.m2_prod[0] += w * 0.5 * x * x * y * nx;
    out.m2_prod[1] += w * 0.5 * y * y * z * ny;
    out.m2_prod[2] += w * 0.5 * z * z * x * nz;
}

/// Fixed-order tensor-product Gauss quadrature over the UV cell
/// `[u0,u1]×[v0,v1]`, moments taken about `about`. Nodes whose surface eval
/// fails / is non-finite are skipped (they contribute nothing).
fn quad_cell(
    surface: &dyn Surface,
    sign: f64,
    about: Point3,
    u0: f64,
    u1: f64,
    v0: f64,
    v1: f64,
) -> FaceMoments {
    let (hu, hv) = ((u1 - u0) * 0.5, (v1 - v0) * 0.5);
    let (mu, mv) = ((u1 + u0) * 0.5, (v1 + v0) * 0.5);
    let mut acc = FaceMoments::default();
    for i in 0..GL_N {
        let u = mu + hu * GL_X[i];
        for j in 0..GL_N {
            let v = mv + hv * GL_X[j];
            if let Ok(sp) = surface.evaluate_full(u, v) {
                let (r, ru, rv) = (sp.position, sp.du, sp.dv);
                if r.x.is_finite()
                    && r.y.is_finite()
                    && r.z.is_finite()
                    && ru.magnitude().is_finite()
                    && rv.magnitude().is_finite()
                {
                    let w = GL_W[i] * GL_W[j] * hu * hv;
                    accumulate_node(r - about, ru, rv, sign, w, &mut acc);
                }
            }
        }
    }
    acc
}

/// Uniform fixed pre-subdivision per axis (curvature / periodic resolution).
const SUBDIV_FIXED: usize = 8;
/// Hard cap on adaptive trim-boundary recursion. This is the entire
/// no-hangs guarantee — the subdivision can never run away.
const MAX_TRIM_DEPTH: usize = 10;

enum Cls {
    In,
    Out,
    Straddle,
}

/// Classify a UV cell against the face's trim, sampling 4 corners + centre
/// INSET from the exact cell edges so a full-parameter (untrimmed) face — whose
/// loop coincides with the parameter boundary — classifies cleanly as `In`
/// rather than ambiguously straddling.
fn classify(face: &Face, model: &BRepModel, u0: f64, u1: f64, v0: f64, v1: f64) -> Cls {
    let e = 1.0e-3;
    let (lu, ru2) = (u0 + e * (u1 - u0), u1 - e * (u1 - u0));
    let (lv, rv2) = (v0 + e * (v1 - v0), v1 - e * (v1 - v0));
    let pts = [
        (lu, lv),
        (ru2, lv),
        (lu, rv2),
        (ru2, rv2),
        ((u0 + u1) * 0.5, (v0 + v1) * 0.5),
    ];
    let mut n_in = 0usize;
    for (u, v) in pts {
        if is_point_inside_face(u, v, face, model) {
            n_in += 1;
        }
    }
    match n_in {
        5 => Cls::In,
        0 => Cls::Out,
        _ => Cls::Straddle,
    }
}

/// How far, as a fraction of the rectangle's sides, a loop vertex may lie off
/// the rectangle's boundary, and the loop's area differ from the rectangle's,
/// for a face to count as filling its parameter rectangle.
const RECT_FILL_TOL: f64 = 1e-9;

/// True iff the face's outer loop IS its parameter rectangle: every edge
/// straight, every vertex on the rectangle's boundary, and the loop's area the
/// rectangle's. A simple polygon inside a rectangle with the rectangle's area
/// is the rectangle. Sampled points cannot show this: a U whose notch reaches
/// one side has its corners and middle inside it.
fn face_fills_its_rectangle(
    face: &Face,
    model: &BRepModel,
    surface: &dyn Surface,
    (u0, u1, v0, v1): (f64, f64, f64, f64),
) -> bool {
    let (Ok(p00), Ok(p10), Ok(p01)) = (
        surface.point_at(u0, v0),
        surface.point_at(u1, v0),
        surface.point_at(u0, v1),
    ) else {
        return false;
    };
    let (du, dv) = (p10 - p00, p01 - p00);
    let (a, b, c) = (du.dot(&du), du.dot(&dv), dv.dot(&dv));
    let det = a * c - b * b;
    if !(det.is_finite() && det > EPS * a * c) {
        return false;
    }
    // A point's coordinates across the rectangle, (0,0) to (1,1).
    let across = |p: Point3| {
        let w = p - p00;
        let (x, y) = (w.dot(&du), w.dot(&dv));
        ((c * x - b * y) / det, (a * y - b * x) / det)
    };
    let on_boundary = |(s, t): (f64, f64)| {
        let inside = (-RECT_FILL_TOL..=1.0 + RECT_FILL_TOL).contains(&s)
            && (-RECT_FILL_TOL..=1.0 + RECT_FILL_TOL).contains(&t);
        let gap = s
            .abs()
            .min((s - 1.0).abs())
            .min(t.abs())
            .min((t - 1.0).abs());
        inside && gap <= RECT_FILL_TOL
    };
    let Some(lp) = model.loops.get(face.outer_loop) else {
        return false;
    };
    if lp.edges.is_empty() || lp.edges.len() != lp.orientations.len() {
        return false;
    }
    let mut twice_area = 0.0;
    for (&e, &forward) in lp.edges.iter().zip(&lp.orientations) {
        let Some(edge) = model.edges.get(e) else {
            return false;
        };
        if !model
            .curves
            .get(edge.curve_id)
            .is_some_and(|curve| curve.type_name() == "Line")
        {
            return false;
        }
        let (from, to) = if forward {
            (edge.start_vertex, edge.end_vertex)
        } else {
            (edge.end_vertex, edge.start_vertex)
        };
        let (Some(from), Some(to)) = (model.vertices.get(from), model.vertices.get(to)) else {
            return false;
        };
        let (p, q) = (across(from.point()), across(to.point()));
        if !(on_boundary(p) && on_boundary(q)) {
            return false;
        }
        twice_area += p.0 * q.1 - q.0 * p.1;
    }
    (0.5 * twice_area.abs() - 1.0).abs() <= RECT_FILL_TOL
}

/// True iff `face` is a PLANAR face that fully fills its own parameter
/// rectangle (untrimmed): its surface is a plane, it has no inner (hole) loops,
/// and its outer loop is that rectangle ([`face_fills_its_rectangle`]). For such a face the
/// 8-point Gauss quadrature is ALGEBRAICALLY EXACT — the divergence-theorem
/// integrands are polynomials of degree ≤ 5 in (u,v) on a plane, well within
/// the rule's degree-15 exactness — and no trim recursion runs. A solid whose
/// every outer-shell face satisfies this (and which has no inner shells) is
/// therefore integrated exactly AND fast, so its mass properties may be served
/// with `Exactness::Exact`. Curved or trimmed faces fail this test and keep the
/// honest mesh estimate.
pub fn face_is_untrimmed_planar(face: &Face, model: &BRepModel) -> bool {
    if !face.inner_loops.is_empty() {
        return false;
    }
    let surface = match model.surfaces.get(face.surface_id) {
        Some(s) if matches!(s.surface_type(), SurfaceType::Plane) => s,
        _ => return false,
    };
    let (u0, u1, v0, v1) = get_face_parameter_bounds(face, model);
    if !(u0.is_finite() && u1.is_finite() && v0.is_finite() && v1.is_finite())
        || u1 <= u0
        || v1 <= v0
    {
        return false;
    }
    face_fills_its_rectangle(face, model, surface, (u0, u1, v0, v1))
}

/// Gauss quadrature over a cell, but each node kept only if inside the trim.
/// Used for boundary cells that hit the depth cap.
fn quad_cell_masked(
    face: &Face,
    surface: &dyn Surface,
    model: &BRepModel,
    sign: f64,
    u0: f64,
    u1: f64,
    v0: f64,
    v1: f64,
) -> FaceMoments {
    let (hu, hv) = ((u1 - u0) * 0.5, (v1 - v0) * 0.5);
    let (mu, mv) = ((u1 + u0) * 0.5, (v1 + v0) * 0.5);
    let mut acc = FaceMoments::default();
    for i in 0..GL_N {
        let u = mu + hu * GL_X[i];
        for j in 0..GL_N {
            let v = mv + hv * GL_X[j];
            if !is_point_inside_face(u, v, face, model) {
                continue;
            }
            if let Ok(sp) = surface.evaluate_full(u, v) {
                let (r, ru, rv) = (sp.position, sp.du, sp.dv);
                if r.x.is_finite()
                    && r.y.is_finite()
                    && r.z.is_finite()
                    && ru.magnitude().is_finite()
                    && rv.magnitude().is_finite()
                {
                    let w = GL_W[i] * GL_W[j] * hu * hv;
                    accumulate_node(r, ru, rv, sign, w, &mut acc);
                }
            }
        }
    }
    acc
}

/// Recursively integrate a UV cell: interior → exact Gauss; exterior → skip;
/// boundary → subdivide until the depth cap, then masked quadrature.
#[allow(clippy::too_many_arguments)]
fn integrate_cell(
    face: &Face,
    surface: &dyn Surface,
    model: &BRepModel,
    sign: f64,
    u0: f64,
    u1: f64,
    v0: f64,
    v1: f64,
    depth: usize,
    out: &mut FaceMoments,
) {
    match classify(face, model, u0, u1, v0, v1) {
        Cls::Out => {}
        Cls::In => *out += quad_cell(surface, sign, Point3::ZERO, u0, u1, v0, v1),
        Cls::Straddle => {
            if depth >= MAX_TRIM_DEPTH {
                let masked = quad_cell_masked(face, surface, model, sign, u0, u1, v0, v1);
                let full = quad_cell(surface, sign, Point3::ZERO, u0, u1, v0, v1);
                out.achieved_err += (full.volume - masked.volume).abs();
                *out += masked;
            } else {
                let (mu, mv) = ((u0 + u1) * 0.5, (v0 + v1) * 0.5);
                integrate_cell(face, surface, model, sign, u0, mu, v0, mv, depth + 1, out);
                integrate_cell(face, surface, model, sign, mu, u1, v0, mv, depth + 1, out);
                integrate_cell(face, surface, model, sign, u0, mu, mv, v1, depth + 1, out);
                integrate_cell(face, surface, model, sign, mu, u1, mv, v1, depth + 1, out);
            }
        }
    }
}

/// Integrate one oriented, possibly-trimmed face: fixed pre-subdivision for
/// curvature resolution, each coarse cell routed through adaptive trim
/// classification.
pub fn integrate_face(face: &Face, model: &BRepModel, _tol: f64) -> MathResult<FaceMoments> {
    let surface = match model.surfaces.get(face.surface_id) {
        Some(s) => s,
        None => return Ok(FaceMoments::default()),
    };
    let sign = face.orientation.sign();
    let (u0, u1, v0, v1) = get_face_parameter_bounds(face, model);
    if !(u0.is_finite() && u1.is_finite() && v0.is_finite() && v1.is_finite())
        || u1 <= u0
        || v1 <= v0
    {
        return Ok(FaceMoments::default());
    }
    let du = (u1 - u0) / SUBDIV_FIXED as f64;
    let dv = (v1 - v0) / SUBDIV_FIXED as f64;
    let mut acc = FaceMoments::default();
    for iu in 0..SUBDIV_FIXED {
        let cu0 = u0 + du * iu as f64;
        let cu1 = cu0 + du;
        for iv in 0..SUBDIV_FIXED {
            let cv0 = v0 + dv * iv as f64;
            let cv1 = cv0 + dv;
            integrate_cell(face, surface, model, sign, cu0, cu1, cv0, cv1, 0, &mut acc);
        }
    }
    Ok(acc)
}

/// Integrate a whole solid (outer shell +, inner shells −) then assemble.
pub fn integrate_solid(
    solid_id: u32,
    model: &BRepModel,
    density: f64,
    tol: f64,
) -> Option<SolidMassProperties> {
    let solid = model.solids.get(solid_id)?;
    let mut acc = FaceMoments::default();
    if let Some(shell) = model.shells.get(solid.outer_shell) {
        for &fid in &shell.faces {
            if let Some(face) = model.faces.get(fid) {
                if let Ok(fm) = integrate_face(face, model, tol) {
                    acc += fm;
                }
            }
        }
    }
    for &inner in &solid.inner_shells {
        if let Some(sh) = model.shells.get(inner) {
            for &fid in &sh.faces {
                if let Some(face) = model.faces.get(fid) {
                    if let Ok(fm) = integrate_face(face, model, tol) {
                        acc += fm.scaled(-1.0);
                    }
                }
            }
        }
    }
    // Peer shells are sibling BODIES, not cavities — their moments accumulate
    // with the same sign as the outer shell's.
    for &peer in &solid.peer_shells {
        if let Some(sh) = model.shells.get(peer) {
            for &fid in &sh.faces {
                if let Some(face) = model.faces.get(fid) {
                    if let Ok(fm) = integrate_face(face, model, tol) {
                        acc += fm;
                    }
                }
            }
        }
    }
    Some(assemble(acc, density))
}

/// EXACT mass properties for an untrimmed planar polyhedron — the fast exact
/// path. Every outer-shell face MUST already be a planar full-parameter
/// rectangle (the caller proves this with [`face_is_untrimmed_planar`]).
///
/// For such a face the divergence-theorem integrands are polynomials of degree
/// ≤ 3 in `(u, v)` on the plane, so the 8-point Gauss–Legendre rule (exact to
/// degree 15) integrates each face EXACTLY with a SINGLE cell over its full
/// parameter rectangle. Summing the rule over the general path's 64 sub-cells
/// yields the identical value (Gauss is exact on every sub-interval and the
/// integral is additive over the partition) — but the general
/// [`integrate_solid`] pays an `O(SUBDIV_FIXED² · point_in_face)` trim
/// classification per face that is pure waste once the face is known untrimmed.
/// Measured cost on a 6-face box: ~14.6 ms via `integrate_solid` (64 cells ×
/// 5 winding rebuilds each) vs a few µs here.
///
/// Returns `None` if any face's parameter rectangle is degenerate; the caller
/// then keeps the honest mesh estimate.
pub fn integrate_untrimmed_polyhedron(
    solid_id: u32,
    model: &BRepModel,
    density: f64,
) -> Option<SolidMassProperties> {
    let solid = model.solids.get(solid_id)?;
    let shell = model.shells.get(solid.outer_shell)?;
    if shell.faces.is_empty() {
        return None;
    }
    let mut cells = Vec::with_capacity(shell.faces.len());
    let mut lo = Vector3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
    let mut hi = Vector3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for &fid in &shell.faces {
        let face = model.faces.get(fid)?;
        let surface = model.surfaces.get(face.surface_id)?;
        let (u0, u1, v0, v1) = get_face_parameter_bounds(face, model);
        if !(u0.is_finite() && u1.is_finite() && v0.is_finite() && v1.is_finite())
            || u1 <= u0
            || v1 <= v0
        {
            return None;
        }
        for (u, v) in [(u0, v0), (u1, v0), (u0, v1), (u1, v1)] {
            let p = surface.point_at(u, v).ok()?;
            lo = Vector3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
            hi = Vector3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
        }
        cells.push((surface, face.orientation.sign(), u0, u1, v0, v1));
    }
    // Moments about the centre of the faces' box, not the world origin: about
    // the origin a part a distance D away has terms of order D⁵ in its second
    // moments that cancel to its own size, and rounding swamps them. The
    // centre of mass is moved back after; the inertia about the centre of mass
    // does not depend on where the moments were taken.
    let about = (lo + hi) * 0.5;
    let mut acc = FaceMoments::default();
    for (surface, sign, u0, u1, v0, v1) in cells {
        // Single exact Gauss cell over the full rectangle — no trim
        // classification, no adaptive subdivision, no point-in-face tests.
        acc += quad_cell(surface, sign, about, u0, u1, v0, v1);
    }
    let mut props = assemble(acc, density);
    props.center_of_mass = props.center_of_mass + about;
    Some(props)
}

/// Assemble raw origin moments into a full `SolidMassProperties`: centre of
/// mass, inertia tensor (parallel-axis-shifted to the CoM), principal
/// moments/axes (Jacobi) and radius of gyration.
pub fn assemble(m: FaceMoments, density: f64) -> SolidMassProperties {
    let v = m.volume; // signed; + for an outward-oriented outer shell
    let vol = v.abs();
    // Normalise so the moments match a positive volume regardless of the
    // aggregate winding sign.
    let s = if v < 0.0 { -1.0 } else { 1.0 };
    let mass = vol * density;

    let com = if vol > EPS {
        Point3::new(s * m.m1[0] / vol, s * m.m1[1] / vol, s * m.m1[2] / vol)
    } else {
        Point3::ZERO
    };

    // Density-1 origin second moments, sign-normalised.
    let (ixx0, iyy0, izz0) = (s * m.m2_diag[0], s * m.m2_diag[1], s * m.m2_diag[2]);
    let (ixy0, iyz0, izx0) = (s * m.m2_prod[0], s * m.m2_prod[1], s * m.m2_prod[2]);

    // Inertia tensor about the origin (× density). Products of inertia negated.
    let d = density;
    let mut it = [
        [d * (iyy0 + izz0), -d * ixy0, -d * izx0],
        [-d * ixy0, d * (ixx0 + izz0), -d * iyz0],
        [-d * izx0, -d * iyz0, d * (ixx0 + iyy0)],
    ];

    // Parallel-axis shift origin → CoM: I_cm = I_o − m(|c|²·𝟙 − c cᵀ).
    let c = [com.x, com.y, com.z];
    let c2 = c[0] * c[0] + c[1] * c[1] + c[2] * c[2];
    for i in 0..3 {
        for j in 0..3 {
            let delta = if i == j { c2 } else { 0.0 } - c[i] * c[j];
            it[i][j] -= mass * delta;
        }
    }

    let (principal_moments, principal_axes) = compute_principal_inertia(&it);
    let radius_of_gyration = if mass > EPS {
        Vector3::new(
            (principal_moments.x / mass).max(0.0).sqrt(),
            (principal_moments.y / mass).max(0.0).sqrt(),
            (principal_moments.z / mass).max(0.0).sqrt(),
        )
    } else {
        Vector3::ZERO
    };

    // Default provenance: a self-certified analytic-quadrature estimate whose
    // relative bound is the accumulated trim-masking error (0 for untrimmed
    // faces), floored at 1e-9 to acknowledge Gauss truncation on curved
    // integrands. `assemble` alone NEVER claims `Exact` — only the
    // untrimmed-polyhedron entry point in `topology_builder`, which has proven
    // the faces are planar full-parameter rectangles (algebraically exact
    // quadrature), promotes the verdict to `Exact`.
    let rel_bound = if vol > EPS {
        (m.achieved_err / vol).max(1e-9)
    } else {
        1.0
    };
    let est = Exactness::Approximate {
        method: MassPropMethod::AnalyticQuadrature,
        rel_error_bound: rel_bound,
    };
    SolidMassProperties {
        volume: vol,
        surface_area: m.area,
        mass,
        center_of_mass: com,
        inertia_tensor: it,
        principal_moments,
        principal_axes,
        radius_of_gyration,
        method: MassPropertiesMethod::Analytical,
        provenance: MassPropertiesProvenance {
            volume: est,
            surface_area: est,
            center_of_mass: est,
            inertia: est,
        },
    }
}

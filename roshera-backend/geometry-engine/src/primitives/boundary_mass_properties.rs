//! Mass properties of a solid integrated along its EXACT face boundaries
//! (Green's theorem), to conformance accuracy (~1e-13 relative).
//!
//! # Why
//!
//! The fine-mesh estimate (`mesh_based_mass_properties`) is good to ~1e-4 on
//! curved solids, and the uv-cell quadrature in [`super::mass_properties`] is
//! approximate wherever a cell straddles a trim curve. A conformance suite
//! asks for volume and area to ~1e-9. This module integrates each face's
//! divergence-theorem integrands exactly over its TRIMMED domain by turning
//! the face's area integral into a line integral along its exact 3D boundary
//! curves, so no trim approximation enters at all.
//!
//! # The formula
//!
//! A face lies on a surface `r(u, v)`. Every integrand of
//! [`super::mass_properties::accumulate_node`] (area `|r_u×r_v|`, volume
//! `⅓ r·n`, first and second moments, with `n = σ (r_u×r_v)`) is a surface
//! integral `∬_D g(u, v) du dv` over the face's parameter domain `D`. With
//! `H(u, v) = ∫_{v_ref}^{v} g(u, t) dt`, Green's theorem gives
//!
//! ```text
//!   ∬_D g du dv = −∮_{∂D, counter-clockwise} H(u, v) du .
//! ```
//!
//! * `v` (the inner direction) is the NON-periodic parameter and `u` the
//!   angle, so a seam (where `du = 0`) contributes nothing, and `H` is
//!   periodic in `u` — the integrand along an edge does not depend on which
//!   2π branch of `u` the inversion returns.
//! * `H` is an inner Gauss–Kronrod rule in `t`: the integrands are
//!   polynomials in `t` on planes, cylinders and cones (one 15-point panel
//!   is exact) and short trigonometric sums on a sphere (panels ≤ π/4).
//! * The outer integral runs along each loop edge, in loop order and edge
//!   sense, over the edge's own 3D curve `C(s)`: `(u, v)` is the exact
//!   closed-form inversion of `C(s)`, `u'(s)` solves `[r_u r_v]·(u', v') =
//!   C'(s)` in the least-squares sense, and `−H·u'` is integrated by adaptive
//!   Gauss–Kronrod (G7/K15) to 1e-13 of the part's own scale. An edge that
//!   does not converge under the depth cap refuses the whole solid.
//!
//! # Orientation
//!
//! The outward normal of a face is `σ (r_u×r_v)/|r_u×r_v|` with
//! `σ = orientation.sign() · sign(surface.normal · (r_u×r_v))`; `σ` signs the
//! volume and moment integrands. A sphere is why the second factor exists:
//! its `r_u×r_v` points INWARD while its reported normal points outward.
//!
//! The DIRECTION a loop is stored in is not an orientation encoding in this
//! kernel: the boolean winds loops about the surface normal, the blend
//! builders about the face's own normal, and a reversed face shares its
//! loops (see `outer_loop_bounds_complement` in the tessellator). So each
//! loop is integrated as stored and then given the sign `ε` that makes it
//! counter-clockwise in `(u, v)` (domain on its left), decided from the
//! geometry:
//!
//! * A loop that does not wind round the surface bounds a finite `(u, v)`
//!   region whose signed area its own integral returns: the outer loop is
//!   made positive and every hole negative. On a sphere such a loop is always
//!   a hole (below).
//! * Two loops that each wind once round a cylinder or cone bound the band
//!   between them: the lower one runs `+u`, the upper one `−u`.
//! * One winding loop on a cone bounds the region down to the apex, so it
//!   runs `−u`; on a sphere it runs `+u` (the face holds the top pole).
//!
//! # Poles and full periods
//!
//! The inner integral starts at `v_ref`, the BOTTOM of the face's `v` range,
//! where `H = 0`: a cone's apex when the face reaches it, a sphere's first
//! pole, otherwise the lowest boundary `v`. A face holding the TOP line of a
//! sphere's strip (its second pole) has that line in its counter-clockwise
//! boundary, run right to left with the domain below: it adds
//! `+∫_0^{2π} H(u, π) du`. Which sphere region a face is cannot be read from
//! its loops at all — one loop bounds two caps — so the integrator takes the
//! kernel's recorded interior point of the face (`cap_apex_hint`, the point
//! the tessellator also builds the face from) and puts the top pole THERE.
//! The face then holds the top pole by construction; no boundary point may
//! come near either pole. A face with loops but no recorded interior point is
//! refused.
//!
//! Every decision is checked: per-loop windings must be whole numbers, a
//! curve's derivative must reproduce the change of its own sampled `(u, v)`,
//! the boundary must lie on both this closed form and the kernel's surface,
//! every face area must come out positive (and a sphere face no larger than
//! the sphere), and the caller refuses the result unless it agrees with the
//! independent mesh estimate.
//!
//! # Scope
//!
//! Planes, cylinders, cones and spheres, trimmed or not. A torus (periodic in
//! both directions) and every other surface type REFUSE the whole solid with
//! a typed [`BoundaryRefusal`]: the caller keeps the honest mesh estimate.
//! Inner shells subtract, peer shells add, as in
//! [`super::mass_properties::integrate_solid`].

use std::f64::consts::{PI, TAU};

use crate::math::{Point3, Vector3};
use crate::primitives::curve::Curve;
use crate::primitives::face::Face;
use crate::primitives::mass_properties::{accumulate_node, assemble, FaceMoments};
use crate::primitives::solid::{
    Exactness, MassPropMethod, MassPropertiesMethod, MassPropertiesProvenance, SolidMassProperties,
};
use crate::primitives::surface::{Cone, Cylinder, Plane, Sphere, Surface, SurfaceType};
use crate::primitives::topology_builder::BRepModel;

/// Why the boundary integrator would not certify a solid. Any refusal means
/// the caller serves its labelled estimate instead; nothing here is ever
/// replaced by an approximation and passed off as this method's result.
#[derive(Debug, Clone, PartialEq)]
pub enum BoundaryRefusal {
    /// A solid, shell, face, loop, edge, curve or surface id did not resolve.
    MissingEntity(&'static str),
    /// A face lies on a surface this method does not integrate (torus,
    /// NURBS, offset, …). Carries the surface's type name.
    UnsupportedSurface(&'static str),
    /// The surface's stored frame is not orthonormal, so it is not the round
    /// quadric its type names.
    NonOrthonormalFrame(&'static str),
    /// A face with no boundary edges on a surface that has no closed form for
    /// its whole domain (only a whole sphere does).
    EdgelessFace(&'static str),
    /// A boundary curve leaves its face's surface by more than the tolerance,
    /// so the trimmed domain is not known exactly.
    CurveOffSurface { deviation: f64, tolerance: f64 },
    /// A curve's derivative does not reproduce the change of its own sampled
    /// surface parameters (a mis-scaled or inconsistent curve).
    DerivativeMismatch,
    /// A boundary curve runs through a parametric singularity (a pole) where
    /// the inversion is not defined.
    SingularBoundary,
    /// A curve could not be evaluated at a quadrature node.
    CurveEvaluation,
    /// Adaptive quadrature hit its depth or interval cap before converging.
    NotConverged,
    /// A face's loops do not wind round the surface a whole number of times.
    WindingNotIntegral(f64),
    /// The face's loops contradict the kernel's orientation convention or
    /// describe no valid domain (e.g. a cylinder face that winds once).
    InconsistentDomain(&'static str),
    /// The solid encloses no positive volume.
    EmptySolid,
}

/// A certified boundary-integrated mass-properties result.
#[derive(Debug, Clone)]
pub struct BoundaryMassProperties {
    /// The assembled report: centre of mass in world coordinates, inertia
    /// about the centre of mass, provenance `Approximate { AnalyticQuadrature,
    /// rel_error_bound }` per quantity.
    pub properties: SolidMassProperties,
    /// Diagonal of the bounding box of the solid's boundary samples — the
    /// length every tolerance here is scaled by.
    pub characteristic_length: f64,
    /// Largest distance from a boundary curve to its face's surface seen at
    /// any quadrature node.
    pub max_curve_deviation: f64,
    /// Number of faces integrated.
    pub faces: usize,
}

// ── Gauss–Kronrod (7, 15), QUADPACK `qk15` ──────────────────────────────────
// Kronrod abscissae (descending; the last is the centre) and weights, and the
// Gauss weights for abscissae 1, 3, 5 and the centre.
const XGK: [f64; 8] = [
    0.991_455_371_120_812_6,
    0.949_107_912_342_758_5,
    0.864_864_423_359_769_1,
    0.741_531_185_599_394_4,
    0.586_087_235_467_691_1,
    0.405_845_151_377_397_2,
    0.207_784_955_007_898_5,
    0.0,
];
const WGK: [f64; 8] = [
    0.022_935_322_010_529_225,
    0.063_092_092_629_978_55,
    0.104_790_010_322_250_18,
    0.140_653_259_715_525_92,
    0.169_004_726_639_267_9,
    0.190_350_578_064_785_4,
    0.204_432_940_075_298_9,
    0.209_482_141_084_727_83,
];
const WG: [f64; 4] = [
    0.129_484_966_168_869_7,
    0.279_705_391_489_276_7,
    0.381_830_050_505_118_9,
    0.417_959_183_673_469_4,
];

/// Values carried along an edge: the eleven moment integrals, then
/// `∫u' ds`, `∫v' ds` and the arc length.
const N: usize = 14;
const C_AREA: usize = 0;
const C_VOL: usize = 1;
const C_DU: usize = 11;
const C_DV: usize = 12;
const C_LEN: usize = 13;
type Vals = [f64; N];

/// Relative accuracy each edge integral is driven to, of the part's scale.
const GK_REL_TOL: f64 = 1e-13;
/// Adaptive bisection caps. Hitting either refuses the solid.
const MAX_DEPTH: u32 = 40;
const MAX_INTERVALS: usize = 20_000;
/// Every edge starts as this many equal pieces before adapting.
const INITIAL_PIECES: usize = 4;
/// Samples per edge for the winding / parameter-change pre-pass.
const PRE_SAMPLES: usize = 32;
/// Largest admissible boundary-to-surface distance, of the part's size.
const CURVE_ON_SURFACE_REL_TOL: f64 = 1e-9;
/// Trapezoid nodes for a sphere's closing pole-line integral. The integrand
/// is a trigonometric polynomial of degree < 8 in `u`, which the periodic
/// trapezoid rule integrates exactly at this count.
const POLE_LINE_NODES: usize = 64;
/// A sphere's integration pole must stay at least this far (unit sphere
/// chord) from every boundary sample.
const MIN_POLE_CLEARANCE: f64 = 0.05;

/// The closed-form parametrization the integrator uses for a face's surface.
/// It describes the SAME point set as the kernel surface (checked at the
/// boundary samples); a sphere's pole axis is free and chosen per face.
#[derive(Debug, Clone, Copy)]
enum Param {
    /// `o + u·e1 + v·e2`.
    Plane { o: Point3, e1: Vector3, e2: Vector3 },
    /// `o + r(cos u·x + sin u·y) + v·a`.
    Cylinder {
        o: Point3,
        x: Vector3,
        y: Vector3,
        a: Vector3,
        r: f64,
    },
    /// `apex + v·a + v·tan(cos u·x + sin u·y)`, apex at `v = 0`.
    Cone {
        apex: Point3,
        x: Vector3,
        y: Vector3,
        a: Vector3,
        tan: f64,
    },
    /// `c + R(sin v cos u·x + sin v sin u·y + cos v·z)`; poles at `v = 0, π`.
    Sphere {
        c: Point3,
        x: Vector3,
        y: Vector3,
        z: Vector3,
        r: f64,
    },
}

impl Param {
    #[inline]
    fn eval(&self, u: f64, v: f64) -> (Point3, Vector3, Vector3) {
        match *self {
            Param::Plane { o, e1, e2 } => (o + e1 * u + e2 * v, e1, e2),
            Param::Cylinder { o, x, y, a, r } => {
                let (s, c) = u.sin_cos();
                let radial = x * c + y * s;
                (o + radial * r + a * v, (y * c - x * s) * r, a)
            }
            Param::Cone { apex, x, y, a, tan } => {
                let (s, c) = u.sin_cos();
                let radial = x * c + y * s;
                (
                    apex + a * v + radial * (v * tan),
                    (y * c - x * s) * (v * tan),
                    a + radial * tan,
                )
            }
            Param::Sphere { c, x, y, z, r } => {
                let (su, cu) = u.sin_cos();
                let (sv, cv) = v.sin_cos();
                let radial = x * cu + y * su;
                (
                    c + (radial * sv + z * cv) * r,
                    (y * cu - x * su) * (r * sv),
                    (radial * cv - z * sv) * r,
                )
            }
        }
    }

    /// The parameters of a point ON the surface (closed form, no clamping).
    #[inline]
    fn invert(&self, p: &Point3) -> (f64, f64) {
        match *self {
            Param::Plane { o, e1, e2 } => {
                let d = *p - o;
                let (b1, b2) = (d.dot(&e1), d.dot(&e2));
                let (g11, g12, g22) = (e1.dot(&e1), e1.dot(&e2), e2.dot(&e2));
                let det = g11 * g22 - g12 * g12;
                ((g22 * b1 - g12 * b2) / det, (g11 * b2 - g12 * b1) / det)
            }
            Param::Cylinder { o, x, y, a, .. } => {
                let d = *p - o;
                (d.dot(&y).atan2(d.dot(&x)), d.dot(&a))
            }
            Param::Cone { apex, x, y, a, .. } => {
                let d = *p - apex;
                (d.dot(&y).atan2(d.dot(&x)), d.dot(&a))
            }
            Param::Sphere { c, x, y, z, .. } => {
                let d = *p - c;
                let (lx, ly, lz) = (d.dot(&x), d.dot(&y), d.dot(&z));
                (ly.atan2(lx), lx.hypot(ly).atan2(lz))
            }
        }
    }

    fn periodic(&self) -> bool {
        !matches!(self, Param::Plane { .. })
    }

    /// Longest inner (`v`) panel for which one 15-point Kronrod rule is at
    /// round-off: unbounded where the integrand is a polynomial in `v`.
    fn inner_panel(&self) -> f64 {
        match self {
            Param::Sphere { .. } => PI / 4.0,
            _ => f64::INFINITY,
        }
    }
}

/// One boundary edge as traversed by its loop: the curve from `s0` to `s1`.
struct Segment<'a> {
    curve: &'a dyn Curve,
    s0: f64,
    s1: f64,
    loop_index: usize,
    samples: [Point3; PRE_SAMPLES + 1],
}

/// A face gathered for integration.
struct FacePrep<'a> {
    face: &'a Face,
    surface: &'a dyn Surface,
    segments: Vec<Segment<'a>>,
    loops: usize,
    /// Volume-term sign of the shell this face belongs to.
    shell_sign: f64,
    /// The kernel's recorded interior point of the face, if any.
    interior_hint: Option<Point3>,
}

/// Integrated contribution of one face.
struct FaceOut {
    vals: Vals,
    err: Vals,
    deviation: f64,
}

/// Mass properties of `solid_id` from its exact face boundaries, at unit
/// density × `density`. Refuses (never approximates) anything outside the
/// supported envelope — see the module docs.
pub fn integrate_solid_exact_boundary(
    solid_id: u32,
    model: &BRepModel,
    density: f64,
) -> Result<BoundaryMassProperties, BoundaryRefusal> {
    let solid = model
        .solids
        .get(solid_id)
        .ok_or(BoundaryRefusal::MissingEntity("solid"))?;

    let mut shells = Vec::with_capacity(1 + solid.inner_shells.len() + solid.peer_shells.len());
    shells.push((solid.outer_shell, 1.0));
    shells.extend(solid.inner_shells.iter().map(|&s| (s, -1.0)));
    shells.extend(solid.peer_shells.iter().map(|&s| (s, 1.0)));

    let mut preps = Vec::new();
    let mut lo = Vector3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
    let mut hi = Vector3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut grow = |p: &Point3| {
        lo = Vector3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
        hi = Vector3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
    };
    for (shell_id, shell_sign) in shells {
        let shell = model
            .shells
            .get(shell_id)
            .ok_or(BoundaryRefusal::MissingEntity("shell"))?;
        for &fid in &shell.faces {
            let face = model
                .faces
                .get(fid)
                .ok_or(BoundaryRefusal::MissingEntity("face"))?;
            let prep = FacePrep::gather(fid, face, model, shell_sign)?;
            for seg in &prep.segments {
                seg.samples.iter().for_each(&mut grow);
            }
            if let Some(sphere) = prep.surface.as_any().downcast_ref::<Sphere>() {
                let r = Vector3::new(sphere.radius, sphere.radius, sphere.radius);
                grow(&(sphere.center - r));
                grow(&(sphere.center + r));
            }
            preps.push(prep);
        }
    }
    if preps.is_empty() {
        return Err(BoundaryRefusal::EmptySolid);
    }
    let size = (hi - lo).magnitude();
    if !(size.is_finite() && size > 0.0) {
        return Err(BoundaryRefusal::EmptySolid);
    }
    // Integrate about the box centre: every moment is then O(size^k), with no
    // cancellation against a far-away world origin.
    let p0 = (lo + hi) * 0.5;

    let mut total = [0.0; N];
    let mut total_err = [0.0; N];
    let mut deviation = 0.0_f64;
    for prep in &preps {
        let out = prep.integrate(p0, size)?;
        deviation = deviation.max(out.deviation);
        total[C_AREA] += out.vals[C_AREA];
        for i in C_VOL..C_DU {
            total[i] += prep.shell_sign * out.vals[i];
        }
        for i in 0..N {
            total_err[i] += out.err[i];
        }
    }
    if !(total[C_VOL] > 0.0) {
        return Err(BoundaryRefusal::EmptySolid);
    }

    let moments = FaceMoments {
        area: total[C_AREA],
        volume: total[C_VOL],
        m1: [total[2], total[3], total[4]],
        m2_diag: [total[5], total[6], total[7]],
        m2_prod: [total[8], total[9], total[10]],
        achieved_err: 0.0,
    };
    let mut props = assemble(moments, density);
    let com_rel = props.center_of_mass;
    props.center_of_mass = com_rel + p0;

    // Self-certified accuracy: the summed Gauss–Kronrod error estimates (each
    // |K15 − G7|, a large over-estimate of the K15 error) plus the effect of
    // the boundary's measured distance from its surfaces, propagated through
    // the centroid and the parallel-axis shift.
    let perimeter = total[C_LEN].abs();
    let dev_area = deviation * perimeter;
    let e_area = total_err[C_AREA] + dev_area;
    let e_vol = total_err[C_VOL] + dev_area * size;
    let e_m1 = total_err[2..5].iter().fold(0.0_f64, |a, &b| a.max(b)) + dev_area * size * size;
    let e_m2 = total_err[5..11].iter().fold(0.0_f64, |a, &b| a.max(b)) + dev_area * size.powi(3);
    let volume = props.volume;
    let c = com_rel.magnitude();
    let floor = 1e-12;
    let vol_bound = (e_vol / volume).max(e_area / props.surface_area).max(floor);
    let com_bound = ((e_m1 + c * e_vol) / (volume * size)).max(floor);
    let i_max = props
        .principal_moments
        .x
        .max(props.principal_moments.y)
        .max(props.principal_moments.z);
    let inertia_bound = if i_max > 0.0 {
        (density * (2.0 * e_m2 + 2.0 * c * e_m1 + c * c * e_vol) / i_max).max(floor)
    } else {
        1.0
    };
    let label = |rel_error_bound: f64| Exactness::Approximate {
        method: MassPropMethod::AnalyticQuadrature,
        rel_error_bound,
    };
    props.method = MassPropertiesMethod::Analytical;
    props.provenance = MassPropertiesProvenance {
        volume: label(vol_bound),
        center_of_mass: label(com_bound),
        inertia: label(inertia_bound),
    };

    Ok(BoundaryMassProperties {
        properties: props,
        characteristic_length: size,
        max_curve_deviation: deviation,
        faces: preps.len(),
    })
}

impl<'a> FacePrep<'a> {
    fn gather(
        face_id: u32,
        face: &'a Face,
        model: &'a BRepModel,
        shell_sign: f64,
    ) -> Result<Self, BoundaryRefusal> {
        let surface = model
            .surfaces
            .get(face.surface_id)
            .ok_or(BoundaryRefusal::MissingEntity("surface"))?;
        let mut loops = Vec::with_capacity(1 + face.inner_loops.len());
        loops.push(face.outer_loop);
        loops.extend(face.inner_loops.iter().copied());

        let mut segments = Vec::new();
        for (loop_index, &lid) in loops.iter().enumerate() {
            let lp = model
                .loops
                .get(lid)
                .ok_or(BoundaryRefusal::MissingEntity("loop"))?;
            if lp.orientations.len() != lp.edges.len() {
                return Err(BoundaryRefusal::MissingEntity("loop edge orientation"));
            }
            for (&eid, &along) in lp.edges.iter().zip(&lp.orientations) {
                let edge = model
                    .edges
                    .get(eid)
                    .ok_or(BoundaryRefusal::MissingEntity("edge"))?;
                let curve = model
                    .curves
                    .get(edge.curve_id)
                    .ok_or(BoundaryRefusal::MissingEntity("curve"))?;
                let (a, b) = (edge.param_range.start, edge.param_range.end);
                let (s0, s1) = if edge.orientation.is_forward() == along {
                    (a, b)
                } else {
                    (b, a)
                };
                let mut samples = [Point3::ZERO; PRE_SAMPLES + 1];
                for (i, slot) in samples.iter_mut().enumerate() {
                    let s = s0 + (s1 - s0) * (i as f64 / PRE_SAMPLES as f64);
                    *slot = curve
                        .point_at(s)
                        .map_err(|_| BoundaryRefusal::CurveEvaluation)?;
                }
                // A zero-length edge (a collapsed pole edge) bounds nothing.
                let spread = samples
                    .iter()
                    .map(|p| p.distance(&samples[0]))
                    .fold(0.0_f64, f64::max);
                if spread <= 1e-14 * (1.0 + samples[0].magnitude()) {
                    continue;
                }
                segments.push(Segment {
                    curve,
                    s0,
                    s1,
                    loop_index,
                    samples,
                });
            }
        }
        Ok(Self {
            face,
            surface,
            segments,
            loops: loops.len(),
            shell_sign,
            interior_hint: model.cap_apex_hint.get(&face_id).map(|h| *h.value()),
        })
    }

    /// The closed-form parametrization for this face's surface.
    fn param(&self) -> Result<Param, BoundaryRefusal> {
        let any = self.surface.as_any();
        let unit = |v: &Vector3| (v.magnitude() - 1.0).abs() < 1e-9;
        match self.surface.surface_type() {
            SurfaceType::Plane => {
                let p = any
                    .downcast_ref::<Plane>()
                    .ok_or(BoundaryRefusal::UnsupportedSurface("Plane"))?;
                if !(p.u_dir.cross(&p.v_dir).magnitude() > 1e-9) {
                    return Err(BoundaryRefusal::NonOrthonormalFrame("Plane"));
                }
                Ok(Param::Plane {
                    o: p.origin,
                    e1: p.u_dir,
                    e2: p.v_dir,
                })
            }
            SurfaceType::Cylinder => {
                let c = any
                    .downcast_ref::<Cylinder>()
                    .ok_or(BoundaryRefusal::UnsupportedSurface("Cylinder"))?;
                if !(unit(&c.axis) && unit(&c.ref_dir) && c.axis.dot(&c.ref_dir).abs() < 1e-9)
                    || !(c.radius > 0.0)
                {
                    return Err(BoundaryRefusal::NonOrthonormalFrame("Cylinder"));
                }
                Ok(Param::Cylinder {
                    o: c.origin,
                    x: c.ref_dir,
                    y: c.axis.cross(&c.ref_dir),
                    a: c.axis,
                    r: c.radius,
                })
            }
            SurfaceType::Cone => {
                let c = any
                    .downcast_ref::<Cone>()
                    .ok_or(BoundaryRefusal::UnsupportedSurface("Cone"))?;
                if !(unit(&c.axis) && unit(&c.ref_dir) && c.axis.dot(&c.ref_dir).abs() < 1e-9)
                    || !(c.half_angle > 0.0 && c.half_angle < PI / 2.0)
                {
                    return Err(BoundaryRefusal::NonOrthonormalFrame("Cone"));
                }
                Ok(Param::Cone {
                    apex: c.apex,
                    x: c.ref_dir,
                    y: c.axis.cross(&c.ref_dir),
                    a: c.axis,
                    tan: c.half_angle.tan(),
                })
            }
            SurfaceType::Sphere => {
                let s = any
                    .downcast_ref::<Sphere>()
                    .ok_or(BoundaryRefusal::UnsupportedSurface("Sphere"))?;
                if !(unit(&s.north_dir) && s.radius > 0.0) {
                    return Err(BoundaryRefusal::NonOrthonormalFrame("Sphere"));
                }
                self.sphere_param(s)
            }
            _ => Err(BoundaryRefusal::UnsupportedSurface(
                self.surface.type_name(),
            )),
        }
    }

    /// A sphere parametrization whose TOP pole (`v = π`) is the face's
    /// recorded interior point, with both poles clear of every boundary
    /// sample. A whole (edgeless) sphere needs no interior point.
    fn sphere_param(&self, s: &Sphere) -> Result<Param, BoundaryRefusal> {
        let z = if self.segments.is_empty() {
            s.north_dir
        } else {
            let q = self
                .interior_hint
                .ok_or(BoundaryRefusal::InconsistentDomain(
                    "a trimmed sphere face has no recorded interior point",
                ))?;
            if ((q - s.center).magnitude() - s.radius).abs() > 1e-6 * s.radius {
                return Err(BoundaryRefusal::InconsistentDomain(
                    "a sphere face's interior point is off its sphere",
                ));
            }
            // r(v = π) = c − R·z, so z points away from the interior point.
            (s.center - q)
                .normalize()
                .map_err(|_| BoundaryRefusal::SingularBoundary)?
        };
        for seg in &self.segments {
            for p in &seg.samples {
                let d = (*p - s.center) * (1.0 / s.radius);
                if (d - z).magnitude().min((d + z).magnitude()) < MIN_POLE_CLEARANCE {
                    return Err(BoundaryRefusal::SingularBoundary);
                }
            }
        }
        let x = z
            .perpendicular()
            .normalize()
            .map_err(|_| BoundaryRefusal::SingularBoundary)?;
        Ok(Param::Sphere {
            c: s.center,
            x,
            y: z.cross(&x),
            z,
            r: s.radius,
        })
    }

    fn integrate(&self, p0: Point3, size: f64) -> Result<FaceOut, BoundaryRefusal> {
        let param = self.param()?;
        let dev_tol = CURVE_ON_SURFACE_REL_TOL * size;
        let is_sphere = matches!(param, Param::Sphere { .. });

        if self.segments.is_empty() && !is_sphere {
            return Err(BoundaryRefusal::EdgelessFace(self.surface.type_name()));
        }

        // ── Pre-pass: parameter tracks, windings, v ranges, surface identity.
        let mut deviation = 0.0_f64;
        let mut du_pre = Vec::with_capacity(self.segments.len());
        let mut dv_pre = Vec::with_capacity(self.segments.len());
        let mut loop_du = vec![0.0_f64; self.loops];
        let mut loop_v_sum = vec![0.0_f64; self.loops];
        let mut loop_v_count = vec![0usize; self.loops];
        let mut v_min = f64::INFINITY;
        let mut touches_apex = false;
        let mut normal_probe: Option<(f64, Point3, Vector3)> = None;
        for seg in &self.segments {
            let radial_scale = match param {
                Param::Cone { apex, a, .. } => seg
                    .samples
                    .iter()
                    .map(|p| {
                        let d = *p - apex;
                        (d - a * d.dot(&a)).magnitude()
                    })
                    .fold(0.0_f64, f64::max),
                _ => 0.0,
            };
            let mut prev_u: Option<f64> = None;
            let mut du = 0.0;
            let (mut v_first, mut v_last) = (0.0, 0.0);
            for (i, p) in seg.samples.iter().enumerate() {
                let (u, v) = param.invert(p);
                let (r, ru, rv) = param.eval(u, v);
                deviation = deviation.max(p.distance(&r));
                if i % 8 == 0 {
                    // The boundary must lie on the KERNEL's surface too: this
                    // ties the closed form above to the stored geometry.
                    let (uk, vk) = self
                        .surface
                        .exact_uv(p)
                        .map_err(|_| BoundaryRefusal::SingularBoundary)?;
                    let q = self
                        .surface
                        .point_at(uk, vk)
                        .map_err(|_| BoundaryRefusal::SingularBoundary)?;
                    deviation = deviation.max(p.distance(&q));
                }
                if i == 0 {
                    v_first = v;
                }
                v_last = v;
                v_min = v_min.min(v);
                loop_v_sum[seg.loop_index] += v;
                loop_v_count[seg.loop_index] += 1;
                let singular = match param {
                    Param::Cone { apex, a, .. } => {
                        let d = *p - apex;
                        (d - a * d.dot(&a)).magnitude() <= 1e-9 * radial_scale
                    }
                    _ => false,
                };
                if singular {
                    touches_apex = true;
                    continue;
                }
                let cross = ru.cross(&rv);
                let m = cross.magnitude();
                if normal_probe.map_or(true, |(best, _, _)| m > best) {
                    normal_probe = Some((m, *p, cross));
                }
                if let Some(pu) = prev_u {
                    let step = if param.periodic() {
                        wrap(u - pu)
                    } else {
                        u - pu
                    };
                    if param.periodic() && step.abs() > 0.75 * PI {
                        return Err(BoundaryRefusal::SingularBoundary);
                    }
                    du += step;
                }
                prev_u = Some(u);
            }
            du_pre.push(du);
            dv_pre.push(v_last - v_first);
            loop_du[seg.loop_index] += du;
        }
        if deviation > dev_tol {
            return Err(BoundaryRefusal::CurveOffSurface {
                deviation,
                tolerance: dev_tol,
            });
        }

        // ── σ: the sign that makes σ·(r_u × r_v) the face's OUTWARD normal.
        let (probe_point, probe_cross) = match normal_probe {
            Some((_, p, cross)) => (p, cross),
            None => {
                // Edgeless whole sphere: any point will do.
                let (r, ru, rv) = param.eval(0.0, PI / 2.0);
                (r, ru.cross(&rv))
            }
        };
        let (uk, vk) = self
            .surface
            .exact_uv(&probe_point)
            .map_err(|_| BoundaryRefusal::SingularBoundary)?;
        let kernel_normal = self
            .surface
            .normal_at(uk, vk)
            .map_err(|_| BoundaryRefusal::SingularBoundary)?;
        let alignment = kernel_normal.dot(&probe_cross) / probe_cross.magnitude();
        if !(alignment.abs() > 0.5) {
            return Err(BoundaryRefusal::InconsistentDomain(
                "surface normal not aligned with r_u × r_v",
            ));
        }
        let sigma = self.face.orientation.sign() * alignment.signum();

        // ── Windings per loop, as stored.
        let mut winding = vec![0_i64; self.loops];
        if param.periodic() {
            for (l, &du) in loop_du.iter().enumerate() {
                let turns = du / TAU;
                let k = turns.round();
                if (turns - k).abs() > 1e-6 {
                    return Err(BoundaryRefusal::WindingNotIntegral(turns));
                }
                winding[l] = k as i64;
            }
        }
        if winding.iter().any(|k| k.abs() > 1) {
            return Err(BoundaryRefusal::InconsistentDomain(
                "a loop winds round the surface more than once",
            ));
        }
        let winding_loops: Vec<usize> = (0..self.loops).filter(|&l| winding[l] != 0).collect();
        let mean_v = |l: usize| loop_v_sum[l] / loop_v_count[l].max(1) as f64;

        // ── v_ref and the counter-clockwise sign ε of each WINDING loop
        // (non-winding loops are signed by their own area after the pass).
        let mut eps = vec![0.0_f64; self.loops];
        let v_ref = match (param, winding_loops.as_slice()) {
            (Param::Plane { .. }, []) => v_min,
            (Param::Cylinder { .. }, []) => v_min,
            (Param::Cone { .. }, []) => {
                if touches_apex {
                    0.0
                } else {
                    v_min
                }
            }
            (Param::Cylinder { .. } | Param::Cone { .. }, &[l1, l2]) => {
                // A band: the lower loop runs +u, the upper −u.
                let (lower, upper) = if mean_v(l1) < mean_v(l2) {
                    (l1, l2)
                } else {
                    (l2, l1)
                };
                eps[lower] = winding[lower] as f64;
                eps[upper] = -(winding[upper] as f64);
                v_min
            }
            (Param::Cone { .. }, &[l]) => {
                // The region down to the apex: the loop runs −u.
                eps[l] = -(winding[l] as f64);
                0.0
            }
            (Param::Sphere { .. }, [] | [_]) => {
                // The face holds the top pole: a winding loop runs +u.
                for &l in &winding_loops {
                    eps[l] = winding[l] as f64;
                }
                0.0
            }
            _ => {
                return Err(BoundaryRefusal::InconsistentDomain(
                    "loop windings describe no region this surface can bound",
                ))
            }
        };

        // ── Main pass: adaptive Gauss–Kronrod along every edge, per loop.
        let tol = component_tolerances(&param, size);
        let mut loop_vals = vec![[0.0; N]; self.loops];
        let mut err = [0.0; N];
        for (idx, seg) in self.segments.iter().enumerate() {
            let mut eval = |s: f64, out: &mut Vals| -> Result<(), BoundaryRefusal> {
                edge_integrand(seg.curve, &param, sigma, p0, v_ref, s, out, &mut deviation)
            };
            let (k, e) = adaptive(&mut eval, seg.s0, seg.s1, &tol)?;
            // The curve's derivative must reproduce its own parameter change.
            let u_scale = if param.periodic() { 1.0 } else { size };
            let v_scale = if is_sphere { 1.0 } else { size };
            if (k[C_DU] - du_pre[idx]).abs() > 1e-8 * (u_scale + du_pre[idx].abs())
                || (k[C_DV] - dv_pre[idx]).abs() > 1e-8 * (v_scale + dv_pre[idx].abs())
            {
                return Err(BoundaryRefusal::DerivativeMismatch);
            }
            let lv = &mut loop_vals[seg.loop_index];
            for i in 0..C_LEN {
                lv[i] += k[i];
            }
            // A reversed traversal integrates |C'| over a descending range.
            lv[C_LEN] += k[C_LEN].abs();
            for i in 0..N {
                err[i] += e[i];
            }
        }
        if deviation > dev_tol {
            return Err(BoundaryRefusal::CurveOffSurface {
                deviation,
                tolerance: dev_tol,
            });
        }

        // ── Non-winding loops: the outer loop encloses positive area, every
        // hole negative. On a sphere (the face holds a pole) each is a hole.
        let area_floor = GK_REL_TOL * size * size;
        for l in 0..self.loops {
            // A winding loop is already signed; an edgeless loop (a whole
            // sphere's) bounds nothing.
            if winding[l] != 0 || loop_v_count[l] == 0 {
                continue;
            }
            let own = loop_vals[l][C_AREA];
            if !(own.abs() > area_floor) {
                return Err(BoundaryRefusal::InconsistentDomain(
                    "a loop encloses no area",
                ));
            }
            let is_outer = l == 0 && !is_sphere && winding_loops.is_empty();
            eps[l] = if is_outer {
                own.signum()
            } else {
                -own.signum()
            };
        }

        let mut vals = [0.0; N];
        for (l, lv) in loop_vals.iter().enumerate() {
            for i in 0..C_DU {
                vals[i] += eps[l] * lv[i];
            }
            vals[C_LEN] += lv[C_LEN];
        }

        // ── Sphere: the closing integral along the top pole line.
        if is_sphere {
            let mut full = [0.0; N];
            let w = TAU / POLE_LINE_NODES as f64;
            for i in 0..POLE_LINE_NODES {
                let u = TAU * i as f64 / POLE_LINE_NODES as f64;
                let h = inner(&param, sigma, p0, u, 0.0, PI);
                add_moments(&mut full, &h, w);
            }
            let sphere_area = full[C_AREA];
            for i in 0..C_DU {
                vals[i] += full[i];
            }
            if !(vals[C_AREA] <= sphere_area * (1.0 + 1e-12)) {
                return Err(BoundaryRefusal::InconsistentDomain(
                    "sphere face larger than its sphere",
                ));
            }
        }
        if !(vals[C_AREA] > 0.0) {
            return Err(BoundaryRefusal::InconsistentDomain(
                "face area is not positive",
            ));
        }

        Ok(FaceOut {
            vals,
            err,
            deviation,
        })
    }
}

/// Wrap an angle difference into (−π, π].
#[inline]
fn wrap(d: f64) -> f64 {
    let mut d = d % TAU;
    if d > PI {
        d -= TAU;
    } else if d <= -PI {
        d += TAU;
    }
    d
}

/// Absolute tolerance per carried value, from the part's size.
fn component_tolerances(param: &Param, size: f64) -> Vals {
    let mut tol = [0.0; N];
    tol[C_AREA] = GK_REL_TOL * size.powi(2);
    tol[C_VOL] = GK_REL_TOL * size.powi(3);
    for t in &mut tol[2..5] {
        *t = GK_REL_TOL * size.powi(4);
    }
    for t in &mut tol[5..11] {
        *t = GK_REL_TOL * size.powi(5);
    }
    let u_scale = if param.periodic() { TAU } else { size };
    let v_scale = if matches!(param, Param::Sphere { .. }) {
        PI
    } else {
        size
    };
    tol[C_DU] = GK_REL_TOL * u_scale;
    tol[C_DV] = GK_REL_TOL * v_scale;
    tol[C_LEN] = GK_REL_TOL * size;
    tol
}

/// `H(u, v) = ∫_{v_ref}^{v} g(u, t) dt` for every moment integrand at once.
fn inner(param: &Param, sigma: f64, p0: Point3, u: f64, v_ref: f64, v: f64) -> FaceMoments {
    let mut acc = FaceMoments::default();
    let span = v - v_ref;
    if span == 0.0 {
        return acc;
    }
    let pieces = ((span.abs() / param.inner_panel()).ceil() as usize).max(1);
    let h = span / pieces as f64;
    for p in 0..pieces {
        let mid = v_ref + h * (p as f64 + 0.5);
        let half = 0.5 * h;
        for k in 0..15 {
            let (x, w) = kronrod_node(k);
            let (r, ru, rv) = param.eval(u, mid + half * x);
            accumulate_node(r - p0, ru, rv, sigma, w * half, &mut acc);
        }
    }
    acc
}

/// The `k`-th of the 15 Kronrod nodes on [−1, 1] and its weight.
#[inline]
fn kronrod_node(k: usize) -> (f64, f64) {
    match k {
        0..=6 => (-XGK[k], WGK[k]),
        7 => (0.0, WGK[7]),
        _ => (XGK[14 - k], WGK[14 - k]),
    }
}

fn add_moments(out: &mut Vals, m: &FaceMoments, w: f64) {
    out[C_AREA] += w * m.area;
    out[C_VOL] += w * m.volume;
    for i in 0..3 {
        out[2 + i] += w * m.m1[i];
        out[5 + i] += w * m.m2_diag[i];
        out[8 + i] += w * m.m2_prod[i];
    }
}

/// The edge integrand at curve parameter `s`: `−H(u, v) u'` for the moments
/// (`σ` already signs `H`'s volume and moment terms; the loop's sign `ε` is
/// applied to the integrated loop), then `u'`, `v'` and `|C'|`.
#[allow(clippy::too_many_arguments)]
fn edge_integrand(
    curve: &dyn Curve,
    param: &Param,
    sigma: f64,
    p0: Point3,
    v_ref: f64,
    s: f64,
    out: &mut Vals,
    deviation: &mut f64,
) -> Result<(), BoundaryRefusal> {
    let cp = curve
        .evaluate(s)
        .map_err(|_| BoundaryRefusal::CurveEvaluation)?;
    let (c, cd) = (cp.position, cp.derivative1);
    let (u, v) = param.invert(&c);
    let (r, ru, rv) = param.eval(u, v);
    *deviation = deviation.max(c.distance(&r));
    let (e, f, g) = (ru.dot(&ru), ru.dot(&rv), rv.dot(&rv));
    let det = e * g - f * f;
    let (bu, bv) = (ru.dot(&cd), rv.dot(&cd));
    *out = [0.0; N];
    out[C_LEN] = cd.magnitude();
    if !(det > 1e-24 * g * g) {
        // Only a cone's apex, integrated FROM the apex (H = 0 there), may be
        // met: its generator has u' = 0 and contributes nothing.
        if matches!(param, Param::Cone { .. }) && v_ref == 0.0 && g > 0.0 {
            out[C_DV] = bv / g;
            return Ok(());
        }
        return Err(BoundaryRefusal::SingularBoundary);
    }
    let du = (g * bu - f * bv) / det;
    let dv = (e * bv - f * bu) / det;
    let h = inner(param, sigma, p0, u, v_ref, v);
    add_moments(out, &h, -du);
    out[C_DU] = du;
    out[C_DV] = dv;
    if out.iter().all(|x| x.is_finite()) {
        Ok(())
    } else {
        Err(BoundaryRefusal::SingularBoundary)
    }
}

/// One Gauss–Kronrod (7, 15) panel on `[a, b]`: the K15 estimate, the error
/// estimate `|K15 − G7|`, and `∫|f|` (for the round-off floor).
fn gk15<F>(f: &mut F, a: f64, b: f64) -> Result<(Vals, Vals, Vals), BoundaryRefusal>
where
    F: FnMut(f64, &mut Vals) -> Result<(), BoundaryRefusal>,
{
    let c = 0.5 * (a + b);
    let h = 0.5 * (b - a);
    let mut fc = [0.0; N];
    f(c, &mut fc)?;
    let mut k = [0.0; N];
    let mut g = [0.0; N];
    let mut abs = [0.0; N];
    for i in 0..N {
        k[i] = WGK[7] * fc[i];
        g[i] = WG[3] * fc[i];
        abs[i] = WGK[7] * fc[i].abs();
    }
    let mut f1 = [0.0; N];
    let mut f2 = [0.0; N];
    for j in 0..7 {
        let x = h * XGK[j];
        f(c - x, &mut f1)?;
        f(c + x, &mut f2)?;
        for i in 0..N {
            k[i] += WGK[j] * (f1[i] + f2[i]);
            abs[i] += WGK[j] * (f1[i].abs() + f2[i].abs());
            if j % 2 == 1 {
                g[i] += WG[j / 2] * (f1[i] + f2[i]);
            }
        }
    }
    let mut err = [0.0; N];
    for i in 0..N {
        k[i] *= h;
        g[i] *= h;
        abs[i] *= h.abs();
        err[i] = (k[i] - g[i]).abs();
    }
    Ok((k, err, abs))
}

/// Adaptive bisection of `∫_{s0}^{s1} f` until every value's error estimate
/// is within its share of `tol` (or at round-off). Refuses at the caps.
fn adaptive<F>(f: &mut F, s0: f64, s1: f64, tol: &Vals) -> Result<(Vals, Vals), BoundaryRefusal>
where
    F: FnMut(f64, &mut Vals) -> Result<(), BoundaryRefusal>,
{
    let total = s1 - s0;
    let mut sum = [0.0; N];
    let mut err = [0.0; N];
    if total == 0.0 {
        return Ok((sum, err));
    }
    let mut stack: Vec<(f64, f64, u32)> =
        Vec::with_capacity(2 * MAX_DEPTH as usize + INITIAL_PIECES);
    for i in (0..INITIAL_PIECES).rev() {
        let a = s0 + total * (i as f64 / INITIAL_PIECES as f64);
        let b = s0 + total * ((i + 1) as f64 / INITIAL_PIECES as f64);
        stack.push((a, b, 0));
    }
    let mut panels = 0usize;
    while let Some((a, b, depth)) = stack.pop() {
        panels += 1;
        if panels > MAX_INTERVALS {
            return Err(BoundaryRefusal::NotConverged);
        }
        let (k, e, abs) = gk15(f, a, b)?;
        let share = ((b - a) / total).abs();
        let converged = (0..N).all(|i| e[i] <= (tol[i] * share).max(50.0 * f64::EPSILON * abs[i]));
        if converged {
            for i in 0..N {
                sum[i] += k[i];
                err[i] += e[i];
            }
        } else {
            if depth >= MAX_DEPTH {
                return Err(BoundaryRefusal::NotConverged);
            }
            let m = 0.5 * (a + b);
            stack.push((m, b, depth + 1));
            stack.push((a, m, depth + 1));
        }
    }
    Ok((sum, err))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Kronrod rule is exact through degree 22 and the embedded Gauss
    /// rule through degree 13 — a typo in any constant breaks one of these.
    #[test]
    fn gauss_kronrod_constants_integrate_polynomials_exactly() {
        for degree in 0..=22u32 {
            let exact = if degree % 2 == 1 {
                0.0
            } else {
                2.0 / f64::from(degree + 1)
            };
            let mut k = 0.0;
            for i in 0..15 {
                let (x, w) = kronrod_node(i);
                k += w * x.powi(degree as i32);
            }
            assert!(
                (k - exact).abs() < 1e-15,
                "K15 degree {degree}: {k} vs {exact}"
            );
            if degree <= 13 {
                let mut g = WG[3] * 0.0_f64.powi(degree as i32);
                for (j, &w) in WG[..3].iter().enumerate() {
                    let x = XGK[2 * j + 1];
                    g += w * (x.powi(degree as i32) + (-x).powi(degree as i32));
                }
                assert!(
                    (g - exact).abs() < 1e-15,
                    "G7 degree {degree}: {g} vs {exact}"
                );
            }
        }
    }

    #[test]
    fn wrap_lands_in_half_open_interval() {
        for d in [-7.0, -PI, -3.0, 0.0, 3.0, PI, 7.0, 13.0] {
            let w = wrap(d);
            assert!(w > -PI - 1e-15 && w <= PI + 1e-15, "{d} -> {w}");
            assert!(((d - w) / TAU - ((d - w) / TAU).round()).abs() < 1e-12);
        }
    }
}

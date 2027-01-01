//! Mass properties of a solid integrated along its EXACT face boundaries
//! (Green's theorem), to conformance accuracy (~1e-13 relative).
//!
//! The method follows springrep's `src/measure.rs` (the boundary form of the
//! face integrals, the torus's meridian circle, the noise floor far from the
//! origin), rewritten on this kernel's topology; springrep is MIT OR
//! Apache-2.0, Copyright (c) 2026 Springcraft, Inc. See
//! `geometry-engine/NOTICE`.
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
//! the tessellator also builds the face from), or finds one on the side of a
//! shared edge where the face beside it is not, and puts the top pole THERE.
//! The face then holds the top pole by construction; no boundary point may
//! come near either pole. A face with loops but no such point is refused.
//! Where one of its loops winds round the poles, the face holds the top pole
//! only, and its inner integral starts THERE instead (`v_ref = π`, no closing
//! line): the same integral, without the whole sphere's terms a small cap
//! would otherwise be the difference of.
//!
//! Every decision is checked: per-loop windings must be whole numbers, a
//! curve's derivative must reproduce the change of its own sampled `(u, v)`,
//! the boundary must lie on both this closed form and the kernel's surface,
//! every face area must come out positive (and a sphere face no larger than
//! the sphere), the two faces an edge parts must lie one on each side of it,
//! the outward normals must add up to nothing over the whole boundary, and
//! the caller refuses the result unless it agrees with the
//! independent mesh estimate.
//!
//! # Scope
//!
//! Planes, cylinders, cones and spheres, trimmed or not; a thread's flank
//! (helicoid), whose angle has no period; and a torus,
//! whole or trimmed by loops that each bound a disc on it (see
//! `FacePrep::integrate_torus`). Turned, ruled and spline surfaces have no
//! closed form to read `(u, v)` from and are measured in [`free`]. Every other
//! surface type, and a torus face with a loop that winds round the torus,
//! REFUSE the whole solid with a typed [`BoundaryRefusal`]: the caller keeps
//! the honest mesh estimate.
//!
//! Every shell's faces are integrated as they are oriented. A void (inner
//! shell) has faces that point INTO its cavity, so its volume terms come out
//! negative by themselves; a peer shell is material like the outer one. This
//! is the convention the tessellator and the mesh pass use; negating an inner
//! shell on top of it added every void instead of removing it.

mod free;
mod sphere_interior;

pub use sphere_interior::record_closed_surface_interiors;

use rayon::prelude::*;
use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Curve, Line};
use crate::primitives::face::Face;
use crate::primitives::helicoid::{Helicoid, HelicoidForm};
use crate::primitives::mass_properties::{accumulate_node, assemble, FaceMoments};
use crate::primitives::solid::{
    Exactness, MassPropMethod, MassPropertiesMethod, MassPropertiesProvenance, SolidMassProperties,
};
use crate::primitives::spiral::Spiral;
use crate::primitives::surface::{Cone, Cylinder, Plane, Sphere, Surface, SurfaceType, Torus};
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
    /// A boundary curve leaves its face's surface by more than the tolerance:
    /// too far for the strip between them to stand for the face's edge.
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
    /// The faces do not close: their outward normals over the whole boundary
    /// add up to `open` of its area, not to nothing.
    OpenBoundary { open: f64 },
    /// The solid encloses no positive volume.
    EmptySolid,
    /// A trim loop on a torus face winds round the torus (`u_turns` times
    /// round its axis, `v_turns` times round its tube). Only loops that bound
    /// a disc on the torus are integrated, inside a face or cut out of the
    /// whole torus; a band between two such loops is not.
    TorusLoopWinds { u_turns: i64, v_turns: i64 },
}

/// A certified boundary-integrated mass-properties result.
#[derive(Debug, Clone)]
pub struct BoundaryMassProperties {
    /// The assembled report: centre of mass in world coordinates, inertia
    /// about the centre of mass, provenance `Approximate { AnalyticQuadrature,
    /// rel_error_bound }` per quantity.
    pub properties: SolidMassProperties,
    /// Diagonal of the bounding box of the solid's boundary samples and of
    /// the whole sphere of each of its sphere faces: the length the validity
    /// checks (a boundary on its surface, a curve's derivative) are scaled
    /// by. The rules themselves are driven to the solid's own extent.
    pub characteristic_length: f64,
    /// Largest distance from a boundary curve to its face's surface seen at
    /// any quadrature node.
    pub max_curve_deviation: f64,
    /// Number of faces integrated.
    pub faces: usize,
    /// The area of the faces that are not planes: the faces a mesh only
    /// approximates (a plane meshes exactly).
    pub curved_area: f64,
    /// Bounds on what measuring this very boundary got wrong of its area and
    /// volume. The provenance adds how far the boundary itself may be off,
    /// where its edges stand off its faces; another measure of the same
    /// boundary has that in common with this one, and may differ by no more
    /// than this and its own errors.
    pub own_errors: (f64, f64),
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

/// Values carried along an edge: the eleven moment integrals, the three of
/// `∫n dA`, then `∫u' ds`, `∫v' ds` and the arc length.
const N: usize = 17;
const C_AREA: usize = 0;
const C_VOL: usize = 1;
const C_FLUX: usize = 11;
const C_DU: usize = 14;
const C_DV: usize = 15;
const C_LEN: usize = 16;
type Vals = [f64; N];

/// Relative accuracy each edge integral is driven to, of the part's scale.
const GK_REL_TOL: f64 = 1e-13;
/// Far from the origin every point the integrands evaluate is rounded to the
/// last digits of its coordinates, `ε·|p|`: relative to the part, that is
/// `ε·|p|/size`, and a tolerance below it never settles. The edge rules are
/// driven to `GK_REL_TOL` or this many such roundings, whichever is larger
/// (springrep `measure::noise_floor`, MIT OR Apache-2.0, Copyright (c) 2026
/// Springcraft, Inc.; see `geometry-engine/NOTICE`).
const NOISE_FLOOR_ULPS: f64 = 64.0;
/// Rounding of one evaluated point, in units of `ε` times the largest
/// coordinate magnitude it is computed from (a closed-form surface point is
/// a handful of products and sums of such coordinates).
const ROUNDING_ULPS: f64 = 8.0;
/// Adaptive bisection caps. Hitting either refuses the solid.
const MAX_DEPTH: u32 = 40;
const MAX_INTERVALS: usize = 20_000;
/// Halvings after which a panel is taken to stand at a kink, and the part of
/// an edge's allowance one may then cost ([`adaptive`]).
const KINK_DEPTH: u32 = 16;
const KINK_SHARE: f64 = 0.01;
/// Every edge starts as this many equal pieces before adapting.
const INITIAL_PIECES: usize = 4;
/// Samples per edge for the winding / parameter-change pre-pass.
const PRE_SAMPLES: usize = 32;
/// How closely the closed form used must be the kernel's own surface, of the
/// part's size; and the gap between two edges' ends too small to be joined.
const SAME_SURFACE_REL_TOL: f64 = 1e-9;
/// Largest admissible distance from an edge to its face, of the part's size.
/// The edges of real STEP files stand up to 1.6e-4 of it off their faces.
const EDGE_GAP_REL_TOL: f64 = 1e-3;
/// Largest `|∫n dA|` over the whole boundary, of its area, for it to close.
const CLOSURE_REL_TOL: f64 = 1e-6;
/// Trapezoid nodes for a sphere's closing pole-line integral. The integrand
/// is a trigonometric polynomial of degree < 8 in `u`, which the periodic
/// trapezoid rule integrates exactly at this count.
const POLE_LINE_NODES: usize = 64;
/// A sphere's integration pole must stay at least this far (unit sphere
/// chord) from every boundary sample. Near a pole `u` turns fast, `u'` ~ 1 /
/// the chord, which the adaptive rule follows and the sample steps check
/// (a step over 3π/4 refuses); what the bound keeps out is a boundary
/// running through a pole, where `u` is not defined. A cap smaller than
/// 0.05 (the cut where two spheres overlap by a hair, its pole at its
/// centre) is integrated to the rules' tolerance: the inversion `atan2` is
/// conditioned by one over the clearance, so 1e-5 costs at most 1e-11 of
/// `u`, inside the error bound.
///
/// It was 1e-3, and two balls overlapping by about 1e-6 of a radius (the
/// suite's spheres-nearly-touching, a cap 6.7e-4 to 9.5e-4 of a radius
/// across) were refused here; the mesh value served in their place was
/// 2.26e-4 of the volume short (`tests/boolean_general_honesty.rs`). A cap
/// is that far across when the balls overlap by about half its square: at
/// 1e-5, a hair of 5e-11 of a radius.
const MIN_POLE_CLEARANCE: f64 = 1e-5;

/// Nearer than this to a torus's axis, as a fraction of its tube radius, a point's
/// `u` is not told from rounding.
const ROUND_AXIS: f64 = 1e-8;

/// The furthest a boundary closer than [`MIN_POLE_CLEARANCE`] to a torus's axis may
/// turn about it between two samples, in radians.
const MAX_NEAR_TURN: f64 = 0.5;
/// The pole clearance below which a band of a sphere is integrated about its
/// own axis instead ([`FacePrep::band_axis`]).
const NARROW_BAND: f64 = 1e-2;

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
    /// `c + (R + r cos v)(cos u·x + sin u·y) + r sin v·a`, a ring torus
    /// (`R > r`): `u` round the axis, `v` round the tube, both periodic.
    Torus {
        c: Point3,
        x: Vector3,
        y: Vector3,
        a: Vector3,
        big: f64,
        r: f64,
    },
    /// A thread's flank: `u` the angle about the axis, going on from turn to
    /// turn without a period, `v` the distance from it.
    Helicoid(HelicoidForm),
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
            Param::Torus { c, x, y, a, big, r } => {
                let (su, cu) = u.sin_cos();
                let (sv, cv) = v.sin_cos();
                let radial = x * cu + y * su;
                let rho = big + r * cv;
                (
                    c + radial * rho + a * (r * sv),
                    (y * cu - x * su) * rho,
                    (a * cv - radial * sv) * r,
                )
            }
            Param::Helicoid(form) => form.partials(u, v),
        }
    }

    /// The parameters of a point ON the surface (closed form, no clamping),
    /// and of one off it by an edge's tolerance, those of the point of the
    /// surface nearest it: every reader of the boundary ends the face there.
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
            Param::Cone { apex, x, y, a, tan } => {
                let d = *p - apex;
                let (lx, ly) = (d.dot(&x), d.dot(&y));
                // Along the ruling beside it. Read level with the point, a
                // face's end moved by the gap times `tan` more.
                let v = (d.dot(&a) + lx.hypot(ly) * tan) / (1.0 + tan * tan);
                (ly.atan2(lx), v)
            }
            Param::Sphere { c, x, y, z, .. } => {
                let d = *p - c;
                let (lx, ly, lz) = (d.dot(&x), d.dot(&y), d.dot(&z));
                (ly.atan2(lx), lx.hypot(ly).atan2(lz))
            }
            Param::Torus {
                c, x, y, a, big, ..
            } => {
                let d = *p - c;
                let (lx, ly, lz) = (d.dot(&x), d.dot(&y), d.dot(&a));
                (ly.atan2(lx), lz.atan2(lx.hypot(ly) - big))
            }
            Param::Helicoid(form) => form.invert(*p),
        }
    }

    /// [`Self::invert`] of a point `p` moving with velocity `d`: its
    /// parameters and their rates. The rates are those of the inversion
    /// itself, right for a point off the surface too.
    fn invert_rate(&self, p: &Point3, d: &Vector3) -> ((f64, f64), (f64, f64)) {
        let at = self.invert(p);
        let (x, y, a, from) = match *self {
            Param::Plane { o, .. } => {
                // Linear: the parameters of `o + d` are the rates.
                return (at, self.invert(&(o + *d)));
            }
            Param::Cylinder { o, x, y, a, .. } => (x, y, a, o),
            Param::Cone { apex, x, y, a, .. } => (x, y, a, apex),
            Param::Sphere { c, x, y, z, .. } => (x, y, z, c),
            Param::Torus { c, x, y, a, .. } => (x, y, a, c),
            Param::Helicoid(f) => (f.x, f.y(), f.z, f.origin),
        };
        let q = *p - from;
        let (lx, ly, lz) = (q.dot(&x), q.dot(&y), q.dot(&a));
        let (dx, dy, dz) = (d.dot(&x), d.dot(&y), d.dot(&a));
        let rho = lx.hypot(ly);
        let du = (lx * dy - ly * dx) / (rho * rho);
        let drho = (lx * dx + ly * dy) / rho;
        let dv = match *self {
            Param::Sphere { .. } => (lz * drho - rho * dz) / (rho * rho + lz * lz),
            Param::Torus { big, .. } => {
                let h = rho - big;
                (h * dz - lz * drho) / (h * h + lz * lz)
            }
            Param::Cone { tan, .. } => (dz + drho * tan) / (1.0 + tan * tan),
            Param::Helicoid(_) => drho,
            Param::Plane { .. } | Param::Cylinder { .. } => dz,
        };
        (at, (du, dv))
    }

    /// The points where a torus's tube closes on its axis: one, twice, where it
    /// only reaches it, and none on a ring torus.
    fn pinches(&self) -> Option<[Point3; 2]> {
        match *self {
            Param::Torus { c, a, big, r, .. } if big - r <= 1e-9 * r => {
                let up = a * ((r - big) * (r + big)).max(0.0).sqrt();
                Some([c + up, c - up])
            }
            _ => None,
        }
    }

    fn periodic(&self) -> bool {
        !matches!(self, Param::Plane { .. } | Param::Helicoid(_))
    }

    /// A point and the direction of the axis `u` turns about, if it turns.
    fn axis(&self) -> Option<(Point3, Vector3)> {
        match *self {
            Param::Plane { .. } => None,
            Param::Cylinder { o, a, .. } => Some((o, a)),
            Param::Cone { apex, a, .. } => Some((apex, a)),
            Param::Sphere { c, z, .. } => Some((c, z)),
            Param::Torus { c, a, .. } => Some((c, a)),
            Param::Helicoid(f) => Some((f.origin, f.z)),
        }
    }

    /// Longest inner (`v`) panel for which one 15-point Kronrod rule is at
    /// round-off: unbounded where the integrand is a polynomial in `v`.
    fn inner_panel(&self) -> f64 {
        match self {
            // Trigonometric sums of degree ≤ 5 in `v`.
            Param::Sphere { .. } | Param::Torus { .. } => PI / 4.0,
            // The area's `√((1 + slope²)v² + rise²)` has its singular points
            // `rise / √(1 + slope²)` off the real axis: twice a half panel
            // away, where fifteen nodes are at round-off.
            Param::Helicoid(f) => f.rise.abs() / f.slope.hypot(1.0),
            Param::Plane { .. } | Param::Cylinder { .. } | Param::Cone { .. } => f64::INFINITY,
        }
    }
}

/// What a segment runs along.
enum Along<'a> {
    /// The edge's own curve.
    Edge(&'a dyn Curve),
    /// The chord between a vertex and the end of a curve that stops short of
    /// it. Both faces at an edge take its chords, once each way, so what is
    /// joined through them stays closed.
    Join(Line),
}

impl Along<'_> {
    fn curve(&self) -> &dyn Curve {
        match self {
            Along::Edge(c) => *c,
            Along::Join(l) => l,
        }
    }
}

/// One boundary edge as traversed by its loop: the curve from `s0` to `s1`.
struct Segment<'a> {
    /// The edge this segment traverses; a seam is an edge a face traverses
    /// twice, once each way.
    edge_id: u32,
    curve: Along<'a>,
    s0: f64,
    s1: f64,
    loop_index: usize,
    samples: [Point3; PRE_SAMPLES + 1],
}

/// Halvings [`turn_between`] takes a step through: a billionth of a step,
/// where a curve that passes [`MIN_POLE_CLEARANCE`] from a pole turns by far
/// less than a right angle.
const TURN_HALVINGS: u32 = 30;

/// How far `u` turns along `curve` from `a` to `b`, each a parameter of the
/// curve and its `u`: in steps of at most a right angle, so that none is read
/// the wrong way round. A curve passing close by a pole turns half round it
/// within one step of the pre-pass's even samples (the rims of a band a
/// thousandth of its ball wide, about a pole on the band). A curve through
/// the pole itself never settles and is refused.
fn turn_between(
    curve: &dyn Curve,
    param: &Param,
    a: (f64, f64),
    b: (f64, f64),
    halvings: u32,
) -> Result<f64, BoundaryRefusal> {
    let step = wrap(b.1 - a.1);
    if halvings < TURN_HALVINGS && step.abs() <= 0.5 * PI {
        return Ok(step);
    }
    if halvings == 0 {
        return Err(BoundaryRefusal::SingularBoundary);
    }
    let s = 0.5 * (a.0 + b.0);
    let p = curve
        .evaluate(s)
        .map_err(|_| BoundaryRefusal::CurveEvaluation)?
        .position;
    let mid = (s, param.invert(&p).0);
    Ok(turn_between(curve, param, a, mid, halvings - 1)?
        + turn_between(curve, param, mid, b, halvings - 1)?)
}

/// A face gathered for integration.
/// The surface a face is measured on.
enum Held<'a> {
    /// The model's own.
    Model(&'a dyn Surface),
    /// The cylinder, torus or sphere that a rolled face's surface exactly is.
    Known(Box<dyn Surface>),
}

impl std::ops::Deref for Held<'_> {
    type Target = dyn Surface;

    fn deref(&self) -> &Self::Target {
        match self {
            Held::Model(s) => *s,
            Held::Known(s) => s.as_ref(),
        }
    }
}

struct FacePrep<'a> {
    face: &'a Face,
    surface: Held<'a>,
    /// Whether `surface` looks the other way than the model's.
    turned: bool,
    segments: Vec<Segment<'a>>,
    loops: usize,
    /// The kernel's recorded interior point of the face, if any.
    interior_hint: Option<Point3>,
}

/// A trim loop's continuous track of `v` along one of its edges, at the
/// pre-pass samples. On a torus `v` is periodic and the closed-form
/// inversion returns it in `(−π, π]`; Green's theorem needs the branch the
/// loop's own track is on, or `H` jumps by a whole turn of the tube.
struct VLift {
    s0: f64,
    s1: f64,
    v: [f64; PRE_SAMPLES + 1],
}

impl VLift {
    /// `v` moved by whole turns onto the track's branch at curve parameter `s`.
    fn lift(&self, s: f64, v: f64) -> f64 {
        let t = ((s - self.s0) / (self.s1 - self.s0)).clamp(0.0, 1.0);
        let i = ((t * PRE_SAMPLES as f64).round() as usize).min(PRE_SAMPLES);
        v + TAU * ((self.v[i] - v) / TAU).round()
    }
}

/// One visit of a trim loop to the point where a torus's tube closes on its
/// axis ([`Param::pinches`]). The point has every `u`: in the parameter plane
/// the loop runs along the line `v = v_p` from the `u` it comes in at to the
/// one it leaves by. `H` taken from `v_p` is nothing on that line, as a cone's
/// is at its apex, so the line adds nothing whichever way it runs.
#[derive(Clone, Copy, Default)]
struct Pinch {
    comes: usize,
    leaves: usize,
    /// Its `v`, on the loop's own branch.
    v: f64,
    /// The way along the line, but for whole turns.
    jump: f64,
    /// The first point of the loop's track past it.
    next: usize,
}

/// The `u` a curve has in the limit at `s0`, where it meets the axis, read
/// from within the segment `s0` to `s1`: a quadratic through three points.
fn limit_u(curve: &dyn Curve, param: &Param, s0: f64, s1: f64) -> Result<f64, BoundaryRefusal> {
    let u = |f: f64| {
        curve
            .point_at(s0 + (s1 - s0) * f)
            .map(|p| param.invert(&p).0)
            .map_err(|_| BoundaryRefusal::CurveEvaluation)
    };
    let u1 = u(1.0 / 256.0)?;
    let u2 = u1 + wrap(u(1.0 / 512.0)? - u1);
    let u3 = u2 + wrap(u(1.0 / 1024.0)? - u2);
    if !((u2 - u1).abs() < 0.1 && (u3 - u2).abs() < 0.1) {
        return Err(BoundaryRefusal::SingularBoundary);
    }
    Ok((4.0 * (2.0 * u3 - u2) - (2.0 * u2 - u1)) / 3.0)
}

/// The even samples of a segment along `curve`.
fn sampled(
    curve: &dyn Curve,
    s0: f64,
    s1: f64,
) -> Result<[Point3; PRE_SAMPLES + 1], BoundaryRefusal> {
    let mut samples = [Point3::ZERO; PRE_SAMPLES + 1];
    for (i, slot) in samples.iter_mut().enumerate() {
        *slot = curve
            .point_at(s0 + (s1 - s0) * (i as f64 / PRE_SAMPLES as f64))
            .map_err(|_| BoundaryRefusal::CurveEvaluation)?;
    }
    Ok(samples)
}

/// Winding number of the closed polygon `track` (its last point joined back
/// to its first) round the point `q`, in the parameter plane.
fn winding_number(track: &[(f64, f64)], q: (f64, f64)) -> i64 {
    let mut w = 0_i64;
    for (i, &(au, av)) in track.iter().enumerate() {
        let (bu, bv) = track[(i + 1) % track.len()];
        let side = (bu - au) * (q.1 - av) - (q.0 - au) * (bv - av);
        if av <= q.1 {
            if bv > q.1 && side > 0.0 {
                w += 1;
            }
        } else if bv <= q.1 && side < 0.0 {
            w -= 1;
        }
    }
    w
}

/// An axis-aligned box.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    lo: Point3,
    hi: Point3,
}

impl Bounds {
    const EMPTY: Bounds = Bounds {
        lo: Vector3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY),
        hi: Vector3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY),
    };

    fn grow(&mut self, p: &Point3) {
        self.lo = Vector3::new(self.lo.x.min(p.x), self.lo.y.min(p.y), self.lo.z.min(p.z));
        self.hi = Vector3::new(self.hi.x.max(p.x), self.hi.y.max(p.y), self.hi.z.max(p.z));
    }

    fn join(&mut self, other: &Bounds) {
        self.grow(&other.lo);
        self.grow(&other.hi);
    }
}

/// Integrated contribution of one face.
struct FaceOut {
    vals: Vals,
    err: Vals,
    deviation: f64,
    gaps: Gaps,
    /// For each segment, +1 where the face lies on its left, seen from
    /// outside the solid, as the segment is walked, and −1 on its right; 0
    /// where the loop is too small to tell.
    senses: Vec<f64>,
}

/// What a face's edges leave open by standing off it. An edge `g` off its
/// face could as well have been drawn anywhere that near: over its length `l`
/// that moves the area by `g·l`, and the volume, the strip between edge and
/// face being part of the boundary, by a tube's `π g² l`.
#[derive(Debug, Clone, Copy, Default)]
struct Gaps {
    area: f64,
    volume: f64,
    /// The part of `area` left by edges within [`NEAR`] of their face.
    near: f64,
}

/// How near its face an edge may stand and still be measured along itself by
/// the sewing of a boolean's result, which follows the face below it only
/// past this.
const NEAR: f64 = 1e-7;

impl Gaps {
    fn add(&mut self, off: f64, length: f64) {
        self.area += off * length;
        if off <= NEAR {
            self.near += off * length;
        }
        self.volume += PI * off * off * length;
    }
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

    // Every shell as oriented: a void's faces point into its cavity, so it
    // subtracts by itself (see the module docs).
    let mut shells = Vec::with_capacity(1 + solid.inner_shells.len() + solid.peer_shells.len());
    shells.push(solid.outer_shell);
    shells.extend(solid.inner_shells.iter().copied());
    shells.extend(solid.peer_shells.iter().copied());

    let mut preps = Vec::new();
    // Two boxes. `own` spans the solid itself: its boundary samples, and
    // each sphere face's reach beyond them ([`FacePrep::sphere_reach`]); the
    // rules are driven to its scale and the moments taken about its centre.
    // `whole` also spans the whole sphere of every sphere face, the scale the
    // validity checks (the boundary on its surface, a curve's derivative)
    // and the mesh guard have always been held to.
    let mut own = Bounds::EMPTY;
    let mut whole = Bounds::EMPTY;
    for shell_id in shells {
        let shell = model
            .shells
            .get(shell_id)
            .ok_or(BoundaryRefusal::MissingEntity("shell"))?;
        for &fid in &shell.faces {
            let face = model
                .faces
                .get(fid)
                .ok_or(BoundaryRefusal::MissingEntity("face"))?;
            let prep = FacePrep::gather(fid, face, model)?;
            for seg in &prep.segments {
                for p in &seg.samples {
                    own.grow(p);
                    whole.grow(p);
                }
            }
            if let Some(sphere) = prep.surface.as_any().downcast_ref::<Sphere>() {
                let r = Vector3::new(sphere.radius, sphere.radius, sphere.radius);
                let sphere_box = Bounds {
                    lo: sphere.center - r,
                    hi: sphere.center + r,
                };
                whole.join(&sphere_box);
                own.join(&prep.sphere_reach(sphere).unwrap_or(sphere_box));
            }
            preps.push(prep);
        }
    }
    if preps.is_empty() {
        return Err(BoundaryRefusal::EmptySolid);
    }
    let (lo, hi) = (own.lo, own.hi);
    let size = (hi - lo).magnitude();
    let check_size = (whole.hi - whole.lo).magnitude();
    if !(size.is_finite() && size > 0.0 && check_size.is_finite()) {
        return Err(BoundaryRefusal::EmptySolid);
    }
    // Integrate about the box centre: every moment is then O(size^k), with no
    // cancellation against a far-away world origin.
    let p0 = (lo + hi) * 0.5;
    // A part 3e5 mm out carries rounding of ~6e-11 mm in every point, above
    // 1e-13 of a 10 mm part: drive the rules to that floor instead of
    // refusing every far part as `NotConverged`.
    let rel = GK_REL_TOL.max(NOISE_FLOOR_ULPS * f64::EPSILON * p0.magnitude() / size);

    let mut total = [0.0; N];
    let mut total_err = [0.0; N];
    let mut deviation = 0.0_f64;
    let mut gaps = Gaps::default();
    let mut curved_area = 0.0_f64;
    for prep in &mut preps {
        let dropped = prep.drop_short_joins(SAME_SURFACE_REL_TOL * check_size) * size;
        gaps.area += dropped;
        gaps.near += dropped;
    }
    // Which side of its loops a trimmed sphere's face lies on, where the
    // kernel has not recorded it, is read from the faces beside it: those
    // are integrated first.
    let mut along: HashMap<u32, f64> = HashMap::new();
    // How many faces lie on the left of an edge less those on its right, and
    // how many there are: the two an edge parts lie one on each side. A small
    // face measured as the rest of its surface barely shows in the closure
    // check, and does here.
    let mut beside: HashMap<u32, (f64, usize)> = HashMap::new();
    // A face asks nothing of the others unless it is a ball's whose side is
    // not known yet: the rest are measured at once, and added up in order, so
    // the sum does not depend on which came first.
    let mut measured: Vec<Option<Result<FaceOut, BoundaryRefusal>>> = preps
        .par_iter()
        .map(|prep| {
            let measured = || {
                let out = prep.integrate(p0, size, rel, check_size);
                if let Err(why) = &out {
                    let edges: Vec<u32> = prep.segments.iter().map(|s| s.edge_id).collect();
                    tracing::debug!(
                        "a {} within edges {edges:?} is not measured: {why:?}",
                        prep.surface.type_name()
                    );
                }
                out
            };
            (!prep.side_unknown()).then(measured)
        })
        .collect();
    let mut waiting: Vec<usize> = (0..preps.len()).collect();
    while !waiting.is_empty() {
        let mut later = Vec::new();
        for &i in &waiting {
            let prep = &mut preps[i];
            if prep.side_unknown() && !prep.find_interior(&along) {
                later.push(i);
                continue;
            }
            let out = match measured[i].take() {
                Some(out) => out?,
                None => prep.integrate(p0, size, rel, check_size)?,
            };
            if !matches!(prep.surface.surface_type(), SurfaceType::Plane) {
                curved_area += out.vals[C_AREA].abs();
            }
            deviation = deviation.max(out.deviation);
            gaps.area += out.gaps.area;
            gaps.volume += out.gaps.volume;
            gaps.near += out.gaps.near;
            total[C_AREA] += out.vals[C_AREA];
            for i in C_VOL..C_DU {
                total[i] += out.vals[i];
            }
            for i in 0..N {
                total_err[i] += out.err[i];
            }
            for (seg, sense) in prep.segments.iter().zip(&out.senses) {
                if matches!(seg.curve, Along::Edge(_)) && *sense != 0.0 {
                    let side = sense * (seg.s1 - seg.s0).signum();
                    along.insert(seg.edge_id, side);
                    let sides = beside.entry(seg.edge_id).or_default();
                    sides.0 += side;
                    sides.1 += 1;
                }
            }
        }
        if later.len() == waiting.len() {
            return Err(BoundaryRefusal::InconsistentDomain(
                "a trimmed sphere face has no recorded interior point",
            ));
        }
        waiting = later;
    }
    if beside
        .values()
        .any(|(sides, uses)| uses % 2 == 0 && sides.abs() > 0.5)
    {
        return Err(BoundaryRefusal::InconsistentDomain(
            "two faces lie on the same side of the edge between them",
        ));
    }
    let open = total[C_FLUX..C_FLUX + 3]
        .iter()
        .fold(0.0_f64, |a, &b| a.hypot(b));
    if !(open <= CLOSURE_REL_TOL * total[C_AREA]) {
        return Err(BoundaryRefusal::OpenBoundary {
            open: open / total[C_AREA],
        });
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
        flux: [total[C_FLUX], total[C_FLUX + 1], total[C_FLUX + 2]],
        achieved_err: 0.0,
    };
    let mut props = assemble(moments, density);
    let com_rel = props.center_of_mass;
    props.center_of_mass = com_rel + p0;

    // Self-certified accuracy: the summed Gauss–Kronrod error estimates (each
    // |K15 − G7|, a large over-estimate of the K15 error) plus the effect of
    // the boundary's measured distance from its surfaces, propagated through
    // the centroid and the parallel-axis shift, and rounding: every point the
    // integrands evaluate carries the rounding of the coordinates it is
    // computed from, up to a few `ε·L`, `L` the largest coordinate magnitude
    // in play (`|p0|` and the box of every whole sphere), and the volume
    // integrand `⅓ (r − p0)·n dA` moves by that times the area. The rules'
    // estimates, made of the same rounded values, do not see it: a cap 1e-9
    // mm³ on a ball of radius 9 is the sum of terms that carry it at 2.5e-10
    // of the cap, where they read 4e-12 (`tests/boolean_general_honesty.rs`).
    // What the boundary leaves open moves the volume by at most that times
    // the part's size.
    let rounding =
        ROUNDING_ULPS * f64::EPSILON * (p0.magnitude() + check_size) * total[C_AREA].abs();
    let loose = gaps.volume + open * size + rounding;
    // An edge a hair off its face leaves a strip open there, and a volume
    // summed over an open boundary depends on the point it is taken about:
    // by a third of the strip's area times how far apart two such points are.
    let own_errors = (
        total_err[C_AREA] + gaps.near,
        total_err[C_VOL] + open * size + rounding + gaps.near * size / 3.0,
    );
    let e_area = total_err[C_AREA] + gaps.area;
    let e_vol = total_err[C_VOL] + loose;
    let e_m1 = total_err[2..5].iter().fold(0.0_f64, |a, &b| a.max(b)) + loose * size;
    let e_m2 = total_err[5..11].iter().fold(0.0_f64, |a, &b| a.max(b)) + loose * size * size;
    let volume = props.volume;
    let c = com_rel.magnitude();
    // Never claim more than the rules were driven to: far from the origin
    // that is the coordinate-rounding floor `rel`, not 1e-13.
    let floor = rel.max(1e-12);
    let vol_bound = (e_vol / volume).max(floor);
    let area_bound = (e_area / props.surface_area).max(floor);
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
        surface_area: label(area_bound),
        center_of_mass: label(com_bound),
        inertia: label(inertia_bound),
    };

    Ok(BoundaryMassProperties {
        properties: props,
        characteristic_length: check_size,
        max_curve_deviation: deviation,
        faces: preps.len(),
        curved_area,
        own_errors,
    })
}

/// One face's part in its solid's area and volume.
#[derive(Debug, Clone)]
pub(crate) struct FaceShare {
    /// The point the volume is taken about.
    about: Point3,
    area: f64,
    /// `⅓ ∬ (x − about)·n dA`, `n` the outward normal.
    volume: f64,
    /// `∬ n dA`.
    flux: Vector3,
    /// Bounds on the errors of `area` and `volume` as measures of this very
    /// boundary (see [`BoundaryMassProperties::own_errors`]).
    pub bounds: (f64, f64),
    /// Whether the face lies on the left of each of its loops, outer first,
    /// seen from outside the solid, as the model keeps them.
    pub left: Vec<bool>,
}

impl FaceShare {
    /// The face's area and its share of the volume about `c`.
    pub(crate) fn about(&self, c: Point3) -> (f64, f64) {
        (
            self.area,
            self.volume - (c - self.about).dot(&self.flux) / 3.0,
        )
    }

    /// The same face seen from its other side.
    pub(crate) fn turned(mut self) -> Self {
        self.volume = -self.volume;
        self.flux = -self.flux;
        self
    }
}

/// Face `face_id` measured alone, about `about`, as
/// [`integrate_solid_exact_boundary`] measures it in a solid `size` across.
pub(crate) fn measure_face(
    face_id: u32,
    model: &BRepModel,
    about: Point3,
    size: f64,
) -> Result<FaceShare, BoundaryRefusal> {
    if !(size.is_finite() && size > 0.0 && about.is_finite()) {
        return Err(BoundaryRefusal::EmptySolid);
    }
    let face = model
        .faces
        .get(face_id)
        .ok_or(BoundaryRefusal::MissingEntity("face"))?;
    let mut prep = FacePrep::gather(face_id, face, model)?;
    let dropped = prep.drop_short_joins(SAME_SURFACE_REL_TOL * size) * size;
    if prep.side_unknown() {
        return Err(BoundaryRefusal::InconsistentDomain(
            "a trimmed sphere face has no recorded interior point",
        ));
    }
    let rel = GK_REL_TOL.max(NOISE_FLOOR_ULPS * f64::EPSILON * about.magnitude() / size);
    let out = prep.integrate(about, size, rel, size)?;
    let mut sides = vec![0.0; prep.loops];
    for (seg, sense) in prep.segments.iter().zip(&out.senses) {
        if let (Along::Edge(_), Some(s)) = (&seg.curve, sides.get_mut(seg.loop_index)) {
            *s += sense * seg.samples[0].distance(&seg.samples[PRE_SAMPLES / 2]);
        }
    }
    Ok(FaceShare {
        about,
        area: out.vals[C_AREA],
        volume: out.vals[C_VOL],
        flux: Vector3::new(out.vals[C_FLUX], out.vals[C_FLUX + 1], out.vals[C_FLUX + 2]),
        bounds: (out.err[C_AREA] + out.gaps.near + dropped, out.err[C_VOL]),
        left: sides.into_iter().map(|s| s >= 0.0).collect(),
    })
}

impl<'a> FacePrep<'a> {
    fn gather(face_id: u32, face: &'a Face, model: &'a BRepModel) -> Result<Self, BoundaryRefusal> {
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
                let corner = |id| {
                    model
                        .vertices
                        .get_position(id)
                        .map(Point3::from)
                        .ok_or(BoundaryRefusal::MissingEntity("vertex"))
                };
                let (from, to) = if along {
                    (corner(edge.start_vertex)?, corner(edge.end_vertex)?)
                } else {
                    (corner(edge.end_vertex)?, corner(edge.start_vertex)?)
                };
                let join = |a: Point3, b: Point3| Segment {
                    edge_id: eid,
                    curve: Along::Join(Line::new(a, b)),
                    s0: 0.0,
                    s1: 1.0,
                    loop_index,
                    samples: std::array::from_fn(|i| a + (b - a) * (i as f64 / PRE_SAMPLES as f64)),
                };
                let samples = sampled(curve, s0, s1)?;
                // A zero-length edge (a collapsed pole edge) bounds nothing.
                let spread = samples
                    .iter()
                    .map(|p| p.distance(&samples[0]))
                    .fold(0.0_f64, f64::max);
                if spread <= 1e-14 * (1.0 + samples[0].magnitude()) {
                    segments.push(join(from, to));
                    continue;
                }
                let last = samples[PRE_SAMPLES];
                // Round a closed edge the way out to its vertex is the way
                // back: only what the curve itself leaves open is joined.
                let closed = edge.start_vertex == edge.end_vertex;
                if !closed {
                    segments.push(join(from, samples[0]));
                }
                // A curve of many turns is followed turn by turn: the even
                // samples of the whole would step past half a turn, and read
                // it the wrong way round.
                let turns = curve
                    .as_any()
                    .downcast_ref::<Spiral>()
                    .map_or(1, |_| ((s1 - s0).abs() / TAU).ceil().max(1.0) as usize);
                let cut = |k: usize| {
                    if k == turns {
                        s1
                    } else {
                        s0 + (s1 - s0) * (k as f64 / turns as f64)
                    }
                };
                for k in 0..turns {
                    let (a, b) = (cut(k), cut(k + 1));
                    segments.push(Segment {
                        edge_id: eid,
                        curve: Along::Edge(curve),
                        s0: a,
                        s1: b,
                        loop_index,
                        samples: if turns == 1 {
                            samples
                        } else {
                            sampled(curve, a, b)?
                        },
                    });
                }
                segments.push(join(last, if closed { samples[0] } else { to }));
            }
        }
        let known = matches!(
            surface.surface_type(),
            SurfaceType::Cylinder | SurfaceType::Torus | SurfaceType::Sphere
        )
        .then(|| crate::operations::boolean_general::recognise::written(surface))
        .flatten();
        let (surface, turned) = match known {
            Some((s, turned)) => (Held::Known(s), turned),
            None => (Held::Model(surface), false),
        };
        Ok(Self {
            face,
            surface,
            turned,
            segments,
            loops: loops.len(),
            interior_hint: model.cap_apex_hint.get(&face_id).map(|h| *h.value()),
        })
    }

    /// +1 where the face looks along the normal of `surface`, −1 against it.
    fn facing(&self) -> f64 {
        let along = self.face.orientation.sign();
        if self.turned {
            -along
        } else {
            along
        }
    }

    /// Whether this is part of a sphere whose side of its loops is not known.
    fn side_unknown(&self) -> bool {
        matches!(self.surface.surface_type(), SurfaceType::Sphere)
            && self.interior_hint.is_none()
            && !self.segments.is_empty()
    }

    /// Finds a point inside this sphere face from the faces beside it.
    /// `along` tells, for an edge of a face already measured, whether that
    /// face lies on the left of the edge's curve (+1) or the right (−1),
    /// seen from outside the solid; this face lies on the other side.
    ///
    /// From a point of such an edge it steps square to the edge, over the
    /// sphere, by a distance no boundary comes nearer than: the disc about
    /// where it lands reaches the edge at that point and holds no boundary,
    /// so the whole step stays on this face's side. The longest such step is
    /// taken. `false` where no edge has a measured neighbour yet.
    fn find_interior(&mut self, along: &HashMap<u32, f64>) -> bool {
        let Some(s) = self.surface.as_any().downcast_ref::<Sphere>() else {
            return false;
        };
        let out = self.facing();
        // The samples stand off the curve between them, and the edge off the
        // sphere: so much nearer is as near. No more than that, or a step
        // right across a small face passes for one that stays on its side.
        let slack = self
            .segments
            .iter()
            .flat_map(|seg| {
                let sag = seg
                    .samples
                    .windows(3)
                    .map(|w| 0.5 * (w[0] + (w[2] - w[0]) * 0.5).distance(&w[1]));
                let off = seg
                    .samples
                    .iter()
                    .map(|p| 2.0 * (p.distance(&s.center) - s.radius).abs());
                sag.chain(off)
            })
            .fold(4.0 * f64::EPSILON * s.radius, f64::max);
        let mut best: Option<(f64, Point3)> = None;
        for seg in &self.segments {
            let (Along::Edge(curve), Some(other)) = (&seg.curve, along.get(&seg.edge_id)) else {
                continue;
            };
            for k in [8, 16, 24] {
                let at = seg.s0 + (seg.s1 - seg.s0) * (k as f64 / PRE_SAMPLES as f64);
                let Ok(c) = curve.evaluate(at) else {
                    continue;
                };
                let (Ok(up), Ok(ahead)) = (
                    (c.position - s.center).normalize(),
                    c.derivative1.normalize(),
                ) else {
                    continue;
                };
                let Ok(aside) = up.cross(&ahead).normalize() else {
                    continue;
                };
                let aside = aside * (-other * out);
                let mut turn = 0.5 * PI;
                while turn > MIN_POLE_CLEARANCE && best.is_none_or(|(b, _)| turn > b) {
                    let q = s.center + (up * turn.cos() + aside * turn.sin()) * s.radius;
                    let step = 2.0 * s.radius * (0.5 * turn).sin();
                    if self.boundary_distance(&q) >= step - slack {
                        best = Some((turn, q));
                    }
                    turn *= 0.8;
                }
            }
        }
        self.interior_hint = best.map(|(_, q)| q);
        best.is_some()
    }

    /// How near the face's boundary comes to `q`, along its samples.
    fn boundary_distance(&self, q: &Point3) -> f64 {
        self.segments
            .iter()
            .flat_map(|seg| seg.samples.windows(2))
            .map(|w| {
                let (a, d) = (w[0], w[1] - w[0]);
                let len2 = d.dot(&d);
                let t = if len2 > 0.0 {
                    ((*q - a).dot(&d) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                q.distance(&(a + d * t))
            })
            .fold(f64::INFINITY, f64::min)
    }

    /// Drops the joins no longer than `shortest`, and says how long they were
    /// together.
    fn drop_short_joins(&mut self, shortest: f64) -> f64 {
        let mut dropped = 0.0;
        self.segments.retain(|seg| {
            let length = seg.samples[0].distance(&seg.samples[PRE_SAMPLES]);
            let keep = matches!(seg.curve, Along::Edge(_)) || length > shortest;
            if !keep {
                dropped += length;
            }
            keep
        });
        dropped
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
            SurfaceType::Torus => {
                let t = any
                    .downcast_ref::<Torus>()
                    .ok_or(BoundaryRefusal::UnsupportedSurface("Torus"))?;
                if !(unit(&t.axis) && unit(&t.ref_dir) && t.axis.dot(&t.ref_dir).abs() < 1e-9)
                    || !(t.minor_radius > 0.0 && t.major_radius > 0.0)
                {
                    return Err(BoundaryRefusal::NonOrthonormalFrame("Torus"));
                }
                Ok(Param::Torus {
                    c: t.center,
                    x: t.ref_dir,
                    y: t.axis.cross(&t.ref_dir),
                    a: t.axis,
                    big: t.major_radius,
                    r: t.minor_radius,
                })
            }
            SurfaceType::Helicoid => {
                let h = any
                    .downcast_ref::<Helicoid>()
                    .ok_or(BoundaryRefusal::UnsupportedSurface("Helicoid"))?;
                let f = h.form;
                if !(unit(&f.z) && unit(&f.x) && f.z.dot(&f.x).abs() < 1e-9) || f.rise == 0.0 {
                    return Err(BoundaryRefusal::NonOrthonormalFrame("Helicoid"));
                }
                Ok(Param::Helicoid(f))
            }
            _ => Err(BoundaryRefusal::UnsupportedSurface(
                self.surface.type_name(),
            )),
        }
    }

    /// The box a trimmed sphere face lies in, when exactly one of its loops
    /// winds round the axis through its recorded interior point `q` (the
    /// pole [`Self::sphere_param`] puts on top): that loop parts `q` from
    /// the opposite pole, so the face holds `q` and not its opposite. The
    /// distance from `q` has no maximum on the sphere but at that opposite
    /// pole, so on the face it is largest on the boundary: the face lies in
    /// the ball about `q` through its farthest boundary sample, and in its
    /// sphere's box. A cap where two balls overlap by a hair is 1e-3 of their
    /// size; the whole sphere's box made the rules' tolerance larger than
    /// the cap's volume.
    ///
    /// `None` (the whole sphere's box) for an edgeless face, a face without a
    /// recorded point, or one whose loops do not wind round `q` once (it
    /// holds both poles, so most of its sphere).
    fn sphere_reach(&self, s: &Sphere) -> Option<Bounds> {
        let q = self.interior_hint?;
        if self.segments.is_empty() {
            return None;
        }
        let z = (s.center - q).normalize().ok()?;
        let x = z.perpendicular().normalize().ok()?;
        let y = z.cross(&x);
        let mut turn = vec![0.0_f64; self.loops];
        let mut reach = 0.0_f64;
        for seg in &self.segments {
            let mut prev: Option<f64> = None;
            for p in &seg.samples {
                reach = reach.max(p.distance(&q));
                let d = *p - s.center;
                let u = d.dot(&y).atan2(d.dot(&x));
                if let Some(pu) = prev {
                    turn[seg.loop_index] += wrap(u - pu);
                }
                prev = Some(u);
            }
        }
        let winding = turn.iter().filter(|t| t.abs() > PI).count();
        if winding != 1 {
            return None;
        }
        let r = Vector3::new(s.radius, s.radius, s.radius);
        let k = Vector3::new(reach, reach, reach);
        let (ball_lo, ball_hi) = (q - k, q + k);
        let (sphere_lo, sphere_hi) = (s.center - r, s.center + r);
        Some(Bounds {
            lo: Vector3::new(
                ball_lo.x.max(sphere_lo.x),
                ball_lo.y.max(sphere_lo.y),
                ball_lo.z.max(sphere_lo.z),
            ),
            hi: Vector3::new(
                ball_hi.x.min(sphere_hi.x),
                ball_hi.y.min(sphere_hi.y),
                ball_hi.z.min(sphere_hi.z),
            ),
        })
    }

    /// The axis a narrow band round a sphere is integrated about: square to
    /// the plane its first loop runs round in, where the face has two loops
    /// and each winds once round that axis, so that the band holds neither
    /// pole. A pole on the band itself stands as near its rims as the band is
    /// narrow, and the rules do not converge on a rim passing it (a ball
    /// 6e-6 wider than the rod through its centre shows as a band 0.002 of
    /// its radius wide). `None` for any other face.
    fn band_axis(&self, s: &Sphere) -> Option<Vector3> {
        if self.loops != 2 {
            return None;
        }
        let steps = |loop_index: usize| {
            self.segments
                .iter()
                .filter(move |seg| seg.loop_index == loop_index)
                .flat_map(|seg| seg.samples.windows(2))
                .map(|w| (w[0] - s.center, w[1] - s.center))
        };
        let z = steps(0)
            .fold(Vector3::ZERO, |a, (p, q)| a + p.cross(&q))
            .normalize()
            .ok()?;
        let x = z.perpendicular().normalize().ok()?;
        let y = z.cross(&x);
        let winds = |l: usize| {
            let turn: f64 = steps(l)
                .map(|(p, q)| {
                    let u = |d: Vector3| d.dot(&y).atan2(d.dot(&x));
                    wrap(u(q) - u(p))
                })
                .sum();
            (turn.abs() - TAU).abs() < 1e-6
        };
        (winds(0) && winds(1)).then_some(z)
    }

    /// A sphere parametrization whose TOP pole (`v = π`) is the face's
    /// recorded interior point, with both poles clear of every boundary
    /// sample. A whole (edgeless) sphere needs no interior point. A band too
    /// narrow to hold a pole is taken about its own axis
    /// ([`Self::band_axis`]).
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
        let clear = |z: Vector3| {
            self.segments
                .iter()
                .flat_map(|seg| &seg.samples)
                .map(|p| {
                    let d = (*p - s.center) * (1.0 / s.radius);
                    (d - z).magnitude().min((d + z).magnitude())
                })
                .fold(f64::INFINITY, f64::min)
        };
        let z = if clear(z) < NARROW_BAND {
            self.band_axis(s)
                .filter(|&a| clear(a) > NARROW_BAND)
                .unwrap_or(z)
        } else {
            z
        };
        if clear(z) < MIN_POLE_CLEARANCE {
            return Err(BoundaryRefusal::SingularBoundary);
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

    /// The face's integrals about `p0`, every edge rule driven to `rel` of
    /// `size` (the solid's own extent); `check_size` scales the checks that
    /// the boundary lies on its surface and that a curve's derivative
    /// reproduces its own parameter change.
    fn integrate(
        &self,
        p0: Point3,
        size: f64,
        rel: f64,
        check_size: f64,
    ) -> Result<FaceOut, BoundaryRefusal> {
        if matches!(
            self.surface.surface_type(),
            SurfaceType::NURBS | SurfaceType::SurfaceOfRevolution | SurfaceType::Ruled
        ) {
            return free::integrate(self, p0, size, rel, check_size);
        }
        let param = self.param()?;
        if matches!(param, Param::Torus { .. }) {
            return self.integrate_torus(&param, p0, size, rel, check_size);
        }
        let dev_tol = EDGE_GAP_REL_TOL * check_size;
        let same = SAME_SURFACE_REL_TOL * check_size;
        let mut gaps = Gaps::default();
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
        let mut loop_at_apex = vec![false; self.loops];
        let mut normal_probe: Option<(f64, Point3, Vector3)> = None;
        let mut on_surface = Vec::with_capacity(self.segments.len());
        for seg in &self.segments {
            let mut off = 0.0_f64;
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
                off = off.max(p.distance(&r));
                if i % 8 == 0 {
                    // The point below it must be on the KERNEL's surface: this
                    // ties the closed form above to the stored geometry.
                    let (uk, vk) = self
                        .surface
                        .exact_uv(&r)
                        .map_err(|_| BoundaryRefusal::SingularBoundary)?;
                    let q = self
                        .surface
                        .point_at(uk, vk)
                        .map_err(|_| BoundaryRefusal::SingularBoundary)?;
                    if r.distance(&q) > same {
                        return Err(BoundaryRefusal::InconsistentDomain(
                            "the closed form is not the face's own surface",
                        ));
                    }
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
                    loop_at_apex[seg.loop_index] = true;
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
                    // A step that long may have gone round the other way:
                    // read again between its two samples.
                    du += if param.periodic() && step.abs() > 0.75 * PI {
                        let at =
                            |k: usize| seg.s0 + (seg.s1 - seg.s0) * (k as f64 / PRE_SAMPLES as f64);
                        turn_between(
                            seg.curve.curve(),
                            &param,
                            (at(i - 1), pu),
                            (at(i), u),
                            TURN_HALVINGS,
                        )?
                    } else {
                        step
                    };
                }
                prev_u = Some(u);
            }
            deviation = deviation.max(off);
            on_surface.push(off <= same);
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
        let sigma = self.facing() * alignment.signum();

        // ── Windings per loop, as stored.
        let mut winding = vec![0_i64; self.loops];
        if param.periodic() {
            for (l, &du) in loop_du.iter().enumerate() {
                let turns = du / TAU;
                let k = turns.round();
                if (turns - k).abs() > 1e-6 {
                    // A loop through a cone's apex leaves it along another
                    // ruling: its `u` jumps there by the wedge of the face
                    // the apex corner holds, which no edge's samples carry.
                    // Such a loop bounds that wedge and does not wind round
                    // the axis; integrated from the apex (`v_ref = 0`, where
                    // `H` vanishes) the jump adds nothing to any moment.
                    if loop_at_apex[l] {
                        winding[l] = 0;
                        continue;
                    }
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
            (Param::Cylinder { .. } | Param::Helicoid(_), []) => v_min,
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
            (Param::Sphere { .. }, &[l]) => {
                // The face holds the top pole and its winding loop runs +u.
                // Integrated FROM that pole (`H(u, π) = 0`), the loop alone
                // gives the face: the same integral as from the bottom pole
                // plus the closing line, without its terms of the whole
                // sphere. A cap 1e-9 mm³ was the difference of two of them
                // (about the ball's volume), and came out 5% to 70% off.
                eps[l] = winding[l] as f64;
                PI
            }
            (Param::Sphere { .. }, &[l1, l2]) => {
                // A band that holds neither pole ([`Self::band_axis`]): as a
                // cylinder's, integrated from its own middle.
                let (lower, upper) = if mean_v(l1) < mean_v(l2) {
                    (l1, l2)
                } else {
                    (l2, l1)
                };
                eps[lower] = winding[lower] as f64;
                eps[upper] = -(winding[upper] as f64);
                0.5 * (mean_v(l1) + mean_v(l2))
            }
            // No loop winds round the poles: the face holds both, and is
            // integrated from the bottom one with the closing line (below).
            (Param::Sphere { .. }, []) => 0.0,
            _ => {
                return Err(BoundaryRefusal::InconsistentDomain(
                    "loop windings describe no region this surface can bound",
                ))
            }
        };

        // ── Main pass: adaptive Gauss–Kronrod along every edge, per loop.
        let tolerances = component_tolerances(&param, size, rel);
        let mut loop_vals = vec![[0.0; N]; self.loops];
        let mut err = [0.0; N];
        for (idx, seg) in self.segments.iter().enumerate() {
            let tol = with_turn_rounding(tolerances, &param, &seg.samples);
            let mut off = 0.0_f64;
            let mut eval = |s: f64, out: &mut Vals| -> Result<(), BoundaryRefusal> {
                edge_integrand(
                    seg.curve.curve(),
                    &param,
                    sigma,
                    p0,
                    v_ref,
                    None,
                    s,
                    out,
                    &mut off,
                )
            };
            // A straight edge on a cone is a ruling: `u` is constant along
            // it, so every moment (each `H·du`) is zero and only its `v` and
            // its length change. In closed form, as the quadrature would
            // give it to rounding were `u` not read from points beside the
            // apex, where a turned part's rounding swings it (the adaptive
            // rule then never converges on a ruling that runs to the apex).
            // It must point at the apex: a short enough straight join lies
            // on the cone too, whichever way it runs.
            let ruling = on_surface[idx]
                && if let Param::Cone { apex, .. } = &param {
                    let (a, b) = (seg.samples[0], seg.samples[PRE_SAMPLES]);
                    let len = a.distance(&b);
                    len > 0.0
                        && (b - a).cross(&(*apex - a)).magnitude() <= same * len
                        && seg.samples.iter().all(|q| {
                            let t = (*q - a).dot(&(b - a)) / (len * len);
                            q.distance(&(a + (b - a) * t)) <= 1e-12 * len.max(size)
                        })
                } else {
                    false
                };
            let (k, e) = if ruling {
                let mut k = [0.0; N];
                k[C_DV] = dv_pre[idx];
                k[C_LEN] =
                    seg.samples[0].distance(&seg.samples[PRE_SAMPLES]) * (seg.s1 - seg.s0).signum();
                (k, [0.0; N])
            } else {
                along_spans(&mut eval, seg.curve.curve(), seg.s0, seg.s1, &tol)?
            };
            // The curve's derivative must reproduce its own parameter change.
            let u_scale = if param.periodic() { 1.0 } else { check_size };
            let v_scale = if is_sphere { 1.0 } else { check_size };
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
            deviation = deviation.max(off);
            gaps.add(off.max(join_length(seg)), k[C_LEN].abs());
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
        // Elsewhere the outer one is the one that holds the others, so the
        // largest: a file may list a hole before it.
        let area_floor = rel * size * size;
        let extent = |l: usize| loop_vals[l][C_AREA].abs();
        let outer = (0..self.loops)
            .filter(|&l| loop_v_count[l] != 0)
            .max_by(|&a, &b| extent(a).total_cmp(&extent(b)))
            .filter(|_| !is_sphere && winding_loops.is_empty());
        let mut doubtful = vec![false; self.loops];
        for l in 0..self.loops {
            // A winding loop is already signed; an edgeless loop (a whole
            // sphere's) bounds nothing.
            if winding[l] != 0 || loop_v_count[l] == 0 {
                continue;
            }
            let own = loop_vals[l][C_AREA];
            if !(own.abs() > area_floor) {
                // A sliver, too small to tell which way round it runs: it
                // may count either way, and is that much error.
                doubtful[l] = true;
                for (e, v) in err.iter_mut().zip(&loop_vals[l]).take(C_DU) {
                    *e += 2.0 * v.abs();
                }
            }
            eps[l] = if outer == Some(l) {
                own.signum()
            } else {
                -own.signum()
            };
        }

        let senses = self
            .segments
            .iter()
            .map(|seg| {
                if doubtful[seg.loop_index] {
                    0.0
                } else {
                    sigma * eps[seg.loop_index]
                }
            })
            .collect();
        let mut vals = [0.0; N];
        for (l, lv) in loop_vals.iter().enumerate() {
            for i in 0..C_DU {
                vals[i] += eps[l] * lv[i];
            }
            vals[C_LEN] += lv[C_LEN];
        }

        // ── Sphere: the closing integral along the top pole line, where the
        // inner integral starts at the bottom pole (`H(u, π)` is zero where
        // it starts at the top one).
        if let Param::Sphere { r, .. } = param {
            if v_ref == 0.0 {
                let mut full = [0.0; N];
                let w = TAU / POLE_LINE_NODES as f64;
                for i in 0..POLE_LINE_NODES {
                    let u = TAU * i as f64 / POLE_LINE_NODES as f64;
                    let h = inner(&param, sigma, p0, u, 0.0, PI);
                    add_moments(&mut full, &h, w);
                }
                for i in 0..C_DU {
                    vals[i] += full[i];
                }
            }
            let sphere_area = 4.0 * PI * r * r;
            if !(vals[C_AREA] <= sphere_area * (1.0 + 1e-12)) {
                return Err(BoundaryRefusal::InconsistentDomain(
                    "sphere face larger than its sphere",
                ));
            }
        }
        let sliver = outer.is_some_and(|l| doubtful[l]);
        if !(vals[C_AREA] > 0.0 || sliver) {
            return Err(BoundaryRefusal::InconsistentDomain(
                "face area is not positive",
            ));
        }

        Ok(FaceOut {
            vals,
            err,
            deviation,
            gaps,
            senses,
        })
    }

    /// A face on a torus. Both parameters are periodic, so a face is read
    /// from what its loops are on the torus:
    ///
    /// * A SEAM is an edge the face traverses twice, once each way. A loop of
    ///   seams only, cutting the torus open along a whole parallel and a whole
    ///   meridian (the kernel's whole torus, `a·b·a⁻¹·b⁻¹`), bounds the WHOLE
    ///   torus. Its integral `T = ∫₀^{2π} H(u, 2π) du` (with `v_ref = 0`) is
    ///   taken directly: the inner rule along `v`, the periodic trapezoid
    ///   along `u`, exact for these trigonometric integrands.
    /// * Every other (trim) loop must bound a DISC: its continuous `(u, v)`
    ///   track closes up (no turn round the axis or the tube). Green's theorem
    ///   then holds on the track as on a plane, with `v` kept on the track's
    ///   own branch ([`VLift`]) and any `v_ref`; the loop returns the signed
    ///   integral over its disc.
    ///
    /// * A loop that mixes seams and trims (a band cut open along a seam: the
    ///   half of a torus between two meridians with a parallel's arc as its
    ///   seam, or a band round the axis with a meridian's arc) is lifted
    ///   WHOLE, its seams too, continuously from its first point. Where the
    ///   lift closes up it is one closed polygon in the parameter plane, the
    ///   two uses of each seam a period apart, and Green's theorem holds on it
    ///   as on a disc's track; the uses of a seam along `u` then add
    ///   `∫ (H(u, v + 2π) − H(u, v)) du`, which is the band's measure
    ///   (springrep's `face_sum` over every coedge, both uses of each seam
    ///   included; MIT OR Apache-2.0, see `geometry-engine/NOTICE`). Such a
    ///   loop must be the face's outer loop.
    ///
    /// With a seam loop the face is the whole torus less every disc; without
    /// one it is the outer loop's region (a disc, or a band cut open along its
    /// seam) less the others, and the face's recorded interior point, when it
    /// has one, must lie in a disc outer loop. A trim loop that winds round
    /// the torus (a band written without a seam: nothing closes it), a seamed
    /// loop whose lift does not close, a seamed loop that is not the outer
    /// one, or seams that do not cut the whole torus open are refused, typed.
    ///
    /// A torus as wide as its ring (horn) or wider (spindle) meets its own
    /// axis at one or two points, where `u` is undefined. A trim loop may turn
    /// there once, between two of its edges ([`Pinch`]); any other boundary
    /// sample there is refused. Everywhere else `R + r cos v > 0` holds along the
    /// boundary, since `v` is read from the distance to the axis and the
    /// sample is checked to lie at the point that `v` names; `v` then stays on
    /// one side of the crossing, so it holds over every disc and seamed band
    /// too, and the integrals are a ring torus's. A whole horn torus only
    /// touches itself, at a point of no area; a whole spindle torus crosses
    /// itself and is refused.
    fn integrate_torus(
        &self,
        param: &Param,
        p0: Point3,
        size: f64,
        rel: f64,
        check_size: f64,
    ) -> Result<FaceOut, BoundaryRefusal> {
        let Param::Torus {
            c: centre,
            a: axis,
            big,
            r: tube,
            ..
        } = *param
        else {
            return Err(BoundaryRefusal::UnsupportedSurface("Torus"));
        };
        let dev_tol = EDGE_GAP_REL_TOL * check_size;
        let same = SAME_SURFACE_REL_TOL * check_size;
        let mut gaps = Gaps::default();
        let n = self.segments.len();
        if n == 0 {
            return Err(BoundaryRefusal::EdgelessFace("Torus"));
        }

        // ── Seams: an edge traversed twice by this face, once each way.
        // The joins at its ends go with it.
        let mut seams: Vec<u32> = Vec::new();
        let edges: Vec<&Segment> = self
            .segments
            .iter()
            .filter(|seg| matches!(seg.curve, Along::Edge(_)))
            .collect();
        for (i, a) in edges.iter().enumerate() {
            for b in &edges[i + 1..] {
                if a.edge_id != b.edge_id {
                    continue;
                }
                if (a.s1 - a.s0).signum() == (b.s1 - b.s0).signum() {
                    return Err(BoundaryRefusal::InconsistentDomain(
                        "a face traverses one edge twice the same way",
                    ));
                }
                seams.push(a.edge_id);
            }
        }
        let seam: Vec<bool> = self
            .segments
            .iter()
            .map(|seg| seams.contains(&seg.edge_id))
            .collect();
        // A loop with seams and trims both: lifted whole, seams included.
        let mut mixed = vec![(false, false); self.loops];
        for (idx, seg) in self.segments.iter().enumerate() {
            let m = &mut mixed[seg.loop_index];
            if seam[idx] {
                m.0 = true;
            } else {
                m.1 = true;
            }
        }
        let mixed: Vec<bool> = mixed.into_iter().map(|(s, t)| s && t).collect();
        // Whether segment `idx` is integrated along its loop's lifted track:
        // every trim, and a seam of a mixed loop.
        let tracked = |idx: usize| !seam[idx] || mixed[self.segments[idx].loop_index];

        // ── Pre-pass: surface identity, the normal probe, and every trim
        // loop's continuous (u, v) track (a mixed loop's, seams included).
        let mut deviation = 0.0_f64;
        let mut normal_probe: Option<(f64, Point3, Vector3)> = None;
        let mut lifts: Vec<Option<VLift>> = Vec::with_capacity(n);
        let mut du_pre = vec![0.0_f64; n];
        let mut dv_pre = vec![0.0_f64; n];
        let mut loop_seams = vec![0usize; self.loops];
        let mut loop_trims = vec![0usize; self.loops];
        let mut loop_du = vec![0.0_f64; self.loops];
        let mut loop_dv = vec![0.0_f64; self.loops];
        let mut loop_v_min = vec![f64::INFINITY; self.loops];
        let mut loop_track: Vec<Vec<(f64, f64)>> = vec![Vec::new(); self.loops];
        let pinches = param.pinches();
        let at_pinch =
            |p: &Point3| pinches.is_some_and(|two| two.iter().any(|q| p.distance(q) <= same));
        let mut pinched = vec![Pinch::default(); self.loops];
        // How near the axis each loop comes, and its `v` there.
        let mut nearest = vec![(f64::INFINITY, 0.0); self.loops];
        let mut meets_pinch = vec![false; n];
        let (mut seam_du, mut seam_dv) = (0.0_f64, 0.0_f64);
        // Where the previous trim edge of the same loop ended, lifted.
        let mut carried: Option<(usize, f64, f64)> = None;
        for (idx, seg) in self.segments.iter().enumerate() {
            let l = seg.loop_index;
            let mut last = match carried {
                Some((cl, u, v)) if cl == l && tracked(idx) => Some((u, v)),
                _ => None,
            };
            let mut first = (0.0, 0.0);
            let mut track = [0.0; PRE_SAMPLES + 1];
            let mut was_close = false;
            for (i, p) in seg.samples.iter().enumerate() {
                let (mut u, v) = param.invert(p);
                let mut turns = false;
                let off_axis = (*p - centre).cross(&axis).magnitude();
                // Near the axis but off it by far more than rounding: a small
                // circle round it, or a curve that ends on one, has a sound `u`
                // there. One that goes past does not, and is told by its turn.
                let close = off_axis <= MIN_POLE_CLEARANCE * tube;
                let round_it = close && off_axis > ROUND_AXIS * tube && !at_pinch(p);
                if close && !round_it {
                    let (s0, s1) = match i {
                        0 => (seg.s0, seg.s1),
                        PRE_SAMPLES => (seg.s1, seg.s0),
                        _ => return Err(BoundaryRefusal::SingularBoundary),
                    };
                    if !(tracked(idx) && at_pinch(p)) {
                        return Err(BoundaryRefusal::SingularBoundary);
                    }
                    u = limit_u(seg.curve.curve(), param, s0, s1)?;
                    turns = true;
                    meets_pinch[idx] = true;
                }
                let (r, ru, rv) = param.eval(u, v);
                deviation = deviation.max(p.distance(&r));
                if i % 8 == 0 && !turns {
                    // The point below it must be on the KERNEL's torus.
                    let (uk, vk) = self
                        .surface
                        .exact_uv(&r)
                        .map_err(|_| BoundaryRefusal::SingularBoundary)?;
                    let q = self
                        .surface
                        .point_at(uk, vk)
                        .map_err(|_| BoundaryRefusal::SingularBoundary)?;
                    if r.distance(&q) > same {
                        return Err(BoundaryRefusal::InconsistentDomain(
                            "the closed form is not the face's own surface",
                        ));
                    }
                }
                let cross = ru.cross(&rv);
                let m = cross.magnitude();
                if normal_probe.map_or(true, |(best, _, _)| m > best) {
                    normal_probe = Some((m, *p, cross));
                }
                let lifted = match last {
                    Some((pu, pv)) => {
                        let (su, sv) = (wrap(u - pu), wrap(v - pv));
                        let leaves = turns && i == 0;
                        if i > 0 && (round_it || was_close) && !turns && su.abs() > MAX_NEAR_TURN {
                            return Err(BoundaryRefusal::SingularBoundary);
                        }
                        if (su.abs() > 0.75 * PI && !leaves) || sv.abs() > 0.75 * PI {
                            return Err(BoundaryRefusal::SingularBoundary);
                        }
                        (pu + su, pv + sv)
                    }
                    None => (u, v),
                };
                if turns {
                    let at = &mut pinched[l];
                    at.v = lifted.1;
                    if i == 0 {
                        at.leaves += 1;
                        at.next = loop_track[l].len();
                        at.jump = last.map_or(0.0, |(pu, _)| lifted.0 - pu);
                    } else {
                        at.comes += 1;
                    }
                }
                if i == 0 {
                    first = lifted;
                }
                track[i] = lifted.1;
                last = Some(lifted);
                was_close = round_it;
                if round_it && off_axis < nearest[l].0 {
                    nearest[l] = (off_axis, lifted.1);
                }
                if tracked(idx) {
                    loop_track[l].push(lifted);
                    loop_v_min[l] = loop_v_min[l].min(lifted.1);
                }
            }
            let end = last.unwrap_or(first);
            du_pre[idx] = end.0 - first.0;
            dv_pre[idx] = end.1 - first.1;
            if seam[idx] {
                loop_seams[l] += 1;
                if !mixed[l] {
                    seam_du += du_pre[idx].abs();
                    seam_dv += dv_pre[idx].abs();
                }
            } else {
                loop_trims[l] += 1;
            }
            if tracked(idx) {
                loop_du[l] += du_pre[idx];
                loop_dv[l] += dv_pre[idx];
                lifts.push(Some(VLift {
                    s0: seg.s0,
                    s1: seg.s1,
                    v: track,
                }));
                carried = Some((l, end.0, end.1));
            } else {
                lifts.push(None);
            }
        }
        if deviation > dev_tol {
            return Err(BoundaryRefusal::CurveOffSurface {
                deviation,
                tolerance: dev_tol,
            });
        }

        // ── A loop that turns at a pinch: its edges and the line at the pinch
        // close it as a disc, so the way along the line is what they leave.
        // One that only comes near the axis is integrated from there too: `u` is
        // told badly there, and then nothing hangs on it.
        for (l, at) in pinched.iter().enumerate() {
            match (at.comes, at.leaves) {
                (0, 0) => {
                    if nearest[l].0.is_finite() {
                        loop_v_min[l] = nearest[l].1;
                    }
                    continue;
                }
                (1, 1) => {}
                _ => return Err(BoundaryRefusal::SingularBoundary),
            }
            if at.next > 0 {
                let whole_turns = TAU * ((loop_du[l] + at.jump) / TAU).round();
                loop_du[l] += at.jump - whole_turns;
                for point in &mut loop_track[l][at.next..] {
                    point.0 -= whole_turns;
                }
            } else {
                // The loop begins and ends there: its close is the line.
                loop_du[l] = 0.0;
            }
            loop_v_min[l] = at.v;
        }

        // ── What each loop is.
        let mut seam_loops = 0usize;
        for l in 0..self.loops {
            if mixed[l] && l != 0 {
                return Err(BoundaryRefusal::InconsistentDomain(
                    "a torus face's loop through a seam is not its outer loop",
                ));
            }
            if loop_seams[l] > 0 && !mixed[l] {
                seam_loops += 1;
            }
            if loop_trims[l] > 0 {
                let (tu, tv) = (loop_du[l] / TAU, loop_dv[l] / TAU);
                let (ku, kv) = (tu.round(), tv.round());
                if (tu - ku).abs() > 1e-6 {
                    return Err(BoundaryRefusal::WindingNotIntegral(tu));
                }
                if (tv - kv).abs() > 1e-6 {
                    return Err(BoundaryRefusal::WindingNotIntegral(tv));
                }
                if ku != 0.0 || kv != 0.0 {
                    return Err(BoundaryRefusal::TorusLoopWinds {
                        u_turns: ku as i64,
                        v_turns: kv as i64,
                    });
                }
            }
        }
        let whole = match seam_loops {
            0 => false,
            // The seams must cut the whole torus open: a parallel (Δu = 2π)
            // and a meridian (Δv = 2π), each traversed once each way.
            1 if (seam_du - 2.0 * TAU).abs() <= 1e-6 * TAU
                && (seam_dv - 2.0 * TAU).abs() <= 1e-6 * TAU =>
            {
                true
            }
            1 => {
                return Err(BoundaryRefusal::InconsistentDomain(
                    "a torus face's seams do not cut the whole torus open",
                ))
            }
            _ => {
                return Err(BoundaryRefusal::InconsistentDomain(
                    "a torus face with more than one seam loop",
                ))
            }
        };
        if whole && tube > big {
            return Err(BoundaryRefusal::InconsistentDomain(
                "a whole torus that passes through itself",
            ));
        }
        if !whole && loop_trims[0] == 0 {
            return Err(BoundaryRefusal::InconsistentDomain(
                "a torus face whose outer loop bounds nothing",
            ));
        }

        // ── σ: the sign that makes σ·(r_u × r_v) the face's OUTWARD normal.
        let (probe_point, probe_cross) = match normal_probe {
            Some((_, p, cross)) => (p, cross),
            None => return Err(BoundaryRefusal::SingularBoundary),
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
        let sigma = self.facing() * alignment.signum();

        if whole && mixed[0] {
            return Err(BoundaryRefusal::InconsistentDomain(
                "a torus face's loop through a seam is not its outer loop",
            ));
        }

        // ── A disc face must hold its own recorded interior point.
        if !whole && !mixed[0] {
            if let Some(q) = self.interior_hint {
                let (uh, vh) = param.invert(&q);
                if param.eval(uh, vh).0.distance(&q) > 1e-6 * check_size {
                    return Err(BoundaryRefusal::InconsistentDomain(
                        "a torus face's interior point is off its torus",
                    ));
                }
                let track = &loop_track[0];
                let count = track.len() as f64;
                let cu = track.iter().map(|t| t.0).sum::<f64>() / count;
                let cv = track.iter().map(|t| t.1).sum::<f64>() / count;
                let at = (
                    uh + TAU * ((cu - uh) / TAU).round(),
                    vh + TAU * ((cv - vh) / TAU).round(),
                );
                if winding_number(track, at) == 0 {
                    return Err(BoundaryRefusal::InconsistentDomain(
                        "a torus face's interior point lies outside its outer loop",
                    ));
                }
            }
        }

        // ── Main pass: every trim edge, `v` on its loop's branch, from the
        // loop's own lowest `v`, or the pinch it turns at or its place nearest the
        // axis.
        let tolerances = component_tolerances(param, size, rel);
        let mut loop_vals = vec![[0.0; N]; self.loops];
        let mut err = [0.0; N];
        for (idx, seg) in self.segments.iter().enumerate() {
            let Some(lift) = lifts[idx].as_ref() else {
                continue;
            };
            let v_ref = loop_v_min[seg.loop_index];
            let tol = with_turn_rounding(tolerances, param, &seg.samples);
            let mut off = 0.0_f64;
            let mut eval = |s: f64, out: &mut Vals| -> Result<(), BoundaryRefusal> {
                edge_integrand(
                    seg.curve.curve(),
                    param,
                    sigma,
                    p0,
                    v_ref,
                    Some(lift),
                    s,
                    out,
                    &mut off,
                )
            };
            let (k, e) = along_spans(&mut eval, seg.curve.curve(), seg.s0, seg.s1, &tol)?;
            // A limit read at a pinch ([`limit_u`]) is good to a millionth.
            let du_near = if meets_pinch[idx] { 1e-6 } else { 1e-8 };
            if (k[C_DU] - du_pre[idx]).abs() > du_near * (1.0 + du_pre[idx].abs())
                || (k[C_DV] - dv_pre[idx]).abs() > 1e-8 * (1.0 + dv_pre[idx].abs())
            {
                return Err(BoundaryRefusal::DerivativeMismatch);
            }
            let lv = &mut loop_vals[seg.loop_index];
            for i in 0..C_LEN {
                lv[i] += k[i];
            }
            lv[C_LEN] += k[C_LEN].abs();
            deviation = deviation.max(off);
            gaps.add(off.max(join_length(seg)), k[C_LEN].abs());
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

        // ── The whole torus, cut open along its seams.
        let mut full = [0.0; N];
        let w = TAU / POLE_LINE_NODES as f64;
        for i in 0..POLE_LINE_NODES {
            let u = TAU * i as f64 / POLE_LINE_NODES as f64;
            let h = inner(param, sigma, p0, u, 0.0, TAU);
            add_moments(&mut full, &h, w);
        }

        // ── Discs: the outer one (no seam loop) adds, every other subtracts.
        let area_floor = rel * size * size;
        let mut vals = [0.0; N];
        if whole {
            vals[..C_DU].copy_from_slice(&full[..C_DU]);
        }
        let mut signs = vec![0.0; self.loops];
        for (l, lv) in loop_vals.iter().enumerate() {
            if loop_trims[l] == 0 {
                continue;
            }
            let own = lv[C_AREA];
            if !(own.abs() > area_floor) {
                return Err(BoundaryRefusal::InconsistentDomain(
                    "a loop encloses no area",
                ));
            }
            let eps = if !whole && l == 0 {
                own.signum()
            } else {
                -own.signum()
            };
            signs[l] = eps;
            for i in 0..C_DU {
                vals[i] += eps * lv[i];
            }
            vals[C_LEN] += lv[C_LEN];
        }
        let senses = self
            .segments
            .iter()
            .map(|seg| sigma * signs[seg.loop_index])
            .collect();
        if !(vals[C_AREA] > 0.0 && vals[C_AREA] <= full[C_AREA] * (1.0 + 1e-12)) {
            return Err(BoundaryRefusal::InconsistentDomain(
                "torus face area is not between nothing and the whole torus",
            ));
        }

        Ok(FaceOut {
            vals,
            err,
            deviation,
            gaps,
            senses,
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

/// Absolute tolerance per carried value, from the part's size and the
/// relative accuracy `rel` the rules are driven to.
fn component_tolerances(param: &Param, size: f64, rel: f64) -> Vals {
    let mut tol = [0.0; N];
    tol[C_AREA] = rel * size.powi(2);
    tol[C_VOL] = rel * size.powi(3);
    for t in &mut tol[2..5] {
        *t = rel * size.powi(4);
    }
    for t in &mut tol[5..11] {
        *t = rel * size.powi(5);
    }
    for t in &mut tol[C_FLUX..C_FLUX + 3] {
        *t = AUX_REL * size.powi(2);
    }
    let u_scale = if param.periodic() { TAU } else { size };
    let v_scale = match param {
        Param::Sphere { .. } => PI,
        Param::Torus { .. } => TAU,
        _ => size,
    };
    tol[C_DU] = rel * u_scale;
    tol[C_DV] = rel * v_scale;
    tol[C_LEN] = rel * size;
    tol
}

/// The most the rule for an edge's turn `∫u'` is ever let off, relative: well
/// under the 1e-8 that turn is held to against the edge's own ends.
const TURN_REL_MAX: f64 = 1e-9;

/// `tol` for an edge through `points`: its turn about the surface's axis is read
/// from points good to their coordinates' last digits, which at a small distance
/// from the axis is a coarser angle than `tol` asks (a round of a quarter micron
/// ten millimetres out is read to 1e-11). The rule could halve for ever. The
/// moments keep their own tolerances.
fn with_turn_rounding(mut tol: Vals, param: &Param, points: &[Point3]) -> Vals {
    let Some((on, axis)) = param.axis() else {
        return tol;
    };
    let (mut far, mut near) = (0.0_f64, f64::INFINITY);
    for p in points {
        far = far.max(p.magnitude());
        near = near.min((*p - on).cross(&axis).magnitude());
    }
    let rounding = (ROUNDING_ULPS * f64::EPSILON * far / near).min(TURN_REL_MAX);
    tol[C_DU] = tol[C_DU].max(rounding * TAU);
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

/// Abscissae and weights of the three-point Gauss rule on [0, 1], exact to
/// the fifth degree: a strip's integrands are of the fourth.
const ACROSS: [(f64, f64); 3] = [
    (0.112_701_665_379_258_31, 5.0 / 18.0),
    (0.5, 4.0 / 9.0),
    (0.887_298_334_620_741_7, 5.0 / 18.0),
];

/// The strip between a face and an edge that stands off it, per unit of the
/// edge's parameter: straight across from the point `r` below the edge, which
/// moves with `dr`, to the edge's own `c`, which moves with `dc`. The face runs
/// along its side of the strip with the face on its left, so the strip runs
/// along it the other way: its normal is across × along. Both faces' strips
/// end on the edge, so faces and strips together close. The strip's area is
/// not the part's and is left out.
fn strip(r: Point3, dr: Vector3, c: Point3, dc: Vector3, sigma: f64) -> FaceMoments {
    let mut acc = FaceMoments::default();
    let across = c - r;
    if across == Vector3::ZERO {
        return acc;
    }
    for (t, w) in ACROSS {
        let along = dr + (dc - dr) * t;
        accumulate_node(r + across * t, across, along, sigma, w, &mut acc);
    }
    acc.area = 0.0;
    acc
}

/// How long a join is; 0 for an edge.
fn join_length(seg: &Segment) -> f64 {
    match seg.curve {
        Along::Edge(_) => 0.0,
        Along::Join(_) => seg.samples[0].distance(&seg.samples[PRE_SAMPLES]),
    }
}

fn add_moments(out: &mut Vals, m: &FaceMoments, w: f64) {
    out[C_AREA] += w * m.area;
    out[C_VOL] += w * m.volume;
    for i in 0..3 {
        out[2 + i] += w * m.m1[i];
        out[5 + i] += w * m.m2_diag[i];
        out[8 + i] += w * m.m2_prod[i];
        out[C_FLUX + i] += w * m.flux[i];
    }
}

/// The edge integrand at curve parameter `s`: `−H(u, v) u'` for the moments,
/// `(u, v)` the parameters of the point below the edge, and the strip from
/// that point to the edge
/// (`σ` already signs `H`'s volume and moment terms; the loop's sign `ε` is
/// applied to the integrated loop), then `u'`, `v'` and `|C'|`.
#[allow(clippy::too_many_arguments)]
fn edge_integrand(
    curve: &dyn Curve,
    param: &Param,
    sigma: f64,
    p0: Point3,
    v_ref: f64,
    lift: Option<&VLift>,
    s: f64,
    out: &mut Vals,
    deviation: &mut f64,
) -> Result<(), BoundaryRefusal> {
    let cp = curve
        .evaluate(s)
        .map_err(|_| BoundaryRefusal::CurveEvaluation)?;
    let (c, cd) = (cp.position, cp.derivative1);
    let ((u, v), (du, dv)) = param.invert_rate(&c, &cd);
    // On a torus `v` is periodic too: put it on the branch the loop's own
    // continuous track has at this point of the curve.
    let v = match lift {
        Some(l) => l.lift(s, v),
        None => v,
    };
    let (r, ru, rv) = param.eval(u, v);
    *deviation = deviation.max(c.distance(&r));
    let (e, f, g) = (ru.dot(&ru), ru.dot(&rv), rv.dot(&rv));
    let det = e * g - f * f;
    *out = [0.0; N];
    out[C_LEN] = cd.magnitude();
    if !(det > 1e-24 * g * g) {
        // Only a cone's apex or a torus's pinch, integrated FROM it (H = 0
        // there), may be met: the curve through it contributes nothing.
        let from_it = match *param {
            Param::Cone { .. } => v_ref == 0.0,
            Param::Torus { big, r, .. } => big + r * v_ref.cos() <= 1e-9 * r,
            _ => false,
        };
        if from_it && g > 0.0 {
            out[C_DV] = dv;
            return Ok(());
        }
        return Err(BoundaryRefusal::SingularBoundary);
    }
    let h = inner(param, sigma, p0, u, v_ref, v);
    add_moments(out, &h, -du);
    let strip = strip(r - p0, ru * du + rv * dv, c - p0, cd, sigma);
    add_moments(out, &strip, 1.0);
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

/// [`adaptive`] along an edge from `s0` to `s1`, span by span between the
/// curve's breakpoints ([`Curve::breakpoints`]), each span held to its share
/// of `tol` by length (as the edge's own rule holds each panel), so the edge
/// is held to `tol` in all. A rule across a breakpoint where the curve's
/// derivative jumps (a swept branch switching to its turn series, 2e-11 of
/// the integrand) bisected that point to its depth cap and refused the
/// solid (the suite's crossing-near-tangent cylinders).
fn along_spans<F>(
    f: &mut F,
    curve: &dyn Curve,
    s0: f64,
    s1: f64,
    tol: &Vals,
) -> Result<(Vals, Vals), BoundaryRefusal>
where
    F: FnMut(f64, &mut Vals) -> Result<(), BoundaryRefusal>,
{
    let (lo, hi) = (s0.min(s1), s0.max(s1));
    // An edge that begins at a breakpoint begins a rounding off it: no span is between.
    let nothing = 16.0 * f64::EPSILON * lo.abs().max(hi.abs());
    let mut cuts: Vec<f64> = curve
        .breakpoints()
        .into_iter()
        .filter(|&t| t - lo > nothing && hi - t > nothing)
        .collect();
    let accuracy = |t: f64| curve.evaluation_accuracy(t);
    if cuts.is_empty() {
        return adaptive(f, s0, s1, tol, &accuracy, INITIAL_PIECES);
    }
    cuts.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    cuts.dedup_by(|x, y| (*x - *y).abs() <= nothing);
    if s1 < s0 {
        cuts.reverse();
    }
    // A spiral's breakpoints are a quarter turn apart, which one rule resolves.
    let pieces = if curve.as_any().is::<Spiral>() {
        1
    } else {
        INITIAL_PIECES
    };
    let total = s1 - s0;
    let mut sum = [0.0; N];
    let mut err = [0.0; N];
    let mut a = s0;
    for b in cuts.into_iter().chain(std::iter::once(s1)) {
        let share = ((b - a) / total).abs();
        let (k, e) = adaptive(f, a, b, &tol.map(|t| t * share), &accuracy, pieces)?;
        for i in 0..N {
            sum[i] += k[i];
            err[i] += e[i];
        }
        a = b;
    }
    Ok((sum, err))
}

/// Adaptive bisection of `∫_{s0}^{s1} f` until every value's error estimate
/// is within its share of `tol` (or at round-off). Refuses at the caps.
/// The relative accuracy the parameter change `C_DV`, the length `C_LEN` and
/// the closure `C_FLUX` are driven to ([`adaptive`]): checks, not measures.
const AUX_REL: f64 = 1e-10;
/// A panel's error estimate `|K15 − G7|` from integrand values each off by
/// up to `accuracy·|f|` is at most about twice that of `∫|f|`; four times
/// is taken.
const NOISE_PANELS: f64 = 4.0;

/// `accuracy(s)` is the integrand's relative accuracy at `s` (its curve's,
/// [`Curve::evaluation_accuracy`]): a panel whose error estimate is within
/// that of `∫|f|` is at the integrand's own rounding, which bisecting cannot
/// reduce, and is taken with its estimate added to the error.
fn adaptive<F>(
    f: &mut F,
    s0: f64,
    s1: f64,
    tol: &Vals,
    accuracy: &dyn Fn(f64) -> f64,
    pieces: usize,
) -> Result<(Vals, Vals), BoundaryRefusal>
where
    F: FnMut(f64, &mut Vals) -> Result<(), BoundaryRefusal>,
{
    let total = s1 - s0;
    let mut sum = [0.0; N];
    let mut err = [0.0; N];
    if total == 0.0 {
        return Ok((sum, err));
    }
    let mut stack: Vec<(f64, f64, u32)> = Vec::with_capacity(2 * MAX_DEPTH as usize + pieces);
    for i in (0..pieces).rev() {
        let a = s0 + total * (i as f64 / pieces as f64);
        let b = s0 + total * ((i + 1) as f64 / pieces as f64);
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
        // The integrand's own rounding over the panel, in units of `∫|f|`.
        let noise = accuracy(a).max(accuracy(0.5 * (a + b))).max(accuracy(b));
        // The parameter change and the length are not moments: they check
        // the curve against its own parameter (to 1e-8, below) and size the
        // part, so they are held to 1e-10 of their own magnitude, not the
        // moments' 1e-13. A swept edge's derivative carries its rounding
        // (~1e-13 relative of a turned part), which those two read
        // directly; held to the moments' bound they kept the rule halving
        // to its panel limit (a cylinder crossed by a cone, turned).
        let converged = (0..N).all(|i| {
            let floor = if (C_FLUX..C_DU).contains(&i) || i == C_DV || i == C_LEN {
                AUX_REL.max(NOISE_PANELS * noise) * abs[i]
            } else {
                (50.0 * f64::EPSILON).max(NOISE_PANELS * noise) * abs[i]
            };
            // Every value is the curve's derivative times something no larger
            // than the part allows, so the noise on it is that of the length,
            // however small the value itself: the height of a flat rim does
            // not change, and what is read of it is noise alone.
            let of_length = NOISE_PANELS * noise * abs[C_LEN] * (tol[i] / tol[C_LEN]);
            // The rule halves towards a kink nobody told it of without end,
            // its error falling only as the panel does. Deep enough, a
            // hundredth of the whole allowance is let go there; it is added
            // to the error like any other.
            let last_bit = if depth >= KINK_DEPTH {
                KINK_SHARE * tol[i]
            } else {
                0.0
            };
            e[i] <= (tol[i] * share).max(floor).max(of_length).max(last_bit)
        });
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

    /// An edge that ends a rounding past a breakpoint has no span there to halve without end.
    #[test]
    fn an_edge_that_ends_a_rounding_past_a_breakpoint_is_measured() {
        let knots = vec![0.0, 0.0, 0.5, 1.0, 1.0];
        let points = [0.0, 1.0, 5.0].map(|x| Point3::new(x, 0.0, 0.0));
        let curve =
            crate::primitives::curve::NurbsCurve::new(1, points.to_vec(), vec![1.0; 3], knots);
        let curve = curve.expect("two straights");
        let end = 0.5 + 4.0 * f64::EPSILON;
        let mut f = |t: f64, out: &mut Vals| {
            *out = [if t <= 0.5 { 2.0 } else { 8.0 }; N];
            Ok(())
        };
        for (from, to) in [(0.25, end), (end, 0.25)] {
            let got = along_spans(&mut f, &curve, from, to, &[1e-13; N]);
            let (sum, _) = got.unwrap_or_else(|_| panic!("from {from} to {to}"));
            assert!((sum[0].abs() - 0.5).abs() < 1e-12, "{}", sum[0]);
        }
    }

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

    /// A trimmed torus face, by its own closed form. The patch
    /// `[u0, u1] × [v0, v1]` of a ring torus (R = 6, r = 2) is bounded by four
    /// exact circle arcs, two parallels and two meridians: a DISC on the
    /// torus. Its range of `v` straddles `v = π`, where the closed-form
    /// inversion jumps a whole turn, so only a loop kept on its own branch
    /// integrates right. The same arcs as a hole in the whole torus (the
    /// primitive's seam loop as the outer loop) must give the torus less the
    /// patch. With `p0` the torus centre:
    ///
    /// * area `r Δu (R Δv + r (sin v1 − sin v0))`;
    /// * volume term `⅓∬ x·n = (r/3) Δu ∫ (R + r cos v)(R cos v + r) dv`.
    #[test]
    fn torus_patch_and_torus_less_patch_match_closed_forms() {
        use crate::math::{Point3, Vector3};
        use crate::primitives::curve::{Arc, ParameterRange};
        use crate::primitives::edge::{Edge, EdgeOrientation};
        use crate::primitives::face::{Face, FaceOrientation};
        use crate::primitives::r#loop::{Loop, LoopType};
        use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

        let (big, r) = (6.0_f64, 2.0_f64);
        let (u0, u1, v0, v1) = (0.3_f64, 1.4_f64, 2.6_f64, 3.9_f64);
        let mut model = BRepModel::new();
        let solid = match TopologyBuilder::new(&mut model)
            .create_torus_3d(Point3::ORIGIN, Vector3::Z, big, r)
            .unwrap()
        {
            GeometryId::Solid(id) => Some(id),
            _ => None,
        }
        .unwrap();
        let whole_face = model
            .shells
            .get(model.solids.get(solid).unwrap().outer_shell)
            .unwrap()
            .faces[0];
        let surface_id = model.faces.get(whole_face).unwrap().surface_id;
        let t = *model
            .surfaces
            .get(surface_id)
            .unwrap()
            .as_any()
            .downcast_ref::<Torus>()
            .unwrap();
        let (x, y, a) = (t.ref_dir, t.axis.cross(&t.ref_dir), t.axis);
        let e = |u: f64| x * u.cos() + y * u.sin();
        let at = |u: f64, v: f64| e(u) * (big + r * v.cos()) + a * (r * v.sin());

        let parallel = |v: f64| {
            Arc::with_x_axis(a * (r * v.sin()), a, x, big + r * v.cos(), u0, u1 - u0).unwrap()
        };
        let meridian =
            |u: f64| Arc::with_x_axis(e(u) * big, e(u).cross(&a), e(u), r, v0, v1 - v0).unwrap();
        let corners = [at(u0, v0), at(u1, v0), at(u1, v1), at(u0, v1)];
        let vid: Vec<u32> = corners
            .iter()
            .map(|p| model.vertices.add(p.x, p.y, p.z))
            .collect();
        let mut edge = |curve: Arc, from: usize, to: usize| {
            let c = model.curves.add(Box::new(curve));
            model.edges.add(Edge::new(
                0,
                vid[from],
                vid[to],
                c,
                EdgeOrientation::Forward,
                ParameterRange::new(0.0, 1.0),
            ))
        };
        let bottom = edge(parallel(v0), 0, 1);
        let right = edge(meridian(u1), 1, 2);
        let top = edge(parallel(v1), 3, 2);
        let left = edge(meridian(u0), 0, 3);
        let mut ring = |forward: bool| {
            let mut lp = Loop::new(0, LoopType::Outer);
            for (id, along) in [(bottom, true), (right, true), (top, false), (left, false)] {
                lp.add_edge(id, along == forward);
            }
            model.loops.add(lp)
        };
        let patch_loop = ring(true);
        let hole_loop = ring(false);
        let patch = model.faces.add(Face::new(
            0,
            surface_id,
            patch_loop,
            FaceOrientation::Forward,
        ));
        model
            .faces
            .get_mut(whole_face)
            .unwrap()
            .add_inner_loop(hole_loop);

        let (du, dv) = (u1 - u0, v1 - v0);
        let area = r * du * (big * dv + r * (v1.sin() - v0.sin()));
        let vol = r / 3.0
            * du
            * ((big * big + r * r) * (v1.sin() - v0.sin())
                + big * r * dv
                + big * r * (dv / 2.0 + ((2.0 * v1).sin() - (2.0 * v0).sin()) / 4.0));
        let torus_area = 4.0 * PI * PI * big * r;
        let torus_vol = 2.0 * PI * PI * big * r * r;
        let size = 2.0 * (big + r);
        for (face_id, want_area, want_vol) in [
            (patch, area, vol),
            (whole_face, torus_area - area, torus_vol - vol),
        ] {
            let face = model.faces.get(face_id).unwrap();
            let prep = FacePrep::gather(face_id, face, &model).unwrap();
            let out = prep
                .integrate(Point3::ORIGIN, size, GK_REL_TOL, size)
                .unwrap();
            let (got_area, got_vol) = (out.vals[C_AREA], out.vals[C_VOL]);
            assert!(
                (got_area - want_area).abs() < 1e-11 * torus_area,
                "face {face_id}: area {got_area} vs {want_area}"
            );
            assert!(
                (got_vol - want_vol).abs() < 1e-11 * torus_vol,
                "face {face_id}: volume term {got_vol} vs {want_vol}"
            );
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

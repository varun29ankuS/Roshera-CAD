//! A sketch-based extrude or revolve, checked against the profile it was
//! built from.
//!
//! The soundness certificate proves the result is a valid solid. It cannot
//! prove the solid is the one the profile describes: on 2026-12-04
//! (CADGenBench 105 #39, 110 #67) a sketch's bore circles were misfiled as
//! regions of their own, each was extruded as a solid disc and union-folded
//! into the plate, filling its own hole. Six holes were sketched, two were
//! made, and the reply said `sound: true`.
//!
//! So every profile extrude / revolve PREDICTS its result from the regions
//! it was handed, before building, and holds the built solid to it:
//!
//! * **Betti numbers.** Regions do not touch (the sketch's profile-contact
//!   check refuses that), so each region is one body: `b0` = regions. An
//!   extruded region with `h` holes is a body with `h` through-holes, so
//!   `b1` = holes, `b2` = 0. A partial revolve is the same. A full revolve
//!   of a region clear of the axis is a ring (one tunnel), and each hole
//!   clear of the axis sweeps an enclosed ring-shaped void (one void, one
//!   more tunnel); a region with an edge lying on the axis closes over the
//!   axis (no tunnel of its own). Where the geometry does not decide which
//!   case applies (a loop meeting the axis at a point), the Betti numbers
//!   are NOT predicted, and the check says so -- never guessed.
//! * **Volume, exactly.** Each loop's area and first moments come from
//!   Green's theorem along its typed edges: closed forms for lines and
//!   circles, Gauss-Legendre quadrature (to rounding) for arcs and NURBS.
//!   An extrude is `area × distance × |d̂ · (u × v)|`; a revolve is Pappus,
//!   `|angle| × ∫∫ ρ dA`. The solid's volume is held to it within the
//!   relative bound its own mass-properties provenance states.
//!
//! A mismatch is the typed refusal [`OperationError::ProfileMismatch`],
//! naming each disagreement; the caller's model is left as it was.

use crate::harness::betti::brep_betti;
use crate::math::Vector3;
use crate::operations::extrude::{ProfileLoop, ProfileRegion};
use crate::operations::OperationError;
use crate::primitives::solid::{Exactness, SolidId};
use crate::primitives::topology_builder::BRepModel;
use crate::sketch2d::sketch_topology::ProfileEdge;
use serde::{Deserialize, Serialize};
use std::f64::consts::{PI, TAU};

/// What the profile says the result must be.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfilePrediction {
    /// Regions handed to the operation (each one body).
    pub regions: usize,
    /// Hole loops across all regions.
    pub holes: usize,
    /// `[b0, b1, b2]` the result must have; `None` when the profile's
    /// geometry does not decide them (see `betti_note`).
    pub betti: Option<[usize; 3]>,
    /// Why `betti` is not predicted, when it is not.
    pub betti_note: Option<String>,
    /// The exact volume the profile sweeps (mm³); `None` with
    /// `volume_note` when the frame does not allow an exact figure.
    pub volume: Option<f64>,
    /// Why `volume` is not predicted, when it is not.
    pub volume_note: Option<String>,
}

/// The result held to its profile: what was predicted, what was measured,
/// and every disagreement. Carried on success (so the reply can show it)
/// and inside [`OperationError::ProfileMismatch`] on refusal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileCheck {
    /// `"extrude"` or `"revolve"`.
    pub operation: String,
    pub predicted: ProfilePrediction,
    /// `[b0, b1, b2]` counted on the result's B-Rep (`None`: not countable,
    /// with the reason in `mismatches` when a prediction needed it).
    pub actual_betti: Option<[usize; 3]>,
    /// The result's volume as its mass properties measured it.
    pub actual_volume: Option<f64>,
    /// Relative tolerance the volume comparison allowed.
    pub volume_tolerance: f64,
    /// Where `actual_volume` comes from: `"exact"`, a mesh estimate with
    /// its bound, or `"unavailable"`.
    pub volume_basis: String,
    /// Every disagreement, in words. Empty = the result is what the
    /// profile describes.
    pub mismatches: Vec<String>,
}

impl ProfileCheck {
    /// Whether the result matched its profile.
    pub fn passed(&self) -> bool {
        self.mismatches.is_empty()
    }
}

impl std::fmt::Display for ProfileCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the {} result is not what its profile describes ({} region(s), {} hole(s)): {}",
            self.operation,
            self.predicted.regions,
            self.predicted.holes,
            self.mismatches.join("; ")
        )
    }
}

/// Relative volume tolerance when the result's volume is exact: room for
/// rounding in two independent integrations, nothing more.
const EXACT_VOLUME_REL_TOL: f64 = 1e-7;

/// How close (mm) a profile point must be to a revolve axis to lie ON it.
/// The same pole tolerance the revolve band builder closes to the axis at.
const ON_AXIS_TOL: f64 = 1e-4;

/// Signed area and first moments of a closed loop, by Green's theorem:
/// `area = ½∮(x dy − y dx)`, `mx = ∫∫x dA = ∮ x²/2 dy`,
/// `my = ∫∫y dA = −∮ y²/2 dx`. Positive area = counter-clockwise.
#[derive(Debug, Clone, Copy, Default)]
struct LoopIntegrals {
    area: f64,
    mx: f64,
    my: f64,
}

impl LoopIntegrals {
    fn add(&mut self, o: LoopIntegrals) {
        self.area += o.area;
        self.mx += o.mx;
        self.my += o.my;
    }

    /// The same integrals for the loop walked counter-clockwise.
    fn ccw(self) -> LoopIntegrals {
        if self.area < 0.0 {
            LoopIntegrals {
                area: -self.area,
                mx: -self.mx,
                my: -self.my,
            }
        } else {
            self
        }
    }
}

/// 8-point Gauss-Legendre nodes / weights on [-1, 1].
const GL8: [(f64, f64); 8] = [
    (-0.960_289_856_497_536_3, 0.101_228_536_290_376_3),
    (-0.796_666_477_413_626_7, 0.222_381_034_453_374_5),
    (-0.525_532_409_916_329_0, 0.313_706_645_877_887_3),
    (-0.183_434_642_495_649_8, 0.362_683_783_378_362_0),
    (0.183_434_642_495_649_8, 0.362_683_783_378_362_0),
    (0.525_532_409_916_329_0, 0.313_706_645_877_887_3),
    (0.796_666_477_413_626_7, 0.222_381_034_453_374_5),
    (0.960_289_856_497_536_3, 0.101_228_536_290_376_3),
];

/// The integrals of one curve piece over `[t0, t1]`, given its point and
/// derivative at `t`, by 8-point Gauss-Legendre.
fn quadrature(t0: f64, t1: f64, eval: impl Fn(f64) -> ([f64; 2], [f64; 2])) -> LoopIntegrals {
    let (mid, half) = ((t0 + t1) / 2.0, (t1 - t0) / 2.0);
    let mut out = LoopIntegrals::default();
    for (node, w) in GL8 {
        let ([x, y], [dx, dy]) = eval(mid + half * node);
        let k = w * half;
        out.area += k * (x * dy - y * dx) / 2.0;
        out.mx += k * x * x / 2.0 * dy;
        out.my -= k * y * y / 2.0 * dx;
    }
    out
}

/// Exact integrals of the segment `a → b` (the integrands are polynomials
/// in the segment parameter of degree ≤ 2).
fn line_integrals(a: [f64; 2], b: [f64; 2]) -> LoopIntegrals {
    LoopIntegrals {
        area: (a[0] * b[1] - b[0] * a[1]) / 2.0,
        mx: (b[1] - a[1]) * (a[0] * a[0] + a[0] * b[0] + b[0] * b[0]) / 6.0,
        my: -(b[0] - a[0]) * (a[1] * a[1] + a[1] * b[1] + b[1] * b[1]) / 6.0,
    }
}

/// Signed sweep of a typed arc, by the SAME convention the kernel builds it
/// with (`extrude::build_analytic_loop`): CCW positive, equal angles a full
/// turn.
pub(super) fn arc_sweep(start_angle: f64, end_angle: f64, ccw: bool) -> f64 {
    let delta = if ccw {
        (end_angle - start_angle).rem_euclid(TAU)
    } else {
        (start_angle - end_angle).rem_euclid(TAU)
    };
    let delta = if delta < 1e-12 { TAU } else { delta };
    if ccw {
        delta
    } else {
        -delta
    }
}

/// How often a stretch is halved before its integrals are taken as they are.
const HALVINGS: usize = 12;
/// How much an integral may change by when its stretch is halved and be
/// settled, a share of what a square, or a cube, of the curve's size is.
const SETTLED: f64 = 1e-12;

/// The integrals of a piece over `range`, found as `whole` in one go, on
/// halves of it until halving changes nothing; `size` is the curve's largest
/// coordinate.
fn settled(
    range: (f64, f64),
    whole: LoopIntegrals,
    size: f64,
    halvings: usize,
    at: &impl Fn(f64) -> ([f64; 2], [f64; 2]),
) -> LoopIntegrals {
    let mid = 0.5 * (range.0 + range.1);
    let (low, high) = ((range.0, mid), (mid, range.1));
    let (a, b) = (quadrature(low.0, low.1, at), quadrature(high.0, high.1, at));
    let mut both = a;
    both.add(b);
    let still = |x: f64, y: f64, of: f64| (x - y).abs() <= SETTLED * of;
    let done = still(both.area, whole.area, size.powi(2))
        && still(both.mx, whole.mx, size.powi(3))
        && still(both.my, whole.my, size.powi(3));
    if done || halvings == 0 {
        return both;
    }
    let mut out = settled(low, a, size, halvings - 1, at);
    out.add(settled(high, b, size, halvings - 1, at));
    out
}

fn edge_integrals(edge: &ProfileEdge) -> Result<LoopIntegrals, String> {
    match edge {
        ProfileEdge::Line { start, end } => Ok(line_integrals(*start, *end)),
        ProfileEdge::Circle { center, radius } => {
            // A full circle is its own loop, walked counter-clockwise.
            let area = PI * radius * radius;
            Ok(LoopIntegrals {
                area,
                mx: center[0] * area,
                my: center[1] * area,
            })
        }
        ProfileEdge::Arc {
            center,
            radius,
            start_angle,
            end_angle,
            ccw,
        } => {
            let sweep = arc_sweep(*start_angle, *end_angle, *ccw);
            // Pieces of at most π/8: the trigonometric integrands are then
            // integrated to rounding by 8 Gauss-Legendre points.
            let pieces = (sweep.abs() / (PI / 8.0)).ceil().max(1.0) as usize;
            let mut out = LoopIntegrals::default();
            for k in 0..pieces {
                let t0 = start_angle + sweep * k as f64 / pieces as f64;
                let t1 = start_angle + sweep * (k + 1) as f64 / pieces as f64;
                out.add(quadrature(t0, t1, |t| {
                    let (s, c) = t.sin_cos();
                    (
                        [center[0] + radius * c, center[1] + radius * s],
                        [-radius * s, radius * c],
                    )
                }));
            }
            Ok(out)
        }
        ProfileEdge::Nurbs {
            degree,
            control_points,
            weights,
            knots,
        } => {
            let cps: Vec<crate::math::Point3> = control_points
                .iter()
                .map(|p| crate::math::Point3::new(p[0], p[1], 0.0))
                .collect();
            let w = weights
                .clone()
                .unwrap_or_else(|| vec![1.0; control_points.len()]);
            // Clamped, so that every knot span is the curve's: a periodic
            // spline's knots run past both ends of it.
            let curve = crate::math::nurbs::NurbsCurve::new(cps, w, knots.clone(), *degree)
                .and_then(|c| c.clamped().map_err(|_| "its knots do not hold it"))
                .map_err(|e| format!("NURBS profile edge: {e}"))?;
            // Every non-empty knot span by 8 Gauss-Legendre points on ever
            // shorter pieces: a rational's weights may gather its bend in a
            // small part of a span.
            let size = (control_points.iter().flatten()).fold(0.0, |m: f64, c| m.max(c.abs()));
            let mut out = LoopIntegrals::default();
            for pair in curve.knots.values().windows(2) {
                let (k0, k1) = (pair[0], pair[1]);
                if !(k1 > k0) {
                    continue;
                }
                let at = |t: f64| {
                    let p = curve.evaluate_derivatives(t, 1);
                    let d = p.derivative1.unwrap_or(Vector3::new(0.0, 0.0, 0.0));
                    ([p.point.x, p.point.y], [d.x, d.y])
                };
                out.add(settled(
                    (k0, k1),
                    quadrature(k0, k1, at),
                    size,
                    HALVINGS,
                    &at,
                ));
            }
            Ok(out)
        }
    }
}

/// The area of `region` and its first moments, `[∫ dA, ∫ x dA, ∫ y dA]`.
pub(super) fn area_and_moments(region: &ProfileRegion) -> Result<[f64; 3], String> {
    let outer = loop_integrals(&region.outer)?;
    let mut out = [outer.area, outer.mx, outer.my];
    for hole in &region.holes {
        let h = loop_integrals(hole)?;
        for (sum, x) in out.iter_mut().zip([h.area, h.mx, h.my]) {
            *sum -= x;
        }
    }
    Ok(out)
}

/// The integrals of `lp` walked counter-clockwise, whichever way it is given.
fn loop_integrals(lp: &ProfileLoop) -> Result<LoopIntegrals, String> {
    walked(lp).map(LoopIntegrals::ccw)
}

/// The area a loop goes round, below nothing where it is walked clockwise.
pub(super) fn signed_area(lp: &ProfileLoop) -> Result<f64, String> {
    walked(lp).map(|l| l.area)
}

/// The integrals of `lp` as it is walked.
fn walked(lp: &ProfileLoop) -> Result<LoopIntegrals, String> {
    let mut out = LoopIntegrals::default();
    match lp {
        ProfileLoop::Polygon(poly) => {
            if poly.len() < 3 {
                return Err(format!("a polygon loop of {} points", poly.len()));
            }
            for (k, a) in poly.iter().enumerate() {
                out.add(line_integrals(*a, poly[(k + 1) % poly.len()]));
            }
        }
        ProfileLoop::Edges(edges) => {
            for e in edges {
                out.add(edge_integrals(e)?);
            }
        }
    }
    if !(out.area.is_finite() && out.mx.is_finite() && out.my.is_finite()) {
        return Err("a loop's area is not finite".to_string());
    }
    Ok(out)
}

/// Predict a profile extrude: `regions` swept `distance` along `direction`
/// from the plane spanned by `u_axis`, `v_axis` (the plane coordinates the
/// loops are given in).
pub(crate) fn predict_extrude(
    regions: &[ProfileRegion],
    distance: f64,
    direction: Vector3,
    u_axis: Vector3,
    v_axis: Vector3,
) -> Result<ProfilePrediction, String> {
    let dir = direction
        .normalize()
        .map_err(|e| format!("extrude direction: {e:?}"))?;
    // Height per unit distance, times the plane's area scale |u × v|.
    let factor = distance.abs() * dir.dot(&u_axis.cross(&v_axis)).abs();
    let mut volume = 0.0;
    let mut holes = 0usize;
    for region in regions {
        let mut net = loop_integrals(&region.outer)?.area;
        for hole in &region.holes {
            net -= loop_integrals(hole)?.area;
            holes += 1;
        }
        volume += net * factor;
    }
    Ok(ProfilePrediction {
        regions: regions.len(),
        holes,
        betti: Some([regions.len(), holes, 0]),
        betti_note: None,
        volume: Some(volume),
        volume_note: None,
    })
}

/// Where a loop lies with respect to a revolve axis.
#[derive(Debug, Clone, Copy, PartialEq)]
enum AxisSide {
    /// Every point further than [`ON_AXIS_TOL`] from the axis.
    Clear,
    /// On one side, with a straight edge lying along the axis.
    OnAxis,
    /// Neither decided (meets the axis at a point, or crosses it).
    Undecided,
}

/// Which side of the in-plane axis (unit direction `d` through `o`) a loop
/// lies on: bounds of the signed distance `s` over the loop (exact for
/// lines, arcs and circles; conservative for NURBS -- their control hull),
/// and whether a straight edge lies along the axis.
fn axis_side(lp: &ProfileLoop, o: [f64; 2], d: [f64; 2]) -> AxisSide {
    let s = |p: [f64; 2]| d[0] * (p[1] - o[1]) - d[1] * (p[0] - o[0]);
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut on_axis_line = false;
    let see = |v: f64, lo: &mut f64, hi: &mut f64| {
        *lo = lo.min(v);
        *hi = hi.max(v);
    };
    let mut line = |a: [f64; 2], b: [f64; 2], lo: &mut f64, hi: &mut f64| {
        let (sa, sb) = (s(a), s(b));
        see(sa, lo, hi);
        see(sb, lo, hi);
        if sa.abs() <= ON_AXIS_TOL && sb.abs() <= ON_AXIS_TOL {
            on_axis_line = true;
        }
    };
    match lp {
        ProfileLoop::Polygon(poly) => {
            for (k, a) in poly.iter().enumerate() {
                line(*a, poly[(k + 1) % poly.len()], &mut lo, &mut hi);
            }
        }
        ProfileLoop::Edges(edges) => {
            for e in edges {
                match e {
                    ProfileEdge::Line { start, end } => line(*start, *end, &mut lo, &mut hi),
                    ProfileEdge::Circle { center, radius } => {
                        lo = lo.min(s(*center) - radius);
                        hi = hi.max(s(*center) + radius);
                    }
                    ProfileEdge::Arc {
                        center,
                        radius,
                        start_angle,
                        end_angle,
                        ccw,
                    } => {
                        let sweep = arc_sweep(*start_angle, *end_angle, *ccw);
                        let at =
                            |t: f64| [center[0] + radius * t.cos(), center[1] + radius * t.sin()];
                        for v in [s(at(*start_angle)), s(at(start_angle + sweep))] {
                            lo = lo.min(v);
                            hi = hi.max(v);
                        }
                        // s(θ) = s(c) + r·sin(θ − φ), φ = atan2(d): its
                        // extremes at φ ± π/2, where they lie on the arc.
                        let phi = d[1].atan2(d[0]);
                        let on_arc = |theta: f64| {
                            let off = if sweep >= 0.0 {
                                (theta - start_angle).rem_euclid(TAU)
                            } else {
                                (start_angle - theta).rem_euclid(TAU)
                            };
                            off <= sweep.abs()
                        };
                        if on_arc(phi + PI / 2.0) {
                            hi = hi.max(s(*center) + radius);
                        }
                        if on_arc(phi - PI / 2.0) {
                            lo = lo.min(s(*center) - radius);
                        }
                    }
                    ProfileEdge::Nurbs { control_points, .. } => {
                        for p in control_points {
                            lo = lo.min(s(*p));
                            hi = hi.max(s(*p));
                        }
                    }
                }
            }
        }
    }
    if lo > ON_AXIS_TOL || hi < -ON_AXIS_TOL {
        AxisSide::Clear
    } else if on_axis_line && (lo >= -ON_AXIS_TOL || hi <= ON_AXIS_TOL) {
        AxisSide::OnAxis
    } else {
        AxisSide::Undecided
    }
}

/// Predict a profile revolve of `regions` by `angle` (radians) about the
/// in-plane axis through `axis_origin` along `axis_direction`.
pub(crate) fn predict_revolve(
    regions: &[ProfileRegion],
    axis_origin: [f64; 2],
    axis_direction: [f64; 2],
    angle: f64,
    u_axis: Vector3,
    v_axis: Vector3,
) -> Result<ProfilePrediction, String> {
    let mag = axis_direction[0].hypot(axis_direction[1]);
    if !(mag > 0.0) {
        return Err("revolve axis direction is zero".to_string());
    }
    let d = [axis_direction[0] / mag, axis_direction[1] / mag];
    let orthonormal = (u_axis.magnitude() - 1.0).abs() < 1e-9
        && (v_axis.magnitude() - 1.0).abs() < 1e-9
        && u_axis.dot(&v_axis).abs() < 1e-9;
    let full = (angle.abs() - TAU).abs() < 1e-9;

    let mut first_moment = 0.0;
    let mut holes = 0usize;
    let (mut b1, mut b2) = (0usize, 0usize);
    let mut betti_note: Option<String> = None;
    for (r, region) in regions.iter().enumerate() {
        // ∫∫ s dA over the region = d·(My − o_y A) − ... (s is linear).
        let moment = |li: LoopIntegrals| {
            d[0] * (li.my - axis_origin[1] * li.area) - d[1] * (li.mx - axis_origin[0] * li.area)
        };
        let mut m = moment(loop_integrals(&region.outer)?);
        for hole in &region.holes {
            m -= moment(loop_integrals(hole)?);
            holes += 1;
        }
        first_moment += m.abs();

        if full {
            match axis_side(&region.outer, axis_origin, d) {
                AxisSide::Clear => b1 += 1,
                AxisSide::OnAxis => {}
                AxisSide::Undecided => {
                    betti_note.get_or_insert_with(|| {
                        format!(
                            "region {r}'s outline meets the axis without an edge along it: \
                             the full revolve's tunnels are not predicted"
                        )
                    });
                }
            }
            for (h, hole) in region.holes.iter().enumerate() {
                if axis_side(hole, axis_origin, d) == AxisSide::Clear {
                    b1 += 1;
                    b2 += 1;
                } else {
                    betti_note.get_or_insert_with(|| {
                        format!(
                            "hole {h} of region {r} is not clear of the axis: the full \
                             revolve's tunnels and voids are not predicted"
                        )
                    });
                }
            }
        } else {
            b1 += region.holes.len();
        }
    }
    let (volume, volume_note) = if orthonormal {
        (Some(angle.abs() * first_moment), None)
    } else {
        (
            None,
            Some("the sketch frame is not orthonormal: no exact Pappus volume".to_string()),
        )
    };
    Ok(ProfilePrediction {
        regions: regions.len(),
        holes,
        betti: if betti_note.is_some() {
            None
        } else {
            Some([regions.len(), b1, b2])
        },
        betti_note,
        volume,
        volume_note,
    })
}

/// Hold the built `solid` to `predicted`.
pub(crate) fn check_against_profile(
    model: &mut BRepModel,
    solid: SolidId,
    operation: &str,
    predicted: ProfilePrediction,
) -> ProfileCheck {
    let mut mismatches = Vec::new();

    let actual_betti = match brep_betti(model, solid) {
        Ok(b) => Some([b.b0, b.b1, b.b2]),
        Err(why) => {
            if predicted.betti.is_some() {
                mismatches.push(format!(
                    "the result's Betti numbers could not be counted ({why}), so it cannot \
                     be shown to have the predicted bodies, holes and voids"
                ));
            }
            None
        }
    };
    if let (Some(p), Some(a)) = (predicted.betti, actual_betti) {
        if a[0] != p[0] {
            mismatches.push(if a[0] < p[0] {
                format!(
                    "{} region(s) were sketched but the result has {} bod(ies): a region was \
                     absorbed by another (one lies inside another's material)",
                    p[0], a[0]
                )
            } else {
                format!(
                    "{} region(s) were sketched but the result has {} bodies",
                    p[0], a[0]
                )
            });
        }
        if a[1] != p[1] {
            mismatches.push(format!(
                "the profile makes {} tunnel(s) (b1) but the result has {}{}",
                p[1],
                a[1],
                if a[1] < p[1] {
                    ": hole(s) were lost"
                } else {
                    ""
                }
            ));
        }
        if a[2] != p[2] {
            mismatches.push(format!(
                "the profile makes {} enclosed void(s) (b2) but the result has {}",
                p[2], a[2]
            ));
        }
    }

    let props = model.compute_solid_mass_properties(solid);
    let (actual_volume, volume_tolerance, volume_basis) = match &props {
        Some(p) => match p.provenance.volume {
            Exactness::Exact => (Some(p.volume), EXACT_VOLUME_REL_TOL, "exact".to_string()),
            Exactness::Approximate {
                method,
                rel_error_bound,
            } => (
                Some(p.volume),
                rel_error_bound.max(EXACT_VOLUME_REL_TOL),
                format!("{method:?} estimate, relative bound {rel_error_bound:e}"),
            ),
            Exactness::Unavailable => (None, 0.0, "unavailable".to_string()),
        },
        None => (None, 0.0, "unavailable".to_string()),
    };
    if let (Some(want), Some(got)) = (predicted.volume, actual_volume) {
        let rel = (got - want).abs() / want.abs().max(f64::MIN_POSITIVE);
        if !(rel <= volume_tolerance) {
            mismatches.push(format!(
                "the result's volume is {got:.6} mm³ but the profile sweeps {want:.6} mm³ \
                 ({:+.4}%, beyond the {volume_tolerance:e} relative tolerance of a {volume_basis} \
                 volume)",
                (got - want) / want.abs().max(f64::MIN_POSITIVE) * 100.0
            ));
        }
    }

    ProfileCheck {
        operation: operation.to_string(),
        predicted,
        actual_betti,
        actual_volume,
        volume_tolerance,
        volume_basis,
        mismatches,
    }
}

/// The refusal for a failed check.
pub(crate) fn refusal(check: ProfileCheck) -> OperationError {
    OperationError::ProfileMismatch(Box::new(check))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Point3, Tolerance};
    use crate::operations::extrude::extrude_profile_regions;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> ProfileLoop {
        ProfileLoop::Polygon(vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]])
    }

    /// A 40 x 30 plate with a 10 x 10 window, 5 thick, built and predicted.
    fn plate() -> (BRepModel, SolidId, ProfilePrediction) {
        let regions = [ProfileRegion {
            outer: rect(0.0, 0.0, 40.0, 30.0),
            holes: vec![rect(15.0, 10.0, 25.0, 20.0)],
        }];
        let (u, v) = (Vector3::new(1.0, 0.0, 0.0), Vector3::new(0.0, 1.0, 0.0));
        let mut model = BRepModel::new();
        let solid = extrude_profile_regions(
            &mut model,
            Point3::new(0.0, 0.0, 0.0),
            u,
            v,
            &regions,
            5.0,
            None,
            Tolerance::default(),
        )
        .expect("plate");
        let predicted =
            predict_extrude(&regions, 5.0, Vector3::new(0.0, 0.0, 1.0), u, v).expect("predict");
        (model, solid, predicted)
    }

    /// The quarter circle again, run through at a speed that differs six
    /// hundredfold from end to end: the same area and moments.
    #[test]
    fn a_curve_run_through_unevenly_has_its_own_area() {
        for lump in [1.0, 25.0] {
            let quarter = ProfileEdge::Nurbs {
                degree: 2,
                control_points: vec![[3.0, 0.0], [3.0, 3.0], [0.0, 3.0]],
                weights: Some(vec![1.0, lump * 0.5_f64.sqrt(), lump * lump]),
                knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            };
            let got = edge_integrals(&quarter).expect("integrals");
            assert!((got.area - PI * 9.0 / 4.0).abs() < 1e-11, "{lump}: {got:?}");
            assert!((got.mx - 9.0).abs() < 1e-11, "{lump}: {got:?}");
            assert!((got.my - 9.0).abs() < 1e-11, "{lump}: {got:?}");
        }
    }

    #[test]
    fn the_plate_matches_its_prediction() {
        let (mut model, solid, predicted) = plate();
        assert_eq!(predicted.betti, Some([1, 1, 0]));
        assert_eq!(predicted.volume, Some((1200.0 - 100.0) * 5.0));
        let check = check_against_profile(&mut model, solid, "extrude", predicted);
        assert!(check.passed(), "{check:?}");
    }

    /// Each Betti number and the volume is compared on its own: a result
    /// differing in any one of them is named.
    #[test]
    fn every_number_is_held_to_the_prediction() {
        let cases: [(Option<[usize; 3]>, f64, &str); 4] = [
            (Some([2, 1, 0]), 1.0, "bod"),
            (Some([1, 2, 0]), 1.0, "hole(s) were lost"),
            (Some([1, 1, 1]), 1.0, "void"),
            (Some([1, 1, 0]), 1.05, "volume"),
        ];
        for (betti, scale, needle) in cases {
            let (mut model, solid, mut predicted) = plate();
            predicted.betti = betti;
            predicted.volume = predicted.volume.map(|v| v * scale);
            let check = check_against_profile(&mut model, solid, "extrude", predicted);
            assert_eq!(check.mismatches.len(), 1, "{needle}: {check:?}");
            assert!(check.mismatches[0].contains(needle), "{needle}: {check:?}");
        }
    }

    /// Areas and first moments by Green's theorem, against closed forms.
    #[test]
    fn exact_arc_and_circle_areas() {
        // A half-disc of R 10 (arc from 0 to π, closed by its diameter)
        // and a circle of R 2: areas π·50 and π·4, centroids by Green.
        let half = ProfileLoop::Edges(vec![
            ProfileEdge::Arc {
                center: [0.0, 0.0],
                radius: 10.0,
                start_angle: 0.0,
                end_angle: PI,
                ccw: true,
            },
            ProfileEdge::Line {
                start: [-10.0, 0.0],
                end: [10.0, 0.0],
            },
        ]);
        let li = loop_integrals(&half).expect("half disc");
        assert!((li.area - 50.0 * PI).abs() < 1e-11, "{}", li.area);
        // ∫∫ y dA over the upper half-disc = 2 R³ / 3.
        assert!((li.my - 2000.0 / 3.0).abs() < 1e-10, "{}", li.my);
        assert!(li.mx.abs() < 1e-10, "{}", li.mx);
        let circle = ProfileLoop::Edges(vec![ProfileEdge::Circle {
            center: [3.0, -1.0],
            radius: 2.0,
        }]);
        let lc = loop_integrals(&circle).expect("circle");
        assert!((lc.area - 4.0 * PI).abs() < 1e-12);
        assert!((lc.mx - 12.0 * PI).abs() < 1e-12);
    }
}

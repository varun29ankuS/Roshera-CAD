//! The general boolean pipeline, built alongside the old one (phase P2 of
//! `Roshera-vault/specs/2026-12-16-general-boolean-port.md`).
//!
//! This phase holds the pipeline's first stages, self-contained and not yet
//! called by `boolean_operation`:
//!
//! - [`tol`]: one linear tolerance, `LINEAR = 1e-7` mm, with the angular and
//!   tangent tolerances derived from it. No module here keeps its own epsilon.
//! - [`curve`]: [`IntersectionCurve`], a cubic B-spline plus the two surfaces
//!   it lies on, held to the fit contract (every span within `0.5 · LINEAR` of
//!   both surfaces and of the closed form at ¼, ½ and ¾).
//! - [`ssi`]: the intersection of two analytic surfaces (plane, cylinder,
//!   cone, sphere, torus) in general position, exactly where a closed form
//!   exists and along a swept family where one sweeps; every other pair as
//!   the exact solution on both surfaces, proved branch by branch
//!   ([`solved`], [`guide`], over the surfaces as [`carrier`] states them), or
//!   a typed refusal.
//! - [`csi`] (phase P3a): where an edge curve meets a face surface, each
//!   meeting a crossing or a touch by the touch rule, or the curve lying in
//!   the surface; [`cci`]: where two edge curves meet or run together;
//!   [`pool`]: the vertex pool every meeting goes into, merged within each
//!   vertex's own tolerance.
//! - [`domain`] (phase P3b): a face as a domain on its surface, its loops as
//!   trims with their parameter-plane images ([`pcurve`], [`param`]), read
//!   from the model by [`face_domain`], with point location by an exact
//!   winding number; [`split`]: every edge curve and intersection branch cut
//!   at the pool's vertices into pieces, overlapping pieces kept once.
//! - [`boolean`] (phases P3c, P3d1): the whole pipeline for operands whose
//!   faces are planes, cylinders and spheres: each face split into regions
//!   by an arrangement traced in the face's chart ([`arrange`], [`chart`]),
//!   each region classified ([`classify`]) and selected by one table, the
//!   kept faces sewn into peer bodies ([`sew`]) and written as one solid
//!   ([`write`]). Faces on planes, cylinders, cones, spheres and tori
//!   (phase P3d5: a torus face is traced in an annulus chart cut along its
//!   own seam meridian, [`chart`]); a torus face that winds round its axis
//!   with no meridian seam ([`GeneralBooleanError::UnsupportedSurface`]),
//!   a pair whose intersection cannot be proved ([`GeneralBooleanError::Ssi`])
//!   and a tangent contact ([`GeneralBooleanError::UnsupportedContact`]) are
//!   refused with a type. It is not yet called by `boolean_operation`.
//!
//! A thread's flank, a helicoid, is a surface of the pipeline too ([`screw`],
//! [`ssi`]): cut in closed form by a plane that holds its axis or is square to
//! it and by a cylinder, a cone or a helicoid about it, clear of any surface it
//! is shown to stand apart from, and refused by name beside any other. An
//! operand with one comes here from `boolean_operation`, whatever that one's
//! own pipeline.
//!
//! The methods are ported from springrep (MIT OR Apache-2.0, Copyright (c)
//! 2026 Springcraft, Inc.); each ported file names its source, and
//! `geometry-engine/NOTICE` carries the licence.
//
// gate: allow-ungated because phase P2 builds this module alongside the old
// boolean on purpose; phase P3 wires it into the pipeline and its first
// production call site lands with that switch (spec, "Phases").

pub(crate) mod arrange;
pub mod carrier;
pub mod cci;
pub(crate) mod chart;
pub mod check;
pub(crate) mod classify;
pub mod csi;
pub mod curve;
pub(crate) mod domain;
pub(crate) mod edge_curve;
pub mod error;
pub(crate) mod extruded;
pub(crate) mod face_domain;
pub mod guide;
pub(crate) mod jet;
pub mod many;
pub mod meridian;
pub(crate) mod numeric;
pub(crate) mod own_crossing;
pub(crate) mod param;
pub(crate) mod pcurve;
pub(crate) mod piece;
pub(crate) mod planar;
pub mod pool;
pub(crate) mod recognise;
pub(crate) mod revolved;
pub(crate) mod screw;
pub(crate) mod sew;
pub(crate) mod shared_border;
pub mod sheet;
pub(crate) mod sheet_draw;
pub(crate) mod sheet_measure;
pub(crate) mod snap;
pub mod solved;
pub(crate) mod spline;
pub(crate) mod spline_form;
pub mod split;
pub mod ssi;
pub(crate) mod standoff;
pub mod surface;
pub mod swept;
pub(crate) mod thin;
pub mod tol;
pub(crate) mod turned;
pub(crate) mod turned_conic;
#[cfg(test)]
mod turned_conic_tests;
pub(crate) mod turned_wall;
pub(crate) mod whole;
pub(crate) mod write;

pub use cci::{curve_curve, CurveCurveHit, CurveCurveMeet, CurveOverlap};
pub use csi::{curve_surface, CsiHit, CurveSurfaceMeet, HitKind};
pub use curve::IntersectionCurve;
pub use domain::{OnBoundary, Where};
pub use error::{CsiError, DomainError, GeneralBooleanError, GeneralSsiError};
pub use many::{difference_all, union_all};
pub use pool::VertexPool;
pub use solved::{KeptBranch, SolvedBranch, StoredBranch};
pub use ssi::{
    intersect, intersect_surfaces, BranchCurve, IntersectionBranch, SurfaceIntersection,
};
pub use surface::{AnalyticSurface, Frame};
pub use swept::SweptBranch;

use crate::operations::{BooleanOp, BooleanOptions, OperationError};
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;

/// The boolean `op` of solids `a` and `b`, by the general pipeline, for
/// operands whose faces are planes, cylinders, cones, spheres, tori and
/// helicoids. Its signature follows
/// `boolean_operation`'s, so that phase P4's switch of the dispatch is one
/// line: the result is a new solid, the operands are retired, and the
/// operation is recorded as `boolean_operation` records it. The result
/// follows the peer-body contract: bodies that touch along an edge or at a
/// point are separate bodies, each with its own copy of the contact; voids
/// alone are inner shells.
///
/// Refused, before anything is written, with a [`GeneralBooleanError`]: an
/// operand face off the five surfaces, or a torus face that winds round its
/// axis with no meridian seam ([`GeneralBooleanError::UnsupportedSurface`]),
/// two faces whose intersection cannot be proved ([`GeneralBooleanError::Ssi`]),
/// a tangent contact ([`GeneralBooleanError::UnsupportedContact`]), an
/// empty result ([`GeneralBooleanError::EmptyResult`], as
/// `boolean_operation`'s `OperationError::EmptyResult`), and every case the
/// pipeline cannot decide.
// Called by `boolean_operation` where an operand has a thread; for all other
// operands its consumers are the tests and the brep-conformance suite adapter,
// until phase P4 switches the dispatch.
#[doc(hidden)]
pub fn boolean(
    model: &mut BRepModel,
    a: SolidId,
    b: SolidId,
    op: BooleanOp,
    options: BooleanOptions,
) -> Result<SolidId, GeneralBooleanError> {
    boolean_step(model, a, b, op, options, true).map(|(id, _)| id)
}

/// [`boolean`], recorded as an operation of its own or not: a step of a call
/// that records itself whole ([`many`]) is not, and that call records the
/// overlaps this one took as contacts (how deep, where), returned with the
/// result.
pub(crate) fn boolean_step(
    model: &mut BRepModel,
    a: SolidId,
    b: SolidId,
    op: BooleanOp,
    options: BooleanOptions,
    recorded: bool,
) -> Result<(SolidId, Vec<(f64, crate::math::Point3)>), GeneralBooleanError> {
    let refused = |e: OperationError| match e {
        OperationError::EmptyResult => GeneralBooleanError::EmptyResult,
        other => GeneralBooleanError::Operation(other.to_string()),
    };
    let mut t = std::time::Instant::now();
    if options.common.validate_before {
        crate::operations::lifecycle::validate_can_apply(
            model,
            crate::operations::lifecycle::OpSpec::Boolean {
                solid_a: a,
                solid_b: b,
            },
        )
        .map_err(refused)?;
    }
    let conflicts = crate::gdt::edit::datum_letter_conflicts(model, a, b);
    if !conflicts.is_empty() {
        return Err(GeneralBooleanError::Operation(format!(
            "both operands designate datum {}: delete or re-letter one first",
            conflicts.join(", ")
        )));
    }
    // Every refusal of the pipeline is typed; the snap before it writes to
    // operand B, so the whole runs under the rollback and a refusal leaves
    // the model as it was.
    lap("validate operands", &mut t);
    let mut refusal: Option<GeneralBooleanError> = None;
    let out = crate::operations::lifecycle::with_rollback(model, |model| {
        lap("snapshot for rollback", &mut t);
        let (sewn, measure, contact, parts) = match sewn(model, a, b, op, &options) {
            Ok(s) => s,
            Err(e) => {
                refusal = Some(e);
                return Err(OperationError::InvalidInput {
                    parameter: "operands".into(),
                    expected: "operands the general boolean takes".into(),
                    received: "a refused pair".into(),
                });
            }
        };
        t = std::time::Instant::now();
        let (id, faces) = write::write_solid(model, &sewn)?;
        write::name(model, a, b, op, &faces, &parts);
        lap("write", &mut t);
        // After `finish`, on the final model (operands retired, orphans
        // pruned): `finish` records the operation, which dirties the
        // result's cached certificate, so a certificate taken before it was
        // thrown away and computed again by the next caller. Taken here it
        // stays cached for that caller. A refusal still records nothing:
        // the rollback holds every record pending until the body succeeds
        // and drops them on a refusal.
        write::finish(model, a, b, op, id, &contact.taken, recorded)?;
        lap("finish", &mut t);
        if let Err(e) = check::self_check(model, id, &measure, &contact) {
            refusal = Some(e);
            return Err(OperationError::InvalidInput {
                parameter: "operands".into(),
                expected: "a result the general boolean's self-check passes".into(),
                received: "a result it refuses".into(),
            });
        }
        Ok((id, contact.taken))
    });
    match (out, refusal) {
        (Ok(done), _) => Ok(done),
        (Err(_), Some(e)) => Err(e),
        (Err(e), None) => Err(refused(e)),
    }
}

/// Prints a stage's time when `ROSHERA_BOOLEAN_PROFILE` is set (the way
/// `ROSHERA_CERT_PROFILE` does the certificate's), and starts the next one.
pub(crate) fn lap(stage: &str, since: &mut std::time::Instant) {
    static ON: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var_os("ROSHERA_BOOLEAN_PROFILE").is_some());
    if *ON {
        eprintln!(
            "[cert-profile] boolean {stage}: {:.3} ms",
            since.elapsed().as_secs_f64() * 1e3
        );
        *since = std::time::Instant::now();
    }
}

/// Whether a difference's tool never meets its target: no contact, and no
/// face of it kept.
fn removes_nothing(work: &planar::Work<'_>, selected: &planar::Selected) -> bool {
    !work.touches() && selected.faces.iter().all(|f| f.from.0 == 0)
}

/// Whether `tool` never meets `target`, as [`BooleanOptions`]'s
/// `refuse_disjoint_difference` asks of a difference. Operands the pipeline
/// does not take are not said to miss: the boolean itself answers for them.
fn misses(model: &BRepModel, target: SolidId, tool: SolidId) -> bool {
    planar::Work::new(model, target, tool).is_ok_and(|work| {
        work.select(BooleanOp::Difference)
            .is_ok_and(|(selected, _)| removes_nothing(&work, &selected))
    })
}

/// Faces a hair apart made one ([`snap`]), then stages 1 to 9: the result
/// sewn into bodies, ready to write, with sewing's measure of it and the
/// contact that would explain a result that does not certify
/// ([`check::Contact`]).
fn sewn(
    model: &mut BRepModel,
    a: SolidId,
    b: SolidId,
    op: BooleanOp,
    options: &BooleanOptions,
) -> Result<
    (
        sew::Sewn,
        sew::SewnMeasure,
        check::Contact,
        Vec<Vec<planar::Part>>,
    ),
    GeneralBooleanError,
> {
    let mut t = std::time::Instant::now();
    snap::snap_near_coincident(model, a, b)?;
    lap("snap", &mut t);
    let model = &*model;
    let work = planar::Work::new(model, a, b)?;
    t = std::time::Instant::now();
    let (selected, accounts) = work.select(op)?;
    lap("classify and select", &mut t);
    if options.refuse_disjoint_difference
        && op == BooleanOp::Difference
        && removes_nothing(&work, &selected)
    {
        return Err(GeneralBooleanError::DisjointDifference);
    }
    if selected.faces.is_empty() {
        return Err(GeneralBooleanError::EmptyResult);
    }
    let contact = check::Contact {
        tangent: work.tangent(),
        curved: work.curved(),
        thin: work.thin(),
        witnesses: check::witnesses(model, a, b, op, &accounts),
        taken: work.taken_as_contact().to_vec(),
    };
    lap("read witnesses", &mut t);
    let (sewn, measure, parts) = sew::sew(selected)?;
    lap("sew", &mut t);
    Ok((sewn, measure, contact, parts))
}

/// The P3c arrangement as its tests reach it.
// gate: allow-ungated because its only consumers are the P3c tests.
#[doc(hidden)]
pub mod probe_arrange {
    use super::arrange::{self, Half};
    use super::planar::{Class, Work};
    use super::GeneralBooleanError;
    use crate::math::Vector2;
    use crate::operations::BooleanOp;
    use crate::primitives::solid::SolidId;
    use crate::primitives::topology_builder::BRepModel;

    /// How one operand face was split and classified.
    #[derive(Clone, Debug)]
    pub struct FaceReport {
        /// 0 for the first operand, 1 for the second.
        pub side: usize,
        /// The face.
        pub face: u32,
        /// The face's own area.
        pub area: f64,
        /// Each region's loops as polygons in the face's plane, seen from
        /// outside, outer first.
        pub regions: Vec<Vec<Vec<(f64, f64)>>>,
        /// Each region's loops as `(piece, from vertex, to vertex)`.
        pub halves: Vec<Vec<Vec<(usize, usize, usize)>>>,
        /// The face's boundary pieces.
        pub boundary: Vec<usize>,
        /// The face's cuts.
        pub cuts: Vec<usize>,
        /// Each region's class: "in", "out", "on-same" or "on-opposite".
        pub classes: Vec<&'static str>,
        /// The middle of each piece the regions run along, by piece.
        pub mids: Vec<(usize, [f64; 3])>,
    }

    /// Every face of `a` and `b` as the pipeline splits and classifies it
    /// for `op`.
    pub fn face_reports(
        model: &BRepModel,
        a: SolidId,
        b: SolidId,
        op: BooleanOp,
    ) -> Result<Vec<FaceReport>, GeneralBooleanError> {
        let work = Work::new(model, a, b)?;
        let (_, accounts) = work.select(op)?;
        Ok(accounts
            .into_iter()
            .map(|s| FaceReport {
                mids: {
                    let mut ps: Vec<usize> =
                        s.halves.iter().flatten().flatten().map(|h| h.0).collect();
                    ps.sort_unstable();
                    ps.dedup();
                    ps.into_iter()
                        .filter_map(|p| work.piece_mid(p).map(|m| (p, [m.x, m.y, m.z])))
                        .collect()
                },
                side: s.side,
                face: s.face,
                area: s.area,
                regions: s
                    .regions
                    .iter()
                    .map(|r| {
                        r.iter()
                            .map(|l| l.iter().map(|p| (p.x, p.y)).collect())
                            .collect()
                    })
                    .collect(),
                halves: s.halves,
                boundary: s.boundary,
                cuts: s.cuts,
                classes: s
                    .classes
                    .iter()
                    .map(|c| match c {
                        Class::In => "in",
                        Class::Out => "out",
                        Class::On { same: true } => "on-same",
                        Class::On { same: false } => "on-opposite",
                    })
                    .collect(),
            })
            .collect())
    }

    /// The regions of a plane polygon with vertices `points`, boundary loops
    /// `boundary` (vertex indices, the region on their left; each side of a
    /// loop is its own piece) and cuts `cuts` (vertex pairs): each region's
    /// loops as vertex indices, outer first.
    pub fn arrange_polygon(
        points: &[(f64, f64)],
        boundary: &[Vec<usize>],
        cuts: &[(usize, usize)],
    ) -> Result<Vec<Vec<Vec<usize>>>, &'static str> {
        let mut piece = 0;
        let mut loops = Vec::new();
        for lp in boundary {
            let n = lp.len();
            let mut hs = Vec::with_capacity(n);
            for i in 0..n {
                hs.push(Half {
                    piece,
                    from: lp[i],
                    to: lp[(i + 1) % n],
                    fwd: true,
                });
                piece += 1;
            }
            loops.push(hs);
        }
        let cuts: Vec<Half> = cuts
            .iter()
            .map(|&(a, b)| {
                piece += 1;
                Half {
                    piece,
                    from: a,
                    to: b,
                    fwd: true,
                }
            })
            .collect();
        let at = |v: usize| {
            points
                .get(v)
                .map_or(Vector2::new(f64::NAN, f64::NAN), |&(x, y)| {
                    Vector2::new(x, y)
                })
        };
        let regions = arrange::split(&at, loops, cuts).map_err(|e| e.what())?;
        Ok(regions
            .into_iter()
            .map(|r| {
                r.into_iter()
                    .map(|l| l.into_iter().map(|h| h.from).collect())
                    .collect()
            })
            .collect())
    }
}

/// The writer of phase P3d1 as its tests reach it: bodies assembled by hand,
/// with curved faces and curved edges, written as the pipeline writes its
/// result.
// gate: allow-ungated because its only consumers are the P3d1 tests; the
// pipeline writes through `write` itself.
#[doc(hidden)]
pub mod probe_write {
    pub use super::piece::PieceCurve;
    pub use super::sew::{FaceSurface, Sewn, SewnEdge, SewnFace};
    use super::GeneralBooleanError;
    use crate::operations::{BooleanOp, BooleanOptions, OperationResult};
    use crate::primitives::solid::SolidId;
    use crate::primitives::topology_builder::BRepModel;

    /// `sewn` written into `model` as one new solid.
    pub fn write(model: &mut BRepModel, sewn: &Sewn) -> OperationResult<SolidId> {
        super::write::write_solid(model, sewn).map(|w| w.0)
    }

    /// `op` of `a` and `b` written into `model` as one new solid, with no
    /// self-check: what the pipeline built, for a test of the readers the
    /// self-check judges it by (the certificate, the mesh, the point query).
    /// The operands stay.
    pub fn unchecked(
        model: &mut BRepModel,
        a: SolidId,
        b: SolidId,
        op: BooleanOp,
    ) -> Result<SolidId, GeneralBooleanError> {
        let (sewn, _, _, _) = super::sewn(model, a, b, op, &BooleanOptions::default())?;
        super::write::write_solid(model, &sewn)
            .map(|w| w.0)
            .map_err(|e| GeneralBooleanError::Operation(e.to_string()))
    }
}

/// The face domain of phase P3b as its tests reach it: the domain of a face
/// of the model, with the questions the tests ask of it. An integration test
/// reaches only `pub` items, so the `pub(crate)` domain is wrapped here.
// gate: allow-ungated because its only consumers are the P3b tests; phase P3c
// reads faces through `face_domain` itself.
#[doc(hidden)]
pub mod probe {
    use super::domain::{Domain, TrimKind};
    use super::{AnalyticSurface, DomainError, OnBoundary, Where};
    use crate::math::{Point3, Vector2, Vector3};
    use crate::primitives::face::FaceId;
    use crate::primitives::topology_builder::BRepModel;

    /// A face's domain.
    pub struct FaceDomain<'m>(Domain<'m>);

    /// The domain of face `face` of `model`.
    pub fn face_domain(model: &BRepModel, face: FaceId) -> Result<FaceDomain<'_>, DomainError> {
        super::face_domain::closed_domain(model, face).map(FaceDomain)
    }

    impl FaceDomain<'_> {
        /// Where the point `p` lies.
        pub fn locate(&self, p: Point3) -> Where {
            self.0.locate(p)
        }

        /// Where the surface's point at `uv` lies.
        pub fn locate_uv(&self, uv: Vector2) -> Where {
            self.0.locate_uv(uv)
        }

        /// What of the boundary `p` lies on.
        pub fn boundary_at(&self, p: Point3) -> Option<OnBoundary> {
            self.0.boundary_at(p)
        }

        /// The surface.
        pub fn surface(&self) -> AnalyticSurface {
            self.0.surface
        }

        /// Whether the face's outward normal is against the surface's.
        pub fn reversed(&self) -> bool {
            self.0.reversed
        }

        /// The surface's point at `uv`.
        pub fn eval(&self, uv: Vector2) -> Point3 {
            self.0.surface.eval(uv)
        }

        /// The surface's point and first derivatives at `uv`.
        pub fn d1(&self, uv: Vector2) -> (Point3, Vector3, Vector3) {
            self.0.surface.d1(uv)
        }

        /// The parameters of the surface point nearest `p`.
        pub fn project(&self, p: Point3) -> Vector2 {
            self.0.surface.project(p)
        }

        /// The number of loops.
        pub fn loop_count(&self) -> usize {
            self.0.loops.len()
        }

        /// The number of trims of loop `l`.
        pub fn trim_count(&self, l: usize) -> usize {
            self.0.loops.get(l).map_or(0, Vec::len)
        }

        /// What trim `k` of loop `l` is: "edge", "seam", "join", "pole" or
        /// "apex".
        pub fn trim_kind(&self, l: usize, k: usize) -> &'static str {
            match self.0.loops.get(l).and_then(|lp| lp.get(k)).map(|t| t.kind) {
                Some(TrimKind::Edge) => "edge",
                Some(TrimKind::Seam) => "seam",
                Some(TrimKind::Join) => "join",
                Some(TrimKind::Pole { boundary: false }) => "pole",
                Some(TrimKind::Pole { boundary: true }) => "apex",
                None => "none",
            }
        }

        /// Trim `k` of loop `l`'s start and end images.
        pub fn trim_ends(&self, l: usize, k: usize) -> Option<(Vector2, Vector2)> {
            let t = self.0.loops.get(l)?.get(k)?;
            Some((t.uv0, t.uv1))
        }

        /// Trim `k` of loop `l` at the fraction `f` of its way: its point in
        /// space, its image, and the image's rate per unit `f`.
        pub fn trim_at(&self, l: usize, k: usize, f: f64) -> Option<(Point3, Vector2, Vector2)> {
            let t = self.0.loops.get(l)?.get(k)?;
            let s = &self.0.surface;
            let at = t.param(f);
            let uv = t.uv_along(s, at)?;
            let rate = t.uv_rate_at(s, at, uv) * (t.t1 - t.t0);
            Some((t.point(at), uv, rate))
        }

        /// The model's edge trim `k` of loop `l` runs along (`usize::MAX` for
        /// a seam or pole the domain adds).
        pub fn trim_piece(&self, l: usize, k: usize) -> Option<usize> {
            Some(self.0.loops.get(l)?.get(k)?.piece)
        }

        /// The parameter-plane direction trim `k` of loop `l` leaves its start
        /// in.
        pub fn trim_start_tangent(&self, l: usize, k: usize) -> Option<Vector2> {
            Some(self.0.loops.get(l)?.get(k)?.start_tangent(&self.0.surface))
        }

        /// The face's outward normal at `uv`.
        pub fn outward(&self, uv: Vector2) -> Vector3 {
            self.0.outward(uv)
        }

        /// The winding number of the loops about `uv`: +1 inside the face,
        /// whose loops keep it on their left.
        pub fn winding(&self, uv: Vector2) -> i64 {
            self.0.winding(uv)
        }

        /// A point well inside the face.
        pub fn interior_point(&self) -> Option<Vector2> {
            self.0.interior_point()
        }

        /// The parameter window the loops' images span.
        pub fn window(&self) -> (Vector2, Vector2) {
            (self.0.lo, self.0.hi)
        }
    }
}

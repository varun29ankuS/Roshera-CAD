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
//!   exists and along a swept family where one sweeps; every other pair is a
//!   typed refusal.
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
//!
//! The methods are ported from springrep (MIT OR Apache-2.0, Copyright (c)
//! 2026 Springcraft, Inc.); each ported file names its source, and
//! `geometry-engine/NOTICE` carries the licence.
//
// gate: allow-ungated because phase P2 builds this module alongside the old
// boolean on purpose; phase P3 wires it into the pipeline and its first
// production call site lands with that switch (spec, "Phases").

pub mod cci;
pub mod csi;
pub mod curve;
pub(crate) mod domain;
pub(crate) mod edge_curve;
pub mod error;
pub(crate) mod face_domain;
pub(crate) mod jet;
pub(crate) mod numeric;
pub(crate) mod param;
pub(crate) mod pcurve;
pub mod pool;
pub(crate) mod spline;
pub mod split;
pub mod ssi;
pub mod surface;
pub mod swept;
pub mod tol;

pub use cci::{curve_curve, CurveCurveHit, CurveCurveMeet, CurveOverlap};
pub use csi::{curve_surface, CsiHit, CurveSurfaceMeet, HitKind};
pub use curve::IntersectionCurve;
pub use domain::{OnBoundary, Where};
pub use error::{CsiError, DomainError, GeneralSsiError};
pub use pool::VertexPool;
pub use ssi::{
    intersect, intersect_surfaces, BranchCurve, IntersectionBranch, SurfaceIntersection,
};
pub use surface::{AnalyticSurface, Frame};
pub use swept::SweptBranch;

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
        super::face_domain::face_domain(model, face).map(FaceDomain)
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

        /// What trim `k` of loop `l` is: "edge", "seam", "pole" or "apex".
        pub fn trim_kind(&self, l: usize, k: usize) -> &'static str {
            match self.0.loops.get(l).and_then(|lp| lp.get(k)).map(|t| t.kind) {
                Some(TrimKind::Edge) => "edge",
                Some(TrimKind::Seam) => "seam",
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

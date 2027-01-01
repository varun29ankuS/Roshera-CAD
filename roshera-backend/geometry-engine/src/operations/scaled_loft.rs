//! An outline joined by straight lines to its own copy of another size, some
//! way up: what a loft between the two is, made exactly.
//!
//! Every wall is one line sliding along two edges of one shape, so it is what
//! those edges say: a flat wall over a straight edge, a cone over an arc or a
//! circle about the point the copy is drawn about, and else the ruled surface
//! between the two edges' own curves. Nothing is sampled and nothing fitted.
//! The section at every height is the outline at the size it has there, so
//! walls that did not cross at the foot cross nowhere, and the volume is the
//! outline's area by `h·(1 + s + s²)/3`, which the result is held to.

use super::extrude::{
    build_analytic_loop, create_face_from_profile_with_plane, create_risen, lift_plane_point,
    ProfileLoop, ProfileRegion, Rise,
};
use super::profile_check::{check_against_profile, predict_extrude, refusal};
use super::{lifecycle, CommonOptions, OperationError, OperationResult};
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::r#loop::{Loop, LoopType};
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::sketch2d::sketch_topology::ProfileEdge;
use serde::{Deserialize, Serialize};
use std::f64::consts::{PI, TAU};

/// A closed outline with its holes, drawn in the plane of two axes square to
/// each other.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outline {
    pub origin: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub outer: Vec<ProfileEdge>,
    #[serde(default)]
    pub holes: Vec<Vec<ProfileEdge>>,
}

/// The frame an [`Outline`] is drawn in, its axes made of length one.
#[derive(Debug, Clone, Copy)]
pub(super) struct Drawn {
    pub origin: Point3,
    pub x: Vector3,
    pub y: Vector3,
}

impl Outline {
    /// Its frame; refused where the axes are not square to each other.
    pub(super) fn frame(&self) -> OperationResult<Drawn> {
        let v = |[x, y, z]: [f64; 3]| Vector3::new(x, y, z);
        let (x, y) = (v(self.x_axis).normalize()?, v(self.y_axis).normalize()?);
        let origin = Point3::from(v(self.origin));
        if x.dot(&y).abs() > 1e-9 || !origin.is_finite() {
            return Err(OperationError::InvalidGeometry(
                "an outline is drawn from a finite origin along two axes square to each other"
                    .to_string(),
            ));
        }
        Ok(Drawn { origin, x, y })
    }

    /// Every loop, the outer one first.
    pub(super) fn loops(&self) -> impl Iterator<Item = &Vec<ProfileEdge>> {
        std::iter::once(&self.outer).chain(&self.holes)
    }

    pub(super) fn region(&self) -> ProfileRegion {
        ProfileRegion {
            outer: ProfileLoop::Edges(self.outer.clone()),
            holes: self.holes.iter().cloned().map(ProfileLoop::Edges).collect(),
        }
    }
}

/// What [`scaled_loft`] makes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScaledLoft {
    pub outline: Outline,
    /// How far up the copy stands, along `x_axis × y_axis`, in mm.
    pub height: f64,
    /// The copy's size, 1 the outline's own.
    pub scale: f64,
    /// The point of the outline's plane the copy is drawn about, along its
    /// axes: the copy's stands straight over it.
    #[serde(default)]
    pub about: [f64; 2],
}

fn refused(needs: String) -> OperationError {
    OperationError::InvalidGeometry(format!("a scaled loft needs {needs}"))
}

/// `edges` with every circle that is not drawn about `about` in two halves: a
/// wall between two circles that are not over each other is no cone, and one
/// face of it all the way round would have no seam to be read from.
fn halved(edges: &[ProfileEdge], about: [f64; 2]) -> Vec<ProfileEdge> {
    let mut out = Vec::with_capacity(edges.len());
    for e in edges {
        match e {
            ProfileEdge::Circle { center, radius } if !over(*center, about) => {
                for start_angle in [0.0, PI] {
                    out.push(ProfileEdge::Arc {
                        center: *center,
                        radius: *radius,
                        start_angle,
                        end_angle: (start_angle + PI) % TAU,
                        ccw: true,
                    });
                }
            }
            _ => out.push(e.clone()),
        }
    }
    out
}

fn over(a: [f64; 2], b: [f64; 2]) -> bool {
    let [dx, dy] = [a[0] - b[0], a[1] - b[1]];
    dx.hypot(dy) <= 1e-12 * (1.0 + a[0].abs().max(a[1].abs()))
}

/// Makes `loft`, exactly. Refused, saying what is wrong, where the height or a
/// size is not above the tolerance, or the outline is none.
pub fn scaled_loft(
    model: &mut BRepModel,
    loft: &ScaledLoft,
    common: &CommonOptions,
) -> OperationResult<SolidId> {
    let tol = Tolerance::default();
    let least = tol.distance();
    let ScaledLoft {
        outline,
        height,
        scale,
        about,
    } = loft;
    if !(height.is_finite() && *height > least) {
        return Err(refused(format!(
            "a height above {least} mm ({height} given)"
        )));
    }
    if !(scale.is_finite() && *scale > 0.0) || about.iter().any(|x| !x.is_finite()) {
        return Err(refused(format!(
            "a far end of some size: a scale above 0, about a finite point ({scale} given). A \
             loft to a point is a cone or a pyramid"
        )));
    }
    let Drawn { origin, x, y } = outline.frame()?;
    let up = x.cross(&y);
    let mut predicted = predict_extrude(&[outline.region()], *height, up, x, y)
        .map_err(|why| refused(format!("an outline ({why})")))?;
    let mean = (1.0 + scale + scale * scale) / 3.0;
    predicted.volume = predicted.volume.map(|v| v * mean);

    let rise = Rise {
        shift: up * *height,
        scale: Some((lift_plane_point(origin, x, y, *about), *scale)),
    };
    let operands = Some(std::collections::HashSet::new());
    lifecycle::with_rollback_scoped(model, operands, move |model| {
        let looped = |model: &mut BRepModel, edges: &Vec<ProfileEdge>| {
            let edges = halved(edges, *about);
            build_analytic_loop(model, origin, x, y, up, up, &edges, least)
        };
        let outer = looped(model, &outline.outer)?;
        let base = create_face_from_profile_with_plane(model, outer, origin, up)?;
        for hole in &outline.holes {
            let edges = looped(model, hole)?;
            let mut inner = Loop::new(0, LoopType::Inner);
            for e in edges {
                inner.add_edge(e, true);
            }
            let inner = model.loops.add(inner);
            let face = model
                .faces
                .get_mut(base)
                .ok_or_else(|| OperationError::InternalError("the base face is gone".into()))?;
            face.add_inner_loop(inner);
        }
        let face = model
            .faces
            .get(base)
            .cloned()
            .ok_or_else(|| OperationError::InternalError("the base face is gone".into()))?;
        let solid = create_risen(model, &face, base, up, &rise, true)?;
        // The far end may have come out smaller than anything is told apart by.
        if common.validate_result {
            super::validate_made(model, solid, "scaled loft")?;
        }
        let check = check_against_profile(model, solid, "scaled loft", predicted);
        if !check.passed() {
            return Err(refusal(check));
        }
        model.set_solid_provenance(
            solid,
            crate::primitives::provenance::OperationKind::Loft,
            Vec::new(),
        );
        // It is made of nothing in the model: this is all a replay needs.
        let parameters = serde_json::to_value(loft)
            .map_err(|e| OperationError::InternalError(format!("the record: {e}")))?;
        model.record_operation(
            super::recorder::RecordedOperation::new("scaled_loft")
                .with_parameters(parameters)
                .with_output_solids([solid as u64]),
        );
        Ok(solid)
    })
}

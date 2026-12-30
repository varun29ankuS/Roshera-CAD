//! Surfaces as the native file holds them: every number of the kernel's own
//! surface, none worked out again on the way back in. The kinds a file has
//! always had keep their names and fields; the blends and the ruled surface,
//! which it had only as a grid of samples, have rows of their own.

use super::curve_rows::{finite, frame, ordered, positive, vec3, xyz, CurveRow};
use super::{refused, same, Num3};
use geometry_engine::math::nurbs::NurbsSurface;
use geometry_engine::primitives::blending_surfaces::{
    BlendingQuality, CubicG2Blend, CurvatureConstraint, G2BlendingSurface, QuarticG2Blend,
};
use geometry_engine::primitives::fillet_surfaces::{
    CylindricalFillet, SphericalFillet, ToroidalFillet, VariableRadiusFillet,
};
use geometry_engine::primitives::helicoid::{Helicoid, HelicoidForm};
use geometry_engine::primitives::surface::{
    Cone, ContinuityAnalysis, Cylinder, GeneralNurbsSurface, Plane, RuledSurface, Sphere, Surface,
    SurfaceOfRevolution, Torus,
};
use serde::{Deserialize, Serialize};
use shared_types::ExportError;

/// How many surfaces may stand inside one another (a blend holds the two it
/// joins): more than the kernel ever makes, few enough to read safely.
const DEEPEST: usize = 8;

/// A surface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum SurfaceRow {
    Plane {
        origin: Num3,
        normal: Num3,
        u_dir: Num3,
        v_dir: Num3,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bounds: Option<[f64; 4]>,
    },
    Cylinder {
        origin: Num3,
        axis: Num3,
        radius: f64,
        ref_dir: Num3,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height_limits: Option<[f64; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        angle_limits: Option<[f64; 2]>,
    },
    Sphere {
        center: Num3,
        radius: f64,
        axis: Num3,
        ref_dir: Num3,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        param_limits: Option<[f64; 4]>,
    },
    Cone {
        apex: Num3,
        axis: Num3,
        half_angle: f64,
        ref_dir: Num3,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height_limits: Option<[f64; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        angle_limits: Option<[f64; 2]>,
    },
    Torus {
        center: Num3,
        axis: Num3,
        major_radius: f64,
        minor_radius: f64,
        ref_dir: Num3,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        param_limits: Option<[f64; 4]>,
    },
    /// A spline surface whose weights are all exactly 1.
    BSpline {
        control_points: Vec<Vec<Num3>>,
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        degree_u: u32,
        degree_v: u32,
    },
    /// A rational spline surface.
    Nurbs {
        control_points: Vec<Vec<Num3>>,
        weights: Vec<Vec<f64>>,
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        degree_u: u32,
        degree_v: u32,
    },
    SurfaceOfRevolution {
        axis_origin: Num3,
        axis_direction: Num3,
        profile: CurveRow,
        angle: f64,
    },
    Ruled {
        curve1: CurveRow,
        curve2: CurveRow,
    },
    /// A thread's flank: the point at the angle `u` from `x_axis` and the
    /// distance `v` from the axis is `slope·v + rise·u` along it.
    Helicoid {
        origin: Num3,
        axis: Num3,
        x_axis: Num3,
        slope: f64,
        rise: f64,
        u: [f64; 2],
        v: [f64; 2],
    },
    /// The kernel's `CylindricalFillet`.
    RollingFillet {
        spine: CurveRow,
        radius: f64,
        contact1: CurveRow,
        contact2: CurveRow,
        axis_field: Vec<Num3>,
        frame_x_field: Vec<Num3>,
        frame_y_field: Vec<Num3>,
        angle_span: Vec<[f64; 2]>,
    },
    /// The kernel's `ToroidalFillet`.
    RimFillet {
        major_radius: f64,
        minor_radius: f64,
        center_curve: CurveRow,
        angle_bounds: [f64; 2],
        contact1: CurveRow,
        contact2: CurveRow,
    },
    /// The kernel's `SphericalFillet`.
    CornerFillet {
        center: Num3,
        radius: f64,
        u_bounds: [f64; 2],
        v_bounds: [f64; 2],
        edges: Vec<CurveRow>,
    },
    /// The kernel's `VariableRadiusFillet`; `surface` is a spline surface.
    VaryingFillet {
        surface: Box<SurfaceRow>,
        spine: CurveRow,
        radius_samples: Vec<f64>,
        contact1: CurveRow,
        contact2: CurveRow,
    },
    /// The kernel's `G2BlendingSurface`; `surface` is its own spline surface,
    /// `between` the two it joins.
    SmoothBlend {
        surface: Box<SurfaceRow>,
        between: Box<[SurfaceRow; 2]>,
        boundary1: CurveRow,
        boundary2: CurveRow,
        joins: JoinRow,
    },
    /// The kernel's `CubicG2Blend`.
    CubicBlend(Box<CubicRow>),
    /// The kernel's `QuarticG2Blend`.
    QuarticBlend(Box<QuarticBlendRow>),
}

/// How well a blend was found to join its two surfaces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinRow {
    pub g0: bool,
    pub g1: bool,
    pub g2: bool,
    pub max_angle: f64,
    pub max_curvature_diff: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CubicRow {
    pub control_points: [[Num3; 4]; 4],
    pub weights: [[f64; 4]; 4],
    pub param_bounds: [f64; 4],
    pub boundary1_params: [f64; 2],
    pub boundary2_params: [f64; 2],
    pub quality: QualityRow,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuarticBlendRow {
    pub control_points: [[Num3; 5]; 5],
    pub weights: [[f64; 5]; 5],
    pub param_bounds: [f64; 4],
    pub twist_factors: [[f64; 5]; 5],
    pub curvature: Vec<CurvatureRow>,
    pub quality: QualityRow,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualityRow {
    pub g0_error: f64,
    pub g1_error: f64,
    pub g2_error: f64,
    pub quality_score: f64,
    pub optimization_iterations: u64,
    pub converged: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurvatureRow {
    pub parameter: f64,
    pub target_k1: f64,
    pub target_k2: f64,
    pub direction1: Num3,
    pub direction2: Num3,
    pub weight: f64,
}

impl QualityRow {
    fn of(q: &BlendingQuality) -> Self {
        Self {
            g0_error: q.g0_error,
            g1_error: q.g1_error,
            g2_error: q.g2_error,
            quality_score: q.quality_score,
            optimization_iterations: q.optimization_iterations as u64,
            converged: q.converged,
        }
    }

    fn to_kernel(&self) -> Result<BlendingQuality, ExportError> {
        Ok(BlendingQuality {
            g0_error: self.g0_error,
            g1_error: self.g1_error,
            g2_error: self.g2_error,
            quality_score: self.quality_score,
            optimization_iterations: usize::try_from(self.optimization_iterations)
                .map_err(|_| refused("a blend's count of steps is too large".to_string()))?,
            converged: self.converged,
        })
    }
}

fn spline_row(
    control_points: Vec<Vec<Num3>>,
    weights: &[Vec<f64>],
    [knots_u, knots_v]: [&[f64]; 2],
    [degree_u, degree_v]: [usize; 2],
) -> Result<SurfaceRow, ExportError> {
    let degree =
        |d: usize| u32::try_from(d).map_err(|_| refused(format!("a spline surface of degree {d}")));
    let (degree_u, degree_v) = (degree(degree_u)?, degree(degree_v)?);
    let (knots_u, knots_v) = (knots_u.to_vec(), knots_v.to_vec());
    // Exactly 1: a weight a hair off it is another surface.
    Ok(if weights.iter().flatten().all(|w| same(&[*w], &[1.0])) {
        SurfaceRow::BSpline {
            control_points,
            knots_u,
            knots_v,
            degree_u,
            degree_v,
        }
    } else {
        SurfaceRow::Nurbs {
            control_points,
            weights: weights.to_vec(),
            knots_u,
            knots_v,
            degree_u,
            degree_v,
        }
    })
}

fn nurbs_row(n: &NurbsSurface) -> Result<SurfaceRow, ExportError> {
    spline_row(
        n.control_points
            .iter()
            .map(|row| row.iter().map(|&p| xyz(p)).collect())
            .collect(),
        &n.weights,
        [n.knots_u.values(), n.knots_v.values()],
        [n.degree_u, n.degree_v],
    )
}

impl SurfaceRow {
    /// `surface` as it is written; a kind the file has no row for is refused
    /// by name, never sampled.
    pub fn of(surface: &dyn Surface) -> Result<Self, ExportError> {
        let row = Self::read(surface, 0)?;
        // What is written must open: the reader's own checks, before the file is.
        row.to_kernel()?;
        Ok(row)
    }

    fn read(surface: &dyn Surface, depth: usize) -> Result<Self, ExportError> {
        too_deep(depth)?;
        let any = surface.as_any();
        Ok(if let Some(p) = any.downcast_ref::<Plane>() {
            Self::Plane {
                origin: xyz(p.origin),
                normal: xyz(p.normal),
                u_dir: xyz(p.u_dir),
                v_dir: xyz(p.v_dir),
                bounds: p.bounds,
            }
        } else if let Some(c) = any.downcast_ref::<Cylinder>() {
            Self::Cylinder {
                origin: xyz(c.origin),
                axis: xyz(c.axis),
                radius: c.radius,
                ref_dir: xyz(c.ref_dir),
                height_limits: c.height_limits,
                angle_limits: c.angle_limits,
            }
        } else if let Some(s) = any.downcast_ref::<Sphere>() {
            Self::Sphere {
                center: xyz(s.center),
                radius: s.radius,
                axis: xyz(s.north_dir),
                ref_dir: xyz(s.ref_dir),
                param_limits: s.param_limits,
            }
        } else if let Some(c) = any.downcast_ref::<Cone>() {
            Self::Cone {
                apex: xyz(c.apex),
                axis: xyz(c.axis),
                half_angle: c.half_angle,
                ref_dir: xyz(c.ref_dir),
                height_limits: c.height_limits,
                angle_limits: c.angle_limits,
            }
        } else if let Some(t) = any.downcast_ref::<Torus>() {
            Self::Torus {
                center: xyz(t.center),
                axis: xyz(t.axis),
                major_radius: t.major_radius,
                minor_radius: t.minor_radius,
                ref_dir: xyz(t.ref_dir),
                param_limits: t.param_limits,
            }
        } else if let Some(s) = any.downcast_ref::<GeneralNurbsSurface>() {
            nurbs_row(&s.nurbs)?
        } else if let Some(s) = any.downcast_ref::<SurfaceOfRevolution>() {
            Self::SurfaceOfRevolution {
                axis_origin: xyz(s.axis_origin),
                axis_direction: xyz(s.axis_direction),
                profile: CurveRow::of(&*s.profile_curve)?,
                angle: s.angle,
            }
        } else if let Some(r) = any.downcast_ref::<RuledSurface>() {
            Self::Ruled {
                curve1: CurveRow::of(&*r.curve1)?,
                curve2: CurveRow::of(&*r.curve2)?,
            }
        } else if let Some(h) = any.downcast_ref::<Helicoid>() {
            Self::Helicoid {
                origin: xyz(h.form.origin),
                axis: xyz(h.form.z),
                x_axis: xyz(h.form.x),
                slope: h.form.slope,
                rise: h.form.rise,
                u: h.u.into(),
                v: h.v.into(),
            }
        } else {
            return Self::read_blend(surface, depth);
        })
    }

    fn read_blend(surface: &dyn Surface, depth: usize) -> Result<Self, ExportError> {
        let any = surface.as_any();
        Ok(if let Some(f) = any.downcast_ref::<CylindricalFillet>() {
            let all = |field: &[geometry_engine::math::Vector3]| {
                field.iter().map(|&v| xyz(v)).collect::<Vec<_>>()
            };
            Self::RollingFillet {
                spine: CurveRow::of(&*f.spine)?,
                radius: f.radius,
                contact1: CurveRow::of(&*f.contact1)?,
                contact2: CurveRow::of(&*f.contact2)?,
                axis_field: all(&f.axis_field),
                frame_x_field: all(&f.frame_x_field),
                frame_y_field: all(&f.frame_y_field),
                angle_span: f.angle_span.iter().map(|&(a, b)| [a, b]).collect(),
            }
        } else if let Some(f) = any.downcast_ref::<ToroidalFillet>() {
            Self::RimFillet {
                major_radius: f.major_radius,
                minor_radius: f.minor_radius,
                center_curve: CurveRow::of(&*f.center_curve)?,
                angle_bounds: f.angle_bounds.into(),
                contact1: CurveRow::of(&*f.contact1)?,
                contact2: CurveRow::of(&*f.contact2)?,
            }
        } else if let Some(f) = any.downcast_ref::<SphericalFillet>() {
            Self::CornerFillet {
                center: xyz(f.center),
                radius: f.radius,
                u_bounds: f.u_bounds.into(),
                v_bounds: f.v_bounds.into(),
                edges: f
                    .edges
                    .iter()
                    .map(|e| CurveRow::of(&**e))
                    .collect::<Result<_, _>>()?,
            }
        } else if let Some(f) = any.downcast_ref::<VariableRadiusFillet>() {
            Self::VaryingFillet {
                surface: Box::new(nurbs_row(&f.nurbs)?),
                spine: CurveRow::of(&*f.spine)?,
                radius_samples: f.radius_samples.clone(),
                contact1: CurveRow::of(&*f.contact1)?,
                contact2: CurveRow::of(&*f.contact2)?,
            }
        } else if let Some(b) = any.downcast_ref::<G2BlendingSurface>() {
            Self::SmoothBlend {
                surface: Box::new(spline_row(
                    b.control_points
                        .iter()
                        .map(|row| row.iter().map(|&p| xyz(p)).collect())
                        .collect(),
                    &b.weights,
                    [&b.knots_u, &b.knots_v],
                    [b.degree_u, b.degree_v],
                )?),
                between: Box::new([
                    Self::read(&*b.surface1, depth + 1)?,
                    Self::read(&*b.surface2, depth + 1)?,
                ]),
                boundary1: CurveRow::of(&*b.boundary1)?,
                boundary2: CurveRow::of(&*b.boundary2)?,
                joins: JoinRow {
                    g0: b.continuity_info.g0,
                    g1: b.continuity_info.g1,
                    g2: b.continuity_info.g2,
                    max_angle: b.continuity_info.max_angle,
                    max_curvature_diff: b.continuity_info.max_curvature_diff,
                },
            }
        } else if let Some(b) = any.downcast_ref::<CubicG2Blend>() {
            Self::CubicBlend(Box::new(CubicRow {
                control_points: b.control_points.map(|row| row.map(xyz)),
                weights: b.weights,
                param_bounds: b.param_bounds,
                boundary1_params: b.boundary1_params,
                boundary2_params: b.boundary2_params,
                quality: QualityRow::of(&b.quality_metrics),
            }))
        } else if let Some(b) = any.downcast_ref::<QuarticG2Blend>() {
            Self::QuarticBlend(Box::new(QuarticBlendRow {
                control_points: b.control_points.map(|row| row.map(xyz)),
                weights: b.weights,
                param_bounds: b.param_bounds,
                twist_factors: b.twist_factors,
                curvature: b
                    .curvature_constraints
                    .iter()
                    .map(|c| CurvatureRow {
                        parameter: c.parameter,
                        target_k1: c.target_k1,
                        target_k2: c.target_k2,
                        direction1: xyz(c.direction1),
                        direction2: xyz(c.direction2),
                        weight: c.weight,
                    })
                    .collect(),
                quality: QualityRow::of(&b.quality_metrics),
            }))
        } else {
            return Err(refused(format!(
                "a surface of kind {} has no exact form in the native file",
                super::kind_of(surface)
            )));
        })
    }

    /// The kernel's surface, number for number; numbers that make no surface
    /// are refused.
    pub fn to_kernel(&self) -> Result<Box<dyn Surface>, ExportError> {
        self.build(0)
    }

    fn build(&self, depth: usize) -> Result<Box<dyn Surface>, ExportError> {
        too_deep(depth)?;
        Ok(match self {
            Self::Plane {
                origin,
                normal,
                u_dir,
                v_dir,
                bounds,
            } => {
                let what = "a plane";
                finite(what, origin)?;
                window(what, bounds)?;
                frame(what, &[normal, u_dir, v_dir])?;
                Box::new(Plane {
                    origin: vec3(*origin),
                    normal: vec3(*normal),
                    u_dir: vec3(*u_dir),
                    v_dir: vec3(*v_dir),
                    bounds: *bounds,
                })
            }
            Self::Cylinder {
                origin,
                axis,
                radius,
                ref_dir,
                height_limits,
                angle_limits,
            } => {
                let what = "a cylinder";
                finite(what, origin)?;
                stretches(what, [height_limits, angle_limits])?;
                frame(what, &[axis, ref_dir])?;
                positive(what, *radius)?;
                Box::new(Cylinder {
                    origin: vec3(*origin),
                    axis: vec3(*axis),
                    radius: *radius,
                    ref_dir: vec3(*ref_dir),
                    height_limits: *height_limits,
                    angle_limits: *angle_limits,
                })
            }
            Self::Helicoid {
                origin,
                axis,
                x_axis,
                slope,
                rise,
                u,
                v,
            } => {
                let bad = |e: geometry_engine::math::MathError| refused(e.to_string());
                let form =
                    HelicoidForm::new(vec3(*origin), (vec3(*x_axis), vec3(*axis)), *slope, *rise)
                        .map_err(bad)?;
                Box::new(Helicoid::new(form, (u[0], u[1]), (v[0], v[1])).map_err(bad)?)
            }
            Self::Sphere {
                center,
                radius,
                axis,
                ref_dir,
                param_limits,
            } => {
                let what = "a sphere";
                finite(what, center)?;
                window(what, param_limits)?;
                frame(what, &[axis, ref_dir])?;
                positive(what, *radius)?;
                Box::new(Sphere {
                    center: vec3(*center),
                    radius: *radius,
                    ref_dir: vec3(*ref_dir),
                    north_dir: vec3(*axis),
                    param_limits: *param_limits,
                })
            }
            Self::Cone {
                apex,
                axis,
                half_angle,
                ref_dir,
                height_limits,
                angle_limits,
            } => {
                let what = "a cone";
                finite(what, apex.iter().chain([half_angle]))?;
                stretches(what, [height_limits, angle_limits])?;
                frame(what, &[axis, ref_dir])?;
                Box::new(Cone {
                    apex: vec3(*apex),
                    axis: vec3(*axis),
                    half_angle: *half_angle,
                    ref_dir: vec3(*ref_dir),
                    height_limits: *height_limits,
                    angle_limits: *angle_limits,
                })
            }
            Self::Torus {
                center,
                axis,
                major_radius,
                minor_radius,
                ref_dir,
                param_limits,
            } => {
                let what = "a torus";
                finite(what, center)?;
                window(what, param_limits)?;
                frame(what, &[axis, ref_dir])?;
                positive(what, *major_radius)?;
                positive(what, *minor_radius)?;
                Box::new(Torus {
                    center: vec3(*center),
                    axis: vec3(*axis),
                    major_radius: *major_radius,
                    minor_radius: *minor_radius,
                    ref_dir: vec3(*ref_dir),
                    param_limits: *param_limits,
                })
            }
            Self::BSpline { .. } | Self::Nurbs { .. } => Box::new(GeneralNurbsSurface {
                nurbs: self.spline()?,
            }),
            Self::SurfaceOfRevolution {
                axis_origin,
                axis_direction,
                profile,
                angle,
            } => {
                let what = "a surface of revolution";
                finite(what, axis_origin.iter().chain([angle]))?;
                frame(what, &[axis_direction])?;
                Box::new(SurfaceOfRevolution {
                    axis_origin: vec3(*axis_origin),
                    axis_direction: vec3(*axis_direction),
                    profile_curve: profile.to_kernel()?,
                    angle: *angle,
                })
            }
            Self::Ruled { curve1, curve2 } => Box::new(RuledSurface {
                curve1: curve1.to_kernel()?,
                curve2: curve2.to_kernel()?,
            }),
            _ => return self.build_blend(depth),
        })
    }

    fn build_blend(&self, depth: usize) -> Result<Box<dyn Surface>, ExportError> {
        let what = "a blend";
        Ok(match self {
            Self::RollingFillet {
                spine,
                radius,
                contact1,
                contact2,
                axis_field,
                frame_x_field,
                frame_y_field,
                angle_span,
            } => {
                positive(what, *radius)?;
                finite(what, angle_span.iter().flatten())?;
                let stations = axis_field.len();
                if stations == 0
                    || [frame_x_field.len(), frame_y_field.len(), angle_span.len()] != [stations; 3]
                {
                    return Err(refused(format!(
                        "a fillet's frames do not stand at the same {stations} stations"
                    )));
                }
                let all = |field: &[Num3]| {
                    finite(what, field.iter().flatten())?;
                    Ok::<_, ExportError>(field.iter().map(|&v| vec3(v)).collect::<Vec<_>>())
                };
                Box::new(CylindricalFillet {
                    spine: spine.to_kernel()?,
                    radius: *radius,
                    contact1: contact1.to_kernel()?,
                    contact2: contact2.to_kernel()?,
                    axis_field: all(axis_field)?,
                    frame_x_field: all(frame_x_field)?,
                    frame_y_field: all(frame_y_field)?,
                    angle_span: angle_span.iter().map(|&[a, b]| (a, b)).collect(),
                })
            }
            Self::RimFillet {
                major_radius,
                minor_radius,
                center_curve,
                angle_bounds,
                contact1,
                contact2,
            } => {
                positive(what, *minor_radius)?;
                finite(what, [major_radius])?;
                ordered(what, *angle_bounds)?;
                Box::new(ToroidalFillet {
                    major_radius: *major_radius,
                    minor_radius: *minor_radius,
                    center_curve: center_curve.to_kernel()?,
                    angle_bounds: (*angle_bounds).into(),
                    contact1: contact1.to_kernel()?,
                    contact2: contact2.to_kernel()?,
                })
            }
            Self::CornerFillet {
                center,
                radius,
                u_bounds,
                v_bounds,
                edges,
            } => {
                positive(what, *radius)?;
                finite(what, center)?;
                ordered(what, *u_bounds)?;
                ordered(what, *v_bounds)?;
                Box::new(SphericalFillet {
                    center: vec3(*center),
                    radius: *radius,
                    u_bounds: (*u_bounds).into(),
                    v_bounds: (*v_bounds).into(),
                    edges: edges
                        .iter()
                        .map(CurveRow::to_kernel)
                        .collect::<Result<_, _>>()?,
                })
            }
            Self::VaryingFillet {
                surface,
                spine,
                radius_samples,
                contact1,
                contact2,
            } => {
                finite(what, radius_samples)?;
                Box::new(VariableRadiusFillet {
                    nurbs: surface.spline()?,
                    spine: spine.to_kernel()?,
                    radius_samples: radius_samples.clone(),
                    contact1: contact1.to_kernel()?,
                    contact2: contact2.to_kernel()?,
                })
            }
            Self::SmoothBlend {
                surface,
                between,
                boundary1,
                boundary2,
                joins,
            } => {
                let n = surface.spline()?;
                let [surface1, surface2] = &**between;
                Box::new(G2BlendingSurface {
                    knots_u: n.knots_u.values().to_vec(),
                    knots_v: n.knots_v.values().to_vec(),
                    control_points: n.control_points,
                    weights: n.weights,
                    degree_u: n.degree_u,
                    degree_v: n.degree_v,
                    boundary1: boundary1.to_kernel()?,
                    boundary2: boundary2.to_kernel()?,
                    surface1: surface1.build(depth + 1)?,
                    surface2: surface2.build(depth + 1)?,
                    continuity_info: ContinuityAnalysis {
                        g0: joins.g0,
                        g1: joins.g1,
                        g2: joins.g2,
                        max_angle: joins.max_angle,
                        max_curvature_diff: joins.max_curvature_diff,
                    },
                })
            }
            Self::CubicBlend(b) => {
                finite(what, b.control_points.iter().flatten().flatten())?;
                finite(what, b.weights.iter().flatten())?;
                window(what, &Some(b.param_bounds))?;
                Box::new(CubicG2Blend {
                    control_points: b.control_points.map(|row| row.map(vec3)),
                    weights: b.weights,
                    param_bounds: b.param_bounds,
                    boundary1_params: b.boundary1_params,
                    boundary2_params: b.boundary2_params,
                    quality_metrics: b.quality.to_kernel()?,
                })
            }
            Self::QuarticBlend(b) => {
                finite(what, b.control_points.iter().flatten().flatten())?;
                finite(what, b.weights.iter().flatten())?;
                window(what, &Some(b.param_bounds))?;
                Box::new(QuarticG2Blend {
                    control_points: b.control_points.map(|row| row.map(vec3)),
                    weights: b.weights,
                    param_bounds: b.param_bounds,
                    twist_factors: b.twist_factors,
                    curvature_constraints: b
                        .curvature
                        .iter()
                        .map(|c| CurvatureConstraint {
                            parameter: c.parameter,
                            target_k1: c.target_k1,
                            target_k2: c.target_k2,
                            direction1: vec3(c.direction1),
                            direction2: vec3(c.direction2),
                            weight: c.weight,
                        })
                        .collect(),
                    quality_metrics: b.quality.to_kernel()?,
                })
            }
            _ => {
                return Err(refused(
                    "a surface that is no blend was read as one".to_string(),
                ))
            }
        })
    }

    /// The spline surface a `BSpline` or `Nurbs` row is.
    fn spline(&self) -> Result<NurbsSurface, ExportError> {
        let what = "a spline surface";
        let (points, weights, knots_u, knots_v, degree_u, degree_v) = match self {
            Self::BSpline {
                control_points,
                knots_u,
                knots_v,
                degree_u,
                degree_v,
            } => (control_points, None, knots_u, knots_v, degree_u, degree_v),
            Self::Nurbs {
                control_points,
                weights,
                knots_u,
                knots_v,
                degree_u,
                degree_v,
            } => (
                control_points,
                Some(weights),
                knots_u,
                knots_v,
                degree_u,
                degree_v,
            ),
            _ => return Err(refused(format!("{what} is a surface of another kind"))),
        };
        finite(what, points.iter().flatten().flatten())?;
        finite(what, knots_u.iter().chain(knots_v))?;
        let weights = match weights {
            Some(w) => {
                finite(what, w.iter().flatten())?;
                w.clone()
            }
            None => points.iter().map(|row| vec![1.0; row.len()]).collect(),
        };
        NurbsSurface::new(
            points
                .iter()
                .map(|row| row.iter().map(|&p| vec3(p)).collect())
                .collect(),
            weights,
            knots_u.clone(),
            knots_v.clone(),
            *degree_u as usize,
            *degree_v as usize,
        )
        .map_err(|e| refused(format!("{what}: {e}")))
    }
}

fn too_deep(depth: usize) -> Result<(), ExportError> {
    if depth <= DEEPEST {
        return Ok(());
    }
    Err(refused(format!(
        "a blend of blends more than {DEEPEST} deep"
    )))
}

/// The limits a surface may have, each from its first number to its last.
fn stretches<'a>(
    what: &str,
    all: impl IntoIterator<Item = &'a Option<[f64; 2]>>,
) -> Result<(), ExportError> {
    all.into_iter()
        .flatten()
        .try_for_each(|&limits| ordered(what, limits))
}

/// The window a surface may have: a stretch of `u`, then one of `v`.
fn window(what: &str, limits: &Option<[f64; 4]>) -> Result<(), ExportError> {
    let Some([u0, u1, v0, v1]) = *limits else {
        return Ok(());
    };
    ordered(what, [u0, u1])?;
    ordered(what, [v0, v1])
}

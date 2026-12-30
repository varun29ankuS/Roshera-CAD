//! A straight-sided profile turned about an axis and raised along it: a screw
//! thread's ridge, or the groove a thread is cut with.
//!
//! The profile is a closed polygon in the half plane through the axis, each
//! corner a distance from the axis and a height. A side along the axis sweeps
//! a cylinder and any other a helicoid, the corners sweep helices, and the two
//! ends are the profile itself, in planes through the axis. Neighbours share
//! their edges and corners, whatever the number of turns: `n` sides give
//! `n + 2` faces, `3n` edges and `2n` vertices.
//!
//! What such a sweep cannot make is refused, with the reason
//! ([`ThreadRefusal`]): it is never replaced by a likeness.

use crate::math::{Point3, Tolerance, Vector3};
use crate::operations::recorder::RecordedOperation;
use crate::operations::{lifecycle, OperationError, OperationResult};
use crate::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use crate::primitives::curve::{Curve, Line, ParameterRange};
use crate::primitives::edge::{Edge, EdgeOrientation};
use crate::primitives::face::{Face, FaceOrientation};
use crate::primitives::helicoid::{Helicoid, HelicoidForm};
use crate::primitives::provenance::OperationKind;
use crate::primitives::r#loop::{Loop, LoopType};
use crate::primitives::shell::{Shell, ShellType};
use crate::primitives::solid::{Solid, SolidId};
use crate::primitives::spiral::Spiral;
use crate::primitives::surface::{Cylinder, Plane, Surface};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::validation::{validate_solid_scoped, ValidationLevel};
use std::f64::consts::TAU;
use std::fmt;

/// Two points this near are one, mm: the boolean's own linear tolerance.
const ONE_POINT: f64 = crate::operations::boolean_general::tol::LINEAR;

/// A side whose ends are this near the same distance from the axis runs along
/// it, mm: the rounding of a drawn profile, far inside [`ONE_POINT`].
const ALONG_AXIS: f64 = 1e-9;

/// The most turns one sweep is made with.
pub const MOST_TURNS: f64 = 1000.0;

/// A sweep to make.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadSpec {
    /// The point of the axis the profile's heights are measured from.
    pub origin: Point3,
    /// The axis.
    pub axis: Vector3,
    /// The way out from the axis the profile is drawn in: square to the axis.
    pub out: Vector3,
    /// The profile's corners in order, either way round, each its distance
    /// from the axis and its height.
    pub profile: Vec<[f64; 2]>,
    /// What each radian raises the profile by: the pitch over a whole turn is
    /// `2π` times it. Positive makes a right-handed thread.
    pub rise: f64,
    /// The angles the profile is swept over, radians; it is at its own height
    /// at 0.
    pub from: f64,
    pub to: f64,
}

/// Why a sweep is not made.
#[derive(Debug, Clone, PartialEq)]
pub enum ThreadRefusal {
    /// A number is not finite, or the frame is no frame.
    Malformed(&'static str),
    /// Fewer than three corners, two corners in one place, or no area.
    NotAProfile(&'static str),
    /// Two sides of the profile meet away from their common corner.
    ProfileCrossesItself { at: [f64; 2] },
    /// The profile reaches the axis, where every turn would meet every other.
    ReachesAxis { nearest: f64 },
    /// A side leans off the axis by less than can be told from none.
    HardlyLeans { by: f64 },
    /// No rise: the sweep is a plain turned part, which revolving makes.
    NoRise,
    /// No angle to sweep over.
    NoTurn,
    /// More turns than [`MOST_TURNS`].
    TooManyTurns { turns: f64 },
    /// The profile is as tall as the rise of a turn or taller somewhere, so
    /// one turn runs into the next.
    TurnsMeet { pitch: f64 },
}

impl fmt::Display for ThreadRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ThreadRefusal::Malformed(what) => write!(f, "helical sweep: {what}"),
            ThreadRefusal::NotAProfile(what) => write!(f, "helical sweep: the profile {what}"),
            ThreadRefusal::ProfileCrossesItself { at } => write!(
                f,
                "helical sweep: the profile meets itself at radius {:.6}, height {:.6}",
                at[0], at[1]
            ),
            ThreadRefusal::ReachesAxis { nearest } => write!(
                f,
                "helical sweep: the profile must stay clear of the axis; its nearest corner is \
                 {nearest:.6} mm from it, on its own side"
            ),
            ThreadRefusal::HardlyLeans { by } => write!(
                f,
                "helical sweep: a side of the profile leans off the axis by {by:.3e} mm, too \
                 little to tell a flank from a cylinder; draw it along the axis or lean it more"
            ),
            ThreadRefusal::NoRise => write!(
                f,
                "helical sweep: the pitch is zero; a plain revolve makes that part"
            ),
            ThreadRefusal::NoTurn => write!(f, "helical sweep: the angle is zero"),
            ThreadRefusal::TooManyTurns { turns } => write!(
                f,
                "helical sweep: {turns:.1} turns; at most {MOST_TURNS} are made at once"
            ),
            ThreadRefusal::TurnsMeet { pitch } => write!(
                f,
                "helical sweep: the pitch {pitch:.6} mm is too small for the profile's height, so \
                 one turn runs into the next"
            ),
        }
    }
}

impl std::error::Error for ThreadRefusal {}

impl From<ThreadRefusal> for OperationError {
    fn from(r: ThreadRefusal) -> Self {
        OperationError::InvalidGeometry(r.to_string())
    }
}

type Corner = [f64; 2];

fn twice_area(p: &[Corner]) -> f64 {
    sides(p)
        .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
        .sum::<f64>()
}

/// The sides of the closed polygon `p`.
fn sides(p: &[Corner]) -> impl Iterator<Item = (Corner, Corner)> + '_ {
    p.iter()
        .copied()
        .zip(p.iter().copied().cycle().skip(1))
        .take(p.len())
}

/// How near the segment `s` and the segment `t` come, and where on `s`.
fn apart(s: (Corner, Corner), t: (Corner, Corner)) -> (f64, Corner) {
    let sub = |a: Corner, b: Corner| [a[0] - b[0], a[1] - b[1]];
    let cross = |a: Corner, b: Corner| a[0] * b[1] - a[1] * b[0];
    let (d, e, w) = (sub(s.1, s.0), sub(t.1, t.0), sub(t.0, s.0));
    let den = cross(d, e);
    if den != 0.0 {
        let (a, b) = (cross(w, e) / den, cross(w, d) / den);
        if (0.0..=1.0).contains(&a) && (0.0..=1.0).contains(&b) {
            return (0.0, [s.0[0] + d[0] * a, s.0[1] + d[1] * a]);
        }
    }
    let onto = |p: Corner, q: (Corner, Corner)| {
        let v = sub(q.1, q.0);
        let len2 = v[0] * v[0] + v[1] * v[1];
        let g = sub(p, q.0);
        let k = if len2 > 0.0 {
            ((g[0] * v[0] + g[1] * v[1]) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let at = [q.0[0] + v[0] * k, q.0[1] + v[1] * k];
        let r = sub(p, at);
        (r[0].hypot(r[1]), at)
    };
    [onto(s.0, t), onto(s.1, t), onto(t.0, s), onto(t.1, s)]
        .into_iter()
        .fold((f64::INFINITY, s.0), |m, k| if k.0 < m.0 { k } else { m })
}

impl ThreadSpec {
    /// The profile counter-clockwise (the way out, then up the axis), and the
    /// angles from the lower to the higher; or why this cannot be swept.
    fn checked(&self) -> Result<(Vec<Corner>, f64, f64), ThreadRefusal> {
        let finite = self.origin.is_finite()
            && self.axis.is_finite()
            && self.out.is_finite()
            && self.profile.iter().flatten().all(|v| v.is_finite())
            && [self.rise, self.from, self.to]
                .iter()
                .all(|v| v.is_finite());
        if !finite {
            return Err(ThreadRefusal::Malformed("a value is not finite"));
        }
        let unit = |v: Vector3| (v.magnitude() - 1.0).abs() < 1e-9;
        if !(unit(self.axis) && unit(self.out) && self.axis.dot(&self.out).abs() < 1e-9) {
            return Err(ThreadRefusal::Malformed(
                "the axis and the way out from it are not unit directions square to each other",
            ));
        }
        if self.rise == 0.0 {
            return Err(ThreadRefusal::NoRise);
        }
        let (u0, u1) = (self.from.min(self.to), self.from.max(self.to));
        let mut p = self.profile.clone();
        if p.len() < 3 {
            return Err(ThreadRefusal::NotAProfile("has fewer than three corners"));
        }
        let nearest = p.iter().map(|c| c[0]).fold(f64::INFINITY, f64::min);
        if nearest <= ONE_POINT {
            return Err(ThreadRefusal::ReachesAxis { nearest });
        }
        let widest = p.iter().map(|c| c[0]).fold(0.0, f64::max);
        if !((u1 - u0) * widest > ONE_POINT) {
            return Err(ThreadRefusal::NoTurn);
        }
        let turns = (u1 - u0) / TAU;
        if turns > MOST_TURNS {
            return Err(ThreadRefusal::TooManyTurns { turns });
        }
        if sides(&p).any(|(a, b)| (a[0] - b[0]).hypot(a[1] - b[1]) <= ONE_POINT) {
            return Err(ThreadRefusal::NotAProfile("has two corners in one place"));
        }
        for (a, b) in sides(&p) {
            let by = (a[0] - b[0]).abs();
            if by > ALONG_AXIS && by <= ONE_POINT {
                return Err(ThreadRefusal::HardlyLeans { by });
            }
        }
        let all: Vec<_> = sides(&p).collect();
        let n = all.len();
        for (i, &s) in all.iter().enumerate() {
            for (j, &t) in all.iter().enumerate().skip(i + 1) {
                let (gap, at) = if j == i + 1 || (i == 0 && j == n - 1) {
                    // Neighbours share a corner: they may meet nowhere else, so
                    // the far end of each stays off the other.
                    let (far_s, far_t) = if j == i + 1 { (s.0, t.1) } else { (s.1, t.0) };
                    let (a, b) = (apart((far_s, far_s), t), apart((far_t, far_t), s));
                    if a.0 < b.0 {
                        a
                    } else {
                        b
                    }
                } else {
                    apart(s, t)
                };
                if gap <= ONE_POINT {
                    return Err(ThreadRefusal::ProfileCrossesItself { at });
                }
            }
        }
        let area = twice_area(&p);
        if area.abs() <= ONE_POINT * widest {
            return Err(ThreadRefusal::NotAProfile("encloses nothing"));
        }
        if area < 0.0 {
            p.reverse();
        }
        // A turn on, the profile stands a pitch higher. Where the sweep gets
        // that far, the two must be clear of each other, and so for every
        // further turn up to the profile's own height.
        let pitch = (self.rise * TAU).abs();
        let (low, high) = p
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), c| {
                (l.min(c[1]), h.max(c[1]))
            });
        let mut k = 1.0;
        while k * TAU <= (u1 - u0) + ONE_POINT / widest && k * pitch <= (high - low) + ONE_POINT {
            let up = k * pitch;
            let meets = sides(&p).any(|(a, b)| {
                let raised = ([a[0], a[1] + up], [b[0], b[1] + up]);
                sides(&p).any(|s| apart(s, raised).0 <= ONE_POINT)
            });
            if meets {
                return Err(ThreadRefusal::TurnsMeet { pitch });
            }
            k += 1.0;
        }
        Ok((p, u0, u1))
    }

    /// The volume the sweep encloses: a point of the profile sweeps its angle
    /// times its distance from the axis, whatever the rise (Pappus).
    pub fn volume(&self) -> f64 {
        let moment: f64 = sides(&self.profile)
            .map(|(a, b)| (a[0] + b[0]) * (a[0] * b[1] - b[0] * a[1]) / 6.0)
            .sum();
        (moment * (self.to - self.from)).abs()
    }

    /// The parameters a `helical_sweep` event keeps: all of the sweep, so it is
    /// made again from the event alone ([`ThreadSpec::from_recorded`]).
    pub fn recorded(&self) -> serde_json::Value {
        let v3 = |v: Vector3| [v.x, v.y, v.z];
        serde_json::json!({
            "origin": v3(self.origin),
            "axis": v3(self.axis),
            "out": v3(self.out),
            "profile": self.profile,
            "rise": self.rise,
            "from": self.from,
            "to": self.to,
        })
    }

    /// The sweep [`ThreadSpec::recorded`] wrote; the name of the first field
    /// missing or not what it was where there is one.
    pub fn from_recorded(params: &serde_json::Value) -> Result<Self, &'static str> {
        fn field<T: serde::de::DeserializeOwned>(
            params: &serde_json::Value,
            name: &'static str,
        ) -> Result<T, &'static str> {
            params
                .get(name)
                .and_then(|v| T::deserialize(v).ok())
                .ok_or(name)
        }
        let v3 = |name| field(params, name).map(|[x, y, z]: [f64; 3]| Vector3::new(x, y, z));
        Ok(ThreadSpec {
            origin: v3("origin")?,
            axis: v3("axis")?,
            out: v3("out")?,
            profile: field(params, "profile")?,
            rise: field(params, "rise")?,
            from: field(params, "from")?,
            to: field(params, "to")?,
        })
    }
}

/// Sweeps the profile of `spec` into a new solid: checked as a solid, its
/// volume held to the closed form, and recorded as one `helical_sweep`.
pub fn helical_sweep(model: &mut BRepModel, spec: &ThreadSpec) -> OperationResult<SolidId> {
    let no_operands = Some(std::collections::HashSet::new());
    lifecycle::with_rollback_scoped(model, no_operands, |model| {
        let solid = sweep(model, spec)?;
        model.set_solid_provenance(solid, OperationKind::Sweep, Vec::new());
        verified(model, solid, spec)?;
        model.record_operation(
            RecordedOperation::new("helical_sweep")
                .with_parameters(spec.recorded())
                .with_output_solids([u64::from(solid)]),
        );
        Ok(solid)
    })
}

/// How far the solid's own measure may be from the closed form, of the whole.
const VOLUME_AGREES: f64 = 1e-9;

/// Holds a sweep to being a solid that encloses what it must.
pub(crate) fn verified(
    model: &BRepModel,
    solid: SolidId,
    spec: &ThreadSpec,
) -> OperationResult<()> {
    let found = validate_solid_scoped(
        model,
        solid,
        Tolerance::default(),
        ValidationLevel::Standard,
    );
    if !found.is_valid {
        let why = found
            .errors
            .first()
            .map_or_else(String::new, |e| format!(": {e}"));
        return Err(OperationError::InvalidBRep(format!(
            "helical sweep: the result is not a sound solid{why}"
        )));
    }
    let measured = integrate_solid_exact_boundary(solid, model, 1.0)
        .map_err(|e| OperationError::InvalidBRep(format!("helical sweep: not measured: {e:?}")))?;
    let (is, should) = (measured.properties.volume, spec.volume());
    // Far from the origin the rounding of every coordinate is more than that.
    let rounding = measured.own_errors.1;
    if !((is - should).abs() <= VOLUME_AGREES * should + rounding) {
        return Err(OperationError::InvalidBRep(format!(
            "helical sweep: the result encloses {is} mm³, not {should}"
        )));
    }
    Ok(())
}

/// Sweeps the profile into a new solid of `model`, unchecked and unrecorded.
pub(crate) fn sweep(model: &mut BRepModel, spec: &ThreadSpec) -> OperationResult<SolidId> {
    let (profile, u0, u1) = spec.checked()?;
    let n = profile.len();
    let across = spec.axis.cross(&spec.out);
    let out_at = |u: f64| spec.out * u.cos() + across * u.sin();
    let place =
        |c: Corner, u: f64| spec.origin + out_at(u) * c[0] + spec.axis * (c[1] + spec.rise * u);
    let mut ends = Vec::with_capacity(2);
    for u in [u0, u1] {
        let points: Vec<Point3> = profile.iter().map(|&c| place(c, u)).collect();
        let vertices: Vec<u32> = points
            .iter()
            .map(|p| model.vertices.add_unchecked(p.x, p.y, p.z))
            .collect();
        let mut edges = Vec::with_capacity(n);
        for i in 0..n {
            let j = (i + 1) % n;
            let (Some(&a), Some(&b), Some(&va), Some(&vb)) = (
                points.get(i),
                points.get(j),
                vertices.get(i),
                vertices.get(j),
            ) else {
                return Err(missing());
            };
            edges.push(add_edge(model, Box::new(Line::new(a, b)), va, vb));
        }
        ends.push((vertices, edges));
    }
    let [(low_v, low_e), (high_v, high_e)] = ends.as_slice() else {
        return Err(missing());
    };
    let mut helices = Vec::with_capacity(n);
    for ((c, &a), &b) in profile.iter().zip(low_v).zip(high_v) {
        let helix = Spiral::new(
            spec.origin,
            (spec.out, spec.axis),
            (c[0], 0.0),
            (c[1], spec.rise),
            (u0, u1),
        )?;
        helices.push(add_edge(model, Box::new(helix), a, b));
    }

    let mut shell = Shell::new(0, ShellType::Closed);
    // Every loop is put down as it runs seen from outside the solid, then
    // turned where the face looks against its surface.
    let mut add_face = |model: &mut BRepModel,
                        surface: Box<dyn Surface>,
                        forward: bool,
                        mut walk: Vec<(u32, bool)>| {
        if !forward {
            walk.reverse();
            for (_, along) in &mut walk {
                *along = !*along;
            }
        }
        let mut lp = Loop::new(0, LoopType::Outer);
        for (e, along) in walk {
            lp.add_edge(e, along);
        }
        let lp = model.loops.add(lp);
        let surface = model.surfaces.add(surface);
        let side = if forward {
            FaceOrientation::Forward
        } else {
            FaceOrientation::Backward
        };
        let id = model.faces.add(Face::new(0, surface, lp, side));
        crate::tessellation::surface::measure_and_set_face_uv_bounds(model, id);
        shell.add_face(id);
    };
    for (i, (a, b)) in sides(&profile).enumerate() {
        let j = (i + 1) % n;
        let (Some(&low), Some(&high), Some(&ha), Some(&hb)) =
            (low_e.get(i), high_e.get(i), helices.get(i), helices.get(j))
        else {
            return Err(missing());
        };
        let (dr, dz) = (b[0] - a[0], b[1] - a[1]);
        // The material is on the left of the side in the half plane, so its
        // right looks out: away from the axis where the side runs up.
        let (surface, forward): (Box<dyn Surface>, bool) = if dr.abs() <= ALONG_AXIS {
            let mut wall = Cylinder::new(spec.origin, spec.axis, 0.5 * (a[0] + b[0]))?;
            wall.ref_dir = spec.out;
            (Box::new(wall), dz > 0.0)
        } else {
            let slope = dz / dr;
            let form = HelicoidForm::new(
                spec.origin + spec.axis * (a[1] - slope * a[0]),
                (spec.out, spec.axis),
                slope,
                spec.rise,
            )?;
            let reach = (a[0].min(b[0]), a[0].max(b[0]));
            (Box::new(Helicoid::new(form, (u0, u1), reach)?), dr > 0.0)
        };
        add_face(
            model,
            surface,
            forward,
            vec![(low, false), (ha, true), (high, true), (hb, false)],
        );
    }
    for (u, edges, high) in [(u0, low_e, false), (u1, high_e, true)] {
        // The way round the axis at the end: on past the last, back before the
        // first.
        let on = spec.axis.cross(&out_at(u));
        let outward = if high { on } else { -on };
        let surface = Plane::new(spec.origin, outward, out_at(u))?;
        // Counter-clockwise in the half plane is so about `out × axis`, which
        // looks back.
        let walk = if high {
            edges.iter().rev().map(|&e| (e, false)).collect()
        } else {
            edges.iter().map(|&e| (e, true)).collect()
        };
        add_face(model, Box::new(surface), true, walk);
    }
    let shell = model.shells.add(shell);
    Ok(model.solids.add(Solid::new(0, shell)))
}

fn missing() -> OperationError {
    OperationError::InvalidBRep("helical sweep: a corner or an edge is missing".into())
}

fn add_edge(model: &mut BRepModel, curve: Box<dyn Curve>, a: u32, b: u32) -> u32 {
    let r: ParameterRange = curve.parameter_range();
    let curve = model.curves.add(curve);
    model
        .edges
        .add(Edge::new(0, a, b, curve, EdgeOrientation::Forward, r))
}

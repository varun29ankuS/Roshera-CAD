//! A face of the kernel's model read as the general boolean's domain: its
//! [`AnalyticSurface`], and every loop as trims, each with its directed 3D
//! curve piece and its image in the surface's parameter plane, projected
//! here (the model's `Edge::pcurves` are mostly empty) and lifted so that it
//! continues across a periodic seam.
//!
//! The model's conventions, as its builders follow them:
//! - an edge runs from `start_vertex` to `end_vertex`; `EdgeOrientation`
//!   says whether that runs along its curve's parameter, over its
//!   `param_range`;
//! - a loop lists its edges with a flag each, `true` where the loop runs
//!   along the edge;
//! - a face's `orientation` says whether its outward normal is its kernel
//!   surface's normal; the material lies on the left of its loops seen from
//!   outside;
//! - a seam is an edge a loop uses both ways (a cylinder's or a torus's);
//! - a sphere is one face whose loop has no edge, and an apex cone's lateral
//!   face is bounded by its rim alone: the model carries no pole edge and no
//!   seam there.
//!
//! Where the model leaves a loop open in the parameter plane, the domain
//! closes it with the surface's own seams and poles. A loop that winds once
//! round `u` (a circle about a cylinder's axis) bounds a band with the next
//! such loop, or reaches a pole (a sphere's, a cone's apex); a face with no
//! outer loop on a closed surface (a sphere, a torus) is the whole surface
//! less its holes. Which side of a loop the material lies on is read from the
//! loops' direction where the surface allows either; where it allows only one
//! (a band cannot run off an open end), that one is taken, as the apex cone's
//! rim is drawn against the material-left rule.
//!
//! The model holds loops drawn by two rules: a STEP file's keep the material
//! on their left seen from outside, the kernel's own operations about the
//! surface's normal. They part on a face whose outward normal is against its
//! surface's, and there a dent's or a groove's loops alone leave open which
//! part of the ball or ring the face is. Its recorded interior point says, or
//! a neighbour whose own side is certain (`settled_side`); else it is
//! refused.
//!
//! Refused, with a [`DomainError`]: a surface not one of the five, a loop
//! whose edges do not meet, a loop that does not close in the parameter
//! plane after lifting (by whole periods or at a pole), and loops that
//! cannot bound a face.

// Reason: loops and trims are indexed by positions bounded by their own
// lengths, checked where they are taken.
#![allow(clippy::indexing_slicing)]

use std::collections::HashMap;
use std::f64::consts::TAU;
use std::sync::Arc;

use super::cci::Near;
use super::domain::{polygon_area, Domain, Joint, Trim, TrimKind, UvMap};
use super::edge_curve::EdgeCurve;
use super::error::DomainError;
use super::pcurve::{follow, project_on, TrimCurve};
use super::recognise::{opposed, recognise};
use super::surface::AnalyticSurface;
use super::tol;
use crate::math::{Tolerance, Vector2, Vector3};
use crate::primitives::face::{Face, FaceId};
use crate::primitives::topology_builder::BRepModel;

mod poles;
use poles::{opened, parted_at_poles, poles_past};

type Result<T> = std::result::Result<T, DomainError>;

/// A synthetic trim's piece and vertex ids.
const NONE: usize = usize::MAX;

/// The widest gap the model may leave between consecutive edges of a loop
/// where the face is cut, mm: the kernel's default edge tolerance. A wider one
/// is bridged and told of ([`Joint`]): it is nothing to a cut elsewhere.
const MAX_GAP: f64 = 1e-6;

/// [`face_domain`] of a face to be cut anywhere: one whose loops leave no
/// joint open.
pub(crate) fn closed_domain(model: &BRepModel, face_id: FaceId) -> Result<Domain<'_>> {
    let domain = face_domain(model, face_id)?;
    match domain.joints.first() {
        Some(j) => Err(j.refusal()),
        None => Ok(domain),
    }
}

impl Joint {
    /// The refusal of a face cut at this joint.
    pub(crate) fn refusal(&self) -> DomainError {
        DomainError::Gap {
            lp: self.lp,
            trim: self.trim,
            gap: self.gap,
        }
    }
}

/// The domain of face `face_id` of `model`.
pub(crate) fn face_domain(model: &BRepModel, face_id: FaceId) -> Result<Domain<'_>> {
    let face = model
        .faces
        .get(face_id)
        .ok_or(DomainError::Missing("face"))?;
    let ks = model
        .surfaces
        .get(face.surface_id)
        .ok_or(DomainError::Missing("surface"))?;
    let s = recognise(ks).map_err(DomainError::Surface)?;
    let reversed = against_kernel(&s, ks)? == face.orientation.is_forward();
    let mut lifted = Vec::new();
    let mut joints = Vec::new();
    for (index, &lid) in std::iter::once(&face.outer_loop)
        .chain(face.inner_loops.iter())
        .enumerate()
    {
        let lp = model.loops.get(lid).ok_or(DomainError::Missing("loop"))?;
        if lp.edges.is_empty() {
            continue;
        }
        let raw = parted_at_poles(&s, read_loop(model, lp)?);
        lifted.push(opened(&s, lift_loop(&s, raw, index, &mut joints)?));
    }
    let closed = s.is_closed();
    let seamed = lifted
        .iter()
        .any(|l| l.has_seam && matches!(l.closure, Closure::Ordinary(_)));
    let default = if closed && !seamed && !lifted.is_empty() && !face.orientation.is_forward() {
        settled_side(model, (face_id, face), ks, &s, reversed, &lifted)?
    } else if reversed {
        -1.0
    } else {
        1.0
    };
    let (loops, side) = close(&s, default, lifted)?;
    let mut domain = Domain::new(s, reversed, loops);
    domain.against = (side < 0.0) != reversed;
    domain.joints = joints;
    Ok(domain)
}

/// Which way round `lifted`, the seamless loops of a sphere's or torus's face
/// that looks against its surface's normal, keep the face on their left in
/// the parameter plane: +1 as they run, −1 against. The way that takes in the
/// face's recorded interior point; else the way that leaves out a pole its
/// kernel surface does not reach; else the way that runs an edge against a
/// neighbour whose own side is certain.
fn settled_side(
    model: &BRepModel,
    (face_id, face): (FaceId, &Face),
    ks: &dyn crate::primitives::surface::Surface,
    s: &AnalyticSurface,
    reversed: bool,
    lifted: &[Lifted<'_>],
) -> Result<f64> {
    let holds = |side: f64, p| {
        close(s, side, lifted.to_vec()).is_ok_and(|(loops, _)| {
            matches!(
                Domain::new(*s, reversed, loops).locate(p),
                super::domain::Where::Inside(_)
            )
        })
    };
    if let Some(p) = model.cap_apex_hint.get(&face_id).map(|h| *h.value()) {
        match (holds(1.0, p), holds(-1.0, p)) {
            (true, false) => return Ok(1.0),
            (false, true) => return Ok(-1.0),
            _ => {}
        }
    }
    for p in poles_past(s, ks) {
        match (holds(1.0, p), holds(-1.0, p)) {
            (true, false) => return Ok(-1.0),
            (false, true) => return Ok(1.0),
            _ => {}
        }
    }
    let loops_of = |f: &Face| -> Vec<u32> {
        std::iter::once(f.outer_loop)
            .chain(f.inner_loops.iter().copied())
            .collect()
    };
    let mine = loops_of(face);
    for t in lifted.iter().flat_map(|l| &l.trims) {
        if t.kind != TrimKind::Edge || t.piece == NONE {
            continue;
        }
        let eid = t.piece as u32;
        for (gid, g) in model.faces.iter() {
            if gid == face_id {
                continue;
            }
            let theirs = loops_of(g);
            let stored = theirs
                .iter()
                .filter(|l| !mine.contains(l))
                .filter_map(|&l| model.loops.get(l))
                .find_map(|l| {
                    let k = l.edges.iter().position(|&e| e == eid)?;
                    l.orientations.get(k).copied()
                });
            let Some(stored) = stored else {
                continue;
            };
            // Whether `g`, seen from outside with its material on the left,
            // runs along the edge's curve.
            let Some(along) = certain_run(model, gid, g, eid, stored) else {
                continue;
            };
            // This face runs it the other way, seen from outside: in the
            // parameter plane too, unless its outside is the plane's back.
            let left = !along != reversed;
            return Ok(if left == t.forward { 1.0 } else { -1.0 });
        }
    }
    Err(DomainError::Unbounded(
        "nothing says which part of its closed surface the face is",
    ))
}

/// Whether face `g`, with its material on the left seen from outside, runs
/// along the curve of its edge `eid`, where its side is certain: a plane's, a
/// cylinder's or a cone's is read from the geometry, and one that looks along
/// its surface's normal has its loop (which runs along the edge as `stored`
/// says) drawn the same way by either rule.
fn certain_run(model: &BRepModel, gid: FaceId, g: &Face, eid: u32, stored: bool) -> Option<bool> {
    let ks = model.surfaces.get(g.surface_id)?;
    let open = recognise(ks).is_ok_and(|s| !s.is_closed());
    if open {
        let d = face_domain(model, gid).ok()?;
        let t = d
            .trims()
            .find(|t| t.piece == eid as usize && t.kind == TrimKind::Edge)?;
        return Some(t.forward != d.reversed);
    }
    let edge = model.edges.get(eid)?;
    g.orientation
        .is_forward()
        .then(|| stored == edge.orientation.is_forward())
}

/// Whether the surface's natural normal is against the kernel surface's
/// normal, read at a point of the surface away from its poles.
fn against_kernel(
    s: &AnalyticSurface,
    ks: &dyn crate::primitives::surface::Surface,
) -> Result<bool> {
    // A thread's flank gives the kernel's own formula for its normal. Read at
    // one point of the whole and at the nearest of the window, the two differ:
    // a flank is steep by its axis and flat far from it.
    if matches!(s, AnalyticSurface::Helicoid { .. }) {
        return Ok(false);
    }
    // A recognised surface is a window of its whole: read inside it.
    if AnalyticSurface::from_surface(ks).is_err() {
        return opposed(s, ks).ok_or(DomainError::Kernel("normal along the surface's own"));
    }
    let uv = match s {
        AnalyticSurface::Plane { .. } => Vector2::new(0.0, 0.0),
        AnalyticSurface::Cone { .. } => Vector2::new(0.3, 1.0),
        _ => Vector2::new(0.3, 0.2),
    };
    let p = s.eval(uv);
    let (ku, kv) = ks
        .closest_point(&p, Tolerance::default())
        .map_err(|_| DomainError::Kernel("closest point"))?;
    let kn = ks
        .normal_at(ku, kv)
        .map_err(|_| DomainError::Kernel("normal"))?;
    let d = kn.dot(&s.normal_at(uv));
    if !(d.is_finite() && d.abs() > 0.5) {
        return Err(DomainError::Kernel("normal along the surface's own"));
    }
    Ok(d < 0.0)
}

/// One coedge of a loop before lifting: a directed piece of an edge's curve.
#[derive(Clone)]
struct Raw<'m> {
    curve: TrimCurve<'m>,
    t0: f64,
    t1: f64,
    piece: usize,
    v0: usize,
    v1: usize,
    seam: bool,
    tol: f64,
}

/// The loop's coedges as directed curve pieces. A closed edge whose vertex
/// lies on its curve away from the curve's start (a torus's seam circles)
/// runs from the vertex round to it, in two pieces.
fn read_loop<'m>(
    model: &'m BRepModel,
    lp: &crate::primitives::r#loop::Loop,
) -> Result<Vec<Raw<'m>>> {
    let mut uses: HashMap<u32, (bool, bool)> = HashMap::new();
    for (&e, &fwd) in lp.edges.iter().zip(&lp.orientations) {
        let u = uses.entry(e).or_insert((false, false));
        if fwd {
            u.0 = true;
        } else {
            u.1 = true;
        }
    }
    let mut out = Vec::new();
    for (&eid, &fwd) in lp.edges.iter().zip(&lp.orientations) {
        let edge = model.edges.get(eid).ok_or(DomainError::Missing("edge"))?;
        let kc = model
            .curves
            .get(edge.curve_id)
            .ok_or(DomainError::Missing("curve"))?;
        let e =
            Arc::new(EdgeCurve::read(kc).map_err(|error| DomainError::Curve { edge: eid, error })?);
        let seam = uses.get(&eid).is_some_and(|&(a, b)| a && b);
        let along = fwd == edge.orientation.is_forward();
        let (r0, r1) = (edge.param_range.start, edge.param_range.end);
        let (sv, ev) = if fwd {
            (edge.start_vertex, edge.end_vertex)
        } else {
            (edge.end_vertex, edge.start_vertex)
        };
        let mut spans = vec![if along { (r0, r1) } else { (r1, r0) }];
        let mut ends = vec![(sv as usize, ev as usize)];
        if edge.start_vertex == edge.end_vertex {
            let vp = model
                .vertices
                .get(edge.start_vertex)
                .ok_or(DomainError::Missing("vertex"))?
                .point();
            if e.eval(r0).distance(&vp) > tol::LINEAR {
                let (gap, tv) = Near::new(&e, (r0, r1)).distance(vp);
                if gap > edge.tolerance.max(tol::LINEAR) {
                    return Err(DomainError::VertexOffCurve { edge: eid, gap });
                }
                spans = if along {
                    vec![(tv, r1), (r0, tv)]
                } else {
                    vec![(tv, r0), (r1, tv)]
                };
                ends = vec![(sv as usize, NONE), (NONE, ev as usize)];
            }
        }
        for ((t0, t1), (v0, v1)) in spans.into_iter().zip(ends) {
            out.push(Raw {
                curve: TrimCurve::Edge(e.clone()),
                t0,
                t1,
                piece: eid as usize,
                v0,
                v1,
                seam,
                tol: tol::LINEAR,
            });
        }
    }
    Ok(out)
}

/// How a lifted loop closes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Closure {
    /// On itself; its signed parameter-plane area.
    Ordinary(f64),
    /// A whole number of periods along `u` (axis 0) or `v` (axis 1).
    Winds { axis: usize, turns: i64 },
}

/// A loop lifted into the parameter plane.
#[derive(Clone)]
struct Lifted<'m> {
    trims: Vec<Trim<'m>>,
    closure: Closure,
    has_seam: bool,
}

/// A trim of the domain's own: a seam segment from `a` to `b` of the
/// parameter plane, or a pole's.
fn synthetic<'m>(s: &AnalyticSurface, a: Vector2, b: Vector2, kind: TrimKind) -> Trim<'m> {
    let dir = b - a;
    let curve = match kind {
        TrimKind::Pole { .. } => None,
        _ => Some(TrimCurve::Iso {
            surface: *s,
            origin: a,
            dir,
        }),
    };
    Trim {
        piece: NONE,
        forward: true,
        curve,
        pole: s.eval(a),
        t0: 0.0,
        t1: 1.0,
        map: UvMap::Affine { origin: a, dir },
        uv0: a,
        uv1: b,
        v0: NONE,
        v1: NONE,
        kind,
        tol: tol::LINEAR,
    }
}

fn pole_trim<'m>(s: &AnalyticSurface, a: Vector2, b: Vector2) -> Trim<'m> {
    synthetic(
        s,
        a,
        b,
        TrimKind::Pole {
            boundary: s.pole_is_singular(),
        },
    )
}

/// Whether `a` and `b`, images of points that coincide in space within
/// `gap`, are the same image.
fn same_image(s: &AnalyticSurface, a: Vector2, b: Vector2, gap: f64) -> bool {
    let (_, su, sv) = s.d1(a);
    let du = (a.x - b.x).abs() * su.magnitude();
    let dv = (a.y - b.y).abs() * sv.magnitude();
    du.hypot(dv) <= 2.0 * gap.max(tol::LINEAR) + 1e-12 * (1.0 + a.magnitude())
}

/// Whether `a` and `b` are images of one pole at different `u`: one point in
/// space, but not one image, for the loop runs along the pole's line from the
/// one to the other. Taken as one image, the loop would leave the pole at the
/// `u` it came by and cut across the face to its next point.
fn along_pole(s: &AnalyticSurface, a: Vector2, b: Vector2) -> bool {
    s.line_is_point(a, false)
        && s.line_is_point(b, false)
        && (a.y - b.y).abs() <= 1.0
        && (a.x - b.x).abs() > 1e-9
}

/// Whether a seam runs along a meridian of `s`, as those of a window of it do. One of a
/// ball's zone about another axis does not: the zone may hold the poles of `s`, and
/// what its loop runs round in the parameter plane is not the zone.
fn on_meridian(s: &AnalyticSurface, seam: &Raw<'_>) -> bool {
    let AnalyticSurface::Sphere { frame, .. } = s else {
        return true;
    };
    let from_axis = |t: f64| {
        let d = seam.curve.eval(t) - frame.origin;
        d - frame.z * d.dot(&frame.z)
    };
    let at = [0.0, 0.25, 0.5, 0.75, 1.0].map(|k| from_axis(seam.t0 + (seam.t1 - seam.t0) * k));
    let far = at.iter().copied().fold(Vector3::ZERO, |a, b| {
        if b.magnitude() > a.magnitude() {
            b
        } else {
            a
        }
    });
    let Ok(way) = far.normalize() else {
        return true;
    };
    at.iter()
        .all(|d| (*d - way * d.dot(&way)).magnitude() <= tol::BAND)
}

/// The loop's trims with their images, each continuing from the last; a
/// pole trim where two meet at a pole at different `u`.
/// A joint open wider than [`MAX_GAP`] is bridged, and added to `joints`.
fn lift_loop<'m>(
    s: &AnalyticSurface,
    raw: Vec<Raw<'m>>,
    index: usize,
    joints: &mut Vec<Joint>,
) -> Result<Lifted<'m>> {
    let has_seam = raw.iter().any(|r| r.seam) && raw.iter().all(|r| !r.seam || on_meridian(s, r));
    let n = raw.len();
    // The gap the model leaves at each joint, the trim after it.
    let mut gaps = vec![0.0; n];
    for k in 0..n {
        let prev = &raw[(k + n - 1) % n];
        let ends = [prev.curve.eval(prev.t1), raw[k].curve.eval(raw[k].t0)];
        let gap = ends[0].distance(&ends[1]);
        if !(gap <= MAX_GAP) {
            let joint = Joint {
                ends,
                gap,
                lp: index,
                trim: (k + n - 1) % n,
            };
            if !gap.is_finite() {
                return Err(joint.refusal());
            }
            joints.push(joint);
        }
        gaps[k] = gap;
    }
    let wide = |k: usize| gaps[k] > MAX_GAP;
    // A bridged joint widens nothing: a point near the edge's other end is as
    // far off it as it was.
    let held = |k: usize| if wide(k) { 0.0 } else { gaps[k] };
    let mut trims: Vec<Trim<'m>> = Vec::with_capacity(n + 2);
    let mut prev: Option<Vector2> = None;
    for (k, r) in raw.into_iter().enumerate() {
        let tol = held(k).max(held((k + 1) % n)).max(r.tol);
        let mut tr = Trim {
            piece: r.piece,
            forward: r.t1 >= r.t0,
            pole: r.curve.eval(r.t0),
            curve: Some(r.curve),
            t0: r.t0,
            t1: r.t1,
            map: UvMap::Projected,
            uv0: Vector2::ZERO,
            uv1: Vector2::ZERO,
            v0: r.v0,
            v1: r.v1,
            kind: if r.seam {
                TrimKind::Seam
            } else {
                TrimKind::Edge
            },
            tol,
        };
        let Some(c) = tr.curve.as_ref() else {
            return Err(DomainError::Missing("curve"));
        };
        let p0 = c.eval(tr.t0);
        let hint = prev.unwrap_or_else(|| s.project(p0));
        let line = c.line_image(s, (tr.t0, tr.t1), hint);
        let mut uv0 = match line {
            Some((origin, dir)) => origin + dir * tr.t0,
            None => project_on(s, c, tr.t0, tr.t1, hint),
        };
        if let Some(h) = prev {
            if !wide(k) && along_pole(s, h, uv0) {
                trims.push(pole_trim(s, h, uv0));
            } else if wide(k) && same_image(s, h, uv0, gaps[k]) {
                trims.push(synthetic(s, h, uv0, TrimKind::Join));
            } else if same_image(s, h, uv0, gaps[k]) {
                uv0 = h;
            } else {
                return Err(DomainError::LoopNotClosed {
                    lp: index,
                    du: uv0.x - h.x,
                    dv: uv0.y - h.y,
                });
            }
        }
        tr.uv0 = uv0;
        // The end image followed exactly round the axis where the lift
        // applies, otherwise in halving steps (a curve through or along the
        // axis: a seam, a meridian through a pole).
        tr.uv1 = if let Some((origin, dir)) = line {
            origin + dir * tr.t1
        } else {
            match tr.lifted_image(s, (tr.t0, uv0), tr.t1) {
                Some(uv) => uv,
                None => follow(s, c, (tr.t0, tr.t1), uv0, &|_| 0.0),
            }
        };
        if let Some((origin, dir)) = line {
            tr.map = UvMap::Affine { origin, dir };
        }
        prev = Some(tr.uv1);
        trims.push(tr);
    }
    let (Some(first), Some(last)) = (trims.first(), trims.last()) else {
        return Err(DomainError::Missing("edge"));
    };
    let start = first.uv0;
    let mut end = last.uv1;
    if wide(0) {
        // The loop closes over the gap, a whole number of periods on where
        // it winds round.
        let turns = |x: f64, period: Option<f64>| period.map_or(0.0, |p| (x / p).round() * p);
        let d = start - end;
        let to = start - Vector2::new(turns(d.x, s.u_period()), turns(d.y, s.v_period()));
        if same_image(s, end, to, gaps[0]) {
            trims.push(synthetic(s, end, to, TrimKind::Join));
            end = to;
        }
    }
    let d = start - end;
    let whole = |x: f64, period: Option<f64>| -> Option<i64> {
        let p = period?;
        let k = (x / p).round();
        (k != 0.0 && (x - k * p).abs() <= 1e-9 * p).then_some(k as i64)
    };
    let closure = if !along_pole(s, end, start) && same_image(s, end, start, held(0)) {
        if let Some(t) = trims.first_mut() {
            t.uv0 = end;
        }
        let poly: Vec<Vector2> = trims
            .iter()
            .flat_map(|t| {
                let pl = t.polyline(s, 16);
                pl[..pl.len() - 1].to_vec()
            })
            .collect();
        Closure::Ordinary(polygon_area(&poly))
    } else if along_pole(s, end, start) {
        trims.push(pole_trim(s, end, start));
        let poly: Vec<Vector2> = trims
            .iter()
            .flat_map(|t| {
                let pl = t.polyline(s, 16);
                pl[..pl.len() - 1].to_vec()
            })
            .collect();
        Closure::Ordinary(polygon_area(&poly))
    } else if let (Some(k), true) = (whole(d.x, s.u_period()), d.y.abs() <= 1e-9) {
        // The loop ends `d` before its start, so it runs `−d`: `turns` is the
        // number of periods it advances.
        Closure::Winds { axis: 0, turns: -k }
    } else if let (Some(k), true) = (whole(d.y, s.v_period()), d.x.abs() <= 1e-9) {
        Closure::Winds { axis: 1, turns: -k }
    } else {
        return Err(DomainError::LoopNotClosed {
            lp: index,
            du: d.x,
            dv: d.y,
        });
    };
    Ok(Lifted {
        trims,
        closure,
        has_seam,
    })
}

/// `l` run the other way round.
fn run_back<'m>(l: Lifted<'m>) -> Lifted<'m> {
    let trims = l.trims.iter().rev().map(Trim::reversed).collect();
    let closure = match l.closure {
        Closure::Ordinary(a) => Closure::Ordinary(-a),
        Closure::Winds { axis, turns } => Closure::Winds {
            axis,
            turns: -turns,
        },
    };
    Lifted {
        trims,
        closure,
        has_seam: l.has_seam,
    }
}

/// The closed polygon a loop's trims draw in the parameter plane.
fn outline(s: &AnalyticSurface, trims: &[Trim<'_>]) -> Vec<Vector2> {
    trims
        .iter()
        .flat_map(|t| {
            let pl = t.polyline(s, 16);
            pl[..pl.len() - 1].to_vec()
        })
        .collect()
}

/// The loops of a face of an open surface with every loop that lies within
/// the largest run against it. Such a loop can only bound a hole, whichever
/// way round the model drew it: an extrusion draws a round hole the way it
/// draws a round outline. A loop outside the largest is left as it is, for
/// the face it does not bound to be refused.
fn holes_against_outline<'m>(s: &AnalyticSurface, lifted: Vec<Lifted<'m>>) -> Vec<Lifted<'m>> {
    let area = |l: &Lifted| match l.closure {
        Closure::Ordinary(a) => a,
        Closure::Winds { .. } => 0.0,
    };
    let largest = (0..lifted.len())
        .max_by(|&i, &j| area(&lifted[i]).abs().total_cmp(&area(&lifted[j]).abs()));
    let Some(largest) = largest else {
        return lifted;
    };
    let side = area(&lifted[largest]);
    let hull = outline(s, &lifted[largest].trims);
    lifted
        .into_iter()
        .enumerate()
        .map(|(i, l)| {
            let same_way = i != largest && area(&l) * side > 0.0;
            let within = |l: &Lifted| {
                l.trims
                    .first()
                    .is_some_and(|t| super::arrange::inside_polygon(&hull, t.uv0))
            };
            if same_way && within(&l) {
                run_back(l)
            } else {
                l
            }
        })
        .collect()
}

/// The loops with the face on their left, closed into a domain: winding
/// loops joined into bands by seams or closed at a pole, and a face with no
/// outer loop on a closed surface given the whole surface as its outside.
/// Where the surface allows either side the loops run `default` way round.
/// With them, which way they were found to run.
fn close<'m>(
    s: &AnalyticSurface,
    default: f64,
    lifted: Vec<Lifted<'m>>,
) -> Result<(Vec<Vec<Trim<'m>>>, f64)> {
    let winding = lifted
        .iter()
        .any(|l| matches!(l.closure, Closure::Winds { .. }));
    let area_of = |l: &Lifted| match l.closure {
        Closure::Ordinary(a) => a,
        Closure::Winds { .. } => 0.0,
    };
    // A loop through a seam pair runs round the face's whole window, which
    // lies inside it whichever way the model drew it.
    let seamed = lifted
        .iter()
        .find(|l| l.has_seam && matches!(l.closure, Closure::Ordinary(_)))
        .map(|l| area_of(l).signum());
    let open = !s.is_closed();
    let lifted = if open && !winding && seamed.is_none() {
        holes_against_outline(s, lifted)
    } else {
        lifted
    };
    // Which way round the loops keep the face on their left in the
    // parameter plane: +1 as they run, −1 against.
    let side = if let Some(way) = seamed {
        way
    } else if winding {
        if bands(s, &lifted, default).is_ok() {
            default
        } else if bands(s, &lifted, -default).is_ok() {
            -default
        } else {
            return Err(bands(s, &lifted, default)
                .err()
                .unwrap_or(DomainError::Windings("no side closes")));
        }
    } else if open {
        let largest = lifted
            .iter()
            .map(area_of)
            .max_by(|a, b| a.abs().total_cmp(&b.abs()))
            .ok_or(DomainError::Unbounded("no loop on an open surface"))?;
        largest.signum()
    } else {
        default
    };
    let flip = side < 0.0;
    let mut loops: Vec<Lifted<'m>> = lifted
        .into_iter()
        .map(|l| if flip { run_back(l) } else { l })
        .collect();
    let mut out: Vec<Vec<Trim<'m>>> = Vec::new();
    let mut winders: Vec<Lifted<'m>> = Vec::new();
    for l in loops.drain(..) {
        match l.closure {
            Closure::Ordinary(_) => out.push(l.trims),
            Closure::Winds { .. } => winders.push(l),
        }
    }
    let outer_count = out
        .iter()
        .filter(|t| polygon_area(&outline(s, t)) > 0.0)
        .count();
    if winders.is_empty() {
        if outer_count > 1 {
            return Err(DomainError::Unbounded("two loops each bound the outside"));
        }
        if outer_count == 0 {
            out.push(whole_surface(s)?);
        }
        return Ok((out, side));
    }
    if outer_count > 0 {
        return Err(DomainError::Unbounded(
            "a loop bounds an island beside loops winding round the surface",
        ));
    }
    out.extend(bands(s, &winders, 1.0)?);
    Ok((out, side))
}

/// The whole of a closed surface as one loop: a sphere's `u` window between
/// its poles, a torus's `u`–`v` window.
fn whole_surface<'m>(s: &AnalyticSurface) -> Result<Vec<Trim<'m>>> {
    let v = |x: f64, y: f64| Vector2::new(x, y);
    match s {
        AnalyticSurface::Sphere { .. } | AnalyticSurface::Revolved { .. } if s.is_closed() => {
            let (lo, hi) = s.v_range();
            Ok(vec![
                pole_trim(s, v(0.0, lo), v(TAU, lo)),
                synthetic(s, v(TAU, lo), v(TAU, hi), TrimKind::Seam),
                pole_trim(s, v(TAU, hi), v(0.0, hi)),
                synthetic(s, v(0.0, hi), v(0.0, lo), TrimKind::Seam),
            ])
        }
        AnalyticSurface::Torus { .. } => Ok(vec![
            synthetic(s, v(0.0, 0.0), v(TAU, 0.0), TrimKind::Seam),
            synthetic(s, v(TAU, 0.0), v(TAU, TAU), TrimKind::Seam),
            synthetic(s, v(TAU, TAU), v(0.0, TAU), TrimKind::Seam),
            synthetic(s, v(0.0, TAU), v(0.0, 0.0), TrimKind::Seam),
        ]),
        _ => Err(DomainError::Unbounded(
            "only holes, on a surface with no whole to hold them",
        )),
    }
}

/// A coordinate of `p`: `u` for axis 0, `v` for axis 1.
fn coord(p: Vector2, axis: usize) -> f64 {
    if axis == 0 {
        p.x
    } else {
        p.y
    }
}

/// The loop moved by `d` in the parameter plane, as a whole number of
/// periods moves it.
fn shifted<'m>(trims: &[Trim<'m>], d: Vector2) -> Vec<Trim<'m>> {
    trims
        .iter()
        .map(|t| {
            let mut t = t.clone();
            t.uv0 = t.uv0 + d;
            t.uv1 = t.uv1 + d;
            if let UvMap::Affine { origin, dir } = t.map {
                t.map = UvMap::Affine {
                    origin: origin + d,
                    dir,
                };
            }
            t
        })
        .collect()
}

/// The loops that wind round a period, with the face on their left once
/// each is run `side` way round, joined into closed loops: each that keeps
/// the face toward rising `b` (the across coordinate) with the next above it
/// by two seams, one a period from the other; one with no partner above or
/// below closed at the surface's pole there. Errors where the face would run
/// off an open end of the surface or the loops do not alternate.
fn bands<'m>(s: &AnalyticSurface, winders: &[Lifted<'m>], side: f64) -> Result<Vec<Vec<Trim<'m>>>> {
    let mut axis = None;
    // (level across, keeps the face above, loop trims run the right way).
    let mut rows: Vec<(f64, bool, Vec<Trim<'m>>)> = Vec::new();
    for l in winders {
        let Closure::Winds { axis: a, turns } = l.closure else {
            continue;
        };
        if axis.is_some_and(|x| x != a) {
            return Err(DomainError::Windings("loops wind round both periods"));
        }
        axis = Some(a);
        let turns = if side < 0.0 { -turns } else { turns };
        if turns.abs() != 1 {
            return Err(DomainError::Windings("a loop winds round more than once"));
        }
        let trims: Vec<Trim<'m>> = if side < 0.0 {
            l.trims.iter().rev().map(Trim::reversed).collect()
        } else {
            l.trims.clone()
        };
        let b = 1 - a;
        let samples: Vec<f64> = trims
            .iter()
            .flat_map(|t| t.polyline(s, 8))
            .map(|p| coord(p, b))
            .collect();
        let level = samples.iter().sum::<f64>() / samples.len().max(1) as f64;
        // Running along +a, the left is +b for a = u, −b for a = v.
        let above = if a == 0 { turns > 0 } else { turns < 0 };
        rows.push((level, above, trims));
    }
    let Some(a) = axis else {
        return Ok(Vec::new());
    };
    let b = 1 - a;
    let period_b = if b == 0 { s.u_period() } else { s.v_period() };
    let period_a = if a == 0 { s.u_period() } else { s.v_period() };
    let Some(pa) = period_a else {
        return Err(DomainError::Windings(
            "a loop winds round a parameter with no period",
        ));
    };
    if let Some(pb) = period_b {
        for r in &mut rows {
            r.0 = r.0.rem_euclid(pb);
        }
    }
    rows.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut out = Vec::new();
    let cyclic = period_b.is_some();
    if cyclic {
        // Start at a loop that keeps the face above it; the rest alternate.
        let Some(start) = rows.iter().position(|r| r.1) else {
            return Err(DomainError::Windings(
                "no loop keeps the face on its far side",
            ));
        };
        rows.rotate_left(start);
    }
    let mut k = 0;
    if !cyclic && rows.first().is_some_and(|r| !r.1) {
        // The face runs from the first loop down to the pole below it.
        let Some(low) = s.pole_vs().0.filter(|_| a == 0) else {
            return Err(DomainError::Windings(
                "the face runs off the surface's lower end",
            ));
        };
        out.push(to_pole(s, &rows[0].2, low));
        k = 1;
    }
    while k < rows.len() {
        if !rows[k].1 {
            return Err(DomainError::Windings(
                "two loops in a row keep the face below them",
            ));
        }
        let Some(top) = rows.get(k + 1) else {
            if cyclic {
                return Err(DomainError::Windings(
                    "an odd number of loops round a torus",
                ));
            }
            let Some(high) = s.pole_vs().1.filter(|_| a == 0) else {
                return Err(DomainError::Windings(
                    "the face runs off the surface's upper end",
                ));
            };
            out.push(to_pole(s, &rows[k].2, high));
            break;
        };
        if top.1 {
            return Err(DomainError::Windings(
                "two loops in a row keep the face above them",
            ));
        }
        out.push(band(&rows[k].2, &top.2, a, pa, period_b, s));
        k += 2;
    }
    Ok(out)
}

/// The loop `lower` (keeping the face above it, along axis `a`) and `upper`
/// (keeping it below), joined by a seam from the end of `lower` to the start
/// of `upper` and the same seam a period back from the end of `upper` to the
/// start of `lower`. `upper` is first moved by whole periods so its start is
/// nearest the end of `lower` along `a`, and lies above it along `b`.
fn band<'m>(
    lower: &[Trim<'m>],
    upper: &[Trim<'m>],
    a: usize,
    pa: f64,
    period_b: Option<f64>,
    s: &AnalyticSurface,
) -> Vec<Trim<'m>> {
    let b = 1 - a;
    let (Some(l0), Some(l1)) = (lower.first(), lower.last()) else {
        return Vec::new();
    };
    let (Some(u0), _) = (upper.first(), upper.last()) else {
        return Vec::new();
    };
    let (start, end) = (l0.uv0, l1.uv1);
    let along = ((coord(end, a) - coord(u0.uv0, a)) / pa).round() * pa;
    let across = match period_b {
        Some(pb) => {
            let lvl = |t: &[Trim]| t.iter().map(|x| coord(x.uv0, b)).sum::<f64>() / t.len() as f64;
            let gap = lvl(upper) - lvl(lower);
            -(gap / pb).floor() * pb
        }
        None => 0.0,
    };
    let d = if a == 0 {
        Vector2::new(along, across)
    } else {
        Vector2::new(across, along)
    };
    let upper = shifted(upper, d);
    let (Some(f), Some(g)) = (upper.first(), upper.last()) else {
        return Vec::new();
    };
    let (ustart, uend) = (f.uv0, g.uv1);
    let mut out: Vec<Trim<'m>> = lower.to_vec();
    out.push(synthetic(s, end, ustart, TrimKind::Seam));
    out.extend(upper.iter().cloned());
    out.push(synthetic(s, uend, start, TrimKind::Seam));
    out
}

/// The loop closed at the pole at `v = pole`: seams along `u`-constant lines
/// from its ends to the pole and the pole's segment between them.
fn to_pole<'m>(s: &AnalyticSurface, trims: &[Trim<'m>], pole: f64) -> Vec<Trim<'m>> {
    let (Some(f), Some(g)) = (trims.first(), trims.last()) else {
        return Vec::new();
    };
    let (start, end) = (f.uv0, g.uv1);
    let (pe, ps) = (Vector2::new(end.x, pole), Vector2::new(start.x, pole));
    let mut out = trims.to_vec();
    out.push(synthetic(s, end, pe, TrimKind::Seam));
    out.push(pole_trim(s, pe, ps));
    out.push(synthetic(s, ps, start, TrimKind::Seam));
    out
}

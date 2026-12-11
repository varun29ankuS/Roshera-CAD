use super::*;

// ── Every loop of a planar face, exactly (boolean rebuild slice 1) ──────
//
// A planar face's region is its outer loop less its inner loops. The
// trimming and membership code that came before this read the outer loop
// alone, or flattened the outer and inner loops into one bag of edges and
// chained that bag as ONE polygon (the class-5 defect: a cylinder cut at the
// end of a straight-edged slot came back unsound with its volume going up).
//
// `PlanarBoundary` holds every loop as exact lines and circular arcs (the
// round-2 `ExactEdge2d`) in the face's own plane frame, each edge tagged
// with its loop. A loop is walked by its shared vertices, not by its stored
// orientation flags, which some builders write inconsistently. A point's
// side is decided per loop by the arc-corrected winding number, and the
// face holds the point when an odd number of loops contain it -- so the
// answer does not depend on which way any loop was stored.
//
// An edge that is neither a line, a polyline nor a circular arc (a NURBS or
// an ellipse) is densified into chords and the boundary is marked
// APPROXIMATE: callers that need an exact answer refuse it rather than
// guess. A polyline edge is exact as segments, and flagged too: a polyline
// boundary usually stands in for a curve, and a CIRCLE trimmed against its
// chords would be cut at chord vertices the modelled curve does not have.

/// Where a point lies relative to a planar face's region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PlanarSide {
    /// Strictly inside the face's material.
    Inside,
    /// Outside the outer loop, or inside a hole.
    Outside,
    /// On a boundary edge (within the distance tolerance).
    On,
}

/// One boundary edge of a planar face in the face's 2D frame.
#[derive(Debug, Clone, Copy)]
pub(super) struct PlanarBoundaryEdge {
    /// The edge's exact geometry, oriented in its loop's walk order.
    pub(super) geometry: ExactEdge2d,
    /// 0 for the outer loop, `1 + i` for the face's `i`-th inner loop.
    pub(super) loop_index: usize,
    /// True when the geometry is a chord stand-in for a curve that is not
    /// a line or a circular arc.
    pub(super) approximate: bool,
    /// True when the geometry is one segment of a polyline edge.
    pub(super) from_polyline: bool,
}

/// An orthonormal frame on a plane: `origin`, in-plane axes `u`, `v`, and
/// the unit `normal`.
#[derive(Debug, Clone, Copy)]
pub(super) struct PlaneFrame {
    pub(super) origin: Point3,
    pub(super) u: Vector3,
    pub(super) v: Vector3,
    pub(super) normal: Vector3,
}

impl PlaneFrame {
    /// The frame of a planar face's surface: a `Plane`'s own frame, or for
    /// any other surface that reports itself planar (an extrusion's ruled
    /// side wall), a frame built at its `(0, 0)` point. `None` when the
    /// surface is not planar.
    pub(super) fn of_surface(surface: &dyn Surface, tolerance: &Tolerance) -> Option<PlaneFrame> {
        use crate::primitives::surface::Plane;
        if let Some(plane) = surface.as_any().downcast_ref::<Plane>() {
            return Some(PlaneFrame {
                origin: plane.origin,
                u: plane.u_dir,
                v: plane.v_dir,
                normal: plane.normal,
            });
        }
        if !surface.is_planar(*tolerance) {
            return None;
        }
        let eval = surface.evaluate_full(0.0, 0.0).ok()?;
        let normal = eval.normal.normalize().ok()?;
        let helper = if normal.x.abs() < 0.9 {
            Vector3::X
        } else {
            Vector3::Y
        };
        let u = normal.cross(&helper).normalize().ok()?;
        let v = normal.cross(&u).normalize().ok()?;
        Some(PlaneFrame {
            origin: eval.position,
            u,
            v,
            normal,
        })
    }

    /// `p` in the frame's 2D coordinates.
    pub(super) fn project(&self, p: Point3) -> (f64, f64) {
        let d = p - self.origin;
        (d.dot(&self.u), d.dot(&self.v))
    }

    /// Signed distance of `p` from the plane.
    pub(super) fn height(&self, p: Point3) -> f64 {
        (p - self.origin).dot(&self.normal)
    }
}

/// Every loop of a planar face as exact 2D edges, with a side test.
#[derive(Debug, Clone)]
pub(super) struct PlanarBoundary {
    pub(super) frame: PlaneFrame,
    pub(super) edges: Vec<PlanarBoundaryEdge>,
    loop_count: usize,
}

/// Chords each non-analytic boundary edge is densified into.
const APPROXIMATE_EDGE_CHORDS: usize = 32;

impl PlanarBoundary {
    /// The boundary of `face_id`, or `None` when the face is not planar or
    /// a loop cannot be read (a missing entity, or edges that do not chain
    /// end to end).
    pub(super) fn of_face(
        model: &BRepModel,
        face_id: FaceId,
        tolerance: &Tolerance,
    ) -> Option<PlanarBoundary> {
        let face = model.faces.get(face_id)?;
        let surface = model.surfaces.get(face.surface_id)?;
        let frame = PlaneFrame::of_surface(surface, tolerance)?;
        let mut edges = Vec::new();
        let mut loop_ids = Vec::with_capacity(1 + face.inner_loops.len());
        loop_ids.push(face.outer_loop);
        loop_ids.extend(face.inner_loops.iter().copied());
        for (loop_index, &loop_id) in loop_ids.iter().enumerate() {
            let walk = walk_loop(model, loop_id, tolerance)?;
            for (edge_id, forward) in walk {
                push_edge_2d(model, &frame, edge_id, forward, loop_index, &mut edges)?;
            }
        }
        Some(PlanarBoundary {
            frame,
            edges,
            loop_count: loop_ids.len(),
        })
    }

    /// True when some edge is a chord stand-in for a non-analytic curve.
    pub(super) fn is_approximate(&self) -> bool {
        self.edges.iter().any(|e| e.approximate)
    }

    /// True when some edge is a polyline (exact segments standing in for a
    /// curve the face was modelled with).
    pub(super) fn has_polyline_edge(&self) -> bool {
        self.edges.iter().any(|e| e.from_polyline)
    }

    /// Which side of the face's region `p` (frame coordinates) lies on.
    pub(super) fn side(&self, p: (f64, f64), tolerance: &Tolerance) -> PlanarSide {
        if self.on_boundary(p, tolerance) {
            return PlanarSide::On;
        }
        let containing = self.loops_containing(p).iter().filter(|c| **c).count();
        if containing % 2 == 1 {
            PlanarSide::Inside
        } else {
            PlanarSide::Outside
        }
    }

    /// The face's inner loop (`1 + i` for its `i`-th hole) whose hole holds
    /// `p` strictly -- inside the outer loop and inside that inner loop, off
    /// every edge -- or `None`.
    pub(super) fn hole_containing(&self, p: (f64, f64), tolerance: &Tolerance) -> Option<usize> {
        if self.on_boundary(p, tolerance) {
            return None;
        }
        let inside = self.loops_containing(p);
        if !inside.first().copied().unwrap_or(false) {
            return None;
        }
        inside.iter().skip(1).position(|c| *c).map(|i| i + 1)
    }

    fn on_boundary(&self, p: (f64, f64), tolerance: &Tolerance) -> bool {
        self.edges
            .iter()
            .any(|e| e.geometry.distance(p) <= tolerance.distance())
    }

    /// Per loop: does it contain `p`? A closed loop winds ±2π about the
    /// points it contains and 0 about the rest; |w| > π separates the two
    /// whichever way the loop was walked.
    fn loops_containing(&self, p: (f64, f64)) -> Vec<bool> {
        let mut winding = vec![0.0_f64; self.loop_count];
        for e in &self.edges {
            if let Some(w) = winding.get_mut(e.loop_index) {
                *w += e.geometry.winding_angle(p);
            }
        }
        winding
            .iter()
            .map(|w| w.abs() > std::f64::consts::PI)
            .collect()
    }
}

/// Points along a cut at which `cut_lies_in_a_hole` samples it.
const HOLE_TEST_SAMPLES: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 0.9];

/// True when every sample of `curve` over `[t0, t1]` lies strictly inside
/// ONE pre-existing hole of planar face `boundary` -- the cut bounds void,
/// not the face's material. A cut that crosses a hole's rim has samples on
/// material and is kept.
pub(super) fn cut_lies_in_a_hole(
    boundary: &PlanarBoundary,
    curve: &dyn Curve,
    t0: f64,
    t1: f64,
    tolerance: &Tolerance,
) -> bool {
    let mut hole: Option<usize> = None;
    for s in HOLE_TEST_SAMPLES {
        let Ok(cp) = curve.evaluate(t0 + (t1 - t0) * s) else {
            return false;
        };
        let here = boundary.hole_containing(boundary.frame.project(cp.position), tolerance);
        match (here, hole) {
            (None, _) => return false,
            (Some(h), None) => hole = Some(h),
            (Some(h), Some(prev)) if h != prev => return false,
            _ => {}
        }
    }
    hole.is_some()
}

impl PlanarBoundary {
    /// The boundary of a PLANE face that has at least one hole (the only
    /// faces `cut_lies_in_a_hole` can say anything about), or `None`.
    pub(super) fn of_holed_plane_face(
        model: &BRepModel,
        face_id: FaceId,
        tolerance: &Tolerance,
    ) -> Option<PlanarBoundary> {
        let face = model.faces.get(face_id)?;
        if face.inner_loops.is_empty()
            || model.surfaces.get(face.surface_id)?.surface_type() != SurfaceType::Plane
        {
            return None;
        }
        PlanarBoundary::of_face(model, face_id, tolerance)
    }
}

/// How far off a face's plane, in multiples of the distance tolerance, a
/// point may sit and still be tested against the face -- the band
/// `is_point_in_face` has always used, so a point the boolean computed on
/// the plane is not refused for rounding.
const PLANE_BAND_FACTOR: f64 = 10.0;

/// Whether `p` lies on face `face_id`: inside its region or on its
/// boundary. A planar face is read exactly, by EVERY loop, so a point in
/// one of its holes is off it; any other face (or a planar face with an
/// approximate boundary) goes to `is_point_in_face`.
pub(super) fn point_on_face(
    model: &BRepModel,
    face_id: FaceId,
    p: &Point3,
    tolerance: &Tolerance,
) -> OperationResult<bool> {
    if let Some(boundary) = PlanarBoundary::of_face(model, face_id, tolerance) {
        if !boundary.is_approximate() {
            if boundary.frame.height(*p).abs() > tolerance.distance() * PLANE_BAND_FACTOR {
                return Ok(false);
            }
            let side = boundary.side(boundary.frame.project(*p), tolerance);
            return Ok(side != PlanarSide::Outside);
        }
    }
    if is_point_in_face(model, face_id, p, tolerance)? {
        return Ok(true);
    }
    // A face is a closed set: on one of its edges is on it. The region test
    // reads a point exactly on the rim by the last bit of rounding (a
    // countersink's top rim read off its cone face, so the rim was never cut
    // and the countersink vanished, 2026-12-10); the edges themselves are
    // exact.
    Ok(on_face_edges(model, face_id, p, tolerance))
}

/// Whether `p` lies within the plane band of an edge of face `face_id`,
/// within the edge's own stretch of its curve.
fn on_face_edges(model: &BRepModel, face_id: FaceId, p: &Point3, tolerance: &Tolerance) -> bool {
    let band = tolerance.distance() * PLANE_BAND_FACTOR;
    let Some(face) = model.faces.get(face_id) else {
        return false;
    };
    for loop_id in face.all_loops() {
        let Some(lp) = model.loops.get(loop_id) else {
            continue;
        };
        for &eid in &lp.edges {
            let Some(edge) = model.edges.get(eid) else {
                continue;
            };
            let Some(curve) = model.curves.get(edge.curve_id) else {
                continue;
            };
            let (lo, hi) = curve.bounding_box();
            let outside_box = p.x < lo.x - band
                || p.y < lo.y - band
                || p.z < lo.z - band
                || p.x > hi.x + band
                || p.y > hi.y + band
                || p.z > hi.z + band;
            if outside_box {
                continue;
            }
            let (s0, s1) = (
                edge.param_range.start.min(edge.param_range.end),
                edge.param_range.start.max(edge.param_range.end),
            );
            let slack = (s1 - s0).abs() * 1e-9;
            // A closed carrier's feet may come back one period off the
            // edge's stretch.
            let full = curve.parameter_range();
            let period = match (curve.point_at(full.start), curve.point_at(full.end)) {
                (Ok(a), Ok(b)) if (a - b).magnitude() <= tolerance.distance() => {
                    Some(full.end - full.start)
                }
                _ => None,
            };
            let in_stretch = |t: f64| {
                let within = |t: f64| t >= s0 - slack && t <= s1 + slack;
                within(t) || period.is_some_and(|w| within(t + w) || within(t - w))
            };
            if curve
                .project_point(p, *tolerance)
                .into_iter()
                .any(|(t, q)| (q - *p).magnitude() <= band && in_stretch(t))
            {
                return true;
            }
        }
    }
    false
}

/// The edges of `loop_id` in walk order with the direction each is walked,
/// read off the vertices consecutive edges share (by id, or by position
/// within the distance tolerance). `None` when the loop does not chain.
fn walk_loop(
    model: &BRepModel,
    loop_id: crate::primitives::r#loop::LoopId,
    tolerance: &Tolerance,
) -> Option<Vec<(EdgeId, bool)>> {
    let lp = model.loops.get(loop_id)?;
    let ends: Vec<(VertexId, VertexId)> = lp
        .edges
        .iter()
        .map(|&e| {
            model
                .edges
                .get(e)
                .map(|edge| (edge.start_vertex, edge.end_vertex))
        })
        .collect::<Option<_>>()?;
    let same = |a: VertexId, b: VertexId| -> bool {
        if a == b {
            return true;
        }
        match (model.vertices.get(a), model.vertices.get(b)) {
            (Some(va), Some(vb)) => (va.point() - vb.point()).magnitude() <= tolerance.distance(),
            _ => false,
        }
    };
    match ends.as_slice() {
        [] => None,
        // One edge closes on itself (a full circle).
        [(s, e)] => same(*s, *e).then(|| vec![(lp.edges[0], true)]),
        [(s0, e0), (s1, e1), ..] => {
            let end_shared = same(*e0, *s1) || same(*e0, *e1);
            let start_shared = same(*s0, *s1) || same(*s0, *e1);
            // Walk the first edge toward the vertex it shares with the
            // second; when it shares both (a two-edge loop) its stored
            // orientation picks the way round, which is either way valid.
            let first_forward = match (end_shared, start_shared) {
                (true, false) => true,
                (false, true) => false,
                (true, true) => lp.orientations.first().copied().unwrap_or(true),
                (false, false) => return None,
            };
            let (walk_start, mut cursor) = if first_forward {
                (*s0, *e0)
            } else {
                (*e0, *s0)
            };
            let mut out = Vec::with_capacity(ends.len());
            out.push((lp.edges[0], first_forward));
            for (i, &(s, e)) in ends.iter().enumerate().skip(1) {
                if same(s, cursor) {
                    out.push((lp.edges[i], true));
                    cursor = e;
                } else if same(e, cursor) {
                    out.push((lp.edges[i], false));
                    cursor = s;
                } else {
                    return None;
                }
            }
            same(cursor, walk_start).then_some(out)
        }
    }
}

/// Append `edge_id`, walked `forward` or not, to `out` as exact 2D pieces:
/// one `Seg` for a line, one per segment for a polyline, one `Arc` for a
/// circle or arc, and flagged chords for anything else.
fn push_edge_2d(
    model: &BRepModel,
    frame: &PlaneFrame,
    edge_id: EdgeId,
    forward: bool,
    loop_index: usize,
    out: &mut Vec<PlanarBoundaryEdge>,
) -> Option<()> {
    use crate::primitives::curve::{Arc, Circle, Line, Polyline};
    use std::f64::consts::{PI, TAU};
    let edge = model.edges.get(edge_id)?;
    let (vs, ve) = if forward {
        (edge.start_vertex, edge.end_vertex)
    } else {
        (edge.end_vertex, edge.start_vertex)
    };
    let ps = frame.project(model.vertices.get(vs)?.point());
    let pe = frame.project(model.vertices.get(ve)?.point());
    let curve = model.curves.get(edge.curve_id)?;
    let any = curve.as_any();
    let exact = |geometry: ExactEdge2d| PlanarBoundaryEdge {
        geometry,
        loop_index,
        approximate: false,
        from_polyline: false,
    };
    if any.downcast_ref::<Line>().is_some() {
        out.push(exact(ExactEdge2d::Seg { a: ps, b: pe }));
        return Some(());
    }
    let range = edge.param_range;
    let at_fraction = |f: f64| -> Option<(f64, f64)> {
        let t = range.start + (range.end - range.start) * f;
        curve.evaluate(t).ok().map(|cp| frame.project(cp.position))
    };
    let circular = if let Some(a) = any.downcast_ref::<Arc>() {
        Some((a.center, a.radius))
    } else {
        any.downcast_ref::<Circle>()
            .map(|c| (c.center(), c.radius()))
    };
    if let Some((center3, radius)) = circular {
        let c = frame.project(center3);
        let ang = |q: (f64, f64)| (q.1 - c.1).atan2(q.0 - c.0);
        let a_s = ang(ps);
        // A closed edge has one end; which way it runs comes from a point a
        // quarter of the way along the walk.
        let closed = vs == ve;
        let sweep = if closed {
            let q = at_fraction(if forward { 0.25 } else { 0.75 })?;
            if (ang(q) - a_s).rem_euclid(TAU) < PI {
                TAU
            } else {
                -TAU
            }
        } else {
            let a_e = ang(pe);
            let m = ang(at_fraction(0.5)?);
            let ccw = (a_e - a_s).rem_euclid(TAU);
            if (m - a_s).rem_euclid(TAU) < ccw {
                ccw
            } else {
                ccw - TAU
            }
        };
        out.push(exact(ExactEdge2d::Arc {
            center: c,
            radius,
            start: a_s,
            sweep,
        }));
        return Some(());
    }
    if any.downcast_ref::<Polyline>().is_some() {
        // Only this edge's stretch of a shared polyline carrier; its
        // segments are exact.
        let sub = curve.subcurve(range.start, range.end).ok()?;
        let pl = sub.as_any().downcast_ref::<Polyline>()?;
        let mut pts: Vec<(f64, f64)> = pl.vertices.iter().map(|&p| frame.project(p)).collect();
        if !forward {
            pts.reverse();
        }
        for w in pts.windows(2) {
            out.push(PlanarBoundaryEdge {
                from_polyline: true,
                ..exact(ExactEdge2d::Seg { a: w[0], b: w[1] })
            });
        }
        return Some(());
    }
    // Neither a line, a polyline nor a circular arc: chords, flagged.
    let mut prev = ps;
    for k in 1..=APPROXIMATE_EDGE_CHORDS {
        let f = k as f64 / APPROXIMATE_EDGE_CHORDS as f64;
        let next = if k == APPROXIMATE_EDGE_CHORDS {
            pe
        } else {
            at_fraction(if forward { f } else { 1.0 - f })?
        };
        out.push(PlanarBoundaryEdge {
            geometry: ExactEdge2d::Seg { a: prev, b: next },
            loop_index,
            approximate: true,
            from_polyline: false,
        });
        prev = next;
    }
    Some(())
}

// ── Trimming a cut to a planar face ─────────────────────────────────────

/// What a planar face does to a cutting curve that lies in its plane.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum PlanarTrim {
    /// The face cannot trim this curve exactly: it is not planar, the curve
    /// is not in its plane, or its boundary is approximate. The caller
    /// passes the curve through for this face, as before.
    NotApplicable,
    /// The whole curve lies in the face's closure (a closed curve only).
    Whole,
    /// The parameter intervals of the curve that lie in the face's closure,
    /// in increasing order: `[t0, t1]` on a line (`t` along start → end),
    /// `(start_angle, sweep)` on a circle (its intrinsic angle, sweep > 0).
    /// Empty when the curve misses the face.
    Pieces(Vec<(f64, f64)>),
}

/// The pieces of a cutting LINE that lie in planar face `face_id`'s closure
/// (inside it, or on its boundary).
///
/// The line is noded in closed form against every edge of every loop; each
/// sub-interval between consecutive nodes is classified by its midpoint and
/// kept when that is `Inside` or `On`. Consecutive kept sub-intervals merge,
/// so a convex face gives exactly the interval between the two crossings.
/// A piece running along a boundary edge is `On` and kept: the cut is shared
/// with the partner face, which may need it, and the planar face's own
/// splitter drops cuts that coincide with its boundary.
pub(super) fn trim_line_to_planar_face(
    line: &crate::primitives::curve::Line,
    face_id: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> PlanarTrim {
    let Some(boundary) = PlanarBoundary::of_face(model, face_id, tolerance) else {
        return PlanarTrim::NotApplicable;
    };
    if boundary.is_approximate() {
        return PlanarTrim::NotApplicable;
    }
    let tol = tolerance.distance();
    let frame = &boundary.frame;
    // The cut lies in the face's plane by construction (it is the face's
    // plane meeting the partner surface), so it is projected as it stands:
    // its ends sit up to a million units out, where a 1e-12 tilt between
    // two descriptions of one plane reads as a height above tolerance.
    let a = frame.project(line.start);
    let b = frame.project(line.end);
    let d = (b.0 - a.0, b.1 - a.1);
    let len = d.0.hypot(d.1);
    if len <= tol {
        return PlanarTrim::NotApplicable;
    }
    let dir = (d.0 / len, d.1 / len);
    // Signed distance from the line, and parameter along it.
    let off = |q: (f64, f64)| (q.0 - a.0) * dir.1 - (q.1 - a.1) * dir.0;
    let param = |q: (f64, f64)| ((q.0 - a.0) * dir.0 + (q.1 - a.1) * dir.1) / len;

    let mut nodes: Vec<f64> = vec![0.0, 1.0];
    for e in &boundary.edges {
        match e.geometry {
            ExactEdge2d::Seg { a: p, b: q } => {
                let (dp, dq) = (off(p), off(q));
                if dp.abs() <= tol {
                    nodes.push(param(p));
                }
                if dq.abs() <= tol {
                    nodes.push(param(q));
                }
                if (dp > tol && dq < -tol) || (dp < -tol && dq > tol) {
                    let f = dp / (dp - dq);
                    nodes.push(param((p.0 + (q.0 - p.0) * f, p.1 + (q.1 - p.1) * f)));
                }
            }
            ExactEdge2d::Arc { center, radius, .. } => {
                for end in [e.geometry.at(0.0), e.geometry.at(1.0)] {
                    if off(end).abs() <= tol {
                        nodes.push(param(end));
                    }
                }
                let h = off(center);
                if h.abs() > radius + tol {
                    continue;
                }
                let foot_t = (center.0 - a.0) * dir.0 + (center.1 - a.1) * dir.1;
                let half = (radius * radius - h * h).max(0.0).sqrt();
                // A tangent touch (half ≈ 0) is one node, not two crossings.
                let candidates = if half <= tol {
                    vec![foot_t]
                } else {
                    vec![foot_t - half, foot_t + half]
                };
                for s in candidates {
                    let q = (a.0 + dir.0 * s, a.1 + dir.1 * s);
                    if e.geometry.distance(q) <= tol {
                        nodes.push(s / len);
                    }
                }
            }
        }
    }
    let keep = |t0: f64, t1: f64| -> bool {
        let m = 0.5 * (t0 + t1);
        boundary.side((a.0 + d.0 * m, a.1 + d.1 * m), tolerance) != PlanarSide::Outside
    };
    PlanarTrim::Pieces(kept_intervals(nodes, tol / len, keep))
}

/// The pieces of a cutting CIRCLE that lie in planar face `face_id`'s
/// closure, as arcs `(start, sweep)` in the circle's intrinsic frame (the
/// angle `Circle::evaluate` turns through: `x = (P(0) − C)/r`,
/// `y = (P(¼) − C)/r`). `Whole` when every sub-arc is kept -- the curve is
/// then passed on untouched. See [`trim_line_to_planar_face`] for the
/// noding and keep rules.
pub(super) fn trim_circle_to_planar_face(
    circle: &crate::primitives::curve::Circle,
    face_id: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> PlanarTrim {
    use std::f64::consts::TAU;
    let Some(boundary) = PlanarBoundary::of_face(model, face_id, tolerance) else {
        return PlanarTrim::NotApplicable;
    };
    // A polyline-bounded face (an extruded faceted profile) is refused as
    // the retired circle clipper refused it: the chords stand in for the
    // modelled curve, so the circle passes through and the splitter's own
    // clip and nesting decide what of it lies on the face.
    if boundary.is_approximate() || boundary.has_polyline_edge() {
        return PlanarTrim::NotApplicable;
    }
    let tol = tolerance.distance();
    let r = circle.radius();
    let frame = &boundary.frame;
    let center3 = circle.center();
    // The circle must lie in the plane: centre on it, and tilted so little
    // that no point of the rim leaves it by more than the tolerance.
    if r <= tol
        || frame.height(center3).abs() > tol
        || circle.normal().cross(&frame.normal).magnitude() * r > tol
    {
        return PlanarTrim::NotApplicable;
    }
    let (Ok(p0), Ok(p1)) = (circle.evaluate(0.0), circle.evaluate(0.25)) else {
        return PlanarTrim::NotApplicable;
    };
    let x3 = (p0.position - center3) * (1.0 / r);
    let y3 = (p1.position - center3) * (1.0 / r);
    let c = frame.project(center3);
    let xa = (x3.dot(&frame.u), x3.dot(&frame.v));
    let ya = (y3.dot(&frame.u), y3.dot(&frame.v));
    let point_at = |th: f64| {
        let (cs, sn) = (th.cos(), th.sin());
        (
            c.0 + r * (cs * xa.0 + sn * ya.0),
            c.1 + r * (cs * xa.1 + sn * ya.1),
        )
    };
    let angle_of = |q: (f64, f64)| {
        let w = (q.0 - c.0, q.1 - c.1);
        (w.0 * ya.0 + w.1 * ya.1)
            .atan2(w.0 * xa.0 + w.1 * xa.1)
            .rem_euclid(TAU)
    };
    let on_circle = |q: (f64, f64)| ((q.0 - c.0).hypot(q.1 - c.1) - r).abs() <= tol;

    let mut nodes: Vec<f64> = Vec::new();
    for e in &boundary.edges {
        for end in [e.geometry.at(0.0), e.geometry.at(1.0)] {
            if on_circle(end) {
                nodes.push(angle_of(end));
            }
        }
        let points: Vec<(f64, f64)> = match e.geometry {
            ExactEdge2d::Seg { a, b } => {
                let d = (b.0 - a.0, b.1 - a.1);
                let l = d.0.hypot(d.1);
                if l <= tol {
                    continue;
                }
                let u = (d.0 / l, d.1 / l);
                let along = (c.0 - a.0) * u.0 + (c.1 - a.1) * u.1;
                let foot = (a.0 + u.0 * along, a.1 + u.1 * along);
                let h = (c.0 - foot.0).hypot(c.1 - foot.1);
                if h > r + tol {
                    continue;
                }
                let half = (r * r - h * h).max(0.0).sqrt();
                if half <= tol {
                    vec![foot]
                } else {
                    vec![
                        (foot.0 - u.0 * half, foot.1 - u.1 * half),
                        (foot.0 + u.0 * half, foot.1 + u.1 * half),
                    ]
                }
            }
            ExactEdge2d::Arc {
                center: c2,
                radius: r2,
                ..
            } => {
                let dd = (c2.0 - c.0).hypot(c2.1 - c.1);
                if dd <= tol && (r - r2).abs() <= tol {
                    // Co-circular: the edge's ends (taken above) bound the
                    // shared stretch, which classifies `On`.
                    continue;
                }
                if dd <= tol || dd > r + r2 + tol || dd < (r - r2).abs() - tol {
                    continue;
                }
                let u = ((c2.0 - c.0) / dd, (c2.1 - c.1) / dd);
                let along = (dd * dd + r * r - r2 * r2) / (2.0 * dd);
                let half = (r * r - along * along).max(0.0).sqrt();
                let base = (c.0 + u.0 * along, c.1 + u.1 * along);
                if half <= tol {
                    vec![base]
                } else {
                    vec![
                        (base.0 - u.1 * half, base.1 + u.0 * half),
                        (base.0 + u.1 * half, base.1 - u.0 * half),
                    ]
                }
            }
        };
        for q in points {
            if e.geometry.distance(q) <= tol {
                nodes.push(angle_of(q));
            }
        }
    }

    let eps = tol / r;
    let keep = |t0: f64, t1: f64| -> bool {
        boundary.side(point_at(0.5 * (t0 + t1)), tolerance) != PlanarSide::Outside
    };
    nodes.sort_by(|p, q| p.partial_cmp(q).unwrap_or(std::cmp::Ordering::Equal));
    nodes.dedup_by(|p, q| (*p - *q).abs() <= eps);
    if let (Some(&first), Some(&last)) = (nodes.first(), nodes.last()) {
        if nodes.len() > 1 && first + TAU - last <= eps {
            nodes.pop();
        }
    }
    if nodes.is_empty() {
        return if keep(0.0, 0.0) {
            PlanarTrim::Whole
        } else {
            PlanarTrim::Pieces(Vec::new())
        };
    }
    // Sub-arcs between consecutive nodes, the last one wrapping past 2π.
    let k = nodes.len();
    let windows: Vec<(f64, f64)> = (0..k)
        .map(|i| {
            let t0 = nodes[i];
            let t1 = if i + 1 < k {
                nodes[i + 1]
            } else {
                nodes[0] + TAU
            };
            (t0, t1)
        })
        .collect();
    // Each window: too short to matter (None), kept, or dropped.
    let verdicts: Vec<Option<bool>> = windows
        .iter()
        .map(|&(t0, t1)| (t1 - t0 > eps).then(|| keep(t0, t1)))
        .collect();
    let Some(first_dropped) = verdicts.iter().position(|v| *v == Some(false)) else {
        return if verdicts.contains(&Some(true)) {
            PlanarTrim::Whole
        } else {
            PlanarTrim::Pieces(Vec::new())
        };
    };
    // Walk once round starting just after a dropped window, merging runs of
    // kept windows into arcs. Windows at or before `first_dropped` come
    // round a second time, so their angles move up by 2π and every run
    // stays increasing.
    let mut arcs: Vec<(f64, f64)> = Vec::new();
    let mut run: Option<(f64, f64)> = None;
    for step in 1..=k {
        let i = (first_dropped + step) % k;
        let shift = if i <= first_dropped { TAU } else { 0.0 };
        let (t0, t1) = (windows[i].0 + shift, windows[i].1 + shift);
        match verdicts[i] {
            Some(true) => {
                run = Some(match run {
                    Some((s, _)) => (s, t1),
                    None => (t0, t1),
                });
            }
            Some(false) => {
                if let Some((s, e)) = run.take() {
                    arcs.push((s.rem_euclid(TAU), e - s));
                }
            }
            None => {}
        }
    }
    if let Some((s, e)) = run {
        arcs.push((s.rem_euclid(TAU), e - s));
    }
    arcs.retain(|&(_, sweep)| sweep > eps);
    PlanarTrim::Pieces(arcs)
}

/// Sorted, de-duplicated nodes in `[0, 1]` → the maximal intervals whose
/// sub-intervals `keep` accepts. Sub-intervals no longer than `eps` neither
/// keep nor break a run.
fn kept_intervals(
    mut nodes: Vec<f64>,
    eps: f64,
    keep: impl Fn(f64, f64) -> bool,
) -> Vec<(f64, f64)> {
    nodes.retain(|t| (0.0..=1.0).contains(t));
    nodes.sort_by(|p, q| p.partial_cmp(q).unwrap_or(std::cmp::Ordering::Equal));
    nodes.dedup_by(|p, q| (*p - *q).abs() <= eps);
    let mut out: Vec<(f64, f64)> = Vec::new();
    let mut run: Option<(f64, f64)> = None;
    for w in nodes.windows(2) {
        let (t0, t1) = (w[0], w[1]);
        if t1 - t0 <= eps {
            continue;
        }
        if keep(t0, t1) {
            run = Some(match run {
                Some((s, _)) => (s, t1),
                None => (t0, t1),
            });
        } else if let Some(r) = run.take() {
            out.push(r);
        }
    }
    if let Some(r) = run {
        out.push(r);
    }
    out
}

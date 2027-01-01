//! Geometric-validity checks the *topological* B-Rep validator cannot make.
//!
//! `validate_model_enhanced` and `brep_integrity` verify TOPOLOGY — loops close,
//! every edge is shared by exactly two faces, the Euler relation holds. None of
//! that sees GEOMETRY: a solid can satisfy every topological invariant while a
//! face is geometrically self-overlapping. That is exactly the
//! chamfer-crosses-fillet failure (#70): chamfering an edge that cuts through an
//! existing fillet leaves a planar end-face whose boundary loop carries the
//! fillet's arc, and that arc bulges *past* the new chamfer edge — so the face's
//! own boundary self-intersects. Topologically the solid is pristine; it just
//! isn't a real solid, and the only place it surfaces today is a silent
//! tessellation hole.
//!
//! [`self_overlapping_planar_faces`] catches that class directly, so an operation
//! can reject a self-overlapping result instead of emitting it. It is restricted
//! to PLANAR faces: a planar face's boundary must project to a simple polygon in
//! its own plane, so a projected self-intersection is an unambiguous defect.
//! Curved faces are skipped — projecting a curved boundary to a single plane can
//! cross without the surface itself self-overlapping, which would false-positive.

use crate::math::{Point3, Vector3};
use crate::operations::boolean_general::cci::curve_curve;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;

/// Boundary samples emitted per *curved* loop edge when building the projected
/// polygon. A straight edge contributes a single sample (its start); only curved
/// edges need densifying to expose a bulge that crosses a neighbour.
const CURVED_SAMPLES: usize = 16;

/// A curved boundary edge's chords are halved until each lies within this
/// distance of the curve (mm)...
const SAGITTA_TOL: f64 = 1e-5;

/// ...or this many halvings deep (2^14 per initial chord at most).
const SUBDIVISION_DEPTH: usize = 14;

/// The planar faces of `solid` whose outer boundary loop is geometrically
/// self-intersecting (two non-adjacent boundary segments properly cross when the
/// loop is projected into the face's own plane). An empty result means every
/// planar face is a simple region — the geometric-validity precondition for a
/// real solid. A non-empty result is a self-overlapping solid that is
/// nonetheless topologically clean (the #70 class).
pub fn self_overlapping_planar_faces(model: &BRepModel, solid_id: SolidId) -> Vec<FaceId> {
    let mut bad = Vec::new();
    let Some(solid) = model.solids.get(solid_id) else {
        return bad;
    };
    let mut shells = vec![solid.outer_shell];
    shells.extend(solid.inner_shells.iter().copied());
    shells.extend(solid.peer_shells.iter().copied());
    for sh in shells {
        let Some(shell) = model.shells.get(sh) else {
            continue;
        };
        for &fid in &shell.faces {
            if planar_face_self_intersects(model, fid) {
                bad.push(fid);
            }
        }
    }
    bad
}

/// Is `face` planar (a `Plane` surface)?
fn is_planar_face(model: &BRepModel, face: &crate::primitives::face::Face) -> bool {
    model
        .surfaces
        .get(face.surface_id)
        .map(|s| s.type_name() == "Plane")
        .unwrap_or(false)
}

/// Is `edge`'s curve a straight line?
fn is_line_edge(model: &BRepModel, edge: &crate::primitives::edge::Edge) -> bool {
    model
        .curves
        .get(edge.curve_id)
        .map(|c| c.type_name() == "Line")
        .unwrap_or(false)
}

/// The widest a vertex's tolerance zone is taken to be (mm): the importer's
/// ceiling for a tolerant edge (`EDGE_GAP_ACCEPT_CEILING` in the STEP
/// reader). A vertex or edge claiming more is held to this.
pub const TOLERANT_VERTEX_CEILING: f64 = 0.05;

/// Most crossings of one outline looked at before it is simply called
/// self-overlapping.
const MAX_CROSSINGS_EXAMINED: usize = 64;

/// Two consecutive edges of a planar face's loop crossing each other on
/// their way to the vertex they share, without ever getting further apart
/// than that vertex's tolerance zone. Between the crossing and the vertex
/// the two curves run on the wrong sides of each other; how far apart they
/// get there -- the DEPTH of the overlap -- is what the tolerance speaks to.
/// Within the zone the two curves' order is not defined: the vertex is where
/// they meet, to that tolerance, so this is the vertex, not an overlap of
/// the face. It is never silent: the validator reports each one.
///
/// The depth, not how far ALONG the edges the crossing sits. Two edges that
/// meet at a needle-sharp corner cross at their end mismatch divided by the
/// corner's angle: a mismatch of 0.0006 mm at a corner of half a degree
/// puts the crossing 0.07 mm up the needle, while the curves are never more
/// than that 0.0006 mm apart (CADGenBench part 211, whose file declares its
/// geometry uncertain to 0.02 mm).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TolerantVertexCrossing {
    pub face: FaceId,
    pub vertex: crate::primitives::vertex::VertexId,
    /// The depth of the overlap: the furthest the two edges get from each
    /// other between where they cross and where they end at the vertex
    /// (mm).
    pub depth: f64,
    /// The zone it was judged against: the largest tolerance carried by the
    /// vertex and the two edges, held to [`TOLERANT_VERTEX_CEILING`].
    pub tolerance: f64,
}

/// What a planar face's outer loop does when walked: whether it overlaps
/// itself, and the crossings that are only a tolerant vertex.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlanarOutlineFinding {
    /// Two parts of the boundary pass through each other where no vertex
    /// tolerance accounts for it.
    pub self_overlaps: bool,
    /// Crossings of consecutive edges inside their shared vertex's zone.
    pub at_tolerant_vertices: Vec<TolerantVertexCrossing>,
}

/// Whether planar face `fid`'s outer loop crosses itself (its boundary sampled
/// in loop order, curves followed to within `SAGITTA_TOL`). The per-face test
/// behind [`self_overlapping_planar_faces`]. A crossing of two consecutive
/// edges inside their shared vertex's tolerance zone is not counted (see
/// [`planar_face_outline`]).
pub fn planar_face_self_intersects(model: &BRepModel, fid: FaceId) -> bool {
    planar_face_outline(model, fid).self_overlaps
}

/// The crossings of planar face `fid`'s outline that are only a tolerant
/// vertex: consecutive edges, no deeper than the zone. Empty for an exact
/// face.
pub fn tolerant_vertex_crossings(model: &BRepModel, fid: FaceId) -> Vec<TolerantVertexCrossing> {
    planar_face_outline(model, fid).at_tolerant_vertices
}

/// One sample of a loop's outline: the point, the loop edge it is on, and
/// whether it is that edge's own END (the segment leaving it is then the
/// JOINT to the next edge's start, not part of the edge).
#[derive(Clone, Copy)]
struct OutlinePoint {
    point: Point3,
    edge: usize,
    is_end: bool,
}

/// Walk planar face `fid`'s outer loop and judge its outline.
///
/// Where one edge's curve ends a hair from where the next one's starts, the
/// outline has to be closed there somehow, and there are two honest ways:
///
/// * the established one: each edge is followed up to where the NEXT edge
///   starts, so the arriving edge's last chord is bent onto its neighbour;
/// * each edge is followed along ITS OWN curve to its own end, and the step
///   to the next edge's start is a segment of its own, the joint at their
///   vertex.
///
/// On an exact model the two are the same outline. On a tolerant one each
/// can show a crossing the other does not: the first swings a straight edge
/// whose neighbour begins 23 micrometres off its end along its whole length,
/// across a third edge 0.07 mm from the far corner (CADGenBench part 201);
/// the second keeps two edges that leave a needle-sharp corner a micrometre
/// apart running through each other for 0.06 mm (part 250). A crossing that
/// appears only under one way of closing a joint is that joint, not the
/// face. So the established outline is judged first and, if it does not
/// cross, the face is simple, as it always was. Only if it crosses is the
/// second outline judged, and the face overlaps itself only if that one
/// does too.
///
/// In the second outline two segments that properly cross are an overlap,
/// with one exception: both belong to two CONSECUTIVE edges (or the joint
/// between them) and, from where they cross to where they end at the vertex
/// those edges share, the two never get further apart than that vertex's
/// tolerance zone ([`TolerantVertexCrossing`]: the overlap's depth, not how
/// far along the edges the crossing is). The zone is the largest tolerance
/// the vertex and the two edges carry, never more than
/// [`TOLERANT_VERTEX_CEILING`]. Edges that are not neighbours, an edge
/// crossing itself, and any overlap deeper than the zone are overlaps.
pub fn planar_face_outline(model: &BRepModel, fid: FaceId) -> PlanarOutlineFinding {
    let established = planar_face_outline_closed(model, fid, JointClosing::OntoNextStart);
    if !established.self_overlaps {
        return PlanarOutlineFinding::default();
    }
    planar_face_outline_closed(model, fid, JointClosing::OwnEnds)
}

/// The two ways the sampled outline of a loop is closed where one edge's
/// curve ends a hair from where the next one's starts (see
/// [`planar_face_outline`], which judges the first and then, only if it
/// crosses, the second).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JointClosing {
    /// Each edge is followed up to where the NEXT edge starts. Any crossing
    /// is an overlap.
    OntoNextStart,
    /// Each edge is followed to its own end and the step to the next edge's
    /// start is a segment of its own. Judged with the tolerant-vertex rule.
    OwnEnds,
}

/// [`planar_face_outline`] under ONE way of closing the joints, on its own.
/// The verdict on a face is [`planar_face_outline`]'s; this is the single
/// reading it is built from, exposed so each can be examined and tested.
pub fn planar_face_outline_closed(
    model: &BRepModel,
    fid: FaceId,
    closing: JointClosing,
) -> PlanarOutlineFinding {
    let own_ends = closing == JointClosing::OwnEnds;
    let mut finding = PlanarOutlineFinding::default();
    let Some(face) = model.faces.get(fid) else {
        return finding;
    };
    if !is_planar_face(model, face) {
        return finding;
    }
    let Some(lp) = model.loops.get(face.outer_loop) else {
        return finding;
    };

    let mut pts: Vec<OutlinePoint> = Vec::with_capacity(lp.edges.len() * 2);
    for (i, &eid) in lp.edges.iter().enumerate() {
        let fwd = lp.orientations.get(i).copied().unwrap_or(true);
        let Some(edge) = model.edges.get(eid) else {
            continue;
        };
        let at = |s: f64| {
            edge.evaluate(if fwd { s } else { 1.0 - s }, &model.curves)
                .ok()
        };
        let body = |point: Point3| OutlinePoint {
            point,
            edge: i,
            is_end: false,
        };
        if is_line_edge(model, edge) {
            if let Some(p) = at(0.0) {
                pts.push(body(p));
            }
        } else {
            // A curved edge is followed until each chord lies within
            // SAGITTA_TOL of the curve. A fixed 16 chords made two curves that
            // meet at a shallow angle cross in the CHORD polygon although the
            // curves themselves do not (CADGenBench parts 131, 134, 249: a
            // false "self-overlaps" on a planar face).
            for j in 0..CURVED_SAMPLES {
                let (s0, s1) = (
                    j as f64 / CURVED_SAMPLES as f64,
                    (j + 1) as f64 / CURVED_SAMPLES as f64,
                );
                let (Some(p0), Some(p1)) = (at(s0), at(s1)) else {
                    continue;
                };
                pts.push(body(p0));
                // Depth-first subdivision of [s0, s1], emitting interior points
                // in order.
                let mut stack = vec![(s0, p0, s1, p1, 0usize)];
                let mut interior: Vec<(f64, Point3)> = Vec::new();
                while let Some((a, pa, b, pb, depth)) = stack.pop() {
                    let m = 0.5 * (a + b);
                    let Some(pm) = at(m) else {
                        continue;
                    };
                    let mid = Point3::new(
                        0.5 * (pa.x + pb.x),
                        0.5 * (pa.y + pb.y),
                        0.5 * (pa.z + pb.z),
                    );
                    if depth < SUBDIVISION_DEPTH && (pm - mid).magnitude() > SAGITTA_TOL {
                        stack.push((a, pa, m, pm, depth + 1));
                        stack.push((m, pm, b, pb, depth + 1));
                        interior.push((m, pm));
                    }
                }
                interior.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
                pts.extend(interior.into_iter().map(|(_, p)| body(p)));
            }
        }
        // The edge's own end; the segment from it is the joint.
        if let Some(p) = at(1.0).filter(|_| own_ends) {
            pts.push(OutlinePoint {
                point: p,
                edge: i,
                is_end: true,
            });
        }
    }
    let m = pts.len();
    if m < 4 {
        return finding; // a triangle (or less) cannot self-intersect
    }

    let ring: Vec<Point3> = pts.iter().map(|p| p.point).collect();
    // Projected along the face's own plane. (The outline's best-fit normal
    // was used here, and a symmetric bow-tie has none -- its two lobes
    // cancel -- so the plainest self-overlap of all was passed as "nothing
    // to project".) The best-fit normal remains the fallback.
    let plane_normal = model
        .surfaces
        .get(face.surface_id)
        .and_then(|s| s.normal_at(0.0, 0.0).ok())
        .and_then(|n| n.normalize().ok());
    let Some(normal) = plane_normal.or_else(|| newell_normal(&ring)) else {
        return finding; // degenerate / collinear — nothing to project
    };
    let (u_axis, v_axis) = plane_axes(normal);
    let origin = ring[0];
    let p2d: Vec<(f64, f64)> = ring
        .iter()
        .map(|p| {
            let r = *p - origin;
            (r.dot(&u_axis), r.dot(&v_axis))
        })
        .collect();

    // Whether two edges' chords alone cross is read once from their curves,
    // however many of their chords do: two arcs a hundredth of a micrometre
    // apart cross in their chords from end to end.
    let mut chords_only = std::collections::HashMap::new();
    let mut counts = |i: usize, j: usize| {
        let (a, b): (&OutlinePoint, &OutlinePoint) = (&pts[i], &pts[j]);
        if !own_ends || a.is_end || b.is_end {
            return true;
        }
        !*chords_only
            .entry((a.edge.min(b.edge), a.edge.max(b.edge)))
            .or_insert_with(|| only_the_chords_cross(model, lp, a, b, normal))
    };
    let crossings = polygon_crossings(&p2d, MAX_CROSSINGS_EXAMINED, &mut counts);
    if crossings.len() >= MAX_CROSSINGS_EXAMINED {
        finding.self_overlaps = true;
        return finding;
    }
    let edges_in_loop = lp.edges.len();
    for (a, b) in crossings {
        let excused = if own_ends {
            crossing_at_tolerant_vertex(model, fid, lp, &pts, &p2d, a, b, edges_in_loop)
        } else {
            None
        };
        match excused {
            Some(excused) => finding.at_tolerant_vertices.push(excused),
            None => finding.self_overlaps = true,
        }
    }
    if finding.self_overlaps {
        // An overlapping face is reported as that; the vertex crossings on
        // it are not a separate finding.
        finding.at_tolerant_vertices.clear();
    }
    finding
}

/// Whether the edges two crossing outline segments lie on meet nowhere but at
/// a vertex they share, so that only their chords cross: in the tip of a
/// crescent half a micrometre wide two arcs run nearer each other than their
/// chords stand off them. Read from the curves: the meetings of lines and
/// conics are found in closed form, and of any other pair one is looked at all
/// along for the side of the other it is on ([`keeps_to_one_side`]). An edge
/// with itself is left to its chords.
fn only_the_chords_cross(
    model: &BRepModel,
    lp: &crate::primitives::r#loop::Loop,
    a: &OutlinePoint,
    b: &OutlinePoint,
    normal: Vector3,
) -> bool {
    if a.is_end || b.is_end || a.edge == b.edge {
        return false;
    }
    let read = |i: usize| {
        let edge = model.edges.get(*lp.edges.get(i)?)?;
        let curve = model.curves.get(edge.curve_id)?;
        let closed_form = matches!(curve.type_name(), "Line" | "Arc" | "Circle" | "Ellipse");
        let (s, t) = (edge.param_range.start, edge.param_range.end);
        Some((edge, curve, (s.min(t), s.max(t)), closed_form))
    };
    let (Some((ea, ca, ra, one)), Some((eb, cb, rb, other))) = (read(a.edge), read(b.edge)) else {
        return false;
    };
    if !(one && other) {
        return keeps_to_one_side(model, [ea, eb], normal);
    }
    let Ok(meet) = curve_curve(ca, ra, cb, rb) else {
        return false;
    };
    let shared: Vec<_> = [ea.start_vertex, ea.end_vertex]
        .into_iter()
        .filter(|v| [eb.start_vertex, eb.end_vertex].contains(v))
        .filter_map(|v| model.vertices.get(v))
        .collect();
    let near = model.tolerance().distance();
    let at_a_vertex = |p: Point3| shared.iter().any(|v| v.point().distance(&p) <= near);
    meet.overlaps.is_empty() && meet.hits.iter().all(|h| at_a_vertex(h.point))
}

/// Whether the first of two edges that share one vertex is on one side of the
/// second all along, in the plane square to `normal`. A section that leaves a
/// rim bending as the rim does runs on beside it so closely that their chords
/// cross, though the two part from the vertex on.
fn keeps_to_one_side(
    model: &BRepModel,
    [one, other]: [&crate::primitives::edge::Edge; 2],
    normal: Vector3,
) -> bool {
    const LOOKS: usize = 256;
    let ends = [other.start_vertex, other.end_vertex];
    let from_start = match [one.start_vertex, one.end_vertex].map(|v| ends.contains(&v)) {
        [true, false] => true,
        [false, true] => false,
        _ => return false,
    };
    let Some(curve) = model.curves.get(other.curve_id) else {
        return false;
    };
    let tol = model.tolerance();
    let mut sides = [false; 2];
    for i in 1..=LOOKS {
        // Closest together by the vertex, where the two are.
        let f = (i as f64 / LOOKS as f64).powi(2);
        let f = if from_start { f } else { 1.0 - f };
        let Ok(p) = one.evaluate(f, &model.curves) else {
            return false;
        };
        let Ok((at, near)) = curve.closest_point(&p, tol) else {
            return false;
        };
        // Past where the other ends, it is on neither side of it.
        let along = other.curve_to_edge_parameter(at);
        if !(along > 0.0 && along < 1.0) {
            continue;
        }
        let Ok(way) = curve.tangent_at(at) else {
            return false;
        };
        let off = p - near;
        if off.magnitude() > tol.distance() {
            sides[usize::from(way.cross(&off).dot(&normal) > 0.0)] = true;
        }
    }
    sides[0] != sides[1]
}

/// If outline segments `a` and `b` (each named by its first point) belong
/// to two consecutive loop edges and the overlap between their crossing and
/// the vertex those edges share is no deeper than that vertex's tolerance
/// zone, that crossing; `None` when it is an overlap.
#[allow(clippy::too_many_arguments)]
fn crossing_at_tolerant_vertex(
    model: &BRepModel,
    fid: FaceId,
    lp: &crate::primitives::r#loop::Loop,
    pts: &[OutlinePoint],
    p2d: &[(f64, f64)],
    a: usize,
    b: usize,
    edges_in_loop: usize,
) -> Option<TolerantVertexCrossing> {
    let m = pts.len();
    let (pa, pb) = (pts[a], pts[b]);
    // Where the two segments cross, on segment `a`.
    let (a0, a1, b0, b1) = (p2d[a], p2d[(a + 1) % m], p2d[b], p2d[(b + 1) % m]);
    let denom = (a1.0 - a0.0) * (b1.1 - b0.1) - (a1.1 - a0.1) * (b1.0 - b0.0);
    if denom == 0.0 {
        return None;
    }
    let t = ((b0.0 - a0.0) * (b1.1 - b0.1) - (b0.1 - a0.1) * (b1.0 - b0.0)) / denom;
    let t = t.clamp(0.0, 1.0);
    let crossing = (a0.0 + (a1.0 - a0.0) * t, a0.1 + (a1.1 - a0.1) * t);

    // The joints the pair could be about: joint k lies between loop edge k
    // and loop edge k + 1, and holds edge k's body, the joint segment after
    // it, and edge k + 1's body.
    let in_joint =
        |p: OutlinePoint, k: usize| p.edge == k || (p.edge == (k + 1) % edges_in_loop && !p.is_end);
    let candidates = [pa.edge, pb.edge];
    for &k in &candidates {
        for k in [k, (k + edges_in_loop - 1) % edges_in_loop] {
            if !(in_joint(pa, k) && in_joint(pb, k)) {
                continue;
            }
            // Not one edge's body crossing itself.
            if pa.edge == pb.edge && !pa.is_end && !pb.is_end {
                continue;
            }
            let fwd = lp.orientations.get(k).copied().unwrap_or(true);
            let next = (k + 1) % edges_in_loop;
            let (Some(edge), Some(next_edge)) = (
                model.edges.get(*lp.edges.get(k)?),
                model.edges.get(*lp.edges.get(next)?),
            ) else {
                continue;
            };
            let vertex_id = if fwd {
                edge.end_vertex
            } else {
                edge.start_vertex
            };
            let Some(vertex) = model.vertices.get(vertex_id) else {
                continue;
            };
            let finite = |x: f64| if x.is_finite() { x } else { 0.0 };
            let zone = finite(vertex.tolerance)
                .max(finite(edge.tolerance))
                .max(finite(next_edge.tolerance))
                .min(TOLERANT_VERTEX_CEILING);
            let depth = overlap_depth(pts, p2d, a, b, k, crossing);
            if depth <= zone {
                return Some(TolerantVertexCrossing {
                    face: fid,
                    vertex: vertex_id,
                    depth,
                    tolerance: zone,
                });
            }
        }
    }
    None
}

/// How deep two consecutive loop edges overlap between the point where
/// outline segments `a` and `b` cross (`crossing`) and joint `k`, the end
/// of loop edge `k` and start of the next: the furthest either edge gets
/// from the other over that stretch.
///
/// From the crossing the outline runs along the arriving edge to its end,
/// steps across the joint, and comes back along the leaving edge to the
/// crossing: a closed sliver. Its two sides are the arriving side (the
/// crossing, then the samples of edge `k` after it) and the leaving side
/// (the samples of the next edge up to the crossing, then the crossing);
/// the depth is the greatest distance from a point of either side to the
/// other side.
fn overlap_depth(
    pts: &[OutlinePoint],
    p2d: &[(f64, f64)],
    a: usize,
    b: usize,
    k: usize,
    crossing: (f64, f64),
) -> f64 {
    let m = pts.len();
    // The segment on the arriving edge comes first along the outline; the
    // sliver is the outline from the point after it to the first point of
    // the other segment (round the end of the list if the joint is there).
    let arriving = |i: usize| pts[i].edge == k;
    let (first, second) = match (arriving(a), arriving(b)) {
        (true, false) => (a, b),
        (false, true) => (b, a),
        _ => (a.min(b), a.max(b)),
    };
    let (mut arriving_side, mut leaving_side) = (vec![crossing], Vec::new());
    let mut i = (first + 1) % m;
    loop {
        if arriving(i) {
            arriving_side.push(p2d[i]);
        } else {
            leaving_side.push(p2d[i]);
        }
        if i == second {
            break;
        }
        i = (i + 1) % m;
    }
    leaving_side.push(crossing);
    let to_polyline = |p: (f64, f64), line: &[(f64, f64)]| -> f64 {
        if line.len() == 1 {
            return (p.0 - line[0].0).hypot(p.1 - line[0].1);
        }
        line.windows(2)
            .map(|w| point_segment_distance_2d(p, w[0], w[1]))
            .fold(f64::INFINITY, f64::min)
    };
    let one_way = |from: &[(f64, f64)], to: &[(f64, f64)]| -> f64 {
        from.iter().map(|&p| to_polyline(p, to)).fold(0.0, f64::max)
    };
    one_way(&arriving_side, &leaving_side).max(one_way(&leaving_side, &arriving_side))
}

/// The distance from `p` to the segment `a`-`b` in the plane.
fn point_segment_distance_2d(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq > 0.0 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.0 - (a.0 + dx * t)).hypot(p.1 - (a.1 + dy * t))
}

/// Newell's best-fit normal of a 3D point ring; `None` if degenerate.
fn newell_normal(pts: &[Point3]) -> Option<Vector3> {
    let n = pts.len();
    let mut nx = 0.0;
    let mut ny = 0.0;
    let mut nz = 0.0;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        nx += (a.y - b.y) * (a.z + b.z);
        ny += (a.z - b.z) * (a.x + b.x);
        nz += (a.x - b.x) * (a.y + b.y);
    }
    Vector3::new(nx, ny, nz).normalize().ok()
}

/// Orthonormal (u, v) spanning the plane with the given `normal`.
fn plane_axes(normal: Vector3) -> (Vector3, Vector3) {
    // Pick a seed axis least parallel to the normal.
    let seed = if normal.x.abs() <= normal.y.abs() && normal.x.abs() <= normal.z.abs() {
        Vector3::new(1.0, 0.0, 0.0)
    } else if normal.y.abs() <= normal.z.abs() {
        Vector3::new(0.0, 1.0, 0.0)
    } else {
        Vector3::new(0.0, 0.0, 1.0)
    };
    let u = normal
        .cross(&seed)
        .normalize()
        .unwrap_or(Vector3::new(1.0, 0.0, 0.0));
    let v = normal.cross(&u);
    (u, v)
}

/// Twice the signed area of triangle (a, b, c) — the 2D orientation test.
fn cross2(a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> f64 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

/// Do open segments `p1p2` and `p3p4` PROPERLY cross (interior intersection,
/// strictly opposite orientations on both)? Endpoint touches are not crossings.
fn segments_properly_cross(p1: (f64, f64), p2: (f64, f64), p3: (f64, f64), p4: (f64, f64)) -> bool {
    const EPS: f64 = 1e-9;
    let d1 = cross2(p3, p4, p1);
    let d2 = cross2(p3, p4, p2);
    let d3 = cross2(p1, p2, p3);
    let d4 = cross2(p1, p2, p4);
    let opposite = |a: f64, b: f64| (a > EPS && b < -EPS) || (a < -EPS && b > EPS);
    opposite(d1, d2) && opposite(d3, d4)
}

/// Does the closed polygon `p2d` (implicitly closed last→first) have any two
/// non-adjacent edges that properly cross?
#[cfg(test)]
fn polygon_has_crossing(p2d: &[(f64, f64)]) -> bool {
    !polygon_crossings(p2d, 1, &mut |_, _| true).is_empty()
}

/// The pairs of non-adjacent edges of the closed polygon `p2d` (implicitly
/// closed last→first) that properly cross, each edge named by its first
/// point's index, in order of `(i, j)`; at most `most` of them. Where there
/// are `most` or more, which `most` come back is not defined.
/// Only pairs `counts` says yes to are counted.
///
/// Two segments that properly cross have boxes that meet, so only pairs
/// whose boxes share a cell of a grid are tested. A curved edge of a part
/// metres across is followed to 1e-5 mm in up to 2^18 segments, and every
/// pair of those was tested: 3.4e10 tests for one cap of a 37 m cylinder,
/// which stalled every validation of it.
fn polygon_crossings(
    p2d: &[(f64, f64)],
    most: usize,
    counts: &mut dyn FnMut(usize, usize) -> bool,
) -> Vec<(usize, usize)> {
    let m = p2d.len();
    let adjacent = |i: usize, j: usize| j == i + 1 || (i == 0 && j == m - 1);
    let seg = |i: usize| (p2d[i], p2d[(i + 1) % m]);
    let mut found = Vec::new();
    // Few segments: every pair.
    const FEW: usize = 256;
    let mut brute = |found: &mut Vec<(usize, usize)>| {
        for i in 0..m {
            let (a1, a2) = seg(i);
            for j in (i + 1)..m {
                // Skip adjacent edges (share a vertex), including the wrap pair.
                if adjacent(i, j) {
                    continue;
                }
                let (b1, b2) = seg(j);
                if segments_properly_cross(a1, a2, b1, b2) && counts(i, j) {
                    found.push((i, j));
                    if found.len() >= most {
                        return;
                    }
                }
            }
        }
    };
    let (mut lo, mut hi) = (
        (f64::INFINITY, f64::INFINITY),
        (f64::NEG_INFINITY, f64::NEG_INFINITY),
    );
    let mut length = 0.0;
    for i in 0..m {
        let (a, b) = seg(i);
        lo = (lo.0.min(a.0), lo.1.min(a.1));
        hi = (hi.0.max(a.0), hi.1.max(a.1));
        length += (b.0 - a.0).hypot(b.1 - a.1);
    }
    let extent = (hi.0 - lo.0).max(hi.1 - lo.1);
    // A cell twice the mean segment, and at most 1024 cells across.
    let cell = (2.0 * length / m.max(1) as f64).max(extent / 1024.0);
    if m <= FEW || !(cell.is_finite() && cell > 0.0) {
        brute(&mut found);
        return found;
    }
    let index = |x: f64, lo: f64| ((x - lo) / cell).floor() as i64;
    // Each segment's cell range; a segment over more than `WIDE` cells is
    // tested against every other segment instead.
    const WIDE: i64 = 64;
    let ranges: Vec<(i64, i64, i64, i64)> = (0..m)
        .map(|i| {
            let (a, b) = seg(i);
            (
                index(a.0.min(b.0), lo.0),
                index(a.0.max(b.0), lo.0),
                index(a.1.min(b.1), lo.1),
                index(a.1.max(b.1), lo.1),
            )
        })
        .collect();
    let wide = |r: &(i64, i64, i64, i64)| (r.1 - r.0 + 1) * (r.3 - r.2 + 1) > WIDE;
    let mut cells: std::collections::HashMap<(i64, i64), Vec<usize>> =
        std::collections::HashMap::new();
    let mut wides: Vec<usize> = Vec::new();
    for (i, r) in ranges.iter().enumerate() {
        if wide(r) {
            wides.push(i);
            continue;
        }
        for x in r.0..=r.1 {
            for y in r.2..=r.3 {
                cells.entry((x, y)).or_default().push(i);
            }
        }
    }
    let mut test = |i: usize, j: usize, found: &mut Vec<(usize, usize)>| {
        let (i, j) = (i.min(j), i.max(j));
        if i == j || adjacent(i, j) {
            return;
        }
        let ((a1, a2), (b1, b2)) = (seg(i), seg(j));
        if segments_properly_cross(a1, a2, b1, b2) && counts(i, j) {
            found.push((i, j));
        }
    };
    // A pair in a cell is tested in the one cell where both ranges start.
    for (&(x, y), list) in &cells {
        for (k, &i) in list.iter().enumerate() {
            for &j in &list[k + 1..] {
                let (ri, rj) = (ranges[i], ranges[j]);
                if (ri.0.max(rj.0), ri.2.max(rj.2)) != (x, y) {
                    continue;
                }
                test(i, j, &mut found);
                if found.len() >= most {
                    found.sort_unstable();
                    return found;
                }
            }
        }
    }
    for (k, &i) in wides.iter().enumerate() {
        for j in 0..m {
            // A wide pair once, from its first member.
            if j == i || (wide(&ranges[j]) && wides[..k].contains(&j)) {
                continue;
            }
            test(i, j, &mut found);
            if found.len() >= most {
                found.sort_unstable();
                return found;
            }
        }
    }
    found.sort_unstable();
    found
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)] // Reason: test assertions
mod tests {
    use super::*;

    /// A flat face between an arc of radius 10 and a cubic that leave one corner together,
    /// the cubic off the arc by `bend x^2 + 0.02 x^3`.
    fn beside_an_arc(bend: f64) -> (BRepModel, FaceId) {
        use crate::math::Tolerance;
        use crate::primitives::curve::{Circle, Curve, Line, NurbsCurve, ParameterRange};
        use crate::primitives::edge::{Edge, EdgeOrientation};
        use crate::primitives::face::{Face, FaceOrientation};
        use crate::primitives::r#loop::{Loop, LoopType};
        use crate::primitives::surface::Plane;
        const TURN: f64 = 0.1;
        const LONG: f64 = 1.3;
        let mut m = BRepModel::new();
        let from = Point3::ORIGIN;
        let on_arc = Point3::new(10.0 * TURN.sin(), 10.0 * TURN.cos() - 10.0, 0.0);
        let second = bend - 0.05;
        let poles = vec![
            from,
            Point3::new(LONG / 3.0, 0.0, 0.0),
            Point3::new(2.0 * LONG / 3.0, second * LONG * LONG / 3.0, 0.0),
            Point3::new(LONG, second * LONG * LONG + 0.02 * LONG.powi(3), 0.0),
        ];
        let on_cubic = poles[3];
        let centre = Point3::new(0.0, -10.0, 0.0);
        let arc = Circle::new_starting_at(centre, -Vector3::Z, 10.0, from).unwrap();
        let knots = vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
        let cubic = NurbsCurve::new(3, poles, vec![1.0; 4], knots).unwrap();
        let near = Tolerance::default().distance();
        let [a, b, c] = [from, on_arc, on_cubic].map(|p| m.vertices.add(p.x, p.y, p.z));
        let curves: [(Box<dyn Curve>, [u32; 2], f64); 3] = [
            (Box::new(arc), [a, b], TURN / std::f64::consts::TAU),
            (Box::new(Line::new(on_arc, on_cubic)), [b, c], 1.0),
            (Box::new(cubic), [a, c], 1.0),
        ];
        let mut around = Loop::new(0, LoopType::Outer);
        for (curve, [from, to], end) in curves {
            let curve = m.curves.add(curve);
            let range = ParameterRange::new(0.0, end);
            let edge =
                Edge::new_with_tolerance(0, from, to, curve, EdgeOrientation::Forward, range, near);
            around.add_edge(m.edges.add(edge), [from, to] != [a, c]);
        }
        let around = m.loops.add(around);
        let plane = Plane::from_point_normal(Point3::ORIGIN, Vector3::Z).unwrap();
        let plane = m.surfaces.add(Box::new(plane));
        let face = m
            .faces
            .add(Face::new(0, plane, around, FaceOrientation::Forward));
        (m, face)
    }

    /// Two edges that part from their corner as slowly as the cube of the way from it cross
    /// in their chords alone; one that starts on the wrong side of the other crosses it.
    #[test]
    fn edges_that_bend_alike_at_their_corner_do_not_cross() {
        let (m, face) = beside_an_arc(0.0);
        let chords = planar_face_outline_closed(&m, face, JointClosing::OntoNextStart);
        assert!(chords.self_overlaps, "their chords do not cross");
        assert!(!planar_face_self_intersects(&m, face));
        let (m, face) = beside_an_arc(-0.008);
        assert!(planar_face_self_intersects(&m, face));
    }

    #[test]
    fn convex_quad_is_simple() {
        let quad = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        assert!(!polygon_has_crossing(&quad));
    }

    #[test]
    fn concave_l_is_simple() {
        // An L-shape (concave but not self-intersecting).
        let l = [
            (0.0, 0.0),
            (2.0, 0.0),
            (2.0, 1.0),
            (1.0, 1.0),
            (1.0, 2.0),
            (0.0, 2.0),
        ];
        assert!(!polygon_has_crossing(&l));
    }

    /// Every pair tested, as the scan did before the grid.
    fn every_pair(p2d: &[(f64, f64)]) -> Vec<(usize, usize)> {
        let m = p2d.len();
        let mut out = Vec::new();
        for i in 0..m {
            for j in (i + 1)..m {
                if j == i + 1 || (i == 0 && j == m - 1) {
                    continue;
                }
                if segments_properly_cross(p2d[i], p2d[(i + 1) % m], p2d[j], p2d[(j + 1) % m]) {
                    out.push((i, j));
                }
            }
        }
        out
    }

    /// The grid finds exactly the crossings every pair finds: on a circle of
    /// 3000 segments (none), on the same circle with a long chord cut across
    /// it (a wide segment), and on a curve that winds round three times with
    /// a wobble (many crossings, all below the cap).
    #[test]
    fn grid_crossings_agree_with_every_pair() {
        use std::f64::consts::TAU;
        let circle: Vec<(f64, f64)> = (0..3000)
            .map(|k| {
                let t = TAU * k as f64 / 3000.0;
                (37253.3 * t.cos(), 37253.3 * t.sin())
            })
            .collect();
        assert_eq!(
            polygon_crossings(&circle, usize::MAX, &mut |_, _| true),
            every_pair(&circle)
        );
        assert!(polygon_crossings(&circle, 64, &mut |_, _| true).is_empty());
        let mut cut = circle.clone();
        cut.truncate(2000);
        cut.push((0.0, 40000.0));
        cut.push((-30000.0, -40000.0));
        assert_eq!(
            polygon_crossings(&cut, usize::MAX, &mut |_, _| true),
            every_pair(&cut)
        );
        let wound: Vec<(f64, f64)> = (0..900)
            .map(|k| {
                let t = 3.0 * TAU * k as f64 / 900.0;
                let r = 10.0 + 0.5 * (7.0 * t).sin() + 0.01 * k as f64;
                (r * t.cos(), r * t.sin())
            })
            .collect();
        let want = every_pair(&wound);
        assert!(
            !want.is_empty() && want.len() < 64,
            "{} crossings",
            want.len()
        );
        assert_eq!(polygon_crossings(&wound, 64, &mut |_, _| true), want);
    }

    #[test]
    fn bowtie_self_intersects() {
        // Classic self-crossing bow-tie.
        let bowtie = [(0.0, 0.0), (1.0, 1.0), (1.0, 0.0), (0.0, 1.0)];
        assert!(polygon_has_crossing(&bowtie));
    }

    #[test]
    fn arc_bulging_past_an_edge_self_intersects() {
        // Mimics #70: a near-quarter-circle arc whose tip overshoots the closing
        // horizontal edge, so the arc crosses it.
        let mut poly = Vec::new();
        for k in 0..=8 {
            let a = std::f64::consts::FRAC_PI_2 * (k as f64 / 8.0);
            poly.push((-0.5 * a.sin(), 0.5 * (1.0 - a.cos()) + 0.0));
        }
        // Arc tip is near (-0.5, 0.5); close back across a low horizontal edge at
        // y = 0.1 that the arc overshoots.
        poly.push((0.0, 0.1));
        poly.push((-2.0, 0.1));
        poly.push((-2.0, -1.0));
        poly.push((0.0, -1.0));
        assert!(polygon_has_crossing(&poly));
    }
}

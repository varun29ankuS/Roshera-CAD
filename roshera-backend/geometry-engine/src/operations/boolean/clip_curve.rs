use super::*;

/// Trim a surface-surface intersection curve to the part of it that lies
/// on BOTH faces, returning one trimmed curve per piece (none when it
/// misses either face).
///
/// - A `Line` (plane × plane, plane × cylinder generators) is trimmed by
///   each planar face through [`trim_line_to_planar_face`]: every loop of
///   the face, outer and inner, in closed form.
/// - A `Circle` (plane × cylinder/sphere/cone/torus, coaxial curved pairs)
///   is trimmed by [`trim_circle_to_faces`].
/// - Any other curve on a (planar × non-analytic) pair is trimmed by face
///   membership; on other pairs it passes through unchanged.
///
/// A face that cannot trim the curve exactly (not planar, an approximate
/// boundary) leaves it unconstrained, so the curve passes through for that
/// face as it always has; the splitter's own per-face clip then applies.
pub(super) fn clip_surface_intersection_curve_to_faces(
    curve: SurfaceIntersectionCurve,
    face_a: FaceId,
    face_b: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    use crate::primitives::curve::{Circle, Line};

    if let Some(circle_ref) = curve.curve.as_any().downcast_ref::<Circle>() {
        let circle = circle_ref.clone();
        return trim_circle_to_faces(curve, &circle, face_a, face_b, model, tolerance);
    }
    if let Some(line_ref) = curve.curve.as_any().downcast_ref::<Line>() {
        let line = line_ref.clone();
        return Ok(trim_line_to_faces(
            curve, &line, face_a, face_b, model, tolerance,
        ));
    }
    // GENERAL-CURVE membership clip (task #17): a marching-squares
    // intersection curve between a BOUNDED planar face (e.g. a box side
    // wall) and a NON-ANALYTIC surface (a NURBS lateral) is computed from
    // the planar face's UNBOUNDED carrier plane, so the raw curve runs the
    // full extent of the freeform surface -- far beyond the small finite
    // box face (the W01 cut ran z=0..6 instead of the pocket's z=2..4).
    // Trim it to the sub-intervals whose points lie inside BOTH faces.
    // Gated to a (planar × non-analytic) pair so analytic booleans never
    // reach this path.
    clip_general_curve_by_face_membership(curve, face_a, face_b, model, tolerance)
}

/// The pieces of a cutting line on both faces: each planar face trims it
/// by all its loops, the pieces are intersected, and each surviving piece
/// becomes its own trimmed `Line`.
fn trim_line_to_faces(
    curve: SurfaceIntersectionCurve,
    line: &crate::primitives::curve::Line,
    face_a: FaceId,
    face_b: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> Vec<SurfaceIntersectionCurve> {
    use crate::primitives::curve::Line;

    let as_intervals = |trim: PlanarTrim| -> Option<Vec<(f64, f64)>> {
        match trim {
            PlanarTrim::NotApplicable => None,
            PlanarTrim::Whole => Some(vec![(0.0, 1.0)]),
            PlanarTrim::Pieces(p) => Some(p),
        }
    };
    let mut on_a = as_intervals(trim_line_to_planar_face(line, face_a, model, tolerance));
    let mut on_b = as_intervals(trim_line_to_planar_face(line, face_b, model, tolerance));
    // A planar face the exact trim refuses (a NURBS or ellipse edge in its
    // boundary) still bounds the line: by membership, over the stretch the
    // other face admits, with its ends on that face's exact corners. Left
    // unbounded, the blister floor's section line ran past the floor into the
    // wall material on the box face's side and split the section there.
    let by_membership = |face: FaceId, partner: FaceId, other: &Option<Vec<(f64, f64)>>| {
        let hull = other
            .as_ref()
            .and_then(|q| Some((q.first()?.0, q.last()?.1)))?;
        face_is_planar(model, face).then(|| {
            membership_stretches(line, hull.0, hull.1, false, face, partner, model, tolerance)
        })
    };
    if on_a.is_none() {
        on_a = by_membership(face_a, face_b, &on_b);
    }
    if on_b.is_none() {
        on_b = by_membership(face_b, face_a, &on_a);
    }
    let pieces = match (on_a, on_b) {
        // Neither face is planar (the generator two cylinders on parallel
        // axes share). The curved splitters take it UNBROKEN and find its
        // exact crossings with each face's rims themselves, so a line on
        // both faces passes through whole; one that lies off either face is
        // no cut of this pair and is dropped.
        (None, None) => {
            return if curved_line_meets_both(line, face_a, face_b, model, tolerance) {
                vec![curve]
            } else {
                Vec::new()
            }
        }
        // One face trims it, the other (a curved wall) cannot. The cut is
        // imprinted on BOTH, and the curved face's splitters expect each
        // generator as one unbroken span: a generator broken where the
        // planar face has a gap (a wall standing on a base plate) leaves the
        // cylinder lateral a region they cannot walk. So the curved partner
        // gets the span from the first piece to the last; the planar face's
        // own splitter drops the part over its gap (clip-to-face, then the
        // nesting's void test).
        (Some(p), None) | (None, Some(p)) => match (p.first(), p.last()) {
            (Some(&(lo, _)), Some(&(_, hi))) => vec![(lo, hi)],
            _ => Vec::new(),
        },
        (Some(p), Some(q)) => intersect_intervals(&p, &q),
    };
    if pipeline_trace_enabled() {
        let world: Vec<String> = pieces
            .iter()
            .map(|&(t0, t1)| {
                let at = |t: f64| line.start + (line.end - line.start) * t;
                let (a, b) = (at(t0), at(t1));
                format!(
                    "({:.4},{:.4},{:.4})->({:.4},{:.4},{:.4})",
                    a.x, a.y, a.z, b.x, b.y, b.z
                )
            })
            .collect();
        eprintln!(
            "[bool]     trim_line_to_faces: faces ({face_a},{face_b}) pieces {}",
            world.join(" ")
        );
    }
    // A piece shorter than the distance tolerance is a graze, not a cut.
    let min_span = tolerance.distance() / line.length().max(1.0);
    let point_at = |t: f64| line.start + (line.end - line.start) * t;
    pieces
        .into_iter()
        .filter(|(t0, t1)| t1 - t0 > min_span)
        .map(|(t0, t1)| {
            let (t0, t1) = (t0.max(0.0), t1.min(1.0));
            // For plane-plane the on-surface uv maps linearly along the 3D
            // line, so the endpoint uv samples characterize each piece.
            let uv = |p: &ParametricCurve, t: f64| ((p.u_of_t)(t), (p.v_of_t)(t));
            SurfaceIntersectionCurve {
                curve: Box::new(Line::new(point_at(t0), point_at(t1))),
                on_surface_a: create_parametric_curve(&[
                    uv(&curve.on_surface_a, t0),
                    uv(&curve.on_surface_a, t1),
                ]),
                on_surface_b: create_parametric_curve(&[
                    uv(&curve.on_surface_b, t0),
                    uv(&curve.on_surface_b, t1),
                ]),
                crossings: Vec::new(),
            }
        })
        .collect()
}

/// Whether a line lies on BOTH of two curved faces somewhere (the generator
/// two cylinders on parallel axes share).
///
/// Neither face trims such a line in closed form, and it runs the whole
/// crossing of the two unbounded carriers (+-1000 mm). Passed on when it
/// lies OFF one face, it was imprinted on the other as a cut: an R18 notch's
/// wall took the generators where it crosses an R94 disc's surface beyond
/// the disc's flats, and the sliver between them came back as a phantom
/// inward shell (-4218.67 mm^3), refusing the cut -- a stored history
/// quarantined at that step on every boot (2026-12-11).
///
/// The line is narrowed to both faces' boxes (so the membership samples are
/// dense over the faces, not spread over the carriers' 2 m), and each face
/// admits its stretches by membership. Only the yes/no is used: the curved
/// splitters bound the line themselves, exactly, at each face's rims; ends
/// taken from membership land a few 1e-13 inside a rim and break the shared
/// edges (rim-grazing bores scallop a disc: unsound from the second bore).
/// A face whose extent cannot be read answers yes, the old pass-through.
fn curved_line_meets_both(
    line: &crate::primitives::curve::Line,
    face_a: FaceId,
    face_b: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> bool {
    let (Some(box_a), Some(box_b)) = (
        face_extent_box(model, face_a),
        face_extent_box(model, face_b),
    ) else {
        return true;
    };
    let pad = tolerance.distance().max(1e-9) * 100.0;
    let (Some((lo_a, hi_a)), Some((lo_b, hi_b))) = (
        line_range_in_box(line, &box_a, pad),
        line_range_in_box(line, &box_b, pad),
    ) else {
        return false;
    };
    let (lo, hi) = (lo_a.max(lo_b), hi_a.min(hi_b));
    if hi <= lo {
        return false;
    }
    let on_a = membership_stretches(line, lo, hi, false, face_a, face_b, model, tolerance);
    let on_b = membership_stretches(line, lo, hi, false, face_b, face_a, model, tolerance);
    !intersect_intervals(&on_a, &on_b).is_empty()
}

/// The box holding a face: its sampled box joined with the whole box of
/// every boundary edge's curve (a rim circle's full disc), as the broad
/// phase boxes a face whose surface sampling under-covers it.
fn face_extent_box(model: &BRepModel, face_id: FaceId) -> Option<BBox> {
    let face = model.faces.get(face_id)?;
    let mut bb = face.bbox(&model.loops, &model.edges, &model.vertices, &model.surfaces);
    for loop_id in face.all_loops() {
        let Some(lp) = model.loops.get(loop_id) else {
            continue;
        };
        for &eid in &lp.edges {
            let Some(curve) = model
                .edges
                .get(eid)
                .and_then(|edge| model.curves.get(edge.curve_id))
            else {
                continue;
            };
            let (lo, hi) = curve.bounding_box();
            let cbb = BBox::new_validated(lo, hi);
            bb = Some(match bb {
                Some(existing) => existing.union(&cbb),
                None => cbb,
            });
        }
    }
    bb
}

/// The parameters `[t0, t1]` within `[0, 1]` where the line from its start
/// to its end runs inside `bbox` grown by `pad`; `None` when it misses it.
fn line_range_in_box(
    line: &crate::primitives::curve::Line,
    bbox: &BBox,
    pad: f64,
) -> Option<(f64, f64)> {
    let d = line.end - line.start;
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    for (s, dir, min, max) in [
        (line.start.x, d.x, bbox.min.x - pad, bbox.max.x + pad),
        (line.start.y, d.y, bbox.min.y - pad, bbox.max.y + pad),
        (line.start.z, d.z, bbox.min.z - pad, bbox.max.z + pad),
    ] {
        if dir.abs() <= f64::EPSILON * (1.0 + s.abs()) {
            if s < min || s > max {
                return None;
            }
            continue;
        }
        let (t0, t1) = ((min - s) / dir, (max - s) / dir);
        lo = lo.max(t0.min(t1));
        hi = hi.min(t0.max(t1));
    }
    (lo <= hi).then_some((lo, hi))
}

/// The common part of two sorted, disjoint interval lists.
fn intersect_intervals(p: &[(f64, f64)], q: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for &(a0, a1) in p {
        for &(b0, b1) in q {
            let (lo, hi) = (a0.max(b0), a1.min(b1));
            if hi > lo {
                out.push((lo, hi));
            }
        }
    }
    out.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// Which arcs of a cutting circle a face admits.
#[derive(Debug, Clone, PartialEq)]
enum CircleExtent {
    /// The face does not constrain the circle (it cannot be read exactly).
    Unconstrained,
    /// The whole circle lies on the face.
    Whole,
    /// These arcs `(start, sweep)`, in the circle's intrinsic frame; empty
    /// when the circle misses the face.
    Arcs(Vec<(f64, f64)>),
}

/// The arcs of `circle` on `face_id`: a planar face trims it by all its
/// loops; a cylindrical or spherical face by its extent.
fn circle_extent_on_face(
    circle: &crate::primitives::curve::Circle,
    face_id: FaceId,
    partner: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<CircleExtent> {
    match trim_circle_to_planar_face(circle, face_id, model, tolerance) {
        PlanarTrim::Whole => return Ok(CircleExtent::Whole),
        PlanarTrim::Pieces(arcs) => return Ok(CircleExtent::Arcs(arcs)),
        PlanarTrim::NotApplicable => {}
    }
    if face_is_planar(model, face_id) {
        // A polyline-bounded plane is refused on purpose (its chords stand
        // in for the modelled curve; the splitter's own clip decides). Any
        // other refused plane -- a NURBS or ellipse edge in its boundary --
        // bounds the circle by membership.
        let polyline = PlanarBoundary::of_face(model, face_id, tolerance)
            .is_some_and(|b| b.has_polyline_edge());
        if polyline {
            return Ok(CircleExtent::Unconstrained);
        }
        return Ok(circle_extent_by_membership(
            circle, face_id, partner, model, tolerance,
        ));
    }
    let mut outcome = clip_circle_to_cylindrical_face(circle, face_id, model, tolerance)?;
    if matches!(outcome, CircleClipOutcome::NotApplicable) {
        outcome = clip_circle_to_spherical_face(circle, face_id, model, tolerance)?;
    }
    Ok(match outcome {
        // A curved face that cannot read the circle off its parameter
        // ranges, or that reads it whole -- a sphere without parameter
        // limits passes for the full sphere, though a STEP cap is bounded by
        // its loops alone -- is asked point by point. A face that really
        // holds the whole circle says so; a cap gives the arc over it, ending
        // on its rim (the blister's dome circle ran past the cap's rim into
        // the ring below it).
        CircleClipOutcome::NotApplicable | CircleClipOutcome::Full => {
            circle_extent_by_membership(circle, face_id, partner, model, tolerance)
        }
        CircleClipOutcome::Misses => CircleExtent::Arcs(Vec::new()),
        CircleClipOutcome::Arc {
            start_angle,
            sweep_angle,
        } => CircleExtent::Arcs(vec![(start_angle, sweep_angle)]),
    })
}

/// The arcs of `circle` on `face_id` by membership (see
/// [`membership_stretches`]): `Whole` when every sample is on the face.
fn circle_extent_by_membership(
    circle: &crate::primitives::curve::Circle,
    face_id: FaceId,
    partner: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> CircleExtent {
    let range = circle.parameter_range();
    let (lo, hi) = (range.start, range.end);
    let span = hi - lo;
    if span <= 0.0 {
        return CircleExtent::Unconstrained;
    }
    let stretches = membership_stretches(circle, lo, hi, true, face_id, partner, model, tolerance);
    if stretches.len() == 1 && (stretches[0].1 - stretches[0].0) >= span {
        return CircleExtent::Whole;
    }
    let tau = std::f64::consts::TAU;
    CircleExtent::Arcs(
        stretches
            .into_iter()
            .map(|(t0, t1)| (tau * (t0 - lo) / span, tau * (t1 - t0) / span))
            .collect(),
    )
}

/// Samples a curve is read at when a face trims it by membership.
const MEMBERSHIP_TRIM_SAMPLES: usize = 128;

/// The stretches of `curve` over `[lo, hi]` (its own parameters) that lie on
/// face `face`, by membership: the curve is sampled, each change of side is
/// bisected, and the end is then moved onto the exact corner in its bracket --
/// where a boundary edge of `face` meets the `partner` face's surface, which
/// the curve (on both surfaces) passes through. Increasing and disjoint; for
/// a `periodic` curve read over one whole period a stretch may run across
/// `hi`, its end then up to one period past `hi`. `[(lo, hi)]` when every
/// sample is on the face, empty when none is.
#[allow(clippy::too_many_arguments)]
fn membership_stretches(
    curve: &dyn Curve,
    lo: f64,
    hi: f64,
    periodic: bool,
    face: FaceId,
    partner: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> Vec<(f64, f64)> {
    let n = MEMBERSHIP_TRIM_SAMPLES;
    let span = hi - lo;
    if span <= 0.0 {
        return Vec::new();
    }
    let on = |t: f64| -> bool {
        curve
            .evaluate(t)
            .ok()
            .is_some_and(|c| point_on_face(model, face, &c.position, tolerance).unwrap_or(false))
    };
    // A periodic curve's last sample is its first.
    let count = if periodic { n } else { n + 1 };
    let at = |i: usize| lo + span * i as f64 / n as f64;
    let inside: Vec<bool> = (0..count).map(|i| on(at(i))).collect();
    if inside.iter().all(|&b| b) {
        return vec![(lo, hi)];
    }
    if !inside.iter().any(|&b| b) {
        return Vec::new();
    }
    // The side change between sample parameters `t_in` (on) and `t_out`
    // (off), both within [lo, hi]: bisected, then moved onto the exact corner.
    let crossing = |t_in: f64, t_out: f64| -> f64 {
        let (mut a, mut b) = (t_in, t_out);
        for _ in 0..50 {
            let m = 0.5 * (a + b);
            if on(m) {
                a = m;
            } else {
                b = m;
            }
        }
        let guess = 0.5 * (a + b);
        let exact = exact_trim_parameter(
            curve,
            guess,
            t_in,
            t_out,
            &[face],
            face,
            partner,
            model,
            tolerance,
        );
        if pipeline_trace_enabled() {
            let at = |t: f64| curve.evaluate(t).map(|c| c.position).ok();
            eprintln!(
                "[bool]     membership trim face={face} partner={partner}: bisected {:?} -> exact {:?}{}",
                at(guess),
                at(exact),
                if exact == guess { " (no corner)" } else { "" }
            );
        }
        exact
    };
    // Walk the samples from one that is off the face (for a periodic curve,
    // round the whole period back to it), so every stretch has both ends.
    let start = if periodic {
        inside.iter().position(|&b| !b).unwrap_or(0)
    } else {
        0
    };
    // Unwrapped sample parameter of walk step j (periodic: may pass hi).
    let walk_t = |j: usize| lo + span * (start + j) as f64 / n as f64;
    let walk_in = |j: usize| inside[(start + j) % count];
    // A bracket's parameters folded back into [lo, hi]; the step that ends
    // exactly at hi keeps hi (the seam point, as at lo).
    let fold = |t_a: f64, t_b: f64| -> (f64, f64) {
        if periodic && t_a.min(t_b) >= hi - 1e-15 * span.max(1.0) {
            (t_a - span, t_b - span)
        } else {
            (t_a, t_b)
        }
    };
    let shift = |t_a: f64, t_b: f64| -> f64 {
        if periodic && t_a.min(t_b) >= hi - 1e-15 * span.max(1.0) {
            span
        } else {
            0.0
        }
    };
    let mut out: Vec<(f64, f64)> = Vec::new();
    let mut open: Option<f64> = if walk_in(0) { Some(walk_t(0)) } else { None };
    // Non-periodic: steps 1..=n reach the last sample. Periodic: step n is
    // the starting (off) sample again, which closes the last stretch.
    for j in 1..=n {
        let (prev_in, here_in) = (walk_in(j - 1), walk_in(j));
        let (t_prev, t_here) = (walk_t(j - 1), walk_t(j));
        if !prev_in && here_in {
            let (a, b) = fold(t_here, t_prev);
            open = Some(crossing(a, b) + shift(t_here, t_prev));
        } else if prev_in && !here_in {
            let (a, b) = fold(t_prev, t_here);
            let end = crossing(a, b) + shift(t_prev, t_here);
            if let Some(s) = open.take() {
                out.push((s, end));
            }
        }
    }
    if let Some(s) = open {
        // Non-periodic: the curve's own end is on the face.
        out.push((s, hi));
    }
    // A stretch shorter than the distance tolerance is a graze, not a cut.
    let length_of = |t0: f64, t1: f64| -> f64 {
        match (
            curve.evaluate(t0),
            curve.evaluate(0.5 * (t0 + t1)),
            curve.evaluate(t1),
        ) {
            (Ok(a), Ok(m), Ok(b)) => {
                (m.position - a.position).magnitude() + (b.position - m.position).magnitude()
            }
            _ => 0.0,
        }
    };
    // Periodic stretches start within [lo, hi); one that wraps ends past hi.
    for s in out.iter_mut() {
        if periodic && s.0 >= hi {
            s.0 -= span;
            s.1 -= span;
        }
    }
    out.retain(|&(t0, t1)| {
        let length = if t1 > hi {
            // A wrapped stretch, measured over its two halves.
            length_of(t0, hi) + length_of(lo, t1 - span)
        } else {
            length_of(t0, t1)
        };
        length > tolerance.distance()
    });
    out.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// The pieces of a cutting circle on both faces, each its own `Arc` (or
/// the circle itself when it lies whole on both).
///
/// The trimmed curve is imprinted on BOTH faces, and a curved partner (a
/// cylinder wall) never sees the planar face's boundary, so the trim
/// happens here, once, for the pair: each face's admitted arcs are
/// intersected, and every overlap -- there may be several, as when a rim
/// circle crosses a slot -- is a cut.
pub(super) fn trim_circle_to_faces(
    curve: SurfaceIntersectionCurve,
    circle: &crate::primitives::curve::Circle,
    face_a: FaceId,
    face_b: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    use crate::primitives::curve::Arc as ArcCurve;
    use std::sync::Arc as Shared;
    let tau = std::f64::consts::TAU;
    let eps = tolerance.distance() / circle.radius().max(tolerance.distance());

    let mut on_a = circle_extent_on_face(circle, face_a, face_b, model, tolerance)?;
    let mut on_b = circle_extent_on_face(circle, face_b, face_a, model, tolerance)?;
    // A sphere, cone or torus face is split by its own arrangement of the
    // WHOLE section circles that cross it (`split_sphere_face_by_circles`
    // and kin): several arcs of one circle are not a shape those splitters
    // walk. When the planar face keeps several arcs, the curved partner gets
    // the whole circle, and the planar face's own splitter drops the arcs
    // off its material (clip-to-face, the hole filter, the nesting's void
    // test). A cylinder's splitters take the arcs as they are.
    let whole_for_partner = |on_planar: &CircleExtent, partner: FaceId| -> bool {
        matches!(on_planar, CircleExtent::Arcs(arcs) if arcs.len() > 1)
            && model
                .faces
                .get(partner)
                .and_then(|f| model.surfaces.get(f.surface_id))
                .is_some_and(|s| {
                    matches!(
                        s.surface_type(),
                        SurfaceType::Sphere | SurfaceType::Cone | SurfaceType::Torus
                    )
                })
    };
    // Compatibility rule `cut_ends_on_cylinder_seam` (removed by the
    // cylinder slice): a trimmed piece ending on a full cylinder lateral's
    // seam reaches that lateral as the whole circle.
    let seam_whole = |on_planar: &CircleExtent, partner: FaceId| -> bool {
        matches!(on_planar, CircleExtent::Arcs(arcs)
            if cut_ends_on_cylinder_seam(circle, arcs, partner, model, tolerance))
    };
    if whole_for_partner(&on_a, face_b) || seam_whole(&on_a, face_b) {
        on_a = CircleExtent::Whole;
    }
    if whole_for_partner(&on_b, face_a) || seam_whole(&on_b, face_a) {
        on_b = CircleExtent::Whole;
    }
    if pipeline_trace_enabled() {
        eprintln!(
            "[bool]     trim_circle_to_faces: faces ({face_a},{face_b}) c={:?} r={} → a={on_a:?} b={on_b:?}",
            circle.center(),
            circle.radius()
        );
    }
    let mut arcs = match (on_a, on_b) {
        (CircleExtent::Unconstrained | CircleExtent::Whole, CircleExtent::Unconstrained)
        | (CircleExtent::Unconstrained, CircleExtent::Whole)
        | (CircleExtent::Whole, CircleExtent::Whole) => return Ok(vec![curve]),
        (CircleExtent::Arcs(p), CircleExtent::Unconstrained | CircleExtent::Whole)
        | (CircleExtent::Unconstrained | CircleExtent::Whole, CircleExtent::Arcs(p)) => p,
        (CircleExtent::Arcs(p), CircleExtent::Arcs(q)) => p
            .iter()
            .flat_map(|&a| q.iter().flat_map(move |&b| circle_arc_overlaps(a, b, eps)))
            .collect(),
    };
    arcs.retain(|&(_, sweep)| sweep > eps);
    if arcs.iter().any(|&(_, sweep)| sweep >= tau - eps) {
        return Ok(vec![curve]);
    }
    arcs.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));

    // The original on-surface maps take the full-circle parameter
    // `t ∈ [0, 1]` (angle `2π·t`); a piece's `t' ∈ [0, 1]` is the angle
    // `start + sweep·t'`. Shared so every piece can remap through them.
    let SurfaceIntersectionCurve {
        on_surface_a,
        on_surface_b,
        ..
    } = curve;
    type Map = Shared<dyn Fn(f64) -> f64 + Send + Sync>;
    let (u_a, v_a): (Map, Map) = (
        Shared::from(on_surface_a.u_of_t),
        Shared::from(on_surface_a.v_of_t),
    );
    let (u_b, v_b): (Map, Map) = (
        Shared::from(on_surface_b.u_of_t),
        Shared::from(on_surface_b.v_of_t),
    );
    let remap = move |f: &Map, start: f64, sweep: f64| -> Box<dyn Fn(f64) -> f64 + Send + Sync> {
        let f = Shared::clone(f);
        Box::new(move |t: f64| f((start + sweep * t).rem_euclid(tau) / tau))
    };
    let mut out = Vec::with_capacity(arcs.len());
    for (start, sweep) in arcs {
        let arc = ArcCurve::new(
            circle.center(),
            circle.normal(),
            circle.radius(),
            start,
            sweep,
        )
        .map_err(|e| OperationError::NumericalError(format!("{e:?}")))?;
        out.push(SurfaceIntersectionCurve {
            curve: Box::new(arc),
            on_surface_a: ParametricCurve {
                u_of_t: remap(&u_a, start, sweep),
                v_of_t: remap(&v_a, start, sweep),
                t_range: (0.0, 1.0),
            },
            on_surface_b: ParametricCurve {
                u_of_t: remap(&u_b, start, sweep),
                v_of_t: remap(&v_b, start, sweep),
                t_range: (0.0, 1.0),
            },
            crossings: Vec::new(),
        });
    }
    Ok(out)
}

/// Trim a GENERAL (non-Line, non-Circle) surface-surface intersection curve to
/// the maximal contiguous parameter sub-interval whose 3D points lie inside
/// BOTH operand faces.
///
/// The marching-squares SSI used for plane × NURBS computes the intersection
/// against the planar face's UNBOUNDED carrier plane, so the raw curve extends
/// across the whole freeform surface rather than the small finite planar face.
/// Without this trim the cut imprints far beyond the actual feature and shreds
/// the freeform face into self-touching fragments that the tessellator rejects
/// (task #17: the W01 +Y pocket's side cuts ran the full barrel height).
///
/// Gated to a (planar × non-analytic) pair: for two analytic surfaces the cut
/// is an exact Line/Circle handled by the analytic clip arms above, and for
/// two non-analytic surfaces neither face gives a reliable planar membership
/// test — both cases pass through unchanged, leaving the analytic boolean core
/// untouched. Returns `Ok(None)` when no sub-interval lies inside both faces
/// (the curve misses the bounded feature entirely).
fn clip_general_curve_by_face_membership(
    curve: SurfaceIntersectionCurve,
    face_a: FaceId,
    face_b: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // Which faces trim the curve.
    //
    // * The planar × non-analytic configuration: the PLANAR face is the
    //   bounded one we trim to; the freeform face is the (large) unbounded
    //   surface whose carrier produced the over-long curve.
    // * A MARCHED curve (a fitted NURBS: the general marcher traced it on the
    //   two UNBOUNDED surfaces) knows neither face, on any pair. Every face
    //   whose membership test is exact enough to gate on trims it: planes and
    //   the analytic curved surfaces. Untrimmed, a cone × cylinder curve ran
    //   past a drafted cone strip into its neighbours' territory, and its
    //   second branch lay on the cone's far side where the strip is not, so
    //   the ring around an X drill through the wall overlapped itself and
    //   never closed (2026-12-09 blister tray: 80 open edges).
    //
    // A closed-form curve (line, circle, ellipse, quartic) is left to its own
    // clip arm: the curved splitters rely on those whole (`trim_line_to_faces`,
    // `trim_circle_to_faces`).
    let a_planar = face_is_planar(model, face_a);
    let b_planar = face_is_planar(model, face_b);
    let a_freeform = face_is_nonanalytic(model, face_a);
    let b_freeform = face_is_nonanalytic(model, face_b);
    let marched = curve
        .curve
        .as_any()
        .downcast_ref::<crate::primitives::curve::NurbsCurve>()
        .is_some();
    let bounded_faces: Vec<FaceId> = if a_planar && b_freeform {
        vec![face_a]
    } else if b_planar && a_freeform {
        vec![face_b]
    } else if marched && a_planar != b_planar {
        // A plane and a curved face: the CURVED face bounds the cut. A
        // plane's own splitter discards whatever of a cut lies off the plane
        // face; a curved face's splitter does not, so the cut must reach it
        // trimmed (the blister's half-box plane ends its cut on the drafted
        // cone strip's edges). Trimmed to the plane face too, a square
        // prism's four hyperbolas on an apex cone closed into one loop
        // floating round the apex, which the cone's (theta, v) chart reads
        // as no region at all, and the cone was never split (2026-12-10).
        if a_planar {
            vec![face_b]
        } else {
            vec![face_a]
        }
    } else if marched {
        // Every face of a curved pair, freeform included: the drafted wall
        // of the blister tray is a cone strip between two NURBS faces, and
        // the ring round a drill through it closes only when each face's arc
        // ends on the edge it shares with the next (left untrimmed, the NURBS
        // arc stopped 1.5e-3 short of the cone's). The freeform face's test
        // reads the surface's own global footpoint (seeded multi-start).
        vec![face_a, face_b]
    } else {
        Vec::new()
    };
    if bounded_faces.is_empty() {
        return Ok(vec![curve]);
    }
    // A face is a closed set: a cut that touches a face's rim (a hyperbola
    // tangent to a frustum's top circle) stays one cut through the touch
    // point, not two cuts ending on a rim that is never split there.
    let on_bounded = |p: &Point3| -> bool {
        bounded_faces.iter().all(|&f| {
            super::planar_boundary::point_on_face(model, f, p, tolerance).unwrap_or(false)
        })
    };

    // Sample the curve over t ∈ [0, 1] and test membership against the BOUNDED
    // planar face only. The curve already lies on BOTH surfaces by
    // construction (it is their intersection), so the only finite trimming
    // constraint is the planar face's loop — the freeform face's own UV
    // membership test (`closest_point` on a NURBS) is too unreliable to gate
    // on and is the surface we are trimming the curve TO the planar feature
    // ACROSS. 96 samples resolve the feature comfortably; the cost is
    // negligible against the marching SSI that produced the curve.
    const SAMPLES: usize = 96;
    let mut inside: Vec<bool> = Vec::with_capacity(SAMPLES + 1);
    let mut ts: Vec<f64> = Vec::with_capacity(SAMPLES + 1);
    for i in 0..=SAMPLES {
        let t = i as f64 / SAMPLES as f64;
        ts.push(t);
        let p = match curve.curve.evaluate(t) {
            Ok(cp) => cp.position,
            Err(_) => {
                inside.push(false);
                continue;
            }
        };
        inside.push(on_bounded(&p));
    }

    // Collect EVERY maximal contiguous run of `inside == true` as a (lo, hi)
    // sample-index pair. A single plane × periodic-NURBS cut can land inside the
    // bounded planar feature on MORE THAN ONE disjoint arc — the canonical case
    // is a THROUGH-SLOT (a box crossing both barrel walls): the z=const cap ring
    // dips into the slot box at BOTH the +Y and −Y openings, so the ring's
    // membership trace has two interior runs on opposite sides. The previous
    // "longest run only" logic kept one and dropped the other, so the freeform
    // barrel received only ONE opening's cap rim and the second opening never
    // closed (w03's non-manifold leak). Emit one trimmed cut per run.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    {
        let mut run_lo = 0usize;
        let mut in_run = false;
        for i in 0..inside.len() {
            if inside[i] {
                if !in_run {
                    in_run = true;
                    run_lo = i;
                }
            } else if in_run {
                runs.push((run_lo, i - 1));
                in_run = false;
            }
        }
        if in_run {
            runs.push((run_lo, inside.len() - 1));
        }
    }

    if super::pipeline_trace_enabled() {
        let at = |t: f64| curve.curve.evaluate(t).map(|cp| cp.position).ok();
        eprintln!(
            "[bool]     membership clip faces ({face_a},{face_b}) bounded={bounded_faces:?}: curve {:?} -> {:?}, inside runs {runs:?} of {SAMPLES}",
            at(0.0),
            at(1.0)
        );
    }
    // No interior samples → the curve misses the bounded feature.
    if runs.is_empty() {
        return Ok(Vec::new());
    }

    let last = inside.len() - 1;

    // SEAM-WRAP merge (task #17 watertight). A plane × periodic-NURBS cut (a cap
    // ring meeting a lofted barrel) is traced by the marching-squares SSI as a
    // single chain running the u-domain from one seam edge (u_min) to the other
    // (u_max). Both seam endpoints are the SAME 3D point, so the chain is
    // GEOMETRICALLY CLOSED though parametrised open. When the bounded feature
    // straddles that seam (a pocket ON the +X seam), the interior span is split
    // by the chain's t=0/t=1 break into a HEAD run and a TAIL run that are really
    // one arc across the seam. Merge them into a single wrapped cut so the pocket
    // rim closes on both sides of the seam.
    let curve_is_closed = {
        let s = curve.curve.evaluate(0.0).ok().map(|cp| cp.position);
        let e = curve.curve.evaluate(1.0).ok().map(|cp| cp.position);
        match (s, e) {
            (Some(s), Some(e)) => {
                let d = e - s;
                d.dot(&d) <= tolerance.distance() * tolerance.distance()
            }
            _ => false,
        }
    };
    let mut wrapped: Option<(usize, usize)> = None; // (tail_lo, head_hi)
    if curve_is_closed && runs.len() >= 2 {
        let head_is_prefix = runs.first().map(|&(lo, _)| lo == 0).unwrap_or(false);
        let tail_is_suffix = runs.last().map(|&(_, hi)| hi == last).unwrap_or(false);
        if head_is_prefix && tail_is_suffix {
            let (_, head_hi) = runs.remove(0);
            let (tail_lo, _) = runs.pop().unwrap_or((last, last));
            wrapped = Some((tail_lo, head_hi));
        }
    }

    let step = 1.0 / SAMPLES as f64;
    // Bisection on the membership predicate of the bounded face: find the
    // boundary crossing between an interior `t` and an adjacent exterior `t`, so
    // the trimmed cut TERMINATES exactly on the planar feature's boundary edge.
    let bisect = |t_inside: f64, t_outside: f64| -> f64 {
        let mut lo = t_inside;
        let mut hi = t_outside;
        for _ in 0..40 {
            let mid = 0.5 * (lo + hi);
            let on = match curve.curve.evaluate(mid) {
                Ok(cp) => on_bounded(&cp.position),
                Err(_) => false,
            };
            if on {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    };

    let mut out: Vec<SurfaceIntersectionCurve> = Vec::new();

    // Bisection's trim point, moved onto the exact corner in its bracket.
    let refine = |guess: f64, t_in: f64, t_out: f64| -> f64 {
        exact_trim_parameter(
            curve.curve.as_ref(),
            guess,
            t_in,
            t_out,
            &bounded_faces,
            face_a,
            face_b,
            model,
            tolerance,
        )
        .clamp(0.0, 1.0)
    };

    // The seam-wrapped span (if any) is emitted as one curve via the wrap helper.
    if let Some((tail_lo, head_hi)) = wrapped {
        if let Some(c) = clip_wrapped_general_curve(
            &curve,
            &on_bounded,
            &refine,
            tail_lo,
            head_hi,
            &ts,
            tolerance,
        )? {
            let snapped = snap_trimmed_ends(
                c.curve,
                true,
                true,
                &bounded_faces,
                face_a,
                face_b,
                model,
                tolerance,
            );
            out.push(SurfaceIntersectionCurve {
                curve: snapped,
                ..c
            });
        }
    }

    // Each remaining (non-wrapped) run becomes one trimmed cut.
    for (lo, hi) in runs {
        // Whole curve inside on this run AND the run is the entire curve → keep
        // it verbatim (no clip needed). Only valid when there is a single run.
        let t_lo = if lo == 0 {
            0.0
        } else {
            let guess = bisect(ts[lo], ts[lo - 1]).clamp(0.0, 1.0);
            refine(guess, ts[lo], ts[lo - 1])
        };
        let t_hi = if hi == last {
            1.0
        } else {
            let guess = bisect(ts[hi], ts[hi + 1]).clamp(0.0, 1.0);
            refine(guess, ts[hi], ts[hi + 1])
        };
        if t_hi - t_lo <= step * 0.5 {
            // Degenerate sliver — skip rather than imprint a near-zero cut.
            continue;
        }
        let trimmed = if t_lo <= 0.0 && t_hi >= 1.0 {
            // Verbatim: cannot meaningfully sub-divide the full span.
            match curve.curve.subcurve(0.0, 1.0) {
                Ok(c) => c,
                Err(_) => continue,
            }
        } else {
            match curve.curve.subcurve(t_lo, t_hi) {
                Ok(c) => snap_trimmed_ends(
                    c,
                    t_lo > 0.0,
                    t_hi < 1.0,
                    &bounded_faces,
                    face_a,
                    face_b,
                    model,
                    tolerance,
                ),
                Err(_) => continue,
            }
        };
        let (ua0, va0) = (
            (curve.on_surface_a.u_of_t)(t_lo),
            (curve.on_surface_a.v_of_t)(t_lo),
        );
        let (ua1, va1) = (
            (curve.on_surface_a.u_of_t)(t_hi),
            (curve.on_surface_a.v_of_t)(t_hi),
        );
        let (ub0, vb0) = (
            (curve.on_surface_b.u_of_t)(t_lo),
            (curve.on_surface_b.v_of_t)(t_lo),
        );
        let (ub1, vb1) = (
            (curve.on_surface_b.u_of_t)(t_hi),
            (curve.on_surface_b.v_of_t)(t_hi),
        );
        out.push(SurfaceIntersectionCurve {
            curve: trimmed,
            on_surface_a: create_parametric_curve(&[(ua0, va0), (ua1, va1)]),
            on_surface_b: create_parametric_curve(&[(ub0, vb0), (ub1, vb1)]),
            crossings: Vec::new(),
        });
    }

    Ok(out)
}

/// Build the seam-crossing cut curve for a geometrically-closed SSI chain whose
/// interior span wraps the parametric seam (task #17 watertight).
///
/// `tail_lo` is the first sample index of the tail run (…→t=1), `head_hi` the
/// last sample index of the head run (t=0→…). The interior span is
/// `t ∈ [t_lo, 1] ∪ [0, t_hi]` where the exact entry/exit are bisected against
/// the bounded face's membership predicate (the same refinement the non-wrapped
/// path uses, so the cut terminates ON the planar feature's boundary). The
/// wrapped span is then re-sampled into a single ordered point list and refitted
/// — concatenating across the seam yields a continuous arc whose two endpoints
/// land on the box wall edges, closing the freeform pocket loop on both sides of
/// the seam.
fn clip_wrapped_general_curve(
    curve: &SurfaceIntersectionCurve,
    on_bounded: &dyn Fn(&Point3) -> bool,
    refine: &dyn Fn(f64, f64, f64) -> f64,
    tail_lo: usize,
    head_hi: usize,
    ts: &[f64],
    tolerance: &Tolerance,
) -> OperationResult<Option<SurfaceIntersectionCurve>> {
    // Bisection on the bounded faces' membership predicate, identical to the
    // non-wrapped path: find the boundary crossing between an interior `t` and
    // an adjacent exterior `t`.
    let bisect = |t_inside: f64, t_outside: f64| -> f64 {
        let mut lo = t_inside;
        let mut hi = t_outside;
        for _ in 0..40 {
            let mid = 0.5 * (lo + hi);
            let on = match curve.curve.evaluate(mid) {
                Ok(cp) => on_bounded(&cp.position),
                Err(_) => false,
            };
            if on {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    };

    // Tail run enters the feature between sample tail_lo-1 (exterior) and tail_lo
    // (interior); the wrapped span starts there. Head run exits between head_hi
    // (interior) and head_hi+1 (exterior); the wrapped span ends there.
    let t_lo = refine(
        bisect(ts[tail_lo], ts[tail_lo - 1]).clamp(0.0, 1.0),
        ts[tail_lo],
        ts[tail_lo - 1],
    );
    let t_hi = refine(
        bisect(ts[head_hi], ts[head_hi + 1]).clamp(0.0, 1.0),
        ts[head_hi],
        ts[head_hi + 1],
    );

    // Exact: the wrapped span is the curve's own [t_lo, 1] then [0, t_hi],
    // two exact subcurves meeting at the closed curve's seam point. Joining
    // them keeps every point of the traced curve; the resample-and-refit
    // below drifted 1e-2 off both surfaces on a cone x cylinder loop, so the
    // two faces' copies of the cut never matched (2026-12-09).
    if let Some(joined) = join_wrapped_span(curve.curve.as_ref(), t_lo, t_hi) {
        let at = |p: &ParametricCurve, t: f64| ((p.u_of_t)(t), (p.v_of_t)(t));
        return Ok(Some(SurfaceIntersectionCurve {
            curve: Box::new(joined),
            on_surface_a: create_parametric_curve(&[
                at(&curve.on_surface_a, t_lo),
                at(&curve.on_surface_a, t_hi),
            ]),
            on_surface_b: create_parametric_curve(&[
                at(&curve.on_surface_b, t_lo),
                at(&curve.on_surface_b, t_hi),
            ]),
            crossings: Vec::new(),
        }));
    }

    // Re-sample the wrapped interior span [t_lo, 1] ∪ [0, t_hi] into an ordered
    // 3D point list. The seam point (t=1 ≡ t=0) appears once, so the head and
    // tail join continuously. Resolution matches the source sampling density.
    const WRAP_SAMPLES: usize = 48;
    let mut pts: Vec<IntersectionPoint> = Vec::new();
    let mut push_t = |t: f64, pts: &mut Vec<IntersectionPoint>| {
        if let Ok(cp) = curve.curve.evaluate(t) {
            let pa = (
                (curve.on_surface_a.u_of_t)(t),
                (curve.on_surface_a.v_of_t)(t),
            );
            let pb = (
                (curve.on_surface_b.u_of_t)(t),
                (curve.on_surface_b.v_of_t)(t),
            );
            pts.push(IntersectionPoint {
                position: cp.position,
                params_a: pa,
                params_b: pb,
            });
        }
    };
    // Tail span [t_lo, 1).
    let tail_span = 1.0 - t_lo;
    if tail_span > 0.0 {
        let steps = (WRAP_SAMPLES as f64 * tail_span).ceil().max(1.0) as usize;
        for k in 0..steps {
            let t = t_lo + tail_span * (k as f64 / steps as f64);
            push_t(t, &mut pts);
        }
    }
    // Head span [0, t_hi], starting at the seam (t=0 ≡ t=1) so it joins the tail.
    let head_steps = (WRAP_SAMPLES as f64 * t_hi).ceil().max(1.0) as usize;
    for k in 0..=head_steps {
        let t = t_hi * (k as f64 / head_steps as f64);
        push_t(t, &mut pts);
    }

    // De-duplicate consecutive coincident points (the seam join) so the fit
    // never sees a zero-length segment.
    let dedup_tol_sq = (tolerance.distance() * tolerance.distance()).max(1e-18);
    pts.dedup_by(|a, b| {
        let d = a.position - b.position;
        d.dot(&d) <= dedup_tol_sq
    });

    if pts.len() < 2 {
        return Ok(None);
    }

    // Endpoint params for the rebuilt parametric maps.
    let (ua0, va0) = (pts[0].params_a.0, pts[0].params_a.1);
    let (ua1, va1) = (pts[pts.len() - 1].params_a.0, pts[pts.len() - 1].params_a.1);
    let (ub0, vb0) = (pts[0].params_b.0, pts[0].params_b.1);
    let (ub1, vb1) = (pts[pts.len() - 1].params_b.0, pts[pts.len() - 1].params_b.1);

    let fitted = fit_curve_to_points(&pts, tolerance)?;

    Ok(Some(SurfaceIntersectionCurve {
        curve: fitted,
        on_surface_a: create_parametric_curve(&[(ua0, va0), (ua1, va1)]),
        on_surface_b: create_parametric_curve(&[(ub0, vb0), (ub1, vb1)]),
        crossings: Vec::new(),
    }))
}

/// True when the face's surface is a NON-ANALYTIC primitive (NURBS / B-spline /
/// ruled / surface-of-revolution / offset) — the freeform side of a general
/// intersection.
pub(super) fn face_is_nonanalytic(model: &BRepModel, face_id: FaceId) -> bool {
    model
        .faces
        .get(face_id)
        .and_then(|f| model.surfaces.get(f.surface_id))
        .map(|s| {
            matches!(
                s.surface_type(),
                SurfaceType::NURBS
                    | SurfaceType::BSpline
                    | SurfaceType::Ruled
                    | SurfaceType::SurfaceOfRevolution
                    | SurfaceType::Offset
            )
        })
        .unwrap_or(false)
}

/// A closed NURBS curve's span that wraps its seam -- `[t_lo, end]` then
/// `[start, t_hi]` -- as ONE exact NURBS: the two subcurves' control polygons
/// joined at the seam point they share, the junction knot repeated `degree`
/// times (C0 there, every point of the original curve kept). `None` when the
/// curve is not a NURBS or the two pieces do not meet.
fn join_wrapped_span(
    curve: &dyn Curve,
    t_lo: f64,
    t_hi: f64,
) -> Option<crate::primitives::curve::NurbsCurve> {
    use crate::primitives::curve::NurbsCurve;
    curve.as_any().downcast_ref::<NurbsCurve>()?;
    let range = curve.parameter_range();
    let tail = curve.subcurve(t_lo, range.end).ok()?;
    let head = curve.subcurve(range.start, t_hi).ok()?;
    let tail = tail.as_any().downcast_ref::<NurbsCurve>()?;
    let head = head.as_any().downcast_ref::<NurbsCurve>()?;
    tail.joined(head)
}

/// Move the trimmed ends of a marched cut onto the EXACT corners it ends at.
///
/// Bisection on face membership stops where the membership test flips, which
/// is up to that test's own tolerance band off the face's boundary edge. The
/// cut that meets it there from the next face is usually closed-form (a plane
/// × cylinder generator, trimmed exactly), so the two ends missed each other
/// by more than the weld tolerance and the loop round a drill never closed
/// (2026-12-09: 1.3e-6 apart at a cone strip's corner). The true corner is
/// where the bounding face's boundary edge meets the PARTNER face's surface;
/// each trimmed end is moved there. Only a fitted NURBS end is moved (its end
/// IS its end control point), and only within a small band, so a cut whose end
/// is nowhere near a boundary edge is left exactly as traced.
fn snap_trimmed_ends(
    curve: Box<dyn Curve>,
    snap_start: bool,
    snap_end: bool,
    bounded_faces: &[FaceId],
    face_a: FaceId,
    face_b: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> Box<dyn Curve> {
    use crate::primitives::curve::NurbsCurve;
    let Some(nurbs) = curve.as_any().downcast_ref::<NurbsCurve>() else {
        return curve;
    };
    let mut snapped = nurbs.clone();
    let range = curve.parameter_range();
    let mut moved = false;
    for (wanted, t, index) in [
        (snap_start, range.start, 0usize),
        (
            snap_end,
            range.end,
            snapped.control_points.len().saturating_sub(1),
        ),
    ] {
        if !wanted {
            continue;
        }
        let Ok(end) = curve.evaluate(t) else {
            continue;
        };
        let Some(&control) = snapped.control_points.get(index) else {
            continue;
        };
        // Clamped: the curve's end is its end control point.
        if (control - end.position).magnitude() > tolerance.distance() * 1e-3 {
            continue;
        }
        let found = exact_corner(
            model,
            bounded_faces,
            face_a,
            face_b,
            end.position,
            tolerance,
        );
        if pipeline_trace_enabled() {
            let p = end.position;
            match found {
                Some(c) => eprintln!(
                    "[bool]     snap faces ({face_a},{face_b}) end ({:.6},{:.6},{:.6}) -> corner ({:.6},{:.6},{:.6}) moved {:.3e}",
                    p.x, p.y, p.z, c.x, c.y, c.z, (c - p).magnitude()
                ),
                None => eprintln!(
                    "[bool]     snap faces ({face_a},{face_b}) end ({:.6},{:.6},{:.6}) -> no corner within band",
                    p.x, p.y, p.z
                ),
            }
        }
        if let Some(corner) = found {
            if let Some(cp) = snapped.control_points.get_mut(index) {
                *cp = corner;
                moved = true;
            }
        }
    }
    if moved {
        Box::new(snapped)
    } else {
        curve
    }
}

/// The exact trim parameter of a marched cut inside the bracket
/// `[t_in, t_out]` (the last sample on the bounding faces, the first off
/// them): where a boundary edge of a bounding face meets the PARTNER face's
/// surface, read back on the curve.
///
/// Membership bisection alone is only as exact as the point-in-face test, and
/// a curved face's test reads its boundary as the chords between its corner
/// vertices: a curved edge between a cone strip and its NURBS neighbour sat
/// 1.5e-3 off its chord, so every trim on the cone stopped that far short of
/// the corner its neighbour's arc ended at, and the ring round the drill
/// never closed (2026-12-09 blister tray). The corner is exact geometry; the
/// samples only say which side of it a span lies on. Falls back to `t_guess`
/// (the bisection) when no corner lies on the curve within the bracket.
#[allow(clippy::too_many_arguments)]
fn exact_trim_parameter(
    curve: &dyn Curve,
    t_guess: f64,
    t_in: f64,
    t_out: f64,
    bounded_faces: &[FaceId],
    face_a: FaceId,
    face_b: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> f64 {
    let (Ok(a), Ok(b), Ok(g)) = (
        curve.evaluate(t_in),
        curve.evaluate(t_out),
        curve.evaluate(t_guess),
    ) else {
        return t_guess;
    };
    // The crossing lies on the curve between the two samples: within the
    // bracket's chord of the bisected point.
    let band = (a.position - b.position)
        .magnitude()
        .max(tolerance.distance() * 1e3);
    let Some(corner) = exact_corner_within(
        model,
        bounded_faces,
        face_a,
        face_b,
        g.position,
        band,
        tolerance,
    ) else {
        return t_guess;
    };
    // The curve's parameter nearest the corner, inside the bracket.
    let (mut lo, mut hi) = if t_in < t_out {
        (t_in, t_out)
    } else {
        (t_out, t_in)
    };
    let dist = |t: f64| {
        curve
            .evaluate(t)
            .map(|c| (c.position - corner).magnitude())
            .unwrap_or(f64::INFINITY)
    };
    let phi = 0.5 * (5.0_f64.sqrt() - 1.0);
    for _ in 0..80 {
        let m1 = hi - phi * (hi - lo);
        let m2 = lo + phi * (hi - lo);
        if dist(m1) <= dist(m2) {
            hi = m2;
        } else {
            lo = m1;
        }
    }
    let t_star = 0.5 * (lo + hi);
    // The corner must lie ON the curve (the curve is on both surfaces, the
    // corner on the edge and the partner surface): otherwise it is another
    // edge's corner and the bisection stands.
    if dist(t_star) <= tolerance.distance() * 1e2 {
        t_star
    } else {
        t_guess
    }
}

/// The corner nearest `p` where a boundary edge of a bounding face meets the
/// partner face's surface, if one lies within the snap band.
fn exact_corner(
    model: &BRepModel,
    bounded_faces: &[FaceId],
    face_a: FaceId,
    face_b: FaceId,
    p: Point3,
    tolerance: &Tolerance,
) -> Option<Point3> {
    exact_corner_within(
        model,
        bounded_faces,
        face_a,
        face_b,
        p,
        tolerance.distance() * 1e3,
        tolerance,
    )
}

/// [`exact_corner`] with an explicit search band.
fn exact_corner_within(
    model: &BRepModel,
    bounded_faces: &[FaceId],
    face_a: FaceId,
    face_b: FaceId,
    p: Point3,
    band: f64,
    tolerance: &Tolerance,
) -> Option<Point3> {
    let mut best: Option<(f64, Point3)> = None;
    for &f in bounded_faces {
        let partner = if f == face_a { face_b } else { face_a };
        let Some(surface) = model
            .faces
            .get(partner)
            .and_then(|pf| model.surfaces.get(pf.surface_id))
        else {
            continue;
        };
        let Some(face) = model.faces.get(f) else {
            continue;
        };
        for loop_id in face.all_loops() {
            let Some(lp) = model.loops.get(loop_id) else {
                continue;
            };
            for &eid in &lp.edges {
                let Some(edge) = model.edges.get(eid) else {
                    continue;
                };
                let Some(edge_curve) = model.curves.get(edge.curve_id) else {
                    continue;
                };
                let (s0, s1) = (edge.param_range.start, edge.param_range.end);
                let Some(q) =
                    edge_meets_surface_near(edge_curve, s0, s1, surface, p, band, tolerance)
                else {
                    continue;
                };
                let d = (q - p).magnitude();
                if d < band && best.map_or(true, |(bd, _)| d < bd) {
                    best = Some((d, q));
                }
            }
        }
    }
    best.map(|(_, q)| q)
}

/// Where the edge curve over `[s0, s1]` crosses `surface`, near `p`: the
/// nearest edge sample to `p` brackets a sign change of the signed distance
/// to the surface, which bisection then pins.
pub(super) fn edge_meets_surface_near(
    edge_curve: &dyn Curve,
    s0: f64,
    s1: f64,
    surface: &dyn Surface,
    p: Point3,
    band: f64,
    tolerance: &Tolerance,
) -> Option<Point3> {
    const SAMPLES: usize = 64;
    let at = |s: f64| edge_curve.evaluate(s).ok().map(|c| c.position);
    let signed = |q: Point3| -> Option<f64> {
        let (u, v) = surface.closest_point(&q, *tolerance).ok()?;
        let e = surface.evaluate_full(u, v).ok()?;
        Some((q - e.position).dot(&e.normal))
    };
    // Nearest sample to p.
    let step = (s1 - s0) / SAMPLES as f64;
    let mut nearest: Option<(f64, f64)> = None;
    for i in 0..=SAMPLES {
        let s = s0 + step * i as f64;
        let Some(q) = at(s) else {
            continue;
        };
        let d = (q - p).magnitude();
        if nearest.map_or(true, |(_, nd)| d < nd) {
            nearest = Some((s, d));
        }
    }
    let (s_near, _) = nearest?;
    // The sample intervals on either side of the nearest sample. When that
    // sample is an END of the range, the interval at the OTHER end joins
    // them: a closed edge's seam is both its ends, and the crossing next to
    // it may lie just before the end rather than just after the start (the
    // blister floor's hole round a dome is one closed NURBS whose seam vertex
    // sits 0.054 off the section plane; the crossing past the seam end was
    // never looked at). Every crossing a bracket holds is a true crossing of
    // the edge with the surface, so looking at more brackets cannot invent
    // a corner; the nearest one to `p` is kept.
    let (range_lo, range_hi) = (s0.min(s1), s0.max(s1));
    let width = step.abs();
    let at_range_start = |s: f64| (s - range_lo).abs() <= width * 1e-9;
    let at_range_end = |s: f64| (s - range_hi).abs() <= width * 1e-9;
    let mut brackets: Vec<(f64, f64)> = vec![
        ((s_near - width).max(range_lo), s_near),
        (s_near, (s_near + width).min(range_hi)),
    ];
    if at_range_start(s_near) {
        brackets.push((range_hi - width, range_hi));
    }
    if at_range_end(s_near) {
        brackets.push((range_lo, range_lo + width));
    }
    let crossing_in = |lo: f64, hi: f64| -> Option<Point3> {
        if hi <= lo {
            return None;
        }
        let (mut a, mut b) = (lo, hi);
        let mut ga = signed(at(a)?)?;
        let gb = signed(at(b)?)?;
        if ga == 0.0 {
            return at(a);
        }
        if gb == 0.0 {
            return at(b);
        }
        if ga.signum() == gb.signum() {
            return None;
        }
        for _ in 0..80 {
            let m = 0.5 * (a + b);
            let gm = signed(at(m)?)?;
            if gm == 0.0 {
                a = m;
                b = m;
                break;
            }
            if gm.signum() == ga.signum() {
                a = m;
                ga = gm;
            } else {
                b = m;
            }
        }
        at(0.5 * (a + b))
    };
    brackets
        .into_iter()
        .filter_map(|(lo, hi)| crossing_in(lo, hi))
        .map(|q| ((q - p).magnitude(), q))
        .filter(|(d, _)| *d < band)
        .min_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(_, q)| q)
}

/// True when the face's surface reports `SurfaceType::Plane`.
fn face_is_planar(model: &BRepModel, face_id: FaceId) -> bool {
    model
        .faces
        .get(face_id)
        .and_then(|f| model.surfaces.get(f.surface_id))
        .map(|s| matches!(s.surface_type(), SurfaceType::Plane))
        .unwrap_or(false)
}

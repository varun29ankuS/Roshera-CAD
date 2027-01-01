//! Rounds and bevels along a rim whose two faces are of any kind and lie any way to one
//! another: the foot of a leaning post, a tee of two pipes, the slanting end of a rod. The
//! rim is closed, or ends square on a flat face or where its two faces come to touch.
//!
//! Where the faces are turned about one axis the blend is a ring of a kind we have, and
//! [`super::coaxial_rim`] makes it exactly. Here the ball's way is worked out place by
//! place ([`path`]), over edges that are in its way ([`rides`]), its surface goes through its
//! own arcs there and is off them by less than the tolerance between ([`strips`]), and the
//! part's faces are cut back to its sides ([`join`]). An end that no flat face cuts square is
//! trimmed by the face there or by the blend that comes round the corner ([`meet`]).

mod apex;
mod course;
mod flush;
mod join;
mod meet;
mod over;
mod path;
mod radii;
mod rides;
mod seam;
mod seam_aside;
mod seam_through;
mod smooth;
mod strips;
mod wall;

use std::collections::HashMap;

use super::blend_graph::{BlendRadius, EdgeFilletProfile};
use super::chamfer::ChamferOptions;
use super::fillet::{
    edge_pid_value, fillet_type_to_blend_radius, radius_record, validate_filleted_solid,
    FilletOptions, FilletReport, FilletType,
};
use super::lifecycle;
use super::mixed_corner::MixedCornerShape;
use super::section_round::Section;
use super::OperationResult;
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::curve::{Curve, NurbsCurve};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::persistent_id::{PersistentId, Role};
use crate::primitives::solid::{BlendKind, SolidId};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use course::{courses, Course, Link};
use join::{edge_between, put_between, Laid, Trimmed};
use meet::Corners;
use path::{missing, wrong, Path, Size};
use strips::{Mark, Strip};

/// The round `options` asks for on `edges`, which make such rims. `None` where they do
/// not, or it is of another kind; an error, and the model as it was, where it cannot be
/// made.
pub(super) fn round(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
) -> Option<OperationResult<FilletReport>> {
    // Its reach along the faces sets a conic, wherever it is, and a ball's contacts one that
    // bends as the faces do.
    let shaped = match (options.section, options.reach, options.setback) {
        (Section::Conic { rho }, Some(far), None)
            if far.is_finite() && far > 0.0 && options.ride_rims =>
        {
            Some(Size::Conic(far, rho / (1.0 - rho)))
        }
        (Section::CurvatureContinuous { center_radius }, None, None) if options.ride_rims => {
            match radius_along(edges, &options.fillet_type)?[..] {
                [(_, r)] => Some(Size::Smooth(r, center_radius)),
                _ => None,
            }
        }
        _ => None,
    };
    let all = if shaped.is_some() {
        super::rim_ride::followed(model, solid, edges, options)?
    } else {
        super::rim_ride::plain_course(model, solid, edges, options)?
    };
    let corner = at_a_corner(model, solid, &all, options.common.tolerance)?;
    // A caller who wants no corner made is told of it, not given one.
    if corner && options.mixed_corner == MixedCornerShape::Refuse {
        return None;
    }
    // Each course is of one radius, or an edge by itself of a changing one.
    let size = |course: &Course| -> Option<Size> {
        if shaped.is_some() {
            return shaped.clone();
        }
        let own = course.links.iter().map(|l| l.edge);
        let own: Vec<EdgeId> = own.filter(|e| edges.contains(e)).collect();
        let along = radius_along(&own, &options.fillet_type)?;
        (along.len() == 1 || course.links.len() == 1).then_some(Size::Ball(along))
    };
    let mut courses = courses(model, solid, &all, options.common.tolerance)
        .ok()?
        .into_iter();
    if !courses.all(|c| size(&c).is_some()) {
        return None;
    }
    let made = made_clear(model, solid, &all, options.common.tolerance, |model| {
        let edge_pids = edges.iter().map(|&e| edge_pid_value(model, e)).collect();
        let tol = options.common.tolerance;
        let (all, of) = flush::parted(model, solid, &all, tol)?;
        let size = |course: &Course| {
            let whole = |l: &Link| Link {
                edge: of.get(&l.edge).copied().unwrap_or(l.edge),
                ..*l
            };
            let links = course.links.iter().map(whole).collect();
            let closed = course.closed;
            // The places of a changing radius are of the whole edge, and not of a piece.
            let cut = course.links.iter().any(|l| of.contains_key(&l.edge));
            size(&Course { links, closed })
                .filter(|s| !cut || !matches!(s, Size::Ball(along) if along.len() > 1))
        };
        let made = laid(model, solid, &all, &size, tol)?;
        let kind = &options.fillet_type;
        let written = |&e: &EdgeId| match options.reach {
            // The size of a reach is that, and no radius is behind it.
            Some(reach) => serde_json::json!(reach),
            None => radius_record(kind, e, &HashMap::new()).unwrap_or_default(),
        };
        let radii = edges.iter().map(written).collect();
        let given = (edges, edge_pids);
        super::rim_ride::record_rounds(model, solid, given, radii, options, &made);
        Ok(FilletReport {
            faces: made,
            built_edges: edges.to_vec(),
            skipped_edges: Vec::new(),
            deviation: Some(options.common.tolerance.distance()),
        })
    });
    or_none(made, corner)
}

/// The radius `kind` asks for along `edges` by the share of the edge's length: one for all
/// of it, or, on a single edge, one at each of several places with an even change between.
fn radius_along(edges: &[EdgeId], kind: &FilletType) -> Option<Vec<(f64, f64)>> {
    let first = *edges.first()?;
    match kind {
        FilletType::Constant(_)
        | FilletType::PerEdgeConstant(_)
        | FilletType::Variable(..)
        | FilletType::VariableStations(_) => {}
        FilletType::PerEdgeProfile(all) => {
            if !matches!(all.get(&first)?, EdgeFilletProfile::Radius(_)) {
                return None;
            }
        }
        _ => return None,
    }
    let along = |e: EdgeId| match fillet_type_to_blend_radius(kind, e, &HashMap::new()) {
        BlendRadius::Constant(r) => vec![(0.0, r)],
        BlendRadius::Linear { start, end } => vec![(0.0, start), (1.0, end)],
        BlendRadius::Variable(stations) => stations,
        // It does not change evenly: no radius, which is turned down below.
        BlendRadius::Eased { .. } => Vec::new(),
    };
    let out = along(first);
    let good = !out.is_empty() && out.iter().all(|(_, r)| r.is_finite() && *r > 0.0);
    let alike = edges.iter().all(|&e| along(e) == out) && (out.len() == 1 || edges.len() == 1);
    (good && alike).then_some(out)
}

/// Makes the blends of the size `size` tells on the courses `edges` make, and gives their
/// faces.
fn laid(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    size: &dyn Fn(&Course) -> Option<Size>,
    tol: Tolerance,
) -> OperationResult<Vec<FaceId>> {
    let mut out = Vec::new();
    // One after the other, but for those that meet: the first may cut off an edge that ends
    // at the next as well.
    for group in meet::grouped(model, courses(model, solid, edges, tol)?)? {
        let sizes: Option<Vec<Size>> = group.iter().map(size).collect();
        let sizes = sizes.ok_or_else(|| wrong("its size changes from edge to edge"))?;
        let kind = match sizes.first() {
            Some(Size::Back(_)) => BlendKind::Chamfer,
            _ => BlendKind::Fillet,
        };
        let (corners, curves, mut all) = worked_out(model, group, sizes, tol)?;
        for laid in &all {
            fits(model, solid, laid, tol)?;
        }
        // Told of the faces and edges while they are there.
        let mut told = Vec::with_capacity(all.len());
        for laid in &all {
            let (a, b) = super::fillet::get_adjacent_faces(model, solid, laid.first_edge())?;
            let beside = [laid.beside(0), laid.beside(1), laid.ends_on()].concat();
            told.push((model.blend_edge_source_pid(a, b), beside));
        }
        let points = corners.points.iter();
        let points: Vec<VertexId> = points.map(|p| model.vertices.add(p.x, p.y, p.z)).collect();
        let mut legs = Vec::with_capacity(curves.len());
        for (curve, ends) in curves.into_iter().zip(corners.leg_ends()) {
            let range = curve.parameter_range();
            let curve = model.curves.add(Box::new(curve));
            let ends = ends.map(|i| points[i]);
            legs.push(edge_between(
                model,
                ends,
                curve,
                [range.start, range.end],
                tol,
            ));
        }
        for (laid, trims) in all.iter_mut().zip(&corners.trims) {
            for (e, trim) in trims.iter().enumerate() {
                laid.trims[e] = trim.as_ref().map(|t| Trimmed {
                    places: t.places,
                    corners: t.points.map(|i| points[i]),
                    across: t
                        .legs
                        .iter()
                        .map(|&(l, forward)| (legs[l], forward))
                        .collect(),
                    cuts: t.cuts,
                });
            }
        }
        let mut renamed = HashMap::new();
        let mut puts = Vec::with_capacity(all.len());
        for laid in all {
            puts.push(laid.put(model, solid, &mut renamed)?);
        }
        for gap in &corners.gaps {
            let ends = gap.points.map(|i| points[i]);
            put_between(model, gap.face, ends, legs[gap.leg])?;
        }
        for (put, (source, beside)) in puts.into_iter().zip(told) {
            put.settle(model, solid)?;
            named(model, solid, &put.made, source, kind)?;
            let faces: Vec<FaceId> = put.made.iter().chain(&beside).copied().collect();
            model.assign_canonical_edge_pids(&faces);
            out.extend(put.made);
        }
    }
    if let Some(s) = model.solids.get_mut(solid) {
        s.invalidate_mass_props_cache();
    }
    super::delete::prune_boolean_orphan_topology(model)?;
    validate_filleted_solid(model, solid, true)?;
    Ok(out)
}

/// The blends of courses that meet one another, worked out while the part is only read:
/// how they are trimmed where they do, the curves they are trimmed along, and all of each.
fn worked_out(
    model: &BRepModel,
    group: Vec<Course>,
    sizes: Vec<Size>,
    tol: Tolerance,
) -> OperationResult<(Corners, Vec<NurbsCurve>, Vec<Laid>)> {
    // How far past where it is trimmed a blend is made, by its size, for the line it is
    // trimmed along to lie on it: less where it cannot go on so far.
    const MORE: [f64; 3] = [0.1, 0.02, 0.0];
    let links = group.iter().flat_map(|c| &c.links);
    let edges: Vec<EdgeId> = links.map(|l| l.edge).collect();
    let mut paths = Vec::with_capacity(group.len());
    for (course, size) in group.into_iter().zip(sizes) {
        paths.push(Path::new(model, course, size, &edges, tol)?);
    }
    let corners = Corners::of(&paths)?;
    let made = |more: f64| -> OperationResult<(Vec<Vec<Strip>>, Vec<NurbsCurve>)> {
        let strips = paths.iter().enumerate();
        let strips = strips
            .map(|(i, path)| path.strips(corners.extent(i, path, more)?))
            .collect::<OperationResult<Vec<_>>>()?;
        let read: Vec<&[Strip]> = strips.iter().map(Vec::as_slice).collect();
        let curves = corners.curves(&paths, &read, tol)?;
        Ok((strips, curves))
    };
    let trimmed = corners.trims.iter().flatten().any(Option::is_some);
    let tries = if trimmed { &MORE[..] } else { &MORE[2..] };
    let mut last = Err(wrong("nothing of it is made"));
    for &more in tries {
        last = made(more);
        if last.is_ok() {
            break;
        }
    }
    let (strips, curves) = last?;
    let all = paths.iter().zip(strips);
    let all = all
        .map(|(path, strips)| Laid::of(path, strips, edges.clone(), tol))
        .collect::<OperationResult<Vec<_>>>()?;
    Ok((corners, curves, all))
}

/// Names the faces `made` along the edge `source`: the next name that is free, as two rims
/// may lie between the same two faces.
fn named(
    model: &mut BRepModel,
    solid: SolidId,
    made: &[FaceId],
    source: PersistentId,
    kind: BlendKind,
) -> OperationResult<()> {
    let source_edge_pid = source;
    let (call, role) = match kind {
        BlendKind::Fillet => ("fillet_edges", Role::FilletRoll { source_edge_pid }),
        BlendKind::Chamfer => ("chamfer_edges", Role::ChamferBevel { source_edge_pid }),
    };
    let first = PersistentId::derive(&[source], call, &role);
    let mut names = std::iter::once(first).chain((1..).map(|i: usize| {
        let role = Role::Generic {
            source_pid: first,
            label: format!("strip{i}"),
        };
        PersistentId::derive(&[first], call, &role)
    }));
    for &face in made {
        let taken = |name: &PersistentId| {
            let named = model.face_by_pid(*name);
            named.is_some_and(|f| model.faces.get(f).is_some())
        };
        let name = names
            .find(|name| !taken(name))
            .ok_or_else(|| wrong("its faces cannot be named"))?;
        model.set_face_pid(face, name);
        if let Some(s) = model.solids.get_mut(solid) {
            s.record_blend_face(face, kind);
        }
    }
    Ok(())
}

/// Whether some of `edges` meet at a corner. What is made there goes before any refusal, but
/// where it cannot be made another's says more.
fn at_a_corner(
    model: &BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    tol: Tolerance,
) -> Option<bool> {
    let all = courses(model, solid, edges, tol).and_then(|all| meet::grouped(model, all));
    match all {
        Ok(groups) => Some(groups.iter().any(|g| g.len() > 1)),
        Err(why) => {
            tracing::debug!(target: "geometry_engine::blend", "no course on {edges:?}: {why}");
            None
        }
    }
}

/// What `make` makes on `edges`; where that cannot be, what it makes once the edges at which
/// a closed surface merely begins are out of its way.
fn made_clear<T>(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    tol: Tolerance,
    make: impl Fn(&mut BRepModel) -> OperationResult<T>,
) -> OperationResult<T> {
    lifecycle::with_rollback(model, &make).or_else(|why| {
        lifecycle::with_rollback(model, |model| {
            if seam::moved(model, solid, edges, tol)? {
                make(model)
            } else {
                Err(why)
            }
        })
    })
}

/// `made`, or no answer where it is a corner that could not be made.
fn or_none<T>(made: OperationResult<T>, corner: bool) -> Option<OperationResult<T>> {
    match made {
        Err(why) if corner => {
            tracing::debug!(target: "geometry_engine::blend", "blends round a corner: {why}");
            None
        }
        made => Some(made),
    }
}

/// On which side of the course it is on, left or right, the first distance of each of `edges`
/// is measured, and the face there. One edge of a course told of its face tells the rest,
/// which go on along the same side.
fn first_sides(
    model: &BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: &ChamferOptions,
) -> OperationResult<HashMap<EdgeId, (usize, FaceId)>> {
    let mut out = HashMap::new();
    for course in courses(model, solid, edges, options.common.tolerance)? {
        let side = |link: &Link, face: FaceId| link.sides.iter().position(|f| *f == face);
        let mut told = Vec::new();
        for link in &course.links {
            if let Some(&face) = options.first_faces.get(&link.edge) {
                told.push(side(link, face).ok_or_else(|| {
                    wrong(format!(
                        "face {face} is not a face of edge {}, so no distance is measured on it",
                        link.edge
                    ))
                })?);
            }
        }
        if told.windows(2).any(|w| w[0] != w[1]) {
            return Err(wrong(
                "its first distance is given on one side of it at one edge and on the other at \
                 another",
            ));
        }
        let k = match told.first() {
            Some(k) => *k,
            None => {
                let given = edges.iter();
                let mut given = given.filter_map(|e| course.links.iter().find(|l| l.edge == *e));
                let link = given.next().ok_or_else(|| missing("an edge"))?;
                let (face, _) = super::fillet::get_adjacent_faces(model, solid, link.edge)?;
                side(link, face).ok_or_else(|| missing("a face"))?
            }
        };
        out.extend(course.links.iter().map(|l| (l.edge, (k, l.sides[k]))));
    }
    Ok(out)
}

/// Whether there is room for it: an edge of a face beside the rim nearer to it than the
/// blend's side there is run over, and one of another face in the section is cut into.
fn fits(model: &BRepModel, solid: SolidId, laid: &Laid, tol: Tolerance) -> OperationResult<()> {
    const LOOKS: usize = 48;
    let marks: Vec<&Mark> = laid.strips().iter().flat_map(|s| &s.marks).collect();
    for face in super::slanted_end::faces_of(model, solid) {
        let side = [0, 1].map(|k| laid.lies_on(k, face));
        let loops = model.faces.get(face).map(|f| f.all_loops());
        let loops = loops.unwrap_or_default().into_iter();
        let edges = loops.filter_map(|l| model.loops.get(l));
        for &id in edges.flat_map(|l| &l.edges) {
            let Some(edge) = model.edges.get(id).filter(|_| !laid.touches(id)) else {
                continue;
            };
            for i in 0..=LOOKS {
                let p = edge.evaluate(i as f64 / LOOKS as f64, &model.curves)?;
                let far = |m: &Mark| p.distance(&m.rim);
                let nearest = marks.iter().min_by(|a, b| far(a).total_cmp(&far(b)));
                if nearest.is_some_and(|m| m.is_over(p, side, tol)) {
                    return Err(wrong(format!(
                        "it is too large: it would run over edge {id} of face {face}"
                    )));
                }
            }
        }
    }
    Ok(())
}

impl Mark {
    /// Whether `p`, straight across from the rim there, is where the blend goes: nearer
    /// than its foot on a face it lies on, as `side` tells, or in its section.
    fn is_over(&self, p: Point3, side: [bool; 2], tol: Tolerance) -> bool {
        let x = p - self.rim;
        let legs = self.section.feet.map(|foot| foot - self.rim);
        let [a, b] = legs;
        if x.magnitude() > a.magnitude().max(b.magnitude()) + tol.distance() {
            return false;
        }
        let near = |leg: &Vector3| x.dot(leg) < leg.dot(leg) - tol.distance() * leg.magnitude();
        if side != [false; 2] {
            return side.iter().zip(&legs).any(|(on, leg)| *on && near(leg));
        }
        // By how much of each leg it is off the rim.
        let (aa, ab, bb) = (a.dot(&a), a.dot(&b), b.dot(&b));
        let det = aa * bb - ab * ab;
        if det <= 0.0 {
            return false;
        }
        let one = (x.dot(&a) * bb - x.dot(&b) * ab) / det;
        let other = (x.dot(&b) * aa - x.dot(&a) * ab) / det;
        const EDGE: f64 = 1e-6;
        let within = one > EDGE && other > EDGE && one + other < 1.0;
        let radius = self.section.centre.distance(&self.section.feet[0]);
        let out_of_ball = p.distance(&self.section.centre) > radius + tol.distance();
        within && (out_of_ball || !self.ball)
    }
}

/// The bevel `options` asks for on `edges`, which make such rims. `None` where they do
/// not, or its distances are not the same all round; an error, and the model as it was,
/// where it cannot be made.
pub(super) fn bevel(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: &ChamferOptions,
) -> Option<OperationResult<Vec<FaceId>>> {
    let tol = options.common.tolerance;
    let given = |e: EdgeId| options.chamfer_type.both_distances(e);
    let far = given(*edges.first()?)?;
    if edges.iter().any(|&e| given(e) != Some(far)) {
        return None;
    }
    let corner = at_a_corner(model, solid, edges, tol)?;
    let made = made_clear(model, solid, edges, tol, |model| {
        let first = first_sides(model, solid, edges, options)?;
        let mut options = options.clone();
        options
            .first_faces
            .extend(first.iter().map(|(e, (_, face))| (*e, *face)));
        let sided = super::chamfer::sided_edges(model, solid, edges, &options)?;
        let edge_pids = edges.iter().map(|&e| edge_pid_value(model, e)).collect();
        // In the order of the faces to the left and right.
        let size = |course: &Course| {
            let (k, _) = first.get(&course.links.first()?.edge)?;
            Some(Size::Back([far[*k], far[1 - *k]]))
        };
        let made = laid(model, solid, edges, &size, tol)?;
        let (given, all) = ((edges, edge_pids), vec![far; edges.len()]);
        super::rim_ride::record_bevels(model, solid, given, &all, &sided, &made);
        Ok(made)
    });
    or_none(made, corner)
}

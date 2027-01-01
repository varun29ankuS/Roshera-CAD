//! From the rows of a file to the kernel's model: the same model, every
//! entity under the id it had, or a refusal. Nothing is left out and nothing
//! is made up.

use super::curve_rows::{finite, ordered, vec3};
use super::rows::{
    EdgeRow, FaceRow, LoopRow, ModelRows, ShellRow, ShellTypeRow, SolidRow, VertexRow,
    TOLERANCE_ABSENT, UV_BOUNDS_ABSENT,
};
use super::{refused, uuid_to_id};
use geometry_engine::math::Point3;
use geometry_engine::primitives::curve::ParameterRange;
use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
use geometry_engine::primitives::face::{Face, FaceOrientation};
use geometry_engine::primitives::r#loop::{Loop, LoopType};
use geometry_engine::primitives::shell::{Shell, ShellType};
use geometry_engine::primitives::solid::{Solid, SolidId};
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::primitives::vertex::{Vertex, VertexFlags};
use shared_types::ExportError;
use uuid::Uuid;

/// What the ids once used and gone may take up in memory, in bytes, whatever
/// the file; and as many again for each entity there is. The stores keep a
/// slot for each such id, so a small file that named a very large id would
/// otherwise take all the memory there is.
const GONE_AT_MOST: u64 = 256 << 20;
const GONE_PER_ENTITY: u64 = 16 << 10;
/// Solids are kept by name, so their gone ids take no memory; but there must
/// be ids left for the solids to come.
const LAST_SOLID: u32 = u32::MAX / 2;

/// The model the rows hold.
pub fn restore(rows: &ModelRows) -> Result<BRepModel, ExportError> {
    room_for_the_gone(rows)?;
    let mut m = BRepModel::new();
    rows.state.onto(&mut m)?;
    let next = rows.state.next_ids;

    let mut last = None;
    for (uuid, v) in &rows.vertices {
        let id = in_order("vertex", uuid, &mut last, next.vertices)?;
        vertex(&mut m, id, v)?;
    }
    m.vertices.raise_allocation_next_id(next.vertices);
    for (at, (uuid, c)) in rows.curves.iter().enumerate() {
        in_place("curve", uuid, at)?;
        m.curves.add(c.to_kernel()?);
    }
    for (at, (uuid, s)) in rows.surfaces.iter().enumerate() {
        in_place("surface", uuid, at)?;
        m.surfaces.add(s.to_kernel()?);
    }
    let mut last = None;
    for (uuid, e) in &rows.edges {
        let id = in_order("edge", uuid, &mut last, next.edges)?;
        m.edges.raise_allocation_next_id(id);
        m.edges.add(edge(e)?);
    }
    m.edges.raise_allocation_next_id(next.edges);
    let mut last = None;
    for (uuid, l) in &rows.loops {
        let id = in_order("loop", uuid, &mut last, next.loops)?;
        m.loops.raise_allocation_next_id(id);
        m.loops.add(loop_(id, l)?);
    }
    m.loops.raise_allocation_next_id(next.loops);
    let mut last = None;
    for (uuid, f) in &rows.faces {
        let id = in_order("face", uuid, &mut last, next.faces)?;
        m.faces.raise_allocation_next_id(id);
        m.faces.add(face(id, f)?);
        if let Some(p) = f.interior {
            finite("a point inside a face", &p)?;
            m.cap_apex_hint.insert(id, vec3(p));
        }
    }
    m.faces.raise_allocation_next_id(next.faces);
    let mut last = None;
    for (uuid, s) in &rows.shells {
        let id = in_order("shell", uuid, &mut last, next.shells)?;
        m.shells.raise_allocation_next_id(id);
        m.shells.add(shell(id, s)?);
    }
    m.shells.raise_allocation_next_id(next.shells);
    let mut last = None;
    for (uuid, s) in &rows.solids {
        let id = in_order("solid", uuid, &mut last, next.solids)?;
        m.solids.raise_allocation_next_id(id);
        m.solids.add(solid(id, s)?);
    }
    m.solids.raise_allocation_next_id(next.solids);
    // Where the next operation's ids start from, as in a model put back.
    *m.allocation_mark.lock() = m.allocation_cursor();
    every_solid_is_whole(&m)?;
    Ok(m)
}

/// Edges read from STEP against their circle, line or conic were once saved as running
/// against a curve that already ran their way, so that each began at its end. Such an edge
/// has its curve end on its vertices only when taken along it, and is turned so. One
/// closed on a single vertex ends on it either way, and is left.
pub(super) fn turn_the_twice_turned(m: &mut BRepModel) {
    let twice: Vec<u32> = m
        .edges
        .iter()
        .filter(|(_, e)| e.orientation == EdgeOrientation::Backward)
        .filter(|(_, e)| e.start_vertex != e.end_vertex)
        .filter_map(|(id, e)| {
            let curve = m.curves.get(e.curve_id)?;
            let low = curve.point_at(e.param_range.start).ok()?;
            let high = curve.point_at(e.param_range.end).ok()?;
            let (from, to) = (
                m.vertices.get(e.start_vertex)?,
                m.vertices.get(e.end_vertex)?,
            );
            let reach = [e.tolerance, from.tolerance, to.tolerance]
                .into_iter()
                .filter(|t| t.is_finite())
                .fold(m.tolerance.distance(), f64::max);
            let fits = |a: Point3, b: Point3| {
                a.distance(&from.point()).max(b.distance(&to.point())) <= reach
            };
            (fits(low, high) && !fits(high, low)).then_some(id)
        })
        .collect();
    for id in twice {
        if let Some(e) = m.edges.get_mut(id) {
            e.orientation = EdgeOrientation::Forward;
        }
    }
}

/// The ids the stores would keep a slot for though nothing has them.
fn room_for_the_gone(rows: &ModelRows) -> Result<(), ExportError> {
    let next = rows.state.next_ids;
    if next.solids > LAST_SOLID {
        let next = next.solids;
        return Err(refused(format!("no room for solids after the id {next}")));
    }
    let gone = |next: u32, live: usize, each: usize| {
        u64::from(next).saturating_sub(live as u64) * each as u64
    };
    let bytes = gone(next.vertices, rows.vertices.len(), 64)
        + gone(next.edges, rows.edges.len(), size_of::<Edge>())
        + gone(next.loops, rows.loops.len(), size_of::<Loop>())
        + gone(next.faces, rows.faces.len(), size_of::<Face>())
        + gone(next.shells, rows.shells.len(), size_of::<Shell>());
    let live = rows.vertices.len() + rows.edges.len() + rows.loops.len() + rows.faces.len();
    let room = GONE_AT_MOST + GONE_PER_ENTITY * live as u64;
    if bytes <= room {
        return Ok(());
    }
    Err(refused(format!(
        "the ids once used and gone would take {} MB for {live} entities, more than the {} MB \
         there is room for",
        bytes >> 20,
        room >> 20
    )))
}

/// The same check for the writer, before the file is written.
pub(super) fn can_be_restored(rows: &ModelRows, model: &BRepModel) -> Result<(), ExportError> {
    room_for_the_gone(rows)?;
    every_solid_is_whole(model)
}

/// The id a row stands under: each above the one before, all below `next`.
fn in_order(
    what: &str,
    uuid: &Uuid,
    last: &mut Option<u32>,
    next: u32,
) -> Result<u32, ExportError> {
    let id = uuid_to_id(uuid)?;
    if id >= next || last.is_some_and(|l| id <= l) {
        return Err(refused(format!(
            "{what} {id} is out of order (after {last:?}, the next to come {next})"
        )));
    }
    *last = Some(id);
    Ok(id)
}

/// A curve or a surface stands at the place its id names.
fn in_place(what: &str, uuid: &Uuid, at: usize) -> Result<(), ExportError> {
    let id = uuid_to_id(uuid)?;
    if id as usize == at {
        return Ok(());
    }
    Err(refused(format!("{what} {id} stands at place {at}")))
}

fn ids(uuids: &[Uuid]) -> Result<Vec<u32>, ExportError> {
    uuids.iter().map(uuid_to_id).collect()
}

fn tolerance(what: &str, t: f64) -> Result<f64, ExportError> {
    if t.is_finite() && t >= 0.0 {
        return Ok(t);
    }
    Err(refused(format!("{what} has a tolerance of {t}")))
}

fn vertex(m: &mut BRepModel, id: u32, v: &VertexRow) -> Result<(), ExportError> {
    finite("a vertex", &v.position)?;
    let flags = v.flags.unwrap_or(0);
    if flags & VertexFlags::DELETED != 0 {
        return Err(refused(format!("vertex {id} is marked as gone")));
    }
    let [x, y, z] = v.position;
    let mut whole = Vertex::new(id, x, y, z);
    whole.params = v.params.unwrap_or([f64::NAN; 2]);
    whole.flags = flags;
    whole.tolerance = tolerance("a vertex", v.tolerance)?;
    m.vertices.restore_stored(&whole, !v.apart);
    if let Some(all) = &v.attributes {
        let all = all.iter().map(|a| a.to_kernel()).collect();
        m.vertices.set_attributes(id, all);
    }
    Ok(())
}

fn edge(e: &EdgeRow) -> Result<Edge, ExportError> {
    ordered("an edge's range", e.range)?;
    let mut out = Edge::new_with_tolerance(
        0,
        uuid_to_id(&e.start_vertex)?,
        uuid_to_id(&e.end_vertex)?,
        uuid_to_id(&e.curve)?,
        if e.orientation {
            EdgeOrientation::Forward
        } else {
            EdgeOrientation::Backward
        },
        ParameterRange {
            start: e.range[0],
            end: e.range[1],
        },
        tolerance("an edge", e.tolerance.unwrap_or(TOLERANCE_ABSENT))?,
    );
    let attributes = e.attributes.as_ref();
    out.attributes = attributes
        .unwrap_or(&super::attribute_rows::EdgeAttributesRow::ABSENT)
        .to_kernel();
    out.pcurves = e.pcurves.clone();
    Ok(out)
}

fn loop_(id: u32, l: &LoopRow) -> Result<Loop, ExportError> {
    if l.edges.len() != l.orientations.len() {
        return Err(refused(format!(
            "loop {id} has {} edges and {} directions",
            l.edges.len(),
            l.orientations.len()
        )));
    }
    let kind = match (l.undecided, l.is_outer) {
        (true, false) => LoopType::Unknown,
        (false, true) => LoopType::Outer,
        (false, false) => LoopType::Inner,
        (true, true) => return Err(refused(format!("loop {id} is of two kinds"))),
    };
    let mut out = Loop::with_capacity(id, kind, l.edges.len());
    out.edges = ids(&l.edges)?;
    out.orientations = l.orientations.clone();
    out.parent_loop = l.parent;
    out.child_loops = l.children.clone();
    Ok(out)
}

fn face(id: u32, f: &FaceRow) -> Result<Face, ExportError> {
    let orientation = if f.orientation {
        FaceOrientation::Forward
    } else {
        FaceOrientation::Backward
    };
    let mut out = Face::new(
        id,
        uuid_to_id(&f.surface)?,
        uuid_to_id(&f.outer_loop)?,
        orientation,
    );
    out.inner_loops = ids(&f.inner_loops)?;
    out.tolerance = tolerance("a face", f.tolerance.unwrap_or(TOLERANCE_ABSENT))?;
    match &f.uv_bounds {
        Some(b) => {
            let [u0, u1, v0, v1] = b.is;
            if b.measured {
                finite("a face's parametric box", &b.is)?;
                out.set_uv_bounds(u0, u1, v0, v1);
            } else {
                out.uv_bounds = b.is;
            }
        }
        None => out.uv_bounds = UV_BOUNDS_ABSENT,
    }
    out.trim_curves = f.trims.iter().map(|t| t.to_kernel()).collect();
    let attributes = f.attributes.as_ref();
    out.attributes = attributes
        .unwrap_or(&super::attribute_rows::FaceAttributesRow::ABSENT)
        .to_kernel();
    out.adjacent_faces = f.adjacent.iter().copied().collect();
    Ok(out)
}

fn shell(id: u32, s: &ShellRow) -> Result<Shell, ExportError> {
    let kind = match (s.non_manifold, s.shell_type) {
        (false, ShellTypeRow::Closed) => ShellType::Closed,
        (false, ShellTypeRow::Open) => ShellType::Open,
        (true, ShellTypeRow::Open) => ShellType::NonManifold,
        (true, ShellTypeRow::Closed) => return Err(refused(format!("shell {id} is of two kinds"))),
    };
    let mut out = Shell::with_capacity(id, kind, s.faces.len());
    out.faces = ids(&s.faces)?;
    out.parent_solid = s.parent_solid;
    Ok(out)
}

fn solid(id: SolidId, s: &SolidRow) -> Result<Solid, ExportError> {
    let shells = ids(&s.shells)?;
    let Some((&outer, hollows)) = shells.split_first() else {
        return Err(refused(format!("solid {id} has no shell")));
    };
    let mut out = Solid::new(id, outer);
    out.inner_shells = hollows.to_vec();
    out.peer_shells = ids(&s.peer_shells)?;
    out.name = s.feature_type.clone();
    s.state.onto(&mut out)?;
    Ok(out)
}

/// Every solid's shells, faces, loops, edges, vertices, curves and surfaces
/// are there. What belongs to no solid (an operation's leavings) may name
/// things that are gone, as it does in the model it is written from; what a
/// solid is made of may not.
fn every_solid_is_whole(m: &BRepModel) -> Result<(), ExportError> {
    let gone = |solid: SolidId, what: &str, id: u32| {
        refused(format!(
            "solid {solid} is made of {what} {id}, which is not there"
        ))
    };
    for (id, solid) in m.solids.iter() {
        for shell in solid.all_shells() {
            let faces = &m
                .shells
                .get(shell)
                .ok_or_else(|| gone(id, "shell", shell))?
                .faces;
            for &f in faces {
                let face = m.faces.get(f).ok_or_else(|| gone(id, "face", f))?;
                if m.surfaces.get(face.surface_id).is_none() {
                    return Err(gone(id, "surface", face.surface_id));
                }
                for l in face.all_loops() {
                    let edges = &m.loops.get(l).ok_or_else(|| gone(id, "loop", l))?.edges;
                    for &e in edges {
                        let edge = m.edges.get(e).ok_or_else(|| gone(id, "edge", e))?;
                        if m.curves.get(edge.curve_id).is_none() {
                            return Err(gone(id, "curve", edge.curve_id));
                        }
                        for v in [edge.start_vertex, edge.end_vertex] {
                            if m.vertices.get(v).is_none() {
                                return Err(gone(id, "vertex", v));
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

//! From the kernel's model to the rows of a file.

use super::attribute_rows::{
    EdgeAttributesRow, FaceAttributesRow, SolidStateRow, TrimRow, VertexAttributeRow,
};
use super::curve_rows::{is_stand_in, xyz, CurveRow};
use super::rows::{
    EdgeRow, FaceRow, LoopRow, MetadataRow, ModelRows, ShellRow, ShellTypeRow, SolidRow,
    UvBoundsRow, VertexRow, TOLERANCE_ABSENT, UV_BOUNDS_ABSENT,
};
use super::state_rows::StateRow;
use super::surface_rows::SurfaceRow;
use super::{refused, same};
use crate::formats::ros_snapshot::id_to_uuid;
use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
use geometry_engine::primitives::face::{Face, FaceOrientation};
use geometry_engine::primitives::r#loop::{Loop, LoopType};
use geometry_engine::primitives::shell::{Shell, ShellType};
use geometry_engine::primitives::solid::Solid;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::primitives::vertex::Vertex;
use shared_types::ExportError;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

fn uuid(id: u32) -> Uuid {
    id_to_uuid(u64::from(id))
}

fn uuids(ids: &[u32]) -> Vec<Uuid> {
    ids.iter().map(|&id| uuid(id)).collect()
}

/// `value` where it is not what a reader takes a missing one for.
fn unless(value: f64, absent: f64) -> Option<f64> {
    (!same(&[value], &[absent])).then_some(value)
}

/// Every row of `model`.
pub fn capture(model: &BRepModel) -> Result<ModelRows, ExportError> {
    let named = |what: String| {
        move |e: ExportError| match e {
            ExportError::ExportFailed { reason } => refused(format!("{what}: {reason}")),
            other => other,
        }
    };
    let used = curves_used(model);
    let curves = model
        .curves
        .iter()
        .map(|(id, c)| {
            let row = match CurveRow::of(c) {
                // The rest of the model is whole without it.
                Err(_) if !used.contains(&id) => CurveRow::Unused,
                Ok(_) if !used.contains(&id) && is_stand_in(c) => CurveRow::Unused,
                row => row.map_err(named(format!("curve {id}")))?,
            };
            Ok((uuid(id), row))
        })
        .collect::<Result<_, ExportError>>()?;
    let surfaces = model
        .surfaces
        .iter()
        .map(|(id, s)| {
            let row = SurfaceRow::of(s).map_err(named(format!("surface {id}")))?;
            Ok((uuid(id), row))
        })
        .collect::<Result<_, ExportError>>()?;
    Ok(ModelRows {
        vertices: model
            .vertices
            .iter()
            .map(|(id, v)| (uuid(id), vertex(model, &v)))
            .collect(),
        curves,
        edges: model
            .edges
            .iter()
            .map(|(id, e)| (uuid(id), edge(e)))
            .collect(),
        loops: model
            .loops
            .iter()
            .map(|(id, l)| (uuid(id), loop_row(l)))
            .collect(),
        faces: model
            .faces
            .iter()
            .map(|(id, f)| (uuid(id), face(model, f)))
            .collect(),
        surfaces,
        shells: model
            .shells
            .iter()
            .map(|(id, s)| (uuid(id), shell(s)))
            .collect(),
        solids: model
            .solids
            .iter()
            .map(|(id, s)| (uuid(id), solid(s)))
            .collect(),
        metadata: MetadataRow {
            created_at: 0,
            modified_at: 0,
            units: "millimeters".to_string(),
            tolerance: model.tolerance.distance(),
            properties: BTreeMap::new(),
        },
        state: StateRow::of(model),
    })
}

/// The curves an edge runs along or a face is trimmed by.
fn curves_used(model: &BRepModel) -> HashSet<u32> {
    let trims = model.faces.iter().flat_map(|(_, f)| &f.trim_curves);
    let edges = model.edges.iter().map(|(_, e)| e.curve_id);
    edges.chain(trims.filter_map(|t| t.curve_3d)).collect()
}

fn vertex(model: &BRepModel, v: &Vertex) -> VertexRow {
    VertexRow {
        position: v.position,
        tolerance: v.tolerance,
        params: (!same(&v.params, &[f64::NAN; 2])).then_some(v.params),
        flags: (v.flags != 0).then_some(v.flags),
        attributes: model
            .vertices
            .get_attributes(v.id)
            .map(|all| all.iter().map(VertexAttributeRow::of).collect()),
        apart: !model.vertices.is_findable(v.id),
    }
}

fn edge(e: &Edge) -> EdgeRow {
    EdgeRow {
        start_vertex: uuid(e.start_vertex),
        end_vertex: uuid(e.end_vertex),
        curve: uuid(e.curve_id),
        orientation: matches!(e.orientation, EdgeOrientation::Forward),
        range: [e.param_range.start, e.param_range.end],
        tolerance: unless(e.tolerance, TOLERANCE_ABSENT),
        attributes: EdgeAttributesRow::of(&e.attributes),
        pcurves: e.pcurves.clone(),
    }
}

fn loop_row(l: &Loop) -> LoopRow {
    LoopRow {
        edges: uuids(&l.edges),
        orientations: l.orientations.clone(),
        is_outer: matches!(l.loop_type, LoopType::Outer),
        undecided: matches!(l.loop_type, LoopType::Unknown),
        parent: l.parent_loop,
        children: l.child_loops.clone(),
    }
}

fn face(model: &BRepModel, f: &Face) -> FaceRow {
    let measured = f.measured_uv_bounds().is_some();
    let mut adjacent: Vec<(u32, u32)> = f.adjacent_faces.iter().map(|(&e, &o)| (e, o)).collect();
    adjacent.sort_unstable();
    FaceRow {
        surface: uuid(f.surface_id),
        outer_loop: uuid(f.outer_loop),
        inner_loops: uuids(&f.inner_loops),
        orientation: matches!(f.orientation, FaceOrientation::Forward),
        interior: model.cap_apex_hint.get(&f.id).map(|p| xyz(*p)),
        tolerance: unless(f.tolerance, TOLERANCE_ABSENT),
        uv_bounds: (measured || !same(&f.uv_bounds, &UV_BOUNDS_ABSENT)).then_some(UvBoundsRow {
            is: f.uv_bounds,
            measured,
        }),
        trims: f.trim_curves.iter().map(TrimRow::of).collect(),
        attributes: FaceAttributesRow::of(&f.attributes),
        adjacent,
    }
}

fn shell(s: &Shell) -> ShellRow {
    let closed = matches!(s.shell_type, ShellType::Closed);
    ShellRow {
        faces: uuids(&s.faces),
        is_closed: closed,
        shell_type: if closed {
            ShellTypeRow::Closed
        } else {
            ShellTypeRow::Open
        },
        non_manifold: matches!(s.shell_type, ShellType::NonManifold),
        parent_solid: s.parent_solid,
    }
}

fn solid(s: &Solid) -> SolidRow {
    let mut shells = vec![uuid(s.outer_shell)];
    shells.extend(uuids(&s.inner_shells));
    SolidRow {
        shells,
        feature_type: s.name.clone(),
        peer_shells: uuids(&s.peer_shells),
        state: SolidStateRow::of(s),
    }
}

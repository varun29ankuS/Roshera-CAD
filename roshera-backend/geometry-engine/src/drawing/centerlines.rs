//! Drawing centerlines (#22) — the chain-line axes of circular features.
//!
//! A mechanical drawing marks the axis of every hole and shaft with a thin
//! chain (dash-dot) centerline, and the centre of a circular feature seen
//! end-on with a small cross (a "centre mark"). These are derived ANALYTICALLY
//! from each cylindrical face's exact axis + radius — never from the rasterised
//! view — and projected through the SAME view matrix as the edges, so each
//! centerline lands on the feature it belongs to and names the B-Rep face it
//! came from (recoverable, not decorative).
//!
//! Behaviour follows drafting convention:
//!   * axis points roughly AT the camera (feature reads as a circle) → a centre
//!     mark: a small cross at the projected axis point, sized to overshoot the
//!     rim;
//!   * otherwise (feature reads as a rectangle / side-on) → an axis centerline:
//!     the projected axis segment spanning the feature's axial extent, with a
//!     short overshoot past each end.

use super::projection::{project_point, view_matrix_for_projection};
use super::types::ProjectionType;
use crate::math::Vector3;
use crate::primitives::face::Face;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Cylinder;
use crate::primitives::topology_builder::BRepModel;
use serde::{Deserialize, Serialize};

/// [`Centerline::kind`] of a centre plane a location scheme measures from: one
/// line across the view that sees it edge on.
pub(crate) const CENTRE_PLANE: &str = "centre_plane";

/// A centerline annotation in view-space (mm, pre-scale) — the same frame as the
/// projected polylines, so the renderer maps both uniformly.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Centerline {
    /// "axis" (chain line through a side-on feature) | "center_mark" (cross at
    /// an end-on circular feature) | "pitch_circle" (a bolt circle's pitch
    /// circle on the face view; its single segment is `[cx, cy, r, 0]`) |
    /// "centre_plane" (the line a location scheme's features lie either side
    /// of).
    pub kind: String,
    /// One or more line segments `[x1, y1, x2, y2]` in view-space mm. An axis is
    /// a single segment; a centre mark is two crossed segments.
    pub segments: Vec<[f64; 4]>,
    /// B-Rep face id(s) this centerline belongs to (recoverable).
    pub entities: Vec<u32>,
}

/// Signed axial extent `(lo, hi)` of a face along `axis` through `origin`,
/// taken from the face's own loop-edge vertices: `min/max of (V − O)·D`.
///
/// `pub(crate)`: reused by `section_view::section_centerlines`, which needs
/// the SAME per-face axial-span math but through its own (u, v) mapping
/// (`view_matrix_for_projection`'s `Custom` variant carries no translation,
/// so it cannot stand in for a section whose cutting plane is off-origin).
pub(crate) fn face_axial_extent(
    model: &BRepModel,
    face: &Face,
    origin: crate::math::Point3,
    axis: Vector3,
) -> Option<(f64, f64)> {
    let d = axis.normalize().ok()?;
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    let mut loops = vec![face.outer_loop];
    loops.extend_from_slice(&face.inner_loops);
    for lid in loops {
        let lp = match model.loops.get(lid) {
            Some(l) => l,
            None => continue,
        };
        for &eid in &lp.edges {
            let edge = match model.edges.get(eid) {
                Some(e) => e,
                None => continue,
            };
            for vid in [edge.start_vertex, edge.end_vertex] {
                if let Some(v) = model.vertices.get(vid) {
                    let p = crate::math::Point3::new(v.position[0], v.position[1], v.position[2]);
                    let s = (p - origin).dot(&d);
                    if s < lo {
                        lo = s;
                    }
                    if s > hi {
                        hi = s;
                    }
                }
            }
        }
    }
    if lo.is_finite() && hi.is_finite() && hi > lo {
        Some((lo, hi))
    } else {
        None
    }
}

/// Extend a 2D segment `a→b` outward by `frac` of its length plus a fixed
/// overshoot, returning `[x1, y1, x2, y2]`. `pub(crate)`: shared with
/// `section_view::section_centerlines` (see `face_axial_extent`).
pub(crate) fn extend_segment(a: [f64; 2], b: [f64; 2], frac: f64, min_overshoot: f64) -> [f64; 4] {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-9 {
        return [a[0], a[1], b[0], b[1]];
    }
    let ux = dx / len;
    let uy = dy / len;
    let e = len * frac + min_overshoot;
    [a[0] - ux * e, a[1] - uy * e, b[0] + ux * e, b[1] + uy * e]
}

/// Derive the centerlines for `solid_id` in the given view. One entry per
/// cylindrical face (holes / shafts); planar and spherical faces have no axis.
pub fn centerlines(
    model: &BRepModel,
    solid_id: SolidId,
    projection: ProjectionType,
) -> Vec<Centerline> {
    let solid = match model.solids.get(solid_id) {
        Some(s) => s,
        None => return Vec::new(),
    };
    let vm = view_matrix_for_projection(projection);
    let mut cands: Vec<Centerline> = Vec::new();
    // A corner round or a pocket corner (an arc of half a turn or less) is
    // not a hole or a shaft: it gets no centre mark and no axis line. Drawn
    // for every cylindrical face, the marks of a part's large blend radii
    // ran far outside its outline.
    let arcs: std::collections::HashSet<u32> = super::arcs::cylinder_walls(model, solid_id)
        .into_iter()
        .filter(|w| w.is_radius())
        .flat_map(|w| w.faces)
        .collect();

    let mut shells = vec![solid.outer_shell];
    shells.extend_from_slice(&solid.inner_shells);
    shells.extend_from_slice(&solid.peer_shells);
    for sh in shells {
        let shell = match model.shells.get(sh) {
            Some(s) => s,
            None => continue,
        };
        for &fid in &shell.faces {
            if arcs.contains(&fid) {
                continue;
            }
            let face = match model.faces.get(fid) {
                Some(f) => f,
                None => continue,
            };
            let surf = match model.surfaces.get(face.surface_id) {
                Some(s) => s,
                None => continue,
            };
            let cyl = match surf.as_any().downcast_ref::<Cylinder>() {
                Some(c) => c,
                None => continue,
            };
            let axis = match cyl.axis.normalize() {
                Ok(a) => a,
                Err(_) => continue,
            };
            // Axial extent from this face's edges; fall back to height_limits.
            let (lo, hi) = face_axial_extent(model, face, cyl.origin, axis)
                .or_else(|| cyl.height_limits.map(|h| (h[0], h[1])))
                .unwrap_or((0.0, 0.0));
            if (hi - lo).abs() < 1e-9 {
                continue;
            }

            // How far the axis tilts out of the image plane: |view-space Z|.
            // 1 → straight at the camera (circle); 0 → in-plane (side-on).
            let out_of_plane = vm.transform_vector(&axis).z.abs();

            let cl = if out_of_plane > 0.966 {
                // End-on: centre mark cross, sized to overshoot the rim.
                let mid = cyl.origin + axis * (0.5 * (lo + hi));
                let c = project_point(projection, mid);
                let r = cyl.radius * 1.18;
                Centerline {
                    kind: "center_mark".to_string(),
                    segments: vec![
                        [c[0] - r, c[1], c[0] + r, c[1]],
                        [c[0], c[1] - r, c[0], c[1] + r],
                    ],
                    entities: vec![fid],
                }
            } else {
                // Side-on (or oblique): axis chain line spanning the extent.
                let p_lo = project_point(projection, cyl.origin + axis * lo);
                let p_hi = project_point(projection, cyl.origin + axis * hi);
                let seg = extend_segment(p_lo, p_hi, 0.10, 1.5);
                // If the axis projects to ~nothing (axis nearly straight at the
                // camera but below the circle threshold), skip — no useful line.
                let dx = seg[2] - seg[0];
                let dy = seg[3] - seg[1];
                if (dx * dx + dy * dy).sqrt() < 2.0 {
                    continue;
                }
                Centerline {
                    kind: "axis".to_string(),
                    segments: vec![seg],
                    entities: vec![fid],
                }
            };

            cands.push(cl);
        }
    }
    // Collapse coaxial features to one centerline per axis: coincident centre
    // marks (same projected centre) and collinear axis lines merge, keeping the
    // dominant geometry (largest mark / longest axis) and UNIONing the face
    // entities so the survivor still names every feature on that axis.
    dedup_centerlines(cands)
}

/// Two centre lines or marks this close (view mm) are one.
const SAME_CENTRE_MM: f64 = 0.01;

/// One centre line for both, when they mark one axis: two marks on one centre
/// (the larger is kept), or two lines on one straight line that overlap or
/// touch (the line over both). Two holes apart on one axis keep a line each.
fn joined(a: &Centerline, b: &Centerline) -> Option<Centerline> {
    if a.kind != b.kind {
        return None;
    }
    let (&s, &t) = (a.segments.first()?, b.segments.first()?);
    let half = |s: [f64; 4]| [0.5 * (s[2] - s[0]), 0.5 * (s[3] - s[1])];
    let mid = |s: [f64; 4]| [0.5 * (s[0] + s[2]), 0.5 * (s[1] + s[3])];
    let len = |d: [f64; 2]| d[0].hypot(d[1]);
    let (big, small) = if len(half(t)) > len(half(s)) {
        (b, a)
    } else {
        (a, b)
    };
    let (&s, &t) = (big.segments.first()?, small.segments.first()?);
    let (h, c, m) = (half(s), mid(s), mid(t));
    let segments = if a.kind == "center_mark" {
        if len([m[0] - c[0], m[1] - c[1]]) > SAME_CENTRE_MM {
            return None;
        }
        big.segments.clone()
    } else {
        let l = len(h);
        if l < 1e-9 {
            return None;
        }
        let u = [h[0] / l, h[1] / l];
        // Each end of the shorter, along the longer from its middle and off it.
        let along = |x: f64, y: f64| (x - c[0]) * u[0] + (y - c[1]) * u[1];
        let off = |x: f64, y: f64| (-(x - c[0]) * u[1] + (y - c[1]) * u[0]).abs();
        if off(t[0], t[1]).max(off(t[2], t[3])) > SAME_CENTRE_MM {
            return None;
        }
        let (p, q) = (along(t[0], t[1]), along(t[2], t[3]));
        let (lo, hi) = (p.min(q), p.max(q));
        if lo > l + SAME_CENTRE_MM || hi < -l - SAME_CENTRE_MM {
            return None;
        }
        if lo >= -l && hi <= l {
            big.segments.clone()
        } else {
            let at = |d: f64| [c[0] + d * u[0], c[1] + d * u[1]];
            let (p, q) = (at(lo.min(-l)), at(hi.max(l)));
            vec![[p[0], p[1], q[0], q[1]]]
        }
    };
    let mut entities = a.entities.clone();
    entities.extend(b.entities.iter().filter(|e| !a.entities.contains(e)));
    Some(Centerline {
        kind: a.kind.clone(),
        segments,
        entities,
    })
}

/// One centre line per axis, naming every face on it.
///
/// `pub(crate)`: shared with `section_view::section_centerlines` (see
/// `face_axial_extent`) -- a section view collapses coaxial features exactly
/// the way an orthographic view does, so the rule must match.
///
/// The axes used to be told apart by their places written to two decimals:
/// two lines on one axis were drawn over each other, or not, by where the part
/// stood, and of two holes apart on one axis only the longer had a line.
pub(crate) fn dedup_centerlines(cands: Vec<Centerline>) -> Vec<Centerline> {
    let mut out: Vec<Centerline> = Vec::new();
    for mut cl in cands {
        let mut place = out.len();
        // The line over both may reach one that neither did.
        while let Some((i, both)) = out
            .iter()
            .enumerate()
            .find_map(|(i, o)| Some((i, joined(o, &cl)?)))
        {
            out.remove(i);
            place = place.min(i);
            cl = both;
        }
        out.insert(place.min(out.len()), cl);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Point3, Vector3};
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    fn sid(g: GeometryId) -> SolidId {
        match g {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        }
    }

    fn axis(s: [f64; 4], face: u32) -> Centerline {
        Centerline {
            kind: "axis".to_string(),
            segments: vec![s],
            entities: vec![face],
        }
    }

    /// Lines on one axis become one wherever the part stands, whichever way
    /// they run; a hole apart on the same axis keeps its own line.
    ///
    /// Mutation: compare places rounded to two decimals -> two lines at some
    /// place -> RED; take the overlap test away -> the hole apart loses its
    /// line -> RED.
    #[test]
    fn one_axis_has_one_line_wherever_it_stands() {
        for k in 0..200 {
            let x = 0.0013 * f64::from(k);
            let got = dedup_centerlines(vec![
                axis([x, 0.0, x, 10.0], 1),
                axis([x + 1e-9, 12.0, x - 1e-9, 4.0], 2),
                axis([x, 30.0, x, 40.0], 3),
                axis([x + 0.5, 0.0, x + 0.5, 10.0], 4),
            ]);
            assert_eq!(got.len(), 3, "at {x}: {got:?}");
            let s = got[0].segments[0];
            let (lo, hi) = (s[1].min(s[3]), s[1].max(s[3]));
            assert!(lo.abs() < 1e-9 && (hi - 12.0).abs() < 1e-9, "{s:?}");
            assert_eq!(got[0].entities, vec![1, 2]);
            assert_eq!(got[1].entities, vec![3]);
        }
    }

    /// A line that closes the gap between two makes one of all three.
    #[test]
    fn a_line_between_two_joins_them() {
        let got = dedup_centerlines(vec![
            axis([0.0, 0.0, 5.0, 0.0], 1),
            axis([9.0, 0.0, 14.0, 0.0], 2),
            axis([4.0, 0.0, 10.0, 0.0], 3),
        ]);
        assert_eq!(got.len(), 1, "{got:?}");
        let s = got[0].segments[0];
        assert!((s[0].min(s[2])).abs() < 1e-9 && (s[0].max(s[2]) - 14.0).abs() < 1e-9);
        let mut faces = got[0].entities.clone();
        faces.sort_unstable();
        assert_eq!(faces, vec![1, 2, 3]);
    }

    #[test]
    fn cylinder_end_on_gets_center_mark() {
        // Cylinder along Z. Top view (camera +Z, looking −Z) → axis straight at
        // the camera → a centre-mark cross, sized to overshoot the rim (r=10).
        let mut m = BRepModel::new();
        let c = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ZERO, Vector3::Z, 10.0, 30.0)
            .expect("cyl"));
        let cls = centerlines(&m, c, ProjectionType::Top);
        assert!(!cls.is_empty(), "cylinder has a centerline in Top");
        let mark = cls
            .iter()
            .find(|cl| cl.kind == "center_mark")
            .expect("centre mark in end-on view");
        assert_eq!(
            mark.segments.len(),
            2,
            "centre mark is a cross (2 segments)"
        );
        // Cross is centred on the axis (origin projects to (0,0) in Top) and
        // overshoots the rim (half-length > radius).
        let h = &mark.segments[0];
        let half = (h[2] - h[0]).abs() * 0.5;
        assert!(half > 10.0, "cross overshoots the Ø rim: half={half}");
        assert!(!mark.entities.is_empty(), "centre mark names its face");
    }

    #[test]
    fn cylinder_side_on_gets_axis_line() {
        // Same cylinder, Front view (camera +Y) → axis is vertical in-plane →
        // an axis chain line spanning the 30-tall extent with overshoot.
        let mut m = BRepModel::new();
        let c = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ZERO, Vector3::Z, 10.0, 30.0)
            .expect("cyl"));
        let cls = centerlines(&m, c, ProjectionType::Front);
        let axis = cls
            .iter()
            .find(|cl| cl.kind == "axis")
            .expect("axis line in side view");
        assert_eq!(axis.segments.len(), 1);
        let s = axis.segments[0];
        let len = ((s[2] - s[0]).powi(2) + (s[3] - s[1]).powi(2)).sqrt();
        // Spans the 30 extent plus overshoot both ends (>30, <30+2*5).
        assert!(
            len > 30.0 && len < 45.0,
            "axis spans extent+overshoot: {len}"
        );
        // The axis is vertical in Front (X≈const).
        assert!((s[2] - s[0]).abs() < 1e-6, "Front axis is vertical");
    }

    #[test]
    fn bored_plate_bore_has_center_mark_in_top() {
        use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
        let mut m = BRepModel::new();
        let plate = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(50.0, 50.0, 16.0)
            .expect("plate"));
        let bore = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -20.0), Vector3::Z, 8.0, 80.0)
            .expect("bore"));
        let part = boolean_operation(
            &mut m,
            plate,
            bore,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("bore");
        let cls = centerlines(&m, part, ProjectionType::Top);
        // The bore's cylindrical wall reads end-on in Top → a centre mark at the
        // origin sized to its Ø16 rim.
        let mark = cls
            .iter()
            .find(|cl| cl.kind == "center_mark")
            .expect("bore centre mark in Top");
        let h = &mark.segments[0];
        let half = (h[2] - h[0]).abs() * 0.5;
        assert!(
            half > 8.0 && half < 12.0,
            "cross sized to Ø16 bore: half={half}"
        );
    }
}

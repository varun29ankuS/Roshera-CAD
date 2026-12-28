// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A section of a closed solid closes, and has the area geometry says.
//!
//! 21 of the 60 drawing-bench parts were refused a section because "cut
//! chain(s) do not close": a curved face's piece of the cut ended on a chord
//! between two samples of its curve, 1.39e-4 of the radius away from the edge
//! it shares with the next face. Every area here is analytic.

use std::f64::consts::PI;

use geometry_engine::drawing::authored_view::{plan_view, Cut, PageDirection, ViewSpec};
use geometry_engine::drawing::dimensioning::standard_drawing_on_sheet;
use geometry_engine::drawing::types::{Drawing, Polyline2d, ProjectionAngle, SheetSize};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::extrude::{
    create_face_from_profile_with_plane, extrude_face, ExtrudeOptions,
};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::operations::section::section_solid_by_plane;
use geometry_engine::operations::OperationError;
use geometry_engine::primitives::curve::{Arc, Curve, Line, ParameterRange};
use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
use geometry_engine::primitives::r#loop::{Loop, LoopType};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::{Cylinder, Torus};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

const UP: Vector3 = Vector3::Z;
const DOWN: Vector3 = Vector3 {
    x: 0.0,
    y: 0.0,
    z: -1.0,
};

fn line(m: &mut BRepModel, a: (f64, f64), b: (f64, f64)) -> u32 {
    let va = m.vertices.add_or_find(a.0, a.1, 0.0, 1e-9);
    let vb = m.vertices.add_or_find(b.0, b.1, 0.0, 1e-9);
    let cid = m.curves.add(Box::new(Line::new(
        Point3::new(a.0, a.1, 0.0),
        Point3::new(b.0, b.1, 0.0),
    )));
    m.edges.add(Edge::new(
        0,
        va,
        vb,
        cid,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ))
}

fn arc(m: &mut BRepModel, c: (f64, f64), r: f64, normal: Vector3, start: f64, sweep: f64) -> u32 {
    let curve = Arc::new(Point3::new(c.0, c.1, 0.0), normal, r, start, sweep).expect("arc");
    let p0 = curve.point_at(0.0).expect("arc start");
    let p1 = curve.point_at(1.0).expect("arc end");
    let va = m.vertices.add_or_find(p0.x, p0.y, 0.0, 1e-9);
    let vb = m.vertices.add_or_find(p1.x, p1.y, 0.0, 1e-9);
    let cid = m.curves.add(Box::new(curve));
    m.edges.add(Edge::new(
        0,
        va,
        vb,
        cid,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ))
}

fn polygon(m: &mut BRepModel, pts: &[(f64, f64)]) -> Vec<u32> {
    (0..pts.len())
        .map(|i| line(m, pts[i], pts[(i + 1) % pts.len()]))
        .collect()
}

/// Extrude a z = 0 profile (and holes) up by `h`; the part is sound.
fn prism(m: &mut BRepModel, outer: Vec<u32>, holes: Vec<Vec<u32>>, h: f64) -> SolidId {
    let face =
        create_face_from_profile_with_plane(m, outer, Point3::ZERO, UP).expect("profile face");
    for hole in holes {
        let mut lp = Loop::new(0, LoopType::Inner);
        for e in hole {
            lp.add_edge(e, true);
        }
        let lp = m.loops.add(lp);
        m.faces.get_mut(face).expect("face").add_inner_loop(lp);
    }
    let part = extrude_face(
        m,
        face,
        ExtrudeOptions {
            direction: UP,
            distance: h,
            ..ExtrudeOptions::default()
        },
    )
    .expect("extrude");
    assert!(m.certify_solid(part).is_sound(), "fixture: a sound part");
    part
}

/// The filled area and the number of separate regions of a cut.
fn cut(m: &BRepModel, s: SolidId, o: [f64; 3], n: [f64; 3]) -> (f64, usize) {
    let caps = section_solid_by_plane(
        m,
        s,
        Point3::new(o[0], o[1], o[2]),
        Vector3::new(n[0], n[1], n[2]),
        Tolerance::default(),
    )
    .unwrap_or_else(|e| panic!("cut at {o:?} normal {n:?}: {e}"));
    let area = caps
        .iter()
        .flat_map(|c| {
            c.indices.iter().map(|t| {
                let [a, b, d] = t.map(|i| c.vertices[i as usize]);
                (b - a).cross(&(d - a)).magnitude() * 0.5
            })
        })
        .sum();
    (area, caps.len())
}

#[track_caller]
fn assert_area(got: (f64, usize), want: f64, regions: usize, what: &str) {
    assert!(
        (got.0 - want).abs() <= 1e-3 * want,
        "{what}: area {:.4}, expected {want:.4}",
        got.0
    );
    assert_eq!(got.1, regions, "{what}: separate regions");
}

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// 40 x 30 x 20 with its four vertical edges rounded R3.
fn rounded_plate(m: &mut BRepModel) -> SolidId {
    let outer = vec![
        line(m, (-17.0, -15.0), (17.0, -15.0)),
        arc(m, (17.0, -12.0), 3.0, UP, -0.5 * PI, 0.5 * PI),
        line(m, (20.0, -12.0), (20.0, 12.0)),
        arc(m, (17.0, 12.0), 3.0, UP, 0.0, 0.5 * PI),
        line(m, (17.0, 15.0), (-17.0, 15.0)),
        arc(m, (-17.0, 12.0), 3.0, UP, 0.5 * PI, 0.5 * PI),
        line(m, (-20.0, 12.0), (-20.0, -12.0)),
        arc(m, (-17.0, -12.0), 3.0, UP, PI, 0.5 * PI),
    ];
    prism(m, outer, vec![], 20.0)
}

/// Put every round on a whole, endless cylinder: the kernel's own rounds
/// stop at their edges, a STEP file's `CYLINDRICAL_SURFACE` does not.
fn endless_rounds(m: &mut BRepModel) {
    let rounds: Vec<(u32, Cylinder)> = m
        .faces
        .iter()
        .filter_map(|(id, f)| {
            let c = m.surfaces.get(f.surface_id)?.as_any();
            Some((id, *c.downcast_ref::<Cylinder>()?))
        })
        .collect();
    assert_eq!(rounds.len(), 4, "fixture: four rounds");
    for (id, c) in rounds {
        let whole = Cylinder::new(c.origin, c.axis, c.radius).expect("cylinder");
        let surface = m.surfaces.add(Box::new(whole));
        m.faces.get_mut(id).expect("face").surface_id = surface;
    }
}

/// Mutation: take the other half of a closed curve's arcs -> the rounds go
/// the long way about -> RED.
#[test]
fn a_cut_square_to_a_round_closes() {
    let mut m = BRepModel::new();
    let s = rounded_plate(&mut m);
    square_oblique_and_along(&m, s);
    endless_rounds(&mut m);
    square_oblique_and_along(&m, s);
}

fn square_oblique_and_along(m: &BRepModel, s: SolidId) {
    let full = 1200.0 - (4.0 - PI) * 9.0;
    assert_area(
        cut(m, s, [0.0, 0.0, 7.0], [0.0, 0.0, 1.0]),
        full,
        1,
        "square",
    );
    let n = Vector3::new(0.1, 0.2, 1.0).normalize().unwrap();
    assert_area(
        cut(m, s, [0.0, 0.0, 10.0], [n.x, n.y, n.z]),
        full / n.z,
        1,
        "oblique",
    );
    // Along the round, between its axis and its tangent edge.
    assert_area(
        cut(m, s, [19.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
        2.0 * (12.0 + 5.0_f64.sqrt()) * 20.0,
        1,
        "along",
    );
}

/// The plane through the rounds' own axes, tangent edges and end faces: every
/// vertex, edge or face it holds is on one side of it, for all faces alike.
#[test]
fn a_cut_on_a_tangent_edge_or_an_end_face_closes() {
    let mut m = BRepModel::new();
    let s = rounded_plate(&mut m);
    let full = 1200.0 - (4.0 - PI) * 9.0;
    assert_area(
        cut(&m, s, [17.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
        600.0,
        1,
        "on the tangent edges",
    );
    assert_area(
        cut(&m, s, [0.0, 0.0, 20.0], [0.0, 0.0, 1.0]),
        full,
        1,
        "top",
    );
    assert_area(
        cut(&m, s, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        full,
        1,
        "bottom",
    );
}

/// A bore made of two half cylinders: both arcs of its cut have the same two
/// ends. Mutation: call pieces with the same ends duplicates -> RED.
#[test]
fn two_half_bore_walls_give_a_whole_circle() {
    let mut m = BRepModel::new();
    let outer = polygon(
        &mut m,
        &[(-20.0, -15.0), (20.0, -15.0), (20.0, 15.0), (-20.0, 15.0)],
    );
    let hole = vec![
        arc(&mut m, (0.0, 0.0), 5.0, DOWN, 0.0, PI),
        arc(&mut m, (0.0, 0.0), 5.0, DOWN, PI, PI),
    ];
    let s = prism(&mut m, outer, vec![hole], 20.0);
    assert_area(
        cut(&m, s, [0.0, 0.0, 7.0], [0.0, 0.0, 1.0]),
        1200.0 - 25.0 * PI,
        1,
        "square to the bore",
    );
    // The plane holds the bore's axis; then both of its seams.
    assert_area(
        cut(&m, s, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
        400.0,
        2,
        "through the axis",
    );
    assert_area(
        cut(&m, s, [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        600.0,
        2,
        "through the seams",
    );
}

fn sheet(m: &BRepModel, s: SolidId) -> Drawing {
    standard_drawing_on_sheet(
        m,
        s,
        uuid::Uuid::nil(),
        ProjectionAngle::default(),
        SheetSize::A2.landscape(),
        1.0,
    )
    .expect("sheet")
}

/// Page x of every full-height upright line, hidden or not.
fn uprights(lines: &[Polyline2d], tall: f64) -> Vec<f64> {
    lines
        .iter()
        .filter_map(|p| {
            let (a, b) = (p.points.first()?, p.points.last()?);
            ((a[0] - b[0]).abs() < 1e-6 && ((a[1] - b[1]).abs() - tall).abs() < 1e-6)
                .then_some(a[0])
        })
        .collect()
}

fn has(x: &[f64], at: f64) -> bool {
    x.iter().any(|x| (x - at).abs() < 1e-6)
}

/// TOP cut through the middle of the smallest round face, seen from the other
/// side when `flip`.
fn cut_beside(
    m: &BRepModel,
    s: SolidId,
    d: &Drawing,
    along: PageDirection,
    flip: bool,
) -> Vec<Polyline2d> {
    let round = m
        .faces
        .iter()
        .filter_map(|(id, f)| {
            let surface = m.surfaces.get(f.surface_id)?;
            Some((id, surface.as_any().downcast_ref::<Cylinder>()?.radius))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(id, _)| id)
        .expect("a round face");
    assert!(m.solids.get(s).is_some());
    let spec = ViewSpec::Section {
        on: "TOP".to_string(),
        cuts: vec![Cut {
            through: vec![round],
            along: Some(along),
            offset_mm: None,
        }],
        flip,
        half: false,
    };
    let plan = plan_view(m, d, &spec, None, None, None).expect("a section");
    let id = plan.edit.authored_views[0].id;
    let mut views = plan.drawing.views.iter();
    let view = views.find(|v| v.id.0 == id).expect("on the sheet");
    view.polylines.clone()
}

/// The two halves of a bore meet along lines at (5, 0) and (-5, 0). Those are
/// the bore's outline from the FRONT, and are drawn; from the RIGHT and in a
/// section across them they stand in its middle and are no edge at all.
///
/// Mutation: draw the joints -> a line at 0 -> RED; drop them in every view ->
/// the FRONT loses the bore -> RED.
#[test]
fn two_halves_of_a_bore_show_no_line_between_them() {
    let mut m = BRepModel::new();
    let corners = [(-20.0, -15.0), (20.0, -15.0), (20.0, 15.0), (-20.0, 15.0)];
    let outer = polygon(&mut m, &corners);
    let hole = vec![
        arc(&mut m, (0.0, 0.0), 5.0, DOWN, 0.0, PI),
        arc(&mut m, (0.0, 0.0), 5.0, DOWN, PI, PI),
    ];
    let s = prism(&mut m, outer, vec![hole], 20.0);
    let d = sheet(&m, s);
    for name in ["FRONT", "RIGHT"] {
        let v = d.views.iter().find(|v| v.name == name).expect("view");
        let x = uprights(&v.hidden_polylines, 20.0);
        assert!(
            has(&x, 5.0) && has(&x, -5.0),
            "{name} shows the bore: {x:?}"
        );
        assert!(!has(&x, 0.0), "{name}: {x:?}");
    }
    let across = cut_beside(&m, s, &d, PageDirection::Vertical, false);
    let x = uprights(&across, 20.0);
    assert!(has(&x, 5.0) && has(&x, -5.0), "the bore's walls: {x:?}");
    assert!(!has(&x, 0.0), "{x:?}");
}

/// A round bar of two halves, cut through a small bore 2 mm beside its middle:
/// where the larger part is left standing, its widest lines are the two joints,
/// and are drawn.
///
/// Mutation: drop the joints of a section wherever they are -> RED.
#[test]
fn the_halves_of_a_bar_keep_its_outline_behind_a_cut() {
    let mut m = BRepModel::new();
    let outline = vec![
        arc(&mut m, (0.0, 0.0), 10.0, UP, 0.0, PI),
        arc(&mut m, (0.0, 0.0), 10.0, UP, PI, PI),
    ];
    let bore = vec![
        arc(&mut m, (0.0, 2.0), 1.0, DOWN, 0.0, PI),
        arc(&mut m, (0.0, 2.0), 1.0, DOWN, PI, PI),
    ];
    let s = prism(&mut m, outline, vec![bore], 20.0);
    let d = sheet(&m, s);
    let wide = [false, true].map(|flip| {
        let lines = cut_beside(&m, s, &d, PageDirection::Horizontal, flip);
        let x = uprights(&lines, 20.0);
        has(&x, 10.0) && has(&x, -10.0)
    });
    assert_eq!(wide.iter().filter(|w| **w).count(), 1, "{wide:?}");
}

/// A cutting line that meets corners: through two opposite edges of a box,
/// through a concave corner, and along a step's face.
#[test]
fn a_cut_through_corners_closes() {
    let mut m = BRepModel::new();
    let outer = polygon(
        &mut m,
        &[
            (0.0, 0.0),
            (30.0, 0.0),
            (30.0, 10.0),
            (10.0, 10.0),
            (10.0, 30.0),
            (0.0, 30.0),
        ],
    );
    let s = prism(&mut m, outer, vec![], 20.0);
    let r = 0.5_f64.sqrt();
    // From the corner at the origin to the concave corner at (10, 10).
    assert_area(
        cut(&m, s, [0.0, 0.0, 0.0], [r, -r, 0.0]),
        200.0 * 2.0_f64.sqrt(),
        1,
        "corner to concave corner",
    );
    // x + y = 20 touches the concave corner from its material side: one strip.
    assert_area(
        cut(&m, s, [10.0, 10.0, 0.0], [r, r, 0.0]),
        2.0 * 200.0 * 2.0_f64.sqrt(),
        1,
        "across the concave corner",
    );
    // Along the step's face, y = 10: what stands behind the plane is the
    // 30-long leg when it faces +y, the 10-long one when it faces -y.
    assert_area(
        cut(&m, s, [0.0, 10.0, 0.0], [0.0, 1.0, 0.0]),
        600.0,
        1,
        "step, +y",
    );
    assert_area(
        cut(&m, s, [0.0, 10.0, 0.0], [0.0, -1.0, 0.0]),
        200.0,
        1,
        "step, -y",
    );
}

/// A thin wall's two outlines are nearly the same loop; both are real.
/// Mutation: drop a loop whose box and area match another's to 1% -> the
/// tube comes back as a full 40 x 40 block -> RED.
#[test]
fn a_thin_wall_keeps_both_outlines() {
    let mut m = BRepModel::new();
    let outer = polygon(
        &mut m,
        &[(-20.0, -20.0), (20.0, -20.0), (20.0, 20.0), (-20.0, 20.0)],
    );
    let (a, b) = (-19.95, 19.95);
    let hole = polygon(&mut m, &[(a, a), (a, b), (b, b), (b, a)]);
    let s = prism(&mut m, outer, vec![hole], 20.0);
    assert_area(
        cut(&m, s, [0.0, 0.0, 7.0], [0.0, 0.0, 1.0]),
        1600.0 - 39.9 * 39.9,
        1,
        "0.05 wall",
    );
}

/// The kernel's own fillet, whose surface is whatever the blend made it.
#[test]
fn a_cut_square_to_a_filleted_edge_closes() {
    let mut m = BRepModel::new();
    let s = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 30.0, 20.0)
            .expect("box"),
    );
    // One top edge along x (y = 15, z = 10).
    let edge = m
        .edges
        .iter()
        .find(|(_, e)| {
            [e.start_vertex, e.end_vertex].iter().all(|v| {
                m.vertices.get(*v).is_some_and(|v| {
                    (v.position[1] - 15.0).abs() < 1e-9 && (v.position[2] - 10.0).abs() < 1e-9
                })
            })
        })
        .map(|(id, _)| id)
        .expect("top edge");
    fillet_edges(
        &mut m,
        s,
        vec![edge],
        FilletOptions {
            fillet_type: FilletType::Constant(3.0),
            radius: 3.0,
            ..Default::default()
        },
    )
    .expect("fillet");
    let want = 600.0 - (1.0 - 0.25 * PI) * 9.0;
    assert_area(
        cut(&m, s, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
        want,
        1,
        "square",
    );
    let n = Vector3::new(1.0, 0.3, 0.2).normalize().unwrap();
    assert_area(
        cut(&m, s, [0.0, 0.0, 0.0], [n.x, n.y, n.z]),
        want / n.x,
        1,
        "oblique",
    );
}

/// A round on a bar's rim is a narrow band of a torus. Below it the plane
/// still meets the whole torus, in two circles that are not on the part. The
/// band is asked with its seam and, as many STEP files write it (NIST FTC 11),
/// without one: two rims and nothing between them. Mutation: read a torus band
/// by counting the borders above -> RED.
#[test]
fn a_cut_below_a_rounded_rim_takes_nothing_from_its_torus() {
    let mut m = BRepModel::new();
    let s = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ZERO, UP, 20.0, 20.0)
            .expect("bar"),
    );
    let rim = m
        .edges
        .iter()
        .find(|(_, e)| {
            e.evaluate(0.3, &m.curves)
                .is_ok_and(|p| (p.z - 20.0).abs() < 1e-9 && (p.x.hypot(p.y) - 20.0).abs() < 1e-9)
        })
        .map(|(id, _)| id)
        .expect("top rim");
    fillet_edges(
        &mut m,
        s,
        vec![rim],
        FilletOptions {
            fillet_type: FilletType::Constant(3.0),
            radius: 3.0,
            ..Default::default()
        },
    )
    .expect("fillet");
    below_and_through_the_round(&m, s);
    without_torus_seam(&mut m);
    below_and_through_the_round(&m, s);
}

/// Take the seam out of the one torus face: each rim becomes a loop.
fn without_torus_seam(m: &mut BRepModel) {
    let face = m
        .faces
        .iter()
        .find(|(_, f)| {
            m.surfaces
                .get(f.surface_id)
                .is_some_and(|s| s.as_any().is::<Torus>())
        })
        .map(|(id, _)| id)
        .expect("fixture: the round is a torus");
    let outer = m.faces.get(face).expect("face").outer_loop;
    let lp = m.loops.get(outer).expect("loop");
    let rims: Vec<(u32, bool)> = lp
        .edges
        .iter()
        .zip(&lp.orientations)
        .filter(|(e, _)| lp.edges.iter().filter(|x| x == e).count() == 1)
        .map(|(e, o)| (*e, *o))
        .collect();
    assert_eq!(rims.len(), 2, "fixture: two rims and a seam");
    let lp = m.loops.get_mut(outer).expect("loop");
    lp.edges = vec![rims[0].0];
    lp.orientations = vec![rims[0].1];
    let mut inner = Loop::new(0, LoopType::Inner);
    inner.add_edge(rims[1].0, rims[1].1);
    let inner = m.loops.add(inner);
    m.faces.get_mut(face).expect("face").add_inner_loop(inner);
}

fn below_and_through_the_round(m: &BRepModel, s: SolidId) {
    for z in [10.0, 15.5, 18.5, 19.9] {
        let r = if z > 17.0 {
            17.0 + (9.0 - (z - 17.0_f64).powi(2)).sqrt()
        } else {
            20.0
        };
        assert_area(
            cut(m, s, [0.0, 0.0, z], [0.0, 0.0, 1.0]),
            PI * r * r,
            1,
            "disc",
        );
    }
    let axial = 40.0 * 20.0 - 2.0 * (1.0 - 0.25 * PI) * 9.0;
    assert_area(cut(m, s, [0.0; 3], [1.0, 0.0, 0.0]), axial, 1, "axial");
}

/// Simpson's rule, for the areas that are integrals.
fn integral(f: impl Fn(f64) -> f64, a: f64, b: f64) -> f64 {
    let n = 200_000;
    let h = (b - a) / n as f64;
    let mut sum = f(a) + f(b);
    for i in 1..n {
        sum += f(a + h * i as f64) * if i % 2 == 1 { 4.0 } else { 2.0 };
    }
    sum * h / 3.0
}

/// A shallow dome turned from a long profile: the plane through its axis runs
/// over the pole, where every direction of the other parameter is one point.
#[test]
fn a_domed_lid_is_cut_over_its_pole() {
    use geometry_engine::operations::revolve::{revolve_smooth_solid, RevolveOptions};
    let mut m = BRepModel::new();
    // z = 20 - r²/400 from the axis out to r = 80.
    let rim: Vec<(f64, f64)> = (0..=16)
        .map(|i| {
            let r = 80.0 - 80.0 * i as f64 / 16.0;
            (r, 20.0 - r * r / 400.0)
        })
        .collect();
    let s = revolve_smooth_solid(&mut m, &rim, RevolveOptions::default()).expect("dome");
    let want = 2.0 * integral(|r| 16.0 - r * r / 400.0, 0.0, 80.0);
    for n in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.6, 0.8, 0.0]] {
        let got = cut(&m, s, [0.0; 3], n);
        assert!(
            (got.0 - want).abs() <= 2e-3 * want,
            "over the pole, normal {n:?}: {} against {want}",
            got.0
        );
    }
}

/// Every conic a cone gives, and its two degenerate planes.
#[test]
fn a_cone_is_cut_in_every_conic() {
    let mut m = BRepModel::new();
    // Apex at z = 20, base R10 at z = 0.
    let s = solid(
        TopologyBuilder::new(&mut m)
            .create_cone_3d(Point3::ZERO, UP, 10.0, 0.0, 20.0)
            .expect("cone"),
    );
    assert_area(
        cut(&m, s, [0.0, 0.0, 8.0], [0.0, 0.0, 1.0]),
        36.0 * PI,
        1,
        "circle",
    );
    assert_area(
        cut(&m, s, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
        200.0,
        1,
        "apex",
    );
    let hyperbola = integral(
        |z| 2.0 * ((0.5 * (20.0 - z)).powi(2) - 9.0).max(0.0).sqrt(),
        0.0,
        14.0,
    );
    assert_area(
        cut(&m, s, [3.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
        hyperbola,
        1,
        "hyperbola",
    );
    // z = 6 + 0.5 x stays above the base: with r = 10 - z/2 the cut's shadow
    // is x² + y² = (7 - x/4)², an ellipse.
    let e2 = 1.0 / 16.0;
    let ellipse = PI * 49.0 / (1.0 - e2 as f64).powf(1.5);
    let n = Vector3::new(-0.5, 0.0, 1.0).normalize().unwrap();
    assert_area(
        cut(&m, s, [0.0, 0.0, 6.0], [n.x, n.y, n.z]),
        ellipse / n.z,
        1,
        "ellipse",
    );
    // The same slope lower down, z = 2 + 0.5 x, runs out through the base at
    // x = -4: an ellipse cut short by the rim. The pointed cone's own rim loop
    // runs with the face on its right. Mutation: take every loop to run with
    // the face on its left -> RED.
    let clipped = integral(
        |x| 2.0 * ((9.0 - 0.25 * x).powi(2) - x * x).max(0.0).sqrt(),
        -4.0,
        7.2,
    );
    assert_area(
        cut(&m, s, [0.0, 0.0, 2.0], [n.x, n.y, n.z]),
        clipped / n.z,
        1,
        "ellipse through the rim",
    );
    // Parallel to a ruling: z = 2x + 10, shadow y² = 25 - 10x (r = 5 - x),
    // cut off by the base at x = -5.
    let parabola = integral(|x| 2.0 * (25.0 - 10.0 * x).max(0.0).sqrt(), -5.0, 2.5);
    let n = Vector3::new(-2.0, 0.0, 1.0).normalize().unwrap();
    assert_area(
        cut(&m, s, [0.0, 0.0, 10.0], [n.x, n.y, n.z]),
        parabola / n.z,
        1,
        "parabola",
    );
}

#[test]
fn a_sphere_and_a_torus_are_cut_through_and_off_centre() {
    let mut m = BRepModel::new();
    let ball = solid(
        TopologyBuilder::new(&mut m)
            .create_sphere_3d(Point3::ZERO, 10.0)
            .expect("sphere"),
    );
    for n in [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.6, 0.0, 0.8]] {
        assert_area(cut(&m, ball, [0.0; 3], n), 100.0 * PI, 1, "great circle");
        let o = n.map(|x| x * 6.0);
        assert_area(cut(&m, ball, o, n), 64.0 * PI, 1, "small circle");
    }
    let ring = solid(
        TopologyBuilder::new(&mut m)
            .create_torus_3d(Point3::ZERO, UP, 20.0, 5.0)
            .expect("torus"),
    );
    assert_area(
        cut(&m, ring, [0.0; 3], [0.0, 0.0, 1.0]),
        400.0 * PI,
        1,
        "ring",
    );
    assert_area(
        cut(&m, ring, [0.0, 0.0, 3.0], [0.0, 0.0, 1.0]),
        320.0 * PI,
        1,
        "ring, off centre",
    );
    assert_area(
        cut(&m, ring, [0.0; 3], [1.0, 0.0, 0.0]),
        50.0 * PI,
        2,
        "tubes",
    );
    // x = 10: rho = sqrt(100 + y²) runs over the tube's 15 to 25.
    let spiric = 2.0
        * integral(
            |y| {
                2.0 * (25.0 - ((100.0 + y * y).sqrt() - 20.0).powi(2))
                    .max(0.0)
                    .sqrt()
            },
            125.0_f64.sqrt(),
            525.0_f64.sqrt(),
        );
    assert_area(
        cut(&m, ring, [10.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
        spiric,
        2,
        "spiric",
    );
}

/// Name every open edge's ends the other way round, its curve left as it is,
/// and turn each loop's flag for it: the same solid, written the way a STEP
/// file writes an edge whose curve runs against it.
fn curves_against_their_edges(m: &mut BRepModel) {
    let open: Vec<u32> = m
        .edges
        .iter()
        .filter(|(_, e)| e.start_vertex != e.end_vertex)
        .map(|(id, _)| id)
        .collect();
    for &id in &open {
        let e = m.edges.get_mut(id).expect("edge");
        std::mem::swap(&mut e.start_vertex, &mut e.end_vertex);
    }
    let loops: Vec<u32> = m.loops.iter().map(|(id, _)| id).collect();
    for id in loops {
        let lp = m.loops.get_mut(id).expect("loop");
        for k in 0..lp.edges.len() {
            if open.contains(&lp.edges[k]) {
                lp.orientations[k] = !lp.orientations[k];
            }
        }
    }
}

/// Mutation: run an edge from its curve's start whatever its vertices say ->
/// the arcs go the long way round -> RED.
#[test]
fn an_edge_runs_from_its_start_vertex_whatever_its_curve_does() {
    let mut m = BRepModel::new();
    let s = rounded_plate(&mut m);
    endless_rounds(&mut m);
    curves_against_their_edges(&mut m);
    square_oblique_and_along(&m, s);
}

/// A small bore into the side of a round bar leaves a saddle rim; a plane just
/// under the bar's surface crosses it four times.
#[test]
fn a_saddle_rim_is_crossed_where_it_dips_through_the_plane() {
    let mut m = BRepModel::new();
    let bar = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -30.0), UP, 20.0, 60.0)
            .expect("bar"),
    );
    let bore = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ZERO, Vector3::X, 5.0, 40.0)
            .expect("bore"),
    );
    let s = boolean_operation(
        &mut m,
        bar,
        bore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("bore the bar");
    // Strip |y| < w less the bore's disc y² + z² < 25 where it is in it.
    let area = |x: f64| {
        let w = (400.0 - x * x).sqrt();
        let hole = 4.0 * integral(|y| (25.0 - y * y).max(0.0).sqrt(), 0.0, w.min(5.0));
        120.0 * w - hole
    };
    // The rim runs from x = 19.36 to 20: under it, and through it.
    assert_area(
        cut(&m, s, [15.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
        area(15.0),
        1,
        "under",
    );
    let through = cut(&m, s, [19.6, 0.0, 0.0], [1.0, 0.0, 0.0]);
    assert_area(through, area(19.6), 2, "through the rim");
}

/// A solid with a face missing has no closed section, and says so.
#[test]
fn a_missing_face_is_still_refused() {
    let mut m = BRepModel::new();
    let s = rounded_plate(&mut m);
    let shell = m.get_solid(s).expect("solid").outer_shell;
    let face = m
        .shells
        .get(shell)
        .expect("shell")
        .faces
        .iter()
        .copied()
        .find(|f| {
            m.faces
                .get(*f)
                .and_then(|f| m.surfaces.get(f.surface_id))
                .is_some_and(|s| s.type_name() == "Cylinder")
        })
        .expect("a round");
    assert!(m.shells.get_mut(shell).expect("shell").remove_face(face));
    let refused =
        section_solid_by_plane(&m, s, Point3::new(0.0, 0.0, 7.0), UP, Tolerance::default());
    assert!(
        matches!(refused, Err(OperationError::SectionUndecided { .. })),
        "a hole in the skin must refuse the section, got {refused:?}"
    );
}

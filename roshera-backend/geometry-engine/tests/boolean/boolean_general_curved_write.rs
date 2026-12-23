// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Phase P3d1, step 1: curved results through the general boolean's writer.
//!
//! Three results are assembled by hand, as the pipeline's sewing stage hands
//! them to the writer, and written:
//! - a box less a cylinder through it square to two faces (circles, a seam);
//! - a box less a ball that cuts one face (a circle, a sphere face that is a
//!   cap of the ball turned inside out);
//! - a box less a cylinder through it at 30° to the axis (ellipses).
//!
//! Each must certify as the suite's `check` reads the certificate (B-rep
//! valid, watertight, manifold, oriented, shells outward, free of
//! self-intersection, topology consistent) and be measured by the exact
//! boundary integral, LABELLED so, to 1e-9 of its closed form: a right
//! volume served from the mesh under the mesh's label fails here.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::probe_write::{
    write, FaceSurface, PieceCurve, Sewn, SewnEdge, SewnFace,
};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::solid::{Exactness, MassPropMethod, MassPropertiesMethod};
use geometry_engine::primitives::surface::Cylinder;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

const SIDE: f64 = 10.0;

/// A result being assembled: vertex copies, edge copies, faces.
#[derive(Default)]
struct Plan {
    points: Vec<Point3>,
    edges: Vec<SewnEdge>,
    faces: Vec<SewnFace>,
}

impl Plan {
    fn vertex(&mut self, p: Point3) -> usize {
        self.points.push(p);
        self.points.len() - 1
    }

    fn edge(&mut self, a: usize, b: usize, curve: PieceCurve) -> usize {
        self.edges.push(SewnEdge {
            a,
            b,
            curve,
            tol: 0.0,
        });
        self.edges.len() - 1
    }

    /// The straight edge between `a` and `b`, made once.
    fn line(&mut self, a: usize, b: usize) -> (usize, bool) {
        for (i, e) in self.edges.iter().enumerate() {
            if e.curve == PieceCurve::Line {
                if (e.a, e.b) == (a, b) {
                    return (i, true);
                }
                if (e.a, e.b) == (b, a) {
                    return (i, false);
                }
            }
        }
        (self.edge(a, b, PieceCurve::Line), true)
    }

    /// The box's face with outward normal `n`: its corners counter-clockwise
    /// about `n`, and `holes` as given.
    fn box_face(&mut self, corners: &[usize; 8], n: Vector3, holes: Vec<Vec<(usize, bool)>>) {
        let c = Point3::new(SIDE / 2.0, SIDE / 2.0, SIDE / 2.0);
        let mut on: Vec<usize> = corners
            .iter()
            .copied()
            .filter(|&v| (self.points[v] - c).dot(&n) > 0.0)
            .collect();
        let e1 = n.perpendicular().normalize().unwrap();
        let e2 = n.cross(&e1);
        let angle = |p: Point3| {
            let d = p - c;
            d.dot(&e2).atan2(d.dot(&e1))
        };
        on.sort_by(|&a, &b| angle(self.points[a]).total_cmp(&angle(self.points[b])));
        let mut outer = Vec::new();
        for k in 0..4 {
            outer.push(self.line(on[k], on[(k + 1) % 4]));
        }
        let mut loops = vec![outer];
        loops.extend(holes);
        self.faces.push(SewnFace {
            surface: FaceSurface::Plane {
                origin: c + n * (SIDE / 2.0),
                normal: n,
            },
            loops,
            inside: None,
        });
    }

    fn corners(&mut self) -> [usize; 8] {
        let mut out = [0; 8];
        for (k, slot) in out.iter_mut().enumerate() {
            let at = |bit: usize| if k & bit == 0 { 0.0 } else { SIDE };
            *slot = self.vertex(Point3::new(at(1), at(2), at(4)));
        }
        out
    }

    fn sewn(self) -> Sewn {
        let n = self.faces.len();
        Sewn {
            points: self.points,
            edges: self.edges,
            faces: self.faces,
            bodies: vec![(0..n).collect()],
            voids: Vec::new(),
        }
    }
}

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// The faces of solid `id`.
fn faces_of(m: &BRepModel, id: u32) -> Vec<u32> {
    let s = m.solids.get(id).unwrap();
    m.shells.get(s.outer_shell).unwrap().faces.clone()
}

/// The certificate's solidity flags and the exact, labelled measure.
fn assert_exact_solid(name: &str, m: &mut BRepModel, id: u32, volume: f64, area: f64) {
    let c = m.certify_solid(id);
    let flags = [
        (c.brep_valid, "B-rep validation failed"),
        (c.watertight, "not watertight"),
        (c.manifold, "not manifold"),
        (c.oriented, "inconsistently oriented"),
        (c.shells_outward, "a shell faces inward"),
        (c.self_intersection_free, "self-intersecting"),
        (c.topology.consistent.is_sound(), "topology inconsistent"),
    ];
    let bad: Vec<&str> = flags.iter().filter(|f| !f.0).map(|f| f.1).collect();
    assert!(
        bad.is_empty(),
        "{name}: {} (errors {:?})",
        bad.join(", "),
        c.errors
    );
    let r = m
        .mass_properties_for(id)
        .unwrap_or_else(|| panic!("{name}: not measured"));
    assert!(
        matches!(r.method, MassPropertiesMethod::Analytical)
            && matches!(
                r.provenance.volume,
                Exactness::Approximate {
                    method: MassPropMethod::AnalyticQuadrature,
                    ..
                }
            ),
        "{name}: served {:?} labelled {:?}, not the exact boundary integral",
        r.method,
        r.provenance.volume
    );
    let rel = |got: f64, want: f64| (got - want).abs() / want;
    assert!(
        rel(r.volume, volume) <= 1e-9,
        "{name}: volume {} vs {volume} (rel {:.3e})",
        r.volume,
        rel(r.volume, volume)
    );
    assert!(
        rel(r.surface_area, area) <= 1e-9,
        "{name}: area {} vs {area} (rel {:.3e})",
        r.surface_area,
        rel(r.surface_area, area)
    );
}

/// The kernel cylinder of `face`: its seam lies along `ref_dir`.
fn cylinder_of(m: &BRepModel, face: u32) -> Cylinder {
    let f = m.faces.get(face).unwrap();
    m.surfaces
        .get(f.surface_id)
        .unwrap()
        .as_any()
        .downcast_ref::<Cylinder>()
        .unwrap()
        .clone()
}

/// The lateral face of a cylinder primitive.
fn lateral(m: &BRepModel, id: u32) -> u32 {
    faces_of(m, id)
        .into_iter()
        .find(|&f| {
            let s = m.faces.get(f).unwrap().surface_id;
            m.surfaces.get(s).unwrap().as_any().is::<Cylinder>()
        })
        .unwrap()
}

/// A box less a bore along `axis` through `(5, 5, 5)`, radius `r`: the
/// bore's ends on the box's top and bottom are the curves `end(z, vertex)`
/// gives, the bore's wall the operand cylinder's surface turned inside out.
fn box_less_bore(
    m: &mut BRepModel,
    cyl_face: u32,
    r: f64,
    end: &dyn Fn(f64, Point3) -> PieceCurve,
) -> u32 {
    let c = cylinder_of(m, cyl_face);
    let mut plan = Plan::default();
    let corners = plan.corners();
    // The seam: the line of the cylinder along `ref_dir`, met by z = 0 and
    // z = SIDE.
    let base = c.origin + c.ref_dir * c.radius;
    let at_z = |z: f64| base + c.axis * ((z - base.z) / c.axis.z);
    let (s0, s1) = (plan.vertex(at_z(0.0)), plan.vertex(at_z(SIDE)));
    let bottom = plan.edge(s0, s0, end(0.0, at_z(0.0)));
    let top = plan.edge(s1, s1, end(SIDE, at_z(SIDE)));
    let seam = plan.edge(s0, s1, PieceCurve::Line);
    plan.box_face(&corners, Vector3::Z, vec![vec![(top, false)]]);
    plan.box_face(&corners, -Vector3::Z, vec![vec![(bottom, true)]]);
    for n in [Vector3::X, -Vector3::X, Vector3::Y, -Vector3::Y] {
        plan.box_face(&corners, n, Vec::new());
    }
    // The wall, its outward normal toward the axis: down the far side of
    // the seam's slit, round the bottom against the end curve, up, round
    // the top along it.
    let mid = Point3::new(5.0, 5.0, 5.0) - c.ref_dir * r;
    plan.faces.push(SewnFace {
        surface: FaceSurface::Copy {
            from: cyl_face,
            flipped: true,
        },
        loops: vec![vec![
            (bottom, false),
            (seam, true),
            (top, true),
            (seam, false),
        ]],
        inside: Some(mid),
    });
    write(m, &plan.sewn()).unwrap()
}

#[test]
fn a_box_less_a_square_bore_certifies_and_measures_exactly() {
    let mut m = BRepModel::new();
    let r = 2.0;
    let cyl = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(5.0, 5.0, -1.0), Vector3::Z, r, SIDE + 2.0)
            .unwrap(),
    );
    let face = lateral(&m, cyl);
    let circle = |z: f64, _start: Point3| PieceCurve::Circle {
        centre: Point3::new(5.0, 5.0, z),
        normal: Vector3::Z,
        radius: r,
    };
    let id = box_less_bore(&mut m, face, r, &circle);
    let volume = SIDE.powi(3) - PI * r * r * SIDE;
    let area = 6.0 * SIDE * SIDE - 2.0 * PI * r * r + 2.0 * PI * r * SIDE;
    assert_exact_solid("box less a square bore", &mut m, id, volume, area);
}

#[test]
fn a_box_less_a_bore_at_thirty_degrees_certifies_and_measures_exactly() {
    let mut m = BRepModel::new();
    let r = 1.5;
    let tilt = PI / 6.0;
    let cyl = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -8.0), Vector3::Z, r, 16.0)
            .unwrap(),
    );
    let turn = Matrix4::from_translation(&Vector3::new(5.0, 5.0, 5.0)) * Matrix4::rotation_y(tilt);
    transform_solid(&mut m, cyl, turn, TransformOptions::default()).unwrap();
    let face = lateral(&m, cyl);
    // The axis as the kernel turned it (along +z turned toward +x).
    let axis = cylinder_of(&m, face).axis;
    assert!((axis - Vector3::new(tilt.sin(), 0.0, tilt.cos())).magnitude() < 1e-12);
    let c = axis.z;
    let ellipse = |z: f64, start: Point3| {
        let centre = Point3::new(5.0, 5.0, 5.0) + axis * ((z - 5.0) / c);
        let (major, minor) = (r / c, r);
        let d = start - centre;
        let t0 = (d.y / minor).atan2(d.x / major);
        PieceCurve::Ellipse {
            centre,
            major_axis: Vector3::X,
            minor_axis: Vector3::Y,
            major,
            minor,
            t0,
            t1: t0 + 2.0 * PI,
        }
    };
    let id = box_less_bore(&mut m, face, r, &ellipse);
    let length = SIDE / c;
    let volume = SIDE.powi(3) - PI * r * r * length;
    let area = 6.0 * SIDE * SIDE - 2.0 * PI * r * (r / c) + 2.0 * PI * r * length;
    assert_exact_solid("box less a bore at 30°", &mut m, id, volume, area);
}

#[test]
fn a_box_less_a_ball_through_its_top_certifies_and_measures_exactly() {
    let mut m = BRepModel::new();
    let r = 3.0;
    let centre = Point3::new(5.0, 5.0, SIDE);
    let ball = solid(
        TopologyBuilder::new(&mut m)
            .create_sphere_3d(centre, r)
            .unwrap(),
    );
    let sphere_face = faces_of(&m, ball)[0];
    let mut plan = Plan::default();
    let corners = plan.corners();
    let v = plan.vertex(centre + Vector3::X * r);
    let rim = plan.edge(
        v,
        v,
        PieceCurve::Circle {
            centre,
            normal: Vector3::Z,
            radius: r,
        },
    );
    plan.box_face(&corners, Vector3::Z, vec![vec![(rim, false)]]);
    for n in [
        -Vector3::Z,
        Vector3::X,
        -Vector3::X,
        Vector3::Y,
        -Vector3::Y,
    ] {
        plan.box_face(&corners, n, Vec::new());
    }
    plan.faces.push(SewnFace {
        surface: FaceSurface::Copy {
            from: sphere_face,
            flipped: true,
        },
        loops: vec![vec![(rim, true)]],
        inside: Some(centre - Vector3::Z * r),
    });
    let id = write(&mut m, &plan.sewn()).unwrap();
    let volume = SIDE.powi(3) - 2.0 / 3.0 * PI * r.powi(3);
    let area = 6.0 * SIDE * SIDE - PI * r * r + 2.0 * PI * r * r;
    assert_exact_solid("box less a ball through its top", &mut m, id, volume, area);
}

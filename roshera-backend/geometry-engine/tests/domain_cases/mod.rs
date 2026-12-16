//! Faces the kernel builds, in four general poses, each with an oracle of its
//! own: which points of its surface lie in it (from the primitive's
//! dimensions, never from the kernel), its exact area, and its boundary for
//! the margin a random point keeps from it. Shared by
//! `boolean_general_domain.rs` and `boolean_general_domain_vs_old.rs`.

#![allow(dead_code)]

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

/// A rotation and a translation: world = r·local + t.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub r: [[f64; 3]; 3],
    pub t: [f64; 3],
}

fn rotation(ax: f64, ay: f64, az: f64) -> [[f64; 3]; 3] {
    let (sx, cx) = ax.sin_cos();
    let (sy, cy) = ay.sin_cos();
    let (sz, cz) = az.sin_cos();
    let rx = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rz = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
    let mul = |a: [[f64; 3]; 3], b: [[f64; 3]; 3]| {
        let mut m = [[0.0; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        m
    };
    mul(rz, mul(ry, rx))
}

/// The identity and three general placements, fixed.
pub fn poses() -> Vec<Pose> {
    vec![
        Pose {
            r: rotation(0.0, 0.0, 0.0),
            t: [0.0, 0.0, 0.0],
        },
        Pose {
            r: rotation(0.3, -1.1, 2.0),
            t: [12.5, -7.25, 3.125],
        },
        Pose {
            r: rotation(2.4, 0.7, -0.9),
            t: [-40.0, 18.0, 55.5],
        },
        Pose {
            r: rotation(-1.7, 2.9, 0.41),
            t: [3.3, 91.0, -27.7],
        },
    ]
}

impl Pose {
    pub fn matrix(&self) -> Matrix4 {
        let r = &self.r;
        Matrix4::from_rows_array([
            [r[0][0], r[0][1], r[0][2], self.t[0]],
            [r[1][0], r[1][1], r[1][2], self.t[1]],
            [r[2][0], r[2][1], r[2][2], self.t[2]],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    pub fn to_world(&self, p: Point3) -> Point3 {
        let r = &self.r;
        Point3::new(
            r[0][0] * p.x + r[0][1] * p.y + r[0][2] * p.z + self.t[0],
            r[1][0] * p.x + r[1][1] * p.y + r[1][2] * p.z + self.t[1],
            r[2][0] * p.x + r[2][1] * p.y + r[2][2] * p.z + self.t[2],
        )
    }

    pub fn to_local(&self, p: Point3) -> Point3 {
        let r = &self.r;
        let w = [p.x - self.t[0], p.y - self.t[1], p.z - self.t[2]];
        Point3::new(
            r[0][0] * w[0] + r[1][0] * w[1] + r[2][0] * w[2],
            r[0][1] * w[0] + r[1][1] * w[1] + r[2][1] * w[2],
            r[0][2] * w[0] + r[1][2] * w[1] + r[2][2] * w[2],
        )
    }
}

/// One face's oracle, in the solid's own (local) frame.
pub struct FaceSpec {
    pub label: &'static str,
    /// The exact area.
    pub area: f64,
    /// Whether a point of the face's surface (local) lies in the face.
    pub inside: Box<dyn Fn(Point3) -> bool>,
    /// A singular point of the face that is boundary (a cone's apex), local.
    pub apex: Option<Point3>,
}

/// One face of a built solid, with its oracle.
pub struct CaseFace {
    pub face: FaceId,
    pub kind: &'static str,
    pub spec: FaceSpec,
    /// Points sampled densely along its edges, world (seams left out).
    pub boundary: Vec<Point3>,
}

/// A built solid in a pose, its faces identified.
pub struct Built {
    pub name: &'static str,
    pub pose: Pose,
    pub solid: SolidId,
    pub faces: Vec<CaseFace>,
}

fn sid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(id) => id,
        o => panic!("expected a solid, got {o:?}"),
    }
}

pub fn solid_faces(m: &BRepModel, s: SolidId) -> Vec<FaceId> {
    let sol = m.solids.get(s).expect("solid");
    let mut shells = vec![sol.outer_shell];
    shells.extend(sol.peer_shells.iter().copied());
    shells.extend(sol.inner_shells.iter().copied());
    shells
        .iter()
        .flat_map(|&sh| m.shells.get(sh).expect("shell").faces.clone())
        .collect()
}

/// The points sampled along the face's non-seam edges (world), and their
/// centroid in the local frame.
fn face_edges(m: &BRepModel, f: FaceId, pose: &Pose) -> (Vec<Point3>, Option<Point3>) {
    let face = m.faces.get(f).expect("face");
    let mut pts = Vec::new();
    let mut sum = Vector3::ZERO;
    let mut n = 0.0;
    for lid in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
        let lp = m.loops.get(lid).expect("loop");
        for (k, &e) in lp.edges.iter().enumerate() {
            let seam = lp
                .edges
                .iter()
                .zip(&lp.orientations)
                .any(|(&o, &fo)| o == e && fo != lp.orientations[k]);
            let edge = m.edges.get(e).expect("edge");
            let c = m.curves.get(edge.curve_id).expect("curve");
            let r = edge.param_range;
            for i in 0..=600 {
                let p = c
                    .point_at(r.start + (r.end - r.start) * i as f64 / 600.0)
                    .expect("point");
                if !seam {
                    pts.push(p);
                }
                sum = sum + pose.to_local(p);
                n += 1.0;
            }
        }
    }
    (pts, (n > 0.0).then(|| sum * (1.0 / n)))
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

type Classify = dyn Fn(&str, Option<Point3>) -> FaceSpec;

fn spec(label: &'static str, area: f64, inside: impl Fn(Point3) -> bool + 'static) -> FaceSpec {
    FaceSpec {
        label,
        area,
        inside: Box::new(inside),
        apex: None,
    }
}

fn r_xy(p: Point3) -> f64 {
    p.x.hypot(p.y)
}

/// Every case, built at the origin and placed in `pose`.
pub fn build_all(m: &mut BRepModel, pose: Pose) -> Vec<Built> {
    let mut out = Vec::new();
    let mut add = |m: &mut BRepModel, name: &'static str, solid: SolidId, classify: &Classify| {
        transform_solid(m, solid, pose.matrix(), TransformOptions::default()).expect("placement");
        let faces = solid_faces(m, solid)
            .into_iter()
            .map(|f| {
                let kind = m
                    .surfaces
                    .get(m.faces.get(f).expect("face").surface_id)
                    .expect("surface")
                    .type_name();
                let (boundary, centroid) = face_edges(m, f, &pose);
                CaseFace {
                    face: f,
                    kind,
                    spec: classify(kind, centroid),
                    boundary,
                }
            })
            .collect();
        out.push(Built {
            name,
            pose,
            solid,
            faces,
        });
    };

    // A box 4 × 3 × 2 about the origin.
    let b = sid(TopologyBuilder::new(m)
        .create_box_3d(4.0, 3.0, 2.0)
        .expect("box"));
    add(m, "box", b, &|_, c| {
        let c = c.expect("box faces have edges");
        if near(c.x.abs(), 2.0) {
            spec("box x", 6.0, |p| p.y.abs() < 1.5 && p.z.abs() < 1.0)
        } else if near(c.y.abs(), 1.5) {
            spec("box y", 8.0, |p| p.x.abs() < 2.0 && p.z.abs() < 1.0)
        } else {
            spec("box z", 12.0, |p| p.x.abs() < 2.0 && p.y.abs() < 1.5)
        }
    });

    // A cylinder r 1.5, h 3 along z from the origin.
    let (rc, hc) = (1.5, 3.0);
    let c = sid(TopologyBuilder::new(m)
        .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, rc, hc)
        .expect("cylinder"));
    add(m, "cylinder", c, &move |kind, c| {
        if kind == "Cylinder" {
            spec("cylinder side", 2.0 * PI * rc * hc, move |p| {
                p.z > 0.0 && p.z < hc
            })
        } else {
            let z = c.expect("cap").z;
            spec(
                if near(z, 0.0) {
                    "cylinder bottom"
                } else {
                    "cylinder top"
                },
                PI * rc * rc,
                move |p| r_xy(p) < rc,
            )
        }
    });

    // Cones: pointed at the top, pointed at the bottom, and a frustum.
    for (name, r0, r1) in [
        ("cone apex up", 2.0, 0.0),
        ("cone apex down", 0.0, 2.0),
        ("frustum", 2.0, 1.0),
    ] {
        let h = 3.0;
        let k = sid(TopologyBuilder::new(m)
            .create_cone_3d(Point3::ORIGIN, Vector3::Z, r0, r1, h)
            .expect("cone"));
        add(m, name, k, &move |kind, c| {
            if kind == "Cone" {
                let slant = ((r0 - r1) * (r0 - r1) + h * h).sqrt();
                let mut s = spec("cone side", PI * (r0 + r1) * slant, move |p| {
                    p.z > 0.0 && p.z < h
                });
                if r0 == 0.0 {
                    s.apex = Some(Point3::ORIGIN);
                } else if r1 == 0.0 {
                    s.apex = Some(Point3::new(0.0, 0.0, h));
                }
                s
            } else {
                let z = c.expect("cap").z;
                let r = if near(z, 0.0) { r0 } else { r1 };
                spec("cone cap", PI * r * r, move |p| r_xy(p) < r)
            }
        });
    }

    // A sphere r 2 and a torus 3 / 1.
    let s = sid(TopologyBuilder::new(m)
        .create_sphere_3d(Point3::ORIGIN, 2.0)
        .expect("sphere"));
    add(m, "sphere", s, &|_, _| spec("sphere", 16.0 * PI, |_| true));
    let t = sid(TopologyBuilder::new(m)
        .create_torus_3d(Point3::ORIGIN, Vector3::Z, 3.0, 1.0)
        .expect("torus"));
    add(m, "torus", t, &|_, _| {
        spec("torus", 4.0 * PI * PI * 3.0, |_| true)
    });

    // A box 6 × 6 × 2 less a cylinder r 1.25 through it.
    let (cx, cy, rh) = (0.5, 0.25, 1.25);
    let bx = sid(TopologyBuilder::new(m)
        .create_box_3d(6.0, 6.0, 2.0)
        .expect("box"));
    let cyl = sid(TopologyBuilder::new(m)
        .create_cylinder_3d(Point3::new(cx, cy, -2.0), Vector3::Z, rh, 4.0)
        .expect("cylinder"));
    let r = boolean_operation(m, bx, cyl, BooleanOp::Difference, BooleanOptions::default())
        .expect("box - cylinder");
    add(m, "box - cylinder", r, &move |kind, c| {
        let off = move |p: Point3| (p.x - cx).hypot(p.y - cy);
        if kind == "Cylinder" {
            return spec("hole", 2.0 * PI * rh * 2.0, |p| p.z.abs() < 1.0);
        }
        let c = c.expect("plane");
        if near(c.z.abs(), 1.0) {
            spec("holed z", 36.0 - PI * rh * rh, move |p| {
                p.x.abs() < 3.0 && p.y.abs() < 3.0 && off(p) > rh
            })
        } else if near(c.x.abs(), 3.0) {
            spec("side x", 12.0, |p| p.y.abs() < 3.0 && p.z.abs() < 1.0)
        } else {
            spec("side y", 12.0, |p| p.x.abs() < 3.0 && p.z.abs() < 1.0)
        }
    });

    // A cylinder r 2, h 4 less a box notch x > 1, z > 2.5, across its seam
    // (the seam is at +x).
    let cy2 = sid(TopologyBuilder::new(m)
        .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 4.0)
        .expect("cylinder"));
    let nb = sid(TopologyBuilder::new(m)
        .create_box_3d(4.0, 6.0, 4.0)
        .expect("box"));
    transform_solid(
        m,
        nb,
        Matrix4::from_translation(&Vector3::new(3.0, 0.0, 4.5)),
        TransformOptions::default(),
    )
    .expect("notch placement");
    let r = boolean_operation(m, cy2, nb, BooleanOp::Difference, BooleanOptions::default())
        .expect("cylinder - notch");
    let segment = 4.0 * PI / 3.0 - 3f64.sqrt();
    add(m, "cylinder - notch", r, &move |kind, c| {
        if kind == "Cylinder" {
            return spec("notched side", 14.0 * PI, |p| {
                p.z > 0.0 && p.z < 4.0 && !(p.x > 1.0 && p.z > 2.5)
            });
        }
        let c = c.expect("plane");
        if near(c.z, 0.0) {
            spec("notch bottom", 4.0 * PI, |p| r_xy(p) < 2.0)
        } else if near(c.z, 4.0) {
            spec("notch top", 4.0 * PI - segment, |p| {
                r_xy(p) < 2.0 && p.x < 1.0
            })
        } else if near(c.z, 2.5) {
            spec("notch floor", segment, |p| r_xy(p) < 2.0 && p.x > 1.0)
        } else {
            spec("notch wall", 3.0 * 3f64.sqrt(), |p| {
                p.y.abs() < 3f64.sqrt() && p.z > 2.5 && p.z < 4.0
            })
        }
    });

    // A sphere r 2 less the half space z > 0.5.
    let sp = sid(TopologyBuilder::new(m)
        .create_sphere_3d(Point3::ORIGIN, 2.0)
        .expect("sphere"));
    let hb = sid(TopologyBuilder::new(m)
        .create_box_3d(6.0, 6.0, 6.0)
        .expect("box"));
    transform_solid(
        m,
        hb,
        Matrix4::from_translation(&Vector3::new(0.0, 0.0, 3.5)),
        TransformOptions::default(),
    )
    .expect("half space placement");
    let r = boolean_operation(m, sp, hb, BooleanOp::Difference, BooleanOptions::default())
        .expect("sphere - half space");
    add(m, "sphere - half space", r, &|kind, _| {
        if kind == "Sphere" {
            spec("sphere zone", 2.0 * PI * 2.0 * 2.5, |p| p.z < 0.5)
        } else {
            spec("cut disk", PI * 3.75, |p| r_xy(p) * r_xy(p) < 3.75)
        }
    });
    out
}

/// The distance from `p` to the face's boundary: its sampled edges and its
/// apex.
pub fn margin(face: &CaseFace, pose: &Pose, p: Point3) -> f64 {
    let mut d = face
        .boundary
        .iter()
        .map(|q| q.distance(&p))
        .fold(f64::INFINITY, f64::min);
    if let Some(a) = face.spec.apex {
        d = d.min(pose.to_world(a).distance(&p));
    }
    d
}

/// A fixed-seed generator in [0, 1) (Knuth's MMIX constants).
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

// Reason: integration-test crate -- panicking (unwrap/expect/assert/index) is
// the test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! Cone faces the general boolean writes, read back from STEP. Its cone faces
//! carry no seam: a cap round the apex is one loop (one edge where the cut is
//! one curve), and a cone less a notch in its side keeps one lateral face
//! whose loops are the base circle and the notch. Which side of such a loop
//! is the face is not in the loop alone; the boolean records an interior
//! point, a face read from STEP carries none (the importer records none).
//! Fixtures, each unrotated, turned off every axis, and turned and moved:
//!
//! - the apex cap: a cone (radius 2 at z 0, apex at z 4) with a slab whose
//!   lower face is tilted across the axis below the apex -- cone ∩ slab is a
//!   cap round the apex bounded by one oblique curve, and cone − slab the
//!   band below it;
//! - the notch: cone − a bar entering its side at mid height -- the lateral
//!   face holds the apex, its loops the base circle and the notch;
//! - the wedge: cone ∩ a half-space whose plane holds the apex, tilted off
//!   the axis -- a face between two rulings that meet at the apex.
//!
//! Each result is written to STEP by our writer and read back by our
//! importer, and 2000 points are placed against the closed form, both in the
//! boolean's own model (with its interior points) and in the read-back one
//! (without). Points within 1e-2 of any operand surface are not asked about
//! (the importer refits the rims; the question is which side, not the rim).

use export_engine::ExportEngine;
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::point::{classify_points, PointClass};
use tempfile::TempDir;

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

fn poses() -> [(&'static str, Matrix4); 3] {
    [
        ("unrotated", Matrix4::IDENTITY),
        (
            "turned",
            Matrix4::rotation_axis(
                Point3::new(0.5, 0.2, 1.0),
                Vector3::new(0.3, -0.7, 0.5),
                0.83,
            )
            .expect("rotation"),
        ),
        (
            "turned and moved",
            Matrix4::from_translation(&Vector3::new(-12.5, 3.25, 40.0))
                * Matrix4::rotation_axis(Point3::ORIGIN, Vector3::new(-0.6, 0.2, 0.9), 2.1)
                    .expect("rotation"),
        ),
    ]
}

/// The cone: radius 2 at z 0, apex at z 4.
const R: f64 = 2.0;
const H: f64 = 4.0;
const MARGIN: f64 = 1e-2;

/// Signed distance (its sign, and its size near the surface) to the cone.
fn cone_d(q: Point3) -> f64 {
    let rho = q.x.hypot(q.y);
    let slope = R / H;
    ((rho - R * (1.0 - q.z / H)) / (1.0 + slope * slope).sqrt())
        .max(-q.z)
        .max(q.z - H)
}

/// The box from `lo` to `hi`, turned about the x axis through `pivot` by
/// `tilt` (radians), in the unposed frame.
#[derive(Clone, Copy)]
struct Slab {
    lo: [f64; 3],
    hi: [f64; 3],
    pivot: Point3,
    axis: Vector3,
    tilt: f64,
}

impl Slab {
    /// The slab's own frame: the point turned back by the tilt.
    fn local(&self, q: Point3) -> Point3 {
        let back = Matrix4::rotation_axis(self.pivot, self.axis, -self.tilt).expect("rotation");
        back.transform_point(&q)
    }

    fn d(&self, q: Point3) -> f64 {
        let p = self.local(q);
        (self.lo[0] - p.x)
            .max(p.x - self.hi[0])
            .max(self.lo[1] - p.y)
            .max(p.y - self.hi[1])
            .max(self.lo[2] - p.z)
            .max(p.z - self.hi[2])
    }

    fn make(&self, m: &mut BRepModel, pose: Matrix4) -> u32 {
        let size = [
            self.hi[0] - self.lo[0],
            self.hi[1] - self.lo[1],
            self.hi[2] - self.lo[2],
        ];
        let id = solid(
            TopologyBuilder::new(m)
                .create_box_3d(size[0], size[1], size[2])
                .unwrap(),
        );
        let centre = Vector3::new(
            0.5 * (self.lo[0] + self.hi[0]),
            0.5 * (self.lo[1] + self.hi[1]),
            0.5 * (self.lo[2] + self.hi[2]),
        );
        let turn = Matrix4::rotation_axis(self.pivot, self.axis, self.tilt).expect("rotation");
        transform_solid(
            m,
            id,
            pose * turn * Matrix4::from_translation(&centre),
            TransformOptions::default(),
        )
        .unwrap();
        id
    }
}

/// The fixtures: name, slab, operation.
fn fixtures() -> Vec<(&'static str, Slab, BooleanOp)> {
    let cap = Slab {
        lo: [-4.0, -4.0, 2.2],
        hi: [4.0, 4.0, 7.0],
        pivot: Point3::new(0.0, 0.0, 2.2),
        axis: Vector3::X,
        tilt: 0.35,
    };
    let notch = Slab {
        lo: [1.0, -0.5, 0.6],
        hi: [3.0, 0.5, 1.4],
        pivot: Point3::ORIGIN,
        axis: Vector3::Z,
        tilt: 0.0,
    };
    // The half-space x <= 0 turned about y through the apex: its plane holds
    // the apex and leans 0.29 rad off the axis.
    let wedge = Slab {
        lo: [-4.0, -4.0, -6.0],
        hi: [0.0, 4.0, 10.0],
        pivot: Point3::new(0.0, 0.0, H),
        axis: Vector3::Y,
        tilt: 0.29,
    };
    vec![
        ("apex cap: cone ∩ slab", cap, BooleanOp::Intersection),
        ("band: cone − slab", cap, BooleanOp::Difference),
        ("notch: cone − bar", notch, BooleanOp::Difference),
        ("wedge: cone ∩ half-space", wedge, BooleanOp::Intersection),
    ]
}

/// Wrong placements of 2000 points over the cone's box against the closed
/// form, in the pose's frame.
fn wrong_points(m: &BRepModel, pose: &Matrix4, slab: &Slab, op: BooleanOp) -> (usize, usize) {
    let solids: Vec<u32> = m.solids.iter().map(|(id, _)| id).collect();
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut asked: Vec<(Point3, bool)> = Vec::new();
    let mut bad = 0;
    for _ in 0..2000 {
        let q = Point3::new((rnd() - 0.5) * 5.0, (rnd() - 0.5) * 5.0, -0.5 + rnd() * 5.0);
        let (dc, ds) = (cone_d(q), slab.d(q));
        if dc.abs() < MARGIN || ds.abs() < MARGIN {
            continue;
        }
        let want = match op {
            BooleanOp::Intersection => dc < 0.0 && ds < 0.0,
            BooleanOp::Difference => dc < 0.0 && ds > 0.0,
            BooleanOp::Union => dc < 0.0 || ds < 0.0,
        };
        asked.push((q, want));
    }
    // Asked together, each solid's faces read once for all the points.
    let at: Vec<Point3> = asked.iter().map(|(q, _)| pose.transform_point(q)).collect();
    let classes: Vec<Vec<PointClass>> = solids
        .iter()
        .map(|&s| classify_points(m, s, &at, 1e-9))
        .collect();
    for (k, &(_, want)) in asked.iter().enumerate() {
        let reads: Vec<PointClass> = classes.iter().map(|c| c[k]).collect();
        let got = if reads.contains(&PointClass::Inside) {
            Some(true)
        } else if reads.iter().all(|c| *c == PointClass::Outside) {
            Some(false)
        } else {
            None
        };
        if got != Some(want) {
            bad += 1;
        }
    }
    (bad, asked.len())
}

/// Every fixture in every pose: the boolean's result and its STEP read-back
/// place every point as the closed form does.
#[tokio::test]
async fn general_boolean_cone_faces_read_back_from_step_classify() {
    let mut wrong = Vec::new();
    for (name, slab, op) in fixtures() {
        for (pose_name, pose) in poses() {
            let mut m = BRepModel::new();
            let c = solid(
                TopologyBuilder::new(&mut m)
                    .create_cone_3d(Point3::ORIGIN, Vector3::Z, R, 0.0, H)
                    .unwrap(),
            );
            transform_solid(&mut m, c, pose, TransformOptions::default()).unwrap();
            let s = slab.make(&mut m, pose);
            let id = match boolean_general::boolean(&mut m, c, s, op, BooleanOptions::default()) {
                Ok(id) => id,
                Err(e) => {
                    wrong.push(format!("{name} {pose_name}: the boolean refused: {e}"));
                    continue;
                }
            };
            let (bad, tried) = wrong_points(&m, &pose, &slab, op);
            eprintln!("{name} {pose_name} boolean: {bad} of {tried} points wrong");
            if bad > 0 || tried < 500 {
                wrong.push(format!(
                    "{name} {pose_name} boolean: {bad} of {tried} wrong"
                ));
            }
            let temp = TempDir::new().expect("tmp");
            let engine =
                ExportEngine::with_output_directory(temp.path().to_string_lossy().to_string());
            let file = match engine.export_step_solids(&m, &[id], "cone").await {
                Ok(f) => f,
                Err(e) => {
                    wrong.push(format!("{name} {pose_name}: STEP export failed: {e:?}"));
                    continue;
                }
            };
            let text = std::fs::read_to_string(temp.path().join(file)).expect("read STEP");
            let (imported, _report) = match ExportEngine::new().import_step_content(&text, "cone") {
                Ok(r) => r,
                Err(e) => {
                    wrong.push(format!("{name} {pose_name}: STEP import failed: {e:?}"));
                    continue;
                }
            };
            assert!(
                imported.cap_apex_hint.is_empty(),
                "the importer records no interior point"
            );
            let (bad, tried) = wrong_points(&imported, &pose, &slab, op);
            eprintln!("{name} {pose_name} STEP: {bad} of {tried} points wrong");
            if bad > 0 || tried < 500 {
                wrong.push(format!("{name} {pose_name} STEP: {bad} of {tried} wrong"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

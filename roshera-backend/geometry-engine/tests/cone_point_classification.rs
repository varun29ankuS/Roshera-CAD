// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! `classify_point` against cone primitives, judged by a closed-form inside
//! test written from the primitive's own parameters (apex, axis, radii,
//! height) and witnessed a second way by ray parity over `raycast_solid`.
//! Both must place every grid point: the parity once dropped crossings of a
//! cap just inside its rim (the trim test read the rim as 20 chords; 31
//! points over the four shapes and two poses).

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::point::{classify_point, PointClass};
use geometry_engine::queries::raycast::raycast_solid;

fn poses() -> Vec<(&'static str, Matrix4)> {
    let turned = Matrix4::rotation_axis(
        Point3::new(5.0, 5.0, 5.0),
        Vector3::new(0.3, -0.7, 0.5),
        0.83,
    )
    .unwrap();
    vec![("unrotated", Matrix4::IDENTITY), ("turned", turned)]
}

/// The solid of revolution about z over `0..h` whose radius runs linearly
/// from `r0` at z 0 to `r1` at z h: a signed margin, negative inside.
fn revolved_margin(q: Point3, r0: f64, r1: f64, h: f64) -> f64 {
    let rho = q.x.hypot(q.y);
    let r = r0 + (r1 - r0) * q.z / h;
    (rho - r).max(-q.z).max(q.z - h)
}

/// Ray parity: hits counted along a direction off every axis.
fn parity_inside(m: &BRepModel, id: u32, p: Point3) -> Option<bool> {
    let dir = Vector3::new(0.3141, 0.5926, 0.7413);
    let mut origin = p;
    let mut hits = 0;
    for _ in 0..64 {
        match raycast_solid(m, id, origin, dir).expect("cones are solved") {
            Some(h) => {
                hits += 1;
                origin = h.point;
            }
            None => return Some(hits % 2 == 1),
        }
    }
    None
}

/// `(wrong by classify_point, wrong by ray parity, total)` over a 12³ grid
/// round the cone `bottom -> top` over height `h` along z, placed by `pose`.
fn tally(bottom: f64, top: f64, h: f64, pose: Matrix4) -> (usize, usize, usize, Vec<String>) {
    let mut m = BRepModel::new();
    let id = match TopologyBuilder::new(&mut m)
        .create_cone_3d(Point3::ORIGIN, Vector3::Z, bottom, top, h)
        .unwrap()
    {
        GeometryId::Solid(id) => id,
        o => panic!("{o:?}"),
    };
    transform_solid(&mut m, id, pose, TransformOptions::default()).unwrap();
    let rmax = bottom.max(top);
    let (lo, hi) = (
        [-rmax - 0.5, -rmax - 0.5, -0.5],
        [rmax + 0.5, rmax + 0.5, h + 0.5],
    );
    let n = 12;
    let (mut wrong_c, mut wrong_r, mut total) = (0, 0, 0);
    let mut samples = Vec::new();
    for i in 0..n {
        for j in 0..n {
            for k in 0..n {
                let f = |t: usize, l: f64, h: f64| l + (h - l) * (t as f64 + 0.37) / n as f64;
                let q = Point3::new(f(i, lo[0], hi[0]), f(j, lo[1], hi[1]), f(k, lo[2], hi[2]));
                let margin = revolved_margin(q, bottom, top, h);
                if margin.abs() < 1e-3 {
                    continue;
                }
                let truth = margin < 0.0;
                let p = pose.transform_point(&q);
                let c = classify_point(&m, id, p, 1e-6);
                let r = parity_inside(&m, id, p);
                total += 1;
                let c_ok = matches!(
                    (truth, c),
                    (true, PointClass::Inside) | (false, PointClass::Outside)
                );
                if !c_ok {
                    wrong_c += 1;
                    if samples.len() < 6 {
                        samples.push(format!("q {q:?} truth {truth} got {c:?} parity {r:?}"));
                    }
                }
                if r != Some(truth) {
                    wrong_r += 1;
                    if samples.len() < 12 {
                        samples.push(format!("q {q:?} truth {truth} ray parity {r:?}"));
                    }
                }
            }
        }
    }
    (wrong_c, wrong_r, total, samples)
}

#[test]
fn cone_primitives_classify_by_closed_form_and_ray_parity() {
    let shapes: [(&str, f64, f64, f64); 4] = [
        ("apex up (r 2 at z 0, apex at z 3)", 2.0, 0.0, 3.0),
        ("apex down (apex at z 0, r 2 at z 3)", 0.0, 2.0, 3.0),
        ("frustum widening (r 1 -> 3 over 2)", 1.0, 3.0, 2.0),
        ("frustum narrowing (r 3 -> 1.5 over 4)", 3.0, 1.5, 4.0),
    ];
    let mut report = Vec::new();
    let mut bad = false;
    for (name, b, t, h) in shapes {
        for (pose_name, pose) in poses() {
            let (wc, wr, total, samples) = tally(b, t, h, pose);
            report.push(format!(
                "{name}, {pose_name}: classify_point wrong {wc}, ray parity wrong {wr}, of {total}"
            ));
            for s in samples {
                report.push(format!("    {s}"));
            }
            bad |= wc > 0 || wr > 0;
        }
    }
    println!("{}", report.join("\n"));
    assert!(!bad, "{}", report.join("\n"));
}

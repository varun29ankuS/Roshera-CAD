// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Boolean SDF SWEEP -- the set-membership falsifier of `boolean_sdf_oracle.rs`
//! run over a matrix of primitive pairs, placements and operations, so the
//! booleans are checked by the analytic signed-distance field case by case
//! rather than by hand-picked fixtures (Varun 2026-12-07: "use sdf to check if
//! booleans are behaving properly").
//!
//! For each case the operands are classified at every grid point BEFORE the
//! boolean (it retires them), the boolean runs, and the result is classified
//! at the same points. The expected membership is pure set logic:
//! `A ∪ B` = in A or in B, `A ∩ B` = in A and in B, `A − B` = in A and not in
//! B. Points within `eps` of any boundary are excluded and counted.
//!
//! Every case gets ONE verdict:
//! - `OK`            the result certifies SOUND and the field agrees everywhere
//!                   compared (or the result is the typed empty result and no
//!                   compared point is expected inside);
//! - `SILENT-WRONG`  the result certifies SOUND but the field DISAGREES -- a
//!                   wrong part every other check passes: the worst class;
//! - `UNSOUND`       a result came back but its certificate is not sound;
//! - `REFUSED`       a typed error (honest, but a gap if the input is valid);
//! - `EMPTY-WRONG`   the typed empty result, though the field expects material.
//!
//! A FALSIFIER, not a prover: `OK` means "no disagreement found at these
//! points". The classifier is `queries::classify_point`, a separate code path
//! from boolean construction; a defect in IT would show as disagreement too,
//! and is then a query defect to diagnose, not a boolean one.
//!
//! `#[ignore]`: a diagnostic sweep, run explicitly, like `gap_finder_sweep`:
//!   cargo test -p geometry-engine --test boolean_sdf_sweep -- --ignored --nocapture
//! It never fails on what it finds; it prints the table and writes it to
//! `<temp>/boolean_sdf_sweep.md`. Each finding becomes a RED test, then a fix.

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::{
    boolean_operation, transform_solid, BooleanOp, BooleanOptions, OperationError, TransformOptions,
};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::{classify_point, PointClass};
use std::f64::consts::PI;
use std::time::Instant;

/// One operand, in world coordinates.
#[derive(Clone, Copy, Debug)]
enum Shape {
    /// `w x d x h` box centred at `c`, then rotated by `rot` radians about
    /// `rot_axis` through `c`.
    Box {
        w: f64,
        d: f64,
        h: f64,
        c: [f64; 3],
        rot_axis: [f64; 3],
        rot: f64,
    },
    /// Cylinder from `base` along `axis` (normalised), radius `r`, length `h`.
    Cyl {
        base: [f64; 3],
        axis: [f64; 3],
        r: f64,
        h: f64,
    },
    Sphere {
        c: [f64; 3],
        r: f64,
    },
    /// Cone (frustum) from `base` along `axis`, radii `r0` at the base and
    /// `r1` at the top, length `h`.
    Cone {
        base: [f64; 3],
        axis: [f64; 3],
        r0: f64,
        r1: f64,
        h: f64,
    },
    Torus {
        c: [f64; 3],
        axis: [f64; 3],
        major: f64,
        minor: f64,
    },
}

fn p3(a: [f64; 3]) -> Point3 {
    Point3::new(a[0], a[1], a[2])
}

fn v3(a: [f64; 3]) -> Vector3 {
    let v = Vector3::new(a[0], a[1], a[2]);
    v.normalize().expect("non-zero axis")
}

fn bx(w: f64, d: f64, h: f64, c: [f64; 3]) -> Shape {
    Shape::Box {
        w,
        d,
        h,
        c,
        rot_axis: [1.0, 0.0, 0.0],
        rot: 0.0,
    }
}

fn bx_rot(w: f64, d: f64, h: f64, c: [f64; 3], rot_axis: [f64; 3], rot: f64) -> Shape {
    Shape::Box {
        w,
        d,
        h,
        c,
        rot_axis,
        rot,
    }
}

fn cyl(base: [f64; 3], axis: [f64; 3], r: f64, h: f64) -> Shape {
    Shape::Cyl { base, axis, r, h }
}

fn build(m: &mut BRepModel, s: Shape) -> Result<SolidId, String> {
    let solid = |g: GeometryId| match g {
        GeometryId::Solid(id) => Ok(id),
        other => Err(format!("built {other:?}")),
    };
    match s {
        Shape::Box {
            w,
            d,
            h,
            c,
            rot_axis,
            rot,
        } => {
            let id = solid(
                TopologyBuilder::new(m)
                    .create_box_3d(w, d, h)
                    .map_err(|e| format!("{e:?}"))?,
            )?;
            if rot != 0.0 {
                let r = Matrix4::rotation_axis(Point3::ORIGIN, v3(rot_axis), rot)
                    .map_err(|e| format!("{e:?}"))?;
                transform_solid(m, id, r, TransformOptions::default())
                    .map_err(|e| format!("{e:?}"))?;
            }
            transform_solid(
                m,
                id,
                Matrix4::from_translation(&Vector3::new(c[0], c[1], c[2])),
                TransformOptions::default(),
            )
            .map_err(|e| format!("{e:?}"))?;
            Ok(id)
        }
        Shape::Cyl { base, axis, r, h } => solid(
            TopologyBuilder::new(m)
                .create_cylinder_3d(p3(base), v3(axis), r, h)
                .map_err(|e| format!("{e:?}"))?,
        ),
        Shape::Sphere { c, r } => solid(
            TopologyBuilder::new(m)
                .create_sphere_3d(p3(c), r)
                .map_err(|e| format!("{e:?}"))?,
        ),
        Shape::Cone {
            base,
            axis,
            r0,
            r1,
            h,
        } => solid(
            TopologyBuilder::new(m)
                .create_cone_3d(p3(base), v3(axis), r0, r1, h)
                .map_err(|e| format!("{e:?}"))?,
        ),
        Shape::Torus {
            c,
            axis,
            major,
            minor,
        } => solid(
            TopologyBuilder::new(m)
                .create_torus_3d(p3(c), v3(axis), major, minor)
                .map_err(|e| format!("{e:?}"))?,
        ),
    }
}

/// A conservative world box around a shape.
fn aabb(s: Shape) -> (Point3, Point3) {
    let around = |c: Point3, r: f64| {
        (
            Point3::new(c.x - r, c.y - r, c.z - r),
            Point3::new(c.x + r, c.y + r, c.z + r),
        )
    };
    let segment = |a: Point3, b: Point3, r: f64| {
        (
            Point3::new(a.x.min(b.x) - r, a.y.min(b.y) - r, a.z.min(b.z) - r),
            Point3::new(a.x.max(b.x) + r, a.y.max(b.y) + r, a.z.max(b.z) + r),
        )
    };
    match s {
        Shape::Box {
            w, d, h, c, rot, ..
        } => {
            if rot == 0.0 {
                let c = p3(c);
                (
                    Point3::new(c.x - w / 2.0, c.y - d / 2.0, c.z - h / 2.0),
                    Point3::new(c.x + w / 2.0, c.y + d / 2.0, c.z + h / 2.0),
                )
            } else {
                around(p3(c), 0.5 * (w * w + d * d + h * h).sqrt())
            }
        }
        Shape::Cyl { base, axis, r, h } => {
            let a = p3(base);
            segment(a, a + v3(axis) * h, r)
        }
        Shape::Sphere { c, r } => around(p3(c), r),
        Shape::Cone {
            base,
            axis,
            r0,
            r1,
            h,
        } => {
            let a = p3(base);
            segment(a, a + v3(axis) * h, r0.max(r1))
        }
        Shape::Torus {
            c, major, minor, ..
        } => around(p3(c), major + minor),
    }
}

fn grid(min: Point3, max: Point3, n: usize) -> Vec<Point3> {
    let mut pts = Vec::with_capacity(n * n * n);
    for i in 0..n {
        for j in 0..n {
            for k in 0..n {
                let f = |lo: f64, hi: f64, t: usize| lo + (hi - lo) * (t as f64 + 0.5) / n as f64;
                pts.push(Point3::new(
                    f(min.x, max.x, i),
                    f(min.y, max.y, j),
                    f(min.z, max.z, k),
                ));
            }
        }
    }
    pts
}

fn expected(op: BooleanOp, a: bool, b: bool) -> bool {
    match op {
        BooleanOp::Union => a || b,
        BooleanOp::Intersection => a && b,
        BooleanOp::Difference => a && !b,
    }
}

struct Row {
    case: String,
    op: &'static str,
    verdict: &'static str,
    secs: f64,
    compared: usize,
    excluded: usize,
    disagree: usize,
    detail: String,
}

const GRID_N: usize = 18;

fn run_case(name: &str, a: Shape, b: Shape, op: BooleanOp) -> Row {
    let op_name = match op {
        BooleanOp::Union => "∪",
        BooleanOp::Intersection => "∩",
        BooleanOp::Difference => "−",
    };
    let row = |verdict: &'static str, secs: f64, detail: String| Row {
        case: name.to_string(),
        op: op_name,
        verdict,
        secs,
        compared: 0,
        excluded: 0,
        disagree: 0,
        detail,
    };
    let mut m = BRepModel::new();
    let (sa, sb) = match (build(&mut m, a), build(&mut m, b)) {
        (Ok(sa), Ok(sb)) => (sa, sb),
        (ea, eb) => {
            return row(
                "BUILD-FAIL",
                0.0,
                format!("{:?} / {:?}", ea.err(), eb.err()),
            );
        }
    };
    let (amin, amax) = aabb(a);
    let (bmin, bmax) = aabb(b);
    let pad = 0.05
        * ((amax.x - amin.x).max(bmax.x - bmin.x))
            .max((amax.y - amin.y).max(bmax.y - bmin.y))
            .max((amax.z - amin.z).max(bmax.z - bmin.z));
    let lo = Point3::new(
        amin.x.min(bmin.x) - pad,
        amin.y.min(bmin.y) - pad,
        amin.z.min(bmin.z) - pad,
    );
    let hi = Point3::new(
        amax.x.max(bmax.x) + pad,
        amax.y.max(bmax.y) + pad,
        amax.z.max(bmax.z) + pad,
    );
    let eps = m.tolerance().distance() * 100.0;
    let pts = grid(lo, hi, GRID_N);
    let pre: Vec<(Point3, PointClass, PointClass)> = pts
        .iter()
        .map(|&p| {
            (
                p,
                classify_point(&m, sa, p, eps),
                classify_point(&m, sb, p, eps),
            )
        })
        .collect();
    let expect_any = pre.iter().any(|&(_, ca, cb)| {
        ca != PointClass::On
            && cb != PointClass::On
            && expected(op, ca == PointClass::Inside, cb == PointClass::Inside)
    });

    let t0 = Instant::now();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        boolean_operation(&mut m, sa, sb, op, BooleanOptions::default())
    }));
    let secs = t0.elapsed().as_secs_f64();
    let out = match result {
        Err(_) => return row("PANIC", secs, "the boolean panicked".into()),
        Ok(Err(OperationError::EmptyResult)) => {
            return if expect_any {
                row(
                    "EMPTY-WRONG",
                    secs,
                    "typed empty result, but the field expects material".into(),
                )
            } else {
                row("OK", secs, "empty, as expected".into())
            };
        }
        Ok(Err(e)) => {
            let msg = format!("{e}");
            return row("REFUSED", secs, msg.chars().take(140).collect());
        }
        Ok(Ok(s)) => s,
    };
    let cert = m.certify_solid(out);
    let sound = cert.is_sound();

    let (mut compared, mut excluded, mut disagree) = (0usize, 0usize, 0usize);
    let (mut want_in, mut got_in) = (0usize, 0usize);
    let mut first: Option<String> = None;
    for (p, ca, cb) in pre {
        if ca == PointClass::On || cb == PointClass::On {
            excluded += 1;
            continue;
        }
        let cr = classify_point(&m, out, p, eps);
        if cr == PointClass::On {
            excluded += 1;
            continue;
        }
        compared += 1;
        let want = expected(op, ca == PointClass::Inside, cb == PointClass::Inside);
        let got = cr == PointClass::Inside;
        want_in += usize::from(want);
        got_in += usize::from(got);
        if want != got {
            disagree += 1;
            if first.is_none() {
                first = Some(format!(
                    "first at ({:.4},{:.4},{:.4}): A {:?} B {:?} -> expected {} got {:?}",
                    p.x,
                    p.y,
                    p.z,
                    ca,
                    cb,
                    if want { "inside" } else { "outside" },
                    cr
                ));
            }
        }
    }
    let verdict = match (sound, disagree) {
        (true, 0) => "OK",
        (true, _) => "SILENT-WRONG",
        (false, _) => "UNSOUND",
    };
    // Three volumes, to tell a wrong RESULT from a wrong REFEREE: the kernel's
    // own, the grid estimate of what set logic expects, and the grid estimate
    // of what the result classifies as inside. Kernel ~ result-field but !=
    // expected-field means the part is wrong; kernel ~ expected-field but
    // result-field off means the point query misreads a right part.
    let cell = (hi.x - lo.x) * (hi.y - lo.y) * (hi.z - lo.z) / (GRID_N * GRID_N * GRID_N) as f64;
    let kernel_v = m.calculate_solid_volume(out).unwrap_or(f64::NAN);
    let mut detail = format!(
        "V kernel={:.1} field-expected={:.1} field-result={:.1}; {}",
        kernel_v,
        want_in as f64 * cell,
        got_in as f64 * cell,
        first.unwrap_or_default()
    );
    if !sound {
        let errs = format!("{:?}", cert.errors);
        detail = format!(
            "{} cert: {}",
            detail,
            errs.chars().take(120).collect::<String>()
        );
    }
    Row {
        case: name.to_string(),
        op: op_name,
        verdict,
        secs,
        compared,
        excluded,
        disagree,
        detail,
    }
}

/// The case matrix: the module reviews' triggers, common machining geometry,
/// and the curved pairs, each under all three operations.
fn cases() -> Vec<(&'static str, Shape, Shape)> {
    let z = [0.0, 0.0, 1.0];
    let x = [1.0, 0.0, 0.0];
    let y = [0.0, 1.0, 0.0];
    let s45 = (PI / 4.0).sin();
    vec![
        // Controls.
        (
            "box/box corner overlap",
            bx(20.0, 20.0, 20.0, [0.0; 3]),
            bx(20.0, 20.0, 20.0, [10.0, 10.0, 10.0]),
        ),
        (
            "box/box resting on top (#3)",
            bx(10.0, 10.0, 10.0, [0.0, 0.0, 5.0]),
            bx(6.0, 6.0, 5.0, [0.0, 0.0, 12.5]),
        ),
        (
            "box/box flush side by side",
            bx(10.0, 10.0, 10.0, [0.0; 3]),
            bx(10.0, 10.0, 10.0, [10.0, 0.0, 0.0]),
        ),
        (
            "box/box tilted 30 overlap",
            bx(20.0, 20.0, 20.0, [0.0; 3]),
            bx_rot(20.0, 20.0, 20.0, [8.0, 0.0, 8.0], y, PI / 6.0),
        ),
        // Holes and bosses.
        (
            "box/cyl through hole",
            bx(40.0, 40.0, 10.0, [0.0; 3]),
            cyl([0.0, 0.0, -6.0], z, 6.0, 12.0),
        ),
        (
            "box/cyl blind hole",
            bx(40.0, 40.0, 10.0, [0.0; 3]),
            cyl([0.0, 0.0, 1.0], z, 6.0, 6.0),
        ),
        (
            "box/cyl boss flush on top",
            bx(40.0, 40.0, 10.0, [0.0; 3]),
            cyl([0.0, 0.0, 5.0], z, 6.0, 8.0),
        ),
        (
            "box/cyl tilted 30 through",
            bx(40.0, 40.0, 10.0, [0.0; 3]),
            cyl([0.0, -10.0, -17.32], [0.0, 0.5, 0.866025], 4.0, 40.0),
        ),
        (
            "box/cyl tangent inside (r = half width)",
            bx(20.0, 20.0, 10.0, [0.0; 3]),
            cyl([0.0, 0.0, -6.0], z, 10.0, 12.0),
        ),
        // Cylinder pairs.
        (
            "cyl/cyl perpendicular equal r (#11)",
            cyl([-40.0, 0.0, 0.0], x, 10.0, 80.0),
            cyl([0.0, -40.0, 0.0], y, 10.0, 80.0),
        ),
        (
            "cyl/cyl perpendicular unequal full pierce",
            cyl([-40.0, 0.0, 0.0], x, 10.0, 80.0),
            cyl([0.0, -40.0, 0.0], y, 5.0, 80.0),
        ),
        (
            "cyl/cyl cross drill partial breakout",
            cyl([-40.0, 0.0, 0.0], x, 10.0, 80.0),
            cyl([0.0, -40.0, 7.0], y, 5.0, 80.0),
        ),
        (
            "cyl/cyl 45 Y equal r (#10)",
            cyl([0.0, 0.0, -20.0], z, 5.0, 40.0),
            cyl([-20.0 * s45, 0.0, -20.0 * s45], [s45, 0.0, s45], 5.0, 40.0),
        ),
        (
            "cyl/cyl coaxial stacked overlap",
            cyl([0.0, 0.0, 0.0], z, 5.0, 20.0),
            cyl([0.0, 0.0, 10.0], z, 5.0, 20.0),
        ),
        (
            "cyl/cyl parallel offset overlap",
            cyl([0.0, 0.0, 0.0], z, 5.0, 20.0),
            cyl([6.0, 0.0, 0.0], z, 5.0, 20.0),
        ),
        (
            "cyl/slab cut in two (#5)",
            cyl([0.0, 0.0, 0.0], z, 5.0, 20.0),
            bx(20.0, 20.0, 2.0, [0.0, 0.0, 5.0]),
        ),
        (
            "cyl/tilted box oblique cut (#1)",
            cyl([0.0, 0.0, 0.0], z, 5.0, 20.0),
            bx_rot(30.0, 30.0, 30.0, [0.0, -7.5, 22.99], x, PI / 6.0),
        ),
        // Spheres.
        (
            "sphere/box straddle face",
            bx(20.0, 20.0, 20.0, [0.0; 3]),
            Shape::Sphere {
                c: [0.0, 0.0, 10.0],
                r: 6.0,
            },
        ),
        (
            "sphere/box corner poke",
            bx(20.0, 20.0, 20.0, [0.0; 3]),
            Shape::Sphere {
                c: [10.0, 10.0, 10.0],
                r: 6.0,
            },
        ),
        (
            "sphere/sphere overlap",
            Shape::Sphere {
                c: [0.0; 3],
                r: 10.0,
            },
            Shape::Sphere {
                c: [12.0, 0.0, 0.0],
                r: 8.0,
            },
        ),
        (
            "sphere/cyl through centre",
            Shape::Sphere {
                c: [0.0; 3],
                r: 10.0,
            },
            cyl([0.0, 0.0, -15.0], z, 4.0, 30.0),
        ),
        (
            "sphere/box tangent at a point",
            bx(20.0, 20.0, 20.0, [0.0; 3]),
            Shape::Sphere {
                c: [0.0, 0.0, 16.0],
                r: 6.0,
            },
        ),
        // Cones and tori.
        (
            "cone/box poke through top",
            bx(30.0, 30.0, 10.0, [0.0; 3]),
            Shape::Cone {
                base: [0.0, 0.0, -10.0],
                axis: z,
                r0: 8.0,
                r1: 2.0,
                h: 25.0,
            },
        ),
        (
            "cone/cyl coaxial",
            cyl([0.0, 0.0, 0.0], z, 5.0, 20.0),
            Shape::Cone {
                base: [0.0, 0.0, -5.0],
                axis: z,
                r0: 8.0,
                r1: 1.0,
                h: 30.0,
            },
        ),
        (
            "torus/rod through tube (#2)",
            Shape::Torus {
                c: [0.0; 3],
                axis: z,
                major: 10.0,
                minor: 3.0,
            },
            cyl([-15.0, 0.0, 0.0], x, 1.0, 30.0),
        ),
        (
            "torus/slab through middle",
            Shape::Torus {
                c: [0.0; 3],
                axis: z,
                major: 10.0,
                minor: 3.0,
            },
            bx(30.0, 30.0, 2.0, [0.0; 3]),
        ),
    ]
}

#[test]
#[ignore = "diagnostic sweep: run explicitly with --ignored --nocapture"]
fn boolean_sdf_sweep() {
    let only = std::env::var("BOOLEAN_SWEEP_ONLY").ok();
    let mut rows = Vec::new();
    for (name, a, b) in cases() {
        if let Some(filter) = &only {
            if !name.contains(filter.as_str()) {
                continue;
            }
        }
        for op in [
            BooleanOp::Union,
            BooleanOp::Intersection,
            BooleanOp::Difference,
        ] {
            let r = run_case(name, a, b, op);
            println!(
                "{:<44} {:<2} {:<12} {:>7.2}s cmp={:<5} excl={:<4} disagree={:<5} {}",
                r.case, r.op, r.verdict, r.secs, r.compared, r.excluded, r.disagree, r.detail
            );
            rows.push(r);
        }
    }
    let mut md = String::from(
        "| case | op | verdict | s | compared | excluded | disagree | detail |\n|---|---|---|---|---|---|---|---|\n",
    );
    for r in &rows {
        md.push_str(&format!(
            "| {} | {} | {} | {:.2} | {} | {} | {} | {} |\n",
            r.case,
            r.op,
            r.verdict,
            r.secs,
            r.compared,
            r.excluded,
            r.disagree,
            r.detail.replace('|', "/")
        ));
    }
    let mut tally = std::collections::BTreeMap::new();
    for r in &rows {
        *tally.entry(r.verdict).or_insert(0usize) += 1;
    }
    md.push_str(&format!("\nTally: {tally:?}\n"));
    println!("TALLY {tally:?}");
    let path = std::env::temp_dir().join("boolean_sdf_sweep.md");
    std::fs::write(&path, md).expect("write the sweep report");
    println!("report: {}", path.display());
}

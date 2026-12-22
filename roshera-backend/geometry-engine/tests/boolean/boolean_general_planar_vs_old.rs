//! Phase P3c head to head: the same box cases through `boolean_operation`
//! (the old path, its default options) and `boolean_general::boolean` (the
//! new), each in a fresh model with the same operands, measured for:
//! - volume error against the exact value (the boxes' intersection clipped
//!   exactly here as convex polyhedra; union and differences follow);
//! - the certificate's solidity fields, as the suite adapter reads them;
//! - body count and Betti numbers (the hand-built families, where they are
//!   known from the construction);
//! - refusal;
//! - median time of the boolean call alone.
//!
//! Writes `.scratch-conformance/p3c/planar_compare.csv` (one row per case
//! family) and `planar_old_misses.csv` (each old miss with its reason), when
//! `P3C_COMPARE_OUT` names the directory. Asserts nothing about the old
//! path; asserts that the new path is never worse than the old on quality
//! in any family.

#[path = "../planar_suite_cases/mod.rs"]
mod planar_suite_cases;

use std::collections::BTreeMap;
use std::time::Instant;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::{self, GeneralBooleanError};
use geometry_engine::operations::{
    boolean_operation, transform_solid, BooleanOp, BooleanOptions, OperationError, TransformOptions,
};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

/// A box: corner, edge directions (unit, right-handed) and size.
#[derive(Clone, Copy, Debug)]
struct Placed {
    origin: [f64; 3],
    x: [f64; 3],
    y: [f64; 3],
    z: [f64; 3],
    size: [f64; 3],
}

fn v(a: [f64; 3]) -> Vector3 {
    Vector3::new(a[0], a[1], a[2])
}

fn place(m: &mut BRepModel, p: &Placed) -> SolidId {
    let g = TopologyBuilder::new(m)
        .create_box_3d(p.size[0], p.size[1], p.size[2])
        .unwrap_or_else(|e| panic!("box: {e:?}"));
    let GeometryId::Solid(id) = g else {
        panic!("not a solid")
    };
    let frame = Matrix4::from_cols(v(p.x), v(p.y), v(p.z), v(p.origin));
    let corner = Matrix4::from_translation(&Vector3::new(
        p.size[0] / 2.0,
        p.size[1] / 2.0,
        p.size[2] / 2.0,
    ));
    transform_solid(m, id, frame * corner, TransformOptions::default())
        .unwrap_or_else(|e| panic!("placing: {e:?}"));
    id
}

/// A convex polyhedron as its faces, each counter-clockwise from outside.
type Poly = Vec<Vec<Point3>>;

fn box_poly(p: &Placed) -> Poly {
    let (x, y, z) = (v(p.x) * p.size[0], v(p.y) * p.size[1], v(p.z) * p.size[2]);
    let o = v(p.origin);
    let c = |i: f64, j: f64, k: f64| o + x * i + y * j + z * k;
    vec![
        vec![c(0., 0., 0.), c(0., 1., 0.), c(1., 1., 0.), c(1., 0., 0.)],
        vec![c(0., 0., 1.), c(1., 0., 1.), c(1., 1., 1.), c(0., 1., 1.)],
        vec![c(0., 0., 0.), c(1., 0., 0.), c(1., 0., 1.), c(0., 0., 1.)],
        vec![c(0., 1., 0.), c(0., 1., 1.), c(1., 1., 1.), c(1., 1., 0.)],
        vec![c(0., 0., 0.), c(0., 0., 1.), c(0., 1., 1.), c(0., 1., 0.)],
        vec![c(1., 0., 0.), c(1., 1., 0.), c(1., 1., 1.), c(1., 0., 1.)],
    ]
}

/// The box's six half-spaces `n·p ≤ d`.
fn box_planes(p: &Placed) -> Vec<(Vector3, f64)> {
    let o = v(p.origin);
    let mut out = Vec::new();
    for (axis, len) in [
        (v(p.x), p.size[0]),
        (v(p.y), p.size[1]),
        (v(p.z), p.size[2]),
    ] {
        out.push((-axis, -axis.dot(&o)));
        out.push((axis, axis.dot(&o) + len));
    }
    out
}

/// `poly` clipped to `n·p ≤ d`, as convex polygons clip. A vertex within
/// rounding of the plane is on it; a polyhedron with nothing strictly
/// outside is kept whole (a face lying in the plane is not capped twice).
fn clip(poly: &Poly, n: Vector3, d: f64) -> Poly {
    let eps = 1e-11 * (1.0 + d.abs());
    let side = |p: &Point3| {
        let s = n.dot(p) - d;
        if s.abs() <= eps {
            0.0
        } else {
            s
        }
    };
    if !poly.iter().flatten().any(|p| side(p) > 0.0) {
        return poly.clone();
    }
    let mut out: Poly = Vec::new();
    let mut cap: Vec<Point3> = Vec::new();
    for f in poly {
        let mut kept = Vec::new();
        let m = f.len();
        for i in 0..m {
            let (a, b) = (f[i], f[(i + 1) % m]);
            let (da, db) = (side(&a), side(&b));
            if da <= 0.0 {
                kept.push(a);
            }
            if da == 0.0 {
                cap.push(a);
            }
            if (da < 0.0 && db > 0.0) || (da > 0.0 && db < 0.0) {
                let q = a + (b - a) * (da / (da - db));
                kept.push(q);
                cap.push(q);
            }
        }
        if kept.len() >= 3 {
            out.push(kept);
        }
    }
    if cap.len() >= 3 {
        let c = cap.iter().fold(Vector3::ZERO, |s, &p| s + p) * (1.0 / cap.len() as f64);
        let e1 = n.perpendicular().normalize().unwrap_or(Vector3::X);
        let e2 = n.cross(&e1);
        let ang = |p: &Point3| {
            let q = *p - c;
            q.dot(&e2).atan2(q.dot(&e1))
        };
        cap.sort_by(|a, b| ang(a).total_cmp(&ang(b)));
        cap.dedup_by(|a, b| a.distance(b) <= 1e-12 * (1.0 + c.magnitude()));
        if cap.len() >= 3 {
            out.push(cap);
        }
    }
    out
}

/// The volume a result's planar faces bound: the divergence theorem over
/// its exact polygons (Green's theorem per face), measured from the solid's
/// first vertex so that a solid far from the origin keeps its digits; each
/// face signed by its orientation. The same measure for both paths: the
/// kernel's mass properties lose 1e-5 mm³ at 2e4 mm from the origin (on the
/// operands too) and refuse an inertia tensor at 5e5 mm.
fn polyhedral_volume(m: &BRepModel, id: SolidId) -> Option<f64> {
    let s = m.solids.get(id)?;
    let mut origin: Option<Vector3> = None;
    let mut sum = 0.0;
    for sh in s.all_shells() {
        for &f in &m.shells.get(sh)?.faces {
            let face = m.faces.get(f)?;
            let sign = if face.orientation.is_forward() {
                1.0
            } else {
                -1.0
            };
            for &l in std::iter::once(&face.outer_loop).chain(&face.inner_loops) {
                let lp = m.loops.get(l)?;
                let mut pts = Vec::new();
                for (&e, &fwd) in lp.edges.iter().zip(&lp.orientations) {
                    let edge = m.edges.get(e)?;
                    let v = if fwd {
                        edge.start_vertex
                    } else {
                        edge.end_vertex
                    };
                    pts.push(m.vertices.get(v)?.point());
                }
                let Some(&first) = pts.first() else {
                    continue;
                };
                let o = *origin.get_or_insert(first);
                for i in 1..pts.len().saturating_sub(1) {
                    let (a, b, c) = (pts[0] - o, pts[i] - o, pts[i + 1] - o);
                    sum += sign * a.dot(&b.cross(&c)) / 6.0;
                }
            }
        }
    }
    Some(sum)
}

fn poly_volume(poly: &Poly) -> f64 {
    let Some(o) = poly.first().and_then(|f| f.first()).copied() else {
        return 0.0;
    };
    let mut s = 0.0;
    for f in poly {
        for i in 1..f.len().saturating_sub(1) {
            s += (f[0] - o).dot(&(f[i] - o).cross(&(f[i + 1] - o))) / 6.0;
        }
    }
    s
}

fn overlap_volume(a: &Placed, b: &Placed) -> f64 {
    let mut p = box_poly(a);
    for (n, d) in box_planes(b) {
        p = clip(&p, n, d);
    }
    poly_volume(&p).max(0.0)
}

fn area(p: &Placed) -> f64 {
    let [x, y, z] = p.size;
    2.0 * (x * y + y * z + z * x)
}

/// A family case: two boxes, and the Betti numbers each operation must give
/// (`None`: empty), where known.
struct FamilyCase {
    family: String,
    name: String,
    a: Placed,
    b: Placed,
    betti: Option<[Option<(usize, usize, usize)>; 4]>,
}

const OPS: [(BooleanOp, bool, &str); 4] = [
    (BooleanOp::Union, false, "a ∪ b"),
    (BooleanOp::Intersection, false, "a ∩ b"),
    (BooleanOp::Difference, false, "a ∖ b"),
    (BooleanOp::Difference, true, "b ∖ a"),
];

fn pose_frame(axis: [f64; 3], angle: f64, at: [f64; 3]) -> (Vector3, Vector3, Vector3, Vector3) {
    let r = Matrix4::from_axis_angle(&v(axis), angle).unwrap_or(Matrix4::IDENTITY);
    let t = |w: Vector3| r.transform_vector(&w);
    (t(Vector3::X), t(Vector3::Y), t(Vector3::Z), v(at))
}

fn in_pose(pose: (Vector3, Vector3, Vector3, Vector3), corner: [f64; 3], size: [f64; 3]) -> Placed {
    let (x, y, z, o) = pose;
    let c = o + x * corner[0] + y * corner[1] + z * corner[2];
    let a = |w: Vector3| [w.x, w.y, w.z];
    Placed {
        origin: a(c),
        x: a(x),
        y: a(y),
        z: a(z),
        size,
    }
}

fn family_cases() -> Vec<FamilyCase> {
    let poses = [
        pose_frame([1.0, 2.0, 3.0], 0.7, [3.25, -1.5, 2.0]),
        pose_frame([-2.0, 1.0, 0.5], 1.9, [-10.0, 4.0, 7.75]),
        pose_frame([0.3, -0.8, 0.52], 2.6, [120.0, -75.5, 33.0]),
    ];
    let one = Some((1, 0, 0));
    let two = Some((2, 0, 0));
    #[allow(clippy::type_complexity)]
    let table: [(
        &str,
        [f64; 3],
        [f64; 3],
        [f64; 3],
        [f64; 3],
        [Option<(usize, usize, usize)>; 4],
    ); 10] = [
        (
            "overlap",
            [0.; 3],
            [2., 3., 4.],
            [1., 1.5, 2.],
            [3., 2., 2.5],
            [one, one, one, one],
        ),
        (
            "flush box on a box",
            [0.; 3],
            [4., 3., 2.],
            [1., 0.5, 2.],
            [2., 2., 1.],
            [one, None, one, one],
        ),
        (
            "flush tops",
            [0.; 3],
            [4., 3., 2.],
            [2., 1., 0.],
            [4., 3., 2.],
            [one, one, one, one],
        ),
        (
            "touching along an edge",
            [0.; 3],
            [2., 3., 4.],
            [2., 3., 0.5],
            [1., 2., 2.5],
            [two, None, one, one],
        ),
        (
            "touching at a vertex",
            [0.; 3],
            [2., 3., 4.],
            [2., 3., 4.],
            [1., 2., 1.],
            [two, None, one, one],
        ),
        (
            "apart",
            [0.; 3],
            [2., 3., 4.],
            [5., -1., 2.],
            [1., 1.5, 1.],
            [two, None, one, one],
        ),
        (
            "contained",
            [0.; 3],
            [5., 4., 3.],
            [1., 1., 1.],
            [2., 1., 1.],
            [one, one, Some((1, 0, 1)), None],
        ),
        (
            "through-hole",
            [0.; 3],
            [5., 4., 3.],
            [1., 1., -1.],
            [2., 1., 5.],
            [one, one, Some((1, 1, 0)), two],
        ),
        (
            "through-slot",
            [0.; 3],
            [5., 4., 3.],
            [1., -1., -1.],
            [2., 3., 5.],
            [one, one, one, one],
        ),
        (
            "a with itself",
            [0.; 3],
            [2., 3., 4.],
            [0.; 3],
            [2., 3., 4.],
            [one, one, None, None],
        ),
    ];
    let mut out = Vec::new();
    for (k, pose) in poses.iter().enumerate() {
        for (family, ca, sa, cb, sb, betti) in &table {
            out.push(FamilyCase {
                family: (*family).to_string(),
                name: format!("pose {k}"),
                a: in_pose(*pose, *ca, *sa),
                b: in_pose(*pose, *cb, *sb),
                betti: Some(*betti),
            });
        }
    }
    for c in planar_suite_cases::CASES {
        let p = |q: &planar_suite_cases::Placed| Placed {
            origin: q.origin,
            x: q.x,
            y: q.y,
            z: q.z,
            size: q.size,
        };
        out.push(FamilyCase {
            family: format!("suite {}", c.test.trim_start_matches("booleans/")),
            name: c.id.to_string(),
            a: p(&c.a),
            b: p(&c.b),
            betti: None,
        });
    }
    out
}

/// One run's outcome.
#[derive(Default, Clone)]
struct Outcome {
    volume_ok: bool,
    cert_ok: bool,
    topo_ok: Option<bool>,
    refused: bool,
    ms: f64,
    why: String,
}

impl Outcome {
    fn right(&self) -> bool {
        self.volume_ok && self.cert_ok && self.topo_ok != Some(false) && !self.refused
    }
}

fn certificate_failures(m: &mut BRepModel, id: SolidId) -> Vec<&'static str> {
    let c = m.certify_solid(id);
    [
        (c.brep_valid, "brep_valid"),
        (c.watertight, "watertight"),
        (c.manifold, "manifold"),
        (c.oriented, "oriented"),
        (c.shells_outward, "shells_outward"),
        (c.self_intersection_free, "self_intersection_free"),
        (c.topology.consistent.is_sound(), "topology"),
    ]
    .iter()
    .filter(|(ok, _)| !ok)
    .map(|(_, n)| *n)
    .collect()
}

/// `op` of `first` and `second` through one path, judged.
fn judge(
    general: bool,
    first: &Placed,
    second: &Placed,
    op: BooleanOp,
    exact: f64,
    band: f64,
    empty_below: f64,
    betti: Option<Option<(usize, usize, usize)>>,
) -> Outcome {
    let mut m = BRepModel::new();
    let x = place(&mut m, first);
    let y = place(&mut m, second);
    let t = Instant::now();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if general {
            boolean_general::boolean(&mut m, x, y, op, BooleanOptions::default()).map_err(|e| {
                match e {
                    GeneralBooleanError::EmptyResult => None,
                    other => Some(other.to_string()),
                }
            })
        } else {
            boolean_operation(&mut m, x, y, op, BooleanOptions::default()).map_err(|e| match e {
                OperationError::EmptyResult => None,
                other => Some(format!("{other:?}")),
            })
        }
    }));
    let ms = t.elapsed().as_secs_f64() * 1e3;
    let mut o = Outcome {
        ms,
        ..Outcome::default()
    };
    // Empty only where nothing is left: a slab a millionth thick is
    // material the suite measures (its area and volume).
    let want_empty = exact <= empty_below;
    match r {
        Err(_) => {
            o.refused = true;
            o.why = "panicked".into();
        }
        Ok(Err(None)) => {
            o.volume_ok = want_empty;
            o.cert_ok = true;
            o.topo_ok = betti.map(|b| b.is_none());
            if !want_empty {
                o.why = format!("empty, want volume {exact}");
            }
        }
        Ok(Err(Some(e))) => {
            o.refused = true;
            o.why = e.chars().take(160).collect();
        }
        Ok(Ok(id)) => {
            let vol = polyhedral_volume(&m, id);
            o.volume_ok = !want_empty && vol.is_some_and(|v| (v - exact).abs() <= band);
            let bad = certificate_failures(&mut m, id);
            o.cert_ok = bad.is_empty();
            if let Some(b) = betti {
                let c = m.certify_solid(id);
                let got = c.topology.brep.map(|x| (x.b0, x.b1, x.b2));
                o.topo_ok = Some(b.is_some() && got == b);
            }
            if !o.right() {
                o.why = format!("volume {vol:?} want {exact}; certificate fails {bad:?}");
            }
        }
    }
    o
}

fn median(mut xs: Vec<f64>) -> f64 {
    if xs.is_empty() {
        return f64::NAN;
    }
    xs.sort_by(f64::total_cmp);
    xs[xs.len() / 2]
}

#[test]
fn planar_head_to_head() {
    #[derive(Default)]
    struct Tally {
        cases: usize,
        runs: usize,
        right: [usize; 2],
        volume: [usize; 2],
        cert: [usize; 2],
        topo: [usize; 2],
        topo_runs: usize,
        refused: [usize; 2],
        ms: [Vec<f64>; 2],
    }
    let mut tally: BTreeMap<String, Tally> = BTreeMap::new();
    let mut misses: Vec<String> = Vec::new();
    for case in family_cases() {
        let inter = overlap_volume(&case.a, &case.b);
        let (va, vb) = (
            case.a.size.iter().product::<f64>(),
            case.b.size.iter().product::<f64>(),
        );
        let band = 1e-7 * (area(&case.a) + area(&case.b)) + 1e-9 * (va + vb);
        let t = tally.entry(case.family.clone()).or_default();
        t.cases += 1;
        for (k, &(op, swap, name)) in OPS.iter().enumerate() {
            let exact = match (op, swap) {
                (BooleanOp::Union, _) => va + vb - inter,
                (BooleanOp::Intersection, _) => inter,
                (BooleanOp::Difference, false) => va - inter,
                (BooleanOp::Difference, true) => vb - inter,
            };
            let (first, second) = if swap {
                (&case.b, &case.a)
            } else {
                (&case.a, &case.b)
            };
            let betti = case.betti.map(|b| b[k]);
            t.runs += 1;
            if betti.is_some() {
                t.topo_runs += 1;
            }
            for (path, general) in [(0, true), (1, false)] {
                let o = judge(
                    general,
                    first,
                    second,
                    op,
                    exact,
                    band,
                    1e-9 * (va + vb),
                    betti,
                );
                t.right[path] += usize::from(o.right());
                t.volume[path] += usize::from(o.volume_ok);
                t.cert[path] += usize::from(o.cert_ok);
                t.topo[path] += usize::from(o.topo_ok == Some(true));
                t.refused[path] += usize::from(o.refused);
                t.ms[path].push(o.ms);
                if !o.right() {
                    misses.push(format!(
                        "{},{},{},{},{},{},{},{:?},\"{}\"",
                        if general { "new" } else { "old" },
                        case.family,
                        case.name,
                        name,
                        o.volume_ok,
                        o.cert_ok,
                        o.refused,
                        o.topo_ok,
                        o.why.replace('"', "'")
                    ));
                }
            }
        }
    }
    let mut csv = String::from(
        "family,cases,runs,new_right,old_right,new_volume_ok,old_volume_ok,new_cert_ok,old_cert_ok,\
         topo_runs,new_topo_ok,old_topo_ok,new_refused,old_refused,new_median_ms,old_median_ms,\
         quality_winner,speed_winner\n",
    );
    let mut worse: Vec<String> = Vec::new();
    for (family, t) in &tally {
        let (nm, om) = (median(t.ms[0].clone()), median(t.ms[1].clone()));
        let quality = match t.right[0].cmp(&t.right[1]) {
            std::cmp::Ordering::Greater => "new",
            std::cmp::Ordering::Less => "old",
            std::cmp::Ordering::Equal => "tie",
        };
        let speed = if nm < om { "new" } else { "old" };
        csv.push_str(&format!(
            "{family},{},{},{},{},{},{},{},{},{},{},{},{},{},{nm:.3},{om:.3},{quality},{speed}\n",
            t.cases,
            t.runs,
            t.right[0],
            t.right[1],
            t.volume[0],
            t.volume[1],
            t.cert[0],
            t.cert[1],
            t.topo_runs,
            t.topo[0],
            t.topo[1],
            t.refused[0],
            t.refused[1],
        ));
        if t.right[0] < t.right[1] {
            worse.push(family.clone());
        }
    }
    eprintln!("{csv}");
    if let Ok(dir) = std::env::var("P3C_COMPARE_OUT") {
        let dir = std::path::Path::new(&dir);
        std::fs::write(dir.join("planar_compare.csv"), &csv)
            .unwrap_or_else(|e| panic!("writing the comparison: {e}"));
        let mut detail =
            String::from("path,family,case,op,volume_ok,cert_ok,refused,topo_ok,why\n");
        for line in &misses {
            detail.push_str(line);
            detail.push('\n');
        }
        std::fs::write(dir.join("planar_old_misses.csv"), detail)
            .unwrap_or_else(|e| panic!("writing the misses: {e}"));
    }
    assert!(
        worse.is_empty(),
        "the new path is right less often than the old in: {worse:?}"
    );
}

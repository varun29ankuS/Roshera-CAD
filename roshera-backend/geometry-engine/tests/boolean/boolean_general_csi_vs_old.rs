// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! Head to head (phase P3a, the owner's rule: compare new with old on quality
//! AND speed): the general boolean's curve × surface and curve × curve
//! intersection against `operations::intersect::intersect_curve_surface` and
//! `intersect_curves`, on the same cases, scored against this file's oracle
//! (exact values, or the dense grid of `csi_cases`): missed and extra
//! meetings, the error of the found ones, and the median time over 20 runs.
//!
//! The table is written to `.scratch-conformance/p3a/csi_compare.csv`. The
//! test asserts only that the new side is right; the comparison is a report.

#[path = "../csi_cases/mod.rs"]
mod csi_cases;

use csi_cases::{at, curves, nurbs, oracle, poses, surfaces, Pose, S};
use geometry_engine::math::{Point3, Tolerance};
use geometry_engine::operations::boolean_general::{
    curve_curve, curve_surface, tol, AnalyticSurface, CurveSurfaceMeet,
};
use geometry_engine::operations::intersect::{
    intersect_curve_surface, intersect_curves, IntersectionResult,
};
use geometry_engine::primitives::curve::{Arc, Circle, Curve, Line, ParameterRange};
use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
use geometry_engine::primitives::face::{Face, FaceOrientation};
use geometry_engine::primitives::r#loop::{Loop, LoopType};
use geometry_engine::primitives::surface::Plane;
use geometry_engine::primitives::topology_builder::BRepModel;
use std::collections::BTreeMap;
use std::io::Write;
use std::time::Instant;

const RUNS: usize = 20;
const MATCH: f64 = 1e-6;
const L: f64 = tol::LINEAR;

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// What one side reported: points, or that the curve lies in the surface,
/// or a refusal.
#[derive(Clone, Debug)]
enum Got {
    Points(Vec<Point3>),
    InSurface,
    Refused(String),
}

/// One side's score on a case.
#[derive(Clone, Debug)]
struct Score {
    found: usize,
    missed: usize,
    extra: usize,
    err: f64,
    off: f64,
    us: f64,
    status: String,
}

impl Score {
    fn right(&self) -> bool {
        self.missed == 0 && self.extra == 0 && self.err <= MATCH && self.status == "ok"
    }
}

/// Scores reported points against the expected ones: an expected point with
/// no reported point within MATCH is missed, a reported point within MATCH of
/// no expected one is extra (several reports of one point count once).
fn score(
    got: &Got,
    want: &[Point3],
    want_in: bool,
    dist: &dyn Fn(Point3) -> f64,
    us: f64,
) -> Score {
    let mut s = Score {
        found: 0,
        missed: 0,
        extra: 0,
        err: 0.0,
        off: 0.0,
        us,
        status: "ok".into(),
    };
    match got {
        Got::Refused(e) => {
            s.missed = want.len() + usize::from(want_in);
            s.status = format!("refused: {e}");
        }
        Got::InSurface => {
            if !want_in {
                s.extra = 1;
                s.missed = want.len();
            }
            s.found = 1;
        }
        Got::Points(pts) => {
            if want_in {
                s.missed = 1;
            }
            s.found = pts.len();
            for w in want {
                match pts.iter().map(|p| p.distance(w)).min_by(f64::total_cmp) {
                    Some(d) if d <= MATCH => s.err = s.err.max(d),
                    _ => s.missed += 1,
                }
            }
            let mut extras: Vec<Point3> = Vec::new();
            for p in pts {
                s.off = s.off.max(dist(*p).abs());
                if !want.iter().any(|w| w.distance(p) <= MATCH)
                    && !extras.iter().any(|e| e.distance(p) <= MATCH)
                {
                    extras.push(*p);
                }
            }
            s.extra = extras.len();
        }
    }
    s
}

fn new_csi(
    c: &dyn Curve,
    range: (f64, f64),
    k: &dyn geometry_engine::primitives::surface::Surface,
) -> (Got, f64) {
    let mut times = Vec::with_capacity(RUNS);
    let mut got = Got::Points(Vec::new());
    for _ in 0..RUNS {
        let t0 = Instant::now();
        let r = AnalyticSurface::from_surface(k)
            .map_err(|e| e.to_string())
            .and_then(|s| curve_surface(c, range, &s).map_err(|e| e.to_string()));
        times.push(t0.elapsed().as_secs_f64() * 1e6);
        got = match r {
            Ok(CurveSurfaceMeet::InSurface) => Got::InSurface,
            Ok(CurveSurfaceMeet::Meets { hits, along }) => {
                if along.is_empty() {
                    Got::Points(hits.iter().map(|h| h.point).collect())
                } else {
                    Got::InSurface
                }
            }
            Err(e) => Got::Refused(e),
        };
    }
    (got, median(times))
}

fn old_result(r: Result<IntersectionResult, String>) -> Got {
    match r {
        Ok(IntersectionResult::None) => Got::Points(Vec::new()),
        Ok(IntersectionResult::Points(p)) => Got::Points(p.iter().map(|x| x.position).collect()),
        Ok(IntersectionResult::Curves(_)) | Ok(IntersectionResult::Surface(_)) => Got::InSurface,
        Err(e) => Got::Refused(e),
    }
}

/// The operands as the kernel's own topology carries them: the curve on an
/// edge between real vertices at its ends, the surface on a face whose outer
/// loop holds that edge.
fn old_operands(
    model: &mut BRepModel,
    c: &dyn Curve,
    range: (f64, f64),
    k: Box<dyn geometry_engine::primitives::surface::Surface>,
) -> (u32, u32) {
    let (a, b) = (at(c, range.0), at(c, range.1));
    let va = model.vertices.add(a.x, a.y, a.z);
    let vb = model.vertices.add(b.x, b.y, b.z);
    let cid = model.curves.add(c.clone_box());
    let sid = model.surfaces.add(k);
    let eid = model.edges.add(Edge::new(
        0,
        va,
        vb,
        cid,
        EdgeOrientation::Forward,
        ParameterRange::new(range.0, range.1),
    ));
    let mut lp = Loop::new(0, LoopType::Outer);
    lp.add_edge(eid, true);
    let lid = model.loops.add(lp);
    let fid = model
        .faces
        .add(Face::new(0, sid, lid, FaceOrientation::Forward));
    (eid, fid)
}

fn old_csi(
    c: &dyn Curve,
    range: (f64, f64),
    k: Box<dyn geometry_engine::primitives::surface::Surface>,
    tolerance: Tolerance,
) -> (Got, f64) {
    let mut model = BRepModel::new();
    let (eid, fid) = old_operands(&mut model, c, range, k);
    let mut times = Vec::with_capacity(RUNS);
    let mut got = Got::Points(Vec::new());
    for _ in 0..RUNS {
        let t0 = Instant::now();
        let r = intersect_curve_surface(&model, eid, fid, tolerance).map_err(|e| e.to_string());
        times.push(t0.elapsed().as_secs_f64() * 1e6);
        got = old_result(r);
    }
    (got, median(times))
}

/// A curve × surface case: the expected meetings (all, crossings and
/// touches), or that the curve lies in the surface.
struct Case {
    curve_kind: String,
    surface_kind: String,
    name: String,
    pose: usize,
    curve: Box<dyn Curve>,
    s: S,
    want: Vec<Point3>,
    want_in: bool,
}

fn general_cases() -> Vec<Case> {
    let mut out = Vec::new();
    for (pi, pose) in poses().iter().enumerate() {
        for c in curves(pose) {
            let mut ss = surfaces(pose);
            ss.extend(csi_cases::surfaces_through(c.curve.as_ref(), pose));
            for s in ss {
                let range = c.range();
                let want = oracle(c.curve.as_ref(), range, &s, 4000)
                    .into_iter()
                    .map(|o| o.point)
                    .collect();
                out.push(Case {
                    curve_kind: c.kind.to_string(),
                    surface_kind: s.kind().to_string(),
                    name: c.name.to_string(),
                    pose: pi,
                    curve: c.curve.clone_box(),
                    s,
                    want,
                    want_in: false,
                });
            }
        }
    }
    out
}

/// Tangent contacts and near misses, with their exact contact points.
fn touch_cases() -> Vec<Case> {
    let mut out = Vec::new();
    for (pi, pose) in poses().iter().enumerate() {
        for (off, tag) in [
            (0.0, "tangent"),
            (0.5 * L, "+0.5L"),
            (2.0 * L, "+2L"),
            (-0.5 * L, "-0.5L"),
        ] {
            for (name, kind, curve, s, contact) in contact_cases(pose, off) {
                let want = if off > 1.5 * L {
                    Vec::new()
                } else if off < 0.0 && kind != "nurbs" {
                    // What dips past the surface crosses it twice, however
                    // little it dips. (A freeform curve is no truer than the
                    // tolerance: its dip within it is one touch.)
                    either_side(curve.as_ref(), &s, contact).to_vec()
                } else {
                    vec![contact]
                };
                out.push(Case {
                    curve_kind: kind.to_string(),
                    surface_kind: s.kind().to_string(),
                    name: format!("{name} {tag}"),
                    pose: pi,
                    curve,
                    s,
                    want,
                    want_in: false,
                });
            }
        }
        // Curves lying in surfaces.
        let cyl = S::cyl(pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 3.0);
        let sph = S::sphere(pose, [0.0, 0.0, 0.0], 4.0);
        let pln = S::plane(pose, [0.0, 0.0, 1.0], [0.0, 0.0, 1.0]);
        let lying: Vec<(&str, &str, Box<dyn Curve>, S)> = vec![
            (
                "generator on a cylinder",
                "line",
                Box::new(Line::new(pose.p(3.0, 0.0, -4.0), pose.p(3.0, 0.0, 5.0))),
                cyl,
            ),
            (
                "small circle on a sphere",
                "circle",
                Box::new(Circle::new(pose.p(0.0, 0.0, 2.4), pose.v(0.0, 0.0, 1.0), 3.2).unwrap()),
                sph,
            ),
            (
                "line in a plane",
                "line",
                Box::new(Line::new(pose.p(-3.0, 2.0, 1.0), pose.p(4.0, -1.0, 1.0))),
                pln,
            ),
            (
                "circle in a plane",
                "circle",
                Box::new(Circle::new(pose.p(1.0, 1.0, 1.0), pose.v(0.0, 0.0, 1.0), 2.0).unwrap()),
                pln,
            ),
        ];
        for (name, kind, curve, s) in lying {
            out.push(Case {
                curve_kind: kind.to_string(),
                surface_kind: s.kind().to_string(),
                name: format!("{name} (lies in it)"),
                pose: pi,
                curve,
                s,
                want: Vec::new(),
                want_in: true,
            });
        }
    }
    out
}

/// Where `c` crosses `s` on either side of `contact`, which it passes a hair
/// beyond the surface.
fn either_side(c: &dyn Curve, s: &S, contact: Point3) -> [Point3; 2] {
    let r = c.parameter_range();
    let (t0, t1) = (r.start, r.end);
    let far = |t: f64| at(c, t).distance(&contact);
    let step = (t1 - t0) / 4000.0;
    let near = (0..=4000)
        .map(|k| t0 + step * k as f64)
        .min_by(|a, b| far(*a).total_cmp(&far(*b)))
        .expect("a sample");
    let (mut lo, mut hi) = (near - step, near + step);
    for _ in 0..100 {
        let third = (hi - lo) / 3.0;
        if far(lo + third) <= far(hi - third) {
            hi -= third;
        } else {
            lo += third;
        }
    }
    let middle = 0.5 * (lo + hi);
    let beyond = s.sd(at(c, middle)) < 0.0;
    [-1.0, 1.0].map(|way| {
        let (mut inner, mut outer) = (0.0, 1e-6 * (t1 - t0));
        while (s.sd(at(c, middle + way * outer)) < 0.0) == beyond {
            inner = outer;
            outer *= 2.0;
        }
        for _ in 0..80 {
            let m = 0.5 * (inner + outer);
            if (s.sd(at(c, middle + way * m)) < 0.0) == beyond {
                inner = m;
            } else {
                outer = m;
            }
        }
        at(c, middle + way * 0.5 * (inner + outer))
    })
}

fn contact_cases(
    pose: &Pose,
    off: f64,
) -> Vec<(&'static str, &'static str, Box<dyn Curve>, S, Point3)> {
    let r = 3.0;
    let cyl = S::cyl(pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], r);
    let sph = S::sphere(pose, [0.0, 0.0, 0.0], 4.0);
    let tor = S::torus(pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 5.0, 1.6);
    let half = 0.45_f64;
    let cone = S::cone(pose, [0.0, 0.0, -6.0], [0.0, 0.0, 1.0], half);
    let sec = 6.0 * half.tan();
    let straight = |y: f64, z: f64| -> Box<dyn Curve> {
        Box::new(nurbs(
            pose,
            3,
            &[
                [-4.0, y, z],
                [-1.5, y, z],
                [1.0, y, z],
                [3.5, y, z],
                [6.0, y, z],
            ],
            &[1.0; 5],
            &[0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0],
        ))
    };
    vec![
        (
            "line tangent to cylinder",
            "line",
            Box::new(Line::new(
                pose.p(-5.0, r + off, -2.0),
                pose.p(6.0, r + off, 1.5),
            )),
            cyl,
            pose.p(0.0, r, -2.0 + 5.0 / 11.0 * 3.5),
        ),
        (
            "line tangent to sphere",
            "line",
            Box::new(Line::new(
                pose.p(-5.0, 4.0 + off, 0.0),
                pose.p(6.0, 4.0 + off, 0.0),
            )),
            sph,
            pose.p(0.0, 4.0, 0.0),
        ),
        (
            "circle tangent to sphere",
            "circle",
            Box::new(Circle::new(pose.p(6.5 + off, 0.0, 0.0), pose.v(0.0, 0.3, 1.0), 2.5).unwrap()),
            sph,
            pose.p(4.0, 0.0, 0.0),
        ),
        (
            "arc tangent to plane",
            "arc",
            Box::new(
                Arc::with_x_axis(
                    pose.p(0.0, 0.0, 3.0 + off),
                    pose.v(0.0, 1.0, 0.0),
                    pose.v(1.0, 0.0, 0.0),
                    3.0,
                    0.6,
                    2.0,
                )
                .unwrap(),
            ),
            S::plane(pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
            pose.p(0.0, 0.0, 0.0),
        ),
        (
            "line on torus equator",
            "line",
            Box::new(Line::new(
                pose.p(-4.0, 6.6 + off, 0.0),
                pose.p(3.0, 6.6 + off, 0.0),
            )),
            tor,
            pose.p(0.0, 6.6, 0.0),
        ),
        (
            "cubic tangent to cylinder",
            "nurbs",
            straight(r + off, 0.7),
            cyl,
            pose.p(0.0, r, 0.7),
        ),
        (
            "circle tangent to cone",
            "circle",
            Box::new(
                Circle::new(
                    pose.p(sec + 1.5 + off / half.cos(), 0.0, 0.0),
                    pose.v(0.0, 0.0, 1.0),
                    1.5,
                )
                .unwrap(),
            ),
            cone,
            pose.p(sec, 0.0, 0.0),
        ),
    ]
}

/// The kernel's surface, a plane given the finite window a face spans.
fn bounded(s: &S) -> Box<dyn geometry_engine::primitives::surface::Surface> {
    match *s {
        S::Plane { o, n } => {
            let mut p = Plane::new(o, n, n.perpendicular()).expect("plane");
            p.bounds = Some([-500.0, 500.0, -500.0, 500.0]);
            Box::new(p)
        }
        _ => s.kernel(),
    }
}

fn write_csv(rows: &[String]) {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).to_path_buf();
    std::fs::create_dir_all(&dir).ok();
    let mut f = std::fs::File::create(dir.join("csi_compare.csv")).expect("csv");
    writeln!(
        f,
        "family,surface,case,pose,expected,new_found,new_missed,new_extra,new_err,new_off,new_us,new_status,old_found,old_missed,old_extra,old_err,old_off,old_us,old_status,old_on_unbounded_kernel_plane,old_at_tolerance_linear"
    )
    .unwrap();
    for r in rows {
        writeln!(f, "{r}").unwrap();
    }
}

fn row(
    family: &str,
    surface: &str,
    case: &str,
    pose: usize,
    expected: &str,
    n: &Score,
    o: &Score,
) -> String {
    let clean = |s: &str| s.replace([',', '\n'], ";");
    format!(
        "{family},{surface},{},{pose},{expected},{},{},{},{:e},{:e},{:.1},{},{},{},{},{:e},{:e},{:.1},{}",
        clean(case),
        n.found,
        n.missed,
        n.extra,
        n.err,
        n.off,
        n.us,
        clean(&n.status),
        o.found,
        o.missed,
        o.extra,
        o.err,
        o.off,
        o.us,
        clean(&o.status)
    )
}

#[derive(Default)]
struct Tally {
    cases: usize,
    new_right: usize,
    old_right: usize,
    new_us: Vec<f64>,
    old_us: Vec<f64>,
    new_err: f64,
    old_err: f64,
}

#[test]
fn the_new_meet_against_the_old_on_quality_and_speed() {
    let mut rows = Vec::new();
    let mut fam: BTreeMap<(String, String), Tally> = BTreeMap::new();
    let mut new_wrong = Vec::new();
    let mut cases = general_cases();
    cases.extend(touch_cases());
    for c in &cases {
        let range = {
            let r = c.curve.parameter_range();
            (r.start, r.end)
        };
        let dist = |p: Point3| c.s.sd(p);
        let (ng, nus) = new_csi(c.curve.as_ref(), range, c.s.kernel().as_ref());
        let (og, ous) = old_csi(c.curve.as_ref(), range, bounded(&c.s), Tolerance::default());
        // The same call at the tolerance the new side works to (recorded,
        // not scored): a miss at the default that is right here depends on
        // the tolerance passed, not on the method.
        let at_linear = {
            let (g, _) = old_csi(
                c.curve.as_ref(),
                range,
                bounded(&c.s),
                Tolerance::from_distance(L),
            );
            let sc = score(&g, &c.want, c.want_in, &dist, 0.0);
            if sc.right() { "right" } else { "wrong" }.to_string()
        };
        // The same call on the plane as the kernel's faces carry it,
        // unbounded (recorded, not scored).
        let as_kernel = match c.s {
            S::Plane { .. } => {
                let (g, _) = old_csi(c.curve.as_ref(), range, c.s.kernel(), Tolerance::default());
                let sc = score(&g, &c.want, c.want_in, &dist, 0.0);
                if sc.right() { "right" } else { "wrong" }.to_string()
            }
            _ => "-".to_string(),
        };
        let n = score(&ng, &c.want, c.want_in, &dist, nus);
        let o = score(&og, &c.want, c.want_in, &dist, ous);
        if !n.right() {
            new_wrong.push(format!(
                "{} x {} (pose {}): {n:?} / {ng:?}",
                c.name, c.surface_kind, c.pose
            ));
        }
        let expected = if c.want_in {
            "in surface".to_string()
        } else {
            c.want.len().to_string()
        };
        rows.push(format!(
            "{},{as_kernel},{at_linear}",
            row(
                &c.curve_kind,
                &c.surface_kind,
                &c.name,
                c.pose,
                &expected,
                &n,
                &o
            )
        ));
        let t = fam
            .entry((c.curve_kind.clone(), c.surface_kind.clone()))
            .or_default();
        t.cases += 1;
        t.new_right += usize::from(n.right());
        t.old_right += usize::from(o.right());
        t.new_us.push(n.us);
        t.old_us.push(o.us);
        t.new_err = t.new_err.max(n.err);
        t.old_err = t.old_err.max(o.err);
    }

    // Curve x curve.
    for (pi, pose) in poses().iter().enumerate() {
        for (name, a, b, want) in cc_cases(pose) {
            let ra = (a.parameter_range().start, a.parameter_range().end);
            let rb = (b.parameter_range().start, b.parameter_range().end);
            let mut times = Vec::new();
            let mut ng = Got::Points(Vec::new());
            for _ in 0..RUNS {
                let t0 = Instant::now();
                let r = curve_curve(a.as_ref(), ra, b.as_ref(), rb);
                times.push(t0.elapsed().as_secs_f64() * 1e6);
                ng = match r {
                    Ok(m) if m.overlaps.is_empty() => {
                        Got::Points(m.hits.iter().map(|h| h.point).collect())
                    }
                    Ok(_) => Got::InSurface,
                    Err(e) => Got::Refused(e.to_string()),
                };
            }
            let nus = median(times);
            let mut model = BRepModel::new();
            let ca = model.curves.add(a.clone_box());
            let cb = model.curves.add(b.clone_box());
            let ends = |c: &dyn Curve, r: (f64, f64)| (at(c, r.0), at(c, r.1));
            let ((a0, a1), (b0, b1)) = (ends(a.as_ref(), ra), ends(b.as_ref(), rb));
            let va = (
                model.vertices.add(a0.x, a0.y, a0.z),
                model.vertices.add(a1.x, a1.y, a1.z),
            );
            let vb = (
                model.vertices.add(b0.x, b0.y, b0.z),
                model.vertices.add(b1.x, b1.y, b1.z),
            );
            let ea = model.edges.add(Edge::new(
                0,
                va.0,
                va.1,
                ca,
                EdgeOrientation::Forward,
                ParameterRange::new(ra.0, ra.1),
            ));
            let eb = model.edges.add(Edge::new(
                0,
                vb.0,
                vb.1,
                cb,
                EdgeOrientation::Forward,
                ParameterRange::new(rb.0, rb.1),
            ));
            let mut times = Vec::new();
            let mut og = Got::Points(Vec::new());
            for _ in 0..RUNS {
                let t0 = Instant::now();
                let r = intersect_curves(&model, ea, eb, Tolerance::default())
                    .map_err(|e| e.to_string());
                times.push(t0.elapsed().as_secs_f64() * 1e6);
                og = old_result(r);
            }
            let ous = median(times);
            let at_linear = old_result(
                intersect_curves(&model, ea, eb, Tolerance::from_distance(L))
                    .map_err(|e| e.to_string()),
            );
            let dist = |p: Point3| {
                let d = |c: &dyn Curve, r: (f64, f64)| {
                    (0..=2000)
                        .map(|k| at(c, r.0 + (r.1 - r.0) * k as f64 / 2000.0).distance(&p))
                        .fold(f64::INFINITY, f64::min)
                };
                d(a.as_ref(), ra).max(d(b.as_ref(), rb))
            };
            let overlap = name.contains("overlap");
            let n = score(&ng, &want, overlap, &dist, nus);
            let o = score(&og, &want, overlap, &dist, ous);
            if !n.right() {
                new_wrong.push(format!("cc {name} (pose {pi}): {n:?} / {ng:?}"));
            }
            let expected = if overlap {
                "overlap".to_string()
            } else {
                want.len().to_string()
            };
            rows.push(format!(
                "{},-,{}",
                row("cc", name, name, pi, &expected, &n, &o),
                if score(&at_linear, &want, overlap, &dist, 0.0).right() {
                    "right"
                } else {
                    "wrong"
                }
            ));
            let t = fam.entry(("cc".into(), name.into())).or_default();
            t.cases += 1;
            t.new_right += usize::from(n.right());
            t.old_right += usize::from(o.right());
            t.new_us.push(n.us);
            t.old_us.push(o.us);
            t.new_err = t.new_err.max(n.err);
            t.old_err = t.old_err.max(o.err);
        }
    }
    write_csv(&rows);

    println!(
        "{:<10} {:<28} {:>5} {:>9} {:>9} {:>10} {:>10} {:>9} {:>9}  winner",
        "curve",
        "surface",
        "cases",
        "new right",
        "old right",
        "new us",
        "old us",
        "new err",
        "old err"
    );
    let (mut nr, mut or, mut total) = (0, 0, 0);
    for ((k, s), t) in &fam {
        let (nu, ou) = (median(t.new_us.clone()), median(t.old_us.clone()));
        let winner = if t.new_right > t.old_right {
            "new (quality)"
        } else if t.old_right > t.new_right {
            "old (quality)"
        } else if nu <= ou {
            "new (speed)"
        } else {
            "old (speed)"
        };
        println!(
            "{k:<10} {s:<28} {:>5} {:>9} {:>9} {nu:>10.1} {ou:>10.1} {:>9.1e} {:>9.1e}  {winner}",
            t.cases, t.new_right, t.old_right, t.new_err, t.old_err
        );
        nr += t.new_right;
        or += t.old_right;
        total += t.cases;
    }
    println!("total: new right {nr} of {total}, old right {or} of {total}");
    assert!(
        new_wrong.is_empty(),
        "the new side is wrong on {}:\n{}",
        new_wrong.len(),
        new_wrong.join("\n")
    );
}

/// Curve × curve cases with their exact meeting points.
fn cc_cases(pose: &Pose) -> Vec<(&'static str, Box<dyn Curve>, Box<dyn Curve>, Vec<Point3>)> {
    let x = pose.p(0.7, -0.4, 1.1);
    let n = pose.v(0.0, 0.0, 1.0);
    let c = || Box::new(Circle::new(pose.p(0.0, 0.0, 0.0), n, 2.0).unwrap()) as Box<dyn Curve>;
    let s175 = 1.75f64.sqrt();
    vec![
        (
            "line x line crossing",
            Box::new(Line::new(
                x - pose.v(3.0, 1.0, 0.5),
                x + pose.v(4.0, 4.0 / 3.0, 2.0 / 3.0),
            )),
            Box::new(Line::new(
                x - pose.v(-1.0, 2.0, 1.0),
                x + pose.v(-2.0, 4.0, 2.0),
            )),
            vec![x],
        ),
        (
            "line x circle crossing",
            Box::new(Line::new(pose.p(-3.0, 1.0, 0.0), pose.p(3.0, 1.0, 0.0))),
            c(),
            vec![
                pose.p(-(3.0f64).sqrt(), 1.0, 0.0),
                pose.p(3.0f64.sqrt(), 1.0, 0.0),
            ],
        ),
        (
            "line x circle tangent",
            Box::new(Line::new(pose.p(-3.0, 2.0, 0.0), pose.p(3.0, 2.0, 0.0))),
            c(),
            vec![pose.p(0.0, 2.0, 0.0)],
        ),
        (
            "line x circle through its plane",
            Box::new(Line::new(
                pose.p(1.2, 1.6, 0.0) - pose.v(0.3, 0.1, 2.0),
                pose.p(1.2, 1.6, 0.0) + pose.v(0.3, 0.1, 2.0),
            )),
            c(),
            vec![pose.p(1.2, 1.6, 0.0)],
        ),
        (
            "circle x circle crossing",
            c(),
            Box::new(Circle::new(pose.p(3.0, 0.0, 0.0), n, 2.0).unwrap()),
            vec![pose.p(1.5, s175, 0.0), pose.p(1.5, -s175, 0.0)],
        ),
        (
            "circle x circle touching",
            c(),
            Box::new(Circle::new(pose.p(0.0, 3.5, 0.0), n, 1.5).unwrap()),
            vec![pose.p(0.0, 2.0, 0.0)],
        ),
        (
            "arc x arc crossing",
            Box::new(
                Arc::with_x_axis(
                    pose.p(0.0, 0.0, 0.0),
                    n,
                    pose.v(1.0, 0.0, 0.0),
                    2.0,
                    -1.0,
                    2.0,
                )
                .unwrap(),
            ),
            Box::new(
                Arc::with_x_axis(
                    pose.p(3.0, 0.0, 0.0),
                    n,
                    pose.v(1.0, 0.0, 0.0),
                    2.0,
                    1.5,
                    2.0,
                )
                .unwrap(),
            ),
            vec![pose.p(1.5, s175, 0.0)],
        ),
        {
            // A planar cubic against a line in its plane: the sampled route.
            // Its crossings from this file's own sign changes of the side of
            // the line, bisected.
            let cubic = nurbs(
                pose,
                3,
                &[
                    [-6.0, -2.0, 0.0],
                    [-3.0, 4.0, 0.0],
                    [0.0, -4.0, 0.0],
                    [3.0, 4.0, 0.0],
                    [6.0, -2.0, 0.0],
                ],
                &[1.0; 5],
                &[0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0],
            );
            let (la, lb) = (pose.p(-7.0, 0.3, 0.0), pose.p(7.0, 0.1, 0.0));
            let side = |q: Point3| (lb - la).cross(&(q - la)).dot(&n);
            let k = 4000;
            let mut want = Vec::new();
            for i in 0..k {
                let (a, b) = (i as f64 / k as f64, (i + 1) as f64 / k as f64);
                let (fa, fb) = (side(at(&cubic, a)), side(at(&cubic, b)));
                if (fa < 0.0) != (fb < 0.0) {
                    let (mut lo, mut hi) = (a, b);
                    for _ in 0..80 {
                        let m = 0.5 * (lo + hi);
                        if (side(at(&cubic, m)) < 0.0) == (fa < 0.0) {
                            lo = m;
                        } else {
                            hi = m;
                        }
                    }
                    want.push(at(&cubic, 0.5 * (lo + hi)));
                }
            }
            (
                "cubic x line in its plane",
                Box::new(cubic) as Box<dyn Curve>,
                Box::new(Line::new(la, lb)) as Box<dyn Curve>,
                want,
            )
        },
        {
            let d = pose.v(1.0, 0.5, -0.25);
            (
                "collinear lines (overlap)",
                Box::new(Line::new(x, x + d * 4.0)) as Box<dyn Curve>,
                Box::new(Line::new(x + d * 3.0, x + d * 6.0)) as Box<dyn Curve>,
                Vec::new(),
            )
        },
    ]
}

// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! An outline carried along a path (`operations::path_sweep`): its walls
//! against the path itself, and its volume and area against sums done here.

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::path_sweep::{path_sweep, PathSpline, PathSweep, Swept};
use geometry_engine::operations::recorder::{OperationRecorder, RecordedOperation, RecorderError};
use geometry_engine::operations::scaled_loft::Outline;
use geometry_engine::operations::CommonOptions;
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::{GeneralNurbsSurface, Surface};
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};

const ONCE: [f64; 8] = [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];

/// A cubic that starts straight up and bends two ways.
const BENT: [[f64; 3]; 4] = [
    [1.0, 2.0, 0.0],
    [1.0, 2.0, 6.0],
    [4.0, 1.0, 11.0],
    [9.0, 5.0, 14.0],
];

const SQUARE: [[f64; 2]; 4] = [[-1.0, -0.8], [1.0, -0.8], [1.0, 0.8], [-1.0, 0.8]];

fn cubic(control_points: &[[f64; 3]]) -> PathSpline {
    PathSpline {
        degree: 3,
        control_points: control_points.to_vec(),
        weights: None,
        knots: ONCE.to_vec(),
    }
}

/// An outline round the start of [`BENT`], on the ground.
fn round_its_start(outer: Vec<ProfileEdge>, holes: Vec<Vec<ProfileEdge>>) -> Outline {
    Outline {
        origin: BENT[0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        outer,
        holes,
    }
}

fn circle(center: [f64; 2], radius: f64) -> Vec<ProfileEdge> {
    vec![ProfileEdge::Circle { center, radius }]
}

fn polygon(c: &[[f64; 2]]) -> Vec<ProfileEdge> {
    (0..c.len())
        .map(|k| ProfileEdge::Line {
            start: c[k],
            end: c[(k + 1) % c.len()],
        })
        .collect()
}

/// [`BENT`]'s point and its first two rates at `t`, by Bernstein's weights.
fn bent(t: f64) -> [Vector3; 3] {
    let p = BENT.map(Vector3::from);
    let s = 1.0 - t;
    let at =
        p[0] * s.powi(3) + p[1] * (3.0 * s * s * t) + p[2] * (3.0 * s * t * t) + p[3] * t.powi(3);
    let d = [p[1] - p[0], p[2] - p[1], p[3] - p[2]];
    let d1 = (d[0] * (s * s) + d[1] * (2.0 * s * t) + d[2] * (t * t)) * 3.0;
    let d2 = ((d[1] - d[0]) * s + (d[2] - d[1]) * t) * 6.0;
    [at, d1, d2]
}

/// How far `q` is from the path, by Newton's rule from the nearest of many.
fn from_the_path(q: Point3) -> f64 {
    let off = |t: f64| (bent(t)[0] - q).magnitude_squared();
    let mut t = (0..=200)
        .map(|k| k as f64 / 200.0)
        .min_by(|a, b| off(*a).total_cmp(&off(*b)))
        .unwrap();
    for _ in 0..30 {
        let [p, d1, d2] = bent(t);
        t -= (p - q).dot(&d1) / (d1.magnitude_squared() + (p - q).dot(&d2));
        t = t.clamp(0.0, 1.0);
    }
    off(t).sqrt()
}

/// `∫ f` over the path by Simpson's rule.
fn along_it(f: impl Fn(f64) -> f64) -> f64 {
    const N: usize = 2000;
    let w = |k: usize| {
        if k == 0 || k == N {
            1.0
        } else {
            2.0 + 2.0 * (k % 2) as f64
        }
    };
    (0..=N).map(|k| w(k) * f(k as f64 / N as f64)).sum::<f64>() / (3.0 * N as f64)
}

fn length() -> f64 {
    along_it(|t| bent(t)[1].magnitude())
}

fn made(sweep: &PathSweep) -> (BRepModel, Swept) {
    let mut m = BRepModel::new();
    let s = path_sweep(&mut m, sweep, &CommonOptions::default()).unwrap();
    assert!(m.certify_solid(s.solid).is_sound());
    (m, s)
}

fn holds(what: &str, m: &BRepModel, s: SolidId, volume: f64, area: Option<f64>) {
    let got = integrate_solid_exact_boundary(s, m, 1.0)
        .unwrap()
        .properties;
    assert!(
        (got.volume - volume).abs() < 1e-7 * volume,
        "{what}: {} for {volume}",
        got.volume
    );
    if let Some(area) = area {
        let a = got.surface_area;
        assert!(
            (a - area).abs() < 1e-7 * area,
            "{what}: area {a} for {area}"
        );
    }
}

fn walls(m: &BRepModel, s: SolidId) -> Vec<GeneralNurbsSurface> {
    let shell = m.shells.get(m.solids.get(s).unwrap().outer_shell).unwrap();
    let on = |f: &u32| m.surfaces.get(m.faces.get(*f).unwrap().surface_id).unwrap();
    let wall = |f: &u32| {
        on(f)
            .as_any()
            .downcast_ref::<GeneralNurbsSurface>()
            .cloned()
    };
    shell.faces.iter().filter_map(wall).collect()
}

/// A round bar: every point of its wall a radius from the path, to what the
/// sweep says of itself, and its volume and area what Pappus gives a circle
/// about the path.
#[test]
fn a_round_bar_is_a_radius_from_its_path() {
    let (m, s) = made(&PathSweep {
        outline: round_its_start(circle([0.0; 2], 1.7), Vec::new()),
        path: cubic(&BENT),
        twist: 0.0,
    });
    assert!(s.off <= 1e-8, "{:e}", s.off);
    let walls = walls(&m, s.solid);
    assert_eq!(walls.len(), 2);
    let mut worst: f64 = 0.0;
    for w in &walls {
        let ((u0, u1), (v0, v1)) = w.parameter_bounds();
        for i in 0..=23 {
            for j in 0..=211 {
                let (u, v) = (i as f64 / 23.0, j as f64 / 211.0);
                let p = w.point_at(u0 + (u1 - u0) * u, v0 + (v1 - v0) * v).unwrap();
                worst = worst.max((from_the_path(p) - 1.7).abs());
            }
        }
    }
    assert!(worst <= 1.1 * s.off + 1e-11, "{worst:e} of {:e}", s.off);
    let (l, r) = (length(), 1.7);
    holds(
        "bar",
        &m,
        s.solid,
        PI * r * r * l,
        Some(2.0 * PI * r * (l + r)),
    );
}

/// A tube, its bore given the other way round.
#[test]
fn a_tube_has_its_bore() {
    let backward = vec![ProfileEdge::Arc {
        center: [0.0; 2],
        radius: 1.2,
        start_angle: 2.0,
        end_angle: 2.0,
        ccw: false,
    }];
    let (m, s) = made(&PathSweep {
        outline: round_its_start(circle([0.0; 2], 2.0), vec![backward]),
        path: cubic(&BENT),
        twist: 0.0,
    });
    let l = length();
    let flat = PI * (4.0 - 1.44);
    holds(
        "tube",
        &m,
        s.solid,
        flat * l,
        Some(2.0 * flat + 2.0 * PI * 3.2 * l),
    );
}

/// A square bar whose bore is off the path: its volume is less or more by how
/// the path bends toward the bore.
#[test]
fn a_bore_off_the_path_is_carried_with_it() {
    // The frame that does not turn, by many small turns of its own.
    let bore = [0.5, -0.3];
    let (mut n, mut bend) = (Vector3::X, 0.0);
    const N: usize = 40_000;
    let unit = |t: f64| bent(t)[1].normalize().unwrap();
    for k in 0..N {
        let (a, b) = (unit(k as f64 / N as f64), unit((k + 1) as f64 / N as f64));
        let mid = |n: Vector3| n * bore[0] + a.cross(&n) * bore[1];
        let from = mid(n);
        n = (n - b * n.dot(&b)).normalize().unwrap();
        bend += 0.5 * (from + n * bore[0] + b.cross(&n) * bore[1]).dot(&(b - a));
    }
    let (m, s) = made(&PathSweep {
        outline: round_its_start(polygon(&SQUARE), vec![circle(bore, 0.3)]),
        path: cubic(&BENT),
        twist: 0.0,
    });
    let hole = PI * 0.09;
    holds(
        "off it",
        &m,
        s.solid,
        3.2 * length() - hole * (length() - bend),
        None,
    );
}

/// A bar of straight sides twisted on its way, along a path of two spans: its
/// far end is turned by the twist and no more.
#[test]
fn a_square_bar_is_twisted() {
    let mut path = cubic(&BENT);
    path.control_points.push([15.0, 9.0, 13.0]);
    path.knots = vec![0.0, 0.0, 0.0, 0.0, 0.6, 1.0, 1.0, 1.0, 1.0];
    let bar = |twist: f64| PathSweep {
        outline: round_its_start(polygon(&SQUARE), Vec::new()),
        path: path.clone(),
        twist,
    };
    let corner = |m: &BRepModel, s: SolidId| -> (Point3, Point3) {
        // Of the first wall: its first edge's far copy.
        let w = &walls(m, s)[0].nurbs;
        let last = w.control_points[0].len() - 1;
        (w.control_points[0][last], w.control_points[1][last])
    };
    let end = Vector3::from([15.0, 9.0, 13.0]);
    let (m, still) = made(&bar(0.0));
    let (a, _) = corner(&m, still.solid);
    let straight = integrate_solid_exact_boundary(still.solid, &m, 1.0)
        .unwrap()
        .properties
        .volume;
    let (m, turned) = made(&bar(1.1));
    let (b, _) = corner(&m, turned.solid);
    let way = (end - Vector3::from(BENT[3])).normalize().unwrap();
    let (a, b) = (a - end, b - end);
    let by = a.cross(&b).dot(&way).atan2(a.dot(&b));
    assert!((by - 1.1).abs() < 1e-9, "turned by {by}");
    // About its middle the twist moves nothing in or out.
    holds("twisted", &m, turned.solid, straight, None);
}

/// Refused in words, and nothing left behind.
#[test]
fn refusals_say_what_is_wrong() {
    let good = PathSweep {
        outline: round_its_start(circle([0.0; 2], 1.7), Vec::new()),
        path: cubic(&BENT),
        twist: 0.0,
    };
    let with = |change: &dyn Fn(&mut PathSweep)| {
        let mut s = good.clone();
        change(&mut s);
        s
    };
    let cases = [
        (
            with(&|s| s.outline.origin = [0.0; 3]),
            "at the start of the path",
        ),
        (
            with(&|s| s.outline.y_axis = [0.0, 0.0, 1.0]),
            "square to it",
        ),
        (
            with(&|s| s.outline.outer = circle([0.0; 2], 30.0)),
            "bends with a radius of",
        ),
        (with(&|s| s.twist = f64::NAN), "a finite twist"),
        (
            with(&|s| s.path.control_points[3] = BENT[0]),
            "ends where it starts",
        ),
        (
            with(&|s| drop(s.path.knots.pop())),
            "a path that is a spline",
        ),
    ];
    for (sweep, says) in cases {
        let mut m = BRepModel::new();
        let told = path_sweep(&mut m, &sweep, &CommonOptions::default())
            .unwrap_err()
            .to_string();
        assert!(told.contains(says), "{says}: {told}");
        assert_eq!((m.solids.len(), m.faces.len()), (0, 0), "{says}");
    }
}

#[derive(Debug, Default)]
struct Tape(Mutex<Vec<RecordedOperation>>);

impl OperationRecorder for Tape {
    fn record(&self, operation: RecordedOperation) -> Result<(), RecorderError> {
        self.0.lock().unwrap().push(operation);
        Ok(())
    }
}

/// One record: the sweep, and how far off its walls are.
#[test]
fn the_record_is_the_sweep() {
    let tape = Arc::new(Tape::default());
    let mut m = BRepModel::new();
    m.attach_recorder(Some(tape.clone()));
    let sweep = PathSweep {
        outline: round_its_start(polygon(&SQUARE), Vec::new()),
        path: cubic(&BENT),
        twist: 0.4,
    };
    let s = path_sweep(&mut m, &sweep, &CommonOptions::default()).unwrap();
    let ops = tape.0.lock().unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].kind, "path_sweep");
    assert_eq!(
        ops[0].parameters["walls_off_by_mm"],
        serde_json::json!(s.off)
    );
    let read: PathSweep = serde_json::from_value(ops[0].parameters.clone()).unwrap();
    assert_eq!(read, sweep);
}

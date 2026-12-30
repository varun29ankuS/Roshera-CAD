// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A swept thread drawn from the side: its flanks' outlines are where a cut at
//! their height reaches farthest out, and its helices are drawn turn by turn.

use geometry_engine::drawing::project_solid_edges_visibility;
use geometry_engine::drawing::types::{PolylineRole, ProjectionType};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::thread::{helical_sweep, ThreadSpec};
use geometry_engine::primitives::topology_builder::BRepModel;
use std::f64::consts::TAU;

const RISE: f64 = 1.25 / TAU;
const TURNS: f64 = 3.0;
/// The two flanks, as height at the axis and height for each unit out.
const FLANKS: [(f64, f64); 2] = [(-1.8, 0.5625), (2.85, -0.5625)];

fn drawn() -> (BRepModel, u32) {
    let mut m = BRepModel::new();
    let spec = ThreadSpec {
        origin: Point3::ZERO,
        axis: Vector3::Z,
        out: Vector3::X,
        profile: vec![[3.2, 0.0], [4.0, 0.45], [4.0, 0.6], [3.2, 1.05]],
        rise: RISE,
        from: 0.0,
        to: TURNS * TAU,
    };
    let s = helical_sweep(&mut m, &spec).expect("swept");
    (m, s)
}

/// The farthest and nearest reaches, left to right, of a cut across a flank at
/// the height `z`: the stationary values of `ρ·cos θ` along it.
fn reaches(z: f64) -> Vec<f64> {
    let mut out = Vec::new();
    for (base, slope) in FLANKS {
        let rho = |a: f64| (z - base - RISE * a) / slope;
        let x = |a: f64| rho(a) * a.cos();
        let rate = |a: f64| -RISE / slope * a.cos() - rho(a) * a.sin();
        let n = 6000;
        let at = |i: usize| TURNS * TAU * i as f64 / n as f64;
        for i in 0..n {
            let (mut a, mut b) = (at(i), at(i + 1));
            if rate(a) * rate(b) > 0.0 {
                continue;
            }
            for _ in 0..60 {
                let mid = 0.5 * (a + b);
                if rate(a) * rate(mid) <= 0.0 {
                    b = mid;
                } else {
                    a = mid;
                }
            }
            if (3.2 - 1e-6..=4.0 + 1e-6).contains(&rho(a)) {
                out.push(x(a));
            }
        }
    }
    out
}

#[test]
fn a_threads_outline_is_where_it_reaches_farthest() {
    let (m, s) = drawn();
    let view = project_solid_edges_visibility(&m, s, ProjectionType::Front, 32).expect("view");
    let mut lines = 0;
    let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
    for (line, source) in (view.visible.iter().zip(&view.visible_sources))
        .chain(view.hidden.iter().zip(&view.hidden_sources))
    {
        if source.role != PolylineRole::Silhouette {
            continue;
        }
        // The crest's and the root's own outlines, up the two sides.
        let upright = |r: f64| line.points.iter().all(|p| (p[0].abs() - r).abs() < 1e-9);
        if upright(3.2) || upright(4.0) {
            continue;
        }
        lines += 1;
        for p in &line.points {
            low = low.min(p[0].abs());
            high = high.max(p[0].abs());
            let off = reaches(p[1])
                .iter()
                .map(|x| (x - p[0]).abs())
                .fold(f64::INFINITY, f64::min);
            assert!(off < 1e-6, "{p:?} is {off} from every reach");
        }
    }
    // Two flanks, two sides, three turns; each may be split where it is hidden.
    assert!(lines >= 12, "{lines} outlines");
    // From the root's edge to the crest's: `x = ρ·cos θ` is stationary on the
    // flank where `tan θ = rise / (slope·ρ)`.
    let edge = |r: f64| r / (RISE / (FLANKS[0].1 * r)).hypot(1.0);
    assert!((low - edge(3.2)).abs() < 1e-6, "{low} for {}", edge(3.2));
    assert!((high - edge(4.0)).abs() < 1e-6, "{high} for {}", edge(4.0));
}

#[test]
fn a_threads_helices_are_drawn_turn_by_turn() {
    let (m, s) = drawn();
    let view = project_solid_edges_visibility(&m, s, ProjectionType::Front, 32).expect("view");
    let starts = [(3.2, 0.0), (4.0, 0.45), (4.0, 0.6), (3.2, 1.05)];
    let mut points = 0;
    for line in view.visible.iter().chain(&view.hidden) {
        // A straight edge of an end.
        if line.points.len() == 2 {
            continue;
        }
        for w in line.points.windows(2) {
            let reach = ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt();
            assert!(reach < 1.0, "a chord {reach} long: {w:?}");
        }
        for p in &line.points {
            let on = starts.iter().any(|(r, z)| {
                let a = (p[1] - z) / RISE;
                (r * a.cos() - p[0]).abs() < 1e-6
            });
            points += usize::from(on);
        }
    }
    assert!(points > 4 * 3 * 30, "{points} points on the helices");
}

/// The visibility is the brute force's: what the search for the faces in front
/// of a point leaves out is in front of none.
#[test]
fn a_thread_hides_its_own_far_side() {
    let (m, s) = drawn();
    let view = project_solid_edges_visibility(&m, s, ProjectionType::Front, 32).expect("view");
    assert!(!view.hidden.is_empty() && !view.visible.is_empty());
    // The near half of the crest is seen, the far half is behind the ridge or
    // seen through the bore it leaves: the crest's own points say which.
    let near = |line: &geometry_engine::drawing::types::Polyline2d, front: bool| {
        line.points
            .iter()
            .filter(|p| {
                let a = (p[1] - 0.45) / RISE;
                (4.0 * a.cos() - p[0]).abs() < 1e-6 && (a.sin() < -0.1) == front
            })
            .count()
    };
    let seen: usize = view.visible.iter().map(|l| near(l, true)).sum();
    let unseen: usize = view.hidden.iter().map(|l| near(l, true)).sum();
    assert!(seen > 30 && unseen == 0, "{seen} seen, {unseen} hidden");
}

/// A cut through the axis shows the profile once each half turn, a cut across
/// it the part of a turn each height is in the ridge for: both in closed form.
#[test]
fn a_cut_thread_shows_its_profile() {
    use geometry_engine::math::Tolerance;
    use geometry_engine::operations::section::section_solid_by_plane;
    let (m, s) = drawn();
    let area = |o: Point3, n: Vector3| {
        let caps = section_solid_by_plane(&m, s, o, n, Tolerance::default()).expect("cut");
        let of: f64 = caps
            .iter()
            .flat_map(|c| c.indices.iter().map(move |t| (c, t)))
            .map(|(c, t)| {
                let [a, b, d] = t.map(|i| c.vertices[i as usize]);
                0.5 * (b - a).cross(&(d - a)).magnitude()
            })
            .sum();
        (caps.len(), of)
    };
    // The profile: 0.8 deep, 1.05 wide at the root and 0.15 at the crest.
    let profile = 0.8 * 0.5 * (1.05 + 0.15);
    let (caps, is) = area(Point3::ZERO, Vector3::X);
    assert_eq!(caps, 6);
    assert!((is - 6.0 * profile).abs() < 1e-6, "{is}");
    // A whole turn above and below: at `ρ` from the axis the cut is in the
    // ridge for `w(ρ) / rise` radians.
    let f = |r: f64| r * (1.05 - 0.9 * (r - 3.2) / 0.8) / RISE;
    let across = 0.8 / 6.0 * (f(3.2) + 4.0 * f(3.6) + f(4.0));
    let (caps, is) = area(Point3::new(0.0, 0.0, 2.0), Vector3::Z);
    assert_eq!(caps, 1);
    assert!((is - across).abs() < 2e-4 * across, "{is} for {across}");
}

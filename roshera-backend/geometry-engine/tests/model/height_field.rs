// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Blocks under a spline of heights (`operations::height_field`): their
//! volume and area against integrals of the heights done here.

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::height_field::{height_field_solid, HeightField};
use geometry_engine::operations::recorder::{OperationRecorder, RecordedOperation, RecorderError};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::SurfaceType;
use geometry_engine::primitives::topology_builder::BRepModel;
use std::sync::{Arc, Mutex};

const CUBIC: [f64; 8] = [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];

/// 20 × 12 on the ground, `heights` over it.
fn field(knots_u: &[f64], knots_v: &[f64], heights: Vec<Vec<f64>>) -> HeightField {
    HeightField {
        origin: Point3::ORIGIN,
        x_axis: Vector3::X,
        y_axis: Vector3::Y,
        size: [20.0, 12.0],
        knots_u: knots_u.to_vec(),
        knots_v: knots_v.to_vec(),
        heights,
    }
}

/// Heights curving both ways, over knots along x at `inner`.
fn curved(inner: &[f64]) -> HeightField {
    let mut knots = vec![0.0; 4];
    knots.extend(inner);
    knots.extend([1.0; 4]);
    let heights = (0..4 + inner.len())
        .map(|i| {
            (0..4)
                .map(|j| 6.0 + 1.5 * ((i * 3 + j * j) as f64).sin())
                .collect()
        })
        .collect();
    field(&knots, &CUBIC, heights)
}

/// The basis functions of `knots` at `t`, by Cox and de Boor's rule.
fn basis(knots: &[f64], degree: usize, t: f64) -> Vec<f64> {
    let last = knots[knots.len() - 1];
    let mut b: Vec<f64> = (knots.windows(2))
        .map(|w| f64::from(w[0] < w[1] && w[0] <= t && (t < w[1] || (t == last && w[1] == last))))
        .collect();
    for p in 1..=degree {
        b = (0..b.len() - 1)
            .map(|i| {
                let part = |x: f64, a: f64, c: f64| if c > a { x / (c - a) } else { 0.0 };
                b[i] * part(t - knots[i], knots[i], knots[i + p])
                    + b[i + 1] * part(knots[i + p + 1] - t, knots[i + 1], knots[i + p + 1])
            })
            .collect();
    }
    b
}

/// How high `f` stands at `(s, t)`, `0..=1` each.
fn height(f: &HeightField, s: f64, t: f64) -> f64 {
    let degree = |k: &[f64], n: usize| k.len() - n - 1;
    let a = basis(&f.knots_u, degree(&f.knots_u, f.heights.len()), s);
    let b = basis(&f.knots_v, degree(&f.knots_v, f.heights[0].len()), t);
    (a.iter().zip(&f.heights))
        .map(|(a, row)| a * b.iter().zip(row).map(|(b, h)| b * h).sum::<f64>())
        .sum()
}

/// `∫ g` over `0..=1` by the midpoints of `n` steps, its first error taken
/// out.
fn mean(n: usize, g: &dyn Fn(f64) -> f64) -> f64 {
    let of = |n: usize| (0..n).map(|k| g((k as f64 + 0.5) / n as f64)).sum::<f64>() / n as f64;
    (4.0 * of(2 * n) - of(n)) / 3.0
}

/// The volume under `f`, and the whole block's area.
fn measured(f: &HeightField) -> (f64, f64) {
    let [x, y] = f.size;
    let volume = x * y * mean(64, &|s| mean(64, &|t| height(f, s, t)));
    let sides = x * mean(256, &|s| height(f, s, 0.0) + height(f, s, 1.0))
        + y * mean(256, &|t| height(f, 0.0, t) + height(f, 1.0, t));
    const D: f64 = 1e-5;
    let top = mean(64, &|s| {
        mean(64, &|t| {
            let a = (height(f, s + D, t) - height(f, s - D, t)) / (2.0 * D * x);
            let b = (height(f, s, t + D) - height(f, s, t - D)) / (2.0 * D * y);
            (1.0 + a * a + b * b).sqrt()
        })
    });
    (volume, sides + x * y * (1.0 + top))
}

/// Builds `f` and holds its volume and area to the integrals.
fn holds(f: &HeightField) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let s = height_field_solid(&mut m, f, &Default::default()).unwrap();
    let (volume, area) = measured(f);
    let got = m.calculate_solid_volume(s).unwrap();
    assert!((got - volume).abs() < 1e-6 * volume, "{got} for {volume}");
    let got = m.calculate_solid_surface_area(s).unwrap();
    assert!((got - area).abs() < 1e-6 * area, "area {got} for {area}");
    assert!(m.certify_solid(s).is_sound());
    (m, s)
}

fn kinds(m: &BRepModel, s: SolidId) -> Vec<SurfaceType> {
    let shell = m.shells.get(m.solids.get(s).unwrap().outer_shell).unwrap();
    (shell.faces.iter())
        .map(|f| {
            let face = m.faces.get(*f).unwrap();
            m.surfaces.get(face.surface_id).unwrap().surface_type()
        })
        .collect()
}

#[test]
fn one_span_curving_both_ways() {
    let (m, s) = holds(&curved(&[]));
    let kinds = kinds(&m, s);
    assert_eq!(kinds.len(), 6);
    let flat = |k: &&SurfaceType| **k == SurfaceType::Plane;
    assert_eq!(kinds.iter().filter(flat).count(), 5);
}

#[test]
fn many_spans() {
    holds(&curved(&[0.25, 0.5, 0.75]));
}

#[test]
fn a_knot_held_twice() {
    holds(&curved(&[0.5, 0.5]));
}

/// A hundredth of the way beside half of it: a height counts for the knots it
/// spans, over one more than the degree.
#[test]
fn spans_of_very_different_lengths() {
    let f = curved(&[0.01, 0.5, 0.99]);
    let share = |k: &[f64], i: usize| (k[i + 4] - k[i]) / 4.0;
    let mean: f64 = (f.heights.iter().enumerate())
        .flat_map(|(i, row)| row.iter().enumerate().map(move |(j, h)| (i, j, h)))
        .map(|(i, j, h)| h * share(&f.knots_u, i) * share(&f.knots_v, j))
        .sum();
    let volume = f.size[0] * f.size[1] * mean;
    let mut m = BRepModel::new();
    let s = height_field_solid(&mut m, &f, &Default::default()).unwrap();
    let got = m.calculate_solid_volume(s).unwrap();
    assert!((got - volume).abs() < 1e-9 * volume, "{got} for {volume}");
}

/// Its knots are read over their own range, not over `0..=1`.
#[test]
fn knots_over_another_range() {
    let mut f = curved(&[0.5]);
    let as_given = measured(&f);
    for k in f.knots_u.iter_mut() {
        *k = 3.0 + 7.0 * *k;
    }
    let mut m = BRepModel::new();
    let s = height_field_solid(&mut m, &f, &Default::default()).unwrap();
    let got = m.calculate_solid_volume(s).unwrap();
    assert!((got - as_given.0).abs() < 1e-6 * as_given.0, "{got}");
}

/// It stands where its axes put it.
#[test]
fn along_its_own_axes() {
    let mut f = curved(&[]);
    let as_given = measured(&f).0;
    f.origin = Point3::new(100.0, -50.0, 7.0);
    f.x_axis = Vector3::new(0.0, 0.6, 0.8);
    f.y_axis = Vector3::new(-1.0, 0.0, 0.0);
    let mut m = BRepModel::new();
    let s = height_field_solid(&mut m, &f, &Default::default()).unwrap();
    let got = m.calculate_solid_volume(s).unwrap();
    assert!((got - as_given).abs() < 1e-6 * as_given, "{got}");
    let up = f.x_axis.cross(&f.y_axis);
    let peak = f.origin + f.x_axis * 20.0 + up * height(&curved(&[]), 1.0, 0.0);
    let at = |p: Point3| {
        (m.vertices.iter()).any(|(_, v)| (Point3::from(v.position) - p).magnitude() < 1e-9)
    };
    assert!(at(peak));
}

/// A level or a leaning field is a block of six planes with straight edges:
/// the plane is recognised, not carried as a spline.
#[test]
fn a_flat_field_is_a_plane() {
    let at = [0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0];
    for lean in [0.0, 4.5] {
        let row = |s: &f64| at.iter().map(|t| 5.0 + lean * s - 0.4 * lean * t).collect();
        let f = field(&CUBIC, &CUBIC, at.iter().map(row).collect());
        let (m, s) = holds(&f);
        assert_eq!(kinds(&m, s), vec![SurfaceType::Plane; 6]);
    }
    // One height moved by a micron is a curved top again.
    let mut heights = vec![vec![5.0; 4]; 4];
    heights[1][2] += 1e-3;
    let mut m = BRepModel::new();
    let f = field(&CUBIC, &CUBIC, heights);
    let s = height_field_solid(&mut m, &f, &Default::default()).unwrap();
    assert!(kinds(&m, s).iter().any(|k| *k != SurfaceType::Plane));
}

/// What it cannot build it refuses in words, and leaves nothing behind.
#[test]
fn refusals_say_what_is_wrong() {
    let ok = curved(&[]);
    let with = |change: &dyn Fn(&mut HeightField)| {
        let mut f = ok.clone();
        change(&mut f);
        f
    };
    let cases = [
        (with(&|f| f.heights[2][1] = -0.5), "row 2, column 1 is -0.5"),
        (with(&|f| f.heights[0][0] = 0.0), "every height above"),
        (with(&|f| f.heights[3][3] = f64::NAN), "every height above"),
        (with(&|f| f.size = [0.0, 3.0]), "both sizes above"),
        (with(&|f| f.y_axis = Vector3::new(1.0, 1.0, 0.0)), "square"),
        (with(&|f| drop(f.heights[1].pop())), "one length"),
        (with(&|f| f.knots_u.truncate(4)), "4 knots and 4 heights"),
        (with(&|f| drop(f.knots_u.pop())), "the last 3 times each"),
        (with(&|f| f.knots_v[4] = 0.5), "along y that never fall"),
        (curved(&[0.5, 0.5, 0.5]), "the knot 0.5 along x is held 3"),
        (curved(&[0.7, 0.2]), "along x that never fall"),
    ];
    for (f, says) in cases {
        let mut m = BRepModel::new();
        let e = height_field_solid(&mut m, &f, &Default::default()).unwrap_err();
        assert!(e.to_string().contains(says), "{says}: {e}");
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

/// Its record holds the whole field, once.
#[test]
fn the_record_is_the_field() {
    let tape = Arc::new(Tape::default());
    let mut m = BRepModel::new();
    m.attach_recorder(Some(tape.clone()));
    let f = curved(&[0.5]);
    height_field_solid(&mut m, &f, &Default::default()).unwrap();
    let ops = tape.0.lock().unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].kind, "height_field");
    assert_eq!(ops[0].parameters["heights"], serde_json::json!(f.heights));
    assert_eq!(ops[0].parameters["knots_u"], serde_json::json!(f.knots_u));
    assert_eq!(ops[0].parameters["size"], serde_json::json!(f.size));
}

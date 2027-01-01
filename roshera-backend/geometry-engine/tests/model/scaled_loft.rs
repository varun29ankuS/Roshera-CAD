// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! An outline joined by straight lines to its own copy of another size
//! (`operations::scaled_loft`): its walls' kinds, and its volume and area
//! against sums done here.

use geometry_engine::math::Vector3;
use geometry_engine::operations::recorder::{OperationRecorder, RecordedOperation, RecorderError};
use geometry_engine::operations::scaled_loft::{scaled_loft, Outline, ScaledLoft};
use geometry_engine::operations::CommonOptions;
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::SurfaceType;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use std::f64::consts::{PI, TAU};
use std::sync::{Arc, Mutex};

fn line(start: [f64; 2], end: [f64; 2]) -> ProfileEdge {
    ProfileEdge::Line { start, end }
}

fn circle(center: [f64; 2], radius: f64) -> ProfileEdge {
    ProfileEdge::Circle { center, radius }
}

fn on_the_ground(outer: Vec<ProfileEdge>, holes: Vec<Vec<ProfileEdge>>) -> Outline {
    Outline {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        outer,
        holes,
    }
}

/// A slot whose round ends are about (±6, 0).
fn slot() -> Vec<ProfileEdge> {
    let end = |x: f64, from: f64| ProfileEdge::Arc {
        center: [x, 0.0],
        radius: 4.0,
        start_angle: from,
        end_angle: from + PI,
        ccw: true,
    };
    vec![
        line([-6.0, -4.0], [6.0, -4.0]),
        end(6.0, -0.5 * PI),
        line([6.0, 4.0], [-6.0, 4.0]),
        end(-6.0, 0.5 * PI),
    ]
}

/// A closed cubic round the origin, hollow on one side.
fn bean() -> Vec<ProfileEdge> {
    let ring = [
        [11.0, 1.0],
        [7.0, 8.0],
        [0.0, 5.0],
        [-7.0, 8.0],
        [-12.0, 0.0],
        [-5.0, -8.0],
        [5.0, -9.0],
    ];
    let control_points: Vec<[f64; 2]> = (0..10).map(|i| ring[i % 7]).collect();
    vec![ProfileEdge::Nurbs {
        degree: 3,
        control_points,
        weights: None,
        knots: (0..14).map(f64::from).collect(),
    }]
}

/// The bean's points, `n` a span, by the cubic's own four weights.
fn bean_points(n: usize) -> Vec<[f64; 2]> {
    let ProfileEdge::Nurbs { control_points, .. } = &bean()[0] else {
        panic!("a spline")
    };
    let mut out = Vec::with_capacity(7 * n);
    for span in 0..7 {
        for k in 0..n {
            let t = k as f64 / n as f64;
            let w = [
                (1.0 - t).powi(3),
                3.0 * t.powi(3) - 6.0 * t * t + 4.0,
                -3.0 * t.powi(3) + 3.0 * t * t + 3.0 * t + 1.0,
                t.powi(3),
            ];
            out.push([0, 1].map(|c| {
                (0..4)
                    .map(|i| w[i] * control_points[span + i][c])
                    .sum::<f64>()
                    / 6.0
            }));
        }
    }
    out
}

/// The area a ring of points goes round, and the area of the walls over it to
/// its copy `s` times the size about `about`, `h` up; both by chords.
fn by_chords(p: &[[f64; 2]], about: [f64; 2], s: f64, h: f64) -> (f64, f64) {
    let (mut inside, mut walls) = (0.0, 0.0);
    for (k, a) in p.iter().enumerate() {
        let b = p[(k + 1) % p.len()];
        inside += 0.5 * (a[0] * b[1] - a[1] * b[0]);
        // A flat trapezium: its two sides, and the way between their lines.
        let long = (b[0] - a[0]).hypot(b[1] - a[1]);
        let off = ((a[0] - about[0]) * (b[1] - a[1]) - (a[1] - about[1]) * (b[0] - a[0])) / long;
        walls += 0.5 * (1.0 + s) * long * (off * (1.0 - s)).hypot(h);
    }
    (inside, walls)
}

/// What `n` and `2n` chords say of a smooth curve, their first error out.
fn settled(of: impl Fn(usize) -> (f64, f64)) -> (f64, f64) {
    let (a, b) = (of(200), of(400));
    ((4.0 * b.0 - a.0) / 3.0, (4.0 * b.1 - a.1) / 3.0)
}

fn made(loft: &ScaledLoft) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let s = scaled_loft(&mut m, loft, &CommonOptions::default()).unwrap();
    assert!(m.certify_solid(s).is_sound());
    (m, s)
}

fn kinds(m: &BRepModel, s: SolidId) -> Vec<SurfaceType> {
    let shell = m.shells.get(m.solids.get(s).unwrap().outer_shell).unwrap();
    let kind = |f: &u32| {
        let on = m.faces.get(*f).unwrap().surface_id;
        m.surfaces.get(on).unwrap().surface_type()
    };
    shell.faces.iter().map(kind).collect()
}

fn count(of: &[SurfaceType], kind: SurfaceType) -> usize {
    of.iter().filter(|k| **k == kind).count()
}

fn holds(what: &str, m: &BRepModel, s: SolidId, volume: f64, area: f64) {
    let got = integrate_solid_exact_boundary(s, m, 1.0)
        .unwrap()
        .properties;
    assert!(
        (got.volume - volume).abs() < 1e-7 * volume,
        "{what}: {} for {volume}",
        got.volume
    );
    assert!(
        (got.surface_area - area).abs() < 1e-7 * area,
        "{what}: area {} for {area}",
        got.surface_area
    );
}

/// `1 + s + s²` over 3: the mean of the section's size over the height.
fn mean(s: f64) -> f64 {
    (1.0 + s + s * s) / 3.0
}

/// A pyramid's stump from flat walls, wider at either end, and drawn about a
/// point beside it, which leans it.
#[test]
fn a_square_to_a_square() {
    let c = [[-5.0, -3.0], [5.0, -3.0], [5.0, 3.0], [-5.0, 3.0]];
    let outer: Vec<ProfileEdge> = (0..4).map(|k| line(c[k], c[(k + 1) % 4])).collect();
    for (scale, about) in [
        (0.5, [0.0; 2]),
        (1.7, [0.0; 2]),
        (0.4, [9.0, 2.0]),
        (1.0, [1.0; 2]),
    ] {
        let (m, s) = made(&ScaledLoft {
            outline: on_the_ground(outer.clone(), Vec::new()),
            height: 8.0,
            scale,
            about,
        });
        assert_eq!(count(&kinds(&m, s), SurfaceType::Plane), 6);
        let walls = by_chords(&c, about, scale, 8.0).1;
        let area = 60.0 * (1.0 + scale * scale) + walls;
        holds("square", &m, s, 60.0 * 8.0 * mean(scale), area);
    }
}

/// A circle about the point the copy is drawn about makes a cone, whichever
/// end is the wider, in a hole too; at its own size, a cylinder.
#[test]
fn a_circle_to_a_circle_is_a_cone() {
    for scale in [0.5, 1.6] {
        let (m, s) = made(&ScaledLoft {
            outline: on_the_ground(
                vec![circle([2.0, 1.0], 6.0)],
                vec![vec![circle([2.0, 1.0], 2.5)]],
            ),
            height: 9.0,
            scale,
            about: [2.0, 1.0],
        });
        let of = kinds(&m, s);
        assert_eq!((count(&of, SurfaceType::Cone), of.len()), (2, 4));
        let ring = |r: f64| (r * (1.0 - scale)).hypot(9.0) * PI * r * (1.0 + scale);
        let flat = PI * (36.0 - 6.25);
        let area = flat * (1.0 + scale * scale) + ring(6.0) + ring(2.5);
        holds("cone", &m, s, flat * 9.0 * mean(scale), area);
    }
    let (m, s) = made(&ScaledLoft {
        outline: on_the_ground(vec![circle([0.0; 2], 6.0)], Vec::new()),
        height: 9.0,
        scale: 1.0,
        about: [0.0; 2],
    });
    assert_eq!(count(&kinds(&m, s), SurfaceType::Cylinder), 1);
}

/// Arcs that are not about that point: the walls lean, and are ruled.
#[test]
fn a_slot_to_a_slot() {
    for scale in [0.6, 1.3] {
        let (m, s) = made(&ScaledLoft {
            outline: on_the_ground(slot(), vec![vec![circle([5.0, 0.0], 1.5)]]),
            height: 10.0,
            scale,
            about: [0.0; 2],
        });
        let round = |at: [f64; 2], r: f64, from: f64, turn: f64, n: usize| -> Vec<[f64; 2]> {
            (0..=n)
                .map(|k| {
                    let a = from + turn * k as f64 / n as f64;
                    [at[0] + r * a.cos(), at[1] + r * a.sin()]
                })
                .collect()
        };
        let slot = settled(|n| {
            let mut p = round([6.0, 0.0], 4.0, -0.5 * PI, PI, n);
            p.extend(round([-6.0, 0.0], 4.0, 0.5 * PI, PI, n));
            by_chords(&p, [0.0; 2], scale, 10.0)
        });
        let hole = settled(|n| {
            let mut p = round([5.0, 0.0], 1.5, 0.0, TAU, n);
            p.pop();
            by_chords(&p, [0.0; 2], scale, 10.0)
        });
        let flat = slot.0 - hole.0;
        let area = flat * (1.0 + scale * scale) + slot.1 + hole.1;
        holds("slot", &m, s, flat * 10.0 * mean(scale), area);
    }
}

/// A closed spline, on the ground and in a frame turned off every axis.
#[test]
fn a_spline_to_a_spline() {
    let x = Vector3::new(1.0, 2.0, -1.0).normalize().unwrap();
    let y = x.cross(&Vector3::new(0.3, 1.0, 2.0)).normalize().unwrap();
    for turned in [false, true] {
        let mut outline = on_the_ground(bean(), Vec::new());
        if turned {
            outline.origin = [3.0, -40.0, 7.0];
            outline.x_axis = x.into();
            outline.y_axis = y.into();
        }
        let (m, s) = made(&ScaledLoft {
            outline,
            height: 10.0,
            scale: 0.6,
            about: [0.0; 2],
        });
        assert_eq!(count(&kinds(&m, s), SurfaceType::Ruled), 2);
        let (inside, walls) = settled(|n| by_chords(&bean_points(n), [0.0; 2], 0.6, 10.0));
        holds(
            "bean",
            &m,
            s,
            inside * 10.0 * mean(0.6),
            inside * 1.36 + walls,
        );
    }
}

#[test]
fn refusals_say_what_is_wrong() {
    let good = ScaledLoft {
        outline: on_the_ground(vec![circle([0.0; 2], 6.0)], Vec::new()),
        height: 9.0,
        scale: 0.5,
        about: [0.0; 2],
    };
    let mut skewed = good.clone();
    skewed.outline.y_axis = [0.1, 1.0, 0.0];
    let open = ScaledLoft {
        outline: on_the_ground(
            vec![line([0.0; 2], [5.0, 0.0]), line([5.0, 0.0], [5.0; 2])],
            Vec::new(),
        ),
        ..good.clone()
    };
    let cases = [
        (
            ScaledLoft {
                height: 0.0,
                ..good.clone()
            },
            "a height above",
        ),
        (
            ScaledLoft {
                scale: 0.0,
                ..good.clone()
            },
            "a scale above 0",
        ),
        (
            ScaledLoft {
                scale: f64::NAN,
                ..good.clone()
            },
            "a scale above 0",
        ),
        (skewed, "square to each other"),
        (open, "closed"),
    ];
    for (loft, says) in cases {
        let mut m = BRepModel::new();
        let told = scaled_loft(&mut m, &loft, &CommonOptions::default())
            .unwrap_err()
            .to_string();
        assert!(told.to_lowercase().contains(says), "{told}");
        assert_eq!((m.solids.len(), m.faces.len()), (0, 0), "{says}");
    }
}

#[derive(Debug, Default)]
struct Kept(Mutex<Vec<RecordedOperation>>);

impl OperationRecorder for Kept {
    fn record(&self, operation: RecordedOperation) -> Result<(), RecorderError> {
        self.0.lock().unwrap().push(operation);
        Ok(())
    }
}

/// One record, which is the loft itself.
#[test]
fn the_record_is_the_loft() {
    let mut m = BRepModel::new();
    let kept = Arc::new(Kept::default());
    m.attach_recorder(Some(kept.clone()));
    let loft = ScaledLoft {
        outline: on_the_ground(slot(), Vec::new()),
        height: 9.0,
        scale: 0.5,
        about: [1.0, 0.5],
    };
    let s = scaled_loft(&mut m, &loft, &CommonOptions::default()).unwrap();
    let ops = kept.0.lock().unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].kind, "scaled_loft");
    let read: ScaledLoft = serde_json::from_value(ops[0].parameters.clone()).unwrap();
    assert_eq!(read, loft);
    let top = m.solids.get(s).unwrap();
    assert!(m.shells.get(top.outer_shell).unwrap().faces.len() == 6);
}

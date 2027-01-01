// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The rim where two faces of a turned body meet: any two of a plane, a
//! cylinder, a cone, a ball and a ring on one axis, raised or hollow.
//!
//! The volumes are worked out from the section alone: `pi r^2 dz` round what
//! the blend takes or adds, the ball's centre being where both sides of the
//! section are its radius away, a chamfer's two ends where they are its size
//! from the corner in a straight line. OpenCascade 7.8 makes every one of these
//! blends too and agrees with each figure to 1.2e-4 mm3 or better, to 6e-9
//! where its own blend is exact.

use super::changing_round::volume;
use super::mixed_corner::{options, position, HOLLOW};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::extrude::{ProfileLoop, ProfileRegion};
use geometry_engine::operations::fillet::{fillet_edges, FilletType};
use geometry_engine::operations::revolve::revolve_profile_regions_strict;
use geometry_engine::operations::OperationResult;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::{Cone, Cylinder, SurfaceType};
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use std::f64::consts::TAU;

/// A piece of the section, `(r, z)`: a line by its ends, or an arc by its
/// centre, radius and the angles it runs from and to.
#[derive(Clone, Copy)]
pub(super) enum Piece {
    Line(f64, f64, f64, f64),
    Arc(f64, f64, f64, f64, f64),
}
use Piece::{Arc, Line};

pub(super) struct Rim {
    pub name: &'static str,
    pub section: &'static [Piece],
    pub at: (f64, f64),
    before: f64,
    /// Size, volume with the rim rounded, volume with it chamfered.
    pub sizes: &'static [(f64, f64, f64)],
}

pub(super) fn turned(m: &mut BRepModel, section: &[Piece]) -> SolidId {
    turned_edges(m, edges_of(section))
}

pub(super) fn edges_of(section: &[Piece]) -> Vec<ProfileEdge> {
    section
        .iter()
        .map(|p| match *p {
            Line(a, b, c, d) => ProfileEdge::Line {
                start: [a, b],
                end: [c, d],
            },
            Arc(x, z, radius, from, to) => ProfileEdge::Arc {
                center: [x, z],
                radius,
                start_angle: from,
                end_angle: to,
                ccw: to > from,
            },
        })
        .collect()
}

pub(super) fn turned_edges(m: &mut BRepModel, edges: Vec<ProfileEdge>) -> SolidId {
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(edges),
        holes: Vec::new(),
    };
    // Off the origin and leaning, so that nothing falls on a coordinate axis.
    let up = Vector3::new(0.3, -0.2, 0.9).normalize().unwrap();
    let out = up.cross(&Vector3::X).normalize().unwrap();
    revolve_profile_regions_strict(
        m,
        ORIGIN,
        out,
        up,
        &[region],
        [0.0, 0.0],
        [0.0, 1.0],
        TAU,
        32,
        Tolerance::default(),
    )
    .unwrap()
}

const ORIGIN: Point3 = Point3 {
    x: 1.0,
    y: -2.0,
    z: 0.5,
};

/// The edge all of which is at `(r, z)` of the section.
pub(super) fn rim(m: &BRepModel, s: SolidId, at: (f64, f64)) -> EdgeId {
    let up = Vector3::new(0.3, -0.2, 0.9).normalize().unwrap();
    let mut found: Vec<EdgeId> = super::mixed_corner::edges_of(m, s)
        .into_keys()
        .filter(|&e| {
            let e = m.edges.get(e).unwrap();
            (0..5).all(|k| {
                let p = e.evaluate(f64::from(k) / 5.0, &m.curves).unwrap() - ORIGIN;
                let z = p.dot(&up);
                let r = (p - up * z).magnitude();
                (r - at.0).abs() < 1e-7 && (z - at.1).abs() < 1e-7
            })
        })
        .collect();
    assert_eq!(found.len(), 1, "one rim at {at:?}: {found:?}");
    let _ = position;
    found.remove(0)
}

pub(super) fn blend(
    m: &mut BRepModel,
    s: SolidId,
    e: EdgeId,
    size: f64,
    round: bool,
) -> OperationResult<Vec<FaceId>> {
    if round {
        fillet_edges(m, s, vec![e], options(FilletType::Constant(size), HOLLOW))
    } else {
        let o = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(size),
            distance1: size,
            distance2: size,
            ..Default::default()
        };
        chamfer_edges(m, s, vec![e], o)
    }
}

#[test]
fn every_pair_on_one_axis() {
    let mut wrong = Vec::new();
    for case in RIMS {
        for &(size, rounded, chamfered) in case.sizes {
            for (round, want) in [(true, rounded), (false, chamfered)] {
                let mut m = BRepModel::new();
                let s = turned(&mut m, case.section);
                assert!((volume(&m, s) - case.before).abs() < 1e-6, "{}", case.name);
                let e = rim(&m, s, case.at);
                let what = format!("{}, {size}, round {round}", case.name);
                let made = match blend(&mut m, s, e, size, round) {
                    Ok(f) => f,
                    Err(e) => {
                        println!("{what}: {e}");
                        wrong.push(format!("{what}: {e}"));
                        continue;
                    }
                };
                let got = volume(&m, s);
                let sound = m.certify_solid(s).is_sound();
                let id = m.faces.get(made[0]).unwrap().surface_id;
                let kind = m.surfaces.get(id).unwrap().surface_type();
                let exact = match kind {
                    SurfaceType::Torus | SurfaceType::Sphere => round,
                    SurfaceType::Cone | SurfaceType::Cylinder | SurfaceType::Plane => !round,
                    _ => false,
                };
                println!("{what}: {kind:?} {got} for {want}, sound {sound}");
                if (got - want).abs() > 1e-6 || !sound || !exact || made.len() != 1 {
                    wrong.push(format!(
                        "{what}: {kind:?}, volume {got} for {want}, sound {sound}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

/// The number a refusal names as the largest that fits.
pub(super) fn largest_named(why: &str) -> f64 {
    // Riding a rim beyond its two faces, a round may be larger than they hold.
    let ridden = why.split_once("riding the rim beyond, ");
    let (_, tail) = ridden
        .map_or(why, |(_, more)| more)
        .split_once("just under ")
        .unwrap_or_else(|| panic!("no size named: {why}"));
    let number: String = tail
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    number.trim_end_matches('.').parse().unwrap()
}

/// The least of the sizes a refusal names, edge by edge.
pub(super) fn least_named(why: &str) -> f64 {
    let sizes = why.match_indices("just under ");
    sizes
        .map(|(at, _)| largest_named(&why[at..]))
        .fold(f64::INFINITY, f64::min)
}

/// Too large for its rim: refused with the part as it was, and the size named
/// is the largest: a hundredth less is made, a hundredth more is not.
#[test]
fn a_size_too_large_names_the_largest() {
    let mut wrong = Vec::new();
    for case in RIMS {
        for round in [true, false] {
            let mut m = BRepModel::new();
            let s = turned(&mut m, case.section);
            let e = rim(&m, s, case.at);
            let what = format!("{}, round {round}", case.name);
            let before = volume(&m, s);
            let why = match blend(&mut m, s, e, 40.0, round) {
                Ok(_) => {
                    // Any ball at all rests in the groove between two others.
                    if !(case.name == "sphere, sphere" && round) || !m.certify_solid(s).is_sound() {
                        wrong.push(format!("{what}: 40 was made"));
                    }
                    continue;
                }
                Err(e) => e.to_string(),
            };
            assert_eq!(volume(&m, s), before, "{what}");
            println!("{what}: {why}");
            if !why.contains("just under ") {
                wrong.push(format!("{what}: {why}"));
                continue;
            }
            let largest = largest_named(&why);
            for (size, fits) in [(0.99 * largest, true), (1.01 * largest, false)] {
                let mut m = BRepModel::new();
                let s = turned(&mut m, case.section);
                let e = rim(&m, s, case.at);
                let done = blend(&mut m, s, e, size, round);
                let sound = m.certify_solid(s).is_sound();
                if done.is_ok() != fits || !sound {
                    let done = done.map_err(|e| e.to_string());
                    wrong.push(format!("{what}: {size} gave {done:?}, sound {sound}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

/// A rim beside an earlier round of the same body, and one with an earlier
/// round at the wall's other end: the second is made on what the first left.
#[test]
fn one_rim_after_another() {
    let bar = [
        Line(0.0, 0.0, 4.0, 0.0),
        Line(4.0, 0.0, 4.0, 6.0),
        Line(4.0, 6.0, 0.0, 6.0),
        Line(0.0, 6.0, 0.0, 0.0),
    ];
    // Each rim alone takes `before - after` of the first case of the table.
    let one = RIMS[0].sizes[1];
    for (first, second) in [(true, true), (true, false), (false, true), (false, false)] {
        let mut m = BRepModel::new();
        let s = turned(&mut m, &bar);
        let mut want = RIMS[0].before;
        for (at, round) in [((4.0, 6.0), first), ((4.0, 0.0), second)] {
            let e = rim(&m, s, at);
            blend(&mut m, s, e, one.0, round).unwrap();
            want -= RIMS[0].before - if round { one.1 } else { one.2 };
        }
        let got = volume(&m, s);
        assert!(
            (got - want).abs() < 1e-6,
            "{first} {second}: {got} for {want}"
        );
        assert!(m.certify_solid(s).is_sound(), "{first} {second}");
    }
    // A chamfer leaves two rims, a cone's each time; round both.
    let mut m = BRepModel::new();
    let s = turned(&mut m, &bar);
    let e = rim(&m, s, (4.0, 6.0));
    blend(&mut m, s, e, 1.5, false).unwrap();
    for at in [(2.5, 6.0), (4.0, 4.5)] {
        let e = rim(&m, s, at);
        blend(&mut m, s, e, 0.5, true).unwrap();
    }
    assert!(m.certify_solid(s).is_sound());
    let got = volume(&m, s);
    assert!((got - TWICE).abs() < 1e-6, "{got} for {TWICE}");
}

/// How far along the axis the one wall of each kind says it goes: what asks a
/// wall for its ends (how deep two parts overlap, where a datum sits) reads this.
fn spans(m: &BRepModel) -> [Vec<f64>; 2] {
    let mut spans = [Vec::new(), Vec::new()];
    for (_, face) in m.faces.iter() {
        let any = m.surfaces.get(face.surface_id).unwrap().as_any();
        if let Some(c) = any.downcast_ref::<Cylinder>() {
            let [lo, hi] = c.height_limits.unwrap();
            spans[0].push(hi - lo);
        } else if let Some(c) = any.downcast_ref::<Cone>() {
            let [lo, hi] = c.height_limits.unwrap();
            spans[1].push(hi - lo);
        }
    }
    spans
}

/// A wall ends where the blend of its rim begins: a cylinder's and a cone's.
#[test]
fn a_wall_ends_where_its_blend_begins() {
    let bar = [
        Line(0.0, 0.0, 4.0, 0.0),
        Line(4.0, 0.0, 4.0, 6.0),
        Line(4.0, 6.0, 0.0, 6.0),
        Line(0.0, 6.0, 0.0, 0.0),
    ];
    let mut m = BRepModel::new();
    let s = turned(&mut m, &bar);
    let e = rim(&m, s, (4.0, 6.0));
    blend(&mut m, s, e, 1.5, false).unwrap();
    // A chamfer of 1.5 at 45 degrees, and a round of 0.5 along both its rims,
    // which takes 0.5 tan(45/2) of the two walls it lies between.
    let took = 0.5 * (TAU / 16.0).tan();
    let (mut wall, mut bevel) = (4.5, 1.5);
    for (at, takes) in [((2.5, 6.0), 0.0), ((4.0, 4.5), took)] {
        for (got, want) in spans(&m).iter().zip([wall, bevel]) {
            assert_eq!(got.len(), 1, "{got:?}");
            assert!((got[0] - want).abs() < 1e-9, "{got:?} for {want}");
        }
        let e = rim(&m, s, at);
        blend(&mut m, s, e, 0.5, true).unwrap();
        wall -= takes;
        bevel -= took * (TAU / 8.0).cos();
    }
    for (got, want) in spans(&m).iter().zip([wall, bevel]) {
        assert_eq!(got.len(), 1, "{got:?}");
        assert!((got[0] - want).abs() < 1e-9, "{got:?} for {want}");
    }
}

/// The bar with a chamfer of 1.5 and both of the chamfer's rims rounded by 0.5.
const TWICE: f64 = 276.63462370;

pub(super) const RIMS: &[Rim] = &[
    Rim {
        name: "cylinder, flat",
        section: &[
            Line(0.0, 0.0, 4.0, 0.0),
            Line(4.0, 0.0, 4.0, 6.0),
            Line(4.0, 6.0, 0.0, 6.0),
            Line(0.0, 6.0, 0.0, 0.0),
        ],
        at: (4.0, 6.0),
        before: 301.59289474,
        sizes: &[
            (0.4, 300.74920543, 299.64929609),
            (0.9, 297.44369775, 292.17754156),
            (3.0, 261.18311290, 216.76989310),
            (3.999, 234.60094104, 167.60187367),
        ],
    },
    Rim {
        name: "cone, flat",
        section: &[
            Line(0.0, 0.0, 5.0, 0.0),
            Line(5.0, 0.0, 3.0, 6.0),
            Line(3.0, 6.0, 0.0, 6.0),
            Line(0.0, 6.0, 0.0, 0.0),
        ],
        at: (3.0, 6.0),
        before: 307.87608005,
        sizes: &[
            (0.4, 307.58992394, 306.48897451),
            (0.9, 306.45327046, 301.12897459),
        ],
    },
    Rim {
        name: "cone, flat, sharp",
        section: &[
            Line(0.0, 0.0, 5.0, 0.0),
            Line(5.0, 0.0, 3.0, 6.0),
            Line(3.0, 6.0, 0.0, 6.0),
            Line(0.0, 6.0, 0.0, 0.0),
        ],
        at: (5.0, 0.0),
        before: 307.87608005,
        sizes: &[
            (0.4, 305.73492405, 305.57546643),
            (0.9, 297.51942794, 296.75880890),
        ],
    },
    Rim {
        name: "cone to a point, flat",
        section: &[
            Line(0.0, 0.0, 4.0, 0.0),
            Line(4.0, 0.0, 0.0, 7.0),
            Line(0.0, 7.0, 0.0, 0.0),
        ],
        at: (4.0, 0.0),
        before: 117.28612573,
        sizes: &[
            (0.4, 114.73109676, 115.62747996),
            (0.9, 105.44105199, 109.44016215),
        ],
    },
    Rim {
        name: "cylinder, cone",
        section: &[
            Line(0.0, 0.0, 4.0, 0.0),
            Line(4.0, 0.0, 4.0, 5.0),
            Line(4.0, 5.0, 2.0, 8.0),
            Line(2.0, 8.0, 0.0, 8.0),
            Line(0.0, 8.0, 0.0, 0.0),
        ],
        at: (4.0, 5.0),
        before: 339.29200659,
        sizes: &[
            (0.4, 339.25684319, 338.19733740),
            (0.9, 339.11475313, 333.88074078),
        ],
    },
    Rim {
        name: "cone, cone",
        section: &[
            Line(0.0, 0.0, 3.0, 0.0),
            Line(3.0, 0.0, 5.0, 4.0),
            Line(5.0, 4.0, 2.0, 8.0),
            Line(2.0, 8.0, 0.0, 8.0),
            Line(0.0, 8.0, 0.0, 0.0),
        ],
        at: (5.0, 4.0),
        before: 368.61353802,
        sizes: &[
            (0.4, 368.29306887, 366.42837262),
            (0.9, 367.01356636, 357.94838816),
        ],
    },
    Rim {
        name: "sphere, flat",
        section: &[
            Line(0.0, 0.0, 5.0, 0.0),
            Arc(0.0, 0.0, 5.0, 0.0, 0.6435011087932844),
            Line(4.0, 3.0, 0.0, 3.0),
            Line(0.0, 3.0, 0.0, 0.0),
        ],
        at: (4.0, 3.0),
        before: 207.34511514,
        sizes: &[
            (0.4, 207.18490349, 205.68592626),
            (0.9, 206.42335555, 198.66889640),
        ],
    },
    Rim {
        name: "dome, flat",
        section: &[
            Arc(0.0, 0.0, 5.0, -1.5707963267948966, 0.6435011087932844),
            Line(4.0, 3.0, 0.0, 3.0),
            Line(0.0, 3.0, 0.0, -5.0),
        ],
        at: (4.0, 3.0),
        before: 469.14450294,
        sizes: &[
            (0.4, 468.98429129, 467.48531406),
            (0.9, 468.22274335, 460.46828420),
        ],
    },
    Rim {
        name: "dome, cylinder",
        section: &[
            Line(0.0, 0.0, 4.0, 0.0),
            Line(4.0, 0.0, 4.0, 6.0),
            Arc(0.0, 3.0, 5.0, 0.6435011087932844, 1.5707963267948966),
            Line(0.0, 8.0, 0.0, 0.0),
        ],
        at: (4.0, 6.0),
        before: 356.04716741,
        sizes: &[
            (0.4, 355.99649679, 354.77816793),
            (0.9, 355.75939319, 349.29056227),
        ],
    },
    Rim {
        name: "sphere, cone",
        section: &[
            Line(0.0, 0.0, 6.0, 0.0),
            Line(6.0, 0.0, 4.0, 6.0),
            Arc(0.0, 3.0, 5.0, 0.6435011087932844, 1.5707963267948966),
            Line(0.0, 8.0, 0.0, 0.0),
        ],
        at: (4.0, 6.0),
        before: 531.97635601,
        sizes: &[
            (0.4, 531.97022711, 531.24624977),
            (0.9, 531.94160542, 527.72600670),
        ],
    },
    Rim {
        name: "sphere, sphere",
        section: &[
            Arc(0.0, 0.0, 5.0, -1.5707963267948966, 0.6435011087932844),
            Arc(0.0, 6.0, 5.0, -0.6435011087932844, 1.5707963267948966),
            Line(0.0, 11.0, 0.0, -5.0),
        ],
        at: (4.0, 3.0),
        before: 938.28900587,
        sizes: &[
            (0.4, 938.64614967, 940.18393177),
            (0.9, 939.76531471, 947.45950096),
        ],
    },
    Rim {
        name: "lens",
        section: &[
            Arc(0.0, 3.0, 5.0, -1.5707963267948966, -0.6435011087932844),
            Arc(0.0, -3.0, 5.0, 0.6435011087932844, 1.5707963267948966),
            Line(0.0, 2.0, 0.0, -2.0),
        ],
        at: (4.0, 0.0),
        before: 108.90854532,
        sizes: &[
            (0.4, 108.38318955, 106.97045881),
            (0.9, 105.31495446, 99.23411018),
        ],
    },
    Rim {
        name: "ring, flat",
        section: &[
            Line(0.0, 0.0, 6.0, 0.0),
            Arc(4.0, 0.0, 2.0, 0.0, 1.0471975511965976),
            Line(5.0, 1.7320508075688772, 0.0, 1.7320508075688772),
            Line(0.0, 1.7320508075688772, 0.0, 0.0),
        ],
        at: (5.0, 1.7320508075688772),
        before: 177.79004627,
        sizes: &[
            (0.4, 177.75112296, 176.24262811),
            (0.9, 177.50167547, 168.21643905),
        ],
    },
    Rim {
        name: "ring, cylinder",
        section: &[
            Line(0.0, 0.0, 7.0, 0.0),
            Line(7.0, 0.0, 7.0, 3.0),
            Arc(
                6.0,
                4.732050807568877,
                2.0,
                -1.0471975511965976,
                1.5707963267948966,
            ),
            Line(6.0, 6.732050807568877, 0.0, 6.732050807568877),
            Line(0.0, 6.732050807568877, 0.0, 0.0),
        ],
        at: (7.0, 3.0),
        before: 1147.01895415,
        sizes: &[
            (0.4, 1147.32505151, 1149.79868157),
            (0.9, 1148.26313999, 1159.03079003),
        ],
    },
    Rim {
        name: "foot: cylinder, flat",
        section: &[
            Line(0.0, 0.0, 8.0, 0.0),
            Line(8.0, 0.0, 8.0, 2.0),
            Line(8.0, 2.0, 4.0, 2.0),
            Line(4.0, 2.0, 4.0, 7.0),
            Line(4.0, 7.0, 0.0, 7.0),
            Line(0.0, 7.0, 0.0, 0.0),
        ],
        at: (4.0, 2.0),
        before: 653.45127195,
        sizes: &[
            (0.4, 654.33351301, 655.52891189),
            (0.9, 658.03959748, 664.39343916),
        ],
    },
    Rim {
        name: "foot: cone, flat",
        section: &[
            Line(0.0, 0.0, 8.0, 0.0),
            Line(8.0, 0.0, 8.0, 2.0),
            Line(8.0, 2.0, 4.0, 2.0),
            Line(4.0, 2.0, 3.0, 7.0),
            Line(3.0, 7.0, 0.0, 7.0),
            Line(0.0, 7.0, 0.0, 0.0),
        ],
        at: (4.0, 2.0),
        before: 595.85540663,
        sizes: &[
            (0.4, 596.39831746, 597.87981162),
            (0.9, 598.65242830, 606.43827531),
        ],
    },
    Rim {
        name: "foot: sphere, flat",
        section: &[
            Line(0.0, 0.0, 8.0, 0.0),
            Line(8.0, 0.0, 8.0, 2.0),
            Line(8.0, 2.0, 4.0, 2.0),
            Arc(0.0, 5.0, 5.0, -0.6435011087932844, 1.5707963267948966),
            Line(0.0, 10.0, 0.0, 0.0),
        ],
        at: (4.0, 2.0),
        before: 871.26836260,
        sizes: &[
            (0.4, 874.37884494, 872.98273357),
            (0.9, 884.83857806, 880.59405246),
        ],
    },
    Rim {
        name: "mouth: cylinder, flat",
        section: &[
            Line(3.0, 0.0, 7.0, 0.0),
            Line(7.0, 0.0, 7.0, 5.0),
            Line(7.0, 5.0, 3.0, 5.0),
            Line(3.0, 5.0, 3.0, 0.0),
        ],
        at: (3.0, 5.0),
        before: 628.31853072,
        sizes: &[
            (0.4, 627.65203095, 626.74354560),
            (0.9, 624.82239550, 619.92105355),
        ],
    },
    Rim {
        name: "mouth: cone, flat",
        section: &[
            Line(2.0, 0.0, 7.0, 0.0),
            Line(7.0, 0.0, 7.0, 5.0),
            Line(7.0, 5.0, 3.0, 5.0),
            Line(3.0, 5.0, 2.0, 0.0),
        ],
        at: (3.0, 5.0),
        before: 670.20643277,
        sizes: &[
            (0.4, 669.79733219, 668.67492138),
            (0.9, 668.08682550, 662.11883798),
        ],
    },
    Rim {
        name: "mouth: cylinder, sphere",
        section: &[
            Line(3.0, -4.0, 3.0, 4.0),
            Arc(0.0, 0.0, 5.0, 0.9272952180016122, -0.9272952180016122),
        ],
        at: (3.0, 4.0),
        before: 268.08257311,
        sizes: &[
            (0.4, 264.29829022, 266.85190407),
            (0.9, 226.78759047, 261.73560773),
        ],
    },
    Rim {
        name: "countersink: cone, cylinder",
        section: &[
            Line(2.0, 0.0, 7.0, 0.0),
            Line(7.0, 0.0, 7.0, 5.0),
            Line(7.0, 5.0, 4.0, 5.0),
            Line(4.0, 5.0, 2.0, 3.0),
            Line(2.0, 3.0, 2.0, 0.0),
        ],
        at: (2.0, 3.0),
        before: 673.34802542,
        sizes: &[
            (0.4, 673.30424747, 672.60365383),
            (0.9, 673.12310565, 669.36758673),
        ],
    },
    Rim {
        name: "floor: cylinder, flat",
        section: &[
            Line(0.0, 0.0, 7.0, 0.0),
            Line(7.0, 0.0, 7.0, 5.0),
            Line(7.0, 5.0, 3.0, 5.0),
            Line(3.0, 5.0, 3.0, 2.0),
            Line(3.0, 2.0, 0.0, 2.0),
            Line(0.0, 2.0, 0.0, 0.0),
        ],
        at: (3.0, 2.0),
        before: 684.86719848,
        sizes: &[
            (0.4, 685.49514650, 686.30814231),
            (0.9, 687.92420516, 691.73786162),
        ],
    },
    Rim {
        name: "bowl: sphere, flat",
        section: &[
            Line(0.0, -6.0, 8.0, -6.0),
            Line(8.0, -6.0, 8.0, 3.0),
            Line(8.0, 3.0, 4.0, 3.0),
            Arc(0.0, 0.0, 5.0, 0.6435011087932844, -1.5707963267948966),
            Line(0.0, -5.0, 0.0, -6.0),
        ],
        at: (4.0, 3.0),
        before: 1340.41286553,
        sizes: &[
            (0.4, 1337.30238319, 1338.69849456),
            (0.9, 1326.84265007, 1331.08717567),
        ],
    },
];

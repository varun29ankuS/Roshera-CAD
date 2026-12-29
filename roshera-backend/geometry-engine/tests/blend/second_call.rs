// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! An edge blended in a second call, where it ends on the slant of a chamfer
//! made in the first: along a block's top, and along a pocket's floor.
//!
//! Volumes are closed forms. A chamfer of `c` along a side `a` takes `a c^2/2`.
//! The second blend takes its own section along its whole side `b`, less what
//! the chamfer took already: over the depth `t` of the second blend, how far in
//! that stands times `c - t`.

use super::fillet_chamfer_dihedral_matrix::extrude_polygon;
use super::mixed_corner::{boxed, edges_of, less, options, position, HOLLOW};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{BooleanOp, BooleanOptions};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use std::f64::consts::FRAC_PI_4;

const LOW: [f64; 3] = [2.0, 3.0, 4.0];
const HIGH: [f64; 3] = [16.0, 16.0, 12.0];

/// The edges at height `z` lying on the side where axis `axis` is `at`.
fn along(m: &BRepModel, s: SolidId, axis: usize, at: f64, z: f64) -> Vec<EdgeId> {
    let mut found: Vec<EdgeId> = edges_of(m, s)
        .into_keys()
        .filter(|&e| {
            let e = m.edges.get(e).unwrap();
            [e.start_vertex, e.end_vertex].iter().all(|&v| {
                let p = position(m, v);
                ([p.x, p.y][axis] - at).abs() < 1e-9 && (p.z - z).abs() < 1e-9
            })
        })
        .collect();
    found.sort_unstable();
    found
}

fn bevel(m: &mut BRepModel, s: SolidId, edges: Vec<EdgeId>, d: f64) -> Result<(), String> {
    let options = ChamferOptions {
        chamfer_type: ChamferType::EqualDistance(d),
        distance1: d,
        distance2: d,
        ..Default::default()
    };
    chamfer_edges(m, s, edges, options)
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Every edge of the solid, with its curve and how far that strays from the
/// surfaces of the two faces beside it.
fn strays(m: &BRepModel, s: SolidId) -> Vec<String> {
    let tol = m.tolerance();
    let mut all: Vec<_> = edges_of(m, s).into_iter().collect();
    all.sort_unstable_by_key(|(e, _)| *e);
    let mut out = Vec::new();
    for (id, faces) in all {
        let e = m.edges.get(id).unwrap();
        for f in faces {
            let on = m.surfaces.get(m.faces.get(f).unwrap().surface_id).unwrap();
            let off = (0..=8)
                .map(|k| e.evaluate(f64::from(k) / 8.0, &m.curves).unwrap())
                .map(|p| {
                    let (u, v) = on.closest_point(&p, tol).unwrap();
                    on.point_at(u, v).unwrap().distance(&p)
                })
                .fold(0.0, f64::max);
            if off > 1e-6 {
                let curve = m.curves.get(e.curve_id).unwrap().type_name();
                out.push(format!(
                    "edge {id} ({curve}) off {} by {off}",
                    on.type_name()
                ));
            }
        }
    }
    out
}

#[test]
fn an_edge_that_ends_on_a_chamfer() {
    let (a, b) = (HIGH[0] - LOW[0], HIGH[1] - LOW[1]);
    let mut wrong = Vec::new();
    for pocket in [false, true] {
        // As large as the chamfer leaves no room; and a chamfer in a second call
        // beside the first is refused, whatever its size.
        for (c, d, round, fits) in [
            (2.0, 1.4, true, true),
            (1.5, 1.4, true, true),
            (1.5, 1.5, true, false),
            (2.0, 1.4, false, false),
        ] {
            let mut m = BRepModel::new();
            let (s, z, before) = if pocket {
                let plate = boxed(&mut m, [0.0, 0.0, 0.0], [20.0, 20.0, 12.0]);
                let top = [HIGH[0], HIGH[1], 13.0];
                let s = less(&mut m, plate, LOW, top);
                (s, LOW[2], 4800.0 - a * b * 8.0)
            } else {
                (boxed(&mut m, LOW, HIGH), HIGH[2], a * b * 8.0)
            };
            let first = along(&m, s, 1, LOW[1], z);
            bevel(&mut m, s, first, c).unwrap();
            let chamfered = m.calculate_solid_volume(s).unwrap();
            let second = along(&m, s, 0, HIGH[0], z);
            assert_eq!(second.len(), 1);
            let (section, shared) = if round {
                let k = d * d * (1.0 - FRAC_PI_4);
                (k, (c - d) * k + d.powi(3) / 6.0)
            } else {
                (d * d / 2.0, c * d * d / 2.0 - d.powi(3) / 6.0)
            };
            let took = a * c * c / 2.0 + b * section - shared;
            let want = if pocket { before + took } else { before - took };
            let done = if round {
                fillet_edges(&mut m, s, second, options(FilletType::Constant(d), HOLLOW))
                    .map(drop)
                    .map_err(|e| e.to_string())
            } else {
                bevel(&mut m, s, second, d)
            };
            let case = format!("pocket {pocket}, chamfer {c}, then {d}, round {round}");
            if let Err(e) = done {
                let untouched = (m.calculate_solid_volume(s).unwrap() - chamfered).abs() == 0.0;
                let says = !round || e.contains("largest");
                if fits || !untouched || !says {
                    wrong.push(format!("{case}: refused: {e}"));
                }
                continue;
            }
            let got = m.calculate_solid_volume(s).unwrap();
            let sound = m.certify_solid(s).is_sound();
            let strays = strays(&m, s);
            println!(
                "{case}: {got:.6}, closed form {want:.6}, off {:.1e}",
                got - want
            );
            if (got - want).abs() > 1e-7 * want || !sound || !strays.is_empty() {
                let exact = integrate_solid_exact_boundary(s, &m, 1.0).map(|b| b.properties.volume);
                wrong.push(format!(
                    "{case}: {got}, not {want}; sound {sound}; on its boundary {exact:?}; {strays:#?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Ends no exact cap is made for: a round of changing radius on a chamfer's
/// slant, and a blend that meets a round wall at a slant. Refused with the part
/// as it was, or made with every edge on both its faces; never in between.
#[test]
fn an_end_with_no_exact_cap_is_never_left_off_its_face() {
    let mut wrong = Vec::new();
    for case in [
        "changing round",
        "stations",
        "round wall",
        "round wall, bevel",
    ] {
        let mut m = BRepModel::new();
        let block = boxed(&mut m, LOW, HIGH);
        let (s, edges) = if case.starts_with("round wall") {
            // Upright, its axis off the front: it meets the front at a slant.
            let tool = TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(HIGH[0], 7.0, 0.0), Vector3::Z, 6.0, 20.0)
                .unwrap();
            let GeometryId::Solid(tool) = tool else {
                panic!("not a solid")
            };
            let (op, o) = (BooleanOp::Difference, BooleanOptions::default());
            let s = boolean_general::boolean(&mut m, block, tool, op, o).unwrap();
            (s, along(&m, s, 1, LOW[1], HIGH[2]))
        } else {
            let first = along(&m, block, 1, LOW[1], HIGH[2]);
            bevel(&mut m, block, first, 2.0).unwrap();
            (block, along(&m, block, 0, HIGH[0], HIGH[2]))
        };
        assert_eq!(edges.len(), 1, "{case}");
        let before = m.calculate_solid_volume(s).unwrap();
        let done = match case {
            "round wall, bevel" => bevel(&mut m, s, edges, 1.0),
            _ => {
                let kind = match case {
                    "changing round" => FilletType::Variable(1.4, 0.8),
                    "stations" => {
                        FilletType::VariableStations(vec![(0.0, 0.8), (0.5, 1.2), (1.0, 1.0)])
                    }
                    _ => FilletType::Constant(1.0),
                };
                fillet_edges(&mut m, s, edges, options(kind, HOLLOW))
                    .map(drop)
                    .map_err(|e| e.to_string())
            }
        };
        println!("{case}: {done:?}");
        let after = m.calculate_solid_volume(s).unwrap();
        let sound = m.certify_solid(s).is_sound();
        let strays = strays(&m, s);
        let good = match done {
            Err(_) => after == before && sound,
            Ok(()) => after < before && sound && strays.is_empty(),
        };
        if !good {
            wrong.push(format!(
                "{case}: {done:?}, {before} to {after}, sound {sound}, {strays:#?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Two rounds of a rib's end that leave less between them than the kernel can
/// tell from nothing meet in one line, both rounds or bevels, and no face is
/// left between them. A hair more, and there is one.
#[test]
fn no_strip_thinner_than_the_tolerance_is_left() {
    let (w, l, h) = (
        4.555_931_174_307_553,
        4.273_987_162_271_821,
        2.810_629_151_185_699,
    );
    let tol = BRepModel::new().tolerance().distance();
    let mut wrong = Vec::new();
    for (strip, faces) in [(1.6e-8, 7), (0.4 * tol, 7), (100.0 * tol, 8)] {
        for round in [true, false] {
            let mut m = BRepModel::new();
            let ring = [(0.0, 0.0), (w, 0.0), (w, l), (0.0, l)];
            let s = extrude_polygon(&mut m, &ring, h);
            let mut edges: Vec<EdgeId> = edges_of(&m, s).into_keys().collect();
            edges.sort_unstable();
            edges.retain(|&e| {
                let e = m.edges.get(e).unwrap();
                let (a, b) = (position(&m, e.start_vertex), position(&m, e.end_vertex));
                (a.z - b.z).abs() > 1.0 && a.y > 1.0
            });
            assert_eq!(edges.len(), 2);
            let before = m.calculate_solid_volume(s).unwrap();
            let r = 0.5 * (w - strip);
            let done = if round {
                fillet_edges(&mut m, s, edges, options(FilletType::Constant(r), HOLLOW))
                    .map(drop)
                    .map_err(|e| e.to_string())
            } else {
                bevel(&mut m, s, edges, r)
            };
            let after = m.calculate_solid_volume(s).unwrap();
            let sound = m.certify_solid(s).is_sound();
            let share = if round { 1.0 - FRAC_PI_4 } else { 0.5 };
            let want = before - 2.0 * share * r * r * h;
            let shell = m.solids.get(s).unwrap().outer_shell;
            let left = m.shells.get(shell).unwrap().faces.len();
            // Moving the two sides of a strip together moves half of it.
            let near = 1e-9 + if faces == 7 { 0.5 * strip * l * h } else { 0.0 };
            if done.is_err() || !sound || left != faces || (after - want).abs() > near {
                wrong.push(format!(
                    "strip {strip:e}, round {round}: {done:?}, {after} not {want}, {left} faces, sound {sound}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The same call on the same part, one after another: the same faces on the
/// same surfaces in the same order, and the same volume to the last digit.
#[test]
fn the_same_call_gives_the_same_solid() {
    // Every edge of a block, and the upright ones of a prism.
    let prism = [
        (3.2, 4.0),
        (-1.8, 4.8),
        (-5.1, 0.8),
        (-3.2, -4.0),
        (1.8, -4.8),
        (5.1, -0.8),
    ];
    let once = |upright: bool, bevelled: bool| {
        let mut m = BRepModel::new();
        let s = if upright {
            extrude_polygon(&mut m, &prism, 7.9)
        } else {
            boxed(&mut m, LOW, HIGH)
        };
        let mut edges: Vec<EdgeId> = edges_of(&m, s).into_keys().collect();
        edges.sort_unstable();
        edges.retain(|&e| {
            let e = m.edges.get(e).unwrap();
            let (a, b) = (position(&m, e.start_vertex), position(&m, e.end_vertex));
            !upright || (a.z - b.z).abs() > 1.0
        });
        if bevelled {
            bevel(&mut m, s, edges, 1.3).unwrap();
        } else {
            let options = FilletOptions {
                fillet_type: FilletType::Constant(1.3),
                ..Default::default()
            };
            fillet_edges(&mut m, s, edges, options).unwrap();
        }
        let shell = m.solids.get(s).unwrap().outer_shell;
        let faces = m.shells.get(shell).unwrap().faces.clone();
        let middles: Vec<String> = faces
            .iter()
            .map(|&f| {
                let on = m.surfaces.get(m.faces.get(f).unwrap().surface_id).unwrap();
                let ((a, b), (c, d)) = on.parameter_bounds();
                let p = on.point_at(0.5 * (a + b), 0.5 * (c + d));
                format!("{} {:?}", on.type_name(), p.ok())
            })
            .collect();
        let volume = m.calculate_solid_volume(s).unwrap();
        (volume.to_bits(), faces, middles)
    };
    for (upright, bevelled) in [(false, false), (false, true), (true, false), (true, true)] {
        let first = once(upright, bevelled);
        for _ in 0..12 {
            let again = once(upright, bevelled);
            assert_eq!(again, first, "upright {upright}, bevelled {bevelled}");
        }
    }
}

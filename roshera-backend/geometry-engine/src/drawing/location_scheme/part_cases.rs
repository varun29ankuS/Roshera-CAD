//! Real parts and their automatic sheets: the rank beside the station graph,
//! and the scheme read from faces.

// Reason: test module -- panicking (expect/assert) is the test framework's
// failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::compare::{compare, complete_part, sheet_locations, Compared, Keep};
use super::complete::Completion;
use super::verdict::Problem;
use super::{
    AngleFrom, Axis, Centre, FaceRef, FeatureGroup, LocationScheme, Measured, Place, SchemeError,
};
use crate::drawing::dimensioning::{standard_drawing_auto, Dimension2d};
use crate::drawing::types::Drawing;
use crate::math::{Matrix4, Point3, Tolerance, Vector3};
use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use crate::operations::extrude::{extrude_polygon, ExtrudeOptions};
use crate::operations::revolve::{revolve_meridian, RevolveOptions};
use crate::operations::transform::{transform_solid, TransformOptions};
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use crate::readable::adjacency::{attributed_adjacency_graph, FaceGeometry};

pub(super) type Made = (BRepModel, SolidId);

pub(super) fn prism(profile: &[(f64, f64)], tall: f64) -> Made {
    let mut m = BRepModel::new();
    let pts: Vec<Point3> = profile
        .iter()
        .map(|&(x, y)| Point3::new(x, y, 0.0))
        .collect();
    let opts = ExtrudeOptions {
        distance: tall,
        ..ExtrudeOptions::default()
    };
    let s = extrude_polygon(&mut m, &pts, opts, Tolerance::default()).expect("prism");
    (m, s)
}

pub(super) fn cut((m, s): &mut Made, tool: impl FnOnce(&mut TopologyBuilder) -> GeometryId) {
    let GeometryId::Solid(t) = tool(&mut TopologyBuilder::new(m)) else {
        panic!("fixture: a solid tool");
    };
    *s = boolean_operation(m, *s, t, BooleanOp::Difference, BooleanOptions::default())
        .expect("fixture: the cut");
}

pub(super) fn drill(part: &mut Made, x: f64, y: f64, r: f64) {
    cut(part, |b| {
        b.create_cylinder_3d(Point3::new(x, y, -1.0), Vector3::Z, r, 60.0)
            .expect("drill")
    });
}

/// 100 x 60 x 10, four holes at X 20 and 80, Y 15 and 45.
pub(super) fn plate() -> Made {
    let mut p = prism(
        &[(0.0, 0.0), (100.0, 0.0), (100.0, 60.0), (0.0, 60.0)],
        10.0,
    );
    for (x, y) in [(20.0, 15.0), (80.0, 15.0), (80.0, 45.0), (20.0, 45.0)] {
        drill(&mut p, x, y, 4.0);
    }
    p
}

/// A step, a slot and an overall: planes at X 0, 12, 40, 70.
pub(super) fn stepped() -> Made {
    prism(
        &[
            (0.0, 0.0),
            (70.0, 0.0),
            (70.0, 10.0),
            (40.0, 10.0),
            (40.0, 20.0),
            (12.0, 20.0),
            (12.0, 35.0),
            (0.0, 35.0),
        ],
        15.0,
    )
}

fn turned(meridian: &[(f64, f64)]) -> Made {
    let mut m = BRepModel::new();
    let opts = RevolveOptions {
        axis_origin: Point3::new(0.0, 0.0, 0.0),
        axis_direction: Vector3::new(0.0, 0.0, 1.0),
        angle: std::f64::consts::TAU,
        segments: 96,
        ..Default::default()
    };
    let s = revolve_meridian(&mut m, meridian, opts).expect("revolve");
    (m, s)
}

/// Ø85 x 12 with a Ø22 bore and `n` Ø9 holes on Ø60, the first at `start`.
pub(super) fn flange(n: usize, start: f64) -> Made {
    let mut p = turned(&[(11.0, 0.0), (42.5, 0.0), (42.5, 12.0), (11.0, 12.0)]);
    for i in 0..n {
        let a = (start + 360.0 * i as f64 / n as f64).to_radians();
        drill(&mut p, 30.0 * a.cos(), 30.0 * a.sin(), 4.5);
    }
    p
}

/// The same flange lying along Y.
fn flange_along_y(n: usize, start: f64) -> Made {
    let (mut m, s) = flange(n, start);
    let turn = Matrix4::from_axis_angle(&Vector3::X, std::f64::consts::FRAC_PI_2).expect("turn");
    transform_solid(&mut m, s, turn, TransformOptions::default()).expect("turned");
    (m, s)
}

/// A bar with four blind holes in a row at a pitch of 18: one callout, one
/// pitch.
pub(super) fn row_of_holes() -> Made {
    let mut p = prism(&[(0.0, 0.0), (100.0, 0.0), (100.0, 20.0), (0.0, 20.0)], 8.0);
    for i in 0..4 {
        cut(&mut p, |b| {
            let foot = Point3::new(14.0 + 18.0 * f64::from(i), 9.0, 3.0);
            b.create_cylinder_3d(foot, Vector3::Z, 3.0, 60.0)
                .expect("blind hole")
        });
    }
    p
}

/// 100 x 60 x 10 with 3 x 45 degrees off its four corners.
pub(super) fn chamfered() -> Made {
    prism(
        &[
            (3.0, 0.0),
            (97.0, 0.0),
            (100.0, 3.0),
            (100.0, 57.0),
            (97.0, 60.0),
            (3.0, 60.0),
            (0.0, 57.0),
            (0.0, 3.0),
        ],
        10.0,
    )
}

/// A hub with a taper from Ø60 at Z 10 to Ø40 at Z 30.
pub(super) fn hub() -> Made {
    turned(&[
        (10.0, 0.0),
        (50.0, 0.0),
        (50.0, 10.0),
        (30.0, 10.0),
        (20.0, 30.0),
        (20.0, 42.0),
        (10.0, 42.0),
    ])
}

/// 30 degrees of slope, stated by its angle and one end.
fn sloped() -> Made {
    let rise = 40.0 * 30f64.to_radians().tan();
    prism(
        &[
            (0.0, 0.0),
            (60.0, 0.0),
            (60.0, 10.0 + rise),
            (20.0, 10.0),
            (0.0, 10.0),
        ],
        20.0,
    )
}

/// A block turned about a skew line: no face is square to an axis.
fn askew() -> Made {
    let mut p = prism(&[(0.0, 0.0), (40.0, 0.0), (40.0, 30.0), (0.0, 30.0)], 20.0);
    let skew = Vector3::new(1.0, 2.0, 3.0)
        .normalize()
        .expect("a direction");
    let turn = Matrix4::from_axis_angle(&skew, 0.7).expect("a rotation");
    transform_solid(&mut p.0, p.1, turn, TransformOptions::default()).expect("turned");
    p
}

pub(super) fn sheet((m, s): &Made) -> Drawing {
    standard_drawing_auto(m, *s, uuid::Uuid::nil()).expect("sheet")
}

/// The face `pick` accepts; there must be one.
fn face((m, s): &Made, pick: impl Fn(&FaceGeometry) -> bool) -> u32 {
    let found: Vec<u32> = attributed_adjacency_graph(m, *s)
        .nodes
        .iter()
        .filter(|n| pick(&n.geometry))
        .map(|n| n.face)
        .collect();
    assert_eq!(found.len(), 1, "fixture: one face");
    found[0]
}

pub(super) fn flat(p: &Made, k: usize, at: f64) -> FaceRef {
    let f = face(p, |g| {
        matches!(g, FaceGeometry::Plane { origin, normal }
            if normal[k].abs() > 0.999_999 && (origin[k] - at).abs() < 1e-6)
    });
    named(p, f)
}

pub(super) fn hole(p: &Made, x: f64, y: f64) -> FaceRef {
    let f = face(p, |g| {
        matches!(g, FaceGeometry::Cylinder { origin, axis, .. }
            if axis[2].abs() > 0.999_999
                && (origin[0] - x).abs() < 1e-6
                && (origin[1] - y).abs() < 1e-6)
    });
    named(p, f)
}

/// The bore of radius `r` at (x, y), where a counterbore shares its axis.
pub(super) fn bore_of(p: &Made, x: f64, y: f64, r: f64) -> FaceRef {
    let f = face(p, |g| {
        matches!(g, FaceGeometry::Cylinder { origin, radius, .. }
            if (radius - r).abs() < 1e-6
                && (origin[0] - x).abs() < 1e-6
                && (origin[1] - y).abs() < 1e-6)
    });
    named(p, f)
}

/// The flange's Ø22.
pub(super) fn bore(p: &Made) -> FaceRef {
    let f = face(
        p,
        |g| matches!(g, FaceGeometry::Cylinder { radius, .. } if (radius - 11.0).abs() < 1e-6),
    );
    named(p, f)
}

fn named(p: &Made, f: u32) -> FaceRef {
    FaceRef::new(p.0.face_pid(f).expect("fixture: a named face"))
}

pub(super) fn scheme(datums: [Place; 3], groups: Vec<FeatureGroup>) -> LocationScheme {
    LocationScheme { datums, groups }
}

pub(super) fn group(
    name: &str,
    direction: Option<Axis>,
    features: Vec<FaceRef>,
    measured: Measured,
) -> FeatureGroup {
    FeatureGroup {
        name: name.to_string(),
        features,
        direction,
        measured,
    }
}

fn done(p: &Made, scheme: &LocationScheme, keep: Keep) -> (Problem, Completion) {
    complete_part(&p.0, p.1, scheme, keep).expect("a scheme of this part")
}

/// What was added, without the names of the faces, which are the kernel's.
fn added(c: &Completion) -> Vec<String> {
    c.added
        .iter()
        .map(|s| s.name.split(" from ").next().unwrap_or("").to_string())
        .collect()
}

fn differences(c: &Compared) -> Compared {
    Compared {
        stations: 0,
        located: 0,
        same_repeats: 0,
        ..c.clone()
    }
}

/// With today's datum and today's dimensions the rank says what the station
/// graph says, on every shape the sheet knows how to state.
#[test]
fn the_rank_agrees_with_the_station_graph_on_the_automatic_sheets() {
    let parts: [(&str, Made); 8] = [
        ("plate", plate()),
        ("stepped", stepped()),
        ("flange at 0", flange(4, 0.0)),
        ("flange at 22.5", flange(8, 22.5)),
        ("flange along Y", flange_along_y(5, 40.0)),
        ("hub", hub()),
        ("sloped", sloped()),
        ("askew", askew()),
    ];
    for (name, p) in &parts {
        let c = compare(&p.0, p.1, &sheet(p)).expect(name);
        assert_eq!(differences(&c), Compared::default(), "{name}");
        assert_eq!(c.located, c.stations, "{name}: {c:?}");
    }
}

/// A callout that counts ("4× 3 × 45°") names every feature it counts; its
/// leader points at one. The rank and the station graph read them all.
///
/// Mutation: look up the members of counted lengths only -> the graph calls the
/// other corners located by nothing -> RED.
#[test]
fn a_counted_chamfer_holds_for_every_feature_it_counts() {
    let flat_ones = chamfered();
    let turned_ones = turned(&[
        (0.0, 0.0),
        (18.0, 0.0),
        (20.0, 2.0),
        (20.0, 38.0),
        (18.0, 40.0),
        (0.0, 40.0),
    ]);
    for (p, count) in [(flat_ones, 4), (turned_ones, 2)] {
        let whole = sheet(&p);
        let callout = whole
            .views
            .iter()
            .flat_map(|v| &v.dimensions)
            .find(|d| d.kind == "chamfer")
            .expect("fixture: a chamfer callout");
        assert_eq!(callout.members.len(), count, "fixture: {}", callout.label);
        let corner = LocationScheme::from_the_corner();
        let read = |d: &Drawing| {
            sheet_locations(&p.0, p.1, d, &corner)
                .expect("read")
                .verdict
        };
        let v = read(&whole);
        assert!(v.exactly_once(), "{count}: {v:?}");
        let c = compare(&p.0, p.1, &whole).expect("compared");
        assert_eq!(differences(&c), Compared::default());
        assert_eq!(c.located, c.stations, "{c:?}");
        // Nothing the callout already says is dimensioned again.
        let (_, c) = done(&p, &corner, Keep::All);
        assert!(c.added.is_empty(), "{:?}", c.added);
        let (_, c) = done(&p, &corner, Keep::Sizes);
        assert!(c.verdict.exactly_once(), "{:?}", c.verdict);
        assert!(
            !added(&c).iter().any(|a| a.contains("lean")),
            "{:?}",
            c.added
        );
        // Take the callout off and the chamfers are free again.
        assert!(!read(&without(&whole, &callout.id)).free.is_empty());
    }
}

/// "3× 18 (=54)" names two holes and places four: the automatic sheet gives the
/// first hole and the pitch, and does not dimension the others again.
///
/// Mutation: join only the two holes the callout names -> the sheet owes 50
/// and 68 as well -> RED.
#[test]
fn a_counted_pitch_places_its_whole_row() {
    let p = row_of_holes();
    let d = sheet(&p);
    let along_x: Vec<String> = d
        .views
        .iter()
        .flat_map(|v| &v.dimensions)
        .filter(|d| d.dir3.is_some_and(|v| v[0].abs() > 0.5))
        .map(|d| d.label.clone())
        .collect();
    assert!(
        along_x.iter().any(|l| l.starts_with("3\u{00D7} 18")),
        "fixture: {along_x:?}"
    );
    for again in ["50", "68"] {
        assert!(!along_x.iter().any(|l| l == again), "{along_x:?}");
    }
    let c = compare(&p.0, p.1, &d).expect("compared");
    assert_eq!(differences(&c), Compared::default());
    assert_eq!(c.located, c.stations, "{c:?}");
}

/// A sheet that gives the pitch AND the third hole's own place says it twice,
/// and both calculations name the two.
///
/// Mutation: let only the first step of a pitch count as stated -> the graph
/// misses it -> RED.
#[test]
fn a_hole_of_a_counted_row_dimensioned_again_is_a_repeat() {
    let p = row_of_holes();
    let mut d = sheet(&p);
    let third = d.hole_features.as_ref().expect("drilled").stacks[2].clone();
    let (view, mut again) = d
        .views
        .iter()
        .enumerate()
        .find_map(|(i, v)| {
            let first = v.dimensions.iter().find(|d| {
                matches!(d.kind.as_str(), "location" | "position")
                    && d.members.len() < 2
                    && d.dir3.is_some_and(|v| v[0].abs() > 0.5)
            })?;
            Some((i, first.clone()))
        })
        .expect("fixture: the first hole's place");
    let step = third.entry_point[0] - again.value.abs();
    again.id = "again".to_string();
    again.value = third.entry_point[0];
    again.label = "50".to_string();
    again.entities = again
        .entities
        .iter()
        .copied()
        .filter(|f| {
            let of_a_hole = |s: &crate::drawing::hole_features::HoleStack| s.faces().contains(f);
            !d.hole_features
                .as_ref()
                .expect("drilled")
                .stacks
                .iter()
                .any(of_a_hole)
        })
        .chain(third.drill_faces.clone())
        .collect();
    if again.a[0] < again.b[0] {
        again.b[0] += step;
    } else {
        again.a[0] += step;
    }
    d.views[view].dimensions.push(again);
    let c = compare(&p.0, p.1, &d).expect("compared");
    assert_eq!((c.same_repeats, c.only_rank_repeats.len()), (1, 0), "{c:?}");
}

/// A hole whose axis, or whose outline, is in line with the chamfers' edges:
/// its own dimension and the chamfer's size do not repeat each other.
#[test]
fn a_hole_in_line_with_a_chamfer_is_not_said_twice() {
    for (x, r) in [(97.0, 2.0), (90.0, 7.0), (10.0, 7.0), (3.0, 2.0)] {
        let mut p = chamfered();
        drill(&mut p, x, 30.0, r);
        let corner = LocationScheme::from_the_corner();
        let v = sheet_locations(&p.0, p.1, &sheet(&p), &corner)
            .expect("read")
            .verdict;
        assert!(v.exactly_once(), "{x}: {v:?}");
        let (_, c) = done(&p, &corner, Keep::Sizes);
        assert!(added(&c).contains(&x.to_string()), "{x}: {:?}", c.added);
        assert!(c.verdict.exactly_once(), "{x}: {:?}", c.verdict);
    }
}

/// Two holes, the outline of one at the axis of the other: each has its own
/// dimension, and neither is one too many.
#[test]
fn a_hole_whose_outline_meets_another_axis_is_dimensioned_itself() {
    let mut p = prism(
        &[(0.0, 0.0), (100.0, 0.0), (100.0, 60.0), (0.0, 60.0)],
        10.0,
    );
    drill(&mut p, 40.0, 15.0, 3.4);
    drill(&mut p, 44.5, 45.0, 4.5);
    let corner = LocationScheme::from_the_corner();
    let v = sheet_locations(&p.0, p.1, &sheet(&p), &corner)
        .expect("read")
        .verdict;
    assert!(v.exactly_once(), "{v:?}");
    let (_, c) = done(&p, &corner, Keep::Sizes);
    let added = added(&c);
    for x in ["40", "44.5"] {
        assert!(added.iter().any(|a| a == x), "{x}: {added:?}");
    }
    assert!(c.verdict.exactly_once(), "{:?}", c.verdict);
}

fn without(d: &Drawing, id: &str) -> Drawing {
    let mut d = d.clone();
    for v in &mut d.views {
        v.dimensions.retain(|x| x.id != id);
    }
    d
}

fn linear(d: &Drawing) -> Vec<Dimension2d> {
    let mut seen = std::collections::BTreeSet::new();
    d.views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .filter(|x| ["extent", "length", "position", "location"].contains(&x.kind.as_str()))
        .filter(|x| seen.insert(x.id.clone()))
        .cloned()
        .collect()
}

/// Every linear dimension of a sheet, taken off one at a time: both say the
/// same stations are lost, and the sheet is short of something each time.
#[test]
fn one_dimension_too_few_is_found_by_both() {
    for p in [stepped(), hub(), sloped()] {
        let whole = sheet(&p);
        let dims = linear(&whole);
        assert!(dims.len() >= 3, "fixture: something to take off");
        for d in dims {
            let short = without(&whole, &d.id);
            let c = compare(&p.0, p.1, &short).expect("compared");
            assert_eq!(differences(&c), Compared::default(), "{} off", d.label);
            let v = sheet_locations(&p.0, p.1, &short, &LocationScheme::from_the_corner())
                .expect("read")
                .verdict;
            assert_eq!(v.free.is_empty(), c.located == c.stations, "{}", d.label);
        }
    }
}

/// A chain added beside the lengths already there: both name it, with the
/// dimensions it repeats.
#[test]
fn one_dimension_too_many_is_named_by_both() {
    let p = stepped();
    let mut d = sheet(&p);
    let (from, to) = (flat(&p, 0, 12.0), flat(&p, 0, 40.0));
    let mut extra = linear(&d)
        .into_iter()
        .find(|x| x.kind == "length" || x.kind == "extent")
        .expect("a length to copy");
    extra.id = "extra".to_string();
    extra.kind = "length".to_string();
    extra.value = 28.0;
    extra.label = "28".to_string();
    extra.dir3 = Some([1.0, 0.0, 0.0]);
    extra.entities = [from, to]
        .iter()
        .filter_map(|f| p.0.face_by_pid(f.pid()?))
        .collect();
    extra.key = None;
    extra.members.clear();
    d.views[0].dimensions.push(extra);
    let c = compare(&p.0, p.1, &d).expect("compared");
    assert_eq!(differences(&c), Compared::default());
    assert_eq!(c.same_repeats, 1);
}

/// The plate from two edges, then thought of from its middle, from one sheet
/// and by names alone: the scheme goes through its saved text.
#[test]
fn a_plate_is_completed_from_its_edges_and_about_its_middle() {
    let p = plate();
    let (_, c) = done(&p, &LocationScheme::from_the_corner(), Keep::Sizes);
    assert_eq!(
        added(&c),
        ["100", "60", "10", "20", "80", "15", "45"],
        "{:?}",
        c.added
    );
    assert!(c.verdict.exactly_once(), "{:?}", c.verdict);

    let across = |k, far| Place::Between(flat(&p, k, 0.0), flat(&p, k, far));
    let holes = || {
        vec![
            hole(&p, 20.0, 15.0),
            hole(&p, 80.0, 15.0),
            hole(&p, 80.0, 45.0),
            hole(&p, 20.0, 45.0),
        ]
    };
    let about = |place| Measured::SymmetricAbout { place };
    let s = scheme(
        [
            across(0, 100.0),
            across(1, 60.0),
            Place::Face(flat(&p, 2, 0.0)),
        ],
        vec![
            group("holes", Some(Axis::X), holes(), about(across(0, 100.0))),
            group("holes", Some(Axis::Y), holes(), about(across(1, 60.0))),
        ],
    );
    let saved = serde_json::to_string(&s).expect("saved");
    let s: LocationScheme = serde_json::from_str(&saved).expect("read back");
    let (_, c) = done(&p, &s, Keep::Sizes);
    let lengths: Vec<String> = added(&c)
        .into_iter()
        .filter(|a| !a.contains("symmetric"))
        .collect();
    assert_eq!(lengths, ["60", "30", "100", "60", "10"], "{:?}", c.added);
    assert_eq!(c.added.len(), 7, "two centre lines besides");
    assert!(c.verdict.exactly_once(), "{:?}", c.verdict);
    assert!(c.cannot.is_empty());
}

/// Six holes at 15 degrees and a key slot at the bottom of the bore's disc:
/// the holes polar about the bore, their angle from the way the slot lies.
#[test]
fn a_flange_with_a_key_slot_is_completed_polar() {
    let mut p = flange(6, 15.0);
    cut(&mut p, |b| {
        // 8 wide, its floor at Y -38, cut in from the outside.
        let slot = b.create_box_3d(8.0, 10.0, 60.0).expect("slot");
        let GeometryId::Solid(s) = slot else {
            panic!("fixture: a solid");
        };
        let down = Matrix4::from_translation(&Vector3::new(0.0, -43.0, 0.0));
        transform_solid(b.model, s, down, TransformOptions::default()).expect("moved");
        slot
    });
    let holes: Vec<FaceRef> = (0..6)
        .map(|i| {
            let a = (15.0 + 60.0 * f64::from(i)).to_radians();
            hole(&p, 30.0 * a.cos(), 30.0 * a.sin())
        })
        .collect();
    let bore = bore(&p);
    let axis = || Place::Face(bore.clone());
    let polar = |equally_spaced| Measured::Polar {
        centre: Centre::Axis(bore.clone()),
        angle_from: AngleFrom::Face(flat(&p, 1, -38.0)),
        equally_spaced,
    };
    let walls = vec![flat(&p, 0, -4.0), flat(&p, 0, 4.0)];
    let about = Measured::SymmetricAbout { place: axis() };
    let s = |equally_spaced| {
        scheme(
            [axis(), axis(), Place::Face(flat(&p, 2, 0.0))],
            vec![
                group("bolt holes", None, holes.clone(), polar(equally_spaced)),
                group("slot", Some(Axis::X), walls.clone(), about.clone()),
            ],
        )
    };
    let (_, c) = done(&p, &s(true), Keep::Sizes);
    assert!(c.verdict.exactly_once(), "{:#?} {:#?}", c.added, c.verdict);
    let text = added(&c);
    assert!(text[0].contains("\u{00D8}60 pitch circle"), "{text:?}");
    assert!(text[1].contains("equally spaced"), "{text:?}");
    // The slot lies at 270 degrees; the next hole round from it is at 315.
    assert!(text[2].ends_with("at 45\u{00B0}"), "{text:?}");
    assert!(text.iter().any(|t| t == "8"), "the slot's width: {text:?}");
    assert!(text.iter().any(|t| t == "38"), "the slot's floor: {text:?}");

    let (_, c) = done(&p, &s(false), Keep::Sizes);
    assert!(c.verdict.exactly_once());
    let angles = added(&c).iter().filter(|t| t.contains('\u{00B0}')).count();
    assert_eq!(angles, 6);
}

/// The angles are the sheet's own, whichever way the holes run: the first hole
/// is where its callout says.
#[test]
fn the_first_angle_is_the_one_the_callout_prints() {
    for (p, across) in [
        (flange(3, 10.0), [Axis::X, Axis::Y]),
        (flange_along_y(3, 10.0), [Axis::X, Axis::Z]),
    ] {
        let d = sheet(&p);
        let circle = &d.round_part.as_ref().expect("a round part").bolt_circles[0];
        let holes = circle
            .holes
            .iter()
            .filter_map(|h| h.first())
            .map(|&f| named(&p, f))
            .collect::<Vec<_>>();
        let first = |from| {
            let polar = Measured::Polar {
                centre: Centre::Axis(bore(&p)),
                angle_from: AngleFrom::Direction(from),
                equally_spaced: true,
            };
            let corner = LocationScheme::from_the_corner().datums;
            let s = scheme(corner, vec![group("holes", None, holes.clone(), polar)]);
            let (_, c) = done(&p, &s, Keep::Sizes);
            assert!(c.verdict.exactly_once(), "{:?}", c.verdict);
            let at = added(&c).into_iter().find(|t| t.contains("angle"));
            at.expect("an angle")
        };
        let printed = circle.start_angle_deg;
        let said = format!(" at {}\u{00B0}", super::verdict::number(printed));
        assert!(
            first(across[0]).ends_with(&said),
            "{} {said}",
            first(across[0])
        );
        // From the other axis, a quarter turn on: the next hole comes first.
        let (second, turn) = if across[1] == Axis::Y {
            (across[1], 90.0)
        } else {
            (across[1], 270.0)
        };
        let next = (0..3)
            .map(|i| (printed + 120.0 * f64::from(i) - turn).rem_euclid(360.0))
            .fold(f64::INFINITY, f64::min);
        let said = format!(" at {}\u{00B0}", super::verdict::number(next));
        assert!(first(second).ends_with(&said), "{} {said}", first(second));
    }
}

/// A taper from its two diameters and its length, or with its angle.
#[test]
fn a_taper_is_completed_with_its_end_sizes() {
    let p = hub();
    let corner = LocationScheme::from_the_corner();
    let (_, c) = done(&p, &corner, Keep::Nothing);
    assert!(c.verdict.exactly_once(), "{:#?} {:#?}", c.added, c.verdict);
    let sizes: Vec<String> = added(&c)
        .into_iter()
        .filter(|a| a.starts_with('\u{00D8}'))
        .collect();
    assert_eq!(
        sizes.len(),
        1,
        "the other end is the weld end's own: {sizes:?}"
    );
    assert!(sizes[0].starts_with("\u{00D8}60 at"), "{sizes:?}");
}

#[test]
fn a_part_with_nothing_square_names_every_face() {
    let p = askew();
    let v = sheet_locations(&p.0, p.1, &sheet(&p), &LocationScheme::from_the_corner())
        .expect("read")
        .verdict;
    assert!(!v.all_located());
    assert_eq!(v.unplaced.len(), 6);
    for u in &v.unplaced {
        assert!(u.why.contains("leans to all three axes"), "{}", u.why);
    }
}

#[test]
fn a_scheme_that_cannot_be_read_is_refused_by_name() {
    let p = plate();
    let d = sheet(&p);
    let read = |groups| {
        let corner = LocationScheme::from_the_corner().datums;
        complete_part(&p.0, p.1, &scheme(corner, groups), Keep::Sizes)
    };
    let a = hole(&p, 20.0, 15.0);
    let gone: FaceRef = serde_json::from_str("\"00000000000000000000000000000001\"").unwrap();
    let err = read(vec![group("g", None, vec![gone.clone()], Measured::Chain)]).unwrap_err();
    assert_eq!(err, SchemeError::Gone { face: gone });

    let err = read(vec![
        group("one", None, vec![a.clone()], Measured::Chain),
        group("two", Some(Axis::Y), vec![a.clone()], Measured::FromDatum),
    ])
    .unwrap_err();
    assert!(
        err.to_string().ends_with("on Y: in \"one\" and in \"two\""),
        "{err}"
    );

    let about = |place| Measured::SymmetricAbout { place };
    let place = Place::Face(hole(&p, 80.0, 45.0));
    let err = read(vec![group("pair", None, vec![a.clone()], about(place))]).unwrap_err();
    assert!(matches!(err, SchemeError::WhichDirection { .. }), "{err}");

    let polar = Measured::Polar {
        centre: Centre::Axis(flat(&p, 0, 0.0)),
        angle_from: AngleFrom::Direction(Axis::X),
        equally_spaced: false,
    };
    let err = read(vec![group("round", None, vec![a], polar)]).unwrap_err();
    assert!(matches!(err, SchemeError::NotRound { .. }), "{err}");
}

/// The same sheet read twice, each time with hash maps of its own seed.
#[test]
fn the_same_sheet_gives_the_same_answer() {
    let p = flange(8, 22.5);
    let d = sheet(&p);
    let corner = LocationScheme::from_the_corner();
    let read = || {
        let a = sheet_locations(&p.0, p.1, &d, &corner).expect("read");
        let b = complete_part(&p.0, p.1, &corner, Keep::Sizes).expect("read");
        format!("{a:?} {b:?}")
    };
    let once = read();
    for _ in 0..3 {
        assert!(read() == once, "the answer changed between runs");
    }
}

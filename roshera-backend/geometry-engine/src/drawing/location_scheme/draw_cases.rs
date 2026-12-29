//! Sheets drawn from a scheme, read back from their own ink.

// Reason: test module -- panicking (expect/assert) is the test framework's
// failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::part_cases::{
    bore, bore_of, cut, drill, flange, flat, group, hole, plate, prism, row_of_holes, scheme,
    sheet, stepped, Made,
};
use super::{
    restate, AngleFrom, Axis, Centre, FaceRef, FeatureGroup, LocationScheme, Measured, Place,
    SheetPlaces,
};
use crate::drawing::centerlines::CENTRE_PLANE;
use crate::drawing::dimensioning::{standard_drawing_auto_with_scheme, PartFeatures};
use crate::drawing::types::{Drawing, ProjectionAngle};
use crate::drawing::{certify_drawing, verify_drawing, SheetReadbackCertificate, SheetVerdict};
use crate::math::{Point3, Vector3};
use crate::operations::extrude::{
    create_face_from_profile_with_plane, extrude_face, ExtrudeOptions,
};
use crate::primitives::curve::{Arc, Curve, Line, ParameterRange};
use crate::primitives::edge::{Edge, EdgeOrientation};
use crate::primitives::topology_builder::BRepModel;
use crate::readable::adjacency::{attributed_adjacency_graph, FaceGeometry};
use crate::readable::DimensionRecord;

fn drawn(p: &Made, s: &LocationScheme) -> Drawing {
    standard_drawing_auto_with_scheme(
        &p.0,
        p.1,
        uuid::Uuid::nil(),
        ProjectionAngle::Third,
        None,
        Some(s),
    )
    .expect("a sheet")
}

/// A sheet its scheme was applied to, whose certificate finds nothing wrong
/// and every feature placed exactly once by what is printed on it.
fn exactly_once(p: &Made, s: &LocationScheme) -> (Drawing, SheetReadbackCertificate) {
    let d = drawn(p, s);
    let carried = d.location_scheme.as_ref().expect("the sheet carries it");
    assert_eq!(carried.not_applied, None);
    assert!(verify_drawing(&d).passed, "{:?}", verify_drawing(&d).issues);
    let c = certify_drawing(&p.0, &d);
    let bad: Vec<_> = c
        .facts
        .iter()
        .filter(|f| f.live.verdict != SheetVerdict::Consistent)
        .filter(|f| f.live.verdict != SheetVerdict::RenderOnly)
        .collect();
    assert!(c.sound, "{bad:#?}");
    assert!(c.complete, "{:?}", c.omission_summary);
    let places = c.locations.as_ref().expect("read back");
    assert!(
        places.exactly_once && places.by_scheme,
        "{places:#?} {:?}",
        labels(&d)
    );
    (d, c)
}

fn labels(d: &Drawing) -> Vec<String> {
    let dims = d.views.iter().flat_map(|v| &v.dimensions);
    let mut out: Vec<String> = dims.map(|x| x.label.clone()).collect();
    out.sort();
    out
}

fn why_not(p: &Made, s: &LocationScheme) -> String {
    let d = drawn(p, s);
    // Nothing of it is on the sheet: it is the sheet drawn without one.
    let plain = sheet(p);
    assert_eq!(labels(&d), labels(&plain));
    assert_eq!(rows(&d), rows(&plain));
    let places = certify_drawing(&p.0, &d).locations.expect("read back");
    assert!(!places.by_scheme);
    let why = d.location_scheme.expect("kept").not_applied;
    why.expect("not applied")
}

fn far_corner(p: &Made) -> [Place; 3] {
    [
        Place::Face(flat(p, 0, 100.0)),
        Place::Face(flat(p, 1, 60.0)),
        Place::Face(flat(p, 2, 0.0)),
    ]
}

fn middle(p: &Made, k: usize, far: f64) -> Place {
    Place::Between(flat(p, k, 0.0), flat(p, k, far))
}

/// A plate with three unequal holes: nothing for a pattern to say.
fn three_holes() -> Made {
    let mut p = prism(
        &[(0.0, 0.0), (100.0, 0.0), (100.0, 60.0), (0.0, 60.0)],
        10.0,
    );
    for (x, y, r) in [(20.0, 15.0, 3.0), (70.0, 22.0, 4.0), (55.0, 45.0, 5.0)] {
        drill(&mut p, x, y, r);
    }
    p
}

fn rows(d: &Drawing) -> Vec<[f64; 2]> {
    let mut out: Vec<[f64; 2]> = crate::drawing::layout::tabled_hole_sites(d)
        .into_iter()
        .map(|s| [s.x_mm, s.y_mm])
        .collect();
    out.sort_by(|a, b| a[0].total_cmp(&b[0]));
    out
}

/// The hole table's origin is the scheme's: the far corner, and every hole at a
/// signed offset from it.
///
/// Mutation: keep the drafting table's own positions -> 20, 15 -> RED.
#[test]
fn the_hole_table_is_measured_from_the_datums() {
    let p = three_holes();
    let (d, _) = exactly_once(&p, &scheme(far_corner(&p), Vec::new()));
    assert_eq!(rows(&d), [[-80.0, -45.0], [-45.0, -15.0], [-30.0, -38.0]]);
    for s in &d.hole_sites {
        let datum = s.datum.as_ref().expect("a datum");
        assert_eq!((datum.origin[0], datum.origin[1]), (100.0, 60.0));
    }
}

/// From the middle: the sheet shows the middle as a centre line, and the table
/// counts both ways from it. The Ø10 hole at 55 ends exactly on the middle at
/// 50: that places nothing, and it has its row like the others.
///
/// Mutation: take the middle for that hole's own outline -> placed by its
/// size, no row -> RED (this is how it was first found).
/// Mutation: draw no centre line -> the middle is only an idea, the holes are
/// free -> RED.
#[test]
fn a_middle_that_is_measured_from_is_drawn_as_a_centre_line() {
    let p = three_holes();
    let datums = [
        middle(&p, 0, 100.0),
        middle(&p, 1, 60.0),
        Place::Face(flat(&p, 2, 0.0)),
    ];
    let (d, _) = exactly_once(&p, &scheme(datums, Vec::new()));
    assert_eq!(rows(&d), [[-30.0, -15.0], [5.0, 15.0], [20.0, -8.0]]);
    let planes = d.views.iter().flat_map(|v| &v.centerlines);
    assert!(planes.filter(|c| c.kind == CENTRE_PLANE).count() >= 2);

    // Three millimetres past the outline on paper, whatever the scale.
    for v in &d.views {
        for c in v.centerlines.iter().filter(|c| c.kind == CENTRE_PLANE) {
            let [x0, y0, x1, y1] = c.segments[0];
            let (over, outline) = if (x1 - x0).abs() > (y1 - y0).abs() {
                ((x1 - x0).abs(), v.extent.width())
            } else {
                ((y1 - y0).abs(), v.extent.height())
            };
            let beyond = (over - outline) * v.scale;
            assert!((beyond - 6.0).abs() < 1e-6, "{}: {beyond}", v.name);
        }
    }

    let mut blank = d.clone();
    for v in &mut blank.views {
        v.centerlines.retain(|c| c.kind != CENTRE_PLANE);
    }
    let places = certify_drawing(&p.0, &blank).locations.expect("read back");
    assert!(!places.exactly_once, "nothing shows the middle now");
}

/// Four holes either side of the middles: two widths and two centre lines, and
/// no hole from an edge.
#[test]
fn a_symmetric_plate_states_widths_about_its_centre_lines() {
    let p = plate();
    let holes = || {
        [(20.0, 15.0), (80.0, 15.0), (80.0, 45.0), (20.0, 45.0)]
            .map(|(x, y)| hole(&p, x, y))
            .to_vec()
    };
    let about = |place| Measured::SymmetricAbout { place };
    let (x, y) = (middle(&p, 0, 100.0), middle(&p, 1, 60.0));
    let s = scheme(
        [x.clone(), y.clone(), Place::Face(flat(&p, 2, 0.0))],
        vec![
            group("holes", Some(Axis::X), holes(), about(x)),
            group("holes", Some(Axis::Y), holes(), about(y)),
        ],
    );
    let (d, _) = exactly_once(&p, &s);
    let labels = labels(&d);
    for width in ["60", "30"] {
        assert!(labels.iter().any(|l| l.contains(width)), "{labels:?}");
    }
    for from_an_edge in ["20", "15", "80", "45"] {
        assert!(!labels.iter().any(|l| l == from_an_edge), "{labels:?}");
    }
}

/// Two counterbored holes across a plate's corners, given by their widths: they
/// have no row in the table, and their callout, "2× Ø6 THRU ⌴ Ø12 ↧ 3", says how
/// deep the counterbores go.
///
/// Mutation: credit only a pattern's callout with depths -> the counterbores'
/// floors are free -> RED (found on L1_D1_C1_000166).
#[test]
fn a_hole_called_out_beside_its_view_keeps_its_depth() {
    let mut p = prism(
        &[(0.0, 0.0), (100.0, 0.0), (100.0, 60.0), (0.0, 60.0)],
        10.0,
    );
    let at = [(30.0, 15.0), (70.0, 45.0)];
    for (x, y) in at {
        drill(&mut p, x, y, 3.0);
        cut(&mut p, |b| {
            b.create_cylinder_3d(Point3::new(x, y, 7.0), Vector3::Z, 6.0, 60.0)
                .expect("counterbore")
        });
    }
    let holes = || at.map(|(x, y)| bore_of(&p, x, y, 3.0)).to_vec();
    let about = |place| Measured::SymmetricAbout { place };
    let (x, y) = (middle(&p, 0, 100.0), middle(&p, 1, 60.0));
    let s = scheme(
        [x.clone(), y.clone(), Place::Face(flat(&p, 2, 0.0))],
        vec![
            group("holes", Some(Axis::X), holes(), about(x)),
            group("holes", Some(Axis::Y), holes(), about(y)),
        ],
    );
    let (d, _) = exactly_once(&p, &s);
    let called = labels(&d);
    assert!(called.iter().any(|l| l.contains('\u{21A7}')), "{called:?}");
}

/// A Ø10 hole at X 20 ends at 15 and 25, and so does a slot whose own round end
/// is a Ø12 on the same X. The slot's sides are not that hole's outline: they
/// are dimensioned.
///
/// Mutation: let any round face on an axis vouch for another's outline -> the
/// sides are taken as given by the hole's size -> no 15, no 25 -> RED (found on
/// STRESS_D2_C3_000003).
#[test]
fn a_wall_that_another_hole_happens_to_reach_is_dimensioned() {
    let mut p = prism(
        &[
            (0.0, 0.0),
            (100.0, 0.0),
            (100.0, 60.0),
            (25.0, 60.0),
            (25.0, 45.0),
            (15.0, 45.0),
            (15.0, 60.0),
            (0.0, 60.0),
        ],
        10.0,
    );
    drill(&mut p, 20.0, 45.0, 6.0);
    drill(&mut p, 20.0, 18.0, 5.0);
    let corner = LocationScheme::from_the_corner();
    let (d, _) = exactly_once(&p, &corner);
    let labels = labels(&d);
    for side in ["15", "25"] {
        assert!(labels.iter().any(|l| l == side), "{side}: {labels:?}");
    }
}

/// The outline of a block whose corner over X 3 is rounded R1: a plain quarter
/// cylinder, as an imported part carries its rounds, its axis at X 4 in line
/// with a side below.
fn block_with_a_round() -> Made {
    let mut m = BRepModel::new();
    let corners = [
        (3.0, 29.0),
        (3.0, 13.0),
        (0.0, 13.0),
        (0.0, 5.0),
        (4.0, 5.0),
        (4.0, 0.0),
        (8.0, 0.0),
        (8.0, 5.0),
        (10.0, 5.0),
        (10.0, 13.0),
        (7.0, 13.0),
        (7.0, 30.0),
        (4.0, 30.0),
    ]
    .map(|(x, y)| Point3::new(x, y, 0.0));
    let quarter = std::f64::consts::FRAC_PI_2;
    let axis = Point3::new(4.0, 29.0, 0.0);
    let round = Arc::new(axis, Vector3::Z, 1.0, quarter, quarter).expect("R1");
    let sides = corners.windows(2).map(|w| {
        (
            w[0],
            w[1],
            Box::new(Line::new(w[0], w[1])) as Box<dyn Curve>,
        )
    });
    let last = (corners[12], corners[0], Box::new(round) as Box<dyn Curve>);
    let mut edges = Vec::new();
    for (from, to, curve) in sides.chain([last]) {
        let [from, to] = [from, to].map(|p| m.vertices.add_or_find(p.x, p.y, p.z, 1e-9));
        let curve = m.curves.add(curve);
        let whole = ParameterRange::new(0.0, 1.0);
        let edge = Edge::new(0, from, to, curve, EdgeOrientation::Forward, whole);
        edges.push(m.edges.add(edge));
    }
    let face = create_face_from_profile_with_plane(&mut m, edges, Point3::ZERO, Vector3::Z);
    let up = ExtrudeOptions {
        direction: Vector3::Z,
        distance: 15.0,
        ..ExtrudeOptions::default()
    };
    let s = extrude_face(&mut m, face.expect("outline"), up).expect("block");
    (m, s)
}

/// The R1 above runs into the wall at X 3. A length that names the round (a
/// slant's corner is named by the faces that meet there) makes it a feature of
/// its own, and still its radius does not join the wall to the side at X 4: the
/// round is where the wall is. Each gets its own length.
///
/// Mutation: let a corner round size the wall it runs into -> once one of the
/// two is placed the other counts as given and gets no length -> RED (found on
/// STRESS_D2_C3_000003, whose blade had no width).
#[test]
fn a_wall_is_not_placed_by_the_round_that_runs_into_it() {
    let p = block_with_a_round();
    let round = attributed_adjacency_graph(&p.0, p.1)
        .nodes
        .iter()
        .filter(|n| matches!(n.geometry, FaceGeometry::Cylinder { .. }))
        .map(|n| n.face)
        .collect::<Vec<u32>>();
    assert_eq!(round.len(), 1, "fixture: one plain cylinder");

    let mut found = PartFeatures::of_part(&p.0, p.1);
    let up = |r: &&mut DimensionRecord| r.kind == "length" && r.direction[1].abs() > 0.9;
    let length = found.convention.iter_mut().find(up);
    length.expect("fixture: a length").entities.extend(round);

    let made = restate(&p.0, p.1, &found, &LocationScheme::from_the_corner()).expect("restated");
    for x in [3.0, 4.0] {
        let widths = made.convention.iter();
        let to_it = widths
            .filter(|r| r.kind == "length" && r.direction[0].abs() > 0.9)
            .filter(|r| (r.value - x).abs() < 1e-6);
        assert_eq!(to_it.count(), 1, "X {x}: {:#?}", made.convention);
    }
}

/// A blade 40 wide stands over a Ø40 hole: one number over one interval, and
/// two facts. The width is asked for and is on the sheet.
///
/// Mutation: drop the width as the diameter said again -> the blade has no width
/// -> RED (found on STRESS_D2_C3_000003).
#[test]
fn a_width_that_equals_a_hole_below_it_is_still_stated() {
    let mut p = prism(
        &[
            (0.0, 0.0),
            (60.0, 0.0),
            (60.0, 60.0),
            (50.0, 60.0),
            (50.0, 100.0),
            (10.0, 100.0),
            (10.0, 60.0),
            (0.0, 60.0),
        ],
        15.0,
    );
    drill(&mut p, 30.0, 30.0, 20.0);
    let about = middle(&p, 0, 60.0);
    let blade = vec![flat(&p, 0, 10.0), flat(&p, 0, 50.0)];
    let s = scheme(
        [
            about.clone(),
            Place::Face(flat(&p, 1, 0.0)),
            Place::Face(flat(&p, 2, 0.0)),
        ],
        vec![group(
            "blade",
            Some(Axis::X),
            blade,
            Measured::SymmetricAbout { place: about },
        )],
    );
    let (d, _) = exactly_once(&p, &s);
    assert!(labels(&d).iter().any(|l| l == "40"), "{:?}", labels(&d));
}

/// A row of equal steps is one pitch that counts them.
///
/// Mutation: draw the first step alone -> "18", two holes free -> RED.
#[test]
fn equal_steps_are_one_counted_pitch() {
    let p = row_of_holes();
    let run = (0..4)
        .map(|i| hole(&p, 14.0 + 18.0 * f64::from(i), 9.0))
        .collect::<Vec<_>>();
    let corner = LocationScheme::from_the_corner().datums;
    let g = group("row", Some(Axis::X), run, Measured::EqualChain);
    let (d, _) = exactly_once(&p, &scheme(corner, vec![g]));
    let pitch = "3\u{00D7} 18 (=54)";
    assert_eq!(labels(&d).iter().filter(|l| *l == pitch).count(), 1);
}

/// Steps one after another, a face to the next.
#[test]
fn a_chain_runs_from_face_to_face() {
    let p = stepped();
    let steps = [12.0, 40.0].map(|x| flat(&p, 0, x)).to_vec();
    let corner = [
        Place::Face(flat(&p, 0, 0.0)),
        Place::Face(flat(&p, 1, 0.0)),
        Place::Face(flat(&p, 2, 0.0)),
    ];
    let g = group("steps", Some(Axis::X), steps, Measured::Chain);
    let (d, _) = exactly_once(&p, &scheme(corner, vec![g]));
    let labels = labels(&d);
    for l in ["12", "28"] {
        assert!(labels.iter().any(|x| x.contains(l)), "{l}: {labels:?}");
    }
    assert!(!labels.iter().any(|x| x == "40"), "{labels:?}");
}

fn bolt_holes(p: &Made, centre: Centre, from: Axis, equally_spaced: bool) -> LocationScheme {
    let holes = (0..4)
        .map(|i| {
            let a = (90.0 * f64::from(i)).to_radians();
            hole(p, 30.0 * a.cos(), 30.0 * a.sin())
        })
        .collect();
    let round = Measured::Polar {
        centre,
        angle_from: AngleFrom::Direction(from),
        equally_spaced,
    };
    let axis = || Place::Face(bore(p));
    scheme(
        [axis(), axis(), Place::Face(flat(p, 2, 0.0))],
        vec![group("bolt holes", None, holes, round)],
    )
}

/// A flange's bolt circle keeps its callout; what the sheet cannot print yet is
/// refused, and the reason says what would be drawn.
///
/// Mutation: accept any polar group -> a sheet without the angles that were
/// asked for -> RED.
#[test]
fn a_bolt_circle_is_its_callout_and_nothing_else_polar_is_drawn() {
    let p = flange(4, 0.0);
    let by_bore = || Centre::Axis(bore(&p));
    let (d, _) = exactly_once(&p, &bolt_holes(&p, by_bore(), Axis::X, true));
    assert!(
        labels(&d).iter().any(|l| l.contains("EQ SP")),
        "{:?}",
        labels(&d)
    );

    let why = why_not(&p, &bolt_holes(&p, by_bore(), Axis::X, false));
    assert!(why.contains("an angle for each hole"), "{why}");
    let why = why_not(&p, &bolt_holes(&p, by_bore(), Axis::Y, true));
    assert!(why.contains("angle from X"), "{why}");
    let other = Centre::Axis(hole(&p, 30.0, 0.0));
    let why = why_not(&p, &bolt_holes(&p, other, Axis::X, true));
    assert!(why.contains("not round the face named"), "{why}");
}

/// What a group says must be so on the part.
#[test]
fn a_pair_that_is_not_symmetric_is_refused() {
    let p = three_holes();
    let pair = vec![hole(&p, 20.0, 15.0), hole(&p, 70.0, 22.0)];
    let x = middle(&p, 0, 100.0);
    let g: FeatureGroup = group(
        "pair",
        Some(Axis::X),
        pair,
        Measured::SymmetricAbout { place: x.clone() },
    );
    let corner = LocationScheme::from_the_corner().datums;
    let [_, y, z] = corner;
    let why = why_not(&p, &scheme([x, y, z], vec![g]));
    assert!(!why.is_empty());
}

/// A face that is gone: the scheme is kept, the certificate says so and is not
/// sound, and the sheet is the one drawn from the corner.
///
/// Mutation: drop the fact -> sound -> RED.
#[test]
fn a_datum_that_is_gone_is_said_and_the_scheme_kept() {
    let p = three_holes();
    let gone: FaceRef = serde_json::from_str("\"00000000000000000000000000000001\"").unwrap();
    let [_, y, z] = far_corner(&p);
    let s = scheme([Place::Face(gone), y, z], Vec::new());
    let why = why_not(&p, &s);
    assert!(why.contains("no longer on the part"), "{why}");
    let d = drawn(&p, &s);
    assert_eq!(d.location_scheme.as_ref().map(|k| &k.scheme), Some(&s));
    let c = certify_drawing(&p.0, &d);
    assert!(!c.sound);
    let said = c.facts.iter().find(|f| f.label.contains("location scheme"));
    let detail = said.and_then(|f| f.live.detail.clone()).expect("a reason");
    assert!(detail.contains(&why), "{detail}");
}

/// The same sheet against a part whose holes moved under it: every row is
/// stale, though not one diameter changed.
///
/// Mutation: check the diameters alone -> consistent -> RED.
#[test]
fn a_row_is_checked_where_the_hole_is_now() {
    let p = three_holes();
    let mut d = drawn(&p, &scheme(far_corner(&p), Vec::new()));
    for s in &mut d.hole_sites {
        s.x_mm += 1.0;
    }
    let c = certify_drawing(&p.0, &d);
    let stale = |f: &&crate::drawing::SheetFact| f.live.verdict == SheetVerdict::Stale;
    let rows: Vec<_> = c.facts.iter().filter(stale).collect();
    assert_eq!(rows.len(), 3, "{rows:#?}");
    let detail = rows[0].live.detail.as_deref().unwrap_or("");
    assert!(detail.starts_with("X: sheet"), "{detail}");
}

/// Where the section goes is the part's to say, not the scheme's: measured from
/// the far corner, every offset negative, it is cut where it was. The row along
/// X cuts Ø4 + Ø5 + Ø6 and the row along Y Ø4 + Ø11: as much hole either way,
/// so only how many holes each one cuts decides.
///
/// Mutation: read the rows' own offsets as if from the corner -> no hole looks
/// to be inside the part, none is counted, and the cut turns -> RED.
#[test]
fn a_scheme_does_not_move_the_section() {
    let mut p = prism(
        &[(0.0, 0.0), (100.0, 0.0), (100.0, 60.0), (0.0, 60.0)],
        10.0,
    );
    for (x, y, r) in [
        (40.0, 20.0, 2.0),
        (65.0, 20.0, 2.5),
        (85.0, 20.0, 3.0),
        (40.0, 43.0, 5.5),
    ] {
        drill(&mut p, x, y, r);
    }
    let cut = |d: &Drawing| -> Vec<_> {
        d.sections
            .iter()
            .map(|s| (s.plane.origin, s.plane.normal))
            .collect()
    };
    let plain = cut(&sheet(&p));
    assert_eq!(plain.len(), 1, "fixture: a sheet with a section");
    let along_the_three = [0.0, 1.0, 0.0];
    assert_eq!(plain[0].1.map(f64::abs), along_the_three, "fixture");
    let d = drawn(&p, &scheme(far_corner(&p), Vec::new()));
    assert_eq!(
        d.location_scheme.as_ref().map(|s| &s.not_applied),
        Some(&None)
    );
    assert_eq!(cut(&d), plain);
}

/// A sheet nobody gave a scheme says what is free by name too.
#[test]
fn a_plain_sheet_names_what_is_free() {
    let p = stepped();
    let mut d = sheet(&p);
    assert!(d.location_scheme.is_none());
    let places =
        |d: &Drawing| -> SheetPlaces { certify_drawing(&p.0, d).locations.expect("read back") };
    assert!(places(&d).exactly_once && !places(&d).by_scheme);
    for v in &mut d.views {
        v.dimensions.retain(|x| x.label != "12");
    }
    let short = places(&d);
    assert!(!short.exactly_once);
    assert!(!short.still_free.is_empty());
}

//! Parts small enough to work out by hand. No model: the unknowns are typed
//! in, so what is tested is the arithmetic and the words.

// Reason: test module -- panicking (expect/assert) is the test framework's
// failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::complete::{complete, equal_spacing_rows, Completion, Group, How, Plan, Polar};
use super::pattern::{add_members, Member, Round};
use super::verdict::{
    assess, Basis, Kind, Link, Problem, Quantity, Row, Says, Statement, Unplaced, Verdict,
};

struct Part {
    p: Problem,
    origin: [usize; 3],
}

impl Part {
    /// A block with a corner at the origin of all three axes.
    fn new() -> Self {
        let mut part = Part {
            p: Problem {
                length_tol: 1e-6,
                angle_tol: 1e-4,
                ..Problem::default()
            },
            origin: [0; 3],
        };
        for k in 0..3 {
            part.origin[k] = part.add(Kind::Plane, k, 0.0, "the corner");
            part.given("the origin", vec![Row::fixed(Says::Origin, part.origin[k])]);
        }
        part
    }

    fn add(&mut self, kind: Kind, axis: usize, at: f64, name: &str) -> usize {
        self.p.quantities.push(Quantity {
            kind,
            axis: Some(axis),
            at,
            name: format!("{name} at {} {at}", ["X", "Y", "Z"][axis]),
            faces: vec![],
            required: !matches!(kind, Kind::Middle),
            serves: vec![],
        });
        self.p.quantities.len() - 1
    }

    /// An angle, or a cone end's radius.
    fn size(&mut self, kind: Kind, at: f64, name: &str, required: bool) -> usize {
        self.p.quantities.push(Quantity {
            kind,
            axis: None,
            at,
            name: name.to_string(),
            faces: vec![],
            required,
            serves: vec![],
        });
        self.p.quantities.len() - 1
    }

    fn given(&mut self, name: &str, rows: Vec<Row>) {
        self.p.given.push(Statement {
            name: name.to_string(),
            basis: Basis::Picture,
            rows,
        });
    }

    fn plan(&self, groups: Vec<Group>) -> Plan {
        Plan {
            origin: self.origin,
            centred: [None; 3],
            groups,
        }
    }

    fn assess(&self, stated: &[Statement]) -> Verdict {
        assess(&self.p, stated).expect("small numbers")
    }

    fn complete(&self, stated: &[Statement], groups: Vec<Group>) -> Completion {
        complete(&self.p, stated, &self.plan(groups)).expect("small numbers")
    }
}

fn say(name: &str, rows: Vec<Row>) -> Statement {
    Statement {
        name: name.to_string(),
        basis: Basis::Stated,
        rows,
    }
}

fn length(name: &str, to: usize, from: usize) -> Statement {
    say(name, vec![Row::distance(to, from)])
}

fn group(name: &str, targets: Vec<usize>, how: How) -> Group {
    Group {
        name: name.to_string(),
        targets,
        how,
    }
}

fn names(c: &Completion) -> Vec<&str> {
    c.added.iter().map(|s| s.name.as_str()).collect()
}

fn words(v: &Verdict) -> Vec<&str> {
    v.free.iter().map(|f| f.words.as_str()).collect()
}

/// 100 x 60 x 10 with holes at X 20 and 80, Y 15 and 45. Returned: the far
/// faces on X, Y, Z, then the two hole lines on X, then on Y.
fn plate() -> (Part, [usize; 3], [usize; 2], [usize; 2]) {
    let mut part = Part::new();
    let far = [(0, 100.0), (1, 60.0), (2, 10.0)]
        .map(|(k, at)| part.add(Kind::Plane, k, at, "the far face"));
    let x = [20.0, 80.0].map(|at| part.add(Kind::Axis, 0, at, "the holes"));
    let y = [15.0, 45.0].map(|at| part.add(Kind::Axis, 1, at, "the holes"));
    (part, far, x, y)
}

/// A Ø9 hole at 44.5 ends at 40, where another hole's axis is. The outline may
/// place the one from the other, as the station graph has it, but nobody reads
/// it off a sheet: both holes dimensioned is not one too many, one dimensioned
/// is not enough, and a completed scheme dimensions both. An outline that is a
/// feature's own is a size like any other.
#[test]
fn an_outline_that_only_lines_up_says_nothing_twice() {
    let mut part = Part::new();
    let near = part.add(Kind::Axis, 0, 40.0, "the near hole");
    let far = part.add(Kind::Axis, 0, 44.5, "the far hole");
    part.given("the \u{00D8}9", vec![Row::distance(near, far)]);
    let o = part.origin[0];
    let (a, b) = (length("40", near, o), length("44.5", far, o));
    part.p.given.last_mut().expect("the outline").basis = Basis::LinesUp;

    let both = part.assess(&[a.clone(), b.clone()]);
    assert!(both.exactly_once(), "{both:?}");
    let one = part.assess(&[a.clone()]);
    assert!(one.all_located() && !one.exactly_once(), "{one:?}");
    assert_eq!(one.lined_up, [far]);
    let c = part.complete(&[a.clone()], vec![]);
    assert_eq!(c.added.len(), 1, "{:?}", c.added);
    assert!(c.verdict.exactly_once(), "{:?}", c.verdict);

    part.p.given.last_mut().expect("the outline").basis = Basis::Size;
    let both = part.assess(&[a, b]);
    assert_eq!(
        both.repeats[0].words,
        "44.5 is already given by 40, the \u{00D8}9"
    );
}

#[test]
fn a_plate_measured_from_two_edges() {
    let (part, _, x, y) = plate();
    let holes = [x, y].concat();
    let c = part.complete(&[], vec![group("holes", holes, How::FromDatum)]);
    assert_eq!(
        names(&c),
        vec![
            "20 from the corner at X 0 to the holes at X 20",
            "80 from the corner at X 0 to the holes at X 80",
            "15 from the corner at Y 0 to the holes at Y 15",
            "45 from the corner at Y 0 to the holes at Y 45",
            "100 from the corner at X 0 to the far face at X 100",
            "60 from the corner at Y 0 to the far face at Y 60",
            "10 from the corner at Z 0 to the far face at Z 10",
        ]
    );
    assert!(c.verdict.exactly_once(), "{:?}", c.verdict);
    assert!(c.cannot.is_empty());
}

/// The same plate thought of from its middle: the origin on X and Y is the
/// centre plane, the outside is stated by its width and the holes by theirs.
fn plate_from_its_middle(shown: bool) -> (Completion, [usize; 4]) {
    let (mut part, far, x, y) = plate();
    // Only Z keeps its corner.
    part.p.given.truncate(0);
    let mut mid = [0, 1].map(|k| {
        let at = [50.0, 30.0][k];
        let m = part.add(Kind::Middle, k, at, "the centre plane");
        part.given("the origin", vec![Row::fixed(Says::Origin, m)]);
        let (near, far) = (part.origin[k], far[k]);
        part.given("the centre plane", vec![Row::symmetry(near, far, m, true)]);
        m
    });
    part.given("the origin", vec![Row::fixed(Says::Origin, part.origin[2])]);
    let corner = part.origin;
    part.origin[0] = mid[0];
    part.origin[1] = mid[1];
    let mut plan = part.plan(vec![
        group(
            "holes on X",
            x.to_vec(),
            How::Symmetric {
                about: mid[0],
                shown,
            },
        ),
        group(
            "holes on Y",
            y.to_vec(),
            How::Symmetric {
                about: mid[1],
                shown,
            },
        ),
    ]);
    plan.centred = [Some((corner[0], far[0])), Some((corner[1], far[1])), None];
    mid.sort_unstable();
    let c = complete(&part.p, &[], &plan).expect("small numbers");
    (c, [x[0], x[1], y[0], y[1]])
}

#[test]
fn the_same_plate_measured_about_its_middle() {
    let (c, _) = plate_from_its_middle(true);
    assert_eq!(
        names(&c),
        vec![
            "the holes at X 20 and the holes at X 80 symmetric about the centre plane at X 50",
            "60 from the holes at X 20 to the holes at X 80",
            "the holes at Y 15 and the holes at Y 45 symmetric about the centre plane at Y 30",
            "30 from the holes at Y 15 to the holes at Y 45",
            "100 from the corner at X 0 to the far face at X 100",
            "60 from the corner at Y 0 to the far face at Y 60",
            "10 from the corner at Z 0 to the far face at Z 10",
        ]
    );
    assert!(c.verdict.exactly_once(), "{:?}", c.verdict);
}

#[test]
fn a_symmetry_the_sheet_does_not_show_is_not_credited() {
    let (c, holes) = plate_from_its_middle(false);
    let left: Vec<usize> = c.cannot.iter().map(|c| c.quantity).collect();
    assert_eq!(left, holes);
    for n in &c.cannot {
        assert!(n.why.contains("the sheet does not show it"), "{}", n.why);
    }
    assert!(!c.verdict.all_located());

    // Nor is it when a statement claims it.
    let (mut part, _, x, _) = plate();
    let mid = part.add(Kind::Middle, 0, 50.0, "the centre plane");
    let v = part.assess(&[say("sym", vec![Row::symmetry(x[0], x[1], mid, false)])]);
    assert_eq!(v.not_credited.len(), 1);
    assert_eq!(v.not_credited[0].why, "the sheet does not show it");
}

#[test]
fn a_symmetry_that_is_not_so_is_refused_with_how_far_off_it_is() {
    let (mut part, _, x, _) = plate();
    let mid = part.add(Kind::Middle, 0, 50.15, "the centre plane");
    let v = part.assess(&[say("sym", vec![Row::symmetry(x[0], x[1], mid, true)])]);
    assert_eq!(
        v.not_credited[0].why,
        "it is not so on the part: off by 0.3"
    );
    let c = part.complete(
        &[],
        vec![group(
            "holes",
            x.to_vec(),
            How::Symmetric {
                about: mid,
                shown: true,
            },
        )],
    );
    let whys: Vec<&str> = c.cannot.iter().map(|c| c.why.as_str()).collect();
    assert_eq!(
        whys,
        vec![
            "nothing in its group mirrors it about the centre plane at X 50.15 (at 80.3)",
            "nothing in its group mirrors it about the centre plane at X 50.15 (at 20.3)",
        ]
    );
}

#[test]
fn a_chain_runs_outward_from_the_datum() {
    let mut part = Part::new();
    let steps = [-8.0, 12.0, 30.0, 55.0].map(|at| part.add(Kind::Plane, 0, at, "a step"));
    let c = part.complete(&[], vec![group("steps", steps.to_vec(), How::Chain)]);
    assert_eq!(
        names(&c),
        vec![
            "12 from the corner at X 0 to a step at X 12",
            "18 from a step at X 12 to a step at X 30",
            "25 from a step at X 30 to a step at X 55",
            "8 from the corner at X 0 to a step at X -8",
        ]
    );
    assert!(c.verdict.exactly_once());
}

#[test]
fn an_equal_chain_is_a_place_a_pitch_and_a_note() {
    let mut part = Part::new();
    let holes = [10.0, 25.0, 40.0, 55.0].map(|at| part.add(Kind::Axis, 0, at, "a hole"));
    let equal = |shown| vec![group("holes", holes.to_vec(), How::EqualChain { shown })];
    let c = part.complete(&[], equal(true));
    assert_eq!(
        names(&c),
        vec![
            "holes equally spaced",
            "10 from the corner at X 0 to a hole at X 10",
            "15 from a hole at X 10 to a hole at X 25",
        ]
    );
    assert!(c.verdict.exactly_once());
    let c = part.complete(&[], equal(false));
    assert_eq!(c.cannot.len(), 4, "the note is not shown: {:?}", c.cannot);

    part.p.quantities[holes[2]].at = 41.0;
    let c = part.complete(&[], equal(true));
    assert_eq!(
        c.cannot[0].why,
        "equal spacing on X: it is not so on the part: off by 1"
    );
}

#[test]
fn one_dimension_too_many_names_the_chain_it_closes() {
    let mut part = Part::new();
    let a = part.add(Kind::Plane, 0, 12.0, "the step");
    let b = part.add(Kind::Plane, 0, 40.0, "the far face");
    let z = part.add(Kind::Plane, 2, 5.0, "the top");
    let o = part.origin;
    let v = part.assess(&[
        length("12", a, o[0]),
        length("5", z, o[2]),
        length("28", b, a),
        length("40", b, o[0]),
    ]);
    assert!(v.all_located() && !v.exactly_once());
    assert_eq!(v.repeats.len(), 1);
    let r = &v.repeats[0];
    assert_eq!((r.statement, r.with.as_slice()), (3, &[0, 2][..]));
    assert!(r.alone && r.wholly);
    assert_eq!(r.words, "40 is already given by 12, 28");
}

#[test]
fn one_dimension_too_few_names_what_is_free() {
    let mut part = Part::new();
    let a = part.add(Kind::Plane, 0, 12.0, "the step");
    let b = part.add(Kind::Plane, 0, 40.0, "the far face");
    let c = part.add(Kind::Plane, 1, 9.0, "the side");
    let v = part.assess(&[length("28", b, a)]);
    assert_eq!(
        words(&v),
        vec![
            "the step at X 12, the far face at X 40 are fixed to each other and to nothing else",
            "the side at Y 9 is fixed by nothing",
        ]
    );
    assert_eq!(v.free[0].degrees, 1);
    assert_eq!(v.free[1].quantities, vec![c]);
    // The chain as it stands is kept, and only what it lacks is added.
    let done = part.complete(&[length("28", b, a)], vec![]);
    assert_eq!(
        names(&done),
        vec![
            "12 from the corner at X 0 to the step at X 12",
            "9 from the corner at Y 0 to the side at Y 9",
        ]
    );
    assert!(done.verdict.exactly_once());
}

/// A disc round (0, 0) with `n` holes on a circle of radius 40, the first at
/// `start` degrees: the part, the holes' places and their radii and angles.
/// Holes in line share a place, as they do on a sheet.
fn disc(n: usize, start: f64) -> (Part, Vec<[usize; 2]>, Vec<(usize, usize)>) {
    let mut part = Part::new();
    let mut places: Vec<[usize; 2]> = Vec::new();
    let mut members = Vec::new();
    for i in 0..n {
        let a = (start + 360.0 * i as f64 / n as f64).to_radians();
        let at = [40.0 * a.cos(), 40.0 * a.sin()];
        let place = [0, 1].map(|k| {
            let found = (0..part.p.quantities.len()).find(|&q| {
                let q = &part.p.quantities[q];
                q.axis == Some(k) && (q.at - at[k]).abs() < 1e-6
            });
            found.unwrap_or_else(|| part.add(Kind::Axis, k, at[k], "a bolt hole"))
        });
        places.push(place);
        members.push(Member {
            name: format!("hole {}", i + 1),
            faces: vec![],
            at,
            place: place.map(Some),
        });
    }
    let round = Round {
        axes: [0, 1],
        centre: [part.origin[0], part.origin[1]],
        towards_second: true,
        from_degrees: 0.0,
    };
    let polar = add_members(&mut part.p, round, &members);
    (part, places, polar)
}

fn pcd(polar: &[(usize, usize)]) -> Statement {
    let row = |r: &(usize, usize)| Row {
        comes_to: Some(40.0),
        ..Row::fixed(Says::Radius, r.0)
    };
    say("PCD", polar.iter().map(row).collect())
}

fn eq_sp(polar: &[(usize, usize)], shown: bool) -> Statement {
    let angles: Vec<usize> = polar.iter().map(|m| m.1).collect();
    say("EQ SP", equal_spacing_rows(&angles, shown))
}

fn first_at(polar: &[(usize, usize)]) -> Statement {
    say("1ST AT", vec![Row::fixed(Says::Angle, polar[0].1)])
}

/// Eight holes at 22.5 degrees: the circle, the equal spacing and the first
/// hole's angle, each said once; without any one of them the holes are free,
/// and the one missing is what is named.
#[test]
fn a_bolt_circle_off_the_centre_lines_takes_three_facts() {
    let (part, _, polar) = disc(8, 22.5);
    let all = [pcd(&polar), eq_sp(&polar, true), first_at(&polar)];
    assert!(part.assess(&all).exactly_once(), "{:?}", part.assess(&all));
    // In any order.
    for turn in [[1, 2, 0], [2, 0, 1], [2, 1, 0], [0, 2, 1]] {
        let v = part.assess(&turn.map(|i| all[i].clone()));
        assert!(v.exactly_once(), "{turn:?}: {:?}", v.repeats);
    }

    let clocking = part.assess(&all[..2]);
    assert_eq!(clocking.free.len(), 1, "{:?}", words(&clocking));
    assert_eq!(clocking.free[0].degrees, 1);
    assert_eq!(
        clocking.free[0].carries.len(),
        8,
        "four lines on X, four on Y"
    );
    assert!(
        words(&clocking)[0].starts_with("the angle of hole 1, the angle of hole 2,"),
        "{:?}",
        words(&clocking)
    );

    let no_circle = part.assess(&all[1..]);
    assert!(!no_circle.all_located());
    assert!(
        words(&no_circle)[0].starts_with("the pitch radius of hole 1 is fixed by nothing"),
        "{:?}",
        words(&no_circle)
    );

    let not_shown = part.assess(&[pcd(&polar), eq_sp(&polar, false), first_at(&polar)]);
    assert!(!not_shown.all_located(), "equal spacing has to be shown");
    assert_eq!(not_shown.not_credited.len(), 7);
}

/// Four holes ON the centre lines: the circle alone places them, for the
/// picture shows the angle -- and a length along the line says the circle
/// again, but says nothing across it.
#[test]
fn a_bolt_circle_on_the_centre_lines_is_placed_by_its_diameter() {
    let (part, places, polar) = disc(4, 0.0);
    let v = part.assess(&[pcd(&polar), eq_sp(&polar, true), first_at(&polar)]);
    assert!(v.exactly_once(), "{:?}", v.repeats);

    let along = length("40", places[0][0], part.origin[0]);
    let v = part.assess(&[pcd(&polar), eq_sp(&polar, true), along.clone()]);
    assert_eq!(v.repeats.len(), 1);
    assert_eq!(v.repeats[0].words, "40 is already given by PCD");
    assert!(!v.repeats[0].alone, "it takes the picture's centre line");

    // One length fixes one hole's radius: the other three are free.
    let v = part.assess(&[along]);
    assert_eq!(v.free.len(), 3, "{:?}", words(&v));
}

/// A hole of the circle dimensioned again by lengths is caught whichever
/// comes first.
#[test]
fn a_bolt_hole_dimensioned_again_is_named() {
    let (part, places, polar) = disc(8, 22.5);
    let circle = [pcd(&polar), eq_sp(&polar, true), first_at(&polar)];
    let x = length("x of hole 1", places[0][0], part.origin[0]);
    let mut after = circle.to_vec();
    after.push(x.clone());
    let v = part.assess(&after);
    assert_eq!(v.repeats.len(), 1, "{:?}", v.repeats);
    assert_eq!(v.repeats[0].statement, 3);
    assert_eq!(v.repeats[0].with, vec![0, 2], "the circle and the angle");

    let mut before = vec![x];
    before.extend(circle);
    assert!(!part.assess(&before).repeats.is_empty());
}

/// The completion of a flange with a key slot on the Y centre line: the holes
/// polar, their angle from the slot's direction; the slot's walls about the
/// centre, its floor from it.
#[test]
fn a_flange_with_a_key_slot_is_completed_polar() {
    let (mut part, places, polar) = disc(6, 15.0);
    let walls = [-4.0, 4.0].map(|at| part.add(Kind::Plane, 0, at, "the slot wall"));
    let floor = part.add(Kind::Plane, 1, 22.0, "the slot floor");
    let mut targets: Vec<usize> = places.concat();
    targets.sort_unstable();
    targets.dedup();
    let centre = part.origin[0];
    let groups = |equal: Option<bool>| {
        vec![
            group(
                "bolt holes",
                targets.clone(),
                How::Polar(Polar {
                    members: polar.clone(),
                    equal_spacing: equal,
                    zero: None,
                }),
            ),
            group(
                "slot",
                walls.to_vec(),
                How::Symmetric {
                    about: centre,
                    shown: true,
                },
            ),
        ]
    };
    let c = part.complete(&[], groups(Some(true)));
    assert_eq!(
        names(&c),
        vec![
            "bolt holes: \u{00D8}80 pitch circle",
            "bolt holes: equally spaced",
            "the angle of hole 1 at 15\u{00B0}",
            "the slot wall at X -4 and the slot wall at X 4 symmetric about the corner at X 0",
            "8 from the slot wall at X -4 to the slot wall at X 4",
            "22 from the corner at Y 0 to the slot floor at Y 22",
        ]
    );
    assert_eq!(floor, part.p.quantities.len() - 1);
    assert!(c.verdict.exactly_once(), "{:?}", c.verdict);

    let each = part.complete(&[], groups(None));
    assert!(each.verdict.exactly_once(), "{:?}", each.verdict);
    let angles = names(&each)
        .iter()
        .filter(|n| n.contains('\u{00B0}'))
        .count();
    assert_eq!(angles, 6, "every hole its own angle");

    let hidden = part.complete(&[], groups(Some(false)));
    let mut left: Vec<usize> = hidden.cannot.iter().map(|c| c.quantity).collect();
    left.sort_unstable();
    assert_eq!(left, targets);
    assert_eq!(
        hidden.cannot[0].why,
        "equal spacing round the circle: the sheet does not show it"
    );
}

/// Two holes of the circle already stand on the sheet by their lengths: they
/// are left as they are, and the callouts added say only what they do not.
#[test]
fn a_pattern_half_dimensioned_is_finished_and_not_said_again() {
    let (part, places, polar) = disc(5, 10.0);
    let o = part.origin;
    let mut stated = Vec::new();
    for (n, hole) in places.iter().take(2).enumerate() {
        for k in 0..2 {
            stated.push(length(&format!("hole {n} on {k}"), hole[k], o[k]));
        }
    }
    let how = How::Polar(Polar {
        members: polar,
        equal_spacing: Some(true),
        zero: None,
    });
    let c = part.complete(&stated, vec![group("holes", places.concat(), how)]);
    let rows: Vec<usize> = c.added.iter().map(|s| s.rows.len()).collect();
    assert_eq!(rows, [3, 3], "three radii and three gaps: {:?}", c.added);
    assert!(c.verdict.exactly_once(), "{:?}", c.verdict.repeats);
}

/// Holes unequally spaced are not equal because the callout says so.
#[test]
fn unequal_holes_are_not_equally_spaced() {
    let (mut part, places, polar) = disc(5, 10.0);
    part.p.quantities[polar[2].1].at += 1.0;
    let how = How::Polar(Polar {
        members: polar,
        equal_spacing: Some(true),
        zero: None,
    });
    let c = part.complete(&[], vec![group("holes", places.concat(), how)]);
    assert!(
        c.cannot[0]
            .why
            .ends_with("it is not so on the part: off by 1"),
        "{:?}",
        c.cannot
    );
}

/// A slanted wall from (0, 10) to (30, 25): two of its run, its rise and its
/// angle fix it; the third is once too often.
#[test]
fn a_slanted_wall_takes_two_facts_of_three() {
    let mut part = Part::new();
    let x = part.add(Kind::SlantEnd, 0, 30.0, "the slant's end");
    let y0 = part.add(Kind::SlantEnd, 1, 10.0, "the slant's start");
    let y1 = part.add(Kind::SlantEnd, 1, 25.0, "the slant's end");
    let lean = part.size(Kind::Lean, 26.565, "the lean of the slant", false);
    let o = part.origin;
    part.p.links.push(Link {
        name: "the slant".to_string(),
        forms: vec![
            vec![(x, 1), (o[0], -1)],
            vec![(y1, 1), (y0, -1)],
            vec![(lean, 1)],
        ],
        needs: 2,
    });
    let start = length("10", y0, o[1]);
    let run = length("30", x, o[0]);
    let rise = length("15", y1, y0);
    let angle = say("26.6 deg", vec![Row::fixed(Says::Angle, lean)]);
    for two in [[&run, &rise], [&run, &angle], [&angle, &rise]] {
        let v = part.assess(&[start.clone(), two[0].clone(), two[1].clone()]);
        assert!(v.exactly_once(), "{} {}: {v:?}", two[0].name, two[1].name);
    }
    let v = part.assess(&[start.clone(), run.clone(), rise.clone(), angle]);
    assert_eq!(v.repeats.len(), 1);
    assert_eq!(v.repeats[0].words, "26.6 deg is already given by 30, 15");
    let v = part.assess(&[start, run]);
    assert_eq!(
        words(&v),
        vec!["the slant's end at Y 25 is fixed by nothing"]
    );
}

/// A part with nothing square has no coordinate to be free, and is not
/// located for that.
#[test]
fn a_part_with_nothing_square_is_not_called_complete() {
    let part = Part {
        p: Problem {
            unplaced: vec![Unplaced {
                face: 4,
                why: "it leans to all three axes".to_string(),
            }],
            ..Problem::default()
        },
        origin: [0; 3],
    };
    let v = part.assess(&[]);
    assert!(v.free.is_empty());
    assert!(!v.all_located() && !v.exactly_once());
}

/// The same answer, word for word, on every run.
#[test]
fn the_same_part_gives_the_same_answer() {
    let (part, places, polar) = disc(8, 22.5);
    let how = || {
        How::Polar(Polar {
            members: polar.clone(),
            equal_spacing: Some(true),
            zero: None,
        })
    };
    let once = format!(
        "{:?}",
        part.complete(&[], vec![group("h", places.concat(), how())])
    );
    for _ in 0..5 {
        let again = part.complete(&[], vec![group("h", places.concat(), how())]);
        assert_eq!(format!("{again:?}"), once);
    }
}

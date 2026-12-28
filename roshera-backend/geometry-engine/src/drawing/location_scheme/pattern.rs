//! A polar pattern's unknowns: each member's radius and angle about a centre,
//! and what ties them to the member's place on the two axes.

use super::verdict::{Basis, Kind, Link, Problem, Quantity, Row, Says, Statement};

/// One member of a polar pattern, as the part has it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Member {
    pub(crate) name: String,
    pub(crate) faces: Vec<u32>,
    /// Its place on the pattern's two axes.
    pub(crate) at: [f64; 2],
    /// The quantities that already stand for that place, where there are any.
    pub(crate) place: [Option<usize>; 2],
}

/// The plane a pattern lies in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Round {
    /// The two axes: angles turn from the first.
    pub(crate) axes: [usize; 2],
    /// The centre's coordinate on each, as quantities.
    pub(crate) centre: [usize; 2],
    /// Do angles run from the first axis towards the second (the way the
    /// sheet prints them, [`crate::drawing::round_part`]), or away from it?
    pub(crate) towards_second: bool,
    /// The direction angles are measured from, in degrees from the first axis.
    pub(crate) from_degrees: f64,
}

fn push(problem: &mut Problem, quantity: Quantity) -> usize {
    problem.quantities.push(quantity);
    problem.quantities.len() - 1
}

fn picture(name: String, terms: Vec<(usize, i64)>, basis: Basis) -> Statement {
    Statement {
        name,
        basis,
        rows: vec![Row {
            says: Says::Distance,
            terms,
            shown: true,
            comes_to: None,
        }],
    }
}

/// Add the radius and the angle of each member to `problem`; returned in the
/// members' order.
///
/// A member keeps a coordinate of its own on each axis, tied to the feature
/// line it is drawn on ([`Basis::InLine`]). Off the centre lines any two of
/// its two offsets, its radius and its angle give the others. ON a centre
/// line they do not -- there the offset along the line and the radius are one
/// number, and say nothing about the angle -- so the two are tied by a row,
/// and the angle is what the picture shows.
pub(crate) fn add_members(
    problem: &mut Problem,
    round: Round,
    members: &[Member],
) -> Vec<(usize, usize)> {
    let at = |p: &Problem, q: usize| p.quantities.get(q).map_or(0.0, |q| q.at);
    let mut out = Vec::with_capacity(members.len());
    for m in members {
        let mut place = [0; 2];
        let mut own = [0; 2];
        for i in 0..2 {
            let new = |kind, required| Quantity {
                kind,
                axis: Some(round.axes[i]),
                at: m.at[i],
                name: m.name.clone(),
                faces: m.faces.clone(),
                required,
                serves: Vec::new(),
            };
            place[i] = match m.place[i] {
                Some(q) => q,
                None => push(problem, new(Kind::Axis, true)),
            };
            own[i] = push(problem, new(Kind::Middle, false));
            problem.given.push(picture(
                format!("{} in line", m.name),
                vec![(own[i], 1), (place[i], -1)],
                Basis::InLine(place[i]),
            ));
        }
        let off = [0, 1].map(|i| m.at[i] - at(problem, round.centre[i]));
        let across = if round.towards_second {
            off[1]
        } else {
            -off[1]
        };
        let mut degrees =
            (across.atan2(off[0]).to_degrees() - round.from_degrees).rem_euclid(360.0);
        // A hair below that direction is on it.
        if 360.0 - degrees <= problem.angle_tol {
            degrees -= 360.0;
        }
        let polar = |kind, at, what: &str| Quantity {
            kind,
            axis: None,
            at,
            name: format!("the {what} of {}", m.name),
            faces: m.faces.clone(),
            required: false,
            serves: place.to_vec(),
        };
        let radius = push(
            problem,
            polar(Kind::Radius, off[0].hypot(off[1]), "pitch radius"),
        );
        let angle = push(problem, polar(Kind::Angle, degrees, "angle"));

        let form = |i: usize| vec![(own[i], 1), (round.centre[i], -1)];
        // On a centre line when it shares the centre's own coordinate: the
        // part's stations decide that, not a second tolerance here.
        let on_line = [0, 1].map(|i| place[i] == round.centre[i]);
        if on_line == [false, false] {
            problem.links.push(Link {
                name: format!("{} on its circle", m.name),
                forms: vec![vec![(radius, 1)], vec![(angle, 1)], form(0), form(1)],
                needs: 2,
            });
        } else {
            let said = format!("{} on the centre line", m.name);
            for i in 0..2 {
                if !on_line[i] {
                    let sign = if off[i] < 0.0 { 1 } else { -1 };
                    let mut terms = form(i);
                    terms.push((radius, sign));
                    problem
                        .given
                        .push(picture(said.clone(), terms, Basis::Picture));
                }
            }
            if on_line == [true, true] {
                let at_centre = vec![(radius, 1)];
                problem
                    .given
                    .push(picture(said.clone(), at_centre, Basis::Picture));
            }
            problem
                .given
                .push(picture(said, vec![(angle, 1)], Basis::Picture));
        }
        out.push((radius, angle));
    }
    out
}

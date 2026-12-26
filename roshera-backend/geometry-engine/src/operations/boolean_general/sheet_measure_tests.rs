//! Pieces of a freeform face measured against their integrals worked by hand.

// Reason: test code -- panicking (unwrap/expect/assert) is the failure signal.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::math::Vector3;
use crate::operations::boolean_general::sheet_draw::tests::{patch, spline, split, Halves};
use crate::primitives::surface::GeneralNurbsSurface;

/// `z = 0.02 x² + 0.01 y²` over `|x|, |y| <= 10`, cut at `x = -4`.
fn halves(mirrored: bool) -> Halves {
    split(
        &patch(0.02, 0.01),
        Vector3::X,
        -4.0,
        mirrored,
        Vector3::ZERO,
        0.0,
    )
}

fn shares(h: &Halves, reversed: bool, region: &Region) -> Result<(f64, f64), GeneralBooleanError> {
    let surface = GeneralNurbsSurface {
        nurbs: spline(0.02, 0.01),
    };
    let cut = Cut {
        face: 7,
        surface: &surface,
        reversed,
        shapes: &h.shapes,
        points: &h.points,
    };
    Ok(measure_region(&cut, region, Point3::ZERO, 30.0)?.about(Point3::ZERO))
}

/// With `n dA = (-0.04 x, -0.02 y, 1) dx dy` a piece's share about the origin
/// is `-1/3` of the integral of `z` over it: `-(124.8 + 40)/3` left of the cut
/// and `-(141.8667 + 93.3333)/3` right of it.
#[test]
fn each_half_adds_its_own_integral_from_either_side() {
    for (mirrored, sign) in [(false, -1.0), (true, 1.0)] {
        let h = halves(mirrored);
        let mut got: Vec<f64> = h
            .regions
            .iter()
            .map(|r| sign * shares(&h, mirrored, r).unwrap().1)
            .collect();
        got.sort_by(f64::total_cmp);
        let want = [164.8 / 3.0, (425.6 / 3.0 + 280.0 / 3.0) / 3.0];
        assert_eq!(got.len(), 2);
        for (g, w) in got.iter().zip(want) {
            assert!(
                (g - w).abs() < 1e-8,
                "mirrored {mirrored}: {got:?}, not {want:?}"
            );
        }
    }
}

/// A region whose loop runs the wrong way round is not measured as if it did
/// not, whichever way the face looks.
#[test]
fn a_region_the_wrong_way_round_is_refused() {
    for mirrored in [false, true] {
        let h = halves(mirrored);
        let mut region = h.regions[0].clone();
        for l in &mut region {
            l.reverse();
            l.iter_mut().for_each(|x| *x = x.reversed());
        }
        let why = shares(&h, mirrored, &region).unwrap_err().to_string();
        assert!(why.contains("outside its own loop"), "{mirrored}: {why}");
    }
}

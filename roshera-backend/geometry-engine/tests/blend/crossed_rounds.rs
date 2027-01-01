// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Two edges at a corner of a pocket's rim or of a boss's foot, blended one call
//! after the other: the second blend comes to the end of the first round, whose arc
//! there bends the other way, runs straight on and is cut back by it.
//!
//! At a distance `t` from the flat face a blend reaches so far from its wall, and
//! what the second one adds there is a slanted strip that ends where the first one
//! does; its area is summed over `t`.

use super::bent_rims::simpson;
use super::changing_round::volume;
use super::joined_blends::{blend, level, outline, prism, HEIGHT};
use super::mixed_corner::{boxed, options};
use geometry_engine::math::Vector3;
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::fillet::{
    fillet_edges, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::operations::mixed_corner::MixedCornerShape;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;

const LOW: f64 = 8.0;
const LONG: f64 = 12.0;

/// How far from its wall a blend is, `t` from the flat face.
fn reach(size: f64, round: bool, t: f64) -> f64 {
    if round {
        size - (t * (2.0 * size - t)).max(0.0).sqrt()
    } else {
        (size - t).max(0.0)
    }
}

/// A block with a four-cornered hole through it (or a boss of that shape on it), the
/// side along x and the one that goes from its start `lean` over.
struct Corner {
    model: BRepModel,
    solid: SolidId,
    lean: f64,
    hole: bool,
}

impl Corner {
    fn new(hole: bool, lean: f64) -> Self {
        let mut model = BRepModel::new();
        let high = LOW + LONG;
        let shape = outline(
            &[[LOW, LOW], [24.0, LOW], [24.0, high], [LOW + lean, high]],
            &[0.0; 4],
        );
        let solid = if hole {
            let block = outline(
                &[[0.0, 0.0], [32.0, 0.0], [32.0, 28.0], [0.0, 28.0]],
                &[0.0; 4],
            );
            prism(&mut model, &block, Some(&shape))
        } else {
            let boss = prism(&mut model, &shape, None);
            let under = boxed(&mut model, [0.0, 0.0, -5.0], [32.0, 28.0, 0.0]);
            let options = BooleanOptions::default();
            boolean_operation(&mut model, under, boss, BooleanOp::Union, options).unwrap()
        };
        Self {
            model,
            solid,
            lean,
            hole,
        }
    }

    fn flat(&self) -> f64 {
        if self.hole {
            HEIGHT
        } else {
            0.0
        }
    }

    fn along_x(&self) -> Vec<EdgeId> {
        let on = |p: Vector3| (p.y - LOW).abs() < 1e-9 && p.x > LOW - 1e-6 && p.x < 24.0 + 1e-6;
        level(&self.model, self.solid, self.flat(), &on)
    }

    fn leaning(&self) -> Vec<EdgeId> {
        let on = |p: Vector3| {
            let y = p.y - LOW;
            (p.x - LOW - self.lean * y / LONG).abs() < 1e-9 && (-4.0..LONG + 1e-6).contains(&y)
        };
        level(&self.model, self.solid, self.flat(), &on)
    }

    /// What the second blend is to add to or take from the solid.
    fn second(&self, first: f64, size: f64, round: bool) -> f64 {
        let slant = self.lean.hypot(LONG) / LONG;
        simpson(800, 0.0, 1.0, |s| {
            let t = size * s * s;
            let long = LONG + reach(first, true, t);
            long * reach(size, round, t) * slant * 2.0 * size * s
        })
    }

    fn check(&mut self, first: f64, size: f64, round: bool) {
        let what = format!(
            "hole {}, lean {}, {first} then {size}, round {round}",
            self.hole, self.lean
        );
        let edges = self.along_x();
        assert_eq!(edges.len(), 1, "{what}");
        blend(&mut self.model, self.solid, edges, first, true).unwrap();
        let before = volume(&mut self.model, self.solid);
        let edges = self.leaning();
        assert_eq!(edges.len(), 1, "{what}");
        blend(&mut self.model, self.solid, edges, size, round)
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        let way = if self.hole { -1.0 } else { 1.0 };
        let want = before + way * self.second(first, size, round);
        let got = volume(&mut self.model, self.solid);
        assert!(
            (got - want).abs() < 1e-8 * want,
            "{what}: {got} mm3, not {want}, off by {:e}",
            got - want
        );
        let c = self.model.certify_solid(self.solid);
        assert!(c.is_sound(), "{what}: {c:?}");
    }
}

#[test]
fn a_smaller_round_comes_to_the_end_of_an_earlier_one() {
    for hole in [true, false] {
        Corner::new(hole, 0.0).check(1.8, 1.1, true);
    }
}

/// Nothing is left of the arc the earlier round ended in.
#[test]
fn a_round_as_large_as_the_earlier_one() {
    for hole in [true, false] {
        for second in [0.9, 0.9 * (1.0 - 1e-6)] {
            Corner::new(hole, 0.0).check(0.9, second, true);
        }
    }
}

#[test]
fn a_bevel_comes_to_the_end_of_an_earlier_round() {
    for hole in [true, false] {
        for second in [1.0, 1.8] {
            Corner::new(hole, 0.0).check(1.8, second, false);
        }
    }
}

/// The arc is a piece of an ellipse there.
#[test]
fn at_a_corner_that_is_not_square() {
    for lean in [4.0, -3.0] {
        for hole in [true, false] {
            Corner::new(hole, lean).check(1.6, 1.0, true);
            Corner::new(hole, lean).check(1.6, 1.0, false);
        }
    }
}

/// Past the earlier round there is nothing to be cut back by, and the size that fits
/// is said.
#[test]
fn a_round_larger_than_the_earlier_one_is_told_what_fits() {
    let mut c = Corner::new(true, 0.0);
    let edges = c.along_x();
    blend(&mut c.model, c.solid, edges, 1.2, true).unwrap();
    let before = volume(&mut c.model, c.solid);
    let edges = c.leaning();
    let no = blend(&mut c.model, c.solid, edges, 1.5, true).unwrap_err();
    assert!(no.to_string().contains("1.2000"), "{no}");
    assert_eq!(volume(&mut c.model, c.solid), before);
}

/// A fillet recorded before corners of both kinds were made is refused as it was.
#[test]
fn an_older_fillet_is_still_refused_there() {
    let mut c = Corner::new(true, 0.0);
    let edges = c.along_x();
    blend(&mut c.model, c.solid, edges, 1.8, true).unwrap();
    let edges = c.leaning();
    let old = FilletOptions {
        propagation: PropagationMode::Tangent,
        ..options(FilletType::Constant(1.0), MixedCornerShape::Refuse)
    };
    assert!(fillet_edges(&mut c.model, c.solid, edges, old).is_err());
}

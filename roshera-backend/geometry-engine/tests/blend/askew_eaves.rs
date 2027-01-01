// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! An eave whose round comes to the roof's own rounded rim partway along: its foot goes over
//! from the underside onto that round, or is on it all along, and past the wall's ends the
//! blend is cut off by the walls round the corner.

use super::changing_round::volume;
use super::mixed_corner::{edges_of, options, HOLLOW};
use super::rim_rides::{block, combined};
use geometry_engine::math::{Matrix4, Vector3};
use geometry_engine::operations::boolean::BooleanOp;
use geometry_engine::operations::fillet::{fillet_edges, FilletType};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;

const UNDER: f64 = 3.0;
const EAVE: f64 = 0.8;
const RIM: f64 = 0.5;

/// A house under a roof 12 by 16 by 3 whose two long lower edges are rounded, turned by
/// `tilt` about the x axis at `UNDER`; the walls cross that height at `corners`, clockwise
/// from above, and lean out by `lean`, in degrees. The first wall is the one by the rim.
struct House {
    tilt: f64,
    corners: [[f64; 2]; 4],
    lean: [f64; 4],
    /// The volume and the area with its eave rounded, by slices and by the divergence
    /// theorem.
    whole: [f64; 2],
}

/// The corners of a house `6` wide on the wall from `a` to `b`.
fn askew(a: [f64; 2], b: [f64; 2]) -> [[f64; 2]; 4] {
    let (x, y) = (b[0] - a[0], b[1] - a[1]);
    let long = x.hypot(y);
    let off = [6.0 * y / long, -6.0 * x / long];
    [
        a,
        b,
        [b[0] + off[0], b[1] + off[1]],
        [a[0] + off[0], a[1] + off[1]],
    ]
}

fn houses() -> [House; 4] {
    let near = askew([-4.4, -3.0], [-5.2, 3.0]);
    let beside = askew([-5.2, -3.0], [-5.2, 3.0]);
    [
        House {
            tilt: 0.0,
            corners: near,
            lean: [0.0; 4],
            whole: [683.9985425932198, 615.4897700896294],
        },
        House {
            tilt: 0.0,
            corners: beside,
            lean: [0.0; 4],
            whole: [682.7891619697821, 615.5472499146073],
        },
        House {
            tilt: 5.5,
            corners: near,
            lean: [4.0, -4.0, 4.0, -4.0],
            whole: [685.4047689810909, 615.9446478465101],
        },
        House {
            tilt: 5.5,
            corners: beside,
            lean: [-4.0, 0.0, 0.0, 0.0],
            whole: [680.8569011607412, 613.7066795094071],
        },
    ]
}

impl House {
    /// The same seen in a mirror across the y axis: its eave goes the other way.
    fn mirrored(self) -> Self {
        let [a, b, c, d] = self.corners.map(|[x, y]| [x, -y]);
        let [near, next, far, last] = self.lean;
        House {
            tilt: -self.tilt,
            corners: [b, a, d, c],
            lean: [near, last, far, next],
            whole: self.whole,
        }
    }

    fn build(&self, m: &mut BRepModel) -> SolidId {
        let place = |m: &mut BRepModel, s: SolidId, by: Matrix4| {
            transform_solid(m, s, by, TransformOptions::default()).unwrap();
        };
        let raised = |by: Matrix4| {
            Matrix4::translation(0.0, 0.0, UNDER) * by * Matrix4::translation(0.0, 0.0, -UNDER)
        };
        let mut house = block(m, [-15.0, -15.0, 0.0], [30.0, 30.0, 4.5]);
        for (i, lean) in self.lean.iter().enumerate() {
            let ([x0, y0], [x1, y1]) = (self.corners[i], self.corners[(i + 1) % 4]);
            // To the left of the way the wall goes, and up by its lean.
            let out = (x1 - x0).atan2(y0 - y1);
            let beyond = block(m, [0.0, -30.0, -30.0], [60.0, 60.0, 60.0]);
            let turned = Matrix4::rotation_z(out) * Matrix4::rotation_y(-lean.to_radians());
            place(m, beyond, Matrix4::translation(x0, y0, UNDER) * turned);
            house = combined(m, house, beyond, BooleanOp::Difference);
        }
        let roof = block(m, [-6.0, -8.0, UNDER], [12.0, 16.0, 3.0]);
        let low: Vec<EdgeId> = edges_of(m, roof)
            .into_keys()
            .filter(|e| {
                let e = m.edges.get(*e).unwrap();
                let p = e.evaluate(0.5, &m.curves).unwrap();
                p.y.abs() < 1e-9 && (p.z - UNDER).abs() < 1e-9
            })
            .collect();
        assert_eq!(low.len(), 2);
        fillet_edges(m, roof, low, options(FilletType::Constant(RIM), HOLLOW)).unwrap();
        place(m, roof, raised(Matrix4::rotation_x(self.tilt.to_radians())));
        combined(m, roof, house, BooleanOp::Union)
    }

    /// The top edge of its first wall.
    fn eave(&self, m: &BRepModel, s: SolidId) -> EdgeId {
        let turn = self.tilt.to_radians().tan();
        let [a, b] = [self.corners[0], self.corners[1]];
        let middle = Vector3::new(0.5 * (a[0] + b[0]), 0.0, UNDER);
        let under = |p: Vector3| (p.z - UNDER - turn * p.y).abs() < 1e-7;
        let off = |e: EdgeId| {
            let e = m.edges.get(e).unwrap();
            let ends = [0.0, 1.0].map(|t| e.evaluate(t, &m.curves).unwrap());
            let on = ends.into_iter().all(under);
            let p = e.evaluate(0.5, &m.curves).unwrap();
            if on && (ends[0] - ends[1]).magnitude() < 10.0 {
                p.distance(&middle)
            } else {
                f64::INFINITY
            }
        };
        let all = edges_of(m, s).into_keys();
        all.min_by(|a, b| off(*a).total_cmp(&off(*b))).unwrap()
    }
}

#[test]
fn an_eave_askew_over_a_rounded_rim() {
    for (i, house) in houses().into_iter().enumerate() {
        eave_rounded(&house, &format!("house {i}"));
    }
}

#[test]
fn and_the_same_in_a_mirror() {
    for (i, house) in houses().into_iter().enumerate() {
        eave_rounded(&house.mirrored(), &format!("mirrored house {i}"));
    }
}

fn eave_rounded(house: &House, what: &str) {
    let mut m = BRepModel::new();
    let s = house.build(&mut m);
    let eave = house.eave(&m, s);
    let made = fillet_edges(
        &mut m,
        s,
        vec![eave],
        options(FilletType::Constant(EAVE), HOLLOW),
    );
    made.unwrap_or_else(|e| panic!("{what}: {e}"));
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{what}: {c:?}");
    let got = [
        volume(&mut m, s),
        m.calculate_solid_surface_area(s).unwrap(),
    ];
    for (got, want) in got.into_iter().zip(house.whole) {
        assert!((got - want).abs() < 1e-5, "{what}: {got} for {want}");
    }
}

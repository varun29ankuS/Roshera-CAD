// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Rounds and bevels round a closed rim whose faces are not turned about one axis.
//!
//! What a round fills or takes is worked out here by the tube formula along the ball's
//! own way, an ellipse level with the plate for a leaning post: at each place of it the
//! section square to it, by the ray from the ball's centre to the nearer of the two
//! faces, and further out by as much as the way bends.

use super::changing_round::volume;
use super::coaxial_rims::{edges_of as section_of, Piece};
use super::mixed_corner::{edges_of, options, HOLLOW};
use super::rim_rides::{block, combined};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::fillet::{
    fillet_edges, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::operations::revolve::revolve_profile_regions_strict;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::tessellation::{tessellate_solid, TessellationParams};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// The plate's top is level at nothing, and the post's axis goes through the origin.
#[derive(Clone, Copy, Debug)]
struct Post {
    radius: f64,
    lean: f64,
}

impl Post {
    fn axis(self) -> Vector3 {
        Vector3::new(self.lean.sin(), 0.0, self.lean.cos())
    }

    /// Where along `p + t way`, `t > 0`, the post's wall is: into it and out of it.
    fn wall(self, p: Point3, way: Vector3) -> Option<[f64; 2]> {
        let off = |v: Vector3| v - self.axis() * v.dot(&self.axis());
        let (d, w) = (off(p - Point3::ORIGIN), off(way));
        let (a, b) = (w.dot(&w), d.dot(&w));
        let root = b * b - a * (d.dot(&d) - self.radius * self.radius);
        (root >= 0.0).then(|| [(-b - root.sqrt()) / a, (-b + root.sqrt()) / a])
    }

    /// Of a section all along the way level at `high`, `far` out from the post's wall:
    /// `of` gives the point, the way out and the way up there, and how much it bends.
    fn along(self, high: f64, far: f64, of: impl Fn(Point3, Vector3, f64) -> f64) -> f64 {
        const PLACES: u32 = 256;
        let (b, a) = (self.radius + far, (self.radius + far) / self.lean.cos());
        let middle = high * self.lean.tan();
        let each = (0..PLACES).map(|i| {
            let (s, c) = (TAU * f64::from(i) / f64::from(PLACES)).sin_cos();
            let speed = (a * s).hypot(b * c);
            let out = Vector3::new(b * c, a * s, 0.0) / speed;
            let at = Point3::new(middle + a * c, b * s, high);
            of(at, out, a * b / speed.powi(3)) * speed
        });
        each.sum::<f64>() * TAU / f64::from(PLACES)
    }

    /// What a ball of `r` leaves in the corner outside the post, over the plate, for
    /// `side` 1; or inside of it, under the plate's top, for -1.
    fn round(self, r: f64, side: f64) -> f64 {
        const RAYS: u32 = 4000;
        self.along(side * r, side * r, |centre, out, bend| {
            let up = Vector3::Z;
            // From the plate's foot round to the post's, the way past the corner.
            let normal = centre - Point3::new(centre.z * self.lean.tan(), 0.0, centre.z);
            let axis = self.axis();
            let off = normal - axis * normal.dot(&axis);
            let to_post = off * (-side / off.magnitude());
            let corner = -out * side;
            let turn = to_post.dot(&up).atan2(to_post.dot(&corner));
            let turn = if side > 0.0 { turn } else { -turn };
            let from = -std::f64::consts::FRAC_PI_2;
            let step = (turn - from) / f64::from(RAYS);
            let mut sum = 0.0;
            for i in 0..RAYS {
                let angle = from + (f64::from(i) + 0.5) * step;
                let ray = corner * angle.cos() + up * (side * angle.sin());
                let down = -centre.z / ray.z;
                let plate = if down > 0.0 { down } else { f64::INFINITY };
                let post = self.wall(centre, ray).map_or(f64::INFINITY, |[into, out]| {
                    if side > 0.0 && into > 0.0 {
                        into
                    } else if side < 0.0 {
                        out
                    } else {
                        f64::INFINITY
                    }
                });
                let far = plate.min(post);
                let lever = ray.dot(&out) * bend;
                sum += (0.5 * (far * far - r * r) + lever * (far.powi(3) - r.powi(3)) / 3.0) * step;
            }
            sum
        })
    }

    /// What a flat leaves in the corner outside the post, over the plate, `on_plate` and
    /// `on_post` back from the rim.
    fn bevel(self, on_plate: f64, on_post: f64) -> f64 {
        const RAYS: u32 = 4000;
        self.along(0.0, 0.0, |rim, out, bend| {
            // The place on the post so far off, square across the rim.
            let at = |angle: f64| out * angle.cos() + Vector3::Z * angle.sin();
            let off = |angle: f64| {
                let p = rim + at(angle) * on_post - Point3::ORIGIN;
                (p - self.axis() * p.dot(&self.axis())).magnitude() - self.radius
            };
            let (mut low, mut high) = (0.0, std::f64::consts::PI);
            for _ in 0..80 {
                let middle = 0.5 * (low + high);
                if off(middle) > 0.0 {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            let turn = low;
            let step = turn / f64::from(RAYS);
            let mut sum = 0.0;
            for i in 0..RAYS {
                let angle = (f64::from(i) + 0.5) * step;
                let ray = at(angle);
                // The post may come in between, where it bulges past the straight way.
                let from = self.wall(rim, ray).map_or(0.0, |[_, out]| out.max(0.0));
                let to = on_plate * on_post * turn.sin()
                    / (on_plate * angle.sin() + on_post * (turn - angle).sin());
                let lever = ray.dot(&out) * bend;
                sum += (0.5 * (to * to - from * from) + lever * (to.powi(3) - from.powi(3)) / 3.0)
                    * step;
            }
            sum
        })
    }
}

/// The post on the plate, or its hole in it, and the rim of the two level at nothing.
fn standing(m: &mut BRepModel, post: Post, op: BooleanOp) -> (SolidId, EdgeId) {
    let plate = block(m, [-15.0, -12.0, -10.0], [30.0, 24.0, 10.0]);
    let (low, long) = if op == BooleanOp::Union {
        (-5.0, 17.0)
    } else {
        (-18.0, 36.0)
    };
    let from = Point3::ORIGIN + post.axis() * low;
    let made = TopologyBuilder::new(m).create_cylinder_3d(from, post.axis(), post.radius, long);
    let GeometryId::Solid(rod) = made.unwrap() else {
        panic!("a rod is a solid")
    };
    let s = combined(m, plate, rod, op);
    let level = |e: &EdgeId| {
        let e = m.edges.get(*e).unwrap();
        (0..8).all(|i| {
            let p = e.evaluate(f64::from(i) / 8.0, &m.curves).unwrap();
            p.z.abs() < 1e-9 && p.x.hypot(p.y) < 2.0 * post.radius
        })
    };
    let found: Vec<EdgeId> = edges_of(m, s).into_keys().filter(level).collect();
    assert_eq!(found.len(), 1);
    (s, found[0])
}

const POSTS: [Post; 3] = [
    Post {
        radius: 3.0,
        lean: 0.2,
    },
    Post {
        radius: 3.0,
        lean: 0.6,
    },
    Post {
        radius: 5.0,
        lean: -0.35,
    },
];

#[test]
fn the_foot_of_a_leaning_post_is_rounded() {
    for post in POSTS {
        for r in [0.5, 1.5] {
            let mut m = BRepModel::new();
            let (s, rim) = standing(&mut m, post, BooleanOp::Union);
            let before = volume(&m, s);
            let asked = options(FilletType::Constant(r), HOLLOW);
            let made = fillet_edges(&mut m, s, vec![rim], asked);
            made.unwrap_or_else(|e| panic!("{post:?} {r}: {e}"));
            let c = m.certify_solid(s);
            assert!(c.is_sound(), "{post:?} {r}: {c:?}");
            let (got, want) = (volume(&m, s) - before, post.round(r, 1.0));
            assert!(
                (got - want).abs() < 2e-5 * want,
                "{post:?} {r}: {got} {want}"
            );
        }
    }
}

#[test]
fn the_mouth_of_a_leaning_hole_is_rounded() {
    for post in POSTS {
        for r in [0.4, 1.0] {
            let mut m = BRepModel::new();
            // The hole's wall is hollow: the ball rolls outside of it, under the top.
            let (s, rim) = standing(&mut m, post, BooleanOp::Difference);
            let before = volume(&m, s);
            let asked = options(FilletType::Constant(r), HOLLOW);
            let made = fillet_edges(&mut m, s, vec![rim], asked);
            made.unwrap_or_else(|e| panic!("{post:?} {r}: {e}"));
            let c = m.certify_solid(s);
            assert!(c.is_sound(), "{post:?} {r}: {c:?}");
            // Upside down it is a post leaning as much, on a plate.
            let (got, want) = (before - volume(&m, s), post.round(r, 1.0));
            assert!(
                (got - want).abs() < 2e-5 * want,
                "{post:?} {r}: {got} {want}"
            );
        }
    }
}

/// The slant end of a rod: what stands of a leaning post under the plate's top.
#[test]
fn the_slant_end_of_a_rod_is_rounded() {
    for post in POSTS {
        for r in [0.4, 1.0] {
            let mut m = BRepModel::new();
            let plate = block(&mut m, [-15.0, -12.0, -10.0], [30.0, 24.0, 10.0]);
            let from = Point3::ORIGIN - post.axis() * 20.0;
            let made = TopologyBuilder::new(&mut m).create_cylinder_3d(
                from,
                post.axis(),
                post.radius,
                40.0,
            );
            let GeometryId::Solid(rod) = made.unwrap() else {
                panic!("a rod is a solid")
            };
            let s = combined(&mut m, plate, rod, BooleanOp::Intersection);
            let level = |e: &EdgeId| {
                let e = m.edges.get(*e).unwrap();
                (0..8).all(|i| {
                    let p = e.evaluate(f64::from(i) / 8.0, &m.curves).unwrap();
                    p.z.abs() < 1e-9
                })
            };
            let found: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(level).collect();
            assert_eq!(found.len(), 1);
            let before = volume(&m, s);
            let asked = options(FilletType::Constant(r), HOLLOW);
            let made = fillet_edges(&mut m, s, found, asked);
            made.unwrap_or_else(|e| panic!("{post:?} {r}: {e}"));
            let c = m.certify_solid(s);
            assert!(c.is_sound(), "{post:?} {r}: {c:?}");
            let (got, want) = (before - volume(&m, s), post.round(r, -1.0));
            assert!(
                (got - want).abs() < 2e-5 * want,
                "{post:?} {r}: {got} {want}"
            );
        }
    }
}

/// The end of a rod cut at 60° is an ellipse that bends tightest by half the rod's radius:
/// a bevel wider than that by a hair folds over there, over less than any two places it is
/// worked out at are apart.
#[test]
fn a_bevel_a_hair_wider_than_the_rim_bends_is_refused() {
    const RADIUS: f64 = 4.0;
    let way = Vector3::new(0.75_f64.sqrt(), 0.0, 0.5);
    for (size, fits) in [(1.0 - 1e-3, true), (1.0 + 1e-5, false)] {
        let mut m = BRepModel::new();
        let plate = block(&mut m, [-40.0, -12.0, -10.0], [80.0, 24.0, 10.0]);
        let from = Point3::ORIGIN - way * 40.0;
        let made = TopologyBuilder::new(&mut m).create_cylinder_3d(from, way, RADIUS, 80.0);
        let GeometryId::Solid(rod) = made.unwrap() else {
            panic!("a rod is a solid")
        };
        let s = combined(&mut m, plate, rod, BooleanOp::Intersection);
        let level = |e: &EdgeId| {
            let e = m.edges.get(*e).unwrap();
            let on = |t: f64| e.evaluate(t, &m.curves).unwrap().z.abs() < 1e-9;
            on(0.0) && on(0.3) && on(0.7)
        };
        let found: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(level).collect();
        assert_eq!(found.len(), 1);
        let before = volume(&m, s);
        let asked = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(0.5 * RADIUS * size),
            ..Default::default()
        };
        let made = chamfer_edges(&mut m, s, found, asked);
        assert_eq!(made.is_ok(), fits, "{size}: {made:?}");
        assert!(m.certify_solid(s).is_sound(), "{size}");
        assert_eq!(volume(&m, s) < before, fits, "{size}");
    }
}

/// Where a cross hole opens into a bore the bore's wall comes round to meet a wide bevel of
/// its mouth: with the bore's radius `R` and the hole's `r`, one `2·R·sin s` wide, where
/// `3·s` is a right angle less `asin(r / R)`, lies along that wall, and a wider one cuts it.
#[test]
fn a_bevel_that_would_cut_into_the_bore_it_opens_to_is_refused() {
    const BORE: f64 = 10.0;
    const HOLE: f64 = 2.0;
    let turned = (0.5 * std::f64::consts::PI - (HOLE / BORE).asin()) / 3.0;
    let most = 2.0 * BORE * turned.sin();
    for (size, fits) in [(0.99 * most, true), (1.01 * most, false)] {
        let mut m = BRepModel::new();
        let rod = |m: &mut BRepModel, from: Point3, way: Vector3, radius: f64, long: f64| {
            let made = TopologyBuilder::new(m).create_cylinder_3d(from, way, radius, long);
            let GeometryId::Solid(s) = made.unwrap() else {
                panic!("a rod is a solid")
            };
            s
        };
        let whole = block(&mut m, [-40.0, -40.0, -39.0], [80.0, 80.0, 80.0]);
        let bore = rod(
            &mut m,
            Point3::new(-50.0, 0.0, 0.0),
            Vector3::X,
            BORE,
            100.0,
        );
        let bored = combined(&mut m, whole, bore, BooleanOp::Difference);
        let hole = rod(&mut m, Point3::ORIGIN, Vector3::Z, HOLE, 50.0);
        let s = combined(&mut m, bored, hole, BooleanOp::Difference);
        let inner = |e: &EdgeId| {
            let e = m.edges.get(*e).unwrap();
            [0.0, 0.3, 0.7].iter().all(|t| {
                let p = e.evaluate(*t, &m.curves).unwrap();
                (p.x.hypot(p.y) - HOLE).abs() < 1e-6 && (p.y.hypot(p.z) - BORE).abs() < 1e-6
            })
        };
        let found: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(inner).collect();
        assert!(!found.is_empty());
        let before = volume(&m, s);
        let asked = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(size),
            ..Default::default()
        };
        let made = chamfer_edges(&mut m, s, found, asked);
        assert_eq!(made.is_ok(), fits, "{size}: {made:?}");
        assert!(m.certify_solid(s).is_sound(), "{size}");
        assert_eq!(volume(&m, s) < before, fits, "{size}");
    }
}

/// A round as large as the rod it ends leaves nothing of the end but a point.
#[test]
fn one_that_takes_the_whole_end_is_refused() {
    const BIG: f64 = 7.0;
    let mut m = BRepModel::new();
    let made =
        TopologyBuilder::new(&mut m).create_cylinder_3d(Point3::ORIGIN, Vector3::Z, BIG, 16.0);
    let GeometryId::Solid(s) = made.unwrap() else {
        panic!("a rod is a solid")
    };
    let top = |e: &EdgeId| {
        let e = m.edges.get(*e).unwrap();
        let on = |t: f64| (e.evaluate(t, &m.curves).unwrap().z - 16.0).abs() < 1e-9;
        on(0.0) && on(0.3) && on(0.7)
    };
    let found: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(top).collect();
    assert_eq!(found.len(), 1);
    let before = volume(&m, s);
    let asked = options(FilletType::Constant(BIG * (1.0 - 1e-7)), HOLLOW);
    fillet_edges(&mut m, s, found, asked).unwrap_err();
    assert_eq!(volume(&m, s), before);
}

#[test]
fn the_foot_of_a_leaning_post_is_bevelled() {
    for post in POSTS {
        for (on_plate, on_post) in [(1.0, 1.0), (1.4, 0.6)] {
            for plate_first in [true, false] {
                let mut m = BRepModel::new();
                let (s, rim) = standing(&mut m, post, BooleanOp::Union);
                let before = volume(&m, s);
                let is_first = |f: &u32| {
                    let id = m.faces.get(*f).unwrap().surface_id;
                    (m.surfaces.get(id).unwrap().type_name() == "Plane") == plate_first
                };
                let first = edges_of(&m, s)[&rim].iter().copied().find(is_first);
                let kind = match (on_plate == on_post, plate_first) {
                    (true, _) => ChamferType::EqualDistance(on_plate),
                    (_, true) => ChamferType::TwoDistances(on_plate, on_post),
                    (_, false) => ChamferType::TwoDistances(on_post, on_plate),
                };
                let asked = ChamferOptions {
                    chamfer_type: kind,
                    symmetric: on_plate == on_post,
                    first_faces: std::iter::once((rim, first.unwrap())).collect(),
                    ..Default::default()
                };
                let what = format!("{post:?} {on_plate} {on_post} {plate_first}");
                let made = chamfer_edges(&mut m, s, vec![rim], asked);
                made.unwrap_or_else(|e| panic!("{what}: {e}"));
                let c = m.certify_solid(s);
                assert!(c.is_sound(), "{what}: {c:?}");
                let (got, want) = (volume(&m, s) - before, post.bevel(on_plate, on_post));
                assert!((got - want).abs() < 2e-5 * want, "{what}: {got} {want}");
            }
        }
    }
}

/// A round that would go over the plate's side, or past the post's top, is refused, and the
/// part is as it was.
#[test]
fn one_with_no_room_is_refused() {
    let post = POSTS[0];
    let mut m = BRepModel::new();
    let (s, rim) = standing(&mut m, post, BooleanOp::Union);
    let before = volume(&m, s);
    let asked = options(FilletType::Constant(9.5), HOLLOW);
    let told = fillet_edges(&mut m, s, vec![rim], asked).unwrap_err();
    let told = told.to_string();
    assert_eq!(volume(&m, s), before);
    assert!(m.certify_solid(s).is_sound());
    // The largest it names is a hair too large, and just under that fits.
    let (_, largest) = told.split_once("just under ").expect("the largest");
    let largest: f64 = largest.trim().parse().expect("a radius");
    let fits = options(FilletType::Constant(0.999 * largest), HOLLOW);
    fillet_edges(&mut m, s, vec![rim], fits).unwrap_or_else(|e| panic!("{told}: {e}"));
    assert!(m.certify_solid(s).is_sound());
}

/// A thin hole square through a thick bar has two mouths between the same two faces: each
/// is rounded, and no two of the faces made have one name.
#[test]
fn both_mouths_of_a_cross_hole_are_rounded_and_told_apart() {
    round_both_mouths(false);
}

/// The default boolean leaves each mouth in four edges.
#[test]
fn both_mouths_of_a_cross_hole_in_pieces_are_rounded() {
    round_both_mouths(true);
}

fn round_both_mouths(in_pieces: bool) {
    const BAR: f64 = 6.0;
    const HOLE: f64 = 2.0;
    const R: f64 = 0.5;
    let mut m = BRepModel::new();
    let rod = |m: &mut BRepModel, way: Vector3, radius: f64, long: f64| {
        let from = Point3::ORIGIN - way * (0.5 * long);
        let made = TopologyBuilder::new(m).create_cylinder_3d(from, way, radius, long);
        let GeometryId::Solid(s) = made.unwrap() else {
            panic!("a rod is a solid")
        };
        s
    };
    let (bar, hole) = (
        rod(&mut m, Vector3::X, BAR, 30.0),
        rod(&mut m, Vector3::Z, HOLE, 20.0),
    );
    let op = BooleanOp::Difference;
    let s = if in_pieces {
        boolean_operation(&mut m, bar, hole, op, BooleanOptions::default()).unwrap()
    } else {
        combined(&mut m, bar, hole, op)
    };
    let before = volume(&m, s);
    let is_mouth = |e: &EdgeId| {
        let e = m.edges.get(*e).unwrap();
        (0..8).all(|i| {
            let p = e.evaluate(f64::from(i) / 8.0, &m.curves).unwrap();
            (p.x.hypot(p.y) - HOLE).abs() < 1e-6 && (p.y.hypot(p.z) - BAR).abs() < 1e-6
        })
    };
    let mouths: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(is_mouth).collect();
    assert_eq!(mouths.len(), if in_pieces { 8 } else { 2 });
    let asked = options(FilletType::Constant(R), HOLLOW);
    let made = fillet_edges(&mut m, s, mouths, asked).unwrap();
    assert!(m.certify_solid(s).is_sound());
    let names: std::collections::HashSet<_> = made.iter().map(|&f| m.face_pid(f)).collect();
    assert_eq!(names.len(), made.len());

    let want = 2.0 * cross_hole_mouth(BAR, HOLE, R);
    let got = before - volume(&m, s);
    assert!((got - want).abs() < 2e-5 * want, "{got} {want}");
}

/// What a ball of `r` takes off one mouth of a hole of radius `h` square through a bar of
/// radius `b`: by columns along the hole, each from the highest any ball of the way comes
/// there up to the bar, out to where the balls touch it.
fn cross_hole_mouth(b: f64, h: f64, r: f64) -> f64 {
    const TURNS: u32 = 200;
    const STEPS: u32 = 400;
    let quarter = std::f64::consts::FRAC_PI_2;
    let far = h + r;
    let stretched = b / (b - r);
    // The top of the ball at the angle `a` of the way.
    let ball = |x: f64, y: f64, a: f64| {
        let (s, c) = a.sin_cos();
        let flat = (x - far * c).powi(2) + (y - far * s).powi(2);
        let centre = ((b - r).powi(2) - (far * s).powi(2)).sqrt();
        centre + (r * r - flat).max(0.0).sqrt()
    };
    let mut sum = 0.0;
    for i in 0..TURNS {
        let turn = (f64::from(i) + 0.5) * quarter / f64::from(TURNS);
        // Where the ball that touches the bar at this angle stands.
        let (s, c) = (turn.sin() / stretched).atan2(turn.cos()).sin_cos();
        let long = far * c.hypot(stretched * s) - h;
        for j in 0..STEPS {
            // Closer together at the hole's wall, which the balls touch.
            let (sin, cos) = ((f64::from(j) + 0.5) * quarter / f64::from(STEPS)).sin_cos();
            let out = h + long * (1.0 - cos);
            let (x, y) = (out * turn.cos(), out * turn.sin());
            let wide = ((far * far + out * out - r * r) / (2.0 * far * out)).min(1.0);
            let (mut low, mut high) = (turn - wide.acos(), turn + wide.acos());
            for _ in 0..80 {
                let third = (high - low) / 3.0;
                if ball(x, y, low + third) < ball(x, y, high - third) {
                    low += third;
                } else {
                    high -= third;
                }
            }
            let open = (b * b - y * y).sqrt() - ball(x, y, 0.5 * (low + high));
            sum += open * out * long * sin;
        }
    }
    4.0 * sum * (quarter / f64::from(TURNS)) * (quarter / f64::from(STEPS))
}

/// Two rods of one radius square to each other and touching the plane x = 0 at the origin:
/// the edge where they cross dies out there, and again at x = twice their radius. `convex`
/// keeps what is outside both; the block ends square to the edge at half-way, or past both.
/// Where a rod's own seam ends on the edge, it is two.
fn crossed_rods(m: &mut BRepModel, convex: bool, both: bool) -> (SolidId, Vec<EdgeId>) {
    const A: f64 = 5.0;
    let long = if both { 16.0 } else { A };
    let rod = |m: &mut BRepModel, way: Vector3| {
        let from = Point3::new(A, 0.0, 0.0) - way * 30.0;
        let made = TopologyBuilder::new(m).create_cylinder_3d(from, way, A, 60.0);
        let GeometryId::Solid(s) = made.unwrap() else {
            panic!("a rod is a solid")
        };
        s
    };
    // What is outside both rods on the side y < 0, z > 0 of them.
    let beside = |m: &mut BRepModel| {
        let corner = block(m, [0.0, -12.0, 0.0], [long, 12.0, 12.0]);
        let (one, other) = (rod(m, Vector3::Z), rod(m, Vector3::Y));
        let less = combined(m, corner, one, BooleanOp::Difference);
        combined(m, less, other, BooleanOp::Difference)
    };
    let s = if convex {
        let slab = block(m, [-6.0, -12.0, -6.0], [6.0, 18.0, 18.0]);
        let corner = beside(m);
        combined(m, slab, corner, BooleanOp::Union)
    } else {
        let whole = block(m, [0.0, -12.0, -6.0], [long, 18.0, 18.0]);
        let corner = beside(m);
        combined(m, whole, corner, BooleanOp::Difference)
    };
    let crosses = |e: &EdgeId| {
        let e = m.edges.get(*e).unwrap();
        (1..8).all(|i| {
            let p = e.evaluate(f64::from(i) / 8.0, &m.curves).unwrap();
            (p.y + p.z).abs() < 1e-6 && ((p.x - A).hypot(p.y) - A).abs() < 1e-6
        })
    };
    let found: Vec<EdgeId> = edges_of(m, s).into_keys().filter(crosses).collect();
    assert!(found.len() == 1 || both && found.len() == 2, "{found:?}");
    (s, found)
}

/// What a ball of `r` leaves between the two rods of [`crossed_rods`], over half the way:
/// its centre goes along an ellipse where rods wider by `r` cross.
///
/// By the middles of its pieces, whose error goes with the square of their size: so it is
/// taken out from two sizes.
fn between_rods(r: f64) -> f64 {
    (4.0 * between_rods_in(r, 240) - between_rods_in(r, 120)) / 3.0
}

fn between_rods_in(r: f64, pieces: u32) -> f64 {
    const A: f64 = 5.0;
    let wide = A + r;
    let quarter = std::f64::consts::FRAC_PI_2;
    let mut sum = 0.0;
    for i in 0..pieces {
        let (s, c) =
            (std::f64::consts::PI + (f64::from(i) + 0.5) * quarter / f64::from(pieces)).sin_cos();
        let centre = Vector3::new(wide * c, wide * s, -wide * s);
        let way = Vector3::new(-wide * s, wide * c, -wide * c);
        let bend = Vector3::new(-wide * c, -wide * s, wide * s);
        let speed = way.magnitude();
        let feet = [Vector3::new(-c, -s, 0.0), Vector3::new(-c, 0.0, s)];
        let turn = feet[0].dot(&feet[1]).clamp(-1.0, 1.0).acos();
        let across = (feet[1] - feet[0] * turn.cos()) * (1.0 / turn.sin());
        // How far from the axis along `free` a ray comes to it.
        let off = |ray: Vector3, free: Vector3| {
            let flat = |v: Vector3| v - free * v.dot(&free);
            let (p, w) = (flat(centre), flat(ray));
            let (a, b) = (w.dot(&w), p.dot(&w));
            let root = b * b - a * (p.dot(&p) - A * A);
            if root < 0.0 {
                return f64::INFINITY;
            }
            (-b - root.sqrt()) / a
        };
        for j in 0..pieces {
            // Closer together at the feet, where a rod turns away from the ball.
            let at = (f64::from(j) + 0.5) * std::f64::consts::PI / f64::from(pieces);
            let angle = 0.5 * turn * (1.0 - at.cos());
            let ray = feet[0] * angle.cos() + across * angle.sin();
            let far = off(ray, Vector3::Z).min(off(ray, Vector3::Y));
            let lever = -ray.dot(&bend) / (speed * speed);
            let part = 0.5 * (far * far - r * r) + lever * (far.powi(3) - r.powi(3)) / 3.0;
            sum += part * speed * 0.5 * turn * at.sin();
        }
    }
    sum * (quarter / f64::from(pieces)) * (std::f64::consts::PI / f64::from(pieces))
}

#[test]
fn a_round_dies_out_where_its_faces_touch() {
    for convex in [true, false] {
        for both in [false, true] {
            for r in [1.0, 2.0] {
                let what = format!("convex {convex} both {both} {r}");
                let mut m = BRepModel::new();
                let (s, edges) = crossed_rods(&mut m, convex, both);
                let before = volume(&m, s);
                let asked = options(FilletType::Constant(r), HOLLOW);
                let made = fillet_edges(&mut m, s, edges, asked);
                made.unwrap_or_else(|e| panic!("{what}: {e}"));
                let c = m.certify_solid(s);
                assert!(c.is_sound(), "{what}: {c:?}");
                let ways = if both { 2.0 } else { 1.0 };
                let (got, want) = ((volume(&m, s) - before).abs(), ways * between_rods(r));
                assert!((got - want).abs() < 2e-5 * want, "{what}: {got} {want}");
                assert_eq!(volume(&m, s) < before, convex, "{what}");
            }
        }
    }
}

/// What fills the foot of a wall with a hole in it nearer to the foot than the round goes:
/// where the ball comes to the hole it rolls along its rim. By lines square to the wall,
/// each from it to the furthest any ball comes there; the error goes with the square of
/// the pieces, so it is taken out from two sizes.
fn foot_beside_a_hole(r: f64) -> f64 {
    (4.0 * foot_beside_a_hole_in(r, 300) - foot_beside_a_hole_in(r, 150)) / 3.0
}

/// The hole's radius, and its middle along the foot and above it.
const BORE: [f64; 3] = [2.5, 6.0, 3.25];

fn foot_beside_a_hole_in(r: f64, pieces: u32) -> f64 {
    const LOOKS: u32 = 100;
    let [bore, along, high] = BORE;
    // How far the ball `s` along the foot is from the wall.
    let off = |s: f64| {
        let short = bore - (s - along).hypot(r - high);
        (r * r - short.max(0.0).powi(2)).sqrt()
    };
    let up = pieces / 3;
    let mut sum = 0.0;
    for i in 0..pieces {
        let y = (f64::from(i) + 0.5) * along / f64::from(pieces);
        for j in 0..up {
            let turn = (f64::from(j) + 0.5) * std::f64::consts::FRAC_PI_2 / f64::from(up);
            let wide = r * turn.sin();
            let left = |s: f64| off(s) - (wide * wide - (y - s).powi(2)).max(0.0).sqrt();
            let at = |i: u32| y - wide + 2.0 * wide * f64::from(i) / f64::from(LOOKS);
            let best = (0..=LOOKS).min_by(|&a, &b| left(at(a)).total_cmp(&left(at(b))));
            let best = best.unwrap();
            let (mut low, mut top) = (at(best.saturating_sub(1)), at((best + 1).min(LOOKS)));
            for _ in 0..50 {
                let third = (top - low) / 3.0;
                if left(low + third) < left(top - third) {
                    top -= third;
                } else {
                    low += third;
                }
            }
            sum += left(0.5 * (low + top)).max(0.0) * wide;
        }
    }
    let sizes = along / f64::from(pieces) * std::f64::consts::FRAC_PI_2 / f64::from(up);
    2.0 * sum * sizes
}

#[test]
fn a_round_rolls_along_the_rim_of_a_hole_in_its_way() {
    let [bore, along, high] = BORE;
    for hole in [true, false] {
        for r in [1.0, 1.5] {
            let mut m = BRepModel::new();
            let from = Point3::new(9.0, along, high);
            let made = TopologyBuilder::new(&mut m).create_cylinder_3d(from, Vector3::X, bore, 8.0);
            let GeometryId::Solid(rod) = made.unwrap() else {
                panic!("a rod is a solid")
            };
            let s = if hole {
                let plate = block(&mut m, [0.0, 0.0, -4.0], [24.0, 12.0, 4.0]);
                let wall = block(&mut m, [12.0, 0.0, 0.0], [3.0, 12.0, 9.0]);
                let both = combined(&mut m, plate, wall, BooleanOp::Union);
                combined(&mut m, both, rod, BooleanOp::Difference)
            } else {
                let whole = block(&mut m, [0.0; 3], [12.0, 12.0, 9.0]);
                combined(&mut m, whole, rod, BooleanOp::Union)
            };
            let is_foot = |e: &EdgeId| {
                let e = m.edges.get(*e).unwrap();
                [0.0, 0.5, 1.0].iter().all(|t| {
                    let p = e.evaluate(*t, &m.curves).unwrap();
                    (p.x - 12.0).abs() < 1e-9 && p.z.abs() < 1e-9
                })
            };
            let foot: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(is_foot).collect();
            assert_eq!(foot.len(), 1);
            let before = volume(&m, s);
            let asked = options(FilletType::Constant(r), HOLLOW);
            let made = fillet_edges(&mut m, s, foot, asked);
            made.unwrap_or_else(|e| panic!("hole {hole} {r}: {e}"));
            let c = m.certify_solid(s);
            assert!(c.is_sound(), "hole {hole} {r}: {c:?}");
            let (got, want) = (volume(&m, s) - before, foot_beside_a_hole(r));
            assert_eq!(got > 0.0, hole);
            let off = (got.abs() - want).abs();
            assert!(off < 2e-5 * want, "hole {hole} {r}: {got} {want}");
        }
    }
}

/// The kernel's own measure falls back on the mesh where the exact one is not to be had, or
/// where the two disagree: neither may happen, however the rods' seams lie.
fn measured_exactly(m: &mut BRepModel, s: SolidId, what: &str) -> f64 {
    let exact = volume(m, s);
    let told = m.calculate_solid_volume(s).unwrap();
    assert!(
        (exact - told).abs() < 1e-9 * exact,
        "{what}: {exact} told as {told}, meshed {:#?}",
        meshed(m, s)
    );
    exact
}

/// Of each face its kind, how many triangles it is meshed into, and how far the middle of
/// one is off it at most.
fn meshed(m: &BRepModel, s: SolidId) -> Vec<(FaceId, &'static str, usize, f64)> {
    let solid = m.solids.get(s).unwrap();
    let mesh = tessellate_solid(solid, m, &TessellationParams::mass_properties(solid, m));
    let mut out: Vec<(FaceId, &'static str, usize, f64)> = Vec::new();
    for (triangle, &face) in mesh.triangles.iter().zip(&mesh.face_map) {
        let surface = m.faces.get(face).unwrap().surface_id;
        let surface = m.surfaces.get(surface).unwrap();
        let [a, b, c] = triangle.map(|i| mesh.vertices[i as usize].position);
        let middle = a + ((b - a) + (c - a)) * (1.0 / 3.0);
        let (u, v) = surface
            .closest_point(&middle, Tolerance::default())
            .unwrap();
        let off = surface.point_at(u, v).unwrap().distance(&middle);
        if let Some(told) = out.iter_mut().find(|told| told.0 == face) {
            told.2 += 1;
            told.3 = told.3.max(off);
        } else {
            out.push((face, surface.type_name(), 1, off));
        }
    }
    out
}

/// A stem on a pipe, turned about its own axis: only its seam goes anywhere.
#[test]
fn the_foot_of_a_stem_is_the_same_wherever_its_seam_is() {
    let mut first = None;
    for turn in [-86.0_f64, -40.0, 3.0, 25.0, 190.4] {
        for bevel in [false, true] {
            let mut m = BRepModel::new();
            let pipe = TopologyBuilder::new(&mut m).create_cylinder_3d(
                Point3::new(-15.0, 0.0, 0.0),
                Vector3::X,
                6.0,
                30.0,
            );
            let GeometryId::Solid(pipe) = pipe.unwrap() else {
                panic!("a pipe is a solid")
            };
            // Extruded, so that its seams are where its outline's joints are.
            let (from, half) = (turn.to_radians(), PI);
            let around = [
                Piece::Arc(0.0, 0.0, 3.0, from, from + half),
                Piece::Arc(0.0, 0.0, 3.0, from + half, from + TAU),
            ];
            let stem = extruded(&mut m, &around, 0.0, 14.0);
            let s = combined(&mut m, pipe, stem, BooleanOp::Union);
            let rim = |e: &EdgeId| {
                let e = m.edges.get(*e).unwrap();
                (0..8).all(|i| {
                    let p = e.evaluate(f64::from(i) / 8.0, &m.curves).unwrap();
                    (p.x.hypot(p.y) - 3.0).abs() < 1e-6 && (p.y.hypot(p.z) - 6.0).abs() < 1e-6
                })
            };
            let found: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(rim).collect();
            let what = format!("{turn} {bevel}");
            let before = measured_exactly(&mut m, s, &what);
            if bevel {
                let asked = ChamferOptions {
                    chamfer_type: ChamferType::EqualDistance(0.5),
                    ..Default::default()
                };
                chamfer_edges(&mut m, s, found, asked).unwrap();
            } else {
                let asked = options(FilletType::Constant(0.5), HOLLOW);
                fillet_edges(&mut m, s, found, asked).unwrap();
            }
            let filled = measured_exactly(&mut m, s, &what) - before;
            assert!(filled > 0.0);
            let known = first.get_or_insert([0.0; 2]);
            let known = &mut known[usize::from(bevel)];
            if *known == 0.0 {
                *known = filled;
            }
            let off = (filled - *known).abs();
            assert!(off < 1e-5 * filled, "{what}: {filled} {known}");
        }
    }
}

/// `around` on the plane z = `low`, `high` tall.
fn extruded(m: &mut BRepModel, around: &[Piece], low: f64, high: f64) -> SolidId {
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(section_of(around)),
        holes: Vec::new(),
    };
    extrude_profile_regions(
        m,
        Point3::new(0.0, 0.0, low),
        Vector3::X,
        Vector3::Y,
        &[region],
        high,
        None,
        Tolerance::default(),
    )
    .unwrap()
}

/// A long vane across a shallow crown, bevelled all round its foot: the crown's face is
/// left with a long narrow hole of very many short sides.
#[test]
fn the_foot_of_a_vane_on_a_crown_is_bevelled() {
    const CROWN: f64 = 800.0;
    let deep = (CROWN * CROWN - 1e4).sqrt() - 3.0;
    let mut m = BRepModel::new();
    let section = [
        Piece::Line(0.0, 0.0, 100.0, 0.0),
        Piece::Line(100.0, 0.0, 100.0, 3.0),
        Piece::Arc(0.0, -deep, CROWN, (deep + 3.0).atan2(100.0), FRAC_PI_2),
        Piece::Line(0.0, CROWN - deep, 0.0, 0.0),
    ];
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(section_of(&section)),
        holes: Vec::new(),
    };
    let disc = revolve_profile_regions_strict(
        &mut m,
        Point3::ORIGIN,
        Vector3::X,
        Vector3::Z,
        &[region],
        [0.0, 0.0],
        [0.0, 1.0],
        TAU,
        32,
        Tolerance::default(),
    )
    .unwrap();
    let around = [
        Piece::Line(22.0, -2.0, 88.0, -2.0),
        Piece::Arc(88.0, 0.0, 2.0, -FRAC_PI_2, FRAC_PI_2),
        Piece::Line(88.0, 2.0, 22.0, 2.0),
        Piece::Arc(22.0, 0.0, 2.0, FRAC_PI_2, 3.0 * FRAC_PI_2),
    ];
    let vane = extruded(&mut m, &around, 1.0, 30.0);
    let s = combined(&mut m, disc, vane, BooleanOp::Union);
    let foot = |e: &EdgeId| {
        let e = m.edges.get(*e).unwrap();
        (0..8).all(|i| {
            let p = e.evaluate(f64::from(i) / 8.0, &m.curves).unwrap();
            let up = (CROWN * CROWN - p.x * p.x - p.y * p.y).sqrt() - deep;
            (p.z - up).abs() < 1e-6 && p.x.hypot(p.y) < 95.0
        })
    };
    let found: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(foot).collect();
    assert_eq!(found.len(), 4);
    let before = measured_exactly(&mut m, s, "sharp");
    let asked = ChamferOptions {
        chamfer_type: ChamferType::EqualDistance(1.0),
        ..Default::default()
    };
    chamfer_edges(&mut m, s, found, asked).unwrap();
    let told = m.certify_solid(s);
    assert!(told.is_sound(), "{told:?}");
    // Half a square millimetre all along, near enough: the crown is all but level.
    let filled = measured_exactly(&mut m, s, "bevelled") - before;
    assert!((filled - 73.4).abs() < 3.0, "{filled}");
}

/// Two edges of a block, or of a room, are rounded where they meet at a corner; the third
/// runs on into the crease between the two rounds, and a round of it dies out at its end.
#[test]
fn a_round_runs_on_down_the_crease_of_two_others() {
    // The two rounds', less what they have in common, and the upright's: up to the
    // crease a spandrel's, and along it by the tube formula.
    down_the_crease(1.0, 35.564_417_512_614);
}

/// The third round all but as large as the two: its ball turns on the spot down the crease,
/// and no plane square to that comes to where it is.
#[test]
fn a_round_as_large_as_the_two_runs_on_down_their_crease() {
    down_the_crease(1.999_998, 41.581_116_950_760);
}

fn down_the_crease(third: f64, all_three: f64) {
    const R: f64 = 2.0;
    for hollow in [false, true] {
        let mut m = BRepModel::new();
        let s = if hollow {
            let whole = block(&mut m, [-4.0; 3], [24.0, 24.0, 14.0]);
            let room = block(&mut m, [0.0; 3], [24.0, 24.0, 14.0]);
            combined(&mut m, whole, room, BooleanOp::Difference)
        } else {
            block(&mut m, [0.0; 3], [20.0, 20.0, 10.0])
        };
        let level = if hollow { 0.0 } else { 10.0 };
        let through = |m: &BRepModel, p: Point3| {
            let on = |e: &EdgeId| {
                let e = m.edges.get(*e).unwrap();
                (0..=20).any(|i| {
                    let q = e.evaluate(f64::from(i) / 20.0, &m.curves).unwrap();
                    q.distance(&p) < 0.6
                })
            };
            let found: Vec<EdgeId> = edges_of(m, s).into_keys().filter(on).collect();
            assert_eq!(found.len(), 1, "{p:?}");
            found[0]
        };
        let before = volume(&m, s);
        let two = vec![
            through(&m, Point3::new(9.0, 0.0, level)),
            through(&m, Point3::new(0.0, 9.0, level)),
        ];
        fillet_edges(&mut m, s, two, options(FilletType::Constant(R), HOLLOW)).unwrap();
        let upright = through(&m, Point3::new(0.0, 0.0, 5.0));
        let asked = FilletOptions {
            propagation: PropagationMode::Tangent,
            ..options(FilletType::Constant(third), HOLLOW)
        };
        let made = fillet_edges(&mut m, s, vec![upright], asked);
        made.unwrap_or_else(|e| panic!("hollow {hollow}: {e}"));
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "hollow {hollow}: {c:?}");
        let changed = (volume(&m, s) - before).abs();
        assert!(
            (changed - all_three).abs() < 1e-4,
            "hollow {hollow}: {changed}"
        );
    }
}

/// A round all the way round a turned wall that a hole goes through on both sides, nearer
/// to the foot than the round goes: the ball rolls along both of the hole's rims. What it
/// takes or fills is by the tube formula, section by section along its centre, worked out
/// beside this to the last figure given.
#[test]
fn a_round_about_a_turned_wall_rolls_along_two_rims() {
    for (hole, want) in [(true, 24.426600736), (false, 22.472092506)] {
        let mut m = BRepModel::new();
        let mut rod = |from: Point3, way: Vector3, r: f64, long: f64| {
            let made = TopologyBuilder::new(&mut m).create_cylinder_3d(from, way, r, long);
            let GeometryId::Solid(rod) = made.unwrap() else {
                panic!("a rod is a solid")
            };
            rod
        };
        let drum = rod(Point3::ORIGIN, Vector3::Z, 8.0, 9.0);
        let bar = rod(Point3::new(-12.0, 0.0, 3.25), Vector3::X, 2.5, 24.0);
        let s = if hole {
            let plate = block(&mut m, [-12.0, -12.0, -4.0], [24.0, 24.0, 4.0]);
            let both = combined(&mut m, plate, drum, BooleanOp::Union);
            combined(&mut m, both, bar, BooleanOp::Difference)
        } else {
            combined(&mut m, drum, bar, BooleanOp::Union)
        };
        let is_foot = |e: &EdgeId| {
            let e = m.edges.get(*e).unwrap();
            [0.0, 0.3, 0.7].iter().all(|t| {
                let p = e.evaluate(*t, &m.curves).unwrap();
                (p.x.hypot(p.y) - 8.0).abs() < 1e-9 && p.z.abs() < 1e-9
            })
        };
        let foot: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(is_foot).collect();
        let before = volume(&m, s);
        let asked = options(FilletType::Constant(1.5), HOLLOW);
        let made = fillet_edges(&mut m, s, foot, asked);
        made.unwrap_or_else(|e| panic!("hole {hole}: {e}"));
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "hole {hole}: {c:?}");
        let got = volume(&m, s) - before;
        assert_eq!(got > 0.0, hole);
        let off = (got.abs() - want).abs();
        assert!(off < 2e-5 * want, "hole {hole}: {got} {want}");
    }
}

/// A post on a drum, near enough to where the drum's surface begins and ends for its round to
/// lie over that, on either side of it: as it is a quarter of the way round, where it does not.
#[test]
fn a_round_goes_over_the_seam_of_the_wall_it_is_on() {
    let round = |turn: f64, bevelled: bool| {
        let mut m = BRepModel::new();
        let mut rod = |from: Point3, way: Vector3, r: f64, long: f64| {
            let made = TopologyBuilder::new(&mut m).create_cylinder_3d(from, way, r, long);
            let GeometryId::Solid(rod) = made.unwrap() else {
                panic!("a rod is a solid")
            };
            rod
        };
        let drum = rod(Point3::ORIGIN, Vector3::Z, 8.0, 12.0);
        let (sin, cos) = turn.to_radians().sin_cos();
        let way = Vector3::new(cos, sin, 0.0);
        let post = rod(Point3::new(0.0, 0.0, 6.0), way, 2.0, 14.0);
        let s = combined(&mut m, drum, post, BooleanOp::Union);
        let on_both = |e: &EdgeId| {
            let e = m.edges.get(*e).unwrap();
            [0.1, 0.4, 0.7].iter().all(|t| {
                let p = e.evaluate(*t, &m.curves).unwrap();
                let off = p - Point3::new(0.0, 0.0, 6.0);
                let from_post = (off - way * off.dot(&way)).magnitude();
                (p.x.hypot(p.y) - 8.0).abs() < 1e-6 && (from_post - 2.0).abs() < 1e-6
            })
        };
        let foot: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(on_both).collect();
        let before = volume(&m, s);
        if bevelled {
            let asked = ChamferOptions {
                chamfer_type: ChamferType::EqualDistance(1.0),
                ..Default::default()
            };
            chamfer_edges(&mut m, s, foot, asked).unwrap_or_else(|e| panic!("{turn}: {e}"));
        } else {
            let asked = options(FilletType::Constant(1.0), HOLLOW);
            fillet_edges(&mut m, s, foot, asked).unwrap_or_else(|e| panic!("{turn}: {e}"));
        }
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "{turn}: {c:?}");
        volume(&m, s) - before
    };
    for bevelled in [false, true] {
        let want = round(90.0, bevelled);
        for turn in [16.5, -16.5] {
            let got = round(turn, bevelled);
            assert!((got - want).abs() < 1e-5 * want, "{turn}: {got} {want}");
        }
    }
}

/// Which of a ball's two parts a rim bounds is told by a point of it. Where the round goes
/// over that point, another is told.
#[test]
fn a_round_goes_over_the_point_a_ball_is_told_by() {
    const BIG: f64 = 8.0;
    let rounded = |told: bool| {
        let mut m = BRepModel::new();
        let ball = TopologyBuilder::new(&mut m).create_sphere_3d(Point3::ORIGIN, BIG);
        let (from, way) = (Point3::new(2.0, 0.0, 5.0), Vector3::Z);
        let post = TopologyBuilder::new(&mut m).create_cylinder_3d(from, way, 1.5, 7.0);
        let (GeometryId::Solid(ball), GeometryId::Solid(post)) = (ball.unwrap(), post.unwrap())
        else {
            panic!("solids")
        };
        let s = combined(&mut m, ball, post, BooleanOp::Union);
        let foot = |e: &EdgeId| {
            let e = m.edges.get(*e).unwrap();
            [0.1, 0.4, 0.7].iter().all(|t| {
                let p = e.evaluate(*t, &m.curves).unwrap();
                (p.magnitude() - BIG).abs() < 1e-6 && ((p.x - 2.0).hypot(p.y) - 1.5).abs() < 1e-6
            })
        };
        let foot: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(foot).collect();
        if told {
            let is_ball = |f: &FaceId| {
                let face = m.faces.get(*f).unwrap();
                m.surfaces.get(face.surface_id).unwrap().type_name() == "Sphere"
            };
            let on: Vec<FaceId> = m.faces.iter().map(|(f, _)| f).filter(is_ball).collect();
            // Just outside the foot, where the round will be.
            let (x, y) = (2.0, 1.7);
            let p = Point3::new(x, y, (BIG * BIG - x * x - y * y).sqrt());
            for f in on {
                m.cap_apex_hint.insert(f, p);
            }
        }
        let asked = options(FilletType::Constant(0.8), HOLLOW);
        fillet_edges(&mut m, s, foot, asked).unwrap();
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "{c:?}");
        measured_exactly(&mut m, s, "a post on a ball")
    };
    let (own, moved) = (rounded(false), rounded(true));
    assert!((own - moved).abs() < 1e-9 * own, "{own} {moved}");
}

#[test]
fn a_post_on_a_torus_by_its_seam_is_rounded() {
    let mut m = BRepModel::new();
    let made = TopologyBuilder::new(&mut m).create_torus_3d(
        Point3::ORIGIN,
        Vector3::Z,
        16.318539861327395,
        6.2194653813221255,
    );
    let GeometryId::Solid(ring) = made.unwrap() else {
        panic!("a ring is a solid")
    };
    let made = TopologyBuilder::new(&mut m).create_cylinder_3d(
        Point3::new(15.301562697243032, 0.0, 0.42658948264625485),
        Vector3::new(0.9460514974196197, 0.0, 0.3240163024140844),
        2.590157416439429,
        14.000000000000002,
    );
    let GeometryId::Solid(post) = made.unwrap() else {
        panic!("a post is a solid")
    };
    let s = combined(&mut m, ring, post, BooleanOp::Union);
    let foot = |e: &EdgeId| {
        let e = m.edges.get(*e).unwrap();
        [0.1, 0.4, 0.7].iter().all(|t| {
            let p = e.evaluate(*t, &m.curves).unwrap();
            let out = p.x.hypot(p.y) - 16.318539861327395;
            let off = p - Point3::new(15.301562697243032, 0.0, 0.42658948264625485);
            let way = Vector3::new(0.9460514974196197, 0.0, 0.3240163024140844);
            let from_post = (off - way * off.dot(&way)).magnitude();
            (out.hypot(p.z) - 6.2194653813221255).abs() < 1e-6
                && (from_post - 2.590157416439429).abs() < 1e-6
        })
    };
    let foot: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(foot).collect();
    let before = volume(&m, s);
    fillet_edges(
        &mut m,
        s,
        foot,
        options(FilletType::Constant(0.4901531811074089), HOLLOW),
    )
    .unwrap();
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{c:?}");
    let filled = volume(&m, s) - before;
    assert!((filled - 0.450917684).abs() < 1e-5, "{filled}");
}

/// A bore slanted through a block's side by its rounded upright corner, so that its mouth lies
/// over the edge where the two run into one another.
#[test]
fn the_mouth_of_a_slanted_bore_across_a_smooth_edge_is_rounded() {
    const CORNER: f64 = 6.0;
    let way = Vector3::new(-0.2574012072927656, -0.9606343835461698, 0.1045284632676535);
    let from = Point3::new(35.05920965834213, 31.685075068369358, 9.163772293858772);
    let mut m = BRepModel::new();
    let block_of = |m: &mut BRepModel| {
        let (x, y) = (40.0 - CORNER, 24.0 - CORNER);
        let around = [
            Piece::Line(0.0, 0.0, 40.0, 0.0),
            Piece::Line(40.0, 0.0, 40.0, y),
            Piece::Arc(x, y, CORNER, 0.0, FRAC_PI_2),
            Piece::Line(x, 24.0, 0.0, 24.0),
            Piece::Line(0.0, 24.0, 0.0, 0.0),
        ];
        extruded(m, &around, 0.0, 24.0)
    };
    let block = block_of(&mut m);
    let made = TopologyBuilder::new(&mut m).create_cylinder_3d(from, way, 2.5, 45.47523575734032);
    let GeometryId::Solid(bore) = made.unwrap() else {
        panic!("a bore is a solid")
    };
    let s = combined(&mut m, block, bore, BooleanOp::Difference);
    let on_mouth = |e: &EdgeId| {
        let e = m.edges.get(*e).unwrap();
        [0.1, 0.4, 0.7].iter().all(|t| {
            let p = e.evaluate(*t, &m.curves).unwrap();
            let off = p - from;
            let from_bore = (off - way * off.dot(&way)).magnitude();
            p.y > 20.0 && (from_bore - 2.5).abs() < 1e-6
        })
    };
    let mouth: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(on_mouth).collect();
    let asked = options(FilletType::Constant(0.8), HOLLOW);
    fillet_edges(&mut m, s, mouth, asked).unwrap();
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{c:?}");
    let got = volume(&m, s);
    assert!((got - 22361.357430002474).abs() < 1e-4, "{got}");
}

/// Two rings, one through the other, whose rims turn sharply where the tops of the two come
/// near one another.
#[test]
fn a_ring_through_a_ring_is_rounded() {
    let mut m = BRepModel::new();
    let mut ring = |centre: Point3, axis: Vector3| {
        let made = TopologyBuilder::new(&mut m).create_torus_3d(centre, axis, 10.0, 3.0);
        let GeometryId::Solid(ring) = made.unwrap() else {
            panic!("a ring is a solid")
        };
        ring
    };
    let one = ring(Point3::ORIGIN, Vector3::Z);
    let other = ring(Point3::new(16.0, 0.0, 0.0), Vector3::Y);
    let s = combined(&mut m, one, other, BooleanOp::Union);
    let near = |e: &EdgeId| {
        let there = Point3::new(6.904612039098787, 2.902821103696091, 1.6431308974159196);
        let e = m.edges.get(*e).unwrap();
        let curve = m.curves.get(e.curve_id).unwrap();
        let (_, on) = curve.closest_point(&there, Tolerance::default()).unwrap();
        on.distance(&there) < 1e-6
    };
    let rim: Vec<EdgeId> = edges_of(&m, s).into_keys().filter(near).collect();
    fillet_edges(&mut m, s, rim, options(FilletType::Constant(1.0), HOLLOW)).unwrap();
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{c:?}");
    let got = volume(&m, s);
    assert!((got - 3527.4562).abs() < 1e-3, "{got}");
}

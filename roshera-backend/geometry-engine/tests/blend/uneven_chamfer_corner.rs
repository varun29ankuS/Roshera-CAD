// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Chamfers of different distances that meet at a corner.
//!
//! What is left is the part cut by one flat per edge and, where no distance is
//! more than the other two leave room for, one more through the three points the
//! bevels' lines meet in. The volumes are of that, cut out here plane by plane.

use super::changing_round::{edge_between, volume};
use super::mixed_corner::{boxed, edges_of, less, solid_of};
use geometry_engine::math::Vector3;
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::OperationResult;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;

fn uneven(m: &mut BRepModel, s: SolidId, own: &[(EdgeId, f64)]) -> OperationResult<Vec<FaceId>> {
    let options = ChamferOptions {
        chamfer_type: ChamferType::PerEdge(own.iter().copied().collect()),
        ..Default::default()
    };
    chamfer_edges(m, s, own.iter().map(|o| o.0).collect(), options)
}

/// A convex solid as its faces' corners.
struct Cut(Vec<Vec<Vector3>>);

impl Cut {
    fn block(lo: Vector3, hi: Vector3) -> Self {
        let at = |i: usize| {
            let pick = |bit: usize, a: f64, b: f64| if i >> bit & 1 == 0 { a } else { b };
            Vector3::new(
                pick(0, lo.x, hi.x),
                pick(1, lo.y, hi.y),
                pick(2, lo.z, hi.z),
            )
        };
        let faces = [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        Cut(faces.map(|f| f.map(at).to_vec()).to_vec())
    }

    /// Keeps what is on the side of the plane through `p`, `q`, `r` that `keep`
    /// is on.
    fn by(self, p: Vector3, q: Vector3, r: Vector3, keep: Vector3) -> Self {
        let n = (q - p).cross(&(r - p)).normalize().unwrap();
        let n = n * (keep - p).dot(&n).signum();
        let side = |x: Vector3| {
            let off = (x - p).dot(&n);
            if off.abs() < 1e-12 {
                0.0
            } else {
                off
            }
        };
        let mut rim: Vec<Vector3> = Vec::new();
        let mut faces = Vec::new();
        for face in self.0 {
            let mut left = Vec::new();
            for (i, &a) in face.iter().enumerate() {
                let b = face[(i + 1) % face.len()];
                let (x, y) = (side(a), side(b));
                if x >= 0.0 {
                    left.push(a);
                }
                if x == 0.0 {
                    rim.push(a);
                }
                if x * y < 0.0 {
                    let on = a + (b - a) * (x / (x - y));
                    left.push(on);
                    rim.push(on);
                }
            }
            if left.iter().any(|&a| side(a) > 0.0) {
                faces.push(left);
            }
        }
        let mut apart: Vec<Vector3> = Vec::new();
        for p in rim {
            if apart.iter().all(|q| (*q - p).magnitude() > 1e-9) {
                apart.push(p);
            }
        }
        let mut rim = apart;
        if let Some(&o) = rim.first().filter(|_| rim.len() > 2) {
            let mid = rim.iter().fold(Vector3::ZERO, |a, &b| a + b) / rim.len() as f64;
            let x = (o - mid).normalize().unwrap();
            let y = x.cross(&n);
            let angle = |v: &Vector3| (*v - mid).dot(&y).atan2((*v - mid).dot(&x));
            rim.sort_by(|a, b| angle(a).total_cmp(&angle(b)));
            faces.push(rim);
        }
        Cut(faces)
    }

    fn volume(&self) -> f64 {
        let o = self.0[0][0];
        let fan = |f: &Vec<Vector3>| {
            (1..f.len() - 1)
                .map(|i| (f[0] - o).cross(&(f[i] - o)).dot(&(f[i + 1] - o)))
                .sum::<f64>()
                .abs()
        };
        self.0.iter().map(fan).sum::<f64>() / 6.0
    }
}

/// What the corner at `v`, its edges along `d`, is left with by distances `s`.
fn cut_corner(mut left: Cut, v: Vector3, d: [Vector3; 3], s: [f64; 3], inside: Vector3) -> Cut {
    let meet = |i: usize, j: usize| v + (d[i] * s[j] + d[j] * s[i]) / d[i].cross(&d[j]).magnitude();
    let m = [meet(1, 2), meet(2, 0), meet(0, 1)];
    let mut alone = false;
    for i in 0..3 {
        let (p, q) = (m[(i + 1) % 3], m[(i + 2) % 3]);
        left = left.by(p, q, p + d[i], inside);
        let n = (q - p).cross(&d[i]);
        alone |= (m[i] - p).dot(&n) * (v - p).dot(&n) >= 0.0;
    }
    if alone {
        left
    } else {
        left.by(m[0], m[1], m[2], inside)
    }
}

const SIZES: [[f64; 3]; 6] = [
    [1.0, 1.0, 1.0],
    [0.9, 1.3, 1.6],
    [2.3, 0.8, 0.9],
    [0.8, 2.4, 1.1],
    [1.7, 0.8, 0.9],
    [0.7, 0.9, 1.5999],
];

#[test]
fn three_distances_meet_at_a_square_corner() {
    let w = [9.0, 8.0, 7.0];
    let v = Vector3::new(w[0], w[1], w[2]);
    let d = [-Vector3::X, -Vector3::Y, -Vector3::Z];
    for s in SIZES {
        let mut m = BRepModel::new();
        let solid = boxed(&mut m, [0.0; 3], w);
        let edges = [0, 1, 2].map(|i| edge_between(&m, solid, v, v + d[i] * w[i]));
        let own: Vec<_> = edges.into_iter().zip(s).collect();
        let made = uneven(&mut m, solid, &own).unwrap();
        let c = m.certify_solid(solid);
        assert!(c.is_sound(), "{s:?}: {c:?}");
        let most = s.iter().copied().fold(0.0, f64::max);
        let across = 2.0 * most > s.iter().sum::<f64>() - 1e-9;
        assert_eq!(made.len(), if across { 3 } else { 4 }, "{s:?}");
        let block = Cut::block(Vector3::ZERO, v);
        let want = cut_corner(block, v, d, s, Vector3::ZERO).volume();
        assert!((volume(&m, solid) - want).abs() < 1e-9, "{s:?}: {want}");
    }
}

/// In a pocket the bevels add what they would take off a block of its shape.
#[test]
fn three_distances_meet_in_a_pocket() {
    let d = [Vector3::X, Vector3::Y, Vector3::Z];
    let v = Vector3::new(2.0, 2.0, 2.0);
    for s in SIZES {
        let mut m = BRepModel::new();
        let solid = boxed(&mut m, [0.0; 3], [10.0; 3]);
        let solid = less(&mut m, solid, [2.0; 3], [11.0; 3]);
        let edges = d.map(|d| edge_between(&m, solid, v, v + d * 8.0));
        let own: Vec<_> = edges.into_iter().zip(s).collect();
        uneven(&mut m, solid, &own).unwrap();
        let c = m.certify_solid(solid);
        assert!(c.is_sound(), "{s:?}: {c:?}");
        let far = Vector3::new(10.0, 10.0, 10.0);
        let pocket = cut_corner(Cut::block(v, far), v, d, s, far).volume();
        assert!(
            (volume(&m, solid) - (1000.0 - pocket)).abs() < 1e-7,
            "{s:?}"
        );
    }
}

/// A pyramid with a slanted corner at the origin.
#[test]
fn three_distances_meet_at_a_slanted_corner() {
    let ends = [
        Vector3::new(9.0, 1.0, -1.0),
        Vector3::new(2.0, 8.0, 1.0),
        Vector3::new(-1.0, 2.0, 9.0),
    ];
    for s in [[0.5, 0.6, 0.7], [1.3, 0.4, 0.4], [0.3, 0.3, 0.9]] {
        let mut m = BRepModel::new();
        m.vertices.add(0.0, 0.0, 0.0);
        for e in ends {
            m.vertices.add(e.x, e.y, e.z);
        }
        let solid = solid_of(
            &mut m,
            &[vec![0, 2, 1], vec![0, 3, 2], vec![0, 1, 3], vec![1, 2, 3]],
        );
        let edges = ends.map(|e| edge_between(&m, solid, Vector3::ZERO, e));
        let own: Vec<_> = edges.into_iter().zip(s).collect();
        uneven(&mut m, solid, &own).unwrap();
        let c = m.certify_solid(solid);
        assert!(c.is_sound(), "{s:?}: {c:?}");
        let [p, q, r] = ends;
        let whole = Cut(vec![
            vec![Vector3::ZERO, q, p],
            vec![Vector3::ZERO, r, q],
            vec![Vector3::ZERO, p, r],
            vec![p, q, r],
        ]);
        let d = ends.map(|e| e.normalize().unwrap());
        let mid = (p + q + r) / 4.0;
        let want = cut_corner(whole, Vector3::ZERO, d, s, mid).volume();
        assert!((volume(&m, solid) - want).abs() < 1e-9, "{s:?}: {want}");
    }
}

/// Every edge of a block at once, each with its own distance.
#[test]
fn every_edge_of_a_block_has_its_own() {
    let mut m = BRepModel::new();
    let solid = boxed(&mut m, [0.0; 3], [9.0, 8.0, 7.0]);
    let mut edges: Vec<EdgeId> = edges_of(&m, solid).into_keys().collect();
    edges.sort_unstable();
    let own: Vec<_> = edges
        .into_iter()
        .enumerate()
        .map(|(i, e)| (e, 1.0 + 0.07 * i as f64))
        .collect();
    let made = uneven(&mut m, solid, &own).unwrap();
    assert_eq!(made.len(), 20);
    assert!(m.certify_solid(solid).is_sound());
}

/// Too wide for a face, no distance, or none for an edge: refused, and the part
/// stays as it was.
#[test]
fn what_does_not_fit_is_refused() {
    let w = [9.0, 8.0, 2.0];
    let v = Vector3::new(w[0], w[1], w[2]);
    for s in [[2.2, 0.5, 0.5], [0.5, 0.0, 0.5], [0.5, f64::NAN, 0.5]] {
        let mut m = BRepModel::new();
        let solid = boxed(&mut m, [0.0; 3], w);
        let d = [-Vector3::X, -Vector3::Y, -Vector3::Z];
        let edges = [0, 1, 2].map(|i| edge_between(&m, solid, v, v + d[i] * w[i]));
        let own: Vec<_> = edges.into_iter().zip(s).collect();
        let why = uneven(&mut m, solid, &own).unwrap_err().to_string();
        if s[0] > 2.0 {
            assert!(
                why.contains("just under 2") || why.contains("just under 1.99"),
                "{why}"
            );
        }
        assert_eq!(edges_of(&m, solid).len(), 12);
        assert!(m.certify_solid(solid).is_sound());
        let options = ChamferOptions {
            chamfer_type: ChamferType::PerEdge([(edges[0], 0.5)].into()),
            ..Default::default()
        };
        let missing = chamfer_edges(&mut m, solid, edges.to_vec(), options);
        assert!(missing.unwrap_err().to_string().contains("for every edge"));
    }
}

/// At a tip of four edges the distances may differ a little; where one bevel
/// would cut the others off, the corner is refused.
#[test]
fn a_tip_of_four_edges_takes_no_bevel_over_the_others() {
    for (s, fits) in [([0.5, 0.5, 0.5, 0.5], true), ([2.0, 0.3, 0.3, 0.3], false)] {
        let mut m = BRepModel::new();
        let foot = [(-5.0, -5.0), (5.0, -5.0), (5.0, 5.0), (-5.0, 5.0)]
            .map(|(x, y)| Vector3::new(x, y, 0.0));
        let tip = Vector3::new(0.0, 0.0, 10.0);
        for p in foot.into_iter().chain([tip]) {
            m.vertices.add(p.x, p.y, p.z);
        }
        let sides = (0..4).map(|i| vec![i, (i + 1) % 4, 4]);
        let faces: Vec<_> = sides.chain([vec![3, 2, 1, 0]]).collect();
        let solid = solid_of(&mut m, &faces);
        let before = volume(&m, solid);
        let own: Vec<_> = foot
            .map(|p| edge_between(&m, solid, tip, p))
            .into_iter()
            .zip(s)
            .collect();
        match uneven(&mut m, solid, &own) {
            Ok(_) => assert!(fits && m.certify_solid(solid).is_sound()),
            Err(e) => {
                assert!(!fits && e.to_string().contains("too uneven"), "{e}");
                assert_eq!(volume(&m, solid), before);
            }
        }
    }
}

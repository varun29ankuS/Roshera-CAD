//! Proof that a freeform patch meets another face nowhere but along one of
//! its own borders.
//!
//! A sculpted top may end on the very edge the other operand's face ends on.
//! No clearance can be proved there ([`super::standoff`]), and no cut is
//! wanted: the two share an edge, which the pipeline splits and joins as it
//! does any other edge. What has to be known is that they share nothing else.
//!
//! Take a plane, the other face behind it, and a patch `X(u,v) = Σ Nᵢ(u)Mⱼ(v)Cᵢⱼ`
//! whose first row of control points lies on it. With `h` the height over the
//! plane, let every other control point stand over it by
//!
//! `h(Cᵢⱼ) ≥ s·|Cᵢⱼ − C₀ⱼ|`.
//!
//! The patch's point at `(u,v)` and the border's at `(0,v)` are then apart by
//! `|ΣNᵢMⱼ(Cᵢⱼ − C₀ⱼ)| ≤ ΣNᵢMⱼ|Cᵢⱼ − C₀ⱼ| ≤ h(X)/s`: a point of the patch near
//! the plane is near the border, `1/s` times as far off at most. A patch that
//! comes down on the plane anywhere else, or leaves it along the tangent, has
//! no such `s`. Weights change nothing where no row's differ from the
//! border's; others are not taken.
//!
//! Every comparison is of outward-rounded intervals, so what is told is so.

use super::standoff::curve_nets;
use super::surface::AnalyticSurface;
use super::tol;
use crate::math::enclosure::Interval;
use crate::math::nurbs::NurbsSurface;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::Curve;

/// The least sine of the slope a patch leaves the plane at, some six degrees:
/// what lies within the pipeline's band of the plane is then within ten such
/// bands of the border.
const SLOPE: f64 = 0.1;

/// A plane a patch stands on by one border: its material side, or not, is of
/// no matter here.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stand {
    origin: Point3,
    /// The unit normal, on the patch's side.
    up: Vector3,
}

/// `n·(p − o)`, rounded outward.
fn height(p: [Interval; 3], o: &Point3, n: &Vector3) -> Option<Interval> {
    let mut sum = Interval::point(0.0).ok()?;
    for ((x, o), n) in p.iter().zip([o.x, o.y, o.z]).zip([n.x, n.y, n.z]) {
        let (o, n) = (Interval::point(o).ok()?, Interval::point(n).ok()?);
        sum = sum.add(&x.sub(&o).mul(&n));
    }
    Some(sum)
}

fn stored(p: &Point3) -> Option<[Interval; 3]> {
    Some([
        Interval::point(p.x).ok()?,
        Interval::point(p.y).ok()?,
        Interval::point(p.z).ok()?,
    ])
}

/// The knots hold the patch to its first row at the start and to its last at
/// the end.
fn clamped(k: &[f64], degree: usize) -> [bool; 2] {
    let held = |mut run: std::slice::Windows<'_, f64>| run.all(|w| matches!(w, [a, b] if a == b));
    let last = k.len().saturating_sub(degree + 1);
    [
        k.get(..=degree).is_some_and(|k| held(k.windows(2))),
        k.get(last..).is_some_and(|k| held(k.windows(2))),
    ]
}

impl Stand {
    /// The plane `on`, where `patch` stands on it by one whole border and
    /// rises from it everywhere else; `None` where that is not proved.
    pub(crate) fn of(patch: &NurbsSurface, on: &AnalyticSurface) -> Option<Stand> {
        let AnalyticSurface::Plane { frame } = on else {
            return None;
        };
        let (net, w) = (&patch.control_points, &patch.weights);
        let (rows, columns) = (net.len(), net.first()?.len());
        let across: Vec<Vec<Point3>> = (0..columns)
            .map(|j| net.iter().map(|r| r.get(j).copied()).collect())
            .collect::<Option<_>>()?;
        let weights: Vec<Vec<f64>> = (0..columns)
            .map(|j| w.iter().map(|r| r.get(j).copied()).collect())
            .collect::<Option<_>>()?;
        if rows < 2 || columns < 2 || w.len() != rows {
            return None;
        }
        let along_u = clamped(patch.knots_u.values(), patch.degree_u);
        let along_v = clamped(patch.knots_v.values(), patch.degree_v);
        for up in [frame.z, -frame.z] {
            let stand = Stand {
                origin: frame.origin,
                up,
            };
            let rises = |net: &[Vec<Point3>], w: &[Vec<f64>], [first, last]: [bool; 2]| {
                let (a, b) = (0, net.len() - 1);
                first && stand.holds(net, w, a).is_some()
                    || last && stand.holds(net, w, b).is_some()
            };
            if rises(net, w, along_u) || rises(&across, &weights, along_v) {
                return Some(stand);
            }
        }
        None
    }

    /// `Some` where row `border` lies on the plane and every other rises from
    /// it as the module says.
    fn holds(&self, net: &[Vec<Point3>], w: &[Vec<f64>], border: usize) -> Option<()> {
        let (foot, weights) = (net.get(border)?, w.get(border)?);
        for p in foot {
            let h = height(stored(p)?, &self.origin, &self.up)?;
            (h.lo() >= -tol::LINEAR && h.hi() <= tol::LINEAR).then_some(())?;
        }
        let slope = Interval::point(SLOPE).ok()?;
        for (i, (row, ws)) in net.iter().zip(w).enumerate() {
            if ws != weights || ws.iter().any(|w| !(*w > 0.0)) || row.len() != foot.len() {
                return None;
            }
            if i == border {
                continue;
            }
            for (p, f) in row.iter().zip(foot) {
                let (p, f) = (stored(p)?, stored(f)?);
                let h = height(p, &self.origin, &self.up)?;
                let mut square = Interval::point(0.0).ok()?;
                for (a, b) in p.iter().zip(&f) {
                    let d = a.sub(b);
                    square = square.add(&d.mul(&d));
                }
                let least = square.sqrt_nonneg().mul(&slope);
                (h.lo() > tol::BAND && h.lo() >= least.hi()).then_some(())?;
            }
        }
        Some(())
    }

    /// Whether `curve` over `range` is proved to stay behind the plane.
    pub(crate) fn hides_curve(&self, curve: &dyn Curve, range: (f64, f64)) -> bool {
        let below = |p: &[Interval; 4]| {
            // The point's height times its weight, which is positive.
            let [x, y, z, w] = p;
            let far = |a: f64| Interval::point(a).map(|a| a.mul(w));
            let (n, o) = (self.up, self.origin);
            let mut sum = Interval::point(0.0).ok()?;
            for ((x, o), n) in [x, y, z].iter().zip([o.x, o.y, o.z]).zip([n.x, n.y, n.z]) {
                sum = sum.add(&x.sub(&far(o).ok()?).mul(&Interval::point(n).ok()?));
            }
            let room = far(tol::LINEAR).ok()?;
            Some(w.lo() > 0.0 && sum.hi() <= room.lo())
        };
        curve_nets(curve, range).is_some_and(|nets| {
            nets.iter()
                .flat_map(|n| &n.at)
                .all(|p| below(p) == Some(true))
        })
    }

    /// Whether everything between the corners `lo` and `hi` is behind the
    /// plane.
    pub(crate) fn hides_box(&self, (lo, hi): (Point3, Point3)) -> bool {
        let between = || {
            let box3 = [
                Interval::enclosing(lo.x, hi.x).ok()?,
                Interval::enclosing(lo.y, hi.y).ok()?,
                Interval::enclosing(lo.z, hi.z).ok()?,
            ];
            Some(height(box3, &self.origin, &self.up)?.hi() <= tol::LINEAR)
        };
        between() == Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::curve::Line;

    const CUBIC: [f64; 8] = [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];

    /// A patch over x 0..9, y 0..9, each control point `(x, y, z)` moved by
    /// `by`.
    fn patch(by: impl Fn(usize, usize) -> [f64; 3]) -> NurbsSurface {
        let net = (0..4)
            .map(|i| {
                (0..4)
                    .map(|j| {
                        let [x, y, z] = by(i, j);
                        Point3::new(3.0 * i as f64 + x, 3.0 * j as f64 + y, z)
                    })
                    .collect()
            })
            .collect();
        let knots = CUBIC.to_vec();
        NurbsSurface::new(net, vec![vec![1.0; 4]; 4], knots.clone(), knots, 3, 3).expect("a patch")
    }

    fn wall(x: f64, facing: f64) -> AnalyticSurface {
        AnalyticSurface::plane(Point3::new(x, 0.0, 0.0), Vector3::X * facing).expect("a plane")
    }

    /// Whichever of its four borders it stands on, and whichever way the
    /// plane looks.
    #[test]
    fn a_patch_stands_on_any_border() {
        let p = patch(|i, j| [0.0, 0.0, (i * j) as f64 - 4.0]);
        for facing in [1.0, -1.0] {
            for x in [0.0, 9.0] {
                assert!(Stand::of(&p, &wall(x, facing)).is_some(), "x = {x}");
                let y = AnalyticSurface::plane(Point3::new(0.0, x, 0.0), Vector3::Y * facing);
                assert!(Stand::of(&p, &y.expect("a plane")).is_some(), "y = {x}");
            }
            assert!(Stand::of(&p, &wall(3.0, facing)).is_none(), "through it");
            assert!(Stand::of(&p, &wall(-1.0, facing)).is_none(), "beside it");
        }
    }

    /// One control point past the plane, one on it, a row that leaves along
    /// the plane, and a border that bows off it.
    #[test]
    fn a_patch_that_may_come_back_does_not_stand() {
        let wrong: [(&str, usize, usize, [f64; 3]); 4] = [
            ("past", 2, 1, [-6.5, 0.0, 0.0]),
            ("on it", 2, 1, [-6.0, 0.0, 0.0]),
            ("along it", 1, 1, [-2.9, 0.0, 5.0]),
            ("bowed", 0, 1, [1e-5, 0.0, 0.0]),
        ];
        for (what, a, b, off) in wrong {
            let p = patch(|i, j| if (i, j) == (a, b) { off } else { [0.0; 3] });
            assert!(Stand::of(&p, &wall(0.0, 1.0)).is_none(), "{what}");
        }
        // Rows of other weights than the border's draw it elsewhere.
        let mut p = patch(|_, _| [0.0; 3]);
        assert!(Stand::of(&p, &wall(0.0, 1.0)).is_some());
        p.weights[1][2] = 2.0;
        assert!(Stand::of(&p, &wall(0.0, 1.0)).is_none(), "weights");
    }

    /// What the proof says, measured: near the plane is near the border.
    #[test]
    fn near_the_plane_is_near_the_border() {
        let p = patch(|i, j| {
            if i == 0 {
                [0.0; 3]
            } else {
                [-1.5, (j as f64 - 1.0) * i as f64, (i * i) as f64]
            }
        });
        assert!(Stand::of(&p, &wall(0.0, 1.0)).is_some());
        for i in 1..=200 {
            for j in 0..=20 {
                let (u, v) = (i as f64 / 200.0, j as f64 / 20.0);
                let (at, foot) = (p.evaluate(u, v).point, p.evaluate(0.0, v).point);
                assert!(at.distance(&foot) <= at.x / SLOPE, "({u}, {v})");
            }
        }
    }

    #[test]
    fn what_is_behind_the_plane_is_told() {
        let stand = Stand::of(&patch(|_, _| [0.0; 3]), &wall(0.0, 1.0)).expect("stands");
        let at = |x: f64| Point3::new(x, 1.0, 2.0);
        for (from, to, hidden) in [(-3.0, 0.0, true), (-3.0, 1e-3, false), (0.0, 0.0, true)] {
            let line = Line::new(at(from), at(to) + Vector3::Z);
            assert_eq!(stand.hides_curve(&line, (0.0, 1.0)), hidden, "{from} {to}");
            assert_eq!(stand.hides_box((at(from), at(to))), hidden, "{from} {to}");
        }
    }
}

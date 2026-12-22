//! The nearest point on a spline surface, with nothing nearer left unseen.
//!
//! Over each knot span the surface is one polynomial patch, and lies among
//! that patch's control points. Seen from the query, with one axis towards
//! the nearest point in hand, the box round those points gives a distance the
//! patch cannot beat; what can still beat the point in hand is halved, and
//! boxed again. The halving is not what finds the point. As soon as the
//! squared distance is seen to be convex over a patch -- its second
//! derivatives, bounded from the control points, leave it no other shape --
//! the patch holds one lowest point, and Newton's method goes straight to it.
//!
//! Ma & Hewitt, "Point inversion and projection for NURBS curve and surface:
//! control polygon approach", CAGD 20 (2003), for the patches and the pruning.

use super::nurbs::NurbsSurface;
use super::spline_view::{bernstein_piece, mix, STACK_DEGREE};
use super::{Point3, Vector3};

type H = [f64; 4];

/// How many patches are looked at before the best in hand is taken. Reached
/// only from a point that is as far from a whole region of the surface, such
/// as the centre of a ball.
const MOST: usize = 2000;

struct Best {
    u: f64,
    v: f64,
    q: Vector3,
    d2: f64,
}

/// A polynomial patch over `u` by `v`, its control points weighted and seen
/// from the query, `n` to a row.
struct Patch {
    c: Vec<H>,
    n: usize,
    u: (f64, f64),
    v: (f64, f64),
    bound: f64,
}

impl NurbsSurface {
    /// The parameters of the point nearest to `p`, and its distance. Another
    /// point can be nearer by no more than `slack`.
    pub fn closest_point(&self, p: &Point3, slack: f64) -> (f64, f64, f64) {
        let ((u0, u1), (v0, v1)) = self.parameter_bounds();
        let at = |u: f64, v: f64| {
            let q = self.evaluate_derivatives(u, v, 0, 0).point - *p;
            let d2 = q.magnitude_squared();
            Best { u, v, q, d2 }
        };
        let mut best = at(u0, v0);
        for (u, v) in [(u0, v1), (u1, v0), (u1, v1)] {
            best.offer(at(u, v));
        }

        let spans = |knots: &[f64], d: usize, count: usize| -> Vec<usize> {
            (d..count).filter(|&k| knots[k] < knots[k + 1]).collect()
        };
        let (ku, kv) = (self.knots_u.values(), self.knots_v.values());
        let (pu, pv) = (self.degree_u, self.degree_v);
        let su = spans(ku, pu, self.control_points.len());
        let sv = spans(kv, pv, self.control_points[0].len());
        let window = |a: usize, b: usize| {
            self.control_points[a - pu..=a]
                .iter()
                .flat_map(move |row| row[b - pv..=b].iter().map(|q| *q - *p))
        };
        // Each span first by its control points as they stand.
        let mut open: Vec<(f64, usize, usize)> = Vec::with_capacity(su.len() * sv.len());
        for &a in &su {
            for &b in &sv {
                open.push((plain_box(window(a, b)), a, b));
            }
        }
        open.sort_by(|x, y| x.0.total_cmp(&y.0));
        let whole = ((u0, u1), (v0, v1));
        if let Some(&(_, a, b)) = open.first() {
            let mid = |k: &[f64], i: usize| 0.5 * (k[i] + k[i + 1]);
            best.offer(self.descend(p, at(mid(ku, a), mid(kv, b)), whole));
        }

        let mut looked = 0;
        for (bound, a, b) in open {
            if bound >= best.beaten_below(slack) {
                break;
            }
            if turned_box(window(a, b), &best.q) >= best.beaten_below(slack) {
                continue;
            }
            if pu.max(pv) > STACK_DEGREE {
                self.sampled(p, (ku[a], ku[a + 1]), (kv[b], kv[b + 1]), &mut best);
                continue;
            }
            let mut stack = vec![self.patch(p, a, b)];
            while let Some(patch) = stack.pop() {
                if patch.bound >= best.beaten_below(slack)
                    || turned_box(patch.points(), &best.q) >= best.beaten_below(slack)
                {
                    continue;
                }
                looked += 1;
                let inside = (patch.u, patch.v);
                let middle = at(0.5 * (patch.u.0 + patch.u.1), 0.5 * (patch.v.0 + patch.v.1));
                if patch.is_convex() {
                    best.offer(self.descend(p, middle, inside));
                    continue;
                }
                if middle.d2 < best.d2 {
                    best.offer(self.descend(p, middle, whole));
                }
                if looked > MOST {
                    break;
                }
                let (x, y) = patch.halves();
                // The nearer half is looked at first.
                let (x, y) = if x.bound < y.bound { (y, x) } else { (x, y) };
                stack.push(x);
                stack.push(y);
            }
        }
        (best.u, best.v, best.d2.sqrt())
    }

    /// The lowest squared distance from `p` Newton's method reaches from
    /// `from` without leaving `inside`, never going up.
    fn descend(&self, p: &Point3, from: Best, inside: ((f64, f64), (f64, f64))) -> Best {
        let ((u0, u1), (v0, v1)) = inside;
        let mut now = from;
        for _ in 0..40 {
            let e = self.evaluate_derivatives(now.u, now.v, 2, 2);
            let z = Vector3::ZERO;
            let (su, sv) = (e.du.unwrap_or(z), e.dv.unwrap_or(z));
            let (gu, gv) = (now.q.dot(&su), now.q.dot(&sv));
            let (e1, f1, g1) = (su.dot(&su), su.dot(&sv), sv.dot(&sv));
            let a = e1 + now.q.dot(&e.duu.unwrap_or(z));
            let b = f1 + now.q.dot(&e.duv.unwrap_or(z));
            let c = g1 + now.q.dot(&e.dvv.unwrap_or(z));
            // A side the slope pushes against holds its parameter.
            let held_u = (now.u <= u0 && gu >= 0.0) || (now.u >= u1 && gu <= 0.0);
            let held_v = (now.v <= v0 && gv >= 0.0) || (now.v >= v1 && gv <= 0.0);
            let one = |g: f64, bent: f64, flat: f64| {
                let h = if bent > 1e-3 * flat { bent } else { flat };
                if h > 0.0 {
                    -g / h
                } else {
                    0.0
                }
            };
            let both = |a: f64, b: f64, c: f64| {
                let det = a * c - b * b;
                (a > 0.0 && det > 1e-12 * a * c)
                    .then(|| ((b * gv - c * gu) / det, (b * gu - a * gv) / det))
            };
            let (du, dv) = match (held_u, held_v) {
                (true, true) => break,
                (true, false) => (0.0, one(gv, c, g1)),
                (false, true) => (one(gu, a, e1), 0.0),
                // Where the distance is not convex, the squares alone.
                (false, false) => both(a, b, c)
                    .or_else(|| both(e1, f1, g1))
                    .unwrap_or((one(gu, a, e1), one(gv, c, g1))),
            };
            let mut share = 1.0;
            let mut next = None;
            for _ in 0..30 {
                let u = (now.u + share * du).clamp(u0, u1);
                let v = (now.v + share * dv).clamp(v0, v1);
                if u == now.u && v == now.v {
                    break;
                }
                let q = self.evaluate_derivatives(u, v, 0, 0).point - *p;
                let d2 = q.magnitude_squared();
                if d2 < now.d2 {
                    next = Some(Best { u, v, q, d2 });
                    break;
                }
                share *= 0.5;
            }
            let Some(next) = next else { break };
            let moved = (next.q - now.q).magnitude_squared();
            now = next;
            if moved <= 1e-30 * (1.0 + now.d2) {
                break;
            }
        }
        now
    }

    /// The patch over the spans `a` and `b`, seen from `p`.
    fn patch(&self, p: &Point3, a: usize, b: usize) -> Patch {
        let (du, dv) = (self.degree_u, self.degree_v);
        let n = dv + 1;
        let mut c = vec![[0.0; 4]; (du + 1) * n];
        let mut line = [[0.0; 4]; STACK_DEGREE + 1];
        for i in 0..=du {
            for (j, l) in line[..n].iter_mut().enumerate() {
                let (i, j) = (a - du + i, b - dv + j);
                let (q, w) = (self.control_points[i][j] - *p, self.weights[i][j]);
                *l = [q.x * w, q.y * w, q.z * w, w];
            }
            bernstein_piece(self.knots_v.values(), dv, b, &mut line);
            c[i * n..(i + 1) * n].copy_from_slice(&line[..n]);
        }
        for j in 0..n {
            for i in 0..=du {
                line[i] = c[i * n + j];
            }
            bernstein_piece(self.knots_u.values(), du, a, &mut line);
            for i in 0..=du {
                c[i * n + j] = line[i];
            }
        }
        let (ku, kv) = (self.knots_u.values(), self.knots_v.values());
        Patch::over(c, n, (ku[a], ku[a + 1]), (kv[b], kv[b + 1]))
    }

    /// Offers `best` the lowest point reached from a grid over a span too
    /// high in degree for a [`Patch`].
    fn sampled(&self, p: &Point3, u: (f64, f64), v: (f64, f64), best: &mut Best) {
        let (nu, nv) = (2 * self.degree_u, 2 * self.degree_v);
        for i in 0..nu * nv {
            let share = |k: usize, n: usize| (k as f64 + 0.5) / n as f64;
            let u = u.0 + (u.1 - u.0) * share(i / nv, nu);
            let v = v.0 + (v.1 - v.0) * share(i % nv, nv);
            let q = self.evaluate_derivatives(u, v, 0, 0).point - *p;
            let d2 = q.magnitude_squared();
            best.offer(self.descend(p, Best { u, v, q, d2 }, self.parameter_bounds()));
        }
    }
}

impl Best {
    fn offer(&mut self, other: Best) {
        if other.d2 < self.d2 {
            *self = other;
        }
    }

    /// The squared distance below which a point is nearer by more than
    /// `slack`.
    fn beaten_below(&self, slack: f64) -> f64 {
        let d = (self.d2.sqrt() - slack).max(0.0);
        (d * d).min(self.d2 * (1.0 - 1e-12))
    }
}

/// The least squared distance from the origin to the box round `points`.
fn plain_box(points: impl Iterator<Item = Vector3>) -> f64 {
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for p in points {
        for (x, v) in [p.x, p.y, p.z].into_iter().enumerate() {
            lo[x] = lo[x].min(v);
            hi[x] = hi[x].max(v);
        }
    }
    (0..3).map(|x| lo[x].max(-hi[x]).max(0.0).powi(2)).sum()
}

/// The same with one side of the box square to `towards`.
fn turned_box(points: impl Iterator<Item = Vector3>, towards: &Vector3) -> f64 {
    let Ok(a) = towards.normalize() else {
        return 0.0;
    };
    let Ok(b) = a.perpendicular().normalize() else {
        return 0.0;
    };
    let c = a.cross(&b);
    plain_box(points.map(|p| Vector3::new(p.dot(&a), p.dot(&b), p.dot(&c))))
}

/// An interval, wide enough to hold what it stands for.
#[derive(Clone, Copy)]
struct Span(f64, f64);

impl Span {
    fn of(values: impl Iterator<Item = f64>) -> Span {
        values.fold(Span(f64::INFINITY, f64::NEG_INFINITY), |s, v| {
            Span(s.0.min(v), s.1.max(v))
        })
    }
    fn plus(self, o: Span) -> Span {
        Span(self.0 + o.0, self.1 + o.1)
    }
    fn less(self, o: Span) -> Span {
        Span(self.0 - o.1, self.1 - o.0)
    }
    fn times(self, o: Span) -> Span {
        Span::of([self.0 * o.0, self.0 * o.1, self.1 * o.0, self.1 * o.1].into_iter())
    }
    fn squared(self) -> Span {
        let (a, b) = (self.0 * self.0, self.1 * self.1);
        let least = if self.0 <= 0.0 && self.1 >= 0.0 {
            0.0
        } else {
            a.min(b)
        };
        Span(least, a.max(b))
    }
    fn furthest(self) -> f64 {
        self.0.abs().max(self.1.abs())
    }
}

impl Patch {
    fn over(c: Vec<H>, n: usize, u: (f64, f64), v: (f64, f64)) -> Patch {
        let mut patch = Patch {
            c,
            n,
            u,
            v,
            bound: 0.0,
        };
        patch.bound = plain_box(patch.points());
        patch
    }

    fn points(&self) -> impl Iterator<Item = Vector3> + '_ {
        self.c.iter().map(|c| Vector3::new(c[0], c[1], c[2]) / c[3])
    }

    /// The two halves, across the way the patch is longer.
    fn halves(&self) -> (Patch, Patch) {
        let n = self.n;
        let m = self.c.len() / n;
        let step = |a: &H, b: &H| {
            let p = |c: &H| Vector3::new(c[0], c[1], c[2]) / c[3];
            (p(b) - p(a)).magnitude_squared()
        };
        let (mut along_u, mut along_v) = (0.0f64, 0.0f64);
        for j in 0..n {
            along_u = along_u.max(
                (1..m)
                    .map(|i| step(&self.c[(i - 1) * n + j], &self.c[i * n + j]))
                    .sum::<f64>()
                    * m as f64,
            );
        }
        for i in 0..m {
            along_v = along_v.max(
                (1..n)
                    .map(|j| step(&self.c[i * n + j - 1], &self.c[i * n + j]))
                    .sum::<f64>()
                    * n as f64,
            );
        }
        let across_u = along_u >= along_v;
        // `lines` runs of `count` control points, `next` apart along a run.
        let (lines, count, next, start) = if across_u { (n, m, n, 1) } else { (m, n, 1, n) };
        let (mut left, mut right) = (self.c.clone(), self.c.clone());
        for l in 0..lines {
            let at = |k: usize| l * start + k * next;
            for r in (0..count - 1).rev() {
                for k in 0..=r {
                    right[at(k)] = mix(&right[at(k)], &right[at(k + 1)], 0.5);
                }
                left[at(count - 1 - r)] = right[at(0)];
            }
        }
        let cut = |(a, b): (f64, f64)| ((a, 0.5 * (a + b)), (0.5 * (a + b), b));
        let ((ul, ur), (vl, vr)) = if across_u {
            (cut(self.u), (self.v, self.v))
        } else {
            ((self.u, self.u), cut(self.v))
        };
        (Patch::over(left, n, ul, vl), Patch::over(right, n, ur, vr))
    }

    /// Whether half the squared distance is seen to be convex all over the
    /// patch, in parameters that run from 0 to 1 across it.
    fn is_convex(&self) -> bool {
        let n = self.n;
        let m = self.c.len() / n;
        let (du, dv) = ((m - 1) as f64, (n - 1) as f64);
        let c = &self.c;
        let w = Span::of(c.iter().map(|c| c[3]));
        let over = Span(1.0 / w.1, 1.0 / w.0);
        // Bounds of a derivative of the weighted coordinate `x`.
        let u1 = |x: usize| Span::of((0..(m - 1) * n).map(|k| du * (c[k + n][x] - c[k][x])));
        let v1 = |x: usize| {
            let rows = (0..m).flat_map(|i| (1..n).map(move |j| i * n + j));
            Span::of(rows.map(|k| dv * (c[k][x] - c[k - 1][x])))
        };
        let nothing = Span(0.0, 0.0);
        let u2 = |x: usize| {
            if m < 3 {
                return nothing;
            }
            let k = (0..(m - 2) * n).map(|k| c[k + 2 * n][x] - 2.0 * c[k + n][x] + c[k][x]);
            Span::of(k.map(|d| du * (du - 1.0) * d))
        };
        let v2 = |x: usize| {
            if n < 3 {
                return nothing;
            }
            let rows = (0..m).flat_map(|i| (2..n).map(move |j| i * n + j));
            Span::of(rows.map(|k| dv * (dv - 1.0) * (c[k][x] - 2.0 * c[k - 1][x] + c[k - 2][x])))
        };
        let uv = |x: usize| {
            let rows = (1..m).flat_map(|i| (1..n).map(move |j| i * n + j));
            let twist = rows.map(|k| c[k][x] - c[k - 1][x] - c[k - n][x] + c[k - n - 1][x]);
            Span::of(twist.map(|d| du * dv * d))
        };
        if m < 2 || n < 2 {
            return false;
        }
        let (wu, wv, wuu, wuv, wvv) = (u1(3), v1(3), u2(3), uv(3), v2(3));
        let two = Span(2.0, 2.0);
        let (mut a, mut b, mut d) = (nothing, nothing, nothing);
        for x in 0..3 {
            // The surface is A / w; the quotient rule for each derivative.
            let s = Span::of(c.iter().map(|c| c[x] / c[3]));
            let su = u1(x).less(s.times(wu)).times(over);
            let sv = v1(x).less(s.times(wv)).times(over);
            let suu = u2(x)
                .less(two.times(su.times(wu)))
                .less(s.times(wuu))
                .times(over);
            let svv = v2(x)
                .less(two.times(sv.times(wv)))
                .less(s.times(wvv))
                .times(over);
            let suv = uv(x)
                .less(su.times(wv))
                .less(sv.times(wu))
                .less(s.times(wuv))
                .times(over);
            a = a.plus(su.squared()).plus(s.times(suu));
            d = d.plus(sv.squared()).plus(s.times(svv));
            b = b.plus(su.times(sv)).plus(s.times(suv));
        }
        a.0 > 0.0 && d.0 > 0.0 && a.0 * d.0 > b.furthest().powi(2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::nurbs::NurbsSurface;

    /// A wavy surface with uneven knots and weights, `n` spans each way.
    fn wavy(n: usize, p: usize, high: f64) -> NurbsSurface {
        let count = n + p;
        let knots: Vec<f64> = (0..count + p + 1)
            .map(|i| i.clamp(p, count) as f64 - p as f64)
            .map(|x| 2.0 + x + 0.2 * (x * 1.3).sin().min(x))
            .collect();
        let net = (0..count)
            .map(|i| {
                (0..count)
                    .map(|j| {
                        let (x, y) = (i as f64, j as f64);
                        Point3::new(x, y, high * (1.1 * x).sin() * (0.8 * y).cos())
                    })
                    .collect()
            })
            .collect();
        let weights = (0..count)
            .map(|i| {
                (0..count)
                    .map(|j| 1.0 + 0.4 * ((3 * i + j) % 4) as f64)
                    .collect()
            })
            .collect();
        NurbsSurface::new(net, weights, knots.clone(), knots, p, p).unwrap()
    }

    #[test]
    fn a_patch_is_the_surface_and_so_are_its_halves() {
        let s = wavy(4, 3, 2.0);
        let from = Point3::new(1.0, 2.0, 3.0);
        let whole = s.patch(&from, 4, 5);
        let (x, y) = whole.halves();
        for patch in [whole, x, y] {
            for (corner, u, v) in [
                (0, patch.u.0, patch.v.0),
                (3, patch.u.0, patch.v.1),
                (12, patch.u.1, patch.v.0),
                (15, patch.u.1, patch.v.1),
            ] {
                let q = patch.points().nth(corner).unwrap() + from;
                assert!(q.distance(&s.evaluate(u, v).point) < 1e-12);
            }
        }
    }

    #[test]
    fn no_point_of_the_surface_is_nearer() {
        for (n, p, high) in [(1, 7, 25.0), (5, 3, 2.0), (6, 2, 1.0), (4, 1, 1.0)] {
            let s = wavy(n, p, high);
            let ((u0, u1), (v0, v1)) = s.parameter_bounds();
            const M: usize = 120;
            let share = |a: f64, b: f64, k: usize| a + (b - a) * k as f64 / M as f64;
            let fine: Vec<Point3> = (0..(M + 1) * (M + 1))
                .map(|i| {
                    s.evaluate(share(u0, u1, i / (M + 1)), share(v0, v1, i % (M + 1)))
                        .point
                })
                .collect();
            let half = 0.5 * (n + p) as f64;
            for i in 0..150 {
                let t = i as f64;
                let q = Point3::new(
                    half * (1.0 + 1.3 * (1.7 * t).sin()),
                    half * (1.0 + 1.3 * (2.3 * t).cos()),
                    3.0 * (0.9 * t).sin(),
                );
                let (u, v, d) = s.closest_point(&q, 1e-9);
                assert!((s.evaluate(u, v).point.distance(&q) - d).abs() < 1e-12);
                let least = fine
                    .iter()
                    .map(|f| f.distance(&q))
                    .fold(f64::INFINITY, f64::min);
                assert!(
                    d <= least + 1e-9,
                    "degree {p}, {i}: {d}, another at {least}"
                );
            }
        }
    }

    #[test]
    fn convex_is_said_only_where_it_is() {
        // A flat square seen from above it: convex all over.
        let flat = |bend: f64| {
            let net = (0..3)
                .map(|i| {
                    (0..3)
                        .map(|j| {
                            let up = if i == 1 && j == 1 { bend } else { 0.0 };
                            Point3::new(i as f64, j as f64, up)
                        })
                        .collect()
                })
                .collect();
            let k = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
            NurbsSurface::new(net, vec![vec![1.0; 3]; 3], k.clone(), k, 2, 2).unwrap()
        };
        let above = Point3::new(1.0, 1.0, 5.0);
        assert!(flat(0.0).patch(&above, 2, 2).is_convex());
        // Arched under it with less radius than its distance: a highest point
        // in the middle, and lower ones all round.
        assert!(!flat(-8.0).patch(&above, 2, 2).is_convex());
    }
}

//! The proof against exact fractions: what it works out in intervals, and what
//! it says of patches planted a hair inside and outside the margin.

use super::*;
use crate::math::bspline::KnotVector;
use crate::math::nurbs::NurbsSurface;
use crate::operations::boolean_general::tol;
use num_bigint::BigInt;
use num_rational::BigRational as Q;
use num_traits::{One, Signed, Zero};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

const M: f64 = 10.0 * tol::BAND;
const EVERYWHERE: Box3 = (Point3::new(-1e9, -1e9, -1e9), Point3::new(1e9, 1e9, 1e9));

fn q(x: f64) -> Q {
    Q::from_float(x).expect("finite")
}

/// The square root, `2^-200` or less below it.
fn root(x: &Q) -> Q {
    assert!(!x.is_negative());
    let two = BigInt::one() << 200u32;
    let n = (x.numer() * x.denom() * &two * &two).sqrt();
    Q::new(n, x.denom() * two)
}

/// Sine and cosine to about `1e-60`.
fn sin_cos(x: f64) -> (Q, Q) {
    sin_cos_of(q(x))
}

fn sin_cos_of(x: Q) -> (Q, Q) {
    let (mut term, mut s, mut c) = (Q::one(), Q::zero(), Q::zero());
    for k in 0..48 {
        let signed = if k % 4 < 2 {
            term.clone()
        } else {
            -term.clone()
        };
        if k % 2 == 0 {
            c += signed;
        } else {
            s += signed;
        }
        term = term * &x / Q::from_integer((k + 1).into());
    }
    (s, c)
}

type P3 = [Q; 3];

fn p3(p: Vector3) -> P3 {
    [q(p.x), q(p.y), q(p.z)]
}

fn dot(a: &P3, b: &P3) -> Q {
    &a[0] * &b[0] + &a[1] * &b[1] + &a[2] * &b[2]
}

/// The true distance from `p` to `on`, to `2^-190` or so.
fn distance(on: &AnalyticSurface, p: &P3) -> Q {
    let f = on.frame();
    let (o, z) = (p3(f.origin), p3(f.z));
    let w: P3 = std::array::from_fn(|i| &p[i] - &o[i]);
    let zz = dot(&z, &z);
    let h = dot(&w, &z) / root(&zz);
    let ww = dot(&w, &w);
    let rho = root(&(&ww - dot(&w, &z) * dot(&w, &z) / &zz).max(Q::zero()));
    match *on {
        AnalyticSurface::Plane { .. } => h.abs(),
        AnalyticSurface::Cylinder { radius, .. } => (rho - q(radius)).abs(),
        AnalyticSurface::Sphere { radius, .. } => (root(&ww) - q(radius)).abs(),
        AnalyticSurface::Cone { half_angle, .. } => {
            let (s, c) = sin_cos(half_angle);
            if (&rho * &s + &h * &c).is_negative() {
                root(&ww)
            } else {
                (rho * c - h * s).abs()
            }
        }
        AnalyticSurface::Torus { major, minor, .. } => {
            let a = rho - q(major);
            (root(&(&a * &a + &h * &h)) - q(minor)).abs()
        }
        AnalyticSurface::Revolved { .. } | AnalyticSurface::Helicoid { .. } => {
            unreachable!("no root of a square gives it")
        }
    }
}

fn patch(
    points: Vec<Vec<Point3>>,
    weights: Vec<Vec<f64>>,
    k: [(Vec<f64>, usize); 2],
) -> GeneralNurbsSurface {
    let [(ku, p), (kv, r)] = k;
    GeneralNurbsSurface {
        nurbs: NurbsSurface {
            control_points: points,
            weights,
            knots_u: KnotVector::new(ku).expect("knots"),
            knots_v: KnotVector::new(kv).expect("knots"),
            degree_u: p,
            degree_v: r,
        },
    }
}

/// A clamped spline's knots over 0..1, some of the inner ones doubled.
fn knots(rng: &mut StdRng, p: usize, n: usize) -> Vec<f64> {
    let mut inner: Vec<f64> = (0..n - p - 1).map(|_| rng.gen_range(0.05..0.95)).collect();
    inner.sort_by(f64::total_cmp);
    if p > 1 && inner.len() > 1 && rng.gen_bool(0.3) {
        inner[1] = inner[0];
    }
    let mut k = vec![0.0; p + 1];
    k.extend(inner);
    k.extend(vec![1.0; p + 1]);
    k
}

/// A random sheet about `at`, some 10 mm across.
fn sheet(rng: &mut StdRng, at: Point3) -> GeneralNurbsSurface {
    let (p, r) = (rng.gen_range(1..=3), rng.gen_range(1..=3));
    let (nu, nv) = (p + rng.gen_range(1..=3), r + rng.gen_range(1..=2));
    let (x, y) = (unit(rng), unit(rng));
    let (y, z) = {
        let z = x.cross(&y).normalize().expect("two directions");
        (z.cross(&x), z)
    };
    let mut points = Vec::new();
    let mut weights = Vec::new();
    for i in 0..nu {
        let mut row = Vec::new();
        let mut ws = Vec::new();
        for j in 0..nv {
            let (a, b) = (
                10.0 * i as f64 / (nu - 1) as f64 - 5.0,
                10.0 * j as f64 / (nv - 1) as f64 - 5.0,
            );
            row.push(at + x * a + y * b + z * rng.gen_range(-1.5..1.5));
            ws.push(rng.gen_range(0.4..2.5));
        }
        points.push(row);
        weights.push(ws);
    }
    let k = [(knots(rng, p, nu), p), (knots(rng, r, nv), r)];
    patch(points, weights, k)
}

fn unit(rng: &mut StdRng) -> Vector3 {
    loop {
        let v = Vector3::new(
            rng.gen_range(-1.0..1.0),
            rng.gen_range(-1.0..1.0),
            rng.gen_range(-1.0..1.0),
        );
        if v.magnitude() > 0.2 {
            return v.normalize().expect("long enough");
        }
    }
}

/// The point of the spline at `(u, v)`, exactly.
fn exact_point(s: &NurbsSurface, u: f64, v: f64) -> P3 {
    let basis = |k: &[f64], p: usize, n: usize, t: f64| -> Vec<Q> {
        let s = (p..n)
            .rev()
            .find(|&s| k[s] < k[s + 1] && k[s] <= t)
            .expect("in range");
        let mut b = vec![Q::zero(); n];
        b[s] = Q::one();
        for d in 1..=p {
            for i in s - d..=s {
                let left = if k[i + d] > k[i] && i + d > s {
                    b[i].clone() * (q(t) - q(k[i])) / (q(k[i + d]) - q(k[i]))
                } else {
                    Q::zero()
                };
                let right = if i < s && k[i + d + 1] > k[i + 1] {
                    b[i + 1].clone() * (q(k[i + d + 1]) - q(t)) / (q(k[i + d + 1]) - q(k[i + 1]))
                } else {
                    Q::zero()
                };
                b[i] = left + right;
            }
        }
        b
    };
    let (nu, nv) = (s.control_points.len(), s.control_points[0].len());
    let bu = basis(s.knots_u.values(), s.degree_u, nu, u);
    let bv = basis(s.knots_v.values(), s.degree_v, nv, v);
    let mut sum = [Q::zero(), Q::zero(), Q::zero()];
    let mut weight = Q::zero();
    for i in 0..nu {
        for j in 0..nv {
            let b = &bu[i] * &bv[j] * q(s.weights[i][j]);
            if b.is_zero() {
                continue;
            }
            let p = p3(s.control_points[i][j]);
            for c in 0..3 {
                sum[c] += &b * &p[c];
            }
            weight += b;
        }
    }
    sum.map(|x| x / &weight)
}

/// Where on the sheet it comes nearest `on`, about.
fn nearest(s: &GeneralNurbsSurface, on: &AnalyticSurface) -> (f64, f64) {
    let at = |u: f64, v: f64| on.distance(s.point_at(u, v).expect("point"));
    let mut best = (f64::INFINITY, 0.0, 0.0);
    for i in 0..=32 {
        for j in 0..=32 {
            let (u, v) = (i as f64 / 32.0, j as f64 / 32.0);
            let d = at(u, v);
            if d < best.0 {
                best = (d, u, v);
            }
        }
    }
    let mut step = 1.0 / 64.0;
    while step > 1e-9 {
        let from = best;
        for (du, dv) in [
            (1.0, 0.0),
            (-1.0, 0.0),
            (0.0, 1.0),
            (0.0, -1.0),
            (1.0, 1.0),
            (1.0, -1.0),
            (-1.0, 1.0),
            (-1.0, -1.0),
        ] {
            let (u, v) = (from.1 + du * step, from.2 + dv * step);
            if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
                let d = at(u, v);
                if d < best.0 {
                    best = (d, u, v);
                }
            }
        }
        if best.0 >= from.0 {
            step *= 0.5;
        }
    }
    (best.1, best.2)
}

/// A random surface of each kind some way off `at`, wholly on one side of a
/// 10 mm sheet there or about it.
fn surfaces(rng: &mut StdRng, at: Point3) -> Vec<AnalyticSurface> {
    let mut off = |by: std::ops::Range<f64>| at + unit(rng) * rng.gen_range(by);
    let (a, b, c, d, e, f, g, h) = (
        off(9.0..14.0),
        off(14.0..22.0),
        off(0.0..2.0),
        off(14.0..22.0),
        off(0.0..2.0),
        off(20.0..30.0),
        off(16.0..26.0),
        off(0.0..1.0),
    );
    let axis = unit(rng);
    vec![
        AnalyticSurface::plane(a, a - at).expect("plane"),
        AnalyticSurface::cylinder(b, (b - at).cross(&axis), rng.gen_range(3.0..6.0))
            .expect("cylinder"),
        AnalyticSurface::cylinder(c, axis, rng.gen_range(12.0..20.0)).expect("cylinder"),
        AnalyticSurface::sphere(d, rng.gen_range(3.0..6.0)).expect("ball"),
        AnalyticSurface::sphere(e, rng.gen_range(12.0..20.0)).expect("ball"),
        AnalyticSurface::cone(f, f - at + axis * 6.0, rng.gen_range(0.3..1.2)).expect("cone"),
        AnalyticSurface::cone(f, at - f, rng.gen_range(0.9..1.3)).expect("cone"),
        AnalyticSurface::torus(
            g,
            (g - at).cross(&axis),
            rng.gen_range(5.0..7.0),
            rng.gen_range(1.0..2.0),
        )
        .expect("ring"),
        AnalyticSurface::torus(h, axis, rng.gen_range(16.0..20.0), rng.gen_range(2.0..4.0))
            .expect("ring"),
        AnalyticSurface::torus(
            at + axis * 0.5 + axis.perpendicular() * 40.0,
            axis,
            40.0,
            rng.gen_range(9.0..14.0),
        )
        .expect("ring"),
    ]
}

/// Whether the surface's nearest point to `p` is a cone's apex: the proof
/// takes the cone's skin on past it there, and asks for up to `1 / sin` of its
/// half angle times the margin.
fn by_the_apex(on: &AnalyticSurface, p: Point3) -> bool {
    matches!(on, AnalyticSurface::Cone { frame, .. } if on.foot(p).distance(&frame.origin) < 1e-6)
}

/// `on` moved or resized so that `p`, now `d` from it, is `want` from it on
/// the side it is on.
fn moved(on: &AnalyticSurface, p: Point3, want: f64) -> AnalyticSurface {
    let mut on = *on;
    let signed = |s: &AnalyticSurface| {
        let d = s.distance(p);
        s.normal_near(p)
            .map_or(d, |n| if (p - s.foot(p)).dot(&n) < 0.0 { -d } else { d })
    };
    let on_apex = by_the_apex(&on, p);
    let d = signed(&on);
    let by = d - want * d.signum();
    match &mut on {
        AnalyticSurface::Plane { frame } => frame.origin = frame.origin + frame.z * by,
        AnalyticSurface::Cylinder { radius, .. } | AnalyticSurface::Sphere { radius, .. } => {
            *radius += by
        }
        AnalyticSurface::Cone { frame, half_angle } => {
            let w = p - frame.origin;
            frame.origin = if on_apex {
                p - w.normalize().unwrap_or(-frame.z) * want
            } else {
                frame.origin - frame.z * (by / half_angle.sin())
            };
        }
        AnalyticSurface::Torus { minor, .. } => *minor += by,
        AnalyticSurface::Revolved { .. } | AnalyticSurface::Helicoid { .. } => {
            unreachable!("not among the planted")
        }
    }
    on
}

fn against(on: AnalyticSurface) -> Against {
    Against {
        on,
        bbox: EVERYWHERE,
        margin: M,
        left: Cell::new(WORK),
    }
}

/// How the planted sheets came out.
#[derive(Default)]
struct Tally {
    within: usize,
    past: usize,
    proved: usize,
    false_proofs: usize,
    missed: Vec<(&'static str, f64)>,
}

/// One random sheet against every surface, each set so that the sheet comes to
/// a set part of the margin from it.
fn planted(k: usize) -> Tally {
    let mut rng = StdRng::seed_from_u64(20_261_223 + k as u64);
    let mut out = Tally::default();
    let at = unit(&mut rng) * [0.0, 100.0, 1e4][k % 3];
    let s = sheet(&mut rng, at);
    for on in surfaces(&mut rng, at) {
        for part in [0.0, 0.5, 0.999, 1.0 - 1e-6, 1.0, 1.0 + 1e-6, 1.02, 3.0, 1e4] {
            // Twice over: the nearest point moves with the surface.
            let mut set = on;
            for _ in 0..3 {
                let foot = nearest(&s, &set);
                let p = s.point_at(foot.0, foot.1).expect("point");
                set = moved(&set, p, part * M);
            }
            let size = match set {
                AnalyticSurface::Cylinder { radius, .. }
                | AnalyticSurface::Sphere { radius, .. } => radius,
                AnalyticSurface::Torus { major, minor, .. } => minor.min(major - minor),
                _ => 1.0,
            };
            if size <= 0.01 {
                continue;
            }
            let said = surface_clear(&s, &against(set));
            let foot = nearest(&s, &set);
            let gap = distance(&set, &exact_point(&s.nurbs, foot.0, foot.1));
            if gap <= q(M) {
                out.within += 1;
                if said {
                    out.false_proofs += 1;
                    eprintln!("FALSE PROOF: sheet {k}, {} at {part}", set.kind());
                }
            } else if gap >= q(1.02 * M) && !by_the_apex(&set, s.point_at(foot.0, foot.1).unwrap())
            {
                // Clear, so far as the search for its nearest point tells.
                out.past += 1;
                if said {
                    out.proved += 1;
                } else {
                    out.missed.push((set.kind(), part));
                }
            }
        }
    }
    out
}

/// Random sheets, each surface set so the sheet comes to a set part of the
/// margin: none that comes within it, by exact fractions, is ever said clear,
/// and nearly all past it by a fiftieth are, but by a cone's apex.
#[test]
fn no_sheet_within_the_margin_is_said_clear() {
    use rayon::prelude::*;
    let all: Vec<Tally> = (0..60).into_par_iter().map(planted).collect();
    let sum = |f: fn(&Tally) -> usize| all.iter().map(f).sum::<usize>();
    let (within, past, proved) = (sum(|t| t.within), sum(|t| t.past), sum(|t| t.proved));
    let missed: Vec<_> = all.iter().flat_map(|t| &t.missed).collect();
    eprintln!("within {within}, past {past}, proved {proved}, missed {missed:?}");
    assert_eq!(sum(|t| t.false_proofs), 0);
    assert!(within > 1500, "{within} within the margin");
    assert!(
        past > 1000 && proved * 100 >= past * 98,
        "{proved} of {past} proved, missed {missed:?}"
    );
}

/// Bernstein coefficients in fractions.
type Exact = (usize, usize, Vec<Q>);

fn exact_times(a: &Exact, b: &Exact) -> Exact {
    let choose = |n: usize, k: usize| {
        (0..k).fold(Q::one(), |c, i| {
            c * Q::from_integer((n - i).into()) / Q::from_integer((i + 1).into())
        })
    };
    let (p, r) = (a.0 + b.0, a.1 + b.1);
    let mut out = vec![Q::zero(); (p + 1) * (r + 1)];
    for (x, ca) in a.2.iter().enumerate() {
        for (y, cb) in b.2.iter().enumerate() {
            let (i, j) = (x / (a.1 + 1), x % (a.1 + 1));
            let (k, l) = (y / (b.1 + 1), y % (b.1 + 1));
            out[(i + k) * (r + 1) + j + l] +=
                ca * cb * choose(a.0, i) * choose(a.1, j) * choose(b.0, k) * choose(b.1, l)
                    / (choose(p, i + k) * choose(r, j + l));
        }
    }
    (p, r, out)
}

fn exact_sum(terms: &[(Q, &Exact)]) -> Exact {
    let first = terms[0].1;
    let at = (0..first.2.len())
        .map(|i| terms.iter().fold(Q::zero(), |s, (k, g)| s + k * &g.2[i]))
        .collect();
    (first.0, first.1, at)
}

fn holds(g: &Grid, e: &Exact, what: &str) -> f64 {
    assert_eq!((g.p, g.q, g.at.len()), (e.0, e.1, e.2.len()), "{what}");
    let mut widest = 0.0_f64;
    for (i, x) in g.at.iter().zip(&e.2) {
        assert!(
            q(i.lo()) <= *x && *x <= q(i.hi()),
            "{what}: {i:?} misses {x}"
        );
        widest = widest.max(i.width());
    }
    widest
}

/// `s` with its numbers short: fractions made of them stay short, and doubles
/// still round nearly every product and every division by a knot span.
fn on_a_grid(mut s: NurbsSurface) -> NurbsSurface {
    let to = |x: f64, n: f64| (x * n).round() / n;
    for p in s.control_points.iter_mut().flatten() {
        *p = Point3::new(
            to(p.x, 1_048_576.0),
            to(p.y, 1_048_576.0),
            to(p.z, 1_048_576.0),
        );
    }
    for w in s.weights.iter_mut().flatten() {
        *w = to(*w, 1024.0).max(1.0 / 1024.0);
    }
    for k in [&mut s.knots_u, &mut s.knots_v] {
        let short = k.values().iter().map(|&x| to(x, 1024.0)).collect();
        *k = KnotVector::new(short).expect("knots");
    }
    s
}

/// Every coefficient of every equation, in intervals, holds the exact one:
/// from the knots and control points on, through insertion and products.
#[test]
fn every_coefficient_holds_the_exact_one() {
    let mut rng = StdRng::seed_from_u64(7);
    let mut widest = 0.0_f64;
    let mut checked = 0;
    for k in 0..9 {
        let at = unit(&mut rng) * [0.0, 100.0, 1e4][k % 3];
        let s = on_a_grid(sheet(&mut rng, at).nurbs);
        let (p, r) = (s.degree_u, s.degree_v);
        let (ku, kv) = (s.knots_u.values(), s.knots_v.values());
        // One piece, by intervals and by the same blossom in fractions.
        let su = spans(ku, p, s.control_points.len()).expect("spans")[0];
        let sv = spans(kv, r, s.control_points[0].len()).expect("spans")[0];
        let mut net = vec![];
        let mut fractions: [Exact; 4] = std::array::from_fn(|_| (p, r, vec![]));
        for i in 0..=p {
            let mut row = vec![];
            let mut exact_row: Vec<[Q; 4]> = vec![];
            for j in sv - r..=sv {
                let column: Vec<Homogeneous> = (su - p..=su)
                    .map(|a| control(&s.control_points[a][j], s.weights[a][j]).expect("weight"))
                    .collect();
                row.push(bezier(&column, ku, p, su).expect("piece")[i]);
                let column: Vec<[Q; 4]> = (su - p..=su)
                    .map(|a| {
                        let w = q(s.weights[a][j]);
                        let [x, y, z] = p3(s.control_points[a][j]);
                        [x * &w, y * &w, z * &w, w]
                    })
                    .collect();
                exact_row.push(exact_blossom(&column, ku, p, su, i));
            }
            net.extend(bezier(&row, kv, r, sv).expect("piece"));
            for j in 0..=r {
                let x = exact_blossom(&exact_row, kv, r, sv, j);
                for (f, x) in fractions.iter_mut().zip(x) {
                    f.2.push(x);
                }
            }
        }
        let net = Net { p, q: r, at: net };
        let [x, y, z, w] = &fractions;
        let one = Q::one();
        // Along one axis, where a unit is exactly one.
        for axis in [[Vector3::X, -Vector3::Y, Vector3::Z][k / 3]] {
            let o = at + unit(&mut rng) * 12.0;
            let o = Point3::new(
                (o.x * 4096.0).round() / 4096.0,
                (o.y * 4096.0).round() / 4096.0,
                (o.z * 4096.0).round() / 4096.0,
            );
            let half = rng.gen_range(0.3..1.2);
            let kinds = [
                AnalyticSurface::plane(o, axis),
                AnalyticSurface::cylinder(o, axis, 4.7),
                AnalyticSurface::sphere(o, 5.3),
                AnalyticSurface::cone(o, axis, half),
                AnalyticSurface::torus(o, axis, 9.1, 2.3),
                AnalyticSurface::revolved(o, axis, Meridian::Ellipse { a: 6.3, b: 2.9 }),
            ];
            let shifted: Vec<Exact> = [x, y, z]
                .iter()
                .zip([o.x, o.y, o.z])
                .map(|(g, o)| exact_sum(&[(one.clone(), g), (-q(o), w)]))
                .collect();
            let zs = [q(axis.x), q(axis.y), q(axis.z)];
            let h = exact_sum(&[
                (zs[0].clone(), &shifted[0]),
                (zs[1].clone(), &shifted[1]),
                (zs[2].clone(), &shifted[2]),
            ]);
            let squares: Vec<Exact> = shifted.iter().map(|g| exact_times(g, g)).collect();
            let away = exact_sum(&[
                (one.clone(), &squares[0]),
                (one.clone(), &squares[1]),
                (one.clone(), &squares[2]),
            ]);
            let hh = exact_times(&h, &h);
            let rho = exact_sum(&[(one.clone(), &away), (-one.clone(), &hh)]);
            let ww = exact_times(w, w);
            let m = q(M);
            for on in kinds {
                let on = on.expect("surface");
                let got = ways(&net, &on, M).expect("low degree");
                let sq = |x: Q| &x * &x;
                // A ball is read about its centre whatever its axis.
                let want: Vec<Vec<Exact>> = match on {
                    AnalyticSurface::Plane { .. } => vec![
                        vec![exact_sum(&[(one.clone(), &h), (-m.clone(), w)])],
                        vec![exact_sum(&[(-one.clone(), &h), (-m.clone(), w)])],
                    ],
                    AnalyticSurface::Cylinder { radius: r, .. } => vec![
                        vec![exact_sum(&[(one.clone(), &rho), (-sq(q(r) + &m), &ww)])],
                        vec![exact_sum(&[(-one.clone(), &rho), (sq(q(r) - &m), &ww)])],
                    ],
                    AnalyticSurface::Sphere { radius: r, .. } => vec![
                        vec![exact_sum(&[(one.clone(), &away), (-sq(q(r) + &m), &ww)])],
                        vec![exact_sum(&[(-one.clone(), &away), (sq(q(r) - &m), &ww)])],
                    ],
                    AnalyticSurface::Cone { half_angle, .. } => {
                        let (s, c) = sin_cos(half_angle);
                        let past = exact_sum(&[(s.clone(), &h), (m.clone(), w)]);
                        let short = exact_sum(&[(s, &h), (-m.clone(), w)]);
                        let wide = exact_sum(&[(sq(c), &rho)]);
                        vec![
                            vec![exact_sum(&[(-one.clone(), &past)])],
                            vec![exact_sum(&[
                                (one.clone(), &wide),
                                (-one.clone(), &exact_times(&past, &past)),
                            ])],
                            vec![
                                short.clone(),
                                exact_sum(&[
                                    (one.clone(), &exact_times(&short, &short)),
                                    (-one.clone(), &wide),
                                ]),
                            ],
                        ]
                    }
                    AnalyticSurface::Torus { major, minor, .. } => {
                        let big = q(major);
                        let four = Q::from_integer(4.into());
                        let ring = exact_sum(&[(four * sq(big.clone()), &exact_times(&rho, &ww))]);
                        let tube = |t: Q| {
                            let s =
                                exact_sum(&[(one.clone(), &away), (sq(big.clone()) - sq(t), &ww)]);
                            exact_times(&s, &s)
                        };
                        vec![
                            vec![exact_sum(&[
                                (one.clone(), &tube(q(minor) + &m)),
                                (-one.clone(), &ring),
                            ])],
                            vec![exact_sum(&[
                                (one.clone(), &ring),
                                (-one.clone(), &tube(q(minor) - &m)),
                            ])],
                        ]
                    }
                    // `ρ² b² + h² a²` against `(1 ± m/b)² a² b²`, `b` the
                    // lesser half axis here.
                    AnalyticSurface::Revolved {
                        meridian: Meridian::Ellipse { a, b },
                        ..
                    } => {
                        let (a2, b2) = (sq(q(a)), sq(q(b)));
                        let of = exact_sum(&[(b2.clone(), &rho), (a2.clone(), &hh)]);
                        let by = |s: Q| sq(s) * &a2 * &b2;
                        let share = &m / q(b);
                        vec![
                            vec![exact_sum(&[(one.clone(), &of), (-by(&one + &share), &ww)])],
                            vec![exact_sum(&[(-one.clone(), &of), (by(&one - &share), &ww)])],
                        ]
                    }
                    AnalyticSurface::Revolved { .. } | AnalyticSurface::Helicoid { .. } => {
                        unreachable!("not among the kinds")
                    }
                };
                assert_eq!(got.len(), want.len(), "{}", on.kind());
                for (g, e) in got.iter().zip(&want) {
                    assert_eq!(g.all.len(), e.len());
                    for (g, e) in g.all.iter().zip(e) {
                        widest = widest.max(holds(g, e, on.kind()));
                        checked += e.2.len();
                    }
                }
            }
        }
    }
    eprintln!("{checked} coefficients, widest interval {widest:e}");
    assert!(checked > 1500, "{checked}");
}

fn exact_blossom(points: &[[Q; 4]], k: &[f64], p: usize, s: usize, j: usize) -> [Q; 4] {
    let mut d = points.to_vec();
    for r in 1..=p {
        let t = q(if r <= j { k[s + 1] } else { k[s] });
        for i in (r..=p).rev() {
            let (lo, hi) = (q(k[s - p + i]), q(k[s + 1 + i - r]));
            let on = (&t - &lo) / (&hi - &lo);
            d[i] = std::array::from_fn(|c| &d[i - 1][c] * (Q::one() - &on) + &d[i][c] * &on);
        }
    }
    d[p].clone()
}

/// A flat square of side `2h` about `at`, square to the unit `n`, as a sheet.
fn square(at: Point3, n: Vector3, h: f64) -> GeneralNurbsSurface {
    let x = n.perpendicular();
    let y = n.cross(&x);
    let c = |a: f64, b: f64| at + x * (a * h) + y * (b * h);
    patch(
        vec![
            vec![c(-1.0, -1.0), c(-1.0, 1.0)],
            vec![c(1.0, -1.0), c(1.0, 1.0)],
        ],
        vec![vec![1.0; 2]; 2],
        [(vec![0.0, 0.0, 1.0, 1.0], 1), (vec![0.0, 0.0, 1.0, 1.0], 1)],
    )
}

/// Each surface's own trap: where its equation says other than its distance.
#[test]
fn each_surface_is_read_as_the_surface_it_is() {
    let z = Vector3::Z;
    let up = |h: f64| Point3::new(0.0, 0.0, h);
    let cone = AnalyticSurface::cone(Point3::ZERO, z, 0.5).unwrap();
    let ring = AnalyticSurface::torus(Point3::ZERO, z, 10.0, 3.0).unwrap();
    let thick = AnalyticSurface::torus(Point3::ZERO, z, 3.0, 3.0).unwrap();
    let tube = AnalyticSurface::cylinder(Point3::ZERO, z, 5.0).unwrap();
    let hair = AnalyticSurface::cylinder(Point3::ZERO, z, 5e-6).unwrap();
    let ball = AnalyticSurface::sphere(Point3::ZERO, 5.0).unwrap();
    let floor = AnalyticSurface::plane(Point3::ZERO, z).unwrap();
    // tan 0.5 = 0.546: at height 10 the cone is 5.46 wide.
    for (what, s, on, clear) in [
        ("on the other nappe", square(up(-10.0), z, 4.0), cone, true),
        (
            "behind the apex, across the axis",
            square(up(-0.001), z, 4.0),
            cone,
            true,
        ),
        (
            "just behind the apex",
            square(up(-5e-6), z, 4.0),
            cone,
            false,
        ),
        // Less than the margin across: `(hs - m)^2` alone would pass it.
        ("a speck on the apex", square(up(0.0), z, 1e-6), cone, false),
        ("in the cone", square(up(10.0), z, 3.8), cone, true),
        ("across the cone", square(up(10.0), z, 4.5), cone, false),
        (
            "upright through the apex",
            square(up(0.0), Vector3::X, 4.0),
            cone,
            false,
        ),
        (
            "beside the cone",
            square(Point3::new(9.0, 0.0, 10.0), z, 1.0),
            cone,
            true,
        ),
        ("on a cylinder's axis", square(up(1.0), z, 3.4), tube, true),
        (
            "along a cylinder's axis",
            square(up(1.0), Vector3::X, 4.9),
            tube,
            true,
        ),
        (
            "a cylinder thinner than the margin",
            square(up(1.0), z, 1e-6),
            hair,
            false,
        ),
        (
            "through a ball's centre",
            square(up(0.0), z, 3.4),
            ball,
            true,
        ),
        ("across a ball", square(up(0.0), z, 3.6), ball, false),
        ("in a ring's hole", square(up(0.0), z, 4.9), ring, true),
        ("over a ring's hole", square(up(3.1), z, 40.0), ring, true),
        (
            "across a ring's tube",
            square(up(2.9), z, 40.0),
            ring,
            false,
        ),
        (
            "in a ring's tube",
            square(Point3::new(10.0, 0.0, 0.0), z, 1.5),
            ring,
            true,
        ),
        (
            "over a ring with no hole",
            square(up(9.0), z, 1.0),
            thick,
            false,
        ),
        ("under a plane", square(up(-1.0), z, 9.0), floor, true),
        ("over a plane", square(up(1.0), z, 9.0), floor, true),
        (
            "across a plane",
            square(up(0.0), Vector3::X, 1.0),
            floor,
            false,
        ),
    ] {
        assert_eq!(surface_clear(&s, &against(on)), clear, "{what}");
    }
}

/// A wall a set distance off a rod, along its whole height, near the origin
/// and 10 metres from it: the margin is a distance.
#[test]
fn a_wall_is_clear_from_just_past_the_margin() {
    for at in [Point3::ZERO, Point3::new(1e4, -1e4, 1e4)] {
        for (axis, r) in [(Vector3::Z, 5.0), (Vector3::new(0.6, 0.0, 0.8), 0.4)] {
            let rod = AnalyticSurface::cylinder(at, axis, r).unwrap();
            let x = axis.perpendicular();
            let y = axis.cross(&x);
            // Bulging towards the rod, nearest it at the middle.
            let wall = |gap: f64| {
                let c = |t: f64, d: f64, h: f64| at + x * (r + gap + d) + y * t + axis * h;
                let rail = |h: f64| vec![c(-6.0, 4.0, h), c(0.0, -4.0, h), c(6.0, 4.0, h)];
                patch(
                    vec![rail(-20.0), rail(20.0)],
                    vec![vec![1.0; 3]; 2],
                    [
                        (vec![0.0, 0.0, 1.0, 1.0], 1),
                        (vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0], 2),
                    ],
                )
            };
            assert!(
                !surface_clear(&wall(0.999 * M), &against(rod)),
                "{at:?} r {r}"
            );
            assert!(
                surface_clear(&wall(1.001 * M), &against(rod)),
                "{at:?} r {r}"
            );
        }
    }
}

/// A patch may pass one end of a face by its box and the rest by its surface.
#[test]
fn a_patch_is_clear_by_box_here_and_by_side_there() {
    let rod = AnalyticSurface::cylinder(Point3::ZERO, Vector3::Z, 5.0).unwrap();
    // Leans over the rod's top end, 1 mm above it, and stands off its side.
    let lean = patch(
        vec![
            vec![
                Point3::new(20.0, -9.0, -30.0),
                Point3::new(20.0, 9.0, -30.0),
            ],
            vec![Point3::new(20.0, -9.0, 11.0), Point3::new(20.0, 9.0, 11.0)],
            vec![
                Point3::new(-20.0, -9.0, 11.0),
                Point3::new(-20.0, 9.0, 11.0),
            ],
        ],
        vec![vec![1.0; 2]; 3],
        [
            (vec![0.0, 0.0, 0.5, 1.0, 1.0], 1),
            (vec![0.0, 0.0, 1.0, 1.0], 1),
        ],
    );
    let end = |top: f64| Against {
        on: rod,
        bbox: (Point3::new(-5.0, -5.0, -40.0), Point3::new(5.0, 5.0, top)),
        margin: M,
        left: Cell::new(WORK),
    };
    assert!(surface_clear(&lean, &end(10.0)));
    assert!(!surface_clear(&lean, &end(11.0)));
    assert!(!surface_clear(&lean, &end(11.0 - 0.9 * M)));
    assert!(surface_clear(&lean, &end(11.0 - 1.1 * M)));
}

/// Weights that are not all positive hold a patch in no hull.
#[test]
fn a_weight_not_positive_proves_nothing() {
    let floor = against(AnalyticSurface::plane(Point3::ZERO, Vector3::Z).unwrap());
    for w in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let mut s = square(Point3::new(0.0, 0.0, 5.0), Vector3::Z, 1.0);
        assert!(surface_clear(&s, &floor));
        s.nurbs.weights[1][1] = w;
        assert!(!surface_clear(&s, &floor), "weight {w}");
    }
    // Every weight negative turns every sign about: a sheet on the floor
    // would read as one off it.
    let mut s = square(Point3::ZERO, Vector3::Z, 1.0);
    for w in s.nurbs.weights.iter_mut().flatten() {
        *w = -1.0;
    }
    assert!(!surface_clear(&s, &floor), "weights all negative");
}

/// A strip between two splines is read as one spline where their knots pair the
/// same points, whatever their weights.
#[test]
fn a_strip_is_read_by_its_own_rulings() {
    let rail = |y: f64, end: f64, weights: [f64; 3], knot: f64| {
        Box::new(
            NurbsCurve::new(
                1,
                vec![
                    Point3::new(-5.0, y, 0.0),
                    Point3::new(0.0, y, 0.0),
                    Point3::new(5.0, y, end),
                ],
                weights.to_vec(),
                vec![0.0, 0.0, knot, 1.0, 1.0],
            )
            .expect("rail"),
        )
    };
    let (even, uneven) = ([1.0; 3], [1.0, 3.0, 0.4]);
    let speck = |at: Point3| against(AnalyticSurface::sphere(at, 0.01).expect("ball"));
    for (weights, knot) in [(even, 0.5), (uneven, 0.5), (even, 0.9), (uneven, 0.9)] {
        let s = RuledSurface::new(rail(-5.0, 0.0, even, 0.5), rail(5.0, 10.0, weights, knot));
        for u in [0.2, 0.5, 0.7, 0.93] {
            let on = s.point_at(u, 0.5).expect("point");
            assert!(!surface_clear(&s, &speck(on)), "{weights:?} {knot} at {u}");
        }
        let off = s.point_at(0.2, 0.5).expect("point") + Vector3::Z;
        // Rails of other knots are not read.
        assert_eq!(surface_clear(&s, &speck(off)), knot == 0.5, "{weights:?}");
    }
}

/// Curves: read where the edge runs, and only those with an exact spline.
#[test]
fn a_curve_is_read_over_its_edge() {
    use crate::math::Vector3 as V;
    let floor = against(AnalyticSurface::plane(Point3::ZERO, V::Z).unwrap());
    let line = Line::new(Point3::new(0.0, 0.0, 3.0), Point3::new(1.0, 0.0, 2.0));
    assert!(curve_clear(&line, (0.0, 1.0), &floor));
    let down = Line::new(Point3::new(0.0, 0.0, 3.0), Point3::new(1.0, 0.0, -1.0));
    assert!(!curve_clear(&down, (0.0, 1.0), &floor));
    assert!(
        curve_clear(&down, (0.0, 0.7), &floor),
        "the edge stops short"
    );
    // Half a turn whose crown reaches the floor where its ends do not.
    let arc = |z: f64| {
        Arc::new(
            Point3::new(0.0, 0.0, z),
            V::Y,
            2.0,
            0.0,
            std::f64::consts::TAU,
        )
        .unwrap()
    };
    let unit = (0.0, 1.0);
    assert!(curve_clear(&arc(2.1), unit, &floor));
    assert!(curve_clear(&arc(2.0 + 1.01 * M), unit, &floor));
    assert!(!curve_clear(&arc(2.0 + 0.99 * M), unit, &floor));
    let spline = NurbsCurve::new(
        1,
        vec![
            Point3::new(0.0, 0.0, 1.0),
            Point3::new(1.0, 0.0, 1.0),
            Point3::new(2.0, 0.0, -1.0),
        ],
        vec![1.0; 3],
        vec![0.0, 0.0, 0.5, 1.0, 1.0],
    )
    .unwrap();
    assert!(!curve_clear(&spline, unit, &floor));
    assert!(
        curve_clear(&spline, (0.0, 0.4), &floor),
        "the span past the edge is not its own"
    );
    let broken = crate::primitives::curve::Polyline::new(vec![
        Point3::new(0.0, 0.0, 1.0),
        Point3::new(1.0, 0.0, 1.0),
    ])
    .unwrap();
    assert!(
        !curve_clear(&broken, unit, &floor),
        "a kind not listed proves nothing"
    );
}

/// An arc's or an ellipse's spline lies on it well within what
/// [`WORKED_OUT`] allows its control points.
#[test]
fn a_conics_spline_lies_on_it() {
    let mut rng = StdRng::seed_from_u64(3);
    let mut worst = 0.0_f64;
    for k in 0..300 {
        let far = [0.0, 100.0, 1e4][k % 3];
        let (c, n) = (unit(&mut rng) * far, unit(&mut rng));
        let r = rng.gen_range(0.1..50.0);
        let arc = Arc::new(c, n, r, rng.gen_range(-6.0..6.0), rng.gen_range(0.1..6.2)).unwrap();
        let spline = arc.to_nurbs();
        for i in 0..=40 {
            let p = spline.point_at(i as f64 / 40.0).unwrap();
            let w = p - c;
            let off = w.dot(&n).abs().max((w.magnitude() - r).abs());
            worst = worst.max(off / (f64::EPSILON * (far + r)));
        }
        for (own, theirs) in [(0.0, 0.0), (1.0, 1.0)] {
            let off = arc
                .point_at(own)
                .unwrap()
                .distance(&spline.point_at(theirs).unwrap());
            worst = worst.max(off / (f64::EPSILON * (far + r)));
        }
    }
    eprintln!("worst {worst} units");
    assert!(worst < WORKED_OUT / 4.0, "{worst} rounding units off");
    // And what is made of such a point holds the true one.
    for x in [0.0, 1.0, -1e4] {
        let (held, by) = (worked_out(x, 1e4).unwrap(), worst * f64::EPSILON * 1e4);
        assert!(held.lo() < x - by && x + by < held.hi(), "{x}: {held:?}");
    }
}

/// A box, all of it.
#[test]
fn a_box_is_clear_only_whole() {
    let rod = against(AnalyticSurface::cylinder(Point3::ZERO, Vector3::Z, 5.0).unwrap());
    let about = |x: f64, h: f64| (Point3::new(x - h, -h, -h), Point3::new(x + h, h, h));
    assert!(box_clear(&about(5.2, 0.1), &rod));
    assert!(box_clear(&about(4.8, 0.1), &rod));
    assert!(!box_clear(&about(5.0, 0.1), &rod));
    assert!(!box_clear(&about(5.05, 0.1), &rod));
}

/// Random curves and lines against random surfaces: none is said to stay
/// within a distance that one of its points is past, and one that stays well
/// within is told so.
#[test]
fn a_curve_is_held_within_no_less_than_it_strays() {
    let mut rng = StdRng::seed_from_u64(11);
    let (mut proved, mut denied) = (0, 0);
    for k in 0..300 {
        let at = unit(&mut rng) * [0.0, 100.0, 1e4][k % 3];
        let n = 2 + k % 3;
        let points: Vec<Point3> = (0..n).map(|_| at + unit(&mut rng) * 3.0).collect();
        let weights = (0..n).map(|_| rng.gen_range(0.5..2.0)).collect();
        let knots = [vec![0.0; n], vec![1.0; n]].concat();
        let curve = NurbsCurve::new(n - 1, points, weights, knots).expect("curve");
        // Through the curve's middle, so that it runs to both sides.
        for on in surfaces(&mut rng, at) {
            let mid = curve.point_at(0.5).expect("point");
            let on = moved(&on, mid, 1e-3);
            let far = (0..=400)
                .map(|i| on.distance(curve.point_at(i as f64 / 400.0).expect("point")))
                .fold(0.0, f64::max);
            for part in [0.3, 0.9, 0.999, 1.001, 1.1, 2.5] {
                let left = Cell::new(WORK);
                let said = curve_within(&curve, (0.0, 1.0), &on, part * far, &left);
                assert!(!said || part > 0.9999, "{on:?}: {part} of {far}");
                // A cone's apex and a ring's hole take a wider berth.
                let plain = matches!(
                    on,
                    AnalyticSurface::Plane { .. }
                        | AnalyticSurface::Cylinder { .. }
                        | AnalyticSurface::Sphere { .. }
                );
                assert!(said || part < 1.05 || !plain, "{on:?}: {part} of {far}");
                if part > 2.0 && !plain {
                    proved += usize::from(said);
                    denied += usize::from(!said);
                }
            }
        }
    }
    eprintln!("cones and rings: {proved} held within, {denied} not");
    assert!(proved > denied, "{proved} held within, {denied} not");
}

/// Edges on their surfaces are held to them within the band, and the traps:
/// past a cone's apex its lines run on and the cone does not.
#[test]
fn an_edge_on_its_surface_is_within_the_band() {
    let z = Vector3::Z;
    let at = |x: f64, y: f64, z: f64| Point3::new(x, y, z);
    let cone = AnalyticSurface::cone(Point3::ZERO, z, 0.5).unwrap();
    let sharp = AnalyticSurface::cone(Point3::ZERO, z, 0.1).unwrap();
    let on_cone = |h: f64| at(h * 0.5_f64.tan(), 0.0, h);
    let tube = AnalyticSurface::cylinder(Point3::ZERO, z, 5.0).unwrap();
    let ball = AnalyticSurface::sphere(Point3::ZERO, 5.0).unwrap();
    let ring = AnalyticSurface::torus(Point3::ZERO, z, 10.0, 3.0).unwrap();
    let floor = AnalyticSurface::plane(Point3::ZERO, z).unwrap();
    let line = |a: Point3, b: Point3| -> Box<dyn Curve> { Box::new(Line::new(a, b)) };
    let circle = |c: Point3, r: f64| -> Box<dyn Curve> { Box::new(Circle::new(c, z, r).unwrap()) };
    for (what, c, on, by, held) in [
        (
            "a ruling",
            line(on_cone(3.0), on_cone(9.0)),
            cone,
            1e-6,
            true,
        ),
        (
            "to the apex",
            line(on_cone(3.0), at(0.0, 0.0, 0.0)),
            cone,
            1e-6,
            true,
        ),
        (
            "past the apex",
            line(on_cone(3.0), on_cone(-1.0)),
            cone,
            0.5,
            false,
        ),
        (
            "past it, near",
            line(on_cone(3.0), on_cone(-0.2)),
            cone,
            0.5,
            true,
        ),
        (
            "under a sharp apex",
            line(at(0.0, 0.0, 0.0), at(0.0, 0.0, -2.0)),
            sharp,
            0.5,
            false,
        ),
        (
            "beside the apex",
            line(at(0.6, 0.0, -0.9), at(0.62, 0.0, -0.89)),
            cone,
            1.0,
            false,
        ),
        (
            "down the axis",
            line(at(0.0, 0.0, 0.0), at(0.0, 0.0, 9.0)),
            cone,
            4.0,
            false,
        ),
        (
            "a cone's rim",
            circle(at(0.0, 0.0, 4.0), 4.0 * 0.5_f64.tan()),
            cone,
            1e-6,
            true,
        ),
        (
            "a tube's line",
            line(at(5.0, 0.0, 0.0), at(5.0, 0.0, 9.0)),
            tube,
            1e-6,
            true,
        ),
        (
            "a tube's chord",
            line(at(5.0, 0.0, 0.0), at(-5.0, 0.0, 9.0)),
            tube,
            4.9,
            false,
        ),
        (
            "a tube's rim",
            circle(at(0.0, 0.0, 4.0), 5.0),
            tube,
            1e-6,
            true,
        ),
        (
            "a wide rim",
            circle(at(0.0, 0.0, 4.0), 5.0 + 2e-6),
            tube,
            1e-6,
            false,
        ),
        (
            "a narrow rim",
            circle(at(0.0, 0.0, 4.0), 5.0 - 2e-6),
            tube,
            1e-6,
            false,
        ),
        (
            "a ball's belt",
            circle(at(0.0, 0.0, 3.0), 4.0),
            ball,
            1e-6,
            true,
        ),
        (
            "a ring's belt",
            circle(at(0.0, 0.0, 0.0), 13.0),
            ring,
            1e-6,
            true,
        ),
        (
            "a ring's inner belt",
            circle(at(0.0, 0.0, 0.0), 7.0),
            ring,
            1e-6,
            true,
        ),
        (
            "a ring's middle",
            circle(at(0.0, 0.0, 0.0), 10.0),
            ring,
            2.9,
            false,
        ),
        (
            "on a plane",
            circle(at(1.0, 0.0, 0.0), 10.0),
            floor,
            1e-6,
            true,
        ),
        (
            "over a plane",
            circle(at(1.0, 0.0, 2e-6), 10.0),
            floor,
            1e-6,
            false,
        ),
        (
            "under a plane",
            circle(at(1.0, 0.0, -2e-6), 10.0),
            floor,
            1e-6,
            false,
        ),
    ] {
        let said = curve_within(c.as_ref(), (0.0, 1.0), &on, by, &Cell::new(WORK));
        assert_eq!(said, held, "{what}");
    }
}

/// A short edge near the origin may be worked out from numbers far larger: an
/// arc about a far centre, a stretch of a line from far off.
#[test]
fn a_point_is_as_sure_as_what_it_is_worked_out_from() {
    let mut rng = StdRng::seed_from_u64(5);
    let held = |net: &Homogeneous, want: &[Q; 2], what: &str| {
        for (got, want) in net.iter().zip(want) {
            assert!(q(got.lo()) <= *want && *want <= q(got.hi()), "{what}");
        }
    };
    for big in [1e3, 1e5, 1e7, 1e8] {
        for _ in 0..6 {
            let (a, sweep) = (rng.gen_range(-3.0..3.0_f64), 20.0 / big);
            let mut c = Point3::new(-big * a.cos(), -big * a.sin(), 0.0);
            c.x += rng.gen_range(-5.0..5.0);
            let mut arc = Arc::new(c, Vector3::Z, big, a, sweep).unwrap();
            arc.x_axis = Vector3::X;
            let nets = curve_nets(&arc, (0.0, 1.0)).unwrap();
            let (first, last) = (&nets[0].at[0], nets.last().unwrap().at.last().unwrap());
            for (net, t) in [(first, q(a)), (last, q(a) + q(sweep))] {
                let (s, co) = sin_cos_of(t);
                held(net, &[q(c.x) + q(big) * co, q(c.y) + q(big) * s], "arc");
            }
            // Past the origin at `t`, and an edge a few units long from there.
            let s = Point3::new(-c.x, c.y, 0.0) * rng.gen_range(0.5..1.0);
            let e = s * -rng.gen_range(0.5..1.5) + Vector3::X * rng.gen_range(-3.0..3.0);
            let t = s.magnitude() / (s.magnitude() + e.magnitude());
            let nets = curve_nets(&Line::new(s, e), (t, t + 1.0 / big)).unwrap();
            let on = |s: f64, e: f64| q(s) + (q(e) - q(s)) * q(t);
            held(&nets[0].at[0], &[on(s.x, e.x), on(s.y, e.y)], "line");
        }
    }
}

/// One allowance of work for a whole sheet, not one for each of its pieces.
#[test]
fn the_pieces_of_a_sheet_share_their_work() {
    let on = AnalyticSurface::cylinder(Point3::ZERO, Vector3::Z, 5.0).unwrap();
    // Eleven flats round the tube, each 0.01 off it at its middle.
    let r = 5.01 / (std::f64::consts::PI / 12.0).cos();
    let row = |z: f64| -> Vec<Point3> {
        (0..12)
            .map(|k| {
                let a = f64::from(k) * std::f64::consts::PI / 6.0;
                Point3::new(r * a.cos(), r * a.sin(), z)
            })
            .collect()
    };
    let knots = [vec![0.0], (0..12).map(f64::from).collect(), vec![11.0]].concat();
    let s = patch(
        vec![row(0.0), row(9.0)],
        vec![vec![1.0; 12]; 2],
        [(vec![0.0, 0.0, 1.0, 1.0], 1), (knots, 1)],
    );
    let all = against(on);
    assert!(surface_clear(&s, &all));
    let used = WORK - all.left.get();
    assert!(used > 0);
    for (left, clear) in [(used, true), (used - 1, false), (used / 2, false)] {
        let face = against(on);
        face.left.set(left);
        assert_eq!(surface_clear(&s, &face), clear, "{left} of {used}");
    }
}

/// The least distance from a face on `s` between heights `lo` and `hi` (a
/// plane's, a square of half side `hi`) to `on`, by sampling and then closing
/// in on the nearest sample.
fn nearest_on_ring(s: &AnalyticSurface, (lo, hi): (f64, f64), on: &AnalyticSurface) -> f64 {
    let at = |u: f64, v: f64| {
        let (u, v) = (u.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
        match *s {
            AnalyticSurface::Plane { frame } => {
                frame.origin + frame.x * (hi * (2.0 * u - 1.0)) + frame.y * (hi * (2.0 * v - 1.0))
            }
            AnalyticSurface::Cylinder { frame, radius } => {
                let (sin, cos) = (std::f64::consts::TAU * u).sin_cos();
                let h = lo + (hi - lo) * v;
                frame.origin + frame.z * h + (frame.x * cos + frame.y * sin) * radius
            }
            AnalyticSurface::Cone { frame, half_angle } => {
                let (sin, cos) = (std::f64::consts::TAU * u).sin_cos();
                let h = lo + (hi - lo) * v;
                let r = h * half_angle.tan();
                frame.origin + frame.z * h + (frame.x * cos + frame.y * sin) * r
            }
            _ => unreachable!("a ring"),
        }
    };
    let n = 60;
    let mut best = (f64::INFINITY, 0.0, 0.0);
    for i in 0..=n {
        for j in 0..=n {
            let (u, v) = (f64::from(i) / f64::from(n), f64::from(j) / f64::from(n));
            let d = on.distance(at(u, v));
            if d < best.0 {
                best = (d, u, v);
            }
        }
    }
    let mut step = 1.0 / f64::from(n);
    while step > 1e-7 {
        let (_, u, v) = best;
        let mut better = false;
        for (a, b) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            let (p, q) = (u + a * step, v + b * step);
            let d = on.distance(at(p, q));
            if d < best.0 {
                best = (d, p.clamp(0.0, 1.0), q.clamp(0.0, 1.0));
                better = true;
            }
        }
        if !better {
            step *= 0.5;
        }
    }
    best.0
}

/// A face on a plane, a cylinder or a cone proved clear of a surface is
/// nowhere nearer it than the margin, and one that stands well clear is
/// proved so.
#[test]
fn a_face_on_a_plain_surface_is_clear_as_far_as_it_stands() {
    let mut rng = StdRng::seed_from_u64(243);
    let (mut proved, mut near) = (0, 0);
    for round in 0..40 {
        let at = unit(&mut rng) * rng.gen_range(0.0..50.0);
        let axis = unit(&mut rng);
        let size = rng.gen_range(2.0..8.0);
        let faces = [
            AnalyticSurface::plane(at, axis).expect("plane"),
            AnalyticSurface::cylinder(at, axis, size).expect("cylinder"),
            AnalyticSurface::cone(at, axis, rng.gen_range(0.2..1.0)).expect("cone"),
        ];
        for s in faces {
            let far = rng.gen_range(1.0..5.0);
            // The heights, and a box about the edges that lies along the axis
            // no farther than they do only where the axis is along a side: the
            // face is tested between the box's own.
            let (frame, r) = match s {
                AnalyticSurface::Cylinder { frame, radius } => (frame, radius),
                AnalyticSurface::Cone { frame, half_angle } => (frame, far * half_angle.tan()),
                AnalyticSurface::Plane { frame } => (frame, far),
                _ => unreachable!("a ring"),
            };
            let reach = Vector3::new(r, r, r);
            let top = frame.origin + frame.z * far;
            let rim = (
                frame.origin.min(&top) - reach,
                frame.origin.max(&top) + reach,
            );
            let (lo, hi) = match s {
                AnalyticSurface::Plane { .. } => {
                    let (a, b) = reach_along(&rim, &frame, frame.x);
                    let (c, d) = reach_along(&rim, &frame, frame.y);
                    (0.0, a.abs().max(b.abs()).max(c.abs()).max(d.abs()))
                }
                AnalyticSurface::Cone { .. } => (0.0, reach_along(&rim, &frame, frame.z).1),
                _ => reach_along(&rim, &frame, frame.z),
            };
            for on in surfaces(&mut rng, at) {
                let d = nearest_on_ring(&s, (lo, hi), &on);
                let whole = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
                let told = |margin: f64| {
                    let face = Against {
                        on,
                        bbox: (-whole, whole),
                        margin,
                        left: Cell::new(WORK),
                    };
                    trimmed_clear(&s, &rim, &face)
                };
                // A plane is sampled on a larger square than it is tested on.
                if !matches!(s, AnalyticSurface::Plane { .. }) {
                    let margin = (d * 1.001).max(1e-5);
                    assert!(!told(margin), "{round}: {s:?} is {d} from {on:?}");
                    near += usize::from(d < 1e-5);
                }
                // A cone's skin is taken on past its apex.
                let cone = matches!(on, AnalyticSurface::Cone { .. });
                if d > 0.5 && !cone {
                    assert!(told(1e-5), "{round}: {s:?} stands {d} clear of {on:?}");
                    proved += 1;
                }
            }
        }
    }
    assert!(
        proved > 200 && near > 100,
        "{proved} clear, {near} touching"
    );
}

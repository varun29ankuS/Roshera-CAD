//! Turns one stretch of the ball's way into a surface and the two curves it
//! touches its supports along.
//!
//! On a conic centre curve everything is exact: the contacts are conics (affine
//! images of the centre curve) and the patch is a rational spline of degree
//! 6 x 2, after Lu & Pottmann, "Pipe surfaces with rational spine curve are
//! rational" (CAGD 13, 1996). Over a circle it is a torus and is kept as one.
//! On any other centre curve there is no closed form: the same three columns are
//! interpolated by polynomials and the result is MEASURED against the ball and
//! both supports; a patch further out than [`FIT`] times the radius is refused.

use super::roll::{Centre, Rig, Stretch, Support};
use super::Unmade;
use crate::math::nurbs::NurbsSurface;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Arc, Curve, NurbsCurve};
use crate::primitives::surface::{GeneralNurbsSurface, Surface, Torus};
use crate::sketch2d::profile_contacts::binomial;

/// Furthest a patch without a closed form may lie from the true one, in ball
/// radii.
pub(super) const FIT: f64 = 1e-9;

/// Relative rounding allowed when a conic is recognised as a circle.
const ROUND: f64 = 1e-12;

pub(super) struct Patch {
    pub surface: Box<dyn Surface>,
    /// Contact with side `a` and side `b`, from the stretch's start to its end.
    pub on_a: Box<dyn Curve>,
    pub on_b: Box<dyn Curve>,
    /// Largest measured distance from the true patch; `None` when exact.
    pub miss: Option<f64>,
}

/// `mid + x cos t + y sin t`.
#[derive(Clone, Copy)]
pub(in crate::operations) struct Trig {
    pub mid: Vector3,
    pub x: Vector3,
    pub y: Vector3,
}

impl Trig {
    pub(in crate::operations) fn at(&self, t: f64) -> Vector3 {
        self.mid + self.x * t.cos() + self.y * t.sin()
    }

    /// Its three homogeneous control points over the arc.
    fn net(&self, arc: &ArcBasis) -> [Vector3; 3] {
        [0, 1, 2].map(|i| self.mid * arc.w[i] + self.x * arc.c[i] + self.y * arc.s[i])
    }

    pub(in crate::operations) fn curve(
        &self,
        arc: &ArcBasis,
        from: f64,
        to: f64,
        at: Vector3,
    ) -> Result<Box<dyn Curve>, Unmade> {
        let (rx, ry) = (self.x.magnitude(), self.y.magnitude());
        if (rx - ry).abs() <= ROUND * rx.max(ry) && self.x.dot(&self.y).abs() <= ROUND * rx * ry {
            return Arc::with_x_axis(
                self.mid + at,
                self.x.cross(&self.y),
                self.x,
                rx,
                from,
                to - from,
            )
            .map(|a| Box::new(a) as Box<dyn Curve>)
            .map_err(|e| Unmade::new(format!("contact circle: {e}")));
        }
        let points = self
            .net(arc)
            .iter()
            .zip(arc.w)
            .map(|(p, w)| *p * (1.0 / w) + at)
            .collect();
        spline(2, points, arc.w.to_vec())
    }
}

/// `cos`, `sin` and the denominator of an arc of less than half a turn, as
/// homogeneous quadratics.
pub(in crate::operations) struct ArcBasis {
    c: [f64; 3],
    s: [f64; 3],
    w: [f64; 3],
}

impl ArcBasis {
    pub(in crate::operations) fn new(from: f64, to: f64) -> Self {
        let mid = 0.5 * (from + to);
        Self {
            c: [from.cos(), mid.cos(), to.cos()],
            s: [from.sin(), mid.sin(), to.sin()],
            w: [1.0, (0.5 * (to - from)).cos(), 1.0],
        }
    }

    /// The cosine, the sine and the denominator.
    pub(super) fn columns(&self) -> [&[f64; 3]; 3] {
        [&self.c, &self.s, &self.w]
    }
}

fn knots(degree: usize) -> Vec<f64> {
    let mut k = vec![0.0; degree + 1];
    k.extend(vec![1.0; degree + 1]);
    k
}

pub(super) fn spline(
    degree: usize,
    points: Vec<Point3>,
    weights: Vec<f64>,
) -> Result<Box<dyn Curve>, Unmade> {
    NurbsCurve::new(degree, points, weights, knots(degree))
        .map(|c| Box::new(c) as Box<dyn Curve>)
        .map_err(|e| Unmade::new(format!("contact curve: {e}")))
}

/// Product of two polynomials in Bernstein form.
pub(super) fn times<T>(a: &[f64], b: &[T], zero: T) -> Vec<T>
where
    T: Copy + std::ops::Mul<f64, Output = T> + std::ops::Add<Output = T>,
{
    let (n, m) = (a.len() - 1, b.len() - 1);
    (0..=n + m)
        .map(|k| {
            let mut sum = zero;
            for i in k.saturating_sub(m)..=k.min(n) {
                let j = k - i;
                sum = sum + b[j] * (a[i] * binomial(n, i) * binomial(m, j) / binomial(n + m, k));
            }
            sum
        })
        .collect()
}

fn dot(a: &[Vector3; 3], b: &[Vector3; 3]) -> Vec<f64> {
    let part = |f: fn(&Vector3) -> f64| times(&a.map(|v| f(&v)), &b.map(|v| f(&v)), 0.0);
    let (x, y, z) = (part(|v| v.x), part(|v| v.y), part(|v| v.z));
    (0..5).map(|i| x[i] + y[i] + z[i]).collect()
}

/// Columns of the patch in homogeneous form: points and weights along the
/// centre curve, for the contact with `a`, the middle, the contact with `b`.
type Columns = [(Vec<Vector3>, Vec<f64>); 3];

pub(super) fn surface(columns: &Columns, at: Vector3) -> Result<GeneralNurbsSurface, Unmade> {
    let degree = columns[0].1.len() - 1;
    let mut points = Vec::with_capacity(degree + 1);
    let mut weights = Vec::with_capacity(degree + 1);
    for i in 0..=degree {
        let w: Vec<f64> = columns.iter().map(|c| c.1[i]).collect();
        if w.iter().any(|&w| w <= 0.0) {
            return Err(Unmade::new("the patch turns too far to be one spline"));
        }
        points.push(
            columns
                .iter()
                .map(|c| c.0[i] * (1.0 / c.1[i]) + at)
                .collect(),
        );
        weights.push(w);
    }
    NurbsSurface::new(points, weights, knots(degree), knots(2), degree, 2)
        .map(|nurbs| GeneralNurbsSurface { nurbs })
        .map_err(|e| Unmade::new(format!("corner patch: {e}")))
}

fn cut_short() -> Unmade {
    Unmade::new("the ball loses its support at the corner")
}

/// The patch of a stretch, `at` being the vertex's position.
pub(super) fn patch(rig: &Rig, s: &Stretch, at: Vector3) -> Result<Patch, Unmade> {
    match s.centre {
        Centre::Conic { mid, x, y } => exact(rig, s, Trig { mid, x, y }, at),
        Centre::Quartic { .. } => fitted(rig, s, at),
    }
}

fn exact(rig: &Rig, s: &Stretch, centre: Trig, at: Vector3) -> Result<Patch, Unmade> {
    let arc = ArcBasis::new(s.from, s.to);
    let ball = rig.ball;
    // The unit direction to a support is affine in the centre, so it is the
    // same kind of curve.
    let toward = |side: Support| match side {
        Support::Flat(i) => Trig {
            mid: -rig.normal[i],
            x: Vector3::ZERO,
            y: Vector3::ZERO,
        },
        Support::Round(i) => {
            let round = rig.round(i);
            let k = -1.0 / (round.radius + ball);
            let flat = |v: Vector3| (v - round.axis * v.dot(&round.axis)) * k;
            Trig {
                mid: flat(centre.mid - round.on_axis),
                x: flat(centre.x),
                y: flat(centre.y),
            }
        }
    };
    let (na, nb) = (toward(s.a), toward(s.b));
    let contact = |n: &Trig| Trig {
        mid: centre.mid + n.mid * ball,
        x: centre.x + n.x * ball,
        y: centre.y + n.y * ball,
    };
    let on_a = contact(&na).curve(&arc, s.from, s.to, at)?;
    let on_b = contact(&nb).curve(&arc, s.from, s.to, at)?;

    let (rx, ry) = (centre.x.magnitude(), centre.y.magnitude());
    if (rx - ry).abs() <= ROUND * rx.max(ry) && centre.x.dot(&centre.y).abs() <= ROUND * rx * ry {
        let mut torus = Torus::new(centre.mid + at, centre.x.cross(&centre.y), rx, ball)
            .map_err(|e| Unmade::new(format!("corner torus: {e}")))?;
        // Start of its turn opposite the patch, so the patch never crosses it.
        let half = 0.5 * (s.from + s.to);
        torus.ref_dir = (centre.x * half.cos() + centre.y * half.sin()) * (-1.0 / rx);
        return Ok(Patch {
            surface: Box::new(torus),
            on_a,
            on_b,
            miss: None,
        });
    }

    let (columns, _) = pipe_columns(centre, [na, nb], ball, &arc, None);
    Ok(Patch {
        surface: Box::new(surface(&columns, at)?),
        on_a,
        on_b,
        miss: None,
    })
}

/// The patch over one arc of a ball about `centre`, `na` and `nb` the ways to its two
/// contacts, and what evens out its columns, unless that is given.
fn pipe_columns(
    centre: Trig,
    [na, nb]: [Trig; 2],
    ball: f64,
    arc: &ArcBasis,
    evened: Option<f64>,
) -> (Columns, f64) {
    // With c = na.nb, a quarter-turn-or-less arc from na to nb has weights
    // 1 : (1+c)/2 : (1+c)/2 and middle point centre + ball (na+nb)/(1+c), all
    // rational in the arc parameter. Everything is multiplied by w^3.
    let (cn, an, bn) = (centre.net(arc), na.net(arc), nb.net(arc));
    let w2 = times(&arc.w, &arc.w, 0.0);
    let w3 = times(&arc.w, &w2, 0.0);
    let q: Vec<f64> = dot(&an, &bn)
        .iter()
        .zip(&w2)
        .map(|(c, w)| 0.5 * (c + w))
        .collect();
    let qw = times(&arc.w, &q, 0.0);
    let zero = Vector3::ZERO;
    let sum = |a: &[Vector3; 3], b: &[Vector3; 3], k: f64| [0, 1, 2].map(|i| a[i] + b[i] * k);
    // A constant factor per column moves no point; it evens out the spacing.
    let even = evened.unwrap_or_else(|| even(q[2] / w2[2]));
    let scale = |v: Vec<f64>, k: f64| v.into_iter().map(|x| x * k).collect::<Vec<_>>();
    let move_by = |v: Vec<Vector3>, k: f64| v.into_iter().map(|x| x * k).collect::<Vec<_>>();
    let middle: Vec<Vector3> = times(&q, &cn, zero)
        .into_iter()
        .zip(times(&w2, &sum(&an, &bn, 1.0), zero))
        .map(|(c, n)| c + n * (0.5 * ball))
        .collect();
    let columns: Columns = [
        (times(&w2, &sum(&cn, &an, ball), zero), w3),
        (move_by(middle, even), scale(qw.clone(), even)),
        (
            move_by(times(&q, &sum(&cn, &bn, ball), zero), even * even),
            scale(qw, even * even),
        ),
    ];
    (columns, even)
}

/// A round's surface and its two borders.
pub(in crate::operations) type Pipe = (Box<dyn Surface>, Box<dyn Curve>, Box<dyn Curve>);

/// What a ball leaves whose centre goes along `centre` between two angles, however far
/// apart, `toward` the ways to its two contacts: one surface of as many arcs as that
/// takes, and the contacts' own curves.
pub(in crate::operations) fn pipe(
    centre: Trig,
    toward: [Trig; 2],
    ball: f64,
    [from, to]: [f64; 2],
) -> Result<Pipe, Unmade> {
    /// The furthest one arc goes.
    const FAR: f64 = std::f64::consts::FRAC_PI_2;
    let arcs = ((to - from).abs() / FAR - 1e-9).ceil().max(1.0) as usize;
    let angle = |k: usize| from + (to - from) * k as f64 / arcs as f64;
    let mut joined: Columns = std::array::from_fn(|_| (Vec::new(), Vec::new()));
    let mut borders = [0, 1].map(|_| (Vec::new(), Vec::new()));
    let contact = toward.map(|n| Trig {
        mid: centre.mid + n.mid * ball,
        x: centre.x + n.x * ball,
        y: centre.y + n.y * ball,
    });
    let mut evened = None;
    for k in 0..arcs {
        let arc = ArcBasis::new(angle(k), angle(k + 1));
        let (columns, even) = pipe_columns(centre, toward, ball, &arc, evened);
        evened = Some(even);
        // Each arc starts where the last one ended.
        let new = usize::from(k > 0);
        for (all, column) in joined.iter_mut().zip(columns) {
            all.0.extend(column.0.into_iter().skip(new));
            all.1.extend(column.1.into_iter().skip(new));
        }
        for ((points, weights), c) in borders.iter_mut().zip(&contact) {
            let net = c.net(&arc);
            points.extend((new..3).map(|i| Point3::from(net[i] * (1.0 / arc.w[i]))));
            weights.extend(arc.w.into_iter().skip(new));
        }
    }
    let stops = |degree: usize| {
        let inner = (1..arcs).flat_map(|k| vec![k as f64 / arcs as f64; degree]);
        let mut knots = vec![0.0; degree + 1];
        knots.extend(inner);
        knots.extend(vec![1.0; degree + 1]);
        knots
    };
    let failed = |what: &str| Unmade::new(format!("a round's surface: {what}"));
    if joined.iter().any(|c| c.1.iter().any(|&w| w <= 0.0)) {
        return Err(failed("it turns too far between its two faces"));
    }
    let row = |i: usize| {
        joined
            .iter()
            .map(move |c| (c.0[i] * (1.0 / c.1[i]), c.1[i]))
    };
    let rows = joined[0].1.len();
    let points = (0..rows)
        .map(|i| row(i).map(|(p, _)| p).collect())
        .collect();
    let weights = (0..rows)
        .map(|i| row(i).map(|(_, w)| w).collect())
        .collect();
    let nurbs = NurbsSurface::new(points, weights, stops(6), knots(2), 6, 2);
    let nurbs = nurbs.map_err(|e| failed(e))?;
    let [a, b] = borders.map(|(points, weights)| {
        let curve = NurbsCurve::new(2, points, weights, stops(2));
        curve.map(|c| Box::new(c) as Box<dyn Curve>)
    });
    Ok((
        Box::new(GeneralNurbsSurface { nurbs }),
        a.map_err(|e| failed(&e.to_string()))?,
        b.map_err(|e| failed(&e.to_string()))?,
    ))
}

fn even(half_one_plus_cos: f64) -> f64 {
    if half_one_plus_cos > 0.0 {
        half_one_plus_cos.powf(-0.5)
    } else {
        1.0
    }
}

/// Values at the Chebyshev points of `[0, 1]` to Bernstein coefficients of the
/// polynomial through them (Newton's divided differences, then one factor
/// `u - node` at a time, which never leaves the Bernstein form).
fn through(nodes: &[f64], values: &[[f64; 10]]) -> Vec<[f64; 10]> {
    let n = nodes.len();
    let mut d = values.to_vec();
    for k in 1..n {
        for i in (k..n).rev() {
            for c in 0..10 {
                d[i][c] = (d[i][c] - d[i - 1][c]) / (nodes[i] - nodes[i - k]);
            }
        }
    }
    let mut b = vec![d[n - 1]];
    for i in (0..n - 1).rev() {
        // b(u) * (u - node) + d[i], one degree up.
        let m = b.len();
        let mut up = vec![[0.0; 10]; m + 1];
        for (j, row) in b.iter().enumerate() {
            let (low, high) = ((m - j) as f64 / m as f64, (j + 1) as f64 / m as f64);
            for c in 0..10 {
                up[j][c] += row[c] * low * -nodes[i];
                up[j + 1][c] += row[c] * high * (1.0 - nodes[i]);
            }
        }
        for row in &mut up {
            for c in 0..10 {
                row[c] += d[i][c];
            }
        }
        b = up;
    }
    b
}

fn fitted(rig: &Rig, s: &Stretch, at: Vector3) -> Result<Patch, Unmade> {
    let ball = rig.ball;
    let angle = |u: f64| s.from + (s.to - s.from) * u;
    let middle = s.centre.at(angle(0.5)).ok_or_else(cut_short)?;
    let c = rig.toward(s.a, middle).dot(&rig.toward(s.b, middle));
    let even = even(0.5 * (1.0 + c));
    // The columns' true values: weight 1, (1+c)/2, (1+c)/2 as in `exact`.
    let truth = |u: f64| -> Option<[f64; 10]> {
        let p = s.centre.at(angle(u))?;
        let (a, b) = (rig.toward(s.a, p), rig.toward(s.b, p));
        let w = 0.5 * (1.0 + a.dot(&b));
        let c0 = p + a * ball;
        let c1 = (p * w + (a + b) * (0.5 * ball)) * even;
        let c2 = (p + b * ball) * (w * even * even);
        Some([
            c0.x,
            c0.y,
            c0.z,
            c1.x,
            c1.y,
            c1.z,
            w * even,
            c2.x,
            c2.y,
            c2.z,
        ])
    };
    let mut best = f64::INFINITY;
    for degree in [5usize, 7, 9, 11, 13, 15, 17] {
        let nodes: Vec<f64> = (0..=degree)
            .map(|i| 0.5 - 0.5 * (std::f64::consts::PI * i as f64 / degree as f64).cos())
            .collect();
        let values: Vec<[f64; 10]> = nodes
            .iter()
            .map(|&u| truth(u))
            .collect::<Option<_>>()
            .ok_or_else(cut_short)?;
        let net = through(&nodes, &values);
        let pick = |i: usize| -> Vec<Vector3> {
            net.iter()
                .map(|r| Vector3::new(r[i], r[i + 1], r[i + 2]))
                .collect()
        };
        let w1: Vec<f64> = net.iter().map(|r| r[6]).collect();
        let w2: Vec<f64> = w1.iter().map(|w| w * even).collect();
        let columns: Columns = [
            (pick(0), vec![1.0; degree + 1]),
            (pick(3), w1),
            (pick(7), w2.clone()),
        ];
        let made = surface(&columns, at)?;
        let miss = measure(rig, s, &made, at, 4 * degree + 3)?;
        best = best.min(miss);
        if miss <= FIT * ball {
            let points = |c: &(Vec<Vector3>, Vec<f64>)| {
                c.0.iter()
                    .zip(&c.1)
                    .map(|(p, w)| *p * (1.0 / w) + at)
                    .collect::<Vec<_>>()
            };
            let on_a = spline(degree, points(&columns[0]), columns[0].1.clone())?;
            let on_b = spline(degree, points(&columns[2]), w2)?;
            return Ok(Patch {
                surface: Box::new(made),
                on_a,
                on_b,
                miss: Some(miss),
            });
        }
    }
    Err(Unmade::new(format!(
        "the patch there has no closed form and the closest spline is {best:.1e} off"
    )))
}

/// The furthest any of a grid of the patch's points lies from the ball it
/// should lie on, and its two edges from their supports.
fn measure(
    rig: &Rig,
    s: &Stretch,
    made: &GeneralNurbsSurface,
    at: Vector3,
    rows: usize,
) -> Result<f64, Unmade> {
    let mut worst = 0.0_f64;
    for i in 0..=rows {
        let u = i as f64 / rows as f64;
        let c = s
            .centre
            .at(s.from + (s.to - s.from) * u)
            .ok_or_else(cut_short)?;
        let read = |v: f64| {
            made.point_at(u, v)
                .map(|p| p - at)
                .map_err(|e| Unmade::new(format!("corner patch: {e}")))
        };
        worst = worst
            .max((read(0.0)? - rig.contact(s.a, c)).magnitude())
            .max((read(1.0)? - rig.contact(s.b, c)).magnitude());
        for j in 1..8 {
            let p = read(j as f64 / 8.0)?;
            worst = worst.max(((p - c).magnitude() - rig.ball).abs());
        }
    }
    Ok(worst)
}

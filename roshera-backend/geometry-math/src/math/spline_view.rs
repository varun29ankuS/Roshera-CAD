//! A rational B-spline curve read in place: its degree, control points,
//! weights and knots borrowed from whoever owns them, so that evaluating it
//! copies nothing and allocates nothing.
//!
//! One evaluation walks the basis functions (Piegl & Tiller A2.2, A2.3). Work
//! that evaluates a curve many times -- its length, the point nearest another
//! -- takes it a piece at a time instead: between two knots the curve is one
//! rational polynomial, and [`BezierPiece`] holds that in Bernstein form.
//!
//! - Length integrates each piece on its own. The speed is smooth inside a
//!   piece and only there, so a Gauss-Kronrod pair converges on it at the
//!   rate Gaussian quadrature promises.
//! - The nearest point is found, not searched for. Where the distance is
//!   stationary a polynomial vanishes, and by Descartes' rule its Bernstein
//!   coefficients change sign at least as often as it does: no change, no
//!   stationary point; one change, exactly one. A piece whose control points
//!   all lie farther than a point already in hand is dropped unread.

// Reason: every index is bounded by the shape `CurveView::new` checks and the
// tables' sizes (`degree < N`).
#![allow(clippy::indexing_slicing)]

use super::{MathError, MathResult, Point3, Vector3};

/// The highest degree whose tables are kept on the stack.
pub const STACK_DEGREE: usize = 15;

/// A curve's point and derivatives at one parameter.
#[derive(Clone, Copy, Debug)]
pub struct CurveJet {
    /// The point.
    pub point: Point3,
    /// The first three derivatives; those not asked for are zero.
    pub d: [Vector3; 3],
    /// Whether the weights vanished there, leaving `point` the nearest
    /// control point and no derivatives.
    pub degenerate: bool,
}

/// A rational B-spline curve, borrowed.
#[derive(Clone, Copy, Debug)]
pub struct CurveView<'a> {
    degree: usize,
    points: &'a [Point3],
    weights: &'a [f64],
    knots: &'a [f64],
}

/// The non-zero basis functions over `span` at `u` (row 0 of `ders`) and their
/// derivatives to order `nd` (the rows after), each row `n` long. `ndu` holds
/// `n * n` values, `a` two rows, `left` and `right` one.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn basis_table(
    knots: &[f64],
    degree: usize,
    span: usize,
    u: f64,
    nd: usize,
    n: usize,
    ndu: &mut [f64],
    a: &mut [f64],
    left: &mut [f64],
    right: &mut [f64],
    ders: &mut [f64],
) {
    if nd == 0 {
        basis_row(knots, degree, span, u, left, right, ders);
        return;
    }
    ndu[0] = 1.0;
    for j in 1..=degree {
        left[j] = u - knots[span + 1 - j];
        right[j] = knots[span + j] - u;
        let mut saved = 0.0;
        for r in 0..j {
            ndu[j * n + r] = right[r + 1] + left[j - r];
            let temp = ndu[r * n + j - 1] / ndu[j * n + r];
            ndu[r * n + j] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        ndu[j * n + j] = saved;
    }
    for j in 0..=degree {
        ders[j] = ndu[j * n + degree];
    }
    let kmax = nd.min(degree);
    for r in 0..=degree {
        let (mut s1, mut s2) = (0usize, n);
        a[0] = 1.0;
        for k in 1..=kmax {
            let mut d = 0.0;
            let pk = degree - k;
            let row = (pk + 1) * n;
            if r >= k {
                a[s2] = a[s1] / ndu[row + r - k];
                d = a[s2] * ndu[(r - k) * n + pk];
            }
            let j1 = if r + 1 >= k { 1 } else { k - r };
            let j2 = if r <= pk + 1 { k - 1 } else { degree - r };
            for j in j1..=j2 {
                let i = r + j - k;
                a[s2 + j] = (a[s1 + j] - a[s1 + j - 1]) / ndu[row + i];
                d += a[s2 + j] * ndu[i * n + pk];
            }
            if r <= pk {
                a[s2 + k] = -a[s1 + k - 1] / ndu[row + r];
                d += a[s2 + k] * ndu[r * n + pk];
            }
            ders[k * n + r] = d;
            std::mem::swap(&mut s1, &mut s2);
        }
    }
    let mut acc = degree as f64;
    for k in 1..=kmax {
        for i in 0..=degree {
            ders[k * n + i] *= acc;
        }
        acc *= (degree - k) as f64;
    }
}

/// The non-zero basis functions over `span` at `u`.
#[inline(always)]
fn basis_row(
    knots: &[f64],
    degree: usize,
    span: usize,
    u: f64,
    left: &mut [f64],
    right: &mut [f64],
    out: &mut [f64],
) {
    out[0] = 1.0;
    for j in 1..=degree {
        left[j] = u - knots[span + 1 - j];
        right[j] = knots[span + j] - u;
        let mut saved = 0.0;
        for r in 0..j {
            let temp = out[r] / (right[r + 1] + left[j - r]);
            out[r] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        out[j] = saved;
    }
}

/// The basis functions not zero at `u`, `degree` at most [`STACK_DEGREE`],
/// and the first one's control point.
pub(crate) fn basis_values(
    knots: &[f64],
    degree: usize,
    count: usize,
    u: f64,
) -> (usize, [f64; STACK_DEGREE + 1]) {
    let span = find_span(knots, degree, count, u);
    let mut out = [0.0; STACK_DEGREE + 1];
    let (mut left, mut right) = (out, out);
    basis_row(knots, degree, span, u, &mut left, &mut right, &mut out);
    (span - degree, out)
}

/// The span `i` with `knots[i] <= u < knots[i + 1]`, the last of `count`
/// control points' where `u` is the end of the curve.
#[inline]
fn find_span(knots: &[f64], degree: usize, count: usize, u: f64) -> usize {
    let n = count - 1;
    if (u - knots[n + 1]).abs() < super::consts::EPSILON {
        return n;
    }
    // The last knot of `degree ..= n` that is not beyond `u`.
    let (mut low, mut high) = (degree, n + 1);
    while high - low > 1 {
        let mid = (low + high) / 2;
        if u < knots[mid] {
            high = mid;
        } else {
            low = mid;
        }
    }
    low
}

impl<'a> CurveView<'a> {
    /// The curve of `degree` over `points`, `weights` and `knots`. Refused
    /// unless there are as many weights as points and as many knots as the
    /// two and the degree call for.
    pub fn new(
        degree: usize,
        points: &'a [Point3],
        weights: &'a [f64],
        knots: &'a [f64],
    ) -> MathResult<Self> {
        if points.len() <= degree
            || weights.len() != points.len()
            || knots.len() != points.len() + degree + 1
        {
            return Err(MathError::InvalidParameter(format!(
                "a spline of degree {degree} cannot have {} points, {} weights and {} knots",
                points.len(),
                weights.len(),
                knots.len()
            )));
        }
        Ok(Self {
            degree,
            points,
            weights,
            knots,
        })
    }

    /// As [`Self::new`], for an owner that has checked its own shape.
    pub(crate) fn checked(
        degree: usize,
        points: &'a [Point3],
        weights: &'a [f64],
        knots: &'a [f64],
    ) -> Self {
        Self {
            degree,
            points,
            weights,
            knots,
        }
    }

    /// The parameters the curve runs between.
    #[inline]
    pub fn bounds(&self) -> (f64, f64) {
        (self.knots[self.degree], self.knots[self.points.len()])
    }

    /// The point at `u`, held to the curve's own parameters.
    #[inline]
    pub fn point(&self, u: f64) -> Point3 {
        self.jet(u, 0).point
    }

    /// The point at `u` and its derivatives to order `nd`, at most three.
    pub fn jet(&self, u: f64, nd: usize) -> CurveJet {
        let nd = nd.min(3);
        match self.degree {
            0..=3 => self.jet_on_stack::<4, 16, 8>(u, nd),
            4..=7 => self.jet_on_stack::<8, 64, 16>(u, nd),
            8..=STACK_DEGREE => self.jet_on_stack::<16, 256, 32>(u, nd),
            _ => {
                let n = self.degree + 1;
                self.jet_in(
                    u,
                    nd,
                    n,
                    &mut vec![0.0; n * n],
                    &mut vec![0.0; 2 * n],
                    &mut vec![0.0; n],
                    &mut vec![0.0; n],
                    &mut vec![0.0; 4 * n],
                )
            }
        }
    }

    #[inline(always)]
    fn jet_on_stack<const N: usize, const NN: usize, const N2: usize>(
        &self,
        u: f64,
        nd: usize,
    ) -> CurveJet {
        let mut ders = [[0.0f64; N]; 4];
        self.jet_in(
            u,
            nd,
            N,
            &mut [0.0; NN],
            &mut [0.0; N2],
            &mut [0.0; N],
            &mut [0.0; N],
            ders.as_flattened_mut(),
        )
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn jet_in(
        &self,
        u: f64,
        nd: usize,
        n: usize,
        ndu: &mut [f64],
        a: &mut [f64],
        left: &mut [f64],
        right: &mut [f64],
        ders: &mut [f64],
    ) -> CurveJet {
        let (lo, hi) = self.bounds();
        let u = u.max(lo).min(hi);
        let span = find_span(self.knots, self.degree, self.points.len(), u);
        basis_table(
            self.knots,
            self.degree,
            span,
            u,
            nd,
            n,
            ndu,
            a,
            left,
            right,
            ders,
        );
        let first = span - self.degree;
        let points = &self.points[first..=span];
        let weights = &self.weights[first..=span];
        // The weighted points' and the weights' own derivatives.
        let mut num = [Vector3::ZERO; 4];
        let mut den = [0.0f64; 4];
        for k in 0..=nd {
            let row = &ders[k * n..k * n + n];
            for ((p, w), b) in points.iter().zip(weights).zip(row) {
                let bw = b * w;
                num[k] += p.to_vec() * bw;
                den[k] += bw;
            }
        }
        let w = den[0];
        if w.abs() < f64::EPSILON {
            return CurveJet {
                point: self.points[span],
                d: [Vector3::ZERO; 3],
                degenerate: true,
            };
        }
        let c = num[0] / w;
        let mut d = [Vector3::ZERO; 3];
        if nd >= 1 {
            d[0] = (num[1] - c * den[1]) / w;
        }
        if nd >= 2 {
            d[1] = (num[2] - c * den[2] - d[0] * (2.0 * den[1])) / w;
        }
        if nd >= 3 {
            d[2] = (num[3] - d[1] * (3.0 * den[1]) - d[0] * (3.0 * den[2]) - c * den[3]) / w;
        }
        CurveJet {
            point: Point3::from(c),
            d,
            degenerate: false,
        }
    }

    /// The box round the control points, which holds the curve.
    pub fn bounding_box(&self) -> (Point3, Point3) {
        let mut lo = self.points[0];
        let mut hi = lo;
        for p in &self.points[1..] {
            lo = Point3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
            hi = Point3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
        }
        (lo, hi)
    }

    /// Whether every control point lies within `tolerance` of the line
    /// between the ends. A curve whose ends meet is a line only where it goes
    /// nowhere at all: a saddle's rim ends where it starts.
    pub fn is_linear(&self, tolerance: f64) -> bool {
        let (a, b) = (self.points[0], self.points[self.points.len() - 1]);
        if self.points.len() < 3 {
            return true;
        }
        let way = (b - a).normalize().unwrap_or(Vector3::ZERO);
        self.points.iter().all(|p| {
            let to = *p - a;
            (to - way * to.dot(&way)).magnitude() <= tolerance
        })
    }

    /// How far rounding may put the derivative at `u`, as a fraction of its
    /// own size. The derivative's control points are differences of the
    /// curve's over spans of the knots, each carrying the rounding of the
    /// points themselves: on a short span far from the origin that is many
    /// times `ε`. The parameter is rounded too, by `ε·|u|`, which counts where
    /// the derivative changes fast along a short span.
    ///
    /// Where the curve all but stands still the fraction is of a thousandth of
    /// its usual speed on the span: a rule over a stretch that starts at such
    /// a point is not let off its work for that one point. At most
    /// [`Self::WORST_NOISE`].
    pub fn derivative_noise(&self, u: f64) -> f64 {
        let d = self.degree;
        let span = find_span(self.knots, d, self.points.len(), u);
        let (mut off, mut usual) = (0.0_f64, 0.0_f64);
        for i in span - d..span {
            let over = self.knots[i + d + 1] - self.knots[i + 1];
            if over > 0.0 {
                let (a, b) = (self.points[i], self.points[i + 1]);
                off = off.max(d as f64 * a.magnitude().max(b.magnitude()) / over);
                usual = usual.max(d as f64 * a.distance(&b) / over);
            }
        }
        let jet = self.jet(u, 2);
        let speed = jet.d[0].magnitude().max(1e-3 * usual);
        off += u.abs() * jet.d[1].magnitude();
        if off * f64::EPSILON < Self::WORST_NOISE * speed {
            f64::EPSILON * (1.0 + off / speed)
        } else {
            Self::WORST_NOISE
        }
    }

    /// The most [`Self::derivative_noise`] answers.
    pub const WORST_NOISE: f64 = 1e-5;

    /// The spans the curve has a piece on, in order.
    pub(crate) fn spans(&self) -> impl Iterator<Item = usize> + '_ {
        (self.degree..self.points.len()).filter(|&i| self.knots[i] < self.knots[i + 1])
    }

    /// The curve's piece over `span`, measured from `origin`; `None` above
    /// [`STACK_DEGREE`].
    pub(crate) fn piece(&self, span: usize, origin: Point3) -> Option<BezierPiece> {
        let d = self.degree;
        if d > STACK_DEGREE {
            return None;
        }
        let (a, b) = (self.knots[span], self.knots[span + 1]);
        let mut c = [[0.0f64; 4]; STACK_DEGREE + 1];
        for (j, c) in c.iter_mut().enumerate().take(d + 1) {
            let (p, w) = (self.points[span - d + j], self.weights[span - d + j]);
            *c = [
                (p.x - origin.x) * w,
                (p.y - origin.y) * w,
                (p.z - origin.z) * w,
                w,
            ];
        }
        bernstein_piece(self.knots, d, span, &mut c);
        Some(BezierPiece { d, a, b, c })
    }

    /// The length of the curve between `u1` and `u2`, to within about
    /// `tolerance`.
    pub fn length_between(&self, u1: f64, u2: f64, tolerance: f64) -> f64 {
        let (lo, hi) = self.bounds();
        let (u1, u2) = (u1.max(lo).min(hi), u2.max(lo).min(hi));
        let (u1, u2) = if u1 <= u2 { (u1, u2) } else { (u2, u1) };
        self.spans()
            .map(|s| self.span_length(s, u1, u2, tolerance))
            .sum()
    }

    /// The length of the part of `span` between `u1` and `u2`, which take
    /// their share of `tolerance` by their share of the curve.
    fn span_length(&self, span: usize, u1: f64, u2: f64, tolerance: f64) -> f64 {
        let (a, b) = (self.knots[span], self.knots[span + 1]);
        let (from, to) = (u1.max(a), u2.min(b));
        if !(from < to) {
            return 0.0;
        }
        let (lo, hi) = self.bounds();
        let share = tolerance.max(1e-12) / (hi - lo);
        match self.piece(span, self.points[span]) {
            Some(p) => {
                let h = b - a;
                integrate(
                    &|s| p.jet(s).1.magnitude(),
                    (from - a) / h,
                    (to - a) / h,
                    share * h,
                    MAX_HALVINGS,
                )
            }
            None => integrate(
                &|u| self.jet(u, 1).d[0].magnitude(),
                from,
                to,
                share,
                MAX_HALVINGS,
            ),
        }
    }

    /// The parameter `length` along the curve from its start, to within
    /// about `tolerance` of length; the curve's ends where `length` is not on
    /// it.
    pub fn parameter_at_length(&self, length: f64, tolerance: f64) -> f64 {
        let (lo, hi) = self.bounds();
        if !(length > 0.0) {
            return lo;
        }
        let mut before = 0.0;
        for s in self.spans() {
            let (a, b) = (self.knots[s], self.knots[s + 1]);
            let here = self.span_length(s, a, b, tolerance);
            if before + here < length {
                before += here;
                continue;
            }
            // Length grows with the parameter: a Newton step where it stays
            // in the bracket, half the bracket where it does not.
            let want = length - before;
            let (mut low, mut high) = (a, b);
            let mut u = a + (b - a) * (want / here).min(1.0);
            for _ in 0..64 {
                let off = self.span_length(s, a, u, tolerance) - want;
                if off.abs() <= tolerance {
                    break;
                }
                if off > 0.0 {
                    high = u;
                } else {
                    low = u;
                }
                let next = u - off / self.jet(u, 1).d[0].magnitude();
                u = if next > low && next < high {
                    next
                } else {
                    0.5 * (low + high)
                };
                if !(low < u && u < high) {
                    break;
                }
            }
            return u;
        }
        hi
    }

    /// The parameter of the curve's nearest point to `p`, the least of them
    /// where several are as near, and that point.
    pub fn closest_point(&self, p: &Point3) -> (f64, Point3) {
        let (lo, hi) = self.bounds();
        let mut best = Nearest::at(self.point(lo) - *p, lo);
        best.offer(self.point(hi) - *p, hi);
        // Each span is judged by its own control points as they stand: the
        // curve over it lies among them. Only a span that could hold a nearer
        // point is worked out as a polynomial.
        let mut spans: Vec<(f64, usize)> = self
            .spans()
            .map(|s| (nearest_in_box(self.window(s, *p)), s))
            .collect();
        if let Some(&(_, s)) = spans.iter().min_by(|x, y| x.0.total_cmp(&y.0)) {
            let u = 0.5 * (self.knots[s] + self.knots[s + 1]);
            best.offer(self.point(u) - *p, u);
        }
        spans.retain(|s| s.0 <= best.d2);
        spans.sort_by(|x, y| x.0.total_cmp(&y.0));
        for (bound, s) in spans {
            if bound > best.d2 || best.d2 == 0.0 {
                break;
            }
            if best.beats(self.window(s, *p)) {
                continue;
            }
            match self.piece(s, *p) {
                Some(piece) => piece.nearest(&mut best),
                None => self.nearest_sampled(s, p, &mut best),
            }
        }
        (best.u, self.point(best.u))
    }

    /// The control points the curve over `span` lies among, seen from `p`.
    fn window(&self, span: usize, p: Point3) -> impl Iterator<Item = Vector3> + 'a {
        self.points[span - self.degree..=span]
            .iter()
            .map(move |q| *q - p)
    }

    /// Offers `best` the nearest point on `span` of a curve too high in
    /// degree for a [`BezierPiece`]: samples, four to each degree, and each
    /// that no neighbour betters polished between those neighbours.
    fn nearest_sampled(&self, span: usize, p: &Point3, best: &mut Nearest) {
        let (a, b) = (self.knots[span], self.knots[span + 1]);
        let n = 4 * (self.degree + 1);
        let at = |i: usize| a + (b - a) * (i as f64 / n as f64);
        let far: Vec<f64> = (0..=n)
            .map(|i| self.point(at(i)).distance_squared(p))
            .collect();
        for i in 0..=n {
            let (l, r) = (i.saturating_sub(1), (i + 1).min(n));
            if far[i] > far[l] || far[i] > far[r] {
                continue;
            }
            best.offer(self.point(at(i)) - *p, at(i));
            let u = super::bisection::newton_with_bisection_fallback(
                |u| {
                    let j = self.jet(u, 1);
                    (j.point - *p).dot(&j.d[0])
                },
                |u| {
                    let j = self.jet(u, 2);
                    j.d[0].magnitude_squared() + (j.point - *p).dot(&j.d[1])
                },
                at(i),
                at(l),
                at(r),
                1e-14,
                60,
            );
            best.offer(self.point(u) - *p, u);
        }
    }
}

/// Turns the `degree + 1` control points over `span` in `c` into those of the
/// span's polynomial on its own.
pub(crate) fn bernstein_piece(
    knots: &[f64],
    degree: usize,
    span: usize,
    c: &mut [[f64; 4]; STACK_DEGREE + 1],
) {
    let mut e = [[0.0f64; 4]; STACK_DEGREE + 1];
    bernstein_piece_in(knots, degree, span, c, &mut e);
    *c = e;
}

/// [`bernstein_piece`] of any degree: read from `c`, which it uses up, into
/// `e`, both `degree + 1` long or longer. The knots need not stop at the ends
/// of the spline: only the `degree` on either side of the span are read.
pub(crate) fn bernstein_piece_in(
    knots: &[f64],
    degree: usize,
    span: usize,
    c: &mut [[f64; 4]],
    e: &mut [[f64; 4]],
) {
    let d = degree;
    let (a, b) = (knots[span], knots[span + 1]);
    // The blossom at `a` as often as it takes, keeping the right-hand side
    // of the triangle: the points over the knots a, .., a, t[s+1], ...
    e[d] = c[d];
    for r in 1..=d {
        for j in (r..=d).rev() {
            let i = span - d + j;
            let t = (a - knots[i]) / (knots[i + d - r + 1] - knots[i]);
            c[j] = mix(&c[j - 1], &c[j], t);
        }
        e[d - r] = c[d];
    }
    // Then at `b`, each time in place of the farthest knot left.
    for m in 1..d {
        for j in (m + 1..=d).rev() {
            let t = (b - a) / (knots[span + j - m + 1] - a);
            e[j] = mix(&e[j - 1], &e[j], t);
        }
    }
}

/// `x` at `t = 0`, `y` at `t = 1`.
#[inline(always)]
pub(crate) fn mix(x: &[f64; 4], y: &[f64; 4], t: f64) -> [f64; 4] {
    let s = 1.0 - t;
    [
        s * x[0] + t * y[0],
        s * x[1] + t * y[1],
        s * x[2] + t * y[2],
        s * x[3] + t * y[3],
    ]
}

/// The nearest point in hand, seen from the point it is nearest to.
struct Nearest {
    q: Vector3,
    d2: f64,
    u: f64,
}

impl Nearest {
    fn at(q: Vector3, u: f64) -> Self {
        let d2 = q.magnitude_squared();
        Nearest { q, d2, u }
    }

    fn offer(&mut self, q: Vector3, u: f64) {
        let d2 = q.magnitude_squared();
        if d2 < self.d2 || (d2 == self.d2 && u < self.u) {
            *self = Nearest { q, d2, u };
        }
    }

    /// Whether nothing among `points` can be nearer: they all lie beyond the
    /// plane through the point in hand, square to the way to it.
    fn beats(&self, mut points: impl Iterator<Item = Vector3>) -> bool {
        self.d2 > 0.0 && points.all(|p| p.dot(&self.q) > self.d2)
    }
}

/// A squared distance from the origin nothing among `points` is nearer than:
/// that of the box round them.
fn nearest_in_box(points: impl Iterator<Item = Vector3>) -> f64 {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in points {
        for (x, v) in [p.x, p.y, p.z].into_iter().enumerate() {
            lo[x] = lo[x].min(v);
            hi[x] = hi[x].max(v);
        }
    }
    let d2: f64 = (0..3).map(|x| lo[x].max(-hi[x]).max(0.0).powi(2)).sum();
    // Short of it by the rounding of the points.
    d2 * (1.0 - 1e-12)
}

/// One polynomial piece of a rational curve in Bernstein form over `[a, b]`:
/// `c[i]` holds the weighted `x`, `y`, `z` and the weight.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BezierPiece {
    d: usize,
    a: f64,
    b: f64,
    c: [[f64; 4]; STACK_DEGREE + 1],
}

/// Coefficients of the stationarity polynomial: degree `3 d - 2` at most.
const G: usize = 3 * STACK_DEGREE;

/// How often a piece is halved before the search takes what it has.
const MAX_HALVINGS: usize = 24;

impl BezierPiece {
    /// The point, its first and its second derivative at `s` in `[0, 1]`
    /// (de Casteljau).
    #[inline]
    pub(crate) fn jet(&self, s: f64) -> (Vector3, Vector3, Vector3) {
        let d = self.d;
        if d == 0 {
            let c = &self.c[0];
            let p = Vector3::new(c[0], c[1], c[2]) / c[3];
            return (p, Vector3::ZERO, Vector3::ZERO);
        }
        let mut q = self.c;
        for r in (2..d).rev() {
            for i in 0..=r {
                q[i] = mix(&q[i], &q[i + 1], s);
            }
        }
        let mut second = [0.0; 4];
        if d >= 2 {
            let f = (d * (d - 1)) as f64;
            for (x, o) in second.iter_mut().enumerate() {
                *o = f * (q[2][x] - 2.0 * q[1][x] + q[0][x]);
            }
            for i in 0..2 {
                q[i] = mix(&q[i], &q[i + 1], s);
            }
        }
        let h = mix(&q[0], &q[1], s);
        let first = |x: usize| d as f64 * (q[1][x] - q[0][x]);
        let w = h[3];
        let p = Vector3::new(h[0], h[1], h[2]) / w;
        let dw = first(3);
        let d1 = (Vector3::new(first(0), first(1), first(2)) - p * dw) / w;
        let d2 =
            (Vector3::new(second[0], second[1], second[2]) - p * second[3] - d1 * (2.0 * dw)) / w;
        (p, d1, d2)
    }

    /// The curve's parameter at `s` in `[0, 1]`.
    pub(crate) fn at(&self, s: f64) -> f64 {
        if s == 1.0 {
            self.b
        } else {
            self.a + (self.b - self.a) * s
        }
    }

    pub(crate) fn degree(&self) -> usize {
        self.d
    }

    /// The weight of control point `i`.
    pub(crate) fn weight(&self, i: usize) -> f64 {
        self.c[i][3]
    }

    /// The part of the piece between the parameters `lo` and `hi`; `None`
    /// where there is none.
    pub(crate) fn between(&self, lo: f64, hi: f64) -> Option<BezierPiece> {
        let mut p = *self;
        if hi < p.b {
            p = p.split((hi - p.a) / (p.b - p.a)).0;
            p.b = hi;
        }
        if lo > p.a && lo < p.b {
            p = p.split((lo - p.a) / (p.b - p.a)).1;
            p.a = lo;
        }
        (p.a < p.b && lo < p.b).then_some(p)
    }

    /// The two halves.
    pub(crate) fn halves(&self) -> (BezierPiece, BezierPiece) {
        self.split(0.5)
    }

    /// The two sides of `t` in `[0, 1]` (de Casteljau).
    fn split(&self, t: f64) -> (BezierPiece, BezierPiece) {
        let m = self.a + (self.b - self.a) * t;
        let (mut left, mut right) = (*self, *self);
        left.b = m;
        right.a = m;
        let q = &mut right.c;
        for r in (0..self.d).rev() {
            for i in 0..=r {
                q[i] = mix(&q[i], &q[i + 1], t);
            }
            left.c[self.d - r] = q[0];
        }
        (left, right)
    }

    /// The control points; the piece lies among them (weights are positive).
    pub(crate) fn points(&self) -> impl Iterator<Item = Vector3> + '_ {
        self.c[..=self.d]
            .iter()
            .map(|c| Vector3::new(c[0], c[1], c[2]) / c[3])
    }

    /// How often the distance from the origin can be stationary inside the
    /// piece: none, once, or more often than that (2).
    fn stationary_points(&self) -> usize {
        let d = self.d;
        if d == 0 {
            return 0;
        }
        // With A the weighted point and w the weight, |A|/w is stationary
        // where A . (w A' - w' A) is zero. Coefficients carry their binomial,
        // so that a product is a plain convolution; that keeps every sign.
        let mut binomial = [0.0f64; STACK_DEGREE + 1];
        let mut lower = [0.0f64; STACK_DEGREE + 1];
        let (mut x, mut y) = (1.0, 1.0);
        for i in 0..=d {
            binomial[i] = x;
            lower[i] = y;
            x = x * (d - i) as f64 / (i + 1) as f64;
            y = if i < d {
                y * (d - 1 - i) as f64 / (i + 1) as f64
            } else {
                0.0
            };
        }
        let mut h = [[0.0f64; 4]; STACK_DEGREE + 1];
        let mut dh = [[0.0f64; 4]; STACK_DEGREE + 1];
        for i in 0..=d {
            for k in 0..4 {
                h[i][k] = self.c[i][k] * binomial[i];
                if i < d {
                    dh[i][k] = (self.c[i + 1][k] - self.c[i][k]) * lower[i];
                }
            }
        }
        let polynomial = self.c[1..=d].iter().all(|c| c[3] == self.c[0][3]);
        let mut g = [0.0f64; G];
        let mut size = [0.0f64; G];
        let len;
        if polynomial {
            len = 2 * d;
            for i in 0..=d {
                for j in 0..d {
                    for k in 0..3 {
                        let t = h[i][k] * dh[j][k];
                        g[i + j] += t;
                        size[i + j] += t.abs();
                    }
                }
            }
        } else {
            let mut v = [[0.0f64; 3]; 2 * STACK_DEGREE];
            let mut vs = [[0.0f64; 3]; 2 * STACK_DEGREE];
            for i in 0..=d {
                for j in 0..d {
                    for k in 0..3 {
                        let (p, q) = (h[i][3] * dh[j][k], dh[j][3] * h[i][k]);
                        v[i + j][k] += p - q;
                        vs[i + j][k] += p.abs() + q.abs();
                    }
                }
            }
            len = 3 * d;
            for i in 0..=d {
                for j in 0..2 * d {
                    for k in 0..3 {
                        g[i + j] += h[i][k] * v[j][k];
                        size[i + j] += h[i][k].abs() * vs[j][k];
                    }
                }
            }
        }
        let (mut changes, mut last) = (0, 0.0f64);
        for (g, size) in g[..len].iter().zip(&size[..len]) {
            // A coefficient that is rounding alone has no sign to count.
            if g.abs() <= 64.0 * f64::EPSILON * size {
                continue;
            }
            if last * g < 0.0 {
                changes += 1;
            }
            last = g.signum();
        }
        changes.min(2)
    }

    /// Offers `best` the piece's nearest point to the origin.
    fn nearest(&self, best: &mut Nearest) {
        // Halves waiting, nearest first: at most one a level.
        let mut waiting: Vec<(BezierPiece, usize)> = vec![(*self, 0)];
        while let Some((p, depth)) = waiting.pop() {
            if nearest_in_box(p.points()) > best.d2 || best.beats(p.points()) {
                continue;
            }
            match p.stationary_points() {
                0 => {
                    best.offer(p.jet(0.0).0, p.a);
                    best.offer(p.jet(1.0).0, p.b);
                }
                1 => p.polish(best),
                _ if depth >= MAX_HALVINGS => p.polish(best),
                _ => {
                    let (l, r) = p.halves();
                    best.offer(r.jet(0.0).0, r.a);
                    let (dl, dr) = (nearest_in_box(l.points()), nearest_in_box(r.points()));
                    if dl <= dr {
                        waiting.push((r, depth + 1));
                        waiting.push((l, depth + 1));
                    } else {
                        waiting.push((l, depth + 1));
                        waiting.push((r, depth + 1));
                    }
                }
            }
        }
    }

    /// Offers `best` the piece's ends and the one stationary point between
    /// them, by Newton's method kept inside a bracket.
    fn polish(&self, best: &mut Nearest) {
        let slope = |s: f64| {
            let (p, d1, d2) = self.jet(s);
            (p.dot(&d1), d1.magnitude_squared() + p.dot(&d2), p)
        };
        let ends = (slope(0.0), slope(1.0));
        best.offer(ends.0 .2, self.a);
        best.offer(ends.1 .2, self.b);
        // The distance falls into the piece from both ends, or its one
        // stationary point is a farthest one.
        if !(ends.0 .0 < 0.0 && ends.1 .0 > 0.0) {
            return;
        }
        let (mut lo, mut hi) = (0.0, 1.0);
        let mut s = (-ends.0 .0 / (ends.1 .0 - ends.0 .0)).clamp(0.0, 1.0);
        for _ in 0..60 {
            let (f, df, _) = slope(s);
            if f == 0.0 {
                break;
            }
            if f < 0.0 {
                lo = s;
            } else {
                hi = s;
            }
            let next = s - f / df;
            let next = if next > lo && next < hi {
                next
            } else {
                0.5 * (lo + hi)
            };
            let step = (next - s).abs();
            s = next;
            if step <= 2.0 * f64::EPSILON {
                break;
            }
        }
        best.offer(slope(s).2, self.a + (self.b - self.a) * s);
    }
}

/// Nodes and weights of the 15-point Kronrod rule on `[-1, 1]`, from the
/// outside in, and of the 7-point Gauss rule on every second node (QUADPACK
/// `dqk15`).
const NODES: [f64; 8] = [
    0.991_455_371_120_812_6,
    0.949_107_912_342_758_5,
    0.864_864_423_359_769_1,
    0.741_531_185_599_394_4,
    0.586_087_235_467_691_1,
    0.405_845_151_377_397_2,
    0.207_784_955_007_898_47,
    0.0,
];
const KRONROD: [f64; 8] = [
    0.022_935_322_010_529_224,
    0.063_092_092_629_978_55,
    0.104_790_010_322_250_18,
    0.140_653_259_715_525_92,
    0.169_004_726_639_267_9,
    0.190_350_578_064_785_4,
    0.204_432_940_075_298_9,
    0.209_482_141_084_727_82,
];
const GAUSS: [f64; 4] = [
    0.129_484_966_168_869_7,
    0.279_705_391_489_276_64,
    0.381_830_050_505_118_93,
    0.417_959_183_673_469_4,
];

/// The integral of `f` over `[a, b]` to within `tolerance` per unit of the
/// parameter, halving where the two rules disagree (QUADPACK's estimate).
fn integrate(f: &impl Fn(f64) -> f64, a: f64, b: f64, tolerance: f64, halvings: usize) -> f64 {
    let (c, h) = (0.5 * (a + b), 0.5 * (b - a));
    let mid = f(c);
    let mut kronrod = KRONROD[7] * mid;
    let mut gauss = GAUSS[3] * mid;
    let mut at = [(0.0, 0.0); 7];
    for i in 0..7 {
        let x = h * NODES[i];
        at[i] = (f(c - x), f(c + x));
        let both = at[i].0 + at[i].1;
        kronrod += KRONROD[i] * both;
        if i % 2 == 1 {
            gauss += GAUSS[i / 2] * both;
        }
    }
    let mean = 0.5 * kronrod;
    let mut spread = KRONROD[7] * (mid - mean).abs();
    for (k, v) in KRONROD.iter().zip(&at) {
        spread += k * ((v.0 - mean).abs() + (v.1 - mean).abs());
    }
    let (apart, spread) = ((kronrod - gauss).abs() * h, spread * h);
    let error = if spread > 0.0 && apart > 0.0 {
        spread * (200.0 * apart / spread).powf(1.5).min(1.0)
    } else {
        apart
    };
    if error <= tolerance * (b - a) || error <= 50.0 * f64::EPSILON * kronrod * h || halvings == 0 {
        return kronrod * h;
    }
    integrate(f, a, c, tolerance, halvings - 1) + integrate(f, c, b, tolerance, halvings - 1)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    struct Spline {
        d: usize,
        p: Vec<Point3>,
        w: Vec<f64>,
        k: Vec<f64>,
    }

    impl Spline {
        fn view(&self) -> CurveView<'_> {
            CurveView::new(self.d, &self.p, &self.w, &self.k).unwrap()
        }
    }

    /// The same stream of numbers in `[0, 1)` on every run.
    fn numbers(mut x: u64) -> impl FnMut() -> f64 {
        move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    /// Splines of degree 1 to 9 and 17: plain and weighted, clamped and not,
    /// with a doubled knot in every third.
    fn splines() -> Vec<Spline> {
        let mut r = numbers(0x2545_F491_4F6C_DD1D);
        let mut out = Vec::new();
        for d in (1..=9).chain([17]) {
            for kind in 0..6 {
                let n = d + 1 + 4 * (kind % 3);
                let p = (0..n)
                    .map(|i| Point3::new(i as f64 + r(), 4.0 * r(), 4.0 * r()))
                    .collect();
                let w = (0..n)
                    .map(|_| if kind % 2 == 1 { 0.4 + r() } else { 1.0 })
                    .collect();
                let mut k: Vec<f64> = vec![0.0];
                for _ in 1..n + d + 1 {
                    let last = k[k.len() - 1];
                    k.push(last + 0.2 + r());
                }
                if kind < 4 {
                    let (a, b) = (k[d], k[n]);
                    k[..d].fill(a);
                    k[n + 1..].fill(b);
                }
                if kind % 3 == 2 && d > 1 {
                    k[d + 2] = k[d + 1];
                }
                out.push(Spline { d, p, w, k });
            }
        }
        out
    }

    /// A circle of radius `r` about the origin as four quarter arcs.
    fn circle(r: f64) -> Spline {
        let c = std::f64::consts::FRAC_1_SQRT_2;
        let at = [
            (1., 0.),
            (1., 1.),
            (0., 1.),
            (-1., 1.),
            (-1., 0.),
            (-1., -1.),
            (0., -1.),
            (1., -1.),
            (1., 0.),
        ];
        Spline {
            d: 2,
            p: at
                .iter()
                .map(|q| Point3::new(r * q.0, r * q.1, 0.0))
                .collect(),
            w: (0..9).map(|i| if i % 2 == 1 { c } else { 1.0 }).collect(),
            k: vec![0., 0., 0., 1., 1., 2., 2., 3., 3., 4., 4., 4.],
        }
    }

    #[test]
    fn asking_for_derivatives_moves_no_point() {
        for s in splines() {
            let v = s.view();
            let (lo, hi) = v.bounds();
            for i in 0..=40 {
                let u = lo + (hi - lo) * i as f64 / 40.0;
                let p = v.point(u);
                for nd in 1..=3 {
                    let q = v.jet(u, nd).point;
                    assert_eq!(
                        [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()],
                        [q.x.to_bits(), q.y.to_bits(), q.z.to_bits()],
                        "degree {} at {u}",
                        s.d
                    );
                }
            }
        }
    }

    /// Carried far from the origin a curve's derivative is the same but for
    /// rounding: what rounding does to it is within what is said, and what is
    /// said is not a thousand times too much.
    #[test]
    fn rounding_moves_a_derivative_by_no_more_than_is_said() {
        let away = Vector3::new(3.0e4, -7.0e4, 5.0e4);
        for s in splines().iter().filter(|s| s.d < 10) {
            // One span a ten-thousandth of the others.
            let mut near = Spline {
                d: s.d,
                p: s.p.clone(),
                w: s.w.clone(),
                k: s.k.clone(),
            };
            let first = near.view().spans().next().unwrap();
            let shut = 0.9999 * (near.k[first + 1] - near.k[first]);
            near.k[first + 1..].iter_mut().for_each(|k| *k -= shut);
            let far = Spline {
                p: near.p.iter().map(|p| *p + away).collect(),
                w: near.w.clone(),
                k: near.k.clone(),
                d: near.d,
            };
            let (a, b) = (near.view(), far.view());
            let (mut seen, mut said) = (0.0_f64, 0.0_f64);
            for span in a.spans() {
                for i in 1..40 {
                    let u = near.k[span] + (near.k[span + 1] - near.k[span]) * i as f64 / 40.0;
                    let (d, e) = (a.jet(u, 1).d[0], b.jet(u, 1).d[0]);
                    let (off, noise) = ((d - e).magnitude() / d.magnitude(), b.derivative_noise(u));
                    assert!(
                        off <= 8.0 * noise || noise == CurveView::WORST_NOISE,
                        "degree {} at {u}: {off:e}, said {noise:e}",
                        s.d
                    );
                    (seen, said) = (seen.max(off), said.max(noise));
                }
            }
            assert!(said < 1e3 * seen, "degree {}: {said:e} for {seen:e}", s.d);
        }
    }

    #[test]
    fn each_derivative_is_the_slope_of_the_one_before() {
        for s in splines().iter().filter(|s| s.d < 10) {
            let v = s.view();
            for span in v.spans() {
                let (a, b) = (s.k[span], s.k[span + 1]);
                let (u, h) = (a + 0.4 * (b - a), 1e-4 * (b - a));
                let at = |u: f64| {
                    let j = v.jet(u, 3);
                    [j.point.to_vec(), j.d[0], j.d[1], j.d[2]]
                };
                let (l, m, r) = (at(u - h), at(u), at(u + h));
                for k in 0..3 {
                    let slope = (r[k] - l[k]) / (2.0 * h);
                    let off = (slope - m[k + 1]).magnitude();
                    let size = 1.0 + m[k + 1].magnitude() + m[k].magnitude() / (b - a);
                    assert!(off < 1e-4 * size, "degree {} order {k}: off {off}", s.d);
                }
            }
        }
    }

    #[test]
    fn a_piece_is_the_curve_over_its_span() {
        let origin = Point3::new(0.3, -0.2, 0.7);
        for s in splines().iter().filter(|s| s.d <= STACK_DEGREE) {
            let v = s.view();
            for span in v.spans() {
                let piece = v.piece(span, origin).unwrap();
                let (l, r) = piece.halves();
                let h = piece.b - piece.a;
                for i in 1..10 {
                    let t = i as f64 / 10.0;
                    let j = v.jet(piece.a + h * t, 2);
                    let (p, d1, d2) = piece.jet(t);
                    assert!((p - (j.point - origin)).magnitude() < 1e-10);
                    assert!((d1 - j.d[0] * h).magnitude() < 1e-8 * (1.0 + d1.magnitude()));
                    assert!((d2 - j.d[1] * (h * h)).magnitude() < 1e-7 * (1.0 + d2.magnitude()));
                    let half = if t <= 0.5 {
                        l.jet(2.0 * t).0
                    } else {
                        r.jet(2.0 * t - 1.0).0
                    };
                    assert!((p - half).magnitude() < 1e-10);
                }
            }
        }
    }

    #[test]
    fn a_circle_measures_two_pi_r() {
        let c = circle(7.0);
        let v = c.view();
        let round = std::f64::consts::TAU * 7.0;
        for tolerance in [1e-3, 1e-6, 1e-10] {
            let l = v.length_between(0.0, 4.0, tolerance);
            assert!(
                (l - round).abs() < tolerance.max(1e-12),
                "{l} against {round}"
            );
        }
        assert!((v.length_between(3.0, 1.0, 1e-9) - 0.5 * round).abs() < 1e-9);
        assert_eq!(v.length_between(1.3, 1.3, 1e-9), 0.0);
    }

    #[test]
    fn lengths_agree_with_a_fine_polygon() {
        for s in splines() {
            let v = s.view();
            let (lo, hi) = v.bounds();
            // Knots among the samples: a polygon cuts a corner between them.
            let mut polygon = 0.0;
            for span in v.spans() {
                let (a, b) = (s.k[span], s.k[span + 1]);
                let mut last = v.point(a);
                for i in 1..=2000 {
                    let p = v.point(a + (b - a) * i as f64 / 2000.0);
                    polygon += last.distance(&p);
                    last = p;
                }
            }
            let l = v.length_between(lo, hi, 1e-9);
            assert!(
                (l - polygon).abs() < 1e-5 * l,
                "degree {}: {l} against {polygon}",
                s.d
            );
        }
    }

    #[test]
    fn a_parameter_found_by_length_stands_that_far_along() {
        for s in splines() {
            let v = s.view();
            let (lo, hi) = v.bounds();
            let whole = v.length_between(lo, hi, 1e-10);
            for i in 1..8 {
                let want = whole * i as f64 / 8.0;
                let u = v.parameter_at_length(want, 1e-9);
                let got = v.length_between(lo, u, 1e-10);
                assert!(
                    (got - want).abs() < 2e-9,
                    "degree {}: {got} for {want}",
                    s.d
                );
            }
            assert_eq!(v.parameter_at_length(-1.0, 1e-9), lo);
            assert_eq!(v.parameter_at_length(2.0 * whole, 1e-9), hi);
        }
    }

    #[test]
    fn no_sample_of_a_curve_is_nearer_than_its_nearest_point() {
        let mut r = numbers(0x9E37_79B9_7F4A_7C15);
        for s in splines() {
            let v = s.view();
            let (lo, hi) = v.bounds();
            let along: Vec<Point3> = (0..=4000)
                .map(|i| v.point(lo + (hi - lo) * i as f64 / 4000.0))
                .collect();
            for _ in 0..40 {
                let p = Point3::new(12.0 * r() - 1.0, 6.0 * r() - 1.0, 6.0 * r() - 1.0);
                let (u, q) = v.closest_point(&p);
                assert!(u >= lo && u <= hi);
                let d = q.distance(&p);
                let sampled = along
                    .iter()
                    .map(|a| a.distance(&p))
                    .fold(f64::INFINITY, f64::min);
                assert!(d <= sampled + 1e-9, "degree {}: {d} against {sampled}", s.d);
            }
        }
    }

    #[test]
    fn a_dip_between_samples_is_found() {
        // 200 spans and one control point pulled aside: 33 even samples pass
        // its dip by.
        let n = 203;
        let mut p: Vec<Point3> = (0..n).map(|i| Point3::new(i as f64, 0.0, 0.0)).collect();
        p[100].y = 5.0;
        let mut k = vec![0.0; 4];
        k.extend((1..200).map(|i| i as f64));
        k.extend([200.0; 4]);
        let w = vec![1.0; n];
        let v = CurveView::new(3, &p, &w, &k).unwrap();
        let (_, q) = v.closest_point(&Point3::new(100.0, 9.0, 0.0));
        assert!((q.y - 5.0 * 2.0 / 3.0).abs() < 1e-9, "{q:?}");
    }

    #[test]
    fn a_circle_seen_from_its_centre_is_answered_at_once() {
        // Every point is as near; from a hair off centre, one is.
        let c = circle(5.0);
        let t = std::time::Instant::now();
        for off in [0.0, 1e-15, 1e-12, 1e-9, 1e-6, 1e-3] {
            let (_, q) = c.view().closest_point(&Point3::new(off, 0.7 * off, 0.0));
            assert!((q.to_vec().magnitude() - 5.0).abs() < 1e-12);
            if off >= 1e-9 {
                let way = Vector3::new(1.0, 0.7, 0.0).normalize().unwrap();
                assert!((q.to_vec() / 5.0 - way).magnitude() < 1e-5, "{off}: {q:?}");
            }
        }
        assert!(t.elapsed().as_millis() < 200, "{:?}", t.elapsed());
    }

    #[test]
    fn a_point_of_the_curve_is_its_own_nearest() {
        for s in splines() {
            let v = s.view();
            let (lo, hi) = v.bounds();
            for i in 0..=30 {
                let p = v.point(lo + (hi - lo) * i as f64 / 30.0);
                let (_, q) = v.closest_point(&p);
                assert!(
                    q.distance(&p) < 1e-12 * 100.0,
                    "degree {}: {q:?} {p:?}",
                    s.d
                );
            }
        }
    }

    #[test]
    fn a_shape_that_does_not_add_up_is_refused() {
        let p = [Point3::ZERO; 3];
        assert!(CurveView::new(2, &p, &[1.0; 3], &[0.0; 6]).is_ok());
        assert!(CurveView::new(2, &p, &[1.0; 2], &[0.0; 6]).is_err());
        assert!(CurveView::new(2, &p, &[1.0; 3], &[0.0; 5]).is_err());
        assert!(CurveView::new(3, &p, &[1.0; 3], &[0.0; 7]).is_err());
    }
}

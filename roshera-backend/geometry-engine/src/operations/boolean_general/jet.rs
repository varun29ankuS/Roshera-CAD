//! Truncated Taylor series, for differentiating the swept families' closed
//! forms exactly.
//!
//! A family's chord at the angle `θ` is written once, generic over [`Num`]:
//! evaluated at an `f64` it gives the point; evaluated at a [`Jet`] seeded
//! with `θ(s)`'s own series it gives the point's first three derivatives in
//! `s` by the chain rule, to rounding, with no step size to choose.

use std::ops::{Add, Div, Mul, Neg, Sub};

use crate::math::{Point3, Vector3};

/// A number the closed forms are written over: `f64`, or a [`Jet`].
pub(crate) trait Num:
    Copy
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Div<Output = Self>
    + Neg<Output = Self>
{
    /// The constant `x`.
    fn k(x: f64) -> Self;
    /// The square root.
    fn root(self) -> Self;
    /// The sine and the cosine.
    fn sc(self) -> (Self, Self);
    /// The value, without its derivatives.
    fn val(self) -> f64;
}

impl Num for f64 {
    fn k(x: f64) -> f64 {
        x
    }
    fn root(self) -> f64 {
        self.sqrt()
    }
    fn sc(self) -> (f64, f64) {
        self.sin_cos()
    }
    fn val(self) -> f64 {
        self
    }
}

/// `f(s₀ + e) = c[0] + c[1]·e + … + c[N−1]·e^(N−1) + O(e^N)`: the value and
/// the Taylor coefficients of a function at one point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct J<const N: usize>(pub [f64; N]);

/// The jet the curves are differentiated with: to the third derivative.
pub(crate) type Jet = J<4>;

/// The longer jet a series about a turn or a node is read from.
pub(crate) type Jet6 = J<6>;

impl<const N: usize> J<N> {
    /// The variable itself at `x`.
    pub(crate) fn var(x: f64) -> J<N> {
        let mut c = [0.0; N];
        if let Some(c0) = c.first_mut() {
            *c0 = x;
        }
        if let Some(c1) = c.get_mut(1) {
            *c1 = 1.0;
        }
        J(c)
    }

    /// The `k`-th derivative, `k < N`: `k!` times the coefficient.
    pub(crate) fn d(self, k: usize) -> f64 {
        let fact: f64 = (1..=k).map(|i| i as f64).product();
        self.0.get(k).copied().unwrap_or(0.0) * fact
    }
}

impl<const N: usize> Add for J<N> {
    type Output = J<N>;
    fn add(self, o: J<N>) -> J<N> {
        let mut c = self.0;
        for (x, y) in c.iter_mut().zip(o.0) {
            *x += y;
        }
        J(c)
    }
}

impl<const N: usize> Sub for J<N> {
    type Output = J<N>;
    fn sub(self, o: J<N>) -> J<N> {
        let mut c = self.0;
        for (x, y) in c.iter_mut().zip(o.0) {
            *x -= y;
        }
        J(c)
    }
}

impl<const N: usize> Neg for J<N> {
    type Output = J<N>;
    fn neg(self) -> J<N> {
        J(self.0.map(|x| -x))
    }
}

// Reason: every index below runs over `0..N` or a sub-range of it, into
// arrays of length N.
#[allow(clippy::indexing_slicing)]
impl<const N: usize> Mul for J<N> {
    type Output = J<N>;
    fn mul(self, o: J<N>) -> J<N> {
        let (a, b) = (self.0, o.0);
        let mut c = [0.0; N];
        for k in 0..N {
            c[k] = (0..=k).map(|i| a[i] * b[k - i]).sum();
        }
        J(c)
    }
}

#[allow(clippy::indexing_slicing)]
impl<const N: usize> Div for J<N> {
    type Output = J<N>;
    fn div(self, o: J<N>) -> J<N> {
        let (a, b) = (self.0, o.0);
        let mut q = [0.0; N];
        for k in 0..N {
            let s: f64 = (1..=k).map(|j| b[j] * q[k - j]).sum();
            q[k] = (a[k] - s) / b[0];
        }
        J(q)
    }
}

#[allow(clippy::indexing_slicing)]
impl<const N: usize> Num for J<N> {
    fn k(x: f64) -> J<N> {
        let mut c = [0.0; N];
        if let Some(c0) = c.first_mut() {
            *c0 = x;
        }
        J(c)
    }

    fn root(self) -> J<N> {
        let a = self.0;
        let mut s = [0.0; N];
        s[0] = a[0].sqrt();
        for k in 1..N {
            let cross: f64 = (1..k).map(|j| s[j] * s[k - j]).sum();
            s[k] = (a[k] - cross) / (2.0 * s[0]);
        }
        J(s)
    }

    fn sc(self) -> (J<N>, J<N>) {
        // s' = c·x', c' = −s·x', coefficient by coefficient.
        let x = self.0;
        let (mut s, mut c) = ([0.0; N], [0.0; N]);
        (s[0], c[0]) = x[0].sin_cos();
        for k in 1..N {
            let kf = k as f64;
            s[k] = (1..=k).map(|j| j as f64 * x[j] * c[k - j]).sum::<f64>() / kf;
            c[k] = -(1..=k).map(|j| j as f64 * x[j] * s[k - j]).sum::<f64>() / kf;
        }
        (J(s), J(c))
    }

    fn val(self) -> f64 {
        self.0[0]
    }
}

/// A vector of [`Num`]s.
pub(crate) type V<T> = [T; 3];

pub(crate) fn vk<T: Num>(v: Vector3) -> V<T> {
    [T::k(v.x), T::k(v.y), T::k(v.z)]
}

pub(crate) fn pk<T: Num>(p: Point3) -> V<T> {
    [T::k(p.x), T::k(p.y), T::k(p.z)]
}

pub(crate) fn add<T: Num>(a: V<T>, b: V<T>) -> V<T> {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(crate) fn sub<T: Num>(a: V<T>, b: V<T>) -> V<T> {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn scale<T: Num>(a: V<T>, s: T) -> V<T> {
    [a[0] * s, a[1] * s, a[2] * s]
}

pub(crate) fn dot<T: Num>(a: V<T>, b: V<T>) -> T {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The point of an `f64` vector.
pub(crate) fn point(v: V<f64>) -> Point3 {
    Point3::new(v[0], v[1], v[2])
}

/// The `k`-th derivative of a vector of jets.
pub(crate) fn deriv(v: V<Jet>, k: usize) -> Vector3 {
    Vector3::new(v[0].d(k), v[1].d(k), v[2].d(k))
}

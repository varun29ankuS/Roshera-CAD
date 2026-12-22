//! The numbers under the kernel: vectors, matrices, tolerances, exact
//! predicates, B-splines and NURBS, linear solvers. It knows nothing of
//! faces, solids or models, so a change to the kernel does not rebuild it.
//! `geometry_engine::math` re-exports all of it.

// Reason: panicking is how a test reports.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod math;

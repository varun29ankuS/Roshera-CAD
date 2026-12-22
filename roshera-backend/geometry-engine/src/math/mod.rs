//! The kernel's maths: everything in `geometry_math`, and the three parts of
//! it that read the kernel's own curves and surfaces.

pub use geometry_math::math::*;

pub mod frame;
pub mod surface_intersection;
pub mod surface_plane_intersection;

#[cfg(test)]
mod shape_and_math_sweep;

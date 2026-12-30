// Core topology modules
pub mod allocation;
pub mod blending_surfaces;
pub mod boundary_mass_properties;
pub mod curve;
pub(crate) mod curve_meet;
pub mod datum;
pub mod development;
pub mod edge;
pub mod face;
pub mod fillet_surfaces;
pub mod helicoid;
pub mod r#loop;
pub mod mass_properties;
pub(crate) mod offsets;
pub mod p_curve;
pub mod persistent_id;
pub mod provenance;
pub mod qsic_curve;
pub mod shell;
pub mod snapshot;
pub mod solid;
pub mod spiral;
pub mod surface;
pub mod tolerance_propagation;
pub mod topology;
pub mod topology_builder;
pub mod validation;
pub mod vertex;

// AI-First Primitive System
pub mod ai_primitive_registry;
pub mod natural_language_schemas;
pub mod primitive_examples;
pub mod primitive_traits;

// Geometry intelligence
pub mod feature_recognition;
pub mod geometry_summary;
pub mod tool_schema_generator;

// AI-accessible primitives
pub mod box_primitive;
pub mod cone_primitive;
pub mod cylinder_primitive;
pub mod sphere_primitive;
pub mod torus_primitive;

// `builder` is a re-export alias for `topology_builder` — kept because
// tessellation, export, and ai-integration crates import via this path.
pub mod builder {
    pub use super::topology_builder::*;
}

#[cfg(test)]
pub mod primitive_tests;

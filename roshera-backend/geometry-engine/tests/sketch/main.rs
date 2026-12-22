//! geometry-engine tests: sketch. One program for the group, so the kernel is
//! linked once for all of them. Run one file with `cargo test --test sketch <file>::`.

mod polyline_curve;
mod sketch2d_circular_arc_exactness;
mod sketch2d_ellipse_closest_point;
mod sketch_certificate_gate;
mod sketch_column_order_determinism;
mod sketch_corner_fillet;
mod sketch_dcm_followups_a;
mod sketch_dcm_followups_b;
mod sketch_dcm_followups_c;
mod sketch_dcm_slice1_shared_arcs;
mod sketch_dcm_slice4_certificate_v2;
mod sketch_dcm_slice5_analytic_profiles;
mod sketch_dcm_slice6_constraints;
mod sketch_dcm_slice6_ops;
mod sketch_dcm_slice7_biomimicry;
mod sketch_dcm_slice7_generative;
mod sketch_diagnosis_determinism;
mod sketch_extrude_keeps_every_loop;
mod sketch_inference_snaps;
mod sketch_profile_crossings;
mod sketch_reentrant_hole_regression;
mod sketch_solve_verdict_rank;
mod sketch_solver_integration;
mod sketch_source_roundtrip;

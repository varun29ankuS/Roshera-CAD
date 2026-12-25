//! geometry-engine tests: mesh. One program for the group, so the kernel is
//! linked once for all of them. Run one file with `cargo test --test mesh <file>::`.

mod diag88_tess;
mod diag_cone_radial;
mod diag_cyl_cuboid_bool;
mod diag_cyl_offset;
mod diag_render;
mod diag_sphere_poke_82;
mod diag_tcyl;
mod mesh_core_split_tdd;
mod mesh_quality_fold_by_distance;
mod mesh_quality_invariant;
mod render_face_ids_watertight;
mod sdf_sign_any_surface;
mod spatial_broad_phase_pruning;
mod spatial_query_core;
mod tess_analytic_watertight;
mod tess_curved_cdt;
mod tess_quality_names_every_off_surface_face;
mod tess_seam_tjunction_65;
mod tess_wall_between_rims;
mod tessellated_window;
mod tessellation_chart_unlike_the_surface;
mod tessellation_properties;
mod tessellation_quality_invariant;
mod tessellation_trimmed_face_meets_its_edges;
mod torus_small_patch;

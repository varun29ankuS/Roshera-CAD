//! geometry-engine tests: surface. One program for the group, so the kernel is
//! linked once for all of them. Run one file with `cargo test --test surface <file>::`.

mod cone_cap_torus_band_soundness;
mod cone_plane_through_apex;
mod cone_point_classification;
mod cone_sphere_boolean;
mod curve_invariants;
mod curve_meetings;
mod curve_promises;
mod curve_to_nurbs_exactness;
mod curved_boolean_poke_envelope;
mod loft_orientation;
mod loft_validity_invariants;
mod nurbs_boolean_17;
mod nurbs_boolean_watertight;
mod nurbs_car_body;
mod nurbs_collapsed_apex;
mod nurbs_curve_invariants;
mod nurbs_interpolation_invariants;
mod nurbs_intersection_invariants;
mod nurbs_loft;
mod nurbs_projection;
mod nurbs_surface_invariants;
mod primitive_mass_invariants;
mod primitive_tess_watertight;
mod revolution_closed_profile;
mod revolution_closest_point_from_a_pole;
mod revolve_analytic_faces;
mod revolve_offset_axis;
mod revolve_validity_invariants;
mod revolve_volume_invariants;
mod revolve_watertight;
mod surface_closest_point_invariants;
mod surface_curvature_properties;
mod surface_eval_invariants;
mod surface_promises;
mod sweep_volume_invariants;

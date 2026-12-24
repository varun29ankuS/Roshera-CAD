//! The topology certificate: a solid's Betti numbers, counted twice --
//! once from the exact B-Rep, once from the tessellated mesh, with nothing
//! shared between the two counts but the solid they describe -- and required
//! to agree.
//!
//! A mesh that quietly caps a through-hole, or loses the shell of a void, is
//! still a closed, manifold, consistently-wound surface: every other mesh
//! check passes it. Its Betti numbers are what changed.
//!
//! # The mathematics
//!
//! Let `M ⊂ R³` be a compact solid whose boundary `∂M` is a disjoint union of
//! closed orientable surfaces `S_1 … S_n` (shells) of genus `g_1 … g_n`.
//! `M` has Betti numbers `b0` (connected pieces), `b1` (independent
//! tunnels) and `b2` (enclosed voids); `b3 = 0` because `M` has boundary.
//!
//! * **Nesting.** Each `S_i` is a closed surface in `R³`, so by the
//!   Jordan-Brouwer separation theorem it bounds a region `int(S_i)`. Let the
//!   DEPTH of `S_j` be the number of other shells `S_i` with
//!   `S_j ⊂ int(S_i)`. Walking in from infinity, every shell crossed toggles
//!   material / no material, and the region outside every shell is empty
//!   space. So a shell at EVEN depth has material just inside it: it is the
//!   outer boundary of a piece of `M`. A shell at ODD depth has empty space
//!   just inside it: it bounds a void of the piece around it. Each piece has
//!   exactly one outer shell, and each void is one complementary component.
//!   Hence
//!   `b0 = #{shells at even depth}`, and, by Alexander duality
//!   (`H̃_2(M) ≅ H̃^0(R³ ∖ M)`, the bounded components of the complement),
//!   `b2 = #{shells at odd depth}`.
//!   The roles the B-Rep records for its shells (outer, void, peer) are NOT
//!   read: they are exactly what a misfiled import or boolean gets wrong. A
//!   lump floating inside a cavity is at depth 2 -- material, not a void.
//!
//! * **Tunnels.** For a compact 3-manifold with boundary,
//!   `χ(M) = χ(∂M) / 2` (double `M` along its boundary: `χ(DM) = 0` for a
//!   closed odd-dimensional manifold, and `χ(DM) = 2χ(M) − χ(∂M)`). With
//!   `χ(S_i) = 2 − 2g_i`,
//!   `b0 − b1 + b2 = Σ (1 − g_i) = n − Σ g_i`,
//!   and since every shell is either a piece's outer shell or a void,
//!   `n = b0 + b2`, so
//!   `b1 = Σ g_i`.
//!   (Check: a box with a torus-shaped void has shells of genus 0 and 1 at
//!   depths 0 and 1, so `b = (1, 1, 1)`; a plate with four through-holes
//!   is one genus-4 shell, `b = (1, 4, 0)`.)
//!
//! # The two counts
//!
//! * **B-Rep** ([`brep_betti`]). Each shell's genus from its OWN
//!   Euler-Poincaré count `V − E + F − R = 2 − 2g`
//!   ([`crate::primitives::validation::euler_tally_of_shells`], which reads
//!   void edges, touching loops and seamless closed faces). Nesting by exact
//!   point classification against one shell at a time
//!   ([`crate::queries::point::side_of_shell`], the pseudonormal sign at the
//!   nearest boundary point): a point is inside a shell exactly when it is on
//!   a different side of it than a point far outside it, which makes the test
//!   independent of which way the shell's faces point. No bounding boxes
//!   decide anything; one only places the far point.
//! * **Mesh** ([`mesh_betti`]). The certification mesh welded by position
//!   (the welder and union-find of
//!   [`crate::harness::watertight::manifold_report_mesh`]), split into its
//!   connected surfaces, each one's genus from its own `V − E + F`, nesting
//!   by the generalized winding number of a few of each surface's vertices
//!   with respect to each other surface (`|w| ≈ 1` inside, `≈ 0` outside,
//!   either orientation). Nothing from the B-Rep is read: not the face map,
//!   not the shells.
//!
//! # The verdict
//!
//! * `Consistent` -- both counts were taken and all three numbers agree.
//! * `Inconsistent` -- both counts were taken and differ, OR the mesh exists
//!   but is not a closed 2-manifold (an open edge, a 3-fan edge, a surface
//!   whose `V − E + F` is not `2 − 2g`): such a mesh bounds no solid, so no
//!   solid's numbers can be its.
//! * `NotRun` -- there is no mesh, the B-Rep could not be counted, or a
//!   nesting could not be decided. Never a pass.

use crate::harness::watertight::ManifoldReport;
use crate::math::winding_number::{
    classify_winding_value, signed_solid_angle, WindingClassification,
};
use crate::math::{Point3, Vector3};
use crate::primitives::provenance::{BettiNumbers, TopologyCertificate, TopologyConsistency};
use crate::primitives::shell::ShellId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::queries::point::{side_of_shell, BoundaryIndex};
use crate::tessellation::mesh::TriangleMesh;

/// Points of each surface tested for containment in each other surface.
/// More than one, so a nesting the two readings disagree on (a coarse mesh
/// wall crossing a void close to it) is undecided, not guessed.
const NESTING_SAMPLES: usize = 3;

/// Candidate points of each mesh surface drawn, in turn, until
/// [`NESTING_SAMPLES`] of them lie off a given other surface.
const NESTING_CANDIDATES: usize = 16;

/// How near a mesh surface a point is ON it, for the winding number about
/// that surface: the distance the certification mesh welds vertices at.
const ON_SURFACE: f64 = crate::primitives::topology_builder::CERTIFICATE_MESH_WELD_EPS;

/// How far two surfaces of the certification mesh may cross each other where
/// the surfaces they follow do not: each stands off its own by up to the
/// mesh's chord.
const MESH_REACH: f64 = 2.0 * crate::primitives::topology_builder::CERTIFICATE_MESH_CHORD;

/// The squared distance from `p` to the triangle `a b c` (closest point by
/// the triangle's Voronoi regions: Ericson, Real-Time Collision Detection,
/// 5.1.5). A degenerate triangle reads as the nearest of its corners and
/// edges the same regions give.
fn distance_squared_to_triangle(p: &Point3, a: Point3, b: Point3, c: Point3) -> f64 {
    let (ab, ac, ap) = (b - a, c - a, *p - a);
    let (d1, d2) = (ab.dot(&ap), ac.dot(&ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return ap.magnitude_squared();
    }
    let bp = *p - b;
    let (d3, d4) = (ab.dot(&bp), ac.dot(&bp));
    if d3 >= 0.0 && d4 <= d3 {
        return bp.magnitude_squared();
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let t = d1 / (d1 - d3);
        return (ap - ab * t).magnitude_squared();
    }
    let cp = *p - c;
    let (d5, d6) = (ab.dot(&cp), ac.dot(&cp));
    if d6 >= 0.0 && d5 <= d6 {
        return cp.magnitude_squared();
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let t = d2 / (d2 - d6);
        return (ap - ac * t).magnitude_squared();
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let t = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return (bp - (c - b) * t).magnitude_squared();
    }
    let sum = va + vb + vc;
    if sum == 0.0 || !sum.is_finite() {
        // Degenerate (all regions above failed on a zero-area triangle):
        // the nearest corner.
        return ap
            .magnitude_squared()
            .min(bp.magnitude_squared())
            .min(cp.magnitude_squared());
    }
    let (v, w) = (vb / sum, vc / sum);
    (ap - ab * v - ac * w).magnitude_squared()
}

/// The Betti numbers of the region bounded by closed orientable surfaces of
/// the given genera at the given nesting depths (see the module docs):
/// `b0` = surfaces at even depth, `b2` = at odd depth, `b1` = Σ genus.
fn betti_from_surfaces(genera: &[usize], depths: &[usize]) -> BettiNumbers {
    let even = depths.iter().filter(|&&d| d % 2 == 0).count();
    BettiNumbers {
        b0: even,
        b1: genera.iter().sum(),
        b2: depths.len() - even,
    }
}

/// The genus `g` of a closed orientable surface with Euler characteristic
/// `chi = 2 − 2g`; `None` when `chi` is odd or above 2 (no such surface).
fn genus_of_characteristic(chi: i64) -> Option<usize> {
    (chi <= 2 && chi % 2 == 0).then(|| ((2 - chi) / 2) as usize)
}

/// Each surface's nesting depth: how many of the other surfaces enclose it.
/// `encloses(i, j)` says whether surface `i` encloses surface `j`.
fn nesting_depths(
    n: usize,
    encloses: impl Fn(usize, usize) -> Result<bool, String> + Sync,
) -> Result<Vec<usize>, String> {
    use rayon::prelude::*;
    let depth_of = |j: usize| -> Result<usize, String> {
        let mut depth = 0;
        for i in (0..n).filter(|&i| i != j) {
            depth += usize::from(encloses(i, j)?);
        }
        Ok(depth)
    };
    // Gathered in order first, so that the refusal named does not depend on
    // which surface was read soonest.
    let depths: Vec<Result<usize, String>> = (0..n).into_par_iter().map(depth_of).collect();
    depths.into_iter().collect()
}

/// The verdict of several containment readings of one surface's sample
/// points: they must exist and agree.
fn agreed(readings: &[bool], what: impl Fn() -> String) -> Result<bool, String> {
    match readings.split_first() {
        None => Err(format!("{}: no sample point could be classified", what())),
        Some((&first, rest)) if rest.iter().all(|&r| r == first) => Ok(first),
        Some(_) => Err(format!("{}: its sample points disagree", what())),
    }
}

/// `n` indices spread over `0..len` (first, middle, last, ...), distinct.
fn spread(len: usize, n: usize) -> Vec<usize> {
    if len == 0 {
        return Vec::new();
    }
    let mut out: Vec<usize> = (0..n.min(len))
        .map(|k| if n <= 1 { 0 } else { k * (len - 1) / (n - 1) })
        .collect();
    out.dedup();
    out
}

/// Where a face with no edges is sampled, as fractions of its surface's
/// parameter range: off the middle and off each other's symmetries, so that
/// where one lies on a contact (a ball touching the wall round it does so at
/// the middle of its range, or all round its equator) the others do not.
const SEAMLESS_SAMPLES: [(f64, f64); 5] = [
    (0.137, 0.311),
    (0.419, 0.683),
    (0.583, 0.229),
    (0.761, 0.569),
    (0.907, 0.421),
];

/// Points ON a shell, for testing which other shells enclose it: some of its
/// vertices, and for a face with no edges at all (a seamless sphere) points
/// over the surface's parameter range ([`SEAMLESS_SAMPLES`]).
fn brep_shell_samples(model: &BRepModel, shell: ShellId) -> Vec<Point3> {
    let mut vertices: Vec<u32> = Vec::new();
    let mut seamless: Vec<Point3> = Vec::new();
    let Some(sh) = model.shells.get(shell) else {
        return Vec::new();
    };
    for &face_id in &sh.faces {
        let Some(face) = model.faces.get(face_id) else {
            continue;
        };
        let mut any_edge = false;
        for loop_id in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            let Some(lp) = model.loops.get(loop_id) else {
                continue;
            };
            for &edge_id in &lp.edges {
                any_edge = true;
                if let Some(edge) = model.edges.get(edge_id) {
                    vertices.push(edge.start_vertex);
                    vertices.push(edge.end_vertex);
                }
            }
        }
        if !any_edge {
            if let Some(surface) = model.surfaces.get(face.surface_id) {
                let ((u0, u1), (v0, v1)) = surface.parameter_bounds();
                for (fu, fv) in SEAMLESS_SAMPLES {
                    let (u, v) = (u0 + (u1 - u0) * fu, v0 + (v1 - v0) * fv);
                    if u.is_finite() && v.is_finite() {
                        if let Ok(p) = surface.point_at(u, v) {
                            seamless.push(p);
                        }
                    }
                }
            }
        }
    }
    vertices.sort_unstable();
    vertices.dedup();
    let mut out: Vec<Point3> = spread(vertices.len(), NESTING_SAMPLES)
        .into_iter()
        .filter_map(|k| model.vertices.get(vertices[k]).map(|v| v.point()))
        .collect();
    out.extend(seamless);
    out
}

/// Points along a shell's edges, inside each edge's range (its vertices are
/// [`brep_shell_samples`]'s): where every vertex of a shell lies on another
/// shell, the nesting is read from these.
fn brep_shell_edge_points(model: &BRepModel, shell: ShellId) -> Vec<Point3> {
    let Some(sh) = model.shells.get(shell) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for &face_id in &sh.faces {
        let Some(face) = model.faces.get(face_id) else {
            continue;
        };
        for loop_id in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            let Some(lp) = model.loops.get(loop_id) else {
                continue;
            };
            for &edge_id in &lp.edges {
                let Some(edge) = model.edges.get(edge_id) else {
                    continue;
                };
                let Some(curve) = model.curves.get(edge.curve_id) else {
                    continue;
                };
                let (a, b) = (edge.param_range.start, edge.param_range.end);
                for k in 1..NESTING_SAMPLES + 1 {
                    let t = k as f64 / (NESTING_SAMPLES + 1) as f64;
                    if let Ok(p) = curve.point_at(a + (b - a) * t) {
                        out.push(p);
                    }
                }
            }
        }
    }
    out
}

/// A point well inside each face of a shell: where every edge of a shell
/// lies on another shell, the nesting is read from these.
fn brep_shell_face_points(model: &BRepModel, shell: ShellId) -> Vec<Point3> {
    let Some(sh) = model.shells.get(shell) else {
        return Vec::new();
    };
    sh.faces
        .iter()
        .filter_map(|&face| {
            let domain =
                crate::operations::boolean_general::face_domain::face_domain(model, face).ok()?;
            Some(domain.surface.eval(domain.interior_point()?))
        })
        .collect()
}

/// Points spanning where a shell lies: its vertices, a few points along each
/// of its edges, and a parameter grid over each face that has no edges. Only
/// used to place a point certainly outside every shell.
fn brep_shell_extent(model: &BRepModel, shell: ShellId) -> Vec<Point3> {
    let mut out = Vec::new();
    let Some(sh) = model.shells.get(shell) else {
        return out;
    };
    for &face_id in &sh.faces {
        let Some(face) = model.faces.get(face_id) else {
            continue;
        };
        let mut any_edge = false;
        for loop_id in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            let Some(lp) = model.loops.get(loop_id) else {
                continue;
            };
            for &edge_id in &lp.edges {
                any_edge = true;
                let Some(edge) = model.edges.get(edge_id) else {
                    continue;
                };
                let Some(curve) = model.curves.get(edge.curve_id) else {
                    continue;
                };
                let (a, b) = (edge.param_range.start, edge.param_range.end);
                for k in 0..=8 {
                    if let Ok(p) = curve.point_at(a + (b - a) * k as f64 / 8.0) {
                        out.push(p);
                    }
                }
            }
        }
        if !any_edge {
            if let Some(surface) = model.surfaces.get(face.surface_id) {
                let ((u0, u1), (v0, v1)) = surface.parameter_bounds();
                if [u0, u1, v0, v1].iter().all(|x| x.is_finite()) {
                    for i in 0..=6 {
                        for j in 0..=6 {
                            let u = u0 + (u1 - u0) * i as f64 / 6.0;
                            let v = v0 + (v1 - v0) * j as f64 / 6.0;
                            if let Ok(p) = surface.point_at(u, v) {
                                out.push(p);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// A point far outside every given point set: past their bounding box by ten
/// times its diagonal, in a direction no axis-aligned face is normal to.
fn far_point(points: &[Point3]) -> Option<Point3> {
    let first = *points
        .iter()
        .find(|p| p.x.is_finite() && p.y.is_finite() && p.z.is_finite())?;
    let (mut lo, mut hi) = (first, first);
    for p in points
        .iter()
        .filter(|p| p.x.is_finite() && p.y.is_finite() && p.z.is_finite())
    {
        lo = Point3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
        hi = Point3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
    }
    let center = (lo + hi) * 0.5;
    let diagonal = (hi - lo).magnitude();
    let direction = Vector3::new(0.5212, 0.3389, 0.7831).normalize().ok()?;
    Some(center + direction * (10.0 * diagonal + 1.0))
}

/// The solid's Betti numbers from its exact B-Rep (see the module docs).
/// `Err` says why they could not be counted.
pub(crate) fn brep_betti(model: &BRepModel, solid_id: SolidId) -> Result<BettiNumbers, String> {
    let shells = model
        .solids
        .get(solid_id)
        .map(|s| s.all_shells())
        .ok_or_else(|| format!("solid {solid_id} is not in the model"))?;
    let mut genera = Vec::with_capacity(shells.len());
    for &shell in &shells {
        let chi =
            crate::primitives::validation::euler_tally_of_shells(model, &[shell]).characteristic();
        let genus = genus_of_characteristic(chi).ok_or_else(|| {
            format!(
                "B-Rep shell {shell}: V − E + F − R = {chi}, not 2 − 2g of a closed orientable \
                 surface"
            )
        })?;
        genera.push(genus);
    }
    if shells.len() <= 1 {
        return Ok(betti_from_surfaces(&genera, &vec![0; shells.len()]));
    }

    let tol = model.tolerance().distance();
    let extent: Vec<Point3> = shells
        .iter()
        .flat_map(|&s| brep_shell_extent(model, s))
        .collect();
    let far = far_point(&extent).ok_or_else(|| "B-Rep shells have no points".to_string())?;
    // Which side of each shell the far point is on: its outside.
    let indices: Vec<BoundaryIndex<'_>> = shells
        .iter()
        .map(|&s| BoundaryIndex::over_shells(model, &[s]))
        .collect();
    let mut outside = Vec::with_capacity(shells.len());
    for (&shell, index) in shells.iter().zip(&indices) {
        outside.push(side_of_shell(shell, index, far, tol).ok_or_else(|| {
            format!("B-Rep shell {shell}: the side of a far point could not be classified")
        })?);
    }
    let samples: Vec<Vec<Point3>> = shells
        .iter()
        .map(|&s| brep_shell_samples(model, s))
        .collect();
    let depths = nesting_depths(shells.len(), |i, j| {
        let read = |points: &[Point3]| -> Vec<bool> {
            points
                .iter()
                .filter_map(|&p| side_of_shell(shells[i], &indices[i], p, tol))
                .map(|side| side != outside[i])
                .collect()
        };
        let mut readings = read(&samples[j]);
        // Where every vertex of shell `j` lies ON shell `i` (bodies touching
        // there: a cone's one vertex, its rim's seam, on the face it lies
        // along), none reads; points along its edges, off the contact, do.
        if readings.is_empty() {
            readings = read(&brep_shell_edge_points(model, shells[j]));
        }
        // A shell whose one edge is the contact (a cone's tip standing on
        // the rim of the hole that cut it off) is read inside its faces.
        if readings.is_empty() {
            readings = read(&brep_shell_face_points(model, shells[j]));
        }
        agreed(&readings, || {
            format!(
                "B-Rep: whether shell {} encloses shell {}",
                shells[i], shells[j]
            )
        })
    })?;
    Ok(betti_from_surfaces(&genera, &depths))
}

/// Why the mesh's Betti numbers could not be taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MeshBettiError {
    /// There is no mesh (the solid tessellates to nothing).
    Absent,
    /// The mesh is not a closed 2-manifold, so it bounds no solid.
    NotClosedManifold(String),
    /// A nesting the winding number could not decide.
    Undecided(String),
}

/// The Betti numbers of the solid a welded mesh bounds (see the module
/// docs). `report` must be
/// [`crate::harness::watertight::manifold_report_mesh`] of `mesh`.
pub(crate) fn mesh_betti(
    report: &ManifoldReport,
    mesh: &TriangleMesh,
) -> Result<BettiNumbers, MeshBettiError> {
    if report.component_tallies.is_empty() {
        return Err(MeshBettiError::Absent);
    }
    if !report.closed || report.nonmanifold_edges > 0 {
        return Err(MeshBettiError::NotClosedManifold(format!(
            "mesh: {} open edge(s), {} non-manifold edge(s), {} unwelded vertex(es)",
            report.boundary_edges, report.nonmanifold_edges, report.refused_weld_vertices
        )));
    }
    let mut genera = Vec::with_capacity(report.component_tallies.len());
    for (k, t) in report.component_tallies.iter().enumerate() {
        let chi = t.euler_characteristic();
        genera.push(genus_of_characteristic(chi).ok_or_else(|| {
            MeshBettiError::NotClosedManifold(format!(
                "mesh surface {k}: V − E + F = {chi}, not 2 − 2g of a closed orientable surface"
            ))
        })?);
    }
    let n = genera.len();
    if n == 1 {
        return Ok(betti_from_surfaces(&genera, &[0]));
    }

    // Candidate sample vertices of each surface: corners of triangles spread
    // over it, the first NESTING_SAMPLES spread as widely as they go.
    let mut triangles_of: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (ti, &c) in report.triangle_component.iter().enumerate() {
        if let Some(list) = triangles_of.get_mut(c as usize) {
            list.push(ti);
        }
    }
    let position = |ti: usize, corner: usize| -> Option<Point3> {
        let tri = mesh.triangles.get(ti)?;
        mesh.vertices.get(tri[corner] as usize).map(|v| v.position)
    };
    let candidates: Vec<Vec<Point3>> = triangles_of
        .iter()
        .map(|list| {
            let mut ks = spread(list.len(), NESTING_SAMPLES);
            for k in spread(list.len(), NESTING_CANDIDATES.min(list.len())) {
                if !ks.contains(&k) {
                    ks.push(k);
                }
            }
            ks.into_iter()
                .filter_map(|k| position(list[k], k % 3))
                .collect()
        })
        .collect();
    // One pass over the triangles per sample point: the winding number of
    // the point about every surface at once, and its distance to each.
    let reading_about_each = |p: &Point3| -> Vec<(f64, f64)> {
        let mut sum = vec![(0.0f64, f64::INFINITY); n];
        for (ti, tri) in mesh.triangles.iter().enumerate() {
            let Some(&c) = report.triangle_component.get(ti) else {
                continue;
            };
            let (Some(a), Some(b), Some(d), Some(slot)) = (
                mesh.vertices.get(tri[0] as usize),
                mesh.vertices.get(tri[1] as usize),
                mesh.vertices.get(tri[2] as usize),
                sum.get_mut(c as usize),
            ) else {
                continue;
            };
            slot.0 += signed_solid_angle(p, &a.position, &b.position, &d.position);
            slot.1 = slot.1.min(distance_squared_to_triangle(
                p, a.position, b.position, d.position,
            ));
        }
        sum.iter()
            .map(|&(s, d2)| (s / (4.0 * std::f64::consts::PI), d2.sqrt()))
            .collect()
    };
    // A surface's samples about every other surface: candidates in turn
    // until each other surface has NESTING_SAMPLES of them clear of it. Where
    // two bodies touch (at a point, along a line), candidates lie ON the other
    // surface, where the winding number is no reading at all (one half, or
    // nought or one by the sign of a rounded zero); those are passed over,
    // as the B-Rep count passes over a point `side_of_shell` cannot place.
    // Those within what the meshes stand off their surfaces are read only
    // where no candidate is clear: a facet of the ball round a smaller one
    // that touches it from inside cuts the smaller one off near the contact.
    let readings_of = |j: usize| -> Vec<Vec<f64>> {
        let mut clear: Vec<Vec<f64>> = vec![Vec::new(); n];
        let mut close: Vec<Vec<f64>> = vec![Vec::new(); n];
        for p in &candidates[j] {
            if (0..n).all(|i| i == j || clear[i].len() >= NESTING_SAMPLES) {
                break;
            }
            for (i, (w, d)) in reading_about_each(p).into_iter().enumerate() {
                if i == j || d <= ON_SURFACE {
                    continue;
                }
                let reads_clear = d > MESH_REACH;
                let out = if reads_clear { &mut clear } else { &mut close };
                if out[i].len() < NESTING_SAMPLES {
                    out[i].push(w);
                }
            }
        }
        clear
            .into_iter()
            .zip(close)
            .map(|(clear, close)| if clear.is_empty() { close } else { clear })
            .collect()
    };
    let windings: Vec<Vec<Vec<f64>>> = {
        use rayon::prelude::*;
        (0..n).into_par_iter().map(readings_of).collect()
    };
    let depths = nesting_depths(n, |i, j| {
        let mut readings = Vec::new();
        for &w in &windings[j][i] {
            match classify_winding_value(w) {
                WindingClassification::Inside => readings.push(true),
                WindingClassification::Outside => readings.push(false),
                WindingClassification::LowConfidence { winding } => {
                    return Err(format!(
                        "mesh: whether surface {i} encloses surface {j}: winding number \
                         {winding:.3}"
                    ))
                }
            }
        }
        agreed(&readings, || {
            format!("mesh: whether surface {i} encloses surface {j}")
        })
    })
    .map_err(MeshBettiError::Undecided)?;
    Ok(betti_from_surfaces(&genera, &depths))
}

/// The verdict on two counts (see the module docs for the rule).
pub(crate) fn compare(
    brep: Result<BettiNumbers, String>,
    mesh: Result<BettiNumbers, MeshBettiError>,
) -> TopologyCertificate {
    let mut notes = Vec::new();
    let brep_ok = match brep {
        Ok(b) => Some(b),
        Err(e) => {
            notes.push(e);
            None
        }
    };
    let (mesh_ok, mesh_bounds_nothing) = match mesh {
        Ok(m) => (Some(m), false),
        Err(MeshBettiError::Absent) => {
            notes.push("mesh: the solid does not tessellate".to_string());
            (None, false)
        }
        Err(MeshBettiError::NotClosedManifold(e)) => {
            notes.push(e);
            (None, true)
        }
        Err(MeshBettiError::Undecided(e)) => {
            notes.push(e);
            (None, false)
        }
    };
    let consistent = match (brep_ok, mesh_ok) {
        _ if mesh_bounds_nothing => TopologyConsistency::Inconsistent,
        (Some(b), Some(m)) if b == m => TopologyConsistency::Consistent,
        (Some(b), Some(m)) => {
            notes.push(format!(
                "B-Rep b = {} but mesh b = {}",
                b.label(),
                m.label()
            ));
            TopologyConsistency::Inconsistent
        }
        _ => TopologyConsistency::NotRun,
    };
    TopologyCertificate {
        brep: brep_ok,
        mesh: mesh_ok,
        consistent,
        notes,
    }
}

/// The topology certificate of `solid_id` against its certification mesh:
/// `mesh` is `(manifold_report_mesh(m), m)`, or `None` when the solid does
/// not tessellate.
///
/// Where the two counts differ the mesh is counted again at a finer weld: a
/// lens a micrometre thick, which two rods that overlap by that much share,
/// has its two sides welded to each other near its rim, and reads as pierced
/// there. A finer weld only joins less, so a mesh that still bounds a solid
/// at it is read more truly.
pub fn topology_certificate(
    model: &BRepModel,
    solid_id: SolidId,
    mesh: Option<(&ManifoldReport, &TriangleMesh)>,
) -> TopologyCertificate {
    let mesh_count = match mesh {
        Some((report, m)) => mesh_betti(report, m),
        None => Err(MeshBettiError::Absent),
    };
    let brep_count = brep_betti(model, solid_id);
    let certificate = compare(brep_count.clone(), mesh_count);
    if certificate.consistent == TopologyConsistency::Inconsistent {
        let finer = mesh.and_then(|(_, m)| {
            let report = crate::harness::watertight::finer_report(model, solid_id, m, ON_SURFACE)?;
            Some(compare(brep_count, mesh_betti(&report, m)))
        });
        if let Some(agreed) = finer.filter(|c| c.consistent == TopologyConsistency::Consistent) {
            return agreed;
        }
    }
    certificate
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Matrix4;
    use crate::tessellation::mesh::MeshVertex;

    #[test]
    fn genus_from_characteristic() {
        assert_eq!(genus_of_characteristic(2), Some(0));
        assert_eq!(genus_of_characteristic(0), Some(1));
        assert_eq!(genus_of_characteristic(-6), Some(4));
        assert_eq!(genus_of_characteristic(1), None);
        assert_eq!(genus_of_characteristic(4), None);
    }

    #[test]
    fn betti_from_depths() {
        // Box with a torus void: genus 0 at depth 0, genus 1 at depth 1.
        let b = betti_from_surfaces(&[0, 1], &[0, 1]);
        assert_eq!((b.b0, b.b1, b.b2), (1, 1, 1));
        // A lump inside a cavity: depth 2 is material.
        let b = betti_from_surfaces(&[0, 0, 0], &[0, 1, 2]);
        assert_eq!((b.b0, b.b1, b.b2), (2, 0, 1));
    }

    /// A mesh of closed surfaces, each given by its corners and its
    /// triangles (indices into its own corners), placed by `pose`.
    fn mesh_of(surfaces: &[(Vec<Point3>, Vec<[u32; 3]>)], pose: &Matrix4) -> TriangleMesh {
        let mut mesh = TriangleMesh::new();
        for (k, (corners, triangles)) in surfaces.iter().enumerate() {
            let base = mesh.vertices.len() as u32;
            for p in corners {
                mesh.add_vertex(MeshVertex {
                    position: pose.transform_point(p),
                    normal: Vector3::Z,
                    uv: None,
                });
            }
            for t in triangles {
                mesh.add_triangle(base + t[0], base + t[1], base + t[2]);
                mesh.face_map.push(k as u32);
            }
        }
        mesh
    }

    /// The box from `lo` to `hi`, its 12 triangles wound outward.
    fn box_surface(lo: [f64; 3], hi: [f64; 3]) -> (Vec<Point3>, Vec<[u32; 3]>) {
        let c = |i: usize| {
            Point3::new(
                if i & 1 == 0 { lo[0] } else { hi[0] },
                if i & 2 == 0 { lo[1] } else { hi[1] },
                if i & 4 == 0 { lo[2] } else { hi[2] },
            )
        };
        let corners = (0..8).map(c).collect();
        let quads = [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        let triangles = quads
            .iter()
            .flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]])
            .collect();
        (corners, triangles)
    }

    /// The tetrahedron on corners `p` (its triangles in an order whose
    /// spread corners all fall on `p[0]` but the third triangle's: the
    /// sampler's first candidates on the corner that touches).
    fn tetra(p: [Point3; 4]) -> (Vec<Point3>, Vec<[u32; 3]>) {
        (p.to_vec(), vec![[0, 1, 2], [3, 0, 2], [1, 3, 2], [0, 3, 1]])
    }

    fn mesh_betti_of(
        surfaces: &[(Vec<Point3>, Vec<[u32; 3]>)],
        pose: &Matrix4,
    ) -> Result<BettiNumbers, MeshBettiError> {
        let mesh = mesh_of(surfaces, pose);
        // Each surface welded on its own, as the certificate welds a
        // solid's bodies (the peer-body contract).
        let body: Vec<u32> = surfaces
            .iter()
            .enumerate()
            .flat_map(|(k, (corners, _))| std::iter::repeat_n(k as u32, corners.len()))
            .collect();
        let report = crate::harness::watertight::manifold_report_mesh_by_body(
            &mesh,
            ON_SURFACE,
            Some(&body),
            &Default::default(),
        )
        .ok_or(MeshBettiError::Absent)?;
        mesh_betti(&report, &mesh)
    }

    /// Two closed surfaces that touch -- a tetrahedron's corner inside a
    /// box's top face, at one of the box's corners, and its edge along the
    /// box's top -- bound two pieces (2·0·0), unrotated and turned: the
    /// nesting samples on the contact are no reading and are passed over. A
    /// tetrahedron inside the box is a void's piece (1·0·1), and one apart
    /// two pieces. Before, the corner on the box face was sampled and read
    /// as one half (or nought or one by a rounded zero's sign).
    #[test]
    fn surfaces_that_touch_nest_by_samples_off_the_contact() {
        let p = Point3::new;
        let slab = box_surface([-2.0, -2.0, -1.0], [2.0, 2.0, 0.0]);
        let up = |q: Point3| {
            tetra([
                q,
                p(q.x + 1.0, q.y + 0.2, 1.0),
                p(q.x - 0.4, q.y + 0.9, 1.3),
                p(q.x - 0.3, q.y - 0.8, 0.8),
            ])
        };
        let along_an_edge = tetra([
            p(-0.7, 0.35, 0.0),
            p(0.2, 0.9, 1.0),
            p(-0.5, -0.6, 1.2),
            p(0.9, 0.15, 0.0),
        ]);
        let inside = tetra([
            p(-1.0, -1.0, -0.9),
            p(1.0, -0.5, -0.8),
            p(0.0, 1.0, -0.7),
            p(0.1, 0.0, -0.1),
        ]);
        let apart = up(p(0.3, 0.2, 0.0))
            .0
            .iter()
            .map(|q| p(q.x, q.y, q.z + 0.5))
            .collect();
        let apart = (apart, up(Point3::ORIGIN).1);
        let two = BettiNumbers {
            b0: 2,
            b1: 0,
            b2: 0,
        };
        let poses = [
            ("unrotated", Matrix4::IDENTITY),
            (
                "turned",
                Matrix4::rotation_axis(
                    Point3::new(0.4, -0.3, 0.2),
                    Vector3::new(0.3, -0.7, 0.5),
                    0.83,
                )
                .unwrap(),
            ),
        ];
        let cases = [
            ("corner in the face", up(p(0.3, 0.2, 0.0)), two),
            ("corner on the box's corner", up(p(2.0, 2.0, 0.0)), two),
            ("edge along the face", along_an_edge, two),
            (
                "inside",
                inside,
                BettiNumbers {
                    b0: 1,
                    b1: 0,
                    b2: 1,
                },
            ),
            ("apart", apart, two),
        ];
        let mut failures = Vec::new();
        for (pose_name, pose) in &poses {
            for (name, tet, want) in &cases {
                let got = mesh_betti_of(&[slab.clone(), tet.clone()], pose);
                if got.as_ref() != Ok(want) {
                    failures.push(format!("{name}, {pose_name}: {got:?}, want {want:?}"));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn verdict_rule() {
        let one = BettiNumbers {
            b0: 1,
            b1: 0,
            b2: 0,
        };
        let holed = BettiNumbers { b1: 1, ..one };
        assert_eq!(
            compare(Ok(one), Ok(one)).consistent,
            TopologyConsistency::Consistent
        );
        assert_eq!(
            compare(Ok(holed), Ok(one)).consistent,
            TopologyConsistency::Inconsistent
        );
        assert_eq!(
            compare(
                Ok(one),
                Err(MeshBettiError::NotClosedManifold("open".into()))
            )
            .consistent,
            TopologyConsistency::Inconsistent
        );
        assert_eq!(
            compare(Ok(one), Err(MeshBettiError::Absent)).consistent,
            TopologyConsistency::NotRun
        );
        assert_eq!(
            compare(Ok(one), Err(MeshBettiError::Undecided("?".into()))).consistent,
            TopologyConsistency::NotRun
        );
        assert_eq!(
            compare(Err("uncountable".into()), Ok(one)).consistent,
            TopologyConsistency::NotRun
        );
    }
}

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
use crate::tessellation::mesh::TriangleMesh;

/// Points of each surface tested for containment in each other surface.
/// More than one, so a nesting the two readings disagree on (a coarse mesh
/// wall crossing a void close to it) is undecided, not guessed.
const NESTING_SAMPLES: usize = 3;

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
    mut encloses: impl FnMut(usize, usize) -> Result<bool, String>,
) -> Result<Vec<usize>, String> {
    let mut depths = vec![0usize; n];
    for (j, depth) in depths.iter_mut().enumerate() {
        for i in (0..n).filter(|&i| i != j) {
            if encloses(i, j)? {
                *depth += 1;
            }
        }
    }
    Ok(depths)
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

/// Points ON a shell, for testing which other shells enclose it: some of its
/// vertices, and for a face with no edges at all (a seamless sphere) the
/// point at the middle of the surface's parameter range.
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
                let (u, v) = (0.5 * (u0 + u1), 0.5 * (v0 + v1));
                if u.is_finite() && v.is_finite() {
                    if let Ok(p) = surface.point_at(u, v) {
                        seamless.push(p);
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
    let mut outside = Vec::with_capacity(shells.len());
    for &shell in &shells {
        outside.push(
            crate::queries::point::side_of_shell(model, shell, far, tol).ok_or_else(|| {
                format!("B-Rep shell {shell}: the side of a far point could not be classified")
            })?,
        );
    }
    let samples: Vec<Vec<Point3>> = shells
        .iter()
        .map(|&s| brep_shell_samples(model, s))
        .collect();
    let depths = nesting_depths(shells.len(), |i, j| {
        let readings: Vec<bool> = samples[j]
            .iter()
            .filter_map(|&p| crate::queries::point::side_of_shell(model, shells[i], p, tol))
            .map(|side| side != outside[i])
            .collect();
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

    // Sample vertices of each surface: corners of triangles spread over it.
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
    let samples: Vec<Vec<Point3>> = triangles_of
        .iter()
        .map(|list| {
            spread(list.len(), NESTING_SAMPLES)
                .into_iter()
                .filter_map(|k| position(list[k], k % 3))
                .collect()
        })
        .collect();
    // One pass over the triangles per sample point: the winding number of
    // the point about every surface at once.
    let winding_about_each = |p: &Point3| -> Vec<f64> {
        let mut sum = vec![0.0f64; n];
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
            *slot += signed_solid_angle(p, &a.position, &b.position, &d.position);
        }
        sum.iter()
            .map(|s| s / (4.0 * std::f64::consts::PI))
            .collect()
    };
    let windings: Vec<Vec<Vec<f64>>> = {
        use rayon::prelude::*;
        samples
            .par_iter()
            .map(|points| points.iter().map(winding_about_each).collect())
            .collect()
    };
    let depths = nesting_depths(n, |i, j| {
        let mut readings = Vec::new();
        for w in &windings[j] {
            match classify_winding_value(w[i]) {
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
pub fn topology_certificate(
    model: &BRepModel,
    solid_id: SolidId,
    mesh: Option<(&ManifoldReport, &TriangleMesh)>,
) -> TopologyCertificate {
    let mesh_count = match mesh {
        Some((report, m)) => mesh_betti(report, m),
        None => Err(MeshBettiError::Absent),
    };
    compare(brep_betti(model, solid_id), mesh_count)
}

#[cfg(test)]
mod tests {
    use super::*;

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

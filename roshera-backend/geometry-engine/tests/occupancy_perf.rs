// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Occupancy X-ray performance regression (agent speed, 2026-12-02).
//!
//! On 2026-12-01 an agent asked for `occupancy_view` of the NIST heatsink at the
//! default resolution (n = 20). The query ran past the MCP's 120 s timeout while
//! holding the model, so the requests behind it waited: in the same agent turn a
//! `get_face` timed out at 120 s and ten ray queries waited about 50 s each, and in a
//! second agent session a `get_part` timed out and `drawing_dimensions` took 105 s.
//!
//! Two costs, two fixes:
//!
//! - Every one of the n³ cells asked for the exact nearest boundary point, and that
//!   search rebuilt every face's trim polygon (20 projected samples per edge, each a
//!   `closest_point` solve) on every call. The grid now prepares the boundary once
//!   (`SignedDistanceField`).
//! - The cells were classified one after another. They are independent exact
//!   evaluations and now run in parallel.
//!
//! Measured on the 121-face fixture below, n = 20, debug build, 12 logical cores
//! (2026-12-02): before both fixes 30.1 s; prepared only 15.1 s; parallel only
//! 8.4 s; both 3.6 s.
//!
//! The one test here guards both. It builds the same grid twice, in parallel both
//! times: once as the X-ray does, and once from one-shot `classify_point` calls,
//! which search the boundary afresh per cell and share no code with the prepared
//! field's per-point path. The two must agree cell for cell; the X-ray must beat
//! the one-shot grid clearly (so it cannot have gone back to a per-cell boundary
//! search, whether in the grid or in the prepared field), and must finish inside an
//! absolute budget (so it cannot have gone back to one cell at a time, nor to the
//! minutes the heatsink took).
//!
//! The fixture is a bumpy solid of revolution, the many-faced stress
//! `drawing_perf.rs` uses.

use std::time::{Duration, Instant};

use rayon::prelude::*;

use geometry_engine::operations::revolve::revolve_meridian;
use geometry_engine::operations::revolve::RevolveOptions;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::queries::occupancy::occupancy_grid;
use geometry_engine::queries::point::{classify_point, PointClass};

/// A stack of frustums whose radius oscillates, so every step is its own band:
/// `bands` curved faces, each bounded by circular rim edges.
fn bumpy_vase(model: &mut BRepModel, bands: usize) -> SolidId {
    let height = 100.0_f64;
    let mut profile: Vec<(f64, f64)> = Vec::with_capacity(bands + 2);
    profile.push((0.0, 0.0));
    for k in 0..bands {
        let z = height * (k as f64 + 1.0) / bands as f64;
        let r = 20.0 + 6.0 * (k as f64 * 0.7).sin();
        profile.push((r, z));
    }
    profile.push((0.0, height));
    revolve_meridian(model, &profile, RevolveOptions::default()).expect("revolve bumpy vase")
}

fn face_count(model: &BRepModel, solid: SolidId) -> usize {
    model
        .solids
        .get(solid)
        .expect("solid")
        .all_shells()
        .iter()
        .filter_map(|&sh| model.shells.get(sh))
        .map(|shell| shell.faces.len())
        .sum()
}

/// Budget for the X-ray grid: about 3x the 3.6 s measured with both fixes; the
/// old path (30.1 s) and a prepared but sequential grid (15.1 s) exceed it.
const OCCUPANCY_BUDGET_SECS: u64 = 10;

/// The least speed-up of the X-ray grid over the same grid from one-shot
/// boundary searches. Measured about 2.3x (8.4 s against 3.6 s); a grid that
/// searched the boundary afresh per cell would measure about 1x.
const PREPARED_MIN_SPEEDUP: f64 = 1.5;

/// The occupancy X-ray of a many-faced part at the agent's default resolution
/// prepares the boundary once, classifies the cells in parallel, and comes back in
/// seconds, with the answer a per-cell search gives.
#[test]
fn occupancy_of_a_many_faced_part_is_prepared_parallel_and_fast() {
    let mut m = BRepModel::new();
    let part = bumpy_vase(&mut m, 120);
    let faces = face_count(&m, part);
    assert!(
        faces >= 100,
        "fixture must be many-faced (got {faces} faces)"
    );
    let n = 20;

    let t = Instant::now();
    let grid = occupancy_grid(&m, part, n, 0.1);
    let prepared = t.elapsed();

    // The same cells from one-shot searches: inside when the signed distance is
    // <= 0, which is `classify_point` reading Inside, or On at zero tolerance.
    let t = Instant::now();
    let one_shot: Vec<bool> = (0..n * n * n)
        .into_par_iter()
        .map(|i| {
            let p = grid.cell_center(i % n, (i / n) % n, i / (n * n));
            matches!(
                classify_point(&m, part, p, 0.0),
                PointClass::Inside | PointClass::On
            )
        })
        .collect();
    let reference = t.elapsed();

    let speedup = reference.as_secs_f64() / prepared.as_secs_f64();
    eprintln!(
        "[occupancy_perf] {faces} faces, n = {n}: X-ray {:.2} s, one-shot grid {:.2} s \
         ({speedup:.2}x), fill {:.3}",
        prepared.as_secs_f64(),
        reference.as_secs_f64(),
        grid.fill_fraction
    );

    assert_eq!(
        grid.cells, one_shot,
        "the X-ray must read exactly what a per-cell boundary search reads"
    );
    assert!(
        grid.fill_fraction > 0.2,
        "the vase must read mostly solid (fill {})",
        grid.fill_fraction
    );
    assert!(
        speedup >= PREPARED_MIN_SPEEDUP,
        "the X-ray must prepare the boundary once, not search it afresh per cell: \
         {speedup:.2}x faster than one-shot searches, expected at least {PREPARED_MIN_SPEEDUP}x"
    );
    assert!(
        prepared < Duration::from_secs(OCCUPANCY_BUDGET_SECS),
        "occupancy n = {n} of a {faces}-face part must finish < {OCCUPANCY_BUDGET_SECS} s \
         (took {:.1} s): the cells must be classified in parallel",
        prepared.as_secs_f64()
    );
}

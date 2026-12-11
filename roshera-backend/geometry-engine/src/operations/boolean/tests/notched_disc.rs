//! A disc with two flats, notched by vertical cylinders at the flats.
//!
//! Recorded on 2026-12-06 in a live design (an agent's failure-map
//! reproductions on test blocks at X = 9000): an R94 disc, 25 thick, cut to
//! the flats y = +-41.9 by a box, then notched by R18 cylinders at
//! (9057, +54), (9057, -54) and (8943, +54). The third notch -- the mirror of
//! the first -- was accepted when recorded; since the boolean changes of
//! 2026-12-07 it is refused ("shell faces inward but reads outside the outer
//! shell"), so the stored history quarantines at that step on every boot.
//! OpenCascade (FreeCAD 1.0) on the same two operands: one valid solid, one
//! closed shell, 14 faces, volume 372235.5014 mm^3.

use super::*;
use crate::operations::transform::{transform_solid, TransformOptions};

/// The disc's volume after all three notches: OpenCascade's, and the closed\n/// form's (the flattened disc less three R18 segments, 2720.8766 mm^3 each).\n/// The kernel's export-grade volume reads it within 3 mm^3.
const OCCT_VOLUME: f64 = 372_235.5014;

/// Build the flattened disc at `ox` along X and cut the three notches.
/// Returns the final solid, or the first refusal with the notch it hit.
fn notched_disc(ox: f64) -> Result<(BRepModel, SolidId), String> {
    let mut model = BRepModel::new();
    let disc = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_cylinder_3d(Point3::new(ox, 0.0, -1.0), Vector3::Z, 94.0, 25.0)
            .map_err(|e| format!("disc: {e}"))?,
    );
    let slab = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_box_3d(188.0, 83.8, 25.0)
            .map_err(|e| format!("slab: {e}"))?,
    );
    transform_solid(
        &mut model,
        slab,
        crate::math::Matrix4::translation(ox, 0.0, 11.5),
        TransformOptions::default(),
    )
    .map_err(|e| format!("slab move: {e}"))?;
    let mut part = boolean_operation(
        &mut model,
        disc,
        slab,
        BooleanOp::Intersection,
        BooleanOptions::default(),
    )
    .map_err(|e| format!("flats: {e}"))?;
    for (k, (x, y)) in [(ox + 57.0, 54.0), (ox + 57.0, -54.0), (ox - 57.0, 54.0)]
        .into_iter()
        .enumerate()
    {
        let cutter = expect_solid(
            TopologyBuilder::new(&mut model)
                .create_cylinder_3d(Point3::new(x, y, -2.0), Vector3::Z, 18.0, 30.0)
                .map_err(|e| format!("cutter {k}: {e}"))?,
        );
        part = boolean_operation(
            &mut model,
            part,
            cutter,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .map_err(|e| format!("notch {k} at ({x}, {y}): {e}"))?;
    }
    Ok((model, part))
}

fn assert_cut_like_occt(ox: f64) {
    let (mut model, part) = notched_disc(ox).unwrap_or_else(|e| panic!("at x = {ox}: {e}"));
    // The export-grade volume (the audit volume is a mesh band: it reads the
    // flattened disc alone 4.1 mm^3 light).
    let volume = model
        .mass_properties_for(part)
        .map(|r| r.volume)
        .unwrap_or_else(|| panic!("at x = {ox}: the result has no measurable volume"));
    let shells = model.solids.get(part).map(|s| s.shell_count()).unwrap_or(0);
    assert_eq!(shells, 1, "at x = {ox}: one shell, as OpenCascade gives");
    assert!(
        (volume - OCCT_VOLUME).abs() < 1e-5 * OCCT_VOLUME,
        "at x = {ox}: volume {volume:.4} against OpenCascade's {OCCT_VOLUME:.4}"
    );
}

/// The recorded design, where it was recorded: the third notch is cut.
#[test]
fn the_third_notch_is_cut_at_x_9000() {
    assert_cut_like_occt(9000.0);
}

/// The same design at the origin: tells a size-relative tolerance defect
/// (fails only far out) from a geometric one (fails here too).
#[test]
fn the_third_notch_is_cut_at_the_origin() {
    assert_cut_like_occt(0.0);
}

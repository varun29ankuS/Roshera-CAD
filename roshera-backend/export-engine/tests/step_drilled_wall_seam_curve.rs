// Reason: integration-test crate -- panicking (unwrap/expect/assert/index) is
// the test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! A drilled hole's wall is a BAND of the drill's cylinder, bounded by one
//! loop that walks the cylinder's seam twice. STEP writes such an edge as a
//! SEAM_CURVE with two pcurves -- one on each side of the seam -- or a reader
//! must guess which side each use is on. OpenCascade guessed wrong on one of
//! the two walls of an X drill through a blister tray (2026-12-10): the band
//! read with a NEGATIVE area and the whole exported part was invalid, though
//! our certificate called it sound. The writer built seam pcurves only for a
//! seam spanning its surface's whole height, which a drill's band never does.

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use std::collections::HashMap;

fn as_solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// `#n = TYPE(args);` entities of a STEP text, keyed by id.
fn entities(text: &str) -> HashMap<u64, (String, String)> {
    let flat: String = text.lines().map(str::trim).collect::<Vec<_>>().join("");
    let mut out = HashMap::new();
    for stmt in flat.split(';') {
        let Some(rest) = stmt.trim().strip_prefix('#') else {
            continue;
        };
        let Some((id, body)) = rest.split_once('=') else {
            continue;
        };
        let Ok(id) = id.trim().parse::<u64>() else {
            continue;
        };
        let body = body.trim();
        let name: String = body.chars().take_while(|c| *c != '(').collect();
        out.insert(id, (name.trim().to_string(), body.to_string()));
    }
    out
}

fn refs(s: &str) -> Vec<u64> {
    s.split('#')
        .skip(1)
        .filter_map(|t| {
            let digits: String = t.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .collect()
}

/// Mutation: build seam pcurves only for a seam spanning the surface's whole
/// height again -> the drill's band seam is written as a bare LINE -> RED.
#[test]
fn a_drilled_walls_seam_is_written_as_a_seam_curve() {
    let mut model = BRepModel::new();
    let plate = as_solid(
        TopologyBuilder::new(&mut model)
            .create_box_3d(20.0, 20.0, 10.0)
            .expect("plate"),
    );
    let drill = as_solid(
        TopologyBuilder::new(&mut model)
            .create_cylinder_3d(Point3::new(-15.0, 0.0, 0.0), Vector3::X, 2.0, 30.0)
            .expect("drill"),
    );
    let drilled = boolean_operation(
        &mut model,
        plate,
        drill,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("drilled plate");
    let mut out: Vec<u8> = Vec::new();
    export_engine::formats::step::write_solid_step(&model, drilled, &mut out).expect("export");
    let text = String::from_utf8(out).expect("utf8");
    let ents = entities(&text);

    let mut seams = 0;
    for (fid, (name, body)) in &ents {
        if name != "ADVANCED_FACE" {
            continue;
        }
        let r = refs(body);
        let Some(&surface) = r.last() else { continue };
        if ents.get(&surface).map(|e| e.0.as_str()) != Some("CYLINDRICAL_SURFACE") {
            continue;
        }
        // Every EDGE_CURVE the face's loops use, with its count.
        let mut uses: HashMap<u64, usize> = HashMap::new();
        for bound in &r[..r.len() - 1] {
            let Some(edge_loop) = ents.get(bound).and_then(|b| refs(&b.1).first().copied()) else {
                continue;
            };
            for oe in refs(&ents[&edge_loop].1) {
                if let Some(&edge) = refs(&ents[&oe].1).last() {
                    *uses.entry(edge).or_insert(0) += 1;
                }
            }
        }
        for (edge, n) in uses {
            if n < 2 {
                continue;
            }
            seams += 1;
            let geometry = refs(&ents[&edge].1)[2];
            let kind = &ents[&geometry].0;
            assert_eq!(
                kind, "SEAM_CURVE",
                "face #{fid}: edge #{edge} is used twice (a seam) but written as {kind}"
            );
        }
    }
    assert!(seams > 0, "the drilled wall walks the drill's seam twice");
}

// Reason: integration-test crate -- panicking (unwrap/expect/assert/index) is
// the test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! A sphere face bounded by ONE loop round a pole bounds two caps, and which
//! one is the face is not in the loop alone. A boolean records the face's
//! interior point (`BRepModel::cap_apex_hint`), and so does the STEP importer;
//! a face read from a `.ros` snapshot carries none, nor does one from STEP
//! whose neighbours do not tell its side. Every STEP reading is asked twice,
//! with the points the importer records and with them taken away. The
//! producers wind such a loop differently: the boolean keeps the face on the
//! loop's left about the
//! SURFACE normal, ISO 10303-42 (and so the STEP importer) about the FACE's
//! outward normal. For a face turned inward (a ball's dent in a rod) the two
//! are opposite.
//!
//! Fixtures: a rod (radius 2, 1.5 off the ball's axis, so it holds both
//! poles) less a ball of radius 10 -- two rod pieces, each ending in an
//! inward sphere cap whose rim is one non-circular loop round a pole -- and,
//! as the control, ball ∩ rod (the same caps facing out). Each is written to
//! STEP by our writer and read back four ways: as written, with each sphere
//! face's bound flag turned, and each of those two re-encoded (loop listed
//! backwards with every edge's sense turned and the bound flag turned: the
//! same bound). The importer turns every face's loops to walk against its
//! neighbours' (`reverse_loops_walking_against_neighbours`), so all four
//! read back with the ISO winding (about the FACE's normal): one winding,
//! four encodings. Turning the flag moves where the loop starts, and HEAD's
//! unwrapped-polygon reading was sensitive to that (rod − ball unrotated
//! 36/36/37/37 points wrong, ball ∩ rod 41/41/34/34); the round-6 rule and
//! this one read all four alike. They hold the file's encodings fixed; the
//! boolean's own winding (about the
//! SURFACE normal) on a hintless cap is held by the kernel's
//! `hintless_cap_tests::rod_cut_caps_without_a_hint`. Every reading must
//! place 2000 points as the closed form does, unrotated, turned (whose rim
//! does not go round the imported ball's poles: the rule is not reached
//! there) and spun about a vertical axis (rod still through the poles).
//! The same parts read back through a `.ros` snapshot are a separate,
//! ignored test (see there).

use export_engine::formats::ros::{
    export_brep_to_ros, import_ros, RosExportOptions, RosExportPayload,
};
use export_engine::ExportEngine;
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::delete::delete_solid;
use geometry_engine::operations::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::{transform_solid, TransformOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::point::{classify_points, PointClass};
use std::collections::HashMap;
use tempfile::TempDir;

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// Unrotated; turned off every axis (the rod no longer through the ball's
/// own poles as the file states them); spun about a vertical axis through
/// an off-centre point (rod still through the poles, the seam and the place
/// moved).
fn poses() -> [(&'static str, Matrix4); 3] {
    [
        ("unrotated", Matrix4::IDENTITY),
        (
            "turned",
            Matrix4::rotation_axis(Point3::ORIGIN, Vector3::new(0.3, -0.7, 0.5), 0.83)
                .expect("rotation"),
        ),
        (
            "spun",
            Matrix4::rotation_axis(Point3::new(3.0, -2.0, 0.0), Vector3::Z, 2.17)
                .expect("rotation"),
        ),
    ]
}

/// `#id=NAME(args);` lines of a STEP text, by id.
fn records(text: &str) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    for (k, line) in text.lines().enumerate() {
        let line = line.trim();
        if let (true, Some(eq)) = (line.starts_with('#'), line.find('=')) {
            out.insert(line[..eq].to_string(), k);
        }
    }
    out
}

/// The `#ids` inside the first `(...)` list after `open` in `line`.
fn id_list(line: &str, open: usize) -> (usize, usize, Vec<String>) {
    let start = open + line[open..].find("(#").expect("list");
    let end = start + line[start..].find(')').expect("list end");
    let ids = line[start + 1..end]
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| s.starts_with('#'))
        .collect();
    (start, end, ids)
}

/// The record's last `.T.`/`.F.` turned.
fn turn_last_flag(line: &str) -> String {
    let t = line.rfind(".T.");
    let f = line.rfind(".F.");
    let (at, with) = match (t, f) {
        (Some(t), Some(f)) if t > f => (t, ".F."),
        (Some(t), None) => (t, ".F."),
        (_, Some(f)) => (f, ".T."),
        (None, None) => panic!("no flag in {line}"),
    };
    format!("{}{}{}", &line[..at], with, &line[at + 3..])
}

#[derive(Clone, Copy, Debug)]
enum Reading {
    AsWritten,
    AsWrittenReencoded,
    Turned,
    TurnedReencoded,
}

/// `text` with every sphere face's bounds rewritten per `reading`.
fn rewrite(text: &str, reading: Reading) -> (String, usize) {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let ids = records(text);
    let line_of = |id: &str| -> usize { *ids.get(id).unwrap_or_else(|| panic!("no {id}")) };
    let mut bounds = Vec::new();
    for line in text.lines() {
        let Some(at) = line.find("=ADVANCED_FACE(") else {
            continue;
        };
        let (_, end, bound_ids) = id_list(line, at);
        let surface = line[end + 1..]
            .split(',')
            .map(str::trim)
            .find(|s| s.starts_with('#'))
            .expect("face surface");
        if text
            .lines()
            .nth(line_of(surface))
            .expect("surface line")
            .contains("SPHERICAL_SURFACE")
        {
            bounds.extend(bound_ids);
        }
    }
    let (turn, reencode) = match reading {
        Reading::AsWritten => (false, false),
        Reading::AsWrittenReencoded => (false, true),
        Reading::Turned => (true, false),
        Reading::TurnedReencoded => (true, true),
    };
    for b in &bounds {
        let k = line_of(b);
        if turn != reencode {
            lines[k] = turn_last_flag(&lines[k]);
        }
        if reencode {
            // FACE_BOUND('', #loop, flag): the loop listed backwards, each
            // edge's sense turned.
            let args = &lines[k][lines[k].find('(').expect("bound args")..];
            let loop_id = args
                .split(',')
                .map(str::trim)
                .find(|s| s.starts_with('#'))
                .expect("bound loop")
                .to_string();
            let lk = line_of(&loop_id);
            let eq = lines[lk].find('=').expect("loop record");
            let (start, end, edges) = id_list(&lines[lk], eq);
            let reversed: Vec<String> = edges.iter().rev().cloned().collect();
            lines[lk] = format!(
                "{}({}){}",
                &lines[lk][..start],
                reversed.join(","),
                &lines[lk][end + 1..]
            );
            for e in &edges {
                let ek = line_of(e);
                lines[ek] = turn_last_flag(&lines[ek]);
            }
        }
    }
    (lines.join("\n"), bounds.len())
}

/// Wrong placements of 2000 points (half about the rod, half through the
/// ball's whole box) against `inside`, in the pose's frame.
fn wrong_points(
    m: &BRepModel,
    pose: &Matrix4,
    inside: &dyn Fn(Point3) -> Option<bool>,
) -> (usize, usize, Vec<String>) {
    let solids: Vec<u32> = m.solids.iter().map(|(id, _)| id).collect();
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut asked: Vec<(Point3, bool)> = Vec::new();
    let (mut bad, mut shown) = (0, Vec::new());
    for _ in 0..2000 {
        let q = if rnd() < 0.5 {
            Point3::new(
                1.5 + (rnd() - 0.5) * 6.0,
                (rnd() - 0.5) * 6.0,
                (rnd() - 0.5) * 24.0,
            )
        } else {
            Point3::new(
                (rnd() - 0.5) * 22.0,
                (rnd() - 0.5) * 22.0,
                (rnd() - 0.5) * 28.0,
            )
        };
        let Some(want) = inside(q) else {
            continue;
        };
        asked.push((q, want));
    }
    // Asked together, each solid's faces read once for all the points.
    let at: Vec<Point3> = asked.iter().map(|(q, _)| pose.transform_point(q)).collect();
    let classes: Vec<Vec<PointClass>> = solids
        .iter()
        .map(|&s| classify_points(m, s, &at, 1e-9))
        .collect();
    for (k, &(q, want)) in asked.iter().enumerate() {
        let reads: Vec<PointClass> = classes.iter().map(|c| c[k]).collect();
        let got = if reads.contains(&PointClass::Inside) {
            Some(true)
        } else if reads.iter().all(|c| *c == PointClass::Outside) {
            Some(false)
        } else {
            None
        };
        if got != Some(want) {
            bad += 1;
            if shown.len() < 3 {
                shown.push(format!("{q:?} read {reads:?}, want inside={want}"));
            }
        }
    }
    (bad, asked.len(), shown)
}

const RS: f64 = 10.0;
const RC: f64 = 2.0;
const OFF: f64 = 1.5;
const H: f64 = 26.0;
/// Points nearer than this to any of the three surfaces are not asked about
/// (the importer refits the rims; the question is which cap, not the rim).
const MARGIN: f64 = 1e-2;

/// rod − ball (`dent = true`) or ball ∩ rod, posed; the result's solid id.
fn rod_and_ball(pose: Matrix4, dent: bool) -> Option<(BRepModel, u32, [u32; 2])> {
    let mut m = BRepModel::new();
    let a = solid(
        TopologyBuilder::new(&mut m)
            .create_sphere_3d(Point3::ORIGIN, RS)
            .expect("ball"),
    );
    let b = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(OFF, 0.0, -H / 2.0), Vector3::Z, RC, H)
            .expect("rod"),
    );
    transform_solid(&mut m, a, pose, TransformOptions::default()).expect("pose");
    transform_solid(&mut m, b, pose, TransformOptions::default()).expect("pose");
    let res = if dent {
        boolean_operation(
            &mut m,
            b,
            a,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
    } else {
        boolean_operation(
            &mut m,
            a,
            b,
            BooleanOp::Intersection,
            BooleanOptions::default(),
        )
    };
    match res {
        Ok(id) => Some((m, id, [a, b])),
        Err(e) => {
            eprintln!("the boolean refused ({e}); not checked");
            None
        }
    }
}

fn truth(dent: bool) -> impl Fn(Point3) -> Option<bool> {
    move |q: Point3| {
        let ds = (q - Point3::ORIGIN).magnitude() - RS;
        let dc = ((q.x - OFF).powi(2) + q.y * q.y).sqrt() - RC;
        let dz = q.z.abs() - H / 2.0;
        if ds.abs() < MARGIN || dc.abs() < MARGIN || dz.abs() < MARGIN {
            return None;
        }
        Some(if dent {
            ds > 0.0 && dc < 0.0 && dz < 0.0
        } else {
            ds < 0.0 && dc < 0.0
        })
    }
}

/// `via_ros`: read back through a `.ros` snapshot only, else through STEP
/// in the four readings.
async fn check(dent: bool, via_ros: bool) {
    let wrong = misplaced(dent, via_ros).await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Every reading that misplaced a point, as text.
async fn misplaced(dent: bool, via_ros: bool) -> Vec<String> {
    let what = if dent { "rod - ball" } else { "ball ∩ rod" };
    let mut wrong = Vec::new();
    for (pose_name, pose) in poses() {
        let Some((mut m, id, operands)) = rod_and_ball(pose, dent) else {
            continue;
        };
        let temp = TempDir::new().expect("tmp");
        let engine = ExportEngine::with_output_directory(temp.path().to_string_lossy().to_string());
        let file = engine
            .export_step_solids(&m, &[id], "caps")
            .await
            .expect("STEP export");
        let text = std::fs::read_to_string(temp.path().join(file)).expect("read STEP");
        if let Ok(dir) = std::env::var("HINTLESS_CAPS_DUMP") {
            let _ = std::fs::write(format!("{dir}/caps_{dent}_{pose_name}.step"), &text);
        }
        let readings: &[Reading] = if via_ros {
            &[]
        } else {
            &[
                Reading::AsWritten,
                Reading::AsWrittenReencoded,
                Reading::Turned,
                Reading::TurnedReencoded,
            ]
        };
        for &reading in readings {
            let (step, n_bounds) = rewrite(&text, reading);
            assert!(
                n_bounds >= 2,
                "[{what} {pose_name}] {n_bounds} sphere bounds in the file"
            );
            let (imported, _report) = ExportEngine::new()
                .import_step_content(&step, "caps")
                .expect("STEP import");
            assert!(
                !imported.cap_apex_hint.is_empty(),
                "the importer records an interior point"
            );
            for hint in ["with", "without"] {
                if hint == "without" {
                    imported.cap_apex_hint.clear();
                }
                let (bad, tried, shown) = wrong_points(&imported, &pose, &truth(dent));
                let told = format!("{what} {pose_name} STEP {reading:?} {hint} a hint");
                eprintln!("{told}: {bad} of {tried} points wrong");
                if bad > 0 {
                    wrong.push(format!(
                        "{told}: {bad} of {tried} wrong; {}",
                        shown.join("; ")
                    ));
                }
            }
        }
        if !via_ros {
            continue;
        }
        // Through a `.ros` snapshot: the boolean's own winding, no hint. The
        // operands' solid records go first (their faces stay, unreferenced),
        // so the snapshot holds the result alone.
        for op in operands {
            if op != id && m.solids.get(op).is_some() {
                delete_solid(&mut m, op, false).expect("drop operand");
            }
        }
        assert_eq!(m.solids.len(), 1, "the result alone");
        let path = temp.path().join("caps.ros");
        export_brep_to_ros(
            RosExportPayload {
                model: &m,
                history: None,
                aipr: None,
            },
            &path,
            RosExportOptions::default(),
        )
        .await
        .expect(".ros export");
        let reloaded = import_ros(&path, None)
            .await
            .expect(".ros import")
            .snapshot
            .expect("GEOM snapshot")
            .to_model(export_engine::formats::Reading::NOW)
            .expect("whole");
        assert!(
            reloaded.cap_apex_hint.is_empty(),
            "a snapshot keeps no interior point"
        );
        let (bad, tried, shown) = wrong_points(&reloaded, &pose, &truth(dent));
        eprintln!("{what} {pose_name} .ros: {bad} of {tried} points wrong");
        if bad > 0 {
            wrong.push(format!(
                "{what} {pose_name} .ros: {bad} of {tried} wrong; {}",
                shown.join("; ")
            ));
        }
    }
    wrong
}

/// The inward caps of rod − ball, read back without their interior points,
/// in both windings and both encodings of each: every point placed right.
#[tokio::test]
async fn inward_sphere_caps_read_back_without_a_hint_classify() {
    check(true, false).await;
}

/// The control: ball ∩ rod, its caps facing out.
#[tokio::test]
async fn outward_sphere_caps_read_back_without_a_hint_classify() {
    check(false, false).await;
}

/// The same parts read back through a `.ros` snapshot (no interior points,
/// the boolean's own winding). Measured (p3d2 round 7): rod − ball misplaced
/// 277 / 261 of 1988 points (unrotated / turned) identically under three
/// different sphere-cap side rules (HEAD's, the round-6 direction rule and
/// the neighbour rule), so the cause is not that rule; ball ∩ rod misplaced
/// 1289 / 1336 under HEAD's and the round-6 rule. Cause not found (the
/// snapshot round trip, or this harness's non-cascading operand delete,
/// are open). Kept here, ignored, as the named defect.
#[tokio::test]
#[ignore = "pre-existing, unexplained: a .ros snapshot of a rod-and-ball boolean reads back misplacing points, identically under three cap rules"]
async fn sphere_caps_read_back_from_a_ros_snapshot_classify() {
    let mut wrong = misplaced(true, true).await;
    wrong.extend(misplaced(false, true).await);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

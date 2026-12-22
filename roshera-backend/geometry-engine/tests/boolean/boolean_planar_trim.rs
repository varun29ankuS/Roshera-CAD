// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! Boolean rebuild slice 1 (2026-12-06): a cutting curve is trimmed to a
//! planar face by EVERY loop of that face, exactly, before the face is split.
//!
//! The failures this file pins (kernel failure map 2026-12-06, class 5):
//! - **R1g**: a cylinder cut at the end of a straight-edged slot came back
//!   UNSOUND with its volume going UP (112,978.5 against 112,000 before the
//!   cut): the planar circle clip chained the face's outer loop and the
//!   slot's inner loop as ONE polygon.
//! - **R1m**: the same, with the hole made by a sketch inner loop.
//! - **K5-C**: a D-plate minus a D-cavity notched by an r18 cylinder:
//!   UNSOUND, 192 open edges -- an arc-bounded planar face against a
//!   partial-cylinder notch.
//!
//! The guards (R1e, R1f, R1i, R1j, R1l and the tangent slot end) must keep
//! today's outcome. Every part is built with the calls the API's
//! `create_box`, `create_cylinder`, `psketch_*` and `boolean` reach:
//! `create_box` places a `width × depth × height` box with its BASE centre at
//! `center` (`main.rs create_box_primitive`: the origin-centred box is moved
//! up by `height / 2`); `create_cylinder` stands the cylinder on `center` (the
//! centre of its bottom cap) along +Z.

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_ops::add_slot;
use geometry_engine::sketch2d::sketch_topology::{AnalyticLoop, ProfileExtractor, SketchTopology};
use geometry_engine::sketch2d::{Point2d, Sketch, SketchAnchor, Tolerance2d};
use std::collections::HashMap;
use std::f64::consts::PI;

// ── Builders: the API's placement conventions ───────────────────────────

/// `create_box`: `w × d × h`, base centre at `base` (the box spans
/// `base.z .. base.z + h`).
fn create_box(m: &mut BRepModel, w: f64, d: f64, h: f64, base: [f64; 3]) -> SolidId {
    let s = match TopologyBuilder::new(m).create_box_3d(w, d, h).expect("box") {
        GeometryId::Solid(s) => s,
        other => panic!("box built {other:?}"),
    };
    transform_solid(
        m,
        s,
        Matrix4::from_translation(&Vector3::new(base[0], base[1], base[2] + h / 2.0)),
        TransformOptions::default(),
    )
    .expect("place box");
    s
}

/// `create_cylinder`: radius `r`, height `h`, bottom-cap centre `base`, +Z.
fn create_cylinder(m: &mut BRepModel, r: f64, h: f64, base: [f64; 3]) -> SolidId {
    match TopologyBuilder::new(m)
        .create_cylinder_3d(Point3::new(base[0], base[1], base[2]), Vector3::Z, r, h)
        .expect("cylinder")
    {
        GeometryId::Solid(s) => s,
        other => panic!("cylinder built {other:?}"),
    }
}

/// `psketch_extrude` of every closed region of `sketch` (outer loop plus
/// holes, each as typed analytic edges), `distance` along +Z from the plane
/// z = `z0` -- the materialisation `csketch.rs extrusion_regions` performs.
fn extrude_sketch(m: &mut BRepModel, sketch: &Sketch, z0: f64, distance: f64) -> SolidId {
    let topo = SketchTopology::analyze(sketch, &Tolerance2d::default()).expect("topology");
    let profiles = ProfileExtractor::extract_for_extrusion(&topo).expect("profiles");
    let as_edges =
        |lp| match ProfileExtractor::analytic_loop_edges(sketch, &topo, lp).expect("extraction") {
            AnalyticLoop::Edges(edges) => ProfileLoop::Edges(edges),
            other => panic!("analytic loop expected, got {other:?}"),
        };
    let regions: Vec<ProfileRegion> = profiles
        .iter()
        .map(|p| ProfileRegion {
            outer: as_edges(&p.outer_boundary),
            holes: p.holes.iter().map(as_edges).collect(),
        })
        .collect();
    extrude_profile_regions(
        m,
        Point3::new(0.0, 0.0, z0),
        Vector3::X,
        Vector3::Y,
        &regions,
        distance,
        None,
        Tolerance::default(),
    )
    .expect("sketch extrude")
}

fn boolean(m: &mut BRepModel, a: SolidId, b: SolidId, op: BooleanOp) -> Result<SolidId, String> {
    boolean_operation(m, a, b, op, BooleanOptions::default()).map_err(|e| e.to_string())
}

fn diff(m: &mut BRepModel, a: SolidId, b: SolidId, what: &str) -> SolidId {
    boolean(m, a, b, BooleanOp::Difference)
        .unwrap_or_else(|e| panic!("{what}: difference refused: {e}"))
}

// ── Hand areas ──────────────────────────────────────────────────────────

/// Area of a disc of radius `r` cut to the band `|y| ≤ h` (a D-profile).
fn d_area(r: f64, h: f64) -> f64 {
    2.0 * (h * (r * r - h * h).sqrt() + r * r * (h / r).asin())
}

/// Area of the circular segment of a disc of radius `r` beyond a chord at
/// distance `d` from its centre.
fn segment_area(r: f64, d: f64) -> f64 {
    r * r * (d / r).acos() - d * (r * r - d * d).sqrt()
}

/// Area of the lens two discs (radii `r1`, `r2`, centres `d` apart) share.
fn lens_area(r1: f64, r2: f64, d: f64) -> f64 {
    let a1 = ((d * d + r1 * r1 - r2 * r2) / (2.0 * d * r1)).acos();
    let a2 = ((d * d + r2 * r2 - r1 * r1) / (2.0 * d * r2)).acos();
    r1 * r1 * (a1 - a1.sin() * a1.cos()) + r2 * r2 * (a2 - a2.sin() * a2.cos())
}

// ── Verdicts ────────────────────────────────────────────────────────────

/// What a boolean result looks like: the certificate verdict, the exact
/// volume, and the edges whose use count is not two (open = 1, non-manifold
/// = 3 or more).
#[derive(Debug)]
struct Outcome {
    sound: bool,
    volume: f64,
    faces: usize,
    open_edges: usize,
    non_manifold_edges: usize,
    errors: String,
}

fn outcome(m: &mut BRepModel, s: SolidId) -> Outcome {
    let cert = m.certify_solid(s);
    let volume = m.calculate_solid_volume(s).unwrap_or(f64::NAN);
    let solid = m.solids.get(s).expect("solid");
    let mut shells = vec![solid.outer_shell];
    shells.extend(solid.inner_shells.iter().copied());
    let mut uses: HashMap<u32, usize> = HashMap::new();
    let mut faces = 0usize;
    for sh in shells {
        for &f in &m.shells.get(sh).expect("shell").faces {
            faces += 1;
            let face = m.faces.get(f).expect("face");
            let mut loops = vec![face.outer_loop];
            loops.extend(face.inner_loops.iter().copied());
            for l in loops {
                for &e in &m.loops.get(l).expect("loop").edges {
                    *uses.entry(e).or_insert(0) += 1;
                }
            }
        }
    }
    Outcome {
        sound: cert.is_sound(),
        volume,
        faces,
        open_edges: uses.values().filter(|&&n| n == 1).count(),
        non_manifold_edges: uses.values().filter(|&&n| n > 2).count(),
        errors: format!("{:?} blocking {:?}", cert.errors, cert.blocking),
    }
}

fn assert_sound_with_volume(m: &mut BRepModel, s: SolidId, expected: f64, what: &str) {
    let o = outcome(m, s);
    eprintln!("{what}: {o:?} (hand volume {expected:.4})");
    assert!(o.sound, "{what}: must be SOUND: {}", o.errors);
    assert_eq!(o.open_edges, 0, "{what}: open edges: {o:?}");
    assert_eq!(o.non_manifold_edges, 0, "{what}: non-manifold edges: {o:?}");
    assert!(
        (o.volume - expected).abs() <= 1e-4 * expected,
        "{what}: volume {} must be the hand volume {expected}",
        o.volume
    );
}

/// The block every R1 case starts from: 100 × 60 × 20 at `x`, z 0..20.
fn block(m: &mut BRepModel, x: f64) -> SolidId {
    create_box(m, 100.0, 60.0, 20.0, [x, 0.0, 0.0])
}

/// The block with the 40 × 10 through-slot cut by a box (z −1..21), the
/// slot's +X end at `x + 20`.
fn block_with_slot(m: &mut BRepModel, x: f64) -> SolidId {
    let b = block(m, x);
    let slot = create_box(m, 40.0, 10.0, 22.0, [x, 0.0, -1.0]);
    let slotted = diff(m, b, slot, "slot");
    // The operand the cut starts from must itself be sound and exact, so a
    // failure below is the cut's own.
    assert_sound_with_volume(m, slotted, 120_000.0 - 40.0 * 10.0 * 20.0, "slotted block");
    slotted
}

/// Volume of the 100 × 60 × 20 block less the 40 × 10 slot and an r8
/// through-hole centred on the slot's end (x + 20, 0).
///
/// The disc (area π·8²) overlaps the slot in the half of its |y| ≤ 5 band
/// on the slot side of x = 20: d_area(8, 5) / 2. So the hole removes
/// (π·64 − d_area(8, 5)/2) · 20 beyond the slot:
///   d_area(8, 5) = 2·(5·√39 + 64·asin(5/8)) = 148.8669
///   120000 − 8000 − (201.0619 − 74.4334)·20 = 109467.43
fn r1g_hand_volume() -> f64 {
    120_000.0 - 40.0 * 10.0 * 20.0 - (PI * 64.0 - d_area(8.0, 5.0) / 2.0) * 20.0
}

// ── RED: the three failures ─────────────────────────────────────────────

/// R1g: block − slot box, then − cylinder r8 at the slot's end. The rim
/// circle crosses the slot's inner loop on the top and bottom faces.
#[test]
fn r1g_cylinder_at_a_straight_slot_end_is_sound_and_exact() {
    let mut m = BRepModel::new();
    let slotted = block_with_slot(&mut m, 2200.0);
    let cyl = create_cylinder(&mut m, 8.0, 22.0, [2220.0, 0.0, -1.0]);
    let out = diff(&mut m, slotted, cyl, "R1g");
    assert_sound_with_volume(&mut m, out, r1g_hand_volume(), "R1g");
}

/// R1m: the rectangular hole is a sketch INNER LOOP (outer 100 × 60,
/// hole 40 × 10, extruded 20), then − cylinder r8 at the hole's end.
#[test]
fn r1m_cylinder_at_a_sketch_hole_end_is_sound_and_exact() {
    let mut m = BRepModel::new();
    let sketch = Sketch::new("r1m".to_string(), SketchAnchor::xy());
    sketch
        .add_rectangle(Point2d::new(3350.0, -30.0), Point2d::new(3450.0, 30.0))
        .expect("outer");
    sketch
        .add_rectangle(Point2d::new(3380.0, -5.0), Point2d::new(3420.0, 5.0))
        .expect("hole");
    let plate = extrude_sketch(&mut m, &sketch, 0.0, 20.0);
    assert_sound_with_volume(&mut m, plate, 112_000.0, "R1m sketch plate");
    let cyl = create_cylinder(&mut m, 8.0, 22.0, [3420.0, 0.0, -1.0]);
    let out = diff(&mut m, plate, cyl, "R1m");
    assert_sound_with_volume(&mut m, out, r1g_hand_volume(), "R1m");
}

/// K5-C: D-plate (cylinder r100 h30 ∩ box 200 × 108 × 30) − cavity, the
/// cavity being (cylinder r94 h25 z −1..24 ∩ box 188 × 83.8 × 25) − a notch
/// cylinder r18 at (57, 54) (z −2..28).
///
/// Hand volume (closed-form areas, independent of the kernel):
/// - plate: D(100, 54) · 30, D(r, h) = 2(h√(r²−h²) + r²·asin(h/r));
/// - the cavity lies inside the plate and spans z 0..24 of it;
/// - its section is D(94, 41.9) less the notch: the r18 disc at (57, 54)
///   reaches below the cavity's y = 41.9 flat by the circular segment
///   beyond a chord 54 − 41.9 = 12.1 from its centre. That part of the
///   disc stays inside r94 (its farthest point, on the chord, is
///   (57 + √(18² − 12.1²), 41.9) at radius 81.8 < 94), so the segment is the
///   whole notch;
/// - volume = D(100, 54)·30 − (D(94, 41.9) − segment(18, 12.1))·24.
#[test]
fn k5c_d_plate_minus_a_notched_d_cavity_is_sound_and_exact() {
    let x = 10_800.0;
    let mut m = BRepModel::new();
    let disc = create_cylinder(&mut m, 100.0, 30.0, [x, 0.0, 0.0]);
    let bar = create_box(&mut m, 200.0, 108.0, 30.0, [x, 0.0, 0.0]);
    let plate = boolean(&mut m, disc, bar, BooleanOp::Intersection).expect("D-plate");
    assert_sound_with_volume(&mut m, plate, d_area(100.0, 54.0) * 30.0, "D-plate");
    let cdisc = create_cylinder(&mut m, 94.0, 25.0, [x, 0.0, -1.0]);
    let cbar = create_box(&mut m, 188.0, 83.8, 25.0, [x, 0.0, -1.0]);
    let cavity = boolean(&mut m, cdisc, cbar, BooleanOp::Intersection).expect("D-cavity");
    assert_sound_with_volume(&mut m, cavity, d_area(94.0, 41.9) * 25.0, "D-cavity");
    let notch = create_cylinder(&mut m, 18.0, 30.0, [x + 57.0, 54.0, -2.0]);
    let notched = diff(&mut m, cavity, notch, "notched cavity");
    let cavity_section = d_area(94.0, 41.9) - segment_area(18.0, 12.1);
    assert_sound_with_volume(&mut m, notched, cavity_section * 25.0, "notched cavity");
    let out = diff(&mut m, plate, notched, "K5-C");
    let expected = d_area(100.0, 54.0) * 30.0 - cavity_section * 24.0;
    assert_sound_with_volume(&mut m, out, expected, "K5-C");
}

// ── The riskiest new case ───────────────────────────────────────────────

/// One rim circle trimmed into TWO pieces on a planar face: a plate with a
/// 60 × 6 through-slot, then a cylinder r10 through the slot's centre. On
/// the top and bottom faces the r10 rim crosses the slot walls y = ±3 four
/// times; the pieces at y > 3 and y < −3 are kept, and each needs a
/// matching edge on BOTH the cap and the cylinder wall.
///
/// Hand volume: 100·60·20 − 60·6·20 − (π·10² − D(10, 3))·20, where
/// D(10, 3) is the part of the disc inside the slot's |y| ≤ 3 band (the
/// slot's x range ±30 covers the disc's ±10).
#[test]
fn a_rim_circle_cut_in_two_by_a_slot_is_sound_and_exact() {
    let mut m = BRepModel::new();
    let plate = create_box(&mut m, 100.0, 60.0, 20.0, [0.0, 0.0, 0.0]);
    let slot = create_box(&mut m, 60.0, 6.0, 22.0, [0.0, 0.0, -1.0]);
    let slotted = diff(&mut m, plate, slot, "slot");
    assert_sound_with_volume(
        &mut m,
        slotted,
        120_000.0 - 60.0 * 6.0 * 20.0,
        "slotted plate",
    );
    let cyl = create_cylinder(&mut m, 10.0, 22.0, [0.0, 0.0, -1.0]);
    let out = diff(&mut m, slotted, cyl, "two-piece rim");
    let expected = 120_000.0 - 60.0 * 6.0 * 20.0 - (PI * 100.0 - d_area(10.0, 3.0)) * 20.0;
    assert_sound_with_volume(&mut m, out, expected, "two-piece rim");
}

// ── Guards: today's outcome must hold ───────────────────────────────────

/// R1i: two overlapping round through-holes (r5 at x, r5 at x + 6). The
/// second rim circle crosses the first hole's ROUND inner loop.
#[test]
fn r1i_two_overlapping_round_holes_stay_sound_and_exact() {
    let mut m = BRepModel::new();
    let b = block(&mut m, 2600.0);
    let c1 = create_cylinder(&mut m, 5.0, 22.0, [2600.0, 0.0, -1.0]);
    let one = diff(&mut m, b, c1, "R1i first");
    let c2 = create_cylinder(&mut m, 5.0, 22.0, [2606.0, 0.0, -1.0]);
    let out = diff(&mut m, one, c2, "R1i");
    let expected = 120_000.0 - (2.0 * PI * 25.0 - lens_area(5.0, 5.0, 6.0)) * 20.0;
    assert_sound_with_volume(&mut m, out, expected, "R1i");
}

/// R1e: the obround tool built first (slot box ∪ tangent r5 cylinder),
/// then one cut.
#[test]
fn r1e_obround_tool_by_union_then_one_cut_stays_sound_and_exact() {
    let mut m = BRepModel::new();
    let b = block(&mut m, 1800.0);
    let slot = create_box(&mut m, 40.0, 10.0, 22.0, [1800.0, 0.0, -1.0]);
    let end = create_cylinder(&mut m, 5.0, 22.0, [1820.0, 0.0, -1.0]);
    let tool = boolean(&mut m, slot, end, BooleanOp::Union).expect("R1e tool");
    let out = diff(&mut m, b, tool, "R1e");
    let expected = 120_000.0 - (400.0 + PI * 25.0 / 2.0) * 20.0;
    assert_sound_with_volume(&mut m, out, expected, "R1e");
}

/// R1f: a sketch slot (centres (1980, 0) and (2020, 0), r5) extruded 22
/// from z = −1, cut in one go.
#[test]
fn r1f_sketch_slot_cut_in_one_go_stays_sound_and_exact() {
    let mut m = BRepModel::new();
    let b = block(&mut m, 2000.0);
    let sketch = Sketch::new("r1f".to_string(), SketchAnchor::xy());
    add_slot(
        &sketch,
        Point2d::new(1980.0, 0.0),
        Point2d::new(2020.0, 0.0),
        5.0,
    )
    .expect("slot");
    let tool = extrude_sketch(&mut m, &sketch, -1.0, 22.0);
    let out = diff(&mut m, b, tool, "R1f");
    let expected = 120_000.0 - (400.0 + PI * 25.0) * 20.0;
    assert_sound_with_volume(&mut m, out, expected, "R1f");
}

/// R1j: the round r8 hole first, then the box slot through it -- R1g's
/// part in the other order.
#[test]
fn r1j_box_pocket_through_a_round_hole_stays_sound_and_exact() {
    let mut m = BRepModel::new();
    let b = block(&mut m, 2800.0);
    let cyl = create_cylinder(&mut m, 8.0, 22.0, [2820.0, 0.0, -1.0]);
    let holed = diff(&mut m, b, cyl, "R1j hole");
    let slot = create_box(&mut m, 40.0, 10.0, 22.0, [2800.0, 0.0, -1.0]);
    let out = diff(&mut m, holed, slot, "R1j");
    assert_sound_with_volume(&mut m, out, r1g_hand_volume(), "R1j");
}

/// R1l: a cylinder r8 notch centred on the block's outer x = +50 edge.
#[test]
fn r1l_cylinder_notch_across_the_outer_edge_stays_sound_and_exact() {
    let mut m = BRepModel::new();
    let b = block(&mut m, 3200.0);
    let cyl = create_cylinder(&mut m, 8.0, 22.0, [3250.0, 0.0, -1.0]);
    let out = diff(&mut m, b, cyl, "R1l");
    let expected = 120_000.0 - PI * 64.0 / 2.0 * 20.0;
    assert_sound_with_volume(&mut m, out, expected, "R1l");
}

/// A pin unioned into its own hole: an r5 pin (z −1..21) through an r5
/// through-hole on the same axis. The pin's rim circles at z = 0 and 20 lie
/// ON the plate's round inner loops, yet the pin's wall must still be split
/// there -- a cut coincident with a planar face's boundary passes through
/// to the curved partner.
#[test]
fn a_pin_in_its_own_hole_unites_sound_and_exact() {
    let mut m = BRepModel::new();
    let b = block(&mut m, 4000.0);
    let drill = create_cylinder(&mut m, 5.0, 22.0, [4000.0, 0.0, -1.0]);
    let holed = diff(&mut m, b, drill, "pin hole");
    assert_sound_with_volume(&mut m, holed, 120_000.0 - PI * 25.0 * 20.0, "holed block");
    let pin = create_cylinder(&mut m, 5.0, 22.0, [4000.0, 0.0, -1.0]);
    let out = boolean(&mut m, holed, pin, BooleanOp::Union).expect("pin union");
    assert_sound_with_volume(&mut m, out, 120_000.0 + PI * 25.0 * 2.0, "pin in hole");
}

/// A boss standing flush under a bored plate: plate 80 × 60 × 20 (z 0..20)
/// with an r15 through-bore, ∪ a boss r20 (z −8..0). The bore's rim lies on
/// the boss's top disc and must split it (the part facing the bore stays,
/// the ring against the plate goes): the coplanar imprint reads the plate
/// face's HOLE, not only its outer loop.
/// Hand volume: 80·60·20 − π·15²·20 + π·20²·8.
#[test]
fn a_boss_flush_under_a_bored_plate_unites_sound_and_exact() {
    let mut m = BRepModel::new();
    let plate = create_box(&mut m, 80.0, 60.0, 20.0, [0.0, 0.0, 0.0]);
    let bore = create_cylinder(&mut m, 15.0, 22.0, [0.0, 0.0, -1.0]);
    let bored = diff(&mut m, plate, bore, "bore");
    let boss = create_cylinder(&mut m, 20.0, 8.0, [0.0, 0.0, -8.0]);
    let out = boolean(&mut m, bored, boss, BooleanOp::Union).expect("boss union");
    let expected = 96_000.0 - PI * 225.0 * 20.0 + PI * 400.0 * 8.0;
    assert_sound_with_volume(&mut m, out, expected, "boss under bored plate");
}

/// Eight r1.5 bores on a ring at 0.99 of an R22 disc's radius (the rocket
/// injector plate of `engine_variant_gate::g2_kill_rim_grazing_holes`): each
/// bore crosses the disc's rim, so the plate comes out scalloped. Each drill's
/// rim circle is trimmed by a cap that already carries the earlier notches.
/// Hand volume: (π·22² − 8·lens(22, 1.5, 21.78))·6.
#[test]
fn rim_grazing_bores_scallop_a_disc_sound_and_exact() {
    let mut m = BRepModel::new();
    let (r_plate, t, ring, r_hole) = (22.0_f64, 6.0_f64, 0.99 * 22.0, 1.5_f64);
    let mut plate = create_cylinder(&mut m, r_plate, t, [0.0, 0.0, -t]);
    for i in 0..8 {
        let a = std::f64::consts::TAU * i as f64 / 8.0;
        let drill = create_cylinder(
            &mut m,
            r_hole,
            t + 12.0,
            [ring * a.cos(), ring * a.sin(), -t - 6.0],
        );
        plate = diff(&mut m, plate, drill, "rim bore");
    }
    let expected = (PI * r_plate * r_plate - 8.0 * lens_area(r_plate, r_hole, ring)) * t;
    assert_sound_with_volume(&mut m, plate, expected, "scalloped injector plate");
}

/// The R1 tangent case: an r5 cylinder at the slot's end is tangent to
/// both slot walls along their existing edges. It stays REFUSED as a
/// tangential contact -- never an UNSOUND result.
#[test]
fn r1_tangent_slot_end_stays_refused_tangentially() {
    let mut m = BRepModel::new();
    let slotted = block_with_slot(&mut m, 1000.0);
    let cyl = create_cylinder(&mut m, 5.0, 22.0, [1020.0, 0.0, -1.0]);
    match boolean(&mut m, slotted, cyl, BooleanOp::Difference) {
        Err(e) => assert!(
            e.contains("TANGENTIALLY"),
            "refused, but not as tangency: {e}"
        ),
        Ok(s) => panic!(
            "R1 tangent must stay refused, got a result: {:?}",
            outcome(&mut m, s)
        ),
    }
}

// ── Module review #4: a box clear inside another solid's planar hole ────

/// B: a 40 × 40 × 4 plate (z 0..4) with an r10 through-bore on the z axis.
/// A: a 6 × 6 × 4 box (z 0..4) standing in the bore without touching it.
/// A's caps are coplanar with B's but lie in B's HOLE, not on B.
fn box_in_a_bore(m: &mut BRepModel) -> (SolidId, SolidId) {
    let plate = create_box(m, 40.0, 40.0, 4.0, [0.0, 0.0, 0.0]);
    let bore = create_cylinder(m, 10.0, 6.0, [0.0, 0.0, -1.0]);
    let b = diff(m, plate, bore, "bored plate");
    assert_sound_with_volume(m, b, 6400.0 - PI * 100.0 * 4.0, "bored plate");
    let a = create_box(m, 6.0, 6.0, 4.0, [0.0, 0.0, 0.0]);
    (a, b)
}

#[test]
fn a_box_inside_a_bore_minus_the_plate_is_unchanged() {
    let mut m = BRepModel::new();
    let (a, b) = box_in_a_bore(&mut m);
    let out = diff(&mut m, a, b, "A − B");
    assert_sound_with_volume(&mut m, out, 144.0, "A − B");
}

#[test]
fn a_box_inside_a_bore_meets_the_plate_in_nothing() {
    let mut m = BRepModel::new();
    let (a, b) = box_in_a_bore(&mut m);
    match boolean_operation(
        &mut m,
        a,
        b,
        BooleanOp::Intersection,
        BooleanOptions::default(),
    ) {
        Err(geometry_engine::operations::OperationError::EmptyResult) => {}
        Err(e) => panic!("A ∩ B must be the typed empty result, got: {e}"),
        Ok(s) => panic!("A ∩ B must be empty, got a solid: {:?}", outcome(&mut m, s)),
    }
}

// ── Recorded outcomes (bonus if SOUND; a crash is not allowed) ──────────

/// Run an R1 slot-end variant and report what came back: a typed refusal
/// or a result with its verdict. A panic fails the test.
fn record(what: &str, x: f64, r: f64, h: f64, z0: f64) -> String {
    let mut m = BRepModel::new();
    let slotted = block_with_slot(&mut m, x);
    let cyl = create_cylinder(&mut m, r, h, [x + 20.0, 0.0, z0]);
    let line = match boolean(&mut m, slotted, cyl, BooleanOp::Difference) {
        Err(e) => format!(
            "{what}: REFUSED: {}",
            e.chars().take(160).collect::<String>()
        ),
        Ok(s) => {
            let o = outcome(&mut m, s);
            format!(
                "{what}: {} vol {:.1} faces {} open {} non-manifold {}",
                if o.sound { "SOUND" } else { "UNSOUND" },
                o.volume,
                o.faces,
                o.open_edges,
                o.non_manifold_edges
            )
        }
    };
    eprintln!("RECORD {line}");
    line
}

/// R1b: r5.01 (just over the slot's half-width). It was UNSOUND (114,141,
/// volume UP); slice 1 makes it SOUND, pinned here with the hand volume:
/// the disc overlaps the slot in half its |y| ≤ 5 band, D(5.01, 5)/2, so
///   120000 − 8000 − (π·5.01² − D(5.01, 5)/2)·20.
#[test]
fn r1b_r5_01_slot_end_is_sound_and_exact() {
    record("R1b r5.01", 1200.0, 5.01, 22.0, -1.0);
    let mut m = BRepModel::new();
    let slotted = block_with_slot(&mut m, 1200.0);
    let cyl = create_cylinder(&mut m, 5.01, 22.0, [1220.0, 0.0, -1.0]);
    let out = diff(&mut m, slotted, cyl, "R1b");
    let expected = 112_000.0 - (PI * 5.01 * 5.01 - d_area(5.01, 5.0) / 2.0) * 20.0;
    assert_sound_with_volume(&mut m, out, expected, "R1b");
}

/// R1c: r4.99 (just under the slot's half-width). It was UNSOUND
/// (113,884.5); slice 1 makes it SOUND. The disc lies inside the slot's
/// band, so it removes only its half beyond the slot's end:
///   120000 − 8000 − (π·4.99²/2)·20.
#[test]
fn r1c_r4_99_slot_end_is_sound_and_exact() {
    record("R1c r4.99", 1400.0, 4.99, 22.0, -1.0);
    let mut m = BRepModel::new();
    let slotted = block_with_slot(&mut m, 1400.0);
    let cyl = create_cylinder(&mut m, 4.99, 22.0, [1420.0, 0.0, -1.0]);
    let out = diff(&mut m, slotted, cyl, "R1c");
    let expected = 112_000.0 - PI * 4.99 * 4.99 / 2.0 * 20.0;
    assert_sound_with_volume(&mut m, out, expected, "R1c");
}

/// R1k: r8 at the slot's end, blind from the top (z 10..21).
#[test]
fn r1k_blind_r8_slot_end_is_recorded() {
    record("R1k r8 blind", 3000.0, 8.0, 11.0, 10.0);
}

// ── Touching operands under Difference (module review finding #3) ────────
//
// A box B that only RESTS on A (anti-domain contact: B's material is on the
// far side of the shared plane) removes nothing, so A - B is A. The coincident
// patch of A's face must be KEPT: the material behind it survives. Until
// 2026-12-07 Difference dropped every OnBoundary fragment, so A came back with
// a square hole in its top.

/// A: 10 x 10 x 10, z 0..10. The tool sits on it as given.
fn touching_difference(tool_w: f64, tool_d: f64, tool_h: f64, base: [f64; 3]) -> Outcome {
    let mut m = BRepModel::new();
    let a = create_box(&mut m, 10.0, 10.0, 10.0, [0.0, 0.0, 0.0]);
    let b = create_box(&mut m, tool_w, tool_d, tool_h, base);
    let out = diff(&mut m, a, b, "A - B");
    outcome(&mut m, out)
}

/// Mutation: restore "Difference drops every OnBoundary fragment" -> A's top
/// loses the 6 x 6 patch -> open edges / volume -> RED.
#[test]
fn a_box_resting_on_top_removes_nothing() {
    let o = touching_difference(6.0, 6.0, 5.0, [0.0, 0.0, 10.0]);
    eprintln!("box resting on top: {o:?}");
    assert!(o.sound, "A - (box resting on A) must be SOUND: {o:?}");
    assert_eq!(o.open_edges, 0, "{o:?}");
    assert_eq!(o.non_manifold_edges, 0, "{o:?}");
    assert!(
        (o.volume - 1000.0).abs() <= 1e-6 * 1000.0,
        "A is unchanged: {o:?}"
    );
    assert_eq!(
        o.faces, 6,
        "A is unchanged, so its six faces carry no footprint seam: {o:?}"
    );
}

#[test]
fn a_box_touching_a_side_face_removes_nothing() {
    // B spans x 5..11: its -x face lies on A's +x face.
    let o = touching_difference(6.0, 6.0, 6.0, [8.0, 0.0, 2.0]);
    eprintln!("box touching a side: {o:?}");
    assert!(o.sound, "A - (box touching A's side) must be SOUND: {o:?}");
    assert_eq!(o.open_edges, 0, "{o:?}");
    assert_eq!(o.non_manifold_edges, 0, "{o:?}");
    assert!(
        (o.volume - 1000.0).abs() <= 1e-6 * 1000.0,
        "A is unchanged: {o:?}"
    );
    assert_eq!(
        o.faces, 6,
        "A is unchanged, so its six faces carry no footprint seam: {o:?}"
    );
}

/// Guard: the same tool sunk 2 into A overlaps (same-domain region), so the
/// pocket 6 x 6 x 2 IS removed. The fix must not keep material it should cut.
#[test]
fn a_box_sunk_into_the_top_still_cuts_its_pocket() {
    let o = touching_difference(6.0, 6.0, 5.0, [0.0, 0.0, 8.0]);
    eprintln!("box sunk 2 into the top: {o:?}");
    assert!(o.sound, "{o:?}");
    assert_eq!(o.open_edges, 0, "{o:?}");
    assert!(
        (o.volume - (1000.0 - 6.0 * 6.0 * 2.0)).abs() <= 1e-6 * 1000.0,
        "the 6 x 6 x 2 pocket is cut: {o:?}"
    );
}

// ── An oblique plane cuts a cylinder in a full ellipse (review finding #1) ──
//
// A plane that is neither perpendicular nor parallel to a cylinder's axis
// meets its lateral in an ELLIPSE, whose parameter runs over [0, 2pi]. The cut
// edge was minted over [0, 1] -- 57 degrees of the 360 -- so the lateral was
// split by a sliver, not the section.

/// Cylinder r = 5, z 0..20, minus a 30-cube whose bottom face is the plane
/// through (0, 0, 10) tilted 30 degrees about x. The plane passes through the
/// axis at mid-height, so it leaves exactly the lower half of the cylinder by
/// symmetry: pi * 25 * 10 = 785.398.
#[test]
fn a_cylinder_cut_by_an_oblique_plane_keeps_exactly_half() {
    let mut m = BRepModel::new();
    let cyl = create_cylinder(&mut m, 5.0, 20.0, [0.0, 0.0, 0.0]);
    let cutter = create_box(&mut m, 30.0, 30.0, 30.0, [0.0, 0.0, 10.0]);
    let tilt = Matrix4::rotation_axis(Point3::new(0.0, 0.0, 10.0), Vector3::X, PI / 6.0)
        .expect("tilt about x through the axis point");
    transform_solid(&mut m, cutter, tilt, TransformOptions::default()).expect("tilt the cutter");
    let out = diff(&mut m, cyl, cutter, "cylinder - tilted box");

    // The SHAPE, exactly: sound, three faces (bottom disc, wall, tilted cap),
    // and the tilted cap bounded by the WHOLE ellipse -- its edges are exact
    // ellipse arcs whose parameter spans sum to 2pi, every sample on both the
    // cylinder and the tilted plane. A closed sound solid bounded so is the
    // lower half.
    let o = outcome(&mut m, out);
    eprintln!("cylinder - tilted box: {o:?}");
    assert!(o.sound, "must be SOUND: {o:?}");
    assert_eq!(o.open_edges, 0, "{o:?}");
    assert_eq!(
        o.faces, 3,
        "bottom disc, wall and the tilted elliptical cap: {o:?}"
    );
    let (sin30, cos30) = ((PI / 6.0).sin(), (PI / 6.0).cos());
    let shell = m.solids.get(out).expect("solid").outer_shell;
    let mut span = 0.0;
    for &f in &m.shells.get(shell).expect("shell").faces {
        let face = m.faces.get(f).expect("face");
        for &e in &m.loops.get(face.outer_loop).expect("loop").edges {
            let edge = m.edges.get(e).expect("edge");
            let curve = m.curves.get(edge.curve_id).expect("curve");
            if curve.type_name() != "Ellipse" {
                continue;
            }
            span += (edge.param_range.end - edge.param_range.start).abs();
            for k in 0..=8 {
                let t = edge.param_range.start
                    + (edge.param_range.end - edge.param_range.start) * k as f64 / 8.0;
                let p = curve.point_at(t).expect("ellipse point");
                let off_wall = ((p.x * p.x + p.y * p.y).sqrt() - 5.0).abs();
                // The tilted plane through (0, 0, 10), normal (0, -sin30, cos30)
                // up to sign.
                let off_plane = (-p.y * sin30 + (p.z - 10.0) * cos30).abs();
                assert!(
                    off_wall < 1e-9 && off_plane < 1e-9,
                    "ellipse sample off the section: wall {off_wall:e}, plane {off_plane:e}"
                );
            }
        }
    }
    // Each ellipse edge is listed by the two faces that share it.
    assert!(
        (span - 2.0 * 2.0 * PI).abs() < 1e-9,
        "the cut must be the whole ellipse on both faces it bounds: total span {span}"
    );
    // The volume as a sanity check only. The exact value is 785.398; the
    // measurement reads 0.015% low on an ellipse-trimmed cylinder wall (its
    // trimmed-area integral masks (u, v) cells, and this trim is not an
    // iso-line), a separate defect in the mass-properties path.
    assert!(
        (o.volume - PI * 25.0 * 10.0).abs() <= 1e-3 * PI * 25.0 * 10.0,
        "volume {} far from the exact 785.398",
        o.volume
    );
}

// ── A wall fragment's height range reaches past its vertices (finding #6) ──
//
// After a boolean, each cylinder wall fragment records the axial range it
// spans (`height_limits`), and later booleans prune face pairs on it. The
// range was measured from the fragment's VERTICES only. An ellipse-bounded
// fragment dips below every vertex, so its range came out too SHORT and a
// later cut in the blind band was pruned away.

/// S = cylinder r 5, z 0..20, INTERSECT the 30-degree tilted cube: the part
/// above the plane z = 10 + y tan 30. Its wall bottoms out at z = 7.113
/// (y = -5); its ellipse vertices sit near z = 8.56, 10 and 12.89.
fn upper_tilted_part(m: &mut BRepModel) -> SolidId {
    let cyl = create_cylinder(m, 5.0, 20.0, [0.0, 0.0, 0.0]);
    let cutter = create_box(m, 30.0, 30.0, 30.0, [0.0, 0.0, 10.0]);
    let tilt = Matrix4::rotation_axis(Point3::new(0.0, 0.0, 10.0), Vector3::X, PI / 6.0)
        .expect("tilt about x through the axis point");
    transform_solid(m, cutter, tilt, TransformOptions::default()).expect("tilt the cutter");
    boolean(m, cyl, cutter, BooleanOp::Intersection).expect("cylinder ∩ tilted box")
}

/// Every wall fragment's recorded range covers the wall's true axial extent:
/// the lowest point of the S wall is z = 10 - 5 tan 30 = 7.1132.
///
/// Mutation: measure from vertices only -> the bottom reads ~8.56 -> RED.
#[test]
fn a_wall_fragment_height_range_reaches_its_lowest_ellipse_point() {
    use geometry_engine::primitives::surface::Cylinder;
    let mut m = BRepModel::new();
    let s = upper_tilted_part(&mut m);
    let lowest = 10.0 - 5.0 * (PI / 6.0).tan();
    let shell = m.solids.get(s).expect("solid").outer_shell;
    let mut walls = 0;
    for &f in &m.shells.get(shell).expect("shell").faces {
        let face = m.faces.get(f).expect("face");
        let Some(cyl) = m
            .surfaces
            .get(face.surface_id)
            .and_then(|sf| sf.as_any().downcast_ref::<Cylinder>())
        else {
            continue;
        };
        walls += 1;
        let [a, b] = cyl
            .height_limits
            .expect("a trimmed wall has a height range");
        let bottom = cyl.origin.z + a.min(b) * cyl.axis.z.signum();
        let top = cyl.origin.z + a.max(b) * cyl.axis.z.signum();
        let (lo, hi) = (bottom.min(top), bottom.max(top));
        eprintln!("wall height range: z {lo:.6} .. {hi:.6} (true bottom {lowest:.6})");
        assert!(
            lo <= lowest + 1e-9,
            "the wall's recorded range starts at z {lo:.6}, above its lowest point {lowest:.6}"
        );
    }
    assert!(walls > 0, "S has a cylinder wall");
}

/// The pipeline consequence: a small box in the blind band (x -1..1,
/// y -5.5..-4.5, z 7.5..8.2) overlaps S's wall. S ∩ box2, by hand:
/// 0.7 * (integral over x in [-1, 1] of sqrt(25 - x^2) - 4.5)
/// = 0.7 * (sqrt 24 + 25 asin 0.2 - 9) = 0.653056.
#[test]
fn a_box_in_the_wall_blind_band_is_intersected() {
    let mut m = BRepModel::new();
    let s = upper_tilted_part(&mut m);
    let probe = create_box(&mut m, 2.0, 1.0, 0.7, [0.0, -5.0, 7.5]);
    let out = boolean(&mut m, s, probe, BooleanOp::Intersection)
        .expect("the box in the blind band overlaps S");
    let expected = 0.7 * (24f64.sqrt() + 25.0 * 0.2f64.asin() - 9.0);
    assert_sound_with_volume(&mut m, out, expected, "S ∩ blind-band box");
}

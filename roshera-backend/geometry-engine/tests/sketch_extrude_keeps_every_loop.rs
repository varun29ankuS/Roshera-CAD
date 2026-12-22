// Reason: integration-test crate -- panicking (unwrap/expect/assert/index) is
// the test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! An extrude must keep every hole its sketch draws, or refuse.
//!
//! Found by the 12-22 spatial experiment on two CADGenBench runs of
//! 2026-12-04 (`roshera-rl/runs/cadgen/pilot-neon-2`):
//!
//! * part 105, step #39 -- a `cad_program` sketched a pump-housing outline
//!   (two flats at y = ±42 and two R50 lobes) with six bore circles inside
//!   it and extruded it 45 mm. The reply: `betti [1,2,0]`, `sound: true`,
//!   volume +4.2 %. Four of the six holes were gone.
//! * part 110, step #67 -- `psketch_extrude` of a plate outline (lines,
//!   R15 fillets, R17.5 and R20 lobes) with three Ø15.5 bores, each
//!   concentric with a lobe. The reply: `regions: 2`, `betti [1,2,0]`,
//!   `sound: true`. One bore was gone.
//!
//! The entities below are the ones those calls sent, verbatim.
//!
//! Where the holes went: the sketch topology decided whether a circle lies
//! inside the outline by casting a ray against the outline's CHORDS. An arc
//! that bulges past its chord was treated as its chord, so a circle sitting
//! in the bulge read as "outside", became a region of its own, was extruded
//! as a solid disc and was union-folded into the plate -- filling its own
//! hole. The result is a valid solid, so the soundness certificate passed.

use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::extrude::{
    extrude_profile_regions, extrude_profile_regions_checked, ProfileLoop, ProfileRegion,
};
use geometry_engine::operations::revolve::revolve_profile_regions_checked;
use geometry_engine::operations::OperationError;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::sketch2d::sketch_topology::{
    AnalyticLoop, ProfileEdge, ProfileExtractor, SketchTopology,
};
use geometry_engine::sketch2d::{Point2d, Sketch, SketchAnchor, Tolerance2d};
use std::f64::consts::{PI, TAU};

// ─── the sketches, as the agent sent them ───────────────────────────

fn fixed_point(s: &Sketch, x: f64, y: f64) -> geometry_engine::sketch2d::Point2dId {
    let id = s.add_point(Point2d::new(x, y));
    if let Some(mut entry) = s.points().get_mut(&id) {
        entry.value_mut().fix();
    }
    id
}

/// Part 105, step #39 (`extrude_outer_body_and_holes`), ops 1-14.
fn part_105_housing() -> Sketch {
    let s = Sketch::new("105-39".to_string(), SketchAnchor::xy());
    let p1 = fixed_point(&s, 27.1293199325, 42.0);
    let p2 = fixed_point(&s, -27.1293199325, 42.0);
    let p3 = fixed_point(&s, -27.1293199325, -42.0);
    let p4 = fixed_point(&s, 27.1293199325, -42.0);
    s.add_line(p1, p2).expect("top flat");
    s.add_line(p3, p4).expect("bottom flat");
    s.add_arc_center_angles(
        Point2d::new(0.0, 0.0),
        50.0,
        -0.997283222749451,
        0.997283222749451,
    )
    .expect("right lobe");
    s.add_arc_center_angles(
        Point2d::new(0.0, 0.0),
        50.0,
        2.14430943084034,
        4.13887587633924,
    )
    .expect("left lobe");
    for (cx, cy, r) in [
        (25.74, 30.94, 6.0),
        (-25.74, 30.94, 6.0),
        (-25.74, -30.94, 6.0),
        (25.74, -30.94, 6.0),
        (44.5, 0.0, 3.0),
        (-44.5, 0.0, 3.0),
    ] {
        s.add_circle(Point2d::new(cx, cy), r).expect("bore");
    }
    s
}

/// Part 110, step #66 (`Populate main plate with 3 through-holes`), all 21
/// ops, on csketch `b874dae7-...` (begun empty at #65, extruded at #67; no
/// constrain or solve touched it in between).
fn part_110_plate() -> Sketch {
    let s = Sketch::new("110-66".to_string(), SketchAnchor::xy());
    let arc = |cx: f64, cy: f64, r: f64, a0: f64, a1: f64| {
        s.add_arc_center_angles(Point2d::new(cx, cy), r, a0, a1)
            .expect("arc");
    };
    arc(20.76655966, -25.0, 15.0, 1.57079633, 2.26395622);
    let a = s.add_point(Point2d::new(20.76655966, -10.0));
    let b = s.add_point(Point2d::new(214.23344034, -10.0));
    s.add_line(a, b).expect("line");
    arc(214.23344034, -25.0, 15.0, 0.87763643, 1.57079633);
    arc(235.0, 0.0, 17.5, -2.26395622, 1.98335254);
    arc(221.96904774, 29.77321419, 15.0, -2.21429744, -1.15824012);
    let c = s.add_point(Point2d::new(212.96904774, 17.77321419));
    let d = s.add_point(Point2d::new(132.98532123, 77.76100907));
    s.add_line(c, d).expect("line");
    arc(141.98532123, 89.76100907, 15.0, -2.96338915, -2.21429744);
    arc(110.0, 84.0, 17.5, 0.17820351, 2.86699097);
    arc(78.71766789, 92.81281623, 15.0, -0.87266463, -0.27460168);
    let e = s.add_point(Point2d::new(88.35948204, 81.32214958));
    let f = s.add_point(Point2d::new(17.52740828, 21.88698132));
    s.add_line(e, f).expect("line");
    arc(4.67165609, 37.20787018, 20.0, -1.69569832, -0.87266463);
    arc(0.0, 0.0, 17.5, 1.44589433, 5.40554888);
    for (cx, cy) in [(0.0, 0.0), (110.0, 84.0), (235.0, 0.0)] {
        s.add_circle(Point2d::new(cx, cy), 7.75).expect("bore");
    }
    s
}

// ─── the path the csketch extrude route takes ───────────────────────

fn analyze(s: &Sketch) -> SketchTopology {
    SketchTopology::analyze(s, &Tolerance2d::default()).expect("topology")
}

/// Regions exactly as `api-server`'s `materialise_profile_regions` builds
/// them: every loop of these sketches lifts to typed analytic edges.
fn regions_of(s: &Sketch, topo: &SketchTopology) -> Vec<ProfileRegion> {
    let lift = |lp| match ProfileExtractor::analytic_loop_edges(s, topo, lp).expect("lift") {
        AnalyticLoop::Edges(edges) => ProfileLoop::Edges(edges),
        AnalyticLoop::Unsupported { entity, .. } => panic!("{entity} did not lift"),
    };
    ProfileExtractor::extract_for_extrusion(topo)
        .expect("profiles")
        .iter()
        .map(|p| ProfileRegion {
            outer: lift(&p.outer_boundary),
            holes: p.holes.iter().map(lift).collect(),
        })
        .collect()
}

/// Extrude on the XY plane like the logged calls: `distance` along +Z.
fn extrude(regions: &[ProfileRegion], z0: f64, distance: f64) -> (BRepModel, u32) {
    let mut model = BRepModel::new();
    let solid = extrude_profile_regions(
        &mut model,
        Point3::new(0.0, 0.0, z0),
        Vector3::new(1.0, 0.0, 0.0),
        Vector3::new(0.0, 1.0, 0.0),
        regions,
        distance,
        None,
        Tolerance::default(),
    )
    .expect("extrude");
    (model, solid)
}

fn brep_betti(model: &mut BRepModel, solid: u32) -> (usize, usize, usize) {
    let cert = model.certify_solid(solid);
    let b = cert
        .topology
        .brep
        .unwrap_or_else(|| panic!("B-Rep Betti numbers not counted: {:?}", cert.topology));
    (b.b0, b.b1, b.b2)
}

// ─── the topology keeps every circle as a hole ──────────────────────

#[test]
fn part_105_six_bores_are_six_holes_of_one_region() {
    let topo = analyze(&part_105_housing());
    assert_eq!(topo.loops().len(), 7, "outline + six circles");
    let regions = topo.regions();
    assert_eq!(
        regions.len(),
        1,
        "one outline, so one region; a circle read as outside the outline \
         becomes a region of its own (regions: {regions:?})"
    );
    assert_eq!(regions[0].inner_loops.len(), 6, "every bore is a hole");
}

#[test]
fn part_110_three_bores_are_three_holes_of_one_region() {
    let topo = analyze(&part_110_plate());
    assert_eq!(topo.loops().len(), 4, "outline + three circles");
    let regions = topo.regions();
    assert_eq!(
        regions.len(),
        1,
        "the live call answered `regions: 2` (regions: {regions:?})"
    );
    assert_eq!(regions[0].inner_loops.len(), 3, "every bore is a hole");
}

// ─── the solid has every hole ───────────────────────────────────────

/// Area of the housing outline: the R50 disc less the two segments cut off
/// by the flats at |y| = 42.
fn housing_outline_area() -> f64 {
    let (r, d): (f64, f64) = (50.0, 42.0);
    let segment = r * r * (d / r).acos() - d * (r * r - d * d).sqrt();
    PI * r * r - 2.0 * segment
}

#[test]
fn part_105_extrudes_with_six_through_holes_and_the_exact_volume() {
    let s = part_105_housing();
    let topo = analyze(&s);
    let (mut model, solid) = extrude(&regions_of(&s, &topo), -22.5, 45.0);
    assert_eq!(
        brep_betti(&mut model, solid),
        (1, 6, 0),
        "one body with six through-holes (the live call answered betti [1,2,0])"
    );
    let area = housing_outline_area() - 4.0 * PI * 36.0 - 2.0 * PI * 9.0;
    let expected = area * 45.0;
    let volume = model.calculate_solid_volume(solid).expect("volume");
    assert!(
        ((volume - expected) / expected).abs() < 1e-6,
        "volume {volume} != outline less six bores x 45 = {expected}"
    );
}

/// Part 110's plate is not extruded here: at HEAD its materialisation
/// refuses before any solid is built, typed -- two of its fillet-to-lobe
/// joins are arc-to-arc and miss by 3.5e-7 and 4.9e-7 mm, which the exact
/// weld (`weld_loop_joins`) cannot close (a separate finding, reported).
/// Its region detection is pinned above.

// ─── the kernel checks its result against the regions it was given ──

/// The region set the 105 call actually built: the outline with the two
/// bores at x = -25.74 as holes, and the other four bores as regions of
/// their own lying inside the outline. Extruded and union-folded, each disc
/// fills its own hole and the result is a valid solid (the live reply:
/// betti [1,2,0], sound). The kernel must see that the solid is not what
/// these regions describe (five bodies asked for, one came back; the volume
/// is the four discs short) and refuse, typed, leaving nothing behind.
#[test]
fn a_region_absorbed_by_another_is_refused_not_certified() {
    let s = part_105_housing();
    let topo = analyze(&s);
    // Every loop the sketch has, however the topology grouped them.
    let mut outline = None;
    let mut bores = Vec::new();
    for region in regions_of(&s, &topo) {
        for lp in std::iter::once(region.outer).chain(region.holes) {
            match &lp {
                ProfileLoop::Edges(edges) if edges.len() > 1 => outline = Some(lp),
                ProfileLoop::Edges(edges) => match edges[0] {
                    ProfileEdge::Circle { center, .. } => bores.push((center, lp)),
                    _ => panic!("a single-edge loop here is a bore circle"),
                },
                ProfileLoop::Polygon(_) => panic!("every loop lifts analytically"),
            }
        }
    }
    assert_eq!(bores.len(), 6);
    let mut holes = Vec::new();
    let mut regions = Vec::new();
    for (center, lp) in bores {
        if center[0] < -25.0 && center[0] > -26.0 {
            holes.push(lp);
        } else {
            regions.push(ProfileRegion {
                outer: lp,
                holes: Vec::new(),
            });
        }
    }
    assert_eq!(holes.len(), 2);
    regions.insert(
        0,
        ProfileRegion {
            outer: outline.expect("the outline loop"),
            holes,
        },
    );
    let mut model = BRepModel::new();
    let result = extrude_profile_regions(
        &mut model,
        Point3::new(0.0, 0.0, -22.5),
        Vector3::new(1.0, 0.0, 0.0),
        Vector3::new(0.0, 1.0, 0.0),
        &regions,
        45.0,
        None,
        Tolerance::default(),
    );
    match result {
        Err(OperationError::ProfileMismatch(check)) => {
            assert_eq!(check.predicted.betti, Some([5, 2, 0]), "{check:?}");
            assert_eq!(check.actual_betti, Some([1, 2, 0]), "{check:?}");
            assert!(
                check.mismatches.iter().any(|m| m.contains("absorbed")),
                "the refusal names the absorbed region: {check:?}"
            );
            assert!(
                check.mismatches.iter().any(|m| m.contains("volume")),
                "and the volume the four discs filled: {check:?}"
            );
        }
        other => panic!("expected a ProfileMismatch refusal, got {other:?}"),
    }
    assert_eq!(
        model.solids.len(),
        0,
        "a refused extrude leaves no solid behind"
    );
}

/// A faithful extrude carries its check: the 105 housing, whole, predicts
/// one body with six holes and its exact volume, and the solid matches.
#[test]
fn a_faithful_extrude_carries_a_passing_profile_check() {
    let s = part_105_housing();
    let topo = analyze(&s);
    let mut model = BRepModel::new();
    let (_solid, check) = extrude_profile_regions_checked(
        &mut model,
        Point3::new(0.0, 0.0, -22.5),
        Vector3::new(1.0, 0.0, 0.0),
        Vector3::new(0.0, 1.0, 0.0),
        &regions_of(&s, &topo),
        45.0,
        None,
        Tolerance::default(),
    )
    .expect("extrude");
    assert!(check.passed(), "{check:?}");
    assert_eq!(check.predicted.betti, Some([1, 6, 0]));
    assert_eq!(check.actual_betti, Some([1, 6, 0]));
    let expected = (housing_outline_area() - 4.0 * PI * 36.0 - 2.0 * PI * 9.0) * 45.0;
    let predicted = check.predicted.volume.expect("an exact predicted volume");
    assert!(
        ((predicted - expected) / expected).abs() < 1e-9,
        "predicted {predicted} vs the closed form {expected}"
    );
}

// ─── the same check on revolve ──────────────────────────────────────

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> ProfileLoop {
    let p = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
    ProfileLoop::Edges(
        (0..4)
            .map(|k| ProfileEdge::Line {
                start: p[k],
                end: p[(k + 1) % 4],
            })
            .collect(),
    )
}

/// Revolve on the XY plane about the plane's y axis (x is the radius).
fn revolve(
    regions: &[ProfileRegion],
    angle: f64,
) -> Result<
    (
        BRepModel,
        geometry_engine::operations::profile_check::ProfileCheck,
    ),
    OperationError,
> {
    let mut model = BRepModel::new();
    let (_solid, check) = revolve_profile_regions_checked(
        &mut model,
        Point3::new(0.0, 0.0, 0.0),
        Vector3::new(1.0, 0.0, 0.0),
        Vector3::new(0.0, 1.0, 0.0),
        regions,
        [0.0, 0.0],
        [0.0, 1.0],
        angle,
        48,
        Tolerance::default(),
    )?;
    Ok((model, check))
}

/// A full revolve of a ring section with a square hole clear of the axis:
/// a ring (one tunnel) with a ring-shaped void (one void, one more tunnel),
/// and Pappus' volume 2π · Σ A·x̄ = 2π · (100 − 16) · 15.
#[test]
fn a_full_revolve_with_a_hole_is_a_ring_with_a_ring_void() {
    let regions = [ProfileRegion {
        outer: rect(10.0, 0.0, 20.0, 10.0),
        holes: vec![rect(13.0, 3.0, 17.0, 7.0)],
    }];
    let (_model, check) = revolve(&regions, TAU).expect("revolve");
    assert!(check.passed(), "{check:?}");
    assert_eq!(check.predicted.betti, Some([1, 2, 1]));
    let expected = TAU * (100.0 - 16.0) * 15.0;
    let predicted = check.predicted.volume.expect("volume");
    assert!(
        ((predicted - expected) / expected).abs() < 1e-12,
        "{predicted} vs {expected}"
    );
}

/// A region with an edge on the axis closes over it: no tunnel.
#[test]
fn a_full_revolve_of_a_region_on_the_axis_has_no_tunnel() {
    let regions = [ProfileRegion {
        outer: rect(0.0, 0.0, 10.0, 10.0),
        holes: Vec::new(),
    }];
    let (_model, check) = revolve(&regions, TAU).expect("revolve");
    assert!(check.passed(), "{check:?}");
    assert_eq!(check.predicted.betti, Some([1, 0, 0]));
    let expected = std::f64::consts::PI * 100.0 * 10.0;
    let predicted = check.predicted.volume.expect("volume");
    assert!(
        ((predicted - expected) / expected).abs() < 1e-12,
        "{predicted} vs {expected}"
    );
}

/// Two regions of which one lies inside the other's material revolve to
/// one body, not two: refused, typed, the model left empty.
#[test]
fn a_revolve_region_absorbed_by_another_is_refused() {
    let regions = [
        ProfileRegion {
            outer: rect(10.0, 0.0, 20.0, 10.0),
            holes: Vec::new(),
        },
        ProfileRegion {
            outer: rect(13.0, 3.0, 17.0, 7.0),
            holes: Vec::new(),
        },
    ];
    let mut model = BRepModel::new();
    let result = revolve_profile_regions_checked(
        &mut model,
        Point3::new(0.0, 0.0, 0.0),
        Vector3::new(1.0, 0.0, 0.0),
        Vector3::new(0.0, 1.0, 0.0),
        &regions,
        [0.0, 0.0],
        [0.0, 1.0],
        TAU,
        48,
        Tolerance::default(),
    );
    match result {
        Err(OperationError::ProfileMismatch(check)) => {
            assert_eq!(check.predicted.betti, Some([2, 2, 0]), "{check:?}");
            assert_eq!(check.actual_betti.map(|b| b[0]), Some(1), "{check:?}");
        }
        other => panic!("expected a ProfileMismatch refusal, got {other:?}"),
    }
    assert_eq!(
        model.solids.len(),
        0,
        "a refused revolve leaves no solid behind"
    );
}

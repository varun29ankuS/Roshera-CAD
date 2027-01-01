// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Corners where three fillets stop short and one smooth patch takes over.

use super::changing_round::{edge_between, volume};
use super::coaxial_rims::largest_named;
use super::mixed_corner::{boxed, edges_of, less, solid_of};
use geometry_engine::math::{Tolerance, Vector3};
use geometry_engine::operations::fillet::{
    fillet_edges_reported, FilletOptions, FilletReport, FilletType,
};
use geometry_engine::operations::section_round::Section;
use geometry_engine::operations::{CommonOptions, OperationResult};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::SurfaceType;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::queries::boundary_form::BoundaryForm;
use std::f64::consts::{FRAC_1_SQRT_2, PI, SQRT_2};

const SMOOTH: Section = Section::CurvatureContinuous {
    center_radius: None,
};

fn set_back(
    m: &mut BRepModel,
    s: SolidId,
    edges: Vec<EdgeId>,
    [radius, setback]: [f64; 2],
    section: Section,
) -> OperationResult<FilletReport> {
    let options = FilletOptions {
        fillet_type: FilletType::Constant(radius),
        radius,
        section,
        setback: Some(setback),
        ..Default::default()
    };
    fillet_edges_reported(m, s, edges, options)
}

/// The three edges of the block `w` at its far corner.
fn at_corner(m: &BRepModel, s: SolidId, w: [f64; 3]) -> Vec<EdgeId> {
    let v = Vector3::new(w[0], w[1], w[2]);
    let to = [
        Vector3::new(0.0, w[1], w[2]),
        Vector3::new(w[0], 0.0, w[2]),
        Vector3::new(w[0], w[1], 0.0),
    ];
    to.map(|p| edge_between(m, s, v, p)).to_vec()
}

/// What the ball's set-back corner keeps of its cube of side `s`.
///
/// It is everything within `r` of a space bounded by three quarter discs of
/// radius `a` and a piece of a ball of radius `R = √2 a`: that space, a layer `r`
/// thick over each, and a quarter turn of an eighth of a disc round each arc.
fn kept(r: f64, s: f64) -> f64 {
    let a = s - r;
    let big = SQRT_2 * a;
    let disc = 0.25 * PI * a * a;
    let shell = 0.5 * PI * big * big - 1.5 * PI * big * (big - a);
    let space = big * shell / 3.0 + a * disc;
    let over = shell * ((big + r).powi(3) - big.powi(3)) / (3.0 * big * big);
    let ring = 0.5 * PI * (a * PI * r * r / 8.0 + r.powi(3) / 3.0 * (1.0 - FRAC_1_SQRT_2));
    space + 3.0 * r * disc + over + 3.0 * ring
}

const W: [f64; 3] = [14.0, 13.0, 12.0];
const SIZES: [[f64; 2]; 4] = [[1.0, 3.0], [1.6, 5.6], [0.8, 2.0], [1.5, 2.2]];

#[test]
fn a_ball_corner_set_back_is_exact() {
    for [r, s] in SIZES {
        let mut m = BRepModel::new();
        let solid = boxed(&mut m, [0.0; 3], W);
        let edges = at_corner(&m, solid, W);
        let report = set_back(&mut m, solid, edges, [r, s], Section::Circular).unwrap();
        assert_eq!((report.faces.len(), report.deviation), (7, None));
        let c = m.certify_solid(solid);
        assert!(c.is_sound(), "{r} {s}: {c:?}");
        let block: f64 = W.iter().product();
        let wedge = (1.0 - 0.25 * PI) * r * r;
        let ends: f64 = W.iter().map(|w| wedge * (w - s)).sum();
        let want = block - ends - s.powi(3) + kept(r, s);
        let got = volume(&m, solid);
        assert!((got - want).abs() < 1e-8, "{r} {s}: {got} against {want}");
        let mut kinds: Vec<SurfaceType> = Vec::new();
        for &f in &report.faces {
            let on = m.faces.get(f).unwrap().surface_id;
            kinds.push(m.surfaces.get(on).unwrap().surface_type());
        }
        let count = |k| kinds.iter().filter(|x| **x == k).count();
        assert_eq!(count(SurfaceType::Torus), 3);
        assert_eq!(count(SurfaceType::Sphere), 1);
        // No crease where the patch meets the faces, the fillets and itself.
        let form = BoundaryForm::of_solid(&m, solid).unwrap();
        for e in edges_of(&m, solid).into_keys() {
            let e = m.edges.get(e).unwrap();
            let p = e.evaluate(0.5, &m.curves).unwrap();
            let u = [W[0] - p.x, W[1] - p.y, W[2] - p.z];
            if u.iter().all(|x| *x < s + 1e-9) {
                assert!(form.normal(p).is_some(), "a crease at {p:?}");
            }
        }
    }
}

/// The curvature-continuous one: nine faces, its error measured, and beyond the
/// setback as much gone as with a ball.
#[test]
fn a_smooth_corner_bends_as_its_fillets_do() {
    for [r, s] in SIZES {
        let mut m = BRepModel::new();
        let solid = boxed(&mut m, [0.0; 3], W);
        let edges = at_corner(&m, solid, W);
        let report = set_back(&mut m, solid, edges, [r, s], SMOOTH).unwrap();
        assert_eq!(report.faces.len(), 12);
        let off = report.deviation.expect("a fit's error");
        assert!(off > 0.0 && off < 1e-7, "{off}");
        let c = m.certify_solid(solid);
        assert!(c.is_sound(), "{r} {s}: {c:?}");
        let block: f64 = W.iter().product();
        let wedge = (1.0 - 0.25 * PI) * r * r;
        let ends: f64 = W.iter().map(|w| wedge * (w - s)).sum();
        // Less than a sharp corner with its three fillets run through it would
        // leave, and more than nothing.
        let left = volume(&m, solid) - (block - ends - s.powi(3));
        let run = s.powi(3) - 3.0 * wedge * (s - r);
        assert!(left > 0.3 * run && left < run, "{r} {s}: {left} of {run}");
        // Across a fillet's end the curvature is the same on both sides.
        let form = BoundaryForm::of_solid(&m, solid).unwrap();
        let middle = |x: f64| {
            let k = r * 0.25;
            form.curvature(Vector3::new(W[0] - x, W[1] - k, W[2] - k))
                .unwrap()
        };
        let (before, after) = (middle(s + 1e-3), middle(s - 1e-3));
        assert!((before[0] - after[0]).abs() < 1e-3, "{before:?} {after:?}");
        assert!(after[1].abs() < 1e-3, "{after:?}");
        // On the flat by the corner's edge the patch starts flat.
        let p = Vector3::new(W[0] - s + 1e-3, W[1] - 0.5 * (r + s), W[2]);
        assert!(form.curvature(p).unwrap()[0].abs() < 0.1);
    }
}

/// In a pocket the same shape is filled in, and every corner of a block may be
/// set back, up to where the setbacks meet half-way.
#[test]
fn pockets_and_whole_blocks() {
    for section in [Section::Circular, SMOOTH] {
        let [r, s] = [1.0, 2.6];
        let mut m = BRepModel::new();
        let solid = boxed(&mut m, [0.0; 3], [12.0; 3]);
        let edges = at_corner(&m, solid, [12.0; 3]);
        let ball = section == Section::Circular;
        let faces = if ball { 4 } else { 9 };
        let report = set_back(&mut m, solid, edges, [r, s], section).unwrap();
        assert_eq!(report.faces.len(), 3 + faces);
        let gone = 1728.0 - volume(&m, solid);
        // A pocket of side 8: its edges are 4 shorter than the block's.
        let mut m = BRepModel::new();
        let solid = boxed(&mut m, [0.0; 3], [12.0; 3]);
        let solid = less(&mut m, solid, [4.0; 3], [13.0; 3]);
        let v = Vector3::new(4.0, 4.0, 4.0);
        let ends = [Vector3::X, Vector3::Y, Vector3::Z].map(|d| v + d * 8.0);
        let edges = ends.map(|p| edge_between(&m, solid, v, p)).to_vec();
        let whole = volume(&m, solid);
        set_back(&mut m, solid, edges, [r, s], section).unwrap();
        let c = m.certify_solid(solid);
        assert!(c.is_sound(), "{section:?}: {c:?}");
        let added = volume(&m, solid) - whole;
        let want = gone - 12.0 * (1.0 - 0.25 * PI);
        assert!((added - want).abs() < 1e-6, "{added} against {want}");

        let mut m = BRepModel::new();
        let solid = boxed(&mut m, [0.0; 3], [12.0, 9.0, 6.0]);
        let mut edges: Vec<EdgeId> = edges_of(&m, solid).into_keys().collect();
        edges.sort_unstable();
        set_back(&mut m, solid, edges, [r, s], section).unwrap();
        let c = m.certify_solid(solid);
        assert!(c.is_sound(), "{section:?}: {c:?}");
        let corner = gone - 3.0 * (12.0 - s) * (1.0 - 0.25 * PI);
        let along = (108.0 - 24.0 * s) * (1.0 - 0.25 * PI);
        let left = volume(&m, solid);
        let want = 648.0 - 8.0 * corner - along;
        assert!((left - want).abs() < 1e-6, "{left} against {want}");
    }
}

#[test]
fn what_cannot_be_set_back_is_refused() {
    let attempt = |r: f64, s: f64, w: [f64; 3], take: usize| {
        let mut m = BRepModel::new();
        let solid = boxed(&mut m, [0.0; 3], w);
        let edges = at_corner(&m, solid, w)[..take].to_vec();
        let made = set_back(&mut m, solid, edges, [r, s], Section::Circular);
        if made.is_err() {
            assert_eq!(edges_of(&m, solid).len(), 12);
        }
        assert!(m.certify_solid(solid).is_sound());
        made.map(|_| ()).map_err(|e| e.to_string())
    };
    assert!(attempt(1.0, 0.9, W, 3).unwrap_err().contains("radius"));
    // One edge has no corner to be set back from; two have one that is not made.
    assert_eq!(attempt(1.0, 2.0, W, 1), Ok(()));
    assert!(attempt(1.0, 2.0, W, 2).unwrap_err().contains("three"));
    let why = attempt(1.0, 5.0, [12.0, 12.0, 4.0], 3).unwrap_err();
    assert_eq!(largest_named(&why), 4.0, "{why}");
    assert_eq!(attempt(1.0, 3.99, [12.0, 12.0, 4.0], 3), Ok(()));

    // Two corners of one edge share it.
    let every = |s: f64| {
        let mut m = BRepModel::new();
        let solid = boxed(&mut m, [0.0; 3], [12.0, 9.0, 6.0]);
        let mut edges: Vec<EdgeId> = edges_of(&m, solid).into_keys().collect();
        edges.sort_unstable();
        let made = set_back(&mut m, solid, edges, [1.0, s], Section::Circular);
        assert!(m.certify_solid(solid).is_sound());
        made.map(|_| ()).map_err(|e| e.to_string())
    };
    let why = every(3.2).unwrap_err();
    assert_eq!(largest_named(&why), 3.0, "{why}");
    assert_eq!(every(2.99), Ok(()));

    // The smooth corner is a fit: closer than it comes is not to be had.
    let mut m = BRepModel::new();
    let solid = boxed(&mut m, [0.0; 3], W);
    let options = FilletOptions {
        fillet_type: FilletType::Constant(1.0),
        radius: 1.0,
        section: SMOOTH,
        setback: Some(3.0),
        common: CommonOptions {
            tolerance: Tolerance::from_distance(1e-9),
            ..Default::default()
        },
        ..Default::default()
    };
    let edges = at_corner(&m, solid, W);
    let why = fillet_edges_reported(&mut m, solid, edges, options).unwrap_err();
    assert!(why.to_string().contains("no closer"), "{why}");

    // A corner that is not square.
    let mut m = BRepModel::new();
    for p in [[0.0; 3], [9.0, 1.0, 0.0], [0.0, 9.0, 1.0], [1.0, 0.0, 9.0]] {
        m.vertices.add(p[0], p[1], p[2]);
    }
    let solid = solid_of(
        &mut m,
        &[vec![0, 2, 1], vec![0, 3, 2], vec![0, 1, 3], vec![1, 2, 3]],
    );
    let o = Vector3::ZERO;
    let ends = [[9.0, 1.0, 0.0], [0.0, 9.0, 1.0], [1.0, 0.0, 9.0]];
    let edges = ends.map(|p| edge_between(&m, solid, o, Vector3::new(p[0], p[1], p[2])));
    let why = set_back(&mut m, solid, edges.to_vec(), [0.4, 1.0], Section::Circular);
    assert!(why.unwrap_err().to_string().contains("square corner"));

    // A pocket from below, its tip within the patch and clear of the ball.
    for (tip, fits) in [(0.9, false), (1.3, true)] {
        let mut m = BRepModel::new();
        let solid = boxed(&mut m, [0.0; 3], W);
        let hi = W.map(|w| w - tip);
        let solid = less(&mut m, solid, [6.0, 6.0, -1.0], hi);
        let edges = at_corner(&m, solid, W);
        let made = set_back(&mut m, solid, edges, [1.0, 5.0], Section::Circular);
        assert_eq!(made.is_ok(), fits, "{tip}: {made:?}");
        assert!(m.certify_solid(solid).is_sound());
    }
}

// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Owed station lengths join the ordinate ladder (drawings round D-A,
//! F3-quick; DIMENSIONING_AUDIT "Quick win").
//!
//! The station graph owes one length from the part's end to every group of
//! planes nothing else locates. All of them share that end, so a part with
//! many steps along one axis got a stack of baseline dimensions one lane per
//! step (CADGenBench 103's FRONT: about 24 lanes, and the sheet went to A0).
//! The ordinate band took only bore locations (`kind == "position"`); a
//! ladder of owed lengths from one datum is the same ladder.

use geometry_engine::drawing::dimensioning::standard_drawing_auto;
use geometry_engine::drawing::layout::{compute_layout, PlacedDimension, SheetLayout};
use geometry_engine::drawing::types::Drawing;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::extrude::{
    create_face_from_profile_with_plane, extrude_face, ExtrudeOptions,
};
use geometry_engine::primitives::curve::{Line, ParameterRange};
use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use std::collections::{BTreeMap, BTreeSet};

fn line(m: &mut BRepModel, a: (f64, f64), b: (f64, f64)) -> u32 {
    let va = m.vertices.add_or_find(a.0, a.1, 0.0, 1e-9);
    let vb = m.vertices.add_or_find(b.0, b.1, 0.0, 1e-9);
    let cid = m.curves.add(Box::new(Line::new(
        Point3::new(a.0, a.1, 0.0),
        Point3::new(b.0, b.1, 0.0),
    )));
    m.edges.add(Edge::new(
        0,
        va,
        vb,
        cid,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
    ))
}

/// A staircase 20 thick: `steps` treads 10 long along X, each 3 higher than
/// the last, the first 5 high. Its planes square to X stand at x = 0, 10,
/// .., 10 * steps: the two ends are the overall length, every riser between
/// is a station nothing in the table locates, so each is owed one length
/// from x = 0.
fn staircase(steps: usize) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let len = 10.0 * steps as f64;
    let h = |i: usize| 5.0 + 3.0 * i as f64;
    let mut pts = vec![(0.0, 0.0), (len, 0.0)];
    for i in (0..steps).rev() {
        let x1 = 10.0 * (i + 1) as f64;
        let x0 = 10.0 * i as f64;
        pts.push((x1, h(i)));
        pts.push((x0, h(i)));
    }
    // (len, 0) -> (len, h_last) is the first riser; (0, h0) closes to (0, 0).
    let edges: Vec<u32> = (0..pts.len())
        .map(|i| line(&mut m, pts[i], pts[(i + 1) % pts.len()]))
        .collect();
    let face = create_face_from_profile_with_plane(&mut m, edges, Point3::ZERO, Vector3::Z)
        .expect("profile face");
    let part = extrude_face(
        &mut m,
        face,
        ExtrudeOptions {
            direction: Vector3::Z,
            distance: 20.0,
            ..ExtrudeOptions::default()
        },
    )
    .expect("extrude");
    assert!(m.certify_solid(part).is_sound(), "fixture: a sound part");
    (m, part)
}

/// The dimensions the station graph owed the table: measured from the
/// part's end ("station" datum).
fn owed(d: &Drawing) -> Vec<(usize, String, [f64; 3])> {
    d.views
        .iter()
        .enumerate()
        .flat_map(|(vi, v)| {
            v.dimensions
                .iter()
                .filter(|x| x.datum.as_ref().is_some_and(|dt| dt.kind == "station"))
                .map(move |x| (vi, x.id.clone(), x.dir3.unwrap_or([0.0; 3])))
        })
        .collect()
}

/// The view dimension a placed callout belongs to (a band's `0` is
/// `<id>-origin`, a leader's second line `<id>-note`).
fn base(id: &str) -> &str {
    id.strip_suffix("-origin")
        .or_else(|| id.strip_suffix("-note"))
        .unwrap_or(id)
}

/// A stacked dimension: neither an ordinate value, an angle's arc nor a
/// leader (a leader's second extension segment is a point).
fn stacked(pd: &PlacedDimension) -> bool {
    !pd.ordinate
        && pd.arc.is_none()
        && ((pd.ext[1][0][0] - pd.ext[1][1][0]).abs() > 1e-9
            || (pd.ext[1][0][1] - pd.ext[1][1][1]).abs() > 1e-9)
}

/// Lanes per band: for each view and each run direction, the stacked
/// dimensions' line levels, clustered where consecutive levels are closer
/// than a band apart (lanes are 8 mm apart; the two sides of a view are a
/// view apart). The deepest cluster.
fn deepest_band(layout: &SheetLayout) -> usize {
    let mut levels: BTreeMap<(usize, bool), Vec<f64>> = BTreeMap::new();
    for pd in layout.dimensions.iter().filter(|pd| stacked(pd)) {
        let horizontal = (pd.line[0][1] - pd.line[1][1]).abs() < 1e-9;
        let level = if horizontal {
            pd.line[0][1]
        } else {
            pd.line[0][0]
        };
        levels
            .entry((pd.owner_view, horizontal))
            .or_default()
            .push(level);
    }
    let mut deepest = 0;
    for ls in levels.values_mut() {
        ls.sort_by(|a, b| a.partial_cmp(b).unwrap());
        ls.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        let mut run = 1;
        for w in ls.windows(2) {
            if w[1] - w[0] < 12.0 {
                run += 1;
            } else {
                run = 1;
            }
            deepest = deepest.max(run);
        }
        deepest = deepest.max(run.min(ls.len()));
    }
    deepest
}

/// Twelve owed lengths from one end lay as one ordinate ladder: every owed
/// length along X is an ordinate value, no dimension of the sheet is left
/// unplaced, and no band of stacked dimensions is deeper than six lanes.
///
/// Mutation: take owed lengths out of the ladder candidates in
/// `place_dimensions_led` (`position: d.kind == "position"`) -> the twelve
/// are stacked lane after lane -> RED.
#[test]
fn twelve_owed_lengths_from_one_end_lay_as_an_ordinate_ladder() {
    let (m, s) = staircase(13);
    let d = standard_drawing_auto(&m, s, uuid::Uuid::nil()).expect("sheet");
    let owed = owed(&d);
    let along_x: Vec<&(usize, String, [f64; 3])> =
        owed.iter().filter(|o| o.2[0].abs() > 0.99).collect();
    assert!(
        along_x.len() >= 12,
        "fixture: twelve or more owed lengths along X, got {} ({owed:?})",
        along_x.len()
    );
    let layout = compute_layout(&d);
    let ordinate: BTreeSet<(usize, String)> = layout
        .dimensions
        .iter()
        .filter(|pd| pd.ordinate)
        .map(|pd| (pd.owner_view, base(&pd.dim_id).to_string()))
        .collect();
    for (vi, id, _) in &along_x {
        assert!(
            ordinate.contains(&(*vi, id.clone())),
            "owed length {id} in view {vi} is not in an ordinate ladder; ordinates: {ordinate:?}"
        );
    }
    let placed: BTreeSet<(usize, String)> = layout
        .dimensions
        .iter()
        .map(|pd| (pd.owner_view, base(&pd.dim_id).to_string()))
        .collect();
    let unplaced: Vec<(usize, String, String)> = d
        .views
        .iter()
        .enumerate()
        .flat_map(|(vi, v)| v.dimensions.iter().map(move |x| (vi, x)))
        .filter(|(vi, x)| !placed.contains(&(*vi, x.id.clone())))
        .map(|(vi, x)| (vi, x.id.clone(), x.label.clone()))
        .collect();
    assert!(unplaced.is_empty(), "unplaced: {unplaced:?}");
    let deepest = deepest_band(&layout);
    assert!(deepest <= 6, "a band {deepest} lanes deep");
}

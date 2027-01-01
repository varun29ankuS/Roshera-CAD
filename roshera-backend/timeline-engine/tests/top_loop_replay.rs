// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The loop on top of a block with rounded corners, blended from one edge of it:
//! the event replays to the same solid, a size changed later runs through round
//! corners the ball follows and round ones it is too big for, and an event from
//! before either could be made is still refused.
//!
//! Volumes are closed forms (see `tests/blend/joined_blends.rs` and
//! `swallowed_corners.rs` in the kernel).

mod support;

use geometry_engine::operations::chamfer::{
    chamfer_edges, ChamferOptions, ChamferType, PropagationMode,
};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::topology_builder::BRepModel;
use std::f64::consts::{FRAC_PI_4, PI};
use support::{boxed, edited, record, replayed, volume_of};
use timeline_engine::{rebuild_model_from_events, Operation, TimelineEvent};

const A: f64 = 20.0;
const B: f64 = 16.0;
const C: f64 = 10.0;
/// Of the corners.
const R: f64 = 3.0;

fn block() -> f64 {
    (A * B - (4.0 - PI) * R * R) * C
}

/// What the loop takes where its section has the area `a` and the moment `m`
/// about the wall.
fn followed(a: f64, m: f64) -> f64 {
    a * 2.0 * (A + B - 4.0 * R) + 2.0 * PI * (R * a - m)
}

fn round(r: f64) -> f64 {
    if r <= R {
        let a = r * r * (1.0 - FRAC_PI_4);
        return followed(a, r.powi(3) * (5.0 / 6.0 - FRAC_PI_4));
    }
    let straights = 2.0 * (A + B - 4.0 * r);
    let corners = 4.0 * (r * R - R * R * (1.0 - FRAC_PI_4));
    let ends = 8.0 * (r - R);
    let kept = r * (A - 2.0 * r) * (B - 2.0 * r)
        + r * r * (FRAC_PI_4 * straights + ends / 3.0)
        + 2.0 / 3.0 * r * corners;
    block() / C * r - kept
}

fn edges(m: &BRepModel, pick: impl Fn([f64; 3], [f64; 3]) -> bool) -> Vec<EdgeId> {
    let at = |v: u32| m.vertices.get(v).unwrap().position;
    let mut out: Vec<EdgeId> = m
        .edges
        .iter()
        .filter(|(_, e)| pick(at(e.start_vertex), at(e.end_vertex)))
        .map(|(id, _)| id)
        .collect();
    out.sort_unstable();
    out
}

/// The corners rounded, then the loop from one straight edge.
async fn made(size: f64, rounded: bool) -> (Vec<TimelineEvent>, f64) {
    let kind = if rounded {
        "fillet_edges"
    } else {
        "chamfer_edges"
    };
    record(kind, |m| {
        let s = boxed(m, [0.0; 3], [A, B, C]);
        let uprights = edges(m, |a, b| (a[2] - b[2]).abs() > 1.0);
        assert_eq!(uprights.len(), 4);
        let fillet = |r: f64| FilletOptions {
            fillet_type: FilletType::Constant(r),
            ..FilletOptions::default()
        };
        fillet_edges(m, s, uprights, fillet(R)).unwrap();
        let high = |p: [f64; 3]| (p[2] - C).abs() < 1e-9;
        let top = edges(m, |a, b| high(a) && high(b) && a[1] < 1e-9 && b[1] < 1e-9);
        assert_eq!(top.len(), 1);
        if rounded {
            fillet_edges(m, s, top, fillet(size)).unwrap();
        } else {
            let options = ChamferOptions {
                chamfer_type: ChamferType::EqualDistance(size),
                distance1: size,
                distance2: size,
                propagation: PropagationMode::Tangent,
                ..ChamferOptions::default()
            };
            chamfer_edges(m, s, top, options).unwrap();
        }
        s
    })
    .await
}

/// The step of the loop, the last of its kind.
fn loop_step<'a>(events: &'a mut [TimelineEvent], kind: &str) -> &'a mut serde_json::Value {
    let last = events
        .iter_mut()
        .rev()
        .find_map(|e| match &mut e.operation {
            Operation::Generic {
                command_type,
                parameters,
            } if command_type == kind => Some(parameters),
            _ => None,
        });
    let step = last.unwrap();
    if step.get("params").is_some() {
        step.get_mut("params").unwrap()
    } else {
        step
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_loop_replays_and_an_older_event_is_refused() {
    let bevel = |d: f64| followed(d * d / 2.0, d.powi(3) / 6.0);
    for (size, rounded, key, cut) in [
        (1.5, true, "mixed_corner", round(1.5)),
        (3.0, true, "mixed_corner", round(3.0)),
        (4.0, true, "mixed_corner", round(4.0)),
        (1.5, false, "join_corners", bevel(1.5)),
    ] {
        let kind = if rounded {
            "fillet_edges"
        } else {
            "chamfer_edges"
        };
        let what = format!("{kind} of {size}");
        let (mut events, live) = made(size, rounded).await;
        let want = block() - cut;
        assert!((live - want).abs() < 1e-6, "{what}: {live}, not {want}");
        let again = replayed(&events).unwrap();
        assert!((again - live).abs() < 1e-9, "{what}: {again}, made {live}");

        let step = loop_step(&mut events, kind).as_object_mut().unwrap();
        assert!(step.remove(key).is_some(), "{what}");
        // Nor did one of then ask for a ball rolled along the edges.
        step.remove("ride_rims");
        let mut m = BRepModel::new();
        let outcome = rebuild_model_from_events(&mut m, &events);
        assert_eq!(
            outcome.events_skipped, 1,
            "{what}: only the loop is refused"
        );
        assert!((volume_of(&mut m) - block()).abs() < 1e-6, "{what}");
    }
}

/// The corners made larger and smaller afterwards: the loop goes round them all
/// the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_corners_can_change_under_the_loop() {
    let (events, _) = made(3.0, true).await;
    for corner in [5.0, 1.0] {
        let changed = edited(&events, "fillet_edges", "radius", corner);
        let (fewer, more) = (replayed(&changed), replayed(&events).unwrap());
        let got = fewer.unwrap_or_else(|e| panic!("corners of {corner}: {e}"));
        assert!(
            (got - more).abs() > 1.0,
            "corners of {corner} changed nothing"
        );
    }
}
